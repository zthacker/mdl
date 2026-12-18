//! A conformance case's JSON forms (`spec/conformance.md` §2) as the values
//! a request takes, shared by the test that runs the suites through the
//! ABI (`tests/conformance.rs`) and the tool that writes them out for the
//! C++ binding (`examples/cases.rs`), so both read a case the same way.

use mdl::runtime::Value;
use mdl::time::Timestamp;
use serde_json::{Map, Value as Json};

pub fn object(entries: Vec<(&str, Value)>) -> Value {
    Value::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

pub fn text_of(value: &Json, what: &str) -> Result<String, String> {
    value
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| format!("{what} isn't text: {value}"))
}

pub fn text_value(value: &Json, what: &str) -> Result<Value, String> {
    text_of(value, what).map(Value::Text)
}

pub fn map<'a>(value: &'a Json, what: &str) -> Result<&'a Map<String, Json>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{what} isn't an object: {value}"))
}

/// An object with these keys, the optional ones or not, and no others.
pub fn keys(
    map: &Map<String, Json>,
    what: &str,
    required: &[&str],
    optional: &[&str],
) -> Result<(), String> {
    for key in required {
        if !map.contains_key(*key) {
            return Err(format!("{what} has no {key}"));
        }
    }
    match map
        .keys()
        .find(|key| !required.contains(&key.as_str()) && !optional.contains(&key.as_str()))
    {
        Some(key) => Err(format!("{what} has a key this suite doesn't have: {key}")),
        None => Ok(()),
    }
}

pub fn from_hex(hex: &str) -> Result<Vec<u8>, String> {
    let digits: Vec<u8> = hex.bytes().filter(|byte| *byte != b' ').collect();
    if !digits.len().is_multiple_of(2) {
        return Err(format!("hex {hex:?} has an odd number of digits"));
    }
    digits
        .chunks(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or_else(|| format!("hex {hex:?} isn't hex"))
        })
        .collect()
}

/// The largest integer JSON writes as a number (`spec/api.md` §1).
pub const MAX_SAFE_INTEGER: u128 = (1 << 53) - 1;

/// A string in an integer's one decimal spelling (`spec/api.md` §1).
pub fn integer_spelled(text: &str) -> Option<i128> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let one_spelling = !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && text != "-0";
    one_spelling.then(|| text.parse().ok()).flatten()
}

/// An integer within −2^63 to 2^64 − 1, as a number or past 2^53 − 1 a
/// string.
pub fn integer(value: &Json) -> Result<i128, String> {
    let n = match value {
        Json::Number(n) => match number(n) {
            Some(Number::Integer(n)) if n.unsigned_abs() <= MAX_SAFE_INTEGER => Some(n),
            _ => None,
        },
        Json::String(text) => integer_spelled(text).filter(|n| n.unsigned_abs() > MAX_SAFE_INTEGER),
        _ => None,
    };
    n.filter(|n| *n >= i128::from(i64::MIN) && *n <= i128::from(u64::MAX))
        .ok_or_else(|| format!("{value} isn't an integer as api.md §1 spells one"))
}

/// A float: a number with a fraction or an exponent, or a `non_finite`
/// object, whose NaN is the positive quiet one with no payload.
pub fn float(value: &Json) -> Result<f64, String> {
    match value {
        Json::Number(n) => match number(n) {
            Some(Number::Float(bits)) => Ok(f64::from_bits(bits)),
            _ => Err(format!(
                "{value} isn't a float: it has no fraction or exponent"
            )),
        },
        Json::Object(object) if object.len() == 1 => match object["non_finite"].as_str() {
            Some("NaN") => Ok(f64::from_bits(0x7ff8_0000_0000_0000)),
            Some("inf") => Ok(f64::INFINITY),
            Some("-inf") => Ok(f64::NEG_INFINITY),
            _ => Err(format!("{value} isn't a non_finite float")),
        },
        _ => Err(format!("{value} isn't a float")),
    }
}

pub fn instant(value: &Json, what: &str) -> Result<Value, String> {
    let text = text_of(value, what)?;
    Timestamp::from_rfc3339(&text)
        .map(Value::Instant)
        .map_err(|e| format!("{what} {text:?}: {e}"))
}

/// A native id as `spec/api.md` §1 reads one: an integer, or text, a
/// string in an integer's one spelling being that integer.
pub fn native_id(value: &Json) -> Result<Value, String> {
    match value {
        Json::String(text) => Ok(integer_spelled(text)
            .filter(|n| *n >= i128::from(i64::MIN) && *n <= i128::from(u64::MAX))
            .map_or_else(|| Value::Text(text.clone()), Value::Integer)),
        value => integer(value).map(Value::Integer),
    }
}

/// A message's payload and metadata (`spec/conformance.md` §2), as a
/// request's entries.
pub fn message(message: &Map<String, Json>) -> Result<Vec<(&'static str, Value)>, String> {
    let payload = match (message.get("hex"), message.get("json")) {
        (Some(hex), None) => from_hex(&text_of(hex, "hex")?)?,
        (None, Some(json)) => text_of(json, "json")?.into_bytes(),
        _ => return Err("a message has hex or json, and not both".to_string()),
    };
    let metadata = map(&message["metadata"], "metadata")?
        .iter()
        .map(|(name, value)| {
            let value = match value {
                Json::String(text) => integer_spelled(text)
                    .filter(|n| *n >= i128::from(i64::MIN) && *n <= i128::from(u64::MAX))
                    .map_or_else(|| Value::Text(text.clone()), Value::Integer),
                value => {
                    Value::Integer(integer(value).map_err(|e| format!("metadata {name}: {e}"))?)
                }
            };
            Ok((name.clone(), value))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(vec![
        ("payload", Value::Bytes(payload)),
        ("metadata", Value::Object(metadata)),
    ])
}

/// A tagged value (`spec/conformance.md` §3): an argument's.
pub fn tagged(value: &Json) -> Result<Value, String> {
    let (kind, held) = one_key(value)?;
    match kind {
        "integer" => integer(held).map(Value::Integer),
        "float" => float(held).map(Value::Float),
        "boolean" => held
            .as_bool()
            .map(Value::Bool)
            .ok_or(format!("{held} isn't a boolean")),
        "text" => text_value(held, "text"),
        "bytes" => {
            let hex = text_of(held, "bytes")?;
            if hex.contains(' ') {
                return Err(format!("bytes {hex:?} has spaces"));
            }
            from_hex(&hex).map(Value::Bytes)
        }
        "instant" => instant(held, "an instant"),
        "list" => held
            .as_array()
            .ok_or(format!("{held} isn't a list"))?
            .iter()
            .map(tagged)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::List),
        _ => Err(format!("{value} isn't a value this suite tags")),
    }
}

pub fn one_key(value: &Json) -> Result<(&str, &Json), String> {
    let only = value
        .as_object()
        .filter(|object| object.len() == 1)
        .and_then(|object| object.iter().next());
    match only {
        Some((key, held)) => Ok((key.as_str(), held)),
        None => Err(format!("{value} isn't an object with one key, its kind")),
    }
}

/// A param's value (`spec/conformance.md` §6): tagged, but a list, or a
/// vector or quaternion.
pub fn param_value(value: &Json) -> Result<Value, String> {
    let (kind, held) = one_key(value)?;
    let components: &[&str] = match kind {
        "vec3" => &["x", "y", "z"],
        "quat" => &["w", "x", "y", "z"],
        "list" => return Err(format!("{value}: a param's value isn't a list")),
        _ => return tagged(value),
    };
    let held = map(held, kind)?;
    let mut required = vec!["frame"];
    required.extend(components);
    keys(held, kind, &required, &[])?;
    let mut entries = vec![("frame", text_value(&held["frame"], "frame")?)];
    for component in components {
        entries.push((component, Value::Float(float(&held[*component])?)));
    }
    Ok(object(entries))
}

/// A raw value (`spec/conformance.md` §6).
pub fn raw_value(value: &Json) -> Result<Value, String> {
    if value.is_null() {
        return Ok(Value::Absent);
    }
    let (kind, held) = one_key(value)?;
    match kind {
        "list" => held
            .as_array()
            .ok_or(format!("{held} isn't a list"))?
            .iter()
            .map(raw_value)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::List),
        "record" => map(held, "record")?
            .iter()
            .map(|(name, value)| Ok((name.clone(), raw_value(value)?)))
            .collect::<Result<Vec<_>, String>>()
            .map(Value::Object),
        "integer" | "float" | "boolean" | "text" | "bytes" => tagged(value),
        _ => Err(format!("{value} isn't a raw value this suite tags")),
    }
}

/// An event time in `spec/api.md` §3.1's JSON form, as a request gives
/// one.
pub fn event_time(value: &Json) -> Result<Value, String> {
    let held = map(value, "event_time")?;
    let mut entries = Vec::new();
    for (key, value) in held {
        let read = match key.as_str() {
            "kind" | "unit" => text_value(value, key)?,
            "time" => instant(value, "an event time's time")?,
            "value" => Value::Integer(integer(value)?),
            _ => return Err(format!("event_time has a key it doesn't take: {key}")),
        };
        entries.push((key.clone(), read));
    }
    Ok(Value::Object(entries))
}

#[derive(Debug, PartialEq)]
pub enum Number {
    Integer(i128),
    /// A binary64's bits, so `-0.0` isn't `0.0`.
    Float(u64),
}

/// A number by its spelling: a fraction or an exponent makes it a float.
pub fn number(n: &serde_json::Number) -> Option<Number> {
    let text = n.to_string();
    if text.contains(['.', 'e', 'E']) {
        text.parse::<f64>().ok().map(|x| Number::Float(x.to_bits()))
    } else {
        text.parse::<i128>().ok().map(Number::Integer)
    }
}
