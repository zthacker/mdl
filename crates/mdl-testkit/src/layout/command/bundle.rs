//! A case's bundle as IR JSON: the catalog's commands, the family and the
//! set.

use serde_json::{Map, Value, json};

use super::json::pointer_text;
use super::{
    Arg, ArgType, Commands, Const, Counted, Elements, Encoder, Encoding, Layout, Len, Limits,
    PacketLength, Placed, Request, Shape, Source, Through,
};
use crate::layout::{Text, conversion_json, integer_json};

/// The case: the bundle the packets make, in a family of `encoding` (and
/// for a binary one, byte order), and their requests.
pub(super) fn assemble(
    encoding: Encoding,
    little: bool,
    metadata: bool,
    layouts: &[Layout],
    requests: Vec<Vec<Request>>,
) -> Commands {
    let mut commands = Map::new();
    for layout in layouts {
        let arguments: Vec<Value> = layout
            .arguments
            .iter()
            .enumerate()
            .map(|(index, (encoder, _))| argument_json(index, encoder))
            .collect();
        commands.insert(layout.command.clone(), json!({ "arguments": arguments }));
    }
    let packets: Vec<Value> = layouts.iter().map(packet_json).collect();
    let mut family = match encoding {
        Encoding::Binary => json!({
            "name": "fam",
            "encoding": "binary",
            "byte_order": if little { "little" } else { "big" },
            "alias": { "kind": "fixed", "value": "A1" }
        }),
        Encoding::Json => json!({
            "name": "fam",
            "encoding": "json",
            "alias": { "kind": "fixed", "value": "A1" }
        }),
    };
    if metadata {
        family["metadata"] = json!(["apid"]);
    }
    // Every layout has its family's link values.
    let links = layouts.first().map_or(&[][..], |layout| &layout.links[..]);
    if !links.is_empty() {
        family["link"] = json!(links);
    }
    let mut set = json!({ "name": "fam_v1", "family": "fam", "commands": packets });
    let types = types_json(layouts);
    if !types.is_empty() {
        set["types"] = Value::Object(types);
    }
    let sets = json!([set]);
    // A family's link values need 2.4 (frontends.md §7), held or not; a
    // time argument 2.6, encoded or not.
    let timed = commands.values().any(|command| {
        command["arguments"]
            .as_array()
            .is_some_and(|arguments| arguments.iter().any(|a| a["type"] == "time"))
    });
    let version = match crate::version_for(&sets) {
        "2.7" => "2.7",
        "2.6" => "2.6",
        _ if timed => "2.6",
        "2.5" => "2.5",
        _ if !links.is_empty() => "2.4",
        version => version,
    };
    let bundle = json!({
        "mdl_version": version,
        "catalog": { "commands": commands },
        "families": [family],
        "sets": sets
    });
    Commands {
        bundle,
        family: "fam".into(),
        set: "fam_v1".into(),
        requests: requests.into_iter().flatten().collect(),
        refused: Vec::new(),
        garbled: Vec::new(),
    }
}

fn argument_json(index: usize, encoder: &Encoder) -> Value {
    let mut json = Map::new();
    json.insert("name".into(), json!(format!("a{index}")));
    json.insert("type".into(), json!(encoder.ty.name()));
    if let Some((unit, _)) = encoder.units {
        json.insert("unit".into(), json!(unit));
    }
    if let ArgType::Enum(states) = &encoder.ty {
        // With those the packet doesn't accept, each at its position.
        let mut accepted = states.iter();
        let catalog: Vec<&String> = (0..states.len() + encoder.unaccepted.len())
            .filter_map(|position| {
                match encoder.unaccepted.iter().find(|s| s.position == position) {
                    Some(state) => Some(&state.name),
                    None => accepted.next(),
                }
            })
            .collect();
        json.insert("states".into(), json!(catalog));
    }
    if let Some(bounds) = encoder.list {
        let ends: Map<String, Value> = [("min", bounds.min), ("max", bounds.max)]
            .into_iter()
            .filter_map(|(key, end)| end.map(|end| (key.to_string(), json!(end))))
            .collect();
        json.insert("list".into(), Value::Object(ends));
    }
    match encoder.limits {
        Limits::Catalog => limits_json(encoder, &mut json),
        Limits::Packet { wider: true } => wider_json(encoder, &mut json),
        Limits::Packet { wider: false } => {}
    }
    // The default of an argument the packet requires (IR 2.3), which it
    // never sends, so it needn't be a value the packet takes: the wider
    // range's low end, where that's written.
    if let (Some(default), false) = (&encoder.unsent_default, json.contains_key("default")) {
        json.insert("default".into(), arg_json(default));
    }
    Value::Object(json)
}

/// The catalog's side of limits a packet narrows: the encoder's range with
/// each end pushed one further out where the type allows, so the packet's
/// range is what's left of both, and that range's low end as the default,
/// where the packet gives the one it sends or requires the argument (a
/// list's defaults have lengths to agree on, so a list gets none).
fn wider_json(encoder: &Encoder, json: &mut Map<String, Value>) {
    let (min, max) = match encoder.ty {
        ArgType::F64 => (
            encoder.min.map(|x| json!(x - 1.0)),
            encoder.max.map(|x| json!(x + 1.0)),
        ),
        ArgType::U64 | ArgType::I64 => {
            let (floor, ceiling) = match encoder.ty {
                ArgType::U64 => (0, i128::from(u64::MAX)),
                _ => (i128::from(i64::MIN), i128::from(i64::MAX)),
            };
            let (low, high) = encoder.integer_range;
            (
                low.map(|n| integer_json((n - 1).max(floor))),
                high.map(|n| integer_json((n + 1).min(ceiling))),
            )
        }
        _ => (None, None),
    };
    let defaulted = encoder.default.is_some() || encoder.unsent_default.is_some();
    if let (Some(low), true, None) = (&min, defaulted, encoder.list) {
        json.insert("default".into(), low.clone());
    }
    let range: Map<String, Value> = [("min", min), ("max", max)]
        .into_iter()
        .filter_map(|(key, end)| end.map(|end| (key.to_string(), end)))
        .collect();
    if !range.is_empty() {
        json.insert("range".into(), Value::Object(range));
    }
}

/// An argument's range and default, where they're written.
fn limits_json(encoder: &Encoder, json: &mut Map<String, Value>) {
    // An f64 argument's ends as numbers; an integer argument's exactly, as
    // decimal strings past ±(2^53 − 1).
    let ends = [
        ("min", encoder.min.map(|x| json!(x))),
        ("max", encoder.max.map(|x| json!(x))),
        ("min", encoder.integer_range.0.map(integer_json)),
        ("max", encoder.integer_range.1.map(integer_json)),
    ];
    let range: Map<String, Value> = ends
        .into_iter()
        .filter_map(|(key, end)| end.map(|end| (key.to_string(), end)))
        .collect();
    if !range.is_empty() {
        json.insert("range".into(), Value::Object(range));
    }
    if let Some(default) = &encoder.default {
        json.insert("default".into(), arg_json(default));
    }
}

/// The packet's own limits: each argument whose range and default are
/// written there (IR 2.2), in its own unit, so with no unit, the states it
/// accepts of an enum whose catalog lists more, and whether it requires
/// the argument (both IR 2.3).
fn packet_arguments(layout: &Layout) -> Map<String, Value> {
    let mut arguments = Map::new();
    for (index, (encoder, _)) in layout.arguments.iter().enumerate() {
        let mut json = Map::new();
        if let Limits::Packet { .. } = encoder.limits {
            limits_json(encoder, &mut json);
        }
        if let (ArgType::Enum(states), false) = (&encoder.ty, encoder.unaccepted.is_empty()) {
            json.insert("states".into(), json!(states));
        }
        if encoder.required {
            json.insert("required".into(), json!(true));
        }
        if !json.is_empty() {
            arguments.insert(format!("a{index}"), Value::Object(json));
        }
    }
    arguments
}

/// A value as the catalog writes it: bytes as lowercase hex, an integer
/// past ±(2^53 − 1) as a decimal string, a list as an array of its values.
fn arg_json(value: &Arg) -> Value {
    match value {
        Arg::Bool(b) => json!(b),
        Arg::U64(n) => integer_json(i128::from(*n)),
        Arg::I64(n) => integer_json(i128::from(*n)),
        Arg::F64(x) => json!(x),
        Arg::Text(text) => json!(text),
        Arg::Bytes(bytes) => json!(
            bytes
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        ),
        Arg::Time(at) => json!(crate::layout::instant_text(*at)),
        Arg::List(values) => Value::Array(values.iter().map(arg_json).collect()),
    }
}

/// The set's struct types: each array of records' own, its entries laid out
/// from the record's start.
fn types_json(layouts: &[Layout]) -> Map<String, Value> {
    let mut types = Map::new();
    for layout in layouts {
        for entry in &layout.entries {
            if let Placed::Array {
                elements: Elements::Records { name, entries },
                ..
            } = entry
            {
                let entries: Vec<Value> = entries
                    .iter()
                    .map(|entry| entry_json(layout, entry))
                    .collect();
                types.insert(name.clone(), json!({ "entries": entries }));
            }
        }
    }
    types
}

fn packet_json(layout: &Layout) -> Value {
    let entries: Vec<Value> = layout
        .entries
        .iter()
        .map(|entry| entry_json(layout, entry))
        .collect();
    let mut json = json!({ "name": layout.name, "canonical": layout.command, "entries": entries });
    if let Some(apid) = layout.apid {
        json["metadata"] = json!({ "apid": apid });
    }
    let arguments = packet_arguments(layout);
    if !arguments.is_empty() {
        json["arguments"] = Value::Object(arguments);
    }
    if let Some(length) = &layout.length {
        json["length"] = packet_length_json(layout, length);
    }
    json
}

/// A packet's `length` as IR JSON (IR 2.5), `multiply` and `add` spelled
/// only where they aren't the defaults.
fn packet_length_json(layout: &Layout, length: &PacketLength) -> Value {
    match length {
        PacketLength::Exact(bytes) => json!({ "kind": "exact", "bytes": bytes }),
        PacketLength::AtLeast(bytes) => json!({ "kind": "at_least", "bytes": bytes }),
        PacketLength::Field {
            entry,
            multiply,
            add,
            ..
        } => {
            let name = match layout.entries.get(*entry) {
                Some(Placed::Field { name, .. }) => name.as_str(),
                _ => "",
            };
            let mut json = json!({ "kind": "field", "field": name });
            if *multiply != 1 {
                json["multiply"] = json!(multiply);
            }
            if *add != 0 {
                json["add"] = json!(add);
            }
            json
        }
    }
}

fn entry_json(layout: &Layout, entry: &Placed) -> Value {
    let field = match entry {
        Placed::Padding(bits) => return json!({ "kind": "padding", "size_bits": bits }),
        Placed::Checksum {
            name,
            algorithm,
            from_bits,
            little,
        } => {
            let mut json =
                json!({ "kind": "checksum", "name": name, "algorithm": algorithm.json() });
            if *from_bits > 0 {
                json["from_bits"] = json!(from_bits);
            }
            // Its own byte order, named only where it isn't its family's.
            if *little != layout.little {
                json["byte_order"] = json!(if *little { "little" } else { "big" });
            }
            return json;
        }
        Placed::Array {
            name,
            count,
            elements,
            pointer,
        } => return array_json(layout, name, count, elements, pointer),
        Placed::Field {
            name,
            shape,
            little,
            explicit,
            source,
            pointer,
        } => (name, shape, little, explicit, source, pointer),
    };
    let (name, shape, little, explicit, source, pointer) = field;
    let mut json = Map::new();
    json.insert("kind".into(), json!("field"));
    json.insert("name".into(), json!(name));
    match layout.encoding {
        Encoding::Binary => shape_json(&mut json, name, shape, *little, *explicit),
        Encoding::Json => {
            json.insert("type".into(), json!(shape.type_name()));
            json.insert("pointer".into(), json!(pointer_text(pointer)));
        }
    }
    match source {
        Source::Constant(value) => {
            let value = match value {
                Const::Int(n) => integer_json(*n),
                Const::Bool(b) => json!(u8::from(*b)),
                Const::Text(text) => json!(text),
                Const::Bytes(bytes) => json!(crate::layout::keys::hex(bytes)),
            };
            json.insert("value".into(), value);
        }
        Source::Argument(index) => {
            json.insert("argument".into(), json!(format!("a{index}")));
            through_json(&mut json, &layout.arguments[*index].0);
            if layout.optional(entry) {
                json.insert("optional".into(), json!(true));
            }
        }
        Source::Target => {
            json.insert("target".into(), json!(true));
        }
        Source::Link(name) => {
            json.insert("link".into(), json!(name));
        }
        Source::Length(_) | Source::Count | Source::Packet => {}
    }
    Value::Object(json)
}

/// An array: its count (a JSON one has none, but its pointer), and its
/// elements, a scalar that encodes a list argument or a struct type whose
/// fields do.
fn array_json(
    layout: &Layout,
    name: &str,
    count: &Counted,
    elements: &Elements,
    pointer: &[String],
) -> Value {
    let count = match count {
        Counted::Fixed(count) => json!({ "kind": "fixed", "count": count }),
        Counted::Field {
            name,
            multiply,
            add,
        } => {
            let mut json = json!({ "kind": "field", "field": name });
            if *multiply != 1 {
                json["multiply"] = json!(multiply);
            }
            if *add != 0 {
                json["add"] = json!(add);
            }
            json
        }
        Counted::Remaining => json!({ "kind": "remaining" }),
    };
    let mut json = json!({ "kind": "array", "name": name });
    match layout.encoding {
        Encoding::Binary => json["count"] = count,
        Encoding::Json => json["pointer"] = json!(pointer_text(pointer)),
    }
    match elements {
        Elements::Scalar {
            argument,
            shape,
            little,
            explicit,
        } => {
            let mut element = Map::new();
            element.insert("kind".into(), json!("scalar"));
            match layout.encoding {
                Encoding::Binary => shape_json(&mut element, name, shape, *little, *explicit),
                Encoding::Json => {
                    element.insert("type".into(), json!(shape.type_name()));
                }
            }
            through_json(&mut element, &layout.arguments[*argument].0);
            json["element"] = Value::Object(element);
            json["argument"] = json!(format!("a{argument}"));
        }
        Elements::Records { name, .. } => {
            json["element"] = json!({ "kind": "struct", "name": name });
        }
    }
    json
}

/// A field's or scalar element's type, size, length, text encoding and
/// byte order, when spelled.
fn shape_json(
    json: &mut Map<String, Value>,
    name: &str,
    shape: &Shape,
    little: bool,
    explicit: bool,
) {
    json.insert("type".into(), json!(shape.type_name()));
    if let Some(bits) = shape.bits()
        && !matches!(shape, Shape::Text(..) | Shape::Bytes(_))
    {
        json.insert("size_bits".into(), json!(bits));
    }
    if let Some(len) = shape.len() {
        json.insert("length".into(), length_json(len, name));
    }
    match shape {
        Shape::Int(_, form) => {
            if let Some(name) = form.name() {
                json.insert("signed".into(), json!(name));
            }
        }
        Shape::Text(Text::Ascii, _) => {
            json.insert("text".into(), json!("ascii"));
        }
        Shape::Text(Text::Latin1, _) => {
            json.insert("text".into(), json!("latin1"));
        }
        _ => {}
    }
    if explicit {
        json.insert(
            "byte_order".into(),
            json!(if little { "little" } else { "big" }),
        );
    }
}

/// How a field or scalar element turns its argument's value into a raw
/// value (§3.1), and its unit.
fn through_json(json: &mut Map<String, Value>, encoder: &Encoder) {
    match &encoder.through {
        Through::Plain => {}
        Through::States(states) => {
            // With the raw values of the states the packet doesn't accept,
            // which decoding names and then refuses.
            let mut listed: Vec<(i128, &str)> = states
                .iter()
                .map(|(raw, name)| (*raw, name.as_str()))
                .collect();
            listed.extend(
                encoder
                    .unaccepted
                    .iter()
                    .filter_map(|state| state.raw.map(|raw| (raw, state.name.as_str()))),
            );
            listed.sort();
            let states: Vec<Value> = listed
                .iter()
                .map(|(raw, name)| json!({ "raw": integer_json(*raw), "name": name }))
                .collect();
            json.insert(
                "conversion".into(),
                json!({ "kind": "states", "states": states }),
            );
        }
        Through::Exact(conversion) => {
            if let Some(conversion) = conversion_json(conversion) {
                json.insert("conversion".into(), conversion);
            }
        }
        Through::Inverse {
            conversion,
            inverse,
        } => {
            if let Some(conversion) = conversion_json(conversion) {
                json.insert("conversion".into(), conversion);
            }
            if let Some(inverse) = conversion_json(inverse) {
                json.insert("inverse".into(), inverse);
            }
        }
        Through::Time(time) => {
            json.insert("conversion".into(), time.json());
        }
    }
    if let Some((_, unit)) = encoder.units {
        json.insert("unit".into(), json!(unit));
    }
}

/// A length as IR JSON; a length field is named after the entry it serves.
fn length_json(len: &Len, name: &str) -> Value {
    match len {
        Len::Fixed(bytes) => json!({ "kind": "fixed", "bytes": bytes }),
        Len::Padded(bytes, byte) => json!({ "kind": "fixed", "bytes": bytes, "terminator": byte }),
        Len::Tagged(bytes, bits) => {
            json!({ "kind": "fixed", "bytes": bytes, "leading_size_bits": bits })
        }
        Len::Terminator(byte) => json!({ "kind": "terminator", "byte": byte }),
        Len::Field { multiply, add, .. } => {
            let mut json = json!({ "kind": "field", "field": format!("{name}_len") });
            if *multiply != 1 {
                json["multiply"] = json!(multiply);
            }
            if *add != 0 {
                json["add"] = json!(add);
            }
            if let Some(byte) = len.terminator() {
                json["terminator"] = json!(byte);
            }
            if let Some(bits) = len.tag() {
                json["leading_size_bits"] = json!(bits);
            }
            json
        }
        Len::Remaining => json!({ "kind": "remaining" }),
    }
}
