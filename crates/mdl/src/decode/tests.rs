use proptest::prelude::*;
use serde_json::json;

use super::*;
use crate::artifact::{Artifacts, Written, build};
use crate::bindings::Bindings;
use crate::ir::Artifact;
use crate::message::Payload;
use crate::read::{Loaded, read_artifact, read_bundle};
use crate::time::Timestamp;
use crate::validate::validate;

const FULL_BUNDLE: &str = include_str!("../../tests/fixtures/full_bundle.json");

/// The fixture plus a family for identification: a fixed alias and four
/// packets keyed by their own fields.
fn bundle() -> Json {
    let mut value: Json = serde_json::from_str(FULL_BUNDLE).unwrap();
    // BUS also reports a temperature, but not always.
    value["sets"][1]["packets"][0]["entries"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "kind": "field", "name": "temp", "type": "float",
                      "pointer": "/temp", "optional": true }));
    // The legacy boot clock reads all ones until it's synced.
    value["sets"][2]["packets"][0]["entries"][1]["invalid"] = json!([4294967295_u32]);
    // And, when it has them, bus current at 100 Hz.
    value["sets"][1]["packets"][0]["entries"]
        .as_array_mut()
        .unwrap()
        .push(
            json!({ "kind": "array", "name": "currents", "pointer": "/i", "optional": true,
                      "element": { "kind": "scalar", "type": "float", "unit": "A" },
                      "canonical": "eps.bus_current", "sample_interval_ms": 10.0 }),
        );
    let field =
        |name: &str| json!({ "kind": "field", "name": name, "type": "uint", "size_bits": 8 });
    value["families"].as_array_mut().unwrap().push(json!({
        "name": "ident",
        "encoding": "binary",
        "byte_order": "big",
        "alias": { "kind": "fixed", "value": "x" }
    }));
    value["sets"].as_array_mut().unwrap().push(json!({
        "name": "ident_v1",
        "family": "ident",
        "packets": [
            { "name": "GENERIC", "entries": [field("kind")] },
            { "name": "TYPE1", "identify": { "kind": 1 }, "entries": [field("kind")] },
            {
                "name": "TYPE1_SUB2",
                "identify": { "kind": 1, "sub": 2 },
                "entries": [field("kind"), field("sub")]
            },
            {
                "name": "LATE",
                "identify": { "kind": 3, "late": 7 },
                "entries": [
                    field("kind"),
                    { "kind": "field", "name": "name", "type": "string",
                      "length": { "kind": "terminator", "byte": 0 } },
                    field("late"),
                    { "kind": "field", "name": "body", "type": "bytes",
                      "length": { "kind": "fixed", "bytes": 4 } }
                ]
            },
            {
                "name": "CHECKED",
                "identify": { "kind": 6 },
                "entries": [
                    field("kind"),
                    { "kind": "field", "name": "data", "type": "uint", "size_bits": 16 },
                    { "kind": "checksum", "name": "crc",
                      "algorithm": { "kind": "crc", "width": 16, "poly": 4129, "init": 65535,
                                     "reflect_in": false, "reflect_out": false, "xor_out": 0 } }
                ]
            },
            {
                "name": "TEXTED",
                "identify": { "kind": 8 },
                "entries": [
                    field("kind"),
                    { "kind": "field", "name": "name", "type": "string",
                      "length": { "kind": "fixed", "bytes": 4 } },
                    { "kind": "checksum", "name": "crc",
                      "algorithm": { "kind": "crc", "width": 16, "poly": 4129, "init": 65535,
                                     "reflect_in": false, "reflect_out": false, "xor_out": 0 } }
                ]
            },
            {
                "name": "ISO",
                "identify": { "kind": 20 },
                "entries": [
                    field("kind"),
                    { "kind": "field", "name": "body", "type": "bytes",
                      "length": { "kind": "fixed", "bytes": 5 } },
                    { "kind": "checksum", "name": "check", "algorithm": { "kind": "iso8473" } }
                ]
            },
            {
                "name": "SUMMED",
                "identify": { "kind": 7 },
                "entries": [
                    field("kind"),
                    field("data"),
                    { "kind": "checksum", "name": "sum", "from_bits": 8,
                      "algorithm": { "kind": "sum", "width": 8 } }
                ]
            },
            {
                "name": "MIXED",
                "identify": { "kind": 9, "word": 0x0102 },
                "entries": [
                    field("kind"),
                    { "kind": "field", "name": "word", "type": "uint", "size_bits": 16,
                      "byte_order": "little" },
                    { "kind": "field", "name": "big", "type": "uint", "size_bits": 16 },
                    { "kind": "array", "name": "pair", "count": { "kind": "fixed", "count": 2 },
                      "element": { "kind": "scalar", "type": "int", "size_bits": 16,
                                   "byte_order": "little" } }
                ]
            },
            {
                "name": "NESTED",
                "identify": { "kind": 5 },
                "entries": [
                    field("kind"),
                    { "kind": "struct", "name": "pair", "struct": "pair" },
                    { "kind": "array", "name": "pairs", "count": { "kind": "fixed", "count": 2 },
                      "element": { "kind": "struct", "name": "pair" } }
                ]
            }
        ],
        "types": {
            "pair": { "entries": [
                field("len"),
                { "kind": "field", "name": "data", "type": "bytes",
                  "length": { "kind": "field", "field": "len" } }
            ] }
        }
    }));
    value
}

fn artifacts() -> Artifacts {
    artifacts_of(&bundle())
}

fn artifacts_of(bundle: &Json) -> Artifacts {
    let bundle = read_bundle(&serde_json::to_vec(bundle).unwrap())
        .unwrap()
        .value;
    build(&validate(bundle).unwrap()).unwrap()
}

fn load(written: &Written) -> Loaded<Artifact> {
    read_artifact(written.canonical.as_bytes()).unwrap()
}

fn family_sets(artifacts: &Artifacts, family: &str) -> FamilySets {
    let sets: Vec<_> = artifacts
        .sets
        .values()
        .filter(|w| matches!(&w.artifact, Artifact::Set { set, .. } if set.family == family))
        .map(load)
        .collect();
    FamilySets::new(
        &load(&artifacts.families[family]),
        &sets,
        &[load(&artifacts.catalog)],
    )
    .unwrap()
}

fn registry() -> Bindings {
    Bindings::from_toml(
        r#"
mdl_version = "2.0"

[[binding]]
family = "vendor_x"
native_id = 101
asset = "SAT-1"
effective_from = "2026-01-01T00:00:00Z"

[[binding]]
family = "vendor_j"
native_id = "PX-9"
asset = "SAT-57"
set = "vendor_j_v1"
effective_from = "2026-01-01T00:00:00Z"

[[binding]]
family = "legacy"
native_id = "box-1"
asset = "BOX-1"
set = "legacy_v1"
effective_from = "2026-01-01T00:00:00Z"

[[binding]]
family = "ident"
native_id = "x"
asset = "X-1"
set = "ident_v1"
effective_from = "2026-01-01T00:00:00Z"
"#,
    )
    .unwrap()
}

fn now() -> Timestamp {
    "2026-06-01T00:00:00Z".parse().unwrap()
}

const HK_METADATA: &[(&str, MetaValue)] =
    &[("apid", MetaValue::Uint(100)), ("fmt", MetaValue::Uint(2))];

/// A vendor_x HK payload: CUC time (6 bytes), alias 101, bus counts 742,
/// mode 1, then the variable part.
struct Hk<'t> {
    flags: u8,
    samples: &'t [i16],
    pos: Option<[i32; 3]>,
    label: &'t [u8],
    blobs: &'t [&'t [u8]],
}

impl Hk<'_> {
    fn bytes(&self) -> Vec<u8> {
        let mut out = vec![0; 6];
        out.extend_from_slice(&101_u16.to_be_bytes());
        out.extend_from_slice(&742_u16.to_be_bytes());
        out.push(0b0000_0001);
        out.push(self.flags);
        out.push(u8::try_from(self.samples.len()).unwrap());
        for sample in self.samples {
            out.extend_from_slice(&sample.to_be_bytes());
        }
        if let Some(pos) = self.pos {
            for axis in pos {
                out.extend_from_slice(&axis.to_be_bytes());
            }
        }
        out.push(u8::try_from(self.label.len()).unwrap());
        out.extend_from_slice(self.label);
        for blob in self.blobs {
            out.extend_from_slice(blob);
            out.push(0);
        }
        out
    }
}

fn decode_hk(payload: &[u8]) -> Result<Vec<(String, String)>, DecodeError> {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "vendor_x");
    let message = Message::new(Payload::Binary(payload), now()).with_metadata(HK_METADATA);
    sets.decode(&message, &registry())
        .map(|decoded| shown(&decoded.record))
}

/// A record as (name, value) text pairs, for readable assertions.
fn shown(record: &Record<'_>) -> Vec<(String, String)> {
    record
        .iter()
        .map(|(name, value)| (name.to_string(), show(value)))
        .collect()
}

fn show(value: &Value<'_>) -> String {
    match value {
        Value::Uint(n) => n.to_string(),
        Value::Int(n) => n.to_string(),
        Value::Float(x) => x.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Str(text) => format!("{text:?}"),
        Value::Bytes(bytes) => format!("{bytes:?}"),
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(show).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Record(record) => {
            let entries: Vec<String> = record
                .iter()
                .map(|(name, value)| format!("{name}: {}", show(value)))
                .collect();
            format!("{{{}}}", entries.join(", "))
        }
        Value::Null => "null".to_string(),
    }
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

fn code<T: std::fmt::Debug>(result: Result<T, DecodeError>) -> &'static str {
    match result {
        Ok(decoded) => panic!("expected an error, decoded {decoded:?}"),
        Err(err) => err.code(),
    }
}

/// What went wrong with the entry that failed.
fn problem<T: std::fmt::Debug>(result: Result<T, DecodeError>) -> Problem {
    match result {
        Err(DecodeError::Entry { problem, .. }) => problem,
        other => panic!("expected an entry's failure, got {other:?}"),
    }
}

#[test]
fn a_binary_packet_decodes_every_entry() {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "vendor_x");
    let payload = Hk {
        flags: 3,
        samples: &[100, -5],
        pos: Some([1, 2, -3]),
        label: b"ABC",
        blobs: &[b"hi", b"x"],
    }
    .bytes();
    let message = Message::new(Payload::Binary(&payload), now()).with_metadata(HK_METADATA);
    let decoded = sets.decode(&message, &registry()).unwrap();
    assert_eq!(decoded.packet.name, "HK");
    assert_eq!(decoded.route.binding.asset, "SAT-1");
    assert_eq!(
        decoded.route.def_version,
        &artifacts.sets["vendor_x_v2"].digest
    );
    assert_eq!(
        shown(&decoded.record),
        pairs(&[
            ("bus_counts", "742"),
            ("mode", "1"),
            ("flags", "3"),
            ("n", "2"),
            ("samples", "[100, -5]"),
            ("pos", "{x: 1, y: 2, z: -3}"),
            ("label_len", "3"),
            ("label", "\"ABC\""),
            ("blobs", "[[104, 105], [120]]"),
        ])
    );
}

#[test]
fn absent_entries_take_no_room() {
    // flags 0: no position (mask) and no label (flags not 2 or 3), so the
    // blobs start right after label_len.
    let payload = Hk {
        flags: 0,
        samples: &[],
        pos: None,
        label: b"",
        blobs: &[b"z"],
    }
    .bytes();
    assert_eq!(
        decode_hk(&payload).unwrap(),
        pairs(&[
            ("bus_counts", "742"),
            ("mode", "1"),
            ("flags", "0"),
            ("n", "0"),
            ("samples", "[]"),
            ("label_len", "0"),
            ("blobs", "[[122]]"),
        ])
    );
}

#[test]
fn a_binary_packet_that_cant_be_decoded_is_rejected_with_the_entry() {
    let full = Hk {
        flags: 3,
        samples: &[1],
        pos: Some([0, 0, 0]),
        label: b"ABC",
        blobs: &[b"hi"],
    }
    .bytes();

    // At least 12 bytes; the alias (bytes 6 and 7) still routes.
    let err = decode_hk(&full[..11]).unwrap_err();
    let short = DecodeError::TooShort {
        packet: "HK".into(),
        needed: 12,
        given: 11,
        exact: false,
    };
    assert_eq!(err, short);
    assert_eq!(
        err.to_string(),
        "packet HK is at least 12 bytes, but the payload has 11"
    );

    // A count far beyond the bytes left is refused before allocating.
    let mut huge = full.clone();
    huge[12] = 200;
    let err = decode_hk(&huge).unwrap_err();
    assert_eq!(err.code(), "past_end");
    assert!(err.to_string().starts_with("packet HK, samples: "), "{err}");

    let mut unterminated = full.clone();
    unterminated.pop();
    let err = decode_hk(&unterminated).unwrap_err();
    assert_eq!(
        err.to_string(),
        "packet HK, blobs[0]: no 0x00 byte ends it before the packet ends"
    );

    let mut not_ascii = full.clone();
    let label_at = not_ascii.len() - 6;
    not_ascii[label_at] = 0xC3;
    let err = decode_hk(&not_ascii).unwrap_err();
    assert_eq!(err.code(), "invalid_text");
    assert!(err.to_string().starts_with("packet HK, label: "), "{err}");
    // The error carries the encoding, and its message names it.
    let ascii = Problem::InvalidText {
        encoding: TextEncoding::Ascii,
    };
    assert!(
        matches!(&err, DecodeError::Entry { problem, .. } if *problem == ascii),
        "{err:?}"
    );
    assert!(
        err.to_string().ends_with("its bytes aren't valid ASCII"),
        "{err}"
    );

    // No packet of the set has apid 101.
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "vendor_x");
    let other: &[(&str, MetaValue)] =
        &[("apid", MetaValue::Uint(101)), ("fmt", MetaValue::Uint(2))];
    let message = Message::new(Payload::Binary(&full), now()).with_metadata(other);
    assert_eq!(code(sets.decode(&message, &registry())), "no_packet");
    // Routing errors come through as they are.
    let message = Message::new(Payload::Binary(&full), now());
    assert_eq!(
        code(sets.decode(&message, &registry())),
        "unreadable_locator"
    );
}

fn decode_json(text: &str) -> Result<Vec<(String, String)>, DecodeError> {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "vendor_j");
    let message = Message::new(Payload::Json(text.as_bytes()), now());
    sets.decode(&message, &registry())
        .map(|decoded| shown(&decoded.record))
}

#[test]
fn a_json_packet_decodes_by_pointer() {
    let text = r#"{"ch": "PWR.BUS.V", "sat": "PX-9", "t": "2026-06-01T00:00:00Z",
                   "v": 28000, "cells": [{"v": 3.7, "ok": true}, {"v": 3.5, "ok": false}]}"#;
    assert_eq!(
        decode_json(text).unwrap(),
        pairs(&[
            ("v", "28000"),
            ("cells", "[{volts: 3.7, ok: true}, {volts: 3.5, ok: false}]"),
        ])
    );
    // 28000.0 is the integer 28000, and so is any number whose nearest
    // double is (decoding.md §2.3).
    for (v, raw) in [
        ("28000.0", "28000"),
        ("28000.000000000001", "28000"),
        ("1e-400", "0"),
        ("-1e-400", "0"),
        // Halfway between two doubles: ties to even.
        ("4503599627370496.5", "4503599627370496"),
        ("4503599627370497.5", "4503599627370498"),
    ] {
        let text = format!(
            r#"{{"ch": "PWR.BUS.V", "sat": "PX-9", "t": "2026-06-01T00:00:00Z",
                  "v": {v}, "cells": []}}"#
        );
        assert_eq!(
            decode_json(&text).unwrap()[0],
            ("v".into(), raw.into()),
            "{v}"
        );
    }
}

#[test]
fn a_json_number_is_refused_only_where_it_rounds_to_infinity() {
    // decoding.md §2.3: as written it's past the largest double, but it
    // rounds to it.
    let cells = |v: &str| {
        format!(
            r#"{{"ch": "PWR.BUS.V", "sat": "PX-9", "t": "2026-06-01T00:00:00Z",
                 "v": 1, "cells": [{{"v": {v}, "ok": true}}]}}"#
        )
    };
    assert_eq!(
        decode_json(&cells("1.7976931348623158e308")).unwrap()[1],
        (
            "cells".to_string(),
            format!("[{{volts: {}, ok: true}}]", f64::MAX)
        )
    );
    assert_eq!(
        code(decode_json(&cells("1.7976931348623159e308"))),
        "invalid_json"
    );
}

#[test]
fn a_json_packet_that_cant_be_decoded_is_rejected_with_the_entry() {
    let with = |v: &str, cells: &str| {
        format!(r#"{{"ch": "PWR.BUS.V", "sat": "PX-9", "v": {v}, "cells": {cells}}}"#)
    };
    assert_eq!(
        code(decode_json(r#"{"ch": "OTHER", "sat": "PX-9"}"#)),
        "no_packet"
    );
    let missing = r#"{"ch": "PWR.BUS.V", "sat": "PX-9", "v": 1}"#;
    let err = decode_json(missing).unwrap_err();
    assert_eq!(err.to_string(), "packet BUS, cells: no value at /cells");
    assert_eq!(code(decode_json(&with("\"1\"", "[]"))), "wrong_type");
    assert_eq!(code(decode_json(&with("1.5", "[]"))), "out_of_range");
    assert_eq!(code(decode_json(&with("1e30", "[]"))), "out_of_range");
    let err = decode_json(&with(
        "1",
        r#"[{"v": 1, "ok": true}, {"v": 1, "ok": "yes"}]"#,
    ))
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "packet BUS, cells[1].ok: expected a boolean, found a string"
    );
    assert_eq!(code(decode_json(&with("1", "{}"))), "wrong_type");
}

#[test]
fn a_json_struct_or_record_needs_an_object() {
    // A struct's value and each record element are objects (decoding.md
    // §5.3), even when every entry of the struct type is optional.
    let mut bundle = bundle();
    let set = &mut bundle["sets"][1];
    assert_eq!(set["name"], "vendor_j_v1");
    set["types"]["maybe"] = json!({ "entries": [
        { "kind": "field", "name": "a", "type": "uint", "pointer": "/a", "optional": true }
    ]});
    set["packets"].as_array_mut().unwrap().push(json!({
        "name": "BOXED",
        "identify": { "/ch": "BOX" },
        "entries": [{ "kind": "struct", "name": "box", "struct": "maybe", "pointer": "/box" }]
    }));
    let artifacts = artifacts_of(&bundle);
    let sets = family_sets(&artifacts, "vendor_j");
    let decode = |text: &str| {
        sets.decode(
            &Message::new(Payload::Json(text.as_bytes()), now()),
            &registry(),
        )
        .map(|decoded| shown(&decoded.record))
    };
    let boxed = |value: &str| {
        format!(r#"{{"ch": "BOX", "sat": "PX-9", "t": "2026-06-01T00:00:00Z", "box": {value}}}"#)
    };
    assert_eq!(
        decode(&boxed(r#"{"a": 1}"#)).unwrap(),
        pairs(&[("box", "{a: 1}")])
    );
    assert_eq!(decode(&boxed("{}")).unwrap(), pairs(&[("box", "{}")]));
    for (value, found) in [
        ("5", "a number"),
        ("[{\"a\": 1}]", "an array"),
        ("\"a\"", "a string"),
        ("true", "a boolean"),
    ] {
        let err = decode(&boxed(value)).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("packet BOXED, box: expected an object, found {found}")
        );
    }
    let err = decode_json(
        r#"{"ch": "PWR.BUS.V", "sat": "PX-9", "v": 1, "cells": [{"v": 1, "ok": true}, 7]}"#,
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "packet BUS, cells[1]: expected an object, found a number"
    );
}

#[test]
fn json_errors_name_json_types_and_the_field_type() {
    let mut bundle = bundle();
    let set = &mut bundle["sets"][1];
    assert_eq!(set["name"], "vendor_j_v1");
    set["packets"].as_array_mut().unwrap().push(json!({
        "name": "WIDE",
        "identify": { "/ch": "WIDE" },
        "entries": [
            { "kind": "field", "name": "u", "type": "uint", "pointer": "/u" },
            { "kind": "field", "name": "i", "type": "int", "pointer": "/i" }
        ]
    }));
    let artifacts = artifacts_of(&bundle);
    let sets = family_sets(&artifacts, "vendor_j");
    let decode = |u: &str, i: &str| {
        let text = format!(r#"{{"ch": "WIDE", "sat": "PX-9", "u": {u}, "i": {i}}}"#);
        let message = Message::new(Payload::Json(text.as_bytes()), now());
        sets.decode(&message, &registry())
            .map(|decoded| shown(&decoded.record))
    };
    let wrong = |expected, found| Problem::WrongType { expected, found };

    // Any number field takes a number; which numbers is out_of_range's
    // to say.
    assert_eq!(
        problem(decode(r#""7""#, "0")),
        wrong(JsonType::Number, JsonType::String)
    );
    assert_eq!(
        decode(r#""7""#, "0").unwrap_err().to_string(),
        "packet WIDE, u: expected a number, found a string"
    );
    assert_eq!(
        problem(decode("0", "[7]")),
        wrong(JsonType::Number, JsonType::Array)
    );
    let unsigned = Problem::OutOfRange {
        value: "-1".into(),
        expected: ScalarType::Uint,
    };
    assert_eq!(problem(decode("-1", "0")), unsigned);
    assert_eq!(
        decode("-1", "0").unwrap_err().to_string(),
        "packet WIDE, u: -1 doesn't fit an unsigned 64-bit integer"
    );
    let signed = Problem::OutOfRange {
        value: "9223372036854775808".into(),
        expected: ScalarType::Int,
    };
    assert_eq!(problem(decode("0", "9223372036854775808")), signed);
    assert_eq!(
        decode("0", "9223372036854775808").unwrap_err().to_string(),
        "packet WIDE, i: 9223372036854775808 doesn't fit a signed 64-bit integer"
    );
    // Past 64 bits, or with a fraction or an exponent, a number's value is
    // its double's canonical text, whatever serde_json's features (`just
    // check` runs these tests with `arbitrary_precision` too).
    for (number, value) in [
        ("18446744073709551616", "18446744073709552000"),
        ("1E20", "100000000000000000000"),
        ("2.5e21", "2.5e+21"),
        ("1.50", "1.5"),
        ("-1.0", "-1"),
    ] {
        let unsigned = Problem::OutOfRange {
            value: value.into(),
            expected: ScalarType::Uint,
        };
        assert_eq!(problem(decode(number, "0")), unsigned, "{number}");
    }

    // An array takes an array; a record element, an object.
    let bus =
        |cells: &str| format!(r#"{{"ch": "PWR.BUS.V", "sat": "PX-9", "v": 1, "cells": {cells}}}"#);
    assert_eq!(
        problem(decode_json(&bus("{}"))),
        wrong(JsonType::Array, JsonType::Object)
    );
    assert_eq!(
        problem(decode_json(&bus("[true]"))),
        wrong(JsonType::Object, JsonType::Boolean)
    );
}

#[test]
fn json_types_display_as_rfc_8259_names_them() {
    let values = [
        json!(null),
        json!(true),
        json!(1.5),
        json!("a"),
        json!([]),
        json!({}),
    ];
    let types: Vec<JsonType> = values.iter().map(JsonType::of).collect();
    assert_eq!(
        types,
        [
            JsonType::Null,
            JsonType::Boolean,
            JsonType::Number,
            JsonType::String,
            JsonType::Array,
            JsonType::Object
        ]
    );
    let names: Vec<String> = types.iter().map(ToString::to_string).collect();
    assert_eq!(
        names,
        ["null", "boolean", "number", "string", "array", "object"]
    );
    // Messages give them an article.
    let phrases: Vec<&str> = types.iter().map(|ty| ty.phrase()).collect();
    assert_eq!(
        phrases,
        [
            "null",
            "a boolean",
            "a number",
            "a string",
            "an array",
            "an object"
        ]
    );
}

/// The bundle with a JSON family `doc`, whose alias is fixed, and its set
/// `doc_v1` of these packets.
fn with_doc_family(packets: Json) -> Artifacts {
    let mut bundle = bundle();
    bundle["families"].as_array_mut().unwrap().push(json!({
        "name": "doc", "encoding": "json", "alias": { "kind": "fixed", "value": "d" }
    }));
    bundle["sets"].as_array_mut().unwrap().push(json!({
        "name": "doc_v1", "family": "doc", "packets": packets
    }));
    artifacts_of(&bundle)
}

/// `doc`'s one asset, bound to `doc_v1`.
fn doc_bindings() -> Bindings {
    Bindings::from_toml(
        r#"
mdl_version = "2.0"

[[binding]]
family = "doc"
native_id = "d"
asset = "D-1"
set = "doc_v1"
effective_from = "2026-01-01T00:00:00Z"
"#,
    )
    .unwrap()
}

#[test]
fn a_json_document_must_be_an_object() {
    // The document is the packet's container (decoding.md §5.3). A fixed
    // alias and a catch-all choose a packet without reading it.
    let artifacts = with_doc_family(json!([
        { "name": "ANY", "entries": [
            { "kind": "field", "name": "a", "type": "uint", "pointer": "/a", "optional": true }
        ]},
        { "name": "KEYED", "identify": { "/kind": "k" }, "entries": [
            { "kind": "field", "name": "b", "type": "uint", "pointer": "/b" }
        ]}
    ]));
    let sets = family_sets(&artifacts, "doc");
    let bindings = doc_bindings();
    let decode = |text: &str| {
        let message = Message::new(Payload::Json(text.as_bytes()), now());
        sets.decode(&message, &bindings)
            .map(|decoded| (decoded.packet.name.clone(), shown(&decoded.record)))
    };
    assert_eq!(
        decode(r#"{"a": 1}"#).unwrap(),
        ("ANY".into(), pairs(&[("a", "1")]))
    );
    assert_eq!(decode("{}").unwrap(), ("ANY".into(), Vec::new()));
    for (text, found) in [
        ("[1]", JsonType::Array),
        (r#""x""#, JsonType::String),
        ("5", JsonType::Number),
        ("true", JsonType::Boolean),
        ("null", JsonType::Null),
    ] {
        let expected = DecodeError::Entry {
            packet: "ANY".into(),
            path: String::new(),
            problem: Problem::WrongType {
                expected: JsonType::Object,
                found,
            },
        };
        assert_eq!(decode(text).unwrap_err(), expected, "{text}");
    }
    assert_eq!(
        decode("[1]").unwrap_err().to_string(),
        "packet ANY: expected an object, found an array"
    );
    // Parsed as decoding starts, a payload with a byte order mark is
    // refused before identification (§2.3, §3.3).
    assert_eq!(code(decode("\u{feff}{\"a\": 1}")), "invalid_json");
}

#[test]
fn a_json_document_must_be_an_object_however_its_packet_is_chosen() {
    // An index token finds an array's element (RFC 6901), so a packet
    // keyed by `/0` is chosen by reading an array; it's still refused.
    let artifacts = with_doc_family(json!([
        { "name": "IDX", "identify": { "/0": 7 }, "entries": [
            { "kind": "field", "name": "b", "type": "uint", "pointer": "/1" }
        ]}
    ]));
    let sets = family_sets(&artifacts, "doc");
    let bindings = doc_bindings();
    let decode = |text: &str| {
        let message = Message::new(Payload::Json(text.as_bytes()), now());
        sets.decode(&message, &bindings)
            .map(|decoded| shown(&decoded.record))
    };
    assert_eq!(decode(r#"{"0": 7, "1": 9}"#).unwrap(), pairs(&[("b", "9")]));
    let expected = DecodeError::Entry {
        packet: "IDX".into(),
        path: String::new(),
        problem: Problem::WrongType {
            expected: JsonType::Object,
            found: JsonType::Array,
        },
    };
    assert_eq!(decode("[7, 9]").unwrap_err(), expected);
}

#[test]
fn a_little_endian_packet_with_an_exact_length() {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "legacy");
    let mut payload = 1_700_000_000_000_000_u64.to_le_bytes().to_vec();
    payload.extend_from_slice(&1234_u32.to_le_bytes());
    let decode = |payload: &[u8]| {
        sets.decode(&Message::new(Payload::Binary(payload), now()), &registry())
            .map(|decoded| shown(&decoded.record))
    };
    let expected = pairs(&[("unix_us", "1700000000000000"), ("boot_ms", "1234")]);
    assert_eq!(decode(&payload).unwrap(), expected);
    // A longer payload is accepted: only the exact length is decoded.
    let mut longer = payload.clone();
    longer.extend_from_slice(&[0xFF; 4]);
    assert_eq!(decode(&longer).unwrap(), expected);
    let err = decode(&payload[..11]).unwrap_err();
    let short = DecodeError::TooShort {
        packet: "TIME".into(),
        needed: 12,
        given: 11,
        exact: true,
    };
    assert_eq!(err, short);
    assert_eq!(
        err.to_string(),
        "packet TIME is 12 bytes, but the payload has 11"
    );
}

#[test]
fn a_big_endian_header_in_a_little_endian_family() {
    // A CCSDS-like header (its APID straddles bytes) before a
    // little-endian counter, in legacy_v1.
    let mut bundle = bundle();
    let packet = &mut bundle["sets"][2]["packets"][0];
    let uint = |name: &str, bits: u32| json!({ "kind": "field", "name": name, "type": "uint", "size_bits": bits });
    let mut apid = uint("apid", 11);
    apid["byte_order"] = json!("big");
    packet["entries"] = json!([
        uint("version", 3),
        uint("type", 1),
        uint("sec", 1),
        apid,
        uint("count", 16)
    ]);
    for key in ["length", "time_field"] {
        packet.as_object_mut().unwrap().remove(key);
    }
    bundle["sets"][2].as_object_mut().unwrap().remove("time");
    let artifacts = artifacts_of(&bundle);
    let sets = family_sets(&artifacts, "legacy");
    let payload = [0x08, 0x64, 0x34, 0x12];
    let decoded = sets
        .decode(&Message::new(Payload::Binary(&payload), now()), &registry())
        .unwrap();
    assert_eq!(
        shown(&decoded.record),
        pairs(&[
            ("version", "0"),
            ("type", "0"),
            ("sec", "1"),
            ("apid", "100"),
            ("count", "4660")
        ])
    );
}

#[test]
fn a_terminated_buffer_holds_its_value_up_to_the_terminator() {
    let mut bundle = bundle();
    let ident = bundle["sets"].as_array_mut().unwrap().last_mut().unwrap();
    ident["packets"].as_array_mut().unwrap().push(json!({
        "name": "NAMED",
        "identify": { "kind": 10 },
        "entries": [
            { "kind": "field", "name": "kind", "type": "uint", "size_bits": 8 },
            { "kind": "field", "name": "name", "type": "string",
              "length": { "kind": "fixed", "bytes": 6, "terminator": 0 } },
            { "kind": "array", "name": "tags", "count": { "kind": "fixed", "count": 2 },
              "element": { "kind": "scalar", "type": "string",
                           "length": { "kind": "fixed", "bytes": 3, "terminator": 0 } } },
            { "kind": "field", "name": "after", "type": "uint", "size_bits": 8 }
        ]
    }));
    // The padding after a terminator isn't text, and isn't read as any.
    let mut payload = vec![10, b'h', b'i', 0, 0xFF, 0xFE, 0x80];
    payload.extend_from_slice(b"ab\0xyz");
    payload.push(7);
    assert_eq!(
        identified_in(&bundle, &payload).unwrap().1,
        pairs(&[
            ("kind", "10"),
            ("name", "\"hi\""),
            ("tags", "[\"ab\", \"xyz\"]"),
            ("after", "7")
        ])
    );
    // A buffer without a terminator is all value.
    let mut full = vec![10];
    full.extend_from_slice(b"abcdef\0\0\0\0\0\0");
    full.push(9);
    let (_, record) = identified_in(&bundle, &full).unwrap();
    assert_eq!(record[1], ("name".to_string(), "\"abcdef\"".to_string()));
}

#[test]
fn a_buffer_holds_its_value_after_a_size_tag_or_up_to_a_terminator() {
    let mut bundle = bundle();
    let ident = bundle["sets"].as_array_mut().unwrap().last_mut().unwrap();
    ident["packets"].as_array_mut().unwrap().push(json!({
        "name": "TAGGED",
        "identify": { "kind": 11 },
        "entries": [
            { "kind": "field", "name": "kind", "type": "uint", "size_bits": 8 },
            // 6 bytes: a 1-byte size, the value, padding.
            { "kind": "field", "name": "short", "type": "string",
              "length": { "kind": "fixed", "bytes": 6, "leading_size_bits": 8 } },
            // 5 bytes: a little-endian 2-byte size in a big-endian family.
            { "kind": "field", "name": "wide", "type": "bytes", "byte_order": "little",
              "length": { "kind": "fixed", "bytes": 5, "leading_size_bits": 16 } },
            { "kind": "field", "name": "n", "type": "uint", "size_bits": 8 },
            { "kind": "field", "name": "m", "type": "uint", "size_bits": 8 },
            // As many bytes as n says, the value up to a NUL.
            { "kind": "field", "name": "named", "type": "string",
              "length": { "kind": "field", "field": "n", "terminator": 0 } },
            // As many as m says, a big-endian 2-byte size first.
            { "kind": "field", "name": "sized", "type": "string",
              "length": { "kind": "field", "field": "m", "leading_size_bits": 16 } },
            { "kind": "field", "name": "after", "type": "uint", "size_bits": 8 }
        ]
    }));
    let mut payload = vec![11];
    payload.extend_from_slice(&[3, b'a', b'b', b'c', 0xFF, 0xFE]);
    payload.extend_from_slice(&[0x02, 0x00, 0xAA, 0xBB, 0x99]);
    payload.extend_from_slice(&[5, 6]);
    payload.extend_from_slice(b"hi\0\xFF\xFF");
    payload.extend_from_slice(&[0x00, 0x03, b'x', b'y', b'z', 0xEE]);
    payload.push(7);
    assert_eq!(
        identified_in(&bundle, &payload).unwrap().1,
        pairs(&[
            ("kind", "11"),
            ("short", "\"abc\""),
            ("wide", "[170, 187]"),
            ("n", "5"),
            ("m", "6"),
            ("named", "\"hi\""),
            ("sized", "\"xyz\""),
            ("after", "7")
        ])
    );
    // A buffer its length field gives without a terminator is all value,
    // and a tag can count every byte after it.
    let mut full = payload.clone();
    full[1] = 5;
    full[5..7].copy_from_slice(b"de");
    full[14..19].copy_from_slice(b"hello");
    let (_, record) = identified_in(&bundle, &full).unwrap();
    assert_eq!(record[1].1, "\"abcde\"");
    assert_eq!(record[5].1, "\"hello\"");

    // A tag that counts past its buffer, or a buffer too short for its tag.
    let mut past = payload.clone();
    past[1] = 6;
    let err = identified_in(&bundle, &past).unwrap_err();
    assert_eq!(err.code(), "bad_length");
    assert!(
        err.to_string()
            .contains("its size tag gives 6 bytes, and its buffer holds 5 after the tag"),
        "{err}"
    );
    // m = 1: sized's buffer is the one byte 0x00.
    let mut short = payload[..19].to_vec();
    short[13] = 1;
    short.extend_from_slice(&[0x00, 7]);
    let err = identified_in(&bundle, &short).unwrap_err();
    assert_eq!(err.code(), "bad_length");
    assert!(
        err.to_string()
            .contains("its 1-byte buffer is too short for its 2-byte size tag"),
        "{err}"
    );
}

#[test]
fn values_and_keys_are_read_in_their_own_byte_order() {
    // MIXED's word and pair are little-endian, in a big-endian family.
    let payload = [9, 0x02, 0x01, 0x12, 0x34, 0xFF, 0xFF, 0x02, 0x00];
    assert_eq!(
        identified(&payload).unwrap(),
        (
            "MIXED".to_string(),
            pairs(&[
                ("kind", "9"),
                ("word", "258"),
                ("big", "4660"),
                ("pair", "[-1, 2]")
            ])
        )
    );
    // The key is read little-endian too: `01 02` is 0x0201, not MIXED's.
    let swapped = [9, 0x01, 0x02, 0x12, 0x34, 0xFF, 0xFF, 0x02, 0x00];
    assert_eq!(identified(&swapped).unwrap().0, "GENERIC");
}

fn identified(payload: &[u8]) -> Result<(String, Vec<(String, String)>), DecodeError> {
    identified_in(&bundle(), payload)
}

/// Decodes a payload of the `ident` family, from this bundle.
fn identified_in(
    bundle: &Json,
    payload: &[u8],
) -> Result<(String, Vec<(String, String)>), DecodeError> {
    let artifacts = artifacts_of(bundle);
    let sets = family_sets(&artifacts, "ident");
    let message = Message::new(Payload::Binary(payload), now());
    sets.decode(&message, &registry())
        .map(|decoded| (decoded.packet.name.clone(), shown(&decoded.record)))
}

/// A telemetry key compares values, so a key of 0 read in a form with two
/// zeros matches either (`decoding.md` §4).
#[test]
fn a_key_of_zero_matches_either_zero() {
    let mut value = bundle();
    let k = json!({ "kind": "field", "name": "k", "type": "int", "size_bits": 8,
                    "signed": "sign_magnitude" });
    for set in value["sets"].as_array_mut().unwrap() {
        if set["name"] == "ident_v1" {
            set["packets"] = json!([
                { "name": "ANY", "entries": [k.clone()] },
                { "name": "ZERO", "identify": { "k": 0 }, "entries": [k.clone()] },
            ]);
        }
    }
    let name = |payload: &[u8]| identified_in(&value, payload).unwrap().0;
    assert_eq!(name(&[0x00]), "ZERO");
    assert_eq!(name(&[0x80]), "ZERO");
    assert_eq!(name(&[0x81]), "ANY");
}

/// A set of identify values (IR 2.6) matches what it holds, and the most
/// specific packet that matches wins (`decoding.md` §4).
#[test]
fn identify_sets_match_what_they_hold() {
    let mut value = bundle();
    let k = json!({ "kind": "field", "name": "k", "type": "uint", "size_bits": 8 });
    let packet = |name: &str, set: Json| {
        json!({ "name": name, "identify": { "k": set },
                                                 "entries": [k.clone()] })
    };
    for set in value["sets"].as_array_mut().unwrap() {
        if set["name"] == "ident_v1" {
            set["packets"] = json!([
                packet("NOT3", json!({ "kind": "ne", "value": 3 })),
                packet("OUTER", json!({ "kind": "range", "min": 100, "max": 199 })),
                packet("MID", json!({ "kind": "range", "min": 120, "max": 129 })),
                packet("INNER", json!(125)),
                packet("EVEN", json!({ "kind": "in", "values": [2, 4] })),
                packet("TOP", json!({ "kind": "range", "min": 250 })),
            ]);
        }
    }
    let name = |payload: &[u8]| identified_in(&value, payload).map(|(name, _)| name);
    for (k, expected) in [
        (125, "INNER"),
        (122, "MID"),
        (129, "MID"),
        (130, "OUTER"),
        (100, "OUTER"),
        (199, "OUTER"),
        (200, "NOT3"),
        (99, "NOT3"),
        (2, "EVEN"),
        (4, "EVEN"),
        (5, "NOT3"),
        (250, "TOP"),
        (255, "TOP"),
    ] {
        assert_eq!(name(&[k]).unwrap(), expected, "k = {k}");
    }
    assert_eq!(name(&[3]).unwrap_err().code(), "no_packet");
}

/// Metadata reads an integer from -2^63 to 2^64 - 1, given as one or as
/// text in its one decimal spelling; other text, digits past those ends
/// among it, is text, which only `ne` holds (`decoding.md` §3.2, §4).
#[test]
fn metadata_digits_past_64_bits_are_text() {
    let mut value = bundle();
    let kind = json!({ "kind": "field", "name": "kind", "type": "uint", "size_bits": 8 });
    for family in value["families"].as_array_mut().unwrap() {
        if family["name"] == "ident" {
            family["metadata"] = json!(["lane"]);
        }
    }
    let packet = |name: &str, identify: Json| json!({ "name": name, "identify": identify, "entries": [kind.clone()] });
    for set in value["sets"].as_array_mut().unwrap() {
        if set["name"] == "ident_v1" {
            set["packets"] = json!([
                packet("ALL", json!({})),
                packet("NOT5", json!({ "lane": { "kind": "ne", "value": 5 } })),
                packet(
                    "TOP",
                    json!({ "lane": { "kind": "range", "min": "18446744073709551615" } })
                ),
                packet(
                    "LOW",
                    json!({ "lane": { "kind": "range", "max": "-9223372036854775808" } })
                ),
            ]);
        }
    }
    let artifacts = artifacts_of(&value);
    let sets = family_sets(&artifacts, "ident");
    let name = |metadata: &[(&str, MetaValue<'_>)]| {
        let message = Message::new(Payload::Binary(&[0]), now()).with_metadata(metadata);
        sets.decode(&message, &registry())
            .unwrap()
            .packet
            .name
            .clone()
    };
    for (lane, expected) in [
        (MetaValue::Uint(u64::MAX), "TOP"),
        (MetaValue::Text("18446744073709551615"), "TOP"),
        (MetaValue::Int(i64::MIN), "LOW"),
        (MetaValue::Text("-9223372036854775808"), "LOW"),
        (MetaValue::Text("18446744073709551616"), "NOT5"),
        (MetaValue::Text("99999999999999999999"), "NOT5"),
        (MetaValue::Text("-9223372036854775809"), "NOT5"),
        (MetaValue::Text("05"), "NOT5"),
        (MetaValue::Uint(5), "ALL"),
        (MetaValue::Text("5"), "ALL"),
    ] {
        assert_eq!(name(&[("lane", lane)]), expected, "{lane:?}");
    }
    assert_eq!(name(&[]), "ALL");
}

/// A bytes field's key (IR 2.6) compares its bytes: one value, values
/// listed or all but one, the most specific match winning; bytes past the
/// payload's end can't be read, so a less specific packet takes it. A
/// bytes field no position is known for is read by decoding up to it.
#[test]
fn a_bytes_key_compares_bytes() {
    let decode = |packets: Json| {
        let mut value = bundle();
        for set in value["sets"].as_array_mut().unwrap() {
            if set["name"] == "ident_v1" {
                set["packets"] = packets.clone();
            }
        }
        let artifacts = artifacts_of(&value);
        let sets = family_sets(&artifacts, "ident");
        move |payload: &[u8]| {
            let message = Message::new(Payload::Binary(payload), now());
            sets.decode(&message, &registry())
                .map(|decoded| decoded.packet.name.clone())
                .unwrap_or_else(|error| error.code().to_string())
        }
    };
    let sub = json!({ "kind": "field", "name": "sub", "type": "bytes",
                      "length": { "kind": "fixed", "bytes": 2 } });
    let x = json!({ "kind": "field", "name": "x", "type": "uint", "size_bits": 8 });
    let keyed = |name: &str, identify: Json| json!({ "name": name, "identify": identify, "entries": [sub.clone()] });
    let name = decode(json!([
        { "name": "ALL", "entries": [x.clone()] },
        keyed("AB", json!({ "sub": "0a0b" })),
        keyed("NOT_AB", json!({ "sub": { "kind": "ne", "value": "0a0b" } })),
        keyed("LISTED", json!({ "sub": { "kind": "in", "values": ["0001", "0002"] } })),
    ]));
    for (payload, expected) in [
        (&[0x0a, 0x0b][..], "AB"),
        (&[0x00, 0x02], "LISTED"),
        (&[0x12, 0x34], "NOT_AB"),
        (&[0x0b, 0x0a], "NOT_AB"),
        (&[0x0a], "ALL"),
    ] {
        assert_eq!(name(payload), expected, "{payload:02x?}");
    }
    // After a string a length field sizes, `tag` has no known position.
    let name = decode(json!([
        { "name": "ALL", "entries": [x.clone()] },
        { "name": "TAGGED", "identify": { "tag": "beef" }, "entries": [
            x.clone(),
            { "kind": "field", "name": "s", "type": "string",
              "length": { "kind": "field", "field": "x" } },
            { "kind": "field", "name": "tag", "type": "bytes",
              "length": { "kind": "fixed", "bytes": 2 } },
        ] },
    ]));
    for (payload, expected) in [
        (&[1, b'a', 0xbe, 0xef][..], "TAGGED"),
        (&[1, b'a', 0xbe, 0xee], "ALL"),
        (&[1, b'a', 0xbe], "ALL"),
    ] {
        assert_eq!(name(payload), expected, "{payload:02x?}");
    }
}

/// A JSON Pointer key compares the value at it exactly: text with text,
/// integers with integers; what it can't read, such as a fraction or a
/// bool, matches no set.
#[test]
fn json_identify_sets_compare_values_exactly() {
    let decode = |packets: Json| {
        let artifacts = with_doc_family(packets);
        let sets = family_sets(&artifacts, "doc");
        move |text: &str| {
            let message = Message::new(Payload::Json(text.as_bytes()), now());
            sets.decode(&message, &doc_bindings())
                .map(|decoded| decoded.packet.name.clone())
        }
    };
    let name = decode(json!([
        { "name": "HKS", "identify": { "/type": { "kind": "in", "values": ["HK", "HK2"] } },
          "entries": [] },
        { "name": "N", "identify": { "/type": "N" }, "entries": [] },
        { "name": "LOW", "identify": { "/type": "N", "/n": { "kind": "range", "max": 9 } },
          "entries": [] },
    ]));
    assert_eq!(name(r#"{"type": "HK"}"#).unwrap(), "HKS");
    assert_eq!(name(r#"{"type": "HK2"}"#).unwrap(), "HKS");
    assert_eq!(name(r#"{"type": "N", "n": -4}"#).unwrap(), "LOW");
    assert_eq!(name(r#"{"type": "N", "n": 10}"#).unwrap(), "N");
    assert_eq!(name(r#"{"type": "N", "n": 4.5}"#).unwrap(), "N");
    assert_eq!(name(r#"{"type": "TM"}"#).unwrap_err().code(), "no_packet");
    let name = decode(json!([
        { "name": "HK", "identify": { "/type": "HK" }, "entries": [] },
        { "name": "OTHER", "identify": { "/type": { "kind": "ne", "value": "HK" } },
          "entries": [] },
    ]));
    assert_eq!(name(r#"{"type": "HK"}"#).unwrap(), "HK");
    assert_eq!(name(r#"{"type": "TM"}"#).unwrap(), "OTHER");
    // The number 7 isn't the text "HK".
    assert_eq!(name(r#"{"type": 7}"#).unwrap(), "OTHER");
    for text in [r#"{"type": true}"#, "{}"] {
        assert_eq!(name(text).unwrap_err().code(), "no_packet", "{text}");
    }
}

#[test]
fn the_most_specific_matching_packet_wins() {
    let name = |payload: &[u8]| identified(payload).unwrap().0;
    assert_eq!(name(&[1, 2]), "TYPE1_SUB2");
    assert_eq!(name(&[1, 5]), "TYPE1");
    assert_eq!(name(&[9]), "GENERIC");
    // TYPE1_SUB2's sub can't be read from one byte, so it doesn't match.
    assert_eq!(name(&[1]), "TYPE1");
}

#[test]
fn a_key_without_a_static_position_is_read_by_decoding() {
    assert_eq!(
        identified(&[3, b'a', 0, 7, 1, 2, 3, 4]).unwrap(),
        (
            "LATE".to_string(),
            pairs(&[
                ("kind", "3"),
                ("name", "\"a\""),
                ("late", "7"),
                ("body", "[1, 2, 3, 4]")
            ])
        )
    );
    assert_eq!(
        identified(&[3, b'a', 0, 8, 1, 2, 3, 4]).unwrap().0,
        "GENERIC"
    );
    // LATE's key can't be read (no terminator before it), so it doesn't
    // match; the catch-all does.
    assert_eq!(identified(&[3, b'a']).unwrap().0, "GENERIC");
    // The catch-all matches anything, but this one is too short for it.
    let err = identified(&[]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "packet GENERIC, kind: it needs the packet's bits up to 8, but the packet has 0"
    );
}

#[test]
fn a_packet_cut_short_after_its_key_is_an_error_not_a_fallback() {
    // LATE's key reads 7, so the message is LATE; its body is cut short.
    let err = identified(&[3, b'a', 0, 7, 1]).unwrap_err();
    assert_eq!(err.code(), "past_end");
    assert!(err.to_string().starts_with("packet LATE, body: "), "{err}");
}

#[test]
fn a_cheap_key_that_matches_nothing_skips_trial_decodes() {
    // 200 packets keyed by a static `kind` and a field that needs a trial
    // decode, like LATE.
    let identities = (0..200)
        .map(|packet| {
            BTreeMap::from([
                (
                    KeyId::Bits {
                        offset: 0,
                        size: 8,
                        form: IntForm::Unsigned,
                        order: Order::BIG_BYTES,
                    },
                    KeyValue::Int(packet as i128),
                ),
                (
                    KeyId::Unplaced {
                        packet,
                        name: "late".to_string(),
                    },
                    KeyValue::Int(7),
                ),
            ])
        })
        .collect();
    let index = Index::of_values(identities);
    let trials = |kind: i128| {
        let mut count = 0;
        let found = index.find(&mut |key| match key {
            KeyId::Unplaced { .. } => {
                count += 1;
                Some(KeyValue::Int(7))
            }
            _ => Some(KeyValue::Int(kind)),
        });
        (found, count)
    };
    assert_eq!(trials(250), (None, 0));
    assert_eq!(trials(5), (Some(5), 1));
}

#[test]
fn references_are_found_in_their_own_container() {
    // Each pair's data length comes from that pair's own len.
    let (name, record) = identified(&[5, 2, 0xAA, 0xBB, 1, 0xCC, 0]).unwrap();
    assert_eq!(name, "NESTED");
    assert_eq!(
        record,
        pairs(&[
            ("kind", "5"),
            ("pair", "{len: 2, data: [170, 187]}"),
            ("pairs", "[{len: 1, data: [204]}, {len: 0, data: []}]"),
        ])
    );
}

/// Every family's sets and the registry, built once for the property tests.
fn shared() -> &'static (BTreeMap<&'static str, FamilySets>, Bindings) {
    static SHARED: std::sync::OnceLock<(BTreeMap<&'static str, FamilySets>, Bindings)> =
        std::sync::OnceLock::new();
    SHARED.get_or_init(|| {
        let artifacts = artifacts();
        let families = ["vendor_x", "vendor_j", "legacy", "ident"]
            .into_iter()
            .map(|family| (family, family_sets(&artifacts, family)))
            .collect();
        (families, registry())
    })
}

proptest! {
    #[test]
    fn decoding_any_bytes_never_panics(payload in proptest::collection::vec(any::<u8>(), 0..64)) {
        let (families, registry) = shared();
        for (family, metadata) in [("vendor_x", HK_METADATA), ("legacy", &[][..]), ("ident", &[][..])] {
            let message = Message::new(Payload::Binary(&payload), now()).with_metadata(metadata);
            let _ = families[family].decode(&message, registry);
        }
    }

    #[test]
    fn decoding_any_text_never_panics(text in "\\PC{0,48}") {
        let (families, registry) = shared();
        let wrapped = format!(r#"{{"ch": "PWR.BUS.V", "sat": "PX-9", "v": 1, "cells": [{text}]}}"#);
        for payload in [text.as_bytes(), wrapped.as_bytes()] {
            let message = Message::new(Payload::Json(payload), now());
            let _ = families["vendor_j"].decode(&message, registry);
        }
    }
}

fn hk_decoded(hk: &Hk<'_>) -> Vec<(String, String, String)> {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "vendor_x");
    let payload = hk.bytes();
    let message = Message::new(Payload::Binary(&payload), now()).with_metadata(HK_METADATA);
    let decoded = sets.decode(&message, &registry()).unwrap();
    decoded.samples.iter().map(sample_text).collect()
}

/// A sample as (param, value and where it's from, quality).
fn sample_text(sample: &Sample<'_>) -> (String, String, String) {
    let mut place = sample.path.clone();
    if let Some(offset) = sample.time_offset_ns {
        place.push_str(&format!(" +{offset}ns"));
    }
    (
        sample.param.to_string(),
        format!("{:?} at {place}", sample.value),
        sample.quality.as_str().to_string(),
    )
}

fn triples(expected: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    expected
        .iter()
        .map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()))
        .collect()
}

#[test]
fn mapped_values_become_canonical_samples() {
    let samples = hk_decoded(&Hk {
        flags: 1,
        samples: &[100, -5],
        pos: Some([1, 2, -3]),
        label: b"",
        blobs: &[],
    });
    assert_eq!(
        samples,
        triples(&[
            ("eps.bus_voltage", "F64(7.42) at bus_counts", "good"),
            ("eps.mode", "Enum(\"NOMINAL\") at mode", "good"),
            ("eps.bus_current", "F64(0.1) at samples[0] +0ns", "good"),
            (
                "eps.bus_current",
                "F64(-0.005) at samples[1] +100000000ns",
                "good"
            ),
            (
                "nav.pos_ecef",
                "Vec3 { frame: EciJ2000, x: 1.0, y: 2.0, z: -3.0 } at pos.x,pos.y,pos.z",
                "good"
            ),
        ])
    );
}

/// A composite whose members' raw values match one of its `invalid` lists
/// (IR 2.6) has no reading: its value is its raw members, of quality
/// `invalid`. Its members' own engineering values are readings.
#[test]
fn a_composite_of_listed_member_values_has_no_reading() {
    let mut bundle = bundle();
    bundle["sets"][0]["packets"][0]["composites"][0]["invalid"] = json!([[0, 0, 0], [1, 2, 3]]);
    let artifacts = artifacts_of(&bundle);
    let sets = family_sets(&artifacts, "vendor_x");
    let decoded = |pos: [i32; 3]| {
        let payload = Hk {
            flags: 1,
            samples: &[],
            pos: Some(pos),
            label: b"",
            blobs: &[],
        }
        .bytes();
        let message = Message::new(Payload::Binary(&payload), now()).with_metadata(HK_METADATA);
        let decoded = sets.decode(&message, &registry()).unwrap();
        let sample = decoded
            .samples
            .iter()
            .find(|sample| sample.param == "nav.pos_ecef")
            .map(sample_text)
            .unwrap();
        let x = decoded.engineering("pos.x").map(|value| value.quality);
        (sample, x)
    };
    let vec3 = |x: f64, y: f64, z: f64| {
        format!("Vec3 {{ frame: EciJ2000, x: {x:?}, y: {y:?}, z: {z:?} }} at pos.x,pos.y,pos.z")
    };
    let sample =
        |value: String, quality: &str| ("nav.pos_ecef".to_string(), value, quality.to_string());
    assert_eq!(
        decoded([0, 0, 0]),
        (sample(vec3(0.0, 0.0, 0.0), "invalid"), Some(Quality::Good))
    );
    assert_eq!(
        decoded([1, 2, 3]),
        (sample(vec3(1.0, 2.0, 3.0), "invalid"), Some(Quality::Good))
    );
    assert_eq!(
        decoded([0, 0, 3]),
        (sample(vec3(0.0, 0.0, 3.0), "good"), Some(Quality::Good))
    );
    assert_eq!(
        decoded([1, 0, 0]),
        (sample(vec3(1.0, 0.0, 0.0), "good"), Some(Quality::Good))
    );
}

#[test]
fn bad_values_are_samples_with_a_quality_and_their_raw_value() {
    let mut payload = Hk {
        flags: 0,
        samples: &[],
        pos: None,
        label: b"",
        blobs: &[],
    }
    .bytes();
    // bus_counts 65535 is "no reading"; mode 2 is no state.
    payload[8..10].copy_from_slice(&65535_u16.to_be_bytes());
    payload[10] = 0b0000_0010;
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "vendor_x");
    let message = Message::new(Payload::Binary(&payload), now()).with_metadata(HK_METADATA);
    let decoded = sets.decode(&message, &registry()).unwrap();
    // No position, so no composite either.
    assert_eq!(
        decoded.samples.iter().map(sample_text).collect::<Vec<_>>(),
        triples(&[
            ("eps.bus_voltage", "U64(65535) at bus_counts", "invalid"),
            ("eps.mode", "U64(2) at mode", "unknown_state"),
        ])
    );
}

#[test]
fn engineering_values_are_there_for_every_field() {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "vendor_x");
    let payload = Hk {
        flags: 3,
        samples: &[100],
        pos: Some([1, 2, -3]),
        label: b"AB",
        blobs: &[b"z"],
    }
    .bytes();
    let message = Message::new(Payload::Binary(&payload), now()).with_metadata(HK_METADATA);
    let decoded = sets.decode(&message, &registry()).unwrap();
    let value = |path: &str| decoded.engineering(path).map(|e| format!("{:?}", e.value));
    assert_eq!(value("bus_counts").as_deref(), Some("F64(7.42)"));
    assert_eq!(value("mode").as_deref(), Some("Enum(\"NOMINAL\")"));
    assert_eq!(value("samples[0]").as_deref(), Some("F64(0.1)"));
    assert_eq!(value("flags").as_deref(), Some("U64(3)"));
    assert_eq!(value("pos.y").as_deref(), Some("I64(2)"));
    assert_eq!(value("label").as_deref(), Some("Str(\"AB\")"));
    assert_eq!(value("blobs[0]").as_deref(), Some("Bytes([122])"));
    for nothing in [
        "samples",
        "pos",
        "nope",
        "samples[9]",
        "samples[01]",
        "pos..x",
    ] {
        assert_eq!(value(nothing), None, "{nothing}");
    }
    let paths: Vec<String> = decoded
        .engineering_values()
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    assert_eq!(
        paths,
        [
            "bus_counts",
            "mode",
            "flags",
            "n",
            "samples[0]",
            "pos.x",
            "pos.y",
            "pos.z",
            "label_len",
            "label",
            "blobs[0]"
        ]
    );
}

#[test]
fn an_optional_json_member_may_be_missing_or_null() {
    let decode = |extra: &str| {
        decode_json(&format!(
            r#"{{"ch": "PWR.BUS.V", "sat": "PX-9", "t": "2026-06-01T00:00:00Z", "v": 1,
                 "cells": []{extra}}}"#
        ))
    };
    let names = |decoded: Vec<(String, String)>| -> Vec<String> {
        decoded.into_iter().map(|(name, _)| name).collect()
    };
    assert_eq!(names(decode("").unwrap()), ["v", "cells"]);
    assert_eq!(names(decode(r#", "temp": null"#).unwrap()), ["v", "cells"]);
    assert_eq!(
        decode(r#", "temp": 21.5"#).unwrap()[2],
        ("temp".to_string(), "21.5".to_string())
    );
    // A required member that's null is missing.
    let err =
        decode_json(r#"{"ch": "PWR.BUS.V", "sat": "PX-9", "v": null, "cells": []}"#).unwrap_err();
    assert_eq!(err.to_string(), "packet BUS, v: no value at /v");
}

#[test]
fn a_json_value_maps_through_its_conversion() {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "vendor_j");
    let text = br#"{"ch": "PWR.BUS.V", "sat": "PX-9", "t": "2026-06-01T00:00:00Z",
                    "v": 28000, "cells": []}"#;
    let decoded = sets
        .decode(&Message::new(Payload::Json(text), now()), &registry())
        .unwrap();
    assert_eq!(
        decoded.samples.iter().map(sample_text).collect::<Vec<_>>(),
        triples(&[("eps.bus_voltage", "F64(28.0) at v", "good")])
    );
}

fn instant(text: &str) -> Timestamp {
    text.parse().unwrap()
}

#[test]
fn a_cuc_time_code_is_seconds_and_a_binary_fraction_from_its_epoch() {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "vendor_x");
    let hk = Hk {
        flags: 0,
        samples: &[],
        pos: None,
        label: b"",
        blobs: &[],
    }
    .bytes();
    let time_of = |coarse: u32, fine: u16| {
        let mut payload = hk.clone();
        payload[0..4].copy_from_slice(&coarse.to_be_bytes());
        payload[4..6].copy_from_slice(&fine.to_be_bytes());
        let message = Message::new(Payload::Binary(&payload), now()).with_metadata(HK_METADATA);
        sets.decode(&message, &registry()).unwrap().event_time
    };
    assert_eq!(
        time_of(0, 0),
        EventTime::At(instant("2000-01-01T00:00:00Z"))
    );
    assert_eq!(
        time_of(86_400, 0x8000),
        EventTime::At(instant("2000-01-02T00:00:00.5Z"))
    );
    // 1/65536 of a second is 15258.789... ns, truncated.
    assert_eq!(
        time_of(0, 1),
        EventTime::At(instant("2000-01-01T00:00:00.000015258Z"))
    );
}

#[test]
fn an_iso8601_time_is_any_rfc3339_instant_in_the_payload() {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "vendor_j");
    let decode = |t: &str| {
        let text = format!(r#"{{"ch": "PWR.BUS.V", "sat": "PX-9", {t} "v": 1, "cells": []}}"#);
        sets.decode(
            &Message::new(Payload::Json(text.as_bytes()), now()),
            &registry(),
        )
        .map(|decoded| decoded.event_time)
    };
    assert_eq!(
        decode(r#""t": "2026-06-01T14:00:00.25+02:00","#),
        Ok(EventTime::At(instant("2026-06-01T12:00:00.25Z")))
    );
    assert_eq!(code(decode("")), "invalid_time");
    let err = decode(r#""t": "noon","#).unwrap_err();
    assert_eq!(err.code(), "invalid_time");
    assert!(
        err.to_string()
            .starts_with("packet BUS: its event time can't be read: "),
        "{err}"
    );
}

fn time_packet(unix_us: u64, boot_ms: u32) -> Vec<u8> {
    let mut payload = unix_us.to_le_bytes().to_vec();
    payload.extend_from_slice(&boot_ms.to_le_bytes());
    payload
}

#[test]
fn boot_time_comes_back_raw_and_a_correlator_makes_it_absolute() {
    let artifacts = artifacts();
    let legacy = family_sets(&artifacts, "legacy");
    let registry = registry();
    let mut correlator = Correlator::new();

    // 2023-11-14T22:13:20Z, at 1.234 s after boot.
    let correlation = time_packet(1_700_000_000_000_000, 1234);
    let later = time_packet(u64::MAX, 2234);
    let decode = |payload: &[u8]| {
        legacy
            .decode(&Message::new(Payload::Binary(payload), now()), &registry)
            .unwrap()
    };
    let first = decode(&correlation);
    let second = decode(&later);
    assert_eq!(
        second.event_time,
        EventTime::SinceBoot {
            value: 2234,
            unit: crate::ir::TimeUnit::Ms
        }
    );
    // Nothing is known before the asset's first correlation.
    assert_eq!(correlator.absolute(&second), None);
    assert!(correlator.observe(&first));
    assert_eq!(
        correlator.absolute(&first),
        Some(instant("2023-11-14T22:13:20Z"))
    );
    assert_eq!(
        correlator.absolute(&second),
        Some(instant("2023-11-14T22:13:21Z"))
    );
    // A correlation whose absolute clock reads "no reading" teaches nothing.
    assert!(!correlator.observe(&second));
    // Nor does one whose boot clock does.
    let unsynced = decode(&time_packet(1_700_000_000_000_000, u32::MAX));
    assert!(!correlator.observe(&unsynced));
    // What it learned is the boot instant, which a restarted consumer can
    // restore.
    let booted = correlator.boot_time("legacy", "BOX-1");
    assert_eq!(booted, Some(instant("2023-11-14T22:13:18.766Z")));
    let mut restarted = Correlator::new();
    restarted.set_boot_time("legacy", "BOX-1", instant("2023-11-14T22:13:18.766Z"));
    assert_eq!(
        restarted.absolute(&second),
        Some(instant("2023-11-14T22:13:21Z"))
    );

    // Absolute event times pass through.
    let vendor_x = family_sets(&artifacts, "vendor_x");
    let hk = Hk {
        flags: 0,
        samples: &[],
        pos: None,
        label: b"",
        blobs: &[],
    }
    .bytes();
    let message = Message::new(Payload::Binary(&hk), now()).with_metadata(HK_METADATA);
    let decoded = vendor_x.decode(&message, &registry).unwrap();
    assert!(!correlator.observe(&decoded));
    assert_eq!(
        correlator.absolute(&decoded),
        Some(instant("2000-01-01T00:00:00Z"))
    );
}

#[test]
fn a_null_in_a_json_array_is_no_reading_at_that_position() {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "vendor_j");
    let text = br#"{"ch": "PWR.BUS.V", "sat": "PX-9", "t": "2026-06-01T00:00:00Z", "v": 1000,
                    "cells": [{"v": 3.7, "ok": true}, null], "i": [1.5, null, 2.5]}"#;
    let decoded = sets
        .decode(&Message::new(Payload::Json(text), now()), &registry())
        .unwrap();
    let record = shown(&decoded.record);
    assert_eq!(
        record[1],
        ("cells".into(), "[{volts: 3.7, ok: true}, null]".into())
    );
    assert_eq!(record[2], ("currents".into(), "[1.5, null, 2.5]".into()));
    assert_eq!(
        decoded.samples.iter().map(sample_text).collect::<Vec<_>>(),
        triples(&[
            ("eps.bus_voltage", "F64(1.0) at v", "good"),
            ("eps.bus_current", "F64(1.5) at currents[0] +0ns", "good"),
            (
                "eps.bus_current",
                "F64(2.5) at currents[2] +20000000ns",
                "good"
            ),
        ])
    );
    assert_eq!(decoded.engineering("currents[1]"), None);
}

#[test]
fn json_payloads_nest_at_most_127_deep() {
    use crate::canonical::parse_without_duplicates;
    let arrays = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
    let objects = |depth: usize| format!("{}1{}", r#"{"a":"#.repeat(depth), "}".repeat(depth));
    for make in [&arrays as &dyn Fn(usize) -> String, &objects] {
        assert!(parse_without_duplicates(make(127).as_bytes()).is_ok());
        assert!(parse_without_duplicates(make(128).as_bytes()).is_err());
    }
}

#[test]
fn json_numbers_beyond_a_double_are_refused() {
    use crate::canonical::parse_without_duplicates;
    for text in [r#"{"x": 1e400}"#, r#"{"x": -1e400}"#, r#"[1, [2, 1e999]]"#] {
        let err = parse_without_duplicates(text.as_bytes()).unwrap_err();
        assert_eq!(err.code(), "invalid_json", "{text}");
    }
    assert!(
        parse_without_duplicates(br#"[18446744073709551615, -9223372036854775808, 1e308]"#).is_ok()
    );
}

#[test]
fn a_checksum_is_verified_when_decoding() {
    use crate::checksum::preset;
    let crc = |bytes: &[u8]| {
        let algorithm =
            crate::checksum::Algorithm::resolve(&preset("CRC-16/IBM-3740").unwrap().checksum())
                .unwrap();
        algorithm.compute(bytes) as u16
    };
    let body = [6_u8, 0x12, 0x34];
    let mut payload = body.to_vec();
    payload.extend_from_slice(&crc(&body).to_be_bytes());
    let (name, record) = identified(&payload).unwrap();
    assert_eq!(name, "CHECKED");
    assert_eq!(record[2], ("crc".to_string(), crc(&body).to_string()));

    // One flipped bit and the message is refused, naming the checksum.
    let mut damaged = payload.clone();
    damaged[1] ^= 0x01;
    let err = identified(&damaged).unwrap_err();
    assert_eq!(err.code(), "bad_checksum");
    assert!(
        err.to_string()
            .starts_with("packet CHECKED, crc: it reads "),
        "{err}"
    );
    // Too short to hold the checksum at all.
    assert_eq!(code(identified(&payload[..4])), "past_end");

    // A checksum covers from from_bits: here, everything after the first byte.
    assert_eq!(identified(&[7, 0x40, 0x40]).unwrap().0, "SUMMED");
    assert_eq!(code(identified(&[7, 0x40, 0x41])), "bad_checksum");
}

#[test]
fn the_iso_checksum_is_verified_first_byte_first_in_either_byte_order() {
    let mut little = bundle();
    let families = little["families"].as_array_mut().unwrap();
    families.last_mut().unwrap()["byte_order"] = json!("little");
    // MIXED's little-endian values would name the family's order.
    let ident = little["sets"].as_array_mut().unwrap().last_mut().unwrap();
    ident["packets"]
        .as_array_mut()
        .unwrap()
        .retain(|packet| packet["name"] != "MIXED");
    for bundle in [bundle(), little] {
        // The last test vector of ECSS-E-70-41A, A.2.5, with 0x14 as the kind.
        let payload = [0x14, 0x56, 0xF8, 0x9A, 0x00, 0x01, 0x24, 0xDC];
        let (name, record) = identified_in(&bundle, &payload).unwrap();
        assert_eq!(name, "ISO");
        assert_eq!(record[2], ("check".to_string(), 0x24DC.to_string()));
        let mut swapped = payload;
        swapped.swap(6, 7);
        assert_eq!(code(identified_in(&bundle, &swapped)), "bad_checksum");

        // Both sums of these bytes are 0: encoding writes FFFF, and the
        // standard's decoder also takes 0000, but not a single 0 byte.
        let zero_sums = [0x14, 0xD7, 0x14, 0x00, 0x00, 0x00];
        for (check, good) in [([0xFF, 0xFF], true), ([0, 0], true), ([0, 0xFF], false)] {
            let mut payload = zero_sums.to_vec();
            payload.extend_from_slice(&check);
            assert_eq!(
                identified_in(&bundle, &payload).is_ok(),
                good,
                "{payload:02X?}"
            );
        }
    }
}

#[test]
fn damage_a_static_checksum_covers_is_reported_as_a_bad_checksum() {
    let algorithm = crate::checksum::Algorithm::resolve(
        &crate::checksum::preset("CRC-16/IBM-3740")
            .unwrap()
            .checksum(),
    )
    .unwrap();
    let body = [8_u8, b'a', b'b', b'c', b'd'];
    let mut payload = body.to_vec();
    payload.extend_from_slice(&(algorithm.compute(&body) as u16).to_be_bytes());
    assert_eq!(identified(&payload).unwrap().0, "TEXTED");
    // The damage makes the text invalid UTF-8, which the checksum, verified
    // first, explains.
    let mut damaged = payload.clone();
    damaged[2] = 0xFF;
    assert_eq!(code(identified(&damaged)), "bad_checksum");
}

#[test]
fn static_checksums_are_verified_in_order_of_position() {
    // Listed first, `late` sits after `early`. Both cover `data`, so damage
    // there fails both, and the error names the one at the lower position
    // (decoding.md §5.6), whatever order they're listed in.
    let mut bundle = bundle();
    let ident = bundle["sets"].as_array_mut().unwrap().last_mut().unwrap();
    ident["packets"].as_array_mut().unwrap().push(json!({
        "name": "TWICE",
        "identify": { "kind": 30 },
        "entries": [
            { "kind": "field", "name": "kind", "type": "uint", "size_bits": 8 },
            { "kind": "field", "name": "data", "type": "uint", "size_bits": 8 },
            { "kind": "checksum", "name": "late", "offset_bits": 24, "from_bits": 8,
              "algorithm": { "kind": "xor" } },
            { "kind": "checksum", "name": "early", "offset_bits": 16, "from_bits": 8,
              "algorithm": { "kind": "sum", "width": 8 } }
        ]
    }));
    // early = 0x41, the sum of data; late = 0x41 ^ 0x41.
    assert_eq!(
        identified_in(&bundle, &[30, 0x41, 0x41, 0x00]).unwrap().0,
        "TWICE"
    );
    let err = identified_in(&bundle, &[30, 0x42, 0x41, 0x00]).unwrap_err();
    assert_eq!(
        err,
        DecodeError::Entry {
            packet: "TWICE".to_string(),
            path: "early".to_string(),
            problem: Problem::BadChecksum {
                stored: 0x41,
                computed: 0x42
            },
        }
    );
}

/// The `ident` set with packets whose entry that reads to the end has
/// entries after it (IR 2.5, which the fixture's version reads).
fn trailing_bundle() -> Json {
    let mut bundle = bundle();
    let u8_field =
        |name: &str| json!({ "kind": "field", "name": name, "type": "uint", "size_bits": 8 });
    let name = json!({ "kind": "field", "name": "name", "type": "string", "text": "ascii",
                       "length": { "kind": "remaining" } });
    let ident = bundle["sets"].as_array_mut().unwrap().last_mut().unwrap();
    let packets = ident["packets"].as_array_mut().unwrap();
    packets.push(json!({
        "name": "NAMED",
        "identify": { "kind": 40 },
        "entries": [
            u8_field("kind"),
            name,
            u8_field("count"),
            { "kind": "checksum", "name": "check", "from_bits": 8,
              "algorithm": { "kind": "sum", "width": 8 } }
        ]
    }));
    packets.push(json!({
        "name": "ROWS",
        "identify": { "kind": 41 },
        "entries": [
            u8_field("kind"),
            { "kind": "array", "name": "rows", "count": { "kind": "remaining" },
              "element": { "kind": "scalar", "type": "uint", "size_bits": 16 } },
            u8_field("tail")
        ]
    }));
    packets.push(json!({
        "name": "TAILED",
        "identify": { "kind": 42, "mark": 5 },
        "entries": [u8_field("kind"), name.clone(), u8_field("mark")]
    }));
    packets.push(json!({
        "name": "SHORT",
        "identify": { "kind": 43 },
        "entries": [
            u8_field("kind"),
            name,
            { "kind": "field", "name": "v", "type": "uint", "size_bits": 16 },
            { "kind": "checksum", "name": "check", "algorithm": { "kind": "sum", "width": 8 } }
        ]
    }));
    bundle
}

/// What runs to the end has to start in the packet (`decoding.md` §5.5): at
/// its end it's empty, and past it, where the packet was cut before an
/// offset, it's an error, for an array as for text.
#[test]
fn what_runs_to_the_end_starts_before_it() {
    let uint = |name: &str, bits: u32| json!({ "kind": "field", "name": name, "type": "uint", "size_bits": bits });
    let value = with_ident_packets(json!([
        { "name": "ROWS", "identify": { "kind": 50 }, "entries": [
            uint("kind", 8),
            { "kind": "array", "name": "rows", "offset_bits": 32, "count": { "kind": "remaining" },
              "element": { "kind": "scalar", "type": "uint", "size_bits": 16 } }
        ] },
        { "name": "TEXT", "identify": { "kind": 51 }, "entries": [
            uint("kind", 8),
            { "kind": "field", "name": "text", "type": "string", "offset_bits": 32,
              "length": { "kind": "remaining" } }
        ] }
    ]));
    let decoded = |payload: &[u8]| identified_in(&value, payload);
    assert_eq!(
        decoded(&[50, 0, 0, 0, 0, 7]).unwrap(),
        (
            "ROWS".to_string(),
            pairs(&[("kind", "50"), ("rows", "[7]")])
        )
    );
    assert_eq!(
        decoded(&[50, 0, 0, 0]).unwrap(),
        ("ROWS".to_string(), pairs(&[("kind", "50"), ("rows", "[]")]))
    );
    for (kind, name) in [(50, "rows"), (51, "text")] {
        let error = decoded(&[kind, 0, 0]).unwrap_err();
        assert_eq!(error.code(), "past_end");
        assert!(
            error.to_string().contains(name) && error.to_string().contains("32"),
            "{error}"
        );
    }
}

#[test]
fn what_reads_to_the_end_stops_before_the_entries_after_it() {
    let bundle = trailing_bundle();
    let decoded = |payload: &[u8]| identified_in(&bundle, payload);
    // "rate" (72 61 74 65), a count of 7, and their sum: 0xB3 (435 mod 256).
    let rate = [40, 0x72, 0x61, 0x74, 0x65, 7, 0xB3];
    assert_eq!(
        decoded(&rate).unwrap(),
        (
            "NAMED".to_string(),
            pairs(&[
                ("kind", "40"),
                ("name", "\"rate\""),
                ("count", "7"),
                ("check", "179")
            ])
        )
    );
    // The name can be empty: the count and the sum of it follow the kind.
    assert_eq!(
        decoded(&[40, 7, 7]).unwrap().1,
        pairs(&[
            ("kind", "40"),
            ("name", "\"\""),
            ("count", "7"),
            ("check", "7")
        ])
    );
    // The checksum sits at a static position counted back from the end, so
    // it's verified first: damage in the name is a bad checksum, not invalid
    // ASCII (0xFF + 61 + 74 + 65 + 7 is 0x240).
    let mut damaged = rate;
    damaged[1] = 0xFF;
    assert_eq!(
        decoded(&damaged).unwrap_err(),
        DecodeError::Entry {
            packet: "NAMED".to_string(),
            path: "check".to_string(),
            problem: Problem::BadChecksum {
                stored: 0xB3,
                computed: 0x40
            },
        }
    );
    // Too short for the two bytes after the name: the name is past the end,
    // and the checksum, which would cover no byte, isn't verified first.
    for short in [&[40][..], &[40, 7]] {
        let end = short.len() as u64 * 8;
        assert_eq!(
            decoded(short).unwrap_err(),
            DecodeError::Entry {
                packet: "NAMED".to_string(),
                path: "name".to_string(),
                problem: Problem::PastEnd {
                    needed_bits: 24,
                    available_bits: end
                },
            },
            "{short:?}"
        );
    }

    // An array that reads to the end stops before the byte after it.
    assert_eq!(
        decoded(&[41, 0, 1, 0, 2, 9]).unwrap().1,
        pairs(&[("kind", "41"), ("rows", "[1, 2]"), ("tail", "9")])
    );
    assert_eq!(
        decoded(&[41, 9]).unwrap().1,
        pairs(&[("kind", "41"), ("rows", "[]"), ("tail", "9")])
    );
    // Three bytes before the tail hold one element and half of another,
    // which can't read the tail.
    assert_eq!(
        decoded(&[41, 0, 1, 0, 9]).unwrap_err(),
        DecodeError::Entry {
            packet: "ROWS".to_string(),
            path: "rows[1]".to_string(),
            problem: Problem::PastEnd {
                needed_bits: 40,
                available_bits: 32
            },
        }
    );

    // A checksum counted back from the end is verified first only at or
    // past its earliest start (bit 24, after the kind and v): a payload
    // too short for the entries at their smallest is past the end, whatever
    // its bytes, as one cut short of a static checksum is. 43 + 0 + 5 = 48.
    assert_eq!(
        decoded(&[43, 0, 5, 48]).unwrap().1,
        pairs(&[
            ("kind", "43"),
            ("name", "\"\""),
            ("v", "5"),
            ("check", "48")
        ])
    );
    for short in [[43, 0x10, 0x20], [43, 0x10, 0x3B]] {
        assert_eq!(
            decoded(&short).unwrap_err(),
            DecodeError::Entry {
                packet: "SHORT".to_string(),
                path: "name".to_string(),
                problem: Problem::PastEnd {
                    needed_bits: 32,
                    available_bits: 24
                },
            },
            "{short:?}"
        );
    }
    // At its earliest start it's verified: 43 + 1 = 44, not 45.
    assert_eq!(code(decoded(&[43, 0, 1, 45])), "bad_checksum");

    // A key after what reads to the end is read by decoding up to it.
    assert_eq!(
        decoded(&[42, b'a', 5]).unwrap(),
        (
            "TAILED".to_string(),
            pairs(&[("kind", "42"), ("name", "\"a\""), ("mark", "5")])
        )
    );
    assert_eq!(decoded(&[42, b'a', 6]).unwrap().0, "GENERIC");
}

#[test]
fn tables_and_splines_give_engineering_values_and_flag_raw_values_outside_them() {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "vendor_j");
    let engineering = |heater: f64, flow: f64| {
        let text = format!(
            r#"{{"ch": "THM", "sat": "PX-9", "t": "2026-06-01T00:00:00Z", "heater": {heater}, "flow": {flow}}}"#
        );
        let message = Message::new(Payload::Json(text.as_bytes()), now());
        let decoded = sets.decode(&message, &registry()).unwrap();
        assert_eq!(decoded.packet.name, "THERMAL");
        (
            decoded.engineering("heater").unwrap(),
            decoded.engineering("flow").unwrap(),
        )
    };
    // The step table holds -40 from raw 0 until raw 100; it extrapolates,
    // so past raw 300 it holds 60.
    let (heater, flow) = engineering(50.0, 0.5);
    assert_eq!(heater.value, SampleValue::F64(-40.0));
    assert_eq!(heater.quality, Quality::Good);
    // The spline through (0, 0), (1, 1), (2, 0) at 0.5.
    assert_eq!(flow.value, SampleValue::F64(0.6875));
    let (heater, _) = engineering(400.0, 1.0);
    assert_eq!(heater.value, SampleValue::F64(60.0));
    // The spline doesn't extrapolate: a raw value past its points keeps
    // the raw value, flagged.
    let (_, flow) = engineering(0.0, 2.5);
    assert_eq!(flow.value, SampleValue::F64(2.5));
    assert_eq!(flow.quality, Quality::OutOfCalibration);
    assert_eq!(flow.quality.as_str(), "out_of_calibration");
}

#[test]
fn a_piecewise_conversion_flags_raw_values_in_no_segment() {
    let mut bundle = bundle();
    bundle["sets"][1]["packets"][1]["entries"][1]["conversion"] = json!({
        "kind": "piecewise", "segments": [
            { "below": 0,
              "conversion": { "kind": "linear", "scale": -2.0, "offset": 0.0 } },
            { "min": 0.5, "max": 2,
              "conversion": { "kind": "poly", "coefficients": [1, 0, 1] } }
        ]
    });
    let artifacts = artifacts_of(&bundle);
    let sets = family_sets(&artifacts, "vendor_j");
    let flow = |raw: &str| {
        let text = format!(
            r#"{{"ch": "THM", "sat": "PX-9", "t": "2026-06-01T00:00:00Z", "heater": 1, "flow": {raw}}}"#
        );
        let message = Message::new(Payload::Json(text.as_bytes()), now());
        let decoded = sets.decode(&message, &registry()).unwrap();
        let flow = decoded.engineering("flow").unwrap();
        (flow.value, flow.quality)
    };
    let good = |x: f64| (SampleValue::F64(x), Quality::Good);
    assert_eq!(flow("-1.5"), good(3.0));
    assert_eq!(flow("0.5"), good(1.25));
    assert_eq!(flow("2"), good(5.0));
    // In the gap and past the end, the raw value is kept and flagged.
    for outside in [0.0, 0.25, 2.5] {
        assert_eq!(
            flow(&outside.to_string()),
            (SampleValue::F64(outside), Quality::OutOfCalibration)
        );
    }
}

/// Bindings that send vendor_j's PX-9 and legacy's box-1 to the newer
/// sets, from well before any message.
fn timed_registry() -> Bindings {
    Bindings::from_toml(
        r#"
mdl_version = "2.0"

[[binding]]
family = "vendor_j"
native_id = "PX-9"
asset = "SAT-57"
set = "vendor_j_v2"
effective_from = "2000-01-01T00:00:00Z"

[[binding]]
family = "legacy"
native_id = "box-1"
asset = "BOX-1"
set = "legacy_v2"
effective_from = "2000-01-01T00:00:00Z"
"#,
    )
    .unwrap()
}

#[test]
fn an_elapsed_time_counts_units_since_its_epoch_on_its_scale() {
    let decode = |sets: &FamilySets, text: &str| {
        let message = Message::new(Payload::Json(text.as_bytes()), now());
        sets.decode(&message, &timed_registry())
            .map(|decoded| decoded.event_time)
    };
    // Unix milliseconds.
    let sets = family_sets(&artifacts(), "vendor_j");
    assert_eq!(
        decode(&sets, r#"{"sat": "PX-9", "t_ms": 1780315200250}"#),
        Ok(EventTime::At(instant("2026-06-01T12:00:00.25Z")))
    );
    // Float seconds on the tai scale from 2000: TAI was 32 s ahead of UTC
    // then.
    let mut bundle = bundle();
    bundle["sets"][3]["time"] = json!({ "kind": "elapsed", "unit": "s",
        "epoch": "2000-01-01T00:00:00Z", "scale": "tai" });
    bundle["sets"][3]["packets"][0]["entries"][0]["type"] = json!("float");
    let sets = family_sets(&artifacts_of(&bundle), "vendor_j");
    assert_eq!(
        decode(&sets, r#"{"sat": "PX-9", "t_ms": 1.5}"#),
        Ok(EventTime::At(instant("1999-12-31T23:59:29.5Z")))
    );
    assert_eq!(
        code(decode(&sets, r#"{"sat": "PX-9", "t_ms": 1e300}"#)),
        "invalid_time"
    );
}

#[test]
fn a_gps_time_is_a_week_and_time_of_week_and_a_short_week_is_resolved_by_ground_time() {
    let sets = family_sets(&artifacts(), "legacy");
    let decode = |week: u16, tow_ms: u32, ground: &str| {
        let mut payload = week.to_le_bytes().to_vec();
        payload.extend_from_slice(&tow_ms.to_le_bytes());
        let message = Message::new(Payload::Binary(&payload), ground.parse().unwrap());
        sets.decode(&message, &timed_registry())
            .map(|decoded| decoded.event_time)
    };
    // Week 2421, 373 in 10 bits; 129,618 s into it is 12:00:18 GPS, which
    // is 12:00:00 UTC (GPS is 18 s ahead since 2017).
    assert_eq!(
        decode(373, 129_618_000, "2026-06-01T12:00:05Z"),
        Ok(EventTime::At(instant("2026-06-01T12:00:00Z")))
    );
    // Received in 2006, the same count is a cycle earlier: week 1397, when
    // GPS was 14 s ahead.
    assert_eq!(
        decode(373, 129_618_000, "2006-10-20T00:00:00Z"),
        Ok(EventTime::At(instant("2006-10-16T12:00:04Z")))
    );
    // Only the low 10 bits of the week count.
    assert_eq!(
        decode(373 + 1024, 129_618_000, "2026-06-01T12:00:05Z"),
        Ok(EventTime::At(instant("2026-06-01T12:00:00Z")))
    );
}

#[test]
fn a_tai_time_code_is_turned_into_utc_through_the_leap_seconds() {
    // The CCSDS epoch: 1958-01-01 on the tai scale.
    let mut bundle = bundle();
    bundle["sets"][0]["time"]["epoch"] = json!("1958-01-01T00:00:00Z");
    bundle["sets"][0]["time"]["scale"] = json!("tai");
    let sets = family_sets(&artifacts_of(&bundle), "vendor_x");
    let hk = Hk {
        flags: 0,
        samples: &[],
        pos: None,
        label: b"",
        blobs: &[],
    }
    .bytes();
    let time_of = |coarse: u32| {
        let mut payload = hk.clone();
        payload[0..4].copy_from_slice(&coarse.to_be_bytes());
        payload[4..6].copy_from_slice(&[0, 0]);
        let message = Message::new(Payload::Binary(&payload), now()).with_metadata(HK_METADATA);
        sets.decode(&message, &registry()).unwrap().event_time
    };
    // 2026-06-01T12:00:37 TAI is 12:00:00 UTC.
    assert_eq!(
        time_of(2_159_006_437),
        EventTime::At(instant("2026-06-01T12:00:00Z"))
    );
    // TAI 2017-01-01T00:00:36 is the leap second 2016-12-31T23:59:60 UTC,
    // held to the instant before it ends.
    assert_eq!(
        time_of(1_861_920_036),
        EventTime::At(instant("2016-12-31T23:59:59.999999999Z"))
    );
}

#[test]
fn a_correlation_reads_its_absolute_clock_on_its_epoch_and_scale() {
    // The TIME packet's clock counts GPS microseconds since 1980.
    let mut bundle = bundle();
    let correlate = &mut bundle["sets"][2]["time"]["correlate"];
    correlate["epoch"] = json!("1980-01-06T00:00:00Z");
    correlate["scale"] = json!("gps");
    let artifacts = artifacts_of(&bundle);
    let legacy = family_sets(&artifacts, "legacy");
    // 2023-11-14T22:13:20Z is 1,700,000,000 Unix seconds; GPS is 18 s
    // ahead, from an epoch 315,964,800 s later.
    let gps_us = (1_700_000_000 + 18 - 315_964_800) * 1_000_000;
    let payload = time_packet(gps_us, 1234);
    let decoded = legacy
        .decode(&Message::new(Payload::Binary(&payload), now()), &registry())
        .unwrap();
    let mut correlator = Correlator::new();
    assert!(correlator.observe(&decoded));
    assert_eq!(
        correlator.absolute(&decoded),
        Some(instant("2023-11-14T22:13:20Z"))
    );
}

#[test]
fn a_sample_is_in_its_params_unit_and_an_engineering_value_in_its_fields() {
    // BUS's voltage in millivolts, unconverted, for a param in volts.
    let mut bundle = bundle();
    let field = &mut bundle["sets"][1]["packets"][0]["entries"][0];
    field["unit"] = json!("mV");
    field.as_object_mut().unwrap().remove("conversion");
    let artifacts = artifacts_of(&bundle);
    let sets = family_sets(&artifacts, "vendor_j");
    let text = r#"{"ch": "PWR.BUS.V", "sat": "PX-9", "t": "2026-06-01T00:00:00Z", "v": 1500, "cells": []}"#;
    let decoded = sets
        .decode(
            &Message::new(Payload::Json(text.as_bytes()), now()),
            &registry(),
        )
        .unwrap();
    let voltage = decoded
        .samples
        .iter()
        .find(|sample| sample.param == "eps.bus_voltage")
        .unwrap();
    assert_eq!(voltage.value, SampleValue::F64(1.5));
    assert_eq!(
        decoded.engineering("v").unwrap().value,
        SampleValue::I64(1500)
    );
}

/// The kitchen sink's assets: one per family the fixture adds for it.
fn sink_registry() -> Bindings {
    Bindings::from_toml(
        r#"
mdl_version = "2.0"

[[binding]]
family = "sink"
native_id = 4
asset = "SINK-4"
set = "sink_v1"
effective_from = "2026-01-01T00:00:00Z"

[[binding]]
family = "sink_json"
native_id = "N1"
asset = "SINK-N1"
set = "sink_json_v1"
effective_from = "2026-01-01T00:00:00Z"

[[binding]]
family = "legacy"
native_id = "box-1"
asset = "BOX-1"
set = "legacy_v3"
effective_from = "2026-01-01T00:00:00Z"
"#,
    )
    .unwrap()
}

/// The kitchen sink's SIGNS packet: a little-endian sign-magnitude field
/// through a conversion, and ones' complement elements; either form's
/// second zero reads as 0.
#[test]
fn signed_forms_decode_and_their_second_zero_is_zero() {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "sink");
    let metadata = [("msg", MetaValue::Uint(2)), ("node", MetaValue::Uint(4))];
    let decode = |payload: &[u8]| {
        let message = Message::new(Payload::Binary(payload), now()).with_metadata(&metadata);
        let decoded = sets.decode(&message, &sink_registry()).unwrap();
        assert_eq!(decoded.packet.name, "SIGNS");
        (
            shown(&decoded.record),
            decoded.engineering("trim").map(|trim| trim.value),
        )
    };
    let pair = |name: &str, value: &str| (name.to_string(), value.to_string());
    // A CUC time of 0, trim 0x807B (little-endian), offsets FE 05 FF.
    let (record, trim) = decode(&[0, 0, 0, 0, 0x7B, 0x80, 0xFE, 0x05, 0xFF]);
    assert_eq!(
        record,
        [pair("trim", "-123"), pair("offsets", "[-1, 5, 0]")]
    );
    assert_eq!(trim, Some(SampleValue::F64(-1.23)));
    // trim 0x8000, sign-magnitude's other zero; offsets FF 7F 80.
    let (record, trim) = decode(&[0, 0, 0, 0, 0x00, 0x80, 0xFF, 0x7F, 0x80]);
    assert_eq!(
        record,
        [pair("trim", "0"), pair("offsets", "[0, 127, -127]")]
    );
    assert_eq!(trim, Some(SampleValue::F64(0.0)));
    // The ends: -32767 and -127, as many negatives as positives.
    let (record, _) = decode(&[0, 0, 0, 0, 0xFF, 0xFF, 0x80, 0x00, 0x00]);
    assert_eq!(
        record,
        [pair("trim", "-32767"), pair("offsets", "[-127, 0, 0]")]
    );
}

#[test]
fn the_kitchen_sink_packet_decodes_every_kind_of_entry() {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "sink");
    let mut payload = Vec::new();
    // CUC seconds, big-endian whatever the family's order: 2026-06-01
    // 12:00:37 TAI is 12:00:00 UTC.
    payload.extend_from_slice(&2_159_006_437_u32.to_be_bytes());
    // count: its own big-endian order.
    payload.extend_from_slice(&(-42_i16).to_be_bytes());
    // armed in the top bit, then seven bits of padding.
    payload.push(0b1000_0000);
    // label: "Aé" in Latin-1, terminated inside its eight bytes.
    payload.extend_from_slice(&[b'A', 0xE9, 0, 0, 0, 0, 0, 0]);
    // name: name_len * 2 + 1 bytes of UTF-8.
    payload.push(2);
    payload.extend_from_slice("naïf".as_bytes());
    for x in [0.5_f32, 0.5, 0.5, 0.5, 1.5, -2.25, 0.125] {
        payload.extend_from_slice(&x.to_le_bytes());
    }
    for x in [383_000_000_i32, -770_000_000, 120] {
        payload.extend_from_slice(&x.to_le_bytes());
    }
    // temps: -128 is no reading.
    payload.extend_from_slice(&[(-128_i8).to_le_bytes()[0], 25, 100]);
    // flags 11: ne1, gt1 and ge1 are there, lt1 and le1 aren't, and any1
    // is, by its mask (11 & 3 == 3).
    payload.extend_from_slice(&[11, 1, 2, 3, 4]);
    payload.extend_from_slice(b"TX1RX2");
    payload.extend_from_slice(&[0xDE, 0xAD]);
    let metadata = [("msg", MetaValue::Uint(1)), ("node", MetaValue::Uint(4))];
    let message = Message::new(Payload::Binary(&payload), now()).with_metadata(&metadata);
    let decoded = sets.decode(&message, &sink_registry()).unwrap();

    assert_eq!(decoded.route.binding.asset, "SINK-4");
    assert_eq!(decoded.packet.name, "MIXED");
    assert_eq!(
        decoded.event_time,
        EventTime::At(instant("2026-06-01T12:00:00Z"))
    );
    let names: Vec<&str> = decoded.record.iter().map(|(name, _)| name).collect();
    assert_eq!(
        names,
        [
            "count", "armed", "label", "name_len", "name", "q", "ve", "vn", "vu", "lat", "lon",
            "alt", "temps", "flags", "ne1", "gt1", "ge1", "any1", "tags", "rest"
        ]
    );
    assert_eq!(
        decoded.record.get("name").map(show).as_deref(),
        Some("\"naïf\"")
    );
    assert_eq!(
        decoded.record.get("tags").map(show).as_deref(),
        Some("[\"TX1\", \"RX2\"]")
    );
    // The spline through (-50, -50), (0, 0) and (50, 60) is natural: no
    // curvature at its ends, 0.006 at 0. At 25 that's 29.0625; past 50 it
    // goes on straight at 60/50 + 50 * 0.006 / 6 = 1.25, so 100 is 122.5.
    assert_eq!(
        decoded.samples.iter().map(sample_text).collect::<Vec<_>>(),
        triples(&[
            ("sink.count", "I64(-42) at count", "good"),
            ("sink.armed", "Bool(true) at armed", "good"),
            ("sink.label", "Str(\"Aé\") at label", "good"),
            ("sink.temps", "I64(-128) at temps[0]", "invalid"),
            ("sink.temps", "F64(29.0625) at temps[1]", "good"),
            ("sink.temps", "F64(122.5) at temps[2]", "good"),
            ("sink.raw", "Bytes([222, 173]) at rest", "good"),
            // Composites follow, by canonical name.
            (
                "nav.pos_ecef",
                "Vec3 { frame: Geodetic, x: 38.3, y: -77.0, z: 120.0 } at lat,lon,alt",
                "good"
            ),
            (
                "sink.attitude",
                "Quat { frame: Body, w: 0.5, x: 0.5, y: 0.5, z: 0.5 } at q[0],q[1],q[2],q[3]",
                "good"
            ),
            (
                "sink.velocity",
                "Vec3 { frame: Enu, x: 1.5, y: -2.25, z: 0.125 } at ve,vn,vu",
                "good"
            ),
        ])
    );
}

#[test]
fn the_kitchen_sink_json_packet_keeps_time_on_the_tt_scale() {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "sink_json");
    let decode = |text: &str| {
        let message = Message::new(Payload::Json(text.as_bytes()), now());
        let decoded = sets.decode(&message, &sink_registry()).unwrap();
        (
            decoded.event_time,
            decoded.samples.iter().map(sample_text).collect::<Vec<_>>(),
        )
    };
    // J2000: 2000-01-01T12:00:00 TT is 32.184 s after TAI, which was 32 s
    // after UTC.
    assert_eq!(
        decode(r#"{"type": "status", "node": "N1", "t": 0, "armed": true}"#),
        (
            EventTime::At(instant("2000-01-01T11:58:55.816Z")),
            triples(&[("sink.armed", "Bool(true) at armed", "good")])
        )
    );
    // armed is optional.
    assert_eq!(
        decode(r#"{"type": "status", "node": "N1", "t": 1.5}"#),
        (EventTime::At(instant("2000-01-01T11:58:57.316Z")), vec![])
    );
}

#[test]
fn a_gps_elapsed_time_counts_nanoseconds_from_the_gps_epoch() {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "legacy");
    // 10^18 ns after 1980-01-06 is 2011-09-14T01:46:40 GPS, 15 leap seconds
    // ahead of UTC.
    let payload = 1_000_000_000_000_000_000_u64.to_le_bytes();
    let message = Message::new(Payload::Binary(&payload), now());
    let decoded = sets.decode(&message, &sink_registry()).unwrap();
    assert_eq!(decoded.packet.name, "TICK");
    assert_eq!(
        decoded.event_time,
        EventTime::At(instant("2011-09-14T01:46:25Z"))
    );
}

#[test]
fn a_time_field_holding_a_sentinel_has_ground_time_only() {
    let mut bundle = bundle();
    let legacy = bundle["sets"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|set| set["name"] == "legacy_v3")
        .unwrap();
    legacy["packets"][0]["entries"][0]["invalid"] = json!([0]);
    let artifacts = artifacts_of(&bundle);
    let sets = family_sets(&artifacts, "legacy");
    let registry = sink_registry();
    let event_time = |count: u64| {
        let payload = count.to_le_bytes();
        let message = Message::new(Payload::Binary(&payload), now());
        sets.decode(&message, &registry).unwrap().event_time
    };
    assert_eq!(event_time(0), EventTime::Ground);
    assert_eq!(
        event_time(1_000_000_000_000_000_000),
        EventTime::At(instant("2011-09-14T01:46:25Z"))
    );
}

/// The kitchen sink's GRID: two rows of `cols` temperatures, the last
/// index fastest. Each value is a sample at its full path, its index its
/// position in its row.
#[test]
fn an_array_of_arrays_decodes_row_by_row_into_samples() {
    let artifacts = artifacts();
    let sets = family_sets(&artifacts, "sink");
    let metadata = [("msg", MetaValue::Uint(4)), ("node", MetaValue::Uint(4))];
    let decode = |payload: &[u8]| {
        let message = Message::new(Payload::Binary(payload), now()).with_metadata(&metadata);
        sets.decode(&message, &sink_registry())
    };
    // A CUC time of 0, cols 3, then rows 1 2 3 and -4 5 -6.
    let decoded = decode(&[0, 0, 0, 0, 3, 1, 2, 3, 0xFC, 5, 0xFA]).unwrap();
    assert_eq!(decoded.packet.name, "GRID");
    assert_eq!(
        shown(&decoded.record),
        pairs(&[("cols", "3"), ("grid", "[[1, 2, 3], [-4, 5, -6]]")])
    );
    let samples: Vec<(&str, &str, Option<u64>, SampleValue)> = decoded
        .samples
        .iter()
        .map(|s| (s.param, s.path.as_str(), s.index, s.value.clone()))
        .collect();
    assert_eq!(
        samples,
        [
            ("sink.temps", "grid[0][0]", Some(0), SampleValue::F64(1.0)),
            ("sink.temps", "grid[0][1]", Some(1), SampleValue::F64(2.0)),
            ("sink.temps", "grid[0][2]", Some(2), SampleValue::F64(3.0)),
            ("sink.temps", "grid[1][0]", Some(0), SampleValue::F64(-4.0)),
            ("sink.temps", "grid[1][1]", Some(1), SampleValue::F64(5.0)),
            ("sink.temps", "grid[1][2]", Some(2), SampleValue::F64(-6.0)),
        ]
    );
    assert_eq!(
        decoded.engineering("grid[1][2]").map(|value| value.value),
        Some(SampleValue::I64(-6))
    );
    assert_eq!(decoded.engineering("grid[1]"), None);

    // Rows of no elements take no bits, which an element can't.
    let err = decode(&[0, 0, 0, 0, 0, 0]).unwrap_err();
    assert_eq!(err.code(), "empty_element");
    assert!(
        err.to_string().starts_with("packet GRID, grid[0]: "),
        "{err}"
    );
    // Before a row is read, the count check takes each to be at least a
    // bit (decoding.md §5.5), and nothing is left for two.
    let err = decode(&[0, 0, 0, 0, 0]).unwrap_err();
    assert_eq!(err.code(), "past_end");
    assert!(err.to_string().starts_with("packet GRID, grid: "), "{err}");
    // A row longer than the bytes left is refused before it's read.
    let err = decode(&[0, 0, 0, 0, 5, 1, 2, 3]).unwrap_err();
    assert_eq!(err.code(), "past_end");
    assert!(
        err.to_string().starts_with("packet GRID, grid[0]: "),
        "{err}"
    );
}

/// Bits read most significant first, so 0x12 0x34 0x56 holds the nibbles
/// 1 to 6; a fixed inner count gives every row an exact size.
#[test]
fn an_array_of_arrays_packs_narrow_values_row_after_row() {
    let mut bundle = bundle();
    let ident = bundle["sets"].as_array_mut().unwrap().last_mut().unwrap();
    ident["packets"].as_array_mut().unwrap().push(json!({
        "name": "NIBBLES",
        "identify": { "kind": 12 },
        "entries": [
            { "kind": "field", "name": "kind", "type": "uint", "size_bits": 8 },
            { "kind": "field", "name": "rows", "type": "uint", "size_bits": 8 },
            { "kind": "array", "name": "grid", "count": { "kind": "field", "field": "rows" },
              "element": { "kind": "array", "count": { "kind": "fixed", "count": 3 },
                           "element": { "kind": "scalar", "type": "uint", "size_bits": 4 } } },
            { "kind": "field", "name": "after", "type": "uint", "size_bits": 8 }
        ]
    }));
    assert_eq!(
        identified_in(&bundle, &[12, 2, 0x12, 0x34, 0x56, 9])
            .unwrap()
            .1,
        pairs(&[
            ("kind", "12"),
            ("rows", "2"),
            ("grid", "[[1, 2, 3], [4, 5, 6]]"),
            ("after", "9")
        ])
    );
    // Three rows of three nibbles need 36 bits, and 32 are left.
    let err = identified_in(&bundle, &[12, 3, 0x12, 0x34, 0x56, 9]).unwrap_err();
    assert_eq!(err.code(), "past_end");
    assert!(
        err.to_string().starts_with("packet NIBBLES, grid: "),
        "{err}"
    );
}

#[test]
fn a_json_array_of_arrays_takes_rows_of_any_length() {
    let artifacts = with_doc_family(json!([
        { "name": "ANY", "entries": [
            { "kind": "array", "name": "m", "pointer": "/m",
              "element": { "kind": "array",
                           "element": { "kind": "scalar", "type": "float", "unit": "A" } },
              "canonical": "eps.bus_current" }
        ] }
    ]));
    let sets = family_sets(&artifacts, "doc");
    let decode = |text: &str| {
        let message = Message::new(Payload::Json(text.as_bytes()), now());
        sets.decode(&message, &doc_bindings())
    };
    let decoded = decode(r#"{"m": [[1, 2.5], [], null, [3, null]]}"#).unwrap();
    assert_eq!(
        shown(&decoded.record),
        pairs(&[("m", "[[1, 2.5], [], null, [3, null]]")])
    );
    assert_eq!(
        decoded.samples.iter().map(sample_text).collect::<Vec<_>>(),
        triples(&[
            ("eps.bus_current", "F64(1.0) at m[0][0]", "good"),
            ("eps.bus_current", "F64(2.5) at m[0][1]", "good"),
            ("eps.bus_current", "F64(3.0) at m[3][0]", "good"),
        ])
    );
    assert_eq!(
        decoded
            .samples
            .iter()
            .map(|sample| sample.index)
            .collect::<Vec<_>>(),
        [Some(0), Some(1), Some(0)]
    );
    let err = decode(r#"{"m": [[1], 2]}"#).unwrap_err();
    assert_eq!(err.code(), "wrong_type");
    assert!(err.to_string().starts_with("packet ANY, m[1]: "), "{err}");
}

/// A composite's members may be elements of an array of arrays, named by
/// an index per dimension.
#[test]
fn a_composite_takes_elements_of_an_array_of_arrays() {
    let mut bundle = bundle();
    let ident = bundle["sets"].as_array_mut().unwrap().last_mut().unwrap();
    ident["packets"].as_array_mut().unwrap().push(json!({
        "name": "VELOCITIES",
        "identify": { "kind": 13 },
        "entries": [
            { "kind": "field", "name": "kind", "type": "uint", "size_bits": 8 },
            { "kind": "array", "name": "v", "count": { "kind": "fixed", "count": 2 },
              "element": { "kind": "array", "count": { "kind": "fixed", "count": 3 },
                           "element": { "kind": "scalar", "type": "int", "size_bits": 8,
                                        "unit": "m/s" } } }
        ],
        "composites": [
            { "canonical": "sink.velocity", "frame": "NED", "members": ["v[1][0]", "v[1][1]", "v[1][2]"] }
        ]
    }));
    let artifacts = artifacts_of(&bundle);
    let sets = family_sets(&artifacts, "ident");
    let payload = [13, 1, 2, 3, 4, 0xFB, 6];
    let decoded = sets
        .decode(&Message::new(Payload::Binary(&payload), now()), &registry())
        .unwrap();
    assert_eq!(
        decoded.samples.iter().map(sample_text).collect::<Vec<_>>(),
        triples(&[(
            "sink.velocity",
            "Vec3 { frame: Ned, x: 4.0, y: -5.0, z: 6.0 } at v[1][0],v[1][1],v[1][2]",
            "good"
        )])
    );
}

/// The bundle with `ident_v1`'s packets replaced by these.
fn with_ident_packets(packets: Json) -> Json {
    let mut value = bundle();
    for set in value["sets"].as_array_mut().unwrap() {
        if set["name"] == "ident_v1" {
            set["packets"] = packets.clone();
        }
    }
    value
}

#[test]
fn a_packet_holds_its_own_length_in_a_field() {
    let uint = |name: &str, bits: u32| json!({ "kind": "field", "name": name, "type": "uint", "size_bits": bits });
    let rest = json!({ "kind": "field", "name": "rest", "type": "bytes",
                       "length": { "kind": "remaining" } });
    let value = with_ident_packets(json!([
        { "name": "SPACE", "identify": { "kind": 30 },
          "length": { "kind": "field", "field": "len", "add": 3 },
          "entries": [uint("kind", 8), uint("len", 16), uint("data", 8), rest.clone()] },
        { "name": "BELOW", "identify": { "kind": 31 },
          "length": { "kind": "field", "field": "len", "multiply": 2, "add": -5 },
          "entries": [uint("kind", 8), uint("len", 8)] },
    ]));
    let decode = |payload: &[u8]| identified_in(&value, payload);
    let expected = (
        "SPACE".to_string(),
        pairs(&[
            ("kind", "30"),
            ("len", "3"),
            ("data", "170"),
            ("rest", "[187, 204]"),
        ]),
    );
    // 3 + 3 = 6 bytes: what reads to the end reads to the packet's end, and
    // bytes after it are no part of it.
    assert_eq!(decode(&[30, 0, 3, 0xAA, 0xBB, 0xCC]).unwrap(), expected);
    assert_eq!(
        decode(&[30, 0, 3, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE]).unwrap(),
        expected
    );
    let err = decode(&[30, 0, 4, 0xAA, 0xBB, 0xCC]).unwrap_err();
    assert_eq!(
        err,
        DecodeError::TooShort {
            packet: "SPACE".into(),
            needed: 7,
            given: 6,
            exact: true,
        }
    );
    assert_eq!(
        err.to_string(),
        "packet SPACE is 7 bytes, but the payload has 6"
    );
    // The field is read first: a payload that ends inside it is past_end,
    // named by the field.
    let err = decode(&[30, 0]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "packet SPACE, len: it needs the packet's bits up to 24, but the packet has 16"
    );
    // A length that ends the packet before the field does fails where the
    // field is read again, as any short packet does.
    let err = decode(&[31, 3, 0xFF]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "packet BELOW, len: it needs the packet's bits up to 16, but the packet has 8"
    );
    // A length below 0 is bad_length, named by the field.
    let err = decode(&[31, 2, 0xFF]).unwrap_err();
    assert_eq!(err.code(), "bad_length");
    assert_eq!(
        err.to_string(),
        "packet BELOW, len: the packet's length it gives is -1 bytes"
    );
    assert_eq!(
        decode(&[31, 4, 0xFF, 0xFF]).unwrap(),
        ("BELOW".to_string(), pairs(&[("kind", "31"), ("len", "4")]))
    );
}

#[test]
fn a_key_after_what_reads_to_the_end_is_read_within_the_length() {
    let uint = |name: &str, bits: u32| json!({ "kind": "field", "name": name, "type": "uint", "size_bits": bits });
    let value = with_ident_packets(json!([
        { "name": "ANY", "entries": [uint("kind", 8)] },
        { "name": "TAILED", "identify": { "kind": 32, "tail": 9 },
          "length": { "kind": "field", "field": "len" },
          "entries": [
              uint("kind", 8),
              uint("len", 8),
              { "kind": "field", "name": "rest", "type": "bytes",
                "length": { "kind": "remaining" } },
              uint("tail", 8)
          ] },
    ]));
    let name = |payload: &[u8]| identified_in(&value, payload).unwrap().0;
    // The tail sits at the packet's end, byte 4 of 5, not the payload's.
    assert_eq!(name(&[32, 4, 0xAA, 9]), "TAILED");
    assert_eq!(name(&[32, 4, 0xAA, 9, 0xEE, 0xEE]), "TAILED");
    assert_eq!(name(&[32, 4, 0xAA, 8, 9]), "ANY");
    // A length longer than the payload doesn't cut it, so the key is read
    // at the payload's end, and decoding reports the length.
    let err = identified_in(&value, &[32, 6, 0xAA, 9]).unwrap_err();
    assert_eq!(err.code(), "too_short");
}

/// The bundle, at IR 2.6, with a binary family `clock` and a JSON family
/// `clockj`, each with a fixed alias, whose packets hold times.
fn time_artifacts() -> Artifacts {
    let mut bundle = bundle();
    for name in [
        "obc.time",
        "obc.float_time",
        "obc.text_time",
        "obc.event_time",
    ] {
        bundle["catalog"]["params"][name] = json!({ "type": "time" });
    }
    bundle["families"].as_array_mut().unwrap().extend([
        json!({ "name": "clock", "encoding": "binary", "byte_order": "big",
                "alias": { "kind": "fixed", "value": "c" } }),
        json!({ "name": "clockj", "encoding": "json",
                "alias": { "kind": "fixed", "value": "j" } }),
    ]);
    bundle["sets"].as_array_mut().unwrap().extend([
        json!({ "name": "clock_v1", "family": "clock", "packets": [{
            "name": "T",
            "entries": [
                // A CCSDS time code, 4 coarse and 2 fine bytes, all ones
                // until the clock is set.
                { "kind": "field", "name": "cuc", "type": "uint", "size_bits": 48,
                  "conversion": { "kind": "time", "epoch": "1958-01-01T00:00:00Z",
                                  "scale": "tai", "unit": "s", "fraction_bits": 16 },
                  "canonical": "obc.time", "invalid": [281474976710655_u64] },
                // Milliseconds from 2026, mapped to nothing.
                { "kind": "field", "name": "ms", "type": "int", "size_bits": 32,
                  "conversion": { "kind": "time", "epoch": "2026-01-01T00:00:00Z",
                                  "scale": "utc", "unit": "ms" } },
                { "kind": "field", "name": "f", "type": "float", "size_bits": 64,
                  "conversion": { "kind": "time", "epoch": "1970-01-01T00:00:00Z",
                                  "scale": "utc", "unit": "s" },
                  "canonical": "obc.float_time" }
            ]
        }]}),
        json!({ "name": "clockj_v1", "family": "clockj",
                "time": { "kind": "elapsed", "unit": "ms", "epoch": "1970-01-01T00:00:00Z",
                          "scale": "utc" },
                "packets": [{
            "name": "J",
            "time_field": "t",
            "entries": [
                // Event time, also a sample.
                { "kind": "field", "name": "t", "type": "uint", "pointer": "/t",
                  "conversion": { "kind": "time", "epoch": "1970-01-01T00:00:00Z",
                                  "scale": "utc", "unit": "ms" },
                  "canonical": "obc.event_time" },
                { "kind": "field", "name": "at", "type": "string", "pointer": "/at",
                  "conversion": { "kind": "time" }, "canonical": "obc.text_time" }
            ]
        }]}),
    ]);
    artifacts_of(&bundle)
}

fn clock_bindings() -> Bindings {
    Bindings::from_toml(
        r#"
mdl_version = "2.0"

[[binding]]
family = "clock"
native_id = "c"
asset = "C-1"
set = "clock_v1"
effective_from = "2026-01-01T00:00:00Z"

[[binding]]
family = "clockj"
native_id = "j"
asset = "J-1"
set = "clockj_v1"
effective_from = "2026-01-01T00:00:00Z"
"#,
    )
    .unwrap()
}

/// A `clock` payload: the time code, the milliseconds and the float.
fn clock_payload(cuc: u64, ms: i32, f: f64) -> Vec<u8> {
    let mut out = cuc.to_be_bytes()[2..].to_vec();
    out.extend_from_slice(&ms.to_be_bytes());
    out.extend_from_slice(&f.to_be_bytes());
    out
}

fn time_value(text: &str) -> SampleValue {
    SampleValue::Time(text.parse().unwrap())
}

#[test]
fn a_time_field_gives_an_instant() {
    let artifacts = time_artifacts();
    let sets = family_sets(&artifacts, "clock");
    // 2000-01-01T00:00:00Z is 15,340 days and 32 leap seconds after the
    // TAI epoch; 0x4000 is a quarter second.
    let seconds = 15_340 * 86_400 + 32;
    let payload = clock_payload((seconds << 16) + 0x4000, -1500, 1.5);
    let message = Message::new(Payload::Binary(&payload), now());
    let decoded = sets.decode(&message, &clock_bindings()).unwrap();
    let samples: Vec<(&str, SampleValue, Quality)> = decoded
        .samples
        .iter()
        .map(|sample| (sample.param, sample.value.clone(), sample.quality))
        .collect();
    assert_eq!(
        samples,
        [
            (
                "obc.time",
                time_value("2000-01-01T00:00:00.25Z"),
                Quality::Good
            ),
            (
                "obc.float_time",
                time_value("1970-01-01T00:00:01.5Z"),
                Quality::Good
            ),
        ]
    );
    // A field mapped to nothing has an instant too.
    assert_eq!(
        decoded.engineering("ms"),
        Some(Engineering {
            value: time_value("2025-12-31T23:59:58.5Z"),
            quality: Quality::Good
        })
    );
    // The raw values are the counts.
    assert_eq!(decoded.record.get("ms"), Some(&Value::Int(-1500)));
}

#[test]
fn a_time_with_no_instant_keeps_its_raw_value() {
    let artifacts = time_artifacts();
    let sets = family_sets(&artifacts, "clock");
    let decode = |payload: Vec<u8>| {
        let message = Message::new(Payload::Binary(&payload), now());
        let decoded = sets.decode(&message, &clock_bindings()).unwrap();
        decoded
            .samples
            .iter()
            .map(|sample| (sample.value.clone(), sample.quality))
            .collect::<Vec<_>>()
    };
    // An unset clock is a sentinel; a float past year 9999 is out of range,
    // and NaN isn't finite.
    let unset = (1_u64 << 48) - 1;
    assert_eq!(
        decode(clock_payload(unset, 0, 1e25)),
        [
            (SampleValue::U64(unset), Quality::Invalid),
            (SampleValue::F64(1e25), Quality::OutOfRange),
        ]
    );
    let nan = decode(clock_payload(0, 0, f64::NAN));
    assert_eq!(nan[1].1, Quality::NonFinite);
    assert_eq!(
        nan[0],
        (time_value("1957-12-31T23:59:50Z"), Quality::Good),
        "TAI's epoch is 10 s before UTC's 1958 label, as the table's first offset says"
    );
}

#[test]
fn a_json_time_reads_rfc_3339_text_and_a_clock_field_maps_a_time_param() {
    let artifacts = time_artifacts();
    let sets = family_sets(&artifacts, "clockj");
    let decode = |text: &str| {
        let message = Message::new(Payload::Json(text.as_bytes()), now());
        let decoded = sets.decode(&message, &clock_bindings()).unwrap();
        let samples: Vec<(&str, SampleValue, Quality)> = decoded
            .samples
            .iter()
            .map(|sample| (sample.param, sample.value.clone(), sample.quality))
            .collect();
        (decoded.event_time, samples)
    };
    let (event_time, samples) =
        decode(r#"{"t": 1780315200250, "at": "2026-06-01T14:00:00.25+02:00"}"#);
    let at: Timestamp = "2026-06-01T12:00:00.25Z".parse().unwrap();
    assert_eq!(event_time, EventTime::At(at));
    assert_eq!(
        samples,
        [
            ("obc.event_time", SampleValue::Time(at), Quality::Good),
            ("obc.text_time", SampleValue::Time(at), Quality::Good),
        ]
    );
    let (_, samples) = decode(r#"{"t": 0, "at": "noon"}"#);
    assert_eq!(
        samples[1],
        (
            "obc.text_time",
            SampleValue::Str("noon".to_string()),
            Quality::OutOfRange
        )
    );
}

/// The bundle with a binary family `marked` and a JSON family `markedj`,
/// each with a fixed alias, whose fields say when they have no reading
/// with `invalid_when` (IR 2.6).
fn marked_artifacts() -> Artifacts {
    let mut bundle = bundle();
    for name in ["mk.v", "mk.volts", "mk.w", "mk.temp"] {
        bundle["catalog"]["params"][name] = json!({ "type": "f64" });
    }
    bundle["catalog"]["params"]["mk.pos"] = json!({ "type": "vec3", "frame": "BODY" });
    bundle["families"].as_array_mut().unwrap().extend([
        json!({ "name": "marked", "encoding": "binary", "byte_order": "big",
                "alias": { "kind": "fixed", "value": "m" } }),
        json!({ "name": "markedj", "encoding": "json",
                "alias": { "kind": "fixed", "value": "k" } }),
    ]);
    let uint = |name: &str, bits: u32| json!({ "kind": "field", "name": name, "type": "uint", "size_bits": bits });
    let eq = |field: &str, value: u64| json!({ "kind": "compare", "field": field, "op": "eq", "value": value });
    bundle["sets"].as_array_mut().unwrap().extend([
        json!({ "name": "marked_v1", "family": "marked",
            "types": { "cell": { "entries": [
                // A cell's reading, which its own flag marks bad.
                { "kind": "field", "name": "volts", "type": "uint", "size_bits": 8,
                  "canonical": "mk.volts", "invalid_when": eq("bad", 1) },
                uint("bad", 8)
            ] } },
            "packets": [{
                "name": "M",
                "entries": [
                    // Half-volts, with no reading while ok, after it, is 0.
                    { "kind": "field", "name": "v", "type": "uint", "size_bits": 16,
                      "conversion": { "kind": "linear", "scale": 0.5, "offset": 0.0 },
                      "canonical": "mk.v", "invalid_when": eq("ok", 0) },
                    uint("ok", 8),
                    { "kind": "array", "name": "cells", "count": { "kind": "fixed", "count": 2 },
                      "element": { "kind": "struct", "name": "cell" } },
                    // Two ways to say no reading: 0, or all ones.
                    { "kind": "field", "name": "w", "type": "uint", "size_bits": 8,
                      "canonical": "mk.w", "invalid": [0], "invalid_when": eq("w", 255) }
                ]
            }]
        }),
        json!({ "name": "markedj_v1", "family": "markedj", "packets": [{
            "name": "J",
            "composites": [
                { "canonical": "mk.pos", "frame": "BODY", "members": ["x", "y", "z"] }
            ],
            "entries": [
                { "kind": "field", "name": "temp", "type": "float", "pointer": "/temp",
                  "canonical": "mk.temp", "invalid_when": eq("valid", 0) },
                { "kind": "field", "name": "valid", "type": "bool", "pointer": "/valid" },
                // A position whose x has no reading while its fix is lost.
                { "kind": "field", "name": "x", "type": "float", "pointer": "/x",
                  "invalid_when": eq("fix", 0) },
                { "kind": "field", "name": "y", "type": "float", "pointer": "/y" },
                { "kind": "field", "name": "z", "type": "float", "pointer": "/z" },
                { "kind": "field", "name": "fix", "type": "uint", "pointer": "/fix" }
            ]
        }]}),
    ]);
    artifacts_of(&bundle)
}

fn marked_bindings() -> Bindings {
    Bindings::from_toml(
        r#"
mdl_version = "2.0"

[[binding]]
family = "marked"
native_id = "m"
asset = "M-1"
set = "marked_v1"
effective_from = "2026-01-01T00:00:00Z"

[[binding]]
family = "markedj"
native_id = "k"
asset = "K-1"
set = "markedj_v1"
effective_from = "2026-01-01T00:00:00Z"
"#,
    )
    .unwrap()
}

/// A field whose `invalid_when` holds has no reading: its sample and its
/// engineering value are its raw value, of quality `invalid`, as when it
/// holds a sentinel. The condition reads the record the field is in, a
/// later field of it or the field itself, and in an array of structs, each
/// element's own.
#[test]
fn a_field_whose_invalid_when_holds_has_no_reading() {
    let artifacts = marked_artifacts();
    let sets = family_sets(&artifacts, "marked");
    let bindings = marked_bindings();
    let payload = |v: u16, ok: u8, cells: [(u8, u8); 2], w: u8| {
        let mut out = v.to_be_bytes().to_vec();
        out.push(ok);
        for (volts, bad) in cells {
            out.extend([volts, bad]);
        }
        out.push(w);
        out
    };
    let samples = |payload: Vec<u8>| {
        let message = Message::new(Payload::Binary(&payload), now());
        let decoded = sets.decode(&message, &bindings).unwrap();
        decoded.samples.iter().map(sample_text).collect::<Vec<_>>()
    };
    assert_eq!(
        samples(payload(10, 1, [(3, 0), (4, 1)], 7)),
        triples(&[
            ("mk.v", "F64(5.0) at v", "good"),
            ("mk.volts", "F64(3.0) at cells[0].volts", "good"),
            ("mk.volts", "U64(4) at cells[1].volts", "invalid"),
            ("mk.w", "F64(7.0) at w", "good"),
        ])
    );
    assert_eq!(
        samples(payload(10, 0, [(3, 1), (4, 0)], 255)),
        triples(&[
            ("mk.v", "U64(10) at v", "invalid"),
            ("mk.volts", "U64(3) at cells[0].volts", "invalid"),
            ("mk.volts", "F64(4.0) at cells[1].volts", "good"),
            ("mk.w", "U64(255) at w", "invalid"),
        ])
    );
    // The sentinel still says it too.
    assert_eq!(
        samples(payload(10, 1, [(3, 0), (4, 0)], 0))[3],
        triples(&[("mk.w", "U64(0) at w", "invalid")])[0]
    );
    // Engineering values, mapped or not, by path.
    let payload = payload(10, 0, [(3, 0), (4, 1)], 7);
    let message = Message::new(Payload::Binary(&payload), now());
    let decoded = sets.decode(&message, &bindings).unwrap();
    let engineering = |path: &str| {
        decoded
            .engineering(path)
            .map(|value| (value.value, value.quality))
    };
    assert_eq!(
        engineering("v"),
        Some((SampleValue::U64(10), Quality::Invalid))
    );
    assert_eq!(
        engineering("cells[0].volts"),
        Some((SampleValue::U64(3), Quality::Good))
    );
    assert_eq!(
        engineering("cells[1].volts"),
        Some((SampleValue::U64(4), Quality::Invalid))
    );
    assert_eq!(
        engineering("ok"),
        Some((SampleValue::U64(0), Quality::Good))
    );
    let all: Vec<(String, Quality)> = decoded
        .engineering_values()
        .into_iter()
        .map(|(path, value)| (path, value.quality))
        .collect();
    assert_eq!(
        all,
        [
            ("v".to_string(), Quality::Invalid),
            ("ok".to_string(), Quality::Good),
            ("cells[0].volts".to_string(), Quality::Good),
            ("cells[0].bad".to_string(), Quality::Good),
            ("cells[1].volts".to_string(), Quality::Invalid),
            ("cells[1].bad".to_string(), Quality::Good),
            ("w".to_string(), Quality::Good),
        ]
    );
}

/// A JSON field's `invalid_when` reads its packet's members, and a
/// composite has no reading where a member's holds.
#[test]
fn a_json_fields_invalid_when_reads_its_packets_members() {
    let artifacts = marked_artifacts();
    let sets = family_sets(&artifacts, "markedj");
    let bindings = marked_bindings();
    let sample = |valid: bool, fix: u8| {
        let text = format!(
            r#"{{"temp": 21.5, "valid": {valid}, "x": 1.0, "y": 2.0, "z": 3.0, "fix": {fix}}}"#
        );
        let message = Message::new(Payload::Json(text.as_bytes()), now());
        let decoded = sets.decode(&message, &bindings).unwrap();
        decoded
            .samples
            .iter()
            .map(|sample| (sample.param, sample.quality))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        sample(true, 1),
        [("mk.temp", Quality::Good), ("mk.pos", Quality::Good)]
    );
    assert_eq!(
        sample(false, 1),
        [("mk.temp", Quality::Invalid), ("mk.pos", Quality::Good)]
    );
    assert_eq!(
        sample(true, 0),
        [("mk.temp", Quality::Good), ("mk.pos", Quality::Invalid)]
    );
}
