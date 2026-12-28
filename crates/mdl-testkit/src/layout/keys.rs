//! Packets told apart by identify keys of every shape (IR 2.6,
//! `spec/decoding.md` §4), as this module reads §4, apart from `mdl`'s
//! reading of it. A key matches one value, values listed (`in`), every
//! value but one (`ne`) or, for an integer, a range. A bytes key's values
//! are its bytes in lowercase hex, as the IR writes them, compared
//! exactly, so as text. A key a message can't
//! read (metadata its link leaves out) matches nothing, so a more specific
//! packet gives way to a less specific one, which then decodes the
//! message. A binary family's keys are `keys/binary.rs`'s, a JSON
//! family's `json/keys.rs`'s.
//!
//! These keys can be 16 bits wide or anything metadata holds, too many
//! values to try one by one, so each key's values are cut into cells at
//! every bound a packet's set names. Within a cell every set holds or
//! fails alike, so the packet a message decodes as is the same for every
//! value in it, and messages draw a cell, then a value in it, its edges
//! often.

use std::collections::{BTreeMap, BTreeSet};

use proptest::collection::btree_set;
use proptest::option;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use serde_json::{Map, Value, json};

use crate::layout::{Meta, Refusal, Validation};

mod binary;

pub(in crate::layout) use binary::{bytes_case, case, validation};

/// The most packets a set has.
const MOST_PACKETS: usize = 4;

/// The integers a JSON number holds exactly; past them the IR writes an
/// integer as a string.
pub(in crate::layout) const EXACT: i128 = (1 << 53) - 1;

/// Text none of a `tag`'s sets names, the first of these none names.
const OTHER_TAGS: [&str; 3] = ["Z", "ZZ", "Q9"];

/// Values of the other type from what a metadata key's sets name, which
/// only `ne` holds: text for `lane`, digits past the integers metadata
/// reads and integer spellings that aren't the one among it (§3.2); and
/// integers for `tag`. Metadata's text no set names, where sets name both.
const OTHER_TEXT: [&str; 6] = [
    "18446744073709551616",
    "99999999999999999999",
    "-9223372036854775809",
    "05",
    "-0",
    "abc",
];
const OTHER_INTS: [i128; 5] = [0, 7, -1, i64::MIN as i128, u64::MAX as i128];

/// Text a pointer reads that no set names: an integer's spellings among
/// it, which a pointer compares exactly, so they aren't integers (§3.2).
const POINTER_TEXT: [&str; 7] = [
    "5",
    "-1",
    "9007199254740993",
    "18446744073709551616",
    "abc",
    "",
    "Z",
];

/// A key a set's packets may have: a binary family's header fields `id`
/// and `k`; metadata, `lane` and `tag`; and a JSON family's pointers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::layout) enum Key {
    Id,
    K,
    Lane,
    Tag,
    /// `/kind`.
    Kind,
    /// `/hdr/sub`, a member of a member.
    Sub,
    /// `/ids/1`: an array's element, or an object's member `1`.
    Slot,
    /// `/a~1b`: the member `a/b`.
    Slash,
    /// `/~0k`: the member `~k`.
    Tilde,
}

impl Key {
    /// Its name in a packet's `identify`: a field's or metadata's name, or
    /// a JSON Pointer.
    pub(in crate::layout) fn name(self) -> &'static str {
        match self {
            Key::Id => "id",
            Key::K => "k",
            Key::Lane => "lane",
            Key::Tag => "tag",
            Key::Kind => "/kind",
            Key::Sub => "/hdr/sub",
            Key::Slot => "/ids/1",
            Key::Slash => "/a~1b",
            Key::Tilde => "/~0k",
        }
    }

    pub(in crate::layout) fn metadata(self) -> bool {
        matches!(self, Key::Lane | Key::Tag)
    }

    pub(in crate::layout) fn pointer(self) -> bool {
        matches!(
            self,
            Key::Kind | Key::Sub | Key::Slot | Key::Slash | Key::Tilde
        )
    }

    /// Whether a message may hold no value it reads: metadata its link
    /// leaves out, or nothing a pointer can read (§4).
    fn absent(self) -> bool {
        self.metadata() || self.pointer()
    }

    /// How often a packet drawn afresh has it: the family's first key
    /// mostly.
    fn often(self) -> f64 {
        if matches!(self, Key::Id | Key::Kind) {
            0.7
        } else {
            0.45
        }
    }
}

/// A value a key reads.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::layout) enum Val {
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

    /// As a key's one value, an `in` value or `ne`'s value writes it: at
    /// a pointer an integer past ±(2^53 − 1) typed as one (IR 2.7), where
    /// the string would be text.
    fn constant(&self, key: Key) -> Value {
        match self {
            Val::Int(n) if key.pointer() && n.abs() > EXACT => {
                json!({ "integer": n.to_string() })
            }
            _ => self.json(),
        }
    }
}

/// The values a key matches, in the form the IR writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::layout) enum Set {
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
    pub(in crate::layout) fn holds(&self, value: &Val) -> bool {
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

    /// The integers past ±(2^53 − 1) it names, a range's bounds apart.
    pub(in crate::layout) fn wide(&self) -> Vec<i128> {
        let wide = |value: &Val| match value {
            Val::Int(n) if n.abs() > EXACT => Some(*n),
            Val::Int(_) | Val::Text(_) => None,
        };
        match self {
            Set::Is(one) | Set::Ne(one) => wide(one).into_iter().collect(),
            Set::In(values) => values.iter().filter_map(wide).collect(),
            Set::Range { .. } => Vec::new(),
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

    /// As `key`'s set in a packet's `identify`.
    fn json(&self, key: Key) -> Value {
        match self {
            Set::Is(value) => value.constant(key),
            Set::In(values) => {
                let values: Vec<Value> = values.iter().map(|value| value.constant(key)).collect();
                json!({ "kind": "in", "values": values })
            }
            Set::Ne(value) => json!({ "kind": "ne", "value": value.constant(key) }),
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
pub(in crate::layout) enum Domain {
    Ints {
        min: i128,
        max: i128,
    },
    Text,
    /// A bytes field's values of `length` bytes, which its sets name in
    /// lowercase hex; bytes have no order, so no range holds them.
    Bytes {
        length: u32,
    },
    /// Integers from `min` to `max`, and text, as a JSON family's keys
    /// read them; its sets may name both.
    Either {
        min: i128,
        max: i128,
        reads: Reads,
    },
}

/// How a key that reads integers and text compares them (§3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::layout) enum Reads {
    /// Exactly: the text `"5"` isn't 5. Its sets name an integer past
    /// ±(2^53 − 1) only as a range's bound, as IR 2.6 has it.
    Pointer,
    /// Exactly, as [`Reads::Pointer`], its sets naming an integer past
    /// ±(2^53 − 1) too, typed as one (IR 2.7).
    Typed,
    /// By value: text in an integer's one decimal spelling is that
    /// integer.
    Metadata,
}

impl Domain {
    /// Whether a set can name `value`. The IR writes an integer past
    /// ±(2^53 − 1) as a string, which a pointer key reads as text, so a
    /// pointer's sets name such an integer only as a range's bound, or
    /// typed as one where the key is [`Reads::Typed`]; and metadata reads
    /// text in an integer's one spelling as that integer, so its sets
    /// name no such text.
    fn names(&self, value: &Val) -> bool {
        match (self, value) {
            (
                Domain::Either {
                    reads: Reads::Pointer,
                    ..
                },
                Val::Int(n),
            ) => n.abs() <= EXACT,
            (
                Domain::Either {
                    reads: Reads::Metadata,
                    min,
                    max,
                },
                Val::Text(text),
            ) => !text
                .parse::<i128>()
                .is_ok_and(|n| n.to_string() == *text && (*min..=*max).contains(&n)),
            _ => true,
        }
    }

    /// Whether a set can name every value `set` lists.
    fn names_all(&self, set: &Set) -> bool {
        match set {
            Set::Is(value) | Set::Ne(value) => self.names(value),
            Set::In(values) => values.iter().all(|value| self.names(value)),
            Set::Range { .. } => true,
        }
    }

    /// Text it reads that its sets may not name, as messages hold it.
    fn spare(&self) -> &'static [&'static str] {
        match self {
            Domain::Either {
                reads: Reads::Pointer,
                ..
            }
            | Domain::Either {
                reads: Reads::Typed,
                ..
            } => &POINTER_TEXT,
            Domain::Either {
                reads: Reads::Metadata,
                ..
            } => &OTHER_TEXT,
            Domain::Ints { .. } | Domain::Text | Domain::Bytes { .. } => &[],
        }
    }
}

/// Bytes as lowercase hex, two digits a byte, as the IR writes them.
pub(in crate::layout) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The bytes lowercase hex names, two digits a byte; `None` for anything
/// else.
pub(in crate::layout) fn unhex(text: &str) -> Option<Vec<u8>> {
    let digit = |c: &u8| c.is_ascii_digit() || (b'a'..=b'f').contains(c);
    if !text.len().is_multiple_of(2) || !text.as_bytes().iter().all(digit) {
        return None;
    }
    text.as_bytes()
        .chunks(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
        })
        .collect()
}

/// Values of `length` bytes that a bytes key's anchors leave out, so no
/// set names them unless narrowed onto one.
fn spare_bytes(length: u32) -> Vec<String> {
    [0xa5_u8, 0x5a, 0xc3]
        .iter()
        .map(|byte| hex(&vec![*byte; length as usize]))
        .collect()
}

/// More values of `length` bytes, for when sets have been narrowed onto
/// every spare one: `3c` bytes ending in each byte.
fn more_bytes(length: u32) -> impl Iterator<Item = String> {
    (0..=u8::MAX).map(move |last| {
        let mut bytes = vec![0x3c; length as usize];
        if let Some(end) = bytes.last_mut() {
            *end = last;
        }
        hex(&bytes)
    })
}

/// A run of a key's values that every set of a family holds or fails
/// alike, or a message holding none it reads: metadata its link leaves
/// out, nothing a pointer can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::layout) enum Cell {
    Ints {
        first: i128,
        last: i128,
    },
    Text(String),
    /// Values of the other type from what a metadata key's sets name: as
    /// none names one, only `ne` holds them.
    Other(Val),
    /// Text no set names, any of these: every set holds them alike.
    Spare(Vec<String>),
    Absent,
}

impl Cell {
    /// A value in it, the same for every set; none where it's absent.
    pub(in crate::layout) fn sample(&self) -> Option<Val> {
        match self {
            Cell::Ints { first, .. } => Some(Val::Int(*first)),
            Cell::Text(text) => Some(Val::Text(text.clone())),
            Cell::Other(value) => Some(value.clone()),
            Cell::Spare(texts) => texts.first().map(|text| Val::Text(text.clone())),
            Cell::Absent => None,
        }
    }
}

/// A key's cells for these sets: its integers cut at each set's bounds,
/// and each text a set names and text none does. With `absent`, for a
/// key a message may hold no value for (metadata, a pointer), a cell for
/// that, and for a key whose sets name one type, values of the other,
/// which it reads too.
fn cells(domain: &Domain, sets: &[&Set], absent: bool) -> Vec<Cell> {
    let named = || -> BTreeSet<String> { sets.iter().flat_map(|set| set.texts()).collect() };
    let mut cells: Vec<Cell> = match domain {
        Domain::Ints { min, max } => int_cells(*min, *max, sets),
        // Text none names: one of a few, and past them, as sets narrowed
        // onto each of them may name them all, another.
        Domain::Text => {
            let named = named();
            let other = OTHER_TAGS
                .iter()
                .map(|text| text.to_string())
                .chain((0..).map(|k| format!("Z{k}")))
                .find(|text| !named.contains(text));
            named.into_iter().chain(other).map(Cell::Text).collect()
        }
        Domain::Either { min, max, reads } => {
            let named = named();
            // Where sets name wide integers, the digits of each as text,
            // which none names: a cell of their own, so messages hold a
            // packet's number as a string as often as any other text.
            let digits: BTreeSet<String> = match reads {
                Reads::Typed => sets
                    .iter()
                    .flat_map(|set| set.wide())
                    .map(|n| n.to_string())
                    .filter(|text| !named.contains(text))
                    .collect(),
                Reads::Pointer | Reads::Metadata => BTreeSet::new(),
            };
            let mut spare: Vec<String> = domain
                .spare()
                .iter()
                .filter(|text| !named.contains(**text) && !digits.contains(**text))
                .map(|text| text.to_string())
                .collect();
            // Sets narrowed onto every spare text name them all: other
            // text, which no integer spelling is, stands for the rest.
            if spare.is_empty() {
                spare.extend(
                    (0..)
                        .map(|k| format!("x{k}"))
                        .find(|text| !named.contains(text)),
                );
            }
            let mut cells = int_cells(*min, *max, sets);
            cells.extend(named.into_iter().map(Cell::Text));
            if !digits.is_empty() {
                cells.push(Cell::Spare(digits.into_iter().collect()));
            }
            if !spare.is_empty() {
                cells.push(Cell::Spare(spare));
            }
            cells
        }
        // Each value a set names, and the rest, which every set holds
        // alike.
        Domain::Bytes { length } => {
            let named = named();
            let mut spare: Vec<String> = spare_bytes(*length)
                .into_iter()
                .filter(|text| !named.contains(text))
                .collect();
            if spare.is_empty() {
                spare.extend(more_bytes(*length).find(|text| !named.contains(text)));
            }
            let mut cells: Vec<Cell> = named.into_iter().map(Cell::Text).collect();
            if !spare.is_empty() {
                cells.push(Cell::Spare(spare));
            }
            cells
        }
    };
    if absent {
        match domain {
            Domain::Ints { .. } => cells.push(Cell::Other(Val::Text(OTHER_TEXT[0].to_string()))),
            Domain::Text => cells.push(Cell::Other(Val::Int(OTHER_INTS[0]))),
            Domain::Either { .. } | Domain::Bytes { .. } => {}
        }
        cells.push(Cell::Absent);
    }
    cells
}

/// Integers from `min` to `max` cut at each set's bounds.
fn int_cells(min: i128, max: i128, sets: &[&Set]) -> Vec<Cell> {
    let cuts: BTreeSet<i128> = std::iter::once(min)
        .chain(sets.iter().flat_map(|set| set.cuts()))
        .filter(|cut| min <= *cut && *cut <= max)
        .collect();
    let cuts: Vec<i128> = cuts.into_iter().collect();
    cuts.iter()
        .enumerate()
        .map(|(at, first)| Cell::Ints {
            first: *first,
            last: cuts.get(at + 1).map_or(max, |next| next - 1),
        })
        .collect()
}

/// Whether every value `a` holds, `b` holds, of what a key reads (a
/// metadata key or a pointer reads both types).
fn subset(domain: &Domain, absent: bool, a: &Set, b: &Set) -> bool {
    cells(domain, &[a, b], absent).iter().all(|cell| {
        cell.sample()
            .is_none_or(|value| !a.holds(&value) || b.holds(&value))
    })
}

/// Whether some value both hold.
fn overlap(domain: &Domain, absent: bool, a: &Set, b: &Set) -> bool {
    cells(domain, &[a, b], absent).iter().any(|cell| {
        cell.sample()
            .is_some_and(|value| a.holds(&value) && b.holds(&value))
    })
}

/// A packet's identify keys. None for the catch-all.
pub(in crate::layout) type Identity = BTreeMap<Key, Set>;

/// A set of a key's values: one, two or three listed, every value but
/// one, or for an integer a range with one bound or two, never every value
/// or none, which validation refuses. Bytes take no range.
fn set(domain: Domain, anchors: Vec<Val>) -> BoxedStrategy<Set> {
    let common = |anchors: Vec<Val>| {
        let anchor = move || select(anchors.clone());
        prop_oneof![
            anchor().prop_map(Set::Is),
            btree_set(anchor(), 2..=3).prop_map(|values| Set::In(values.into_iter().collect())),
            anchor().prop_map(Set::Ne),
        ]
    };
    match domain {
        Domain::Text | Domain::Bytes { .. } => common(anchors).boxed(),
        Domain::Either { min, max, .. } => {
            let names: Vec<Val> = anchors
                .iter()
                .filter(|value| domain.names(value))
                .cloned()
                .collect();
            let ints: Vec<i128> = anchors
                .iter()
                .filter_map(|value| match value {
                    Val::Int(n) => Some(*n),
                    Val::Text(_) => None,
                })
                .collect();
            let int = || select(ints.clone());
            let range = (option::of(int()), option::of(int()))
                .prop_filter_map("a range of some values and not all", move |(low, high)| {
                    range(low, high, min, max)
                });
            prop_oneof![3 => common(names), 1 => range].boxed()
        }
        Domain::Ints { min, max } => {
            let common = common(anchors.clone());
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
/// within one of its cells. `None` where it holds too little, or a value
/// it would name can't be named.
fn narrower(domain: &Domain, set: &Set, pick: Index, how: usize) -> Option<Set> {
    narrowed(domain, set, pick, how).filter(|narrow| domain.names_all(narrow))
}

fn narrowed(domain: &Domain, set: &Set, pick: Index, how: usize) -> Option<Set> {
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
            let (Domain::Ints { min, max } | Domain::Either { min, max, .. }) = domain else {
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
pub(in crate::layout) struct Family {
    pub(in crate::layout) keys: Vec<(Key, Domain)>,
    pub(in crate::layout) identities: Vec<Identity>,
    /// Each key's cells, in `keys`' order.
    pub(in crate::layout) cells: Vec<Vec<Cell>>,
    /// `above[k][j]`: whether packet `k` is more specific than `j`.
    pub(in crate::layout) above: Vec<Vec<bool>>,
    /// The cells, one per key, each packet's messages hold.
    pub(in crate::layout) regions: Vec<Vec<Vec<usize>>>,
    /// The cells no packet matches.
    pub(in crate::layout) unheld: Vec<Vec<usize>>,
}

/// Whether some message matches both: on each key both have, some value
/// both hold.
fn meets(keys: &[(Key, Domain)], a: &Identity, b: &Identity) -> bool {
    keys.iter()
        .all(|(key, domain)| match (a.get(key), b.get(key)) {
            (Some(ours), Some(theirs)) => overlap(domain, key.absent(), ours, theirs),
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
            .is_some_and(|ours| subset(domain, key.absent(), ours, theirs)),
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
    pub(in crate::layout) fn new(keys: Vec<(Key, Domain)>, identities: Vec<Identity>) -> Family {
        let cells: Vec<Vec<Cell>> = keys
            .iter()
            .map(|(key, domain)| {
                let sets: Vec<&Set> = identities.iter().filter_map(|i| i.get(key)).collect();
                cells(domain, &sets, key.absent())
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

    /// One to four packets' identities from `draws`, nested as validation
    /// requires, with a catch-all at `catch_all`, each of them some
    /// message's packet: a packet more specific packets cover whole
    /// decodes nothing, so it's left out.
    pub(in crate::layout) fn build(
        keys: Vec<(Key, Domain)>,
        draws: &[Draw],
        catch_all: Option<Index>,
    ) -> Family {
        let mut kept: Vec<Identity> = Vec::new();
        for draw in draws {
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
        let family = Family::new(keys.clone(), kept);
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
        Family::new(keys, decoding)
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
    pub(in crate::layout) fn winner(&self, combination: &[usize]) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (k, identity) in self.identities.iter().enumerate() {
            if self.matches(identity, combination) && best.is_none_or(|best| self.above[k][best]) {
                best = Some(k);
            }
        }
        best
    }

    pub(in crate::layout) fn json(&self, identity: &Identity) -> Value {
        identify_json(identity)
    }
}

/// An identity as a packet's `identify` writes it.
pub(in crate::layout) fn identify_json(identity: &Identity) -> Value {
    let keys: Map<String, Value> = identity
        .iter()
        .map(|(key, set)| (key.name().to_string(), set.json(*key)))
        .collect();
    Value::Object(keys)
}

/// A validation case with what it was made from: its keys and its
/// packets' identities.
pub(in crate::layout) type Unnested = (Vec<(Key, Domain)>, Vec<Identity>, Validation);

/// Packets' identities from `draws` as [`Family::build`] draws them, kept
/// whether they nest or not, for a set validation may refuse: up to
/// [`MOST_PACKETS`], then now and then a catch-all at `catch_all` and one
/// of them again (the catch-all among them) at `again`'s second index.
pub(in crate::layout) fn unnested(
    keys: &[(Key, Domain)],
    draws: &[Draw],
    again: Option<(Index, Index)>,
    catch_all: Option<Index>,
) -> Vec<Identity> {
    let mut kept: Vec<Identity> = Vec::new();
    for draw in draws {
        if kept.len() == MOST_PACKETS {
            break;
        }
        if let Some(candidate) = candidate(keys, draw, &kept) {
            kept.push(candidate);
        }
    }
    // The catch-all first, so the one repeated may be it.
    if let Some(at) = catch_all {
        kept.insert(at.index(kept.len() + 1), Identity::new());
    }
    if let Some((which, at)) = again
        && !kept.is_empty()
    {
        let copy = kept[which.index(kept.len())].clone();
        kept.insert(at.index(kept.len() + 1), copy);
    }
    kept
}

/// How two packets' identities stand, for reach tests: apart (no label),
/// one more specific, or clashing, and why: the same identity (two
/// catch-alls among them), the same values spelled two ways, each keyed on
/// something the other isn't, a key whose sets overlap with neither inside
/// the other (named by the key, its domain and the sets' forms), each
/// narrower than the other on a key of its own, or one with more keys and
/// the other with narrower values.
#[cfg(test)]
pub(in crate::layout) fn relation(
    keys: &[(Key, Domain)],
    earlier: &Identity,
    later: &Identity,
) -> Vec<String> {
    if !meets(keys, earlier, later) {
        return Vec::new();
    }
    if more_specific(keys, later, earlier) {
        return vec!["later more specific".to_string()];
    }
    if more_specific(keys, earlier, later) {
        return vec!["earlier more specific".to_string()];
    }
    if earlier == later && earlier.is_empty() {
        return vec!["identical catch-alls".to_string()];
    }
    if earlier == later {
        return vec!["identical".to_string()];
    }
    if within(keys, earlier, later) && within(keys, later, earlier) {
        return vec!["the same values spelled two ways".to_string()];
    }
    let mut labels = Vec::new();
    let ours: BTreeSet<&Key> = earlier.keys().collect();
    let theirs: BTreeSet<&Key> = later.keys().collect();
    if !ours.is_subset(&theirs) && !theirs.is_subset(&ours) {
        labels.push("keys apart".to_string());
    }
    let form = |set: &Set| match set {
        Set::Is(_) => "is",
        Set::In(_) => "in",
        Set::Ne(_) => "ne",
        Set::Range { .. } => "range",
    };
    for (key, domain) in keys {
        let (Some(a), Some(b)) = (earlier.get(key), later.get(key)) else {
            continue;
        };
        let absent = key.absent();
        if subset(domain, absent, a, b) || subset(domain, absent, b, a) {
            continue;
        }
        let kind = match domain {
            Domain::Ints { .. } => "integers",
            Domain::Text => "text",
            Domain::Bytes { .. } => "bytes",
            Domain::Either { .. } => "integers and text",
        };
        labels.push(format!("crossing on {key:?}, {kind}"));
        let mut forms = [form(a), form(b)];
        forms.sort_unstable();
        labels.push(format!("crossing {}/{}", forms[0], forms[1]));
    }
    if labels.is_empty() && ours == theirs {
        labels.push("each narrower on a key of its own".to_string());
    } else if labels.is_empty() {
        labels.push("more keys, narrower values on the other".to_string());
    }
    labels
}

/// For each packet, the earlier ones some message can match alike, neither
/// more specific than the other (§4): those validation refuses it for.
pub(in crate::layout) fn conflicts(
    keys: &[(Key, Domain)],
    identities: &[Identity],
) -> Vec<Vec<usize>> {
    identities
        .iter()
        .enumerate()
        .map(|(later, identity)| {
            (0..later)
                .filter(|&earlier| {
                    let other = &identities[earlier];
                    meets(keys, other, identity)
                        && !more_specific(keys, other, identity)
                        && !more_specific(keys, identity, other)
                })
                .collect()
        })
        .collect()
}

/// How a packet's keys are drawn: afresh, each key the family has now and
/// then, or narrowed from a packet already kept, so packets nest often.
#[derive(Debug, Clone)]
pub(in crate::layout) struct Draw {
    narrow: bool,
    of: Index,
    key: Index,
    pick: Index,
    how: usize,
    fresh: Vec<Option<Set>>,
}

/// A draw for a family with these keys, each key's sets drawn from its
/// `anchors`.
pub(in crate::layout) fn draw(
    keys: &[(Key, Domain)],
    anchors: impl Fn(Key) -> Vec<Val>,
) -> BoxedStrategy<Draw> {
    let fresh: Vec<BoxedStrategy<Option<Set>>> = keys
        .iter()
        .map(|(key, domain)| {
            option::weighted(key.often(), set(domain.clone(), anchors(*key))).boxed()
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

/// A value in a cell: an integer cell's first or last as often as one
/// between; `None` for a key the message holds no value of.
pub(in crate::layout) fn value_in(cell: &Cell) -> BoxedStrategy<Option<Val>> {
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
        Cell::Spare(texts) => select(texts).prop_map(|text| Some(Val::Text(text))).boxed(),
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

/// An integer as a link delivers it: as one, or as its decimal text, which
/// compares by value (§3.2).
pub(in crate::layout) fn meta_int(n: i128, as_text: bool) -> Meta {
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
pub(in crate::layout) fn framed(identity: &Identity) -> Result<Vec<(String, Meta)>, Refusal> {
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

    const POINTER: Domain = Domain::Either {
        min: i64::MIN as i128,
        max: u64::MAX as i128,
        reads: Reads::Pointer,
    };
    const METADATA: Domain = Domain::Either {
        min: i64::MIN as i128,
        max: u64::MAX as i128,
        reads: Reads::Metadata,
    };

    /// A pointer compares exactly, so the text "5" isn't 5 and a set
    /// naming both holds both; metadata compares by value, so its sets name
    /// no text an integer is (§3.2).
    /// A bytes key's cells are each value its sets name and the spare
    /// values none does, which every set holds alike; no range, and two
    /// `ne`s on different values meet, while an `ne` is never inside a
    /// list.
    #[test]
    fn a_bytes_key_compares_its_values_exactly() {
        let two = Domain::Bytes { length: 2 };
        let (a, b) = (text("0001"), text("c0ff"));
        let listed = Set::In(vec![a.clone(), b.clone()]);
        assert_eq!(
            cells(&two, &[&listed, &Set::Ne(a.clone())], false),
            [
                Cell::Text("0001".to_string()),
                Cell::Text("c0ff".to_string()),
                Cell::Spare(vec!["a5a5".into(), "5a5a".into(), "c3c3".into()]),
            ]
        );
        assert!(subset(&two, false, &Set::Is(a.clone()), &listed));
        assert!(subset(
            &two,
            false,
            &Set::Is(a.clone()),
            &Set::Ne(b.clone())
        ));
        assert!(!subset(&two, false, &Set::Ne(b.clone()), &listed));
        assert!(overlap(
            &two,
            false,
            &Set::Ne(a.clone()),
            &Set::Ne(b.clone())
        ));
        assert!(!overlap(
            &two,
            false,
            &Set::Is(a.clone()),
            &Set::Ne(a.clone())
        ));
        // A set narrowed onto a spare value names it, so it's a cell of
        // its own and no longer spare.
        let spare = Set::Is(text("a5a5"));
        assert_eq!(
            cells(&two, &[&spare], false),
            [
                Cell::Text("a5a5".to_string()),
                Cell::Spare(vec!["5a5a".into(), "c3c3".into()]),
            ]
        );
        // Sets narrowed onto every spare value name them all; another
        // value stands for the rest.
        let all_spares = Set::In(vec![text("5a5a"), text("a5a5"), text("c3c3")]);
        assert_eq!(
            cells(&two, &[&all_spares], false),
            [
                Cell::Text("5a5a".to_string()),
                Cell::Text("a5a5".to_string()),
                Cell::Text("c3c3".to_string()),
                Cell::Spare(vec!["3c00".into()]),
            ]
        );
        assert_eq!(hex(&[0x0a, 0xff]), "0aff");
        assert_eq!(unhex("0aff"), Some(vec![0x0a, 0xff]));
        for bad in ["0AFF", "0af", "+a", "zz", "0x0a"] {
            assert_eq!(unhex(bad), None, "{bad}");
        }
    }

    /// Text and pointer keys keep a value no set names however many of
    /// their spare ones sets have been narrowed onto.
    #[test]
    fn a_key_keeps_a_value_no_set_names() {
        let tags = Set::In(OTHER_TAGS.iter().map(|tag| text(tag)).collect());
        let cells_of = cells(&Domain::Text, &[&tags], false);
        assert_eq!(cells_of.last(), Some(&Cell::Text("Z0".to_string())));
        for reads in [Reads::Pointer, Reads::Typed, Reads::Metadata] {
            let domain = Domain::Either {
                min: 0,
                max: 9,
                reads,
            };
            let named: Vec<Val> = domain.spare().iter().map(|spare| text(spare)).collect();
            let sets: Vec<Set> = named.into_iter().map(Set::Is).collect();
            let refs: Vec<&Set> = sets.iter().collect();
            assert_eq!(
                cells(&domain, &refs, false).last(),
                Some(&Cell::Spare(vec!["x0".to_string()])),
                "{reads:?}"
            );
        }
    }

    #[test]
    fn a_pointer_compares_exactly_and_metadata_by_value() {
        assert!(POINTER.names(&text("5")) && POINTER.names(&int(EXACT)));
        assert!(!METADATA.names(&text("5")) && !METADATA.names(&text("18446744073709551615")));
        for other in ["05", "-0", "abc", "18446744073709551616"] {
            assert!(METADATA.names(&text(other)), "{other}");
        }
        let five = Set::Is(int(5));
        let text_five = Set::Is(text("5"));
        let both = Set::In(vec![int(5), text("5")]);
        assert!(!overlap(&POINTER, true, &five, &text_five));
        assert!(subset(&POINTER, true, &five, &both) && subset(&POINTER, true, &text_five, &both));
        assert!(!subset(&POINTER, true, &both, &five));
        assert!(Set::Ne(int(5)).holds(&text("5")));
        let spare: Vec<String> = POINTER_TEXT
            .iter()
            .filter(|spare| **spare != "5")
            .map(|spare| spare.to_string())
            .collect();
        assert_eq!(
            cells(&POINTER, &[&five, &text_five], true),
            vec![
                Cell::Ints {
                    first: i64::MIN as i128,
                    last: 4
                },
                Cell::Ints { first: 5, last: 5 },
                Cell::Ints {
                    first: 6,
                    last: u64::MAX as i128
                },
                Cell::Text("5".into()),
                Cell::Spare(spare),
                Cell::Absent,
            ]
        );
    }

    /// A pointer's sets name an integer past ±(2^53 − 1) only as a range's
    /// bound, which the IR writes as a string that's text in a value
    /// (§3.2); metadata's name it as a value too.
    #[test]
    fn a_pointer_names_a_wide_integer_only_as_a_bound() {
        use proptest::strategy::ValueTree;
        use proptest::test_runner::TestRunner;

        assert!(!POINTER.names(&int(EXACT + 1)) && !POINTER.names(&int(-EXACT - 1)));
        assert!(METADATA.names(&int(EXACT + 1)));
        let wide = Set::Range {
            min: Some(EXACT + 1),
            max: None,
        };
        let mut runner = TestRunner::deterministic();
        let mut pointer = BTreeSet::new();
        let mut metadata = BTreeSet::new();
        for how in 0..6 {
            for _ in 0..8 {
                let pick = any::<Index>().new_tree(&mut runner).unwrap().current();
                let form = |set: &Set| match set {
                    Set::Is(_) => "is",
                    Set::In(_) => "in",
                    Set::Ne(_) => "ne",
                    Set::Range { .. } => "range",
                };
                if let Some(narrow) = narrower(&POINTER, &wide, pick, how) {
                    assert!(POINTER.names_all(&narrow), "{narrow:?}");
                    pointer.insert(form(&narrow));
                }
                if let Some(narrow) = narrower(&METADATA, &wide, pick, how) {
                    metadata.insert(form(&narrow));
                }
            }
        }
        assert_eq!(pointer, BTreeSet::from(["range"]));
        assert!(
            metadata.contains("is") && metadata.contains("in"),
            "{metadata:?}"
        );
    }

    /// Where a pointer's sets name wide integers (IR 2.7), one is written
    /// typed, at a pointer only and never as a range's bound; it's the
    /// number, apart from the text of its digits, and both may be in one
    /// `in`.
    #[test]
    fn a_typed_pointer_names_a_wide_integer_as_itself() {
        use proptest::strategy::ValueTree;
        use proptest::test_runner::TestRunner;

        const TYPED: Domain = Domain::Either {
            min: i64::MIN as i128,
            max: u64::MAX as i128,
            reads: Reads::Typed,
        };
        let wide = EXACT + 1;
        let digits = wide.to_string();
        for n in [wide, -wide, i128::from(i64::MIN), i128::from(u64::MAX)] {
            assert!(TYPED.names(&int(n)), "{n}");
        }
        assert!(TYPED.names(&text(&digits)));

        let typed = json!({ "integer": digits });
        assert_eq!(Set::Is(int(wide)).json(Key::Kind), typed);
        assert_eq!(Set::Is(int(EXACT)).json(Key::Kind), json!(EXACT as i64));
        assert_eq!(Set::Is(int(wide)).json(Key::Lane), json!(digits));
        assert_eq!(Set::Is(int(wide)).json(Key::Id), json!(digits));
        assert_eq!(
            Set::In(vec![int(5), int(wide), text(&digits)]).json(Key::Sub),
            json!({ "kind": "in", "values": [5, typed, digits] })
        );
        assert_eq!(
            Set::Ne(int(-wide)).json(Key::Slot),
            json!({ "kind": "ne", "value": { "integer": format!("-{digits}") } })
        );
        let bounds = Set::Range {
            min: Some(wide),
            max: Some(wide + 1),
        };
        assert_eq!(
            bounds.json(Key::Kind),
            json!({ "kind": "range", "min": digits, "max": (wide + 1).to_string() })
        );

        let number = Set::Is(int(wide));
        let string = Set::Is(text(&digits));
        let both = Set::In(vec![int(wide), text(&digits)]);
        assert!(!overlap(&TYPED, true, &number, &string));
        assert!(subset(&TYPED, true, &number, &both) && subset(&TYPED, true, &string, &both));
        assert!(!subset(&TYPED, true, &both, &number));
        assert!(Set::Ne(int(wide)).holds(&text(&digits)));
        let one = Set::Range {
            min: Some(wide),
            max: Some(wide),
        };
        assert!(subset(&TYPED, true, &number, &one) && subset(&TYPED, true, &one, &number));
        // The number's digits as text are a cell of their own where no
        // set names that text, and that text's cell where one does.
        let held = cells(&TYPED, &[&number], true);
        assert!(held.contains(&Cell::Ints {
            first: wide,
            last: wide
        }));
        assert!(held.contains(&Cell::Spare(vec![digits.clone()])));
        let named = cells(&TYPED, &[&both], true);
        assert!(named.contains(&Cell::Text(digits.clone())));
        assert!(!named.contains(&Cell::Spare(vec![digits.clone()])));
        assert!(!cells(&POINTER, &[&number], true).contains(&Cell::Spare(vec![digits.clone()])));
        // One of the spare texts, where a set names its integer, is in
        // the digits' cell alone.
        let listed = Set::Is(int(wide + 1));
        let spares: Vec<Vec<String>> = cells(&TYPED, &[&listed], true)
            .into_iter()
            .filter_map(|cell| match cell {
                Cell::Spare(texts) => Some(texts),
                _ => None,
            })
            .collect();
        assert_eq!(spares[0], [(wide + 1).to_string()]);
        assert_eq!(spares.len(), 2);
        assert!(!spares[1].contains(&(wide + 1).to_string()));

        // A wide range narrows onto one value or two, which a 2.6
        // pointer's sets can't name.
        let past = Set::Range {
            min: Some(wide),
            max: None,
        };
        let mut runner = TestRunner::deterministic();
        let mut forms = BTreeSet::new();
        for how in 0..6 {
            for _ in 0..8 {
                let pick = any::<Index>().new_tree(&mut runner).unwrap().current();
                match narrower(&TYPED, &past, pick, how) {
                    Some(Set::Is(_)) => forms.insert("is"),
                    Some(Set::In(_)) => forms.insert("in"),
                    Some(Set::Range { .. }) => forms.insert("range"),
                    Some(Set::Ne(_)) | None => false,
                };
            }
        }
        assert!(forms.contains("is") && forms.contains("in"), "{forms:?}");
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
}
