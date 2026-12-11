//! Packets told apart by identify keys of every shape a binary family can
//! have (IR 2.6, `spec/decoding.md` §4), as this module reads §4, apart
//! from `mdl`'s reading of it: the byte-wide `id`; a header key `k` that is
//! signed in one of three forms, of an odd size at an odd offset, or in the
//! other byte order from its family's; and metadata keys, an integer `lane`
//! and a text `tag`, which a message's link may leave out, or give a value
//! of the other type that only `ne` holds. A key matches one value, values
//! listed (`in`), every value but one (`ne`) or, for an integer, a range. A key a message can't read (metadata its link leaves
//! out) matches nothing, so a more specific packet gives way to a less
//! specific one, which then decodes the message.
//!
//! These keys can be 16 bits wide or anything metadata holds, too many
//! values to try one by one, so each key's values are cut into cells at
//! every bound a packet's set names. Within a cell every set holds or
//! fails alike, so the packet a message decodes as is the same for every
//! value in it, and messages draw a cell, then a value in it, its edges
//! often.

use std::collections::{BTreeMap, BTreeSet};

use proptest::collection::{btree_set, vec};
use proptest::option;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use serde_json::{Map, Value, json};

use super::fleet::Meta;
use super::time::{TimeSource, received, time_fields, time_source};
use super::{
    Damage, Failure, Form, HeaderField, Message, PacketLayout, PacketShape, Problem, Refusal,
    Route, Telemetry, assemble, body_spec, lay_out, message_at,
};

/// The most packets a set has.
const MOST_PACKETS: usize = 4;

/// The integers a JSON number holds exactly; past them the IR writes an
/// integer as a string.
const EXACT: i128 = (1 << 53) - 1;

/// Text a `tag` holds, and text none of these is.
const TAGS: [&str; 5] = ["A", "B", "HK", "HK2", "X"];
const OTHER_TAGS: [&str; 3] = ["Z", "ZZ", "Q9"];

/// Values of the other type from what a metadata key's sets name, which
/// only `ne` holds: text for `lane`, digits past the integers metadata
/// reads and integer spellings that aren't the one among it (§3.2); and
/// integers for `tag`.
const OTHER_TEXT: [&str; 6] = [
    "18446744073709551616",
    "99999999999999999999",
    "-9223372036854775809",
    "05",
    "-0",
    "abc",
];
const OTHER_INTS: [i128; 5] = [0, 7, -1, i64::MIN as i128, u64::MAX as i128];

/// A key a set's packets may have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Id,
    K,
    Lane,
    Tag,
}

impl Key {
    fn name(self) -> &'static str {
        match self {
            Key::Id => "id",
            Key::K => "k",
            Key::Lane => "lane",
            Key::Tag => "tag",
        }
    }

    fn metadata(self) -> bool {
        matches!(self, Key::Lane | Key::Tag)
    }
}

/// A value a key reads.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Val {
    Int(i128),
    Text(String),
}

impl Val {
    /// As the IR writes it: an integer past ±(2^53 − 1) as a string.
    fn json(&self) -> Value {
        match self {
            Val::Int(n) if n.abs() <= EXACT => json!(*n as i64),
            Val::Int(n) => json!(n.to_string()),
            Val::Text(text) => json!(text),
        }
    }
}

/// The values a key matches, in the form the IR writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Set {
    Is(Val),
    /// Two or more values, in order.
    In(Vec<Val>),
    Ne(Val),
    /// Integers only; at least one bound, and never every value.
    Range {
        min: Option<i128>,
        max: Option<i128>,
    },
}

impl Set {
    fn holds(&self, value: &Val) -> bool {
        match self {
            Set::Is(one) => value == one,
            Set::In(values) => values.contains(value),
            Set::Ne(one) => value != one,
            Set::Range { min, max } => match value {
                Val::Int(n) => min.is_none_or(|min| min <= *n) && max.is_none_or(|max| *n <= max),
                Val::Text(_) => false,
            },
        }
    }

    /// The integers where what it holds may change: each value it names
    /// and the one after, a range's bounds and the one after its last.
    fn cuts(&self) -> Vec<i128> {
        let int = |value: &Val| match value {
            Val::Int(n) => vec![*n, *n + 1],
            Val::Text(_) => Vec::new(),
        };
        match self {
            Set::Is(one) | Set::Ne(one) => int(one),
            Set::In(values) => values.iter().flat_map(int).collect(),
            Set::Range { min, max } => min.iter().copied().chain(max.map(|max| max + 1)).collect(),
        }
    }

    /// The text it names.
    fn texts(&self) -> Vec<String> {
        let text = |value: &Val| match value {
            Val::Text(text) => Some(text.clone()),
            Val::Int(_) => None,
        };
        match self {
            Set::Is(one) | Set::Ne(one) => text(one).into_iter().collect(),
            Set::In(values) => values.iter().filter_map(text).collect(),
            Set::Range { .. } => Vec::new(),
        }
    }

    fn json(&self) -> Value {
        match self {
            Set::Is(value) => value.json(),
            Set::In(values) => {
                let values: Vec<Value> = values.iter().map(Val::json).collect();
                json!({ "kind": "in", "values": values })
            }
            Set::Ne(value) => json!({ "kind": "ne", "value": value.json() }),
            Set::Range { min, max } => {
                let mut range = json!({ "kind": "range" });
                if let Some(min) = min {
                    range["min"] = Val::Int(*min).json();
                }
                if let Some(max) = max {
                    range["max"] = Val::Int(*max).json();
                }
                range
            }
        }
    }
}

/// The values a key can read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Domain {
    Ints { min: i128, max: i128 },
    Text,
}

/// A run of a key's values that every set of a family holds or fails
/// alike, or, for a metadata key, its link leaving it out.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Cell {
    Ints {
        first: i128,
        last: i128,
    },
    Text(String),
    /// Values of the other type from what a metadata key's sets name: as
    /// none names one, only `ne` holds them.
    Other(Val),
    Absent,
}

impl Cell {
    /// A value in it, the same for every set; none where it's absent.
    fn sample(&self) -> Option<Val> {
        match self {
            Cell::Ints { first, .. } => Some(Val::Int(*first)),
            Cell::Text(text) => Some(Val::Text(text.clone())),
            Cell::Other(value) => Some(value.clone()),
            Cell::Absent => None,
        }
    }
}

/// A key's cells for these sets: its integers cut at each set's bounds,
/// or each text a set names and one none does; and for a metadata key,
/// values of the other type and the link leaving it out.
fn cells(domain: &Domain, sets: &[&Set], metadata: bool) -> Vec<Cell> {
    let mut cells: Vec<Cell> = match domain {
        Domain::Ints { min, max } => {
            let cuts: BTreeSet<i128> = std::iter::once(*min)
                .chain(sets.iter().flat_map(|set| set.cuts()))
                .filter(|cut| min <= cut && cut <= max)
                .collect();
            let cuts: Vec<i128> = cuts.into_iter().collect();
            cuts.iter()
                .enumerate()
                .map(|(at, first)| Cell::Ints {
                    first: *first,
                    last: cuts.get(at + 1).map_or(*max, |next| next - 1),
                })
                .collect()
        }
        Domain::Text => {
            let named: BTreeSet<String> = sets.iter().flat_map(|set| set.texts()).collect();
            let other = OTHER_TAGS
                .iter()
                .find(|text| !named.contains(**text))
                .map(|text| text.to_string());
            named.into_iter().chain(other).map(Cell::Text).collect()
        }
    };
    if metadata {
        cells.push(Cell::Other(match domain {
            Domain::Ints { .. } => Val::Text(OTHER_TEXT[0].to_string()),
            Domain::Text => Val::Int(OTHER_INTS[0]),
        }));
        cells.push(Cell::Absent);
    }
    cells
}

/// Whether every value `a` holds, `b` holds, of what a key reads (a
/// metadata key reads both types).
fn subset(domain: &Domain, metadata: bool, a: &Set, b: &Set) -> bool {
    cells(domain, &[a, b], metadata).iter().all(|cell| {
        cell.sample()
            .is_none_or(|value| !a.holds(&value) || b.holds(&value))
    })
}

/// Whether some value both hold.
fn overlap(domain: &Domain, metadata: bool, a: &Set, b: &Set) -> bool {
    cells(domain, &[a, b], metadata).iter().any(|cell| {
        cell.sample()
            .is_some_and(|value| a.holds(&value) && b.holds(&value))
    })
}

/// A packet's identify keys. None for the catch-all.
type Identity = BTreeMap<Key, Set>;

/// What a set's header key `k` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// An `int` of 8 or 16 bits in a form.
    Signed { bits: u32, form: Form },
    /// A `uint` of 9 to 15 bits, before a spare filling its two bytes or
    /// after it, so at an odd offset.
    Odd { bits: u32, first: bool },
    /// A 16-bit `uint` in the other byte order from its family's.
    Flipped,
}

impl Shape {
    fn domain(self) -> Domain {
        match self {
            Shape::Signed { bits, form } => {
                let range = form.range(bits);
                Domain::Ints {
                    min: *range.start(),
                    max: *range.end(),
                }
            }
            Shape::Odd { bits, .. } => Domain::Ints {
                min: 0,
                max: (1 << bits) - 1,
            },
            Shape::Flipped => Domain::Ints {
                min: 0,
                max: i128::from(u16::MAX),
            },
        }
    }

    /// Values its sets are drawn from: its ends, around zero, and between.
    fn anchors(self) -> Vec<i128> {
        let Domain::Ints { min, max } = self.domain() else {
            return Vec::new();
        };
        let middle = (min + max).div_euclid(2);
        let picked: BTreeSet<i128> = [
            min,
            min + 1,
            -2,
            -1,
            0,
            1,
            2,
            10,
            middle,
            middle + 1,
            max - 1,
            max,
        ]
        .into_iter()
        .filter(|value| min <= *value && *value <= max)
        .collect();
        picked.into_iter().collect()
    }

    /// The header fields that hold it, in a family of this byte order.
    fn fields(self, little: bool) -> Vec<HeaderField> {
        match self {
            Shape::Signed { bits, form } => vec![HeaderField {
                name: "k",
                bits,
                signed: Some(form),
                little: None,
            }],
            Shape::Odd { bits, first } => {
                // A little-endian value of an odd size has no reading
                // (§2.1), so in a little-endian family it names big.
                let key = HeaderField {
                    name: "k",
                    bits,
                    signed: None,
                    little: little.then_some(false),
                };
                let spare = HeaderField::uint("spare", 16 - bits);
                if first {
                    vec![key, spare]
                } else {
                    vec![spare, key]
                }
            }
            Shape::Flipped => vec![HeaderField {
                name: "k",
                bits: 16,
                signed: None,
                little: Some(!little),
            }],
        }
    }
}

/// The integers the `lane` metadata key's sets are drawn from: what
/// metadata holds at its ends, around zero, and either side of 2^53.
const LANES: [i128; 10] = [
    -(1 << 63),
    -1,
    0,
    1,
    2,
    7,
    100,
    EXACT,
    EXACT + 1,
    u64::MAX as i128,
];

/// The values ids are drawn from: a byte's ends, and runs around 10 to 20
/// and 100.
const IDS: [i128; 12] = [0, 1, 2, 9, 10, 11, 19, 20, 99, 100, 254, 255];

/// The keys a set's packets may have, and the family they're in.
#[derive(Debug, Clone)]
struct Plan {
    little: bool,
    shape: Option<Shape>,
    lane: bool,
    tag: bool,
}

impl Plan {
    fn keys(&self) -> Vec<(Key, Domain)> {
        let mut keys = vec![(
            Key::Id,
            Domain::Ints {
                min: 0,
                max: i128::from(u8::MAX),
            },
        )];
        if let Some(shape) = self.shape {
            keys.push((Key::K, shape.domain()));
        }
        if self.lane {
            keys.push((
                Key::Lane,
                Domain::Ints {
                    min: -(1 << 63),
                    max: u64::MAX as i128,
                },
            ));
        }
        if self.tag {
            keys.push((Key::Tag, Domain::Text));
        }
        keys
    }

    fn anchors(&self, key: Key) -> Vec<Val> {
        match key {
            Key::Id => IDS.iter().map(|n| Val::Int(*n)).collect(),
            Key::K => self
                .shape
                .map(Shape::anchors)
                .unwrap_or_default()
                .into_iter()
                .map(Val::Int)
                .collect(),
            Key::Lane => LANES.iter().map(|n| Val::Int(*n)).collect(),
            Key::Tag => TAGS
                .iter()
                .map(|text| Val::Text(text.to_string()))
                .collect(),
        }
    }
}

fn plan() -> BoxedStrategy<Plan> {
    let form = select(
        &[
            Form::TwosComplement,
            Form::SignMagnitude,
            Form::OnesComplement,
        ][..],
    );
    let shape = prop_oneof![
        (select(&[8_u32, 16][..]), form).prop_map(|(bits, form)| Shape::Signed { bits, form }),
        (9_u32..=15, any::<bool>()).prop_map(|(bits, first)| Shape::Odd { bits, first }),
        Just(Shape::Flipped),
    ];
    (
        any::<bool>(),
        option::weighted(0.8, shape),
        proptest::bool::weighted(0.5),
        proptest::bool::weighted(0.4),
    )
        .prop_map(|(little, shape, lane, tag)| Plan {
            little,
            shape,
            lane,
            tag,
        })
        .boxed()
}

/// A set of a key's values: one, two or three listed, every value but
/// one, or for an integer a range with one bound or two, never every value
/// or none, which validation refuses.
fn set(domain: Domain, anchors: Vec<Val>) -> BoxedStrategy<Set> {
    let anchor = || select(anchors.clone());
    let common = prop_oneof![
        anchor().prop_map(Set::Is),
        btree_set(anchor(), 2..=3).prop_map(|values| Set::In(values.into_iter().collect())),
        anchor().prop_map(Set::Ne),
    ];
    match domain {
        Domain::Text => common.boxed(),
        Domain::Ints { min, max } => {
            let int = || {
                select(anchors.clone()).prop_map(|value| match value {
                    Val::Int(n) => n,
                    Val::Text(_) => 0,
                })
            };
            let range = (option::of(int()), option::of(int()))
                .prop_filter_map("a range of some values and not all", move |(low, high)| {
                    range(low, high, min, max)
                });
            prop_oneof![3 => common, 1 => range].boxed()
        }
    }
}

/// A range from `low` to `high` of a key reading `min` to `max`: one that
/// holds some values and not all, with a bound below the other.
fn range(low: Option<i128>, high: Option<i128>, min: i128, max: i128) -> Option<Set> {
    let every = low.is_none_or(|low| low <= min) && high.is_none_or(|high| high >= max);
    let none = low.zip(high).is_some_and(|(low, high)| low >= high);
    let bounded = low.is_some() || high.is_some();
    (bounded && !every && !none).then_some(Set::Range {
        min: low,
        max: high,
    })
}

/// A set of only some of what `set` holds: one value, two, or a run
/// within one of its cells. `None` where it holds too little.
fn narrower(domain: &Domain, set: &Set, pick: Index, how: usize) -> Option<Set> {
    let inside: Vec<Cell> = cells(domain, &[set], false)
        .into_iter()
        .filter(|cell| cell.sample().is_some_and(|value| set.holds(&value)))
        .collect();
    if inside.is_empty() {
        return None;
    }
    let cell = &inside[pick.index(inside.len())];
    let first = cell.sample()?;
    match (how % 3, cell) {
        (0, _) => Some(Set::Is(first)).filter(|narrow| narrow != set),
        (1, _) => {
            let other = inside[(pick.index(inside.len()) + 1) % inside.len()].sample()?;
            let second = match (cell, &other) {
                (Cell::Ints { first, last }, _) if other == Val::Int(*first) && last > first => {
                    Val::Int(*last)
                }
                _ => other,
            };
            let mut both = vec![first, second];
            both.sort();
            both.dedup();
            (both.len() == 2).then_some(Set::In(both))
        }
        (_, Cell::Ints { first, last }) if last > first => {
            let Domain::Ints { min, max } = domain else {
                return None;
            };
            range(Some(*first), Some(*last), *min, *max).filter(|narrow| narrow != set)
        }
        _ => None,
    }
}

/// A family's packets: their keys, which is more specific than which, and
/// the cells of values each packet's messages hold.
#[derive(Debug, Clone)]
struct Family {
    plan: Plan,
    keys: Vec<(Key, Domain)>,
    identities: Vec<Identity>,
    /// Each key's cells, in `keys`' order.
    cells: Vec<Vec<Cell>>,
    /// `above[k][j]`: whether packet `k` is more specific than `j`.
    above: Vec<Vec<bool>>,
    /// The cells, one per key, each packet's messages hold.
    regions: Vec<Vec<Vec<usize>>>,
    /// The cells no packet matches.
    unheld: Vec<Vec<usize>>,
}

/// Whether some message matches both: on each key both have, some value
/// both hold.
fn meets(keys: &[(Key, Domain)], a: &Identity, b: &Identity) -> bool {
    keys.iter()
        .all(|(key, domain)| match (a.get(key), b.get(key)) {
            (Some(ours), Some(theirs)) => overlap(domain, key.metadata(), ours, theirs),
            _ => true,
        })
}

/// Whether `a` has every key `b` has, each holding only values `b`'s
/// holds.
fn within(keys: &[(Key, Domain)], a: &Identity, b: &Identity) -> bool {
    keys.iter().all(|(key, domain)| match b.get(key) {
        None => true,
        Some(theirs) => a
            .get(key)
            .is_some_and(|ours| subset(domain, key.metadata(), ours, theirs)),
    })
}

fn more_specific(keys: &[(Key, Domain)], a: &Identity, b: &Identity) -> bool {
    within(keys, a, b) && !within(keys, b, a)
}

/// Whether two packets may be in one set: no message matches both, or one
/// is more specific (§4).
fn nests(keys: &[(Key, Domain)], a: &Identity, b: &Identity) -> bool {
    !meets(keys, a, b) || more_specific(keys, a, b) || more_specific(keys, b, a)
}

impl Family {
    fn new(plan: Plan, identities: Vec<Identity>) -> Family {
        let keys = plan.keys();
        let cells: Vec<Vec<Cell>> = keys
            .iter()
            .map(|(key, domain)| {
                let sets: Vec<&Set> = identities.iter().filter_map(|i| i.get(key)).collect();
                cells(domain, &sets, key.metadata())
            })
            .collect();
        let above = identities
            .iter()
            .map(|k| {
                identities
                    .iter()
                    .map(|j| more_specific(&keys, k, j))
                    .collect()
            })
            .collect();
        let mut family = Family {
            plan,
            keys,
            identities,
            cells,
            above,
            regions: Vec::new(),
            unheld: Vec::new(),
        };
        family.regions = vec![Vec::new(); family.identities.len()];
        for combination in family.combinations() {
            match family.winner(&combination) {
                Some(k) => family.regions[k].push(combination),
                None => family.unheld.push(combination),
            }
        }
        family
    }

    /// Every way of taking one cell of each key.
    fn combinations(&self) -> Vec<Vec<usize>> {
        let mut all: Vec<Vec<usize>> = vec![Vec::new()];
        for cells in &self.cells {
            all = all
                .into_iter()
                .flat_map(|prefix| {
                    (0..cells.len()).map(move |at| {
                        let mut next = prefix.clone();
                        next.push(at);
                        next
                    })
                })
                .collect();
        }
        all
    }

    /// Whether a message holding these cells matches `identity`: each of its
    /// keys reads a value its set holds.
    fn matches(&self, identity: &Identity, combination: &[usize]) -> bool {
        self.keys.iter().enumerate().all(|(at, (key, _))| {
            identity.get(key).is_none_or(|set| {
                self.cells[at][combination[at]]
                    .sample()
                    .is_some_and(|value| set.holds(&value))
            })
        })
    }

    /// The packet a message holding these cells decodes as: of those it
    /// matches, the one more specific than every other, or `None` where it
    /// matches none. The packets one message matches nest, so keeping
    /// whichever is the more specific as each comes gives the most specific.
    fn winner(&self, combination: &[usize]) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (k, identity) in self.identities.iter().enumerate() {
            if self.matches(identity, combination) && best.is_none_or(|best| self.above[k][best]) {
                best = Some(k);
            }
        }
        best
    }

    fn json(&self, identity: &Identity) -> Value {
        let keys: Map<String, Value> = identity
            .iter()
            .map(|(key, set)| (key.name().to_string(), set.json()))
            .collect();
        Value::Object(keys)
    }
}

/// How a packet's keys are drawn: afresh, each key the family has now and
/// then, or narrowed from a packet already kept, so packets nest often.
#[derive(Debug, Clone)]
struct Draw {
    narrow: bool,
    of: Index,
    key: Index,
    pick: Index,
    how: usize,
    fresh: Vec<Option<Set>>,
}

fn draw(plan: &Plan) -> BoxedStrategy<Draw> {
    let fresh: Vec<BoxedStrategy<Option<Set>>> = plan
        .keys()
        .into_iter()
        .map(|(key, domain)| {
            let weight = if key == Key::Id { 0.7 } else { 0.45 };
            option::weighted(weight, set(domain, plan.anchors(key))).boxed()
        })
        .collect();
    (
        any::<bool>(),
        any::<Index>(),
        any::<Index>(),
        any::<Index>(),
        0..6_usize,
        fresh,
    )
        .prop_map(|(narrow, of, key, pick, how, fresh)| Draw {
            narrow,
            of,
            key,
            pick,
            how,
            fresh,
        })
        .boxed()
}

/// The identity a draw gives, given those already kept.
fn candidate(keys: &[(Key, Domain)], draw: &Draw, kept: &[Identity]) -> Option<Identity> {
    if !draw.narrow || kept.is_empty() {
        let identity: Identity = keys
            .iter()
            .zip(&draw.fresh)
            .filter_map(|((key, _), set)| Some((*key, set.clone()?)))
            .collect();
        return (!identity.is_empty()).then_some(identity);
    }
    let mut identity = kept[draw.of.index(kept.len())].clone();
    let (key, domain) = &keys[draw.key.index(keys.len())];
    match identity.get(key) {
        Some(set) => {
            let narrowed = narrower(domain, set, draw.pick, draw.how)?;
            identity.insert(*key, narrowed);
        }
        // A key it hasn't: one more makes it more specific.
        None => {
            let at = keys.iter().position(|(k, _)| k == key)?;
            identity.insert(*key, draw.fresh[at].clone()?);
        }
    }
    Some(identity)
}

/// One to four packets' identities, nested as validation requires, now
/// and then with a catch-all, each of them some message's packet.
fn family() -> BoxedStrategy<Family> {
    plan()
        .prop_flat_map(|plan| {
            let draws = vec(draw(&plan), 2..=10);
            (Just(plan), draws, option::weighted(0.25, any::<Index>()))
        })
        .prop_map(|(plan, draws, catch_all)| {
            let keys = plan.keys();
            let mut kept: Vec<Identity> = Vec::new();
            for draw in &draws {
                if kept.len() == MOST_PACKETS - usize::from(catch_all.is_some()) {
                    break;
                }
                let Some(candidate) = candidate(&keys, draw, &kept) else {
                    continue;
                };
                if kept.iter().all(|other| nests(&keys, &candidate, other))
                    && !kept.contains(&candidate)
                {
                    kept.push(candidate);
                }
            }
            if let Some(at) = catch_all {
                kept.insert(at.index(kept.len() + 1), Identity::new());
            }
            // A packet more specific packets cover whole decodes nothing.
            let family = Family::new(plan.clone(), kept);
            if family.regions.iter().all(|region| !region.is_empty()) {
                return family;
            }
            let decoding: Vec<Identity> = family
                .identities
                .into_iter()
                .zip(family.regions)
                .filter(|(_, region)| !region.is_empty())
                .map(|(identity, _)| identity)
                .collect();
            Family::new(plan, decoding)
        })
        .prop_filter("a packet to decode", |family| !family.identities.is_empty())
        .boxed()
}

/// A value in a cell: an integer cell's first or last as often as one
/// between; `None` for a metadata key its link leaves out.
fn value_in(cell: &Cell) -> BoxedStrategy<Option<Val>> {
    match cell.clone() {
        Cell::Ints { first, last } => prop_oneof![
            Just(first),
            Just(last),
            (0..=u64::MAX).prop_map(move |n| first + i128::from(n) % (last - first + 1)),
        ]
        .prop_map(|n| Some(Val::Int(n)))
        .boxed(),
        Cell::Text(text) => Just(Some(Val::Text(text))).boxed(),
        Cell::Other(Val::Text(_)) => select(&OTHER_TEXT[..])
            .prop_map(|text| Some(Val::Text(text.to_string())))
            .boxed(),
        Cell::Other(Val::Int(_)) => select(&OTHER_INTS[..])
            .prop_map(|n| Some(Val::Int(n)))
            .boxed(),
        Cell::Absent => Just(None).boxed(),
    }
}

/// The values a message's keys hold: one cell of each key, and a value in
/// each.
fn values_in(family: &Family, combinations: Vec<Vec<usize>>) -> BoxedStrategy<Vec<Option<Val>>> {
    let cells = family.cells.clone();
    select(combinations)
        .prop_flat_map(move |combination| {
            let values: Vec<BoxedStrategy<Option<Val>>> = combination
                .iter()
                .zip(&cells)
                .map(|(at, cells)| value_in(&cells[*at]))
                .collect();
            values
        })
        .boxed()
}

/// What a message's keys hold, laid out: its id, its header's bits, and its
/// link's metadata, an integer now and then as its decimal text, which
/// compares by value (§3.2). Whether a zero is written as its form's
/// second zero, which matches a key of 0 as well (§4).
#[derive(Debug, Clone)]
struct Written {
    id: u8,
    header: Vec<u64>,
    metadata: Vec<(String, Meta)>,
    second_zero: bool,
}

fn written(
    family: &Family,
    values: &[Option<Val>],
    spare: u64,
    as_text: bool,
    negative_zero: bool,
) -> Written {
    let mut id = 0;
    let mut header = Vec::new();
    let mut metadata = Vec::new();
    let mut second_zero = false;
    for ((key, _), value) in family.keys.iter().zip(values) {
        match (key, value) {
            (Key::Id, Some(Val::Int(n))) => id = u8::try_from(*n).unwrap_or_default(),
            (Key::K, Some(Val::Int(n))) => {
                let Some(shape) = family.plan.shape else {
                    continue;
                };
                header = match shape {
                    Shape::Signed { bits, form } => {
                        let zeros = form != Form::TwosComplement;
                        if *n == 0 && zeros && negative_zero {
                            second_zero = true;
                            let all = (1_u64 << bits) - 1;
                            let negative = match form {
                                Form::SignMagnitude => 1 << (bits - 1),
                                _ => all,
                            };
                            vec![negative]
                        } else {
                            vec![form.bits_of(*n, bits)]
                        }
                    }
                    Shape::Odd { bits, first } => {
                        let spare = spare & ((1 << (16 - bits)) - 1);
                        let key = u64::try_from(*n).unwrap_or_default();
                        if first {
                            vec![key, spare]
                        } else {
                            vec![spare, key]
                        }
                    }
                    Shape::Flipped => vec![u64::try_from(*n).unwrap_or_default()],
                };
            }
            (Key::Lane | Key::Tag, Some(Val::Int(n))) => {
                metadata.push((key.name().to_string(), meta_int(*n, as_text)));
            }
            (Key::Lane | Key::Tag, Some(Val::Text(text))) => {
                metadata.push((key.name().to_string(), Meta::Text(text.clone())));
            }
            _ => {}
        }
    }
    Written {
        id,
        header,
        metadata,
        second_zero,
    }
}

/// An integer as a link delivers it: as one, or as its decimal text, which
/// compares by value (§3.2).
fn meta_int(n: i128, as_text: bool) -> Meta {
    match (u64::try_from(n), i64::try_from(n)) {
        _ if as_text => Meta::Text(n.to_string()),
        (Ok(n), _) => Meta::Uint(n),
        (_, Ok(n)) => Meta::Int(n),
        _ => Meta::Text(n.to_string()),
    }
}

/// Encoding refuses a packet with a set on metadata: a request gives no
/// metadata (§9.3).
const SET_ON_METADATA: Refusal = Refusal {
    code: "missing_value",
    section: "encoding.md §9.3",
    why: "Its packet's identify key on metadata matches a set of values, and a request gives \
          no metadata to say which.",
};

/// The metadata the link frames a packet's payload with when encoding:
/// each metadata key's one value, an integer as one whatever its size
/// (`api.md` §1); refused where a key matches several.
fn framed(identity: &Identity) -> Result<Vec<(String, Meta)>, Refusal> {
    let mut framed = Vec::new();
    for (key, set) in identity {
        if !key.metadata() {
            continue;
        }
        let Set::Is(value) = set else {
            return Err(SET_ON_METADATA);
        };
        let meta = match value {
            Val::Int(n) => meta_int(*n, false),
            Val::Text(text) => Meta::Text(text.clone()),
        };
        framed.push((key.name().to_string(), meta));
    }
    Ok(framed)
}

/// A message of `layout` holding these key values: decoded as `layout`'s
/// packet where `identity` says how it's encoded, or unheld, matching no
/// packet.
fn message(
    family: &Family,
    layout: &PacketLayout,
    time: &TimeSource,
    combinations: Vec<Vec<usize>>,
    identity: Option<Identity>,
) -> BoxedStrategy<Message> {
    let (family, layout, time) = (family.clone(), layout.clone(), time.clone());
    (
        values_in(&family, combinations),
        any::<u64>(),
        proptest::bool::weighted(0.3),
        any::<bool>(),
        received(),
    )
        .prop_flat_map(move |(values, spare, as_text, negative_zero, ground)| {
            let written = written(&family, &values, spare, as_text, negative_zero);
            let keyed = PacketLayout {
                id: written.id,
                ..layout.clone()
            };
            let message = message_at(keyed, time.clone(), ground, written.header.clone());
            (message, Just(written), Just(identity.clone()))
        })
        .prop_map(|(mut message, written, identity)| {
            message.metadata = written.metadata.clone();
            match &identity {
                Some(identity) => match framed(identity) {
                    Err(refused) => {
                        if let Some(encoded) = message.encoded.as_mut() {
                            encoded.refused = Some(refused);
                        }
                    }
                    // A second zero encodes back as the first, which the
                    // message doesn't hold as written.
                    Ok(_) if written.second_zero => message.encoded = None,
                    Ok(framed) => {
                        if let Some(encoded) = message.encoded.as_mut() {
                            encoded.metadata = framed;
                        }
                    }
                },
                None => {
                    message.damage = Some(Damage {
                        routes: vec![Route::Unheld],
                        planted: "keys holding values no packet matches".to_string(),
                        failure: Failure {
                            path: String::new(),
                            problem: Problem::NoPacket,
                        },
                    });
                    message.encoded = None;
                }
            }
            message
        })
        .boxed()
}

/// Layouts of packets told apart by identify keys of every shape a binary
/// family can have ([`family`]), with one to three messages for each,
/// holding values only it matches, a cell's edges often; a metadata key a
/// message's link leaves out gives way to a less specific packet, which
/// decodes it. With `damaged`, some messages hold values no packet
/// matches (`no_packet`).
pub(in crate::layout) fn case(damaged: bool) -> BoxedStrategy<Telemetry> {
    (time_source(), family())
        .prop_flat_map(|(time, family)| {
            let packets = family.identities.len();
            let specs = vec((body_spec(), time_fields(&time)), packets);
            (Just(time), Just(family), specs)
        })
        .prop_flat_map(move |(time, family, specs)| {
            let little = family.plan.little;
            let header = family
                .plan
                .shape
                .map_or_else(Vec::new, |shape| shape.fields(little));
            let layouts: Vec<PacketLayout> = specs
                .into_iter()
                .enumerate()
                .map(|(index, (body, count))| {
                    let shape = PacketShape {
                        name: format!("P{index}"),
                        params: format!("p{index}"),
                        id: 0,
                        identify: family.json(&family.identities[index]),
                        header: header.clone(),
                    };
                    lay_out(shape, little, &time, count, None, body)
                })
                .collect();
            let messages: Vec<BoxedStrategy<Vec<Message>>> = layouts
                .iter()
                .zip(&family.regions)
                .zip(&family.identities)
                .map(|((layout, region), identity)| {
                    let held = message(
                        &family,
                        layout,
                        &time,
                        region.clone(),
                        Some(identity.clone()),
                    );
                    let one = if damaged && !family.unheld.is_empty() {
                        let unheld = message(&family, layout, &time, family.unheld.clone(), None);
                        prop_oneof![2 => held, 1 => unheld].boxed()
                    } else {
                        held
                    };
                    vec(one, 1..=3).boxed()
                })
                .collect();
            (Just(time), Just(family), Just(layouts), messages)
        })
        .prop_map(|(time, family, packets, messages)| {
            let mut telemetry = assemble(family.plan.little, &time, &packets, messages);
            let metadata: Vec<&str> = family
                .keys
                .iter()
                .filter(|(key, _)| key.metadata())
                .map(|(key, _)| key.name())
                .collect();
            if !metadata.is_empty() {
                telemetry.bundle["families"][0]["metadata"] = json!(metadata);
            }
            telemetry
        })
        .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(n: i128) -> Val {
        Val::Int(n)
    }

    fn text(t: &str) -> Val {
        Val::Text(t.to_string())
    }

    const BYTE: Domain = Domain::Ints { min: 0, max: 255 };

    #[test]
    fn cells_cut_a_keys_values_where_a_set_changes() {
        let sets = [
            Set::Range {
                min: Some(10),
                max: Some(19),
            },
            Set::Is(int(15)),
        ];
        let refs: Vec<&Set> = sets.iter().collect();
        assert_eq!(
            cells(&BYTE, &refs, false),
            vec![
                Cell::Ints { first: 0, last: 9 },
                Cell::Ints {
                    first: 10,
                    last: 14
                },
                Cell::Ints {
                    first: 15,
                    last: 15
                },
                Cell::Ints {
                    first: 16,
                    last: 19
                },
                Cell::Ints {
                    first: 20,
                    last: 255
                },
            ]
        );
        let tags = [Set::In(vec![text("A"), text("HK")]), Set::Ne(text("B"))];
        let refs: Vec<&Set> = tags.iter().collect();
        assert_eq!(
            cells(&Domain::Text, &refs, true),
            vec![
                Cell::Text("A".into()),
                Cell::Text("B".into()),
                Cell::Text("HK".into()),
                Cell::Text("Z".into()),
                Cell::Other(int(0)),
                Cell::Absent,
            ]
        );
    }

    #[test]
    fn sets_compare_by_the_values_they_hold() {
        let listed = Set::In(vec![int(10), int(11)]);
        let ranged = Set::Range {
            min: Some(10),
            max: Some(11),
        };
        assert!(subset(&BYTE, false, &listed, &ranged) && subset(&BYTE, false, &ranged, &listed));
        assert!(subset(&BYTE, false, &Set::Is(int(3)), &Set::Ne(int(4))));
        assert!(!subset(&BYTE, false, &Set::Ne(int(4)), &Set::Is(int(3))));
        assert!(!overlap(&BYTE, false, &Set::Is(int(3)), &Set::Ne(int(3))));
        // In a byte, all but 255 is 0 to 254; metadata reads text too,
        // which ne holds and a range doesn't.
        let all_but = Set::Ne(int(255));
        let up_to = Set::Range {
            min: None,
            max: Some(254),
        };
        assert!(subset(&BYTE, false, &all_but, &up_to) && subset(&BYTE, false, &up_to, &all_but));
        assert!(subset(&BYTE, true, &up_to, &all_but) && !subset(&BYTE, true, &all_but, &up_to));
        // Text: ne holds every text but one, and integers; in holds what
        // it lists.
        assert!(subset(
            &Domain::Text,
            true,
            &Set::Is(text("HK")),
            &Set::Ne(text("A"))
        ));
        assert!(overlap(
            &Domain::Text,
            true,
            &Set::Ne(text("A")),
            &Set::Ne(text("B"))
        ));
        assert!(
            Set::Ne(text("A")).holds(&int(7))
                && !Set::In(vec![text("A"), text("B")]).holds(&int(7))
        );
    }

    /// Two packets holding the same values, spelled two ways, aren't more
    /// specific than each other, so they can't share a set (§4).
    #[test]
    fn the_same_values_spelled_two_ways_dont_nest() {
        let keys = vec![(Key::Id, BYTE)];
        let listed: Identity = BTreeMap::from([(Key::Id, Set::In(vec![int(10), int(11)]))]);
        let ranged: Identity = BTreeMap::from([(
            Key::Id,
            Set::Range {
                min: Some(10),
                max: Some(11),
            },
        )]);
        assert!(within(&keys, &listed, &ranged) && within(&keys, &ranged, &listed));
        assert!(!more_specific(&keys, &listed, &ranged));
        assert!(!more_specific(&keys, &ranged, &listed));
        assert!(!nests(&keys, &listed, &ranged));
    }

    #[test]
    fn a_metadata_key_left_out_gives_way_to_a_less_specific_packet() {
        let plan = Plan {
            little: false,
            shape: None,
            lane: true,
            tag: false,
        };
        let general: Identity = BTreeMap::from([(Key::Id, Set::Is(int(5)))]);
        let specific: Identity = BTreeMap::from([
            (Key::Id, Set::Is(int(5))),
            (Key::Lane, Set::In(vec![int(1), int(2)])),
        ]);
        let family = Family::new(plan, vec![general, specific]);
        let lane = family
            .keys
            .iter()
            .position(|(k, _)| *k == Key::Lane)
            .unwrap();
        let absent = family.cells[lane].len() - 1;
        assert_eq!(family.cells[lane][absent], Cell::Absent);
        let id = family.keys.iter().position(|(k, _)| *k == Key::Id).unwrap();
        let five = family.cells[id]
            .iter()
            .position(|cell| cell.sample() == Some(int(5)))
            .unwrap();
        let one = family.cells[lane]
            .iter()
            .position(|cell| cell.sample() == Some(int(1)))
            .unwrap();
        let mut held = vec![0; family.keys.len()];
        held[id] = five;
        held[lane] = one;
        assert_eq!(family.winner(&held), Some(1));
        held[lane] = absent;
        assert_eq!(family.winner(&held), Some(0));
    }

    /// The families drawn reach every key shape, form and nesting, and a
    /// more specific packet giving way where its metadata is left out.
    #[test]
    fn keyed_families_reach_every_case() {
        use proptest::strategy::ValueTree;
        use proptest::test_runner::TestRunner;

        let mut runner = TestRunner::deterministic();
        let strategy = family();
        let mut found = BTreeSet::new();
        for _ in 0..400 {
            let family = strategy.new_tree(&mut runner).unwrap().current();
            match family.plan.shape {
                Some(Shape::Signed { form, bits }) => {
                    found.insert(format!("signed {form:?}"));
                    found.insert(format!("signed of {bits} bits"));
                    if family.plan.little {
                        found.insert("signed in a little family".to_string());
                    }
                }
                Some(Shape::Odd { first, .. }) => {
                    found.insert(format!("odd, first {first}"));
                    if family.plan.little {
                        found.insert("odd in a little family".to_string());
                    }
                }
                Some(Shape::Flipped) => {
                    found.insert(format!("flipped in a little family {}", family.plan.little));
                }
                None => {}
            }
            if !family.unheld.is_empty() {
                found.insert("values no packet matches".to_string());
            }
            for (k, identity) in family.identities.iter().enumerate() {
                if identity.is_empty() {
                    found.insert("catch-all".to_string());
                }
                for (key, set) in identity {
                    let form = match set {
                        Set::Is(_) => "is",
                        Set::In(_) => "in",
                        Set::Ne(_) => "ne",
                        Set::Range { .. } => "range",
                    };
                    found.insert(format!("{} {form}", key.name()));
                    if let Set::Range { min: Some(min), .. } = set
                        && *min < 0
                    {
                        found.insert(format!("{} range from below zero", key.name()));
                    }
                    let past_exact = |value: &Val| matches!(value, Val::Int(n) if n.abs() > EXACT);
                    let wide = match set {
                        Set::Is(value) | Set::Ne(value) => past_exact(value),
                        Set::In(values) => values.iter().any(past_exact),
                        Set::Range { min, max } => {
                            min.iter().chain(max.iter()).any(|n| n.abs() > EXACT)
                        }
                    };
                    if wide {
                        found.insert(format!("{} past 2^53", key.name()));
                    }
                }
                // A range more specific than an ne holding the same
                // integers: only the text the ne holds tells them apart.
                for (j, other) in family.identities.iter().enumerate() {
                    for (key, domain) in &family.keys {
                        if let (Some(ranged @ Set::Range { .. }), Some(all_but @ Set::Ne(_))) =
                            (identity.get(key), other.get(key))
                            && family.above[k][j]
                            && subset(domain, false, all_but, ranged)
                        {
                            found.insert(format!(
                                "{} range inside an ne of its integers",
                                key.name()
                            ));
                        }
                    }
                }
                let below = (0..family.identities.len())
                    .filter(|j| family.above[k][*j])
                    .count();
                if below >= 2 {
                    found.insert("nested two deep".to_string());
                }
                // A message this packet decodes with a metadata key left
                // out that a more specific packet, matching it otherwise,
                // reads: that packet gave way.
                for combination in &family.regions[k] {
                    for (at, (key, _)) in family.keys.iter().enumerate() {
                        if matches!(family.cells[at][combination[at]], Cell::Other(_))
                            && matches!(identity.get(key), Some(Set::Ne(_)))
                        {
                            found.insert(format!("{} of the other type, held by ne", key.name()));
                        }
                        if family.cells[at][combination[at]] != Cell::Absent {
                            continue;
                        }
                        let gave_way = family.identities.iter().enumerate().any(|(j, other)| {
                            family.above[j][k]
                                && other.contains_key(key)
                                && family.keys.iter().enumerate().all(|(b, (other_key, _))| {
                                    b == at
                                        || other.get(other_key).is_none_or(|set| {
                                            family.cells[b][combination[b]]
                                                .sample()
                                                .is_some_and(|value| set.holds(&value))
                                        })
                                })
                        });
                        if gave_way {
                            found.insert(format!("{} left out, a packet giving way", key.name()));
                        }
                    }
                }
            }
        }
        let wanted = [
            "signed TwosComplement",
            "signed SignMagnitude",
            "signed OnesComplement",
            "signed of 8 bits",
            "signed of 16 bits",
            "odd, first true",
            "odd, first false",
            "signed in a little family",
            "odd in a little family",
            "flipped in a little family true",
            "flipped in a little family false",
            "values no packet matches",
            "catch-all",
            "nested two deep",
            "id is",
            "id in",
            "id ne",
            "id range",
            "k is",
            "k in",
            "k ne",
            "k range",
            "k range from below zero",
            "lane is",
            "lane in",
            "lane ne",
            "lane range",
            "lane range from below zero",
            "lane past 2^53",
            "tag is",
            "tag in",
            "tag ne",
            "lane left out, a packet giving way",
            "tag left out, a packet giving way",
            "lane of the other type, held by ne",
            "lane range inside an ne of its integers",
            "tag of the other type, held by ne",
        ];
        let missing: Vec<&str> = wanted
            .iter()
            .copied()
            .filter(|want| !found.contains(*want))
            .collect();
        assert!(missing.is_empty(), "never reached: {missing:?}");
    }

    /// The messages drawn hold metadata as integers and as their decimal
    /// text, values of the other type, leave metadata out, write a signed
    /// key's second zero, hold values no packet matches, and are refused
    /// encoding for a set on metadata.
    #[test]
    fn keyed_messages_reach_every_case() {
        use proptest::strategy::ValueTree;
        use proptest::test_runner::TestRunner;

        let mut runner = TestRunner::deterministic();
        let strategy = case(true);
        let mut found = BTreeSet::new();
        for _ in 0..300 {
            let telemetry = strategy.new_tree(&mut runner).unwrap().current();
            let family = &telemetry.bundle["families"][0];
            let declared: Vec<String> = family["metadata"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|name| name.as_str().map(str::to_string))
                .collect();
            let header = &telemetry.bundle["sets"][0]["packets"][0]["entries"];
            let signed = header
                .as_array()
                .into_iter()
                .flatten()
                .find(|entry| entry["name"] == "k" && entry["type"] == "int")
                .and_then(|entry| entry["size_bits"].as_u64());
            for message in &telemetry.messages {
                if message.damage.is_some() {
                    found.insert("no packet".to_string());
                    continue;
                }
                if message
                    .encoded
                    .as_ref()
                    .is_some_and(|encoded| encoded.refused.is_some())
                {
                    found.insert("refused".to_string());
                }
                // Text in an integer's one spelling metadata reads (§3.2).
                let integer = |text: &str| {
                    text.parse::<i128>().is_ok_and(|n| {
                        n.to_string() == text
                            && (i128::from(i64::MIN)..=i128::from(u64::MAX)).contains(&n)
                    })
                };
                for name in &declared {
                    let kind = match message.metadata.iter().find(|(held, _)| held == name) {
                        None => "left out",
                        Some((_, Meta::Text(text))) if integer(text) => "integer text",
                        Some((_, Meta::Text(_))) => "text",
                        Some(_) => "integer",
                    };
                    found.insert(format!("{name} {kind}"));
                }
                let zero = message
                    .record
                    .iter()
                    .any(|(name, raw)| name == "k" && *raw == super::super::Raw::Int(0));
                let second_zero = match signed {
                    Some(8) => matches!(message.payload.get(1), Some(0x80 | 0xFF)),
                    Some(16) => matches!(
                        message.payload.get(1..3),
                        Some([0x80 | 0xFF, _] | [_, 0x80 | 0xFF])
                    ),
                    _ => false,
                };
                if zero && second_zero {
                    found.insert("a second zero".to_string());
                }
            }
        }
        let wanted = [
            "no packet",
            "refused",
            "lane left out",
            "lane integer text",
            "lane integer",
            "lane text",
            "tag left out",
            "tag text",
            "tag integer",
            "tag integer text",
            "a second zero",
        ];
        let missing: Vec<&str> = wanted
            .iter()
            .copied()
            .filter(|want| !found.contains(*want))
            .collect();
        assert!(missing.is_empty(), "never reached: {missing:?}");
    }

    /// A flipped key names the other byte order from its family's; an odd
    /// one names big in a little-endian family, where a little-endian odd
    /// size has no reading (§2.1), and nothing in a big-endian one.
    #[test]
    fn a_keys_own_byte_order_is_named_where_it_differs() {
        for little in [false, true] {
            let flipped = &Shape::Flipped.fields(little)[0];
            let other = if little { "big" } else { "little" };
            assert_eq!(flipped.json(little)["byte_order"], json!(other));
            let odd = Shape::Odd {
                bits: 11,
                first: true,
            }
            .fields(little);
            let named = odd[0].json(little).get("byte_order").cloned();
            assert_eq!(named, little.then(|| json!("big")), "little {little}");
        }
    }

    #[test]
    fn a_signed_keys_second_zero_reads_as_zero() {
        for form in [Form::SignMagnitude, Form::OnesComplement] {
            let field = HeaderField {
                name: "k",
                bits: 8,
                signed: Some(form),
                little: None,
            };
            let negative = match form {
                Form::SignMagnitude => 0x80,
                _ => 0xFF,
            };
            assert_eq!(field.raw(negative), super::super::Raw::Int(0), "{form:?}");
        }
        let twos = HeaderField {
            name: "k",
            bits: 16,
            signed: Some(Form::TwosComplement),
            little: None,
        };
        assert_eq!(twos.raw(0xFFFF), super::super::Raw::Int(-1));
        assert_eq!(twos.raw(0x8000), super::super::Raw::Int(-32768));
    }
}
