//! The features of the IR a bundle uses, by name, and the list of every
//! feature there is ([`REQUIRED`]). The full fixture must use them all
//! (`crates/mdl/tests/coverage.rs`), and so must the generators.
//!
//! When the IR gains a kind or an option, add it to `REQUIRED`, to the
//! fixture, and to the generators.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

/// Every feature, as `features` names them: `holder:kind` for each kind of
/// tagged object, `key:holder.name` for each key worth naming, and each
/// enumerated value by what it enumerates.
pub const REQUIRED: &[&str] = &[
    // Entries and their elements.
    "entry:field",
    "entry:array",
    "entry:struct",
    "entry:padding",
    "entry:align",
    "entry:checksum",
    "element:scalar",
    "element:struct",
    "element:array",
    "key:element.count",
    "field_type:uint",
    "field_type:int",
    "field_type:float",
    "field_type:bool",
    "field_type:string",
    "field_type:bytes",
    // UTF-8 is the default text encoding, which the IR refuses to spell.
    "text:ascii",
    "text:latin1",
    // Two's complement is the default, which the IR refuses to spell.
    "signed:sign_magnitude",
    "signed:ones_complement",
    "key:entry.byte_order",
    "key:entry.signed",
    "key:entry.offset_bits",
    "key:entry.pointer",
    "key:entry.optional",
    "key:entry.invalid",
    "key:entry.invalid_when",
    "key:entry.when",
    "key:entry.sample_interval_ms",
    "key:entry.canonical",
    "key:entry.unit",
    "key:entry.conversion",
    "key:entry.text",
    "key:entry.value",
    "key:entry.argument",
    "key:entry.inverse",
    "key:entry.target",
    "key:entry.link",
    "key:entry.from_bits",
    "key:element.byte_order",
    "key:element.signed",
    "key:element.length",
    "key:element.text",
    "key:element.conversion",
    "key:element.unit",
    "key:element.invalid",
    "key:element.inverse",
    "scalar:string_integer",
    // Lengths and counts: a packet's or command packet's own length, then
    // an entry's.
    "packet_length:exact",
    "packet_length:at_least",
    "packet_length:field",
    "key:packet_length.multiply",
    "key:packet_length.add",
    "length:fixed",
    "length:fixed/terminator",
    "length:fixed/leading_size_bits",
    "length:field",
    "length:field/terminator",
    "length:field/leading_size_bits",
    "length:terminator",
    "length:remaining",
    "count:fixed",
    "count:field",
    "count:remaining",
    "key:length.multiply",
    "key:length.add",
    "key:count.add",
    // Conditions.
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
    // Conversions, and the inverses commands encode through.
    "conversion:linear",
    "conversion:poly",
    "conversion:states",
    "conversion:table",
    "conversion:table/step",
    "conversion:table/extrapolate",
    "conversion:spline",
    "conversion:spline/extrapolate",
    // A time conversion that counts from an epoch (IR 2.6), in binary
    // fractions of its unit, and one that reads RFC 3339 text.
    "conversion:time",
    "key:conversion.fraction_bits",
    "conversion:time/text",
    // A conversion for each segment of raw values (IR 2.6), with each kind
    // of end.
    "conversion:piecewise",
    "key:segment.min",
    "key:segment.above",
    "key:segment.max",
    "key:segment.below",
    "inverse:linear",
    "inverse:poly",
    "inverse:piecewise",
    // Checksums.
    "checksum:crc",
    "checksum:crc/reflected",
    "checksum:sum",
    "checksum:xor",
    "checksum:iso8473",
    // A checksum stored in its own byte order (IR 2.6).
    "entry:checksum/byte_order",
    // Families.
    "encoding:binary",
    "encoding:json",
    "byte_order:big",
    "byte_order:little",
    // Most significant first is the default, which the IR refuses to
    // spell.
    "bit_order:lsb_first",
    "locator:bits",
    "locator:metadata",
    "locator:path",
    "locator:fixed",
    // An alias read from whole bytes (IR 2.6), as hex or a UUID.
    "locator:bytes",
    "form:hex",
    "form:uuid",
    "key:family.metadata",
    "key:family.link",
    "key:family.version",
    // Sets and packets.
    "key:set.version",
    "key:set.types",
    "key:set.time",
    "key:set.commands",
    "key:packet.identify",
    // Identify keys that match a set of values (IR 2.6): any but one, any
    // of a list, or a range with either bound; and a key on a top-level
    // bytes field.
    "identify:ne",
    "identify:in",
    "identify:range",
    "key:identify.min",
    "key:identify.max",
    "identify_key:bytes",
    // An identify constant typed as an integer (IR 2.7).
    "identify_constant:integer",
    // A set's version typed as one, which a `path` version locator reads.
    "set_version:integer",
    "key:packet.composites",
    "key:composite.invalid",
    "key:packet.time_field",
    // Time.
    "time:cuc",
    "time:iso8601",
    "time:boot",
    "time:boot/correlate",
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
    // The catalog.
    "param_type:f64",
    "param_type:i64",
    "param_type:u64",
    "param_type:bool",
    "param_type:str",
    "param_type:bytes",
    "param_type:enum",
    "param_type:vec3",
    "param_type:quat",
    "param_type:time",
    "frame:ECEF",
    "frame:ECI_J2000",
    "frame:BODY",
    "frame:NED",
    "frame:ENU",
    "frame:GEODETIC",
    "key:param.unit",
    "key:param.frame",
    "key:param.description",
    "key:param.deprecated",
    "key:limits.red_low",
    "key:limits.yellow_low",
    "key:limits.yellow_high",
    "key:limits.red_high",
    "key:command.description",
    "key:command.deprecated",
    "key:argument.unit",
    "key:argument.states",
    "key:argument.range",
    "range:string_integer",
    "key:argument.list",
    "key:list.each",
    "key:argument.description",
    "default:bool",
    "default:int",
    "default:float",
    "default:str",
    "default:list",
    // Command packets.
    "key:command_packet.metadata",
    "key:command_packet.arguments",
    "key:command_packet.length",
    // A command packet's optional field (IR 2.7), which only its packet
    // tells apart from telemetry's.
    "command_field:optional",
    // A bytes field's constant (IR 2.6).
    "entry:field/bytes_value",
    "key:packet_argument.unit",
    // The one unit IR 2.0 didn't have.
    "unit:gauss",
    "key:packet_argument.range",
    "key:packet_argument.states",
    "key:packet_argument.default",
    "key:packet_argument.required",
    // A command packet's significance and verifiers. The fixture's command
    // packets are fixed by the fuzz targets' input layouts, and those of
    // IR 2.5's one set, sink_v1, give three of the six levels; the shape
    // generator gives all six.
    "key:command_packet.significance",
    "key:significance.reason",
    "level:warning",
    "level:distress",
    "level:critical",
    "key:command_packet.verifiers",
    "key:verifier.description",
    "stage:transferred_to_range",
    "stage:sent_from_range",
    "stage:received",
    "stage:accepted",
    "stage:queued",
    "stage:execution",
    "stage:complete",
    "stage:failed",
    "verifier_condition:compare",
    "verifier_condition:all",
    "verifier_condition:any",
    "verifier_condition:packet",
    "verifier_condition:change",
    "relative_to:release",
    "relative_to:last_passed",
];

/// The features `value`, a bundle, uses.
pub fn features(value: &Value) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    walk(value, "", "", &mut found);
    found
}

/// What the objects under `key` are, given what holds them.
fn holder(key: &str, owner: &str) -> String {
    match key {
        "" => "bundle",
        "families" => "family",
        "sets" => "set",
        "packets" => "packet",
        "commands" if owner == "set" => "command_packet",
        "verifiers" if owner == "command_packet" => "verifier",
        // A verifier's condition, kept apart from an entry's.
        "when" if owner == "verifier" => "verifier_condition",
        "conditions" if owner == "verifier_condition" => "verifier_condition",
        "arguments" => "argument",
        "composites" => "composite",
        "entries" => "entry",
        "when" | "invalid_when" | "condition" | "conditions" => "condition",
        "algorithm" => "checksum",
        "alias" | "version" => "locator",
        // A packet's own length, kept apart from an entry's.
        "length" if owner == "packet" || owner == "command_packet" => "packet_length",
        "points" => "point",
        "segments" => "segment",
        other => other,
    }
    .to_string()
}

/// The holder of a map's values, for maps keyed by names people choose,
/// whose keys say nothing about the features in use.
fn name_map(key: &str, owner: &str) -> Option<&'static str> {
    match (key, owner) {
        ("params", "catalog") => Some("param"),
        ("commands", "catalog") => Some("command"),
        ("types", "set") => Some("struct_type"),
        ("identify", "packet") => Some("identify"),
        ("metadata", "command_packet") => Some("metadata"),
        ("arguments", "command_packet") => Some("packet_argument"),
        _ => None,
    }
}

fn walk(value: &Value, key: &str, owner: &str, found: &mut BTreeSet<String>) {
    match value {
        Value::Array(items) => {
            for item in items {
                walk(item, key, owner, found);
            }
        }
        Value::Object(fields) => match name_map(key, owner) {
            Some(member) => {
                for inner in fields.values() {
                    scalar(inner, found);
                    if let Value::Object(fields) = inner {
                        // An identify key's set of values (IR 2.6).
                        if let ("identify", Some(kind)) =
                            (member, fields.get("kind").and_then(Value::as_str))
                        {
                            tagged(fields, member, kind, found);
                        }
                        if member == "identify" && holds_a_typed_integer(fields) {
                            found.insert("identify_constant:integer".to_string());
                        }
                        walk_fields(fields, member, found);
                    }
                }
            }
            // A set's version that is an object is an integer typed as one
            // (IR 2.7), where a family's is its locator.
            None if key == "version" && owner == "set" => {
                if fields.contains_key("integer") {
                    found.insert("set_version:integer".to_string());
                }
            }
            None => {
                let what = holder(key, owner);
                if let Some(kind) = fields.get("kind").and_then(Value::as_str) {
                    tagged(fields, &what, kind, found);
                }
                if what == "packet" && keys_a_bytes_field(fields) {
                    found.insert("identify_key:bytes".to_string());
                }
                if what == "command_packet" && has_an_optional_field(fields) {
                    found.insert("command_field:optional".to_string());
                }
                walk_fields(fields, &what, found);
            }
        },
        _ => {}
    }
}

fn walk_fields(fields: &Map<String, Value>, what: &str, found: &mut BTreeSet<String>) {
    for (name, inner) in fields {
        note(name, inner, what, found);
        walk(inner, name, what, found);
    }
}

/// A tagged object's kind, and the options worth naming with it.
fn tagged(fields: &Map<String, Value>, what: &str, kind: &str, found: &mut BTreeSet<String>) {
    found.insert(format!("{what}:{kind}"));
    if fields.get("interpolation").and_then(Value::as_str) == Some("step") {
        found.insert(format!("{what}:{kind}/step"));
    }
    if fields.get("extrapolate") == Some(&Value::Bool(true)) {
        found.insert(format!("{what}:{kind}/extrapolate"));
    }
    if fields.get("reflect_in") == Some(&Value::Bool(true))
        || fields.get("reflect_out") == Some(&Value::Bool(true))
    {
        found.insert(format!("{what}:{kind}/reflected"));
    }
    for option in ["terminator", "leading_size_bits", "week_bits", "correlate"] {
        if fields.contains_key(option) {
            found.insert(format!("{what}:{kind}/{option}"));
        }
    }
    // A time conversion with no epoch reads text rather than a count.
    if what == "conversion" && kind == "time" && !fields.contains_key("epoch") {
        found.insert(format!("{what}:{kind}/text"));
    }
    // A checksum in its own byte order, and a bytes field's constant (IR
    // 2.6); a field's byte order and constant are features of their own.
    if what == "entry" && kind == "checksum" && fields.contains_key("byte_order") {
        found.insert(format!("{what}:{kind}/byte_order"));
    }
    if what == "entry"
        && kind == "field"
        && fields.get("type").and_then(Value::as_str) == Some("bytes")
        && fields.contains_key("value")
    {
        found.insert(format!("{what}:{kind}/bytes_value"));
    }
}

/// Whether one of a packet's identify keys names one of its top-level
/// bytes fields (IR 2.6), which only the field's type tells apart from
/// any other key.
fn keys_a_bytes_field(packet: &Map<String, Value>) -> bool {
    let Some(identify) = packet.get("identify").and_then(Value::as_object) else {
        return false;
    };
    let entries = packet
        .get("entries")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    entries.iter().any(|entry| {
        entry["kind"] == "field"
            && entry["type"] == "bytes"
            && entry["name"]
                .as_str()
                .is_some_and(|name| identify.contains_key(name))
    })
}

/// Whether an identify key's value is, or its set holds, an integer typed
/// as one (IR 2.7): the value, a set's `value`, or one of its `values`.
fn holds_a_typed_integer(value: &Map<String, Value>) -> bool {
    let typed = |constant: &Value| constant.get("integer").is_some();
    value.contains_key("integer")
        || value.get("value").is_some_and(typed)
        || value
            .get("values")
            .and_then(Value::as_array)
            .is_some_and(|values| values.iter().any(typed))
}

/// Whether a field at the top of a command packet is optional (IR 2.7).
fn has_an_optional_field(packet: &Map<String, Value>) -> bool {
    let entries = packet
        .get("entries")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    entries
        .iter()
        .any(|entry| entry["kind"] == "field" && entry["optional"] == true)
}

/// Whether a value says anything: not null, false or empty.
fn given(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
        _ => true,
    }
}

/// An integer past 2^53 - 1 where the IR holds a scalar is written as a
/// string, which canonical JSON keeps exact.
fn scalar(value: &Value, found: &mut BTreeSet<String>) {
    const SAFE: i128 = (1 << 53) - 1;
    let past_safe = |text: &str| text.parse::<i128>().is_ok_and(|n| n.abs() > SAFE);
    let strings: Vec<&str> = match value {
        Value::String(text) => vec![text.as_str()],
        Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if strings.into_iter().any(past_safe) {
        found.insert("scalar:string_integer".to_string());
    }
}

/// What one key of an object held by `owner` says about the features in
/// use.
fn note(name: &str, value: &Value, owner: &str, found: &mut BTreeSet<String>) {
    if given(value) && name != "kind" && name != "name" {
        found.insert(format!("key:{owner}.{name}"));
    }
    if matches!(name, "invalid" | "value" | "values" | "raw") {
        scalar(value, found);
    }
    // A range end past ±(2^53 − 1), which only an integer argument's is.
    if owner == "range"
        && matches!(name, "min" | "max")
        && value
            .as_str()
            .is_some_and(|text| text.parse::<i128>().is_ok_and(|n| n.to_string() == text))
    {
        found.insert("range:string_integer".to_string());
    }
    if name == "unit" && value.as_str().is_some_and(crate::names_gauss) {
        found.insert("unit:gauss".to_string());
    }
    let Some(text) = value.as_str() else {
        if name == "default" {
            let literal = match value {
                Value::Bool(_) => "bool",
                Value::Number(n) if n.is_i64() || n.is_u64() => "int",
                Value::Number(_) => "float",
                Value::Array(_) => "list",
                _ => "other",
            };
            found.insert(format!("default:{literal}"));
        }
        return;
    };
    let enumerated = match (name, owner) {
        ("type", "entry" | "element") => "field_type",
        ("type", "param" | "argument") => "param_type",
        ("unit", "time") | ("clock_unit", _) => "time_unit",
        ("default", _) => "default",
        (
            "op" | "scale" | "frame" | "text" | "encoding" | "byte_order" | "bit_order" | "signed",
            _,
        ) => name,
        ("form", "locator") => name,
        ("level", "significance") | ("stage", "verifier") | ("relative_to", "window") => name,
        _ => return,
    };
    let text = if enumerated == "default" { "str" } else { text };
    found.insert(format!("{enumerated}:{text}"));
}

#[cfg(test)]
mod tests;
