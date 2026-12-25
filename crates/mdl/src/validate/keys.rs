//! The values an identify key matches (`decoding.md` §4), as validation
//! resolves them and a decoder looks them up: one value, or a set of them
//! (IR 2.6). Validation compares two packets' sets to tell whether one
//! message can match both, and which of them is the more specific.

use std::collections::BTreeSet;

use super::set::{KeyId, KeyValue, constant};
use crate::ir::{IdentifySet, Scalar};

/// The values a key matches, as the key compares them (`decoding.md`
/// §3.2): validation has already read each constant by value or exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeySet {
    One(KeyValue),
    /// Any value but this one.
    AllBut(KeyValue),
    /// Any of these, two or more.
    Any(BTreeSet<KeyValue>),
    /// An integer from `min` to `max`, both included; `None` for as far as
    /// the key's values go.
    Range {
        min: Option<i128>,
        max: Option<i128>,
    },
}

impl KeySet {
    /// The set a valid definition gives, each constant read as the key
    /// reads values (by value or exactly, `decoding.md` §3.2), a typed
    /// integer (IR 2.7) as its integer.
    pub(crate) fn of(set: &IdentifySet, read: fn(&Scalar) -> KeyValue) -> KeySet {
        match set {
            IdentifySet::Ne { value } => KeySet::AllBut(constant(value, read)),
            IdentifySet::In { values } => {
                KeySet::Any(values.iter().map(|value| constant(value, read)).collect())
            }
            IdentifySet::Range { min, max } => KeySet::Range {
                min: min.as_ref().and_then(Scalar::as_integer),
                max: max.as_ref().and_then(Scalar::as_integer),
            },
        }
    }

    /// Whether a value read from a message is one it matches.
    pub(crate) fn contains(&self, value: &KeyValue) -> bool {
        match self {
            KeySet::One(one) => value == one,
            KeySet::AllBut(one) => value != one,
            KeySet::Any(values) => values.contains(value),
            KeySet::Range { min, max } => match value {
                KeyValue::Int(n) => {
                    min.is_none_or(|min| min <= *n) && max.is_none_or(|max| *n <= max)
                }
                _ => false,
            },
        }
    }

    /// The values it matches of those the key can read, in one form.
    pub(crate) fn values(&self, domain: Domain) -> Values {
        match self {
            KeySet::One(value) => Values::of(std::iter::once(value), domain),
            KeySet::Any(values) => Values::of(values.iter(), domain),
            KeySet::AllBut(value) => {
                let mut ints = Vec::new();
                match value {
                    KeyValue::Int(n) => {
                        if *n > domain.low {
                            ints.push((domain.low, (n - 1).min(domain.high)));
                        }
                        if *n < domain.high {
                            ints.push(((n + 1).max(domain.low), domain.high));
                        }
                    }
                    _ => ints.push((domain.low, domain.high)),
                }
                ints.retain(|(low, high)| low <= high);
                let others = if !domain.others {
                    Others::Only(BTreeSet::new())
                } else if matches!(value, KeyValue::Int(_)) {
                    Others::AllBut(BTreeSet::new())
                } else {
                    Others::AllBut(BTreeSet::from([value.clone()]))
                };
                Values { ints, others }
            }
            KeySet::Range { min, max } => {
                let low = min.unwrap_or(domain.low).max(domain.low);
                let high = max.unwrap_or(domain.high).min(domain.high);
                let ints = if low <= high {
                    vec![(low, high)]
                } else {
                    Vec::new()
                };
                Values {
                    ints,
                    others: Others::Only(BTreeSet::new()),
                }
            }
        }
    }
}

/// What a key can read: integers from `low` to `high`, and whether other
/// values too. A field reads only the integers it holds; metadata and a
/// JSON Pointer read text, or an integer from -2^63 to 2^64 - 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Domain {
    pub(crate) low: i128,
    pub(crate) high: i128,
    pub(crate) others: bool,
}

impl Domain {
    /// Any integer or other value: what a field key without a position
    /// reads.
    pub(crate) const ANY: Domain = Domain {
        low: i128::MIN,
        high: i128::MAX,
        others: true,
    };

    /// What a key that reads bytes reads: byte strings, no integers.
    pub(crate) const BYTES: Domain = Domain {
        low: 0,
        high: -1,
        others: true,
    };

    /// What metadata and a JSON Pointer read: text, or an integer from
    /// -2^63 to 2^64 - 1 (`decoding.md` §3.2, §4). Digits past them are
    /// text.
    pub(crate) const INTEGER_OR_TEXT: Domain = Domain {
        low: i64::MIN as i128,
        high: u64::MAX as i128,
        others: true,
    };

    /// What a key reads, by what it is. A key at bits reads the integers
    /// they hold; a field key without a position belongs to one packet, so
    /// it's never compared with another's and reads anything here.
    pub(crate) fn of(key: &KeyId) -> Domain {
        match key {
            KeyId::Bits { size, form, .. } => {
                let (low, high) = form.range(*size);
                Domain {
                    low,
                    high,
                    others: false,
                }
            }
            KeyId::Metadata(_) | KeyId::Pointer(_) => Domain::INTEGER_OR_TEXT,
            KeyId::Bytes { .. } | KeyId::Rest { .. } => Domain::BYTES,
            KeyId::Unplaced { .. } => Domain::ANY,
        }
    }
}

/// A set of values in one form, so two can be compared: its integers as
/// ranges in order, apart and not touching, and its other values as some
/// of them or all but some.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Values {
    ints: Vec<(i128, i128)>,
    others: Others,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Others {
    Only(BTreeSet<KeyValue>),
    AllBut(BTreeSet<KeyValue>),
}

impl Values {
    /// These values, as many as the key can read.
    fn of<'v>(values: impl Iterator<Item = &'v KeyValue>, domain: Domain) -> Values {
        let mut points = Vec::new();
        let mut others = BTreeSet::new();
        for value in values {
            match value {
                KeyValue::Int(n) if (domain.low..=domain.high).contains(n) => points.push(*n),
                KeyValue::Int(_) => {}
                other if domain.others => {
                    others.insert(other.clone());
                }
                _ => {}
            }
        }
        points.sort_unstable();
        points.dedup();
        let mut ints: Vec<(i128, i128)> = Vec::new();
        for n in points {
            match ints.last_mut() {
                Some((_, high)) if high.checked_add(1) == Some(n) => *high = n,
                _ => ints.push((n, n)),
            }
        }
        Values {
            ints,
            others: Others::Only(others),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.ints.is_empty() && matches!(&self.others, Others::Only(others) if others.is_empty())
    }

    /// Whether it holds every value the key can read.
    pub(crate) fn is_all(&self, domain: Domain) -> bool {
        let ints = self.ints == [(domain.low, domain.high)];
        let others = match &self.others {
            Others::AllBut(left_out) => left_out.is_empty(),
            Others::Only(_) => !domain.others,
        };
        ints && others
    }

    /// Whether a value is in both.
    pub(crate) fn meets(&self, other: &Values) -> bool {
        let (mut i, mut j) = (0, 0);
        while let (Some(&(a_low, a_high)), Some(&(b_low, b_high))) =
            (self.ints.get(i), other.ints.get(j))
        {
            if a_low <= b_high && b_low <= a_high {
                return true;
            }
            if a_high < b_high {
                i += 1;
            } else {
                j += 1;
            }
        }
        match (&self.others, &other.others) {
            (Others::Only(a), Others::Only(b)) => !a.is_disjoint(b),
            (Others::Only(only), Others::AllBut(left_out))
            | (Others::AllBut(left_out), Others::Only(only)) => !only.is_subset(left_out),
            // Text is endless, so two sets that each leave out a few
            // always share some.
            (Others::AllBut(_), Others::AllBut(_)) => true,
        }
    }

    /// Whether every value it holds is in `other`.
    pub(crate) fn within(&self, other: &Values) -> bool {
        let ints = self.ints.iter().all(|(low, high)| {
            other
                .ints
                .iter()
                .any(|(other_low, other_high)| other_low <= low && high <= other_high)
        });
        let others = match (&self.others, &other.others) {
            (Others::Only(a), Others::Only(b)) => a.is_subset(b),
            (Others::Only(only), Others::AllBut(left_out)) => only.is_disjoint(left_out),
            (Others::AllBut(_), Others::Only(_)) => false,
            (Others::AllBut(a), Others::AllBut(b)) => b.is_subset(a),
        };
        ints && others
    }
}
