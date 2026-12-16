//! Meaning: raw values through their conversions, into engineering values
//! and canonical samples.

use crate::convert::time::{NoInstant, TimeForm, instant_of_text};
use crate::convert::{Converted, convert};
use crate::time::Timestamp;
use crate::units::convert_between;
use std::collections::BTreeMap;

use super::{Problem, Record, Value, holds};
use crate::ir::{
    ArrayEntry, Catalog, Composite, Condition, Conversion, Element, Entry, Field, Frame, Packet,
    Param, ParamType, Scalar, ScalarElement, StructType,
};
use crate::validate::rules::integer_value;

/// A canonical value from one decoded message.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Sample<'a> {
    /// The catalog param.
    pub param: &'a str,
    /// The param's value when `quality` is good; otherwise the raw value.
    pub value: SampleValue,
    /// Where the value came from, as a record path (`batt.volts`,
    /// `samples[3]`); for a composite, its members' paths joined by `,`.
    pub path: String,
    /// The value's position in its array, for values from array elements.
    pub index: Option<u64>,
    /// How long after the packet's time the value was taken, for high-rate
    /// blocks: element *i* is *i* × `sample_interval_ms` later.
    pub time_offset_ns: Option<i64>,
    pub quality: Quality,
}

/// A sample or engineering value.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SampleValue {
    F64(f64),
    I64(i64),
    U64(u64),
    Bool(bool),
    Str(String),
    Bytes(Vec<u8>),
    /// An enum param's state name.
    Enum(String),
    /// In the source's frame, which consumers convert to the param's.
    Vec3 {
        frame: Frame,
        x: f64,
        y: f64,
        z: f64,
    },
    /// Scalar first, in the source's frame.
    Quat {
        frame: Frame,
        w: f64,
        x: f64,
        y: f64,
        z: f64,
    },
    /// An instant, from a `time` conversion (IR 2.6).
    Time(Timestamp),
}

/// Whether a value can be trusted, from most to least: qualities compare
/// in that order, and a composite has the quality of its least
/// trustworthy member. A quality added later takes its place in this
/// order, so comparisons keep their meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Quality {
    Good,
    /// An integer that matches none of its states, or a string that isn't
    /// one of the param's states.
    UnknownState,
    /// A raw value outside a table's or spline's points, which it doesn't
    /// extrapolate.
    OutOfCalibration,
    /// A raw value the param's type can't hold (a JSON integer past an
    /// i64 param's range), or one a `time` conversion gives no instant
    /// (outside years 0001 to 9999, or text that isn't RFC 3339).
    OutOfRange,
    /// NaN or an infinity, read or produced by a conversion.
    NonFinite,
    /// A raw value listed as meaning "no reading".
    Invalid,
}

impl Quality {
    pub fn as_str(self) -> &'static str {
        match self {
            Quality::Good => "good",
            Quality::UnknownState => "unknown_state",
            Quality::OutOfCalibration => "out_of_calibration",
            Quality::OutOfRange => "out_of_range",
            Quality::NonFinite => "non_finite",
            Quality::Invalid => "invalid",
        }
    }
}

/// A field's value through its conversion, for any field, mapped or not.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Engineering {
    /// The converted value when `quality` is good; otherwise the raw value.
    /// A field without a conversion has its raw value.
    pub value: SampleValue,
    pub quality: Quality,
}

/// The value decoding gives `param` from `field`'s raw `value`, when it
/// reads good: what a value given for the param must be when the field's
/// raw value is fixed otherwise. The field's `invalid_when`, which reads
/// the other values of its container, is left to whoever has them.
pub(crate) fn good_value(param: &Param, field: &Field, value: &Value<'_>) -> Option<SampleValue> {
    let meaning = ScalarMeaning {
        invalid_when: None,
        ..ScalarMeaning::of_field(field)
    };
    match sample_value(param, meaning, value, &Record::default()) {
        Ok((value, Quality::Good)) => Some(value),
        _ => None,
    }
}

/// The parts of a field or scalar element that give a raw value meaning.
#[derive(Clone, Copy)]
pub(super) struct ScalarMeaning<'a> {
    conversion: Option<&'a Conversion>,
    invalid: &'a [Scalar],
    /// A field's (IR 2.6), read on the record of its packet or struct.
    invalid_when: Option<&'a Condition>,
    /// The unit after conversion.
    unit: Option<&'a str>,
}

impl<'a> ScalarMeaning<'a> {
    fn of_element(element: &'a ScalarElement) -> Self {
        ScalarMeaning {
            conversion: element.conversion.as_ref(),
            invalid: &element.invalid,
            invalid_when: None,
            unit: element.unit.as_deref(),
        }
    }

    fn of_field(field: &'a Field) -> Self {
        ScalarMeaning {
            conversion: field.conversion.as_ref(),
            invalid: &field.invalid,
            invalid_when: field.invalid_when.as_ref(),
            unit: field.unit.as_deref(),
        }
    }

    fn of_entry(entry: &'a Entry) -> Option<Self> {
        match entry {
            Entry::Field(field) => Some(ScalarMeaning::of_field(field)),
            _ => None,
        }
    }
}

/// One scalar of a record, with its definition and where it is.
pub(super) struct Visit<'a, 'v> {
    pub(super) path: String,
    pub(super) index: Option<u64>,
    pub(super) time_offset_ns: Option<i64>,
    pub(super) canonical: Option<&'a str>,
    pub(super) meaning: ScalarMeaning<'a>,
    pub(super) value: &'v Value<'a>,
    /// The record of the packet or struct the scalar is in, or of the one
    /// whose array holds it.
    pub(super) container: &'v Record<'a>,
}

/// Every scalar of `record` (fields, and elements of scalar arrays) at any
/// depth, in record order.
pub(super) fn visit<'a, 'v, E>(
    entries: &'a [Entry],
    record: &'v Record<'a>,
    types: &'a BTreeMap<String, StructType>,
    prefix: &str,
    index: Option<u64>,
    each: &mut dyn FnMut(Visit<'a, 'v>) -> Result<(), E>,
) -> Result<(), E> {
    for (entry_index, name, value) in &record.entries {
        let Some(entry) = entries.get(*entry_index) else {
            continue;
        };
        let path = joined(prefix, name);
        match (entry, value) {
            (Entry::Field(field), value) => each(Visit {
                path,
                index,
                time_offset_ns: None,
                canonical: field.canonical.as_deref(),
                meaning: ScalarMeaning::of_field(field),
                value,
                container: record,
            })?,
            (Entry::Array(array), Value::Array(items)) => {
                let element = &array.element;
                visit_items(array, element, items, record, types, &path, each)?;
            }
            (Entry::Struct(inner_entry), Value::Record(inner)) => {
                if let Some(struct_type) = types.get(&inner_entry.struct_type) {
                    visit(&struct_type.entries, inner, types, &path, index, each)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The scalars of an array's elements, `items`, at `path`: the entry's, or
/// for an array of arrays, an inner array's, whose scalars map the entry's
/// param. A value's index is its position in the innermost array holding
/// it. `container` is the record the array is in.
fn visit_items<'a, 'v, E>(
    array: &'a ArrayEntry,
    element: &'a Element,
    items: &'v [Value<'a>],
    container: &'v Record<'a>,
    types: &'a BTreeMap<String, StructType>,
    path: &str,
    each: &mut dyn FnMut(Visit<'a, 'v>) -> Result<(), E>,
) -> Result<(), E> {
    for (position, item) in items.iter().enumerate() {
        let position = position as u64;
        if *item == Value::Null {
            continue;
        }
        let item_path = format!("{path}[{position}]");
        match element {
            Element::Scalar(element) => each(Visit {
                path: item_path,
                index: Some(position),
                time_offset_ns: array
                    .sample_interval_ms
                    .map(|interval| offset_ns(position, interval)),
                canonical: array.canonical.as_deref(),
                meaning: ScalarMeaning::of_element(element),
                value: item,
                container,
            })?,
            Element::Struct { name } => {
                if let (Value::Record(inner), Some(struct_type)) = (item, types.get(name)) {
                    visit(
                        &struct_type.entries,
                        inner,
                        types,
                        &item_path,
                        Some(position),
                        each,
                    )?;
                }
            }
            Element::Array(inner) => {
                if let Value::Array(inner_items) = item {
                    let element = &inner.element;
                    visit_items(
                        array,
                        element,
                        inner_items,
                        container,
                        types,
                        &item_path,
                        each,
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn joined(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}.{name}")
    }
}

/// Element `position` of a block sampled every `interval_ms`, in whole
/// nanoseconds (rounded to nearest; saturating, though validation keeps
/// intervals finite and positive).
fn offset_ns(position: u64, interval_ms: f64) -> i64 {
    (position as f64 * interval_ms * 1_000_000.0).round() as i64
}

/// A value through its conversion. `container` is the record of the
/// packet or struct its field is in.
pub(super) fn engineering(
    meaning: ScalarMeaning<'_>,
    value: &Value<'_>,
    container: &Record<'_>,
) -> Option<Engineering> {
    let raw = raw_value(value)?;
    // A condition that can't be worked out gives no engineering value;
    // validation keeps it to fields always in the container, so it can.
    if no_reading(meaning, value, container).ok()? {
        return Some(Engineering {
            value: raw,
            quality: Quality::Invalid,
        });
    }
    let (value, quality) = match meaning.conversion {
        None if number(value).is_some_and(|x| !x.is_finite()) => (raw, Quality::NonFinite),
        None => (raw, Quality::Good),
        Some(Conversion::States { states }) => match integer(value).and_then(|n| {
            states
                .iter()
                .find(|state| integer_value(&state.raw) == Some(n))
        }) {
            Some(state) => (SampleValue::Enum(state.name.clone()), Quality::Good),
            None => (raw, Quality::UnknownState),
        },
        Some(conversion @ Conversion::Time { .. }) => match instant(conversion, value)? {
            Ok(at) => (SampleValue::Time(at), Quality::Good),
            Err(quality) => (raw, quality),
        },
        Some(conversion) => {
            let x = number(value)?;
            match convert(conversion, x) {
                Converted::Number(converted) => match numeric_quality(x, converted) {
                    Quality::Good => (SampleValue::F64(converted), Quality::Good),
                    quality => (raw, quality),
                },
                Converted::Outside => (raw, outside_quality(x)),
                Converted::NotNumeric => return None,
            }
        }
    };
    Some(Engineering { value, quality })
}

/// The sample a scalar gives `param`. `container` is the record of the
/// packet or struct its field is in.
pub(super) fn sample_value(
    param: &Param,
    meaning: ScalarMeaning<'_>,
    value: &Value<'_>,
    container: &Record<'_>,
) -> Result<(SampleValue, Quality), Problem> {
    let mismatch = Problem::Layout("a value that doesn't fit its param");
    let raw = raw_value(value).ok_or(mismatch.clone())?;
    if no_reading(meaning, value, container)? {
        return Ok((raw, Quality::Invalid));
    }
    let good = |value: SampleValue| Ok((value, Quality::Good));
    match param.ty {
        ParamType::F64 => {
            let x = number(value).ok_or(mismatch.clone())?;
            let converted = match meaning.conversion.map(|c| convert(c, x)) {
                Some(Converted::Number(converted)) => converted,
                Some(Converted::Outside) => return Ok((raw, outside_quality(x))),
                Some(Converted::NotNumeric) => return Err(mismatch),
                None => x,
            };
            // Into the param's unit, which validation found compatible.
            let converted = convert_between(converted, meaning.unit, param.unit.as_deref())
                .ok_or(Problem::Layout("a unit that converts to its param's"))?;
            match numeric_quality(x, converted) {
                Quality::Good => good(SampleValue::F64(converted)),
                quality => Ok((raw, quality)),
            }
        }
        ParamType::I64 => match value {
            Value::Int(n) => good(SampleValue::I64(*n)),
            Value::Uint(n) => match i64::try_from(*n) {
                Ok(n) => good(SampleValue::I64(n)),
                Err(_) => Ok((raw, Quality::OutOfRange)),
            },
            _ => Err(mismatch),
        },
        ParamType::U64 => match value {
            Value::Uint(n) => good(SampleValue::U64(*n)),
            _ => Err(mismatch),
        },
        ParamType::Bool => match value {
            Value::Bool(b) => good(SampleValue::Bool(*b)),
            Value::Uint(n) => good(SampleValue::Bool(*n != 0)),
            Value::Int(n) => good(SampleValue::Bool(*n != 0)),
            _ => Err(mismatch),
        },
        ParamType::Str | ParamType::Bytes => good(raw),
        ParamType::Enum => {
            let name = match (meaning.conversion, value) {
                (Some(Conversion::States { states }), _) => integer(value).and_then(|n| {
                    states
                        .iter()
                        .find(|state| integer_value(&state.raw) == Some(n))
                        .map(|state| state.name.clone())
                }),
                (None, Value::Str(text)) => Some(text.clone()),
                _ => return Err(mismatch),
            };
            match name {
                Some(name) if param.states.contains(&name) => good(SampleValue::Enum(name)),
                _ => Ok((raw, Quality::UnknownState)),
            }
        }
        ParamType::Time => match meaning.conversion.and_then(|c| instant(c, value)) {
            Some(Ok(at)) => good(SampleValue::Time(at)),
            Some(Err(quality)) => Ok((raw, quality)),
            None => Err(mismatch),
        },
        ParamType::Vec3 | ParamType::Quat => Err(mismatch),
    }
}

/// A raw value through a `time` conversion: its instant, or the quality
/// it has for want of one, `non_finite` for NaN or an infinity and
/// `out_of_range` otherwise. `None` for a value the conversion doesn't
/// read, or a conversion that isn't a valid `time` one, which validation
/// refuses.
fn instant(conversion: &Conversion, value: &Value<'_>) -> Option<Result<Timestamp, Quality>> {
    let read = match (TimeForm::of(conversion)?, value) {
        (TimeForm::Count(count), Value::Uint(n)) => count.instant_of_integer(i128::from(*n)),
        (TimeForm::Count(count), Value::Int(n)) => count.instant_of_integer(i128::from(*n)),
        (TimeForm::Count(count), Value::Float(x)) => count.instant_of_float(*x),
        (TimeForm::Text, Value::Str(text)) => instant_of_text(text),
        _ => return None,
    };
    Some(read.map_err(|no_instant| match no_instant {
        NoInstant::NonFinite => Quality::NonFinite,
        NoInstant::OutOfRange => Quality::OutOfRange,
    }))
}

fn raw_value(value: &Value<'_>) -> Option<SampleValue> {
    Some(match value {
        Value::Uint(n) => SampleValue::U64(*n),
        Value::Int(n) => SampleValue::I64(*n),
        Value::Float(x) => SampleValue::F64(*x),
        Value::Bool(b) => SampleValue::Bool(*b),
        Value::Str(text) => SampleValue::Str(text.clone()),
        Value::Bytes(bytes) => SampleValue::Bytes(bytes.clone()),
        Value::Array(_) | Value::Record(_) | Value::Null => return None,
    })
}

/// A numeric raw value as a double (the nearest one, for integers beyond
/// 2^53).
fn number(value: &Value<'_>) -> Option<f64> {
    match value {
        Value::Uint(n) => Some(*n as f64),
        Value::Int(n) => Some(*n as f64),
        Value::Float(x) => Some(*x),
        _ => None,
    }
}

fn integer(value: &Value<'_>) -> Option<i128> {
    match value {
        Value::Uint(n) => Some(i128::from(*n)),
        Value::Int(n) => Some(i128::from(*n)),
        Value::Bool(b) => Some(i128::from(*b)),
        _ => None,
    }
}

/// Whether a value has no reading (§7.2): it's one of its sentinels, or
/// its field's `invalid_when` holds on `container`, the record of the
/// packet or struct the field is in. Validation keeps the condition to
/// fields that are always in that record.
fn no_reading(
    meaning: ScalarMeaning<'_>,
    value: &Value<'_>,
    container: &Record<'_>,
) -> Result<bool, Problem> {
    if is_sentinel(meaning.invalid, value) {
        return Ok(true);
    }
    match meaning.invalid_when {
        None => Ok(false),
        Some(condition) => holds(condition, &|name: &str| {
            container
                .get(name)
                .ok_or(Problem::Layout("a condition on a field the record holds"))
        }),
    }
}

/// Whether a composite's members, `raws` in its members' order, have no
/// reading together (§7.4): every one matches its value in one of
/// `invalid`, as it would match its own sentinel.
pub(crate) fn no_composite_reading(invalid: &[Vec<Scalar>], raws: &[&Value<'_>]) -> bool {
    invalid.iter().any(|values| {
        values.len() == raws.len()
            && values
                .iter()
                .zip(raws)
                .all(|(value, raw)| is_sentinel(std::slice::from_ref(value), raw))
    })
}

/// Does `value` match one of `invalid`? Integers compare by value, a float
/// with an integer sentinel by numeric value, and strings exactly.
pub(crate) fn is_sentinel(invalid: &[Scalar], value: &Value<'_>) -> bool {
    // The value's type picks the comparison: a string field's sentinel
    // "9999" is the text 9999, not a number.
    invalid.iter().any(|sentinel| match value {
        Value::Str(text) => matches!(sentinel, Scalar::Str(s) if s == text),
        Value::Float(x) => integer_value(sentinel).is_some_and(|n| *x == n as f64),
        _ => integer_value(sentinel).is_some_and(|n| integer(value) == Some(n)),
    })
}

/// The quality of a raw value outside its table's or spline's points:
/// out of calibration, unless it isn't finite, which ranks above.
fn outside_quality(raw: f64) -> Quality {
    if raw.is_finite() {
        Quality::OutOfCalibration
    } else {
        Quality::NonFinite
    }
}

/// `NonFinite` if the raw or converted number is NaN or infinite.
fn numeric_quality(raw: f64, converted: f64) -> Quality {
    if raw.is_finite() && converted.is_finite() {
        Quality::Good
    } else {
        Quality::NonFinite
    }
}

/// A record path, parsed: `cells[2].volts`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Name(String),
    Index(usize),
}

fn parse_path(path: &str) -> Option<Vec<Part>> {
    let mut parts = Vec::new();
    for piece in path.split('.') {
        let (name, rest) = match piece.split_once('[') {
            Some((name, rest)) => (name, Some(rest)),
            None => (piece, None),
        };
        if name.is_empty() {
            return None;
        }
        parts.push(Part::Name(name.to_string()));
        if let Some(rest) = rest {
            // An index per dimension: grid[1][2].
            for digits in rest.strip_suffix(']')?.split("][") {
                let plain = !digits.is_empty()
                    && digits.bytes().all(|b| b.is_ascii_digit())
                    && (digits == "0" || !digits.starts_with('0'));
                if !plain {
                    return None;
                }
                parts.push(Part::Index(digits.parse().ok()?));
            }
        }
    }
    Some(parts)
}

/// The definition a path names, if it's a scalar.
fn meaning_at<'a>(
    parts: &[Part],
    entries: &'a [Entry],
    types: &'a BTreeMap<String, StructType>,
) -> Option<ScalarMeaning<'a>> {
    let (Part::Name(name), rest) = parts.split_first()? else {
        return None;
    };
    let entry = entries
        .iter()
        .find(|entry| entry_name(entry) == Some(name))?;
    match (entry, rest) {
        (Entry::Field(_), []) => ScalarMeaning::of_entry(entry),
        (Entry::Struct(inner), rest) => {
            meaning_at(rest, &types.get(&inner.struct_type)?.entries, types)
        }
        (Entry::Array(array), [Part::Index(_), rest @ ..]) => {
            // An index for each level of an array of arrays.
            let mut element = &array.element;
            let mut rest = rest;
            while let (Element::Array(inner), [Part::Index(_), more @ ..]) = (element, rest) {
                element = &inner.element;
                rest = more;
            }
            match (element, rest) {
                (Element::Scalar(element), []) => Some(ScalarMeaning::of_element(element)),
                (Element::Struct { name }, rest) => {
                    meaning_at(rest, &types.get(name)?.entries, types)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// The value a path names in a record.
fn value_at<'r, 'a>(parts: &[Part], record: &'r Record<'a>) -> Option<&'r Value<'a>> {
    let (Part::Name(name), rest) = parts.split_first()? else {
        return None;
    };
    let mut value = record.get(name)?;
    let mut rest = rest;
    loop {
        match (value, rest) {
            (_, []) => return Some(value),
            (Value::Array(items), [Part::Index(index), more @ ..]) => {
                value = items.get(*index)?;
                rest = more;
            }
            (Value::Record(inner), [Part::Name(_), ..]) => return value_at(rest, inner),
            _ => return None,
        }
    }
}

fn entry_name(entry: &Entry) -> Option<&String> {
    match entry {
        Entry::Field(field) => Some(&field.name),
        Entry::Array(array) => Some(&array.name),
        Entry::Struct(inner) => Some(&inner.name),
        Entry::Checksum(checksum) => Some(&checksum.name),
        Entry::Padding(_) | Entry::Align(_) => None,
    }
}

/// The record of the packet or struct holding what a path names: for
/// `cells[2].volts`, element 2 of `cells`; for `samples[3]`, the packet's.
fn container_at<'r, 'a>(parts: &[Part], record: &'r Record<'a>) -> Option<&'r Record<'a>> {
    let last = parts
        .iter()
        .rposition(|part| matches!(part, Part::Name(_)))?;
    match &parts[..last] {
        [] => Some(record),
        outer => match value_at(outer, record)? {
            Value::Record(inner) => Some(inner),
            _ => None,
        },
    }
}

/// The engineering value at `path` in a decoded packet.
pub(super) fn engineering_at(
    path: &str,
    packet: &Packet,
    types: &BTreeMap<String, StructType>,
    record: &Record<'_>,
) -> Option<Engineering> {
    let parts = parse_path(path)?;
    let meaning = meaning_at(&parts, &packet.entries, types)?;
    let container = container_at(&parts, record)?;
    engineering(meaning, value_at(&parts, record)?, container)
}

/// A composite, ready to evaluate: its members' paths and definitions, and
/// the raw member values that together mean no reading.
#[derive(Debug, Clone)]
pub(super) struct CompiledComposite {
    param: String,
    frame: Frame,
    lineage: String,
    members: Vec<Member>,
    invalid: Vec<Vec<Scalar>>,
}

#[derive(Debug, Clone)]
struct Member {
    parts: Vec<Part>,
    conversion: Option<Conversion>,
    invalid: Vec<Scalar>,
    invalid_when: Option<Condition>,
    unit: Option<String>,
}

impl CompiledComposite {
    /// `None` for a composite whose members don't resolve, which a
    /// validated set doesn't have.
    pub(super) fn compile(
        composite: &Composite,
        packet: &Packet,
        types: &BTreeMap<String, StructType>,
    ) -> Option<CompiledComposite> {
        let members = composite
            .members
            .iter()
            .map(|path| {
                let parts = parse_path(path)?;
                let meaning = meaning_at(&parts, &packet.entries, types)?;
                Some(Member {
                    conversion: meaning.conversion.cloned(),
                    invalid: meaning.invalid.to_vec(),
                    invalid_when: meaning.invalid_when.cloned(),
                    unit: meaning.unit.map(str::to_string),
                    parts,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(CompiledComposite {
            param: composite.canonical.clone(),
            frame: composite.frame,
            lineage: composite.members.join(","),
            members,
            invalid: composite.invalid.clone(),
        })
    }

    /// The composite's sample, or `None` if a member is absent.
    pub(super) fn sample<'a>(
        &'a self,
        catalog: &Catalog,
        record: &Record<'_>,
    ) -> Result<Option<Sample<'a>>, Problem> {
        let mut values = Vec::with_capacity(self.members.len());
        let mut raws = Vec::with_capacity(self.members.len());
        let mut quality = Quality::Good;
        let param_unit = catalog
            .params
            .get(&self.param)
            .and_then(|param| param.unit.as_deref());
        for (index, member) in self.members.iter().enumerate() {
            let Some(value) = value_at(&member.parts, record).filter(|v| **v != Value::Null) else {
                return Ok(None);
            };
            let container = container_at(&member.parts, record)
                .ok_or(Problem::Layout("a composite member in a record"))?;
            let meaning = ScalarMeaning {
                conversion: member.conversion.as_ref(),
                invalid: &member.invalid,
                invalid_when: member.invalid_when.as_ref(),
                unit: member.unit.as_deref(),
            };
            // Geodetic positions are latitude and longitude in degrees,
            // then altitude in the param's unit, as validation checks.
            let target = if self.frame == Frame::Geodetic && index < 2 {
                Some("deg")
            } else {
                param_unit
            };
            let raw =
                number(value).ok_or(Problem::Layout("a composite member that isn't a number"))?;
            let (converted, member_quality) = match meaning.conversion.map(|c| convert(c, raw)) {
                Some(Converted::Number(converted)) => (converted, numeric_quality(raw, converted)),
                Some(Converted::Outside) => (raw, outside_quality(raw)),
                Some(Converted::NotNumeric) => {
                    return Err(Problem::Layout("a composite member with states"));
                }
                None => (raw, numeric_quality(raw, raw)),
            };
            let converted = convert_between(converted, meaning.unit, target)
                .ok_or(Problem::Layout("a unit that converts to its param's"))?;
            let member_quality = if no_reading(meaning, value, container)? {
                Quality::Invalid
            } else if member_quality == Quality::Good {
                numeric_quality(raw, converted)
            } else {
                member_quality
            };
            quality = quality.max(member_quality);
            values.push((raw, converted));
            raws.push(value);
        }
        if no_composite_reading(&self.invalid, &raws) {
            quality = Quality::Invalid;
        }
        // Good composites carry converted members; others, as any value
        // that isn't good, carry raw ones.
        let pick = |(raw, converted): (f64, f64)| {
            if quality == Quality::Good {
                converted
            } else {
                raw
            }
        };
        let picked: Vec<f64> = values.into_iter().map(pick).collect();
        let param_type = catalog.params.get(&self.param).map(|param| param.ty);
        let value = match (param_type, picked.as_slice()) {
            (Some(ParamType::Vec3), [x, y, z]) => SampleValue::Vec3 {
                frame: self.frame,
                x: *x,
                y: *y,
                z: *z,
            },
            (Some(ParamType::Quat), [w, x, y, z]) => SampleValue::Quat {
                frame: self.frame,
                w: *w,
                x: *x,
                y: *y,
                z: *z,
            },
            _ => return Err(Problem::Layout("a composite that doesn't fit its param")),
        };
        Ok(Some(Sample {
            param: &self.param,
            value,
            path: self.lineage.clone(),
            index: None,
            time_offset_ns: None,
            quality,
        }))
    }
}

#[cfg(test)]
mod tests;
