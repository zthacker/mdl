//! The conformance suites (`spec/conformance.md` §2 to §6), run through
//! the C ABI: each case's JSON forms become a request's values, the
//! request crosses as CBOR, and the result read back is compared with the
//! case's as §2.2 compares. No expected result is taken from MDL.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use mdl::artifact::build;
use mdl::read::read_bundle_value;
use mdl::runtime::Value;
use mdl::store;
use mdl::time::Timestamp;
use mdl::validate::validate;
use mdl_c::abi::{
    MDL_ERROR, MDL_OK, MdlRuntime, mdl_buffer_data, mdl_buffer_free, mdl_buffer_new, mdl_call,
    mdl_open, mdl_runtime_free,
};
use mdl_c::{cbor, ops};
use serde_json::{Map, Value as Json};

fn repository() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// An opened store, freed when dropped.
struct Opened(*mut MdlRuntime);

impl Drop for Opened {
    fn drop(&mut self) {
        // SAFETY: the runtime came from `mdl_open` and is freed once.
        unsafe { mdl_runtime_free(self.0) };
    }
}

/// One call through the ABI: its status and what its buffer then holds.
fn call(runtime: *const MdlRuntime, op: u32, request: Option<&Value>) -> (u32, Value) {
    let mut bytes = Vec::new();
    if let Some(request) = request {
        cbor::write(request, &mut bytes).expect("a request CBOR can hold");
    }
    let buffer = mdl_buffer_new();
    // SAFETY: the runtime is live or null, the request's bytes are a
    // vector's, and the buffer is this call's alone until it's freed.
    unsafe {
        let status = mdl_call(runtime, op, bytes.as_ptr(), bytes.len(), buffer);
        let mut len = 0;
        let data = mdl_buffer_data(buffer, &mut len);
        // Every call leaves a value, so there are bytes to read.
        assert!(
            !data.is_null() && len > 0,
            "status {status} with an empty buffer"
        );
        let held = std::slice::from_raw_parts(data, len);
        let value = cbor::read(held).unwrap_or_else(|e| panic!("the result isn't CBOR: {e}"));
        mdl_buffer_free(buffer);
        (status, value)
    }
}

/// The definitions built into a store of this file's, as morphc builds
/// one, and opened with its bindings through the ABI.
fn open(file: &Json, suite: &str, stem: &str) -> Result<Opened, String> {
    let bundle = read_bundle_value(&file["definitions"])
        .map_err(|e| format!("the definitions don't read: {e}"))?
        .value;
    let validated =
        validate(bundle).map_err(|d| format!("the definitions don't validate: {d:?}"))?;
    let artifacts = build(&validated).map_err(|e| format!("the definitions don't build: {e}"))?;
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("conformance")
        .join(suite)
        .join(stem);
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("{dir:?}: {e}"))?;
    }
    store::write(&dir, &artifacts, None).map_err(|e| format!("the store doesn't write: {e}"))?;
    let bindings = match file.get("bindings") {
        None => None,
        Some(lines) => Some(
            lines
                .as_array()
                .ok_or("bindings isn't a list of lines")?
                .iter()
                .map(|line| line.as_str().map(|line| format!("{line}\n")))
                .collect::<Option<String>>()
                .ok_or("a line of the bindings isn't text")?,
        ),
    };
    let dir = dir.to_str().ok_or("the store's path isn't UTF-8")?;
    let (bindings_at, bindings_len) = match &bindings {
        Some(text) => (text.as_ptr(), text.len()),
        None => (std::ptr::null(), 0),
    };
    let mut runtime = std::ptr::null_mut();
    let problem = mdl_buffer_new();
    // SAFETY: each pointer is given with its length, `runtime` is a place
    // for one pointer, and the buffer is this call's alone.
    let status = unsafe {
        mdl_open(
            dir.as_ptr(),
            dir.len(),
            bindings_at,
            bindings_len,
            &mut runtime,
            problem,
        )
    };
    // SAFETY: the buffer is live, and freed once.
    let said = unsafe {
        let mut len = 0;
        let data = mdl_buffer_data(problem, &mut len);
        // An open that worked leaves no bytes, and so no pointer to read.
        let said = (len > 0)
            .then(|| cbor::read(std::slice::from_raw_parts(data, len)).ok())
            .flatten();
        mdl_buffer_free(problem);
        said
    };
    if status != MDL_OK {
        return Err(format!("the store doesn't open: status {status}: {said:?}"));
    }
    Ok(Opened(runtime))
}

/// Each set's digest, as describe gives it.
fn def_versions(runtime: &Opened) -> Result<BTreeMap<String, String>, String> {
    let (status, description) = call(runtime.0, ops::DESCRIBE, None);
    if status != MDL_OK {
        return Err(format!("describe: status {status}: {description:?}"));
    }
    let description = json(&description);
    description["sets"]
        .as_array()
        .ok_or("describe gave no sets")?
        .iter()
        .map(
            |set| match (set["name"].as_str(), set["def_version"].as_str()) {
                (Some(name), Some(digest)) => Ok((name.to_string(), digest.to_string())),
                _ => Err(format!(
                    "describe gave a set without a name or digest: {set}"
                )),
            },
        )
        .collect()
}

/// A result as `spec/api.md` writes it in JSON.
fn json(value: &Value) -> Json {
    serde_json::to_value(value).expect("a result writes as JSON")
}

fn object(entries: Vec<(&str, Value)>) -> Value {
    Value::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn text_of(value: &Json, what: &str) -> Result<String, String> {
    value
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| format!("{what} isn't text: {value}"))
}

fn text_value(value: &Json, what: &str) -> Result<Value, String> {
    text_of(value, what).map(Value::Text)
}

fn map<'a>(value: &'a Json, what: &str) -> Result<&'a Map<String, Json>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{what} isn't an object: {value}"))
}

/// An object with these keys, the optional ones or not, and no others.
fn keys(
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

fn from_hex(hex: &str) -> Result<Vec<u8>, String> {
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
const MAX_SAFE_INTEGER: u128 = (1 << 53) - 1;

/// A string in an integer's one decimal spelling (`spec/api.md` §1).
fn integer_spelled(text: &str) -> Option<i128> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let one_spelling = !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && text != "-0";
    one_spelling.then(|| text.parse().ok()).flatten()
}

/// An integer within −2^63 to 2^64 − 1, as a number or past 2^53 − 1 a
/// string.
fn integer(value: &Json) -> Result<i128, String> {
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
fn float(value: &Json) -> Result<f64, String> {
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

fn instant(value: &Json, what: &str) -> Result<Value, String> {
    let text = text_of(value, what)?;
    Timestamp::from_rfc3339(&text)
        .map(Value::Instant)
        .map_err(|e| format!("{what} {text:?}: {e}"))
}

/// A native id as `spec/api.md` §1 reads one: an integer, or text, a
/// string in an integer's one spelling being that integer.
fn native_id(value: &Json) -> Result<Value, String> {
    match value {
        Json::String(text) => Ok(integer_spelled(text)
            .filter(|n| *n >= i128::from(i64::MIN) && *n <= i128::from(u64::MAX))
            .map_or_else(|| Value::Text(text.clone()), Value::Integer)),
        value => integer(value).map(Value::Integer),
    }
}

/// A message's payload and metadata (`spec/conformance.md` §2), as a
/// request's entries.
fn message(message: &Map<String, Json>) -> Result<Vec<(&'static str, Value)>, String> {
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
fn tagged(value: &Json) -> Result<Value, String> {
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

fn one_key(value: &Json) -> Result<(&str, &Json), String> {
    match value.as_object() {
        Some(object) if object.len() == 1 => {
            let (key, held) = object.iter().next().expect("one entry");
            Ok((key.as_str(), held))
        }
        _ => Err(format!("{value} isn't an object with one key, its kind")),
    }
}

/// A param's value (`spec/conformance.md` §6): tagged, but a list, or a
/// vector or quaternion.
fn param_value(value: &Json) -> Result<Value, String> {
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
fn raw_value(value: &Json) -> Result<Value, String> {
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
fn event_time(value: &Json) -> Result<Value, String> {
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
enum Number {
    Integer(i128),
    /// A binary64's bits, so `-0.0` isn't `0.0`.
    Float(u64),
}

/// A number by its spelling: a fraction or an exponent makes it a float.
fn number(n: &serde_json::Number) -> Option<Number> {
    let text = n.to_string();
    if text.contains(['.', 'e', 'E']) {
        text.parse::<f64>().ok().map(|x| Number::Float(x.to_bits()))
    } else {
        text.parse::<i128>().ok().map(Number::Integer)
    }
}

/// Where two JSON values differ under `spec/conformance.md` §2.2, if they
/// do.
fn difference(expected: &Json, actual: &Json, at: &str) -> Option<String> {
    let differ = || Some(format!("at {at:?}: expected {expected}, got {actual}"));
    match (expected, actual) {
        (Json::Object(expected), Json::Object(actual)) => {
            let keys: std::collections::BTreeSet<&String> =
                expected.keys().chain(actual.keys()).collect();
            keys.into_iter().find_map(|key| {
                let here = format!("{at}/{key}");
                match (expected.get(key), actual.get(key)) {
                    (Some(e), Some(a)) => difference(e, a, &here),
                    (Some(e), None) => Some(format!("at {here:?}: expected {e}, got no key")),
                    (None, a) => Some(format!("at {here:?}: expected no key, got {a:?}")),
                }
            })
        }
        (Json::Array(e), Json::Array(a)) if e.len() == a.len() => e
            .iter()
            .zip(a)
            .enumerate()
            .find_map(|(index, (e, a))| difference(e, a, &format!("{at}/{index}"))),
        (Json::Number(e), Json::Number(a)) => match (number(e), number(a)) {
            (Some(e), Some(a)) if e == a => None,
            _ => differ(),
        },
        (Json::String(e), Json::String(a)) if e == a => None,
        (Json::Bool(e), Json::Bool(a)) if e == a => None,
        (Json::Null, Json::Null) => None,
        _ => differ(),
    }
}

/// What a case expects: a result under `key`, or an error's code.
fn check(
    case: &Map<String, Json>,
    key: &str,
    (status, result): &(u32, Value),
    digests: &BTreeMap<String, String>,
) -> Option<String> {
    match (case.get(key), case.get("error")) {
        (Some(expected), None) => {
            if *status != MDL_OK {
                return Some(format!(
                    "expected a result, got status {status}: {result:?}"
                ));
            }
            let mut actual = json(result);
            let set = actual["set"].as_str().map(str::to_string);
            let digest = actual
                .as_object_mut()
                .and_then(|object| object.remove("def_version"));
            let wanted = set.and_then(|set| digests.get(&set).cloned());
            if digest.as_ref().and_then(Json::as_str) != wanted.as_deref() || wanted.is_none() {
                return Some(format!(
                    "def_version {digest:?} isn't describe's {wanted:?}"
                ));
            }
            difference(expected, &actual, "")
        }
        (None, Some(code)) => {
            let actual = json(result);
            if *status != MDL_ERROR {
                return Some(format!(
                    "expected error {code}, got status {status}: {actual}"
                ));
            }
            let same = actual["code"] == *code
                && actual["problems"].as_array().is_some_and(Vec::is_empty)
                && actual["message"].is_string();
            (!same).then(|| format!("expected error {code} with no problems, got {actual}"))
        }
        _ => Some(format!("a case has one of {key} and error")),
    }
}

/// A message as decode_many takes it, with the case it's from.
type Sent<'c> = (Value, &'c Map<String, Json>);

/// Every case file under `dir`, in its subdirectories too, in name order.
fn case_files(dir: &Path, paths: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{dir:?}: {e}"))
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            case_files(&path, paths);
        } else if path.extension().is_some_and(|ext| ext == "json") {
            paths.push(path);
        }
    }
}

/// Runs a suite: `run` on each file, which gives how many cases it ran
/// and adds what failed. At least `least` cases must run.
fn suite(
    name: &str,
    least: usize,
    run: impl Fn(&Json, &str, &mut Vec<String>) -> Result<usize, String>,
) {
    let dir = repository().join("conformance").join(name);
    let mut paths = Vec::new();
    case_files(&dir, &mut paths);
    assert!(!paths.is_empty(), "no case files under {dir:?}");
    let (mut ran, mut failures) = (0, Vec::new());
    for path in &paths {
        let shown = path.strip_prefix(&dir).unwrap().display().to_string();
        let stem = shown.trim_end_matches(".json").replace(['/', '\\'], "-");
        let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        let file: Json = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        let mut failed = Vec::new();
        match run(&file, &stem, &mut failed) {
            Ok(count) => ran += count,
            Err(problem) => failed.push(problem),
        }
        failures.extend(
            failed
                .into_iter()
                .map(|problem| format!("{shown}: {problem}")),
        );
    }
    assert!(
        failures.is_empty(),
        "{} of {name}'s cases failed:\n{}",
        failures.len(),
        failures[..failures.len().min(20)].join("\n")
    );
    assert!(ran >= least, "{name}: only {ran} cases ran");
}

fn cases(file: &Json) -> Result<Vec<&Map<String, Json>>, String> {
    file["cases"]
        .as_array()
        .ok_or("cases isn't a list")?
        .iter()
        .map(|case| map(case, "a case"))
        .collect()
}

fn named(case: &Map<String, Json>) -> String {
    case.get("name")
        .and_then(Json::as_str)
        .unwrap_or("a case without a name")
        .to_string()
}

#[test]
fn every_decoding_case_gives_the_result_the_spec_does() {
    suite("decoding", 1000, |file, stem, failures| {
        let runtime = open(file, "decoding", stem)?;
        let digests = def_versions(&runtime)?;
        // The open's warnings: the same codes and paths, in any order.
        let (status, warnings) = call(runtime.0, ops::WARNINGS, None);
        let mut given: Vec<(String, String)> = json(&warnings)
            .as_array()
            .filter(|_| status == MDL_OK)
            .ok_or("warnings gave no list")?
            .iter()
            .map(|w| (w["code"].to_string(), w["path"].to_string()))
            .collect();
        let mut wanted: Vec<(String, String)> = file
            .get("warnings")
            .and_then(Json::as_array)
            .map(|list| {
                list.iter()
                    .map(|w| (w["code"].to_string(), w["path"].to_string()))
                    .collect()
            })
            .unwrap_or_default();
        given.sort();
        wanted.sort();
        if given != wanted {
            failures.push(format!("warnings {given:?}, expected {wanted:?}"));
        }
        let cases = cases(file)?;
        let mut by_family: Vec<(String, Vec<Sent<'_>>)> = Vec::new();
        for case in &cases {
            keys(
                case,
                "a case",
                &["name", "spec", "note", "family", "message"],
                &["decoded", "error"],
            )?;
            let family = text_of(&case["family"], "family")?;
            let held = map(&case["message"], "message")?;
            keys(
                held,
                "message",
                &["metadata", "ground_time"],
                &["hex", "json"],
            )?;
            let mut entries = message(held)?;
            entries.push(("ground_time", instant(&held["ground_time"], "ground_time")?));
            let one = Value::Object(
                entries
                    .iter()
                    .map(|(key, value)| (key.to_string(), value.clone()))
                    .collect(),
            );
            entries.push(("family", Value::Text(family.clone())));
            let result = call(runtime.0, ops::DECODE, Some(&object(entries)));
            if let Some(problem) = check(case, "decoded", &result, &digests) {
                failures.push(format!("case {}: {problem}", named(case)));
            }
            match by_family.iter_mut().find(|(name, _)| *name == family) {
                Some((_, messages)) => messages.push((one, case)),
                None => by_family.push((family, vec![(one, case)])),
            }
        }
        // Each family's messages again, with one decode_many.
        for (family, messages) in by_family {
            let request = object(vec![
                ("family", Value::Text(family.clone())),
                (
                    "messages",
                    Value::List(messages.iter().map(|(one, _)| one.clone()).collect()),
                ),
            ]);
            let (status, results) = call(runtime.0, ops::DECODE_MANY, Some(&request));
            let Value::List(results) = results else {
                return Err(format!("decode_many of {family}: status {status}"));
            };
            if status != MDL_OK || results.len() != messages.len() {
                return Err(format!(
                    "decode_many of {family} gave {} results",
                    results.len()
                ));
            }
            for (result, (_, case)) in results.into_iter().zip(&messages) {
                let result = match result {
                    Value::Object(mut entries) if entries.len() == 1 => {
                        let (key, value) = entries.remove(0);
                        match key.as_str() {
                            "decoded" => (MDL_OK, value),
                            "error" => (MDL_ERROR, value),
                            _ => return Err(format!("decode_many gave a result under {key}")),
                        }
                    }
                    other => return Err(format!("decode_many gave {other:?}")),
                };
                if let Some(problem) = check(case, "decoded", &result, &digests) {
                    failures.push(format!("case {} by decode_many: {problem}", named(case)));
                }
            }
        }
        Ok(cases.len())
    });
}

#[test]
fn every_encoding_case_gives_the_result_the_spec_does() {
    suite("encoding", 1000, |file, stem, failures| {
        let runtime = open(file, "encoding", stem)?;
        let digests = def_versions(&runtime)?;
        let cases = cases(file)?;
        for case in &cases {
            keys(
                case,
                "a case",
                &["name", "spec", "note", "family", "request"],
                &["encoded", "error"],
            )?;
            let request = map(&case["request"], "request")?;
            keys(
                request,
                "request",
                &["set", "command", "arguments"],
                &["native_id", "link"],
            )?;
            let mut entries = vec![
                ("family", text_value(&case["family"], "family")?),
                ("set", text_value(&request["set"], "set")?),
                ("command", text_value(&request["command"], "command")?),
            ];
            let arguments = map(&request["arguments"], "arguments")?
                .iter()
                .map(|(name, value)| Ok((name.clone(), tagged(value)?)))
                .collect::<Result<Vec<_>, String>>()?;
            entries.push(("arguments", Value::Object(arguments)));
            if let Some(id) = request.get("native_id") {
                entries.push(("native_id", native_id(id)?));
            }
            if let Some(link) = request.get("link") {
                let link = map(link, "link")?
                    .iter()
                    .map(|(name, value)| Ok((name.clone(), raw_value(value)?)))
                    .collect::<Result<Vec<_>, String>>()?;
                entries.push(("link", Value::Object(link)));
            }
            let result = call(runtime.0, ops::ENCODE, Some(&object(entries)));
            if let Some(problem) = check(case, "encoded", &result, &digests) {
                failures.push(format!("case {}: {problem}", named(case)));
            }
        }
        Ok(cases.len())
    });
}

#[test]
fn every_command_decoding_case_gives_the_result_the_spec_does() {
    suite("decoding_commands", 1000, |file, stem, failures| {
        let runtime = open(file, "decoding_commands", stem)?;
        let digests = def_versions(&runtime)?;
        let cases = cases(file)?;
        for case in &cases {
            keys(
                case,
                "a case",
                &["name", "spec", "note", "family", "set", "message"],
                &["decoded", "error"],
            )?;
            let held = map(&case["message"], "message")?;
            keys(held, "message", &["metadata"], &["hex", "json"])?;
            let mut entries = message(held)?;
            entries.push(("family", text_value(&case["family"], "family")?));
            entries.push(("set", text_value(&case["set"], "set")?));
            let result = call(runtime.0, ops::DECODE_COMMAND, Some(&object(entries)));
            if let Some(problem) = check(case, "decoded", &result, &digests) {
                failures.push(format!("case {}: {problem}", named(case)));
            }
        }
        Ok(cases.len())
    });
}

#[test]
fn every_telemetry_encoding_case_gives_the_result_the_spec_does() {
    suite("encoding_telemetry", 1000, |file, stem, failures| {
        let runtime = open(file, "encoding_telemetry", stem)?;
        let digests = def_versions(&runtime)?;
        let cases = cases(file)?;
        for case in &cases {
            keys(
                case,
                "a case",
                &["name", "spec", "note", "family", "request"],
                &["encoded", "error"],
            )?;
            let request = map(&case["request"], "request")?;
            keys(
                request,
                "request",
                &["set", "packet", "native_id", "params", "raw"],
                &["at", "booted"],
            )?;
            let params = map(&request["params"], "params")?
                .iter()
                .map(|(name, values)| {
                    let values = values
                        .as_array()
                        .ok_or(format!("param {name}'s values aren't a list"))?
                        .iter()
                        .map(param_value)
                        .collect::<Result<Vec<_>, String>>()?;
                    Ok((name.clone(), Value::List(values)))
                })
                .collect::<Result<Vec<_>, String>>()?;
            let raw = map(&request["raw"], "raw")?
                .iter()
                .map(|(name, value)| Ok((name.clone(), raw_value(value)?)))
                .collect::<Result<Vec<_>, String>>()?;
            let mut entries = vec![
                ("family", text_value(&case["family"], "family")?),
                ("set", text_value(&request["set"], "set")?),
                ("packet", text_value(&request["packet"], "packet")?),
                ("native_id", native_id(&request["native_id"])?),
                ("params", Value::Object(params)),
                ("raw", Value::Object(raw)),
            ];
            for key in ["at", "booted"] {
                if let Some(at) = request.get(key) {
                    entries.push((key, instant(at, key)?));
                }
            }
            let result = call(runtime.0, ops::ENCODE_TELEMETRY, Some(&object(entries)));
            if let Some(problem) = check(case, "encoded", &result, &digests) {
                failures.push(format!("case {}: {problem}", named(case)));
            }
        }
        Ok(cases.len())
    });
}

#[test]
fn every_instant_case_gives_the_result_the_spec_does() {
    suite("instants", 10, |file, _, failures| {
        let cases = cases(file)?;
        for case in &cases {
            keys(
                case,
                "a case",
                &["name", "spec", "note", "event_time", "booted", "instant"],
                &[],
            )?;
            let mut entries = vec![("event_time", event_time(&case["event_time"])?)];
            if !case["booted"].is_null() {
                entries.push(("booted", instant(&case["booted"], "booted")?));
            }
            // The operation reads no build, so it's given no runtime.
            let (status, result) = call(std::ptr::null(), ops::INSTANT, Some(&object(entries)));
            if status != MDL_OK {
                failures.push(format!("case {}: status {status}: {result:?}", named(case)));
            } else if let Some(problem) = difference(&case["instant"], &json(&result), "") {
                failures.push(format!("case {}: {problem}", named(case)));
            }
        }
        Ok(cases.len())
    });
}
