use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::*;
use crate::canonical::to_canonical_string;

/// A bundle that uses every IR shape at least once, written in normal form
/// (optional values omitted rather than null, empty collections omitted).
/// The fixture doubles as a reference document for other implementations.
const FULL_BUNDLE: &str = include_str!("../../tests/fixtures/full_bundle.json");

#[test]
fn an_encoding_displays_as_families_spell_it() {
    for encoding in [Encoding::Binary, Encoding::Json] {
        // No fallback, so a new encoding doesn't compile until it's here.
        let spelling = match encoding {
            Encoding::Binary => "binary",
            Encoding::Json => "json",
        };
        assert_eq!(encoding.to_string(), spelling);
        assert_eq!(serde_json::to_value(encoding).unwrap(), json!(spelling));
    }
}

fn canonical<T: Serialize>(value: &T) -> String {
    to_canonical_string(&serde_json::to_value(value).unwrap()).unwrap()
}

fn rejects<T: DeserializeOwned + fmt::Debug>(value: Value) -> String {
    match serde_json::from_value::<T>(value) {
        Ok(parsed) => panic!("expected an error, parsed {parsed:?}"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn a_bundle_round_trips_to_the_same_canonical_text() {
    let input: Value = serde_json::from_str(FULL_BUNDLE).unwrap();
    let bundle: Bundle = serde_json::from_value(input.clone()).unwrap();
    // Compared as canonical text, the form identity is defined over:
    // serde_json's own equality would call `0` and `0.0` different.
    assert_eq!(canonical(&bundle), to_canonical_string(&input).unwrap());
}

#[test]
fn a_list_argument_says_how_many_values_it_takes() {
    let mut argument = Argument::new("lat", ParamType::F64);
    argument.list = Some(ListBounds::new(Some(1), Some(4)));
    let text = canonical(&argument);
    assert_eq!(
        text,
        r#"{"list":{"max":4,"min":1},"name":"lat","type":"f64"}"#
    );
    let back: Argument = serde_json::from_str(&text).unwrap();
    assert_eq!(back, argument);
    // Open ends are left out; an argument without a list has none.
    argument.list = Some(ListBounds::default());
    assert_eq!(
        canonical(&argument),
        r#"{"list":{},"name":"lat","type":"f64"}"#
    );
    argument.list = None;
    assert_eq!(canonical(&argument), r#"{"name":"lat","type":"f64"}"#);
    assert!(
        rejects::<Argument>(json!({ "name": "a", "type": "f64", "list": { "most": 2 } }))
            .contains("unknown field")
    );
}

#[test]
fn absent_values_are_omitted_not_written_as_null() {
    let mut field = Field::new("bus_mv", ScalarType::Uint);
    field.size_bits = Some(16);
    assert_eq!(
        serde_json::to_value(Entry::Field(field)).unwrap(),
        json!({ "kind": "field", "name": "bus_mv", "type": "uint", "size_bits": 16 })
    );
    assert_eq!(
        serde_json::to_value(Bundle::new(Catalog::default())).unwrap(),
        json!({ "mdl_version": IrVersion::CURRENT.to_string(), "catalog": {} })
    );
    assert_eq!(
        serde_json::to_value(Count::remaining()).unwrap(),
        json!({ "kind": "remaining" })
    );
}

#[test]
fn readers_accept_null_for_absent_values_and_empty_collections() {
    let entry: Entry = serde_json::from_value(json!({
        "kind": "field", "name": "x", "type": "uint", "size_bits": 8,
        "unit": null, "canonical": null, "when": null, "invalid": null
    }))
    .unwrap();
    let Entry::Field(field) = entry else {
        panic!("expected a field");
    };
    assert_eq!(field.unit, None);
    assert!(field.invalid.is_empty());

    let bundle: Bundle = serde_json::from_value(json!({
        "mdl_version": IrVersion::CURRENT.to_string(), "catalog": { "params": null },
        "families": null, "sets": null
    }))
    .unwrap();
    assert_eq!(bundle, Bundle::new(Catalog::default()));
}

#[test]
fn non_finite_numbers_are_refused_when_writing() {
    let limits = Limits {
        red_high: Some(f64::NAN),
        ..Limits::default()
    };
    let error = serde_json::to_value(limits).unwrap_err().to_string();
    assert!(error.contains("must be finite"), "{error}");
    for conversion in [
        Conversion::linear(f64::INFINITY, 0.0),
        Conversion::poly(vec![0.0, f64::NEG_INFINITY]),
    ] {
        let error = serde_json::to_value(conversion).unwrap_err().to_string();
        assert!(error.contains("must be finite"), "{error}");
    }
    let mut array = ArrayEntry::new("a", Element::struct_type("t"));
    array.sample_interval_ms = Some(f64::NAN);
    assert!(serde_json::to_value(Entry::Array(array)).is_err());
}

/// Every struct, every struct variant, every newtype variant and every
/// empty-struct variant rejects a field it doesn't know.
#[test]
fn unknown_fields_are_rejected_everywhere() {
    let digest = "a".repeat(64);
    let mut failures = Vec::new();
    let mut check = |what: &str, error: String| {
        if !error.contains("unknown field") {
            failures.push(format!("{what}: {error}"));
        }
    };

    check(
        "bundle",
        rejects::<Bundle>(json!({ "mdl_version": "2.0", "catalog": {}, "x": 1 })),
    );
    check(
        "catalog command",
        rejects::<Catalog>(json!({ "commands": { "eps.go": { "argz": [] } } })),
    );
    check(
        "param",
        rejects::<Param>(json!({ "type": "f64", "units": "V" })),
    );
    check("limits", rejects::<Limits>(json!({ "red": 1.0 })));
    check(
        "artifact catalog",
        rejects::<Artifact>(
            json!({ "artifact": "catalog", "mdl_version": "2.0", "catalog": {}, "x": 1 }),
        ),
    );
    check(
        "artifact family",
        rejects::<Artifact>(json!({ "artifact": "family", "mdl_version": "2.0", "x": 1,
            "family": { "name": "f", "encoding": "json", "alias": { "kind": "path", "pointer": "/a" } } })),
    );
    check(
        "artifact set",
        rejects::<Artifact>(json!({ "artifact": "set", "mdl_version": "2.0", "x": 1,
            "catalog": digest, "family": digest, "set": { "name": "s", "family": "f" } })),
    );
    check(
        "family",
        rejects::<Family>(json!({ "name": "f", "encoding": "json", "endian": "big",
            "alias": { "kind": "path", "pointer": "/a" } })),
    );
    for locator in [
        json!({ "kind": "bits", "offset_bits": 0, "size_bits": 8, "signed": true }),
        json!({ "kind": "metadata", "name": "sysid", "x": 1 }),
        json!({ "kind": "path", "pointer": "/a", "x": 1 }),
        json!({ "kind": "fixed", "value": "a", "x": 1 }),
    ] {
        check("locator", rejects::<Locator>(locator));
    }
    check(
        "set",
        rejects::<Set>(json!({ "name": "s", "family": "f", "aliases": {} })),
    );
    for time in [
        json!({ "kind": "cuc", "offset_bits": 0, "coarse_bytes": 4, "fine_bytes": 2,
                "epoch": "2000-01-01T00:00:00Z", "scale": "tai", "leap": true }),
        json!({ "kind": "elapsed", "unit": "s", "epoch": "1970-01-01T00:00:00Z",
                "scale": "utc", "x": 1 }),
        json!({ "kind": "gps", "unit": "ms", "week_field": "w", "rollover": 1024 }),
        json!({ "kind": "iso8601", "pointer": "/t", "x": 1 }),
        json!({ "kind": "boot", "unit": "ms", "x": 1, "correlate":
                { "packet": "p", "clock_field": "u", "clock_unit": "us",
                  "epoch": "1970-01-01T00:00:00Z", "scale": "utc", "boot_field": "b" } }),
    ] {
        check("time", rejects::<Time>(time));
    }
    check(
        "correlate",
        rejects::<Correlate>(
            json!({ "packet": "p", "clock_field": "u", "clock_unit": "us",
            "epoch": "1970-01-01T00:00:00Z", "scale": "utc", "boot_field": "b", "x": 1 }),
        ),
    );
    check(
        "packet",
        rejects::<Packet>(json!({ "name": "p", "length_bytes": 4 })),
    );
    check(
        "length exact",
        rejects::<Length>(json!({ "kind": "exact", "bytes": 4, "x": 1 })),
    );
    check(
        "length at_least",
        rejects::<Length>(json!({ "kind": "at_least", "bytes": 4, "x": 1 })),
    );
    check(
        "length field",
        rejects::<Length>(json!({ "kind": "field", "field": "len", "bytes": 4 })),
    );
    check(
        "command packet",
        rejects::<CommandPacket>(json!({ "name": "c", "canonical": "c", "length_bytes": 4 })),
    );
    check(
        "struct type",
        rejects::<StructType>(json!({ "entries": [], "x": 1 })),
    );
    for entry in [
        json!({ "kind": "field", "name": "x", "type": "uint", "size_bits": 8, "scale": 2 }),
        json!({ "kind": "padding", "size_bits": 3, "fill": 0 }),
        json!({ "kind": "struct", "name": "s", "struct": "t", "at": 0 }),
        json!({ "kind": "array", "name": "a", "element": { "kind": "struct", "name": "t" }, "x": 1 }),
        json!({ "kind": "array", "name": "a",
                "element": { "kind": "scalar", "type": "uint", "bits": 8 } }),
        json!({ "kind": "array", "name": "a",
                "element": { "kind": "struct", "name": "t", "x": 1 } }),
        json!({ "kind": "array", "name": "a",
                "element": { "kind": "array", "x": 1,
                             "element": { "kind": "struct", "name": "t" } } }),
    ] {
        check("entry", rejects::<Entry>(entry));
    }
    for count in [
        json!({ "kind": "fixed", "count": 2, "x": 1 }),
        json!({ "kind": "field", "field": "n", "x": 1 }),
        json!({ "kind": "remaining", "count": 7 }),
    ] {
        check("count", rejects::<Count>(count));
    }
    for length in [
        json!({ "kind": "fixed", "bytes": 4, "pad": 0 }),
        json!({ "kind": "fixed", "bytes": 4, "leading_size_bits": 8, "x": 1 }),
        json!({ "kind": "field", "field": "n", "x": 1 }),
        json!({ "kind": "field", "field": "n", "terminator": 0, "x": 1 }),
        // The field's keys are beside `kind`, as a count's are.
        json!({ "kind": "field", "from": { "field": "n" } }),
        json!({ "kind": "terminator", "byte": 0, "x": 1 }),
        json!({ "kind": "remaining", "byte": 0 }),
    ] {
        check("byte length", rejects::<ByteLength>(length));
    }
    for condition in [
        json!({ "kind": "compare", "field": "f", "op": "eq", "value": 1, "mask": 3 }),
        json!({ "kind": "in", "field": "f", "values": [1], "x": 1 }),
        json!({ "kind": "all", "conditions": [], "x": 1 }),
        json!({ "kind": "any", "conditions": [], "x": 1 }),
        json!({ "kind": "not", "condition": { "kind": "all", "conditions": [] }, "x": 1 }),
    ] {
        check("condition", rejects::<Condition>(condition));
    }
    for conversion in [
        json!({ "kind": "linear", "scale": 1.0, "offset": 0.0, "unit": "V" }),
        json!({ "kind": "poly", "coefficients": [1.0], "x": 1 }),
        json!({ "kind": "states", "states": [], "x": 1 }),
        json!({ "kind": "table", "points": [], "order": 1 }),
        json!({ "kind": "spline", "points": [], "interpolation": "step" }),
        json!({ "kind": "table", "points": [{ "raw": 0, "value": 1, "x": 1 }] }),
    ] {
        check("conversion", rejects::<Conversion>(conversion));
    }
    check(
        "checksum entry",
        rejects::<Entry>(json!({ "kind": "checksum", "name": "c", "to_bits": 8,
            "algorithm": { "kind": "xor" } })),
    );
    for algorithm in [
        json!({ "kind": "crc", "width": 16, "poly": 4129, "init": 0, "reflect_in": false,
                "reflect_out": false, "xor_out": 0, "check": 12739 }),
        json!({ "kind": "sum", "width": 8, "x": 1 }),
        json!({ "kind": "xor", "width": 8 }),
        json!({ "kind": "iso8473", "width": 16 }),
    ] {
        check("checksum", rejects::<Checksum>(algorithm));
    }
    check(
        "state",
        rejects::<State>(json!({ "raw": 0, "name": "SAFE", "x": 1 })),
    );
    check(
        "composite",
        rejects::<Composite>(json!({ "canonical": "c", "frame": "ECEF", "members": [], "x": 1 })),
    );

    assert!(
        failures.is_empty(),
        "accepted unknown fields:\n{}",
        failures.join("\n")
    );
}

#[test]
fn unknown_kinds_name_the_choices() {
    let error = rejects::<Entry>(json!({ "kind": "union", "name": "u" }));
    assert!(error.contains("unknown variant `union`"), "{error}");
    assert!(error.contains("`field`"), "{error}");
}

#[test]
fn artifacts_are_tagged_and_sets_carry_their_dependencies() {
    let digest = |c: char| c.to_string().repeat(64);
    let artifact = json!({
        "artifact": "set",
        "mdl_version": "2.0",
        "catalog": digest('a'),
        "family": digest('b'),
        "set": { "name": "s", "family": "f" }
    });
    let parsed: Artifact = serde_json::from_value(artifact.clone()).unwrap();
    assert_eq!(parsed.mdl_version(), IrVersion::V2_0);
    let Artifact::Set { catalog, set, .. } = &parsed else {
        panic!("expected a set artifact");
    };
    assert_eq!(catalog.as_str(), digest('a'));
    assert_eq!(set.family, "f");
    assert_eq!(serde_json::to_value(&parsed).unwrap(), artifact);
}

#[test]
fn digests_are_64_lowercase_hex_digits() {
    assert!("a".repeat(64).parse::<Digest>().is_ok());
    for bad in [
        "A".repeat(64),
        "a".repeat(63),
        "g".repeat(64),
        String::new(),
    ] {
        assert!(bad.parse::<Digest>().is_err(), "{bad}");
    }
    let error = rejects::<Digest>(json!("ABC"));
    assert!(error.contains("64 lowercase hex digits"), "{error}");
    assert_eq!(
        Digest::of_canonical("{}").as_str(),
        "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a"
    );
}

#[test]
fn scalars_are_integers_or_strings() {
    let parse = |v: Value| serde_json::from_value::<Scalar>(v);
    assert_eq!(parse(json!(-7)).unwrap(), Scalar::Int(-7));
    assert_eq!(parse(json!("PWR")).unwrap(), Scalar::Str("PWR".into()));
    assert_eq!(
        parse(json!("18446744073709551615")).unwrap(),
        Scalar::Str("18446744073709551615".into())
    );
    assert_eq!(
        parse(json!(1.5)).unwrap_err().to_string(),
        "expected an integer or a string, got a number with a fraction (1.5)"
    );
    assert_eq!(
        parse(json!(u64::MAX)).unwrap_err().to_string(),
        "integer 18446744073709551615 is too large for a JSON number here; write it as the \
         string \"18446744073709551615\""
    );
    assert!(parse(json!(true)).is_err());
    assert_eq!(serde_json::to_value(Scalar::Int(3)).unwrap(), json!(3));
}

#[test]
fn an_identify_value_is_a_value_or_a_set() {
    let parse = |v: Value| serde_json::from_value::<IdentifyValue>(v);
    assert_eq!(
        parse(json!(100)).unwrap(),
        IdentifyValue::Is(Scalar::Int(100).into())
    );
    assert_eq!(
        parse(json!("HK")).unwrap(),
        IdentifyValue::Is(Scalar::Str("HK".into()).into())
    );
    let sets = [
        (json!({ "kind": "ne", "value": 0 }), IdentifySet::ne(0)),
        (
            json!({ "kind": "in", "values": ["HK", 2] }),
            IdentifySet::is_in(vec!["HK".into(), 2.into()]),
        ),
        (
            json!({ "kind": "range", "min": 100, "max": 199 }),
            IdentifySet::range(Some(100.into()), Some(199.into())),
        ),
        (
            json!({ "kind": "range", "max": "18446744073709551615" }),
            IdentifySet::range(None, Some("18446744073709551615".into())),
        ),
    ];
    for (json, set) in sets {
        let read = parse(json.clone()).unwrap();
        assert_eq!(read, IdentifyValue::Set(set));
        assert_eq!(serde_json::to_value(&read).unwrap(), json);
    }
    // A set is tagged with its kind, and holds only that kind's keys.
    let error = rejects::<IdentifyValue>(json!({ "kind": "between", "min": 1 }));
    assert!(error.contains("unknown variant `between`"), "{error}");
    assert!(error.contains("`ne`, `in`, `range`"), "{error}");
    let error = rejects::<IdentifyValue>(json!({ "kind": "ne", "value": 1, "min": 0 }));
    assert!(error.contains("unknown field `min`"), "{error}");
    let error = rejects::<IdentifyValue>(json!({ "kind": "in" }));
    assert!(error.contains("missing field `values`"), "{error}");
    let error = rejects::<IdentifyValue>(json!({ "value": 1 }));
    assert!(error.contains("missing field `kind`"), "{error}");
    assert!(parse(json!(true)).is_err());
    assert!(parse(json!(1.5)).is_err());
}

/// An identify constant typed as an integer (IR 2.7): an object with the
/// one member `integer`, its text kept as written for validation to read.
#[test]
fn an_identify_constant_is_typed_as_an_integer() {
    const WIDE: &str = "9007199254740993";
    let typed = || json!({ "integer": WIDE });
    let constant = || Constant::Integer(WIDE.to_string());
    let values = [
        (typed(), IdentifyValue::Is(constant())),
        (
            json!({ "kind": "ne", "value": typed() }),
            IdentifySet::ne(constant()).into(),
        ),
        (
            json!({ "kind": "in", "values": [typed(), WIDE, 7] }),
            IdentifySet::is_in(vec![constant(), WIDE.into(), 7.into()]).into(),
        ),
        // Whatever the text, which is validation's to refuse.
        (
            json!({ "integer": "+7" }),
            IdentifyValue::Is(Constant::Integer("+7".to_string())),
        ),
    ];
    for (json, value) in values {
        let read: IdentifyValue = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(read, value);
        assert_eq!(serde_json::to_value(&read).unwrap(), json);
        // From text too, where the members come in the order written.
        let text = serde_json::to_string(&json).unwrap();
        assert_eq!(serde_json::from_str::<IdentifyValue>(&text).unwrap(), value);
    }
    assert_eq!(
        canonical(&IdentifyValue::Is(constant())),
        r#"{"integer":"9007199254740993"}"#
    );

    // Its text is a string, and it has no other member.
    let error = rejects::<IdentifyValue>(json!({ "integer": 9007199254740993_i64 }));
    assert!(error.contains("expected a string"), "{error}");
    let error = rejects::<IdentifyValue>(json!({ "integer": WIDE, "kind": "ne" }));
    assert!(error.contains("`kind` doesn't belong beside it"), "{error}");
    let error = rejects::<IdentifyValue>(json!({ "integer": WIDE, "value": 1 }));
    assert!(
        error.contains("`value` doesn't belong beside it"),
        "{error}"
    );
    let written_last = r#"{"kind": "ne", "value": 1, "integer": "9007199254740993"}"#;
    let error = serde_json::from_str::<IdentifyValue>(written_last)
        .unwrap_err()
        .to_string();
    assert!(error.contains("unknown field `integer`"), "{error}");
    // Inside a set a constant is a scalar or a typed integer, nothing else.
    let error = rejects::<IdentifyValue>(json!({ "kind": "ne", "value": { "int": WIDE } }));
    assert!(error.contains("unknown field `int`"), "{error}");
    let error = rejects::<IdentifyValue>(json!({ "kind": "ne", "value": {} }));
    assert!(error.contains("missing field `integer`"), "{error}");
    let error = rejects::<IdentifyValue>(
        json!({ "kind": "in", "values": [1, { "integer": WIDE, "x": 1 }] }),
    );
    assert!(error.contains("`x` doesn't belong beside it"), "{error}");
    // An object that is neither is a set without its kind, as before.
    let error = rejects::<IdentifyValue>(json!({}));
    assert!(error.contains("missing field `kind`"), "{error}");
    // A range's bounds are integers already.
    let error = rejects::<IdentifyValue>(json!({ "kind": "range", "min": typed() }));
    assert!(error.contains("an integer or a string"), "{error}");
}

/// `Constant::integer` is an integer as a JSON Pointer key names it: the
/// number up to ±(2^53 − 1), typed past it. `From` keeps a scalar's
/// spelling, the decimal string, which a pointer reads as text.
#[test]
fn a_constant_built_from_an_integer_is_typed_past_2_53() {
    const SAFE: i128 = (1 << 53) - 1;
    assert_eq!(
        Constant::integer(SAFE),
        Constant::Scalar(Scalar::Int((1 << 53) - 1))
    );
    assert_eq!(
        Constant::integer(-SAFE),
        Constant::Scalar(Scalar::Int(-((1 << 53) - 1)))
    );
    assert_eq!(
        Constant::integer(SAFE + 1),
        Constant::Integer("9007199254740992".to_string())
    );
    assert_eq!(
        Constant::integer(-SAFE - 1),
        Constant::Integer("-9007199254740992".to_string())
    );
    assert_eq!(
        Constant::integer(i128::from(u64::MAX)),
        Constant::Integer("18446744073709551615".to_string())
    );
    assert_eq!(
        Constant::from(1_u64 << 60),
        Constant::Scalar(Scalar::Str("1152921504606846976".to_string()))
    );
    assert_eq!(Constant::from(7).as_scalar(), Some(&Scalar::Int(7)));
    assert_eq!(Constant::integer(SAFE + 1).as_scalar(), None);
}

/// A set's version takes the typed form too (IR 2.7), for a family whose
/// version a JSON Pointer reads, and needs 2.7 where it's written.
#[test]
fn a_set_version_is_typed_as_an_integer() {
    const WIDE: &str = "9007199254740993";
    let written = json!({ "name": "s", "family": "f", "version": { "integer": WIDE } });
    let set: Set = serde_json::from_value(written.clone()).unwrap();
    assert_eq!(set.version, Some(Constant::Integer(WIDE.to_string())));
    assert_eq!(serde_json::to_value(&set).unwrap(), written);
    assert_eq!(
        canonical(&set),
        r#"{"family":"f","name":"s","version":{"integer":"9007199254740993"}}"#
    );
    let needs: Vec<(String, &str, IrVersion)> = set
        .needs()
        .into_iter()
        .map(|need| (need.pointer, need.feature, need.version))
        .collect();
    assert_eq!(
        needs,
        vec![(
            "/version/integer".to_string(),
            "integer past 2^53 at a pointer",
            IrVersion::new(2, 7)
        )]
    );

    // A number or a string is the scalar it was, which needs nothing.
    for (version, scalar) in [
        (json!(2), Scalar::Int(2)),
        (json!("v2"), Scalar::Str("v2".to_string())),
        (json!(WIDE), Scalar::Str(WIDE.to_string())),
    ] {
        let written = json!({ "name": "s", "family": "f", "version": version });
        let set: Set = serde_json::from_value(written.clone()).unwrap();
        assert_eq!(set.version, Some(Constant::Scalar(scalar)));
        assert_eq!(serde_json::to_value(&set).unwrap(), written);
        assert_eq!(set.needs(), vec![]);
    }
    // Its text is validation's to read; its shape isn't.
    let odd = json!({ "name": "s", "family": "f", "version": { "integer": "+7" } });
    let set: Set = serde_json::from_value(odd).unwrap();
    assert_eq!(set.version, Some(Constant::Integer("+7".to_string())));
    let error = rejects::<Set>(json!({ "name": "s", "family": "f", "version": { "integer": 7 } }));
    assert!(error.contains("expected a string"), "{error}");
    let error = rejects::<Set>(
        json!({ "name": "s", "family": "f", "version": { "integer": WIDE, "x": 1 } }),
    );
    assert!(error.contains("`x` doesn't belong beside it"), "{error}");
    let error = rejects::<Set>(json!({ "name": "s", "family": "f", "version": { "kind": "ne" } }));
    assert!(error.contains("unknown field `kind`"), "{error}");
}

#[test]
fn typed_integers_need_ir_2_7() {
    let wide = || Constant::integer(1 << 60);
    let mut set = Set::new("s", "f");
    let mut packet = Packet::new("A");
    packet.identify.insert("/a".into(), wide().into());
    packet
        .identify
        .insert("/b~c".into(), IdentifySet::ne(wide()).into());
    packet.identify.insert(
        "/c".into(),
        IdentifySet::is_in(vec![1.into(), wide(), "x".into(), wide()]).into(),
    );
    packet
        .identify
        .insert("/d".into(), Constant::integer(7).into());
    packet.identify.insert("/e".into(), (1_u64 << 60).into());
    set.packets.push(packet);
    let needs: Vec<(String, &str, IrVersion)> = set
        .needs()
        .into_iter()
        .filter(|need| need.version == IrVersion::new(2, 7))
        .map(|need| (need.pointer, need.feature, need.version))
        .collect();
    let need = |pointer: &str| {
        (
            pointer.to_string(),
            "integer past 2^53 at a pointer",
            IrVersion::new(2, 7),
        )
    };
    assert_eq!(
        needs,
        vec![
            need("/packets/0/identify/~1a/integer"),
            need("/packets/0/identify/~1b~0c/value/integer"),
            need("/packets/0/identify/~1c/values/1/integer"),
            need("/packets/0/identify/~1c/values/3/integer"),
        ]
    );
    assert_eq!(
        set.need().map(|need| need.version),
        Some(IrVersion::new(2, 7))
    );
}

#[test]
fn identify_sets_need_ir_2_6() {
    let mut set = Set::new("s", "f");
    let mut packet = Packet::new("A");
    packet.identify.insert("apid".into(), 100.into());
    packet.identify.insert(
        "kind".into(),
        IdentifySet::range(Some(1.into()), None).into(),
    );
    set.packets.push(packet);
    let needs = set.needs();
    assert_eq!(needs.len(), 1);
    assert_eq!(needs[0].pointer, "/packets/0/identify/kind/kind");
    assert_eq!(needs[0].feature, "range");
    assert_eq!(needs[0].version, IrVersion::new(2, 6));
}

#[test]
fn ir_versions_have_exactly_one_spelling() {
    let v: IrVersion = "2.0".parse().unwrap();
    assert_eq!(v, IrVersion::V2_0);
    assert_eq!(v.to_string(), "2.0");
    assert_eq!(
        "10.12".parse::<IrVersion>().unwrap(),
        IrVersion::new(10, 12)
    );
    for bad in [
        "2", "2.0.1", "02.0", "2.00", "v2.0", "+2.0", "2.", ".0", "", "2.-1",
    ] {
        assert!(bad.parse::<IrVersion>().is_err(), "{bad:?}");
    }
    assert_eq!(serde_json::to_value(v).unwrap(), json!("2.0"));
    assert!(serde_json::from_value::<IrVersion>(json!(2.0)).is_err());
}

#[test]
fn a_reader_reads_older_minors_of_its_major_only() {
    let reader = IrVersion::new(2, 1);
    assert!(reader.can_read(IrVersion::new(2, 0)));
    assert!(reader.can_read(IrVersion::new(2, 1)));
    assert!(!reader.can_read(IrVersion::new(2, 2)));
    assert!(!reader.can_read(IrVersion::new(1, 0)));
    assert!(!reader.can_read(IrVersion::new(3, 0)));
}

#[test]
fn constructors_build_minimal_values() {
    let mut set = Set::new("vendor_x_v2", "vendor_x");
    set.version = Some(2.into());
    set.time = Some(Time::boot(
        TimeUnit::Ms,
        Correlate::new("TIME", "unix_us", TimeUnit::Us, "boot_ms"),
    ));
    let mut packet = Packet::new("HK");
    packet.identify.insert("apid".into(), 100.into());
    packet.length = Some(Length::at_least(12));
    let mut element = ScalarElement::new(ScalarType::Int);
    element.size_bits = Some(16);
    let mut samples = ArrayEntry::new("samples", Element::Scalar(element));
    samples.count = Some(Count::fixed(4));
    samples.when = Some(Condition::negate(Condition::compare("n", CompareOp::Eq, 0)));
    packet.entries.push(Entry::Array(samples));
    packet
        .entries
        .push(Entry::Struct(StructEntry::new("pos", "vec3_i32")));
    packet.entries.push(Entry::Padding(Padding::new(4)));
    set.packets.push(packet);

    let json = serde_json::to_value(&set).unwrap();
    assert_eq!(json["version"], json!(2));
    assert_eq!(json["packets"][0]["identify"], json!({ "apid": 100 }));
    assert_eq!(
        json["packets"][0]["entries"][0]["count"],
        json!({ "kind": "fixed", "count": 4 })
    );
    let back: Set = serde_json::from_value(json).unwrap();
    assert_eq!(back, set);
}

mod properties {
    use super::*;
    use proptest::prelude::*;

    /// Canonical text typed the way the reader types it, so the result
    /// doesn't depend on serde_json's feature flags.
    fn reread<T: DeserializeOwned>(text: &str) -> T {
        let value = crate::read::value_from_canonical(text).unwrap();
        crate::read::typed(&value).unwrap()
    }

    fn name() -> impl Strategy<Value = String> {
        "[a-z][a-z0-9_]{0,6}"
    }

    fn scalar() -> impl Strategy<Value = Scalar> {
        prop_oneof![
            (-(1_i64 << 53) + 1..(1_i64 << 53)).prop_map(Scalar::Int),
            ".{0,8}".prop_map(Scalar::Str),
        ]
    }

    fn finite() -> impl Strategy<Value = f64> {
        any::<f64>().prop_filter("finite", |n| n.is_finite())
    }

    fn condition() -> impl Strategy<Value = Condition> {
        let op = prop_oneof![
            Just(CompareOp::Eq),
            Just(CompareOp::Ne),
            Just(CompareOp::Lt),
            Just(CompareOp::Ge),
            Just(CompareOp::MaskAny),
            Just(CompareOp::MaskAll),
        ];
        let leaf = prop_oneof![
            (name(), op, scalar()).prop_map(|(f, op, v)| Condition::compare(f, op, v)),
            (name(), prop::collection::vec(scalar(), 1..4))
                .prop_map(|(f, vs)| Condition::is_in(f, vs)),
        ];
        leaf.prop_recursive(3, 16, 3, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 1..3).prop_map(Condition::all),
                prop::collection::vec(inner.clone(), 1..3).prop_map(Condition::any),
                inner.prop_map(Condition::negate),
            ]
        })
    }

    fn conversion() -> impl Strategy<Value = Conversion> {
        prop_oneof![
            (finite(), finite()).prop_map(|(s, o)| Conversion::linear(s, o)),
            prop::collection::vec(finite(), 1..4).prop_map(Conversion::poly),
            prop::collection::vec(
                (-1000_i64..1000, name()).prop_map(|(r, n)| State::new(r, n)),
                1..4
            )
            .prop_map(Conversion::states),
        ]
    }

    fn scalar_type() -> impl Strategy<Value = ScalarType> {
        prop_oneof![
            Just(ScalarType::Uint),
            Just(ScalarType::Int),
            Just(ScalarType::Float),
            Just(ScalarType::Bool),
            Just(ScalarType::String),
            Just(ScalarType::Bytes),
        ]
    }

    fn byte_length() -> impl Strategy<Value = ByteLength> {
        prop_oneof![
            any::<u32>().prop_map(ByteLength::fixed),
            (any::<u32>(), any::<u8>())
                .prop_map(|(bytes, byte)| ByteLength::fixed_terminated(bytes, byte)),
            (any::<u32>(), any::<u32>())
                .prop_map(|(bytes, bits)| ByteLength::fixed_leading(bytes, bits)),
            name().prop_map(ByteLength::field),
            (name(), any::<u8>())
                .prop_map(|(field, byte)| ByteLength::field_terminated(field, byte)),
            (name(), any::<u32>()).prop_map(|(field, bits)| ByteLength::field_leading(field, bits)),
            any::<u8>().prop_map(ByteLength::terminator),
            Just(ByteLength::remaining()),
        ]
    }

    fn field() -> impl Strategy<Value = Field> {
        (
            (
                name(),
                scalar_type(),
                any::<Option<u32>>(),
                any::<Option<u32>>(),
            ),
            (
                prop::option::of(byte_length()),
                prop::option::of(conversion()),
                prop::option::of(name()),
            ),
            (
                prop::collection::vec(scalar(), 0..3),
                prop::option::of(condition()),
                prop::option::of(byte_order()),
                prop::option::of(condition()),
            ),
        )
            .prop_map(
                |(
                    (n, ty, offset, size),
                    (length, conversion, unit),
                    (invalid, when, order, invalid_when),
                )| {
                    let mut f = Field::new(n, ty);
                    f.offset_bits = offset;
                    f.size_bits = size;
                    f.byte_order = order;
                    f.length = length;
                    f.conversion = conversion;
                    f.unit = unit;
                    f.invalid = invalid;
                    f.invalid_when = invalid_when;
                    f.when = when;
                    f
                },
            )
    }

    fn byte_order() -> impl Strategy<Value = ByteOrder> {
        prop_oneof![Just(ByteOrder::Big), Just(ByteOrder::Little)]
    }

    fn entry() -> impl Strategy<Value = Entry> {
        let count = prop_oneof![
            any::<u32>().prop_map(Count::fixed),
            name().prop_map(Count::field),
            Just(Count::remaining()),
        ];
        prop_oneof![
            field().prop_map(Entry::Field),
            (any::<u32>(), prop::option::of(condition())).prop_map(|(bits, when)| {
                let mut p = Padding::new(bits);
                p.when = when;
                Entry::Padding(p)
            }),
            Just(Entry::Align(Align::new())),
            (name(), name()).prop_map(|(n, t)| Entry::Struct(StructEntry::new(n, t))),
            (
                name(),
                prop::option::of(count),
                (scalar_type(), prop::option::of(byte_order())),
                prop::option::of(1.0_f64..1000.0),
                (prop::option::of(name()), prop::option::of(conversion()))
            )
                .prop_map(|(n, count, (ty, order), interval, (argument, inverse))| {
                    let mut element = ScalarElement::new(ty);
                    element.byte_order = order;
                    element.inverse = inverse;
                    let mut a = ArrayEntry::new(n, Element::Scalar(element));
                    a.count = count;
                    a.sample_interval_ms = interval;
                    a.argument = argument;
                    Entry::Array(a)
                }),
            // An array of arrays of arrays of structs, each level counted
            // or not.
            (
                name(),
                name(),
                prop::collection::vec(prop::option::of(any::<u32>()), 3)
            )
                .prop_map(|(n, t, counts)| {
                    let mut element = Element::struct_type(t);
                    for count in &counts[1..] {
                        let mut inner = ArrayElement::new(element);
                        inner.count = count.map(Count::fixed);
                        element = Element::Array(inner);
                    }
                    let mut a = ArrayEntry::new(n, element);
                    a.count = counts[0].map(Count::fixed);
                    Entry::Array(a)
                }),
        ]
    }

    fn single_literal() -> impl Strategy<Value = Literal> {
        prop_oneof![
            any::<bool>().prop_map(Literal::Bool),
            (-(1_i64 << 53) + 1..1_i64 << 53).prop_map(Literal::Int),
            // Any finite double, whole ones past i64 included.
            finite().prop_map(Literal::Float),
            "[a-z0-9]{0,8}".prop_map(Literal::Str),
        ]
    }

    fn literal() -> impl Strategy<Value = Literal> {
        prop_oneof![
            single_literal(),
            prop::collection::vec(single_literal(), 0..5).prop_map(Literal::List),
        ]
    }

    proptest! {
        #[test]
        fn literals_round_trip(literal in literal()) {
            let text = canonical(&literal);
            let back: Literal = reread(&text);
            prop_assert_eq!(&back, &literal);
            prop_assert_eq!(canonical(&back), text);
        }

        /// Typed value → JSON → canonical text → parsed back: the same
        /// typed value, and the same canonical text.
        #[test]
        fn entries_round_trip_through_canonical_json(entry in entry()) {
            let text = canonical(&entry);
            let back: Entry = reread(&text);
            prop_assert_eq!(&back, &entry);
            prop_assert_eq!(canonical(&back), text);
        }

        #[test]
        fn conditions_round_trip(condition in condition()) {
            let text = canonical(&condition);
            let back: Condition = reread(&text);
            prop_assert_eq!(back, condition);
        }

        #[test]
        fn scalars_round_trip(scalar in scalar()) {
            let back: Scalar = reread(&canonical(&scalar));
            prop_assert_eq!(back, scalar);
        }
    }
}

#[test]
fn literals_read_as_canonical_json_writes_them() {
    let read = |value: Value| serde_json::from_value::<Literal>(value);
    assert_eq!(read(json!(true)).unwrap(), Literal::Bool(true));
    assert_eq!(read(json!(3)).unwrap(), Literal::Int(3));
    // A number with no fraction is an integer, as canonical JSON writes it.
    assert_eq!(read(json!(3.0)).unwrap(), Literal::Int(3));
    assert_eq!(read(json!(-0.5)).unwrap(), Literal::Float(-0.5));
    assert_eq!(read(json!("0a1b")).unwrap(), Literal::Str("0a1b".into()));
    // A list argument's default is a list of them.
    let list = read(json!([1, 2.5, "x", true])).unwrap();
    assert_eq!(
        list,
        Literal::List(vec![
            Literal::Int(1),
            Literal::Float(2.5),
            Literal::Str("x".into()),
            Literal::Bool(true)
        ])
    );
    assert_eq!(canonical(&list), r#"[1,2.5,"x",true]"#);
    assert_eq!(read(json!([])).unwrap(), Literal::List(Vec::new()));
    assert_ne!(Literal::List(vec![Literal::Int(1)]), Literal::Int(1));
    assert_eq!(
        Literal::List(vec![Literal::Float(2.0)]),
        Literal::List(vec![Literal::Int(2)])
    );
    // Past i64 only a double holds a number, as canonical JSON reads it.
    assert_eq!(read(json!(i64::MAX)).unwrap(), Literal::Int(i64::MAX));
    assert_eq!(
        read(json!(10_000_000_000_000_000_000_u64)).unwrap(),
        Literal::Float(1e19)
    );
    assert_eq!(read(json!(-1e19)).unwrap(), Literal::Float(-1e19));
    assert_eq!(read(json!(1e300)).unwrap(), Literal::Float(1e300));
    assert_eq!(canonical(&Literal::Float(1e19)), "10000000000000000000");
    assert!(read(json!(null)).is_err());
    assert!(read(json!({ "a": 1 })).is_err());
    assert_eq!(
        canonical(&Literal::Float(0.25)),
        "0.25",
        "a fraction is written as a number"
    );
    assert!(serde_json::to_value(Literal::Float(f64::NAN)).is_err());
    // Literals compare by value, as their canonical JSON does.
    assert_eq!(Literal::Float(2.0), Literal::Int(2));
    assert_ne!(Literal::Float(2.5), Literal::Int(2));
    assert_ne!(Literal::Float(9.3e18), Literal::Int(i64::MAX));
    // Past 2^53, the integer a double is written as: exactly ...592, the
    // double 7.133372679405659e16 is written ...590.
    assert_eq!(
        Literal::Float(7.133372679405659e16),
        Literal::Int(71_333_726_794_056_590)
    );
    assert_ne!(
        Literal::Float(7.133372679405659e16),
        Literal::Int(71_333_726_794_056_592)
    );
    assert_eq!(Literal::Float(-0.0), Literal::Int(0));
}

#[test]
fn integers_convert_to_the_spelling_the_ir_writes() {
    let safe = (1_i64 << 53) - 1;
    assert_eq!(Scalar::from(0), Scalar::Int(0));
    assert_eq!(Scalar::from(safe), Scalar::Int(safe));
    assert_eq!(Scalar::from(-safe), Scalar::Int(-safe));
    assert_eq!(
        Scalar::from(safe + 1),
        Scalar::Str("9007199254740992".into())
    );
    assert_eq!(
        Scalar::from(-safe - 1),
        Scalar::Str("-9007199254740992".into())
    );
    assert_eq!(
        Scalar::from(u64::MAX),
        Scalar::Str("18446744073709551615".into())
    );
    // A state of a 64-bit field, as a user builds one.
    let state = State::new(u64::MAX, "MAX");
    assert_eq!(state.raw.as_integer(), Some(i128::from(u64::MAX)));
    // Text is an integer only in its one decimal spelling.
    assert_eq!(Scalar::Int(-5).as_integer(), Some(-5));
    assert_eq!(Scalar::from("-12").as_integer(), Some(-12));
    for text in ["007", "-0", "+1", "1.0", "x", ""] {
        assert_eq!(Scalar::from(text).as_integer(), None, "{text:?}");
    }
}

/// A range's ends are literals, read by the argument's type: numbers for
/// an f64 argument, integers exactly for a u64 or i64 one, which the IR
/// writes as decimal strings past ±(2^53 - 1).
#[test]
fn range_ends_are_read_by_their_arguments_type() {
    // Integers convert to the IR's spelling.
    assert_eq!(Literal::from(42), Literal::Int(42));
    assert_eq!(
        Literal::from((1_u64 << 60) - 1),
        Literal::Str("1152921504606846975".into())
    );
    assert_eq!(
        Literal::from(i64::MIN).as_integer(),
        Some(i128::from(i64::MIN))
    );
    // A double reads back as its JSON does: whole within i64, an integer.
    assert_eq!(Literal::from(3.0), Literal::Int(3));
    assert!(matches!(Literal::from(2.5), Literal::Float(_)));
    assert!(matches!(Literal::from(1e19), Literal::Float(_)));
    // Only an integer's one spelling is an integer.
    for text in ["042", "-0", "+5", "4.0", "x"] {
        assert_eq!(Literal::Str(text.into()).as_integer(), None, "{text}");
    }

    let argument = |ty: &str, range: Value| -> Argument {
        serde_json::from_value(json!({ "name": "x", "type": ty, "range": range })).unwrap()
    };
    let wide = json!({ "min": 1, "max": "1152921504606846975" });
    assert_eq!(
        argument("u64", wide.clone()).range_ends(),
        Some(RangeEnds::Integers(Some(1), Some((1 << 60) - 1)))
    );
    assert_eq!(
        serde_json::to_value(argument("u64", wide.clone()).range).unwrap(),
        wide
    );
    // Read by the wrong type, an end isn't open: the reader says so.
    assert_eq!(argument("f64", wide).range_ends(), None);
    assert_eq!(
        argument("f64", json!({ "max": 2.5 })).range_ends(),
        Some(RangeEnds::Numbers(None, Some(2.5)))
    );
    assert_eq!(argument("u64", json!({ "max": 2.5 })).range_ends(), None);
    // An integer outside the type isn't one of its values.
    assert_eq!(argument("u64", json!({ "min": -5 })).range_ends(), None);
    assert_eq!(
        argument("i64", json!({ "max": "18446744073709551615" })).range_ends(),
        None
    );
    let open: Argument = serde_json::from_value(json!({ "name": "x", "type": "u64" })).unwrap();
    assert_eq!(open.range_ends(), Some(RangeEnds::Integers(None, None)));
    let flag: Argument = serde_json::from_value(json!({ "name": "x", "type": "bool" })).unwrap();
    assert_eq!(flag.range_ends(), None);
}

fn argument(value: Value) -> Argument {
    serde_json::from_value(value).unwrap()
}

fn limits(value: Value) -> PacketArgument {
    serde_json::from_value(value).unwrap()
}

#[test]
fn a_packet_narrows_an_argument_in_the_arguments_unit() {
    let delay = argument(json!({
        "name": "delay", "type": "f64", "unit": "s", "range": { "min": 0, "max": 3600 },
        "default": 0, "list": { "max": 4 }
    }));
    // Minutes to seconds; the catalog's open end stays its own.
    let narrowed = delay
        .narrowed(&limits(
            json!({ "unit": "min", "range": { "max": 1 }, "default": [0.5, 1] }),
        ))
        .unwrap();
    assert_eq!(
        narrowed.range_ends(),
        Some(RangeEnds::Numbers(Some(0.0), Some(60.0)))
    );
    assert_eq!(
        narrowed.default,
        Some(Literal::List(vec![
            Literal::Float(30.0),
            Literal::Float(60.0)
        ]))
    );
    assert_eq!(
        (narrowed.name.as_str(), narrowed.unit.as_deref()),
        ("delay", Some("s"))
    );
    // A wider range narrows nothing; without a default the catalog's stays.
    let wider = delay
        .narrowed(&limits(json!({ "range": { "min": -5, "max": 9000 } })))
        .unwrap();
    assert_eq!(wider.range_ends(), delay.range_ends());
    assert_eq!(wider.default, delay.default);
    // Integers past ±(2^53 - 1) are compared exactly.
    let stamp =
        argument(json!({ "name": "n", "type": "u64", "range": { "max": "18446744073709551615" } }));
    let narrowed = stamp
        .narrowed(&limits(json!({ "range": { "min": "9007199254740993" } })))
        .unwrap();
    assert_eq!(
        narrowed.range_ends(),
        Some(RangeEnds::Integers(
            Some(9007199254740993),
            Some(u64::MAX.into())
        ))
    );
    // What it can't take, and why.
    let count = argument(json!({ "name": "n", "type": "u64", "unit": "s" }));
    let mode = argument(json!({ "name": "m", "type": "enum", "states": ["A"] }));
    for (argument, packet, problem) in [
        (
            &count,
            json!({ "unit": "ms", "range": { "max": 1 } }),
            NarrowError::Unit,
        ),
        (
            &delay,
            json!({ "unit": "m", "range": { "max": 1 } }),
            NarrowError::Unit,
        ),
        (
            &mode,
            json!({ "range": { "max": 1 } }),
            NarrowError::NotNumeric,
        ),
        (&stamp, json!({ "range": { "max": 1.5 } }), NarrowError::End),
        (
            &delay,
            json!({ "unit": "Ys", "range": { "max": 1e300 } }),
            NarrowError::EndNotFinite,
        ),
        (
            &delay,
            json!({ "unit": "min", "default": "soon" }),
            NarrowError::DefaultNotNumber,
        ),
        (
            &delay,
            json!({ "unit": "Ys", "default": 1e300 }),
            NarrowError::DefaultNotFinite,
        ),
        (
            &delay,
            json!({ "range": { "min": 4000 } }),
            NarrowError::Disjoint,
        ),
        (&delay, json!({ "states": ["A"] }), NarrowError::NotEnum),
        (&mode, json!({ "states": [] }), NarrowError::NoStates),
        (&mode, json!({ "states": ["B"] }), NarrowError::UnknownState),
        (
            &delay,
            json!({ "required": true, "default": 1 }),
            NarrowError::RequiredDefault,
        ),
    ] {
        assert_eq!(
            argument.narrowed(&limits(packet.clone())),
            Err(problem),
            "{packet}"
        );
    }
}

#[test]
fn a_packet_narrows_an_enum_to_the_states_it_accepts() {
    let mode = argument(json!({
        "name": "mode", "type": "enum", "states": ["SAFE", "NOMINAL", "DETUMBLE"],
        "default": "SAFE"
    }));
    // In the catalog's order, whatever the packet's (which validation
    // holds to the catalog's).
    let narrowed = mode
        .narrowed(&limits(json!({ "states": ["DETUMBLE", "SAFE"] })))
        .unwrap();
    assert_eq!(narrowed.states, ["SAFE", "DETUMBLE"]);
    assert_eq!(narrowed.default, mode.default);
    let narrowed = mode
        .narrowed(&limits(
            json!({ "states": ["NOMINAL", "DETUMBLE"], "default": "NOMINAL" }),
        ))
        .unwrap();
    assert_eq!(narrowed.states, ["NOMINAL", "DETUMBLE"]);
    assert_eq!(narrowed.default, Some(Literal::Str("NOMINAL".to_string())));
    // Absent, every state is accepted; empty is refused, not read as that.
    assert_eq!(
        mode.narrowed(&limits(json!({}))).unwrap().states,
        mode.states
    );
    assert_eq!(limits(json!({ "states": [] })).states, Some(Vec::new()));
}

#[test]
fn a_packet_that_requires_an_argument_takes_no_default() {
    let delay = argument(json!({
        "name": "delay_s", "type": "f64", "unit": "s", "range": { "max": 3600 }, "default": 0
    }));
    // Its other limits still narrow the argument.
    let narrowed = delay
        .narrowed(&limits(json!({ "required": true, "range": { "max": 10 } })))
        .unwrap();
    assert_eq!(narrowed.default, None);
    assert_eq!(
        narrowed.range_ends(),
        Some(RangeEnds::Numbers(None, Some(10.0)))
    );
    // False is the default, which validation refuses written out: it
    // changes nothing.
    let narrowed = delay
        .narrowed(&limits(json!({ "required": false })))
        .unwrap();
    assert_eq!(narrowed, delay);
    // Required with no default in the catalog: none either way.
    let count = argument(json!({ "name": "n", "type": "u64" }));
    let narrowed = count
        .narrowed(&limits(json!({ "required": true })))
        .unwrap();
    assert_eq!(narrowed, count);
}

#[test]
fn a_packet_takes_the_commands_arguments_narrowed_or_borrowed() {
    let command: Command = serde_json::from_value(json!({ "arguments": [
        { "name": "a", "type": "u64", "range": { "max": 9 } },
        { "name": "b", "type": "u64" }
    ] }))
    .unwrap();
    let mut packet = CommandPacket::new("P", "c", Vec::new());
    assert!(matches!(
        packet.arguments_of(&command),
        Ok(Cow::Borrowed(_))
    ));
    packet
        .arguments
        .insert("b".to_string(), limits(json!({ "range": { "max": 3 } })));
    let arguments = packet.arguments_of(&command).unwrap();
    assert_eq!(arguments[0], command.arguments[0]);
    assert_eq!(
        arguments[1].range_ends(),
        Some(RangeEnds::Integers(None, Some(3)))
    );
    packet
        .arguments
        .insert("a".to_string(), limits(json!({ "range": { "min": 10 } })));
    assert_eq!(
        packet.arguments_of(&command),
        Err(LimitsError::Narrow {
            argument: "a".to_string(),
            problem: NarrowError::Disjoint
        })
    );
    packet
        .arguments
        .insert("z".to_string(), limits(json!({ "default": 1 })));
    assert_eq!(
        packet.arguments_of(&command),
        Err(LimitsError::Narrow {
            argument: "a".to_string(),
            problem: NarrowError::Disjoint
        })
    );
    packet.arguments.remove("a");
    assert_eq!(
        packet.arguments_of(&command),
        Err(LimitsError::Unknown("z".to_string()))
    );
}

#[test]
fn a_set_needs_the_version_of_its_newest_feature() {
    let mut field = Field::new("t", ScalarType::Int);
    field.size_bits = Some(8);
    field.signed = Some(Signed::SignMagnitude);
    let mut set = Set::new("s", "f");
    let mut packet = Packet::new("P");
    packet.entries.push(Entry::Field(field));
    set.packets.push(packet);
    assert_eq!(
        set.need().map(|need| need.version),
        Some(IrVersion::new(2, 1))
    );
    let mut packet = CommandPacket::new("C", "c", Vec::new());
    packet
        .arguments
        .insert("n".to_string(), limits(json!({ "default": 1 })));
    set.commands.push(packet);
    // The packet's signed field is found first, but the limits need more.
    let features: Vec<&str> = set.needs().iter().map(|need| need.feature).collect();
    assert_eq!(features, ["signed", "arguments"]);
    let need = set.need().unwrap();
    assert_eq!(
        (need.pointer.as_str(), need.version),
        ("/commands/0/arguments", IrVersion::new(2, 2))
    );
    // A packet's states (2.3), after the arguments that hold them.
    let mut packet = CommandPacket::new("D", "d", Vec::new());
    packet
        .arguments
        .insert("mode".to_string(), limits(json!({ "states": ["A"] })));
    set.commands.push(packet);
    let features: Vec<&str> = set.needs().iter().map(|need| need.feature).collect();
    assert_eq!(features, ["signed", "arguments", "arguments", "states"]);
    let need = set.need().unwrap();
    assert_eq!(
        (need.pointer.as_str(), need.version),
        ("/commands/1/arguments/mode/states", IrVersion::new(2, 3))
    );
    // Required (2.3), written either way: `false` is refused by
    // validation, which reads the key only at 2.3. A name with `/` in it
    // is escaped in the pointer.
    for required in [true, false] {
        let mut packet = CommandPacket::new("E", "e", Vec::new());
        packet.arguments.insert(
            "a/b".to_string(),
            limits(json!({ "states": ["A"], "required": required })),
        );
        let mut set = Set::new("s", "f");
        set.commands.push(packet);
        let needs: Vec<(String, &str)> = set
            .needs()
            .into_iter()
            .map(|need| (need.pointer, need.feature))
            .collect();
        assert_eq!(
            needs,
            [
                ("/commands/0/arguments".to_string(), "arguments"),
                ("/commands/0/arguments/a~1b/states".to_string(), "states"),
                (
                    "/commands/0/arguments/a~1b/required".to_string(),
                    "required"
                ),
            ]
        );
    }
}

#[test]
fn a_catalog_needs_2_5_for_a_list_of_lists() {
    let argument = |name: &str, list: Value| -> Argument {
        serde_json::from_value(json!({ "name": name, "type": "i64", "list": list })).unwrap()
    };
    let mut catalog = Catalog::default();
    catalog.commands.insert(
        "nav.burst".to_string(),
        Command::new(vec![argument("samples", json!({ "max": 4 }))]),
    );
    assert_eq!(catalog.need(), None);
    // Each list of lists, by command name, then argument; a name with `/`
    // in it is escaped in the pointer.
    catalog.commands.insert(
        "nav/grid".to_string(),
        Command::new(vec![
            argument("rows", json!({ "each": {} })),
            argument("flat", json!({ "max": 2 })),
            argument("cube", json!({ "each": { "each": { "min": 1 } } })),
        ]),
    );
    catalog.commands.insert(
        "nav.cells".to_string(),
        Command::new(vec![argument("cells", json!({ "each": { "max": 3 } }))]),
    );
    let needs: Vec<(String, &str, IrVersion)> = catalog
        .needs()
        .into_iter()
        .map(|need| (need.pointer, need.feature, need.version))
        .collect();
    assert_eq!(
        needs,
        [
            (
                "/commands/nav.cells/arguments/0/list/each".to_string(),
                "each",
                IrVersion::new(2, 5)
            ),
            (
                "/commands/nav~1grid/arguments/0/list/each".to_string(),
                "each",
                IrVersion::new(2, 5)
            ),
            (
                "/commands/nav~1grid/arguments/2/list/each".to_string(),
                "each",
                IrVersion::new(2, 5)
            ),
        ]
    );
    assert_eq!(
        catalog.need().map(|need| need.pointer),
        Some("/commands/nav.cells/arguments/0/list/each".to_string())
    );
    assert_eq!(
        ListBounds::new(None, Some(2))
            .of_lists(ListBounds::new(Some(1), None).of_lists(ListBounds::default()))
            .depth(),
        3
    );
}

/// An inverse needs IR 2.4 in telemetry, which encodes through it from
/// that version on, and nothing in a command packet or a struct type a
/// command array holds, which have taken one since 2.0.
#[test]
fn a_telemetry_inverse_needs_2_4() {
    let inverse = Conversion::Linear {
        scale: 2.0,
        offset: 0.0,
    };
    let mut field = Field::new("v", ScalarType::Uint);
    field.inverse = Some(inverse.clone());
    let mut element = ScalarElement::new(ScalarType::Uint);
    element.inverse = Some(inverse);
    let array = Entry::Array(ArrayEntry::new("a", Element::Scalar(element)));
    let records = Entry::Array(ArrayEntry::new("rs", Element::struct_type("record")));

    let mut set = Set::new("s", "f");
    set.types
        .insert("record".to_string(), StructType::new(vec![array.clone()]));
    set.commands.push(CommandPacket::new(
        "C",
        "c",
        vec![Entry::Field(field.clone()), records],
    ));
    assert_eq!(set.needs(), []);

    set.types.insert(
        "reading".to_string(),
        StructType::new(vec![Entry::Field(field.clone())]),
    );
    let mut packet = Packet::new("P");
    packet.entries = vec![Entry::Field(field), array];
    set.packets.push(packet);
    let needs: Vec<(String, &str, IrVersion)> = set
        .needs()
        .into_iter()
        .map(|need| (need.pointer, need.feature, need.version))
        .collect();
    let v2_4 = IrVersion::new(2, 4);
    assert_eq!(
        needs,
        [
            (
                "/types/reading/entries/0/inverse".to_string(),
                "inverse",
                v2_4
            ),
            ("/packets/0/entries/0/inverse".to_string(), "inverse", v2_4),
            (
                "/packets/0/entries/1/element/inverse".to_string(),
                "inverse",
                v2_4
            ),
        ]
    );
}

/// A buffer's keys are spelled beside `kind`, a `field` length's after its
/// field's own, so a length IR 2.0 has keeps its spelling and its digest.
#[test]
fn a_buffer_length_spells_its_keys_beside_its_kind() {
    let mut from = FromField::new("n");
    from.multiply = Some(2);
    from.add = Some(-1);
    let spelled = |length: ByteLength| serde_json::to_string(&length).unwrap();
    assert_eq!(
        spelled(ByteLength::from_field(from)),
        r#"{"kind":"field","field":"n","multiply":2,"add":-1}"#
    );
    assert_eq!(
        spelled(ByteLength::field_terminated("n", 0)),
        r#"{"kind":"field","field":"n","terminator":0}"#
    );
    assert_eq!(
        spelled(ByteLength::field_leading("n", 16)),
        r#"{"kind":"field","field":"n","leading_size_bits":16}"#
    );
    assert_eq!(
        spelled(ByteLength::fixed_leading(8, 8)),
        r#"{"kind":"fixed","bytes":8,"leading_size_bits":8}"#
    );
    let read: ByteLength = serde_json::from_value(
        json!({ "kind": "field", "field": "n", "add": 3, "terminator": 255 }),
    )
    .unwrap();
    let mut from = FromField::new("n");
    from.add = Some(3);
    assert_eq!(
        read,
        ByteLength::Field {
            from,
            terminator: Some(255),
            leading_size_bits: None
        }
    );
}

/// A size tag in a buffer needs IR 2.5, as does a terminator in a buffer a
/// field gives the length of; a fixed buffer has taken a terminator since
/// 2.0. In a field, after its other features; in a scalar element too.
#[test]
fn a_size_tag_or_a_field_buffers_terminator_needs_2_5() {
    let v2_5 = IrVersion::new(2, 5);
    let string = |length: ByteLength| {
        let mut field = Field::new("s", ScalarType::String);
        field.length = Some(length);
        Entry::Field(field)
    };
    let mut set = Set::new("s", "f");
    let mut packet = Packet::new("P");
    packet.entries = vec![
        string(ByteLength::fixed_terminated(4, 0)),
        string(ByteLength::field("n")),
    ];
    set.packets.push(packet.clone());
    assert_eq!(set.needs(), []);

    let mut element = ScalarElement::new(ScalarType::Bytes);
    element.length = Some(ByteLength::fixed_leading(3, 8));
    let mut linked = Field::new("t", ScalarType::String);
    linked.length = Some(ByteLength::field_leading("n", 8));
    linked.link = Some("seq".to_string());
    packet.entries = vec![
        string(ByteLength::field_terminated("n", 0)),
        Entry::Array(ArrayEntry::new("a", Element::Scalar(element))),
    ];
    set.packets = vec![packet];
    set.commands
        .push(CommandPacket::new("C", "c", vec![Entry::Field(linked)]));
    let needs: Vec<(String, &str, IrVersion)> = set
        .needs()
        .into_iter()
        .map(|need| (need.pointer, need.feature, need.version))
        .collect();
    assert_eq!(
        needs,
        [
            (
                "/packets/0/entries/0/length/terminator".to_string(),
                "terminator",
                v2_5
            ),
            (
                "/packets/0/entries/1/element/length/leading_size_bits".to_string(),
                "leading_size_bits",
                v2_5
            ),
            (
                "/commands/0/entries/0/link".to_string(),
                "link",
                IrVersion::new(2, 4)
            ),
            (
                "/commands/0/entries/0/length/leading_size_bits".to_string(),
                "leading_size_bits",
                v2_5
            ),
        ]
    );
    assert_eq!(set.need().unwrap().version, v2_5);
}

/// An array element spells its count and its own element beside its kind,
/// as an entry does.
#[test]
fn an_array_element_spells_its_keys_beside_its_kind() {
    let mut scalar = ScalarElement::new(ScalarType::Uint);
    scalar.size_bits = Some(4);
    let inner = ArrayElement::new(Element::Scalar(scalar)).with_count(Count::field("cols"));
    let mut grid = ArrayEntry::new("grid", Element::Array(inner));
    grid.count = Some(Count::fixed(2));
    let text = serde_json::to_string(&grid).unwrap();
    assert_eq!(
        text,
        r#"{"name":"grid","count":{"kind":"fixed","count":2},"element":{"kind":"array","count":{"kind":"field","field":"cols"},"element":{"kind":"scalar","type":"uint","size_bits":4}}}"#
    );
    let read: ArrayEntry = serde_json::from_str(&text).unwrap();
    assert_eq!(read, grid);
    assert_eq!(
        read.counts(),
        [Some(&Count::fixed(2)), Some(&Count::field("cols"))]
    );
    assert_eq!(read.element.array_levels(), 1);
    assert!(matches!(read.element.innermost(), Element::Scalar(_)));
    // A JSON array's arrays have no count.
    let json: Element = serde_json::from_value(
        json!({ "kind": "array", "element": { "kind": "struct", "name": "cell" } }),
    )
    .unwrap();
    assert_eq!(
        json,
        Element::Array(ArrayElement::new(Element::struct_type("cell")))
    );
}

/// An array whose element is an array needs IR 2.5, at its element's
/// kind, before the keys of the scalars its innermost arrays hold.
#[test]
fn an_array_of_arrays_needs_2_5() {
    let mut scalar = ScalarElement::new(ScalarType::Int);
    scalar.signed = Some(Signed::SignMagnitude);
    let mut inner = ArrayElement::new(Element::Scalar(scalar));
    inner.count = Some(Count::fixed(3));
    let mut middle = ArrayElement::new(Element::Array(inner));
    middle.count = Some(Count::fixed(2));
    let mut set = Set::new("s", "f");
    let mut packet = Packet::new("P");
    packet.entries = vec![Entry::Array(ArrayEntry::new(
        "cube",
        Element::Array(middle),
    ))];
    set.packets.push(packet);
    let needs: Vec<(String, &str, IrVersion)> = set
        .needs()
        .into_iter()
        .map(|need| (need.pointer, need.feature, need.version))
        .collect();
    assert_eq!(
        needs,
        [
            (
                "/packets/0/entries/0/element/kind".to_string(),
                "array",
                IrVersion::new(2, 5)
            ),
            (
                "/packets/0/entries/0/element/element/element/signed".to_string(),
                "signed",
                IrVersion::new(2, 1)
            ),
        ]
    );
    assert_eq!(set.need().unwrap().feature, "array");
}

/// An entry after one that reads to the end of a packet needs IR 2.5, at
/// the first such entry, before its own keys; a struct type's never does,
/// since validation refuses reading to the end there.
#[test]
fn an_entry_after_one_that_reads_to_the_end_needs_2_5() {
    let mut name = Field::new("name", ScalarType::String);
    name.length = Some(ByteLength::Remaining {});
    let mut sign = Field::new("sign", ScalarType::Int);
    sign.size_bits = Some(8);
    sign.signed = Some(Signed::SignMagnitude);
    let mut tail = Field::new("tail", ScalarType::Uint);
    tail.size_bits = Some(8);
    let entries = vec![Entry::Field(name), Entry::Field(sign), Entry::Field(tail)];
    let mut set = Set::new("s", "f");
    set.types
        .insert("t".to_string(), StructType::new(entries.clone()));
    let mut packet = Packet::new("P");
    packet.entries = entries.clone();
    set.packets.push(packet);
    set.commands.push(CommandPacket::new("C", "c", entries));
    let needs: Vec<(String, &str, IrVersion)> = set
        .needs()
        .into_iter()
        .map(|need| (need.pointer, need.feature, need.version))
        .collect();
    let (v2_1, v2_5) = (IrVersion::new(2, 1), IrVersion::new(2, 5));
    assert_eq!(
        needs,
        [
            ("/types/t/entries/1/signed".to_string(), "signed", v2_1),
            ("/packets/0/entries/1".to_string(), "trailing", v2_5),
            ("/packets/0/entries/1/signed".to_string(), "signed", v2_1),
            ("/commands/0/entries/1".to_string(), "trailing", v2_5),
            ("/commands/0/entries/1/signed".to_string(), "signed", v2_1),
        ]
    );
    assert_eq!(set.need().unwrap().pointer, "/packets/0/entries/1");
    // Reading to the end with nothing after it is 2.0.
    let mut alone = Set::new("s", "f");
    let mut packet = Packet::new("P");
    packet.entries = set.packets[0].entries[..1].to_vec();
    alone.packets.push(packet);
    assert_eq!(alone.need(), None);
}

/// A vendor's name needs IR 2.5 wherever it's given: a struct type's, a
/// packet's and a command packet's before their entries, an entry's before
/// its other keys; padding has no name to give one for.
#[test]
fn a_vendor_name_needs_2_5() {
    let named = |name: &str| Some(name.to_string());
    let mut sign = Field::new("sign", ScalarType::Int);
    sign.size_bits = Some(8);
    sign.signed = Some(Signed::SignMagnitude);
    sign.vendor_name = named("Sign");
    let mut ty = StructType::new(vec![Entry::Field(sign.clone())]);
    ty.vendor_name = named("Record");
    let mut packet = Packet::new("HK");
    packet.vendor_name = named("Housekeeping");
    packet.entries = vec![Entry::Field(sign.clone())];
    let mut command = CommandPacket::new("C", "c", vec![Entry::Field(sign)]);
    command.vendor_name = named("Command");
    let mut set = Set::new("s", "f");
    set.types.insert("t".to_string(), ty);
    set.packets.push(packet);
    set.commands.push(command);
    let needs: Vec<(String, &str)> = set
        .needs()
        .into_iter()
        .map(|need| {
            let version = if need.feature == "signed" {
                "2.1"
            } else {
                "2.5"
            };
            assert_eq!(need.version.to_string(), version, "{}", need.pointer);
            (need.pointer, need.feature)
        })
        .collect();
    assert_eq!(
        needs,
        [
            ("/types/t/vendor_name".to_string(), "vendor_name"),
            ("/types/t/entries/0/vendor_name".to_string(), "vendor_name"),
            ("/types/t/entries/0/signed".to_string(), "signed"),
            ("/packets/0/vendor_name".to_string(), "vendor_name"),
            (
                "/packets/0/entries/0/vendor_name".to_string(),
                "vendor_name"
            ),
            ("/packets/0/entries/0/signed".to_string(), "signed"),
            ("/commands/0/vendor_name".to_string(), "vendor_name"),
            (
                "/commands/0/entries/0/vendor_name".to_string(),
                "vendor_name"
            ),
            ("/commands/0/entries/0/signed".to_string(), "signed"),
        ]
    );
    assert_eq!(set.need().unwrap().pointer, "/types/t/vendor_name");
    // It round trips, written only where it's given.
    let json = serde_json::to_value(&set).unwrap();
    assert_eq!(json["packets"][0]["vendor_name"], "Housekeeping");
    assert!(
        json["packets"][0]["entries"][0]
            .get("vendor_name")
            .is_some()
    );
    let back: Set = serde_json::from_value(json).unwrap();
    assert_eq!(back, set);
    let plain = serde_json::to_value(Packet::new("HK")).unwrap();
    assert!(plain.get("vendor_name").is_none());
}

/// A unit that names the gauss needs IR 2.6 wherever it is: a param's, an
/// argument's, a packet's own limits', a field's, and an element's in an
/// array of arrays too. A unit IR 2.0 has needs nothing, and neither does
/// text that's no unit, which validation refuses.
#[test]
fn a_unit_in_gauss_needs_2_6() {
    let with = |unit: &str| -> (Catalog, Set) {
        let catalog = json!({
            "params": { "mag/x": { "type": "f64", "unit": unit }, "mag.y": { "type": "f64" } },
            "commands": { "mag.bias": { "arguments": [
                { "name": "on", "type": "bool" },
                { "name": "field", "type": "f64", "unit": unit }
            ] } }
        });
        let field = |name: &str| {
            json!({ "kind": "field", "name": name, "type": "int", "size_bits": 16, "unit": unit,
                    "signed": "sign_magnitude" })
        };
        let scalar = json!({ "kind": "scalar", "type": "int", "size_bits": 16, "unit": unit });
        let count = json!({ "kind": "fixed", "count": 2 });
        let set = json!({
            "name": "s", "family": "f",
            "types": { "t": { "entries": [field("a")] } },
            "packets": [{ "name": "P", "entries": [
                field("b"),
                { "kind": "array", "name": "c", "count": count,
                  "element": { "kind": "array", "count": count, "element": scalar } }
            ] }],
            "commands": [{ "name": "C", "canonical": "mag.bias",
                           "arguments": { "field": { "unit": unit, "states": ["A"] } },
                           "entries": [field("d")] }]
        });
        (
            serde_json::from_value(catalog).unwrap(),
            serde_json::from_value(set).unwrap(),
        )
    };
    let shown = |needs: Vec<Need>| -> Vec<String> {
        needs
            .into_iter()
            .filter(|need| need.version == IrVersion::new(2, 6))
            .map(|need| format!("{} {}", need.feature, need.pointer))
            .collect()
    };
    for unit in ["G", "mG"] {
        let (catalog, set) = with(unit);
        assert_eq!(
            shown(catalog.needs()),
            [
                "gauss /params/mag~1x/unit",
                "gauss /commands/mag.bias/arguments/1/unit"
            ]
        );
        assert_eq!(
            shown(set.needs()),
            [
                "gauss /types/t/entries/0/unit",
                "gauss /packets/0/entries/0/unit",
                "gauss /packets/0/entries/1/element/element/unit",
                "gauss /commands/0/arguments/field/unit",
                "gauss /commands/0/entries/0/unit",
            ]
        );
        assert_eq!(set.need().unwrap().pointer, "/types/t/entries/0/unit");
    }
    for unit in ["uT", "GHz", "{G}", "gauss"] {
        let (catalog, set) = with(unit);
        assert_eq!(shown(catalog.needs()), [""; 0], "{unit}");
        assert_eq!(shown(set.needs()), [""; 0], "{unit}");
    }
}

/// A link value needs IR 2.4: a family that declares one, and a field that
/// holds one, after the field's `signed` and `inverse`.
#[test]
fn a_link_value_needs_2_4() {
    let v2_4 = IrVersion::new(2, 4);
    let mut family = Family::new(
        "f",
        Encoding::Binary,
        Locator::Fixed {
            value: "a".to_string(),
        },
    );
    assert_eq!(family.need(), None);
    family.link = vec!["seq".to_string()];
    let need = family.need().unwrap();
    assert_eq!(
        (need.pointer.as_str(), need.feature, need.version),
        ("/link", "link", v2_4)
    );

    let mut field = Field::new("seq", ScalarType::Int);
    field.size_bits = Some(16);
    field.signed = Some(Signed::SignMagnitude);
    field.link = Some("seq".to_string());
    let mut set = Set::new("s", "f");
    set.commands
        .push(CommandPacket::new("C", "c", vec![Entry::Field(field)]));
    let needs: Vec<(String, &str, IrVersion)> = set
        .needs()
        .into_iter()
        .map(|need| (need.pointer, need.feature, need.version))
        .collect();
    assert_eq!(
        needs,
        [
            (
                "/commands/0/entries/0/signed".to_string(),
                "signed",
                IrVersion::new(2, 1)
            ),
            ("/commands/0/entries/0/link".to_string(), "link", v2_4),
        ]
    );
}

/// A family's `bit_order` needs IR 2.6, before its alias and link values;
/// a family without one doesn't write the key.
#[test]
fn a_bit_order_needs_2_6() {
    let mut family = Family::new("f", Encoding::Binary, Locator::fixed("a"));
    family.byte_order = Some(ByteOrder::Little);
    assert!(!canonical(&family).contains("bit_order"));
    family.link = vec!["seq".to_string()];
    family.bit_order = Some(BitOrder::LsbFirst);
    let need = family.need().unwrap();
    assert_eq!(
        (need.pointer.as_str(), need.feature, need.version),
        ("/bit_order", "bit_order", IrVersion::new(2, 6))
    );
    let text = canonical(&family);
    assert!(text.contains(r#""bit_order":"lsb_first""#), "{text}");
    let back: Family = serde_json::from_str(&text).unwrap();
    assert_eq!(back, family);
}

/// An align needs IR 2.6, in a struct type, a packet and a command packet,
/// where it holds nothing but its kind.
#[test]
fn an_align_needs_2_6() {
    let align = || vec![Entry::Align(Align::new())];
    assert_eq!(canonical(&align()[0]), r#"{"kind":"align"}"#);
    let mut set = Set::new("s", "f");
    set.types.insert("t".to_string(), StructType::new(align()));
    let mut packet = Packet::new("P");
    packet.entries = align();
    set.packets.push(packet);
    set.commands.push(CommandPacket::new("C", "c", align()));
    let needs: Vec<(String, &str, IrVersion)> = set
        .needs()
        .into_iter()
        .map(|need| (need.pointer, need.feature, need.version))
        .collect();
    let v2_6 = IrVersion::new(2, 6);
    assert_eq!(
        needs,
        [
            ("/types/t/entries/0/kind".to_string(), "align", v2_6),
            ("/packets/0/entries/0/kind".to_string(), "align", v2_6),
            ("/commands/0/entries/0/kind".to_string(), "align", v2_6),
        ]
    );
}

/// A field's `invalid_when` needs IR 2.6, after the field's other keys,
/// in a struct type before a packet; a field without one doesn't write
/// the key.
#[test]
fn an_invalid_when_needs_2_6() {
    let v2_6 = IrVersion::new(2, 6);
    let flagged = |name: &str| {
        let mut field = Field::new(name, ScalarType::Int);
        field.size_bits = Some(16);
        field.invalid_when = Some(Condition::compare("ok", CompareOp::Eq, 0));
        field
    };
    let plain = serde_json::to_value(Field::new("v", ScalarType::Uint)).unwrap();
    assert!(plain.get("invalid_when").is_none());
    let written = serde_json::to_value(flagged("v")).unwrap();
    assert_eq!(
        written["invalid_when"],
        json!({ "kind": "compare", "field": "ok", "op": "eq", "value": 0 })
    );
    let read: Field = serde_json::from_value(written).unwrap();
    assert_eq!(read, flagged("v"));

    let mut signed = flagged("v");
    signed.signed = Some(Signed::SignMagnitude);
    let mut set = Set::new("s", "f");
    let mut packet = Packet::new("P");
    packet.entries = vec![Entry::Field(signed)];
    set.packets.push(packet);
    set.types.insert(
        "t".to_string(),
        StructType::new(vec![Entry::Field(flagged("w"))]),
    );
    let needs: Vec<(String, &str, IrVersion)> = set
        .needs()
        .into_iter()
        .map(|need| (need.pointer, need.feature, need.version))
        .collect();
    assert_eq!(
        needs,
        [
            (
                "/types/t/entries/0/invalid_when".to_string(),
                "invalid_when",
                v2_6
            ),
            (
                "/packets/0/entries/0/signed".to_string(),
                "signed",
                IrVersion::new(2, 1)
            ),
            (
                "/packets/0/entries/0/invalid_when".to_string(),
                "invalid_when",
                v2_6
            ),
        ]
    );
    assert_eq!(
        set.need().map(|need| need.pointer),
        Some("/types/t/entries/0/invalid_when".to_string())
    );
}

/// A command packet's field's `optional` needs IR 2.7, after the field's
/// other keys. A packet's, a struct type's and a command packet's array's
/// need nothing: telemetry's entries have taken the key since 2.0, and
/// validation refuses the others.
#[test]
fn an_optional_command_field_needs_2_7() {
    let optional = |name: &str| {
        let mut field = Field::new(name, ScalarType::Int);
        field.optional = Some(true);
        field
    };
    let mut signed = optional("delay");
    signed.signed = Some(Signed::SignMagnitude);
    let mut array = ArrayEntry::new(
        "list",
        Element::Scalar(ScalarElement::new(ScalarType::Uint)),
    );
    array.optional = Some(true);
    let mut set = Set::new("s", "f");
    let mut packet = Packet::new("P");
    packet.entries = vec![Entry::Field(optional("v"))];
    set.packets.push(packet);
    // A struct type telemetry uses, and one a command's array holds
    // records of.
    for name in ["t", "row"] {
        set.types.insert(
            name.to_string(),
            StructType::new(vec![Entry::Field(optional("w"))]),
        );
    }
    let command = CommandPacket::new(
        "C",
        "c.do",
        vec![
            Entry::Field(Field::new("op", ScalarType::Uint)),
            Entry::Field(signed),
            Entry::Array(array),
            Entry::Array(ArrayEntry::new("rows", Element::struct_type("row"))),
        ],
    );
    set.commands.push(command);
    let needs: Vec<(String, &str, IrVersion)> = set
        .needs()
        .into_iter()
        .map(|need| (need.pointer, need.feature, need.version))
        .collect();
    assert_eq!(
        needs,
        [
            (
                "/commands/0/entries/1/signed".to_string(),
                "signed",
                IrVersion::new(2, 1)
            ),
            (
                "/commands/0/entries/1/optional".to_string(),
                "optional",
                IrVersion::new(2, 7)
            ),
        ]
    );
    assert_eq!(
        set.need().map(|need| need.version),
        Some(IrVersion::CURRENT)
    );
    // Spelled false, which validation refuses, it's the key all the same.
    let Entry::Field(field) = &mut set.commands[0].entries[1] else {
        panic!("a field");
    };
    field.optional = Some(false);
    assert_eq!(set.need().map(|need| need.feature), Some("optional"));
}

/// A composite's `invalid` needs IR 2.6, after its packet's entries; one
/// without any doesn't write the key, and a null reads as none.
#[test]
fn a_composites_invalid_values_need_2_6() {
    let v2_6 = IrVersion::new(2, 6);
    let members = vec!["vx".to_string(), "vy".to_string(), "vz".to_string()];
    let plain = Composite::new("nav.vel", Frame::Ecef, members.clone());
    assert!(
        serde_json::to_value(&plain)
            .unwrap()
            .get("invalid")
            .is_none()
    );
    let mut zeros = plain.clone();
    zeros.invalid = vec![vec![Scalar::Int(0); 3]];
    let written = serde_json::to_value(&zeros).unwrap();
    assert_eq!(written["invalid"], json!([[0, 0, 0]]));
    let read: Composite = serde_json::from_value(written).unwrap();
    assert_eq!(read, zeros);
    let null: Composite = serde_json::from_value(json!({
        "canonical": "nav.vel", "frame": "ECEF", "members": members, "invalid": null
    }))
    .unwrap();
    assert_eq!(null, plain);

    let mut field = Field::new("vx", ScalarType::Int);
    field.signed = Some(Signed::SignMagnitude);
    let mut set = Set::new("s", "f");
    for composite in [plain, zeros] {
        let mut packet = Packet::new("P");
        packet.entries = vec![Entry::Field(field.clone())];
        packet.composites = vec![composite];
        set.packets.push(packet);
    }
    let needs: Vec<(String, &str, IrVersion)> = set
        .needs()
        .into_iter()
        .map(|need| (need.pointer, need.feature, need.version))
        .collect();
    let signed = |p: usize| {
        (
            format!("/packets/{p}/entries/0/signed"),
            "signed",
            IrVersion::new(2, 1),
        )
    };
    assert_eq!(
        needs,
        [
            signed(0),
            signed(1),
            (
                "/packets/1/composites/0/invalid".to_string(),
                "composite invalid",
                v2_6
            ),
        ]
    );
}

mod narrowing {
    use super::*;
    use proptest::option;
    use proptest::prelude::*;

    type Ends = (Option<i64>, Option<i64>);

    fn range((min, max): Ends) -> Option<ArgumentRange> {
        (min.is_some() || max.is_some())
            .then(|| ArgumentRange::new(min.map(Literal::Int), max.map(Literal::Int)))
    }

    fn allows((min, max): Ends, value: i64) -> bool {
        min.is_none_or(|min| value >= min) && max.is_none_or(|max| value <= max)
    }

    proptest! {
        #[test]
        fn a_narrowed_enum_takes_the_states_both_list(
            accepted in proptest::collection::btree_set(0usize..5, 1..=5),
            order in Just((0usize..5).collect::<Vec<_>>()).prop_shuffle(),
        ) {
            let states: Vec<String> = (0..5).map(|k| format!("S{k}")).collect();
            let mut argument = Argument::new("e", ParamType::Enum);
            argument.states = states.clone();
            // The packet's list in any order: narrowing keeps the catalog's.
            let mut packet = PacketArgument::new();
            packet.states = Some(
                order
                    .iter()
                    .filter(|k| accepted.contains(k))
                    .map(|k| states[*k].clone())
                    .collect(),
            );
            let narrowed = argument.narrowed(&packet).unwrap();
            let expected: Vec<String> = accepted.iter().map(|k| states[*k].clone()).collect();
            prop_assert_eq!(narrowed.states, expected);
        }

        #[test]
        fn a_narrowed_range_allows_what_both_ranges_allow(
            ours in (option::of(-20i64..20), option::of(-20i64..20)),
            theirs in (option::of(-20i64..20), option::of(-20i64..20)),
        ) {
            let mut argument = Argument::new("n", ParamType::I64);
            argument.range = range(ours);
            let mut packet = PacketArgument::new();
            packet.range = range(theirs);
            let both = |value: i64| allows(ours, value) && allows(theirs, value);
            match argument.narrowed(&packet) {
                Err(problem) => {
                    prop_assert_eq!(problem, NarrowError::Disjoint);
                    prop_assert!(!(-25..25).any(both), "{ours:?} {theirs:?}");
                }
                Ok(narrowed) => {
                    let Some(RangeEnds::Integers(min, max)) = narrowed.range_ends() else {
                        panic!("an i64 argument has integer ends");
                    };
                    for value in -25i64..25 {
                        let narrow = (min.and_then(|m| i64::try_from(m).ok()), max.and_then(|m| i64::try_from(m).ok()));
                        prop_assert_eq!(allows(narrow, value), both(value), "{}", value);
                    }
                }
            }
        }
    }
}

/// `as_str` is how serde spells each frame and time unit, which artifacts
/// and results write.
#[test]
fn frames_and_time_units_are_spelled_as_serde_spells_them() {
    let frames = [
        Frame::Ecef,
        Frame::EciJ2000,
        Frame::Body,
        Frame::Ned,
        Frame::Enu,
        Frame::Geodetic,
    ];
    for frame in frames {
        assert_eq!(serde_json::to_value(frame).unwrap(), json!(frame.as_str()));
    }
    for unit in [TimeUnit::S, TimeUnit::Ms, TimeUnit::Us, TimeUnit::Ns] {
        assert_eq!(serde_json::to_value(unit).unwrap(), json!(unit.as_str()));
    }
}

/// A packet's length a field holds is a third kind, spelled as a count from
/// a field is; a command packet takes any kind. Both need IR 2.5: the
/// packet's at its length's kind, the command packet's at its length,
/// after its `arguments` and before its entries.
#[test]
fn a_length_field_and_a_command_length_need_2_5() {
    let length: Length =
        serde_json::from_value(json!({ "kind": "field", "field": "len", "add": 7 })).unwrap();
    let mut from = FromField::new("len");
    from.add = Some(7);
    assert_eq!(length, Length::from_field(from.clone()));
    assert_eq!(length.length_field(), Some(&from));
    assert_eq!(
        serde_json::to_value(Length::field("len")).unwrap(),
        json!({ "kind": "field", "field": "len" })
    );
    assert_eq!(Length::exact(4).length_field(), None);

    let v2_5 = IrVersion::new(2, 5);
    let mut set = Set::new("s", "f");
    let mut packet = Packet::new("P");
    packet.length = Some(Length::exact(4));
    set.packets.push(packet.clone());
    assert_eq!(set.need(), None);
    packet.length = Some(length);
    set.packets.push(packet);
    let mut command = CommandPacket::new("C", "c", Vec::new());
    command.length = Some(Length::at_least(2));
    command
        .arguments
        .insert("a".to_string(), PacketArgument::new());
    set.commands.push(command);
    let needs: Vec<(String, &str, IrVersion)> = set
        .needs()
        .into_iter()
        .map(|need| (need.pointer, need.feature, need.version))
        .collect();
    assert_eq!(
        needs,
        [
            ("/packets/1/length/kind".to_string(), "field", v2_5),
            (
                "/commands/0/arguments".to_string(),
                "arguments",
                IrVersion::new(2, 2)
            ),
            ("/commands/0/length".to_string(), "length", v2_5),
        ]
    );
    let json = serde_json::to_value(&set).unwrap();
    assert_eq!(
        json["commands"][0]["length"],
        json!({ "kind": "at_least", "bytes": 2 })
    );
    assert_eq!(serde_json::from_value::<Set>(json).unwrap(), set);
}

#[test]
fn significance_and_verifiers_need_2_5_and_read_as_written() {
    let json = json!({
        "name": "FIRE", "canonical": "prop.fire",
        "significance": { "level": "critical", "reason": "Fires the main engine" },
        "verifiers": [
            { "stage": "accepted", "name": "ack",
              "when": { "kind": "packet", "packet": "ACK" },
              "window": { "start_ms": 0, "stop_ms": 2000, "relative_to": "release" } },
            { "stage": "complete",
              "when": { "kind": "all", "conditions": [
                  { "kind": "compare", "param": "prop.valve", "op": "eq", "value": "OPEN" },
                  { "kind": "change", "param": "prop.burns", "by": 1 } ] },
              "window": { "start_ms": 0, "stop_ms": 30000.5, "relative_to": "last_passed" } }
        ]
    });
    let packet: CommandPacket = serde_json::from_value(json.clone()).unwrap();
    let mut significance = Significance::new(SignificanceLevel::Critical);
    significance.reason = Some("Fires the main engine".to_string());
    let mut ack = Verifier::new(
        VerifierStage::Accepted,
        VerifierCondition::packet("ACK"),
        CheckWindow::new(0.0, 2000.0, WindowStart::Release),
    );
    ack.name = Some("ack".to_string());
    let done = Verifier::new(
        VerifierStage::Complete,
        VerifierCondition::all(vec![
            VerifierCondition::compare("prop.valve", CompareOp::Eq, Literal::Str("OPEN".into())),
            VerifierCondition::change("prop.burns", 1.0),
        ]),
        CheckWindow::new(0.0, 30000.5, WindowStart::LastPassed),
    );
    let mut expected = CommandPacket::new("FIRE", "prop.fire", Vec::new());
    expected.significance = Some(significance);
    expected.verifiers = vec![ack, done];
    assert_eq!(packet, expected);
    // Written as read: canonical JSON writes 2000.0 as 2000.
    assert_eq!(
        to_canonical_string(&serde_json::to_value(&packet).unwrap()).unwrap(),
        to_canonical_string(&json).unwrap()
    );

    let mut set = Set::new("s", "f");
    set.commands
        .push(CommandPacket::new("PLAIN", "x", Vec::new()));
    assert_eq!(set.need(), None);
    set.commands.push(packet);
    let needs: Vec<(String, &str)> = set
        .needs()
        .into_iter()
        .map(|need| (need.pointer, need.feature))
        .collect();
    assert_eq!(
        needs,
        [
            ("/commands/1/significance".to_string(), "significance"),
            ("/commands/1/verifiers".to_string(), "verifiers"),
        ]
    );
    assert_eq!(
        set.need().map(|need| need.version),
        Some(IrVersion::new(2, 5))
    );

    // Levels compare least first.
    let levels = ["none", "watch", "warning", "distress", "critical", "severe"]
        .map(|level| serde_json::from_value::<SignificanceLevel>(json!(level)).unwrap());
    assert!(levels.windows(2).all(|pair| pair[0] < pair[1]));
    // XTCE 1.2's names, and anything else, aren't levels.
    for other in ["normal", "vital", "forbidden", "user1", "Critical"] {
        assert!(serde_json::from_value::<SignificanceLevel>(json!(other)).is_err());
    }
    for (key, value) in [
        ("stage", json!("sent")),
        (
            "window",
            json!({ "start_ms": 0, "stop_ms": 1, "relative_to": "previous" }),
        ),
        ("window", json!({ "stop_ms": 1, "relative_to": "release" })),
        (
            "when",
            json!({ "kind": "compare", "param": "p", "op": "eq", "value": 1, "x": 1 }),
        ),
    ] {
        let mut wrong = json["verifiers"][0].clone();
        wrong[key] = value;
        assert!(serde_json::from_value::<Verifier>(wrong).is_err(), "{key}");
    }
}

#[test]
fn ir_spellings_are_what_serde_writes() {
    fn spelled<T: Serialize>(value: T, text: &str) {
        assert_eq!(serde_json::to_value(value).unwrap(), json!(text));
    }
    use SignificanceLevel as L;
    for level in [
        L::None,
        L::Watch,
        L::Warning,
        L::Distress,
        L::Critical,
        L::Severe,
    ] {
        spelled(level, level.as_str());
    }
    use VerifierStage as S;
    for stage in [
        S::TransferredToRange,
        S::SentFromRange,
        S::Received,
        S::Accepted,
        S::Queued,
        S::Execution,
        S::Complete,
        S::Failed,
    ] {
        spelled(stage, stage.as_str());
    }
    for start in [WindowStart::Release, WindowStart::LastPassed] {
        spelled(start, start.as_str());
    }
    use CompareOp as O;
    for op in [
        O::Eq,
        O::Ne,
        O::Lt,
        O::Le,
        O::Gt,
        O::Ge,
        O::MaskAny,
        O::MaskAll,
    ] {
        spelled(op, op.as_str());
    }
}

/// A piecewise conversion needs IR 2.6, as a conversion and as an inverse,
/// in a command packet too; a segment writes the ends it has.
#[test]
fn a_piecewise_conversion_needs_2_6() {
    let v2_6 = IrVersion::new(2, 6);
    let mut low = Segment::new(Conversion::linear(0.5, 0.0));
    low.below = Some(10.0);
    let mut high = Segment::new(Conversion::poly(vec![1.0, 2.0]));
    high.min = Some(10.0);
    high.max = Some(20.0);
    let piecewise = Conversion::piecewise(vec![low, high]);
    let written = serde_json::to_value(&piecewise).unwrap();
    assert_eq!(
        written,
        json!({ "kind": "piecewise", "segments": [
            { "below": 10.0, "conversion": { "kind": "linear", "scale": 0.5, "offset": 0.0 } },
            { "min": 10.0, "max": 20.0,
              "conversion": { "kind": "poly", "coefficients": [1.0, 2.0] } }
        ] })
    );
    let read: Conversion = serde_json::from_value(written.clone()).unwrap();
    assert_eq!(read, piecewise);
    // A null end is none, and a key that isn't a segment's is refused, as
    // is an end no JSON number is.
    let mut null = written.clone();
    null["segments"][0]["min"] = Value::Null;
    assert_eq!(
        serde_json::from_value::<Conversion>(null).unwrap(),
        piecewise
    );
    let mut unknown = written;
    unknown["segments"][0]["to"] = json!(1);
    assert!(serde_json::from_value::<Conversion>(unknown).is_err());
    let mut endless = Segment::new(Conversion::linear(1.0, 0.0));
    endless.above = Some(f64::NEG_INFINITY);
    assert!(serde_json::to_value(endless).is_err());

    let mut field = Field::new("v", ScalarType::Uint);
    field.conversion = Some(piecewise.clone());
    field.inverse = Some(piecewise.clone());
    let mut scalar = ScalarElement::new(ScalarType::Uint);
    scalar.conversion = Some(piecewise.clone());
    let mut set = Set::new("s", "f");
    let mut packet = Packet::new("P");
    packet.entries.push(Entry::Field(field.clone()));
    let mut samples = ArrayEntry::new("samples", Element::Scalar(scalar));
    samples.count = Some(Count::fixed(2));
    packet.entries.push(Entry::Array(samples));
    set.packets.push(packet);
    let entries = vec![Entry::Field(field)];
    set.commands.push(CommandPacket::new("C", "c.c", entries));
    let needs: Vec<(String, &str, IrVersion)> = set
        .needs()
        .into_iter()
        .map(|need| (need.pointer, need.feature, need.version))
        .collect();
    let at = |pointer: &str| (pointer.to_string(), "piecewise", v2_6);
    assert_eq!(
        needs,
        [
            at("/packets/0/entries/0/conversion/kind"),
            (
                "/packets/0/entries/0/inverse".to_string(),
                "inverse",
                IrVersion::new(2, 4)
            ),
            at("/packets/0/entries/0/inverse/kind"),
            at("/packets/0/entries/1/element/conversion/kind"),
            at("/commands/0/entries/0/conversion/kind"),
            at("/commands/0/entries/0/inverse/kind"),
        ]
    );
}
