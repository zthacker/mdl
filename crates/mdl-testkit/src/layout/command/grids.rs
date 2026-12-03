//! Command layouts whose arrays hold arrays (IR 2.5, `spec/encoding.md`
//! §2.5, §3.6), with requests, refused requests and damaged payloads, each
//! worked out from the spec on this crate's own reading.
//!
//! A generated case is a family with one set of one or two command
//! packets, told apart by a constant first field. Each packet writes a
//! grid: an array of two or three levels of arrays, its innermost elements
//! integers or binary32 floats of either byte order, or records of one or
//! two such fields and maybe a constant. A binary level's count is fixed,
//! or from a count field of its own written after the key, and the
//! outermost one may run to the end of the payload when every level inside
//! it is fixed; a JSON grid's lists may each have their own length. The
//! catalog's list arguments bound each level (`each`), a field-counted
//! level below the first holding a value at least. A binary packet may end
//! with a plain field after its grid.
//!
//! Requests fill the grid row after row (§3.6); a binary level's count
//! field holds the length its lists share, or 0 when no list is at its
//! level. Refused requests plant one fault each: a list's length outside
//! its level's bounds, a value outside its range, a list of values where
//! lists are due, lists at a level a field counts of two lengths, the
//! lists that fill one array's records of two shapes, or a list left out.
//! Damaged payloads are cut short, hold an inner count of 0, lists past
//! their bounds, a record's constant changed or part of one more row after
//! a grid that runs to the end; a JSON one loses its grid, holds a number
//! for a row, or `null` for a value.

use proptest::collection::vec;
use proptest::prelude::*;
use serde_json::{Map, Value, json};

use super::canonical::{Canon, write};
use super::{
    Arg, Commands, Decoded, Encoding, Fault, Garbled, GarbledKind, Given, Refused, RefusedKind,
    Request, Stage,
};
use crate::layout::Raw;

/// What a grid's innermost values are written as, and its arguments'
/// type and range. Multi-byte values are in the family's byte order
/// (big-endian), or little-endian when `little`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    U8,
    U16 { little: bool },
    I16 { little: bool },
    F32 { little: bool },
}

impl Kind {
    fn bits(self) -> u64 {
        match self {
            Kind::U8 => 8,
            Kind::U16 { .. } | Kind::I16 { .. } => 16,
            Kind::F32 { .. } => 32,
        }
    }

    fn little(self) -> bool {
        match self {
            Kind::U8 => false,
            Kind::U16 { little } | Kind::I16 { little } | Kind::F32 { little } => little,
        }
    }

    /// The scalar as the IR writes it: a binary field's type and size,
    /// with a byte order only where it isn't the family's; a JSON field's
    /// type alone.
    fn json(self, encoding: Encoding) -> Map<String, Value> {
        let ty = match self {
            Kind::U8 | Kind::U16 { .. } => "uint",
            Kind::I16 { .. } => "int",
            Kind::F32 { .. } => "float",
        };
        let mut scalar = Map::new();
        scalar.insert("type".into(), json!(ty));
        if encoding == Encoding::Binary {
            scalar.insert("size_bits".into(), json!(self.bits()));
            if self.little() {
                scalar.insert("byte_order".into(), json!("little"));
            }
        }
        scalar
    }

    /// The catalog argument of this kind: its type and range.
    fn argument(self, name: &str) -> Map<String, Value> {
        let (ty, min, max) = match self {
            Kind::U8 => ("u64", json!(0), json!(255)),
            Kind::U16 { .. } => ("u64", json!(0), json!(65535)),
            Kind::I16 { .. } => ("i64", json!(-32768), json!(32767)),
            Kind::F32 { .. } => ("f64", json!(-100), json!(100)),
        };
        let mut argument = Map::new();
        argument.insert("name".into(), json!(name));
        argument.insert("type".into(), json!(ty));
        argument.insert("range".into(), json!({ "min": min, "max": max }));
        argument
    }

    /// A value the argument's range allows, leaning toward its ends; a
    /// float is a multiple of 0.5, which binary32 holds exactly.
    fn value(self) -> BoxedStrategy<Val> {
        match self {
            Kind::U8 => prop_oneof![Just(0_u64), Just(255), 0_u64..=255]
                .prop_map(Val::U)
                .boxed(),
            Kind::U16 { .. } => prop_oneof![Just(0_u64), Just(65535), 0_u64..=65535]
                .prop_map(Val::U)
                .boxed(),
            Kind::I16 { .. } => prop_oneof![Just(-32768_i64), Just(32767), -1000_i64..=1000]
                .prop_map(Val::I)
                .boxed(),
            Kind::F32 { .. } => prop_oneof![Just(-200_i32), Just(200), -200_i32..=200]
                .prop_map(|halves| Val::F(f64::from(halves) / 2.0))
                .boxed(),
        }
    }

    /// A value just outside the argument's range.
    fn outside(self) -> Val {
        match self {
            Kind::U8 => Val::U(256),
            Kind::U16 { .. } => Val::U(65536),
            Kind::I16 { .. } => Val::I(32768),
            Kind::F32 { .. } => Val::F(100.5),
        }
    }

    /// The bytes a value of this kind writes.
    fn bytes(self, value: Val) -> Vec<u8> {
        let mut bytes = match (self, value) {
            (Kind::U8, Val::U(n)) => vec![n as u8],
            (Kind::U16 { .. }, Val::U(n)) => (n as u16).to_be_bytes().to_vec(),
            (Kind::I16 { .. }, Val::I(n)) => (n as i16).to_be_bytes().to_vec(),
            (Kind::F32 { .. }, Val::F(x)) => (x as f32).to_bits().to_be_bytes().to_vec(),
            _ => Vec::new(),
        };
        if self.little() {
            bytes.reverse();
        }
        bytes
    }
}

/// One innermost value, as its argument's type holds it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Val {
    U(u64),
    I(i64),
    F(f64),
}

impl Val {
    /// As a request spells it: a u64 as either integer, a whole f64 now
    /// and then as an integer (§2.2 compares numbers by value).
    fn given(self, other: bool) -> Given {
        match self {
            Val::U(n) if other && n <= i64::MAX as u64 => Given::Int(n as i64),
            Val::U(n) => Given::Uint(n),
            Val::I(n) => Given::Int(n),
            Val::F(x) if other && x.fract() == 0.0 => Given::Int(x as i64),
            Val::F(x) => Given::Float(x),
        }
    }

    fn arg(self) -> Arg {
        match self {
            Val::U(n) => Arg::U64(n),
            Val::I(n) => Arg::I64(n),
            Val::F(x) => Arg::F64(x),
        }
    }

    fn raw(self) -> Raw {
        match self {
            Val::U(n) => Raw::Uint(n),
            Val::I(n) => Raw::Int(n),
            Val::F(x) => Raw::Float(x),
        }
    }

    fn canon(self) -> Canon {
        match self {
            Val::U(n) => Canon::Int(i128::from(n)),
            Val::I(n) => Canon::Int(i128::from(n)),
            Val::F(x) => Canon::Float(x),
        }
    }
}

/// How one level of a grid's arrays is counted (§3.6).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Count {
    Fixed(u32),
    /// The count field of this name, 8 bits, written after the key.
    Field(String),
    /// The rest of the payload: only the outermost level, every level
    /// inside it fixed.
    Remaining,
    /// A JSON array, as long as the document makes it.
    Json,
}

/// One level of a grid: its count, and the bounds its lists take (`list`
/// for the outermost, `each` inside).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Level {
    count: Count,
    min: u32,
    max: u32,
}

impl Level {
    fn bounds(&self) -> Value {
        let mut bounds = Map::new();
        if self.min > 0 {
            bounds.insert("min".into(), json!(self.min));
        }
        bounds.insert("max".into(), json!(self.max));
        Value::Object(bounds)
    }

    /// Whether a list of `length` values is within its bounds.
    fn holds(&self, length: usize) -> bool {
        (self.min as usize..=self.max as usize).contains(&length)
    }
}

/// What a grid's innermost arrays hold: values of one kind, or records of
/// one or two fields that each take a list argument, and maybe a
/// constant, first or last.
#[derive(Debug, Clone, PartialEq)]
enum Inner {
    Scalar(Kind),
    Records {
        fields: Vec<Kind>,
        constant: Option<(bool, u8)>,
    },
}

impl Inner {
    fn lists(&self) -> usize {
        match self {
            Inner::Scalar(_) => 1,
            Inner::Records { fields, .. } => fields.len(),
        }
    }

    fn kinds(&self) -> Vec<Kind> {
        match self {
            Inner::Scalar(kind) => vec![*kind],
            Inner::Records { fields, .. } => fields.clone(),
        }
    }

    /// The bits one innermost element takes.
    fn bits(&self) -> u64 {
        match self {
            Inner::Scalar(kind) => kind.bits(),
            Inner::Records { fields, constant } => {
                fields.iter().map(|kind| kind.bits()).sum::<u64>()
                    + if constant.is_some() { 8 } else { 0 }
            }
        }
    }
}

/// A command packet and its command: its index among the set's, its
/// grid, and whether a plain field follows the grid.
#[derive(Debug, Clone)]
struct Grid {
    index: usize,
    encoding: Encoding,
    levels: Vec<Level>,
    inner: Inner,
    trailer: bool,
}

impl Grid {
    fn op(&self) -> u8 {
        10 + self.index as u8
    }

    fn command(&self) -> String {
        format!("lab.c{}", self.index)
    }

    fn packet(&self) -> String {
        format!("C{}", self.index)
    }

    fn record_type(&self) -> String {
        format!("cell{}", self.index)
    }

    /// The catalog argument of the trailing field, after the grid's lists.
    fn trailer_argument(&self) -> String {
        format!("a{}", self.inner.lists())
    }

    /// The count fields, in level order, with their levels.
    fn count_fields(&self) -> Vec<(usize, &str)> {
        self.levels
            .iter()
            .enumerate()
            .filter_map(|(depth, level)| match &level.count {
                Count::Field(name) => Some((depth, name.as_str())),
                _ => None,
            })
            .collect()
    }

    /// The entry index of the grid.
    fn grid_entry(&self) -> usize {
        1 + self.count_fields().len()
    }
}

/// A tree of lists, as deep as a grid: each list of lists, or of values.
#[derive(Debug, Clone, PartialEq)]
enum Tree<T> {
    Lists(Vec<Tree<T>>),
    Values(Vec<T>),
}

impl<T: Clone> Tree<T> {
    fn len(&self) -> usize {
        match self {
            Tree::Lists(lists) => lists.len(),
            Tree::Values(values) => values.len(),
        }
    }

    /// Every value, row after row.
    fn values(&self) -> Vec<T> {
        match self {
            Tree::Lists(lists) => lists.iter().flat_map(Tree::values).collect(),
            Tree::Values(values) => values.clone(),
        }
    }

    /// The same shape holding `values`, in order.
    fn refill<U: Clone>(&self, values: &mut impl Iterator<Item = U>) -> Tree<U> {
        match self {
            Tree::Lists(lists) => {
                Tree::Lists(lists.iter().map(|list| list.refill(values)).collect())
            }
            Tree::Values(here) => Tree::Values(here.iter().filter_map(|_| values.next()).collect()),
        }
    }

    /// The lengths of the lists `depth` levels down, in order.
    fn lengths(&self, depth: usize) -> Vec<usize> {
        match (self, depth) {
            (tree, 0) => vec![tree.len()],
            (Tree::Lists(lists), depth) => {
                lists.iter().flat_map(|l| l.lengths(depth - 1)).collect()
            }
            (Tree::Values(_), _) => Vec::new(),
        }
    }
}

/// A grid's lists: one for each list argument, all of one shape.
type Lists = Vec<Tree<Val>>;

// ---- Layouts ---------------------------------------------------------------

/// Binary command layouts whose arrays hold arrays, with requests, refused
/// requests and damaged payloads.
pub fn grid_commands() -> BoxedStrategy<Commands> {
    cases(Encoding::Binary)
}

/// JSON command layouts whose arrays hold arrays, each list of any length
/// its level's bounds allow, with requests, refused requests and damaged
/// payloads.
pub fn json_grid_commands() -> BoxedStrategy<Commands> {
    cases(Encoding::Json)
}

fn cases(encoding: Encoding) -> BoxedStrategy<Commands> {
    vec(grid_spec(encoding), 1..=2)
        .prop_map(|specs| {
            specs
                .into_iter()
                .enumerate()
                .map(|(index, mut grid)| {
                    grid.index = index;
                    grid
                })
                .collect::<Vec<Grid>>()
        })
        .prop_flat_map(|grids| {
            let requests: Vec<BoxedStrategy<Vec<Request>>> = grids
                .iter()
                .map(|grid| vec(request(grid.clone()), 1..=3).boxed())
                .collect();
            let refused: Vec<BoxedStrategy<Vec<Option<Refused>>>> = grids
                .iter()
                .map(|grid| vec(refusal(grid.clone()), 1..=3).boxed())
                .collect();
            let garbled: Vec<BoxedStrategy<Vec<Option<Garbled>>>> = grids
                .iter()
                .map(|grid| vec(garbling(grid.clone()), 1..=3).boxed())
                .collect();
            (Just(grids), requests, refused, garbled)
        })
        .prop_map(|(grids, requests, refused, garbled)| Commands {
            bundle: bundle(&grids),
            family: "lab".to_string(),
            set: "lab_v1".to_string(),
            requests: requests.into_iter().flatten().collect(),
            refused: refused.into_iter().flatten().flatten().collect(),
            garbled: garbled.into_iter().flatten().flatten().collect(),
        })
        .boxed()
}

fn kind() -> BoxedStrategy<Kind> {
    prop_oneof![
        Just(Kind::U8),
        any::<bool>().prop_map(|little| Kind::U16 { little }),
        any::<bool>().prop_map(|little| Kind::I16 { little }),
        any::<bool>().prop_map(|little| Kind::F32 { little }),
    ]
    .boxed()
}

fn inner() -> BoxedStrategy<Inner> {
    prop_oneof![
        2 => kind().prop_map(Inner::Scalar),
        1 => (
            vec(kind(), 1..=2),
            proptest::option::of((any::<bool>(), 1_u8..=250)),
        )
            .prop_map(|(fields, constant)| Inner::Records { fields, constant }),
    ]
    .boxed()
}

/// A level's count and bounds: binary fixed (one to three), or a count
/// field holding up to three (a value at least below the first level);
/// JSON any length up to three (a value at least, now and then, below the
/// first).
fn level(encoding: Encoding, depth: usize) -> BoxedStrategy<(Count, u32, u32)> {
    let field = format!("n{depth}");
    let least = u32::from(depth > 0);
    match encoding {
        Encoding::Binary => prop_oneof![
            (1_u32..=3).prop_map(|n| (Count::Fixed(n), n, n)),
            (least.max(1)..=3).prop_map(move |max| (Count::Field(field.clone()), least, max)),
        ]
        .boxed(),
        Encoding::Json => (0..=least, 1_u32..=3)
            .prop_map(|(min, max)| (Count::Json, min, max))
            .boxed(),
    }
}

fn grid_spec(encoding: Encoding) -> BoxedStrategy<Grid> {
    (inner(), any::<bool>(), any::<bool>(), any::<bool>())
        .prop_flat_map(move |(inner, deep, remaining, trailer)| {
            // Records nest one level deep, scalars one or two.
            let depth = if deep && matches!(inner, Inner::Scalar(_)) {
                3
            } else {
                2
            };
            let levels: Vec<BoxedStrategy<(Count, u32, u32)>> =
                (0..depth).map(|d| level(encoding, d)).collect();
            (Just(inner), Just(remaining), Just(trailer), levels)
        })
        .prop_map(move |(inner, remaining, trailer, picked)| {
            let mut levels: Vec<Level> = picked
                .into_iter()
                .map(|(count, min, max)| Level { count, min, max })
                .collect();
            // The outermost level runs to the end when every level inside
            // it is fixed, with nothing after it.
            let inside_fixed = levels[1..]
                .iter()
                .all(|level| matches!(level.count, Count::Fixed(_)));
            let remaining = encoding == Encoding::Binary && remaining && inside_fixed;
            if remaining {
                levels[0] = Level {
                    count: Count::Remaining,
                    min: 0,
                    max: 3,
                };
            }
            Grid {
                index: 0,
                encoding,
                levels,
                inner,
                trailer: trailer && !remaining,
            }
        })
        .boxed()
}

/// The element the grid's arrays hold below `depth`, as the IR writes it.
fn element_json(grid: &Grid, depth: usize) -> Value {
    if depth + 1 < grid.levels.len() {
        let level = &grid.levels[depth + 1];
        let mut element = Map::new();
        element.insert("kind".into(), json!("array"));
        if let Some(count) = count_json(&level.count) {
            element.insert("count".into(), count);
        }
        element.insert("element".into(), element_json(grid, depth + 1));
        return Value::Object(element);
    }
    match &grid.inner {
        Inner::Scalar(kind) => {
            let mut scalar = kind.json(grid.encoding);
            scalar.insert("kind".into(), json!("scalar"));
            Value::Object(scalar)
        }
        Inner::Records { .. } => json!({ "kind": "struct", "name": grid.record_type() }),
    }
}

fn count_json(count: &Count) -> Option<Value> {
    match count {
        Count::Fixed(n) => Some(json!({ "kind": "fixed", "count": n })),
        Count::Field(name) => Some(json!({ "kind": "field", "field": name })),
        Count::Remaining => Some(json!({ "kind": "remaining" })),
        Count::Json => None,
    }
}

/// A list argument's bounds, a level's `each` inside the one before.
fn list_json(levels: &[Level]) -> Value {
    let mut list = levels[levels.len() - 1].bounds();
    for level in levels[..levels.len() - 1].iter().rev() {
        let mut outer = level.bounds();
        outer["each"] = list;
        list = outer;
    }
    list
}

fn field_json(grid: &Grid, name: &str, kind: Option<Kind>) -> Map<String, Value> {
    let mut field = match kind {
        Some(kind) => kind.json(grid.encoding),
        None => Map::new(),
    };
    field.insert("kind".into(), json!("field"));
    field.insert("name".into(), json!(name));
    if grid.encoding == Encoding::Json {
        field.insert("pointer".into(), json!(format!("/{name}")));
    }
    field
}

fn packet_json(grid: &Grid) -> Value {
    let binary = grid.encoding == Encoding::Binary;
    let mut entries = Vec::new();
    let mut op = field_json(grid, "op", None);
    if binary {
        op.insert("type".into(), json!("uint"));
        op.insert("size_bits".into(), json!(8));
        op.insert("value".into(), json!(grid.op()));
    } else {
        op.insert("type".into(), json!("string"));
        op.insert("value".into(), json!(grid.packet()));
    }
    entries.push(Value::Object(op));
    for (_, name) in grid.count_fields() {
        let mut field = field_json(grid, name, Some(Kind::U8));
        field.remove("byte_order");
        entries.push(Value::Object(field));
    }
    let mut array = Map::new();
    array.insert("kind".into(), json!("array"));
    array.insert("name".into(), json!("g"));
    if !binary {
        array.insert("pointer".into(), json!("/g"));
    }
    if let Some(count) = count_json(&grid.levels[0].count) {
        array.insert("count".into(), count);
    }
    array.insert("element".into(), element_json(grid, 0));
    if matches!(grid.inner, Inner::Scalar(_)) {
        array.insert("argument".into(), json!("a0"));
    }
    entries.push(Value::Object(array));
    if grid.trailer {
        let mut field = field_json(grid, "t", Some(Kind::U8));
        field.insert("argument".into(), json!(grid.trailer_argument()));
        entries.push(Value::Object(field));
    }
    json!({ "name": grid.packet(), "canonical": grid.command(), "entries": entries })
}

fn record_type_json(grid: &Grid) -> Option<Value> {
    let Inner::Records { fields, constant } = &grid.inner else {
        return None;
    };
    let mut entries: Vec<Value> = fields
        .iter()
        .enumerate()
        .map(|(index, kind)| {
            let mut field = field_json(grid, &format!("r{index}"), Some(*kind));
            field.insert("argument".into(), json!(format!("a{index}")));
            Value::Object(field)
        })
        .collect();
    if let Some((first, value)) = constant {
        let mut field = field_json(grid, "k", Some(Kind::U8));
        if grid.encoding == Encoding::Json {
            field.insert("type".into(), json!("int"));
        }
        field.insert("value".into(), json!(value));
        let field = Value::Object(field);
        if *first {
            entries.insert(0, field);
        } else {
            entries.push(field);
        }
    }
    Some(json!({ "entries": entries }))
}

fn bundle(grids: &[Grid]) -> Value {
    let mut commands = Map::new();
    let mut types = Map::new();
    for grid in grids {
        let mut arguments: Vec<Value> = grid
            .inner
            .kinds()
            .into_iter()
            .enumerate()
            .map(|(index, kind)| {
                let mut argument = kind.argument(&format!("a{index}"));
                argument.insert("list".into(), list_json(&grid.levels));
                Value::Object(argument)
            })
            .collect();
        if grid.trailer {
            arguments.push(Value::Object(Kind::U8.argument(&grid.trailer_argument())));
        }
        commands.insert(grid.command(), json!({ "arguments": arguments }));
        if let Some(record) = record_type_json(grid) {
            types.insert(grid.record_type(), record);
        }
    }
    let encoding = grids.first().map_or(Encoding::Binary, |grid| grid.encoding);
    let family = match encoding {
        Encoding::Binary => json!({ "name": "lab", "encoding": "binary", "byte_order": "big",
                                    "alias": { "kind": "fixed", "value": "A1" } }),
        Encoding::Json => json!({ "name": "lab", "encoding": "json",
                                  "alias": { "kind": "fixed", "value": "A1" } }),
    };
    let packets: Vec<Value> = grids.iter().map(packet_json).collect();
    let mut set = json!({ "name": "lab_v1", "family": "lab", "commands": packets });
    if !types.is_empty() {
        set["types"] = Value::Object(types);
    }
    let sets = json!([set]);
    json!({
        "mdl_version": crate::version_for(&sets),
        "catalog": { "commands": commands },
        "families": [family],
        "sets": sets
    })
}

// ---- Requests --------------------------------------------------------------

/// The shape of a grid's lists a valid request gives: in binary, one
/// length for every list of a level (its count's, or one its count field
/// holds), the outermost running to the end any length up to three; in
/// JSON, each list any length its level's bounds allow.
fn shape(grid: &Grid) -> BoxedStrategy<Tree<()>> {
    match grid.encoding {
        Encoding::Binary => {
            let lengths: Vec<BoxedStrategy<usize>> = grid
                .levels
                .iter()
                .map(|level| (level.min as usize..=level.max as usize).boxed())
                .collect();
            lengths.prop_map(|lengths| uniform(&lengths)).boxed()
        }
        Encoding::Json => ragged(&grid.levels),
    }
}

/// A tree whose lists at each level all have that level's length.
fn uniform(lengths: &[usize]) -> Tree<()> {
    match lengths {
        [] | [_] => Tree::Values(vec![(); lengths.first().copied().unwrap_or(0)]),
        [first, rest @ ..] => Tree::Lists((0..*first).map(|_| uniform(rest)).collect()),
    }
}

fn ragged(levels: &[Level]) -> BoxedStrategy<Tree<()>> {
    let level = &levels[0];
    let lengths = level.min as usize..=level.max as usize;
    if levels.len() == 1 {
        return lengths.prop_map(|n| Tree::Values(vec![(); n])).boxed();
    }
    vec(ragged(&levels[1..]), lengths)
        .prop_map(Tree::Lists)
        .boxed()
}

/// Each list argument's values, filling `shape`.
fn fill(grid: &Grid, shape: Tree<()>) -> BoxedStrategy<Lists> {
    let count = shape.values().len();
    let lists: Vec<BoxedStrategy<Vec<Val>>> = grid
        .inner
        .kinds()
        .into_iter()
        .map(|kind| vec(kind.value(), count).boxed())
        .collect();
    (Just(shape), lists)
        .prop_map(|(shape, lists)| {
            lists
                .into_iter()
                .map(|values| shape.refill(&mut values.into_iter()))
                .collect()
        })
        .boxed()
}

fn request(grid: Grid) -> BoxedStrategy<Request> {
    let lists = shape(&grid).prop_flat_map({
        let grid = grid.clone();
        move |shape| fill(&grid, shape)
    });
    let trailer = if grid.trailer {
        (0_u64..=255).prop_map(Some).boxed()
    } else {
        Just(None).boxed()
    };
    (Just(grid), lists, trailer, any::<u64>(), any::<bool>())
        .prop_map(|(grid, lists, trailer, spelling, reversed)| {
            outcome(&grid, &lists, trailer, spelling, reversed)
        })
        .boxed()
}

/// A list as a request spells it, each value now one way, now another, by
/// the bits of `spelling`.
fn given_tree(tree: &Tree<Val>, spelling: &mut u64) -> Given {
    match tree {
        Tree::Lists(lists) => Given::List(lists.iter().map(|l| given_tree(l, spelling)).collect()),
        Tree::Values(values) => Given::List(
            values
                .iter()
                .map(|value| {
                    let other = *spelling & 1 == 1;
                    *spelling = spelling.rotate_right(1);
                    value.given(other)
                })
                .collect(),
        ),
    }
}

fn arg_tree(tree: &Tree<Val>) -> Arg {
    match tree {
        Tree::Lists(lists) => Arg::List(lists.iter().map(arg_tree).collect()),
        Tree::Values(values) => Arg::List(values.iter().map(|v| v.arg()).collect()),
    }
}

/// The grid's innermost elements, row after row: for each place, every
/// list's value there (one, or a record's fields').
fn elements(lists: &Lists) -> Tree<Vec<Val>> {
    let columns: Vec<Vec<Val>> = lists.iter().map(Tree::values).collect();
    let count = columns.first().map_or(0, Vec::len);
    let mut rows = (0..count).map(|at| columns.iter().map(|column| column[at]).collect());
    match lists.first() {
        Some(first) => first.refill(&mut rows),
        None => Tree::Values(Vec::new()),
    }
}

/// One innermost element's raw value: a value, or a record of the
/// constant and each field's value, in entry order.
fn element_raw(grid: &Grid, values: &[Val]) -> Raw {
    match &grid.inner {
        Inner::Scalar(_) => values.first().map_or(Raw::Null, |value| value.raw()),
        Inner::Records { constant, .. } => {
            let mut fields: Vec<(String, Raw)> = values
                .iter()
                .enumerate()
                .map(|(index, value)| (format!("r{index}"), value.raw()))
                .collect();
            if let Some((first, value)) = constant {
                let field = (
                    "k".to_string(),
                    match grid.encoding {
                        Encoding::Binary => Raw::Uint(u64::from(*value)),
                        Encoding::Json => Raw::Int(i64::from(*value)),
                    },
                );
                if *first {
                    fields.insert(0, field);
                } else {
                    fields.push(field);
                }
            }
            Raw::Record(fields)
        }
    }
}

fn raw_tree(grid: &Grid, tree: &Tree<Vec<Val>>) -> Raw {
    match tree {
        Tree::Lists(lists) => Raw::Array(lists.iter().map(|l| raw_tree(grid, l)).collect()),
        Tree::Values(values) => Raw::Array(
            values
                .iter()
                .map(|values| element_raw(grid, values))
                .collect(),
        ),
    }
}

fn element_canon(grid: &Grid, values: &[Val]) -> Canon {
    match &grid.inner {
        Inner::Scalar(_) => values.first().map_or(Canon::Null, |value| value.canon()),
        Inner::Records { constant, .. } => {
            let mut members: Vec<(String, Canon)> = values
                .iter()
                .enumerate()
                .map(|(index, value)| (format!("r{index}"), value.canon()))
                .collect();
            if let Some((_, value)) = constant {
                members.push(("k".to_string(), Canon::Int(i128::from(*value))));
            }
            Canon::Object(members)
        }
    }
}

fn canon_tree(grid: &Grid, tree: &Tree<Vec<Val>>) -> Canon {
    match tree {
        Tree::Lists(lists) => Canon::Array(lists.iter().map(|l| canon_tree(grid, l)).collect()),
        Tree::Values(values) => Canon::Array(
            values
                .iter()
                .map(|values| element_canon(grid, values))
                .collect(),
        ),
    }
}

/// What each count field holds: the length its level's lists share, or 0
/// when no list is at its level (§3.6).
fn counts(grid: &Grid, lists: &Lists) -> Vec<(String, u64)> {
    let first = lists.first();
    grid.count_fields()
        .into_iter()
        .map(|(depth, name)| {
            let length = first
                .and_then(|tree| tree.lengths(depth).first().copied())
                .unwrap_or(0);
            (name.to_string(), length as u64)
        })
        .collect()
}

/// The payload of a binary packet holding these lists and trailer:
/// the key, the count fields, the grid row after row, the trailer.
fn binary_payload(
    grid: &Grid,
    counts: &[(String, u64)],
    elements: &Tree<Vec<Val>>,
    trailer: Option<u64>,
) -> Vec<u8> {
    let mut payload = vec![grid.op()];
    payload.extend(counts.iter().map(|(_, n)| *n as u8));
    for values in elements.values() {
        payload.extend(element_bytes(grid, &values));
    }
    if let Some(value) = trailer {
        payload.push(value as u8);
    }
    payload
}

fn element_bytes(grid: &Grid, values: &[Val]) -> Vec<u8> {
    match &grid.inner {
        Inner::Scalar(kind) => values.first().map_or(Vec::new(), |v| kind.bytes(*v)),
        Inner::Records { fields, constant } => {
            let mut bytes: Vec<u8> = fields
                .iter()
                .zip(values)
                .flat_map(|(kind, value)| kind.bytes(*value))
                .collect();
            if let Some((first, value)) = constant {
                if *first {
                    bytes.insert(0, *value);
                } else {
                    bytes.push(*value);
                }
            }
            bytes
        }
    }
}

fn outcome(
    grid: &Grid,
    lists: &Lists,
    trailer: Option<u64>,
    mut spelling: u64,
    reversed: bool,
) -> Request {
    let mut arguments: Vec<(String, Given)> = lists
        .iter()
        .enumerate()
        .map(|(index, tree)| (format!("a{index}"), given_tree(tree, &mut spelling)))
        .collect();
    if let Some(value) = trailer {
        arguments.push((
            grid.trailer_argument(),
            Val::U(value).given(spelling & 1 == 1),
        ));
    }
    if reversed {
        arguments.reverse();
    }
    let mut decoded: Vec<(String, Arg)> = lists
        .iter()
        .enumerate()
        .map(|(index, tree)| (format!("a{index}"), arg_tree(tree)))
        .collect();
    if let Some(value) = trailer {
        decoded.push((grid.trailer_argument(), Arg::U64(value)));
    }
    let elements = elements(lists);
    let counts = counts(grid, lists);
    let (payload, record) = match grid.encoding {
        Encoding::Binary => {
            let mut record = vec![("op".to_string(), Raw::Uint(u64::from(grid.op())))];
            record.extend(counts.iter().map(|(name, n)| (name.clone(), Raw::Uint(*n))));
            record.push(("g".to_string(), raw_tree(grid, &elements)));
            if let Some(value) = trailer {
                record.push(("t".to_string(), Raw::Uint(value)));
            }
            (binary_payload(grid, &counts, &elements, trailer), record)
        }
        Encoding::Json => {
            let mut members = vec![
                ("op".to_string(), Canon::Str(grid.packet())),
                ("g".to_string(), canon_tree(grid, &elements)),
            ];
            let mut record = vec![
                ("op".to_string(), Raw::Str(grid.packet())),
                ("g".to_string(), raw_tree(grid, &elements)),
            ];
            if let Some(value) = trailer {
                members.push(("t".to_string(), Canon::Int(i128::from(value))));
                record.push(("t".to_string(), Raw::Uint(value)));
            }
            (write(&Canon::Object(members)).into_bytes(), record)
        }
    };
    Request {
        command: grid.command(),
        arguments,
        target: None,
        link: Vec::new(),
        metadata: Vec::new(),
        again: payload.clone(),
        payload,
        record,
        defaulted: Vec::new(),
        decoded: Decoded {
            arguments: decoded,
            defaulted: Vec::new(),
            target: None,
            link: Vec::new(),
        },
        respelled: None,
        longer: None,
    }
}

// ---- Refused requests ------------------------------------------------------

/// A fault planted in a request for a grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plant {
    /// The outermost list one value longer than its bounds allow.
    Outer,
    /// The first list at this level outside its bounds.
    Row(usize),
    /// The first value outside its argument's range.
    Range,
    /// A list of values where lists are due.
    Flat,
    /// The last list at this level, which a count field counts, of
    /// another length than the others.
    Ragged(usize),
    /// The second record list's lists at this level of another length
    /// than the first's.
    Shapes(usize),
    /// The first list argument left out.
    Missing,
}

/// The faults a grid can be given.
fn plants(grid: &Grid) -> Vec<Plant> {
    let mut plants = vec![Plant::Outer, Plant::Range, Plant::Flat, Plant::Missing];
    for (depth, level) in grid.levels.iter().enumerate().skip(1) {
        plants.push(Plant::Row(depth));
        // Two lists at a level a field counts, each of a length its bounds
        // allow but not the other's.
        if matches!(level.count, Count::Field(_)) && level.max > level.min.max(1) {
            plants.push(Plant::Ragged(depth));
        }
    }
    if grid.inner.lists() > 1 {
        for (depth, level) in grid.levels.iter().enumerate() {
            let varies = match level.count {
                Count::Field(_) | Count::Json => level.max > level.min,
                Count::Fixed(_) | Count::Remaining => false,
            };
            if varies {
                plants.push(Plant::Shapes(depth));
            }
        }
    }
    plants
}

/// A valid shape whose first list at every level above `depth` has a
/// value, as does the first at `depth` itself when `through`, so a fault
/// planted at the first list or value there is reached. With `two`, the
/// level above `depth` holds two lists or more where its bounds allow, so
/// `depth` has two lists to differ.
fn reaching(grid: &Grid, depth: usize, through: bool, two: bool) -> BoxedStrategy<Tree<()>> {
    let lengths: Vec<BoxedStrategy<usize>> = grid
        .levels
        .iter()
        .enumerate()
        .map(|(at, level)| {
            let mut least = level.min;
            if at < depth || (through && at == depth) {
                least = least.max(1);
            }
            if two && at + 1 == depth {
                least = least.max(2.min(level.max));
            }
            (least as usize..=level.max as usize).boxed()
        })
        .collect();
    let encoding = grid.encoding;
    let levels = grid.levels.clone();
    lengths
        .prop_flat_map(move |lengths| match encoding {
            Encoding::Binary => Just(uniform(&lengths)).boxed(),
            // A JSON grid's first lists take these lengths, the others any.
            Encoding::Json => first_lengths(&levels, &lengths),
        })
        .boxed()
}

/// A JSON shape whose first list at each level has the length given for
/// it, the others any their bounds allow.
fn first_lengths(levels: &[Level], lengths: &[usize]) -> BoxedStrategy<Tree<()>> {
    let length = lengths[0];
    if levels.len() == 1 {
        return Just(Tree::Values(vec![(); length])).boxed();
    }
    let first = first_lengths(&levels[1..], &lengths[1..]);
    let rest = vec(ragged(&levels[1..]), length.saturating_sub(1));
    (first, rest)
        .prop_map(move |(first, rest)| {
            let mut lists = Vec::new();
            if length > 0 {
                lists.push(first);
                lists.extend(rest);
            }
            Tree::Lists(lists)
        })
        .boxed()
}

/// The path of the first list `depth` levels into `name`: `a0[0][0]`.
fn first_path(name: &str, depth: usize) -> String {
    format!("{name}{}", "[0]".repeat(depth))
}

/// `tree` with its first list `depth` levels down holding `length` items:
/// its own lists where it has them, more like `row` (a valid list one
/// level further down) where it hasn't.
fn with_first(tree: &Tree<()>, depth: usize, length: usize, row: &Tree<()>) -> Tree<()> {
    match (tree, depth) {
        (Tree::Values(_), 0) => Tree::Values(vec![(); length]),
        (Tree::Lists(lists), 0) => Tree::Lists(
            (0..length)
                .map(|at| lists.get(at).cloned().unwrap_or_else(|| row.clone()))
                .collect(),
        ),
        (Tree::Lists(lists), depth) => {
            let mut lists = lists.clone();
            if let Some(first) = lists.first_mut() {
                *first = with_first(first, depth - 1, length, row);
            }
            Tree::Lists(lists)
        }
        (values, _) => values.clone(),
    }
}

/// `tree` with the last list `depth` levels down holding `length` items,
/// each like its first.
fn with_last(tree: &Tree<()>, depth: usize, length: usize) -> Tree<()> {
    let Tree::Lists(lists) = tree else {
        return tree.clone();
    };
    let mut lists = lists.clone();
    let last = match depth {
        1 => lists.len().checked_sub(1),
        _ => lists.iter().rposition(|list| list.len() > 0),
    };
    if let Some(last) = last {
        lists[last] = match depth {
            1 => match &lists[last] {
                Tree::Values(_) => Tree::Values(vec![(); length]),
                Tree::Lists(inner) => Tree::Lists(vec![
                    inner
                        .first()
                        .cloned()
                        .unwrap_or(Tree::Values(Vec::new()));
                    length
                ]),
            },
            _ => with_last(&lists[last], depth - 1, length),
        };
    }
    Tree::Lists(lists)
}

/// A valid list at `depth` of `grid`'s shape, each of its levels at its
/// least length but one: what a list there may hold.
fn row(grid: &Grid, depth: usize) -> Tree<()> {
    let lengths: Vec<usize> = grid.levels[depth.min(grid.levels.len())..]
        .iter()
        .map(|level| level.min.max(1) as usize)
        .collect();
    uniform(&lengths)
}

/// A request for `grid` with one fault planted, and the error encoding
/// gives, or none when the drawn request can't take it.
fn refusal(grid: Grid) -> BoxedStrategy<Option<Refused>> {
    let plants = plants(&grid);
    (Just(grid), proptest::sample::select(plants))
        .prop_flat_map(|(grid, plant)| {
            let shape = match plant {
                Plant::Row(depth) => reaching(&grid, depth, false, false),
                Plant::Range => reaching(&grid, grid.levels.len() - 1, true, false),
                Plant::Ragged(depth) => reaching(&grid, depth, true, true),
                Plant::Shapes(depth) => reaching(&grid, depth, true, false),
                Plant::Outer | Plant::Flat | Plant::Missing => reaching(&grid, 0, false, false),
            };
            let trailer = if grid.trailer {
                (0_u64..=255).prop_map(Some).boxed()
            } else {
                Just(None).boxed()
            };
            (
                Just(grid),
                Just(plant),
                shape,
                trailer,
                any::<u64>(),
                any::<bool>(),
            )
        })
        .prop_flat_map(|(grid, plant, shape, trailer, spelling, reversed)| {
            let low = spelling >> 63 == 1;
            let planted = planted_shapes(&grid, plant, &shape, low);
            let lists: Vec<BoxedStrategy<Tree<Val>>> = grid
                .inner
                .kinds()
                .into_iter()
                .zip(planted.clone().unwrap_or_default())
                .map(|(kind, shape)| {
                    let count = shape.values().len();
                    (Just(shape), vec(kind.value(), count))
                        .prop_map(|(shape, values)| shape.refill(&mut values.into_iter()))
                        .boxed()
                })
                .collect();
            (
                Just(grid),
                Just(plant),
                Just(planted.is_some()),
                lists,
                Just(trailer),
                Just(spelling),
                Just(reversed),
            )
        })
        .prop_map(
            |(grid, plant, fits, lists, trailer, mut spelling, reversed)| {
                if !fits {
                    return None;
                }
                refused(&grid, plant, lists, trailer, &mut spelling, reversed)
            },
        )
        .boxed()
}

/// Each list argument's shape with the fault planted, or none when the
/// shape drawn can't take it (too few lists to make two lengths of). A
/// list's length outside its bounds is below them when `low` and they
/// start above 0, else above them.
fn planted_shapes(grid: &Grid, plant: Plant, shape: &Tree<()>, low: bool) -> Option<Vec<Tree<()>>> {
    let lists = grid.inner.lists();
    let mut shapes = vec![shape.clone(); lists];
    let outside = |level: &Level| {
        if low && level.min > 0 {
            level.min as usize - 1
        } else {
            level.max as usize + 1
        }
    };
    match plant {
        Plant::Outer => {
            let length = grid.levels[0].max as usize + 1;
            shapes[0] = with_first(shape, 0, length, &row(grid, 1));
        }
        Plant::Row(depth) => {
            let length = outside(&grid.levels[depth]);
            shapes[0] = with_first(shape, depth, length, &row(grid, depth + 1));
        }
        Plant::Range | Plant::Flat | Plant::Missing => {}
        Plant::Ragged(depth) => {
            if shape.lengths(depth).len() < 2 {
                return None;
            }
            let level = &grid.levels[depth];
            let first = shape.lengths(depth)[0];
            let other = (level.min.max(1) as usize..=level.max as usize).find(|&n| n != first)?;
            shapes = vec![with_last(shape, depth, other); lists];
        }
        Plant::Shapes(depth) => {
            let level = &grid.levels[depth];
            let first = shape.lengths(depth)[0];
            let least = match (depth, grid.encoding) {
                (0, _) | (_, Encoding::Json) => level.min,
                (_, Encoding::Binary) => level.min.max(1),
            };
            let other = (least as usize..=level.max as usize).find(|&n| n != first)?;
            shapes[1] = with_first(shape, depth, other, &row(grid, depth + 1));
        }
    }
    Some(shapes)
}

fn refused(
    grid: &Grid,
    plant: Plant,
    lists: Lists,
    trailer: Option<u64>,
    spelling: &mut u64,
    reversed: bool,
) -> Option<Refused> {
    let mut arguments: Vec<(String, Given)> = lists
        .iter()
        .enumerate()
        .map(|(index, tree)| (format!("a{index}"), given_tree(tree, spelling)))
        .collect();
    let depth = grid.levels.len();
    let (kind, code, stage, argument, at) = match plant {
        Plant::Outer => (
            RefusedKind::ListValue,
            "list_length",
            Stage::Argument(0),
            Some(0),
            "a0".to_string(),
        ),
        Plant::Row(at) => (
            RefusedKind::ListValue,
            "list_length",
            Stage::Argument(0),
            Some(0),
            first_path("a0", at),
        ),
        Plant::Range => {
            let kind = grid.inner.kinds()[0];
            arguments[0].1 = replace_first(&arguments[0].1, kind.outside().given(false))?;
            (
                RefusedKind::ListValue,
                "out_of_range",
                Stage::Argument(0),
                Some(0),
                first_path("a0", depth),
            )
        }
        Plant::Flat => {
            let level = &grid.levels[0];
            let length = level.min.max(1) as usize;
            let kind = grid.inner.kinds()[0];
            let value = match kind {
                Kind::I16 { .. } => Val::I(1),
                Kind::F32 { .. } => Val::F(1.0),
                Kind::U8 | Kind::U16 { .. } => Val::U(1),
            };
            arguments[0].1 = Given::List(vec![value.given(false); length]);
            (
                RefusedKind::ListValue,
                "wrong_type",
                Stage::Argument(0),
                Some(0),
                "a0[0]".to_string(),
            )
        }
        Plant::Ragged(_) => (
            RefusedKind::Shared,
            "bad_count",
            Stage::Count(grid.grid_entry()),
            None,
            "g".to_string(),
        ),
        Plant::Shapes(at) => (
            RefusedKind::Records,
            "bad_count",
            Stage::Field {
                entry: grid.grid_entry(),
                element: None,
            },
            None,
            match at {
                0 => "g".to_string(),
                at => first_path("g", at),
            },
        ),
        Plant::Missing => {
            arguments.remove(0);
            (
                RefusedKind::Missing,
                "missing_argument",
                Stage::Argument(0),
                Some(0),
                "a0".to_string(),
            )
        }
    };
    if let Some(value) = trailer {
        arguments.push((grid.trailer_argument(), Val::U(value).given(false)));
    }
    if reversed {
        arguments.reverse();
    }
    let at = Some(at);
    Some(Refused {
        set: "lab_v1".to_string(),
        command: grid.command(),
        arguments,
        target: None,
        link: Vec::new(),
        code,
        at: at.clone(),
        faults: vec![Fault {
            kind,
            code,
            stage,
            argument,
            at,
        }],
    })
}

/// A given list with its first value, every index 0, replaced.
fn replace_first(given: &Given, value: Given) -> Option<Given> {
    let Given::List(items) = given else {
        return Some(value);
    };
    let mut items = items.clone();
    let first = items.first_mut()?;
    *first = replace_first(first, value)?;
    Some(Given::List(items))
}

// ---- Damaged payloads ------------------------------------------------------

/// What decoding a damaged binary payload as `grid`'s packet gives
/// (`spec/encoding.md` §7, `decoding.md` §5): the first error's code and
/// what it names, or none when it decodes. Each level's count is checked
/// against the bits left before its elements are read, as count × size
/// for elements of an exact size, else a bit each (§5.5); an inner array
/// of no elements is `empty_element`; then every record's constant
/// (§7.3), then each list argument's lengths, level by level (§7.4).
fn binary_error(grid: &Grid, payload: &[u8]) -> Option<(&'static str, Option<String>)> {
    if payload.first() != Some(&grid.op()) {
        return Some(("no_packet", None));
    }
    let mut reader = Reader {
        grid,
        payload,
        at: 8,
        held: Vec::new(),
        constants: Vec::new(),
    };
    let fail = |code, path: &str| Some((code, Some(path.to_string())));
    for (_, name) in grid.count_fields() {
        let Some(n) = reader.byte() else {
            return fail("past_end", name);
        };
        reader.held.push((name.to_string(), u64::from(n)));
    }
    let shape = match reader.level(0, "g") {
        Ok(shape) => shape,
        Err((code, path)) => return fail(code, &path),
    };
    if grid.trailer && reader.byte().is_none() {
        return fail("past_end", "t");
    }
    if let Inner::Records {
        constant: Some((_, value)),
        ..
    } = &grid.inner
        && let Some((path, _)) = reader.constants.iter().find(|(_, found)| found != value)
    {
        return fail("wrong_constant", &format!("{path}.k"));
    }
    misfit(&grid.levels, &shape, "a0").map(|path| ("list_length", Some(path)))
}

/// The first list in `tree`, depth first, whose length its level's bounds
/// don't allow, by its path from `path`.
fn misfit(levels: &[Level], tree: &Tree<()>, path: &str) -> Option<String> {
    if !levels.first()?.holds(tree.len()) {
        return Some(path.to_string());
    }
    match tree {
        Tree::Lists(lists) => lists
            .iter()
            .enumerate()
            .find_map(|(at, list)| misfit(&levels[1..], list, &format!("{path}[{at}]"))),
        Tree::Values(_) => None,
    }
}

/// A binary payload read as a grid's packet.
struct Reader<'g> {
    grid: &'g Grid,
    payload: &'g [u8],
    at: u64,
    /// Each count field's value.
    held: Vec<(String, u64)>,
    /// Each record's constant, as read, by the record's path.
    constants: Vec<(String, u8)>,
}

impl Reader<'_> {
    fn bits(&self) -> u64 {
        self.payload.len() as u64 * 8
    }

    fn byte(&mut self) -> Option<u8> {
        let byte = *self.payload.get(usize::try_from(self.at / 8).ok()?)?;
        self.at += 8;
        Some(byte)
    }

    /// The exact size of an element of the arrays at `depth`, if it has
    /// one: a scalar's or record's, or an inner array's of a fixed count.
    fn exact(&self, depth: usize) -> Option<u64> {
        let levels = &self.grid.levels;
        if depth + 1 >= levels.len() {
            return Some(self.grid.inner.bits());
        }
        match levels[depth + 1].count {
            Count::Fixed(n) => Some(self.exact(depth + 1)? * u64::from(n)),
            _ => None,
        }
    }

    /// The arrays at `depth`, from where the reader is, as the shape of
    /// their lists.
    fn level(&mut self, depth: usize, path: &str) -> Result<Tree<()>, (&'static str, String)> {
        let leaf = depth + 1 == self.grid.levels.len();
        let count = match &self.grid.levels[depth].count {
            Count::Fixed(n) => Some(u64::from(*n)),
            Count::Field(name) => self
                .held
                .iter()
                .find(|(held, _)| held == name)
                .map(|(_, n)| *n),
            Count::Remaining | Count::Json => None,
        };
        let mut lists = Vec::new();
        let mut values = 0;
        let mut index = 0_u64;
        loop {
            match count {
                Some(n) if index >= n => break,
                None if self.at >= self.bits() => break,
                _ => {}
            }
            if index == 0
                && let Some(n) = count
            {
                let each = self.exact(depth).unwrap_or(1);
                if self.at + n * each > self.bits() {
                    return Err(("past_end", path.to_string()));
                }
            }
            let item = format!("{path}[{index}]");
            if leaf {
                self.element(&item)?;
                values += 1;
            } else {
                let start = self.at;
                let list = self.level(depth + 1, &item)?;
                if self.at == start {
                    return Err(("empty_element", item));
                }
                lists.push(list);
            }
            index += 1;
        }
        Ok(if leaf {
            Tree::Values(vec![(); values])
        } else {
            Tree::Lists(lists)
        })
    }

    /// One innermost element at `path`: its bits, and a record's constant.
    fn element(&mut self, path: &str) -> Result<(), (&'static str, String)> {
        let bits = self.grid.inner.bits();
        if self.at + bits > self.bits() {
            return Err(("past_end", path.to_string()));
        }
        if let Inner::Records {
            fields,
            constant: Some((first, _)),
        } = &self.grid.inner
        {
            let offset = if *first {
                0
            } else {
                fields.iter().map(|kind| kind.bits()).sum()
            };
            let at = usize::try_from((self.at + offset) / 8).unwrap_or(usize::MAX);
            if let Some(byte) = self.payload.get(at) {
                self.constants.push((path.to_string(), *byte));
            }
        }
        self.at += bits;
        Ok(())
    }
}

/// A damaged payload for one of `grid`'s valid requests, and what decoding
/// it gives, or none when the drawn request can't take the damage.
fn garbling(grid: Grid) -> BoxedStrategy<Option<Garbled>> {
    let kinds = match grid.encoding {
        Encoding::Binary => vec![
            GarbledKind::Cut,
            GarbledKind::Count,
            GarbledKind::ListLength,
            GarbledKind::RecordConstant,
            GarbledKind::MoreBytes,
        ],
        Encoding::Json => vec![
            GarbledKind::Missing,
            GarbledKind::WrongType,
            GarbledKind::Null,
            GarbledKind::RecordConstant,
        ],
    };
    let depth = grid.levels.len() - 1;
    (
        Just(grid.clone()),
        proptest::sample::select(kinds),
        reaching(&grid, depth, true, false),
        any::<u64>(),
    )
        .prop_flat_map(|(grid, kind, shape, pick)| {
            let lists = fill(&grid, shape);
            (Just(grid), Just(kind), lists, Just(pick))
        })
        .prop_map(|(grid, kind, lists, pick)| match grid.encoding {
            Encoding::Binary => binary_garbled(&grid, kind, &lists, pick),
            Encoding::Json => json_garbled(&grid, kind, &lists),
        })
        .boxed()
}

fn garbled(grid: &Grid, kind: GarbledKind, payload: Vec<u8>, planted: String) -> Option<Garbled> {
    let (code, at) = match grid.encoding {
        Encoding::Binary => binary_error(grid, &payload)?,
        Encoding::Json => json_error(grid, kind)?,
    };
    Some(Garbled {
        set: "lab_v1".to_string(),
        payload,
        encoding: grid.encoding,
        metadata: Vec::new(),
        code,
        at,
        kind,
        planted,
    })
}

fn binary_garbled(grid: &Grid, kind: GarbledKind, lists: &Lists, pick: u64) -> Option<Garbled> {
    let trailer = grid.trailer.then_some(7);
    let cells = elements(lists);
    let held = counts(grid, lists);
    let payload = binary_payload(grid, &held, &cells, trailer);
    match kind {
        GarbledKind::Cut => {
            // Somewhere after the key, short of the end.
            let length = 1 + (pick as usize) % payload.len().saturating_sub(1).max(1);
            let cut = payload[..length.min(payload.len() - 1).max(1)].to_vec();
            garbled(grid, kind, cut, format!("cut to {length} bytes"))
        }
        GarbledKind::Count => {
            // An inner count field, below the first level, holding 0.
            let (depth, _) = grid
                .count_fields()
                .into_iter()
                .find(|(depth, _)| *depth > 0)?;
            let place = 1 + grid
                .count_fields()
                .iter()
                .position(|(at, _)| *at == depth)?;
            let mut damaged = payload;
            damaged[place] = 0;
            garbled(
                grid,
                kind,
                damaged,
                format!("count field of level {depth} 0"),
            )
        }
        GarbledKind::ListLength => {
            // A level a field or the rest of the payload counts holding one
            // list more than its bounds allow, every list of it.
            let depth = grid.levels.iter().position(|level| {
                matches!(level.count, Count::Field(_) | Count::Remaining) && level.max < 255
            })?;
            let mut lengths: Vec<usize> = lists[0]
                .lengths(0)
                .into_iter()
                .chain(
                    (1..grid.levels.len())
                        .map(|at| lists[0].lengths(at).first().copied().unwrap_or(1).max(1)),
                )
                .collect();
            lengths[0] = lengths[0].max(1);
            lengths[depth] = grid.levels[depth].max as usize + 1;
            let shape = uniform(&lengths);
            let kinds = grid.inner.kinds();
            let longer: Lists = kinds
                .iter()
                .map(|kind| {
                    let value = match kind {
                        Kind::I16 { .. } => Val::I(1),
                        Kind::F32 { .. } => Val::F(1.0),
                        Kind::U8 | Kind::U16 { .. } => Val::U(1),
                    };
                    shape.refill(&mut std::iter::repeat(value))
                })
                .collect();
            let held = counts(grid, &longer);
            let payload = binary_payload(grid, &held, &elements(&longer), trailer);
            garbled(
                grid,
                kind,
                payload,
                format!("level {depth} past its bounds"),
            )
        }
        GarbledKind::RecordConstant => {
            let Inner::Records {
                constant: Some((first, value)),
                fields,
            } = &grid.inner
            else {
                return None;
            };
            // The first record's constant, after the key and count fields.
            if cells.values().is_empty() {
                return None;
            }
            let offset = if *first {
                0
            } else {
                fields.iter().map(|kind| kind.bits() as usize / 8).sum()
            };
            let mut damaged = payload;
            let place = 1 + held.len() + offset;
            damaged[place] = value.wrapping_add(1);
            garbled(
                grid,
                kind,
                damaged,
                "the first record's constant".to_string(),
            )
        }
        GarbledKind::MoreBytes => {
            if grid.levels[0].count != Count::Remaining {
                return None;
            }
            let row_bits =
                grid.levels[1..]
                    .iter()
                    .fold(grid.inner.bits(), |bits, level| match level.count {
                        Count::Fixed(n) => bits * u64::from(n),
                        _ => bits,
                    });
            let row = (row_bits / 8) as usize;
            if row < 2 {
                return None;
            }
            let more = 1 + (pick as usize) % (row - 1);
            let mut damaged = payload;
            damaged.extend(std::iter::repeat_n(0, more));
            garbled(grid, kind, damaged, format!("{more} bytes of one more row"))
        }
        _ => None,
    }
}

/// What decoding a damaged JSON payload gives (`spec/encoding.md` §7):
/// the grid gone is `missing_value`; a number for a row `wrong_type`
/// there; `null` for the first value or record `wrong_type` at the first
/// list argument's value there (§7.4); the first record's constant
/// changed `wrong_constant`.
fn json_error(grid: &Grid, kind: GarbledKind) -> Option<(&'static str, Option<String>)> {
    let depth = grid.levels.len();
    let named = |code, path: String| Some((code, Some(path)));
    match kind {
        GarbledKind::Missing => named("missing_value", "g".to_string()),
        GarbledKind::WrongType => named("wrong_type", "g[0]".to_string()),
        GarbledKind::Null => named("wrong_type", first_path("a0", depth)),
        GarbledKind::RecordConstant => {
            named("wrong_constant", format!("{}.k", first_path("g", depth)))
        }
        _ => None,
    }
}

fn json_garbled(grid: &Grid, kind: GarbledKind, lists: &Lists) -> Option<Garbled> {
    let elements = elements(lists);
    let mut grid_canon = canon_tree(grid, &elements);
    let depth = grid.levels.len();
    let planted = match kind {
        GarbledKind::Missing => "the grid gone",
        GarbledKind::WrongType => {
            let Canon::Array(rows) = &mut grid_canon else {
                return None;
            };
            *rows.first_mut()? = Canon::Int(7);
            "a number for its first row"
        }
        GarbledKind::Null => {
            *first_canon(&mut grid_canon, depth)? = Canon::Null;
            "null for its first value"
        }
        GarbledKind::RecordConstant => {
            let Inner::Records {
                constant: Some((_, value)),
                ..
            } = &grid.inner
            else {
                return None;
            };
            let Canon::Object(members) = first_canon(&mut grid_canon, depth)? else {
                return None;
            };
            let constant = members.iter_mut().find(|(name, _)| name == "k")?;
            constant.1 = Canon::Int(i128::from(*value) + 1);
            "the first record's constant"
        }
        _ => return None,
    };
    let mut members = vec![("op".to_string(), Canon::Str(grid.packet()))];
    if kind != GarbledKind::Missing {
        members.push(("g".to_string(), grid_canon));
    }
    if grid.trailer {
        members.push(("t".to_string(), Canon::Int(7)));
    }
    let payload = write(&Canon::Object(members)).into_bytes();
    garbled(grid, kind, payload, planted.to_string())
}

/// The first value `depth` arrays deep, every index 0.
fn first_canon(canon: &mut Canon, depth: usize) -> Option<&mut Canon> {
    match (canon, depth) {
        (canon, 0) => Some(canon),
        (Canon::Array(items), depth) => first_canon(items.first_mut()?, depth - 1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;

    use super::*;

    /// How many of each refused code and path kind, and each damage kind
    /// and code, the strategy makes over `cases` cases.
    fn tally(strategy: BoxedStrategy<Commands>, cases: usize) -> BTreeMap<String, usize> {
        let mut runner = TestRunner::deterministic();
        let mut found = BTreeMap::new();
        for _ in 0..cases {
            let case = strategy.new_tree(&mut runner).unwrap().current();
            *found.entry("requests".to_string()).or_default() += case.requests.len();
            for refused in &case.refused {
                let key = format!("refused {:?} {}", refused.faults[0].kind, refused.code);
                *found.entry(key).or_default() += 1;
            }
            for garbled in &case.garbled {
                let key = format!("garbled {:?} {}", garbled.kind, garbled.code);
                *found.entry(key).or_default() += 1;
            }
        }
        found
    }

    /// Every fault each strategy plants comes up, with every code it gives.
    #[test]
    fn every_fault_is_planted() {
        let binary = tally(grid_commands(), 300);
        for key in [
            "refused ListValue list_length",
            "refused ListValue out_of_range",
            "refused ListValue wrong_type",
            "refused Shared bad_count",
            "refused Records bad_count",
            "refused Missing missing_argument",
            "garbled Cut past_end",
            "garbled Count empty_element",
            "garbled ListLength list_length",
            "garbled RecordConstant wrong_constant",
            "garbled MoreBytes past_end",
        ] {
            assert!(binary.contains_key(key), "binary {key}: {binary:#?}");
        }
        let json = tally(json_grid_commands(), 300);
        for key in [
            "refused ListValue list_length",
            "refused ListValue out_of_range",
            "refused ListValue wrong_type",
            "refused Records bad_count",
            "refused Missing missing_argument",
            "garbled Missing missing_value",
            "garbled WrongType wrong_type",
            "garbled Null wrong_type",
            "garbled RecordConstant wrong_constant",
        ] {
            assert!(json.contains_key(key), "json {key}: {json:#?}");
        }
    }
}
