//! A family whose bits are numbered from each byte's least significant
//! (`bit_order`, IR 2.6), and `align` entries, end to end: a message and a
//! command worked out by hand, decoded and encoded. The little-endian
//! values run on from one byte into the next, so each two bytes below are
//! one little-endian integer with the fields stacked from its bottom.

#[path = "common/artifacts.rs"]
mod artifacts;

use std::collections::BTreeSet;

use mdl::bindings::Bindings;
use mdl::decode::{Decoded, EventTime};
use mdl::encode::{ArgumentValue, CommandRequest, RawValue, TelemetryRequest};
use mdl::message::{Message, Payload};
use mdl::read::read_bundle_value;
use mdl::route::FamilySets;
use mdl::time::Timestamp;
use mdl::validate::validate;
use mdl_testkit::layout::{Raw, bits_validation};
use proptest::prelude::*;
use serde_json::{Value as Json, json};

fn uint(name: &str, bits: u32) -> Json {
    json!({ "kind": "field", "name": name, "type": "uint", "size_bits": bits })
}

fn bool(name: &str) -> Json {
    json!({ "kind": "field", "name": name, "type": "bool", "size_bits": 1 })
}

fn with(mut entry: Json, keys: Json) -> Json {
    for (key, value) in keys.as_object().unwrap() {
        entry[key] = value.clone();
    }
    entry
}

fn align() -> Json {
    json!({ "kind": "align" })
}

/// A little-endian family whose alias is 12 bits from bit 3, in two bytes.
fn packed() -> FamilySets {
    let bundle = json!({
        "mdl_version": "2.6",
        "catalog": {
            "params": {},
            "commands": { "run.steps": { "arguments": [
                { "name": "on", "type": "bool", "list": { "max": 7 } },
                { "name": "level", "type": "u64", "list": { "max": 7 },
                  "range": { "min": 0, "max": 15 } },
                { "name": "last", "type": "bool" }
            ] } }
        },
        "families": [{
            "name": "packed", "encoding": "binary", "byte_order": "little",
            "bit_order": "lsb_first", "link": ["seq"],
            "alias": { "kind": "bits", "offset_bits": 3, "size_bits": 12 }
        }],
        "sets": [{
            "name": "packed_v1", "family": "packed",
            "time": { "kind": "cuc", "offset_bits": 16, "coarse_bytes": 4, "fine_bytes": 0,
                      "epoch": "2026-01-01T00:00:00Z", "scale": "utc" },
            "types": { "step": { "entries": [
                with(bool("on"), json!({ "argument": "on" })),
                with(uint("level", 4), json!({ "argument": "level" })),
                align()
            ] } },
            "packets": [
                { "name": "RUNS", "identify": { "kind": 5 }, "entries": [
                    uint("kind", 3),
                    uint("node", 12),
                    bool("fast"),
                    with(uint("seconds", 32), json!({ "byte_order": "big" })),
                    uint("n", 3),
                    { "kind": "array", "name": "runs",
                      "count": { "kind": "field", "field": "n" },
                      "element": { "kind": "scalar", "type": "uint", "size_bits": 3 } },
                    align(),
                    { "kind": "checksum", "name": "sum", "algorithm": { "kind": "sum", "width": 16 } }
                ] },
                // `mark` is the top three bits of the third byte. `late`
                // leaves what follows at bit 64 whether it's there or not.
                { "name": "GAP", "identify": { "kind": 2 }, "entries": [
                    uint("kind", 3),
                    with(uint("mark", 3), json!({ "offset_bits": 21 })),
                    with(uint("late", 4), json!({ "offset_bits": 64, "when":
                        { "kind": "compare", "field": "kind", "op": "eq", "value": 1 } })),
                    align()
                ] }
            ],
            "commands": [{
                "name": "STEPS", "canonical": "run.steps",
                "length": { "kind": "field", "field": "size" },
                "entries": [
                    with(uint("op", 4), json!({ "value": 9 })),
                    with(uint("seq", 12), json!({ "link": "seq" })),
                    uint("size", 8),
                    uint("count", 3),
                    align(),
                    { "kind": "array", "name": "steps",
                      "count": { "kind": "field", "field": "count" },
                      "element": { "kind": "struct", "name": "step" } },
                    with(bool("last"), json!({ "argument": "last" })),
                    align(),
                    { "kind": "checksum", "name": "parity", "algorithm": { "kind": "xor" } }
                ]
            }]
        }]
    });
    artifacts::load(&bundle, "packed", &[]).unwrap()
}

/// A key may run on from one byte into the next: `code` is the low twelve
/// bits of the first two bytes, little-endian, and the payload's 0x0321 is
/// 801. Read from the most significant bit, it would be 0x210.
#[test]
fn an_identify_key_runs_on_into_the_next_byte() {
    let coded = |name: &str, code: u32| {
        json!({ "name": name, "identify": { "code": code },
                "entries": [uint("code", 12), uint("level", 4)] })
    };
    let bundle = json!({
        "mdl_version": "2.6",
        "catalog": {},
        "families": [{
            "name": "packed", "encoding": "binary", "byte_order": "little",
            "bit_order": "lsb_first",
            "alias": { "kind": "bits", "offset_bits": 12, "size_bits": 4 }
        }],
        "sets": [{ "name": "packed_v1", "family": "packed",
                   "packets": [coded("P", 801), coded("Q", 0x210)] }]
    });
    let sets = artifacts::load(&bundle, "packed", &[]).unwrap();
    assert_eq!(decode(&sets, &[0x21, 0x03]).unwrap().packet.name, "P");
}

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn decode<'s>(sets: &'s FamilySets, payload: &[u8]) -> Result<Decoded<'s>, String> {
    let message = Message::new(Payload::Binary(payload), at("2026-06-01T00:00:00Z"));
    // The assets whose ids the messages below hold.
    let rows: String = [0, 0xABC]
        .map(|id| {
            format!(
                "[[binding]]\nfamily = \"packed\"\nnative_id = {id}\nasset = \"A{id}\"\n\
             set = \"packed_v1\"\neffective_from = \"2026-01-01T00:00:00Z\"\n"
            )
        })
        .concat();
    let assets = Bindings::from_toml(&format!("mdl_version = \"2.0\"\n{rows}")).unwrap();
    sets.decode(&message, &assets)
        .map_err(|error| error.to_string())
}

/// `kind` 5 in bits 0 to 2, `node` 0xABC in 3 to 14, `fast` in 15:
/// 0x8000 + (0xABC << 3) + 5 = 0xD5E5. Then 42 s, big-endian. Then `n` 3
/// and three runs of three bits each, 3 + (1 << 3) + (6 << 6) + (4 << 9) =
/// 0x098B, whose top four bits the align skips. The bytes before the
/// checksum add up to 0x0278.
const RUNS: [u8; 10] = [0xE5, 0xD5, 0, 0, 0, 42, 0x8B, 0x09, 0x78, 0x02];

#[test]
fn a_message_reads_from_each_bytes_least_significant_bit() {
    let sets = packed();
    let decoded = decode(&sets, &RUNS).unwrap();
    assert_eq!(decoded.packet.name, "RUNS");
    assert_eq!(decoded.route.native_id.to_string(), "2748");
    assert_eq!(
        decoded.event_time,
        EventTime::At(at("2026-01-01T00:00:42Z"))
    );
    let record: Vec<(String, Raw)> = artifacts::record(&decoded.record);
    let named = |name: &str, value| (name.to_string(), value);
    assert_eq!(
        record,
        [
            named("kind", Raw::Uint(5)),
            named("node", Raw::Uint(0xABC)),
            named("fast", Raw::Bool(true)),
            named("seconds", Raw::Uint(42)),
            named("n", Raw::Uint(3)),
            named(
                "runs",
                Raw::Array(vec![Raw::Uint(1), Raw::Uint(6), Raw::Uint(4)])
            ),
            named("sum", Raw::Uint(0x0278)),
        ]
    );
}

#[test]
fn a_message_is_written_from_each_bytes_least_significant_bit() {
    let sets = packed();
    let runs = [1, 6, 4].map(RawValue::Integer).to_vec();
    // The native id gives `node` and the event time `seconds`, each in the
    // bits a field holds; `kind` is the packet's, and `n` the runs' count.
    let request = TelemetryRequest::new("packed_v1", "RUNS", 0xABC_u64)
        .with_raw("fast", RawValue::Bool(true))
        .with_raw("runs", RawValue::List(runs))
        .with_at(at("2026-01-01T00:00:42Z"));
    let encoded = sets.encode_telemetry(&request).unwrap();
    assert_eq!(encoded.payload, RUNS);
}

/// An entry's own offset counts bits as those in sequence do; and an align
/// skips nothing on a byte, so a payload can end at one, but not before it.
#[test]
fn an_offset_counts_from_each_bytes_least_significant_bit() {
    let sets = packed();
    let whole = [0x02, 0, 0xA0, 0, 0, 0, 0, 0];
    let decoded = decode(&sets, &whole).unwrap();
    assert_eq!(decoded.packet.name, "GAP");
    let record = artifacts::record(&decoded.record);
    assert_eq!(
        record,
        [
            ("kind".to_string(), Raw::Uint(2)),
            ("mark".to_string(), Raw::Uint(5))
        ]
    );
    assert_eq!(
        decode(&sets, &whole[..7]).unwrap_err(),
        "packet GAP: padding needs the packet's bits up to 64, but the packet has 56"
    );
}

/// `op` 9 and `seq` 0x123 in the first two bytes, 9 + (0x123 << 4) =
/// 0x1239; the command's 8 bytes; `count` 2 and the rest of its byte; a
/// byte for each step, on + (level << 1); `last` and the rest of its byte;
/// and the bytes before it exclusive-ored together.
const STEPS: [u8; 8] = [0x39, 0x12, 8, 2, 0x15, 0x06, 1, 0x33];

#[test]
fn a_command_is_written_and_read_from_each_bytes_least_significant_bit() {
    let sets = packed();
    let on = [true, false].map(ArgumentValue::Bool).to_vec();
    let level = [10_i64, 3].map(ArgumentValue::from).to_vec();
    let request = CommandRequest::new("packed_v1", "run.steps")
        .with_argument("on", ArgumentValue::List(on.clone()))
        .with_argument("level", ArgumentValue::List(level.clone()))
        .with_argument("last", ArgumentValue::Bool(true))
        .with_link("seq", RawValue::Integer(0x123));
    let encoded = sets.encode(&request).unwrap();
    assert_eq!(encoded.payload, STEPS);

    let message = Message::new(Payload::Binary(&STEPS), at("2026-06-01T00:00:00Z"));
    let decoded = sets.decode_command("packed_v1", &message).unwrap();
    assert_eq!(decoded.packet.name, "STEPS");
    let shown: Vec<String> = decoded
        .arguments
        .iter()
        .map(|(name, value)| format!("{name} {value:?}"))
        .collect();
    assert_eq!(
        shown,
        [
            "on List([Bool(true), Bool(false)])",
            "level List([Uint(10), Uint(3)])",
            "last Bool(true)"
        ]
    );
}

/// The entry a diagnostic's path is in: up to its index in `entries`.
fn entry_of(path: &str) -> String {
    let mut kept = Vec::new();
    let mut tokens = path.split('/');
    for token in tokens.by_ref() {
        kept.push(token);
        if token == "entries" {
            kept.extend(tokens.next());
            break;
        }
    }
    kept.join("/")
}

proptest! {
    // A wrong rule shows in few layouts, and each takes little time.
    #![proptest_config(ProptestConfig {
        cases: ProptestConfig::default().cases.max(4096),
        ..ProptestConfig::default()
    })]

    /// Entries left where they're drawn, in families of either byte order
    /// that number bits from either end: validation takes exactly the
    /// layouts the testkit's own reading of `spec/decoding.md` §5.2 does,
    /// and gives no reason it doesn't.
    #[test]
    fn entries_are_refused_exactly_where_the_spec_says(case in bits_validation()) {
        let read = read_bundle_value(&case.bundle)
            .map_err(|error| TestCaseError::fail(format!("read: {error}")))?
            .value;
        // Each at its entry, but an overlap, which is between two: MDL names
        // the later and one it shares bits with, of however many.
        let found: BTreeSet<(&str, String)> = match validate(read) {
            Ok(_) => BTreeSet::new(),
            Err(diagnostics) => diagnostics
                .iter()
                .map(|diagnostic| match diagnostic.code.as_str() {
                    "overlap" => ("overlap", String::new()),
                    code => (code, entry_of(&diagnostic.path)),
                })
                .collect(),
        };
        prop_assert_eq!(&found, &case.refused, "{:#}", case.bundle);
    }
}
