//! IR values as short text for people: `uint16`, `n == 0`,
//! `linear scale 0.001 offset 0`. Anything without a short form is shown
//! as the IR writes it.

use mdl::ir::{
    ByteLength, CompareOp, Condition, Constant, Conversion, Count, Element, Entry, FromField,
    IdentifySet, IdentifyValue, Length, Limits, Literal, Locator, Scalar, ScalarElement, Segment,
    Significance, Time, Verifier, VerifierCondition, WindowStart,
};
use mdl::layout::Placement;
use serde::Serialize;
use serde_json::Value;

/// A value as the IR writes it: text as it is (`uint`, `big`, `ECEF`),
/// anything else as compact JSON.
pub fn ir<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(text)) => text,
        Ok(other) => other.to_string(),
        Err(err) => format!("(unprintable: {err})"),
    }
}

pub fn scalar(value: &Scalar) -> String {
    match value {
        Scalar::Int(n) => n.to_string(),
        Scalar::Str(text) => Value::String(text.clone()).to_string(),
    }
}

/// An identify constant: a typed integer (IR 2.7) as the number it is,
/// which a string of the same digits, in quotes, isn't.
pub fn constant(value: &Constant) -> String {
    match value {
        Constant::Scalar(value) => scalar(value),
        Constant::Integer(text) => text.clone(),
        _ => ir(value),
    }
}

/// A range's bound: an integer however the IR writes it, so one past
/// ±(2^53 − 1), a decimal string there, shows as the number.
fn bound(value: &Scalar) -> String {
    match value.as_integer() {
        Some(n) => n.to_string(),
        None => scalar(value),
    }
}

/// An identify key and what it matches: `apid = 100`, `kind != 0`,
/// `/type in "HK", "HK2"`, `apid in 100..=199`, `apid >= 100`.
pub fn identify(key: &str, value: &IdentifyValue) -> String {
    match value {
        IdentifyValue::Is(value) => format!("{key} = {}", constant(value)),
        IdentifyValue::Set(IdentifySet::Ne { value, .. }) => {
            format!("{key} != {}", constant(value))
        }
        IdentifyValue::Set(IdentifySet::In { values, .. }) => {
            let values: Vec<String> = values.iter().map(constant).collect();
            format!("{key} in {}", values.join(", "))
        }
        IdentifyValue::Set(IdentifySet::Range { min, max, .. }) => match (min, max) {
            (Some(min), Some(max)) => format!("{key} in {}..={}", bound(min), bound(max)),
            (Some(min), None) => format!("{key} >= {}", bound(min)),
            (None, Some(max)) => format!("{key} <= {}", bound(max)),
            (None, None) => format!("{key} any"),
        },
        _ => format!("{key} {}", ir(value)),
    }
}

/// `bits 16..24`, `bytes 4..16 hex`, `metadata apid`, `path /id`, `fixed
/// SAT1`.
pub fn locator(locator: &Locator) -> String {
    match locator {
        Locator::Bits {
            offset_bits,
            size_bits,
            ..
        } => {
            let end = u64::from(*offset_bits) + u64::from(*size_bits);
            format!("bits {offset_bits}..{end}")
        }
        Locator::Bytes {
            offset_bits,
            bytes,
            form,
            ..
        } => {
            let start = u64::from(*offset_bits / 8);
            format!("bytes {start}..{} {form}", start + u64::from(*bytes))
        }
        Locator::Metadata { name, .. } => format!("metadata {name}"),
        Locator::Path { pointer, .. } => format!("path {pointer}"),
        Locator::Fixed { value, .. } => format!("fixed {value}"),
        other => ir(other),
    }
}

/// How a set finds event time: `CUC 4+2 bytes at bit 0 from
/// 2000-01-01T00:00:00Z (tai)`, `seconds since boot`.
pub fn time(time: &Time) -> String {
    match time {
        Time::Cuc {
            offset_bits,
            coarse_bytes,
            fine_bytes,
            epoch,
            scale,
            ..
        } => format!(
            "CUC {coarse_bytes}+{fine_bytes} bytes at bit {offset_bits} from {epoch} ({})",
            ir(scale)
        ),
        Time::Iso8601 { pointer, .. } => format!("ISO 8601 text at {pointer}"),
        Time::Boot { unit, .. } => format!("{} since boot", ir(unit)),
        Time::Elapsed {
            unit, epoch, scale, ..
        } => format!("{} since {epoch} ({})", ir(unit), ir(scale)),
        Time::Gps {
            unit, week_field, ..
        } => format!("GPS week in {week_field}, {} of week", ir(unit)),
        other => ir(other),
    }
}

/// `exact 12 bytes`, `at least 4 bytes`, `length PacketLength + 7 bytes`.
pub fn length(length: &Length) -> String {
    match length {
        Length::Exact { bytes, .. } => format!("exact {bytes} bytes"),
        Length::AtLeast { bytes, .. } => format!("at least {bytes} bytes"),
        Length::Field(from) => format!("length {} bytes", from_field(from)),
        other => ir(other),
    }
}

/// `n == 0`, `mode in ["A", "B"]`, `a == 1 and not (b == 2 or c == 3)`.
pub fn condition(condition: &Condition) -> String {
    let joined = |conditions: &[Condition], with: &str| {
        let parts: Vec<String> = conditions.iter().map(nested).collect();
        parts.join(with)
    };
    match condition {
        Condition::Compare {
            field, op, value, ..
        } => format!("{field} {} {}", operator(*op), scalar(value)),
        Condition::In { field, values, .. } => {
            let values: Vec<String> = values.iter().map(scalar).collect();
            format!("{field} in [{}]", values.join(", "))
        }
        Condition::All { conditions, .. } => joined(conditions, " and "),
        Condition::Any { conditions, .. } => joined(conditions, " or "),
        Condition::Not {
            condition: inner, ..
        } => format!("not ({})", self::condition(inner)),
        other => ir(other),
    }
}

/// `==`, `<=`, `has any bits of`.
fn operator(op: CompareOp) -> String {
    match op.as_str() {
        "eq" => "==".to_string(),
        "ne" => "!=".to_string(),
        "lt" => "<".to_string(),
        "le" => "<=".to_string(),
        "gt" => ">".to_string(),
        "ge" => ">=".to_string(),
        "mask_any" => "has any bits of".to_string(),
        "mask_all" => "has all bits of".to_string(),
        other => other.to_string(),
    }
}

/// `critical`, `critical (Fires the main engine)`.
pub fn significance(significance: &Significance) -> String {
    match &significance.reason {
        Some(reason) => format!("{} ({reason})", significance.level.as_str()),
        None => significance.level.as_str().to_string(),
    }
}

/// `accepted "ack": packet ACK arrives, 0 to 2000 ms after release`.
pub fn verifier(verifier: &Verifier) -> String {
    let name = verifier.name.as_ref().map_or_else(String::new, |name| {
        format!(" {}", Value::String(name.clone()))
    });
    let window = &verifier.window;
    let from = match window.relative_to {
        WindowStart::Release => "release",
        WindowStart::LastPassed => "the last verifier passed",
        _ => window.relative_to.as_str(),
    };
    format!(
        "{}{name}: {}, {} to {} ms after {from}",
        verifier.stage.as_str(),
        verifier_condition(&verifier.when),
        window.start_ms,
        window.stop_ms
    )
}

/// `mode == "SAFE"`, `packet ACK arrives`, `burns rises by 1 or more`.
pub fn verifier_condition(condition: &VerifierCondition) -> String {
    let joined = |conditions: &[VerifierCondition], with: &str| {
        let parts: Vec<String> = conditions
            .iter()
            .map(|inner| match inner {
                VerifierCondition::All { .. } | VerifierCondition::Any { .. } => {
                    format!("({})", verifier_condition(inner))
                }
                _ => verifier_condition(inner),
            })
            .collect();
        parts.join(with)
    };
    match condition {
        VerifierCondition::Compare {
            param, op, value, ..
        } => {
            format!("{param} {} {}", operator(*op), literal(value))
        }
        VerifierCondition::All { conditions, .. } => joined(conditions, " and "),
        VerifierCondition::Any { conditions, .. } => joined(conditions, " or "),
        VerifierCondition::Packet { packet, .. } => format!("packet {packet} arrives"),
        VerifierCondition::Change { param, by, .. } if *by < 0.0 => {
            format!("{param} falls by {} or more", -by)
        }
        VerifierCondition::Change { param, by, .. } => format!("{param} rises by {by} or more"),
        other => ir(other),
    }
}

/// A value as the IR writes it, text in quotes: `"SAFE"`, `6.5`, `true`.
fn literal(value: &Literal) -> String {
    match value {
        Literal::Str(text) => Value::String(text.clone()).to_string(),
        other => ir(other),
    }
}

/// A condition inside another, in parentheses when it combines several.
fn nested(inner: &Condition) -> String {
    match inner {
        Condition::All { .. } | Condition::Any { .. } => format!("({})", condition(inner)),
        _ => condition(inner),
    }
}

/// `linear scale 0.001 offset 0`, `polynomial 1 + 0.5*x + 2*x^2`,
/// `states OFF=0, ON=1`, `table of 5 points`, `time: s since
/// 1958-01-01T00:00:00Z on tai in steps of 2^-16 s`, `piecewise (x < 0:
/// linear scale 0.5 offset 0; 0 <= x < 100: polynomial 1 + 2*x)`.
pub fn conversion(conversion: &Conversion) -> String {
    match conversion {
        Conversion::Linear { scale, offset, .. } => format!("linear scale {scale} offset {offset}"),
        Conversion::Poly { coefficients, .. } => {
            let terms: Vec<String> = coefficients
                .iter()
                .enumerate()
                .map(|(power, c)| match power {
                    0 => c.to_string(),
                    1 => format!("{c}*x"),
                    _ => format!("{c}*x^{power}"),
                })
                .collect();
            format!("polynomial {}", terms.join(" + "))
        }
        Conversion::States { states, .. } => {
            let states: Vec<String> = states
                .iter()
                .map(|state| match &state.raw {
                    // A wide raw value is an integer written as a string.
                    Scalar::Int(n) => format!("{}={n}", state.name),
                    Scalar::Str(text) => format!("{}={text}", state.name),
                })
                .collect();
            format!("states {}", states.join(", "))
        }
        Conversion::Table {
            points,
            interpolation,
            ..
        } => {
            let step = interpolation.as_ref().is_some_and(|i| ir(i) == "step");
            let kind = if step { "step table" } else { "table" };
            format!("{kind} of {} points", points.len())
        }
        Conversion::Spline { points, .. } => format!("spline through {} points", points.len()),
        Conversion::Time {
            epoch: Some(epoch),
            scale: Some(scale),
            unit: Some(unit),
            fraction_bits,
            ..
        } => {
            let steps = fraction_bits.map_or_else(String::new, |bits| {
                format!(" in steps of 2^-{bits} {}", unit.as_str())
            });
            format!(
                "time: {} since {epoch} on {}{steps}",
                unit.as_str(),
                scale.as_str()
            )
        }
        Conversion::Time {
            epoch: None,
            scale: None,
            unit: None,
            fraction_bits: None,
            ..
        } => "time from RFC 3339 text".to_string(),
        Conversion::Piecewise { segments, .. } => {
            let segments: Vec<String> = segments
                .iter()
                .map(|segment| {
                    format!(
                        "{}: {}",
                        ends(segment),
                        self::conversion(&segment.conversion)
                    )
                })
                .collect();
            format!("piecewise ({})", segments.join("; "))
        }
        other => ir(other),
    }
}

/// The raw values `x` a segment holds: `0 <= x < 100`, or the one end it
/// has, as `x > 0`.
fn ends(segment: &Segment) -> String {
    let lower = match (segment.min, segment.above) {
        (Some(min), _) => Some((min, "<=", ">=")),
        (None, Some(above)) => Some((above, "<", ">")),
        (None, None) => None,
    };
    let upper = match (segment.max, segment.below) {
        (Some(max), _) => Some((max, "<=")),
        (None, Some(below)) => Some((below, "<")),
        (None, None) => None,
    };
    match (lower, upper) {
        (Some((low, before, _)), Some((high, after))) => format!("{low} {before} x {after} {high}"),
        (Some((low, _, alone)), None) => format!("x {alone} {low}"),
        (None, Some((high, after))) => format!("x {after} {high}"),
        (None, None) => "any x".to_string(),
    }
}

/// `n`, or `n * 2 + 1` with its adjustment.
fn from_field(from: &FromField) -> String {
    let mut text = from.field.clone();
    if let Some(multiply) = from.multiply {
        text.push_str(&format!(" * {multiply}"));
    }
    match from.add {
        Some(add) if add < 0 => text.push_str(&format!(" - {}", add.unsigned_abs())),
        Some(add) => text.push_str(&format!(" + {add}")),
        None => {}
    }
    text
}

/// A scalar's type: `uint16`, `float32`, `bool`, `string(8)`,
/// `string(8, ..0x00)` (ending at the first NUL), `string(16, size uint8)`
/// (after a size tag), `bytes(n)`, `string(n, ..0x00)`, `string(..0x00)`,
/// `bytes(to the end)`, with its signed form when it isn't two's
/// complement (`int12 sign-magnitude`), and ` le` or ` be` when it names
/// its own byte order (a string's or bytes value's is its size tag's).
fn scalar_type(
    ty: &mdl::ir::ScalarType,
    size_bits: Option<u32>,
    length: Option<&ByteLength>,
    signed: Option<&mdl::ir::Signed>,
    byte_order: Option<&mdl::ir::ByteOrder>,
) -> String {
    let name = ir(ty);
    let mut text = match (name.as_str(), length) {
        ("string" | "bytes", Some(length)) => {
            let buffer = match length {
                ByteLength::Fixed { bytes, .. } => Some(bytes.to_string()),
                ByteLength::Field { from, .. } => Some(from_field(from)),
                _ => None,
            };
            let length = match (buffer, length) {
                (Some(buffer), length) => {
                    match (length.buffer_terminator(), length.leading_size_bits()) {
                        (Some(byte), _) => format!("{buffer}, ..0x{byte:02x}"),
                        (None, Some(bits)) => format!("{buffer}, size uint{bits}"),
                        (None, None) => buffer,
                    }
                }
                (None, ByteLength::Terminator { byte, .. }) => format!("..0x{byte:02x}"),
                (None, ByteLength::Remaining { .. }) => TO_THE_END.to_string(),
                (None, other) => ir(other),
            };
            format!("{name}({length})")
        }
        ("bool", _) => name,
        (_, _) => match size_bits {
            Some(bits) => format!("{name}{bits}"),
            None => name,
        },
    };
    match signed.map(ir).as_deref() {
        Some("sign_magnitude") => text.push_str(" sign-magnitude"),
        Some("ones_complement") => text.push_str(" ones' complement"),
        _ => {}
    }
    match byte_order.map(ir).as_deref() {
        Some("little") => text.push_str(" le"),
        Some("big") => text.push_str(" be"),
        _ => {}
    }
    text
}

fn element_type(element: &Element) -> String {
    match element {
        Element::Scalar(scalar) => scalar_element(scalar),
        Element::Struct { name, .. } => format!("struct {name}"),
        other => ir(other),
    }
}

fn scalar_element(element: &ScalarElement) -> String {
    scalar_type(
        &element.ty,
        element.size_bits,
        element.length.as_ref(),
        element.signed.as_ref(),
        element.byte_order.as_ref(),
    )
}

/// An entry's type: `uint16`, `struct xy`, `uint8 x n`, `uint16 x 4 x 3`
/// (an array of arrays, its own count first), `struct cell[]`, `uint8[][]`,
/// `crc16`, `iso8473`, `padding`, `align`.
pub fn entry_type(entry: &Entry) -> String {
    match entry {
        Entry::Field(field) => scalar_type(
            &field.ty,
            field.size_bits,
            field.length.as_ref(),
            field.signed.as_ref(),
            field.byte_order.as_ref(),
        ),
        Entry::Array(array) => {
            let element = element_type(array.element.innermost());
            let counts = array.counts();
            // A self-describing array: every element the payload has, at
            // every level.
            if array.count.is_none() {
                return format!("{element}{}", "[]".repeat(counts.len()));
            }
            let counts: Vec<String> = counts
                .into_iter()
                .map(|count| match count {
                    Some(Count::Fixed { count, .. }) => count.to_string(),
                    Some(Count::Field(from)) => from_field(from),
                    Some(Count::Remaining { .. }) => format!("({TO_THE_END})"),
                    Some(other) => ir(other),
                    None => "[]".to_string(),
                })
                .collect();
            format!("{element} x {}", counts.join(" x "))
        }
        Entry::Struct(entry) => format!("struct {}", entry.struct_type),
        Entry::Padding(_) => "padding".to_string(),
        Entry::Align(_) => "align".to_string(),
        Entry::Checksum(checksum) => {
            // The algorithm's kind, with its width when it has a choice of
            // widths (`crc16`, `sum8`); `xor` and `iso8473` have one. ` le`
            // or ` be` when it names its own byte order, as a field does.
            let algorithm = serde_json::to_value(&checksum.algorithm).unwrap_or(Value::Null);
            let kind = algorithm
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("checksum");
            let mut text = match algorithm.get("width") {
                Some(width) => format!("{kind}{width}"),
                None => kind.to_string(),
            };
            match checksum.byte_order.as_ref().map(ir).as_deref() {
                Some("little") => text.push_str(" le"),
                Some("big") => text.push_str(" be"),
                _ => {}
            }
            text
        }
        other => ir(other),
    }
}

/// An entry's name; padding and an align have none.
pub fn entry_name(entry: &Entry) -> Option<&str> {
    match entry {
        Entry::Field(field) => Some(&field.name),
        Entry::Array(array) => Some(&array.name),
        Entry::Struct(entry) => Some(&entry.name),
        Entry::Checksum(checksum) => Some(&checksum.name),
        _ => None,
    }
}

/// Bounds written as `min` and `max` (an argument's range, a list's
/// length): `0..10`, `..255`, `1..`.
pub fn bounds<T: Serialize>(value: &T) -> String {
    let value = serde_json::to_value(value).unwrap_or(Value::Null);
    let end = |key: &str| match value.get(key) {
        Some(Value::Number(n)) => n.as_f64().map_or_else(|| n.to_string(), |f| f.to_string()),
        // An integer past ±(2^53 − 1), which the IR writes as a string.
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    format!("{}..{}", end("min"), end("max"))
}

/// `red low 24, yellow high 30, red high 34`.
pub fn limits(limits: &Limits) -> String {
    let ends = [
        ("red low", limits.red_low),
        ("yellow low", limits.yellow_low),
        ("yellow high", limits.yellow_high),
        ("red high", limits.red_high),
    ];
    let given: Vec<String> = ends
        .iter()
        .filter_map(|(name, value)| value.map(|v| format!("{name} {v}")))
        .collect();
    given.join(", ")
}

/// `16`, `0..2040`, `8..`: bits, or a range of them.
pub fn bits(min: u64, max: Option<u64>) -> String {
    match max {
        Some(max) if max == min => min.to_string(),
        Some(max) => format!("{min}..{max}"),
        None => format!("{min}.."),
    }
}

/// Where an entry starts: its static position; the one bit it always
/// starts at without having a static position, marked [`NOT_STATIC`]; or
/// the range it can start in.
pub fn start(placement: &Placement) -> String {
    match placement.static_offset_bits {
        Some(offset) => offset.to_string(),
        None if placement.start_max_bits == Some(placement.start_min_bits) => {
            format!("{}{NOT_STATIC}", placement.start_min_bits)
        }
        None => bits(placement.start_min_bits, placement.start_max_bits),
    }
}

/// Marks a start that never varies but isn't a static position.
pub const NOT_STATIC: char = '*';

const TO_THE_END: &str = "to the end";

/// The size an entry has when present.
pub fn size(placement: &Placement) -> String {
    bits(placement.size_min_bits, placement.size_max_bits)
}

#[cfg(test)]
mod tests {
    use mdl::ir::{
        ArrayElement, ArrayEntry, ByteLength, ByteOrder, BytesForm, Constant, Conversion, Count,
        Element, Entry, IdentifySet, IdentifyValue, Locator, ScalarElement, ScalarType, Segment,
    };

    use super::{conversion, entry_type, identify, locator, scalar_type};

    #[test]
    fn a_locator_shows_where_it_reads() {
        assert_eq!(locator(&Locator::bits(48, 16)), "bits 48..64");
        assert_eq!(
            locator(&Locator::bytes(32, 12, BytesForm::Hex)),
            "bytes 4..16 hex"
        );
        assert_eq!(
            locator(&Locator::bytes(0, 16, BytesForm::Uuid)),
            "bytes 0..16 uuid"
        );
    }

    #[test]
    fn an_identify_key_shows_what_it_matches() {
        let shown = |value: IdentifyValue| identify("apid", &value);
        assert_eq!(shown(100.into()), "apid = 100");
        assert_eq!(shown(IdentifySet::ne(0).into()), "apid != 0");
        assert_eq!(
            shown(IdentifySet::is_in(vec!["HK".into(), 2.into()]).into()),
            "apid in \"HK\", 2"
        );
        assert_eq!(
            shown(IdentifySet::range(Some(100.into()), Some(199.into())).into()),
            "apid in 100..=199"
        );
        assert_eq!(
            shown(IdentifySet::range(Some(100.into()), None).into()),
            "apid >= 100"
        );
        assert_eq!(
            shown(IdentifySet::range(None, Some(199.into())).into()),
            "apid <= 199"
        );
        // A range's bounds are integers, the wide ones too.
        assert_eq!(
            shown(IdentifySet::range(Some((1_u64 << 60).into()), Some(u64::MAX.into())).into()),
            "apid in 1152921504606846976..=18446744073709551615"
        );
        // A typed integer (IR 2.7) is the number, and its digits as a
        // string are text.
        let wide = || Constant::integer(1 << 60);
        assert_eq!(identify("/n", &wide().into()), "/n = 1152921504606846976");
        assert_eq!(
            identify("/n", &"1152921504606846976".into()),
            "/n = \"1152921504606846976\""
        );
        assert_eq!(
            identify("/n", &IdentifySet::ne(wide()).into()),
            "/n != 1152921504606846976"
        );
        assert_eq!(
            identify("/n", &IdentifySet::is_in(vec![wide(), "x".into()]).into()),
            "/n in 1152921504606846976, \"x\""
        );
    }

    #[test]
    fn an_array_of_arrays_shows_each_count_its_own_first() {
        let mut scalar = ScalarElement::new(ScalarType::Uint);
        scalar.size_bits = Some(16);
        let inner =
            ArrayElement::new(Element::Scalar(scalar.clone())).with_count(Count::field("cols"));
        let mut grid = ArrayEntry::new("grid", Element::Array(inner));
        grid.count = Some(Count::fixed(4));
        assert_eq!(entry_type(&Entry::Array(grid)), "uint16 x 4 x cols");
        // A self-describing one has every element the payload has.
        let json = ArrayEntry::new(
            "m",
            Element::Array(ArrayElement::new(Element::Array(ArrayElement::new(
                Element::struct_type("cell"),
            )))),
        );
        assert_eq!(entry_type(&Entry::Array(json)), "struct cell[][][]");
    }

    #[test]
    fn a_piecewise_conversion_shows_each_segments_ends() {
        let shown = |[min, above, max, below]: [Option<f64>; 4]| {
            let mut segment = Segment::new(Conversion::linear(2.0, 1.0));
            (segment.min, segment.above) = (min, above);
            (segment.max, segment.below) = (max, below);
            conversion(&Conversion::piecewise(vec![segment]))
        };
        for (ends, text) in [
            ([Some(0.0), None, Some(10.5), None], "0 <= x <= 10.5"),
            ([Some(0.0), None, None, Some(10.0)], "0 <= x < 10"),
            ([None, Some(-1.0), Some(10.0), None], "-1 < x <= 10"),
            ([None, Some(0.0), None, Some(10.0)], "0 < x < 10"),
            ([Some(5.0), None, None, None], "x >= 5"),
            ([None, Some(5.0), None, None], "x > 5"),
            ([None, None, Some(5.0), None], "x <= 5"),
            ([None, None, None, Some(5.0)], "x < 5"),
        ] {
            assert_eq!(
                shown(ends),
                format!("piecewise ({text}: linear scale 2 offset 1)")
            );
        }
    }

    #[test]
    fn a_buffer_shows_its_terminator_or_size_tag() {
        let shown = |ty: ScalarType, length: ByteLength, order: Option<ByteOrder>| {
            scalar_type(&ty, None, Some(&length), None, order.as_ref())
        };
        assert_eq!(
            shown(ScalarType::String, ByteLength::fixed_terminated(8, 0), None),
            "string(8, ..0x00)"
        );
        assert_eq!(
            shown(
                ScalarType::String,
                ByteLength::fixed_leading(16, 16),
                Some(ByteOrder::Little)
            ),
            "string(16, size uint16) le"
        );
        assert_eq!(
            shown(
                ScalarType::String,
                ByteLength::field_terminated("n", 0),
                None
            ),
            "string(n, ..0x00)"
        );
        assert_eq!(
            shown(ScalarType::Bytes, ByteLength::field_leading("n", 8), None),
            "bytes(n, size uint8)"
        );
    }
}
