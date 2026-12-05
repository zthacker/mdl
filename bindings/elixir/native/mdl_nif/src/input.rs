//! Elixir terms read as the runtime's inputs (`spec/api.md` §2). A term of
//! the wrong shape raises `ArgumentError`, naming what was expected.

use std::collections::BTreeMap;

use mdl::bindings::NativeId;
use mdl::decode::{EventTime, SampleValue};
use mdl::encode::{ArgumentValue, CommandRequest, QUIET_NAN, RawValue, TelemetryRequest};
use mdl::ir::{Frame, TimeUnit};
use mdl::message::{Message, MetaValue, Payload};
use mdl::time::Timestamp;
use mdl::validate::MAX_NESTING;
use rustler::types::MapIterator;
use rustler::types::tuple::get_tuple;
use rustler::{Atom, Binary, Error, NifResult, Term, TermType};

use crate::output::{self, atoms};

/// A message as `MDL.decode/3` takes it: a map of `:payload`, a binary;
/// `:metadata`, a map of names to integers or strings, optional; and
/// `:ground_time`, integer nanoseconds since the Unix epoch.
pub(crate) struct MessageInput<'a> {
    payload: Binary<'a>,
    metadata: Vec<(String, Meta)>,
    ground_time: Timestamp,
}

/// A metadata value, owned until the message borrows it.
enum Meta {
    Uint(u64),
    Int(i64),
    Text(String),
}

impl<'a> MessageInput<'a> {
    /// The metadata as a message borrows it.
    pub(crate) fn metadata(&self) -> Vec<(&str, MetaValue<'_>)> {
        self.metadata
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

    /// The payload's bytes, which the runtime reads in the family's
    /// encoding (`Runtime::payload`).
    pub(crate) fn bytes(&self) -> &'a [u8] {
        self.payload.as_slice()
    }

    /// The message, with `payload` (these bytes, typed by the family).
    pub(crate) fn message<'m>(
        &self,
        payload: Payload<'m>,
        metadata: &'m [(&'m str, MetaValue<'m>)],
    ) -> Message<'m> {
        Message::new(payload, self.ground_time).with_metadata(metadata)
    }
}

/// A message map.
pub(crate) fn message(term: Term<'_>) -> NifResult<MessageInput<'_>> {
    const SHAPE: &str = "a message is a map of :payload (a binary), :ground_time (integer \
                         nanoseconds since the Unix epoch) and, optionally, :metadata (a map \
                         of names to integers or strings)";
    let mut payload = None;
    let mut metadata = Vec::new();
    let mut ground_time = None;
    for (key, value) in fields(term, SHAPE)? {
        if key == atoms::payload() {
            if value.get_type() != TermType::Binary {
                return Err(bad("a message's :payload is a binary"));
            }
            payload = Some(value.decode::<Binary>()?);
        } else if key == atoms::metadata() {
            metadata = metadata_map(value)?;
        } else if key == atoms::ground_time() {
            ground_time = Some(instant(value, "a message's :ground_time")?);
        } else {
            return Err(bad(SHAPE));
        }
    }
    match (payload, ground_time) {
        (Some(payload), Some(ground_time)) => Ok(MessageInput {
            payload,
            metadata,
            ground_time,
        }),
        _ => Err(bad(SHAPE)),
    }
}

/// A command message as `MDL.decode_command/3` takes it: a map of `:set`,
/// a string; `:payload`, a binary; and `:metadata`, optional. A command's
/// decoding takes no ground time (`spec/api.md` §2.7), so the message
/// carries the epoch, which nothing reads.
pub(crate) fn command_message(term: Term<'_>) -> NifResult<(String, MessageInput<'_>)> {
    const SHAPE: &str = "a command message is a map of :set (a string), :payload (a binary) \
                         and, optionally, :metadata (a map of names to integers or strings)";
    let mut set = None;
    let mut payload = None;
    let mut metadata = Vec::new();
    for (key, value) in fields(term, SHAPE)? {
        if key == atoms::set() {
            set = Some(text(value).ok_or_else(|| bad("a command message's :set is a string"))?);
        } else if key == atoms::payload() {
            if value.get_type() != TermType::Binary {
                return Err(bad("a command message's :payload is a binary"));
            }
            payload = Some(value.decode::<Binary>()?);
        } else if key == atoms::metadata() {
            metadata = metadata_map(value)?;
        } else {
            return Err(bad(SHAPE));
        }
    }
    match (set, payload) {
        (Some(set), Some(payload)) => Ok((
            set,
            MessageInput {
                payload,
                metadata,
                ground_time: Timestamp::from_unix_nanos(0),
            },
        )),
        _ => Err(bad(SHAPE)),
    }
}

/// Metadata: names, strings as the link names them, to integers or text.
fn metadata_map(term: Term<'_>) -> NifResult<Vec<(String, Meta)>> {
    const SHAPE: &str = "a message's :metadata is a map of names (strings, such as \"apid\") \
                         to integers or strings";
    let Some(entries) = MapIterator::new(term) else {
        return Err(bad(SHAPE));
    };
    let mut metadata = Vec::new();
    for (key, value) in entries {
        let name = text(key).ok_or_else(|| bad(SHAPE))?;
        let meta = match value.get_type() {
            TermType::Integer => {
                if let Ok(n) = value.decode::<u64>() {
                    Meta::Uint(n)
                } else if let Ok(n) = value.decode::<i64>() {
                    Meta::Int(n)
                } else {
                    return Err(bad(format!(
                        "metadata {name}: an integer metadata value is from -2^63 to 2^64 - 1"
                    )));
                }
            }
            TermType::Binary => {
                Meta::Text(text(value).ok_or_else(|| bad(format!("metadata {name} isn't UTF-8")))?)
            }
            _ => return Err(bad(SHAPE)),
        };
        metadata.push((name, meta));
    }
    Ok(metadata)
}

/// A command request map.
pub(crate) fn request(term: Term<'_>) -> NifResult<CommandRequest> {
    const SHAPE: &str = "a command request is a map of :set and :command (strings) and, \
                         optionally, :arguments (a map of argument names, strings, to values), \
                         :native_id (an integer or a string) and :link (a map of link value \
                         names, strings, to raw values)";
    let mut set = None;
    let mut command = None;
    let mut arguments = Vec::new();
    let mut target = None;
    let mut link = BTreeMap::new();
    for (key, value) in fields(term, SHAPE)? {
        if key == atoms::set() {
            set = Some(text(value).ok_or_else(|| bad("a command request's :set is a string"))?);
        } else if key == atoms::command() {
            command =
                Some(text(value).ok_or_else(|| bad("a command request's :command is a string"))?);
        } else if key == atoms::arguments() {
            arguments = arguments_map(value)?;
        } else if key == atoms::native_id() {
            if !is_nil(value) {
                target = Some(native_id(value)?);
            }
        } else if key == atoms::link() {
            link = link_map(value)?;
        } else {
            return Err(bad(SHAPE));
        }
    }
    let (Some(set), Some(command)) = (set, command) else {
        return Err(bad(SHAPE));
    };
    let mut request = CommandRequest::new(set, command);
    request.arguments = arguments;
    request.target = target;
    request.link = link;
    Ok(request)
}

/// A command request's link values, raw values by the names the family
/// declares.
fn link_map(term: Term<'_>) -> NifResult<BTreeMap<String, RawValue>> {
    const SHAPE: &str =
        "a command request's :link is a map of link value names (strings) to raw values";
    let Some(entries) = MapIterator::new(term) else {
        return Err(bad(SHAPE));
    };
    let mut link = BTreeMap::new();
    for (key, value) in entries {
        let name = text(key).ok_or_else(|| bad(SHAPE))?;
        let value = raw_value(value, &name, 1)?;
        link.insert(name, value);
    }
    Ok(link)
}

/// Arguments by name.
fn arguments_map(term: Term<'_>) -> NifResult<Vec<(String, ArgumentValue)>> {
    const SHAPE: &str =
        "a command request's :arguments is a map of argument names (strings) to values";
    let Some(entries) = MapIterator::new(term) else {
        return Err(bad(SHAPE));
    };
    let mut arguments = Vec::new();
    for (key, value) in entries {
        let name = text(key).ok_or_else(|| bad(SHAPE))?;
        let value = argument(value, &name)?;
        arguments.push((name, value));
    }
    Ok(arguments)
}

/// An argument's value (`spec/api.md` §2.4): a scalar, a list of scalars,
/// or for a list of lists (IR 2.5) a list of such lists.
fn argument(term: Term<'_>, name: &str) -> NifResult<ArgumentValue> {
    argument_in(term, name, 0)
}

/// An argument's value inside `lists` lists, which stop at `MAX_NESTING`
/// as a catalog's list arguments do, so no input, however deeply nested,
/// can overflow the scheduler's stack.
fn argument_in(term: Term<'_>, name: &str, lists: usize) -> NifResult<ArgumentValue> {
    if term.get_type() != TermType::List {
        return scalar(term, name);
    }
    if lists >= MAX_NESTING {
        return Err(bad(format!(
            "argument {name}: lists nest at most {MAX_NESTING} levels, as a catalog's list \
             arguments do"
        )));
    }
    proper_list(
        term,
        &format!("argument {name}: a list argument is a proper list"),
    )?
    .into_iter()
    .map(|element| argument_in(element, name, lists + 1))
    .collect::<NifResult<Vec<ArgumentValue>>>()
    .map(ArgumentValue::List)
}

/// A scalar argument value: an integer, a float or one of `:nan`,
/// `:infinity` and `:neg_infinity`, a boolean, text (a string), bytes
/// (`{:bytes, binary}`), or an instant (`{:time, ns}`).
fn scalar(term: Term<'_>, name: &str) -> NifResult<ArgumentValue> {
    match term.get_type() {
        TermType::Integer => {
            if let Ok(n) = term.decode::<u64>() {
                Ok(ArgumentValue::Uint(n))
            } else if let Ok(n) = term.decode::<i64>() {
                Ok(ArgumentValue::Int(n))
            } else {
                Err(bad(format!(
                    "argument {name}: an integer argument is from -2^63 to 2^64 - 1"
                )))
            }
        }
        TermType::Float => Ok(ArgumentValue::Float(term.decode::<f64>()?)),
        TermType::Atom => {
            let atom = term.decode::<Atom>()?;
            if atom == atoms::true_() {
                Ok(ArgumentValue::Bool(true))
            } else if atom == atoms::false_() {
                Ok(ArgumentValue::Bool(false))
            } else if atom == atoms::nan() {
                Ok(ArgumentValue::Float(QUIET_NAN))
            } else if atom == atoms::infinity() {
                Ok(ArgumentValue::Float(f64::INFINITY))
            } else if atom == atoms::neg_infinity() {
                Ok(ArgumentValue::Float(f64::NEG_INFINITY))
            } else {
                Err(bad(format!(
                    "argument {name}: the only atoms an argument takes are true, false, :nan, \
                     :infinity and :neg_infinity; text and state names are strings"
                )))
            }
        }
        TermType::Binary => text(term).map(ArgumentValue::Text).ok_or_else(|| {
            bad(format!(
                "argument {name}: a string argument is UTF-8 text; bytes are {{:bytes, binary}}"
            ))
        }),
        TermType::Tuple => {
            let elements = get_tuple(term)?;
            match elements.as_slice() {
                [tag, bytes]
                    if tag.decode::<Atom>().ok() == Some(atoms::bytes())
                        && bytes.get_type() == TermType::Binary =>
                {
                    Ok(ArgumentValue::Bytes(
                        bytes.decode::<Binary>()?.as_slice().to_vec(),
                    ))
                }
                [tag, ns] if tag.decode::<Atom>().ok() == Some(atoms::time()) => Ok(
                    ArgumentValue::Time(wide_instant(*ns, &format!("argument {name}'s time"))?),
                ),
                _ => Err(bad(format!(
                    "argument {name}: the only tuples an argument takes are {{:bytes, binary}} \
                     and {{:time, ns}}"
                ))),
            }
        }
        _ => Err(bad(format!(
            "argument {name}: a value is an integer, a float, a boolean, a string, \
             {{:bytes, binary}}, {{:time, ns}} or a list of them"
        ))),
    }
}

/// The deepest a raw value nests, its own level included. Validation nests
/// a packet's structs and arrays of arrays at most `MAX_NESTING` deep
/// (`spec/decoding.md` §5.5), each level at most two raw levels (an
/// array's list, then a record's map; a level of an array of arrays is one
/// list), so no packet's raw value nests deeper than 2 × `MAX_NESTING` + 2;
/// this leaves room.
const DEEPEST: usize = 128;
const _: () = assert!(DEEPEST >= 2 * MAX_NESTING + 2);

/// A proper list of binaries, such as a store's artifacts.
pub(crate) fn binaries<'a>(term: Term<'a>, shape: &str) -> NifResult<Vec<Binary<'a>>> {
    proper_list(term, shape)?
        .into_iter()
        .map(|element| {
            // A bitstring that isn't whole bytes is a binary's type, but
            // not a binary.
            if element.get_type() == TermType::Binary {
                element.decode::<Binary>().map_err(|_| bad(shape))
            } else {
                Err(bad(shape))
            }
        })
        .collect()
}

/// A proper list's elements. Rustler's list decoder panics on an improper
/// list (`[1 | 2]`), so one is refused first, as `shape` says.
pub(crate) fn proper_list<'a>(term: Term<'a>, shape: &str) -> NifResult<Vec<Term<'a>>> {
    if term.list_length().is_err() {
        return Err(bad(shape));
    }
    term.decode::<Vec<Term>>()
}

/// A telemetry request map (`spec/api.md` §2.9).
pub(crate) fn telemetry_request(term: Term<'_>) -> NifResult<TelemetryRequest> {
    const SHAPE: &str = "a telemetry request is a map of :set and :packet (strings) and \
                         :native_id (an integer or a string) and, optionally, :params (a map of \
                         param names, strings, to a value or a list of values), :raw (a map of \
                         entry names, strings, to raw values), and :at and :booted (instants, \
                         or nil)";
    let mut set = None;
    let mut packet = None;
    let mut sender = None;
    let mut params = Vec::new();
    let mut raw = Vec::new();
    let mut at = None;
    let mut booted = None;
    for (key, value) in fields(term, SHAPE)? {
        if key == atoms::set() {
            set = Some(text(value).ok_or_else(|| bad("a telemetry request's :set is a string"))?);
        } else if key == atoms::packet() {
            packet =
                Some(text(value).ok_or_else(|| bad("a telemetry request's :packet is a string"))?);
        } else if key == atoms::native_id() {
            sender = Some(native_id(value)?);
        } else if key == atoms::params() {
            params = params_map(value)?;
        } else if key == atoms::raw() {
            raw = raw_map(value)?;
        } else if key == atoms::at() {
            at = optional_instant(value, "a telemetry request's :at")?;
        } else if key == atoms::booted() {
            booted = optional_instant(value, "a telemetry request's :booted")?;
        } else {
            return Err(bad(SHAPE));
        }
    }
    let (Some(set), Some(packet), Some(sender)) = (set, packet, sender) else {
        return Err(bad(SHAPE));
    };
    let mut request = TelemetryRequest::new(set, packet, sender);
    request.params = params;
    request.raw = raw;
    request.at = at;
    request.booted = booted;
    Ok(request)
}

/// Params' values by name: a value for a param the packet holds once, or a
/// list of them, in record order, for one it holds several times. No value
/// is a list, so a list is always the values.
fn params_map(term: Term<'_>) -> NifResult<Vec<(String, Vec<SampleValue>)>> {
    const SHAPE: &str = "a telemetry request's :params is a map of param names (strings) to a \
                         value, or a list of values for a param the packet holds several times";
    let Some(entries) = MapIterator::new(term) else {
        return Err(bad(SHAPE));
    };
    let mut params = Vec::new();
    for (key, value) in entries {
        let name = text(key).ok_or_else(|| bad(SHAPE))?;
        let values = if value.get_type() == TermType::List {
            proper_list(
                value,
                &format!("param {name}: a param's values are a proper list"),
            )?
            .into_iter()
            .map(|element| {
                if element.get_type() == TermType::List {
                    Err(bad(format!(
                        "param {name}: a param's values are values, not lists"
                    )))
                } else {
                    sample(element, &name)
                }
            })
            .collect::<NifResult<Vec<SampleValue>>>()?
        } else {
            vec![sample(value, &name)?]
        };
        params.push((name, values));
    }
    Ok(params)
}

/// A param's value, in its unit (`spec/api.md` §3.1's sample forms): an
/// integer, a float or one of `:nan`, `:infinity` and `:neg_infinity`, a
/// boolean, text or a state's name (a string), bytes (`{:bytes, binary}`),
/// an instant (`{:time, ns}`), or a vector or quaternion (`%MDL.Vec3{}`,
/// `%MDL.Quat{}`).
fn sample(term: Term<'_>, name: &str) -> NifResult<SampleValue> {
    match term.get_type() {
        TermType::Integer => {
            if let Ok(n) = term.decode::<u64>() {
                Ok(SampleValue::U64(n))
            } else if let Ok(n) = term.decode::<i64>() {
                Ok(SampleValue::I64(n))
            } else {
                Err(bad(format!(
                    "param {name}: an integer value is from -2^63 to 2^64 - 1"
                )))
            }
        }
        TermType::Float => Ok(SampleValue::F64(term.decode::<f64>()?)),
        TermType::Atom => {
            let atom = term.decode::<Atom>()?;
            if atom == atoms::true_() {
                Ok(SampleValue::Bool(true))
            } else if atom == atoms::false_() {
                Ok(SampleValue::Bool(false))
            } else if let Some(x) = non_finite(atom) {
                Ok(SampleValue::F64(x))
            } else {
                Err(bad(format!(
                    "param {name}: the only atoms a value takes are true, false, :nan, \
                     :infinity and :neg_infinity; text and state names are strings"
                )))
            }
        }
        TermType::Binary => text(term).map(SampleValue::Str).ok_or_else(|| {
            bad(format!(
                "param {name}: a string value is UTF-8 text; bytes are {{:bytes, binary}}"
            ))
        }),
        TermType::Tuple => match (bytes(term), time(term)) {
            (Some(bytes), _) => Ok(SampleValue::Bytes(bytes)),
            (_, Some(ns)) => Ok(SampleValue::Time(wide_instant(
                ns,
                &format!("param {name}'s time"),
            )?)),
            _ => Err(bad(format!(
                "param {name}: the only tuples a value takes are {{:bytes, binary}} and \
                 {{:time, ns}}"
            ))),
        },
        TermType::Map => vector(term, name),
        _ => Err(bad(format!(
            "param {name}: a value is an integer, a float, a boolean, a string, \
             {{:bytes, binary}}, {{:time, ns}}, an %MDL.Vec3{{}} or an %MDL.Quat{{}}"
        ))),
    }
}

/// A composite's value: `%MDL.Vec3{}` or `%MDL.Quat{}`, its frame an atom
/// (`:body`) and its components numbers.
fn vector(term: Term<'_>, name: &str) -> NifResult<SampleValue> {
    let refuse = || {
        bad(format!(
            "param {name}: a map value is an %MDL.Vec3{{}} or an %MDL.Quat{{}}, its frame an \
             atom such as :body and its components numbers"
        ))
    };
    let module = term
        .map_get(atoms::struct_())
        .ok()
        .and_then(|module| module.decode::<Atom>().ok())
        .ok_or_else(refuse)?;
    let frame = term
        .map_get(atoms::frame())
        .ok()
        .and_then(frame)
        .ok_or_else(refuse)?;
    let component = |key: Atom| term.map_get(key).ok().and_then(number).ok_or_else(refuse);
    if module == atoms::vec3_module() {
        Ok(SampleValue::Vec3 {
            frame,
            x: component(atoms::x())?,
            y: component(atoms::y())?,
            z: component(atoms::z())?,
        })
    } else if module == atoms::quat_module() {
        Ok(SampleValue::Quat {
            frame,
            w: component(atoms::w())?,
            x: component(atoms::x())?,
            y: component(atoms::y())?,
            z: component(atoms::z())?,
        })
    } else {
        Err(refuse())
    }
}

/// A frame's atom: its IR name in lower case, as `MDL.Vec3` gives it.
fn frame(term: Term<'_>) -> Option<Frame> {
    match term.atom_to_string().ok()?.as_str() {
        "ecef" => Some(Frame::Ecef),
        "eci_j2000" => Some(Frame::EciJ2000),
        "body" => Some(Frame::Body),
        "ned" => Some(Frame::Ned),
        "enu" => Some(Frame::Enu),
        "geodetic" => Some(Frame::Geodetic),
        _ => None,
    }
}

/// A component: a float, an integer from -2^63 to 2^64 - 1 that a
/// binary64 holds exactly, or one of `:nan`, `:infinity` and
/// `:neg_infinity`.
fn number(term: Term<'_>) -> Option<f64> {
    match term.get_type() {
        TermType::Float => term.decode::<f64>().ok(),
        TermType::Integer => {
            let n = match term.decode::<i64>() {
                Ok(n) => i128::from(n),
                Err(_) => i128::from(term.decode::<u64>().ok()?),
            };
            // At most 2^64, so the double converts back exactly.
            let x = n as f64;
            (x as i128 == n).then_some(x)
        }
        TermType::Atom => non_finite(term.decode::<Atom>().ok()?),
        _ => None,
    }
}

fn non_finite(atom: Atom) -> Option<f64> {
    if atom == atoms::nan() {
        Some(QUIET_NAN)
    } else if atom == atoms::infinity() {
        Some(f64::INFINITY)
    } else if atom == atoms::neg_infinity() {
        Some(f64::NEG_INFINITY)
    } else {
        None
    }
}

/// `{:bytes, binary}`'s bytes.
fn bytes(term: Term<'_>) -> Option<Vec<u8>> {
    match get_tuple(term).ok()?.as_slice() {
        [tag, bytes]
            if tag.decode::<Atom>().ok() == Some(atoms::bytes())
                && bytes.get_type() == TermType::Binary =>
        {
            Some(bytes.decode::<Binary>().ok()?.as_slice().to_vec())
        }
        _ => None,
    }
}

/// `{:time, ns}`'s nanoseconds, a term to read as an instant.
fn time(term: Term<'_>) -> Option<Term<'_>> {
    match get_tuple(term).ok()?.as_slice() {
        [tag, ns] if tag.decode::<Atom>().ok() == Some(atoms::time()) => Some(*ns),
        _ => None,
    }
}

/// Raw values by entry name.
fn raw_map(term: Term<'_>) -> NifResult<Vec<(String, RawValue)>> {
    const SHAPE: &str =
        "a telemetry request's :raw is a map of entry names (strings) to raw values";
    let Some(entries) = MapIterator::new(term) else {
        return Err(bad(SHAPE));
    };
    let mut raw = Vec::new();
    for (key, value) in entries {
        let name = text(key).ok_or_else(|| bad(SHAPE))?;
        let value = raw_value(value, &name, 1)?;
        raw.push((name, value));
    }
    Ok(raw)
}

/// An entry's raw value, as decoding's record holds it (`spec/api.md`
/// §3.1): an integer, a float or one of `:nan`, `:infinity` and
/// `:neg_infinity`, a boolean, text (a string), bytes (`{:bytes, binary}`),
/// an array's list of them (`nil` for a JSON array's element with no
/// reading), or a struct's or record's map of them by entry name. `depth`
/// counts its nesting, which stops at `DEEPEST`, so no input overflows the
/// scheduler's stack.
fn raw_value(term: Term<'_>, name: &str, depth: usize) -> NifResult<RawValue> {
    if depth > DEEPEST {
        return Err(bad(format!(
            "raw value {name}: nested deeper than {DEEPEST} levels, as no packet's entries are"
        )));
    }
    match term.get_type() {
        TermType::Integer => term.decode::<i128>().map(RawValue::Integer).map_err(|_| {
            bad(format!(
                "raw value {name}: an integer raw value is from -2^127 to 2^127 - 1"
            ))
        }),
        TermType::Float => Ok(RawValue::Float(term.decode::<f64>()?)),
        TermType::Atom => {
            let atom = term.decode::<Atom>()?;
            if atom == atoms::true_() {
                Ok(RawValue::Bool(true))
            } else if atom == atoms::false_() {
                Ok(RawValue::Bool(false))
            } else if atom == atoms::nil() {
                Ok(RawValue::Null)
            } else if let Some(x) = non_finite(atom) {
                Ok(RawValue::Float(x))
            } else {
                Err(bad(format!(
                    "raw value {name}: the only atoms a raw value takes are true, false, nil, \
                     :nan, :infinity and :neg_infinity; text is a string"
                )))
            }
        }
        TermType::Binary => text(term).map(RawValue::Text).ok_or_else(|| {
            bad(format!(
                "raw value {name}: a string raw value is UTF-8 text; bytes are {{:bytes, binary}}"
            ))
        }),
        TermType::Tuple => bytes(term).map(RawValue::Bytes).ok_or_else(|| {
            bad(format!(
                "raw value {name}: the only tuple a raw value takes is {{:bytes, binary}}"
            ))
        }),
        TermType::List => proper_list(
            term,
            &format!("raw value {name}: an array's raw value is a proper list"),
        )?
        .into_iter()
        .map(|element| raw_value(element, name, depth + 1))
        .collect::<NifResult<Vec<RawValue>>>()
        .map(RawValue::List),
        TermType::Map => {
            let refuse = || {
                bad(format!(
                    "raw value {name}: a struct's or record's raw value is a map of entry names \
                     (strings) to raw values"
                ))
            };
            let entries = MapIterator::new(term).ok_or_else(refuse)?;
            let mut record = Vec::new();
            for (key, value) in entries {
                let entry = text(key).ok_or_else(refuse)?;
                let value = raw_value(value, name, depth + 1)?;
                record.push((entry, value));
            }
            Ok(RawValue::Record(record))
        }
        _ => Err(bad(format!(
            "raw value {name}: a raw value is an integer, a float, a boolean, a string, \
             {{:bytes, binary}}, nil, a list or a map"
        ))),
    }
}

/// An instant MDL can give, or `nil` for none.
fn optional_instant(term: Term<'_>, what: &str) -> NifResult<Option<Timestamp>> {
    if is_nil(term) {
        return Ok(None);
    }
    wide_instant(term, what).map(Some)
}

/// A native id: an integer from -2^63 to 2^64 - 1, or a string.
pub(crate) fn native_id(term: Term<'_>) -> NifResult<NativeId> {
    const SHAPE: &str = "a native id is an integer from -2^63 to 2^64 - 1, or a string";
    match term.get_type() {
        TermType::Integer => {
            if let Ok(n) = term.decode::<u64>() {
                Ok(NativeId::from(n))
            } else if let Ok(n) = term.decode::<i64>() {
                Ok(NativeId::from(n))
            } else {
                Err(bad(SHAPE))
            }
        }
        TermType::Binary => text(term)
            .map(NativeId::from_text)
            .ok_or_else(|| bad(SHAPE)),
        _ => Err(bad(SHAPE)),
    }
}

/// An instant: integer nanoseconds since 1970-01-01T00:00:00Z, within 64
/// bits (years 1677 to 2262), as clocks and links carry ground time.
pub(crate) fn instant(term: Term<'_>, what: &str) -> NifResult<Timestamp> {
    if term.get_type() != TermType::Integer {
        return Err(bad(format!(
            "{what} is an integer: nanoseconds since 1970-01-01T00:00:00Z"
        )));
    }
    term.decode::<i64>()
        .map(Timestamp::from_unix_nanos)
        .map_err(|_| {
            bad(format!(
                "{what} is nanoseconds since 1970-01-01T00:00:00Z within 64 bits \
                 (years 1677 to 2262)"
            ))
        })
}

/// An event time as `%MDL.Decoded{}` holds it (`spec/api.md` §3.1):
/// `{:ground, ns}`, `{:at, ns}` or `{:since_boot, count, unit}`, its
/// instants any MDL gives and its count from 0 to 2^64 - 1; or, as
/// `%MDL.EncodedTelemetry{}` holds one, `{:ground, nil}`.
pub(crate) fn event_time(term: Term<'_>) -> NifResult<EventTime> {
    const SHAPE: &str = "an event time is {:ground, ns}, {:ground, nil}, {:at, ns} or \
                         {:since_boot, count, unit}, with unit one of :s, :ms, :us and :ns";
    let items = get_tuple(term).map_err(|_| bad(SHAPE))?;
    let kind = items
        .first()
        .and_then(|kind| kind.decode::<Atom>().ok())
        .ok_or_else(|| bad(SHAPE))?;
    match items.as_slice() {
        // An encoded packet's ground event time has no time yet.
        [_, time] if kind == atoms::ground() => {
            if !is_nil(*time) {
                wide_instant(*time, "a ground event time's time")?;
            }
            Ok(EventTime::Ground)
        }
        [_, time] if kind == atoms::at() => Ok(EventTime::At(wide_instant(
            *time,
            "an at event time's time",
        )?)),
        [_, count, unit] if kind == atoms::since_boot() => {
            let value = match count.get_type() {
                TermType::Integer => count.decode::<u64>().ok(),
                _ => None,
            }
            .ok_or_else(|| {
                bad("a since_boot event time's count is an integer from 0 to 2^64 - 1")
            })?;
            let unit = match unit.atom_to_string().ok().as_deref() {
                Some("s") => TimeUnit::S,
                Some("ms") => TimeUnit::Ms,
                Some("us") => TimeUnit::Us,
                Some("ns") => TimeUnit::Ns,
                _ => return Err(bad(SHAPE)),
            };
            Ok(EventTime::SinceBoot { value, unit })
        }
        _ => Err(bad(SHAPE)),
    }
}

/// A boot instant, or `nil` for none.
pub(crate) fn booted(term: Term<'_>) -> NifResult<Option<Timestamp>> {
    optional_instant(term, "a boot instant")
}

/// An instant MDL can give: integer nanoseconds since
/// 1970-01-01T00:00:00Z of any size, within years 0001 to 9999.
fn wide_instant(term: Term<'_>, what: &str) -> NifResult<Timestamp> {
    const NANOS: i128 = 1_000_000_000;
    let refuse = || {
        bad(format!(
            "{what} is integer nanoseconds since 1970-01-01T00:00:00Z, within years 0001 to 9999"
        ))
    };
    if term.get_type() != TermType::Integer {
        return Err(refuse());
    }
    let nanos = term.decode::<i128>().map_err(|_| refuse())?;
    let seconds = i64::try_from(nanos.div_euclid(NANOS)).map_err(|_| refuse())?;
    let fraction = u32::try_from(nanos.rem_euclid(NANOS)).map_err(|_| refuse())?;
    Timestamp::new(seconds, fraction).ok_or_else(refuse)
}

/// A map's entries, each key an atom.
fn fields<'a>(term: Term<'a>, shape: &str) -> NifResult<Vec<(Atom, Term<'a>)>> {
    let Some(entries) = MapIterator::new(term) else {
        return Err(bad(shape));
    };
    entries
        .map(|(key, value)| {
            key.decode::<Atom>()
                .map(|key| (key, value))
                .map_err(|_| bad(shape))
        })
        .collect()
}

/// A binary's text, if it's UTF-8.
fn text(term: Term<'_>) -> Option<String> {
    (term.get_type() == TermType::Binary)
        .then(|| term.decode::<String>().ok())
        .flatten()
}

fn is_nil(term: Term<'_>) -> bool {
    term.decode::<Atom>().ok() == Some(atoms::nil())
}

/// `ArgumentError` with `message`, raised from the NIF.
fn bad(message: impl Into<String>) -> Error {
    output::raise(atoms::argument_error(), message)
}
