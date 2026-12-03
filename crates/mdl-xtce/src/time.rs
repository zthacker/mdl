//! Absolute times (§4): what an XTCE absolute time type's count counts
//! from, on which time scale and in which unit, and whether a set's event
//! time (`decoding.md` §8) can read it.
//!
//! XTCE says what its epochs are, but not which time scale a count runs
//! on: whether it counts leap seconds. The importer reads them as Yamcs
//! does, the one reader that says: `TAI`, `GPS` and `J2000` count every
//! second, `UNIX` doesn't, and a date or dateTime is a UTC instant the
//! count runs on from, every second counted, TAI and UTC the same before
//! 1972.

use mdl::ir::TimeScale;
use mdl::source::Span;
use mdl::time::Timestamp;

/// An absolute time type, as its parameters' fields carry it: the time
/// source it gives a set, or why it gives none.
#[derive(Debug, Clone)]
pub(crate) struct AbsoluteTime {
    /// The type element.
    pub(crate) span: Span,
    pub(crate) source: Result<TimeSource, String>,
}

/// How a set's event time reads an absolute time parameter's count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reading {
    /// A CUC time code (`cuc`): `coarse` bytes of whole seconds, then
    /// `fine` bytes of binary fraction.
    Cuc { coarse: u8, fine: u8 },
    /// A count of `unit`s, `s`, `ms`, `us` or `ns` (`elapsed`).
    Count { unit: &'static str },
}

/// What an absolute time type's count means, where MDL reads it as a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TimeSource {
    pub(crate) reading: Reading,
    /// The epoch, as the IR writes one: its label on `scale`.
    pub(crate) epoch: String,
    /// The scale, as the IR spells it.
    pub(crate) scale: &'static str,
}

/// The epoch an `Epoch` element's text names, as a label on a scale, and
/// that scale, as the IR spells it: the enumerated epochs as Yamcs reads
/// them, and a date (at 00:00:00) or dateTime as a UTC instant (UTC when
/// it names no offset), its count continuous from there, so its label on
/// TAI. Before 1972, when UTC took no whole leap seconds, that label is
/// the instant's own, as TAI and UTC agreed at TAI's 1958 epoch: MDL's
/// leap table would put TAI 10 s ahead there (`decoding.md` §8.1), and
/// Yamcs puts it 0 s ahead before 1971-12-22, then a second more each day
/// to 1972. `Err` says why the text names no epoch.
pub(crate) fn epoch(text: &str) -> Result<(Timestamp, &'static str), String> {
    let named = |label: &str, scale| {
        label
            .parse::<Timestamp>()
            .map(|epoch| (epoch, scale))
            .map_err(|err| err.to_string())
    };
    match text {
        // 1958-01-01 TAI, CCSDS's epoch.
        "TAI" => named("1958-01-01T00:00:00Z", "tai"),
        // 1980-01-06 00:00:00 UTC, when GPS time was UTC.
        "GPS" => named("1980-01-06T00:00:00Z", "gps"),
        // 2000-01-01 12:00:00 TT, 11:58:55.816 UTC.
        "J2000" => named("2000-01-01T12:00:00Z", "tt"),
        // 1970-01-01 00:00:00 UTC, counted as Unix time is.
        "UNIX" => named("1970-01-01T00:00:00Z", "utc"),
        "POSIX" => Err(
            "POSIX isn't one of XTCE's epochs, which are TAI, J2000, UNIX and GPS, or a date or \
             dateTime; XTCE calls Unix time UNIX"
                .to_string(),
        ),
        _ => {
            let instant = explicit(text).ok_or_else(|| {
                format!(
                    "{text:?} isn't an XTCE epoch: TAI, J2000, UNIX or GPS, or a date or \
                     dateTime within years 0001 to 9999"
                )
            })?;
            if instant.seconds() < LEAP_SECONDS_FROM {
                return Ok((instant, "tai"));
            }
            let label = instant
                .label_on(TimeScale::Tai)
                .ok_or_else(|| format!("{text:?} is too near the ends of years 0001 to 9999"))?;
            Ok((label, "tai"))
        }
    }
}

/// 1972-01-01T00:00:00Z in Unix seconds, from when UTC kept to TAI by
/// whole leap seconds, 10 s behind it at first.
const LEAP_SECONDS_FROM: i64 = 63_072_000;

/// An XML Schema date or dateTime as a UTC instant: a date is at
/// 00:00:00, and one without a timezone is in UTC, as Yamcs reads it.
fn explicit(text: &str) -> Option<Timestamp> {
    let day = text.get(..10)?;
    let rest = text.get(10..)?;
    let (clock, zone) = match rest.strip_prefix('T') {
        Some(time) => {
            let at = time.find(['Z', '+', '-']).unwrap_or(time.len());
            (time.get(..at)?, time.get(at..)?)
        }
        None => ("00:00:00", rest),
    };
    let zone = if zone.is_empty() { "Z" } else { zone };
    Timestamp::from_rfc3339(&format!("{day}T{clock}{zone}")).ok()
}

/// An epoch moved on by `nanos`, as a label: `None` past years 0001 to
/// 9999.
pub(crate) fn later(epoch: Timestamp, nanos: i128) -> Option<Timestamp> {
    let per_second = 1_000_000_000_i128;
    let label = i128::from(epoch.seconds()) * per_second + i128::from(epoch.nanos()) + nanos;
    let seconds = i64::try_from(label.div_euclid(per_second)).ok()?;
    let nanos = u32::try_from(label.rem_euclid(per_second)).ok()?;
    Timestamp::new(seconds, nanos)
}

/// The power of ten, as an exponent, that a second is of an XTCE time
/// unit: 0 for `seconds`, -3 for `milliseconds` and on down to
/// picoseconds (XTCE 1.2 spells it `picoSeconds`, 1.3 `picoseconds`).
/// `None` for minutes and longer, which no event time counts in.
pub(crate) fn unit_exponent(units: &str) -> Option<i32> {
    match units {
        "seconds" => Some(0),
        "milliseconds" => Some(-3),
        "microseconds" => Some(-6),
        "nanoseconds" => Some(-9),
        "picoSeconds" | "picoseconds" => Some(-12),
        _ => None,
    }
}

/// The event time unit whose power of ten, as an exponent of a second, is
/// `exponent`.
pub(crate) fn count_unit(exponent: i32) -> Option<&'static str> {
    match exponent {
        0 => Some("s"),
        -3 => Some("ms"),
        -6 => Some("us"),
        -9 => Some("ns"),
        _ => None,
    }
}

/// A number's exact value as `mantissa * 10^exponent`, from the decimal
/// text XML Schema writes a double in (`1e-3`, `0.001`, `+2.5E1`), the
/// mantissa without trailing zeros (0 is `(0, 0)`); `None` for anything
/// else (`INF`, `NaN`), or a mantissa past what 38 digits hold.
pub(crate) fn decimal(text: &str) -> Option<(i128, i32)> {
    let text = text.trim();
    let (number, exponent) = match text.find(['e', 'E']) {
        Some(at) => (&text[..at], text[at + 1..].parse::<i32>().ok()?),
        None => (text, 0),
    };
    let (negative, digits) = match number.as_bytes().first()? {
        b'-' => (true, &number[1..]),
        b'+' => (false, &number[1..]),
        _ => (false, number),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let mut mantissa: i128 = 0;
    for byte in whole.bytes().chain(fraction.bytes()) {
        if !byte.is_ascii_digit() {
            return None;
        }
        mantissa = mantissa
            .checked_mul(10)?
            .checked_add(i128::from(byte - b'0'))?;
    }
    let mut exponent = exponent.checked_sub(i32::try_from(fraction.len()).ok()?)?;
    if mantissa == 0 {
        return Some((0, 0));
    }
    while mantissa % 10 == 0 {
        mantissa /= 10;
        exponent = exponent.checked_add(1)?;
    }
    Some((if negative { -mantissa } else { mantissa }, exponent))
}

/// A number given as decimal text, in units of `10^exponent` seconds, as
/// whole nanoseconds: `None` when it isn't a whole number of them.
pub(crate) fn whole_nanos(text: &str, exponent: i32) -> Option<i128> {
    let (mantissa, power) = decimal(text)?;
    let shift = power.checked_add(exponent)?.checked_add(9)?;
    if shift >= 0 {
        mantissa.checked_mul(10_i128.checked_pow(u32::try_from(shift).ok()?)?)
    } else {
        let divisor = 10_i128.checked_pow(u32::try_from(-shift).ok()?)?;
        (mantissa % divisor == 0).then_some(mantissa / divisor)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// `m * 10^e` with its mantissa's trailing zeros moved into its
    /// exponent, so equal values compare equal.
    fn normal((mut mantissa, mut exponent): (i128, i32)) -> (i128, i32) {
        if mantissa == 0 {
            return (0, 0);
        }
        while mantissa % 10 == 0 {
            mantissa /= 10;
            exponent += 1;
        }
        (mantissa, exponent)
    }

    proptest! {
        /// Whichever way a decimal is written, with an exponent in either
        /// case or with a point, it reads as its exact value, its mantissa
        /// without trailing zeros.
        #[test]
        fn a_decimal_reads_as_its_exact_value(
            mantissa in -999_999_999_999_i64..=999_999_999_999,
            exponent in -20_i32..=20,
            padding in 0_usize..4,
            upper in any::<bool>(),
        ) {
            let e = if upper { 'E' } else { 'e' };
            let with_exponent = format!("{mantissa}{}{e}{exponent}", "0".repeat(padding));
            let padded = exponent + i32::try_from(padding).unwrap();
            prop_assert_eq!(
                decimal(&with_exponent),
                Some(normal((i128::from(mantissa), padded)))
            );
            let expected = normal((i128::from(mantissa), exponent));
            // The same value written with a point: digits, then exponent
            // digits moved past it.
            let digits = mantissa.unsigned_abs().to_string();
            let sign = if mantissa < 0 { "-" } else { "" };
            let pointed = if exponent >= 0 {
                format!("{sign}{digits}{}.0", "0".repeat(usize::try_from(exponent).unwrap()))
            } else {
                let places = usize::try_from(-exponent).unwrap();
                let padded = format!("{digits:0>width$}", width = places + 1);
                let (whole, fraction) = padded.split_at(padded.len() - places);
                format!("{sign}{whole}.{fraction}")
            };
            prop_assert_eq!(decimal(&pointed), Some(expected));
        }
    }

    #[test]
    fn decimals_are_read_exactly() {
        assert_eq!(decimal("0.001"), Some((1, -3)));
        assert_eq!(decimal("1e-3"), Some((1, -3)));
        assert_eq!(decimal("1.0E-3"), Some((1, -3)));
        assert_eq!(decimal("+2.50E1"), Some((25, 0)));
        assert_eq!(decimal("-946684800"), Some((-9466848, 2)));
        assert_eq!(decimal("1.52587890625E-5"), Some((152587890625, -16)));
        assert_eq!(decimal("0"), Some((0, 0)));
        assert_eq!(decimal(".5"), Some((5, -1)));
        for bad in ["", "e3", "INF", "NaN", "1.2.3", "--1", "1e", "0x10"] {
            assert_eq!(decimal(bad), None, "{bad}");
        }
    }

    #[test]
    fn offsets_are_whole_nanoseconds_or_none() {
        assert_eq!(whole_nanos("946684800", 0), Some(946_684_800_000_000_000));
        assert_eq!(whole_nanos("0.5", -3), Some(500_000));
        assert_eq!(whole_nanos("1.5", -9), None);
        assert_eq!(whole_nanos("2", -12), None);
        assert_eq!(whole_nanos("2000", -12), Some(2));
    }

    #[test]
    fn epochs_are_read_as_yamcs_reads_them() {
        let shown = |text: &str| epoch(text).map(|(label, scale)| (label.to_string(), scale));
        assert_eq!(
            shown("TAI"),
            Ok(("1958-01-01T00:00:00Z".to_string(), "tai"))
        );
        assert_eq!(
            shown("J2000"),
            Ok(("2000-01-01T12:00:00Z".to_string(), "tt"))
        );
        assert_eq!(
            shown("UNIX"),
            Ok(("1970-01-01T00:00:00Z".to_string(), "utc"))
        );
        assert_eq!(
            shown("GPS"),
            Ok(("1980-01-06T00:00:00Z".to_string(), "gps"))
        );
        // A UTC instant, counted on from there: TAI ran 32 s ahead in 2000.
        assert_eq!(
            shown("2000-01-01T00:00:00Z"),
            Ok(("2000-01-01T00:00:32Z".to_string(), "tai"))
        );
        assert_eq!(
            shown("2000-01-01T00:00:00"),
            Ok(("2000-01-01T00:00:32Z".to_string(), "tai"))
        );
        assert_eq!(
            shown("2000-01-01"),
            Ok(("2000-01-01T00:00:32Z".to_string(), "tai"))
        );
        assert_eq!(
            shown("2000-01-01T02:00:00.25+02:00"),
            Ok(("2000-01-01T00:00:32.25Z".to_string(), "tai"))
        );
        assert_eq!(
            shown("2017-06-30-01:00"),
            Ok(("2017-06-30T01:00:37Z".to_string(), "tai"))
        );
        // Before 1972, TAI and UTC are read as one: a date at TAI's epoch is
        // that epoch, and 1972 starts 10 s ahead.
        assert_eq!(
            shown("1958-01-01"),
            Ok(("1958-01-01T00:00:00Z".to_string(), "tai"))
        );
        assert_eq!(
            shown("1971-12-31T23:59:59.5Z"),
            Ok(("1971-12-31T23:59:59.5Z".to_string(), "tai"))
        );
        assert_eq!(
            shown("1972-01-01"),
            Ok(("1972-01-01T00:00:10Z".to_string(), "tai"))
        );
        assert!(
            shown("POSIX")
                .unwrap_err()
                .contains("XTCE calls Unix time UNIX")
        );
        for bad in [
            "tai",
            "2000-13-01",
            "10000-01-01",
            "2000-01-01T24:00:00",
            "now",
        ] {
            assert!(shown(bad).is_err(), "{bad}");
        }
    }
}
