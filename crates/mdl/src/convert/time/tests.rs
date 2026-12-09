use proptest::prelude::*;

use super::*;

fn count(unit: TimeUnit, fraction_bits: u8, epoch: &str, scale: TimeScale) -> Count {
    match TimeForm::of(&Conversion::time(unit, fraction_bits, epoch, scale)) {
        Some(TimeForm::Count(count)) => count,
        other => panic!("not a count: {other:?}"),
    }
}

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

/// CCSDS's recommended epoch, on TAI.
fn cuc(fine_bytes: u8) -> Count {
    count(
        TimeUnit::S,
        8 * fine_bytes,
        "1958-01-01T00:00:00Z",
        TimeScale::Tai,
    )
}

fn unix(unit: TimeUnit) -> Count {
    count(unit, 0, "1970-01-01T00:00:00Z", TimeScale::Utc)
}

#[test]
fn forms() {
    assert_eq!(TimeForm::of(&Conversion::time_text()), Some(TimeForm::Text));
    assert!(matches!(
        TimeForm::of(&Conversion::time(
            TimeUnit::Ms,
            0,
            "1970-01-01T00:00:00Z",
            TimeScale::Utc
        )),
        Some(TimeForm::Count(_))
    ));
    let partial = Conversion::Time {
        epoch: Some("1970-01-01T00:00:00Z".to_string()),
        scale: None,
        unit: Some(TimeUnit::S),
        fraction_bits: None,
    };
    assert_eq!(TimeForm::of(&partial), None);
    let text_with_bits = Conversion::Time {
        epoch: None,
        scale: None,
        unit: None,
        fraction_bits: Some(8),
    };
    assert_eq!(TimeForm::of(&text_with_bits), None);
    // An epoch in another spelling, and too many fraction bits.
    let offset = Conversion::time(TimeUnit::S, 0, "1970-01-01T01:00:00+01:00", TimeScale::Utc);
    assert_eq!(TimeForm::of(&offset), None);
    let wide = Conversion::time(TimeUnit::S, 65, "1970-01-01T00:00:00Z", TimeScale::Utc);
    assert_eq!(TimeForm::of(&wide), None);
    assert_eq!(TimeForm::of(&Conversion::linear(1.0, 0.0)), None);
}

#[test]
fn a_cuc_count_on_tai() {
    // 2000-01-01T00:00:00Z is 15,340 days after the TAI epoch, plus the 32
    // leap seconds TAI had gained by then.
    let seconds: i128 = 15_340 * 86_400 + 32;
    let at_2000 = at("2000-01-01T00:00:00Z");
    assert_eq!(cuc(0).instant_of_integer(seconds), Ok(at_2000));
    assert_eq!(cuc(2).instant_of_integer(seconds << 16), Ok(at_2000));
    assert_eq!(cuc(2).integer_of(at_2000), Some(seconds << 16));
    // A quarter second in two fine bytes, and the fraction of one fine
    // step that isn't a whole nanosecond, rounded down.
    assert_eq!(
        cuc(2).instant_of_integer((seconds << 16) + 0x4000),
        Ok(at("2000-01-01T00:00:00.25Z"))
    );
    assert_eq!(
        cuc(3).instant_of_integer((seconds << 24) + 1),
        Ok(at("2000-01-01T00:00:00.000000059Z"))
    );
}

#[test]
fn unix_counts() {
    assert_eq!(
        unix(TimeUnit::Ms).instant_of_integer(1_700_000_000_123),
        Ok(at("2023-11-14T22:13:20.123Z"))
    );
    assert_eq!(
        unix(TimeUnit::Ns).instant_of_integer(-1),
        Ok(at("1969-12-31T23:59:59.999999999Z"))
    );
    assert_eq!(
        unix(TimeUnit::S).instant_of_float(1.5),
        Ok(at("1970-01-01T00:00:01.5Z"))
    );
    assert_eq!(
        unix(TimeUnit::S).float_of(at("1970-01-01T00:00:01.5Z")),
        Some(1.5)
    );
}

#[test]
fn a_negative_count_rounds_down() {
    // Half a second, and one fine step of 2^-24 s (59.6 ns), before the
    // epoch.
    let half = count(TimeUnit::S, 1, "2000-01-01T00:00:00Z", TimeScale::Utc);
    assert_eq!(
        half.instant_of_integer(-1),
        Ok(at("1999-12-31T23:59:59.5Z"))
    );
    let fine = count(TimeUnit::S, 24, "2000-01-01T00:00:00Z", TimeScale::Utc);
    assert_eq!(
        fine.instant_of_integer(-1),
        Ok(at("1999-12-31T23:59:59.99999994Z"))
    );
}

/// A float count's nanoseconds round down, as event time's do: 1.75 and
/// -0.25 are exact doubles.
#[test]
fn a_float_count_rounds_down() {
    let nanos = unix(TimeUnit::Ns);
    assert_eq!(
        nanos.instant_of_float(1.75),
        Ok(at("1970-01-01T00:00:00.000000001Z"))
    );
    assert_eq!(
        nanos.instant_of_float(-0.25),
        Ok(at("1969-12-31T23:59:59.999999999Z"))
    );
}

#[test]
fn counts_that_are_no_instant() {
    let seconds = unix(TimeUnit::S);
    // Year 10000.
    assert_eq!(
        seconds.instant_of_integer(253_402_300_800),
        Err(NoInstant::OutOfRange)
    );
    assert_eq!(
        seconds.instant_of_integer(i128::from(u64::MAX)),
        Err(NoInstant::OutOfRange)
    );
    assert_eq!(
        seconds.instant_of_float(f64::NAN),
        Err(NoInstant::NonFinite)
    );
    assert_eq!(
        seconds.instant_of_float(f64::INFINITY),
        Err(NoInstant::NonFinite)
    );
    // Finite, but far past year 9999; and a count that overflows to
    // infinity in nanoseconds, which a conversion producing an infinity is.
    assert_eq!(seconds.instant_of_float(1e25), Err(NoInstant::OutOfRange));
    assert_eq!(seconds.instant_of_float(1e300), Err(NoInstant::NonFinite));
    assert_eq!(
        seconds.instant_of_float(f64::MAX),
        Err(NoInstant::NonFinite)
    );
}

#[test]
fn a_tai_count_in_a_leap_second() {
    // 2016-12-31T23:59:60 UTC, and half a second into it: held to the last
    // nanosecond before 2017, as an RFC 3339 leap second is.
    let tai = count(TimeUnit::Ms, 0, "1970-01-01T00:00:00Z", TimeScale::Tai);
    let new_year: i128 = 1_483_228_800;
    let leap = (new_year + 36) * 1000;
    let last = at("2016-12-31T23:59:59.999999999Z");
    assert_eq!(tai.instant_of_integer(leap), Ok(last));
    assert_eq!(tai.instant_of_integer(leap + 500), Ok(last));
    assert_eq!(
        tai.instant_of_integer(leap + 1000),
        Ok(at("2017-01-01T00:00:00Z"))
    );
}

#[test]
fn encoding_rounds_to_the_nearest_count() {
    let seconds = count(TimeUnit::S, 0, "2000-01-01T00:00:00Z", TimeScale::Utc);
    let cases = [
        ("2000-01-01T00:00:00.5Z", 1),
        ("2000-01-01T00:00:00.499999999Z", 0),
        ("1999-12-31T23:59:59.5Z", -1),
        ("1999-12-31T23:59:59.500000001Z", 0),
        ("2000-01-01T00:00:10.6Z", 11),
    ];
    for (text, expected) in cases {
        assert_eq!(seconds.integer_of(at(text)), Some(expected), "{text}");
    }
    // A sixteenth of a second in four fraction bits, and half a step.
    let sixteenths = count(TimeUnit::S, 4, "2000-01-01T00:00:00Z", TimeScale::Utc);
    assert_eq!(
        sixteenths.integer_of(at("2000-01-01T00:00:00.0625Z")),
        Some(1)
    );
    assert_eq!(
        sixteenths.integer_of(at("2000-01-01T00:00:00.03125Z")),
        Some(1)
    );
    assert_eq!(
        sixteenths.integer_of(at("2000-01-01T00:00:00.031249999Z")),
        Some(0)
    );
}

#[test]
fn a_count_past_i128_has_none() {
    let fine = count(TimeUnit::Ns, 64, "0001-01-01T00:00:00Z", TimeScale::Utc);
    assert_eq!(fine.integer_of(Timestamp::MAX), None);
    let coarse = count(TimeUnit::S, 64, "0001-01-01T00:00:00Z", TimeScale::Utc);
    assert!(coarse.integer_of(Timestamp::MAX).is_some());
}

#[test]
fn text() {
    assert_eq!(
        instant_of_text("2026-06-01T14:00:00.25+02:00"),
        Ok(at("2026-06-01T12:00:00.25Z"))
    );
    assert_eq!(
        instant_of_text("2016-12-31T23:59:60Z"),
        Ok(at("2016-12-31T23:59:59.999999999Z"))
    );
    assert_eq!(instant_of_text("yesterday"), Err(NoInstant::OutOfRange));
    assert_eq!(
        instant_of_text("10000-01-01T00:00:00Z"),
        Err(NoInstant::OutOfRange)
    );
}

fn any_scale() -> impl Strategy<Value = TimeScale> {
    prop_oneof![
        Just(TimeScale::Utc),
        Just(TimeScale::Tai),
        Just(TimeScale::Gps),
        Just(TimeScale::Tt),
    ]
}

/// A unit and fraction bits whose step is the unit itself, or at least
/// 2 ns: up to 8 bits of a microsecond (3.9 ns), 18 of a millisecond, 28
/// of a second.
fn steps_a_count_survives() -> impl Strategy<Value = (TimeUnit, u8)> {
    prop_oneof![
        Just((TimeUnit::Ns, 0)),
        (0_u8..=8).prop_map(|bits| (TimeUnit::Us, bits)),
        (0_u8..=18).prop_map(|bits| (TimeUnit::Ms, bits)),
        (0_u8..=28).prop_map(|bits| (TimeUnit::S, bits)),
    ]
}

fn any_unit() -> impl Strategy<Value = TimeUnit> {
    prop_oneof![
        Just(TimeUnit::S),
        Just(TimeUnit::Ms),
        Just(TimeUnit::Us),
        Just(TimeUnit::Ns),
    ]
}

proptest! {
    /// Encoding an instant and decoding its count lands within half a step
    /// of the count, and a nanosecond of rounding down, of it, on any
    /// scale: an instant next to a leap second rounds into it at most half
    /// a step, which UTC holds to the nanosecond before it.
    #[test]
    fn an_instant_survives_its_count(
        unit in any_unit(),
        fraction_bits in 0_u8..=32,
        scale in any_scale(),
        seconds in -2_000_000_000_i64..4_000_000_000,
        nanos in 0_u32..1_000_000_000,
    ) {
        let count = count(unit, fraction_bits, "1980-01-06T00:00:00Z", scale);
        let instant = Timestamp::new(seconds, nanos).unwrap();
        let n = count.integer_of(instant).unwrap();
        let back = count.instant_of_integer(n).unwrap();
        // Half a step, unit / 2^(fraction_bits + 1) ns, rounded up, and the
        // nanosecond decoding rounds down (encoding.md §3.1).
        let halves = 1_i128 << (fraction_bits + 1);
        let half_step = (unit_nanos(unit) + halves - 1) / halves;
        let off = (back.unix_nanos_wide() - instant.unix_nanos_wide()).abs();
        prop_assert!(off <= half_step + 1, "{instant} -> {n} -> {back}");
    }

    /// A count of whole units, or one whose step is at least 2 ns, decodes
    /// to an instant that encodes back to the same count, away from leap
    /// seconds.
    #[test]
    fn a_count_survives_its_instant(
        (unit, fraction_bits) in steps_a_count_survives(),
        n in -(1_i128 << 35)..(1_i128 << 35),
    ) {
        let count = count(unit, fraction_bits, "2000-01-01T00:00:00Z", TimeScale::Utc);
        let instant = count.instant_of_integer(n).unwrap();
        prop_assert_eq!(count.integer_of(instant), Some(n));
    }
}

#[test]
fn a_float_count_is_the_nearest_double() {
    // 123 ns is just over half of a double's step at 1.78e9 s, and 1 ns
    // past a quarter second is far less than one: converting the
    // nanoseconds to a double first would give 1780315200 and
    // 1780315200.2500002.
    let seconds = unix(TimeUnit::S);
    assert_eq!(
        seconds.float_of(at("2026-06-01T12:00:00.000000123Z")),
        Some(1_780_315_200.000_000_2)
    );
    assert_eq!(
        seconds.float_of(at("2026-06-01T12:00:00.250000001Z")),
        Some(1_780_315_200.25)
    );
    assert_eq!(
        unix(TimeUnit::Ms).float_of(at("1969-12-31T23:59:59.9995Z")),
        Some(-0.5)
    );
}
