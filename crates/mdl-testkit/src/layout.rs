//! Valid layouts and the messages they decode, built from this module's
//! own reading of `spec/decoding.md`, not from `mdl`: the oracle the
//! decoder is checked against. A generated [`Telemetry`] is a binary family
//! with one set of up to three packets, each a run of fields, arrays and
//! structs of every scalar type, size, length, position and byte order
//! validation allows, mapped to catalog params; and messages packed bit by
//! bit (§2.1), with what each decodes to: every raw value, and every
//! sample. [`damaged`] plants faults in such messages, with the error each
//! then gives (§5, §9).
//!
//! Positions and meaning follow the spec's rules as written there:
//! little-endian values are whole bytes on byte boundaries or sit inside
//! one byte, strings and bytes start on a byte, a `byte_order` is spelled
//! only where it differs from the family's and matters; conversions
//! (linear, poly, tables, splines, states) are evaluated in binary64 as
//! §7.1 writes them, then from the field's unit into the param's
//! (`units.md` §4); sentinels and qualities follow §7.2 and §7.3.

use std::collections::BTreeSet;
use std::ops::{Range, RangeInclusive};

pub use bits::{BitsValidation, bits_commands, bits_damaged, bits_telemetry, bits_validation};
use body::faults::{Short, Step};
use body::{
    Body, BodySpec, FieldLength, PacketLength, Writer, body_spec, end_checks, fixed_checks,
};
use condition::{Condition, Mark, condition_json};
pub use faults::{
    Family, FaultKind, Garbling, Gone, Held, JsonKind, Malformed, Place, Route, Stated, Tamper,
    Unfit, Unmet, Unusable, Wanted,
};
pub use fleet::{Fleet, Meta, Sent, fleet, fleet_wide_versions};
pub use json::{
    json_boot_telemetry, json_damaged, json_grid_telemetry, json_keys_damaged, json_keys_telemetry,
    json_keys_validation, json_listed_damaged, json_listed_telemetry, json_marked_damaged,
    json_marked_telemetry, json_pieced_damaged, json_pieced_telemetry, json_telemetry,
    json_time_damaged, json_time_reference_damaged, json_time_reference_telemetry,
    json_time_telemetry, json_wide_keys_damaged, json_wide_keys_telemetry,
    json_wide_keys_validation,
};
use meaning::{UNIT_GROUPS, as_raw, convert, convert_unit, holds, table, unconverted};
use pieces::Piece;
use proptest::collection::{btree_set, vec};
use proptest::prelude::*;
use proptest::sample::select;
use serde_json::{Map, Value, json};
pub use time::{CORRELATION_PACKET, EventTime};
use time::{
    Count, SECOND, TimeFields, TimeMeaning, TimeSource, Unit, boot_source, count_value, cuc_label,
    event_time, label_of, near_leap, no_reading, received, telling_label, time_fields, time_json,
    time_source, time_text, to_utc, week_value, within_years,
};
pub(crate) use time::{instant_text, label};

/// A family, its one set, and messages for it.
#[derive(Debug, Clone)]
pub struct Telemetry {
    /// The bundle: a catalog, the family and the set.
    pub bundle: Value,
    pub family: String,
    pub set: String,
    /// The text the family's fixed alias reads, which a binding names.
    pub native_id: String,
    pub messages: Vec<Message>,
}

/// One packed message and what it decodes to.
#[derive(Debug, Clone)]
pub struct Message {
    pub packet: String,
    pub payload: Vec<u8>,
    /// Each field's raw value, in packet order.
    pub record: Vec<(String, Raw)>,
    /// Each sample, in record order.
    pub samples: Vec<Sample>,
    /// Each field's and scalar element's engineering value, in record
    /// order (§7.5).
    pub engineering: Vec<Engineering>,
    /// Its ground time, in nanoseconds since 1970-01-01T00:00:00Z.
    pub received: i128,
    pub event_time: EventTime,
    /// For a boot set's correlation packet whose clocks teach it, the
    /// instant the asset booted, in nanoseconds since
    /// 1970-01-01T00:00:00Z (§8.2); `None` for any other message.
    pub booted: Option<i128>,
    /// The encoding it's delivered in: its family's, unless a fault
    /// delivers it in the other.
    pub encoding: Encoding,
    /// The metadata its link delivers it with, by name (§1).
    pub metadata: Vec<(String, Meta)>,
    /// For a damaged message, what was done to it and the error decoding
    /// it gives. Its record, samples and event time are then those of the
    /// message before it was damaged.
    pub damage: Option<Damage>,
    /// What encoding its values gives (`spec/encoding.md` §9), as the
    /// testkit works it out. `None` for a damaged message, for one whose
    /// CUC time code holds a label inside a leap second, which encoding
    /// writes as the label before it (§9.4), and for one whose time no
    /// request can give: a CUC code or an ISO 8601 text that's no instant.
    pub encoded: Option<Encoded>,
}

/// A message as encoding its values gives it (`spec/encoding.md` §9): a
/// binary one written over zeros where it was written over random bytes,
/// its checksums worked out over them; a JSON one as its document in
/// canonical form, with only its entries and what its alias, identify keys
/// and time members read.
#[derive(Debug, Clone)]
pub struct Encoded {
    pub payload: Vec<u8>,
    /// Each entry's raw value, as decoding the payload gives them.
    pub record: Vec<(String, Raw)>,
    /// The event time decoding the payload gives, received at the
    /// request's event time, or with none at 1970-01-01T00:00:00Z
    /// (§9.6), which a GPS week of fewer bits resolves by.
    pub event_time: EventTime,
    /// The event time a request gives, in nanoseconds since 1970, for a
    /// time source no field holds: a CUC time code, or an ISO 8601
    /// pointer with no field. Every other clock is a field, whose raw
    /// value the request gives.
    pub at: Option<i128>,
    /// The metadata its link frames it with.
    pub metadata: Vec<(String, Meta)>,
    /// Why encoding refuses the request for it, where it does: its
    /// payload and record are then the message's own.
    pub refused: Option<Refusal>,
    /// The fields a request can give a param's value in place of their
    /// raw values where their `invalid_when` holds (IR 2.6), in record
    /// order, then the composites it can where their members hold a list of
    /// their `invalid` (IR 2.6), by name, all of which encoding refuses.
    pub unread: Vec<Unread>,
}

/// A field whose `invalid_when` holds in a message (IR 2.6), on no array,
/// so its param maps nothing else in the packet, and the value of that
/// param that gives back the field's raw value: an integer, a bool, text,
/// bytes, a state, or a number with no conversion and no unit. The request
/// for the message's record with this value given for the param in place
/// of the field's raw value is refused, `invalid_raw` at the field
/// (`spec/encoding.md` §9.2): decoding what it would write gives the param
/// no reading. Or a composite whose members, each a field on no array,
/// hold a list of its `invalid`, and the vector that gives them back,
/// refused at their paths.
#[derive(Debug, Clone, PartialEq)]
pub struct Unread {
    /// Its record path: names only, as no array is on it. A composite's is
    /// its members', joined by `,`.
    pub path: String,
    pub param: String,
    pub value: Expected,
}

/// Why encoding refuses a request, and the section of `spec/encoding.md`
/// that says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    /// The error's code.
    pub code: &'static str,
    pub section: &'static str,
    /// Why, as a sentence for a case's note.
    pub why: &'static str,
}

/// A payload's encoding (`spec/decoding.md` §1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Binary,
    Json,
}

/// Which of a family's locators an error is about (§3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocatorRole {
    Alias,
    Version,
}

/// Faults planted in a message, and the error they give.
#[derive(Debug, Clone)]
pub struct Damage {
    /// Each fault's route, one or two of them.
    pub routes: Vec<Route>,
    /// What was planted, for a failing case's report.
    pub planted: String,
    pub failure: Failure,
}

/// Why a message can't be decoded (`spec/decoding.md` §3 to §5, §9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The path of the entry the error names, every index included
    /// (`cells[1].volts`). Padding has no path, so for padding it's its
    /// container's, empty at a packet's top level; empty too for an error
    /// that names no entry: a packet too short for its length, a JSON
    /// document that isn't an object, and routing and identification.
    pub path: String,
    pub problem: Problem,
}

/// What went wrong, with what the error reports: at an entry, or before
/// any (`invalid_json` to `no_packet`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// `past_end`: reading needs the packet's bits up to `needed_bits`,
    /// but it has `available_bits`. `padding` when what runs past is
    /// padding.
    PastEnd {
        needed_bits: u64,
        available_bits: u64,
        padding: bool,
    },
    /// `no_terminator`: no `byte` ends the value before the packet ends.
    NoTerminator { byte: u8 },
    /// `invalid_text`: the bytes aren't text in `encoding`, which is
    /// spelled as the IR spells encodings (`utf8`, `ascii`).
    InvalidText { encoding: &'static str },
    /// `bad_length`: a count or length from a field is `value`, below 0.
    BadLength { value: i128 },
    /// `empty_element`: an array's element takes no bits, as an inner
    /// array of no elements does (§5.5).
    EmptyElement,
    /// `too_short`: the payload has `given_bytes`, fewer than the packet's
    /// `length` of `needed_bytes`, `exact` or at least (§5.1).
    TooShort {
        needed_bytes: u64,
        given_bytes: u64,
        exact: bool,
    },
    /// `bad_checksum`: the checksum holds `stored`, which its algorithm
    /// doesn't accept for the bytes it covers, whose value is `computed`
    /// (§5.6).
    BadChecksum { stored: u64, computed: u64 },
    /// `missing_value`: nothing, or `null`, at a required JSON entry's
    /// `pointer` (§5.3).
    Missing { pointer: String },
    /// `wrong_type`: a JSON entry that takes a value of kind `expected`
    /// (a number, for any number field) found one of kind `found` (§5.3).
    WrongType { expected: JsonKind, found: JsonKind },
    /// `out_of_range`: a number that isn't an integer (§2.3) in the
    /// range of a `uint` field, or of an `int` one when `signed`. `value`
    /// is the number as MDL reports it: an integer literal within 64 bits
    /// as its digits, any other number as its double's canonical text.
    OutOfRange { signed: bool, value: String },
    /// `wrong_encoding`: a family that reads `expected` payloads given one
    /// in `given` (§3.3).
    WrongEncoding { expected: Encoding, given: Encoding },
    /// `invalid_json`: a payload that isn't JSON MDL reads (§2.3).
    InvalidJson,
    /// `unreadable_locator`: a locator that finds nothing usable (§3.1).
    UnreadableLocator { role: LocatorRole },
    /// `unknown_asset`: a native id no binding names at the message's
    /// ground time (§3.3).
    UnknownAsset,
    /// `no_packet`: no packet of the set matches (§4).
    NoPacket,
}

impl Problem {
    /// Its code (§9).
    pub fn code(&self) -> &'static str {
        match self {
            Problem::PastEnd { .. } => "past_end",
            Problem::NoTerminator { .. } => "no_terminator",
            Problem::InvalidText { .. } => "invalid_text",
            Problem::BadLength { .. } => "bad_length",
            Problem::EmptyElement => "empty_element",
            Problem::TooShort { .. } => "too_short",
            Problem::BadChecksum { .. } => "bad_checksum",
            Problem::Missing { .. } => "missing_value",
            Problem::WrongType { .. } => "wrong_type",
            Problem::OutOfRange { .. } => "out_of_range",
            Problem::WrongEncoding { .. } => "wrong_encoding",
            Problem::InvalidJson => "invalid_json",
            Problem::UnreadableLocator { .. } => "unreadable_locator",
            Problem::UnknownAsset => "unknown_asset",
            Problem::NoPacket => "no_packet",
        }
    }
}

/// A raw value, as decoding reads it before any conversion. Floats
/// compare by their bits, so -0.0 isn't 0.0 (every NaN is a NaN: Rust
/// doesn't promise a NaN's payload through a conversion).
#[derive(Debug, Clone)]
pub enum Raw {
    Uint(u64),
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Bytes(Vec<u8>),
    /// An array's elements, in order.
    Array(Vec<Raw>),
    /// A record: each of its fields' raw values, by name, in order.
    Record(Vec<(String, Raw)>),
    /// No reading: a `null` element of a JSON array, which keeps its
    /// position (§5.3).
    Null,
}

/// A sample (`spec/decoding.md` §7.3).
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub param: String,
    pub value: Expected,
    /// The record path of its value, every index included (`f2[1].f0`);
    /// for a composite, its members' paths joined by `,`.
    pub path: String,
    /// The value's position in its innermost array, for a value inside
    /// one.
    pub index: Option<u64>,
    /// For an element of an array with `sample_interval_ms`: how long after
    /// the packet's event time it was taken, in nanoseconds.
    pub time_offset_ns: Option<i64>,
    /// The quality's name, as `spec/decoding.md` §7.3 spells it.
    pub quality: &'static str,
}

/// A field's or scalar element's engineering value (`spec/decoding.md`
/// §7.5): its raw value through its conversion, in its own unit, or its
/// raw value when it has none.
#[derive(Debug, Clone, PartialEq)]
pub struct Engineering {
    /// Its record path, every index included.
    pub path: String,
    pub value: Expected,
    /// The quality's name, by §7.3's rules that need no param.
    pub quality: &'static str,
}

/// A sample's value, by its param's type. Floats compare as [`Raw`]'s do.
#[derive(Debug, Clone)]
pub enum Expected {
    F64(f64),
    I64(i64),
    U64(u64),
    Bool(bool),
    Str(String),
    Bytes(Vec<u8>),
    Enum(String),
    /// A composite's members in order (x, y, z, or w, x, y, z), in its
    /// source's frame, spelled as the IR spells frames (§7.4).
    Vector {
        frame: String,
        members: Vec<f64>,
    },
    /// An instant (IR 2.6), in nanoseconds since 1970-01-01T00:00:00Z.
    Time(i128),
}

/// Two floats are the same value: the same bits, or both NaN.
fn same_float(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
}

/// The binary64 a 32-bit float field's bits read as (`decoding.md` §2.1):
/// its value, or for a NaN the same sign, with the 23 fraction bits at the
/// top of the binary64's 52.
fn binary32(bits: u32) -> f64 {
    let exponent = (bits >> 23) & 0xFF;
    let fraction = bits & 0x007F_FFFF;
    if exponent == 0xFF && fraction != 0 {
        let sign = u64::from(bits & 0x8000_0000) << 32;
        return f64::from_bits(sign | (0x7FF_u64 << 52) | (u64::from(fraction) << 29));
    }
    f64::from(f32::from_bits(bits))
}

/// The bits a binary64 takes in a 32-bit float field (`encoding.md` §4):
/// the nearest binary32, or for a NaN the same sign with the top 23 of its
/// 52 fraction bits, or the quiet bit alone when those are all 0.
fn binary32_bits(x: f64) -> u32 {
    let bits = x.to_bits();
    let exponent = (bits >> 52) & 0x7FF;
    let fraction = bits & ((1_u64 << 52) - 1);
    if exponent == 0x7FF && fraction != 0 {
        // The sign bit, shifted to a binary32's.
        let sign = ((bits >> 32) as u32) & 0x8000_0000;
        // At most 23 bits.
        let top = (fraction >> 29) as u32;
        return sign | 0x7F80_0000 | if top == 0 { 0x0040_0000 } else { top };
    }
    (x as f32).to_bits()
}

impl PartialEq for Raw {
    fn eq(&self, other: &Raw) -> bool {
        match (self, other) {
            (Raw::Uint(a), Raw::Uint(b)) => a == b,
            (Raw::Int(a), Raw::Int(b)) => a == b,
            (Raw::Float(a), Raw::Float(b)) => same_float(*a, *b),
            (Raw::Bool(a), Raw::Bool(b)) => a == b,
            (Raw::Str(a), Raw::Str(b)) => a == b,
            (Raw::Bytes(a), Raw::Bytes(b)) => a == b,
            (Raw::Array(a), Raw::Array(b)) => a == b,
            (Raw::Record(a), Raw::Record(b)) => a == b,
            (Raw::Null, Raw::Null) => true,
            _ => false,
        }
    }
}

impl PartialEq for Expected {
    fn eq(&self, other: &Expected) -> bool {
        match (self, other) {
            (Expected::F64(a), Expected::F64(b)) => same_float(*a, *b),
            (Expected::I64(a), Expected::I64(b)) => a == b,
            (Expected::U64(a), Expected::U64(b)) => a == b,
            (Expected::Bool(a), Expected::Bool(b)) => a == b,
            (Expected::Str(a), Expected::Str(b)) => a == b,
            (Expected::Bytes(a), Expected::Bytes(b)) => a == b,
            (Expected::Enum(a), Expected::Enum(b)) => a == b,
            (Expected::Time(a), Expected::Time(b)) => a == b,
            (
                Expected::Vector { frame, members },
                Expected::Vector {
                    frame: other_frame,
                    members: other_members,
                },
            ) => {
                frame == other_frame
                    && members.len() == other_members.len()
                    && members
                        .iter()
                        .zip(other_members)
                        .all(|(a, b)| same_float(*a, *b))
            }
            _ => false,
        }
    }
}

/// Any telemetry layout validation accepts, of the kinds this module
/// builds, with one to three messages for each packet.
pub fn telemetry() -> BoxedStrategy<Telemetry> {
    case(time_source(), message)
}

/// Layouts as [`telemetry`] makes them, with messages damaged as
/// `layout/body/faults.rs` plants faults in them: each fails with its
/// [`Damage::failure`], or decodes when nothing could be planted in it.
pub fn damaged() -> BoxedStrategy<Telemetry> {
    case(time_source(), body::faults::damaged_message)
}

/// Layouts as [`telemetry`] makes them, some of their strings' and bytes'
/// buffers holding a size tag, or a terminator in a buffer a length field
/// gives (IR 2.5, `spec/decoding.md` §2.2), and their messages. Drawing
/// those after the body, so [`telemetry`] makes what it made before them,
/// seed for seed.
pub fn buffer_telemetry() -> BoxedStrategy<Telemetry> {
    case_of(time_source(), body::buffered_body_spec, message)
}

/// Layouts as [`buffer_telemetry`] makes them, with messages damaged as
/// [`damaged`] damages them.
pub fn buffer_damaged() -> BoxedStrategy<Telemetry> {
    case_of(
        time_source(),
        body::buffered_body_spec,
        body::faults::damaged_message,
    )
}

/// Layouts as [`telemetry`] makes them, some of their arrays given one or
/// two more dimensions: arrays of arrays (IR 2.5, `spec/decoding.md`
/// §5.2), and their messages. Drawing those after the body, so
/// [`telemetry`] makes what it made before them, seed for seed.
pub fn grid_telemetry() -> BoxedStrategy<Telemetry> {
    case_of(time_source(), body::grid_body_spec, message)
}

/// Layouts as [`grid_telemetry`] makes them, with messages damaged as
/// [`damaged`] damages them.
pub fn grid_damaged() -> BoxedStrategy<Telemetry> {
    case_of(
        time_source(),
        body::grid_body_spec,
        body::faults::damaged_message,
    )
}

/// Layouts as [`telemetry`] makes them, each packet's body ending in what
/// runs to the end with one to three entries of one size after it, which
/// sit at the packet's end (IR 2.5, §5.2): fields, padding, fixed records,
/// arrays of a fixed count and checksums, verified first from there
/// (§5.6).
pub fn trailing_telemetry() -> BoxedStrategy<Telemetry> {
    case_of(time_source(), body::trailing_body_spec, message)
}

/// Layouts as [`trailing_telemetry`] makes them, with messages damaged as
/// [`damaged`] damages them: a payload cut too short for the entries after
/// what runs to the end is `past_end`, named by it.
pub fn trailing_damaged() -> BoxedStrategy<Telemetry> {
    case_of(
        time_source(),
        body::trailing_body_spec,
        body::faults::damaged_message,
    )
}

/// Layouts as [`telemetry`] makes them, each packet holding its own
/// length in a field (IR 2.5, §5.1) in place of any other length, right
/// after its time fields: `multiply` 1, 2 or 4 and `add` from -3 to 7.
/// Each message's packet is what it reaches, rounded up to a length the
/// field can hold, with bytes past it now and then, which decoding
/// ignores. Drawing the field after the body, so [`telemetry`] makes what
/// it made before it, seed for seed.
pub fn length_telemetry() -> BoxedStrategy<Telemetry> {
    case_of(time_source(), body::length_body_spec, message)
}

/// Layouts as [`length_telemetry`] makes them, with messages damaged as
/// [`damaged`] damages them, and the length field made to hold another
/// length: a payload cut short of the length is `too_short`, a length
/// below 0 `bad_length`, and one that ends the packet too soon fails
/// where an entry is read past it (§5.1).
pub fn length_damaged() -> BoxedStrategy<Telemetry> {
    case_of(
        time_source(),
        body::length_body_spec,
        body::faults::damaged_message,
    )
}

/// Layouts as [`telemetry`] makes them, some of their fields and scalar
/// elements given a `time` conversion and mapping a time param (IR 2.6,
/// `spec/decoding.md` §7.1): counts of every unit from any epoch on any
/// scale, in binary fractions of the unit now and then, and RFC 3339
/// text. Drawing those after the body, so [`telemetry`] makes what it made
/// before them, seed for seed.
pub fn time_telemetry() -> BoxedStrategy<Telemetry> {
    case_of(time_source(), body::timed_body_spec, message)
}

/// Layouts as [`time_telemetry`] makes them, with messages damaged as
/// [`damaged`] damages them.
pub fn time_damaged() -> BoxedStrategy<Telemetry> {
    case_of(
        time_source(),
        body::timed_body_spec,
        body::faults::damaged_message,
    )
}

/// Layouts as [`time_telemetry`] makes them, some of the fields read for
/// their raw values given a `time` conversion too (IR 2.6): the selectors
/// conditions test, count fields, the fields that hold strings' and
/// bytes' lengths (`spec/decoding.md` §5.4), the `id` that identifies a
/// packet (§4), and the length field of a packet that, now and then,
/// holds its own length (§5.1). What reads them reads the raw value, never
/// the instant. Drawing those after the body, so [`time_telemetry`] makes
/// what it made before them, seed for seed.
pub fn time_reference_telemetry() -> BoxedStrategy<Telemetry> {
    case_of(time_source(), body::time_reference_body_spec, message)
}

/// Layouts as [`time_reference_telemetry`] makes them, with messages
/// damaged as [`damaged`] damages them.
pub fn time_reference_damaged() -> BoxedStrategy<Telemetry> {
    case_of(
        time_source(),
        body::time_reference_body_spec,
        body::faults::damaged_message,
    )
}

/// Layouts as [`telemetry`] makes them, their checksums that may have a
/// byte order of their own (CRCs and sums wider than a byte) stored three
/// times in four in the other byte order than their family's, which they
/// name (IR 2.6, `spec/decoding.md` §5.6), and their messages. Drawing
/// those after the body, so [`telemetry`] makes what it made before them,
/// seed for seed.
pub fn checksum_order_telemetry() -> BoxedStrategy<Telemetry> {
    case_of(time_source(), body::checksum_order_body_spec, message)
}

/// Layouts as [`checksum_order_telemetry`] makes them, with messages
/// damaged as [`damaged`] damages them.
pub fn checksum_order_damaged() -> BoxedStrategy<Telemetry> {
    case_of(
        time_source(),
        body::checksum_order_body_spec,
        body::faults::damaged_message,
    )
}

/// Layouts as [`telemetry`] makes them, some of their fields given an
/// `invalid_when` (IR 2.6, `spec/decoding.md` §7.2): a test on a flag
/// right before the field or after it, on a selector or flag it shares
/// with what's before it, or on its own raw value (a string's made one
/// ASCII letter). In a packet or a struct type, so each record of an
/// array of structs reads its own flag; a composite's members among them,
/// and count fields and the fields that hold a length, which counts and
/// lengths still read raw (§5.4). Where its test holds, a field's sample
/// and engineering value are its raw value, `invalid`, as a sentinel's
/// are, and a composite's with them; a request giving its param a value
/// there is refused ([`Encoded::unread`]), and one leaving a count or
/// length out has it worked out. Drawing those after the body, so
/// [`telemetry`] makes what it made before them, seed for seed.
pub fn marked_telemetry() -> BoxedStrategy<Telemetry> {
    case_of(time_source(), body::marked_body_spec, message)
}

/// Layouts as [`marked_telemetry`] makes them, with messages damaged as
/// [`damaged`] damages them.
pub fn marked_damaged() -> BoxedStrategy<Telemetry> {
    case_of(
        time_source(),
        body::marked_body_spec,
        body::faults::damaged_message,
    )
}

/// Layouts as [`telemetry`] makes them, most of their composites given an
/// `invalid` (IR 2.6, `spec/decoding.md` §7.4): one to three lists of raw
/// member values, all zeros or any their members can hold. A message's
/// members hold one of them now and then, so the composite's sample is
/// `invalid`, or nearly one: its values in other members, or one of them
/// changed. A request giving the composite a value that becomes one is
/// refused ([`Encoded::unread`]). Drawing those after the body, so
/// [`telemetry`] makes what it made before them, seed for seed.
pub fn listed_telemetry() -> BoxedStrategy<Telemetry> {
    case_of(time_source(), body::listed_body_spec, message)
}

/// Layouts as [`listed_telemetry`] makes them, with messages damaged as
/// [`damaged`] damages them.
pub fn listed_damaged() -> BoxedStrategy<Telemetry> {
    case_of(
        time_source(),
        body::listed_body_spec,
        body::faults::damaged_message,
    )
}

/// Layouts as [`telemetry`] makes them, most of their number fields and
/// scalar elements given a `piecewise` conversion (IR 2.6,
/// `spec/decoding.md` §7.1), a composite's members among them: segments
/// with every kind of end, gaps between them, and segments of one value. A
/// message's values are at the segments' ends and right beside them more
/// often than chance would put them. Drawing those after the body, so
/// [`telemetry`] makes what it made before them, seed for seed.
pub fn pieced_telemetry() -> BoxedStrategy<Telemetry> {
    case_of(time_source(), body::pieced_body_spec, message)
}

/// Layouts as [`pieced_telemetry`] makes them, with messages damaged as
/// [`damaged`] damages them.
pub fn pieced_damaged() -> BoxedStrategy<Telemetry> {
    case_of(
        time_source(),
        body::pieced_body_spec,
        body::faults::damaged_message,
    )
}

/// Layouts of one to four packets told apart by identify keys that match
/// sets of values (IR 2.6, `spec/decoding.md` §4): their byte-wide `id`,
/// and now and then a `sub` after it, each matching one value, values
/// listed, every value but one, or a range with one bound or two. Packets
/// nest, as validation requires: a packet for 15 inside one for 10 to 19,
/// one for 15 with a `sub` of 1 or 2 inside that, and now and then a
/// catch-all, which every message no other packet takes decodes as. Each
/// packet's one to three messages hold values only it matches, at a key's
/// edges or a byte's ends now and then.
pub fn identify_telemetry() -> BoxedStrategy<Telemetry> {
    identify::case(false)
}

/// Layouts as [`identify_telemetry`] makes them, some messages holding
/// values no packet matches (`no_packet`), and some cut to their id, so a
/// key on their `sub` can't be read (§4): a less specific packet then
/// takes the message, if one matches, and fails on so short a payload.
pub fn identify_damaged() -> BoxedStrategy<Telemetry> {
    identify::case(true)
}

/// A bundle whose packets' identify keys aren't kept nested, and what
/// validation says of them (`spec/decoding.md` §4): of any two packets one
/// message can match, one must be more specific, so a packet a message
/// can match alike with an earlier one, neither more specific, is refused
/// (`ambiguous_identify`).
#[derive(Debug, Clone)]
pub struct Validation {
    pub bundle: Value,
    /// Each packet's name, by index.
    pub packets: Vec<String>,
    /// For each packet, by index, the earlier packets it can't be told
    /// apart from, as this crate reads §4: none for a packet validation
    /// accepts.
    pub conflicts: Vec<Vec<usize>>,
}

/// Two to six packets told apart by identify keys as [`identify_telemetry`]
/// draws them, kept whether they nest or not: now and then the same
/// identity twice, and a catch-all. Validation refuses each packet that
/// can match a message alike with an earlier one, neither more specific.
pub fn identify_validation() -> BoxedStrategy<Validation> {
    identify::validation()
}

/// Two to six packets told apart by identify keys of every shape
/// [`keys_telemetry`] and [`bytes_keys_telemetry`] draw, kept whether they
/// nest or not, as [`identify_validation`] keeps them.
pub fn keys_validation() -> BoxedStrategy<Validation> {
    keys::validation()
}

/// Packets told apart by identify keys of every shape a binary family can
/// have (IR 2.6): a signed key in each form, one of an odd size at an odd
/// offset, one in the other byte order from its family's, and metadata
/// keys of integers and of text. Each packet's messages hold values only
/// it matches; a metadata key a message's link leaves out gives way to a
/// less specific packet, which decodes it.
pub fn keys_telemetry() -> BoxedStrategy<Telemetry> {
    keys::case(false)
}

/// As [`keys_telemetry`], some messages holding values no packet matches,
/// which are `no_packet`.
pub fn keys_damaged() -> BoxedStrategy<Telemetry> {
    keys::case(true)
}

/// Packets told apart by a bytes identify key (IR 2.6) of 1 to 16 bytes
/// after the id, read in packet order whatever the family's byte order,
/// matching one value, values listed or every value but one, beside the id
/// and now and then metadata keys. Each packet's messages hold a value
/// only it matches: one a set names, or one none does.
pub fn bytes_keys_telemetry() -> BoxedStrategy<Telemetry> {
    keys::bytes_case(false)
}

/// As [`bytes_keys_telemetry`], some messages holding values no packet
/// matches, which are `no_packet`.
pub fn bytes_keys_damaged() -> BoxedStrategy<Telemetry> {
    keys::bytes_case(true)
}

/// The bundle with what the vendor calls them (IR 2.5) on every packet,
/// command packet, struct type and named entry of its sets, none of them
/// its name, stating 2.5. Only people read them, so every message decodes,
/// encodes and is refused as without them.
pub fn with_vendor_names(bundle: &mut Value) {
    fn entries(container: &mut Value) {
        for entry in container["entries"].as_array_mut().into_iter().flatten() {
            if let Some(name) = entry["name"].as_str().map(str::to_string) {
                entry["vendor_name"] = json!(format!("{name} (as the vendor writes it)"));
            }
        }
    }
    for set in bundle["sets"].as_array_mut().into_iter().flatten() {
        if let Some(types) = set["types"].as_object_mut() {
            for (name, ty) in types.iter_mut() {
                ty["vendor_name"] = json!(format!("{name} type"));
                entries(ty);
            }
        }
        for key in ["packets", "commands"] {
            for packet in set[key].as_array_mut().into_iter().flatten() {
                let name = packet["name"].as_str().unwrap_or_default().to_string();
                packet["vendor_name"] = json!(format!("the {name} packet"));
                entries(packet);
            }
        }
    }
    bundle["mdl_version"] = json!("2.5");
}

/// The bundle with a significance and verifiers (IR 2.5) on every command
/// packet of its sets, stating 2.5: each packet's level the next of the
/// six, a reason on every other one, and verifiers of three stages over
/// catalog params it adds (`verify.*`) and, where the set has telemetry
/// packets, its first. They change no byte, so every request encodes,
/// decodes and is refused as without them.
pub fn with_significance_and_verifiers(bundle: &mut Value) {
    const LEVELS: [&str; 6] = ["none", "watch", "warning", "distress", "critical", "severe"];
    if !bundle["catalog"].is_object() {
        bundle["catalog"] = json!({});
    }
    if !bundle["catalog"]["params"].is_object() {
        bundle["catalog"]["params"] = json!({});
    }
    if let Some(params) = bundle["catalog"]["params"].as_object_mut() {
        params.insert(
            "verify.state".to_string(),
            json!({ "type": "enum", "states": ["IDLE", "BUSY", "DONE"] }),
        );
        params.insert(
            "verify.level".to_string(),
            json!({ "type": "f64", "unit": "V" }),
        );
        params.insert("verify.count".to_string(), json!({ "type": "i64" }));
        params.insert("verify.flag".to_string(), json!({ "type": "bool" }));
    }
    let compare = |param: &str, op: &str, value: Value| json!({ "kind": "compare", "param": param, "op": op, "value": value });
    for set in bundle["sets"].as_array_mut().into_iter().flatten() {
        let first = set["packets"][0]["name"].as_str().map(str::to_string);
        for (index, packet) in set["commands"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let name = packet["name"].as_str().unwrap_or_default().to_string();
            let mut significance = json!({ "level": LEVELS[index % LEVELS.len()] });
            if index % 2 == 0 {
                significance["reason"] = json!(format!("{name}, as the vendor rates it"));
            }
            packet["significance"] = significance;
            let acknowledged = match &first {
                Some(first) => json!({ "kind": "packet", "packet": first }),
                None => compare("verify.state", "ne", json!("IDLE")),
            };
            let count = i64::try_from(index).unwrap_or(0) + 1;
            // A fraction of a millisecond, and a window for each packet.
            let stop_ms = 1000.25 + f64::from(u32::try_from(index).unwrap_or(0));
            packet["verifiers"] = json!([
                { "stage": "accepted", "name": "ack", "when": acknowledged,
                  "window": { "start_ms": 0, "stop_ms": stop_ms, "relative_to": "release" } },
                { "stage": "complete", "description": format!("{name} is done"),
                  "when": { "kind": "all", "conditions": [
                      compare("verify.state", "eq", json!("DONE")),
                      compare("verify.level", "ge", json!(2.5)),
                      compare("verify.count", "lt", json!(count)),
                  ] },
                  "window": { "start_ms": 0.5, "stop_ms": 30000, "relative_to": "last_passed" } },
                { "stage": "failed",
                  "when": { "kind": "any", "conditions": [
                      { "kind": "change", "param": "verify.count", "by": -1 },
                      compare("verify.flag", "eq", json!(true)),
                  ] },
                  "window": { "start_ms": 0, "stop_ms": 60000, "relative_to": "release" } },
            ]);
        }
    }
    bundle["mdl_version"] = json!("2.5");
}

/// Layouts as [`telemetry`] makes them, but always with boot time: after
/// its other packets, each has a correlation packet, whose clocks teach
/// when its asset booted (§8.2).
pub fn boot_telemetry() -> BoxedStrategy<Telemetry> {
    case(boot_source(), message)
}

/// A family and its set, its time source from `time`, with one to three
/// messages from `message` for each packet. With boot time, the set's last
/// packet is its correlation packet.
fn case(
    time: BoxedStrategy<TimeSource>,
    message: fn(PacketLayout, TimeSource) -> BoxedStrategy<Message>,
) -> BoxedStrategy<Telemetry> {
    case_of(time, body_spec, message)
}

/// [`case`], with each packet's body from `body`.
fn case_of(
    time: BoxedStrategy<TimeSource>,
    body: fn() -> BoxedStrategy<BodySpec>,
    message: fn(PacketLayout, TimeSource) -> BoxedStrategy<Message>,
) -> BoxedStrategy<Telemetry> {
    (any::<bool>(), time)
        .prop_flat_map(move |(little, time)| {
            let packet = (body(), time_fields(&time));
            let correlation = match &time {
                TimeSource::Boot { clock_unit, .. } => {
                    correlation_spec(*clock_unit).prop_map(Some).boxed()
                }
                _ => Just(None).boxed(),
            };
            (Just(little), Just(time), vec(packet, 1..=3), correlation)
        })
        .prop_flat_map(move |(little, time, packets, correlation)| {
            let mut packets: Vec<PacketLayout> = packets
                .into_iter()
                .enumerate()
                .map(|(index, (body, count))| {
                    lay_out(PacketShape::single(index), little, &time, count, None, body)
                })
                .collect();
            if let Some(correlation) = correlation {
                let id = u8::try_from(packets.len() + 1).unwrap_or(u8::MAX);
                let shape = PacketShape {
                    name: time::CORRELATION_PACKET.into(),
                    params: "corr".into(),
                    id,
                    identify: json!({ "id": id }),
                    header: Vec::new(),
                };
                packets.push(lay_out(
                    shape,
                    little,
                    &time,
                    TimeFields::default(),
                    Some(correlation),
                    BodySpec::fields(Vec::new()),
                ));
            }
            let messages: Vec<BoxedStrategy<Vec<Message>>> = packets
                .iter()
                .map(|packet| vec(message(packet.clone(), time.clone()), 1..=3).boxed())
                .collect();
            (Just(little), Just(time), Just(packets), messages)
        })
        .prop_map(|(little, time, packets, messages)| assemble(little, &time, &packets, messages))
        .boxed()
}

// ---- What a field is -----------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Text {
    Utf8,
    Ascii,
    Latin1,
}

impl Text {
    /// Its name, as the IR spells it.
    fn name(self) -> &'static str {
        match self {
            Text::Utf8 => "utf8",
            Text::Ascii => "ascii",
            Text::Latin1 => "latin1",
        }
    }
}

/// The most bytes a string or bytes value of a length that varies has in a
/// message.
const MOST_BYTES: u32 = 8;

/// How many bytes a string or bytes value takes (§5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Length {
    /// `bytes` bytes. With a terminator the value ends at the first one
    /// among them, and the rest is padding (a C `char[16]`); with a size
    /// tag of `tag` bits at their start (IR 2.5), the value is as many
    /// bytes after it as it says, and the rest is padding (§2.2).
    Fixed {
        bytes: u32,
        terminator: Option<u8>,
        tag: Option<u32>,
    },
    /// Up to a terminator byte, which ends the value but isn't part of it.
    Terminated(u8),
    /// `raw * multiply + add` bytes, `raw` read from a field of `bits` right
    /// before it (§5.4): a buffer that holds the value and what's
    /// `inside` it besides (IR 2.5 for a terminator or a tag).
    Field {
        bits: u32,
        multiply: u32,
        add: i64,
        inside: Inside,
    },
    /// The rest of the packet.
    Remaining,
}

/// What a buffer a length field gives holds besides its value (§2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Inside {
    /// Nothing: the value fills it.
    Value,
    /// A terminator after the value; the rest is padding.
    Terminator(u8),
    /// A size tag of this many bits before the value.
    Tag(u32),
}

impl Length {
    /// A fixed length of `bytes`, without a terminator or a size tag.
    fn fixed(bytes: u32) -> Length {
        Length::Fixed {
            bytes,
            terminator: None,
            tag: None,
        }
    }

    /// The byte that ends its value, if one does.
    fn terminator(self) -> Option<u8> {
        match self {
            Length::Fixed { terminator, .. } => terminator,
            Length::Terminated(byte) => Some(byte),
            Length::Field {
                inside: Inside::Terminator(byte),
                ..
            } => Some(byte),
            Length::Field { .. } | Length::Remaining => None,
        }
    }

    /// The size of the tag at its buffer's start, if it has one.
    fn tag(self) -> Option<u32> {
        match self {
            Length::Fixed { tag, .. } => tag,
            Length::Field {
                inside: Inside::Tag(bits),
                ..
            } => Some(bits),
            _ => None,
        }
    }

    /// The bytes a buffer a length field gives holds besides the value: a
    /// terminator's, or a tag's.
    fn extra(self) -> usize {
        match self {
            Length::Field { inside, .. } => match inside {
                Inside::Value => 0,
                Inside::Terminator(_) => 1,
                Inside::Tag(bits) => bits as usize / 8,
            },
            _ => 0,
        }
    }

    /// How many bytes its value can have in a message: exactly a fixed
    /// length's without a terminator, up to it with one, those a length
    /// field can say (up to [`MOST_BYTES`]), or up to [`MOST_BYTES`]. Some
    /// count is always above 0: a length field of 2 bits or more holds 2
    /// and 3, which say `2m + a` and `3m + a` bytes, and for the scales
    /// [`varying_length`] makes one of those is from 1 to 8.
    fn value_bytes(self) -> Vec<usize> {
        match self {
            Length::Fixed {
                bytes,
                terminator: None,
                tag: None,
            } => vec![bytes as usize],
            // After a tag, up to what's left of the buffer, which a tag of
            // 8 bits or more holds.
            Length::Fixed {
                bytes,
                tag: Some(bits),
                ..
            } => (0..=bytes.saturating_sub(bits / 8) as usize).collect(),
            Length::Fixed { bytes, .. } => (0..=bytes as usize).collect(),
            Length::Field { .. } => (0..=MOST_BYTES as usize)
                .filter(|&bytes| self.field_raw(bytes).is_some())
                .collect(),
            Length::Terminated(_) | Length::Remaining => (0..=MOST_BYTES as usize).collect(),
        }
    }

    /// The raw value a length field holds for a value of `bytes` bytes:
    /// `(buffer - add) / multiply`, the buffer being the value and what's
    /// inside it besides, if that's a whole number its field holds.
    fn field_raw(self, bytes: usize) -> Option<u64> {
        let Length::Field {
            bits,
            multiply,
            add,
            ..
        } = self
        else {
            return None;
        };
        let buffer = bytes + self.extra();
        let rest = i128::try_from(buffer).ok()? - i128::from(add);
        let multiply = i128::from(multiply);
        if rest < 0 || rest % multiply != 0 {
            return None;
        }
        let raw = u64::try_from(rest / multiply).ok()?;
        raw.checked_shr(bits)
            .is_none_or(|high| high == 0)
            .then_some(raw)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Uint(u32),
    Int(u32, Form),
    Float(u32),
    Bool,
    Text { length: Length, text: Text },
    Bytes(Length),
}

impl Kind {
    /// Its size in bits; for a string or bytes whose length varies, the
    /// fewest it takes (its terminator alone, or nothing), since what
    /// varies is whole bytes.
    fn bits(&self) -> u32 {
        match self {
            Kind::Uint(bits) | Kind::Int(bits, _) | Kind::Float(bits) => *bits,
            Kind::Bool => 1,
            // A buffer a length field gives may be empty, as validation
            // counts it, whatever it holds besides its value.
            Kind::Text { length, .. } | Kind::Bytes(length) => match length {
                Length::Fixed { bytes, .. } => bytes * 8,
                Length::Terminated(_) => 8,
                Length::Field { .. } | Length::Remaining => 0,
            },
        }
    }

    /// The most bits a value of it takes in a message.
    fn most_bits(&self) -> u32 {
        match self {
            Kind::Text { length, .. } | Kind::Bytes(length) => match length {
                Length::Fixed { bytes, .. } => bytes * 8,
                Length::Terminated(_) => (MOST_BYTES + 1) * 8,
                Length::Field { .. } => (MOST_BYTES + length.extra() as u32) * 8,
                Length::Remaining => MOST_BYTES * 8,
            },
            _ => self.bits(),
        }
    }

    /// A string's or bytes' length.
    fn length(&self) -> Option<Length> {
        match self {
            Kind::Text { length, .. } | Kind::Bytes(length) => Some(*length),
            _ => None,
        }
    }

    /// Whether it has a byte order (§2.1): only integers and floats do.
    fn ordered(&self) -> bool {
        matches!(self, Kind::Uint(_) | Kind::Int(..) | Kind::Float(_))
    }

    /// Whether its size tag has a byte order: a string's or bytes' tag
    /// wider than a byte, whose order is the value's (§2.1, §2.2).
    fn tag_ordered(&self) -> bool {
        self.length()
            .and_then(Length::tag)
            .is_some_and(|bits| bits > 8)
    }

    /// Whether it starts on a byte whatever its order (§2.2).
    fn on_a_byte(&self) -> bool {
        self.length().is_some()
    }

    /// The same kind of integer, `bits` wide.
    fn widened(&self, bits: u32) -> Kind {
        match self {
            Kind::Uint(_) => Kind::Uint(bits),
            Kind::Int(_, form) => Kind::Int(bits, *form),
            other => other.clone(),
        }
    }

    /// The integers an integer field holds.
    fn integers(&self) -> Option<RangeInclusive<i128>> {
        match self {
            Kind::Uint(bits) => Some(0..=(1_i128 << bits) - 1),
            Kind::Int(bits, form) => Some(form.range(*bits)),
            _ => None,
        }
    }

    /// Text of ASCII letters fits it: an ASCII or Latin-1 string without a
    /// terminator, or with a NUL one. State names and text sentinels are
    /// such text.
    fn takes_letters(&self) -> bool {
        matches!(
            self,
            Kind::Text { text, length }
                if *text != Text::Utf8 && matches!(length.terminator(), None | Some(0))
        )
    }
}

/// How an `int`'s bits hold negative values (§2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    TwosComplement,
    SignMagnitude,
    OnesComplement,
}

impl Form {
    /// The integers `bits` bits hold: two's complement one more negative
    /// than positive, the others as many of each, with two zeros.
    fn range(self, bits: u32) -> RangeInclusive<i128> {
        let half = 1_i128 << (bits - 1);
        match self {
            Form::TwosComplement => -half..=half - 1,
            Form::SignMagnitude | Form::OnesComplement => -(half - 1)..=half - 1,
        }
    }

    /// The bits that hold `n`, which the form holds in `bits` bits; 0 as
    /// +0.
    fn bits_of(self, n: i128, bits: u32) -> u64 {
        let magnitude = n.unsigned_abs() as u64;
        match self {
            _ if n >= 0 => magnitude,
            Form::TwosComplement => fit(magnitude.wrapping_neg(), bits),
            Form::SignMagnitude => (1 << (bits - 1)) | magnitude,
            Form::OnesComplement => fit(!magnitude, bits),
        }
    }

    /// Its name as `signed` spells it; two's complement isn't spelled.
    fn name(self) -> Option<&'static str> {
        match self {
            Form::TwosComplement => None,
            Form::SignMagnitude => Some("sign_magnitude"),
            Form::OnesComplement => Some("ones_complement"),
        }
    }
}

/// Where a field or element sits, which decides the kinds it can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// An entry of a packet or struct type: any kind, its length fixed, up
    /// to a terminator or from a field.
    Entry,
    /// An array's element. It has no fields of its own to take a length
    /// from, and where the count varies it's whole bytes, so not a bool.
    Element { varying: bool },
}

/// The param a field maps to, and through what.
#[derive(Debug, Clone, PartialEq)]
enum Meaning {
    U64,
    I64,
    Bool,
    Str,
    Bytes,
    /// A string field's text, one of these states.
    TextState(Vec<String>),
    /// An enum param, through these (raw, name) states.
    States(Vec<(i128, String)>),
    /// An f64 param, through a conversion, from the field's unit into the
    /// param's.
    Number {
        conversion: Numeric,
        units: Option<(&'static str, &'static str)>,
    },
    /// A time param (IR 2.6), through a `time` conversion.
    Time(TimeMeaning),
}

/// A numeric conversion (§7.1).
#[derive(Debug, Clone, PartialEq)]
enum Numeric {
    Plain,
    Linear {
        scale: f64,
        offset: f64,
    },
    Poly(Vec<f64>),
    Table {
        points: Vec<(f64, f64)>,
        step: bool,
        extrapolate: bool,
    },
    Spline {
        points: Vec<(f64, f64)>,
        extrapolate: bool,
    },
    /// Its segments, in increasing raw order (IR 2.6).
    Piecewise(Vec<Piece>),
}

/// A sentinel (§7.2): an integer, or text.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Sentinel {
    Int(i128),
    Text(String),
}

/// A field or scalar array element, before it's laid out.
#[derive(Debug, Clone)]
struct FieldSpec {
    kind: Kind,
    meaning: Meaning,
    invalid: Vec<Sentinel>,
    /// Whether it asks for the other byte order than its family's.
    flip: bool,
    /// Whether it maps to a param: a field to its own, an element to its
    /// array's.
    mapped: bool,
    /// What the field that holds its length means, where a field gives a
    /// string's or bytes' length: a plain `U64` but in a body whose
    /// references may read times (`body::time_reference_body_spec`).
    /// Boxed, as every field and element carries one and few use it.
    length_meaning: Box<Meaning>,
    /// Its `invalid_when` (IR 2.6): only a field's, and only in a marked
    /// body (`body::marked_body_spec`) or packet.
    mark: Option<Box<Mark>>,
    /// The `invalid_when` of the field that holds its length, where a
    /// field gives a string's or bytes' length: only in a marked body.
    length_mark: Option<Box<Mark>>,
}

fn field_spec() -> BoxedStrategy<FieldSpec> {
    spec_of(kind(Slot::Entry))
}

/// Any kind a field or element can have where it sits.
fn kind(slot: Slot) -> BoxedStrategy<Kind> {
    let texts = select(&[Text::Utf8, Text::Ascii, Text::Latin1][..]);
    let text = (texts, text_length(slot))
        .prop_map(|(text, length)| Kind::Text { length, text })
        .boxed();
    let bytes = prop_oneof![
        3 => (1_u32..=8).prop_map(Length::fixed),
        1 => varying_length(slot),
    ]
    .prop_map(Kind::Bytes)
    .boxed();
    let mut kinds = vec![
        (3, (1_u32..=64).prop_map(Kind::Uint).boxed()),
        (
            3,
            (1_u32..=64)
                .prop_map(|bits| Kind::Int(bits, Form::TwosComplement))
                .boxed(),
        ),
        // A 1-bit sign-magnitude or ones' complement int holds only zero.
        (
            1,
            (
                2_u32..=64,
                select(&[Form::SignMagnitude, Form::OnesComplement][..]),
            )
                .prop_map(|(bits, form)| Kind::Int(bits, form))
                .boxed(),
        ),
        (2, select(&[32_u32, 64][..]).prop_map(Kind::Float).boxed()),
        (2, text),
        (1, bytes),
    ];
    if slot != (Slot::Element { varying: true }) {
        kinds.push((1, Just(Kind::Bool).boxed()));
    }
    proptest::strategy::Union::new_weighted(kinds).boxed()
}

/// A string's length: fixed (1 to 12 bytes, maybe ending at a terminator)
/// most of the time, else one that varies.
fn text_length(slot: Slot) -> BoxedStrategy<Length> {
    let fixed = (1_u32..=12, proptest::option::of(any::<u8>())).prop_map(|(bytes, terminator)| {
        Length::Fixed {
            bytes,
            terminator,
            tag: None,
        }
    });
    prop_oneof![3 => fixed, 1 => varying_length(slot)].boxed()
}

/// A length that varies: up to a terminator, or, for an entry, from a
/// field of 2 to 16 bits, scaled now and then (§5.4), with a negative
/// `add` a quarter of the time, so a raw 0 says a length below 0.
fn varying_length(slot: Slot) -> BoxedStrategy<Length> {
    let terminated = any::<u8>().prop_map(Length::Terminated);
    if slot != Slot::Entry {
        return terminated.boxed();
    }
    let field = (
        2_u32..=16,
        prop_oneof![3 => Just(1_u32), 1 => 2_u32..=3],
        prop_oneof![2 => Just(0_i64), 1 => -2_i64..=-1, 1 => 1_i64..=2],
    )
        .prop_map(|(bits, multiply, add)| Length::Field {
            bits,
            multiply,
            add,
            inside: Inside::Value,
        });
    prop_oneof![terminated, field].boxed()
}

/// A string or bytes that runs to the packet's end.
fn remaining_kind() -> BoxedStrategy<Kind> {
    prop_oneof![
        select(&[Text::Utf8, Text::Ascii, Text::Latin1][..]).prop_map(|text| Kind::Text {
            length: Length::Remaining,
            text,
        }),
        Just(Kind::Bytes(Length::Remaining)),
    ]
    .boxed()
}

/// A field of one of `kinds`, with any meaning and sentinels it can have,
/// mapped most of the time.
fn spec_of(kinds: BoxedStrategy<Kind>) -> BoxedStrategy<FieldSpec> {
    (kinds, any::<bool>(), proptest::bool::weighted(0.85))
        .prop_flat_map(|(kind, flip, mapped)| {
            (meaning(&kind), sentinels(&kind), Just(kind)).prop_map(
                move |(meaning, invalid, kind)| FieldSpec {
                    kind,
                    meaning,
                    invalid,
                    flip,
                    mapped,
                    length_meaning: Box::new(Meaning::U64),
                    mark: None,
                    length_mark: None,
                },
            )
        })
        .boxed()
}

/// A meaning the field can have (validation's mapping rules).
fn meaning(kind: &Kind) -> BoxedStrategy<Meaning> {
    match kind {
        Kind::Uint(bits) => {
            let mut choices = vec![
                Just(Meaning::U64).boxed(),
                Just(Meaning::Bool).boxed(),
                number(kind),
                number(kind),
                states(kind),
            ];
            if *bits <= 63 {
                choices.push(Just(Meaning::I64).boxed());
            }
            proptest::strategy::Union::new(choices).boxed()
        }
        Kind::Int(..) => prop_oneof![
            1 => Just(Meaning::I64),
            1 => Just(Meaning::Bool),
            2 => number(kind),
            1 => states(kind),
        ]
        .boxed(),
        Kind::Float(_) => number(kind),
        Kind::Bool => Just(Meaning::Bool).boxed(),
        Kind::Text { .. } if kind.takes_letters() => prop_oneof![
            Just(Meaning::Str),
            btree_set(letters(kind), 1..=3)
                .prop_map(|names| Meaning::TextState(names.into_iter().collect())),
        ]
        .boxed(),
        Kind::Text { .. } => Just(Meaning::Str).boxed(),
        Kind::Bytes(_) => Just(Meaning::Bytes).boxed(),
    }
}

/// `text` with each `é` decomposed (`e` and U+0301) and each decomposed
/// one composed: the same to a reader that normalizes, other text to one
/// that doesn't.
fn twin(text: &str) -> String {
    let mut twin = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{e9}' => twin.push_str("e\u{301}"),
            'e' if chars.peek() == Some(&'\u{301}') => {
                chars.next();
                twin.push('\u{e9}');
            }
            c => twin.push(c),
        }
    }
    twin
}

/// ASCII letters that fit a field that [`Kind::takes_letters`]: at least
/// one, and as many as its value can have.
fn letters(kind: &Kind) -> BoxedStrategy<String> {
    let mut counts = kind.length().map(Length::value_bytes).unwrap_or_default();
    counts.retain(|&count| count > 0);
    select(counts)
        .prop_flat_map(|count| vec(select(&b"abcdefghij"[..]), count))
        .prop_map(|letters| letters.into_iter().map(char::from).collect())
        .boxed()
}

/// An f64 meaning: through any numeric conversion, in any units.
fn number(kind: &Kind) -> BoxedStrategy<Meaning> {
    number_in(kind, proptest::option::of(units()).boxed())
}

/// An f64 meaning: through any numeric conversion, in `units` (the
/// field's and its param's).
fn number_in(
    kind: &Kind,
    units: BoxedStrategy<Option<(&'static str, &'static str)>>,
) -> BoxedStrategy<Meaning> {
    let linear = (scale(), -1e3..1e3_f64)
        .prop_map(|(scale, offset)| Numeric::Linear { scale, offset })
        .boxed();
    let poly = vec(-10.0..10.0_f64, 1..=4).prop_map(Numeric::Poly).boxed();
    let table = (points(kind), any::<bool>(), any::<bool>())
        .prop_map(|(points, step, extrapolate)| Numeric::Table {
            points,
            step,
            extrapolate,
        })
        .boxed();
    let spline = (points(kind), any::<bool>())
        .prop_map(|(points, extrapolate)| Numeric::Spline {
            points,
            extrapolate,
        })
        .boxed();
    let conversion = prop_oneof![
        2 => Just(Numeric::Plain),
        2 => linear,
        1 => poly,
        2 => table,
        1 => spline,
    ];
    (conversion, units)
        .prop_map(|(conversion, units)| Meaning::Number { conversion, units })
        .boxed()
}

/// The time between a block's samples, in milliseconds: some at half a
/// nanosecond's tie (2.5e-6 puts element 1 at 2.5 ns, which rounds to 3),
/// and any from a microsecond to ten seconds.
fn interval() -> BoxedStrategy<f64> {
    prop_oneof![
        1 => select(&[5e-7, 1.5e-6, 2.5e-6, 0.125, 1.0, 1000.0 / 3.0][..]),
        2 => 1e-3..1e4_f64,
    ]
    .boxed()
}

/// A field's unit and its param's, of one dimension (maybe the same code).
fn units() -> BoxedStrategy<(&'static str, &'static str)> {
    select(UNIT_GROUPS)
        .prop_flat_map(|group| (select(group), select(group)))
        .boxed()
}

/// A linear scale: nonzero, from a thousandth to a thousand either way.
fn scale() -> BoxedStrategy<f64> {
    (1e-3..1e3_f64, any::<bool>())
        .prop_map(|(scale, negative)| if negative { -scale } else { scale })
        .boxed()
}

/// Two to five calibration points in strictly increasing raw order. An
/// integer field's are integers it holds (within ±1000), so its values can
/// land on them; a float field's are quarters.
fn points(kind: &Kind) -> BoxedStrategy<Vec<(f64, f64)>> {
    let raws: BoxedStrategy<Vec<f64>> = match kind.integers() {
        Some(range) => {
            let low = (*range.start()).max(-1000);
            let high = (*range.end()).min(1000);
            let most = usize::try_from(high - low + 1).unwrap_or(5).min(5);
            btree_set(low..=high, 2..=most)
                .prop_map(|raws| raws.into_iter().map(|raw| raw as f64).collect())
                .boxed()
        }
        None => btree_set(-4000_i32..=4000, 2..=5)
            .prop_map(|raws| raws.into_iter().map(|raw| f64::from(raw) / 4.0).collect())
            .boxed(),
    };
    raws.prop_flat_map(|raws| {
        let count = raws.len();
        (Just(raws), vec(-1e6..1e6_f64, count))
    })
    .prop_map(|(raws, values)| raws.into_iter().zip(values).collect())
    .boxed()
}

/// One to four states with distinct raw values the field holds.
fn states(kind: &Kind) -> BoxedStrategy<Meaning> {
    let range = kind.integers().unwrap_or(0..=0);
    btree_set(range, 1..=4)
        .prop_map(|raws| {
            Meaning::States(
                raws.into_iter()
                    .enumerate()
                    .map(|(index, raw)| (raw, format!("S{index}")))
                    .collect(),
            )
        })
        .boxed()
}

/// Up to two sentinels the field can hold: integers in an integer field's
/// range, small integers for a float, letters for text that takes them.
fn sentinels(kind: &Kind) -> BoxedStrategy<Vec<Sentinel>> {
    let set = |values: BoxedStrategy<Sentinel>| {
        btree_set(values, 0..=2)
            .prop_map(|set: BTreeSet<Sentinel>| set.into_iter().collect())
            .boxed()
    };
    match kind {
        Kind::Uint(_) | Kind::Int(..) => set(kind
            .integers()
            .unwrap_or(0..=0)
            .prop_map(Sentinel::Int)
            .boxed()),
        Kind::Float(_) => set((-1000_i128..=1000).prop_map(Sentinel::Int).boxed()),
        Kind::Text { .. } if kind.takes_letters() => {
            set(letters(kind).prop_map(Sentinel::Text).boxed())
        }
        _ => Just(Vec::new()).boxed(),
    }
}

// ---- Laying a packet out ------------------------------------------------

/// A field or scalar array element, laid out: how it's read, and what it
/// means.
#[derive(Debug, Clone)]
struct Placed {
    name: String,
    /// The param it maps to; an element maps to its array's.
    param: Option<String>,
    kind: Kind,
    meaning: Meaning,
    invalid: Vec<Sentinel>,
    /// Whether it's read little-endian.
    little: bool,
    /// Whether it spells its byte order: it isn't the family's, and it
    /// matters where the value sits.
    explicit: bool,
    /// When it has no reading (IR 2.6, §7.2): a test on a field of its
    /// container. Only a field has one.
    invalid_when: Option<Box<Condition>>,
}

#[derive(Debug, Clone)]
struct PacketLayout {
    name: String,
    /// The value of its first byte, which identifies it.
    id: u8,
    /// The keys that identify it, as IR JSON.
    identify: Value,
    /// Fields right after the id (a native id, a version, an identify
    /// key, a spare), each message giving their raw bits.
    header: Vec<HeaderField>,
    /// Whether its family is little-endian.
    little: bool,
    /// Its count field (an elapsed count or a time of week), after a GPS
    /// week field, right after the header.
    count: Option<Count>,
    /// The count's and the week's sentinels, which mean ground time.
    count_invalid: Vec<i128>,
    week_invalid: Vec<u64>,
    /// For a boot set's correlation packet: its clock and boot fields,
    /// right after the header.
    correlation: Option<Correlation>,
    /// The field it holds its own length in, right after its time fields
    /// (IR 2.5, §5.1), if it has one.
    length_field: Option<LengthField>,
    /// The `time` conversions on its `id` and length field, by name, where
    /// they have one (IR 2.6).
    header_times: Vec<(&'static str, TimeMeaning)>,
    /// Its entries after the header, time and length fields.
    body: Body,
    /// Its entries, padding included, as IR JSON.
    entries: Vec<Value>,
}

impl PacketLayout {
    /// The packet as IR JSON.
    fn json(&self) -> Value {
        let mut json = json!({ "name": self.name, "identify": self.identify,
                               "entries": self.entries });
        if let Some(length) = self.body.length {
            let kind = if length.exact { "exact" } else { "at_least" };
            json["length"] = json!({ "kind": kind, "bytes": length.bytes });
        }
        if let Some(field) = self.length_field {
            json["length"] = field.json();
        }
        if self.count.is_some() {
            json["time_field"] = json!("t");
        }
        let composites = self.body.composites_json();
        if !composites.is_empty() {
            json["composites"] = json!(composites);
        }
        json
    }
}

/// What a packet is called and how it's told apart.
#[derive(Debug, Clone)]
struct PacketShape {
    name: String,
    /// What its params' names start with.
    params: String,
    id: u8,
    identify: Value,
    header: Vec<HeaderField>,
}

/// A field right after the id, mapped to no param: unsigned and in its
/// family's byte order, unless it says otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HeaderField {
    name: &'static str,
    bits: u32,
    /// How it holds negative values, for an `int`.
    signed: Option<Form>,
    /// Its own byte order, where that's the other from its family's: a
    /// little-endian one when this is true.
    little: Option<bool>,
    /// Whether it's a bytes field of `bits / 8` bytes (IR 2.6), read in
    /// packet order whatever the byte order, not an integer.
    bytes: bool,
}

/// What a header field holds: an integer's bits, or a bytes field's
/// bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum HeaderValue {
    Bits(u64),
    Bytes(Vec<u8>),
}

impl HeaderField {
    fn uint(name: &'static str, bits: u32) -> HeaderField {
        HeaderField {
            name,
            bits,
            signed: None,
            little: None,
            bytes: false,
        }
    }

    /// A bytes field of `bytes` bytes.
    fn bytes(name: &'static str, bytes: u32) -> HeaderField {
        HeaderField {
            name,
            bits: 8 * bytes,
            signed: None,
            little: None,
            bytes: true,
        }
    }

    fn json(&self, family_little: bool) -> Value {
        if self.bytes {
            let length = json!({ "kind": "fixed", "bytes": self.bits / 8 });
            return json!({ "kind": "field", "name": self.name, "type": "bytes", "length": length });
        }
        let ty = if self.signed.is_some() { "int" } else { "uint" };
        let mut field =
            json!({ "kind": "field", "name": self.name, "type": ty, "size_bits": self.bits });
        if let Some(name) = self.signed.and_then(Form::name) {
            field["signed"] = json!(name);
        }
        if let Some(little) = self.little.filter(|little| *little != family_little) {
            field["byte_order"] = json!(if little { "little" } else { "big" });
        }
        field
    }

    /// The raw value its bits hold (§2.1): an unsigned one, or the integer
    /// its form reads them as, either zero of a form with two being 0.
    fn raw(&self, bits: u64) -> Raw {
        match self.signed {
            None => Raw::Uint(bits),
            Some(form) => {
                let top = 1_u64 << (self.bits - 1);
                let magnitude = bits & (top - 1);
                let value = match form {
                    _ if bits & top == 0 => i128::from(magnitude),
                    Form::TwosComplement => i128::from(magnitude) - i128::from(top),
                    Form::SignMagnitude => -i128::from(magnitude),
                    Form::OnesComplement => -i128::from(!bits & (top - 1)),
                };
                Raw::Int(i64::try_from(value).unwrap_or_default())
            }
        }
    }
}

impl PacketShape {
    /// Packet `index` of a set of packets told apart by their id alone.
    fn single(index: usize) -> PacketShape {
        let id = u8::try_from(index + 1).unwrap_or(u8::MAX);
        PacketShape {
            name: format!("P{index}"),
            params: format!("p{index}"),
            id,
            identify: json!({ "id": id }),
            header: Vec::new(),
        }
    }
}

/// The name of a packet's length field.
const LENGTH_FIELD: &str = "size";

/// A packet's length field (IR 2.5, §5.1), laid out: a `uint` of `bits`,
/// whole bytes, at `offset`, in the family's byte order (`little`),
/// holding the packet's length `n` as `(n - add) / multiply`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LengthField {
    offset: u64,
    bits: u32,
    multiply: u32,
    add: i64,
    little: bool,
}

impl LengthField {
    /// Where it ends.
    fn end(&self) -> u64 {
        self.offset + u64::from(self.bits)
    }

    /// The largest raw value it holds.
    fn largest(&self) -> u64 {
        if self.bits >= 64 {
            u64::MAX
        } else {
            (1 << self.bits) - 1
        }
    }

    /// The length a raw value gives: `raw * multiply + add` (§5.1).
    fn length(&self, raw: u64) -> i128 {
        i128::from(raw) * i128::from(self.multiply) + i128::from(self.add)
    }

    /// The packet of a message that reaches `reached` bytes: the fewest
    /// bytes from there whose length, less `add`, is a whole multiple of
    /// `multiply`, and the raw value that says so.
    fn measure(&self, reached: usize) -> (usize, u64) {
        let multiply = i128::from(self.multiply);
        let mut bytes = reached;
        while (bytes as i128 - i128::from(self.add)).rem_euclid(multiply) != 0 {
            bytes += 1;
        }
        let raw = (bytes as i128 - i128::from(self.add)) / multiply;
        (bytes, u64::try_from(raw).unwrap_or(0))
    }

    /// The packet's `length` as IR JSON.
    fn json(&self) -> Value {
        let mut json = json!({ "kind": "field", "field": LENGTH_FIELD });
        if self.multiply != 1 {
            json["multiply"] = json!(self.multiply);
        }
        if self.add != 0 {
            json["add"] = json!(self.add);
        }
        json
    }
}

/// A boot set's correlation fields (§8.2): the absolute clock and the
/// boot clock, each of whole bytes in a binary packet (in a JSON one, as
/// wide as the values drawn for it), with any sentinels.
#[derive(Debug, Clone, PartialEq)]
struct Correlation {
    clock_bits: u32,
    boot_bits: u32,
    clock_invalid: Vec<u64>,
    boot_invalid: Vec<u64>,
    /// Whether the clocks restate the units they count in.
    units: bool,
}

/// The instant a boot set's correlation packet says its asset booted
/// (§8.2): the absolute clock's instant less the boot clock, counted
/// exactly, when neither holds one of its sentinels and the result is
/// within years 0001 to 9999.
fn booted(time: &TimeSource, correlation: &Correlation, clock: u64, boot: u64) -> Option<i128> {
    let TimeSource::Boot {
        unit,
        clock_unit,
        epoch,
        scale,
    } = time
    else {
        return None;
    };
    if correlation.clock_invalid.contains(&clock) || correlation.boot_invalid.contains(&boot) {
        return None;
    }
    let instant = to_utc(epoch.label + i128::from(clock) * clock_unit.nanos(), *scale);
    let at = instant - i128::from(boot) * unit.nanos();
    within_years(at).then_some(at)
}

/// A correlation's fields: the clock no wider than keeps its instant
/// within year 9999 from any epoch, the boot clock 32 bits, and now and
/// then either 64 bits, whose counts can put the boot instant outside
/// years 0001 to 9999 (§8.2); up to one sentinel each.
fn correlation_spec(clock_unit: Unit) -> BoxedStrategy<Correlation> {
    let widths: Vec<u32> = (8..=clock_unit.count_bits()).step_by(8).collect();
    (
        prop_oneof![4 => select(widths), 1 => Just(64_u32)],
        prop_oneof![4 => Just(32_u32), 1 => Just(64_u32)],
        btree_set(any::<u8>(), 0..=1),
        btree_set(any::<u8>(), 0..=1),
        any::<bool>(),
    )
        .prop_map(|(clock_bits, boot_bits, clock, boot, units)| Correlation {
            clock_bits,
            boot_bits,
            clock_invalid: clock.into_iter().map(u64::from).collect(),
            boot_invalid: boot.into_iter().map(u64::from).collect(),
            units,
        })
        .boxed()
}

/// A correlation packet's clock and boot fields as IR JSON, but for where
/// each is: their sentinels, and the units they count in where they
/// restate them (§8).
fn clock_fields(correlation: &Correlation, time: &TimeSource) -> [Value; 2] {
    let mut clock = json!({ "kind": "field", "name": "clock", "type": "uint" });
    let mut boot = json!({ "kind": "field", "name": "boot", "type": "uint" });
    if !correlation.clock_invalid.is_empty() {
        clock["invalid"] = json!(correlation.clock_invalid);
    }
    if !correlation.boot_invalid.is_empty() {
        boot["invalid"] = json!(correlation.boot_invalid);
    }
    if let (
        true,
        TimeSource::Boot {
            unit, clock_unit, ..
        },
    ) = (correlation.units, time)
    {
        clock["unit"] = json!(clock_unit.name());
        boot["unit"] = json!(unit.name());
    }
    [clock, boot]
}

/// The bit at which a packet's time fields start: after the id and its
/// header.
fn time_start(header: &[HeaderField]) -> u64 {
    8 + header
        .iter()
        .map(|field| u64::from(field.bits))
        .sum::<u64>()
}

/// Whether `size` bits at `offset` lie inside one byte.
fn inside_one_byte(offset: u64, size: u32) -> bool {
    offset / 8 == (offset + u64::from(size) - 1) / 8
}

fn lay_out(
    shape: PacketShape,
    family_little: bool,
    time: &TimeSource,
    timed: TimeFields,
    correlation: Option<Correlation>,
    spec: BodySpec,
) -> PacketLayout {
    let TimeFields {
        count,
        count_invalid,
        week_invalid,
        units,
    } = timed;
    let source_unit = match time {
        TimeSource::Elapsed { unit, .. }
        | TimeSource::Gps { unit, .. }
        | TimeSource::Boot { unit, .. } => Some(unit.name()),
        _ => None,
    };
    let header_times: Vec<(&'static str, TimeMeaning)> =
        [("id", spec.id_time()), (LENGTH_FIELD, spec.length_time())]
            .into_iter()
            .filter_map(|(name, time)| Some((name, time?.clone())))
            .collect();
    let converted = |mut field: Value| {
        let name = field["name"].as_str().unwrap_or_default();
        if let Some((_, time)) = header_times.iter().find(|(held, _)| *held == name) {
            field["conversion"] = time.json();
        }
        field
    };
    let mut entries = vec![converted(
        json!({ "kind": "field", "name": "id", "type": "uint", "size_bits": 8 }),
    )];
    for field in &shape.header {
        entries.push(field.json(family_little));
    }
    let mut offset = time_start(&shape.header);
    if let Some(correlation) = &correlation {
        let [mut clock, mut boot] = clock_fields(correlation, time);
        clock["size_bits"] = json!(correlation.clock_bits);
        boot["size_bits"] = json!(correlation.boot_bits);
        entries.push(clock);
        entries.push(boot);
        offset += u64::from(correlation.clock_bits + correlation.boot_bits);
    }
    // The CUC time code sits right after the header, in every packet.
    if let TimeSource::Cuc { coarse, fine, .. } = time {
        let bits = u64::from(8 * (coarse + fine));
        entries.push(json!({ "kind": "padding", "size_bits": bits }));
        offset += bits;
    }
    if let Some(count) = count {
        if matches!(time, TimeSource::Gps { .. }) {
            let mut week =
                json!({ "kind": "field", "name": "week", "type": "uint", "size_bits": 16 });
            if !week_invalid.is_empty() {
                week["invalid"] = json!(week_invalid);
            }
            if units {
                week["unit"] = json!("wk");
            }
            entries.push(week);
            offset += 16;
        }
        let ty = match count {
            Count::Uint(_) => "uint",
            Count::Int(_) => "int",
            Count::Float(_) => "float",
        };
        let mut t = json!({ "kind": "field", "name": "t", "type": ty, "size_bits": count.bits() });
        if !count_invalid.is_empty() {
            let invalid: Vec<Value> = count_invalid.iter().map(|n| integer_json(*n)).collect();
            t["invalid"] = json!(invalid);
        }
        if let (true, Some(unit)) = (units, source_unit) {
            t["unit"] = json!(unit);
        }
        entries.push(t);
        offset += u64::from(count.bits());
    }
    let (length_field, body) = match spec.field_length() {
        Some(field) => {
            let (length, body) = measured(spec, field, family_little, offset, &shape);
            entries.push(converted(
                json!({ "kind": "field", "name": LENGTH_FIELD, "type": "uint",
                                 "size_bits": length.bits }),
            ));
            (Some(length), body)
        }
        None => (
            None,
            body::lay_out(spec, family_little, offset, &shape.name, &shape.params),
        ),
    };
    entries.extend(body.entries_json());
    PacketLayout {
        name: shape.name,
        id: shape.id,
        identify: shape.identify,
        header: shape.header,
        little: family_little,
        count,
        count_invalid,
        week_invalid,
        correlation,
        length_field,
        header_times,
        body,
        entries,
    }
}

/// A packet's length field at `offset`, right after its time fields,
/// whole bytes on a byte, so at a static position (§5.2), and its body
/// after it: as wide as `field` asks, or 32 bits where that can't hold
/// the longest packet a message gives; `add` no more than the bytes up to
/// the field's end, which every message reaches, so a packet's length
/// less `add` is never below 0.
fn measured(
    spec: BodySpec,
    field: FieldLength,
    little: bool,
    offset: u64,
    shape: &PacketShape,
) -> (LengthField, Body) {
    let lay = |bits: u32| {
        let through = i64::try_from((offset + u64::from(bits)) / 8).unwrap_or(i64::MAX);
        let length = LengthField {
            offset,
            bits,
            multiply: field.multiply,
            add: field.add.min(through),
            little,
        };
        let body = body::lay_out(
            spec.clone(),
            little,
            length.end(),
            &shape.name,
            &shape.params,
        );
        (length, body)
    };
    let (length, body) = lay(field.bits);
    let most = usize::try_from(body.most_bits.div_ceil(8)).unwrap_or(usize::MAX);
    if length.measure(most).1 <= length.largest() {
        (length, body)
    } else {
        lay(32)
    }
}

fn field_json(field: &Placed) -> Value {
    let mut json = scalar_json(field);
    json.insert("kind".into(), json!("field"));
    json.insert("name".into(), json!(field.name));
    if let Some(param) = &field.param {
        json.insert("canonical".into(), json!(param));
    }
    if let Some(when) = &field.invalid_when {
        json.insert(
            "invalid_when".into(),
            condition_json(&when.field, &when.test),
        );
    }
    Value::Object(json)
}

/// What a field and a scalar array element both spell: type, size or
/// length, byte order, text, conversion, unit and sentinels.
fn scalar_json(field: &Placed) -> Map<String, Value> {
    let mut json = Map::new();
    json.insert("type".into(), json!(type_name(&field.kind)));
    match &field.kind {
        Kind::Uint(bits) | Kind::Float(bits) => {
            json.insert("size_bits".into(), json!(bits));
        }
        Kind::Int(bits, form) => {
            json.insert("size_bits".into(), json!(bits));
            if let Some(name) = form.name() {
                json.insert("signed".into(), json!(name));
            }
        }
        Kind::Bool => {
            json.insert("size_bits".into(), json!(1));
        }
        Kind::Text { length, text } => {
            json.insert("length".into(), length_json(*length, &field.name));
            // UTF-8 is the default, which the IR doesn't spell.
            if *text != Text::Utf8 {
                json.insert("text".into(), json!(text.name()));
            }
        }
        Kind::Bytes(length) => {
            json.insert("length".into(), length_json(*length, &field.name));
        }
    }
    if field.explicit {
        json.insert(
            "byte_order".into(),
            json!(if field.little { "little" } else { "big" }),
        );
    }
    meaning_json(field, &mut json);
    json
}

/// A field type's name, as the IR spells it.
fn type_name(kind: &Kind) -> &'static str {
    match kind {
        Kind::Uint(_) => "uint",
        Kind::Int(..) => "int",
        Kind::Float(_) => "float",
        Kind::Bool => "bool",
        Kind::Text { .. } => "string",
        Kind::Bytes(_) => "bytes",
    }
}

/// What a field means, as IR JSON keys: its conversion, unit and
/// sentinels, whatever encoding it's read from.
fn meaning_json(field: &Placed, json: &mut Map<String, Value>) {
    match &field.meaning {
        Meaning::States(states) => {
            let states: Vec<Value> = states
                .iter()
                .map(|(raw, name)| json!({ "raw": integer_json(*raw), "name": name }))
                .collect();
            json.insert(
                "conversion".into(),
                json!({ "kind": "states", "states": states }),
            );
        }
        Meaning::Number { conversion, units } => {
            if let Some(conversion) = conversion_json(conversion) {
                json.insert("conversion".into(), conversion);
            }
            if let Some((unit, _)) = units {
                json.insert("unit".into(), json!(unit));
            }
        }
        Meaning::Time(time) => {
            json.insert("conversion".into(), time.json());
        }
        _ => {}
    }
    if !field.invalid.is_empty() {
        let invalid: Vec<Value> = field
            .invalid
            .iter()
            .map(|sentinel| match sentinel {
                Sentinel::Int(n) => integer_json(*n),
                Sentinel::Text(text) => json!(text),
            })
            .collect();
        json.insert("invalid".into(), json!(invalid));
    }
}

/// A length as IR JSON. A length field is named after the entry it serves
/// ([`length_field`]).
fn length_json(length: Length, name: &str) -> Value {
    let mut json = match length {
        Length::Fixed { bytes, .. } => json!({ "kind": "fixed", "bytes": bytes }),
        Length::Terminated(byte) => return json!({ "kind": "terminator", "byte": byte }),
        Length::Field { multiply, add, .. } => {
            let mut json = json!({ "kind": "field", "field": length_field(name) });
            if multiply != 1 {
                json["multiply"] = json!(multiply);
            }
            if add != 0 {
                json["add"] = json!(add);
            }
            json
        }
        Length::Remaining => return json!({ "kind": "remaining" }),
    };
    if let Some(byte) = length.terminator() {
        json["terminator"] = json!(byte);
    }
    if let Some(bits) = length.tag() {
        json["leading_size_bits"] = json!(bits);
    }
    json
}

/// The name of the field that holds an entry's length.
fn length_field(name: &str) -> String {
    format!("{name}_len")
}

/// A numeric conversion as IR JSON; `None` for none. Defaults (linear
/// interpolation, no extrapolation) aren't spelled.
fn conversion_json(conversion: &Numeric) -> Option<Value> {
    let points = |points: &[(f64, f64)]| -> Value {
        points
            .iter()
            .map(|(raw, value)| json!({ "raw": raw, "value": value }))
            .collect()
    };
    let mut json = match conversion {
        Numeric::Plain => return None,
        Numeric::Linear { scale, offset } => {
            json!({ "kind": "linear", "scale": scale, "offset": offset })
        }
        Numeric::Poly(coefficients) => json!({ "kind": "poly", "coefficients": coefficients }),
        Numeric::Table {
            points: p, step, ..
        } => {
            let mut table = json!({ "kind": "table", "points": points(p) });
            if *step {
                table["interpolation"] = json!("step");
            }
            table
        }
        Numeric::Spline { points: p, .. } => json!({ "kind": "spline", "points": points(p) }),
        Numeric::Piecewise(pieces) => {
            let segments: Vec<Value> = pieces.iter().map(Piece::json).collect();
            json!({ "kind": "piecewise", "segments": segments })
        }
    };
    if let Numeric::Table {
        extrapolate: true, ..
    }
    | Numeric::Spline {
        extrapolate: true, ..
    } = conversion
    {
        json["extrapolate"] = json!(true);
    }
    Some(json)
}

fn param_json(meaning: &Meaning) -> Value {
    match meaning {
        Meaning::U64 => json!({ "type": "u64" }),
        Meaning::I64 => json!({ "type": "i64" }),
        Meaning::Bool => json!({ "type": "bool" }),
        Meaning::Str => json!({ "type": "str" }),
        Meaning::Bytes => json!({ "type": "bytes" }),
        Meaning::TextState(names) => json!({ "type": "enum", "states": names }),
        Meaning::States(states) => {
            let names: Vec<&str> = states.iter().map(|(_, name)| name.as_str()).collect();
            json!({ "type": "enum", "states": names })
        }
        Meaning::Number { units, .. } => match units {
            Some((_, unit)) => json!({ "type": "f64", "unit": unit }),
            None => json!({ "type": "f64" }),
        },
        Meaning::Time(_) => json!({ "type": "time" }),
    }
}

/// How long after the packet's event time element `position` of a block
/// was taken, in whole nanoseconds: `round(i × interval_ms × 1000000)` in
/// binary64, left to right, ties away from zero (§7.3).
fn offset_ns(position: u64, interval_ms: f64) -> i64 {
    (position as f64 * interval_ms * 1_000_000.0).round() as i64
}

/// An integer as the IR writes it: a number within ±(2^53 - 1), else a
/// decimal string.
pub(crate) fn integer_json(n: i128) -> Value {
    const SAFE: i128 = (1 << 53) - 1;
    match i64::try_from(n) {
        Ok(small) if n.abs() <= SAFE => json!(small),
        _ => json!(n.to_string()),
    }
}

// ---- Values and packing ---------------------------------------------------

/// A message for `packet`: a raw value for each field, packed over random
/// bytes, so padding and trailing bits are noise the decoder must skip.
fn message(packet: PacketLayout, time: TimeSource) -> BoxedStrategy<Message> {
    received()
        .prop_flat_map(move |ground| message_at(packet.clone(), time.clone(), ground, Vec::new()))
        .boxed()
}

/// A message of `packet` received at `ground`, its header fields holding
/// `header`.
fn message_at(
    packet: PacketLayout,
    time: TimeSource,
    ground: i128,
    header: Vec<HeaderValue>,
) -> BoxedStrategy<Message> {
    draft(&packet, &time, ground, header)
        .prop_map(move |draft| pack(&packet, &time, draft))
        .boxed()
}

/// What a message holds before it's packed: its body's values, the noise
/// they're written over, its header and time fields, and how many bytes
/// past an exact length, or the length its length field gives, it has.
#[derive(Debug, Clone)]
struct Draft {
    values: Vec<(String, Raw)>,
    noise: Vec<u8>,
    timing: Timing,
    extra: usize,
}

/// The most bytes a message has past its packet's exact length, or the
/// length its length field gives.
const MOST_EXTRA: usize = 4;

/// A draft of a message of `packet` received at `ground`, its header
/// fields holding `header`: a raw value for each field, over random bytes,
/// so padding and trailing bits are noise the decoder must skip.
fn draft(
    packet: &PacketLayout,
    time: &TimeSource,
    ground: i128,
    header: Vec<HeaderValue>,
) -> BoxedStrategy<Draft> {
    let time = time.clone();
    let values = packet.body.values();
    // Room for the most a message reaches, its packet's length (the most
    // a length field gives), and bytes past an exact length or the one a
    // field gives, which decoding ignores (§5.1): now and then.
    let most = usize::try_from(packet.body.most_bits.div_ceil(8)).unwrap_or(0);
    let floor = match (packet.body.length, packet.length_field) {
        (Some(length), _) => length.bytes as usize,
        (None, Some(field)) => field.measure(most).0,
        (None, None) => 0,
    };
    let length = most.max(floor) + MOST_EXTRA;
    let extra = match (packet.body.length, packet.length_field) {
        (Some(PacketLength { exact: true, .. }), _) | (None, Some(_)) => {
            prop_oneof![Just(0), 1..=MOST_EXTRA].boxed()
        }
        _ => Just(0).boxed(),
    };
    // Now and then a sentinel, which means ground time.
    let count = match packet.count {
        Some(count) if !packet.count_invalid.is_empty() => {
            let sentinels: Vec<Raw> = packet
                .count_invalid
                .iter()
                .map(|n| match count {
                    Count::Uint(_) => Raw::Uint(u64::try_from(*n).unwrap_or(0)),
                    Count::Int(_) => Raw::Int(i64::try_from(*n).unwrap_or(0)),
                    Count::Float(_) => Raw::Float(*n as f64),
                })
                .collect();
            prop_oneof![4 => count_value(&time, count), 1 => select(sentinels)]
                .prop_map(Some)
                .boxed()
        }
        Some(count) => count_value(&time, count).prop_map(Some).boxed(),
        None => Just(None).boxed(),
    };
    let week = if packet.week_invalid.is_empty() {
        week_value(&time, ground)
    } else {
        let sentinels: Vec<u16> = packet
            .week_invalid
            .iter()
            .map(|n| u16::try_from(*n).unwrap_or(0))
            .collect();
        prop_oneof![4 => week_value(&time, ground), 1 => select(sentinels)].boxed()
    };
    // A CUC code lands near a leap second often: its seconds from the
    // epoch to one, written over the noise where the code holds them.
    let cuc = match &time {
        TimeSource::Cuc {
            coarse,
            epoch,
            scale,
            ..
        } => {
            let (start, bytes) = (epoch.label, *coarse);
            prop_oneof![
                2 => Just(None),
                1 => near_leap(*scale).prop_map(move |label| {
                    let seconds = (label - start).div_euclid(SECOND);
                    (0..1_i128 << (8 * bytes)).contains(&seconds).then_some(seconds)
                }),
            ]
            .boxed()
        }
        _ => Just(None).boxed(),
    };
    let correlation = match &packet.correlation {
        Some(correlation) => correlation_values(&time, correlation)
            .prop_map(Some)
            .boxed(),
        None => Just(None).boxed(),
    };
    let timing = (count, week, cuc, correlation);
    let start = time_start(&packet.header) as usize / 8;
    (values, vec(any::<u8>(), length), timing, extra)
        .prop_map(
            move |(values, mut noise, (count, week, cuc, correlation), extra)| {
                if let (Some(seconds), TimeSource::Cuc { coarse, .. }) = (cuc, &time) {
                    for k in 0..*coarse as usize {
                        let shift = 8 * (*coarse as usize - 1 - k);
                        noise[start + k] = (seconds >> shift) as u8;
                    }
                }
                let timing = Timing {
                    count,
                    week,
                    received: ground,
                    header: header.clone(),
                    correlation,
                    stated: None,
                };
                Draft {
                    values,
                    noise,
                    timing,
                    extra,
                }
            },
        )
        .boxed()
}

/// A correlation clock's value: any its field holds, one of its sentinels
/// now and then.
fn clock_value(bits: u32, invalid: &[u64]) -> BoxedStrategy<u64> {
    let any_value = any::<u64>().prop_map(move |n| fit(n, bits)).boxed();
    if invalid.is_empty() {
        return any_value;
    }
    prop_oneof![4 => any_value, 1 => select(invalid.to_vec())].boxed()
}

/// A correlation packet's clock and boot values (§8.2): any their fields
/// hold, one of their sentinels now and then. Where both are 64 bits and
/// neither counts nanoseconds, also now and then a clock whose instant is
/// past year 9999 with a boot clock that brings the boot instant back to
/// between 1958 and 2100: the counts are taken exactly, and only the boot
/// instant need be within years 0001 to 9999.
fn correlation_values(time: &TimeSource, correlation: &Correlation) -> BoxedStrategy<(u64, u64)> {
    let each = (
        clock_value(correlation.clock_bits, &correlation.clock_invalid),
        clock_value(correlation.boot_bits, &correlation.boot_invalid),
    );
    let TimeSource::Boot {
        unit,
        clock_unit,
        epoch,
        scale,
    } = time
    else {
        return each.boxed();
    };
    let wide = correlation.clock_bits == 64 && correlation.boot_bits == 64;
    if !wide || *unit == Unit::Ns || *clock_unit == Unit::Ns {
        return each.boxed();
    }
    let (unit, clock_unit, start, scale) = (*unit, *clock_unit, epoch.label, *scale);
    let last = label((9999, 12, 31), (23, 59, 59), SECOND - 1);
    let year = 31_556_952 * SECOND;
    let booted = label((1958, 1, 1), (0, 0, 0), 0)..label((2100, 1, 1), (0, 0, 0), 0);
    // A day to a thousand years past year 9999, more than any scale's
    // offset from UTC. Both counts fit 64 bits for these units and epochs
    // (under 3 × 10^17, in microseconds from 1958), so nothing is filtered
    // out; nanoseconds, or much earlier epochs, could reject every draw.
    let far = (86_400 * SECOND..1000 * year, booted).prop_filter_map(
        "counts a 64-bit field holds",
        move |(past, booted)| {
            let clock = (last + past - start).div_euclid(clock_unit.nanos());
            let instant = to_utc(start + clock * clock_unit.nanos(), scale);
            let boot = (instant - booted).div_euclid(unit.nanos());
            Some((u64::try_from(clock).ok()?, u64::try_from(boot).ok()?))
        },
    );
    prop_oneof![4 => each, 1 => far].boxed()
}

/// What a message holds besides its fields' values.
#[derive(Debug, Clone)]
struct Timing {
    count: Option<Raw>,
    week: u16,
    received: i128,
    header: Vec<HeaderValue>,
    /// A correlation packet's clock and boot values.
    correlation: Option<(u64, u64)>,
    /// The raw value a packet's length field holds (IR 2.5, §5.1), once
    /// worked out from what the message reaches, or a fault's; 0 until
    /// then.
    stated: Option<u64>,
}

/// A raw value for the field: any it holds, with its states, calibration
/// points and sentinels more often than chance would give them.
fn raw_value(field: &Placed) -> BoxedStrategy<Raw> {
    let any_value = any_raw(&field.kind);
    let mut choices: Vec<(u32, BoxedStrategy<Raw>)> = vec![(3, any_value)];
    match &field.meaning {
        Meaning::States(states) => {
            let raws: Vec<i128> = states.iter().map(|(raw, _)| *raw).collect();
            choices.push((6, integer_raw(&field.kind, raws)));
        }
        Meaning::TextState(names) => {
            choices.push((6, select(names.clone()).prop_map(Raw::Str).boxed()));
            // A name with `é` composed where it's decomposed, or the other
            // way: other text, so no state, as raw strings compare exactly.
            let twins: Vec<String> = names
                .iter()
                .map(|name| twin(name))
                .filter(|twin| !names.contains(twin))
                .collect();
            if !twins.is_empty() {
                choices.push((2, select(twins).prop_map(Raw::Str).boxed()));
            }
        }
        Meaning::Number {
            conversion: Numeric::Table { points, .. } | Numeric::Spline { points, .. },
            ..
        } => {
            choices.push((2, on_points(&field.kind, points)));
            choices.push((2, between_points(&field.kind, points)));
        }
        Meaning::Number {
            conversion: Numeric::Piecewise(segments),
            ..
        } => {
            choices.push((5, pieces::raw_near(&field.kind, segments)));
            let ends = pieces::places(segments);
            let (first, last) = (ends[0], ends[ends.len() - 1]);
            let between = [(first, 0.0), (last, 0.0)];
            choices.push((2, between_points(&field.kind, &between)));
        }
        Meaning::Time(TimeMeaning::Text) => {
            choices.push((6, time_text().prop_map(Raw::Str).boxed()));
        }
        Meaning::Time(TimeMeaning::Count {
            unit,
            fraction_bits,
            epoch,
            scale,
        }) => {
            choices.push((
                6,
                telling_count(&field.kind, *unit, *fraction_bits, epoch.label, *scale),
            ));
        }
        _ => {}
    }
    if !field.invalid.is_empty() {
        let sentinels = field.invalid.clone();
        let kind = field.kind.clone();
        let sentinel = select(sentinels)
            .prop_map(move |sentinel| match (sentinel, &kind) {
                (Sentinel::Int(n), Kind::Float(_)) => Raw::Float(n as f64),
                (Sentinel::Int(n), Kind::Int(..)) => Raw::Int(i64::try_from(n).unwrap_or(0)),
                (Sentinel::Int(n), _) => Raw::Uint(u64::try_from(n).unwrap_or(0)),
                (Sentinel::Text(text), _) => Raw::Str(text),
            })
            .boxed();
        choices.push((1, sentinel));
    }
    proptest::strategy::Union::new_weighted(choices).boxed()
}

/// A count a time field holds whose instant is worth decoding: near a
/// leap second, or at the edges of years 0001 to 9999 ([`telling_label`]),
/// the count of 2^-`fraction_bits` `unit`s from `epoch` rounded down, or
/// for a float field the nearest it holds. One the field can't hold is 0.
fn telling_count(
    kind: &Kind,
    unit: Unit,
    fraction_bits: u32,
    epoch: i128,
    scale: time::Scale,
) -> BoxedStrategy<Raw> {
    let kind = kind.clone();
    telling_label(scale)
        .prop_map(move |label| {
            let since = label - epoch;
            if let Kind::Float(bits) = kind {
                let x = since as f64 / unit.nanos() as f64;
                return Raw::Float(if bits == 32 { f64::from(x as f32) } else { x });
            }
            let count = since
                .checked_mul(1_i128 << fraction_bits)
                .map(|scaled| scaled.div_euclid(unit.nanos()))
                .filter(|count| kind.integers().is_some_and(|held| held.contains(count)))
                .unwrap_or(0);
            match kind {
                Kind::Int(..) => Raw::Int(i64::try_from(count).unwrap_or(0)),
                _ => Raw::Uint(u64::try_from(count).unwrap_or(0)),
            }
        })
        .boxed()
}

/// Any value of the field's kind.
fn any_raw(kind: &Kind) -> BoxedStrategy<Raw> {
    match kind {
        Kind::Uint(bits) => {
            let bits = *bits;
            any::<u64>()
                .prop_map(move |n| Raw::Uint(fit(n, bits)))
                .boxed()
        }
        Kind::Int(bits, Form::TwosComplement) => {
            let bits = *bits;
            any::<u64>()
                .prop_map(move |n| Raw::Int(sign_extend(fit(n, bits), bits)))
                .boxed()
        }
        // Any value the form holds, the ends and zero more often.
        Kind::Int(bits, form) => {
            let range = form.range(*bits);
            let (low, high) = (*range.start(), *range.end());
            prop_oneof![
                4 => range,
                1 => select(vec![low, high, 0]),
            ]
            .prop_map(|n| Raw::Int(i64::try_from(n).unwrap_or(0)))
            .boxed()
        }
        // Any bits, with NaN, the infinities and both zeros more often
        // than random bits give them.
        Kind::Float(32) => prop_oneof![
            8 => any::<u32>(),
            1 => select(&[0x7fc0_0000_u32, 0xff80_0000, 0x7f80_0000, 0x8000_0000, 0][..]),
        ]
        .prop_map(|bits| Raw::Float(binary32(bits)))
        .boxed(),
        Kind::Float(_) => prop_oneof![
            8 => any::<u64>(),
            1 => select(
                &[
                    0x7ff8_0000_0000_0000_u64,
                    0xfff0_0000_0000_0000,
                    0x7ff0_0000_0000_0000,
                    0x8000_0000_0000_0000,
                    0,
                ][..]
            ),
        ]
        .prop_map(|bits| Raw::Float(f64::from_bits(bits)))
        .boxed(),
        Kind::Bool => any::<bool>().prop_map(Raw::Bool).boxed(),
        Kind::Text { length, text } => text_value(*length, *text),
        Kind::Bytes(length) => bytes_value(*length),
    }
}

/// Bytes that fit `length`: as many as its value can have, without its
/// terminator byte.
fn bytes_value(length: Length) -> BoxedStrategy<Raw> {
    let terminator = length.terminator();
    let byte = any::<u8>().prop_map(move |byte| match terminator {
        Some(t) if byte == t => t.wrapping_add(1),
        _ => byte,
    });
    select(length.value_bytes())
        .prop_flat_map(move |count| vec(byte.clone(), count))
        .prop_map(Raw::Bytes)
        .boxed()
}

/// One of `values`, as an integer field's raw value.
fn integer_raw(kind: &Kind, values: Vec<i128>) -> BoxedStrategy<Raw> {
    let signed = matches!(kind, Kind::Int(..));
    select(values)
        .prop_map(move |n| {
            if signed {
                Raw::Int(i64::try_from(n).unwrap_or(0))
            } else {
                Raw::Uint(u64::try_from(n).unwrap_or(0))
            }
        })
        .boxed()
}

/// A calibration point's raw value, exactly.
fn on_points(kind: &Kind, points: &[(f64, f64)]) -> BoxedStrategy<Raw> {
    let raws: Vec<f64> = points.iter().map(|point| point.0).collect();
    match kind {
        Kind::Float(32) => select(raws)
            .prop_map(|raw| Raw::Float(f64::from(raw as f32)))
            .boxed(),
        Kind::Float(_) => select(raws).prop_map(Raw::Float).boxed(),
        _ => integer_raw(kind, raws.into_iter().map(|raw| raw as i128).collect()),
    }
}

/// A value between the first and last calibration points.
fn between_points(kind: &Kind, points: &[(f64, f64)]) -> BoxedStrategy<Raw> {
    let first = points[0].0;
    let last = points[points.len() - 1].0;
    match kind {
        Kind::Float(32) => (first..=last)
            .prop_map(|x| Raw::Float(f64::from(x as f32)))
            .boxed(),
        Kind::Float(_) => (first..=last).prop_map(Raw::Float).boxed(),
        _ => integer_raw(kind, (first as i128..=last as i128).collect()),
    }
}

/// The low `bits` bits of `n`.
fn fit(n: u64, bits: u32) -> u64 {
    if bits == 64 { n } else { n & ((1 << bits) - 1) }
}

/// `n`, `bits` wide, as two's complement.
fn sign_extend(n: u64, bits: u32) -> i64 {
    let shift = 64 - bits;
    ((n << shift) as i64) >> shift
}

/// Text in `text` that fits `length`, in as many bytes as its value can
/// have: one count of them, picked first, filled exactly with letters
/// where the length allows no other (a fixed one without a terminator, or
/// one from a field); else any count up to the most, without the
/// terminator byte.
fn text_value(length: Length, text: Text) -> BoxedStrategy<Raw> {
    let chars = match text {
        Text::Ascii => proptest::char::range('\u{0}', '\u{7f}').boxed(),
        Text::Latin1 => proptest::char::range('\u{0}', '\u{ff}').boxed(),
        Text::Utf8 => any::<char>().boxed(),
    };
    let terminator = length.terminator();
    let exact = matches!(
        length,
        Length::Fixed {
            terminator: None,
            tag: None,
            ..
        } | Length::Field { .. }
    );
    let counts = length.value_bytes();
    let most = counts.iter().copied().max().unwrap_or(0);
    let limit = if exact {
        select(counts).boxed()
    } else {
        Just(most).boxed()
    };
    (
        limit,
        vec(chars, 0..=most),
        vec(select(&b"abcdefghij"[..]), most),
    )
        .prop_map(move |(bytes, chars, filler)| {
            let mut value = String::new();
            let mut used = 0;
            for c in chars {
                let encoded = encode(&c.to_string(), text);
                if used + encoded.len() > bytes || terminator.is_some_and(|t| encoded.contains(&t))
                {
                    continue;
                }
                used += encoded.len();
                value.push(c);
            }
            if exact {
                // A letter that's the terminator (a buffer a length field
                // gives may have one) is another letter.
                for letter in filler.into_iter().take(bytes - used) {
                    let letter = match terminator {
                        Some(t) if t == letter && letter == b'a' => b'b',
                        Some(t) if t == letter => b'a',
                        _ => letter,
                    };
                    value.push(char::from(letter));
                }
            }
            Raw::Str(value)
        })
        .boxed()
}

/// Text in its encoding (§2.2).
fn encode(value: &str, text: Text) -> Vec<u8> {
    match text {
        Text::Utf8 => value.as_bytes().to_vec(),
        // Callers only give chars the encoding holds.
        Text::Ascii | Text::Latin1 => value.chars().map(|c| c as u32 as u8).collect(),
    }
}

/// Writes `size` bits of `value` at `offset` (§2.1): big-endian most
/// significant bit first; little-endian whole bytes least significant
/// first, or inside one byte as big-endian.
fn put_bits(payload: &mut [u8], offset: u64, size: u32, value: u64, little: bool) {
    if little && !inside_one_byte(offset, size) {
        let first = (offset / 8) as usize;
        for k in 0..(size / 8) as usize {
            payload[first + k] = (value >> (8 * k)) as u8;
        }
        return;
    }
    for i in 0..size {
        let bit = ((value >> (size - 1 - i)) & 1) as u8;
        let at = offset + u64::from(i);
        let shift = 7 - (at % 8) as u32;
        let byte = &mut payload[(at / 8) as usize];
        *byte = (*byte & !(1 << shift)) | (bit << shift);
    }
}

fn pack(packet: &PacketLayout, time: &TimeSource, draft: Draft) -> Message {
    let Draft {
        values,
        mut noise,
        mut timing,
        extra,
    } = draft;
    let length = packet_bytes(packet, time, &values, &noise, &timing);
    timing.stated = length.map(|(_, raw)| raw);
    let encoded = encoded(packet, time, &values, &noise, &timing, length);
    let written = write_message(packet, time, &values, &mut noise, &timing, None, false);
    // A valid message's values never stop decoding inside it, and reach
    // an `at_least` length. One of an exact length has its bytes, and one
    // whose packet holds its length the length it gives; either now and
    // then more.
    let end = written.end.unwrap_or(8 * noise.len() as u64);
    let reached = usize::try_from(end.div_ceil(8)).unwrap_or(noise.len());
    let floor = match (packet.body.length, length) {
        (Some(length), _) => length.bytes as usize + extra,
        (None, Some((bytes, _))) => bytes + extra,
        (None, None) => 0,
    };
    let mut payload = noise;
    payload.truncate(reached.max(floor));
    let samples = packet.body.samples(&values);
    let mut engineering = header_engineering(packet, &written.record[..written.header]);
    engineering.extend(packet.body.engineering(&values));
    let record = written.record;
    let booted = match (&packet.correlation, timing.correlation) {
        (Some(correlation), Some((clock, boot))) => booted(time, correlation, clock, boot),
        _ => None,
    };
    let Timing {
        count,
        week,
        received,
        ..
    } = timing;
    let start = time_start(&packet.header);
    let sentinel = no_reading(
        time,
        count.as_ref(),
        week,
        &packet.count_invalid,
        &packet.week_invalid,
    );
    let event_time = if sentinel {
        EventTime::Ground
    } else {
        event_time(
            time,
            &payload[start as usize / 8..],
            count.as_ref(),
            u64::from(week),
            received,
        )
    };
    Message {
        packet: packet.name.clone(),
        payload,
        record,
        samples,
        engineering,
        received,
        event_time,
        booted,
        encoding: Encoding::Binary,
        metadata: Vec::new(),
        damage: None,
        encoded,
    }
}

/// The packet a message's values make where the packet holds its own
/// length (IR 2.5, §5.1): its bytes, from what the message reaches (found
/// by writing it once), and the raw value its length field holds for
/// them ([`LengthField::measure`]). `None` for any other packet.
fn packet_bytes(
    packet: &PacketLayout,
    time: &TimeSource,
    values: &[(String, Raw)],
    noise: &[u8],
    timing: &Timing,
) -> Option<(usize, u64)> {
    let field = packet.length_field?;
    let mut scratch = noise.to_vec();
    let written = write_message(packet, time, values, &mut scratch, timing, None, false);
    let end = written.end.unwrap_or(8 * noise.len() as u64);
    let reached = usize::try_from(end.div_ceil(8)).unwrap_or(noise.len());
    Some(field.measure(reached))
}

/// What encoding a message's values gives: the message written over
/// zeros instead of `noise`, but for a CUC time code, which the request's
/// event time gives, so it keeps its bytes; and its length, the packet's
/// or what the message reaches, with no bytes past an exact one. `None`
/// when the code's label is inside a leap second, as encoding writes the
/// label before it, or isn't an instant, which no request can give.
///
/// A packet that holds its length in a field (`length`: its bytes and the
/// field's raw value) encodes to what it reaches, its field holding that
/// length (`spec/encoding.md` §9.3, §9.5). The request gives the field the
/// message's raw value, which must be that one, so a message whose packet
/// was rounded up past what it reaches, to a length the field can hold,
/// is `None`: no request for its record encodes.
fn encoded(
    packet: &PacketLayout,
    time: &TimeSource,
    values: &[(String, Raw)],
    noise: &[u8],
    timing: &Timing,
    length: Option<(usize, u64)>,
) -> Option<Encoded> {
    let start = time_start(&packet.header);
    let mut payload = vec![0; noise.len()];
    let mut at = None;
    if let TimeSource::Cuc {
        coarse,
        fine,
        epoch,
        scale,
    } = time
    {
        let code = usize::try_from(start / 8).ok()?;
        let end = code + (coarse + fine) as usize;
        payload
            .get_mut(code..end)?
            .copy_from_slice(noise.get(code..end)?);
        // Validation allows at most 3 fine bytes, whose fractions are at
        // least 59.6 ns apart, so each reads as a nanosecond of its own and
        // the instant's label gives back these very bytes (§9.4).
        let label = cuc_label(*coarse, *fine, epoch, &payload[code..]);
        let instant = to_utc(label, *scale);
        if !within_years(instant) || label_of(instant, *scale) != label {
            return None;
        }
        at = Some(instant);
    }
    let written = write_message(packet, time, values, &mut payload, timing, None, true);
    let reached = usize::try_from(written.end?.div_ceil(8)).ok()?;
    if length.is_some_and(|(bytes, _)| bytes != reached) {
        return None;
    }
    let floor = packet.body.length.map_or(0, |length| length.bytes as usize);
    payload.truncate(reached.max(floor));
    let sentinel = no_reading(
        time,
        timing.count.as_ref(),
        timing.week,
        &packet.count_invalid,
        &packet.week_invalid,
    );
    let event_time = if sentinel {
        EventTime::Ground
    } else {
        event_time(
            time,
            payload.get(usize::try_from(start / 8).ok()?..)?,
            timing.count.as_ref(),
            u64::from(timing.week),
            0,
        )
    };
    Some(Encoded {
        payload,
        record: written.record,
        event_time,
        at,
        metadata: Vec::new(),
        refused: None,
        unread: packet.body.unread(values),
    })
}

/// The engineering values of a packet's id, header, correlation, time and
/// length fields (§7.5): raw counts, `invalid` where one holds a sentinel
/// (§7.2, §8), with no conversion but the instant an id's or length
/// field's `time` conversion gives (§7.1).
fn header_engineering(packet: &PacketLayout, header: &[(String, Raw)]) -> Vec<Engineering> {
    header
        .iter()
        .map(|(name, raw)| {
            let correlation = packet.correlation.as_ref();
            let sentinel = match (name.as_str(), raw) {
                ("clock", Raw::Uint(n)) => correlation.is_some_and(|c| c.clock_invalid.contains(n)),
                ("boot", Raw::Uint(n)) => correlation.is_some_and(|c| c.boot_invalid.contains(n)),
                ("week", Raw::Uint(n)) => packet.week_invalid.contains(n),
                ("t", raw) => holds(&packet.count_invalid, raw),
                _ => false,
            };
            let time = packet
                .header_times
                .iter()
                .find(|(held, _)| held == name)
                .map(|(_, time)| time);
            let (value, quality) = match time {
                _ if sentinel => (as_raw(raw), "invalid"),
                Some(time) => match time.instant(raw) {
                    Ok(at) => (Expected::Time(at), "good"),
                    Err(quality) => (as_raw(raw), quality),
                },
                None => unconverted(raw),
            };
            Engineering {
                path: name.clone(),
                value,
                quality,
            }
        })
        .collect()
}

/// A message as [`write_message`] writes it.
struct Written {
    /// Its record: its header and time fields, then its body's values,
    /// each checksum holding the value written for it.
    record: Vec<(String, Raw)>,
    /// How many of the record's entries are header and time fields.
    header: usize,
    /// Every step decoding takes ([`Step`]).
    steps: Vec<Step>,
    /// Where the body ends: `None` when decoding stops inside it.
    end: Option<u64>,
    /// The bits nothing decoding does depends on but checksums over them:
    /// the writer's, and a CUC time code's, padding to decoding.
    inert: Vec<Range<u64>>,
}

/// Writes a message over the noise in `payload`: its id, header, time
/// and length fields, then its body, with `garbled` written for a
/// string's value if given, and as encoding writes it when `encoding`
/// says to (a fixed length's terminator filling the rest of it, a
/// checksum holding what it computes). A packet that holds its own length
/// holds the timing's `stated` in its length field. Decoding checks the
/// packet's length first, then the checksums at static positions, before
/// it reads any entry (§5.1, §5.6).
fn write_message(
    packet: &PacketLayout,
    time: &TimeSource,
    values: &[(String, Raw)],
    payload: &mut [u8],
    timing: &Timing,
    garbled: Option<(String, Vec<u8>)>,
    encoding: bool,
) -> Written {
    let mut steps = Vec::new();
    if let Some(length) = packet.body.length {
        steps.push(Step::Packet {
            bytes: length.bytes,
            exact: length.exact,
        });
    }
    if let Some(field) = packet.length_field {
        steps.push(Step::Measured(field));
    }
    steps.extend(
        fixed_checks(&packet.body.entries)
            .into_iter()
            .map(Step::Verify),
    );
    steps.extend(
        end_checks(&packet.body.entries)
            .into_iter()
            .map(|(check, back, earliest)| Step::VerifyEnd {
                check,
                back,
                earliest,
            }),
    );
    let header_step = |name: &str, needs: u64| Step::Reach {
        path: name.to_string(),
        needs,
        short: Short::PastEnd,
        place: Place::Header,
    };
    put_bits(payload, 0, 8, u64::from(packet.id), false);
    let mut record = vec![("id".to_string(), Raw::Uint(u64::from(packet.id)))];
    steps.push(header_step("id", 8));
    // In the family's byte order, or the field's own; bytes in packet
    // order.
    let mut at = 8;
    for (field, value) in packet.header.iter().zip(&timing.header) {
        let raw = match value {
            HeaderValue::Bits(bits) => {
                let little = field.little.unwrap_or(packet.little);
                put_bits(payload, at, field.bits, *bits, little);
                field.raw(*bits)
            }
            HeaderValue::Bytes(bytes) => {
                for (k, byte) in (0_u64..).zip(bytes) {
                    put_bits(payload, at + 8 * k, 8, u64::from(*byte), false);
                }
                Raw::Bytes(bytes.clone())
            }
        };
        record.push((field.name.to_string(), raw));
        at += u64::from(field.bits);
        steps.push(header_step(field.name, at));
    }
    let start = time_start(&packet.header);
    if let (Some(fields), Some((clock, boot))) = (&packet.correlation, timing.correlation) {
        let boot_at = start + u64::from(fields.clock_bits);
        let end = boot_at + u64::from(fields.boot_bits);
        put_bits(payload, start, fields.clock_bits, clock, packet.little);
        put_bits(payload, boot_at, fields.boot_bits, boot, packet.little);
        record.push(("clock".to_string(), Raw::Uint(clock)));
        record.push(("boot".to_string(), Raw::Uint(boot)));
        steps.push(header_step("clock", boot_at));
        steps.push(header_step("boot", end));
    }
    // The CUC code is padding to decoding, at the packet's top level.
    let mut inert = Vec::new();
    if let TimeSource::Cuc { coarse, fine, .. } = time {
        let end = start + u64::from(8 * (coarse + fine));
        steps.push(Step::Reach {
            path: String::new(),
            needs: end,
            short: Short::Padding,
            place: Place::TimeCode,
        });
        inert.push(start..end);
    }
    // The count field comes after the GPS week, in the family's byte order.
    if let (Some(field), Some(raw)) = (packet.count, &timing.count) {
        let mut at = start;
        if matches!(time, TimeSource::Gps { .. }) {
            put_bits(payload, start, 16, u64::from(timing.week), packet.little);
            record.push(("week".to_string(), Raw::Uint(u64::from(timing.week))));
            at = start + 16;
            steps.push(header_step("week", at));
        }
        let bits = field.bits();
        let value = match raw {
            Raw::Uint(n) => *n,
            Raw::Int(n) => fit(*n as u64, bits),
            Raw::Float(x) if bits == 32 => u64::from(binary32_bits(*x)),
            Raw::Float(x) => x.to_bits(),
            _ => 0,
        };
        put_bits(payload, at, bits, value, packet.little);
        record.push(("t".to_string(), raw.clone()));
        steps.push(header_step("t", at + u64::from(bits)));
    }
    // The length field comes right after the time fields.
    if let Some(field) = packet.length_field {
        let raw = timing.stated.unwrap_or(0);
        put_bits(payload, field.offset, field.bits, raw, field.little);
        record.push((LENGTH_FIELD.to_string(), Raw::Uint(raw)));
        steps.push(header_step(LENGTH_FIELD, field.end()));
    }
    let mut writer =
        Writer::new(payload, garbled, steps, encoding).with_trailing(packet.body.trailing);
    // The body's entries are the packet's: their offsets count from bit 0.
    let end = writer.container(&packet.body.entries, values, 0, packet.body.start, "");
    writer.unreached_checksums(&packet.body.entries);
    let header = record.len();
    record.extend(writer.record(values));
    let (steps, body_inert) = writer.finish();
    inert.extend(body_inert);
    Written {
        record,
        header,
        steps,
        end,
        inert,
    }
}

// ---- The bundle -----------------------------------------------------------

fn assemble(
    little: bool,
    time: &TimeSource,
    packets: &[PacketLayout],
    messages: Vec<Vec<Message>>,
) -> Telemetry {
    let mut params = Map::new();
    let mut types = Map::new();
    for packet in packets {
        params.extend(packet.body.params());
        types.extend(packet.body.types_json());
    }
    let packet_json: Vec<Value> = packets.iter().map(PacketLayout::json).collect();
    let mut set = json!({ "name": "fam_v1", "family": "fam", "packets": packet_json });
    // A CUC time code comes after the id and any header fields, which
    // every packet of a set has alike.
    let cuc_offset = packets
        .first()
        .map_or(8, |packet| time_start(&packet.header));
    if let Some(time) = time_json(time, cuc_offset) {
        set["time"] = time;
    }
    if !types.is_empty() {
        set["types"] = Value::Object(types);
    }
    let sets = json!([set]);
    let bundle = json!({
        "mdl_version": crate::version_for(&sets),
        "catalog": { "params": params },
        "families": [{
            "name": "fam",
            "encoding": "binary",
            "byte_order": if little { "little" } else { "big" },
            "alias": { "kind": "fixed", "value": "A1" }
        }],
        "sets": sets
    });
    Telemetry {
        bundle,
        family: "fam".into(),
        set: "fam_v1".into(),
        native_id: "A1".into(),
        messages: messages.into_iter().flatten().collect(),
    }
}

mod bits;
mod body;
pub mod command;
mod composite;
mod condition;
mod faults;
mod fleet;
mod identify;
mod json;
mod keys;
mod lists;
mod meaning;
mod pieces;
#[cfg(test)]
mod reference;
#[cfg(test)]
mod tests;
mod time;
