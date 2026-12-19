//! Writes what the C++ binding's tests read (`bindings/cpp/check.sh`): a
//! small store, and every conformance case (`spec/conformance.md`) as a
//! request's bytes with a digest of the result the C ABI gives for it,
//! which `tests/conformance.rs` holds to the case's own. A C++ program
//! needs no JSON to run them: it reads each request as the values it is,
//! gives them to the typed API, and walks what comes back.
//!
//! Usage: `cargo run --example cases -- OUT`. `OUT/lab` is the store;
//! `OUT/conformance/SUITE/FILE.cases` are the cases, each beside its
//! store, `FILE.store`.
//!
//! A cases file is lines of a word and its value:
//!
//! ```text
//! store DIR                the store the cases after it are run on
//! bindings HEX             its bindings file's text, when it has one
//! case HEX                 a case's name
//! op NAME                  decode, encode, decode_command,
//!                          encode_telemetry or instant
//! request HEX              the request, one CBOR value
//! ok DIGEST                the result's digest ([`digest`]), or
//! error CODE               the error's code
//! ```

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use mdl::artifact::build;
use mdl::read::read_bundle_value;
use mdl::runtime::{Runtime, Value};
use mdl::store;
use mdl::validate::validate;
use mdl_c::cbor;
use mdl_c::ops::{self, Outcome};
use serde_json::{Map, Value as Json};

#[path = "../tests/forms/mod.rs"]
mod forms;
use forms::{
    event_time, instant, map, message, native_id, object, param_value, raw_value, tagged, text_of,
    text_value,
};

/// Every case file under `dir`, in its subdirectories too, in name order.
fn case_files(dir: &Path, paths: &mut Vec<PathBuf>) -> Result<(), String> {
    let unread = |e: std::io::Error| format!("{dir:?}: {e}");
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir).map_err(unread)? {
        entries.push(entry.map_err(unread)?.path());
    }
    entries.sort();
    for path in entries {
        if path.is_dir() {
            case_files(&path, paths)?;
        } else if path.extension().is_some_and(|ext| ext == "json") {
            paths.push(path);
        }
    }
    Ok(())
}

/// A value's digest: FNV-1a over a line for each value in it, in order,
/// which a reader of any language writes the same way from what it reads.
/// A line is the value's path, its kind and what it holds, with `|`
/// between and a line feed after:
///
/// - `PATH|absent`, `PATH|bool|0` or `1`
/// - `PATH|int|N` in decimal
/// - `PATH|num|BITS`, a binary64's bits as 16 hex digits
/// - `PATH|text|HEX` and `PATH|bytes|HEX`, the bytes in hex
/// - `PATH|instant|SECONDS|NANOS`
/// - `PATH|list|COUNT`, then each item at `PATH/INDEX`
/// - `PATH|object|COUNT`, then each entry at `PATH/KEY`
pub fn digest(value: &Value) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    lines(value, "", &mut |line: &str| {
        for byte in line.bytes().chain(*b"\n") {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    });
    hash
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn lines(value: &Value, path: &str, emit: &mut impl FnMut(&str)) {
    match value {
        Value::Absent => emit(&format!("{path}|absent")),
        Value::Bool(b) => emit(&format!("{path}|bool|{}", u8::from(*b))),
        Value::Integer(n) => emit(&format!("{path}|int|{n}")),
        Value::Float(x) => emit(&format!("{path}|num|{:016x}", x.to_bits())),
        Value::Text(text) => emit(&format!("{path}|text|{}", hex(text.as_bytes()))),
        Value::Bytes(bytes) => emit(&format!("{path}|bytes|{}", hex(bytes))),
        Value::Instant(at) => emit(&format!("{path}|instant|{}|{}", at.seconds(), at.nanos())),
        Value::List(items) => {
            emit(&format!("{path}|list|{}", items.len()));
            for (index, item) in items.iter().enumerate() {
                lines(item, &format!("{path}/{index}"), emit);
            }
        }
        Value::Object(entries) => {
            emit(&format!("{path}|object|{}", entries.len()));
            for (key, value) in entries {
                lines(value, &format!("{path}/{key}"), emit);
            }
        }
    }
}

/// The store `bindings/cpp/tests/api.cpp` runs on. Its binary family
/// `lab` has a packet with a level, a mode, a voltage, a rate vector, an
/// attitude quaternion and a clock, and a command with arguments, a
/// target and a link value. Its family `rig` counts time from boot: a
/// packet with a level, and the correlation packet that says when the
/// asset booted.
fn lab() -> Json {
    serde_json::json!({
        "mdl_version": "2.6",
        "catalog": {
            "params": {
                "lab.level": { "type": "u64" },
                "lab.mode": { "type": "enum", "states": ["SAFE", "ON"] },
                "lab.volts": { "type": "f64", "unit": "V" },
                "lab.rate": { "type": "vec3", "unit": "rad/s", "frame": "BODY" },
                "lab.att": { "type": "quat", "frame": "BODY" }
            },
            "commands": { "lab.go": { "arguments": [
                { "name": "level", "type": "u64", "range": { "max": 255 } },
                { "name": "mode", "type": "enum", "states": ["SAFE", "ON"], "default": "SAFE" },
                { "name": "steps", "type": "u64", "list": { "max": 3 }, "range": { "max": 255 },
                  "default": [] }
            ] } }
        },
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "L1" },
                       "link": ["seq"] },
                     { "name": "rig", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "R1" } }],
        "sets": [{
            "name": "lab_v1",
            "family": "lab",
            "time": { "kind": "elapsed", "unit": "s", "epoch": "2026-01-01T00:00:00Z",
                      "scale": "utc" },
            "packets": [{ "name": "HK", "time_field": "t", "entries": [
                { "kind": "field", "name": "t", "type": "uint", "size_bits": 32 },
                { "kind": "field", "name": "level", "type": "uint", "size_bits": 8,
                  "canonical": "lab.level" },
                { "kind": "field", "name": "mode", "type": "uint", "size_bits": 8,
                  "conversion": { "kind": "states", "states": [
                      { "raw": 0, "name": "SAFE" }, { "raw": 1, "name": "ON" }
                  ] },
                  "canonical": "lab.mode" },
                { "kind": "field", "name": "volts", "type": "uint", "size_bits": 16,
                  "conversion": { "kind": "linear", "scale": 0.001, "offset": 0.0 },
                  "unit": "V", "canonical": "lab.volts" },
                { "kind": "field", "name": "rx", "type": "float", "size_bits": 32, "unit": "rad/s" },
                { "kind": "field", "name": "ry", "type": "float", "size_bits": 32, "unit": "rad/s" },
                { "kind": "field", "name": "rz", "type": "float", "size_bits": 32, "unit": "rad/s" },
                { "kind": "field", "name": "qw", "type": "float", "size_bits": 32 },
                { "kind": "field", "name": "qx", "type": "float", "size_bits": 32 },
                { "kind": "field", "name": "qy", "type": "float", "size_bits": 32 },
                { "kind": "field", "name": "qz", "type": "float", "size_bits": 32 }
            ], "composites": [
                { "canonical": "lab.rate", "frame": "BODY", "members": ["rx", "ry", "rz"] },
                { "canonical": "lab.att", "frame": "BODY", "members": ["qw", "qx", "qy", "qz"] }
            ] }],
            "commands": [{ "name": "GO", "canonical": "lab.go", "entries": [
                { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 1 },
                { "kind": "field", "name": "to", "type": "uint", "size_bits": 8, "target": true },
                { "kind": "field", "name": "seq", "type": "uint", "size_bits": 16, "link": "seq" },
                { "kind": "field", "name": "level", "type": "uint", "size_bits": 8,
                  "argument": "level" },
                { "kind": "field", "name": "mode", "type": "uint", "size_bits": 8,
                  "argument": "mode",
                  "conversion": { "kind": "states", "states": [
                      { "raw": 0, "name": "SAFE" }, { "raw": 1, "name": "ON" }
                  ] } },
                { "kind": "field", "name": "n", "type": "uint", "size_bits": 8 },
                { "kind": "array", "name": "steps", "argument": "steps",
                  "count": { "kind": "field", "field": "n" },
                  "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } }
            ] }]
        }, {
            "name": "rig_v1",
            "family": "rig",
            "time": { "kind": "boot", "unit": "ms",
                      "correlate": { "packet": "SYNC", "clock_field": "clock",
                                     "clock_unit": "s", "boot_field": "up",
                                     "epoch": "2026-01-01T00:00:00Z", "scale": "utc" } },
            "packets": [{ "name": "TICK", "identify": { "tag": 1 }, "time_field": "up",
                          "entries": [
                { "kind": "field", "name": "tag", "type": "uint", "size_bits": 8 },
                { "kind": "field", "name": "up", "type": "uint", "size_bits": 32 },
                { "kind": "field", "name": "level", "type": "uint", "size_bits": 8,
                  "canonical": "lab.level" }
            ] }, { "name": "SYNC", "identify": { "tag": 2 }, "time_field": "up",
                   "entries": [
                { "kind": "field", "name": "tag", "type": "uint", "size_bits": 8 },
                { "kind": "field", "name": "clock", "type": "uint", "size_bits": 32 },
                { "kind": "field", "name": "up", "type": "uint", "size_bits": 32 }
            ] }]
        }]
    })
}

/// A bundle built into a store at `dir`, as morphc builds one.
fn write_store(bundle: &Json, dir: &Path) -> Result<(), String> {
    let bundle = read_bundle_value(bundle)
        .map_err(|e| format!("the definitions don't read: {e}"))?
        .value;
    let validated =
        validate(bundle).map_err(|d| format!("the definitions don't validate: {d:#?}"))?;
    let artifacts = build(&validated).map_err(|e| format!("the definitions don't build: {e}"))?;
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|e| format!("{dir:?}: {e}"))?;
    }
    store::write(dir, &artifacts, None).map_err(|e| format!("the store doesn't write: {e}"))?;
    Ok(())
}

/// One case as a cases file's lines: its request, and what the C ABI's
/// operation gives for it, which must be what the case says: a result
/// where it has one, or its error's code (`wanted`). So a request this
/// program builds wrongly is found here, and not handed on as a case.
fn case_lines(
    runtime: Option<&Runtime>,
    name: &str,
    (op, word): (u32, &str),
    request: &Value,
    wanted: Option<&str>,
    out: &mut String,
) -> Result<(), String> {
    let mut bytes = Vec::new();
    cbor::write(request, &mut bytes).ok_or("a request CBOR can't hold")?;
    out.push_str(&format!(
        "case {}\nop {word}\nrequest {}\n",
        hex(name.as_bytes()),
        hex(&bytes)
    ));
    match ops::call(runtime, op, &bytes) {
        Outcome::Done(value) => {
            if let Some(code) = wanted {
                return Err(format!(
                    "case {name}: a result, where the case has error {code}"
                ));
            }
            out.push_str(&format!("ok {:016x}\n", digest(&value)));
        }
        Outcome::Refused(error) => {
            let Value::Object(entries) = &error else {
                return Err("an error that isn't an object".to_string());
            };
            let code = entries.iter().find(|(key, _)| key == "code");
            let Some((_, Value::Text(code))) = code else {
                return Err("an error without a code".to_string());
            };
            if wanted != Some(code.as_str()) {
                return Err(format!(
                    "case {name}: error {code}, where the case has {}",
                    wanted.map_or("a result".to_string(), |code| format!("error {code}"))
                ));
            }
            out.push_str(&format!("error {code}\n"));
        }
        Outcome::Invalid(why) => return Err(format!("case {name}: {why}")),
    }
    Ok(())
}

fn cases_of(file: &Json) -> Result<Vec<&Map<String, Json>>, String> {
    file["cases"]
        .as_array()
        .ok_or("cases isn't a list")?
        .iter()
        .map(|case| map(case, "a case"))
        .collect()
}

/// A suite's file as a cases file's text. `store` is where its store is
/// written, for a suite that has definitions.
fn convert(suite: &str, file: &Json, store_dir: &Path) -> Result<String, String> {
    let mut out = String::new();
    let runtime = if suite == "instants" {
        None
    } else {
        write_store(&file["definitions"], store_dir)?;
        out.push_str(&format!("store {}\n", store_dir.display()));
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
        if let Some(text) = &bindings {
            out.push_str(&format!("bindings {}\n", hex(text.as_bytes())));
        }
        Some(
            Runtime::open(store_dir, bindings.as_deref())
                .map_err(|e| format!("the store doesn't open: {e}"))?,
        )
    };
    for case in cases_of(file)? {
        let name = text_of(&case["name"], "name")?;
        let family = || text_value(&case["family"], "family");
        let (op, request) = match suite {
            "decoding" => {
                let held = map(&case["message"], "message")?;
                let mut entries = message(held)?;
                entries.push(("ground_time", instant(&held["ground_time"], "ground_time")?));
                entries.push(("family", family()?));
                ((ops::DECODE, "decode"), object(entries))
            }
            "decoding_commands" => {
                let mut entries = message(map(&case["message"], "message")?)?;
                entries.push(("family", family()?));
                entries.push(("set", text_value(&case["set"], "set")?));
                ((ops::DECODE_COMMAND, "decode_command"), object(entries))
            }
            "encoding" => {
                let request = map(&case["request"], "request")?;
                let mut entries = vec![
                    ("family", family()?),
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
                ((ops::ENCODE, "encode"), object(entries))
            }
            "encoding_telemetry" => {
                let request = map(&case["request"], "request")?;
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
                    ("family", family()?),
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
                ((ops::ENCODE_TELEMETRY, "encode_telemetry"), object(entries))
            }
            _ => {
                let mut entries = vec![("event_time", event_time(&case["event_time"])?)];
                if !case["booted"].is_null() {
                    entries.push(("booted", instant(&case["booted"], "booted")?));
                }
                ((ops::INSTANT, "instant"), object(entries))
            }
        };
        // A case has a result or an error's code; an instant case's
        // result may be no instant, which is a result all the same.
        let wanted = match case.get("error") {
            Some(code) => Some(text_of(code, "error")?),
            None => None,
        };
        case_lines(
            runtime.as_ref(),
            &name,
            op,
            &request,
            wanted.as_deref(),
            &mut out,
        )?;
    }
    Ok(out)
}

fn main() -> Result<(), String> {
    let out = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("usage: cases OUT")?;
    let out = if out.is_absolute() {
        out
    } else {
        std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(out)
    };
    write_store(&lab(), &out.join("lab"))?;
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut written = BTreeMap::new();
    for suite in [
        "decoding",
        "encoding",
        "decoding_commands",
        "encoding_telemetry",
        "instants",
    ] {
        let dir = repository.join("conformance").join(suite);
        let mut paths = Vec::new();
        case_files(&dir, &mut paths)?;
        let to = out.join("conformance").join(suite);
        fs::create_dir_all(&to).map_err(|e| format!("{to:?}: {e}"))?;
        for path in paths {
            let shown = path.strip_prefix(&dir).map_err(|e| e.to_string())?;
            let stem = shown
                .display()
                .to_string()
                .trim_end_matches(".json")
                .replace(['/', '\\'], "-");
            let text = fs::read_to_string(&path).map_err(|e| format!("{path:?}: {e}"))?;
            let file: Json = serde_json::from_str(&text).map_err(|e| format!("{path:?}: {e}"))?;
            let cases = convert(suite, &file, &to.join(format!("{stem}.store")))
                .map_err(|problem| format!("{}: {problem}", path.display()))?;
            *written.entry(suite).or_insert(0usize) +=
                cases.matches("\ncase ").count() + usize::from(cases.starts_with("case "));
            let file = to.join(format!("{stem}.cases"));
            fs::write(&file, cases).map_err(|e| format!("{file:?}: {e}"))?;
        }
    }
    for (suite, count) in written {
        println!("{suite}: {count} cases");
    }
    Ok(())
}
