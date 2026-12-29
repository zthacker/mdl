//! Generators of MDL IR for the workspace's property tests. Never
//! published: it has no API to keep stable, and each crate's integration
//! tests (and the fuzz crate) use it as a dev-dependency.
//!
//! Generators produce IR JSON, the form every frontend reads, rather than
//! IR values: the IR's types are `#[non_exhaustive]`, so no crate but
//! `mdl` can build them, and JSON is what a round trip compares anyway.
//!
//! - [`shape`]: any bundle the IR's shape allows, valid or not, spelled as
//!   the IR writes it.
//! - [`coverage`]: the features of the IR a bundle uses, and the list of
//!   them all, which the full fixture and the generators must each reach.
//! - [`layout`]: valid layouts and messages packed for them by this
//!   crate's own reading of the decoding spec, with what each decodes to;
//!   [`layout::command`], command layouts and requests, with the payload
//!   each encodes to by the encoding spec and what it decodes back to.
//! - [`bindings`]: bindings files, with what they resolve to and the
//!   diagnostics a reader gives them.
//! - [`conformance`]: decoding conformance cases written from [`layout`]'s
//!   layouts, which the `conformance` binary writes to
//!   `conformance/decoding/oracle/` (`spec/conformance.md` §2.3).

pub mod bindings;
mod checksum;
pub mod conformance;
pub mod coverage;
pub mod layout;
pub mod shape;

use std::collections::BTreeSet;

use serde_json::Value;

/// The IR version a bundle's sets need, which it states as a document
/// does: 2.7 if a command packet's field is `optional` or an identify
/// constant or a set's version is typed as an integer, 2.6 if a field or element has a `time` or `piecewise` conversion
/// or a `piecewise` inverse, an identify key matches a set of values or
/// names a top-level bytes field, a bytes field holds a constant, a
/// checksum names its own byte order, a field has an `invalid_when`, a
/// composite lists invalid values, an entry is an align, or a unit names
/// the gauss, 2.5 if a
/// buffer holds a size tag, a buffer a length field gives holds a
/// terminator, an array's elements are arrays, a packet holds its own
/// length in a field or a command packet has a length, a significance or
/// verifiers, 2.4 if a telemetry entry has an `inverse` or a field holds a
/// link value (`link`), 2.3 if a command packet's argument lists the
/// states it accepts or says whether it's required, 2.2 if a command
/// packet has `arguments` of its own (a map, where a catalog command's are
/// a list), 2.1 if a `signed` key is anywhere in them, else 2.0.
pub(crate) fn version_for(sets: &Value) -> &'static str {
    // A packet's composite that lists invalid values (IR 2.6).
    let composite_invalid = |composites: &Value| {
        composites.as_array().is_some_and(|composites| {
            composites.iter().any(|composite| {
                composite
                    .get("invalid")
                    .and_then(Value::as_array)
                    .is_some_and(|invalid| !invalid.is_empty())
            })
        })
    };
    fn uses(value: &Value, key: &str, holds: fn(&Value) -> bool) -> bool {
        match value {
            Value::Object(map) => {
                map.get(key).is_some_and(holds) || map.values().any(|v| uses(v, key, holds))
            }
            Value::Array(items) => items.iter().any(|v| uses(v, key, holds)),
            _ => false,
        }
    }
    // A command packet's argument that lists the states it accepts, or
    // says whether it's required.
    let uses_2_3 = |arguments: &Value| {
        arguments.as_object().is_some_and(|arguments| {
            arguments
                .values()
                .any(|limits| limits.get("states").is_some() || limits.get("required").is_some())
        })
    };
    // A size tag in a buffer, or a terminator in one a length field gives.
    let uses_2_5 = |length: &Value| {
        length.get("leading_size_bits").is_some()
            || (length["kind"] == "field" && length.get("terminator").is_some())
    };
    let telemetry_inverse = sets
        .as_array()
        .is_some_and(|sets| sets.iter().any(telemetry_inverse));
    let trailing = sets
        .as_array()
        .is_some_and(|sets| sets.iter().any(trailing));
    let packet_length = sets
        .as_array()
        .is_some_and(|sets| sets.iter().any(packet_length));
    let command_checks = sets
        .as_array()
        .is_some_and(|sets| sets.iter().any(command_checks));
    // An identify key that matches a set of values.
    let identify_set = |identify: &Value| {
        identify
            .as_object()
            .is_some_and(|keys| keys.values().any(|value| value.get("kind").is_some()))
    };
    // An identify constant typed as an integer (IR 2.7): a key's value, a
    // set's `value`, or one of its `values`.
    let typed_integer = |identify: &Value| {
        let typed = |constant: &Value| constant.get("integer").is_some();
        identify.as_object().is_some_and(|keys| {
            keys.values().any(|value| {
                typed(value)
                    || typed(&value["value"])
                    || value["values"]
                        .as_array()
                        .is_some_and(|values| values.iter().any(typed))
            })
        })
    };
    let bytes_key = sets
        .as_array()
        .is_some_and(|sets| sets.iter().any(bytes_key));
    let align = |entries: &Value| {
        entries
            .as_array()
            .is_some_and(|entries| entries.iter().any(|entry| entry["kind"] == "align"))
    };
    let command_optional = sets
        .as_array()
        .is_some_and(|sets| sets.iter().any(command_optional));
    // A set's version typed as an integer (IR 2.7).
    let typed_version = sets.as_array().is_some_and(|sets| {
        sets.iter()
            .any(|set| set["version"].get("integer").is_some())
    });
    if command_optional || typed_version || uses(sets, "identify", typed_integer) {
        "2.7"
    } else if uses(sets, "conversion", |conversion| {
        conversion["kind"] == "time" || conversion["kind"] == "piecewise"
    }) || uses(sets, "inverse", |inverse| inverse["kind"] == "piecewise")
        || uses(sets, "identify", identify_set)
        || bytes_key
        || bytes_constant(sets)
        || checksum_order(sets)
        || uses(sets, "invalid_when", |_| true)
        || uses(sets, "composites", composite_invalid)
        || uses(sets, "entries", align)
        || uses(sets, "unit", |unit| unit.as_str().is_some_and(names_gauss))
    {
        "2.6"
    } else if uses(sets, "length", uses_2_5)
        || uses(sets, "element", |e| e["kind"] == "array")
        || uses(sets, "vendor_name", |_| true)
        || trailing
        || packet_length
        || command_checks
    {
        "2.5"
    } else if telemetry_inverse || uses(sets, "link", |_| true) {
        "2.4"
    } else if uses(sets, "arguments", uses_2_3) {
        "2.3"
    } else if uses(sets, "arguments", Value::is_object) {
        "2.2"
    } else if uses(sets, "signed", |_| true) {
        "2.1"
    } else {
        "2.0"
    }
}

/// Whether a unit code names the gauss, prefixed or not (IR 2.6): no other
/// unit's letters end in `G`, and an annotation's aren't a unit's.
pub(crate) fn names_gauss(code: &str) -> bool {
    let outside: String = code
        .split('{')
        .map(|part| part.split_once('}').map_or(part, |(_, after)| after))
        .collect::<Vec<_>>()
        .join(" ");
    outside
        .split(|c: char| !c.is_alphabetic())
        .any(|letters| letters.ends_with('G'))
}

/// Whether a packet's identify key names one of its top-level bytes
/// fields (IR 2.6).
fn bytes_key(set: &Value) -> bool {
    set["packets"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|packet| {
            let entries = packet["entries"].as_array().map_or(&[][..], Vec::as_slice);
            packet["identify"]
                .as_object()
                .into_iter()
                .flatten()
                .any(|(key, _)| {
                    entries.iter().any(|entry| {
                        entry["kind"] == "field"
                            && entry["name"] == *key
                            && entry["type"] == "bytes"
                    })
                })
        })
}

/// Whether a bytes field anywhere holds a constant (IR 2.6).
/// Whether a checksum anywhere in `value` names its own byte order (IR
/// 2.6).
fn checksum_order(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            (map.get("kind").is_some_and(|kind| kind == "checksum")
                && map.contains_key("byte_order"))
                || map.values().any(checksum_order)
        }
        Value::Array(items) => items.iter().any(checksum_order),
        _ => false,
    }
}

fn bytes_constant(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            (map.get("type").is_some_and(|ty| ty == "bytes") && map.contains_key("value"))
                || map.values().any(bytes_constant)
        }
        Value::Array(items) => items.iter().any(bytes_constant),
        _ => false,
    }
}

/// Whether a packet of a set holds its own length in a field, or a
/// command packet of it has a length of any kind (IR 2.5), as the IR's
/// own `Set::needs` reads it.
fn packet_length(set: &Value) -> bool {
    let mut packets = set["packets"].as_array().into_iter().flatten();
    let mut commands = set["commands"].as_array().into_iter().flatten();
    packets.any(|packet| packet["length"]["kind"] == "field")
        || commands.any(|packet| packet.get("length").is_some())
}

/// Whether a field at the top of a command packet of a set says whether
/// it's `optional` (IR 2.7), as the IR's own `Set::needs` reads it: an
/// array's or a record's field needs nothing, and telemetry's entries have
/// taken the key since 2.0.
pub(crate) fn command_optional(set: &Value) -> bool {
    let mut commands = set["commands"].as_array().into_iter().flatten();
    commands.any(|packet| {
        let mut entries = packet["entries"].as_array().into_iter().flatten();
        entries.any(|entry| entry["kind"] == "field" && entry.get("optional").is_some())
    })
}

/// Whether a command packet of a set has a significance or verifiers (IR
/// 2.5).
fn command_checks(set: &Value) -> bool {
    let mut commands = set["commands"].as_array().into_iter().flatten();
    commands.any(|packet| packet.get("significance").is_some() || packet.get("verifiers").is_some())
}

/// Whether a packet or command packet of a set has an entry after one
/// that reads to the end (IR 2.5), as the IR's own `Set::needs` reads it:
/// at a packet's top level, never in a struct type.
fn trailing(set: &Value) -> bool {
    let reads_to_end = |entry: &Value| {
        entry["length"]["kind"] == "remaining" || entry["count"]["kind"] == "remaining"
    };
    ["packets", "commands"].into_iter().any(|key| {
        set[key].as_array().into_iter().flatten().any(|packet| {
            let entries = packet["entries"].as_array().map_or(&[][..], Vec::as_slice);
            entries
                .iter()
                .position(reads_to_end)
                .is_some_and(|index| index + 1 < entries.len())
        })
    })
}

/// Whether one of a set's telemetry entries spells `inverse` (IR 2.4): a
/// packet's, or a struct type's that no command array holds records of, as
/// the IR's own `Set::needs` reads it.
fn telemetry_inverse(set: &Value) -> bool {
    let entries = |container: &Value| -> Vec<Value> {
        container["entries"].as_array().cloned().unwrap_or_default()
    };
    let records: BTreeSet<String> = set["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(entries)
        .filter(|entry| entry["kind"] == "array" && entry["element"]["kind"] == "struct")
        .filter_map(|entry| entry["element"]["name"].as_str().map(str::to_string))
        .collect();
    let inverse = |container: &Value| {
        entries(container).iter().any(|entry| {
            entry.get("inverse").is_some() || entry["element"].get("inverse").is_some()
        })
    };
    let packets = set["packets"].as_array().into_iter().flatten().any(inverse);
    let types = set["types"]
        .as_object()
        .into_iter()
        .flatten()
        .any(|(name, ty)| !records.contains(name) && inverse(ty));
    packets || types
}
