//! Decoding commands: a command payload back into its catalog command and
//! arguments, as `spec/encoding.md` §7 describes. What a simulated asset
//! does with a command it receives, and what command history records.

use std::collections::BTreeMap;

use thiserror::Error;

use super::{DecodeError, Problem, Record, Value};
use crate::bindings::NativeId;
use crate::convert::time::{TimeForm, instant_of_text};
use crate::convert::{Converted, convert};
use std::cmp::Ordering;

use crate::encode::{
    ArgumentProblem, ArgumentValue, CommandRequest, RawValue, allowed, allowed_count, compare,
    default_of, raw_unchecked, unsupported,
};
use crate::ir::{
    Argument, ArrayEntry, CommandPacket, Conversion, Digest, Element, Entry, Field, ListBounds,
    ParamType, RangeEnds, Scalar, ScalarElement, Set, StructType,
};
use crate::message::Message;
use crate::route::FamilySets;
use crate::units::convert_between;
use crate::validate::rules::integer_value;

/// A decoded command.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct DecodedCommand<'a> {
    pub set: &'a Set,
    /// The set artifact's digest.
    pub def_version: &'a Digest,
    pub packet: &'a CommandPacket,
    /// Every argument of the catalog command, in catalog order, in
    /// engineering units. Without those an optional member's absence
    /// defaulted, and with the target, they're a request that encodes to
    /// the same payload ([`request`](Self::request)).
    pub arguments: Vec<(&'a str, ArgumentValue)>,
    /// Arguments that have their defaults because the payload doesn't hold
    /// them: those the set doesn't encode, and those whose optional member
    /// (IR 2.7) is missing.
    pub defaulted: Vec<&'a str>,
    /// The target's native id, for a packet that holds it.
    pub target: Option<NativeId>,
    /// The raw value of each of the packet's link fields (IR 2.4), by the
    /// link value it holds: what the sender's link supplied.
    pub link: BTreeMap<&'a str, RawValue>,
    /// Each field's and checksum's raw value.
    pub record: Record<'a>,
}

impl DecodedCommand<'_> {
    /// The canonical command.
    pub fn command(&self) -> &str {
        &self.packet.canonical
    }

    /// The request these arguments, target and link values make. It
    /// encodes to the same payload (anything past the packet aside) when
    /// each converted field's inverse undoes its conversion, as
    /// `spec/encoding.md` §7.4 says; otherwise to the raw values the
    /// decoded arguments mean. An argument whose optional member is
    /// missing (IR 2.7) is left out, as the request that made the payload
    /// left it out: given, its member would be written.
    pub fn request(&self) -> CommandRequest {
        let mut request = CommandRequest::new(self.set.name.as_str(), self.command());
        for (name, value) in &self.arguments {
            if self.defaulted.contains(name) && self.in_optional_field(name) {
                continue;
            }
            request = request.with_argument(*name, value.clone());
        }
        request.target = self.target.clone();
        for (name, value) in &self.link {
            request = request.with_link(*name, value.clone());
        }
        request
    }

    /// Whether an optional field at the top of the packet holds `argument`.
    fn in_optional_field(&self, argument: &str) -> bool {
        self.packet.entries.iter().any(|entry| {
            matches!(
                entry,
                Entry::Field(field)
                    if field.optional == Some(true) && field.argument.as_deref() == Some(argument)
            )
        })
    }
}

/// Why a command payload can't be decoded.
#[derive(Debug, Clone, PartialEq, Error)]
#[non_exhaustive]
pub enum CommandDecodeError {
    #[error("family {family} has no set {set}")]
    UnknownSet { family: String, set: String },
    #[error("no command packet of set {set} matches the payload")]
    NoPacket { set: String },
    /// The payload can't be read, or an entry of the packet can't be.
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error("command packet {packet}, {field}: it holds {found}, not its constant {expected}")]
    Constant {
        packet: String,
        /// The field's path, as an entry's error names it: its name, or in
        /// a record of an array, `array[index].field`.
        field: String,
        expected: String,
        found: String,
    },
    #[error("command {command}, argument {argument}: {problem}")]
    Argument {
        command: String,
        argument: String,
        problem: ArgumentProblem,
    },
}

impl CommandDecodeError {
    /// The stable error code, as `spec/encoding.md` lists them.
    pub fn code(&self) -> &'static str {
        match self {
            CommandDecodeError::UnknownSet { .. } => "unknown_set",
            CommandDecodeError::NoPacket { .. } => "no_packet",
            CommandDecodeError::Decode(error) => error.code(),
            CommandDecodeError::Constant { .. } => "wrong_constant",
            CommandDecodeError::Argument { problem, .. } => problem.code(),
        }
    }
}

impl FamilySets {
    /// Decodes a command payload with the set the caller names: which of
    /// its command packets the payload is, by their constants and metadata,
    /// then each argument. A value the catalog doesn't allow is refused, as
    /// encoding refuses it.
    pub fn decode_command(
        &self,
        set: &str,
        message: &Message<'_>,
    ) -> Result<DecodedCommand<'_>, CommandDecodeError> {
        let loaded = self
            .loaded(set)
            .ok_or_else(|| CommandDecodeError::UnknownSet {
                family: self.family().name.clone(),
                set: set.to_string(),
            })?;
        let readable = self.readable(message).map_err(DecodeError::from)?;
        let found =
            loaded
                .program
                .decode_command(&loaded.set, &self.family().name, message, &readable)?;
        let (packet, record) = found.ok_or_else(|| CommandDecodeError::NoPacket {
            set: set.to_string(),
        })?;
        check_constants(packet, &loaded.set.types, &record)?;
        let invalid = |reason| {
            CommandDecodeError::Decode(DecodeError::Entry {
                packet: packet.name.clone(),
                path: String::new(),
                problem: Problem::Layout(reason),
            })
        };
        let command = loaded
            .catalog
            .commands
            .get(&packet.canonical)
            .ok_or_else(|| invalid("a command the catalog has"))?;
        let binary = self.order().is_some();
        // Ranges, states and defaults as the packet takes them; names are
        // the catalog's either way.
        let narrowed = packet
            .arguments_of(command)
            .map_err(|_| invalid("argument limits validation accepts"))?;
        let mut arguments = Vec::with_capacity(command.arguments.len());
        let mut defaulted = Vec::new();
        for (listed, argument) in command.arguments.iter().zip(narrowed.iter()) {
            let name = listed.name.as_str();
            let refused = |problem| CommandDecodeError::Argument {
                command: packet.canonical.clone(),
                argument: argument.name.clone(),
                problem: unsupported(problem, listed, argument),
            };
            let value = match encoder(packet, &loaded.set.types, &argument.name) {
                Some(Encoder::Field(field)) => match record.get(&field.name) {
                    Some(raw) => argument_value(field, argument, raw, binary).map_err(refused)?,
                    // An optional member that's missing (IR 2.7) is the
                    // argument left out, which is its default
                    // (`encoding.md` §2.7).
                    None if !binary && field.optional == Some(true) => {
                        defaulted.push(name);
                        default_of(argument)
                            .ok_or_else(|| invalid("a default for an optional field's argument"))?
                            .map_err(refused)?
                    }
                    None => return Err(invalid("a value for every field")),
                },
                Some(Encoder::Elements(array, element)) => {
                    let field = element.as_field(&array.name);
                    let items = elements(&record, array).ok_or_else(|| invalid("an array"))?;
                    let list = argument
                        .list
                        .as_ref()
                        .ok_or_else(|| invalid("a list argument"))?;
                    list_value(list, items, &|raw| {
                        argument_value(&field, argument, raw, binary)
                    })
                    .map_err(refused)?
                }
                Some(Encoder::Records(array, field)) => {
                    let items = elements(&record, array).ok_or_else(|| invalid("an array"))?;
                    let list = argument
                        .list
                        .as_ref()
                        .ok_or_else(|| invalid("a list argument"))?;
                    list_value(list, items, &|item| match item {
                        Value::Record(fields) => {
                            let raw =
                                fields.get(&field.name).ok_or(ArgumentProblem::WrongType {
                                    given: show(item),
                                    expected: "a record with every field",
                                })?;
                            argument_value(field, argument, raw, binary)
                        }
                        _ => Err(ArgumentProblem::WrongType {
                            given: show(item),
                            expected: "a record",
                        }),
                    })
                    .map_err(refused)?
                }
                None => {
                    defaulted.push(name);
                    default_of(argument)
                        .ok_or_else(|| invalid("a default for an argument the set leaves out"))?
                        .map_err(refused)?
                }
            };
            arguments.push((name, value));
        }
        Ok(DecodedCommand {
            set: &loaded.set,
            def_version: &loaded.def_version,
            packet,
            arguments,
            defaulted,
            target: target(packet, &record),
            link: link(packet, &record),
            record,
        })
    }
}

/// What encodes an argument in a packet.
enum Encoder<'p> {
    Field(&'p Field),
    /// An array whose scalar elements are the argument's values: those of
    /// its innermost arrays, for an array of arrays.
    Elements(&'p ArrayEntry, &'p ScalarElement),
    /// An array of records whose field holds the argument's values: the
    /// records of its innermost arrays, for an array of arrays.
    Records(&'p ArrayEntry, &'p Field),
}

/// What encodes an argument, if the packet does.
fn encoder<'p>(
    packet: &'p CommandPacket,
    types: &'p BTreeMap<String, StructType>,
    argument: &str,
) -> Option<Encoder<'p>> {
    let named = |name: &Option<String>| name.as_deref() == Some(argument);
    packet.entries.iter().find_map(|entry| match entry {
        Entry::Field(field) if named(&field.argument) => Some(Encoder::Field(field)),
        Entry::Array(array) => match array.element.innermost() {
            Element::Scalar(element) if named(&array.argument) => {
                Some(Encoder::Elements(array, element))
            }
            Element::Struct { name } => {
                types
                    .get(name)?
                    .entries
                    .iter()
                    .find_map(|entry| match entry {
                        Entry::Field(field) if named(&field.argument) => {
                            Some(Encoder::Records(array, field))
                        }
                        _ => None,
                    })
            }
            // The innermost element is never an array.
            Element::Scalar(_) | Element::Array(_) => None,
        },
        _ => None,
    })
}

/// An array's decoded elements.
fn elements<'r>(record: &'r Record<'_>, array: &ArrayEntry) -> Option<&'r [Value<'r>]> {
    match record.get(&array.name)? {
        Value::Array(items) => Some(items),
        _ => None,
    }
}

/// A list argument from its elements: a length `list` allows, then each
/// element through `one`, or for a list of lists each array as a list that
/// `each` bounds in turn, named by its index when refused.
fn list_value<'v>(
    list: &ListBounds,
    items: &'v [Value<'v>],
    one: &impl Fn(&'v Value<'v>) -> Result<ArgumentValue, ArgumentProblem>,
) -> Result<ArgumentValue, ArgumentProblem> {
    allowed_count(list, items.len())?;
    let mut values = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let value = match (&list.each, item) {
            (Some(each), Value::Array(inner)) => list_value(each, inner, one),
            (Some(_), _) => Err(ArgumentProblem::WrongType {
                given: show(item),
                expected: "an array",
            }),
            (None, _) => one(item),
        };
        values.push(value.map_err(|problem| ArgumentProblem::Item {
            index,
            problem: Box::new(problem),
        })?);
    }
    Ok(ArgumentValue::List(values))
}

/// Every constant field holds its value, those that identified the packet
/// and those that didn't (after a value of varying length, say), and in
/// every record of an array.
fn check_constants(
    packet: &CommandPacket,
    types: &BTreeMap<String, StructType>,
    record: &Record<'_>,
) -> Result<(), CommandDecodeError> {
    let wrong =
        |path: String, found: Option<&Value<'_>>, expected: &Scalar| CommandDecodeError::Constant {
            packet: packet.name.clone(),
            field: path,
            expected: match expected {
                Scalar::Int(n) => n.to_string(),
                Scalar::Str(text) => format!("{text:?}"),
            },
            found: found.map_or_else(|| "nothing".to_string(), show),
        };
    for entry in &packet.entries {
        match entry {
            Entry::Field(field) => {
                if let Some(constant) = &field.value
                    && !holds(record.get(&field.name), constant)
                {
                    return Err(wrong(field.name.clone(), record.get(&field.name), constant));
                }
            }
            Entry::Array(array) => {
                let Element::Struct { name: type_name } = array.element.innermost() else {
                    continue;
                };
                let fields = types.get(type_name).map_or(&[][..], |t| &t.entries);
                let mut records = Vec::new();
                records_of(record.get(&array.name), array.name.clone(), &mut records);
                for (at, values) in records {
                    for entry in fields {
                        if let Entry::Field(field) = entry
                            && let Some(constant) = &field.value
                            && !holds(values.get(&field.name), constant)
                        {
                            // Named by its path, as an entry's error is
                            // (`decoding.md` §9).
                            let path = format!("{at}.{}", field.name);
                            return Err(wrong(path, values.get(&field.name), constant));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Each record a decoded array holds, with its path: `waypoints[1]`, or
/// `grid[0][2]` in an array of arrays.
fn records_of<'r>(
    value: Option<&'r Value<'r>>,
    path: String,
    out: &mut Vec<(String, &'r Record<'r>)>,
) {
    match value {
        Some(Value::Array(items)) => {
            for (index, item) in items.iter().enumerate() {
                records_of(Some(item), format!("{path}[{index}]"), out);
            }
        }
        Some(Value::Record(record)) => out.push((path, record)),
        _ => {}
    }
}

/// A decoded value is a constant's.
fn holds(found: Option<&Value<'_>>, constant: &Scalar) -> bool {
    match (found, constant) {
        (Some(Value::Str(text)), Scalar::Str(expected)) => text == expected,
        (Some(Value::Bytes(bytes)), Scalar::Str(hex)) => {
            crate::text::from_hex(hex).is_some_and(|expected| expected == *bytes)
        }
        (Some(Value::Uint(n)), _) => integer_value(constant) == Some(i128::from(*n)),
        (Some(Value::Int(n)), _) => integer_value(constant) == Some(i128::from(*n)),
        (Some(Value::Bool(b)), _) => integer_value(constant) == Some(i128::from(*b)),
        _ => false,
    }
}

/// An argument from its field's raw value: through the field's conversion,
/// or as it is. A converted f64 argument is in range when its raw value is
/// one encoding writes for some value in range (between what the range's
/// ends encode to), and it's the converted raw value held to the range.
fn argument_value(
    field: &Field,
    argument: &Argument,
    raw: &Value<'_>,
    binary: bool,
) -> Result<ArgumentValue, ArgumentProblem> {
    let wrong = || ArgumentProblem::WrongType {
        given: show(raw),
        expected: "a raw value this field's conversion takes",
    };
    // Before any conversion: NaN and ±infinity are no value, as telemetry
    // ranks non_finite above out_of_calibration.
    if let Value::Float(x) = raw
        && !x.is_finite()
    {
        return Err(ArgumentProblem::NonFinite { given: show(raw) });
    }
    let value = match (&field.conversion, raw) {
        (Some(Conversion::States { states }), Value::Uint(_) | Value::Int(_)) => {
            let n = integer(raw).ok_or_else(wrong)?;
            let state = states
                .iter()
                .find(|state| integer_value(&state.raw) == Some(n))
                .ok_or_else(|| ArgumentProblem::NoState { raw: n.to_string() })?;
            ArgumentValue::Text(state.name.clone())
        }
        (None, _) => unconverted(argument.ty, raw)?,
        (Some(conversion @ Conversion::Time { .. }), _) => {
            let read = match (TimeForm::of(conversion).ok_or_else(wrong)?, raw) {
                (TimeForm::Count(count), Value::Uint(n)) => {
                    count.instant_of_integer(i128::from(*n))
                }
                (TimeForm::Count(count), Value::Int(n)) => count.instant_of_integer(i128::from(*n)),
                (TimeForm::Count(count), Value::Float(x)) => count.instant_of_float(*x),
                (TimeForm::Text, Value::Str(text)) => instant_of_text(text),
                _ => return Err(wrong()),
            };
            // NaN and the infinities were refused above.
            ArgumentValue::Time(read.map_err(|_| ArgumentProblem::OutOfRange {
                given: show(raw),
                range: "an instant in years 0001 to 9999".to_string(),
            })?)
        }
        (Some(conversion), _) => {
            let x = number(raw).ok_or_else(wrong)?;
            match convert(conversion, x) {
                Converted::Number(value) => ArgumentValue::Float(value),
                Converted::Outside => {
                    return Err(ArgumentProblem::OutsideCalibration { raw: show(raw) });
                }
                Converted::NotNumeric => return Err(wrong()),
            }
        }
    };
    if argument.ty != ParamType::F64 {
        allowed(argument, &value)?;
        return Ok(typed(argument.ty, value));
    }
    // From the field's unit into the argument's, which validation found
    // compatible.
    let value = match value {
        ArgumentValue::Float(x) => ArgumentValue::Float(
            convert_between(x, field.unit.as_deref(), argument.unit.as_deref())
                .ok_or_else(wrong)?,
        ),
        other => other,
    };
    let (ArgumentValue::Float(x), Some(_)) = (&value, &argument.range) else {
        // Without a range, any finite value is allowed.
        allowed(argument, &value)?;
        return Ok(value);
    };
    // An end that isn't a number (which validation refuses) refuses every
    // value, as `allowed` checks it.
    let Some(RangeEnds::Numbers(min, max)) = argument.range_ends() else {
        allowed(argument, &value)?;
        return Ok(value);
    };
    if number(raw).is_none_or(|n| !n.is_finite()) {
        return Err(ArgumentProblem::NonFinite { given: show(raw) });
    }
    in_raw_range(field, (min, max), argument.unit.as_deref(), raw, binary)?;
    // Past an end is strictly beyond it by value, so -0.0 at an end of 0
    // stays -0.0 (`f64::max` and `f64::min` may return either zero).
    let held = match (min, max) {
        (Some(min), _) if *x < min => min,
        (_, Some(max)) if *x > max => max,
        _ => *x,
    };
    let value = ArgumentValue::Float(held);
    allowed(argument, &value)?;
    Ok(value)
}

/// A raw value lies between what the range's ends encode to (an open end
/// as ±f64::MAX, which encodes to the field's far side), ends included, in
/// either order. An integer compares with the ends exactly.
fn in_raw_range(
    field: &Field,
    (min, max): (Option<f64>, Option<f64>),
    unit: Option<&str>,
    raw: &Value<'_>,
    binary: bool,
) -> Result<(), ArgumentProblem> {
    let end =
        |bound: Option<f64>, open: f64| raw_unchecked(field, bound.unwrap_or(open), unit, binary);
    let (Some(a), Some(b)) = (end(min, f64::MIN), end(max, f64::MAX)) else {
        return Err(ArgumentProblem::WrongType {
            given: show(raw),
            expected: "a raw value this field's conversion takes",
        });
    };
    let (low, high) = if a <= b { (a, b) } else { (b, a) };
    let inside = match raw {
        Value::Uint(_) | Value::Int(_) => integer(raw).is_some_and(|n| {
            compare(n, low) != Ordering::Less && compare(n, high) != Ordering::Greater
        }),
        Value::Float(x) => low <= *x && *x <= high,
        _ => false,
    };
    if inside {
        return Ok(());
    }
    let integral = matches!(raw, Value::Uint(_) | Value::Int(_));
    let end_text = |x: f64| {
        if integral && x.is_finite() && x.abs() < 1.7e38 {
            (x as i128).to_string()
        } else {
            x.to_string()
        }
    };
    Err(ArgumentProblem::RawOutOfRange {
        raw: show(raw),
        low: end_text(low),
        high: end_text(high),
    })
}

/// A raw value as an argument of this type, with no conversion: an
/// integer as a number for an f64 argument, 0 or 1 as a bool.
fn unconverted(ty: ParamType, raw: &Value<'_>) -> Result<ArgumentValue, ArgumentProblem> {
    let wrong = || ArgumentProblem::WrongType {
        given: show(raw),
        expected: "a raw value this argument's type takes",
    };
    Ok(match (ty, raw) {
        (ParamType::F64, _) => ArgumentValue::Float(number(raw).ok_or_else(wrong)?),
        (ParamType::Bool, Value::Bool(b)) => ArgumentValue::Bool(*b),
        (ParamType::Bool, Value::Uint(_) | Value::Int(_)) => match integer(raw) {
            Some(0) => ArgumentValue::Bool(false),
            Some(1) => ArgumentValue::Bool(true),
            _ => {
                return Err(ArgumentProblem::OutOfRange {
                    given: show(raw),
                    range: "0 or 1 for a bool".to_string(),
                });
            }
        },
        (_, Value::Uint(n)) => ArgumentValue::Uint(*n),
        (_, Value::Int(n)) => ArgumentValue::Int(*n),
        (_, Value::Str(text)) => ArgumentValue::Text(text.clone()),
        (_, Value::Bytes(bytes)) => ArgumentValue::Bytes(bytes.clone()),
        _ => return Err(wrong()),
    })
}

/// An allowed integer as its argument's type, whatever its field's
/// signedness: an i64 argument written into a uint field decodes as an
/// `Int`.
fn typed(ty: ParamType, value: ArgumentValue) -> ArgumentValue {
    match (ty, value) {
        (ParamType::I64, ArgumentValue::Uint(n)) => {
            i64::try_from(n).map_or(ArgumentValue::Uint(n), ArgumentValue::Int)
        }
        (ParamType::U64, ArgumentValue::Int(n)) => {
            u64::try_from(n).map_or(ArgumentValue::Int(n), ArgumentValue::Uint)
        }
        (_, value) => value,
    }
}

/// The target's native id, from the first target field.
fn target(packet: &CommandPacket, record: &Record<'_>) -> Option<NativeId> {
    let field = packet.entries.iter().find_map(|entry| match entry {
        Entry::Field(field) if field.target == Some(true) => Some(field),
        _ => None,
    })?;
    match record.get(&field.name)? {
        Value::Uint(n) => Some(NativeId::from(*n)),
        Value::Int(n) => Some(NativeId::from(*n)),
        Value::Str(text) => Some(NativeId::from_text(text.as_str())),
        _ => None,
    }
}

/// Each link field's raw value, by the link value it holds. Validation
/// puts link fields at the top of a packet, one per link value.
fn link<'a>(packet: &'a CommandPacket, record: &Record<'_>) -> BTreeMap<&'a str, RawValue> {
    packet
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Field(Field {
                name,
                link: Some(link),
                ..
            }) => {
                let raw = match record.get(name)? {
                    Value::Uint(n) => RawValue::Integer(i128::from(*n)),
                    Value::Int(n) => RawValue::Integer(i128::from(*n)),
                    Value::Float(x) => RawValue::Float(*x),
                    Value::Bool(b) => RawValue::Bool(*b),
                    Value::Str(text) => RawValue::Text(text.clone()),
                    Value::Bytes(bytes) => RawValue::Bytes(bytes.clone()),
                    _ => return None,
                };
                Some((link.as_str(), raw))
            }
            _ => None,
        })
        .collect()
}

fn integer(raw: &Value<'_>) -> Option<i128> {
    match raw {
        Value::Uint(n) => Some(i128::from(*n)),
        Value::Int(n) => Some(i128::from(*n)),
        _ => None,
    }
}

/// A raw number as a double; integers become the nearest double.
fn number(raw: &Value<'_>) -> Option<f64> {
    match raw {
        Value::Uint(n) => Some(*n as f64),
        Value::Int(n) => Some(*n as f64),
        Value::Float(x) => Some(*x),
        _ => None,
    }
}

fn show(raw: &Value<'_>) -> String {
    match raw {
        Value::Uint(n) => n.to_string(),
        Value::Int(n) => n.to_string(),
        Value::Float(x) => x.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Str(text) => format!("{text:?}"),
        Value::Bytes(bytes) => format!("{} bytes", bytes.len()),
        // A JSON payload's null where a value goes, which is no value.
        Value::Null => "null".to_string(),
        Value::Array(_) | Value::Record(_) => "a composite value".to_string(),
    }
}
