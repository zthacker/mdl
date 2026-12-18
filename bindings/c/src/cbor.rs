//! The values of `spec/api.md` §1 as CBOR (RFC 8949), which is how a
//! request and a result cross the C ABI: one value each.
//!
//! | Value | CBOR |
//! | --- | --- |
//! | integer | an unsigned or negative integer (major types 0 and 1) |
//! | float | a float; written as 64 bits, read at any width |
//! | boolean | `true` or `false` |
//! | text | a text string |
//! | bytes | a byte string |
//! | instant | tag 1001 (RFC 9581) over `{1: seconds, -9: nanoseconds}`, those two keys only |
//! | absent | `null` |
//! | list | an array |
//! | object | a map with text keys, each once |
//!
//! Lengths are definite. Reading is strict: an indefinite length, another
//! tag, `undefined`, a key that isn't text or comes twice, bytes after the
//! value, or nesting past [`MAX_DEPTH`] is refused, so a writer's mistake
//! is found where it's made.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use mdl::runtime::Value;
use mdl::time::Timestamp;

/// The most items a list or object reserves room for before reading
/// them. A count is only a claim: each level of nesting can make one as
/// large as the bytes left, so what's reserved is bounded here and grows
/// as items are really read.
const RESERVED: usize = 1024;

/// How deep a value may nest: past the deepest raw value a packet's
/// entries can make (`input::DEEPEST`) inside its request, and little
/// enough that a hostile one can't run the stack out.
pub const MAX_DEPTH: usize = 160;

/// RFC 9581's tag for a time, and its map's keys for whole seconds since
/// 1970-01-01T00:00:00Z and the nanoseconds past them.
const TIME_TAG: u64 = 1001;
const SECONDS_KEY: i128 = 1;
const NANOSECONDS_KEY: i128 = -9;

/// Why bytes aren't a value this module reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Malformed {
    /// The offset of the byte the problem is at.
    pub at: usize,
    pub why: &'static str,
}

impl std::fmt::Display for Malformed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at byte {}", self.why, self.at)
    }
}

/// `value` appended to `out`. `None` for an integer outside CBOR's two
/// integer types (below -2^64 or above 2^64 - 1), which no result holds.
pub fn write(value: &Value, out: &mut Vec<u8>) -> Option<()> {
    match value {
        Value::Integer(n) => integer(*n, out)?,
        Value::Float(f) => {
            out.push(0xfb);
            out.extend_from_slice(&f.to_bits().to_be_bytes());
        }
        Value::Bool(b) => out.push(if *b { 0xf5 } else { 0xf4 }),
        Value::Text(text) => {
            head(3, text.len() as u64, out);
            out.extend_from_slice(text.as_bytes());
        }
        Value::Bytes(bytes) => {
            head(2, bytes.len() as u64, out);
            out.extend_from_slice(bytes);
        }
        Value::Instant(at) => {
            head(6, TIME_TAG, out);
            head(5, 2, out);
            integer(SECONDS_KEY, out)?;
            integer(i128::from(at.seconds()), out)?;
            integer(NANOSECONDS_KEY, out)?;
            integer(i128::from(at.nanos()), out)?;
        }
        Value::Absent => out.push(0xf6),
        Value::List(items) => {
            head(4, items.len() as u64, out);
            for item in items {
                write(item, out)?;
            }
        }
        Value::Object(entries) => {
            head(5, entries.len() as u64, out);
            for (key, value) in entries {
                head(3, key.len() as u64, out);
                out.extend_from_slice(key.as_bytes());
                write(value, out)?;
            }
        }
    }
    Some(())
}

fn integer(n: i128, out: &mut Vec<u8>) -> Option<()> {
    if n >= 0 {
        head(0, u64::try_from(n).ok()?, out);
    } else {
        head(1, u64::try_from(-1 - n).ok()?, out);
    }
    Some(())
}

/// A data item's head: its major type and argument, in the shortest form.
fn head(major: u8, argument: u64, out: &mut Vec<u8>) {
    let major = major << 5;
    match argument {
        0..=23 => out.push(major | argument as u8),
        24..=0xff => out.extend_from_slice(&[major | 24, argument as u8]),
        0x100..=0xffff => {
            out.push(major | 25);
            out.extend_from_slice(&(argument as u16).to_be_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            out.push(major | 26);
            out.extend_from_slice(&(argument as u32).to_be_bytes());
        }
        _ => {
            out.push(major | 27);
            out.extend_from_slice(&argument.to_be_bytes());
        }
    }
}

/// The one value `bytes` holds.
pub fn read(bytes: &[u8]) -> Result<Value, Malformed> {
    let mut reader = Reader { bytes, at: 0 };
    let value = reader.value(0)?;
    if reader.at != bytes.len() {
        return Err(reader.malformed("bytes after the value"));
    }
    Ok(value)
}

struct Reader<'b> {
    bytes: &'b [u8],
    at: usize,
}

impl<'b> Reader<'b> {
    fn malformed(&self, why: &'static str) -> Malformed {
        Malformed { at: self.at, why }
    }

    fn take(&mut self, count: usize) -> Result<&'b [u8], Malformed> {
        let end = self
            .at
            .checked_add(count)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| self.malformed("the value is cut short"))?;
        let taken = &self.bytes[self.at..end];
        self.at = end;
        Ok(taken)
    }

    /// The next item's major type, its additional information, and its
    /// argument where it has one (not for an indefinite length or a float).
    fn head(&mut self) -> Result<(u8, u8, u64), Malformed> {
        let first = self.take(1)?[0];
        let (major, info) = (first >> 5, first & 0x1f);
        let argument = match info {
            0..=23 => u64::from(info),
            24 => u64::from(self.take(1)?[0]),
            25 => u64::from(u16::from_be_bytes(self.array()?)),
            26 => u64::from(u32::from_be_bytes(self.array()?)),
            27 => u64::from_be_bytes(self.array()?),
            28..=30 => {
                self.at -= 1;
                return Err(self.malformed("a reserved value"));
            }
            _ if major == 7 => 0,
            _ => {
                self.at -= 1;
                return Err(self.malformed("an indefinite length, which isn't read"));
            }
        };
        Ok((major, info, argument))
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        let mut array = [0; N];
        array.copy_from_slice(self.take(N)?);
        Ok(array)
    }

    /// A length as a count this machine can hold; what it counts is
    /// checked against the bytes left as it's read.
    fn length(&self, argument: u64) -> Result<usize, Malformed> {
        usize::try_from(argument).map_err(|_| self.malformed("the value is cut short"))
    }

    fn value(&mut self, depth: usize) -> Result<Value, Malformed> {
        if depth > MAX_DEPTH {
            return Err(self.malformed("nested too deep"));
        }
        let start = self.at;
        let (major, info, argument) = self.head()?;
        let at_start = |why| Malformed { at: start, why };
        match major {
            0 => Ok(Value::Integer(i128::from(argument))),
            1 => Ok(Value::Integer(-1 - i128::from(argument))),
            2 => {
                let length = self.length(argument)?;
                Ok(Value::Bytes(self.take(length)?.to_vec()))
            }
            3 => self.text(argument).map(Value::Text),
            4 => {
                let count = self.length(argument)?;
                // Each item takes a byte at least, so a count past the
                // bytes left is cut short, and nothing is reserved for it.
                if count > self.bytes.len() - self.at {
                    return Err(self.malformed("the value is cut short"));
                }
                let mut items = Vec::with_capacity(count.min(RESERVED));
                for _ in 0..count {
                    items.push(self.value(depth + 1)?);
                }
                Ok(Value::List(items))
            }
            5 => {
                let count = self.length(argument)?;
                if count > (self.bytes.len() - self.at) / 2 {
                    return Err(self.malformed("the value is cut short"));
                }
                let mut entries: Vec<(String, Value)> = Vec::with_capacity(count.min(RESERVED));
                let mut seen = BTreeSet::new();
                for _ in 0..count {
                    let key_at = self.at;
                    let (major, _, argument) = self.head()?;
                    if major != 3 {
                        return Err(Malformed {
                            at: key_at,
                            why: "a map's key that isn't text",
                        });
                    }
                    let key = self.text(argument)?;
                    if !seen.insert(key.clone()) {
                        return Err(Malformed {
                            at: key_at,
                            why: "a map's key given twice",
                        });
                    }
                    let value = self.value(depth + 1)?;
                    entries.push((key, value));
                }
                Ok(Value::Object(entries))
            }
            6 if argument == TIME_TAG => self.instant(start),
            6 => Err(at_start("a tag other than 1001, a time")),
            _ => match info {
                20 => Ok(Value::Bool(false)),
                21 => Ok(Value::Bool(true)),
                22 => Ok(Value::Absent),
                25 => Ok(Value::Float(half(argument as u16))),
                26 => Ok(Value::Float(f64::from(f32::from_bits(argument as u32)))),
                27 => Ok(Value::Float(f64::from_bits(argument))),
                _ => Err(at_start("a simple value other than false, true and null")),
            },
        }
    }

    fn text(&mut self, argument: u64) -> Result<String, Malformed> {
        let length = self.length(argument)?;
        let start = self.at;
        let bytes = self.take(length)?;
        match std::str::from_utf8(bytes) {
            Ok(text) => Ok(text.to_string()),
            Err(_) => Err(Malformed {
                at: start,
                why: "text that isn't UTF-8",
            }),
        }
    }

    /// The instant a time tag's map gives: whole seconds, and nanoseconds
    /// below a second where it has them, in either order and nothing else.
    fn instant(&mut self, start: usize) -> Result<Value, Malformed> {
        let wrong = Malformed {
            at: start,
            why: "a time that isn't {1: seconds, -9: nanoseconds below a second}",
        };
        let (major, _, count) = self.head()?;
        if major != 5 || count == 0 || count > 2 {
            return Err(wrong);
        }
        let (mut seconds, mut nanos) = (None, None);
        for _ in 0..count {
            let key = self.integer().ok_or_else(|| wrong.clone())?;
            let value = self.integer().ok_or_else(|| wrong.clone())?;
            let slot = match key {
                SECONDS_KEY => &mut seconds,
                NANOSECONDS_KEY => &mut nanos,
                _ => return Err(wrong),
            };
            if slot.replace(value).is_some() {
                return Err(wrong);
            }
        }
        let seconds = seconds.and_then(|seconds| i64::try_from(seconds).ok());
        let nanos = u32::try_from(nanos.unwrap_or(0)).ok();
        match (seconds, nanos) {
            (Some(seconds), Some(nanos)) => Timestamp::new(seconds, nanos)
                .map(Value::Instant)
                .ok_or(wrong),
            _ => Err(wrong),
        }
    }

    /// The next item, if it's an integer.
    fn integer(&mut self) -> Option<i128> {
        match self.head().ok()? {
            (0, _, argument) => Some(i128::from(argument)),
            (1, _, argument) => Some(-1 - i128::from(argument)),
            _ => None,
        }
    }
}

/// The double a 16-bit float is, exactly: its fraction scaled by a power
/// of two, which no rounding touches, and a NaN with its payload kept.
fn half(bits: u16) -> f64 {
    let sign = u64::from(bits >> 15) << 63;
    let exponent = i32::from((bits >> 10) & 0x1f);
    let fraction = u64::from(bits & 0x3ff);
    if exponent == 31 {
        // An infinity, or a NaN: the same fraction bits at a double's top.
        return f64::from_bits(sign | 0x7ff0_0000_0000_0000 | (fraction << 42));
    }
    // 2^power, written as a double's bits: every power here is a normal
    // double's exponent.
    let two_to = |power: i32| f64::from_bits(((1023 + power) as u64) << 52);
    let magnitude = match exponent {
        0 => fraction as f64 * two_to(-24),
        _ => (fraction + 1024) as f64 * two_to(exponent - 25),
    };
    f64::from_bits(magnitude.to_bits() | sign)
}

#[cfg(test)]
mod tests;
