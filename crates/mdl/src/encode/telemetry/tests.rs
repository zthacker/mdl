use serde_json::{Value as Json, json};

use super::*;
use crate::artifact::{Artifacts, Written, build};
use crate::bindings::Bindings;
use crate::ir::{Artifact, TimeUnit};
use crate::read::{Loaded, read_artifact, read_bundle};
use crate::validate::validate;

/// A binary family whose alias is the payload's first byte, and a JSON
/// family whose alias is at `/sat`.
fn bundle() -> Json {
    json!({
        "mdl_version": "2.4",
        "catalog": { "params": {
            "eps.volts": { "type": "f64", "unit": "V" },
            "eps.mode": { "type": "enum", "states": ["SAFE", "NOMINAL"] },
            "eps.temp": { "type": "f64", "unit": "Cel" },
            "eps.heater": { "type": "bool" },
            "adcs.mag": { "type": "vec3", "unit": "nT", "frame": "BODY" },
            "probe.level": { "type": "f64" },
            "x.p": { "type": "u64" },
            "probe.vec": { "type": "vec3", "frame": "BODY" }
        } },
        "families": [
            { "name": "sat", "encoding": "binary", "byte_order": "big",
              "alias": { "kind": "bits", "offset_bits": 0, "size_bits": 8 },
              "metadata": ["apid"] },
            { "name": "probe", "encoding": "json",
              "alias": { "kind": "path", "pointer": "/sat" } }
        ],
        "sets": [
            { "name": "sat_v1", "family": "sat",
              "types": {
                "Pad": { "entries": [ { "kind": "padding", "size_bits": 8 } ] },
                "Outer": { "entries": [
                    { "kind": "array", "name": "inner",
                      "count": { "kind": "fixed", "count": 1 },
                      "element": { "kind": "struct", "name": "Pad" } }
                ] },
                "Val": { "entries": [
                    { "kind": "field", "name": "v", "type": "uint", "size_bits": 8 }
                ] },
                "Spare": { "entries": [
                    { "kind": "padding", "size_bits": 8 },
                    { "kind": "array", "name": "vals",
                      "count": { "kind": "fixed", "count": 0 },
                      "element": { "kind": "struct", "name": "Val" } }
                ] }
              },
              "packets": [
                { "name": "HK", "identify": { "msg": 1, "apid": 100 },
                  "entries": [
                    { "kind": "field", "name": "id", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "msg", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "volts", "type": "uint", "size_bits": 16,
                      "conversion": { "kind": "linear", "scale": 0.001, "offset": 0 },
                      "unit": "V", "canonical": "eps.volts", "invalid": [65535] },
                    { "kind": "field", "name": "mode", "type": "uint", "size_bits": 8,
                      "conversion": { "kind": "states", "states": [
                          { "raw": 0, "name": "SAFE" }, { "raw": 1, "name": "NOMINAL" }] },
                      "canonical": "eps.mode" },
                    { "kind": "field", "name": "temp", "type": "int", "size_bits": 16,
                      "conversion": { "kind": "poly", "coefficients": [0, 0.01, 0.000001] },
                      "inverse": { "kind": "linear", "scale": 100, "offset": 0 },
                      "unit": "Cel", "canonical": "eps.temp" },
                    { "kind": "field", "name": "n", "type": "uint", "size_bits": 8 },
                    { "kind": "array", "name": "samples",
                      "count": { "kind": "field", "field": "n" },
                      "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } },
                    { "kind": "checksum", "name": "crc",
                      "algorithm": { "kind": "crc", "width": 16, "poly": 4129,
                                     "init": 65535, "reflect_in": false,
                                     "reflect_out": false, "xor_out": 0 } }
                  ] },
                { "name": "MAG", "identify": { "msg": 2 },
                  "composites": [
                    { "canonical": "adcs.mag", "frame": "BODY", "members": ["mx", "my", "mz"] }
                  ],
                  "entries": [
                    { "kind": "field", "name": "id", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "msg", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "mx", "type": "int", "size_bits": 16, "unit": "nT" },
                    { "kind": "field", "name": "my", "type": "int", "size_bits": 16, "unit": "nT" },
                    { "kind": "field", "name": "mz", "type": "int", "size_bits": 16, "unit": "nT" }
                  ] },
                { "name": "HEATER", "identify": { "msg": 3 },
                  "entries": [
                    { "kind": "field", "name": "id", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "msg", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "on", "type": "uint", "size_bits": 8,
                      "canonical": "eps.heater", "invalid": [1] }
                  ] },
                { "name": "GAP", "identify": { "msg": 5 },
                  "entries": [
                    { "kind": "field", "name": "msg", "type": "uint", "size_bits": 8,
                      "offset_bits": 8 }
                  ] },
                { "name": "WIDE", "identify": { "msg": 6 },
                  "entries": [
                    { "kind": "field", "name": "hdr", "type": "uint", "size_bits": 4,
                      "offset_bits": 4 },
                    { "kind": "field", "name": "msg", "type": "uint", "size_bits": 8 }
                  ] },
                { "name": "COND", "identify": { "msg": 7 },
                  "entries": [
                    { "kind": "field", "name": "id", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "msg", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "n", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "sel", "type": "uint", "size_bits": 8 },
                    { "kind": "array", "name": "arr",
                      "count": { "kind": "field", "field": "n" },
                      "element": { "kind": "scalar", "type": "uint", "size_bits": 8 },
                      "canonical": "x.p",
                      "when": { "kind": "compare", "field": "sel", "op": "eq", "value": 1 } }
                  ] },
                { "name": "PADS", "identify": { "msg": 8 },
                  "entries": [
                    { "kind": "field", "name": "id", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "msg", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "n", "type": "uint", "size_bits": 32 },
                    { "kind": "array", "name": "recs",
                      "count": { "kind": "field", "field": "n" },
                      "element": { "kind": "struct", "name": "Pad" } }
                  ] },
                { "name": "NEST", "identify": { "msg": 9 },
                  "entries": [
                    { "kind": "field", "name": "id", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "msg", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "n", "type": "uint", "size_bits": 32 },
                    { "kind": "array", "name": "outers",
                      "count": { "kind": "field", "field": "n" },
                      "element": { "kind": "struct", "name": "Outer" } }
                  ] },
                { "name": "EMPTY", "identify": { "msg": 10 },
                  "entries": [
                    { "kind": "field", "name": "id", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "msg", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "n", "type": "uint", "size_bits": 32 },
                    { "kind": "array", "name": "nones",
                      "count": { "kind": "field", "field": "n" },
                      "element": { "kind": "struct", "name": "Spare" } }
                  ] },
                { "name": "ANY",
                  "entries": [
                    { "kind": "field", "name": "id", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "tag", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "rest", "type": "bytes",
                      "length": { "kind": "fixed", "bytes": 6 } }
                  ] }
            ] },
            { "name": "probe_v1", "family": "probe",
              "types": {
                "Rec": { "entries": [
                    { "kind": "field", "name": "id", "type": "uint", "pointer": "/id" },
                    { "kind": "struct", "name": "opt", "struct": "Opt", "pointer": "/o",
                      "optional": true }
                ] },
                "Opt": { "entries": [
                    { "kind": "field", "name": "v", "type": "float", "pointer": "/v",
                      "canonical": "probe.level" }
                ] }
              },
              "packets": [
                { "name": "J", "identify": { "/kind": "hk" },
                  "entries": [
                    { "kind": "field", "name": "v", "type": "float", "pointer": "/v",
                      "unit": "V", "canonical": "eps.volts" },
                    { "kind": "field", "name": "note", "type": "string",
                      "pointer": "/note", "optional": true }
                  ] },
                { "name": "REC", "identify": { "/kind": "rec" },
                  "entries": [
                    { "kind": "array", "name": "rs", "pointer": "/r",
                      "element": { "kind": "struct", "name": "Rec" } }
                  ] },
                { "name": "ARR", "identify": { "/kind": "arr" },
                  "composites": [
                    { "canonical": "probe.vec", "frame": "BODY",
                      "members": ["levels[0]", "levels[1]", "levels[2]"] }
                  ],
                  "entries": [
                    { "kind": "array", "name": "levels", "pointer": "/l",
                      "element": { "kind": "scalar", "type": "float" },
                      "canonical": "probe.level" }
                  ] }
            ] }
        ]
    })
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

fn sets_of(bundle: &Json, family: &str) -> FamilySets {
    let artifacts = artifacts_of(bundle);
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

fn hk() -> TelemetryRequest {
    TelemetryRequest::new("sat_v1", "HK", 7_u64)
        .with_param("eps.volts", SampleValue::F64(28.5))
        .with_param("eps.mode", SampleValue::Enum("NOMINAL".to_string()))
        .with_param("eps.temp", SampleValue::F64(21.5))
        .with_raw(
            "samples",
            RawValue::List(vec![RawValue::Integer(9), RawValue::Integer(8)]),
        )
}

fn code(result: Result<EncodedTelemetry<'_>, TelemetryError>) -> &'static str {
    match result {
        Ok(_) => "ok",
        Err(error) => error.code(),
    }
}

/// The alias, the identify key and its metadata, the count and the
/// checksum come from the definitions; params go through their
/// conversions, the IR 2.4 inverse among them. Worked out by hand: volts
/// 28.5 V is 28500 (0x6f54) at 0.001; temp 21.5 °C is 2150 (0x0866)
/// through the inverse; the CRC-16/CCITT-FALSE of the first 10 bytes,
/// 0x05fd, by a separate implementation checked against its check value
/// (0x29b1 for "123456789").
#[test]
fn a_packet_encodes_from_params_and_definitions() {
    let sets = sets_of(&bundle(), "sat");
    let encoded = sets.encode_telemetry(&hk()).unwrap();
    assert_eq!(
        encoded.payload,
        [
            0x07, 0x01, 0x6f, 0x54, 0x01, 0x08, 0x66, 0x02, 0x09, 0x08, 0x05, 0xfd
        ]
    );
    assert_eq!(
        encoded.metadata,
        [("apid".to_string(), MetadataValue::Int(100))]
    );
    assert_eq!(encoded.record.get("n"), Some(&Value::Uint(2)));
    assert_eq!(encoded.record.get("crc"), Some(&Value::Uint(0x05fd)));
}

#[test]
fn a_composite_fills_its_members() {
    let sets = sets_of(&bundle(), "sat");
    let mag = TelemetryRequest::new("sat_v1", "MAG", 7_u64).with_param(
        "adcs.mag",
        SampleValue::Vec3 {
            frame: Frame::Body,
            x: 100.0,
            y: -200.0,
            z: 300.0,
        },
    );
    let encoded = sets.encode_telemetry(&mag).unwrap();
    assert_eq!(
        encoded.payload,
        [0x07, 0x02, 0x00, 0x64, 0xff, 0x38, 0x01, 0x2c]
    );
    let wrong = TelemetryRequest::new("sat_v1", "MAG", 7_u64).with_param(
        "adcs.mag",
        SampleValue::Vec3 {
            frame: Frame::Ned,
            x: 1.0,
            y: 2.0,
            z: 3.0,
        },
    );
    assert_eq!(code(sets.encode_telemetry(&wrong)), "wrong_type");
    // The members can't be given raw as well.
    assert_eq!(
        code(sets.encode_telemetry(&mag.clone().with_raw("mx", RawValue::Integer(100)))),
        "duplicate_value"
    );
}

/// Composites the request gives that share a member each give it a value,
/// so they must agree on its raw value (`duplicate_value`): neither is left
/// out.
#[test]
fn composites_that_share_a_member_agree_on_it() {
    let mut bundle = bundle();
    bundle["catalog"]["params"]["adcs.field"] =
        json!({ "type": "vec3", "unit": "uT", "frame": "BODY" });
    let mag = bundle["sets"][0]["packets"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|packet| packet["name"] == "MAG")
        .unwrap();
    mag["composites"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "canonical": "adcs.field", "frame": "BODY", "members": ["mx", "my", "mz"] }));
    let sets = sets_of(&bundle, "sat");
    let body = |x: f64, y: f64, z: f64| SampleValue::Vec3 {
        frame: Frame::Body,
        x,
        y,
        z,
    };
    let request = |field: SampleValue| {
        TelemetryRequest::new("sat_v1", "MAG", 7_u64)
            .with_param("adcs.mag", body(100.0, -200.0, 300.0))
            .with_param("adcs.field", field)
    };
    let agreed = request(body(0.1, -0.2, 0.3));
    assert_eq!(
        sets.encode_telemetry(&agreed).unwrap().payload,
        [0x07, 0x02, 0x00, 0x64, 0xff, 0x38, 0x01, 0x2c]
    );
    let error = sets
        .encode_telemetry(&request(body(0.1, -0.2, 0.301)))
        .unwrap_err();
    assert_eq!(error.code(), "duplicate_value");
    assert_eq!(
        error.to_string(),
        "packet MAG, mz: it's given more than one value: composite adcs.field's member \
         (raw 301) and composite adcs.mag's member (raw 300)"
    );
    let error = sets
        .encode_telemetry(&agreed.with_raw("mx", RawValue::Integer(100)))
        .unwrap_err();
    assert_eq!(error.code(), "duplicate_value");
    assert!(error.to_string().ends_with(
        "a raw value and composite adcs.field's member and composite adcs.mag's member"
    ));
}

/// What decoding gives two composites of one member agrees, though a float
/// in kilometers can come back a bit from where it started: the raw value
/// is the one that decodes to both.
#[test]
fn composites_in_two_units_agree_as_decoded() {
    let float = |name: &str| json!({ "kind": "field", "name": name, "type": "float", "size_bits": 64, "unit": "m" });
    let sets = sets_of(
        &json!({
            "mdl_version": "2.4",
            "catalog": { "params": {
                "nav.a_km": { "type": "vec3", "unit": "km", "frame": "ECEF" },
                "nav.b_m": { "type": "vec3", "unit": "m", "frame": "ECEF" }
            } },
            "families": [{ "name": "two", "encoding": "binary", "byte_order": "big",
                           "alias": { "kind": "fixed", "value": "T" } }],
            "sets": [{ "name": "two_v1", "family": "two", "packets": [{
                "name": "P",
                "entries": [float("x"), float("y"), float("z")],
                "composites": [
                    { "canonical": "nav.a_km", "frame": "ECEF", "members": ["x", "y", "z"] },
                    { "canonical": "nav.b_m", "frame": "ECEF", "members": ["x", "y", "z"] }
                ]
            }] }]
        }),
        "two",
    );
    let vec3 = |[x, y, z]: [f64; 3]| SampleValue::Vec3 {
        frame: Frame::Ecef,
        x,
        y,
        z,
    };
    let mut apart = 0;
    for step in 1..2000 {
        let raw = [1.0, -7.3, 6378.137].map(|scale| scale * f64::from(step) / 7.0);
        let km = raw.map(|x| convert_between(x, Some("m"), Some("km")).unwrap());
        let back = km.map(|x| convert_between(x, Some("km"), Some("m")).unwrap());
        apart += usize::from(back != raw);
        let request = TelemetryRequest::new("two_v1", "P", NativeId::from_text("T"))
            .with_param("nav.a_km", vec3(km))
            .with_param("nav.b_m", vec3(raw));
        let expected: Vec<u8> = raw.iter().flat_map(|x| x.to_be_bytes()).collect();
        assert_eq!(sets.encode_telemetry(&request).unwrap().payload, expected);
    }
    assert!(apart > 0, "no value shows the rounding");
}

#[test]
fn values_the_definitions_fix_must_agree() {
    let sets = sets_of(&bundle(), "sat");
    // Given what they fix, they're accepted; given otherwise, refused.
    assert_eq!(
        code(sets.encode_telemetry(&hk().with_raw("msg", RawValue::Integer(1)))),
        "ok"
    );
    assert_eq!(
        code(sets.encode_telemetry(&hk().with_raw("msg", RawValue::Integer(2)))),
        "wrong_constant"
    );
    assert_eq!(
        code(sets.encode_telemetry(&hk().with_raw("n", RawValue::Integer(3)))),
        "wrong_constant"
    );
    assert_eq!(
        code(sets.encode_telemetry(&hk().with_raw("crc", RawValue::Integer(1)))),
        "wrong_constant"
    );
    assert_eq!(
        code(sets.encode_telemetry(&hk().with_raw("id", RawValue::Integer(8)))),
        "wrong_constant"
    );
}

/// A param's value for a field the definitions fix agrees only when
/// decoding the fixed raw value gives it (`spec/encoding.md` §9.3): one
/// that rounds to the raw value is refused, as decoding never gives it. A
/// composite's member agrees through the raw value it gives.
#[test]
fn a_param_agrees_with_a_fixed_value_only_as_decoding_gives_it() {
    let bundle = json!({
        "mdl_version": "2.6",
        "catalog": { "params": {
            "k.level": { "type": "f64" },
            "k.at": { "type": "time" },
            "k.on": { "type": "bool" },
            "k.vec": { "type": "vec3", "frame": "BODY" }
        } },
        "families": [ { "name": "k", "encoding": "binary", "byte_order": "big",
                        "alias": { "kind": "fixed", "value": "k-1" } } ],
        "sets": [ { "name": "k_v1", "family": "k", "packets": [
            { "name": "LEVEL", "identify": { "id": 2 }, "entries": [
                { "kind": "field", "name": "id", "type": "uint", "size_bits": 8,
                  "conversion": { "kind": "linear", "scale": 0.5, "offset": 0 },
                  "canonical": "k.level" } ] },
            { "name": "AT", "identify": { "id": 3 }, "entries": [
                { "kind": "field", "name": "id", "type": "uint", "size_bits": 8,
                  "conversion": { "kind": "time", "epoch": "2026-01-01T00:00:00Z",
                                  "scale": "utc", "unit": "ms" },
                  "canonical": "k.at" } ] },
            { "name": "ON", "identify": { "id": 5 }, "entries": [
                { "kind": "field", "name": "id", "type": "uint", "size_bits": 8,
                  "canonical": "k.on" } ] },
            { "name": "VEC", "identify": { "id": 4 },
              "composites": [ { "canonical": "k.vec", "frame": "BODY",
                                "members": ["id", "y", "z"] } ],
              "entries": [
                { "kind": "field", "name": "id", "type": "uint", "size_bits": 8,
                  "conversion": { "kind": "linear", "scale": 0.5, "offset": 0 } },
                { "kind": "field", "name": "y", "type": "uint", "size_bits": 8 },
                { "kind": "field", "name": "z", "type": "uint", "size_bits": 8 } ] }
        ] } ]
    });
    let sets = sets_of(&bundle, "k");
    let encode = |packet: &str, param: &str, value: SampleValue| {
        let request = TelemetryRequest::new("k_v1", packet, NativeId::from_text("k-1"))
            .with_param(param, value);
        code(sets.encode_telemetry(&request))
    };
    // The key 2 decodes to 1.0; 1.1 encodes to 2.2, rounded to 2.
    assert_eq!(encode("LEVEL", "k.level", SampleValue::F64(1.0)), "ok");
    assert_eq!(
        encode("LEVEL", "k.level", SampleValue::F64(1.1)),
        "wrong_constant"
    );
    // The key 3 decodes to 3 ms after the epoch; 3.4 ms is nearest it.
    let at = |text: &str| SampleValue::Time(instant(text));
    assert_eq!(encode("AT", "k.at", at("2026-01-01T00:00:00.003Z")), "ok");
    assert_eq!(
        encode("AT", "k.at", at("2026-01-01T00:00:00.0034Z")),
        "wrong_constant"
    );
    // A bool param reads the key 5 as true, which encodes to 1.
    assert_eq!(encode("ON", "k.on", SampleValue::Bool(true)), "ok");
    assert_eq!(
        encode("ON", "k.on", SampleValue::Bool(false)),
        "wrong_constant"
    );
    // The member on the key 4 takes 2.0 and 2.1 alike, both the raw 4;
    // 2.4 gives 4.8, rounded to 5.
    let vec = |x: f64| SampleValue::Vec3 {
        frame: Frame::Body,
        x,
        y: 3.0,
        z: 4.0,
    };
    assert_eq!(encode("VEC", "k.vec", vec(2.0)), "ok");
    assert_eq!(encode("VEC", "k.vec", vec(2.1)), "ok");
    assert_eq!(encode("VEC", "k.vec", vec(2.4)), "wrong_constant");
}

/// A set of identify values (IR 2.6) fixes no value: the field that reads
/// it takes the value given, which must be one of the set, and a value a
/// more specific packet matches decodes as that packet
/// (`spec/encoding.md` §9.3, §9.6). Metadata, and a pointer no field is
/// at, have nothing to take a value from.
#[test]
fn a_set_of_identify_values_takes_a_value_given_from_it() {
    let kind = json!({ "kind": "field", "name": "kind", "type": "uint", "size_bits": 8,
                       "canonical": "k.kind" });
    let v = json!({ "kind": "field", "name": "v", "type": "uint", "size_bits": 8 });
    let packet = |name: &str, set: Json| {
        json!({ "name": name, "identify": { "kind": set },
                                                 "entries": [kind.clone(), v.clone()] })
    };
    let bundle = json!({
        "mdl_version": "2.6",
        "catalog": { "params": { "k.kind": { "type": "u64" } } },
        "families": [
            { "name": "k", "encoding": "binary", "byte_order": "big",
              "alias": { "kind": "fixed", "value": "k-1" } },
            { "name": "m", "encoding": "binary", "byte_order": "big",
              "alias": { "kind": "fixed", "value": "m-1" }, "metadata": ["apid"] },
            { "name": "j", "encoding": "json", "alias": { "kind": "fixed", "value": "j-1" } }
        ],
        "sets": [
            { "name": "k_v1", "family": "k", "packets": [
                packet("NOT0", json!({ "kind": "ne", "value": 0 })),
                packet("OUTER", json!({ "kind": "range", "min": 100, "max": 199 })),
                packet("INNER", json!(150)),
            ] },
            { "name": "m_v1", "family": "m", "packets": [
                { "name": "M", "identify": { "apid": { "kind": "range", "min": 1, "max": 9 } },
                  "entries": [v.clone()] }
            ] },
            { "name": "j_v1", "family": "j", "packets": [
                { "name": "A", "identify": { "/type": { "kind": "in", "values": ["A", "B"] } },
                  "entries": [ { "kind": "field", "name": "type", "type": "string",
                                 "pointer": "/type" } ] },
                { "name": "C", "identify": { "/type": "C", "/c": { "kind": "ne", "value": "x" } },
                  "entries": [] }
            ] }
        ]
    });
    let encode = |family: &str, set: &str, packet: &str, raw: &[(&str, RawValue)]| {
        let sets = sets_of(&bundle, family);
        let mut request =
            TelemetryRequest::new(set, packet, NativeId::from_text(format!("{family}-1")));
        for (name, value) in raw {
            request = request.with_raw(*name, value.clone());
        }
        sets.encode_telemetry(&request)
            .map(|encoded| encoded.payload)
    };
    let int = |n: i64| RawValue::Integer(n.into());
    let k = |packet: &str, kind: Option<i64>| {
        let mut raw = vec![("v", int(7))];
        raw.extend(kind.map(|kind| ("kind", int(kind))));
        encode("k", "k_v1", packet, &raw)
    };
    assert_eq!(k("OUTER", Some(120)).unwrap(), [120, 7]);
    assert_eq!(k("NOT0", Some(3)).unwrap(), [3, 7]);
    assert_eq!(k("INNER", None).unwrap(), [150, 7]);
    let error = k("OUTER", Some(99)).unwrap_err();
    assert_eq!(error.code(), "wrong_constant");
    assert_eq!(
        error.to_string(),
        "packet OUTER, kind: identify key kind matches a value from 100 to 199, and it holds 99"
    );
    assert_eq!(code_of(k("NOT0", Some(0))), "wrong_constant");
    assert_eq!(code_of(k("OUTER", None)), "missing_value");
    // 150 is INNER's, which is more specific.
    assert_eq!(code_of(k("OUTER", Some(150))), "decodes_otherwise");
    // A param's value goes through it to the raw value the set holds.
    let sets = sets_of(&bundle, "k");
    let by_param = TelemetryRequest::new("k_v1", "OUTER", NativeId::from_text("k-1"))
        .with_param("k.kind", SampleValue::U64(101))
        .with_raw("v", int(7));
    assert_eq!(sets.encode_telemetry(&by_param).unwrap().payload, [101, 7]);
    // Metadata, and a pointer no field is at: missing_value.
    let error = encode("m", "m_v1", "M", &[("v", int(7))]).unwrap_err();
    assert_eq!(error.code(), "missing_value");
    assert_eq!(
        error.to_string(),
        "packet M, the whole packet: identify key apid matches a value from 1 to 9, and the \
         request can't say which: a request gives no metadata"
    );
    assert_eq!(code_of(encode("j", "j_v1", "C", &[])), "missing_value");
    let text = |t: &str| RawValue::Text(t.to_string());
    assert_eq!(
        encode("j", "j_v1", "A", &[("type", text("B"))]).unwrap(),
        br#"{"type":"B"}"#
    );
    assert_eq!(
        code_of(encode("j", "j_v1", "A", &[("type", text("C"))])),
        "wrong_constant"
    );
}

fn code_of(result: Result<Vec<u8>, TelemetryError>) -> &'static str {
    match result {
        Ok(_) => "ok",
        Err(error) => error.code(),
    }
}

#[test]
fn the_native_id_is_what_the_alias_can_read() {
    let sets = sets_of(&bundle(), "sat");
    let mut request = hk();
    request.native_id = NativeId::from(256_u64);
    assert_eq!(code(sets.encode_telemetry(&request)), "native_id");
    request.native_id = NativeId::from_text("box");
    assert_eq!(code(sets.encode_telemetry(&request)), "native_id");
    request.native_id = NativeId::from_text("");
    assert_eq!(code(sets.encode_telemetry(&request)), "native_id");
}

#[test]
fn every_value_is_given_once_and_where_the_packet_has_it() {
    let sets = sets_of(&bundle(), "sat");
    let mut missing = hk();
    missing.params.retain(|(name, _)| name != "eps.temp");
    assert_eq!(code(sets.encode_telemetry(&missing)), "missing_value");
    // An entry given a raw value takes nothing from its param, whose value
    // is then left over.
    let error = sets
        .encode_telemetry(&hk().with_raw("volts", RawValue::Integer(1)))
        .unwrap_err();
    assert_eq!(error.code(), "bad_count");
    assert_eq!(
        error.to_string(),
        "param eps.volts: it's given 1 value, and 0 entries take their value from it"
    );
    assert_eq!(
        code(sets.encode_telemetry(&hk().with_raw("nothing", RawValue::Integer(1)))),
        "unknown_entry"
    );
    assert_eq!(
        code(sets.encode_telemetry(&hk().with_param("adcs.mag", SampleValue::F64(1.0)))),
        "unknown_param"
    );
    assert_eq!(
        code(sets.encode_telemetry(&hk().with_param("eps.volts", SampleValue::F64(1.0)))),
        "duplicate_value"
    );
    let mut twice = hk();
    twice.params[0].1.push(SampleValue::F64(1.0));
    assert_eq!(code(sets.encode_telemetry(&twice)), "bad_count");
    assert_eq!(
        code(sets.encode_telemetry(&TelemetryRequest::new("sat_v1", "NONE", 7_u64))),
        "unknown_packet"
    );
    assert_eq!(
        code(sets.encode_telemetry(&TelemetryRequest::new("sat_v9", "HK", 7_u64))),
        "unknown_set"
    );
}

#[test]
fn a_param_value_is_one_its_field_can_hold() {
    let sets = sets_of(&bundle(), "sat");
    let with = |name: &str, value: SampleValue| {
        let mut request = hk();
        request.params.retain(|(param, _)| param != name);
        request.with_param(name, value)
    };
    assert_eq!(
        code(sets.encode_telemetry(&with("eps.volts", SampleValue::Str("x".to_string())))),
        "wrong_type"
    );
    assert_eq!(
        code(sets.encode_telemetry(&with("eps.volts", SampleValue::F64(f64::NAN)))),
        "non_finite"
    );
    assert_eq!(
        code(sets.encode_telemetry(&with("eps.volts", SampleValue::F64(70.0)))),
        "raw_range"
    );
    // 65.535 V is raw 65535, which the field lists as no reading.
    assert_eq!(
        code(sets.encode_telemetry(&with("eps.volts", SampleValue::F64(65.535)))),
        "invalid_raw"
    );
    assert_eq!(
        code(sets.encode_telemetry(&with("eps.mode", SampleValue::Enum("PAYLOAD".to_string())))),
        "unknown_state"
    );
    // A bool's true is raw 1, which the field lists as no reading.
    let heater = TelemetryRequest::new("sat_v1", "HEATER", 7_u64)
        .with_param("eps.heater", SampleValue::Bool(true));
    assert_eq!(code(sets.encode_telemetry(&heater)), "invalid_raw");
    let off = TelemetryRequest::new("sat_v1", "HEATER", 7_u64)
        .with_param("eps.heater", SampleValue::Bool(false));
    assert_eq!(code(sets.encode_telemetry(&off)), "ok");
}

/// Without the IR 2.4 inverse, a polynomial's field takes its raw value.
#[test]
fn a_conversion_without_an_inverse_takes_a_raw_value() {
    let mut bundle = bundle();
    let temp = &mut bundle["sets"][0]["packets"][0]["entries"][4];
    temp.as_object_mut().unwrap().remove("inverse");
    bundle["mdl_version"] = json!("2.0");
    let sets = sets_of(&bundle, "sat");
    assert_eq!(code(sets.encode_telemetry(&hk())), "no_inverse");
    let mut raw = hk();
    raw.params.retain(|(name, _)| name != "eps.temp");
    assert_eq!(
        code(sets.encode_telemetry(&raw.with_raw("temp", RawValue::Integer(2150)))),
        "ok"
    );
}

/// A piecewise inverse (IR 2.6) takes a param's value where a segment
/// holds it, and refuses it in a gap.
#[test]
fn a_param_goes_through_a_piecewise_inverse() {
    let mut bundle = bundle();
    bundle["mdl_version"] = json!("2.6");
    // Raw below 0 at 0.01 Cel a count, from 100 at 0.02, nothing between.
    let temp = &mut bundle["sets"][0]["packets"][0]["entries"][4];
    temp["conversion"] = json!({ "kind": "piecewise", "segments": [
        { "below": 0, "conversion": { "kind": "linear", "scale": 0.01, "offset": 0 } },
        { "min": 100, "conversion": { "kind": "poly", "coefficients": [0, 0.02] } }
    ] });
    temp["inverse"] = json!({ "kind": "piecewise", "segments": [
        { "below": 0, "conversion": { "kind": "linear", "scale": 100, "offset": 0 } },
        { "min": 2, "conversion": { "kind": "linear", "scale": 50, "offset": 0 } }
    ] });
    let sets = sets_of(&bundle, "sat");
    let with = |x: f64| {
        let mut request = hk();
        request.params.retain(|(name, _)| name != "eps.temp");
        sets.encode_telemetry(&request.with_param("eps.temp", SampleValue::F64(x)))
    };
    // temp follows two bytes of keys, volts and mode.
    for (x, raw) in [(-3.0, -300_i16), (2.0, 100), (30.0, 1500)] {
        let encoded = with(x).unwrap();
        assert_eq!(encoded.payload[5..7], raw.to_be_bytes(), "{x}");
    }
    for gap in [0.0, 1.99] {
        assert_eq!(code(with(gap)), "out_of_range", "{gap}");
    }
    // Without the inverse, the field takes its raw value.
    let temp = &mut bundle["sets"][0]["packets"][0]["entries"][4];
    temp.as_object_mut().unwrap().remove("inverse");
    let sets = sets_of(&bundle, "sat");
    assert_eq!(code(sets.encode_telemetry(&hk())), "no_inverse");
}

/// The catch-all packet's values can match another packet's identify
/// keys, which decoding then picks: refused, not sent as something else.
#[test]
fn a_payload_that_decodes_as_another_packet_is_refused() {
    let sets = sets_of(&bundle(), "sat");
    let any = |tag: i128| {
        TelemetryRequest::new("sat_v1", "ANY", 7_u64)
            .with_raw("tag", RawValue::Integer(tag))
            .with_raw("rest", RawValue::Bytes(vec![0; 6]))
    };
    // No packet is identified by msg 42.
    assert_eq!(code(sets.encode_telemetry(&any(42))), "ok");
    // HK is identified by apid too, which ANY's payload isn't framed with.
    assert_eq!(code(sets.encode_telemetry(&any(1))), "ok");
    // MAG is identified by msg 2 alone, and ANY's 8 bytes decode as it.
    let error = sets.encode_telemetry(&any(2)).unwrap_err();
    assert_eq!(error.code(), "decodes_otherwise");
    assert!(
        error.to_string().contains("identifies packet MAG"),
        "{error}"
    );
}

#[test]
fn a_json_packet_writes_its_alias_and_identify_key() {
    let sets = sets_of(&bundle(), "probe");
    let request = TelemetryRequest::new("probe_v1", "J", NativeId::from_text("P1"))
        .with_param("eps.volts", SampleValue::F64(-0.0));
    let encoded = sets.encode_telemetry(&request).unwrap();
    assert_eq!(
        String::from_utf8(encoded.payload).unwrap(),
        r#"{"kind":"hk","sat":"P1","v":0}"#
    );
    // An optional entry given a value is in the document.
    let noted = request.with_raw("note", RawValue::Text("hi".to_string()));
    let encoded = sets.encode_telemetry(&noted).unwrap();
    assert_eq!(
        String::from_utf8(encoded.payload).unwrap(),
        r#"{"kind":"hk","note":"hi","sat":"P1","v":0}"#
    );
}

/// A composite given fills its members, here an array's first elements,
/// and the array's own param fills the rest: four elements.
#[test]
fn a_composite_and_a_param_fill_one_array() {
    let sets = sets_of(&bundle(), "probe");
    let request = TelemetryRequest::new("probe_v1", "ARR", NativeId::from_text("P1"))
        .with_param(
            "probe.vec",
            SampleValue::Vec3 {
                frame: Frame::Body,
                x: 1.0,
                y: 2.0,
                z: 3.0,
            },
        )
        .with_param("probe.level", SampleValue::F64(4.0));
    let encoded = sets.encode_telemetry(&request).unwrap();
    assert_eq!(
        String::from_utf8(encoded.payload).unwrap(),
        r#"{"kind":"arr","l":[1,2,3,4],"sat":"P1"}"#
    );
}

/// Inside an array's records, a param's values don't say which records
/// hold an optional struct, so a raw object, empty here, says the second
/// does; the param's value fills it.
#[test]
fn an_optional_struct_in_a_record_is_there_when_given_raw() {
    let sets = sets_of(&bundle(), "probe");
    let record = |id: i128, opt: bool| {
        let mut entries = vec![("id".to_string(), RawValue::Integer(id))];
        if opt {
            entries.push(("opt".to_string(), RawValue::Record(Vec::new())));
        }
        RawValue::Record(entries)
    };
    let request = TelemetryRequest::new("probe_v1", "REC", NativeId::from_text("P1"))
        .with_raw(
            "rs",
            RawValue::List(vec![record(1, false), record(2, true)]),
        )
        .with_param("probe.level", SampleValue::F64(5.0));
    let encoded = sets.encode_telemetry(&request).unwrap();
    assert_eq!(
        String::from_utf8(encoded.payload).unwrap(),
        r#"{"kind":"rec","r":[{"id":1},{"id":2,"o":{"v":5}}],"sat":"P1"}"#
    );
}

/// The alias's bits are written where no entry is, and over an entry
/// that holds them differently, which decoding then reads otherwise.
#[test]
fn the_alias_bits_are_written_and_checked() {
    let sets = sets_of(&bundle(), "sat");
    let gap = TelemetryRequest::new("sat_v1", "GAP", 7_u64);
    let encoded = sets.encode_telemetry(&gap).unwrap();
    assert_eq!(encoded.payload, [0x07, 0x05]);
    assert_eq!(encoded.metadata, []);
    // hdr is the low 4 bits of the alias's byte.
    let wide = |hdr: i128| {
        TelemetryRequest::new("sat_v1", "WIDE", 7_u64).with_raw("hdr", RawValue::Integer(hdr))
    };
    assert_eq!(
        sets.encode_telemetry(&wide(7)).unwrap().payload,
        [0x07, 0x06]
    );
    let error = sets.encode_telemetry(&wide(1)).unwrap_err();
    assert_eq!(error.code(), "decodes_otherwise");
    assert!(
        error.to_string().contains("gives hdr another value"),
        "{error}"
    );
}

/// A counted array its count field works out ahead gives its params'
/// values back when its condition then doesn't hold: they're left over.
#[test]
fn a_counted_array_that_isnt_there_leaves_its_values_over() {
    let sets = sets_of(&bundle(), "sat");
    let cond = |sel: i128| {
        TelemetryRequest::new("sat_v1", "COND", 7_u64)
            .with_params("x.p", vec![SampleValue::U64(10), SampleValue::U64(20)])
            .with_raw("sel", RawValue::Integer(sel))
    };
    assert_eq!(
        sets.encode_telemetry(&cond(1)).unwrap().payload,
        [0x07, 0x07, 0x02, 0x01, 0x0a, 0x14]
    );
    let error = sets.encode_telemetry(&cond(0)).unwrap_err();
    assert_eq!(error.code(), "bad_count");
    assert_eq!(
        error.to_string(),
        "param x.p: it's given 2 values, and 0 entries take their value from it"
    );
    // A raw list for it is a value given where the message has no entry.
    let raw = TelemetryRequest::new("sat_v1", "COND", 7_u64)
        .with_raw("arr", RawValue::List(vec![RawValue::Integer(1)]))
        .with_raw("sel", RawValue::Integer(0));
    assert_eq!(code(sets.encode_telemetry(&raw)), "absent_entry");
}

/// Records of padding alone take no values, so a count's value alone
/// doesn't make them, however large: a raw list of empty records does.
#[test]
fn records_of_padding_come_from_a_raw_list() {
    let sets = sets_of(&bundle(), "sat");
    let counted = TelemetryRequest::new("sat_v1", "PADS", 7_u64)
        .with_raw("n", RawValue::Integer(4_294_967_295));
    assert_eq!(code(sets.encode_telemetry(&counted)), "missing_value");
    let listed = TelemetryRequest::new("sat_v1", "PADS", 7_u64).with_raw(
        "recs",
        RawValue::List(vec![RawValue::Record(Vec::new()); 3]),
    );
    assert_eq!(
        sets.encode_telemetry(&listed).unwrap().payload,
        [0x07, 0x08, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00]
    );
    // Records holding a fixed count of such records take none either.
    let nested = TelemetryRequest::new("sat_v1", "NEST", 7_u64)
        .with_raw("n", RawValue::Integer(4_294_967_295));
    assert_eq!(code(sets.encode_telemetry(&nested)), "missing_value");
    let listed = TelemetryRequest::new("sat_v1", "NEST", 7_u64).with_raw(
        "outers",
        RawValue::List(vec![RawValue::Record(Vec::new()); 2]),
    );
    assert_eq!(
        sets.encode_telemetry(&listed).unwrap().payload,
        [0x07, 0x09, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00]
    );
    // So do records whose array has no elements, whatever they'd hold.
    let spare = TelemetryRequest::new("sat_v1", "EMPTY", 7_u64)
        .with_raw("n", RawValue::Integer(4_294_967_295));
    assert_eq!(code(sets.encode_telemetry(&spare)), "missing_value");
}

/// A linear conversion of scale 0 gives every raw value the offset, so it
/// has no inverse.
#[test]
fn a_linear_conversion_of_scale_0_has_no_inverse() {
    let mut bundle = bundle();
    bundle["sets"][0]["packets"][0]["entries"][2]["conversion"]["scale"] = json!(0);
    let sets = sets_of(&bundle, "sat");
    assert_eq!(code(sets.encode_telemetry(&hk())), "no_inverse");
}

// ---- Event time -----------------------------------------------------------------

/// A family for each time source, the alias the payload's first byte (or
/// `/sat`), its set's packets told apart by `tag` (or `/kind`). The CUC
/// family is little-endian, so a field holds the code's coarse bytes only
/// when it's read big-endian, as the code is, and its one fine byte reads
/// alike either way.
/// A string in a fixed buffer after a little-endian size tag, and buffers
/// a field gives the length of: one ending at a NUL, one after a 1-byte
/// tag. Raw values, which no param maps.
#[test]
fn a_size_tag_or_a_terminator_goes_inside_its_buffer() {
    let bundle = json!({
        "mdl_version": "2.5",
        "catalog": {},
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "bits", "offset_bits": 0, "size_bits": 8 } }],
        "sets": [{ "name": "lab_v1", "family": "lab", "packets": [{
            "name": "NOTE",
            "entries": [
                { "kind": "field", "name": "id", "type": "uint", "size_bits": 8 },
                { "kind": "field", "name": "label", "type": "string", "byte_order": "little",
                  "length": { "kind": "fixed", "bytes": 5, "leading_size_bits": 16 } },
                { "kind": "field", "name": "n", "type": "uint", "size_bits": 8 },
                { "kind": "field", "name": "m", "type": "uint", "size_bits": 8 },
                { "kind": "field", "name": "text", "type": "string",
                  "length": { "kind": "field", "field": "n", "terminator": 0 } },
                { "kind": "field", "name": "data", "type": "bytes",
                  "length": { "kind": "field", "field": "m", "leading_size_bits": 8 } },
                { "kind": "field", "name": "tail", "type": "uint", "size_bits": 8 }
            ]
        }] }]
    });
    let sets = sets_of(&bundle, "lab");
    let note = |label: &str, text: &str| {
        TelemetryRequest::new("lab_v1", "NOTE", 7_u64)
            .with_raw("label", RawValue::Text(label.to_string()))
            .with_raw("text", RawValue::Text(text.to_string()))
            .with_raw("data", RawValue::Bytes(vec![0xAA, 0xBB]))
            .with_raw("tail", RawValue::Integer(9))
    };
    let encoded = sets.encode_telemetry(&note("ok", "hi")).unwrap();
    assert_eq!(
        encoded.payload,
        [
            7, 2, 0, b'o', b'k', 0, 3, 3, b'h', b'i', 0, 2, 0xAA, 0xBB, 9
        ]
    );
    assert_eq!(encoded.record.get("n"), Some(&Value::Uint(3)));
    assert_eq!(encoded.record.get("m"), Some(&Value::Uint(3)));
    assert_eq!(
        code(sets.encode_telemetry(&note("okay", "hi"))),
        "bad_length"
    );
    assert_eq!(
        code(sets.encode_telemetry(&note("ok", "h\u{0}i"))),
        "contains_terminator"
    );
    // A length given raw must be the buffer's: the value and its terminator.
    assert_eq!(
        code(sets.encode_telemetry(&note("ok", "hi").with_raw("n", RawValue::Integer(2)))),
        "wrong_constant"
    );
    assert!(
        sets.encode_telemetry(&note("ok", "hi").with_raw("n", RawValue::Integer(3)))
            .is_ok()
    );
}

/// Entries after one that reads to the end sit at the packet's end (IR
/// 2.5), and the name stops where they start.
#[test]
fn what_reads_to_the_end_stops_before_the_entries_after_it() {
    let byte =
        |name: &str| json!({ "kind": "field", "name": name, "type": "uint", "size_bits": 8 });
    let name = json!({ "kind": "field", "name": "name", "type": "string", "text": "ascii",
                       "length": { "kind": "remaining" } });
    let bundle = json!({
        "mdl_version": "2.5",
        "catalog": {},
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "bits", "offset_bits": 0, "size_bits": 8 } }],
        "sets": [{ "name": "lab_v1", "family": "lab", "packets": [
            { "name": "NAMED", "identify": { "msg": 1 }, "entries": [
                byte("id"), byte("msg"), name, byte("count"),
                { "kind": "checksum", "name": "check", "from_bits": 16,
                  "algorithm": { "kind": "sum", "width": 8 } }
            ] },
            { "name": "EXACT", "identify": { "msg": 2 }, "length": { "kind": "exact", "bytes": 8 },
              "entries": [
                byte("id"), byte("msg"), name.clone(),
                { "kind": "field", "name": "tail", "type": "uint", "size_bits": 16 }
            ] },
            { "name": "ONE", "identify": { "msg": 3 }, "length": { "kind": "exact", "bytes": 5 },
              "entries": [
                byte("id"), byte("msg"), name,
                { "kind": "field", "name": "tail", "type": "uint", "size_bits": 16 }
            ] }
        ] }]
    });
    let sets = sets_of(&bundle, "lab");
    let named = |name: &str| {
        TelemetryRequest::new("lab_v1", "NAMED", 7_u64)
            .with_raw("name", RawValue::Text(name.to_string()))
            .with_raw("count", RawValue::Integer(3))
    };
    // "rate" (72 61 74 65) and 3 sum to 0x1AF.
    let encoded = sets.encode_telemetry(&named("rate")).unwrap();
    assert_eq!(encoded.payload, [7, 1, 0x72, 0x61, 0x74, 0x65, 3, 0xAF]);
    assert_eq!(encoded.record.get("check"), Some(&Value::Uint(0xAF)));
    let encoded = sets.encode_telemetry(&named("")).unwrap();
    assert_eq!(encoded.payload, [7, 1, 3, 3]);

    // In a packet of exact length the name fills what the tail leaves.
    let exact = |name: &str| {
        TelemetryRequest::new("lab_v1", "EXACT", 7_u64)
            .with_raw("name", RawValue::Text(name.to_string()))
            .with_raw("tail", RawValue::Integer(9))
    };
    let encoded = sets.encode_telemetry(&exact("abcd")).unwrap();
    assert_eq!(encoded.payload, [7, 2, b'a', b'b', b'c', b'd', 0, 9]);
    let error = sets.encode_telemetry(&exact("ab")).unwrap_err();
    assert_eq!(error.code(), "bad_length");
    assert!(
        error.to_string().contains(
            "it takes the rest of the packet before the entries after it, which is 4 bytes from \
             its start here"
        ),
        "{error}"
    );
    // One byte of room, left empty, is a byte.
    let one = TelemetryRequest::new("lab_v1", "ONE", 7_u64)
        .with_raw("name", RawValue::Text(String::new()))
        .with_raw("tail", RawValue::Integer(9));
    let error = sets.encode_telemetry(&one).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("which is 1 byte from its start here"),
        "{error}"
    );
}

fn clocks_bundle() -> Json {
    let binary = |name: &str| {
        json!({ "name": name, "encoding": "binary", "byte_order": "big",
                "alias": { "kind": "bits", "offset_bits": 0, "size_bits": 8 } })
    };
    let mut little = binary("cucsat");
    little["byte_order"] = json!("little");
    let field = |name: &str, ty: &str, size_bits: u32| json!({ "kind": "field", "name": name, "type": ty, "size_bits": size_bits });
    let id = field("id", "uint", 8);
    let tag = field("tag", "uint", 8);
    let with_invalid = |mut field: Json, invalid: Json| {
        field["invalid"] = invalid;
        field
    };
    let mut big_coarse = field("coarse", "uint", 32);
    big_coarse["byte_order"] = json!("big");
    let mut uptime = field("up", "uint", 32);
    uptime["unit"] = json!("ms");
    uptime["canonical"] = json!("sys.uptime");
    json!({
        "mdl_version": "2.4",
        "catalog": { "params": { "sys.uptime": { "type": "f64", "unit": "ms" } } },
        "families": [
            little, binary("elsat"), binary("gpssat"), binary("bootsat"), binary("secsat"),
            { "name": "isoprobe", "encoding": "json",
              "alias": { "kind": "path", "pointer": "/sat" } }
        ],
        "sets": [
            { "name": "cuc_v1", "family": "cucsat",
              "time": { "kind": "cuc", "offset_bits": 8, "coarse_bytes": 4, "fine_bytes": 1,
                        "epoch": "1958-01-01T00:00:00Z", "scale": "tai" },
              "packets": [
                { "name": "T", "identify": { "tag": 1 },
                  "entries": [id, big_coarse, field("fine", "uint", 8), tag] },
                { "name": "LITTLE", "identify": { "tag": 3 },
                  "entries": [id, field("coarse", "uint", 32), field("fine", "uint", 8), tag] },
                { "name": "BARE", "identify": { "tag": 2 },
                  "entries": [id, { "kind": "padding", "size_bits": 40 }, tag] }
              ] },
            { "name": "el_v1", "family": "elsat",
              "time": { "kind": "elapsed", "unit": "ns",
                        "epoch": "1958-01-01T00:00:00Z", "scale": "tai" },
              "packets": [
                { "name": "EI", "identify": { "tag": 1 }, "time_field": "t",
                  "entries": [id, tag, field("t", "uint", 64)] },
                { "name": "EF", "identify": { "tag": 2 }, "time_field": "t",
                  "entries": [id, tag, field("t", "float", 64)] },
                { "name": "ES", "identify": { "tag": 3 }, "time_field": "t",
                  "entries": [id, tag, field("t", "float", 32)] },
                { "name": "ESENT", "identify": { "tag": 4 }, "time_field": "t",
                  "entries": [id, tag, with_invalid(field("t", "uint", 64),
                                                    json!([86_410_000_000_000_u64]))] },
                { "name": "NONE", "identify": { "tag": 5 }, "entries": [id, tag] }
              ] },
            { "name": "sec_v1", "family": "secsat",
              "time": { "kind": "elapsed", "unit": "s",
                        "epoch": "2000-01-01T00:00:00Z", "scale": "utc" },
              "packets": [
                { "name": "S", "time_field": "t", "entries": [id, field("t", "int", 32)] }
              ] },
            { "name": "gps_v1", "family": "gpssat",
              "time": { "kind": "gps", "unit": "ms", "week_field": "wk", "week_bits": 10 },
              "packets": [
                { "name": "G", "time_field": "tow",
                  "entries": [id, field("wk", "uint", 16), field("tow", "uint", 32)] }
              ] },
            { "name": "boot_v1", "family": "bootsat",
              "time": { "kind": "boot", "unit": "ms",
                        "correlate": { "packet": "CORR", "clock_field": "clk", "clock_unit": "s",
                                       "boot_field": "up", "epoch": "1970-01-01T00:00:00Z",
                                       "scale": "utc" } },
              "packets": [
                { "name": "HK", "identify": { "tag": 1 }, "time_field": "up",
                  "entries": [id, tag, uptime] },
                { "name": "CORR", "identify": { "tag": 2 }, "time_field": "up",
                  "entries": [id, tag, field("clk", "uint", 32), field("up", "uint", 32)] }
              ] },
            { "name": "iso_v1", "family": "isoprobe",
              "time": { "kind": "iso8601", "pointer": "/t" },
              "packets": [
                { "name": "WITH", "identify": { "/kind": "a" },
                  "entries": [
                    { "kind": "field", "name": "t", "type": "string", "pointer": "/t" },
                    { "kind": "field", "name": "v", "type": "float", "pointer": "/v" }
                  ] },
                { "name": "BARE", "identify": { "/kind": "b" },
                  "entries": [
                    { "kind": "field", "name": "v", "type": "float", "pointer": "/v" }
                  ] }
              ] }
        ]
    })
}

fn instant(text: &str) -> Timestamp {
    text.parse().unwrap()
}

/// 2026-06-01T12:00:00.123456789Z: Unix second 1,780,315,200, when TAI
/// is 37 s ahead of UTC and GPS 18 s.
fn noon() -> Timestamp {
    instant("2026-06-01T12:00:00.123456789Z")
}

fn at(time: Timestamp) -> EventTime {
    EventTime::At(time)
}

/// The expected readings below are worked out apart from MDL, from the
/// calendar and the leap-second table. On TAI from 1958, noon is
/// 2,159,006,437 s (0x80afd2e5) and 123,456,789 ns, 1958 being 4,383 days
/// before 1970. An 8-bit fraction can be at most 31 (0x1f), since
/// `(123456789 + 1) * 256 - 1` over 10^9 rounds down to it, and it reads
/// back as 121,093,750 ns. Its ticks are 3,906,250 ns apart.
#[test]
fn a_cuc_time_code_is_written_from_the_event_time() {
    let sets = sets_of(&clocks_bundle(), "cucsat");
    let request = TelemetryRequest::new("cuc_v1", "T", 7_u64).with_at(noon());
    let encoded = sets.encode_telemetry(&request).unwrap();
    assert_eq!(encoded.payload, [0x07, 0x80, 0xaf, 0xd2, 0xe5, 0x1f, 0x01]);
    assert_eq!(
        encoded.record.get("coarse"),
        Some(&Value::Uint(0x80af_d2e5))
    );
    assert_eq!(encoded.record.get("fine"), Some(&Value::Uint(0x1f)));
    assert_eq!(
        encoded.event_time,
        at(instant("2026-06-01T12:00:00.12109375Z"))
    );
    // Where no field holds it, it's written over the padding, big-endian
    // in a little-endian family.
    let bare = TelemetryRequest::new("cuc_v1", "BARE", 7_u64).with_at(noon());
    assert_eq!(
        sets.encode_telemetry(&bare).unwrap().payload,
        [0x07, 0x80, 0xaf, 0xd2, 0xe5, 0x1f, 0x02]
    );
    // A field read little-endian doesn't hold the coarse bytes as the code
    // reads them, so it takes a value like any field.
    let little = TelemetryRequest::new("cuc_v1", "LITTLE", 7_u64).with_at(noon());
    assert_eq!(code(sets.encode_telemetry(&little)), "missing_value");
    // A nanosecond before a tick reads as the tick before; on it, it reads.
    for (time, fine, back) in [
        ("2026-06-01T12:00:00.003906249Z", 0, "2026-06-01T12:00:00Z"),
        (
            "2026-06-01T12:00:00.00390625Z",
            1,
            "2026-06-01T12:00:00.00390625Z",
        ),
    ] {
        let request = TelemetryRequest::new("cuc_v1", "T", 7_u64).with_at(instant(time));
        let encoded = sets.encode_telemetry(&request).unwrap();
        assert_eq!(
            encoded.record.get("fine"),
            Some(&Value::Uint(fine)),
            "{time}"
        );
        assert_eq!(encoded.event_time, at(instant(back)));
    }
    // Without the event time nothing can give it.
    let timeless = TelemetryRequest::new("cuc_v1", "BARE", 7_u64);
    let error = sets.encode_telemetry(&timeless).unwrap_err();
    assert_eq!(error.code(), "missing_value");
    assert!(error.to_string().contains("packet BARE, time:"), "{error}");
    // A field that holds part of it may be given that part, and nothing else.
    let agreeing = request
        .clone()
        .with_raw("coarse", RawValue::Integer(0x80af_d2e5));
    assert_eq!(code(sets.encode_telemetry(&agreeing)), "ok");
    let disagreeing = request.with_raw("fine", RawValue::Integer(0));
    assert_eq!(code(sets.encode_telemetry(&disagreeing)), "wrong_constant");
    // Before the epoch, or 2^32 s after it, the code can't hold it.
    let early =
        TelemetryRequest::new("cuc_v1", "BARE", 7_u64).with_at(instant("1957-12-31T23:59:00Z"));
    assert_eq!(code(sets.encode_telemetry(&early)), "raw_range");
    let late =
        TelemetryRequest::new("cuc_v1", "BARE", 7_u64).with_at(instant("2094-02-07T06:28:00Z"));
    assert_eq!(code(sets.encode_telemetry(&late)), "raw_range");
}

/// One field over the whole time code takes it, as one over its coarse or
/// fine bytes takes those, so it needs no value of its own: here a field
/// that maps the code's instant as a time param (IR 2.6). The readings are
/// those of `a_cuc_time_code_is_written_from_the_event_time`.
#[test]
fn a_field_over_a_whole_cuc_time_code_takes_it() {
    let mut bundle = clocks_bundle();
    bundle["mdl_version"] = json!("2.6");
    bundle["catalog"]["params"]["obc.time"] = json!({ "type": "time" });
    let whole = |name: &str, tag: u8, order: &str| {
        json!({ "name": name, "identify": { "tag": tag },
                "entries": [
                  { "kind": "field", "name": "id", "type": "uint", "size_bits": 8 },
                  { "kind": "field", "name": "code", "type": "uint", "size_bits": 40,
                    "byte_order": order,
                    "conversion": { "kind": "time", "epoch": "1958-01-01T00:00:00Z",
                                    "scale": "tai", "unit": "s", "fraction_bits": 8 },
                    "canonical": "obc.time" },
                  { "kind": "field", "name": "tag", "type": "uint", "size_bits": 8 }
                ] })
    };
    let packets = bundle["sets"][0]["packets"].as_array_mut().unwrap();
    packets.push(whole("WHOLE", 4, "big"));
    let mut little = whole("BACKWARDS", 5, "big");
    little["entries"][1]
        .as_object_mut()
        .unwrap()
        .remove("byte_order");
    packets.push(little);
    let sets = sets_of(&bundle, "cucsat");
    let request = TelemetryRequest::new("cuc_v1", "WHOLE", 7_u64).with_at(noon());
    let encoded = sets.encode_telemetry(&request).unwrap();
    assert_eq!(encoded.payload, [0x07, 0x80, 0xaf, 0xd2, 0xe5, 0x1f, 0x04]);
    assert_eq!(
        encoded.record.get("code"),
        Some(&Value::Uint(0x80_afd2_e51f))
    );
    let read = instant("2026-06-01T12:00:00.12109375Z");
    assert_eq!(encoded.event_time, at(read));
    // Given its param too, the value is the one the code reads, and no
    // other, as for any field the definitions fix.
    let with = |time: Timestamp| {
        request
            .clone()
            .with_param("obc.time", SampleValue::Time(time))
    };
    assert_eq!(code(sets.encode_telemetry(&with(read))), "ok");
    assert_eq!(code(sets.encode_telemetry(&with(noon()))), "wrong_constant");
    // Its param's value doesn't stand in for the event time, which is what
    // the code is written from.
    let timeless = TelemetryRequest::new("cuc_v1", "WHOLE", 7_u64)
        .with_param("obc.time", SampleValue::Time(read));
    let error = sets.encode_telemetry(&timeless).unwrap_err();
    assert_eq!(error.code(), "missing_value");
    assert!(
        error
            .to_string()
            .ends_with("time: it's written from the event time, and the request gives none"),
        "{error}"
    );
    // Read little-endian, the family's order, it isn't the code.
    let backwards = TelemetryRequest::new("cuc_v1", "BACKWARDS", 7_u64).with_at(noon());
    assert_eq!(code(sets.encode_telemetry(&backwards)), "missing_value");
}

/// In nanoseconds on TAI from 1958, noon is 2,159,006,437,123,456,789: a
/// 64-bit integer holds it exactly. Binary64 values there are 256 apart,
/// so the latest at or before it is 21 ns earlier; binary32 values are
/// 2^37 apart, so the latest is 44,703,317,781 ns earlier.
#[test]
fn an_elapsed_count_is_its_latest_reading_at_or_before_the_event_time() {
    let sets = sets_of(&clocks_bundle(), "elsat");
    let encode = |packet: &str| {
        sets.encode_telemetry(&TelemetryRequest::new("el_v1", packet, 7_u64).with_at(noon()))
    };
    let exact = encode("EI").unwrap();
    assert_eq!(
        exact.record.get("t"),
        Some(&Value::Uint(2_159_006_437_123_456_789))
    );
    assert_eq!(exact.event_time, at(noon()));
    let double = encode("EF").unwrap();
    assert_eq!(
        double.record.get("t"),
        Some(&Value::Float(2_159_006_437_123_456_768.0))
    );
    assert_eq!(
        double.event_time,
        at(instant("2026-06-01T12:00:00.123456768Z"))
    );
    let single = encode("ES").unwrap();
    assert_eq!(
        single.record.get("t"),
        Some(&Value::Float(2_159_006_392_420_139_008.0))
    );
    assert_eq!(
        single.event_time,
        at(instant("2026-06-01T11:59:15.420139008Z"))
    );
    // 30 s later the count is past half way to the next binary32, which
    // is after the event time, so it still reads the one before.
    let later = TelemetryRequest::new("el_v1", "ES", 7_u64)
        .with_at(instant("2026-06-01T12:00:30.123456789Z"));
    let later = sets.encode_telemetry(&later).unwrap();
    assert_eq!(later.payload, single.payload);
    assert_eq!(later.event_time, single.event_time);
    // A reading the field lists as no reading would leave ground time only:
    // a day after the epoch is 86,410 s on TAI, as 10 s applies before 1972.
    let sentinel =
        TelemetryRequest::new("el_v1", "ESENT", 7_u64).with_at(instant("1958-01-02T00:00:00Z"));
    assert_eq!(code(sets.encode_telemetry(&sentinel)), "invalid_raw");
    assert_eq!(code(encode("ESENT")), "ok");
    // A value given for the clock must be its reading.
    let given = TelemetryRequest::new("el_v1", "EI", 7_u64)
        .with_at(noon())
        .with_raw("t", RawValue::Integer(2_159_006_437_123_456_788));
    assert_eq!(code(sets.encode_telemetry(&given)), "wrong_constant");
    // Without the event time, the clock takes a value like any field.
    let raw = TelemetryRequest::new("el_v1", "EI", 7_u64)
        .with_raw("t", RawValue::Integer(2_159_006_437_123_456_789));
    assert_eq!(sets.encode_telemetry(&raw).unwrap().payload, exact.payload);
    let missing = TelemetryRequest::new("el_v1", "EI", 7_u64);
    let error = sets.encode_telemetry(&missing).unwrap_err();
    assert_eq!(error.code(), "missing_value");
    assert!(error.to_string().contains("give the event time"), "{error}");
}

/// A whole-second count rounds down before its epoch too: half a second
/// before 2000 is -1, and half a second after is 0.
#[test]
fn a_count_rounds_down_on_either_side_of_its_epoch() {
    let sets = sets_of(&clocks_bundle(), "secsat");
    for (time, count, back) in [
        ("1999-12-31T23:59:59.5Z", -1, "1999-12-31T23:59:59Z"),
        ("2000-01-01T00:00:00.5Z", 0, "2000-01-01T00:00:00Z"),
    ] {
        let request = TelemetryRequest::new("sec_v1", "S", 7_u64).with_at(instant(time));
        let encoded = sets.encode_telemetry(&request).unwrap();
        assert_eq!(encoded.record.get("t"), Some(&Value::Int(count)), "{time}");
        assert_eq!(encoded.event_time, at(instant(back)));
    }
}

/// TAI counts the leap second at the end of 2016, so the last nanosecond
/// of 2016 and the first of 2017 are 1,000,000,001 ns apart on it:
/// 1,861,920,035,999,999,999 and 1,861,920,037,000,000,000 from 1958.
#[test]
fn a_tai_clock_counts_the_leap_second() {
    let sets = sets_of(&clocks_bundle(), "elsat");
    for (time, count) in [
        (
            "2016-12-31T23:59:59.999999999Z",
            1_861_920_035_999_999_999_u64,
        ),
        ("2017-01-01T00:00:00Z", 1_861_920_037_000_000_000),
    ] {
        let request = TelemetryRequest::new("el_v1", "EI", 7_u64).with_at(instant(time));
        let encoded = sets.encode_telemetry(&request).unwrap();
        assert_eq!(encoded.record.get("t"), Some(&Value::Uint(count)), "{time}");
        assert_eq!(encoded.event_time, at(instant(time)));
    }
}

/// On GPS time, 18 s ahead of UTC from 1980-01-06, noon is week 2,421 and
/// 129,618,123 ms into it. Ten bits hold week 373, which decoding takes
/// back to week 2,421, the one nearest the time it's received.
#[test]
fn a_gps_week_of_fewer_bits_is_the_event_times_week_in_them() {
    let sets = sets_of(&clocks_bundle(), "gpssat");
    let request = TelemetryRequest::new("gps_v1", "G", 7_u64).with_at(noon());
    let encoded = sets.encode_telemetry(&request).unwrap();
    assert_eq!(encoded.record.get("wk"), Some(&Value::Uint(373)));
    assert_eq!(encoded.record.get("tow"), Some(&Value::Uint(129_618_123)));
    assert_eq!(encoded.event_time, at(instant("2026-06-01T12:00:00.123Z")));
    // Before the first week, no week counts it.
    let early =
        TelemetryRequest::new("gps_v1", "G", 7_u64).with_at(instant("1980-01-05T00:00:00Z"));
    assert_eq!(code(sets.encode_telemetry(&early)), "raw_range");
    let missing = TelemetryRequest::new("gps_v1", "G", 7_u64);
    assert_eq!(code(sets.encode_telemetry(&missing)), "missing_value");
}

/// An hour, 123 ms and 456,789 ns after booting at 11:00:00, the uptime
/// clock reads 3,600,123 ms. The correlation packet's seconds clock reads
/// 1,780,315,200, so it teaches a boot instant 3,600.123 s before that:
/// 10:59:59.877.
#[test]
fn boot_clocks_count_from_the_boot_instant() {
    let sets = sets_of(&clocks_bundle(), "bootsat");
    let booted = instant("2026-06-01T11:00:00Z");
    let hk = TelemetryRequest::new("boot_v1", "HK", 7_u64)
        .with_at(noon())
        .with_booted(booted);
    let encoded = sets.encode_telemetry(&hk).unwrap();
    assert_eq!(encoded.record.get("up"), Some(&Value::Uint(3_600_123)));
    assert_eq!(
        encoded.event_time,
        EventTime::SinceBoot {
            value: 3_600_123,
            unit: TimeUnit::Ms
        }
    );
    assert_eq!(encoded.booted, None);
    let corr = TelemetryRequest::new("boot_v1", "CORR", 7_u64)
        .with_at(noon())
        .with_booted(booted);
    let encoded = sets.encode_telemetry(&corr).unwrap();
    assert_eq!(encoded.record.get("clk"), Some(&Value::Uint(1_780_315_200)));
    assert_eq!(encoded.record.get("up"), Some(&Value::Uint(3_600_123)));
    assert_eq!(encoded.booted, Some(instant("2026-06-01T10:59:59.877Z")));
    // The uptime needs both instants.
    let unbooted = TelemetryRequest::new("boot_v1", "HK", 7_u64).with_at(noon());
    let error = sets.encode_telemetry(&unbooted).unwrap_err();
    assert_eq!(error.code(), "missing_value");
    assert!(
        error.to_string().contains("give the boot instant"),
        "{error}"
    );
    let before = TelemetryRequest::new("boot_v1", "HK", 7_u64)
        .with_at(booted)
        .with_booted(noon());
    assert_eq!(code(sets.encode_telemetry(&before)), "raw_range");
    // A param the clock maps must be what decoding its reading gives.
    let agreeing = hk
        .clone()
        .with_param("sys.uptime", SampleValue::F64(3_600_123.0));
    assert_eq!(code(sets.encode_telemetry(&agreeing)), "ok");
    let disagreeing = hk.with_param("sys.uptime", SampleValue::F64(3_600_000.0));
    assert_eq!(code(sets.encode_telemetry(&disagreeing)), "wrong_constant");
}

#[test]
fn an_iso_8601_time_is_written_in_mdls_spelling() {
    let sets = sets_of(&clocks_bundle(), "isoprobe");
    let with = TelemetryRequest::new("iso_v1", "WITH", 7_u64)
        .with_at(noon())
        .with_raw("v", RawValue::Float(1.5));
    let encoded = sets.encode_telemetry(&with).unwrap();
    assert_eq!(
        String::from_utf8(encoded.payload).unwrap(),
        r#"{"kind":"a","sat":7,"t":"2026-06-01T12:00:00.123456789Z","v":1.5}"#
    );
    assert_eq!(encoded.event_time, at(noon()));
    let bare = TelemetryRequest::new("iso_v1", "BARE", 7_u64)
        .with_at(noon())
        .with_raw("v", RawValue::Float(1.5));
    assert_eq!(
        String::from_utf8(sets.encode_telemetry(&bare).unwrap().payload).unwrap(),
        r#"{"kind":"b","sat":7,"t":"2026-06-01T12:00:00.123456789Z","v":1.5}"#
    );
    let timeless =
        TelemetryRequest::new("iso_v1", "BARE", 7_u64).with_raw("v", RawValue::Float(1.5));
    let error = sets.encode_telemetry(&timeless).unwrap_err();
    assert_eq!(error.code(), "missing_value");
    assert!(error.to_string().contains("packet BARE, /t:"), "{error}");
    // Text that isn't an RFC 3339 instant gives no event time.
    let unreadable = TelemetryRequest::new("iso_v1", "WITH", 7_u64)
        .with_raw("t", RawValue::Text("noon".to_string()))
        .with_raw("v", RawValue::Float(1.5));
    let error = sets.encode_telemetry(&unreadable).unwrap_err();
    assert_eq!(error.code(), "invalid_time");
    assert!(error.to_string().contains("packet WITH, t:"), "{error}");
    // Any RFC 3339 spelling reads, but the event time is MDL's.
    let spelled = with.with_raw(
        "t",
        RawValue::Text("2026-06-01T14:00:00.123456789+02:00".to_string()),
    );
    assert_eq!(code(sets.encode_telemetry(&spelled)), "wrong_constant");
}

/// A packet with no clock takes the event time and has ground time only.
#[test]
fn a_packet_without_a_clock_has_ground_time_whatever_the_request_gives() {
    let sets = sets_of(&bundle(), "sat");
    let plain = sets.encode_telemetry(&hk()).unwrap();
    let stamped = sets
        .encode_telemetry(&hk().with_at(noon()).with_booted(noon()))
        .unwrap();
    assert_eq!(stamped.payload, plain.payload);
    assert_eq!(stamped.event_time, EventTime::Ground);
    let sets = sets_of(&clocks_bundle(), "elsat");
    let none = TelemetryRequest::new("el_v1", "NONE", 7_u64).with_at(noon());
    assert_eq!(
        sets.encode_telemetry(&none).unwrap().event_time,
        EventTime::Ground
    );
}

#[test]
fn float_keys_bound_the_finite_values() {
    assert_eq!(clock::SINGLE_TOP, i64::from(f32::MAX.to_bits()));
    assert_eq!(
        clock::DOUBLE_TOP,
        i64::try_from(f64::MAX.to_bits()).unwrap()
    );
}

/// What decoding reads a float clock as (`decoding.md` §8): the count times
/// the unit in binary64, rounded down to whole nanoseconds.
fn float_decodes(x: f64, unit_nanos: i128) -> i128 {
    (x * unit_nanos as f64).floor() as i128
}

proptest::proptest! {
    /// A float clock's reading decodes to at most the time, is the least
    /// value that decodes to as much, and nothing decodes later without
    /// passing the time: where its values are finer than a nanosecond, one
    /// decodes to the time exactly; otherwise the first value up that
    /// decodes to more passes it. (Coarser values can still decode alike in
    /// twos or threes, as the product rounds to binary64 too.)
    #[test]
    fn a_float_clock_reads_its_latest_value_at_or_before(
        nanos in -(1_i128 << 70)..(1_i128 << 70),
        unit in proptest::sample::select(vec![TimeUnit::S, TimeUnit::Ms, TimeUnit::Us, TimeUnit::Ns]),
        single in proptest::bool::ANY,
    ) {
        let unit_nanos = crate::decode::unit_nanos(unit);
        let x = clock::float_count(nanos, unit, single).unwrap();
        let step = |x: f64, up: bool| {
            if single {
                let y = x as f32;
                f64::from(if up { y.next_up() } else { y.next_down() })
            } else if up {
                x.next_up()
            } else {
                x.next_down()
            }
        };
        if single {
            proptest::prop_assert_eq!(f64::from(x as f32), x);
        }
        let read = float_decodes(x, unit_nanos);
        proptest::prop_assert!(read <= nanos, "{x} reads {read}, past {nanos}");
        let below = step(x, false);
        proptest::prop_assert!(float_decodes(below, unit_nanos) < read, "{below} reads as {x} does");
        if (step(x, true) - x) * (unit_nanos as f64) < 1.0 {
            proptest::prop_assert_eq!(read, nanos);
        } else {
            let mut above = step(x, true);
            for _ in 0..8 {
                if float_decodes(above, unit_nanos) != read {
                    break;
                }
                above = step(above, true);
            }
            proptest::prop_assert!(
                float_decodes(above, unit_nanos) > nanos,
                "{above} reads {}, not past {nanos}", float_decodes(above, unit_nanos)
            );
        }
    }
}

// ---- Arrays of arrays -------------------------------------------------------------

/// Arrays of arrays of bytes, each element a value of g.v: two rows of
/// three (FIXED), `rows` rows of two (ROWS), `r` rows of `c` (RC), `n` rows
/// of `n` (SQUARE), rows of two to the end of the packet (TAIL), `r` rows
/// of `c` records whose field maps g.v (RECS), four rows of `cols` records
/// of padding alone (PADS), and `y` arrays of `x` rows of `x` (CUBE); and
/// in JSON, rows of floats of any length (M).
fn grids() -> Json {
    let rows_of = |count: Json, inner: Json| {
        json!({ "kind": "array", "name": "grid", "count": count, "canonical": "g.v",
                "element": { "kind": "array", "count": inner,
                             "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } } })
    };
    let fixed = |n: u32| json!({ "kind": "fixed", "count": n });
    let field = |name: &str| json!({ "kind": "field", "field": name });
    let byte =
        |name: &str| json!({ "kind": "field", "name": name, "type": "uint", "size_bits": 8 });
    let packet = |name: &str, msg: u32, mut entries: Vec<Json>| {
        let mut all = vec![byte("id"), byte("msg")];
        all.append(&mut entries);
        json!({ "name": name, "identify": { "msg": msg }, "entries": all })
    };
    json!({
        "mdl_version": "2.5",
        "catalog": { "params": { "g.v": { "type": "f64" } } },
        "families": [
            { "name": "lab", "encoding": "binary", "byte_order": "big",
              "alias": { "kind": "bits", "offset_bits": 0, "size_bits": 8 } },
            { "name": "doc", "encoding": "json", "alias": { "kind": "path", "pointer": "/sat" } }
        ],
        "sets": [
            { "name": "lab_v1", "family": "lab", "packets": [
                packet("FIXED", 1, vec![rows_of(fixed(2), fixed(3))]),
                packet("ROWS", 2, vec![byte("rows"), rows_of(field("rows"), fixed(2))]),
                packet("RC", 3, vec![byte("r"), byte("c"), rows_of(field("r"), field("c"))]),
                packet("SQUARE", 4, vec![byte("n"), rows_of(field("n"), field("n"))]),
                packet("TAIL", 5, vec![rows_of(json!({ "kind": "remaining" }), fixed(2))]),
                packet("RECS", 6, vec![byte("r"), byte("c"), json!({
                    "kind": "array", "name": "grid", "count": field("r"),
                    "element": { "kind": "array", "count": field("c"),
                                 "element": { "kind": "struct", "name": "Rec" } } })]),
                packet("PADS", 7, vec![
                    json!({ "kind": "field", "name": "cols", "type": "uint", "size_bits": 64 }),
                    json!({ "kind": "array", "name": "grid", "count": fixed(4),
                            "element": { "kind": "array", "count": field("cols"),
                                         "element": { "kind": "struct", "name": "Pad" } } })]),
                packet("CUBE", 8, vec![byte("y"), byte("x"), json!({
                    "kind": "array", "name": "grid", "count": field("y"),
                    "element": { "kind": "array", "count": field("x"),
                                 "element": { "kind": "array", "count": field("x"),
                                              "element": { "kind": "scalar", "type": "uint",
                                                           "size_bits": 8 } } } })])
            ], "types": {
                "Rec": { "entries": [
                    { "kind": "field", "name": "v", "type": "uint", "size_bits": 8,
                      "canonical": "g.v" }
                ] },
                "Pad": { "entries": [ { "kind": "padding", "size_bits": 8 } ] }
            } },
            { "name": "doc_v1", "family": "doc", "packets": [
                { "name": "M", "entries": [
                    { "kind": "array", "name": "m", "pointer": "/m", "canonical": "g.v",
                      "optional": true,
                      "element": { "kind": "array",
                                   "element": { "kind": "scalar", "type": "float" } } }
                ] }
            ] }
        ]
    })
}

fn values(n: u32) -> Vec<SampleValue> {
    (1..=n).map(|v| SampleValue::F64(f64::from(v))).collect()
}

fn rows(rows: &[&[i128]]) -> RawValue {
    RawValue::List(
        rows.iter()
            .map(|row| RawValue::List(row.iter().map(|v| RawValue::Integer(*v)).collect()))
            .collect(),
    )
}

/// A param's values fill the elements row after row, the last index
/// fastest, as decoding reads them back.
#[test]
fn an_array_of_arrays_takes_its_params_values_row_after_row() {
    let sets = sets_of(&grids(), "lab");
    let fixed =
        |n: u32| TelemetryRequest::new("lab_v1", "FIXED", 7_u64).with_params("g.v", values(n));
    let encoded = sets.encode_telemetry(&fixed(6)).unwrap();
    assert_eq!(encoded.payload, [7, 1, 1, 2, 3, 4, 5, 6]);
    let grid = |rows: &[&[u64]]| {
        Value::Array(
            rows.iter()
                .map(|row| Value::Array(row.iter().map(|v| Value::Uint(*v)).collect()))
                .collect(),
        )
    };
    assert_eq!(
        encoded.record.get("grid"),
        Some(&grid(&[&[1, 2, 3], &[4, 5, 6]]))
    );
    let error = sets.encode_telemetry(&fixed(5)).unwrap_err();
    assert_eq!(error.code(), "missing_value");
    assert!(
        error.to_string().starts_with("packet FIXED, grid[1][2]: "),
        "{error}"
    );
    assert_eq!(code(sets.encode_telemetry(&fixed(7))), "bad_count");
}

/// One count a field holds is worked out from the values, which fill whole
/// rows; it can't be when another count isn't known.
#[test]
fn an_array_of_arrays_works_out_one_count_from_its_values() {
    let sets = sets_of(&grids(), "lab");
    let request = |packet: &str, n: u32| {
        TelemetryRequest::new("lab_v1", packet, 7_u64).with_params("g.v", values(n))
    };
    assert_eq!(
        sets.encode_telemetry(&request("ROWS", 6)).unwrap().payload,
        [7, 2, 3, 1, 2, 3, 4, 5, 6]
    );
    let error = sets.encode_telemetry(&request("ROWS", 5)).unwrap_err();
    assert_eq!(error.code(), "bad_count");
    assert_eq!(
        error.to_string(),
        "packet ROWS, grid: an array of 5 values doesn't fit: by its other counts, each \
         element of this dimension holds 2 values, and 5 isn't a multiple of 2"
    );
    // Rows to the end of the packet, likewise.
    assert_eq!(
        sets.encode_telemetry(&request("TAIL", 4)).unwrap().payload,
        [7, 5, 1, 2, 3, 4]
    );
    assert_eq!(
        code(sets.encode_telemetry(&request("TAIL", 3))),
        "bad_count"
    );

    // r and c: either given, the values give the other.
    let error = sets.encode_telemetry(&request("RC", 6)).unwrap_err();
    assert_eq!(error.code(), "missing_value");
    assert!(error.to_string().starts_with("packet RC, r: "), "{error}");
    let by_r = request("RC", 6).with_raw("r", RawValue::Integer(2));
    assert_eq!(
        sets.encode_telemetry(&by_r).unwrap().payload,
        [7, 3, 2, 3, 1, 2, 3, 4, 5, 6]
    );
    let by_c = request("RC", 6).with_raw("c", RawValue::Integer(3));
    assert_eq!(
        sets.encode_telemetry(&by_c).unwrap().payload,
        [7, 3, 2, 3, 1, 2, 3, 4, 5, 6]
    );
    // n counts both dimensions, so the values alone don't say it.
    assert_eq!(
        code(sets.encode_telemetry(&request("SQUARE", 4))),
        "missing_value"
    );
}

/// Raw lists give an array of arrays its shape, rows of one length where a
/// field counts them; a binary row of no elements takes no bits, which
/// decoding refuses.
#[test]
fn an_array_of_arrays_takes_raw_lists_of_rows() {
    let sets = sets_of(&grids(), "lab");
    let raw = |packet: &str, value: RawValue| {
        TelemetryRequest::new("lab_v1", packet, 7_u64).with_raw("grid", value)
    };
    assert_eq!(
        sets.encode_telemetry(&raw("RC", rows(&[&[1, 2], &[3, 4], &[5, 6]])))
            .unwrap()
            .payload,
        [7, 3, 3, 2, 1, 2, 3, 4, 5, 6]
    );
    let error = sets
        .encode_telemetry(&raw("RC", rows(&[&[1, 2, 3], &[4, 5]])))
        .unwrap_err();
    assert_eq!(error.code(), "bad_count");
    assert_eq!(
        error.to_string(),
        "packet RC, grid: an array of 2 values doesn't fit: c gives every array at its depth \
         one count, and another holds 3 values"
    );
    assert_eq!(
        sets.encode_telemetry(&raw("SQUARE", rows(&[&[1, 2], &[3, 4]])))
            .unwrap()
            .payload,
        [7, 4, 2, 1, 2, 3, 4]
    );
    // n is 2 by the rows, so each row holds 2.
    let error = sets
        .encode_telemetry(&raw("SQUARE", rows(&[&[1, 2, 3], &[4, 5, 6]])))
        .unwrap_err();
    assert_eq!(error.code(), "bad_count");
    assert!(
        error.to_string().starts_with("packet SQUARE, grid[0]: "),
        "{error}"
    );
    let error = sets
        .encode_telemetry(&raw("FIXED", rows(&[&[1, 2, 3], &[4, 5]])))
        .unwrap_err();
    assert_eq!(error.code(), "bad_count");
    assert!(
        error.to_string().starts_with("packet FIXED, grid[1]: "),
        "{error}"
    );
    // A row isn't a number, nor null in a binary payload.
    let error = sets
        .encode_telemetry(&raw(
            "FIXED",
            RawValue::List(vec![RawValue::Integer(1), RawValue::Null]),
        ))
        .unwrap_err();
    assert_eq!(error.code(), "wrong_type");
    assert!(
        error.to_string().starts_with("packet FIXED, grid[0]: "),
        "{error}"
    );

    let empty_rows = TelemetryRequest::new("lab_v1", "RC", 7_u64)
        .with_raw("r", RawValue::Integer(2))
        .with_raw("c", RawValue::Integer(0));
    let error = sets.encode_telemetry(&empty_rows).unwrap_err();
    assert_eq!(error.code(), "bad_count");
    assert_eq!(
        error.to_string(),
        "packet RC, grid[0]: an array of 0 values doesn't fit: an element of an array takes \
         at least one bit, and an array of no elements takes none (decoding refuses it: \
         empty_element)"
    );
    // No rows at all is an empty array.
    let none = TelemetryRequest::new("lab_v1", "RC", 7_u64)
        .with_raw("r", RawValue::Integer(0))
        .with_raw("c", RawValue::Integer(4));
    assert_eq!(sets.encode_telemetry(&none).unwrap().payload, [7, 3, 0, 4]);
}

/// Records in an array of arrays take their param's values once: a raw
/// list of empty records shapes the arrays, which each count field works
/// out from, the first ahead of the arrays' turn, the second from that.
#[test]
fn records_in_an_array_of_arrays_take_their_params_values_once() {
    let sets = sets_of(&grids(), "lab");
    let records = RawValue::List(vec![
        RawValue::List(vec![RawValue::Record(Vec::new()); 3]);
        2
    ]);
    let request = TelemetryRequest::new("lab_v1", "RECS", 7_u64)
        .with_params("g.v", values(6))
        .with_raw("grid", records);
    assert_eq!(
        sets.encode_telemetry(&request).unwrap().payload,
        [7, 6, 2, 3, 1, 2, 3, 4, 5, 6]
    );
    let counted = request
        .with_raw("r", RawValue::Integer(2))
        .with_raw("c", RawValue::Integer(3));
    assert_eq!(
        sets.encode_telemetry(&counted).unwrap().payload,
        [7, 6, 2, 3, 1, 2, 3, 4, 5, 6]
    );
}

/// Records of padding alone take no values, so their count fields alone
/// don't make them, however many the counts multiply to: past what a
/// `usize` holds too.
#[test]
fn records_of_padding_in_an_array_of_arrays_come_from_a_raw_list() {
    let sets = sets_of(&grids(), "lab");
    for cols in [3_i128, 1 << 61, 1 << 62, 1 << 63] {
        let request = TelemetryRequest::new("lab_v1", "PADS", 7_u64)
            .with_raw("cols", RawValue::Integer(cols));
        let error = sets.encode_telemetry(&request).unwrap_err();
        assert_eq!(error.code(), "missing_value", "{cols}");
        assert!(
            error.to_string().contains("its records hold only padding"),
            "{cols}: {error}"
        );
    }
}

/// A field that counts two levels of an array of arrays gives both its
/// count, whichever count field works the array out first.
#[test]
fn a_count_field_gives_every_level_it_counts() {
    let sets = sets_of(&grids(), "lab");
    let cube = |value: Vec<Vec<Vec<i128>>>| {
        let grid = RawValue::List(
            value
                .into_iter()
                .map(|rows| {
                    RawValue::List(
                        rows.into_iter()
                            .map(|row| {
                                RawValue::List(row.into_iter().map(RawValue::Integer).collect())
                            })
                            .collect(),
                    )
                })
                .collect(),
        );
        TelemetryRequest::new("lab_v1", "CUBE", 7_u64).with_raw("grid", grid)
    };
    assert_eq!(
        sets.encode_telemetry(&cube(vec![vec![vec![1, 2], vec![3, 4]]]))
            .unwrap()
            .payload,
        [7, 8, 1, 2, 1, 2, 3, 4]
    );
    for wrong in [
        vec![vec![vec![1, 2, 3], vec![4, 5, 6]]],
        vec![vec![vec![1, 2], vec![3]]],
    ] {
        let error = sets.encode_telemetry(&cube(wrong.clone())).unwrap_err();
        assert_eq!(error.code(), "bad_count", "{wrong:?}: {error}");
    }
}

/// A JSON array's arrays are each as long as the document makes them, so
/// only raw lists say where one ends.
#[test]
fn a_json_array_of_arrays_takes_raw_lists() {
    let sets = sets_of(&grids(), "doc");
    let request = || TelemetryRequest::new("doc_v1", "M", NativeId::from_text("s1"));
    let error = sets
        .encode_telemetry(&request().with_params("g.v", values(3)))
        .unwrap_err();
    assert_eq!(error.code(), "missing_value");
    assert_eq!(
        error.to_string(),
        "packet M, m: its elements are arrays, each as long as the document makes it, so \
         param g.v's values don't say where one ends: give its elements as raw lists"
    );
    let shaped = RawValue::List(vec![
        RawValue::List(vec![RawValue::Float(1.5)]),
        RawValue::List(vec![RawValue::Float(2.0), RawValue::Null]),
        RawValue::List(Vec::new()),
        RawValue::Null,
    ]);
    let encoded = sets
        .encode_telemetry(&request().with_raw("m", shaped))
        .unwrap();
    assert_eq!(
        String::from_utf8(encoded.payload).unwrap(),
        r#"{"m":[[1.5],[2,null],[],null],"sat":"s1"}"#
    );
    // An empty list of values is no rows; no values at all leaves the
    // optional array out.
    let encoded = sets
        .encode_telemetry(&request().with_params("g.v", Vec::new()))
        .unwrap();
    assert_eq!(
        String::from_utf8(encoded.payload).unwrap(),
        r#"{"m":[],"sat":"s1"}"#
    );
    let encoded = sets.encode_telemetry(&request()).unwrap();
    assert_eq!(
        String::from_utf8(encoded.payload).unwrap(),
        r#"{"sat":"s1"}"#
    );
}

/// A packet's length a field holds (IR 2.5) is worked out once the packet
/// is laid out, before the checksum, which covers it.
#[test]
fn a_length_field_holds_the_payloads_length() {
    let byte =
        |name: &str| json!({ "kind": "field", "name": name, "type": "uint", "size_bits": 8 });
    let name = json!({ "kind": "field", "name": "name", "type": "string", "text": "ascii",
                       "length": { "kind": "remaining" } });
    let check = json!({ "kind": "checksum", "name": "check", "from_bits": 16,
                        "algorithm": { "kind": "sum", "width": 8 } });
    let bundle = json!({
        "mdl_version": "2.5",
        "catalog": {},
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "bits", "offset_bits": 0, "size_bits": 8 } }],
        "sets": [{ "name": "lab_v1", "family": "lab", "packets": [
            { "name": "SPACE", "identify": { "msg": 4 },
              "length": { "kind": "field", "field": "len", "add": 2 },
              "entries": [byte("id"), byte("msg"), byte("len"), name.clone(), check] },
            { "name": "WORDS", "identify": { "msg": 5 },
              "length": { "kind": "field", "field": "len", "multiply": 2, "add": 2 },
              "entries": [byte("id"), byte("msg"), byte("len"), name] }
        ] }]
    });
    let sets = sets_of(&bundle, "lab");
    let space = |name: &str| {
        TelemetryRequest::new("lab_v1", "SPACE", 7_u64)
            .with_raw("name", RawValue::Text(name.to_string()))
    };
    // 8 bytes: len holds 8 - 2; the sum from byte 2 covers it: 6 + "rate"
    // (72 61 74 65) is 0x1B2.
    let encoded = sets.encode_telemetry(&space("rate")).unwrap();
    assert_eq!(encoded.payload, [7, 4, 6, 0x72, 0x61, 0x74, 0x65, 0xB2]);
    assert_eq!(encoded.record.get("len"), Some(&Value::Uint(6)));
    // A value given for it is the length.
    let given = |len: i128| space("rate").with_raw("len", RawValue::Integer(len));
    assert_eq!(code(sets.encode_telemetry(&given(6))), "ok");
    let error = sets.encode_telemetry(&given(5)).unwrap_err();
    assert_eq!(error.code(), "wrong_constant");
    assert!(
        error
            .to_string()
            .contains("the packet's length gives it 6, and it's given 5"),
        "{error}"
    );
    let words = |name: &str| {
        TelemetryRequest::new("lab_v1", "WORDS", 7_u64)
            .with_raw("name", RawValue::Text(name.to_string()))
    };
    // 6 bytes: (6 - 2) / 2; 7 give no whole number.
    assert_eq!(
        sets.encode_telemetry(&words("abc")).unwrap().payload,
        [7, 5, 2, b'a', b'b', b'c']
    );
    let error = sets.encode_telemetry(&words("abcd")).unwrap_err();
    assert_eq!(error.code(), "bad_length");
    assert!(
        error.to_string().contains(
            "len: a packet of 7 bytes doesn't fit: len holds (length - 2) / 2, which must be a \
             whole number of at least 0"
        ),
        "{error}"
    );
}

/// A packet's metadata identify key frames the packet with its value as
/// metadata reads it: the IR writes an integer past ±(2^53 - 1) as a
/// string, which is that integer (`api.md` §1), so it frames as one;
/// text frames as text.
/// A bytes field's key of one value fixes the field's bytes; one that
/// matches a set takes the bytes given, which must be among them, and
/// decode as no more specific packet (IR 2.6, `encoding.md` §9.3).
#[test]
fn a_bytes_key_fixes_or_takes_the_fields_bytes() {
    let sub = json!({ "kind": "field", "name": "sub", "type": "bytes",
                      "length": { "kind": "fixed", "bytes": 2 } });
    let packet = |name: &str, identify: Json| json!({ "name": name, "identify": identify, "entries": [sub.clone()] });
    let bundle = json!({
        "mdl_version": "2.6",
        "catalog": { "params": {} },
        "families": [
            { "name": "b", "encoding": "binary", "byte_order": "big",
              "alias": { "kind": "fixed", "value": "b-1" } }
        ],
        "sets": [
            { "name": "b_v1", "family": "b", "packets": [
                packet("AB", json!({ "sub": "0a0b" })),
                packet("LISTED", json!({ "sub": { "kind": "in", "values": ["0001", "0002"] } })),
                packet("NOT_AB", json!({ "sub": { "kind": "ne", "value": "0a0b" } })),
            ] }
        ]
    });
    let sets = sets_of(&bundle, "b");
    let encode = |name: &str, given: Option<&[u8]>| {
        let mut request = TelemetryRequest::new("b_v1", name, NativeId::from_text("b-1"));
        if let Some(bytes) = given {
            request = request.with_raw("sub", RawValue::Bytes(bytes.to_vec()));
        }
        sets.encode_telemetry(&request)
            .map(|encoded| encoded.payload)
            .map_err(|error| error.code())
    };
    assert_eq!(encode("AB", None), Ok(vec![0x0a, 0x0b]));
    assert_eq!(encode("AB", Some(&[0x0a, 0x0b])), Ok(vec![0x0a, 0x0b]));
    assert_eq!(encode("AB", Some(&[0x0a, 0x0c])), Err("wrong_constant"));
    assert_eq!(encode("LISTED", Some(&[0x00, 0x02])), Ok(vec![0x00, 0x02]));
    assert_eq!(encode("LISTED", Some(&[0x00, 0x03])), Err("wrong_constant"));
    assert_eq!(encode("NOT_AB", Some(&[0x12, 0x34])), Ok(vec![0x12, 0x34]));
    assert_eq!(
        encode("NOT_AB", Some(&[0x00, 0x01])),
        Err("decodes_otherwise")
    );
    assert_eq!(encode("NOT_AB", Some(&[0x0a, 0x0b])), Err("wrong_constant"));
}

#[test]
fn a_bytes_alias_writes_the_native_ids_bytes() {
    let uint = |name: &str, offset: u32| {
        json!({ "kind": "field", "name": name, "type": "uint", "offset_bits": offset,
                "size_bits": 8 })
    };
    let id = json!({ "kind": "field", "name": "id", "type": "bytes", "offset_bits": 8,
                     "length": { "kind": "fixed", "bytes": 4 } });
    // A little-endian family: the bytes still go in packet order.
    let bundle = json!({
        "mdl_version": "2.6",
        "catalog": { "params": {} },
        "families": [
            { "name": "b", "encoding": "binary", "byte_order": "little",
              "alias": { "kind": "bytes", "offset_bits": 8, "bytes": 4, "form": "hex" } },
            { "name": "u", "encoding": "binary", "byte_order": "big",
              "alias": { "kind": "bytes", "offset_bits": 0, "bytes": 16, "form": "uuid" } }
        ],
        "sets": [
            { "name": "b_v1", "family": "b", "packets": [
                { "name": "HELD", "identify": { "tag": 1 },
                  "entries": [uint("tag", 0), id, uint("v", 40)] },
                { "name": "BARE", "identify": { "tag": 2 },
                  "entries": [uint("tag", 0), uint("v", 40)] },
            ] },
            { "name": "u_v1", "family": "u", "packets": [
                { "name": "U", "entries": [uint("v", 128)] },
            ] }
        ]
    });
    let b = sets_of(&bundle, "b");
    let encode = |name: &str, native_id: NativeId, given: Option<&[u8]>| {
        let mut request =
            TelemetryRequest::new("b_v1", name, native_id).with_raw("v", RawValue::Integer(9));
        if let Some(bytes) = given {
            request = request.with_raw("id", RawValue::Bytes(bytes.to_vec()));
        }
        b.encode_telemetry(&request)
            .map(|encoded| encoded.payload)
            .map_err(|error| error.code())
    };
    let hex = NativeId::from_text("0a0b0c0d");
    assert_eq!(
        encode("HELD", hex.clone(), None),
        Ok(vec![1, 0x0a, 0x0b, 0x0c, 0x0d, 9])
    );
    assert_eq!(
        encode("BARE", hex.clone(), None),
        Ok(vec![2, 0x0a, 0x0b, 0x0c, 0x0d, 9])
    );
    // The field under the alias holds the id's bytes, and no others.
    assert_eq!(
        encode("HELD", hex.clone(), Some(&[0x0a, 0x0b, 0x0c, 0x0d])),
        Ok(vec![1, 0x0a, 0x0b, 0x0c, 0x0d, 9])
    );
    assert_eq!(
        encode("HELD", hex, Some(&[0x0a, 0x0b, 0x0c, 0x0e])),
        Err("wrong_constant")
    );
    // An integer id is its decimal spelling, read as hex.
    assert_eq!(
        encode("BARE", NativeId::from(10111213), None),
        Ok(vec![2, 0x10, 0x11, 0x12, 0x13, 9])
    );
    for refused in [
        NativeId::from_text("0A0B0C0D"),
        NativeId::from_text("0a0b"),
        NativeId::from(1011),
    ] {
        assert_eq!(encode("BARE", refused, None), Err("native_id"));
    }
    let u = sets_of(&bundle, "u");
    let request = TelemetryRequest::new(
        "u_v1",
        "U",
        NativeId::from_text("00112233-4455-6677-8899-aabbccddeeff"),
    )
    .with_raw("v", RawValue::Integer(9));
    let mut expected: Vec<u8> = (0..16).map(|n| n * 0x11).collect();
    expected.push(9);
    assert_eq!(
        u.encode_telemetry(&request).map(|encoded| encoded.payload),
        Ok(expected)
    );
}

#[test]
fn a_metadata_key_past_2_53_frames_as_an_integer() {
    let v = json!({ "kind": "field", "name": "v", "type": "uint", "size_bits": 8 });
    let packet = |name: &str, lane: Json| json!({ "name": name, "identify": { "lane": lane }, "entries": [v.clone()] });
    let bundle = json!({
        "mdl_version": "2.4",
        "catalog": { "params": {} },
        "families": [
            { "name": "m", "encoding": "binary", "byte_order": "big",
              "alias": { "kind": "fixed", "value": "m-1" }, "metadata": ["lane"] }
        ],
        "sets": [
            { "name": "m_v1", "family": "m", "packets": [
                packet("SMALL", json!(7)),
                packet("WIDE", json!("9007199254740992")),
                packet("LOW", json!("-9223372036854775808")),
                packet("HIGH", json!("18446744073709551615")),
                packet("PAST", json!("18446744073709551616")),
                packet("TEXT", json!("HK")),
            ] }
        ]
    });
    let sets = sets_of(&bundle, "m");
    for (name, framed) in [
        ("SMALL", MetadataValue::Int(7)),
        ("WIDE", MetadataValue::Int(1 << 53)),
        ("LOW", MetadataValue::Int(i64::MIN)),
        ("HIGH", MetadataValue::Uint(u64::MAX)),
        (
            "PAST",
            MetadataValue::Text("18446744073709551616".to_string()),
        ),
        ("TEXT", MetadataValue::Text("HK".to_string())),
    ] {
        let request = TelemetryRequest::new("m_v1", name, NativeId::from_text("m-1"))
            .with_raw("v", RawValue::Integer(1));
        let encoded = sets.encode_telemetry(&request).unwrap();
        assert_eq!(encoded.metadata, [("lane".to_string(), framed)], "{name}");
    }
}

/// A `path` version locator reads the set's version at its pointer
/// (`encoding.md` §9.3): one typed as an integer (IR 2.7) is written as a
/// number in exact digits, the text of the same digits as a string, and
/// each payload routes back to the set it was encoded for.
#[test]
fn a_typed_version_is_written_at_its_pointer_as_a_number() {
    let v = json!({ "kind": "field", "name": "v", "type": "uint", "pointer": "/v" });
    let held = |ty: &str| json!({ "kind": "field", "name": "ver", "type": ty, "pointer": "/ver" });
    let set = |name: &str, version: Json, entries: Json| {
        json!({ "name": name, "family": "ver", "version": version,
                "packets": [{ "name": "P", "identify": {}, "entries": entries }] })
    };
    let typed = |text: &str| json!({ "integer": text });
    let bundle = json!({
        "mdl_version": "2.7",
        "catalog": { "params": {} },
        "families": [
            { "name": "ver", "encoding": "json",
              "alias": { "kind": "fixed", "value": "ver-1" },
              "version": { "kind": "path", "pointer": "/ver" } }
        ],
        "sets": [
            set("wide", typed("9007199254740993"), json!([v.clone()])),
            set("text", json!("9007199254740993"), json!([v.clone()])),
            set("small", json!(7), json!([v.clone()])),
            set("most", typed("18446744073709551615"), json!([held("uint"), v.clone()])),
            set("least", typed("-9223372036854775808"), json!([held("int"), v.clone()])),
        ]
    });
    let sets = sets_of(&bundle, "ver");
    let bindings = Bindings::from_toml(
        "mdl_version = \"2.0\"\n[[binding]]\nfamily = \"ver\"\nnative_id = \"ver-1\"\n\
         asset = \"V\"\neffective_from = \"2026-01-01T00:00:00Z\"",
    )
    .unwrap();
    let request = |set: &str| {
        TelemetryRequest::new(set, "P", NativeId::from_text("ver-1"))
            .with_raw("v", RawValue::Integer(1))
    };
    for (set, payload) in [
        ("wide", r#"{"v":1,"ver":9007199254740993}"#),
        ("text", r#"{"v":1,"ver":"9007199254740993"}"#),
        ("small", r#"{"v":1,"ver":7}"#),
        ("most", r#"{"v":1,"ver":18446744073709551615}"#),
        ("least", r#"{"v":1,"ver":-9223372036854775808}"#),
    ] {
        let encoded = sets.encode_telemetry(&request(set)).unwrap();
        assert_eq!(String::from_utf8(encoded.payload.clone()).unwrap(), payload);
        let message = Message::new(Payload::Json(&encoded.payload), noon());
        assert_eq!(sets.route(&message, &bindings).unwrap().set.name, set);
    }
    // A field at the version's pointer takes the version: given the same
    // integer it agrees, and given another it's refused.
    let same = request("most").with_raw("ver", RawValue::Integer(i128::from(u64::MAX)));
    assert_eq!(
        String::from_utf8(sets.encode_telemetry(&same).unwrap().payload).unwrap(),
        r#"{"v":1,"ver":18446744073709551615}"#
    );
    let other = request("most").with_raw("ver", RawValue::Integer(i128::from(u64::MAX) - 1));
    assert_eq!(code(sets.encode_telemetry(&other)), "wrong_constant");
}

/// A binary family whose alias is the payload's first byte, with fields
/// that say when they have no reading with `invalid_when` (IR 2.6): at the
/// packet's top level, reading a later field or itself, and in a record of
/// an array, reading its own.
fn marked_bundle() -> Json {
    let uint =
        |name: &str| json!({ "kind": "field", "name": name, "type": "uint", "size_bits": 8 });
    let eq = |field: &str, value: u64| json!({ "kind": "compare", "field": field, "op": "eq", "value": value });
    json!({
        "mdl_version": "2.6",
        "catalog": { "params": {
            "mk.v": { "type": "f64" },
            "mk.volts": { "type": "f64" },
            "mk.w": { "type": "f64" }
        } },
        "families": [
            { "name": "mk", "encoding": "binary", "byte_order": "big",
              "alias": { "kind": "bits", "offset_bits": 0, "size_bits": 8 } }
        ],
        "sets": [
            { "name": "mk_v1", "family": "mk",
              "types": { "cell": { "entries": [
                  { "kind": "field", "name": "volts", "type": "uint", "size_bits": 8,
                    "canonical": "mk.volts", "invalid_when": eq("bad", 1) },
                  uint("bad")
              ] } },
              "packets": [
                { "name": "M", "entries": [
                    uint("id"),
                    { "kind": "field", "name": "v", "type": "uint", "size_bits": 16,
                      "conversion": { "kind": "linear", "scale": 0.5, "offset": 0 },
                      "canonical": "mk.v", "invalid_when": eq("ok", 0) },
                    uint("ok"),
                    { "kind": "array", "name": "cells", "count": { "kind": "fixed", "count": 2 },
                      "element": { "kind": "struct", "name": "cell" } },
                    { "kind": "field", "name": "w", "type": "uint", "size_bits": 8,
                      "canonical": "mk.w", "invalid_when": eq("w", 255) }
                ] }
              ] }
        ]
    })
}

/// A param's value may not go where the message's raw values make the
/// field's `invalid_when` hold, which decoding reads as no reading
/// (`invalid_raw`); a raw value may, which is how a sender says so.
#[test]
fn a_param_value_goes_only_where_invalid_when_doesnt_hold() {
    let sets = sets_of(&marked_bundle(), "mk");
    let cells = |bad: [i128; 2]| {
        RawValue::List(
            bad.into_iter()
                .map(|bad| RawValue::Record(vec![("bad".to_string(), RawValue::Integer(bad))]))
                .collect(),
        )
    };
    let request = |ok: i128, bad: [i128; 2]| {
        TelemetryRequest::new("mk_v1", "M", 7_u64)
            .with_param("mk.v", SampleValue::F64(5.0))
            .with_raw("ok", RawValue::Integer(ok))
            .with_raw("cells", cells(bad))
            .with_params(
                "mk.volts",
                vec![SampleValue::F64(3.0), SampleValue::F64(4.0)],
            )
            .with_param("mk.w", SampleValue::F64(7.0))
    };
    let encoded = sets.encode_telemetry(&request(1, [0, 0])).unwrap();
    assert_eq!(encoded.payload, [7, 0, 10, 1, 3, 0, 4, 0, 7]);
    let refused = |request: &TelemetryRequest| {
        let error = sets.encode_telemetry(request).unwrap_err();
        (error.code(), error.to_string())
    };
    let no_reading = "the message's raw values make its invalid_when hold, so it has no reading";
    assert_eq!(
        refused(&request(0, [0, 0])),
        ("invalid_raw", format!("packet M, v: {no_reading}"))
    );
    assert_eq!(
        refused(&request(1, [0, 1])),
        (
            "invalid_raw",
            format!("packet M, cells[1].volts: {no_reading}")
        )
    );
    // A field that reads itself: 255 is no reading.
    let mut all_ones = request(1, [0, 0]);
    all_ones.params.retain(|(param, _)| param != "mk.w");
    let all_ones = all_ones.with_param("mk.w", SampleValue::F64(255.0));
    assert_eq!(
        refused(&all_ones),
        ("invalid_raw", format!("packet M, w: {no_reading}"))
    );
    // Raw values say there's no reading.
    let raw = TelemetryRequest::new("mk_v1", "M", 7_u64)
        .with_raw("v", RawValue::Integer(10))
        .with_raw("ok", RawValue::Integer(0))
        .with_raw(
            "cells",
            RawValue::List(vec![
                RawValue::Record(vec![
                    ("volts".to_string(), RawValue::Integer(3)),
                    ("bad".to_string(), RawValue::Integer(1)),
                ]),
                RawValue::Record(vec![
                    ("volts".to_string(), RawValue::Integer(4)),
                    ("bad".to_string(), RawValue::Integer(0)),
                ]),
            ]),
        )
        .with_raw("w", RawValue::Integer(255));
    let encoded = sets.encode_telemetry(&raw).unwrap();
    assert_eq!(encoded.payload, [7, 0, 10, 0, 3, 1, 4, 0, 255]);
}

/// A velocity whose members are a field and a struct's fields, and a
/// quaternion of an array's elements, each with raw member values that
/// together mean no reading (IR 2.6).
fn listed_bundle() -> Json {
    let int = |name: &str, unit: Option<&str>| {
        let mut field = json!({ "kind": "field", "name": name, "type": "int", "size_bits": 16 });
        if let Some(unit) = unit {
            field["unit"] = json!(unit);
            field["conversion"] = json!({ "kind": "linear", "scale": 0.01, "offset": 0 });
        }
        field
    };
    json!({
        "mdl_version": "2.6",
        "catalog": { "params": {
            "nav.vel": { "type": "vec3", "unit": "m/s", "frame": "ECEF" },
            "adcs.q": { "type": "quat", "frame": "BODY" }
        } },
        "families": [
            { "name": "ls", "encoding": "binary", "byte_order": "big",
              "alias": { "kind": "bits", "offset_bits": 0, "size_bits": 8 } }
        ],
        "sets": [
            { "name": "ls_v1", "family": "ls",
              "types": { "yz": { "entries": [int("vy", Some("m/s")), int("vz", Some("m/s"))] } },
              "packets": [
                { "name": "V", "entries": [
                    { "kind": "field", "name": "id", "type": "uint", "size_bits": 8 },
                    int("vx", Some("m/s")),
                    { "kind": "struct", "name": "st", "struct": "yz" },
                    { "kind": "array", "name": "q", "count": { "kind": "fixed", "count": 4 },
                      "element": { "kind": "scalar", "type": "int", "size_bits": 16 } }
                  ],
                  "composites": [
                    { "canonical": "adcs.q", "frame": "BODY",
                      "members": ["q[0]", "q[1]", "q[2]", "q[3]"], "invalid": [[0, 0, 0, 0]] },
                    { "canonical": "nav.vel", "frame": "ECEF", "members": ["vx", "st.vy", "st.vz"],
                      "invalid": [[0, 0, 0], [-1, -1, -1]] }
                  ] }
              ] }
        ]
    })
}

/// A composite's value may not become raw member values it lists as no
/// reading (`invalid_raw`), rounded there or not, wherever its members
/// are; raw values given may, which is how a sender says so.
#[test]
fn a_composites_value_goes_only_where_it_doesnt_become_a_listed_one() {
    let sets = sets_of(&listed_bundle(), "ls");
    let request = |vel: [f64; 3], q: [f64; 4]| {
        TelemetryRequest::new("ls_v1", "V", 7_u64)
            .with_param(
                "nav.vel",
                SampleValue::Vec3 {
                    frame: Frame::Ecef,
                    x: vel[0],
                    y: vel[1],
                    z: vel[2],
                },
            )
            .with_param(
                "adcs.q",
                SampleValue::Quat {
                    frame: Frame::Body,
                    w: q[0],
                    x: q[1],
                    y: q[2],
                    z: q[3],
                },
            )
    };
    let encoded = sets
        .encode_telemetry(&request([0.01, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0]))
        .unwrap();
    assert_eq!(
        encoded.payload,
        [7, 0, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]
    );
    let refused = |request: &TelemetryRequest| {
        let error = sets.encode_telemetry(request).unwrap_err();
        (error.code(), error.to_string())
    };
    let listed = |path: &str, raw: &str| {
        (
            "invalid_raw",
            format!(
                "packet V, {path}: its members' values become raw values {raw}, which the \
                 composite lists as no reading"
            ),
        )
    };
    assert_eq!(
        refused(&request([0.0, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0])),
        listed("vx,st.vy,st.vz", "(0, 0, 0)")
    );
    assert_eq!(
        refused(&request([0.004, -0.001, 0.0], [1.0, 0.0, 0.0, 0.0])),
        listed("vx,st.vy,st.vz", "(0, 0, 0)")
    );
    assert_eq!(
        refused(&request([-0.01, -0.01, -0.01], [1.0, 0.0, 0.0, 0.0])),
        listed("vx,st.vy,st.vz", "(-1, -1, -1)")
    );
    assert_eq!(
        refused(&request([0.01, 0.0, 0.0], [0.0, 0.0, 0.0, 0.0])),
        listed("q[0],q[1],q[2],q[3]", "(0, 0, 0, 0)")
    );
    // Some of a list's values, not all, are a reading.
    assert_eq!(
        code(sets.encode_telemetry(&request([-0.01, -0.01, 0.0], [1.0, 0.0, 0.0, 0.0]))),
        "ok"
    );
    // Raw values say there's no reading.
    let zero = || RawValue::Integer(0);
    let raw = TelemetryRequest::new("ls_v1", "V", 7_u64)
        .with_raw("vx", zero())
        .with_raw(
            "st",
            RawValue::Record(vec![("vy".to_string(), zero()), ("vz".to_string(), zero())]),
        )
        .with_raw("q", RawValue::List(vec![zero(), zero(), zero(), zero()]));
    let encoded = sets.encode_telemetry(&raw).unwrap();
    assert_eq!(
        encoded.payload,
        [7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
}

/// Only a composite the request gives is held to its own `invalid`: another
/// of the same members, which lists none, takes the value.
#[test]
fn a_composites_listed_values_bind_no_other_composite() {
    let mut bundle = listed_bundle();
    bundle["catalog"]["params"]["nav.rate"] =
        json!({ "type": "vec3", "unit": "m/s", "frame": "ECEF" });
    bundle["sets"][0]["packets"][0]["composites"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "canonical": "nav.rate", "frame": "ECEF",
                      "members": ["vx", "st.vy", "st.vz"] }));
    let sets = sets_of(&bundle, "ls");
    let zero = SampleValue::Vec3 {
        frame: Frame::Ecef,
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    let request = |param: &str| {
        TelemetryRequest::new("ls_v1", "V", 7_u64)
            .with_param(param, zero.clone())
            .with_raw("q", RawValue::List(vec![RawValue::Integer(1); 4]))
    };
    assert_eq!(
        code(sets.encode_telemetry(&request("nav.vel"))),
        "invalid_raw"
    );
    // Given both, the one that lists them is still held to it.
    assert_eq!(
        code(sets.encode_telemetry(&request("nav.rate").with_param("nav.vel", zero.clone()))),
        "invalid_raw"
    );
    let encoded = sets.encode_telemetry(&request("nav.rate")).unwrap();
    assert_eq!(
        encoded.payload,
        [7, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 1, 0, 1]
    );
}

/// The same holds for a field worked out early, a buffer whose length an
/// earlier field gives, and for the packet's length field (IR 2.5), whose
/// value is worked out once the packet is laid out.
#[test]
fn invalid_when_holds_for_buffers_and_the_packets_length_too() {
    let eq = |field: &str, value: u64| json!({ "kind": "compare", "field": field, "op": "eq", "value": value });
    let bundle = json!({
        "mdl_version": "2.6",
        "catalog": { "params": {
            "mk.len": { "type": "u64" },
            "mk.label": { "type": "str" }
        } },
        "families": [
            { "name": "mk", "encoding": "binary", "byte_order": "big",
              "alias": { "kind": "bits", "offset_bits": 0, "size_bits": 8 } }
        ],
        "sets": [
            { "name": "mk_v1", "family": "mk", "packets": [
                { "name": "L", "length": { "kind": "field", "field": "len" }, "entries": [
                    { "kind": "field", "name": "id", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "len", "type": "uint", "size_bits": 8,
                      "canonical": "mk.len", "invalid_when": eq("ok", 0) },
                    { "kind": "field", "name": "ok", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "n", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "label", "type": "string", "text": "ascii",
                      "length": { "kind": "field", "field": "n" },
                      "canonical": "mk.label", "invalid_when": eq("ok", 2) }
                ] }
            ] }
        ]
    });
    let sets = sets_of(&bundle, "mk");
    let request = |ok: i128| {
        TelemetryRequest::new("mk_v1", "L", 7_u64)
            .with_param("mk.len", SampleValue::U64(6))
            .with_raw("ok", RawValue::Integer(ok))
            .with_param("mk.label", SampleValue::Str("hi".to_string()))
    };
    let encoded = sets.encode_telemetry(&request(1)).unwrap();
    assert_eq!(encoded.payload, [7, 6, 1, 2, b'h', b'i']);
    let refused = |ok: i128| {
        let error = sets.encode_telemetry(&request(ok)).unwrap_err();
        (error.code(), error.to_string())
    };
    let no_reading = "the message's raw values make its invalid_when hold, so it has no reading";
    assert_eq!(
        refused(0),
        ("invalid_raw", format!("packet L, len: {no_reading}"))
    );
    assert_eq!(
        refused(2),
        ("invalid_raw", format!("packet L, label: {no_reading}"))
    );
}
