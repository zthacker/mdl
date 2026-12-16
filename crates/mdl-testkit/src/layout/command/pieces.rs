//! Number arguments through piecewise conversions and inverses (IR 2.6,
//! `spec/encoding.md` §3.1). An inverse is drawn as raw values that only
//! rise or only fall from piece to piece, each piece straight or flat, and
//! the conversion as any that has a value for every raw value between what
//! the range's ends become, so validation takes both.

use proptest::collection::{btree_set, vec};
use proptest::prelude::*;

use super::encoders::{FieldChoice, as_literal, field_choice, field_for, forward_conversion};
use super::times::Slot;
use super::values::{f64_values, to_argument, unrounded};
use super::{Arg, ArgType, Encoder, Shape, Through, encoder_of};
use crate::layout::pieces::{End, Piece, formula};
use crate::layout::{Form, Numeric, convert, scale, units};

/// Each command's arguments a piecewise one may take the place of, as many
/// picks as there are, drawn after the commands: kept, or a number
/// argument with a default.
pub(super) fn picks(
    arguments: &[&[(Encoder, bool)]],
    json: bool,
) -> BoxedStrategy<Vec<Option<(Encoder, Arg)>>> {
    let picks: Vec<BoxedStrategy<Option<(Encoder, Arg)>>> = arguments
        .iter()
        .flat_map(|arguments| arguments.iter())
        .filter(|(encoder, _)| takes(encoder, json))
        .map(|_| {
            let pieced = pieced_encoder(json)
                .prop_flat_map(|encoder| {
                    let default = f64_values(&encoder).prop_map(as_literal);
                    (Just(encoder), default)
                })
                .prop_map(Some);
            prop_oneof![1 => Just(None), 2 => pieced].boxed()
        })
        .collect();
    picks.boxed()
}

/// Whether a number field can stand where the argument's does: where a
/// time's count can (`times.rs`), but not up to a terminator.
fn takes(encoder: &Encoder, json: bool) -> bool {
    matches!(Slot::of(encoder, json), Some(Slot::Sized | Slot::Json))
}

/// A command's arguments with picks laid on those a piecewise one may take
/// the place of, in order, with the default the pick drew where the
/// argument had one or the packet leaves it out, which then needs one
/// (§2.4).
pub(super) fn replace(
    arguments: &mut [(Encoder, bool)],
    json: bool,
    picks: &mut impl Iterator<Item = Option<(Encoder, Arg)>>,
) {
    for (encoder, encoded) in arguments {
        if !takes(encoder, json) {
            continue;
        }
        let Some(Some((mut pieced, default))) = picks.next() else {
            continue;
        };
        if encoder.default.is_some() || !*encoded {
            pieced.default = Some(default);
        }
        *encoder = pieced;
    }
}

/// What a piece of an inverse is.
#[derive(Debug, Clone, Copy)]
struct Step {
    /// How far the raw value goes along it: 0 for a flat one.
    along: i32,
    /// How far it jumps to the next.
    jump: i32,
    /// Whether it's written as a polynomial, and as a curved one where a
    /// rounding along the curve can't show.
    poly: bool,
    curved: bool,
    /// Whether it holds the place the next begins at.
    holds: bool,
}

fn step() -> BoxedStrategy<Step> {
    (
        prop_oneof![1 => Just(0), 4 => 1..=400],
        prop_oneof![2 => Just(0), 1 => Just(1), 2 => 2..=60],
        any::<(bool, bool, bool)>(),
    )
        .prop_map(|(along, jump, (poly, curved, holds))| Step {
            along,
            jump,
            poly,
            curved,
            holds,
        })
        .boxed()
}

impl Step {
    /// Its formula from `raw` at `a`, the raw value going `way` (up or
    /// down) to `b`. Never with a coefficient of -0.0, which an artifact
    /// writes as 0 (`canonical-json.md`).
    fn formula(self, raw: f64, (a, b): (f64, f64), way: f64, integer: bool) -> Numeric {
        let along = way * f64::from(self.along);
        // Flat where the piece starts, where a float's rounding could turn.
        if self.curved && integer && self.along > 0 && b - a >= 1.0 {
            let c = along / ((b - a) * (b - a));
            return Numeric::Poly(vec![raw + c * a * a + 0.0, -2.0 * c * a + 0.0, c]);
        }
        let slope = along / (b - a) + 0.0;
        let offset = raw - slope * a + 0.0;
        match (self.along, self.poly) {
            (0, true) => Numeric::Poly(vec![raw]),
            (_, true) => Numeric::Poly(vec![offset, slope]),
            (_, false) => Numeric::Linear {
                scale: slope,
                offset,
            },
        }
    }
}

/// Where an argument's range starts and ends among an inverse's pieces:
/// most of the time in the first and the last, else in any two, the pieces
/// outside it then going either way; and how far into each, its very ends
/// now and then.
#[derive(Debug, Clone, Copy)]
struct Span {
    pieces: Option<(usize, usize)>,
    turned: bool,
    parts: (f64, f64),
}

fn span() -> BoxedStrategy<Span> {
    let part = prop_oneof![6 => 0.01..0.99_f64, 1 => Just(0.0), 1 => Just(1.0)];
    (
        prop_oneof![3 => Just(None), 2 => (0_usize..4, 0_usize..4).prop_map(Some)],
        any::<bool>(),
        (part.clone(), part),
    )
        .prop_map(|(pieces, turned, (f, g)): (_, _, (f64, f64))| Span {
            pieces,
            turned,
            parts: (f.min(g), f.max(g)),
        })
        .boxed()
}

/// An inverse's pieces from `places`, one between each two, and its
/// argument's range in the field's unit. The raw value only rises or only
/// falls over the range, from `start`, and jumps where two pieces meet if
/// their formulas would take it back there by a rounding the field writes:
/// an integer field hides any, and a 32-bit float one most.
fn inverse(
    places: &[f64],
    steps: &[Step],
    start: f64,
    (falling, open_below, open_above): (bool, bool, bool),
    span: Span,
    (choice, json): (FieldChoice, bool),
    exact: bool,
) -> (Vec<Piece>, (f64, f64)) {
    let integer = choice.integer;
    let written = |raw: f64| {
        if choice.wide || json {
            raw
        } else {
            f64::from(raw as f32)
        }
    };
    let last = places.len() - 2;
    let (first_in, last_in) = match span.pieces {
        Some((p, q)) => {
            let (p, q) = (p % (last + 1), q % (last + 1));
            (p.min(q), p.max(q))
        }
        None => (0, last),
    };
    let sign = if falling { -1.0 } else { 1.0 };
    let mut raw = start;
    let mut pieces: Vec<Piece> = Vec::new();
    for (index, ends) in places.windows(2).enumerate() {
        let (a, b) = (ends[0], ends[1]);
        let step = steps[index];
        let inside = (first_in..=last_in).contains(&index);
        let way = if !inside && span.turned { -sign } else { sign };
        let held_before = index.checked_sub(1).map(|before| steps[before].holds);
        if let Some(before) = pieces.last()
            && inside
            && index > first_in
            && !integer
        {
            let (to, from) = match held_before {
                Some(true) => (a, a.next_up()),
                _ => (a.next_down(), a),
            };
            let reached = convert(&before.formula, to);
            let starts = convert(&step.formula(raw, (a, b), way, integer), from);
            if let (Some(reached), Some(starts)) = (reached, starts)
                && way * (written(starts) - written(reached)) < 0.0
            {
                raw += way;
            }
        }
        let low = match held_before {
            // At least one end: an inverse with none isn't piecewise.
            None if open_below && !(open_above && last == 0) => End::Open,
            None => End::At(a),
            Some(true) => End::Beside(a),
            Some(false) => End::At(a),
        };
        let high = match index == last {
            true if open_above => End::Open,
            true => End::At(b),
            false if step.holds => End::At(b),
            false => End::Beside(b),
        };
        let formula = step.formula(raw, (a, b), way, integer);
        pieces.push(Piece { low, high, formula });
        raw += way * f64::from(step.along + step.jump) + 0.0;
    }
    // A piece's own end only where the piece holds it, and only where no
    // unit takes it elsewhere.
    let within = |index: usize, part: f64| {
        let (a, b) = (places[index], places[index + 1]);
        let Piece { low, high, .. } = pieces[index];
        match part {
            0.0 if exact && !matches!(low, End::Beside(_)) => a,
            1.0 if exact && !matches!(high, End::Beside(_)) => b,
            part => a + part.clamp(0.01, 0.99) * (b - a),
        }
    };
    let (f, g) = span.parts;
    let range = (within(first_in, f), within(last_in, g));
    (pieces, (range.0.min(range.1), range.0.max(range.1)))
}

/// An f64 argument with a range, through a conversion that needs an
/// inverse: the inverse piecewise, the conversion, or both.
pub(super) fn pieced_encoder(json: bool) -> BoxedStrategy<Encoder> {
    (
        btree_set(-4000_i32..=4000, 2..=5),
        prop_oneof![3 => Just(4.0), 1 => Just(10.0)],
        vec(step(), 4),
        -500_i32..500,
        any::<(bool, bool, bool)>(),
        proptest::option::of(units()),
        field_choice(),
        span(),
        prop_oneof![1 => scale().prop_map(Some), 3 => Just(None)],
    )
        .prop_map(
            move |(places, size, steps, start, ways, units, choice, span, line)| {
                let places: Vec<f64> = places.into_iter().map(|p| f64::from(p) / size).collect();
                let start = f64::from(start);
                let exact = units.is_none();
                let (pieces, (low, high)) =
                    inverse(&places, &steps, start, ways, span, (choice, json), exact);
                let inverse = match line {
                    // A straight line the whole way, the conversion then
                    // piecewise.
                    Some(scale) => Numeric::Linear {
                        scale,
                        offset: start,
                    },
                    None => Numeric::Piecewise(pieces),
                };
                let mut encoder = encoder_of(ArgType::F64, Shape::Float(64));
                encoder.units = units;
                encoder.through = Through::Inverse {
                    conversion: Numeric::Plain,
                    inverse,
                };
                encoder.min = Some(to_argument(&encoder, low));
                encoder.max = Some(to_argument(&encoder, high));
                (encoder, choice, line.is_some())
            },
        )
        .prop_flat_map(move |(mut encoder, choice, piecewise)| {
            let raw = |end: Option<f64>| end.and_then(|x| unrounded(&encoder, x)).unwrap_or(0.0);
            let (a, b) = (raw(encoder.min), raw(encoder.max));
            let (a, b) = (a.min(b), a.max(b));
            encoder.shape = shape(choice, a, b, json);
            let conversion = if piecewise {
                unbroken(a, b, choice.integer)
            } else {
                prop_oneof![
                    2 => unbroken(a, b, choice.integer),
                    1 => forward_conversion(a, b),
                ]
                .boxed()
            };
            (Just(encoder), conversion)
        })
        .prop_map(|(mut encoder, forward)| {
            if let Through::Inverse { conversion, .. } = &mut encoder.through {
                *conversion = forward;
            }
            encoder
        })
        .boxed()
}

/// The field for raw values from `low` to `high`, as a JSON packet has it
/// with `json`.
fn shape(choice: FieldChoice, low: f64, high: f64, json: bool) -> Shape {
    match field_for(choice, low, high) {
        Shape::Uint(_) if json => Shape::Uint(64),
        Shape::Int(..) if json => Shape::Int(64, Form::TwosComplement),
        Shape::Float(_) if json => Shape::Float(64),
        shape => shape,
    }
}

/// A piecewise conversion with a segment for every raw value from `low` to
/// `high`, once rounded: every double, or with `whole` every integer, some
/// of its segments then meeting between two of them, or at a half.
fn unbroken(low: f64, high: f64, whole: bool) -> BoxedStrategy<Numeric> {
    // Room for the field's rounding: to an integer, or to binary32.
    let margin = 1.0 + 1e-6 * low.abs().max(high.abs());
    let first = (low - margin).floor() as i64;
    let last = (high + margin).ceil() as i64;
    let most = usize::try_from(last - first - 1).unwrap_or(3).min(3);
    (
        btree_set(first + 1..last, 0..=most),
        vec((any::<bool>(), any::<bool>()), 3),
        any::<(bool, bool)>(),
        vec(formula(), 4),
        proptest::bool::weighted(0.3),
    )
        .prop_map(
            move |(places, holders, (open_below, open_above), formulas, halves)| {
                let halves = whole && halves;
                let part = if halves { 0.5 } else { 0.0 };
                let places: Vec<f64> = places.into_iter().map(|p| p as f64 + part).collect();
                // At least one end: a conversion with none isn't piecewise.
                let closed = places.is_empty() && open_below && open_above;
                let mut pieces = Vec::new();
                for (index, formula) in formulas.into_iter().take(places.len() + 1).enumerate() {
                    let low = match index.checked_sub(1) {
                        None if open_below && !closed => End::Open,
                        None => End::At(first as f64),
                        Some(before) => match holders[before] {
                            // The one before ends at an integer and this
                            // starts at the next.
                            (true, true)
                                if whole && !halves && !next_unheld(&places, &holders, before) =>
                            {
                                End::At(places[before] + 1.0)
                            }
                            (true, _) => End::Beside(places[before]),
                            (false, _) => End::At(places[before]),
                        },
                    };
                    let high = match places.get(index) {
                        None if open_above => End::Open,
                        None => End::At(last as f64),
                        Some(&place) if holders[index].0 => End::At(place),
                        Some(&place) => End::Beside(place),
                    };
                    pieces.push(Piece { low, high, formula });
                }
                Numeric::Piecewise(pieces)
            },
        )
        .boxed()
}

/// Whether the place after this one is the next integer, and the segment
/// between them doesn't hold it: one starting there would hold nothing.
fn next_unheld(places: &[f64], holders: &[(bool, bool)], before: usize) -> bool {
    places.get(before + 1) == Some(&(places[before] + 1.0)) && !holders[before + 1].0
}
