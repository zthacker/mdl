//! Targets for messages against the kitchen sink: telemetry decoded,
//! command payloads decoded, and command requests encoded. Each documents
//! the layout it reads its input in (see `input.rs`).

use std::collections::BTreeSet;
use std::fmt::{Debug, Display};

use mdl::bindings::NativeId;
use mdl::decode::{Decoded, DecodedCommand, Value};
use mdl::encode::{ArgumentValue, CommandRequest, RawValue};
use mdl::ir::{CommandPacket, Conversion, Entry, ScalarType, TimeUnit};
use mdl::message::{Message, MetaValue, Payload};
use mdl::route::FamilySets;
use mdl::time::Timestamp;

use crate::input::Input;
use crate::kitchen::{Argument, kitchen_sink};

/// 2026-01-01T00:00:00Z in Unix seconds: ground times count from it.
const EPOCH: i64 = 1_767_225_600;

/// Telemetry, decoded by one of the kitchen sink's families, resolved by
/// its bindings. Layout:
/// - the family: a byte, its index modulo the seven; from 128, the payload
///   is delivered in the other encoding;
/// - the ground time: four bytes, signed seconds from 2026-01-01T00:00:00Z,
///   little-endian, so binding timelines are crossed;
/// - metadata, as `metadata` reads it;
/// - the payload, the rest.
///
/// Decoding is stateless, so decoding a message twice gives the same; what
/// decodes passes `check_decoded`.
pub fn decode(data: &[u8]) {
    let sink = kitchen_sink();
    let mut input = Input::new(data);
    let choice = input.byte();
    let family = &sink.families[usize::from(choice & 0x7f) % sink.families.len()];
    let json = family.json != (choice >= 0x80);
    let Some(ground) = Timestamp::new(EPOCH + i64::from(input.i32()), 0) else {
        return;
    };
    let pairs = metadata(&mut input, &family.metadata);
    let metadata = borrowed(&pairs);
    let message = Message::new(payload(json, input.rest()), ground).with_metadata(&metadata);
    let first = family.sets.decode(&message, &sink.bindings);
    let second = family.sets.decode(&message, &sink.bindings);
    // Debug, so a NaN decoded twice is the same.
    assert_eq!(
        format!("{first:?}"),
        format!("{second:?}"),
        "the same message decoded twice"
    );
    match first {
        Ok(decoded) => check_decoded(&decoded, &sink.params),
        Err(error) => check_error(error.code(), &error),
    }
}

/// A command payload, decoded by one of the kitchen sink's command sets.
/// Layout:
/// - the set: a byte, its index modulo the five; from 128, the payload is
///   delivered in the other encoding;
/// - metadata, as `metadata` reads it;
/// - the payload, the rest.
///
/// What decodes passes `check_command_payload`.
pub fn decode_command(data: &[u8]) {
    let sink = kitchen_sink();
    let mut input = Input::new(data);
    let choice = input.byte();
    let set = &sink.command_sets[usize::from(choice & 0x7f) % sink.command_sets.len()];
    let family = &sink.families[set.family];
    let json = family.json != (choice >= 0x80);
    let pairs = metadata(&mut input, &family.metadata);
    let metadata = borrowed(&pairs);
    let message = Message::new(payload(json, input.rest()), epoch()).with_metadata(&metadata);
    check_command_payload(&family.sets, &set.name, family.json, &message);
}

/// A command request for one of the kitchen sink's command sets. Layout:
/// - the set: a byte, its index modulo the five;
/// - the command: a byte, modulo the set's commands and one more, a name
///   the catalog hasn't got;
/// - how many arguments: a byte, modulo 8; then each one's name, a byte
///   modulo the command's arguments and one more, a name it hasn't got,
///   and its value, as `value` reads it;
/// - the target: a byte, modulo 4, for none, an integer of eight bytes,
///   the decimal digits of one, or any text, as `text` reads it;
/// - link values: for each name the set's family declares, in order, then
///   for one it doesn't, a byte: odd gives the name a raw value, as `raw`
///   reads it. An input that ends before them gives none, as inputs did
///   before link values.
///
/// A request that encodes gives a payload that decodes, with its
/// metadata, to the same command with every argument the catalog gives it
/// (`spec/encoding.md` §7.4), a bool or an enum's state as it was given
/// (no conversion rounds them, §3.1), and the request that gives encodes
/// again, in a JSON family to the same payload. An optional field's
/// member is there when the request gave its argument (§2.7).
pub fn encode(data: &[u8]) {
    let sink = kitchen_sink();
    let mut input = Input::new(data);
    let set = &sink.command_sets[input.choose(sink.command_sets.len())];
    let family = &sink.families[set.family];
    let command = set.commands.get(input.choose(set.commands.len() + 1));
    let arguments: &[Argument] = command.map_or(&[], |command| &command.arguments);
    let name = command.map_or("undeclared.command", |command| command.name.as_str());
    let mut request = CommandRequest::new(set.name.as_str(), name);
    for _ in 0..input.choose(8) {
        let argument = arguments.get(input.choose(arguments.len() + 1));
        let states = argument.map_or(&[][..], |argument| argument.states.as_slice());
        let name = argument.map_or("undeclared", |argument| argument.name.as_str());
        request
            .arguments
            .push((name.to_string(), value(&mut input, states, true)));
    }
    request.target = match input.choose(4) {
        0 => None,
        1 => Some(NativeId::from(input.u64())),
        2 => Some(NativeId::from_text(input.u64().cast_signed().to_string())),
        _ => Some(NativeId::from_text(text(&mut input))),
    };
    for name in family.link.iter().map(String::as_str).chain(["undeclared"]) {
        if input.byte() % 2 == 1 {
            request.link.insert(name.to_string(), raw(&mut input));
        }
    }
    let encoded = match family.sets.encode(&request) {
        Ok(encoded) => encoded,
        Err(error) => {
            check_error(error.code(), &error);
            return;
        }
    };
    let metadata = encoded.metadata();
    let message =
        Message::new(payload(family.json, &encoded.payload), epoch()).with_metadata(&metadata);
    let decoded = match family.sets.decode_command(&set.name, &message) {
        Ok(decoded) => decoded,
        Err(error) => panic!("{request:?} encoded to a payload that didn't decode: {error}"),
    };
    assert_eq!(decoded.command(), request.command, "the command encoded");
    // Each link field decodes as the value the encoder wrote in it.
    for entry in &encoded.packet.entries {
        let Entry::Field(field) = entry else {
            continue;
        };
        let Some(link) = &field.link else {
            continue;
        };
        let written = encoded.record.get(&field.name);
        let read = decoded.link.get(link.as_str());
        assert!(
            same_raw(written, read),
            "{request:?}: link value {link} wrote {written:?} and read {read:?}"
        );
    }
    let catalog: Vec<&str> = arguments
        .iter()
        .map(|argument| argument.name.as_str())
        .collect();
    assert_eq!(
        names(&decoded),
        catalog,
        "{request:?}: the arguments decoded"
    );
    for (name, given) in &request.arguments {
        let state = matches!(given, ArgumentValue::Text(_))
            && arguments
                .iter()
                .any(|argument| argument.name == *name && !argument.states.is_empty());
        if matches!(given, ArgumentValue::Bool(_)) || state {
            let back = decoded
                .arguments
                .iter()
                .find(|(decoded, _)| decoded == name)
                .map(|(_, value)| value);
            assert_eq!(back, Some(given), "{request:?}: argument {name}");
        }
    }
    // An optional field's member (IR 2.7) is in the payload when the
    // request gave its argument, and the decoded command says which.
    for entry in &encoded.packet.entries {
        let Entry::Field(field) = entry else {
            continue;
        };
        let (Some(true), Some(argument)) = (field.optional, field.argument.as_deref()) else {
            continue;
        };
        assert_eq!(
            decoded.defaulted.contains(&argument),
            encoded.defaulted.contains(&argument),
            "{request:?}: whether {argument}'s optional member was written"
        );
    }
    match family.sets.encode(&decoded.request()) {
        // No JSON field of the kitchen sink converts its argument, so the
        // decoded request writes the text the first one did, a member
        // left out included.
        Ok(again) if family.json => assert_eq!(
            again.payload, encoded.payload,
            "{request:?}: the payload its decoded request encodes to"
        ),
        Ok(_) => {}
        Err(error) => panic!("{request:?} decoded to a request that didn't encode: {error}"),
    }
}

/// A decoding or encoding error, for a definition that passed validation:
/// it has a code and a message, and isn't `invalid_layout`, which MDL
/// gives only for a definition validation refuses.
pub(crate) fn check_error(code: &str, error: &(impl Display + Debug)) {
    assert!(
        !code.is_empty() && !error.to_string().is_empty(),
        "{error:?}"
    );
    assert_ne!(
        code, "invalid_layout",
        "a valid definition refused as invalid: {error}"
    );
}

/// A decoded message: each sample is a catalog param's, and each
/// engineering value listed is found again at its path.
pub(crate) fn check_decoded(decoded: &Decoded<'_>, params: &BTreeSet<String>) {
    for sample in &decoded.samples {
        assert!(
            params.contains(sample.param),
            "a sample of {}, which isn't a catalog param",
            sample.param
        );
    }
    for (path, value) in decoded.engineering_values() {
        let found = decoded.engineering(&path);
        // Debug, so a NaN found is the NaN listed.
        assert_eq!(
            format!("{found:?}"),
            format!("{:?}", Some(value)),
            "the engineering value at {path}"
        );
    }
}

/// A command payload, decoded by the named set. One that decodes gives a
/// request that encodes, since what decoding gives the catalog allows
/// (`spec/encoding.md` §7.4), and that payload decodes to the same
/// command, every argument but a float the same: only a conversion and its
/// inverse round, and they round floats. Its link values come back as they
/// were, raw values that nothing converts. The one exception is a target
/// field holding empty text, which decoding reports as it is but which is
/// no native id (`spec/api.md` §1): its request names no target, so it's
/// `missing_target`.
pub(crate) fn check_command_payload(
    sets: &FamilySets,
    set: &str,
    json: bool,
    message: &Message<'_>,
) {
    let decoded = match sets.decode_command(set, message) {
        Ok(decoded) => decoded,
        Err(error) => {
            check_error(error.code(), &error);
            return;
        }
    };
    let request = decoded.request();
    let empty_target = decoded
        .target
        .as_ref()
        .and_then(NativeId::as_text)
        .is_some_and(str::is_empty);
    if empty_target {
        let refused = sets.encode(&request).err().map(|error| error.code());
        assert_eq!(
            refused,
            Some("missing_target"),
            "{request:?}: a target of empty text"
        );
        return;
    }
    let encoded = match sets.encode(&request) {
        Ok(encoded) => encoded,
        // A time decoded as the last nanosecond before a leap second can
        // encode to a count past its field (`spec/encoding.md` §7.4).
        Err(error)
            if error.code() == "raw_range"
                && request
                    .arguments
                    .iter()
                    .any(|(_, value)| at_leap_edge(value)) =>
        {
            return;
        }
        Err(error) => panic!("{request:?}, decoded from a payload, didn't encode: {error}"),
    };
    let metadata = encoded.metadata();
    let again = Message::new(payload(json, &encoded.payload), epoch()).with_metadata(&metadata);
    match sets.decode_command(set, &again) {
        Ok(back) => {
            assert_eq!(
                back.command(),
                decoded.command(),
                "{request:?}: the command"
            );
            // What the payload didn't hold, the payload its request made
            // doesn't either: an argument the set doesn't encode, and an
            // optional member that was missing (IR 2.7).
            assert_eq!(
                back.defaulted, decoded.defaulted,
                "{request:?}: the defaulted arguments"
            );
            for ((name, value), (_, again)) in decoded.arguments.iter().zip(&back.arguments) {
                if exact(decoded.packet, name, value) {
                    assert_eq!(again, value, "{request:?}: argument {name}");
                }
            }
            assert!(
                back.link.keys().eq(decoded.link.keys()),
                "{request:?}: link values {:?}",
                back.link
            );
            for ((name, value), again) in decoded.link.iter().zip(back.link.values()) {
                assert!(
                    same_link(json, value, again),
                    "{request:?}: link value {name} came back {again:?}"
                );
            }
        }
        Err(error) => panic!("{request:?} encoded to a payload that didn't decode: {error}"),
    }
}

/// Whether a link value comes back from its payload encoded again: in a
/// binary payload bit for bit, a NaN's payload included (`spec/encoding.md`
/// §7.4); in JSON, which writes −0.0 as `0` (§5), a float by its value.
fn same_link(json: bool, value: &RawValue, again: &RawValue) -> bool {
    match (value, again) {
        (RawValue::Float(x), RawValue::Float(y)) if json => x == y,
        (RawValue::Float(x), RawValue::Float(y)) => x.to_bits() == y.to_bits(),
        _ => value == again,
    }
}

/// Whether a value decoded comes back as it is when encoded and decoded
/// again (`spec/encoding.md` §7.4): anything but a float, or a list holding
/// one; and a time only where its field promises it, as text or as an
/// integer count in steps of 2 ns or more, unless it's the last nanosecond
/// before a leap second, which every count inside that second reads as.
fn exact(packet: &CommandPacket, name: &str, value: &ArgumentValue) -> bool {
    match value {
        ArgumentValue::Float(_) => false,
        ArgumentValue::List(items) => items.iter().all(|item| exact(packet, name, item)),
        ArgumentValue::Time(_) => !at_leap_edge(value) && time_kept(packet, name),
        _ => true,
    }
}

/// Whether the field that encodes argument `name` keeps its instants: a
/// time conversion of text, or of an integer count whose step, a unit over
/// 2^fraction_bits, is 2 ns or more. A float count, a finer step, and a
/// list's elements (no field of the packet's own) may not.
fn time_kept(packet: &CommandPacket, name: &str) -> bool {
    let field = packet.entries.iter().find_map(|entry| match entry {
        Entry::Field(field) if field.argument.as_deref() == Some(name) => Some(field),
        _ => None,
    });
    let Some(field) = field else {
        return false;
    };
    match &field.conversion {
        Some(Conversion::Time { unit: None, .. }) => true,
        Some(Conversion::Time {
            unit: Some(unit),
            fraction_bits,
            ..
        }) => {
            let nanos: u128 = match unit {
                TimeUnit::S => 1_000_000_000,
                TimeUnit::Ms => 1_000_000,
                TimeUnit::Us => 1_000,
                _ => 1,
            };
            let twice_step_scaled = 2_u128 << fraction_bits.unwrap_or(0);
            matches!(field.ty, ScalarType::Uint | ScalarType::Int) && nanos >= twice_step_scaled
        }
        _ => false,
    }
}

/// Whether a value is a time at the last nanosecond before a month's first
/// day, which a count inside a leap second reads as (`spec/decoding.md`
/// §8.1): every leap second ends a month.
fn at_leap_edge(value: &ArgumentValue) -> bool {
    let ArgumentValue::Time(at) = value else {
        return false;
    };
    at.nanos() == 999_999_999
        && Timestamp::new(at.seconds() + 1, 0).is_some_and(|next| {
            next.seconds().rem_euclid(86_400) == 0 && next.to_string().get(8..10) == Some("01")
        })
}

/// A metadata value as an input gives it.
pub(crate) enum Meta {
    Uint(u64),
    Int(i64),
    Text(String),
}

/// Metadata pairs. Layout: how many, a byte modulo 4; then each pair's
/// name, a byte modulo `names` and one more, a name nobody declares; and
/// its value: a kind, a byte modulo 4, then eight bytes, little-endian, as
/// a uint, an int or the decimal digits of an int, or any text, as `text`
/// reads it.
fn metadata(input: &mut Input<'_>, names: &[String]) -> Vec<(String, Meta)> {
    (0..input.choose(4))
        .map(|_| {
            let name = names
                .get(input.choose(names.len() + 1))
                .map_or("undeclared", String::as_str)
                .to_string();
            let meta = match input.choose(4) {
                0 => Meta::Uint(input.u64()),
                1 => Meta::Int(input.u64().cast_signed()),
                2 => Meta::Text(input.u64().cast_signed().to_string()),
                _ => Meta::Text(text(input)),
            };
            (name, meta)
        })
        .collect()
}

/// Any text: a length byte, modulo 32, then that many bytes as UTF-8,
/// what isn't being replaced.
fn text(input: &mut Input<'_>) -> String {
    let length = input.choose(32);
    String::from_utf8_lossy(input.take(length)).into_owned()
}

/// Metadata as a message carries it.
pub(crate) fn borrowed(pairs: &[(String, Meta)]) -> Vec<(&str, MetaValue<'_>)> {
    pairs
        .iter()
        .map(|(name, meta)| {
            let value = match meta {
                Meta::Uint(n) => MetaValue::Uint(*n),
                Meta::Int(n) => MetaValue::Int(*n),
                Meta::Text(text) => MetaValue::Text(text),
            };
            (name.as_str(), value)
        })
        .collect()
}

/// An argument's value. Layout: its kind, a byte modulo 9, then:
/// - a bool: a byte, odd for true;
/// - a uint, an int or a float: eight bytes, a float any bits, NaN and the
///   infinities among them;
/// - a small int: a signed byte;
/// - text: a length byte; below 128, that many bytes as UTF-8, what isn't
///   being replaced; from 128, one of `states` by index, if there are any;
/// - bytes: a length byte, modulo 64, then that many;
/// - a list (only where `list`; a small int otherwise): a length byte,
///   modulo 6, then that many values, none of them a list;
/// - an instant (IR 2.6): eight bytes, nanoseconds since
///   1970-01-01T00:00:00Z as a signed integer.
fn value(input: &mut Input<'_>, states: &[String], list: bool) -> ArgumentValue {
    match input.choose(9) {
        0 => ArgumentValue::Bool(input.byte() % 2 == 1),
        1 => ArgumentValue::Uint(input.u64()),
        2 => ArgumentValue::Int(input.u64().cast_signed()),
        3 => ArgumentValue::Float(f64::from_bits(input.u64())),
        5 => {
            let length = input.byte();
            match states.get(usize::from(length & 0x7f) % states.len().max(1)) {
                Some(state) if length >= 0x80 => ArgumentValue::Text(state.clone()),
                _ => {
                    let bytes = input.take(usize::from(length & 0x7f));
                    ArgumentValue::Text(String::from_utf8_lossy(bytes).into_owned())
                }
            }
        }
        6 => {
            let length = input.choose(64);
            ArgumentValue::Bytes(input.take(length).to_vec())
        }
        7 if list => {
            let length = input.choose(6);
            ArgumentValue::List((0..length).map(|_| value(input, states, false)).collect())
        }
        8 => ArgumentValue::Time(Timestamp::from_unix_nanos(input.u64().cast_signed())),
        _ => ArgumentValue::Int(i64::from(input.byte().cast_signed())),
    }
}

/// A raw value, as a link field takes one. Layout: its kind, a byte modulo
/// 5, then:
/// - an integer: eight bytes, unsigned;
/// - a float: eight bytes, any bits, NaN and the infinities among them;
/// - a bool: a byte, odd for true;
/// - text: as `text` reads it;
/// - bytes: a length byte, modulo 16, then that many.
fn raw(input: &mut Input<'_>) -> RawValue {
    match input.choose(5) {
        0 => RawValue::Integer(i128::from(input.u64())),
        1 => RawValue::Float(f64::from_bits(input.u64())),
        2 => RawValue::Bool(input.byte() % 2 == 1),
        3 => RawValue::Text(text(input)),
        _ => {
            let length = input.choose(16);
            RawValue::Bytes(input.take(length).to_vec())
        }
    }
}

/// A raw value as the encoder's record holds it and as a decoded command
/// gives it back: the same value, a float by its bits.
fn same_raw(written: Option<&Value<'_>>, read: Option<&RawValue>) -> bool {
    match (written, read) {
        (Some(Value::Uint(n)), Some(RawValue::Integer(m))) => i128::from(*n) == *m,
        (Some(Value::Int(n)), Some(RawValue::Integer(m))) => i128::from(*n) == *m,
        (Some(Value::Float(x)), Some(RawValue::Float(y))) => x.to_bits() == y.to_bits(),
        (Some(Value::Bool(a)), Some(RawValue::Bool(b))) => a == b,
        (Some(Value::Str(a)), Some(RawValue::Text(b))) => a == b,
        (Some(Value::Bytes(a)), Some(RawValue::Bytes(b))) => a == b,
        _ => false,
    }
}

/// The names of a decoded command's arguments, in the order decoded.
fn names<'a>(decoded: &'a DecodedCommand<'_>) -> Vec<&'a str> {
    decoded.arguments.iter().map(|(name, _)| *name).collect()
}

fn payload(json: bool, bytes: &[u8]) -> Payload<'_> {
    if json {
        Payload::Json(bytes)
    } else {
        Payload::Binary(bytes)
    }
}

/// The ground time of a command payload, which nothing resolves at.
fn epoch() -> Timestamp {
    Timestamp::from_unix_nanos(EPOCH * 1_000_000_000)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{check_command_payload, epoch, payload};
    use crate::generated::family_sets;
    use mdl::message::Message;

    /// The layouts target found these, a time decoded from a command's
    /// payload, encoded and decoded again, coming back as `spec/encoding.md`
    /// §7.4 allows but not exactly; kept as definitions and payloads, since
    /// a generator change changes what a seed makes (TESTING.md).
    #[test]
    fn a_time_comes_back_as_its_field_promises() {
        let field = |op: u8, ty: &str, bits: u32, epoch: &str, scale: &str| {
            json!({ "name": format!("P{op}"), "canonical": format!("c.p{op}"), "entries": [
                { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": op },
                { "kind": "field", "name": "at", "type": ty, "size_bits": bits, "argument": "at",
                  "conversion": { "kind": "time", "epoch": epoch, "scale": scale, "unit": "s" } }
            ] })
        };
        let argument = json!({ "arguments": [{ "name": "at", "type": "time" }] });
        let bundle = json!({
            "mdl_version": "2.6",
            "catalog": { "commands": {
                "c.p1": argument, "c.p2": argument, "c.p3": argument, "c.p4": argument
            } },
            "families": [{ "name": "t", "encoding": "binary", "byte_order": "big",
                           "alias": { "kind": "fixed", "value": "t-1" } }],
            "sets": [{ "name": "t_v1", "family": "t", "commands": [
                // A float count: 1.5000000000000002e-08 s reads as 15 ns,
                // written again as 1.5e-08, which reads as 14.
                field(1, "float", 64, "2026-06-01T00:00:00Z", "utc"),
                // Count 0 from the TAI label 2017-01-01T00:00:36.6, inside
                // the leap second, reads as 2016-12-31T23:59:59.999999999Z,
                // whose nearest count is -1: raw_range in a uint8.
                field(2, "uint", 8, "2017-01-01T00:00:36.6Z", "tai"),
                // Count 6 from 00:00:30.6 reads the same, written again as
                // 5, which reads as 23:59:59.6.
                field(3, "int", 8, "2017-01-01T00:00:30.6Z", "tai"),
                // Whole seconds on utc: back exactly, as the check asserts.
                field(4, "uint", 32, "2026-06-01T00:00:00Z", "utc"),
            ] }]
        });
        let sets = family_sets(&bundle, "t");
        let float = 1.500_000_000_000_000_2e-8_f64.to_bits().to_be_bytes();
        let payloads: [Vec<u8>; 4] = [
            [&[1][..], &float].concat(),
            vec![2, 0],
            vec![3, 6],
            vec![4, 0, 0, 0x0e, 0x10],
        ];
        for bytes in &payloads {
            let message = Message::new(payload(false, bytes), epoch());
            check_command_payload(&sets, "t_v1", false, &message);
        }
    }
}
