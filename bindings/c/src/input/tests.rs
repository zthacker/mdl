use mdl::bindings::NativeId;
use mdl::decode::{EventTime, SampleValue};
use mdl::encode::{ArgumentValue, RawValue};
use mdl::ir::{Frame, TimeUnit};
use mdl::runtime::Value;
use mdl::time::Timestamp;
use mdl::validate::MAX_NESTING;

use super::{
    DEEPEST, Invalid, asset, binding, decode, decode_command, decode_many, encode,
    encode_telemetry, instant_of,
};

fn object(entries: &[(&str, Value)]) -> Value {
    Value::Object(
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect(),
    )
}

fn text(value: &str) -> Value {
    Value::Text(value.to_string())
}

fn at(seconds: i64) -> Value {
    Value::Instant(Timestamp::new(seconds, 5).unwrap())
}

/// `value` with `key` set to `to`, or taken out for `None`.
fn with(value: &Value, key: &str, to: Option<Value>) -> Value {
    let Value::Object(entries) = value else {
        panic!("{value:?} isn't an object");
    };
    let mut entries: Vec<(String, Value)> = entries
        .iter()
        .filter(|(held, _)| held != key)
        .cloned()
        .collect();
    if let Some(to) = to {
        entries.push((key.to_string(), to));
    }
    Value::Object(entries)
}

/// What a refused request was told, which must start with `said`.
fn refused<T>(read: Result<T, Invalid>, said: &str) {
    match read {
        Ok(_) => panic!("read, though it should be refused: {said}"),
        Err(Invalid(why)) => assert!(why.starts_with(said), "{why:?} doesn't start {said:?}"),
    }
}

fn message() -> Value {
    object(&[
        ("family", text("lab")),
        ("payload", Value::Bytes(vec![1, 2])),
        ("ground_time", at(10)),
        (
            "metadata",
            object(&[
                ("apid", Value::Integer(100)),
                ("trim", Value::Integer(-3)),
                ("link", text("s-band")),
            ]),
        ),
    ])
}

/// A decode request is its family and a message; each part is its own
/// kind, the metadata is optional, and nothing else is taken.
#[test]
fn a_decode_request_is_a_family_and_a_message() {
    use mdl::message::{MetaValue, Payload};
    let request = message();
    let (family, input) = decode(&request).unwrap();
    assert_eq!((family, input.bytes()), ("lab", &[1u8, 2][..]));
    let read = input.message(Payload::Binary(input.bytes()));
    assert_eq!(read.ground_time, Timestamp::new(10, 5).unwrap());
    assert_eq!(
        read.metadata,
        [
            ("apid", MetaValue::Uint(100)),
            ("trim", MetaValue::Int(-3)),
            ("link", MetaValue::Text("s-band")),
        ]
    );
    let bare = with(&request, "metadata", None);
    assert!(
        decode(&bare)
            .unwrap()
            .1
            .message(Payload::Binary(&[]))
            .metadata
            .is_empty()
    );

    const SHAPE: &str = "a decode request is an object of family (text), payload (bytes)";
    refused(decode(&Value::List(Vec::new())), SHAPE);
    for key in ["family", "payload", "ground_time"] {
        refused(decode(&with(&request, key, None)), SHAPE);
    }
    refused(decode(&with(&request, "set", Some(text("lab_v1")))), SHAPE);
    refused(
        decode(&with(&request, "family", Some(Value::Integer(1)))),
        "a decode request's family is text",
    );
    refused(
        decode(&with(&request, "payload", Some(text("0102")))),
        "a message's payload is bytes",
    );
    refused(
        decode(&with(&request, "ground_time", Some(Value::Integer(10)))),
        "a message's ground_time is an instant",
    );
    for (metadata, said) in [
        (Value::List(Vec::new()), "a message's metadata is an object"),
        (
            object(&[("apid", Value::Float(1.0))]),
            "a message's metadata is an object",
        ),
        (
            object(&[("apid", Value::Integer(i128::from(i64::MIN) - 1))]),
            "metadata apid: an integer metadata value is from -2^63 to 2^64 - 1",
        ),
        (
            object(&[("apid", Value::Integer(i128::from(u64::MAX) + 1))]),
            "metadata apid: an integer metadata value is from -2^63 to 2^64 - 1",
        ),
    ] {
        refused(decode(&with(&request, "metadata", Some(metadata))), said);
    }
    for edge in [i128::from(i64::MIN), i128::from(u64::MAX)] {
        let metadata = object(&[("apid", Value::Integer(edge))]);
        assert!(decode(&with(&request, "metadata", Some(metadata))).is_ok());
    }
}

/// decode_many takes the family once and each message without one; a
/// command's message has a set and no ground time.
#[test]
fn messages_come_singly_in_lists_and_as_commands() {
    let one = with(&message(), "family", None);
    let many = object(&[
        ("family", text("lab")),
        ("messages", Value::List(vec![one.clone(), one.clone()])),
    ]);
    let (family, messages) = decode_many(&many).unwrap();
    assert_eq!((family, messages.len()), ("lab", 2));
    assert_eq!(messages[1].bytes(), [1, 2]);
    let none = with(&many, "messages", Some(Value::List(Vec::new())));
    assert!(decode_many(&none).unwrap().1.is_empty());
    const SHAPE: &str = "a decode_many request is an object of family (text) and messages";
    refused(decode_many(&with(&many, "messages", None)), SHAPE);
    refused(
        decode_many(&with(&many, "messages", Some(one.clone()))),
        SHAPE,
    );
    for wrong in [
        message(),
        with(&one, "payload", None),
        with(&one, "ground_time", None),
        Value::Integer(1),
    ] {
        let listed = with(
            &many,
            "messages",
            Some(Value::List(vec![one.clone(), wrong])),
        );
        refused(decode_many(&listed), SHAPE);
    }

    let command = with(
        &with(&message(), "ground_time", None),
        "set",
        Some(text("lab_v1")),
    );
    let (family, set, input) = decode_command(&command).unwrap();
    assert_eq!(
        (family, set, input.bytes()),
        ("lab", "lab_v1", &[1u8, 2][..])
    );
    const COMMAND: &str = "a decode_command request is an object of family and set (text)";
    refused(decode_command(&with(&command, "set", None)), COMMAND);
    refused(decode_command(&with(&command, "payload", None)), COMMAND);
    // A command's decoding reads no ground time, so it isn't a key.
    refused(
        decode_command(&with(&command, "ground_time", Some(at(1)))),
        COMMAND,
    );
}

/// An encode request's arguments are scalars and lists of them, as deep
/// as a catalog's lists go; its target may be absent; its link values
/// are raw values.
#[test]
fn an_encode_request_gives_arguments_a_target_and_link_values() {
    let request = object(&[
        ("family", text("lab")),
        ("set", text("lab_v1")),
        ("command", text("lab.go")),
        (
            "arguments",
            object(&[
                ("u", Value::Integer(i128::from(u64::MAX))),
                ("i", Value::Integer(i128::from(i64::MIN))),
                ("f", Value::Float(1.5)),
                ("b", Value::Bool(true)),
                ("t", text("SAFE")),
                ("x", Value::Bytes(vec![0xc0])),
                ("when", at(7)),
                (
                    "rows",
                    Value::List(vec![
                        Value::List(vec![Value::Integer(1)]),
                        Value::List(Vec::new()),
                    ]),
                ),
            ]),
        ),
        ("native_id", Value::Integer(42)),
        ("link", object(&[("seq", Value::Integer(9))])),
    ]);
    let (family, read) = encode(&request).unwrap();
    assert_eq!(
        (family, read.set.as_str(), read.command.as_str()),
        ("lab", "lab_v1", "lab.go")
    );
    assert_eq!(
        read.arguments,
        [
            ("u".to_string(), ArgumentValue::Uint(u64::MAX)),
            ("i".to_string(), ArgumentValue::Int(i64::MIN)),
            ("f".to_string(), ArgumentValue::Float(1.5)),
            ("b".to_string(), ArgumentValue::Bool(true)),
            ("t".to_string(), ArgumentValue::Text("SAFE".to_string())),
            ("x".to_string(), ArgumentValue::Bytes(vec![0xc0])),
            (
                "when".to_string(),
                ArgumentValue::Time(Timestamp::new(7, 5).unwrap())
            ),
            (
                "rows".to_string(),
                ArgumentValue::List(vec![
                    ArgumentValue::List(vec![ArgumentValue::Uint(1)]),
                    ArgumentValue::List(Vec::new()),
                ])
            ),
        ]
    );
    assert_eq!(read.target, Some(NativeId::from(42u64)));
    assert_eq!(read.link.get("seq"), Some(&RawValue::Integer(9)));

    // Only the three names are needed, and an absent target is none.
    let mut bare = request.clone();
    for key in ["arguments", "native_id", "link"] {
        bare = with(&bare, key, None);
    }
    let (_, read) = encode(&bare).unwrap();
    assert!(read.arguments.is_empty() && read.target.is_none() && read.link.is_empty());
    let (_, read) = encode(&with(&request, "native_id", Some(Value::Absent))).unwrap();
    assert_eq!(read.target, None);
    let (_, read) = encode(&with(&request, "native_id", Some(text("L1")))).unwrap();
    assert_eq!(read.target, Some(NativeId::from_text("L1")));

    const SHAPE: &str = "an encode request is an object of family, set and command (text)";
    for key in ["family", "set", "command"] {
        refused(encode(&with(&request, key, None)), SHAPE);
    }
    refused(encode(&with(&request, "packet", Some(text("HK")))), SHAPE);
    refused(
        encode(&with(&request, "arguments", Some(Value::List(Vec::new())))),
        "an encode request's arguments is an object",
    );
    refused(
        encode(&with(&request, "link", Some(Value::Integer(1)))),
        "an encode request's link is an object",
    );
    let argument = |value: Value| with(&request, "arguments", Some(object(&[("a", value)])));
    for (value, said) in [
        (Value::Absent, "argument a: a value is an integer, a float"),
        (object(&[]), "argument a: a value is an integer, a float"),
        (
            Value::Integer(i128::from(i64::MIN) - 1),
            "argument a: an integer argument is from -2^63 to 2^64 - 1",
        ),
        (
            Value::Integer(i128::from(u64::MAX) + 1),
            "argument a: an integer argument is from -2^63 to 2^64 - 1",
        ),
        (
            Value::List(vec![Value::Absent]),
            "argument a: a value is an integer, a float",
        ),
    ] {
        refused(encode(&argument(value)), said);
    }
    // Lists nest as deep as a catalog's, and no deeper.
    let nested =
        |depth: usize| (0..depth).fold(Value::Integer(1), |inner, _| Value::List(vec![inner]));
    assert!(encode(&argument(nested(MAX_NESTING))).is_ok());
    refused(
        encode(&argument(nested(MAX_NESTING + 1))),
        &format!("argument a: lists nest at most {MAX_NESTING} levels"),
    );
    for (id, said) in [
        (Value::Bool(true), "a native id is an integer"),
        (at(1), "a native id is an integer"),
        (
            Value::Integer(i128::from(u64::MAX) + 1),
            "a native id is an integer",
        ),
    ] {
        refused(encode(&with(&request, "native_id", Some(id))), said);
    }
    let link = |value: Value| with(&request, "link", Some(object(&[("seq", value)])));
    refused(
        encode(&link(at(1))),
        "raw value seq: a raw value is an integer",
    );
}

/// A telemetry request's params take a value or a list of values, a
/// vector as an object of its frame and float components; its raw values
/// nest as a packet's entries can.
#[test]
fn a_telemetry_request_gives_params_and_raw_values() {
    let vec3 = object(&[
        ("frame", text(Frame::Body.as_str())),
        ("x", Value::Float(1.0)),
        ("y", Value::Float(2.0)),
        ("z", Value::Float(3.0)),
    ]);
    let quat = with(&vec3, "w", Some(Value::Float(0.5)));
    let request = object(&[
        ("family", text("lab")),
        ("set", text("lab_v1")),
        ("packet", text("HK")),
        ("native_id", text("L1")),
        (
            "params",
            object(&[
                ("one", Value::Integer(7)),
                (
                    "several",
                    Value::List(vec![Value::Integer(-1), Value::Float(2.5), text("ON")]),
                ),
                ("none", Value::List(Vec::new())),
                ("rate", vec3.clone()),
                ("pose", Value::List(vec![quat.clone()])),
                ("blob", Value::Bytes(vec![1])),
                ("flag", Value::Bool(false)),
                ("when", at(3)),
            ]),
        ),
        (
            "raw",
            object(&[
                ("count", Value::Integer(-(1 << 64))),
                (
                    "rows",
                    Value::List(vec![
                        Value::Absent,
                        object(&[("a", Value::Float(0.5)), ("b", Value::Bytes(vec![2]))]),
                        Value::Bool(true),
                        text("x"),
                    ]),
                ),
            ]),
        ),
        ("at", at(100)),
        ("booted", at(50)),
    ]);
    let (family, read) = encode_telemetry(&request).unwrap();
    assert_eq!(
        (family, read.set.as_str(), read.packet.as_str()),
        ("lab", "lab_v1", "HK")
    );
    assert_eq!(read.native_id, NativeId::from_text("L1"));
    let body = Frame::Body;
    assert_eq!(
        read.params,
        [
            ("one".to_string(), vec![SampleValue::U64(7)]),
            (
                "several".to_string(),
                vec![
                    SampleValue::I64(-1),
                    SampleValue::F64(2.5),
                    SampleValue::Str("ON".to_string())
                ]
            ),
            ("none".to_string(), Vec::new()),
            (
                "rate".to_string(),
                vec![SampleValue::Vec3 {
                    frame: body,
                    x: 1.0,
                    y: 2.0,
                    z: 3.0
                }]
            ),
            (
                "pose".to_string(),
                vec![SampleValue::Quat {
                    frame: body,
                    w: 0.5,
                    x: 1.0,
                    y: 2.0,
                    z: 3.0
                }]
            ),
            ("blob".to_string(), vec![SampleValue::Bytes(vec![1])]),
            ("flag".to_string(), vec![SampleValue::Bool(false)]),
            (
                "when".to_string(),
                vec![SampleValue::Time(Timestamp::new(3, 5).unwrap())]
            ),
        ]
    );
    assert_eq!(
        read.raw,
        [
            ("count".to_string(), RawValue::Integer(-(1 << 64))),
            (
                "rows".to_string(),
                RawValue::List(vec![
                    RawValue::Null,
                    RawValue::Record(vec![
                        ("a".to_string(), RawValue::Float(0.5)),
                        ("b".to_string(), RawValue::Bytes(vec![2])),
                    ]),
                    RawValue::Bool(true),
                    RawValue::Text("x".to_string()),
                ])
            ),
        ]
    );
    assert_eq!(read.at, Some(Timestamp::new(100, 5).unwrap()));
    assert_eq!(read.booted, Some(Timestamp::new(50, 5).unwrap()));
    // Every frame results name is read back.
    for frame in [
        Frame::Ecef,
        Frame::EciJ2000,
        Frame::Body,
        Frame::Ned,
        Frame::Enu,
        Frame::Geodetic,
    ] {
        let named = with(&vec3, "frame", Some(text(frame.as_str())));
        let request = with(&request, "params", Some(object(&[("rate", named)])));
        let (_, read) = encode_telemetry(&request).unwrap();
        assert!(
            matches!(read.params[0].1[0], SampleValue::Vec3 { frame: read, .. } if read == frame)
        );
    }

    let mut bare = request.clone();
    for key in ["params", "raw", "at", "booted"] {
        bare = with(&bare, key, None);
    }
    let (_, read) = encode_telemetry(&bare).unwrap();
    assert!(read.params.is_empty() && read.raw.is_empty());
    assert_eq!((read.at, read.booted), (None, None));
    let absent = with(
        &with(&request, "at", Some(Value::Absent)),
        "booted",
        Some(Value::Absent),
    );
    let (_, read) = encode_telemetry(&absent).unwrap();
    assert_eq!((read.at, read.booted), (None, None));

    const SHAPE: &str = "an encode_telemetry request is an object of family, set and packet";
    for key in ["family", "set", "packet", "native_id"] {
        refused(encode_telemetry(&with(&request, key, None)), SHAPE);
    }
    refused(
        encode_telemetry(&with(&request, "command", Some(text("lab.go")))),
        SHAPE,
    );
    refused(
        encode_telemetry(&with(&request, "at", Some(Value::Integer(1)))),
        "an encode_telemetry request's at is an instant",
    );
    refused(
        encode_telemetry(&with(&request, "native_id", Some(Value::Absent))),
        "a native id is an integer",
    );
    let param = |value: Value| with(&request, "params", Some(object(&[("p", value)])));
    let vector = "param p: an object value is a vector (frame, x, y, z) or a quaternion";
    for (value, said) in [
        (Value::Absent, "param p: a value is an integer, a float"),
        (
            Value::List(vec![Value::List(Vec::new())]),
            "param p: a param's values are values, not lists",
        ),
        (
            Value::Integer(i128::from(u64::MAX) + 1),
            "param p: an integer value is from -2^63 to 2^64 - 1",
        ),
        (with(&vec3, "frame", Some(text("SIDEWAYS"))), vector),
        (with(&vec3, "frame", None), vector),
        (with(&vec3, "z", None), vector),
        (with(&vec3, "x", Some(Value::Integer(1))), vector),
        (with(&quat, "x", None), vector),
        (with(&vec3, "v", Some(Value::Float(0.0))), vector),
        (with(&vec3, "frame", Some(Value::Integer(0))), vector),
    ] {
        refused(encode_telemetry(&param(value)), said);
    }
    let raw = |value: Value| with(&request, "raw", Some(object(&[("r", value)])));
    refused(
        encode_telemetry(&raw(at(1))),
        "raw value r: a raw value is an integer",
    );
    refused(
        encode_telemetry(&with(&request, "raw", Some(Value::List(Vec::new())))),
        "an encode_telemetry request's raw is an object",
    );
    let nested =
        |depth: usize| (1..depth).fold(Value::Integer(1), |inner, _| Value::List(vec![inner]));
    assert!(encode_telemetry(&raw(nested(DEEPEST))).is_ok());
    refused(
        encode_telemetry(&raw(nested(DEEPEST + 1))),
        &format!("raw value r: nested deeper than {DEEPEST} levels"),
    );
}

/// A binding is asked of a native id and an asset by its name, each at
/// an instant.
#[test]
fn a_lookup_names_a_family_and_an_instant() {
    let request = object(&[
        ("family", text("lab")),
        ("native_id", Value::Integer(-7)),
        ("at", at(1)),
    ]);
    assert_eq!(
        binding(&request).unwrap(),
        ("lab", NativeId::from(-7i64), Timestamp::new(1, 5).unwrap())
    );
    const BINDING: &str = "a binding request is an object of family (text), native_id";
    for key in ["family", "native_id", "at"] {
        refused(binding(&with(&request, key, None)), BINDING);
    }
    refused(binding(&with(&request, "asset", Some(text("a")))), BINDING);
    refused(
        binding(&with(&request, "at", Some(Value::Absent))),
        "a binding request's at is an instant",
    );

    let named = with(
        &with(&request, "native_id", None),
        "asset",
        Some(text("bench")),
    );
    assert_eq!(
        asset(&named).unwrap(),
        ("lab", "bench", Timestamp::new(1, 5).unwrap())
    );
    const ASSET: &str = "an asset request is an object of family and asset (text)";
    for key in ["family", "asset", "at"] {
        refused(asset(&with(&named, key, None)), ASSET);
    }
    refused(asset(&request), ASSET);
    refused(
        asset(&with(&named, "asset", Some(Value::Integer(1)))),
        "an asset request's asset is text",
    );
}

/// An event time is read as a decoded message holds it, in each of its
/// three kinds and no mixture of them.
#[test]
fn an_event_time_is_one_of_three_kinds() {
    let asked = |event_time: Value, booted: Option<Value>| {
        let mut entries = vec![("event_time", event_time)];
        if let Some(booted) = booted {
            entries.push(("booted", booted));
        }
        instant_of(&object(&entries))
    };
    let kind = |kind: &str, more: &[(&str, Value)]| {
        let mut entries = vec![("kind", text(kind))];
        entries.extend(more.iter().cloned());
        object(&entries)
    };
    let instant = Timestamp::new(9, 5).unwrap();
    assert_eq!(
        asked(kind("at", &[("time", at(9))]), None).unwrap(),
        (EventTime::At(instant), None)
    );
    // A ground time's instant isn't read, and an encoded packet's is absent.
    for time in [Some(at(9)), Some(Value::Absent), None] {
        let more: Vec<(&str, Value)> = time.into_iter().map(|time| ("time", time)).collect();
        assert_eq!(
            asked(kind("ground", &more), Some(Value::Absent)).unwrap(),
            (EventTime::Ground, None)
        );
    }
    for (name, unit) in [
        ("s", TimeUnit::S),
        ("ms", TimeUnit::Ms),
        ("us", TimeUnit::Us),
        ("ns", TimeUnit::Ns),
    ] {
        let since = kind(
            "since_boot",
            &[
                ("value", Value::Integer(i128::from(u64::MAX))),
                ("unit", text(name)),
            ],
        );
        assert_eq!(
            asked(since, Some(at(9))).unwrap(),
            (
                EventTime::SinceBoot {
                    value: u64::MAX,
                    unit
                },
                Some(instant)
            )
        );
    }
    const SHAPE: &str = "an event time is an object of kind";
    let since = |value: Value, unit: Value| kind("since_boot", &[("value", value), ("unit", unit)]);
    for wrong in [
        kind("at", &[]),
        kind("at", &[("time", Value::Absent)]),
        kind("at", &[("time", Value::Integer(9))]),
        kind("at", &[("time", at(9)), ("unit", text("s"))]),
        kind("ground", &[("value", Value::Integer(1))]),
        kind("sometime", &[("time", at(9))]),
        object(&[("time", at(9))]),
        since(Value::Integer(-1), text("s")),
        since(Value::Integer(i128::from(u64::MAX) + 1), text("s")),
        since(Value::Float(1.0), text("s")),
        since(Value::Integer(1), text("min")),
        kind("since_boot", &[("value", Value::Integer(1))]),
        kind("since_boot", &[("unit", text("s"))]),
        kind(
            "since_boot",
            &[
                ("value", Value::Integer(1)),
                ("unit", text("s")),
                ("time", at(9)),
            ],
        ),
        kind("at", &[("time", at(9)), ("when", at(9))]),
        Value::List(Vec::new()),
    ] {
        refused(asked(wrong, None), SHAPE);
    }
    const REQUEST: &str = "an instant request is an object of event_time";
    refused(instant_of(&object(&[("booted", at(9))])), REQUEST);
    refused(
        instant_of(&object(&[
            ("event_time", kind("ground", &[])),
            ("at", at(9)),
        ])),
        REQUEST,
    );
    refused(
        asked(kind("ground", &[]), Some(Value::Integer(1))),
        "a boot instant is an instant",
    );
}
