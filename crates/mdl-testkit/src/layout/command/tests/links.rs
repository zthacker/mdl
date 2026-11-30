//! The generators of layouts with link values reaching every kind of link
//! field, value and fault they claim to (`spec/encoding.md` §1, §3.7).

use std::collections::{BTreeMap, BTreeSet};

use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::TestRunner;
use serde_json::Value;

use super::super::{Commands, Garbled, Refused, RefusedKind, json_link_commands, link_commands};
use crate::layout::{Raw, binary32_bits};

/// The packet that encodes `command`.
fn packet<'a>(case: &'a Commands, command: &str) -> Option<&'a Value> {
    case.bundle["sets"][0]["commands"]
        .as_array()?
        .iter()
        .find(|packet| packet["canonical"] == command)
}

/// The packet's entries.
fn entries(packet: &Value) -> Vec<Value> {
    packet["entries"].as_array().cloned().unwrap_or_default()
}

/// A field's type and size as a label: its type, a signed form, a binary
/// float's size, and a string's or bytes value's length kind.
fn shape_label(entry: &Value) -> String {
    let mut label = type_label(entry);
    if let Some(length) = length_label(entry) {
        label.push('/');
        label.push_str(&length);
    }
    label
}

/// A field's type, with a signed form and a binary float's size.
fn type_label(entry: &Value) -> String {
    let ty = entry["type"].as_str().unwrap_or("");
    let mut label = ty.to_string();
    if let Some(form) = entry["signed"].as_str() {
        label.push_str(&format!("/{form}"));
    }
    if ty == "float"
        && let Some(bits) = entry["size_bits"].as_u64()
    {
        label.push_str(&format!("/{bits}"));
    }
    label
}

/// A string's or bytes value's length kind, a fixed one's with a
/// terminator told apart.
fn length_label(entry: &Value) -> Option<String> {
    let length = &entry["length"];
    let kind = length["kind"].as_str()?;
    Some(if length["terminator"].is_number() {
        format!("{kind}_terminator")
    } else {
        kind.to_string()
    })
}

/// What a value given a float field is, as labels: an integer, NaNs (the
/// quiet one, others, a signaling one, one whose payload a 32-bit field
/// can't keep any of), the infinities, −0.0, a subnormal, and for a 32-bit
/// field one binary32 rounds, one halfway between two, and one past its
/// largest that rounds down to it.
fn float_value_labels(given: &Raw, bits: Option<u64>, note: &mut dyn FnMut(&str)) {
    let x = match given {
        Raw::Int(_) | Raw::Uint(_) => {
            note("value:integer_for_float");
            return;
        }
        Raw::Float(x) => *x,
        _ => return,
    };
    let single = bits == Some(32);
    if x.is_nan() {
        if x.to_bits() == 0x7FF8_0000_0000_0000 {
            note("value:nan_quiet");
        } else {
            note("value:nan_payload");
        }
        let fraction = x.to_bits() & ((1 << 52) - 1);
        if single && fraction >> 29 == 0 {
            note("value:nan_narrowed");
        }
        let quiet = if single {
            binary32_bits(x) & 0x0040_0000 != 0
        } else {
            fraction >> 51 == 1
        };
        if !quiet {
            note("value:nan_signaling");
        }
        return;
    }
    if x.is_infinite() {
        note("value:infinity");
        return;
    }
    if x == 0.0 && x.is_sign_negative() {
        note("value:negative_zero");
    }
    if x != 0.0 && x.abs() < f64::MIN_POSITIVE {
        note("value:subnormal");
    }
    if single {
        let f = x as f32;
        if f64::from(f) != x {
            note("value:rounded32");
            let other = if f64::from(f) < x {
                f.next_up()
            } else {
                f.next_down()
            };
            if (f64::from(f) + f64::from(other)) / 2.0 == x {
                note("value:tie32");
            }
        }
        if x.abs() > f64::from(f32::MAX) {
            note("value:binary32_edge");
        }
    }
}

/// What a case with link values uses: how many its family declares and
/// each packet holds, each link field's type, size, length and place, and
/// the values requests give.
fn link_labels(case: &Commands) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut note = |label: &str| {
        found.insert(label.to_string());
    };
    let declared: Vec<String> = case.bundle["families"][0]["link"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|name| name.as_str().map(str::to_string))
        .collect();
    note(&format!("family:links/{}", declared.len()));
    let mut held = BTreeSet::new();
    for packet in case.bundle["sets"][0]["commands"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let entries = entries(packet);
        let links: Vec<usize> = (0..entries.len())
            .filter(|k| entries[*k].get("link").is_some())
            .collect();
        note(&format!("packet:links/{}", links.len()));
        for &k in &links {
            let entry = &entries[k];
            held.insert(entry["link"].as_str().unwrap_or("").to_string());
            note(&format!("field:{}", shape_label(entry)));
            if entry.get("byte_order").is_some() {
                note("place:byte_order");
            }
            if k + 1 == entries.len() {
                note("place:last");
            }
            // A checksum after it, from the payload's start, covers it.
            let covered = entries[k + 1..]
                .iter()
                .any(|later| later["kind"] == "checksum" && later.get("from_bits").is_none());
            if covered {
                note("place:under_checksum");
            }
            // Its length field placed earlier than right before it.
            if let Some(field) = entry["length"]["field"].as_str()
                && entries[k - 1]["name"] != field
            {
                note("place:early_length");
            }
        }
    }
    if declared.iter().any(|name| !held.contains(name)) {
        note("family:link_unheld");
    }
    for request in &case.requests {
        if request.link.is_empty() {
            note("request:no_link");
        }
        let Some(packet) = packet(case, &request.command) else {
            continue;
        };
        let entries = entries(packet);
        for (name, given) in &request.link {
            let Some(field) = entries.iter().find(|entry| entry["link"] == name.as_str()) else {
                note("value:ignored");
                continue;
            };
            match (field["type"].as_str().unwrap_or(""), given) {
                ("float", given) => {
                    float_value_labels(given, field["size_bits"].as_u64(), &mut note);
                }
                ("string", Raw::Str(text)) if text.is_empty() => note("value:empty_text"),
                ("string", Raw::Str(text)) if !text.is_ascii() => note("value:text_beyond_ascii"),
                ("uint" | "int", Raw::Uint(n)) if *n == u64::MAX => note("value:u64_max"),
                ("int", Raw::Int(n)) if *n < 0 => note("value:negative"),
                _ => {}
            }
        }
    }
    found
}

#[test]
fn link_commands_reach_every_feature() {
    let mut runner = TestRunner::deterministic();
    let mut found = BTreeSet::new();
    for strategy in [link_commands(), json_link_commands()] {
        for _ in 0..500 {
            let case = strategy.new_tree(&mut runner).unwrap().current();
            let json = case.bundle["families"][0]["encoding"] == "json";
            let prefix = if json { "json " } else { "" };
            for label in link_labels(&case) {
                found.insert(format!("{prefix}{label}"));
            }
        }
    }
    let binary = [
        "family:links/1",
        "family:links/2",
        "family:links/3",
        "family:links/4",
        "family:link_unheld",
        "packet:links/0",
        "packet:links/1",
        "packet:links/2",
        "field:uint",
        "field:int",
        "field:int/sign_magnitude",
        "field:int/ones_complement",
        "field:float/32",
        "field:float/64",
        "field:bool",
        "field:string/fixed",
        "field:string/fixed_terminator",
        "field:string/terminator",
        "field:string/field",
        "field:string/remaining",
        "field:bytes/fixed",
        "field:bytes/fixed_terminator",
        "field:bytes/terminator",
        "field:bytes/field",
        "field:bytes/remaining",
        "place:byte_order",
        "place:last",
        "place:under_checksum",
        "place:early_length",
        "request:no_link",
        "value:ignored",
        "value:integer_for_float",
        "value:nan_quiet",
        "value:nan_payload",
        "value:nan_narrowed",
        "value:nan_signaling",
        "value:infinity",
        "value:negative_zero",
        "value:subnormal",
        "value:rounded32",
        "value:tie32",
        "value:binary32_edge",
        "value:empty_text",
        "value:text_beyond_ascii",
        "value:u64_max",
        "value:negative",
    ];
    let json = [
        "family:links/1",
        "family:links/4",
        "family:link_unheld",
        "packet:links/0",
        "packet:links/1",
        "packet:links/2",
        "field:uint",
        "field:int",
        "field:float",
        "field:bool",
        "field:string",
        "request:no_link",
        "value:ignored",
        "value:integer_for_float",
        "value:negative_zero",
        "value:subnormal",
        "value:empty_text",
        "value:text_beyond_ascii",
        "value:u64_max",
        "value:negative",
    ];
    let required = binary
        .iter()
        .map(|label| label.to_string())
        .chain(json.iter().map(|label| format!("json {label}")));
    let missing: Vec<String> = required.filter(|label| !found.contains(label)).collect();
    assert!(missing.is_empty(), "never generated: {missing:?}");
}

/// What a refused request with link values reaches: its link faults'
/// kinds, its first fault's code with what decides it (the field's type
/// for a value of another kind or one past its field, and its length's
/// kind for a length it doesn't take), and how a link fault and another
/// order (§1, §3).
fn note_link_refusal(case: &Commands, refused: &Refused, note: &mut dyn FnMut(String)) {
    for fault in &refused.faults {
        if fault.kind.link() {
            note(format!("kind:{:?}", fault.kind));
        }
    }
    let Some(first) = refused.faults.iter().min_by_key(|fault| fault.stage) else {
        return;
    };
    let others = refused.faults.iter().any(|fault| !fault.kind.link());
    let link_fields = refused.faults.iter().any(|fault| {
        matches!(
            fault.kind,
            RefusedKind::LinkMissing | RefusedKind::LinkValue
        )
    });
    let declared: Vec<&str> = case.bundle["families"][0]["link"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    match first.kind {
        RefusedKind::LinkName => {
            note("unknown_link".into());
            let undeclared = refused
                .link
                .iter()
                .filter(|(name, _)| !declared.contains(&name.as_str()))
                .count();
            if undeclared >= 2 {
                note("unknown_link:two".into());
            }
            if others {
                note("unknown_link:before_another".into());
            }
        }
        RefusedKind::LinkMissing => note("missing_link".into()),
        RefusedKind::LinkValue => {
            let field = packet(case, &refused.command).and_then(|packet| {
                entries(packet)
                    .into_iter()
                    .find(|entry| Some(entry["name"].as_str().unwrap_or("")) == first.at.as_deref())
            });
            let ty = field.as_ref().map(type_label).unwrap_or_default();
            let length = field.as_ref().and_then(length_label);
            let label = match (first.code, length) {
                ("bad_length", Some(length)) => format!("{ty}/{length}"),
                ("invalid_text", Some(length)) if length == "remaining" => format!("{ty}/{length}"),
                _ => ty,
            };
            note(format!("{}:{label}", first.code));
            let given = field
                .as_ref()
                .and_then(|field| field["link"].as_str())
                .and_then(|name| refused.link.iter().find(|(given, _)| given == name))
                .map(|(_, raw)| raw);
            match given {
                Some(Raw::Int(n)) if n.unsigned_abs() == (1 << 53) + 1 => {
                    note("wrong_type:inexact_integer".into());
                }
                Some(Raw::Float(x)) if *x == 1.0 => note("wrong_type:whole_float".into()),
                _ => {}
            }
        }
        RefusedKind::Request => {
            if refused
                .faults
                .iter()
                .any(|fault| fault.kind == RefusedKind::LinkName)
            {
                note("request_before_link_name".into());
            }
        }
        _ => {
            if link_fields {
                note("another_before_link".into());
            }
        }
    }
    if matches!(
        first.kind,
        RefusedKind::LinkMissing | RefusedKind::LinkValue
    ) && others
    {
        note("link_before_another".into());
    }
}

/// What a payload with a fault planted at a link field reaches: the code,
/// for each way decoding refuses it.
fn note_link_garbled(case: &Commands, garbled: &Garbled, note: &mut dyn FnMut(String)) {
    let Some(at) = garbled.at.as_deref() else {
        return;
    };
    let linked = case.bundle["sets"][0]["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(entries)
        .any(|entry| entry["name"] == at && entry.get("link").is_some());
    if linked {
        note(format!("garbled:{}", garbled.code));
    }
}

/// Faults planted in requests with link values, binary and JSON, reach
/// each link code, for each type of field it's about, and each order a
/// link fault takes with another, at least 5 times each; and payloads
/// with faults planted at link fields are refused as at any field.
#[test]
fn link_faults_reach_every_code() {
    let mut runner = TestRunner::deterministic();
    let mut found: BTreeMap<String, usize> = BTreeMap::new();
    // Enough cases that every required fault is planted at least ten
    // times, so no small change to the generators leaves one under five:
    // the rarest, bad_length through a bytes value's length field, 13
    // times in 1800 binary cases, and every JSON one at least 16 times in
    // 1000.
    for (strategy, count) in [(link_commands(), 1800), (json_link_commands(), 1000)] {
        for _ in 0..count {
            let case = strategy.new_tree(&mut runner).unwrap().current();
            let json = case.bundle["families"][0]["encoding"] == "json";
            let prefix = if json { "json " } else { "" };
            let mut note =
                |label: String| *found.entry(format!("{prefix}{label}")).or_default() += 1;
            for refused in &case.refused {
                note_link_refusal(&case, refused, &mut note);
            }
            for garbled in &case.garbled {
                note_link_garbled(&case, garbled, &mut note);
            }
        }
    }
    let binary = [
        "kind:LinkName",
        "kind:LinkMissing",
        "kind:LinkValue",
        "unknown_link",
        "unknown_link:two",
        "unknown_link:before_another",
        "request_before_link_name",
        "missing_link",
        "wrong_type:uint",
        "wrong_type:int",
        "wrong_type:float/32",
        "wrong_type:float/64",
        "wrong_type:bool",
        "wrong_type:string",
        "wrong_type:bytes",
        "wrong_type:inexact_integer",
        "wrong_type:whole_float",
        "raw_range:uint",
        "raw_range:int",
        "raw_range:int/sign_magnitude",
        "raw_range:int/ones_complement",
        "raw_range:float/32",
        "bad_length:string/fixed",
        "bad_length:string/fixed_terminator",
        "bad_length:string/field",
        "bad_length:bytes/fixed",
        "bad_length:bytes/fixed_terminator",
        "bad_length:bytes/field",
        "invalid_text:string",
        "invalid_text:string/remaining",
        "contains_terminator:string",
        "contains_terminator:bytes",
        "another_before_link",
        "link_before_another",
        "garbled:past_end",
    ];
    let json = [
        "kind:LinkName",
        "kind:LinkMissing",
        "kind:LinkValue",
        "unknown_link",
        "unknown_link:two",
        "unknown_link:before_another",
        "request_before_link_name",
        "missing_link",
        "wrong_type:uint",
        "wrong_type:int",
        "wrong_type:float",
        "wrong_type:bool",
        "wrong_type:string",
        "wrong_type:inexact_integer",
        "wrong_type:whole_float",
        "raw_range:uint",
        "raw_range:int",
        "raw_range:float",
        "another_before_link",
        "link_before_another",
        "garbled:missing_value",
        "garbled:wrong_type",
        "garbled:out_of_range",
    ];
    let required = binary
        .iter()
        .map(|label| label.to_string())
        .chain(json.iter().map(|label| format!("json {label}")));
    let rare: Vec<(String, usize)> = required
        .map(|label| {
            let times = found.get(&label).copied().unwrap_or(0);
            (label, times)
        })
        .filter(|(_, times)| *times < 5)
        .collect();
    assert!(
        rare.is_empty(),
        "planted fewer than 5 times: {rare:?}; all: {found:?}"
    );
}
