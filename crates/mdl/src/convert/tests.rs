use proptest::prelude::*;

use super::*;

fn points(pairs: &[(f64, f64)]) -> Vec<Point> {
    pairs
        .iter()
        .map(|&(raw, value)| Point::new(raw, value))
        .collect()
}

fn table_of(pairs: &[(f64, f64)], interpolation: Interpolation, extrapolate: bool) -> Conversion {
    Conversion::Table {
        points: points(pairs),
        interpolation: Some(interpolation),
        extrapolate: Some(extrapolate),
    }
}

fn spline_of(pairs: &[(f64, f64)], extrapolate: bool) -> Conversion {
    Conversion::Spline {
        points: points(pairs),
        extrapolate: Some(extrapolate),
    }
}

const THERMISTOR: &[(f64, f64)] = &[(0.0, -40.0), (100.0, 0.0), (300.0, 60.0)];

#[test]
fn linear_and_polynomial_conversions() {
    let poly = Conversion::poly(vec![1.0, 2.0, 3.0]);
    // 1 + 2x + 3x^2 at x = 2.
    assert_eq!(convert(&poly, 2.0), Converted::Number(17.0));
    assert_eq!(
        convert(&Conversion::linear(0.5, -1.0), 4.0),
        Converted::Number(1.0)
    );
    assert_eq!(
        convert(&Conversion::states(Vec::new()), 1.0),
        Converted::NotNumeric
    );
}

#[test]
fn a_linear_table_draws_straight_lines_between_its_points() {
    let table = table_of(THERMISTOR, Interpolation::Linear, false);
    assert_eq!(convert(&table, 0.0), Converted::Number(-40.0));
    assert_eq!(convert(&table, 50.0), Converted::Number(-20.0));
    assert_eq!(convert(&table, 100.0), Converted::Number(0.0));
    assert_eq!(convert(&table, 200.0), Converted::Number(30.0));
    assert_eq!(convert(&table, 300.0), Converted::Number(60.0));
    assert_eq!(convert(&table, -1.0), Converted::Outside);
    assert_eq!(convert(&table, 300.5), Converted::Outside);
    // NaN is reported as not finite, not as outside.
    assert!(matches!(convert(&table, f64::NAN), Converted::Number(x) if x.is_nan()));
}

#[test]
fn an_extrapolating_table_extends_its_end_segments() {
    let table = table_of(THERMISTOR, Interpolation::Linear, true);
    assert_eq!(convert(&table, -100.0), Converted::Number(-80.0));
    assert_eq!(convert(&table, 400.0), Converted::Number(90.0));
}

#[test]
fn a_step_table_holds_each_value_until_the_next_point() {
    let table = table_of(THERMISTOR, Interpolation::Step, false);
    assert_eq!(convert(&table, 0.0), Converted::Number(-40.0));
    assert_eq!(convert(&table, 99.9), Converted::Number(-40.0));
    assert_eq!(convert(&table, 100.0), Converted::Number(0.0));
    assert_eq!(convert(&table, 299.0), Converted::Number(0.0));
    assert_eq!(convert(&table, 300.0), Converted::Number(60.0));
    assert_eq!(convert(&table, 301.0), Converted::Outside);
    let extended = table_of(THERMISTOR, Interpolation::Step, true);
    assert_eq!(convert(&extended, -5.0), Converted::Number(-40.0));
    assert_eq!(convert(&extended, 301.0), Converted::Number(60.0));
}

#[test]
fn a_natural_spline_passes_through_its_points_and_curves_between_them() {
    let spline = spline_of(&[(0.0, 0.0), (1.0, 1.0), (2.0, 0.0)], false);
    // The middle point's second derivative solves 4 m = 6 (-1 - 1): -3.
    assert_eq!(
        second_derivatives(&points(&[(0.0, 0.0), (1.0, 1.0), (2.0, 0.0)])),
        [0.0, -3.0, 0.0]
    );
    assert_eq!(convert(&spline, 0.0), Converted::Number(0.0));
    assert_eq!(convert(&spline, 1.0), Converted::Number(1.0));
    assert_eq!(convert(&spline, 2.0), Converted::Number(0.0));
    // (-3 * 0.5^3) / 6 + 0 + (1 + 3/6) * 0.5 = -0.0625 + 0.75.
    assert_eq!(convert(&spline, 0.5), Converted::Number(0.6875));
    assert_eq!(convert(&spline, 2.5), Converted::Outside);
    // Two points make a straight line.
    let two = spline_of(&[(0.0, 1.0), (4.0, 9.0)], false);
    assert_eq!(convert(&two, 1.0), Converted::Number(3.0));
}

#[test]
fn an_extrapolating_spline_goes_on_straight_at_its_end_slopes() {
    let spline = spline_of(&[(0.0, 0.0), (1.0, 1.0), (2.0, 0.0)], true);
    // End slopes: 1 - (1 * -3) / 6 = 1.5 at the start, -1 + (1 * -3) / 6 =
    // -1.5 at the end.
    assert_eq!(convert(&spline, -1.0), Converted::Number(-1.5));
    assert_eq!(convert(&spline, 3.0), Converted::Number(-1.5));
}

#[test]
fn only_monotonic_linear_tables_invert_exactly() {
    assert!(inverts_exactly(&Conversion::linear(2.0, 1.0)));
    assert!(inverts_exactly(&table_of(
        THERMISTOR,
        Interpolation::Linear,
        false
    )));
    let falling = table_of(&[(0.0, 10.0), (5.0, 0.0)], Interpolation::Linear, false);
    assert!(inverts_exactly(&falling));
    let peaked = table_of(
        &[(0.0, 0.0), (1.0, 5.0), (2.0, 0.0)],
        Interpolation::Linear,
        false,
    );
    assert!(!inverts_exactly(&peaked));
    assert!(!inverts_exactly(&table_of(
        THERMISTOR,
        Interpolation::Step,
        false
    )));
    assert!(!inverts_exactly(&spline_of(THERMISTOR, false)));
    assert!(!inverts_exactly(&Conversion::poly(vec![0.0, 1.0])));
}

#[test]
fn a_table_reads_backwards_from_value_to_raw() {
    let mut field = crate::ir::Field::new("t", crate::ir::ScalarType::Uint);
    field.conversion = Some(table_of(THERMISTOR, Interpolation::Linear, false));
    assert_eq!(inverse(&field, -20.0), Converted::Number(50.0));
    assert_eq!(inverse(&field, 30.0), Converted::Number(200.0));
    assert_eq!(inverse(&field, 61.0), Converted::Outside);
    field.conversion = Some(table_of(
        &[(0.0, 10.0), (5.0, 0.0)],
        Interpolation::Linear,
        false,
    ));
    assert_eq!(inverse(&field, 4.0), Converted::Number(3.0));
}

fn increasing_points() -> impl Strategy<Value = Vec<Point>> {
    proptest::collection::vec((0.1_f64..100.0, -1000.0_f64..1000.0), 2..12).prop_map(|steps| {
        let mut raw = -50.0;
        steps
            .into_iter()
            .map(|(step, value)| {
                raw += step;
                Point::new(raw, value)
            })
            .collect()
    })
}

/// A segment with the ends given, through `scale * x + offset`.
fn segment([min, above, max, below]: [Option<f64>; 4], scale: f64, offset: f64) -> Segment {
    Segment {
        min,
        above,
        max,
        below,
        conversion: Conversion::linear(scale, offset),
    }
}

#[test]
fn a_piecewise_conversion_is_its_segments_where_they_hold_the_value() {
    // Below 0, from 0 to below 100, 100 to 200, and above 300.
    let mut curve = segment([Some(0.0), None, None, Some(100.0)], 0.0, 0.0);
    curve.conversion = Conversion::poly(vec![1.0, 2.0, 3.0]);
    let piecewise = Conversion::piecewise(vec![
        segment([None, None, None, Some(0.0)], -1.0, 0.0),
        curve,
        segment([Some(100.0), None, Some(200.0), None], 1.0, 5.0),
        segment([None, Some(300.0), None, None], 2.0, 0.0),
    ]);
    let at = |x: f64| convert(&piecewise, x);
    assert_eq!(at(-4.0), Converted::Number(4.0));
    assert_eq!(at(-5e-324), Converted::Number(5e-324));
    // Both zeros are 0, which the second segment holds.
    assert_eq!(at(0.0), Converted::Number(1.0));
    assert_eq!(at(-0.0), Converted::Number(1.0));
    assert_eq!(at(2.0), Converted::Number(17.0));
    assert_eq!(
        at(100.0_f64.next_down()),
        convert(
            &Conversion::poly(vec![1.0, 2.0, 3.0]),
            100.0_f64.next_down()
        )
    );
    assert_eq!(at(100.0), Converted::Number(105.0));
    assert_eq!(at(200.0), Converted::Number(205.0));
    assert_eq!(at(200.0_f64.next_up()), Converted::Outside);
    assert_eq!(at(300.0), Converted::Outside);
    assert_eq!(at(301.0), Converted::Number(602.0));
    // Open ends go on to the infinities; NaN is reported as not finite.
    assert_eq!(at(f64::NEG_INFINITY), Converted::Number(f64::INFINITY));
    assert!(matches!(at(f64::NAN), Converted::Number(x) if x.is_nan()));
    assert!(!inverts_exactly(&piecewise));

    // With ends on both sides, anything past them is outside.
    let bounded =
        Conversion::piecewise(vec![segment([None, Some(1.0), Some(2.0), None], 1.0, 0.0)]);
    for outside in [1.0, 2.5, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(convert(&bounded, outside), Converted::Outside, "{outside}");
    }
    assert_eq!(convert(&bounded, 2.0), Converted::Number(2.0));
}

#[test]
fn a_gap_is_found_among_doubles_or_whole_numbers() {
    let segments = [
        segment([Some(0.0), None, Some(99.0), None], 1.0, 0.0),
        segment([Some(100.0), None, None, Some(200.0)], 1.0, 0.0),
        segment([Some(200.0), None, Some(300.0), None], 1.0, 0.0),
        segment([None, Some(300.0), Some(400.5), None], 1.0, 0.0),
    ];
    let gap = |low: f64, high: f64, whole: bool| first_gap(&segments, low, high, whole);
    // 99 to 100 holds doubles, but no whole number.
    assert_eq!(gap(0.0, 400.0, true), None);
    assert_eq!(gap(0.0, 400.0, false), Some(99.0_f64.next_up()));
    assert_eq!(gap(0.0, 99.0, false), None);
    // 200 and 300 are each in one segment or the other.
    assert_eq!(gap(100.0, 400.5, false), None);
    assert_eq!(gap(400.0, 401.0, true), Some(401.0));
    assert_eq!(gap(400.0, 401.0, false), Some(400.5_f64.next_up()));
    assert_eq!(gap(-1.0, 50.0, true), Some(-1.0));
    assert_eq!(gap(500.0, 600.0, true), Some(500.0));
    assert_eq!(first_gap(&[], 1.0, 1.0, false), Some(1.0));
    // An open end holds everything past the other.
    let open = [segment([None; 4], 1.0, 0.0)];
    assert_eq!(first_gap(&open, f64::MIN, f64::MAX, false), None);
    assert_eq!(first_gap(&open, 0.0, f64::INFINITY, true), None);
}

/// Segments in order, from sorted ends: each pair of neighbours bounds one
/// or is left as a gap, and each end is held by its segment or not.
fn ordered_segments() -> impl Strategy<Value = Vec<Segment>> {
    let step = (1_u8..20, any::<bool>(), any::<bool>(), 0_u8..4);
    proptest::collection::vec(step, 1..8).prop_map(|steps| {
        let mut at = -40.0;
        // Whether the segment before holds `at`.
        let mut held = false;
        let mut segments = Vec::new();
        for (index, (width, from, to, skip)) in steps.into_iter().enumerate() {
            let end = at + f64::from(width);
            if skip == 0 {
                (at, held) = (end, false);
                continue;
            }
            let from = from && !held;
            segments.push(segment(
                [
                    from.then_some(at),
                    (!from).then_some(at),
                    to.then_some(end),
                    (!to).then_some(end),
                ],
                0.0,
                index as f64,
            ));
            (at, held) = (end, to);
        }
        segments
    })
}

/// Whether a segment holds `x`, as `spec/decoding.md` §7.1 says it.
fn holds(segment: &Segment, x: f64) -> bool {
    segment.min.is_none_or(|min| min <= x)
        && segment.above.is_none_or(|above| above < x)
        && segment.max.is_none_or(|max| x <= max)
        && segment.below.is_none_or(|below| x < below)
}
proptest! {
    #[test]
    fn tables_and_splines_hit_every_point_exactly(points in increasing_points()) {
        let tables = [
            Conversion::Table { points: points.clone(), interpolation: None, extrapolate: None },
            Conversion::Table {
                points: points.clone(),
                interpolation: Some(Interpolation::Step),
                extrapolate: None,
            },
        ];
        for point in &points {
            for table in &tables {
                prop_assert_eq!(convert(table, point.raw), Converted::Number(point.value));
            }
        }
        let spline = Conversion::Spline { points: points.clone(), extrapolate: None };
        for point in &points {
            prop_assert_eq!(convert(&spline, point.raw), Converted::Number(point.value));
        }
    }

    #[test]
    fn a_linear_table_stays_between_its_neighbours(points in increasing_points(), t in 0.0_f64..1.0) {
        let table = Conversion::Table { points: points.clone(), interpolation: None, extrapolate: None };
        for pair in points.windows(2) {
            let x = pair[0].raw + t * (pair[1].raw - pair[0].raw);
            let value = convert(&table, x).number().unwrap();
            let (low, high) = (pair[0].value.min(pair[1].value), pair[0].value.max(pair[1].value));
            prop_assert!(low - 1e-9 <= value && value <= high + 1e-9);
        }
    }

    #[test]
    fn a_value_goes_through_the_one_segment_that_holds_it(
        segments in ordered_segments(),
        x in prop_oneof![(-45_i16..130).prop_map(f64::from), -45.0..130.0_f64],
    ) {
        let holding: Vec<&Segment> = segments.iter().filter(|s| holds(s, x)).collect();
        prop_assert!(holding.len() <= 1);
        let expected = holding.first().map_or(Converted::Outside, |s| convert(&s.conversion, x));
        prop_assert_eq!(convert(&Conversion::piecewise(segments), x), expected);
    }

    #[test]
    fn the_first_gap_is_the_first_whole_number_no_segment_holds(
        segments in ordered_segments(),
        low in -45_i16..130,
        span in 0_i16..60,
    ) {
        let high = low + span;
        let expected = (low..=high)
            .map(f64::from)
            .find(|x| !segments.iter().any(|s| holds(s, *x)));
        let found = first_gap(&segments, f64::from(low), f64::from(high), true);
        prop_assert_eq!(found, expected);
        // Among doubles, the first gap is no later, held by none, and the
        // double before it is held or below the range.
        match first_gap(&segments, f64::from(low), f64::from(high), false) {
            Some(gap) => {
                prop_assert!(expected.is_none_or(|whole| gap <= whole));
                prop_assert!(!segments.iter().any(|s| holds(s, gap)));
                let before = gap.next_down();
                prop_assert!(before < f64::from(low) || segments.iter().any(|s| holds(s, before)));
            }
            None => prop_assert_eq!(expected, None),
        }
    }
}
