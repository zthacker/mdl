//! What restriction criteria require of a field: a set of the raw values
//! it can hold, as an identify key matches them (`spec/xtce.md` §5).
//!
//! Each comparison is a set of values; an AND intersects them and an OR
//! unites them. The result is written in the form of identify key that
//! holds it: one value, values the criteria list, every value but one, or
//! one range (`decoding.md` §4).

use std::collections::BTreeSet;

use crate::types::Wanted;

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

/// Some of a field's values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Values {
    domain: Domain,
    /// The values, as ranges in order, apart and not touching.
    ranges: Vec<(i128, i128)>,
    /// The values `==` comparisons name: a set of only these is written
    /// as a list.
    named: BTreeSet<i128>,
}

/// How an identify key matches a set of values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Matched {
    Is(i128),
    In(Vec<i128>),
    Ne(i128),
    /// The bounds within the field's values; one at the field's lowest or
    /// highest value is left out.
    Range {
        min: Option<i128>,
        max: Option<i128>,
    },
}

impl Values {
    /// The values a comparison holds for: `op` (`eq`, `ne`, `lt`, `le`,
    /// `gt` or `ge`) with `wanted`. A label on several raw values is any
    /// of them, and a boolean wider than a bit is true for any value but
    /// 0, as conditions read them.
    pub(super) fn compared(domain: Domain, op: &str, wanted: &Wanted) -> Values {
        match wanted {
            Wanted::One(value) => {
                let value = *value;
                // A value past the ends of an i128 is past every field's.
                match op {
                    "eq" => Values::named(domain, &[value]),
                    "ne" => Values::points(domain, &[value]).not(),
                    "lt" => Values::between(domain, i128::MIN, value.saturating_sub(1)),
                    "le" => Values::between(domain, i128::MIN, value),
                    "gt" => Values::between(domain, value.saturating_add(1), i128::MAX),
                    // `ge`, the last of the operators a comparison reads.
                    _ => Values::between(domain, value, i128::MAX),
                }
            }
            Wanted::Any(values) => match op {
                "eq" => Values::named(domain, values),
                _ => Values::points(domain, values).not(),
            },
            Wanted::NonZero => match op {
                "eq" => Values::points(domain, &[0]).not(),
                _ => Values::points(domain, &[0]),
            },
        }
    }

    /// These values of the field, `low` to `high`.
    fn between(domain: Domain, low: i128, high: i128) -> Values {
        let (low, high) = (low.max(domain.low), high.min(domain.high));
        Values {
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
    fn points(domain: Domain, values: &[i128]) -> Values {
        let mut set = Values {
            domain,
            ranges: Vec::new(),
            named: BTreeSet::new(),
        };
        for value in values {
            set.or(&Values::between(domain, *value, *value));
        }
        set
    }

    /// Those of these values the field holds, named by `==`.
    fn named(domain: Domain, values: &[i128]) -> Values {
        let mut set = Values::points(domain, values);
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

    pub(super) fn domain(&self) -> Domain {
        self.domain
    }

    pub(super) fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// Whether it holds every value of the field.
    pub(super) fn is_all(&self) -> bool {
        self.ranges == [(self.domain.low, self.domain.high)]
    }

    /// The field's other values.
    fn not(&self) -> Values {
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
        Values {
            domain: self.domain,
            ranges,
            named: BTreeSet::new(),
        }
    }

    /// Keeps only the values `other` holds too.
    pub(super) fn and(&mut self, other: &Values) {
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
    pub(super) fn or(&mut self, other: &Values) {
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
            return Some(Matched::Is(*a));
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
                    .collect(),
            ));
        }
        if let [(a, b)] = self.not().ranges.as_slice()
            && a == b
        {
            return Some(Matched::Ne(*a));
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

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const NIBBLE: Domain = Domain { low: 0, high: 15 };

    fn set_of(values: &BTreeSet<i128>) -> Values {
        let values: Vec<i128> = values.iter().copied().collect();
        Values::points(NIBBLE, &values)
    }

    fn members(set: &Values) -> BTreeSet<i128> {
        (NIBBLE.low..=NIBBLE.high)
            .filter(|v| set.holds(*v))
            .collect()
    }

    /// The values a key matching `matched` takes.
    fn matches(matched: &Matched) -> BTreeSet<i128> {
        let all = NIBBLE.low..=NIBBLE.high;
        match matched {
            Matched::Is(value) => BTreeSet::from([*value]),
            Matched::In(values) => values.iter().copied().collect(),
            Matched::Ne(value) => all.filter(|v| v != value).collect(),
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
        let one = |op: &str, value: i128| Values::compared(byte, op, &Wanted::One(value));
        assert_eq!(one("eq", 5).matched(), Some(Matched::Is(5)));
        assert_eq!(one("ne", 5).matched(), Some(Matched::Ne(5)));
        let range = |min, max| Some(Matched::Range { min, max });
        assert_eq!(one("lt", 10).matched(), range(None, Some(9)));
        assert_eq!(one("le", 10).matched(), range(None, Some(10)));
        assert_eq!(one("gt", 10).matched(), range(Some(11), None));
        assert_eq!(one("ge", 10).matched(), range(Some(10), None));
        // Every value but the lowest is every value but one.
        assert_eq!(one("ge", 1).matched(), Some(Matched::Ne(0)));
        assert!(one("ge", 0).is_all());
        assert!(one("eq", 256).is_empty());
        assert!(one("lt", 0).is_empty());
        // Values past the ends of an i128 are past every field's.
        assert!(one("gt", i128::MAX).is_empty());
        assert!(one("lt", i128::MIN).is_empty());
        assert!(one("le", i128::MAX).is_all());
        let labels = Wanted::Any(vec![2, 7]);
        assert_eq!(
            Values::compared(byte, "eq", &labels).matched(),
            Some(Matched::In(vec![2, 7]))
        );
        assert_eq!(Values::compared(byte, "ne", &labels).matched(), None);
        assert_eq!(
            Values::compared(byte, "eq", &Wanted::NonZero).matched(),
            Some(Matched::Ne(0))
        );
        assert_eq!(
            Values::compared(byte, "ne", &Wanted::NonZero).matched(),
            Some(Matched::Is(0))
        );
    }

    #[test]
    fn values_named_by_equality_are_a_list_and_bounds_a_range() {
        let byte = Domain { low: 0, high: 255 };
        let one = |op: &str, value: i128| Values::compared(byte, op, &Wanted::One(value));
        let mut listed = one("eq", 1);
        listed.or(&one("eq", 2));
        assert_eq!(listed.matched(), Some(Matched::In(vec![1, 2])));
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
        assert_eq!(narrowed.matched(), Some(Matched::In(vec![1, 2])));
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
        let one = |op: &str, value: i128| Values::compared(byte, op, &Wanted::One(value));
        assert_eq!(one("eq", 3).describe(), "3");
        assert_eq!(one("ne", 3).describe(), "any value but 3");
        assert_eq!(one("ge", 10).describe(), "10 to 255");
        let mut three = one("eq", 1);
        three.or(&one("eq", 4));
        three.or(&one("eq", 9));
        assert_eq!(three.describe(), "1, 4 or 9");
        // Two values, one of them excluded, read as the values.
        let bit = Domain { low: 0, high: 1 };
        assert_eq!(Values::compared(bit, "ne", &Wanted::One(0)).describe(), "1");
        assert_eq!(Values::between(byte, 1, 0).describe(), "no value");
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
    }
}
