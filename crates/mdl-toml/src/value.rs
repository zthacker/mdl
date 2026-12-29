//! TOML values as the JSON values of the IR, with each value's span
//! recorded under its JSON Pointer.

use mdl::diagnostics::escape_pointer_token;
use mdl::source::{SourceDiagnostic, SourceFile, SourceMap, Span};
use serde_json::{Map, Number, Value};
use toml::Spanned;
use toml::de::{DeInteger, DeValue};
use toml::value::{Datetime, Offset};

use crate::Code;

/// The largest integer every JSON implementation reads exactly. The IR
/// writes wider ones as decimal strings.
const MAX_SAFE_INTEGER: i128 = (1 << 53) - 1;

/// The one member of an integer typed as one (IR 2.7).
const TYPED_INTEGER: &str = "integer";

/// Whether `pointer` is a constant a JSON Pointer identify key compares:
/// the key's value, a `ne`'s `value` or one of an `in`'s `values`
/// (`/sets/0/packets/1/identify/~1type/values/0`). A range's bounds are
/// integers however they're written.
fn at_pointer_key(pointer: &str) -> bool {
    let tokens: Vec<&str> = pointer.split('/').skip(1).collect();
    let ["sets", _, "packets", _, "identify", key, within @ ..] = tokens.as_slice() else {
        return false;
    };
    // A key that is a JSON Pointer starts with `/`, `~1` in a token.
    key.starts_with("~1") && matches!(within, [] | ["value"] | ["values", _])
}

/// Whether `pointer` is a set's version (`/sets/0/version`), which a
/// `path` version locator compares exactly.
fn at_set_version(pointer: &str) -> bool {
    let tokens: Vec<&str> = pointer.split('/').skip(1).collect();
    matches!(tokens.as_slice(), ["sets", _, "version"])
}

/// A wide integer as the IR types it (IR 2.7).
pub(crate) fn typed_integer(digits: &str) -> Value {
    let mut typed = Map::new();
    typed.insert(TYPED_INTEGER.to_string(), Value::String(digits.to_string()));
    Value::Object(typed)
}

/// Where a typed integer's text is, under the pointer of the value it is.
pub(crate) fn typed_integer_pointer(pointer: &str) -> String {
    format!("{pointer}/{TYPED_INTEGER}")
}

/// Converts the values of one file.
pub(crate) struct Converter<'a, 'm> {
    pub(crate) file: SourceFile<'a>,
    pub(crate) map: &'m mut SourceMap,
    pub(crate) errors: &'m mut Vec<SourceDiagnostic>,
    /// Each set version written as an integer past ±(2^53 - 1), by its
    /// pointer: the decimal string until the files are merged, when a
    /// family that reads versions at a pointer makes it the typed integer.
    pub(crate) wide_versions: &'m mut Vec<(String, Span)>,
}

impl Converter<'_, '_> {
    /// `value` as JSON, its span and the spans of everything in it
    /// recorded under `pointer`. A value JSON can't hold is reported and
    /// comes back as null; the bundle isn't built then.
    pub(crate) fn convert(&mut self, value: &Spanned<DeValue<'_>>, pointer: &mut String) -> Value {
        let range = value.span();
        let span = self.file.span(range.start, range.end);
        self.map.insert(pointer.clone(), span);
        match value.get_ref() {
            DeValue::String(text) => Value::String(text.to_string()),
            DeValue::Integer(integer) => self.integer(integer, span, pointer),
            DeValue::Float(float) => self.float(float.as_str(), span),
            DeValue::Boolean(b) => Value::Bool(*b),
            DeValue::Datetime(datetime) => self.instant(datetime, span),
            DeValue::Array(items) => Value::Array(
                items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| self.nested(item, pointer, &index.to_string()))
                    .collect(),
            ),
            DeValue::Table(table) => Value::Object(
                table
                    .iter()
                    .map(|(key, item)| {
                        let key = key.get_ref().to_string();
                        let item = self.nested(item, pointer, &escape_pointer_token(&key));
                        (key, item)
                    })
                    .collect(),
            ),
        }
    }

    fn nested(&mut self, value: &Spanned<DeValue<'_>>, pointer: &mut String, token: &str) -> Value {
        let parent = pointer.len();
        pointer.push('/');
        pointer.push_str(token);
        let converted = self.convert(value, pointer);
        pointer.truncate(parent);
        converted
    }

    /// TOML's 64-bit integers; beyond ±(2^53 - 1), the decimal string the IR
    /// writes them as, or for a JSON Pointer identify key, where a string
    /// is text, the integer typed as one (IR 2.7). A set's version is the
    /// string here, and typed once its family is known to read versions
    /// at a pointer.
    fn integer(&mut self, integer: &DeInteger<'_>, span: Span, pointer: &str) -> Value {
        let written = i128::from_str_radix(integer.as_str(), integer.radix()).ok();
        match written.and_then(|n| i64::try_from(n).ok()) {
            Some(n) if i128::from(n).abs() <= MAX_SAFE_INTEGER => Value::Number(Number::from(n)),
            Some(n) if at_pointer_key(pointer) => {
                self.map.insert(typed_integer_pointer(pointer), span);
                typed_integer(&n.to_string())
            }
            Some(n) => {
                if at_set_version(pointer) {
                    self.wide_versions.push((pointer.to_string(), span));
                }
                Value::String(n.to_string())
            }
            None => {
                // Up to 2^64 - 1 a JSON Pointer still reads an integer,
                // which a string there wouldn't name.
                let instead = match written {
                    Some(n) if at_pointer_key(pointer) && u64::try_from(n).is_ok() => format!(
                        "a string at a JSON Pointer key is text, so write this integer as \
                         {{ integer = \"{n}\" }}"
                    ),
                    Some(n) if at_set_version(pointer) && u64::try_from(n).is_ok() => format!(
                        "write a wider value as a decimal string, or where the family's \
                         version locator is a `path`, which reads a string as text, as \
                         {{ integer = \"{n}\" }}"
                    ),
                    _ => "write a wider value as a decimal string".to_string(),
                };
                self.error(
                    Code::Number,
                    format!("{integer} is outside TOML's 64-bit integers; {instead}"),
                    span,
                )
            }
        }
    }

    fn float(&mut self, text: &str, span: Span) -> Value {
        match text.parse::<f64>().ok().and_then(Number::from_f64) {
            Some(number) => Value::Number(number),
            None => self.error(
                Code::Number,
                format!("{text} isn't a finite number, and the IR's numbers are"),
                span,
            ),
        }
    }

    /// A TOML offset date-time in UTC, written in MDL's one spelling of an
    /// instant: no trailing zeros in the fraction, and `Z`.
    fn instant(&mut self, datetime: &Datetime, span: Span) -> Value {
        let (Some(date), Some(time), Some(offset)) =
            (datetime.date, datetime.time, datetime.offset)
        else {
            return self.error(
                Code::Datetime,
                format!(
                    "{datetime} isn't an instant: write a date, a time and Z, like \
                     2000-01-01T00:00:00Z"
                ),
                span,
            );
        };
        let utc = match offset {
            Offset::Z => true,
            Offset::Custom { minutes } => minutes == 0,
        };
        if !utc {
            return self.error(
                Code::Datetime,
                format!("{datetime} isn't in UTC; write instants in UTC, ending in Z"),
                span,
            );
        }
        // TOML allows both; MDL's instants (`bindings.md` §2) don't.
        if time.second == Some(60) {
            return self.error(
                Code::Datetime,
                format!("{datetime} is a leap second, and MDL instants have none"),
                span,
            );
        }
        if date.year == 0 {
            return self.error(
                Code::Datetime,
                format!("{datetime} is in year 0; MDL instants start at year 0001"),
                span,
            );
        }
        let fraction = match time.nanosecond {
            Some(nanos) if nanos > 0 => {
                let digits = format!("{nanos:09}");
                format!(".{}", digits.trim_end_matches('0'))
            }
            _ => String::new(),
        };
        Value::String(format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{fraction}Z",
            date.year,
            date.month,
            date.day,
            time.hour,
            time.minute,
            time.second.unwrap_or(0)
        ))
    }

    fn error(&mut self, code: Code, message: String, span: Span) -> Value {
        self.errors
            .push(SourceDiagnostic::error(code.as_str(), message).with_span(span));
        Value::Null
    }
}
