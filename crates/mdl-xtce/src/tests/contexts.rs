//! Context calibrators as piecewise conversions.

use mdl::decode::{Quality, SampleValue};

use super::*;

/// A float parameter type `T` over an encoding holding these contexts and
/// `default` before them, as XTCE orders them.
fn calibrated(encoding: &str, default: &str, contexts: &str) -> String {
    let (name, attrs) = encoding.split_once(' ').unwrap();
    format!(
        r#"<FloatParameterType name="T"><{name} {attrs}>{default}<ContextCalibratorList>{contexts}</ContextCalibratorList></{name}></FloatParameterType>"#
    )
}

const UINT8: &str = r#"IntegerDataEncoding sizeInBits="8""#;
const INT16: &str = r#"IntegerDataEncoding sizeInBits="16" encoding="twosComplement""#;
const FLOAT64: &str = r#"FloatDataEncoding sizeInBits="64""#;

/// `offset + scale * x`, in an element of this name.
fn line(element: &str, offset: f64, scale: f64) -> String {
    format!(
        r#"<{element}><PolynomialCalibrator><Term coefficient="{offset}" exponent="0"/><Term coefficient="{scale}" exponent="1"/></PolynomialCalibrator></{element}>"#
    )
}

fn default(offset: f64, scale: f64) -> String {
    line("DefaultCalibrator", offset, scale)
}

/// A context holding for `matched`, calibrating by `offset + scale * x`.
fn context(matched: &str, offset: f64, scale: f64) -> String {
    format!(
        "<ContextCalibrator><ContextMatch>{matched}</ContextMatch>{}</ContextCalibrator>",
        line("Calibrator", offset, scale)
    )
}

/// The raw value of `X` compared.
fn raw(op: &str, value: &str) -> String {
    let op = op.replace('<', "&lt;").replace('>', "&gt;");
    format!(
        r#"<Comparison parameterRef="X" comparisonOperator="{op}" value="{value}" useCalibratedValue="false"/>"#
    )
}

fn both(comparisons: &[String]) -> String {
    format!("<ComparisonList>{}</ComparisonList>", comparisons.concat())
}

/// A document whose one packet is `X`, of type `T`.
fn x_of(ty: &str) -> String {
    doc(&telemetry(
        ty,
        &param("X", "T"),
        &container("P", &entry("X")),
    ))
}

/// `X`'s conversion.
fn conversion(ty: &str) -> Value {
    let bundle = bundle(&x_of(ty));
    let conversion = bundle["sets"][0]["packets"][0]["entries"][0]["conversion"].clone();
    let version = if conversion["kind"] == "piecewise" {
        "2.6"
    } else {
        "2.0"
    };
    assert_eq!(bundle["mdl_version"], version);
    conversion
}

fn linear(offset: f64, scale: f64) -> Value {
    json!({ "kind": "linear", "scale": scale, "offset": offset })
}

fn segment(ends: Value, conversion: Value) -> Value {
    let mut segment = ends;
    segment["conversion"] = conversion;
    segment
}

fn piecewise(segments: &[Value]) -> Value {
    json!({ "kind": "piecewise", "segments": segments })
}

#[test]
fn contexts_on_a_parameters_own_raw_value_are_a_piecewise_conversion() {
    // An integer field's ends are whole numbers, whichever way the context
    // says them; what no context holds goes through the default.
    let contexts = [
        context(&raw("<", "100"), 1.0, 2.0),
        context(&both(&[raw(">=", "100"), raw("<=", "150")]), 3.0, 4.0),
    ]
    .concat();
    let middle = segment(json!({ "min": 100.0, "max": 150.0 }), linear(3.0, 4.0));
    let first = segment(json!({ "max": 99.0 }), linear(1.0, 2.0));
    assert_eq!(
        conversion(&calibrated(UINT8, &default(5.0, 6.0), &contexts)),
        piecewise(&[
            first.clone(),
            middle.clone(),
            segment(json!({ "min": 151.0 }), linear(5.0, 6.0)),
        ])
    );
    // Without a default, what no context holds is in no segment.
    assert_eq!(
        conversion(&calibrated(UINT8, "", &contexts)),
        piecewise(&[first, middle])
    );
    // A float field's ends are as the context says them.
    assert_eq!(
        conversion(&calibrated(FLOAT64, &default(5.0, 6.0), &contexts)),
        piecewise(&[
            segment(json!({ "below": 100.0 }), linear(1.0, 2.0)),
            segment(json!({ "min": 100.0, "max": 150.0 }), linear(3.0, 4.0)),
            segment(json!({ "above": 150.0 }), linear(5.0, 6.0)),
        ])
    );
    let fractions = context(&both(&[raw(">", "-0.5"), raw("<", "1e1")]), 1.0, 2.0);
    assert_eq!(
        conversion(&calibrated(FLOAT64, "", &fractions)),
        piecewise(&[segment(
            json!({ "above": -0.5, "below": 10.0 }),
            linear(1.0, 2.0)
        )])
    );
    assert_eq!(
        conversion(&calibrated(INT16, "", &fractions)),
        piecewise(&[segment(json!({ "min": 0.0, "max": 9.0 }), linear(1.0, 2.0))])
    );
}

#[test]
fn the_first_context_that_holds_calibrates_the_value() {
    // The second takes 10 to 20 but 12 to 15, which the first has; the
    // third, all of which the others have, takes nothing.
    let contexts = [
        context(&both(&[raw(">=", "12"), raw("<=", "15")]), 1.0, 1.0),
        context(&both(&[raw(">=", "10"), raw("<=", "20")]), 2.0, 2.0),
        context(&raw("==", "13"), 3.0, 3.0),
    ]
    .concat();
    for (encoding, segments) in [
        (
            UINT8,
            [
                segment(json!({ "min": 10.0, "max": 11.0 }), linear(2.0, 2.0)),
                segment(json!({ "min": 12.0, "max": 15.0 }), linear(1.0, 1.0)),
                segment(json!({ "min": 16.0, "max": 20.0 }), linear(2.0, 2.0)),
            ],
        ),
        (
            FLOAT64,
            [
                segment(json!({ "min": 10.0, "below": 12.0 }), linear(2.0, 2.0)),
                segment(json!({ "min": 12.0, "max": 15.0 }), linear(1.0, 1.0)),
                segment(json!({ "above": 15.0, "max": 20.0 }), linear(2.0, 2.0)),
            ],
        ),
    ] {
        let (bundle, warnings) = warned(&x_of(&calibrated(encoding, "", &contexts)));
        assert_eq!(
            bundle["sets"][0]["packets"][0]["entries"][0]["conversion"],
            piecewise(&segments)
        );
        assert_eq!(
            warnings,
            [(
                "xtce.ignored".to_string(),
                "this context never applies: those before it match every value it does".to_string(),
            )]
        );
    }
}

/// A 32-bit float compares with the 32-bit float nearest the value, as
/// XTCE converts it to the parameter's type, so equality can hold.
#[test]
fn a_32_bit_float_compares_with_one() {
    let single = r#"FloatDataEncoding sizeInBits="32""#;
    let tenth = f64::from(0.1_f32);
    assert_eq!(
        conversion(&calibrated(
            single,
            &default(5.0, 6.0),
            &context(&raw("<=", "0.1"), 1.0, 2.0)
        )),
        piecewise(&[
            segment(json!({ "max": tenth }), linear(1.0, 2.0)),
            segment(json!({ "above": tenth }), linear(5.0, 6.0)),
        ])
    );
    let sets = family_sets(&x_of(&calibrated(
        single,
        &default(5.0, 6.0),
        &context(&raw("==", "0.1"), 1.0, 0.0),
    )));
    let ground = "2026-06-01T12:00:00Z".parse().unwrap();
    let payload = 0.1_f32.to_be_bytes();
    let decoded = sets
        .decode(
            &Message::new(Payload::Binary(&payload), ground),
            &sat_bindings(),
        )
        .unwrap();
    assert_eq!(
        decoded.engineering("X").unwrap().value,
        SampleValue::F64(1.0)
    );
    let past = calibrated(
        single,
        &default(5.0, 6.0),
        &context(&raw("<", "1e39"), 1.0, 2.0),
    );
    assert_eq!(
        one_problem(&x_of(&past)),
        (
            "xtce.unsupported".to_string(),
            "this comparison of X can't be imported: \"1e39\" isn't a finite 32-bit float"
                .to_string()
        )
    );
}

/// Contexts that meet at neighbouring floats leave the default nothing
/// between them.
#[test]
fn no_segment_is_written_between_neighbouring_floats() {
    let meeting = |encoding: &str, below: f64| {
        let contexts = [
            context(&raw("<=", &below.to_string()), 1.0, 2.0),
            context(&raw(">=", "100"), 3.0, 4.0),
        ]
        .concat();
        conversion(&calibrated(encoding, &default(5.0, 6.0), &contexts))
    };
    for (encoding, below) in [
        (FLOAT64, 100.0_f64.next_down()),
        (
            r#"FloatDataEncoding sizeInBits="32""#,
            f64::from(100.0_f32.next_down()),
        ),
    ] {
        assert_eq!(
            meeting(encoding, below),
            piecewise(&[
                segment(json!({ "max": below }), linear(1.0, 2.0)),
                segment(json!({ "min": 100.0 }), linear(3.0, 4.0)),
            ])
        );
    }
}

#[test]
fn a_context_may_be_any_expression_of_the_raw_value() {
    let condition = |op: &str, value: &str| {
        let op = op.replace('<', "&lt;").replace('>', "&gt;");
        format!(
            r#"<Condition><ParameterInstanceRef parameterRef="X" useCalibratedValue="false"/><ComparisonOperator>{op}</ComparisonOperator><Value>{value}</Value></Condition>"#
        )
    };
    let either = format!(
        "<BooleanExpression><ORedConditions><ANDedConditions>{}{}</ANDedConditions>{}</ORedConditions></BooleanExpression>",
        condition(">", "3"),
        condition("<", "6"),
        condition(">=", "0b11001000"),
    );
    assert_eq!(
        conversion(&calibrated(UINT8, "", &context(&either, 1.0, 2.0))),
        piecewise(&[
            segment(json!({ "min": 4.0, "max": 5.0 }), linear(1.0, 2.0)),
            segment(json!({ "min": 200.0 }), linear(1.0, 2.0)),
        ])
    );
    // All but one value, which the default has.
    assert_eq!(
        conversion(&calibrated(
            FLOAT64,
            &default(5.0, 6.0),
            &context(&raw("!=", "7"), 1.0, 2.0)
        )),
        piecewise(&[
            segment(json!({ "below": 7.0 }), linear(1.0, 2.0)),
            segment(json!({ "min": 7.0, "max": 7.0 }), linear(5.0, 6.0)),
            segment(json!({ "above": 7.0 }), linear(1.0, 2.0)),
        ])
    );
}

#[test]
fn values_the_field_never_holds_have_no_segment() {
    // The default would have only values below 0 and past 255.
    let whole = context(&both(&[raw(">=", "0"), raw("<=", "255")]), 1.0, 2.0);
    assert_eq!(
        conversion(&calibrated(UINT8, &default(5.0, 6.0), &whole)),
        piecewise(&[segment(
            json!({ "min": 0.0, "max": 255.0 }),
            linear(1.0, 2.0)
        )])
    );
    // Where the default has values on both sides, only those it can hold.
    let low = context(&both(&[raw(">=", "0"), raw("<=", "9")]), 1.0, 2.0);
    assert_eq!(
        conversion(&calibrated(UINT8, &default(5.0, 6.0), &low)),
        piecewise(&[
            segment(json!({ "min": 0.0, "max": 9.0 }), linear(1.0, 2.0)),
            segment(json!({ "min": 10.0 }), linear(5.0, 6.0)),
        ])
    );
    // Nor is there one between two whole numbers.
    let halves = [
        context(&raw("<=", "99"), 1.0, 2.0),
        context(&raw(">=", "100"), 3.0, 4.0),
    ]
    .concat();
    assert_eq!(
        conversion(&calibrated(UINT8, &default(5.0, 6.0), &halves)),
        piecewise(&[
            segment(json!({ "max": 99.0 }), linear(1.0, 2.0)),
            segment(json!({ "min": 100.0 }), linear(3.0, 4.0)),
        ])
    );
    // Every value through one calibrator is that calibrator's conversion.
    // An ordering may name a number past the field.
    assert_eq!(
        conversion(&calibrated(
            UINT8,
            &default(5.0, 6.0),
            &context(&both(&[raw(">=", "200"), raw("<", "0x100")]), 1.0, 2.0)
        )),
        piecewise(&[
            segment(json!({ "max": 199.0 }), linear(5.0, 6.0)),
            segment(json!({ "min": 200.0, "max": 255.0 }), linear(1.0, 2.0)),
        ])
    );
    let all = format!(
        "<BooleanExpression><ORedConditions>{}{}</ORedConditions></BooleanExpression>",
        r#"<Condition><ParameterInstanceRef parameterRef="X" useCalibratedValue="false"/><ComparisonOperator>&lt;</ComparisonOperator><Value>5</Value></Condition>"#,
        r#"<Condition><ParameterInstanceRef parameterRef="X" useCalibratedValue="false"/><ComparisonOperator>&gt;=</ComparisonOperator><Value>5</Value></Condition>"#,
    );
    assert_eq!(
        conversion(&calibrated(
            UINT8,
            &default(5.0, 6.0),
            &context(&all, 1.0, 2.0)
        )),
        linear(1.0, 2.0)
    );
}

#[test]
fn a_default_spline_stands_only_where_nothing_goes_through_it() {
    let spline = r#"<DefaultCalibrator><SplineCalibrator><SplinePoint raw="0" calibrated="0"/><SplinePoint raw="9" calibrated="1"/></SplineCalibrator></DefaultCalibrator>"#;
    let message = "a spline calibrator with context calibrators isn't supported: each part of an \
                   MDL piecewise conversion is a polynomial";
    let some = context(&raw("<", "100"), 1.0, 2.0);
    assert_eq!(
        one_problem(&x_of(&calibrated(UINT8, spline, &some))),
        ("xtce.unsupported".to_string(), message.to_string())
    );
    let every = context(&raw("<=", "255"), 1.0, 2.0);
    assert_eq!(
        conversion(&calibrated(UINT8, spline, &every)),
        piecewise(&[segment(json!({ "max": 255.0 }), linear(1.0, 2.0))])
    );
    let in_context = some.replace(
        &line("Calibrator", 1.0, 2.0),
        &spline.replace("DefaultCalibrator", "Calibrator"),
    );
    assert_ne!(in_context, some);
    assert_eq!(
        one_problem(&x_of(&calibrated(UINT8, "", &in_context))),
        ("xtce.unsupported".to_string(), message.to_string())
    );
}

#[test]
fn a_context_mdl_cant_say_is_an_error() {
    let one = |contexts: &str, code: &str, message: &str| {
        assert_eq!(
            one_problem(&x_of(&calibrated(INT16, &default(0.0, 1.0), contexts))),
            (code.to_string(), message.to_string())
        );
    };
    one(
        "",
        "xtce.invalid",
        "a ContextCalibratorList holds ContextCalibrators",
    );
    one(
        &context(
            &raw("<", "5").replace(r#" useCalibratedValue="false""#, ""),
            1.0,
            2.0,
        ),
        "xtce.unsupported",
        "this compares X's calibrated value, which the calibrator it chooses works out: MDL \
         compares its raw value (useCalibratedValue=\"false\")",
    );
    one(
        &context(&raw("<", "warm"), 1.0, 2.0),
        "xtce.unsupported",
        "this comparison of X can't be imported: \"warm\" isn't a finite number",
    );
    one(
        &context(&raw("<", "9007199254740992"), 1.0, 2.0),
        "xtce.unsupported",
        "this comparison of X can't be imported: 9007199254740992 is past ±(2^53 - 1), where a \
         conversion reads an integer as the nearest double",
    );
    // XTCE cuts an integer to the field's size, so one past it would be
    // another: 0xFFFF is -1 here, and 40000 is -25536.
    for (op, value) in [
        ("==", "0xFFFF"),
        ("!=", "0xFFFF"),
        ("<", "0xFFFF"),
        (">", "-0b11111111111111111"),
        ("==", "40000"),
        ("!=", "-32769"),
        ("==", "7.5"),
    ] {
        one(
            &context(&raw(op, value), 1.0, 2.0),
            "xtce.unsupported",
            &format!(
                "this comparison of X can't be imported: it holds -32768 to 32767, so it's never \
                 {value}"
            ),
        );
    }
    // A context no value of the field matches is a mistake.
    let never = "/Sat/X holds -32768 to 32767, so this context never matches";
    one(
        &context(&both(&[raw("<", "5"), raw(">", "10")]), 1.0, 2.0),
        "xtce.invalid",
        never,
    );
    one(
        &context(&raw("<", "-40000"), 1.0, 2.0),
        "xtce.invalid",
        never,
    );
    one(
        &context(&raw("~", "5"), 1.0, 2.0),
        "xtce.invalid",
        "\"~\" isn't a comparison operator",
    );
    one(
        &context(&raw("<", "5").replace("\"X\"", "\"Nowhere\""), 1.0, 2.0),
        "xtce.reference",
        "Nowhere names no parameter that /Sat can see",
    );
    one(
        &context(r#"<CustomAlgorithm name="a"/>"#, 1.0, 2.0),
        "xtce.unsupported",
        "a calibrator chosen by an algorithm isn't supported",
    );
    one(
        &format!(
            "<ContextCalibrator><ContextMatch>{}</ContextMatch></ContextCalibrator>",
            raw("<", "5")
        ),
        "xtce.invalid",
        "a ContextCalibrator has a ContextMatch and a Calibrator",
    );
    for (encoding, is) in [
        (FLOAT64, "64"),
        (r#"FloatDataEncoding sizeInBits="32""#, "32"),
    ] {
        let never = context(&both(&[raw("<", "5"), raw(">=", "5")]), 1.0, 2.0);
        assert_eq!(
            one_problem(&x_of(&calibrated(encoding, &default(0.0, 1.0), &never))),
            (
                "xtce.invalid".to_string(),
                format!("/Sat/X is a {is}-bit float, so this context never matches")
            )
        );
    }
}

/// The contexts name a parameter, and a type doesn't know whose it is: one
/// that two parameters have chooses by one of them, which MDL can't say
/// for the other.
#[test]
fn a_context_reads_the_parameter_that_has_the_type() {
    let ty = calibrated(UINT8, "", &context(&raw("<", "5"), 1.0, 2.0));
    let two = doc(&telemetry(
        &ty,
        &format!("{}{}", param("X", "T"), param("Y", "T")),
        &container("P", &format!("{}{}", entry("X"), entry("Y"))),
    ));
    assert_eq!(
        one_problem(&two),
        (
            "xtce.unsupported".to_string(),
            "a calibrator of /Sat/Y chosen by X isn't supported: MDL chooses one by the \
             parameter's own raw value"
                .to_string()
        )
    );
    // An aggregate's member and an array's element aren't parameters.
    let inside = "context calibrators of an aggregate's member or an array's element aren't \
                  supported: MDL reads them for a parameter that is one value";
    let aggregate = r#"<AggregateParameterType name="A"><MemberList><Member name="m" typeRef="T"/></MemberList></AggregateParameterType>"#;
    let array = r#"<ArrayParameterType name="A" arrayTypeRef="T"><DimensionList><Dimension><StartingIndex><FixedValue>0</FixedValue></StartingIndex><EndingIndex><FixedValue>2</FixedValue></EndingIndex></Dimension></DimensionList></ArrayParameterType>"#;
    for (holder, entry) in [
        (aggregate, entry("X")),
        (
            array,
            r#"<ArrayParameterRefEntry parameterRef="X"/>"#.to_string(),
        ),
    ] {
        let text = doc(&telemetry(
            &format!("{ty}{holder}"),
            &param("X", "A"),
            &container("P", &entry),
        ));
        assert_eq!(
            one_problem(&text),
            ("xtce.unsupported".to_string(), inside.to_string())
        );
    }
}

/// Types MDL gives no calibration refuse contexts as they do a default
/// calibrator, and times and arguments, whose calibration isn't a
/// FloatParameterType's, say where contexts are read.
#[test]
fn only_a_float_parameter_types_contexts_are_read() {
    let list = format!(
        "<ContextCalibratorList>{}</ContextCalibratorList>",
        context(&raw("<", "5"), 1.0, 2.0)
    );
    let encoding = format!(r#"<IntegerDataEncoding sizeInBits="8">{list}</IntegerDataEncoding>"#);
    let elsewhere = |what: &str| {
        format!(
            "context calibrators (a calibration chosen by a condition) in {what} aren't \
             supported: MDL reads them in a FloatParameterType"
        )
    };
    for (ty, message) in [
        (
            format!(r#"<IntegerParameterType name="T">{encoding}</IntegerParameterType>"#),
            "an integer type with a calibrator: MDL's calibrations give floats, so the value \
             would change; make it a FloatParameterType"
                .to_string(),
        ),
        (
            format!(
                r#"<EnumeratedParameterType name="T">{encoding}<EnumerationList><Enumeration value="1" label="ON"/></EnumerationList></EnumeratedParameterType>"#
            ),
            "an enumerated type with a calibrator isn't supported".to_string(),
        ),
        (
            format!(r#"<BooleanParameterType name="T">{encoding}</BooleanParameterType>"#),
            "a boolean type with a calibrator isn't supported".to_string(),
        ),
        (
            format!(
                r#"<RelativeTimeParameterType name="T"><Encoding units="seconds">{encoding}</Encoding></RelativeTimeParameterType>"#
            ),
            elsewhere("a relative time type"),
        ),
        (
            format!(
                r#"<AbsoluteTimeParameterType name="T"><Encoding units="seconds">{encoding}</Encoding><ReferenceTime><Epoch>TAI</Epoch></ReferenceTime></AbsoluteTimeParameterType>"#
            ),
            elsewhere("an absolute time type"),
        ),
    ] {
        assert_eq!(
            one_error(&x_of(&ty)),
            ("xtce.unsupported".to_string(), message),
            "{ty}"
        );
    }
    let argument = doc(r#"<CommandMetaData><ArgumentTypeSet/><MetaCommandSet><MetaCommand name="C"><ArgumentList><Argument name="a" argumentTypeRef="T"/></ArgumentList><CommandContainer name="CC"><EntryList><ArgumentRefEntry argumentRef="a"/></EntryList></CommandContainer></MetaCommand></MetaCommandSet></CommandMetaData>"#)
    .replace(
        "<ArgumentTypeSet/>",
        &format!(
            r#"<ArgumentTypeSet><FloatArgumentType name="T">{encoding}</FloatArgumentType></ArgumentTypeSet>"#
        ),
    );
    assert_eq!(
        one_error(&argument),
        (
            "xtce.unsupported".to_string(),
            elsewhere("an argument type")
        )
    );
}

/// One comparison of `X`'s raw value: its operator and its value's
/// quarters.
#[derive(Debug, Clone)]
struct Test {
    op: &'static str,
    quarters: i32,
}

impl Test {
    fn value(&self) -> f64 {
        f64::from(self.quarters) / 4.0
    }

    fn holds(&self, x: f64) -> bool {
        let value = self.value();
        match self.op {
            "==" => x == value,
            "!=" => x != value,
            "<" => x < value,
            "<=" => x <= value,
            ">" => x > value,
            _ => x >= value,
        }
    }

    fn written(&self) -> String {
        raw(self.op, &self.value().to_string())
    }

    fn condition(&self) -> String {
        let op = self.op.replace('<', "&lt;").replace('>', "&gt;");
        format!(
            r#"<Condition><ParameterInstanceRef parameterRef="X" useCalibratedValue="false"/><ComparisonOperator>{op}</ComparisonOperator><Value>{}</Value></Condition>"#,
            self.value()
        )
    }
}

/// A context's condition: comparisons, ANDed or ORed.
fn contexts() -> impl Strategy<Value = Vec<(Vec<Test>, bool)>> {
    let op = prop::sample::select(&["==", "!=", "<", "<=", ">", ">="][..]);
    let test = (op, -80..1100_i32).prop_map(|(op, quarters)| Test { op, quarters });
    prop::collection::vec((prop::collection::vec(test, 1..4), any::<bool>()), 1..5)
}

proptest! {
    /// Decoding gives each raw value what XTCE's rule does: the first
    /// context that holds calibrates it, else the default, else nothing.
    #[test]
    fn decoding_calibrates_by_the_first_context_that_holds(
        contexts in contexts(),
        with_default in any::<bool>(),
        float in any::<bool>(),
    ) {
        let written: String = contexts
            .iter()
            .enumerate()
            .map(|(index, (tests, any))| {
                let matched = if *any {
                    let conditions: String = tests.iter().map(Test::condition).collect();
                    // An OR of one is written as that one.
                    if tests.len() == 1 {
                        format!("<BooleanExpression>{conditions}</BooleanExpression>")
                    } else {
                        format!("<BooleanExpression><ORedConditions>{conditions}</ORedConditions></BooleanExpression>")
                    }
                } else {
                    both(&tests.iter().map(Test::written).collect::<Vec<_>>())
                };
                // Each context's formula gives its own value for any x.
                context(&matched, 1000.0 * (index + 1) as f64, 1.0)
            })
            .collect();
        let default = if with_default { default(-1000.0, 1.0) } else { String::new() };
        let ty = calibrated(if float { FLOAT64 } else { UINT8 }, &default, &written);
        let expected = |x: f64| {
            let held = contexts.iter().position(|(tests, any)| {
                if *any {
                    tests.iter().any(|test| test.holds(x))
                } else {
                    tests.iter().all(|test| test.holds(x))
                }
            });
            match held {
                Some(index) => Some(1000.0 * (index + 1) as f64 + x),
                None => with_default.then_some(x - 1000.0),
            }
        };
        // At each value compared, beside it, and far from all of them.
        let mut values = vec![0.0, 255.0];
        for test in contexts.iter().flat_map(|(tests, _)| tests) {
            values.extend([-1.0, -0.125, 0.0, 0.125, 1.0].map(|by| test.value() + by));
        }
        if float {
            values.extend([-1e9, 1e9]);
        } else {
            values = values.iter().map(|x| x.round().clamp(0.0, 255.0)).collect();
        }
        // Values the field holds: all an integer field's, or enough of a
        // float's that one is in every set of them not empty.
        let held: Vec<f64> = if float {
            values.clone()
        } else {
            (0..=255).map(f64::from).collect()
        };
        let matches = |(tests, any): &(Vec<Test>, bool), x: f64| {
            if *any {
                tests.iter().any(|test| test.holds(x))
            } else {
                tests.iter().all(|test| test.holds(x))
            }
        };
        let never_equal = |test: &Test| {
            !float && matches!(test.op, "==" | "!=") && !held.contains(&test.value())
        };
        let refused = contexts.iter().any(|context| {
            context.0.iter().any(never_equal) || !held.iter().any(|x| matches(context, *x))
        });
        if refused {
            prop_assert!(import_all(&[("sat.xml", &x_of(&ty))]).1.is_err());
            return Ok(());
        }
        // A context that those before it leave nothing is a warning.
        let unused = (1..contexts.len())
            .filter(|&index| {
                held.iter().all(|x| {
                    !matches(&contexts[index], *x)
                        || contexts[..index].iter().any(|before| matches(before, *x))
                })
            })
            .count();
        let (sets, warnings) = family_sets_warned(&x_of(&ty));
        prop_assert_eq!(warnings.len(), unused, "{:?}", warnings);
        let ground = "2026-06-01T12:00:00Z".parse().unwrap();
        for x in values {
            let payload = if float { x.to_be_bytes().to_vec() } else { vec![x as u8] };
            let decoded = sets
                .decode(&Message::new(Payload::Binary(&payload), ground), &sat_bindings())
                .unwrap();
            let given = decoded.engineering("X").unwrap();
            match expected(x) {
                Some(value) => prop_assert_eq!(
                    (given.value, given.quality),
                    (SampleValue::F64(value), Quality::Good),
                    "{}", x
                ),
                None => prop_assert_eq!(given.quality, Quality::OutOfCalibration, "{}", x),
            }
        }
    }
}
