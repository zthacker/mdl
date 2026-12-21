//! The command oracle against the spec's own worked examples, and the
//! generator reaching every feature it claims to.

use std::collections::{BTreeMap, BTreeSet};

use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::TestRunner;
use serde_json::Value;

use super::Form;
use super::canonical::{ecmascript, utf16_order};
use super::encoders::f64_encoder;
use super::requests::{buffer, decoded_value, native, raw_of};
use super::values::{unrounded, value};
use super::{
    Arg, ArgType, Commands, Encoding, Garbled, GarbledKind, Given, Len, Refused, RefusedKind,
    Shape, Stage, Target, Through, commands, encoder_of, json_commands,
};
use crate::coverage::features;
use crate::layout::{Numeric, Raw};

mod links;

fn linear(scale: f64, offset: f64, shape: Shape) -> super::Encoder {
    let mut encoder = encoder_of(ArgType::F64, shape);
    encoder.through = Through::Exact(Numeric::Linear { scale, offset });
    encoder
}

fn raw(encoder: &super::Encoder, value: f64) -> Raw {
    raw_of(encoder, &encoder.shape, &Arg::F64(value))
}

/// `spec/encoding.md` §3.1's examples: each operation rounded as written,
/// then ties away from zero for an integer field, to even for binary32.
#[test]
fn values_round_as_the_spec_works_them() {
    let tenth = linear(0.1, 0.0, Shape::Uint(16));
    assert_eq!(unrounded(&tenth, 0.15), Some(1.4999999999999998));
    assert_eq!(raw(&tenth, 0.15), Raw::Uint(1));
    assert_eq!(raw(&tenth, 0.25), Raw::Uint(3));

    let mut inverse = encoder_of(ArgType::F64, Shape::Uint(16));
    inverse.through = Through::Inverse {
        conversion: Numeric::Poly(vec![0.0, 0.1]),
        inverse: Numeric::Poly(vec![-0.1, 10.0]),
    };
    assert_eq!(unrounded(&inverse, 0.36), Some(3.4999999999999996));
    assert_eq!(raw(&inverse, 0.36), Raw::Uint(3));

    let unit = linear(1.0, 0.0, Shape::Int(8, Form::TwosComplement));
    assert_eq!(raw(&unit, 2.5), Raw::Int(3));
    assert_eq!(raw(&unit, -2.5), Raw::Int(-3));

    // 1 + 2^-24 is halfway between 1 and 1 + 2^-23; 1 + 3·2^-24 halfway
    // between 1 + 2^-23 and 1 + 2^-22.
    let single = encoder_of(ArgType::F64, Shape::Float(32));
    let step = f64::powi(2.0, -24);
    assert_eq!(raw(&single, 1.0 + step), Raw::Float(1.0));
    assert_eq!(raw(&single, 1.0 + 3.0 * step), Raw::Float(1.0 + 4.0 * step));
}

/// §3.1: 25 Cel into a K field is 298.15 before its inverse.
#[test]
fn units_convert_before_the_inverse() {
    let mut heat = encoder_of(ArgType::F64, Shape::Float(64));
    heat.units = Some(("Cel", "K"));
    assert_eq!(unrounded(&heat, 25.0), Some(298.15));
}

/// §7.4: 3600.06 s at 0.1 s per count encodes to raw 36001, which converts
/// to 3600.1 s and decodes as 3600.06 s when the range ends there.
#[test]
fn a_value_past_its_range_only_by_rounding_decodes_to_the_ranges_end() {
    let mut delay = linear(0.1, 0.0, Shape::Uint(16));
    delay.max = Some(3600.06);
    assert_eq!(raw(&delay, 3600.06), Raw::Uint(36001));
    assert_eq!(decoded_value(&delay, &Raw::Uint(36001)), Arg::F64(3600.06));
}

/// §3.4: a NUL terminator pads as C's `strncpy` does, a space with spaces,
/// none when the value fills the buffer.
#[test]
fn a_terminated_buffer_is_padded_with_its_terminator() {
    assert_eq!(
        buffer(b"PING".to_vec(), &Len::Padded(8, 0), false),
        b"PING\0\0\0\0"
    );
    assert_eq!(
        buffer(b"ON".to_vec(), &Len::Padded(4, b' '), false),
        b"ON  "
    );
    assert_eq!(buffer(b"FULL".to_vec(), &Len::Padded(4, 0), false), b"FULL");
    assert_eq!(
        buffer(b"ON".to_vec(), &Len::Terminator(b';'), false),
        b"ON;"
    );
}

/// §3.4 (IR 2.5): a size tag before the value, in the field's byte order,
/// zeros to the end of a fixed buffer; in a buffer a length field gives,
/// a tag before the value or a terminator after it, and nothing more.
#[test]
fn a_buffer_holds_a_size_tag_or_a_terminator() {
    use crate::layout::Inside;

    assert_eq!(
        buffer(b"ab".to_vec(), &Len::Tagged(5, 16), false),
        [0, 2, b'a', b'b', 0]
    );
    assert_eq!(
        buffer(b"ab".to_vec(), &Len::Tagged(5, 16), true),
        [2, 0, b'a', b'b', 0]
    );
    let field = |inside| Len::Field {
        bits: 8,
        multiply: 1,
        add: 0,
        inside,
    };
    assert_eq!(
        buffer(b"ab".to_vec(), &field(Inside::Tag(8)), false),
        [2, b'a', b'b']
    );
    assert_eq!(
        buffer(b"ab".to_vec(), &field(Inside::Terminator(0)), false),
        [b'a', b'b', 0]
    );
    assert_eq!(
        buffer(b"ab".to_vec(), &field(Inside::Value), false),
        [b'a', b'b']
    );
}

/// `spec/bindings.md` §3: text is an integer only in its one decimal
/// spelling, between −2^63 and 2^64 − 1.
#[test]
fn native_ids_are_integers_only_in_their_one_spelling() {
    assert_eq!(native("42"), Target::Int(42));
    assert_eq!(native("-7"), Target::Int(-7));
    assert_eq!(native("0"), Target::Int(0));
    assert_eq!(native("18446744073709551615"), Target::Int(u64::MAX.into()));
    assert_eq!(native("-9223372036854775808"), Target::Int(i64::MIN.into()));
    for text in [
        "042",
        "-0",
        "+5",
        "18446744073709551616",
        "-9223372036854775809",
        "",
        "PX-9",
    ] {
        assert_eq!(native(text), Target::Text(text.into()), "{text:?}");
    }
}

/// Requests lean toward raw values exactly halfway between two a field
/// holds, where rounding decides.
#[test]
fn requests_reach_rounding_ties() {
    let mut runner = TestRunner::deterministic();
    let strategy = f64_encoder().prop_flat_map(|encoder| {
        let values = proptest::collection::vec(value(&encoder), 20);
        (proptest::strategy::Just(encoder), values)
    });
    let (mut integer_ties, mut binary32_ties) = (0, 0);
    for _ in 0..500 {
        let (encoder, values) = strategy.new_tree(&mut runner).unwrap().current();
        for value in values {
            let Arg::F64(v) = value else { continue };
            let Some(x) = unrounded(&encoder, v) else {
                continue;
            };
            match encoder.shape {
                Shape::Uint(_) | Shape::Int(..) if x.fract().abs() == 0.5 => integer_ties += 1,
                Shape::Float(32) => {
                    let near = x as f32;
                    let other = if f64::from(near) > x {
                        near.next_down()
                    } else {
                        near.next_up()
                    };
                    if x == (f64::from(near) + f64::from(other)) / 2.0 {
                        binary32_ties += 1;
                    }
                }
                _ => {}
            }
        }
    }
    assert!(integer_ties >= 10, "{integer_ties} integer ties");
    assert!(binary32_ties >= 10, "{binary32_ties} binary32 ties");
}

/// What a case uses that the coverage walker doesn't name: which argument
/// types go into which fields and how, spellings, targets, keys, and
/// whether decoded arguments encode to the same payload.
fn labels(case: &Commands) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut note = |label: String| {
        found.insert(label);
    };
    let catalog = &case.bundle["catalog"]["commands"];
    let mut types: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut lists: BTreeSet<(String, String)> = BTreeSet::new();
    let packets = case.bundle["sets"][0]["commands"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let structs = &case.bundle["sets"][0]["types"];
    for packet in &packets {
        let command = packet["canonical"].as_str().unwrap_or("");
        let arguments = catalog[command]["arguments"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let entries = packet["entries"].as_array().cloned().unwrap_or_default();
        let unit_of = |name: &str| {
            arguments
                .iter()
                .find(|argument| argument["name"] == name)
                .and_then(|argument| argument["unit"].as_str().map(str::to_string))
        };
        for argument in &arguments {
            let name = argument["name"].as_str().unwrap_or("").to_string();
            let ty = argument["type"].as_str().unwrap_or("").to_string();
            if !entries
                .iter()
                .any(|entry| entry["argument"] == argument["name"])
            {
                note("argument:left_out".into());
                note(format!("argument:left_out/{ty}"));
            }
            let range = &argument["range"];
            if range["min"] == 0.0 || range["max"] == 0.0 {
                note("range:zero_end".into());
            }
            if range["min"].is_number() && range["min"] == range["max"] {
                note("range:one_value".into());
            }
            if argument.get("list").is_some() {
                lists.insert((command.to_string(), name.clone()));
                if !entries.iter().any(|entry| encodes(entry, structs, &name)) {
                    note("argument:left_out/list".into());
                }
            }
            types.insert((command.to_string(), name), ty);
        }
        // Arrays: two counted by one field (by different scales), a count's
        // adjustment, records' fields and their sizes, and lists that go
        // together, some with defaults and some without.
        let mut counts: Vec<(&str, &Value, &Value)> = Vec::new();
        let mut together: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for entry in entries.iter().filter(|entry| entry["kind"] == "array") {
            let count = &entry["count"];
            if let Some(field) = count["field"].as_str() {
                if let Some((_, multiply, add)) = counts.iter().find(|(f, ..)| *f == field) {
                    note("list:shared_count".into());
                    if **multiply != count["multiply"] || **add != count["add"] {
                        note("list:shared_count/scaled".into());
                    }
                }
                counts.push((field, &count["multiply"], &count["add"]));
            }
            let group = count["field"]
                .as_str()
                .or(entry["name"].as_str())
                .unwrap_or("")
                .to_string();
            together
                .entry(group)
                .or_default()
                .extend(lists_of(entry, structs));
            if count.get("multiply").is_some() {
                note("list:count.multiply".into());
            }
            let element = &entry["element"];
            if let Some(name) = element["name"].as_str() {
                let fields = structs[name]["entries"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let bits: u64 = fields.iter().filter_map(|f| f["size_bits"].as_u64()).sum();
                let sized = fields
                    .iter()
                    .all(|f| f["size_bits"].is_u64() || f["kind"] == "padding");
                if sized && !bits.is_multiple_of(8) {
                    note("list:record/bits".into());
                }
                for field in &fields {
                    if field.get("argument").is_some() {
                        note("list:record/argument".into());
                    }
                    if field.get("value").is_some() {
                        note("list:record/constant".into());
                    }
                }
            } else if let Some(name) = entry["argument"].as_str() {
                let ty = types
                    .get(&(command.to_string(), name.to_string()))
                    .cloned()
                    .unwrap_or_default();
                let field = element["type"].as_str().unwrap_or("");
                match element["conversion"]["kind"].as_str() {
                    Some("states") => note(format!("element:{ty}>{field}/states")),
                    _ => note(format!("element:{ty}>{field}")),
                }
            }
        }
        for lists in together.values() {
            let defaulted = lists
                .iter()
                .filter(|name| {
                    arguments.iter().any(|argument| {
                        argument["name"] == **name && argument.get("default").is_some()
                    })
                })
                .count();
            if defaulted > 0 && defaulted < lists.len() {
                note("list:default/partial".into());
            }
        }
        // The key `op`, first in every packet that has it; a JSON packet
        // keyed by metadata alone has none.
        match entries.first().filter(|entry| entry["name"] == "op") {
            Some(key) => {
                note(format!("key:{}", key["type"].as_str().unwrap_or("")));
                if key["length"]["terminator"].is_number() {
                    note("key:string/terminated".into());
                }
            }
            None => note("key:metadata_alone".into()),
        }
        let sums: Vec<&Value> = entries
            .iter()
            .filter(|entry| entry["kind"] == "checksum")
            .collect();
        if sums.len() >= 2 {
            note("checksums:two".into());
            // From byte 0, the later covers the earlier's final value.
            if sums[1].get("from_bits").is_none() {
                note("checksums:later_covers_earlier".into());
            }
        }
        // A length field with other entries between it and its field.
        for (k, entry) in entries.iter().enumerate() {
            let Some(measured) = entry["name"].as_str().and_then(|n| n.strip_suffix("_len")) else {
                continue;
            };
            let next = entries[k + 1..]
                .iter()
                .find(|later| later["kind"] == "field");
            if next.is_some_and(|later| later["name"] != measured) {
                note("length:early".into());
            }
        }
        for entry in &entries {
            let field = entry["type"].as_str().unwrap_or("");
            if let Some(order) = entry["byte_order"].as_str() {
                note(format!("entry_order:{order}"));
            }
            if field == "float" {
                note(format!("float:{}", entry["size_bits"]));
            }
            if entry["target"] == true {
                note(format!("target>{field}"));
            }
            let Some(name) = entry["argument"].as_str() else {
                continue;
            };
            let ty = types
                .get(&(command.to_string(), name.to_string()))
                .cloned()
                .unwrap_or_default();
            let conversion = &entry["conversion"];
            match conversion["kind"].as_str() {
                Some("states") => note(format!("argument:{ty}>{field}/states")),
                _ => note(format!("argument:{ty}>{field}")),
            }
            if ty == "f64" {
                let kind = conversion["kind"].as_str().unwrap_or("plain");
                if let Some(inverse) = entry["inverse"]["kind"].as_str() {
                    note(format!("inverse:{inverse}"));
                    let step = conversion["interpolation"] == "step";
                    note(format!("forward:{kind}{}", if step { "/step" } else { "" }));
                } else {
                    note(format!("f64:{kind}"));
                    let points = conversion["points"].as_array().cloned().unwrap_or_default();
                    if points.len() >= 2
                        && points[0]["value"].as_f64() > points[1]["value"].as_f64()
                    {
                        note("f64:table/falling".into());
                    }
                }
                let unit = entry["unit"].as_str().map(str::to_string);
                if unit.is_some() && unit != unit_of(name) {
                    note("units:converted".into());
                }
            }
        }
    }
    for request in &case.requests {
        for (name, given) in &request.arguments {
            let ty = types
                .get(&(request.command.clone(), name.clone()))
                .cloned()
                .unwrap_or_default();
            if let Given::List(values) = given {
                note(format!("list:given/{}", values.len().min(3)));
            }
            let spelled = match given {
                Given::Int(_) => "Int",
                Given::Uint(_) => "Uint",
                Given::Float(x) if x.abs() >= 2_f64.powi(53) && ty != "f64" => "wide Float",
                Given::Float(_) => "Float",
                _ => continue,
            };
            note(format!("given:{spelled}-for-{ty}"));
        }
        match &request.target {
            Some(Target::Int(_)) => note("target:int".into()),
            Some(Target::Text(text)) => match native(text) {
                Target::Int(_) => note("target:integer_text".into()),
                Target::Text(_) => note("target:text".into()),
            },
            None => {}
        }
        if !request.defaulted.is_empty() {
            note("request:defaulted".into());
        }
        let defaulted_list = request
            .decoded
            .defaulted
            .iter()
            .chain(&request.defaulted)
            .any(|name| lists.contains(&(request.command.clone(), name.clone())));
        let unnamed_list = lists.iter().any(|(command, name)| {
            *command == request.command && !request.arguments.iter().any(|(given, _)| given == name)
        });
        if defaulted_list || unnamed_list {
            note("list:defaulted".into());
        }
        if !request.metadata.is_empty() {
            note("request:metadata".into());
        }
        let again = if request.again == request.payload {
            "same"
        } else {
            "differs"
        };
        note(format!("again:{again}"));
    }
    found
}

/// The list arguments an array encodes: its scalar elements' one, or those
/// its records' fields name.
fn lists_of(entry: &Value, structs: &Value) -> Vec<String> {
    if let Some(name) = entry["argument"].as_str() {
        return vec![name.to_string()];
    }
    let fields = entry["element"]["name"]
        .as_str()
        .and_then(|name| structs[name]["entries"].as_array())
        .cloned()
        .unwrap_or_default();
    fields
        .iter()
        .filter_map(|field| field["argument"].as_str().map(str::to_string))
        .collect()
}

/// Whether a packet entry encodes the argument: a field or an array that
/// names it, or an array of records one of whose fields does.
fn encodes(entry: &Value, structs: &Value, argument: &str) -> bool {
    if entry["argument"] == argument {
        return true;
    }
    let Some(name) = entry["element"]["name"].as_str() else {
        return false;
    };
    structs[name]["entries"]
        .as_array()
        .is_some_and(|fields| fields.iter().any(|field| field["argument"] == argument))
}

#[test]
fn commands_reach_every_feature() {
    let mut runner = TestRunner::deterministic();
    let strategy = commands();
    let mut found = BTreeSet::new();
    for _ in 0..1000 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        found.extend(features(&case.bundle));
        found.extend(labels(&case));
    }
    let required = [
        "param_type:bool",
        "param_type:u64",
        "param_type:i64",
        "param_type:f64",
        "param_type:enum",
        "param_type:str",
        "param_type:bytes",
        "conversion:linear",
        "conversion:poly",
        "conversion:states",
        "conversion:table",
        "conversion:table/step",
        "conversion:table/extrapolate",
        "conversion:spline",
        "conversion:spline/extrapolate",
        "key:entry.value",
        "key:entry.argument",
        "key:entry.inverse",
        "key:entry.target",
        "key:entry.from_bits",
        "key:entry.unit",
        "text:ascii",
        "text:latin1",
        "length:fixed",
        "length:fixed/terminator",
        "length:field",
        "length:terminator",
        "length:remaining",
        "key:length.multiply",
        "key:length.add",
        "checksum:crc",
        "checksum:crc/reflected",
        "checksum:sum",
        "checksum:xor",
        "checksum:iso8473",
        "key:family.metadata",
        "key:command_packet.metadata",
        "key:argument.unit",
        "key:argument.states",
        "key:argument.range",
        "range:string_integer",
        "default:bool",
        "default:int",
        "default:float",
        "default:str",
        "scalar:string_integer",
        "argument:bool>bool",
        "argument:bool>uint",
        "argument:bool>int",
        "argument:u64>uint",
        "argument:i64>int",
        "argument:i64>uint",
        "argument:f64>float",
        "argument:f64>uint",
        "argument:f64>int",
        "argument:enum>uint/states",
        "argument:enum>int/states",
        "argument:enum>string",
        "argument:str>string",
        "argument:bytes>bytes",
        "argument:left_out",
        "f64:plain",
        "f64:linear",
        "f64:table",
        "f64:table/falling",
        "inverse:linear",
        "inverse:poly",
        "inverse:table",
        "forward:poly",
        "forward:spline",
        "forward:table",
        "forward:table/step",
        "units:converted",
        "float:32",
        "float:64",
        "entry_order:little",
        "entry_order:big",
        "key:uint",
        "key:int",
        "key:string",
        "key:string/terminated",
        "checksums:two",
        "checksums:later_covers_earlier",
        "length:early",
        "range:zero_end",
        "range:one_value",
        "argument:left_out/u64",
        "given:Uint-for-f64",
        "given:wide Float-for-u64",
        "given:wide Float-for-i64",
        "given:Int-for-u64",
        "given:Float-for-u64",
        "given:Uint-for-i64",
        "given:Float-for-i64",
        "given:Int-for-f64",
        "target:int",
        "target:integer_text",
        "target:text",
        "target>string",
        "target>uint",
        "target>int",
        "request:defaulted",
        "request:metadata",
        "again:same",
        "again:differs",
        "entry:array",
        "element:scalar",
        "element:struct",
        "count:fixed",
        "count:field",
        "count:remaining",
        "key:count.add",
        "key:set.types",
        "key:argument.list",
        "default:list",
        "key:element.byte_order",
        "key:element.conversion",
        "key:element.inverse",
        "key:element.unit",
        "key:element.length",
        "key:element.text",
        "list:shared_count",
        "list:shared_count/scaled",
        "list:default/partial",
        "list:count.multiply",
        "list:record/argument",
        "list:record/constant",
        "list:record/bits",
        "list:given/0",
        "list:given/1",
        "list:given/3",
        "list:defaulted",
        "argument:left_out/list",
        "element:bool>bool",
        "element:bool>uint",
        "element:u64>uint",
        "element:i64>int",
        "element:f64>float",
        "element:f64>uint",
        "element:enum>uint/states",
        "element:enum>string",
        "element:str>string",
        "element:bytes>bytes",
    ];
    let missing: Vec<&str> = required
        .into_iter()
        .filter(|feature| !found.contains(*feature))
        .collect();
    assert!(missing.is_empty(), "never generated: {missing:?}");
}

/// What the faults reach test counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reached {
    /// A request refused with this code.
    Refused(&'static str),
    /// A fault of this kind planted in a request.
    RefusedKind(RefusedKind),
    /// A route a refusal takes.
    Route(RefusedRoute),
    /// A payload refused with this code.
    Garbled(&'static str),
    /// A payload fault of this kind.
    GarbledKind(GarbledKind),
    /// A payload fault of this kind, refused with this code.
    KindCode(GarbledKind, &'static str),
    /// Why no packet matched a payload.
    Unmatched(Unmatched),
    /// A way a JSON payload's fault is planted, or what its error names.
    Json(&'static str),
}

/// A route a refusal takes: where its code is caught, or an order §3.5
/// and §3.6 set between two faults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RefusedRoute {
    TwoFaults,
    /// `bad_length` at a length field.
    LengthField,
    /// `raw_range` for an argument's field, or the target's.
    RawRangeArgument,
    RawRangeTarget,
    /// `raw_range` for an f64 whose raw value isn't finite: one without a
    /// range, or past the absent end of a range with one end.
    NotFiniteUnranged,
    NotFinitePastOpenEnd,
    /// A code for a list's value, or for an element.
    ListValue(&'static str),
    Element(&'static str),
    /// `bad_count` for an array's records, or for a count field.
    BadCountRecords,
    BadCountCount,
    /// `wrong_type` for one value given a list argument, or a list given an
    /// argument that takes one; `not_default` for a list.
    OneValueForList,
    ListForOneValue,
    NotDefaultList,
    /// A length field's fault caught after a later entry's (§3.5).
    LengthFieldAfterLaterEntry,
    /// A count's fault caught after a later entry's, or a later length
    /// field's (§3.6).
    CountAfterLaterEntry,
    CountAfterLengthField,
    /// An array's records compared before their fields are worked out.
    RecordsBeforeElement,
    /// `missing_argument` for an argument the packet requires (IR 2.3)
    /// and the catalog has a default for.
    MissingRequired,
}

impl RefusedRoute {
    const ALL: [RefusedRoute; 25] = [
        RefusedRoute::TwoFaults,
        RefusedRoute::LengthField,
        RefusedRoute::RawRangeArgument,
        RefusedRoute::RawRangeTarget,
        RefusedRoute::NotFiniteUnranged,
        RefusedRoute::NotFinitePastOpenEnd,
        RefusedRoute::ListValue("wrong_type"),
        RefusedRoute::ListValue("non_finite"),
        RefusedRoute::ListValue("unknown_state"),
        RefusedRoute::ListValue("unsupported_state"),
        RefusedRoute::ListValue("out_of_range"),
        RefusedRoute::Element("raw_range"),
        RefusedRoute::Element("invalid_text"),
        RefusedRoute::Element("contains_terminator"),
        RefusedRoute::Element("bad_length"),
        RefusedRoute::BadCountRecords,
        RefusedRoute::BadCountCount,
        RefusedRoute::OneValueForList,
        RefusedRoute::ListForOneValue,
        RefusedRoute::NotDefaultList,
        RefusedRoute::LengthFieldAfterLaterEntry,
        RefusedRoute::CountAfterLaterEntry,
        RefusedRoute::CountAfterLengthField,
        RefusedRoute::RecordsBeforeElement,
        RefusedRoute::MissingRequired,
    ];
}

/// What a JSON case uses that `labels` doesn't name: its pointers' forms,
/// names whose UTF-16 order isn't their code points' (`spec/encoding.md`
/// §5), and in its records, integers at 64 bits' ends, each form a double
/// is written in, strings with each kind of character JSON escapes or
/// doesn't, and empty arrays.
fn json_labels(case: &Commands) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let set = &case.bundle["sets"][0];
    let mut scopes: Vec<Vec<Value>> = Vec::new();
    for packet in set["commands"].as_array().into_iter().flatten() {
        scopes.push(packet["entries"].as_array().cloned().unwrap_or_default());
    }
    for ty in set["types"]
        .as_object()
        .into_iter()
        .flat_map(|types| types.values())
    {
        scopes.push(ty["entries"].as_array().cloned().unwrap_or_default());
    }
    for entries in &scopes {
        // The members each object of the payload holds, by its path.
        let mut objects: BTreeMap<Vec<String>, BTreeSet<String>> = BTreeMap::new();
        for entry in entries {
            let text = entry["pointer"].as_str().unwrap_or("");
            let tokens: Vec<String> = text
                .split('/')
                .skip(1)
                .map(|token| token.replace("~1", "/").replace("~0", "~"))
                .collect();
            for k in 0..tokens.len() {
                objects
                    .entry(tokens[..k].to_vec())
                    .or_default()
                    .insert(tokens[k].clone());
            }
            let (containers, name) = tokens.split_at(tokens.len().saturating_sub(1));
            let mut note = |label: &str| {
                found.insert(format!("pointer:{label}"));
            };
            match containers.len() {
                0 => {}
                1 => note("container"),
                _ => note("two_containers"),
            }
            for container in containers {
                if container.is_empty() {
                    note("empty_name");
                } else if container.bytes().all(|b| b.is_ascii_digit()) {
                    note("digit_name");
                }
            }
            if text.contains("~01") {
                note("looks_escaped");
            } else if text.contains("~1") {
                note("escaped_slash");
            }
            if text.contains("~0") && !text.contains("~01") {
                note("escaped_tilde");
            }
            for token in containers.iter().chain(name) {
                if token.chars().any(|c| u32::from(c) > 0xffff) {
                    note("astral");
                } else if !token.is_ascii() {
                    note("non_ascii");
                }
                if token.chars().any(|c| c < '\u{20}') {
                    note("control");
                }
                if token.contains(['"', '\\']) {
                    note("quote_or_backslash");
                }
            }
        }
        for names in objects.values() {
            let mut by_utf16: Vec<&String> = names.iter().collect();
            by_utf16.sort_by(|a, b| utf16_order(a, b));
            if !by_utf16.iter().copied().eq(names.iter()) {
                found.insert("pointer:utf16_order_differs".to_string());
            }
        }
    }
    fn raw_labels(raw: &Raw, found: &mut BTreeSet<String>) {
        let mut note = |label: &str| {
            found.insert(label.to_string());
        };
        match raw {
            Raw::Uint(u64::MAX) => note("raw:u64_max"),
            Raw::Int(i64::MIN) => note("raw:i64_min"),
            Raw::Int(i64::MAX) => note("raw:i64_max"),
            Raw::Float(x) => {
                let text = ecmascript(*x);
                note(if *x == 0.0 {
                    "double:zero"
                } else if text.contains("e+") {
                    "double:exponent_large"
                } else if text.contains("e-") {
                    "double:exponent_small"
                } else if text.contains('.') {
                    "double:fraction"
                } else {
                    "double:integer"
                });
                if *x != 0.0 && x.abs() < f64::MIN_POSITIVE {
                    note("double:subnormal");
                }
            }
            Raw::Str(text) => {
                if text.is_empty() {
                    note("string:empty");
                }
                for c in text.chars() {
                    note(match c {
                        '"' | '\\' => "string:quote_or_backslash",
                        '\u{8}' | '\t' | '\n' | '\u{c}' | '\r' => "string:short_escape",
                        c if c < '\u{20}' => "string:control",
                        '\u{7f}' => "string:del",
                        '\u{2028}' => "string:line_separator",
                        c if u32::from(c) > 0xffff => "string:astral",
                        c if !c.is_ascii() => "string:non_ascii",
                        _ => continue,
                    });
                }
            }
            Raw::Array(items) => {
                if items.is_empty() {
                    note("array:empty");
                }
                for item in items {
                    raw_labels(item, found);
                }
            }
            Raw::Record(fields) => {
                for (_, raw) in fields {
                    raw_labels(raw, found);
                }
            }
            _ => {}
        }
    }
    // The pointer of `op`, which every packet that has it shares.
    let first = &set["commands"][0]["entries"][0];
    let key_pointer =
        (first["name"] == "op").then(|| first["pointer"].as_str().unwrap_or("").to_string());
    for request in &case.requests {
        for (_, raw) in &request.record {
            raw_labels(raw, &mut found);
        }
        // The payload written another way: its key an integer written as
        // a double (`42.0`), members no field reads, escapes, whitespace.
        if let Some(respelled) = &request.respelled {
            let text = String::from_utf8_lossy(respelled);
            let mut note = |label: &str| {
                found.insert(format!("respelled:{label}"));
            };
            if let Ok(document) = serde_json::from_str::<Value>(&text) {
                if let Some(pointer) = &key_pointer
                    && document.pointer(pointer).is_some_and(Value::is_f64)
                {
                    note("key_as_double");
                }
                fn extra(value: &Value) -> bool {
                    match value {
                        Value::Object(members) => {
                            members.contains_key("x0") || members.values().any(extra)
                        }
                        Value::Array(items) => items.iter().any(extra),
                        _ => false,
                    }
                }
                if extra(&document) {
                    note("member_no_field_reads");
                }
            }
            if text.contains("\\u") {
                note("unicode_escape");
            }
            if text.contains("\\/") {
                note("escaped_solidus");
            }
            if text.contains(['\n', '\t']) {
                note("whitespace");
            }
            if text.contains("e-400") {
                note("zero_too_small_for_a_double");
            }
        }
        // −0.0 given to a float field that writes it as it is: `0`, which
        // decodes as 0.0.
        for (name, given) in &request.arguments {
            let Given::Float(x) = given else { continue };
            if *x != 0.0 || x.is_sign_positive() {
                continue;
            }
            let plain = scopes.iter().flatten().any(|entry| {
                entry["argument"] == name.as_str()
                    && entry["type"] == "float"
                    && entry.get("conversion").is_none()
            });
            if plain {
                found.insert("double:negative_zero_given".to_string());
            }
        }
    }
    found
}

/// Generated JSON command layouts reach every feature their packets have
/// and every edge of the JSON a payload is written in.
#[test]
fn json_commands_reach_every_feature() {
    let mut runner = TestRunner::deterministic();
    let strategy = json_commands();
    let mut found = BTreeSet::new();
    for _ in 0..600 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        found.extend(features(&case.bundle));
        found.extend(labels(&case));
        found.extend(json_labels(&case));
    }
    let required = [
        "encoding:json",
        "key:entry.pointer",
        "entry:field",
        "entry:array",
        "element:scalar",
        "element:struct",
        "key:set.types",
        "field_type:uint",
        "field_type:int",
        "field_type:float",
        "field_type:bool",
        "field_type:string",
        "param_type:bool",
        "param_type:u64",
        "param_type:i64",
        "param_type:f64",
        "param_type:enum",
        "param_type:str",
        "param_type:bytes",
        "conversion:linear",
        "conversion:poly",
        "conversion:states",
        "conversion:table",
        "conversion:table/step",
        "conversion:table/extrapolate",
        "conversion:spline",
        "conversion:spline/extrapolate",
        "key:entry.value",
        "key:entry.argument",
        "key:entry.inverse",
        "key:entry.target",
        "key:entry.unit",
        "key:command_packet.metadata",
        "default:bool",
        "default:int",
        "default:float",
        "default:str",
        "default:list",
        "range:string_integer",
        "range:zero_end",
        "range:one_value",
        // Each argument type into each JSON field that takes it, alone and
        // as an array's element; left out, bytes too.
        "argument:bool>bool",
        "argument:bool>uint",
        "argument:bool>int",
        "argument:u64>uint",
        "argument:i64>int",
        "argument:i64>uint",
        "argument:f64>float",
        "argument:f64>uint",
        "argument:f64>int",
        "argument:enum>uint/states",
        "argument:enum>int/states",
        "argument:enum>string",
        "argument:str>string",
        "element:bool>bool",
        "element:u64>uint",
        "element:i64>int",
        "element:f64>float",
        "element:f64>int",
        "element:enum>uint/states",
        "element:enum>string",
        "element:str>string",
        "argument:left_out/bytes",
        "argument:left_out/list",
        "f64:plain",
        "f64:linear",
        "f64:table",
        "f64:table/falling",
        "inverse:linear",
        "inverse:poly",
        "inverse:table",
        "forward:poly",
        "forward:spline",
        "forward:table/step",
        "units:converted",
        "target>uint",
        "target>int",
        "target>string",
        "target:int",
        "target:integer_text",
        "target:text",
        "key:uint",
        "key:int",
        "key:string",
        "key:metadata_alone",
        "given:Int-for-f64",
        "given:Uint-for-i64",
        "given:Float-for-u64",
        "given:wide Float-for-u64",
        "request:defaulted",
        "request:metadata",
        "list:defaulted",
        "list:default/partial",
        "list:given/0",
        "list:given/1",
        "list:given/2",
        "list:given/3",
        "list:record/argument",
        "list:record/constant",
        "again:same",
        "again:differs",
        // The JSON itself (§5).
        "pointer:container",
        "pointer:two_containers",
        "pointer:empty_name",
        "pointer:digit_name",
        "pointer:escaped_slash",
        "pointer:escaped_tilde",
        "pointer:looks_escaped",
        "pointer:non_ascii",
        "pointer:astral",
        "pointer:control",
        "pointer:quote_or_backslash",
        "pointer:utf16_order_differs",
        "raw:u64_max",
        "raw:i64_min",
        "raw:i64_max",
        "double:zero",
        "double:integer",
        "double:fraction",
        "double:exponent_large",
        "double:exponent_small",
        "double:subnormal",
        "double:negative_zero_given",
        "string:empty",
        "string:quote_or_backslash",
        "string:short_escape",
        "string:control",
        "string:del",
        "string:line_separator",
        "string:non_ascii",
        "string:astral",
        "array:empty",
        // Payloads written another way decode alike (§7.3).
        "respelled:key_as_double",
        "respelled:member_no_field_reads",
        "respelled:unicode_escape",
        "respelled:escaped_solidus",
        "respelled:whitespace",
        "respelled:zero_too_small_for_a_double",
    ];
    let missing: Vec<&str> = required
        .into_iter()
        .filter(|feature| !found.contains(*feature))
        .collect();
    assert!(
        missing.is_empty(),
        "no JSON command layout reaches {missing:?}"
    );
}

/// What a refused request reaches: its code, its faults' kinds, and the
/// routes its first fault takes.
fn note_refusal(case: &Commands, refused: &Refused, note: &mut dyn FnMut(Reached)) {
    let route = Reached::Route;
    note(Reached::Refused(refused.code));
    for fault in &refused.faults {
        note(Reached::RefusedKind(fault.kind));
    }
    if refused.faults.len() >= 2 {
        note(route(RefusedRoute::TwoFaults));
    }
    let Some(first) = refused.faults.iter().min_by_key(|fault| fault.stage) else {
        return;
    };
    if let (Stage::Length(_), "bad_length") = (first.stage, first.code) {
        note(route(RefusedRoute::LengthField));
    }
    // An element's `raw_range` counts with the elements, below.
    if first.code == "raw_range" {
        match (first.stage, first.argument) {
            (
                Stage::Field {
                    element: Some(_), ..
                },
                _,
            ) => {}
            (_, Some(_)) => note(route(RefusedRoute::RawRangeArgument)),
            (_, None) => note(route(RefusedRoute::RawRangeTarget)),
        }
    }
    // An f64 given far past what any field's raw value can be finite at.
    if first.code == "raw_range"
        && let Some(argument) = first.argument
        && let Some((_, Given::Float(x))) = refused
            .arguments
            .iter()
            .find(|(name, _)| *name == format!("a{argument}"))
        && x.abs() >= 1e300
    {
        let range = &case.bundle["catalog"]["commands"][refused.command.as_str()]["arguments"]
            [argument]["range"];
        note(route(if range.is_object() {
            RefusedRoute::NotFinitePastOpenEnd
        } else {
            RefusedRoute::NotFiniteUnranged
        }));
    }
    // §3.5: a length field's fault is caught after a later entry's.
    let length_after_later = refused
        .faults
        .iter()
        .any(|fault| match (fault.stage, first.stage) {
            (Stage::Length(measured), Stage::Field { entry: later, .. }) => later > measured,
            _ => false,
        });
    if length_after_later {
        note(route(RefusedRoute::LengthFieldAfterLaterEntry));
    }
    // §3.6: a count's fault is caught after a later entry's, and
    // after a later length field's; records' lengths are compared
    // before their fields are worked out.
    for fault in &refused.faults {
        match (fault.stage, first.stage) {
            (
                Stage::Field {
                    entry: array,
                    element: Some(_),
                },
                Stage::Field {
                    entry: records,
                    element: None,
                },
            ) if array == records && first.code == "bad_count" => {
                note(route(RefusedRoute::RecordsBeforeElement));
            }
            (Stage::Count(array), Stage::Field { entry: later, .. }) if later > array => {
                note(route(RefusedRoute::CountAfterLaterEntry));
            }
            (Stage::Count(array), Stage::Length(later)) if later > array => {
                note(route(RefusedRoute::CountAfterLengthField));
            }
            _ => {}
        }
    }
    // Lists: a list's value, an element, records, a count.
    let at = first.at.clone().unwrap_or_default();
    match first.stage {
        Stage::Argument(_) if at.contains('[') => {
            note(route(RefusedRoute::ListValue(first.code)));
        }
        Stage::Field {
            element: Some(_), ..
        } => {
            note(route(RefusedRoute::Element(first.code)));
        }
        Stage::Field { element: None, .. } if first.code == "bad_count" => {
            note(route(RefusedRoute::BadCountRecords));
        }
        Stage::Count(_) => {
            note(route(RefusedRoute::BadCountCount));
        }
        _ => {}
    }
    let takes_list = case.bundle["catalog"]["commands"][&refused.command]["arguments"]
        .as_array()
        .and_then(|arguments| arguments.iter().find(|argument| argument["name"] == at))
        .is_some_and(|argument| argument.get("list").is_some());
    let given_list = refused
        .arguments
        .iter()
        .rev()
        .find(|(name, _)| *name == at)
        .is_some_and(|(_, given)| matches!(given, Given::List(_)));
    match (first.code, takes_list, given_list) {
        ("wrong_type", true, false) => note(route(RefusedRoute::OneValueForList)),
        ("wrong_type", false, true) => note(route(RefusedRoute::ListForOneValue)),
        ("not_default", true, _) => note(route(RefusedRoute::NotDefaultList)),
        _ => {}
    }
    let cataloged = case.bundle["catalog"]["commands"][&refused.command]["arguments"]
        .as_array()
        .and_then(|arguments| arguments.iter().find(|argument| argument["name"] == at))
        .is_some_and(|argument| argument.get("default").is_some());
    let required = case.bundle["sets"][0]["commands"]
        .as_array()
        .and_then(|packets| {
            packets
                .iter()
                .find(|packet| packet["canonical"] == refused.command.as_str())
        })
        .is_some_and(|packet| packet["arguments"][at.as_str()]["required"] == true);
    if first.code == "missing_argument" && cataloged && required {
        note(route(RefusedRoute::MissingRequired));
    }
}

/// How a JSON payload's fault was planted, from what its report says, and
/// what its error names, by the path's form (`decoding.md` §9).
fn json_routes(garbled: &Garbled) -> Vec<&'static str> {
    let planted = garbled.planted.as_str();
    let mut routes = Vec::new();
    let way = match garbled.kind {
        GarbledKind::NoPacket if planted.contains("which a key is in") => Some("no_packet:object"),
        GarbledKind::NoPacket if planted == "no metadata" => Some("no_packet:metadata"),
        GarbledKind::NoPacket if planted.ends_with("removed") => Some("no_packet:key_removed"),
        GarbledKind::NoPacket if planted.ends_with("null") => Some("no_packet:key_null"),
        GarbledKind::NoPacket
            if planted.ends_with("as text") || planted.ends_with("as a number") =>
        {
            Some("no_packet:key_type")
        }
        GarbledKind::NoPacket => Some("no_packet:key_value"),
        GarbledKind::NotJson => Some(match planted {
            "cut before its closing brace" => "invalid_json:cut",
            "a token after the document" => "invalid_json:trailing",
            "a byte order mark before it" => "invalid_json:byte_order_mark",
            "a byte that isn't UTF-8" => "invalid_json:utf8",
            "a member twice" => "invalid_json:twice",
            "a number past binary64's largest" => "invalid_json:huge",
            _ => "invalid_json:surrogate",
        }),
        GarbledKind::Missing if planted.contains("object at") => Some("missing:object"),
        GarbledKind::Missing if planted.ends_with("null") => Some("missing:null"),
        GarbledKind::Missing => Some("missing:removed"),
        _ => None,
    };
    routes.extend(way);
    let argument = garbled
        .at
        .as_deref()
        .is_some_and(|at| at.starts_with('a') && !at.contains('.'));
    let place = match garbled.at.as_deref() {
        None => None,
        Some("") => Some("at:document"),
        Some(at) if argument && at.ends_with(']') => Some("at:argument_element"),
        Some(_) if argument => Some("at:argument"),
        Some(at) if at.contains("].") => Some("at:record_field"),
        Some(at) if at.ends_with(']') => Some("at:element"),
        Some(_) => Some("at:field"),
    };
    routes.extend(place);
    routes
}

/// Faults planted in JSON requests and payloads reach every refusal code
/// a JSON layout can give, every kind of payload fault and each way it's
/// planted, and each place an error names, at least 5 times each.
#[test]
fn json_faults_reach_every_code() {
    let mut runner = TestRunner::deterministic();
    let strategy = json_commands();
    let mut found: BTreeMap<Reached, usize> = BTreeMap::new();
    let mut note = |reached: Reached| *found.entry(reached).or_default() += 1;
    // Enough cases that every required fault is planted at least ten
    // times, so no small change to the generators leaves one under five:
    // the rarest, a state the packet doesn't accept in an array element and
    // a non-finite float past an open range end, about 13 times in 1500.
    for _ in 0..1500 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        for refused in &case.refused {
            note_refusal(&case, refused, &mut note);
        }
        for garbled in &case.garbled {
            note(Reached::Garbled(garbled.code));
            note(Reached::GarbledKind(garbled.kind));
            note(Reached::KindCode(garbled.kind, garbled.code));
            for route in json_routes(garbled) {
                note(Reached::Json(route));
            }
        }
    }
    let mut required: Vec<Reached> = [
        "unknown_set",
        "unknown_command",
        "unknown_argument",
        "duplicate_argument",
        "missing_argument",
        "wrong_type",
        "non_finite",
        "unknown_state",
        "unsupported_state",
        "out_of_range",
        "not_default",
        "raw_range",
        "missing_target",
        "target_type",
        "list_length",
        "bad_count",
    ]
    .map(Reached::Refused)
    .to_vec();
    required.extend(
        [
            RefusedKind::Request,
            RefusedKind::Name,
            RefusedKind::Missing,
            RefusedKind::ListValue,
            RefusedKind::Value,
            RefusedKind::Field,
            RefusedKind::Records,
            RefusedKind::Target,
        ]
        .map(Reached::RefusedKind),
    );
    required.extend(
        [
            RefusedRoute::TwoFaults,
            RefusedRoute::RawRangeArgument,
            RefusedRoute::RawRangeTarget,
            RefusedRoute::NotFiniteUnranged,
            RefusedRoute::NotFinitePastOpenEnd,
            RefusedRoute::ListValue("wrong_type"),
            RefusedRoute::ListValue("non_finite"),
            RefusedRoute::ListValue("unknown_state"),
            RefusedRoute::ListValue("unsupported_state"),
            RefusedRoute::ListValue("out_of_range"),
            RefusedRoute::BadCountRecords,
            RefusedRoute::OneValueForList,
            RefusedRoute::ListForOneValue,
            RefusedRoute::NotDefaultList,
        ]
        .map(Reached::Route),
    );
    required.extend(
        [
            "unknown_set",
            "wrong_encoding",
            "invalid_json",
            "no_packet",
            "missing_value",
            "wrong_type",
            "out_of_range",
            "wrong_constant",
            "unknown_state",
            "unsupported_state",
            "list_length",
        ]
        .map(Reached::Garbled),
    );
    required.extend(
        GarbledKind::ALL
            .into_iter()
            .filter(|kind| kind.planted_in(Encoding::Json))
            .map(Reached::GarbledKind),
    );
    required.extend(
        [
            (GarbledKind::Raw, "unknown_state"),
            (GarbledKind::Raw, "unsupported_state"),
            (GarbledKind::Raw, "out_of_range"),
            (GarbledKind::Element, "unknown_state"),
            (GarbledKind::Element, "unsupported_state"),
            (GarbledKind::Element, "out_of_range"),
            (GarbledKind::Null, "wrong_type"),
            (GarbledKind::Constant, "wrong_constant"),
            (GarbledKind::RecordConstant, "wrong_constant"),
            // A key at a pointer can't be read in it, or keyed by metadata
            // alone, the packet's document is `wrong_type`.
            (GarbledKind::Document, "no_packet"),
            (GarbledKind::Document, "wrong_type"),
        ]
        .map(|(kind, code)| Reached::KindCode(kind, code)),
    );
    required.extend(
        [
            "no_packet:object",
            "no_packet:metadata",
            "no_packet:key_removed",
            "no_packet:key_null",
            "no_packet:key_type",
            "no_packet:key_value",
            "invalid_json:cut",
            "invalid_json:trailing",
            "invalid_json:byte_order_mark",
            "invalid_json:utf8",
            "invalid_json:twice",
            "invalid_json:huge",
            "invalid_json:surrogate",
            "missing:object",
            "missing:null",
            "missing:removed",
            "at:document",
            "at:field",
            "at:element",
            "at:record_field",
            "at:argument",
            "at:argument_element",
        ]
        .map(Reached::Json),
    );
    let rare: Vec<(Reached, usize)> = required
        .into_iter()
        .map(|reached| (reached, found.get(&reached).copied().unwrap_or(0)))
        .filter(|(_, times)| *times < 5)
        .collect();
    assert!(rare.is_empty(), "planted fewer than 5 times: {rare:?}");
}

/// Why no packet matched a payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Unmatched {
    EmptyPayload,
    /// The family reads metadata, and the link gave none.
    NoMetadata,
    /// A key value no packet has.
    UnknownKey,
}

impl Unmatched {
    const ALL: [Unmatched; 3] = [
        Unmatched::EmptyPayload,
        Unmatched::NoMetadata,
        Unmatched::UnknownKey,
    ];
}

/// Planted faults reach every refusal code §8 lists for single values,
/// lists, fields and arrays, and every decoding refusal this module plants,
/// each by every route it has, at least 5 times. Routes are many and some
/// need rare layouts, so it looks at more cases than the feature test
/// does.
#[test]
fn faults_reach_every_code() {
    let mut runner = TestRunner::deterministic();
    let strategy = commands();
    let mut found: BTreeMap<Reached, usize> = BTreeMap::new();
    let mut note = |reached: Reached| *found.entry(reached).or_default() += 1;
    // Enough cases that every required fault is planted at least ten
    // times, so no small change to the generators leaves one under five:
    // the rarest, a state the packet doesn't accept in a list, about 14
    // times in 2000.
    for _ in 0..2000 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        let framed = case.bundle["families"][0].get("metadata").is_some();
        for refused in &case.refused {
            note_refusal(&case, refused, &mut note);
        }
        for garbled in &case.garbled {
            note(Reached::Garbled(garbled.code));
            note(Reached::GarbledKind(garbled.kind));
            note(Reached::KindCode(garbled.kind, garbled.code));
            if garbled.code == "no_packet" {
                let unmatched = if garbled.payload.is_empty() {
                    Unmatched::EmptyPayload
                } else if framed && garbled.metadata.is_empty() {
                    Unmatched::NoMetadata
                } else {
                    Unmatched::UnknownKey
                };
                note(Reached::Unmatched(unmatched));
            }
        }
    }
    let mut required: Vec<Reached> = [
        "unknown_set",
        "unknown_command",
        "unknown_argument",
        "duplicate_argument",
        "missing_argument",
        "wrong_type",
        "non_finite",
        "unknown_state",
        "unsupported_state",
        "out_of_range",
        "not_default",
        "raw_range",
        "missing_target",
        "target_type",
        "invalid_text",
        "contains_terminator",
        "bad_length",
        "list_length",
        "bad_count",
    ]
    .map(Reached::Refused)
    .to_vec();
    // Link values' faults are `links.rs`'s, which only their layouts have,
    // and a packet length's are `lengths.rs`'s.
    required.extend(
        RefusedKind::ALL
            .into_iter()
            .filter(|kind| !kind.link() && !kind.length())
            .map(Reached::RefusedKind),
    );
    required.extend(RefusedRoute::ALL.map(Reached::Route));
    required.extend(
        [
            "unknown_set",
            "wrong_encoding",
            "no_packet",
            "bad_checksum",
            "wrong_constant",
            "unknown_state",
            "unsupported_state",
            "out_of_range",
            "non_finite",
            "past_end",
            "no_terminator",
            "bad_length",
            "list_length",
        ]
        .map(Reached::Garbled),
    );
    required.extend(
        GarbledKind::ALL
            .into_iter()
            .filter(|kind| kind.planted_in(Encoding::Binary) && !kind.length())
            .map(Reached::GarbledKind),
    );
    required.extend(
        [
            (GarbledKind::Element, "unknown_state"),
            (GarbledKind::Element, "unsupported_state"),
            (GarbledKind::Element, "out_of_range"),
            (GarbledKind::Element, "non_finite"),
            (GarbledKind::Count, "bad_length"),
            (GarbledKind::Count, "past_end"),
            (GarbledKind::RecordConstant, "wrong_constant"),
            (GarbledKind::CutInsideArray, "past_end"),
            (GarbledKind::CutInsideArray, "no_terminator"),
            (GarbledKind::MoreBytes, "past_end"),
            (GarbledKind::MoreBytes, "no_terminator"),
        ]
        .map(|(kind, code)| Reached::KindCode(kind, code)),
    );
    required.extend(Unmatched::ALL.map(Reached::Unmatched));
    // Each at least 5 times, so that a change to the generators that makes
    // a route rare shows here before it's gone.
    let rare: Vec<(Reached, usize)> = required
        .into_iter()
        .map(|reached| (reached, found.get(&reached).copied().unwrap_or(0)))
        .filter(|(_, times)| *times < 5)
        .collect();
    assert!(rare.is_empty(), "planted fewer than 5 times: {rare:?}");
}

/// Buffer command layouts reach each form of buffer IR 2.5 adds: a size
/// tag in a fixed buffer and in one a length field gives, a terminator in
/// the latter, and a tag wider than a byte in the other byte order than
/// the family's.
#[test]
fn buffer_command_layouts_reach_every_buffer() {
    use std::collections::BTreeSet;

    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;
    use serde_json::Value;

    use super::buffer_commands;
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
    let strategy = buffer_commands();
    let mut found = BTreeSet::new();
    let mut ordered = false;
    for _ in 0..200 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        found.extend(features(&case.bundle));
        ordered |= ordered_tag(&case.bundle);
    }
    for feature in [
        "length:fixed/leading_size_bits",
        "length:field/terminator",
        "length:field/leading_size_bits",
    ] {
        assert!(
            found.contains(feature),
            "no buffer command layout uses {feature}"
        );
    }
    assert!(ordered, "no size tag is written in the other byte order");
}

/// Trailing command layouts put every kind of entry of one size after what
/// runs to the end, of either kind (an argument's field or an array), and
/// their damaged payloads reach one cut too short for those entries, and a
/// checksum among them failing.
#[test]
fn trailing_command_layouts_reach_every_entry_after_the_end() {
    use super::trailing_commands;

    let reads_to_end = |entry: &Value| {
        entry["length"]["kind"] == "remaining" || entry["count"]["kind"] == "remaining"
    };
    let mut runner = TestRunner::deterministic();
    let strategy = trailing_commands();
    let mut found = BTreeSet::new();
    let (mut short, mut summed) = (0, 0);
    for _ in 0..200 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        for packet in case.bundle["sets"][0]["commands"].as_array().unwrap() {
            let entries = packet["entries"].as_array().unwrap();
            let rest = entries.iter().position(reads_to_end).unwrap();
            found.insert(format!("rest:{}", entries[rest]["kind"].as_str().unwrap()));
            for entry in &entries[rest + 1..] {
                let kind = entry["kind"].as_str().unwrap();
                let source = match kind {
                    "field" if entry.get("argument").is_some() => "/argument",
                    "field" if entry.get("value").is_some() => "/constant",
                    _ => "",
                };
                found.insert(format!("trailing:{kind}{source}"));
            }
        }
        for garbled in &case.garbled {
            // Named by what runs to the end, which is `rest`.
            if garbled.code == "past_end" && garbled.at.as_deref() == Some("rest") {
                short += 1;
            }
            if garbled.code == "bad_checksum"
                && garbled.at.as_deref().is_some_and(|at| at.starts_with('t'))
            {
                summed += 1;
            }
        }
    }
    for shape in [
        "rest:field",
        "rest:array",
        "trailing:field/argument",
        "trailing:field/constant",
        "trailing:padding",
        "trailing:checksum",
    ] {
        assert!(
            found.contains(shape),
            "no trailing command layout reaches {shape}: {found:?}"
        );
    }
    assert!(
        short >= 5,
        "a payload too short for the entries after the end: {short}"
    );
    assert!(summed >= 5, "a checksum among them failing: {summed}");
}

/// The terminator of the field `field` of the command packet that encodes
/// `command`, if its length names one.
fn terminator_of(bundle: &Value, command: &str, field: &str) -> Option<u8> {
    let packet = bundle["sets"][0]["commands"]
        .as_array()?
        .iter()
        .find(|packet| packet["canonical"] == command)?;
    let entry = packet["entries"]
        .as_array()?
        .iter()
        .find(|entry| entry["name"] == field)?;
    let length = &entry["length"];
    let byte = match length["kind"].as_str()? {
        "terminator" => &length["byte"],
        _ => &length["terminator"],
    };
    u8::try_from(byte.as_u64()?).ok()
}

/// Every value a case plants too long for its buffer holds none of the
/// buffer's terminator, which encoding would refuse first, at the field
/// (`contains_terminator`), before any length field (`spec/encoding.md`
/// §3.4, §3.5). How many it checked whose buffer ends at `q`, the letter
/// such a value is made of unless it's the terminator.
fn long_values_avoid_terminators(case: &Commands, which: &str) -> usize {
    let mut at_q = 0;
    for refused in &case.refused {
        for fault in refused
            .faults
            .iter()
            .filter(|f| f.kind == RefusedKind::Length)
        {
            let (Some(field), Some(argument)) = (fault.at.as_deref(), fault.argument) else {
                continue;
            };
            let Some(terminator) = terminator_of(&case.bundle, &refused.command, field) else {
                continue;
            };
            let name = format!("a{argument}");
            let bytes = match refused.arguments.iter().find(|(given, _)| *given == name) {
                Some((_, Given::Text(text))) => text.as_bytes().to_vec(),
                Some((_, Given::Bytes(bytes))) => bytes.clone(),
                _ => continue,
            };
            assert!(
                !bytes.contains(&terminator),
                "{which}: {name} holds {field}'s terminator {terminator:#04x}: {refused:#?}"
            );
            at_q += usize::from(terminator == b'q');
        }
    }
    at_q
}

/// A buffer a length field gives may end at a terminator (IR 2.5), and a
/// value planted too long for it avoids that byte as one for a fixed
/// buffer does. The seed makes a buffer whose terminator is the letter the
/// value would otherwise be made of (0x71, `q`), planted with a value too
/// long for its length field.
#[test]
fn a_value_planted_too_long_never_holds_its_terminator() {
    use proptest::test_runner::{Config, RngAlgorithm, TestRng};
    let strategy = super::buffer_commands();
    let mut seed = [0_u8; 32];
    seed[..8].copy_from_slice(&56_759_u64.to_le_bytes());
    let mut runner = TestRunner::new_with_rng(
        Config::default(),
        TestRng::from_seed(RngAlgorithm::ChaCha, &seed),
    );
    let case = strategy.new_tree(&mut runner).unwrap().current();
    assert!(
        long_values_avoid_terminators(&case, "seed 56759") > 0,
        "seed 56759 no longer plants a value too long for a buffer that ends at `q` (a new \
         proptest or generator draws another case): find a seed that does"
    );
    let mut runner = TestRunner::deterministic();
    for index in 0..300 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        long_values_avoid_terminators(&case, &format!("case {index}"));
    }
}

/// Length command layouts (IR 2.5) reach every kind of length: `exact`
/// and `at_least` with and without what runs to the end, and a length
/// field of every `multiply`, of `add`s below, at and above 0, and of
/// bits that aren't whole bytes. Their requests reach payloads at an
/// `at_least` length and past it, each that encodes with its bytes after
/// the packet, and refusals named by the field and by what runs to the
/// end; their damaged payloads reach every length fault, a cut that
/// reading the length makes `too_short`, and a fault past the packet
/// that's dropped since it decodes. Each at least 5 times.
#[test]
fn length_command_layouts_reach_every_length() {
    use super::length_commands;

    let reads_to_end = |entry: &Value| {
        entry["length"]["kind"] == "remaining" || entry["count"]["kind"] == "remaining"
    };
    let mut runner = TestRunner::deterministic();
    let strategy = length_commands();
    let mut found: BTreeMap<String, usize> = BTreeMap::new();
    let mut note = |what: &str| *found.entry(what.to_string()).or_default() += 1;
    for _ in 0..300 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        assert_eq!(case.bundle["mdl_version"], "2.5");
        let packets = case.bundle["sets"][0]["commands"].as_array().unwrap();
        for packet in packets {
            let length = &packet["length"];
            let kind = length["kind"].as_str().unwrap();
            note(&format!("kind:{kind}"));
            let entries = packet["entries"].as_array().unwrap();
            if entries.iter().any(reads_to_end) {
                note(&format!("rest:{kind}"));
            }
            if kind != "field" {
                continue;
            }
            assert_ne!(length.get("multiply"), Some(&Value::from(1)));
            assert_ne!(length.get("add"), Some(&Value::from(0)));
            note(&format!(
                "multiply:{}",
                length.get("multiply").and_then(Value::as_u64).unwrap_or(1)
            ));
            let add = length.get("add").and_then(Value::as_i64).unwrap_or(0);
            note(match add.signum() {
                -1 => "add:negative",
                0 => "add:zero",
                _ => "add:positive",
            });
            let field = entries
                .iter()
                .find(|entry| entry["name"] == length["field"])
                .unwrap();
            if field["size_bits"].as_u64().unwrap() % 8 != 0 {
                note("bits:partial");
            }
        }
        for request in &case.requests {
            let packet = packets
                .iter()
                .find(|packet| packet["canonical"] == request.command.as_str())
                .unwrap();
            let length = &packet["length"];
            let bytes = length["bytes"].as_u64().map(|bytes| bytes as usize);
            match (length["kind"].as_str().unwrap(), bytes) {
                ("exact", Some(bytes)) => assert_eq!(request.payload.len(), bytes),
                ("at_least", Some(bytes)) if request.payload.len() == bytes => {
                    note("at_least:at_length");
                }
                ("at_least", Some(bytes)) => {
                    assert!(request.payload.len() > bytes);
                    note("at_least:past");
                }
                _ => {}
            }
            if let Some(longer) = &request.longer {
                assert!(longer.len() > request.payload.len());
                assert!(longer.starts_with(&request.payload));
                note("longer");
            }
        }
        for refused in &case.refused {
            if refused
                .faults
                .iter()
                .any(|fault| fault.kind == RefusedKind::PacketLength)
            {
                assert_eq!(refused.code, "bad_length");
                match refused.at.as_deref() {
                    Some("len") => note("refused:field"),
                    Some("rest") => note("refused:rest"),
                    other => panic!("a packet length's refusal names {other:?}"),
                }
            }
        }
        for garbled in &case.garbled {
            note(&format!("garbled:{:?}:{}", garbled.kind, garbled.code));
            if garbled.planted.contains("short of entry") {
                note("garbled:short");
            }
            if garbled.planted.contains("through the length field") {
                note("garbled:through");
            }
        }
    }
    let required = [
        "kind:exact",
        "kind:at_least",
        "kind:field",
        "rest:exact",
        "rest:at_least",
        "rest:field",
        "multiply:1",
        "multiply:2",
        "multiply:4",
        "add:negative",
        "add:zero",
        "add:positive",
        "bits:partial",
        "at_least:at_length",
        "at_least:past",
        "longer",
        "refused:field",
        "refused:rest",
        "garbled:Length:too_short",
        "garbled:Length:past_end",
        "garbled:Length:bad_length",
        "garbled:Cut:too_short",
        "garbled:short",
        "garbled:through",
    ];
    let rare: Vec<(&str, usize)> = required
        .into_iter()
        .map(|what| (what, found.get(what).copied().unwrap_or(0)))
        .filter(|(_, times)| *times < 5)
        .collect();
    assert!(rare.is_empty(), "reached fewer than 5 times: {rare:?}");
}

/// Tail layouts that hold their length (IR 2.5) give every request its
/// bytes after the packet, and every damage, which matches no packet, but
/// for a checksum after the name failing, by its bit flipped or by a
/// length that ends at a name the payload's begins with.
#[test]
fn tail_lengths_end_the_name_and_every_damage_is_planted() {
    use super::tail_length_commands;

    let mut runner = TestRunner::deterministic();
    let strategy = tail_length_commands();
    let mut found: BTreeMap<String, usize> = BTreeMap::new();
    let mut note = |what: String| *found.entry(what).or_default() += 1;
    for _ in 0..300 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        assert_eq!(case.bundle["mdl_version"], "2.5");
        for request in &case.requests {
            let longer = request.longer.as_ref().unwrap();
            assert!(longer.starts_with(&request.payload) && longer.len() > request.payload.len());
        }
        for garbled in &case.garbled {
            note(format!("{:?}:{}", garbled.kind, garbled.code));
            if garbled.planted.contains("a name it begins with") {
                note(format!("prefix:{}", garbled.code));
            }
        }
    }
    let required = [
        "NoPacket:no_packet",
        "Cut:no_packet",
        "Length:no_packet",
        "Length:bad_checksum",
        "Checksum:bad_checksum",
        "prefix:bad_checksum",
    ];
    let rare: Vec<(&str, usize)> = required
        .into_iter()
        .map(|what| (what, found.get(what).copied().unwrap_or(0)))
        .filter(|(_, times)| *times < 5)
        .collect();
    assert!(rare.is_empty(), "reached fewer than 5 times: {rare:?}");
}

/// Time command layouts reach every time argument the generator makes:
/// counts in integers and floats of each size, in binary fractions and
/// whole units, and text in a padded buffer, up to a terminator and in a
/// JSON string; requests giving instants and leaving a time argument to
/// its default; refused requests an instant past its field and a value of
/// another kind; and payloads whose time raw values give no instant or
/// aren't finite.
#[test]
fn time_command_layouts_reach_every_time_argument() {
    use super::{json_time_commands, time_commands};

    let mut found = BTreeSet::new();
    for (strategy, json) in [(time_commands(), false), (json_time_commands(), true)] {
        let mut runner = TestRunner::deterministic();
        for _ in 0..200 {
            let case = strategy.new_tree(&mut runner).unwrap().current();
            found.extend(features(&case.bundle));
            note_time_fields(&case.bundle, json, &mut found);
            let timed: BTreeSet<String> = case.bundle["catalog"]["commands"]
                .as_object()
                .into_iter()
                .flat_map(|commands| commands.values())
                .flat_map(|command| command["arguments"].as_array().cloned().unwrap_or_default())
                .filter(|argument| argument["type"] == "time")
                .filter_map(|argument| argument["name"].as_str().map(str::to_string))
                .collect();
            for request in &case.requests {
                if request
                    .arguments
                    .iter()
                    .any(|(_, given)| matches!(given, Given::Instant(_)))
                {
                    found.insert(format!("{json}:instant given"));
                }
                if request.defaulted.iter().any(|name| timed.contains(name)) {
                    found.insert(format!("{json}:time defaulted"));
                }
            }
            for refused in &case.refused {
                for fault in &refused.faults {
                    let argument = fault.argument.map(|index| format!("a{index}"));
                    if argument.is_some_and(|name| timed.contains(&name)) {
                        found.insert(format!("{json}:refused {}", fault.code));
                    }
                }
            }
            for garbled in &case.garbled {
                if garbled.kind == GarbledKind::Raw
                    && garbled.at.as_ref().is_some_and(|name| timed.contains(name))
                {
                    found.insert(format!("{json}:garbled {}", garbled.code));
                }
            }
        }
    }
    for feature in [
        "conversion:time",
        "conversion:time/text",
        "key:conversion.fraction_bits",
        "param_type:time",
        "false:uint",
        "false:int",
        "false:float32",
        "false:float64",
        "false:string fixed",
        "false:string terminator",
        "true:uint",
        "true:int",
        "true:float64",
        "true:string",
        "false:instant given",
        "true:instant given",
        "false:time defaulted",
        "true:time defaulted",
        "false:refused raw_range",
        "false:refused wrong_type",
        "true:refused wrong_type",
        "false:garbled out_of_range",
        "false:garbled non_finite",
        "true:garbled out_of_range",
    ] {
        assert!(
            found.contains(feature),
            "no time command layout reaches {feature}"
        );
    }
}

/// Pieced command layouts reach every piecewise conversion and inverse the
/// generator makes: inverses that rise, fall and stay flat, with each kind
/// of end, beside conversions of every kind that needs one; conversions
/// with a segment for each integer alone; arguments in another unit than
/// their field's; requests whose values are where two segments meet and
/// right beside there; and payloads whose raw values are past the range's
/// or in no segment.
#[test]
fn pieced_command_layouts_reach_every_segment() {
    use super::{json_pieced_commands, pieced_commands};

    for (strategy, encoding) in [
        (pieced_commands(), "binary"),
        (json_pieced_commands(), "JSON"),
    ] {
        let mut found = BTreeSet::new();
        let mut runner = TestRunner::deterministic();
        for _ in 0..200 {
            let case = strategy.new_tree(&mut runner).unwrap().current();
            let mut pieced = BTreeMap::new();
            note_segments(&case.bundle, &mut pieced, &mut found);
            for request in &case.requests {
                for (name, given) in &request.arguments {
                    let x = match given {
                        Given::Float(x) => *x,
                        Given::Int(n) => *n as f64,
                        Given::Uint(n) => *n as f64,
                        _ => continue,
                    };
                    let Some(places) = pieced.get(&(request.command.clone(), name.clone())) else {
                        continue;
                    };
                    let beside = |place: &f64| x == place.next_up() || x == place.next_down();
                    if places.contains(&x) {
                        found.insert("where they meet".to_string());
                    } else if places.iter().any(beside) {
                        found.insert("beside there".to_string());
                    } else {
                        found.insert("between".to_string());
                    }
                }
            }
            for garbled in &case.garbled {
                if garbled.kind == GarbledKind::Raw
                    && garbled
                        .at
                        .as_ref()
                        .is_some_and(|name| pieced.keys().any(|(_, argument)| argument == name))
                {
                    found.insert(format!("garbled {}", garbled.code));
                }
            }
        }
        for feature in [
            "inverse:piecewise",
            "inverse:linear",
            "inverse min",
            "inverse above",
            "inverse max",
            "inverse below",
            "inverse open below",
            "inverse open above",
            "one segment",
            "segments",
            "rising",
            "falling",
            "rising over the range",
            "falling over the range",
            "flat",
            "curved",
            "segment outside the range",
            "range to a segment's end",
            "tenths",
            "conversion at a half",
            "conversion:piecewise",
            "conversion:poly",
            "conversion:spline",
            "conversion:table",
            "conversion between integers",
            "units",
            "uint",
            "int",
            "float",
            "where they meet",
            "beside there",
            "between",
            "garbled out_of_range",
        ] {
            assert!(
                found.contains(feature),
                "no {encoding} pieced command layout reaches {feature}: {found:?}"
            );
        }
    }
}

/// What [`pieced_command_layouts_reach_every_segment`] finds in a bundle:
/// its piecewise inverses' and conversions' shapes, and by command and
/// argument, in the argument's unit where it's the field's, the places an
/// inverse's segments end.
fn note_segments(
    bundle: &Value,
    pieced: &mut BTreeMap<(String, String), Vec<f64>>,
    found: &mut BTreeSet<String>,
) {
    let commands = &bundle["catalog"]["commands"];
    for packet in bundle["sets"][0]["commands"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let command = packet["canonical"].as_str().unwrap_or_default();
        for entry in packet["entries"].as_array().into_iter().flatten() {
            let (inverse, conversion) = (&entry["inverse"], &entry["conversion"]);
            let either = [inverse, conversion];
            if !either.iter().any(|c| c["kind"] == "piecewise") {
                continue;
            }
            let Some(name) = entry["argument"].as_str() else {
                continue;
            };
            let kind = |c: &Value| c["kind"].as_str().unwrap_or("none").to_string();
            found.insert(format!("inverse:{}", kind(inverse)));
            found.insert(format!("conversion:{}", kind(conversion)));
            found.insert(entry["type"].as_str().unwrap_or_default().to_string());
            let argument = commands[command]["arguments"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|argument| argument["name"] == name);
            let same_unit = argument.is_some_and(|a| a.get("unit") == entry.get("unit"));
            if !same_unit {
                found.insert("units".to_string());
            }
            let segments = |c: &Value| c["segments"].as_array().cloned().unwrap_or_default();
            for end in segments(conversion)
                .iter()
                .flat_map(|segment| {
                    ["min", "above", "max", "below"].map(|end| segment[end].as_f64())
                })
                .flatten()
            {
                if entry["type"] != "float" && end.fract() != 0.0 {
                    found.insert("conversion at a half".to_string());
                }
            }
            for pair in segments(conversion).windows(2) {
                if let (Some(max), Some(min)) = (pair[0]["max"].as_f64(), pair[1]["min"].as_f64())
                    && min == max + 1.0
                {
                    found.insert("conversion between integers".to_string());
                }
            }
            let inverse = segments(inverse);
            let (Some(first), Some(last)) = (inverse.first(), inverse.last()) else {
                continue;
            };
            found.insert(
                if inverse.len() == 1 {
                    "one segment"
                } else {
                    "segments"
                }
                .to_string(),
            );
            if first.get("min").is_none() {
                found.insert("inverse open below".to_string());
            }
            if last.get("max").is_none() {
                found.insert("inverse open above".to_string());
            }
            let mut places = Vec::new();
            for segment in &inverse {
                for end in ["min", "above", "max", "below"] {
                    if let Some(place) = segment[end].as_f64() {
                        found.insert(format!("inverse {end}"));
                        places.push(place);
                    }
                }
                let formula = &segment["conversion"];
                if formula["coefficients"]
                    .as_array()
                    .is_some_and(|c| c.len() == 3)
                {
                    found.insert("curved".to_string());
                }
                let slope = formula["scale"]
                    .as_f64()
                    .or(formula["coefficients"][1].as_f64())
                    .unwrap_or(0.0);
                found.insert(
                    if slope > 0.0 {
                        "rising"
                    } else if slope < 0.0 {
                        "falling"
                    } else {
                        "flat"
                    }
                    .to_string(),
                );
            }
            if places.iter().any(|place| (place * 4.0).fract() != 0.0) {
                found.insert("tenths".to_string());
            }
            if same_unit {
                let end = |key: &str| argument.and_then(|a| a["range"][key].as_f64());
                if let (Some(min), Some(max)) = (end("min"), end("max")) {
                    let outside = |segment: &Value| {
                        segment["max"].as_f64().is_some_and(|end| end < min)
                            || segment["below"].as_f64().is_some_and(|end| end <= min)
                            || segment["min"].as_f64().is_some_and(|end| end > max)
                            || segment["above"].as_f64().is_some_and(|end| end >= max)
                    };
                    if inverse.iter().any(outside) {
                        found.insert("segment outside the range".to_string());
                    }
                    // Those outside go any way, so the range's own say
                    // which way its raw values do.
                    for segment in inverse.iter().filter(|segment| !outside(segment)) {
                        match segment["conversion"]["scale"].as_f64() {
                            Some(scale) if scale > 0.0 => {
                                found.insert("rising over the range".to_string());
                            }
                            Some(scale) if scale < 0.0 => {
                                found.insert("falling over the range".to_string());
                            }
                            _ => {}
                        }
                    }
                    if places.contains(&min) || places.contains(&max) {
                        found.insert("range to a segment's end".to_string());
                    }
                }
                pieced.insert((command.to_string(), name.to_string()), places);
            }
        }
    }
}

/// Each field with a time conversion, by its type and size or length.
fn note_time_fields(value: &Value, json: bool, found: &mut BTreeSet<String>) {
    match value {
        Value::Object(fields) => {
            if fields
                .get("conversion")
                .is_some_and(|c| c["kind"] == "time")
            {
                let ty = fields["type"].as_str().unwrap_or("");
                let kind = match (ty, fields.get("size_bits").and_then(Value::as_u64)) {
                    ("float", Some(bits)) => format!("float{bits}"),
                    ("float", None) => "float64".to_string(),
                    ("string", _) if !json => match fields["length"]["kind"].as_str() {
                        Some(kind) => format!("string {kind}"),
                        None => "string".to_string(),
                    },
                    (ty, _) => ty.to_string(),
                };
                found.insert(format!("{json}:{kind}"));
            }
            fields
                .values()
                .for_each(|inner| note_time_fields(inner, json, found));
        }
        Value::Array(items) => items
            .iter()
            .for_each(|inner| note_time_fields(inner, json, found)),
        _ => {}
    }
}

/// A time argument's raw values against the hand-written conformance
/// cases' (`conformance/encoding/time_arguments.json`), worked out there
/// apart from the testkit: a CUC count of a quarter second, ties away from
/// zero both ways, and a binary32 rounded from the nearest binary64.
#[test]
fn time_raw_values_are_the_hand_worked_ones() {
    use super::times::time_raw;
    use crate::layout::time::{Epoch, Scale, TimeMeaning, Unit};

    let count = |unit, fraction_bits, epoch: &str, scale| {
        let date: Vec<i64> = epoch[..10].split('-').map(|n| n.parse().unwrap()).collect();
        TimeMeaning::Count {
            unit,
            fraction_bits,
            epoch: Epoch {
                text: epoch.to_string(),
                label: crate::layout::label((date[0], date[1], date[2]), (0, 0, 0), 0),
            },
            scale,
        }
    };
    let at = |text: &str| crate::layout::time::read_rfc3339(text).unwrap();
    let cuc = count(Unit::S, 16, "1958-01-01T00:00:00Z", Scale::Tai);
    assert_eq!(
        time_raw(&cuc, &Shape::Uint(48), at("2026-06-01T12:00:00.25Z")),
        Some(Raw::Uint(0x80af_d2e5_4000))
    );
    let ms = count(Unit::Ms, 0, "2026-06-01T00:00:00Z", Scale::Utc);
    let int32 = Shape::Int(32, Form::TwosComplement);
    assert_eq!(
        time_raw(&ms, &int32, at("2026-06-01T00:00:00.0005Z")),
        Some(Raw::Int(1))
    );
    assert_eq!(
        time_raw(&ms, &int32, at("2026-05-31T23:59:59.9995Z")),
        Some(Raw::Int(-1))
    );
    assert_eq!(time_raw(&ms, &int32, at("2026-07-01T00:00:00Z")), None);
    let seconds = count(Unit::S, 0, "2026-06-01T00:00:00Z", Scale::Utc);
    assert_eq!(
        time_raw(
            &seconds,
            &Shape::Float(32),
            at("2027-01-18T11:33:21.000000001Z")
        ),
        Some(Raw::Float(20_000_000.0))
    );
    assert_eq!(
        time_raw(&seconds, &Shape::Float(64), at("2026-06-01T00:00:00.1Z")),
        Some(Raw::Float(0.1))
    );
}

/// The bytes a packet's op is sure to write (§7.2), as the bundle writes
/// it: a bytes constant's, or a string's, with the terminator after it
/// when it's short of its buffer.
fn op_bytes(op: &Value) -> Option<Vec<u8>> {
    let value = op["value"].as_str()?;
    match op["type"].as_str()? {
        "bytes" => crate::layout::keys::unhex(value),
        "string" => {
            let mut bytes = value.as_bytes().to_vec();
            let size = usize::try_from(op["length"]["bytes"].as_u64()?).ok()?;
            if let Some(terminator) = op["length"]["terminator"].as_u64()
                && bytes.len() < size
            {
                bytes.push(u8::try_from(terminator).ok()?);
            }
            Some(bytes)
        }
        _ => None,
    }
}

/// How a packet's op spells its key's bytes.
fn op_spelling(op: &Value) -> String {
    let value = op["value"].as_str().map_or(0, str::len) as u64;
    let size = op["length"]["bytes"].as_u64().unwrap_or(0);
    let spelling = match (op["type"].as_str(), op["length"].get("terminator")) {
        (Some("bytes"), _) => "bytes",
        (Some("string"), None) => "string fixed",
        (Some("string"), Some(_)) if value == size => "string filling its buffer",
        (Some("string"), Some(_)) if value + 1 == size => "string and terminator",
        (Some("string"), Some(_)) => "string and terminator in a longer buffer",
        _ => "other",
    };
    format!("op {spelling}")
}

/// Whether an entry takes one size in every payload, as far as the bundle
/// shows without working out arrays.
fn fixed_size(entry: &Value) -> bool {
    match entry["kind"].as_str() {
        Some("padding" | "checksum") => true,
        Some("field") => entry.get("size_bits").is_some() || entry["length"]["kind"] == "fixed",
        _ => false,
    }
}

/// Layouts keyed by bytes (IR 2.6, §7.2) reach every way a key's bytes
/// are spelled, sets that spell them both ways, and bytes constants at
/// static places, loose and in records, with the faults decoding finds in
/// them. Every set has one key whose bytes differ from packet to packet,
/// and a key planted a byte off a packet's is no packet's.
#[test]
fn bytes_command_layouts_reach_every_key_and_constant() {
    use super::bytes_commands;

    let mut runner = TestRunner::deterministic();
    let strategy = bytes_commands();
    let mut found = BTreeSet::new();
    // Enough cases that every feature is reached at least ten times, so no
    // small change to the generators leaves one under five: the rarest, a
    // record's bytes constant holding other bytes, about 19 times in 1000.
    for _ in 0..1000 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        let set = &case.bundle["sets"][0];
        let packets = set["commands"].as_array().cloned().unwrap_or_default();
        let ops: Vec<&Value> = packets.iter().map(|packet| &packet["entries"][0]).collect();
        let keys: Vec<Vec<u8>> = ops.iter().filter_map(|op| op_bytes(op)).collect();
        assert_eq!(keys.len(), packets.len(), "every op is a key");
        assert_eq!(
            keys.iter().collect::<BTreeSet<_>>().len(),
            keys.len(),
            "the keys' bytes differ"
        );
        assert!(ops.iter().any(|op| op["type"] == "bytes"));
        let length = keys.first().map_or(0, Vec::len);
        assert!(keys.iter().all(|key| key.len() == length), "one key");
        found.insert(format!("key length {length}"));
        found.extend(ops.iter().map(|op| op_spelling(op)));
        if ops.iter().any(|op| op["type"] == "string") {
            found.insert("bytes and string keys".to_string());
        }
        let bytes_constant =
            |entry: &Value| entry["type"] == "bytes" && entry.get("value").is_some();
        for packet in &packets {
            let entries = packet["entries"].as_array().cloned().unwrap_or_default();
            for index in 1..entries.len() {
                if bytes_constant(&entries[index]) && entries[..index].iter().all(fixed_size) {
                    found.insert("bytes constant at a static place".to_string());
                }
            }
        }
        let records = set["types"]
            .as_object()
            .into_iter()
            .flat_map(|types| types.values());
        for record in records {
            let entries = record["entries"].as_array().cloned().unwrap_or_default();
            if entries.iter().any(bytes_constant) {
                found.insert("bytes constant in a record".to_string());
            }
        }
        for request in &case.requests {
            if let Some((_, Raw::Bytes(_))) = request.record.first() {
                found.insert("op recorded as bytes".to_string());
            }
        }
        for garbled in &case.garbled {
            let planted = garbled.planted.as_str();
            let bytes = planted.starts_with("bytes constant");
            match garbled.kind {
                GarbledKind::Constant if bytes => {
                    found.insert(format!("loose bytes constant {}", garbled.code));
                }
                GarbledKind::RecordConstant if bytes => {
                    found.insert(format!("record bytes constant {}", garbled.code));
                }
                GarbledKind::NoPacket if planted.ends_with("the last of its bytes changed") => {
                    let held = &garbled.payload[..length];
                    assert!(!keys.iter().any(|key| key == held), "{held:?} is a key");
                    for (op, key) in ops.iter().zip(&keys) {
                        if key[..length - 1] == held[..length - 1] {
                            let ty = op["type"].as_str().unwrap_or("");
                            found.insert(format!("no_packet a byte off a {ty} key"));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    for feature in [
        "key length 1",
        "key length 16",
        "op bytes",
        "op string fixed",
        "op string filling its buffer",
        "op string and terminator",
        "op string and terminator in a longer buffer",
        "bytes and string keys",
        "bytes constant at a static place",
        "bytes constant in a record",
        "op recorded as bytes",
        "loose bytes constant wrong_constant",
        "record bytes constant wrong_constant",
        "no_packet a byte off a bytes key",
        "no_packet a byte off a string key",
    ] {
        assert!(
            found.contains(feature),
            "no bytes command layout reaches {feature}: {found:?}"
        );
    }
}

/// Checksum-order command layouts store CRCs and sums wider than a byte in
/// the other byte order than their family's, which they name (IR 2.6,
/// `decoding.md` §5.6), in families of both orders and beside a checksum
/// left in the family's; never an 8-bit checksum or `iso8473`, and never
/// the family's own order spelled; about three in four of the checksums
/// that may have an order are flipped. Their garbled payloads reach a
/// flipped checksum failing.
#[test]
fn checksum_order_command_layouts_reach_every_order() {
    use super::checksum_order_commands;

    let mut runner = TestRunner::deterministic();
    let strategy = checksum_order_commands();
    let mut found: BTreeMap<String, usize> = BTreeMap::new();
    let mut note = |label: String| *found.entry(label).or_default() += 1;
    let (mut orderable, mut flipped_count) = (0, 0);
    for _ in 0..300 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        let family = case.bundle["families"][0]["byte_order"]
            .as_str()
            .unwrap_or("big")
            .to_string();
        // Each checksum's name, and whether every packet holding one of
        // that name stores it in its own order.
        let mut flipped: BTreeMap<String, bool> = BTreeMap::new();
        for packet in case.bundle["sets"][0]["commands"].as_array().unwrap() {
            let sums: Vec<&Value> = packet["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|entry| entry["kind"] == "checksum")
                .collect();
            for sum in &sums {
                let kind = sum["algorithm"]["kind"].as_str().unwrap_or("");
                let width = sum["algorithm"]["width"].as_u64().unwrap_or(0);
                let order = sum["byte_order"].as_str();
                if matches!(kind, "crc" | "sum") && width > 8 {
                    orderable += 1;
                }
                if order.is_some() {
                    flipped_count += 1;
                }
                if let Some(name) = sum["name"].as_str() {
                    let all = flipped.entry(name.to_string()).or_insert(true);
                    *all = *all && order.is_some();
                }
                let Some(order) = order else {
                    continue;
                };
                assert_ne!(order, family, "the family's order spelled: {sum}");
                assert!(
                    matches!(kind, "crc" | "sum") && width > 8,
                    "an order on a checksum that has none: {sum}"
                );
                note(format!("{kind} in a {family} family"));
            }
            let ordered = |sum: &Value| sum.get("byte_order").is_some();
            if sums.iter().any(|sum| ordered(sum)) && !sums.iter().all(|sum| ordered(sum)) {
                note("beside one in the family's order".to_string());
            }
        }
        for garbled in &case.garbled {
            let at_flipped = garbled
                .at
                .as_ref()
                .is_some_and(|name| flipped.get(name).copied().unwrap_or(false));
            if garbled.kind == GarbledKind::Checksum && at_flipped {
                note(format!("garbled {} at a flipped checksum", garbled.code));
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
        "beside one in the family's order",
        "garbled bad_checksum at a flipped checksum",
    ] {
        let count = found.get(label).copied().unwrap_or(0);
        assert!(
            count >= 5,
            "checksum-order command layouts reach {label} {count} times: {found:?}"
        );
    }
}

/// What a pointer's tokens find in a JSON document.
enum Member<'v> {
    Value(&'v Value),
    /// No member of that name.
    Nothing,
    /// Something that isn't an object where the pointer goes through one.
    NotAnObject,
}

fn member_at<'v>(document: &'v Value, tokens: &[String]) -> Member<'v> {
    let mut at = document;
    for token in tokens {
        let Some(members) = at.as_object() else {
            return Member::NotAnObject;
        };
        match members.get(token) {
            Some(member) => at = member,
            None => return Member::Nothing,
        }
    }
    Member::Value(at)
}

/// A pointer's tokens (RFC 6901), its escapes undone.
fn pointer_tokens(pointer: &str) -> Vec<String> {
    pointer
        .split('/')
        .skip(1)
        .map(|token| token.replace("~1", "/").replace("~0", "~"))
        .collect()
}

/// Whether a decoded value is the default the definitions write, for the
/// types whose spelling there is their own.
fn is_default(value: &Arg, default: &Value) -> bool {
    match value {
        Arg::Bool(b) => default.as_bool() == Some(*b),
        Arg::I64(n) => default.as_i64() == Some(*n),
        Arg::U64(n) => default.as_u64() == Some(*n),
        Arg::Text(text) => default.as_str() == Some(text),
        _ => false,
    }
}

/// Optional command layouts (IR 2.7, `spec/encoding.md` §2.7) hold what
/// the oracle says of them and reach every state: optional fields of every
/// conversion, with the catalog's default and the packet's own; requests
/// that leave the argument out, give it, and give its default; an object
/// left out with its members; a missing member written another way as
/// `null`, with something that isn't an object on the way, and not at all;
/// packets that hold link values too; and payloads with a fault in an
/// optional member that's there, but none that is one gone or `null`.
#[test]
fn optional_command_layouts_reach_every_state() {
    use super::json_optional_commands;

    let strategy = json_optional_commands();
    let mut runner = TestRunner::deterministic();
    let mut found: BTreeMap<String, usize> = BTreeMap::new();
    let mut note = |label: &str| *found.entry(label.to_string()).or_default() += 1;
    let document = |text: &[u8]| -> Value {
        serde_json::from_slice(text).unwrap_or_else(|error| {
            panic!("{error}: {}", String::from_utf8_lossy(text));
        })
    };
    for _ in 0..500 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        let packets = case.bundle["sets"][0]["commands"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut any = false;
        for packet in &packets {
            let command = packet["canonical"].as_str().unwrap_or_default();
            let catalog = &case.bundle["catalog"]["commands"][command]["arguments"];
            // Each optional field's argument, pointer and field name.
            let mut optional: Vec<(String, Vec<String>, String, Value)> = Vec::new();
            for entry in packet["entries"].as_array().into_iter().flatten() {
                if entry.get("optional").is_none() {
                    continue;
                }
                assert_eq!(entry["optional"], true, "{entry}");
                let argument = entry["argument"].as_str().unwrap_or_default().to_string();
                let own = &packet["arguments"][&argument];
                assert!(own.get("required").is_none(), "{packet}");
                let listed = catalog
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|listed| listed["name"] == argument.as_str())
                    .cloned()
                    .unwrap_or_default();
                assert!(listed.get("list").is_none(), "{listed}");
                let default = match (own.get("default"), listed.get("default")) {
                    (Some(default), Some(_)) => {
                        note("a default the packet replaces");
                        default.clone()
                    }
                    (Some(default), None) => {
                        note("a default only the packet has");
                        default.clone()
                    }
                    (None, Some(default)) => {
                        note("the catalog's default");
                        default.clone()
                    }
                    (None, None) => panic!("an optional field without a default: {packet}"),
                };
                let through = match entry["conversion"]["kind"].as_str() {
                    Some(kind) => format!("through {kind}"),
                    None => format!("a plain {}", entry["type"].as_str().unwrap_or_default()),
                };
                note(&through);
                if entry.get("inverse").is_some() {
                    note("with an inverse");
                }
                optional.push((
                    argument,
                    pointer_tokens(entry["pointer"].as_str().unwrap_or_default()),
                    entry["name"].as_str().unwrap_or_default().to_string(),
                    default,
                ));
            }
            any |= !optional.is_empty();
            let links = packet["entries"].as_array().into_iter().flatten();
            if !optional.is_empty() && links.clone().any(|entry| entry.get("link").is_some()) {
                note("beside a link field");
            }
            for request in case.requests.iter().filter(|r| r.command == command) {
                let payload = document(&request.payload);
                let respelled = request.respelled.as_deref().map(&document);
                for (argument, tokens, field, default) in &optional {
                    let given = request.arguments.iter().any(|(name, _)| name == argument);
                    let written = matches!(member_at(&payload, tokens), Member::Value(_));
                    assert_eq!(written, given, "{argument}: {request:#?}");
                    assert_eq!(request.defaulted.contains(argument), !given);
                    assert_eq!(request.decoded.defaulted.contains(argument), !given);
                    assert_eq!(
                        request.record.iter().any(|(name, _)| name == field),
                        given,
                        "{field}: {request:#?}"
                    );
                    let decoded = request
                        .decoded
                        .arguments
                        .iter()
                        .find(|(name, _)| name == argument)
                        .map(|(_, value)| value);
                    assert!(decoded.is_some(), "{argument}: {request:#?}");
                    if given {
                        note("given");
                        if decoded.is_some_and(|value| is_default(value, default)) {
                            note("given its default");
                        }
                        continue;
                    }
                    note("left out");
                    if tokens.len() > 1 && payload.get(&tokens[0]).is_none() {
                        note("an object left out");
                    }
                    match respelled.as_ref().map(|other| member_at(other, tokens)) {
                        Some(Member::Value(Value::Null)) => note("null another way"),
                        Some(Member::Nothing) => note("missing another way"),
                        Some(Member::NotAnObject) => note("not an object on the way"),
                        other => panic!(
                            "a missing member respelled as {:?}: {request:#?}",
                            other.is_some()
                        ),
                    }
                }
                // With every optional member left out, the decoded request
                // leaves them out again.
                if optional
                    .iter()
                    .all(|(argument, ..)| request.defaulted.contains(argument))
                    && !optional.is_empty()
                {
                    let again = document(&request.again);
                    for (_, tokens, ..) in &optional {
                        assert!(!matches!(member_at(&again, tokens), Member::Value(_)));
                    }
                    note("every optional member left out");
                }
            }
            // A fault names its entry or argument, which only one packet's
            // case tells apart.
            if packets.len() == 1 {
                for garbled in &case.garbled {
                    let Some(at) = &garbled.at else { continue };
                    let field = optional.iter().any(|(_, _, field, _)| field == at);
                    let argument = optional.iter().any(|(argument, ..)| argument == at);
                    assert!(
                        !(field && garbled.code == "missing_value"),
                        "an optional member missing is no fault: {garbled:#?}"
                    );
                    if field || argument {
                        note(&format!("garbled {}", garbled.code));
                    }
                }
            }
        }
        if any {
            assert_eq!(case.bundle["mdl_version"], "2.7");
            note("a set with optional fields");
        } else {
            assert_ne!(case.bundle["mdl_version"], "2.7");
            note("a set without");
        }
    }
    // A payload's fault is told to its packet only in a set of one, a third
    // of them, so those are fewer.
    for (label, least) in [
        ("garbled wrong_type", 3),
        ("garbled out_of_range", 3),
        ("garbled unknown_state", 3),
    ] {
        let count = found.get(label).copied().unwrap_or(0);
        assert!(
            count >= least,
            "optional command layouts reach {label} {count} times: {found:?}"
        );
    }
    for label in [
        "a set with optional fields",
        "a set without",
        "the catalog's default",
        "a default the packet replaces",
        "a default only the packet has",
        "a plain uint",
        "a plain int",
        "a plain float",
        "a plain bool",
        "a plain string",
        "through states",
        "through linear",
        "through piecewise",
        "through time",
        "with an inverse",
        "given",
        "given its default",
        "left out",
        "an object left out",
        "every optional member left out",
        "null another way",
        "missing another way",
        "not an object on the way",
        "beside a link field",
    ] {
        let count = found.get(label).copied().unwrap_or(0);
        assert!(
            count >= 5,
            "optional command layouts reach {label} {count} times: {found:?}"
        );
    }
}
