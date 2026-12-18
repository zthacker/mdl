//! The operations of `spec/api.md` §2, each from a request's bytes to an
//! outcome: its result, MDL's error, or why the request isn't one.

#![forbid(unsafe_code)]

use mdl::bindings::Bindings;
use mdl::runtime::{ApiError, Runtime, Value};

use crate::cbor;
use crate::input::{self, Invalid, MessageInput};

/// The operations, as `mdl_call` numbers them (`include/mdl.h`). The
/// numbers are the ABI's own, and a new operation takes the next.
pub const DECODE: u32 = 1;
pub const DECODE_MANY: u32 = 2;
pub const ENCODE: u32 = 3;
pub const DECODE_COMMAND: u32 = 4;
pub const ENCODE_TELEMETRY: u32 = 5;
pub const DESCRIBE: u32 = 6;
pub const BINDING: u32 = 7;
pub const ASSET: u32 = 8;
pub const INSTANT: u32 = 9;
pub const WARNINGS: u32 = 10;

/// What became of a call.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The operation's result (`spec/api.md` §3).
    Done(Value),
    /// MDL's error (`spec/api.md` §4).
    Refused(Value),
    /// The request isn't one the operation takes: what it expected.
    Invalid(String),
}

impl From<Invalid> for Outcome {
    fn from(invalid: Invalid) -> Self {
        Outcome::Invalid(invalid.0)
    }
}

fn outcome(result: Result<Value, ApiError>) -> Outcome {
    match result {
        Ok(value) => Outcome::Done(value),
        Err(error) => Outcome::Refused(error.to_value()),
    }
}

/// A request's bytes as the one value they hold.
fn request(bytes: &[u8]) -> Result<Value, Outcome> {
    cbor::read(bytes).map_err(|malformed| {
        Outcome::Invalid(format!(
            "the request isn't CBOR this binding reads: {malformed}"
        ))
    })
}

/// The operation `op` on `runtime` with `request`. The instant operation
/// reads no build, so it takes no runtime; every other needs one.
pub fn call(runtime: Option<&Runtime>, op: u32, bytes: &[u8]) -> Outcome {
    if op == INSTANT {
        return instant(bytes);
    }
    let Some(runtime) = runtime else {
        return Outcome::Invalid("the operation needs an opened store".to_string());
    };
    match op {
        // Nothing to ask: no bytes, or an object with no keys, as a caller
        // that writes every request as an object writes this one.
        DESCRIBE | WARNINGS if !bytes.is_empty() && bytes != [0xa0] => Outcome::Invalid(
            "the operation takes no request: give no bytes, or an empty object".to_string(),
        ),
        DESCRIBE => outcome(
            runtime
                .describe()
                .and_then(|description| description.to_value()),
        ),
        WARNINGS => Outcome::Done(Value::List(
            runtime
                .warnings()
                .iter()
                .map(|problem| problem.to_value())
                .collect(),
        )),
        DECODE | DECODE_MANY | ENCODE | BINDING | DECODE_COMMAND | ENCODE_TELEMETRY | ASSET => {
            match request(bytes) {
                Ok(value) => with_request(runtime, op, &value).unwrap_or_else(Outcome::from),
                Err(invalid) => invalid,
            }
        }
        _ => Outcome::Invalid(format!("{op} isn't an operation")),
    }
}

fn with_request(runtime: &Runtime, op: u32, request: &Value) -> Result<Outcome, Invalid> {
    let done = match op {
        DECODE => {
            let (family, message) = input::decode(request)?;
            outcome(decoded(runtime, family, &message))
        }
        DECODE_MANY => {
            let (family, messages) = input::decode_many(request)?;
            let each = messages.iter().map(|message| {
                let (key, value) = match decoded(runtime, family, message) {
                    Ok(value) => ("decoded", value),
                    Err(error) => ("error", error.to_value()),
                };
                Value::Object(vec![(key.to_string(), value)])
            });
            Outcome::Done(Value::List(each.collect()))
        }
        ENCODE => {
            let (family, request) = input::encode(request)?;
            outcome(
                runtime
                    .encode(family, &request)
                    .map(|encoded| encoded.to_value()),
            )
        }
        ENCODE_TELEMETRY => {
            let (family, request) = input::encode_telemetry(request)?;
            outcome(
                runtime
                    .encode_telemetry(family, &request)
                    .map(|encoded| encoded.to_value()),
            )
        }
        DECODE_COMMAND => {
            let (family, set, message) = input::decode_command(request)?;
            outcome(
                runtime
                    .payload(family, message.bytes())
                    .and_then(|payload| {
                        runtime.decode_command(family, set, &message.message(payload))
                    })
                    .map(|decoded| decoded.to_value()),
            )
        }
        BINDING => {
            let (family, native_id, at) = input::binding(request)?;
            outcome(
                runtime
                    .binding(family, &native_id, at)
                    .map(|found| found.map_or(Value::Absent, |binding| binding.to_value())),
            )
        }
        _ => {
            let (family, asset, at) = input::asset(request)?;
            outcome(
                runtime
                    .asset(family, asset, at)
                    .map(|found| found.map_or(Value::Absent, |binding| binding.to_value())),
            )
        }
    };
    Ok(done)
}

fn decoded(runtime: &Runtime, family: &str, message: &MessageInput<'_>) -> Result<Value, ApiError> {
    runtime
        .payload(family, message.bytes())
        .and_then(|payload| runtime.decode(family, &message.message(payload)))
        .map(|decoded| decoded.to_value())
}

/// The instant an event time is, after the boot instant the caller keeps
/// for its asset (`spec/api.md` §2.8), or absent.
fn instant(bytes: &[u8]) -> Outcome {
    let value = match request(bytes) {
        Ok(value) => value,
        Err(invalid) => return invalid,
    };
    match input::instant_of(&value) {
        Ok((event_time, booted)) => Outcome::Done(
            mdl::runtime::instant(event_time, booted).map_or(Value::Absent, Value::Instant),
        ),
        Err(invalid) => invalid.into(),
    }
}

/// A bindings file's bytes as text, or none where there are no bytes.
fn bindings_text(bytes: Option<&[u8]>) -> Result<Option<&str>, Outcome> {
    bytes
        .map(std::str::from_utf8)
        .transpose()
        .map_err(|_| Outcome::Invalid("the bindings file isn't UTF-8 text".to_string()))
}

/// The store in `dir` (`spec/api.md` §2.1), with the bindings file's
/// text if any.
pub fn open(dir: &[u8], bindings: Option<&[u8]>) -> Result<Runtime, Outcome> {
    let dir = path(dir)?;
    let bindings = bindings_text(bindings)?;
    Runtime::open(&dir, bindings).map_err(|error| Outcome::Refused(error.to_value()))
}

/// A path's bytes as the path they are: any bytes on Unix, where a path
/// is bytes.
#[cfg(unix)]
fn path(bytes: &[u8]) -> Result<std::path::PathBuf, Outcome> {
    use std::os::unix::ffi::OsStrExt;
    Ok(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
}

/// A path's bytes as the path they are: UTF-8 text where a path isn't
/// bytes.
#[cfg(not(unix))]
fn path(bytes: &[u8]) -> Result<std::path::PathBuf, Outcome> {
    std::str::from_utf8(bytes)
        .map(std::path::PathBuf::from)
        .map_err(|_| Outcome::Invalid("the store's path isn't UTF-8 text".to_string()))
}

/// A store from its files' bytes: the manifest, and each artifact.
pub fn open_bytes(
    manifest: &[u8],
    artifacts: &[&[u8]],
    bindings: Option<&[u8]>,
) -> Result<Runtime, Outcome> {
    let bindings = bindings_text(bindings)?;
    Runtime::open_bytes(manifest, artifacts, bindings)
        .map_err(|error| Outcome::Refused(error.to_value()))
}

/// `runtime`'s build with other bindings, or with none.
pub fn with_bindings(runtime: &Runtime, bindings: Option<&[u8]>) -> Result<Runtime, Outcome> {
    let bindings = bindings_text(bindings)?
        .map(Bindings::from_toml)
        .transpose()
        .map_err(|error| Outcome::Refused(ApiError::from(error).to_value()))?;
    Ok(runtime.with_bindings(bindings))
}
