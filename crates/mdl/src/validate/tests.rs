use serde_json::{Value, json};

use super::validate;
use crate::bits::{IntForm, Order};
use crate::diagnostics::Code;
use crate::ir::{BitOrder, Bundle, ByteOrder, Conversion, Entry, IrVersion, Set};

const FULL_BUNDLE: &str = include_str!("../../tests/fixtures/full_bundle.json");

fn fixture() -> Value {
    serde_json::from_str(FULL_BUNDLE).unwrap()
}

fn bundle(value: Value) -> Bundle {
    crate::read::typed(&value).unwrap()
}

/// The diagnostics for the fixture after `edit`, as (code, path) pairs.
fn problems(edit: impl FnOnce(&mut Value)) -> Vec<(Code, String)> {
    let mut value = fixture();
    edit(&mut value);
    match validate(bundle(value)) {
        Ok(_) => Vec::new(),
        Err(diagnostics) => diagnostics
            .iter()
            .map(|d| (d.code, d.path.clone()))
            .collect(),
    }
}

/// Asserts the edit produces exactly one diagnostic, with this code and path.
fn assert_one(code: Code, path: &str, edit: impl FnOnce(&mut Value)) {
    assert_eq!(problems(edit), vec![(code, path.to_string())]);
}

fn set_x(v: &mut Value) -> &mut Value {
    &mut v["sets"][0]
}

fn hk(v: &mut Value) -> &mut Value {
    &mut v["sets"][0]["packets"][0]
}

/// Where a family pushed onto the fixture's lands.
fn pushed_family() -> String {
    format!(
        "/families/{}",
        fixture()["families"].as_array().unwrap().len()
    )
}

/// Where a set pushed onto the fixture's lands.
fn pushed_set() -> String {
    format!("/sets/{}", fixture()["sets"].as_array().unwrap().len())
}

#[test]
fn the_full_fixture_is_valid() {
    let validated = validate(bundle(fixture())).unwrap();
    assert_eq!(
        validated.bundle().sets.len(),
        fixture()["sets"].as_array().unwrap().len()
    );
}

#[test]
fn catalog_rules() {
    assert_one(Code::InvalidName, "/catalog/params/Eps.Mode", |v| {
        v["catalog"]["params"]["Eps.Mode"] = json!({ "type": "f64" });
    });
    assert_one(Code::InvalidName, "/catalog/params/eps", |v| {
        v["catalog"]["params"]["eps"] = json!({ "type": "f64" });
    });
    assert_one(Code::Empty, "/catalog/params/a.b/states", |v| {
        v["catalog"]["params"]["a.b"] = json!({ "type": "enum" });
    });
    assert_one(Code::ParamShape, "/catalog/params/a.b/states", |v| {
        v["catalog"]["params"]["a.b"] = json!({ "type": "f64", "states": ["X"] });
    });
    assert_one(Code::DuplicateName, "/catalog/params/a.b/states/1", |v| {
        v["catalog"]["params"]["a.b"] = json!({ "type": "enum", "states": ["X", "X"] });
    });
    assert_one(Code::ParamShape, "/catalog/params/a.b/frame", |v| {
        v["catalog"]["params"]["a.b"] = json!({ "type": "vec3", "unit": "m" });
    });
    assert_one(Code::ParamShape, "/catalog/params/a.b/frame", |v| {
        v["catalog"]["params"]["a.b"] = json!({ "type": "f64", "frame": "ECEF" });
    });
    assert_one(Code::ParamShape, "/catalog/params/a.b/frame", |v| {
        v["catalog"]["params"]["a.b"] = json!({ "type": "vec3", "frame": "GEODETIC" });
    });
    assert_one(Code::ParamShape, "/catalog/params/a.b/limits", |v| {
        v["catalog"]["params"]["a.b"] =
            json!({ "type": "enum", "states": ["X"], "limits": { "red_high": 1.0 } });
    });
    assert_one(
        Code::LimitsOrder,
        "/catalog/params/eps.bus_voltage/limits",
        |v| {
            v["catalog"]["params"]["eps.bus_voltage"]["limits"]["yellow_low"] = json!(9.0);
        },
    );
    assert_one(Code::Empty, "/catalog/params/a.b/deprecated", |v| {
        v["catalog"]["params"]["a.b"] = json!({ "type": "f64", "deprecated": "" });
    });
}

#[test]
fn family_rules() {
    assert_one(Code::InvalidName, "/families/0/name", |v| {
        v["families"][0]["name"] = json!("Vendor-X");
        set_x(v)["family"] = json!("Vendor-X");
    });
    assert_one(Code::DuplicateName, &pushed_family(), |v| {
        let copy = v["families"][1].clone();
        v["families"].as_array_mut().unwrap().push(copy);
    });
    assert_one(Code::ByteOrder, "/families/0/byte_order", |v| {
        v["families"][0]
            .as_object_mut()
            .unwrap()
            .remove("byte_order");
    });
    assert_one(Code::ByteOrder, "/families/1/byte_order", |v| {
        v["families"][1]["byte_order"] = json!("big");
    });
    assert_one(Code::WrongEncoding, "/families/1/alias", |v| {
        v["families"][1]["alias"] = json!({ "kind": "bits", "offset_bits": 0, "size_bits": 8 });
    });
    assert_one(Code::BitSize, "/families/0/alias", |v| {
        v["families"][0]["alias"]["size_bits"] = json!(65);
    });
    assert_one(Code::InvalidPointer, "/families/1/alias", |v| {
        v["families"][1]["alias"]["pointer"] = json!("sat");
    });
    assert_one(Code::UnknownMetadata, "/families/0/version", |v| {
        v["families"][0]["version"]["name"] = json!("format");
    });
    assert_one(Code::InvalidName, "/families/0/metadata/2", |v| {
        v["families"][0]["metadata"] = json!(["apid", "fmt", "x-y"]);
    });
    assert_one(Code::DuplicateValue, "/families/0/metadata/2", |v| {
        v["families"][0]["metadata"] = json!(["apid", "fmt", "apid"]);
    });
    assert_one(Code::FixedVersion, "/families/0/version", |v| {
        v["families"][0]["version"] = json!({ "kind": "fixed", "value": "2" });
    });
}

#[test]
fn set_names_and_versions() {
    assert_one(Code::UnknownFamily, "/sets/0/family", |v| {
        set_x(v)["family"] = json!("vendor_q");
    });
    assert_one(Code::DuplicateName, &pushed_set(), |v| {
        let mut copy = v["sets"][1].clone();
        copy["family"] = json!("legacy");
        copy.as_object_mut().unwrap().remove("time");
        copy.as_object_mut().unwrap().remove("types");
        copy.as_object_mut().unwrap().remove("commands");
        copy["packets"].as_array_mut().unwrap().truncate(1);
        copy["packets"][0]
            .as_object_mut()
            .unwrap()
            .remove("identify");
        copy["packets"][0]["entries"] = json!([]);
        v["sets"].as_array_mut().unwrap().push(copy);
    });
    assert_one(Code::InvalidName, "/sets/0/name", |v| {
        set_x(v)["name"] = json!("X2");
    });
    assert_one(Code::SetVersion, "/sets/0/version", |v| {
        set_x(v).as_object_mut().unwrap().remove("version");
    });
    assert_one(Code::SetVersion, "/sets/1/version", |v| {
        v["sets"][1]["version"] = json!(1);
    });
    assert_one(
        Code::SetVersion,
        &format!("{}/version", pushed_set()),
        |v| {
            let mut copy = v["sets"][0].clone();
            copy["name"] = json!("vendor_x_v2_copy");
            v["sets"].as_array_mut().unwrap().push(copy);
        },
    );
    assert_one(Code::UnsafeInteger, "/sets/0/version", |v| {
        set_x(v)["version"] = json!(1_i64 << 53);
    });
}

#[test]
fn elapsed_and_gps_time_rules() {
    // sets/3 is vendor_j_v2 (elapsed), sets/4 legacy_v2 (gps).
    assert_one(Code::InvalidEpoch, "/sets/3/time/epoch", |v| {
        v["sets"][3]["time"]["epoch"] = json!("1970-01-01");
    });
    assert_one(Code::BitSize, "/sets/4/time/week_bits", |v| {
        v["sets"][4]["time"]["week_bits"] = json!(0);
    });
    assert_one(Code::ReferenceType, "/sets/3/packets/0/time_field", |v| {
        v["sets"][3]["packets"][0]["entries"][0]["type"] = json!("bool");
    });
    assert_one(Code::ReferenceType, "/sets/4/packets/0/time_field", |v| {
        v["sets"][4]["packets"][0]["entries"][0]["type"] = json!("int");
    });
    assert_one(Code::UnknownEntry, "/sets/4/packets/0/time_field", |v| {
        v["sets"][4]["time"]["week_field"] = json!("gps_week");
    });
    // An iso8601 time reads no time_field.
    assert_one(Code::TimeField, "/sets/1/packets/0/time_field", |v| {
        v["sets"][1]["packets"][0]["time_field"] = json!("v");
    });
    // Time-of-week may be a float, a count since the epoch an int.
    assert_eq!(
        problems(|v| {
            v["sets"][3]["packets"][0]["entries"][0]["type"] = json!("int");
            v["sets"][4]["packets"][0]["entries"][1]["type"] = json!("float");
        }),
        vec![]
    );
}

#[test]
fn time_rules() {
    assert_one(Code::WrongEncoding, "/sets/1/time", |v| {
        v["sets"][1]["time"] = json!({ "kind": "cuc", "offset_bits": 0, "coarse_bytes": 4,
            "fine_bytes": 0, "epoch": "2000-01-01T00:00:00Z", "scale": "utc" });
    });
    assert_one(Code::CucSize, "/sets/0/time", |v| {
        set_x(v)["time"]["coarse_bytes"] = json!(5);
    });
    assert_one(Code::InvalidEpoch, "/sets/0/time/epoch", |v| {
        set_x(v)["time"]["epoch"] = json!("2000-01-01");
    });
    assert_one(Code::WrongEncoding, "/sets/0/time", |v| {
        set_x(v)["time"] = json!({ "kind": "iso8601", "pointer": "/t" });
    });
    assert_one(Code::InvalidPointer, "/sets/1/time/pointer", |v| {
        v["sets"][1]["time"]["pointer"] = json!("t");
    });
    assert_one(Code::UnknownPacket, "/sets/2/time/correlate/packet", |v| {
        v["sets"][2]["time"]["correlate"]["packet"] = json!("CLOCKS");
    });
    assert_one(
        Code::UnknownEntry,
        "/sets/2/time/correlate/boot_field",
        |v| {
            v["sets"][2]["time"]["correlate"]["boot_field"] = json!("uptime");
        },
    );
    assert_one(Code::TimeField, "/sets/0/packets/0/time_field", |v| {
        hk(v)["time_field"] = json!("bus_counts");
    });
    assert_one(Code::UnknownEntry, "/sets/2/packets/0/time_field", |v| {
        v["sets"][2]["packets"][0]["time_field"] = json!("uptime");
    });
}

#[test]
fn identification_rules() {
    assert_one(
        Code::WrongEncoding,
        "/sets/0/packets/0/identify/~1apid",
        |v| {
            hk(v)["identify"] = json!({ "/apid": 100 });
        },
    );
    assert_one(
        Code::UnknownMetadata,
        "/sets/1/packets/0/identify/Ch",
        |v| {
            v["sets"][1]["packets"][0]["identify"] = json!({ "Ch": "PWR.BUS.V" });
        },
    );
    assert_one(
        Code::UnsafeInteger,
        "/sets/0/packets/0/identify/apid",
        |v| {
            hk(v)["identify"]["apid"] = json!(1_i64 << 60);
        },
    );
    assert_one(Code::WrongEncoding, "/sets/1/packets/0/length", |v| {
        v["sets"][1]["packets"][0]["length"] = json!({ "kind": "exact", "bytes": 4 });
    });
    // Same identify: ambiguous.
    assert_one(Code::AmbiguousIdentify, "/sets/0/packets/1/identify", |v| {
        let mut copy = hk(v).clone();
        copy["name"] = json!("HK2");
        set_x(v)["packets"].as_array_mut().unwrap().push(copy);
    });
    // No shared key, neither contains the other: a message carrying both
    // keys matches both.
    assert_one(Code::AmbiguousIdentify, "/sets/0/packets/1/identify", |v| {
        v["families"][0]["metadata"] = json!(["apid", "fmt", "subtype"]);
        let mut copy = hk(v).clone();
        copy["name"] = json!("HK2");
        copy["identify"] = json!({ "subtype": 3 });
        set_x(v)["packets"].as_array_mut().unwrap().push(copy);
    });
    // A key with different values: exclusive, so valid.
    assert_eq!(
        problems(|v| {
            v["families"][0]["metadata"] = json!(["apid", "fmt", "subtype"]);
            let mut copy = hk(v).clone();
            copy["name"] = json!("HK2");
            copy["identify"] = json!({ "apid": 101, "subtype": 3 });
            set_x(v)["packets"].as_array_mut().unwrap().push(copy);
        }),
        vec![]
    );
}

#[test]
fn reference_rules() {
    assert_one(
        Code::UnknownCanonical,
        "/sets/0/packets/0/entries/0/canonical",
        |v| {
            hk(v)["entries"][0]["canonical"] = json!("eps.bus_volts");
        },
    );
    assert_one(
        Code::UnknownCanonical,
        "/sets/0/packets/0/entries/5/canonical",
        |v| {
            hk(v)["entries"][5]["canonical"] = json!("eps.nope");
        },
    );
    assert_one(
        Code::UnknownCanonical,
        "/sets/0/packets/0/composites/0/canonical",
        |v| {
            hk(v)["composites"][0]["canonical"] = json!("nav.pos_eci");
        },
    );
    assert_one(
        Code::UnknownType,
        "/sets/0/packets/0/entries/6/struct",
        |v| {
            hk(v)["entries"][6]["struct"] = json!("vec3_f32");
        },
    );
    assert_one(
        Code::UnknownType,
        "/sets/1/packets/0/entries/1/element",
        |v| {
            v["sets"][1]["packets"][0]["entries"][1]["element"]["name"] = json!("battery");
        },
    );
    assert_one(Code::TypeCycle, "/sets/0/types/a", |v| {
        set_x(v)["types"]["a"] =
            json!({ "entries": [{ "kind": "struct", "name": "b", "struct": "b" }] });
        set_x(v)["types"]["b"] = json!({ "entries": [{ "kind": "array", "name": "as",
            "count": { "kind": "fixed", "count": 1 }, "element": { "kind": "struct", "name": "a" } }] });
    });
    assert_one(Code::TypeCycle, "/sets/0/types/self", |v| {
        set_x(v)["types"]["self"] =
            json!({ "entries": [{ "kind": "struct", "name": "me", "struct": "self" }] });
    });
}

#[test]
fn entry_rules() {
    assert_one(Code::DuplicateName, "/sets/0/packets/0/entries/2", |v| {
        hk(v)["entries"][2]["name"] = json!("bus_counts");
    });
    assert_one(Code::InvalidName, "/sets/0/packets/0/entries/2/name", |v| {
        hk(v)["entries"][2]["name"] = json!("mo.de");
    });
    // Renaming a field breaks the length that names it, and only that.
    assert_eq!(
        problems(|v| hk(v)["entries"][7]["name"] = json!("label_size")),
        vec![(
            Code::UnknownEntry,
            "/sets/0/packets/0/entries/8/length/field".to_string()
        )]
    );
    assert_one(Code::Empty, "/sets/0/types/vec3_i32/entries", |v| {
        set_x(v)["types"]["vec3_i32"]["entries"] = json!([]);
    });
    assert_one(
        Code::Empty,
        "/sets/0/packets/0/entries/5/element/conversion/coefficients",
        |v| {
            hk(v)["entries"][5]["element"]["conversion"]["coefficients"] = json!([]);
        },
    );
    assert_one(
        Code::DuplicateValue,
        "/sets/0/packets/0/entries/2/conversion/states/1",
        |v| {
            hk(v)["entries"][2]["conversion"]["states"][1]["raw"] = json!(0);
        },
    );
    assert_one(
        Code::UnsafeInteger,
        "/sets/0/packets/0/entries/0/invalid/0",
        |v| {
            hk(v)["entries"][0]["invalid"][0] = json!(-(1_i64 << 54));
        },
    );
    assert_one(
        Code::Empty,
        "/sets/0/packets/0/entries/8/when/conditions",
        |v| {
            hk(v)["entries"][8]["when"] = json!({ "kind": "any", "conditions": [] });
        },
    );
    assert_one(
        Code::Empty,
        "/sets/0/packets/0/entries/8/when/conditions/0/values",
        |v| {
            hk(v)["entries"][8]["when"]["conditions"][0]["values"] = json!([]);
        },
    );
    assert_one(
        Code::SampleInterval,
        "/sets/0/packets/0/entries/5/sample_interval_ms",
        |v| {
            hk(v)["entries"][5]["sample_interval_ms"] = json!(-1.0);
        },
    );
    assert_one(
        Code::SampleInterval,
        "/sets/0/packets/0/entries/5/sample_interval_ms",
        |v| {
            hk(v)["entries"][5]
                .as_object_mut()
                .unwrap()
                .remove("canonical");
        },
    );
    assert_one(Code::Empty, "/sets/0/packets/0/composites/0/members", |v| {
        hk(v)["composites"][0]["members"] = json!([]);
    });
}

#[test]
fn non_finite_numbers_built_in_code_are_caught() {
    let mut bundle = bundle(fixture());
    let Entry::Field(field) = &mut bundle.sets[0].packets[0].entries[0] else {
        panic!("expected a field");
    };
    field.conversion = Some(Conversion::linear(f64::NAN, 0.0));
    let diagnostics = validate(bundle).unwrap_err();
    let codes: Vec<Code> = diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(codes, vec![Code::NonFinite]);
}

#[test]
fn every_problem_is_reported_in_document_order_with_its_context() {
    let mut value = fixture();
    value["catalog"]["params"]["eps.mode"]["states"] = json!([]);
    value["families"][1]["byte_order"] = json!("little");
    hk(&mut value)["entries"][0]["canonical"] = json!("eps.bus_volts");
    let diagnostics = validate(bundle(value)).unwrap_err();
    let lines: Vec<String> = diagnostics.iter().map(ToString::to_string).collect();
    assert_eq!(
        lines,
        [
            "catalog, param eps.mode: an enum param lists its states [empty]",
            "family vendor_j: only binary families have a byte_order [byte_order]",
            "set vendor_x_v2, packet HK, field bus_counts: param eps.bus_volts isn't in the \
             catalog; did you mean eps.bus_voltage? [unknown_canonical]",
        ]
    );
}

/// A packet of 8-bit fields, each `(name, offset_bits)`.
fn binary_packet(name: &str, fields: &[(&str, u32)], identify: Value) -> Value {
    let entries: Vec<Value> = fields
        .iter()
        .map(|(field, offset)| {
            json!({ "kind": "field", "name": field, "type": "uint", "offset_bits": offset,
                    "size_bits": 8 })
        })
        .collect();
    json!({ "name": name, "identify": identify, "entries": entries })
}

/// The fixture with vendor_x_v2's packets replaced. The family declares
/// metadata `apid` and `fmt`.
fn with_packets(packets: Vec<Value>) -> impl FnOnce(&mut Value) {
    move |v| {
        set_x(v)["packets"] = Value::Array(packets);
        set_x(v).as_object_mut().unwrap().remove("time");
    }
}

#[test]
fn identify_keys_are_compared_by_what_they_read() {
    // Same name, different bits: both can match `01 02 ...`.
    assert_one(
        Code::AmbiguousIdentify,
        "/sets/0/packets/1/identify",
        with_packets(vec![
            binary_packet("A", &[("kind", 0)], json!({ "kind": 1 })),
            binary_packet("B", &[("pad", 0), ("kind", 8)], json!({ "kind": 2 })),
        ]),
    );
    // A field named like declared metadata is a clash, whatever other
    // packets do: which one identifies the packet would be unclear.
    assert_one(
        Code::DuplicateName,
        "/sets/0/packets/1/identify/apid",
        with_packets(vec![
            binary_packet("A", &[("x", 0)], json!({ "apid": 100 })),
            binary_packet("B", &[("x", 0), ("apid", 8)], json!({ "apid": 200 })),
        ]),
    );
    // Different names for the same bits, different values: exclusive.
    assert_eq!(
        problems(with_packets(vec![
            binary_packet("A", &[("type", 0)], json!({ "type": 1 })),
            binary_packet("B", &[("msg_type", 0)], json!({ "msg_type": 2 })),
        ])),
        vec![]
    );
    // The same bits in the other byte order are another key: `01 02` is
    // 0x0102 to A and 0x0201 to B, so both match it.
    assert_one(
        Code::AmbiguousIdentify,
        "/sets/0/packets/1/identify",
        with_packets(vec![
            json!({ "name": "A", "identify": { "w": 0x0102 }, "entries": [uint("w", 16)] }),
            json!({ "name": "B", "identify": { "w": 0x0201 },
                    "entries": [ordered(uint("w", 16), "little")] }),
        ]),
    );
    // An integer field's value has one spelling, and "1" equals 1.
    assert_eq!(
        problems(with_packets(vec![
            binary_packet("A", &[("kind", 0)], json!({ "kind": "1" })),
            binary_packet("B", &[("kind", 0)], json!({ "kind": 1 })),
        ])),
        vec![
            (
                Code::IntegerAsString,
                "/sets/0/packets/0/identify/kind".to_string()
            ),
            (
                Code::AmbiguousIdentify,
                "/sets/0/packets/1/identify".to_string()
            ),
        ]
    );
}

#[test]
fn the_more_specific_packet_wins() {
    // HK_EXT's keys strictly contain HK's and agree: HK_EXT wins.
    assert_eq!(
        problems(with_packets(vec![
            binary_packet("HK", &[("subtype", 0)], json!({ "apid": 100 })),
            binary_packet(
                "HK_EXT",
                &[("subtype", 0)],
                json!({ "apid": 100, "subtype": 3 })
            ),
        ])),
        vec![]
    );
    // An empty identify is the set's catch-all.
    assert_eq!(
        problems(with_packets(vec![
            binary_packet("ANY", &[("x", 0)], json!({})),
            binary_packet("HK", &[("x", 0)], json!({ "apid": 100 })),
        ])),
        vec![]
    );
    // Two specializations of one base that don't contain each other.
    assert_one(
        Code::AmbiguousIdentify,
        "/sets/0/packets/2/identify",
        with_packets(vec![
            binary_packet("HK", &[("subtype", 0), ("mode", 8)], json!({ "apid": 100 })),
            binary_packet(
                "HK_A",
                &[("subtype", 0), ("mode", 8)],
                json!({ "apid": 100, "subtype": 3 }),
            ),
            binary_packet(
                "HK_B",
                &[("subtype", 0), ("mode", 8)],
                json!({ "apid": 100, "mode": 1 }),
            ),
        ]),
    );
}

/// A set of identify values (IR 2.6, which the fixture states).
fn ne(value: Value) -> Value {
    json!({ "kind": "ne", "value": value })
}

fn among(values: Value) -> Value {
    json!({ "kind": "in", "values": values })
}

fn range(min: Option<i64>, max: Option<i64>) -> Value {
    let mut range = json!({ "kind": "range" });
    if let Some(min) = min {
        range["min"] = json!(min);
    }
    if let Some(max) = max {
        range["max"] = json!(max);
    }
    range
}

#[test]
fn identify_sets_hold_values_their_key_can_read() {
    let one = |identify: Value| with_packets(vec![binary_packet("A", &[("kind", 0)], identify)]);
    let at = |rest: &str| format!("/sets/0/packets/0/identify/kind{rest}");
    for set in [
        ne(json!(3)),
        among(json!([1, 2, 5])),
        range(Some(10), Some(20)),
        range(Some(10), None),
        range(None, Some(20)),
    ] {
        assert_eq!(
            problems(one(json!({ "kind": set.clone() }))),
            vec![],
            "{set}"
        );
    }
    // `in` lists two or more values, each once.
    assert_one(
        Code::IdentifyValue,
        &at("/values"),
        one(json!({ "kind": among(json!([1])) })),
    );
    assert_one(
        Code::IdentifyValue,
        &at("/values/1"),
        one(json!({ "kind": among(json!([1, 1])) })),
    );
    // Each value one the field holds, as a key's single value is.
    assert_one(
        Code::IdentifyValue,
        &at("/value"),
        one(json!({ "kind": ne(json!(256)) })),
    );
    assert_one(
        Code::IdentifyValue,
        &at("/values/1"),
        one(json!({ "kind": among(json!([1, 300])) })),
    );
    // A range gives a bound, integers the field holds, and more than one.
    assert_one(
        Code::IdentifyValue,
        &at(""),
        one(json!({ "kind": range(None, None) })),
    );
    assert_one(
        Code::IdentifyValue,
        &at("/max"),
        one(json!({ "kind": range(Some(1), Some(256)) })),
    );
    assert_one(
        Code::IdentifyValue,
        &at("/min"),
        one(json!({ "kind": { "kind": "range", "min": "x" } })),
    );
    assert_one(
        Code::IdentifyValue,
        &at(""),
        one(json!({ "kind": range(Some(5), Some(5)) })),
    );
    assert_one(
        Code::IdentifyValue,
        &at(""),
        one(json!({ "kind": range(Some(6), Some(5)) })),
    );
    // Every value the field holds tells no packets apart.
    for set in [range(Some(0), None), range(Some(0), Some(255))] {
        assert_one(Code::IdentifyValue, &at(""), one(json!({ "kind": set })));
    }
    let flag = |set: Value| {
        with_packets(vec![json!({ "name": "A", "identify": { "flag": set },
                                  "entries": [uint("flag", 1)] })])
    };
    assert_one(
        Code::IdentifyValue,
        "/sets/0/packets/0/identify/flag",
        flag(among(json!([0, 1]))),
    );
    // Not 0 is 1 in one bit: a set of one value, which is fine.
    assert_eq!(problems(flag(ne(json!(0)))), vec![]);
    // Metadata compares by value, so "2" is 2, listed twice; text it can
    // read, but a range holds integers.
    let meta = |set: Value| {
        with_packets(vec![binary_packet(
            "A",
            &[("x", 0)],
            json!({ "apid": set }),
        )])
    };
    assert_eq!(
        problems(meta(among(json!([2, "2"])))),
        vec![
            (
                Code::IdentifyValue,
                "/sets/0/packets/0/identify/apid/values/1".to_string()
            ),
            (
                Code::IntegerAsString,
                "/sets/0/packets/0/identify/apid/values/1".to_string()
            ),
        ]
    );
    assert_eq!(problems(meta(ne(json!("HK")))), vec![]);
    assert_one(
        Code::IdentifyValue,
        "/sets/0/packets/0/identify/apid/max",
        meta(json!({ "kind": "range", "max": "HK" })),
    );
    // A pointer reads integers from -2^63 to 2^64 - 1: a range past them
    // matches nothing, one up to the last matches every integer but no
    // text, which is fine.
    let pointer = |set: Value| {
        move |v: &mut Value| {
            let mut packet = v["sets"][1]["packets"][0].clone();
            packet["identify"] = json!({ "/n": set });
            v["sets"][1]["packets"] = json!([packet]);
        }
    };
    assert_one(
        Code::IdentifyValue,
        "/sets/1/packets/0/identify/~1n",
        pointer(json!({ "kind": "range", "min": "18446744073709551616" })),
    );
    assert_eq!(
        problems(pointer(
            json!({ "kind": "range", "max": "18446744073709551615" })
        )),
        vec![]
    );
}

/// An integer typed as one (IR 2.7, which the fixture states).
fn typed(text: &str) -> Value {
    json!({ "integer": text })
}

/// The fixture with vendor_j_v1's packets replaced by copies of its first,
/// each identified by what `/n` holds.
fn with_pointer_keys(keys: Vec<Value>) -> impl FnOnce(&mut Value) {
    move |v| {
        let first = v["sets"][1]["packets"][0].clone();
        let packets = keys.into_iter().enumerate().map(|(index, key)| {
            let mut packet = first.clone();
            packet["name"] = json!(format!("P{index}"));
            packet["identify"] = json!({ "/n": key });
            packet
        });
        v["sets"][1]["packets"] = packets.collect();
    }
}

/// A JSON Pointer reads a string as text, and the IR writes an integer
/// past ±(2^53 − 1) only as a string, so there such an integer is typed.
#[test]
fn a_typed_integer_names_a_wide_integer_at_a_pointer_key() {
    const WIDE: &str = "9007199254740993";
    let one = |key: Value| with_pointer_keys(vec![key]);
    let at = |rest: &str| format!("/sets/1/packets/0/identify/~1n{rest}");
    // The nearest integers that need typing, and the last a pointer reads.
    for text in [
        "9007199254740992",
        "-9007199254740992",
        "18446744073709551615",
        "-9223372036854775808",
    ] {
        assert_eq!(problems(one(typed(text))), vec![], "{text}");
    }
    assert_eq!(problems(one(ne(typed(WIDE)))), vec![]);
    // The integer and the text of its digits are two values.
    assert_eq!(
        problems(one(among(json!([typed(WIDE), WIDE, 7, "7"])))),
        vec![]
    );
    assert_one(
        Code::IdentifyValue,
        &at("/values/2"),
        one(among(json!([typed(WIDE), 7, typed(WIDE)]))),
    );
    assert_eq!(
        messages(one(among(json!([typed(WIDE), typed(WIDE)])))),
        vec![format!(
            "identify value {WIDE} is listed twice, as the key compares values"
        )]
    );
    // Within ±(2^53 − 1) the number is the only form.
    for text in ["9007199254740991", "-9007199254740991", "0", "7"] {
        assert_one(Code::IntegerAsString, &at("/integer"), one(typed(text)));
    }
    assert_one(
        Code::IntegerAsString,
        &at("/values/0/integer"),
        one(among(json!([typed("7"), 8]))),
    );
    // One spelling.
    for text in [
        "",
        "-",
        "+9007199254740993",
        "09007199254740993",
        "-0",
        "9007199254740993.0",
        "9.007199254740993e15",
        " 9007199254740993",
        "0x20000000000001",
        "nine",
    ] {
        assert_one(Code::IdentifyValue, &at("/integer"), one(typed(text)));
    }
    assert_one(
        Code::IdentifyValue,
        &at("/value/integer"),
        one(ne(typed("+9007199254740993"))),
    );
    assert_eq!(
        messages(one(typed("09007199254740993"))),
        vec![
            "a typed integer is an integer in its one decimal spelling (an optional -, no \
             leading zeros, not -0), which \"09007199254740993\" isn't"
        ]
    );
    // Past what a pointer reads as an integer, however many digits.
    for text in [
        "18446744073709551616",
        "-9223372036854775809",
        "100000000000000000000",
        "-100000000000000000000000000000000000000000",
    ] {
        assert_one(Code::IdentifyValue, &at("/integer"), one(typed(text)));
    }
    assert_eq!(
        messages(one(typed("18446744073709551616"))),
        vec![
            "18446744073709551616 is outside -2^63 to 2^64 - 1, the integers a JSON Pointer \
             reads, so it can never match"
        ]
    );
}

/// A field or metadata key compares by value, so the decimal string is
/// already the integer there, and the typed form would be a second
/// spelling of it.
#[test]
fn a_typed_integer_is_refused_where_a_key_compares_by_value() {
    const WIDE: &str = "9007199254740993";
    let field = |identify: Value| {
        with_packets(vec![
            json!({ "name": "A", "identify": { "wide": identify }, "entries": [
            { "kind": "field", "name": "wide", "type": "uint", "offset_bits": 0, "size_bits": 64 },
        ] }),
        ])
    };
    assert_eq!(problems(field(json!(WIDE))), vec![]);
    assert_one(
        Code::IdentifyValue,
        "/sets/0/packets/0/identify/wide/integer",
        field(typed(WIDE)),
    );
    assert_one(
        Code::IdentifyValue,
        "/sets/0/packets/0/identify/wide/values/1/integer",
        field(among(json!([1, typed(WIDE)]))),
    );
    let meta = |identify: Value| {
        with_packets(vec![binary_packet(
            "A",
            &[("x", 0)],
            json!({ "apid": identify }),
        )])
    };
    assert_eq!(problems(meta(json!(WIDE))), vec![]);
    assert_one(
        Code::IdentifyValue,
        "/sets/0/packets/0/identify/apid/value/integer",
        meta(ne(typed(WIDE))),
    );
    assert_eq!(
        messages(meta(typed(WIDE))),
        vec![format!(
            "an integer is typed only for a JSON Pointer key, where a string is text; this key \
             compares by value, so write the integer as the string {WIDE:?}"
        )]
    );
    let bytes = |identify: Value| {
        with_packets(vec![bytes_packet(
            "A",
            8,
            json!({}),
            json!({ "sub": identify }),
        )])
    };
    assert_one(
        Code::IdentifyValue,
        "/sets/0/packets/0/identify/sub/integer",
        bytes(typed(WIDE)),
    );
    // A range's bounds are integers already, never typed.
    let mut value = fixture();
    with_pointer_keys(vec![json!({ "kind": "range", "min": typed(WIDE) })])(&mut value);
    assert!(crate::read::typed::<Bundle>(&value).is_err());
}

/// The fixture with vendor_j reading each message's version at `/ver`,
/// and its two sets (`/sets/1`, `/sets/3`) given these versions.
fn with_pointer_versions(first: Value, second: Value) -> impl FnOnce(&mut Value) {
    move |v| {
        assert_eq!(v["families"][1]["name"], "vendor_j");
        v["families"][1]["version"] = json!({ "kind": "path", "pointer": "/ver" });
        v["sets"][1]["version"] = first;
        v["sets"][3]["version"] = second;
    }
}

/// A `path` version locator compares exactly, so there a set's version
/// names an integer past ±(2^53 − 1) typed as one, as an identify key at
/// a pointer does, under the same rules for its text.
#[test]
fn a_typed_integer_names_a_wide_version_a_pointer_reads() {
    const WIDE: &str = "9007199254740993";
    let versions = with_pointer_versions;
    for (first, second) in [
        // The integer, and the text of its digits: two versions.
        (typed(WIDE), json!(WIDE)),
        (typed(WIDE), typed("9007199254740994")),
        (typed("18446744073709551615"), typed("-9223372036854775808")),
        (typed("9007199254740992"), json!(9_007_199_254_740_991_i64)),
        (typed("-9007199254740992"), json!("v2")),
    ] {
        assert_eq!(
            problems(versions(first.clone(), second.clone())),
            vec![],
            "{first} {second}"
        );
    }
    // One integer twice, at the second set.
    assert_one(
        Code::SetVersion,
        "/sets/3/version",
        versions(typed(WIDE), typed(WIDE)),
    );
    assert_eq!(
        messages(versions(typed(WIDE), typed(WIDE))),
        vec![
            "sets vendor_j_v1 and vendor_j_v2 both have version 9007199254740993 in family \
             vendor_j"
        ]
    );
    // Within ±(2^53 − 1) the number is the only form.
    for text in ["7", "0", "9007199254740991", "-9007199254740991"] {
        assert_one(
            Code::IntegerAsString,
            "/sets/1/version/integer",
            versions(typed(text), json!(1)),
        );
    }
    // Its text is an integer's one spelling, of one a pointer reads.
    for text in [
        "+9007199254740993",
        "09007199254740993",
        "9007199254740993.0",
        "9e15",
        "v2",
        "",
        "18446744073709551616",
        "-9223372036854775809",
        "100000000000000000000000000000000000000000",
    ] {
        assert_one(
            Code::SetVersion,
            "/sets/1/version/integer",
            versions(typed(text), json!(1)),
        );
    }
    assert_eq!(
        messages(versions(typed("18446744073709551616"), json!(1))),
        vec![
            "18446744073709551616 is outside -2^63 to 2^64 - 1, the integers a JSON Pointer \
             reads, so it can never match"
        ]
    );
    // An unsafe bare number is still refused as one.
    assert_one(
        Code::UnsafeInteger,
        "/sets/1/version",
        versions(json!(1_i64 << 53), json!(1)),
    );
}

/// Metadata and bits compare versions by value, so the decimal string is
/// already the integer there, and the typed form would be a second
/// spelling of it.
#[test]
fn a_typed_version_is_refused_where_versions_compare_by_value() {
    const WIDE: &str = "9007199254740993";
    // vendor_x reads its version from metadata.
    assert_eq!(problems(|v| set_x(v)["version"] = json!(WIDE)), vec![]);
    assert_one(Code::SetVersion, "/sets/0/version/integer", |v| {
        set_x(v)["version"] = typed(WIDE);
    });
    assert_eq!(
        messages(|v| set_x(v)["version"] = typed(WIDE)),
        vec![format!(
            "an integer is typed only where a `path` locator reads the version, and family \
             vendor_x's compares by value, so write the integer as the string {WIDE:?}"
        )]
    );
    // One mistake, one diagnostic: its text isn't read there.
    assert_one(Code::SetVersion, "/sets/0/version/integer", |v| {
        set_x(v)["version"] = typed("7");
    });
    let from_bits = |version: Value| {
        move |v: &mut Value| {
            v["families"][0]["version"] =
                json!({ "kind": "bits", "offset_bits": 0, "size_bits": 64 });
            set_x(v)["version"] = version;
        }
    };
    assert_eq!(problems(from_bits(json!(WIDE))), vec![]);
    assert_one(
        Code::SetVersion,
        "/sets/0/version/integer",
        from_bits(typed(WIDE)),
    );
    // A family with no version locator has no versions, typed or not.
    assert_one(Code::SetVersion, "/sets/1/version", |v| {
        v["sets"][1]["version"] = typed(WIDE);
    });
}

/// Typed integers are integers to the checks between packets: one inside
/// another packet's range is the more specific, and two alike clash.
#[test]
fn typed_integers_are_compared_as_integers_between_packets() {
    const WIDE: &str = "9007199254740993";
    let ambiguous = vec![(
        Code::AmbiguousIdentify,
        "/sets/1/packets/1/identify".to_string(),
    )];
    let wide_range =
        json!({ "kind": "range", "min": "9007199254740992", "max": "9007199254740994" });
    for (a, b) in [
        (typed(WIDE), json!(WIDE)),
        (typed(WIDE), typed("9007199254740994")),
        (typed(WIDE), wide_range.clone()),
        (wide_range.clone(), typed(WIDE)),
        (typed(WIDE), ne(typed("9007199254740994"))),
        (typed(WIDE), ne(typed(WIDE))),
        (typed(WIDE), ne(json!(WIDE))),
        (among(json!([typed(WIDE), "a"])), among(json!([WIDE, "b"]))),
    ] {
        assert_eq!(
            problems(with_pointer_keys(vec![a.clone(), b.clone()])),
            vec![],
            "{a} and {b}"
        );
    }
    for (a, b) in [
        (typed(WIDE), typed(WIDE)),
        (
            among(json!([typed(WIDE), 1])),
            among(json!([typed(WIDE), 2])),
        ),
        (
            json!({ "kind": "range", "min": "9007199254740992", "max": WIDE }),
            among(json!([typed(WIDE), typed("9007199254740994")])),
        ),
    ] {
        assert_eq!(
            problems(with_pointer_keys(vec![a.clone(), b.clone()])),
            ambiguous,
            "{a} and {b}"
        );
    }
}

#[test]
fn a_typed_integer_needs_ir_2_7() {
    let mut value = fixture();
    with_pointer_keys(vec![
        ne(typed("9007199254740993")),
        among(json!([1, typed("9007199254740993")])),
        typed("9007199254740994"),
    ])(&mut value);
    let set: Set = serde_json::from_value(value["sets"][1].clone()).unwrap();
    let needs: Vec<(String, IrVersion)> = set
        .needs()
        .into_iter()
        .filter(|need| need.feature == "integer past 2^53 at a pointer")
        .map(|need| (need.pointer, need.version))
        .collect();
    let at = |packet: usize, rest: &str| {
        (
            format!("/packets/{packet}/identify/~1n{rest}/integer"),
            IrVersion::new(2, 7),
        )
    };
    assert_eq!(needs, vec![at(0, "/value"), at(1, "/values/1"), at(2, "")]);
    value["mdl_version"] = json!("2.6");
    match crate::read::read_bundle(&serde_json::to_vec(&value).unwrap()) {
        Err(crate::read::ReadError::FeatureVersion { path, .. }) => {
            assert_eq!(path, "/sets/1/packets/0/identify/~1n/value/integer");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_set_nested_in_another_is_more_specific() {
    let packets = |a: Value, b: Value| {
        with_packets(vec![
            binary_packet("A", &[("kind", 0), ("sub", 8)], a),
            binary_packet("B", &[("kind", 0), ("sub", 8)], b),
        ])
    };
    let ambiguous = vec![(
        Code::AmbiguousIdentify,
        "/sets/0/packets/1/identify".to_string(),
    )];
    // A value inside a range, a range inside a range, and a value that the
    // other's `ne` holds: the inner one wins.
    for (a, b) in [
        (
            json!({ "kind": range(Some(100), Some(199)) }),
            json!({ "kind": 150 }),
        ),
        (
            json!({ "kind": range(Some(100), Some(199)) }),
            json!({ "kind": range(Some(120), Some(129)) }),
        ),
        (json!({ "kind": ne(json!(3)) }), json!({ "kind": 4 })),
        (
            json!({ "kind": among(json!([1, 2, 5])) }),
            json!({ "kind": among(json!([1, 5])) }),
        ),
    ] {
        assert_eq!(problems(packets(a.clone(), b.clone())), vec![], "{a} {b}");
    }
    // Sets apart never match one message.
    for (a, b) in [
        (json!({ "kind": ne(json!(3)) }), json!({ "kind": 3 })),
        (
            json!({ "kind": range(Some(0), Some(99)) }),
            json!({ "kind": range(Some(100), None) }),
        ),
        (
            json!({ "kind": among(json!([1, 2])) }),
            json!({ "kind": among(json!([3, 4])) }),
        ),
    ] {
        assert_eq!(problems(packets(a.clone(), b.clone())), vec![], "{a} {b}");
    }
    // Sets that overlap with neither inside the other match one message
    // ambiguously; so do two that are the same set spelled two ways.
    for (a, b) in [
        (
            json!({ "kind": range(Some(100), Some(199)) }),
            json!({ "kind": range(Some(150), Some(250)) }),
        ),
        (
            json!({ "kind": ne(json!(3)) }),
            json!({ "kind": ne(json!(4)) }),
        ),
        (
            json!({ "kind": range(Some(1), Some(2)) }),
            json!({ "kind": among(json!([1, 2])) }),
        ),
        // All but 255 is 0 to 254 in eight bits.
        (
            json!({ "kind": ne(json!(255)) }),
            json!({ "kind": range(None, Some(254)) }),
        ),
    ] {
        assert_eq!(
            problems(packets(a.clone(), b.clone())),
            ambiguous,
            "{a} {b}"
        );
    }
    // More keys win only with values inside the other's: B is more
    // specific than A where its kind is within A's, and isn't where its
    // kind range reaches past A's single value.
    assert_eq!(
        problems(packets(
            json!({ "kind": range(Some(1), Some(10)) }),
            json!({ "kind": 5, "sub": 2 })
        )),
        vec![]
    );
    assert_eq!(
        problems(packets(
            json!({ "kind": 5 }),
            json!({ "kind": range(Some(1), Some(10)), "sub": 2 })
        )),
        ambiguous
    );
}

#[test]
fn a_metadata_keys_integers_end_at_64_bits() {
    // Metadata reads text, or an integer from -2^63 to 2^64 - 1; digits
    // past those ends are text (decoding.md §3.2), so a range left open
    // toward an end stops at it.
    const LOW: &str = "-9223372036854775808";
    const HIGH: &str = "18446744073709551615";
    let packets = |a: Value, b: Value| {
        with_packets(vec![
            binary_packet("A", &[("x", 0)], json!({ "apid": a })),
            binary_packet("B", &[("x", 0)], json!({ "apid": b })),
        ])
    };
    // A range from the last integer, or up to the first, holds that one,
    // or those up to an end, inside a set listing them.
    for (a, b) in [
        (
            among(json!([100, HIGH])),
            json!({ "kind": "range", "min": HIGH }),
        ),
        (
            among(json!([LOW, 100])),
            json!({ "kind": "range", "max": LOW }),
        ),
        (
            among(json!([100, "18446744073709551614", HIGH])),
            json!({ "kind": "range", "min": "18446744073709551614" }),
        ),
    ] {
        assert_eq!(problems(packets(a.clone(), b.clone())), vec![], "{a} {b}");
    }
    // The same one integer, written as a value and as a range.
    assert_eq!(
        problems(packets(
            json!(HIGH),
            json!({ "kind": "range", "min": HIGH })
        )),
        vec![(
            Code::AmbiguousIdentify,
            "/sets/0/packets/1/identify".to_string()
        )]
    );
    let meta = |set: Value| {
        with_packets(vec![binary_packet(
            "A",
            &[("x", 0)],
            json!({ "apid": set }),
        )])
    };
    // Past the last integer a range holds nothing; up to it, every integer
    // but no text, which is fine.
    assert_one(
        Code::IdentifyValue,
        "/sets/0/packets/0/identify/apid",
        meta(json!({ "kind": "range", "min": "18446744073709551616" })),
    );
    assert_eq!(
        problems(meta(json!({ "kind": "range", "max": HIGH }))),
        vec![]
    );
    // Digits past the last integer are text, apart from it.
    assert_eq!(
        problems(meta(among(json!([HIGH, "18446744073709551616"])))),
        vec![]
    );
}

#[test]
fn an_identify_set_needs_ir_2_6() {
    let mut value = fixture();
    without_2_6_before_sets(&mut value);
    with_packets(vec![binary_packet(
        "A",
        &[("kind", 0)],
        json!({ "kind": ne(json!(3)) }),
    )])(&mut value);
    value["mdl_version"] = json!("2.5");
    match crate::read::read_bundle(&serde_json::to_vec(&value).unwrap()) {
        Err(crate::read::ReadError::FeatureVersion { path, .. }) => {
            assert_eq!(path, "/sets/0/packets/0/identify/kind/kind");
        }
        other => panic!("{other:?}"),
    }
}

/// A packet whose first entry is a bytes field `sub` of `length` bytes
/// (with `inside` merged into its length, a terminator say), then `x`.
fn bytes_packet(name: &str, length: u32, inside: Value, identify: Value) -> Value {
    let mut bytes = json!({ "kind": "fixed", "bytes": length });
    if let (Value::Object(bytes), Value::Object(inside)) = (&mut bytes, inside) {
        bytes.extend(inside);
    }
    json!({ "name": name, "identify": identify, "entries": [
        { "kind": "field", "name": "sub", "type": "bytes", "offset_bits": 0, "length": bytes },
        { "kind": "field", "name": "x", "type": "uint", "size_bits": 8 },
    ] })
}

#[test]
fn a_bytes_field_is_an_identify_key() {
    let four = |name: &str, identify: Value| bytes_packet(name, 4, json!({}), identify);
    // One value, values listed and all but one, nested: compared as bytes.
    assert_eq!(
        problems(with_packets(vec![
            four("A", json!({ "sub": "deadbeef" })),
            four(
                "B",
                json!({ "sub": among(json!(["00000001", "00000002"])) })
            ),
            four("C", json!({ "sub": ne(json!("deadbeef")) })),
            four("D", json!({ "sub": "00000001", "x": 7 })),
        ])),
        vec![]
    );
    // The same bytes listed by two packets, neither more specific.
    assert_one(
        Code::AmbiguousIdentify,
        "/sets/0/packets/1/identify",
        with_packets(vec![
            four(
                "A",
                json!({ "sub": among(json!(["00000001", "00000002"])) }),
            ),
            four(
                "B",
                json!({ "sub": among(json!(["00000002", "00000003"])) }),
            ),
        ]),
    );
    // Lowercase hex of the field's length, never a range.
    for value in [
        json!("DEADBEEF"),
        json!("dead"),
        json!("deadbeef00"),
        json!("deadbeeg"),
        json!(5),
        json!({ "kind": "range", "min": "00000001" }),
    ] {
        assert_one(
            Code::IdentifyValue,
            "/sets/0/packets/0/identify/sub",
            with_packets(vec![four("A", json!({ "sub": value.clone() }))]),
        );
    }
    assert_one(
        Code::IdentifyValue,
        "/sets/0/packets/0/identify/sub/values/1",
        with_packets(vec![four(
            "A",
            json!({ "sub": among(json!(["deadbeef", "deadbeef"])) }),
        )]),
    );
    // A buffer with a terminator or size tag, or no bytes at all, isn't a
    // key.
    for (length, inside) in [
        (4, json!({ "terminator": 0 })),
        (4, json!({ "leading_size_bits": 8 })),
        (0, json!({})),
    ] {
        let identify = json!({ "sub": "00".repeat(length as usize) });
        let problems = problems(with_packets(vec![bytes_packet(
            "A",
            length,
            inside.clone(),
            identify,
        )]));
        assert!(
            problems.contains(&(
                Code::IdentifyValue,
                "/sets/0/packets/0/identify/sub".to_string()
            )),
            "{inside} {length}: {problems:?}"
        );
    }
    // A one-byte field listing every byte matches every message.
    let every: Vec<String> = (0..=255_u8).map(|b| format!("{b:02x}")).collect();
    assert_one(
        Code::IdentifyValue,
        "/sets/0/packets/0/identify/sub",
        with_packets(vec![bytes_packet(
            "A",
            1,
            json!({}),
            json!({ "sub": among(json!(every)) }),
        )]),
    );
}

#[test]
fn a_bytes_key_or_constant_needs_ir_2_6() {
    let mut value = fixture();
    without_2_6_before_sets(&mut value);
    with_packets(vec![bytes_packet(
        "A",
        2,
        json!({}),
        json!({ "sub": "0a0b" }),
    )])(&mut value);
    value["mdl_version"] = json!("2.5");
    match crate::read::read_bundle(&serde_json::to_vec(&value).unwrap()) {
        Err(crate::read::ReadError::FeatureVersion { path, .. }) => {
            assert_eq!(path, "/sets/0/packets/0/identify/sub");
        }
        other => panic!("{other:?}"),
    }
    let mut value = fixture();
    without_2_6_before_sets(&mut value);
    set_x(&mut value)["commands"][0]["entries"][0] = json!({ "kind": "field", "name": "opcode", "type": "bytes",
                "length": { "kind": "fixed", "bytes": 2 }, "value": "0a0b" });
    value["mdl_version"] = json!("2.5");
    match crate::read::read_bundle(&serde_json::to_vec(&value).unwrap()) {
        Err(crate::read::ReadError::FeatureVersion { path, .. }) => {
            assert_eq!(path, "/sets/0/commands/0/entries/0/value");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_bytes_locator_reads_whole_bytes_as_an_alias() {
    let alias = |locator: Value| move |v: &mut Value| v["families"][0]["alias"] = locator;
    let bytes = |offset: u32, length: u32, form: &str| json!({ "kind": "bytes", "offset_bits": offset, "bytes": length, "form": form });
    assert_eq!(problems(alias(bytes(48, 2, "hex"))), vec![]);
    assert_eq!(problems(alias(bytes(8, 16, "uuid"))), vec![]);
    assert_one(
        Code::Alignment,
        "/families/0/alias",
        alias(bytes(44, 2, "hex")),
    );
    assert_one(
        Code::FieldSize,
        "/families/0/alias",
        alias(bytes(48, 0, "hex")),
    );
    assert_one(
        Code::FieldSize,
        "/families/0/alias",
        alias(bytes(48, 12, "uuid")),
    );
    assert_one(Code::WrongEncoding, "/families/1/alias", |v| {
        v["families"][1]["alias"] = bytes(0, 2, "hex");
    });
    // A version is read by bits, metadata or a path. The refusal is the
    // one error, whether or not the sets have versions.
    assert_one(Code::BytesVersion, "/families/0/version", |v| {
        v["families"][0]["version"] = bytes(0, 1, "hex");
    });
    assert_one(Code::BytesVersion, "/families/2/version", |v| {
        v["families"][2]["version"] = bytes(0, 1, "hex");
    });
    // A packet of exact length holds the bytes the alias reads.
    let exact = |length: u32| {
        move |v: &mut Value| {
            v["families"][0]["alias"] = bytes(16, 4, "hex");
            set_x(v)["packets"] = json!([binary_packet("A", &[("kind", 0)], json!({ "kind": 1 }))]);
            set_x(v)["packets"][0]["length"] = json!({ "kind": "exact", "bytes": length });
            set_x(v).as_object_mut().unwrap().remove("time");
        }
    };
    assert_eq!(problems(exact(6)), vec![]);
    assert_one(Code::OutOfBounds, "/sets/0/packets/0/length", exact(5));
}

#[test]
fn a_bytes_locator_needs_ir_2_6() {
    let mut value = fixture();
    without_2_6_before_sets(&mut value);
    value["families"][0]["alias"] =
        json!({ "kind": "bytes", "offset_bits": 48, "bytes": 2, "form": "hex" });
    value["mdl_version"] = json!("2.5");
    match crate::read::read_bundle(&serde_json::to_vec(&value).unwrap()) {
        Err(crate::read::ReadError::FeatureVersion { path, feature, .. }) => {
            assert_eq!(
                (path.as_str(), feature),
                ("/families/0/alias", "bytes locator")
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_bytes_constant_tells_command_packets_apart() {
    let opcode = |value: Value| {
        json!({ "kind": "field", "name": "opcode", "type": "bytes",
                "length": { "kind": "fixed", "bytes": 2 }, "value": value })
    };
    let commands = |a: Value, b: Value| {
        move |v: &mut Value| {
            set_x(v)["commands"][0]["entries"][0] = opcode(a);
            set_x(v)["commands"][1]["entries"][0] = opcode(b);
        }
    };
    assert_eq!(problems(commands(json!("0a0b"), json!("0a0c"))), vec![]);
    let same = problems(commands(json!("0a0b"), json!("0a0b")));
    assert_eq!(same.len(), 1, "{same:?}");
    for value in [json!("0A0B"), json!("0a"), json!(10)] {
        assert_one(
            Code::ReferenceType,
            "/sets/0/commands/0/entries/0/value",
            commands(value.clone(), json!("0a0c")),
        );
    }
}

#[test]
fn identify_keys_must_resolve() {
    // A misspelled field is neither a field nor declared metadata.
    assert_one(
        Code::UnknownMetadata,
        "/sets/0/packets/0/identify/Kind",
        with_packets(vec![binary_packet(
            "A",
            &[("kind", 0)],
            json!({ "Kind": 1 }),
        )]),
    );
    // A JSON key without its "/" is not declared metadata either.
    assert_one(
        Code::UnknownMetadata,
        "/sets/1/packets/0/identify/ch",
        |v| {
            v["sets"][1]["packets"][0]["identify"] = json!({ "ch": "PWR.BUS.V" });
        },
    );
}

#[test]
fn ambiguity_is_reported_once_per_packet() {
    let packets: Vec<Value> = (0..300)
        .map(|i| binary_packet(&format!("P{i}"), &[("x", 0)], json!({})))
        .collect();
    assert_eq!(problems(with_packets(packets)).len(), 299);

    let mut value = fixture();
    with_packets(
        (0..6)
            .map(|i| binary_packet(&format!("P{i}"), &[("x", 0)], json!({})))
            .collect(),
    )(&mut value);
    let diagnostics = validate(bundle(value)).unwrap_err();
    let last = diagnostics.iter().last().unwrap().to_string();
    assert!(last.contains("as P0, P1, P2 and 2 others"), "{last}");
    // One more than three is one other.
    let fifth = diagnostics.iter().nth(3).unwrap().to_string();
    assert!(fifth.contains("as P0, P1, P2 and 1 other,"), "{fifth}");
}

#[test]
fn set_versions_are_compared_by_value_and_fit_their_locator() {
    assert_eq!(
        problems(|v| {
            let mut copy = v["sets"][0].clone();
            copy["name"] = json!("vendor_x_v2_copy");
            copy["version"] = json!("2");
            v["sets"].as_array_mut().unwrap().push(copy);
        }),
        vec![
            (Code::IntegerAsString, format!("{}/version", pushed_set())),
            (Code::SetVersion, format!("{}/version", pushed_set())),
        ]
    );
    let bits = |v: &mut Value, version: Value| {
        v["families"][0]["version"] = json!({ "kind": "bits", "offset_bits": 0, "size_bits": 4 });
        set_x(v)["version"] = version;
    };
    assert_one(Code::SetVersion, "/sets/0/version", |v| bits(v, json!(16)));
    assert_one(Code::SetVersion, "/sets/0/version", |v| bits(v, json!(-1)));
    assert_eq!(problems(|v| bits(v, json!(15))), vec![]);
    assert_eq!(
        problems(|v| bits(v, json!("15"))),
        vec![(Code::IntegerAsString, "/sets/0/version".to_string())]
    );
}

#[test]
fn epochs_have_one_spelling() {
    for bad in [
        "2000-01-01 00:00:00Z",
        "2000-01-01T00:00:00z",
        "2000-01-01T23:59:60Z",
        "2000-01-01T00:00:00+00:00",
    ] {
        assert_one(Code::InvalidEpoch, "/sets/0/time/epoch", |v| {
            set_x(v)["time"]["epoch"] = json!(bad);
        });
    }
}

#[test]
fn time_fields_are_read_raw() {
    // An elapsed count, a GPS week and a correlation clock are counts of
    // their source's unit: they may restate it, so they can map to a param
    // in another unit, but take no other unit and no conversion.
    let unit = |set: usize, given: &str| {
        let given = given.to_string();
        move |v: &mut Value| v["sets"][set]["packets"][0]["entries"][0]["unit"] = json!(given)
    };
    assert_eq!(problems(unit(3, "ms")), vec![]);
    assert_one(
        Code::ReferenceType,
        "/sets/3/packets/0/entries/0/unit",
        unit(3, "s"),
    );
    assert_eq!(
        messages(unit(3, "s")),
        [
            "time_field t_ms is read raw, as a count of \"ms\", so its unit is \"ms\" or none, \
          not \"s\""
        ]
    );
    assert_eq!(problems(unit(4, "wk")), vec![]);
    assert_one(
        Code::ReferenceType,
        "/sets/4/packets/0/entries/0/conversion",
        |v| {
            v["sets"][4]["packets"][0]["entries"][0]["conversion"] =
                json!({ "kind": "linear", "scale": 2.0, "offset": 0.0 })
        },
    );
    assert_eq!(problems(unit(2, "us")), vec![]);
    assert_one(
        Code::ReferenceType,
        "/sets/2/packets/0/entries/0/unit",
        unit(2, "ms"),
    );
    // Uptime in milliseconds, its time_field and boot_field, maps to a
    // param in seconds.
    assert_eq!(
        problems(|v| {
            v["catalog"]["params"]["sys.uptime"] = json!({ "type": "f64", "unit": "s" });
            let boot = &mut v["sets"][2]["packets"][0]["entries"][1];
            boot["unit"] = json!("ms");
            boot["canonical"] = json!("sys.uptime");
        }),
        vec![]
    );
}

#[test]
fn correlation_needs_two_fields() {
    assert_one(Code::CorrelateFields, "/sets/2/time/correlate", |v| {
        v["sets"][2]["time"]["correlate"]["clock_field"] = json!("boot_ms");
    });
}

#[test]
fn one_spelling_per_meaning() {
    assert_one(Code::Empty, "/catalog/params/a.b/limits", |v| {
        v["catalog"]["params"]["a.b"] = json!({ "type": "f64", "limits": {} });
    });
    assert_one(
        Code::ExplicitDefault,
        "/sets/0/packets/0/entries/8/text",
        |v| {
            hk(v)["entries"][8]["text"] = json!("utf8");
        },
    );
    assert_eq!(
        problems(|v| {
            v["catalog"]["params"]["eps.3v3_current"] = json!({ "type": "f64", "unit": "A" });
        }),
        vec![]
    );
}

#[test]
fn nesting_is_limited_and_checked_without_recursion() {
    use super::MAX_NESTING;
    let chain = |v: &mut Value, length: usize| {
        let types = &mut set_x(v)["types"];
        for i in 0..length {
            let entry = if i + 1 < length {
                json!({ "kind": "struct", "name": "next", "struct": format!("t{}", i + 1) })
            } else {
                json!({ "kind": "field", "name": "x", "type": "uint", "size_bits": 8 })
            };
            types[format!("t{i}")] = json!({ "entries": [entry] });
        }
    };
    assert_eq!(problems(|v| chain(v, MAX_NESTING)), vec![]);
    assert_one(Code::NestingDepth, "/sets/0/types/t0", |v| {
        chain(v, MAX_NESTING + 1)
    });
    // Far past any recursion limit, on a test thread's small stack.
    assert_one(Code::NestingDepth, "/sets/0/types/t0", |v| chain(v, 20_000));

    let mut condition = json!({ "kind": "compare", "field": "flags", "op": "eq", "value": 1 });
    for _ in 0..MAX_NESTING {
        condition = json!({ "kind": "not", "condition": condition });
    }
    let found = problems(|v| hk(v)["entries"][8]["when"] = condition);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, Code::NestingDepth);
}

#[test]
fn diagnostics_come_in_document_order() {
    let found = problems(|v| {
        v["families"][0]["metadata"] = json!(["apid", "fmt", "subtype"]);
        let mut copy = hk(v).clone();
        copy["name"] = json!("HK2");
        let mut bad = hk(v).clone();
        bad["name"] = json!("3rd");
        bad["identify"] = json!({ "apid": 300 });
        let packets = set_x(v)["packets"].as_array_mut().unwrap();
        packets.push(copy);
        packets.push(bad);
    });
    assert_eq!(
        found,
        vec![
            (
                Code::AmbiguousIdentify,
                "/sets/0/packets/1/identify".to_string()
            ),
            (Code::InvalidName, "/sets/0/packets/2/name".to_string()),
        ]
    );
}

#[test]
fn huge_fixed_sizes_dont_overflow_offsets() {
    // Debug builds would panic on unchecked arithmetic here.
    let found = problems(with_packets(vec![json!({
        "name": "BIG",
        "identify": { "apid": 1 },
        "entries": [
            { "kind": "array", "name": "a", "count": { "kind": "fixed", "count": 4294967295_u32 },
              "element": { "kind": "scalar", "type": "bytes",
                           "length": { "kind": "fixed", "bytes": 4294967295_u32 } } },
            { "kind": "array", "name": "b", "count": { "kind": "fixed", "count": 4294967295_u32 },
              "element": { "kind": "scalar", "type": "uint", "size_bits": 4294967295_u32 } },
            { "kind": "field", "name": "after", "type": "uint", "size_bits": 8 }
        ]
    })]));
    // The 4294967295-bit integer is caught; nothing overflows on the way.
    assert_eq!(
        found,
        vec![(
            Code::FieldSize,
            "/sets/0/packets/0/entries/1/element/size_bits".to_string()
        )]
    );
}

#[test]
fn an_unknown_family_doesnt_cascade_into_ambiguity() {
    let found = problems(|v| {
        with_packets(
            (0..5)
                .map(|i| binary_packet(&format!("P{i}"), &[("x", 0)], json!({ "apid": i })))
                .collect(),
        )(v);
        set_x(v)["family"] = json!("vendor_xx");
    });
    assert_eq!(
        found,
        vec![(Code::UnknownFamily, "/sets/0/family".to_string())]
    );

    // An unresolved key next to a catch-all: only the real error.
    assert_eq!(
        problems(with_packets(vec![
            binary_packet("ANY", &[("x", 0)], json!({})),
            binary_packet("A", &[("x", 0)], json!({ "tpye": 1 })),
        ])),
        vec![(
            Code::UnknownMetadata,
            "/sets/0/packets/1/identify/tpye".to_string()
        )]
    );
}

#[test]
fn field_keys_take_values_the_field_can_hold() {
    let one = |value: Value| {
        problems(with_packets(vec![binary_packet(
            "A",
            &[("kind", 0)],
            json!({ "kind": value }),
        )]))
    };
    let path = "/sets/0/packets/0/identify/kind".to_string();
    assert_eq!(one(json!(255)), vec![]);
    for bad in [json!("SAFE"), json!(256), json!(-1)] {
        assert_eq!(
            one(bad.clone()),
            vec![(Code::IdentifyValue, path.clone())],
            "{bad}"
        );
    }
    let float_key = problems(with_packets(vec![json!({
        "name": "A", "identify": { "temp": 1 },
        "entries": [{ "kind": "field", "name": "temp", "type": "float", "size_bits": 32 }]
    })]));
    assert_eq!(
        float_key,
        vec![(
            Code::IdentifyValue,
            "/sets/0/packets/0/identify/temp".to_string()
        )]
    );
}

#[test]
fn a_field_may_not_shadow_declared_metadata() {
    assert_one(
        Code::DuplicateName,
        "/sets/0/packets/0/identify/apid",
        with_packets(vec![binary_packet(
            "A",
            &[("x", 0), ("apid", 16)],
            json!({ "apid": 100 }),
        )]),
    );
}

#[test]
fn values_compare_as_their_key_reads_them() {
    // Metadata reads integers: "100" is 100 (and must be spelled 100).
    assert_eq!(
        problems(with_packets(vec![
            binary_packet("A", &[("x", 0)], json!({ "apid": "100" })),
            binary_packet("B", &[("x", 0)], json!({ "apid": 100 })),
        ])),
        vec![
            (
                Code::IntegerAsString,
                "/sets/0/packets/0/identify/apid".to_string()
            ),
            (
                Code::AmbiguousIdentify,
                "/sets/0/packets/1/identify".to_string()
            ),
        ]
    );
    // A JSON Pointer reads JSON values: the string "2" and the number 2
    // differ, for identify keys and for path-located versions alike.
    let found = problems(|v| {
        v["families"][1]["version"] = json!({ "kind": "path", "pointer": "/fmt" });
        v["sets"][1]["version"] = json!(2);
        v["sets"][3]["version"] = json!(3);
        let mut v1 = v["sets"][1].clone();
        v1["name"] = json!("vendor_j_v2s");
        v1["version"] = json!("2");
        v["sets"].as_array_mut().unwrap().push(v1);
        let mut other = v["sets"][1]["packets"][0].clone();
        other["name"] = json!("BUS_S");
        other["identify"] = json!({ "/ch": "PWR.BUS.V", "/t": "2" });
        v["sets"][1]["packets"][0]["identify"] = json!({ "/ch": "PWR.BUS.V", "/t": 2 });
        v["sets"][1]["packets"].as_array_mut().unwrap().push(other);
    });
    assert_eq!(found, vec![]);
}

#[test]
fn metadata_is_listed_in_sorted_order() {
    assert_one(Code::NotSorted, "/families/0/metadata/1", |v| {
        v["families"][0]["metadata"] = json!(["fmt", "apid"]);
    });
}

#[test]
fn diagnostics_at_one_path_are_ordered_by_code() {
    let found = problems(|v| {
        v["families"][0]["version"] = json!({ "kind": "bits", "offset_bits": 0, "size_bits": 4 });
        set_x(v)["version"] = json!("16");
    });
    assert_eq!(
        found,
        vec![
            (Code::IntegerAsString, "/sets/0/version".to_string()),
            (Code::SetVersion, "/sets/0/version".to_string()),
        ]
    );
}

// ---- Part 2: layout and canonical mapping ----

/// vendor_x_v2 (binary, big-endian) with one packet of these entries.
fn layout(entries: Value) -> impl FnOnce(&mut Value) {
    with_packets(vec![
        json!({ "name": "P", "identify": { "apid": 1 }, "entries": entries }),
    ])
}

/// The same, with the packet's length set.
fn layout_with_length(entries: Value, length: Value) -> impl FnOnce(&mut Value) {
    with_packets(vec![
        json!({ "name": "P", "identify": { "apid": 1 }, "length": length, "entries": entries }),
    ])
}

fn uint(name: &str, bits: u32) -> Value {
    json!({ "kind": "field", "name": name, "type": "uint", "size_bits": bits })
}

fn at(mut entry: Value, offset: u32) -> Value {
    entry["offset_bits"] = json!(offset);
    entry
}

fn ordered(mut entry: Value, order: &str) -> Value {
    entry["byte_order"] = json!(order);
    entry
}

fn when(mut entry: Value, condition: Value) -> Value {
    entry["when"] = condition;
    entry
}

fn on(field: &str, op: &str, value: Value) -> Value {
    json!({ "kind": "compare", "field": field, "op": op, "value": value })
}

fn one(entries: Value) -> Vec<(Code, String)> {
    problems(layout(entries))
}

fn entry(index: usize, rest: &str) -> String {
    format!("/sets/0/packets/0/entries/{index}{rest}")
}

#[test]
fn positions_overlaps_and_bounds() {
    // Two unconditional fields reading the same bits.
    assert_eq!(
        one(json!([at(uint("a", 16), 0), at(uint("b", 8), 8)])),
        vec![(Code::Overlap, entry(1, ""))]
    );
    // A conditional alternative reading of the same bits is allowed.
    assert_eq!(
        one(json!([
            uint("flag", 8),
            at(uint("a", 16), 8),
            when(at(uint("b", 8), 8), on("flag", "eq", json!(1)))
        ])),
        vec![]
    );
    // An explicit offset after a variable-size entry can't be proven clear.
    assert_eq!(
        one(json!([
            uint("n", 8),
            { "kind": "field", "name": "s", "type": "string",
              "length": { "kind": "field", "field": "n" } },
            at(uint("late", 8), 8)
        ])),
        vec![(Code::Overlap, entry(2, ""))]
    );
    // An exact length bounds every entry. (8 bytes also holds the family's
    // alias at bits 48 to 63.)
    assert_eq!(
        problems(layout_with_length(
            json!([uint("a", 8), at(uint("b", 16), 56)]),
            json!({ "kind": "exact", "bytes": 8 })
        )),
        vec![(Code::OutOfBounds, entry(1, ""))]
    );
    // The family's alias (bits 48 to 63) must fit every exact-length packet.
    assert_eq!(
        problems(layout_with_length(
            json!([uint("a", 8)]),
            json!({ "kind": "exact", "bytes": 4 })
        )),
        vec![(Code::OutOfBounds, "/sets/0/packets/0/length".to_string())]
    );
}

/// An entry that never takes a bit still ends its struct where it sits, so
/// the struct's largest size reaches it, whatever is listed after it.
/// Releases to 0.5.0 took the size without it: what only the right one
/// shows, a build refuses, and a store they built is read as they read it
/// (`compatibility.md` §7).
#[test]
fn an_empty_entry_still_ends_its_struct() {
    let none = |offset: u32| {
        json!({ "kind": "array", "name": "none", "offset_bits": offset,
                "count": { "kind": "fixed", "count": 0 },
                "element": { "kind": "scalar", "type": "uint", "size_bits": 16 } })
    };
    let held = json!({ "kind": "struct", "name": "t", "struct": "t" });
    let text = json!({ "kind": "field", "name": "s", "type": "string",
                       "length": { "kind": "fixed", "bytes": 2 } });
    let edit = |types: Value, entries: Value, length: Option<u32>| {
        move |v: &mut Value| {
            set_x(v)["types"]["t"] = json!({ "entries": types });
            set_x(v)["types"]["outer"] = json!({ "entries": [
                { "kind": "struct", "name": "t", "struct": "t" }] });
            layout(entries)(v);
            if let Some(bytes) = length {
                hk(v)["length"] = json!({ "kind": "exact", "bytes": bytes });
            }
        }
    };
    // What a build reports, and what reading a store does, which can always
    // say where its entries are.
    let of = |types: Value, entries: Value, length: Option<u32>| {
        let built = problems(edit(types.clone(), entries.clone(), length));
        let stored = stored_problems(edit(types.clone(), entries.clone(), length));
        if stored.is_empty() {
            let mut value = fixture();
            edit(types, entries, length)(&mut value);
            let validated = super::validate_stored(bundle(value)).unwrap();
            let name = fixture()["sets"][0]["name"].as_str().unwrap().to_string();
            assert!(crate::layout::of_set(&validated, &name).is_ok());
        }
        (built, stored)
    };
    let error = |code: Code, at: String| (vec![(code, at.clone())], vec![(code, at)]);
    let refused = |code: Code, at: String| (vec![(code, at)], vec![]);
    let fine = (vec![], vec![]);

    // t is 64 bits, so x is bits 64 to 71, and y can't be there too, nor in
    // the bits of t no entry of it reads.
    let types = || json!([none(64), at(uint("v", 8), 0)]);
    let y = |offset: u32| at(uint("y", 8), offset);
    let with_x = |offset: u32| json!([held, uint("x", 8), y(offset)]);
    assert_eq!(of(types(), with_x(72), None), fine);
    for offset in [64, 8] {
        assert_eq!(
            of(types(), with_x(offset), None),
            refused(Code::Overlap, entry(2, ""))
        );
    }
    // Where v is was always t's.
    assert_eq!(
        of(types(), with_x(0), None),
        error(Code::Overlap, entry(2, ""))
    );
    // No message would hold t in fewer than 16 bytes.
    let types = || json!([none(128), at(uint("v", 8), 0)]);
    assert_eq!(of(types(), json!([held]), Some(16)), fine);
    assert_eq!(
        of(types(), json!([held]), Some(15)),
        refused(Code::OutOfBounds, entry(0, ""))
    );
    // With n 1, t ends at bit 67, where no text starts, after t or after a
    // struct that holds it, and where no element of a run to the packet's
    // end does.
    let sometimes = || {
        json!([
            uint("n", 8),
            when(none(67), on("n", "eq", json!(1))),
            at(uint("m", 8), 8)
        ])
    };
    let outer = json!({ "kind": "struct", "name": "o", "struct": "outer" });
    for holder in [&held, &outer] {
        assert_eq!(
            of(sometimes(), json!([holder, text]), None),
            refused(Code::Alignment, entry(1, ""))
        );
    }
    let rows = json!({ "kind": "array", "name": "rows", "offset_bits": 0,
                       "count": { "kind": "remaining" },
                       "element": { "kind": "struct", "name": "t" } });
    assert_eq!(
        of(sometimes(), json!([rows]), None),
        refused(Code::Alignment, entry(0, "/element"))
    );
    // A set they refused for anything else is none they built.
    assert_eq!(
        of(sometimes(), json!([y(16), rows]), None),
        error(Code::Alignment, entry(1, "/element"))
    );
    // Nor is one where they found two entries on the same bits: t, as they
    // sized it, was 24 bits at most and 32 at least, so x could end where it
    // first starts, and was still in y's way.
    let between = json!([uint("n", 8), none(32), at(uint("m", 16), 8)]);
    let x_then_y = json!([uint("a", 8), held, uint("x", 8), at(uint("y", 16), 32)]);
    assert_eq!(
        of(between, x_then_y, None),
        error(Code::Overlap, entry(3, ""))
    );
    let half = || json!([uint("n", 4)]);
    assert_eq!(
        of(half(), json!([held, text]), None),
        error(Code::Alignment, entry(1, ""))
    );
    assert_eq!(
        of(half(), json!([held, uint("x", 64)]), Some(8)),
        error(Code::OutOfBounds, entry(1, ""))
    );
    // The size they took was no one size, so text after t was refused,
    // though t always ends at bit 64.
    let narrow = json!([none(64), at(uint("v", 3), 0)]);
    assert_eq!(of(narrow, json!([held, text]), None), fine);
    // One that can end anywhere leaves its struct no largest size.
    let unbounded = json!([
        uint("v", 8),
        { "kind": "field", "name": "text", "type": "string",
          "length": { "kind": "terminator", "byte": 0 } }
    ]);
    assert_eq!(
        of(unbounded, json!([held, y(800)]), None),
        error(Code::Overlap, entry(1, ""))
    );
}

#[test]
fn an_empty_fixed_array_reads_no_bits() {
    // A fixed count of 0 reads nothing, though an element could take any
    // number of bits, so what's placed at an offset right after it is clear
    // of it.
    assert_eq!(
        one(json!([
            uint("a", 8),
            { "kind": "array", "name": "none", "count": { "kind": "fixed", "count": 0 },
              "element": { "kind": "scalar", "type": "string",
                           "length": { "kind": "terminator", "byte": 0 } } },
            at(uint("b", 8), 8)
        ])),
        vec![]
    );
}

#[test]
fn a_condition_needs_a_field_that_holds_something() {
    // A string of fixed length 0 is always empty: a condition on it always
    // gives one answer, and an element of it and entries conditional on it
    // could take no bits.
    let empty = json!({ "kind": "field", "name": "s", "type": "string",
                        "length": { "kind": "fixed", "bytes": 0 } });
    assert_eq!(
        one(json!([
            empty,
            when(uint("v", 8), on("s", "eq", json!("x")))
        ])),
        vec![(Code::ReferenceType, entry(1, "/when/field"))]
    );
    // One byte holds something.
    let letter = json!({ "kind": "field", "name": "s", "type": "string",
                         "length": { "kind": "fixed", "bytes": 1 } });
    assert_eq!(
        one(json!([
            letter,
            when(uint("v", 8), on("s", "eq", json!("x")))
        ])),
        vec![]
    );
}

#[test]
fn sizes_suit_types() {
    let field = |ty: &str, extra: Value| {
        let mut f = json!({ "kind": "field", "name": "f", "type": ty });
        for (k, v) in extra.as_object().unwrap() {
            f[k] = v.clone();
        }
        one(json!([f]))
    };
    for (ty, extra, key) in [
        ("uint", json!({ "size_bits": 0 }), "/size_bits"),
        ("int", json!({ "size_bits": 65 }), "/size_bits"),
        ("float", json!({ "size_bits": 16 }), "/size_bits"),
        ("bool", json!({ "size_bits": 2 }), "/size_bits"),
        ("uint", json!({}), "/size_bits"),
        ("string", json!({}), "/length"),
        (
            "string",
            json!({ "size_bits": 8, "length": { "kind": "fixed", "bytes": 1 } }),
            "/size_bits",
        ),
        (
            "uint",
            json!({ "size_bits": 8, "length": { "kind": "fixed", "bytes": 1 } }),
            "/length",
        ),
        ("uint", json!({ "size_bits": 8, "text": "ascii" }), "/text"),
    ] {
        assert_eq!(
            field(ty, extra.clone()),
            vec![(Code::FieldSize, entry(0, key))],
            "{ty} {extra}"
        );
    }
    assert_eq!(
        one(json!([{ "kind": "padding", "size_bits": 0 }])),
        vec![(Code::FieldSize, entry(0, "/size_bits"))]
    );
    assert_eq!(
        one(
            json!([{ "kind": "field", "name": "f", "type": "uint", "size_bits": 8, "pointer": "/f" }])
        ),
        vec![(Code::WrongEncoding, entry(0, "/pointer"))]
    );
}

#[test]
fn array_rules() {
    let element = |e: Value, count: Value| {
        one(json!([uint("n", 8), { "kind": "array", "name": "a", "count": count, "element": e }]))
    };
    assert_eq!(
        one(json!([{ "kind": "array", "name": "a",
                     "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } }])),
        vec![(Code::WrongEncoding, entry(0, "/count"))]
    );
    // An element that is always empty can't be counted, however many.
    for count in [
        json!({ "kind": "remaining" }),
        json!({ "kind": "fixed", "count": 2 }),
        json!({ "kind": "field", "field": "n" }),
    ] {
        assert_eq!(
            element(
                json!({ "kind": "scalar", "type": "bytes", "length": { "kind": "fixed", "bytes": 0 } }),
                count
            ),
            vec![(Code::FieldSize, entry(1, "/element"))]
        );
    }
    assert_eq!(
        element(
            json!({ "kind": "scalar", "type": "string", "length": { "kind": "field", "field": "n" } }),
            json!({ "kind": "fixed", "count": 2 })
        ),
        vec![(Code::ReferenceType, entry(1, "/element/length"))]
    );
    assert_eq!(
        element(
            json!({ "kind": "scalar", "type": "bytes", "length": { "kind": "remaining" } }),
            json!({ "kind": "fixed", "count": 2 })
        ),
        vec![(Code::ReadsToEnd, entry(1, "/element/length"))]
    );
    // Reading to the end of a packet, which ends on a byte, an array
    // starts on one and has elements of whole bytes, or the bits after its
    // last element would be read as another.
    let to_end = json!({ "kind": "remaining" });
    assert_eq!(
        element(
            json!({ "kind": "scalar", "type": "uint", "size_bits": 12 }),
            to_end.clone()
        ),
        vec![(Code::Alignment, entry(1, "/element"))]
    );
    assert_eq!(
        one(json!([uint("n", 3),
            { "kind": "array", "name": "a", "count": to_end.clone(),
              "element": { "kind": "scalar", "type": "uint", "size_bits": 16 } }])),
        vec![(Code::Alignment, entry(1, ""))]
    );
    assert_eq!(
        element(
            json!({ "kind": "scalar", "type": "uint", "size_bits": 24 }),
            to_end
        ),
        vec![]
    );
}

/// The diagnostics for legacy_v1's packet (a little-endian family) with
/// these entries.
fn legacy(entries: Value) -> Vec<(Code, String)> {
    legacy_with_types(json!({}), entries)
}

/// The same, with these struct types.
fn legacy_with_types(types: Value, entries: Value) -> Vec<(Code, String)> {
    problems(legacy_layout(types, entries))
}

/// Gives legacy_v1's packet these struct types and entries.
fn legacy_layout(types: Value, entries: Value) -> impl FnOnce(&mut Value) {
    move |v| {
        v["sets"][2]["types"] = types;
        v["sets"][2]["packets"][0]["entries"] = entries;
        let packet = v["sets"][2]["packets"][0].as_object_mut().unwrap();
        packet.remove("length");
        packet.remove("time_field");
        v["sets"][2].as_object_mut().unwrap().remove("time");
    }
}

#[test]
fn little_endian_alignment() {
    let path = |i: usize| format!("/sets/2/packets/0/entries/{i}");
    assert_eq!(
        legacy(json!([uint("a", 12)])),
        vec![(Code::Alignment, format!("{}/size_bits", path(0)))]
    );
    assert_eq!(
        legacy(json!([uint("pad", 4), uint("a", 16)])),
        vec![(Code::Alignment, path(1))]
    );
    assert_eq!(
        legacy(json!([uint("pad", 6), uint("a", 3)])),
        vec![(Code::Alignment, path(1))]
    );
    assert_eq!(legacy(json!([uint("pad", 5), uint("a", 3)])), vec![]);
    // Strings start on a byte in either byte order.
    assert_eq!(
        one(json!([uint("pad", 4),
                   { "kind": "field", "name": "s", "type": "string",
                     "length": { "kind": "fixed", "bytes": 2 } }])),
        vec![(Code::Alignment, entry(1, ""))]
    );
    // A CUC time code starts on a byte.
    assert_one(Code::Alignment, "/sets/0/time/offset_bits", |v| {
        set_x(v)["time"]["offset_bits"] = json!(4);
    });
}

#[test]
fn a_number_can_have_its_own_byte_order() {
    // vendor_x is big-endian: little-endian values and elements among
    // big-endian ones.
    let elements = json!({ "kind": "array", "name": "b", "count": { "kind": "fixed", "count": 2 },
        "element": { "kind": "scalar", "type": "uint", "size_bits": 16,
                     "byte_order": "little" } });
    assert_eq!(
        one(json!([
            uint("x", 11),
            uint("pad", 5),
            ordered(uint("a", 16), "little"),
            elements
        ])),
        vec![]
    );
    // A little-endian value follows the little-endian rules.
    assert_eq!(
        one(json!([ordered(uint("a", 12), "little")])),
        vec![(Code::Alignment, entry(0, "/size_bits"))]
    );
    assert_eq!(
        one(json!([uint("pad", 4), ordered(uint("a", 16), "little")])),
        vec![(Code::Alignment, entry(1, ""))]
    );
    // In a little-endian family, a big-endian value may straddle bytes, as
    // a CCSDS APID does.
    assert_eq!(
        legacy(json!([uint("pad", 5), ordered(uint("apid", 11), "big")])),
        vec![]
    );
    // The family's own order is the default, spelled out.
    assert_eq!(
        one(json!([ordered(uint("a", 16), "big")])),
        vec![(Code::ExplicitDefault, entry(0, "/byte_order"))]
    );
    assert_eq!(
        legacy(json!([ordered(uint("a", 16), "little")])),
        vec![(
            Code::ExplicitDefault,
            "/sets/2/packets/0/entries/0/byte_order".to_string()
        )]
    );
    // Only numbers have a byte order, and strings' and bytes' size tags
    // wider than a byte (a_buffer_holds_one_terminator_or_size_tag).
    let flag = json!({ "kind": "field", "name": "f", "type": "bool", "size_bits": 1 });
    let text = json!({ "kind": "field", "name": "s", "type": "string",
                       "length": { "kind": "fixed", "bytes": 2 } });
    assert_eq!(
        one(json!([
            ordered(flag, "little"),
            uint("pad", 7),
            ordered(text, "little")
        ])),
        vec![
            (Code::ByteOrder, entry(0, "/byte_order")),
            (Code::ByteOrder, entry(2, "/byte_order"))
        ]
    );
    // And only binary ones.
    assert_one(
        Code::WrongEncoding,
        "/sets/1/packets/0/entries/0/byte_order",
        |v| v["sets"][1]["packets"][0]["entries"][0]["byte_order"] = json!("little"),
    );
}

/// `signed` is for binary ints of two bits or more, in a form other than
/// the default two's complement (IR 2.1); an identify key read in another
/// form is another key, and its value has to fit the form.
#[test]
fn a_signed_form_is_for_binary_ints_of_two_bits_or_more() {
    let int = |name: &str, bits: u32, form: &str| json!({ "kind": "field", "name": name, "type": "int", "size_bits": bits, "signed": form });
    assert_eq!(
        one(json!([
            int("a", 12, "sign_magnitude"),
            int("b", 4, "ones_complement")
        ])),
        vec![]
    );
    // Two's complement is the default, spelled out.
    assert_eq!(
        one(json!([int("a", 8, "twos_complement")])),
        vec![(Code::ExplicitDefault, entry(0, "/signed"))]
    );
    // One bit holds only zero in either form.
    assert_eq!(
        one(json!([int("a", 1, "ones_complement"), uint("pad", 7)])),
        vec![(Code::FieldSize, entry(0, "/size_bits"))]
    );
    // Only ints have a form.
    let mut unsigned = uint("u", 8);
    unsigned["signed"] = json!("sign_magnitude");
    assert_eq!(
        one(json!([unsigned])),
        vec![(Code::FieldSize, entry(0, "/signed"))]
    );
    // A self-describing payload's numbers have no bits.
    assert_one(
        Code::WrongEncoding,
        "/sets/1/packets/0/entries/0/signed",
        |v| v["sets"][1]["packets"][0]["entries"][0]["signed"] = json!("sign_magnitude"),
    );
    // -128 is two's complement's in 8 bits, not sign-magnitude's.
    let keyed = |form: &str, value: i64| json!({ "name": "A", "identify": { "k": value }, "entries": [int("k", 8, form)] });
    assert_eq!(
        problems(with_packets(vec![keyed("sign_magnitude", -127)])),
        vec![]
    );
    assert_one(
        Code::IdentifyValue,
        "/sets/0/packets/0/identify/k",
        with_packets(vec![keyed("sign_magnitude", -128)]),
    );
    // 0x81 is -1 in sign-magnitude and -127 in two's complement: the same
    // bits read in two forms are two keys, so both packets match it.
    let twos = json!({ "name": "B", "identify": { "k": -127 },
                       "entries": [{ "kind": "field", "name": "k", "type": "int", "size_bits": 8 }] });
    assert_one(
        Code::AmbiguousIdentify,
        "/sets/0/packets/1/identify",
        with_packets(vec![keyed("sign_magnitude", -1), twos]),
    );
}

/// Gives legacy this byte order, its bits numbered from each byte's least
/// significant, and legacy_v1's packet these struct types and entries.
fn lsb_first(order: &str, types: Value, entries: Value) -> Vec<(Code, String)> {
    problems(|v| {
        v["families"][2]["byte_order"] = json!(order);
        v["families"][2]["bit_order"] = json!("lsb_first");
        legacy_layout(types, entries)(v);
    })
}

/// `bit_order` is a binary family's, and spelled only where it isn't the
/// default (IR 2.6).
#[test]
fn a_bit_order_is_a_binary_familys() {
    assert_eq!(lsb_first("little", json!({}), json!([uint("a", 8)])), []);
    assert_eq!(lsb_first("big", json!({}), json!([uint("a", 8)])), []);
    assert_one(Code::ExplicitDefault, "/families/2/bit_order", |v| {
        v["families"][2]["bit_order"] = json!("msb_first");
    });
    assert_one(Code::WrongEncoding, "/families/1/bit_order", |v| {
        v["families"][1]["bit_order"] = json!("lsb_first");
    });
}

/// With bits numbered from the least significant, the byte orders trade
/// places: a little-endian value may start and end anywhere, and a
/// big-endian one is whole bytes on byte boundaries or inside one byte.
#[test]
fn least_significant_first_swaps_which_byte_order_runs_on() {
    let path = |i: usize, rest: &str| format!("/sets/2/packets/0/entries/{i}{rest}");
    assert_eq!(
        lsb_first(
            "little",
            json!({}),
            json!([uint("a", 12), uint("b", 3), uint("c", 64)])
        ),
        []
    );
    // A big-endian header value among them follows the other rule.
    assert_eq!(
        lsb_first("little", json!({}), json!([ordered(uint("a", 12), "big")])),
        [(Code::Alignment, path(0, "/size_bits"))]
    );
    assert_eq!(
        lsb_first(
            "little",
            json!({}),
            json!([uint("pad", 4), ordered(uint("a", 16), "big")])
        ),
        [(Code::Alignment, path(1, ""))]
    );
    // A big-endian family's: whole bytes, then bits inside one byte.
    let flags = json!({ "kind": "array", "name": "f", "count": { "kind": "fixed", "count": 10 },
                        "element": { "kind": "scalar", "type": "bool", "size_bits": 1 } });
    assert_eq!(
        lsb_first(
            "big",
            json!({}),
            json!([uint("a", 32), flags, uint("b", 6)])
        ),
        []
    );
    assert_eq!(
        lsb_first("big", json!({}), json!([uint("pad", 6), uint("a", 3)])),
        [(Code::Alignment, path(1, ""))]
    );
    // There, a little-endian order is what lets a narrow value run on.
    assert_eq!(
        lsb_first(
            "big",
            json!({}),
            json!([uint("pad", 6), ordered(uint("a", 3), "little")])
        ),
        []
    );
    // A locator reads as a field of its family does.
    let alias = |order: &'static str, offset: u32, size: u32| {
        move |v: &mut Value| {
            v["families"][2]["byte_order"] = json!(order);
            v["families"][2]["bit_order"] = json!("lsb_first");
            v["families"][2]["alias"] =
                json!({ "kind": "bits", "offset_bits": offset, "size_bits": size });
        }
    };
    assert_eq!(problems(alias("little", 3, 12)), []);
    assert_one(Code::Alignment, "/families/2/alias", alias("big", 3, 12));
    assert_eq!(problems(alias("big", 8, 24)), []);
    assert_eq!(problems(alias("big", 3, 5)), []);
}

#[test]
fn least_significant_first_messages_name_the_rule() {
    let message = |entries: Value| {
        let mut value = fixture();
        value["families"][2]["byte_order"] = json!("big");
        value["families"][2]["bit_order"] = json!("lsb_first");
        legacy_layout(
            json!({ "t": { "entries": [uint("x", 3)] },
                    "u": { "entries": [uint("x", 3), { "kind": "align" }] } }),
            entries,
        )(&mut value);
        let diagnostics = validate(bundle(value)).unwrap_err();
        let messages: Vec<String> = diagnostics.iter().map(|d| d.message.clone()).collect();
        assert_eq!(messages.len(), 1, "{messages:?}");
        messages[0].clone()
    };
    assert_eq!(
        message(json!([uint("a", 12)])),
        "a big-endian value wider than a byte is whole bytes in an lsb_first family; 12 bits isn't"
    );
    assert_eq!(
        message(json!([uint("pad", 6), uint("a", 3)])),
        "a big-endian value narrower than a byte fits inside one byte in an lsb_first family; a \
         (3 bits) can start at bit 6 of a byte"
    );
    assert_eq!(
        message(json!([uint("n", 4), { "kind": "struct", "name": "s", "struct": "t" }])),
        "s holds a value narrower than a byte whose place within a byte matters (a big-endian one \
         in an lsb_first family, or one with its own byte_order), so it starts on a byte, but it \
         can start at bit 4 of a byte"
    );
    assert_eq!(
        message(json!([uint("n", 4), uint("a", 16)])),
        "a holds strings, bytes, whole-byte big-endian values, an align or structs of them, which \
         start on a byte, but it can start at bit 4 of a byte"
    );
    assert_eq!(
        message(
            json!([{ "kind": "array", "name": "a", "count": { "kind": "fixed", "count": 3 },
                         "element": { "kind": "scalar", "type": "uint", "size_bits": 3 } }])
        ),
        "a's big-endian 3-bit elements must each fit inside one byte in an lsb_first family, but \
         one can start at bit 6 of a byte"
    );
}

/// Every place and size of a value, in every order: validation takes
/// exactly the ones reading gives a value for, and names the one reason
/// where it doesn't.
#[test]
fn a_value_is_accepted_exactly_where_it_can_be_read() {
    let orders = [("big", ByteOrder::Big), ("little", ByteOrder::Little)];
    let numberings = [
        (None, BitOrder::MsbFirst),
        (Some("lsb_first"), BitOrder::LsbFirst),
    ];
    let payload = [0_u8; 16];
    let mut seen = std::collections::BTreeSet::new();
    for (family, family_order) in orders {
        for (numbering, bits) in numberings {
            for own in [None, Some(orders[0]), Some(orders[1])] {
                // Naming the family's own is refused, whatever else is.
                if own.is_some_and(|(_, own)| own == family_order) {
                    continue;
                }
                for start in 0..8_u32 {
                    for size in (1..=25).chain([32, 63, 64]) {
                        let order = Order {
                            bytes: family_order,
                            bits,
                        }
                        .with(own.map(|o| o.1));
                        let read = crate::bits::read_bits(&payload, start.into(), size, order);
                        let expected = if read.is_err() {
                            vec![Code::Alignment]
                        } else if own.is_some() && start + size <= 8 {
                            vec![Code::ByteOrder]
                        } else {
                            vec![]
                        };
                        let mut value = uint("a", size);
                        if let Some((own, _)) = own {
                            value = ordered(value, own);
                        }
                        let mut entries = vec![value];
                        if start > 0 {
                            entries.insert(0, json!({ "kind": "padding", "size_bits": start }));
                        }
                        let mut family = json!({ "name": "f", "encoding": "binary",
                            "byte_order": family, "alias": { "kind": "fixed", "value": "x" } });
                        if let Some(numbering) = numbering {
                            family["bit_order"] = json!(numbering);
                        }
                        let found: Vec<Code> = match validate(bundle(json!({
                            "mdl_version": "2.6", "catalog": {}, "families": [family],
                            "sets": [{ "name": "s", "family": "f",
                                       "packets": [{ "name": "P", "entries": entries }] }]
                        }))) {
                            Ok(_) => vec![],
                            Err(diagnostics) => diagnostics.iter().map(|d| d.code).collect(),
                        };
                        assert_eq!(
                            found, expected,
                            "{size} bits at {start}, {order:?}, own {own:?}"
                        );
                        seen.insert((order, expected));
                    }
                }
            }
        }
    }
    // The orders whose values run on are never out of place, and every
    // other outcome came up in every order.
    assert_eq!(seen.len(), 10, "{seen:?}");
}

fn align() -> Value {
    json!({ "kind": "align" })
}

/// An align skips to the next byte (IR 2.6), so what follows starts on one
/// however the bits before it vary.
#[test]
fn an_align_starts_what_follows_on_a_byte() {
    let flag = uint("flag", 1);
    let optional = |name: &str, bits: u32| when(uint(name, bits), on("flag", "eq", json!(1)));
    let text = json!({ "kind": "field", "name": "s", "type": "string",
                       "length": { "kind": "fixed", "bytes": 2 } });
    assert_eq!(
        one(json!([flag, optional("a", 3), optional("b", 5), text])),
        [(Code::Alignment, entry(3, ""))]
    );
    assert_eq!(
        one(json!([
            flag,
            optional("a", 3),
            optional("b", 5),
            align(),
            text
        ])),
        []
    );
    // It skips nothing on a byte, so it may follow anything, first or
    // after another.
    assert_eq!(
        one(json!([align(), uint("a", 8), align(), align(), text])),
        []
    );
    // It has no keys of its own.
    for key in ["size_bits", "offset_bits", "when", "name"] {
        let mut value = fixture();
        let mut keyed = align();
        keyed[key] = json!(8);
        layout(json!([uint("a", 4), keyed]))(&mut value);
        let error = crate::read::typed::<Bundle>(&value)
            .unwrap_err()
            .to_string();
        assert!(error.contains(key), "{error}");
    }
}

/// A struct's positions are checked from its own start, so one that holds
/// an align starts on a byte, where a byte of the struct is one of the
/// packet.
#[test]
fn a_struct_holding_an_align_starts_on_a_byte() {
    // A bool starts anywhere, so it's the align that the struct starts on a
    // byte for.
    let flag = || json!({ "kind": "field", "name": "a", "type": "bool", "size_bits": 1 });
    let types = || {
        json!({ "t": { "entries": [flag(), align()] },
                "outer": { "entries": [{ "kind": "struct", "name": "t", "struct": "t" }] } })
    };
    let of = |name: &str| json!({ "kind": "struct", "name": "s", "struct": name });
    let path = |i: usize| format!("/sets/2/packets/0/entries/{i}");
    for name in ["t", "outer"] {
        assert_eq!(
            legacy_with_types(types(), json!([of(name), uint("b", 8)])),
            []
        );
        assert_eq!(
            legacy_with_types(types(), json!([uint("n", 4), of(name)])),
            [(Code::Alignment, path(1))]
        );
        assert_eq!(
            legacy_with_types(types(), json!([uint("n", 4), align(), of(name)])),
            []
        );
    }
    // Elements that end with one are whole bytes, however many there are.
    let rows = |count: Value| {
        json!([uint("n", 8),
               { "kind": "array", "name": "rows", "count": count,
                 "element": { "kind": "struct", "name": "t" } }])
    };
    for count in [
        json!({ "kind": "fixed", "count": 3 }),
        json!({ "kind": "field", "field": "n" }),
        json!({ "kind": "remaining" }),
    ] {
        assert_eq!(legacy_with_types(types(), rows(count)), []);
    }
    // Elements that only start with one aren't, so the second can't be
    // where its align was checked.
    assert_eq!(
        legacy_with_types(
            json!({ "t": { "entries": [align(), flag()] } }),
            rows(json!({ "kind": "fixed", "count": 2 }))
        ),
        [(Code::Alignment, path(1))]
    );
    // An element that's nothing but an align could never be read.
    assert_eq!(
        legacy_with_types(
            json!({ "t": { "entries": [align()] } }),
            rows(json!({ "kind": "fixed", "count": 2 }))
        ),
        [(Code::FieldSize, format!("{}/element", path(1)))]
    );
}

#[test]
fn an_align_is_for_entries_whose_place_is_known_from_the_start() {
    // What follows an entry that reads to the end is counted back from the
    // packet's end, where padding says the same with a size.
    assert_eq!(
        one(json!([rest("rest"), uint("x", 3), align()])),
        [(Code::ReadsToEnd, entry(2, ""))]
    );
    assert_eq!(
        one(json!([rest("rest"), uint("x", 3), { "kind": "padding", "size_bits": 5 }])),
        []
    );
    let mut value = fixture();
    layout(json!([rest("rest"), uint("x", 3), align()]))(&mut value);
    let diagnostics = validate(bundle(value)).unwrap_err();
    assert_eq!(
        diagnostics.iter().next().unwrap().message,
        "an align comes after rest, which reads to the end of the packet but for the entries after \
         it, so they sit at its end, each with one size in every message: use padding of that size \
         in place of the align"
    );
    // Before one, it's as anywhere else.
    assert_eq!(one(json!([uint("x", 3), align(), rest("rest")])), []);
    // A self-describing payload has no bytes to skip to.
    assert_one(Code::WrongEncoding, "/sets/1/packets/0/entries/1", |v| {
        v["sets"][1]["packets"][0]["entries"]
            .as_array_mut()
            .unwrap()
            .insert(1, align());
    });
}

/// A struct's size never varies where its conditional entries lie within
/// what the others always reach, though it has no exact size, so what
/// follows it has one start within a byte (`decoding.md` §5.2).
#[test]
fn a_struct_of_one_size_ends_at_one_place_within_a_byte() {
    let text = || {
        json!({ "kind": "field", "name": "s", "type": "bytes",
                "length": { "kind": "fixed", "bytes": 1 } })
    };
    let after = |entries: Value| {
        legacy_with_types(
            json!({ "t": { "entries": entries } }),
            json!([{ "kind": "struct", "name": "t", "struct": "t" }, text()]),
        )
    };
    let flag = |offset: u32| {
        when(
            at(
                json!({ "kind": "field", "name": "x", "type": "bool", "size_bits": 1 }),
                offset,
            ),
            on("n", "eq", json!(1)),
        )
    };
    // Absent, x leaves the align at bit 14, as it does present.
    assert_eq!(after(json!([uint("n", 3), flag(14), align()])), []);
    // Absent, x leaves what the others reach at bit 8.
    assert_eq!(after(json!([uint("n", 8), flag(0)])), []);
    // A count from a field is 0 at its least, whatever its add, so a's is
    // 0 to 10 elements though a message holds at least 7 (§5.2).
    let counted = json!([
        uint("n", 2),
        { "kind": "array", "name": "a", "count": { "kind": "field", "field": "n", "add": 7 },
          "element": { "kind": "scalar", "type": "bool", "size_bits": 1 } },
        align(),
        flag(0)
    ]);
    assert_eq!(
        after(counted),
        [(Code::Alignment, "/sets/2/packets/0/entries/1".to_string())]
    );
    // At bit 8 it isn't within them: the struct ends at bit 8 or 9.
    assert_eq!(
        after(json!([uint("n", 8), flag(8)])),
        [(Code::Alignment, "/sets/2/packets/0/entries/1".to_string())]
    );
}

/// An align's bits are its own: another run can't read them.
#[test]
fn an_align_overlaps_as_padding_does() {
    assert_eq!(
        one(json!([uint("a", 3), align(), at(uint("b", 8), 0)])),
        [(Code::Overlap, entry(2, ""))]
    );
    assert_eq!(
        one(json!([uint("a", 3), align(), at(uint("b", 2), 4)])),
        [(Code::Overlap, entry(2, ""))]
    );
    assert_eq!(one(json!([uint("a", 3), align(), at(uint("b", 8), 8)])), []);
    // On a byte it takes no bits.
    assert_eq!(one(json!([uint("a", 8), align(), at(uint("b", 8), 8)])), []);
    // Nor does it where it can only start on one, though the array before
    // it, of no elements, says nothing of where within a byte it ends.
    let mut value = fixture();
    set_x(&mut value)["types"]["some"] = json!({ "entries": [
        uint("n", 8), when(uint("x", 3), on("n", "eq", json!(1)))] });
    layout(json!([
        uint("a", 8),
        { "kind": "array", "name": "none", "offset_bits": 0,
          "count": { "kind": "fixed", "count": 0 },
          "element": { "kind": "struct", "name": "some" } },
        align()
    ]))(&mut value);
    assert!(validate(bundle(value)).is_ok());
}

/// An exact length holds an align's bits, which end with the byte.
#[test]
fn an_align_fits_an_exact_length() {
    let exact = |bytes: u32| json!({ "kind": "exact", "bytes": bytes });
    let entries = || json!([uint("a", 59), align(), uint("b", 8)]);
    assert_eq!(problems(layout_with_length(entries(), exact(9))), []);
    assert_eq!(
        problems(layout_with_length(entries(), exact(8))),
        [(Code::OutOfBounds, entry(2, ""))]
    );
    assert_eq!(
        problems(layout_with_length(
            json!([uint("a", 59), align()]),
            exact(8)
        )),
        []
    );
}

/// Both are IR 2.6: a family for its bit order, a set for an align, at any
/// depth.
#[test]
fn a_bit_order_and_an_align_need_ir_2_6() {
    let refused = |edit: &dyn Fn(&mut Value)| {
        let mut value = fixture();
        without_2_6_before_sets(&mut value);
        edit(&mut value);
        value["mdl_version"] = json!("2.5");
        match crate::read::read_bundle(&serde_json::to_vec(&value).unwrap()) {
            Err(crate::read::ReadError::FeatureVersion { path, feature, .. }) => {
                (path.clone(), feature)
            }
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        refused(&|v| v["families"][2]["bit_order"] = json!("lsb_first")),
        ("/families/2/bit_order".to_string(), "bit_order")
    );
    assert_eq!(
        refused(&|v| set_x(v)["packets"][0]["entries"][0] = align()),
        ("/sets/0/packets/0/entries/0/kind".to_string(), "align")
    );
}

#[test]
fn a_byte_order_is_refused_where_it_changes_nothing() {
    let elements = |count: u32, bits: u32| {
        json!({ "kind": "array", "name": "a", "count": { "kind": "fixed", "count": count },
                "element": { "kind": "scalar", "type": "uint", "size_bits": bits,
                             "byte_order": "big" } })
    };
    let path = |i: usize, rest: &str| format!("/sets/2/packets/0/entries/{i}{rest}");
    // Inside one byte, both orders read the same.
    assert_eq!(
        one(json!([
            ordered(uint("a", 4), "little"),
            uint("pad", 4),
            ordered(uint("b", 8), "little")
        ])),
        vec![
            (Code::ByteOrder, entry(0, "/byte_order")),
            (Code::ByteOrder, entry(2, "/byte_order"))
        ]
    );
    assert_eq!(
        legacy(json!([elements(2, 4)])),
        vec![(Code::ByteOrder, path(0, "/element/byte_order"))]
    );
    // Across a byte boundary, big-endian is what makes a narrow value
    // legal in a little-endian family.
    assert_eq!(
        legacy(json!([uint("pad", 6), ordered(uint("a", 3), "big")])),
        vec![]
    );
    assert_eq!(legacy(json!([elements(3, 3)])), vec![]);
    // A struct holding such a value starts on a byte, so the positions
    // checked inside it are the positions it's read at.
    assert_eq!(
        legacy_with_types(
            json!({ "t": { "entries": [uint("pad", 6), ordered(uint("a", 3), "big")] } }),
            json!([uint("n", 4), { "kind": "struct", "name": "s", "struct": "t" }])
        ),
        vec![(Code::Alignment, path(1, ""))]
    );
}

#[test]
fn a_struct_holding_narrow_values_says_why_it_starts_on_a_byte() {
    let mut value = fixture();
    let nibbles = json!({ "kind": "array", "name": "a", "count": { "kind": "fixed", "count": 2 },
                          "element": { "kind": "scalar", "type": "uint", "size_bits": 4 } });
    legacy_layout(
        json!({ "t": { "entries": [nibbles] } }),
        json!([uint("n", 4), { "kind": "struct", "name": "s", "struct": "t" }]),
    )(&mut value);
    let diagnostics = validate(bundle(value)).unwrap_err();
    let messages: Vec<&str> = diagnostics.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(
        messages,
        [
            "s holds a value narrower than a byte whose place within a byte matters (a \
          little-endian one, or one with its own byte_order), so it starts on a byte, but it \
          can start at bit 4 of a byte"
        ]
    );
}

#[test]
fn a_struct_of_bools_starts_anywhere() {
    // legacy_v1 is little-endian, but a bool has no byte order
    // (decoding.md §2.1), so it isn't a little-endian value a struct has
    // to start on a byte for.
    let flag =
        |name: &str| json!({ "kind": "field", "name": name, "type": "bool", "size_bits": 1 });
    assert_eq!(
        legacy_with_types(
            json!({ "t": { "entries": [flag("a"), flag("b")] } }),
            json!([
                uint("n", 3),
                { "kind": "struct", "name": "s", "struct": "t" },
                { "kind": "array", "name": "r", "count": { "kind": "fixed", "count": 3 },
                  "element": { "kind": "struct", "name": "t" } }
            ])
        ),
        vec![]
    );
}

#[test]
fn a_terminated_buffer_has_room_for_its_values() {
    let padded = |bytes: u32| {
        json!({ "kind": "field", "name": "s", "type": "string",
                "length": { "kind": "fixed", "bytes": bytes, "terminator": 0 } })
    };
    assert_eq!(one(json!([padded(8), uint("after", 8)])), vec![]);
    assert_eq!(
        one(json!([padded(0)])),
        vec![(Code::FieldSize, entry(0, "/length/terminator"))]
    );
    // A command's constant fits the buffer and holds no terminator.
    let constant = |value: &str| {
        let mut field = padded(4);
        field["value"] = json!(value);
        field
    };
    let command = |field: Value| {
        move |v: &mut Value| {
            set_x(v)["commands"][0]["entries"]
                .as_array_mut()
                .unwrap()
                .push(field);
        }
    };
    assert_eq!(problems(command(constant("ok"))), vec![]);
    assert_eq!(
        problems(command(constant("toolong"))),
        vec![(
            Code::ValueRange,
            "/sets/0/commands/0/entries/5/value".to_string()
        )]
    );
    assert_eq!(
        problems(command(constant("a\u{0}b"))),
        vec![(
            Code::ValueRange,
            "/sets/0/commands/0/entries/5/value".to_string()
        )]
    );
}

#[test]
fn identify_keys_inside_one_byte_ignore_byte_order() {
    // A's byte_order is refused, and nothing else: both read byte 0 the
    // same, so their keys don't overlap.
    assert_eq!(
        problems(with_packets(vec![
            json!({ "name": "A", "identify": { "op": 1 },
                    "entries": [ordered(uint("op", 8), "little")] }),
            json!({ "name": "B", "identify": { "op": 2 }, "entries": [uint("op", 8)] }),
        ])),
        vec![(
            Code::ByteOrder,
            "/sets/0/packets/0/entries/0/byte_order".to_string()
        )]
    );
}

#[test]
fn a_bit_locator_follows_its_familys_byte_order() {
    let alias = |offset: u32, size: u32| {
        move |v: &mut Value| {
            v["families"][2]["alias"] =
                json!({ "kind": "bits", "offset_bits": offset, "size_bits": size });
        }
    };
    // legacy is little-endian: an APID-like 11 bits at bit 5 can't be read.
    assert_one(Code::Alignment, "/families/2/alias", alias(5, 11));
    assert_eq!(problems(alias(8, 16)), vec![]);
    assert_eq!(problems(alias(2, 3)), vec![]);
    // Big-endian families read bits anywhere.
    assert_eq!(
        problems(|v| {
            v["families"][0]["alias"] =
                json!({ "kind": "bits", "offset_bits": 5, "size_bits": 11 });
        }),
        vec![]
    );
}

#[test]
fn references_point_backwards_at_suitable_fields() {
    let counted = |count_field: &str, entries_before: Value| {
        let mut entries = entries_before.as_array().unwrap().clone();
        entries.push(json!({ "kind": "array", "name": "a",
            "count": { "kind": "field", "field": count_field },
            "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } }));
        entries.push(uint("later", 8));
        one(Value::Array(entries))
    };
    let count = |i: usize| entry(i, "/count/field");
    assert_eq!(
        counted("later", json!([])),
        vec![(Code::ForwardReference, count(0))]
    );
    assert_eq!(
        counted("nope", json!([])),
        vec![(Code::UnknownEntry, count(0))]
    );
    assert_eq!(
        counted(
            "n",
            json!([{ "kind": "field", "name": "n", "type": "int", "size_bits": 8 }])
        ),
        vec![(Code::ReferenceType, count(1))]
    );
    assert_eq!(
        counted(
            "n",
            json!([
                uint("flag", 8),
                when(uint("n", 8), on("flag", "eq", json!(1)))
            ])
        ),
        vec![(Code::ReferenceType, count(2))]
    );

    let guarded = |condition: Value, before: Value| {
        let mut entries = before.as_array().unwrap().clone();
        entries.push(when(uint("x", 8), condition));
        entries.push(uint("later", 8));
        one(Value::Array(entries))
    };
    let field_ref = |i: usize| entry(i, "/when/field");
    assert_eq!(
        guarded(on("later", "eq", json!(1)), json!([])),
        vec![(Code::ForwardReference, field_ref(0))]
    );
    let float = json!([{ "kind": "field", "name": "f", "type": "float", "size_bits": 32 }]);
    assert_eq!(
        guarded(on("f", "eq", json!(1)), float),
        vec![(Code::ReferenceType, entry(1, "/when/op"))]
    );
    let int = json!([{ "kind": "field", "name": "i", "type": "int", "size_bits": 8 }]);
    assert_eq!(
        guarded(on("i", "mask_any", json!(1)), int),
        vec![(Code::ReferenceType, entry(1, "/when/op"))]
    );
    let flag = json!([{ "kind": "field", "name": "b", "type": "bool", "size_bits": 1 }]);
    assert_eq!(
        guarded(on("b", "gt", json!(0)), flag),
        vec![(Code::ReferenceType, entry(1, "/when/op"))]
    );
    let text = json!([{ "kind": "field", "name": "s", "type": "string",
                        "length": { "kind": "fixed", "bytes": 2 } }]);
    assert_eq!(
        guarded(on("s", "eq", json!(1)), text),
        vec![(Code::ReferenceType, entry(1, "/when/value"))]
    );
    assert_eq!(
        guarded(
            on("c", "eq", json!(1)),
            json!([
                uint("flag", 8),
                when(uint("c", 8), on("flag", "eq", json!(1)))
            ])
        ),
        vec![(Code::ReferenceType, entry(2, "/when/field"))]
    );
}

#[test]
fn conversions_and_sentinels_suit_the_field() {
    let field = |f: Value| one(json!([f]));
    let text = json!({ "kind": "field", "name": "s", "type": "string",
        "length": { "kind": "fixed", "bytes": 2 } });
    let mut linear_text = text.clone();
    linear_text["conversion"] = json!({ "kind": "linear", "scale": 1.0, "offset": 0.0 });
    assert_eq!(
        field(linear_text),
        vec![(Code::ConversionType, entry(0, "/conversion"))]
    );
    assert_eq!(
        field(
            json!({ "kind": "field", "name": "f", "type": "float", "size_bits": 32,
            "conversion": { "kind": "states", "states": [{ "raw": 0, "name": "A" }] } })
        ),
        vec![(Code::ConversionType, entry(0, "/conversion"))]
    );
    assert_eq!(
        field(
            json!({ "kind": "field", "name": "m", "type": "uint", "size_bits": 2,
            "conversion": { "kind": "states", "states": [{ "raw": 4, "name": "A" }] } })
        ),
        vec![(Code::ValueRange, entry(0, "/conversion/states/0"))]
    );
    // A state's raw value is a scalar integer: a 64-bit field's states can
    // be any of its values, the wide ones as strings.
    let wide = |raws: Value| {
        let states: Vec<Value> = raws
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(index, raw)| json!({ "raw": raw, "name": format!("S{index}") }))
            .collect();
        field(
            json!({ "kind": "field", "name": "w", "type": "uint", "size_bits": 64,
                      "conversion": { "kind": "states", "states": states } }),
        )
    };
    assert_eq!(wide(json!([0, "18446744073709551615"])), vec![]);
    assert_eq!(
        wide(json!([0, "1"])),
        vec![(Code::IntegerAsString, entry(0, "/conversion/states/1/raw"))]
    );
    assert_eq!(
        wide(json!([0, "x"])),
        vec![(Code::ReferenceType, entry(0, "/conversion/states/1/raw"))]
    );
    assert_eq!(
        wide(json!([0, "18446744073709551616"])),
        vec![(Code::ValueRange, entry(0, "/conversion/states/1"))]
    );
    assert_eq!(
        wide(json!(["9007199254740993", "9007199254740993"])),
        vec![(Code::DuplicateValue, entry(0, "/conversion/states/1"))]
    );
    let mut sentinel = uint("v", 16);
    sentinel["invalid"] = json!([70000]);
    assert_eq!(
        field(sentinel),
        vec![(Code::ValueRange, entry(0, "/invalid/0"))]
    );
    // Floats take integer sentinels like -9999, compared by value.
    assert_eq!(
        field(
            json!({ "kind": "field", "name": "f", "type": "float", "size_bits": 32,
                      "invalid": [-9999] })
        ),
        vec![]
    );
    assert_eq!(
        field(
            json!({ "kind": "field", "name": "f", "type": "float", "size_bits": 32,
                      "invalid": ["NaN"] })
        ),
        vec![(Code::ValueRange, entry(0, "/invalid/0"))]
    );
    let mut text_sentinel = text.clone();
    text_sentinel["invalid"] = json!(["NA"]);
    assert_eq!(field(text_sentinel), vec![]);
    let mut bad_text_sentinel = text;
    bad_text_sentinel["invalid"] = json!([5]);
    assert_eq!(
        field(bad_text_sentinel),
        vec![(Code::ValueRange, entry(0, "/invalid/0"))]
    );
}

#[test]
fn self_describing_layout_rules() {
    fn bus(v: &mut Value) -> &mut Value {
        &mut v["sets"][1]["packets"][0]["entries"][0]
    }
    let path = |rest: &str| format!("/sets/1/packets/0/entries/0{rest}");
    assert_one(Code::WrongEncoding, &path("/offset_bits"), |v| {
        bus(v)["offset_bits"] = json!(0);
    });
    assert_one(Code::WrongEncoding, &path("/pointer"), |v| {
        bus(v).as_object_mut().unwrap().remove("pointer");
    });
    assert_one(Code::WrongEncoding, "/sets/1/packets/0/entries/2", |v| {
        v["sets"][1]["packets"][0]["entries"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "kind": "padding", "size_bits": 8 }));
    });
    assert_one(
        Code::WrongEncoding,
        "/sets/1/packets/0/entries/1/count",
        |v| {
            v["sets"][1]["packets"][0]["entries"][1]["count"] =
                json!({ "kind": "fixed", "count": 2 });
        },
    );
    // A JSON string is already text, so no text encoding applies to it,
    // as a field or as an array's element at any depth. Releases before
    // 0.5.0 accepted one on an element and ignored it, so a stored build
    // with one still validates, as a runtime opens it; one on a field has
    // always been refused.
    let string = json!({ "kind": "scalar", "type": "string", "text": "ascii" });
    for (added, key, opens) in [
        (
            json!({ "kind": "field", "name": "s", "type": "string", "pointer": "/s",
                    "text": "ascii" }),
            "/text",
            false,
        ),
        (
            json!({ "kind": "array", "name": "s", "pointer": "/s", "element": string }),
            "/element/text",
            true,
        ),
        (
            json!({ "kind": "array", "name": "s", "pointer": "/s",
                    "element": { "kind": "array", "element": string } }),
            "/element/element/text",
            true,
        ),
    ] {
        let at = format!("/sets/1/packets/0/entries/2{key}");
        let add = |v: &mut Value| {
            v["sets"][1]["packets"][0]["entries"]
                .as_array_mut()
                .unwrap()
                .push(added.clone());
        };
        assert_one(Code::WrongEncoding, &at, add);
        let mut value = fixture();
        add(&mut value);
        let stored = crate::validate::validate_stored(bundle(value));
        if opens {
            assert!(stored.is_ok(), "{key}");
        } else {
            let refused = stored.unwrap_err();
            let codes: Vec<(Code, &str)> =
                refused.iter().map(|d| (d.code, d.path.as_str())).collect();
            assert_eq!(codes, vec![(Code::WrongEncoding, at.as_str())]);
        }
    }
}

#[test]
fn canonical_mapping_matches_the_catalog() {
    let mapped = |f: Value| one(json!([f]));
    let canonical = entry(0, "/canonical");
    let text = json!({ "kind": "field", "name": "s", "type": "string",
        "length": { "kind": "fixed", "bytes": 2 }, "canonical": "eps.bus_voltage", "unit": "V" });
    assert_eq!(mapped(text), vec![(Code::CanonicalType, canonical.clone())]);
    assert_eq!(
        mapped(
            json!({ "kind": "field", "name": "m", "type": "uint", "size_bits": 2,
            "conversion": { "kind": "states", "states": [{ "raw": 0, "name": "SAFE" }] },
            "canonical": "eps.bus_voltage", "unit": "V" })
        ),
        vec![(Code::CanonicalType, canonical.clone())]
    );
    assert_eq!(
        mapped(
            json!({ "kind": "field", "name": "v", "type": "float", "size_bits": 32,
            "canonical": "nav.pos_ecef", "unit": "m" })
        ),
        vec![(Code::CanonicalType, canonical.clone())]
    );
    // Millivolts convert to the param's volts; amperes don't.
    assert_eq!(
        mapped(
            json!({ "kind": "field", "name": "v", "type": "uint", "size_bits": 16,
            "canonical": "eps.bus_voltage", "unit": "mV" })
        ),
        vec![]
    );
    assert_eq!(
        mapped(
            json!({ "kind": "field", "name": "v", "type": "uint", "size_bits": 16,
            "canonical": "eps.bus_voltage", "unit": "A" })
        ),
        vec![(Code::UnitMismatch, entry(0, "/unit"))]
    );
    assert_eq!(
        mapped(
            json!({ "kind": "field", "name": "v", "type": "uint", "size_bits": 16,
            "canonical": "eps.bus_voltage" })
        ),
        vec![(Code::UnitMismatch, entry(0, "/unit"))]
    );
    assert_eq!(
        mapped(
            json!({ "kind": "field", "name": "m", "type": "uint", "size_bits": 2,
            "conversion": { "kind": "states", "states": [{ "raw": 0, "name": "SCIENCE" }] },
            "canonical": "eps.mode" })
        ),
        vec![(Code::CanonicalType, entry(0, "/conversion/states/0"))]
    );
    // i64 from a 64-bit uint could overflow.
    let wide = layout(json!([{ "kind": "field", "name": "c", "type": "uint",
        "size_bits": 64, "canonical": "a.count" }]));
    assert_eq!(
        problems(move |v| {
            v["catalog"]["params"]["a.count"] = json!({ "type": "i64" });
            wide(v);
        }),
        vec![(Code::CanonicalType, canonical)]
    );
}

#[test]
fn composites_resolve_and_convert() {
    let composite = |c: Value| problems(|v| hk(v)["composites"][0] = c);
    let path = |rest: &str| format!("/sets/0/packets/0/composites/0{rest}");
    let base = |frame: &str, members: Value| json!({ "canonical": "nav.pos_ecef", "frame": frame, "members": members });
    assert_eq!(
        composite(base("ECI_J2000", json!(["pos.x", "pos.y"]))),
        vec![(Code::CompositeShape, path("/members"))]
    );
    assert_eq!(
        composite(json!({ "canonical": "eps.bus_voltage", "frame": "ECEF",
            "members": ["pos.x", "pos.y", "pos.z"] })),
        vec![(Code::CompositeShape, path("/canonical"))]
    );
    assert_eq!(
        composite(base("BODY", json!(["pos.x", "pos.y", "pos.z"]))),
        vec![(Code::FrameMismatch, path("/frame"))]
    );
    assert_eq!(
        composite(base("ECI_J2000", json!(["pos.x", "pos.y", "pos.w"]))),
        vec![(Code::UnknownEntry, path("/members/2"))]
    );
    assert_eq!(
        composite(base("ECI_J2000", json!(["pos.x", "pos.x", "pos.z"]))),
        vec![(Code::DuplicateValue, path("/members/1"))]
    );
    assert_eq!(
        composite(base("ECI_J2000", json!(["pos.x", "pos.y", "label"]))),
        vec![(Code::CanonicalType, path("/members/2"))]
    );
    // Geodetic: latitude and longitude in degrees, then altitude in meters.
    assert_eq!(
        composite(base("GEODETIC", json!(["pos.x", "pos.y", "pos.z"]))),
        vec![
            (Code::UnitMismatch, path("/members/0")),
            (Code::UnitMismatch, path("/members/1")),
        ]
    );
    let geodetic = problems(|v| {
        set_x(v)["types"]["lla"] = json!({ "entries": [
            { "kind": "field", "name": "lat", "type": "int", "size_bits": 32, "unit": "deg" },
            { "kind": "field", "name": "lon", "type": "int", "size_bits": 32, "unit": "deg" },
            { "kind": "field", "name": "alt", "type": "int", "size_bits": 32, "unit": "m" }
        ] });
        hk(v)["entries"][6]["struct"] = json!("lla");
        hk(v)["composites"][0] = json!({ "canonical": "nav.pos_ecef", "frame": "GEODETIC",
            "members": ["pos.lat", "pos.lon", "pos.alt"] });
    });
    assert_eq!(geodetic, vec![]);
    // Members index into fixed-size arrays only.
    let indexed = problems(|v| {
        hk(v)["entries"][5]["count"] = json!({ "kind": "fixed", "count": 3 });
        hk(v)["entries"][5]["element"]["unit"] = json!("m");
        hk(v)["entries"][5]["element"]
            .as_object_mut()
            .unwrap()
            .remove("conversion");
        hk(v)["entries"][5]
            .as_object_mut()
            .unwrap()
            .remove("canonical");
        hk(v)["entries"][5]
            .as_object_mut()
            .unwrap()
            .remove("sample_interval_ms");
        hk(v)["composites"][0] = json!({ "canonical": "nav.pos_ecef", "frame": "ECEF",
            "members": ["samples[0]", "samples[1]", "samples[2]"] });
    });
    assert_eq!(indexed, vec![]);
    assert_eq!(
        composite(base(
            "ECEF",
            json!(["samples[0]", "samples[1]", "samples[2]"])
        )),
        vec![
            (Code::UnknownEntry, path("/members/0")),
            (Code::UnknownEntry, path("/members/1")),
            (Code::UnknownEntry, path("/members/2")),
        ]
    );
}

/// A composite's `invalid` (IR 2.6) lists a value for each member, in the
/// members' order, each an integer the member can hold, as a numeric
/// field's own invalid values are.
#[test]
fn a_composites_invalid_values_suit_its_members() {
    let invalid = |values: Value| problems(|v| hk(v)["composites"][0]["invalid"] = values);
    let path = |rest: &str| format!("/sets/0/packets/0/composites/0/invalid{rest}");
    assert_eq!(invalid(json!([[0, 0, 0]])), vec![]);
    assert_eq!(invalid(json!([[0, 0, 0], [-1, 2147483647, 0]])), vec![]);
    // An empty list, or none, says nothing.
    assert_eq!(invalid(json!([])), vec![]);
    assert_eq!(invalid(json!(null)), vec![]);
    assert_eq!(
        invalid(json!([[0, 0, 0], [0, 0]])),
        vec![(Code::CompositeShape, path("/1"))]
    );
    assert_eq!(
        invalid(json!([[0, 0, 0, 0]])),
        vec![(Code::CompositeShape, path("/0"))]
    );
    // pos.x, pos.y and pos.z are 32-bit integers.
    assert_eq!(
        invalid(json!([[0, 2147483648_i64, 0]])),
        vec![(Code::ValueRange, path("/0/1"))]
    );
    assert_eq!(
        invalid(json!([[0, 0, "none"]])),
        vec![(Code::ValueRange, path("/0/2"))]
    );
    assert_eq!(
        invalid(json!([["7", 0, 0]])),
        vec![(Code::IntegerAsString, path("/0/0"))]
    );
    assert_eq!(
        invalid(json!([[0, 0, 9007199254740993_i64]])),
        vec![(Code::UnsafeInteger, path("/0/2"))]
    );
    // A float member takes any integer, as a float field's sentinels do.
    let float = problems(|v| {
        set_x(v)["types"]["vec3_i32"]["entries"][1]["type"] = json!("float");
        hk(v)["composites"][0]["invalid"] = json!([[0, 4294967296_i64, 0]]);
    });
    assert_eq!(float, vec![]);
}

// ---- Part 2, review round 1 ----

fn string_from(name: &str, length_field: &str) -> Value {
    json!({ "kind": "field", "name": name, "type": "string",
            "length": { "kind": "field", "field": length_field } })
}

#[test]
fn overlap_detection_doesnt_depend_on_listing_order() {
    // An explicit entry listed before a variable one it can collide with.
    assert_eq!(
        one(json!([
            at(uint("y", 8), 8),
            at(uint("len", 8), 0),
            string_from("s", "len")
        ])),
        vec![(Code::Overlap, entry(2, ""))]
    );
    // The variable entry is itself explicit.
    assert_eq!(
        one(json!([
            at(uint("y", 8), 16),
            at(uint("len", 8), 0),
            at(string_from("s", "len"), 8)
        ])),
        vec![(Code::Overlap, entry(2, ""))]
    );
    // A sequential entry shifted by an optional one.
    assert_eq!(
        one(json!([
            at(uint("y", 8), 24),
            at(uint("flag", 8), 0),
            when(uint("opt", 16), on("flag", "eq", json!(1))),
            uint("x", 8)
        ])),
        vec![(Code::Overlap, entry(3, ""))]
    );
    // Out of order but disjoint: fine.
    assert_eq!(
        one(json!([at(uint("b", 8), 8), at(uint("a", 8), 0)])),
        vec![]
    );
}

#[test]
fn conditional_overlap_is_only_for_alternatives() {
    let base = |second: Value| {
        one(json!([
            at(uint("flag", 8), 0),
            at(uint("y", 16), 16),
            second
        ]))
    };
    // Half over an unconditional entry: a mistake.
    assert_eq!(
        base(when(at(uint("x", 16), 8), on("flag", "eq", json!(1)))),
        vec![(Code::Overlap, entry(2, ""))]
    );
    // A detail reading inside an unconditional entry: allowed.
    assert_eq!(
        base(when(at(uint("hi", 8), 16), on("flag", "eq", json!(1)))),
        vec![]
    );
    // Two alternatives at one place: allowed.
    assert_eq!(
        one(json!([
            at(uint("flag", 8), 0),
            when(at(uint("a", 16), 8), on("flag", "eq", json!(1))),
            when(at(uint("b", 8), 16), on("flag", "eq", json!(2)))
        ])),
        vec![]
    );
}

#[test]
fn exact_length_bounds_every_possible_end() {
    assert_eq!(
        problems(layout_with_length(
            json!([
                uint("x0", 64),
                uint("flag", 8),
                when(uint("opt", 16), on("flag", "eq", json!(1))),
                uint("x", 16)
            ]),
            json!({ "kind": "exact", "bytes": 12 })
        )),
        vec![(Code::OutOfBounds, entry(3, ""))]
    );
    // The same layout fits an at_least length.
    assert_eq!(
        problems(layout_with_length(
            json!([
                uint("x0", 64),
                uint("flag", 8),
                when(uint("opt", 16), on("flag", "eq", json!(1))),
                uint("x", 16)
            ]),
            json!({ "kind": "at_least", "bytes": 12 })
        )),
        vec![]
    );
}

#[test]
fn alignment_holds_for_every_possible_start() {
    let path = |i: usize| format!("/sets/2/packets/0/entries/{i}");
    let three_bits = |count: u32| {
        json!({ "kind": "array", "name": "a", "count": { "kind": "fixed", "count": count },
                "element": { "kind": "scalar", "type": "uint", "size_bits": 3 } })
    };
    // A struct holding a little-endian u16, placed at bit 4.
    assert_eq!(
        legacy_with_types(
            json!({ "t": { "entries": [uint("a", 16)] } }),
            json!([uint("n", 4), { "kind": "struct", "name": "s", "struct": "t" }])
        ),
        vec![(Code::Alignment, path(1))]
    );
    // Three-bit little-endian elements: element 2 straddles a byte.
    assert_eq!(
        legacy(json!([three_bits(3)])),
        vec![(Code::Alignment, path(0))]
    );
    // Two of them fit in a byte, but a struct holding them, placed at bit
    // 4, would put the second across a byte boundary.
    assert_eq!(
        legacy_with_types(
            json!({ "t": { "entries": [three_bits(2)] } }),
            json!([uint("n", 4), { "kind": "struct", "name": "s", "struct": "t" }])
        ),
        vec![(Code::Alignment, path(1))]
    );
    // A u16 that starts at bit 4 or 7 depending on an optional entry.
    assert_eq!(
        legacy(json!([
            uint("flag", 4),
            when(uint("opt", 3), on("flag", "eq", json!(1))),
            uint("x", 16)
        ])),
        vec![(Code::Alignment, path(2))]
    );
    // A big-endian struct holding a string, at bit 4.
    assert_eq!(
        problems(|v| {
            set_x(v)["types"]["text"] = json!({ "entries": [
                { "kind": "field", "name": "s", "type": "string",
                  "length": { "kind": "fixed", "bytes": 2 } }] });
            layout(json!([uint("n", 4), { "kind": "struct", "name": "s", "struct": "text" }]))(v);
        }),
        vec![(Code::Alignment, entry(1, ""))]
    );
}

fn rest(name: &str) -> Value {
    json!({ "kind": "field", "name": name, "type": "bytes", "length": { "kind": "remaining" } })
}

#[test]
fn entries_after_one_that_reads_to_the_end_sit_at_the_end() {
    // Any entry of one size can follow it (IR 2.5): a field, padding, an
    // array of a fixed count, a struct of a type with one size, a checksum.
    assert_eq!(one(json!([rest("rest"), uint("x", 8)])), vec![]);
    assert_eq!(
        problems(|v| {
            set_x(v)["types"]["pair"] = json!({ "entries": [uint("a", 8), uint("b", 8)] });
            layout(json!([
                uint("n", 8),
                { "kind": "array", "name": "rows", "count": { "kind": "remaining" },
                  "element": { "kind": "scalar", "type": "uint", "size_bits": 16 } },
                { "kind": "padding", "size_bits": 8 },
                { "kind": "array", "name": "two", "count": { "kind": "fixed", "count": 2 },
                  "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } },
                { "kind": "struct", "name": "p", "struct": "pair" },
                uint("lo", 4),
                uint("hi", 4),
                crc16()
            ]))(v);
        }),
        vec![]
    );
    // They're counted back from the end, so none has its own offset, ...
    assert_eq!(
        one(json!([rest("rest"), at(uint("x", 8), 64)])),
        vec![(Code::ReadsToEnd, entry(1, "/offset_bits"))]
    );
    // ... a condition, ...
    assert_eq!(
        one(json!([
            uint("flag", 8),
            rest("rest"),
            when(uint("x", 8), on("flag", "eq", json!(1)))
        ])),
        vec![(Code::ReadsToEnd, entry(2, "/when"))]
    );
    // ... or a size the message decides.
    assert_eq!(
        one(json!([
            rest("rest"),
            uint("n", 8),
            { "kind": "field", "name": "s", "type": "string",
              "length": { "kind": "field", "field": "n" } }
        ])),
        vec![(Code::ReadsToEnd, entry(2, ""))]
    );
    assert_eq!(
        one(json!([rest("rest"), rest("more")])),
        vec![(Code::ReadsToEnd, entry(1, ""))]
    );
    // What reads to the end is always there when entries follow it.
    assert_eq!(
        one(json!([
            uint("flag", 8),
            when(rest("rest"), on("flag", "eq", json!(1))),
            uint("x", 8)
        ])),
        vec![(Code::ReadsToEnd, entry(1, "/when"))]
    );
    // It ends on a byte, as the packet does, so they take whole bytes.
    assert_eq!(
        one(json!([rest("rest"), uint("x", 4)])),
        vec![(Code::Alignment, entry(0, ""))]
    );
    // In a packet of exact length (8 bytes, which holds the family's alias
    // at bits 48 to 63), they fit after everything before them.
    let exact = json!({ "kind": "exact", "bytes": 8 });
    assert_eq!(
        problems(layout_with_length(
            json!([uint("a", 32), rest("rest"), uint("x", 32)]),
            exact.clone()
        )),
        vec![]
    );
    assert_eq!(
        problems(layout_with_length(
            json!([uint("a", 40), rest("rest"), uint("x", 32)]),
            exact
        )),
        vec![(Code::OutOfBounds, entry(2, ""))]
    );
}

/// What reads to the end starts within a packet's exact length, if it's
/// always there: past it, every message would be `past_end`
/// (`decoding.md` §5.5). Only a build refuses it, as a store may hold one.
#[test]
fn what_reads_to_the_end_starts_within_an_exact_length() {
    let exact = |entries: Value, bytes: u32| {
        layout_with_length(entries, json!({ "kind": "exact", "bytes": bytes }))
    };
    let text = |offset: u32| {
        at(
            json!({ "kind": "field", "name": "rest", "type": "string",
                    "length": { "kind": "remaining" } }),
            offset,
        )
    };
    let rows = |offset: u32| {
        at(
            json!({ "kind": "array", "name": "rest", "count": { "kind": "remaining" },
                    "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } }),
            offset,
        )
    };
    // The packet is 8 bytes, which holds the family's alias.
    for ending in [text, rows] {
        assert_eq!(problems(exact(json!([uint("k", 8), ending(64)]), 8)), []);
        let late = || json!([uint("k", 8), ending(72)]);
        assert_eq!(
            problems(exact(late(), 8)),
            [(Code::OutOfBounds, entry(1, ""))]
        );
        assert_eq!(problems(exact(late(), 9)), []);
        let mut stored = fixture();
        exact(late(), 8)(&mut stored);
        assert!(super::validate_stored(bundle(stored)).is_ok());
        // Where it needn't be there, the other messages decode.
        let sometimes = when(ending(72), on("k", "eq", json!(1)));
        assert_eq!(problems(exact(json!([uint("k", 8), sometimes]), 8)), []);
    }
}

/// What the vendor calls a packet, command packet, struct type or entry is
/// any text but none, and not its name; two things may share one.
#[test]
fn vendor_names_are_any_text_but_their_own_names() {
    let vendor = |mut value: Value, name: &str| {
        value["vendor_name"] = json!(name);
        value
    };
    assert_eq!(
        problems(|v| {
            set_x(v)["types"]["pair"] = vendor(
                json!({ "entries": [vendor(uint("a", 8), "A"), uint("b", 8)] }),
                "Pair",
            );
            with_packets(vec![vendor(
                json!({ "name": "P", "identify": { "apid": 1 }, "entries": [
                    vendor(uint("x", 8), "Status"),
                    vendor(uint("y", 8), "Status"),
                    vendor(json!({ "kind": "struct", "name": "p", "struct": "pair" }), "the pair"),
                    vendor(crc16(), "CRC-16")
                ] }),
                "Housekeeping (EPS)",
            )])(v);
        }),
        vec![]
    );
    assert_eq!(
        one(json!([vendor(uint("x", 8), "")])),
        vec![(Code::Empty, entry(0, "/vendor_name"))]
    );
    assert_eq!(
        one(json!([vendor(uint("x", 8), "x")])),
        vec![(Code::ExplicitDefault, entry(0, "/vendor_name"))]
    );
    // One line of text, without whitespace at its ends: what's shown can't
    // pass for something else.
    for text in [
        "  ",
        " Status",
        "Status ",
        "APID\n  bit  size  row",
        "a\tb",
        "x\u{7f}",
        "x\u{85}",
        "A\u{2028}B",
        "A\u{202E}B",
        "A\u{200B}B",
        "A\u{2066}B",
        "A\u{061C}B",
        "\u{FEFF}X",
    ] {
        assert_eq!(
            one(json!([vendor(uint("x", 8), text)])),
            vec![(Code::InvalidName, entry(0, "/vendor_name"))],
            "{text:?}"
        );
    }
    assert_one(
        Code::ExplicitDefault,
        "/sets/0/packets/0/vendor_name",
        |v| {
            with_packets(vec![
                json!({ "name": "P", "vendor_name": "P", "identify": { "apid": 1 },
                                  "entries": [uint("x", 8)] }),
            ])(v);
        },
    );
    assert_one(
        Code::ExplicitDefault,
        "/sets/0/types/pair/vendor_name",
        |v| {
            set_x(v)["types"]["pair"] = json!({ "vendor_name": "pair", "entries": [uint("a", 8)] });
            layout(json!([uint("x", 8), { "kind": "struct", "name": "p", "struct": "pair" }]))(v);
        },
    );
    // A command packet's and its fields' likewise.
    assert_eq!(
        problems(|v| {
            let command = &mut set_x(v)["commands"][0];
            command["vendor_name"] = json!("Load a table");
            for entry in command["entries"].as_array_mut().unwrap() {
                if entry.get("name").is_some() {
                    entry["vendor_name"] = json!("Word");
                }
            }
        }),
        vec![]
    );
    assert_one(
        Code::ExplicitDefault,
        "/sets/0/commands/0/vendor_name",
        |v| {
            let command = &mut set_x(v)["commands"][0];
            command["vendor_name"] = command["name"].clone();
        },
    );
}

#[test]
fn struct_types_dont_read_to_the_end() {
    assert_one(Code::ReadsToEnd, "/sets/0/types/blob/entries/1", |v| {
        set_x(v)["types"]["blob"] = json!({ "entries": [
            uint("len", 8),
            { "kind": "field", "name": "data", "type": "bytes", "length": { "kind": "remaining" } }
        ] });
    });
}

#[test]
fn reported_errors_dont_echo_onto_later_entries() {
    // Each mistake makes a size unknown; later explicit entries stay quiet.
    let followed = |broken: Value| one(json!([broken, at(uint("later", 8), 64)]));
    assert_eq!(
        followed(json!({ "kind": "struct", "name": "s", "struct": "nope" })),
        vec![(Code::UnknownType, entry(0, "/struct"))]
    );
    assert_eq!(
        followed(uint("wide", 65)),
        vec![(Code::FieldSize, entry(0, "/size_bits"))]
    );
    // A misspelled member is reported even when the param is wrong too.
    assert_eq!(
        problems(|v| {
            hk(v)["composites"][0] = json!({ "canonical": "eps.mode", "frame": "ECEF",
                "members": ["pos.x", "pos.yy", "pos.z"] });
        }),
        vec![
            (
                Code::CompositeShape,
                "/sets/0/packets/0/composites/0/canonical".to_string()
            ),
            (
                Code::UnknownEntry,
                "/sets/0/packets/0/composites/0/members/1".to_string()
            ),
        ]
    );
}

#[test]
fn condition_values_fit_the_field() {
    for (condition, path) in [
        (on("n", "eq", json!(300)), "/when/value"),
        (
            json!({ "kind": "in", "field": "n", "values": [1, 999] }),
            "/when/values/1",
        ),
    ] {
        assert_eq!(
            one(json!([uint("n", 8), when(uint("x", 8), condition)])),
            vec![(Code::ValueRange, entry(1, path))]
        );
    }
    let flag = json!({ "kind": "field", "name": "b", "type": "bool", "size_bits": 1 });
    assert_eq!(
        one(json!([
            flag,
            uint("pad", 7),
            when(uint("x", 8), on("b", "eq", json!(5)))
        ])),
        vec![(Code::ValueRange, entry(2, "/when/value"))]
    );
}

fn invalid_when(mut entry: Value, condition: Value) -> Value {
    entry["invalid_when"] = condition;
    entry
}

/// A field's `invalid_when` (IR 2.6) reads fields of its own container,
/// as a `when` does, but wherever they are in it, itself among them.
#[test]
fn invalid_when_reads_fields_anywhere_in_its_container() {
    let either = json!({ "kind": "any", "conditions": [
        on("v", "eq", json!(0)),
        on("ok", "mask_any", json!(1))
    ] });
    assert_eq!(
        one(json!([
            invalid_when(uint("v", 8), on("v", "eq", json!(255))),
            invalid_when(uint("w", 8), either),
            uint("ok", 8)
        ])),
        vec![]
    );
    // A field that may be absent reads itself: where it's absent, it has
    // no reading to mark.
    assert_eq!(
        one(json!([
            uint("flag", 8),
            when(
                invalid_when(uint("v", 8), on("v", "eq", json!(255))),
                on("flag", "eq", json!(1))
            )
        ])),
        vec![]
    );
    // In a struct type, it reads the struct's own fields.
    assert_eq!(
        problems(|v| {
            set_x(v)["types"]["vec3_i32"]["entries"][0]["invalid_when"] = on("z", "lt", json!(0));
        }),
        vec![]
    );
}

/// What a field's `invalid_when` can't read: a field that may be absent,
/// one with no comparison that suits it, a value it can't hold, and what
/// isn't a field of its container.
#[test]
fn invalid_when_reads_fields_that_are_always_there() {
    let field = |rest: &str| entry(1, &format!("/invalid_when{rest}"));
    let reading =
        |other: Value, condition: Value| one(json!([other, invalid_when(uint("v", 8), condition)]));
    // A conditional field, after its flag.
    assert_eq!(
        one(json!([
            uint("flag", 8),
            when(uint("c", 8), on("flag", "eq", json!(1))),
            invalid_when(uint("v", 8), on("c", "eq", json!(0)))
        ])),
        vec![(Code::ReferenceType, entry(2, "/invalid_when/field"))]
    );
    let float = json!({ "kind": "field", "name": "f", "type": "float", "size_bits": 32 });
    assert_eq!(
        reading(float, on("f", "eq", json!(0))),
        vec![(Code::ReferenceType, field("/op"))]
    );
    assert_eq!(
        reading(uint("n", 8), on("n", "eq", json!(300))),
        vec![(Code::ValueRange, field("/value"))]
    );
    assert_eq!(
        reading(
            uint("n", 8),
            json!({ "kind": "in", "field": "n", "values": [] })
        ),
        vec![(Code::Empty, field("/values"))]
    );
    // An array, a struct, a struct's field, or nothing at all.
    let array = json!({ "kind": "array", "name": "a", "count": { "kind": "fixed", "count": 2 },
                        "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } });
    let pos = json!({ "kind": "struct", "name": "pos", "struct": "vec3_i32" });
    for (other, name) in [
        (array, "a"),
        (pos.clone(), "pos"),
        (pos, "pos.x"),
        (uint("n", 8), "nope"),
    ] {
        assert_eq!(
            reading(other, on(name, "eq", json!(0))),
            vec![(Code::UnknownEntry, field("/field"))],
            "{name}"
        );
    }
    // A self-describing field that may be missing.
    let optional = |v: &mut Value| {
        v["sets"][6]["packets"][0]["entries"]
            .as_array_mut()
            .unwrap()
            .push(
                json!({ "kind": "field", "name": "v", "type": "int", "pointer": "/v",
                          "invalid_when": on("armed", "eq", json!(1)) }),
            );
    };
    assert_eq!(
        problems(optional),
        vec![(
            Code::ReferenceType,
            "/sets/6/packets/0/entries/2/invalid_when/field".to_string()
        )]
    );
}

/// A clock is read from every message: its sentinels say when it has no
/// reading, and it takes no invalid_when. Nor does a command field, which
/// always has a value.
#[test]
fn clocks_and_command_fields_take_no_invalid_when() {
    let flagged = |set: usize, index: usize, condition: Value| {
        move |v: &mut Value| {
            v["sets"][set]["packets"][0]["entries"][index]["invalid_when"] = condition;
        }
    };
    let path =
        |set: usize, index: usize| format!("/sets/{set}/packets/0/entries/{index}/invalid_when");
    // An elapsed time_field, a GPS week, a correlation's clock_field.
    for (set, index, condition) in [
        (3, 0, on("t_ms", "eq", json!(0))),
        (4, 0, on("tow", "eq", json!(0))),
        (2, 0, on("boot_ms", "eq", json!(0))),
    ] {
        assert_one(
            Code::ReferenceType,
            &path(set, index),
            flagged(set, index, condition),
        );
    }
    assert_eq!(
        messages(flagged(4, 0, on("tow", "eq", json!(0)))),
        [
            "week field week is a clock, so it has no invalid_when: its invalid values say when it \
          has no reading"
        ]
    );
    // TIME's boot_ms is its time_field and the correlation's boot_field.
    assert_eq!(
        problems(flagged(2, 1, on("unix_us", "eq", json!(0)))),
        vec![(Code::ReferenceType, path(2, 1)); 2]
    );
    assert_one(
        Code::CommandShape,
        "/sets/0/commands/1/entries/1/invalid_when",
        |v| {
            v["sets"][0]["commands"][1]["entries"][1]["invalid_when"] =
                on("opcode", "eq", json!(0));
        },
    );
}

#[test]
fn an_invalid_when_needs_ir_2_6() {
    let mut value = fixture();
    without_2_6_before_sets(&mut value);
    layout(json!([invalid_when(uint("v", 8), on("v", "eq", json!(0)))]))(&mut value);
    value["mdl_version"] = json!("2.5");
    match crate::read::read_bundle(&serde_json::to_vec(&value).unwrap()) {
        Err(crate::read::ReadError::FeatureVersion { path, feature, .. }) => {
            assert_eq!(
                (path.as_str(), feature),
                ("/sets/0/packets/0/entries/0/invalid_when", "invalid_when")
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn lengths_and_counts_can_be_adjusted() {
    // CCSDS-style "octets minus one".
    let adjusted = json!({ "kind": "field", "name": "data", "type": "bytes",
        "length": { "kind": "field", "field": "len", "add": 1 } });
    assert_eq!(one(json!([uint("len", 8), adjusted])), vec![]);
    let with = |length: Value| {
        one(json!([uint("len", 8),
                   { "kind": "field", "name": "data", "type": "bytes", "length": length }]))
    };
    assert_eq!(
        with(json!({ "kind": "field", "field": "len", "multiply": 0 })),
        vec![(Code::FieldSize, entry(1, "/length/multiply"))]
    );
    assert_eq!(
        with(json!({ "kind": "field", "field": "len", "multiply": 1 })),
        vec![(Code::ExplicitDefault, entry(1, "/length/multiply"))]
    );
    assert_eq!(
        with(json!({ "kind": "field", "field": "len", "add": 0 })),
        vec![(Code::ExplicitDefault, entry(1, "/length/add"))]
    );
}

#[test]
fn mapping_rules_for_real_telemetry() {
    let mapped = |f: Value, param: Value| {
        problems(move |v| {
            v["catalog"]["params"]["a.p"] = param;
            layout(json!([f]))(v);
        })
    };
    // A byte-wide flag maps to a bool param.
    assert_eq!(
        mapped(
            json!({ "kind": "field", "name": "f", "type": "uint", "size_bits": 8,
                       "canonical": "a.p" }),
            json!({ "type": "bool" })
        ),
        vec![]
    );
    // Geodetic reaches ECI_J2000 through ECEF.
    assert_eq!(
        problems(|v| {
            v["catalog"]["params"]["nav.pos_eci"] =
                json!({ "type": "vec3", "unit": "m", "frame": "ECI_J2000" });
            set_x(v)["types"]["lla"] = json!({ "entries": [
                { "kind": "field", "name": "lat", "type": "int", "size_bits": 32, "unit": "deg" },
                { "kind": "field", "name": "lon", "type": "int", "size_bits": 32, "unit": "deg" },
                { "kind": "field", "name": "alt", "type": "int", "size_bits": 32, "unit": "m" }
            ] });
            hk(v)["entries"][6]["struct"] = json!("lla");
            hk(v)["composites"][0] = json!({ "canonical": "nav.pos_eci", "frame": "GEODETIC",
                "members": ["pos.lat", "pos.lon", "pos.alt"] });
        }),
        vec![]
    );
    // Two fields of one packet on one param.
    assert_eq!(
        problems(layout(json!([
            { "kind": "field", "name": "a", "type": "uint", "size_bits": 16, "unit": "V",
              "canonical": "eps.bus_voltage" },
            { "kind": "field", "name": "b", "type": "uint", "size_bits": 16, "unit": "V",
              "canonical": "eps.bus_voltage" }
        ]))),
        vec![(Code::DuplicateMapping, entry(1, "/canonical"))]
    );
    // One spelling for member indexes.
    assert_eq!(
        problems(|v| {
            hk(v)["entries"][5]["count"] = json!({ "kind": "fixed", "count": 3 });
            hk(v)["composites"][0] = json!({ "canonical": "nav.pos_ecef", "frame": "ECEF",
                "members": ["samples[0]", "samples[00]", "samples[+1]"] });
        })
        .into_iter()
        .filter(|(code, _)| *code == Code::UnknownEntry)
        .collect::<Vec<_>>(),
        vec![
            (
                Code::UnknownEntry,
                "/sets/0/packets/0/composites/0/members/1".to_string()
            ),
            (
                Code::UnknownEntry,
                "/sets/0/packets/0/composites/0/members/2".to_string()
            ),
        ]
    );
}

#[test]
fn little_endian_offsets_near_the_limit_dont_overflow() {
    let found = problems(|v| {
        v["sets"][2]["packets"][0]["entries"] = json!([
            { "kind": "array", "name": "a", "count": { "kind": "fixed", "count": 2147483648_u32 },
              "element": { "kind": "scalar", "type": "bytes",
                           "length": { "kind": "fixed", "bytes": 1073741823_u32 } } },
            { "kind": "padding", "size_bits": 4294967294_u32 },
            { "kind": "padding", "size_bits": 4294967294_u32 },
            { "kind": "padding", "size_bits": 4294967294_u32 },
            { "kind": "padding", "size_bits": 4294967294_u32 },
            uint("x", 16)
        ]);
        let packet = v["sets"][2]["packets"][0].as_object_mut().unwrap();
        packet.remove("length");
        packet.remove("time_field");
        v["sets"][2].as_object_mut().unwrap().remove("time");
    });
    assert!(
        found.iter().all(|(code, _)| *code == Code::Alignment),
        "{found:?}"
    );
}

// ---- Part 2, review round 2 ----

fn flags_array(count: u32, bits: u32, ty: &str) -> Value {
    json!({ "kind": "array", "name": "flags", "count": { "kind": "fixed", "count": count },
            "element": { "kind": "scalar", "type": ty, "size_bits": bits } })
}

#[test]
fn whole_byte_arrays_of_sub_byte_elements_keep_alignment() {
    // Eight one-bit flags then a string: the string starts on a byte.
    assert_eq!(
        one(json!([flags_array(8, 1, "bool"),
                   { "kind": "field", "name": "s", "type": "string",
                     "length": { "kind": "fixed", "bytes": 2 } }])),
        vec![]
    );
    let legacy = |entries: Value| {
        problems(move |v| {
            v["sets"][2]["packets"][0]["entries"] = entries;
            let packet = v["sets"][2]["packets"][0].as_object_mut().unwrap();
            packet.remove("length");
            packet.remove("time_field");
            v["sets"][2].as_object_mut().unwrap().remove("time");
        })
    };
    // Four 2-bit little-endian elements, then a little-endian u16.
    assert_eq!(
        legacy(json!([flags_array(4, 2, "uint"), uint("x", 16)])),
        vec![]
    );
    // Two 3-bit little-endian elements both fit inside byte 0.
    assert_eq!(legacy(json!([flags_array(2, 3, "uint")])), vec![]);
}

#[test]
fn struct_types_with_explicit_offsets_keep_alignment() {
    assert_eq!(
        problems(|v| {
            set_x(v)["types"]["rec"] = json!({ "entries": [
                at(uint("a", 8), 0),
                at(uint("n", 8), 8),
                at(string_from("s", "n"), 16)
            ] });
            layout(json!([{ "kind": "struct", "name": "r", "struct": "rec" },
                          { "kind": "field", "name": "t", "type": "string",
                            "length": { "kind": "fixed", "bytes": 2 } }]))(v);
        }),
        vec![]
    );
}

/// What follows an array a field counts, or a struct whose entries have
/// offsets, starts everywhere they can end (`decoding.md` §5.2): after the
/// most elements the field can count, and where an entry before the first
/// offset ends when the ones after it are absent.
#[test]
fn what_follows_starts_at_every_end() {
    let byte = || {
        json!({ "kind": "field", "name": "b", "type": "bytes",
                "length": { "kind": "fixed", "bytes": 1 } })
    };
    // n is 0 or 1, so b follows no bits or three.
    let counted = json!({ "kind": "array", "name": "a",
                          "count": { "kind": "field", "field": "n" },
                          "element": { "kind": "scalar", "type": "uint", "size_bits": 3 } });
    assert_eq!(
        one(json!([
            uint("n", 1),
            { "kind": "padding", "size_bits": 7 },
            counted,
            byte()
        ])),
        vec![(Code::Alignment, entry(3, ""))]
    );
    // Without v, t ends at bit 3.
    let t = json!({ "entries": [
        uint("n", 3),
        at(when(uint("v", 8), on("n", "eq", json!(1))), 8)
    ] });
    assert_eq!(
        problems(|v| {
            set_x(v)["types"]["t"] = t;
            layout(json!([
                uint("q", 8),
                { "kind": "struct", "name": "t", "struct": "t" },
                byte()
            ]))(v);
        }),
        vec![(Code::Alignment, entry(2, ""))]
    );
}

#[test]
fn containment_only_excuses_overlap_when_it_is_certain() {
    // c sits at bits 8..24 or 16..32; at the first placement it half
    // covers w at bits 20..28.
    assert_eq!(
        one(json!([
            at(uint("flag", 8), 0),
            when(uint("opt", 8), on("flag", "eq", json!(1))),
            when(uint("c", 16), on("flag", "eq", json!(2))),
            at(uint("w", 8), 20)
        ])),
        vec![(Code::Overlap, entry(3, ""))]
    );
    // u holds c where it starts at bit 3, but it can start at 11.
    assert_eq!(
        one(json!([
            uint("n", 3),
            when(uint("b", 8), on("n", "eq", json!(2))),
            uint("u", 16),
            at(when(uint("c", 3), on("n", "eq", json!(1))), 5)
        ])),
        vec![(Code::Overlap, entry(3, ""))]
    );
}

#[test]
fn an_error_doesnt_hide_an_earlier_overlap() {
    assert_eq!(
        one(json!([
            at(uint("a", 16), 0),
            at(uint("b", 8), 8),
            uint("c", 65)
        ])),
        vec![
            (Code::Overlap, entry(1, "")),
            (Code::FieldSize, entry(2, "/size_bits")),
        ]
    );
}

#[test]
fn exact_length_flags_entries_without_a_bound() {
    assert_eq!(
        problems(layout_with_length(
            json!([uint("x0", 64),
                   { "kind": "field", "name": "t", "type": "string",
                     "length": { "kind": "terminator", "byte": 0 } },
                   uint("x", 32)]),
            json!({ "kind": "exact", "bytes": 12 })
        )),
        vec![(Code::OutOfBounds, entry(1, ""))],
        "x is unbounded only because t is, so only t is reported"
    );
    // A second entry with its own unbounded size is its own problem.
    assert_eq!(
        problems(layout_with_length(
            json!([uint("x0", 64),
                   { "kind": "field", "name": "t", "type": "string",
                     "length": { "kind": "terminator", "byte": 0 } },
                   { "kind": "field", "name": "u", "type": "string",
                     "length": { "kind": "terminator", "byte": 0 } }]),
            json!({ "kind": "exact", "bytes": 12 })
        )),
        vec![
            (Code::OutOfBounds, entry(1, "")),
            (Code::OutOfBounds, entry(2, ""))
        ]
    );
    // Reading to the end is bounded by the payload: fine.
    assert_eq!(
        problems(layout_with_length(
            json!([uint("x0", 64),
                   { "kind": "field", "name": "rest", "type": "bytes",
                     "length": { "kind": "remaining" } }]),
            json!({ "kind": "exact", "bytes": 12 })
        )),
        vec![]
    );
}

#[test]
fn duplicate_mappings_count_fields_inside_structs() {
    let found = problems(|v| {
        set_x(v)["types"]["batt"] = json!({ "entries": [
            { "kind": "field", "name": "volts", "type": "uint", "size_bits": 16, "unit": "V",
              "canonical": "eps.bus_voltage" }] });
        layout(
            json!([{ "kind": "struct", "name": "batt1", "struct": "batt" },
                      { "kind": "struct", "name": "batt2", "struct": "batt" }]),
        )(v);
    });
    assert_eq!(found, vec![(Code::DuplicateMapping, entry(1, ""))]);
    // Arrays of structs carry an index per sample, so they don't count.
    let indexed = problems(|v| {
        set_x(v)["types"]["batt"] = json!({ "entries": [
            { "kind": "field", "name": "volts", "type": "uint", "size_bits": 16, "unit": "V",
              "canonical": "eps.bus_voltage" }] });
        layout(
            json!([{ "kind": "array", "name": "batts", "count": { "kind": "fixed", "count": 2 },
                        "element": { "kind": "struct", "name": "batt" } }]),
        )(v);
    });
    assert_eq!(indexed, vec![]);
}

#[test]
fn duplicate_mappings_in_a_type_and_its_packet_are_separate_problems() {
    let found = problems(|v| {
        set_x(v)["types"]["batt"] = json!({ "entries": [
            { "kind": "field", "name": "a", "type": "uint", "size_bits": 16, "unit": "V",
              "canonical": "eps.bus_voltage" },
            { "kind": "field", "name": "b", "type": "uint", "size_bits": 16, "unit": "V",
              "canonical": "eps.bus_voltage" }] });
        layout(json!([
            { "kind": "field", "name": "volts", "type": "uint", "size_bits": 16, "unit": "V",
              "canonical": "eps.bus_voltage" },
            { "kind": "struct", "name": "batt1", "struct": "batt" }]))(v);
    });
    assert_eq!(
        found,
        vec![
            (Code::DuplicateMapping, entry(1, "")),
            (
                Code::DuplicateMapping,
                "/sets/0/types/batt/entries/1/canonical".to_string()
            ),
        ]
    );
}

#[test]
fn a_duplicate_inside_a_struct_type_is_described_as_one() {
    let mut value = fixture();
    set_x(&mut value)["types"]["batt"] = json!({ "entries": [
        { "kind": "field", "name": "a", "type": "uint", "size_bits": 16, "unit": "V",
          "canonical": "eps.bus_voltage" },
        { "kind": "field", "name": "b", "type": "uint", "size_bits": 16, "unit": "V",
          "canonical": "eps.bus_voltage" }] });
    let diagnostics = validate(bundle(value)).unwrap_err();
    let messages: Vec<&str> = diagnostics.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("of this struct type"),
        "{}",
        messages[0]
    );
}

#[test]
fn duplicate_mappings_are_counted_once_per_type() {
    use super::MAX_NESTING;
    // Each type holds two of the one below it: 2^31 paths down to t0's
    // field, which a walk into every struct entry would follow one by one.
    let found = problems(|v| {
        let types = &mut set_x(v)["types"];
        types["t0"] = json!({ "entries": [
            { "kind": "field", "name": "volts", "type": "uint", "size_bits": 16, "unit": "V",
              "canonical": "eps.bus_voltage" }] });
        for i in 1..MAX_NESTING {
            let below = format!("t{}", i - 1);
            types[format!("t{i}")] = json!({ "entries": [
                { "kind": "struct", "name": "a", "struct": below },
                { "kind": "struct", "name": "b", "struct": below }] });
        }
        let top = format!("t{}", MAX_NESTING - 1);
        layout(json!([{ "kind": "struct", "name": "top", "struct": top }]))(v);
    });
    // Document order puts t10..t19 between t1 and t2.
    let mut expected: Vec<(Code, String)> = (1..MAX_NESTING)
        .map(|i| {
            (
                Code::DuplicateMapping,
                format!("/sets/0/types/t{i}/entries/1"),
            )
        })
        .collect();
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn optional_is_for_self_describing_entries_and_spelled_true() {
    assert_one(Code::WrongEncoding, &entry(0, "/optional"), |v| {
        hk(v)["entries"][0]["optional"] = json!(true);
    });
    fn bus(v: &mut Value) -> &mut Value {
        &mut v["sets"][1]["packets"][0]
    }
    assert_one(
        Code::ExplicitDefault,
        "/sets/1/packets/0/entries/0/optional",
        |v| bus(v)["entries"][0]["optional"] = json!(false),
    );
    assert_eq!(
        problems(|v| bus(v)["entries"][1]["optional"] = json!(true)),
        vec![]
    );
    // A condition can't use a field that may be missing.
    assert_one(
        Code::ReferenceType,
        "/sets/1/packets/0/entries/3/when/field",
        |v| {
            let entries = bus(v)["entries"].as_array_mut().unwrap();
            entries.push(json!({ "kind": "field", "name": "mode", "type": "string",
                                 "pointer": "/mode", "optional": true }));
            entries.push(json!({ "kind": "field", "name": "extra", "type": "int",
                                 "pointer": "/x",
                                 "when": { "kind": "compare", "field": "mode", "op": "eq",
                                           "value": "on" } }));
        },
    );
}

#[test]
fn clock_fields_are_unconditional_uints() {
    fn time_packet(v: &mut Value) -> &mut Value {
        &mut v["sets"][2]["packets"][0]
    }
    // boot_ms is both the packet's time_field and the correlation's
    // boot_field: two references, each needing a uint.
    assert_eq!(
        problems(|v| time_packet(v)["entries"][1]["type"] = json!("int")),
        vec![
            (
                Code::ReferenceType,
                "/sets/2/packets/0/time_field".to_string()
            ),
            (
                Code::ReferenceType,
                "/sets/2/time/correlate/boot_field".to_string()
            ),
        ]
    );
    assert_one(
        Code::ReferenceType,
        "/sets/2/time/correlate/clock_field",
        |v| {
            time_packet(v)["entries"][0]["when"] =
                json!({ "kind": "compare", "field": "boot_ms", "op": "gt", "value": 0 });
            // The condition reads a later field; move boot_ms first.
            let entries = time_packet(v)["entries"].as_array_mut().unwrap();
            entries.swap(0, 1);
        },
    );
}

// ---- Commands ----

fn command<'v>(v: &'v mut Value, name: &str) -> &'v mut Value {
    &mut v["catalog"]["commands"][name]
}

fn set_mode_packet(v: &mut Value) -> &mut Value {
    &mut set_x(v)["commands"][1]
}

/// Sets `set_mode_packet`'s own limits for each argument `arguments`
/// names (IR 2.2), keeping the states it accepts of `mode` (IR 2.3)
/// unless they name it.
fn limit(v: &mut Value, arguments: Value) {
    let Value::Object(arguments) = arguments else {
        panic!("limits are an object");
    };
    for (name, limits) in arguments {
        set_mode_packet(v)["arguments"][name] = limits;
    }
}

/// `set_mode_packet` without limits of its own: accepting every state of
/// `mode`, which its field can't send.
fn unlimited(v: &mut Value) {
    if let Some(packet) = set_mode_packet(v).as_object_mut() {
        packet.remove("arguments");
    }
}

#[test]
fn a_packet_narrows_the_arguments_it_encodes() {
    let at = "/sets/0/commands/1/arguments/delay_s";
    // Narrower than the catalog's range, with a default; in a unit that
    // converts; wider, which narrows nothing.
    for limits in [
        json!({ "delay_s": { "range": { "min": 0, "max": 60 }, "default": 5 } }),
        json!({ "delay_s": { "unit": "ms", "range": { "max": 60000 }, "default": 500 } }),
        json!({ "delay_s": { "range": { "min": -10, "max": 7200 } } }),
    ] {
        assert_eq!(problems(|v| limit(v, limits.clone())), vec![], "{limits}");
    }
    assert_eq!(
        messages(|v| limit(v, json!({ "delays": { "range": { "max": 1 } } }))),
        ["command eps.set_mode has no argument delays; did you mean delay_s?"]
    );
    assert_one(Code::Empty, at, |v| limit(v, json!({ "delay_s": {} })));
    assert_one(Code::UnitMismatch, &format!("{at}/unit"), |v| {
        limit(
            v,
            json!({ "delay_s": { "unit": "m", "range": { "max": 1 } } }),
        );
    });
    // Without a unit, the limits are in the argument's own, so writing that
    // one is refused wherever it's given, and the rest is still checked.
    for limits in [
        json!({ "delay_s": { "unit": "s", "range": { "max": 60 } } }),
        json!({ "delay_s": { "unit": "s", "default": 5 } }),
        json!({ "delay_s": { "unit": "s", "range": { "max": 60 }, "default": 5 } }),
    ] {
        assert_one(Code::ExplicitDefault, &format!("{at}/unit"), |v| {
            limit(v, limits.clone());
        });
    }
    assert_eq!(
        messages(|v| limit(
            v,
            json!({ "delay_s": { "unit": "s", "range": { "max": 60 } } })
        )),
        [
            "\"s\" is argument delay_s's own unit, the one its limits here are in without unit; omit it"
        ]
    );
    assert_eq!(
        problems(|v| limit(
            v,
            json!({ "delay_s": { "unit": "s", "range": { "max": 10 }, "default": 20 } })
        )),
        vec![
            (Code::DefaultValue, format!("{at}/default")),
            (Code::ExplicitDefault, format!("{at}/unit")),
        ]
    );
    // A stored build that has it, from a release that accepted it, still
    // validates, as a runtime opens it; what else is wrong with it is
    // still refused.
    let stored = |limits: Value| {
        let mut value = fixture();
        limit(&mut value, limits);
        crate::validate::validate_stored(bundle(value))
    };
    assert!(stored(json!({ "delay_s": { "unit": "s", "range": { "max": 60 } } })).is_ok());
    let refused =
        stored(json!({ "delay_s": { "unit": "s", "range": { "max": 10 }, "default": 20 } }))
            .unwrap_err();
    let codes: Vec<(Code, &str)> = refused.iter().map(|d| (d.code, d.path.as_str())).collect();
    assert_eq!(
        codes,
        [(Code::DefaultValue, format!("{at}/default").as_str())]
    );
    // It decides no later check: the catalog's default outside the range
    // here, which only the narrowed argument shows, is reported beside it
    // when building, and alone in a stored build.
    let beside = json!({ "delay_s": { "unit": "s", "range": { "min": 10 } } });
    assert_eq!(
        problems(|v| limit(v, beside.clone())),
        vec![
            (Code::DefaultValue, format!("{at}/range")),
            (Code::ExplicitDefault, format!("{at}/unit")),
        ]
    );
    let codes: Vec<(Code, String)> = stored(beside)
        .unwrap_err()
        .iter()
        .map(|d| (d.code, d.path.clone()))
        .collect();
    assert_eq!(codes, [(Code::DefaultValue, format!("{at}/range"))]);
    // An integer argument's limits are in no unit but its own, so for one a
    // packet writes no unit at all.
    let slot = |limits: Value| {
        move |v: &mut Value| {
            command(v, "eps.load_table")["arguments"][1]["unit"] = json!("s");
            load_table_packet(v)["entries"][1]["unit"] = json!("s");
            load_table_packet(v)["arguments"] = limits;
        }
    };
    let at_slot = "/sets/0/commands/0/arguments/slot/unit";
    assert_eq!(
        problems(slot(json!({ "slot": { "range": { "max": 60 } } }))),
        vec![]
    );
    assert_one(
        Code::ExplicitDefault,
        at_slot,
        slot(json!({ "slot": { "unit": "s", "range": { "max": 60 } } })),
    );
    assert_one(
        Code::UnitMismatch,
        at_slot,
        slot(json!({ "slot": { "unit": "min", "range": { "max": 1 } } })),
    );
    assert_one(
        Code::ParamShape,
        "/sets/0/commands/1/arguments/mode/range",
        |v| {
            limit(
                v,
                json!({ "mode": { "states": ["SAFE", "NOMINAL"], "range": { "max": 1 } } }),
            );
        },
    );
    assert_one(Code::DefaultValue, &format!("{at}/default"), |v| {
        limit(
            v,
            json!({ "delay_s": { "range": { "max": 10 }, "default": 20 } }),
        );
    });
    // Values past a double once converted are refused where they're given.
    assert_eq!(
        messages(|v| limit(
            v,
            json!({ "delay_s": { "unit": "Ys", "range": { "max": 1e300 } } })
        )),
        ["in argument delay_s's unit, \"s\", an end here is past what a double holds"]
    );
    assert_one(Code::DefaultValue, &format!("{at}/default"), |v| {
        limit(v, json!({ "delay_s": { "unit": "Ys", "default": 1e300 } }));
    });
    // Limits with problems leave the field unchecked against the catalog's
    // range, which an 8-bit field couldn't hold: only the unit is reported.
    // The field's own problems still are.
    let bogus = |v: &mut Value| {
        set_mode_packet(v)["entries"][2]["size_bits"] = json!(8);
        limit(
            v,
            json!({ "delay_s": { "unit": "bogus", "range": { "max": 25 } } }),
        );
    };
    assert_one(Code::UnknownUnit, &format!("{at}/unit"), bogus);
    assert_eq!(
        problems(|v| {
            bogus(v);
            set_mode_packet(v)["entries"][2]["unit"] = json!("m");
        }),
        vec![
            (Code::UnknownUnit, format!("{at}/unit")),
            (
                Code::UnitMismatch,
                "/sets/0/commands/1/entries/2/unit".to_string()
            ),
        ]
    );
    assert_eq!(
        messages(|v| limit(v, json!({ "delay_s": { "range": { "min": 4000 } } }))),
        [
            "argument delay_s can be 0 to 3600 in the catalog and at least 4000 here, so no value is both"
        ]
    );
    assert_eq!(
        messages(|v| limit(
            v,
            json!({ "delay_s": { "range": { "max": 7200 }, "default": 5000 } })
        )),
        ["the default here is outside argument delay_s's range in the catalog, 0 to 3600"]
    );
    assert_eq!(
        messages(|v| limit(v, json!({ "delay_s": { "range": { "min": 10 } } }))),
        [
            "argument delay_s's default in the catalog is outside the range here, at least 10; \
             give a default here"
        ]
    );
    // A packet that doesn't encode an argument has nothing to limit.
    assert_one(
        Code::UnmappedArgument,
        "/sets/2/commands/0/arguments/delay_s",
        |v| v["sets"][2]["commands"][0]["arguments"] = json!({ "delay_s": { "default": 0 } }),
    );
}

/// A packet that requires an argument (IR 2.3) never sends a default for
/// it: it gives none of its own, and the catalog's isn't checked against
/// it.
#[test]
fn a_packet_requires_an_argument() {
    let at = "/sets/0/commands/1/arguments/delay_s";
    // The catalog's default, 0, is outside this range, and with the field's
    // offset it would be a raw value of -100, which a uint can't hold. Only
    // a packet that sends it has to take it.
    let offset = |v: &mut Value| {
        let delay = &mut set_mode_packet(v)["entries"][2];
        delay["conversion"]["coefficients"] = json!([10, 0.1]);
        delay["inverse"]["coefficients"] = json!([-100, 10]);
    };
    let range = json!({ "min": 10 });
    assert_eq!(
        problems(|v| {
            offset(v);
            limit(
                v,
                json!({ "delay_s": { "range": range, "required": true } }),
            );
        }),
        vec![]
    );
    assert_one(Code::DefaultValue, &format!("{at}/range"), |v| {
        offset(v);
        limit(v, json!({ "delay_s": { "range": range } }));
    });
    // Its own default would never be sent.
    assert_one(Code::RequiredDefault, &format!("{at}/default"), |v| {
        limit(v, json!({ "delay_s": { "required": true, "default": 5 } }));
    });
    assert_eq!(
        messages(|v| limit(v, json!({ "delay_s": { "required": true, "default": 5 } }))),
        [
            "argument delay_s is required here, so this default would never be sent; give a \
             default or require the argument, not both"
        ]
    );
    // False is the default.
    assert_one(Code::ExplicitDefault, &format!("{at}/required"), |v| {
        limit(v, json!({ "delay_s": { "required": false } }));
    });
    // An argument the catalog gives no default may be required too, which
    // still means something if a later catalog gives it one.
    assert_eq!(
        problems(|v| limit(
            v,
            json!({ "mode": { "states": ["SAFE", "NOMINAL"], "required": true } })
        )),
        vec![]
    );
    // A packet that doesn't encode the argument has nothing to require.
    assert_one(
        Code::UnmappedArgument,
        "/sets/2/commands/0/arguments/delay_s",
        |v| v["sets"][2]["commands"][0]["arguments"] = json!({ "delay_s": { "required": true } }),
    );
    // A unit is what a packet's range and default are in: the argument's
    // own is its default written out here too, and beside states or
    // required alone another (even one MDL doesn't know) has nothing to
    // apply to. Alone, either way, the argument is empty.
    assert_one(Code::ExplicitDefault, &format!("{at}/unit"), |v| {
        limit(v, json!({ "delay_s": { "unit": "s", "required": true } }));
    });
    assert_one(Code::CommandShape, &format!("{at}/unit"), |v| {
        limit(
            v,
            json!({ "delay_s": { "unit": "furlongz", "required": true } }),
        );
    });
    assert_one(Code::CommandShape, &format!("{at}/unit"), |v| {
        limit(v, json!({ "delay_s": { "unit": "ms", "required": true } }));
    });
    assert_eq!(
        messages(|v| limit(v, json!({ "delay_s": { "unit": "ms", "required": true } }))),
        [
            "a packet's unit is the one its range and default are in, and this argument gives \
             neither; omit unit"
        ]
    );
    assert_one(
        Code::CommandShape,
        "/sets/0/commands/1/arguments/mode/unit",
        |v| {
            limit(
                v,
                json!({ "mode": { "unit": "s", "states": ["SAFE", "NOMINAL"] } }),
            )
        },
    );
    assert_one(Code::Empty, at, |v| {
        limit(v, json!({ "delay_s": { "unit": "m" } }))
    });
    assert_one(Code::Empty, at, |v| {
        limit(v, json!({ "delay_s": { "unit": "s" } }))
    });
    // A catalog default with a problem of its own is reported there, and
    // not again at vendor X's field, which never sends it: -1 is no raw
    // value a uint holds.
    assert_one(
        Code::DefaultValue,
        "/catalog/commands/eps.set_mode/arguments/1/default",
        |v| command(v, "eps.set_mode")["arguments"][1]["default"] = json!(-1),
    );
    // Lists that share a count have defaults of one length (§2.5), but for
    // a list the packet requires, whose default it never sends; so too
    // where that list's limits have another problem.
    let disagreeing = |v: &mut Value| {
        with_lists(v);
        let arguments = &mut v["catalog"]["commands"]["nav.burst"]["arguments"];
        arguments[0]["default"] = json!([1, 2]);
        arguments[1]["default"] = json!([1, 2, 3]);
    };
    assert_one(
        Code::DefaultValue,
        &format!("{BURST}/entries/3"),
        disagreeing,
    );
    assert_eq!(
        problems(|v| {
            disagreeing(v);
            burst(v)["arguments"] = json!({ "weights": { "required": true } });
        }),
        vec![]
    );
    assert_one(
        Code::CommandShape,
        &format!("{BURST}/arguments/weights/unit"),
        |v| {
            disagreeing(v);
            burst(v)["arguments"] = json!({ "weights": { "required": true, "unit": "s" } });
        },
    );
}

#[test]
fn a_packet_accepts_some_of_an_enums_states() {
    let at = "/sets/0/commands/1/arguments/mode";
    // The catalog's eps.set_mode has a PAYLOAD mode, which vendor X's field
    // gives no raw value: it's refused unless the packet leaves PAYLOAD out
    // of the states it accepts (IR 2.3), as the kitchen sink does.
    assert_one(
        Code::CanonicalType,
        "/sets/0/commands/1/entries/1/conversion",
        unlimited,
    );
    let accepted =
        |states: Value| move |v: &mut Value| limit(v, json!({ "mode": { "states": states } }));
    assert_eq!(problems(accepted(json!(["SAFE", "NOMINAL"]))), vec![]);
    // A field may give a raw value to a state the packet doesn't accept,
    // as legacy_v1's does to PAYLOAD.
    assert_eq!(problems(accepted(json!(["SAFE"]))), vec![]);
    // Every state it accepts needs one.
    assert_eq!(
        messages(|v| {
            accepted(json!(["SAFE", "NOMINAL"]))(v);
            set_mode_packet(v)["entries"][1]["conversion"]["states"] =
                json!([{ "raw": 0, "name": "SAFE" }]);
        }),
        [
            "argument mode's state \"NOMINAL\" has no raw value here, so it couldn't be sent; give \
          it one, or list the states this packet accepts without it (states, IR 2.3)"
        ]
    );
    // The list: of the catalog's states, at least one, each once, in the
    // catalog's order.
    assert_eq!(
        messages(accepted(json!(["SAFE", "NOMNAL"]))),
        ["argument mode has no state \"NOMNAL\"; did you mean NOMINAL?"]
    );
    assert_one(
        Code::UnknownState,
        &format!("{at}/states/1"),
        accepted(json!(["SAFE", "NOMNAL"])),
    );
    assert_one(Code::Empty, &format!("{at}/states"), accepted(json!([])));
    assert_one(
        Code::DuplicateName,
        &format!("{at}/states/1"),
        accepted(json!(["SAFE", "SAFE"])),
    );
    assert_one(
        Code::NotSorted,
        &format!("{at}/states/1"),
        accepted(json!(["NOMINAL", "SAFE"])),
    );
    // A list out of order still says which states it accepts, so the
    // field is checked against them too: it has no raw value for PAYLOAD.
    assert_eq!(
        messages(accepted(json!(["PAYLOAD", "SAFE", "NOMINAL"]))),
        [
            "states are listed in the catalog's order, where \"SAFE\" comes before \
             \"PAYLOAD\", so one set of states has one spelling",
            "states are listed in the catalog's order, where \"NOMINAL\" comes before \
             \"PAYLOAD\", so one set of states has one spelling",
            "argument mode's state \"PAYLOAD\" has no raw value here, so it couldn't be sent; \
             give it one, or list the states this packet accepts without it (states, IR 2.3)"
        ]
    );
    // One that doesn't (a misspelt state) leaves the field unchecked
    // against the catalog's, which would only echo it: vendor X's field has
    // no raw value for PAYLOAD, and isn't asked for one.
    assert_one(Code::UnknownState, &format!("{at}/states/1"), |v| {
        accepted(json!(["SAFE", "NOMNAL"]))(v);
        set_mode_packet(v)["entries"][1]["conversion"]["states"] =
            json!([{ "raw": 0, "name": "SAFE" }]);
    });
    assert_one(
        Code::ParamShape,
        "/sets/0/commands/1/arguments/delay_s/states",
        |v| limit(v, json!({ "delay_s": { "states": ["SAFE"] } })),
    );
    // Other problems in its limits leave the states it accepts known, so
    // its field is still checked against them, and against every state
    // without them (as IR 2.2 definitions were).
    let bad_default = |v: &mut Value| {
        limit(
            v,
            json!({ "mode": { "states": ["SAFE", "NOMINAL"], "default": "BOGUS" } }),
        );
        set_mode_packet(v)["entries"][1]["conversion"]["states"] =
            json!([{ "raw": 0, "name": "SAFE" }]);
    };
    assert_eq!(
        problems(bad_default),
        vec![
            (Code::DefaultValue, format!("{at}/default")),
            (
                Code::CanonicalType,
                "/sets/0/commands/1/entries/1/conversion".to_string()
            ),
        ]
    );
    assert_eq!(
        problems(|v| {
            unlimited(v);
            limit(v, json!({ "mode": { "default": "BOGUS" } }));
        }),
        vec![
            (Code::DefaultValue, format!("{at}/default")),
            (
                Code::CanonicalType,
                "/sets/0/commands/1/entries/1/conversion".to_string()
            ),
        ]
    );
    // A catalog enum with no states is reported there, and the states a
    // packet accepts of it aren't each refused as well.
    assert_eq!(
        problems(|v| command(v, "eps.set_mode")["arguments"][0]["states"] = json!([])),
        vec![(
            Code::Empty,
            "/catalog/commands/eps.set_mode/arguments/0/states".to_string()
        )]
    );
    // The default the packet sends is one it accepts: its own, or the
    // catalog's when it gives none.
    assert_one(Code::DefaultValue, &format!("{at}/default"), |v| {
        limit(
            v,
            json!({ "mode": { "states": ["SAFE"], "default": "NOMINAL" } }),
        );
    });
    assert_eq!(
        problems(|v| limit(
            v,
            json!({ "mode": { "states": ["SAFE"], "default": "SAFE" } })
        )),
        vec![]
    );
    let cataloged = |v: &mut Value| {
        command(v, "eps.set_mode")["arguments"][0]["default"] = json!("SAFE");
        limit(v, json!({ "mode": { "states": ["NOMINAL"] } }));
    };
    assert_one(Code::DefaultValue, &format!("{at}/states"), cataloged);
    assert_eq!(
        messages(cataloged),
        [
            "argument mode's default in the catalog, \"SAFE\", isn't one of the states here; \
             give a default here"
        ]
    );
}

#[test]
fn a_packet_narrowed_to_what_its_field_holds_encodes_the_argument() {
    // An 8-bit field at 0.1 s a count holds 0 to 25.5 s, less than the
    // catalog's 0 to 3600.
    let narrow_field = |v: &mut Value| {
        set_mode_packet(v)["entries"][2]["size_bits"] = json!(8);
    };
    assert_one(
        Code::ValueRange,
        "/sets/0/commands/1/entries/2/argument",
        narrow_field,
    );
    assert_eq!(
        problems(|v| {
            narrow_field(v);
            limit(v, json!({ "delay_s": { "range": { "max": 25 } } }));
        }),
        vec![]
    );
}

#[test]
fn catalog_commands_are_well_formed() {
    assert_one(
        Code::ParamShape,
        "/catalog/commands/nav.point/arguments/0/type",
        |v| {
            *command(v, "nav.point") =
                json!({ "arguments": [{ "name": "target", "type": "vec3" }] });
        },
    );
    assert_one(Code::InvalidName, "/catalog/commands/Point", |v| {
        *command(v, "Point") = json!({});
    });
    assert_one(Code::DuplicateName, "/catalog/commands/eps.mode", |v| {
        *command(v, "eps.mode") = json!({});
    });
    assert_one(
        Code::DuplicateName,
        "/catalog/commands/eps.load_table/arguments/2/name",
        |v| {
            command(v, "eps.load_table")["arguments"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "name": "slot", "type": "u64", "default": 1 }));
        },
    );
}

#[test]
fn argument_ranges_and_defaults_fit_their_argument() {
    let delay = "/catalog/commands/eps.set_mode/arguments/1";
    let range = |v: &mut Value, r: Value| command(v, "eps.set_mode")["arguments"][1]["range"] = r;
    assert_one(Code::LimitsOrder, &format!("{delay}/range"), |v| {
        range(v, json!({ "min": 10, "max": 1 }))
    });
    assert_one(Code::Empty, &format!("{delay}/range"), |v| {
        range(v, json!({}))
    });
    assert_one(
        Code::ValueRange,
        "/catalog/commands/eps.load_table/arguments/1/range/max",
        |v| command(v, "eps.load_table")["arguments"][1]["range"]["max"] = json!(7.5),
    );
    assert_one(
        Code::ParamShape,
        "/catalog/commands/eps.set_mode/arguments/0/range",
        |v| command(v, "eps.set_mode")["arguments"][0]["range"] = json!({ "max": 1 }),
    );

    let default = |v: &mut Value, argument: usize, value: Value| {
        command(v, "eps.set_mode")["arguments"][argument]["default"] = value;
    };
    for bad in [json!("fast"), json!(5000), json!(true)] {
        assert_one(Code::DefaultValue, &format!("{delay}/default"), |v| {
            default(v, 1, bad.clone())
        });
    }
    assert_one(
        Code::DefaultValue,
        "/catalog/commands/eps.set_mode/arguments/0/default",
        |v| default(v, 0, json!("OFF")),
    );
    assert_eq!(problems(|v| default(v, 0, json!("SAFE"))), vec![]);
    assert_eq!(problems(|v| default(v, 1, json!(0.5))), vec![]);
    let slot = "/catalog/commands/eps.load_table/arguments/1/default";
    assert_one(Code::DefaultValue, slot, |v| {
        command(v, "eps.load_table")["arguments"][1]["default"] = json!(-1)
    });
    let table = "/catalog/commands/eps.load_table/arguments/0/default";
    assert_one(Code::DefaultValue, table, |v| {
        command(v, "eps.load_table")["arguments"][0]["default"] = json!("0G")
    });
    assert_eq!(
        problems(|v| command(v, "eps.load_table")["arguments"][0]["default"] = json!("0a1b")),
        vec![]
    );
}

/// A range's ends are values of its argument's type, written as defaults
/// are: an integer argument's past ±(2^53 - 1) are decimal strings, and
/// every comparison with them is exact. sink.mark's stamp is a u64 from 1
/// to 2^60 - 1, which only a string writes.
#[test]
fn an_integer_arguments_range_ends_are_exact() {
    let stamp = "/catalog/commands/sink.mark/arguments/0";
    let range = |v: &mut Value, end: &str, value: Value| {
        command(v, "sink.mark")["arguments"][0]["range"][end] = value;
    };
    assert_eq!(problems(|_| {}), vec![]);
    for (value, code) in [
        // Past ±(2^53 - 1) as a number, which some readers would change.
        (json!(9_007_199_254_740_993_i64), Code::UnsafeInteger),
        // A whole double past i64, which only a string writes exactly.
        (json!(1e19), Code::UnsafeInteger),
        // Within ±(2^53 - 1), a number.
        (json!("42"), Code::IntegerAsString),
        (json!("042"), Code::ValueRange),
        (json!(7.5), Code::ValueRange),
        (json!(true), Code::ValueRange),
    ] {
        assert_one(code, &format!("{stamp}/range/max"), |v| {
            range(v, "max", value.clone())
        });
    }
    // An end is a value of the type, as a default is.
    for (ty, end, value) in [
        ("u64", "min", json!(-5)),
        ("u64", "max", json!("99999999999999999999")),
        ("i64", "max", json!("18446744073709551615")),
        ("i64", "min", json!("-99999999999999999999")),
    ] {
        assert_one(Code::ValueRange, &format!("{stamp}/range/{end}"), |v| {
            command(v, "sink.mark")["arguments"][0]["type"] = json!(ty);
            range(v, end, value.clone());
        });
    }
    // 2^60 and 2^60 - 1 are the same double, but not the same integer.
    assert_one(Code::LimitsOrder, &format!("{stamp}/range"), |v| {
        range(v, "min", json!("1152921504606846976"));
    });
    assert_one(Code::DefaultValue, &format!("{stamp}/default"), |v| {
        command(v, "sink.mark")["arguments"][0]["default"] = json!("1152921504606846976");
    });
    assert_eq!(
        problems(|v| {
            command(v, "sink.mark")["arguments"][0]["default"] = json!("1152921504606846975");
        }),
        vec![]
    );
    // An f64 argument's ends are numbers.
    let gain = "/catalog/commands/sink.configure/arguments/1/range/max";
    assert_one(Code::ValueRange, gain, |v| {
        command(v, "sink.configure")["arguments"][1]["range"]["max"] = json!("4");
    });
}

#[test]
fn a_whole_number_past_i64_is_an_f64_default_and_not_an_integer_one() {
    // gain is binary32, which holds 1e21.
    assert_eq!(
        problems(|v| {
            let gain = &mut command(v, "sink.configure")["arguments"][1];
            gain["range"]["max"] = json!(1e22);
            gain["default"] = json!(1e21);
        }),
        vec![]
    );
    // An integer argument's wide values are strings.
    let slot = "/catalog/commands/eps.load_table/arguments/1/default";
    let wide = |v: &mut Value| {
        command(v, "eps.load_table")["arguments"][1]["default"] =
            json!(10_000_000_000_000_000_000_u64);
    };
    assert_one(Code::UnsafeInteger, slot, wide);
    assert_eq!(
        messages(wide),
        [
            "default 10000000000000000000 is outside ±(2^53 - 1), so some JSON readers would \
          change it; write it as a decimal string"
        ]
    );
}

#[test]
fn every_command_field_gets_its_value_from_one_place() {
    let field = |index: usize| format!("/sets/0/commands/1/entries/{index}");
    assert_one(Code::NoValue, &field(0), |v| {
        set_mode_packet(v)["entries"][0]
            .as_object_mut()
            .unwrap()
            .remove("value");
    });
    assert_one(Code::CommandShape, &field(2), |v| {
        set_mode_packet(v)["entries"][2]["value"] = json!(5);
    });
    assert_one(
        Code::UnknownArgument,
        &format!("{}/argument", field(1)),
        |v| {
            set_mode_packet(v)["entries"][1]["argument"] = json!("nope");
            set_mode_packet(v)["entries"].as_array_mut().unwrap().push(
                json!({ "kind": "field", "name": "mode2", "type": "uint", "size_bits": 8,
                          "argument": "mode",
                          "conversion": { "kind": "states",
                                          "states": [{ "raw": 0, "name": "SAFE" },
                                                     { "raw": 1, "name": "NOMINAL" }] } }),
            );
        },
    );
    assert_one(
        Code::DuplicateMapping,
        // After the packet's checksum, at 3.
        &format!("{}/argument", field(4)),
        |v| {
            set_mode_packet(v)["entries"].as_array_mut().unwrap().push(
                json!({ "kind": "field", "name": "mode2", "type": "uint", "size_bits": 8,
                          "argument": "mode",
                          "conversion": { "kind": "states",
                                          "states": [{ "raw": 0, "name": "SAFE" },
                                                     { "raw": 1, "name": "NOMINAL" }] } }),
            );
        },
    );
    assert_one(
        Code::UnmappedArgument,
        "/sets/0/commands/1/canonical",
        |v| {
            unlimited(v);
            set_mode_packet(v)["entries"]
                .as_array_mut()
                .unwrap()
                .remove(1);
        },
    );
    // An argument with a default may be left out, as by a layout from
    // before the argument existed; the encoder then sends only its default.
    assert_eq!(
        problems(|v| {
            set_mode_packet(v)["entries"].as_array_mut().unwrap().pop();
        }),
        vec![]
    );
    assert_one(Code::UnknownCommand, "/sets/0/commands/1/canonical", |v| {
        set_mode_packet(v)["canonical"] = json!("eps.reboot");
    });
    assert_eq!(
        messages(|v| set_mode_packet(v)["canonical"] = json!("eps.reboot")),
        ["the catalog has no command eps.reboot"]
    );
    assert_eq!(
        messages(|v| set_mode_packet(v)["canonical"] = json!("eps.set_mdoe")),
        ["the catalog has no command eps.set_mdoe; did you mean eps.set_mode?"]
    );
    assert_one(Code::ValueRange, &format!("{}/value", field(0)), |v| {
        set_mode_packet(v)["entries"][0]["value"] = json!(300);
    });
    assert_one(
        Code::ReferenceType,
        "/sets/1/commands/0/entries/0/value",
        |v| v["sets"][1]["commands"][0]["entries"][0]["value"] = json!(1),
    );
    assert_one(
        Code::UnknownMetadata,
        "/sets/0/commands/1/metadata/sysid",
        |v| {
            set_mode_packet(v)["metadata"]["sysid"] = json!(1);
        },
    );
}

#[test]
fn an_argument_fits_the_field_that_encodes_it() {
    let delay = "/sets/0/commands/1/entries/2";
    assert_one(Code::ConversionType, &format!("{delay}/conversion"), |v| {
        set_mode_packet(v)["entries"][2]
            .as_object_mut()
            .unwrap()
            .remove("inverse");
    });
    assert_one(Code::ConversionType, &format!("{delay}/inverse"), |v| {
        set_mode_packet(v)["entries"][2]["conversion"] =
            json!({ "kind": "linear", "scale": 0.1, "offset": 0.0 });
    });
    // Seconds convert to minutes (3600 s is 60 min, raw 600, which fits);
    // into milliseconds they'd be past the u16; seconds and metres don't
    // convert at all.
    assert_eq!(
        problems(|v| set_mode_packet(v)["entries"][2]["unit"] = json!("min")),
        vec![]
    );
    assert_one(Code::ValueRange, &format!("{delay}/argument"), |v| {
        set_mode_packet(v)["entries"][2]["unit"] = json!("ms");
    });
    assert_one(Code::UnitMismatch, &format!("{delay}/unit"), |v| {
        set_mode_packet(v)["entries"][2]["unit"] = json!("m");
    });
    assert_one(
        Code::CanonicalType,
        "/sets/0/commands/1/entries/1/argument",
        |v| {
            let mode = &mut set_mode_packet(v)["entries"][1];
            mode["type"] = json!("float");
            mode["size_bits"] = json!(32);
            mode.as_object_mut().unwrap().remove("conversion");
        },
    );
    assert_one(
        Code::CanonicalType,
        "/sets/0/commands/1/entries/1/conversion/states/1",
        |v| {
            set_mode_packet(v)["entries"][1]["conversion"]["states"][1]["name"] = json!("ON");
        },
    );
}

#[test]
fn command_packets_and_telemetry_keep_to_their_own_keys() {
    // An array in a command packet encodes a list argument.
    assert_one(Code::NoValue, "/sets/0/commands/1/entries/4", |v| {
        set_mode_packet(v)["entries"].as_array_mut().unwrap().push(
            json!({ "kind": "array", "name": "pad",
                          "count": { "kind": "fixed", "count": 1 },
                          "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } }),
        );
    });
    // Each is one mistake with one diagnostic, though the shared field
    // checks would otherwise look at these keys too.
    for (key, value) in [
        ("canonical", json!("eps.mode")),
        ("canonical", json!("no.such")),
        ("invalid", json!([255])),
        ("invalid", json!([999])),
    ] {
        assert_one(
            Code::CommandShape,
            &format!("/sets/0/commands/1/entries/0/{key}"),
            |v| set_mode_packet(v)["entries"][0][key] = value.clone(),
        );
    }
    assert_one(Code::CommandOnly, &entry(0, "/value"), |v| {
        hk(v)["entries"][0]["value"] = json!(1);
    });
    assert_one(Code::CommandOnly, &entry(0, "/argument"), |v| {
        hk(v)["entries"][0]["argument"] = json!("mode");
    });
}

/// vendor_j_v1's SET_MODE, a JSON command packet: `op` a constant, `mode`
/// an argument with no default, `delay` one with the packet's default.
fn json_set_mode(v: &mut Value) -> &mut Value {
    &mut v["sets"][1]["commands"][0]
}

#[test]
fn a_json_command_field_that_holds_an_argument_with_a_default_may_be_optional() {
    let at = |entry: usize| format!("/sets/1/commands/0/entries/{entry}/optional");
    let without = |v: &mut Value| {
        json_set_mode(v)["entries"][2]
            .as_object_mut()
            .unwrap()
            .remove("optional");
    };
    // The fixture's delay is optional, on the packet's own default; the
    // catalog's serves as well.
    assert_eq!(
        json_set_mode(&mut fixture())["entries"][2]["optional"],
        true
    );
    assert_eq!(problems(|_| {}), vec![]);
    assert_eq!(
        problems(|v| {
            json_set_mode(v)
                .as_object_mut()
                .unwrap()
                .remove("arguments");
        }),
        vec![]
    );
    // True is the only spelling.
    assert_one(Code::ExplicitDefault, &at(2), |v| {
        json_set_mode(v)["entries"][2]["optional"] = json!(false);
    });
    // A constant identifies the packet, so it's always there.
    assert_one(Code::CommandShape, &at(0), |v| {
        json_set_mode(v)["entries"][0]["optional"] = json!(true);
    });
    assert_eq!(
        messages(|v| json_set_mode(v)["entries"][0]["optional"] = json!(true)),
        [
            "optional leaves out the member of an argument a request leaves out; a field that \
             holds a value, the target or a link value is always written"
        ]
    );
    // A missing member means the default, so there is one.
    assert_one(Code::CommandShape, &at(1), |v| {
        json_set_mode(v)["entries"][1]["optional"] = json!(true);
    });
    assert_eq!(
        messages(|v| json_set_mode(v)["entries"][1]["optional"] = json!(true)),
        [
            "argument mode has no default, so every request gives it and its member is always \
             written; a missing member means the argument's default"
        ]
    );
    // A packet that requires the argument sends no default, the catalog's
    // included.
    assert_one(Code::CommandShape, &at(2), |v| {
        json_set_mode(v)["arguments"] = json!({ "delay_s": { "required": true } });
    });
    assert_eq!(
        messages(|v| json_set_mode(v)["arguments"] = json!({ "delay_s": { "required": true } })),
        [
            "the set requires argument delay_s, so every request gives it and its member is \
             always written; optional is for an argument a request may leave out"
        ]
    );
    // An argument whose limits have problems is reported there, once.
    assert_one(
        Code::DefaultValue,
        "/sets/1/commands/0/arguments/delay_s/default",
        |v| json_set_mode(v)["arguments"]["delay_s"]["default"] = json!(11),
    );
    assert_one(
        Code::RequiredDefault,
        "/sets/1/commands/0/arguments/delay_s/default",
        |v| json_set_mode(v)["arguments"]["delay_s"]["required"] = json!(true),
    );
    // A binary packet's fields are always written, whatever they hold.
    for entry in 0..3 {
        assert_one(
            Code::WrongEncoding,
            &format!("/sets/0/commands/1/entries/{entry}/optional"),
            |v| {
                without(v);
                set_mode_packet(v)["entries"][entry]["optional"] = json!(true);
            },
        );
    }
    // An array is always written, and so is each field of its records.
    assert_one(
        Code::CommandShape,
        "/sets/5/commands/0/entries/6/optional",
        |v| v["sets"][5]["commands"][0]["entries"][6]["optional"] = json!(true),
    );
    let record = problems(|v| {
        with_lists(v);
        set_x(v)["types"]["waypoint"]["entries"][1]["optional"] = json!(true);
    });
    assert!(
        record.contains(&(Code::CommandShape, format!("{WAYPOINT}/entries/1/optional"))),
        "{record:?}"
    );
}

#[test]
fn an_optional_command_field_needs_ir_2_7() {
    let read = |value: &Value| crate::read::read_bundle(&serde_json::to_vec(value).unwrap());
    let mut value = fixture();
    assert!(read(&value).is_ok());
    value["mdl_version"] = json!("2.6");
    match read(&value) {
        Err(crate::read::ReadError::FeatureVersion { path, feature, .. }) => {
            assert_eq!(
                (path.as_str(), feature),
                ("/sets/1/commands/0/entries/2/optional", "optional")
            );
        }
        other => panic!("{other:?}"),
    }
    // Telemetry's entries have been optional since 2.0, and the fixture
    // has one: without the command's, without SERIAL, whose key is a
    // typed integer, and without sink_ver_wide, whose version is one (IR
    // 2.7 too), 2.6 reads it.
    json_set_mode(&mut value)["entries"][2]
        .as_object_mut()
        .unwrap()
        .remove("optional");
    let packets = value["sets"][6]["packets"].as_array_mut().unwrap();
    assert_eq!(packets.pop().unwrap()["name"], "SERIAL");
    let sets = value["sets"].as_array_mut().unwrap();
    assert_eq!(sets.remove(10)["name"], "sink_ver_wide");
    assert!(read(&value).is_ok());
}

fn load_table_packet(v: &mut Value) -> &mut Value {
    &mut set_x(v)["commands"][0]
}

#[test]
fn every_command_packet_encodes_one_way() {
    assert_one(
        Code::DuplicateMapping,
        "/sets/0/commands/2/canonical",
        |v| {
            let mut copy = set_mode_packet(v).clone();
            copy["name"] = json!("SET_MODE_AGAIN");
            set_x(v)["commands"].as_array_mut().unwrap().push(copy);
        },
    );
    assert_one(
        Code::CommandShape,
        "/sets/0/commands/1/entries/1/when",
        |v| {
            set_mode_packet(v)["entries"][1]["when"] =
                json!({ "kind": "compare", "field": "opcode", "op": "eq", "value": 26 });
        },
    );
    assert_one(
        Code::ConversionType,
        "/sets/0/commands/1/entries/2/conversion/scale",
        |v| {
            let delay = &mut set_mode_packet(v)["entries"][2];
            delay["conversion"] = json!({ "kind": "linear", "scale": 0.0, "offset": 0.0 });
            delay.as_object_mut().unwrap().remove("inverse");
        },
    );
    assert_one(
        Code::DuplicateValue,
        "/sets/0/commands/1/entries/1/conversion/states/2",
        |v| {
            set_mode_packet(v)["entries"][1]["conversion"]["states"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "raw": 2, "name": "SAFE" }));
        },
    );
    // Two data fields can't share one length field.
    assert_one(
        Code::CommandShape,
        "/sets/0/commands/0/entries/5/length/field",
        |v| {
            command(v, "eps.load_table")["arguments"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "name": "extra", "type": "bytes", "default": "" }));
            load_table_packet(v)["entries"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "kind": "field", "name": "extra", "type": "bytes",
                              "length": { "kind": "field", "field": "len" },
                              "argument": "extra" }));
        },
    );
}

/// Vendor X's and legacy_v1's SET_MODE accepting every state of
/// eps.set_mode's mode, not only SAFE and NOMINAL, as the kitchen sink has
/// them.
fn every_packet_accepts_every_mode(v: &mut Value) {
    for set in [0, 2] {
        if let Some(packet) = v["sets"][set]["commands"]
            .as_array_mut()
            .and_then(|commands| commands.iter_mut().find(|c| c["name"] == "SET_MODE"))
            .and_then(Value::as_object_mut)
        {
            packet.remove("arguments");
        }
    }
}

#[test]
fn a_set_encodes_every_value_the_catalog_allows() {
    let science = |v: &mut Value| {
        command(v, "eps.set_mode")["arguments"][0]["states"] =
            json!(["SAFE", "NOMINAL", "PAYLOAD", "SCIENCE"]);
    };
    // Every set that encodes the command is told, once for each state its
    // field can't send: vendor X's has neither PAYLOAD nor SCIENCE, and
    // legacy_v1's has PAYLOAD.
    assert_eq!(
        messages(|v| {
            every_packet_accepts_every_mode(v);
            science(v);
        }),
        [
            "argument mode's state \"PAYLOAD\" has no raw value here, so it couldn't be sent; give \
             it one, or list the states this packet accepts without it (states, IR 2.3)",
            "argument mode's state \"SCIENCE\" has no raw value here, so it couldn't be sent; give \
             it one, or list the states this packet accepts without it (states, IR 2.3)",
            "argument mode's state \"SCIENCE\" has no raw value here, so it couldn't be sent; give \
             it one, or list the states this packet accepts without it (states, IR 2.3)",
        ]
    );
    assert_eq!(
        problems(|v| {
            every_packet_accepts_every_mode(v);
            science(v);
        })
        .into_iter()
        .map(|(_, path)| path)
        .collect::<Vec<_>>(),
        [
            "/sets/0/commands/1/entries/1/conversion",
            "/sets/0/commands/1/entries/1/conversion",
            "/sets/2/commands/0/entries/0/conversion",
        ]
    );
    // But not one whose packet doesn't accept the new state (IR 2.3).
    assert_eq!(problems(science), vec![]);
    let slot = "/sets/0/commands/0/entries/1/argument";
    assert_one(Code::ValueRange, slot, |v| {
        command(v, "eps.load_table")["arguments"][1]["range"]["max"] = json!(1000);
    });
    // Without a range an argument promises every value of its type.
    assert_one(Code::ValueRange, slot, |v| {
        command(v, "eps.load_table")["arguments"][1]
            .as_object_mut()
            .unwrap()
            .remove("range");
    });
    // A linear conversion maps the range: 0 to 7 at 0.5 per count is raw
    // 0 to 14, which fits.
    assert_eq!(
        problems(|v| {
            load_table_packet(v)["entries"][1]["conversion"] =
                json!({ "kind": "linear", "scale": 0.5, "offset": 0.0 });
            let slot = &mut command(v, "eps.load_table")["arguments"][1];
            slot["type"] = json!("f64");
            slot["range"]["min"] = json!(0);
        }),
        vec![]
    );
}

#[test]
fn a_new_argument_with_a_default_keeps_sets_valid() {
    assert_eq!(
        problems(|v| {
            command(v, "eps.load_table")["arguments"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "name": "verify", "type": "bool", "default": false }));
        }),
        vec![]
    );
}

fn legacy_set_mode(v: &mut Value) -> &mut Value {
    &mut v["sets"][2]["commands"][0]
}

fn target_field(ty: &str) -> Value {
    let mut field = json!({ "kind": "field", "name": "target", "type": ty, "target": true });
    match ty {
        "string" => {}
        "float" => field["size_bits"] = json!(32),
        _ => field["size_bits"] = json!(8),
    }
    field
}

/// The legacy SET_MODE's target field (entries/1), replaced.
fn insert_target(v: &mut Value, field: Value) {
    legacy_set_mode(v)["entries"][1] = field;
}

#[test]
fn a_command_field_may_hold_the_targets_native_id() {
    assert_eq!(problems(|v| insert_target(v, target_field("uint"))), vec![]);
    // In a JSON payload too, as text.
    assert_eq!(
        problems(|v| {
            v["sets"][1]["commands"][0]["entries"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "kind": "field", "name": "device", "type": "string",
                              "pointer": "/device", "target": true }));
        }),
        vec![]
    );
}

#[test]
fn a_target_field_holds_the_id_as_it_is() {
    let at = |rest: &str| format!("/sets/2/commands/0/entries/1{rest}");
    assert_one(Code::CommandShape, &at("/target"), |v| {
        insert_target(v, target_field("float"));
    });
    assert_one(Code::CommandShape, &at("/conversion"), |v| {
        let mut field = target_field("uint");
        field["conversion"] = json!({ "kind": "linear", "scale": 2.0, "offset": 0.0 });
        insert_target(v, field);
    });
    assert_one(Code::CommandShape, &at("/unit"), |v| {
        let mut field = target_field("uint");
        field["unit"] = json!("{count}");
        insert_target(v, field);
    });
    assert_one(Code::CommandShape, &at(""), |v| {
        let mut field = target_field("uint");
        field["value"] = json!(1);
        insert_target(v, field);
    });
    // false is the default, and the field still needs a value.
    assert_eq!(
        problems(|v| {
            let mut field = target_field("uint");
            field["target"] = json!(false);
            insert_target(v, field);
        }),
        vec![
            (Code::NoValue, at("")),
            (Code::ExplicitDefault, at("/target")),
        ]
    );
    assert_one(
        Code::CommandOnly,
        "/sets/2/packets/0/entries/0/target",
        |v| {
            v["sets"][2]["packets"][0]["entries"][0]["target"] = json!(true);
        },
    );
}

#[test]
fn a_command_packet_holds_the_target_once() {
    // A second id could disagree with the first, and decoding would have
    // to pick one.
    assert_one(
        Code::CommandShape,
        "/sets/2/commands/0/entries/2/target",
        |v| {
            legacy_set_mode(v)["entries"]
                .as_array_mut()
                .unwrap()
                .insert(0, target_field("uint"));
        },
    );
}

fn link_field(ty: &str, link: &str) -> Value {
    let mut field = json!({ "kind": "field", "name": "seq", "type": ty, "link": link });
    match ty {
        "string" | "bytes" => field["length"] = json!({ "kind": "fixed", "bytes": 2 }),
        "float" => field["size_bits"] = json!(32),
        "bool" => field["size_bits"] = json!(1),
        _ => field["size_bits"] = json!(16),
    }
    field
}

/// The legacy family declaring link values, and the legacy SET_MODE with
/// `field` before its checksums (entries/2).
fn insert_link(v: &mut Value, field: Value) {
    v["families"][2]["link"] = json!(["frame", "seq"]);
    legacy_set_mode(v)["entries"]
        .as_array_mut()
        .unwrap()
        .insert(2, field);
}

#[test]
fn a_command_field_may_hold_a_value_its_link_supplies() {
    for ty in ["uint", "int", "bool", "float", "string", "bytes"] {
        assert_eq!(
            problems(|v| {
                insert_link(v, link_field(ty, "seq"));
                // The checksums after it start on a byte.
                if ty == "bool" {
                    legacy_set_mode(v)["entries"]
                        .as_array_mut()
                        .unwrap()
                        .insert(3, json!({ "kind": "padding", "size_bits": 7 }));
                }
            }),
            vec![],
            "a {ty} field"
        );
    }
    // A family may declare values no packet uses.
    assert_eq!(
        problems(|v| v["families"][2]["link"] = json!(["seq"])),
        vec![]
    );
    // In a JSON payload too.
    assert_eq!(
        problems(|v| {
            v["families"][1]["link"] = json!(["seq"]);
            v["sets"][1]["commands"][0]["entries"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "kind": "field", "name": "seq", "type": "uint",
                              "pointer": "/seq", "link": "seq" }));
        }),
        vec![]
    );
}

#[test]
fn a_family_lists_its_link_values_as_its_metadata() {
    assert_one(Code::InvalidName, "/families/2/link/0", |v| {
        v["families"][2]["link"] = json!(["Seq"]);
    });
    assert_one(Code::DuplicateValue, "/families/2/link/1", |v| {
        v["families"][2]["link"] = json!(["seq", "seq"]);
    });
    assert_one(Code::NotSorted, "/families/2/link/1", |v| {
        v["families"][2]["link"] = json!(["seq", "frame"]);
    });
}

#[test]
fn a_link_field_names_a_value_its_family_declares_once() {
    let at = "/sets/2/commands/0/entries/2/link";
    assert_one(Code::UnknownLink, at, |v| {
        insert_link(v, link_field("uint", "seqs"));
    });
    let mut value = fixture();
    insert_link(&mut value, link_field("uint", "seqs"));
    let found = validate(bundle(value)).unwrap_err();
    let messages: Vec<&str> = found.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(
        messages,
        [
            "family legacy doesn't declare link value seqs; list it in the family's link; did you \
          mean seq?"
        ]
    );
    // A family that declares none.
    assert_one(Code::UnknownLink, at, |v| {
        insert_link(v, link_field("uint", "seq"));
        v["families"][2].as_object_mut().unwrap().remove("link");
    });
    // A second field could hold a copy that disagrees with the first.
    assert_one(
        Code::CommandShape,
        "/sets/2/commands/0/entries/3/link",
        |v| {
            insert_link(v, link_field("uint", "seq"));
            let mut copy = link_field("uint", "seq");
            copy["name"] = json!("seq_again");
            legacy_set_mode(v)["entries"]
                .as_array_mut()
                .unwrap()
                .insert(3, copy);
        },
    );
}

#[test]
fn a_link_field_holds_its_raw_value_alone_at_the_top_of_a_command_packet() {
    let at = |rest: &str| format!("/sets/2/commands/0/entries/2{rest}");
    assert_one(Code::CommandShape, &at(""), |v| {
        let mut field = link_field("uint", "seq");
        field["value"] = json!(1);
        insert_link(v, field);
    });
    assert_one(Code::CommandShape, &at("/conversion"), |v| {
        let mut field = link_field("uint", "seq");
        field["conversion"] = json!({ "kind": "linear", "scale": 2.0, "offset": 0.0 });
        insert_link(v, field);
    });
    assert_one(Code::CommandShape, &at("/unit"), |v| {
        let mut field = link_field("uint", "seq");
        field["unit"] = json!("{count}");
        insert_link(v, field);
    });
    // A length field takes its value from what it measures.
    assert_one(Code::CommandShape, "/sets/0/commands/0/entries/2", |v| {
        v["families"][0]["link"] = json!(["seq"]);
        load_table_packet(v)["entries"][2]["link"] = json!("seq");
    });
    // Not in each record of an array.
    assert_one(
        Code::CommandShape,
        &format!("{WAYPOINT}/entries/0/link"),
        |v| {
            with_lists(v);
            v["families"][0]["link"] = json!(["seq"]);
            let kind = &mut set_x(v)["types"]["waypoint"]["entries"][0];
            kind.as_object_mut().unwrap().remove("value");
            kind["link"] = json!("seq");
        },
    );
    // Telemetry takes a raw value for any entry (encoding.md §9.2).
    assert_one(Code::CommandOnly, "/sets/2/packets/0/entries/0/link", |v| {
        v["families"][2]["link"] = json!(["seq"]);
        v["sets"][2]["packets"][0]["entries"][0]["link"] = json!("seq");
    });
}

#[test]
fn a_sets_command_packets_can_be_told_apart() {
    // LOAD_TABLE's opcode is 3, and both have apid 300.
    assert_one(Code::AmbiguousIdentify, "/sets/0/commands/1", |v| {
        set_mode_packet(v)["entries"][0]["value"] = json!(3);
    });
    // Constants compare as the bits they write: int8 -1 is 0xFF, which
    // differs from 3 and equals uint8 255.
    let opcode_minus_one = |v: &mut Value| {
        set_mode_packet(v)["entries"][0]["type"] = json!("int");
        set_mode_packet(v)["entries"][0]["value"] = json!(-1);
    };
    assert_eq!(problems(opcode_minus_one), vec![]);
    assert_one(Code::AmbiguousIdentify, "/sets/0/commands/1", |v| {
        opcode_minus_one(v);
        load_table_packet(v)["entries"][0]["value"] = json!(255);
    });
    // Metadata tells them apart as well as a field does.
    assert_eq!(
        problems(|v| {
            set_mode_packet(v)["entries"][0]["value"] = json!(3);
            set_mode_packet(v)["metadata"]["apid"] = json!(301);
        }),
        vec![]
    );
    // In a JSON payload, by a constant at the same pointer.
    let reset = |op: &'static str| {
        move |v: &mut Value| {
            v["catalog"]["commands"]["eps.reset"] = json!({});
            v["sets"][1]["commands"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "name": "RESET",
                    "canonical": "eps.reset",
                    "entries": [{ "kind": "field", "name": "op", "type": "string",
                                  "pointer": "/op", "value": op }]
                }));
        }
    };
    assert_one(
        Code::AmbiguousIdentify,
        "/sets/1/commands/1",
        reset("set_mode"),
    );
    assert_eq!(problems(reset("reset")), vec![]);
}

#[test]
fn json_fields_locators_and_time_point_at_members() {
    // The document, a struct's value and a record element are objects
    // (decoding.md §5.3), so the empty pointer, a whole object, is never a
    // field's, an array's, a locator's or a time stamp's.
    let empty = json!("");
    let bus = "/sets/1/packets/0/entries";
    assert_one(Code::InvalidPointer, &format!("{bus}/0/pointer"), |v| {
        v["sets"][1]["packets"][0]["entries"][0]["pointer"] = empty.clone();
    });
    assert_one(Code::InvalidPointer, &format!("{bus}/1/pointer"), |v| {
        v["sets"][1]["packets"][0]["entries"][1]["pointer"] = empty.clone();
    });
    assert_one(
        Code::InvalidPointer,
        "/sets/1/types/cell/entries/0/pointer",
        |v| v["sets"][1]["types"]["cell"]["entries"][0]["pointer"] = empty.clone(),
    );
    assert_one(Code::InvalidPointer, "/families/1/alias", |v| {
        v["families"][1]["alias"]["pointer"] = empty.clone();
    });
    assert_one(Code::InvalidPointer, "/sets/1/time/pointer", |v| {
        v["sets"][1]["time"]["pointer"] = empty.clone();
    });
    assert_one(Code::InvalidPointer, "/sets/1/packets/0/identify/", |v| {
        v["sets"][1]["packets"][0]["identify"][""] = json!("x");
    });
    // A struct at the empty pointer reads its container's own object.
    assert_eq!(
        problems(|v| {
            v["sets"][1]["packets"][0]["entries"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "kind": "struct", "name": "whole", "struct": "cell",
                              "pointer": "" }));
        }),
        vec![]
    );
}

#[test]
fn each_field_of_a_json_command_is_written_at_its_own_place() {
    let push = |v: &mut Value, pointer: &str| {
        v["sets"][1]["commands"][0]["entries"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "kind": "field", "name": "extra", "type": "string",
                          "pointer": pointer, "value": "x" }));
    };
    let at = "/sets/1/commands/0/entries/3/pointer";
    assert_one(Code::Overlap, at, |v| push(v, "/args"));
    assert_one(Code::Overlap, at, |v| push(v, "/op/more"));
    assert_one(Code::Overlap, at, |v| push(v, "/op"));
    // Tokens compare unescaped: "/a~1b" is the key "a/b", not a path.
    assert_eq!(problems(|v| push(v, "/args~1mode")), vec![]);
    assert_eq!(problems(|v| push(v, "/opx")), vec![]);
    // The payload is an object, so no field is the whole document.
    assert_one(Code::InvalidPointer, at, |v| push(v, ""));
}

#[test]
fn coverage_compares_raw_values_exactly_at_the_top_of_64_bits() {
    // u64::MAX as a double is 2^64, so a double comparison would let raw
    // 2^64 through.
    assert_one(
        Code::ValueRange,
        "/sets/0/commands/1/entries/2/argument",
        |v| {
            command(v, "eps.set_mode")["arguments"][1]["range"]["max"] = json!(1);
            set_mode_packet(v)["entries"][2] = json!({
                "kind": "field", "name": "delay", "type": "uint", "size_bits": 64, "unit": "s",
                "conversion": { "kind": "linear", "scale": 5.421_010_862_427_522e-20, "offset": 0.0 },
                "argument": "delay_s"
            });
        },
    );
}

/// An f64 argument goes into its field's unit before it's rounded, so
/// coverage compares its range there, conversion or none: 0 to 3600 s is
/// 0 to 60 min, which 8 bits hold, and 0 to 3600000 ms, which 16 don't.
#[test]
fn coverage_takes_an_unconverted_argument_into_its_fields_unit() {
    let delay = |bits: u32, unit: &'static str| {
        move |v: &mut Value| {
            set_mode_packet(v)["entries"][2] = json!({
                "kind": "field", "name": "delay", "type": "uint", "size_bits": bits,
                "unit": unit, "argument": "delay_s"
            });
        }
    };
    assert_eq!(problems(delay(8, "min")), vec![]);
    assert_one(
        Code::ValueRange,
        "/sets/0/commands/1/entries/2/argument",
        delay(16, "ms"),
    );
}

#[test]
fn a_string_constant_fits_its_field() {
    let tag = |v: &mut Value, text: &str, length: Value| {
        set_mode_packet(v)["entries"]
            .as_array_mut()
            .unwrap()
            .insert(
                1,
                json!({ "kind": "field", "name": "tag", "type": "string",
                               "text": "ascii", "length": length, "value": text }),
            );
    };
    let at = "/sets/0/commands/1/entries/1/value";
    assert_one(Code::ValueRange, at, |v| {
        tag(v, "PIN", json!({ "kind": "fixed", "bytes": 4 }));
    });
    assert_one(Code::ValueRange, at, |v| {
        tag(v, "A;B", json!({ "kind": "terminator", "byte": 59 }));
    });
    assert_one(Code::ReferenceType, at, |v| {
        tag(v, "PÏN", json!({ "kind": "fixed", "bytes": 4 }));
    });
}

/// The sink's CONFIGURE packet: op, enable (a bool bit and 7 of padding),
/// gain (binary32), label (exactly 2 ASCII bytes), n, then taps (uint16
/// elements counted by n).
fn configure(v: &mut Value) -> &mut Value {
    let sets = v["sets"].as_array_mut().unwrap();
    let sink = sets
        .iter_mut()
        .find(|set| set["name"] == "sink_v1")
        .unwrap();
    &mut sink["commands"][0]
}

/// Where entry `index` of the sink's CONFIGURE packet is, then `rest`.
fn configure_entry(index: usize, rest: &str) -> String {
    let sink = fixture()["sets"]
        .as_array()
        .unwrap()
        .iter()
        .position(|set| set["name"] == "sink_v1")
        .unwrap();
    format!("/sets/{sink}/commands/0/entries/{index}{rest}")
}

/// Gives argument `index` of sink.configure (enable, gain, label, taps)
/// this default.
fn sink_default(v: &mut Value, index: usize, default: Value) {
    command(v, "sink.configure")["arguments"][index]["default"] = default;
}

/// The messages of the diagnostics for the fixture after `edit`.
fn messages(edit: impl FnOnce(&mut Value)) -> Vec<String> {
    let mut value = fixture();
    edit(&mut value);
    validate(bundle(value))
        .err()
        .map(|diagnostics| diagnostics.iter().map(|d| d.message.clone()).collect())
        .unwrap_or_default()
}

/// The catalog without its time params and the commands with a time
/// argument, and the families that read their alias from bytes, with
/// their sets (IR 2.6), which a reader finds before any other set; the
/// other sets are left as they are, for tests that only read.
fn without_2_6_before_sets(value: &mut Value) {
    let bytes_alias = |family: &Value| family["alias"]["kind"] == "bytes";
    let families = value["families"].as_array_mut().unwrap();
    let dropped: Vec<Value> = families
        .iter()
        .filter(|family| bytes_alias(family))
        .map(|family| family["name"].clone())
        .collect();
    assert_eq!(dropped, [json!("sink_bytes"), json!("sink_uuid")]);
    families.retain(|family| !bytes_alias(family));
    let sets = value["sets"].as_array_mut().unwrap();
    sets.retain(|set| !dropped.contains(&set["family"]));
    let params = value["catalog"]["params"].as_object_mut().unwrap();
    params.retain(|_, param| param["type"] != "time");
    let commands = value["catalog"]["commands"].as_object_mut().unwrap();
    commands.retain(|_, command| {
        command["arguments"]
            .as_array()
            .is_none_or(|arguments| arguments.iter().all(|a| a["type"] != "time"))
    });
}

/// HK's label (a string whose length label_len holds, in a big-endian
/// family) with this length and byte order (IR 2.5, which the fixture's
/// version reads).
fn label(length: Value, order: Option<&str>) -> impl FnOnce(&mut Value) {
    move |v: &mut Value| {
        let label = &mut hk(v)["entries"][8];
        label["length"] = length;
        if let Some(order) = order {
            label["byte_order"] = json!(order);
        }
    }
}

#[test]
fn a_buffer_holds_one_terminator_or_size_tag() {
    let field = |extra: Value| {
        let mut length = json!({ "kind": "field", "field": "label_len" });
        length
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        length
    };
    let at = |key: &str| format!("/sets/0/packets/0/entries/8{key}");
    assert_eq!(
        problems(label(field(json!({ "terminator": 0 })), None)),
        vec![]
    );
    assert_eq!(
        problems(label(field(json!({ "leading_size_bits": 8 })), None)),
        vec![]
    );
    assert_eq!(
        problems(label(
            json!({ "kind": "fixed", "bytes": 2, "leading_size_bits": 16 }),
            None
        )),
        vec![]
    );
    // Not both.
    assert_eq!(
        messages(label(
            field(json!({ "terminator": 0, "leading_size_bits": 8 })),
            None
        )),
        ["a buffer's value ends at a terminator or follows a size tag, not both"]
    );
    // A tag is whole bytes, 8 to 64 bits, and fits a fixed buffer.
    for bits in [0, 4, 12, 72] {
        assert_eq!(
            problems(label(field(json!({ "leading_size_bits": bits })), None)),
            vec![(Code::FieldSize, at("/length/leading_size_bits"))],
            "{bits}"
        );
    }
    assert_eq!(
        messages(label(
            json!({ "kind": "fixed", "bytes": 1, "leading_size_bits": 16 }),
            None
        )),
        ["a 16-bit size tag doesn't fit a buffer of 1 bytes"]
    );
    // A tag wider than a byte reads in the value's byte order, which is
    // the family's unless it names its own; a narrower tag or a string
    // without one has none.
    let wide = || field(json!({ "leading_size_bits": 16 }));
    assert_eq!(problems(label(wide(), Some("little"))), vec![]);
    assert_eq!(
        problems(label(wide(), Some("big"))),
        vec![(Code::ExplicitDefault, at("/byte_order"))]
    );
    assert_eq!(
        messages(label(
            field(json!({ "leading_size_bits": 8 })),
            Some("little")
        )),
        [
            "a string's byte order is its size tag's, when the tag is wider than a byte; its \
          8-bit size tag lies inside one byte"
        ]
    );
    assert_eq!(
        messages(label(field(json!({ "terminator": 0 })), Some("little"))),
        [
            "a string's byte order is its size tag's, when the tag is wider than a byte; it has \
          no size tag"
        ]
    );
    // Each needs IR 2.5. (So does the catalog's list of lists, which a
    // reader finds first, so it goes, as do the time params and time
    // command, which need 2.6.)
    let mut stated = fixture();
    label(wide(), None)(&mut stated);
    without_2_6_before_sets(&mut stated);
    stated["catalog"]["commands"]["sink.grid"]["arguments"][0]["list"]
        .as_object_mut()
        .unwrap()
        .remove("each");
    stated["mdl_version"] = json!("2.4");
    let read = crate::read::read_bundle(&serde_json::to_vec(&stated).unwrap()).map(|_| ());
    assert!(
        matches!(&read, Err(crate::read::ReadError::FeatureVersion { path, .. })
            if path == "/sets/0/packets/0/entries/8/length/leading_size_bits"),
        "{read:?}"
    );
}

#[test]
fn a_text_default_is_one_its_field_can_write() {
    let label = configure_entry(4, "/argument");
    let labelled = |default: &'static str, length: Value| {
        move |v: &mut Value| {
            sink_default(v, 2, json!(default));
            configure(v)["entries"][4]["length"] = length;
        }
    };
    let exact = || json!({ "kind": "fixed", "bytes": 2 });
    // Exactly 2 bytes, which the caller pads to; ASCII only.
    assert_eq!(problems(labelled("ON", exact())), vec![]);
    assert_one(Code::DefaultValue, &label, labelled("OFF", exact()));
    assert_one(Code::DefaultValue, &label, labelled("é", exact()));
    assert_eq!(
        messages(labelled("OFF", exact())),
        [
            "argument label's default, \"OFF\", can't be written by field label, so a request \
          that leaves label out can't be sent: a value of 3 bytes doesn't fit: the field is \
          exactly 2 bytes"
        ]
    );
    // Up to 4 bytes, ended by a NUL.
    let buffer = || json!({ "kind": "fixed", "bytes": 4, "terminator": 0 });
    assert_eq!(problems(labelled("ON", buffer())), vec![]);
    assert_one(Code::DefaultValue, &label, labelled("ONOFF", buffer()));
    assert_one(Code::DefaultValue, &label, labelled("O\0N", buffer()));
    // Ended by a ';'.
    let ended = || json!({ "kind": "terminator", "byte": 59 });
    assert_eq!(problems(labelled("A,B", ended())), vec![]);
    assert_one(Code::DefaultValue, &label, labelled("A;B", ended()));
}

#[test]
fn a_default_whose_length_another_field_holds_fits_that_field() {
    // label_len holds label's length in 2-byte units, up to 3 of them.
    let measured = |default: &'static str| {
        move |v: &mut Value| {
            sink_default(v, 2, json!(default));
            let entries = configure(v)["entries"].as_array_mut().unwrap();
            entries[4]["length"] = json!({ "kind": "field", "field": "label_len", "multiply": 2 });
            entries.insert(
                4,
                json!({ "kind": "field", "name": "label_len", "type": "uint", "size_bits": 2 }),
            );
            entries.insert(5, json!({ "kind": "padding", "size_bits": 6 }));
        }
    };
    let label = configure_entry(6, "/argument");
    assert_eq!(problems(measured("ON")), vec![]);
    assert_eq!(problems(measured("ONOFFO")), vec![]);
    assert_one(Code::DefaultValue, &label, measured("ONE"));
    assert_one(Code::DefaultValue, &label, measured("ONOFFONO"));
}

#[test]
fn a_bytes_default_is_one_its_field_can_write() {
    // LOAD_TABLE's table, exactly 2 bytes in place of a length field.
    let table = |default: &'static str| {
        move |v: &mut Value| {
            command(v, "eps.load_table")["arguments"][0]["default"] = json!(default);
            let entries = set_x(v)["commands"][0]["entries"].as_array_mut().unwrap();
            entries.remove(2);
            entries[2]["length"] = json!({ "kind": "fixed", "bytes": 2 });
        }
    };
    assert_eq!(problems(table("0a1b")), vec![]);
    assert_one(
        Code::DefaultValue,
        "/sets/0/commands/0/entries/2/argument",
        table("0a1b2c"),
    );
}

#[test]
fn a_list_default_is_written_value_by_value() {
    // Binary32 elements at 1e-37 a count, so a value past about 34 is a
    // count past binary32's largest, and rounds to infinity.
    let float_taps = |default: Value| {
        move |v: &mut Value| {
            let taps = &mut command(v, "sink.configure")["arguments"][3];
            taps.as_object_mut().unwrap().remove("range");
            taps["default"] = default;
            configure(v)["entries"][6]["element"] = json!({
                "kind": "scalar", "type": "float", "size_bits": 32,
                "conversion": { "kind": "linear", "scale": 1e-37, "offset": 0.0 } });
        }
    };
    assert_eq!(problems(float_taps(json!([1.5, 34]))), vec![]);
    assert_one(
        Code::DefaultValue,
        &configure_entry(6, "/argument"),
        float_taps(json!([1.5, 35])),
    );
    // A record's field writes its list's values: waypoint tags of up to 4
    // bytes, ended by a NUL.
    let tagged = |default: Value| {
        move |v: &mut Value| {
            with_lists(v);
            v["catalog"]["commands"]["nav.route"]["arguments"]
                .as_array_mut()
                .unwrap()
                .push(
                    json!({ "name": "tag", "type": "str", "list": { "min": 1, "max": 4 },
                              "default": default }),
                );
            set_x(v)["types"]["waypoint"]["entries"]
                .as_array_mut()
                .unwrap()
                .push(
                    json!({ "kind": "field", "name": "tag", "type": "string", "text": "ascii",
                              "length": { "kind": "fixed", "bytes": 4, "terminator": 0 },
                              "argument": "tag" }),
                );
        }
    };
    let tag = format!("{WAYPOINT}/entries/4/argument");
    assert_eq!(problems(tagged(json!(["AB", "ABCD"]))), vec![]);
    assert_one(Code::DefaultValue, &tag, tagged(json!(["AB", "ABCDE"])));
    assert_eq!(
        messages(tagged(json!(["AB", "ABCDE"]))),
        [
            "value 1 of argument tag's default, \"ABCDE\", can't be written by field tag, so a \
          request that leaves tag out can't be sent: a value of 5 bytes doesn't fit: the field \
          holds at most 4 bytes"
        ]
    );
    // Each value that can't be written is its own problem.
    assert_eq!(
        problems(tagged(json!(["ABCDE", "AB", "ABCDE"]))),
        vec![(Code::DefaultValue, tag.clone()), (Code::DefaultValue, tag)]
    );
}

#[test]
fn every_state_of_an_enum_argument_fits_the_string_field_that_writes_it() {
    let named = |length: Value| {
        move |v: &mut Value| {
            set_mode_packet(v)["entries"][1] = json!({
                "kind": "field", "name": "mode", "type": "string", "text": "ascii",
                "length": length, "argument": "mode" });
        }
    };
    // SAFE and NOMINAL, in a buffer of up to 8 bytes, or exactly 4.
    assert_eq!(
        problems(named(
            json!({ "kind": "fixed", "bytes": 8, "terminator": 0 })
        )),
        vec![]
    );
    let mode = "/sets/0/commands/1/entries/1/argument";
    assert_one(
        Code::ValueRange,
        mode,
        named(json!({ "kind": "fixed", "bytes": 4 })),
    );
    // A default that is that state is the same problem, reported once.
    assert_one(Code::ValueRange, mode, |v| {
        named(json!({ "kind": "fixed", "bytes": 4 }))(v);
        command(v, "eps.set_mode")["arguments"][0]["default"] = json!("NOMINAL");
    });
    // Ended by an 'N', which NOMINAL holds.
    assert_one(
        Code::ValueRange,
        mode,
        named(json!({ "kind": "terminator", "byte": 78 })),
    );
}

#[test]
fn a_bool_argument_is_written_by_a_field_that_holds_1() {
    let enable = |ty: &str| {
        let ty = ty.to_string();
        move |v: &mut Value| {
            configure(v)["entries"][1]["type"] = json!(ty);
        }
    };
    assert_eq!(problems(enable("uint")), vec![]);
    // A 1-bit int holds -1 and 0, so neither true nor the default can be
    // sent; that's one problem.
    assert_one(
        Code::ValueRange,
        &configure_entry(1, "/argument"),
        enable("int"),
    );
}

#[test]
fn a_default_isnt_reported_where_the_range_already_is() {
    // An 8-bit delay can't hold 3600 s through the inverse, nor so the
    // default of 3600 s; the range is the problem.
    assert_one(
        Code::ValueRange,
        "/sets/0/commands/1/entries/2/argument",
        |v| {
            set_mode_packet(v)["entries"][2]["size_bits"] = json!(8);
            command(v, "eps.set_mode")["arguments"][1]["default"] = json!(3600);
        },
    );
}

#[test]
fn a_default_is_reported_beside_its_fields_other_problems() {
    // canonical is telemetry's key, which has nothing to do with writing.
    assert_eq!(
        problems(|v| {
            sink_default(v, 2, json!("OFF"));
            configure(v)["entries"][4]["canonical"] = json!("sink.label");
        }),
        vec![
            (Code::DefaultValue, configure_entry(4, "/argument")),
            (Code::CommandShape, configure_entry(4, "/canonical")),
        ]
    );
    // A problem with how the field writes is the problem.
    let codes: Vec<Code> = problems(|v| {
        sink_default(v, 2, json!("OFF"));
        configure(v)["entries"][4]["size_bits"] = json!(16);
    })
    .into_iter()
    .map(|(code, _)| code)
    .collect();
    assert!(
        !codes.is_empty() && !codes.contains(&Code::DefaultValue),
        "{codes:?}"
    );
}

#[test]
fn a_struct_types_field_is_checked_for_each_packet_that_holds_its_records() {
    // ROUTE (nav.route, which has no tag) and then LOOP (nav.loop, whose
    // tag defaults to a value too long) both hold waypoints, whose tag
    // field takes tag. ROUTE's problem there doesn't hide LOOP's.
    let looped = |v: &mut Value| {
        with_lists(v);
        set_x(v)["types"]["waypoint"]["entries"]
            .as_array_mut()
            .unwrap()
            .push(
                json!({ "kind": "field", "name": "tag", "type": "string", "text": "ascii",
                          "length": { "kind": "fixed", "bytes": 4, "terminator": 0 },
                          "argument": "tag" }),
            );
        let mut arguments = v["catalog"]["commands"]["nav.route"]["arguments"].clone();
        arguments.as_array_mut().unwrap().push(
            json!({ "name": "tag", "type": "str", "list": { "min": 1, "max": 4 },
                    "default": ["ABCDE"] }),
        );
        v["catalog"]["commands"]["nav.loop"] = json!({ "arguments": arguments });
        let mut packet = route(v).clone();
        packet["name"] = json!("LOOP");
        packet["canonical"] = json!("nav.loop");
        packet["entries"][0]["value"] = json!(42);
        set_x(v)["commands"].as_array_mut().unwrap().push(packet);
    };
    let tag = format!("{WAYPOINT}/entries/4/argument");
    assert_eq!(
        problems(looped),
        vec![
            (Code::DefaultValue, tag.clone()),
            (Code::UnknownArgument, tag)
        ]
    );
}

#[test]
fn a_bool_default_isnt_checked_in_a_field_that_cant_take_a_bool() {
    assert_one(Code::CanonicalType, &configure_entry(1, "/argument"), |v| {
        let entries = configure(v)["entries"].as_array_mut().unwrap();
        entries[1] = json!({ "kind": "field", "name": "enable", "type": "string",
                                 "length": { "kind": "fixed", "bytes": 1 },
                                 "argument": "enable" });
        entries.remove(2);
    });
}

#[test]
fn a_float_fields_range_ends_are_finite_raw_values() {
    let gain = configure_entry(3, "/argument");
    let reaching = |max: f64| {
        move |v: &mut Value| {
            command(v, "sink.configure")["arguments"][1]["range"]["max"] = json!(max);
        }
    };
    // Binary32's largest is about 3.4e38.
    assert_eq!(problems(reaching(3e38)), vec![]);
    assert_one(Code::ValueRange, &gain, reaching(1e39));
    assert_eq!(
        messages(reaching(1e39)),
        [
            "argument gain's range reaches 1e+39, which field gain can't write: it holds finite \
          binary32 numbers, up to 3.4028234663852886e+38; narrow the range"
        ]
    );
    // Through a conversion: at 1e-30 a count, 4 is 4e30 counts, which a
    // binary64 holds and a binary32 does too.
    assert_eq!(
        problems(|v| {
            configure(v)["entries"][3]["conversion"] =
                json!({ "kind": "linear", "scale": 1e-30, "offset": 0.0 });
        }),
        vec![]
    );
    // At 1e-38 a count, 4 is 4e38 counts, past binary32.
    assert_one(Code::ValueRange, &gain, |v| {
        configure(v)["entries"][3]["conversion"] =
            json!({ "kind": "linear", "scale": 1e-38, "offset": 0.0 });
    });
}

#[test]
fn a_json_integer_field_holds_64_bits() {
    // vendor_j's delay, which its packet keeps to 600 s, as an int at
    // 1e-16 s a count holds 600 s as 6e18 counts; at 1e-17 s, 6e19 counts
    // is past an i64.
    let delay = |scale: f64| {
        move |v: &mut Value| {
            v["sets"][1]["commands"][0]["entries"][2] = json!({
                "kind": "field", "name": "delay", "type": "int", "pointer": "/args/delay",
                "unit": "s", "conversion": { "kind": "linear", "scale": scale, "offset": 0.0 },
                "argument": "delay_s" });
        }
    };
    assert_eq!(problems(delay(1e-16)), vec![]);
    assert_one(
        Code::ValueRange,
        "/sets/1/commands/0/entries/2/argument",
        delay(1e-17),
    );
    // A constant, too: a JSON uint holds 0 to 2^64 - 1.
    let op = |value: Value| {
        move |v: &mut Value| {
            v["sets"][1]["commands"][0]["entries"][0] = json!({ "kind": "field", "name": "op", "type": "uint", "pointer": "/op",
                        "value": value });
        }
    };
    assert_eq!(problems(op(json!("18446744073709551615"))), vec![]);
    assert_one(
        Code::ValueRange,
        "/sets/1/commands/0/entries/0/value",
        op(json!(-1)),
    );
}

#[test]
fn text_tags_tell_command_packets_apart_by_their_bytes() {
    // Both packets start with a 4-byte tag in place of an opcode.
    let tagged = |v: &mut Value, load: &str, set: &str| {
        for (index, text) in [(0, load), (1, set)] {
            v["sets"][0]["commands"][index]["entries"][0] = json!({
                "kind": "field", "name": "opcode", "type": "string", "text": "ascii",
                "length": { "kind": "fixed", "bytes": 4 }, "value": text });
        }
    };
    assert_eq!(problems(|v| tagged(v, "LOAD", "MODE")), vec![]);
    assert_one(Code::AmbiguousIdentify, "/sets/0/commands/1", |v| {
        tagged(v, "MODE", "MODE");
    });
}

#[test]
fn a_polynomial_inverse_is_checked_over_its_arguments_range() {
    let delay = "/sets/0/commands/1/entries/2";
    // The range bounds the check, so it needs both ends.
    assert_one(Code::ValueRange, &format!("{delay}/argument"), |v| {
        command(v, "eps.set_mode")["arguments"][1]["range"]
            .as_object_mut()
            .unwrap()
            .remove("max");
    });
    // 10x - 0.01x^3 peaks near 18.3 s, inside 0 to 3600 s: a raw value
    // could come from two arguments.
    assert_one(Code::ConversionType, &format!("{delay}/inverse"), |v| {
        set_mode_packet(v)["entries"][2]["inverse"] =
            json!({ "kind": "poly", "coefficients": [0, 10, 0, -0.01] });
    });
    // Through the inverse, 3600 s is 0.7 + 36000 counts: a u16 holds it,
    // but 6553.5 s is raw 65535.7, written 65536, which doesn't fit.
    assert_eq!(
        problems(|v| {
            set_mode_packet(v)["entries"][2]["inverse"] =
                json!({ "kind": "poly", "coefficients": [0.7, 10] });
        }),
        vec![]
    );
    assert_one(Code::ValueRange, &format!("{delay}/argument"), |v| {
        set_mode_packet(v)["entries"][2]["inverse"] =
            json!({ "kind": "poly", "coefficients": [0.7, 10] });
        command(v, "eps.set_mode")["arguments"][1]["range"]["max"] = json!(6553.5);
    });
}

fn thermal(v: &mut Value) -> &mut Value {
    &mut v["sets"][1]["packets"][1]
}

#[test]
fn tables_and_splines_have_sorted_finite_points() {
    let heater = "/sets/1/packets/1/entries/0/conversion";
    assert_one(Code::Empty, &format!("{heater}/points"), |v| {
        thermal(v)["entries"][0]["conversion"]["points"] = json!([{ "raw": 0, "value": 1 }]);
    });
    assert_one(Code::NotSorted, &format!("{heater}/points/2/raw"), |v| {
        thermal(v)["entries"][0]["conversion"]["points"][2]["raw"] = json!(100);
    });
    assert_one(
        Code::ExplicitDefault,
        &format!("{heater}/interpolation"),
        |v| {
            thermal(v)["entries"][0]["conversion"]["interpolation"] = json!("linear");
        },
    );
    assert_one(
        Code::ExplicitDefault,
        &format!("{heater}/extrapolate"),
        |v| {
            thermal(v)["entries"][0]["conversion"]["extrapolate"] = json!(false);
        },
    );
    assert_one(Code::ConversionType, heater, |v| {
        thermal(v)["entries"][0]["type"] = json!("string");
    });
    assert_one(
        Code::NotSorted,
        "/sets/1/packets/1/entries/1/conversion/points/1/raw",
        |v| {
            thermal(v)["entries"][1]["conversion"]["points"][1]["raw"] = json!(0);
        },
    );
}

#[test]
fn an_argument_goes_through_a_table_or_spline_by_an_exact_or_explicit_inverse() {
    let delay = "/sets/0/commands/1/entries/2";
    let points = |pairs: &[(f64, f64)]| {
        Value::Array(
            pairs
                .iter()
                .map(|(raw, value)| json!({ "raw": raw, "value": value }))
                .collect(),
        )
    };
    // A linear table whose values only rise reads backwards exactly.
    let table = |v: &mut Value, pairs: &[(f64, f64)]| {
        let field = &mut set_mode_packet(v)["entries"][2];
        field["conversion"] = json!({ "kind": "table", "points": points(pairs) });
        field.as_object_mut().unwrap().remove("inverse");
    };
    let rising = [(0.0, 0.0), (36000.0, 3600.0)];
    assert_eq!(problems(|v| table(v, &rising)), vec![]);
    assert_one(Code::ConversionType, &format!("{delay}/inverse"), |v| {
        table(v, &rising);
        set_mode_packet(v)["entries"][2]["inverse"] =
            json!({ "kind": "poly", "coefficients": [0, 10] });
    });
    // The range must stay inside the points (or the table extrapolate).
    assert_one(Code::ValueRange, &format!("{delay}/argument"), |v| {
        table(v, &[(0.0, 0.0), (10000.0, 1000.0)]);
    });
    assert_eq!(
        problems(|v| {
            table(v, &[(0.0, 0.0), (10000.0, 1000.0)]);
            set_mode_packet(v)["entries"][2]["conversion"]["extrapolate"] = json!(true);
        }),
        vec![]
    );
    // A step table doesn't read backwards: it needs an inverse.
    assert_one(Code::ConversionType, &format!("{delay}/conversion"), |v| {
        table(v, &rising);
        set_mode_packet(v)["entries"][2]["conversion"]["interpolation"] = json!("step");
    });
    // A spline with an explicit inverse table, which must only rise or
    // only fall over the range.
    let spline = |v: &mut Value, inverse: &[(f64, f64)]| {
        let field = &mut set_mode_packet(v)["entries"][2];
        field["conversion"] = json!({ "kind": "spline",
            "points": points(&[(0.0, 0.0), (18000.0, 2000.0), (36000.0, 3600.0)]) });
        field["inverse"] = json!({ "kind": "table", "points": points(inverse) });
    };
    assert_eq!(
        problems(|v| spline(v, &[(0.0, 0.0), (2000.0, 18000.0), (3600.0, 36000.0)])),
        vec![]
    );
    assert_one(Code::ConversionType, &format!("{delay}/inverse"), |v| {
        spline(v, &[(0.0, 0.0), (2000.0, 30000.0), (3600.0, 20000.0)]);
    });
    assert_one(Code::ConversionType, &format!("{delay}/inverse"), |v| {
        spline(v, &[(0.0, 0.0), (3600.0, 36000.0)]);
        set_mode_packet(v)["entries"][2]["inverse"] =
            json!({ "kind": "states", "states": [{ "raw": 0, "name": "SAFE" }] });
    });
}

#[test]
fn a_piecewise_conversions_segments_follow_one_another() {
    let conversion = "/sets/0/packets/0/entries/0/conversion";
    let at = |segments: Value| {
        problems(|v| {
            hk(v)["entries"][0]["conversion"] =
                json!({ "kind": "piecewise", "segments": segments });
        })
    };
    let linear = json!({ "kind": "linear", "scale": 0.5, "offset": 1.0 });
    let segment = |ends: Value| {
        let mut segment = ends;
        segment["conversion"] = linear.clone();
        segment
    };
    let one = |code: Code, path: &str| vec![(code, format!("{conversion}{path}"))];
    for good in [
        json!([segment(json!({ "min": 0 }))]),
        json!([segment(json!({ "below": 0 }))]),
        json!([segment(json!({ "min": 5, "max": 5 }))]),
        // 10 is in the first, then in the second, then in neither.
        json!([
            segment(json!({ "max": 10 })),
            segment(json!({ "above": 10 }))
        ]),
        json!([
            segment(json!({ "below": 10 })),
            segment(json!({ "min": 10 }))
        ]),
        json!([
            segment(json!({ "below": 10 })),
            segment(json!({ "above": 10 }))
        ]),
        json!([
            segment(json!({ "min": 0, "max": 10 })),
            segment(json!({ "min": 20, "max": 30 })),
            segment(json!({ "above": 30, "below": 40 }))
        ]),
    ] {
        assert_eq!(at(good.clone()), vec![], "{good}");
    }

    assert_eq!(at(json!([])), one(Code::Empty, "/segments"));
    // Two spellings of one end.
    assert_eq!(
        at(json!([segment(json!({ "min": 0, "above": 0 }))])),
        one(Code::SegmentEnds, "/segments/0/above")
    );
    assert_eq!(
        at(json!([segment(json!({ "max": 0, "below": 1 }))])),
        one(Code::SegmentEnds, "/segments/0/below")
    );
    // No end: a single segment is its conversion alone, and only the ends
    // of the list are open.
    assert_eq!(
        at(json!([segment(json!({}))])),
        one(Code::SegmentEnds, "/segments/0")
    );
    let no_start = json!([segment(json!({ "max": 0 })), segment(json!({ "max": 10 }))]);
    assert_eq!(at(no_start.clone()), one(Code::SegmentEnds, "/segments/1"));
    let mut value = fixture();
    hk(&mut value)["entries"][0]["conversion"] =
        json!({ "kind": "piecewise", "segments": no_start });
    let found = validate(bundle(value)).unwrap_err().to_string();
    assert!(found.contains("give this one a min or an above"), "{found}");
    assert_eq!(
        at(json!([
            segment(json!({ "min": 0 })),
            segment(json!({ "min": 10 }))
        ])),
        one(Code::SegmentEnds, "/segments/0")
    );
    // No number between the ends.
    for empty in [
        json!({ "min": 5, "max": 4 }),
        json!({ "min": 5, "below": 5 }),
        json!({ "above": 5, "max": 5 }),
        json!({ "above": 5, "below": 5 }),
        json!({ "above": 1.0, "below": 1.0_f64.next_up() }),
        json!({ "above": f64::MAX }),
        json!({ "below": f64::MIN }),
    ] {
        assert_eq!(
            at(json!([segment(empty.clone())])),
            one(Code::SegmentEnds, "/segments/0"),
            "{empty}"
        );
    }
    // Both hold 10; then out of order.
    assert_eq!(
        at(json!([
            segment(json!({ "max": 10 })),
            segment(json!({ "min": 10 }))
        ])),
        one(Code::SegmentEnds, "/segments/1")
    );
    assert_eq!(
        at(json!([
            segment(json!({ "min": 20, "max": 30 })),
            segment(json!({ "min": 0, "max": 10 }))
        ])),
        one(Code::SegmentEnds, "/segments/1")
    );

    // A segment's conversion is linear or poly, and one MDL can evaluate.
    for other in [
        json!({ "kind": "table", "points": [{ "raw": 0, "value": 0 }, { "raw": 1, "value": 1 }] }),
        json!({ "kind": "piecewise", "segments": [segment(json!({ "min": 0 }))] }),
    ] {
        assert_eq!(
            at(json!([{ "min": 0, "conversion": other }])),
            one(Code::ConversionType, "/segments/0/conversion")
        );
    }
    assert_eq!(
        at(json!([{ "min": 0, "conversion": { "kind": "poly", "coefficients": [] } }])),
        one(Code::Empty, "/segments/0/conversion/coefficients")
    );
    // It takes a number, as the others do.
    assert_one(
        Code::ConversionType,
        "/sets/1/packets/1/entries/0/conversion",
        |v| {
            thermal(v)["entries"][0]["type"] = json!("string");
            thermal(v)["entries"][0]["conversion"] =
                json!({ "kind": "piecewise", "segments": [segment(json!({ "min": 0 }))] });
        },
    );
}

#[test]
fn an_argument_goes_through_a_piecewise_conversion_by_an_explicit_inverse() {
    let delay = "/sets/0/commands/1/entries/2";
    let linear =
        |scale: f64, offset: f64| json!({ "kind": "linear", "scale": scale, "offset": offset });
    let segments = |list: Value| json!({ "kind": "piecewise", "segments": list });
    // 0.1 s a count to raw 10000 (1000 s), 0.2 s a count after it, to raw
    // 23000 for the range's 3600 s.
    let forward = segments(json!([
        { "max": 10000, "conversion": linear(0.1, 0.0) },
        { "above": 10000, "conversion": linear(0.2, -1000.0) }
    ]));
    let backward = |offset: f64| {
        segments(json!([
            { "max": 1000, "conversion": linear(10.0, 0.0) },
            { "above": 1000, "conversion": linear(5.0, offset) }
        ]))
    };
    let with = |conversion: &Value, inverse: &Value| {
        problems(|v| {
            let field = &mut set_mode_packet(v)["entries"][2];
            field["conversion"] = conversion.clone();
            field["inverse"] = inverse.clone();
        })
    };
    let one = |code: Code, key: &str| vec![(code, format!("{delay}/{key}"))];
    assert_eq!(with(&forward, &backward(5000.0)), vec![]);
    // It needs an inverse, which may be of another kind.
    assert_one(Code::ConversionType, &format!("{delay}/conversion"), |v| {
        let field = &mut set_mode_packet(v)["entries"][2];
        field["conversion"] = forward.clone();
        field.as_object_mut().unwrap().remove("inverse");
    });
    assert_eq!(with(&forward, &linear(5.0, 0.0)), vec![]);

    // Every value in the range has a segment in the inverse.
    let short = segments(json!([{ "min": 0, "below": 3600, "conversion": linear(10.0, 0.0) }]));
    assert_eq!(with(&forward, &short), one(Code::ValueRange, "argument"));
    let gapped = segments(json!([
        { "below": 1000, "conversion": linear(10.0, 0.0) },
        { "above": 1000, "conversion": linear(5.0, 5000.0) }
    ]));
    assert_eq!(with(&forward, &gapped), one(Code::ValueRange, "argument"));

    // Where its segments meet, the raw value may go on, or step back by
    // less than the field writes: 9999.6 is raw 10000 again, 9999.4 isn't.
    assert_eq!(with(&forward, &backward(5200.0)), vec![]);
    assert_eq!(with(&forward, &backward(4999.6)), vec![]);
    assert_eq!(
        with(&forward, &backward(4999.4)),
        one(Code::ConversionType, "inverse")
    );
    // Within one, a polynomial that turns is refused, and a flat segment
    // isn't.
    let poly = |coefficients: Value| {
        segments(json!([
            { "max": 1000, "conversion": linear(10.0, 0.0) },
            { "above": 1000, "conversion": { "kind": "poly", "coefficients": coefficients } }
        ]))
    };
    assert_eq!(with(&forward, &poly(json!([10000]))), vec![]);
    assert_eq!(
        with(&forward, &poly(json!([2000, 10, -0.002]))),
        one(Code::ConversionType, "inverse")
    );
    // One that turns by less than a count between two samples, at a value
    // that writes 11 where the range's ends write 10, is refused as it is
    // on its own.
    let (top, at) = (10.5 + 1e-8, 0.5 + 0.5 / 4096.0);
    let turning = json!({ "kind": "poly", "coefficients": [top - 2.0 * at * at, 4.0 * at, -2] });
    for inverse in [
        turning.clone(),
        segments(json!([{ "min": 0, "conversion": turning }])),
    ] {
        assert_one(Code::ConversionType, &format!("{delay}/inverse"), |v| {
            let field = &mut set_mode_packet(v)["entries"][2];
            field["conversion"] = forward.clone();
            field["inverse"] = inverse;
            command(v, "eps.set_mode")["arguments"][1]["range"]["max"] = json!(1);
        });
    }
    // Only falling is as good as only rising, but not one after the other.
    let peaked = segments(json!([
        { "max": 1000, "conversion": linear(10.0, 0.0) },
        { "above": 1000, "conversion": linear(-5.0, 15000.0) }
    ]));
    assert_eq!(
        with(&forward, &peaked),
        one(Code::ConversionType, "inverse")
    );
    let falling = segments(json!([
        { "max": 10000, "conversion": linear(-0.2, 3600.0) },
        { "above": 10000, "conversion": linear(-0.1, 2600.0) }
    ]));
    let back = segments(json!([
        { "below": 1600, "conversion": linear(-10.0, 26000.0) },
        { "min": 1600, "conversion": linear(-5.0, 18000.0) }
    ]));
    assert_eq!(with(&falling, &back), vec![]);

    // A segment outside the range goes any way.
    let turns_later = segments(json!([
        { "max": 3600, "conversion": linear(10.0, 0.0) },
        { "above": 3600, "max": 7200, "conversion": linear(-10.0, 72000.0) }
    ]));
    assert_eq!(with(&forward, &turns_later), vec![]);
    let turned_before = segments(json!([
        { "below": 0, "conversion": linear(-10.0, 0.0) },
        { "min": 0, "conversion": linear(10.0, 0.0) }
    ]));
    assert_eq!(with(&forward, &turned_before), vec![]);

    // Every raw value between what the range's ends become is in a segment
    // of the conversion: whole numbers alone, in an integer field.
    let meeting = |last: Value, first: Value| {
        segments(json!([
            { "max": last, "conversion": linear(0.1, 0.0) },
            { "min": first, "conversion": linear(0.2, -1000.0) }
        ]))
    };
    assert_eq!(
        with(&meeting(json!(10000), json!(10001)), &backward(5000.0)),
        vec![]
    );
    assert_eq!(
        with(&meeting(json!(9999), json!(10001)), &backward(5000.0)),
        one(Code::ValueRange, "argument")
    );
    let bounded = segments(json!([{ "min": 0, "max": 20000, "conversion": linear(0.1, 0.0) }]));
    assert_eq!(
        with(&bounded, &backward(5000.0)),
        one(Code::ValueRange, "argument")
    );
    let as_float = |conversion: Value| {
        problems(|v| {
            let field = &mut set_mode_packet(v)["entries"][2];
            field["type"] = json!("float");
            field["size_bits"] = json!(64);
            field["conversion"] = conversion;
            field["inverse"] = backward(5000.0);
        })
    };
    assert_eq!(as_float(forward.clone()), vec![]);
    assert_eq!(
        as_float(meeting(json!(10000), json!(10001))),
        one(Code::ValueRange, "argument")
    );

    // In a float field two formulas that meet may miss by a rounding: 0.1 *
    // 3 is a bit more than 0.3. A 32-bit field writes both as one value; a
    // 64-bit one doesn't, and the message says what to do, as it doesn't
    // for a step back that's no rounding.
    let joined = |size: u32, offset: f64| {
        let mut value = fixture();
        let field = &mut set_mode_packet(&mut value)["entries"][2];
        field["type"] = json!("float");
        field["size_bits"] = json!(size);
        field["conversion"] = segments(json!([{ "min": 0, "conversion": linear(1.0, 0.0) }]));
        field["inverse"] = segments(json!([
            { "max": 3, "conversion": linear(0.1, 0.0) },
            { "above": 3, "conversion": linear(0.0, offset) }
        ]));
        validate(bundle(value)).map_err(|found| found.to_string())
    };
    assert!(joined(32, 0.3).is_ok());
    let found = joined(64, 0.3).unwrap_err();
    assert!(
        found.contains(
            "it goes from 0.30000000000000004 to 0.3, a rounding apart: raise the second's offset \
             a little"
        ),
        "{found}"
    );
    assert!(joined(64, 0.3 + 1e-12).is_ok());
    let found = joined(64, 0.2).unwrap_err();
    assert!(found.contains("rises and falls"), "{found}");
    assert!(!found.contains("a rounding apart"), "{found}");

    // A polynomial segment is checked up to its own end, not at a sum that
    // rounds past it: there this one has gone below where the next starts.
    let (low, end) = (-221.20834789399382, 188.75);
    assert!(low + 4096.0 * (end - low) / 4096.0 > end);
    assert_eq!(
        problems(|v| {
            let field = &mut set_mode_packet(v)["entries"][2];
            field["type"] = json!("float");
            field["size_bits"] = json!(64);
            field["conversion"] = segments(json!([{ "max": 0, "conversion": linear(1.0, 0.0) },
                                                  { "above": 0, "conversion": linear(2.0, 0.0) }]));
            field["inverse"] = segments(json!([
                { "max": end, "conversion": { "kind": "poly",
                    "coefficients": [55.22289156626506, -0.3614457831325301] } },
                { "above": end, "conversion": { "kind": "poly",
                    "coefficients": [37.83541147132169, -0.26932668329177056] } }
            ]));
            command(v, "eps.set_mode")["arguments"][1]["range"] =
                json!({ "min": low, "max": 890.5 });
        }),
        vec![]
    );

    // Segments that are wrong are reported once, where they are.
    let overlapping = segments(json!([
        { "max": 1000, "conversion": linear(10.0, 0.0) },
        { "min": 1000, "conversion": linear(5.0, 5000.0) }
    ]));
    assert_eq!(
        with(&forward, &overlapping),
        one(Code::SegmentEnds, "inverse/segments/1")
    );
    assert_eq!(
        with(&meeting(json!(10001), json!(10001)), &backward(5000.0)),
        one(Code::SegmentEnds, "conversion/segments/1")
    );
    let empty = segments(json!([{ "min": 10, "max": 5, "conversion": linear(0.1, 0.0) }]));
    assert_eq!(
        with(&empty, &backward(5000.0)),
        one(Code::SegmentEnds, "conversion/segments/0")
    );
}

#[test]
fn the_raw_values_a_range_encodes_to_lie_inside_the_points() {
    // Each would write a raw value just outside the points at a range end,
    // which decoding couldn't read back.
    let argument = "/sets/0/commands/1/entries/2/argument";
    let delay = |v: &mut Value, field: Value, max: f64| {
        set_mode_packet(v)["entries"][2] = field;
        command(v, "eps.set_mode")["arguments"][1]["range"]["max"] = json!(max);
    };
    let points = |pairs: &[(f64, f64)]| {
        Value::Array(
            pairs
                .iter()
                .map(|(raw, value)| json!({ "raw": raw, "value": value }))
                .collect(),
        )
    };
    // An approximate inverse: 0 s is raw -5, below the spline's first point.
    assert_one(Code::ValueRange, argument, |v| {
        let field = json!({ "kind": "field", "name": "delay", "type": "int", "size_bits": 16,
            "unit": "s", "argument": "delay_s",
            "conversion": { "kind": "spline",
                "points": points(&[(0.0, 0.0), (50.0, 5.0), (100.0, 10.0)]) },
            "inverse": { "kind": "linear", "scale": 10.5, "offset": -5.0 } });
        delay(v, field, 10.0);
    });
    // Rounding: 100 s is raw 100.5, written 101, past the last point.
    assert_one(Code::ValueRange, argument, |v| {
        let field = json!({ "kind": "field", "name": "delay", "type": "uint", "size_bits": 16,
            "unit": "s", "argument": "delay_s",
            "conversion": { "kind": "table",
                "points": points(&[(0.5, 0.0), (100.5, 100.0)]) } });
        delay(v, field, 100.0);
    });
    // Binary32: 0 s is raw 0.7, written as 0.699999988, below 0.7.
    assert_one(Code::ValueRange, argument, |v| {
        let field = json!({ "kind": "field", "name": "delay", "type": "float", "size_bits": 32,
            "unit": "s", "argument": "delay_s",
            "conversion": { "kind": "table",
                "points": points(&[(0.7, 0.0), (2.0, 10.0)]) } });
        delay(v, field, 10.0);
    });
    // Extrapolating, the raw values may go past the points.
    assert_eq!(
        problems(|v| {
            let field = json!({ "kind": "field", "name": "delay", "type": "float",
                "size_bits": 32, "unit": "s", "argument": "delay_s",
                "conversion": { "kind": "table", "extrapolate": true,
                    "points": points(&[(0.7, 0.0), (2.0, 10.0)]) } });
            delay(v, field, 10.0);
        }),
        vec![]
    );
}

#[test]
fn an_inverse_table_is_checked_at_every_point_not_by_sampling() {
    // 150 is a typo for 99.992, between two of a polynomial's samples
    // (9.99756 and 10): a table is checked at its points, so it's caught.
    let points = |pairs: &[(f64, f64)]| {
        Value::Array(
            pairs
                .iter()
                .map(|(raw, value)| json!({ "raw": raw, "value": value }))
                .collect(),
        )
    };
    let pump = |v: &mut Value, inverse: &[(f64, f64)]| {
        set_mode_packet(v)["entries"][2] = json!({ "kind": "field", "name": "delay",
            "type": "uint", "size_bits": 8, "unit": "s", "argument": "delay_s",
            "conversion": { "kind": "spline",
                "points": points(&[(0.0, 0.0), (100.0, 10.0), (200.0, 20.0)]) },
            "inverse": { "kind": "table", "points": points(inverse) } });
        command(v, "eps.set_mode")["arguments"][1]["range"]["max"] = json!(10);
    };
    let typo = [
        (0.0, 0.0),
        (9.9991, 99.991),
        (9.9992, 150.0),
        (9.9993, 99.993),
        (10.0, 100.0),
    ];
    assert_one(
        Code::ConversionType,
        "/sets/0/commands/1/entries/2/inverse",
        |v| pump(v, &typo),
    );
    let fixed = [
        (0.0, 0.0),
        (9.9991, 99.991),
        (9.9992, 99.992),
        (9.9993, 99.993),
        (10.0, 100.0),
    ];
    assert_eq!(problems(|v| pump(v, &fixed)), vec![]);
}

#[test]
fn a_spline_with_an_infinite_slope_is_refused() {
    assert_one(
        Code::NonFinite,
        "/sets/1/packets/1/entries/1/conversion/points",
        |v| {
            thermal(v)["entries"][1]["conversion"]["points"] = json!([
                { "raw": 0, "value": 0 }, { "raw": 1e-300, "value": 1e9 }, { "raw": 2, "value": 0 }
            ]);
        },
    );
}

#[test]
fn units_are_ones_mdl_knows_and_convert_only_where_they_can() {
    assert_one(
        Code::UnknownUnit,
        "/catalog/params/eps.bus_voltage/unit",
        |v| v["catalog"]["params"]["eps.bus_voltage"]["unit"] = json!("volts"),
    );
    assert_one(
        Code::UnknownUnit,
        "/sets/0/commands/1/entries/2/unit",
        |v| {
            set_mode_packet(v)["entries"][2]["unit"] = json!("dB");
        },
    );
    assert_one(
        Code::UnknownUnit,
        "/catalog/commands/eps.set_mode/arguments/1/unit",
        |v| command(v, "eps.set_mode")["arguments"][1]["unit"] = json!("sec"),
    );
    // Annotations name a kind of count, and must match.
    assert_one(
        Code::UnitMismatch,
        "/sets/0/commands/1/entries/2/unit",
        |v| {
            set_mode_packet(v)["entries"][2]["unit"] = json!("{ticks}");
        },
    );
    // An integer argument doesn't convert, even between compatible units.
    assert_one(
        Code::UnitMismatch,
        "/sets/0/commands/0/entries/1/unit",
        |v| {
            command(v, "eps.load_table")["arguments"][1]["unit"] = json!("s");
            load_table_packet(v)["entries"][1]["unit"] = json!("ms");
        },
    );
}

#[test]
fn command_identities_are_constants_a_decoder_reads_directly() {
    use super::command::command_identities;
    use super::{KeyId, KeyValue};
    let mut value = fixture();
    // A constant after the variable-length table has no static position.
    load_table_packet(&mut value)["entries"]
        .as_array_mut()
        .unwrap()
        .insert(
            4,
            json!({ "kind": "field", "name": "marker", "type": "uint",
                           "size_bits": 8, "value": 255 }),
        );
    let validated = validate(bundle(value)).unwrap();
    let bundle = validated.bundle();
    let identities = command_identities(
        &bundle.sets[0],
        &bundle.families[0],
        &std::collections::BTreeMap::new(),
    );
    let opcode = KeyId::Bits {
        offset: 0,
        size: 8,
        form: IntForm::Unsigned,
        order: Order::BIG_BYTES,
    };
    let apid = KeyId::Metadata("apid".to_string());
    assert_eq!(
        identities,
        vec![
            [
                (apid.clone(), KeyValue::Int(300)),
                (opcode.clone(), KeyValue::Int(3))
            ]
            .into(),
            [(apid, KeyValue::Int(300)), (opcode, KeyValue::Int(26))].into(),
        ]
    );
}

// ---- Checksums ----

fn crc16() -> Value {
    json!({ "kind": "checksum", "name": "crc",
            "algorithm": { "kind": "crc", "width": 16, "poly": 4129, "init": 65535,
                           "reflect_in": false, "reflect_out": false, "xor_out": 0 } })
}

#[test]
fn checksums_are_computable_as_written() {
    let crc_at = |v: &mut Value| -> usize {
        let entries = load_table_packet(v)["entries"].as_array().unwrap();
        entries.len() - 1
    };
    let algorithm = |v: &mut Value, key: &str, value: Value| {
        let at = crc_at(v);
        load_table_packet(v)["entries"][at]["algorithm"][key] = value;
    };
    let path = |rest: &str| format!("/sets/0/commands/0/entries/4{rest}");
    assert_one(Code::Checksum, &path("/algorithm/width"), |v| {
        algorithm(v, "width", json!(12))
    });
    assert_one(Code::Checksum, &path("/algorithm/poly"), |v| {
        algorithm(v, "poly", json!(65536))
    });
    assert_one(Code::IntegerAsString, &path("/algorithm/init"), |v| {
        algorithm(v, "init", json!("65535"))
    });
    assert_one(Code::Alignment, &path("/from_bits"), |v| {
        let at = crc_at(v);
        load_table_packet(v)["entries"][at]["from_bits"] = json!(4);
    });
    // A checksum covers bytes before its own start.
    assert_one(
        Code::Checksum,
        "/sets/2/packets/0/entries/2/from_bits",
        |v| {
            let legacy = &mut v["sets"][2]["packets"][0];
            legacy["entries"].as_array_mut().unwrap().push(json!(
            { "kind": "checksum", "name": "xor", "offset_bits": 96, "from_bits": 104,
              "algorithm": { "kind": "xor" } }));
            legacy["length"]["bytes"] = json!(13);
        },
    );
}

/// A checksum's own byte order (decoding.md §5.6, IR 2.6): one other than
/// its family's, on a checksum wider than a byte whose algorithm doesn't
/// fix its own.
#[test]
fn a_checksum_can_have_its_own_byte_order() {
    fn crc(v: &mut Value) -> &mut Value {
        &mut load_table_packet(v)["entries"][4]
    }
    let path = "/sets/0/commands/0/entries/4/byte_order";
    assert_eq!(
        problems(|v| crc(v)["byte_order"] = json!("little")),
        Vec::new()
    );
    // The family is big-endian, so big is its default.
    assert_one(Code::ExplicitDefault, path, |v| {
        crc(v)["byte_order"] = json!("big");
    });
    for algorithm in [
        json!({ "kind": "xor" }),
        json!({ "kind": "sum", "width": 8 }),
        json!({ "kind": "crc", "width": 8, "poly": 7, "init": 0, "reflect_in": false,
                "reflect_out": false, "xor_out": 0 }),
        json!({ "kind": "iso8473" }),
    ] {
        let found = problems(|v| {
            crc(v)["algorithm"] = algorithm.clone();
            crc(v)["byte_order"] = json!("little");
        });
        assert!(
            found.contains(&(Code::ByteOrder, path.to_string())),
            "{algorithm}: {found:?}"
        );
    }
}

#[test]
fn a_checksums_byte_order_needs_ir_2_6() {
    let mut value = fixture();
    without_2_6_before_sets(&mut value);
    load_table_packet(&mut value)["entries"][4]["byte_order"] = json!("little");
    value["mdl_version"] = json!("2.5");
    match crate::read::read_bundle(&serde_json::to_vec(&value).unwrap()) {
        Err(crate::read::ReadError::FeatureVersion { path, feature, .. }) => {
            assert_eq!(path, "/sets/0/commands/0/entries/4/byte_order");
            assert_eq!(feature, "checksum byte_order");
        }
        other => panic!("{other:?}"),
    }
}

/// What a runtime refuses opening a stored build of the fixture after
/// `edit`: what a build refuses but its build refusals.
fn stored_problems(edit: impl FnOnce(&mut Value)) -> Vec<(Code, String)> {
    let mut value = fixture();
    edit(&mut value);
    match super::validate_stored(bundle(value)) {
        Ok(_) => Vec::new(),
        Err(diagnostics) => diagnostics
            .iter()
            .map(|d| (d.code, d.path.clone()))
            .collect(),
    }
}

/// An edit giving the last entry of vendor_x_v2's command packet `command`
/// these keys.
fn last_entry_keys(command: usize, keys: Value) -> impl FnOnce(&mut Value) {
    move |v| {
        let entries = set_x(v)["commands"][command]["entries"]
            .as_array_mut()
            .unwrap();
        let last = entries.last_mut().unwrap();
        for (key, value) in keys.as_object().unwrap() {
            last[key] = value.clone();
        }
    }
}

#[test]
fn a_checksum_covers_a_byte_wherever_it_can_start() {
    // SET_MODE's check starts at bit 32 in every message. LOAD_TABLE's crc
    // follows a table of 0 bytes or more, so it can start at bit 32 or
    // later.
    let (check, check_with) = ("/sets/0/commands/1/entries/3", |keys| {
        last_entry_keys(1, keys)
    });
    let (crc, crc_with) = ("/sets/0/commands/0/entries/4", |keys| {
        last_entry_keys(0, keys)
    });
    let none: Vec<(Code, String)> = Vec::new();
    let refused = |path: &str| vec![(Code::Checksum, format!("{path}/from_bits"))];
    for from in [0, 8, 24] {
        assert_eq!(problems(check_with(json!({ "from_bits": from }))), none);
        assert_eq!(problems(crc_with(json!({ "from_bits": from }))), none);
    }
    // Covering from its start, or from past it, covers nothing: a build
    // refuses it, and a store an earlier release built still opens.
    for from in [32, 40] {
        let from = json!({ "from_bits": from });
        assert_eq!(problems(check_with(from.clone())), refused(check));
        assert_eq!(stored_problems(check_with(from.clone())), none);
        assert_eq!(problems(crc_with(from.clone())), refused(crc));
        assert_eq!(stored_problems(crc_with(from)), none);
    }
    // At its own offset, likewise. Past that was always refused, and still
    // is when a store is opened.
    assert_eq!(problems(check_with(json!({ "offset_bits": 32 }))), none);
    let at = json!({ "offset_bits": 32, "from_bits": 32 });
    assert_eq!(problems(check_with(at.clone())), refused(check));
    assert_eq!(stored_problems(check_with(at)), none);
    let past = json!({ "offset_bits": 32, "from_bits": 40 });
    assert_eq!(problems(check_with(past.clone())), refused(check));
    assert_eq!(stored_problems(check_with(past.clone())), refused(check));
    // That needs no layout, so it's reported even when the set's family,
    // which a layout needs, is unknown.
    let unknown = |v: &mut Value| set_x(v)["family"] = json!("nope");
    let without = problems(unknown);
    let with = problems(|v| {
        unknown(v);
        check_with(past)(v);
    });
    assert_eq!(with.len(), without.len() + 1);
    assert!(with.contains(&refused(check)[0]), "{with:?}");
    // Without from_bits, it covers from the packet's start, so one that
    // can start there covers nothing. It's reported at the entry.
    let first = |v: &mut Value| {
        v["sets"][7]["packets"][0]["entries"]
            .as_array_mut()
            .unwrap()
            .insert(
                0,
                json!({ "kind": "checksum", "name": "x", "algorithm": { "kind": "xor" } }),
            );
    };
    assert_eq!(
        problems(first),
        [(Code::Checksum, "/sets/7/packets/0/entries/0".to_string())]
    );
    assert_eq!(stored_problems(first), none);
    // In a struct type, where a checksum is refused already, it isn't
    // judged again.
    assert_one(Code::Checksum, "/sets/0/types/vec3_i32/entries/0", |v| {
        set_x(v)["types"]["vec3_i32"]["entries"]
            .as_array_mut()
            .unwrap()
            .insert(0, crc16());
    });
    // What each says about where it starts.
    assert_eq!(
        messages(check_with(json!({ "from_bits": 40 }))),
        [
            "a checksum covers at least one byte before its own start (bit 32), so from_bits \
          can't be 40"
        ]
    );
    assert_eq!(
        messages(crc_with(json!({ "from_bits": 32 }))),
        [
            "a checksum covers at least one byte before its own start, which can be bit 32, so \
          from_bits can't be 32"
        ]
    );
    assert_eq!(
        messages(first),
        [
            "a checksum covers at least one byte before its own start (bit 0), counted from the \
          packet's start without from_bits"
        ]
    );
    // Where an error leaves what's before it unplaced, a checksum without
    // an offset can't be judged.
    let unplaced = |v: &mut Value| {
        load_table_packet(v)["entries"][3]["length"]["field"] = json!("nope");
    };
    let reported = problems(unplaced);
    assert_ne!(reported, none);
    assert_eq!(
        problems(|v| {
            unplaced(v);
            crc_with(json!({ "from_bits": 40 }))(v);
        }),
        reported
    );
}

#[test]
fn checksums_sit_at_a_binary_packets_top_level() {
    assert_one(Code::Checksum, "/sets/0/types/vec3_i32/entries/3", |v| {
        set_x(v)["types"]["vec3_i32"]["entries"]
            .as_array_mut()
            .unwrap()
            .push(crc16());
    });
    assert_one(Code::WrongEncoding, "/sets/1/packets/0/entries/2", |v| {
        v["sets"][1]["packets"][0]["entries"]
            .as_array_mut()
            .unwrap()
            .push(crc16());
    });
    // Telemetry may end with one too.
    assert_eq!(
        problems(|v| {
            let legacy = &mut v["sets"][2]["packets"][0];
            legacy["entries"].as_array_mut().unwrap().push(json!(
                { "kind": "checksum", "name": "xor", "algorithm": { "kind": "xor" } }));
            legacy["length"]["bytes"] = json!(13);
        }),
        vec![]
    );
}

#[test]
fn a_duplicate_points_at_its_first_definition() {
    let firsts = |edit: &dyn Fn(&mut Value)| -> Vec<(String, Option<String>)> {
        let mut value = fixture();
        edit(&mut value);
        validate(bundle(value))
            .unwrap_err()
            .iter()
            .filter(|d| matches!(d.code, Code::DuplicateName | Code::DuplicateMapping))
            .map(|d| (d.path.clone(), d.first.clone()))
            .collect()
    };
    let pair = |path: &str, first: &str| vec![(path.to_string(), Some(first.to_string()))];

    let family = fixture()["families"][1].clone();
    assert_eq!(
        firsts(&|v| v["families"].as_array_mut().unwrap().push(family.clone())),
        pair(&pushed_family(), "/families/1")
    );
    let set = fixture()["sets"][0].clone();
    let mut renamed = set.clone();
    renamed["version"] = json!(3);
    assert_eq!(
        firsts(&|v| v["sets"].as_array_mut().unwrap().push(renamed.clone())),
        pair(&pushed_set(), "/sets/0")
    );
    let packet = hk(&mut fixture()).clone();
    let mut same_name = packet.clone();
    same_name["identify"] = json!({ "apid": 999 });
    assert_eq!(
        firsts(&|v| set_x(v)["packets"]
            .as_array_mut()
            .unwrap()
            .push(same_name.clone())),
        pair("/sets/0/packets/1", "/sets/0/packets/0")
    );
    assert_eq!(
        firsts(&|v| {
            let entries = hk(v)["entries"].as_array_mut().unwrap();
            entries
                .push(json!({ "kind": "field", "name": "flags", "type": "uint", "size_bits": 8 }));
        }),
        pair(
            "/sets/0/packets/0/entries/10",
            "/sets/0/packets/0/entries/3"
        )
    );
    let command = fixture()["sets"][0]["commands"][1].clone();
    let found = firsts(&|v| {
        set_x(v)["commands"]
            .as_array_mut()
            .unwrap()
            .push(command.clone())
    });
    assert_eq!(
        found,
        vec![
            (
                "/sets/0/commands/2".to_string(),
                Some("/sets/0/commands/1".to_string())
            ),
            (
                "/sets/0/commands/2/canonical".to_string(),
                Some("/sets/0/commands/1".to_string())
            ),
        ]
    );
}

/// The fixture with list arguments: nav.route sends waypoints as records
/// of three lists, nav.burst two lists sharing one count field.
fn with_lists(v: &mut Value) {
    let list = |ty: &str, min: f64, max: f64| json!({ "type": ty, "range": { "min": min, "max": max }, "list": { "min": 1, "max": 4 } });
    let mut lat = list("f64", -90.0, 90.0);
    lat["name"] = json!("lat");
    lat["unit"] = json!("deg");
    let mut lon = list("f64", -180.0, 180.0);
    lon["name"] = json!("lon");
    let mut alt = list("u64", 0.0, 1000.0);
    alt["name"] = json!("alt");
    v["catalog"]["commands"]["nav.route"] = json!({ "arguments": [lat, lon, alt] });
    v["catalog"]["commands"]["nav.burst"] = json!({ "arguments": [
        { "name": "samples", "type": "i64", "range": { "min": -100, "max": 100 },
          "list": { "max": 6 } },
        { "name": "weights", "type": "f64", "range": { "min": 0, "max": 100 },
          "list": { "max": 6 } }
    ] });
    let degrees = |name: &str| {
        json!({ "kind": "field", "name": name, "type": "int", "size_bits": 32,
                "conversion": { "kind": "linear", "scale": 1e-7, "offset": 0.0 },
                "argument": name })
    };
    let mut lat_field = degrees("lat");
    lat_field["unit"] = json!("deg");
    set_x(v)["types"]["waypoint"] = json!({ "entries": [
        { "kind": "field", "name": "kind", "type": "uint", "size_bits": 8, "value": 7 },
        lat_field,
        degrees("lon"),
        { "kind": "field", "name": "alt", "type": "uint", "size_bits": 16, "argument": "alt" }
    ] });
    let commands = set_x(v)["commands"].as_array_mut().unwrap();
    commands.push(
        json!({ "name": "ROUTE", "canonical": "nav.route", "metadata": { "apid": 300 },
        "entries": [
            { "kind": "field", "name": "opcode", "type": "uint", "size_bits": 8, "value": 40 },
            { "kind": "field", "name": "count", "type": "uint", "size_bits": 8 },
            { "kind": "array", "name": "waypoints",
              "count": { "kind": "field", "field": "count" },
              "element": { "kind": "struct", "name": "waypoint" } }
        ] }),
    );
    commands.push(
        json!({ "name": "BURST", "canonical": "nav.burst", "metadata": { "apid": 300 },
        "entries": [
            { "kind": "field", "name": "opcode", "type": "uint", "size_bits": 8, "value": 41 },
            { "kind": "field", "name": "n", "type": "uint", "size_bits": 8 },
            { "kind": "array", "name": "samples", "count": { "kind": "field", "field": "n" },
              "element": { "kind": "scalar", "type": "int", "size_bits": 16 },
              "argument": "samples" },
            { "kind": "array", "name": "weights", "count": { "kind": "field", "field": "n" },
              "element": { "kind": "scalar", "type": "uint", "size_bits": 8,
                           "conversion": { "kind": "linear", "scale": 0.5, "offset": 0.0 } },
              "argument": "weights" }
        ] }),
    );
}

fn route(v: &mut Value) -> &mut Value {
    &mut set_x(v)["commands"][2]
}

fn burst(v: &mut Value) -> &mut Value {
    &mut set_x(v)["commands"][3]
}

const ROUTE: &str = "/sets/0/commands/2";
const BURST: &str = "/sets/0/commands/3";
const WAYPOINT: &str = "/sets/0/types/waypoint";

#[test]
fn list_arguments_are_encoded_by_arrays_of_values_or_records() {
    assert_eq!(problems(with_lists), vec![]);
    let burst_argument =
        |index: usize, rest: &str| format!("/catalog/commands/nav.burst/arguments/{index}{rest}");
    // A list's bounds, and no default.
    assert_one(
        Code::ExplicitDefault,
        &burst_argument(0, "/list/min"),
        |v| {
            with_lists(v);
            v["catalog"]["commands"]["nav.burst"]["arguments"][0]["list"]["min"] = json!(0);
        },
    );
    assert_one(Code::LimitsOrder, &burst_argument(0, "/list"), |v| {
        with_lists(v);
        v["catalog"]["commands"]["nav.burst"]["arguments"][0]["list"] =
            json!({ "min": 5, "max": 2 });
    });
    // A list's default is a list of values its bounds, type and range
    // allow, each checked as a single default is.
    assert_one(Code::DefaultValue, &burst_argument(0, "/default"), |v| {
        with_lists(v);
        v["catalog"]["commands"]["nav.burst"]["arguments"][0]["default"] = json!(1);
    });
    let defaulted = |default: Value| {
        move |v: &mut Value| {
            with_lists(v);
            v["catalog"]["commands"]["nav.burst"]["arguments"][0]["default"] = default;
        }
    };
    assert_eq!(problems(defaulted(json!([1, -2, 3]))), vec![]);
    assert_eq!(problems(defaulted(json!([]))), vec![]);
    assert_one(
        Code::DefaultValue,
        &burst_argument(0, "/default"),
        defaulted(json!([1, 2, 3, 4, 5, 6, 7])),
    );
    assert_one(
        Code::DefaultValue,
        &burst_argument(0, "/default/1"),
        defaulted(json!([1, 200])),
    );
    assert_one(
        Code::DefaultValue,
        &burst_argument(0, "/default/0"),
        defaulted(json!([[1]])),
    );
    assert_one(
        Code::DefaultValue,
        &burst_argument(0, "/default/2"),
        defaulted(json!([1, 2, "three"])),
    );
    // Lists that share a count (samples and weights, counted by n) or fill
    // one array's records (lat, lon, alt) have defaults of one length.
    assert_one(Code::DefaultValue, &format!("{BURST}/entries/3"), |v| {
        with_lists(v);
        let burst = &mut v["catalog"]["commands"]["nav.burst"]["arguments"];
        burst[0]["default"] = json!([1, 2]);
        burst[1]["default"] = json!([1, 2, 3]);
    });
    assert_eq!(
        problems(|v| {
            with_lists(v);
            let burst = &mut v["catalog"]["commands"]["nav.burst"]["arguments"];
            burst[0]["default"] = json!([1, 2]);
            burst[1]["default"] = json!([5, 6]);
        }),
        vec![]
    );
    assert_one(Code::DefaultValue, &format!("{ROUTE}/entries/2"), |v| {
        with_lists(v);
        let route = &mut v["catalog"]["commands"]["nav.route"]["arguments"];
        route[0]["default"] = json!([1.0]);
        route[1]["default"] = json!([2.0, 3.0]);
    });
    // A count field that holds (count - 1) / 2 counts only odd lengths.
    assert_one(Code::DefaultValue, &format!("{BURST}/entries/2"), |v| {
        with_lists(v);
        let arguments = &mut v["catalog"]["commands"]["nav.burst"]["arguments"];
        arguments[0]["default"] = json!([1, 2]);
        arguments[0]["list"] = json!({ "min": 1, "max": 6 });
        arguments[1]["list"] = json!({ "min": 1, "max": 6 });
        burst(v)["entries"][2]["count"] =
            json!({ "kind": "field", "field": "n", "multiply": 2, "add": 1 });
        burst(v)["entries"][3]["count"] =
            json!({ "kind": "field", "field": "n", "multiply": 2, "add": 1 });
    });
    // A single value's default isn't a list.
    assert_one(
        Code::DefaultValue,
        "/catalog/commands/eps.set_mode/arguments/1/default",
        |v| command(v, "eps.set_mode")["arguments"][1]["default"] = json!([0]),
    );
    // A list goes to an array, a single value to a field.
    assert_one(
        Code::CanonicalType,
        &format!("{BURST}/entries/2/argument"),
        |v| {
            with_lists(v);
            v["catalog"]["commands"]["nav.burst"]["arguments"][0]
                .as_object_mut()
                .unwrap()
                .remove("list");
        },
    );
    assert_one(
        Code::CanonicalType,
        &format!("{BURST}/entries/1/argument"),
        |v| {
            with_lists(v);
            let entries = burst(v)["entries"].as_array_mut().unwrap();
            entries[1]["argument"] = json!("samples");
            entries.remove(2);
            entries[2]["count"] = json!({ "kind": "remaining" });
        },
    );
    // Each element fits the argument's type and range, as a field would.
    assert_one(
        Code::CanonicalType,
        &format!("{BURST}/entries/2/argument"),
        |v| {
            with_lists(v);
            burst(v)["entries"][2]["element"] = json!({ "kind": "scalar", "type": "string",
                "length": { "kind": "fixed", "bytes": 2 } });
        },
    );
    assert_one(
        Code::ValueRange,
        &format!("{BURST}/entries/2/argument"),
        |v| {
            with_lists(v);
            burst(v)["entries"][2]["element"]["type"] = json!("uint");
        },
    );
    assert_one(
        Code::ConversionType,
        &format!("{BURST}/entries/3/element/inverse"),
        |v| {
            with_lists(v);
            burst(v)["entries"][3]["element"]["inverse"] =
                json!({ "kind": "linear", "scale": 2.0, "offset": 0.0 });
        },
    );
    // Every list is encoded, once.
    assert_one(Code::UnmappedArgument, &format!("{BURST}/canonical"), |v| {
        with_lists(v);
        burst(v)["entries"].as_array_mut().unwrap().remove(3);
    });
    assert_one(
        Code::DuplicateMapping,
        &format!("{BURST}/entries/3/argument"),
        |v| {
            with_lists(v);
            burst(v)["entries"][3]["argument"] = json!("samples");
            burst(v)["entries"][3]["element"] = json!({ "kind": "scalar", "type": "int",
                "size_bits": 16 });
            v["catalog"]["commands"]["nav.burst"]["arguments"]
                .as_array_mut()
                .unwrap()
                .pop();
        },
    );
}

#[test]
fn every_list_the_catalog_allows_fits_its_array() {
    // A count field holds the most the catalog allows: a bound, and one
    // it can hold.
    assert_one(Code::ValueRange, &format!("{BURST}/entries/2/count"), |v| {
        with_lists(v);
        v["catalog"]["commands"]["nav.burst"]["arguments"][0]["list"] = json!({});
    });
    assert_one(Code::ValueRange, &format!("{BURST}/entries/2/count"), |v| {
        with_lists(v);
        burst(v)["entries"][1]["size_bits"] = json!(2);
        v["catalog"]["commands"]["nav.burst"]["arguments"][1]["list"] = json!({ "max": 3 });
    });
    // With add 1, the field holds the count less one, so there's at least
    // one value.
    assert_one(Code::ValueRange, &format!("{BURST}/entries/2/count"), |v| {
        with_lists(v);
        burst(v)["entries"][2]["count"]["add"] = json!(1);
        burst(v)["entries"][3]["count"]["add"] = json!(1);
        v["catalog"]["commands"]["nav.burst"]["arguments"][1]["list"] =
            json!({ "min": 1, "max": 6 });
    });
    // A fixed count takes exactly that many.
    assert_one(Code::ValueRange, &format!("{BURST}/entries/3/count"), |v| {
        with_lists(v);
        burst(v)["entries"][3]["count"] = json!({ "kind": "fixed", "count": 6 });
    });
    assert_eq!(
        problems(|v| {
            with_lists(v);
            burst(v)["entries"][3]["count"] = json!({ "kind": "fixed", "count": 6 });
            v["catalog"]["commands"]["nav.burst"]["arguments"][1]["list"] =
                json!({ "min": 6, "max": 6 });
        }),
        vec![]
    );
    // Records: each list they take.
    let count = format!("{ROUTE}/entries/2/count");
    assert_eq!(
        problems(|v| {
            with_lists(v);
            route(v)["entries"][1]["size_bits"] = json!(2);
        }),
        vec![
            (Code::ValueRange, count.clone()),
            (Code::ValueRange, count.clone()),
            (Code::ValueRange, count)
        ]
    );
}

#[test]
fn an_integer_argument_without_a_range_fits_a_field_as_wide_as_its_type() {
    // lab.load's slot is a u64 with a range, into an 8-bit field. Without
    // the range, a 64-bit field holds every u64, as a 64-bit int field
    // holds every i64; a 32-bit field doesn't.
    let unranged = |v: &mut Value, ty: &str, field_type: &str, bits: u32| {
        let argument = &mut v["catalog"]["commands"]["eps.load_table"]["arguments"][1];
        argument.as_object_mut().unwrap().remove("range");
        argument.as_object_mut().unwrap().remove("default");
        argument["type"] = json!(ty);
        let field = &mut v["sets"][0]["commands"][0]["entries"][1];
        field["type"] = json!(field_type);
        field["size_bits"] = json!(bits);
    };
    assert_eq!(problems(|v| unranged(v, "u64", "uint", 64)), vec![]);
    assert_eq!(problems(|v| unranged(v, "i64", "int", 64)), vec![]);
    assert_one(
        Code::ValueRange,
        "/sets/0/commands/0/entries/1/argument",
        |v| unranged(v, "u64", "uint", 32),
    );
    assert_one(
        Code::ValueRange,
        "/sets/0/commands/0/entries/1/argument",
        |v| unranged(v, "i64", "uint", 64),
    );
}

#[test]
fn a_record_type_two_packets_use_is_reported_once() {
    let problems = problems(|v| {
        with_lists(v);
        let mut copy = route(v).clone();
        copy["name"] = json!("ROUTE_AGAIN");
        copy["canonical"] = json!("nav.route_again");
        copy["entries"][0]["value"] = json!(42);
        set_x(v)["commands"].as_array_mut().unwrap().push(copy);
        let command = v["catalog"]["commands"]["nav.route"].clone();
        v["catalog"]["commands"]["nav.route_again"] = command;
        // Both commands' alt has no range, and a u16 can't hold every u64.
        for name in ["nav.route", "nav.route_again"] {
            v["catalog"]["commands"][name]["arguments"][2]
                .as_object_mut()
                .unwrap()
                .remove("range");
        }
    });
    assert_eq!(
        problems,
        vec![(Code::ValueRange, format!("{WAYPOINT}/entries/3/argument"))]
    );
}

#[test]
fn records_take_list_arguments_and_constants() {
    assert_one(
        Code::CommandShape,
        &format!("{ROUTE}/entries/2/argument"),
        |v| {
            with_lists(v);
            route(v)["entries"][2]["argument"] = json!("lat");
        },
    );
    assert_one(Code::NoValue, &format!("{WAYPOINT}/entries/0"), |v| {
        with_lists(v);
        set_x(v)["types"]["waypoint"]["entries"][0]
            .as_object_mut()
            .unwrap()
            .remove("value");
    });
    assert_one(
        Code::CommandShape,
        &format!("{WAYPOINT}/entries/0/target"),
        |v| {
            with_lists(v);
            let kind = &mut set_x(v)["types"]["waypoint"]["entries"][0];
            kind.as_object_mut().unwrap().remove("value");
            kind["target"] = json!(true);
        },
    );
    assert_one(Code::CommandShape, &format!("{WAYPOINT}/entries/4"), |v| {
        with_lists(v);
        set_x(v)["types"]["waypoint"]["entries"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "kind": "struct", "name": "inner", "struct": "vec3_i32" }));
    });
    // Records with nothing but constants have no length.
    assert_one(Code::NoValue, &format!("{ROUTE}/entries/2"), |v| {
        with_lists(v);
        set_x(v)["types"]["waypoint"]["entries"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
        v["catalog"]["commands"]["nav.route"]["arguments"] = json!([]);
    });
    // A field of a record doesn't take its length from another; the field
    // it would take it from isn't echoed as having no value.
    assert_one(
        Code::CommandShape,
        &format!("{WAYPOINT}/entries/4/length"),
        |v| {
            with_lists(v);
            let entries = set_x(v)["types"]["waypoint"]["entries"]
                .as_array_mut()
                .unwrap();
            entries[0].as_object_mut().unwrap().remove("value");
            entries.push(json!({ "kind": "field", "name": "tag", "type": "string",
                "length": { "kind": "field", "field": "kind" }, "value": "x" }));
        },
    );
    // A struct type holds command records or telemetry.
    assert_one(Code::CommandShape, WAYPOINT, |v| {
        with_lists(v);
        set_x(v)["types"]["pair"] = json!({ "entries": [
            { "kind": "struct", "name": "point", "struct": "waypoint" }
        ] });
    });
}

#[test]
fn a_count_field_counts_arrays_and_a_length_field_one_field() {
    // Two arrays sharing a count are in the fixture; a count that is also
    // a length isn't.
    assert_one(
        Code::CommandShape,
        &format!("{BURST}/entries/4/length/field"),
        |v| {
            with_lists(v);
            burst(v)["entries"].as_array_mut().unwrap().push(json!({
                "kind": "field", "name": "note", "type": "bytes",
                "length": { "kind": "field", "field": "n" } }));
            v["catalog"]["commands"]["nav.burst"]["arguments"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "name": "note", "type": "bytes" }));
            burst(v)["entries"][4]["argument"] = json!("note");
        },
    );
}

#[test]
fn telemetry_arrays_take_no_command_keys() {
    let array = json!({ "kind": "array", "name": "levels", "count": { "kind": "fixed", "count": 2 },
        "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } });
    let levels = "/sets/0/types/levels/entries/0";
    assert_one(Code::CommandOnly, &format!("{levels}/argument"), |v| {
        let mut array = array.clone();
        array["argument"] = json!("mode");
        set_x(v)["types"]["levels"] = json!({ "entries": [array] });
    });
}

/// A telemetry field or scalar element that maps a param through a
/// conversion that doesn't invert exactly takes an inverse, for encoding
/// telemetry (IR 2.4); no other telemetry entry does.
#[test]
fn telemetry_takes_an_inverse_where_encoding_needs_one() {
    let linear = json!({ "kind": "linear", "scale": 2.0, "offset": 0.0 });
    let poly = json!({ "kind": "poly", "coefficients": [0.5, 2] });
    // HK's samples map eps.bus_current through a polynomial.
    assert_eq!(
        problems(|v| hk(v)["entries"][5]["element"]["inverse"] = linear.clone()),
        []
    );
    // And bus_counts maps eps.bus_voltage, through one here.
    assert_eq!(
        problems(|v| {
            hk(v)["entries"][0]["conversion"] = poly.clone();
            hk(v)["entries"][0]["inverse"] = linear.clone();
        }),
        []
    );
    // Its linear conversion inverts exactly, and needs none.
    assert_one(
        Code::ConversionType,
        "/sets/0/packets/0/entries/0/inverse",
        |v| hk(v)["entries"][0]["inverse"] = linear.clone(),
    );
    // flags maps no param, so encoding takes its raw value.
    assert_one(
        Code::ConversionType,
        "/sets/0/packets/0/entries/3/inverse",
        |v| {
            hk(v)["entries"][3]["conversion"] = poly.clone();
            hk(v)["entries"][3]["inverse"] = linear.clone();
        },
    );
    // An unconverted element that maps no param, in a struct type: both.
    let levels = "/sets/0/types/levels/entries/0/element/inverse";
    assert_eq!(
        problems(|v| {
            let array = json!({ "kind": "array", "name": "levels",
                "count": { "kind": "fixed", "count": 2 },
                "element": { "kind": "scalar", "type": "uint", "size_bits": 8,
                             "inverse": linear.clone() } });
            set_x(v)["types"]["levels"] = json!({ "entries": [array] });
        }),
        [
            (Code::ConversionType, levels.to_string()),
            (Code::ConversionType, levels.to_string()),
        ]
    );
}

#[test]
fn an_inverse_is_checked_as_a_conversion() {
    assert_one(
        Code::NotSorted,
        "/sets/0/commands/1/entries/2/inverse/points/1/raw",
        |v| {
            set_mode_packet(v)["entries"][2]["inverse"] = json!({ "kind": "table", "points": [
                { "raw": 3600, "value": 36000 }, { "raw": 0, "value": 0 }
            ] });
        },
    );
}

/// HK's packet P (vendor_x_v2, binary) with `cols` and an array `grid` of
/// two arrays of bytes, the inner ones counted as `inner` says.
fn grid(inner: Value) -> Value {
    let mut element = json!({ "kind": "array",
                              "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } });
    if !inner.is_null() {
        element["count"] = inner;
    }
    json!({ "kind": "array", "name": "grid", "count": { "kind": "fixed", "count": 2 },
            "element": element })
}

#[test]
fn an_array_of_arrays_counts_its_inner_arrays() {
    let with_cols = |grid: Value| one(json!([uint("cols", 8), grid]));
    assert_eq!(
        with_cols(grid(json!({ "kind": "fixed", "count": 3 }))),
        vec![]
    );
    assert_eq!(
        with_cols(grid(json!({ "kind": "field", "field": "cols", "add": 1 }))),
        vec![]
    );
    // Only an entry runs to the end of its container.
    assert_eq!(
        with_cols(grid(json!({ "kind": "remaining" }))),
        vec![(Code::ReadsToEnd, entry(1, "/element/count"))]
    );
    // A binary array says how many elements it has, at every level.
    assert_eq!(
        with_cols(grid(Value::Null)),
        vec![(Code::WrongEncoding, entry(1, "/element/count"))]
    );
    // Inner arrays of no elements are elements that take no bits.
    assert_eq!(
        with_cols(grid(json!({ "kind": "fixed", "count": 0 }))),
        vec![(Code::FieldSize, entry(1, "/element"))]
    );
    // An inner count comes from an earlier field of the entry's container.
    let later = one(json!([
        grid(json!({ "kind": "field", "field": "cols" })),
        uint("cols", 8)
    ]));
    assert_eq!(later.len(), 1, "{later:?}");
    assert_eq!(later[0].1, entry(0, "/element/count/field"));
    // Rows a field counts can be empty, so they can't run to the end.
    let mut to_end = grid(json!({ "kind": "field", "field": "cols" }));
    to_end["count"] = json!({ "kind": "remaining" });
    assert_eq!(
        with_cols(to_end),
        vec![(Code::FieldSize, entry(1, "/count"))]
    );
    // A JSON array's arrays are as long as the document makes them.
    let found = problems(|v| {
        let set = &mut v["sets"][1];
        set["packets"][0]["entries"].as_array_mut().unwrap().push(
            json!({ "kind": "array", "name": "m", "pointer": "/m",
                          "element": { "kind": "array", "count": { "kind": "fixed", "count": 2 },
                                       "element": { "kind": "scalar", "type": "float" } } }),
        );
    });
    let at = fixture()["sets"][1]["packets"][0]["entries"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(
        found,
        vec![(
            Code::WrongEncoding,
            format!("/sets/1/packets/0/entries/{at}/element/count")
        )]
    );
}

#[test]
fn an_array_of_arrays_maps_its_innermost_scalars() {
    let mut mapped = grid(json!({ "kind": "fixed", "count": 3 }));
    mapped["element"]["element"]["unit"] = json!("A");
    mapped["canonical"] = json!("eps.bus_current");
    assert_eq!(one(json!([mapped.clone()])), vec![]);
    // Its elements aren't one sequence in time.
    mapped["sample_interval_ms"] = json!(10.0);
    assert_eq!(
        one(json!([mapped])),
        vec![(Code::SampleInterval, entry(0, "/sample_interval_ms"))]
    );
}

#[test]
fn a_composite_names_an_element_of_an_array_of_arrays_by_every_index() {
    let packet = |members: [&str; 3]| {
        let mut grid = grid(json!({ "kind": "fixed", "count": 3 }));
        grid["element"]["element"]["unit"] = json!("m");
        layout_composite(grid, json!(members))
    };
    assert_eq!(
        problems(packet(["grid[1][0]", "grid[1][1]", "grid[1][2]"])),
        vec![]
    );
    for (members, message) in [
        (
            ["grid[1]", "grid[1][1]", "grid[1][2]"],
            "grid[1]: grid takes 2 indexes (one per dimension), not 1",
        ),
        (
            ["grid[1][0][0]", "grid[1][1]", "grid[1][2]"],
            "grid[1][0][0]: grid takes 2 indexes (one per dimension), not 3",
        ),
        (
            ["grid[2][0]", "grid[1][1]", "grid[1][2]"],
            "grid[2][0]: grid has 2 elements, so [2] is past the end",
        ),
        (
            ["grid[1][3]", "grid[1][1]", "grid[1][2]"],
            "grid[1][3]: the arrays in grid have 3 elements, so [3] is past the end",
        ),
        (
            ["grid[1][01]", "grid[1][1]", "grid[1][2]"],
            "\"grid[1][01]\" in grid[1][01] isn't name[index] with a plain decimal index (no \
             sign or leading zeros), one per dimension",
        ),
    ] {
        let found = messages(packet(members));
        assert!(
            found.iter().any(|m| m.contains(message)),
            "{members:?}: {found:?}"
        );
    }
    // A count from a field varies, so no member can name an element by it.
    let found = messages(|v| {
        let mut grid = grid(json!({ "kind": "field", "field": "cols" }));
        grid["element"]["element"]["unit"] = json!("m");
        let mut packet = json!({ "name": "P", "identify": { "apid": 1 },
                                 "entries": [uint("cols", 8), grid] });
        packet["composites"] = json!([{ "canonical": "nav.pos_ecef", "frame": "ECEF",
                                        "members": ["grid[1][0]", "grid[1][1]", "grid[1][2]"] }]);
        with_packets(vec![packet])(v);
    });
    assert!(
        found.iter().any(|m| m.contains(
            "grid[1][0]: the arrays in grid have a varying number of elements, so a member \
             can't name one by index"
        )),
        "{found:?}"
    );
}

/// Packet P with `entry` and an ECEF composite of these members.
fn layout_composite(entry: Value, members: Value) -> impl FnOnce(&mut Value) {
    let mut packet = json!({ "name": "P", "identify": { "apid": 1 }, "entries": [entry] });
    packet["composites"] =
        json!([{ "canonical": "nav.pos_ecef", "frame": "ECEF", "members": members }]);
    with_packets(vec![packet])
}

#[test]
fn an_array_of_arrays_starts_its_innermost_elements_where_they_need() {
    // odd is 12 bits and starts on a byte, so the second of a pair can't.
    let odd = |v: &mut Value| {
        set_x(v)["types"]["odd"] = json!({ "entries": [
            { "kind": "field", "name": "tag", "type": "string",
              "length": { "kind": "fixed", "bytes": 1 } },
            uint("nibble", 4)
        ] });
    };
    let pairs = |outer: u32| {
        json!([{ "kind": "array", "name": "pairs", "count": { "kind": "fixed", "count": outer },
                 "element": { "kind": "array", "count": { "kind": "fixed", "count": 2 },
                              "element": { "kind": "struct", "name": "odd" } } }])
    };
    let found = messages(|v| {
        odd(v);
        layout(pairs(1))(v);
    });
    assert_eq!(
        found,
        [
            "pairs's innermost elements must each start on a byte, so they and the arrays \
          holding them must be whole bytes (an innermost element is 12 to 12 bits)"
        ]
    );
}

#[test]
fn arrays_of_arrays_count_toward_the_nesting_limit() {
    use super::MAX_NESTING;
    let deep = |levels: usize| {
        let mut element = json!({ "kind": "scalar", "type": "uint", "size_bits": 8 });
        for _ in 0..levels {
            element = json!({ "kind": "array", "count": { "kind": "fixed", "count": 1 },
                              "element": element });
        }
        json!({ "kind": "array", "name": "deep", "count": { "kind": "fixed", "count": 1 },
                "element": element })
    };
    assert_eq!(one(json!([deep(MAX_NESTING)])), vec![]);
    assert_eq!(
        one(json!([deep(MAX_NESTING + 1)])),
        vec![(Code::NestingDepth, entry(0, "/element"))]
    );
    // In a struct type, with the types it holds: t0 holds an array of
    // arrays of t1, which is a level of its own.
    let chained = |levels: usize| {
        move |v: &mut Value| {
            let mut element = json!({ "kind": "struct", "name": "t1" });
            for _ in 0..levels {
                element = json!({ "kind": "array", "count": { "kind": "fixed", "count": 1 },
                                  "element": element });
            }
            set_x(v)["types"]["t0"] = json!({ "entries": [
                { "kind": "array", "name": "a", "count": { "kind": "fixed", "count": 1 },
                  "element": element }
            ] });
            set_x(v)["types"]["t1"] = json!({ "entries": [uint("x", 8)] });
        }
    };
    assert_eq!(problems(chained(MAX_NESTING - 2)), vec![]);
    assert_eq!(
        problems(chained(MAX_NESTING - 1)),
        vec![(Code::NestingDepth, "/sets/0/types/t0".to_string())]
    );
}

#[test]
fn a_command_array_of_arrays_takes_a_list_of_lists() {
    // CONFIGURE's taps as rows of two values each.
    let rows = |v: &mut Value| {
        let taps = &mut v["sets"][5]["commands"][0]["entries"][6];
        let element = taps["element"].take();
        taps["element"] = json!({ "kind": "array", "count": { "kind": "fixed", "count": 2 },
                                  "element": element });
    };
    fn taps(v: &mut Value) -> &mut Value {
        &mut v["catalog"]["commands"]["sink.configure"]["arguments"][3]
    }
    // A list of values for an array of arrays: the levels disagree.
    assert_eq!(
        messages(rows),
        vec![
            "argument taps's list is 1 level deep and array taps has 2 levels; a list takes an \
             `each` for each level past the first"
        ]
    );
    assert_one(
        Code::CanonicalType,
        "/sets/5/commands/0/entries/6/argument",
        rows,
    );
    // A list of lists, each as long as a row.
    let lists = |v: &mut Value| {
        rows(v);
        taps(v)["list"]["each"] = json!({ "min": 2, "max": 2 });
        taps(v)["default"] = json!([[1, 2]]);
    };
    assert_eq!(problems(lists), vec![]);
    // A row's bounds fit its count: exactly 2 here.
    let found = messages(|v| {
        lists(v);
        taps(v)["list"]["each"] = json!({ "min": 1, "max": 2 });
    });
    assert_eq!(
        found,
        vec![
            "each list 1 level into argument taps takes 1 to 2 values, but each of array taps's \
             arrays there holds exactly 2; give its `each` bounds the array can hold"
        ]
    );
    // And a list of lists for an array of values disagrees too.
    assert_one(
        Code::CanonicalType,
        "/sets/5/commands/0/entries/6/argument",
        |v| {
            taps(v)["list"]["each"] = json!({ "min": 2, "max": 2 });
            taps(v)["default"] = json!([[1, 2]]);
        },
    );
}

/// The fixture with nav.grid, whose argument `cells` is rows of values
/// that GRID encodes, two count fields giving the rows and their length.
fn with_grid(v: &mut Value) {
    with_lists(v);
    v["catalog"]["commands"]["nav.grid"] = json!({ "arguments": [
        { "name": "cells", "type": "i64", "range": { "min": -100, "max": 100 },
          "list": { "max": 4, "each": { "min": 1, "max": 3 } } }
    ] });
    set_x(v)["commands"].as_array_mut().unwrap().push(
        json!({ "name": "GRID", "canonical": "nav.grid", "metadata": { "apid": 300 },
        "entries": [
            { "kind": "field", "name": "opcode", "type": "uint", "size_bits": 8, "value": 42 },
            { "kind": "field", "name": "rows", "type": "uint", "size_bits": 8 },
            { "kind": "field", "name": "cols", "type": "uint", "size_bits": 2 },
            { "kind": "padding", "size_bits": 6 },
            { "kind": "array", "name": "cells", "count": { "kind": "field", "field": "rows" },
              "element": { "kind": "array", "count": { "kind": "field", "field": "cols" },
                           "element": { "kind": "scalar", "type": "int", "size_bits": 16 } },
              "argument": "cells" }
        ] }),
    );
}

fn cells(v: &mut Value) -> &mut Value {
    &mut v["catalog"]["commands"]["nav.grid"]["arguments"][0]
}

const GRID: &str = "/sets/0/commands/4";
const CELLS: &str = "/catalog/commands/nav.grid/arguments/0";

#[test]
fn a_list_of_lists_fits_each_level_of_its_array() {
    assert_eq!(problems(with_grid), vec![]);
    // A count field counts every row, so a row holds a value at least: one
    // of none takes no bits.
    let found = messages(|v| {
        with_grid(v);
        cells(v)["list"]["each"] = json!({ "max": 3 });
    });
    assert_eq!(
        found,
        vec![
            "each list 1 level into argument cells takes up to 3 values, but cols counts every \
             one, and a list of no values takes no bits, which decoding refuses (empty_element); \
             give its `each` bounds the array can hold"
        ]
    );
    let at = format!("{GRID}/entries/4/element/count");
    assert_one(Code::ValueRange, &at, |v| {
        with_grid(v);
        cells(v)["list"]["each"] = json!({ "max": 3 });
    });
    // And no more than its count field holds.
    assert_one(Code::ValueRange, &at, |v| {
        with_grid(v);
        cells(v)["list"]["each"] = json!({ "min": 1, "max": 4 });
    });
    assert_one(Code::ValueRange, &at, |v| {
        with_grid(v);
        cells(v)["list"]["each"] = json!({ "min": 1 });
    });
    // The outer level is checked as a list of values is.
    assert_one(Code::ValueRange, &format!("{GRID}/entries/4/count"), |v| {
        with_grid(v);
        cells(v)["list"]["max"] = json!(300);
    });
    // Three levels of lists for two of arrays.
    assert_one(
        Code::CanonicalType,
        &format!("{GRID}/entries/4/argument"),
        |v| {
            with_grid(v);
            cells(v)["list"]["each"]["each"] = json!({ "min": 1 });
        },
    );
    // A list too deep is reported once, with the catalog.
    let mut deep = json!({});
    for _ in 0..31 {
        deep = json!({ "each": deep });
    }
    let list = json!({ "max": 4, "each": { "min": 1, "max": 3, "each": deep } });
    assert_one(Code::NestingDepth, &format!("{CELLS}/list"), |v| {
        with_grid(v);
        cells(v)["list"] = list;
    });
    // A JSON array's arrays hold any number of values.
    let json_grid = |v: &mut Value| {
        v["catalog"]["commands"]["nav.grid"] = json!({ "arguments": [
            { "name": "cells", "type": "i64", "list": { "each": {} } }
        ] });
        v["sets"][1]["commands"].as_array_mut().unwrap().push(
            json!({ "name": "GRID", "canonical": "nav.grid",
                    "entries": [
                        { "kind": "field", "name": "op", "type": "string", "pointer": "/op",
                          "value": "grid" },
                        { "kind": "array", "name": "cells", "pointer": "/cells",
                          "element": { "kind": "array",
                                       "element": { "kind": "scalar", "type": "int" } },
                          "argument": "cells" }
                    ] }),
        );
    };
    assert_eq!(problems(json_grid), vec![]);
}

#[test]
fn defaults_of_lists_of_lists_encode_together() {
    let defaulted = |default: Value| {
        move |v: &mut Value| {
            with_grid(v);
            cells(v)["default"] = default;
        }
    };
    assert_eq!(problems(defaulted(json!([[1, 2], [3, 4]]))), vec![]);
    assert_eq!(problems(defaulted(json!([]))), vec![]);
    // Each value checked as a single default is, named by its indexes.
    assert_one(
        Code::DefaultValue,
        &format!("{CELLS}/default/1/0"),
        defaulted(json!([[1, 2], [300, 4]])),
    );
    // cols counts every row, so the rows of a default have one length.
    assert_eq!(
        messages(defaulted(json!([[1, 2], [3]]))),
        vec![
            "list cells's default holds lists of 1 and 2 values, and cols counts every one of \
             them; lists a field counts have one length"
        ]
    );
    assert_one(
        Code::DefaultValue,
        &format!("{GRID}/entries/4"),
        defaulted(json!([[1, 2], [3]])),
    );
    // A row's field shares its count with another array's: the two
    // defaults give it one count.
    let shared = |v: &mut Value| {
        with_grid(v);
        cells(v)["default"] = json!([[1, 2]]);
        v["catalog"]["commands"]["nav.grid"]["arguments"]
            .as_array_mut()
            .unwrap()
            .push(
                json!({ "name": "gains", "type": "i64", "range": { "min": -100, "max": 100 },
                          "list": { "max": 3 }, "default": [1, 2, 3] }),
            );
        set_x(v)["commands"][4]["entries"].as_array_mut().unwrap().push(
            json!({ "kind": "array", "name": "gains", "count": { "kind": "field", "field": "cols" },
                    "element": { "kind": "scalar", "type": "int", "size_bits": 8 },
                    "argument": "gains" }),
        );
    };
    assert_one(Code::DefaultValue, &format!("{GRID}/entries/5"), shared);
}

#[test]
fn records_in_an_array_of_arrays_take_lists_of_lists_of_one_shape() {
    // ROUTE's waypoints as legs of up to three waypoints each.
    let legs = |v: &mut Value| {
        with_lists(v);
        let route = route(v);
        route["entries"].as_array_mut().unwrap().insert(
            2,
            json!({ "kind": "field", "name": "stops", "type": "uint", "size_bits": 8 }),
        );
        route["entries"][3]["element"] = json!({ "kind": "array",
            "count": { "kind": "field", "field": "stops" },
            "element": { "kind": "struct", "name": "waypoint" } });
        for argument in v["catalog"]["commands"]["nav.route"]["arguments"]
            .as_array_mut()
            .unwrap()
        {
            argument["list"]["each"] = json!({ "min": 1, "max": 3 });
        }
    };
    assert_eq!(problems(legs), vec![]);
    fn argument(v: &mut Value, index: usize) -> &mut Value {
        &mut v["catalog"]["commands"]["nav.route"]["arguments"][index]
    }
    // A record field's list is as deep as the arrays its records are in.
    assert_one(
        Code::CanonicalType,
        &format!("{WAYPOINT}/entries/2/argument"),
        |v| {
            legs(v);
            argument(v, 1)["list"]
                .as_object_mut()
                .unwrap()
                .remove("each");
        },
    );
    // Their defaults fill the same records, so they have one shape.
    let found = messages(|v| {
        legs(v);
        argument(v, 0)["default"] = json!([[1.0], [2.0, 3.0]]);
        argument(v, 1)["default"] = json!([[1.0, 2.0], [3.0]]);
        argument(v, 2)["default"] = json!([[1], [2, 3]]);
    });
    assert_eq!(
        found,
        vec![
            "the defaults of lists lat and lon, which fill array waypoints's records, hold lists \
             of different lengths; lists that fill the same records have the same shape"
        ]
    );
}

#[test]
fn a_list_of_lists_in_the_catalog() {
    // nav.grid is in the catalog only, so these are the catalog's checks.
    let grid = |list: Value, default: Option<Value>| {
        move |v: &mut Value| {
            let mut argument = json!({ "name": "cells", "type": "i64",
                                       "range": { "min": -100, "max": 100 }, "list": list });
            if let Some(default) = default {
                argument["default"] = default;
            }
            v["catalog"]["commands"]["nav.grid"] = json!({ "arguments": [argument] });
        }
    };
    let list = json!({ "max": 4, "each": { "min": 1, "max": 3 } });
    assert_eq!(problems(grid(list.clone(), None)), vec![]);
    assert_eq!(
        problems(grid(list.clone(), Some(json!([[1], [2, 3, 4]])))),
        vec![]
    );
    // `each` keeps a list's rules.
    assert_one(
        Code::ExplicitDefault,
        &format!("{CELLS}/list/each/min"),
        grid(json!({ "each": { "min": 0 } }), None),
    );
    assert_one(
        Code::LimitsOrder,
        &format!("{CELLS}/list/each"),
        grid(json!({ "each": { "min": 4, "max": 3 } }), None),
    );
    // A default as deep as the list, each list within its bounds.
    let found = messages(grid(list.clone(), Some(json!([[1], [2, 3, 4, 5]]))));
    assert_eq!(
        found,
        vec!["argument cells's default[1] has 4 values, and each list there takes 1 to 3"]
    );
    assert_one(
        Code::DefaultValue,
        &format!("{CELLS}/default/1"),
        grid(list.clone(), Some(json!([[1], [2, 3, 4, 5]]))),
    );
    assert_eq!(
        messages(grid(list.clone(), Some(json!([[1], 2])))),
        vec!["argument cells's default is a list of lists, not of single values"]
    );
    assert_one(
        Code::DefaultValue,
        &format!("{CELLS}/default/1"),
        grid(list.clone(), Some(json!([[1], 2]))),
    );
    assert_eq!(
        messages(grid(list, Some(json!([[1], [[2]]])))),
        vec!["argument cells's default[1] is a list of single values, not of lists"]
    );
    // Lists nest no deeper than arrays and struct types can.
    let mut deep = json!({});
    for _ in 0..32 {
        deep = json!({ "each": deep });
    }
    assert_one(
        Code::NestingDepth,
        &format!("{CELLS}/list"),
        grid(deep, None),
    );
    let mut deepest = json!({});
    for _ in 0..31 {
        deepest = json!({ "each": deepest });
    }
    assert_eq!(problems(grid(deepest, None)), vec![]);
}

/// Command packets told apart only by a string constant that runs to the
/// end, which compares the whole ending (`spec/encoding.md` §7.2).
#[test]
fn a_string_that_runs_to_the_end_tells_command_packets_apart() {
    let writer = |variables: [Value; 2]| {
        let packets: Vec<Value> = variables
            .into_iter()
            .enumerate()
            .map(|(index, variable)| {
                json!({ "name": format!("W{index}"), "canonical": format!("adcs.write{index}"),
                        "entries": [
                    { "kind": "field", "name": "opcode", "type": "uint", "size_bits": 8,
                      "value": 1 },
                    variable
                ] })
            })
            .collect();
        json!({
            "mdl_version": "2.0",
            "catalog": { "commands": { "adcs.write0": {}, "adcs.write1": {} } },
            "families": [{ "name": "writer", "encoding": "binary", "byte_order": "little",
                           "alias": { "kind": "fixed", "value": "W1" } }],
            "sets": [{ "name": "writer_v1", "family": "writer", "commands": packets }]
        })
    };
    let ending = |value: &str| {
        json!({ "kind": "field", "name": "variable", "type": "string", "text": "ascii",
                "length": { "kind": "remaining" }, "value": value })
    };
    let fixed = |value: &str| {
        json!({ "kind": "field", "name": "variable", "type": "string", "text": "ascii",
                "length": { "kind": "fixed", "bytes": value.len() }, "value": value })
    };
    let found = |bundle_json: Value| match validate(bundle(bundle_json)) {
        Ok(_) => Vec::new(),
        Err(diagnostics) => diagnostics
            .iter()
            .map(|d| (d.code, d.path.clone()))
            .collect(),
    };
    // A name and a longer one it begins, and an empty name, tell packets
    // apart.
    assert_eq!(
        found(writer([ending("rate"), ending("rate_limit")])),
        vec![]
    );
    assert_eq!(found(writer([ending(""), ending("rate")])), vec![]);
    // One name twice doesn't.
    assert_eq!(
        found(writer([ending("rate"), ending("rate")])),
        vec![(Code::AmbiguousIdentify, "/sets/0/commands/1".to_string())]
    );
    // Nor does a fixed-length constant at the same position: a different
    // key, though both are "rate".
    assert_eq!(
        found(writer([fixed("rate"), ending("rate_limit")])),
        vec![(Code::AmbiguousIdentify, "/sets/0/commands/1".to_string())]
    );
    // An ending after a value of varying length has no position a decoder
    // knows, so it's no key.
    let after = |value: &str| {
        let mut packet = writer([ending(value), ending(value)])["sets"][0]["commands"][0].clone();
        packet["entries"].as_array_mut().unwrap().insert(
            1,
            json!({ "kind": "field", "name": "tag", "type": "string", "text": "ascii",
                    "length": { "kind": "terminator", "byte": 0 }, "value": "t" }),
        );
        packet
    };
    let mut varying = writer([ending("a"), ending("b")]);
    varying["sets"][0]["commands"][0] = after("rate");
    varying["sets"][0]["commands"][1] = after("rate_limit");
    varying["sets"][0]["commands"][1]["name"] = json!("W1");
    varying["sets"][0]["commands"][1]["canonical"] = json!("adcs.write1");
    assert_eq!(
        found(varying),
        vec![(Code::AmbiguousIdentify, "/sets/0/commands/1".to_string())]
    );
}

// ---- Packet lengths a field holds (IR 2.5) ----

/// vendor_x_v2's one packet `P`, with `extra` keys and these entries; the
/// family's alias reads bits 48 to 63.
fn length_packet(entries: Value, length: Value, extra: Value) -> impl FnOnce(&mut Value) {
    let mut packet =
        json!({ "name": "P", "identify": { "apid": 1 }, "length": length, "entries": entries });
    for (key, value) in extra.as_object().cloned().unwrap_or_default() {
        packet[key] = value;
    }
    with_packets(vec![packet])
}

fn length_problems(entries: Value, length: Value) -> Vec<(Code, String)> {
    problems(length_packet(entries, length, json!({})))
}

fn by_len(extra: Value) -> Value {
    let mut length = json!({ "kind": "field", "field": "len" });
    for (key, value) in extra.as_object().cloned().unwrap_or_default() {
        length[key] = value;
    }
    length
}

const LENGTH_FIELD: &str = "/sets/0/packets/0/length/field";

#[test]
fn a_length_field_is_an_unconditional_uint_at_a_static_position() {
    let fields = || json!([uint("ver", 8), uint("len", 16), uint("x", 8)]);
    assert_eq!(
        length_problems(fields(), by_len(json!({ "add": 7 }))),
        vec![]
    );
    assert_eq!(
        length_problems(fields(), by_len(json!({ "multiply": 2, "add": -3 }))),
        vec![]
    );
    // The field must be there, at the packet's top level.
    assert_eq!(
        length_problems(fields(), json!({ "kind": "field", "field": "nope" })),
        vec![(Code::UnknownEntry, LENGTH_FIELD.to_string())]
    );
    assert_eq!(
        length_problems(
            json!([uint("ver", 8), { "kind": "field", "name": "len", "type": "int",
                                    "size_bits": 16 }]),
            by_len(json!({}))
        ),
        vec![(Code::ReferenceType, LENGTH_FIELD.to_string())]
    );
    assert_eq!(
        length_problems(
            json!([
                uint("ver", 8),
                when(uint("len", 16), on("ver", "eq", json!(1)))
            ]),
            by_len(json!({}))
        ),
        vec![(Code::ReferenceType, LENGTH_FIELD.to_string())]
    );
    // After a string whose length varies, it has no static position, so it
    // can't be read before the packet's length is known; offset_bits gives
    // it one.
    let after_string = |len: Value| {
        json!([
            uint("n", 8),
            { "kind": "field", "name": "s", "type": "string",
              "length": { "kind": "field", "field": "n" } },
            len
        ])
    };
    assert_eq!(
        length_problems(after_string(uint("len", 16)), by_len(json!({}))),
        vec![(Code::ReferenceType, LENGTH_FIELD.to_string())]
    );
    assert_eq!(
        length_problems(
            json!([uint("n", 8), at(uint("len", 16), 8),
                   { "kind": "field", "name": "s", "type": "string",
                     "offset_bits": 24, "length": { "kind": "field", "field": "n" } }]),
            by_len(json!({}))
        ),
        vec![]
    );
    // The scale spells no default, and multiplies by at least 1.
    assert_eq!(
        length_problems(fields(), by_len(json!({ "multiply": 1, "add": 0 }))),
        vec![
            (
                Code::ExplicitDefault,
                "/sets/0/packets/0/length/add".to_string()
            ),
            (
                Code::ExplicitDefault,
                "/sets/0/packets/0/length/multiply".to_string()
            ),
        ]
    );
    assert_eq!(
        length_problems(fields(), by_len(json!({ "multiply": 0 }))),
        vec![(
            Code::FieldSize,
            "/sets/0/packets/0/length/multiply".to_string()
        )]
    );
    // Its largest length is at most 2^64 - 1 bytes. (Past the alias, which
    // reads bits 48 to 63.)
    let wide = || json!([at(uint("len", 64), 64)]);
    assert_eq!(
        length_problems(wide(), by_len(json!({ "add": 7 }))),
        vec![(Code::FieldSize, "/sets/0/packets/0/length".to_string())]
    );
    assert_eq!(
        length_problems(wide(), by_len(json!({ "add": -7 }))),
        vec![]
    );
}

#[test]
fn a_length_field_holds_the_packets_length_alone() {
    // No entry takes its count or length from it, and no condition reads
    // it: encoding works it out from the entries present.
    assert_eq!(
        length_problems(
            json!([uint("len", 16),
                   { "kind": "field", "name": "s", "type": "string",
                     "length": { "kind": "field", "field": "len" } }]),
            by_len(json!({}))
        ),
        vec![(Code::ReferenceType, LENGTH_FIELD.to_string())]
    );
    assert_eq!(
        length_problems(
            json!([uint("len", 16),
                   { "kind": "array", "name": "xs", "count": { "kind": "field", "field": "len" },
                     "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } }]),
            by_len(json!({}))
        ),
        vec![(Code::ReferenceType, LENGTH_FIELD.to_string())]
    );
    assert_eq!(
        length_problems(
            json!([
                uint("len", 16),
                when(uint("x", 8), on("len", "gt", json!(4)))
            ]),
            by_len(json!({}))
        ),
        vec![(Code::ReferenceType, LENGTH_FIELD.to_string())]
    );
    // Nor a field's invalid_when (IR 2.6), the length field's own included.
    for entries in [
        json!([
            uint("len", 16),
            invalid_when(uint("x", 8), on("len", "gt", json!(4)))
        ]),
        json!([invalid_when(uint("len", 16), on("len", "eq", json!(0)))]),
    ] {
        assert_eq!(
            length_problems(entries, by_len(json!({}))),
            vec![(Code::ReferenceType, LENGTH_FIELD.to_string())]
        );
    }
    assert_eq!(
        messages(length_packet(
            json!([
                uint("len", 16),
                invalid_when(uint("x", 8), on("len", "gt", json!(4)))
            ]),
            by_len(json!({})),
            json!({})
        )),
        [
            "len holds the packet's length, which encoding works out from the entries present, \
             so x's invalid_when can't read it"
        ]
    );
    // Nor is it an identify key, whose value is fixed.
    assert_eq!(
        problems(length_packet(
            json!([uint("len", 16)]),
            by_len(json!({})),
            json!({ "identify": { "apid": 1, "len": 3 } })
        )),
        vec![(Code::ReferenceType, LENGTH_FIELD.to_string())]
    );
    // Nor in bits a locator reads: the family's alias reads 48 to 63.
    assert_eq!(
        length_problems(json!([at(uint("len", 16), 40)]), by_len(json!({}))),
        vec![(Code::ReferenceType, LENGTH_FIELD.to_string())]
    );
    assert_eq!(
        length_problems(json!([at(uint("len", 16), 32)]), by_len(json!({}))),
        vec![]
    );
    // A bytes alias (IR 2.6) reads its bytes the same way: 64 to 79 here.
    let bytes_alias = |offset: u32| {
        move |v: &mut Value| {
            length_packet(
                json!([at(uint("len", 16), offset)]),
                by_len(json!({})),
                json!({}),
            )(v);
            v["families"][0]["alias"] =
                json!({ "kind": "bytes", "offset_bits": 64, "bytes": 2, "form": "hex" });
        }
    };
    assert_eq!(
        problems(bytes_alias(72)),
        vec![(Code::ReferenceType, LENGTH_FIELD.to_string())]
    );
    assert_eq!(problems(bytes_alias(80)), vec![]);
}

#[test]
fn a_length_field_is_no_clock() {
    // vendor_x_v2's elapsed time reads each packet's time_field.
    let packet = json!({ "name": "P", "identify": { "apid": 1 }, "time_field": "t",
                         "length": { "kind": "field", "field": "t" },
                         "entries": [uint("t", 32)] });
    assert_eq!(
        problems(|v| {
            set_x(v)["packets"] = json!([packet]);
            set_x(v)["time"] = json!({ "kind": "elapsed", "unit": "s", "epoch": "1970-01-01T00:00:00Z",
                        "scale": "utc" });
        }),
        vec![(Code::ReferenceType, LENGTH_FIELD.to_string())]
    );
}

#[test]
fn command_packets_take_a_length_too() {
    let with_len = |length: Value, len: Value| {
        move |v: &mut Value| {
            let packet = set_mode_packet(v);
            packet["length"] = length;
            packet["entries"].as_array_mut().unwrap().insert(1, len);
        }
    };
    let len = || uint("len", 16);
    assert_eq!(
        problems(with_len(
            json!({ "kind": "field", "field": "len", "add": 3 }),
            len()
        )),
        vec![]
    );
    // The field takes its value from nowhere else.
    let mut argument = len();
    argument["argument"] = json!("delay_s");
    assert!(
        problems(with_len(
            json!({ "kind": "field", "field": "len" }),
            argument
        ))
        .contains(&(
            Code::CommandShape,
            "/sets/0/commands/1/entries/1".to_string()
        ))
    );
    let mut constant = len();
    constant["value"] = json!(9);
    assert_eq!(
        problems(with_len(
            json!({ "kind": "field", "field": "len" }),
            constant
        )),
        vec![(
            Code::CommandShape,
            "/sets/0/commands/1/entries/1".to_string()
        )]
    );
    // A field with no length kind naming it gets no value.
    assert_eq!(
        problems(with_len(json!({ "kind": "at_least", "bytes": 4 }), len())),
        vec![(Code::NoValue, "/sets/0/commands/1/entries/1".to_string())]
    );
    // Its entries fit an exact length: opcode, mode and delay are 4 bytes,
    // the checksum 2 more.
    assert_eq!(
        problems(|v| {
            set_mode_packet(v)["length"] = json!({ "kind": "exact", "bytes": 6 });
        }),
        vec![]
    );
    assert_eq!(
        problems(|v| {
            set_mode_packet(v)["length"] = json!({ "kind": "exact", "bytes": 5 });
        }),
        vec![(
            Code::OutOfBounds,
            "/sets/0/commands/1/entries/3".to_string()
        )]
    );
    // Only binary payloads have a length.
    assert_eq!(
        problems(|v| {
            v["sets"][1]["commands"][0]["length"] = json!({ "kind": "at_least", "bytes": 4 });
        }),
        vec![(Code::WrongEncoding, "/sets/1/commands/0/length".to_string())]
    );
}

/// The fixture's SET_MODE command packet in its first set, given this
/// significance and these verifiers.
fn verified(significance: Value, verifiers: Value) -> impl FnOnce(&mut Value) {
    move |v: &mut Value| {
        let packet = &mut v["sets"][0]["commands"][1];
        assert_eq!(packet["name"], "SET_MODE");
        if !significance.is_null() {
            packet["significance"] = significance;
        }
        packet["verifiers"] = verifiers;
    }
}

/// A verifier at `stage` looking for `when` from 0 to 5 s after release.
fn verifier(stage: &str, when: Value) -> Value {
    json!({ "stage": stage, "when": when,
            "window": { "start_ms": 0, "stop_ms": 5000, "relative_to": "release" } })
}

fn compare(param: &str, op: &str, value: Value) -> Value {
    json!({ "kind": "compare", "param": param, "op": op, "value": value })
}

#[test]
fn significance_and_verifiers_read_the_catalog_and_the_set() {
    let every_kind = json!([
        { "stage": "accepted", "name": "ack", "description": "The acknowledgement packet",
          "when": { "kind": "packet", "packet": "HK" },
          "window": { "start_ms": 0, "stop_ms": 2000, "relative_to": "release" } },
        verifier("execution", compare("eps.mode", "eq", json!("SAFE"))),
        verifier("complete", json!({ "kind": "all", "conditions": [
            compare("eps.bus_voltage", "ge", json!(6.5)),
            compare("eps.bus_current", "lt", json!(3)),
            compare("sink.count", "lt", json!(10)),
            compare("sink.armed", "ne", json!(true)),
            compare("sink.label", "eq", json!("ready")),
            compare("sink.raw", "eq", json!("00ff")),
        ] })),
        verifier("failed", json!({ "kind": "any", "conditions": [
            { "kind": "change", "param": "sink.count", "by": -1 },
            { "kind": "change", "param": "eps.bus_current", "by": 0.5 },
        ] })),
        { "stage": "queued", "when": { "kind": "packet", "packet": "HK" },
          "window": { "start_ms": 1500.5, "stop_ms": 1500.5, "relative_to": "last_passed" } },
    ]);
    let significance = json!({ "level": "critical", "reason": "Changes the power mode" });
    assert_eq!(problems(verified(significance, every_kind)), vec![]);

    let at = |rest: &str| format!("/sets/0/commands/1/{rest}");
    let one = |when: Value| verified(Value::Null, json!([verifier("complete", when)]));
    let cases = [
        (
            one(compare("eps.nope", "eq", json!(1))),
            Code::UnknownCanonical,
            at("verifiers/0/when/param"),
        ),
        (
            one(json!({ "kind": "packet", "packet": "NOPE" })),
            Code::UnknownPacket,
            at("verifiers/0/when/packet"),
        ),
        (
            one(compare("eps.mode", "eq", json!("OFF"))),
            Code::UnknownState,
            at("verifiers/0/when/value"),
        ),
        (
            one(compare("eps.mode", "lt", json!("SAFE"))),
            Code::VerifierCondition,
            at("verifiers/0/when/op"),
        ),
        (
            one(compare("sink.count", "mask_any", json!(1))),
            Code::VerifierCondition,
            at("verifiers/0/when/op"),
        ),
        (
            one(compare("eps.bus_voltage", "eq", json!("high"))),
            Code::VerifierCondition,
            at("verifiers/0/when/value"),
        ),
        (
            one(compare("sink.count", "eq", json!(1.5))),
            Code::VerifierCondition,
            at("verifiers/0/when/value"),
        ),
        (
            one(compare("sink.count", "eq", json!("12"))),
            Code::IntegerAsString,
            at("verifiers/0/when/value"),
        ),
        (
            one(compare("sink.count", "eq", json!("9223372036854775808"))),
            Code::VerifierCondition,
            at("verifiers/0/when/value"),
        ),
        (
            one(compare("sink.raw", "eq", json!("0FF"))),
            Code::VerifierCondition,
            at("verifiers/0/when/value"),
        ),
        (
            one(compare("sink.raw", "eq", json!("0ff"))),
            Code::VerifierCondition,
            at("verifiers/0/when/value"),
        ),
        (
            one(compare("sink.label", "ge", json!("a"))),
            Code::VerifierCondition,
            at("verifiers/0/when/op"),
        ),
        (
            one(compare("nav.pos_ecef", "eq", json!(1))),
            Code::VerifierCondition,
            at("verifiers/0/when/param"),
        ),
        (
            one(json!({ "kind": "change", "param": "eps.mode", "by": 1 })),
            Code::VerifierCondition,
            at("verifiers/0/when/param"),
        ),
        (
            one(json!({ "kind": "change", "param": "sink.count", "by": 0 })),
            Code::VerifierCondition,
            at("verifiers/0/when/by"),
        ),
        (
            one(json!({ "kind": "all", "conditions": [] })),
            Code::Empty,
            at("verifiers/0/when/conditions"),
        ),
    ];
    for (index, (edit, code, path)) in cases.into_iter().enumerate() {
        assert_eq!(problems(edit), vec![(code, path)], "case {index}");
    }
    // Nested, a condition is placed where it is.
    assert_eq!(
        problems(one(json!({ "kind": "any", "conditions": [
            compare("eps.mode", "eq", json!("SAFE")),
            { "kind": "all", "conditions": [compare("eps.nope", "eq", json!(1))] },
        ] }))),
        vec![(
            Code::UnknownCanonical,
            at("verifiers/0/when/conditions/1/conditions/0/param")
        )]
    );

    // Windows open at or after 0 and close at or after they open.
    let window = |start: f64, stop: f64| {
        verified(
            Value::Null,
            json!([{ "stage": "complete", "when": { "kind": "packet", "packet": "HK" },
                     "window": { "start_ms": start, "stop_ms": stop,
                                 "relative_to": "release" } }]),
        )
    };
    assert_eq!(
        problems(window(-1.0, 10.0)),
        vec![(Code::CheckWindow, at("verifiers/0/window/start_ms"))]
    );
    assert_eq!(
        problems(window(10.0, 9.5)),
        vec![(Code::CheckWindow, at("verifiers/0/window/stop_ms"))]
    );

    // Names are one line of text, and differ; descriptions and reasons
    // aren't empty.
    let named = |names: [&str; 2]| {
        verified(
            Value::Null,
            json!([
                { "stage": "accepted", "name": names[0],
                  "when": { "kind": "packet", "packet": "HK" },
                  "window": { "start_ms": 0, "stop_ms": 1, "relative_to": "release" } },
                { "stage": "complete", "name": names[1],
                  "when": { "kind": "packet", "packet": "HK" },
                  "window": { "start_ms": 0, "stop_ms": 1, "relative_to": "release" } },
            ]),
        )
    };
    assert_eq!(
        problems(named(["ack", "ack"])),
        vec![(Code::DuplicateName, at("verifiers/1/name"))]
    );
    assert_eq!(
        problems(named(["ack", "done\tnow"])),
        vec![(Code::InvalidName, at("verifiers/1/name"))]
    );
    assert_eq!(
        problems(named([" ack", "done"])),
        vec![(Code::InvalidName, at("verifiers/0/name"))]
    );
    assert_eq!(
        problems(named(["", "done"])),
        vec![(Code::Empty, at("verifiers/0/name"))]
    );
    assert_eq!(
        problems(verified(
            json!({ "level": "watch", "reason": "" }),
            json!([])
        )),
        vec![(Code::Empty, at("significance/reason"))]
    );
    let mut described = verifier("accepted", json!({ "kind": "packet", "packet": "HK" }));
    described["description"] = json!("");
    assert_eq!(
        problems(verified(Value::Null, json!([described]))),
        vec![(Code::Empty, at("verifiers/0/description"))]
    );
}

/// A time param, a command with a time argument, and the IR version that
/// has them (2.6).
fn with_time(v: &mut Value) {
    v["mdl_version"] = json!("2.6");
    v["catalog"]["params"]["obc.time"] = json!({ "type": "time" });
    v["catalog"]["commands"]["obc.exec_at"] = json!({
        "arguments": [{ "name": "at", "type": "time", "default": "2026-01-01T00:00:00Z" }]
    });
}

/// Where HK's time field goes: before its last entry, which reads to the
/// end.
fn hk_time_index() -> usize {
    fixture()["sets"][0]["packets"][0]["entries"]
        .as_array()
        .unwrap()
        .len()
        - 1
}

fn hk_time_path(rest: &str) -> String {
    format!("/sets/0/packets/0/entries/{}{rest}", hk_time_index())
}

/// A CCSDS time code (4 coarse and 2 fine bytes from 1958 on TAI).
fn cuc_conversion() -> Value {
    json!({ "kind": "time", "epoch": "1958-01-01T00:00:00Z", "scale": "tai", "unit": "s",
            "fraction_bits": 16 })
}

/// The bundle with time added: HK gains `field` before its last entry, BUS
/// a text time, PING's time field restates its count, and set 0 a command
/// packet whose `at` field encodes the time argument.
fn timed(field: Value) -> impl FnOnce(&mut Value) {
    move |v: &mut Value| {
        with_time(v);
        let at = hk_time_index();
        hk(v)["entries"].as_array_mut().unwrap().insert(at, field);
        v["sets"][1]["packets"][0]["entries"]
            .as_array_mut()
            .unwrap()
            .push(
                json!({ "kind": "field", "name": "at", "type": "string", "pointer": "/at",
                          "conversion": { "kind": "time" }, "canonical": "obc.time" }),
            );
        v["sets"][3]["packets"][0]["entries"][0]["conversion"] = json!({
            "kind": "time", "epoch": "1970-01-01T00:00:00Z", "scale": "utc", "unit": "ms"
        });
        v["sets"][3]["packets"][0]["entries"][0]["canonical"] = json!("obc.time");
        set_x(v)["commands"].as_array_mut().unwrap().push(json!({
            "name": "EXEC_AT", "canonical": "obc.exec_at", "metadata": { "apid": 301 },
            "entries": [
                { "kind": "field", "name": "opcode", "type": "uint", "size_bits": 8,
                  "value": 27 },
                { "kind": "field", "name": "at", "type": "uint", "size_bits": 48,
                  "conversion": cuc_conversion(), "argument": "at" }
            ]
        }));
    }
}

fn hk_time_field(conversion: Value) -> Value {
    json!({ "kind": "field", "name": "t", "type": "uint", "size_bits": 48,
            "conversion": conversion, "canonical": "obc.time" })
}

const EXEC_AT: &str = "/sets/0/commands/2";

#[test]
fn time_params_and_arguments_are_valid() {
    assert_eq!(problems(timed(hk_time_field(cuc_conversion()))), []);
    // A float count, and an int one.
    let float = json!({ "kind": "field", "name": "t", "type": "float", "size_bits": 64,
                        "conversion": { "kind": "time", "epoch": "1970-01-01T00:00:00Z",
                                        "scale": "utc", "unit": "s" },
                        "canonical": "obc.time" });
    assert_eq!(problems(timed(float)), []);
    let int = json!({ "kind": "field", "name": "t", "type": "int", "size_bits": 32,
                      "conversion": { "kind": "time", "epoch": "2026-01-01T00:00:00Z",
                                      "scale": "gps", "unit": "us" } });
    assert_eq!(problems(timed(int)), []);
}

#[test]
fn a_time_conversion_counts_with_every_key_or_reads_text_with_none() {
    let edited = |edit: fn(&mut Value)| {
        let mut conversion = cuc_conversion();
        edit(&mut conversion);
        timed(hk_time_field(conversion))
    };
    let at = |rest: &str| hk_time_path(&format!("/conversion{rest}"));
    assert_one(
        Code::ConversionType,
        &at(""),
        edited(|c| {
            c.as_object_mut().unwrap().remove("scale");
        }),
    );
    let mut value = fixture();
    edited(|c| {
        c.as_object_mut().unwrap().remove("scale");
    })(&mut value);
    let messages: Vec<String> = validate(bundle(value))
        .unwrap_err()
        .iter()
        .map(|d| d.message.clone())
        .collect();
    assert_eq!(
        messages,
        [
            "a time conversion that counts gives epoch, scale and unit (one of text gives none), \
             and this one has no scale"
        ]
    );
    assert_one(
        Code::InvalidEpoch,
        &at("/epoch"),
        edited(|c| c["epoch"] = json!("1958-01-01T00:00:00.0Z")),
    );
    assert_one(
        Code::ExplicitDefault,
        &at("/fraction_bits"),
        edited(|c| c["fraction_bits"] = json!(0)),
    );
    assert_one(
        Code::ValueRange,
        &at("/fraction_bits"),
        edited(|c| c["fraction_bits"] = json!(65)),
    );
    // Text has no fraction bits, and needs a string field.
    let text_bits = json!({ "kind": "time", "fraction_bits": 8 });
    assert_eq!(
        problems(timed(hk_time_field(text_bits))),
        [
            (Code::ConversionType, at("")),
            (Code::ConversionType, at("/fraction_bits")),
        ]
    );
    assert_one(
        Code::ConversionType,
        &at(""),
        timed(hk_time_field(json!({ "kind": "time" }))),
    );
    // A count needs a number, and a float holds its own fraction.
    let counted_text = json!({ "kind": "field", "name": "t", "type": "string",
                               "length": { "kind": "fixed", "bytes": 8 },
                               "conversion": cuc_conversion(), "canonical": "obc.time" });
    assert_one(Code::ConversionType, &at(""), timed(counted_text));
    let float = json!({ "kind": "field", "name": "t", "type": "float", "size_bits": 64,
                        "conversion": cuc_conversion(), "canonical": "obc.time" });
    assert_one(Code::ConversionType, &at("/fraction_bits"), timed(float));
}

#[test]
fn a_time_maps_only_a_time_param_and_has_no_unit() {
    let mut with_unit = hk_time_field(cuc_conversion());
    with_unit["unit"] = json!("s");
    assert_one(
        Code::ConversionType,
        &hk_time_path("/unit"),
        timed(with_unit),
    );
    let mut to_volts = hk_time_field(cuc_conversion());
    to_volts["canonical"] = json!("eps.old_voltage");
    assert_one(
        Code::CanonicalType,
        &hk_time_path("/canonical"),
        timed(to_volts),
    );
    let plain = json!({ "kind": "field", "name": "t", "type": "uint", "size_bits": 48,
                        "canonical": "obc.time" });
    assert_one(
        Code::CanonicalType,
        &hk_time_path("/canonical"),
        timed(plain),
    );
    // Nor has an array's elements, which are times as a field is.
    let array = |unit: Option<&str>| {
        let mut element = json!({ "kind": "scalar", "type": "uint", "size_bits": 48,
                                  "conversion": cuc_conversion() });
        if let Some(unit) = unit {
            element["unit"] = json!(unit);
        }
        json!({ "kind": "array", "name": "t", "count": { "kind": "fixed", "count": 2 },
                "element": element, "canonical": "obc.time" })
    };
    assert_eq!(problems(timed(array(None))), []);
    assert_one(
        Code::ConversionType,
        &hk_time_path("/element/unit"),
        timed(array(Some("s"))),
    );
    // A time isn't a composite's member.
    let field = hk_time_field(cuc_conversion());
    assert!(
        problems(|v| {
            timed(field)(v);
            hk(v)["entries"][hk_time_index()]
                .as_object_mut()
                .unwrap()
                .remove("canonical");
            hk(v)["composites"][0]["members"][0] = json!("t");
        })
        .contains(&(
            Code::CanonicalType,
            "/sets/0/packets/0/composites/0/members/0".to_string()
        ))
    );
}

#[test]
fn time_params_and_arguments_take_no_unit_limits_or_range() {
    let cuc = || timed(hk_time_field(cuc_conversion()));
    let edit = |change: fn(&mut Value)| {
        move |v: &mut Value| {
            cuc()(v);
            change(v);
        }
    };
    assert_one(
        Code::ParamShape,
        "/catalog/params/obc.time/unit",
        edit(|v| v["catalog"]["params"]["obc.time"]["unit"] = json!("s")),
    );
    assert_one(
        Code::ParamShape,
        "/catalog/params/obc.time/limits",
        edit(|v| v["catalog"]["params"]["obc.time"]["limits"] = json!({ "red_high": 1 })),
    );
    let argument = "/catalog/commands/obc.exec_at/arguments/0";
    assert_one(
        Code::ParamShape,
        &format!("{argument}/unit"),
        edit(|v| v["catalog"]["commands"]["obc.exec_at"]["arguments"][0]["unit"] = json!("s")),
    );
    assert_one(
        Code::ParamShape,
        &format!("{argument}/range"),
        edit(|v| {
            v["catalog"]["commands"]["obc.exec_at"]["arguments"][0]["range"] = json!({ "min": 0 });
        }),
    );
    // A default is an instant in MDL's one spelling.
    for default in [
        json!("2026-01-01T00:00:00.000Z"),
        json!(0),
        json!("tomorrow"),
    ] {
        let problems = problems(|v| {
            cuc()(v);
            v["catalog"]["commands"]["obc.exec_at"]["arguments"][0]["default"] = default;
        });
        assert_eq!(
            problems,
            [(Code::DefaultValue, format!("{argument}/default"))]
        );
    }
}

#[test]
fn a_time_argument_is_encoded_through_a_time_conversion() {
    let field = || hk_time_field(cuc_conversion());
    let at_field = format!("{EXEC_AT}/entries/1");
    // Unconverted, the field can't encode it.
    assert_one(
        Code::CanonicalType,
        &format!("{at_field}/argument"),
        |v: &mut Value| {
            timed(field())(v);
            set_x(v)["commands"][2]["entries"][1]
                .as_object_mut()
                .unwrap()
                .remove("conversion");
        },
    );
    // Nor can a time field encode a number.
    assert_one(
        Code::CanonicalType,
        &format!("{at_field}/argument"),
        |v: &mut Value| {
            timed(field())(v);
            v["catalog"]["commands"]["obc.exec_at"]["arguments"][0] =
                json!({ "name": "at", "type": "f64", "range": { "min": 0, "max": 1 } });
        },
    );
    // A time conversion inverts exactly.
    assert_one(
        Code::ConversionType,
        &format!("{at_field}/inverse"),
        |v: &mut Value| {
            timed(field())(v);
            set_x(v)["commands"][2]["entries"][1]["inverse"] =
                json!({ "kind": "linear", "scale": 1.0, "offset": 0.0 });
        },
    );
    // A default the field can't hold, reported where the field encodes it:
    // past 2094, when 32 bits of seconds from 1958 run out.
    assert_one(
        Code::DefaultValue,
        &format!("{at_field}/argument"),
        |v: &mut Value| {
            timed(field())(v);
            v["catalog"]["commands"]["obc.exec_at"]["arguments"][0]["default"] =
                json!("2100-01-01T00:00:00Z");
        },
    );
}

#[test]
fn a_clock_field_with_a_time_conversion_restates_its_count() {
    let field = || hk_time_field(cuc_conversion());
    let ping = "/sets/3/packets/0/entries/0/conversion";
    assert_one(Code::ReferenceType, ping, |v: &mut Value| {
        timed(field())(v);
        v["sets"][3]["packets"][0]["entries"][0]["conversion"]["epoch"] =
            json!("2000-01-01T00:00:00Z");
    });
    for (key, other) in [
        ("scale", json!("tai")),
        ("unit", json!("s")),
        ("fraction_bits", json!(4)),
    ] {
        assert_one(Code::ReferenceType, ping, |v: &mut Value| {
            timed(field())(v);
            v["sets"][3]["packets"][0]["entries"][0]["conversion"][key] = other;
        });
    }
    // A correlation's clock field counts from an epoch, so it may restate
    // it; its boot field, which is the packet's time field here, counts
    // from the boot, so neither may say it counts from one.
    let clock = json!({ "kind": "time", "epoch": "1970-01-01T00:00:00Z", "scale": "utc",
                        "unit": "us" });
    let on_entry = |index: usize, conversion: Value| {
        move |v: &mut Value| {
            timed(field())(v);
            v["sets"][2]["packets"][0]["entries"][index]["conversion"] = conversion;
        }
    };
    assert_eq!(problems(on_entry(0, clock.clone())), []);
    let mut other = clock.clone();
    other["unit"] = json!("ms");
    let entry = |index: usize| format!("/sets/2/packets/0/entries/{index}/conversion");
    assert_one(Code::ReferenceType, &entry(0), on_entry(0, other));
    assert_eq!(
        problems(on_entry(1, clock)),
        [
            (Code::ReferenceType, entry(1)),
            (Code::ReferenceType, entry(1)),
        ]
    );
    assert_one(Code::ReferenceType, ping, |v: &mut Value| {
        timed(field())(v);
        v["sets"][3]["packets"][0]["entries"][0]["conversion"] =
            json!({ "kind": "linear", "scale": 0.001, "offset": 0.0 });
        v["sets"][3]["packets"][0]["entries"][0]
            .as_object_mut()
            .unwrap()
            .remove("canonical");
    });
}

#[test]
fn a_verifier_compares_a_time_param_with_an_instant() {
    let field = || hk_time_field(cuc_conversion());
    let verifier = |op: &str, value: Value| {
        json!([{ "stage": "complete",
                 "when": { "kind": "compare", "param": "obc.time", "op": op, "value": value },
                 "window": { "start_ms": 0, "stop_ms": 1000, "relative_to": "release" } }])
    };
    let with = |verifiers: Value| {
        move |v: &mut Value| {
            timed(field())(v);
            v["mdl_version"] = json!("2.6");
            set_x(v)["commands"][2]["verifiers"] = verifiers;
        }
    };
    assert_eq!(
        problems(with(verifier("ge", json!("2026-01-01T00:00:00Z")))),
        []
    );
    let value = format!("{EXEC_AT}/verifiers/0/when/value");
    assert_one(
        Code::VerifierCondition,
        &value,
        with(verifier("eq", json!("2026-01-01"))),
    );
    assert_one(
        Code::VerifierCondition,
        &value,
        with(verifier("eq", json!(0))),
    );
    let change = json!([{ "stage": "complete",
                          "when": { "kind": "change", "param": "obc.time", "by": 1.0 },
                          "window": { "start_ms": 0, "stop_ms": 1000,
                                      "relative_to": "release" } }]);
    assert_one(
        Code::VerifierCondition,
        &format!("{EXEC_AT}/verifiers/0/when/param"),
        with(change),
    );
}

#[test]
fn a_time_needs_ir_2_6() {
    let read = |edit: &dyn Fn(&mut Value)| {
        let mut value = fixture();
        // Without the fixture's own times, which a reader finds first.
        without_2_6_before_sets(&mut value);
        edit(&mut value);
        value["mdl_version"] = json!("2.5");
        crate::read::read_bundle(&serde_json::to_vec(&value).unwrap()).map(|_| ())
    };
    let path_of = |result: Result<(), crate::read::ReadError>| match result {
        Err(crate::read::ReadError::FeatureVersion { path, .. }) => path,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        path_of(read(&|v| timed(hk_time_field(cuc_conversion()))(v))),
        "/catalog/params/obc.time/type"
    );
    // So does a time argument on its own.
    assert_eq!(
        path_of(read(&|v| {
            with_time(v);
            v["catalog"]["params"]
                .as_object_mut()
                .unwrap()
                .remove("obc.time");
        })),
        "/catalog/commands/obc.exec_at/arguments/0/type"
    );
    // An array's elements' time conversion needs it as a field's does.
    assert_eq!(
        path_of(read(&|v| {
            let at = hk_time_index();
            hk(v)["entries"].as_array_mut().unwrap().insert(
                at,
                json!({ "kind": "array", "name": "t", "count": { "kind": "fixed", "count": 2 },
                        "element": { "kind": "scalar", "type": "uint", "size_bits": 48,
                                     "conversion": cuc_conversion() } }),
            );
        })),
        hk_time_path("/element/conversion/kind")
    );
    // A set's time conversion needs 2.6 on its own.
    assert_eq!(
        path_of(read(&|v| {
            let at = hk_time_index();
            hk(v)["entries"]
                .as_array_mut()
                .unwrap()
                .insert(at, hk_time_field(cuc_conversion()));
            hk(v)["entries"][at]
                .as_object_mut()
                .unwrap()
                .remove("canonical");
        })),
        format!(
            "/sets/0{}",
            &hk_time_path("/conversion/kind")["/sets/0".len()..]
        )
    );
}
