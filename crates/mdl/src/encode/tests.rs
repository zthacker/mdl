use proptest::prelude::*;
use serde_json::{Value as Json, json};

use super::*;
use crate::artifact::{Artifacts, Written, build};
use crate::ir::{Artifact, RangeEnds};
use crate::read::{Loaded, read_artifact, read_bundle};
use crate::validate::validate;

const FULL_BUNDLE: &str = include_str!("../../tests/fixtures/full_bundle.json");

fn fixture() -> Json {
    serde_json::from_str(FULL_BUNDLE).unwrap()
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

fn sets_of(bundle: &Json, family: &str) -> FamilySets {
    family_sets(&artifacts_of(bundle), family)
}

fn shown(record: &Record<'_>) -> Vec<(String, Value<'static>)> {
    record
        .iter()
        .map(|(name, value)| (name.to_string(), owned(value)))
        .collect()
}

fn owned(value: &Value<'_>) -> Value<'static> {
    match value {
        Value::Uint(n) => Value::Uint(*n),
        Value::Int(n) => Value::Int(*n),
        Value::Float(x) => Value::Float(*x),
        Value::Bool(b) => Value::Bool(*b),
        Value::Str(text) => Value::Str(text.clone()),
        Value::Bytes(bytes) => Value::Bytes(bytes.clone()),
        _ => Value::Null,
    }
}

fn code<T: fmt::Debug>(result: Result<T, EncodeError>) -> &'static str {
    match result {
        Ok(encoded) => panic!("expected an error, encoded {encoded:?}"),
        Err(err) => err.code(),
    }
}

fn set_mode(set: &str) -> CommandRequest {
    CommandRequest::new(set, "eps.set_mode")
}

#[test]
fn arguments_are_written_through_the_inverse_of_their_conversions() {
    let artifacts = artifacts_of(&fixture());
    let sets = family_sets(&artifacts, "vendor_x");
    let request = set_mode("vendor_x_v2")
        .with_argument("mode", "NOMINAL")
        .with_argument("delay_s", 1.5);
    let encoded = sets.encode(&request).unwrap();
    // Opcode 26, NOMINAL is 1, 1.5 s is 15 counts of 0.1 s, then the ISO
    // checksum of those four bytes.
    assert_eq!(encoded.payload, [26, 1, 0x00, 0x0F, 0x5B, 0x7A]);
    assert_eq!(encoded.packet.name, "SET_MODE");
    assert_eq!(encoded.packet.metadata["apid"], Scalar::Int(300));
    assert_eq!(encoded.def_version, &artifacts.sets["vendor_x_v2"].digest);
    assert_eq!(
        shown(&encoded.record),
        vec![
            ("opcode".to_string(), Value::Uint(26)),
            ("mode".to_string(), Value::Uint(1)),
            ("delay".to_string(), Value::Uint(15)),
            ("check".to_string(), Value::Uint(0x5B7A)),
        ]
    );
    assert!(encoded.defaulted.is_empty());
    assert_eq!(encoded.deprecated, None);
}

#[test]
fn a_left_out_argument_takes_its_default() {
    let sets = sets_of(&fixture(), "vendor_x");
    let table =
        || CommandRequest::new("vendor_x_v2", "eps.load_table").with_argument("table", vec![0xAA]);
    let left_out = sets.encode(&table()).unwrap();
    let given = sets.encode(&table().with_argument("slot", 0_u64)).unwrap();
    assert_eq!(left_out.payload, given.payload);
    assert_eq!(left_out.defaulted, ["slot"]);
    assert!(given.defaulted.is_empty());
}

/// A set whose packet requires an argument (IR 2.3) never sends the
/// catalog's default for it; the sets that don't still do.
#[test]
fn a_set_that_requires_an_argument_sends_no_default() {
    let mode = |set: &str| set_mode(set).with_argument("mode", "SAFE");
    let vendor_x = sets_of(&fixture(), "vendor_x");
    let refused = vendor_x.encode(&mode("vendor_x_v2")).unwrap_err();
    assert_eq!(refused.code(), "missing_argument");
    assert_eq!(
        refused.to_string(),
        "command eps.set_mode, argument delay_s: the set requires it, so the catalog's default, \
         0, isn't sent"
    );
    let sent = vendor_x
        .encode(&mode("vendor_x_v2").with_argument("delay_s", 0_u64))
        .unwrap();
    assert_eq!(sent.payload, [26, 0, 0, 0, 0x7D, 0x68]);
    assert!(sent.defaulted.is_empty());
    // Vendor J's packet sends its own default, and legacy's, which doesn't
    // encode the argument, the catalog's.
    let vendor_j = sets_of(&fixture(), "vendor_j");
    let encoded = vendor_j.encode(&mode("vendor_j_v1")).unwrap();
    assert_eq!(encoded.defaulted, ["delay_s"]);
    let legacy = sets_of(&fixture(), "legacy");
    let request = mode("legacy_v1").with_target(NativeId::from_text("SAT-9"));
    assert_eq!(legacy.encode(&request).unwrap().defaulted, ["delay_s"]);

    // Required where the catalog has no default: the request needs it all
    // the same.
    let mut bundle = fixture();
    bundle["sets"][0]["commands"][1]["arguments"]["mode"]["required"] = json!(true);
    let vendor_x = sets_of(&bundle, "vendor_x");
    let request = set_mode("vendor_x_v2").with_argument("delay_s", 0_u64);
    assert_eq!(
        vendor_x.encode(&request).unwrap_err().to_string(),
        "command eps.set_mode, argument mode: it has no default, so the request needs it"
    );
}

#[test]
fn converted_values_round_to_the_nearest_raw_value_ties_away_from_zero() {
    let sets = sets_of(&fixture(), "vendor_x");
    let delay = |seconds: ArgumentValue| {
        let request = set_mode("vendor_x_v2")
            .with_argument("mode", "SAFE")
            .with_argument("delay_s", seconds);
        owned(sets.encode(&request).unwrap().record.get("delay").unwrap())
    };
    // 0.15 * 10 is 1.5000000000000002 in binary; 0.25 * 10 is exactly 2.5.
    assert_eq!(delay(0.15.into()), Value::Uint(2));
    assert_eq!(delay(0.25.into()), Value::Uint(3));
    assert_eq!(delay(0.3.into()), Value::Uint(3));
    assert_eq!(delay(0.04.into()), Value::Uint(0));
    // An integer is a number too.
    assert_eq!(delay(2_u64.into()), Value::Uint(20));
}

#[test]
fn lengths_are_computed_and_checksums_written_last() {
    let sets = sets_of(&fixture(), "vendor_x");
    let request = CommandRequest::new("vendor_x_v2", "eps.load_table")
        .with_argument("slot", 2_u64)
        .with_argument("table", vec![0xAA, 0xBB, 0xCC]);
    let encoded = sets.encode(&request).unwrap();
    assert_eq!(
        encoded.payload,
        [3, 2, 0x00, 0x03, 0xAA, 0xBB, 0xCC, 0x99, 0xBA]
    );
    assert_eq!(encoded.record.get("len"), Some(&Value::Uint(3)));
    // CRC-16/IBM-3740 of everything before it.
    assert_eq!(encoded.record.get("crc"), Some(&Value::Uint(0x99BA)));
}

#[test]
fn a_target_field_holds_the_native_id_and_checksums_cover_each_other() {
    let sets = sets_of(&fixture(), "legacy");
    let request = set_mode("legacy_v1")
        .with_argument("mode", "NOMINAL")
        .with_target(NativeId::from_text("box-1"));
    let encoded = sets.encode(&request).unwrap();
    // Mode, the id as zero-terminated ASCII, the xor of those, then their
    // 16-bit sum (the xor byte included), little-endian like the family.
    let mut expected = vec![1];
    expected.extend_from_slice(b"box-1\0");
    expected.extend_from_slice(&[0x68, 0x10, 0x02]);
    assert_eq!(encoded.payload, expected);
    assert_eq!(
        encoded.record.get("unit"),
        Some(&Value::Str("box-1".to_string()))
    );

    let safe = || set_mode("legacy_v1").with_argument("mode", "SAFE");
    assert_eq!(code(sets.encode(&safe())), "missing_target");
    let with_target = |id: &str| safe().with_target(NativeId::from_text(id));
    assert_eq!(code(sets.encode(&with_target("bóx"))), "invalid_text");
    assert_eq!(
        code(sets.encode(&with_target("a\0b"))),
        "contains_terminator"
    );
    // An integer id in a string field is written in decimal.
    let encoded = sets.encode(&safe().with_target(42_u64)).unwrap();
    assert_eq!(&encoded.payload[1..4], b"42\0");

    // Empty text is no native id (spec/api.md §1), so it names no target,
    // and isn't written as an empty string.
    let empty = sets.encode(&with_target("")).unwrap_err();
    assert_eq!(empty.code(), "missing_target");
    assert!(
        empty
            .to_string()
            .contains("the request's is empty text, which is no native id"),
        "{empty}"
    );
    // In an integer field too, before the id's type is checked.
    let mut bundle = fixture();
    bundle["sets"][2]["commands"][0]["entries"][1] = json!(
        { "kind": "field", "name": "unit", "type": "uint", "size_bits": 8, "target": true });
    let integer = sets_of(&bundle, "legacy");
    assert_eq!(code(integer.encode(&with_target(""))), "missing_target");
    assert_eq!(code(integer.encode(&with_target("box-1"))), "target_type");
}

#[test]
fn an_argument_a_set_leaves_out_can_only_be_its_default() {
    let sets = sets_of(&fixture(), "legacy");
    let request = |delay: f64| {
        set_mode("legacy_v1")
            .with_argument("mode", "SAFE")
            .with_argument("delay_s", delay)
            .with_target(NativeId::from_text("box-1"))
    };
    assert!(sets.encode(&request(0.0)).is_ok());
    assert_eq!(code(sets.encode(&request(5.0))), "not_default");
}

#[test]
fn a_json_payload_is_compact_with_its_keys_in_order() {
    let sets = sets_of(&fixture(), "vendor_j");
    let request = set_mode("vendor_j_v1")
        .with_argument("mode", "NOMINAL")
        .with_argument("delay_s", 1.5);
    let encoded = sets.encode(&request).unwrap();
    assert_eq!(
        String::from_utf8(encoded.payload).unwrap(),
        r#"{"args":{"delay":1.5,"mode":"NOMINAL"},"op":"set_mode"}"#
    );
}

/// The JSON text of a payload.
fn text(payload: &[u8]) -> &str {
    std::str::from_utf8(payload).unwrap()
}

fn json_message(text: &str) -> Message<'_> {
    Message::new(Payload::Json(text.as_bytes()), Timestamp::UNIX_EPOCH)
}

#[test]
fn an_optional_member_is_written_only_when_the_request_gives_its_argument() {
    let sets = sets_of(&fixture(), "vendor_j");
    let left_out = set_mode("vendor_j_v1").with_argument("mode", "SAFE");
    let encoded = sets.encode(&left_out).unwrap();
    assert_eq!(
        text(&encoded.payload),
        r#"{"args":{"mode":"SAFE"},"op":"set_mode"}"#
    );
    assert_eq!(encoded.defaulted, ["delay_s"]);
    // The record holds what was written, as decoding the payload gives it.
    assert_eq!(
        shown(&encoded.record),
        vec![
            ("op".to_string(), Value::Str("set_mode".into())),
            ("mode".to_string(), Value::Str("SAFE".into())),
        ]
    );
    // A value equal to the default is written as any other is.
    for (delay, written) in [(0.0, "0"), (90.0, "90")] {
        let given = left_out.clone().with_argument("delay_s", delay);
        let encoded = sets.encode(&given).unwrap();
        assert_eq!(
            text(&encoded.payload),
            format!(r#"{{"args":{{"delay":{written},"mode":"SAFE"}},"op":"set_mode"}}"#)
        );
        assert!(encoded.defaulted.is_empty());
        assert_eq!(encoded.record.iter().count(), 3);
    }
    // A field that isn't optional writes the default it's left with, as
    // every field did before IR 2.7.
    let mut always = fixture();
    let delay = always["sets"][1]["commands"][0]["entries"][2]
        .as_object_mut()
        .unwrap();
    assert!(delay.remove("optional").is_some());
    let always = sets_of(&always, "vendor_j");
    let encoded = always.encode(&left_out).unwrap();
    assert_eq!(
        text(&encoded.payload),
        r#"{"args":{"delay":0,"mode":"SAFE"},"op":"set_mode"}"#
    );
    assert_eq!(encoded.defaulted, ["delay_s"]);
    // A given value is checked as ever: the packet takes ten minutes at
    // most.
    let past = left_out.clone().with_argument("delay_s", 601.0);
    assert_eq!(code(sets.encode(&past)), "out_of_range");
}

#[test]
fn a_missing_optional_member_decodes_as_its_arguments_default() {
    let sets = sets_of(&fixture(), "vendor_j");
    let delay = |decoded: &DecodedCommand<'_>| arguments(decoded)[1].clone();
    // Missing, or null, which a JSON payload reads as nothing there.
    for payload in [
        r#"{"args":{"mode":"SAFE"},"op":"set_mode"}"#,
        r#"{"args":{"delay":null,"mode":"SAFE"},"op":"set_mode"}"#,
    ] {
        let decoded = sets
            .decode_command("vendor_j_v1", &json_message(payload))
            .unwrap();
        assert_eq!(
            delay(&decoded),
            ("delay_s".to_string(), ArgumentValue::Float(0.0))
        );
        assert_eq!(decoded.defaulted, ["delay_s"]);
        assert_eq!(decoded.record.iter().count(), 2);
        // The request leaves the argument out, as the one that made the
        // payload did, so it encodes without the member.
        let request = decoded.request();
        assert_eq!(
            request,
            set_mode("vendor_j_v1").with_argument("mode", "SAFE")
        );
        assert_eq!(
            text(&sets.encode(&request).unwrap().payload),
            r#"{"args":{"mode":"SAFE"},"op":"set_mode"}"#
        );
    }
    // A member that's there isn't defaulted, whatever it holds.
    let sent = r#"{"args":{"delay":0,"mode":"SAFE"},"op":"set_mode"}"#;
    let decoded = sets
        .decode_command("vendor_j_v1", &json_message(sent))
        .unwrap();
    assert_eq!(
        delay(&decoded),
        ("delay_s".to_string(), ArgumentValue::Float(0.0))
    );
    assert!(decoded.defaulted.is_empty());
    assert_eq!(
        text(&sets.encode(&decoded.request()).unwrap().payload),
        sent
    );
    // It's read as any member is.
    for (payload, code) in [
        (
            r#"{"args":{"delay":"0","mode":"SAFE"},"op":"set_mode"}"#,
            "wrong_type",
        ),
        (
            r#"{"args":{"delay":601,"mode":"SAFE"},"op":"set_mode"}"#,
            "out_of_range",
        ),
        // A member that isn't optional is still missed.
        (r#"{"args":{"delay":1},"op":"set_mode"}"#, "missing_value"),
    ] {
        let refused = sets.decode_command("vendor_j_v1", &json_message(payload));
        assert_eq!(decode_code(refused), code, "{payload}");
    }
}

/// The definitions of the hand cases for optional members
/// (`conformance/encoding/optional.json`): HEAT holds zone, which a
/// request always gives; timeout_s and mode in optional fields under
/// `opts`; and label, which has a default and a field that isn't optional.
fn optional_sets() -> FamilySets {
    let file: Json = serde_json::from_str(include_str!(
        "../../../../conformance/encoding/optional.json"
    ))
    .unwrap();
    sets_of(&file["definitions"], "oj")
}

proptest! {
    /// An optional member is in the payload exactly when the request gives
    /// its argument, the decoded command says which, and its request
    /// encodes to the same payload (`spec/encoding.md` §2.7, §7.4). HEAT's
    /// fields convert nothing, so the round trip is exact.
    #[test]
    fn an_optional_member_is_in_the_payload_exactly_when_its_argument_is_given(
        zone in any::<u64>(),
        timeout in proptest::option::of(prop_oneof![
            Just(60.0), Just(30.0), Just(0.0), Just(3600.0), 0.0..=3600.0_f64,
        ]),
        mode in proptest::option::of(prop_oneof![Just("HOLD"), Just("RAMP")]),
        label in proptest::option::of("[a-z]{0,4}"),
    ) {
        let sets = optional_sets();
        let mut request = CommandRequest::new("oj_v1", "o.heat").with_argument("zone", zone);
        if let Some(timeout) = timeout {
            request = request.with_argument("timeout_s", timeout);
        }
        if let Some(mode) = mode {
            request = request.with_argument("mode", mode);
        }
        if let Some(label) = &label {
            request = request.with_argument("label", label.as_str());
        }
        let encoded = sets.encode(&request).unwrap();
        let written: Json = serde_json::from_slice(&encoded.payload).unwrap();
        prop_assert_eq!(written.pointer("/opts/timeout").is_some(), timeout.is_some());
        prop_assert_eq!(written.pointer("/opts/mode").is_some(), mode.is_some());
        prop_assert_eq!(written.get("opts").is_some(), timeout.is_some() || mode.is_some());
        // The other two are always there, label as its default when it's
        // left out.
        prop_assert!(written.get("zone").is_some() && written.get("label").is_some());

        let metadata = encoded.metadata();
        let message = Message::new(Payload::Json(&encoded.payload), Timestamp::UNIX_EPOCH)
            .with_metadata(&metadata);
        let decoded = sets.decode_command("oj_v1", &message).unwrap();
        let mut missing = Vec::new();
        if timeout.is_none() {
            missing.push("timeout_s");
        }
        if mode.is_none() {
            missing.push("mode");
        }
        prop_assert_eq!(&decoded.defaulted, &missing);
        prop_assert_eq!(
            arguments(&decoded),
            vec![
                ("zone".to_string(), ArgumentValue::from(zone)),
                // The packet's own default, not the catalog's 30.
                ("timeout_s".to_string(), ArgumentValue::Float(timeout.unwrap_or(60.0))),
                ("mode".to_string(), ArgumentValue::from(mode.unwrap_or("HOLD"))),
                ("label".to_string(), ArgumentValue::from(label.as_deref().unwrap_or(""))),
            ]
        );
        let again = sets.encode(&decoded.request()).unwrap();
        prop_assert_eq!(&again.payload, &encoded.payload);
        // What the first request left out of the payload, this one does.
        for name in &missing {
            prop_assert!(again.defaulted.contains(name), "{}", name);
        }
    }
}

#[test]
fn an_object_of_members_left_out_isnt_written() {
    let mut bundle = fixture();
    bundle["sets"][1]["commands"][0]["entries"][2]["pointer"] = json!("/timing/after/delay");
    let sets = sets_of(&bundle, "vendor_j");
    let left_out = set_mode("vendor_j_v1").with_argument("mode", "SAFE");
    let encoded = sets.encode(&left_out).unwrap();
    assert_eq!(
        text(&encoded.payload),
        r#"{"args":{"mode":"SAFE"},"op":"set_mode"}"#
    );
    let decoded = sets
        .decode_command("vendor_j_v1", &json_message(text(&encoded.payload)))
        .unwrap();
    assert_eq!(decoded.defaulted, ["delay_s"]);
    let given = left_out.with_argument("delay_s", 30.0);
    assert_eq!(
        text(&sets.encode(&given).unwrap().payload),
        r#"{"args":{"mode":"SAFE"},"op":"set_mode","timing":{"after":{"delay":30}}}"#
    );
    // An object on the way that's there and empty, or null, holds no
    // member either.
    for payload in [
        r#"{"args":{"mode":"SAFE"},"op":"set_mode","timing":{}}"#,
        r#"{"args":{"mode":"SAFE"},"op":"set_mode","timing":{"after":null}}"#,
    ] {
        let decoded = sets
            .decode_command("vendor_j_v1", &json_message(payload))
            .unwrap();
        assert_eq!(decoded.defaulted, ["delay_s"], "{payload}");
    }
}

#[test]
fn requests_are_checked_against_the_catalog() {
    let sets = sets_of(&fixture(), "vendor_x");
    let nominal = || set_mode("vendor_x_v2").with_argument("mode", "NOMINAL");
    let table = |slot: ArgumentValue| {
        CommandRequest::new("vendor_x_v2", "eps.load_table")
            .with_argument("table", vec![1])
            .with_argument("slot", slot)
    };
    let cases: Vec<(CommandRequest, &str)> = vec![
        (set_mode("vendor_x_v9"), "unknown_set"),
        (
            CommandRequest::new("vendor_x_v2", "eps.nope"),
            "unknown_command",
        ),
        (nominal().with_argument("speed", 1), "unknown_argument"),
        (
            nominal().with_argument("mode", "SAFE"),
            "duplicate_argument",
        ),
        (set_mode("vendor_x_v2"), "missing_argument"),
        (
            set_mode("vendor_x_v2").with_argument("mode", 1),
            "wrong_type",
        ),
        (
            set_mode("vendor_x_v2").with_argument("mode", "SCIENCE"),
            "unknown_state",
        ),
        (nominal().with_argument("delay_s", 3600.5), "out_of_range"),
        (nominal().with_argument("delay_s", -0.5), "out_of_range"),
        (nominal().with_argument("delay_s", f64::NAN), "non_finite"),
        (nominal().with_argument("delay_s", "soon"), "wrong_type"),
        (table(ArgumentValue::Uint(8)), "out_of_range"),
        (table(ArgumentValue::Int(-1)), "out_of_range"),
        (table(ArgumentValue::Float(1.5)), "wrong_type"),
        (table(ArgumentValue::Bool(true)), "wrong_type"),
        // An integral double past i128 is still an integer out of range.
        (table(ArgumentValue::Float(1e39)), "out_of_range"),
    ];
    for (request, expected) in cases {
        assert_eq!(code(sets.encode(&request)), expected, "{request:?}");
    }
    // Numbers compare by value: 3.0 is the integer 3.
    assert!(sets.encode(&table(ArgumentValue::Float(3.0))).is_ok());
    // The JSON set doesn't encode eps.load_table.
    let json = sets_of(&fixture(), "vendor_j");
    assert_eq!(
        code(json.encode(&CommandRequest::new("vendor_j_v1", "eps.load_table"))),
        "unknown_command"
    );
}

#[test]
fn errors_name_the_command_and_what_went_wrong() {
    let sets = sets_of(&fixture(), "vendor_x");
    let request = set_mode("vendor_x_v2")
        .with_argument("mode", "NOMINAL")
        .with_argument("delay_s", 4000);
    assert_eq!(
        sets.encode(&request).unwrap_err().to_string(),
        "command eps.set_mode, argument delay_s: 4000 is outside its range, 0 to 3600"
    );
}

/// The fixture with vendor_x_v2's SET_MODE taking delay_s up to a minute,
/// half of one when left out (IR 2.2), in minutes.
fn limited() -> Json {
    let mut bundle = fixture();
    bundle["sets"][0]["commands"][1]["arguments"]["delay_s"] =
        json!({ "unit": "min", "range": { "max": 1 }, "default": 0.5 });
    bundle
}

#[test]
fn a_packet_sends_only_the_states_it_accepts() {
    // eps.set_mode has PAYLOAD, which vendor X's and legacy_v1's packets
    // don't accept (IR 2.3) and vendor J's string field writes.
    let payload = |set: &str| set_mode(set).with_argument("mode", "PAYLOAD");
    let refused = sets_of(&fixture(), "vendor_x")
        .encode(&payload("vendor_x_v2"))
        .unwrap_err();
    assert_eq!(refused.code(), "unsupported_state");
    assert_eq!(
        refused.to_string(),
        "command eps.set_mode, argument mode: the set doesn't accept state \"PAYLOAD\"; it \
         accepts \"SAFE\" and \"NOMINAL\""
    );
    // A name the catalog doesn't have is still unknown.
    let unknown = sets_of(&fixture(), "vendor_x")
        .encode(&set_mode("vendor_x_v2").with_argument("mode", "SCIENCE"))
        .unwrap_err();
    assert_eq!(unknown.code(), "unknown_state");
    let json = sets_of(&fixture(), "vendor_j");
    let sent = json.encode(&payload("vendor_j_v1")).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&sent.payload),
        r#"{"args":{"mode":"PAYLOAD"},"op":"set_mode"}"#
    );
    // legacy_v1's field gives PAYLOAD raw value 2, which decodes to the
    // state and is then refused.
    let legacy = sets_of(&fixture(), "legacy");
    let mut command = vec![2];
    command.extend_from_slice(b"box-1\0");
    let parity = command.iter().fold(0u8, |acc, byte| acc ^ byte);
    command.push(parity);
    let sum = command.iter().map(|byte| u16::from(*byte)).sum::<u16>();
    command.extend_from_slice(&sum.to_le_bytes());
    let refused = legacy
        .decode_command("legacy_v1", &binary(&command))
        .unwrap_err();
    assert_eq!(refused.code(), "unsupported_state");
    assert_eq!(
        refused.to_string(),
        "command eps.set_mode, argument mode: the set doesn't accept state \"PAYLOAD\"; it \
         accepts \"SAFE\" and \"NOMINAL\""
    );
    command[0] = 1;
    let parity = command[..7].iter().fold(0u8, |acc, byte| acc ^ byte);
    command[7] = parity;
    let sum = command[..8]
        .iter()
        .map(|byte| u16::from(*byte))
        .sum::<u16>();
    command[8..].copy_from_slice(&sum.to_le_bytes());
    assert!(
        legacy
            .decode_command("legacy_v1", &binary(&command))
            .is_ok()
    );
}

#[test]
fn a_list_of_states_is_checked_value_by_value_against_those_accepted() {
    let bundle = json!({
        "mdl_version": "2.3",
        "catalog": { "commands": { "lab.modes": { "arguments": [
            { "name": "modes", "type": "enum", "states": ["A", "B", "C"],
              "list": { "max": 3 }, "default": ["A"] }
        ] } } },
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "lab-1" } }],
        "sets": [{ "name": "lab_v1", "family": "lab", "commands": [{
            "name": "MODES", "canonical": "lab.modes",
            "arguments": { "modes": { "states": ["A", "B"] } },
            "entries": [
                { "kind": "field", "name": "n", "type": "uint", "size_bits": 8 },
                { "kind": "array", "name": "modes", "argument": "modes",
                  "count": { "kind": "field", "field": "n" },
                  "element": { "kind": "scalar", "type": "uint", "size_bits": 8,
                               "conversion": { "kind": "states", "states": [
                                   { "raw": 0, "name": "A" }, { "raw": 1, "name": "B" },
                                   { "raw": 2, "name": "C" }
                               ] } } }
            ]
        }] }]
    });
    let sets = sets_of(&bundle, "lab");
    let modes = |values: &[&str]| {
        CommandRequest::new("lab_v1", "lab.modes").with_argument(
            "modes",
            ArgumentValue::List(values.iter().map(|v| ArgumentValue::from(*v)).collect()),
        )
    };
    assert_eq!(sets.encode(&modes(&["B", "A"])).unwrap().payload, [2, 1, 0]);
    let refused = sets.encode(&modes(&["A", "C", "Z"])).unwrap_err();
    assert_eq!(refused.code(), "unsupported_state");
    assert_eq!(
        refused.to_string(),
        "command lab.modes, argument modes: value 1: the set doesn't accept state \"C\"; it \
         accepts \"A\" and \"B\""
    );
    // The first value refused is the error, whichever its code.
    assert_eq!(
        sets.encode(&modes(&["Z", "C"])).unwrap_err().code(),
        "unknown_state"
    );
    let decoded = sets.decode_command("lab_v1", &binary(&[2, 1, 2]));
    assert_eq!(decode_code(decoded), "unsupported_state");
}

/// A list's value outside the range the set's packet narrows its argument
/// to, which the catalog's would allow, says the range is the set's, as a
/// single value does; one the catalog's range refuses too doesn't.
#[test]
fn a_list_value_outside_the_sets_range_says_so() {
    let byte =
        |name: &str| json!({ "kind": "field", "name": name, "type": "uint", "size_bits": 8 });
    let element = json!({ "kind": "scalar", "type": "uint", "size_bits": 8 });
    let bundle = json!({
        "mdl_version": "2.5",
        "catalog": { "commands": { "lab.levels": { "arguments": [
            { "name": "levels", "type": "i64", "range": { "min": 0, "max": 100 },
              "list": { "max": 3 } },
            { "name": "grid", "type": "i64", "range": { "min": 0, "max": 100 },
              "list": { "max": 2, "each": { "min": 1, "max": 2 } } }
        ] } } },
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "lab-1" } }],
        "sets": [{ "name": "lab_v1", "family": "lab", "commands": [{
            "name": "LEVELS", "canonical": "lab.levels",
            "arguments": { "levels": { "range": { "min": 0, "max": 10 } },
                           "grid": { "range": { "min": 0, "max": 10 } } },
            "entries": [
                byte("n"),
                { "kind": "array", "name": "levels", "argument": "levels",
                  "count": { "kind": "field", "field": "n" }, "element": element.clone() },
                byte("r"),
                byte("c"),
                { "kind": "array", "name": "grid", "argument": "grid",
                  "count": { "kind": "field", "field": "r" },
                  "element": { "kind": "array", "count": { "kind": "field", "field": "c" },
                               "element": element } }
            ]
        }] }]
    });
    let sets = sets_of(&bundle, "lab");
    let list = |values: &[i64]| {
        ArgumentValue::List(values.iter().map(|v| ArgumentValue::from(*v)).collect())
    };
    let request = |levels: &[i64], grid: &[&[i64]]| {
        CommandRequest::new("lab_v1", "lab.levels")
            .with_argument("levels", list(levels))
            .with_argument(
                "grid",
                ArgumentValue::List(grid.iter().map(|row| list(row)).collect()),
            )
    };
    assert_eq!(
        sets.encode(&request(&[3, 10], &[&[1, 2]])).unwrap().payload,
        [2, 3, 10, 1, 2, 1, 2]
    );
    let refused = |levels: &[i64], grid: &[&[i64]]| {
        sets.encode(&request(levels, grid)).unwrap_err().to_string()
    };
    assert_eq!(
        refused(&[3, 50], &[&[1, 2]]),
        "command lab.levels, argument levels: value 1: 50 is outside its range, 0 to 10 in set \
         lab_v1 (0 to 100 in the catalog)"
    );
    assert_eq!(
        refused(&[3, 500], &[&[1, 2]]),
        "command lab.levels, argument levels: value 1: 500 is outside its range, 0 to 10"
    );
    assert_eq!(
        refused(&[3], &[&[1, 2], &[4, 50]]),
        "command lab.levels, argument grid: value 1: value 1: 50 is outside its range, 0 to 10 \
         in set lab_v1 (0 to 100 in the catalog)"
    );
}

#[test]
fn a_packet_encodes_what_its_own_limits_allow_with_its_own_default() {
    let sets = sets_of(&limited(), "vendor_x");
    let nominal = || set_mode("vendor_x_v2").with_argument("mode", "NOMINAL");
    assert_eq!(
        sets.encode(&nominal().with_argument("delay_s", 61))
            .unwrap_err()
            .to_string(),
        "command eps.set_mode, argument delay_s: 61 is outside its range, 0 to 60 in set \
         vendor_x_v2 (0 to 3600 in the catalog)"
    );
    assert!(sets.encode(&nominal().with_argument("delay_s", 60)).is_ok());
    // Half a minute is 300 counts of 0.1 s.
    let encoded = sets.encode(&nominal()).unwrap();
    assert_eq!(encoded.defaulted, ["delay_s"]);
    assert_eq!(encoded.record.get("delay"), Some(&Value::Uint(300)));
    // Another vendor's packet keeps the catalog's range.
    let json = sets_of(&limited(), "vendor_j");
    let request = set_mode("vendor_j_v1")
        .with_argument("mode", "NOMINAL")
        .with_argument("delay_s", 61);
    assert!(json.encode(&request).is_ok());
    // A command sent outside the packet's range decodes to the problem.
    let open = sets_of(&fixture(), "vendor_x");
    let payload = open
        .encode(&nominal().with_argument("delay_s", 61))
        .unwrap()
        .payload;
    assert_eq!(
        decode_code(sets.decode_command("vendor_x_v2", &framed(&payload))),
        "out_of_range"
    );
    let decoded = sets
        .decode_command("vendor_x_v2", &framed(&encoded.payload))
        .unwrap();
    assert_eq!(decoded.defaulted, Vec::<&str>::new());
    assert_eq!(arguments(&decoded)[1].1, ArgumentValue::Float(30.0));
}

/// Layouts the fixture doesn't have. Family `lab`: a fixed-length ASCII
/// name, a binary32, padding and a 12-bit signed field (lab_v1); a command
/// with no payload (lab_v2); linear and polynomial inverses (lab_v3); an
/// empty value read to the end after a gap (lab_v4); a length stored as
/// (n + 2) / 2 (lab_v5); two commands told apart by a text tag (lab_v6);
/// conversions whose inverse doesn't undo them exactly, and a negative
/// scale (lab_v7); a linear table read backwards (lab_v8); a spline with an
/// inverse table (lab_v9); an argument in Celsius for a field in kelvin
/// (lab_v10); terminated buffers (lab_v11, lab_v12); list arguments: two
/// arrays sharing a count, records of three lists and a constant, and
/// one-bit flags and names read to the end (lab_v13). Family `web`: a JSON
/// command with no fields (web_v1), and the lists as JSON arrays (web_v2).
fn lab() -> Json {
    let bytes = |name: &str| json!({ "arguments": [{ "name": name, "type": "bytes" }] });
    // A command's name in a NUL-terminated eight-byte buffer.
    let padded_tag = |name: &str| {
        json!({ "kind": "field", "name": "tag", "type": "string", "text": "ascii",
                "length": { "kind": "fixed", "bytes": 8, "terminator": 0 }, "value": name })
    };
    let points = |pairs: &[(f64, f64)]| {
        Json::Array(
            pairs
                .iter()
                .map(|(raw, value)| json!({ "raw": raw, "value": value }))
                .collect(),
        )
    };
    let tag = |text: &str| {
        json!({ "kind": "field", "name": "tag", "type": "string", "text": "ascii",
                "length": { "kind": "fixed", "bytes": 4 }, "value": text })
    };
    json!({
        "mdl_version": "2.6",
        "catalog": { "commands": {
            "lab.tune": { "arguments": [
                { "name": "name", "type": "str" },
                { "name": "gain", "type": "f64", "default": 1.0 },
                { "name": "offset", "type": "i64", "range": { "min": -2048, "max": 2047 },
                  "default": 0 }
            ] },
            "lab.ping": {},
            "lab.scale": { "arguments": [
                { "name": "level", "type": "f64", "range": { "min": 0, "max": 25 } },
                { "name": "trim", "type": "f64", "range": { "min": 0, "max": 10 } }
            ] },
            "lab.blob": bytes("data"),
            "lab.load": bytes("data"),
            "lab.pong": {},
            "lab.heat": { "arguments": [
                { "name": "temp", "type": "f64", "range": { "min": -40, "max": 60 } }
            ] },
            "lab.cool": { "arguments": [
                { "name": "temp", "type": "f64", "unit": "Cel",
                  "range": { "min": -50, "max": 50 } }
            ] },
            "lab.pump": { "arguments": [
                { "name": "rate", "type": "f64", "range": { "min": 0, "max": 12 } }
            ] },
            "lab.burst": { "arguments": [
                { "name": "samples", "type": "i64", "range": { "min": -100, "max": 100 },
                  "list": { "max": 6 } },
                { "name": "weights", "type": "f64", "range": { "min": 0, "max": 100 },
                  "list": { "max": 6 } }
            ] },
            "lab.route": { "arguments": [
                { "name": "lat", "type": "f64", "range": { "min": -90, "max": 90 },
                  "list": { "min": 1, "max": 4 } },
                { "name": "lon", "type": "f64", "range": { "min": -180, "max": 180 },
                  "list": { "min": 1, "max": 4 } },
                { "name": "alt", "type": "u64", "range": { "max": 1000 },
                  "list": { "min": 1, "max": 4 } }
            ] },
            "lab.clock": { "arguments": [{ "name": "at", "type": "time" }] },
            "lab.when": { "arguments": [
                { "name": "at", "type": "time", "default": "2026-06-01T00:00:00Z" }
            ] },
            "lab.stamp": { "arguments": [{ "name": "at", "type": "time" }] },
            "lab.mask": { "arguments": [
                { "name": "flags", "type": "bool", "list": { "min": 4, "max": 4 } },
                { "name": "names", "type": "str", "list": { "max": 3 } }
            ] },
            "lab.drift": { "arguments": [
                { "name": "temp", "type": "f64", "range": { "min": -100, "max": 100 } },
                { "name": "delay", "type": "f64", "range": { "min": 0, "max": 3600.06 } },
                { "name": "count", "type": "f64", "range": { "min": 0, "max": 100.09 } },
                { "name": "gain", "type": "f64", "range": { "min": 0, "max": 10 } }
            ] }
        } },
        "families": [
            { "name": "lab", "encoding": "binary", "byte_order": "big",
              "alias": { "kind": "fixed", "value": "lab-1" } },
            { "name": "web", "encoding": "json", "alias": { "kind": "path", "pointer": "/id" } }
        ],
        "sets": [
            { "name": "lab_v1", "family": "lab", "commands": [{
                "name": "TUNE", "canonical": "lab.tune", "entries": [
                    { "kind": "field", "name": "name", "type": "string", "text": "ascii",
                      "length": { "kind": "fixed", "bytes": 4 }, "argument": "name" },
                    { "kind": "field", "name": "gain", "type": "float", "size_bits": 32,
                      "argument": "gain" },
                    { "kind": "padding", "size_bits": 4 },
                    { "kind": "field", "name": "offset", "type": "int", "size_bits": 12,
                      "argument": "offset" }
                ]
            }] },
            { "name": "lab_v2", "family": "lab", "commands": [
                { "name": "PING", "canonical": "lab.ping" }
            ] },
            { "name": "lab_v3", "family": "lab", "commands": [{
                "name": "SCALE", "canonical": "lab.scale", "entries": [
                    { "kind": "field", "name": "level", "type": "uint", "size_bits": 8,
                      "conversion": { "kind": "linear", "scale": 0.1, "offset": 0.0 },
                      "argument": "level" },
                    { "kind": "field", "name": "trim", "type": "uint", "size_bits": 8,
                      "conversion": { "kind": "poly", "coefficients": [0.01, 0.1] },
                      "inverse": { "kind": "poly", "coefficients": [-0.1, 10] },
                      "argument": "trim" },
                    { "kind": "field", "name": "unit", "type": "int", "size_bits": 16,
                      "target": true }
                ]
            }] },
            { "name": "lab_v4", "family": "lab", "commands": [{
                "name": "BLOB", "canonical": "lab.blob", "entries": [
                    { "kind": "field", "name": "kind", "type": "uint", "size_bits": 8,
                      "value": 44 },
                    { "kind": "field", "name": "data", "type": "bytes", "offset_bits": 32,
                      "length": { "kind": "remaining" }, "argument": "data" }
                ]
            }] },
            { "name": "lab_v5", "family": "lab", "commands": [{
                "name": "LOAD", "canonical": "lab.load", "entries": [
                    { "kind": "field", "name": "len", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "data", "type": "bytes",
                      "length": { "kind": "field", "field": "len", "multiply": 2, "add": -2 },
                      "argument": "data" }
                ]
            }] },
            { "name": "lab_v6", "family": "lab", "commands": [
                { "name": "PING", "canonical": "lab.ping", "entries": [tag("PING")] },
                { "name": "PONG", "canonical": "lab.pong", "entries": [tag("PONG")] }
            ] },
            { "name": "lab_v7", "family": "lab", "commands": [{
                "name": "DRIFT", "canonical": "lab.drift", "entries": [
                    { "kind": "field", "name": "temp", "type": "float", "size_bits": 64,
                      "conversion": { "kind": "linear", "scale": 0.01, "offset": -40.0 },
                      "argument": "temp" },
                    { "kind": "field", "name": "delay", "type": "int", "size_bits": 32,
                      "conversion": { "kind": "linear", "scale": -0.1, "offset": 0.0 },
                      "argument": "delay" },
                    { "kind": "field", "name": "count", "type": "uint", "size_bits": 16,
                      "conversion": { "kind": "poly", "coefficients": [0, 0.1] },
                      "inverse": { "kind": "poly", "coefficients": [0.7, 10] },
                      "argument": "count" },
                    { "kind": "field", "name": "gain", "type": "float", "size_bits": 64,
                      "conversion": { "kind": "poly", "coefficients": [0, 2] },
                      "inverse": { "kind": "poly", "coefficients": [0.001, 0.5] },
                      "argument": "gain" }
                ]
            }] },
            { "name": "lab_v8", "family": "lab", "commands": [{
                "name": "HEAT", "canonical": "lab.heat", "entries": [
                    { "kind": "field", "name": "temp", "type": "uint", "size_bits": 16,
                      "conversion": { "kind": "table", "points": points(&[
                          (0.0, -40.0), (1000.0, 0.0), (3000.0, 60.0)]) },
                      "argument": "temp" }
                ]
            }] },
            { "name": "lab_v9", "family": "lab", "commands": [{
                "name": "PUMP", "canonical": "lab.pump", "entries": [
                    { "kind": "field", "name": "rate", "type": "uint", "size_bits": 8,
                      "conversion": { "kind": "spline", "points": points(&[
                          (0.0, 0.0), (100.0, 4.0), (200.0, 10.0), (255.0, 12.0)]) },
                      "inverse": { "kind": "table", "points": points(&[
                          (0.0, 0.0), (4.0, 100.0), (10.0, 200.0), (12.0, 255.0)]) },
                      "argument": "rate" }
                ]
            }] },
            { "name": "lab_v10", "family": "lab", "commands": [{
                "name": "COOL", "canonical": "lab.cool", "entries": [
                    { "kind": "field", "name": "temp", "type": "uint", "size_bits": 16,
                      "unit": "K", "conversion": { "kind": "linear", "scale": 0.01, "offset": 0.0 },
                      "argument": "temp" }
                ]
            }] },
            { "name": "lab_v11", "family": "lab", "commands": [
                { "name": "TUNE", "canonical": "lab.tune", "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 11 },
                    { "kind": "field", "name": "name", "type": "string", "text": "ascii",
                      "length": { "kind": "fixed", "bytes": 8, "terminator": 0 },
                      "argument": "name" },
                    { "kind": "field", "name": "gain", "type": "float", "size_bits": 32,
                      "argument": "gain" },
                    { "kind": "field", "name": "offset", "type": "int", "size_bits": 16,
                      "argument": "offset" }
                ] },
                { "name": "BLOB", "canonical": "lab.blob", "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 12 },
                    { "kind": "field", "name": "data", "type": "bytes",
                      "length": { "kind": "fixed", "bytes": 6, "terminator": 255 },
                      "argument": "data" },
                    { "kind": "field", "name": "tail", "type": "uint", "size_bits": 8, "value": 7 }
                ] }
            ] },
            { "name": "lab_v12", "family": "lab", "commands": [
                { "name": "PING", "canonical": "lab.ping", "entries": [padded_tag("PING")] },
                { "name": "PONG", "canonical": "lab.pong", "entries": [padded_tag("PONG")] }
            ] },
            { "name": "lab_v13", "family": "lab",
              "types": { "waypoint": { "entries": [
                  { "kind": "field", "name": "kind", "type": "uint", "size_bits": 8, "value": 7 },
                  { "kind": "field", "name": "lat", "type": "int", "size_bits": 32,
                    "conversion": { "kind": "linear", "scale": 1e-7, "offset": 0.0 },
                    "argument": "lat" },
                  { "kind": "field", "name": "lon", "type": "int", "size_bits": 32,
                    "conversion": { "kind": "linear", "scale": 1e-7, "offset": 0.0 },
                    "argument": "lon" },
                  { "kind": "field", "name": "alt", "type": "uint", "size_bits": 16,
                    "argument": "alt" }
              ] } },
              "commands": [
                { "name": "BURST", "canonical": "lab.burst", "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 21 },
                    { "kind": "field", "name": "n", "type": "uint", "size_bits": 8 },
                    { "kind": "array", "name": "samples", "count": { "kind": "field", "field": "n" },
                      "element": { "kind": "scalar", "type": "int", "size_bits": 16 },
                      "argument": "samples" },
                    { "kind": "array", "name": "weights", "count": { "kind": "field", "field": "n" },
                      "element": { "kind": "scalar", "type": "uint", "size_bits": 8,
                          "conversion": { "kind": "linear", "scale": 0.5, "offset": 0.0 } },
                      "argument": "weights" }
                ] },
                { "name": "ROUTE", "canonical": "lab.route", "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 22 },
                    { "kind": "field", "name": "count", "type": "uint", "size_bits": 8 },
                    { "kind": "array", "name": "waypoints",
                      "count": { "kind": "field", "field": "count" },
                      "element": { "kind": "struct", "name": "waypoint" } },
                    { "kind": "field", "name": "end", "type": "uint", "size_bits": 8, "value": 238 }
                ] },
                { "name": "MASK", "canonical": "lab.mask", "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 23 },
                    { "kind": "array", "name": "flags", "count": { "kind": "fixed", "count": 4 },
                      "element": { "kind": "scalar", "type": "bool", "size_bits": 1 },
                      "argument": "flags" },
                    { "kind": "padding", "size_bits": 4 },
                    { "kind": "array", "name": "names", "count": { "kind": "remaining" },
                      "element": { "kind": "scalar", "type": "string", "text": "ascii",
                          "length": { "kind": "fixed", "bytes": 4, "terminator": 0 } },
                      "argument": "names" }
                ] }
            ] },
            // Time arguments (IR 2.6): a CCSDS-style count of 2^-16 s on
            // TAI, a signed count of ms, and RFC 3339 text.
            { "name": "lab_v14", "family": "lab", "commands": [
                { "name": "CLOCK", "canonical": "lab.clock", "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 31 },
                    { "kind": "field", "name": "at", "type": "uint", "size_bits": 48,
                      "conversion": { "kind": "time", "epoch": "1958-01-01T00:00:00Z",
                                      "scale": "tai", "unit": "s", "fraction_bits": 16 },
                      "argument": "at" }
                ] },
                { "name": "WHEN", "canonical": "lab.when", "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 32 },
                    { "kind": "field", "name": "at", "type": "int", "size_bits": 32,
                      "conversion": { "kind": "time", "epoch": "2026-06-01T00:00:00Z",
                                      "scale": "utc", "unit": "ms" },
                      "argument": "at" }
                ] },
                { "name": "STAMP", "canonical": "lab.stamp", "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 33 },
                    { "kind": "field", "name": "at", "type": "string", "text": "ascii",
                      "length": { "kind": "fixed", "bytes": 32, "terminator": 0 },
                      "conversion": { "kind": "time" }, "argument": "at" }
                ] }
            ] },
            { "name": "web_v1", "family": "web", "commands": [
                { "name": "PING", "canonical": "lab.ping" }
            ] },
            { "name": "web_v2", "family": "web",
              "types": { "waypoint": { "entries": [
                  { "kind": "field", "name": "lat", "type": "float", "pointer": "/lat",
                    "argument": "lat" },
                  { "kind": "field", "name": "lon", "type": "float", "pointer": "/lon",
                    "argument": "lon" },
                  { "kind": "field", "name": "alt", "type": "uint", "pointer": "/alt",
                    "argument": "alt" }
              ] } },
              "commands": [
                { "name": "BURST", "canonical": "lab.burst", "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "pointer": "/op", "value": 21 },
                    { "kind": "array", "name": "samples", "pointer": "/s",
                      "element": { "kind": "scalar", "type": "int" }, "argument": "samples" },
                    { "kind": "array", "name": "weights", "pointer": "/w",
                      "element": { "kind": "scalar", "type": "float" }, "argument": "weights" }
                ] },
                { "name": "ROUTE", "canonical": "lab.route", "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "pointer": "/op", "value": 22 },
                    { "kind": "array", "name": "waypoints", "pointer": "/wps",
                      "element": { "kind": "struct", "name": "waypoint" } }
                ] }
            ] }
        ]
    })
}

fn tune(name: &str) -> CommandRequest {
    CommandRequest::new("lab_v1", "lab.tune").with_argument("name", name)
}

#[test]
fn fixed_strings_floats_padding_and_signed_fields_are_laid_out_bit_by_bit() {
    let sets = sets_of(&lab(), "lab");
    let request = tune("PING")
        .with_argument("gain", 1.5)
        .with_argument("offset", -2);
    let encoded = sets.encode(&request).unwrap();
    // 1.5 as binary32 is 3FC00000; four zero bits; -2 in 12 bits is FFE.
    assert_eq!(
        encoded.payload,
        [b'P', b'I', b'N', b'G', 0x3F, 0xC0, 0x00, 0x00, 0x0F, 0xFE]
    );
    assert_eq!(encoded.record.get("offset"), Some(&Value::Int(-2)));
    // A binary32 field holds the nearest binary32, as decoding reads it.
    let encoded = sets
        .encode(&tune("PING").with_argument("gain", 0.1))
        .unwrap();
    assert_eq!(
        encoded.record.get("gain"),
        Some(&Value::Float(f64::from(0.1_f32)))
    );

    assert_eq!(code(sets.encode(&tune("PIN"))), "bad_length");
    let err = sets.encode(&tune("PÏNG")).unwrap_err();
    // The error carries the encoding, and its message names it.
    let ascii = FieldProblem::InvalidText {
        encoding: TextEncoding::Ascii,
    };
    assert!(
        matches!(&err, EncodeError::Field { problem, .. } if *problem == ascii),
        "{err:?}"
    );
    assert!(
        err.to_string()
            .ends_with("the text can't be written as ASCII"),
        "{err}"
    );
    assert_eq!(
        code(sets.encode(&tune("PING").with_argument("gain", 1e39))),
        "raw_range"
    );
}

#[test]
fn a_terminated_buffer_is_padded_with_its_terminator() {
    let sets = sets_of(&lab(), "lab");
    let tune = |name: &str| CommandRequest::new("lab_v11", "lab.tune").with_argument("name", name);
    let encoded = sets.encode(&tune("AB")).unwrap();
    // 1.0 as binary32 is 3F800000; offset 0.
    assert_eq!(
        encoded.payload,
        [11, b'A', b'B', 0, 0, 0, 0, 0, 0, 0x3F, 0x80, 0, 0, 0, 0]
    );
    // A value that fills the buffer has no terminator; an empty one is all
    // terminator.
    let full = sets.encode(&tune("ABCDEFGH")).unwrap();
    assert_eq!(&full.payload[1..9], b"ABCDEFGH");
    let empty = sets.encode(&tune("")).unwrap();
    assert_eq!(&empty.payload[1..9], [0; 8]);
    assert_eq!(code(sets.encode(&tune("ABCDEFGHI"))), "bad_length");
    assert_eq!(code(sets.encode(&tune("A\u{0}B"))), "contains_terminator");
    // Bytes pad with theirs, and what follows the buffer stays in place.
    let blob = CommandRequest::new("lab_v11", "lab.blob").with_argument("data", vec![1_u8, 2]);
    let encoded = sets.encode(&blob).unwrap();
    assert_eq!(encoded.payload, [12, 1, 2, 255, 255, 255, 255, 7]);
    // Decoding reads up to the terminator, whatever the padding holds.
    let decoded = sets
        .decode_command("lab_v11", &binary(&[12, 9, 255, 0xAB, 0xCD, 0xEF, 0x01, 7]))
        .unwrap();
    assert_eq!(
        arguments(&decoded),
        vec![("data".to_string(), ArgumentValue::Bytes(vec![9]))]
    );
}

/// A buffer whose value follows a size tag, and buffers whose length a
/// field holds, the value ending at a terminator or following a tag.
fn tagged_lab() -> Json {
    json!({
        "mdl_version": "2.5",
        "catalog": { "commands": {
            "lab.label": { "arguments": [{ "name": "text", "type": "str" }] },
            "lab.big": { "arguments": [{ "name": "text", "type": "str" }] },
            "lab.note": { "arguments": [
                { "name": "text", "type": "str" },
                { "name": "data", "type": "bytes" }
            ] }
        } },
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "A1" } }],
        "sets": [{ "name": "lab_v1", "family": "lab", "commands": [
            { "name": "LABEL", "canonical": "lab.label", "entries": [
                { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 1 },
                { "kind": "field", "name": "text", "type": "string", "text": "ascii",
                  "byte_order": "little",
                  "length": { "kind": "fixed", "bytes": 6, "leading_size_bits": 16 },
                  "argument": "text" },
                { "kind": "field", "name": "tail", "type": "uint", "size_bits": 8, "value": 9 }
            ] },
            { "name": "BIG", "canonical": "lab.big", "entries": [
                { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 3 },
                { "kind": "field", "name": "text", "type": "string", "text": "ascii",
                  "length": { "kind": "fixed", "bytes": 300, "leading_size_bits": 8 },
                  "argument": "text" }
            ] },
            { "name": "NOTE", "canonical": "lab.note", "entries": [
                { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 2 },
                { "kind": "field", "name": "n", "type": "uint", "size_bits": 8 },
                { "kind": "field", "name": "m", "type": "uint", "size_bits": 8 },
                { "kind": "field", "name": "text", "type": "string", "text": "ascii",
                  "length": { "kind": "field", "field": "n", "terminator": 0 },
                  "argument": "text" },
                { "kind": "field", "name": "data", "type": "bytes",
                  "length": { "kind": "field", "field": "m", "leading_size_bits": 8 },
                  "argument": "data" }
            ] }
        ] }]
    })
}

#[test]
fn a_size_tag_or_a_terminator_goes_inside_its_buffer() {
    let sets = sets_of(&tagged_lab(), "lab");
    let label = |text: &str| CommandRequest::new("lab_v1", "lab.label").with_argument("text", text);
    // A little-endian 2-byte size, the value, zeros to the end of the
    // 6-byte buffer.
    let encoded = sets.encode(&label("AB")).unwrap();
    assert_eq!(encoded.payload, [1, 2, 0, b'A', b'B', 0, 0, 9]);
    let full = sets.encode(&label("ABCD")).unwrap();
    assert_eq!(full.payload, [1, 4, 0, b'A', b'B', b'C', b'D', 9]);
    let err = sets.encode(&label("ABCDE")).unwrap_err();
    assert_eq!(err.code(), "bad_length");
    assert!(
        err.to_string()
            .contains("the field's 6 bytes hold at most 4 after its 2-byte size tag"),
        "{err}"
    );
    // A 1-byte tag holds 255, though its 300-byte buffer holds 299 after it.
    let big = |n: usize| {
        CommandRequest::new("lab_v1", "lab.big").with_argument("text", "a".repeat(n).as_str())
    };
    let encoded = sets.encode(&big(255)).unwrap();
    assert_eq!(encoded.payload[..2], [3, 255]);
    let err = sets.encode(&big(256)).unwrap_err();
    assert_eq!(err.code(), "bad_length");
    assert!(
        err.to_string()
            .contains("its 8-bit size tag holds at most 255"),
        "{err}"
    );
    // Decoding reads the tag, whatever the padding holds.
    let decoded = sets
        .decode_command("lab_v1", &binary(&[1, 3, 0, b'x', b'y', b'z', 0xEE, 9]))
        .unwrap();
    assert_eq!(
        arguments(&decoded),
        vec![("text".to_string(), ArgumentValue::Text("xyz".to_string()))]
    );

    // n holds the text and one terminator, m a 1-byte size and the data.
    let note = |text: &str, data: Vec<u8>| {
        CommandRequest::new("lab_v1", "lab.note")
            .with_argument("text", text)
            .with_argument("data", data)
    };
    let encoded = sets.encode(&note("hi", vec![7, 8, 9])).unwrap();
    assert_eq!(encoded.payload, [2, 3, 4, b'h', b'i', 0, 3, 7, 8, 9]);
    assert_eq!(encoded.record.get("n"), Some(&Value::Uint(3)));
    assert_eq!(encoded.record.get("m"), Some(&Value::Uint(4)));
    let empty = sets.encode(&note("", Vec::new())).unwrap();
    assert_eq!(empty.payload, [2, 1, 1, 0, 0]);
    assert_eq!(
        code(sets.encode(&note("h\u{0}i", Vec::new()))),
        "contains_terminator"
    );
    // m holds at most 255: the tag and 254 bytes.
    assert!(sets.encode(&note("", vec![1; 254])).is_ok());
    let err = sets.encode(&note("", vec![1; 255])).unwrap_err();
    assert_eq!(err.code(), "bad_length");
    // Decoding reads the terminator inside n's buffer, or the whole buffer.
    let decoded = sets
        .decode_command("lab_v1", &binary(&[2, 4, 2, b'o', b'k', 0, 0xFF, 1, 5]))
        .unwrap();
    assert_eq!(
        arguments(&decoded),
        vec![
            ("text".to_string(), ArgumentValue::Text("ok".to_string())),
            ("data".to_string(), ArgumentValue::Bytes(vec![5])),
        ]
    );
    let decoded = sets
        .decode_command("lab_v1", &binary(&[2, 2, 1, b'o', b'k', 0]))
        .unwrap();
    assert_eq!(
        arguments(&decoded),
        vec![
            ("text".to_string(), ArgumentValue::Text("ok".to_string())),
            ("data".to_string(), ArgumentValue::Bytes(Vec::new())),
        ]
    );
}

#[test]
fn commands_are_told_apart_by_terminated_tags() {
    let sets = sets_of(&lab(), "lab");
    let pong = sets
        .encode(&CommandRequest::new("lab_v12", "lab.pong"))
        .unwrap();
    assert_eq!(pong.payload, *b"PONG\0\0\0\0");
    // The padding after the terminator can be anything.
    let decoded = sets
        .decode_command("lab_v12", &binary(b"PONG\0xyz"))
        .unwrap();
    assert_eq!(decoded.command(), "lab.pong");
    let decoded = sets
        .decode_command("lab_v12", &binary(b"PING\0\0\0\0"))
        .unwrap();
    assert_eq!(decoded.command(), "lab.ping");
    assert_eq!(
        decode_code(sets.decode_command("lab_v12", &binary(b"PANG\0\0\0\0"))),
        "no_packet"
    );
}

/// A constant string after a size tag: the tag and the value are what's
/// certain of it, so commands are told apart by them, whatever the
/// padding holds. (As with terminated buffers, constants of one length
/// make keys that compare.)
#[test]
fn commands_are_told_apart_by_tagged_constants() {
    let tagged = |name: &str, text: &str| {
        json!({ "name": name, "canonical": format!("lab.{}", name.to_lowercase()), "entries": [
            { "kind": "field", "name": "tag", "type": "string", "text": "ascii",
              "length": { "kind": "fixed", "bytes": 6, "leading_size_bits": 8 },
              "value": text }
        ] })
    };
    let bundle = |ping: &str| {
        json!({
            "mdl_version": "2.5",
            "catalog": { "commands": { "lab.ping": {}, "lab.pong": {} } },
            "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                           "alias": { "kind": "fixed", "value": "A1" } }],
            "sets": [{ "name": "lab_v1", "family": "lab",
                       "commands": [tagged("PING", ping), tagged("PONG", "PONG")] }]
        })
    };
    let sets = sets_of(&bundle("PING"), "lab");
    let ping = sets
        .encode(&CommandRequest::new("lab_v1", "lab.ping"))
        .unwrap();
    assert_eq!(ping.payload, [4, b'P', b'I', b'N', b'G', 0]);
    for (payload, command) in [
        (&[4, b'P', b'I', b'N', b'G', 0xFF], "lab.ping"),
        (&[4, b'P', b'O', b'N', b'G', 0x55], "lab.pong"),
    ] {
        let decoded = sets.decode_command("lab_v1", &binary(payload)).unwrap();
        assert_eq!(decoded.command(), command);
    }
    // The same text with another size is neither.
    assert_eq!(
        decode_code(sets.decode_command("lab_v1", &binary(&[3, b'P', b'I', b'N', b'G', 0]))),
        "no_packet"
    );
    // A constant that doesn't fit after the tag is refused, one that would
    // fill the buffer were there no tag among them.
    for (text, bytes) in [("TOOLONG", 7), ("PINGXX", 6)] {
        let value = bundle(text);
        let refused = validate(
            read_bundle(&serde_json::to_vec(&value).unwrap())
                .unwrap()
                .value,
        );
        let messages: Vec<String> = refused
            .unwrap_err()
            .iter()
            .map(|d| d.message.clone())
            .collect();
        assert_eq!(
            messages,
            [format!(
                "{text:?} is {bytes} bytes, and field tag holds at most 5 after its 1-byte size \
                 tag"
            )]
        );
    }
}

#[test]
fn a_command_with_no_payload_encodes_to_nothing() {
    let sets = sets_of(&lab(), "lab");
    let encoded = sets
        .encode(&CommandRequest::new("lab_v2", "lab.ping"))
        .unwrap();
    assert!(encoded.payload.is_empty());
    assert_eq!(encoded.record, Record::default());
}

#[test]
fn inverse_conversions_round_each_operation_as_written() {
    let sets = sets_of(&lab(), "lab");
    let scale = |level: f64, trim: f64| {
        let request = CommandRequest::new("lab_v3", "lab.scale")
            .with_argument("level", level)
            .with_argument("trim", trim)
            .with_target(-5_i64);
        sets.encode(&request).unwrap().payload
    };
    // (0.15 - 0) / 0.1 is 1.4999999999999998, not 1.5 as 0.15 * (1 / 0.1)
    // would give; -0.1 + 10 * 0.36 is 3.4999999999999996, not 3.5 as a
    // fused multiply-add would give. Then the target, -5 as an int16.
    assert_eq!(scale(0.15, 0.36), [1, 3, 0xFF, 0xFB]);
    assert_eq!(scale(0.25, 0.0), [3, 0, 0xFF, 0xFB]);
}

#[test]
fn binary32_fields_round_ties_to_even() {
    let sets = sets_of(&lab(), "lab");
    let gain = |gain: f64| {
        sets.encode(&tune("PING").with_argument("gain", gain))
            .map(|encoded| encoded.payload[4..8].to_vec())
    };
    // 1 + 2^-24 is halfway between 1 and the next binary32: the even one.
    assert_eq!(
        gain(1.0 + 2_f64.powi(-24)).unwrap(),
        [0x3F, 0x80, 0x00, 0x00]
    );
    assert_eq!(
        gain(1.0 + 3.0 * 2_f64.powi(-24)).unwrap(),
        [0x3F, 0x80, 0x00, 0x02]
    );
    // Halfway between f32::MAX and 2^128 rounds to infinity; just below, it
    // doesn't.
    let midpoint: f64 = 3.402_823_567_797_336_6e38;
    assert_eq!(
        gain(midpoint.next_down()).unwrap(),
        [0x7F, 0x7F, 0xFF, 0xFF]
    );
    let error = gain(midpoint).unwrap_err();
    assert_eq!(error.code(), "raw_range");
    assert_eq!(
        error.to_string(),
        "command packet TUNE, gain: raw value 3.4028235677973366e+38 doesn't fit; the field \
         holds finite binary32 numbers, up to 3.4028234663852886e+38 (this one rounds to \
         infinity)"
    );
}

#[test]
fn the_payload_reaches_the_start_of_an_empty_value_after_a_gap() {
    let sets = sets_of(&lab(), "lab");
    let blob = |data: Vec<u8>| {
        let request = CommandRequest::new("lab_v4", "lab.blob").with_argument("data", data);
        sets.encode(&request).unwrap().payload
    };
    assert_eq!(blob(Vec::new()), [44, 0, 0, 0]);
    assert_eq!(blob(vec![9]), [44, 0, 0, 0, 9]);
}

#[test]
fn a_length_is_stored_as_its_field_says_or_refused() {
    let sets = sets_of(&lab(), "lab");
    let load = |data: Vec<u8>| {
        sets.encode(&CommandRequest::new("lab_v5", "lab.load").with_argument("data", data))
    };
    // (4 + 2) / 2 is 3; a decoder reads 3 * 2 - 2.
    assert_eq!(load(vec![1, 2, 3, 4]).unwrap().payload, [3, 1, 2, 3, 4]);
    assert_eq!(load(Vec::new()).unwrap().payload, [1]);
    let error = load(vec![1, 2, 3]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "command packet LOAD, data: a value of 3 bytes doesn't fit: len holds (length + 2) / 2, \
         which must be a whole number of at least 0"
    );
    assert_eq!(code(load(vec![0; 510])), "bad_length");
}

#[test]
fn a_json_command_with_no_fields_is_an_empty_object() {
    let sets = sets_of(&lab(), "web");
    let encoded = sets
        .encode(&CommandRequest::new("web_v1", "lab.ping"))
        .unwrap();
    assert_eq!(encoded.payload, b"{}");
}

#[test]
fn a_json_command_payload_is_an_object() {
    // decoding.md §5.3, through encoding.md §7.3: web_v1's one command
    // packet has no keys, so it's chosen without reading the payload.
    use crate::decode::{DecodeError, JsonType, Problem};
    let sets = sets_of(&lab(), "web");
    let decode = |text: &'static [u8]| {
        let message = Message::new(Payload::Json(text), Timestamp::UNIX_EPOCH);
        sets.decode_command("web_v1", &message)
    };
    assert_eq!(decode(b"{}").unwrap().command(), "lab.ping");
    let refused: [(&'static [u8], JsonType); 3] = [
        (b"[5]", JsonType::Array),
        (b"5", JsonType::Number),
        (b"null", JsonType::Null),
    ];
    for (text, found) in refused {
        let expected = CommandDecodeError::Decode(DecodeError::Entry {
            packet: "PING".into(),
            path: String::new(),
            problem: Problem::WrongType {
                expected: JsonType::Object,
                found,
            },
        });
        assert_eq!(decode(text).unwrap_err(), expected);
    }
}

#[test]
fn a_json_record_holds_what_decoding_the_text_gives() {
    let sets = sets_of(&fixture(), "vendor_j");
    let request = set_mode("vendor_j_v1")
        .with_argument("mode", "SAFE")
        .with_argument("delay_s", -0.0);
    let encoded = sets.encode(&request).unwrap();
    assert!(
        String::from_utf8(encoded.payload)
            .unwrap()
            .contains(r#""delay":0"#)
    );
    // -0.0 is written 0, which reads back as +0.0.
    let Some(Value::Float(delay)) = encoded.record.get("delay") else {
        panic!("a float delay");
    };
    assert!(delay.is_sign_positive());
}

#[test]
fn bindings_are_checked_against_target_fields() {
    use crate::bindings::{Binding, Bindings, Row};
    use crate::diagnostics::Code;
    let t = "2026-01-01T00:00:00Z".parse().unwrap();
    let bindings = Bindings::new(vec![Row::bound(
        "legacy",
        NativeId::from_text("box-1"),
        t,
        Binding::new("BOX").with_set("legacy_v1"),
    )])
    .unwrap();
    let validated = |bundle: &Json| {
        let bytes = serde_json::to_vec(bundle).unwrap();
        validate(read_bundle(&bytes).unwrap().value).unwrap()
    };
    // The fixture's target field is zero-terminated ASCII: box-1 fits.
    assert_eq!(bindings.check(&validated(&fixture())), Ok(()));
    // A uint8 target can't hold it.
    let mut bundle = fixture();
    bundle["sets"][2]["commands"][0]["entries"][1] = json!(
        { "kind": "field", "name": "unit", "type": "uint", "size_bits": 8, "target": true });
    let diagnostics = bindings.check(&validated(&bundle)).unwrap_err();
    let mut found: Vec<_> = diagnostics
        .iter()
        .map(|d| (d.code, d.path.clone(), d.message.clone()))
        .collect();
    assert_eq!(
        found,
        vec![(
            Code::NativeId,
            "/binding/0/native_id".to_string(),
            "commands can't be sent to box-1: set legacy_v1, command packet SET_MODE, field \
             unit: native id box-1 isn't an integer"
                .to_string()
        )]
    );
    // A text target whose length another field holds: 5 bytes can't be
    // stored as length / 2.
    let mut bundle = fixture();
    let entries = bundle["sets"][2]["commands"][0]["entries"]
        .as_array_mut()
        .unwrap();
    entries[1] = json!({ "kind": "field", "name": "unit", "type": "string", "text": "ascii",
                         "length": { "kind": "field", "field": "unit_len", "multiply": 2 },
                         "target": true });
    entries.insert(
        1,
        json!({ "kind": "field", "name": "unit_len", "type": "uint", "size_bits": 8 }),
    );
    found = bindings
        .check(&validated(&bundle))
        .unwrap_err()
        .iter()
        .map(|d| (d.code, d.path.clone(), d.message.clone()))
        .collect();
    assert_eq!(found.len(), 1);
    assert!(
        found[0]
            .2
            .ends_with("unit_len holds length / 2, which must be a whole number of at least 0"),
        "{}",
        found[0].2
    );
}

fn argument_value() -> impl Strategy<Value = ArgumentValue> {
    prop_oneof![
        any::<bool>().prop_map(ArgumentValue::Bool),
        any::<i64>().prop_map(ArgumentValue::Int),
        any::<u64>().prop_map(ArgumentValue::Uint),
        any::<f64>().prop_map(ArgumentValue::Float),
        prop_oneof![Just("SAFE"), Just("NOMINAL"), Just("PING"), Just("x\0")]
            .prop_map(|text| ArgumentValue::Text(text.to_string())),
        ".{0,6}".prop_map(ArgumentValue::Text),
        proptest::collection::vec(any::<u8>(), 0..300).prop_map(ArgumentValue::Bytes),
    ]
}

proptest! {
    #[test]
    fn any_request_is_encoded_or_refused_without_panicking(
        lab_family in any::<bool>(),
        set_index in 0_usize..3,
        command in prop_oneof![
            Just("eps.set_mode"), Just("eps.load_table"), Just("lab.tune"), Just("lab.ping")
        ],
        arguments in proptest::collection::vec(
            (prop_oneof![
                Just("mode"), Just("delay_s"), Just("slot"), Just("table"),
                Just("name"), Just("gain"), Just("offset")
            ], argument_value()),
            0..5,
        ),
        target in proptest::option::of(prop_oneof![
            any::<u64>().prop_map(NativeId::from),
            ".{0,4}".prop_map(NativeId::from_text),
        ]),
    ) {
        let (bundle, family, set) = if lab_family {
            (lab(), "lab", ["lab_v1", "lab_v2", "lab_v1"][set_index])
        } else {
            let families = [("vendor_x", "vendor_x_v2"), ("vendor_j", "vendor_j_v1"), ("legacy", "legacy_v1")];
            let (family, set) = families[set_index];
            (fixture(), family, set)
        };
        let sets = sets_of(&bundle, family);
        let mut request = CommandRequest::new(set, command);
        for (name, value) in arguments {
            request = request.with_argument(name, value);
        }
        request.target = target;
        if let Err(error) = sets.encode(&request) {
            // Every refusal is about the request, never the definition.
            prop_assert_ne!(error.code(), "invalid_layout", "{}", error);
        }
    }
}

#[test]
fn json_values_are_written_as_rfc_8785_writes_them_with_exact_integers() {
    use super::write::json_text;
    let text = |value: Value<'static>| json_text(&value).unwrap();
    assert_eq!(text(Value::Float(1.5)), "1.5");
    assert_eq!(text(Value::Float(0.0)), "0");
    assert_eq!(text(Value::Float(-0.0)), "0");
    assert_eq!(text(Value::Float(2.0)), "2");
    assert_eq!(text(Value::Float(1e21)), "1e+21");
    assert_eq!(text(Value::Float(1e-7)), "1e-7");
    assert_eq!(text(Value::Float(0.1)), "0.1");
    // Past 2^53, where RFC 8785 would write the nearest double.
    assert_eq!(text(Value::Uint(u64::MAX)), "18446744073709551615");
    assert_eq!(text(Value::Int(i64::MIN)), "-9223372036854775808");
    assert_eq!(text(Value::Bool(true)), "true");
    let escaped = text(Value::Str(format!("a{}b{}é", '"', '\u{1}')));
    assert_eq!(escaped, format!("{0}a{1}{0}b{1}u0001é{0}", '"', '\\'));
    assert!(json_text(&Value::Float(f64::NAN)).is_err());
}

// ---- Decoding commands ----

use crate::decode::{CommandDecodeError, DecodedCommand};
use crate::ir::{
    Argument, Bundle, ByteLength, CommandPacket, Count, Element, Field, ParamType, ScalarType,
    StructType, TextEncoding,
};
use crate::message::{Message, MetaValue, Payload};
use crate::time::Timestamp;

fn binary(payload: &[u8]) -> Message<'_> {
    Message::new(Payload::Binary(payload), Timestamp::UNIX_EPOCH)
}

/// vendor_x frames its commands with apid 300, which identifies them along
/// with their opcodes.
const APID: &[(&str, MetaValue<'_>)] = &[("apid", MetaValue::Uint(300))];

fn framed(payload: &[u8]) -> Message<'_> {
    binary(payload).with_metadata(APID)
}

fn arguments(decoded: &DecodedCommand<'_>) -> Vec<(String, ArgumentValue)> {
    decoded
        .arguments
        .iter()
        .map(|(name, value)| (name.to_string(), value.clone()))
        .collect()
}

fn decode_code<T: fmt::Debug>(result: Result<T, CommandDecodeError>) -> &'static str {
    match result {
        Ok(decoded) => panic!("expected an error, decoded {decoded:?}"),
        Err(err) => err.code(),
    }
}

#[test]
fn a_field_is_written_and_read_in_its_own_byte_order() {
    // lab is big-endian; PUMP's opcode is too, but its rate isn't.
    let mut bundle = lab();
    bundle["sets"].as_array_mut().unwrap().push(json!({
        "name": "lab_le", "family": "lab", "commands": [{
            "name": "PUMP", "canonical": "lab.pump", "entries": [
                { "kind": "field", "name": "op", "type": "uint", "size_bits": 16,
                  "value": 0x0A0B },
                { "kind": "field", "name": "rate", "type": "uint", "size_bits": 16,
                  "byte_order": "little",
                  "conversion": { "kind": "linear", "scale": 0.01, "offset": 0.0 },
                  "argument": "rate" }
            ]
        }]
    }));
    let sets = sets_of(&bundle, "lab");
    let request = CommandRequest::new("lab_le", "lab.pump").with_argument("rate", 2.58);
    let encoded = sets.encode(&request).unwrap();
    assert_eq!(encoded.payload, [0x0A, 0x0B, 0x02, 0x01]);
    let decoded = sets
        .decode_command("lab_le", &binary(&encoded.payload))
        .unwrap();
    assert_eq!(
        arguments(&decoded),
        vec![("rate".to_string(), ArgumentValue::Float(2.58))]
    );
    // The opcode is a big-endian key: swapped, it's no command of the set.
    assert_eq!(
        decode_code(sets.decode_command("lab_le", &binary(&[0x0B, 0x0A, 0x02, 0x01]))),
        "no_packet"
    );
}

#[test]
fn a_command_payload_decodes_to_its_command_and_arguments() {
    let sets = sets_of(&fixture(), "vendor_x");
    let decoded = sets
        .decode_command("vendor_x_v2", &framed(&[26, 1, 0x00, 0x0F, 0x5B, 0x7A]))
        .unwrap();
    assert_eq!(decoded.command(), "eps.set_mode");
    assert_eq!(decoded.packet.name, "SET_MODE");
    assert_eq!(
        arguments(&decoded),
        vec![
            ("mode".to_string(), ArgumentValue::from("NOMINAL")),
            ("delay_s".to_string(), ArgumentValue::Float(1.5)),
        ]
    );
    assert!(decoded.defaulted.is_empty());
    assert_eq!(decoded.target, None);
    assert_eq!(decoded.record.get("check"), Some(&Value::Uint(0x5B7A)));

    let decoded = sets
        .decode_command(
            "vendor_x_v2",
            &framed(&[3, 2, 0x00, 0x03, 0xAA, 0xBB, 0xCC, 0x99, 0xBA]),
        )
        .unwrap();
    assert_eq!(decoded.command(), "eps.load_table");
    assert_eq!(
        arguments(&decoded),
        vec![
            (
                "table".to_string(),
                ArgumentValue::Bytes(vec![0xAA, 0xBB, 0xCC])
            ),
            ("slot".to_string(), ArgumentValue::Uint(2)),
        ]
    );
}

#[test]
fn a_decoded_command_names_its_target_and_its_defaulted_arguments() {
    let sets = sets_of(&fixture(), "legacy");
    let mut payload = vec![1];
    payload.extend_from_slice(b"box-1\0");
    payload.extend_from_slice(&[0x68, 0x10, 0x02]);
    let decoded = sets.decode_command("legacy_v1", &binary(&payload)).unwrap();
    assert_eq!(decoded.target, Some(NativeId::from_text("box-1")));
    assert_eq!(decoded.defaulted, ["delay_s"]);
    assert_eq!(
        arguments(&decoded),
        vec![
            ("mode".to_string(), ArgumentValue::from("NOMINAL")),
            // An f64 default is a number, however the catalog spells it.
            ("delay_s".to_string(), ArgumentValue::Float(0.0)),
        ]
    );
    // The decoded request encodes to the same payload. It gives the
    // argument the set doesn't encode, as the default it has: only one a
    // missing optional member defaulted is left out of it.
    let request = decoded.request();
    assert_eq!(request.arguments.len(), 2);
    assert_eq!(sets.encode(&request).unwrap().payload, payload);
}

/// A decoded argument has its catalog type, whatever its field's
/// signedness or its default's spelling: an i64 argument read from a uint
/// field is an `Int`, a u64 default written `0` a `Uint`.
#[test]
fn a_decoded_argument_has_its_catalog_type() {
    let bundle = json!({
        "mdl_version": "2.0",
        "catalog": { "commands": { "lab.set": { "arguments": [
            { "name": "level", "type": "i64", "range": { "min": 0, "max": 200 } },
            { "name": "slot", "type": "u64", "default": 0 }
        ] } } },
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "A1" } }],
        "sets": [{ "name": "lab_v1", "family": "lab", "commands": [{
            "name": "SET", "canonical": "lab.set",
            "entries": [
                { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 7 },
                { "kind": "field", "name": "level", "type": "uint", "size_bits": 8,
                  "argument": "level" }
            ]
        }] }]
    });
    let sets = sets_of(&bundle, "lab");
    let decoded = sets.decode_command("lab_v1", &binary(&[7, 200])).unwrap();
    assert_eq!(
        arguments(&decoded),
        vec![
            ("level".to_string(), ArgumentValue::Int(200)),
            ("slot".to_string(), ArgumentValue::Uint(0)),
        ]
    );
    assert_eq!(decoded.defaulted, ["slot"]);
}

/// Held to its range, a value strictly past an end is that end, and -0.0
/// at an end of 0 isn't past it: it decodes as -0.0 and encodes to the
/// same payload.
#[test]
fn negative_zero_at_an_end_of_zero_is_kept() {
    for range in [
        json!({ "min": 0, "max": 10 }),
        json!({ "min": -10, "max": 0 }),
    ] {
        let bundle = json!({
            "mdl_version": "2.0",
            "catalog": { "commands": { "lab.set": { "arguments": [
                { "name": "x", "type": "f64", "range": range }
            ] } } },
            "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                           "alias": { "kind": "fixed", "value": "A1" } }],
            "sets": [{ "name": "lab_v1", "family": "lab", "commands": [{
                "name": "SET", "canonical": "lab.set",
                "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 7 },
                    { "kind": "field", "name": "x", "type": "float", "size_bits": 64,
                      "argument": "x" }
                ]
            }] }]
        });
        let sets = sets_of(&bundle, "lab");
        let mut payload = vec![7];
        payload.extend_from_slice(&(-0.0_f64).to_be_bytes());
        let decoded = sets.decode_command("lab_v1", &binary(&payload)).unwrap();
        match arguments(&decoded).as_slice() {
            [(_, ArgumentValue::Float(x))] => {
                assert!(*x == 0.0 && x.is_sign_negative(), "{range}: {x}");
            }
            other => panic!("{range}: {other:?}"),
        }
        assert_eq!(sets.encode(&decoded.request()).unwrap().payload, payload);
    }
}

/// sink.mark's stamp is a u64 from 1 to 2^60 - 1, its top end a decimal
/// string. The top value encodes into the 60-bit field and decodes back;
/// the next one up, the same double, is refused, the range named exactly.
#[test]
fn an_integer_argument_reaches_the_top_of_a_field_wider_than_53_bits() {
    let sets = sets_of(&fixture(), "sink");
    let mark =
        |stamp: u64| CommandRequest::new("sink_v1", "sink.mark").with_argument("stamp", stamp);
    let top = (1_u64 << 60) - 1;
    let encoded = sets.encode(&mark(top)).unwrap();
    let mut payload = vec![0x08];
    payload.extend([0xFF; 7]);
    payload.push(0xF0);
    assert_eq!(encoded.payload, payload);
    let metadata = encoded.metadata();
    let message = Message::new(Payload::Binary(&encoded.payload), Timestamp::UNIX_EPOCH)
        .with_metadata(&metadata);
    let decoded = sets.decode_command("sink_v1", &message).unwrap();
    assert_eq!(
        arguments(&decoded),
        vec![("stamp".to_string(), ArgumentValue::Uint(top))]
    );
    let refused = sets.encode(&mark(top + 1)).unwrap_err();
    assert_eq!(refused.code(), "out_of_range");
    assert!(
        refused.to_string().contains("1 to 1152921504606846975"),
        "{refused}"
    );
    assert_eq!(code(sets.encode(&mark(0))), "out_of_range");
}

/// A float raw value that isn't finite is non_finite before its
/// conversion, through a table that doesn't extrapolate too, where
/// infinity lies outside the points (`spec/encoding.md` §7.4).
#[test]
fn an_infinite_raw_value_is_non_finite_before_its_conversion() {
    let bundle = json!({
        "mdl_version": "2.0",
        "catalog": { "commands": { "lab.set": { "arguments": [
            { "name": "x", "type": "f64", "range": { "min": 0, "max": 10 } }
        ] } } },
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "A1" } }],
        "sets": [{ "name": "lab_v1", "family": "lab", "commands": [{
            "name": "SET", "canonical": "lab.set",
            "entries": [
                { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 7 },
                { "kind": "field", "name": "x", "type": "float", "size_bits": 64,
                  "conversion": { "kind": "table", "points": [
                      { "raw": 0, "value": 0 }, { "raw": 100, "value": 10 } ] },
                  "argument": "x" }
            ]
        }] }]
    });
    let sets = sets_of(&bundle, "lab");
    for raw in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        let mut payload = vec![7];
        payload.extend_from_slice(&raw.to_be_bytes());
        let refused = sets.decode_command("lab_v1", &binary(&payload));
        assert_eq!(decode_code(refused), "non_finite", "{raw}");
    }
}

#[test]
fn a_json_command_ignores_keys_its_packet_doesnt_define() {
    let sets = sets_of(&fixture(), "vendor_j");
    let text = br#"{"op":"set_mode","args":{"mode":"SAFE","delay":0.5,"speed":9},"extra":true}"#;
    let message = Message::new(Payload::Json(text), Timestamp::UNIX_EPOCH);
    let decoded = sets.decode_command("vendor_j_v1", &message).unwrap();
    assert_eq!(
        arguments(&decoded),
        vec![
            ("mode".to_string(), ArgumentValue::from("SAFE")),
            ("delay_s".to_string(), ArgumentValue::Float(0.5)),
        ]
    );
    let missing = Message::new(
        Payload::Json(br#"{"op":"set_mode","args":{}}"#),
        Timestamp::UNIX_EPOCH,
    );
    assert_eq!(
        decode_code(sets.decode_command("vendor_j_v1", &missing)),
        "missing_value"
    );
}

#[test]
fn commands_are_told_apart_by_text_tags() {
    let sets = sets_of(&lab(), "lab");
    let decoded = sets.decode_command("lab_v6", &binary(b"PONG")).unwrap();
    assert_eq!(decoded.command(), "lab.pong");
    let decoded = sets.decode_command("lab_v6", &binary(b"PING")).unwrap();
    assert_eq!(decoded.command(), "lab.ping");
    assert_eq!(
        decode_code(sets.decode_command("lab_v6", &binary(b"PANG"))),
        "no_packet"
    );
    assert_eq!(
        sets.encode(&CommandRequest::new("lab_v6", "lab.pong"))
            .unwrap()
            .payload,
        b"PONG"
    );
}

#[test]
fn a_payload_the_encoder_wouldnt_write_is_refused() {
    let sets = sets_of(&fixture(), "vendor_x");
    // The ISO checksum of the first four bytes, so only the named fault is
    // wrong.
    let with_check = |body: [u8; 4]| {
        let algorithm =
            crate::checksum::Algorithm::resolve(&crate::ir::Checksum::iso8473()).unwrap();
        let mut payload = body.to_vec();
        payload.extend_from_slice(&(algorithm.compute(&body) as u16).to_be_bytes());
        payload
    };
    let decode = |payload: &[u8]| sets.decode_command("vendor_x_v2", &framed(payload));
    assert_eq!(
        decode_code(sets.decode_command("vendor_x_v9", &binary(&[26]))),
        "unknown_set"
    );
    assert_eq!(decode_code(decode(&with_check([99, 1, 0, 0]))), "no_packet");
    // The packet's metadata identifies it too, so without the link's apid
    // nothing matches.
    assert_eq!(
        decode_code(sets.decode_command("vendor_x_v2", &binary(&with_check([26, 1, 0, 15])))),
        "no_packet"
    );
    // Mode 7 has no state; 40000 counts is 4000 s, past the range.
    assert_eq!(
        decode_code(decode(&with_check([26, 7, 0, 0]))),
        "unknown_state"
    );
    assert_eq!(
        decode_code(decode(&with_check([26, 0, 0x9C, 0x40]))),
        "out_of_range"
    );
    let mut damaged = with_check([26, 1, 0, 15]);
    damaged[3] = 16;
    assert_eq!(decode_code(decode(&damaged)), "bad_checksum");
    assert_eq!(decode_code(decode(&[26, 1])), "past_end");
    let error = decode(&with_check([26, 7, 0, 0])).unwrap_err();
    assert_eq!(
        error.to_string(),
        "command eps.set_mode, argument mode: raw value 7 names none of its states"
    );
}

#[test]
fn a_payload_that_ends_inside_padding_says_so() {
    // Padding has no path: the error names its container, here the
    // packet, and says it's padding (decoding.md §5.2).
    let mut bundle = lab();
    bundle["sets"][4]["commands"][0]["entries"]
        .as_array_mut()
        .unwrap()
        .insert(1, json!({ "kind": "padding", "size_bits": 16 }));
    let sets = sets_of(&bundle, "lab");
    let error = sets.decode_command("lab_v5", &binary(&[1])).unwrap_err();
    assert_eq!(error.code(), "past_end");
    assert_eq!(
        error.to_string(),
        "packet LOAD: padding needs the packet's bits up to 24, but the packet has 8"
    );
}

#[test]
fn every_constant_is_checked_not_only_those_that_identify_the_packet() {
    // A constant after a value of varying length can't identify the
    // packet, but it must still hold its value.
    let mut bundle = lab();
    bundle["sets"][4]["commands"][0]["entries"]
        .as_array_mut()
        .unwrap()
        .push(
            json!({ "kind": "field", "name": "end", "type": "uint", "size_bits": 8,
                      "value": 85 }),
        );
    let sets = sets_of(&bundle, "lab");
    assert!(
        sets.decode_command("lab_v5", &binary(&[2, 7, 7, 85]))
            .is_ok()
    );
    let error = sets
        .decode_command("lab_v5", &binary(&[2, 7, 7, 0]))
        .unwrap_err();
    assert_eq!(error.code(), "wrong_constant");
    assert_eq!(
        error.to_string(),
        "command packet LOAD, end: it holds 0, not its constant 85"
    );
}

#[test]
fn a_value_past_its_range_only_by_rounding_decodes_to_the_ranges_end() {
    // 3600.06 s is 36000.6 counts, written 36001, which reads back as
    // 3600.1 s: past the range, but only because encoding rounded.
    let mut bundle = fixture();
    bundle["catalog"]["commands"]["eps.set_mode"]["arguments"][1]["range"]["max"] = json!(3600.06);
    let sets = sets_of(&bundle, "vendor_x");
    let request = set_mode("vendor_x_v2")
        .with_argument("mode", "SAFE")
        .with_argument("delay_s", 3600.06);
    let encoded = sets.encode(&request).unwrap();
    assert_eq!(encoded.record.get("delay"), Some(&Value::Uint(36001)));
    let decoded = sets
        .decode_command("vendor_x_v2", &framed(&encoded.payload))
        .unwrap();
    assert_eq!(decoded.arguments[1].1, ArgumentValue::Float(3600.06));
    assert_eq!(
        sets.encode(&decoded.request()).unwrap().payload,
        encoded.payload
    );
}

#[test]
fn what_the_encoder_writes_decodes_even_when_the_inverse_isnt_exact() {
    let sets = sets_of(&lab(), "lab");
    let drift = |temp: f64, delay: f64, count: f64, gain: f64| {
        CommandRequest::new("lab_v7", "lab.drift")
            .with_argument("temp", temp)
            .with_argument("delay", delay)
            .with_argument("count", count)
            .with_argument("gain", gain)
    };
    let decoded_arguments = |request: &CommandRequest| {
        let encoded = sets.encode(request).unwrap();
        let decoded = sets
            .decode_command("lab_v7", &binary(&encoded.payload))
            .unwrap();
        assert_eq!(decoded.record, encoded.record);
        decoded
            .arguments
            .iter()
            .map(|(_, value)| match value {
                ArgumentValue::Float(x) => *x,
                other => panic!("a number, not {other:?}"),
            })
            .collect::<Vec<f64>>()
    };
    // 100.03 counts is raw 0.7 + 1000.3, written 1001, which the forward
    // conversion reads as 100.1: past 100.09, but the encoder wrote it for
    // an in-range value, so it decodes, held to the range. Likewise gain
    // 9.999 is raw 5.0005, which reads as 10.001.
    let values = decoded_arguments(&drift(0.0, 0.0, 100.03, 9.999));
    assert_eq!(values[2], 100.09);
    assert_eq!(values[3], 10.0);
    // A negative scale reverses the raw order; 3600.06 s is raw -36001,
    // which reads as 3600.1 s and is held to 3600.06.
    let values = decoded_arguments(&drift(0.0, 3600.06, 0.0, 0.0));
    assert_eq!(values[1], 3600.06);
    // Mid-range, an approximate inverse decodes to what the raw value
    // means: 50 counts is raw 501, which reads as 50.1.
    let values = decoded_arguments(&drift(0.0, 0.0, 50.0, 0.0));
    assert!((values[2] - 50.1).abs() < 1e-9, "{}", values[2]);
    // A raw value no in-range value encodes to is refused: count raw 1003
    // is past what 100.09 encodes to (1002).
    let mut payload = sets.encode(&drift(0.0, 0.0, 0.0, 0.0)).unwrap().payload;
    payload[12..14].copy_from_slice(&1003_u16.to_be_bytes());
    let error = sets
        .decode_command("lab_v7", &binary(&payload))
        .unwrap_err();
    assert_eq!(error.code(), "out_of_range");
    assert_eq!(
        error.to_string(),
        "command lab.drift, argument count: raw value 1003 is outside 1 to 1002, the raw values \
         its range encodes to"
    );
}

#[test]
fn an_argument_goes_through_a_table_and_comes_back() {
    let sets = sets_of(&lab(), "lab");
    let heat = |temp: f64| {
        sets.encode(&CommandRequest::new("lab_v8", "lab.heat").with_argument("temp", temp))
            .unwrap()
    };
    // -20 is halfway from raw 0 (-40) to raw 1000 (0): raw 500.
    let encoded = heat(-20.0);
    assert_eq!(encoded.payload, 500_u16.to_be_bytes());
    let decoded = sets
        .decode_command("lab_v8", &binary(&encoded.payload))
        .unwrap();
    assert_eq!(decoded.arguments[0].1, ArgumentValue::Float(-20.0));
    assert_eq!(heat(60.0).payload, 3000_u16.to_be_bytes());
    // Raw 3001 is past the table, which doesn't extrapolate.
    assert_eq!(
        decode_code(sets.decode_command("lab_v8", &binary(&3001_u16.to_be_bytes()))),
        "out_of_range"
    );
    // A spline goes back through its inverse table: 7 is raw 150.
    let encoded = sets
        .encode(&CommandRequest::new("lab_v9", "lab.pump").with_argument("rate", 7.0))
        .unwrap();
    assert_eq!(encoded.payload, [150]);
}

#[test]
fn an_argument_goes_through_a_piecewise_conversion_and_comes_back() {
    let mut lab = lab();
    // Raw 0 to 1000 is -40 to 0, raw 1000 to 3000 is 0 to 60.
    lab["sets"].as_array_mut().unwrap().push(json!({
        "name": "lab_pieces", "family": "lab", "commands": [{
            "name": "HEAT", "canonical": "lab.heat", "entries": [
                { "kind": "field", "name": "temp", "type": "uint", "size_bits": 16,
                  "conversion": { "kind": "piecewise", "segments": [
                      { "max": 1000,
                        "conversion": { "kind": "linear", "scale": 0.04, "offset": -40.0 } },
                      { "above": 1000, "max": 3000,
                        "conversion": { "kind": "poly", "coefficients": [-30, 0.03] } }
                  ] },
                  "inverse": { "kind": "piecewise", "segments": [
                      { "below": 0,
                        "conversion": { "kind": "linear", "scale": 25.0, "offset": 1000.0 } },
                      { "min": 0,
                        "conversion": { "kind": "poly",
                                        "coefficients": [1000, 33.333333333333336] } }
                  ] },
                  "argument": "temp" }
            ]
        }]
    }));
    let sets = sets_of(&lab, "lab");
    for (temp, raw) in [
        (-40.0, 0_u16),
        (-20.0, 500),
        (0.0, 1000),
        (30.0, 2000),
        (60.0, 3000),
    ] {
        let encoded = sets
            .encode(&CommandRequest::new("lab_pieces", "lab.heat").with_argument("temp", temp))
            .unwrap();
        assert_eq!(encoded.payload, raw.to_be_bytes(), "{temp}");
        let decoded = sets
            .decode_command("lab_pieces", &binary(&encoded.payload))
            .unwrap();
        assert_eq!(decoded.arguments[0].1, ArgumentValue::Float(temp));
    }
    // Raw 3001 is in no segment.
    assert_eq!(
        decode_code(sets.decode_command("lab_pieces", &binary(&3001_u16.to_be_bytes()))),
        "out_of_range"
    );
}

#[test]
fn a_lists_values_go_through_a_piecewise_inverse_each() {
    let mut lab = lab();
    let sets = lab["sets"].as_array_mut().unwrap();
    let burst = sets
        .iter_mut()
        .find(|set| set["name"] == "lab_v13")
        .unwrap();
    let weights = &mut burst["commands"][0]["entries"][3]["element"];
    assert_eq!(weights["conversion"]["scale"], 0.5);
    // Up to 50 at half a unit a count, then a unit a count.
    weights["conversion"] = json!({ "kind": "piecewise", "segments": [
        { "max": 100, "conversion": { "kind": "linear", "scale": 0.5, "offset": 0.0 } },
        { "above": 100, "conversion": { "kind": "linear", "scale": 1.0, "offset": -50.0 } }
    ] });
    weights["inverse"] = json!({ "kind": "piecewise", "segments": [
        { "max": 50, "conversion": { "kind": "linear", "scale": 2.0, "offset": 0.0 } },
        { "above": 50, "conversion": { "kind": "linear", "scale": 1.0, "offset": 50.0 } }
    ] });
    let sets = sets_of(&lab, "lab");
    let weights =
        || ArgumentValue::List(vec![ArgumentValue::Float(10.0), ArgumentValue::Float(80.0)]);
    let request = CommandRequest::new("lab_v13", "lab.burst")
        .with_argument(
            "samples",
            ArgumentValue::List(vec![ArgumentValue::Int(1), ArgumentValue::Int(2)]),
        )
        .with_argument("weights", weights());
    let encoded = sets.encode(&request).unwrap();
    assert_eq!(encoded.payload, [21, 2, 0, 1, 0, 2, 20, 130]);
    let decoded = sets
        .decode_command("lab_v13", &binary(&encoded.payload))
        .unwrap();
    assert_eq!(decoded.arguments[1].1, weights());
}

#[test]
fn an_argument_goes_into_its_fields_unit_and_comes_back_in_its_own() {
    let sets = sets_of(&lab(), "lab");
    // 25 Cel is 298.15 K, raw 29815 at 0.01 K a count.
    let encoded = sets
        .encode(&CommandRequest::new("lab_v10", "lab.cool").with_argument("temp", 25.0))
        .unwrap();
    assert_eq!(encoded.payload, 29815_u16.to_be_bytes());
    let decoded = sets
        .decode_command("lab_v10", &binary(&encoded.payload))
        .unwrap();
    let ArgumentValue::Float(temp) = decoded.arguments[0].1 else {
        panic!("a number");
    };
    assert!((temp - 25.0).abs() < 1e-9, "{temp}");
}

/// Each command of the fixture and the lab, by bundle, family and set, and
/// whether its decoded arguments re-encode to the same payload (every
/// converted field's inverse undoes its conversion).
fn command_cases() -> Vec<(Json, &'static str, &'static str, &'static str, bool)> {
    let mut cases = vec![
        (fixture(), "vendor_x", "vendor_x_v2", "eps.set_mode", true),
        (fixture(), "vendor_x", "vendor_x_v2", "eps.load_table", true),
        (fixture(), "vendor_j", "vendor_j_v1", "eps.set_mode", true),
        (fixture(), "legacy", "legacy_v1", "eps.set_mode", true),
    ];
    for (set, command, exact) in [
        ("lab_v1", "lab.tune", true),
        ("lab_v2", "lab.ping", true),
        ("lab_v3", "lab.scale", true),
        ("lab_v4", "lab.blob", true),
        ("lab_v5", "lab.load", true),
        ("lab_v6", "lab.ping", true),
        ("lab_v6", "lab.pong", true),
        ("lab_v7", "lab.drift", false),
        ("lab_v8", "lab.heat", true),
        ("lab_v9", "lab.pump", false),
        ("lab_v10", "lab.cool", true),
        ("lab_v11", "lab.tune", true),
        ("lab_v11", "lab.blob", true),
        ("lab_v12", "lab.ping", true),
        ("lab_v12", "lab.pong", true),
        ("lab_v13", "lab.burst", true),
        ("lab_v13", "lab.route", false),
        ("lab_v13", "lab.mask", true),
        ("lab_v14", "lab.clock", true),
        ("lab_v14", "lab.when", true),
        ("lab_v14", "lab.stamp", true),
    ] {
        cases.push((lab(), "lab", set, command, exact));
    }
    cases.push((lab(), "web", "web_v1", "lab.ping", true));
    cases.push((lab(), "web", "web_v2", "lab.burst", true));
    cases.push((lab(), "web", "web_v2", "lab.route", true));
    cases
}

fn read_ir(bundle: &Json) -> Bundle {
    read_bundle(&serde_json::to_vec(bundle).unwrap())
        .unwrap()
        .value
}

/// Valid requests for a command, built from its definition: each argument
/// the set encodes gets a value its catalog entry, as the packet narrows
/// it, and field allow; those it leaves out take their defaults.
fn valid_requests(bundle: &Json, set: &str, command: &str) -> BoxedStrategy<CommandRequest> {
    let ir = read_ir(bundle);
    let family = ir
        .sets
        .iter()
        .find(|s| s.name == set)
        .unwrap()
        .family
        .clone();
    let binary = ir
        .families
        .iter()
        .any(|f| f.name == family && f.encoding == crate::ir::Encoding::Binary);
    let packet = ir
        .sets
        .iter()
        .find(|s| s.name == set)
        .and_then(|s| s.commands.iter().find(|p| p.canonical == command))
        .unwrap()
        .clone();
    let fields: Vec<Field> = packet
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Field(field) => Some(field.clone()),
            _ => None,
        })
        .collect();
    let mut strategies: Vec<BoxedStrategy<(String, ArgumentValue)>> = Vec::new();
    let arguments = packet
        .arguments_of(&ir.catalog.commands[command])
        .unwrap()
        .into_owned();
    for argument in arguments.clone() {
        let Some(field) = fields
            .iter()
            .find(|field| field.argument.as_deref() == Some(argument.name.as_str()))
        else {
            continue;
        };
        let lengths = byte_lengths(&packet.entries, field, binary);
        let name = argument.name.clone();
        strategies.push(
            value_strategy(&argument, field, lengths)
                .prop_map(move |value| (name.clone(), value))
                .boxed(),
        );
    }
    let types = ir
        .sets
        .iter()
        .find(|s| s.name == set)
        .map(|s| s.types.clone())
        .unwrap_or_default();
    let lists = list_strategies(&arguments, &packet, &types);
    let target = fields
        .iter()
        .find(|field| field.target == Some(true))
        .map(|field| target_strategy(field, byte_lengths(&packet.entries, field, binary)));
    let set = set.to_string();
    let command = command.to_string();
    (
        strategies,
        lists,
        target.unwrap_or_else(|| Just(None).boxed()),
    )
        .prop_map(move |(arguments, lists, target)| {
            let mut request = CommandRequest::new(set.as_str(), command.as_str());
            request.arguments = arguments;
            request.arguments.extend(lists.into_iter().flatten());
            request.target = target;
            request
        })
        .boxed()
}

/// Arrays that get one length: one array, or those sharing a count field.
struct Group {
    count_field: Option<String>,
    /// Each list argument the arrays encode, and its element as a field.
    members: Vec<(Argument, Field)>,
    least: usize,
    most: usize,
}

/// Values for the list arguments a packet's arrays encode. Arrays that
/// share a count field, and the lists of one array's records, get one
/// length: up to six values, within the catalog's bounds and the array's
/// count.
fn list_strategies(
    arguments: &[Argument],
    packet: &CommandPacket,
    types: &BTreeMap<String, StructType>,
) -> Vec<BoxedStrategy<Vec<(String, ArgumentValue)>>> {
    let mut groups: Vec<Group> = Vec::new();
    for entry in &packet.entries {
        let Entry::Array(array) = entry else {
            continue;
        };
        let encoders: Vec<(&str, Field)> = match &array.element {
            Element::Scalar(element) => array
                .argument
                .iter()
                .map(|name| (name.as_str(), element.as_field(&array.name)))
                .collect(),
            Element::Struct { name } => types[name]
                .entries
                .iter()
                .filter_map(|entry| match entry {
                    Entry::Field(field) => Some((field.argument.as_deref()?, field.clone())),
                    _ => None,
                })
                .collect(),
            // Command packets have no arrays of arrays.
            Element::Array(_) => Vec::new(),
        };
        let members: Vec<(Argument, Field)> = encoders
            .into_iter()
            .filter_map(|(name, field)| {
                let argument = arguments.iter().find(|a| a.name == name)?.clone();
                Some((argument, field))
            })
            .collect();
        let (mut least, mut most) = match &array.count {
            Some(Count::Fixed { count }) => (*count as usize, *count as usize),
            _ => (0, 6),
        };
        for (argument, _) in &members {
            let list = argument.list.clone().unwrap_or_default();
            least = least.max(list.min.unwrap_or(0) as usize);
            most = most.min(list.max.map_or(usize::MAX, |max| max as usize));
        }
        let count_field = match &array.count {
            Some(Count::Field(from)) => Some(from.field.clone()),
            _ => None,
        };
        let shared = groups
            .iter_mut()
            .find(|group| count_field.is_some() && group.count_field == count_field);
        match shared {
            Some(group) => {
                group.members.extend(members);
                group.least = group.least.max(least);
                group.most = group.most.min(most);
            }
            None => groups.push(Group {
                count_field,
                members,
                least,
                most,
            }),
        }
    }
    groups
        .into_iter()
        .map(|group| {
            let members = group.members;
            (group.least..=group.most)
                .prop_flat_map(move |length| {
                    members
                        .iter()
                        .map(|(argument, field)| {
                            let name = argument.name.clone();
                            proptest::collection::vec(
                                value_strategy(argument, field, byte_lengths(&[], field, true)),
                                length,
                            )
                            .prop_map(move |values| (name.clone(), ArgumentValue::List(values)))
                            .boxed()
                        })
                        .collect::<Vec<_>>()
                })
                .boxed()
        })
        .collect()
}

/// The byte lengths a binary string or bytes field can have: its fixed
/// length, or any its length field can hold (up to 300 raw); a short range
/// otherwise.
fn byte_lengths(entries: &[Entry], field: &Field, binary: bool) -> BoxedStrategy<usize> {
    // A size tag of `bits` holds lengths up to 2^bits - 1.
    let tag_most = |bits: u32| {
        if bits >= 32 {
            usize::MAX
        } else {
            (1_usize << bits) - 1
        }
    };
    match (&field.length, binary) {
        (
            Some(ByteLength::Fixed {
                bytes,
                terminator: None,
                leading_size_bits: None,
            }),
            true,
        ) => Just(*bytes as usize).boxed(),
        // A buffer whose value follows a size tag holds a value of any
        // length up to what's left after the tag, that the tag holds.
        (
            Some(ByteLength::Fixed {
                bytes,
                leading_size_bits: Some(bits),
                ..
            }),
            true,
        ) => {
            let room = (*bytes as usize).saturating_sub(*bits as usize / 8);
            (0..=room.min(tag_most(*bits))).boxed()
        }
        // A terminated buffer holds a value of any length up to its size.
        (Some(ByteLength::Fixed { bytes, .. }), true) => (0..=*bytes as usize).boxed(),
        (
            Some(ByteLength::Field {
                from,
                terminator,
                leading_size_bits,
            }),
            true,
        ) => {
            // The buffer holds the value and its terminator or size tag.
            let extra = i64::from(terminator.is_some())
                + leading_size_bits.map_or(0, |bits| i64::from(bits / 8));
            let most = leading_size_bits.map_or(usize::MAX, tag_most);
            let multiply = i64::from(from.multiply.unwrap_or(1));
            let add = from.add.unwrap_or(0);
            let size = entries
                .iter()
                .find_map(|entry| match entry {
                    Entry::Field(f) if f.name == from.field => f.size_bits,
                    _ => None,
                })
                .unwrap_or(8);
            let largest = (1_i64 << size.min(16)) - 1;
            (0..=largest.min(300))
                .prop_filter_map("a length of at least 0", move |raw| {
                    usize::try_from(raw * multiply + add - extra)
                        .ok()
                        .filter(|n| *n <= most)
                })
                .boxed()
        }
        _ => (0_usize..24).boxed(),
    }
}

/// The terminator a string or bytes value mustn't contain.
fn terminator_of(field: &Field) -> Option<u8> {
    match &field.length {
        Some(ByteLength::Terminator { byte }) => Some(*byte),
        Some(length) => length.buffer_terminator(),
        None => None,
    }
}

fn text_strategy(field: &Field, lengths: BoxedStrategy<usize>) -> BoxedStrategy<String> {
    let terminator = terminator_of(field).map(char::from);
    let range = move |low: u32, high: u32| {
        (low..=high).prop_filter_map("a character", move |code| {
            char::from_u32(code).filter(|c| Some(*c) != terminator)
        })
    };
    let fixed = matches!(field.length, Some(ByteLength::Fixed { .. }));
    match field.text {
        Some(TextEncoding::Ascii) => lengths
            .prop_flat_map(move |n| proptest::collection::vec(range(0x20, 0x7E), n))
            .prop_map(String::from_iter)
            .boxed(),
        Some(TextEncoding::Latin1) => lengths
            .prop_flat_map(move |n| proptest::collection::vec(range(0x20, 0xFF), n))
            .prop_map(String::from_iter)
            .boxed(),
        // UTF-8 at a fixed length: some two-byte characters among one-byte
        // ones, so the bytes still add up to the length.
        _ if fixed => lengths
            .prop_flat_map(move |n| {
                (0..=n / 2).prop_flat_map(move |two| {
                    (
                        proptest::collection::vec(range(0x80, 0x7FF), two),
                        proptest::collection::vec(range(0x20, 0x7E), n - 2 * two),
                    )
                        .prop_map(|(wide, narrow)| {
                            wide.into_iter().chain(narrow).collect::<Vec<char>>()
                        })
                        .prop_shuffle()
                })
            })
            .prop_map(String::from_iter)
            .boxed(),
        _ => lengths
            .prop_flat_map(move |n| proptest::collection::vec(range(0x20, 0x2FF), n))
            .prop_map(String::from_iter)
            .boxed(),
    }
}

fn value_strategy(
    argument: &Argument,
    field: &Field,
    lengths: BoxedStrategy<usize>,
) -> BoxedStrategy<ArgumentValue> {
    let ends = argument.range_ends();
    match argument.ty {
        ParamType::F64 => {
            let Some(RangeEnds::Numbers(min, max)) = ends else {
                return Just(ArgumentValue::Float(0.0)).boxed();
            };
            let low = min.unwrap_or(-1e6);
            let high = max.unwrap_or(1e6);
            // The ends, and just inside them, where rounding matters most.
            prop_oneof![
                4 => (low..=high).boxed(),
                1 => Just(low).boxed(),
                1 => Just(high).boxed(),
                1 => Just(low.next_up()).boxed(),
                1 => Just(high.next_down()).boxed(),
            ]
            .prop_map(ArgumentValue::Float)
            .boxed()
        }
        ParamType::I64 | ParamType::U64 => {
            let (type_low, type_high) = if argument.ty == ParamType::U64 {
                (0, i128::from(u64::MAX))
            } else {
                (i128::from(i64::MIN), i128::from(i64::MAX))
            };
            let Some(RangeEnds::Integers(min, max)) = ends else {
                return Just(ArgumentValue::Uint(0)).boxed();
            };
            let low = min.unwrap_or(type_low);
            let high = max.unwrap_or(type_high);
            let unsigned = argument.ty == ParamType::U64;
            prop_oneof![4 => (low..=high).boxed(), 1 => Just(low).boxed(), 1 => Just(high).boxed()]
                .prop_map(move |n| {
                    if unsigned {
                        ArgumentValue::Uint(n as u64)
                    } else {
                        ArgumentValue::Int(n as i64)
                    }
                })
                .boxed()
        }
        ParamType::Bool => any::<bool>().prop_map(ArgumentValue::Bool).boxed(),
        ParamType::Enum => proptest::sample::select(argument.states.clone())
            .prop_map(ArgumentValue::Text)
            .boxed(),
        ParamType::Str => text_strategy(field, lengths)
            .prop_map(ArgumentValue::Text)
            .boxed(),
        ParamType::Bytes => {
            let terminator = terminator_of(field);
            lengths
                .prop_flat_map(move |length| {
                    proptest::collection::vec(
                        any::<u8>()
                            .prop_filter("not the terminator", move |b| Some(*b) != terminator),
                        length,
                    )
                })
                .prop_map(ArgumentValue::Bytes)
                .boxed()
        }
        ParamType::Time => time_strategy(field),
        ParamType::Vec3 | ParamType::Quat => Just(ArgumentValue::Bool(false)).boxed(),
    }
}

/// Instants a time argument's field holds exactly, so they come back from
/// the payload as they were given: the instant of a count the field holds
/// (ends included), of a whole number of units for a float field (exact in
/// binary32 and in binary64 times the unit), or any instant as text.
fn time_strategy(field: &Field) -> BoxedStrategy<ArgumentValue> {
    use crate::convert::time::TimeForm;
    let form = field.conversion.as_ref().and_then(TimeForm::of);
    let size = field.size_bits.unwrap_or(64).clamp(1, 64);
    match (form, field.ty) {
        (Some(TimeForm::Count(count)), ScalarType::Uint | ScalarType::Int) => {
            let (low, high) = if field.ty == ScalarType::Uint {
                (0, (1_i128 << size) - 1)
            } else {
                (-(1_i128 << (size - 1)), (1_i128 << (size - 1)) - 1)
            };
            prop_oneof![8 => low..=high, 1 => Just(low), 1 => Just(high)]
                .prop_filter_map("an instant within years 0001 to 9999", move |n| {
                    count.instant_of_integer(n).ok()
                })
                .prop_map(ArgumentValue::Time)
                .boxed()
        }
        (Some(TimeForm::Count(count)), _) => (-(1_i32 << 20)..=1 << 20)
            .prop_filter_map("an instant within years 0001 to 9999", move |n| {
                count.instant_of_float(f64::from(n)).ok()
            })
            .prop_map(ArgumentValue::Time)
            .boxed(),
        _ => {
            // 0001-01-01T00:00:00Z to 9999-12-31T23:59:59.999999999Z.
            (-62_135_596_800_i64..=253_402_300_799, 0..1_000_000_000_u32)
                .prop_filter_map("an instant", |(seconds, nanos)| {
                    Timestamp::new(seconds, nanos)
                })
                .prop_map(ArgumentValue::Time)
                .boxed()
        }
    }
}

fn target_strategy(
    field: &Field,
    lengths: BoxedStrategy<usize>,
) -> BoxedStrategy<Option<NativeId>> {
    let size = field.size_bits.unwrap_or(64).clamp(1, 64);
    match field.ty {
        ScalarType::Uint => {
            let high = if size >= 64 {
                u64::MAX
            } else {
                (1 << size) - 1
            };
            (0..=high).prop_map(|n| Some(NativeId::from(n))).boxed()
        }
        ScalarType::Int => {
            let high = (1_i64 << (size - 1)).wrapping_sub(1);
            let low = if size >= 64 {
                i64::MIN
            } else {
                -(1_i64 << (size - 1))
            };
            let high = if size >= 64 { i64::MAX } else { high };
            (low..=high).prop_map(|n| Some(NativeId::from(n))).boxed()
        }
        // A native id is never empty (`spec/api.md` §1).
        _ => text_strategy(field, lengths)
            .prop_filter("a native id is never empty", |text| !text.is_empty())
            .prop_map(|text| Some(NativeId::from_text(text)))
            .boxed(),
    }
}

/// Two argument values are the same value: numbers by value, lists value
/// by value.
fn same(a: &ArgumentValue, b: &ArgumentValue) -> bool {
    let integer = |value: &ArgumentValue| match value {
        ArgumentValue::Int(n) => Some(i128::from(*n)),
        ArgumentValue::Uint(n) => Some(i128::from(*n)),
        _ => None,
    };
    match (a, b, integer(a), integer(b)) {
        (_, _, Some(x), Some(y)) => x == y,
        (ArgumentValue::List(x), ArgumentValue::List(y), _, _) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y))
        }
        _ => a == b,
    }
}

fn payload_of<'p>(family: &str, bytes: &'p [u8]) -> Payload<'p> {
    if family == "vendor_j" || family == "web" {
        Payload::Json(bytes)
    } else {
        Payload::Binary(bytes)
    }
}

#[test]
fn every_command_round_trips_through_its_payload() {
    use proptest::test_runner::{Config, TestRunner};
    for (bundle, family, set, command, exact_round_trip) in command_cases() {
        let sets = sets_of(&bundle, family);
        let exact: Vec<String> = read_ir(&bundle).catalog.commands[command]
            .arguments
            .iter()
            .filter(|argument| argument.ty != ParamType::F64)
            .map(|argument| argument.name.clone())
            .collect();
        // Half of PROPTEST_CASES (128 by default) for each of the cases.
        let mut runner = TestRunner::new(Config::with_cases(Config::default().cases / 2));
        let result = runner.run(&valid_requests(&bundle, set, command), |request| {
            let encoded = sets
                .encode(&request)
                .map_err(|error| TestCaseError::fail(format!("encode {request:?}: {error}")))?;
            let metadata = encoded.metadata();
            let message = Message::new(payload_of(family, &encoded.payload), Timestamp::UNIX_EPOCH)
                .with_metadata(&metadata);
            // Whatever the encoder writes decodes.
            let decoded = sets
                .decode_command(set, &message)
                .map_err(|error| TestCaseError::fail(format!("decode {request:?}: {error}")))?;
            prop_assert_eq!(decoded.command(), command);
            prop_assert_eq!(&decoded.record, &encoded.record);
            prop_assert_eq!(&decoded.target, &request.target);
            // Arguments that aren't converted come back exactly.
            for (name, given) in &request.arguments {
                if exact.contains(name) {
                    let back = decoded
                        .arguments
                        .iter()
                        .find(|(n, _)| n == name)
                        .map(|(_, v)| v);
                    prop_assert!(
                        back.is_some_and(|back| same(back, given)),
                        "{} {:?} {:?}",
                        name,
                        given,
                        back
                    );
                }
            }
            // The decoded arguments are a valid request, and where every
            // inverse is exact it encodes to the same payload.
            let again = sets
                .encode(&decoded.request())
                .map_err(|error| TestCaseError::fail(format!("encode again: {error}")))?;
            if exact_round_trip {
                prop_assert_eq!(again.payload, encoded.payload);
            }
            Ok(())
        });
        if let Err(error) = result {
            panic!("{set} {command}: {error}");
        }
    }
}

proptest! {
    /// An instant past what a time argument's field counts is refused, never
    /// wrapped: `lab.when` counts ms from 2026-06-01 in a 32-bit int, so k
    /// ms after the epoch fits only from -2^31 to 2^31 - 1
    /// (`spec/encoding.md` §3.1).
    #[test]
    fn an_instant_a_time_field_cant_count_is_raw_range(
        ms in prop_oneof![(1_i64 << 31)..(1_i64 << 40), -(1_i64 << 40)..-(1_i64 << 31)],
    ) {
        const EPOCH_NS: i64 = 1_780_272_000 * 1_000_000_000;
        let at = Timestamp::from_unix_nanos(EPOCH_NS + ms * 1_000_000);
        let request = CommandRequest::new("lab_v14", "lab.when").with_argument("at", at);
        let sets = sets_of(&lab(), "lab");
        prop_assert_eq!(sets.encode(&request).unwrap_err().code(), "raw_range");
        // The ends themselves fit.
        for edge in [i64::from(i32::MIN), i64::from(i32::MAX)] {
            let at = Timestamp::from_unix_nanos(EPOCH_NS + edge * 1_000_000);
            let request = CommandRequest::new("lab_v14", "lab.when").with_argument("at", at);
            prop_assert!(sets.encode(&request).is_ok(), "{}", edge);
        }
    }

    #[test]
    fn any_payload_decodes_or_is_refused_without_panicking(
        case in 0_usize..16,
        bytes in proptest::collection::vec(any::<u8>(), 0..48),
        framed_with_apid in any::<bool>(),
        mode in prop_oneof![Just(json!("SAFE")), Just(json!("NOMINAL")), Just(json!("X")), Just(json!(1))],
        delay in prop_oneof![any::<f64>().prop_filter("finite", |x| x.is_finite()).prop_map(|x| json!(x)), Just(json!("soon")), Just(json!(null))],
    ) {
        let cases = command_cases();
        let (bundle, family, set, _, _) = &cases[case];
        let sets = sets_of(bundle, family);
        let text;
        let payload = if *family == "vendor_j" {
            text = serde_json::to_vec(&json!({ "op": "set_mode", "args": { "mode": mode, "delay": delay } })).unwrap();
            Payload::Json(&text)
        } else {
            payload_of(family, &bytes)
        };
        let mut message = Message::new(payload, Timestamp::UNIX_EPOCH);
        if framed_with_apid {
            message = message.with_metadata(APID);
        }
        match sets.decode_command(set, &message) {
            Ok(decoded) => {
                // What decodes is a command the catalog allows.
                let again = sets.encode(&decoded.request());
                prop_assert!(again.is_ok(), "{:?}: {:?}", decoded.request(), again);
            }
            Err(error) => prop_assert_ne!(error.code(), "invalid_layout", "{}", error),
        }
    }
}

// ---- List arguments ----

fn ints(values: &[i64]) -> ArgumentValue {
    ArgumentValue::List(values.iter().map(|v| ArgumentValue::Int(*v)).collect())
}

fn floats(values: &[f64]) -> ArgumentValue {
    ArgumentValue::List(values.iter().map(|v| ArgumentValue::Float(*v)).collect())
}

fn burst(samples: &[i64], weights: &[f64]) -> CommandRequest {
    CommandRequest::new("lab_v13", "lab.burst")
        .with_argument("samples", ints(samples))
        .with_argument("weights", floats(weights))
}

fn route(lat: &[f64], lon: &[f64], alt: &[i64]) -> CommandRequest {
    CommandRequest::new("lab_v13", "lab.route")
        .with_argument("lat", floats(lat))
        .with_argument("lon", floats(lon))
        .with_argument("alt", ints(alt))
}

#[test]
fn arrays_sharing_a_count_hold_one_list_each() {
    let sets = sets_of(&lab(), "lab");
    let encoded = sets
        .encode(&burst(&[1, -2, 3], &[0.5, 1.0, 100.0]))
        .unwrap();
    // The count once, then each array's elements: int16s, then halves.
    assert_eq!(encoded.payload, [21, 3, 0, 1, 0xFF, 0xFE, 0, 3, 1, 2, 200]);
    assert_eq!(
        encoded.record.get("samples"),
        Some(&Value::Array(vec![
            Value::Int(1),
            Value::Int(-2),
            Value::Int(3)
        ]))
    );
    let empty = sets.encode(&burst(&[], &[])).unwrap();
    assert_eq!(empty.payload, [21, 0]);
    let error = sets.encode(&burst(&[1, 2], &[1.0, 2.0, 3.0])).unwrap_err();
    assert_eq!(error.code(), "bad_count");
    assert_eq!(
        error.to_string(),
        "command packet BURST, weights: an array of 3 values doesn't fit: n counts array samples too, which \
         gives it 2, and this array gives it 3; arrays that share a count hold as many values"
    );
}

#[test]
fn list_values_are_checked_one_by_one_and_by_number() {
    let sets = sets_of(&lab(), "lab");
    let refused = |request: CommandRequest| {
        let error = sets.encode(&request).unwrap_err();
        (error.code(), error.to_string())
    };
    assert_eq!(
        refused(burst(&[1, 500], &[1.0, 1.0])),
        (
            "out_of_range",
            "command lab.burst, argument samples: value 1: 500 is outside its range, -100 to 100"
                .to_string()
        )
    );
    assert_eq!(
        refused(burst(&[0; 7], &[0.0; 7])),
        (
            "list_length",
            "command lab.burst, argument samples: a list of 7 values doesn't fit: it takes at \
             most 6"
                .to_string()
        )
    );
    assert_eq!(
        refused(
            CommandRequest::new("lab_v13", "lab.burst")
                .with_argument("samples", 1_i64)
                .with_argument("weights", floats(&[]))
        )
        .0,
        "wrong_type"
    );
    // A list for a single value is a wrong type too.
    assert_eq!(
        refused(tune("PING").with_argument("gain", floats(&[1.0]))).0,
        "wrong_type"
    );
    let nested = ArgumentValue::List(vec![ints(&[1])]);
    assert_eq!(
        refused(
            CommandRequest::new("lab_v13", "lab.burst")
                .with_argument("samples", nested)
                .with_argument("weights", floats(&[1.0]))
        )
        .1,
        "command lab.burst, argument samples: value 0: a list of 1 value isn't an integer"
    );
}

#[test]
fn records_interleave_the_lists_their_fields_take() {
    let sets = sets_of(&lab(), "lab");
    let encoded = sets
        .encode(&route(&[1.5, -2.25], &[10.0, 20.0], &[100, 200]))
        .unwrap();
    let mut expected = vec![22, 2];
    for (lat, lon, alt) in [
        (15_000_000_i32, 100_000_000_i32, 100_u16),
        (-22_500_000, 200_000_000, 200),
    ] {
        expected.push(7);
        expected.extend(lat.to_be_bytes());
        expected.extend(lon.to_be_bytes());
        expected.extend(alt.to_be_bytes());
    }
    expected.push(238);
    assert_eq!(encoded.payload, expected);
    let decoded = sets
        .decode_command("lab_v13", &binary(&encoded.payload))
        .unwrap();
    assert_eq!(decoded.command(), "lab.route");
    assert_eq!(
        arguments(&decoded),
        [
            ("lat".to_string(), floats(&[1.5, -2.25])),
            ("lon".to_string(), floats(&[10.0, 20.0])),
            (
                "alt".to_string(),
                ArgumentValue::List(vec![ArgumentValue::Uint(100), ArgumentValue::Uint(200)])
            ),
        ]
    );
    let error = sets
        .encode(&route(&[1.0, 2.0], &[1.0], &[1, 2]))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "command packet ROUTE, waypoints: an array of 1 value doesn't fit: list lon has 1 value \
         and list lat 2, and lists that fill the same records have the same length"
    );
    // A record's constant is checked in every record, and named by its
    // path, as entries are (decoding.md §9).
    let mut corrupt = encoded.payload.clone();
    corrupt[13] = 8;
    let error = sets
        .decode_command("lab_v13", &binary(&corrupt))
        .unwrap_err();
    assert_eq!(error.code(), "wrong_constant");
    assert_eq!(
        error.to_string(),
        "command packet ROUTE, waypoints[1].kind: it holds 8, not its constant 7"
    );
}

#[test]
fn fixed_counts_pack_bits_and_remaining_counts_run_to_the_end() {
    let sets = sets_of(&lab(), "lab");
    let bools = |values: &[bool]| {
        ArgumentValue::List(values.iter().map(|v| ArgumentValue::Bool(*v)).collect())
    };
    let texts = |values: &[&str]| {
        ArgumentValue::List(values.iter().map(|v| ArgumentValue::from(*v)).collect())
    };
    let mask = |flags: &[bool], names: &[&str]| {
        CommandRequest::new("lab_v13", "lab.mask")
            .with_argument("flags", bools(flags))
            .with_argument("names", texts(names))
    };
    let encoded = sets
        .encode(&mask(&[true, false, true, true], &["ab", "cdef"]))
        .unwrap();
    assert_eq!(
        encoded.payload,
        [23, 0b1011_0000, b'a', b'b', 0, 0, b'c', b'd', b'e', b'f']
    );
    let decoded = sets
        .decode_command("lab_v13", &binary(&encoded.payload))
        .unwrap();
    assert_eq!(arguments(&decoded)[1].1, texts(&["ab", "cdef"]));
    // The catalog takes exactly the four flags the layout holds.
    let error = sets.encode(&mask(&[true], &[])).unwrap_err();
    assert_eq!(
        error.to_string(),
        "command lab.mask, argument flags: a list of 1 value doesn't fit: it takes exactly 4"
    );
    // An element's problem names the element.
    let error = sets
        .encode(&mask(&[true; 4], &["ok", "toolong"]))
        .unwrap_err();
    assert_eq!(error.code(), "bad_length");
    assert_eq!(
        error.to_string(),
        "command packet MASK, names: element 1: a value of 7 bytes doesn't fit: the field holds \
         at most 4 bytes"
    );
}

#[test]
fn json_lists_are_arrays_and_records_objects() {
    let sets = sets_of(&lab(), "web");
    let encoded = sets
        .encode(
            &CommandRequest::new("web_v2", "lab.route")
                .with_argument("lat", floats(&[1.5, -2.0]))
                .with_argument("lon", floats(&[10.0, 0.25]))
                .with_argument("alt", ints(&[100, 0])),
        )
        .unwrap();
    assert_eq!(
        String::from_utf8(encoded.payload.clone()).unwrap(),
        r#"{"op":22,"wps":[{"alt":100,"lat":1.5,"lon":10},{"alt":0,"lat":-2,"lon":0.25}]}"#
    );
    let message = Message::new(Payload::Json(&encoded.payload), Timestamp::UNIX_EPOCH);
    let decoded = sets.decode_command("web_v2", &message).unwrap();
    assert_eq!(decoded.record, encoded.record);
    let burst = sets
        .encode(
            &CommandRequest::new("web_v2", "lab.burst")
                .with_argument("samples", ints(&[]))
                .with_argument("weights", floats(&[0.5])),
        )
        .unwrap();
    assert_eq!(
        String::from_utf8(burst.payload).unwrap(),
        r#"{"op":21,"s":[],"w":[0.5]}"#
    );
    // A null where a list's value goes is no value, and is called null.
    let nulled = br#"{"op":21,"s":[1,null],"w":[0.5,0.5]}"#;
    let message = Message::new(Payload::Json(nulled), Timestamp::UNIX_EPOCH);
    let error = sets.decode_command("web_v2", &message).unwrap_err();
    assert_eq!(error.code(), "wrong_type");
    assert_eq!(
        error.to_string(),
        "command lab.burst, argument samples: value 1: null isn't a raw value this argument's \
         type takes"
    );
}

#[test]
fn a_decoded_list_has_a_length_and_values_the_catalog_allows() {
    let sets = sets_of(&lab(), "lab");
    // Seven samples and weights, one more than the catalog takes.
    let mut seven = vec![21, 7];
    seven.extend([0_u8; 14]);
    seven.extend([0_u8; 7]);
    let error = sets.decode_command("lab_v13", &binary(&seven)).unwrap_err();
    assert_eq!(error.code(), "list_length");
    // 500 is past the samples' range.
    let error = sets
        .decode_command("lab_v13", &binary(&[21, 2, 0, 1, 0x01, 0xF4, 0, 0]))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "command lab.burst, argument samples: value 1: 500 is outside its range, -100 to 100"
    );
}

#[test]
fn a_list_default_is_encoded_when_the_list_is_left_out() {
    let mut bundle = lab();
    bundle["catalog"]["commands"]["lab.mask"]["arguments"][1]["default"] = json!(["ab", "cd"]);
    let sets = sets_of(&bundle, "lab");
    let flags = ArgumentValue::List(vec![ArgumentValue::Bool(true); 4]);
    let encoded = sets
        .encode(&CommandRequest::new("lab_v13", "lab.mask").with_argument("flags", flags.clone()))
        .unwrap();
    assert_eq!(encoded.defaulted, ["names"]);
    assert_eq!(encoded.payload, b"\x17\xF0ab\0\0cd\0\0");
    let decoded = sets
        .decode_command("lab_v13", &binary(&encoded.payload))
        .unwrap();
    assert_eq!(
        decoded.arguments[1],
        (
            "names",
            ArgumentValue::List(vec![
                ArgumentValue::Text("ab".into()),
                ArgumentValue::Text("cd".into())
            ])
        )
    );

    // A set that doesn't encode the list sends only its default.
    let v13 = bundle["sets"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|set| set["name"] == "lab_v13")
        .unwrap();
    let mask = &mut v13["commands"][2];
    assert_eq!(mask["name"], "MASK");
    mask["entries"].as_array_mut().unwrap().truncate(3);
    let sets = sets_of(&bundle, "lab");
    let names = ArgumentValue::List(vec![ArgumentValue::Text("ab".into())]);
    let error = sets
        .encode(
            &CommandRequest::new("lab_v13", "lab.mask")
                .with_argument("flags", flags.clone())
                .with_argument("names", names),
        )
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "command lab.mask, argument names: the set doesn't encode it, so it can only be its \
         default, [\"ab\", \"cd\"]"
    );
    let same = sets
        .encode(&CommandRequest::new("lab_v13", "lab.mask").with_argument("flags", flags))
        .unwrap();
    assert_eq!(same.payload, b"\x17\xF0");
    let decoded = sets
        .decode_command("lab_v13", &binary(b"\x17\xF0"))
        .unwrap();
    assert_eq!(decoded.defaulted, ["names"]);
    assert_eq!(decoded.arguments[1].1.to_string(), "a list of 2 values");
}

#[test]
fn the_kitchen_sink_command_encodes_and_decodes_back_to_its_request() {
    let artifacts = artifacts_of(&fixture());
    let sets = family_sets(&artifacts, "sink");
    let taps = || ArgumentValue::List(vec![ArgumentValue::Float(4.0), ArgumentValue::Float(258.0)]);
    let request = CommandRequest::new("sink_v1", "sink.configure")
        .with_argument("taps", taps())
        .with_target(4_u64);
    let encoded = sets.encode(&request).unwrap();
    // The opcode; enable in the top bit, then padding; gain 1.5 as a
    // little-endian binary32; "ON"; the count of taps less one, written
    // for them; each tap halved, as a big-endian u16; the target's native
    // id; then CRC-16/X-25 of everything after the opcode, little-endian
    // like the family.
    assert_eq!(
        encoded.payload,
        [
            7, 0x80, 0x00, 0x00, 0xC0, 0x3F, b'O', b'N', 1, 0x00, 0x02, 0x00, 0x81, 4, 0x48, 0x1F
        ]
    );
    assert_eq!(encoded.defaulted, ["enable", "gain", "label"]);
    assert_eq!(
        encoded.deprecated,
        Some("firmware 3 configures the sink at boot")
    );
    assert_eq!(encoded.metadata(), [("msg", MetaValue::Int(9))]);

    let metadata = encoded.metadata();
    let message = binary(&encoded.payload).with_metadata(&metadata);
    let decoded = sets.decode_command("sink_v1", &message).unwrap();
    assert_eq!(decoded.packet.name, "CONFIGURE");
    assert_eq!(
        arguments(&decoded),
        vec![
            ("enable".to_string(), ArgumentValue::Bool(true)),
            ("gain".to_string(), ArgumentValue::Float(1.5)),
            ("label".to_string(), ArgumentValue::Text("ON".to_string())),
            ("taps".to_string(), taps()),
        ]
    );
    assert_eq!(decoded.target, Some(4_u64.into()));
}

// ---- Link values ----

/// A radio whose link supplies a sequence count and other values. radio_v1
/// is one command packet: the count, the level, then CRC-16/CCITT-FALSE
/// of both. radio_v2's packets are told apart by an opcode after the
/// count. web's link supplies a message id.
fn radio() -> Json {
    let crc = json!({ "kind": "crc", "width": 16, "poly": 0x1021, "init": 0xFFFF,
                      "reflect_in": false, "reflect_out": false, "xor_out": 0 });
    let seq = json!({ "kind": "field", "name": "seq", "type": "uint", "size_bits": 16,
                      "link": "seq" });
    let op = |value: u8| json!({ "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": value });
    json!({
        "mdl_version": "2.4",
        "catalog": { "commands": {
            "radio.set_level": { "arguments": [
                { "name": "level", "type": "u64", "range": { "max": 255 } }
            ] },
            "radio.ping": {},
            "radio.mark": {}
        } },
        "families": [
            { "name": "radio", "encoding": "binary", "byte_order": "big",
              "alias": { "kind": "fixed", "value": "r-1" },
              "link": ["delta", "flag", "nonce", "seq", "stamp", "tag"] },
            { "name": "web", "encoding": "json", "alias": { "kind": "path", "pointer": "/id" },
              "link": ["id"] }
        ],
        "sets": [
            { "name": "radio_v1", "family": "radio", "commands": [{
                "name": "SET_LEVEL", "canonical": "radio.set_level", "entries": [
                    seq,
                    { "kind": "field", "name": "level", "type": "uint", "size_bits": 8,
                      "argument": "level" },
                    { "kind": "checksum", "name": "crc", "algorithm": crc }
                ]
            }] },
            { "name": "radio_v2", "family": "radio", "commands": [
                { "name": "PING", "canonical": "radio.ping", "entries": [seq, op(2)] },
                { "name": "MARK", "canonical": "radio.mark", "entries": [
                    seq, op(3),
                    { "kind": "field", "name": "stamp", "type": "float", "size_bits": 64,
                      "link": "stamp" },
                    { "kind": "field", "name": "nonce", "type": "bytes",
                      "length": { "kind": "fixed", "bytes": 2 }, "link": "nonce" },
                    { "kind": "field", "name": "flag", "type": "bool", "size_bits": 1,
                      "link": "flag" },
                    { "kind": "padding", "size_bits": 7 },
                    { "kind": "field", "name": "tag", "type": "string", "text": "ascii",
                      "length": { "kind": "fixed", "bytes": 3 }, "link": "tag" },
                    { "kind": "field", "name": "delta", "type": "int", "size_bits": 8,
                      "link": "delta" }
                ] }
            ] },
            { "name": "web_v1", "family": "web", "commands": [{
                "name": "PING", "canonical": "radio.ping", "entries": [
                    { "kind": "field", "name": "op", "type": "string", "pointer": "/op",
                      "value": "ping" },
                    { "kind": "field", "name": "id", "type": "string", "pointer": "/id",
                      "link": "id" }
                ]
            }] }
        ]
    })
}

fn set_level(seq: i128, level: u64) -> CommandRequest {
    CommandRequest::new("radio_v1", "radio.set_level")
        .with_argument("level", level)
        .with_link("seq", RawValue::Integer(seq))
}

fn mark() -> CommandRequest {
    CommandRequest::new("radio_v2", "radio.mark")
        .with_link("seq", RawValue::Integer(9))
        .with_link("stamp", RawValue::Float(1.5))
        .with_link("nonce", RawValue::Bytes(vec![0xBE, 0xEF]))
        .with_link("flag", RawValue::Bool(true))
        .with_link("tag", RawValue::Text("abc".to_string()))
        .with_link("delta", RawValue::Integer(-2))
}

#[test]
fn a_link_field_holds_the_value_the_link_supplies_under_the_checksum() {
    let sets = sets_of(&radio(), "radio");
    // CRC-16/CCITT-FALSE of the count and level, worked out apart from
    // MDL: 0xBC7B for 00 00 07, 0x438E for 00 05 07, 0x0000 for FF FF 00.
    for (seq, level, payload) in [
        (0, 7, [0x00, 0x00, 0x07, 0xBC, 0x7B]),
        (5, 7, [0x00, 0x05, 0x07, 0x43, 0x8E]),
        (65535, 0, [0xFF, 0xFF, 0x00, 0x00, 0x00]),
    ] {
        let encoded = sets.encode(&set_level(seq, level)).unwrap();
        assert_eq!(encoded.payload, payload, "seq {seq}");
        assert_eq!(
            encoded.record.get("seq"),
            Some(&Value::Uint(seq.try_into().unwrap()))
        );
    }
}

#[test]
fn a_command_decodes_whatever_value_its_link_wrote() {
    let sets = sets_of(&radio(), "radio");
    // A sender's link wrote 5, and the checksum covers it.
    let sent = [0x00, 0x05, 0x07, 0x43, 0x8E];
    let decoded = sets.decode_command("radio_v1", &binary(&sent)).unwrap();
    assert_eq!(decoded.command(), "radio.set_level");
    assert_eq!(
        arguments(&decoded),
        [("level".to_string(), ArgumentValue::Uint(7))]
    );
    assert_eq!(
        decoded.link,
        BTreeMap::from([("seq", RawValue::Integer(5))])
    );
    assert_eq!(decoded.record.get("seq"), Some(&Value::Uint(5)));
    // Its request carries the value, so it encodes to what was sent.
    assert_eq!(decoded.request(), set_level(5, 7));
    assert_eq!(sets.encode(&decoded.request()).unwrap().payload, sent);
    // A count written without the checksum written again is refused.
    let mut stale = sent;
    stale[1] = 6;
    assert_eq!(
        decode_code(sets.decode_command("radio_v1", &binary(&stale))),
        "bad_checksum"
    );
}

#[test]
fn a_link_value_never_identifies_a_command_packet() {
    let sets = sets_of(&radio(), "radio");
    for (sent, command, seq) in [
        ([0x00, 0x05, 0x02], "radio.ping", 5),
        ([0xFF, 0xFF, 0x02], "radio.ping", 65535),
        ([0x12, 0x34, 0x03], "radio.mark", 0x1234),
    ] {
        let decoded = sets.decode_command("radio_v2", &binary(&sent));
        if command == "radio.mark" {
            // MARK is longer: the opcode named it, and its fields ran out.
            assert_eq!(decode_code(decoded), "past_end");
            continue;
        }
        let decoded = decoded.unwrap();
        assert_eq!(decoded.command(), command);
        assert_eq!(decoded.link["seq"], RawValue::Integer(seq));
    }
}

#[test]
fn a_link_field_takes_a_raw_value_of_its_own_kind() {
    let sets = sets_of(&radio(), "radio");
    let encoded = sets.encode(&mark()).unwrap();
    // The count, the opcode, 1.5 as a big-endian binary64, the nonce, the
    // flag in the top bit, "abc", -2 as an int8.
    let mut expected = vec![0x00, 0x09, 0x03, 0x3F, 0xF8, 0, 0, 0, 0, 0, 0];
    expected.extend_from_slice(&[0xBE, 0xEF, 0x80, b'a', b'b', b'c', 0xFE]);
    assert_eq!(encoded.payload, expected);
    let decoded = sets.decode_command("radio_v2", &binary(&expected)).unwrap();
    assert_eq!(decoded.request(), mark());

    // In JSON, by its pointer.
    let web = sets_of(&radio(), "web");
    let ping = CommandRequest::new("web_v1", "radio.ping")
        .with_link("id", RawValue::Text("m-17".to_string()));
    let encoded = web.encode(&ping).unwrap();
    assert_eq!(encoded.payload, br#"{"id":"m-17","op":"ping"}"#);
    let message = Message::new(Payload::Json(&encoded.payload), Timestamp::UNIX_EPOCH);
    let decoded = web.decode_command("web_v1", &message).unwrap();
    assert_eq!(
        decoded.link,
        BTreeMap::from([("id", RawValue::Text("m-17".to_string()))])
    );
}

#[test]
fn link_values_are_checked_against_the_family_and_their_fields() {
    let sets = sets_of(&radio(), "radio");
    let ping = || CommandRequest::new("radio_v2", "radio.ping");
    // A value the request leaves out.
    let missing = sets.encode(&ping()).unwrap_err();
    assert_eq!(missing.code(), "missing_link");
    assert_eq!(
        missing.to_string(),
        "command packet PING, seq: the field holds link value seq, and the request gives none"
    );
    // A value the family declares and the packet doesn't hold is ignored.
    let ignored = ping()
        .with_link("seq", RawValue::Integer(5))
        .with_link("stamp", RawValue::Float(2.0));
    assert_eq!(sets.encode(&ignored).unwrap().payload, [0x00, 0x05, 0x02]);
    // One it doesn't declare is refused, written by the packet or not.
    let unknown = sets
        .encode(&ignored.clone().with_link("sequence", RawValue::Integer(5)))
        .unwrap_err();
    assert_eq!(unknown.code(), "unknown_link");
    assert_eq!(
        unknown.to_string(),
        "family radio declares no link value sequence"
    );
    // A value of another kind than its field holds, or that doesn't fit.
    let with_seq = |seq: RawValue| ping().with_link("seq", seq);
    let text = sets
        .encode(&with_seq(RawValue::Text("5".to_string())))
        .unwrap_err();
    assert_eq!(text.code(), "wrong_type");
    assert_eq!(
        text.to_string(),
        "command packet PING, seq: link value seq, \"5\", isn't an integer"
    );
    assert_eq!(
        code(sets.encode(&with_seq(RawValue::Float(5.0)))),
        "wrong_type"
    );
    for seq in [65536, -1] {
        assert_eq!(
            code(sets.encode(&with_seq(RawValue::Integer(seq)))),
            "raw_range"
        );
    }
    let tag = |text: &str| mark().with_link("tag", RawValue::Text(text.to_string()));
    assert_eq!(code(sets.encode(&tag("abcd"))), "bad_length");
    assert_eq!(code(sets.encode(&tag("éé"))), "invalid_text");
    // The request's names come before its arguments, and its arguments
    // before the packet's fields.
    let no_level = CommandRequest::new("radio_v1", "radio.set_level");
    assert_eq!(
        code(sets.encode(&no_level.clone().with_link("seqs", RawValue::Integer(1)))),
        "unknown_link"
    );
    assert_eq!(code(sets.encode(&no_level)), "missing_argument");
}

/// A float field takes an integer only as the double that holds it
/// exactly (§9.2): not 2^53 + 1, and not i128::MAX, which converts to
/// 2^127, no i128, though converting that back saturates to i128::MAX.
/// i128::MIN, −2^127, is a double.
#[test]
fn a_float_link_field_takes_an_integer_only_when_a_double_holds_it() {
    let sets = sets_of(&radio(), "radio");
    // MARK's stamp, a binary64, is bytes 3 to 10, after seq and op.
    let stamp = |n: i128| mark().with_link("stamp", RawValue::Integer(n));
    for n in [i128::MAX, i128::MAX - 1, (1 << 53) + 1, -(1 << 53) - 1] {
        assert_eq!(code(sets.encode(&stamp(n))), "wrong_type", "{n}");
    }
    for (n, x) in [
        (i128::MIN, -(2_f64.powi(127))),
        (1 << 53, 2_f64.powi(53)),
        (-7, -7.0),
    ] {
        let encoded = sets.encode(&stamp(n)).unwrap();
        assert_eq!(&encoded.payload[3..11], &x.to_be_bytes(), "{n}");
    }
}

/// CRC-16/CCITT-FALSE, written out apart from MDL's checksums.
fn ccitt_false(bytes: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for byte in bytes {
        crc ^= u16::from(*byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

proptest! {
    /// Whatever count the link supplies, the payload is the count, the
    /// level and the CRC of both; it decodes to the same count and level,
    /// and the decoded request encodes to it again.
    #[test]
    fn any_count_is_written_under_the_checksum_and_read_back(seq in any::<u16>(), level in any::<u8>()) {
        let sets = sets_of(&radio(), "radio");
        let encoded = sets.encode(&set_level(i128::from(seq), u64::from(level))).unwrap();
        let mut expected = seq.to_be_bytes().to_vec();
        expected.push(level);
        let crc = ccitt_false(&expected);
        expected.extend_from_slice(&crc.to_be_bytes());
        prop_assert_eq!(&encoded.payload, &expected);
        let decoded = sets.decode_command("radio_v1", &binary(&expected)).unwrap();
        prop_assert_eq!(decoded.link["seq"].clone(), RawValue::Integer(i128::from(seq)));
        prop_assert_eq!(decoded.request(), set_level(i128::from(seq), u64::from(level)));
    }

    /// A link value of any kind its field holds encodes and decodes back,
    /// and never changes which packet a payload is.
    #[test]
    fn any_link_values_round_trip_without_naming_the_packet(
        seq in any::<u16>(),
        stamp in any::<u64>(),
        nonce in any::<[u8; 2]>(),
        flag in any::<bool>(),
        tag in "[ -~]{3}",
        delta in any::<i8>(),
    ) {
        let sets = sets_of(&radio(), "radio");
        let request = CommandRequest::new("radio_v2", "radio.mark")
            .with_link("seq", RawValue::Integer(i128::from(seq)))
            .with_link("stamp", RawValue::Float(f64::from_bits(stamp)))
            .with_link("nonce", RawValue::Bytes(nonce.to_vec()))
            .with_link("flag", RawValue::Bool(flag))
            .with_link("tag", RawValue::Text(tag.clone()))
            .with_link("delta", RawValue::Integer(i128::from(delta)));
        let payload = sets.encode(&request).unwrap().payload;
        let mut expected = seq.to_be_bytes().to_vec();
        expected.push(3);
        expected.extend_from_slice(&stamp.to_be_bytes());
        expected.extend_from_slice(&nonce);
        expected.push(if flag { 0x80 } else { 0 });
        expected.extend_from_slice(tag.as_bytes());
        expected.extend_from_slice(&delta.to_be_bytes());
        prop_assert_eq!(&payload, &expected);
        let decoded = sets.decode_command("radio_v2", &binary(&payload)).unwrap();
        prop_assert_eq!(decoded.command(), "radio.mark");
        // A NaN isn't equal to itself, so the request is compared by what
        // it encodes to.
        prop_assert_eq!(sets.encode(&decoded.request()).unwrap().payload, payload);

        let mut sent = seq.to_be_bytes().to_vec();
        sent.push(2);
        let ping = sets.decode_command("radio_v2", &binary(&sent)).unwrap();
        prop_assert_eq!(ping.command(), "radio.ping");
    }
}

fn raw_value() -> impl Strategy<Value = RawValue> {
    let scalar = prop_oneof![
        any::<i64>().prop_map(|n| RawValue::Integer(i128::from(n))),
        any::<u64>().prop_map(|n| RawValue::Integer(i128::from(n) + 1)),
        any::<f64>().prop_map(RawValue::Float),
        any::<bool>().prop_map(RawValue::Bool),
        ".{0,4}".prop_map(RawValue::Text),
        proptest::collection::vec(any::<u8>(), 0..4).prop_map(RawValue::Bytes),
        Just(RawValue::Null),
    ];
    scalar.prop_recursive(2, 6, 3, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..3).prop_map(RawValue::List),
            proptest::collection::vec(("[a-z]{1,3}", inner), 0..3).prop_map(RawValue::Record),
        ]
    })
}

proptest! {
    /// Any link values, by names the family declares or not, are written
    /// or refused for what the request gives, never for the definition.
    #[test]
    fn any_link_values_are_written_or_refused_without_panicking(
        set_index in 0_usize..3,
        command in prop_oneof![Just("radio.set_level"), Just("radio.ping"), Just("radio.mark")],
        level in proptest::option::of(any::<u64>()),
        link in proptest::collection::btree_map(
            prop_oneof![
                Just("seq"), Just("stamp"), Just("nonce"), Just("flag"), Just("tag"),
                Just("delta"), Just("id"), Just("sequence")
            ],
            raw_value(),
            0..7,
        ),
    ) {
        let (family, set) = [("radio", "radio_v1"), ("radio", "radio_v2"), ("web", "web_v1")][set_index];
        let sets = sets_of(&radio(), family);
        let mut request = CommandRequest::new(set, command);
        if let Some(level) = level {
            request = request.with_argument("level", level);
        }
        for (name, value) in link {
            request = request.with_link(name, value);
        }
        if let Err(error) = sets.encode(&request) {
            prop_assert_ne!(error.code(), "invalid_layout", "{}", error);
        }
    }
}

/// radio, with a set whose MARK holds the stamp in a 32-bit float field.
fn radio_binary32() -> Json {
    let mut bundle = radio();
    bundle["sets"].as_array_mut().unwrap().push(json!({
        "name": "radio_v3", "family": "radio", "commands": [{
            "name": "MARK", "canonical": "radio.mark", "entries": [
                { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 1 },
                { "kind": "field", "name": "stamp", "type": "float", "size_bits": 32,
                  "link": "stamp" }
            ]
        }]
    }));
    bundle
}

proptest! {
    /// Whatever bits a sender's link wrote in a 32-bit float field, a NaN
    /// signaling or not, the decoded request encodes to them again
    /// (decoding.md §2.1, encoding.md §4).
    #[test]
    fn a_binary32_link_value_comes_back_as_it_was_sent(
        bits in prop_oneof![
            any::<u32>(),
            // NaNs, which random bits give one time in 256.
            (any::<bool>(), 1_u32..0x0080_0000)
                .prop_map(|(sign, fraction)| (u32::from(sign) << 31) | 0x7F80_0000 | fraction),
        ],
    ) {
        let sets = sets_of(&radio_binary32(), "radio");
        let mut sent = vec![1];
        sent.extend_from_slice(&bits.to_be_bytes());
        let decoded = sets.decode_command("radio_v3", &binary(&sent)).unwrap();
        let again = sets.encode(&decoded.request()).unwrap().payload;
        prop_assert_eq!(again, sent);
    }
}

/// Commands whose arrays hold arrays (IR 2.5): rows of values two count
/// fields give, a cube with a fixed middle level, legs of records, rows
/// running to the end, and the same in JSON.
fn grids() -> Json {
    let cell = |binary: bool| {
        if binary {
            json!({ "entries": [
                { "kind": "field", "name": "kind", "type": "uint", "size_bits": 8, "value": 7 },
                { "kind": "field", "name": "x", "type": "int", "size_bits": 16, "argument": "x" },
                { "kind": "field", "name": "y", "type": "uint", "size_bits": 8, "argument": "y" }
            ] })
        } else {
            json!({ "entries": [
                { "kind": "field", "name": "x", "type": "int", "pointer": "/x", "argument": "x" },
                { "kind": "field", "name": "y", "type": "uint", "pointer": "/y", "argument": "y" }
            ] })
        }
    };
    json!({
        "mdl_version": "2.5",
        "catalog": { "commands": {
            "lab.grid": { "arguments": [
                { "name": "cells", "type": "i64", "range": { "min": -100, "max": 100 },
                  "list": { "max": 3, "each": { "min": 1, "max": 3 } } }
            ] },
            "lab.cube": { "arguments": [
                { "name": "cube", "type": "u64", "range": { "min": 0, "max": 255 },
                  "list": { "max": 2, "each": { "min": 2, "max": 2,
                                                "each": { "min": 1, "max": 2 } } } }
            ] },
            "lab.legs": { "arguments": [
                { "name": "x", "type": "i64", "range": { "min": -100, "max": 100 },
                  "list": { "max": 2, "each": { "min": 1, "max": 3 } } },
                { "name": "y", "type": "u64", "range": { "min": 0, "max": 100 },
                  "list": { "max": 2, "each": { "min": 1, "max": 3 } } }
            ] },
            "lab.tiles": { "arguments": [
                { "name": "tiles", "type": "u64", "range": { "min": 0, "max": 255 },
                  "list": { "each": { "min": 2, "max": 2 } }, "default": [[0, 0]] }
            ] }
        } },
        "families": [
            { "name": "lab", "encoding": "binary", "byte_order": "big",
              "alias": { "kind": "fixed", "value": "A1" } },
            { "name": "web", "encoding": "json", "alias": { "kind": "fixed", "value": "W1" } }
        ],
        "sets": [
            { "name": "lab_v1", "family": "lab", "types": { "cell": cell(true) }, "commands": [
                { "name": "GRID", "canonical": "lab.grid", "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 1 },
                    { "kind": "field", "name": "rows", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "cols", "type": "uint", "size_bits": 8 },
                    { "kind": "array", "name": "cells", "count": { "kind": "field", "field": "rows" },
                      "element": { "kind": "array", "count": { "kind": "field", "field": "cols" },
                                   "element": { "kind": "scalar", "type": "int", "size_bits": 16 } },
                      "argument": "cells" }
                ] },
                { "name": "CUBE", "canonical": "lab.cube", "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 2 },
                    { "kind": "field", "name": "n", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "k", "type": "uint", "size_bits": 8 },
                    { "kind": "array", "name": "cube", "count": { "kind": "field", "field": "n" },
                      "element": { "kind": "array", "count": { "kind": "fixed", "count": 2 },
                          "element": { "kind": "array", "count": { "kind": "field", "field": "k" },
                              "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } } },
                      "argument": "cube" }
                ] },
                { "name": "LEGS", "canonical": "lab.legs", "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 3 },
                    { "kind": "field", "name": "n_legs", "type": "uint", "size_bits": 8 },
                    { "kind": "field", "name": "stops", "type": "uint", "size_bits": 8 },
                    { "kind": "array", "name": "legs", "count": { "kind": "field", "field": "n_legs" },
                      "element": { "kind": "array", "count": { "kind": "field", "field": "stops" },
                                   "element": { "kind": "struct", "name": "cell" } } }
                ] },
                { "name": "TILES", "canonical": "lab.tiles", "entries": [
                    { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 4 },
                    { "kind": "array", "name": "tiles", "count": { "kind": "remaining" },
                      "element": { "kind": "array", "count": { "kind": "fixed", "count": 2 },
                                   "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } },
                      "argument": "tiles" }
                ] }
            ] },
            { "name": "web_v1", "family": "web", "types": { "cell": cell(false) }, "commands": [
                { "name": "GRID", "canonical": "lab.grid", "entries": [
                    { "kind": "field", "name": "op", "type": "string", "pointer": "/op",
                      "value": "grid" },
                    { "kind": "array", "name": "cells", "pointer": "/cells",
                      "element": { "kind": "array", "element": { "kind": "scalar", "type": "int" } },
                      "argument": "cells" }
                ] },
                { "name": "LEGS", "canonical": "lab.legs", "entries": [
                    { "kind": "field", "name": "op", "type": "string", "pointer": "/op",
                      "value": "legs" },
                    { "kind": "array", "name": "legs", "pointer": "/legs",
                      "element": { "kind": "array", "element": { "kind": "struct", "name": "cell" } } }
                ] }
            ] }
        ]
    })
}

/// A list of lists of integers as an argument value.
fn rows<const N: usize>(rows: [&[i64]; N]) -> ArgumentValue {
    ArgumentValue::List(
        rows.iter()
            .map(|row| ArgumentValue::List(row.iter().map(|&n| ArgumentValue::Int(n)).collect()))
            .collect(),
    )
}

#[test]
fn a_list_of_lists_is_written_row_after_row() {
    let sets = sets_of(&grids(), "lab");
    let grid = |cells: ArgumentValue| {
        CommandRequest::new("lab_v1", "lab.grid").with_argument("cells", cells)
    };
    // rows, then cols, then each row's int16s.
    let encoded = sets
        .encode(&grid(rows([&[1, 2], &[3, 4], &[5, 6]])))
        .unwrap();
    assert_eq!(
        encoded.payload,
        [1, 3, 2, 0, 1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6]
    );
    assert_eq!(encoded.record.get("rows"), Some(&Value::Uint(3)));
    assert_eq!(encoded.record.get("cols"), Some(&Value::Uint(2)));
    assert_eq!(
        sets.encode(&grid(rows([&[-1]]))).unwrap().payload,
        [1, 1, 1, 0xFF, 0xFF]
    );
    // Decoding gives the rows back, and they encode to the same payload.
    let decoded = sets
        .decode_command("lab_v1", &binary(&encoded.payload))
        .unwrap();
    assert_eq!(
        arguments(&decoded),
        vec![("cells".to_string(), rows([&[1, 2], &[3, 4], &[5, 6]]))]
    );
    assert_eq!(
        sets.encode(&decoded.request()).unwrap().payload,
        encoded.payload
    );
    // No rows: cols counts nothing and holds 0, and decoding ignores it.
    let empty = sets.encode(&grid(ArgumentValue::List(Vec::new()))).unwrap();
    assert_eq!(empty.payload, [1, 0, 0]);
    let decoded = sets.decode_command("lab_v1", &binary(&[1, 0, 5])).unwrap();
    assert_eq!(
        arguments(&decoded),
        vec![("cells".to_string(), ArgumentValue::List(Vec::new()))]
    );
    // cols counts every row, so they have one length.
    let err = sets.encode(&grid(rows([&[1, 2], &[3]]))).unwrap_err();
    assert_eq!(err.code(), "bad_count");
    assert!(
        err.to_string().contains(
            "cols counts every array at its level, which hold 2 and 1 values; lists a field \
             counts have one length"
        ),
        "{err}"
    );
    // Each row has the length `each` allows, and each value its range.
    let err = sets.encode(&grid(rows([&[1, 2, 3, 4]]))).unwrap_err();
    assert_eq!(err.code(), "list_length");
    assert!(
        err.to_string()
            .contains("value 0: a list of 4 values doesn't fit: it takes 1 to 3"),
        "{err}"
    );
    assert_eq!(code(sets.encode(&grid(rows([&[1], &[]])))), "list_length");
    let err = sets.encode(&grid(rows([&[1, 200]]))).unwrap_err();
    assert_eq!(err.code(), "out_of_range");
    assert!(
        err.to_string().contains("value 0: value 1: 200 is outside"),
        "{err}"
    );
    // A list of values isn't rows.
    let flat = ArgumentValue::List(vec![ArgumentValue::Int(1)]);
    let err = sets.encode(&grid(flat)).unwrap_err();
    assert_eq!(err.code(), "wrong_type");
    assert!(err.to_string().contains("value 0: 1 isn't a list"), "{err}");
    // A payload with rows of no values: they take no bits, so decoding
    // refuses them, or finds the packet ended first.
    assert_eq!(
        decode_code(sets.decode_command("lab_v1", &binary(&[1, 2, 0, 9]))),
        "empty_element"
    );
    assert_eq!(
        decode_code(sets.decode_command("lab_v1", &binary(&[1, 2, 0]))),
        "past_end"
    );
}

#[test]
fn every_level_of_an_array_of_arrays_has_its_count() {
    let sets = sets_of(&grids(), "lab");
    let cube =
        |cube: ArgumentValue| CommandRequest::new("lab_v1", "lab.cube").with_argument("cube", cube);
    let nested = |levels: &[&[&[i64]]]| {
        ArgumentValue::List(
            levels
                .iter()
                .map(|level| {
                    ArgumentValue::List(
                        level
                            .iter()
                            .map(|row| {
                                ArgumentValue::List(
                                    row.iter().map(|&n| ArgumentValue::Uint(n as u64)).collect(),
                                )
                            })
                            .collect(),
                    )
                })
                .collect(),
        )
    };
    // n and k, then cube[i][j][l] with l fastest.
    let two = nested(&[&[&[1], &[2]], &[&[3], &[4]]]);
    let encoded = sets.encode(&cube(two.clone())).unwrap();
    assert_eq!(encoded.payload, [2, 2, 1, 1, 2, 3, 4]);
    let wide = nested(&[&[&[1, 2], &[3, 4]]]);
    assert_eq!(
        sets.encode(&cube(wide)).unwrap().payload,
        [2, 1, 2, 1, 2, 3, 4]
    );
    let decoded = sets
        .decode_command("lab_v1", &binary(&encoded.payload))
        .unwrap();
    assert_eq!(arguments(&decoded), vec![("cube".to_string(), two)]);
    // The middle level holds exactly 2, and k counts every innermost list.
    assert_eq!(code(sets.encode(&cube(nested(&[&[&[1]]])))), "list_length");
    let err = sets.encode(&cube(nested(&[&[&[1], &[2, 3]]]))).unwrap_err();
    assert_eq!(err.code(), "bad_count");
    assert!(err.to_string().contains("k counts every array"), "{err}");
}

#[test]
fn records_in_an_array_of_arrays_take_lists_of_lists_together() {
    let sets = sets_of(&grids(), "lab");
    let legs = |x: ArgumentValue, y: ArgumentValue| {
        CommandRequest::new("lab_v1", "lab.legs")
            .with_argument("x", x)
            .with_argument("y", y)
    };
    // n_legs and stops, then each record: kind 7, x as int16, y as uint8.
    let encoded = sets
        .encode(&legs(rows([&[1, -2]]), rows([&[10, 20]])))
        .unwrap();
    assert_eq!(encoded.payload, [3, 1, 2, 7, 0, 1, 10, 7, 0xFF, 0xFE, 20]);
    let decoded = sets
        .decode_command("lab_v1", &binary(&encoded.payload))
        .unwrap();
    let y = |rows: &[&[u64]]| {
        ArgumentValue::List(
            rows.iter()
                .map(|row| {
                    ArgumentValue::List(row.iter().map(|&n| ArgumentValue::Uint(n)).collect())
                })
                .collect(),
        )
    };
    assert_eq!(
        arguments(&decoded),
        vec![
            ("x".to_string(), rows([&[1, -2]])),
            ("y".to_string(), y(&[&[10, 20]])),
        ]
    );
    assert_eq!(
        sets.encode(&decoded.request()).unwrap().payload,
        encoded.payload
    );
    // The lists fill the same records, so they have one shape.
    let err = sets
        .encode(&legs(rows([&[1, 2], &[3, 4]]), rows([&[10, 20], &[30]])))
        .unwrap_err();
    assert_eq!(err.code(), "bad_count");
    assert!(
        err.to_string()
            .contains("list y has 1 value and list x 2, and lists that fill the same records"),
        "{err}"
    );
    // Every record holds its constant, named by its path.
    let err = sets
        .decode_command("lab_v1", &binary(&[3, 1, 2, 7, 0, 1, 10, 8, 0, 2, 20]))
        .unwrap_err();
    assert_eq!(err.code(), "wrong_constant");
    assert!(err.to_string().contains("legs[0][1].kind"), "{err}");
}

#[test]
fn rows_of_a_fixed_length_may_run_to_the_end() {
    let sets = sets_of(&grids(), "lab");
    let tiles = |tiles: ArgumentValue| {
        CommandRequest::new("lab_v1", "lab.tiles").with_argument("tiles", tiles)
    };
    let uint_rows = |rows: &[&[u64]]| {
        ArgumentValue::List(
            rows.iter()
                .map(|row| {
                    ArgumentValue::List(row.iter().map(|&n| ArgumentValue::Uint(n)).collect())
                })
                .collect(),
        )
    };
    let encoded = sets.encode(&tiles(uint_rows(&[&[1, 2], &[3, 4]]))).unwrap();
    assert_eq!(encoded.payload, [4, 1, 2, 3, 4]);
    let decoded = sets
        .decode_command("lab_v1", &binary(&encoded.payload))
        .unwrap();
    assert_eq!(
        arguments(&decoded),
        vec![("tiles".to_string(), uint_rows(&[&[1, 2], &[3, 4]]))]
    );
    // Left out, the list of lists is its default.
    let defaulted = sets
        .encode(&CommandRequest::new("lab_v1", "lab.tiles"))
        .unwrap();
    assert_eq!(defaulted.payload, [4, 0, 0]);
    assert_eq!(defaulted.defaulted, ["tiles"]);
}

#[test]
fn a_json_array_of_arrays_holds_lists_of_any_lengths() {
    let sets = sets_of(&grids(), "web");
    let grid = sets
        .encode(
            &CommandRequest::new("web_v1", "lab.grid")
                .with_argument("cells", rows([&[1], &[2, 3]])),
        )
        .unwrap();
    assert_eq!(grid.payload, br#"{"cells":[[1],[2,3]],"op":"grid"}"#);
    let legs = sets
        .encode(
            &CommandRequest::new("web_v1", "lab.legs")
                .with_argument("x", rows([&[1], &[2, 3]]))
                .with_argument("y", rows([&[4], &[5, 6]])),
        )
        .unwrap();
    assert_eq!(
        legs.payload,
        br#"{"legs":[[{"x":1,"y":4}],[{"x":2,"y":5},{"x":3,"y":6}]],"op":"legs"}"#
    );
    let message = Message::new(Payload::Json(&legs.payload), Timestamp::UNIX_EPOCH);
    let decoded = sets.decode_command("web_v1", &message).unwrap();
    assert_eq!(
        sets.encode(&decoded.request()).unwrap().payload,
        legs.payload
    );
    // Still each list within `each`, and lists that fill records together
    // of one shape.
    assert_eq!(
        code(sets.encode(
            &CommandRequest::new("web_v1", "lab.grid").with_argument("cells", rows([&[1], &[]]))
        )),
        "list_length"
    );
    assert_eq!(
        code(
            sets.encode(
                &CommandRequest::new("web_v1", "lab.legs")
                    .with_argument("x", rows([&[1], &[2, 3]]))
                    .with_argument("y", rows([&[4], &[5]]))
            )
        ),
        "bad_count"
    );
}

/// Writes to named on-board variables: a header, a value, and the
/// variable's name running to the end, which alone tells the commands
/// apart (`spec/encoding.md` §7.2). One name is a prefix of another, and
/// one is empty.
fn writer() -> Json {
    let packet = |name: &str, canonical: &str, argument: &str, variable: &str| {
        json!({ "name": name, "canonical": canonical, "entries": [
            { "kind": "field", "name": "sync", "type": "uint", "size_bits": 16, "value": 60304 },
            { "kind": "field", "name": "opcode", "type": "uint", "size_bits": 8, "value": 1 },
            { "kind": "field", "name": "value", "type": "uint", "size_bits": 64,
              "argument": argument },
            { "kind": "field", "name": "variable", "type": "string", "text": "ascii",
              "length": { "kind": "remaining" }, "value": variable }
        ] })
    };
    json!({
        "mdl_version": "2.0",
        "catalog": { "commands": {
            "adcs.set_rate": { "arguments": [{ "name": "rate", "type": "u64" }] },
            "adcs.set_rate_limit": { "arguments": [{ "name": "limit", "type": "u64" }] },
            "adcs.set_default": { "arguments": [{ "name": "value", "type": "u64" }] }
        } },
        "families": [{ "name": "writer", "encoding": "binary", "byte_order": "little",
                       "alias": { "kind": "fixed", "value": "W1" } }],
        "sets": [{ "name": "writer_v1", "family": "writer", "commands": [
            packet("SET_RATE", "adcs.set_rate", "rate", "rate"),
            packet("SET_RATE_LIMIT", "adcs.set_rate_limit", "limit", "rate_limit"),
            packet("SET_DEFAULT", "adcs.set_default", "value", "")
        ] }]
    })
}

#[test]
fn commands_are_told_apart_by_the_name_that_ends_them() {
    let sets = sets_of(&writer(), "writer");
    let header = |value: u8| {
        let mut payload = vec![0x90, 0xEB, 1, value];
        payload.extend([0; 7]);
        payload
    };
    let with = |value: u8, name: &[u8]| [header(value), name.to_vec()].concat();
    let rate = sets
        .encode(&CommandRequest::new("writer_v1", "adcs.set_rate").with_argument("rate", 5_u64))
        .unwrap();
    assert_eq!(rate.payload, with(5, b"rate"));
    let limit = sets
        .encode(
            &CommandRequest::new("writer_v1", "adcs.set_rate_limit").with_argument("limit", 9_u64),
        )
        .unwrap();
    assert_eq!(limit.payload, with(9, b"rate_limit"));
    let default = sets
        .encode(&CommandRequest::new("writer_v1", "adcs.set_default").with_argument("value", 2_u64))
        .unwrap();
    assert_eq!(default.payload, header(2));
    // Each name decodes as its command, its whole ending compared: a
    // prefix of a name is no name, and neither is a name with more after
    // it.
    for (payload, command) in [
        (with(5, b"rate"), "adcs.set_rate"),
        (with(9, b"rate_limit"), "adcs.set_rate_limit"),
        (header(2), "adcs.set_default"),
    ] {
        let decoded = sets.decode_command("writer_v1", &binary(&payload)).unwrap();
        assert_eq!(decoded.command(), command);
        assert_eq!(sets.encode(&decoded.request()).unwrap().payload, payload);
    }
    for ending in [&b"rat"[..], b"rate_", b"ratex", b"rate_limit2", b"RATE"] {
        assert_eq!(
            decode_code(sets.decode_command("writer_v1", &binary(&with(5, ending)))),
            "no_packet",
            "{}",
            String::from_utf8_lossy(ending)
        );
    }
    // A payload ending before the names' position has none of them.
    assert_eq!(
        decode_code(sets.decode_command("writer_v1", &binary(&header(5)[..8]))),
        "no_packet"
    );
}

/// CRC-16/CCITT-FALSE, bit by bit: the test's own, checked against the
/// catalogue's check value.
fn ccitt(bytes: &[u8]) -> u16 {
    let mut register = 0xFFFF_u16;
    for byte in bytes {
        register ^= u16::from(*byte) << 8;
        for _ in 0..8 {
            register = if register & 0x8000 != 0 {
                (register << 1) ^ 0x1021
            } else {
                register << 1
            };
        }
    }
    register
}

/// [`writer`], each packet ending in a CRC after its name (IR 2.5).
fn writer_with_crc() -> Json {
    let mut bundle = writer();
    bundle["mdl_version"] = json!("2.5");
    for packet in bundle["sets"][0]["commands"].as_array_mut().unwrap() {
        packet["entries"].as_array_mut().unwrap().push(json!({
            "kind": "checksum", "name": "crc",
            "algorithm": { "kind": "crc", "width": 16, "poly": 4129, "init": 65535,
                           "reflect_in": false, "reflect_out": false, "xor_out": 0 } }));
    }
    bundle
}

#[test]
fn a_name_that_ends_a_command_can_have_a_checksum_after_it() {
    assert_eq!(ccitt(b"123456789"), 0x29B1);
    let sets = sets_of(&writer_with_crc(), "writer");
    let header = |value: u8| {
        let mut payload = vec![0x90, 0xEB, 1, value];
        payload.extend([0; 7]);
        payload
    };
    // The CRC covers everything before it, in the family's byte order.
    let with = |value: u8, name: &[u8]| {
        let body = [header(value), name.to_vec()].concat();
        let crc = ccitt(&body).to_le_bytes();
        [body, crc.to_vec()].concat()
    };
    for (command, argument, value, name) in [
        ("adcs.set_rate", "rate", 5, &b"rate"[..]),
        ("adcs.set_rate_limit", "limit", 9, b"rate_limit"),
        ("adcs.set_default", "value", 2, b""),
    ] {
        let request =
            CommandRequest::new("writer_v1", command).with_argument(argument, u64::from(value));
        let payload = with(value, name);
        assert_eq!(sets.encode(&request).unwrap().payload, payload, "{command}");
        let decoded = sets.decode_command("writer_v1", &binary(&payload)).unwrap();
        assert_eq!(decoded.command(), command);
        assert_eq!(sets.encode(&decoded.request()).unwrap().payload, payload);
    }
    // The name is compared up to the CRC: other endings, with a CRC that
    // fits them, are no command's.
    for ending in [&b"rat"[..], b"rate_", b"ratex", b"rate_limit2", b"RATE"] {
        assert_eq!(
            decode_code(sets.decode_command("writer_v1", &binary(&with(5, ending)))),
            "no_packet",
            "{}",
            String::from_utf8_lossy(ending)
        );
    }
    // Told apart by its name, a command with a wrong CRC is a bad checksum.
    let mut damaged = with(5, b"rate");
    let last = damaged.len() - 1;
    damaged[last] ^= 0x01;
    assert_eq!(
        decode_code(sets.decode_command("writer_v1", &binary(&damaged))),
        "bad_checksum"
    );
    // Without room for the name's position and the CRC, there's no name.
    for short in [header(2), header(2)[..10].to_vec()] {
        assert_eq!(
            decode_code(sets.decode_command("writer_v1", &binary(&short))),
            "no_packet"
        );
    }

    // The set states 2.5, and a reader refuses less, at the CRC; so does a
    // bundle. The same set without the CRCs needs only 2.0.
    let artifacts = artifacts_of(&writer_with_crc());
    let set = &artifacts.sets["writer_v1"].canonical;
    assert!(set.contains("\"mdl_version\":\"2.5\""), "{set}");
    let less = read_artifact(set.replace("\"2.5\"", "\"2.4\"").as_bytes()).unwrap_err();
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/set/commands/0/entries/4")
    );
    let mut older = writer_with_crc();
    older["mdl_version"] = json!("2.4");
    let refused = read_bundle(older.to_string().as_bytes()).unwrap_err();
    assert_eq!(
        (refused.code(), refused.path()),
        ("feature_version", "/sets/0/commands/0/entries/4")
    );
    let plain = artifacts_of(&writer());
    assert!(
        plain.sets["writer_v1"]
            .canonical
            .contains("\"mdl_version\":\"2.0\"")
    );
}

/// Command packets with a length (IR 2.5): a field that holds it, an exact
/// one, an at_least one, and an exact one ending in what runs to the end.
fn lengths() -> Json {
    let op = |value: u32| json!({ "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": value });
    let byte =
        |name: &str| json!({ "kind": "field", "name": name, "type": "uint", "size_bits": 8 });
    let level = json!({ "kind": "field", "name": "level", "type": "uint", "size_bits": 8,
                        "argument": "level" });
    let level_argument = json!([{ "name": "level", "type": "u64",
                                  "range": { "min": 0, "max": 255 } }]);
    json!({
        "mdl_version": "2.5",
        "catalog": { "commands": {
            "lab.send": { "arguments": [{ "name": "data", "type": "bytes" }] },
            "lab.pad": { "arguments": level_argument.clone() },
            "lab.grow": { "arguments": level_argument },
            "lab.name": { "arguments": [{ "name": "name", "type": "str" }] }
        } },
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "lab-1" } }],
        "sets": [{ "name": "lab_v1", "family": "lab", "commands": [
            { "name": "SEND", "canonical": "lab.send",
              "length": { "kind": "field", "field": "len", "multiply": 2, "add": 3 },
              "entries": [
                  op(1),
                  byte("len"),
                  { "kind": "field", "name": "data", "type": "bytes", "argument": "data",
                    "length": { "kind": "remaining" } },
                  { "kind": "checksum", "name": "sum", "algorithm": { "kind": "sum", "width": 8 } }
              ] },
            { "name": "PAD", "canonical": "lab.pad", "length": { "kind": "exact", "bytes": 4 },
              "entries": [op(2), level.clone()] },
            { "name": "GROW", "canonical": "lab.grow",
              "length": { "kind": "at_least", "bytes": 5 },
              "entries": [op(3), level] },
            { "name": "NAME", "canonical": "lab.name", "length": { "kind": "exact", "bytes": 6 },
              "entries": [
                  op(4),
                  { "kind": "field", "name": "name", "type": "string", "text": "ascii",
                    "argument": "name", "length": { "kind": "remaining" } }
              ] }
        ] }]
    })
}

#[test]
fn a_command_packet_holds_its_length_in_a_field() {
    let sets = sets_of(&lengths(), "lab");
    let send = |data: &[u8]| {
        sets.encode(&CommandRequest::new("lab_v1", "lab.send").with_argument("data", data))
    };
    // 5 bytes: len holds (5 - 3) / 2, and the checksum after it covers it:
    // 1 + 1 + 0xAA + 0xBB is 0x167.
    let encoded = send(&[0xAA, 0xBB]).unwrap();
    assert_eq!(encoded.payload, [1, 1, 0xAA, 0xBB, 0x67]);
    assert_eq!(
        shown(&encoded.record)[1],
        ("len".to_string(), Value::Uint(1))
    );
    // 4 bytes give no whole number.
    let err = send(&[0xAA]).unwrap_err();
    assert_eq!(err.code(), "bad_length");
    assert_eq!(
        err.to_string(),
        "command packet SEND, len: a packet of 4 bytes doesn't fit: len holds (length - 3) / \
         2, which must be a whole number of at least 0"
    );
    // A field too narrow for the length: (515 - 3) / 2 is 256.
    let err = send(&[0; 512]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "command packet SEND, len: a packet of 515 bytes doesn't fit: len holds 0 to 255"
    );
    // Decoding reads the length first, and only the packet: bytes past it
    // are no part of what runs to the end.
    let decoded = sets
        .decode_command("lab_v1", &binary(&[1, 1, 0xAA, 0xBB, 0x67, 0x99]))
        .unwrap();
    assert_eq!(
        arguments(&decoded),
        [("data".to_string(), ArgumentValue::Bytes(vec![0xAA, 0xBB]))]
    );
    assert_eq!(
        decode_code(sets.decode_command("lab_v1", &binary(&[1, 2, 0xAA, 0xBB, 0x67]))),
        "too_short"
    );
    assert_eq!(
        decode_code(sets.decode_command("lab_v1", &binary(&[1]))),
        "past_end"
    );
}

#[test]
fn a_command_packet_is_extended_to_its_length() {
    let sets = sets_of(&lengths(), "lab");
    let level = |command: &str, level: u64| {
        sets.encode(&CommandRequest::new("lab_v1", command).with_argument("level", level))
    };
    assert_eq!(level("lab.pad", 9).unwrap().payload, [2, 9, 0, 0]);
    assert_eq!(level("lab.grow", 9).unwrap().payload, [3, 9, 0, 0, 0]);
    // What runs to the end fills an exact length exactly.
    let name = |name: &str| {
        sets.encode(&CommandRequest::new("lab_v1", "lab.name").with_argument("name", name))
    };
    assert_eq!(name("HELLO").unwrap().payload, b"\x04HELLO");
    assert_eq!(
        name("HI").unwrap_err().to_string(),
        "command packet NAME, name: a value of 2 bytes doesn't fit: it takes the rest of the \
         packet, which is 5 bytes from its start here"
    );
    assert_eq!(
        name("HELLO!").unwrap_err().to_string(),
        "command packet NAME, name: a value of 6 bytes doesn't fit: it takes the rest of the \
         packet, which is 5 bytes from its start here"
    );
    // Decoding refuses a payload shorter than the length, and reads only
    // its first bytes.
    assert_eq!(
        decode_code(sets.decode_command("lab_v1", &binary(&[2, 9]))),
        "too_short"
    );
    let decoded = sets
        .decode_command("lab_v1", &binary(b"\x04HELLO, more"))
        .unwrap();
    assert_eq!(
        arguments(&decoded),
        [("name".to_string(), ArgumentValue::from("HELLO"))]
    );
}

#[test]
fn a_name_that_runs_to_the_end_ends_at_the_packets_length() {
    let name = |text: &str| {
        json!({ "kind": "field", "name": "name", "type": "string", "text": "ascii",
                "length": { "kind": "remaining" }, "value": text })
    };
    let len = json!({ "kind": "field", "name": "len", "type": "uint", "size_bits": 8 });
    let bundle = json!({
        "mdl_version": "2.5",
        "catalog": { "commands": { "lab.reset": {}, "lab.rate": {} } },
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "lab-1" } }],
        "sets": [{ "name": "lab_v1", "family": "lab", "commands": [
            { "name": "RESET", "canonical": "lab.reset",
              "length": { "kind": "field", "field": "len" },
              "entries": [len.clone(), name("RESET")] },
            { "name": "RATE", "canonical": "lab.rate",
              "length": { "kind": "field", "field": "len" },
              "entries": [len, name("RATE")] }
        ] }]
    });
    let sets = sets_of(&bundle, "lab");
    let encoded = sets
        .encode(&CommandRequest::new("lab_v1", "lab.reset"))
        .unwrap();
    assert_eq!(encoded.payload, b"\x06RESET");
    let command = |payload: &[u8]| {
        sets.decode_command("lab_v1", &binary(payload))
            .map(|decoded| decoded.command().to_string())
    };
    assert_eq!(command(b"\x06RESET").unwrap(), "lab.reset");
    assert_eq!(command(b"\x06RESET\0\0").unwrap(), "lab.reset");
    assert_eq!(command(b"\x05RATE").unwrap(), "lab.rate");
    // A length past the payload's end leaves no name to read.
    assert_eq!(decode_code(command(b"\x09RESET")), "no_packet");
}

/// The fixture with a command of two times (IR 2.6): obc.exec_at's `at`,
/// which vendor_x writes as a CCSDS time code and vendor_j as text, and
/// `soon`, which vendor_x writes as milliseconds from 2026 and vendor_j as
/// float seconds. And a binary family `clock` whose packet holds obc.time.
fn timed() -> Json {
    let mut bundle = fixture();
    bundle["catalog"]["params"]["obc.time"] = json!({ "type": "time" });
    bundle["catalog"]["commands"]["obc.exec_at"] = json!({
        "arguments": [
            { "name": "at", "type": "time" },
            { "name": "soon", "type": "time", "default": "2026-01-01T00:00:01Z" }
        ]
    });
    let from_2026 = |unit: &str| json!({ "kind": "time", "epoch": "2026-01-01T00:00:00Z", "scale": "utc", "unit": unit });
    let cuc = json!({ "kind": "time", "epoch": "1958-01-01T00:00:00Z", "scale": "tai",
                      "unit": "s", "fraction_bits": 16 });
    bundle["sets"][0]["commands"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "name": "EXEC_AT", "canonical": "obc.exec_at", "metadata": { "apid": 300 },
            "entries": [
                { "kind": "field", "name": "opcode", "type": "uint", "size_bits": 8,
                  "value": 27 },
                { "kind": "field", "name": "at", "type": "uint", "size_bits": 48,
                  "conversion": cuc.clone(), "argument": "at" },
                { "kind": "field", "name": "soon", "type": "int", "size_bits": 32,
                  "conversion": from_2026("ms"), "argument": "soon" }
            ]
        }));
    bundle["sets"][1]["commands"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "name": "EXEC_AT", "canonical": "obc.exec_at",
            "entries": [
                { "kind": "field", "name": "op", "type": "string", "pointer": "/op",
                  "value": "exec_at" },
                { "kind": "field", "name": "at", "type": "string", "pointer": "/args/at",
                  "conversion": { "kind": "time" }, "argument": "at" },
                { "kind": "field", "name": "soon", "type": "float", "pointer": "/args/soon",
                  "conversion": from_2026("s"), "argument": "soon" }
            ]
        }));
    bundle["families"].as_array_mut().unwrap().push(json!({
        "name": "clock", "encoding": "binary", "byte_order": "big",
        "alias": { "kind": "fixed", "value": "c" }
    }));
    bundle["sets"].as_array_mut().unwrap().push(json!({
        "name": "clock_v1", "family": "clock", "packets": [{
            "name": "T",
            "entries": [{ "kind": "field", "name": "cuc", "type": "uint", "size_bits": 48,
                          "conversion": cuc, "canonical": "obc.time" }]
        }]
    }));
    bundle
}

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn exec_at(set: &str, when: &str) -> CommandRequest {
    CommandRequest::new(set, "obc.exec_at").with_argument("at", at(when))
}

/// 2000-01-01T00:00:00Z as seconds of TAI from 1958: 15,340 days and the
/// 32 leap seconds TAI had gained by then.
const SECONDS_TO_2000: u64 = 15_340 * 86_400 + 32;

#[test]
fn a_time_argument_is_written_as_its_count_or_its_text() {
    let bundle = timed();
    let vendor_x = sets_of(&bundle, "vendor_x");
    let encoded = vendor_x
        .encode(&exec_at("vendor_x_v2", "2000-01-01T00:00:00.25Z"))
        .unwrap();
    let cuc = (SECONDS_TO_2000 << 16) + 0x4000;
    let mut expected = vec![27];
    expected.extend_from_slice(&cuc.to_be_bytes()[2..]);
    expected.extend_from_slice(&1000_i32.to_be_bytes());
    assert_eq!(encoded.payload, expected);
    assert_eq!(encoded.defaulted, ["soon"]);
    // Decoding the command gives the instants back.
    let decoded = vendor_x
        .decode_command("vendor_x_v2", &framed(&encoded.payload))
        .unwrap();
    assert_eq!(
        arguments(&decoded),
        [
            (
                "at".to_string(),
                ArgumentValue::Time(at("2000-01-01T00:00:00.25Z"))
            ),
            (
                "soon".to_string(),
                ArgumentValue::Time(at("2026-01-01T00:00:01Z"))
            ),
        ]
    );
    // In JSON, text in MDL's one spelling and float seconds.
    let vendor_j = sets_of(&bundle, "vendor_j");
    let encoded = vendor_j
        .encode(
            &exec_at("vendor_j_v1", "2000-01-01T00:00:00.25Z")
                .with_argument("soon", at("2026-01-01T00:00:00.5Z")),
        )
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&encoded.payload),
        r#"{"args":{"at":"2000-01-01T00:00:00.25Z","soon":0.5},"op":"exec_at"}"#
    );
}

#[test]
fn a_time_argument_rounds_to_the_nearest_count() {
    let sets = sets_of(&timed(), "vendor_x");
    let soon = |when: &str| {
        let encoded = sets
            .encode(&exec_at("vendor_x_v2", "2000-01-01T00:00:00Z").with_argument("soon", at(when)))
            .unwrap();
        i32::from_be_bytes(encoded.payload[7..11].try_into().unwrap())
    };
    assert_eq!(soon("2026-01-01T00:00:00.0005Z"), 1);
    assert_eq!(soon("2026-01-01T00:00:00.000499999Z"), 0);
    assert_eq!(soon("2025-12-31T23:59:59.9995Z"), -1);
    assert_eq!(soon("2025-12-31T23:59:59.999500001Z"), 0);
}

#[test]
fn a_time_argument_is_an_instant_its_field_holds() {
    let sets = sets_of(&timed(), "vendor_x");
    // 32 bits of seconds from 1958 end in 2094.
    let late = sets.encode(&exec_at("vendor_x_v2", "2100-01-01T00:00:00Z"));
    assert_eq!(code(late), "raw_range");
    let text = CommandRequest::new("vendor_x_v2", "obc.exec_at")
        .with_argument("at", "2000-01-01T00:00:00Z");
    let wrong = sets.encode(&text).unwrap_err();
    assert_eq!(wrong.code(), "wrong_type");
    assert_eq!(
        wrong.to_string(),
        "command obc.exec_at, argument at: \"2000-01-01T00:00:00Z\" isn't an instant"
    );
}

/// A command whose time is no instant is refused, whichever way it's
/// written: text that isn't RFC 3339, or a count past year 9999.
#[test]
fn a_decoded_commands_time_is_an_instant() {
    let sets = sets_of(&timed(), "vendor_j");
    let decode = |at: &str, soon: &str| {
        let text = format!(r#"{{"args":{{"at":"{at}","soon":{soon}}},"op":"exec_at"}}"#);
        let message = Message::new(Payload::Json(text.as_bytes()), Timestamp::UNIX_EPOCH);
        match sets.decode_command("vendor_j_v1", &message) {
            Ok(_) => ("ok", String::new()),
            Err(error) => (error.code(), error.to_string()),
        }
    };
    assert_eq!(decode("2026-06-01T14:00:00+02:00", "0.5").0, "ok");
    assert_eq!(
        decode("noon", "0.5"),
        (
            "out_of_range",
            "command obc.exec_at, argument at: \"noon\" is outside its range, an instant in \
             years 0001 to 9999"
                .to_string()
        )
    );
    assert_eq!(decode("2026-06-01T12:00:00Z", "1e25").0, "out_of_range");
}

#[test]
fn a_time_param_is_encoded_as_telemetry() {
    let sets = sets_of(&timed(), "clock");
    let request = TelemetryRequest::new("clock_v1", "T", NativeId::from_text("c")).with_param(
        "obc.time",
        crate::decode::SampleValue::Time(at("2000-01-01T00:00:00.25Z")),
    );
    let encoded = sets.encode_telemetry(&request).unwrap();
    let cuc = (SECONDS_TO_2000 << 16) + 0x4000;
    assert_eq!(encoded.payload, cuc.to_be_bytes()[2..]);
    let number = TelemetryRequest::new("clock_v1", "T", NativeId::from_text("c"))
        .with_param("obc.time", crate::decode::SampleValue::U64(1));
    assert_eq!(
        sets.encode_telemetry(&number).unwrap_err().code(),
        "wrong_type"
    );
}

/// A command packet's metadata is what metadata reads: the IR writes an
/// integer past ±(2^53 - 1) as a string, which is that integer
/// (`spec/api.md` §1), so the link frames the payload with it as one; text
/// is text.
/// A bytes constant (IR 2.6) writes its bytes, tells command packets
/// apart when decoding, and a payload holding other bytes there is no
/// packet of the set.
#[test]
fn a_bytes_constant_writes_and_tells_apart() {
    let opcode = |hex: &str| {
        json!([
            { "kind": "field", "name": "op", "type": "bytes",
              "length": { "kind": "fixed", "bytes": 3 }, "value": hex },
            { "kind": "field", "name": "n", "type": "uint", "size_bits": 8, "value": 9 }
        ])
    };
    let bundle = json!({
        "mdl_version": "2.6",
        "catalog": { "commands": { "lab.ping": {}, "lab.reset": {} } },
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "lab-1" } }],
        "sets": [{ "name": "lab_v1", "family": "lab", "commands": [
            { "name": "PING", "canonical": "lab.ping", "entries": opcode("a1b2c3") },
            { "name": "RESET", "canonical": "lab.reset", "entries": opcode("a1b2c4") }
        ] }]
    });
    let sets = sets_of(&bundle, "lab");
    for (command, payload) in [
        ("lab.ping", [0xa1, 0xb2, 0xc3, 9]),
        ("lab.reset", [0xa1, 0xb2, 0xc4, 9]),
    ] {
        let encoded = sets
            .encode(&CommandRequest::new("lab_v1", command))
            .unwrap();
        assert_eq!(encoded.payload, payload, "{command}");
        let decoded = sets
            .decode_command("lab_v1", &binary(&encoded.payload))
            .unwrap();
        assert_eq!(decoded.packet.canonical, command);
    }
    let unknown = sets.decode_command("lab_v1", &binary(&[0xa1, 0xb2, 0xc5, 9]));
    assert_eq!(unknown.err().map(|error| error.code()), Some("no_packet"));
}

#[test]
fn a_command_metadata_integer_past_2_53_is_an_integer() {
    let opcode = |value: u64| json!([{ "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": value }]);
    let bundle = json!({
        "mdl_version": "2.3",
        "catalog": { "commands": {
            "lab.small": {}, "lab.wide": {}, "lab.low": {}, "lab.high": {}, "lab.past": {},
            "lab.text": {}
        } },
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "lab-1" }, "metadata": ["apid"] }],
        "sets": [{ "name": "lab_v1", "family": "lab", "commands": [
            { "name": "SMALL", "canonical": "lab.small", "metadata": { "apid": 7 },
              "entries": opcode(1) },
            { "name": "WIDE", "canonical": "lab.wide", "metadata": { "apid": "9007199254740992" },
              "entries": opcode(2) },
            { "name": "LOW", "canonical": "lab.low",
              "metadata": { "apid": "-9223372036854775808" }, "entries": opcode(3) },
            { "name": "HIGH", "canonical": "lab.high",
              "metadata": { "apid": "18446744073709551615" }, "entries": opcode(4) },
            { "name": "PAST", "canonical": "lab.past",
              "metadata": { "apid": "18446744073709551616" }, "entries": opcode(5) },
            { "name": "TEXT", "canonical": "lab.text", "metadata": { "apid": "HK" },
              "entries": opcode(6) }
        ] }]
    });
    let sets = sets_of(&bundle, "lab");
    for (command, framed) in [
        ("lab.small", MetaValue::Int(7)),
        ("lab.wide", MetaValue::Int(1 << 53)),
        ("lab.low", MetaValue::Int(i64::MIN)),
        ("lab.high", MetaValue::Uint(u64::MAX)),
        ("lab.past", MetaValue::Text("18446744073709551616")),
        ("lab.text", MetaValue::Text("HK")),
    ] {
        let encoded = sets
            .encode(&CommandRequest::new("lab_v1", command))
            .unwrap();
        assert_eq!(encoded.metadata(), [("apid", framed)], "{command}");
        // Framed so, it decodes back as the same command.
        let metadata = encoded.metadata();
        let message = binary(&encoded.payload).with_metadata(&metadata);
        let decoded = sets.decode_command("lab_v1", &message).unwrap();
        assert_eq!(decoded.packet.canonical, command);
    }
}
