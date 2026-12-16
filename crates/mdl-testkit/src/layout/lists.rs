//! A composite's `invalid` (IR 2.6, `spec/decoding.md` §7.4): lists of raw
//! member values that together mean no reading. They're drawn before the
//! members' kinds are known, as picks each kind gives a value for, and a
//! message's members hold a whole list's values, or nearly, now and then,
//! which chance would hardly ever give them.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;

use super::{Form, Kind, Raw};

/// A list's value for one member, before the member's kind is known.
#[derive(Debug, Clone, Copy)]
pub(super) enum Pick {
    Zero,
    Small(i8),
    Lowest,
    Highest,
    Any(u64),
}

/// The most members a composite has, a quaternion's.
const MOST_MEMBERS: usize = 4;

/// One to three lists, each of as many picks as a composite can have
/// members: all zeros, or a pick for each.
pub(super) fn lists() -> BoxedStrategy<Vec<Vec<Pick>>> {
    let pick = prop_oneof![
        3 => Just(Pick::Zero),
        4 => any::<i8>().prop_map(Pick::Small),
        1 => Just(Pick::Lowest),
        1 => Just(Pick::Highest),
        2 => any::<u64>().prop_map(Pick::Any),
    ];
    let list = prop_oneof![
        1 => Just(vec![Pick::Zero; MOST_MEMBERS]),
        3 => vec(pick, MOST_MEMBERS),
    ];
    vec(list, 1..=3).boxed()
}

/// The integers a member of this kind can hold that a list gives it: every
/// one of an integer's, and those up to which a float holds each exactly.
fn range(kind: &Kind) -> (i128, i128) {
    match kind {
        Kind::Uint(bits) => (0, (1 << bits) - 1),
        Kind::Int(bits, form) => {
            let top = 1 << (bits - 1);
            match form {
                Form::TwosComplement => (-top, top - 1),
                Form::SignMagnitude | Form::OnesComplement => (1 - top, top - 1),
            }
        }
        Kind::Float(64) => (-(1 << 53), 1 << 53),
        _ => (-(1 << 24), 1 << 24),
    }
}

impl Pick {
    /// The value it gives a member of this kind.
    pub(super) fn value(self, kind: &Kind) -> i128 {
        let (low, high) = range(kind);
        match self {
            Pick::Zero => 0,
            Pick::Small(n) => i128::from(n).clamp(low, high),
            Pick::Lowest => low,
            Pick::Highest => high,
            Pick::Any(n) => low + i128::from(n) % (high - low + 1),
        }
    }
}

/// Whether a member's raw value is this one: an integer exactly, a float by
/// its number, either zero being 0.
pub(super) fn is(raw: &Raw, value: i128) -> bool {
    match raw {
        Raw::Uint(n) => i128::from(*n) == value,
        Raw::Int(n) => i128::from(*n) == value,
        Raw::Float(x) => *x == value as f64,
        _ => false,
    }
}

/// `value` as a member of this kind holds it, a float's zero negative with
/// `negative`.
fn raw(kind: &Kind, value: i128, negative: bool) -> Raw {
    match kind {
        Kind::Uint(_) => Raw::Uint(u64::try_from(value).unwrap_or(0)),
        Kind::Float(_) if value == 0 && negative => Raw::Float(-0.0),
        Kind::Float(_) => Raw::Float(value as f64),
        _ => Raw::Int(i64::try_from(value).unwrap_or(0)),
    }
}

/// What a message's members of these kinds hold together, in their order:
/// the values of one of `lists`; nearly one, its values moved round by a
/// member or one of them changed; or whatever they hold apart (`None`).
pub(super) fn held(lists: &[Vec<i128>], kinds: Vec<Kind>) -> BoxedStrategy<Option<Vec<Raw>>> {
    if lists.is_empty() {
        return Just(None).boxed();
    }
    let raws = |kinds: &[Kind], values: &[i128], negative: bool| {
        let values = kinds.iter().zip(values);
        values.map(|(kind, n)| raw(kind, *n, negative)).collect()
    };
    let whole = {
        let kinds = kinds.clone();
        (select(lists.to_vec()), any::<bool>())
            .prop_map(move |(values, negative)| Some(raws(&kinds, &values, negative)))
    };
    let near = (select(lists.to_vec()), 0..kinds.len(), any::<bool>()).prop_map(
        move |(mut values, at, turned)| {
            let fits = |values: &[i128]| {
                kinds.iter().zip(values).all(|(kind, n)| {
                    let (low, high) = range(kind);
                    (low..=high).contains(n)
                })
            };
            let mut moved = values.clone();
            moved.rotate_left(1);
            if turned && moved != values && fits(&moved) {
                values = moved;
            } else {
                let (_, high) = range(&kinds[at]);
                values[at] += if values[at] < high { 1 } else { -1 };
            }
            Some(raws(&kinds, &values, false))
        },
    );
    prop_oneof![4 => Just(None), 5 => whole, 2 => near].boxed()
}
