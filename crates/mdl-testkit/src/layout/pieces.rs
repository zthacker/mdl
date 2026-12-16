//! Piecewise conversions (IR 2.6, `spec/decoding.md` §7.1): drawn as places
//! a field's raw values can land on, which of the ranges between them have
//! a segment, and which segment, if any, holds each place itself.

use proptest::collection::{btree_set, vec};
use proptest::prelude::*;
use proptest::sample::select;
use serde_json::{Value, json};

use super::{FieldSpec, Kind, Meaning, Numeric, Raw, conversion_json, integer_raw, scale};

/// One end of a segment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum End {
    /// None: every value on that side.
    Open,
    /// `min` or `max`, which the segment holds.
    At(f64),
    /// `above` or `below`, which it doesn't.
    Beside(f64),
}

/// A segment: its ends, and the linear or polynomial conversion of the
/// values between them.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Piece {
    pub(super) low: End,
    pub(super) high: End,
    pub(super) formula: Numeric,
}

impl Piece {
    /// Whether it holds a raw value, as §7.1 says it.
    pub(super) fn holds(&self, x: f64) -> bool {
        let from = match self.low {
            End::Open => true,
            End::At(min) => min <= x,
            End::Beside(above) => above < x,
        };
        let to = match self.high {
            End::Open => true,
            End::At(max) => x <= max,
            End::Beside(below) => x < below,
        };
        from && to
    }

    pub(super) fn json(&self) -> Value {
        let mut json = json!({ "conversion": conversion_json(&self.formula) });
        match self.low {
            End::Open => {}
            End::At(min) => json["min"] = json!(min),
            End::Beside(above) => json["above"] = json!(above),
        }
        match self.high {
            End::Open => {}
            End::At(max) => json["max"] = json!(max),
            End::Beside(below) => json["below"] = json!(below),
        }
        json
    }
}

/// The places its segments end, in order, once each.
pub(super) fn places(pieces: &[Piece]) -> Vec<f64> {
    let mut places: Vec<f64> = Vec::new();
    for end in pieces.iter().flat_map(|piece| [piece.low, piece.high]) {
        if let End::At(x) | End::Beside(x) = end
            && !places.contains(&x)
        {
            places.push(x);
        }
    }
    places
}

/// Which segment holds a place two ranges meet at.
#[derive(Debug, Clone, Copy)]
enum Holder {
    Below,
    Above,
    Neither,
    /// One of its own.
    Itself,
}

/// A segment's own conversion.
pub(super) fn formula() -> BoxedStrategy<Numeric> {
    prop_oneof![
        3 => (scale(), -1e3..1e3_f64)
            .prop_map(|(scale, offset)| Numeric::Linear { scale, offset }),
        2 => vec(-10.0..10.0_f64, 1..=4).prop_map(Numeric::Poly),
    ]
    .boxed()
}

/// A piecewise conversion of a number field: one to four places within
/// ±1000, integers an integer field holds or now and then halves between
/// them, and quarters for a float one or now and then tenths, which no
/// 32-bit float is; most of the ranges between and outside them a segment,
/// the rest gaps.
pub(super) fn piecewise(kind: &Kind) -> BoxedStrategy<Numeric> {
    let places: BoxedStrategy<Vec<f64>> = match kind.integers() {
        Some(range) => {
            let low = (*range.start()).max(-1000);
            let high = (*range.end()).min(1000);
            let most = usize::try_from(high - low + 1).unwrap_or(4).min(4);
            let whole = btree_set(low..=high, 1..=most)
                .prop_map(|places| places.into_iter().map(|place| place as f64).collect());
            let halves = btree_set(2 * low..=2 * high, 1..=most)
                .prop_map(|places| places.into_iter().map(|p| p as f64 / 2.0).collect());
            prop_oneof![3 => whole, 1 => halves].boxed()
        }
        None => {
            let parts = |size: i32| {
                btree_set(-1000 * size..=1000 * size, 1..=4).prop_map(move |places| {
                    let places = places.into_iter();
                    places.map(|p| f64::from(p) / f64::from(size)).collect()
                })
            };
            prop_oneof![3 => parts(4), 1 => parts(10)].boxed()
        }
    };
    let holder = prop_oneof![
        3 => Just(Holder::Below),
        3 => Just(Holder::Above),
        2 => Just(Holder::Neither),
        1 => Just(Holder::Itself),
    ];
    places
        .prop_flat_map(move |places| {
            let count = places.len();
            (
                Just(places),
                vec(holder.clone(), count),
                vec(proptest::bool::weighted(0.8), count + 1),
                vec(formula(), 2 * count + 1),
            )
        })
        .prop_map(|(places, holders, ranges, formulas)| {
            let mut formulas = formulas.into_iter();
            let mut pieces = Vec::new();
            let mut piece = |low: End, high: End| {
                if let Some(formula) = formulas.next() {
                    pieces.push(Piece { low, high, formula });
                }
            };
            for (index, &given) in ranges.iter().enumerate() {
                let before = index.checked_sub(1).map(|i| (places[i], holders[i]));
                let after = places.get(index).map(|&place| (place, holders[index]));
                // The first range, if none has a segment.
                if given || (index == 0 && !ranges.contains(&true)) {
                    let low = match before {
                        None => End::Open,
                        Some((place, Holder::Above)) => End::At(place),
                        Some((place, _)) => End::Beside(place),
                    };
                    let high = match after {
                        None => End::Open,
                        Some((place, Holder::Below)) => End::At(place),
                        Some((place, _)) => End::Beside(place),
                    };
                    piece(low, high);
                }
                if let Some((place, Holder::Itself)) = after {
                    piece(End::At(place), End::At(place));
                }
            }
            Numeric::Piecewise(pieces)
        })
        .boxed()
}

/// Whether a field of this kind has numbers a piecewise conversion takes.
pub(super) fn takes(kind: &Kind) -> bool {
    matches!(kind, Kind::Uint(_) | Kind::Int(..) | Kind::Float(_))
}

/// What a field becomes: three number fields in four a piecewise
/// conversion, the others as they were.
pub(super) fn pick(field: &FieldSpec) -> BoxedStrategy<Option<Numeric>> {
    if !takes(&field.kind) {
        return Just(None).boxed();
    }
    proptest::option::weighted(0.75, piecewise(&field.kind)).boxed()
}

/// The field through the conversion picked for it, in the units it had.
pub(super) fn pieced(field: &mut FieldSpec, pick: Option<Numeric>) {
    let Some(conversion) = pick else {
        return;
    };
    let units = match &field.meaning {
        Meaning::Number { units, .. } => *units,
        _ => None,
    };
    field.meaning = Meaning::Number { conversion, units };
}

/// A raw value at one of the places a conversion's segments end, or right
/// beside one, where chance would hardly ever put it.
pub(super) fn raw_near(kind: &Kind, pieces: &[Piece]) -> BoxedStrategy<Raw> {
    let places = places(pieces);
    let beside = prop_oneof![2 => Just(0_i8), 1 => Just(-1), 1 => Just(1)];
    match kind {
        Kind::Float(32) => (select(places), beside)
            .prop_map(|(place, by)| {
                let place = place as f32;
                Raw::Float(f64::from(match by {
                    0 => place,
                    1 => place.next_up(),
                    _ => place.next_down(),
                }))
            })
            .boxed(),
        Kind::Float(_) => (select(places), beside)
            .prop_map(|(place, by)| {
                Raw::Float(match by {
                    0 => place,
                    1 => place.next_up(),
                    _ => place.next_down(),
                })
            })
            .boxed(),
        _ => {
            let held = kind.integers().unwrap_or(0..=0);
            let near: Vec<i128> = places
                .iter()
                .flat_map(|place| (-1..=1).map(|by| *place as i128 + by))
                .filter(|raw| held.contains(raw))
                .collect();
            integer_raw(kind, near)
        }
    }
}
