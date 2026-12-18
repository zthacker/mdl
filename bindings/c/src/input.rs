//! Requests read as the runtime's inputs (`spec/api.md` §2). A request is
//! one value: an object of the operation's inputs, by the names this
//! module's functions give. One of the wrong shape is [`Invalid`], which
//! says what was expected: the caller's mistake, apart from an MDL error.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use mdl::bindings::NativeId;
use mdl::decode::{EventTime, SampleValue};
use mdl::encode::{ArgumentValue, CommandRequest, RawValue, TelemetryRequest};
use mdl::ir::{Frame, TimeUnit};
use mdl::message::{Message, MetaValue, Payload};
use mdl::runtime::Value;
use mdl::time::Timestamp;
use mdl::validate::MAX_NESTING;

/// A request that isn't one: what was expected of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invalid(pub String);

type Read<T> = Result<T, Invalid>;

fn bad<T>(message: impl Into<String>) -> Read<T> {
    Err(Invalid(message.into()))
}

/// The deepest a raw value nests, its own level included. Validation nests
/// a packet's structs and arrays of arrays at most `MAX_NESTING` deep
/// (`spec/decoding.md` §5.5), each level at most two raw levels (an
/// array's list, then a record's object; a level of an array of arrays is
/// one list), so no packet's raw value nests deeper than
/// 2 × `MAX_NESTING` + 2; this leaves room.
pub const DEEPEST: usize = 128;
const _: () = assert!(DEEPEST >= 2 * MAX_NESTING + 2);
const _: () = assert!(crate::cbor::MAX_DEPTH >= DEEPEST + 8);

/// A message to decode: its payload's bytes, its metadata and the instant
/// the ground received it, borrowed from the request.
pub struct MessageInput<'v> {
    payload: &'v [u8],
    metadata: Vec<(&'v str, MetaValue<'v>)>,
    ground_time: Timestamp,
}

impl<'v> MessageInput<'v> {
    /// The payload's bytes, which the runtime reads in the family's
    /// encoding (`Runtime::payload`).
    pub fn bytes(&self) -> &'v [u8] {
        self.payload
    }

    /// The message, with `payload` (these bytes, typed by the family).
    pub fn message<'m>(&'m self, payload: Payload<'m>) -> Message<'m> {
        Message::new(payload, self.ground_time).with_metadata(&self.metadata)
    }
}

/// A decode request: `family` (text), `payload` (bytes), `ground_time`
/// (an instant) and, optionally, `metadata` (an object of integers and
/// text).
pub fn decode(request: &Value) -> Read<(&str, MessageInput<'_>)> {
    const SHAPE: &str = "a decode request is an object of family (text), payload (bytes), \
                         ground_time (an instant) and, optionally, metadata (an object of \
                         names to integers or text)";
    let mut family = None;
    let mut message = Parts::default();
    for (key, value) in object(request, SHAPE)? {
        match key.as_str() {
            "family" => family = Some(text(value, "a decode request's family")?),
            _ if message.take(key, value, true)? => {}
            _ => return bad(SHAPE),
        }
    }
    match (family, message.finish(true)) {
        (Some(family), Some(message)) => Ok((family, message)),
        _ => bad(SHAPE),
    }
}

/// A decode_many request: `family` (text) and `messages`, a list of
/// objects of `payload`, `ground_time` and, optionally, `metadata`.
pub fn decode_many(request: &Value) -> Read<(&str, Vec<MessageInput<'_>>)> {
    const SHAPE: &str = "a decode_many request is an object of family (text) and messages (a \
                         list of objects of payload, ground_time and, optionally, metadata)";
    let mut family = None;
    let mut messages = None;
    for (key, value) in object(request, SHAPE)? {
        match key.as_str() {
            "family" => family = Some(text(value, "a decode_many request's family")?),
            "messages" => {
                let Value::List(items) = value else {
                    return bad(SHAPE);
                };
                let mut read = Vec::with_capacity(items.len());
                for item in items {
                    let mut message = Parts::default();
                    for (key, value) in object(item, SHAPE)? {
                        if !message.take(key, value, true)? {
                            return bad(SHAPE);
                        }
                    }
                    read.push(message.finish(true).ok_or(Invalid(SHAPE.to_string()))?);
                }
                messages = Some(read);
            }
            _ => return bad(SHAPE),
        }
    }
    match (family, messages) {
        (Some(family), Some(messages)) => Ok((family, messages)),
        _ => bad(SHAPE),
    }
}

/// A decode_command request: `family` and `set` (text), `payload` (bytes)
/// and, optionally, `metadata`. A command's decoding takes no ground time
/// (`spec/api.md` §2.7), so the message carries the epoch, which nothing
/// reads.
pub fn decode_command(request: &Value) -> Read<(&str, &str, MessageInput<'_>)> {
    const SHAPE: &str = "a decode_command request is an object of family and set (text), \
                         payload (bytes) and, optionally, metadata (an object of names to \
                         integers or text)";
    let mut family = None;
    let mut set = None;
    let mut message = Parts::default();
    for (key, value) in object(request, SHAPE)? {
        match key.as_str() {
            "family" => family = Some(text(value, "a decode_command request's family")?),
            "set" => set = Some(text(value, "a decode_command request's set")?),
            _ if message.take(key, value, false)? => {}
            _ => return bad(SHAPE),
        }
    }
    match (family, set, message.finish(false)) {
        (Some(family), Some(set), Some(message)) => Ok((family, set, message)),
        _ => bad(SHAPE),
    }
}

/// A message's parts as they're found among a request's keys.
#[derive(Default)]
struct Parts<'v> {
    payload: Option<&'v [u8]>,
    metadata: Vec<(&'v str, MetaValue<'v>)>,
    ground_time: Option<Timestamp>,
}

impl<'v> Parts<'v> {
    /// Whether `key` is one of a message's, its value kept; a ground time
    /// is one only where the operation reads it.
    fn take(&mut self, key: &str, value: &'v Value, timed: bool) -> Read<bool> {
        match key {
            "payload" => {
                let Value::Bytes(bytes) = value else {
                    return bad("a message's payload is bytes");
                };
                self.payload = Some(bytes);
            }
            "metadata" => self.metadata = metadata(value)?,
            "ground_time" if timed => {
                self.ground_time = Some(instant(value, "a message's ground_time")?);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn finish(self, timed: bool) -> Option<MessageInput<'v>> {
        let ground_time = match (timed, self.ground_time) {
            (true, at) => at?,
            (false, _) => Timestamp::from_unix_nanos(0),
        };
        Some(MessageInput {
            payload: self.payload?,
            metadata: self.metadata,
            ground_time,
        })
    }
}

/// Metadata: names, as the link names them, to integers or text.
fn metadata(value: &Value) -> Read<Vec<(&str, MetaValue<'_>)>> {
    const SHAPE: &str = "a message's metadata is an object of names (such as \"apid\") to \
                         integers or text";
    let mut metadata = Vec::new();
    for (name, value) in object(value, SHAPE)? {
        let meta = match value {
            Value::Integer(n) => match (u64::try_from(*n), i64::try_from(*n)) {
                (Ok(n), _) => MetaValue::Uint(n),
                (_, Ok(n)) => MetaValue::Int(n),
                _ => {
                    return bad(format!(
                        "metadata {name}: an integer metadata value is from -2^63 to 2^64 - 1"
                    ));
                }
            },
            Value::Text(text) => MetaValue::Text(text),
            _ => return bad(SHAPE),
        };
        metadata.push((name.as_str(), meta));
    }
    Ok(metadata)
}

/// An encode request: `family`, `set` and `command` (text) and,
/// optionally, `arguments` (an object of values by argument name),
/// `native_id` (an integer or text, or absent) and `link` (an object of
/// raw values by link value name).
pub fn encode(request: &Value) -> Read<(&str, CommandRequest)> {
    const SHAPE: &str = "an encode request is an object of family, set and command (text) and, \
                         optionally, arguments (an object of argument names to values), \
                         native_id (an integer or text) and link (an object of link value names \
                         to raw values)";
    let mut family = None;
    let mut set = None;
    let mut command = None;
    let mut arguments = Vec::new();
    let mut target = None;
    let mut link = BTreeMap::new();
    for (key, value) in object(request, SHAPE)? {
        match key.as_str() {
            "family" => family = Some(text(value, "an encode request's family")?),
            "set" => set = Some(text(value, "an encode request's set")?),
            "command" => command = Some(text(value, "an encode request's command")?),
            "arguments" => {
                const SHAPE: &str =
                    "an encode request's arguments is an object of argument names to values";
                for (name, value) in object(value, SHAPE)? {
                    arguments.push((name.clone(), argument(value, name, 0)?));
                }
            }
            "native_id" if *value == Value::Absent => {}
            "native_id" => target = Some(native_id(value)?),
            "link" => {
                const SHAPE: &str =
                    "an encode request's link is an object of link value names to raw values";
                for (name, value) in object(value, SHAPE)? {
                    link.insert(name.clone(), raw_value(value, name, 1)?);
                }
            }
            _ => return bad(SHAPE),
        }
    }
    let (Some(family), Some(set), Some(command)) = (family, set, command) else {
        return bad(SHAPE);
    };
    let mut request = CommandRequest::new(set, command);
    request.arguments = arguments;
    request.target = target;
    request.link = link;
    Ok((family, request))
}

/// An argument's value (`spec/api.md` §2.4): a scalar, a list of scalars,
/// or for a list of lists (IR 2.5) a list of such lists, which stop at
/// `MAX_NESTING` as a catalog's list arguments do.
fn argument(value: &Value, name: &str, lists: usize) -> Read<ArgumentValue> {
    match value {
        Value::Integer(n) => match (u64::try_from(*n), i64::try_from(*n)) {
            (Ok(n), _) => Ok(ArgumentValue::Uint(n)),
            (_, Ok(n)) => Ok(ArgumentValue::Int(n)),
            _ => bad(format!(
                "argument {name}: an integer argument is from -2^63 to 2^64 - 1"
            )),
        },
        Value::Float(x) => Ok(ArgumentValue::Float(*x)),
        Value::Bool(b) => Ok(ArgumentValue::Bool(*b)),
        Value::Text(text) => Ok(ArgumentValue::Text(text.clone())),
        Value::Bytes(bytes) => Ok(ArgumentValue::Bytes(bytes.clone())),
        Value::Instant(at) => Ok(ArgumentValue::Time(*at)),
        Value::List(_) if lists >= MAX_NESTING => bad(format!(
            "argument {name}: lists nest at most {MAX_NESTING} levels, as a catalog's list \
             arguments do"
        )),
        Value::List(items) => items
            .iter()
            .map(|item| argument(item, name, lists + 1))
            .collect::<Read<Vec<ArgumentValue>>>()
            .map(ArgumentValue::List),
        Value::Absent | Value::Object(_) => bad(format!(
            "argument {name}: a value is an integer, a float, a boolean, text, bytes, an \
             instant or a list of them"
        )),
    }
}

/// An encode_telemetry request: `family`, `set` and `packet` (text) and
/// `native_id` (an integer or text) and, optionally, `params` (an object
/// of a value, or a list of values, by param name), `raw` (an object of
/// raw values by entry name), and `at` and `booted` (instants, or absent).
pub fn encode_telemetry(request: &Value) -> Read<(&str, TelemetryRequest)> {
    const SHAPE: &str = "an encode_telemetry request is an object of family, set and packet \
                         (text) and native_id (an integer or text) and, optionally, params (an \
                         object of param names to a value or a list of values), raw (an object \
                         of entry names to raw values), and at and booted (instants)";
    let mut family = None;
    let mut set = None;
    let mut packet = None;
    let mut sender = None;
    let mut params = Vec::new();
    let mut raw = Vec::new();
    let mut at = None;
    let mut booted = None;
    for (key, value) in object(request, SHAPE)? {
        match key.as_str() {
            "family" => family = Some(text(value, "an encode_telemetry request's family")?),
            "set" => set = Some(text(value, "an encode_telemetry request's set")?),
            "packet" => packet = Some(text(value, "an encode_telemetry request's packet")?),
            "native_id" => sender = Some(native_id(value)?),
            "params" => params = param_values(value)?,
            "raw" => {
                const SHAPE: &str = "an encode_telemetry request's raw is an object of entry \
                                     names to raw values";
                for (name, value) in object(value, SHAPE)? {
                    raw.push((name.clone(), raw_value(value, name, 1)?));
                }
            }
            "at" => at = optional_instant(value, "an encode_telemetry request's at")?,
            "booted" => booted = optional_instant(value, "an encode_telemetry request's booted")?,
            _ => return bad(SHAPE),
        }
    }
    let (Some(family), Some(set), Some(packet), Some(sender)) = (family, set, packet, sender)
    else {
        return bad(SHAPE);
    };
    let mut request = TelemetryRequest::new(set, packet, sender);
    request.params = params;
    request.raw = raw;
    request.at = at;
    request.booted = booted;
    Ok((family, request))
}

/// Params' values by name: a value for a param the packet holds once, or
/// a list of them, in record order, for one it holds several times. No
/// value is a list, so a list is always the values.
fn param_values(value: &Value) -> Read<Vec<(String, Vec<SampleValue>)>> {
    const SHAPE: &str = "an encode_telemetry request's params is an object of param names to a \
                         value, or a list of values for a param the packet holds several times";
    let mut params = Vec::new();
    for (name, value) in object(value, SHAPE)? {
        let values = match value {
            Value::List(items) => items
                .iter()
                .map(|item| match item {
                    Value::List(_) => bad(format!(
                        "param {name}: a param's values are values, not lists"
                    )),
                    item => sample(item, name),
                })
                .collect::<Read<Vec<SampleValue>>>()?,
            value => vec![sample(value, name)?],
        };
        params.push((name.clone(), values));
    }
    Ok(params)
}

/// A param's value, in its unit (`spec/api.md` §3.1's sample forms): an
/// integer, a float, a boolean, text or a state's name, bytes, an
/// instant, or a vector or quaternion (an object of `frame` and its
/// components).
fn sample(value: &Value, name: &str) -> Read<SampleValue> {
    match value {
        Value::Integer(n) => match (u64::try_from(*n), i64::try_from(*n)) {
            (Ok(n), _) => Ok(SampleValue::U64(n)),
            (_, Ok(n)) => Ok(SampleValue::I64(n)),
            _ => bad(format!(
                "param {name}: an integer value is from -2^63 to 2^64 - 1"
            )),
        },
        Value::Float(x) => Ok(SampleValue::F64(*x)),
        Value::Bool(b) => Ok(SampleValue::Bool(*b)),
        Value::Text(text) => Ok(SampleValue::Str(text.clone())),
        Value::Bytes(bytes) => Ok(SampleValue::Bytes(bytes.clone())),
        Value::Instant(at) => Ok(SampleValue::Time(*at)),
        Value::Object(entries) => vector(entries, name),
        Value::Absent | Value::List(_) => bad(format!(
            "param {name}: a value is an integer, a float, a boolean, text, bytes, an instant, \
             or a vector's or quaternion's object"
        )),
    }
}

/// A composite's value: an object of `frame` (a frame's name, as results
/// give it) and floats `x`, `y` and `z`, and `w` for a quaternion.
fn vector(entries: &[(String, Value)], name: &str) -> Read<SampleValue> {
    let refuse = || {
        Invalid(format!(
            "param {name}: an object value is a vector (frame, x, y, z) or a quaternion (frame, \
             w, x, y, z), its frame a frame's name as results give it and its components floats"
        ))
    };
    let (mut frame, mut w) = (None, None);
    let mut xyz = [None; 3];
    for (key, value) in entries {
        let slot = match (key.as_str(), value) {
            ("frame", Value::Text(text)) => {
                frame = Some(frame_named(text).ok_or_else(refuse)?);
                continue;
            }
            ("w", Value::Float(x)) => (&mut w, *x),
            ("x", Value::Float(x)) => (&mut xyz[0], *x),
            ("y", Value::Float(x)) => (&mut xyz[1], *x),
            ("z", Value::Float(x)) => (&mut xyz[2], *x),
            _ => return Err(refuse()),
        };
        *slot.0 = Some(slot.1);
    }
    match (frame, w, xyz) {
        (Some(frame), None, [Some(x), Some(y), Some(z)]) => {
            Ok(SampleValue::Vec3 { frame, x, y, z })
        }
        (Some(frame), Some(w), [Some(x), Some(y), Some(z)]) => {
            Ok(SampleValue::Quat { frame, w, x, y, z })
        }
        _ => Err(refuse()),
    }
}

/// The frame of a name, as results give it (`Frame::as_str`).
fn frame_named(name: &str) -> Option<Frame> {
    [
        Frame::Ecef,
        Frame::EciJ2000,
        Frame::Body,
        Frame::Ned,
        Frame::Enu,
        Frame::Geodetic,
    ]
    .into_iter()
    .find(|frame| frame.as_str() == name)
}

/// An entry's raw value, as decoding's record holds it (`spec/api.md`
/// §3.1): an integer, a float, a boolean, text, bytes, an array's list of
/// them (absent for a JSON array's element with no reading), or a
/// struct's or record's object of them by entry name. `depth` counts its
/// nesting, which stops at `DEEPEST`.
fn raw_value(value: &Value, name: &str, depth: usize) -> Read<RawValue> {
    if depth > DEEPEST {
        return bad(format!(
            "raw value {name}: nested deeper than {DEEPEST} levels, as no packet's entries are"
        ));
    }
    match value {
        Value::Integer(n) => Ok(RawValue::Integer(*n)),
        Value::Float(x) => Ok(RawValue::Float(*x)),
        Value::Bool(b) => Ok(RawValue::Bool(*b)),
        Value::Text(text) => Ok(RawValue::Text(text.clone())),
        Value::Bytes(bytes) => Ok(RawValue::Bytes(bytes.clone())),
        Value::Absent => Ok(RawValue::Null),
        Value::List(items) => items
            .iter()
            .map(|item| raw_value(item, name, depth + 1))
            .collect::<Read<Vec<RawValue>>>()
            .map(RawValue::List),
        Value::Object(entries) => entries
            .iter()
            .map(|(entry, value)| Ok((entry.clone(), raw_value(value, name, depth + 1)?)))
            .collect::<Read<Vec<(String, RawValue)>>>()
            .map(RawValue::Record),
        Value::Instant(_) => bad(format!(
            "raw value {name}: a raw value is an integer, a float, a boolean, text, bytes, \
             absent, a list or an object; an instant is a param's value"
        )),
    }
}

/// A binding request: `family` (text), `native_id` (an integer or text)
/// and `at` (an instant).
pub fn binding(request: &Value) -> Read<(&str, NativeId, Timestamp)> {
    const SHAPE: &str = "a binding request is an object of family (text), native_id (an \
                         integer or text) and at (an instant)";
    let (mut family, mut id, mut at) = (None, None, None);
    for (key, value) in object(request, SHAPE)? {
        match key.as_str() {
            "family" => family = Some(text(value, "a binding request's family")?),
            "native_id" => id = Some(native_id(value)?),
            "at" => at = Some(instant(value, "a binding request's at")?),
            _ => return bad(SHAPE),
        }
    }
    match (family, id, at) {
        (Some(family), Some(id), Some(at)) => Ok((family, id, at)),
        _ => bad(SHAPE),
    }
}

/// An asset request: `family` and `asset` (text) and `at` (an instant).
pub fn asset(request: &Value) -> Read<(&str, &str, Timestamp)> {
    const SHAPE: &str =
        "an asset request is an object of family and asset (text) and at (an instant)";
    let (mut family, mut asset, mut at) = (None, None, None);
    for (key, value) in object(request, SHAPE)? {
        match key.as_str() {
            "family" => family = Some(text(value, "an asset request's family")?),
            "asset" => asset = Some(text(value, "an asset request's asset")?),
            "at" => at = Some(instant(value, "an asset request's at")?),
            _ => return bad(SHAPE),
        }
    }
    match (family, asset, at) {
        (Some(family), Some(asset), Some(at)) => Ok((family, asset, at)),
        _ => bad(SHAPE),
    }
}

/// An instant request: `event_time`, as a decoded message holds it, and,
/// optionally, `booted` (an instant, or absent).
pub fn instant_of(request: &Value) -> Read<(EventTime, Option<Timestamp>)> {
    const SHAPE: &str = "an instant request is an object of event_time (as a decoded message \
                         holds it) and, optionally, booted (an instant)";
    let (mut time, mut booted) = (None, None);
    for (key, value) in object(request, SHAPE)? {
        match key.as_str() {
            "event_time" => time = Some(event_time(value)?),
            "booted" => booted = optional_instant(value, "a boot instant")?,
            _ => return bad(SHAPE),
        }
    }
    match time {
        Some(time) => Ok((time, booted)),
        None => bad(SHAPE),
    }
}

/// An event time as a decoded message holds it (`spec/api.md` §3.1): an
/// object of `kind` and, for `ground` and `at`, `time` (an instant; an
/// encoded packet's ground event time has none yet, so absent there), or
/// for `since_boot`, `value` (from 0 to 2^64 - 1) and `unit`.
fn event_time(value: &Value) -> Read<EventTime> {
    const SHAPE: &str = "an event time is an object of kind (\"ground\", \"at\" or \
                         \"since_boot\") and time (an instant), or for since_boot, value (an \
                         integer from 0 to 2^64 - 1) and unit (\"s\", \"ms\", \"us\" or \"ns\")";
    let (mut kind, mut time, mut count, mut unit) = (None, None, None, None);
    for (key, value) in object(value, SHAPE)? {
        match (key.as_str(), value) {
            ("kind", Value::Text(text)) => kind = Some(text.as_str()),
            ("time", Value::Absent) => {}
            ("time", Value::Instant(at)) => time = Some(*at),
            ("value", Value::Integer(n)) => {
                count = Some(u64::try_from(*n).map_err(|_| Invalid(SHAPE.to_string()))?);
            }
            ("unit", Value::Text(text)) => {
                let named = [TimeUnit::S, TimeUnit::Ms, TimeUnit::Us, TimeUnit::Ns]
                    .into_iter()
                    .find(|unit| unit.as_str() == text);
                unit = Some(named.ok_or(Invalid(SHAPE.to_string()))?);
            }
            _ => return bad(SHAPE),
        }
    }
    match (kind, time, count, unit) {
        (Some("ground"), _, None, None) => Ok(EventTime::Ground),
        (Some("at"), Some(at), None, None) => Ok(EventTime::At(at)),
        (Some("since_boot"), None, Some(value), Some(unit)) => {
            Ok(EventTime::SinceBoot { value, unit })
        }
        _ => bad(SHAPE),
    }
}

/// A native id: an integer from -2^63 to 2^64 - 1, or text.
fn native_id(value: &Value) -> Read<NativeId> {
    const SHAPE: &str = "a native id is an integer from -2^63 to 2^64 - 1, or text";
    match value {
        Value::Integer(n) => match (u64::try_from(*n), i64::try_from(*n)) {
            (Ok(n), _) => Ok(NativeId::from(n)),
            (_, Ok(n)) => Ok(NativeId::from(n)),
            _ => bad(SHAPE),
        },
        Value::Text(text) => Ok(NativeId::from_text(text.clone())),
        _ => bad(SHAPE),
    }
}

fn instant(value: &Value, what: &str) -> Read<Timestamp> {
    match value {
        Value::Instant(at) => Ok(*at),
        _ => bad(format!("{what} is an instant")),
    }
}

/// An instant, or absent for none.
fn optional_instant(value: &Value, what: &str) -> Read<Option<Timestamp>> {
    match value {
        Value::Absent => Ok(None),
        value => instant(value, what).map(Some),
    }
}

fn object<'v>(value: &'v Value, shape: &str) -> Read<&'v [(String, Value)]> {
    match value {
        Value::Object(entries) => Ok(entries),
        _ => bad(shape),
    }
}

fn text<'v>(value: &'v Value, what: &str) -> Read<&'v str> {
    match value {
        Value::Text(text) => Ok(text),
        _ => bad(format!("{what} is text")),
    }
}

#[cfg(test)]
mod tests;
