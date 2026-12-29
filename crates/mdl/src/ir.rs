//! The MDL IR, version 2: the data contract between frontends, the
//! compiler and every implementation that reads artifacts.
//!
//! This module only defines shapes. Whether a document *means* something
//! (names resolve, fields don't overlap, units match the catalog) is the
//! validator's job; it then compiles a valid document into a typed program.
//! So the IR favours a flat, explicit JSON form that any language can
//! produce, over Rust types that make every bad combination
//! unrepresentable.
//!
//! # The JSON contract
//!
//! - Every enum with data is tagged with `"kind"` (`{"kind": "bits", ...}`);
//!   artifacts are tagged with `"artifact"`.
//! - Names are snake_case.
//! - **Strict reading:** unknown fields are errors, everywhere. A reader that
//!   skipped a field it didn't understand (a `when` condition, say) would
//!   silently decode wrong values, and dropping it would change the
//!   artifact's canonical bytes and therefore its identity.
//! - **Typed reading is invariant under canonicalization:** a document and
//!   its canonical form (RFC 8785) are read identically. `16.0` in an
//!   integer field is read as `16`, because that is its canonical text.
//! - **Normal form:** an absent optional value is omitted (never `null`),
//!   and an empty optional list or map is omitted. **Artifacts must be in
//!   normal form**, so an artifact's identity is a function of its value:
//!   two spellings of the same value can't get two digests. Bundles, which
//!   aren't content-addressed, may also use `null` or empty collections.
//!   Lists documented as *required* must be non-empty in a valid document,
//!   so `[]` never appears in one.
//! - **Versions are `"major.minor"`.** Each document records the lowest IR
//!   version that can read it. A minor version adds optional features, and
//!   a reader refuses a document whose minor version is newer than its own,
//!   instead of misreading it.
//! - Integers the IR means as integers are JSON numbers within ±(2^53 − 1).
//!   Wider constants are decimal strings ([`Scalar`]).
//! - Floats are finite. Writing NaN or infinity is an error, not `null`.
//!
//! **Read artifacts with [`crate::read`].** Plain `serde_json` on these
//! types skips the duplicate-key, integer, version and canonical-form checks
//! the contract requires, and loses error locations.
//!
//! # Rust API stability
//!
//! Structs are `#[non_exhaustive]` and enum variants that carry data are
//! too, so a future optional field is a non-breaking addition. Build
//! structs with `new(...)` and set optional fields afterwards; build
//! variants with their constructor functions:
//!
//! ```
//! use mdl::ir::{Conversion, Field, ScalarType};
//! let mut field = Field::new("bus_mv", ScalarType::Uint);
//! field.size_bits = Some(16);
//! field.conversion = Some(Conversion::linear(0.001, 0.0));
//! field.unit = Some("V".into());
//! ```
//!
//! Struct literals don't compile outside this crate, which is what keeps
//! adding a field non-breaking:
//!
//! ```compile_fail,E0639
//! use mdl::ir::Conversion;
//! let scale = Conversion::Linear { scale: 0.001, offset: 0.0 };
//! ```
//!
//! ```compile_fail,E0639
//! use mdl::ir::Count;
//! let count = Count::Remaining {};
//! ```

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use sha2::Sha256;

use crate::diagnostics::escape_pointer_token;
use crate::units::{self, Unit};

// ---- Versions ------------------------------------------------------------------

/// An IR version, written `"major.minor"` in JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IrVersion {
    pub major: u16,
    pub minor: u16,
}

impl IrVersion {
    /// The newest version this build reads and writes.
    pub const CURRENT: IrVersion = IrVersion { major: 2, minor: 7 };

    /// IR 2.0, which has every feature but those a [`Need`] names.
    pub const V2_0: IrVersion = IrVersion { major: 2, minor: 0 };

    pub const fn new(major: u16, minor: u16) -> Self {
        IrVersion { major, minor }
    }

    /// Can a reader at version `self` read a document that needs `needed`?
    /// Same major version, and no newer minor version.
    pub fn can_read(self, needed: IrVersion) -> bool {
        needed.major == self.major && needed.minor <= self.minor
    }
}

impl fmt::Display for IrVersion {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

impl FromStr for IrVersion {
    type Err = String;

    /// Exactly `major.minor`: decimal digits, no sign, no leading zeros,
    /// so every version has one spelling (and one canonical form).
    fn from_str(text: &str) -> Result<Self, String> {
        let bad = || format!("{text:?} is not an IR version like \"2.0\"");
        let (major, minor) = text.split_once('.').ok_or_else(bad)?;
        let part = |p: &str| -> Result<u16, String> {
            let digits_only = !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
            let no_leading_zero = p == "0" || !p.starts_with('0');
            if digits_only && no_leading_zero {
                p.parse().map_err(|_| bad())
            } else {
                Err(bad())
            }
        };
        Ok(IrVersion::new(part(major)?, part(minor)?))
    }
}

impl Serialize for IrVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for IrVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(de::Error::custom)
    }
}

// ---- Scalars ---------------------------------------------------------------------

/// A constant in a definition: an identification value, a sentinel, a set
/// version, a condition operand. An integer is a JSON number within
/// ±(2^53 − 1) (validation enforces the range); anything else, including a
/// wider integer such as a `u64` sentinel, is a string that validation
/// interprets in context.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scalar {
    Int(i64),
    Str(String),
}

impl Serialize for Scalar {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Scalar::Int(n) => serializer.serialize_i64(*n),
            Scalar::Str(s) => serializer.serialize_str(s),
        }
    }
}

impl<'de> Deserialize<'de> for Scalar {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ScalarVisitor)
    }
}

struct ScalarVisitor;

impl Visitor<'_> for ScalarVisitor {
    type Value = Scalar;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an integer or a string")
    }

    fn visit_i64<E>(self, n: i64) -> Result<Scalar, E> {
        Ok(Scalar::Int(n))
    }

    fn visit_u64<E: de::Error>(self, n: u64) -> Result<Scalar, E> {
        i64::try_from(n).map(Scalar::Int).map_err(|_| {
            E::custom(format!(
                "integer {n} is too large for a JSON number here; write it as the string \"{n}\""
            ))
        })
    }

    fn visit_f64<E: de::Error>(self, n: f64) -> Result<Scalar, E> {
        // An integral value arrives here when it's beyond the 64-bit range
        // (canonical JSON reads such integer text as a double).
        if n.fract() == 0.0 {
            Err(E::custom(format!(
                "integer {n} is outside the 64-bit range; write it as a string"
            )))
        } else {
            Err(E::custom(format!(
                "expected an integer or a string, got a number with a fraction ({n})"
            )))
        }
    }

    fn visit_str<E>(self, s: &str) -> Result<Scalar, E> {
        Ok(Scalar::Str(s.to_string()))
    }

    fn visit_string<E>(self, s: String) -> Result<Scalar, E> {
        Ok(Scalar::Str(s))
    }
}

impl Scalar {
    /// The integer it holds: a number, or a decimal string in its one
    /// spelling (an optional `-`, no leading zeros, not `-0`), as integers
    /// past ±(2^53 − 1) are written. `None` for any other text.
    pub fn as_integer(&self) -> Option<i128> {
        match self {
            Scalar::Int(n) => Some(i128::from(*n)),
            Scalar::Str(text) => integer_text(text),
        }
    }

    /// An integer as the IR writes it: a number within ±(2^53 − 1), a
    /// decimal string beyond.
    fn integer(n: i128) -> Scalar {
        match i64::try_from(n) {
            Ok(small) if small.unsigned_abs() <= MAX_SAFE_INTEGER => Scalar::Int(small),
            _ => Scalar::Str(n.to_string()),
        }
    }
}

/// The largest integer every JSON reader holds exactly, 2^53 − 1.
pub(crate) const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// The integer a decimal string spells, in its one spelling: an optional
/// `-`, no leading zeros, no `-0`, at most 20 digits (every 64-bit value).
pub(crate) fn integer_text(text: &str) -> Option<i128> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let canonical = !digits.is_empty()
        && digits.len() <= 20
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && text != "-0";
    if canonical { text.parse().ok() } else { None }
}

/// Integers convert to the IR's spelling, so a constructor can't build an
/// integer validation refuses for its spelling: `Scalar::from(1_i64 << 60)`
/// is the string `"1152921504606846976"`.
impl From<i32> for Scalar {
    fn from(n: i32) -> Self {
        Scalar::integer(i128::from(n))
    }
}

impl From<u32> for Scalar {
    fn from(n: u32) -> Self {
        Scalar::integer(i128::from(n))
    }
}

impl From<i64> for Scalar {
    fn from(n: i64) -> Self {
        Scalar::integer(i128::from(n))
    }
}

impl From<u64> for Scalar {
    fn from(n: u64) -> Self {
        Scalar::integer(i128::from(n))
    }
}

impl From<i128> for Scalar {
    fn from(n: i128) -> Self {
        Scalar::integer(n)
    }
}

impl From<&str> for Scalar {
    fn from(s: &str) -> Self {
        Scalar::Str(s.to_string())
    }
}

/// A typed constant: a command argument's default, or an end of its range.
/// Validation checks it against the argument's type. A number with no
/// fraction reads as an integer (`1.0` is `1`), as canonical JSON writes
/// it, unless it's past
/// the i64 range, where only a double holds it (an f64 default of 1e19 is
/// written `10000000000000000000`). An integer argument's values beyond
/// ±(2^53 − 1), and bytes (lowercase hex), are strings. Literals compare
/// as their canonical JSON does: `Float(2.0)` equals `Int(2)`.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Literal {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// A list argument's default, a JSON array: one value per item, each a
    /// literal, which is a list in turn for a list of lists (IR 2.5).
    List(Vec<Literal>),
}

impl PartialEq for Literal {
    fn eq(&self, other: &Literal) -> bool {
        match (self, other) {
            (Literal::Bool(a), Literal::Bool(b)) => a == b,
            (Literal::Int(a), Literal::Int(b)) => a == b,
            (Literal::Float(a), Literal::Float(b)) => a == b,
            (Literal::Int(n), Literal::Float(x)) | (Literal::Float(x), Literal::Int(n)) => {
                // As canonical JSON writes them. Past 2^53 that isn't exact
                // equality: 7.133372679405659e16 is exactly ...592 and is
                // written, and so reads back, as the integer ...590.
                crate::canonical::format_double(*x) == n.to_string()
            }
            (Literal::Str(a), Literal::Str(b)) => a == b,
            (Literal::List(a), Literal::List(b)) => a == b,
            _ => false,
        }
    }
}

impl Literal {
    /// An integer as the IR writes it: a number within ±(2^53 − 1), a
    /// decimal string beyond.
    fn integer(n: i128) -> Literal {
        match i64::try_from(n) {
            Ok(small) if small.unsigned_abs() <= MAX_SAFE_INTEGER => Literal::Int(small),
            _ => Literal::Str(n.to_string()),
        }
    }

    /// The number it is, for an f64 value: an integer or a double. `None`
    /// for anything else.
    pub fn as_number(&self) -> Option<f64> {
        match self {
            Literal::Int(n) => Some(*n as f64),
            Literal::Float(x) => Some(*x),
            _ => None,
        }
    }

    /// The integer it is, for a u64 or i64 value: a number in the i64
    /// range, or a decimal string in its one spelling, as integers past
    /// ±(2^53 − 1) are written. `None` for anything else.
    pub fn as_integer(&self) -> Option<i128> {
        match self {
            Literal::Int(n) => Some(i128::from(*n)),
            Literal::Str(text) => integer_text(text),
            _ => None,
        }
    }

    /// How two range ends compare: exactly as integers when both are, as
    /// numbers otherwise. `None` when either is neither.
    pub(crate) fn compare_end(&self, other: &Literal) -> Option<std::cmp::Ordering> {
        match (self.as_integer(), other.as_integer()) {
            (Some(a), Some(b)) => Some(a.cmp(&b)),
            _ => self.as_number()?.partial_cmp(&other.as_number()?),
        }
    }
}

/// Integers convert to the IR's spelling, as [`Scalar`]'s do:
/// `Literal::from(1_u64 << 60)` is the string `"1152921504606846976"`.
impl From<i32> for Literal {
    fn from(n: i32) -> Self {
        Literal::integer(i128::from(n))
    }
}

impl From<u32> for Literal {
    fn from(n: u32) -> Self {
        Literal::integer(i128::from(n))
    }
}

impl From<i64> for Literal {
    fn from(n: i64) -> Self {
        Literal::integer(i128::from(n))
    }
}

impl From<u64> for Literal {
    fn from(n: u64) -> Self {
        Literal::integer(i128::from(n))
    }
}

/// A double as its JSON reads back: a whole number in the i64 range is an
/// integer.
impl From<f64> for Literal {
    fn from(x: f64) -> Literal {
        let whole = i64_from_integral(x).filter(|_| x.fract() == 0.0);
        whole.map_or(Literal::Float(x), Literal::Int)
    }
}

/// The i64 an integral double holds exactly, if it's in range.
fn i64_from_integral(x: f64) -> Option<i64> {
    // -2^63 is exactly representable; 2^63 is not an i64.
    ((-9.223_372_036_854_776e18..9.223_372_036_854_776e18).contains(&x)).then_some(x as i64)
}

impl Serialize for Literal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Literal::Bool(b) => serializer.serialize_bool(*b),
            Literal::Int(n) => serializer.serialize_i64(*n),
            Literal::Float(x) if x.is_finite() => serializer.serialize_f64(*x),
            Literal::Float(x) => Err(serde::ser::Error::custom(format!(
                "{x} isn't a finite number, which JSON can't hold"
            ))),
            Literal::Str(s) => serializer.serialize_str(s),
            Literal::List(items) => serializer.collect_seq(items),
        }
    }
}

impl<'de> Deserialize<'de> for Literal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(LiteralVisitor)
    }
}

struct LiteralVisitor;

impl<'de> Visitor<'de> for LiteralVisitor {
    type Value = Literal;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a bool, a number, a string or a list of them")
    }

    fn visit_bool<E>(self, b: bool) -> Result<Literal, E> {
        Ok(Literal::Bool(b))
    }

    fn visit_i64<E>(self, n: i64) -> Result<Literal, E> {
        Ok(Literal::Int(n))
    }

    /// Past i64, a double: canonical JSON keeps integer text up to 2^64 - 1
    /// only when it's exactly a double's digits. Validation refuses it for
    /// an integer argument, whose wide values are strings.
    fn visit_u64<E>(self, n: u64) -> Result<Literal, E> {
        Ok(i64::try_from(n).map_or(Literal::Float(n as f64), Literal::Int))
    }

    fn visit_f64<E>(self, x: f64) -> Result<Literal, E> {
        Ok(Literal::from(x))
    }

    fn visit_str<E>(self, s: &str) -> Result<Literal, E> {
        Ok(Literal::Str(s.to_string()))
    }

    fn visit_string<E>(self, s: String) -> Result<Literal, E> {
        Ok(Literal::Str(s))
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Literal, A::Error> {
        let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(4096));
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(Literal::List(items))
    }
}

// ---- Serde helpers: finite floats, null as empty ------------------------------------

/// Serialize-side checks that keep the "never null" rule: serde_json would
/// otherwise write NaN and infinity as `null`, producing a document that
/// either can't be read back or silently loses the value.
mod finite {
    use serde::{Serializer, ser::Error};

    fn check<E: Error>(n: f64) -> Result<f64, E> {
        if n.is_finite() {
            Ok(n)
        } else {
            Err(E::custom(format!(
                "{n} can't be written: MDL numbers must be finite"
            )))
        }
    }

    pub fn one<S: Serializer>(n: &f64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_f64(check(*n)?)
    }

    pub fn option<S: Serializer>(n: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
        match n {
            Some(n) => s.serialize_some(&check::<S::Error>(*n)?),
            None => s.serialize_none(),
        }
    }

    pub fn list<S: Serializer>(ns: &[f64], s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = s.serialize_seq(Some(ns.len()))?;
        for n in ns {
            seq.serialize_element(&check::<S::Error>(*n)?)?;
        }
        seq.end()
    }
}

/// Reads `null` as an empty collection, so writers whose languages encode
/// an empty list as `null` (Go without `omitempty`) are read the same as
/// writers that omit it.
fn null_as_empty<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Option::unwrap_or_default)
}

// ---- Artifacts ---------------------------------------------------------------------

/// The SHA-256 of an artifact's canonical JSON: 64 lowercase hex digits.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct Digest(String);

impl Digest {
    /// The digest of canonical JSON text (see [`crate::canonical`]).
    pub fn of_canonical(canonical: &str) -> Digest {
        use sha2::Digest as _;
        let hash = Sha256::digest(canonical.as_bytes());
        Digest(hash.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Digest {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let hex = text.len() == 64
            && text
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if hex {
            Ok(Digest(text.to_string()))
        } else {
            Err(format!(
                "{text:?} is not a SHA-256 digest (64 lowercase hex digits)"
            ))
        }
    }
}

impl<'de> Deserialize<'de> for Digest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(de::Error::custom)
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One artifact: a standalone, content-addressed document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "artifact", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Artifact {
    #[non_exhaustive]
    Catalog {
        mdl_version: IrVersion,
        catalog: Catalog,
    },
    #[non_exhaustive]
    Family {
        mdl_version: IrVersion,
        family: Family,
    },
    /// A set names the exact catalog and family it was validated against.
    /// Its own digest is the `def_version` consumers stamp on output.
    #[non_exhaustive]
    Set {
        mdl_version: IrVersion,
        catalog: Digest,
        family: Digest,
        set: Set,
    },
}

impl Artifact {
    pub fn catalog(mdl_version: IrVersion, catalog: Catalog) -> Self {
        Artifact::Catalog {
            mdl_version,
            catalog,
        }
    }

    pub fn family(mdl_version: IrVersion, family: Family) -> Self {
        Artifact::Family {
            mdl_version,
            family,
        }
    }

    pub fn set(mdl_version: IrVersion, catalog: Digest, family: Digest, set: Set) -> Self {
        Artifact::Set {
            mdl_version,
            catalog,
            family,
            set,
        }
    }

    /// The lowest IR version that can read this artifact.
    pub fn mdl_version(&self) -> IrVersion {
        match self {
            Artifact::Catalog { mdl_version, .. }
            | Artifact::Family { mdl_version, .. }
            | Artifact::Set { mdl_version, .. } => *mdl_version,
        }
    }
}

/// Everything a frontend produces in one document. `morphc build`
/// validates a bundle and writes its artifacts. Families and sets are lists
/// (names unique, checked by validation) so each name is written once.
/// Two bundles, like any two IR values, are equal exactly when they write
/// the same canonical JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Bundle {
    pub mdl_version: IrVersion,
    pub catalog: Catalog,
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub families: Vec<Family>,
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub sets: Vec<Set>,
}

impl Bundle {
    pub fn new(catalog: Catalog) -> Self {
        Bundle {
            mdl_version: IrVersion::CURRENT,
            catalog,
            families: Vec::new(),
            sets: Vec::new(),
        }
    }
}

// ---- Catalog ---------------------------------------------------------------------

/// The canonical model: every name a set may map its fields to.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Catalog {
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub params: BTreeMap<String, Param>,
    /// Canonical commands: what can be asked of an asset, whatever its
    /// vendor.
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub commands: BTreeMap<String, Command>,
}

impl Catalog {
    /// The first use of the newest feature the catalog uses, in the order
    /// [`Catalog::needs`] finds them: what decides the version it needs.
    pub fn need(&self) -> Option<Need> {
        let needs = self.needs();
        let newest = needs.iter().map(|need| need.version).max()?;
        needs.into_iter().find(|need| need.version == newest)
    }

    /// Every use of a feature newer than IR 2.0 in the catalog: a param of
    /// type `time` (2.6) or in gauss (2.6), by name; then by command name
    /// and argument, an argument of type `time` or in gauss (2.6) and a
    /// list argument's `each` (2.5), in that order.
    pub fn needs(&self) -> Vec<Need> {
        let mut needs = Vec::new();
        for (name, param) in &self.params {
            if param.ty == ParamType::Time {
                needs.push(Need {
                    pointer: format!("/params/{}/type", escape_pointer_token(name)),
                    feature: "time",
                    version: IrVersion::new(2, 6),
                });
            }
            let at = format!("/params/{}", escape_pointer_token(name));
            gauss_need(&at, param.unit.as_deref(), &mut needs);
        }
        for (name, command) in &self.commands {
            for (index, argument) in command.arguments.iter().enumerate() {
                if argument.ty == ParamType::Time {
                    needs.push(Need {
                        pointer: format!(
                            "/commands/{}/arguments/{index}/type",
                            escape_pointer_token(name)
                        ),
                        feature: "time",
                        version: IrVersion::new(2, 6),
                    });
                }
                let at = format!("/commands/{}/arguments/{index}", escape_pointer_token(name));
                gauss_need(&at, argument.unit.as_deref(), &mut needs);
                if argument
                    .list
                    .as_ref()
                    .is_some_and(|list| list.each.is_some())
                {
                    needs.push(Need {
                        pointer: format!(
                            "/commands/{}/arguments/{index}/list/each",
                            escape_pointer_token(name)
                        ),
                        feature: "each",
                        version: IrVersion::new(2, 5),
                    });
                }
            }
        }
        needs
    }
}

/// One canonical command. Its name is its key in [`Catalog::commands`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Command {
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub arguments: Vec<Argument>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Set when the command is retired; the text says what replaces it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<String>,
}

impl Command {
    pub fn new(arguments: Vec<Argument>) -> Self {
        Command {
            arguments,
            description: None,
            deprecated: None,
        }
    }
}

/// One argument of a canonical command: a scalar of a param type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Argument {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: ParamType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Enum arguments: the allowed states.
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub states: Vec<String>,
    /// Numeric arguments: the values a caller may give, inclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<ArgumentRange>,
    /// A list argument: the caller gives a list of values of `type`, each
    /// with the argument's unit, states and range, and an array entry
    /// encodes them. How many values it takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<ListBounds>,
    /// The value used when a caller leaves the argument out: a list of
    /// values for a list argument.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Literal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl Argument {
    pub fn new(name: impl Into<String>, ty: ParamType) -> Self {
        Argument {
            name: name.into(),
            ty,
            unit: None,
            states: Vec::new(),
            range: None,
            list: None,
            default: None,
            description: None,
        }
    }

    /// Its range's ends as its type reads them: open where the range gives
    /// none, and both open without a range. `None` for an argument that
    /// isn't numeric, or an end that isn't a value of its type (a finite
    /// number for an f64 argument; for a u64 or i64 one, an integer of the
    /// type), which validation refuses.
    pub fn range_ends(&self) -> Option<RangeEnds> {
        let open = ArgumentRange::default();
        let range = self.range.as_ref().unwrap_or(&open);
        match self.ty {
            ParamType::F64 => {
                let read = |end: &Option<Literal>| match end {
                    None => Some(None),
                    Some(end) => end.as_number().filter(|x| x.is_finite()).map(Some),
                };
                Some(RangeEnds::Numbers(read(&range.min)?, read(&range.max)?))
            }
            ParamType::U64 | ParamType::I64 => {
                let (low, high) = if self.ty == ParamType::U64 {
                    (0, i128::from(u64::MAX))
                } else {
                    (i128::from(i64::MIN), i128::from(i64::MAX))
                };
                let read = |end: &Option<Literal>| match end {
                    None => Some(None),
                    Some(end) => end
                        .as_integer()
                        .filter(|n| (low..=high).contains(n))
                        .map(Some),
                };
                Some(RangeEnds::Integers(read(&range.min)?, read(&range.max)?))
            }
            _ => None,
        }
    }

    /// The argument as one command packet takes it (IR 2.2): its range
    /// narrowed to the values the packet's allows too, its states to those
    /// the packet accepts (IR 2.3), and the packet's default in place of
    /// its own, both in the argument's unit, or no default where the packet
    /// requires the argument (IR 2.3). An error when the packet's values
    /// aren't ones it can take, which validation refuses.
    pub fn narrowed(&self, packet: &PacketArgument) -> Result<Argument, NarrowError> {
        let units = match (packet.unit.as_deref(), self.unit.as_deref()) {
            (None, _) => None,
            (Some(given), Some(own)) if given == own => None,
            (Some(given), Some(own)) if self.ty == ParamType::F64 => {
                let from = Unit::parse(given).map_err(|_| NarrowError::Unit)?;
                let to = Unit::parse(own).map_err(|_| NarrowError::Unit)?;
                if !from.is_compatible(&to) {
                    return Err(NarrowError::Unit);
                }
                Some((from, to))
            }
            _ => return Err(NarrowError::Unit),
        };
        let convert = |x: f64| match &units {
            None => Some(x),
            Some((from, to)) => from.convert(x, to).filter(|x| x.is_finite()),
        };
        // An open end stays open.
        let convert_end = |end: Option<f64>| match end {
            None => Ok(None),
            Some(x) => convert(x).map(Some).ok_or(NarrowError::EndNotFinite),
        };
        let mut narrowed = self.clone();
        if let Some(range) = &packet.range {
            let mut theirs = self.clone();
            theirs.range = Some(range.clone());
            let ends = match (self.range_ends(), theirs.range_ends()) {
                (Some(ours), Some(theirs)) => (ours, theirs),
                _ if !matches!(self.ty, ParamType::F64 | ParamType::I64 | ParamType::U64) => {
                    return Err(NarrowError::NotNumeric);
                }
                _ => return Err(NarrowError::End),
            };
            narrowed.range = Some(match ends {
                (RangeEnds::Numbers(low, high), RangeEnds::Numbers(their_low, their_high)) => {
                    let (their_low, their_high) =
                        (convert_end(their_low)?, convert_end(their_high)?);
                    let low = tighter(low, their_low, f64::max);
                    let high = tighter(high, their_high, f64::min);
                    if let (Some(low), Some(high)) = (low, high)
                        && low > high
                    {
                        return Err(NarrowError::Disjoint);
                    }
                    ArgumentRange::new(low.map(Literal::Float), high.map(Literal::Float))
                }
                (RangeEnds::Integers(low, high), RangeEnds::Integers(their_low, their_high)) => {
                    let low = tighter(low, their_low, i128::max);
                    let high = tighter(high, their_high, i128::min);
                    if let (Some(low), Some(high)) = (low, high)
                        && low > high
                    {
                        return Err(NarrowError::Disjoint);
                    }
                    ArgumentRange::new(low.map(Literal::integer), high.map(Literal::integer))
                }
                _ => return Err(NarrowError::End),
            });
        }
        if let Some(states) = &packet.states {
            if self.ty != ParamType::Enum {
                return Err(NarrowError::NotEnum);
            }
            if states.is_empty() {
                return Err(NarrowError::NoStates);
            }
            if states.iter().any(|state| !self.states.contains(state)) {
                return Err(NarrowError::UnknownState);
            }
            // In the catalog's order, whatever the packet's.
            narrowed.states = self
                .states
                .iter()
                .filter(|state| states.contains(state))
                .cloned()
                .collect();
        }
        if packet.required == Some(true) {
            if packet.default.is_some() {
                return Err(NarrowError::RequiredDefault);
            }
            // The packet never sends the catalog's.
            narrowed.default = None;
        }
        if let Some(default) = &packet.default {
            let number = |value: &Literal| {
                let x = value.as_number().ok_or(NarrowError::DefaultNotNumber)?;
                convert(x)
                    .map(Literal::Float)
                    .ok_or(NarrowError::DefaultNotFinite)
            };
            narrowed.default = Some(match (&units, default) {
                (None, default) => default.clone(),
                (Some(_), Literal::List(values)) => {
                    Literal::List(values.iter().map(number).collect::<Result<_, _>>()?)
                }
                (Some(_), value) => number(value)?,
            });
        }
        Ok(narrowed)
    }
}

/// Why a command packet's limits can't narrow an argument
/// ([`Argument::narrowed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum NarrowError {
    /// The limits' unit isn't the argument's and doesn't convert to it (an
    /// integer argument's converts from no other).
    #[error("their unit doesn't convert to the argument's")]
    Unit,
    /// A range on an argument that isn't numeric.
    #[error("only a numeric argument has a range")]
    NotNumeric,
    /// A range end that isn't a value of the argument's type.
    #[error("a range end isn't a value of the argument's type")]
    End,
    /// A range end converted into the argument's unit is past a double.
    #[error("a range end in the argument's unit is past what a double holds")]
    EndNotFinite,
    /// A default that isn't a number where the unit converts it.
    #[error("the default isn't a number, which their unit converts")]
    DefaultNotNumber,
    /// A default converted into the argument's unit is past a double.
    #[error("the default in the argument's unit is past what a double holds")]
    DefaultNotFinite,
    /// The two ranges share no value.
    #[error("their range shares no value with the argument's")]
    Disjoint,
    /// States on an argument that isn't an enum.
    #[error("only an enum argument has states")]
    NotEnum,
    /// An empty list of states, which would accept nothing.
    #[error("they list no state")]
    NoStates,
    /// A state the argument doesn't have.
    #[error("a state isn't one of the argument's")]
    UnknownState,
    /// A default for an argument the packet requires, which it would never
    /// send.
    #[error("they require the argument and give it a default")]
    RequiredDefault,
}

/// Why a command packet's limits can't narrow its command's arguments
/// ([`CommandPacket::arguments_of`]).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LimitsError {
    /// The packet limits an argument the command doesn't have.
    #[error("the command has no argument {0}")]
    Unknown(String),
    /// The packet's limits can't narrow one of the command's arguments.
    #[error("argument {argument}: {problem}")]
    Narrow {
        argument: String,
        problem: NarrowError,
    },
}

/// Of two range ends, the one that allows less, by `pick`; an open end
/// (`None`) allows anything.
fn tighter<T>(ours: Option<T>, theirs: Option<T>, pick: fn(T, T) -> T) -> Option<T> {
    match (ours, theirs) {
        (Some(ours), Some(theirs)) => Some(pick(ours, theirs)),
        (ours, theirs) => ours.or(theirs),
    }
}

/// The values a numeric argument may take, inclusive; either end may be
/// open. An end is a value of the argument's type, written as its default
/// would be: a number, or for a u64 or i64 argument past ±(2^53 − 1), a
/// decimal string. [`Literal::as_number`] and [`Literal::as_integer`] read
/// it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ArgumentRange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<Literal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<Literal>,
}

impl ArgumentRange {
    pub fn new(min: Option<Literal>, max: Option<Literal>) -> Self {
        ArgumentRange { min, max }
    }
}

/// A numeric argument's range ends as its type reads them, each `None`
/// where the range is open: numbers for an f64 argument, integers exactly
/// for a u64 or i64 one ([`Argument::range_ends`]).
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum RangeEnds {
    Numbers(Option<f64>, Option<f64>),
    Integers(Option<i128>, Option<i128>),
}

/// How many values a list argument takes, inclusive; either end may be
/// open. With `each` (IR 2.5), each value is a list in turn, which takes
/// as many values as `each` says: one level for each dimension of the
/// array that encodes the argument.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ListBounds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub each: Option<Box<ListBounds>>,
}

impl ListBounds {
    pub fn new(min: Option<u32>, max: Option<u32>) -> Self {
        ListBounds {
            min,
            max,
            each: None,
        }
    }

    /// The same bounds, each value a list that `each` bounds.
    pub fn of_lists(self, each: ListBounds) -> Self {
        ListBounds {
            each: Some(Box::new(each)),
            ..self
        }
    }

    /// How many levels of lists it takes: 1, and 1 more for each `each`.
    pub fn depth(&self) -> usize {
        1 + self.each.as_ref().map_or(0, |each| each.depth())
    }
}

/// One canonical parameter. Its name is its key in [`Catalog::params`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Param {
    #[serde(rename = "type")]
    pub ty: ParamType,
    /// A UCUM unit string; absent for unitless params.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Enum params: the allowed states, in order. Required (non-empty) for
    /// enums, absent otherwise.
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub states: Vec<String>,
    /// Vec3 and quat params: the frame consumers receive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<Frame>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<Limits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Set when the name is retired; the text says what replaces it.
    /// Deprecated names stay valid forever (catalog names are a schema).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<String>,
}

impl Param {
    pub fn new(ty: ParamType) -> Self {
        Param {
            ty,
            unit: None,
            states: Vec::new(),
            frame: None,
            limits: None,
            description: None,
            deprecated: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ParamType {
    F64,
    I64,
    U64,
    Bool,
    Str,
    Bytes,
    Enum,
    Vec3,
    Quat,
    /// An instant (IR 2.6), as a [`Timestamp`](crate::time::Timestamp)
    /// holds it: UTC, to the nanosecond, years 0001 to 9999. A field gives
    /// one through a `time` conversion.
    Time,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum Frame {
    Ecef,
    EciJ2000,
    Body,
    Ned,
    Enu,
    /// Latitude, longitude, altitude. Source side only: consumers convert it.
    Geodetic,
}

impl Frame {
    /// The frame's IR spelling, as artifacts and results write it.
    pub fn as_str(self) -> &'static str {
        match self {
            Frame::Ecef => "ECEF",
            Frame::EciJ2000 => "ECI_J2000",
            Frame::Body => "BODY",
            Frame::Ned => "NED",
            Frame::Enu => "ENU",
            Frame::Geodetic => "GEODETIC",
        }
    }
}

/// Default limits. Any of them may be omitted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Limits {
    #[serde(
        default,
        serialize_with = "finite::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub red_low: Option<f64>,
    #[serde(
        default,
        serialize_with = "finite::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub yellow_low: Option<f64>,
    #[serde(
        default,
        serialize_with = "finite::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub yellow_high: Option<f64>,
    #[serde(
        default,
        serialize_with = "finite::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub red_high: Option<f64>,
}

// ---- Families ---------------------------------------------------------------------

/// What every layout version of one vendor's data has in common: how its
/// payloads are encoded, and where the asset id and (optionally) the layout
/// version are, readable before the set is known.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Family {
    pub name: String,
    pub encoding: Encoding,
    /// Binary families only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_order: Option<ByteOrder>,
    /// Binary families that number bits from each byte's least significant
    /// (IR 2.6). Absent means from the most significant; naming that is an
    /// error, so each family has one spelling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_order: Option<BitOrder>,
    /// Where the vendor's own id for the asset is.
    pub alias: Locator,
    /// Where the payload names its layout version, if it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<Locator>,
    /// The metadata names the family's link provides (`apid`, `sysid`).
    /// Identify keys and metadata locators may only use these, so a typo is
    /// a build error, and a consumer can check its link provides them all.
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub metadata: Vec<String>,
    /// The values the family's link supplies when it sends a command (IR
    /// 2.4), by name (`seq`): what a command packet's `link` fields hold.
    /// Those fields may only name these, so a typo is a build error, and a
    /// sender can check it supplies them all.
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub link: Vec<String>,
}

impl Family {
    pub fn new(name: impl Into<String>, encoding: Encoding, alias: Locator) -> Self {
        Family {
            name: name.into(),
            encoding,
            byte_order: None,
            bit_order: None,
            alias,
            version: None,
            metadata: Vec::new(),
            link: Vec::new(),
        }
    }

    /// The first use of the newest feature the family uses: what decides
    /// the version it needs. Newer than IR 2.0: `bit_order` and a `bytes`
    /// alias locator (2.6), and `link` (2.4).
    pub fn need(&self) -> Option<Need> {
        if self.bit_order.is_some() {
            return Some(Need {
                pointer: "/bit_order".to_string(),
                feature: "bit_order",
                version: IrVersion::new(2, 6),
            });
        }
        if matches!(self.alias, Locator::Bytes { .. }) {
            return Some(Need {
                pointer: "/alias".to_string(),
                feature: "bytes locator",
                version: IrVersion::new(2, 6),
            });
        }
        (!self.link.is_empty()).then(|| Need {
            pointer: "/link".to_string(),
            feature: "link",
            version: IrVersion::new(2, 4),
        })
    }
}

/// How a payload is written, once its link has removed the envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Encoding {
    /// Entries at bit positions.
    Binary,
    /// One JSON document; entries at JSON Pointers.
    Json,
}

/// As families spell it: `binary`, `json`.
impl fmt::Display for Encoding {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Encoding::Binary => "binary",
            Encoding::Json => "json",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ByteOrder {
    Big,
    Little,
}

/// Which end of a byte a binary family numbers bits from (IR 2.6), in
/// `offset_bits` and for what follows in sequence. `MsbFirst` spells out
/// the default, which validation rejects, so each family has one spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BitOrder {
    /// Bit 0 is the first byte's most significant bit (0x80), bit 8 the
    /// second's.
    MsbFirst,
    /// Bit 0 is the first byte's least significant bit (0x01), bit 8 the
    /// second's.
    LsbFirst,
}

/// How a signed integer's bits hold negative values, when it isn't two's
/// complement (IR 2.1). `TwosComplement` spells out the default, which
/// validation rejects, so each layout has one spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Signed {
    /// The top bit is the sign, the rest the magnitude.
    SignMagnitude,
    /// A negative value is the bitwise NOT of its magnitude.
    OnesComplement,
    TwosComplement,
}

/// Where a value is found before the set is known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Locator {
    /// Bits in the payload, as an unsigned integer.
    #[non_exhaustive]
    Bits { offset_bits: u32, size_bits: u32 },
    /// Whole bytes in the payload, in packet order, as text in one
    /// canonical form (IR 2.6). An alias locator only.
    #[non_exhaustive]
    Bytes {
        offset_bits: u32,
        bytes: u32,
        form: BytesForm,
    },
    /// A value the link's protocol stack provides (`sysid`, `apid`).
    #[non_exhaustive]
    Metadata { name: String },
    /// A JSON Pointer into the payload.
    #[non_exhaustive]
    Path { pointer: String },
    /// The same value for every message: a single-asset family.
    #[non_exhaustive]
    Fixed { value: String },
}

impl Locator {
    pub fn bits(offset_bits: u32, size_bits: u32) -> Self {
        Locator::Bits {
            offset_bits,
            size_bits,
        }
    }

    pub fn bytes(offset_bits: u32, bytes: u32, form: BytesForm) -> Self {
        Locator::Bytes {
            offset_bits,
            bytes,
            form,
        }
    }

    pub fn metadata(name: impl Into<String>) -> Self {
        Locator::Metadata { name: name.into() }
    }

    pub fn path(pointer: impl Into<String>) -> Self {
        Locator::Path {
            pointer: pointer.into(),
        }
    }

    pub fn fixed(value: impl Into<String>) -> Self {
        Locator::Fixed {
            value: value.into(),
        }
    }
}

/// How a `bytes` locator writes its bytes as text: `hex`, lowercase, two
/// digits a byte; `uuid`, 16 bytes as lowercase hex in groups of 8, 4, 4,
/// 4 and 12 digits joined by `-`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum BytesForm {
    Hex,
    Uuid,
}

/// As locators spell it: `hex`, `uuid`.
impl fmt::Display for BytesForm {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            BytesForm::Hex => "hex",
            BytesForm::Uuid => "uuid",
        })
    }
}

// ---- Sets ---------------------------------------------------------------------

/// One layout version of one family.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Set {
    pub name: String,
    pub family: String,
    /// Matched against the family's version locator. Present exactly when
    /// the family has one. Where that locator is a `path`, which compares
    /// exactly, an integer past ±(2^53 − 1) is typed as one (IR 2.7,
    /// [`Constant::integer`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<Constant>,
    /// Absent: messages carry ground time only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<Time>,
    /// Reusable struct types, by name.
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub types: BTreeMap<String, StructType>,
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub packets: Vec<Packet>,
    /// How this layout version encodes canonical commands.
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub commands: Vec<CommandPacket>,
}

impl Set {
    pub fn new(name: impl Into<String>, family: impl Into<String>) -> Self {
        Set {
            name: name.into(),
            family: family.into(),
            version: None,
            time: None,
            types: BTreeMap::new(),
            packets: Vec::new(),
            commands: Vec::new(),
        }
    }

    /// The first use of the newest feature the set uses, in the order
    /// [`Set::needs`] finds them: what decides the version it needs.
    pub fn need(&self) -> Option<Need> {
        let needs = self.needs();
        let newest = needs.iter().map(|need| need.version).max()?;
        needs.into_iter().find(|need| need.version == newest)
    }

    /// Every use of a feature newer than IR 2.0 in the set: its `version`'s
    /// typed integer, then in its struct
    /// types, by name, then its packets (each one's identify keys by name,
    /// a key on a bytes field before its set and that before its typed
    /// integers, then its `field` length,
    /// before its entries, and its composites' `invalid` after them), then
    /// its command packets (each one's `arguments`,
    /// then the features of each of them by name, then its `length`,
    /// `significance` and `verifiers`, before its entries), each in entry
    /// order, an entry's `signed` before its `time` or `piecewise`
    /// conversion, that before its `inverse`, that before a `piecewise`
    /// inverse's kind, that before its `link`, that before its length's key,
    /// that before a bytes field's `value`, that before a field's
    /// `invalid_when`, and that before a command packet's field's
    /// `optional`, an array element's kind
    /// before them all, and a packet's first trailing entry (the entry
    /// itself) before its keys. A packet's, command packet's or struct
    /// type's `vendor_name` comes before everything else of it, an entry's
    /// before its keys.
    pub fn needs(&self) -> Vec<Need> {
        let mut needs = Vec::new();
        if let Some(Constant::Integer(_)) = self.version {
            needs.push(Need {
                pointer: format!("/version/{TYPED_INTEGER}"),
                feature: "integer past 2^53 at a pointer",
                version: IrVersion::new(2, 7),
            });
        }
        let records = self.record_types();
        for (name, ty) in &self.types {
            let telemetry = !records.contains(name.as_str());
            let name = crate::diagnostics::escape_pointer_token(name);
            vendor_need(
                &format!("/types/{name}"),
                ty.vendor_name.as_ref(),
                &mut needs,
            );
            entry_needs(
                &format!("/types/{name}"),
                &ty.entries,
                telemetry,
                false,
                &mut needs,
            );
        }
        for (index, packet) in self.packets.iter().enumerate() {
            vendor_need(
                &format!("/packets/{index}"),
                packet.vendor_name.as_ref(),
                &mut needs,
            );
            for (key, value) in &packet.identify {
                let token = crate::diagnostics::escape_pointer_token(key);
                let bytes = packet.entries.iter().any(|entry| {
                    matches!(entry, Entry::Field(field) if field.name == *key && field.ty == ScalarType::Bytes)
                });
                if bytes {
                    needs.push(Need {
                        pointer: format!("/packets/{index}/identify/{token}"),
                        feature: "bytes key",
                        version: IrVersion::new(2, 6),
                    });
                }
                if let IdentifyValue::Set(set) = value {
                    needs.push(Need {
                        pointer: format!("/packets/{index}/identify/{token}/kind"),
                        feature: set.kind(),
                        version: IrVersion::new(2, 6),
                    });
                }
                let at = format!("/packets/{index}/identify/{token}");
                for (within, constant) in value.constants() {
                    if matches!(constant, Constant::Integer(_)) {
                        needs.push(Need {
                            pointer: format!("{at}{within}/{TYPED_INTEGER}"),
                            feature: "integer past 2^53 at a pointer",
                            version: IrVersion::new(2, 7),
                        });
                    }
                }
            }
            if let Some(Length::Field(_)) = packet.length {
                needs.push(Need {
                    pointer: format!("/packets/{index}/length/kind"),
                    feature: "field",
                    version: IrVersion::new(2, 5),
                });
            }
            entry_needs(
                &format!("/packets/{index}"),
                &packet.entries,
                true,
                true,
                &mut needs,
            );
            for (c, composite) in packet.composites.iter().enumerate() {
                if !composite.invalid.is_empty() {
                    needs.push(Need {
                        pointer: format!("/packets/{index}/composites/{c}/invalid"),
                        feature: "composite invalid",
                        version: IrVersion::new(2, 6),
                    });
                }
            }
        }
        for (index, packet) in self.commands.iter().enumerate() {
            vendor_need(
                &format!("/commands/{index}"),
                packet.vendor_name.as_ref(),
                &mut needs,
            );
            if !packet.arguments.is_empty() {
                needs.push(Need {
                    pointer: format!("/commands/{index}/arguments"),
                    feature: "arguments",
                    version: IrVersion::new(2, 2),
                });
            }
            for (name, limits) in &packet.arguments {
                let name = crate::diagnostics::escape_pointer_token(name);
                let at = format!("/commands/{index}/arguments/{name}");
                gauss_need(&at, limits.unit.as_deref(), &mut needs);
                let features = [
                    ("states", limits.states.is_some()),
                    ("required", limits.required.is_some()),
                ];
                for (feature, used) in features {
                    if used {
                        needs.push(Need {
                            pointer: format!("/commands/{index}/arguments/{name}/{feature}"),
                            feature,
                            version: IrVersion::new(2, 3),
                        });
                    }
                }
            }
            let features = [
                ("length", packet.length.is_some()),
                ("significance", packet.significance.is_some()),
                ("verifiers", !packet.verifiers.is_empty()),
            ];
            for (feature, used) in features {
                if used {
                    needs.push(Need {
                        pointer: format!("/commands/{index}/{feature}"),
                        feature,
                        version: IrVersion::new(2, 5),
                    });
                }
            }
            entry_needs(
                &format!("/commands/{index}"),
                &packet.entries,
                false,
                true,
                &mut needs,
            );
        }
        needs
    }

    /// The struct types whose records the set's command arrays hold. Every
    /// other struct type holds telemetry: a type holds one or the other,
    /// never both, which validation checks.
    pub(crate) fn record_types(&self) -> BTreeSet<&str> {
        self.commands
            .iter()
            .flat_map(|packet| &packet.entries)
            .filter_map(|entry| match entry {
                Entry::Array(array) => match array.element.innermost() {
                    Element::Struct { name } => Some(name.as_str()),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }
}

/// Each entry of `container` that spells `signed` (IR 2.1), a unit in gauss
/// (IR 2.6), a `time` or `piecewise` conversion (IR 2.6), in telemetry
/// `inverse` (IR 2.4), as a command packet's fields have taken an inverse
/// since 2.0, a `piecewise` inverse (IR 2.6), `link` (IR 2.4), and a
/// length's `leading_size_bits` or a `field` length's `terminator` (IR
/// 2.5), and each array whose element is an array (IR 2.5), its element's
/// `kind` before the keys of the scalars its innermost arrays hold; and
/// each align (IR 2.6). In a packet (`packet`), the first entry after one
/// that reads to the end (IR 2.5), before its own keys; then each entry's
/// `vendor_name` (IR 2.5), before the rest of them. In a command packet,
/// a field's `optional` (IR 2.7), after its other keys.
fn entry_needs(
    container: &str,
    entries: &[Entry],
    telemetry: bool,
    packet: bool,
    needs: &mut Vec<Need>,
) {
    let first_trailing = entries
        .iter()
        .position(reads_to_end)
        .map(|index| index + 1)
        .filter(|_| packet);
    for (index, entry) in entries.iter().enumerate() {
        let at = format!("{container}/entries/{index}");
        if first_trailing == Some(index) {
            needs.push(Need {
                pointer: at.clone(),
                feature: "trailing",
                version: IrVersion::new(2, 5),
            });
        }
        let vendor_name = match entry {
            Entry::Field(field) => field.vendor_name.as_ref(),
            Entry::Array(array) => array.vendor_name.as_ref(),
            Entry::Struct(inner) => inner.vendor_name.as_ref(),
            Entry::Checksum(checksum) => checksum.vendor_name.as_ref(),
            Entry::Padding(_) | Entry::Align(_) => None,
        };
        vendor_need(&at, vendor_name, needs);
        if matches!(entry, Entry::Align(_)) {
            needs.push(Need {
                pointer: format!("{at}/kind"),
                feature: "align",
                version: IrVersion::new(2, 6),
            });
        }
        if let Entry::Checksum(checksum) = entry
            && checksum.byte_order.is_some()
        {
            needs.push(Need {
                pointer: format!("{at}/byte_order"),
                feature: "checksum byte_order",
                version: IrVersion::new(2, 6),
            });
        }
        let bytes_value = match entry {
            Entry::Field(field) if field.ty == ScalarType::Bytes && field.value.is_some() => {
                Some(format!("{at}/value"))
            }
            _ => None,
        };
        let invalid_when = match entry {
            Entry::Field(field) if field.invalid_when.is_some() => {
                Some(format!("{at}/invalid_when"))
            }
            _ => None,
        };
        // Telemetry's JSON entries have been optional since 2.0.
        let optional = match entry {
            Entry::Field(field) if packet && !telemetry && field.optional.is_some() => {
                Some(format!("{at}/optional"))
            }
            _ => None,
        };
        let (signed, unit, conversion, inverse, link, length, keys) = match entry {
            Entry::Field(field) => (
                field.signed.is_some(),
                field.unit.as_deref(),
                field.conversion.as_ref(),
                field.inverse.as_ref(),
                field.link.is_some(),
                field.length.as_ref(),
                at,
            ),
            Entry::Array(array) => {
                let mut keys = format!("{at}/element");
                if matches!(array.element, Element::Array(_)) {
                    needs.push(Need {
                        pointer: format!("{keys}/kind"),
                        feature: "array",
                        version: IrVersion::new(2, 5),
                    });
                }
                let mut element = &array.element;
                while let Element::Array(inner) = element {
                    keys.push_str("/element");
                    element = &inner.element;
                }
                let Element::Scalar(element) = element else {
                    continue;
                };
                (
                    element.signed.is_some(),
                    element.unit.as_deref(),
                    element.conversion.as_ref(),
                    element.inverse.as_ref(),
                    false,
                    element.length.as_ref(),
                    keys,
                )
            }
            _ => continue,
        };
        if signed {
            needs.push(Need {
                pointer: format!("{keys}/signed"),
                feature: "signed",
                version: IrVersion::new(2, 1),
            });
        }
        gauss_need(&keys, unit, needs);
        let kind = match conversion {
            Some(Conversion::Time { .. }) => Some("time"),
            Some(Conversion::Piecewise { .. }) => Some("piecewise"),
            _ => None,
        };
        if let Some(feature) = kind {
            needs.push(Need {
                pointer: format!("{keys}/conversion/kind"),
                feature,
                version: IrVersion::new(2, 6),
            });
        }
        if inverse.is_some() && telemetry {
            needs.push(Need {
                pointer: format!("{keys}/inverse"),
                feature: "inverse",
                version: IrVersion::new(2, 4),
            });
        }
        if matches!(inverse, Some(Conversion::Piecewise { .. })) {
            needs.push(Need {
                pointer: format!("{keys}/inverse/kind"),
                feature: "piecewise",
                version: IrVersion::new(2, 6),
            });
        }
        if link {
            needs.push(Need {
                pointer: format!("{keys}/link"),
                feature: "link",
                version: IrVersion::new(2, 4),
            });
        }
        if let Some(feature) = length.and_then(length_need) {
            needs.push(Need {
                pointer: format!("{keys}/length/{feature}"),
                feature,
                version: IrVersion::new(2, 5),
            });
        }
        if let Some(pointer) = bytes_value {
            needs.push(Need {
                pointer,
                feature: "bytes value",
                version: IrVersion::new(2, 6),
            });
        }
        if let Some(pointer) = invalid_when {
            needs.push(Need {
                pointer,
                feature: "invalid_when",
                version: IrVersion::new(2, 6),
            });
        }
        if let Some(pointer) = optional {
            needs.push(Need {
                pointer,
                feature: "optional",
                version: IrVersion::new(2, 7),
            });
        }
    }
}

/// Whether `text` can be what a vendor calls something (`vendor_name`, IR
/// 2.5): one line of text for people to read, not empty, with no character
/// that doesn't show as itself ([`hides_text`]) and no whitespace at its
/// ends, so what's shown can't pass for something else and a name has one
/// spelling.
pub fn is_vendor_text(text: &str) -> bool {
    !text.is_empty() && !text.chars().any(hides_text) && text.trim() == text
}

/// Whether a character doesn't show as itself where text is read: a
/// control character (C0, DEL, C1: tabs and line breaks among them), a
/// line or paragraph separator, a zero-width character, a direction mark,
/// embedding or isolate (every bidi control), an invisible operator, or the
/// byte order mark.
pub fn hides_text(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{2029}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// A `vendor_name` (IR 2.5) of what's at `at`, if it has one.
fn vendor_need(at: &str, vendor_name: Option<&String>, needs: &mut Vec<Need>) {
    if vendor_name.is_some() {
        needs.push(Need {
            pointer: format!("{at}/vendor_name"),
            feature: "vendor_name",
            version: IrVersion::new(2, 5),
        });
    }
}

/// A unit that names the gauss (IR 2.6), of what's at `at`.
fn gauss_need(at: &str, unit: Option<&str>, needs: &mut Vec<Need>) {
    // Validation says what isn't a unit.
    let version = unit.and_then(|unit| units::version_of(unit).ok());
    if let Some(version) = version.filter(|version| *version > IrVersion::V2_0) {
        needs.push(Need {
            pointer: format!("{at}/unit"),
            feature: "gauss",
            version,
        });
    }
}

/// Whether an entry reads to the end of its packet: a string or bytes of
/// a `remaining` length, or an array of a `remaining` count.
pub(crate) fn reads_to_end(entry: &Entry) -> bool {
    match entry {
        Entry::Field(field) => matches!(field.length, Some(ByteLength::Remaining { .. })),
        Entry::Array(array) => matches!(array.count, Some(Count::Remaining { .. })),
        Entry::Struct(_) | Entry::Padding(_) | Entry::Align(_) | Entry::Checksum(_) => false,
    }
}

/// The IR 2.5 key a length spells, if any: a buffer's size tag, or a
/// terminator in a buffer a field gives the length of (a fixed buffer has
/// taken one since 2.0).
fn length_need(length: &ByteLength) -> Option<&'static str> {
    match length {
        ByteLength::Fixed {
            leading_size_bits: Some(_),
            ..
        }
        | ByteLength::Field {
            leading_size_bits: Some(_),
            ..
        } => Some("leading_size_bits"),
        ByteLength::Field {
            terminator: Some(_),
            ..
        } => Some("terminator"),
        _ => None,
    }
}

/// A feature newer than IR 2.0, where a catalog, set or family uses it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Need {
    /// A JSON Pointer to it within the catalog, set or family.
    pub pointer: String,
    /// Its key: `signed` (2.1), `arguments` (2.2), a packet argument's
    /// `states` or `required` (2.3), a telemetry field's or element's
    /// `inverse` (2.4), a family's or field's `link` (2.4), or a length's
    /// `leading_size_bits` or a `field` length's `terminator` (2.5);
    /// `array`, an array element's kind (2.5); `each`, a catalog list
    /// argument's lists' bounds (2.5); `trailing`, the first entry of a
    /// packet after one that reads to the end, which it then stops before
    /// (2.5): the entry, not a key; `vendor_name`, what the vendor calls
    /// a packet, command packet, struct type or entry (2.5); `field`, a
    /// packet's length a field holds (2.5); `length`, `significance` or
    /// `verifiers`, a command packet's (2.5); `time`, a param's or
    /// argument's type, or a field's or element's conversion kind (2.6);
    /// `piecewise`, a conversion's or an inverse's kind (2.6); `gauss`,
    /// a unit that names it (2.6); `optional`, a command packet's
    /// field's (2.7); or `integer past 2^53 at a pointer`, an identify
    /// constant typed as an integer (2.7): the constant's `integer`.
    pub feature: &'static str,
    /// The lowest version that has it.
    pub version: IrVersion,
}

/// How event time is found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Time {
    /// CCSDS unsegmented time code: seconds and fractions since `epoch`.
    #[non_exhaustive]
    Cuc {
        offset_bits: u32,
        coarse_bytes: u8,
        fine_bytes: u8,
        /// RFC 3339, e.g. `"1958-01-01T00:00:00Z"`, read on `scale`.
        epoch: String,
        scale: TimeScale,
    },
    /// An ISO 8601 / RFC 3339 string in a self-describing payload.
    #[non_exhaustive]
    Iso8601 { pointer: String },
    /// Time since boot, in each packet's `time_field`, turned into absolute
    /// time by a packet that carries both clocks. A packet without a
    /// `time_field` carries ground time only.
    #[non_exhaustive]
    Boot {
        unit: TimeUnit,
        correlate: Correlate,
    },
    /// A count of `unit`s since `epoch`, on `scale`, in each packet's
    /// `time_field` (an integer, or a float with a fraction). Unix time is
    /// seconds since 1970-01-01T00:00:00Z on the utc scale. A packet
    /// without a `time_field` carries ground time only.
    #[non_exhaustive]
    Elapsed {
        unit: TimeUnit,
        /// RFC 3339, read on `scale`.
        epoch: String,
        scale: TimeScale,
    },
    /// GPS time: the week in each timed packet's `week_field`, and the time
    /// of week, in `unit`s, in its `time_field`, from 1980-01-06T00:00:00 on
    /// the gps scale. A week of `week_bits` bits (10 in older receivers)
    /// rolls over; the full week is the one nearest the message's ground
    /// time.
    #[non_exhaustive]
    Gps {
        unit: TimeUnit,
        week_field: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        week_bits: Option<u8>,
    },
}

/// How a time source counts seconds. `utc` counts every day as 86,400
/// seconds, as Unix time does (leap seconds aren't counted); `tai` counts
/// every second; `gps` is TAI 19 s behind and `tt` (Terrestrial Time)
/// 32.184 s ahead. Converting the others to UTC uses the leap-second table
/// in `spec/decoding.md` §8.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TimeScale {
    Utc,
    Tai,
    Gps,
    Tt,
}

impl TimeScale {
    /// The scale's IR spelling, as artifacts and results write it.
    pub fn as_str(self) -> &'static str {
        match self {
            TimeScale::Utc => "utc",
            TimeScale::Tai => "tai",
            TimeScale::Gps => "gps",
            TimeScale::Tt => "tt",
        }
    }
}

impl Time {
    pub fn cuc(
        offset_bits: u32,
        coarse_bytes: u8,
        fine_bytes: u8,
        epoch: impl Into<String>,
        scale: TimeScale,
    ) -> Self {
        Time::Cuc {
            offset_bits,
            coarse_bytes,
            fine_bytes,
            epoch: epoch.into(),
            scale,
        }
    }

    pub fn elapsed(unit: TimeUnit, epoch: impl Into<String>, scale: TimeScale) -> Self {
        Time::Elapsed {
            unit,
            epoch: epoch.into(),
            scale,
        }
    }

    pub fn gps(unit: TimeUnit, week_field: impl Into<String>) -> Self {
        Time::Gps {
            unit,
            week_field: week_field.into(),
            week_bits: None,
        }
    }

    pub fn iso8601(pointer: impl Into<String>) -> Self {
        Time::Iso8601 {
            pointer: pointer.into(),
        }
    }

    pub fn boot(unit: TimeUnit, correlate: Correlate) -> Self {
        Time::Boot { unit, correlate }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TimeUnit {
    S,
    Ms,
    Us,
    Ns,
}

impl TimeUnit {
    /// The unit's IR spelling, as artifacts and results write it.
    pub fn as_str(self) -> &'static str {
        match self {
            TimeUnit::S => "s",
            TimeUnit::Ms => "ms",
            TimeUnit::Us => "us",
            TimeUnit::Ns => "ns",
        }
    }
}

/// The packet that carries both clocks, and its two entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Correlate {
    pub packet: String,
    /// The entry holding absolute time: a count of `clock_unit`s since
    /// `epoch` on `scale`, as an `elapsed` time source reads it.
    pub clock_field: String,
    pub clock_unit: TimeUnit,
    /// RFC 3339, read on `scale`; Unix time is `1970-01-01T00:00:00Z` on
    /// `utc`.
    pub epoch: String,
    pub scale: TimeScale,
    /// The entry holding time since boot, in the set's boot unit.
    pub boot_field: String,
}

impl Correlate {
    /// A correlation whose absolute clock is Unix time in `clock_unit`s.
    pub fn new(
        packet: impl Into<String>,
        clock_field: impl Into<String>,
        clock_unit: TimeUnit,
        boot_field: impl Into<String>,
    ) -> Self {
        Correlate {
            packet: packet.into(),
            clock_field: clock_field.into(),
            clock_unit,
            epoch: "1970-01-01T00:00:00Z".to_string(),
            scale: TimeScale::Utc,
            boot_field: boot_field.into(),
        }
    }

    /// The absolute clock's epoch and scale.
    pub fn with_epoch(mut self, epoch: impl Into<String>, scale: TimeScale) -> Self {
        self.epoch = epoch.into();
        self.scale = scale;
        self
    }
}

// ---- Packets and layout -------------------------------------------------------

/// How one canonical command is encoded: a payload layout whose fields get
/// their values from the command's arguments, from constants, or from the
/// data (a count or length another entry takes from them).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct CommandPacket {
    pub name: String,
    /// What the vendor's own documents call it, where that isn't its name
    /// here (IR 2.5): for people to recognize, shown and never matched,
    /// and not unique. One line of text ([`is_vendor_text`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_name: Option<String>,
    /// The catalog command this encodes.
    pub canonical: String,
    /// Values the link frames the command with (`apid`), by names the
    /// family declares.
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub metadata: BTreeMap<String, Scalar>,
    /// What this packet accepts of the command's arguments, by name, where
    /// it's narrower than the catalog command (IR 2.2): one vendor's limits
    /// under a fleet's catalog.
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub arguments: BTreeMap<String, PacketArgument>,
    /// Binary payloads: how long the payload is, as a telemetry packet's
    /// `length` says (IR 2.5). Encoding extends the payload to an `exact`
    /// or `at_least` length, or writes the length a `field` holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<Length>,
    /// How much harm the command can do sent at the wrong time or in the
    /// wrong configuration (IR 2.5), for a ground to ask before sending it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub significance: Option<Significance>,
    /// How a ground tells the command worked, stage by stage (IR 2.5).
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub verifiers: Vec<Verifier>,
    /// The payload; absent for a command the link frames with no payload.
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub entries: Vec<Entry>,
}

impl CommandPacket {
    pub fn new(name: impl Into<String>, canonical: impl Into<String>, entries: Vec<Entry>) -> Self {
        CommandPacket {
            name: name.into(),
            vendor_name: None,
            canonical: canonical.into(),
            metadata: BTreeMap::new(),
            arguments: BTreeMap::new(),
            length: None,
            significance: None,
            verifiers: Vec::new(),
            entries,
        }
    }

    /// `command`'s arguments as this packet takes them, in the command's
    /// order: each its `arguments` names narrowed ([`Argument::narrowed`]),
    /// borrowed when it narrows none. An error when one names no argument
    /// of the command or can't narrow it, which validation refuses.
    pub fn arguments_of<'c>(
        &self,
        command: &'c Command,
    ) -> Result<Cow<'c, [Argument]>, LimitsError> {
        if self.arguments.is_empty() {
            return Ok(Cow::Borrowed(&command.arguments));
        }
        let mut arguments = command.arguments.clone();
        for (name, limits) in &self.arguments {
            let argument = arguments
                .iter_mut()
                .find(|argument| &argument.name == name)
                .ok_or_else(|| LimitsError::Unknown(name.clone()))?;
            *argument = argument
                .narrowed(limits)
                .map_err(|problem| LimitsError::Narrow {
                    argument: name.clone(),
                    problem,
                })?;
        }
        Ok(Cow::Owned(arguments))
    }
}

/// How much harm a command can do sent at the wrong time or in the wrong
/// configuration (IR 2.5): its level, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Significance {
    pub level: SignificanceLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl Significance {
    pub fn new(level: SignificanceLevel) -> Self {
        Significance {
            level,
            reason: None,
        }
    }
}

/// A command's significance level, least first: levels compare in this
/// order. The last three are ISO 14950's vital, critical and forbidden
/// telecommands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SignificanceLevel {
    /// Every command no level above fits.
    None,
    /// Defined by the mission, above `none`.
    Watch,
    /// Defined by the mission, above `watch`.
    Warning,
    /// Not critical, but essential to the mission: sent at the wrong time
    /// it could cause the mission's momentary loss.
    Distress,
    /// Sent at the wrong time or in the wrong configuration, it could
    /// cause irreversible loss or damage to the mission.
    Critical,
    /// Not meant for nominal or foreseen contingency operations, only for
    /// unforeseen ones, and it could cause irreversible damage.
    Severe,
}

impl SignificanceLevel {
    /// The level's IR spelling, as artifacts and results write it.
    pub fn as_str(self) -> &'static str {
        match self {
            SignificanceLevel::None => "none",
            SignificanceLevel::Watch => "watch",
            SignificanceLevel::Warning => "warning",
            SignificanceLevel::Distress => "distress",
            SignificanceLevel::Critical => "critical",
            SignificanceLevel::Severe => "severe",
        }
    }
}

/// One stage of telling a sent command worked (IR 2.5): the telemetry that
/// shows it has reached `stage`, and the window to look for it in. MDL
/// carries verifiers; a ground evaluates them against the telemetry it
/// decodes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Verifier {
    pub stage: VerifierStage,
    /// A label for people, one line of text ([`is_vendor_text`]), unique
    /// among the packet's verifiers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// What shows the stage is reached; for `failed`, that the command
    /// failed.
    pub when: VerifierCondition,
    pub window: CheckWindow,
}

impl Verifier {
    pub fn new(stage: VerifierStage, when: VerifierCondition, window: CheckWindow) -> Self {
        Verifier {
            stage,
            name: None,
            description: None,
            when,
            window,
        }
    }
}

/// The stages a sent command goes through, in order, and its failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum VerifierStage {
    /// Handed to the ground station or relay that sends it.
    TransferredToRange,
    /// Sent from there.
    SentFromRange,
    /// Received by the asset.
    Received,
    /// Accepted by the asset as valid.
    Accepted,
    /// Queued for execution.
    Queued,
    /// Executing.
    Execution,
    /// Done.
    Complete,
    /// Failed, at any stage.
    Failed,
}

impl VerifierStage {
    /// The stage's IR spelling, as artifacts and results write it.
    pub fn as_str(self) -> &'static str {
        match self {
            VerifierStage::TransferredToRange => "transferred_to_range",
            VerifierStage::SentFromRange => "sent_from_range",
            VerifierStage::Received => "received",
            VerifierStage::Accepted => "accepted",
            VerifierStage::Queued => "queued",
            VerifierStage::Execution => "execution",
            VerifierStage::Complete => "complete",
            VerifierStage::Failed => "failed",
        }
    }
}

/// What a verifier looks for in the telemetry decoded from the asset the
/// command was sent to (`spec/encoding.md` §10): checked when its window
/// opens and as each message is decoded, on each param's latest value, the
/// one decoding gives it, in the catalog's unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum VerifierCondition {
    /// The latest value of canonical param `param` compares with `value`,
    /// a value of the param's type: a number for a numeric param, which
    /// alone takes `lt`, `le`, `gt` and `ge`; a state name for an enum;
    /// text; lowercase hex for bytes; a boolean.
    #[non_exhaustive]
    Compare {
        param: String,
        op: CompareOp,
        value: Literal,
    },
    /// Every condition holds at once.
    #[non_exhaustive]
    All { conditions: Vec<VerifierCondition> },
    /// One condition holds.
    #[non_exhaustive]
    Any { conditions: Vec<VerifierCondition> },
    /// Telemetry packet `packet` of the set arrives.
    #[non_exhaustive]
    Packet { packet: String },
    /// Numeric canonical param `param` moves by `by` or more, in `by`'s
    /// direction, from its latest value when the window opens, or with none
    /// yet from the first one decoded after.
    #[non_exhaustive]
    Change {
        param: String,
        #[serde(serialize_with = "finite::one")]
        by: f64,
    },
}

impl VerifierCondition {
    pub fn compare(param: impl Into<String>, op: CompareOp, value: Literal) -> Self {
        VerifierCondition::Compare {
            param: param.into(),
            op,
            value,
        }
    }

    pub fn all(conditions: Vec<VerifierCondition>) -> Self {
        VerifierCondition::All { conditions }
    }

    pub fn any(conditions: Vec<VerifierCondition>) -> Self {
        VerifierCondition::Any { conditions }
    }

    pub fn packet(packet: impl Into<String>) -> Self {
        VerifierCondition::Packet {
            packet: packet.into(),
        }
    }

    pub fn change(param: impl Into<String>, by: f64) -> Self {
        VerifierCondition::Change {
            param: param.into(),
            by,
        }
    }
}

/// When a verifier looks, by the ground's clock: from `start_ms` to
/// `stop_ms` milliseconds after the instant `relative_to` names. It passes
/// the first time its condition holds within it, and its stage isn't
/// verified if the window closes first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct CheckWindow {
    #[serde(serialize_with = "finite::one")]
    pub start_ms: f64,
    #[serde(serialize_with = "finite::one")]
    pub stop_ms: f64,
    pub relative_to: WindowStart,
}

impl CheckWindow {
    pub fn new(start_ms: f64, stop_ms: f64, relative_to: WindowStart) -> Self {
        CheckWindow {
            start_ms,
            stop_ms,
            relative_to,
        }
    }
}

/// The instant a check window counts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum WindowStart {
    /// The command's release: when it was sent.
    Release,
    /// When the command's last verifier to pass passed, or its release
    /// before any has.
    LastPassed,
}

impl WindowStart {
    /// The instant's IR spelling, as artifacts and results write it.
    pub fn as_str(self) -> &'static str {
        match self {
            WindowStart::Release => "release",
            WindowStart::LastPassed => "last_passed",
        }
    }
}

/// What one command packet accepts of an argument it encodes, besides
/// what the catalog command allows (IR 2.2). A value is sent with the
/// packet only when both allow it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct PacketArgument {
    /// The UCUM unit `range` and `default` are in; the argument's when
    /// absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Numeric arguments: the values the packet accepts, inclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<ArgumentRange>,
    /// Enum arguments: the catalog's states the packet accepts, in the
    /// catalog's order (IR 2.3). Absent, it accepts every one. An empty
    /// list is kept apart from an absent one, so that validation refuses
    /// it rather than reading it as no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub states: Option<Vec<String>>,
    /// The value used when a request leaves the argument out, in place of
    /// the catalog's: a list of values for a list argument.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Literal>,
    /// `true`: a request sent with this packet gives the argument, whatever
    /// the catalog's default (IR 2.3). `false` is the default, which
    /// validation refuses written out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
}

impl PacketArgument {
    pub fn new() -> Self {
        PacketArgument::default()
    }
}

/// One message layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Packet {
    pub name: String,
    /// What the vendor's own documents call it, where that isn't its name
    /// here (IR 2.5): for people to recognize, shown and never matched,
    /// and not unique. One line of text ([`is_vendor_text`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_name: Option<String>,
    /// All must match. Keys are link metadata names, the packet's own
    /// top-level integer fields, or JSON Pointers; each matches one value
    /// or, in IR 2.6, a set of them.
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub identify: BTreeMap<String, IdentifyValue>,
    /// Binary payloads: how long the payload must be, or the field that
    /// says (IR 2.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<Length>,
    /// `boot`, `elapsed` and `gps` time: the entry holding the packet's
    /// clock (time since boot, the count since the epoch, the time of
    /// week).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_field: Option<String>,
    /// May be empty: a packet whose arrival is the information (a
    /// heartbeat) has no entries.
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub entries: Vec<Entry>,
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub composites: Vec<Composite>,
}

impl Packet {
    pub fn new(name: impl Into<String>) -> Self {
        Packet {
            name: name.into(),
            vendor_name: None,
            identify: BTreeMap::new(),
            length: None,
            time_field: None,
            entries: Vec::new(),
            composites: Vec::new(),
        }
    }
}

/// What an identify key matches (`decoding.md` §4), compared as the key
/// compares values (§3.2): one value, written as the constant itself, or a
/// set of them (IR 2.6), an object tagged with `kind`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum IdentifyValue {
    Is(Constant),
    Set(IdentifySet),
}

/// A constant an identify key matches, or a set's version: a [`Scalar`],
/// or (IR 2.7) an integer typed as one, the object
/// `{"integer": "9007199254740993"}`.
///
/// A JSON Pointer compares exactly, so a string there is text, and the IR
/// writes an integer past ±(2^53 − 1) only as a string. The typed form is
/// how a pointer key, or the version of a set whose family reads versions
/// at a pointer, names such an integer. Validation keeps it to those and
/// to integers a JSON number can't hold, so every value has one spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Constant {
    Scalar(Scalar),
    /// The integer's decimal spelling, as written.
    Integer(String),
}

impl Constant {
    /// An integer as a JSON Pointer key names it: the number within
    /// ±(2^53 − 1), the typed form beyond.
    pub fn integer(n: i128) -> Self {
        match Scalar::integer(n) {
            Scalar::Str(text) => Constant::Integer(text),
            small => Constant::Scalar(small),
        }
    }

    /// The plain constant, when it's one.
    pub fn as_scalar(&self) -> Option<&Scalar> {
        match self {
            Constant::Scalar(scalar) => Some(scalar),
            Constant::Integer(_) => None,
        }
    }
}

impl From<Scalar> for Constant {
    fn from(value: Scalar) -> Self {
        Constant::Scalar(value)
    }
}

/// Integers and text convert as a [`Scalar`]'s do, so a wide integer is
/// its decimal string, which a field or metadata key reads by value; for a
/// JSON Pointer key, [`Constant::integer`] names the integer.
impl From<i32> for Constant {
    fn from(n: i32) -> Self {
        Constant::Scalar(n.into())
    }
}

impl From<u32> for Constant {
    fn from(n: u32) -> Self {
        Constant::Scalar(n.into())
    }
}

impl From<i64> for Constant {
    fn from(n: i64) -> Self {
        Constant::Scalar(n.into())
    }
}

impl From<u64> for Constant {
    fn from(n: u64) -> Self {
        Constant::Scalar(n.into())
    }
}

impl From<i128> for Constant {
    fn from(n: i128) -> Self {
        Constant::Scalar(n.into())
    }
}

impl From<&str> for Constant {
    fn from(s: &str) -> Self {
        Constant::Scalar(s.into())
    }
}

impl Serialize for Constant {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Constant::Scalar(scalar) => scalar.serialize(serializer),
            Constant::Integer(text) => {
                use serde::ser::SerializeMap;
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(TYPED_INTEGER, text)?;
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Constant {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ConstantVisitor)
    }
}

/// The one member of a typed integer.
const TYPED_INTEGER: &str = "integer";

struct ConstantVisitor;

impl<'de> Visitor<'de> for ConstantVisitor {
    type Value = Constant;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an integer, a string, or an integer typed as {\"integer\": \"...\"}")
    }

    fn visit_i64<E: de::Error>(self, n: i64) -> Result<Constant, E> {
        ScalarVisitor.visit_i64(n).map(Constant::Scalar)
    }

    fn visit_u64<E: de::Error>(self, n: u64) -> Result<Constant, E> {
        ScalarVisitor.visit_u64(n).map(Constant::Scalar)
    }

    fn visit_f64<E: de::Error>(self, n: f64) -> Result<Constant, E> {
        ScalarVisitor.visit_f64(n).map(Constant::Scalar)
    }

    fn visit_str<E: de::Error>(self, s: &str) -> Result<Constant, E> {
        ScalarVisitor.visit_str(s).map(Constant::Scalar)
    }

    fn visit_string<E: de::Error>(self, s: String) -> Result<Constant, E> {
        ScalarVisitor.visit_string(s).map(Constant::Scalar)
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Constant, A::Error> {
        match map.next_key::<String>()? {
            Some(name) if name == TYPED_INTEGER => typed_integer(&mut map).map(Constant::Integer),
            Some(name) => Err(de::Error::unknown_field(&name, &[TYPED_INTEGER])),
            None => Err(de::Error::missing_field(TYPED_INTEGER)),
        }
    }
}

/// The rest of a typed integer whose name has been read: its text, and no
/// other member.
fn typed_integer<'de, A: de::MapAccess<'de>>(map: &mut A) -> Result<String, A::Error> {
    let text: String = map.next_value()?;
    match map.next_key::<String>()? {
        Some(name) => Err(de::Error::custom(format!(
            "a typed integer has the one member `{TYPED_INTEGER}`, so `{name}` doesn't belong \
             beside it"
        ))),
        None => Ok(text),
    }
}

/// A map whose first name has been read, for a deserializer that reads it
/// from the start.
struct Reread<A> {
    first: Option<String>,
    map: A,
}

impl<'de, A: de::MapAccess<'de>> de::MapAccess<'de> for Reread<A> {
    type Error = A::Error;

    fn next_key_seed<K: de::DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, A::Error> {
        match self.first.take() {
            Some(name) => seed
                .deserialize(de::value::StringDeserializer::new(name))
                .map(Some),
            None => self.map.next_key_seed(seed),
        }
    }

    fn next_value_seed<V: de::DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, A::Error> {
        self.map.next_value_seed(seed)
    }
}

/// A set of values an identify key matches (IR 2.6). The list in `In` is
/// required, of two or more values; a `Range` gives at least one bound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum IdentifySet {
    /// Any value but this one.
    #[non_exhaustive]
    Ne { value: Constant },
    /// Any of these.
    #[non_exhaustive]
    In { values: Vec<Constant> },
    /// An integer from `min` to `max`, both included; without one, as far
    /// as the key's values go that way.
    #[non_exhaustive]
    Range {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<Scalar>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<Scalar>,
    },
}

impl IdentifySet {
    pub fn ne(value: impl Into<Constant>) -> Self {
        IdentifySet::Ne {
            value: value.into(),
        }
    }

    pub fn is_in(values: Vec<Constant>) -> Self {
        IdentifySet::In { values }
    }

    pub fn range(min: Option<Scalar>, max: Option<Scalar>) -> Self {
        IdentifySet::Range { min, max }
    }

    /// Its `kind`, as the IR spells it.
    pub fn kind(&self) -> &'static str {
        match self {
            IdentifySet::Ne { .. } => "ne",
            IdentifySet::In { .. } => "in",
            IdentifySet::Range { .. } => "range",
        }
    }
}

impl IdentifyValue {
    /// Each constant it compares that may be typed, with its JSON Pointer
    /// within the value: the value itself, `ne`'s, or each of `in`'s. A
    /// range's bounds are plain integers.
    pub fn constants(&self) -> Vec<(String, &Constant)> {
        match self {
            IdentifyValue::Is(value) => vec![(String::new(), value)],
            IdentifyValue::Set(IdentifySet::Ne { value }) => vec![("/value".to_string(), value)],
            IdentifyValue::Set(IdentifySet::In { values }) => values
                .iter()
                .enumerate()
                .map(|(index, value)| (format!("/values/{index}"), value))
                .collect(),
            IdentifyValue::Set(IdentifySet::Range { .. }) => Vec::new(),
        }
    }
}

impl From<Scalar> for IdentifyValue {
    fn from(value: Scalar) -> Self {
        IdentifyValue::Is(value.into())
    }
}

impl From<Constant> for IdentifyValue {
    fn from(value: Constant) -> Self {
        IdentifyValue::Is(value)
    }
}

/// A key that matches one value converts from it, as a [`Scalar`] does:
/// `packet.identify.insert("apid".into(), 100.into())`.
impl From<i32> for IdentifyValue {
    fn from(n: i32) -> Self {
        IdentifyValue::Is(n.into())
    }
}

impl From<u32> for IdentifyValue {
    fn from(n: u32) -> Self {
        IdentifyValue::Is(n.into())
    }
}

impl From<i64> for IdentifyValue {
    fn from(n: i64) -> Self {
        IdentifyValue::Is(n.into())
    }
}

impl From<u64> for IdentifyValue {
    fn from(n: u64) -> Self {
        IdentifyValue::Is(n.into())
    }
}

impl From<i128> for IdentifyValue {
    fn from(n: i128) -> Self {
        IdentifyValue::Is(n.into())
    }
}

impl From<&str> for IdentifyValue {
    fn from(s: &str) -> Self {
        IdentifyValue::Is(s.into())
    }
}

impl From<IdentifySet> for IdentifyValue {
    fn from(set: IdentifySet) -> Self {
        IdentifyValue::Set(set)
    }
}

impl Serialize for IdentifyValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            IdentifyValue::Is(value) => value.serialize(serializer),
            IdentifyValue::Set(set) => set.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for IdentifyValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(IdentifyValueVisitor)
    }
}

struct IdentifyValueVisitor;

impl<'de> Visitor<'de> for IdentifyValueVisitor {
    type Value = IdentifyValue;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an integer, a string, or a set of values tagged with kind")
    }

    fn visit_i64<E: de::Error>(self, n: i64) -> Result<IdentifyValue, E> {
        ConstantVisitor.visit_i64(n).map(IdentifyValue::Is)
    }

    fn visit_u64<E: de::Error>(self, n: u64) -> Result<IdentifyValue, E> {
        ConstantVisitor.visit_u64(n).map(IdentifyValue::Is)
    }

    fn visit_f64<E: de::Error>(self, n: f64) -> Result<IdentifyValue, E> {
        ConstantVisitor.visit_f64(n).map(IdentifyValue::Is)
    }

    fn visit_str<E: de::Error>(self, s: &str) -> Result<IdentifyValue, E> {
        ConstantVisitor.visit_str(s).map(IdentifyValue::Is)
    }

    fn visit_string<E: de::Error>(self, s: String) -> Result<IdentifyValue, E> {
        ConstantVisitor.visit_string(s).map(IdentifyValue::Is)
    }

    /// An object is a typed integer (IR 2.7) when `integer` is its first
    /// member, and a set otherwise. One holding `integer` and more is
    /// refused either way: as a typed integer with a second member where
    /// `integer` comes first, as it does in a document read as a value,
    /// whose members are in name order; as a set with a member it doesn't
    /// have where text gives it later.
    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<IdentifyValue, A::Error> {
        let first = map.next_key::<String>()?;
        if first.as_deref() == Some(TYPED_INTEGER) {
            return typed_integer(&mut map).map(|text| IdentifyValue::Is(Constant::Integer(text)));
        }
        let whole = Reread { first, map };
        IdentifySet::deserialize(de::value::MapAccessDeserializer::new(whole))
            .map(IdentifyValue::Set)
    }
}

/// A binary payload's length. `exact` means every entry fits within that
/// many bytes in every message; use `at_least` for layouts whose size
/// varies beyond it; `field` (IR 2.5) for a packet that holds its own
/// length. Longer payloads are accepted either way (a vendor appending
/// fields mustn't break readers); shorter ones are an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Length {
    #[non_exhaustive]
    Exact { bytes: u32 },
    #[non_exhaustive]
    AtLeast { bytes: u32 },
    /// A top-level unsigned integer field holds the packet's length in
    /// bytes, as `raw * multiply + add`: a space packet's holds its length
    /// less 7 (`add: 7`). Decoding reads it first, and encoding writes it
    /// once the packet is laid out, before any checksum.
    Field(FromField),
}

impl Length {
    pub fn exact(bytes: u32) -> Self {
        Length::Exact { bytes }
    }

    pub fn at_least(bytes: u32) -> Self {
        Length::AtLeast { bytes }
    }

    pub fn field(field: impl Into<String>) -> Self {
        Length::Field(FromField::new(field))
    }

    pub fn from_field(from: FromField) -> Self {
        Length::Field(from)
    }

    /// The field that holds the length, for a `field` length.
    pub fn length_field(&self) -> Option<&FromField> {
        match self {
            Length::Field(from) => Some(from),
            Length::Exact { .. } | Length::AtLeast { .. } => None,
        }
    }
}

/// A reusable struct type. `entries` is required and non-empty: unlike a
/// packet, an empty struct carries nothing, not even arrival.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct StructType {
    /// What the vendor's own documents call the type, where that isn't its
    /// name in the set's `types` (IR 2.5): for people to recognize, shown
    /// and never matched, and not unique. One line of text
    /// ([`is_vendor_text`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_name: Option<String>,
    pub entries: Vec<Entry>,
}

impl StructType {
    pub fn new(entries: Vec<Entry>) -> Self {
        StructType {
            vendor_name: None,
            entries,
        }
    }
}

/// One item in a packet or struct type.
///
/// Binary position: an entry with `offset_bits` sits at that bit from the
/// start of its container; one without starts where the previous entry
/// ended. Bits are numbered from the most significant bit of each byte, in
/// both byte orders (bit 0 is the top bit of byte 0, bit 8 the top bit of
/// byte 1), or from the least significant in a family whose `bit_order`
/// says so. The byte order (the value's own, else the family's) decides how
/// the bytes of a multi-byte value combine. Self-describing payloads use
/// `pointer`, relative to the container.
///
/// Rules a decoder follows:
///
/// - An absent conditional entry ends where it would have started, so an
///   absent entry with `offset_bits` still moves the position of the next
///   sequential entry to that offset.
/// - A struct's size in a message, for the entries after it, is the
///   furthest end of its entries present in that message.
/// - Conditions, counts, lengths and identify values use raw values, before
///   any conversion. A count or length taken from a field is
///   `raw * multiply + add` ([`FromField`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Entry {
    Field(Field),
    Array(ArrayEntry),
    Struct(StructEntry),
    /// Skipped bits (binary only).
    Padding(Padding),
    /// The bits left of the byte, if any, so the next entry starts on one
    /// (binary only; IR 2.6).
    Align(Align),
    /// A checksum over earlier bytes of the packet (binary only).
    Checksum(ChecksumEntry),
}

/// One scalar value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Field {
    pub name: String,
    /// What the vendor's own documents call it, where that isn't its name
    /// here (IR 2.5): for people to recognize, shown and never matched,
    /// and not unique. One line of text ([`is_vendor_text`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_name: Option<String>,
    #[serde(rename = "type")]
    pub ty: ScalarType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_bits: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// Binary numbers and booleans.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bits: Option<u32>,
    /// Binary integers and floats whose byte order isn't the family's
    /// (a little-endian payload behind a big-endian header). Absent means
    /// the family's; naming the family's own order is an error, so each
    /// layout has one spelling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_order: Option<ByteOrder>,
    /// Binary `int`s that aren't two's complement (IR 2.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed: Option<Signed>,
    /// Binary strings and bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<ByteLength>,
    /// Strings: how the bytes are text. Defaults to UTF-8.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<TextEncoding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversion: Option<Conversion>,
    /// The unit after conversion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// The catalog param this field maps to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<String>,
    /// Raw values that mean "no reading".
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub invalid: Vec<Scalar>,
    /// Telemetry (IR 2.6): when this holds, the field has no reading,
    /// whatever its value, as when it holds a sentinel. It reads the raw
    /// values of fields of the same packet or struct type, this one
    /// among them, wherever they are in it (`decoding.md` §7.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid_when: Option<Condition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<Condition>,
    /// Self-describing payloads only: `Some(true)` makes the entry absent
    /// when its pointer finds nothing or `null`; without it, that rejects
    /// the message. `Some(false)` spells out the default, which validation
    /// rejects. On a command packet's field that holds an argument (IR
    /// 2.7), the member is left out when a request leaves the argument
    /// out, and a missing member is the argument's default
    /// (`encoding.md` §2.7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optional: Option<bool>,
    /// Command packets: the raw value this field always has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Scalar>,
    /// Command packets: the command argument this field encodes, through
    /// the inverse of `conversion`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument: Option<String>,
    /// Engineering value to raw value, for a `conversion` that doesn't
    /// invert exactly (a polynomial, say; linear and states conversions
    /// do): in a command packet, a field that encodes an argument; in
    /// telemetry (IR 2.4), a field that maps a param, for encoding
    /// telemetry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inverse: Option<Conversion>,
    /// Command packets: `Some(true)` writes the native id of the asset the
    /// command is sent to, for links that carry it in the payload
    /// (MAVLink's `target_system`). `Some(false)` spells out the default,
    /// which validation rejects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<bool>,
    /// Command packets (IR 2.4): the raw value the link supplies when it
    /// sends the command, by a name its family declares (`seq`, a sequence
    /// count). Decoding a command reads it and never identifies a packet
    /// by it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

impl Field {
    pub fn new(name: impl Into<String>, ty: ScalarType) -> Self {
        Field {
            name: name.into(),
            vendor_name: None,
            ty,
            offset_bits: None,
            pointer: None,
            size_bits: None,
            byte_order: None,
            signed: None,
            length: None,
            text: None,
            conversion: None,
            unit: None,
            canonical: None,
            invalid: Vec::new(),
            invalid_when: None,
            when: None,
            optional: None,
            value: None,
            argument: None,
            inverse: None,
            target: None,
            link: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ScalarType {
    Uint,
    Int,
    /// IEEE 754, 32 or 64 bits.
    Float,
    /// One bit.
    Bool,
    String,
    Bytes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TextEncoding {
    Utf8,
    Ascii,
    Latin1,
}

/// How many bytes a binary string or bytes value has.
///
/// A `fixed` or `field` length is a buffer, whose value may end at a
/// `terminator` inside it or follow a size tag at its start (IR 2.5 for
/// a tag, and for a terminator in a `field` buffer); the entry takes the
/// whole buffer either way.
///
/// `Remaining {}` is an empty *struct* variant on purpose: serde reads a
/// unit variant of an internally tagged enum while ignoring every other
/// key, so `{"kind": "remaining", "byte": 0}` would be silently accepted.
/// The JSON spells a `field` buffer's keys beside `kind`, as a count's
/// are; it's read and written through a private form of the enum, since
/// serde can't flatten [`FromField`] into a variant that refuses unknown
/// keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "ByteLengthJson", into = "ByteLengthJson")]
#[non_exhaustive]
pub enum ByteLength {
    /// Exactly this many bytes. With a `terminator`, the value ends before
    /// the first terminator byte in them and the rest is padding, as in a
    /// C `char[16]`; with `leading_size_bits`, the value is as many bytes
    /// as a size tag of that many bits at the start says, and the rest is
    /// padding. The entry still takes every byte.
    #[non_exhaustive]
    Fixed {
        bytes: u32,
        terminator: Option<u8>,
        leading_size_bits: Option<u32>,
    },
    /// An earlier unsigned integer entry holds the length in bytes (after
    /// its adjustment), a buffer as a `fixed` length is.
    #[non_exhaustive]
    Field {
        from: FromField,
        terminator: Option<u8>,
        leading_size_bits: Option<u32>,
    },
    /// Up to (not including) this byte, which is consumed.
    #[non_exhaustive]
    Terminator { byte: u8 },
    /// Everything to the end of the packet, but for the entries after it
    /// (IR 2.5), which sit there.
    #[non_exhaustive]
    Remaining {},
}

impl ByteLength {
    pub fn fixed(bytes: u32) -> Self {
        ByteLength::Fixed {
            bytes,
            terminator: None,
            leading_size_bits: None,
        }
    }

    /// A fixed-size buffer whose value ends at a terminator inside it.
    pub fn fixed_terminated(bytes: u32, terminator: u8) -> Self {
        ByteLength::Fixed {
            bytes,
            terminator: Some(terminator),
            leading_size_bits: None,
        }
    }

    /// A fixed-size buffer whose value follows a size tag of `bits` bits.
    pub fn fixed_leading(bytes: u32, bits: u32) -> Self {
        ByteLength::Fixed {
            bytes,
            terminator: None,
            leading_size_bits: Some(bits),
        }
    }

    pub fn field(field: impl Into<String>) -> Self {
        ByteLength::from_field(FromField::new(field))
    }

    /// A buffer as long as `from` gives.
    pub fn from_field(from: FromField) -> Self {
        ByteLength::Field {
            from,
            terminator: None,
            leading_size_bits: None,
        }
    }

    /// A buffer as long as `field` gives, whose value ends at a terminator
    /// inside it.
    pub fn field_terminated(field: impl Into<String>, terminator: u8) -> Self {
        ByteLength::Field {
            from: FromField::new(field),
            terminator: Some(terminator),
            leading_size_bits: None,
        }
    }

    /// A buffer as long as `field` gives, whose value follows a size tag of
    /// `bits` bits.
    pub fn field_leading(field: impl Into<String>, bits: u32) -> Self {
        ByteLength::Field {
            from: FromField::new(field),
            terminator: None,
            leading_size_bits: Some(bits),
        }
    }

    pub fn terminator(byte: u8) -> Self {
        ByteLength::Terminator { byte }
    }

    pub fn remaining() -> Self {
        ByteLength::Remaining {}
    }

    /// The terminator a buffer's value ends at, if it's a buffer with one.
    pub fn buffer_terminator(&self) -> Option<u8> {
        match self {
            ByteLength::Fixed { terminator, .. } | ByteLength::Field { terminator, .. } => {
                *terminator
            }
            ByteLength::Terminator { .. } | ByteLength::Remaining {} => None,
        }
    }

    /// The size of the tag a buffer's value follows, if it has one.
    pub fn leading_size_bits(&self) -> Option<u32> {
        match self {
            ByteLength::Fixed {
                leading_size_bits, ..
            }
            | ByteLength::Field {
                leading_size_bits, ..
            } => *leading_size_bits,
            ByteLength::Terminator { .. } | ByteLength::Remaining {} => None,
        }
    }
}

/// [`ByteLength`] as its JSON spells it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ByteLengthJson {
    Fixed {
        bytes: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminator: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        leading_size_bits: Option<u32>,
    },
    Field {
        field: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        multiply: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        add: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminator: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        leading_size_bits: Option<u32>,
    },
    Terminator {
        byte: u8,
    },
    Remaining {},
}

impl From<ByteLengthJson> for ByteLength {
    fn from(json: ByteLengthJson) -> Self {
        match json {
            ByteLengthJson::Fixed {
                bytes,
                terminator,
                leading_size_bits,
            } => ByteLength::Fixed {
                bytes,
                terminator,
                leading_size_bits,
            },
            ByteLengthJson::Field {
                field,
                multiply,
                add,
                terminator,
                leading_size_bits,
            } => ByteLength::Field {
                from: FromField {
                    field,
                    multiply,
                    add,
                },
                terminator,
                leading_size_bits,
            },
            ByteLengthJson::Terminator { byte } => ByteLength::Terminator { byte },
            ByteLengthJson::Remaining {} => ByteLength::Remaining {},
        }
    }
}

impl From<ByteLength> for ByteLengthJson {
    fn from(length: ByteLength) -> Self {
        match length {
            ByteLength::Fixed {
                bytes,
                terminator,
                leading_size_bits,
            } => ByteLengthJson::Fixed {
                bytes,
                terminator,
                leading_size_bits,
            },
            ByteLength::Field {
                from,
                terminator,
                leading_size_bits,
            } => ByteLengthJson::Field {
                field: from.field,
                multiply: from.multiply,
                add: from.add,
                terminator,
                leading_size_bits,
            },
            ByteLength::Terminator { byte } => ByteLengthJson::Terminator { byte },
            ByteLength::Remaining {} => ByteLengthJson::Remaining {},
        }
    }
}

/// A repeated value: scalars or structs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ArrayEntry {
    pub name: String,
    /// What the vendor's own documents call it, where that isn't its name
    /// here (IR 2.5): for people to recognize, shown and never matched,
    /// and not unique. One line of text ([`is_vendor_text`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_bits: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// Binary arrays: how many elements. Self-describing arrays take their
    /// length from the document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<Count>,
    pub element: Element,
    /// Numeric scalar elements: the catalog param each element maps to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<String>,
    /// Command packets, scalar elements: the list argument the elements
    /// encode, element *i* its value *i*. A struct element's fields name
    /// their own list arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument: Option<String>,
    /// With `canonical`: element *i* is a sample at packet time + *i* ×
    /// this interval (a high-rate block). Without it, every element is a
    /// sample at packet time, with its index recorded.
    #[serde(
        default,
        serialize_with = "finite::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub sample_interval_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<Condition>,
    /// Self-describing payloads only: `Some(true)` makes the entry absent
    /// when its pointer finds nothing or `null`; without it, that rejects
    /// the message. `Some(false)` spells out the default, which validation
    /// rejects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optional: Option<bool>,
}

impl ArrayEntry {
    pub fn new(name: impl Into<String>, element: Element) -> Self {
        ArrayEntry {
            name: name.into(),
            vendor_name: None,
            offset_bits: None,
            pointer: None,
            count: None,
            element,
            canonical: None,
            argument: None,
            sample_interval_ms: None,
            when: None,
            optional: None,
        }
    }

    /// Each dimension's count: the entry's own, then that of each level of
    /// its arrays of arrays.
    pub fn counts(&self) -> Vec<Option<&Count>> {
        let mut counts = vec![self.count.as_ref()];
        let mut element = &self.element;
        while let Element::Array(inner) = element {
            counts.push(inner.count.as_ref());
            element = &inner.element;
        }
        counts
    }
}

/// How many elements a binary array has. `Remaining {}` is an empty struct
/// variant for the reason given on [`ByteLength`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Count {
    #[non_exhaustive]
    Fixed { count: u32 },
    /// An earlier unsigned integer entry holds the count (after its
    /// adjustment).
    Field(FromField),
    /// As many elements as fit before the packet ends, or the entries
    /// after the array start (IR 2.5).
    #[non_exhaustive]
    Remaining {},
}

impl Count {
    pub fn fixed(count: u32) -> Self {
        Count::Fixed { count }
    }

    pub fn field(field: impl Into<String>) -> Self {
        Count::Field(FromField::new(field))
    }

    pub fn remaining() -> Self {
        Count::Remaining {}
    }
}

/// A count or length read from a field (for an entry's, an earlier one),
/// as `raw * multiply + add`. The adjustment covers encodings such as
/// CCSDS's packet length (the data field's octets minus one: `add: 1`, or
/// for the whole packet `add: 7`) or lengths in 16-bit words
/// (`multiply: 2`). A result below zero means the message is malformed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct FromField {
    pub field: String,
    /// Defaults to 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multiply: Option<u32>,
    /// Defaults to 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add: Option<i64>,
}

impl FromField {
    pub fn new(field: impl Into<String>) -> Self {
        FromField {
            field: field.into(),
            multiply: None,
            add: None,
        }
    }

    /// The largest value this can produce when the field holds at most
    /// `max_raw`, or `None` if it would overflow.
    pub fn max_value(&self, max_raw: u64) -> Option<u64> {
        let value = i128::from(max_raw) * i128::from(self.multiply.unwrap_or(1))
            + i128::from(self.add.unwrap_or(0));
        u64::try_from(value.max(0)).ok()
    }
}

/// What an array holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Element {
    Scalar(ScalarElement),
    /// A struct type from [`Set::types`], by name.
    #[non_exhaustive]
    Struct {
        name: String,
    },
    /// Arrays (IR 2.5), which give the entry another dimension: its first
    /// index picks one of them, the next an element of that one. Arrays of
    /// arrays nest as struct types do, each level counting toward the same
    /// limit.
    Array(ArrayElement),
}

impl Element {
    pub fn struct_type(name: impl Into<String>) -> Self {
        Element::Struct { name: name.into() }
    }

    /// What the innermost arrays hold: this element, unless it's an array.
    pub fn innermost(&self) -> &Element {
        let mut element = self;
        while let Element::Array(inner) = element {
            element = &inner.element;
        }
        element
    }

    /// How many levels of arrays this element is: 0 unless it's an array.
    pub fn array_levels(&self) -> usize {
        let mut levels = 0;
        let mut element = self;
        while let Element::Array(inner) = element {
            levels += 1;
            element = &inner.element;
        }
        levels
    }
}

/// An array that is an element of another (IR 2.5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ArrayElement {
    /// Binary arrays: how many elements each of these arrays has, `fixed`
    /// or from an earlier field of the entry's container, so they all have
    /// the same count. Self-describing arrays take their lengths from the
    /// document, so each may have its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<Count>,
    pub element: Box<Element>,
}

impl ArrayElement {
    pub fn new(element: Element) -> Self {
        ArrayElement {
            count: None,
            element: Box::new(element),
        }
    }

    pub fn with_count(mut self, count: Count) -> Self {
        self.count = Some(count);
        self
    }
}

/// A scalar array element: a field without a name or position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ScalarElement {
    #[serde(rename = "type")]
    pub ty: ScalarType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bits: Option<u32>,
    /// As for a field: the elements' byte order, when it isn't the
    /// family's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_order: Option<ByteOrder>,
    /// As for a field (IR 2.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed: Option<Signed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<ByteLength>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<TextEncoding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversion: Option<Conversion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub invalid: Vec<Scalar>,
    /// As a field's `inverse`, for elements whose conversion doesn't
    /// invert exactly: in a command packet, elements that encode a list
    /// argument; in telemetry (IR 2.4), elements that map a param.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inverse: Option<Conversion>,
}

impl ScalarElement {
    pub fn new(ty: ScalarType) -> Self {
        ScalarElement {
            ty,
            size_bits: None,
            byte_order: None,
            signed: None,
            length: None,
            text: None,
            conversion: None,
            unit: None,
            invalid: Vec::new(),
            inverse: None,
        }
    }

    /// The element as a field named `name`: what it is, without a
    /// position, so the rules for fields apply to it.
    pub(crate) fn as_field(&self, name: &str) -> Field {
        let mut field = Field::new(name, self.ty);
        field.size_bits = self.size_bits;
        field.byte_order = self.byte_order;
        field.signed = self.signed;
        field.length = self.length.clone();
        field.text = self.text;
        field.conversion = self.conversion.clone();
        field.unit = self.unit.clone();
        field.invalid = self.invalid.clone();
        field.inverse = self.inverse.clone();
        field
    }
}

/// A nested struct, of a type from [`Set::types`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct StructEntry {
    pub name: String,
    /// What the vendor's own documents call it, where that isn't its name
    /// here (IR 2.5): for people to recognize, shown and never matched,
    /// and not unique. One line of text ([`is_vendor_text`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_bits: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// The struct type's name.
    #[serde(rename = "struct")]
    pub struct_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<Condition>,
    /// Self-describing payloads only: `Some(true)` makes the entry absent
    /// when its pointer finds nothing or `null`; without it, that rejects
    /// the message. `Some(false)` spells out the default, which validation
    /// rejects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optional: Option<bool>,
}

impl StructEntry {
    pub fn new(name: impl Into<String>, struct_type: impl Into<String>) -> Self {
        StructEntry {
            name: name.into(),
            vendor_name: None,
            offset_bits: None,
            pointer: None,
            struct_type: struct_type.into(),
            when: None,
            optional: None,
        }
    }
}

/// A checksum over the bytes of a packet from `from_bits` (a byte
/// boundary, default 0) up to the checksum's own start, stored as an
/// unsigned integer of the algorithm's width in its own `byte_order` where
/// it gives one, else the family's (`iso8473` fixes its own). Decoding
/// verifies it; encoding writes it. Only at a packet's top level, and
/// always present.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ChecksumEntry {
    pub name: String,
    /// What the vendor's own documents call it, where that isn't its name
    /// here (IR 2.5): for people to recognize, shown and never matched,
    /// and not unique. One line of text ([`is_vendor_text`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_bits: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_bits: Option<u32>,
    pub algorithm: Checksum,
    /// The order its value's bytes are stored in, where it isn't the
    /// family's (IR 2.6). The algorithm still runs over the covered bytes
    /// in packet order; `iso8473`, which fixes its own order, and a
    /// checksum of one byte have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_order: Option<ByteOrder>,
}

impl ChecksumEntry {
    pub fn new(name: impl Into<String>, algorithm: Checksum) -> Self {
        ChecksumEntry {
            name: name.into(),
            vendor_name: None,
            offset_bits: None,
            from_bits: None,
            algorithm,
            byte_order: None,
        }
    }
}

/// How a checksum is computed over bytes.
///
/// `Crc` is the parametric model of the CRC catalogue (Rocksoft): every
/// parameter is required, so each CRC has one spelling; values past
/// ±(2^53 − 1), such as a CRC-64 polynomial, are decimal strings.
/// [`crate::checksum::preset`] gives the parameters of named CRCs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Checksum {
    /// A cyclic redundancy check, 8 to 64 bits in whole bytes.
    #[non_exhaustive]
    Crc {
        width: u8,
        poly: Scalar,
        init: Scalar,
        reflect_in: bool,
        reflect_out: bool,
        xor_out: Scalar,
    },
    /// The bytes added, modulo 2^width: 8 to 64 bits in whole bytes.
    #[non_exhaustive]
    Sum { width: u8 },
    /// The bytes exclusive-ored together: 8 bits.
    #[non_exhaustive]
    Xor {},
    /// The ISO checksum of ISO 8473-1 (Fletcher's arithmetic checksum,
    /// modulo 255) that ECSS PUS uses for packet error control: two check
    /// bytes, stored first then second whatever the family's byte order.
    #[non_exhaustive]
    Iso8473 {},
}

impl Checksum {
    pub fn crc(
        width: u8,
        poly: impl Into<Scalar>,
        init: impl Into<Scalar>,
        reflect_in: bool,
        reflect_out: bool,
        xor_out: impl Into<Scalar>,
    ) -> Self {
        Checksum::Crc {
            width,
            poly: poly.into(),
            init: init.into(),
            reflect_in,
            reflect_out,
            xor_out: xor_out.into(),
        }
    }

    pub fn sum(width: u8) -> Self {
        Checksum::Sum { width }
    }

    pub fn xor() -> Self {
        Checksum::Xor {}
    }

    pub fn iso8473() -> Self {
        Checksum::Iso8473 {}
    }

    /// Bits the checksum's value takes in the packet.
    pub fn width_bits(&self) -> u32 {
        match self {
            Checksum::Crc { width, .. } | Checksum::Sum { width } => u32::from(*width),
            Checksum::Xor {} => 8,
            Checksum::Iso8473 {} => 16,
        }
    }
}

/// Skipped bits in a binary layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Padding {
    pub size_bits: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_bits: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<Condition>,
}

impl Padding {
    pub fn new(size_bits: u32) -> Self {
        Padding {
            size_bits,
            offset_bits: None,
            when: None,
        }
    }
}

/// Skips what's left of a byte in a binary layout (IR 2.6): nothing where
/// it starts on one, else up to seven bits, so whatever came before it, the
/// next entry starts on a byte. It's always there.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Align {}

impl Align {
    pub fn new() -> Self {
        Align {}
    }
}

/// When an entry is present. Conditions compare entries decoded before the
/// one they guard, so they can always be evaluated in one pass. The lists in
/// `In`, `All` and `Any` are required and non-empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Condition {
    #[non_exhaustive]
    Compare {
        field: String,
        op: CompareOp,
        value: Scalar,
    },
    #[non_exhaustive]
    In { field: String, values: Vec<Scalar> },
    #[non_exhaustive]
    All { conditions: Vec<Condition> },
    #[non_exhaustive]
    Any { conditions: Vec<Condition> },
    #[non_exhaustive]
    Not { condition: Box<Condition> },
}

impl Condition {
    pub fn compare(field: impl Into<String>, op: CompareOp, value: impl Into<Scalar>) -> Self {
        Condition::Compare {
            field: field.into(),
            op,
            value: value.into(),
        }
    }

    pub fn is_in(field: impl Into<String>, values: Vec<Scalar>) -> Self {
        Condition::In {
            field: field.into(),
            values,
        }
    }

    pub fn all(conditions: Vec<Condition>) -> Self {
        Condition::All { conditions }
    }

    pub fn any(conditions: Vec<Condition>) -> Self {
        Condition::Any { conditions }
    }

    pub fn negate(condition: Condition) -> Self {
        Condition::Not {
            condition: Box::new(condition),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// `field & value != 0`
    MaskAny,
    /// `field & value == value`
    MaskAll,
}

impl CompareOp {
    /// The operator's IR spelling, as artifacts and results write it.
    pub fn as_str(self) -> &'static str {
        match self {
            CompareOp::Eq => "eq",
            CompareOp::Ne => "ne",
            CompareOp::Lt => "lt",
            CompareOp::Le => "le",
            CompareOp::Gt => "gt",
            CompareOp::Ge => "ge",
            CompareOp::MaskAny => "mask_any",
            CompareOp::MaskAll => "mask_all",
        }
    }
}

/// Raw value to engineering value. `coefficients`, `states`, `points` and
/// `segments` are required and non-empty (a table or spline has at least
/// two points).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Conversion {
    /// `raw * scale + offset`
    #[non_exhaustive]
    Linear {
        #[serde(serialize_with = "finite::one")]
        scale: f64,
        #[serde(serialize_with = "finite::one")]
        offset: f64,
    },
    /// `c0 + c1*x + c2*x^2 + ...`
    #[non_exhaustive]
    Poly {
        #[serde(serialize_with = "finite::list")]
        coefficients: Vec<f64>,
    },
    /// Integer to state name.
    #[non_exhaustive]
    States { states: Vec<State> },
    /// Through points, in increasing raw order: straight lines between
    /// them, or with `step` interpolation each point's value until the
    /// next. A raw value outside the points has no engineering value unless
    /// `extrapolate` is true, which extends the end segments (holds the end
    /// values, for steps).
    #[non_exhaustive]
    Table {
        points: Vec<Point>,
        /// Defaults to `linear`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interpolation: Option<Interpolation>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extrapolate: Option<bool>,
    },
    /// The natural cubic spline through points, in increasing raw order.
    /// Outside them, as for a table: no value unless `extrapolate`, which
    /// continues the spline's end slopes in straight lines.
    #[non_exhaustive]
    Spline {
        points: Vec<Point>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extrapolate: Option<bool>,
    },
    /// An instant (IR 2.6), for a `time` param. A number counts `unit`s,
    /// or binary fractions of one with `fraction_bits`, since `epoch` on
    /// `scale`, the way a set's `elapsed` and `cuc` time sources count;
    /// those three are required for a number and refused for text, which
    /// is an RFC 3339 instant.
    #[non_exhaustive]
    Time {
        /// RFC 3339 in MDL's one spelling, read on `scale`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        epoch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scale: Option<TimeScale>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<TimeUnit>,
        /// The count is of 2^-`fraction_bits` units: 16 for a CCSDS time
        /// code's two fine bytes. Absent for whole units.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fraction_bits: Option<u8>,
    },
    /// The conversion of the segment that holds the raw value (IR 2.6), in
    /// increasing raw order without overlaps. A raw value in no segment has
    /// no engineering value.
    #[non_exhaustive]
    Piecewise { segments: Vec<Segment> },
}

/// Part of a piecewise conversion (IR 2.6): the raw values from its lower
/// end to its upper one, and the linear or polynomial conversion they go
/// through. It has at most one of `min` and `above`, and of `max` and
/// `below`. Only the first segment may have no lower end, and only the
/// last no upper one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Segment {
    /// The least raw value in the segment.
    #[serde(
        default,
        serialize_with = "finite::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub min: Option<f64>,
    /// Raw values in the segment are above this.
    #[serde(
        default,
        serialize_with = "finite::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub above: Option<f64>,
    /// The greatest raw value in the segment.
    #[serde(
        default,
        serialize_with = "finite::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub max: Option<f64>,
    /// Raw values in the segment are below this.
    #[serde(
        default,
        serialize_with = "finite::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub below: Option<f64>,
    pub conversion: Conversion,
}

impl Segment {
    /// Every raw value through `conversion`, until its ends are given.
    pub fn new(conversion: Conversion) -> Self {
        Segment {
            min: None,
            above: None,
            max: None,
            below: None,
            conversion,
        }
    }
}

/// A raw value and the engineering value it stands for.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Point {
    #[serde(serialize_with = "finite::one")]
    pub raw: f64,
    #[serde(serialize_with = "finite::one")]
    pub value: f64,
}

impl Point {
    pub fn new(raw: f64, value: f64) -> Self {
        Point { raw, value }
    }
}

/// How a table goes from one point to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Interpolation {
    Linear,
    Step,
}

impl Conversion {
    pub fn linear(scale: f64, offset: f64) -> Self {
        Conversion::Linear { scale, offset }
    }

    pub fn poly(coefficients: Vec<f64>) -> Self {
        Conversion::Poly { coefficients }
    }

    pub fn states(states: Vec<State>) -> Self {
        Conversion::States { states }
    }

    pub fn table(points: Vec<Point>, interpolation: Interpolation) -> Self {
        Conversion::Table {
            points,
            interpolation: (interpolation != Interpolation::Linear).then_some(interpolation),
            extrapolate: None,
        }
    }

    pub fn spline(points: Vec<Point>) -> Self {
        Conversion::Spline {
            points,
            extrapolate: None,
        }
    }

    /// A count of `unit`s, or of 2^-`fraction_bits` units, since `epoch`
    /// on `scale`, as an instant; a `fraction_bits` of 0 counts whole units.
    pub fn time(
        unit: TimeUnit,
        fraction_bits: u8,
        epoch: impl Into<String>,
        scale: TimeScale,
    ) -> Self {
        Conversion::Time {
            epoch: Some(epoch.into()),
            scale: Some(scale),
            unit: Some(unit),
            fraction_bits: (fraction_bits != 0).then_some(fraction_bits),
        }
    }

    /// RFC 3339 text as an instant.
    pub fn time_text() -> Self {
        Conversion::Time {
            epoch: None,
            scale: None,
            unit: None,
            fraction_bits: None,
        }
    }

    pub fn piecewise(segments: Vec<Segment>) -> Self {
        Conversion::Piecewise { segments }
    }
}

/// One enum state. A list of these rather than a map, so the raw values
/// stay JSON numbers (object keys can only be strings). The raw value is an
/// integer, written as a [`Scalar`] is: a number within ±(2^53 − 1), a
/// decimal string beyond it, so a 64-bit field's states can be any of its
/// values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct State {
    pub raw: Scalar,
    pub name: String,
}

impl State {
    pub fn new(raw: impl Into<Scalar>, name: impl Into<String>) -> Self {
        State {
            raw: raw.into(),
            name: name.into(),
        }
    }
}

/// Several numeric entries that become one vec3 or quat sample. Members are
/// entry paths (`pos.x`), in x, y, z (or w, x, y, z) order, required and
/// non-empty. `frame` is the source's frame; it must be one consumers can
/// convert to the catalog param's frame (validation checks).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Composite {
    pub canonical: String,
    pub frame: Frame,
    pub members: Vec<String>,
    /// Raw member values that together mean "no reading" (IR 2.6): each a
    /// value per member, in the members' order, matched as a member's own
    /// sentinel is. A velocity of three zeros, say, where any one of them
    /// alone is a real value.
    #[serde(
        default,
        deserialize_with = "null_as_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub invalid: Vec<Vec<Scalar>>,
}

impl Composite {
    pub fn new(canonical: impl Into<String>, frame: Frame, members: Vec<String>) -> Self {
        Composite {
            canonical: canonical.into(),
            frame,
            members,
            invalid: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests;
