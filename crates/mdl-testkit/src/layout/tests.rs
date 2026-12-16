//! The packer against hand-worked bytes, so the oracle doesn't rest only
//! on agreeing with `mdl`. The whole-byte vectors are what Python's
//! `struct.pack` gives (`<H`, `>H`, `<Q`, `>f`, `<f`).

use super::meaning::{convert_unit, spline, table};
use super::time::{SECOND, Scale, label_of, leaps, to_utc};
use super::{binary32, binary32_bits, fit, put_bits, reference, sign_extend};

fn packed(length: usize, offset: u64, size: u32, value: u64, little: bool) -> Vec<u8> {
    let mut payload = vec![0; length];
    put_bits(&mut payload, offset, size, value, little);
    payload
}

#[test]
fn whole_bytes_are_written_in_their_order() {
    // struct.pack('<H', 0x1234) and ('>H', 0x1234), from byte 1.
    assert_eq!(packed(3, 8, 16, 0x1234, true), [0x00, 0x34, 0x12]);
    assert_eq!(packed(3, 8, 16, 0x1234, false), [0x00, 0x12, 0x34]);
    // struct.pack('<Q', 0x0102030405060708).
    assert_eq!(
        packed(8, 0, 64, 0x0102_0304_0506_0708, true),
        [8, 7, 6, 5, 4, 3, 2, 1]
    );
    // struct.pack('>f', 1.5) and ('<f', 1.5).
    let bits = u64::from(1.5_f32.to_bits());
    assert_eq!(packed(4, 0, 32, bits, false), [0x3f, 0xc0, 0x00, 0x00]);
    assert_eq!(packed(4, 0, 32, bits, true), [0x00, 0x00, 0xc0, 0x3f]);
}

#[test]
fn bits_are_numbered_from_the_top_of_byte_0() {
    // 0xABC in 12 bits from bit 4: 0000 1010 | 1011 1100.
    assert_eq!(packed(2, 4, 12, 0xabc, false), [0x0a, 0xbc]);
    // Inside one byte a little-endian value is written as big-endian:
    // 0b101 at bit 2 is 0010 1000.
    assert_eq!(packed(1, 2, 3, 0b101, true), [0x28]);
    assert_eq!(packed(1, 2, 3, 0b101, false), [0x28]);
}

#[test]
fn a_signed_value_is_twos_complement_in_its_size() {
    // -3 in 5 bits is 11101, from bit 0: 1110 1000.
    let raw = fit(-3_i64 as u64, 5);
    assert_eq!(raw, 0b11101);
    assert_eq!(packed(1, 0, 5, raw, false), [0xe8]);
    assert_eq!(sign_extend(raw, 5), -3);
    assert_eq!(sign_extend(fit(i64::MIN as u64, 64), 64), i64::MIN);
}

#[test]
fn writing_leaves_every_other_bit_as_it_was() {
    let mut payload = vec![0xff; 2];
    put_bits(&mut payload, 4, 8, 0, false);
    assert_eq!(payload, [0xf0, 0x0f]);
}

/// What a generated case holds that the IR's features don't name: how
/// arrays, structs and composites are arranged, where they start within a
/// byte, and what messages and samples come of them.
fn labels(case: &super::Telemetry) -> std::collections::BTreeSet<String> {
    use serde_json::Value;

    let mut found = std::collections::BTreeSet::new();
    let set = &case.bundle["sets"][0];
    let types = &set["types"];
    let little = case.bundle["families"][0]["byte_order"] == "little";
    let entries_of = |name: &str| {
        types[name]["entries"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    };
    // Each container's entries, with whether it's a struct type.
    let mut containers: Vec<(bool, Vec<Value>)> = Vec::new();
    for packet in set["packets"].as_array().into_iter().flatten() {
        containers.push((
            false,
            packet["entries"].as_array().cloned().unwrap_or_default(),
        ));
        let composites = packet["composites"].as_array().cloned().unwrap_or_default();
        let names: Vec<&str> = composites
            .iter()
            .filter_map(|c| c["canonical"].as_str())
            .collect();
        if names.windows(2).any(|pair| pair[0] > pair[1]) {
            found.insert("composite:listed_out_of_order".to_string());
        }
        for composite in &composites {
            for member in composite["members"].as_array().into_iter().flatten() {
                let member = member.as_str().unwrap_or("");
                let holder = match (member.contains('['), member.contains('.')) {
                    (false, false) => "fields",
                    (false, true) => "struct",
                    (true, false) => "array",
                    (true, true) => "records",
                };
                found.insert(format!("composite:{holder}"));
            }
            let canonical = composite["canonical"].as_str().unwrap_or("");
            let param = &case.bundle["catalog"]["params"][canonical];
            if param["frame"] != composite["frame"] {
                found.insert("composite:converted_frame".to_string());
            }
        }
    }
    for name in types.as_object().into_iter().flat_map(|types| types.keys()) {
        containers.push((true, entries_of(name)));
    }
    for packet in set["packets"].as_array().into_iter().flatten() {
        let entries = packet["entries"].as_array().cloned().unwrap_or_default();
        let fixed = fixed_checksums(packet, types);
        for (position, entry) in entries.iter().enumerate() {
            if entry["kind"] != "checksum" {
                continue;
            }
            let name = entry["name"].as_str().unwrap_or("");
            let fixed = fixed.iter().any(|(checksum, _)| checksum == name);
            found.insert(
                if fixed {
                    "checksum:static"
                } else {
                    "checksum:reached"
                }
                .to_string(),
            );
            if entry["from_bits"].as_u64().is_some_and(|from| from > 0) {
                found.insert("checksum:from_later_byte".to_string());
            }
            if entry.get("offset_bits").is_some() {
                found.insert("checksum:at_offset".to_string());
            }
            let algorithm = &entry["algorithm"];
            if little
                && matches!(algorithm["kind"].as_str(), Some("crc" | "sum"))
                && algorithm["width"].as_u64().is_some_and(|width| width > 8)
            {
                found.insert("checksum:little_endian".to_string());
            }
            // Last, or before what runs to the end.
            if entries[position + 1..]
                .iter()
                .all(|e| e["name"] == "rest" || e["kind"] == "padding")
            {
                found.insert("checksum:at_end".to_string());
            }
        }
        let rest = entries.last().is_some_and(|e| e["name"] == "rest");
        if packet["length"]["kind"] == "exact" && rest {
            found.insert("length:exact/filled".to_string());
        }
    }
    for (in_type, entries) in &containers {
        // Where each entry starts within a byte: what varies is whole
        // bytes, so this is exact.
        let mut at = 0_u64;
        let mut counted: Vec<(&str, &Value, &Value)> = Vec::new();
        let mut offsets = std::collections::BTreeSet::new();
        for (position, entry) in entries.iter().enumerate() {
            let kind = entry["kind"].as_str().unwrap_or("");
            let element = &entry["element"];
            if let Some(offset) = entry["offset_bits"].as_u64() {
                at = offset;
                found.insert(
                    if *in_type {
                        "offset:in_record"
                    } else {
                        "offset:top"
                    }
                    .to_string(),
                );
                if !offsets.insert(offset) {
                    found.insert("offset:alternatives".to_string());
                }
                let next = entries.get(position + 1);
                if entry.get("when").is_some()
                    && next.is_some_and(|next| next.get("offset_bits").is_none())
                {
                    found.insert("offset:conditional_then_sequential".to_string());
                }
            }
            if let Some(when) = entry.get("when") {
                found.insert(format!("when:{kind}"));
                if *in_type {
                    found.insert("when:in_struct".to_string());
                }
                let mut tested = when;
                while tested.get("field").is_none() {
                    tested = match (tested.get("condition"), tested["conditions"].get(0)) {
                        (Some(inner), _) | (None, Some(inner)) => inner,
                        (None, None) => break,
                    };
                }
                let selector = entries.iter().find(|e| e["name"] == tested["field"]);
                if let Some(ty) = selector.and_then(|s| s["type"].as_str()) {
                    found.insert(format!("selector:{ty}"));
                }
                // A condition compares the raw value, whatever it means.
                if selector.is_some_and(|s| s.get("conversion").is_some()) {
                    found.insert("selector:converted".to_string());
                }
                if selector.is_some_and(|s| s.get("invalid").is_some()) {
                    found.insert("selector:sentinel".to_string());
                }
            }
            if kind == "padding" {
                // Only spare bits are a byte or more: alignment is less.
                if entry["size_bits"].as_u64().is_some_and(|bits| bits >= 8) {
                    found.insert("padding:wide".to_string());
                }
                if position + 1 == entries.len() {
                    found.insert(
                        if *in_type {
                            "padding:struct_end"
                        } else {
                            "padding:packet_end"
                        }
                        .to_string(),
                    );
                }
            }
            if *in_type && entry["length"]["kind"] == "field" {
                found.insert("length:field/in_struct".to_string());
            }
            if element["length"]["kind"] == "terminator" {
                found.insert("element:terminated".to_string());
            }
            let size = |entry: &Value| -> u64 {
                entry["size_bits"]
                    .as_u64()
                    .or_else(|| entry["length"]["bytes"].as_u64().map(|b| b * 8))
                    .unwrap_or(0)
            };
            let struct_bits = |name: &str| -> u64 {
                // Fixed parts only: what varies is whole bytes.
                fn bits(entries: &[Value], types: &Value) -> u64 {
                    entries
                        .iter()
                        .map(|e| match e["kind"].as_str() {
                            Some("struct") => {
                                let name = e["struct"].as_str().unwrap_or("");
                                let inner = types[name]["entries"]
                                    .as_array()
                                    .cloned()
                                    .unwrap_or_default();
                                bits(&inner, types)
                            }
                            Some("array") => {
                                let count = e["count"]["count"].as_u64().unwrap_or(0);
                                let each = match e["element"]["name"].as_str() {
                                    Some(name) => {
                                        let inner = types[name]["entries"]
                                            .as_array()
                                            .cloned()
                                            .unwrap_or_default();
                                        bits(&inner, types)
                                    }
                                    None => e["element"]["size_bits"]
                                        .as_u64()
                                        .or_else(|| {
                                            e["element"]["length"]["bytes"].as_u64().map(|b| b * 8)
                                        })
                                        .unwrap_or(0),
                                };
                                count * each
                            }
                            _ => e["size_bits"]
                                .as_u64()
                                .or_else(|| e["length"]["bytes"].as_u64().map(|b| b * 8))
                                .unwrap_or(0),
                        })
                        .sum()
                }
                bits(&entries_of(name), types)
            };
            match kind {
                "struct" => {
                    let name = entry["struct"].as_str().unwrap_or("");
                    if *in_type {
                        found.insert("struct:nested".to_string());
                    }
                    if !at.is_multiple_of(8) {
                        found.insert("struct:mid_byte".to_string());
                    }
                    at += struct_bits(name);
                }
                "array" => {
                    if *in_type {
                        found.insert("array:in_struct".to_string());
                    }
                    let count = &entry["count"];
                    if let Some(field) = count["field"].as_str() {
                        if let Some((_, multiply, add)) = counted.iter().find(|(f, ..)| *f == field)
                        {
                            found.insert("count:shared".to_string());
                            if **multiply != count["multiply"] || **add != count["add"] {
                                found.insert("count:shared/scaled".to_string());
                            }
                        }
                        counted.push((field, &count["multiply"], &count["add"]));
                        let counter = entries.iter().find(|e| e["name"] == field);
                        if counter.is_some_and(|c| c.get("canonical").is_some()) {
                            found.insert("count:mapped".to_string());
                        }
                        // A count is the raw value, whatever it converts to.
                        if counter.is_some_and(|c| c.get("conversion").is_some()) {
                            found.insert("count:converted".to_string());
                        }
                    }
                    if count["count"] == 0 {
                        found.insert("count:zero".to_string());
                    }
                    let fixed = count["count"].as_u64();
                    match element["name"].as_str() {
                        Some(name) => {
                            let inner = entries_of(name);
                            if inner.iter().any(|e| e["kind"] == "array") {
                                found.insert("records:holding_arrays".to_string());
                            }
                            if inner.iter().any(|e| e["kind"] == "struct") {
                                found.insert("records:holding_structs".to_string());
                            }
                            let each = struct_bits(name);
                            if fixed.is_some() && !each.is_multiple_of(8) {
                                found.insert("records:bit_packed".to_string());
                            }
                            if count["kind"] == "remaining" {
                                found.insert("records:remaining".to_string());
                            }
                            if !at.is_multiple_of(8) {
                                found.insert("records:mid_byte".to_string());
                            }
                            at += fixed.unwrap_or(0) * each;
                        }
                        None => {
                            let ty = element["type"].as_str().unwrap_or("");
                            found.insert(format!("element:{ty}"));
                            let bits = size(element);
                            if !bits.is_multiple_of(8) && fixed.is_some_and(|n| n > 1) {
                                found.insert("element:bit_packed".to_string());
                                if little
                                    && element.get("byte_order").is_none()
                                    && matches!(ty, "uint" | "int")
                                {
                                    found.insert("element:narrow_little_endian".to_string());
                                }
                            }
                            at += fixed.unwrap_or(0) * bits;
                        }
                    }
                }
                _ => at += size(entry),
            }
        }
    }
    for message in &case.messages {
        let packet = set["packets"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|packet| packet["name"] == message.packet);
        let entries = packet
            .and_then(|packet| packet["entries"].as_array())
            .cloned()
            .unwrap_or_default();
        for entry in entries.iter().filter(|entry| entry.get("when").is_some()) {
            let present = message
                .record
                .iter()
                .any(|(name, _)| *name == entry["name"]);
            found.insert(
                if present {
                    "when:present"
                } else {
                    "when:absent"
                }
                .to_string(),
            );
        }
        let composites = packet
            .and_then(|packet| packet["composites"].as_array())
            .cloned()
            .unwrap_or_default();
        for composite in &composites {
            let sampled = message
                .samples
                .iter()
                .any(|sample| sample.param == composite["canonical"]);
            if !sampled {
                found.insert("composite:absent".to_string());
            }
        }
        let length = packet.map(|packet| &packet["length"]);
        let bytes = length
            .and_then(|length| length["bytes"].as_u64())
            .and_then(|bytes| usize::try_from(bytes).ok());
        if let (Some(length), Some(bytes)) = (length, bytes)
            && message.payload.len() > bytes
        {
            found.insert(
                if length["kind"] == "exact" {
                    "length:extra_bytes"
                } else {
                    "length:at_least/longer"
                }
                .to_string(),
            );
        }
        // Stored as 0x0000 for 0xFFFF: a computed ISO checksum never has a
        // check byte of 0.
        for entry in &entries {
            if entry["algorithm"]["kind"] == "iso8473"
                && message
                    .record
                    .iter()
                    .any(|(name, raw)| *name == entry["name"] && *raw == super::Raw::Uint(0))
            {
                found.insert("checksum:iso8473_zero".to_string());
            }
        }
        for (name, raw) in &message.record {
            if matches!(raw, super::Raw::Array(items) if items.is_empty()) {
                found.insert(
                    if name == "rest" {
                        "array:remaining_empty"
                    } else {
                        "array:empty"
                    }
                    .to_string(),
                );
            }
        }
        for sample in &message.samples {
            if let super::Expected::Vector { .. } = sample.value {
                found.insert(format!("composite:{}", sample.quality));
                continue;
            }
            if sample.path.contains("].") {
                found.insert("sample:in_records".to_string());
            }
            if sample.path.matches('.').count() >= 2 {
                found.insert("sample:nested".to_string());
            }
            if sample.index.is_some() && sample.quality == "invalid" {
                found.insert("sample:element_invalid".to_string());
            }
            if let (Some(_), Some(index)) = (sample.time_offset_ns, sample.index) {
                found.insert("sample:time_offset".to_string());
                let interval = interval_of(set, &sample.param);
                let exact = index as f64 * interval * 1_000_000.0;
                if exact.fract().abs() == 0.5 {
                    found.insert("sample:time_offset/tie".to_string());
                }
            }
        }
    }
    found
}

/// An entry's exact size (§5.2), read from its IR JSON, if it has one:
/// padding, a checksum, a field of `size_bits` or a fixed length, an array
/// of a fixed count of elements with one, or a struct whose type has one.
fn exact_size(entry: &serde_json::Value, types: &serde_json::Value) -> Option<u64> {
    if entry.get("when").is_some() {
        return None;
    }
    let scalar = |scalar: &serde_json::Value| {
        scalar["size_bits"].as_u64().or_else(|| {
            let length = &scalar["length"];
            let bytes = length["bytes"]
                .as_u64()
                .filter(|_| length["kind"] == "fixed");
            bytes.map(|bytes| 8 * bytes)
        })
    };
    let record = |name: &str| {
        let (mut at, mut furthest) = (0, 0);
        for inner in types[name]["entries"].as_array()? {
            if let Some(offset) = inner["offset_bits"].as_u64() {
                at = offset;
            }
            at += exact_size(inner, types)?;
            furthest = furthest.max(at);
        }
        Some(furthest)
    };
    match entry["kind"].as_str()? {
        "padding" => entry["size_bits"].as_u64(),
        "checksum" => match entry["algorithm"]["kind"].as_str()? {
            "xor" => Some(8),
            "iso8473" => Some(16),
            _ => entry["algorithm"]["width"].as_u64(),
        },
        "field" => scalar(entry),
        "struct" => record(entry["struct"].as_str()?),
        "array" if entry["count"]["kind"] == "fixed" => {
            let element = &entry["element"];
            let each = match element["name"].as_str() {
                Some(name) => record(name)?,
                None => scalar(element)?,
            };
            Some(entry["count"]["count"].as_u64()? * each)
        }
        _ => None,
    }
}

/// Each checksum of a packet (IR JSON) at a static position (§5.2), by
/// name, with where its value ends: one with an offset, or one after
/// entries with static positions and exact sizes.
fn fixed_checksums(packet: &serde_json::Value, types: &serde_json::Value) -> Vec<(String, u64)> {
    let mut found = Vec::new();
    let mut at = Some(0_u64);
    for entry in packet["entries"].as_array().into_iter().flatten() {
        if let Some(offset) = entry["offset_bits"].as_u64() {
            at = Some(offset);
        }
        let size = exact_size(entry, types);
        if let (Some(start), Some(size)) = (at, size)
            && entry["kind"] == "checksum"
        {
            let name = entry["name"].as_str().unwrap_or("").to_string();
            found.push((name, start + size));
        }
        at = at.zip(size).map(|(at, size)| at + size);
    }
    found
}

/// The `sample_interval_ms` of the array that maps to `param`.
fn interval_of(set: &serde_json::Value, param: &str) -> f64 {
    fn find(entries: &[serde_json::Value], param: &str) -> Option<f64> {
        entries
            .iter()
            .find(|e| e["canonical"] == param && e["kind"] == "array")
            .and_then(|e| e["sample_interval_ms"].as_f64())
    }
    let packets = set["packets"].as_array().cloned().unwrap_or_default();
    let types = set["types"].as_object().cloned().unwrap_or_default();
    packets
        .iter()
        .filter_map(|p| p["entries"].as_array())
        .chain(types.values().filter_map(|t| t["entries"].as_array()))
        .find_map(|entries| find(entries, param))
        .unwrap_or(0.0)
}

/// Buffer layouts reach each form of buffer IR 2.5 adds: a size tag in a
/// fixed buffer and in one a length field gives, a terminator in the
/// latter, and a tag wider than a byte read in the other byte order than
/// the family's.
#[test]
fn buffer_layouts_reach_every_buffer() {
    use std::collections::BTreeSet;

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;
    use serde_json::Value;

    use super::buffer_telemetry;
    use crate::coverage::features;

    fn ordered_tag(value: &Value) -> bool {
        match value {
            Value::Object(fields) => {
                let tag = fields
                    .get("length")
                    .and_then(|length| length.get("leading_size_bits"))
                    .and_then(Value::as_u64);
                (tag.is_some_and(|bits| bits > 8) && fields.contains_key("byte_order"))
                    || fields.values().any(ordered_tag)
            }
            Value::Array(items) => items.iter().any(ordered_tag),
            _ => false,
        }
    }

    let mut runner = TestRunner::deterministic();
    let strategy = buffer_telemetry();
    let mut found = BTreeSet::new();
    let mut ordered = false;
    for _ in 0..300 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        found.extend(features(&case.bundle));
        ordered |= ordered_tag(&case.bundle);
    }
    for feature in [
        "length:fixed/leading_size_bits",
        "length:field/terminator",
        "length:field/leading_size_bits",
    ] {
        assert!(found.contains(feature), "no buffer layout uses {feature}");
    }
    assert!(ordered, "no size tag is read in the other byte order");
}

/// Grid layouts reach arrays of arrays of every shape the generator
/// makes: two and three dimensions, inner counts fixed and from a field,
/// scalars and records innermost, one that runs to the end of the packet,
/// and messages holding rows; their damaged messages reach an inner
/// array's count of 0, which decoding refuses (`empty_element`).
#[test]
fn grid_layouts_reach_every_shape() {
    use std::collections::BTreeSet;

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;
    use serde_json::Value;

    use super::{Problem, Raw, grid_damaged, grid_telemetry};

    fn shapes(value: &Value, found: &mut BTreeSet<String>) {
        match value {
            Value::Object(fields) => {
                if fields.get("kind") == Some(&Value::from("array"))
                    && let Some(element) = fields.get("element")
                    && element.get("kind") == Some(&Value::from("array"))
                {
                    let mut levels = 1;
                    let mut inner = element;
                    while inner.get("kind") == Some(&Value::from("array")) {
                        if let Some(count) = inner["count"]["kind"].as_str() {
                            found.insert(format!("inner:{count}"));
                        }
                        levels += 1;
                        inner = &inner["element"];
                    }
                    found.insert(format!("levels:{levels}"));
                    if let Some(kind) = inner["kind"].as_str() {
                        found.insert(format!("innermost:{kind}"));
                    }
                    if let Some(count) = fields["count"]["kind"].as_str() {
                        found.insert(format!("outer:{count}"));
                    }
                }
                fields.values().for_each(|inner| shapes(inner, found));
            }
            Value::Array(items) => items.iter().for_each(|inner| shapes(inner, found)),
            _ => {}
        }
    }
    fn rows(raw: &Raw) -> bool {
        match raw {
            Raw::Array(items) => {
                items
                    .iter()
                    .any(|item| matches!(item, Raw::Array(inner) if !inner.is_empty()))
                    || items.iter().any(rows)
            }
            Raw::Record(fields) => fields.iter().any(|(_, raw)| rows(raw)),
            _ => false,
        }
    }

    let mut runner = TestRunner::deterministic();
    let strategy = grid_telemetry();
    let mut found = BTreeSet::new();
    let mut held = 0;
    for _ in 0..150 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        shapes(&case.bundle, &mut found);
        held += case
            .messages
            .iter()
            .filter(|message| message.record.iter().any(|(_, raw)| rows(raw)))
            .count();
    }
    for shape in [
        "levels:2",
        "levels:3",
        "inner:fixed",
        "inner:field",
        "innermost:scalar",
        "innermost:struct",
        "outer:fixed",
        "outer:field",
        "outer:remaining",
    ] {
        assert!(
            found.contains(shape),
            "no grid layout reaches {shape}: {found:?}"
        );
    }
    assert!(held >= 50, "only {held} messages hold rows");

    let strategy = grid_damaged();
    let mut empty = 0;
    for _ in 0..100 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        empty += case
            .messages
            .iter()
            .filter_map(|message| message.damage.as_ref())
            .filter(|damage| damage.failure.problem == Problem::EmptyElement)
            .count();
    }
    assert!(
        empty >= 5,
        "an inner array of no elements is reached {empty} times"
    );
}

/// Trailing layouts put every kind of entry of one size after what runs to
/// the end, of either kind, in packets of exact length too; their damaged
/// messages reach a payload too short for those entries, and a checksum
/// among them, verified first from the end, failing.
#[test]
fn trailing_layouts_reach_every_shape() {
    use std::collections::BTreeSet;

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;
    use serde_json::Value;

    use super::{Place, Problem, Route, trailing_damaged, trailing_telemetry};

    let reads_to_end = |entry: &Value| {
        entry["length"]["kind"] == "remaining" || entry["count"]["kind"] == "remaining"
    };
    let mut runner = TestRunner::deterministic();
    let strategy = trailing_telemetry();
    let mut found = BTreeSet::new();
    for _ in 0..150 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        for packet in case.bundle["sets"][0]["packets"].as_array().unwrap() {
            let entries = packet["entries"].as_array().unwrap();
            let Some(rest) = entries.iter().position(reads_to_end) else {
                continue;
            };
            if let Some(kind) = entries[rest]["kind"].as_str() {
                found.insert(format!("rest:{kind}"));
            }
            for entry in &entries[rest + 1..] {
                if let Some(kind) = entry["kind"].as_str() {
                    found.insert(format!("trailing:{kind}"));
                }
            }
            if rest + 1 < entries.len() && packet["length"]["kind"] == "exact" {
                found.insert("exact".to_string());
            }
        }
    }
    for shape in [
        "rest:field",
        "rest:array",
        "trailing:field",
        "trailing:padding",
        "trailing:struct",
        "trailing:array",
        "trailing:checksum",
        "exact",
    ] {
        assert!(
            found.contains(shape),
            "no trailing layout reaches {shape}: {found:?}"
        );
    }

    let strategy = trailing_damaged();
    let (mut short, mut summed) = (0, 0);
    for _ in 0..200 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        for damage in case
            .messages
            .iter()
            .filter_map(|message| message.damage.as_ref())
        {
            if damage.routes.contains(&Route::Cut(Place::Trailing)) {
                short += 1;
            }
            // The trailing entries are named t0, t1 and on.
            if matches!(damage.failure.problem, Problem::BadChecksum { .. })
                && damage.failure.path.starts_with('t')
            {
                summed += 1;
            }
        }
    }
    assert!(
        short >= 5,
        "a payload too short for the entries after what runs to the end is reached {short} times"
    );
    assert!(
        summed >= 5,
        "a checksum among them failing is reached {summed} times"
    );
}

/// Length layouts hold each packet's length in a field (IR 2.5, §5.1) of
/// each width, with each `multiply` and an `add` below, at and above 0,
/// in packets with something that runs to the end too; each message's
/// field holds the length of its packet, which the payload has, now and
/// then with bytes past it, and a message encodes to its packet when its
/// packet is what it reaches. Their damaged messages reach each way the
/// length field can be wrong, and each error that gives.
#[test]
fn length_layouts_reach_every_shape() {
    use std::collections::{BTreeMap, BTreeSet};

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;
    use serde_json::Value;

    use super::{Place, Problem, Raw, Route, length_damaged, length_telemetry};

    let reads_to_end = |entry: &Value| {
        entry["length"]["kind"] == "remaining" || entry["count"]["kind"] == "remaining"
    };
    // The length a message's field gives: raw * multiply + add (§5.1).
    let length_of = |packet: &Value, record: &[(String, Raw)]| {
        let multiply = i128::from(packet["length"]["multiply"].as_u64().unwrap_or(1));
        let add = i128::from(packet["length"]["add"].as_i64().unwrap_or(0));
        match record.iter().find(|(name, _)| name == "size") {
            Some((_, Raw::Uint(raw))) => i128::from(*raw) * multiply + add,
            other => panic!("no length field in the record: {other:?}"),
        }
    };
    let mut runner = TestRunner::deterministic();
    let strategy = length_telemetry();
    let mut found = BTreeSet::new();
    for _ in 0..150 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        let packets = case.bundle["sets"][0]["packets"].as_array().unwrap();
        assert_eq!(case.bundle["mdl_version"], "2.5");
        for packet in packets {
            let length = &packet["length"];
            assert_eq!(length["kind"], "field");
            assert_eq!(length["field"], "size");
            assert_ne!(length["multiply"], 1);
            assert_ne!(length["add"], 0);
            let multiply = length["multiply"].as_u64().unwrap_or(1);
            let add = length["add"].as_i64().unwrap_or(0);
            found.insert(format!("multiply:{multiply}"));
            found.insert(format!("add:{}", add.signum()));
            let entries = packet["entries"].as_array().unwrap();
            let field = entries.iter().find(|entry| entry["name"] == "size");
            let field = field.expect("a length field");
            assert_eq!(field["type"], "uint");
            found.insert(format!("bits:{}", field["size_bits"]));
            if entries.iter().any(reads_to_end) {
                assert_eq!(multiply, 1, "multiply with something that runs to the end");
                found.insert("to_end".to_string());
            }
        }
        for message in &case.messages {
            let packet = packets
                .iter()
                .find(|p| p["name"] == message.packet)
                .unwrap();
            let bytes = length_of(packet, &message.record);
            let given = message.payload.len() as i128;
            assert!(
                bytes <= given && given - bytes <= 4,
                "a packet of {bytes} bytes in a payload of {given}"
            );
            if given > bytes {
                found.insert("longer".to_string());
            }
            let multiply = packet["length"]["multiply"].as_u64().unwrap_or(1);
            match &message.encoded {
                Some(encoded) => {
                    assert_eq!(encoded.payload.len() as i128, bytes);
                    assert_eq!(length_of(packet, &encoded.record), bytes);
                    found.insert(format!("encoded:{multiply}"));
                }
                None if multiply > 1 => {
                    found.insert("rounded".to_string());
                }
                None => {}
            }
        }
    }
    for shape in [
        "multiply:1",
        "multiply:2",
        "multiply:4",
        "add:-1",
        "add:0",
        "add:1",
        "bits:8",
        "bits:16",
        "bits:24",
        "bits:32",
        "to_end",
        "longer",
        "encoded:1",
        "encoded:2",
        "encoded:4",
        "rounded",
    ] {
        assert!(
            found.contains(shape),
            "no length layout reaches {shape}: {found:?}"
        );
    }

    let strategy = length_damaged();
    let mut reached: BTreeMap<String, usize> = BTreeMap::new();
    let mut note = |what: String| *reached.entry(what).or_default() += 1;
    for _ in 0..400 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        for damage in case
            .messages
            .iter()
            .filter_map(|message| message.damage.as_ref())
        {
            let failure = &damage.failure;
            let stated = damage.routes.iter().find_map(|route| match route {
                Route::PacketLength(stated) => Some(*stated),
                _ => None,
            });
            if let Some(stated) = stated {
                note(format!("{stated:?}"));
            }
            match (&failure.problem, failure.path.as_str()) {
                (Problem::TooShort { exact, .. }, "") => {
                    assert!(exact, "a length field's length is exact");
                    if damage.routes.contains(&Route::Cut(Place::Length)) {
                        note("cut:too_short".to_string());
                    }
                    if stated.is_some() {
                        note("stated:too_short".to_string());
                    }
                }
                (Problem::BadLength { value }, "size") => {
                    assert!(*value < 0);
                    note("bad_length".to_string());
                }
                (Problem::PastEnd { .. }, "size") => note("past_end:size".to_string()),
                (Problem::PastEnd { .. }, _) if stated.is_some() => {
                    note("stated:past_end".to_string());
                }
                _ => {}
            }
        }
    }
    println!("{reached:#?}");
    for what in [
        "Largest",
        "Less",
        "Zero",
        "cut:too_short",
        "stated:too_short",
        "bad_length",
        "past_end:size",
        "stated:past_end",
    ] {
        let count = reached.get(what).copied().unwrap_or(0);
        assert!(count >= 5, "{what} is reached {count} times");
    }
}

/// Generated layouts reach every meaning the oracle computes: each
/// conversion kind and option, units, sentinels, every quality a binary
/// field can have, and arrays, structs and composites in every
/// arrangement the generator makes.
#[test]
fn layouts_reach_every_meaning() {
    use std::collections::BTreeSet;

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;

    use super::telemetry;
    use crate::coverage::features;

    let mut runner = TestRunner::deterministic();
    let strategy = telemetry();
    let mut found = BTreeSet::new();
    let mut qualities = BTreeSet::new();
    let leap_starts: Vec<i128> = leaps().map(|(start, _)| start).collect();
    let mut inside_leap = false;
    let mut unreadable = false;
    // A leap second's event time is the rarest: about 1 case in 60.
    for _ in 0..600 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        found.extend(features(&case.bundle));
        found.extend(labels(&case));
        for message in &case.messages {
            qualities.extend(message.samples.iter().map(|sample| sample.quality));
            match message.event_time {
                super::EventTime::At(at) => inside_leap |= leap_starts.contains(&(at + 1)),
                super::EventTime::Invalid => unreadable = true,
                super::EventTime::Ground | super::EventTime::SinceBoot { .. } => {}
            }
        }
    }
    assert!(inside_leap, "no event time falls inside a leap second");
    assert!(unreadable, "no event time is unreadable");
    for feature in [
        "conversion:linear",
        "conversion:poly",
        "conversion:states",
        "conversion:table",
        "conversion:table/step",
        "conversion:table/extrapolate",
        "conversion:spline",
        "conversion:spline/extrapolate",
        "key:entry.unit",
        "key:entry.invalid",
        "key:entry.byte_order",
        "text:ascii",
        "text:latin1",
        "length:fixed/terminator",
        "length:terminator",
        "length:field",
        "length:remaining",
        "key:length.multiply",
        "key:length.add",
        "length:field/in_struct",
        "element:terminated",
        "entry:padding",
        "padding:wide",
        "padding:struct_end",
        "padding:packet_end",
        // Offsets and conditions.
        "key:entry.offset_bits",
        "key:entry.when",
        "condition:compare",
        "condition:in",
        "condition:all",
        "condition:any",
        "condition:not",
        "op:eq",
        "op:ne",
        "op:lt",
        "op:le",
        "op:gt",
        "op:ge",
        "op:mask_any",
        "op:mask_all",
        "offset:top",
        "offset:in_record",
        "offset:alternatives",
        "offset:conditional_then_sequential",
        "when:field",
        "when:array",
        "when:struct",
        "when:padding",
        "when:in_struct",
        "selector:uint",
        "selector:int",
        "selector:bool",
        "selector:string",
        "selector:converted",
        "selector:sentinel",
        "count:converted",
        "when:present",
        "when:absent",
        "composite:absent",
        "byte_order:little",
        "byte_order:big",
        "time:cuc",
        "time:elapsed",
        "time:gps",
        "time:gps/week_bits",
        "scale:utc",
        "scale:tai",
        "scale:gps",
        "scale:tt",
        "time_unit:s",
        "time_unit:ms",
        "time_unit:us",
        "time_unit:ns",
        "key:packet.time_field",
        // Arrays and structs.
        "entry:array",
        "entry:struct",
        "element:scalar",
        "element:struct",
        "count:fixed",
        "count:field",
        "count:remaining",
        "key:count.multiply",
        "key:count.add",
        "key:entry.sample_interval_ms",
        "key:set.types",
        "key:element.byte_order",
        "key:element.length",
        "key:element.text",
        "key:element.conversion",
        "key:element.unit",
        "key:element.invalid",
        "element:uint",
        "element:int",
        "element:float",
        "element:bool",
        "element:string",
        "element:bytes",
        "element:bit_packed",
        "element:narrow_little_endian",
        "struct:nested",
        "struct:mid_byte",
        "array:in_struct",
        "records:holding_arrays",
        "records:holding_structs",
        "records:bit_packed",
        "records:remaining",
        "records:mid_byte",
        "count:shared",
        "count:shared/scaled",
        "count:mapped",
        "count:zero",
        "array:empty",
        "array:remaining_empty",
        "sample:in_records",
        "sample:nested",
        "sample:element_invalid",
        "sample:time_offset",
        "sample:time_offset/tie",
        // Composites.
        "key:packet.composites",
        "param_type:vec3",
        "param_type:quat",
        "key:param.frame",
        "frame:ECEF",
        "frame:ECI_J2000",
        "frame:BODY",
        "frame:NED",
        "frame:ENU",
        "frame:GEODETIC",
        "composite:fields",
        "composite:struct",
        "composite:array",
        "composite:records",
        "composite:converted_frame",
        "composite:listed_out_of_order",
        "composite:good",
        "composite:invalid",
        "composite:non_finite",
        "composite:out_of_calibration",
        // Checksums and packet lengths.
        "entry:checksum",
        "checksum:crc",
        "checksum:crc/reflected",
        "checksum:sum",
        "checksum:xor",
        "checksum:iso8473",
        "key:entry.from_bits",
        "checksum:static",
        "checksum:reached",
        "checksum:from_later_byte",
        "checksum:at_offset",
        "checksum:at_end",
        "checksum:little_endian",
        "checksum:iso8473_zero",
        "key:packet.length",
        "packet_length:exact",
        "packet_length:at_least",
        "length:exact/filled",
        "length:extra_bytes",
        "length:at_least/longer",
    ] {
        assert!(found.contains(feature), "no layout uses {feature}");
    }
    for quality in [
        "good",
        "invalid",
        "non_finite",
        "out_of_calibration",
        "unknown_state",
    ] {
        assert!(qualities.contains(quality), "no sample is {quality}");
    }
}

/// Equal to the reference within what two different algorithms' rounding
/// leaves at `scale`: a relative 1e-10 of it, or of 1 near zero.
fn close(got: f64, want: f64, scale: f64) -> bool {
    (got - want).abs() <= 1e-10 * scale.abs().max(want.abs()).max(1.0)
}

/// A curve's scale: its largest value. SciPy evaluates its polynomials even
/// at the points, which the spec gives exactly, so it rounds there at this
/// scale.
fn scale(points: &[(f64, f64)]) -> f64 {
    points
        .iter()
        .map(|(_, value)| value.abs())
        .fold(0.0, f64::max)
}

/// The oracle's splines, tables, unit conversions and time scales agree
/// with SciPy's, pint's and astropy's (`reference/generate.py`), so its
/// arithmetic doesn't rest only on agreeing with `mdl`.
#[test]
fn the_oracle_agrees_with_third_party_libraries() {
    for curve in reference::SPLINES {
        for &(x, want) in curve.values {
            let got = spline(curve.points, true, x);
            assert!(
                got.is_some_and(|got| close(got, want, scale(curve.points))),
                "spline {:?} at {x}: {got:?}, SciPy {want}",
                curve.points
            );
        }
    }
    for curve in reference::TABLES {
        for &(x, want) in curve.values {
            let got = table(curve.points, false, true, x);
            assert!(
                got.is_some_and(|got| close(got, want, scale(curve.points))),
                "table {:?} at {x}: {got:?}, SciPy {want}",
                curve.points
            );
        }
    }
    // astropy rounds to the nanosecond through two doubles, so allow ten.
    for &(scale, label, want) in reference::TIMES {
        let on = match scale {
            "tai" => Scale::Tai,
            "gps" => Scale::Gps,
            "tt" => Scale::Tt,
            _ => Scale::Utc,
        };
        let got = to_utc(label, on);
        assert!(
            (got - want).abs() <= 10,
            "label {label} on {scale}: {got}, astropy {want}"
        );
    }
    for &(from, to, value, want) in reference::UNITS {
        let got = convert_unit(value, from, to);
        assert!(
            close(got, want, want),
            "{value} {from} in {to}: {got}, pint {want}"
        );
    }
}

/// A UTC instant's label going the other way (§8.1): the instant plus
/// TAI − UTC then (37 s from 2017, 36 s the nanosecond before), less 19 s
/// on gps, plus 32.184 s on tt. Every astropy label reads back to itself
/// through it, but one inside a leap second, which reads as the
/// nanosecond before the leap second, whose own label is earlier.
#[test]
fn labels_go_the_other_way() {
    let first_2017 = super::label((2017, 1, 1), (0, 0, 0), 0);
    let last_2016 = first_2017 - 1;
    assert_eq!(label_of(first_2017, Scale::Utc), first_2017);
    assert_eq!(label_of(first_2017, Scale::Tai), first_2017 + 37 * SECOND);
    assert_eq!(label_of(last_2016, Scale::Tai), last_2016 + 36 * SECOND);
    assert_eq!(label_of(first_2017, Scale::Gps), first_2017 + 18 * SECOND);
    assert_eq!(
        label_of(first_2017, Scale::Tt),
        first_2017 + 37 * SECOND + 32_184_000_000
    );
    for &(scale, label, _) in reference::TIMES {
        let on = match scale {
            "tai" => Scale::Tai,
            "gps" => Scale::Gps,
            "tt" => Scale::Tt,
            _ => Scale::Utc,
        };
        let instant = to_utc(label, on);
        if leaps().any(|(start, _)| start == instant + 1) {
            continue;
        }
        assert_eq!(label_of(instant, on), label, "label {label} on {scale}");
    }
}

/// What the damaged-message reach test counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reached {
    Kind(super::FaultKind),
    Route(super::Route),
    /// Two faults planted in one message.
    Pair,
    /// A fault in a message whose event time can't be read.
    UnreadableTime,
    /// An error of this code.
    Code(&'static str),
    /// An error naming an entry here.
    Named(Named),
    /// A cut short of a checksum at a static position, failing on what
    /// reaches past the end first: the checksum isn't a problem yet
    /// (§5.6).
    Deferred,
}

/// Where the entry an error names is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Named {
    /// Padding, named by its container: none at the top level, an element
    /// or a struct.
    PaddingAtTop,
    PaddingInElement,
    PaddingInStruct,
    /// A field of an array's record.
    InRecord,
    /// A scalar element.
    Element,
    /// A field of a struct entry.
    InStruct,
    /// An entry at the top level.
    AtTop,
}

impl Named {
    const ALL: [Named; 7] = [
        Named::PaddingAtTop,
        Named::PaddingInElement,
        Named::PaddingInStruct,
        Named::InRecord,
        Named::Element,
        Named::InStruct,
        Named::AtTop,
    ];
}

/// Whether one more element must reach `place` in the reach test. A new
/// place won't compile until it's decided here (and listed in
/// `Place::ALL`).
fn more_required(place: super::Place) -> bool {
    use super::Place;

    match place {
        Place::Array | Place::Element | Place::Field | Place::Terminator => true,
        // Inside an element, but rare: a bit-each check needs an element
        // holding an array of elements without an exact size, and padding
        // a cut can land in needs spare bits across a byte.
        Place::ArrayBitEach | Place::PaddingInElement | Place::PaddingInStruct => false,
        // Never inside an element.
        Place::Checksum
        | Place::Header
        | Place::Length
        | Place::Padding
        | Place::TimeCode
        | Place::Trailing => false,
    }
}

/// Damaged messages reach every route the faults take, and every error
/// and place an error can name, at least five times each.
#[test]
fn damaged_messages_reach_every_route() {
    use std::collections::BTreeMap;

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;

    use super::{
        EventTime, Family, FaultKind, Garbling, Held, Place, Problem, Route, Tamper, damaged,
    };

    let mut runner = TestRunner::deterministic();
    let strategy = damaged();
    let mut found: BTreeMap<Reached, usize> = BTreeMap::new();
    let mut note = |reached: Reached| *found.entry(reached).or_default() += 1;
    let (mut messages, mut damaged) = (0, 0);
    // The rarest routes (a shared count, a fault hidden behind a checksum)
    // come about once in a hundred cases.
    for _ in 0..2000 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        for message in &case.messages {
            messages += 1;
            let Some(damage) = &message.damage else {
                continue;
            };
            damaged += 1;
            for route in &damage.routes {
                note(Reached::Kind(route.kind()));
                note(Reached::Route(*route));
            }
            if damage.routes.len() > 1 {
                note(Reached::Pair);
            }
            if message.event_time == EventTime::Invalid {
                note(Reached::UnreadableTime);
            }
            let failure = &damage.failure;
            note(Reached::Code(failure.problem.code()));
            let set = &case.bundle["sets"][0];
            let packet = set["packets"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|packet| packet["name"] == message.packet);
            let cut = damage
                .routes
                .iter()
                .any(|route| route.kind() == FaultKind::Cut);
            let short = packet
                .map(|packet| fixed_checksums(packet, &set["types"]))
                .unwrap_or_default()
                .into_iter()
                .any(|(name, end)| end > 8 * message.payload.len() as u64 && name != failure.path);
            if cut && short && failure.problem.code() == "past_end" {
                note(Reached::Deferred);
            }
            let named = match (&failure.problem, failure.path.as_str()) {
                (Problem::PastEnd { padding: true, .. }, "") => Named::PaddingAtTop,
                (Problem::PastEnd { padding: true, .. }, path) if path.ends_with(']') => {
                    Named::PaddingInElement
                }
                (Problem::PastEnd { padding: true, .. }, _) => Named::PaddingInStruct,
                (_, path) if path.contains("].") => Named::InRecord,
                (_, path) if path.ends_with(']') => Named::Element,
                (_, path) if path.contains('.') => Named::InStruct,
                _ => Named::AtTop,
            };
            note(Reached::Named(named));
        }
    }
    println!("{damaged} of {messages} messages damaged; {found:#?}");
    // A message is left as it is only when nothing can be planted in it.
    assert!(
        damaged * 10 >= messages * 9,
        "{damaged} of {messages} damaged"
    );
    // A packet's length field is in `length_damaged` alone.
    let mut required: Vec<Reached> = FaultKind::ALL
        .into_iter()
        .filter(|kind| kind.family() == Family::Binary && *kind != FaultKind::PacketLength)
        .map(Reached::Kind)
        .collect();
    // Entries after what runs to the end are in `trailing_damaged` alone.
    required.extend(
        Place::ALL
            .into_iter()
            .filter(|place| *place != Place::Trailing)
            .map(|place| Reached::Route(Route::Cut(place))),
    );
    required.extend(
        Place::ALL
            .into_iter()
            .filter(|place| more_required(*place))
            .map(|place| Reached::Route(Route::More(place))),
    );
    // An inner array's count of 0 is in arrays of arrays alone, which
    // `grid_damaged` makes; a length never takes it.
    let held = [Held::Largest, Held::Negative];
    required.extend(held.map(|held| Reached::Route(Route::Count(held))));
    required.extend(held.map(|held| Reached::Route(Route::Length(held))));
    required.push(Reached::Route(Route::SharedCount));
    required.extend(Garbling::ALL.map(|form| Reached::Route(Route::Text(form))));
    required.extend(Tamper::ALL.map(|tamper| Reached::Route(Route::Checksum(tamper))));
    required.push(Reached::Route(Route::AsJson));
    required.extend([Reached::Pair, Reached::UnreadableTime, Reached::Deferred]);
    required.extend(
        [
            "wrong_encoding",
            "past_end",
            "no_terminator",
            "invalid_text",
            "bad_length",
            "too_short",
            "bad_checksum",
        ]
        .map(Reached::Code),
    );
    required.extend(Named::ALL.map(Reached::Named));
    for reached in required {
        let count = found.get(&reached).copied().unwrap_or(0);
        assert!(count >= 5, "{reached:?} is reached {count} times");
    }
}

/// Generated layouts pack negative values in each signed form, where the
/// bits differ from two's complement, so the decoder is checked on them.
#[test]
fn layouts_pack_negative_values_in_every_signed_form() {
    use std::collections::BTreeMap;

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;

    use super::{Raw, telemetry};

    let mut runner = TestRunner::deterministic();
    let strategy = telemetry();
    let mut negatives: BTreeMap<String, usize> = BTreeMap::new();
    for _ in 0..300 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        let mut forms: BTreeMap<String, String> = BTreeMap::new();
        for packet in case.bundle["sets"][0]["packets"].as_array().unwrap() {
            for entry in packet["entries"].as_array().unwrap() {
                if let (Some(name), Some(form)) = (entry["name"].as_str(), entry["signed"].as_str())
                {
                    forms.insert(name.to_string(), form.to_string());
                }
            }
        }
        for message in &case.messages {
            for (name, raw) in &message.record {
                if let (Some(form), Raw::Int(n)) = (forms.get(name), raw)
                    && *n < 0
                {
                    *negatives.entry(form.clone()).or_default() += 1;
                }
            }
        }
    }
    for form in ["sign_magnitude", "ones_complement"] {
        assert!(
            negatives.get(form).is_some_and(|count| *count >= 20),
            "too few negative {form} values: {negatives:?}"
        );
    }
}

/// The boot layouts the generated conformance cases draw always have boot
/// time and a correlation packet, and their correlation messages both
/// teach a boot instant and teach nothing (a clock's sentinel, a boot
/// instant outside years 0001 to 9999), binary and JSON.
#[test]
fn boot_layouts_always_correlate() {
    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;

    use super::time::CORRELATION_PACKET;
    use super::{boot_telemetry, json_boot_telemetry};

    for (name, strategy) in [
        ("binary", boot_telemetry()),
        ("json", json_boot_telemetry()),
    ] {
        let mut runner = TestRunner::deterministic();
        let (mut taught, mut nothing) = (0, 0);
        for _ in 0..200 {
            let case = strategy.new_tree(&mut runner).unwrap().current();
            let set = &case.bundle["sets"][0];
            assert_eq!(set["time"]["kind"], "boot", "{name}: {set}");
            assert_eq!(set["time"]["correlate"]["packet"], CORRELATION_PACKET);
            let packets = set["packets"].as_array().unwrap();
            assert!(
                packets.iter().any(|p| p["name"] == CORRELATION_PACKET),
                "{name}: {set}"
            );
            for message in &case.messages {
                match (message.packet == CORRELATION_PACKET, message.booted) {
                    (true, Some(_)) => taught += 1,
                    (true, None) => nothing += 1,
                    (false, booted) => assert_eq!(booted, None, "{name}: {}", message.packet),
                }
            }
        }
        assert!(
            taught >= 20 && nothing >= 20,
            "{name}: {taught} taught, {nothing} not"
        );
    }
}

/// A 32-bit float field's NaN keeps its sign, payload and signal bit both
/// ways (decoding.md §2.1, encoding.md §4); a binary64 NaN whose fraction
/// has nothing in its top 23 bits is written quiet, not as an infinity.
#[test]
fn binary32_nans_keep_their_bits() {
    for (single, double) in [
        (0x7F80_0001_u32, 0x7FF0_0000_2000_0000_u64),
        (0xFFC0_0001, 0xFFF8_0000_2000_0000),
        (0x7FC0_0000, 0x7FF8_0000_0000_0000),
    ] {
        assert_eq!(binary32(single).to_bits(), double, "{single:#010x}");
        assert_eq!(binary32_bits(f64::from_bits(double)), single);
    }
    assert_eq!(
        binary32_bits(f64::from_bits(0x7FF0_0000_0000_0001)),
        0x7FC0_0000
    );
    assert_eq!(
        binary32_bits(f64::from_bits(0xFFF0_0000_1FFF_FFFF)),
        0xFFC0_0000
    );
    assert_eq!(binary32_bits(1.5), 0x3FC0_0000);
    assert_eq!(binary32(0x3FC0_0000), 1.5);
}

/// The RFC 3339 reader reads what the writer writes, as §8 reads it: the
/// fraction cut to nanoseconds, a second of 60 the last nanosecond of
/// second 59, any offset; and refuses text that isn't an instant.
#[test]
fn rfc3339_text_reads_as_written() {
    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;

    use super::time::{read_rfc3339, rfc3339, rfc3339_form, within_years};

    let first = super::label((1, 1, 1), (0, 0, 0), 0);
    let last = super::label((9999, 12, 31), (23, 59, 59), SECOND - 1);
    let mut runner = TestRunner::deterministic();
    let strategy = (
        first - SECOND * 86_400..=last + SECOND * 86_400,
        rfc3339_form(),
    );
    for _ in 0..2000 {
        let (at, form) = strategy.new_tree(&mut runner).unwrap().current();
        if let Some((text, read)) = rfc3339(at, &form) {
            let expected = within_years(read).then_some(read);
            assert_eq!(read_rfc3339(&text), expected, "{text}");
        }
    }
    let instant = |text: &str| read_rfc3339(text).map(super::instant_text);
    // The examples decoding.md §8 gives.
    assert_eq!(
        instant("0000-12-31T23:00:00-02:00").as_deref(),
        Some("0001-01-01T01:00:00Z")
    );
    assert_eq!(instant("9999-12-31T23:59:59-01:00"), None);
    assert_eq!(
        instant("2016-12-31T23:59:60.5Z").as_deref(),
        Some("2016-12-31T23:59:59.999999999Z")
    );
    assert_eq!(
        instant("2026-06-01t14:00:00.1234567896+02:00").as_deref(),
        Some("2026-06-01T12:00:00.123456789Z")
    );
    assert_eq!(
        instant("2026-06-01 12:00:00z").as_deref(),
        Some("2026-06-01T12:00:00Z")
    );
    for refused in [
        "2026-02-29T00:00:00Z",
        "2026-13-01T00:00:00Z",
        "2026-06-01T24:00:00Z",
        "2026-06-01T12:00:61Z",
        "2026-06-01T12:00:00.Z",
        "2026-06-01T12:00:00+24:00",
        "2026-06-01T12:00:00",
        "2026-06-01T12:00Z",
        "1 June 2026",
    ] {
        assert_eq!(read_rfc3339(refused), None, "{refused}");
    }
}

/// A time conversion's instant against values worked out by hand from
/// `decoding.md` §7.1 and §8.1 (the same as the hand-written conformance
/// cases of `conformance/decoding/time_values.json`).
#[test]
fn a_time_conversion_gives_the_instants_worked_out_by_hand() {
    use super::Raw;
    use super::time::{Epoch, TimeMeaning, Unit};

    let count = |unit, fraction_bits, epoch: (i64, i64, i64), scale| TimeMeaning::Count {
        unit,
        fraction_bits,
        epoch: Epoch {
            text: String::new(),
            label: super::label(epoch, (0, 0, 0), 0),
        },
        scale,
    };
    let instant = |time: &TimeMeaning, raw: Raw| time.instant(&raw).map(super::instant_text);
    let cuc = count(Unit::S, 16, (1958, 1, 1), Scale::Tai);
    assert_eq!(
        instant(&cuc, Raw::Uint(0x80af_d2e5_4001)).as_deref(),
        Ok("2026-06-01T12:00:00.250015258Z")
    );
    assert_eq!(
        instant(&cuc, Raw::Uint(0x6efa_a524_8000)).as_deref(),
        Ok("2016-12-31T23:59:59.999999999Z")
    );
    assert_eq!(
        instant(&cuc, Raw::Uint(0)).as_deref(),
        Ok("1957-12-31T23:59:50Z")
    );
    let quarter = count(Unit::Ns, 2, (2026, 6, 1), Scale::Utc);
    assert_eq!(
        instant(&quarter, Raw::Int(-1)).as_deref(),
        Ok("2026-05-31T23:59:59.999999999Z")
    );
    let seconds = count(Unit::S, 0, (2026, 6, 1), Scale::Utc);
    assert_eq!(
        instant(&seconds, Raw::Float(1.5e-8)).as_deref(),
        Ok("2026-06-01T00:00:00.000000014Z")
    );
    assert_eq!(seconds.instant(&Raw::Float(f64::NAN)), Err("non_finite"));
    assert_eq!(seconds.instant(&Raw::Float(1e300)), Err("non_finite"));
    assert_eq!(seconds.instant(&Raw::Float(1e12)), Err("out_of_range"));
    assert_eq!(seconds.instant(&Raw::Uint(1 << 40)), Err("out_of_range"));
    let tt = count(Unit::S, 0, (2026, 6, 1), Scale::Tt);
    assert_eq!(
        instant(&tt, Raw::Uint(0)).as_deref(),
        Ok("2026-05-31T23:58:50.816Z")
    );
    assert_eq!(
        TimeMeaning::Text.instant(&Raw::Str("June".into())),
        Err("out_of_range")
    );
}

/// Time layouts reach every kind of time value the generator makes:
/// counts in binary fractions and whole units, elements and fields, text,
/// samples and unmapped fields' engineering values, and values that give
/// an instant, are out of range and aren't finite.
#[test]
fn time_layouts_reach_every_time_value() {
    use super::{json_time_telemetry, time_telemetry};

    for (strategy, json) in [(time_telemetry(), false), (json_time_telemetry(), true)] {
        reach(strategy, json);
    }
}

/// What [`time_layouts_reach_every_time_value`] checks of one generator's
/// layouts.
fn reach(strategy: proptest::strategy::BoxedStrategy<super::Telemetry>, json: bool) {
    use std::collections::BTreeSet;

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;

    use super::Expected;
    use crate::coverage::features;

    let mut runner = TestRunner::deterministic();
    let mut found = BTreeSet::new();
    let mut elements = false;
    let mut qualities = BTreeSet::new();
    let mut engineered = false;
    for _ in 0..300 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        found.extend(features(&case.bundle));
        elements |= element_time(&case.bundle);
        for message in &case.messages {
            for sample in &message.samples {
                if let Some(param) = case.bundle["catalog"]["params"].get(&sample.param)
                    && param["type"] == "time"
                {
                    qualities.insert(sample.quality);
                }
            }
            engineered |= message
                .engineering
                .iter()
                .any(|value| matches!(value.value, Expected::Time(_)));
        }
    }
    for feature in [
        "conversion:time",
        "conversion:time/text",
        "key:conversion.fraction_bits",
        "param_type:time",
    ] {
        assert!(
            found.contains(feature),
            "no time layout (json {json}) uses {feature}"
        );
    }
    assert!(
        elements,
        "no array's elements have a time conversion (json {json})"
    );
    for quality in ["good", "out_of_range", "non_finite", "invalid"] {
        assert!(
            qualities.contains(quality),
            "no time sample (json {json}) is {quality}: {qualities:?}"
        );
    }
    assert!(
        engineered,
        "no engineering value is an instant (json {json})"
    );
}

/// Whether an array's scalar elements have a time conversion.
fn element_time(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(fields) => {
            fields.get("kind").and_then(serde_json::Value::as_str) == Some("scalar")
                && fields
                    .get("conversion")
                    .is_some_and(|conversion| conversion["kind"] == "time")
                || fields.values().any(element_time)
        }
        serde_json::Value::Array(items) => items.iter().any(element_time),
        _ => false,
    }
}

/// Time reference layouts give a `time` conversion to every kind of field
/// read for its raw value: binary selectors of each kind, arrays' count
/// fields, fields that hold a string's or bytes' length,
/// a packet's length field and its `id`, and JSON selectors. Conditions
/// on those selectors hold and fail, a text selector holds an instant and
/// a letter, and an `id`'s engineering value is an instant.
#[test]
fn time_reference_layouts_reach_every_reference() {
    use super::{json_time_reference_telemetry, time_reference_telemetry};

    let binary = references(time_reference_telemetry());
    for role in [
        "selector:uint",
        "selector:int",
        "selector:string",
        "count",
        "length",
        "packet_length",
        "identify",
        "holds",
        "fails",
        "selector_instant",
        "selector_letter",
        "id_instant",
    ] {
        assert!(
            binary.contains(role),
            "no binary time reference layout reaches {role}: {binary:?}"
        );
    }
    let json = references(json_time_reference_telemetry());
    for role in [
        "selector:uint",
        "selector:int",
        "selector:string",
        "holds",
        "fails",
        "selector_instant",
        "selector_letter",
    ] {
        assert!(
            json.contains(role),
            "no JSON time reference layout reaches {role}: {json:?}"
        );
    }
}

/// What [`time_reference_layouts_reach_every_reference`] finds in one
/// generator's layouts.
fn references(
    strategy: proptest::strategy::BoxedStrategy<super::Telemetry>,
) -> std::collections::BTreeSet<&'static str> {
    use std::collections::{BTreeMap, BTreeSet};

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;
    use serde_json::Value;

    use super::Expected;

    // A container's fields with a time conversion, by name, and their
    // types.
    let timed = |entries: &[Value]| -> BTreeMap<String, String> {
        entries
            .iter()
            .filter(|entry| entry["kind"] == "field" && entry["conversion"]["kind"] == "time")
            .filter_map(|entry| {
                Some((
                    entry["name"].as_str()?.to_string(),
                    entry["type"].as_str()?.to_string(),
                ))
            })
            .collect()
    };
    let mut runner = TestRunner::deterministic();
    let mut found = BTreeSet::new();
    for _ in 0..200 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        let set = &case.bundle["sets"][0];
        // What reads a field in its own container (§5.4).
        each_container(set, &mut |entries| {
            let fields = timed(entries);
            for entry in entries {
                let mut selectors = Vec::new();
                condition_fields(&entry["when"], &mut selectors);
                for selector in selectors {
                    match fields.get(&selector).map(String::as_str) {
                        Some("uint") => found.insert("selector:uint"),
                        Some("int") => found.insert("selector:int"),
                        Some("string") => found.insert("selector:string"),
                        _ => false,
                    };
                }
                let timed_count = |count: &Value| {
                    count["kind"] == "field"
                        && count["field"]
                            .as_str()
                            .is_some_and(|f| fields.contains_key(f))
                };
                if timed_count(&entry["count"]) {
                    found.insert("count");
                }
                if entry["kind"] == "field" && timed_count(&entry["length"]) {
                    found.insert("length");
                }
            }
        });
        for packet in set["packets"].as_array().unwrap() {
            let entries = packet["entries"].as_array().unwrap();
            let fields = timed(entries);
            if packet["length"]["kind"] == "field"
                && packet["length"]["field"]
                    .as_str()
                    .is_some_and(|f| fields.contains_key(f))
            {
                found.insert("packet_length");
            }
            if packet["identify"]
                .as_object()
                .is_some_and(|keys| keys.keys().any(|key| fields.contains_key(key)))
            {
                found.insert("identify");
            }
            let messages = case
                .messages
                .iter()
                .filter(|message| packet["name"] == message.packet);
            for message in messages {
                for entry in entries {
                    let mut selectors = Vec::new();
                    condition_fields(&entry["when"], &mut selectors);
                    let Some(selector) = selectors.first() else {
                        continue;
                    };
                    let Some(ty) = fields.get(selector) else {
                        continue;
                    };
                    let present = message
                        .record
                        .iter()
                        .any(|(name, _)| entry["name"] == **name);
                    found.insert(if present { "holds" } else { "fails" });
                    let value = message.engineering.iter().find(|v| v.path == *selector);
                    if let (Some(value), "string") = (value, ty.as_str()) {
                        if matches!(value.value, Expected::Time(_)) {
                            found.insert("selector_instant");
                        } else if value.quality == "out_of_range" {
                            found.insert("selector_letter");
                        }
                    }
                }
                let id = message.engineering.iter().find(|value| value.path == "id");
                if id.is_some_and(|value| matches!(value.value, Expected::Time(_))) {
                    found.insert("id_instant");
                }
            }
        }
    }
    found
}

/// Pieced layouts give integer and float fields, elements and composites'
/// members piecewise conversions (IR 2.6, §7.1) with every kind of end,
/// gaps, segments of one value and both formulas, and their messages hold
/// raw values at each kind of end, in gaps and past them all.
#[test]
fn pieced_layouts_reach_every_end() {
    use super::{json_pieced_telemetry, pieced_telemetry};

    let roles = [
        "min",
        "above",
        "max",
        "below",
        "open_below",
        "open_above",
        "bounded_below",
        "bounded_above",
        "one_segment",
        "segments",
        "one_value",
        "half",
        "tenth",
        "linear",
        "poly",
        "integer",
        "float",
        "element",
        "member",
        "at_min",
        "at_above",
        "at_max",
        "at_below",
        "in_a_gap",
        "past_them_all",
        "in_a_segment",
    ];
    for (encoding, strategy) in [
        ("binary", pieced_telemetry()),
        ("JSON", json_pieced_telemetry()),
    ] {
        let found = pieces(strategy, &roles);
        for role in roles {
            assert!(
                found.contains(role),
                "no {encoding} pieced layout reaches {role}: {found:?}"
            );
        }
    }
}

/// What [`pieced_layouts_reach_every_end`] finds in one generator's
/// layouts and messages, up to the layout by which it has found `roles`.
fn pieces(
    strategy: proptest::strategy::BoxedStrategy<super::Telemetry>,
    roles: &[&str],
) -> std::collections::BTreeSet<&'static str> {
    use std::collections::BTreeSet;

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;
    use serde_json::Value;

    use super::Raw;

    let mut found = BTreeSet::new();
    let mut runner = TestRunner::deterministic();
    for _ in 0..600 {
        if roles.iter().all(|role| found.contains(role)) {
            break;
        }
        let case = strategy.new_tree(&mut runner).unwrap().current();
        for packet in case.bundle["sets"][0]["packets"].as_array().unwrap() {
            let members: Vec<&str> = packet["composites"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|composite| composite["members"].as_array().unwrap())
                .filter_map(Value::as_str)
                .collect();
            for entry in packet["entries"].as_array().into_iter().flatten() {
                let element = entry["kind"] == "array";
                let holder = if element { &entry["element"] } else { entry };
                let Some(segments) = holder["conversion"]["segments"].as_array() else {
                    continue;
                };
                let name = entry["name"].as_str().unwrap();
                if element {
                    found.insert("element");
                }
                if members.contains(&name) {
                    found.insert("member");
                }
                found.insert(if holder["type"] == "float" {
                    "float"
                } else {
                    "integer"
                });
                found.insert(if segments.len() == 1 {
                    "one_segment"
                } else {
                    "segments"
                });
                for segment in segments {
                    for end in ["min", "above", "max", "below"] {
                        if let Some(place) = segment[end].as_f64() {
                            found.insert(end);
                            let float = holder["type"] == "float";
                            if !float && place.fract() != 0.0 {
                                found.insert("half");
                            }
                            if float && (place * 4.0).fract() != 0.0 {
                                found.insert("tenth");
                            }
                        }
                    }
                    if segment.get("min").is_some() && segment["min"] == segment["max"] {
                        found.insert("one_value");
                    }
                    match segment["conversion"]["kind"].as_str() {
                        Some("linear") => found.insert("linear"),
                        _ => found.insert("poly"),
                    };
                }
                let lower = |s: &Value| s["min"].as_f64().or(s["above"].as_f64());
                let upper = |s: &Value| s["max"].as_f64().or(s["below"].as_f64());
                let first = lower(&segments[0]);
                let last = upper(&segments[segments.len() - 1]);
                found.insert(first.map_or("open_below", |_| "bounded_below"));
                found.insert(last.map_or("open_above", |_| "bounded_above"));
                for message in case.messages.iter().filter(|m| packet["name"] == *m.packet) {
                    let raw = message.record.iter().find(|(n, _)| n == name);
                    let raws: Vec<f64> = match raw.map(|(_, raw)| raw) {
                        Some(Raw::Array(items)) => items.iter().filter_map(double).collect(),
                        Some(raw) => double(raw).into_iter().collect(),
                        None => Vec::new(),
                    };
                    for raw in raws.into_iter().filter(|raw| raw.is_finite()) {
                        for (end, role) in [
                            ("min", "at_min"),
                            ("above", "at_above"),
                            ("max", "at_max"),
                            ("below", "at_below"),
                        ] {
                            if segments.iter().any(|s| s[end].as_f64() == Some(raw)) {
                                found.insert(role);
                            }
                        }
                        let past = first.is_some_and(|first| raw < first)
                            || last.is_some_and(|last| raw > last);
                        let held = segments.iter().any(|s| {
                            s["min"].as_f64().is_none_or(|min| min <= raw)
                                && s["above"].as_f64().is_none_or(|above| above < raw)
                                && s["max"].as_f64().is_none_or(|max| raw <= max)
                                && s["below"].as_f64().is_none_or(|below| raw < below)
                        });
                        found.insert(match (held, past) {
                            (true, _) => "in_a_segment",
                            (_, true) => "past_them_all",
                            _ => "in_a_gap",
                        });
                    }
                }
            }
        }
    }
    found
}

/// A raw number as the double a conversion reads.
fn double(raw: &super::Raw) -> Option<f64> {
    match raw {
        super::Raw::Uint(n) => Some(*n as f64),
        super::Raw::Int(n) => Some(*n as f64),
        super::Raw::Float(x) => Some(*x),
        _ => None,
    }
}

/// Listed layouts give composites an `invalid` (IR 2.6, §7.4): one list
/// and several, of zeros, of values that differ by member, and of integers
/// past 2^53, over integer and float members, held by fields, structs,
/// arrays and records. Their messages reach a list that makes a sample
/// `invalid` where no member has no reading, a float's negative zero among
/// them, its values in other members, all but one of them, and composites
/// a request can't give a value for ([`super::Unread`]).
#[test]
fn listed_layouts_reach_every_list() {
    use super::{json_listed_telemetry, listed_telemetry};

    let roles = [
        "one_list",
        "lists",
        "zeros",
        "differing",
        "wide",
        "field",
        "struct",
        "array",
        "record",
        "integer",
        "float",
        "negative_zero",
        "only_listed",
        "moved",
        "all_but_one",
        "unread",
    ];
    for (encoding, strategy) in [
        ("binary", listed_telemetry()),
        ("JSON", json_listed_telemetry()),
    ] {
        let found = listings(strategy, &roles);
        for role in roles {
            assert!(
                found.contains(role),
                "no {encoding} listed layout reaches {role}: {found:?}"
            );
        }
    }
}

/// What [`listed_layouts_reach_every_list`] finds in one generator's
/// layouts and messages, up to the layout by which it has found `roles`.
fn listings(
    strategy: proptest::strategy::BoxedStrategy<super::Telemetry>,
    roles: &[&str],
) -> std::collections::BTreeSet<&'static str> {
    use std::collections::BTreeSet;

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;
    use serde_json::Value;

    use super::{Expected, Raw};

    // The raw value at a record path.
    fn at<'r>(record: &'r [(String, Raw)], path: &str) -> Option<&'r Raw> {
        let (step, rest) = path.split_once('.').unwrap_or((path, ""));
        let (name, index) = step.split_once('[').unwrap_or((step, ""));
        let mut raw = &record.iter().find(|(n, _)| n == name)?.1;
        if let Some(index) = index.strip_suffix(']')
            && let Raw::Array(items) = raw
        {
            raw = items.get(index.parse::<usize>().ok()?)?;
        }
        match raw {
            Raw::Record(fields) if !rest.is_empty() => at(fields, rest),
            raw => Some(raw),
        }
    }
    let number = |raw: &Raw| match raw {
        Raw::Uint(n) => Some(i128::from(*n)),
        Raw::Int(n) => Some(i128::from(*n)),
        Raw::Float(x) if x.fract() == 0.0 && x.abs() < 1e15 => Some(*x as i128),
        _ => None,
    };
    let integer = |value: &Value| match value {
        Value::String(text) => text.parse::<i128>().ok(),
        value => value.as_i64().map(i128::from),
    };
    let mut found = BTreeSet::new();
    let mut runner = TestRunner::deterministic();
    for _ in 0..600 {
        if roles.iter().all(|role| found.contains(role)) {
            break;
        }
        let case = strategy.new_tree(&mut runner).unwrap().current();
        for packet in case.bundle["sets"][0]["packets"].as_array().unwrap() {
            for composite in packet["composites"].as_array().into_iter().flatten() {
                let Some(lists) = composite["invalid"].as_array() else {
                    continue;
                };
                let lists: Vec<Vec<i128>> = lists
                    .iter()
                    .map(|list| {
                        list.as_array()
                            .unwrap()
                            .iter()
                            .filter_map(integer)
                            .collect()
                    })
                    .collect();
                let members: Vec<&str> = composite["members"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(Value::as_str)
                    .collect();
                found.insert(if lists.len() == 1 {
                    "one_list"
                } else {
                    "lists"
                });
                for list in &lists {
                    assert_eq!(list.len(), members.len());
                    if list.iter().all(|n| *n == 0) {
                        found.insert("zeros");
                    }
                    if list.iter().any(|n| *n != list[0]) {
                        found.insert("differing");
                    }
                    if list.iter().any(|n| n.unsigned_abs() > 1 << 53) {
                        found.insert("wide");
                    }
                }
                let holder = match (members[0].contains('['), members[0].contains('.')) {
                    (false, false) => "field",
                    (false, true) => "struct",
                    (true, false) => "array",
                    (true, true) => "record",
                };
                for message in &case.messages {
                    if packet["name"] != message.packet.as_str() {
                        continue;
                    }
                    let raws: Vec<&Raw> = members
                        .iter()
                        .filter_map(|path| at(&message.record, path))
                        .collect();
                    let held: Vec<i128> = raws.iter().filter_map(|raw| number(raw)).collect();
                    if held.len() != members.len() {
                        continue;
                    }
                    let path = members.join(",");
                    let sample = message.samples.iter().find(|sample| sample.path == path);
                    let quality = sample.map(|sample| sample.quality);
                    if lists.contains(&held) {
                        assert_eq!(quality, Some("invalid"), "{message:?}");
                        found.insert(holder);
                        for raw in &raws {
                            found.insert(match raw {
                                Raw::Float(x) if *x == 0.0 && x.is_sign_negative() => {
                                    "negative_zero"
                                }
                                Raw::Float(_) => "float",
                                _ => "integer",
                            });
                        }
                        let alone = message.engineering.iter().all(|value| {
                            !members.contains(&value.path.as_str()) || value.quality != "invalid"
                        });
                        if alone {
                            found.insert("only_listed");
                        }
                    } else if quality == Some("good") {
                        for list in &lists {
                            let mut moved = list.clone();
                            moved.rotate_left(1);
                            if moved == held {
                                found.insert("moved");
                            }
                            let apart = list.iter().zip(&held).filter(|(a, b)| a != b);
                            if apart.count() == 1 {
                                found.insert("all_but_one");
                            }
                        }
                    }
                }
            }
        }
        let encoded = case.messages.iter().filter_map(|m| m.encoded.as_ref());
        for unread in encoded.flat_map(|encoded| &encoded.unread) {
            if matches!(unread.value, Expected::Vector { .. }) {
                found.insert("unread");
            }
        }
    }
    found
}

/// Marked layouts give fields an `invalid_when` (IR 2.6, §7.2) on a new
/// flag before them and after them, on a selector or flag shared with
/// what's before them, and on their own raw value (a conditional field's
/// and text too, and in JSON an optional field's), in packets, struct
/// entries and the records of arrays, and on a composite's members, some
/// beside sentinels; binary ones on count fields and fields that hold a
/// length too. Their messages reach tests that hold and fail, a count or
/// length with no reading, a composite with no reading for its member's,
/// and fields a request can't give a param's value for
/// ([`super::Unread`]).
#[test]
fn marked_layouts_reach_every_mark() {
    use super::{json_marked_telemetry, marked_telemetry};

    let both = [
        "packet",
        "struct",
        "record",
        "before",
        "after",
        "shared",
        "itself",
        "itself_conditional",
        "member",
        "sentinels",
        "holds",
        "fails",
        "member_holds",
        "unread",
    ];
    let binary = marks(marked_telemetry());
    for role in both
        .into_iter()
        .chain(["itself_text", "count", "length", "counted_holds"])
    {
        assert!(
            binary.contains(role),
            "no binary marked layout reaches {role}: {binary:?}"
        );
    }
    let json = marks(json_marked_telemetry());
    for role in both.into_iter().chain(["itself_optional", "itself_text"]) {
        assert!(
            json.contains(role),
            "no JSON marked layout reaches {role}: {json:?}"
        );
    }
}

/// What [`marked_layouts_reach_every_mark`] finds in one generator's
/// layouts.
fn marks(
    strategy: proptest::strategy::BoxedStrategy<super::Telemetry>,
) -> std::collections::BTreeSet<&'static str> {
    use std::collections::BTreeSet;

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;
    use serde_json::{Map, Value};

    // The struct type of a struct entry, or of an array's innermost
    // element when that's a record.
    fn type_of(entry: &Value) -> Option<&str> {
        let mut element = entry;
        while element["kind"] == "array" {
            element = &element["element"];
        }
        match element["kind"].as_str() {
            Some("struct") if element == entry => entry["struct"].as_str(),
            Some("struct") => element["name"].as_str(),
            _ => None,
        }
    }
    // The entry at a record path, through structs and records.
    fn entry_at<'v>(
        entries: &'v [Value],
        types: &'v Map<String, Value>,
        path: &str,
    ) -> Option<&'v Value> {
        let mut entries = entries;
        let mut steps = path.split('.').peekable();
        while let Some(step) = steps.next() {
            let name = step.split('[').next().unwrap_or(step);
            let entry = entries.iter().find(|entry| entry["name"] == name)?;
            if steps.peek().is_none() {
                return Some(entry);
            }
            entries = types.get(type_of(entry)?)?["entries"].as_array()?;
        }
        None
    }
    // The fields a container's counts and lengths read.
    fn counted(value: &Value, counts: &mut BTreeSet<String>, lengths: &mut BTreeSet<String>) {
        match value {
            Value::Object(map) => {
                for (key, inner) in map {
                    if inner["kind"] == "field"
                        && let Some(field) = inner["field"].as_str()
                    {
                        match key.as_str() {
                            "count" => counts.insert(field.to_string()),
                            "length" => lengths.insert(field.to_string()),
                            _ => false,
                        };
                    }
                    counted(inner, counts, lengths);
                }
            }
            Value::Array(items) => items.iter().for_each(|i| counted(i, counts, lengths)),
            _ => {}
        }
    }
    let marked = |entry: &Value| entry["kind"] == "field" && entry.get("invalid_when").is_some();

    let mut runner = TestRunner::deterministic();
    let mut found = BTreeSet::new();
    for _ in 0..200 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        let set = &case.bundle["sets"][0];
        // Count and length fields are named for what they count or
        // measure, so a name is one wherever it is.
        let (mut counts, mut lengths) = (BTreeSet::new(), BTreeSet::new());
        counted(set, &mut counts, &mut lengths);
        let empty = Map::new();
        let types = set["types"].as_object().unwrap_or(&empty);
        let mut records = BTreeSet::new();
        let mut containers: Vec<(&[Value], &str)> = Vec::new();
        for packet in set["packets"].as_array().unwrap() {
            containers.push((packet["entries"].as_array().unwrap(), "packet"));
        }
        for container in set["packets"]
            .as_array()
            .unwrap()
            .iter()
            .chain(types.values())
        {
            for entry in container["entries"].as_array().unwrap() {
                if entry["kind"] == "array"
                    && let Some(ty) = type_of(entry)
                {
                    records.insert(ty.to_string());
                }
            }
        }
        for (name, ty) in types {
            let role = if records.contains(name) {
                "record"
            } else {
                "struct"
            };
            containers.push((ty["entries"].as_array().unwrap(), role));
        }
        for (entries, role) in containers {
            for (position, entry) in entries.iter().enumerate() {
                if !marked(entry) {
                    continue;
                }
                found.insert(role);
                if entry.get("invalid").is_some() {
                    found.insert("sentinels");
                }
                let name = entry["name"].as_str().unwrap();
                if counts.contains(name) {
                    found.insert("count");
                }
                if lengths.contains(name) {
                    found.insert("length");
                }
                let mut read = Vec::new();
                condition_fields(&entry["invalid_when"], &mut read);
                for flag in read {
                    if flag == name {
                        found.insert("itself");
                        if entry.get("when").is_some() {
                            found.insert("itself_conditional");
                        }
                        if entry["optional"] == true {
                            found.insert("itself_optional");
                        }
                        if entry["type"] == "string" {
                            found.insert("itself_text");
                        }
                    } else if flag == format!("{name}_flag") {
                        let at = entries.iter().position(|e| e["name"] == *flag).unwrap();
                        found.insert(if at < position { "before" } else { "after" });
                    } else {
                        found.insert("shared");
                    }
                }
            }
        }
        for packet in set["packets"].as_array().unwrap() {
            let entries = packet["entries"].as_array().unwrap();
            let member = |path: &str| entry_at(entries, types, path).is_some_and(marked);
            for composite in packet["composites"].as_array().into_iter().flatten() {
                let paths = composite["members"].as_array().unwrap();
                if paths.iter().any(|path| member(path.as_str().unwrap())) {
                    found.insert("member");
                }
            }
            let messages = case
                .messages
                .iter()
                .filter(|message| packet["name"] == message.packet);
            for message in messages {
                for value in &message.engineering {
                    let Some(entry) = entry_at(entries, types, &value.path) else {
                        continue;
                    };
                    if marked(entry) && entry.get("invalid").is_none() {
                        let holds = value.quality == "invalid";
                        found.insert(if holds { "holds" } else { "fails" });
                        let name = entry["name"].as_str().unwrap_or_default();
                        if holds && (counts.contains(name) || lengths.contains(name)) {
                            found.insert("counted_holds");
                        }
                    }
                }
                // A composite of fields with no reading though none has
                // sentinels: a member's invalid_when holds.
                for sample in &message.samples {
                    let members: Vec<Option<&Value>> = sample
                        .path
                        .split(',')
                        .map(|path| entry_at(entries, types, path))
                        .collect();
                    let held = members.len() > 1
                        && sample.quality == "invalid"
                        && members.iter().any(|e| e.is_some_and(marked))
                        && members.iter().all(|e| {
                            e.is_some_and(|e| e["kind"] == "field" && e.get("invalid").is_none())
                        });
                    if held {
                        found.insert("member_holds");
                    }
                }
                if message
                    .encoded
                    .as_ref()
                    .is_some_and(|encoded| !encoded.unread.is_empty())
                {
                    found.insert("unread");
                }
            }
        }
    }
    found
}

/// Calls `visit` with the entries of each container a value holds: its
/// packets' and struct types'.
fn each_container(value: &serde_json::Value, visit: &mut dyn FnMut(&[serde_json::Value])) {
    match value {
        serde_json::Value::Object(map) => {
            if let Some(serde_json::Value::Array(entries)) = map.get("entries") {
                visit(entries);
            }
            map.values().for_each(|inner| each_container(inner, visit));
        }
        serde_json::Value::Array(items) => {
            items.iter().for_each(|inner| each_container(inner, visit))
        }
        _ => {}
    }
}

/// The fields a condition compares, in order.
fn condition_fields(condition: &serde_json::Value, fields: &mut Vec<String>) {
    if let Some(field) = condition["field"].as_str() {
        fields.push(field.to_string());
    }
    if let Some(inner) = condition.get("condition") {
        condition_fields(inner, fields);
    }
    for inner in condition["conditions"].as_array().into_iter().flatten() {
        condition_fields(inner, fields);
    }
}

/// Checksum-order layouts store CRCs and sums wider than a byte in the
/// other byte order than their family's, which they name (IR 2.6, §5.6),
/// in families of both orders, at an offset too and beside a checksum left
/// in the family's; never an 8-bit checksum or `iso8473`, and never the
/// family's own order spelled; about three in four of the checksums that
/// may have an order are flipped, the one that ends a body among them.
/// Their damaged messages reach a flipped checksum failing.
#[test]
fn checksum_order_layouts_reach_every_order() {
    use std::collections::{BTreeMap, BTreeSet};

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;
    use serde_json::Value;

    use super::{Problem, checksum_order_damaged, checksum_order_telemetry};

    let mut runner = TestRunner::deterministic();
    let mut found: BTreeMap<String, usize> = BTreeMap::new();
    let mut note = |label: String| *found.entry(label).or_default() += 1;
    let (mut orderable, mut flipped_count) = (0, 0);
    for (strategy, damaged) in [
        (checksum_order_telemetry(), false),
        (checksum_order_damaged(), true),
    ] {
        for _ in 0..300 {
            let case = strategy.new_tree(&mut runner).unwrap().current();
            let family = case.bundle["families"][0]["byte_order"]
                .as_str()
                .unwrap_or("big")
                .to_string();
            // Each packet's flipped checksums, by name.
            let mut flipped: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for packet in case.bundle["sets"][0]["packets"].as_array().unwrap() {
                let name = packet["name"].as_str().unwrap_or("").to_string();
                let sums: Vec<&Value> = packet["entries"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|entry| entry["kind"] == "checksum")
                    .collect();
                for sum in &sums {
                    let kind = sum["algorithm"]["kind"].as_str().unwrap_or("");
                    let width = sum["algorithm"]["width"].as_u64().unwrap_or(0);
                    if matches!(kind, "crc" | "sum") && width > 8 {
                        orderable += 1;
                    }
                    let Some(order) = sum["byte_order"].as_str() else {
                        continue;
                    };
                    flipped_count += 1;
                    assert_ne!(order, family, "the family's order spelled: {sum}");
                    assert!(
                        matches!(kind, "crc" | "sum") && width > 8,
                        "an order on a checksum that has none: {sum}"
                    );
                    note(format!("{kind} in a {family} family"));
                    if sum.get("offset_bits").is_some() {
                        note("at an offset".to_string());
                    }
                    if let Some(entry) = sum["name"].as_str() {
                        flipped
                            .entry(name.clone())
                            .or_default()
                            .insert(entry.to_string());
                    }
                }
                let ordered = |sum: &&&Value| sum.get("byte_order").is_some();
                if sums.iter().any(|sum| ordered(&sum)) && !sums.iter().all(|sum| ordered(&sum)) {
                    note("beside one in the family's order".to_string());
                }
            }
            for message in &case.messages {
                let Some(damage) = &message.damage else {
                    continue;
                };
                let at_flipped = flipped
                    .get(&message.packet)
                    .is_some_and(|names| names.contains(&damage.failure.path));
                if damaged
                    && at_flipped
                    && matches!(damage.failure.problem, Problem::BadChecksum { .. })
                {
                    note("bad_checksum at a flipped checksum".to_string());
                }
            }
        }
    }
    // Three in four are drawn: a checksum the picks miss would pull it down.
    let share = 100 * flipped_count / orderable.max(1);
    assert!(
        (60..=90).contains(&share),
        "{flipped_count} of {orderable} checksums that may have an order are flipped"
    );
    for label in [
        "crc in a big family",
        "crc in a little family",
        "sum in a big family",
        "sum in a little family",
        "at an offset",
        "beside one in the family's order",
        "bad_checksum at a flipped checksum",
    ] {
        let count = found.get(label).copied().unwrap_or(0);
        assert!(
            count >= 5,
            "checksum-order layouts reach {label} {count} times: {found:?}"
        );
    }
}
