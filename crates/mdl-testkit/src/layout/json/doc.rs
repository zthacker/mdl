//! JSON documents as the testkit writes them (`spec/decoding.md` §2.3):
//! a value tree, and a writer that spells each value any way JSON allows
//! while keeping what a reader takes it for. An integer keeps being one
//! (`42`, `42.0`, `4.2e1`, `420E-1`, or a 1 too far past the point for a
//! double to keep, `42.00000000000000001`, whose nearest double is 42; each within
//! ±(2^53 − 1)); a float reads back to the same double; a string's
//! characters come raw or escaped, a character beyond the BMP as a
//! surrogate pair; members come in any order, with any whitespace between
//! tokens.
//!
//! The choices come from [`Spell`], a small generator seeded once per
//! message, so the spellings needn't be drawn one by one as strategies.

/// A JSON value, before it's written.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::layout) enum Doc {
    Null,
    Bool(bool),
    /// An integer, in any spelling that keeps it one.
    Int(i128),
    /// A finite double, in any spelling that reads back as it.
    Float(f64),
    /// A number written exactly so.
    Literal(String),
    Str(String),
    Array(Vec<Doc>),
    /// Members in the order they're written.
    Object(Vec<(String, Doc)>),
}

/// The largest integer every spelling keeps exact: 2^53 − 1 (§2.3).
const SAFE: i128 = (1 << 53) - 1;

/// Where a document's spellings come from: SplitMix64, seeded once.
#[derive(Debug, Clone)]
pub(in crate::layout) struct Spell {
    state: u64,
}

impl Spell {
    pub(in crate::layout) fn new(seed: u64) -> Spell {
        Spell { state: seed }
    }

    fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// One of `n` choices, 0 for none.
    pub(in crate::layout) fn pick(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        (self.next() % n as u64) as usize
    }

    /// Whether a one-in-`n` chance comes up.
    fn chance(&mut self, n: usize) -> bool {
        self.pick(n) == 0
    }

    /// `items` in an order this picks.
    pub(in crate::layout) fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, self.pick(i + 1));
        }
    }
}

/// The document as text.
pub(in crate::layout) fn write(doc: &Doc, spell: &mut Spell) -> String {
    let mut out = String::new();
    space(spell, &mut out);
    value(doc, spell, &mut out);
    space(spell, &mut out);
    out
}

/// Whitespace between tokens: mostly none.
fn space(spell: &mut Spell, out: &mut String) {
    const SPACES: [&str; 5] = [" ", "\n", "\t", "\r\n", "  "];
    if spell.chance(3) {
        out.push_str(SPACES[spell.pick(SPACES.len())]);
    }
}

fn value(doc: &Doc, spell: &mut Spell, out: &mut String) {
    match doc {
        Doc::Null => out.push_str("null"),
        Doc::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Doc::Int(n) => out.push_str(&integer(*n, spell)),
        Doc::Float(x) => out.push_str(&float(*x, spell)),
        Doc::Literal(text) => out.push_str(text),
        Doc::Str(text) => string(text, spell, out),
        Doc::Array(items) => {
            out.push('[');
            for (k, item) in items.iter().enumerate() {
                if k > 0 {
                    space(spell, out);
                    out.push(',');
                }
                space(spell, out);
                value(item, spell, out);
            }
            space(spell, out);
            out.push(']');
        }
        Doc::Object(members) => {
            out.push('{');
            for (k, (name, member)) in members.iter().enumerate() {
                if k > 0 {
                    space(spell, out);
                    out.push(',');
                }
                space(spell, out);
                string(name, spell, out);
                space(spell, out);
                out.push(':');
                space(spell, out);
                value(member, spell, out);
            }
            space(spell, out);
            out.push('}');
        }
    }
}

/// An integer as JSON: its digits, or within ±(2^53 − 1) also with a
/// fraction of zeros, an exponent, or a 1 at the 19th significant digit,
/// which a double (about 17) drops: all keep it an integer (§2.3). 0 may
/// be `-0`, or `1e-400`, whose nearest double is 0.
pub(in crate::layout) fn integer(n: i128, spell: &mut Spell) -> String {
    let plain = n.to_string();
    if n.abs() > SAFE {
        return plain;
    }
    let sign = if n < 0 { "-" } else { "" };
    let digits = n.unsigned_abs().to_string();
    let e = if spell.chance(2) { "e" } else { "E" };
    let plus = if spell.chance(2) { "+" } else { "" };
    match spell.pick(9) {
        0..=2 => plain,
        3 => format!("{plain}.0"),
        4 => format!("{plain}.{}", "0".repeat(1 + spell.pick(3))),
        // One digit before the point: 4.2e1, 4e3.
        5 => {
            let (first, rest) = digits.split_at(1);
            let rest = rest.trim_end_matches('0');
            let exponent = digits.len() - 1;
            if rest.is_empty() {
                format!("{sign}{first}{e}{plus}{exponent}")
            } else {
                format!("{sign}{first}.{rest}{e}{plus}{exponent}")
            }
        }
        _ if n == 0 => {
            const ZEROS: [&str; 6] = ["-0", "0e0", "-0.0", "0.0E+5", "1e-400", "-1e-400"];
            ZEROS[spell.pick(ZEROS.len())].to_string()
        }
        // A zero too many and a negative exponent: 4200e-1.
        6 => format!("{sign}{digits}0{e}-1"),
        // 42.00000000000000001: a 1 at the 19th significant digit, which a
        // double drops, so its nearest double is 42.
        7 => format!(
            "{plain}.{}1",
            "0".repeat(18_usize.saturating_sub(digits.len()))
        ),
        _ => plain,
    }
}

/// A finite double as JSON: Rust's shortest round-trip digits, plain or
/// with an exponent. Negative zero is `-0`, `-0e0` or `-0E0`, which a float
/// field reads as −0.0 (§5.3); a zero may be a number too small for a
/// double, `1e-400` or `-1e-400`, whose nearest double is that zero.
pub(in crate::layout) fn float(x: f64, spell: &mut Spell) -> String {
    if x == 0.0 && spell.chance(4) {
        let sign = if x.is_sign_negative() { "-" } else { "" };
        return format!("{sign}1e-400");
    }
    match spell.pick(4) {
        0 | 1 => format!("{x}"),
        2 => format!("{x:e}"),
        _ => format!("{x:E}"),
    }
}

/// A string as JSON, each character raw or escaped: the ones JSON
/// requires escaped (quote, backslash, controls) as a short escape where
/// one exists or as `\u`, others raw, or as `\u` (a character beyond the
/// BMP as a surrogate pair), and `/` sometimes as `\/`.
pub(in crate::layout) fn string(text: &str, spell: &mut Spell, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        let short = match c {
            '"' => Some("\\\""),
            '\\' => Some("\\\\"),
            '\u{8}' => Some("\\b"),
            '\u{c}' => Some("\\f"),
            '\n' => Some("\\n"),
            '\r' => Some("\\r"),
            '\t' => Some("\\t"),
            '/' => Some("\\/"),
            _ => None,
        };
        let required = c == '"' || c == '\\' || u32::from(c) < 0x20;
        let escaped = required || spell.chance(4);
        if !escaped {
            out.push(c);
        } else if let Some(short) = short.filter(|_| !spell.chance(4)) {
            out.push_str(short);
        } else {
            unicode(c, spell, out);
        }
    }
    out.push('"');
}

/// A character as `\u` escapes: one, or a surrogate pair beyond the BMP,
/// in either case of hex digit.
fn unicode(c: char, spell: &mut Spell, out: &mut String) {
    let upper = spell.chance(2);
    let mut units = [0_u16; 2];
    for unit in c.encode_utf16(&mut units) {
        if upper {
            out.push_str(&format!("\\u{unit:04X}"));
        } else {
            out.push_str(&format!("\\u{unit:04x}"));
        }
    }
}

// ---- Canonical form -----------------------------------------------------------

/// The document in canonical form (`spec/canonical-json.md` §2, and
/// `spec/encoding.md` §5 for integers): no whitespace, each object's
/// members sorted by name as UTF-16 code units, strings as ECMAScript's
/// `JSON.stringify` writes them, a float as `Number.prototype.toString`
/// writes the double, and an integer in exact decimal digits whatever its
/// size. A literal is written as it is.
pub(in crate::layout) fn canonical(doc: &Doc) -> String {
    let mut out = String::new();
    canonical_value(doc, &mut out);
    out
}

fn canonical_value(doc: &Doc, out: &mut String) {
    match doc {
        Doc::Null => out.push_str("null"),
        Doc::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Doc::Int(n) => out.push_str(&n.to_string()),
        Doc::Float(x) => out.push_str(&ecmascript(*x)),
        Doc::Literal(text) => out.push_str(text),
        Doc::Str(text) => stringify(text, out),
        Doc::Array(items) => {
            out.push('[');
            for (k, item) in items.iter().enumerate() {
                if k > 0 {
                    out.push(',');
                }
                canonical_value(item, out);
            }
            out.push(']');
        }
        Doc::Object(members) => {
            let mut sorted: Vec<&(String, Doc)> = members.iter().collect();
            sorted.sort_by_cached_key(|(name, _)| name.encode_utf16().collect::<Vec<u16>>());
            out.push('{');
            for (k, (name, member)) in sorted.into_iter().enumerate() {
                if k > 0 {
                    out.push(',');
                }
                stringify(name, out);
                out.push(':');
                canonical_value(member, out);
            }
            out.push('}');
        }
    }
}

/// A string as `JSON.stringify` writes it: `"` and `\` escaped, the
/// controls with short escapes as those, the other controls as `\u00xx`
/// in lowercase, and every other character as it is.
fn stringify(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A finite double as ECMAScript's `Number.prototype.toString` writes it
/// (ECMA-262 Number::toString, with Note 2): the fewest decimal digits
/// that read back as it, of those the nearest, and of two equally near
/// the even one, laid out by where the point falls. Rust's `{:e}` gives
/// the fewest digits, the nearest of them that read back, but may break a
/// tie the other way. So x is also written exactly rounded to as many
/// digits, which rounds a tie to even, and those digits are taken when
/// they read back as x: next to a power of two the nearest digits can lie
/// past halfway to the nearer neighbour below, and then don't. Both zeros
/// are `0`.
pub(in crate::layout) fn ecmascript(x: f64) -> String {
    if x == 0.0 {
        return "0".to_string();
    }
    let shortest = format!("{:e}", x.abs());
    let count = shortest.split('e').next().map_or(1, |mantissa| {
        mantissa.chars().filter(char::is_ascii_digit).count()
    });
    let nearest = format!("{:.*e}", count.saturating_sub(1), x.abs());
    let scientific = if nearest.parse::<f64>() == Ok(x.abs()) {
        nearest
    } else {
        shortest
    };
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let k = digits.len() as i64;
    // The value is 0.digits × 10^n.
    let n = exponent.parse::<i64>().unwrap_or(0) + 1;
    let sign = if x < 0.0 { "-" } else { "" };
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let e_sign = if e < 0 { "-" } else { "+" };
        if k == 1 {
            format!("{digits}e{e_sign}{}", e.abs())
        } else {
            format!("{}.{}e{e_sign}{}", &digits[..1], &digits[1..], e.abs())
        }
    };
    format!("{sign}{body}")
}
