//! Valid command layouts and requests for them, with the payload each
//! encodes to and what decoding that payload gives back, worked out from
//! `spec/encoding.md` on this crate's own reading, not from `mdl`: the
//! oracle the encoder and the command decoder are checked against.
//!
//! A generated [`Commands`] is a binary family with one set of one to three
//! command packets, told apart by a constant first field (an integer, or a
//! tag in a fixed-length buffer) and maybe link metadata. A packet writes
//! constants; arguments of every type, through each way §3.1 turns a value
//! into a raw value (unconverted, linear, states, a table read backwards,
//! an explicit inverse), in units the field's may differ from; maybe the
//! target's native id; strings and bytes of every length kind (a length
//! field holding a computed length); up to two arrays (§3.6), each of a
//! list argument's values or of records whose fields take list arguments
//! or constants, counted by a fixed count, a count field (which two arrays
//! may share) or the rest of the payload; and up to two checksums of any
//! algorithm and parameters, the later covering the earlier when it
//! reaches back that far. Entries are laid out as the telemetry layouts
//! are. A catalog command may have arguments its packet leaves out (§2.4).
//!
//! [`link_commands`] and [`json_link_commands`] make the same layouts with
//! link values (IR 2.4, §3.7): the family declares one to four, and each
//! packet holds none, one or two of them in fields of any type and size,
//! which the request gives raw values for.
//!
//! [`grid_commands`] and [`json_grid_commands`] make layouts of their own
//! whose arrays hold arrays (IR 2.5, §2.5, §3.6), with requests, refused
//! requests and damaged payloads of theirs (`grids.rs`), and
//! [`tail_commands`] layouts told apart only by a name that runs to the
//! end of the payload (§7.2, `tails.rs`); [`tail_checksum_commands`] the
//! same with a checksum after the name (IR 2.5).
//!
//! [`time_commands`] and [`json_time_commands`] make the same layouts with
//! some arguments replaced by time arguments (IR 2.6, §2.2, §3.1,
//! `times.rs`): instants written as the nearest count of a unit from an
//! epoch, in integer and float fields, or as RFC 3339 text.
//!
//! [`length_commands`] makes the binary layouts with a `length` on every
//! packet (IR 2.5, §3.5, `decoding.md` §5.1), `lengths.rs`; and
//! [`tail_length_commands`] the layouts told apart by the name that ends
//! them, each holding its length in a field.
//!
//! Requests spell numbers every way §2.2 allows, leave out arguments that
//! have defaults, give lists of every length their bounds and counts allow
//! (one length for the lists that must agree), and lean toward the ends of
//! ranges and toward raw values halfway between two that a field holds,
//! where rounding decides (ties away from zero for integers, to even for
//! binary32).

use std::ops::RangeInclusive;

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::Index;
use serde_json::Value;

use crate::checksum::Algorithm;
use crate::layout::time::TimeMeaning;
use crate::layout::{Form, Inside, Numeric, Raw, Text};

use bundle::assemble;
use faults::{garbling, json_garbling, refusal};
use packets::{bytes_key, certain_bytes, key, lay_out, linked_spec};
use requests::request;

/// A family, its one set of command packets, and requests for them.
#[derive(Debug, Clone)]
pub struct Commands {
    /// The bundle: a catalog of commands, the family and the set.
    pub bundle: Value,
    pub family: String,
    pub set: String,
    pub requests: Vec<Request>,
    /// Requests with faults planted in them.
    pub refused: Vec<Refused>,
    /// Payloads with faults planted in them.
    pub garbled: Vec<Garbled>,
}

/// A request with one or two faults planted in it, and the error encoding
/// gives: the first problem `spec/encoding.md` reaches (the set and
/// command; §2.1's two passes; §3's entries in order, then length fields,
/// then counts).
#[derive(Debug, Clone)]
pub struct Refused {
    pub set: String,
    pub command: String,
    /// The arguments it gives, in the order it gives them.
    pub arguments: Vec<(String, Given)>,
    pub target: Option<Target>,
    /// The link values it gives, by name, in code point order.
    pub link: Vec<(String, Raw)>,
    pub code: &'static str,
    /// What the error names, if it names anything: an argument or field, a
    /// list's value (`a3[2]`), or an element and its record field
    /// (`f2[1].r0`).
    pub at: Option<String>,
    /// Every fault in it, planted or found by §2.1's first pass: the error
    /// is the one caught first.
    pub faults: Vec<Fault>,
}

/// A fault in a request: the kind it was planted as, the code it gives on
/// its own, where encoding catches it, the catalog argument it's about if
/// it's about one, and what the error names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub kind: RefusedKind,
    pub code: &'static str,
    pub stage: Stage,
    pub argument: Option<usize>,
    pub at: Option<String>,
}

/// A kind of fault in a request. Faults are picked by kind first, each by
/// its weight, however many of it the command has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RefusedKind {
    /// A set the family doesn't have, or a command the set doesn't encode.
    Request,
    /// An argument the command doesn't have, or one given again.
    Name,
    /// An argument without a default, left out.
    Missing,
    /// A list argument's fault.
    ListValue,
    /// A value the catalog refuses for an argument that takes one.
    Value,
    /// A value whose length its length field can't hold.
    Length,
    /// A value its field can't hold.
    Field,
    /// A value an element's field can't hold.
    Element,
    /// An array's records given lists of two lengths.
    Records,
    /// A count field given a length its `multiply` doesn't divide.
    Multiply,
    /// Two arrays sharing a count field given two counts.
    Shared,
    /// The target replaced, or left out.
    Target,
    /// A link value the family doesn't declare (§1).
    LinkName,
    /// A link value a link field holds, left out (§3.7).
    LinkMissing,
    /// A link value its field refuses (§3.7).
    LinkValue,
    /// A request whose payload its packet's length refuses (IR 2.5,
    /// §3.5): a size a length field can't hold, or a value that runs to
    /// the end and leaves the payload longer than an `exact` length or
    /// short of an `exact` or `at_least` one.
    PacketLength,
}

impl RefusedKind {
    pub const ALL: [RefusedKind; 16] = [
        RefusedKind::Request,
        RefusedKind::Name,
        RefusedKind::Missing,
        RefusedKind::ListValue,
        RefusedKind::Value,
        RefusedKind::Length,
        RefusedKind::Field,
        RefusedKind::Element,
        RefusedKind::Records,
        RefusedKind::Multiply,
        RefusedKind::Shared,
        RefusedKind::Target,
        RefusedKind::LinkName,
        RefusedKind::LinkMissing,
        RefusedKind::LinkValue,
        RefusedKind::PacketLength,
    ];

    /// Whether the kind is a link value's fault, which only the layouts of
    /// [`link_commands`] and [`json_link_commands`] are given.
    pub fn link(self) -> bool {
        matches!(
            self,
            RefusedKind::LinkName | RefusedKind::LinkMissing | RefusedKind::LinkValue
        )
    }

    /// Whether the kind is a packet length's fault, which only the layouts
    /// of [`length_commands`] and [`tail_length_commands`] are given.
    pub fn length(self) -> bool {
        self == RefusedKind::PacketLength
    }

    /// How likely the kind is to be picked, against the others: those
    /// any request can be given (an unknown set or command, a name, a
    /// missing argument) a quarter as likely as those that need what the
    /// layout has; a link value's name, which any request of a family with
    /// link values can be given, half as likely; and a link value its field
    /// refuses, which comes in more ways than the others (of another kind,
    /// past the field, and every way a string or bytes is refused), twice
    /// as likely.
    fn weight(self) -> u32 {
        match self {
            RefusedKind::Request | RefusedKind::Name | RefusedKind::Missing => 1,
            RefusedKind::LinkName => 2,
            RefusedKind::ListValue
            | RefusedKind::Value
            | RefusedKind::Length
            | RefusedKind::Field
            | RefusedKind::Element
            | RefusedKind::Records
            | RefusedKind::Multiply
            | RefusedKind::Shared
            | RefusedKind::Target
            | RefusedKind::LinkMissing
            | RefusedKind::PacketLength => 4,
            RefusedKind::LinkValue => 8,
        }
    }

    /// Whether faults of the kind are caught before every argument and
    /// entry, so that planted with another, they'd hide it.
    fn hides_others(self) -> bool {
        match self {
            RefusedKind::Request | RefusedKind::Name | RefusedKind::LinkName => true,
            RefusedKind::Missing
            | RefusedKind::ListValue
            | RefusedKind::Value
            | RefusedKind::Length
            | RefusedKind::Field
            | RefusedKind::Element
            | RefusedKind::Records
            | RefusedKind::Multiply
            | RefusedKind::Shared
            | RefusedKind::Target
            | RefusedKind::LinkMissing
            | RefusedKind::LinkValue
            | RefusedKind::PacketLength => false,
        }
    }
}

/// Where encoding catches a fault, in the order it checks things: the
/// request's set and command (§1); then its link values' names (§1); a
/// given name, by its place in the request; an argument, by catalog index;
/// an entry, by index; then a length field, by the index of the entry it
/// measures (§3.5); then an array's count, by the array's index (§3.6);
/// then the packet's length, once the payload is laid out (IR 2.5,
/// §3.5). Don't reorder the variants: the derived order is the check
/// order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Request,
    Link,
    Name(usize),
    Argument(usize),
    /// An entry. In an array, the lengths of its records' lists are
    /// compared first (`element: None`), then each element in order, and
    /// in a record each field in order: `Some((element, position))`.
    Field {
        entry: usize,
        element: Option<(usize, usize)>,
    },
    Length(usize),
    Count(usize),
    Packet,
}

/// A payload with a fault planted in it, and the code decoding it gives
/// (`spec/encoding.md` §7).
#[derive(Debug, Clone)]
pub struct Garbled {
    /// The set it's decoded with.
    pub set: String,
    pub payload: Vec<u8>,
    pub encoding: Encoding,
    /// The metadata the link frames it with.
    pub metadata: Vec<(String, i64)>,
    pub code: &'static str,
    /// The argument or entry the error names, if it names one.
    pub at: Option<String>,
    /// The kind of fault, as faults are picked.
    pub kind: GarbledKind,
    /// What was planted, for a failing case's report.
    pub planted: String,
}

/// A kind of fault planted in a payload. Faults are picked by kind first,
/// each by its weight; the variants are in the order picking sorts them
/// in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum GarbledKind {
    /// A stored checksum with a bit flipped.
    Checksum,
    /// A constant that isn't a key, holding another value.
    Constant,
    /// The count field of an array holding a count below 0, or its
    /// largest.
    Count,
    /// The payload cut short inside an entry after the keys.
    Cut,
    /// The payload cut inside an array with a known count.
    CutInsideArray,
    /// A JSON payload whose document isn't an object.
    Document,
    /// An element holding a raw value decoding refuses.
    Element,
    /// A JSON payload for a binary family.
    Encoding,
    /// A packet's length (IR 2.5, `decoding.md` §5.1) that the payload
    /// doesn't have: cut short of it, or a length field holding a length
    /// past the payload, short of its entries, below 0, or cut through.
    Length,
    /// Lists past their bounds, through a payload packed with them.
    ListLength,
    /// A JSON payload's member gone, or `null`, where an entry reads a
    /// value.
    Missing,
    /// Part of one more element after an array that runs to the end.
    MoreBytes,
    /// A payload no packet matches.
    NoPacket,
    /// A JSON payload that isn't JSON MDL reads.
    NotJson,
    /// A `null` element of a JSON array that holds a list, which is no
    /// value.
    Null,
    /// An argument's field holding a raw value decoding refuses.
    Raw,
    /// A record's constant holding another value.
    RecordConstant,
    /// A set the family doesn't have.
    Set,
    /// A JSON number an integer field can't take.
    Unfit,
    /// A JSON value of another type than its entry or element takes.
    WrongType,
}

impl GarbledKind {
    pub const ALL: [GarbledKind; 20] = [
        GarbledKind::Checksum,
        GarbledKind::Constant,
        GarbledKind::Count,
        GarbledKind::Cut,
        GarbledKind::CutInsideArray,
        GarbledKind::Document,
        GarbledKind::Element,
        GarbledKind::Encoding,
        GarbledKind::Length,
        GarbledKind::ListLength,
        GarbledKind::Missing,
        GarbledKind::MoreBytes,
        GarbledKind::NoPacket,
        GarbledKind::NotJson,
        GarbledKind::Null,
        GarbledKind::Raw,
        GarbledKind::RecordConstant,
        GarbledKind::Set,
        GarbledKind::Unfit,
        GarbledKind::WrongType,
    ];

    /// Whether payloads in `encoding` are given faults of this kind.
    pub fn planted_in(self, encoding: Encoding) -> bool {
        let binary = matches!(
            self,
            GarbledKind::Checksum
                | GarbledKind::Count
                | GarbledKind::Cut
                | GarbledKind::CutInsideArray
                | GarbledKind::Length
                | GarbledKind::MoreBytes
        );
        let json = matches!(
            self,
            GarbledKind::Document
                | GarbledKind::Missing
                | GarbledKind::NotJson
                | GarbledKind::Null
                | GarbledKind::Unfit
                | GarbledKind::WrongType
        );
        match encoding {
            Encoding::Binary => !json,
            Encoding::Json => !binary,
        }
    }

    /// Whether the kind is a packet length's fault, which only the layouts
    /// of [`length_commands`] and [`tail_length_commands`] are given.
    pub fn length(self) -> bool {
        self == GarbledKind::Length
    }

    /// How likely the kind is to be picked, against the others: those
    /// any payload can be given (an unknown set, the wrong encoding, no
    /// packet, text that isn't JSON, a document that isn't an object) a
    /// quarter as likely as those that need what the layout has.
    fn weight(self) -> usize {
        match self {
            GarbledKind::Document
            | GarbledKind::Encoding
            | GarbledKind::NoPacket
            | GarbledKind::NotJson
            | GarbledKind::Set => 1,
            GarbledKind::Checksum
            | GarbledKind::Constant
            | GarbledKind::Count
            | GarbledKind::Cut
            | GarbledKind::CutInsideArray
            | GarbledKind::Element
            | GarbledKind::Length
            | GarbledKind::ListLength
            | GarbledKind::Missing
            | GarbledKind::MoreBytes
            | GarbledKind::Null
            | GarbledKind::Raw
            | GarbledKind::RecordConstant
            | GarbledKind::Unfit
            | GarbledKind::WrongType => 4,
        }
    }
}

/// How a payload is given to the decoder: as bytes, or as JSON text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Binary,
    Json,
}

/// A request, what it encodes to, and what decoding that gives back.
#[derive(Debug, Clone)]
pub struct Request {
    pub command: String,
    /// The arguments it gives, in the order it gives them.
    pub arguments: Vec<(String, Given)>,
    /// The target, spelled as the caller spells it.
    pub target: Option<Target>,
    /// The link values it gives, by name, in code point order: one for
    /// each of the packet's link fields, and now and then one the family
    /// declares that the packet doesn't hold, of any kind, which encoding
    /// ignores (§1).
    pub link: Vec<(String, Raw)>,
    /// The packet's metadata, which the link frames the payload with.
    pub metadata: Vec<(String, i64)>,
    pub payload: Vec<u8>,
    /// Each field's and checksum's raw value, in packet order.
    pub record: Vec<(String, Raw)>,
    /// The arguments it leaves out, which take their defaults, in catalog
    /// order.
    pub defaulted: Vec<String>,
    /// What decoding the payload gives.
    pub decoded: Decoded,
    /// The payload the decoded arguments and target encode to: this one,
    /// when every converted field's inverse undoes its conversion (§7.4).
    pub again: Vec<u8>,
    /// For a JSON packet, the payload written another way (`decoding.md`
    /// §2.3), with members no field reads (§7.3), which decodes as the
    /// payload does.
    pub respelled: Option<Vec<u8>>,
    /// For a binary packet with a `length` (IR 2.5), the payload with bytes
    /// after the packet, which decoding leaves unread, so it decodes as the
    /// payload does (§7.3, `decoding.md` §5.1). One of
    /// [`bits_commands`](crate::layout::bits_commands)' has none, and here
    /// the bits no entry reads hold anything too.
    pub longer: Option<Vec<u8>>,
}

/// A decoded command (`spec/encoding.md` §7.4).
#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    /// Every argument of the command, in catalog order.
    pub arguments: Vec<(String, Arg)>,
    /// The arguments the set doesn't encode, which have their defaults.
    pub defaulted: Vec<String>,
    pub target: Option<Target>,
    /// The raw value each link field holds, by the link value it holds, in
    /// code point order.
    pub link: Vec<(String, Raw)>,
}

/// An argument's value as a request spells it. Numbers compare by value
/// (`spec/encoding.md` §2.2), so a u64 argument may be given as an `Int`,
/// and a whole f64 one as either.
#[derive(Debug, Clone, PartialEq)]
pub enum Given {
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
    /// An instant (IR 2.6), in nanoseconds since 1970-01-01T00:00:00Z.
    Instant(i128),
    /// A list argument's values.
    List(Vec<Given>),
}

/// An argument's value, by its type: an enum's is its state's name, a list
/// argument's its values. Floats compare by their bits, so -0.0 isn't 0.0.
#[derive(Debug, Clone)]
pub enum Arg {
    Bool(bool),
    I64(i64),
    U64(u64),
    F64(f64),
    Text(String),
    Bytes(Vec<u8>),
    /// A time argument's instant (IR 2.6), in nanoseconds since
    /// 1970-01-01T00:00:00Z.
    Time(i128),
    List(Vec<Arg>),
}

impl PartialEq for Arg {
    fn eq(&self, other: &Arg) -> bool {
        match (self, other) {
            (Arg::Bool(a), Arg::Bool(b)) => a == b,
            (Arg::I64(a), Arg::I64(b)) => a == b,
            (Arg::U64(a), Arg::U64(b)) => a == b,
            (Arg::F64(a), Arg::F64(b)) => a.to_bits() == b.to_bits(),
            (Arg::Text(a), Arg::Text(b)) => a == b,
            (Arg::Bytes(a), Arg::Bytes(b)) => a == b,
            (Arg::Time(a), Arg::Time(b)) => a == b,
            (Arg::List(a), Arg::List(b)) => a == b,
            _ => false,
        }
    }
}

/// A native id (`spec/bindings.md` §3): an integer, or text. As a request
/// spells it, text may be an integer's decimal spelling, which is that
/// integer; as decoding gives it, it never is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Int(i128),
    Text(String),
}

/// Any command layout validation accepts, of the kinds this module builds,
/// with one to three requests for each packet.
pub fn commands() -> BoxedStrategy<Commands> {
    binary_commands(Variant::Plain)
}

/// Any command layout [`commands`] makes, its family declaring link values
/// (IR 2.4) that its packets' fields hold (`spec/encoding.md` §3.7), with
/// requests that give them, refused requests whose faults include theirs,
/// and payloads with faults planted in them.
pub fn link_commands() -> BoxedStrategy<Commands> {
    binary_commands(Variant::Linked)
}

/// Any command layout [`commands`] makes, some of its str and bytes
/// arguments' buffers holding a size tag, or a terminator in a buffer a
/// length field gives (IR 2.5, `spec/encoding.md` §3.4), with requests,
/// refused requests and payloads with faults planted in them.
pub fn buffer_commands() -> BoxedStrategy<Commands> {
    binary_commands(Variant::Buffered)
}

/// Any command layout [`commands`] makes, each packet ending in what runs
/// to the end (a str or bytes argument where it had no last entry) and one
/// to three entries of one size after it, which sit at the payload's end
/// (IR 2.5, `decoding.md` §5.2): arguments, constants, padding and
/// checksums, verified first from there (§5.6). With requests, refused
/// requests and payloads with faults planted in them; a payload cut too
/// short for those entries is `past_end`, named by what runs to the end.
pub fn trailing_commands() -> BoxedStrategy<Commands> {
    binary_commands(Variant::Trailing)
}

/// Any command layout [`commands`] makes, some of its arguments that
/// aren't lists replaced by time arguments (IR 2.6, `spec/encoding.md`
/// §2.2, §3.1): a count of any unit from any epoch on any scale, in
/// binary fractions of the unit now and then, in an integer or float
/// field, or RFC 3339 text up to a terminator. With requests whose
/// instants fall between counts and on ties, refused requests and payloads
/// with faults planted in them. Drawn after the commands, so [`commands`]
/// makes what it made before, seed for seed.
pub fn time_commands() -> BoxedStrategy<Commands> {
    binary_commands(Variant::Timed)
}

/// Any command layout [`commands`] makes, some of its arguments that
/// aren't lists replaced by numbers through a piecewise conversion, a
/// piecewise inverse or both (IR 2.6, `spec/encoding.md` §3.1): raw values
/// that rise or fall from piece to piece, stay where they are along a flat
/// one, and jump where two meet. With requests whose values are where
/// pieces meet and right beside there, refused requests and payloads with
/// faults planted in them. Drawn after the commands, so [`commands`] makes
/// what it made before, seed for seed.
pub fn pieced_commands() -> BoxedStrategy<Commands> {
    binary_commands(Variant::Pieced)
}

/// Any command layout [`commands`] makes, keyed by bytes (IR 2.6,
/// `spec/encoding.md` §3.2, §7.2): a bytes constant in at least one
/// packet, and in the others a bytes constant or a string constant
/// writing other bytes there, which is the same key; and some of its
/// constants, at the top level and in byte records, bytes constants. With
/// requests, refused requests and payloads with faults planted in them.
/// Drawn after the commands, so [`commands`] makes what it made before,
/// seed for seed.
pub fn bytes_commands() -> BoxedStrategy<Commands> {
    binary_commands(Variant::Bytes)
}

/// Any command layout [`commands`] makes, its checksums that may have a
/// byte order of their own (CRCs and sums wider than a byte) stored three
/// times in four in the other byte order than their family's, which they
/// name (IR 2.6, `spec/decoding.md` §5.6, `spec/encoding.md` §4). With
/// requests, refused requests and payloads with faults planted in them.
/// Drawn after the commands, so [`commands`] makes what it made before,
/// seed for seed.
pub fn checksum_order_commands() -> BoxedStrategy<Commands> {
    binary_commands(Variant::ChecksumOrders)
}

/// What a binary command layout has beyond what [`commands`] makes, if
/// anything: one thing at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Variant {
    Plain,
    /// Link values (IR 2.4).
    Linked,
    /// Buffers that hold more than their values (IR 2.5).
    Buffered,
    /// Entries after what runs to the end (IR 2.5).
    Trailing,
    /// Time arguments (IR 2.6).
    Timed,
    /// Piecewise conversions and inverses (IR 2.6).
    Pieced,
    /// Bytes constants, and a key of bytes (IR 2.6).
    Bytes,
    /// Checksums in their own byte order (IR 2.6).
    ChecksumOrders,
}

/// Binary command layouts of a variant. A plain one draws nothing for any
/// other, so [`commands`] makes what it made before they were generated,
/// seed for seed.
fn binary_commands(variant: Variant) -> BoxedStrategy<Commands> {
    let linked = variant == Variant::Linked;
    let links = if linked {
        link_names()
    } else {
        Just(Vec::new()).boxed()
    };
    (any::<bool>(), any::<bool>(), links)
        .prop_flat_map(move |(little, metadata, links)| {
            let specs = vec(linked_spec(little, linked), 1..=3);
            let specs = match variant {
                Variant::Buffered => specs.prop_flat_map(packets::buffered).boxed(),
                Variant::Trailing => specs.prop_flat_map(packets::trailing).boxed(),
                Variant::Timed => specs.prop_flat_map(packets::timed).boxed(),
                Variant::Pieced => specs.prop_flat_map(packets::pieced).boxed(),
                Variant::Bytes => specs.prop_flat_map(packets::bytes_constants).boxed(),
                Variant::ChecksumOrders => specs.prop_flat_map(packets::checksum_orders).boxed(),
                Variant::Plain | Variant::Linked => specs.boxed(),
            };
            (Just(little), Just(metadata), specs, Just(links))
        })
        .prop_flat_map(move |(little, metadata, specs, links)| {
            let count = specs.len();
            let apids = vec(0_i64..3, count).prop_map(move |apids| {
                apids
                    .into_iter()
                    .map(|apid| metadata.then_some(apid))
                    .collect::<Vec<_>>()
            });
            let keys = match variant {
                Variant::Bytes => bytes_key(count),
                _ => key(count)
                    .prop_map(|(shape, values)| {
                        values
                            .into_iter()
                            .map(|value| (shape.clone(), value))
                            .collect()
                    })
                    .boxed(),
            };
            (
                Just(little),
                Just(metadata),
                Just(specs),
                keys,
                apids,
                Just(links),
            )
        })
        .prop_flat_map(move |(little, metadata, specs, keys, apids, links)| {
            // What garbling knows of every packet's key: its value, or in
            // a set keyed by bytes, the bytes each is sure to write there,
            // which is how a bytes constant and a string constant compare
            // (§7.2).
            let values: Vec<Const> = match variant {
                Variant::Bytes => keys
                    .iter()
                    .filter_map(|(shape, value)| certain_bytes(shape, value))
                    .map(Const::Bytes)
                    .collect(),
                _ => keys.iter().map(|(_, value)| value.clone()).collect(),
            };
            let layouts: Vec<Layout> = specs
                .into_iter()
                .zip(keys)
                .zip(apids)
                .enumerate()
                .map(|(index, ((spec, key), apid))| {
                    lay_out(index, spec, key, little, apid, &links, None)
                })
                .collect();
            let requests: Vec<BoxedStrategy<Vec<Request>>> = layouts
                .iter()
                .map(|layout| vec(request(layout.clone()), 1..=3).boxed())
                .collect();
            let refused: Vec<BoxedStrategy<Vec<Refused>>> = layouts
                .iter()
                .map(|layout| vec(refusal(layout.clone()), 1..=3).boxed())
                .collect();
            let garbled: Vec<BoxedStrategy<Vec<Garbled>>> = layouts
                .iter()
                .map(|layout| vec(garbling(layout.clone(), values.clone()), 1..=3).boxed())
                .collect();
            (
                Just(little),
                Just(metadata),
                Just(layouts),
                requests,
                refused,
                garbled,
            )
        })
        .prop_map(|(little, metadata, layouts, requests, refused, garbled)| {
            let mut case = assemble(Encoding::Binary, little, metadata, &layouts, requests);
            case.refused = refused.into_iter().flatten().collect();
            case.garbled = garbled.into_iter().flatten().collect();
            case
        })
        .boxed()
}

/// Any JSON command layout validation accepts, of the kinds `json.rs`
/// builds, keyed by `op`, by it and metadata, or by metadata alone, with
/// one to three requests for each packet, one to three refused requests,
/// and one to three payloads with faults planted in them
/// (`spec/encoding.md` §5, §7).
pub fn json_commands() -> BoxedStrategy<Commands> {
    json_layouts(false, JsonVariant::Plain)
}

/// Any JSON command layout [`json_commands`] makes, its family declaring
/// link values (IR 2.4) that its packets' fields hold (`spec/encoding.md`
/// §3.7), as [`link_commands`] gives a binary one.
pub fn json_link_commands() -> BoxedStrategy<Commands> {
    json_layouts(true, JsonVariant::Plain)
}

/// Any JSON command layout [`json_commands`] makes, some of its arguments
/// that aren't lists replaced by time arguments (IR 2.6): a count in a
/// JSON number, or RFC 3339 text in a string. Drawn after the commands, so
/// [`json_commands`] makes what it made before, seed for seed.
pub fn json_time_commands() -> BoxedStrategy<Commands> {
    json_layouts(false, JsonVariant::Timed)
}

/// Any JSON command layout [`json_commands`] makes, some of its arguments
/// that aren't lists replaced by numbers through a piecewise conversion, a
/// piecewise inverse or both (IR 2.6), as [`pieced_commands`] gives a
/// binary one. Drawn after the commands, so [`json_commands`] makes what
/// it made before, seed for seed.
pub fn json_pieced_commands() -> BoxedStrategy<Commands> {
    json_layouts(false, JsonVariant::Pieced)
}

/// Any JSON command layout [`json_link_commands`] makes, with its link
/// values and the fields that hold them, a few of its arguments
/// replaced by time arguments and by numbers through piecewise conversions
/// (both IR 2.6), some of the others with their range and default in the
/// packet (IR 2.2), and then most of the fields that hold an argument that
/// isn't a list and that the packet doesn't require made optional (IR 2.7,
/// `spec/encoding.md` §2.7), the argument given a default where it had
/// none. A request leaves such an argument out, gives it, or
/// gives its default; its payload has the member only when it gives it,
/// and no object that would hold only members left out; and decoding gives
/// the default for a missing member and lists the argument as defaulted.
/// The payload written another way may hold `null` for a missing member,
/// or something that isn't an object where its pointer goes through one.
/// No payload's fault is an optional member gone or `null`.
pub fn json_optional_commands() -> BoxedStrategy<Commands> {
    json_layouts(true, JsonVariant::Optional)
}

/// What a JSON command layout's arguments are replaced by, if anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JsonVariant {
    Plain,
    /// Time arguments (IR 2.6).
    Timed,
    /// Piecewise conversions and inverses (IR 2.6).
    Pieced,
    /// A few of each, then optional fields (IR 2.7).
    Optional,
}

/// JSON command layouts, with link values when `linked`; without them,
/// what [`json_commands`] made before link values were generated, seed for
/// seed.
fn json_layouts(linked: bool, variant: JsonVariant) -> BoxedStrategy<Commands> {
    let links = if linked {
        link_names()
    } else {
        Just(Vec::new()).boxed()
    };
    let specs = vec(json::linked_spec(linked), 1..=3);
    let specs = match variant {
        JsonVariant::Plain => specs.boxed(),
        JsonVariant::Timed => specs.prop_flat_map(json::timed).boxed(),
        JsonVariant::Pieced => specs.prop_flat_map(json::pieced).boxed(),
        JsonVariant::Optional => specs.prop_flat_map(json::optional).boxed(),
    };
    (json::keying(), specs, json::place(), links)
        .prop_flat_map(|(keying, specs, key_place, links)| {
            let count = specs.len();
            (
                Just(keying),
                Just(specs),
                Just(key_place),
                json::key(count),
                json::apids(keying, count),
                Just(links),
            )
        })
        .prop_flat_map(|(keying, specs, key_place, (key, values), apids, links)| {
            let keys = if keying.op() {
                values.clone()
            } else {
                Vec::new()
            };
            let layouts: Vec<Layout> = specs
                .into_iter()
                .zip(values)
                .zip(apids)
                .enumerate()
                .map(|(index, ((spec, value), apid))| {
                    let key = keying.op().then(|| (key.clone(), value));
                    json::lay_out(index, spec, key, &key_place, apid, &links)
                })
                .collect();
            let requests: Vec<BoxedStrategy<Vec<Request>>> = layouts
                .iter()
                .map(|layout| vec(request(layout.clone()), 1..=3).boxed())
                .collect();
            let refused: Vec<BoxedStrategy<Vec<Refused>>> = layouts
                .iter()
                .map(|layout| vec(refusal(layout.clone()), 1..=3).boxed())
                .collect();
            let garbled: Vec<BoxedStrategy<Vec<Garbled>>> = layouts
                .iter()
                .map(|layout| vec(json_garbling(layout.clone(), keys.clone()), 1..=3).boxed())
                .collect();
            (
                Just(keying.metadata()),
                Just(layouts),
                requests,
                refused,
                garbled,
            )
        })
        .prop_map(|(metadata, layouts, requests, refused, garbled)| {
            let mut case = assemble(Encoding::Json, false, metadata, &layouts, requests);
            case.refused = refused.into_iter().flatten().collect();
            case.garbled = garbled.into_iter().flatten().collect();
            case
        })
        .boxed()
}

/// Link value names a family may declare, in code point order, where a
/// careless order goes wrong: `seq2` before `seq_a` (a digit before `_`)
/// before `seqs`.
const LINK_NAMES: [&str; 7] = ["frame", "seq", "seq2", "seq_a", "seqs", "stamp", "tag"];

/// The link values a family declares (IR 2.4): one to four of
/// [`LINK_NAMES`], in code point order, as validation requires.
fn link_names() -> BoxedStrategy<Vec<String>> {
    proptest::sample::subsequence(LINK_NAMES.to_vec(), 1..=4)
        .prop_map(|names| names.into_iter().map(str::to_string).collect())
        .boxed()
}

/// A link field before the family's link values are known: its shape;
/// which of the values its packet doesn't hold yet it holds, by `pick`;
/// and where among the packet's entries it goes, by `place`.
#[derive(Debug, Clone)]
struct LinkSlot {
    shape: Shape,
    pick: Index,
    place: Index,
}

fn link_slot(shape: BoxedStrategy<Shape>) -> BoxedStrategy<LinkSlot> {
    (shape, any::<Index>(), any::<Index>())
        .prop_map(|(shape, pick, place)| LinkSlot { shape, pick, place })
        .boxed()
}

/// Takes the link value `pick` chooses from those left in `free`, so a
/// packet holds each at most once; none when every one is held.
fn take_link(free: &mut Vec<String>, pick: &Index) -> Option<String> {
    (!free.is_empty()).then(|| free.remove(pick.index(free.len())))
}

/// An argument's type (`spec/encoding.md` §2.2).
#[derive(Debug, Clone, PartialEq)]
enum ArgType {
    Bool,
    U64,
    I64,
    F64,
    /// Its states, in catalog order.
    Enum(Vec<String>),
    Str,
    Bytes,
    /// An instant (IR 2.6).
    Time,
}

impl ArgType {
    fn name(&self) -> &'static str {
        match self {
            ArgType::Bool => "bool",
            ArgType::U64 => "u64",
            ArgType::I64 => "i64",
            ArgType::F64 => "f64",
            ArgType::Enum(_) => "enum",
            ArgType::Str => "str",
            ArgType::Bytes => "bytes",
            ArgType::Time => "time",
        }
    }

    /// The integers a u64 or i64 argument can be.
    fn integers(&self) -> RangeInclusive<i128> {
        match self {
            ArgType::U64 => 0..=i128::from(u64::MAX),
            _ => i128::from(i64::MIN)..=i128::from(i64::MAX),
        }
    }
}

/// How many bytes a string or bytes value takes (`spec/encoding.md` §3.4).
#[derive(Debug, Clone, PartialEq)]
enum Len {
    Fixed(usize),
    /// Fixed, the value ending at a terminator, which pads the rest.
    Padded(usize, u8),
    /// Fixed, the value after a size tag of this many bits at its start,
    /// zeros padding the rest (IR 2.5).
    Tagged(usize, u32),
    Terminator(u8),
    /// From an earlier length field of `bits`, which holds
    /// `(n − add) / multiply`, `n` the buffer: the value and what's
    /// `inside` it besides (IR 2.5 for a terminator or a tag).
    Field {
        bits: u32,
        multiply: u32,
        add: i64,
        inside: Inside,
    },
    Remaining,
}

impl Len {
    fn terminator(&self) -> Option<u8> {
        match self {
            Len::Padded(_, byte) | Len::Terminator(byte) => Some(*byte),
            Len::Field {
                inside: Inside::Terminator(byte),
                ..
            } => Some(*byte),
            _ => None,
        }
    }

    /// The size of the tag its buffer starts with, if it has one.
    fn tag(&self) -> Option<u32> {
        match self {
            Len::Tagged(_, bits)
            | Len::Field {
                inside: Inside::Tag(bits),
                ..
            } => Some(*bits),
            _ => None,
        }
    }

    /// The bytes a buffer its length field gives holds besides the value.
    fn extra(&self) -> i64 {
        match self {
            Len::Field { inside, .. } => match inside {
                Inside::Value => 0,
                Inside::Terminator(_) => 1,
                Inside::Tag(bits) => i64::from(*bits / 8),
            },
            _ => 0,
        }
    }

    /// Byte lengths a value can have, the short ones.
    fn lengths(&self) -> BoxedStrategy<usize> {
        match self {
            Len::Fixed(bytes) => Just(*bytes).boxed(),
            Len::Padded(bytes, _) => (0..=*bytes).boxed(),
            Len::Tagged(bytes, bits) => (0..=bytes - *bits as usize / 8).boxed(),
            Len::Terminator(_) | Len::Remaining => (0_usize..=10).boxed(),
            Len::Field { multiply, add, .. } => {
                let multiply = i64::from(*multiply);
                let add = *add;
                let extra = self.extra();
                // The least raw value that gives a buffer that holds what
                // it holds besides the value.
                let least = ((extra - add).max(0) + multiply - 1) / multiply;
                (least..=least + 5)
                    .prop_map(move |raw| (raw * multiply + add - extra) as usize)
                    .boxed()
            }
        }
    }
}

/// A field's type and size.
#[derive(Debug, Clone, PartialEq)]
enum Shape {
    Uint(u32),
    Int(u32, Form),
    Float(u32),
    Bool,
    Text(Text, Len),
    Bytes(Len),
}

/// An int of one of `sizes`: two's complement, or now and then
/// sign-magnitude or ones' complement, which hold more than zero from 2
/// bits on.
fn int_shape(sizes: impl Strategy<Value = u32> + 'static) -> BoxedStrategy<Shape> {
    (sizes, 0_u8..4)
        .prop_map(|(bits, pick)| {
            let form = match pick {
                2 if bits >= 2 => Form::SignMagnitude,
                3 if bits >= 2 => Form::OnesComplement,
                _ => Form::TwosComplement,
            };
            Shape::Int(bits, form)
        })
        .boxed()
}

impl Shape {
    /// The bits it takes, unless its length varies.
    fn bits(&self) -> Option<u32> {
        match self {
            Shape::Uint(bits) | Shape::Int(bits, _) | Shape::Float(bits) => Some(*bits),
            Shape::Bool => Some(1),
            Shape::Text(_, len) | Shape::Bytes(len) => match len {
                Len::Fixed(bytes) | Len::Padded(bytes, _) | Len::Tagged(bytes, _) => {
                    Some(*bytes as u32 * 8)
                }
                _ => None,
            },
        }
    }

    fn len(&self) -> Option<&Len> {
        match self {
            Shape::Text(_, len) | Shape::Bytes(len) => Some(len),
            _ => None,
        }
    }

    /// Whether it has a byte order: only integers and floats do.
    fn ordered(&self) -> bool {
        matches!(self, Shape::Uint(_) | Shape::Int(..) | Shape::Float(_))
    }

    /// Whether its size tag has a byte order: a string's or bytes' tag
    /// wider than a byte (`spec/decoding.md` §2.1, §2.2).
    fn tag_ordered(&self) -> bool {
        self.len().and_then(Len::tag).is_some_and(|bits| bits > 8)
    }

    /// The integers an integer or bool field holds.
    fn integers(&self) -> Option<RangeInclusive<i128>> {
        match self {
            Shape::Uint(bits) => Some(0..=(1_i128 << bits) - 1),
            Shape::Int(bits, form) => Some(form.range(*bits)),
            Shape::Bool => Some(0..=1),
            _ => None,
        }
    }

    /// The `bits` bits an integer field writes for `n`: through its form
    /// for an int, else as `n`'s low bits.
    fn int_bits(&self, n: i128, bits: u32) -> u64 {
        match self {
            Shape::Int(_, form) => form.bits_of(n, bits),
            _ => crate::layout::fit(n as u64, bits),
        }
    }

    /// The same kind of integer, `bits` wide.
    fn widened(&self, bits: u32) -> Shape {
        match self {
            Shape::Uint(_) => Shape::Uint(bits),
            Shape::Int(_, form) => Shape::Int(bits, *form),
            other => other.clone(),
        }
    }

    fn type_name(&self) -> &'static str {
        match self {
            Shape::Uint(_) => "uint",
            Shape::Int(..) => "int",
            Shape::Float(_) => "float",
            Shape::Bool => "bool",
            Shape::Text(..) => "string",
            Shape::Bytes(_) => "bytes",
        }
    }
}

/// How an argument becomes its field's raw value (`spec/encoding.md`
/// §3.1).
#[derive(Debug, Clone, PartialEq)]
enum Through {
    Plain,
    /// An enum argument's raw value for each state.
    States(Vec<(i128, String)>),
    /// A conversion that inverts exactly: linear, or a linear table whose
    /// values only rise or only fall.
    Exact(Numeric),
    /// A conversion that doesn't, and the field's explicit inverse.
    Inverse {
        conversion: Numeric,
        inverse: Numeric,
    },
    /// A time argument's `time` conversion (IR 2.6).
    Time(TimeMeaning),
}

/// How many values a list argument takes (`list`), either end open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Bounds {
    min: Option<u32>,
    max: Option<u32>,
}

/// A catalog argument, and a field that encodes it: for a list argument,
/// an array's element, each value of the list written as that field.
#[derive(Debug, Clone)]
struct Encoder {
    ty: ArgType,
    /// A list argument's bounds.
    list: Option<Bounds>,
    /// The argument's unit and the field's: the same code but for an f64
    /// argument.
    units: Option<(&'static str, &'static str)>,
    /// An f64 argument's range.
    min: Option<f64>,
    max: Option<f64>,
    /// A u64 or i64 argument's range, exactly: its ends past ±(2^53 − 1)
    /// are written as decimal strings.
    integer_range: (Option<i128>, Option<i128>),
    default: Option<Arg>,
    /// Where the range and default are written.
    limits: Limits,
    shape: Shape,
    through: Through,
    /// An enum argument's states the catalog lists and the packet doesn't
    /// accept (IR 2.3), in catalog order; `ty` has those it does, in the
    /// same order. The packet then lists its own in `states`, and a field
    /// through states gives these raw values too, so decoding one is
    /// refused.
    unaccepted: Vec<Unaccepted>,
    /// Whether the packet requires the argument (IR 2.3), so that every
    /// request sent with it gives the argument: `default` is then none,
    /// and the catalog's default, if it has one, is `unsent_default`.
    required: bool,
    unsent_default: Option<Arg>,
    /// Whether its field is optional (IR 2.7, `spec/encoding.md` §2.7): a
    /// request that leaves the argument out then writes no member for it,
    /// and decoding reads a missing member as the default. Only a JSON
    /// packet's field at the top, for an argument with a default that the
    /// packet doesn't require, in the layouts of
    /// [`json_optional_commands`].
    optional: bool,
}

/// A state the catalog lists that the packet doesn't accept: its position
/// among the catalog's states, and for an argument through states, its raw
/// value in the field's conversion.
#[derive(Debug, Clone, PartialEq)]
struct Unaccepted {
    name: String,
    position: usize,
    raw: Option<i128>,
}

impl Encoder {
    /// Whether it has a range or a default to write.
    fn has_limits(&self) -> bool {
        self.min.is_some()
            || self.max.is_some()
            || self.integer_range != (None, None)
            || self.default.is_some()
    }
}

/// Where an argument's range and default are written.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Limits {
    /// On the catalog's argument.
    Catalog,
    /// On the packet that encodes it (IR 2.2), in the argument's unit, so
    /// encoding keeps to the packet's. The catalog's argument has no range
    /// or default, or with `wider` a range one further out at each end the
    /// type allows, and that range's low end as its default where the
    /// packet's replaces it.
    Packet { wider: bool },
}

fn encoder_of(ty: ArgType, shape: Shape) -> Encoder {
    Encoder {
        ty,
        list: None,
        units: None,
        min: None,
        max: None,
        integer_range: (None, None),
        default: None,
        limits: Limits::Catalog,
        shape,
        through: Through::Plain,
        unaccepted: Vec::new(),
        required: false,
        unsent_default: None,
        optional: false,
    }
}

const TEXTS: &[Text] = &[Text::Utf8, Text::Ascii, Text::Latin1];

/// A constant field's value.
#[derive(Debug, Clone, PartialEq)]
enum Const {
    Int(i128),
    Bool(bool),
    Text(String),
    /// A bytes field's (IR 2.6).
    Bytes(Vec<u8>),
}

/// Where a field's raw value comes from.
#[derive(Debug, Clone)]
enum Source {
    Constant(Const),
    /// The argument at this index of the command's.
    Argument(usize),
    Target,
    /// The link value of this name (§3.7).
    Link(String),
    /// The byte length of the field with this name, which comes later.
    Length(String),
    /// The number of elements of the arrays that take their count from it.
    Count,
    /// The payload's byte length, as its packet's `length` says (IR 2.5,
    /// §3.5).
    Packet,
}

/// How an array's count is given (`spec/encoding.md` §3.6).
#[derive(Debug, Clone, PartialEq)]
enum Counted {
    Fixed(u32),
    /// The field of this name holds `(n − add) / multiply`.
    Field {
        name: String,
        multiply: u32,
        add: i64,
    },
    Remaining,
}

/// An array's elements.
#[derive(Debug, Clone)]
enum Elements {
    /// The values of the list argument at this index of the command's, each
    /// written as a field of this shape.
    Scalar {
        argument: usize,
        shape: Shape,
        little: bool,
        explicit: bool,
    },
    /// Records of the struct type of this name, its entries laid out from
    /// the record's start: a field that takes a list argument holds its
    /// value *i* in record *i*.
    Records { name: String, entries: Vec<Placed> },
}

/// How an array's length follows from the count it's given: `count ×
/// multiply + add` for a count field (§3.6), the count itself otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Scale {
    multiply: u32,
    add: i64,
}

impl Scale {
    const ONE: Scale = Scale {
        multiply: 1,
        add: 0,
    };

    /// Whether the count gives a length of at least 0.
    fn reaches(self, count: i64) -> bool {
        count * i64::from(self.multiply) + self.add >= 0
    }

    /// The length a count gives; groups only hold counts that reach one.
    fn length(self, count: i64) -> usize {
        usize::try_from(count * i64::from(self.multiply) + self.add).unwrap_or(0)
    }
}

/// List arguments whose lengths go together (§2.5, §3.6): those that fill
/// one array's records have one length, and arrays that share a count field
/// give it one value, each array's length following from it by its own
/// `multiply` and `add`.
#[derive(Debug, Clone)]
struct Group {
    /// Each member, and how its length follows from the group's count.
    members: Vec<(usize, Scale)>,
    /// The counts a request may give them.
    counts: Vec<i64>,
    /// The count their defaults give, when any of them has one.
    default: Option<i64>,
}

/// An entry at its place.
#[derive(Debug, Clone)]
enum Placed {
    Field {
        name: String,
        shape: Shape,
        /// Whether it's written little-endian.
        little: bool,
        /// Whether its byte order is spelled.
        explicit: bool,
        source: Source,
        /// In a JSON packet, its pointer's tokens, relative to its object
        /// (RFC 6901 escapes undone); none in a binary one.
        pointer: Vec<String>,
    },
    Padding(u64),
    Checksum {
        name: String,
        algorithm: Algorithm,
        from_bits: u64,
        /// Whether a CRC's or a sum's value is stored little-endian: its
        /// family's order, or the other, which it then names (IR 2.6).
        little: bool,
    },
    Array {
        name: String,
        count: Counted,
        elements: Elements,
        /// As a field's.
        pointer: Vec<String>,
    },
}

#[derive(Debug, Clone)]
struct Layout {
    name: String,
    command: String,
    encoding: Encoding,
    little: bool,
    apid: Option<i64>,
    arguments: Vec<(Encoder, bool)>,
    entries: Vec<Placed>,
    /// Whether each entry starts where it does in every payload: a
    /// constant there is a key (`spec/encoding.md` §7.2).
    statics: Vec<bool>,
    groups: Vec<Group>,
    /// The link values its family declares (IR 2.4), in code point order:
    /// none in the layouts of [`commands`] and [`json_commands`].
    links: Vec<String>,
    /// Its `length` (IR 2.5): none but in the layouts of
    /// [`length_commands`].
    length: Option<PacketLength>,
}

/// A command packet's `length` (IR 2.5, §3.5, `decoding.md` §5.1).
#[derive(Debug, Clone, PartialEq)]
enum PacketLength {
    /// `exact`: the payload extended with zeros to this many bytes, which
    /// decoding reads and no more.
    Exact(usize),
    /// `at_least`: a shorter payload extended with zeros to this many
    /// bytes, which a payload decoding reads has at least.
    AtLeast(usize),
    /// `field`: the field at entry index `entry`, from bit `at`, holds the
    /// payload's byte length `n` as `(n − add) / multiply`.
    Field {
        entry: usize,
        at: u64,
        bits: u32,
        little: bool,
        multiply: u32,
        add: i64,
    },
}

impl Layout {
    /// Whether the entry is an optional field (IR 2.7): one whose member a
    /// payload may lack.
    fn optional(&self, entry: &Placed) -> bool {
        matches!(
            entry,
            Placed::Field {
                source: Source::Argument(argument),
                ..
            } if self.arguments[*argument].0.optional
        )
    }

    fn target(&self) -> Option<&Shape> {
        self.entries.iter().find_map(|entry| match entry {
            Placed::Field {
                shape,
                source: Source::Target,
                ..
            } => Some(shape),
            _ => None,
        })
    }

    /// Its link fields: each one's entry index, the link value it holds,
    /// and its shape, in entry order.
    fn link_fields(&self) -> Vec<(usize, &str, &Shape)> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(entry, placed)| match placed {
                Placed::Field {
                    shape,
                    source: Source::Link(name),
                    ..
                } => Some((entry, name.as_str(), shape)),
                _ => None,
            })
            .collect()
    }
}

mod bundle;
mod canonical;
mod encoders;
mod faults;
mod grids;
mod json;
mod lengths;
mod packets;
mod pieces;
mod requests;
mod tails;
mod times;
mod values;

pub use grids::{grid_commands, json_grid_commands};
pub use lengths::length_commands;
pub use tails::{tail_checksum_commands, tail_commands, tail_length_commands};

#[cfg(test)]
mod tests;
