//! Time arguments (IR 2.6, `spec/encoding.md` §2.2, §3.1): the fields that
//! encode them, the instants a request gives, the raw value each becomes
//! and what decoding that gives back, worked out with the testkit's own
//! arithmetic and leap table (`layout/time.rs`), never with `mdl`'s.

use proptest::prelude::*;
use proptest::sample::select;

use super::{Arg, ArgType, Encoder, Len, Shape, Through, encoder_of, int_shape};
use crate::layout::time::{
    SECOND, TimeMeaning, count_meaning, label, label_of, to_utc, within_years,
};
use crate::layout::{Raw, Text, instant_text};

/// The first and last instants MDL gives, years 0001 to 9999.
fn first_instant() -> i128 {
    label((1, 1, 1), (0, 0, 0), 0)
}

fn last_instant() -> i128 {
    label((9999, 12, 31), (23, 59, 59), SECOND - 1)
}

/// Where a time argument goes: in place of a binary field of one size, of
/// one up to a terminator, or of a JSON field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Slot {
    Sized,
    Terminated,
    Json,
}

impl Slot {
    /// The slot an argument's field is, if a time argument may take it: not
    /// a list's element, and not a field whose length another field holds
    /// or that runs to the end, which the packet's layout is built around.
    pub(super) fn of(encoder: &Encoder, json: bool) -> Option<Slot> {
        if encoder.list.is_some() {
            return None;
        }
        if json {
            return Some(Slot::Json);
        }
        match encoder.shape.len() {
            None => Some(Slot::Sized),
            Some(Len::Fixed(_) | Len::Padded(..) | Len::Tagged(..)) => Some(Slot::Sized),
            Some(Len::Terminator(_)) => Some(Slot::Terminated),
            Some(Len::Field { .. } | Len::Remaining) => None,
        }
    }
}

/// Each command's arguments that a time argument may take, as many picks
/// as there are, drawn after the commands: kept, or a time argument for
/// its slot with an instant to default to.
pub(super) fn time_picks(
    arguments: &[&[(Encoder, bool)]],
    json: bool,
) -> BoxedStrategy<Vec<Option<(Encoder, Arg)>>> {
    let picks: Vec<BoxedStrategy<Option<(Encoder, Arg)>>> = arguments
        .iter()
        .flat_map(|arguments| arguments.iter())
        .filter_map(|(encoder, _)| Slot::of(encoder, json))
        .map(|slot| {
            let timed = time_encoder(slot)
                .prop_flat_map(|encoder| {
                    let default = time_values(&encoder);
                    (Just(encoder), default)
                })
                .prop_map(Some);
            prop_oneof![1 => Just(None), 2 => timed].boxed()
        })
        .collect();
    picks.boxed()
}

/// A command's arguments with picks laid on those a time argument may
/// take, in order. A time argument takes the default the pick drew where
/// the argument had one, or where the packet leaves it out, which then
/// needs one (§2.4).
pub(super) fn retime(
    arguments: &mut [(Encoder, bool)],
    json: bool,
    picks: &mut impl Iterator<Item = Option<(Encoder, Arg)>>,
) {
    for (encoder, encoded) in arguments {
        if Slot::of(encoder, json).is_none() {
            continue;
        }
        let Some(Some((mut timed, default))) = picks.next() else {
            continue;
        };
        if encoder.default.is_some() || !*encoded {
            timed.default = Some(default);
        }
        *encoder = timed;
    }
}

/// A time argument and a field for `slot`, no default: a count in an
/// integer of 8 to 64 bits or a binary32 or binary64 field, or RFC 3339
/// text in a 32-byte buffer ending at a NUL; in place of a terminated
/// field, text up to a NUL; in a JSON payload, a count in an integer or a
/// number, or text in a string.
pub(super) fn time_encoder(slot: Slot) -> BoxedStrategy<Encoder> {
    let json = slot == Slot::Json;
    let integer = if json {
        prop_oneof![
            Just(Shape::Uint(64)),
            Just(Shape::Int(64, crate::layout::Form::TwosComplement)),
        ]
        .boxed()
    } else {
        prop_oneof![(8_u32..=64).prop_map(Shape::Uint), int_shape(8_u32..=64)].boxed()
    };
    let float = if json {
        Just(Shape::Float(64)).boxed()
    } else {
        select(&[32_u32, 64][..]).prop_map(Shape::Float).boxed()
    };
    let len = match slot {
        Slot::Json => Len::Remaining,
        Slot::Sized => Len::Padded(32, 0),
        Slot::Terminated => Len::Terminator(0),
    };
    let text = if json {
        Just(Shape::Text(Text::Utf8, len)).boxed()
    } else {
        select(&[Text::Utf8, Text::Ascii, Text::Latin1][..])
            .prop_map(move |text| Shape::Text(text, len.clone()))
            .boxed()
    };
    if slot == Slot::Terminated {
        return text
            .prop_map(|shape| {
                let mut encoder = encoder_of(ArgType::Time, shape);
                encoder.through = Through::Time(TimeMeaning::Text);
                encoder
            })
            .boxed();
    }
    let counted = |shape: BoxedStrategy<Shape>, float: bool| {
        (shape, count_meaning(float))
            .prop_map(|(shape, time)| (shape, Through::Time(time)))
            .boxed()
    };
    prop_oneof![
        3 => counted(integer, false),
        1 => counted(float, true),
        1 => text.prop_map(|shape| (shape, Through::Time(TimeMeaning::Text))),
    ]
    .prop_map(|(shape, through)| {
        let mut encoder = encoder_of(ArgType::Time, shape);
        encoder.through = through;
        encoder
    })
    .boxed()
}

/// Instants a request gives a time argument, which its field holds: for a
/// count in an integer field, a count it holds (its ends among them),
/// moved by up to half a step either way, and to the ties half a step
/// away where they fall on a nanosecond; for a float count, whole units
/// within 2^20 of the epoch and nanoseconds between them; for text, any
/// instant. Each instant is in years 0001 to 9999, and so is what its raw
/// value decodes to, which the field holds again: a decoded command's
/// arguments encode again (an instant inside a leap second's labels, or at
/// a field's end, can decode to one whose count is past it).
pub(super) fn time_values(encoder: &Encoder) -> BoxedStrategy<Arg> {
    let Through::Time(time) = encoder.through.clone() else {
        return Just(Arg::Time(0)).boxed();
    };
    let shape = encoder.shape.clone();
    let instants = match (&time, &shape) {
        (TimeMeaning::Text, _) => (first_instant()..=last_instant()).boxed(),
        (
            TimeMeaning::Count {
                unit, epoch, scale, ..
            },
            Shape::Float(_),
        ) => {
            let (unit, epoch, scale) = (unit.nanos(), epoch.label, *scale);
            (-(1_i128 << 20)..=1 << 20, 0..unit)
                .prop_map(move |(whole, part)| to_utc(epoch + whole * unit + part, scale))
                .boxed()
        }
        (
            TimeMeaning::Count {
                unit,
                fraction_bits,
                epoch,
                scale,
            },
            _,
        ) => {
            let Some(held) = shape.integers() else {
                return Just(Arg::Time(0)).boxed();
            };
            let (unit, bits, epoch, scale) = (unit.nanos(), *fraction_bits, epoch.label, *scale);
            let scaled = 1_i128 << bits;
            // The counts whose instants are in years 0001 to 9999, where the
            // field reaches them: a count past them can't be an instant a
            // request gives.
            let count_of = |at: i128| {
                (label_of(at, scale) - epoch)
                    .checked_mul(scaled)
                    .map(|scaled_since| scaled_since.div_euclid(unit))
            };
            let low = count_of(first_instant()).map_or(*held.start(), |n| n.max(*held.start()));
            let high = count_of(last_instant()).map_or(*held.end(), |n| n.min(*held.end()));
            if low > high {
                return Just(Arg::Time(0)).boxed();
            }
            // Half a step, in whole nanoseconds.
            let half = unit / (2 * scaled);
            let count = prop_oneof![4 => low..=high, 1 => Just(low), 1 => Just(high)];
            let moved = prop_oneof![
                2 => Just(Move::By(0)),
                2 => (-half..=half).prop_map(Move::By),
                1 => Just(Move::By(half)),
                1 => Just(Move::By(-half)),
                2 => any::<bool>().prop_map(Move::Tie),
            ];
            (count, moved)
                .prop_map(move |(n, moved)| {
                    let on_count = (n * unit).div_euclid(scaled);
                    let since = match moved {
                        Move::By(by) => on_count + by,
                        // A tie that falls between nanoseconds can't be
                        // given: the count's own instant instead.
                        Move::Tie(up) => {
                            let tie = (2 * n + if up { 1 } else { -1 }) * unit;
                            if tie % (2 * scaled) == 0 {
                                tie / (2 * scaled)
                            } else {
                                on_count
                            }
                        }
                    };
                    to_utc(epoch + since, scale)
                })
                .boxed()
        }
    };
    instants
        .prop_filter("an instant whose raw value its field holds", move |at| {
            within_years(*at)
                && time_raw(&time, &shape, *at)
                    .and_then(|raw| time.instant(&raw).ok())
                    .is_some_and(|back| {
                        within_years(back) && time_raw(&time, &shape, back).is_some()
                    })
        })
        .prop_map(Arg::Time)
        .boxed()
}

/// How far an instant is moved from a count's: by whole nanoseconds, or to
/// the tie half a step above or below.
#[derive(Debug, Clone, Copy)]
enum Move {
    By(i128),
    Tie(bool),
}

/// The raw value an instant becomes in a time argument's field (§3.1): a
/// count from the epoch on the scale, `d` nanoseconds from the epoch's
/// label, as the integer nearest `d × 2^fraction_bits / unit`, ties away
/// from zero, worked out exactly, or the binary64 nearest `d / unit` (then
/// the nearest binary32 in a 32-bit field); or text, in its one spelling.
/// `None` where the field can't hold it.
pub(super) fn time_raw(time: &TimeMeaning, shape: &Shape, at: i128) -> Option<Raw> {
    let TimeMeaning::Count {
        unit,
        fraction_bits,
        epoch,
        scale,
    } = time
    else {
        return Some(Raw::Str(instant_text(at)));
    };
    let since = label_of(at, *scale) - epoch.label;
    let unit = unit.nanos();
    match shape {
        Shape::Float(bits) => {
            let x = nearest_double(since, unit);
            let x = if *bits == 32 { f64::from(x as f32) } else { x };
            x.is_finite().then_some(Raw::Float(x))
        }
        _ => {
            let scaled = since.unsigned_abs().checked_mul(1_u128 << fraction_bits)?;
            let unit = unit.unsigned_abs();
            let mut count = scaled / unit;
            if 2 * (scaled % unit) >= unit {
                count += 1;
            }
            let count = i128::try_from(count).ok()?;
            let count = if since < 0 { -count } else { count };
            if !shape.integers()?.contains(&count) {
                return None;
            }
            Some(match shape {
                Shape::Int(..) => Raw::Int(i64::try_from(count).ok()?),
                _ => Raw::Uint(u64::try_from(count).ok()?),
            })
        }
    }
}

/// The binary64 nearest `n / d`, ties to even, for `d` from 1 to 10^9:
/// a 53-bit significand worked out with integer division and its
/// remainder, so it rests on no float parser or rounding but its own.
pub(super) fn nearest_double(n: i128, d: i128) -> f64 {
    if n == 0 {
        return 0.0;
    }
    let negative = n < 0;
    let (n, d) = (n.unsigned_abs(), d.unsigned_abs());
    // A shift `s` such that floor(n × 2^s / d) has 53 bits: 2^52 to 2^53.
    let width = |x: u128| 128 - x.leading_zeros() as i32;
    let mut shift = 53 - (width(n) - width(d));
    let quotient = |shift: i32| -> (u128, u128, u128) {
        if shift >= 0 {
            let scaled = n << shift;
            (scaled / d, scaled % d, d)
        } else {
            let divisor = d << -shift;
            (n / divisor, n % divisor, divisor)
        }
    };
    let (mut q, mut r, mut divisor) = quotient(shift);
    while q >= 1 << 53 {
        shift -= 1;
        (q, r, divisor) = quotient(shift);
    }
    while q < 1 << 52 {
        shift += 1;
        (q, r, divisor) = quotient(shift);
    }
    // Round to nearest, ties to even.
    if 2 * r > divisor || (2 * r == divisor && q % 2 == 1) {
        q += 1;
        if q == 1 << 53 {
            q >>= 1;
            shift -= 1;
        }
    }
    let magnitude = q as f64 * 2_f64.powi(-shift);
    if negative { -magnitude } else { magnitude }
}

/// Instants in years 0001 to 9999 whose nearest count is past either end
/// of what an integer field holds, which encoding refuses (§3.1): the
/// instant of the count one past the largest, rounded up to a nanosecond,
/// and of the count one below the smallest, rounded down. None for a float
/// or text field, which holds every instant in those years.
pub(super) fn past_instants(time: &TimeMeaning, shape: &Shape) -> Vec<i128> {
    let TimeMeaning::Count {
        unit,
        fraction_bits,
        epoch,
        scale,
    } = time
    else {
        return Vec::new();
    };
    let Some(held) = shape.integers() else {
        return Vec::new();
    };
    if matches!(shape, Shape::Float(_)) {
        return Vec::new();
    }
    let (unit, scaled) = (unit.nanos(), 1_i128 << fraction_bits);
    let ceil = |x: i128, y: i128| -(-x).div_euclid(y);
    let mut past = Vec::new();
    for since in [
        (held.end() + 1).checked_mul(unit).map(|x| ceil(x, scaled)),
        (held.start() - 1)
            .checked_mul(unit)
            .map(|x| x.div_euclid(scaled)),
    ]
    .into_iter()
    .flatten()
    {
        let at = to_utc(epoch.label + since, *scale);
        if within_years(at) && time_raw(time, shape, at).is_none() {
            past.push(at);
        }
    }
    past
}

/// Whether a time argument's field surely holds two instants or more: text
/// and a float count always do; an integer count when its counts span at
/// least 2 ns. Its counts may give two instants over a shorter span (a
/// signed 64-bit count of 2^-64 ns gives -1 ns and 0), but it gates only a
/// fault that needs a value other than the default, so it errs that way.
pub(super) fn holds_two_instants(encoder: &Encoder) -> bool {
    let Through::Time(TimeMeaning::Count {
        unit,
        fraction_bits,
        ..
    }) = &encoder.through
    else {
        return true;
    };
    let Some(held) = encoder.shape.integers() else {
        return true;
    };
    (held.end() - held.start())
        .checked_mul(unit.nanos())
        .is_none_or(|span| span >= 2 << fraction_bits)
}

/// What a time argument's raw value decodes to (§7.4): the instant its
/// field's conversion gives, `None` where it gives none.
pub(super) fn decoded_time(time: &TimeMeaning, raw: &Raw) -> Option<i128> {
    time.instant(raw).ok()
}

#[cfg(test)]
mod tests {
    use super::nearest_double;

    /// Against the doubles Rust's correctly rounded parser gives for the
    /// same decimals, and the ties it breaks to even.
    #[test]
    fn the_nearest_double_is_what_the_decimal_parses_to() {
        let cases: &[(i128, i128)] = &[
            (100_000_000, 1_000_000_000),
            (1, 1_000_000_000),
            (-15, 1_000_000_000),
            (20_000_001_000_000_001, 1_000_000_000),
            (9_007_199_254_740_993, 1),
            (9_007_199_254_740_995, 1),
            (-9_007_199_254_740_993_000, 1000),
            (123_456_789_012_345_678_901, 1_000_000),
            (7, 3),
        ];
        for &(n, d) in cases {
            let parsed: f64 = if d == 3 {
                7.0 / 3.0
            } else {
                format!("{n}e-{}", d.ilog10()).parse().unwrap()
            };
            assert_eq!(nearest_double(n, d).to_bits(), parsed.to_bits(), "{n}/{d}");
        }
        // 2^53 + 1 is a tie between 2^53 and 2^53 + 2, which goes to even.
        assert_eq!(nearest_double((1 << 53) + 1, 1), 9_007_199_254_740_992.0);
        assert_eq!(nearest_double((1 << 53) + 3, 1), 9_007_199_254_740_996.0);
    }
}
