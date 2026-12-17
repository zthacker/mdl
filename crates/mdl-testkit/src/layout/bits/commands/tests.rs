use std::collections::BTreeMap;

use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;

use super::*;

/// Commands hold arguments and constants of every kind, across bytes and in
/// records that end inside one or with an align, and what's wrong with a
/// request or a payload is found everywhere it can be.
#[test]
fn commands_of_bits_reach_every_kind_and_every_fault() {
    let mut runner = TestRunner::deterministic();
    let strategy = bits_commands();
    let mut found: BTreeMap<String, usize> = BTreeMap::new();
    let mut note = |role: String| *found.entry(role).or_default() += 1;
    for _ in 0..600 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        let set = &case.bundle["sets"][0];
        let held = |entries: &Value, holder: &str, note: &mut dyn FnMut(String)| {
            for entry in entries.as_array().unwrap() {
                let kind = entry["type"].as_str().or(entry["kind"].as_str()).unwrap();
                let from = ["argument", "value", "target"]
                    .into_iter()
                    .find(|key| !entry[key].is_null())
                    .unwrap_or("nothing");
                note(format!("{holder} {kind} {from}"));
                if entry["size_bits"].as_u64().is_some_and(|n| n % 8 != 0) {
                    note(format!("{holder} part of a byte {from}"));
                }
            }
        };
        for packet in set["commands"].as_array().unwrap() {
            held(&packet["entries"], "packet", &mut note);
            for entry in packet["entries"].as_array().unwrap() {
                if let Some(record) = entry["element"]["name"].as_str() {
                    let entries = &set["types"][record]["entries"];
                    held(entries, "record", &mut note);
                    let last = entries.as_array().unwrap().last().unwrap();
                    note(format!("record ends in {}", last["kind"].as_str().unwrap()));
                }
            }
        }
        for request in &case.requests {
            let longer = request.longer.as_ref().unwrap();
            if !longer.starts_with(&request.payload) {
                note("noise between entries".to_string());
            }
            if longer.len() > request.payload.len() {
                note("bytes after the packet".to_string());
            }
        }
        for refused in &case.refused {
            note(format!(
                "refused {:?} {}",
                refused.faults[0].kind, refused.code
            ));
            let below = |given: &Given| matches!(given, Given::Int(n) if *n < 0);
            let arguments = &case.bundle["catalog"]["commands"][&refused.command]["arguments"];
            let unsigned = |name: &str| {
                let mut arguments = arguments.as_array().unwrap().iter();
                arguments.any(|argument| argument["name"] == name && argument["type"] == "u64")
            };
            let past = |(name, given): &(String, Given)| {
                unsigned(name)
                    && match given {
                        Given::List(values) => values.iter().any(below),
                        given => below(given),
                    }
            };
            if refused.arguments.iter().any(past) {
                note("below a range".to_string());
            }
        }
        for garbled in &case.garbled {
            note(format!("garbled {:?} {}", garbled.kind, garbled.code));
        }
    }
    for role in [
        "packet uint argument",
        "packet uint value",
        "packet uint target",
        "packet uint nothing",
        "packet int argument",
        "packet int value",
        "packet float argument",
        "packet bool argument",
        "packet bool value",
        "packet bytes argument",
        "packet padding nothing",
        "packet align nothing",
        "packet array argument",
        "packet array nothing",
        "packet part of a byte argument",
        "packet part of a byte value",
        "packet part of a byte target",
        "packet part of a byte nothing",
        "record uint argument",
        "record uint value",
        "record int argument",
        "record int value",
        "record float argument",
        "record bool argument",
        "record bool value",
        "record bytes argument",
        "record padding nothing",
        "record align nothing",
        "record part of a byte argument",
        "record part of a byte value",
        "record ends in align",
        "record ends in field",
        "record ends in padding",
        "noise between entries",
        "bytes after the packet",
        "refused Target missing_target",
        "refused Target raw_range",
        "refused Missing missing_argument",
        "refused Value out_of_range",
        "refused ListValue out_of_range",
        "below a range",
        "garbled Cut no_packet",
        "garbled Cut past_end",
        "garbled NoPacket no_packet",
        "garbled Constant no_packet",
        "garbled Constant wrong_constant",
        "garbled RecordConstant wrong_constant",
    ] {
        assert!(found.contains_key(role), "never: {role}\n{found:#?}");
    }
}
