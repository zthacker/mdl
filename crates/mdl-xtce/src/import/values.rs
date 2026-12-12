//! What restriction criteria require of a field: a set of the raw values
//! it can hold, as an identify key matches them (`spec/xtce.md` §5).
//!
//! Each comparison is a set of values; an AND intersects them and an OR
//! unites them. The result is written in the form of identify key that
//! holds it: one value, values the criteria list, every value but one, or
//! one range (`decoding.md` §4). A bytes field's values have no order, so
//! criteria name them one at a time and no range holds them.

use std::collections::BTreeSet;

use crate::types::{Wanted, hex};

/// The values a field holds: those of its type at its size, as MDL reads
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Domain {
    pub(super) low: i128,
    pub(super) high: i128,
}

impl Domain {
    /// A `uint`, `bool` or `int` field's, `size_bits` wide; an `int` in
    /// sign-magnitude or ones' complement (`signed`) has as many negative
    /// values as positive. `None` for any other field.
    pub(super) fn of(ty: &str, size_bits: u32, signed: Option<&str>) -> Option<Domain> {
        if !(1..=64).contains(&size_bits) {
            return None;
        }
        let half = 1_i128 << (size_bits - 1);
        let (low, high) = match (ty, signed) {
            ("uint" | "bool", None) => (0, (1_i128 << size_bits) - 1),
            ("int", None) => (-half, half - 1),
            ("int", Some("sign_magnitude" | "ones_complement")) => (-(half - 1), half - 1),
            _ => return None,
        };
        Some(Domain { low, high })
    }
}

/// Some of an integer field's values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Integers {
    domain: Domain,
    /// The values, as ranges in order, apart and not touching.
    ranges: Vec<(i128, i128)>,
    /// The values `==` comparisons name: a set of only these is written
    /// as a list.
    named: BTreeSet<i128>,
}

/// A value an identify key names: an integer, or a bytes field's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum KeyValue {
    Integer(i128),
    Bytes(Vec<u8>),
}

/// How an identify key matches a set of values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Matched {
    Is(KeyValue),
    In(Vec<KeyValue>),
    Ne(KeyValue),
    /// The bounds within an integer field's values; one at the field's
    /// lowest or highest value is left out.
    Range {
        min: Option<i128>,
        max: Option<i128>,
    },
}

/// Some of a field's values: an integer field's, or a bytes field's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Values {
    Integers(Integers),
    Bytes(Bytes),
}

impl Values {
    pub(super) fn is_empty(&self) -> bool {
        match self {
            Values::Integers(set) => set.is_empty(),
            Values::Bytes(set) => set.is_empty(),
        }
    }

    /// Whether it holds every value of the field.
    pub(super) fn is_all(&self) -> bool {
        match self {
            Values::Integers(set) => set.is_all(),
            Values::Bytes(set) => set.is_all(),
        }
    }

    /// Keeps only the values `other` holds too. A field's values are all
    /// of one kind; values of another kind would be another field's of
    /// the same name, and a packet with two entries of one name is
    /// refused, so they change nothing.
    pub(super) fn and(&mut self, other: &Values) {
        match (self, other) {
            (Values::Integers(set), Values::Integers(other)) => set.and(other),
            (Values::Bytes(set), Values::Bytes(other)) => set.and(other),
            _ => {}
        }
    }

    /// Adds the values `other` holds, of the same kind, as [`Values::and`]
    /// says.
    pub(super) fn or(&mut self, other: &Values) {
        match (self, other) {
            (Values::Integers(set), Values::Integers(other)) => set.or(other),
            (Values::Bytes(set), Values::Bytes(other)) => set.or(other),
            _ => {}
        }
    }

    /// How an identify key matches exactly these values, if one can.
    pub(super) fn matched(&self) -> Option<Matched> {
        match self {
            Values::Integers(set) => set.matched(),
            Values::Bytes(set) => set.matched(),
        }
    }

    /// The values, for a message.
    pub(super) fn describe(&self) -> String {
        match self {
            Values::Integers(set) => set.describe(),
            Values::Bytes(set) => set.describe(),
        }
    }

    /// Every value of the field, for a message: `0 to 255`, or `any value
    /// of 4 bytes`.
    pub(super) fn every(&self) -> String {
        match self {
            Values::Integers(set) => format!("{} to {}", set.domain.low, set.domain.high),
            Values::Bytes(set) => {
                let unit = if set.length == 1 { "byte" } else { "bytes" };
                format!("any value of {} {unit}", set.length)
            }
        }
    }
}

impl Integers {
    /// The values a comparison holds for: `op` (`eq`, `ne`, `lt`, `le`,
    /// `gt` or `ge`) with `wanted`. A label on several raw values is any
    /// of them, and a boolean wider than a bit is true for any value but
    /// 0, as conditions read them.
    pub(super) fn compared(domain: Domain, op: &str, wanted: &Wanted) -> Integers {
        match wanted {
            Wanted::One(value) => {
                let value = *value;
                // A value past the ends of an i128 is past every field's.
                match op {
                    "eq" => Integers::named(domain, &[value]),
                    "ne" => Integers::points(domain, &[value]).not(),
                    "lt" => Integers::between(domain, i128::MIN, value.saturating_sub(1)),
                    "le" => Integers::between(domain, i128::MIN, value),
                    "gt" => Integers::between(domain, value.saturating_add(1), i128::MAX),
                    // `ge`, the last of the operators a comparison reads.
                    _ => Integers::between(domain, value, i128::MAX),
                }
            }
            Wanted::Any(values) => match op {
                "eq" => Integers::named(domain, values),
                _ => Integers::points(domain, values).not(),
            },
            Wanted::NonZero => match op {
                "eq" => Integers::points(domain, &[0]).not(),
                _ => Integers::points(domain, &[0]),
            },
        }
    }

    /// These values of the field, `low` to `high`.
    fn between(domain: Domain, low: i128, high: i128) -> Integers {
        let (low, high) = (low.max(domain.low), high.min(domain.high));
        Integers {
            domain,
            ranges: if low <= high {
                vec![(low, high)]
            } else {
                Vec::new()
            },
            named: BTreeSet::new(),
        }
    }

    /// Those of these values the field holds.
    fn points(domain: Domain, values: &[i128]) -> Integers {
        let mut set = Integers {
            domain,
            ranges: Vec::new(),
            named: BTreeSet::new(),
        };
        for value in values {
            set.or(&Integers::between(domain, *value, *value));
        }
        set
    }

    /// Those of these values the field holds, named by `==`.
    fn named(domain: Domain, values: &[i128]) -> Integers {
        let mut set = Integers::points(domain, values);
        set.named = set.contained(values);
        set
    }

    /// Those of `values` in the set.
    fn contained(&self, values: &[i128]) -> BTreeSet<i128> {
        values
            .iter()
            .copied()
            .filter(|value| self.ranges.iter().any(|(a, b)| a <= value && value <= b))
            .collect()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// Whether it holds every value of the field.
    pub(super) fn is_all(&self) -> bool {
        self.ranges == [(self.domain.low, self.domain.high)]
    }

    /// The field's other values.
    fn not(&self) -> Integers {
        let mut ranges = Vec::new();
        let mut next = Some(self.domain.low);
        for (a, b) in &self.ranges {
            if let Some(from) = next
                && from < *a
            {
                ranges.push((from, a - 1));
            }
            next = (*b < self.domain.high).then(|| b + 1);
        }
        if let Some(from) = next {
            ranges.push((from, self.domain.high));
        }
        Integers {
            domain: self.domain,
            ranges,
            named: BTreeSet::new(),
        }
    }

    /// Keeps only the values `other` holds too.
    pub(super) fn and(&mut self, other: &Integers) {
        let mut ranges = Vec::new();
        let (mut i, mut j) = (0, 0);
        while let (Some((a, b)), Some((c, d))) = (self.ranges.get(i), other.ranges.get(j)) {
            let (low, high) = (*a.max(c), *b.min(d));
            if low <= high {
                ranges.push((low, high));
            }
            // The range that ends first meets nothing after it.
            if b < d {
                i += 1;
            } else {
                j += 1;
            }
        }
        self.ranges = ranges;
        self.named.extend(other.named.iter().copied());
    }

    /// Adds the values `other` holds.
    pub(super) fn or(&mut self, other: &Integers) {
        let mut all: Vec<(i128, i128)> = self.ranges.iter().chain(&other.ranges).copied().collect();
        all.sort_unstable();
        let mut ranges: Vec<(i128, i128)> = Vec::new();
        for (a, b) in all {
            match ranges.last_mut() {
                // Overlapping or touching: one range.
                Some((_, end)) if a <= end.saturating_add(1) => *end = (*end).max(b),
                _ => ranges.push((a, b)),
            }
        }
        self.ranges = ranges;
        self.named.extend(other.named.iter().copied());
    }

    /// How an identify key matches exactly these values, in the first
    /// form that does: one value, values `==` comparisons named, every
    /// value but one, or one range. `None` for none of them, and for no
    /// value or every value, which no key matches.
    pub(super) fn matched(&self) -> Option<Matched> {
        if self.is_empty() || self.is_all() {
            return None;
        }
        if let [(a, b)] = self.ranges.as_slice()
            && a == b
        {
            return Some(Matched::Is(KeyValue::Integer(*a)));
        }
        let all_named = self.ranges.iter().all(|(a, b)| {
            let count = self.named.range(*a..=*b).count();
            i128::try_from(count).is_ok_and(|count| count == b - a + 1)
        });
        if all_named {
            return Some(Matched::In(
                self.named
                    .iter()
                    .copied()
                    .filter(|v| self.holds(*v))
                    .map(KeyValue::Integer)
                    .collect(),
            ));
        }
        if let [(a, b)] = self.not().ranges.as_slice()
            && a == b
        {
            return Some(Matched::Ne(KeyValue::Integer(*a)));
        }
        if let [(a, b)] = self.ranges.as_slice() {
            return Some(Matched::Range {
                min: (*a > self.domain.low).then_some(*a),
                max: (*b < self.domain.high).then_some(*b),
            });
        }
        None
    }

    fn holds(&self, value: i128) -> bool {
        self.ranges.iter().any(|(a, b)| *a <= value && value <= *b)
    }

    /// The values, for a message: `any value but 3`, or each value and
    /// range in order, as `1, 4 to 6 or 9`.
    pub(super) fn describe(&self) -> String {
        let others = self.not();
        if let [(a, b)] = others.ranges.as_slice()
            && a == b
            && self.ranges.iter().any(|(c, d)| c < d)
        {
            return format!("any value but {a}");
        }
        let pieces: Vec<String> = self
            .ranges
            .iter()
            .map(|(a, b)| {
                if a == b {
                    a.to_string()
                } else {
                    format!("{a} to {b}")
                }
            })
            .collect();
        match pieces.as_slice() {
            [] => "no value".to_string(),
            [one] => one.clone(),
            [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
        }
    }
}

/// Some of a bytes field's values: those listed, or every value but
/// those. Bytes have no order, so criteria name them one at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Bytes {
    /// How many bytes the field holds.
    length: u32,
    /// Whether these are every value but those listed.
    others: bool,
    /// Values of exactly `length` bytes.
    listed: BTreeSet<Vec<u8>>,
}

impl Bytes {
    /// The values a comparison holds for, of a field of `length` bytes:
    /// `op` (`eq` or `ne`) with `value`. A value of another length is none
    /// of the field's, so `==` holds for no value and `!=` for every one.
    pub(super) fn compared(length: u32, op: &str, value: &[u8]) -> Bytes {
        let fits = usize::try_from(length).is_ok_and(|length| length == value.len());
        let mut set = Bytes {
            length,
            others: op == "ne",
            listed: BTreeSet::new(),
        };
        if fits {
            set.listed.insert(value.to_vec());
        }
        set.settle();
        set
    }

    pub(super) fn is_empty(&self) -> bool {
        !self.others && self.listed.is_empty()
    }

    fn is_all(&self) -> bool {
        self.others && self.listed.is_empty()
    }

    fn and(&mut self, other: &Bytes) {
        self.listed = match (self.others, other.others) {
            (false, false) => self.listed.intersection(&other.listed).cloned().collect(),
            (false, true) => self.listed.difference(&other.listed).cloned().collect(),
            (true, false) => other.listed.difference(&self.listed).cloned().collect(),
            (true, true) => self.listed.union(&other.listed).cloned().collect(),
        };
        self.others = self.others && other.others;
        self.settle();
    }

    fn or(&mut self, other: &Bytes) {
        self.listed = match (self.others, other.others) {
            (false, false) => self.listed.union(&other.listed).cloned().collect(),
            (false, true) => other.listed.difference(&self.listed).cloned().collect(),
            (true, false) => self.listed.difference(&other.listed).cloned().collect(),
            (true, true) => self.listed.intersection(&other.listed).cloned().collect(),
        };
        self.others = self.others || other.others;
        self.settle();
    }

    /// Writes the set the one way that says what it holds, where the
    /// field's values can all be listed: listing every value is every
    /// value, and every value but all of them, or all but one, is no
    /// value, or that one.
    fn settle(&mut self) {
        let Some(size) = self
            .length
            .checked_mul(8)
            .and_then(|bits| 1_u128.checked_shl(bits))
        else {
            return;
        };
        let count = self.listed.len() as u128;
        if !self.others && count == size {
            self.others = true;
            self.listed.clear();
        } else if self.others && count + 1 >= size {
            // At most 15 bytes here, as 16 have 2^128 values.
            let skip = 16 - self.length as usize;
            let missing = (0..size)
                .map(|value| value.to_be_bytes()[skip..].to_vec())
                .find(|value| !self.listed.contains(value));
            self.others = false;
            self.listed = missing.into_iter().collect();
        }
    }

    /// How a bytes key matches exactly these values: one value, those
    /// `==` comparisons named, or every value but one. `None` for another
    /// set, and for no value or every value, which no key matches.
    fn matched(&self) -> Option<Matched> {
        let mut listed = self.listed.iter().cloned().map(KeyValue::Bytes);
        match (self.others, self.listed.len()) {
            (_, 0) | (true, 2..) => None,
            (false, 1) => listed.next().map(Matched::Is),
            (false, _) => Some(Matched::In(listed.collect())),
            (true, _) => listed.next().map(Matched::Ne),
        }
    }

    /// The values, for a message: each in lowercase hex, as `0a0b or
    /// 0c0d`, or every value but those, as `any value but 0a0b and 0c0d`.
    fn describe(&self) -> String {
        let hex: Vec<String> = self.listed.iter().map(|value| hex(value)).collect();
        let joined = |last_word: &str| match hex.as_slice() {
            [] => String::new(),
            [one] => one.clone(),
            [rest @ .., last] => format!("{} {last_word} {last}", rest.join(", ")),
        };
        match (self.others, hex.is_empty()) {
            (false, true) => "no value".to_string(),
            (false, false) => joined("or"),
            (true, true) => "any value".to_string(),
            (true, false) => format!("any value but {}", joined("and")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const NIBBLE: Domain = Domain { low: 0, high: 15 };

    fn set_of(values: &BTreeSet<i128>) -> Integers {
        let values: Vec<i128> = values.iter().copied().collect();
        Integers::points(NIBBLE, &values)
    }

    fn members(set: &Integers) -> BTreeSet<i128> {
        (NIBBLE.low..=NIBBLE.high)
            .filter(|v| set.holds(*v))
            .collect()
    }

    fn integers(values: &[i128]) -> Vec<KeyValue> {
        values.iter().copied().map(KeyValue::Integer).collect()
    }

    fn integer(value: &KeyValue) -> i128 {
        match value {
            KeyValue::Integer(value) => *value,
            KeyValue::Bytes(_) => panic!("an integer field's key names integers"),
        }
    }

    /// The values a key matching `matched` takes.
    fn matches(matched: &Matched) -> BTreeSet<i128> {
        let all = NIBBLE.low..=NIBBLE.high;
        match matched {
            Matched::Is(value) => BTreeSet::from([integer(value)]),
            Matched::In(values) => values.iter().map(integer).collect(),
            Matched::Ne(value) => all.filter(|v| *v != integer(value)).collect(),
            Matched::Range { min, max } => all
                .filter(|v| min.is_none_or(|min| min <= *v) && max.is_none_or(|max| *v <= max))
                .collect(),
        }
    }

    #[test]
    fn a_field_holds_its_types_values() {
        assert_eq!(
            Domain::of("uint", 8, None),
            Some(Domain { low: 0, high: 255 })
        );
        assert_eq!(
            Domain::of("bool", 1, None),
            Some(Domain { low: 0, high: 1 })
        );
        assert_eq!(
            Domain::of("int", 8, None),
            Some(Domain {
                low: -128,
                high: 127
            })
        );
        for signed in ["sign_magnitude", "ones_complement"] {
            assert_eq!(
                Domain::of("int", 8, Some(signed)),
                Some(Domain {
                    low: -127,
                    high: 127
                })
            );
        }
        assert_eq!(
            Domain::of("uint", 64, None),
            Some(Domain {
                low: 0,
                high: i128::from(u64::MAX)
            })
        );
        assert_eq!(
            Domain::of("int", 64, None),
            Some(Domain {
                low: i128::from(i64::MIN),
                high: i128::from(i64::MAX)
            })
        );
        assert_eq!(Domain::of("float", 32, None), None);
        assert_eq!(Domain::of("uint", 0, None), None);
        assert_eq!(Domain::of("uint", 65, None), None);
    }

    #[test]
    fn comparisons_hold_for_the_values_they_say() {
        let byte = Domain { low: 0, high: 255 };
        let one = |op: &str, value: i128| Integers::compared(byte, op, &Wanted::One(value));
        assert_eq!(
            one("eq", 5).matched(),
            Some(Matched::Is(KeyValue::Integer(5)))
        );
        assert_eq!(
            one("ne", 5).matched(),
            Some(Matched::Ne(KeyValue::Integer(5)))
        );
        let range = |min, max| Some(Matched::Range { min, max });
        assert_eq!(one("lt", 10).matched(), range(None, Some(9)));
        assert_eq!(one("le", 10).matched(), range(None, Some(10)));
        assert_eq!(one("gt", 10).matched(), range(Some(11), None));
        assert_eq!(one("ge", 10).matched(), range(Some(10), None));
        // Every value but the lowest is every value but one.
        assert_eq!(
            one("ge", 1).matched(),
            Some(Matched::Ne(KeyValue::Integer(0)))
        );
        assert!(one("ge", 0).is_all());
        assert!(one("eq", 256).is_empty());
        assert!(one("lt", 0).is_empty());
        // Values past the ends of an i128 are past every field's.
        assert!(one("gt", i128::MAX).is_empty());
        assert!(one("lt", i128::MIN).is_empty());
        assert!(one("le", i128::MAX).is_all());
        let labels = Wanted::Any(vec![2, 7]);
        assert_eq!(
            Integers::compared(byte, "eq", &labels).matched(),
            Some(Matched::In(integers(&[2, 7])))
        );
        assert_eq!(Integers::compared(byte, "ne", &labels).matched(), None);
        assert_eq!(
            Integers::compared(byte, "eq", &Wanted::NonZero).matched(),
            Some(Matched::Ne(KeyValue::Integer(0)))
        );
        assert_eq!(
            Integers::compared(byte, "ne", &Wanted::NonZero).matched(),
            Some(Matched::Is(KeyValue::Integer(0)))
        );
    }

    #[test]
    fn values_named_by_equality_are_a_list_and_bounds_a_range() {
        let byte = Domain { low: 0, high: 255 };
        let one = |op: &str, value: i128| Integers::compared(byte, op, &Wanted::One(value));
        let mut listed = one("eq", 1);
        listed.or(&one("eq", 2));
        assert_eq!(listed.matched(), Some(Matched::In(integers(&[1, 2]))));
        let mut bounded = one("ge", 1);
        bounded.and(&one("le", 2));
        assert_eq!(
            bounded.matched(),
            Some(Matched::Range {
                min: Some(1),
                max: Some(2)
            })
        );
        // A list narrowed by bounds keeps the named values left.
        let mut narrowed = listed.clone();
        narrowed.or(&one("eq", 9));
        narrowed.and(&one("lt", 5));
        assert_eq!(narrowed.matched(), Some(Matched::In(integers(&[1, 2]))));
        // A range and a value apart from it are neither.
        let mut apart = bounded;
        apart.or(&one("eq", 7));
        assert_eq!(apart.matched(), None);
        assert_eq!(apart.describe(), "1 to 2 or 7");
        let mut outside = one("lt", 10);
        outside.or(&one("gt", 20));
        assert_eq!(outside.matched(), None);
        assert_eq!(outside.describe(), "0 to 9 or 21 to 255");
    }

    #[test]
    fn values_read_as_a_message() {
        let byte = Domain { low: 0, high: 255 };
        let one = |op: &str, value: i128| Integers::compared(byte, op, &Wanted::One(value));
        assert_eq!(one("eq", 3).describe(), "3");
        assert_eq!(one("ne", 3).describe(), "any value but 3");
        assert_eq!(one("ge", 10).describe(), "10 to 255");
        let mut three = one("eq", 1);
        three.or(&one("eq", 4));
        three.or(&one("eq", 9));
        assert_eq!(three.describe(), "1, 4 or 9");
        // Two values, one of them excluded, read as the values.
        let bit = Domain { low: 0, high: 1 };
        assert_eq!(
            Integers::compared(bit, "ne", &Wanted::One(0)).describe(),
            "1"
        );
        assert_eq!(Integers::between(byte, 1, 0).describe(), "no value");
    }

    fn bytes(op: &str, value: &[u8]) -> Bytes {
        Bytes::compared(2, op, value)
    }

    fn is(value: &[u8]) -> Option<Matched> {
        Some(Matched::Is(KeyValue::Bytes(value.to_vec())))
    }

    #[test]
    fn bytes_comparisons_hold_for_the_values_they_name() {
        let (a, b, c) = (&[0x0a, 0x0b][..], &[0x0c, 0x0d][..], &[0x00, 0xff][..]);
        assert_eq!(bytes("eq", a).matched(), is(a));
        assert_eq!(
            bytes("ne", a).matched(),
            Some(Matched::Ne(KeyValue::Bytes(a.to_vec())))
        );
        // A value of another length is none of the field's.
        assert!(bytes("eq", &[0x0a]).is_empty());
        assert!(bytes("ne", &[0x0a, 0x0b, 0x0c]).is_all());

        let mut listed = bytes("eq", c);
        listed.or(&bytes("eq", a));
        listed.or(&bytes("eq", b));
        assert_eq!(
            listed.matched(),
            Some(Matched::In(vec![
                KeyValue::Bytes(c.to_vec()),
                KeyValue::Bytes(a.to_vec()),
                KeyValue::Bytes(b.to_vec()),
            ]))
        );
        assert_eq!(listed.describe(), "00ff, 0a0b or 0c0d");
        // Every value but two is no key's.
        let mut neither = bytes("ne", a);
        neither.and(&bytes("ne", b));
        assert_eq!(neither.matched(), None);
        assert_eq!(neither.describe(), "any value but 0a0b and 0c0d");

        let mut one = bytes("eq", a);
        one.and(&bytes("ne", b));
        assert_eq!(one.matched(), is(a));
        let mut none = bytes("eq", a);
        none.and(&bytes("ne", a));
        assert!(none.is_empty());
        assert_eq!(none.describe(), "no value");
        let mut every = bytes("eq", a);
        every.or(&bytes("ne", a));
        assert!(every.is_all());
        assert_eq!(every.describe(), "any value");
        let mut but_one = bytes("eq", a);
        but_one.or(&bytes("ne", b));
        assert_eq!(
            but_one.matched(),
            Some(Matched::Ne(KeyValue::Bytes(b.to_vec())))
        );
        assert_eq!(
            Values::Bytes(bytes("eq", a)).every(),
            "any value of 2 bytes"
        );
        assert_eq!(
            Values::Bytes(Bytes::compared(1, "eq", &[1])).every(),
            "any value of 1 byte"
        );
    }

    /// A byte's values can all be listed: every one but all but one is
    /// that one, and listing them all is every value.
    #[test]
    fn a_bytes_set_is_written_as_what_it_holds() {
        let ne_all_but = |kept: Option<u8>| {
            // Every value, as a value of another length is none.
            let mut set = Bytes::compared(1, "ne", &[0, 0]);
            for value in (0..=255_u8).filter(|v| Some(*v) != kept) {
                set.and(&Bytes::compared(1, "ne", &[value]));
            }
            set
        };
        assert_eq!(ne_all_but(Some(7)).matched(), is(&[7]));
        assert_eq!(ne_all_but(Some(0)).matched(), is(&[0]));
        assert!(ne_all_but(None).is_empty());
        let mut all = Bytes::compared(1, "eq", &[0]);
        for value in 1..=255_u8 {
            all.or(&Bytes::compared(1, "eq", &[value]));
        }
        assert!(all.is_all());
        // All but one, named by ==, stay a list.
        let mut most = Bytes::compared(1, "eq", &[1]);
        for value in 2..=255_u8 {
            most.or(&Bytes::compared(1, "eq", &[value]));
        }
        assert!(matches!(most.matched(), Some(Matched::In(values)) if values.len() == 255));
    }

    /// Whether a byte set holds the one-byte value `value`.
    fn byte_holds(set: &Bytes, value: u8) -> bool {
        set.others != set.listed.contains(&vec![value])
    }

    proptest! {
        #[test]
        fn set_operations_agree_with_sets(
            a in proptest::collection::btree_set(0_i128..16, 0..16),
            b in proptest::collection::btree_set(0_i128..16, 0..16),
        ) {
            let (x, y) = (set_of(&a), set_of(&b));
            let mut both = x.clone();
            both.and(&y);
            prop_assert_eq!(members(&both), a.intersection(&b).copied().collect::<BTreeSet<_>>());
            let mut either = x.clone();
            either.or(&y);
            prop_assert_eq!(members(&either), a.union(&b).copied().collect::<BTreeSet<_>>());
            let all: BTreeSet<i128> = (0..16).collect();
            prop_assert_eq!(members(&x.not()), all.difference(&a).copied().collect::<BTreeSet<_>>());
            // Ranges stay apart and in order.
            for set in [&both, &either] {
                for pair in set.ranges.windows(2) {
                    prop_assert!(pair[0].1 + 1 < pair[1].0);
                }
            }
        }

        #[test]
        fn a_key_matches_exactly_the_values(
            values in proptest::collection::btree_set(0_i128..16, 0..16),
            named in proptest::collection::btree_set(0_i128..16, 0..16),
        ) {
            let mut set = set_of(&values);
            set.named = named;
            match set.matched() {
                Some(matched) => prop_assert_eq!(matches(&matched), values),
                None => {
                    let ranges = set.ranges.len();
                    let others = set.not().ranges;
                    let every_but_one = matches!(others.as_slice(), [(a, b)] if a == b);
                    prop_assert!(values.is_empty() || set.is_all() || (ranges > 1 && !every_but_one));
                }
            }
        }

        #[test]
        fn bytes_set_operations_agree_with_sets(
            first in (any::<bool>(), byte_value()),
            rest in proptest::collection::vec((any::<bool>(), any::<bool>(), byte_value()), 0..8),
        ) {
            // A comparison of a byte field and the values it holds.
            let compared = |ne: bool, value: &[u8]| {
                let op = if ne { "ne" } else { "eq" };
                let held: BTreeSet<u8> = (0..=255_u8)
                    .filter(|v| (value == [*v]) != ne)
                    .collect();
                (Bytes::compared(1, op, value), held)
            };
            let (mut set, mut held) = compared(first.0, &first.1);
            for (and, ne, value) in rest {
                let (other, other_held) = compared(ne, &value);
                if and {
                    set.and(&other);
                    held = held.intersection(&other_held).copied().collect();
                } else {
                    set.or(&other);
                    held = held.union(&other_held).copied().collect();
                }
            }
            let members: BTreeSet<u8> = (0..=255_u8).filter(|v| byte_holds(&set, *v)).collect();
            prop_assert_eq!(&members, &held);
            let byte = |value: &KeyValue| match value {
                KeyValue::Bytes(bytes) => bytes.first().copied(),
                KeyValue::Integer(_) => None,
            };
            match set.matched() {
                Some(Matched::Is(value)) => prop_assert_eq!(
                    BTreeSet::from_iter(byte(&value)),
                    held
                ),
                Some(Matched::In(values)) => {
                    prop_assert!(values.len() >= 2);
                    prop_assert_eq!(values.iter().filter_map(byte).collect::<BTreeSet<u8>>(), held);
                }
                Some(Matched::Ne(value)) => {
                    let all_but: BTreeSet<u8> =
                        (0..=255_u8).filter(|v| Some(*v) != byte(&value)).collect();
                    prop_assert_eq!(all_but, held);
                }
                Some(Matched::Range { .. }) => prop_assert!(false, "a bytes key has no range"),
                // Every value but two or more is no key's; any listed set is one.
                None => prop_assert!(
                    held.is_empty() || held.len() == 256 || (set.others && held.len() <= 254)
                ),
            }
        }
    }

    /// A value for a byte field: one of a few bytes, so comparisons meet,
    /// or now and then two bytes, which no value of the field is.
    fn byte_value() -> impl Strategy<Value = Vec<u8>> {
        prop_oneof![
            6 => (0_u8..6).prop_map(|byte| vec![byte]),
            1 => Just(vec![0, 0]),
        ]
    }
}
