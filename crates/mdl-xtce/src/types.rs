//! Parameter and argument types: what a field reads or writes, and what
//! its catalog param or argument holds.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use mdl::source::Span;
use mdl::validate::MAX_NESTING;
use serde_json::{Value, json};

use crate::ancillary::{self, Mark};
use crate::calibration::{
    Empty, Holds, SAFE, ToRaw, argument_calibration, engineering_range, worked_out,
};
use crate::out::{List, Object, integer_json};
use crate::report::Report;
use crate::space::{ARGUMENT_TYPES, Kind, Tree};
use crate::time::{self, AbsoluteTime, Counted, Reading, Step};
use crate::units::{Ucum, ucum};
use crate::xml::{self, Attr, El, Expect};
use crate::{Code, Departure};

/// Whether a type is a parameter's or an argument's. Both read the same
/// encodings; a parameter type's alarms are its params' limits, and an
/// argument type's valid range and initial value are its argument's range
/// and default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Role {
    Parameter,
    Argument,
}

impl Role {
    /// The kind of type a type of this role refers to.
    fn kind(self) -> Kind {
        match self {
            Role::Parameter => Kind::ParameterType,
            Role::Argument => Kind::ArgumentType,
        }
    }

    fn of(el: &El<'_>) -> Role {
        if ARGUMENT_TYPES.contains(&el.name()) {
            Role::Argument
        } else {
            Role::Parameter
        }
    }
}

/// What a parameter of a type is: one value, an aggregate's members (with
/// what a parameter type's MDL ancillary data says of them, §4.1), or an
/// array of elements.
#[derive(Clone)]
pub(crate) enum Shape<'d> {
    Scalar(Box<Scalar<'d>>),
    Aggregate(Vec<Member<'d>>, Mark),
    Array(Box<ArrayShape<'d>>),
}

/// An array type: its elements, and how many there are.
#[derive(Clone)]
pub(crate) struct ArrayShape<'d> {
    pub(crate) el: El<'d>,
    pub(crate) element: Shape<'d>,
    /// Its first dimension's count; `None` for an XTCE 1.1 array, whose
    /// container entry gives its size.
    pub(crate) count: Option<Count<'d>>,
    /// The counts of its other dimensions, in the document's order. The
    /// last dimension cycles fastest, so each is an array inside the one
    /// before it.
    pub(crate) inner: Vec<Count<'d>>,
    /// How many dimensions it has: its DimensionList's, or an XTCE 1.1
    /// array's numberOfDimensions, which its entry's DimensionList gives.
    pub(crate) dimensions: usize,
    /// What a parameter type's MDL ancillary data says of it (§4.1).
    pub(crate) mark: Mark,
}

/// How many elements an array has.
#[derive(Clone)]
pub(crate) enum Count<'d> {
    /// A fixed count, and the index XTCE numbers its first element with,
    /// which `MDL.members` names elements by (§4.1).
    Fixed { count: u32, start: i64, span: Span },
    /// From a dimension whose ending index another parameter gives.
    Counted { dynamic: Dynamic<'d>, start: i64 },
}

/// A value's length, before the fields around it are known.
#[derive(Clone)]
pub(crate) enum Length<'d> {
    /// As the IR writes it: fixed, terminated, a fixed buffer with a
    /// terminator or a size tag inside.
    Written(Value, Span),
    /// A buffer of a size in bits another parameter gives, and what it
    /// holds beside the value.
    Counted(Dynamic<'d>, Inside),
    /// A Pascal string: a size tag of this many bits, in the encoding's
    /// byte order, then that many bytes.
    Leading {
        bits: u32,
        order: Option<(Order, Span)>,
        span: Span,
    },
}

/// What a buffer a size gives holds beside its value: nothing, a
/// terminator after it, or a size tag of this many bits before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Inside {
    Value,
    Terminator(u8),
    Tag(u32),
}

impl Inside {
    /// Adds what's inside to a length as the IR writes it.
    pub(crate) fn add_to(self, length: &mut Value) {
        let Some(object) = length.as_object_mut() else {
            return;
        };
        match self {
            Inside::Value => {}
            Inside::Terminator(byte) => {
                object.insert("terminator".to_string(), json!(byte));
            }
            Inside::Tag(bits) => {
                object.insert("leading_size_bits".to_string(), json!(bits));
            }
        }
    }
}

/// XTCE's DynamicValue: another parameter's value, times `slope`, plus
/// `intercept`. The reference is resolved where the value is used, since
/// only the container around it says whether that parameter is there.
#[derive(Debug, Clone)]
pub(crate) struct Dynamic<'d> {
    /// The SpaceSystem the reference is made from.
    pub(crate) space: usize,
    pub(crate) reference: &'d str,
    pub(crate) span: Span,
    pub(crate) calibrated: bool,
    pub(crate) slope: i64,
    pub(crate) intercept: i64,
    /// Whether it reads an argument (`ArgumentInstanceRef`), as a command's
    /// sizes do, not a parameter.
    pub(crate) argument: bool,
}

impl Dynamic<'_> {
    /// A size in bits as MDL's `raw × multiply + add` bytes.
    pub(crate) fn bytes(&self) -> Result<(u32, i64), String> {
        if self.slope % 8 != 0 || self.intercept % 8 != 0 {
            return Err(format!(
                "a size of {} × {} + {} bits isn't whole bytes for every value, and MDL's lengths \
                 are bytes",
                self.reference, self.slope, self.intercept
            ));
        }
        linear(self.slope / 8, self.intercept / 8)
    }

    /// A count of elements from an ending index, the first index being
    /// `start`: `raw × slope + intercept − start + 1`.
    pub(crate) fn count(&self, start: i64) -> Result<(u32, i64), String> {
        let add = self
            .intercept
            .checked_sub(start)
            .and_then(|n| n.checked_add(1))
            .ok_or_else(|| "a count out of range".to_string())?;
        linear(self.slope, add)
    }
}

fn linear(multiply: i64, add: i64) -> Result<(u32, i64), String> {
    match u32::try_from(multiply) {
        Ok(multiply) if multiply > 0 => Ok((multiply, add)),
        _ => Err(format!(
            "a slope of {multiply} isn't supported: MDL takes a size from a field times a \
             positive whole number"
        )),
    }
}

#[derive(Clone)]
pub(crate) struct Member<'d> {
    pub(crate) name: &'d str,
    pub(crate) description: Option<(String, Span)>,
    pub(crate) shape: Shape<'d>,
    /// An argument type's member's initial value, as XTCE writes it.
    pub(crate) initial: Option<(&'d str, Span)>,
    /// What the aggregate argument type's own initial value (XTCE 1.3, a
    /// JSON object of its members) gives this member, as XTCE would write
    /// it: a member's own initial value takes precedence.
    pub(crate) from_type: Option<(String, Span)>,
}

impl Scalar<'_> {
    /// How many bytes a bytes field holds, where it holds a fixed number
    /// with no terminator or size tag: the bytes fields whose values an
    /// identify key or a constant names (`decoding.md` §4).
    pub(crate) fn bytes_length(&self) -> Option<u32> {
        let Some(Length::Written(length, _)) = &self.length else {
            return None;
        };
        let plain = self.ty.0 == "bytes"
            && length["kind"] == "fixed"
            && length.get("terminator").is_none()
            && length.get("leading_size_bits").is_none();
        length["bytes"]
            .as_u64()
            .filter(|_| plain)
            .and_then(|bytes| u32::try_from(bytes).ok())
    }
}

/// A JSON value as XTCE writes an initial value: a string's text, or any
/// other value's JSON (a number, a boolean, an aggregate's object).
pub(crate) fn json_text(value: &Value) -> Cow<'_, str> {
    match value {
        Value::String(text) => Cow::Borrowed(text),
        other => Cow::Owned(other.to_string()),
    }
}

/// One value: how a field reads it, and what its param holds.
#[derive(Clone)]
pub(crate) struct Scalar<'d> {
    /// The type element.
    pub(crate) el: El<'d>,
    /// The field's type: `uint`, `int`, `float`, `bool`, `string` or
    /// `bytes`, and the encoding it comes from.
    pub(crate) ty: (&'static str, Span),
    pub(crate) size_bits: Option<(u32, Span)>,
    /// The encoding's byte order, for numbers wider than a byte.
    pub(crate) order: Option<(Order, Span)>,
    /// An `int` that isn't two's complement: `sign_magnitude` or
    /// `ones_complement`, as MDL's `signed` spells it.
    pub(crate) signed: Option<(&'static str, Span)>,
    pub(crate) length: Option<Length<'d>>,
    pub(crate) text: Option<(&'static str, Span)>,
    pub(crate) conversion: Option<Object>,
    /// An argument's conversion from engineering to raw, where its
    /// conversion doesn't invert exactly.
    pub(crate) inverse: Option<Object>,
    pub(crate) unit: Option<(String, Span)>,
    /// The param's type: `u64`, `i64`, `f64`, `bool`, `str`, `bytes`,
    /// `enum` or `time`.
    pub(crate) param: &'static str,
    pub(crate) states: Vec<(String, Span)>,
    /// How a comparison's engineering value becomes a raw value.
    pub(crate) raw: Raw,
    /// A number type's alarm ranges, as the param's limits.
    pub(crate) limits: Option<Limits>,
    /// A number argument type's valid range, as the argument's range.
    pub(crate) range: Option<ArgumentRange>,
    /// The ends of `range` the type's valid range states, without those
    /// worked out from the encoding: what a referring import writes as a
    /// packet's own limits, the encoding's capacity being checked anyway.
    pub(crate) stated: Option<ArgumentRange>,
    /// An argument type's initial value, as XTCE writes it.
    pub(crate) initial: Option<(&'d str, Span)>,
    /// An absolute time type's: what its count means, which is then
    /// `conversion`, and how a set's event time reads it. Where no
    /// conversion says what it means, its fields hold the raw count and map
    /// to no param.
    pub(crate) time: Option<Box<AbsoluteTime>>,
    /// The ErrorDetectCorrect in its integer encoding: where XTCE 1.0 to
    /// 1.2 write a check the value holds (1.3 deprecates it for a
    /// container's). The packets holding the value make it a checksum.
    pub(crate) check: Option<El<'d>>,
    /// Its context calibrators, until the parameter that has the type is
    /// known: then they're its `conversion`.
    pub(crate) contexts: Option<Contexts<'d>>,
}

/// A float parameter type's context calibrators, which choose a calibrator
/// by a condition.
#[derive(Clone)]
pub(crate) struct Contexts<'d> {
    /// The type's SpaceSystem, which references in them are made from.
    pub(crate) space: usize,
    /// The ContextCalibratorList.
    pub(crate) list: El<'d>,
    /// The DefaultCalibrator beside it.
    pub(crate) default: Option<Calibrator>,
}

/// A number argument type's range: a float type's, its ends doubles, or
/// an integer type's, its ends integers exactly, which MDL writes as
/// decimal strings past ±(2^53 - 1).
#[derive(Debug, Clone)]
pub(crate) enum ArgumentRange {
    Number(ValidRange),
    Integer(ValidRange<i128>),
}

/// A valid range as MDL's: inclusive ends, each with where it came from.
#[derive(Debug, Clone)]
pub(crate) struct ValidRange<T = f64> {
    pub(crate) min: Option<(T, Span)>,
    pub(crate) max: Option<(T, Span)>,
    /// Where `validRangeAppliesToCalibrated="false"` says the range is on
    /// raw values.
    pub(crate) raw: Option<Span>,
}

/// A DefaultCalibrator, or a ContextCalibrator's Calibrator, as XTCE
/// writes it.
#[derive(Clone)]
pub(crate) struct Calibrator {
    /// The calibrator's element.
    pub(crate) span: Span,
    pub(crate) calibration: Calibration,
}

#[derive(Clone)]
pub(crate) enum Calibration {
    /// Coefficients by exponent, with no zero highest term past the first.
    Polynomial { coefficients: Vec<f64>, span: Span },
    Spline {
        points: Vec<SplinePoint>,
        order: (i64, Span),
        /// Where `extrapolate="true"` is.
        extrapolate: Option<Span>,
        span: Span,
    },
}

#[derive(Clone)]
pub(crate) struct SplinePoint {
    pub(crate) raw: (f64, Span),
    pub(crate) calibrated: (f64, Span),
    pub(crate) span: Span,
}

impl Calibrator {
    /// As a parameter's conversion, raw to engineering. A spline of order 0
    /// is a step table, of order 1 a linear one.
    pub(crate) fn conversion(&self) -> Object {
        match &self.calibration {
            Calibration::Polynomial { coefficients, span } => {
                let mut conversion = Object::at(*span);
                match coefficients.as_slice() {
                    [offset] => {
                        conversion.put("kind", "linear", None);
                        conversion.put("scale", 0.0, None);
                        conversion.put("offset", *offset, None);
                    }
                    [offset, scale] => {
                        conversion.put("kind", "linear", None);
                        conversion.put("scale", *scale, None);
                        conversion.put("offset", *offset, None);
                    }
                    _ => {
                        conversion.put("kind", "poly", None);
                        conversion.put("coefficients", coefficients.clone(), None);
                    }
                }
                conversion
            }
            Calibration::Spline {
                points,
                order,
                extrapolate,
                span,
            } => {
                let mut list = List::default();
                for point in points {
                    let mut object = Object::at(point.span);
                    object.put("raw", point.raw.0, Some(point.raw.1));
                    object.put("value", point.calibrated.0, Some(point.calibrated.1));
                    list.push_object(object);
                }
                let mut conversion = Object::at(*span);
                conversion.put("kind", "table", None);
                conversion.put_list("points", list);
                if order.0 == 0 {
                    conversion.put("interpolation", "step", Some(order.1));
                }
                if let Some(at) = extrapolate {
                    conversion.put("extrapolate", true, Some(*at));
                }
                conversion
            }
        }
    }
}

/// Alarm ranges as MDL's limits, each with where it came from.
#[derive(Debug, Clone)]
pub(crate) struct Limits {
    pub(crate) span: Span,
    pub(crate) red_low: Option<(f64, Span)>,
    pub(crate) yellow_low: Option<(f64, Span)>,
    pub(crate) yellow_high: Option<(f64, Span)>,
    pub(crate) red_high: Option<(f64, Span)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Order {
    Big,
    Little,
}

impl Order {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Order::Big => "big",
            Order::Little => "little",
        }
    }
}

/// Engineering values a comparison may name, as raw values.
#[derive(Debug, Clone)]
pub(crate) enum Raw {
    /// Integers whose engineering value is the raw value.
    Integer,
    /// An enumeration's labels for its raw values; a label may stand for
    /// several.
    Labels(Vec<(String, i64)>),
    /// A boolean's labels for true and false: false is a raw 0, and true
    /// any other value.
    Boolean { one: String, zero: String },
    /// Engineering values that aren't raw values: calibrated, floats,
    /// strings, bytes.
    Other,
}

/// The raw values a compared value stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Wanted {
    One(i128),
    /// An enumeration label on several raw values.
    Any(Vec<i128>),
    /// A boolean's true, wider than one bit.
    NonZero,
}

/// The raw values a comparison of a field of type `ty` means: the
/// engineering value `value` when `calibrated`, else the raw value.
pub(crate) fn raw_value(
    ty: &str,
    raw: &Raw,
    value: &str,
    calibrated: bool,
) -> Result<Wanted, String> {
    let integer_field = matches!(ty, "uint" | "int" | "bool");
    // A field's values run from -2^63 (an int64's) to 2^64 - 1 (a
    // uint64's), so an i64 doesn't hold every one; one past them is no
    // field's.
    let integer = || match parse_integer(value) {
        Some(n) if (i128::from(i64::MIN)..=i128::from(u64::MAX)).contains(&n) => Ok(Wanted::One(n)),
        Some(_) => Err(format!(
            "{value} is outside -2^63 to 2^64 - 1, the values a 64-bit field holds"
        )),
        None => Err(format!("{value:?} isn't an integer")),
    };
    if !calibrated {
        return if integer_field {
            integer()
        } else {
            Err(format!(
                "it compares a raw {ty} value, and MDL compares only integers"
            ))
        };
    }
    match raw {
        Raw::Integer => integer(),
        Raw::Labels(labels) => {
            let raws: Vec<i128> = labels
                .iter()
                .filter(|(label, _)| label == value)
                .map(|(_, raw)| i128::from(*raw))
                .collect();
            match raws.as_slice() {
                [] => {
                    let mut known: Vec<&str> = Vec::new();
                    for (label, _) in labels {
                        if !known.contains(&label.as_str()) {
                            known.push(label);
                        }
                    }
                    Err(format!(
                        "{value:?} isn't one of its values ({})",
                        known.join(", ")
                    ))
                }
                [one] => Ok(Wanted::One(*one)),
                _ => Ok(Wanted::Any(raws)),
            }
        }
        Raw::Boolean { one, zero } => {
            if value == one || value == "true" {
                Ok(if ty == "bool" {
                    Wanted::One(1)
                } else {
                    Wanted::NonZero
                })
            } else if value == zero || value == "false" {
                Ok(Wanted::One(0))
            } else {
                Err(format!(
                    "{value:?} isn't one of its values ({one}, {zero}, true, false)"
                ))
            }
        }
        Raw::Other => Err(
            "it compares an engineering value that isn't a raw value (calibrated, a float or \
                 text), and MDL compares raw values"
                .to_string(),
        ),
    }
}

/// Hexadecimal digits as bytes, either case, an odd count read with a
/// leading 0, as Yamcs reads them. `None` for anything else.
pub(crate) fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    let digits = text.trim();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let padded = if digits.len() % 2 == 1 {
        format!("0{digits}")
    } else {
        digits.to_string()
    };
    (0..padded.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&padded[i..i + 2], 16).ok())
        .collect()
}

/// Bytes as lowercase hex, two digits a byte, as an identify key or a
/// constant writes them.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A decimal integer, or `0x` hexadecimal, with a sign only before the
/// `0x`.
fn parse_integer(text: &str) -> Option<i128> {
    let text = text.trim();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    // `from_str_radix` and `parse` take a sign of their own, which a value
    // doesn't have after its `0x` or its own sign.
    let (digits, radix) = match digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        Some(hex) => (hex, 16),
        None => (digits, 10),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let magnitude = i128::from_str_radix(digits, radix).ok()?;
    if negative {
        magnitude.checked_neg()
    } else {
        Some(magnitude)
    }
}

/// A type: whose it is, its SpaceSystem and its name.
type TypeKey<'d> = (Role, usize, &'d str);

/// Shapes of the types used so far, each worked out once.
#[derive(Default)]
pub(crate) struct Types<'d> {
    shapes: BTreeMap<TypeKey<'d>, Option<Shape<'d>>>,
    /// Aggregates being worked out, to catch one that contains itself.
    open: BTreeSet<TypeKey<'d>>,
}

/// Children every type may have that don't change decoded values.
const DESCRIBED: &[&str] = &[
    "shortDescription",
    "LongDescription",
    "AliasSet",
    "AncillaryDataSet",
];

const ENCODINGS: &[&str] = &[
    "IntegerDataEncoding",
    "FloatDataEncoding",
    "StringDataEncoding",
    "BinaryDataEncoding",
];

impl<'d> Types<'d> {
    /// The shape of the type `el`, defined in SpaceSystem `space`. Its
    /// problems are reported the first time it's asked for.
    pub(crate) fn shape(
        &mut self,
        tree: &Tree<'d>,
        space: usize,
        el: El<'d>,
        report: &mut Report,
    ) -> Option<Shape<'d>> {
        let key = (Role::of(&el), space, el.item_name().unwrap_or_default());
        if let Some(shape) = self.shapes.get(&key) {
            return shape.clone();
        }
        // Only aggregates and arrays contain types, so only they can nest
        // or loop.
        let container = matches!(
            el.name(),
            "AggregateParameterType"
                | "ArrayParameterType"
                | "AggregateArgumentType"
                | "ArrayArgumentType"
        );
        if container {
            if self.open.contains(&key) {
                report.error(
                    Code::Invalid,
                    el.span(),
                    format!("type {} contains itself", key.2),
                );
                return None;
            }
            if self.open.len() >= MAX_NESTING {
                report.error(
                    Code::Unsupported,
                    el.span(),
                    format!(
                        "aggregates and arrays nested more than {MAX_NESTING} deep aren't \
                         supported: MDL bounds nesting there, as for structs"
                    ),
                );
                return None;
            }
            self.open.insert(key);
        }
        let shape = self.convert(tree, space, el, report);
        if container {
            self.open.remove(&key);
        }
        self.shapes.insert(key, shape.clone());
        shape
    }

    fn convert(
        &mut self,
        tree: &Tree<'d>,
        space: usize,
        el: El<'d>,
        report: &mut Report,
    ) -> Option<Shape<'d>> {
        if let Some(base) = el.attr("baseType") {
            report.error(
                Code::Unsupported,
                base.span,
                "type inheritance (baseType) isn't supported; write the type out whole",
            );
            return None;
        }
        let role = Role::of(&el);
        let scalar = match el.name() {
            "IntegerParameterType" | "IntegerArgumentType" => integer(el, role, report),
            "FloatParameterType" | "FloatArgumentType" => float(el, space, role, report),
            "EnumeratedParameterType" | "EnumeratedArgumentType" => enumerated(el, role, report),
            "BooleanParameterType" | "BooleanArgumentType" => boolean(el, role, report),
            "StringParameterType" | "StringArgumentType" => string(el, space, role, report),
            "BinaryParameterType" | "BinaryArgumentType" => binary(el, space, role, report),
            "AggregateParameterType" | "AggregateArgumentType" => {
                return self.aggregate(tree, space, el, report);
            }
            "ArrayParameterType" | "ArrayArgumentType" => {
                return self.array(tree, space, el, report);
            }
            "AbsoluteTimeParameterType" | "AbsoluteTimeArgumentType" => {
                absolute_time(el, role, report)
            }
            "RelativeTimeParameterType"
            | "RelativeTimeArgumentType"
            | "RelativeTimeAgumentType" => relative_time(el, role, report),
            other => {
                report.error(
                    Code::Invalid,
                    el.span(),
                    format!("{other} isn't a parameter type"),
                );
                None
            }
        };
        scalar.map(|scalar| Shape::Scalar(Box::new(scalar)))
    }

    fn array(
        &mut self,
        tree: &Tree<'d>,
        space: usize,
        el: El<'d>,
        report: &mut Report,
    ) -> Option<Shape<'d>> {
        let role = Role::of(&el);
        let mut attrs = vec!["name", "arrayTypeRef", "numberOfDimensions"];
        let mut children = vec!["DimensionList"];
        let mut ignored = DESCRIBED.to_vec();
        // A parameter type's MDL ancillary data can make it a composite
        // (§4.1); an argument type's is left out.
        match role {
            Role::Parameter => {
                ignored.retain(|name| *name != "AncillaryDataSet");
                children.push("AncillaryDataSet");
                ignored.push("initialValue");
            }
            Role::Argument => attrs.push("initialValue"),
        }
        el.check(
            &Expect {
                attrs: &attrs,
                children: &children,
                ignored: &ignored,
                text: false,
            },
            report,
        );
        let mark = match role {
            Role::Parameter => ancillary::mark(el, report),
            Role::Argument => ancillary::NO_MARK,
        };
        let type_ref = el.required("arrayTypeRef", report)?;
        let element = match tree.resolve(space, type_ref.value, role.kind()) {
            Ok(found) => self.shape(tree, found.space, found.el, report)?,
            Err(unresolved) => {
                report.error(unresolved.code, type_ref.span, unresolved.message);
                return None;
            }
        };
        let (count, inner, dimensions) = match el.child("DimensionList") {
            Some(list) => {
                let mut counts = dimensions(list, space, report)?.into_iter();
                let first = counts.next();
                let inner: Vec<Count<'d>> = counts.collect();
                let dimensions = inner.len() + 1;
                (first, inner, dimensions)
            }
            // XTCE 1.1: the container entry gives the size.
            None => {
                let dimensions = match el.attr("numberOfDimensions") {
                    Some(attr) => match usize::try_from(xml::long(attr, report)?) {
                        Ok(n) if n >= 1 => n,
                        _ => {
                            report.error(
                                Code::Invalid,
                                attr.span,
                                "an array has at least one dimension",
                            );
                            return None;
                        }
                    },
                    None => 1,
                };
                (None, Vec::new(), dimensions)
            }
        };
        // An array of arrays nests in the IR a level for each dimension
        // after the first, as deep as MDL nests anything.
        let levels = dimensions + element_dimensions(&element);
        if levels > MAX_NESTING + 1 {
            report.error(
                Code::Unsupported,
                el.span(),
                format!(
                    "an array of {levels} dimensions, its elements' included, isn't supported: \
                     MDL nests arrays of arrays at most {MAX_NESTING} deep, so an array has at \
                     most {} dimensions",
                    MAX_NESTING + 1
                ),
            );
            return None;
        }
        Some(Shape::Array(Box::new(ArrayShape {
            el,
            element,
            count,
            inner,
            dimensions,
            mark,
        })))
    }

    fn aggregate(
        &mut self,
        tree: &Tree<'d>,
        space: usize,
        el: El<'d>,
        report: &mut Report,
    ) -> Option<Shape<'d>> {
        let role = Role::of(&el);
        let mut attrs = vec!["name"];
        let mut children = vec!["MemberList"];
        let mut ignored = DESCRIBED.to_vec();
        // A parameter type's MDL ancillary data can make it a composite
        // (§4.1); an argument type's is left out, as commands have no
        // vectors.
        match role {
            Role::Parameter => {
                ignored.retain(|name| *name != "AncillaryDataSet");
                children.push("AncillaryDataSet");
                ignored.push("initialValue");
            }
            Role::Argument => attrs.push("initialValue"),
        }
        el.check(
            &Expect {
                attrs: &attrs,
                children: &children,
                ignored: &ignored,
                text: false,
            },
            report,
        );
        let mark = match role {
            Role::Parameter => ancillary::mark(el, report),
            Role::Argument => ancillary::NO_MARK,
        };
        // XTCE 1.3 gives an aggregate argument type an initial value, a
        // JSON object of its members; before it, Yamcs reads none, so MDL
        // doesn't either.
        let type_initial = match (role, el.attr("initialValue")) {
            (Role::Argument, Some(initial)) if el.in_1_3() => {
                match serde_json::from_str::<Value>(initial.value) {
                    Ok(Value::Object(object)) => Some((object, initial.span)),
                    _ => {
                        report.error(
                            Code::Invalid,
                            initial.span,
                            format!(
                                "{:?} isn't a JSON object of {}'s members",
                                initial.value,
                                el.describe()
                            ),
                        );
                        return None;
                    }
                }
            }
            (Role::Argument, Some(initial)) => {
                report.warning(
                    Code::Ignored,
                    initial.span,
                    "an aggregate argument type's initialValue isn't read before XTCE 1.3, \
                     which first has one: Yamcs reads the argument's and its members' instead",
                );
                None
            }
            _ => None,
        };
        let Some(list) = el.child("MemberList") else {
            report.error(
                Code::Invalid,
                el.span(),
                "an aggregate type lists its members",
            );
            return None;
        };
        list.check(
            &Expect {
                attrs: &[],
                children: &["Member"],
                ignored: &[],
                text: false,
            },
            report,
        );
        let mut members = Vec::new();
        let mut complete = true;
        let (member_attrs, member_ignored): (&[&str], &[&str]) = match role {
            Role::Parameter => (
                &["name", "typeRef", "shortDescription"],
                &["AliasSet", "AncillaryDataSet", "initialValue"],
            ),
            Role::Argument => (
                &["name", "typeRef", "shortDescription", "initialValue"],
                &["AliasSet", "AncillaryDataSet"],
            ),
        };
        for member in list.all("Member") {
            member.check(
                &Expect {
                    attrs: member_attrs,
                    children: &["LongDescription"],
                    ignored: member_ignored,
                    text: false,
                },
                report,
            );
            let (Some(name), Some(type_ref)) = (
                member.required("name", report),
                member.required("typeRef", report),
            ) else {
                complete = false;
                continue;
            };
            let shape = match tree.resolve(space, type_ref.value, role.kind()) {
                Ok(found) => self.shape(tree, found.space, found.el, report),
                Err(unresolved) => {
                    report.error(unresolved.code, type_ref.span, unresolved.message);
                    None
                }
            };
            let from_type = type_initial.as_ref().and_then(|(object, span)| {
                object
                    .get(name.value)
                    .map(|value| (json_text(value).into_owned(), *span))
            });
            match shape {
                Some(shape) => members.push(Member {
                    name: name.value,
                    description: description(member),
                    shape,
                    initial: initial(member, role),
                    from_type,
                }),
                None => complete = false,
            }
        }
        if let Some((object, span)) = &type_initial
            && let Some(unknown) = object
                .keys()
                .find(|key| !members.iter().any(|member| member.name == key.as_str()))
        {
            report.error(
                Code::Invalid,
                *span,
                format!("{} has no member {unknown}", el.describe()),
            );
            return None;
        }
        complete.then_some(Shape::Aggregate(members, mark))
    }
}

fn integer<'d>(el: El<'d>, role: Role, report: &mut Report) -> Option<Scalar<'d>> {
    let lists = Lists::numeric(role, &["name", "signed", "sizeInBits", "baseType"]);
    el.check(&lists.expect(), report);
    let signed = el.attr("signed").and_then(|a| xml::boolean(a, report));
    // The engineering value's size, which Yamcs checks an argument against.
    let mut type_bits = 32;
    if let Some(size) = el.attr("sizeInBits")
        && let Some(bits) = xml::long(size, report)
    {
        if !(1..=64).contains(&bits) {
            report.error(
                Code::Unsupported,
                size.span,
                "MDL's integers are at most 64 bits",
            );
        }
        type_bits = bits.clamp(1, 64);
    }
    let unit = unit(el, report);
    let encoding = only_encoding(el, &["IntegerDataEncoding"], report)?;
    let encoding = integer_encoding(encoding, report)?;
    if let Some(calibrator) = encoding.calibration() {
        let instead = match role {
            Role::Parameter => "FloatParameterType",
            Role::Argument => "FloatArgumentType",
        };
        report.error(
            Code::Unsupported,
            calibrator,
            format!(
                "an integer type with a calibrator: MDL's calibrations give floats, so the value \
                 would change; make it a {instead}"
            ),
        );
        return None;
    }
    let signed = signed.unwrap_or(true);
    // An MDL command writes a u64 argument to a uint field only, so an
    // unsigned argument over a two's complement encoding is an i64, which
    // its range keeps at 0 and above.
    let param = if signed || (role == Role::Argument && encoding.ty == "int") {
        "i64"
    } else {
        "u64"
    };
    let (limits, range, stated) = match role {
        Role::Parameter => (limits(el, report), None, None),
        Role::Argument => match integer_valid_range(el, report)? {
            Some(range) => {
                let stated = Some(ArgumentRange::Integer(range.clone()));
                (None, Some(ArgumentRange::Integer(range)), stated)
            }
            None => {
                let held = Held {
                    signed,
                    bits: type_bits,
                    param,
                };
                let range = integer_holds(&encoding, held).map(ArgumentRange::Integer);
                (None, range, None)
            }
        },
    };
    Some(Scalar {
        param,
        raw: Raw::Integer,
        unit,
        limits,
        range,
        stated,
        initial: initial(el, role),
        time: None,
        ..encoding.scalar(el)
    })
}

fn float<'d>(el: El<'d>, space: usize, role: Role, report: &mut Report) -> Option<Scalar<'d>> {
    let lists = Lists::numeric(role, &["name", "sizeInBits", "baseType"]);
    el.check(&lists.expect(), report);
    let unit = unit(el, report);
    let encoding_el = only_encoding(el, &["FloatDataEncoding", "IntegerDataEncoding"], report)?;
    let encoding = if encoding_el.name() == "FloatDataEncoding" {
        float_encoding(encoding_el, report)?
    } else {
        integer_encoding(encoding_el, report)?
    };
    if role == Role::Argument {
        encoding.no_contexts("an argument type", report)?;
    }
    let calibrated = encoding.calibration().is_some();
    let mut scalar = encoding.scalar(el);
    if let Some(list) = encoding.contexts {
        scalar.conversion = None;
        scalar.contexts = Some(Contexts {
            space,
            list,
            default: encoding.calibrator.clone(),
        });
    }
    scalar.param = "f64";
    scalar.unit = unit;
    scalar.raw = if calibrated || scalar.ty.0 == "float" {
        Raw::Other
    } else {
        Raw::Integer
    };
    match role {
        Role::Parameter => scalar.limits = limits(el, report),
        Role::Argument => {
            float_argument_differences(el, &encoding, report)?;
            let given = valid_range(el, report)?;
            // Whether raw values rise with engineering values, which decides
            // the engineering end a range on raw values states.
            let mut rises = true;
            let range = match &encoding.calibrator {
                None if encoding.ty != "float" => {
                    Some(rounded_range(given.clone(), &encoding, report))
                }
                None => given.clone(),
                Some(calibrator) => {
                    let calibration = argument_calibration(calibrator, report)?;
                    let range =
                        calibrated_range(given.clone(), &calibration.to_raw, &encoding, report)?;
                    if let (Some((low, _)), Some((high, _))) = (range.min, range.max) {
                        let raw = |value| calibration.to_raw.raw(value);
                        rises = raw(low) <= raw(high);
                    }
                    scalar.conversion = Some(calibration.conversion);
                    scalar.inverse = calibration.inverse;
                    Some(range)
                }
            };
            scalar.stated = range
                .as_ref()
                .and_then(|range| stated_ends(given.as_ref(), range, rises))
                .map(ArgumentRange::Number);
            scalar.range = range.map(ArgumentRange::Number);
            scalar.initial = initial(el, role);
        }
    }
    Some(scalar)
}

/// The ends of an argument's `range` its type's valid range, `given`,
/// states, as MDL reads them (rounded into the encoding, kept to a spline's
/// points), leaving out those worked out from the encoding. A range on raw
/// values states the engineering end each of its ends becomes: the same
/// one where raw values `rises` with engineering values, the other where
/// they fall.
fn stated_ends(given: Option<&ValidRange>, range: &ValidRange, rises: bool) -> Option<ValidRange> {
    let given = given?;
    let (states_min, states_max) = match (given.raw.is_some(), rises) {
        (true, false) => (given.max.is_some(), given.min.is_some()),
        _ => (given.min.is_some(), given.max.is_some()),
    };
    let min = range.min.filter(|_| states_min);
    let max = range.max.filter(|_| states_max);
    (min.is_some() || max.is_some()).then_some(ValidRange {
        min,
        max,
        raw: None,
    })
}

/// What a number encoding holds, as raw values.
fn holds(encoding: &Encoding<'_>) -> Holds {
    match (encoding.ty, encoding.size) {
        ("float", 32) => Holds::Float32,
        ("float", _) => Holds::Float64,
        _ => {
            let (low, high) = encoding_integers(encoding);
            Holds::Integers(low, high)
        }
    }
}

/// A calibrated argument's range, which MDL needs whole. A valid range on
/// engineering values is taken as it is, within a spline's points if it
/// doesn't extrapolate; one on raw values (`validRangeAppliesToCalibrated`
/// false) is the engineering values whose raw values lie in it, as XTCE
/// says, though Yamcs checks it against the engineering value. Without
/// one, it's the engineering values whose raw values the encoding holds.
fn calibrated_range(
    given: Option<ValidRange>,
    to_raw: &ToRaw,
    encoding: &Encoding<'_>,
    report: &mut Report,
) -> Option<ValidRange> {
    let span = encoding.size_span;
    let worked = |raw: Option<(f64, f64)>, report: &mut Report| {
        derived_range(to_raw, holds(encoding), raw, span, report)
    };
    match given {
        Some(ValidRange {
            min,
            max,
            raw: Some(raw_span),
        }) => {
            let raw = (
                min.map_or(f64::NEG_INFINITY, |end| end.0),
                max.map_or(f64::INFINITY, |end| end.0),
            );
            let (low, high) = worked(Some(raw), report)?;
            report.warning(
                Code::Differs,
                raw_span,
                format!(
                    "the valid range is on raw values, as validRangeAppliesToCalibrated says, \
                     so the argument's range is {low} to {high}; Yamcs checks the range against \
                     the engineering value"
                ),
            );
            Some(ValidRange {
                min: Some((low, min.map_or(raw_span, |end| end.1))),
                max: Some((high, max.map_or(raw_span, |end| end.1))),
                raw: None,
            })
        }
        Some(mut range) => {
            // MDL keeps a spline that doesn't extrapolate to its points
            // (reported with the calibrator).
            if let Some((first, last)) = to_raw.domain() {
                range.min = range.min.map(|(value, at)| (value.max(first), at));
                range.max = range.max.map(|(value, at)| (value.min(last), at));
            }
            let (low, high) = worked(None, report)?;
            // A given end past everything the encoding holds leaves no
            // range once the other end is worked out.
            let past = range
                .min
                .filter(|(min, _)| *min > high)
                .or(range.max.filter(|(max, _)| *max < low));
            if let Some((end, at)) = past {
                report.error(
                    Code::Invalid,
                    at,
                    format!(
                        "the valid range's end, {end}, lies past every value whose raw value the \
                         encoding holds ({low} to {high})"
                    ),
                );
                return None;
            }
            range.min = range.min.or(Some((low, span)));
            range.max = range.max.or(Some((high, span)));
            Some(range)
        }
        None => worked(None, report).map(|range| worked_out(span, range)),
    }
}

/// The engineering values whose raw values the field holds (within `raw`,
/// when given), reported when there are none MDL's range can say.
fn derived_range(
    to_raw: &ToRaw,
    holds: Holds,
    raw: Option<(f64, f64)>,
    span: Span,
    report: &mut Report,
) -> Option<(f64, f64)> {
    match engineering_range(to_raw, holds, raw) {
        Ok((low, high, cut)) => {
            if cut {
                past_safe(span, report);
            }
            Some((low, high))
        }
        Err(Empty::NoValue) => {
            report.error(
                Code::Invalid,
                span,
                "no value of this argument gives a raw value its encoding holds in its range",
            );
            None
        }
        Err(Empty::PastSafe) => {
            report.error(
                Code::Unsupported,
                span,
                format!(
                    "every value of this argument whose raw value the encoding holds lies past \
                     ±{SAFE}, where an MDL range's ends can't reach"
                ),
            );
            None
        }
    }
}

/// The integers an integer encoding holds: unsigned, or two's complement.
fn encoding_integers(encoding: &Encoding<'_>) -> (i128, i128) {
    let (low, high) = signed_or_not(encoding.ty == "int", encoding.size);
    // Sign-magnitude and ones' complement spend a pattern on a second
    // zero, so they hold one negative value fewer.
    let low = if encoding.signed.is_some() {
        low + 1
    } else {
        low
    };
    (low, high)
}

/// The integers of `bits` bits, signed (two's complement) or not.
fn signed_or_not(signed: bool, bits: u32) -> (i128, i128) {
    let bits = bits.clamp(1, 64);
    if signed {
        (-(1 << (bits - 1)), (1 << (bits - 1)) - 1)
    } else {
        (0, (1 << bits) - 1)
    }
}

/// An integer argument type: whether it's signed and how many bits it
/// has, as XTCE says, and its catalog type.
struct Held {
    signed: bool,
    bits: i64,
    param: &'static str,
}

/// What an integer argument with no valid range may be: what its encoding
/// holds, and its type too (`signed`, and `sizeInBits`, 32 by default),
/// which Yamcs checks a value against. An end the catalog type has anyway
/// is left out.
fn integer_holds(encoding: &Encoding<'_>, held: Held) -> Option<ValidRange<i128>> {
    let (field_low, field_high) = encoding_integers(encoding);
    let (type_low, type_high) = signed_or_not(held.signed, u32::try_from(held.bits).unwrap_or(64));
    let (own_low, own_high) = if held.param == "i64" {
        (i128::from(i64::MIN), i128::from(i64::MAX))
    } else {
        (0, i128::from(u64::MAX))
    };
    let (low, high) = (field_low.max(type_low), field_high.min(type_high));
    let span = encoding.size_span;
    let min = (low > own_low).then_some((low, span));
    let max = (high < own_high).then_some((high, span));
    (min.is_some() || max.is_some()).then_some(ValidRange {
        min,
        max,
        raw: None,
    })
}

/// Values an f64 argument's worked-out range leaves out: the importer
/// works it out within ±(2^53 - 1).
fn past_safe(span: Span, report: &mut Report) {
    report.warning(
        Code::Differs,
        span,
        format!(
            "MDL refuses this argument's values past ±{SAFE}, which the encoding holds and \
             Yamcs sends: the importer works an f64 argument's range out within ±(2^53 - 1)"
        ),
    );
}

/// The range of an uncalibrated float written as an integer, as MDL
/// rounds it: where the type gives no end, from the least value that
/// rounds into the encoding to the greatest (just above `low - 0.5` and
/// just below `high + 0.5`). A given end that Yamcs keeps inside the
/// encoding, since it drops a value's fraction, but that MDL's rounding
/// takes outside it is narrowed to the last value MDL keeps, with a
/// warning; an end outside the encoding either way is left for validation
/// to report.
fn rounded_range(
    given: Option<ValidRange>,
    encoding: &Encoding<'_>,
    report: &mut Report,
) -> ValidRange {
    let (low, high) = encoding_integers(encoding);
    let span = encoding.size_span;
    let as_written = ToRaw::Linear {
        scale: 1.0,
        offset: 0.0,
    };
    // The least and greatest values that round into the encoding, cut at
    // ±(2^53 - 1); an encoding always holds some.
    let (lowest, highest, cut) = engineering_range(&as_written, Holds::Integers(low, high), None)
        .unwrap_or((low as f64, high as f64, false));
    let given = given.unwrap_or(ValidRange {
        min: None,
        max: None,
        raw: None,
    });
    if cut && (given.min.is_none() || given.max.is_none()) {
        past_safe(span, report);
    }
    let mut narrowed = |end: &str, (value, at): (f64, Span), last: f64, beyond: i128| {
        report.warning(
            Code::Differs,
            at,
            format!(
                "the valid range's {end}, {value}, is narrowed to {last}: MDL rounds the values \
                 past it to {beyond}, which the encoding can't hold, where Yamcs drops their \
                 fraction"
            ),
        );
        (last, at)
    };
    // An end MDL rounds out of the encoding that Yamcs, dropping the
    // fraction, keeps in it.
    let min = match given.min {
        None => (lowest, span),
        Some(end) if (end.0.round() as i128) < low && end.0 > (low - 1) as f64 => {
            narrowed("minimum", end, lowest, low - 1)
        }
        Some(end) => end,
    };
    let max = match given.max {
        None => (highest, span),
        Some(end) if (end.0.round() as i128) > high && end.0 < (high + 1) as f64 => {
            narrowed("maximum", end, highest, high + 1)
        }
        Some(end) => end,
    };
    ValidRange {
        min: Some(min),
        max: Some(max),
        raw: None,
    }
}

/// Where Yamcs writes an uncalibrated float argument other than as MDL
/// does: it narrows the value to the type's `sizeInBits` (32 unless the
/// type says 64) before writing it, and drops the fraction of a value
/// written as an integer, where MDL writes the value whole and rounds it
/// to the nearest integer.
fn float_argument_differences(
    el: El<'_>,
    encoding: &Encoding<'_>,
    report: &mut Report,
) -> Option<()> {
    let narrow = match el.attr("sizeInBits") {
        Some(attr) => xml::long(attr, report)? == 32,
        None => true,
    };
    if encoding.ty != "float" && encoding.calibrator.is_none() {
        report.warning(
            Code::Differs,
            encoding.el.span(),
            "Yamcs drops the fraction of a float argument written as an integer (2.7 is 2, and \
             -2.7 is -2); MDL rounds it to the nearest integer, halves away from zero (3 and \
             -3)",
        );
    } else if encoding.ty == "float" && narrow && encoding.size == 64 {
        let span = el.attr("sizeInBits").map_or(el.span(), |a| a.span);
        report.warning(
            Code::Differs,
            span,
            "Yamcs narrows a value of this 32-bit float type to 32 bits before it writes it in \
             64 (0.1 becomes 0.10000000149011612); MDL keeps the whole value; give the type \
             sizeInBits=\"64\" to say so",
        );
    }
    Some(())
}

/// A relative time: a duration, as a number of its unit. The encoding's
/// scale and offset are a linear conversion. Yamcs doesn't encode a
/// relative time argument, so one is read as XTCE says, as a parameter is.
fn relative_time<'d>(el: El<'d>, role: Role, report: &mut Report) -> Option<Scalar<'d>> {
    let mut ignored = vec![
        "shortDescription",
        "LongDescription",
        "AliasSet",
        "AncillaryDataSet",
        "DefaultAlarm",
        "ContextAlarmList",
    ];
    let mut attrs = vec!["name", "baseType"];
    match role {
        Role::Parameter => ignored.push("initialValue"),
        Role::Argument => attrs.push("initialValue"),
    }
    el.check(
        &Expect {
            attrs: &attrs,
            children: &["Encoding", "ReferenceTime"],
            ignored: &ignored,
            text: false,
        },
        report,
    );
    if let Some(reference) = el.child("ReferenceTime") {
        report.error(
            Code::Unsupported,
            reference.span(),
            "a relative time measured from an epoch or another parameter isn't supported",
        );
        return None;
    }
    let Some(encoding) = el.child("Encoding") else {
        report.error(
            Code::Invalid,
            el.span(),
            format!(
                "relative time type {} has no Encoding, so it can't be read from a packet",
                el.item_name().unwrap_or_default()
            ),
        );
        return None;
    };
    encoding.check(
        &Expect {
            attrs: &["units", "scale", "offset"],
            children: ENCODINGS,
            ignored: &[],
            text: false,
        },
        report,
    );
    let unit = match encoding.attr("units") {
        None => Some(("s".to_string(), encoding.span())),
        Some(attr) => match time_unit(attr.value.trim()) {
            Some(unit) => Some((unit.to_string(), attr.span)),
            None => match attr.value.trim() {
                other @ ("months" | "years") => {
                    report.warning(
                        Code::Ignored,
                        attr.span,
                        format!(
                            "a duration in {other} isn't imported with a unit, since their \
                             lengths vary; the value is unchanged"
                        ),
                    );
                    None
                }
                other => {
                    report.error(
                        Code::Invalid,
                        attr.span,
                        format!("units is {other:?}, not an XTCE time unit"),
                    );
                    return None;
                }
            },
        },
    };
    let scale = match encoding.attr("scale") {
        Some(attr) => (xml::double(attr, report)?, attr.span),
        None => (1.0, encoding.span()),
    };
    let offset = match encoding.attr("offset") {
        Some(attr) => (xml::double(attr, report)?, attr.span),
        None => (0.0, encoding.span()),
    };
    let data = only_encoding(
        encoding,
        &["IntegerDataEncoding", "FloatDataEncoding"],
        report,
    )?;
    let data = if data.name() == "FloatDataEncoding" {
        float_encoding(data, report)?
    } else {
        integer_encoding(data, report)?
    };
    data.no_contexts("a relative time type", report)?;
    let mut scalar = data.scalar(el);
    if let (Role::Argument, Some(calibrator)) = (role, &data.calibrator) {
        report.error(
            Code::Unsupported,
            calibrator.span,
            "a calibrated relative time argument isn't supported: XTCE and Yamcs disagree on \
             which way an argument's calibrator runs, and Yamcs doesn't encode relative times",
        );
        return None;
    }
    if (scale.0, offset.0) != (1.0, 0.0) {
        if scalar.conversion.is_some() {
            report.error(
                Code::Unsupported,
                encoding.span(),
                "a relative time with both a calibrator and a scale or offset isn't supported",
            );
            return None;
        }
        let mut conversion = Object::at(encoding.span());
        conversion.put("kind", "linear", None);
        conversion.put("scale", scale.0, Some(scale.1));
        conversion.put("offset", offset.0, Some(offset.1));
        scalar.conversion = Some(conversion);
    }
    scalar.raw = if scalar.conversion.is_none() && scalar.ty.0 != "float" {
        Raw::Integer
    } else {
        Raw::Other
    };
    scalar.unit = unit;
    if role == Role::Argument {
        if scale.0 == 0.0 {
            report.error(
                Code::Unsupported,
                scale.1,
                "a relative time argument with a scale of 0 isn't supported: every value would \
                 be written as one raw value",
            );
            return None;
        }
        // MDL checks that the values an argument may take fit an integer
        // field, so the range is what the field holds.
        if data.ty != "float" {
            let to_raw = ToRaw::Linear {
                scale: scale.0,
                offset: offset.0,
            };
            let span = data.size_span;
            let range = derived_range(&to_raw, holds(&data), None, span, report)?;
            scalar.range = Some(ArgumentRange::Number(worked_out(span, range)));
        }
        scalar.initial = initial(el, role);
    }
    Some(scalar)
}

/// An absolute time (§4.2): an instant, through the `time` conversion its
/// integer or float count, its epoch and its units make. A parameter whose
/// count no conversion says is its raw count, which maps to no param; an
/// argument is refused, since a command takes its arguments' values.
fn absolute_time<'d>(el: El<'d>, role: Role, report: &mut Report) -> Option<Scalar<'d>> {
    let mut ignored = vec![
        "shortDescription",
        "LongDescription",
        "AliasSet",
        "AncillaryDataSet",
    ];
    let mut attrs = vec!["name", "baseType"];
    match role {
        Role::Parameter => ignored.push("initialValue"),
        Role::Argument => attrs.push("initialValue"),
    }
    el.check(
        &Expect {
            attrs: &attrs,
            children: &["Encoding", "ReferenceTime"],
            ignored: &ignored,
            text: false,
        },
        report,
    );
    let Some(encoding) = el.child("Encoding") else {
        report.error(
            Code::Invalid,
            el.span(),
            format!(
                "absolute time type {} has no Encoding, so it can't be read from a packet",
                el.item_name().unwrap_or_default()
            ),
        );
        return None;
    };
    encoding.check(
        &Expect {
            attrs: &["units", "scale", "offset"],
            children: ENCODINGS,
            ignored: &[],
            text: false,
        },
        report,
    );
    // Text and bytes need a parser or an algorithm to be read as a time.
    if let Some(other) = encoding
        .children()
        .find(|child| matches!(child.name(), "StringDataEncoding" | "BinaryDataEncoding"))
    {
        report.error(
            Code::Unsupported,
            other.span(),
            format!(
                "an absolute time in a {} isn't supported: MDL holds one as an integer or float \
                 count",
                other.name()
            ),
        );
        return None;
    }
    let data = only_encoding(
        encoding,
        &["IntegerDataEncoding", "FloatDataEncoding"],
        report,
    )?;
    let data = if data.name() == "FloatDataEncoding" {
        float_encoding(data, report)?
    } else {
        integer_encoding(data, report)?
    };
    data.no_contexts("an absolute time type", report)?;
    let counted = counted(el, encoding, &data, report)?;
    let mut scalar = data.scalar(el);
    // Criteria, counts and lengths take a parameter's count as it is. An
    // argument's value is an instant, whatever its count.
    scalar.raw = if role == Role::Parameter && scalar.conversion.is_none() && scalar.ty.0 != "float"
    {
        Raw::Integer
    } else {
        Raw::Other
    };
    match &counted {
        Ok(counted) => {
            scalar.param = "time";
            scalar.conversion = Some(time_conversion(counted, encoding.span()));
            if role == Role::Argument {
                report.warning(
                    Code::Differs,
                    data.el.span(),
                    time_argument_difference(data.ty == "float"),
                );
            }
        }
        Err(why) if role == Role::Argument => {
            report.error(
                Code::Unsupported,
                el.span(),
                format!(
                    "absolute time argument type {} isn't supported: {why}",
                    el.item_name().unwrap_or_default()
                ),
            );
            return None;
        }
        Err(_) => {}
    }
    scalar.initial = initial(el, role);
    scalar.time = Some(Box::new(AbsoluteTime {
        span: el.span(),
        counted,
    }));
    Some(scalar)
}

/// Where Yamcs writes an absolute time argument other than as MDL does: it
/// holds the instant in whole milliseconds, and drops the fraction of an
/// integer count, where MDL writes the count nearest the instant.
fn time_argument_difference(float: bool) -> &'static str {
    if float {
        "Yamcs holds an absolute time argument in whole milliseconds; MDL holds it in \
         nanoseconds, and writes the count nearest it"
    } else {
        "Yamcs holds an absolute time argument in whole milliseconds and drops the fraction of \
         its count (12:00:00.6 in whole seconds is 12:00:00); MDL holds it in nanoseconds and \
         writes the nearest count (12:00:01)"
    }
}

/// The `time` conversion that says what an absolute time's count means.
fn time_conversion(counted: &Counted, span: Span) -> Object {
    let mut conversion = Object::at(span);
    conversion.put("kind", "time", None);
    conversion.put("epoch", counted.epoch.as_str(), None);
    conversion.put("scale", counted.scale, None);
    conversion.put("unit", counted.step.unit, None);
    if counted.step.fraction_bits > 0 {
        conversion.put("fraction_bits", counted.step.fraction_bits, None);
    }
    conversion
}

/// The XTCE time units (XTCE 1.2's and 1.3's).
const TIME_UNITS: &[&str] = &[
    "seconds",
    "milliseconds",
    "microseconds",
    "nanoseconds",
    "picoSeconds",
    "picoseconds",
    "minutes",
    "hours",
    "days",
    "months",
    "years",
];

/// What an absolute time type's count means, and how an event time reads
/// it (`decoding.md` §7.1, §8), or why no conversion says it; `None` after
/// reporting what XTCE doesn't allow (an epoch, a unit or a number it
/// doesn't have).
fn counted(
    el: El<'_>,
    encoding: El<'_>,
    data: &Encoding<'_>,
    report: &mut Report,
) -> Option<Result<Counted, String>> {
    let units = encoding.attr("units");
    let units_text = units.map_or("seconds", |attr| attr.value.trim());
    if let Some(attr) = units
        && !TIME_UNITS.contains(&units_text)
    {
        report.error(
            Code::Invalid,
            attr.span,
            format!("units is {units_text:?}, not an XTCE time unit"),
        );
        return None;
    }
    let number = |name: &str, default: &'static str, report: &mut Report| match encoding.attr(name)
    {
        Some(attr) => xml::double(attr, report).map(|_| attr.value.trim()),
        None => Some(default),
    };
    let scale = number("scale", "1", report)?;
    let offset = number("offset", "0", report)?;
    let epoch = match el.child("ReferenceTime") {
        None => {
            return Some(Err(
                "it has no ReferenceTime, so nothing says what its count counts from".to_string(),
            ));
        }
        Some(reference) => {
            reference.check(
                &Expect {
                    attrs: &[],
                    children: &["OffsetFrom", "Epoch"],
                    ignored: &[],
                    text: false,
                },
                report,
            );
            if reference.child("OffsetFrom").is_some() {
                return Some(Err(
                    "its count runs on from another parameter's time (OffsetFrom), which no \
                     time conversion counts from"
                        .to_string(),
                ));
            }
            let Some(epoch) = reference.child("Epoch") else {
                report.error(
                    Code::Invalid,
                    reference.span(),
                    "a ReferenceTime has an OffsetFrom or an Epoch",
                );
                return None;
            };
            let (text, span) = epoch.text();
            match time::epoch(text.trim()) {
                Ok(epoch) => epoch,
                Err(why) => {
                    report.error(Code::Invalid, span, why);
                    return None;
                }
            }
        }
    };
    if data.calibrator.is_some() {
        return Some(Err(
            "its count has a calibrator, which no time conversion applies".to_string(),
        ));
    }
    let Some(exponent) = time::unit_exponent(units_text) else {
        return Some(Err(format!(
            "its count is in {units_text}, which no time conversion counts in"
        )));
    };
    let Some(nanos) = time::whole_nanos(offset, exponent) else {
        return Some(Err(format!(
            "its offset, {offset} {units_text}, isn't a whole number of nanoseconds"
        )));
    };
    let Some(moved) = time::later(epoch.0, nanos) else {
        return Some(Err(
            "its epoch moved on by its offset is outside years 0001 to 9999".to_string(),
        ));
    };
    // A float count holds its own fraction, so it has no fraction bits.
    let step =
        time::step(scale, exponent).filter(|step| step.fraction_bits == 0 || data.ty != "float");
    let Some(step) = step else {
        return Some(Err(format!(
            "its count, a {}-bit {} scaled by {scale} {units_text}, isn't one of whole seconds, \
             milliseconds, microseconds or nanoseconds, nor an integer of binary fractions \
             (2^-1 to 2^-64) of one",
            data.size, data.ty
        )));
    };
    Some(Ok(Counted {
        step,
        epoch: moved.to_string(),
        scale: epoch.1,
        reading: reading(data, step),
    }))
}

/// How an event time reads a count of `step`s: whole units as they are, or
/// as a CUC time code an unsigned big-endian integer of 1 to 4 bytes of
/// seconds then 1 to 3 of binary fraction. Or why none does.
fn reading(data: &Encoding<'_>, step: Step) -> Result<Reading, String> {
    if step.fraction_bits == 0 {
        return Ok(Reading::Elapsed);
    }
    let big = data.order.is_none_or(|(order, _)| order == Order::Big);
    let fine = u32::from(step.fraction_bits) / 8;
    let coarse = (data.size / 8).saturating_sub(fine);
    let code = step.unit == "s"
        && step.fraction_bits.is_multiple_of(8)
        && (1..=3).contains(&fine)
        && data.ty == "uint"
        && big
        && data.size.is_multiple_of(8)
        && (1..=4).contains(&coarse);
    match (u8::try_from(coarse), u8::try_from(fine)) {
        (Ok(coarse), Ok(fine)) if code => Ok(Reading::Cuc { coarse, fine }),
        _ => Err(format!(
            "its count, a {}-bit {} in steps of 2^-{} {}, is neither a CUC time code (1 to 4 \
             bytes of seconds then 1 to 3 of binary fraction, unsigned and big-endian) nor a \
             count of whole units",
            data.size, data.ty, step.fraction_bits, step.unit
        )),
    }
}

/// The MDL unit of an XTCE time unit (XTCE 1.2's or 1.3's spelling), or
/// none for months and years, whose lengths vary.
fn time_unit(xtce: &str) -> Option<&'static str> {
    match xtce {
        "seconds" => Some("s"),
        "milliseconds" => Some("ms"),
        "microseconds" => Some("us"),
        "nanoseconds" => Some("ns"),
        // XTCE 1.2 spells it picoSeconds, and 1.3 picoseconds.
        "picoSeconds" | "picoseconds" => Some("ps"),
        "minutes" => Some("min"),
        "hours" => Some("h"),
        "days" => Some("d"),
        _ => None,
    }
}

/// A number type's DefaultAlarm as MDL limits: the warning range's ends
/// are yellow and the critical range's red. What MDL's limits don't hold
/// is left out, each a warning, since alarms don't change values. A
/// disabled alarm (XTCE 1.3) gives none: no alarm applies.
fn limits(el: El<'_>, report: &mut Report) -> Option<Limits> {
    let alarm = el.child("DefaultAlarm")?;
    alarm.check(
        &Expect {
            attrs: &["minViolations", "disabled"],
            children: &["StaticAlarmRanges"],
            ignored: &[
                "name",
                "shortDescription",
                "minConformance",
                "AncillaryDataSet",
                "ChangeAlarmRanges",
                "AlarmMultiRanges",
                "AlarmConditions",
                "CustomAlarm",
            ],
            text: false,
        },
        report,
    );
    if let Some(attr) = alarm.attr("disabled")
        && xml::boolean(attr, report)?
    {
        report.warning(
            Code::Ignored,
            attr.span,
            "a disabled alarm isn't imported as limits: no alarm applies to the value",
        );
        return None;
    }
    if let Some(attr) = alarm.attr("minViolations")
        && attr.value.trim() != "1"
    {
        report.warning(
            Code::Ignored,
            attr.span,
            "an alarm after several violations isn't imported as such: MDL limits apply to each \
             value",
        );
    }
    let ranges = alarm.child("StaticAlarmRanges")?;
    ranges.check(
        &Expect {
            attrs: &["rangeForm"],
            children: &["WarningRange", "CriticalRange"],
            ignored: &[
                "name",
                "shortDescription",
                "AncillaryDataSet",
                "WatchRange",
                "DistressRange",
                "SevereRange",
            ],
            text: false,
        },
        report,
    );
    if let Some(form) = ranges.attr("rangeForm")
        && form.value.trim() == "inside"
    {
        report.warning(
            Code::Ignored,
            form.span,
            "alarm ranges that are in alarm inside them aren't imported: MDL limits are \
             thresholds a value goes beyond",
        );
        return None;
    }
    let mut limits = Limits {
        span: alarm.span(),
        red_low: None,
        yellow_low: None,
        yellow_high: None,
        red_high: None,
    };
    if let Some(warning) = ranges.child("WarningRange") {
        (limits.yellow_low, limits.yellow_high) = alarm_range(warning, report)?;
    }
    if let Some(critical) = ranges.child("CriticalRange") {
        (limits.red_low, limits.red_high) = alarm_range(critical, report)?;
    }
    let any = [
        limits.red_low,
        limits.yellow_low,
        limits.yellow_high,
        limits.red_high,
    ]
    .iter()
    .any(Option::is_some);
    any.then_some(limits)
}

/// One end of an alarm range, and where it came from.
type End = Option<(f64, Span)>;

/// A range's low and high ends: the values beyond which it's in alarm.
fn alarm_range(el: El<'_>, report: &mut Report) -> Option<(End, End)> {
    el.check(
        &Expect {
            attrs: &[
                "minInclusive",
                "minExclusive",
                "maxInclusive",
                "maxExclusive",
            ],
            children: &[],
            ignored: &[],
            text: false,
        },
        report,
    );
    let end = |inclusive: &str, exclusive: &str, report: &mut Report| match (
        el.attr(inclusive),
        el.attr(exclusive),
    ) {
        (Some(attr), None) => Some(Some((xml::double(attr, report)?, attr.span))),
        (None, Some(attr)) => {
            report.warning(
                Code::Ignored,
                attr.span,
                format!(
                    "{exclusive} is imported as a limit, but not as exclusive: MDL limits \
                         don't say whether a value at the limit is in alarm"
                ),
            );
            Some(Some((xml::double(attr, report)?, attr.span)))
        }
        (None, None) => Some(None),
        (Some(_), Some(attr)) => {
            report.error(
                Code::Invalid,
                attr.span,
                format!("a range has {inclusive} or {exclusive}, not both"),
            );
            None
        }
    };
    let low = end("minInclusive", "minExclusive", report)?;
    let high = end("maxInclusive", "maxExclusive", report)?;
    Some((low, high))
}

fn enumerated<'d>(el: El<'d>, role: Role, report: &mut Report) -> Option<Scalar<'d>> {
    let lists = Lists::new(role, &["name", "baseType"], &["EnumerationList"], &[]);
    el.check(&lists.expect(), report);
    no_unit(el, report);
    let encoding = only_encoding(el, &["IntegerDataEncoding"], report)?;
    let encoding = integer_encoding(encoding, report)?;
    if let Some(calibrator) = encoding.calibration() {
        report.error(
            Code::Unsupported,
            calibrator,
            "an enumerated type with a calibrator isn't supported",
        );
        return None;
    }
    let Some(list) = el.child("EnumerationList") else {
        report.error(
            Code::Invalid,
            el.span(),
            "an enumerated type lists its values",
        );
        return None;
    };
    list.check(
        &Expect {
            attrs: &[],
            children: &["Enumeration"],
            ignored: &[],
            text: false,
        },
        report,
    );
    let mut conversion_states = List::default();
    let mut labels = Vec::new();
    let mut states: Vec<(String, Span)> = Vec::new();
    for entry in list.all("Enumeration") {
        entry.check(
            &Expect {
                attrs: &["value", "label", "maxValue"],
                children: &[],
                ignored: &["shortDescription"],
                text: false,
            },
            report,
        );
        let (Some(value), Some(label)) = (
            entry.required("value", report),
            entry.required("label", report),
        ) else {
            continue;
        };
        let Some(raw) = xml::long(value, report) else {
            continue;
        };
        if let Some(max) = entry.attr("maxValue")
            && xml::long(max, report).is_some_and(|max| max != raw)
        {
            report.error(
                Code::Unsupported,
                max.span,
                "an enumeration over a range of values (maxValue) isn't supported",
            );
            continue;
        }
        let listed = states.iter().any(|(name, _)| name == label.value);
        // Yamcs encodes a label as its first value, and MDL decodes a
        // command through a states conversion that lists each once.
        if listed && role == Role::Argument {
            report.warning(
                Code::Ignored,
                value.span,
                format!(
                    "label {} stands for {raw} too, which isn't imported: an argument is \
                     encoded as its label's first value, as Yamcs encodes it",
                    label.value
                ),
            );
            continue;
        }
        let mut state = Object::at(entry.span());
        state.put("raw", integer_json(i128::from(raw)), Some(value.span));
        state.put("name", label.value, Some(label.span));
        conversion_states.push_object(state);
        labels.push((label.value.to_string(), raw));
        if !listed {
            states.push((label.value.to_string(), label.span));
        }
    }
    if states.is_empty() {
        report.error(Code::Invalid, list.span(), "an enumeration list has values");
        return None;
    }
    let mut conversion = Object::at(list.span());
    conversion.put("kind", "states", None);
    conversion.put_list("states", conversion_states);
    Some(Scalar {
        conversion: Some(conversion),
        param: "enum",
        states,
        raw: Raw::Labels(labels),
        initial: initial(el, role),
        time: None,
        ..encoding.scalar(el)
    })
}

fn boolean<'d>(el: El<'d>, role: Role, report: &mut Report) -> Option<Scalar<'d>> {
    let lists = Lists::new(
        role,
        &["name", "baseType", "oneStringValue", "zeroStringValue"],
        &[],
        &[],
    );
    el.check(&lists.expect(), report);
    no_unit(el, report);
    let one = el.attr("oneStringValue");
    let zero = el.attr("zeroStringValue");
    let one_label = one.map_or("True", |a| a.value);
    let zero_label = zero.map_or("False", |a| a.value);
    if (one_label, zero_label) != ("True", "False") {
        let span = one.or(zero).map_or(el.span(), |a| a.span);
        report.warning(
            Code::Ignored,
            span,
            format!(
                "type {}'s labels ({one_label}, {zero_label}) aren't imported: MDL booleans are \
                 true and false",
                el.item_name().unwrap_or_default()
            ),
        );
    }
    let encoding = only_encoding(el, &["IntegerDataEncoding"], report)?;
    let encoding = integer_encoding(encoding, report)?;
    if let Some(calibrator) = encoding.calibration() {
        report.error(
            Code::Unsupported,
            calibrator,
            "a boolean type with a calibrator isn't supported",
        );
        return None;
    }
    let mut scalar = encoding.scalar(el);
    if encoding.size == 1 {
        scalar.ty.0 = "bool";
    }
    scalar.param = "bool";
    scalar.raw = Raw::Boolean {
        one: one_label.to_string(),
        zero: zero_label.to_string(),
    };
    scalar.initial = initial(el, role);
    Some(scalar)
}

fn string<'d>(el: El<'d>, space: usize, role: Role, report: &mut Report) -> Option<Scalar<'d>> {
    let lists = Lists::new(
        role,
        &["name", "baseType", "characterWidth"],
        &[],
        &["restrictionPattern", "SizeRangeInCharacters"],
    );
    el.check(&lists.expect(), report);
    if let Some(width) = el.attr("characterWidth") {
        if width.value.trim() == "8" {
            report.warning(
                Code::Ignored,
                width.span,
                format!(
                    "{}'s characterWidth isn't imported: MDL reads text by its encoding",
                    el.describe()
                ),
            );
        } else {
            report.error(
                Code::Unsupported,
                width.span,
                format!(
                    "characters of {} bits aren't supported: MDL reads text as UTF-8, US-ASCII \
                     or ISO-8859-1 bytes",
                    width.value.trim()
                ),
            );
            return None;
        }
    }
    no_unit(el, report);
    let encoding = only_encoding(el, &["StringDataEncoding"], report)?;
    encoding.check(
        &Expect {
            attrs: &["encoding", "byteOrder", "bitOrder"],
            children: &["SizeInBits", "Variable"],
            ignored: &[],
            text: false,
        },
        report,
    );
    msb_first(encoding, report)?;
    let order = match encoding.attr("byteOrder") {
        Some(attr) => Some((attribute_order(attr, report)?, attr.span)),
        None => None,
    };
    let text = match encoding.attr("encoding") {
        None => None,
        Some(attr) => match attr.value.trim() {
            "UTF-8" => None,
            "US-ASCII" => Some(("ascii", attr.span)),
            "ISO-8859-1" => Some(("latin1", attr.span)),
            other => {
                report.error(
                    Code::Unsupported,
                    attr.span,
                    format!(
                        "{other} text isn't supported: MDL reads UTF-8, US-ASCII and ISO-8859-1"
                    ),
                );
                return None;
            }
        },
    };
    let length = match role {
        Role::Parameter => string_length(encoding, space, order, report)?,
        Role::Argument => argument_string_length(encoding, space, order, report)?,
    };
    // A size tag inside the buffer wider than a byte reads in the
    // encoding's byte order, big-endian by default, as a leading size
    // before the string does; it's the string's byte order in the IR.
    let tag_bits = match &length {
        Length::Written(value, _) => value
            .get("leading_size_bits")
            .and_then(Value::as_u64)
            .and_then(|bits| u32::try_from(bits).ok()),
        Length::Counted(_, Inside::Tag(bits)) => Some(*bits),
        _ => None,
    };
    let order = tag_bits
        .filter(|bits| *bits > 8)
        .map(|_| order.unwrap_or((Order::Big, encoding.span())));
    Some(Scalar {
        el,
        ty: ("string", encoding.span()),
        size_bits: None,
        order,
        signed: None,
        length: Some(length),
        text,
        conversion: None,
        inverse: None,
        unit: None,
        param: "str",
        states: Vec::new(),
        raw: Raw::Other,
        limits: None,
        range: None,
        stated: None,
        initial: initial(el, role),
        time: None,
        check: None,
        contexts: None,
    })
}

/// A string argument's length, written as Yamcs writes it: a fixed-size
/// buffer is padded with NULs (after one terminator, if the type has one,
/// or after a size tag and the value), which MDL's fixed buffer with a NUL
/// terminator, or with the size tag, does too. Every other length (a
/// terminator, a leading size, a size another argument gives) is read as
/// a parameter's is.
fn argument_string_length<'d>(
    encoding: El<'d>,
    space: usize,
    order: Option<(Order, Span)>,
    report: &mut Report,
) -> Option<Length<'d>> {
    let fixed = encoding
        .child("SizeInBits")
        .and_then(|size| size.child("Fixed").map(|fixed| (size, fixed)));
    let Some((size, fixed)) = fixed else {
        return string_length(encoding, space, order, report);
    };
    size.check(
        &Expect {
            attrs: &[],
            children: &["Fixed", "TerminationChar", "LeadingSize"],
            ignored: &[],
            text: false,
        },
        report,
    );
    let (bytes, span) = fixed_bytes(fixed, report)?;
    let terminator = size.child("TerminationChar");
    if let Some(leading) = size.child("LeadingSize") {
        if let Some(terminator) = terminator {
            meaningless_terminator(terminator, report);
        }
        let bits = buffer_tag(leading, report)?;
        return Some(Length::Written(
            json!({ "kind": "fixed", "bytes": bytes, "leading_size_bits": bits }),
            span,
        ));
    }
    if let Some(terminator) = terminator {
        let (byte, at) = terminator_byte(terminator, report)?;
        if byte != 0 {
            report.error(Code::Unsupported, at, NON_NUL_FIXED_TERMINATOR);
            return None;
        }
    }
    Some(Length::Written(
        json!({ "kind": "fixed", "bytes": bytes, "terminator": 0 }),
        span,
    ))
}

/// Why a fixed-size string argument can't end at a terminator other than
/// NUL.
pub(crate) const NON_NUL_FIXED_TERMINATOR: &str = "a fixed-size string argument ended by a \
    terminator other than 00 isn't supported: Yamcs writes one terminator and then NULs to the \
    end of the buffer, and MDL fills the buffer with the terminator";

/// A TerminationChar beside a LeadingSize, which XTCE says has no
/// meaning there.
fn meaningless_terminator(terminator: El<'_>, report: &mut Report) {
    report.warning(
        Code::Ignored,
        terminator.span(),
        "a TerminationChar beside a LeadingSize isn't imported: XTCE gives it no meaning there, \
         the size tag saying where the string ends",
    );
}

/// A string's length: fixed, up to a terminator, both, a leading size,
/// or a size another parameter gives.
fn string_length<'d>(
    encoding: El<'d>,
    space: usize,
    order: Option<(Order, Span)>,
    report: &mut Report,
) -> Option<Length<'d>> {
    if let Some(size) = encoding.child("SizeInBits") {
        size.check(
            &Expect {
                attrs: &[],
                children: &["Fixed", "TerminationChar", "LeadingSize"],
                ignored: &[],
                text: false,
            },
            report,
        );
        let fixed = size.child("Fixed");
        let terminator = size.child("TerminationChar");
        if let Some(leading) = size.child("LeadingSize") {
            if let Some(terminator) = terminator {
                meaningless_terminator(terminator, report);
            }
            // A size tag at the start of a fixed-size buffer, the rest
            // padding.
            let Some(fixed) = fixed else {
                return leading_size(leading, order, report);
            };
            let (bytes, span) = fixed_bytes(fixed, report)?;
            let bits = buffer_tag(leading, report)?;
            return Some(Length::Written(
                json!({ "kind": "fixed", "bytes": bytes, "leading_size_bits": bits }),
                span,
            ));
        }
        return match (fixed, terminator) {
            (Some(fixed), None) => {
                let (bytes, span) = fixed_bytes(fixed, report)?;
                Some(Length::Written(
                    json!({ "kind": "fixed", "bytes": bytes }),
                    span,
                ))
            }
            (None, Some(terminator)) => terminated(terminator, report),
            // A fixed-size buffer whose value ends at the terminator.
            (Some(fixed), Some(terminator)) => {
                let (bytes, span) = fixed_bytes(fixed, report)?;
                let (byte, _) = terminator_byte(terminator, report)?;
                Some(Length::Written(
                    json!({ "kind": "fixed", "bytes": bytes, "terminator": byte }),
                    span,
                ))
            }
            (None, None) => {
                report.error(
                    Code::Invalid,
                    size.span(),
                    "a string's SizeInBits is Fixed or a TerminationChar",
                );
                None
            }
        };
    }
    if let Some(variable) = encoding.child("Variable") {
        variable.check(
            &Expect {
                attrs: &[],
                children: &[
                    "TerminationChar",
                    "LeadingSize",
                    "DynamicValue",
                    "DiscreteLookupList",
                ],
                ignored: &["maxSizeInBits"],
                text: false,
            },
            report,
        );
        if let Some(lookup) = variable.child("DiscreteLookupList") {
            report.error(
                Code::Unsupported,
                lookup.span(),
                "a size chosen from a lookup list isn't supported",
            );
            return None;
        }
        let buffer = match variable.child("DynamicValue") {
            Some(value) => dynamic(value, space, report)?,
            None => None,
        };
        // XTCE: with a LeadingSize, a TerminationChar has no meaning.
        let leading = variable.child("LeadingSize");
        let terminator = variable.child("TerminationChar");
        if let (Some(_), Some(terminator)) = (leading, terminator) {
            meaningless_terminator(terminator, report);
        }
        let terminator = terminator.filter(|_| leading.is_none());
        return match (buffer, leading, terminator) {
            (None, Some(leading), _) => leading_size(leading, order, report),
            (None, None, Some(terminator)) => terminated(terminator, report),
            // A buffer whose size another parameter gives: the value fills
            // it, ends at a terminator inside it, or follows a size tag.
            (Some(buffer), None, None) => Some(Length::Counted(buffer, Inside::Value)),
            (Some(buffer), None, Some(terminator)) => {
                let (byte, _) = terminator_byte(terminator, report)?;
                Some(Length::Counted(buffer, Inside::Terminator(byte)))
            }
            (Some(buffer), Some(leading), _) => {
                let bits = buffer_tag(leading, report)?;
                Some(Length::Counted(buffer, Inside::Tag(bits)))
            }
            (None, None, None) => {
                let Some(ignored) = variable.child("DynamicValue") else {
                    report.error(
                        Code::Invalid,
                        variable.span(),
                        "a variable string has a DynamicValue, a LeadingSize or a TerminationChar",
                    );
                    return None;
                };
                // Nothing says where it ends: the packet does.
                let read = report.departure(
                    Departure::UnsizedString,
                    ignored.span(),
                    "a variable string's DynamicValue reads _yamcs_ignore, and it has no \
                     LeadingSize or TerminationChar: read as text that runs to the end of the \
                     packet, as the import's departures allow; XTCE has no way to say so",
                    "a variable string's DynamicValue reads _yamcs_ignore, which gives no size, \
                     and it has no LeadingSize or TerminationChar to end it. To read it as text \
                     that runs to the end of the packet",
                );
                read.then(|| Length::Written(json!({ "kind": "remaining" }), ignored.span()))
            }
        };
    }
    report.error(
        Code::Invalid,
        encoding.span(),
        "a StringDataEncoding has a SizeInBits or a Variable size",
    );
    None
}

/// A `Fixed` size in whole bytes, and where its value is.
fn fixed_bytes(fixed: El<'_>, report: &mut Report) -> Option<(u32, Span)> {
    fixed.check(
        &Expect {
            attrs: &[],
            children: &["FixedValue"],
            ignored: &[],
            text: false,
        },
        report,
    );
    let Some(value) = fixed.child("FixedValue") else {
        report.error(Code::Invalid, fixed.span(), "Fixed holds a FixedValue");
        return None;
    };
    Some((whole_bytes(value, report)?, value.span()))
}

fn terminated<'d>(terminator: El<'_>, report: &mut Report) -> Option<Length<'d>> {
    let (byte, span) = terminator_byte(terminator, report)?;
    Some(Length::Written(
        json!({ "kind": "terminator", "byte": byte }),
        span,
    ))
}

/// A LeadingSize: a size tag of this many bits before the string.
fn leading_size<'d>(
    leading: El<'_>,
    order: Option<(Order, Span)>,
    report: &mut Report,
) -> Option<Length<'d>> {
    let (bits, span) = tag_bits(leading, report)?;
    match u32::try_from(bits) {
        Ok(bits) if (1..=64).contains(&bits) => Some(Length::Leading { bits, order, span }),
        _ => {
            report.error(
                Code::Unsupported,
                span,
                format!("a {bits}-bit size tag isn't supported: MDL reads 1 to 64 bits"),
            );
            None
        }
    }
}

/// A LeadingSize inside a buffer: a size tag of whole bytes, 8 to 64
/// bits, so the string after it starts on a byte, as MDL's strings do.
fn buffer_tag(leading: El<'_>, report: &mut Report) -> Option<u32> {
    let (bits, span) = tag_bits(leading, report)?;
    match u32::try_from(bits) {
        Ok(bits) if bits % 8 == 0 && (8..=64).contains(&bits) => Some(bits),
        _ => {
            report.error(
                Code::Unsupported,
                span,
                format!(
                    "a {bits}-bit size tag inside a buffer isn't supported: MDL reads a tag of \
                     whole bytes there, 8 to 64 bits, so the string starts on a byte"
                ),
            );
            None
        }
    }
}

/// A LeadingSize's tag size in bits, 16 by default, and where it's given.
fn tag_bits(leading: El<'_>, report: &mut Report) -> Option<(i64, Span)> {
    leading.check(
        &Expect {
            attrs: &["sizeInBitsOfSizeTag"],
            children: &[],
            ignored: &[],
            text: false,
        },
        report,
    );
    Some(match leading.attr("sizeInBitsOfSizeTag") {
        Some(attr) => (xml::long(attr, report)?, attr.span),
        None => (16, leading.span()),
    })
}

/// A DynamicValue, or `None` for Yamcs's `_yamcs_ignore`, which says the
/// size comes from elsewhere (a terminator, a leading size).
pub(crate) fn dynamic<'d>(
    el: El<'d>,
    space: usize,
    report: &mut Report,
) -> Option<Option<Dynamic<'d>>> {
    el.check(
        &Expect {
            attrs: &[],
            children: &[
                "ParameterInstanceRef",
                "ArgumentInstanceRef",
                "LinearAdjustment",
            ],
            ignored: &[],
            text: false,
        },
        report,
    );
    let (instance, argument) = match (
        el.child("ParameterInstanceRef"),
        el.child("ArgumentInstanceRef"),
    ) {
        (Some(instance), None) => (instance, false),
        (None, Some(instance)) => (instance, true),
        _ => {
            report.error(
                Code::Invalid,
                el.span(),
                "a DynamicValue reads one ParameterInstanceRef or ArgumentInstanceRef",
            );
            return None;
        }
    };
    let reference_attr = if argument {
        "argumentRef"
    } else {
        "parameterRef"
    };
    // An argument has no earlier instances.
    let attrs: &[&str] = if argument {
        &["argumentRef", "useCalibratedValue"]
    } else {
        &["parameterRef", "instance", "useCalibratedValue"]
    };
    instance.check(
        &Expect {
            attrs,
            children: &[],
            ignored: &[],
            text: false,
        },
        report,
    );
    let reference = instance.required(reference_attr, report)?;
    if !argument && reference.value == "_yamcs_ignore" {
        return Some(None);
    }
    if let Some(attr) = instance.attr("instance")
        && xml::long(attr, report)? != 0
    {
        report.error(
            Code::Unsupported,
            attr.span,
            "a size from an earlier instance of a parameter isn't supported",
        );
        return None;
    }
    let calibrated = match instance.attr("useCalibratedValue") {
        Some(attr) => xml::boolean(attr, report)?,
        None => true,
    };
    let (slope, intercept) = match el.child("LinearAdjustment") {
        Some(adjustment) => {
            adjustment.check(
                &Expect {
                    attrs: &["slope", "intercept"],
                    children: &[],
                    ignored: &[],
                    text: false,
                },
                report,
            );
            let slope = match adjustment.attr("slope") {
                Some(attr) => whole(attr, report)?,
                None => 1,
            };
            let intercept = match adjustment.attr("intercept") {
                Some(attr) => whole(attr, report)?,
                None => 0,
            };
            (slope, intercept)
        }
        None => (1, 0),
    };
    Some(Some(Dynamic {
        space,
        reference: reference.value,
        span: reference.span,
        calibrated,
        slope,
        intercept,
        argument,
    }))
}

/// A double that is a whole number, as MDL's counts and lengths are.
fn whole(attr: Attr<'_>, report: &mut Report) -> Option<i64> {
    let value = xml::double(attr, report)?;
    // Within ±2^53, where every whole double is exact.
    if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
        return Some(value as i64);
    }
    report.error(
        Code::Unsupported,
        attr.span,
        format!(
            "{} {value} isn't a whole number, and MDL counts in whole numbers",
            attr.name
        ),
    );
    None
}

/// How many dimensions the arrays an array's elements are have, at any
/// depth: 0 for elements that aren't arrays.
fn element_dimensions(element: &Shape<'_>) -> usize {
    match element {
        Shape::Array(inner) => inner.dimensions + element_dimensions(&inner.element),
        Shape::Scalar(_) | Shape::Aggregate(..) => 0,
    }
}

/// An array's dimensions, each as a count of elements, in the document's
/// order: the first is the outermost, and the last cycles fastest.
pub(crate) fn dimensions<'d>(
    list: El<'d>,
    space: usize,
    report: &mut Report,
) -> Option<Vec<Count<'d>>> {
    list.check(
        &Expect {
            attrs: &[],
            children: &["Dimension"],
            ignored: &[],
            text: false,
        },
        report,
    );
    let all: Vec<El<'d>> = list.all("Dimension").collect();
    if all.is_empty() {
        report.error(
            Code::Invalid,
            list.span(),
            "a DimensionList has at least one Dimension",
        );
        return None;
    }
    let mut counts = Vec::with_capacity(all.len());
    for dimension in all {
        counts.push(dimension_count(dimension, space, report)?);
    }
    Some(counts)
}

/// One Dimension's count of elements: `end − start + 1`.
fn dimension_count<'d>(dimension: El<'d>, space: usize, report: &mut Report) -> Option<Count<'d>> {
    dimension.check(
        &Expect {
            attrs: &[],
            children: &["StartingIndex", "EndingIndex"],
            ignored: &[],
            text: false,
        },
        report,
    );
    let (Some(starting), Some(ending)) = (
        dimension.child("StartingIndex"),
        dimension.child("EndingIndex"),
    ) else {
        report.error(
            Code::Invalid,
            dimension.span(),
            "a Dimension has a StartingIndex and an EndingIndex",
        );
        return None;
    };
    let start = match integer_value(starting, space, report)? {
        IntegerValue::Fixed(start, _) => start,
        IntegerValue::Dynamic(dynamic) => {
            report.error(
                Code::Unsupported,
                dynamic.span,
                "a starting index another parameter gives isn't supported",
            );
            return None;
        }
    };
    match integer_value(ending, space, report)? {
        IntegerValue::Fixed(end, span) => {
            match end
                .checked_sub(start)
                .and_then(|n| n.checked_add(1))
                .map(u32::try_from)
            {
                Some(Ok(count)) => Some(Count::Fixed { count, start, span }),
                _ => {
                    report.error(
                        Code::Invalid,
                        span,
                        format!("indexes {start} to {end} aren't a count of elements"),
                    );
                    None
                }
            }
        }
        IntegerValue::Dynamic(dynamic) => Some(Count::Counted { dynamic, start }),
    }
}

/// An IntegerValueType: a fixed value, or a parameter's.
pub(crate) enum IntegerValue<'d> {
    Fixed(i64, Span),
    Dynamic(Dynamic<'d>),
}

/// An IntegerValueType whose dynamic references are made from `space`.
pub(crate) fn integer_value<'d>(
    el: El<'d>,
    space: usize,
    report: &mut Report,
) -> Option<IntegerValue<'d>> {
    el.check(
        &Expect {
            attrs: &[],
            children: &["FixedValue", "DynamicValue", "DiscreteLookupList"],
            ignored: &[],
            text: false,
        },
        report,
    );
    if let Some(value) = el.child("FixedValue") {
        let (text, span) = value.text();
        return Some(IntegerValue::Fixed(
            xml::long_text(&text, "FixedValue", span, report)?,
            span,
        ));
    }
    if let Some(value) = el.child("DynamicValue") {
        return match dynamic(value, space, report)? {
            Some(dynamic) => Some(IntegerValue::Dynamic(dynamic)),
            None => {
                report.error(
                    Code::Unsupported,
                    value.span(),
                    "_yamcs_ignore gives no value here",
                );
                None
            }
        };
    }
    report.error(
        Code::Unsupported,
        el.span(),
        format!("{} chosen from a lookup list isn't supported", el.name()),
    );
    None
}

/// A TerminationChar: one byte, in hexadecimal.
fn terminator_byte(terminator: El<'_>, report: &mut Report) -> Option<(u8, Span)> {
    let (text, span) = terminator.text();
    match (text.len(), u8::from_str_radix(&text, 16)) {
        (2, Ok(byte)) => Some((byte, span)),
        _ => {
            report.error(
                Code::Unsupported,
                span,
                format!("terminator {text:?} isn't one byte in hexadecimal, as MDL's are"),
            );
            None
        }
    }
}

fn binary<'d>(el: El<'d>, space: usize, role: Role, report: &mut Report) -> Option<Scalar<'d>> {
    // XTCE 1.0 to 1.2 name a binary type's context alarms
    // BinaryContextAlarmList, which 1.3 renames ContextAlarmList.
    let lists = Lists::new(
        role,
        &["name", "baseType"],
        &[],
        &["BinaryContextAlarmList"],
    );
    el.check(&lists.expect(), report);
    no_unit(el, report);
    let encoding = only_encoding(el, &["BinaryDataEncoding"], report)?;
    encoding.check(
        &Expect {
            attrs: &["byteOrder", "bitOrder"],
            children: &[
                "SizeInBits",
                "FromBinaryTransformAlgorithm",
                "ToBinaryTransformAlgorithm",
            ],
            ignored: &[],
            text: false,
        },
        report,
    );
    msb_first(encoding, report)?;
    for name in ["FromBinaryTransformAlgorithm", "ToBinaryTransformAlgorithm"] {
        if let Some(algorithm) = encoding.child(name) {
            report.error(
                Code::Unsupported,
                algorithm.span(),
                "binary transform algorithms aren't supported",
            );
            return None;
        }
    }
    let Some(size) = encoding.child("SizeInBits") else {
        report.error(
            Code::Invalid,
            encoding.span(),
            "a BinaryDataEncoding has a SizeInBits",
        );
        return None;
    };
    let length = match size.child("FixedValue") {
        Some(value) => {
            size.check(
                &Expect {
                    attrs: &[],
                    children: &["FixedValue"],
                    ignored: &[],
                    text: false,
                },
                report,
            );
            let bytes = whole_bytes(value, report)?;
            Length::Written(json!({ "kind": "fixed", "bytes": bytes }), value.span())
        }
        None => match integer_value(size, space, report)? {
            IntegerValue::Dynamic(dynamic) => Length::Counted(dynamic, Inside::Value),
            IntegerValue::Fixed(..) => return None,
        },
    };
    Some(Scalar {
        el,
        ty: ("bytes", encoding.span()),
        size_bits: None,
        order: None,
        signed: None,
        length: Some(length),
        text: None,
        conversion: None,
        inverse: None,
        unit: None,
        param: "bytes",
        states: Vec::new(),
        raw: Raw::Other,
        limits: None,
        range: None,
        stated: None,
        initial: initial(el, role),
        time: None,
        check: None,
        contexts: None,
    })
}

/// A FixedValue in bits as whole bytes.
fn whole_bytes(value: El<'_>, report: &mut Report) -> Option<u32> {
    let (text, span) = value.text();
    let bits = xml::long_text(&text, "FixedValue", span, report)?;
    match u32::try_from(bits / 8) {
        Ok(bytes) if bits > 0 && bits % 8 == 0 => Some(bytes),
        _ => {
            report.error(
                Code::Unsupported,
                span,
                format!(
                    "{bits} bits isn't a whole number of bytes, as MDL's strings and bytes are"
                ),
            );
            None
        }
    }
}

/// Children every type may have that the reader reads: a unit and its data
/// encoding.
const ENCODED: &[&str] = &[
    "UnitSet",
    "IntegerDataEncoding",
    "FloatDataEncoding",
    "StringDataEncoding",
    "BinaryDataEncoding",
];

/// What a type element may hold: what every type of its kind may, and what
/// its role adds. A parameter type's alarms are read (by number types) and
/// its initial value is left out; an argument type's initial value and
/// valid range are read and its alarms (XTCE 1.0 allows them) left out.
struct Lists {
    attrs: Vec<&'static str>,
    children: Vec<&'static str>,
    ignored: Vec<&'static str>,
}

impl Lists {
    fn new(
        role: Role,
        attrs: &[&'static str],
        children: &[&'static str],
        ignored: &[&'static str],
    ) -> Lists {
        let mut lists = Lists {
            attrs: attrs.to_vec(),
            children: [children, ENCODED].concat(),
            ignored: [ignored, DESCRIBED, &["DefaultAlarm", "ContextAlarmList"]].concat(),
        };
        match role {
            Role::Parameter => lists.ignored.push("initialValue"),
            Role::Argument => lists.attrs.push("initialValue"),
        }
        lists
    }

    /// A number type's lists.
    fn numeric(role: Role, attrs: &[&'static str]) -> Lists {
        let mut lists = Lists::new(role, attrs, &[], &["ToString"]);
        match role {
            Role::Parameter => {
                lists.ignored.retain(|name| *name != "DefaultAlarm");
                lists.children.push("DefaultAlarm");
                lists
                    .ignored
                    .extend(["ValidRange", "validRangeAppliesToCalibrated"]);
            }
            Role::Argument => {
                lists.children.extend(["ValidRange", "ValidRangeSet"]);
                lists.attrs.push("validRangeAppliesToCalibrated");
            }
        }
        lists
    }

    fn expect(&self) -> Expect<'_> {
        Expect {
            attrs: &self.attrs,
            children: &self.children,
            ignored: &self.ignored,
            text: false,
        }
    }
}

/// An argument type's initial value, as XTCE writes it.
fn initial<'d>(el: El<'d>, role: Role) -> Option<(&'d str, Span)> {
    match role {
        Role::Parameter => None,
        Role::Argument => el.attr("initialValue").map(|a| (a.value, a.span)),
    }
}

/// A number argument type's ValidRange element: one, alone (XTCE 1.0
/// and 1.1) or in a ValidRangeSet (1.1 and 1.2). Yamcs checks it against
/// the engineering value whatever `validRangeAppliesToCalibrated` says,
/// and the two are the same value for an uncalibrated type.
/// It also gives where `validRangeAppliesToCalibrated` says the range is
/// on raw values.
fn valid_range_element<'d>(
    el: El<'d>,
    integer: bool,
    report: &mut Report,
) -> Option<Option<(El<'d>, Option<Span>)>> {
    // XTCE 1.2 says it on the set, XTCE 1.0 and 1.1 on the range or the
    // type.
    let mut applies = el.attr("validRangeAppliesToCalibrated");
    let range = match (el.child("ValidRangeSet"), el.child("ValidRange")) {
        (Some(_), Some(direct)) => {
            report.error(
                Code::Invalid,
                direct.span(),
                "a type has a ValidRangeSet or a ValidRange, not both",
            );
            return None;
        }
        (Some(set), None) => {
            set.check(
                &Expect {
                    attrs: &["validRangeAppliesToCalibrated"],
                    children: &["ValidRange"],
                    ignored: &[],
                    text: false,
                },
                report,
            );
            applies = set.attr("validRangeAppliesToCalibrated").or(applies);
            let ranges: Vec<El<'_>> = set.all("ValidRange").collect();
            match ranges.as_slice() {
                [range] => *range,
                [] => {
                    report.error(
                        Code::Invalid,
                        set.span(),
                        "a ValidRangeSet holds a ValidRange",
                    );
                    return None;
                }
                [_, second, ..] => {
                    report.error(
                        Code::Unsupported,
                        second.span(),
                        "more than one valid range isn't supported: an MDL argument has one \
                         range, and Yamcs loads one",
                    );
                    return None;
                }
            }
        }
        (None, Some(direct)) => direct,
        (None, None) => return Some(None),
    };
    let mut attrs = vec![
        "minInclusive",
        "maxInclusive",
        "validRangeAppliesToCalibrated",
    ];
    if !integer {
        attrs.extend(["minExclusive", "maxExclusive"]);
    }
    range.check(
        &Expect {
            attrs: &attrs,
            children: &[],
            ignored: &[],
            text: false,
        },
        report,
    );
    let applies = range.attr("validRangeAppliesToCalibrated").or(applies);
    let raw = match applies {
        Some(attr) => (!xml::boolean(attr, report)?).then_some(attr.span),
        None => None,
    };
    Some(Some((range, raw)))
}

/// A float argument type's valid range: inclusive ends as they are, an
/// exclusive one as the nearest double inside it.
fn valid_range(el: El<'_>, report: &mut Report) -> Option<Option<ValidRange>> {
    let Some((range, raw)) = valid_range_element(el, false, report)? else {
        return Some(None);
    };
    let end =
        |inclusive: &str, exclusive: &str, report: &mut Report| -> Option<Option<(f64, Span)>> {
            if let Some(attr) = range.attr(inclusive) {
                if let Some(other) = range.attr(exclusive) {
                    report.warning(
                    Code::Ignored,
                    other.span,
                    format!(
                        "{exclusive} isn't imported: the range has {inclusive} too, which Yamcs \
                         takes"
                    ),
                );
                }
                return Some(Some((finite(attr, report)?, attr.span)));
            }
            let Some(attr) = range.attr(exclusive) else {
                return Some(None);
            };
            // The nearest double inside the range, which MDL's inclusive end
            // holds exactly.
            let value = finite(attr, report)?;
            let inside = if exclusive == "minExclusive" {
                value.next_up()
            } else {
                value.next_down()
            };
            Some(Some((inside, attr.span)))
        };
    let min = end("minInclusive", "minExclusive", report)?;
    let max = end("maxInclusive", "maxExclusive", report)?;
    Some((min.is_some() || max.is_some()).then_some(ValidRange { min, max, raw }))
}

/// An integer argument type's valid range: its inclusive ends, exactly
/// (`xs:long`, as XTCE's IntegerRangeType has them).
fn integer_valid_range(el: El<'_>, report: &mut Report) -> Option<Option<ValidRange<i128>>> {
    let Some((range, raw)) = valid_range_element(el, true, report)? else {
        return Some(None);
    };
    let end = |name: &str, report: &mut Report| -> Option<Option<(i128, Span)>> {
        match range.attr(name) {
            Some(attr) => Some(Some((i128::from(xml::long(attr, report)?), attr.span))),
            None => Some(None),
        }
    };
    let min = end("minInclusive", report)?;
    let max = end("maxInclusive", report)?;
    Some((min.is_some() || max.is_some()).then_some(ValidRange { min, max, raw }))
}

/// A finite double.
fn finite(attr: Attr<'_>, report: &mut Report) -> Option<f64> {
    let value = xml::double(attr, report)?;
    if value.is_finite() {
        return Some(value);
    }
    report.error(
        Code::Invalid,
        attr.span,
        format!("{} {value} isn't a finite number", attr.name),
    );
    None
}

/// The type's one data encoding, which must be one of `allowed`.
fn only_encoding<'d>(el: El<'d>, allowed: &[&str], report: &mut Report) -> Option<El<'d>> {
    let name = el.item_name().unwrap_or_default();
    let mut encodings = el.children().filter(|c| ENCODINGS.contains(&c.name()));
    let Some(encoding) = encodings.next() else {
        report.error(
            Code::Invalid,
            el.span(),
            format!("type {name} has no data encoding, so it can't be read from a packet"),
        );
        return None;
    };
    if let Some(second) = encodings.next() {
        report.error(Code::Invalid, second.span(), "a type has one data encoding");
        return None;
    }
    if !allowed.contains(&encoding.name()) {
        let what = match encoding.name() {
            "StringDataEncoding" => "a value written as text".to_string(),
            other => format!("{other} for a {}", el.name()),
        };
        report.error(
            Code::Unsupported,
            encoding.span(),
            format!("{what} isn't supported"),
        );
        return None;
    }
    Some(encoding)
}

/// A number's encoding.
struct Encoding<'d> {
    el: El<'d>,
    ty: &'static str,
    size: u32,
    size_span: Span,
    order: Option<(Order, Span)>,
    signed: Option<(&'static str, Span)>,
    calibrator: Option<Calibrator>,
    /// Its ContextCalibratorList.
    contexts: Option<El<'d>>,
    /// An integer encoding's ErrorDetectCorrect.
    check: Option<El<'d>>,
}

impl<'d> Encoding<'d> {
    /// Where its calibration is, if it has any.
    fn calibration(&self) -> Option<Span> {
        let default = self.calibrator.as_ref().map(|calibrator| calibrator.span);
        default.or(self.contexts.map(|list| list.span()))
    }

    /// Refuses context calibrators in a type of `what` kind.
    fn no_contexts(&self, what: &str, report: &mut Report) -> Option<()> {
        match self.contexts {
            Some(list) => {
                report.error(
                    Code::Unsupported,
                    list.span(),
                    format!(
                        "context calibrators (a calibration chosen by a condition) in {what} \
                         aren't supported: MDL reads them in a FloatParameterType"
                    ),
                );
                None
            }
            None => Some(()),
        }
    }

    fn scalar(&self, type_el: El<'d>) -> Scalar<'d> {
        Scalar {
            el: type_el,
            ty: (self.ty, self.el.span()),
            size_bits: Some((self.size, self.size_span)),
            order: self.order,
            signed: self.signed,
            length: None,
            text: None,
            conversion: self.calibrator.as_ref().map(Calibrator::conversion),
            inverse: None,
            unit: None,
            param: "f64",
            states: Vec::new(),
            raw: Raw::Other,
            limits: None,
            range: None,
            stated: None,
            initial: None,
            time: None,
            check: self.check,
            contexts: None,
        }
    }
}

fn integer_encoding<'d>(el: El<'d>, report: &mut Report) -> Option<Encoding<'d>> {
    el.check(
        &Expect {
            attrs: &["sizeInBits", "encoding", "byteOrder", "bitOrder"],
            children: &[
                "DefaultCalibrator",
                "ContextCalibratorList",
                "ByteOrderList",
                "ErrorDetectCorrect",
            ],
            ignored: &["changeThreshold"],
            text: false,
        },
        report,
    );
    msb_first(el, report)?;
    let (size, size_span) = match el.attr("sizeInBits") {
        Some(attr) => (xml::long(attr, report)?, attr.span),
        None => (8, el.span()),
    };
    let size = match u32::try_from(size) {
        Ok(size) if (1..=64).contains(&size) => size,
        _ => {
            report.error(
                Code::Unsupported,
                size_span,
                format!("a {size}-bit integer isn't supported: MDL reads 1 to 64 bits"),
            );
            return None;
        }
    };
    let (ty, signed) = match el.attr("encoding") {
        None => ("uint", None),
        Some(attr) => match attr.value.trim() {
            "unsigned" => ("uint", None),
            // XTCE 1.0 and 1.1 spell it this way.
            "twosComplement" | "twosCompliment" => ("int", None),
            "signMagnitude" => ("int", Some(("sign_magnitude", attr.span))),
            "onesComplement" => ("int", Some(("ones_complement", attr.span))),
            other => {
                report.error(
                    Code::Unsupported,
                    attr.span,
                    format!(
                        "{other} integers aren't supported: MDL reads unsigned, two's \
                         complement, sign-magnitude and ones' complement"
                    ),
                );
                return None;
            }
        },
    };
    let order = byte_order(el, size, report)?;
    let calibrator = match el.child("DefaultCalibrator") {
        Some(el) => Some(calibrator(el, report)?),
        None => None,
    };
    Some(Encoding {
        el,
        ty,
        size,
        size_span,
        order,
        signed,
        calibrator,
        contexts: el.child("ContextCalibratorList"),
        check: el.child("ErrorDetectCorrect"),
    })
}

fn float_encoding<'d>(el: El<'d>, report: &mut Report) -> Option<Encoding<'d>> {
    el.check(
        &Expect {
            attrs: &["sizeInBits", "encoding", "byteOrder", "bitOrder"],
            children: &[
                "DefaultCalibrator",
                "ContextCalibratorList",
                "ByteOrderList",
                "ErrorDetectCorrect",
            ],
            ignored: &["changeThreshold"],
            text: false,
        },
        report,
    );
    if let Some(check) = el.child("ErrorDetectCorrect") {
        report.error(
            Code::Unsupported,
            check.span(),
            "a check in a float's encoding isn't supported: MDL reads a check in a value's \
             encoding only from an integer encoding, as an unsigned field holding it",
        );
        return None;
    }
    msb_first(el, report)?;
    if let Some(attr) = el.attr("encoding") {
        let value = attr.value.trim();
        if !matches!(value, "IEEE754_1985" | "IEEE754") {
            report.error(
                Code::Unsupported,
                attr.span,
                format!("{value} floats aren't supported: MDL reads IEEE 754"),
            );
            return None;
        }
    }
    let (size, size_span) = match el.attr("sizeInBits") {
        Some(attr) => (xml::long(attr, report)?, attr.span),
        None => (32, el.span()),
    };
    let size = match size {
        32 => 32,
        64 => 64,
        other => {
            report.error(
                Code::Unsupported,
                size_span,
                format!("{other}-bit floats aren't supported: MDL reads binary32 and binary64"),
            );
            return None;
        }
    };
    let order = byte_order(el, size, report)?;
    let calibrator = match el.child("DefaultCalibrator") {
        Some(el) => Some(calibrator(el, report)?),
        None => None,
    };
    Some(Encoding {
        el,
        ty: "float",
        size,
        size_span,
        order,
        signed: None,
        calibrator,
        contexts: el.child("ContextCalibratorList"),
        check: None,
    })
}

/// Refuses least significant bit first, which MDL doesn't read.
fn msb_first(el: El<'_>, report: &mut Report) -> Option<()> {
    match el.attr("bitOrder") {
        Some(attr) if attr.value.trim() == "leastSignificantBitFirst" => {
            report.error(
                Code::Unsupported,
                attr.span,
                "least significant bit first isn't supported: an import's family numbers bits \
                 from the most significant",
            );
            None
        }
        Some(attr) if attr.value.trim() != "mostSignificantBitFirst" => {
            report.error(
                Code::Invalid,
                attr.span,
                format!("bitOrder is {:?}, not a bit order", attr.value),
            );
            None
        }
        _ => Some(()),
    }
}

/// The byte order of a number wider than a byte; `None` for one that fits
/// in a byte, where it doesn't apply.
fn byte_order(el: El<'_>, size: u32, report: &mut Report) -> Option<Option<(Order, Span)>> {
    let attr = el.attr("byteOrder");
    let list = el.child("ByteOrderList");
    let order = match (attr, list) {
        (Some(attr), _) => (attribute_order(attr, report)?, attr.span),
        (None, Some(list)) => (list_order(list, size, report)?, list.span()),
        (None, None) => (Order::Big, el.span()),
    };
    if order.0 == Order::Little && size > 8 && !size.is_multiple_of(8) {
        report.error(
            Code::Unsupported,
            order.1,
            format!(
                "a little-endian value of {size} bits isn't supported: MDL reads little-endian \
                 values wider than a byte as whole bytes"
            ),
        );
        return None;
    }
    Some((size > 8).then_some(order))
}

fn attribute_order(attr: Attr<'_>, report: &mut Report) -> Option<Order> {
    match attr.value.trim() {
        "mostSignificantByteFirst" => Some(Order::Big),
        "leastSignificantByteFirst" => Some(Order::Little),
        other => {
            report.error(
                Code::Unsupported,
                attr.span,
                format!("byte order {other:?} isn't supported: MDL reads big- and little-endian"),
            );
            None
        }
    }
}

/// A ByteOrderList that's big- or little-endian.
fn list_order(list: El<'_>, size: u32, report: &mut Report) -> Option<Order> {
    list.check(
        &Expect {
            attrs: &[],
            children: &["Byte"],
            ignored: &[],
            text: false,
        },
        report,
    );
    let mut significance = Vec::new();
    for byte in list.all("Byte") {
        let attr = byte.required("byteSignificance", report)?;
        significance.push(xml::long(attr, report)?);
    }
    let bytes = size / 8;
    if !size.is_multiple_of(8) || usize::try_from(bytes).ok() != Some(significance.len()) {
        report.error(
            Code::Invalid,
            list.span(),
            format!(
                "a ByteOrderList names each byte of the value, and this one names {} for {size} \
                 bits",
                significance.len()
            ),
        );
        return None;
    }
    let count = i64::from(bytes);
    if significance.iter().copied().eq((0..count).rev()) {
        Some(Order::Big)
    } else if significance.iter().copied().eq(0..count) {
        Some(Order::Little)
    } else {
        report.error(
            Code::Unsupported,
            list.span(),
            "a byte order that's neither big- nor little-endian isn't supported",
        );
        None
    }
}

/// A DefaultCalibrator as an MDL conversion.
pub(crate) fn calibrator(el: El<'_>, report: &mut Report) -> Option<Calibrator> {
    el.check(
        &Expect {
            attrs: &[],
            children: &[
                "PolynomialCalibrator",
                "SplineCalibrator",
                "MathOperationCalibrator",
            ],
            ignored: &[
                "name",
                "shortDescription",
                "LongDescription",
                "AliasSet",
                "AncillaryDataSet",
            ],
            text: false,
        },
        report,
    );
    let span = el.span();
    if let Some(polynomial) = el.child("PolynomialCalibrator") {
        let calibration = polynomial_calibration(polynomial, report)?;
        return Some(Calibrator { span, calibration });
    }
    if let Some(spline) = el.child("SplineCalibrator") {
        let calibration = spline_calibration(spline, report)?;
        return Some(Calibrator { span, calibration });
    }
    if let Some(math) = el.child("MathOperationCalibrator") {
        report.error(
            Code::Unsupported,
            math.span(),
            "math operation calibrators aren't supported",
        );
        return None;
    }
    report.error(
        Code::Invalid,
        span,
        format!("a {} holds a calibrator", el.name()),
    );
    None
}

/// The highest polynomial degree imported.
const MAX_DEGREE: usize = 32;

fn polynomial_calibration(el: El<'_>, report: &mut Report) -> Option<Calibration> {
    el.check(
        &Expect {
            attrs: &[],
            children: &["Term"],
            ignored: &[
                "name",
                "shortDescription",
                "LongDescription",
                "AliasSet",
                "AncillaryDataSet",
            ],
            text: false,
        },
        report,
    );
    let mut coefficients: Vec<f64> = Vec::new();
    for term in el.all("Term") {
        term.check(
            &Expect {
                attrs: &["coefficient", "exponent"],
                children: &[],
                ignored: &[],
                text: false,
            },
            report,
        );
        let coefficient = xml::double(term.required("coefficient", report)?, report)?;
        let exponent_attr = term.required("exponent", report)?;
        let exponent = xml::long(exponent_attr, report)?;
        let exponent = match usize::try_from(exponent) {
            Ok(e) if e <= MAX_DEGREE => e,
            _ => {
                report.error(
                    Code::Unsupported,
                    exponent_attr.span,
                    format!("exponent {exponent} isn't supported: MDL's polynomials go to degree {MAX_DEGREE}"),
                );
                return None;
            }
        };
        if coefficients.len() <= exponent {
            coefficients.resize(exponent + 1, 0.0);
        }
        coefficients[exponent] += coefficient;
    }
    while coefficients.len() > 1 && coefficients.last() == Some(&0.0) {
        coefficients.pop();
    }
    if coefficients.is_empty() {
        report.error(Code::Invalid, el.span(), "a polynomial has terms");
        return None;
    }
    Some(Calibration::Polynomial {
        coefficients,
        span: el.span(),
    })
}

fn spline_calibration(el: El<'_>, report: &mut Report) -> Option<Calibration> {
    el.check(
        &Expect {
            attrs: &["order", "extrapolate"],
            children: &["SplinePoint"],
            ignored: &[
                "name",
                "shortDescription",
                "LongDescription",
                "AliasSet",
                "AncillaryDataSet",
            ],
            text: false,
        },
        report,
    );
    let order = match el.attr("order") {
        Some(attr) => (xml::long(attr, report)?, attr.span),
        None => (1, el.span()),
    };
    match order.0 {
        0 | 1 => {}
        n => {
            report.error(
                Code::Unsupported,
                order.1,
                format!(
                    "order {n} splines aren't supported: MDL interpolates flat (0) or linearly (1)"
                ),
            );
            return None;
        }
    };
    let extrapolate = match el.attr("extrapolate") {
        Some(attr) => xml::boolean(attr, report)?.then_some(attr.span),
        None => None,
    };
    let mut points = Vec::new();
    for point in el.all("SplinePoint") {
        point.check(
            &Expect {
                attrs: &["raw", "calibrated", "order"],
                children: &[],
                ignored: &[],
                text: false,
            },
            report,
        );
        let raw = point.required("raw", report)?;
        let calibrated = point.required("calibrated", report)?;
        if let Some(own) = point.attr("order")
            && xml::long(own, report)? != order.0
        {
            report.error(
                Code::Unsupported,
                own.span,
                "a spline whose points interpolate differently isn't supported",
            );
            return None;
        }
        points.push(SplinePoint {
            raw: (xml::double(raw, report)?, raw.span),
            calibrated: (xml::double(calibrated, report)?, calibrated.span),
            span: point.span(),
        });
    }
    Some(Calibration::Spline {
        points,
        order,
        extrapolate,
        span: el.span(),
    })
}

/// An item's description: its shortDescription and LongDescription, both
/// when it has both.
pub(crate) fn description(el: El<'_>) -> Option<(String, Span)> {
    let short = el
        .attr("shortDescription")
        .map(|a| (a.value.trim(), a.span))
        .filter(|(text, _)| !text.is_empty());
    let long = el
        .child("LongDescription")
        .map(|l| l.text())
        .filter(|(text, _)| !text.is_empty());
    match (short, long) {
        (Some((short, span)), Some((long, _))) => Some((format!("{short}\n\n{long}"), span)),
        (Some((text, span)), None) => Some((text.to_string(), span)),
        (None, Some((text, span))) => Some((text.into_owned(), span)),
        (None, None) => None,
    }
}

/// A number type's unit, as a UCUM code.
fn unit(el: El<'_>, report: &mut Report) -> Option<(String, Span)> {
    let set = el.child("UnitSet")?;
    set.check(
        &Expect {
            attrs: &[],
            children: &["Unit"],
            ignored: &[],
            text: false,
        },
        report,
    );
    let units: Vec<El<'_>> = set.all("Unit").collect();
    let [only] = units.as_slice() else {
        if let Some(second) = units.get(1) {
            report.warning(
                Code::Ignored,
                second.span(),
                "a unit made of several Units isn't imported; the value is unchanged",
            );
        }
        return None;
    };
    only.check(
        &Expect {
            attrs: &["power", "factor", "form"],
            children: &[],
            ignored: &["description"],
            text: true,
        },
        report,
    );
    let plain = only.attr("power").is_none_or(|a| a.value.trim() == "1")
        && only.attr("factor").is_none_or(|a| a.value.trim() == "1")
        && only
            .attr("form")
            .is_none_or(|a| a.value.trim() == "calibrated");
    let (text, span) = only.text();
    if !plain {
        report.warning(
            Code::Ignored,
            span,
            "a unit with a power, a factor or a raw form isn't imported; the value is unchanged",
        );
        return None;
    }
    if text.is_empty() {
        return None;
    }
    match ucum(&text) {
        Ucum::Code(code) => Some((code, span)),
        Ucum::Ambiguous {
            letter,
            reads,
            meant,
            advice,
        } => {
            let it = if text == letter {
                "it".to_string()
            } else {
                format!("its {letter}")
            };
            report.warning(
                Code::Ignored,
                span,
                format!(
                    "unit {text:?} isn't imported: UCUM reads {it} as the {reads}, but XTCE \
                     documents often mean {meant} by it; {advice} (a {reads} can't be \
                     imported as {letter}); the value is unchanged"
                ),
            );
            None
        }
        Ucum::Unknown => {
            report.warning(
                Code::Ignored,
                span,
                format!(
                    "unit {text:?} isn't a UCUM code MDL knows, so it isn't imported; the value \
                     is unchanged"
                ),
            );
            None
        }
    }
}

/// Units on types whose values aren't quantities.
fn no_unit(el: El<'_>, report: &mut Report) {
    if let Some(set) = el.child("UnitSet")
        && let Some(unit) = set.child("Unit")
    {
        report.warning(
            Code::Ignored,
            unit.span(),
            format!(
                "a {}'s unit isn't imported: its values aren't quantities",
                el.name()
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_are_decimal_or_hex() {
        assert_eq!(parse_integer("100"), Some(100));
        assert_eq!(parse_integer(" -7 "), Some(-7));
        assert_eq!(parse_integer("+3"), Some(3));
        assert_eq!(parse_integer("0x64"), Some(100));
        assert_eq!(parse_integer("-0x10"), Some(-16));
        assert_eq!(parse_integer("1.0"), None);
        assert_eq!(parse_integer(""), None);
        assert_eq!(
            parse_integer("18446744073709551615"),
            Some(i128::from(u64::MAX))
        );
        assert_eq!(
            parse_integer("-9223372036854775808"),
            Some(i128::from(i64::MIN))
        );
        // A sign comes before the `0x` only, and once.
        for text in ["0x-10", "0x+10", "--1", "+-1", "0x", "-", "0xg"] {
            assert_eq!(parse_integer(text), None, "{text}");
        }
        assert_eq!(parse_integer("-0x-80000000000000000000000000000000"), None);
        assert_eq!(parse_integer("0x80000000000000000000000000000000"), None);
        assert_eq!(parse_integer("1".repeat(40).as_str()), None);
    }
}
