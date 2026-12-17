//! Layouts of bits (IR 2.6): families of either byte order that number
//! bits from either end of a byte, `align` entries, and fields of every
//! width that come and go by the bits of a presence field, in packets,
//! structs and arrays. Apart from the other layouts' placer, whose varying
//! entries are whole bytes: here nothing is, unless an align says so.
//!
//! The rules are this module's own reading of `spec/decoding.md` §2.1 and
//! §5.2: [`judge`] works out where each entry can start, which places
//! within a byte it can start at, and what that makes wrong. Valid layouts
//! are built with it, an align put in where an entry would be refused
//! without one; [`bits_validation`] leaves entries as they're drawn and
//! says what validation refuses.

use std::collections::{BTreeMap, BTreeSet};

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use serde_json::{Map, Value, json};

use super::{
    Damage, Encoded, Encoding, Engineering, EventTime, Expected, Failure, Message, Place, Problem,
    Raw, Route, Sample, Telemetry,
};

/// How a family lays values out: its byte order, and which end of a byte
/// it numbers bits from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Order {
    little: bool,
    /// From the least significant bit of each byte.
    lsb: bool,
}

impl Order {
    /// A value's, in the other byte order where it names its own.
    fn own(self, named: bool) -> Order {
        Order {
            little: self.little != named,
            ..self
        }
    }

    /// Whether a value's bits run on from one byte to the next (§2.1):
    /// little-endian from the least significant bit, big-endian from the
    /// most.
    fn runs_on(self) -> bool {
        self.little == self.lsb
    }
}

/// What a number is, and its bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Num {
    Uint(u32),
    Int(u32),
    Float(u32),
    Bool,
}

impl Num {
    fn bits(self) -> u64 {
        match self {
            Num::Uint(bits) | Num::Int(bits) | Num::Float(bits) => u64::from(bits),
            Num::Bool => 1,
        }
    }

    fn json(self) -> (&'static str, u64) {
        let name = match self {
            Num::Uint(_) => "uint",
            Num::Int(_) => "int",
            Num::Float(_) => "float",
            Num::Bool => "bool",
        };
        (name, self.bits())
    }

    /// The type of a param that takes its values as they are.
    fn param(self) -> &'static str {
        match self {
            Num::Uint(_) => "u64",
            Num::Int(_) => "i64",
            Num::Float(_) => "f64",
            Num::Bool => "bool",
        }
    }

    /// A value from random bits: the bits it writes, and what they read as.
    fn value(self, random: u64) -> (u64, Raw) {
        let bits = self.bits();
        let low = if bits == 64 {
            random
        } else {
            random & ((1 << bits) - 1)
        };
        match self {
            Num::Uint(_) => (low, Raw::Uint(low)),
            Num::Bool => (low, Raw::Bool(low == 1)),
            Num::Int(_) => {
                // Two's complement: the top bit counts negative.
                let negative = low >> (bits - 1) == 1;
                let value = i128::from(low) - if negative { 1_i128 << bits } else { 0 };
                (low, Raw::Int(i64::try_from(value).unwrap_or(i64::MIN)))
            }
            // Finite, so it has an engineering value of good quality.
            Num::Float(32) => {
                let value = (random as u32 as f32) / 1024.0 - 1000.0;
                (u64::from(value.to_bits()), Raw::Float(f64::from(value)))
            }
            Num::Float(_) => {
                let value = (random as f64) / 1024.0 - 1e15;
                (value.to_bits(), Raw::Float(value))
            }
        }
    }
}

/// A number field's or element's shape. `named` gives it the byte order
/// that isn't its family's, spelled. One that's `mapped` is a param's in a
/// telemetry packet and an argument's in a command's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Number {
    kind: Num,
    named: bool,
    mapped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Number(String, Number),
    /// Bytes of a fixed length, which start on a byte.
    Bytes(String, u32),
    Padding(u32),
    Align,
    Struct(String, Type),
    Array(String, Count, Element),
}

impl Node {
    /// Whether a command's argument gives it its value. Bytes are never a
    /// constant here.
    fn mapped(&self) -> bool {
        match self {
            Node::Number(_, number) => number.mapped,
            Node::Bytes(..) => true,
            _ => false,
        }
    }
}

/// A struct type, used by the one entry that holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Type {
    name: String,
    entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Count {
    Fixed(u32),
    /// As many as a field of this many bits says, and `add` more.
    Field {
        name: String,
        bits: u32,
        add: u32,
    },
    /// As many as there are before the packet ends.
    Rest,
}

impl Count {
    /// The most there can be, if there's a most.
    fn most(&self) -> Option<u64> {
        match self {
            Count::Fixed(count) => Some(u64::from(*count)),
            Count::Field { bits, add, .. } => Some((1 << bits) - 1 + u64::from(*add)),
            Count::Rest => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Element {
    Number(Number),
    Struct(Type),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    offset: Option<u64>,
    /// Present where this bit of the container's `present` field is set.
    when: Option<u32>,
    node: Node,
}

impl Entry {
    fn plain(node: Node) -> Entry {
        Entry {
            offset: None,
            when: None,
            node,
        }
    }
}

// ---- The rules --------------------------------------------------------------

/// The places within a byte something can start at, or the sizes modulo 8
/// it can have (§5.2).
type Residues = BTreeSet<u64>;

/// What a container's, entry's or element's size is (§5.2).
#[derive(Debug, Clone)]
struct Extent {
    least: u64,
    most: u64,
    residues: Residues,
    /// It holds something checked from where the container starts, so it
    /// starts on a byte.
    from_byte: bool,
}

/// Adds every sum modulo 8.
fn sums(a: &Residues, b: &Residues) -> Residues {
    a.iter()
        .flat_map(|x| b.iter().map(move |y| (x + y) % 8))
        .collect()
}

fn one(residue: u64) -> Residues {
    Residues::from([residue % 8])
}

/// What validation refuses, each with the entry it's about, as a JSON
/// Pointer into the bundle. An overlap is between two entries, so it has
/// none.
type Found = BTreeSet<(&'static str, String)>;

/// Where an entry is, for what's found wrong with it.
#[derive(Clone, Copy)]
struct At<'a> {
    container: &'a str,
    entry: usize,
}

impl At<'_> {
    fn wrong(self, code: &'static str, found: &mut Found) {
        let At { container, entry } = self;
        found.insert((code, format!("{container}/entries/{entry}")));
    }
}

/// Where a struct type is in the bundle.
fn type_at(name: &str) -> String {
    format!("/sets/0/types/{name}")
}

/// A number that can start at each of `starts`: what's wrong there, and
/// whether a struct holding it starts on a byte (§2.1, §5.2).
fn judge_number(
    number: Number,
    starts: &Residues,
    order: Order,
    at: At<'_>,
    found: &mut Found,
) -> bool {
    let bits = number.kind.bits();
    if number.kind == Num::Bool {
        return false;
    }
    let inside = |start: &u64| start + bits <= 8;
    if !order.own(number.named).runs_on() {
        // Whole bytes on byte boundaries, or inside one byte.
        let placed = |start: &u64| inside(start) || (*start == 0 && bits.is_multiple_of(8));
        if !starts.iter().all(placed) {
            at.wrong("alignment", found);
        }
    }
    if number.named && starts.iter().all(inside) {
        at.wrong("byte_order", found);
    }
    // One of another size that doesn't run on has no place to start at all.
    let placed_by_byte = bits < 8 || bits.is_multiple_of(8);
    (!order.own(number.named).runs_on() && placed_by_byte) || (number.named && bits <= 8)
}

/// The bits an entry takes, from its container's start.
#[derive(Debug, Clone, Copy)]
struct Taken {
    /// Which run of entries it's in: an offset starts another.
    run: usize,
    /// Whether every message has it.
    always: bool,
    /// From the first bit it can take to the last.
    can: (u64, u64),
    /// Those it takes wherever it starts.
    sure: (u64, u64),
}

impl Taken {
    /// Whether the two share a bit they mustn't: those of different runs
    /// do, unless one that comes and goes reads some of the other's
    /// another way.
    fn overlaps(self, other: Taken) -> bool {
        let share = self.can.0 < other.can.1 && other.can.0 < self.can.1;
        let reads =
            |inner: Taken, outer: Taken| outer.sure.0 <= inner.can.0 && inner.can.1 <= outer.sure.1;
        let alternative = match (self.always, other.always) {
            (true, true) => false,
            (false, false) => true,
            (true, false) => reads(other, self),
            (false, true) => reads(self, other),
        };
        self.run != other.run && share && !alternative
    }
}

/// The entries of the container at `container` from its start, each where
/// §5.2 puts it.
fn judge(container: &str, entries: &[Entry], order: Order, found: &mut Found) -> Extent {
    let (mut least, mut most) = (0, 0);
    let mut starts = one(0);
    let mut whole = Extent {
        least: 0,
        most: 0,
        residues: Residues::new(),
        from_byte: false,
    };
    let mut run = 0;
    let mut every_end = Residues::new();
    let mut taken: Vec<Taken> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let at = At {
            container,
            entry: index,
        };
        if let Some(offset) = entry.offset {
            (least, most, starts) = (offset, offset, one(offset));
            run = index + 1;
        }
        let (size, ends) = if entry.node == Node::Align {
            whole.from_byte = true;
            let skips = |start: &u64| (8 - start) % 8;
            let size = Extent {
                least: starts.iter().map(skips).min().unwrap_or(0),
                most: starts.iter().map(skips).max().unwrap_or(0),
                residues: Residues::new(),
                from_byte: false,
            };
            let up = |at: u64| at.div_ceil(8) * 8;
            (size, (up(least), up(most), one(0)))
        } else {
            let mut size = judge_node(&entry.node, &starts, order, at, found);
            whole.from_byte |= size.from_byte;
            if entry.when.is_some() {
                size.least = 0;
                size.residues.insert(0);
            }
            let ends = (
                least + size.least,
                most + size.most,
                sums(&starts, &size.residues),
            );
            (size, ends)
        };
        if ends.1 > least && size.most > 0 {
            taken.push(Taken {
                run,
                always: entry.when.is_none(),
                can: (least, ends.1),
                sure: (most, least + size.least),
            });
        }
        if entry.when.is_none() {
            whole.least = whole.least.max(ends.0);
        }
        whole.most = whole.most.max(ends.1);
        every_end.extend(ends.2.iter().copied());
        (least, most, starts) = ends;
    }
    // It ends where its furthest entry does: the last, or with offsets any.
    whole.residues = if whole.least == whole.most {
        one(whole.most)
    } else if run > 0 {
        every_end
    } else {
        starts
    };
    for (index, a) in taken.iter().enumerate() {
        if taken[index + 1..].iter().any(|b| a.overlaps(*b)) {
            found.insert(("overlap", String::new()));
        }
    }
    whole
}

/// An entry's own size, wherever it starts, and what's wrong where it can.
fn judge_node(
    node: &Node,
    starts: &Residues,
    order: Order,
    at: At<'_>,
    found: &mut Found,
) -> Extent {
    let fixed = |bits: u64, from_byte: bool| Extent {
        least: bits,
        most: bits,
        residues: one(bits),
        from_byte,
    };
    let on_byte = |from_byte: bool, starts: &Residues, found: &mut Found| {
        if from_byte && *starts != one(0) {
            at.wrong("alignment", found);
        }
    };
    match node {
        Node::Number(_, number) => {
            let from_byte = judge_number(*number, starts, order, at, found);
            fixed(number.kind.bits(), from_byte)
        }
        Node::Bytes(_, bytes) => {
            on_byte(true, starts, found);
            fixed(8 * u64::from(*bytes), true)
        }
        Node::Padding(bits) => fixed(u64::from(*bits), false),
        Node::Align => fixed(0, true),
        Node::Struct(_, ty) => {
            let size = judge(&type_at(&ty.name), &ty.entries, order, found);
            on_byte(size.from_byte, starts, found);
            size
        }
        Node::Array(_, count, element) => {
            let size = match element {
                // Placed at each element's start, below.
                Element::Number(number) => fixed(number.kind.bits(), false),
                Element::Struct(ty) => judge(&type_at(&ty.name), &ty.entries, order, found),
            };
            // Element k starts after k sizes, element 0 even of none. With no
            // most, eight of them start everywhere they ever do; and the end
            // is only on a byte if each is whole bytes, from one.
            let most = count.most().unwrap_or(8);
            if *count == Count::Rest {
                on_byte(true, starts, found);
                on_byte(true, &size.residues, found);
            }
            let mut next = starts.clone();
            let mut each = starts.clone();
            for _ in 1..most {
                next = sums(&next, &size.residues);
                each.extend(next.iter().copied());
            }
            let from_byte = match element {
                Element::Number(number) => judge_number(*number, &each, order, at, found),
                Element::Struct(_) => {
                    on_byte(size.from_byte, &each, found);
                    size.from_byte
                }
            };
            let least = match count {
                Count::Fixed(_) => most,
                Count::Field { .. } | Count::Rest => 0,
            };
            let residues = if size.residues == one(0) {
                one(0)
            } else if size.least != size.most {
                (0..8).collect()
            } else {
                match count {
                    Count::Fixed(_) => one(most * size.most),
                    Count::Field { .. } | Count::Rest => {
                        (0..=most).map(|k| k * size.most % 8).collect()
                    }
                }
            };
            Extent {
                least: least * size.least,
                most: most * size.most,
                residues,
                from_byte,
            }
        }
    }
}

/// A size no message changes by §5.2's *exact size*, which bounds a count
/// before its elements are read (§5.5): every entry at a static position.
fn exact(entries: &[Entry]) -> Option<u64> {
    let mut at = Some(0);
    let mut furthest = 0;
    for entry in entries {
        let end = exact_end(entry, entry.offset.or(at)?)?;
        furthest = furthest.max(end);
        at = Some(end);
    }
    Some(furthest)
}

/// Where an entry that starts at `start` in every message ends, if it ends
/// there in every message too.
fn exact_end(entry: &Entry, start: u64) -> Option<u64> {
    if entry.when.is_some() {
        return None;
    }
    let size = match &entry.node {
        Node::Align => (8 - start % 8) % 8,
        Node::Number(_, number) => number.kind.bits(),
        Node::Bytes(_, bytes) => 8 * u64::from(*bytes),
        Node::Padding(bits) => u64::from(*bits),
        Node::Struct(_, ty) => exact(&ty.entries)?,
        Node::Array(_, Count::Fixed(count), element) => u64::from(*count) * exact_element(element)?,
        Node::Array(..) => return None,
    };
    Some(start + size)
}

fn exact_element(element: &Element) -> Option<u64> {
    match element {
        Element::Number(number) => Some(number.kind.bits()),
        Element::Struct(ty) => exact(&ty.entries),
    }
}

// ---- Drawing ----------------------------------------------------------------

/// An entry as drawn, before it has a name or a place.
#[derive(Debug, Clone)]
struct Draw {
    /// How far past everything before it an offset puts it, if it has one.
    gap: Option<u8>,
    when: bool,
    shape: Shape,
}

#[derive(Debug, Clone)]
enum Shape {
    Number(Number),
    Bytes(u32),
    Padding(u32),
    Align,
    Struct(Vec<Draw>),
    /// Its count, fixed or from a field of so many bits, and what each
    /// element is.
    Array(u32, Option<(u32, u32)>, Box<Each>),
}

#[derive(Debug, Clone)]
enum Each {
    Number(Number),
    Struct(Vec<Draw>),
}

fn number() -> BoxedStrategy<Number> {
    let kind = prop_oneof![
        3 => (1_u32..=7).prop_map(Num::Uint),
        2 => (8_u32..=64).prop_map(Num::Uint),
        2 => select(vec![8_u32, 16, 24, 32, 64]).prop_map(Num::Uint),
        1 => (1_u32..=64).prop_map(Num::Int),
        1 => select(vec![32_u32, 64]).prop_map(Num::Float),
        3 => Just(Num::Bool),
    ];
    (kind, prop::bool::weighted(0.2), prop::bool::weighted(0.6))
        .prop_map(|(kind, named, mapped)| Number {
            kind,
            // Only a number has a byte order (§2.1).
            named: named && kind != Num::Bool,
            mapped,
        })
        .boxed()
}

fn draw(depth: u32) -> BoxedStrategy<Draw> {
    let plain = prop_oneof![
        8 => number().prop_map(Shape::Number),
        1 => (1_u32..=3).prop_map(Shape::Bytes),
        1 => (1_u32..=12).prop_map(Shape::Padding),
        3 => Just(Shape::Align),
    ];
    let shape = if depth == 0 {
        plain.boxed()
    } else {
        let count = || {
            (
                0_u32..=4,
                proptest::option::weighted(0.4, (1_u32..=3, 0_u32..=2)),
            )
        };
        let structs = || vec(draw(depth - 1), 1..6);
        prop_oneof![
            6 => plain,
            1 => structs().prop_map(Shape::Struct),
            1 => (count(), number()).prop_map(|((count, field), number)| {
                Shape::Array(count, field, Box::new(Each::Number(number)))
            }),
            1 => (count(), structs()).prop_map(|((count, field), entries)| {
                Shape::Array(count, field, Box::new(Each::Struct(entries)))
            }),
        ]
        .boxed()
    };
    (
        proptest::option::weighted(0.1, 0_u8..20),
        prop::bool::weighted(0.4),
        shape,
    )
        .prop_map(|(gap, when, shape)| Draw { gap, when, shape })
        .boxed()
}

/// The field whose bits say which of a container's entries are there.
const PRESENT: &str = "present";

/// Names containers' entries and types, and lays out what's drawn.
struct Namer {
    /// What the packet's types' names start with.
    packet: String,
    types: usize,
    order: Order,
    /// Keep only what validation accepts.
    valid: bool,
    /// Let entries come and go, by the bits of a field each container
    /// starts with. Every entry of a command is there.
    conditions: bool,
}

impl Namer {
    /// A container's entries after `header`.
    fn container(&mut self, header: Vec<Entry>, draws: Vec<Draw>) -> Vec<Entry> {
        let mut entries = header;
        if self.conditions {
            // Eight bits read alike at the start of a byte in any order.
            if !entries.is_empty() && self.valid {
                entries.push(Entry::plain(Node::Align));
            }
            entries.push(Entry::plain(Node::Number(
                PRESENT.to_string(),
                Number {
                    kind: Num::Uint(8),
                    named: false,
                    mapped: false,
                },
            )));
        }
        let mut bit = 0;
        for (index, draw) in draws.into_iter().enumerate() {
            let name = format!("f{index}");
            let mut added = Vec::new();
            let node = self.node(&name, draw.shape, &mut added);
            let varies = self.conditions && draw.when && node != Node::Align && bit < 8;
            let when = varies.then(|| {
                bit += 1;
                bit - 1
            });
            // What a count needs comes before its array, always there.
            for entry in added {
                self.place(&mut entries, entry);
            }
            let offset = draw.gap.filter(|_| node != Node::Align).map(|gap| {
                let most = judge("", &entries, self.order, &mut Found::new()).most;
                let gap = u64::from(gap);
                // A valid one is clear of everything; any other may not be,
                // whether it's among the entries before it or at their end.
                match (self.valid, gap) {
                    (true, _) => most + gap,
                    (false, 0..8) => most * gap / 8,
                    (false, _) => (most + gap).saturating_sub(12),
                }
            });
            self.place(&mut entries, Entry { offset, when, node });
        }
        entries
    }

    /// Adds an entry: in a valid layout, only as validation takes it, after
    /// an align if it needs one, in the family's byte order if its own
    /// changes nothing, or not at all.
    fn place(&self, entries: &mut Vec<Entry>, entry: Entry) {
        if !self.valid {
            entries.push(entry);
            return;
        }
        let takes = |entries: &[Entry]| {
            let mut found = Found::new();
            judge("", entries, self.order, &mut found);
            found.is_empty()
        };
        let unnamed = match &entry.node {
            Node::Number(name, number) => Some(Node::Number(
                name.clone(),
                Number {
                    named: false,
                    ..*number
                },
            )),
            Node::Array(name, count, Element::Number(number)) => Some(Node::Array(
                name.clone(),
                count.clone(),
                Element::Number(Number {
                    named: false,
                    ..*number
                }),
            )),
            _ => None,
        };
        let spelled = std::iter::once(entry.node.clone()).chain(unnamed);
        for node in spelled {
            for aligned in [false, true] {
                let mut tried = entries.clone();
                if aligned {
                    tried.push(Entry::plain(Node::Align));
                }
                tried.push(Entry {
                    // After an align it needs no offset of its own.
                    offset: entry.offset.filter(|_| !aligned),
                    when: entry.when,
                    node: node.clone(),
                });
                if takes(&tried) {
                    *entries = tried;
                    return;
                }
            }
        }
    }

    fn node(&mut self, name: &str, shape: Shape, added: &mut Vec<Entry>) -> Node {
        let name = name.to_string();
        match shape {
            Shape::Number(number) => Node::Number(name, number),
            Shape::Bytes(bytes) => Node::Bytes(name, bytes),
            Shape::Padding(bits) => Node::Padding(bits),
            Shape::Align => Node::Align,
            Shape::Struct(draws) => {
                let ty = self.ty(draws);
                Node::Struct(name, ty)
            }
            Shape::Array(count, field, each) => {
                let element = match *each {
                    Each::Number(number) => Element::Number(number),
                    Each::Struct(draws) => Element::Struct(self.ty(draws)),
                };
                let count = match field {
                    None => Count::Fixed(count),
                    Some((bits, add)) => {
                        let counter = format!("{name}_n");
                        let number = Number {
                            kind: Num::Uint(bits),
                            named: false,
                            mapped: false,
                        };
                        added.push(Entry::plain(Node::Number(counter.clone(), number)));
                        Count::Field {
                            name: counter,
                            bits,
                            add,
                        }
                    }
                };
                Node::Array(name, count, element)
            }
        }
    }

    fn ty(&mut self, draws: Vec<Draw>) -> Type {
        let name = format!("{}_t{}", self.packet, self.types);
        self.types += 1;
        let mut entries = self.container(Vec::new(), draws);
        // A command's array is as long as its records' lists (encoding.md
        // §3.6), so they take one at least.
        if !self.conditions && !entries.iter().any(|entry| entry.node.mapped()) {
            let last = Number {
                kind: Num::Uint(8),
                named: false,
                mapped: true,
            };
            let last = Entry::plain(Node::Number("last".to_string(), last));
            self.place(&mut entries, last);
        }
        Type { name, entries }
    }
}

// ---- The bundle -------------------------------------------------------------

/// What a container's params are called after: its packet's or type's name.
fn param(holder: &str, name: &str) -> String {
    format!("{holder}.{name}")
}

/// Values given to numbers, by their container's params' prefix and their
/// own name: every other is drawn.
type Values = BTreeMap<(String, String), u64>;

/// What a number's or bytes' value comes from or goes to: the key that
/// says so, and what it holds.
type Keyed = Option<(&'static str, Value)>;

/// Writes containers' entries, and adds what they map to the catalog and
/// their struct types to the set.
struct Written<'a> {
    order: Order,
    catalog: Catalog<'a>,
    types: &'a mut Map<String, Value>,
}

enum Catalog<'a> {
    /// The params a telemetry set's packets give values.
    Params(&'a mut Map<String, Value>),
    /// The arguments a command's packet takes.
    Arguments(commands::Arguments<'a>),
}

impl Written<'_> {
    fn number(&mut self, number: Number, holder: &str, name: &str) -> (Map<String, Value>, Keyed) {
        let (ty, bits) = number.kind.json();
        let mut keys = Map::new();
        keys.insert("type".to_string(), json!(ty));
        keys.insert("size_bits".to_string(), json!(bits));
        if number.named {
            let name = if self.order.little { "big" } else { "little" };
            keys.insert("byte_order".to_string(), json!(name));
        }
        let keyed = match &mut self.catalog {
            Catalog::Params(params) => number.mapped.then(|| {
                let name = param(holder, name);
                let ty = json!({ "type": number.kind.param() });
                params.insert(name.clone(), ty);
                ("canonical", json!(name))
            }),
            Catalog::Arguments(arguments) => arguments.number(number, holder, name),
        };
        (keys, keyed)
    }

    fn ty(&mut self, ty: &Type) -> Value {
        let entries = self.entries(&ty.name, &ty.entries);
        self.types
            .insert(ty.name.clone(), json!({ "entries": entries }));
        json!(ty.name)
    }

    fn entries(&mut self, holder: &str, entries: &[Entry]) -> Vec<Value> {
        entries
            .iter()
            .map(|entry| {
                let mut shown = match &entry.node {
                    Node::Number(name, number) => {
                        let (mut keys, keyed) = self.number(*number, holder, name);
                        keys.insert("kind".to_string(), json!("field"));
                        keys.insert("name".to_string(), json!(name));
                        keys.extend(keyed.map(|(key, value)| (key.to_string(), value)));
                        Value::Object(keys)
                    }
                    Node::Bytes(name, bytes) => {
                        let mut field = json!({
                            "kind": "field", "name": name, "type": "bytes",
                            "length": { "kind": "fixed", "bytes": bytes } });
                        if let Catalog::Arguments(arguments) = &mut self.catalog {
                            field["argument"] = arguments.bytes(holder, name);
                        }
                        field
                    }
                    Node::Padding(bits) => json!({ "kind": "padding", "size_bits": bits }),
                    Node::Align => json!({ "kind": "align" }),
                    Node::Struct(name, ty) => {
                        json!({ "kind": "struct", "name": name, "struct": self.ty(ty) })
                    }
                    Node::Array(name, count, element) => {
                        if let Catalog::Arguments(arguments) = &mut self.catalog {
                            arguments.list = Some(count.clone());
                        }
                        let count = match count {
                            Count::Fixed(count) => json!({ "kind": "fixed", "count": count }),
                            Count::Field { name, add, .. } => {
                                let mut from = json!({ "kind": "field", "field": name });
                                if *add > 0 {
                                    from["add"] = json!(add);
                                }
                                from
                            }
                            Count::Rest => json!({ "kind": "remaining" }),
                        };
                        let mut array = json!({ "kind": "array", "name": name, "count": count });
                        array["element"] = match element {
                            Element::Number(number) => {
                                let (mut keys, keyed) = self.number(*number, holder, name);
                                keys.insert("kind".to_string(), json!("scalar"));
                                if let Some((key, value)) = keyed {
                                    array[key] = value;
                                }
                                Value::Object(keys)
                            }
                            Element::Struct(ty) => {
                                json!({ "kind": "struct", "name": self.ty(ty) })
                            }
                        };
                        if let Catalog::Arguments(arguments) = &mut self.catalog {
                            arguments.list = None;
                        }
                        array
                    }
                };
                if let Some(offset) = entry.offset {
                    shown["offset_bits"] = json!(offset);
                }
                if let Some(bit) = entry.when {
                    shown["when"] = json!({ "kind": "compare", "field": PRESENT,
                                            "op": "mask_any", "value": 1 << bit });
                }
                shown
            })
            .collect()
    }
}

/// A packet's name and entries.
type Laid = (String, Vec<Entry>);

fn bundle(order: Order, alias: &Value, packets: &[Laid]) -> Value {
    let (mut params, mut types) = (Map::new(), Map::new());
    let mut written = Written {
        order,
        catalog: Catalog::Params(&mut params),
        types: &mut types,
    };
    let packets: Vec<Value> = packets
        .iter()
        .enumerate()
        .map(|(index, (name, entries))| {
            let entries = written.entries(&name.to_lowercase(), entries);
            json!({ "name": name, "identify": { ID: index + 1 }, "entries": entries })
        })
        .collect();
    let set = json!({ "name": "fam_v1", "family": "fam", "packets": packets });
    assemble(order, alias, json!({ "params": params }), set, types)
}

/// The bundle of one family of this order and its one set.
fn assemble(
    order: Order,
    alias: &Value,
    catalog: Value,
    mut set: Value,
    types: Map<String, Value>,
) -> Value {
    let mut family = json!({
        "name": "fam", "encoding": "binary",
        "byte_order": if order.little { "little" } else { "big" },
        "alias": alias
    });
    if order.lsb {
        family["bit_order"] = json!("lsb_first");
    }
    if !types.is_empty() {
        set["types"] = Value::Object(types);
    }
    let sets = json!([set]);
    let version = if order.lsb {
        "2.6"
    } else {
        crate::version_for(&sets)
    };
    json!({ "mdl_version": version, "catalog": catalog, "families": [family], "sets": sets })
}

// ---- Messages ---------------------------------------------------------------

/// The bits of a message, written one at a time (§2.1).
#[derive(Debug, Default)]
struct Bits {
    /// What each value puts where: its start, size, bits and order.
    values: Vec<(u64, u64, u64, Order)>,
}

impl Bits {
    /// The payload of `bytes`, every bit no value writes left as it is.
    fn over(&self, mut bytes: Vec<u8>) -> Vec<u8> {
        for &(start, size, value, order) in &self.values {
            let spans = start / 8 != (start + size - 1) / 8;
            for i in 0..size {
                let set = (value >> i) & 1 == 1;
                // Bit i of the value, counting from its least significant.
                let (byte, place) = if order.runs_on() || !spans {
                    let at = if order.lsb {
                        start + i
                    } else {
                        start + size - 1 - i
                    };
                    let place = if order.lsb { at % 8 } else { 7 - at % 8 };
                    (at / 8, place)
                } else {
                    // Whole bytes, the byte order's first byte first.
                    let byte = if order.little {
                        i / 8
                    } else {
                        size / 8 - 1 - i / 8
                    };
                    (start / 8 + byte, i % 8)
                };
                if let Some(byte) = bytes.get_mut(byte as usize) {
                    let mask = 1 << place;
                    *byte = if set { *byte | mask } else { *byte & !mask };
                }
            }
        }
        bytes
    }
}

/// What reading a message needs, entry by entry, in the order it's read.
struct Reach {
    path: String,
    needs: u64,
    padding: bool,
    place: Place,
}

/// Fills a message from random words.
struct Filler<'a> {
    order: Order,
    words: std::iter::Cycle<std::slice::Iter<'a, u64>>,
    given: &'a Values,
    /// Where each given value is in `bits`, by its path.
    held: Vec<(String, usize)>,
    /// Where an array to the packet's end starts and each element of it
    /// ends, and how much is reached before it.
    rest: Option<(usize, Vec<u64>)>,
    bits: Bits,
    reaches: Vec<Reach>,
    samples: Vec<Sample>,
    engineering: Vec<Engineering>,
}

/// A container being filled: where its params' names start, its record path
/// and, in an array, which element it is.
struct Holder<'h> {
    params: &'h str,
    path: &'h str,
    index: Option<u64>,
    depth: Depth,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Depth {
    Packet,
    Struct,
    Element,
}

impl<'a> Filler<'a> {
    fn new(order: Order, words: &'a [u64], given: &'a Values) -> Filler<'a> {
        Filler {
            order,
            words: words.iter().cycle(),
            given,
            held: Vec::new(),
            rest: None,
            bits: Bits::default(),
            reaches: Vec::new(),
            samples: Vec::new(),
            engineering: Vec::new(),
        }
    }

    /// A packet's record and where it ends, `params` being what its params'
    /// names start with.
    fn packet(&mut self, params: &str, entries: &[Entry]) -> (Vec<(String, Raw)>, u64) {
        let holder = Holder {
            params,
            path: "",
            index: None,
            depth: Depth::Packet,
        };
        self.container(entries, 0, &holder)
    }

    fn word(&mut self) -> u64 {
        self.words.next().copied().unwrap_or(0)
    }

    fn reach(&mut self, path: String, needs: u64, padding: bool, place: Place) {
        self.reaches.push(Reach {
            path,
            needs,
            padding,
            place,
        });
    }

    /// One number's value, written, and its engineering value and sample.
    fn number(
        &mut self,
        number: Number,
        at: u64,
        path: &str,
        (holder, name): (&str, &str),
        index: Option<u64>,
    ) -> Raw {
        let of = (holder.to_string(), name.to_string());
        let given = self.given.get(&of).copied();
        if given.is_some() {
            self.held.push((path.to_string(), self.bits.values.len()));
        }
        let random = given.unwrap_or_else(|| self.word());
        let (bits, raw) = number.kind.value(random);
        let order = self.order.own(number.named);
        self.bits.values.push((at, number.kind.bits(), bits, order));
        let value = expected(&raw);
        self.engineering.push(Engineering {
            path: path.to_string(),
            value: value.clone(),
            quality: "good",
        });
        if number.mapped {
            self.samples.push(Sample {
                param: param(holder, name),
                value,
                path: path.to_string(),
                index,
                time_offset_ns: None,
                quality: "good",
            });
        }
        raw
    }

    /// A container's entries from `start`; its record and where it ends.
    fn container(
        &mut self,
        entries: &[Entry],
        start: u64,
        holder: &Holder<'_>,
    ) -> (Vec<(String, Raw)>, u64) {
        let mut record: Vec<(String, Raw)> = Vec::new();
        let (mut at, mut furthest) = (start, start);
        let value_of = |record: &[(String, Raw)], name: &str| {
            record.iter().find_map(|(held, value)| match value {
                Raw::Uint(value) if held == name => Some(*value),
                _ => None,
            })
        };
        for entry in entries {
            at = entry.offset.map_or(at, |offset| start + offset);
            if let Some(bit) = entry.when
                && value_of(&record, PRESENT).is_none_or(|present| (present >> bit) & 1 == 0)
            {
                continue;
            }
            let path = |name: &str| {
                if holder.path.is_empty() {
                    name.to_string()
                } else {
                    format!("{}.{name}", holder.path)
                }
            };
            let skip = |bits: u64| (holder.path.to_string(), at + bits);
            let place = match holder.depth {
                Depth::Packet => Place::Padding,
                Depth::Struct => Place::PaddingInStruct,
                Depth::Element => Place::PaddingInElement,
            };
            let end = match &entry.node {
                Node::Padding(bits) => {
                    let (path, end) = skip(u64::from(*bits));
                    self.reach(path, end, true, place);
                    end
                }
                Node::Align => {
                    let (path, end) = skip((8 - at % 8) % 8);
                    self.reach(path, end, true, place);
                    end
                }
                Node::Number(name, number) => {
                    let path = path(name);
                    let end = at + number.kind.bits();
                    self.reach(path.clone(), end, false, Place::Field);
                    let raw = self.number(*number, at, &path, (holder.params, name), holder.index);
                    record.push((name.clone(), raw));
                    end
                }
                Node::Bytes(name, bytes) => {
                    let end = at + 8 * u64::from(*bytes);
                    let path = path(name);
                    // Bytes that start past the end say so before how many.
                    self.reach(path.clone(), at, false, Place::Field);
                    self.reach(path.clone(), end, false, Place::Field);
                    let mut value = Vec::new();
                    for k in 0..u64::from(*bytes) {
                        let byte = self.word() & 0xFF;
                        value.push(byte as u8);
                        self.bits.values.push((at + 8 * k, 8, byte, self.order));
                    }
                    self.engineering.push(Engineering {
                        path,
                        value: Expected::Bytes(value.clone()),
                        quality: "good",
                    });
                    record.push((name.clone(), Raw::Bytes(value)));
                    end
                }
                Node::Struct(name, ty) => {
                    let path = path(name);
                    let inner = Holder {
                        params: &ty.name,
                        path: &path,
                        index: holder.index,
                        depth: if holder.depth == Depth::Element {
                            Depth::Element
                        } else {
                            Depth::Struct
                        },
                    };
                    let (held, end) = self.container(&ty.entries, at, &inner);
                    record.push((name.clone(), Raw::Record(held)));
                    end
                }
                Node::Array(name, count, element) => {
                    let path = path(name);
                    let rest = *count == Count::Rest;
                    let count = match count {
                        Count::Fixed(count) => u64::from(*count),
                        Count::Field { name, add, .. } => {
                            value_of(&record, name).unwrap_or(0) + u64::from(*add)
                        }
                        Count::Rest => self.word() % 5,
                    };
                    if rest {
                        // It starts in the packet, if only at its end.
                        self.reach(path.clone(), at, false, Place::Array);
                        self.rest = Some((self.reaches.len(), vec![at]));
                    } else {
                        // Checked against the bits left before any is read:
                        // by their exact size, or at a bit each (§5.5).
                        let each = exact_element(element);
                        let place = match each {
                            Some(_) => Place::Array,
                            None => Place::ArrayBitEach,
                        };
                        let needs = at + count * each.unwrap_or(1);
                        self.reach(path.clone(), needs, false, place);
                    }
                    let mut end = at;
                    let mut held = Vec::new();
                    for index in 0..count {
                        let path = format!("{path}[{index}]");
                        match element {
                            Element::Number(number) => {
                                let next = end + number.kind.bits();
                                self.reach(path.clone(), next, false, Place::Element);
                                let of = (holder.params, name.as_str());
                                held.push(self.number(*number, end, &path, of, Some(index)));
                                end = next;
                            }
                            Element::Struct(ty) => {
                                let inner = Holder {
                                    params: &ty.name,
                                    path: &path,
                                    index: Some(index),
                                    depth: Depth::Element,
                                };
                                let (record, next) = self.container(&ty.entries, end, &inner);
                                held.push(Raw::Record(record));
                                end = next;
                            }
                        }
                        if let Some((_, ends)) = self.rest.as_mut().filter(|_| rest) {
                            ends.push(end);
                        }
                    }
                    record.push((name.clone(), Raw::Array(held)));
                    end
                }
            };
            at = end;
            furthest = furthest.max(end);
        }
        (record, furthest)
    }
}

/// A raw value as it is: no field here has a conversion or a unit.
fn expected(raw: &Raw) -> Expected {
    match raw {
        Raw::Uint(n) => Expected::U64(*n),
        Raw::Int(n) => Expected::I64(*n),
        Raw::Float(x) => Expected::F64(*x),
        Raw::Bool(b) => Expected::Bool(*b),
        _ => Expected::Bytes(Vec::new()),
    }
}

/// The identify key, and the field the alias reads.
const ID: &str = "id";
const NODE: &str = "node";

/// How wide `id` and `node` are, from bit 0, as a family of this order can
/// read them: an alias that runs on across bytes where the order allows.
fn header_bits(order: Order, pick: (u32, u32)) -> (u32, u32) {
    let id = 2 + pick.0 % 11;
    if order.runs_on() {
        return (id, 1 + pick.1 % 30);
    }
    match id {
        8 => (8, 8 * (1 + pick.1 % 4)),
        9.. => (16, 1 + pick.1 % 8),
        _ => (id, 1 + pick.1 % (8 - id)),
    }
}

fn header(order: Order, pick: (u32, u32)) -> (Vec<Entry>, Value) {
    let (id, node) = header_bits(order, pick);
    let field = |name: &str, bits| {
        let number = Number {
            kind: Num::Uint(bits),
            named: false,
            mapped: false,
        };
        Entry::plain(Node::Number(name.to_string(), number))
    };
    let alias = json!({ "kind": "bits", "offset_bits": id, "size_bits": node });
    (vec![field(ID, id), field(NODE, node)], alias)
}

/// What the header of the `index`th packet holds.
fn header_values(params: &str, index: usize, node: u64) -> Values {
    Values::from([
        ((params.to_string(), ID.to_string()), index as u64 + 1),
        ((params.to_string(), NODE.to_string()), node),
    ])
}

fn orders() -> impl Strategy<Value = Order> {
    // Most number bits from the least significant; aligns are in every one.
    (any::<bool>(), prop::bool::weighted(0.75)).prop_map(|(little, lsb)| Order { little, lsb })
}

/// A packet's entries as drawn, and those of the records it ends in, if
/// it's to end in as many as there are.
type Drawn = (Vec<Draw>, Option<Vec<Draw>>);

fn drawn() -> impl Strategy<Value = Drawn> {
    let records = vec(draw(1), 1..5);
    (
        vec(draw(2), 0..9),
        proptest::option::weighted(0.25, records),
    )
}

fn laid(order: Order, header: &[Entry], drawn: Vec<Drawn>, valid: bool) -> Vec<Laid> {
    drawn
        .into_iter()
        .enumerate()
        .map(|(index, (draws, rest))| {
            let name = format!("P{index}");
            let mut namer = Namer {
                packet: name.to_lowercase(),
                types: 0,
                order,
                valid,
                conditions: true,
            };
            let mut entries = namer.container(header.to_vec(), draws);
            if let Some(draws) = rest {
                let mut ty = namer.ty(draws);
                // On a byte, where the next starts and the packet ends.
                namer.place(&mut ty.entries, Entry::plain(Node::Align));
                let rest = Node::Array("rest".to_string(), Count::Rest, Element::Struct(ty));
                namer.place(&mut entries, Entry::plain(rest));
            }
            (name, entries)
        })
        .collect()
}

/// What a message is made of: random words for its values, the bits no
/// entry writes, bytes after its last entry, and where it's cut.
type Seeds = (Vec<u64>, Vec<u8>, usize, Index);

fn seeds() -> impl Strategy<Value = Seeds> {
    (
        vec(any::<u64>(), 24..48),
        vec(any::<u8>(), 16..40),
        prop_oneof![4 => Just(0_usize), 1 => 1_usize..=3],
        any::<Index>(),
    )
}

/// One message of a packet, the `index`th of its set.
fn message(
    order: Order,
    (index, (name, entries)): (usize, &Laid),
    node: u64,
    (words, noise, extra, cut): &Seeds,
    damage: bool,
) -> Message {
    let params = name.to_lowercase();
    let given = header_values(&params, index, node);
    let mut filler = Filler::new(order, words, &given);
    let (record, end) = filler.packet(&params, entries);
    let bytes = end.div_ceil(8) as usize;
    // Bytes after an array to the packet's end would be more of it.
    let extra = if filler.rest.is_some() { 0 } else { *extra };
    let mut payload: Vec<u8> = noise.iter().copied().cycle().take(bytes + extra).collect();
    payload = filler.bits.over(payload);
    let written = filler.bits.over(vec![0; bytes]);
    // Cut after the id and the alias, so it still reaches its packet.
    let header = filler.reaches.get(1).map_or(0, |reach| reach.needs);
    let least = header.div_ceil(8) as usize;
    let mut planted = None;
    if damage && bytes > least {
        let kept = least + cut.index(bytes - least);
        let available = 8 * kept as u64;
        // Cut between two elements of an array to the packet's end, it's
        // whole and only shorter.
        let shorter = filler.rest.as_ref().is_some_and(|(before, ends)| {
            let reached = filler.reaches[..*before]
                .iter()
                .all(|reach| reach.needs <= available);
            reached && ends.contains(&available)
        });
        planted = filler
            .reaches
            .iter()
            .filter(|_| !shorter)
            .find(|reach| reach.needs > available)
            .map(|reach| Damage {
                routes: vec![Route::Cut(reach.place)],
                planted: format!("{name} cut to {kept} of its {bytes} bytes"),
                failure: Failure {
                    path: reach.path.clone(),
                    problem: Problem::PastEnd {
                        needed_bits: reach.needs,
                        available_bits: available,
                        padding: reach.padding,
                    },
                },
            });
        if planted.is_some() {
            payload.truncate(kept);
        }
    }
    Message {
        packet: name.clone(),
        payload,
        encoded: planted.is_none().then(|| Encoded {
            payload: written,
            record: record.clone(),
            event_time: EventTime::Ground,
            at: None,
            metadata: Vec::new(),
            refused: None,
            unread: Vec::new(),
        }),
        record,
        samples: filler.samples,
        engineering: filler.engineering,
        received: 1_780_000_000_000_000_000,
        event_time: EventTime::Ground,
        booted: None,
        encoding: Encoding::Binary,
        metadata: Vec::new(),
        damage: planted,
    }
}

/// Layouts of bits and messages packed for them, or with `damage`, half of
/// those cut short.
fn case(damage: bool) -> BoxedStrategy<Telemetry> {
    let packets = vec(
        (drawn(), vec((seeds(), prop::bool::weighted(0.5)), 1..4)),
        1..4,
    );
    (orders(), any::<(u32, u32)>(), any::<u64>(), packets)
        .prop_map(move |(order, widths, node, packets)| {
            let (header, alias) = header(order, widths);
            let (draws, seeds): (Vec<_>, Vec<_>) = packets.into_iter().unzip();
            let packets = laid(order, &header, draws, true);
            let (_, node_bits) = header_bits(order, widths);
            let node = node & ((1 << node_bits) - 1);
            let messages = packets
                .iter()
                .enumerate()
                .zip(&seeds)
                .flat_map(|(packet, seeds)| {
                    seeds.iter().map(move |(seeds, hurt)| {
                        message(order, packet, node, seeds, damage && *hurt)
                    })
                })
                .collect();
            Telemetry {
                bundle: bundle(order, &alias, &packets),
                family: "fam".into(),
                set: "fam_v1".into(),
                native_id: node.to_string(),
                messages,
            }
        })
        .boxed()
}

/// Families that number bits from either end of a byte, and aligns (IR
/// 2.6): every width of number anywhere its order lets it be, entries that
/// come and go by a bit each, and the aligns that end what they leave on a
/// byte, in packets, structs and arrays of them.
pub fn bits_telemetry() -> BoxedStrategy<Telemetry> {
    case(false)
}

/// Layouts as [`bits_telemetry`] makes them, with messages cut short.
pub fn bits_damaged() -> BoxedStrategy<Telemetry> {
    case(true)
}

/// A bundle of entries placed as drawn, and what validation refuses in it.
#[derive(Debug, Clone)]
pub struct BitsValidation {
    pub bundle: Value,
    /// What's wrong by §5.2, none of a valid layout: its code, and the
    /// entry it's about as a JSON Pointer into the bundle, empty for an
    /// overlap, which is between two.
    pub refused: BTreeSet<(&'static str, String)>,
}

/// Layouts as [`bits_telemetry`] draws them, but left where they fall: most
/// have an entry that can start where it can't be read, an order spelled
/// for nothing, or two entries in the same bits.
pub fn bits_validation() -> BoxedStrategy<BitsValidation> {
    (orders(), vec(draw(2), 1..6))
        .prop_map(|(order, draws)| {
            let (mut header, alias) = header(order, (0, 0));
            header.push(Entry::plain(Node::Align));
            let packets = laid(order, &header, vec![(draws, None)], false);
            let mut refused = Found::new();
            for (index, (_, entries)) in packets.iter().enumerate() {
                let packet = format!("/sets/0/packets/{index}");
                judge(&packet, entries, order, &mut refused);
            }
            BitsValidation {
                bundle: bundle(order, &alias, &packets),
                refused,
            }
        })
        .boxed()
}

mod commands;

pub use commands::bits_commands;

#[cfg(test)]
mod tests;
