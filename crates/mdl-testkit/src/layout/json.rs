//! JSON families (`spec/decoding.md` §2.3, §3.1, §4, §5.3, §7.4, §8):
//! telemetry whose payloads are JSON documents, each entry read at a JSON
//! Pointer relative to its container (the document, a struct's object, or
//! a record element). The alias is fixed or read at a pointer; packets are
//! told apart by pointer keys, the most specific match winning; composites
//! gather numbers into vectors (`json/composite.rs`); the event time is an
//! RFC 3339 string, or a count in a time field, a count since boot among
//! them, which a correlation packet's clocks tie to instants (§8.2).
//!
//! Values are drawn as the binary oracle draws them, with the meanings
//! they have there, and the record and samples are worked out the same
//! way. The document is written by [`doc`], in any of JSON's spellings for
//! each value, with members in any order and members no entry reads.

use std::collections::BTreeMap;

use proptest::collection::{btree_set, vec};
use proptest::prelude::*;
use proptest::sample::select;
use proptest::strategy::Union;
use serde_json::{Map, Value, json};

use super::body::{time_pick, timed};
use super::composite::{CompositeNode, CompositeSpec, Step, listings, mix, plain};
use super::condition::{
    Condition, Flag, Mark, Op, Operand, Selector, WhenSpec, condition_json, leaning, mark,
    when_spec,
};
use super::meaning::{as_raw, engineering, exact_value, holds, sample, unconverted};
use super::time::{
    CORRELATION_PACKET, Count, EventTime, Rfc3339, SECOND, Scale, TimeFields, TimeSource,
    boot_source, count_value, epoch, event_time, instant, instant_text, label, no_reading,
    received, rfc3339, rfc3339_form, time_fields, time_json, time_scale, unit, week_value,
};
use super::{
    Correlation, Encoded, Encoding, Engineering, FieldSpec, Form, Kind, Length, Meaning, Message,
    Meta, Placed, Raw, Sample, Sentinel, Telemetry, Text, Unread, Unusable, booted, clock_fields,
    correlation_spec, correlation_values, interval, meaning, meaning_json, offset_ns, param_json,
    pieces, raw_value, sentinels, type_name,
};
pub(in crate::layout) use doc::Doc;
use doc::Spell;

mod composite;
pub(super) mod doc;
pub(super) mod faults;
mod keys;
#[cfg(test)]
mod tests;

/// The most elements a JSON array has in a message.
const MOST_ELEMENTS: usize = 5;

/// The most elements an inner array of an array of arrays has.
const MOST_INNER: usize = 3;

/// A string field's kind: JSON text is UTF-8, of any length.
const TEXT: Kind = Kind::Text {
    length: Length::Remaining,
    text: Text::Utf8,
};

/// Any JSON telemetry layout validation accepts, of the kinds this module
/// builds, with one to three messages for each packet.
pub fn json_telemetry() -> BoxedStrategy<Telemetry> {
    case(set(), message)
}

/// Layouts as [`json_telemetry`] makes them, with messages damaged as
/// `layout/json/faults.rs` plants faults in them: each fails with its
/// [`Damage::failure`](super::Damage::failure).
pub fn json_damaged() -> BoxedStrategy<Telemetry> {
    case(set(), faults::damaged_message)
}

/// Layouts as [`json_telemetry`] makes them, some of their arrays given one
/// or two more dimensions: arrays of arrays (IR 2.5), whose inner arrays
/// are each as long as the document makes them, `null` now and then.
/// Drawn after each packet, so [`json_telemetry`] makes what it made
/// before them, seed for seed.
pub fn json_grid_telemetry() -> BoxedStrategy<Telemetry> {
    case(
        set_of(
            alias(),
            String::new(),
            proptest::bool::weighted(0.3).boxed(),
            json_time(),
            grid_packet_spec,
        ),
        message,
    )
}

/// Layouts as [`json_telemetry`] makes them, some of their fields and
/// scalar elements given a `time` conversion and mapping a time param (IR
/// 2.6, `spec/decoding.md` §7.1): numbers counting from an epoch, and RFC
/// 3339 text. Drawn after each packet, so [`json_telemetry`] makes what it
/// made before them, seed for seed.
pub fn json_time_telemetry() -> BoxedStrategy<Telemetry> {
    case(timed_set(), message)
}

/// Layouts as [`json_time_telemetry`] makes them, with messages damaged as
/// [`json_damaged`] damages them.
pub fn json_time_damaged() -> BoxedStrategy<Telemetry> {
    case(timed_set(), faults::damaged_message)
}

/// JSON packets told apart by identify keys of every shape a JSON family
/// can have (IR 2.6): pointers to a member, to a member's member, to an
/// array's element and to members whose names need RFC 6901's escapes,
/// which compare exactly, beside a metadata key, which compares by value;
/// each matching one value, values listed, every value but one, or a
/// range, and sets naming integers and text alike. Each packet's
/// messages hold values only it matches; a key a message holds nothing
/// readable for gives way to a less specific packet, which decodes it.
pub fn json_keys_telemetry() -> BoxedStrategy<Telemetry> {
    keys::case(false, false)
}

/// As [`json_keys_telemetry`], some messages holding values no packet
/// matches, which are `no_packet`.
pub fn json_keys_damaged() -> BoxedStrategy<Telemetry> {
    keys::case(true, false)
}

/// Two to six JSON packets on the keys [`json_keys_telemetry`] draws, kept
/// whether they nest or not, as `layout::identify_validation` keeps them,
/// with no entries, and for each the earlier packets it can't be told
/// apart from.
pub fn json_keys_validation() -> BoxedStrategy<crate::layout::Validation> {
    keys::validation(false)
}

/// As [`json_keys_telemetry`], its pointer keys naming integers past
/// ±(2^53 − 1) too, each typed as one (IR 2.7, `spec/decoding.md` §4): as
/// a key's one value, listed, beside the text of its digits, which isn't
/// it, and as the one value a key leaves out. Messages hold those
/// integers as numbers in exact digits; one written as a double isn't an
/// integer (§2.3), so a pointer reads nothing there. A generator of its
/// own, so [`json_keys_telemetry`] makes what it made before it, seed for
/// seed.
pub fn json_wide_keys_telemetry() -> BoxedStrategy<Telemetry> {
    keys::case(false, true)
}

/// As [`json_wide_keys_telemetry`], some messages holding values no
/// packet matches, which are `no_packet`: among them a wide integer's
/// digits as a string, or the integer as a double, where a packet names
/// the number.
pub fn json_wide_keys_damaged() -> BoxedStrategy<Telemetry> {
    keys::case(true, true)
}

/// As [`json_keys_validation`] on the keys [`json_wide_keys_telemetry`]
/// draws.
pub fn json_wide_keys_validation() -> BoxedStrategy<crate::layout::Validation> {
    keys::validation(true)
}

fn timed_set() -> BoxedStrategy<JsonSet> {
    set_of(
        alias(),
        String::new(),
        proptest::bool::weighted(0.3).boxed(),
        json_time(),
        timed_packet_spec,
    )
}

/// Layouts as [`json_time_telemetry`] makes them, some of the selectors
/// their conditions test given a `time` conversion too (IR 2.6,
/// `spec/decoding.md` §5.4): a condition compares the raw value, never
/// the instant. A JSON packet reads nothing else for its raw value: it's
/// told apart by pointers, not fields (§4), and its arrays and strings
/// carry their own lengths. Drawn after each packet, so
/// [`json_time_telemetry`] makes what it made before them, seed for seed.
pub fn json_time_reference_telemetry() -> BoxedStrategy<Telemetry> {
    case(time_reference_set(), message)
}

/// Layouts as [`json_time_reference_telemetry`] makes them, with messages
/// damaged as [`json_damaged`] damages them.
pub fn json_time_reference_damaged() -> BoxedStrategy<Telemetry> {
    case(time_reference_set(), faults::damaged_message)
}

fn time_reference_set() -> BoxedStrategy<JsonSet> {
    set_of(
        alias(),
        String::new(),
        proptest::bool::weighted(0.3).boxed(),
        json_time(),
        time_reference_packet_spec,
    )
}

/// Layouts as [`json_telemetry`] makes them, some of their fields given an
/// `invalid_when` (IR 2.6, `spec/decoding.md` §7.2) as
/// `layout::marked_telemetry` gives them: a test on a flag before the
/// field or after it, on a selector or flag it shares with what's before
/// it, or on its own raw value (text too). An optional or conditional
/// field reads itself as often as any other, a flag never being either. In
/// a packet, a struct or a record element, which reads its own flag; a
/// composite's members among them. Drawn after each packet, so
/// [`json_telemetry`] makes what it made before them, seed for seed.
pub fn json_marked_telemetry() -> BoxedStrategy<Telemetry> {
    case(marked_set(), message)
}

/// Layouts as [`json_marked_telemetry`] makes them, with messages damaged
/// as [`json_damaged`] damages them.
pub fn json_marked_damaged() -> BoxedStrategy<Telemetry> {
    case(marked_set(), faults::damaged_message)
}

fn marked_set() -> BoxedStrategy<JsonSet> {
    set_of(
        alias(),
        String::new(),
        proptest::bool::weighted(0.3).boxed(),
        json_time(),
        marked_packet_spec,
    )
}

/// Layouts as [`json_telemetry`] makes them, most of their composites given
/// an `invalid` (IR 2.6, `spec/decoding.md` §7.4) as
/// `layout::listed_telemetry` gives them, and a member absent every way
/// JSON allows. Drawn after each packet, so [`json_telemetry`] makes what
/// it made before them, seed for seed.
pub fn json_listed_telemetry() -> BoxedStrategy<Telemetry> {
    case(listed_set(), message)
}

/// Layouts as [`json_listed_telemetry`] makes them, with messages damaged
/// as [`json_damaged`] damages them.
pub fn json_listed_damaged() -> BoxedStrategy<Telemetry> {
    case(listed_set(), faults::damaged_message)
}

fn listed_set() -> BoxedStrategy<JsonSet> {
    set_of(
        alias(),
        String::new(),
        proptest::bool::weighted(0.3).boxed(),
        json_time(),
        listed_packet_spec,
    )
}

/// Layouts as [`json_telemetry`] makes them, most of their number fields
/// and scalar elements given a `piecewise` conversion (IR 2.6,
/// `spec/decoding.md` §7.1) as `layout::pieced_telemetry` gives them, a
/// composite's members among them. Drawn after each packet, so
/// [`json_telemetry`] makes what it made before them, seed for seed.
pub fn json_pieced_telemetry() -> BoxedStrategy<Telemetry> {
    case(pieced_set(), message)
}

/// Layouts as [`json_pieced_telemetry`] makes them, with messages damaged
/// as [`json_damaged`] damages them.
pub fn json_pieced_damaged() -> BoxedStrategy<Telemetry> {
    case(pieced_set(), faults::damaged_message)
}

fn pieced_set() -> BoxedStrategy<JsonSet> {
    set_of(
        alias(),
        String::new(),
        proptest::bool::weighted(0.3).boxed(),
        json_time(),
        pieced_packet_spec,
    )
}

/// Layouts as [`json_telemetry`] makes them, but always with boot time, so
/// each has a correlation packet, whose clocks teach when its asset booted
/// (§8.2).
pub fn json_boot_telemetry() -> BoxedStrategy<Telemetry> {
    case(
        set_with(boot_source().prop_map(JsonTime::Fields).boxed()),
        message,
    )
}

/// A JSON family and its set, drawn by `set`, with one to three messages
/// from `message` for each packet.
fn case(
    set: BoxedStrategy<JsonSet>,
    message: fn(JsonSet, usize) -> BoxedStrategy<Message>,
) -> BoxedStrategy<Telemetry> {
    set.prop_flat_map(move |set| {
        let messages: Vec<BoxedStrategy<Vec<Message>>> = (0..set.packets.len())
            .map(|index| vec(message(set.clone(), index), 1..=3).boxed())
            .collect();
        (Just(set), messages)
    })
    .prop_map(|(set, messages)| assemble(&set, messages.into_iter().flatten().collect()))
    .boxed()
}

// ---- What a set is ----------------------------------------------------------

/// A JSON family's one set, laid out; or one of a fleet's sets
/// (`fleet.rs`), whose routing members the fleet writes.
#[derive(Debug, Clone)]
pub(in crate::layout) struct JsonSet {
    alias: Alias,
    /// Whether its packets' `kind` is the metadata `kind`, which the
    /// family declares, rather than the member `/kind`; `sub` is a member
    /// either way.
    by_metadata: bool,
    /// Whether `json/keys.rs` gives its packets their identify keys and
    /// writes what its messages hold for them: its packets have none here,
    /// so its documents hold no `kind` or `sub` for them.
    keys_elsewhere: bool,
    time: JsonTime,
    packets: Vec<JsonPacket>,
    /// Its struct types, for the set.
    types: Vec<JsonType>,
}

/// Where a JSON family's alias is (§3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Alias {
    /// A fixed alias, `A1`.
    Fixed,
    /// The string `A1` at `/sat`.
    Text,
    /// The integer 17 at `/sat`, in any spelling of it, or the text
    /// `"17"`, which is that integer: the native id `17` (§3.2).
    Number,
}

/// A JSON set's time source (§8).
#[derive(Debug, Clone)]
enum JsonTime {
    /// None, `elapsed`, `gps` or `boot`: counts in each packet's time
    /// fields.
    Fields(TimeSource),
    /// `iso8601`: an RFC 3339 instant at `/t`.
    Iso8601,
}

/// A JSON packet, laid out.
#[derive(Debug, Clone)]
struct JsonPacket {
    name: String,
    /// Its identify keys: each a member of the document, and the value it
    /// holds there (§4). None for the catch-all.
    keys: Vec<(String, Key)>,
    /// Whether a field `kind` reads its first key too, as JSON packets
    /// often name their kind in a member a consumer reads.
    kind_field: bool,
    /// Its entries after its time fields and `kind`, with pointers
    /// relative to the document.
    entries: Vec<JsonEntry>,
    /// Its time fields, `t` and a GPS `week`, where its source counts.
    timing: TimeFields,
    /// Its composites (§7.4).
    composites: Vec<CompositeNode>,
    /// The order it lists its composites in, which needn't be their
    /// names' (samples follow the names').
    listed: Vec<usize>,
    /// For a boot set's correlation packet: its clock and boot fields,
    /// `/clock` and `/boot`, right after its time fields and `kind`.
    correlation: Option<Correlation>,
}

/// An identify key's value (§4): a string, or an integer in any of its
/// spellings.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Key {
    Text(String),
    Int(i64),
}

/// An entry of a packet or struct type, laid out.
#[derive(Debug, Clone)]
struct JsonEntry {
    name: String,
    /// Its pointer's reference tokens, relative to its container, as
    /// member names (RFC 6901 escapes undone).
    tokens: Vec<String>,
    /// Absent when nothing, or `null`, is at its pointer (§5.3).
    optional: bool,
    /// Present only when this holds (§5.4).
    when: Option<Condition>,
    node: JsonNode,
}

#[derive(Debug, Clone)]
enum JsonNode {
    Field(Placed),
    Array {
        element: JsonElement,
        /// For mapped scalar elements, sometimes: milliseconds between
        /// samples.
        interval: Option<f64>,
    },
    Struct(JsonType),
}

#[derive(Debug, Clone)]
enum JsonElement {
    Scalar(Placed),
    Record(JsonType),
    /// Arrays of an element, each as long as the document makes it.
    Array(Box<JsonElement>),
}

impl JsonElement {
    /// What the innermost arrays hold: this element, unless it's arrays.
    fn innermost(&self) -> &JsonElement {
        let mut element = self;
        while let JsonElement::Array(inner) = element {
            element = inner;
        }
        element
    }
}

/// A struct type: its entries, with pointers relative to its object.
#[derive(Debug, Clone)]
struct JsonType {
    name: String,
    entries: Vec<JsonEntry>,
}

// ---- Laying a set out -----------------------------------------------------

/// An entry, before it's named.
#[derive(Debug, Clone)]
struct EntrySpec {
    shape: ShapeSpec,
    optional: bool,
    when: Option<WhenSpec>,
    path: PathSpec,
}

impl EntrySpec {
    fn new(shape: ShapeSpec, placing: Placing) -> EntrySpec {
        EntrySpec {
            shape,
            optional: placing.optional,
            when: placing.when,
            path: placing.path,
        }
    }
}

/// Where an entry is read and when, before it's named.
#[derive(Debug, Clone)]
struct Placing {
    optional: bool,
    when: Option<WhenSpec>,
    path: PathSpec,
}

#[derive(Debug, Clone)]
enum ShapeSpec {
    Field(FieldSpec),
    Array {
        element: ElementSpec,
        interval: Option<f64>,
    },
    Struct(Vec<EntrySpec>),
}

#[derive(Debug, Clone)]
enum ElementSpec {
    Scalar(FieldSpec),
    Record(Vec<EntrySpec>),
    /// Arrays of an element: an array of arrays (IR 2.5).
    Array(Box<ElementSpec>),
}

/// How an entry's pointer goes.
#[derive(Debug, Clone, Copy)]
enum PathSpec {
    /// One token: its name.
    Plain,
    /// One token: its name and one of [`ODD`].
    Odd(usize),
    /// Two tokens: its name, inside an object of its own.
    Nested,
    /// Through a container of its own, `<name>_at`, at `token`, then with
    /// `inner` at its name inside what's there.
    Element { token: ElementToken, inner: bool },
}

/// A pointer's token into a container (RFC 6901).
#[derive(Debug, Clone, Copy)]
enum ElementToken {
    /// An index, of one digit or two: an array's element, or an object's
    /// member of that name.
    Index(usize),
    /// An index with a leading zero, `01` or `010`, which is no index:
    /// only an object's member. So are the others.
    LeadingZero(usize),
    /// `-`, past an array's last element.
    Dash,
    /// An index with a sign, `+1`.
    Plus(usize),
    /// An index with a fraction, `1.0`.
    Decimal(usize),
    /// The empty token.
    Empty,
}

/// The token an entry's pointer reads in a container of its own
/// (`<name>_at`), if it goes through one.
fn element_token(tokens: &[String]) -> Option<&str> {
    match tokens {
        [outer, token, ..] if outer.ends_with("_at") => Some(token),
        _ => None,
    }
}

/// The array index a token is (RFC 6901): `0`, or digits without a
/// leading zero.
fn index_of(token: &str) -> Option<usize> {
    let digits = !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit());
    let leading_zero = token.len() > 1 && token.starts_with('0');
    (digits && !leading_zero)
        .then(|| token.parse().ok())
        .flatten()
}

/// Endings a member name may have that a pointer escapes (`/` as `~1`,
/// `~` as `~0`), or that look like an escape (`~1` written as `~01`), or
/// that are text beyond ASCII.
const ODD: [&str; 6] = ["/x", "~x", "~1", "a b", "é", "\u{1F600}"];

/// A packet, before it's laid out.
#[derive(Debug, Clone)]
struct PacketSpec {
    entries: Vec<EntrySpec>,
    timing: TimeFields,
    /// Whether a field reads its kind.
    kind_field: bool,
    /// Whether it shares the packet before's kind and adds a `sub` key.
    nests: bool,
    /// Its composites, the entries holding their members among its own.
    composites: Vec<CompositeSpec>,
    listed: Vec<usize>,
}

fn set() -> BoxedStrategy<JsonSet> {
    set_with(json_time())
}

/// A family's one set, as [`set`] draws it, its time source from `time`.
fn set_with(time: BoxedStrategy<JsonTime>) -> BoxedStrategy<JsonSet> {
    set_of(
        alias(),
        String::new(),
        proptest::bool::weighted(0.3).boxed(),
        time,
        packet_spec,
    )
}

/// A set of a fleet's (`fleet.rs`): the fleet writes its alias and version
/// members, so its own alias is fixed; its params are named
/// `{prefix}j<i>.<entry>`, so sets of one catalog don't share them. With
/// `boot`, its time source is boot time.
pub(in crate::layout) fn fleet_set(prefix: String, boot: bool) -> BoxedStrategy<JsonSet> {
    let time = if boot {
        boot_source().prop_map(JsonTime::Fields).boxed()
    } else {
        json_time()
    };
    set_of(
        Just(Alias::Fixed).boxed(),
        prefix,
        Just(false).boxed(),
        time,
        packet_spec,
    )
}

fn set_of(
    alias: BoxedStrategy<Alias>,
    prefix: String,
    by_metadata: BoxedStrategy<bool>,
    time: BoxedStrategy<JsonTime>,
    packet: fn(BoxedStrategy<TimeFields>) -> BoxedStrategy<PacketSpec>,
) -> BoxedStrategy<JsonSet> {
    (
        (alias, by_metadata),
        time,
        proptest::option::of(select(&[10_i64, -1_000, 1 << 52][..])),
        proptest::bool::weighted(0.25),
    )
        .prop_flat_map(move |((alias, by_metadata), time, numbered, catch_all)| {
            let fields = match &time {
                JsonTime::Fields(source) => time_fields(source),
                JsonTime::Iso8601 => Just(TimeFields::default()).boxed(),
            };
            let correlation = match &time {
                JsonTime::Fields(TimeSource::Boot { clock_unit, .. }) => {
                    correlation_spec(*clock_unit).prop_map(Some).boxed()
                }
                _ => Just(None).boxed(),
            };
            (
                Just((alias, by_metadata)),
                Just(time),
                Just(numbered),
                Just(catch_all),
                vec(packet(fields), 1..=3),
                correlation,
            )
        })
        .prop_map(
            move |((alias, by_metadata), time, numbered, catch_all, packets, correlation)| {
                let mut set = lay_out(
                    &prefix,
                    alias,
                    time,
                    numbered,
                    catch_all,
                    packets,
                    correlation,
                );
                set.by_metadata = by_metadata;
                for packet in &mut set.packets {
                    // `/kind` holds nothing a field could read.
                    packet.kind_field &= !by_metadata;
                }
                set
            },
        )
        .boxed()
}

/// A packet: one to four entries, its time fields, and up to two
/// composites, whose members' entries mix with the rest.
fn packet_spec(fields: BoxedStrategy<TimeFields>) -> BoxedStrategy<PacketSpec> {
    (
        vec(entry_spec(2), 1..=4),
        fields,
        any::<bool>(),
        proptest::bool::weighted(0.4),
        vec(composite::composite_source(), 0..=2),
    )
        .prop_flat_map(|(entries, timing, kind_field, nests, sources)| {
            let total = entries.len() + sources.iter().map(|s| s.items.len()).sum::<usize>();
            let order = Just((0..total).collect::<Vec<usize>>()).prop_shuffle();
            let listed = Just((0..sources.len()).collect::<Vec<usize>>()).prop_shuffle();
            (
                Just((entries, timing, kind_field, nests)),
                Just(sources),
                order,
                listed,
            )
        })
        .prop_map(
            |((entries, timing, kind_field, nests), sources, order, listed)| {
                let (entries, composites) = mix(entries, sources, &order);
                PacketSpec {
                    entries,
                    timing,
                    kind_field,
                    nests,
                    composites,
                    listed,
                }
            },
        )
        .boxed()
}

/// A packet as [`packet_spec`] draws it, some of its arrays given one or
/// two more dimensions, as many picks drawn after it as it has arrays, in
/// the order [`each_array`] visits them.
fn grid_packet_spec(fields: BoxedStrategy<TimeFields>) -> BoxedStrategy<PacketSpec> {
    packet_spec(fields)
        .prop_flat_map(|spec| {
            let mut count = 0;
            let mut counted = spec.clone();
            each_array(&mut counted, &mut |_, _| count += 1);
            // None now and then, mostly one or two.
            let levels = prop_oneof![1 => Just(0_usize), 3 => Just(1), 2 => Just(2)];
            (Just(spec), vec(levels, count))
        })
        .prop_map(|(mut spec, picks)| {
            let mut picks = picks.into_iter();
            each_array(&mut spec, &mut |element, interval| {
                let levels = picks.next().unwrap_or(0);
                if levels > 0 {
                    for _ in 0..levels {
                        *element = ElementSpec::Array(Box::new(element.clone()));
                    }
                    // Its samples aren't one sequence in time.
                    *interval = None;
                }
            });
            spec
        })
        .boxed()
}

/// A packet as [`packet_spec`] draws it, some of its fields and scalar
/// elements given a `time` conversion, as many picks drawn after it as it
/// has fields, in the order [`each_field`] visits them.
fn timed_packet_spec(fields: BoxedStrategy<TimeFields>) -> BoxedStrategy<PacketSpec> {
    packet_spec(fields)
        .prop_flat_map(|spec| {
            let mut count = 0;
            let mut counted = spec.clone();
            each_field(&mut counted, &mut |_| count += 1);
            (Just(spec), vec(time_pick(), count))
        })
        .prop_map(|(mut spec, picks)| {
            let mut picks = picks.into_iter();
            each_field(&mut spec, &mut |field| {
                if let Some(pick) = picks.next() {
                    timed(field, pick, false);
                }
            });
            spec
        })
        .boxed()
}

/// A packet as [`timed_packet_spec`] draws it, some of the selectors its
/// conditions test given a `time` conversion, as many picks drawn after
/// it as it has selectors, in the order [`each_selector`] visits them.
fn time_reference_packet_spec(fields: BoxedStrategy<TimeFields>) -> BoxedStrategy<PacketSpec> {
    timed_packet_spec(fields)
        .prop_flat_map(|spec| {
            let mut count = 0;
            let mut counted = spec.clone();
            each_selector(&mut counted, &mut |_| count += 1);
            (Just(spec), vec(time_pick(), count))
        })
        .prop_map(|(mut spec, picks)| {
            let mut picks = picks.into_iter();
            each_selector(&mut spec, &mut |field| {
                if let Some(pick) = picks.next() {
                    timed(field, pick, false);
                }
            });
            spec
        })
        .boxed()
}

/// A packet as [`packet_spec`] draws it, some of its fields given an
/// `invalid_when`, as many picks drawn after it as it has fields, in the
/// order [`each_entry_field`] visits them.
fn marked_packet_spec(fields: BoxedStrategy<TimeFields>) -> BoxedStrategy<PacketSpec> {
    packet_spec(fields)
        .prop_flat_map(|spec| {
            let mut marks = Vec::new();
            let mut counted = spec.clone();
            each_entry_field(&mut counted, &mut |field| {
                marks.push(mark(&field.kind, true))
            });
            (Just(spec), marks)
        })
        .prop_map(|(mut spec, marks)| {
            let mut marks = marks.into_iter();
            each_entry_field(&mut spec, &mut |field| field.mark = marks.next().flatten());
            spec
        })
        .boxed()
}

/// A packet as [`packet_spec`] draws it, most of its number fields and
/// scalar elements given a `piecewise` conversion, one pick drawn after it
/// for each, in the order [`each_field`] visits them, then the composites'
/// members in theirs.
fn pieced_packet_spec(fields: BoxedStrategy<TimeFields>) -> BoxedStrategy<PacketSpec> {
    fn each(spec: &mut PacketSpec, visit: &mut dyn FnMut(&mut FieldSpec)) {
        each_field(spec, visit);
        let members: Vec<_> = spec
            .composites
            .iter()
            .flat_map(|composite| composite.members.clone())
            .collect();
        for (entry, inside) in members {
            let entry = spec.entries.get_mut(entry);
            if let Some(member) = entry.and_then(|e| composite::member(e, inside)) {
                visit(member);
            }
        }
    }
    packet_spec(fields)
        .prop_flat_map(|spec| {
            let mut picks = Vec::new();
            let mut counted = spec.clone();
            each(&mut counted, &mut |field| picks.push(pieces::pick(field)));
            (Just(spec), picks)
        })
        .prop_map(|(mut spec, picks)| {
            let mut picks = picks.into_iter();
            each(&mut spec, &mut |field| {
                pieces::pieced(field, picks.next().flatten());
            });
            spec
        })
        .boxed()
}

/// A packet as [`packet_spec`] draws it, most of its composites given an
/// `invalid`, and some plain members, drawn after it.
fn listed_packet_spec(fields: BoxedStrategy<TimeFields>) -> BoxedStrategy<PacketSpec> {
    packet_spec(fields)
        .prop_flat_map(|spec| {
            let lists = listings(&spec.composites);
            (Just(spec), lists)
        })
        .prop_map(|(mut spec, lists)| {
            for (composite, listing) in spec.composites.iter_mut().zip(lists) {
                for (entry, inside) in composite.list(listing) {
                    let entry = spec.entries.get_mut(entry);
                    if let Some(member) = entry.and_then(|e| composite::member(e, inside)) {
                        plain(member);
                    }
                }
            }
            spec
        })
        .boxed()
}

/// Each field a packet holds as an entry, in order: in structs and
/// records, at any depth of arrays of arrays, and those that hold a
/// composite's members; not scalar elements.
fn each_entry_field(spec: &mut PacketSpec, visit: &mut dyn FnMut(&mut FieldSpec)) {
    fn walk(entry: &mut EntrySpec, visit: &mut dyn FnMut(&mut FieldSpec)) {
        match &mut entry.shape {
            ShapeSpec::Field(field) => visit(field),
            ShapeSpec::Array { element, .. } => {
                let mut element = element;
                while let ElementSpec::Array(inner) = element {
                    element = inner;
                }
                if let ElementSpec::Record(entries) = element {
                    entries.iter_mut().for_each(|e| walk(e, visit));
                }
            }
            ShapeSpec::Struct(entries) => entries.iter_mut().for_each(|e| walk(e, visit)),
        }
    }
    spec.entries.iter_mut().for_each(|e| walk(e, visit));
}

/// Each selector a packet's conditions test, in order: in structs and
/// records too. One that shares the container's last selector is visited
/// too, though only that one is laid out.
fn each_selector(spec: &mut PacketSpec, visit: &mut dyn FnMut(&mut FieldSpec)) {
    fn walk(entry: &mut EntrySpec, visit: &mut dyn FnMut(&mut FieldSpec)) {
        if let Some(when) = &mut entry.when {
            visit(&mut when.field);
        }
        match &mut entry.shape {
            ShapeSpec::Field(_) => {}
            ShapeSpec::Array { element, .. } => {
                let mut element = element;
                while let ElementSpec::Array(inner) = element {
                    element = inner;
                }
                if let ElementSpec::Record(entries) = element {
                    entries.iter_mut().for_each(|e| walk(e, visit));
                }
            }
            ShapeSpec::Struct(entries) => entries.iter_mut().for_each(|e| walk(e, visit)),
        }
    }
    spec.entries.iter_mut().for_each(|e| walk(e, visit));
}

/// Each field and scalar element a packet holds, in order: in structs,
/// records and arrays of arrays, but not the entries that hold a
/// composite's members, which stay numbers.
fn each_field(spec: &mut PacketSpec, visit: &mut dyn FnMut(&mut FieldSpec)) {
    fn walk(entry: &mut EntrySpec, visit: &mut dyn FnMut(&mut FieldSpec)) {
        match &mut entry.shape {
            ShapeSpec::Field(field) => visit(field),
            ShapeSpec::Array { element, .. } => {
                let mut element = element;
                while let ElementSpec::Array(inner) = element {
                    element = inner;
                }
                match element {
                    ElementSpec::Scalar(field) => visit(field),
                    ElementSpec::Record(entries) => entries.iter_mut().for_each(|e| walk(e, visit)),
                    ElementSpec::Array(_) => {}
                }
            }
            ShapeSpec::Struct(entries) => entries.iter_mut().for_each(|e| walk(e, visit)),
        }
    }
    let held: Vec<usize> = spec
        .composites
        .iter()
        .flat_map(|composite| composite.members.iter().map(|(entry, _)| *entry))
        .collect();
    for (index, entry) in spec.entries.iter_mut().enumerate() {
        if !held.contains(&index) {
            walk(entry, visit);
        }
    }
}

/// Each array's element (and its interval) a packet holds, in order: in
/// structs and records, but not the entries that hold a composite's
/// members.
fn each_array(spec: &mut PacketSpec, visit: &mut dyn FnMut(&mut ElementSpec, &mut Option<f64>)) {
    fn walk(entry: &mut EntrySpec, visit: &mut dyn FnMut(&mut ElementSpec, &mut Option<f64>)) {
        match &mut entry.shape {
            ShapeSpec::Field(_) => {}
            ShapeSpec::Array { element, interval } => {
                if let ElementSpec::Record(entries) = element {
                    entries.iter_mut().for_each(|e| walk(e, visit));
                }
                visit(element, interval);
            }
            ShapeSpec::Struct(entries) => entries.iter_mut().for_each(|e| walk(e, visit)),
        }
    }
    let held: Vec<usize> = spec
        .composites
        .iter()
        .flat_map(|composite| composite.members.iter().map(|(entry, _)| *entry))
        .collect();
    for (index, entry) in spec.entries.iter_mut().enumerate() {
        if !held.contains(&index) {
            walk(entry, visit);
        }
    }
}

impl JsonSet {
    pub(in crate::layout) fn packet_count(&self) -> usize {
        self.packets.len()
    }

    /// Whether a packet of it is a catch-all, which a message no keyed
    /// packet matches is then (§4).
    pub(in crate::layout) fn has_catch_all(&self) -> bool {
        self.packets.iter().any(|packet| packet.keys.is_empty())
    }

    /// Whether packet `index` has keys.
    pub(in crate::layout) fn keyed(&self, index: usize) -> bool {
        self.packets
            .get(index)
            .is_some_and(|packet| !packet.keys.is_empty())
    }

    /// Its boot time source and correlation fields, if it has boot time.
    pub(in crate::layout) fn boot(&self) -> Option<(&TimeSource, &Correlation)> {
        let JsonTime::Fields(source @ TimeSource::Boot { .. }) = &self.time else {
            return None;
        };
        let correlation = self
            .packets
            .iter()
            .find_map(|packet| packet.correlation.as_ref())?;
        Some((source, correlation))
    }
}

impl JsonPacket {
    /// How many elements each array its composites read needs to hold
    /// every member in it, by the array's name.
    fn reads(&self) -> BTreeMap<String, usize> {
        let mut reads: BTreeMap<String, usize> = BTreeMap::new();
        for (name, least) in self.composites.iter().flat_map(CompositeNode::reads) {
            let most = reads.entry(name.to_string()).or_default();
            *most = (*most).max(least);
        }
        reads
    }

    /// What a message holds for its entries ([`fills`]), the members of a
    /// composite with an `invalid` one of its lists, or nearly, now and
    /// then.
    fn fills(&self) -> BoxedStrategy<Vec<Fill>> {
        let drawn = fills(&self.entries, &self.reads());
        if !self.composites.iter().any(CompositeNode::has_lists) {
            return drawn;
        }
        let held: Vec<_> = self.composites.iter().map(CompositeNode::held).collect();
        let (entries, composites) = (self.entries.clone(), self.composites.clone());
        (drawn, held)
            .prop_map(move |(mut fills, held)| {
                for (composite, raws) in composites.iter().zip(held) {
                    for (steps, raw) in composite.steps().zip(raws.into_iter().flatten()) {
                        hold(&entries, &mut fills, steps, raw);
                    }
                }
                fills
            })
            .boxed()
    }
}

/// Puts `raw` at a record path in what a message holds, where it holds a
/// value there.
fn hold(entries: &[JsonEntry], fills: &mut [Fill], steps: &[Step], raw: Raw) {
    let Some((Step::Name(name), rest)) = steps.split_first() else {
        return;
    };
    let found = entries.iter().zip(fills).find(|(e, _)| e.name == *name);
    match found.map(|(entry, fill)| (&entry.node, fill, rest)) {
        Some((_, Fill::Scalar(held), [])) => *held = raw,
        Some((JsonNode::Struct(ty), Fill::Struct(fills), rest)) => {
            hold(&ty.entries, fills, rest, raw);
        }
        Some((
            JsonNode::Array { element, .. },
            Fill::Array(items),
            [Step::Index(i), rest @ ..],
        )) => match (element, items.get_mut(*i)) {
            (JsonElement::Scalar(_), Some(Some(Element::Scalar(held)))) => *held = raw,
            (JsonElement::Record(ty), Some(Some(Element::Record(fills)))) => {
                hold(&ty.entries, fills, rest, raw);
            }
            _ => {}
        },
        _ => {}
    }
}

fn alias() -> BoxedStrategy<Alias> {
    select(&[Alias::Fixed, Alias::Text, Alias::Number][..]).boxed()
}

fn json_time() -> BoxedStrategy<JsonTime> {
    prop_oneof![
        1 => Just(JsonTime::Fields(TimeSource::None)),
        2 => Just(JsonTime::Iso8601),
        2 => (unit(), epoch(), time_scale()).prop_map(|(unit, epoch, scale)| {
            JsonTime::Fields(TimeSource::Elapsed { unit, epoch, scale })
        }),
        1 => (unit(), proptest::option::of(select(&[10_u32, 13, 16][..])))
            .prop_map(|(unit, week_bits)| JsonTime::Fields(TimeSource::Gps { unit, week_bits })),
        2 => boot_source().prop_map(JsonTime::Fields),
    ]
    .boxed()
}

/// An entry of a packet or struct type: a field mostly, an array, or a
/// struct while `depth` allows another level; optional now and then, or
/// under a condition (§5.4), at any pointer [`placing`] draws.
fn entry_spec(depth: u32) -> BoxedStrategy<EntrySpec> {
    let field = json_field_spec().prop_map(ShapeSpec::Field).boxed();
    let array = (
        element_spec(depth),
        proptest::option::weighted(0.4, interval()),
    )
        .prop_map(|(element, interval)| ShapeSpec::Array { element, interval })
        .boxed();
    let mut shapes = vec![(6, field), (3, array)];
    if depth > 0 {
        let record = vec(entry_spec(depth - 1), 1..=3)
            .prop_map(ShapeSpec::Struct)
            .boxed();
        shapes.push((2, record));
    }
    (Union::new_weighted(shapes), placing(0.25, 0.2))
        .prop_map(|(shape, placing)| EntrySpec::new(shape, placing))
        .boxed()
}

/// Where an entry is and when: optional a share `optional` of the time,
/// or under a condition (§5.4) a share `when`, never both, at a pointer of
/// one or two tokens, or through a container of its own.
fn placing(optional: f64, when: f64) -> BoxedStrategy<Placing> {
    let n = prop_oneof![3 => 0..3_usize, 1 => 10..13_usize].boxed();
    let token = prop_oneof![
        4 => n.clone().prop_map(ElementToken::Index),
        1 => n.clone().prop_map(ElementToken::LeadingZero),
        1 => Just(ElementToken::Dash),
        1 => n.clone().prop_map(ElementToken::Plus),
        1 => n.prop_map(ElementToken::Decimal),
        1 => Just(ElementToken::Empty),
    ];
    let path = prop_oneof![
        5 => Just(PathSpec::Plain),
        2 => (0..ODD.len()).prop_map(PathSpec::Odd),
        2 => Just(PathSpec::Nested),
        2 => (token, any::<bool>()).prop_map(|(token, inner)| PathSpec::Element { token, inner }),
    ];
    (
        proptest::bool::weighted(optional),
        proptest::option::weighted(when, when_spec()),
        path,
    )
        .prop_map(|(optional, when, path)| Placing {
            optional: optional && when.is_none(),
            when,
            path,
        })
        .boxed()
}

fn element_spec(depth: u32) -> BoxedStrategy<ElementSpec> {
    let scalar = json_field_spec().prop_map(ElementSpec::Scalar);
    if depth == 0 {
        return scalar.boxed();
    }
    prop_oneof![
        2 => scalar,
        1 => vec(entry_spec(depth - 1), 1..=3).prop_map(ElementSpec::Record),
    ]
    .boxed()
}

/// A JSON field: any type JSON gives (§5.3), with any meaning and
/// sentinels a field of it can have, mapped most of the time.
fn json_field_spec() -> BoxedStrategy<FieldSpec> {
    let kinds = prop_oneof![
        3 => Just(Kind::Uint(64)),
        3 => Just(Kind::Int(64, Form::TwosComplement)),
        2 => Just(Kind::Float(64)),
        1 => Just(Kind::Bool),
        2 => Just(TEXT),
    ];
    (kinds, proptest::bool::weighted(0.85))
        .prop_flat_map(|(kind, mapped)| {
            (
                json_meaning(&kind),
                json_sentinels(&kind),
                Just(kind),
                Just(mapped),
            )
        })
        .prop_map(|(meaning, invalid, kind, mapped)| FieldSpec {
            kind,
            meaning,
            invalid,
            flip: false,
            mapped,
            length_meaning: Box::new(Meaning::U64),
            mark: None,
            length_mark: None,
        })
        .boxed()
}

/// A JSON field's meaning: as a binary field of its kind has, and for a
/// string, states named by any text too.
fn json_meaning(kind: &Kind) -> BoxedStrategy<Meaning> {
    match kind {
        Kind::Text { .. } => prop_oneof![
            Just(Meaning::Str),
            btree_set(json_text(1), 1..=3)
                .prop_map(|names| Meaning::TextState(names.into_iter().collect())),
        ]
        .boxed(),
        _ => meaning(kind),
    }
}

/// A JSON field's sentinels: as a binary field of its kind has, and for a
/// string, any text, the empty string too.
fn json_sentinels(kind: &Kind) -> BoxedStrategy<Vec<Sentinel>> {
    match kind {
        Kind::Text { .. } => btree_set(json_text(0).prop_map(Sentinel::Text), 0..=2)
            .prop_map(|set| set.into_iter().collect())
            .boxed(),
        _ => sentinels(kind),
    }
}

/// Text of at least `least` pieces, as a string state or sentinel holds
/// it: letters, digits, spaces and punctuation, what JSON escapes, text
/// beyond ASCII and the BMP, and `é` both composed and not, which are
/// different text: a raw string compares exactly, with no normalization.
fn json_text(least: usize) -> BoxedStrategy<String> {
    const PIECES: [&str; 14] = [
        "a",
        "Z",
        "7",
        " ",
        "-",
        "\"",
        "\\",
        "/",
        "\n",
        "\t",
        "\u{1}",
        "\u{e9}",
        "e\u{301}",
        "\u{1f600}",
    ];
    vec(select(&PIECES[..]), least..=4)
        .prop_map(|pieces| pieces.concat())
        .boxed()
}

/// How a set's entries, params and struct types are named, and its types
/// so far.
struct Names {
    packet: String,
    params: String,
    types: Vec<JsonType>,
}

/// The set: packet `i` named `J<i>`, its params `{prefix}j<i>.<entry>`. Each
/// keyed packet's `kind` is `K<i>`, or the integer `base + i` if
/// `numbered` with a base (10, −1000 or 2^52, so negative and wide kinds
/// too); one that nests shares the packet before's kind (when that one has
/// only it) and adds `sub`, the integer `i`, so it's the more specific of
/// the two (§4). With `catch_all` the first packet has no keys. Composite
/// `k` of packet `i` maps to `{prefix}j<i>.c<k>`. A boot set's correlation
/// packet comes last, keyed by its own name.
fn lay_out(
    prefix: &str,
    alias: Alias,
    time: JsonTime,
    numbered: Option<i64>,
    catch_all: bool,
    specs: Vec<PacketSpec>,
    correlation: Option<Correlation>,
) -> JsonSet {
    let mut packets: Vec<JsonPacket> = Vec::new();
    let mut types = Vec::new();
    for (index, spec) in specs.into_iter().enumerate() {
        let PacketSpec {
            entries,
            timing,
            kind_field,
            nests,
            composites,
            listed,
        } = spec;
        let name = format!("J{index}");
        let params = format!("{prefix}j{index}");
        let mut names = Names {
            packet: name.clone(),
            params: params.clone(),
            types: Vec::new(),
        };
        let entries = lay_out_entries(entries, &params, &mut names);
        types.append(&mut names.types);
        let composites = composites
            .into_iter()
            .enumerate()
            .filter_map(|(k, spec)| composite::resolve(spec, format!("{params}.c{k}"), &entries))
            .collect();
        let previous = packets.last().filter(|packet| packet.keys.len() == 1);
        let keys = match previous {
            _ if catch_all && index == 0 => Vec::new(),
            Some(previous) if nests => {
                let sub = i64::try_from(index).unwrap_or(0);
                vec![previous.keys[0].clone(), ("sub".to_string(), Key::Int(sub))]
            }
            _ => match numbered {
                Some(base) => vec![("kind".to_string(), Key::Int(base + index as i64))],
                None => vec![("kind".to_string(), Key::Text(format!("K{index}")))],
            },
        };
        packets.push(JsonPacket {
            name,
            kind_field: kind_field && !keys.is_empty(),
            keys,
            entries,
            timing,
            composites,
            listed,
            correlation: None,
        });
    }
    if let Some(correlation) = correlation {
        packets.push(JsonPacket {
            name: CORRELATION_PACKET.to_string(),
            keys: vec![(
                "kind".to_string(),
                Key::Text(CORRELATION_PACKET.to_string()),
            )],
            kind_field: false,
            entries: Vec::new(),
            timing: TimeFields::default(),
            composites: Vec::new(),
            listed: Vec::new(),
            correlation: Some(correlation),
        });
    }
    JsonSet {
        alias,
        by_metadata: false,
        keys_elsewhere: false,
        time,
        packets,
        types,
    }
}

/// A container's entries, named `f0`, `f1` and on, each conditional one
/// after its selector (`<entry>_sel`), or the container's last selector or
/// flag of its kind where it shares that; a marked field's flag
/// (`<entry>_flag`) right before it, or the last selector or flag it
/// shares, or right after it. Selectors and flags are always there.
fn lay_out_entries(specs: Vec<EntrySpec>, params: &str, names: &mut Names) -> Vec<JsonEntry> {
    let mut entries: Vec<JsonEntry> = Vec::new();
    let mut selectors: Vec<(String, Selector)> = Vec::new();
    // The container's last selector or flag of this kind, if `share`;
    // else a new one named `field`, placed next.
    let mut selector = |entries: &mut Vec<JsonEntry>,
                        field: String,
                        kind: Selector,
                        spec: FieldSpec,
                        share: bool| {
        let shared = selectors
            .last()
            .filter(|(_, last)| share && *last == kind)
            .map(|(name, _)| name.clone());
        if let Some(shared) = shared {
            return shared;
        }
        entries.push(always_there(&field, spec, params));
        selectors.push((field.clone(), kind));
        field
    };
    for (position, spec) in specs.into_iter().enumerate() {
        let name = format!("f{position}");
        let when = spec.when.map(|when| Condition {
            field: selector(
                &mut entries,
                format!("{name}_sel"),
                when.selector,
                when.field,
                when.share,
            ),
            test: when.test,
        });
        let mut shape = spec.shape;
        let mark = match &mut shape {
            ShapeSpec::Field(field) => field.mark.take(),
            _ => None,
        };
        let mut after = None;
        let invalid_when = mark.map(|mark| {
            let Mark { flag, test } = *mark;
            let field = match flag {
                Flag::Itself => name.clone(),
                Flag::Before {
                    selector: kind,
                    field,
                    share,
                } => selector(&mut entries, format!("{name}_flag"), kind, field, share),
                Flag::After {
                    selector: kind,
                    field,
                } => {
                    after = Some((kind, field));
                    format!("{name}_flag")
                }
            };
            Condition { field, test }
        });
        let mut node = lay_out_node(shape, &name, params, names);
        if let JsonNode::Field(field) = &mut node {
            field.invalid_when = invalid_when.map(Box::new);
        }
        entries.push(JsonEntry {
            tokens: tokens(&name, spec.path),
            name: name.clone(),
            optional: spec.optional,
            when,
            node,
        });
        if let Some((kind, field)) = after {
            selector(&mut entries, format!("{name}_flag"), kind, field, false);
        }
    }
    entries
}

/// A selector or flag: a field read at its name, never optional or
/// conditional.
fn always_there(name: &str, spec: FieldSpec, params: &str) -> JsonEntry {
    JsonEntry {
        name: name.to_string(),
        tokens: vec![name.to_string()],
        optional: false,
        when: None,
        node: JsonNode::Field(placed(name, spec, params)),
    }
}

fn lay_out_node(shape: ShapeSpec, name: &str, params: &str, names: &mut Names) -> JsonNode {
    match shape {
        ShapeSpec::Field(spec) => JsonNode::Field(placed(name, spec, params)),
        ShapeSpec::Array { element, interval } => {
            let element = json_element(element, name, params, names);
            let mapped =
                matches!(element.innermost(), JsonElement::Scalar(field) if field.param.is_some());
            JsonNode::Array {
                element,
                interval: interval.filter(|_| mapped),
            }
        }
        ShapeSpec::Struct(specs) => JsonNode::Struct(struct_type(specs, names)),
    }
}

/// An array's element, laid out: an inner array's, at any depth.
fn json_element(spec: ElementSpec, name: &str, params: &str, names: &mut Names) -> JsonElement {
    match spec {
        ElementSpec::Scalar(spec) => JsonElement::Scalar(placed(name, spec, params)),
        ElementSpec::Record(specs) => JsonElement::Record(struct_type(specs, names)),
        ElementSpec::Array(inner) => {
            JsonElement::Array(Box::new(json_element(*inner, name, params, names)))
        }
    }
}

fn placed(name: &str, spec: FieldSpec, params: &str) -> Placed {
    Placed {
        name: name.to_string(),
        param: spec.mapped.then(|| format!("{params}.{name}")),
        kind: spec.kind,
        meaning: spec.meaning,
        invalid: spec.invalid,
        little: false,
        explicit: false,
        invalid_when: None,
    }
}

/// A struct type, named after its packet (`J0_t1`), its params after the
/// packet's (`j0.t1`), kept for the set.
fn struct_type(specs: Vec<EntrySpec>, names: &mut Names) -> JsonType {
    let index = names.types.len();
    let name = format!("{}_t{index}", names.packet);
    names.types.push(JsonType {
        name: name.clone(),
        entries: Vec::new(),
    });
    let params = format!("{}.t{index}", names.params);
    let entries = lay_out_entries(specs, &params, names);
    let ty = JsonType { name, entries };
    names.types[index] = ty.clone();
    ty
}

fn tokens(name: &str, path: PathSpec) -> Vec<String> {
    match path {
        PathSpec::Plain => vec![name.to_string()],
        PathSpec::Odd(k) => vec![format!("{name}{}", ODD[k % ODD.len()])],
        PathSpec::Nested => vec![format!("{name}_in"), name.to_string()],
        PathSpec::Element { token, inner } => {
            let token = match token {
                ElementToken::Index(n) => n.to_string(),
                ElementToken::LeadingZero(n) => format!("0{n}"),
                ElementToken::Dash => "-".to_string(),
                ElementToken::Plus(n) => format!("+{n}"),
                ElementToken::Decimal(n) => format!("{n}.0"),
                ElementToken::Empty => String::new(),
            };
            let mut tokens = vec![format!("{name}_at"), token];
            if inner {
                tokens.push(name.to_string());
            }
            tokens
        }
    }
}

/// A pointer to `tokens` (RFC 6901): `~` written `~0` before `/` is
/// written `~1`.
fn pointer(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|token| format!("/{}", token.replace('~', "~0").replace('/', "~1")))
        .collect()
}

// ---- As IR JSON -------------------------------------------------------------

fn assemble(set: &JsonSet, messages: Vec<Message>) -> Telemetry {
    let params: Map<String, Value> = set_params(set).into_iter().collect();
    let alias = match set.alias {
        Alias::Fixed => json!({ "kind": "fixed", "value": "A1" }),
        Alias::Text | Alias::Number => json!({ "kind": "path", "pointer": "/sat" }),
    };
    let mut family = json!({ "name": "fam", "encoding": "json", "alias": alias });
    if set.by_metadata {
        family["metadata"] = json!(["kind"]);
    }
    let sets = json!([set_json(set, "fam_v1", "fam")]);
    let bundle = json!({
        "mdl_version": crate::version_for(&sets),
        "catalog": { "params": params },
        "families": [family],
        "sets": sets
    });
    let native_id = match set.alias {
        Alias::Number => "17",
        Alias::Fixed | Alias::Text => "A1",
    };
    Telemetry {
        bundle,
        family: "fam".into(),
        set: "fam_v1".into(),
        native_id: native_id.into(),
        messages,
    }
}

/// The params `set`'s entries and composites map to, for the catalog.
pub(in crate::layout) fn set_params(set: &JsonSet) -> Vec<(String, Value)> {
    let mut params = Vec::new();
    for packet in &set.packets {
        params_of(&packet.entries, &mut params);
        params.extend(packet.composites.iter().map(CompositeNode::param_json));
    }
    params
}

/// `set` as IR JSON, named `name`, of family `family`: its packets, time
/// and struct types.
pub(in crate::layout) fn set_json(set: &JsonSet, name: &str, family: &str) -> Value {
    let packets: Vec<Value> = set
        .packets
        .iter()
        .map(|packet| packet_json(set, packet))
        .collect();
    let mut set_json = json!({ "name": name, "family": family, "packets": packets });
    match &set.time {
        JsonTime::Fields(source) => {
            if let Some(time) = time_json(source, 0) {
                set_json["time"] = time;
            }
        }
        JsonTime::Iso8601 => set_json["time"] = json!({ "kind": "iso8601", "pointer": "/t" }),
    }
    if !set.types.is_empty() {
        let types: Map<String, Value> = set
            .types
            .iter()
            .map(|ty| {
                let entries: Vec<Value> = ty.entries.iter().map(entry_json).collect();
                (ty.name.clone(), json!({ "entries": entries }))
            })
            .collect();
        set_json["types"] = Value::Object(types);
    }
    set_json
}

fn packet_json(set: &JsonSet, packet: &JsonPacket) -> Value {
    let mut entries = Vec::new();
    if let (JsonTime::Fields(source), Some(count)) = (&set.time, packet.timing.count) {
        entries.extend(time_entries(source, count, &packet.timing));
    }
    if let (true, Some((_, key))) = (packet.kind_field, packet.keys.first()) {
        let ty = match key {
            Key::Text(_) => "string",
            Key::Int(_) => "int",
        };
        entries.push(json!({ "kind": "field", "name": "kind", "type": ty, "pointer": "/kind" }));
    }
    if let (Some(correlation), JsonTime::Fields(source)) = (&packet.correlation, &set.time) {
        let fields = clock_fields(correlation, source);
        for (mut field, pointer) in fields.into_iter().zip(["/clock", "/boot"]) {
            field["pointer"] = json!(pointer);
            entries.push(field);
        }
    }
    entries.extend(packet.entries.iter().map(entry_json));
    let mut json = json!({ "name": packet.name, "entries": entries });
    if !packet.keys.is_empty() {
        let identify: Map<String, Value> = packet
            .keys
            .iter()
            .map(|(name, key)| {
                let value = match key {
                    Key::Text(text) => json!(text),
                    Key::Int(n) => json!(n),
                };
                // A metadata key is its name, a member's its pointer.
                if set.by_metadata && name == "kind" {
                    (name.clone(), value)
                } else {
                    (format!("/{name}"), value)
                }
            })
            .collect();
        json["identify"] = Value::Object(identify);
    }
    if packet.timing.count.is_some() {
        json["time_field"] = json!("t");
    }
    let composites: Vec<Value> = packet
        .listed
        .iter()
        .filter_map(|&k| packet.composites.get(k))
        .map(CompositeNode::json)
        .collect();
    if !composites.is_empty() {
        json["composites"] = json!(composites);
    }
    json
}

/// A packet's time fields as IR JSON: a GPS week, then the count, each
/// restating the unit its source counts it in where `units` says so.
fn time_entries(source: &TimeSource, count: Count, timing: &TimeFields) -> Vec<Value> {
    let mut entries = Vec::new();
    let unit = match source {
        TimeSource::Elapsed { unit, .. }
        | TimeSource::Gps { unit, .. }
        | TimeSource::Boot { unit, .. } => unit.name(),
        _ => "s",
    };
    if matches!(source, TimeSource::Gps { .. }) {
        let mut week =
            json!({ "kind": "field", "name": "week", "type": "uint", "pointer": "/week" });
        if !timing.week_invalid.is_empty() {
            week["invalid"] = json!(timing.week_invalid);
        }
        if timing.units {
            week["unit"] = json!("wk");
        }
        entries.push(week);
    }
    let ty = match count {
        Count::Uint(_) => "uint",
        Count::Int(_) => "int",
        Count::Float(_) => "float",
    };
    let mut t = json!({ "kind": "field", "name": "t", "type": ty, "pointer": "/t" });
    if !timing.count_invalid.is_empty() {
        let invalid: Vec<Value> = timing
            .count_invalid
            .iter()
            .map(|n| super::integer_json(*n))
            .collect();
        t["invalid"] = json!(invalid);
    }
    if timing.units {
        t["unit"] = json!(unit);
    }
    entries.push(t);
    entries
}

fn entry_json(entry: &JsonEntry) -> Value {
    let scalar = |field: &Placed, kind: &str| {
        let mut json = Map::new();
        json.insert("kind".into(), json!(kind));
        json.insert("type".into(), json!(type_name(&field.kind)));
        meaning_json(field, &mut json);
        json
    };
    let mut json = match &entry.node {
        JsonNode::Field(field) => {
            let mut json = scalar(field, "field");
            json.insert("name".into(), json!(entry.name));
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
        JsonNode::Array { element, interval } => {
            fn element_json(
                element: &JsonElement,
                scalar: &dyn Fn(&Placed, &str) -> Map<String, Value>,
            ) -> Value {
                match element {
                    JsonElement::Scalar(element) => Value::Object(scalar(element, "scalar")),
                    JsonElement::Record(ty) => json!({ "kind": "struct", "name": ty.name }),
                    JsonElement::Array(inner) => {
                        json!({ "kind": "array", "element": element_json(inner, scalar) })
                    }
                }
            }
            let mut json = json!({ "kind": "array", "name": entry.name,
                                   "element": element_json(element, &scalar) });
            if let JsonElement::Scalar(Placed {
                param: Some(param), ..
            }) = element.innermost()
            {
                json["canonical"] = json!(param);
            }
            if let Some(interval) = interval {
                json["sample_interval_ms"] = json!(interval);
            }
            json
        }
        JsonNode::Struct(ty) => {
            json!({ "kind": "struct", "name": entry.name, "struct": ty.name })
        }
    };
    json["pointer"] = json!(pointer(&entry.tokens));
    if entry.optional {
        json["optional"] = json!(true);
    }
    if let Some(when) = &entry.when {
        json["when"] = condition_json(&when.field, &when.test);
    }
    json
}

fn params_of(entries: &[JsonEntry], params: &mut Vec<(String, Value)>) {
    let mut add = |field: &Placed| {
        if let Some(param) = &field.param {
            params.push((param.clone(), param_json(&field.meaning)));
        }
    };
    let mut inner = Vec::new();
    for entry in entries {
        match &entry.node {
            JsonNode::Field(field) => add(field),
            JsonNode::Array { element, .. } => match element.innermost() {
                JsonElement::Scalar(element) => add(element),
                JsonElement::Record(ty) => inner.push(&ty.entries),
                JsonElement::Array(_) => {}
            },
            JsonNode::Struct(ty) => inner.push(&ty.entries),
        }
    }
    for entries in inner {
        params_of(entries, params);
    }
}

// ---- Messages -----------------------------------------------------------

/// What a message holds for an entry.
#[derive(Debug, Clone)]
enum Fill {
    Scalar(Raw),
    /// An array's elements, `None` for a `null` one.
    Array(Vec<Option<Element>>),
    Struct(Vec<Fill>),
    /// An optional entry with nothing at its pointer, or `null` there.
    Absent {
        null: bool,
    },
    /// A conditional entry whose condition fails, with what its pointer
    /// finds, if anything: decoding doesn't read it.
    Skipped(Option<Doc>),
}

#[derive(Debug, Clone)]
enum Element {
    Scalar(Raw),
    Record(Vec<Fill>),
    /// An inner array's elements, `None` for a `null` one.
    Array(Vec<Option<Element>>),
}

/// What `/t` holds for an `iso8601` source.
#[derive(Debug, Clone)]
enum Stamp {
    Text(String),
    Number(i64),
    Missing,
}

/// What a JSON message holds before it's written.
#[derive(Debug, Clone)]
struct JsonDraft {
    /// The packet's time fields: its count and GPS week, where it has
    /// them.
    count: Option<Raw>,
    week: u16,
    /// For an `iso8601` source: what `/t` holds, and the event time it
    /// gives.
    stamp: Option<(Stamp, EventTime)>,
    /// A correlation packet's clock and boot values.
    clocks: Option<(u64, u64)>,
    /// Whether a message of a packet with one key carries a `sub` no
    /// packet has, or one that can't be read (§4).
    stray: bool,
    fills: Vec<Fill>,
    received: i128,
    /// The seed of its spellings ([`Spell`]).
    seed: u64,
}

/// The `sub` a message carries that no packet has.
const STRAY: i128 = 1000;

fn message(set: JsonSet, index: usize) -> BoxedStrategy<Message> {
    draft(&set, index)
        .prop_map(move |draft| pack(&set, index, &draft))
        .boxed()
}

fn draft(set: &JsonSet, index: usize) -> BoxedStrategy<JsonDraft> {
    let set = set.clone();
    received()
        .prop_flat_map(move |ground| draft_parts(&set, index, ground))
        .prop_map(into_draft)
        .boxed()
}

/// A message of packet `index` drafted at the ground time `ground`.
fn draft_at(set: &JsonSet, index: usize, ground: i128) -> BoxedStrategy<JsonDraft> {
    draft_parts(set, index, ground).prop_map(into_draft).boxed()
}

/// What a draft is drawn as: its ground time, count, GPS week, stamp,
/// correlation clocks, fills, whether it carries a stray `sub`, and its
/// spellings' seed.
type DraftParts = (
    i128,
    Option<Raw>,
    u16,
    Option<(Stamp, EventTime)>,
    Option<(u64, u64)>,
    Vec<Fill>,
    bool,
    u64,
);

/// The parts of a draft of packet `index` at the ground time `ground`.
/// [`draft`] and [`draft_at`] draw them the same way, so a draft's ground
/// time coming from the fleet changes nothing else about it.
fn draft_parts(set: &JsonSet, index: usize, ground: i128) -> BoxedStrategy<DraftParts> {
    let packet = &set.packets[index];
    let count = match (&set.time, packet.timing.count) {
        (JsonTime::Fields(source), Some(count)) => {
            count_draw(source, count, &packet.timing.count_invalid)
                .prop_map(Some)
                .boxed()
        }
        _ => Just(None).boxed(),
    };
    let week = match &set.time {
        JsonTime::Fields(source @ TimeSource::Gps { .. }) => {
            week_draw(source, ground, &packet.timing.week_invalid)
        }
        _ => Just(0).boxed(),
    };
    let stamp = match &set.time {
        JsonTime::Iso8601 => stamp(ground).prop_map(Some).boxed(),
        JsonTime::Fields(_) => Just(None).boxed(),
    };
    let clocks = match (&set.time, &packet.correlation) {
        (JsonTime::Fields(source), Some(correlation)) => correlation_values(source, correlation)
            .prop_map(Some)
            .boxed(),
        _ => Just(None).boxed(),
    };
    (
        Just(ground),
        count,
        week,
        stamp,
        clocks,
        packet.fills(),
        any::<bool>(),
        any::<u64>(),
    )
        .boxed()
}

fn into_draft((received, count, week, stamp, clocks, fills, stray, seed): DraftParts) -> JsonDraft {
    JsonDraft {
        count,
        week,
        stamp,
        clocks,
        stray,
        fills,
        received,
        seed,
    }
}

/// A count field's value: as the binary oracle draws one, a sentinel now
/// and then, and finite, as JSON has no NaN or infinity (±1e300 is as far
/// past year 9999).
fn count_draw(source: &TimeSource, count: Count, invalid: &[i128]) -> BoxedStrategy<Raw> {
    let value = count_value(source, count).prop_map(|raw| match raw {
        Raw::Float(x) if !x.is_finite() => Raw::Float(if x < 0.0 { -1e300 } else { 1e300 }),
        raw => raw,
    });
    if invalid.is_empty() {
        return value.boxed();
    }
    let sentinels: Vec<Raw> = invalid
        .iter()
        .map(|n| match count {
            Count::Uint(_) => Raw::Uint(u64::try_from(*n).unwrap_or(0)),
            Count::Int(_) => Raw::Int(i64::try_from(*n).unwrap_or(0)),
            Count::Float(_) => Raw::Float(*n as f64),
        })
        .collect();
    prop_oneof![4 => value, 1 => select(sentinels)].boxed()
}

fn week_draw(source: &TimeSource, ground: i128, invalid: &[u64]) -> BoxedStrategy<u16> {
    if invalid.is_empty() {
        return week_value(source, ground);
    }
    let sentinels: Vec<u16> = invalid
        .iter()
        .map(|n| u16::try_from(*n).unwrap_or(0))
        .collect();
    prop_oneof![4 => week_value(source, ground), 1 => select(sentinels)].boxed()
}

/// What `/t` holds for an `iso8601` source, and the event time it gives
/// (§8): an RFC 3339 instant near the ground time or near the ends of
/// years 0001 to 9999, written any way §8 allows, one early in year 0001
/// written at −23:59 so its date is in year 0000; now and then text that
/// isn't one, a number, or nothing.
fn stamp(ground: i128) -> BoxedStrategy<(Stamp, EventTime)> {
    let day = 86_400 * SECOND;
    let first = label((1, 1, 1), (0, 0, 0), 0);
    let last = label((9999, 12, 31), (23, 59, 59), SECOND - 1);
    let instants = prop_oneof![
        6 => ground - 400 * day..ground + 400 * day,
        1 => first - day..first + day,
        1 => last - day..last + day,
    ];
    let written = (instants, rfc3339_form())
        .prop_filter_map("a local year four digits write", |(unix, form)| {
            rfc3339(unix, &form)
        })
        .prop_map(|(text, read)| (Stamp::Text(text), instant(Some(read), Scale::Utc)));
    // The range check is on the instant, not the date written (§8).
    let year_zero = (first..first + day / 2, rfc3339_form())
        .prop_filter_map("a local year four digits write", |(unix, form)| {
            rfc3339(
                unix,
                &Rfc3339 {
                    offset: -1439,
                    ..form
                },
            )
        })
        .prop_map(|(text, read)| (Stamp::Text(text), instant(Some(read), Scale::Utc)));
    let botched =
        select(&BOTCHED[..]).prop_map(|text| (Stamp::Text(text.to_string()), EventTime::Invalid));
    let other = prop_oneof![
        Just(Stamp::Missing),
        any::<i32>().prop_map(|n| Stamp::Number(i64::from(n))),
    ]
    .prop_map(|stamp| (stamp, EventTime::Invalid));
    prop_oneof![8 => written, 1 => year_zero, 1 => botched, 1 => other].boxed()
}

/// Text near an RFC 3339 instant that isn't one (§8).
const BOTCHED: [&str; 16] = [
    // No offset.
    "2026-06-01T12:34:56",
    // A month, a day, an hour, a minute or a second out of range.
    "2026-13-01T12:34:56Z",
    "2026-06-31T12:34:56Z",
    "2026-02-29T12:34:56Z",
    "2026-06-01T24:00:00Z",
    "2026-06-01T12:60:00Z",
    "2026-06-01T12:34:61Z",
    // An offset of 24 hours, of 60 minutes, or without its colon.
    "2026-06-01T12:34:56+24:00",
    "2026-06-01T12:34:56+05:60",
    "2026-06-01T12:34:56+0500",
    // A short year, or no seconds.
    "26-06-01T12:34:56Z",
    "2026-06-01T12:34Z",
    // A comma before the fraction, or no digits after the point.
    "2026-06-01T12:34:56,5Z",
    "2026-06-01T12:34:56.Z",
    // A separator §8 doesn't name, and a stray space.
    "2026-06-01x12:34:56Z",
    "2026-06-01T12:34:56Z ",
];

/// What's drawn for an entry before conditions are worked out: its value,
/// whether an optional one is absent (`null` there, or not), and what a
/// skipped one's pointer finds.
#[derive(Debug, Clone)]
struct Drawn {
    fill: Fill,
    absent: Option<bool>,
    junk: Option<Doc>,
}

/// What a message holds for a container's entries: each one's value, an
/// optional one absent now and then (nothing at its pointer, or `null`),
/// and a conditional one skipped where its selector's value fails the
/// condition, with what its pointer finds half the time. An array that
/// composites read is long enough for them as `reads` says ([`fill`]).
fn fills(entries: &[JsonEntry], reads: &BTreeMap<String, usize>) -> BoxedStrategy<Vec<Fill>> {
    let selected = selector_values(entries);
    let drawn: Vec<BoxedStrategy<Drawn>> = entries
        .iter()
        .map(|entry| {
            let absent = if entry.optional {
                prop_oneof![6 => Just(None), 1 => Just(Some(false)), 1 => Just(Some(true))].boxed()
            } else {
                Just(None).boxed()
            };
            let junk = if entry.when.is_some() {
                proptest::option::weighted(0.5, junk()).boxed()
            } else {
                Just(None).boxed()
            };
            (fill(entry, &selected, reads), absent, junk)
                .prop_map(|(fill, absent, junk)| Drawn { fill, absent, junk })
                .boxed()
        })
        .collect();
    let entries = entries.to_vec();
    drawn
        .prop_map(move |drawn| {
            let mut record: Vec<(String, Raw)> = Vec::new();
            let mut fills = Vec::new();
            for (entry, Drawn { fill, absent, junk }) in entries.iter().zip(drawn) {
                if entry.when.as_ref().is_some_and(|when| !when.holds(&record)) {
                    fills.push(Fill::Skipped(junk));
                    continue;
                }
                let fill = match absent {
                    Some(null) => Fill::Absent { null },
                    None => fill,
                };
                if let Fill::Scalar(raw) = &fill {
                    record.push((entry.name.clone(), raw.clone()));
                }
                fills.push(fill);
            }
            fills
        })
        .boxed()
}

/// What a message holds for `entry`. An array composites read holds every
/// element they read most of the time, by `reads`, and `null` among them
/// less often than other arrays; now and then it ends before one (§7.4).
fn fill(
    entry: &JsonEntry,
    selected: &BTreeMap<String, Vec<Raw>>,
    reads: &BTreeMap<String, usize>,
) -> BoxedStrategy<Fill> {
    match &entry.node {
        JsonNode::Field(field) => {
            let values = match selected.get(&field.name) {
                Some(leaned) => {
                    prop_oneof![3 => select(leaned.clone()), 1 => json_raw(field)].boxed()
                }
                None => json_raw(field),
            };
            values.prop_map(Fill::Scalar).boxed()
        }
        JsonNode::Array { element, .. } => {
            let element = element_fill(element);
            let items = match reads.get(&entry.name) {
                Some(&least) => {
                    let element = proptest::option::weighted(0.95, element);
                    prop_oneof![
                        5 => vec(element.clone(), least..=least.max(MOST_ELEMENTS)),
                        1 => vec(element, 0..least),
                    ]
                    .boxed()
                }
                None => vec(proptest::option::weighted(0.85, element), 0..=MOST_ELEMENTS).boxed(),
            };
            items.prop_map(Fill::Array).boxed()
        }
        JsonNode::Struct(ty) => fills(&ty.entries, &BTreeMap::new())
            .prop_map(Fill::Struct)
            .boxed(),
    }
}

/// What a message holds for an array's element: an inner array's elements,
/// as many as the document makes them, `null` now and then.
fn element_fill(element: &JsonElement) -> BoxedStrategy<Element> {
    match element {
        JsonElement::Scalar(element) => json_raw(element).prop_map(Element::Scalar).boxed(),
        JsonElement::Record(ty) => fills(&ty.entries, &BTreeMap::new())
            .prop_map(Element::Record)
            .boxed(),
        JsonElement::Array(inner) => vec(
            proptest::option::weighted(0.85, element_fill(inner)),
            0..=MOST_INNER,
        )
        .prop_map(Element::Array)
        .boxed(),
    }
}

/// A raw value for a JSON field: as a binary field of its kind holds, but
/// finite, as JSON has no NaN or infinity.
fn json_raw(field: &Placed) -> BoxedStrategy<Raw> {
    raw_value(field)
        .prop_map(|raw| match raw {
            Raw::Float(x) if x.is_nan() => Raw::Float(0.0),
            Raw::Float(x) if x.is_infinite() => {
                Raw::Float(if x > 0.0 { f64::MAX } else { f64::MIN })
            }
            raw => raw,
        })
        .boxed()
}

/// Any small JSON value: what a skipped entry's pointer may find.
fn junk() -> BoxedStrategy<Doc> {
    prop_oneof![
        Just(Doc::Null),
        any::<bool>().prop_map(Doc::Bool),
        any::<i64>().prop_map(|n| Doc::Int(i128::from(n))),
        vec(select(&['q', 'r', 's'][..]), 0..=3)
            .prop_map(|chars| Doc::Str(chars.into_iter().collect())),
        Just(Doc::Array(Vec::new())),
        Just(Doc::Object(Vec::new())),
    ]
    .boxed()
}

/// The values each selector and flag field of a container leans on, for
/// its conditions (§5.4) and `invalid_when`s (§7.2).
fn selector_values(entries: &[JsonEntry]) -> BTreeMap<String, Vec<Raw>> {
    let mut operands: BTreeMap<&str, Vec<(Op, Operand)>> = BTreeMap::new();
    for entry in entries {
        let marked = match &entry.node {
            JsonNode::Field(field) => field.invalid_when.as_deref(),
            _ => None,
        };
        for test in entry.when.iter().chain(marked) {
            test.test
                .operands(operands.entry(test.field.as_str()).or_default());
        }
    }
    entries
        .iter()
        .filter_map(|entry| {
            let JsonNode::Field(field) = &entry.node else {
                return None;
            };
            let compared = operands.get(field.name.as_str())?;
            let raws = leaning(&field.kind, compared);
            (!raws.is_empty()).then(|| (field.name.clone(), raws))
        })
        .collect()
}

// ---- Writing ----------------------------------------------------------------

/// A drafted message, valid: its document written, and the record,
/// samples and event time decoding it gives.
fn pack(set: &JsonSet, index: usize, draft: &JsonDraft) -> Message {
    pack_routed(set, index, draft, &[])
}

/// A message of a fleet's (`fleet.rs`): packet `index` of `set` at ground
/// time `ground`, each member of `routing` written into its document
/// (`Some`), or taken out of it (`None`): the alias, the version, a `kind`
/// no packet has.
pub(in crate::layout) fn routed_message(
    set: JsonSet,
    index: usize,
    ground: i128,
    routing: Vec<(String, Option<Doc>)>,
) -> BoxedStrategy<Message> {
    draft_at(&set, index, ground)
        .prop_map(move |draft| pack_routed(&set, index, &draft, &routing))
        .boxed()
}

/// [`pack`], with `routing`'s members written into the document or taken
/// out of it, each written at a place the message's spelling picks.
fn pack_routed(
    set: &JsonSet,
    index: usize,
    draft: &JsonDraft,
    routing: &[(String, Option<Doc>)],
) -> Message {
    let packet = &set.packets[index];
    let mut spell = Spell::new(draft.seed);
    let mut document = document(set, packet, draft, &mut spell);
    if let Doc::Object(members) = &mut document {
        for (name, value) in routing {
            members.retain(|(member, _)| member != name);
            if let Some(value) = value {
                let at = spell.pick(members.len() + 1);
                members.insert(at, (name.clone(), value.clone()));
            }
        }
    }
    let payload = doc::write(&document, &mut spell).into_bytes();
    Message {
        packet: packet.name.clone(),
        payload,
        record: record(set, packet, draft),
        samples: samples(packet, draft),
        engineering: engineering_values(set, packet, draft),
        received: draft.received,
        event_time: event_time_of(set, packet, draft),
        booted: booted_of(set, packet, draft),
        encoding: Encoding::Json,
        // Its own sequence, so the document's spellings don't depend on it.
        metadata: metadata_of(set, packet, &mut Spell::new(draft.seed.rotate_left(17))),
        damage: None,
        // A fleet's routing changes what's in the document.
        encoded: if routing.is_empty() {
            encoded_of(set, packet, draft)
        } else {
            None
        },
    }
}

/// What encoding a message's values gives (`spec/encoding.md` §9.5): its
/// document in canonical form, holding only what the alias, an identify
/// key, a time member or an entry reads. An absent or skipped entry, a
/// catch-all's `kind`, a stray `sub` and members no entry reads aren't
/// there, and every pointer token is an object's member. An ISO 8601
/// time, which no field holds, is the event time in MDL's spelling; `None`
/// when the message's text is no instant, which no request can give. The
/// record is the message's, but a float's -0 is written 0, which decoding
/// reads as 0.
fn encoded_of(set: &JsonSet, packet: &JsonPacket, draft: &JsonDraft) -> Option<Encoded> {
    encoded_with(set, packet, draft, Vec::new())
}

/// [`encoded_of`], with `keyed` too: what identify keys `json/keys.rs`
/// gives the packet put at their pointers, each value at its tokens.
fn encoded_with(
    set: &JsonSet,
    packet: &JsonPacket,
    draft: &JsonDraft,
    keyed: Vec<(Vec<String>, Doc)>,
) -> Option<Encoded> {
    let mut members: Vec<(String, Doc)> = Vec::new();
    match set.alias {
        Alias::Text => members.push(("sat".into(), Doc::Str("A1".into()))),
        Alias::Number => members.push(("sat".into(), Doc::Int(17))),
        Alias::Fixed => {}
    }
    for (name, key) in &packet.keys {
        if !(set.by_metadata && name == "kind") {
            members.push((name.clone(), key_doc(key)));
        }
    }
    let mut at = None;
    if matches!(set.time, JsonTime::Iso8601) {
        let EventTime::At(instant) = &draft.stamp.as_ref()?.1 else {
            return None;
        };
        members.push(("t".into(), Doc::Str(instant_text(*instant))));
        at = Some(*instant);
    }
    if let Some(count) = &draft.count {
        if matches!(set.time, JsonTime::Fields(TimeSource::Gps { .. })) {
            members.push(("week".into(), Doc::Int(i128::from(draft.week))));
        }
        members.push(("t".into(), scalar_doc(count)));
    }
    if let Some((clock, boot)) = draft.clocks {
        members.push(("clock".into(), Doc::Int(i128::from(clock))));
        members.push(("boot".into(), Doc::Int(i128::from(boot))));
    }
    for (tokens, value) in encoded_members(&packet.entries, &draft.fills)
        .into_iter()
        .chain(keyed)
    {
        insert(&mut members, &tokens, value);
    }
    let metadata = match (set.by_metadata, packet.keys.first()) {
        (true, Some((_, Key::Text(text)))) => vec![("kind".to_string(), Meta::Text(text.clone()))],
        (true, Some((_, Key::Int(n)))) => vec![(
            "kind".to_string(),
            u64::try_from(*n).map_or(Meta::Int(*n), Meta::Uint),
        )],
        _ => Vec::new(),
    };
    let event_time = match (&set.time, at) {
        (JsonTime::Iso8601, Some(instant)) => EventTime::At(instant),
        (JsonTime::Iso8601, None) => EventTime::Invalid,
        (JsonTime::Fields(source), _) => {
            let timing = &packet.timing;
            if no_reading(
                source,
                draft.count.as_ref(),
                draft.week,
                &timing.count_invalid,
                &timing.week_invalid,
            ) {
                EventTime::Ground
            } else {
                event_time(source, &[], draft.count.as_ref(), u64::from(draft.week), 0)
            }
        }
    };
    Some(Encoded {
        payload: doc::canonical(&Doc::Object(members)).into_bytes(),
        record: record(set, packet, draft)
            .into_iter()
            .map(|(name, raw)| (name, positive_zeros(raw)))
            .collect(),
        event_time,
        at,
        metadata,
        refused: None,
        unread: unread(packet, &draft.fills),
    })
}

/// The values a container's present entries put in its object, each with
/// its pointer's tokens: a `null` element kept at its place.
fn encoded_members(entries: &[JsonEntry], fills: &[Fill]) -> Vec<(Vec<String>, Doc)> {
    let object = |entries: &[JsonEntry], fills: &[Fill]| {
        let mut members = Vec::new();
        for (tokens, value) in encoded_members(entries, fills) {
            insert(&mut members, &tokens, value);
        }
        Doc::Object(members)
    };
    entries
        .iter()
        .zip(fills)
        .filter_map(|(entry, fill)| {
            let value = match (&entry.node, fill) {
                (_, Fill::Scalar(raw)) => scalar_doc(raw),
                (JsonNode::Array { element, .. }, Fill::Array(items)) => {
                    encoded_items(element, items, &object)
                }
                (JsonNode::Struct(ty), Fill::Struct(fills)) => object(&ty.entries, fills),
                _ => return None,
            };
            Some((entry.tokens.clone(), value))
        })
        .collect()
}

/// An array's elements, an entry's or an inner array's, as encoding writes
/// them, a record's through `object`.
fn encoded_items(
    element: &JsonElement,
    items: &[Option<Element>],
    object: &dyn Fn(&[JsonEntry], &[Fill]) -> Doc,
) -> Doc {
    Doc::Array(
        items
            .iter()
            .map(|item| match (element, item) {
                (_, Some(Element::Scalar(raw))) => scalar_doc(raw),
                (JsonElement::Record(ty), Some(Element::Record(fills))) => {
                    object(&ty.entries, fills)
                }
                (JsonElement::Array(inner), Some(Element::Array(items))) => {
                    encoded_items(inner, items, object)
                }
                _ => Doc::Null,
            })
            .collect(),
    )
}

/// Puts `value` at `tokens` in an object's `members`, each token an
/// object's member, created or, if there, gone into: entries whose
/// pointers share a first token share its object.
fn insert(members: &mut Vec<(String, Doc)>, tokens: &[String], value: Doc) {
    let Some((first, rest)) = tokens.split_first() else {
        return;
    };
    if rest.is_empty() {
        members.push((first.clone(), value));
        return;
    }
    let at = match members.iter().position(|(name, _)| name == first) {
        Some(at) => at,
        None => {
            members.push((first.clone(), Doc::Object(Vec::new())));
            members.len() - 1
        }
    };
    if let Some((_, Doc::Object(inner))) = members.get_mut(at) {
        insert(inner, rest, value);
    }
}

/// A raw value with each float's -0 as 0, as a canonical document writes
/// it and decoding reads it back.
fn positive_zeros(raw: Raw) -> Raw {
    match raw {
        // -0.0 == 0.0, so both zeros are written 0.
        Raw::Float(x) => Raw::Float(if x == 0.0 { 0.0 } else { x }),
        Raw::Array(items) => Raw::Array(items.into_iter().map(positive_zeros).collect()),
        Raw::Record(fields) => Raw::Record(
            fields
                .into_iter()
                .map(|(name, raw)| (name, positive_zeros(raw)))
                .collect(),
        ),
        other => other,
    }
}

/// The instant a correlation packet's clocks say its asset booted (§8.2).
fn booted_of(set: &JsonSet, packet: &JsonPacket, draft: &JsonDraft) -> Option<i128> {
    match (&set.time, &packet.correlation, draft.clocks) {
        (JsonTime::Fields(source), Some(correlation), Some((clock, boot))) => {
            booted(source, correlation, clock, boot)
        }
        _ => None,
    }
}

/// A message's document: the alias, the packet's keys, its time members
/// and correlation clocks, and its entries' values at their pointers, with
/// members no entry reads, in any order.
fn document(set: &JsonSet, packet: &JsonPacket, draft: &JsonDraft, spell: &mut Spell) -> Doc {
    let mut members: Vec<(String, Doc)> = Vec::new();
    match set.alias {
        Alias::Text => members.push(("sat".into(), Doc::Str("A1".into()))),
        Alias::Number if spell.pick(4) == 0 => {
            members.push(("sat".into(), Doc::Str("17".into())));
        }
        Alias::Number => members.push(("sat".into(), Doc::Int(17))),
        Alias::Fixed => {}
    }
    for (name, key) in &packet.keys {
        if !(set.by_metadata && name == "kind") {
            members.push((name.clone(), key_doc(key)));
        }
    }
    if set.by_metadata {
        // Now and then a member `kind` too, which identifies nothing: the
        // key is the metadata.
        if spell.pick(3) == 0
            && let Some((_, key)) = set.packets.iter().find_map(|other| other.keys.first())
        {
            members.push(("kind".into(), key_doc(key)));
        }
    } else if packet.keys.is_empty() && !set.keys_elsewhere {
        members.extend(catch_all_kind(set, spell).map(|kind| ("kind".to_string(), kind)));
    }
    if packet.keys.len() == 1 && draft.stray {
        // A `sub` no packet has, or one that can't be read: the packet
        // that nests on this one doesn't match, so this one does (§4).
        let sub = match spell.pick(2) {
            0 => Doc::Int(STRAY),
            _ => {
                let unusable = UNREADABLE[spell.pick(UNREADABLE.len())];
                unusable.value().unwrap_or(Doc::Int(STRAY))
            }
        };
        members.push(("sub".into(), sub));
    }
    match &draft.stamp {
        Some((Stamp::Text(text), _)) => members.push(("t".into(), Doc::Str(text.clone()))),
        Some((Stamp::Number(n), _)) => members.push(("t".into(), Doc::Int(i128::from(*n)))),
        Some((Stamp::Missing, _)) | None => {}
    }
    if let Some(count) = &draft.count {
        if matches!(set.time, JsonTime::Fields(TimeSource::Gps { .. })) {
            members.push(("week".into(), Doc::Int(i128::from(draft.week))));
        }
        members.push(("t".into(), scalar_doc(count)));
    }
    if let Some((clock, boot)) = draft.clocks {
        members.push(("clock".into(), Doc::Int(i128::from(clock))));
        members.push(("boot".into(), Doc::Int(i128::from(boot))));
    }
    members.extend(members_of(&packet.entries, &draft.fills, spell));
    extras(&mut members, spell);
    edges(&mut members, spell);
    spell.shuffle(&mut members);
    Doc::Object(members)
}

fn key_doc(key: &Key) -> Doc {
    match key {
        Key::Text(text) => Doc::Str(text.clone()),
        Key::Int(n) => Doc::Int(i128::from(*n)),
    }
}

/// What a value of a key or locator that can't be read is (§3.1, §4),
/// each kind but nothing there.
const UNREADABLE: [Unusable; 7] = [
    Unusable::Array,
    Unusable::Bool,
    Unusable::Fraction,
    Unusable::Large,
    Unusable::Null,
    Unusable::Object,
    Unusable::Wide,
];

impl Unusable {
    /// What a member holds for it; `None` for nothing there.
    pub(in crate::layout) fn value(self) -> Option<Doc> {
        Some(match self {
            Unusable::Array => Doc::Array(vec![Doc::Int(7)]),
            Unusable::Bool => Doc::Bool(true),
            Unusable::Fraction => Doc::Literal("1.5".into()),
            Unusable::Gone => return None,
            Unusable::Large => Doc::Literal("1e20".into()),
            Unusable::Null => Doc::Null,
            Unusable::Object => Doc::Object(vec![("v".into(), Doc::Int(7))]),
            Unusable::Wide => Doc::Literal("18446744073709551616".into()),
        })
    }
}

/// The metadata a message is delivered with: in a set keyed by metadata,
/// its packet's `kind`, an integer as a number or as its text (which
/// compares by value, §3.2); for a catch-all's, no `kind`, one no packet
/// has, one given twice, or a numbered kind's text with a leading zero,
/// none of which matches a keyed packet (§4).
fn metadata_of(set: &JsonSet, packet: &JsonPacket, spell: &mut Spell) -> Vec<(String, Meta)> {
    if !set.by_metadata {
        return Vec::new();
    }
    let kind = |meta: Meta| ("kind".to_string(), meta);
    match packet.keys.first() {
        Some((_, Key::Text(text))) => vec![kind(Meta::Text(text.clone()))],
        Some((_, Key::Int(n))) => vec![kind(match (spell.pick(3), u64::try_from(*n)) {
            (0, _) => Meta::Text(n.to_string()),
            (_, Ok(n)) => Meta::Uint(n),
            (_, Err(_)) => Meta::Int(*n),
        })],
        None => {
            let numbered = set
                .packets
                .iter()
                .find_map(|other| match other.keys.first() {
                    Some((_, Key::Int(n))) => Some(*n),
                    _ => None,
                });
            match spell.pick(4) {
                0 => Vec::new(),
                1 => vec![kind(Meta::Text("Z".into())), kind(Meta::Text("Z".into()))],
                _ => numbered.map_or(vec![kind(Meta::Text("Z".into()))], |n| {
                    vec![kind(Meta::Text(leading_zero(n)))]
                }),
            }
        }
    }
}

/// An integer's text with a leading zero after any sign (`011`, `-01000`):
/// not its one spelling, so text, which no integer key is (§3.2).
fn leading_zero(n: i64) -> String {
    if n < 0 {
        format!("-0{}", n.unsigned_abs())
    } else {
        format!("0{n}")
    }
}

/// What a catch-all's message holds at `/kind`, if anything: a kind no
/// packet has, a value that can't be read, or a numbered packet's kind
/// written as text, which a pointer compares exactly (§3.2). None of
/// them matches a keyed packet, so the catch-all is the message's (§4).
fn catch_all_kind(set: &JsonSet, spell: &mut Spell) -> Option<Doc> {
    let numbered = set
        .packets
        .iter()
        .find_map(|packet| match packet.keys.first() {
            Some((_, Key::Int(n))) => Some(*n),
            _ => None,
        });
    match spell.pick(4) {
        0 => UNREADABLE[spell.pick(UNREADABLE.len())].value(),
        1 => None,
        2 => numbered.map_or(Some(Doc::Str("Z".into())), |n| {
            Some(Doc::Str(n.to_string()))
        }),
        _ => Some(Doc::Str("Z".into())),
    }
}

/// A raw value as JSON.
fn scalar_doc(raw: &Raw) -> Doc {
    match raw {
        Raw::Uint(n) => Doc::Int(i128::from(*n)),
        Raw::Int(n) => Doc::Int(i128::from(*n)),
        Raw::Float(x) => Doc::Float(*x),
        Raw::Bool(b) => Doc::Bool(*b),
        Raw::Str(text) => Doc::Str(text.clone()),
        Raw::Bytes(_) | Raw::Array(_) | Raw::Record(_) | Raw::Null => Doc::Null,
    }
}

/// An array's elements, an entry's or an inner array's, as a message
/// writes them.
fn written_items(element: &JsonElement, items: &[Option<Element>], spell: &mut Spell) -> Doc {
    Doc::Array(
        items
            .iter()
            .map(|item| match (element, item) {
                (_, Some(Element::Scalar(raw))) => scalar_doc(raw),
                (JsonElement::Record(ty), Some(Element::Record(fills))) => {
                    object(&ty.entries, fills, spell)
                }
                (JsonElement::Array(inner), Some(Element::Array(items))) => {
                    written_items(inner, items, spell)
                }
                _ => Doc::Null,
            })
            .collect(),
    )
}

/// The members a container's entries put in its object: each value at its
/// pointer, `null` for an optional entry absent that way, and what a
/// skipped entry's pointer finds.
fn members_of(entries: &[JsonEntry], fills: &[Fill], spell: &mut Spell) -> Vec<(String, Doc)> {
    let mut members = Vec::new();
    for (entry, fill) in entries.iter().zip(fills) {
        let doc = match (&entry.node, fill) {
            (_, Fill::Scalar(raw)) => Some(scalar_doc(raw)),
            (JsonNode::Array { element, .. }, Fill::Array(items)) => {
                Some(written_items(element, items, spell))
            }
            (JsonNode::Struct(ty), Fill::Struct(fills)) => Some(object(&ty.entries, fills, spell)),
            (_, Fill::Absent { null: true }) => Some(Doc::Null),
            (_, Fill::Skipped(junk)) => junk.clone(),
            // Absent through a container of its own: now and then an array
            // is there, ending before an index's element, or holding values
            // where a reader taking `01` or `-` for an index would look
            // (§5.3, RFC 6901).
            (_, Fill::Absent { null: false }) => {
                if let Some(token) = element_token(&entry.tokens)
                    && spell.pick(2) == 0
                {
                    let items = match index_of(token) {
                        Some(index) => (0..index).map(|_| filler(spell)).collect(),
                        None => {
                            let at = token.parse::<usize>().unwrap_or(0);
                            (0..=at).map(|_| Doc::Str("x".into())).collect()
                        }
                    };
                    members.push((entry.tokens[0].clone(), Doc::Array(items)));
                }
                None
            }
            _ => None,
        };
        if let Some(doc) = doc {
            members.extend(nest(&entry.tokens, doc, spell));
        }
    }
    members
}

/// A struct's or record's object.
/// The member a value at `tokens` makes: the first token's name, and a
/// container for each token after it. A token that's an array index is an
/// array's element half the time, the elements before it values nothing
/// reads, and a member of an object of that name otherwise; any other
/// token is an object's member.
fn nest(tokens: &[String], value: Doc, spell: &mut Spell) -> Option<(String, Doc)> {
    let (first, rest) = tokens.split_first()?;
    let mut doc = value;
    for token in rest.iter().rev() {
        doc = match index_of(token) {
            Some(index) if spell.pick(2) == 0 => {
                let mut items: Vec<Doc> = (0..index).map(|_| filler(spell)).collect();
                items.push(doc);
                for _ in 0..spell.pick(3) {
                    items.push(filler(spell));
                }
                Doc::Array(items)
            }
            _ => Doc::Object(vec![(token.clone(), doc)]),
        };
    }
    Some((first.clone(), doc))
}

/// A value nothing reads, beside an element that's read.
fn filler(spell: &mut Spell) -> Doc {
    match spell.pick(3) {
        0 => Doc::Null,
        1 => Doc::Int(spell.pick(100) as i128),
        _ => Doc::Str("x".into()),
    }
}

fn object(entries: &[JsonEntry], fills: &[Fill], spell: &mut Spell) -> Doc {
    let mut members = members_of(entries, fills, spell);
    extras(&mut members, spell);
    spell.shuffle(&mut members);
    Doc::Object(members)
}

/// Now and then a member or two no entry reads (`x0`, `x1`), which
/// decoding passes over.
fn extras(members: &mut Vec<(String, Doc)>, spell: &mut Spell) {
    for k in 0..spell.pick(4).saturating_sub(1) {
        let value = match spell.pick(5) {
            0 => Doc::Null,
            1 => Doc::Bool(spell.pick(2) == 0),
            2 => Doc::Int(spell.pick(100) as i128),
            3 => Doc::Str("extra".into()),
            _ => Doc::Array(vec![Doc::Object(Vec::new())]),
        };
        members.push((format!("x{k}"), value));
    }
}

/// Now and then a document's member no entry reads that §2.3 accepts, at
/// its edges: nesting 127 deep, the document being the first level; names
/// alike but not equal, `é` composed and not; noncharacters; numbers
/// whose nearest double is 0; the empty name; NUL and U+2028 in a string.
fn edges(members: &mut Vec<(String, Doc)>, spell: &mut Spell) {
    if spell.pick(8) == 0 {
        members.push(("deep".into(), nested(DEEPEST - 1, spell.pick(2) == 0)));
    }
    if spell.pick(8) == 0 {
        let alike = ["a", "A", "a ", "\u{e9}", "e\u{301}"];
        let members_alike = alike
            .iter()
            .enumerate()
            .map(|(k, name)| (name.to_string(), Doc::Int(k as i128)))
            .collect();
        members.push(("alike".into(), Doc::Object(members_alike)));
    }
    if spell.pick(8) == 0 {
        members.push((
            "\u{fdd0}x\u{ffff}".into(),
            Doc::Str("\u{1fffe}\u{10ffff}".into()),
        ));
    }
    if spell.pick(8) == 0 {
        members.push(("tiny".into(), Doc::Literal("1e-400".into())));
    }
    // The empty name, which `/` points at; NUL (escaped) and U+2028 in a
    // string; a zero with a huge exponent, which is 0.
    if spell.pick(8) == 0 {
        members.push((String::new(), Doc::Str("\u{0}\u{2028}".into())));
    }
    if spell.pick(8) == 0 {
        members.push(("zero".into(), Doc::Literal("0e999999999".into())));
    }
}

/// The deepest arrays and objects nest that MDL reads (§2.3).
const DEEPEST: usize = 127;

/// Arrays, or objects, nested `levels` deep.
fn nested(levels: usize, objects: bool) -> Doc {
    let mut doc = Doc::Int(1);
    for _ in 0..levels {
        doc = if objects {
            Doc::Object(vec![("n".into(), doc)])
        } else {
            Doc::Array(vec![doc])
        };
    }
    doc
}

/// The record a message decodes to: its time fields, `kind` where a field
/// reads it, a correlation packet's clocks, then its entries' values,
/// absent and skipped ones left out, a `null` element kept at its place
/// (§5.3).
fn record(set: &JsonSet, packet: &JsonPacket, draft: &JsonDraft) -> Vec<(String, Raw)> {
    let mut record = Vec::new();
    if let Some(count) = &draft.count {
        if matches!(set.time, JsonTime::Fields(TimeSource::Gps { .. })) {
            record.push(("week".to_string(), Raw::Uint(u64::from(draft.week))));
        }
        record.push(("t".to_string(), count.clone()));
    }
    if let (true, Some((_, key))) = (packet.kind_field, packet.keys.first()) {
        let raw = match key {
            Key::Text(text) => Raw::Str(text.clone()),
            Key::Int(n) => Raw::Int(*n),
        };
        record.push(("kind".to_string(), raw));
    }
    if let Some((clock, boot)) = draft.clocks {
        record.push(("clock".to_string(), Raw::Uint(clock)));
        record.push(("boot".to_string(), Raw::Uint(boot)));
    }
    record.extend(values(&packet.entries, &draft.fills));
    record
}

fn values(entries: &[JsonEntry], fills: &[Fill]) -> Vec<(String, Raw)> {
    entries
        .iter()
        .zip(fills)
        .filter_map(|(entry, fill)| {
            let raw = match (&entry.node, fill) {
                (_, Fill::Scalar(raw)) => raw.clone(),
                (JsonNode::Array { element, .. }, Fill::Array(items)) => {
                    item_values(element, items)
                }
                (JsonNode::Struct(ty), Fill::Struct(fills)) => {
                    Raw::Record(values(&ty.entries, fills))
                }
                _ => return None,
            };
            Some((entry.name.clone(), raw))
        })
        .collect()
}

/// An array's elements, an entry's or an inner array's, as a record holds
/// them.
fn item_values(element: &JsonElement, items: &[Option<Element>]) -> Raw {
    Raw::Array(
        items
            .iter()
            .map(|item| match (element, item) {
                (_, Some(Element::Scalar(raw))) => raw.clone(),
                (JsonElement::Record(ty), Some(Element::Record(fills))) => {
                    Raw::Record(values(&ty.entries, fills))
                }
                (JsonElement::Array(inner), Some(Element::Array(items))) => {
                    item_values(inner, items)
                }
                _ => Raw::Null,
            })
            .collect(),
    )
}

/// The samples a message gives (§7.3): each mapped field and scalar
/// element in record order, a `null` element giving none, though later
/// elements keep their index (§5.3); then the composites by name, each
/// with no sample where a member is absent (§7.4).
fn samples(packet: &JsonPacket, draft: &JsonDraft) -> Vec<Sample> {
    let mut samples = Vec::new();
    samples_of(&packet.entries, &draft.fills, "", None, &mut samples);
    let record = values(&packet.entries, &draft.fills);
    let mut composites: Vec<&CompositeNode> = packet.composites.iter().collect();
    composites.sort_by(|a, b| a.param().cmp(b.param()));
    samples.extend(
        composites
            .into_iter()
            .filter_map(|composite| composite.sample(&record)),
    );
    samples
}

fn samples_of(
    entries: &[JsonEntry],
    fills: &[Fill],
    prefix: &str,
    index: Option<u64>,
    samples: &mut Vec<Sample>,
) {
    let record = values(entries, fills);
    for (entry, fill) in entries.iter().zip(fills) {
        let path = if prefix.is_empty() {
            entry.name.clone()
        } else {
            format!("{prefix}.{}", entry.name)
        };
        match (&entry.node, fill) {
            (JsonNode::Field(field), Fill::Scalar(raw)) => {
                samples.extend(sample(field, raw, &record, path, index, None));
            }
            (JsonNode::Array { element, interval }, Fill::Array(items)) => {
                sample_items(element, items, &path, *interval, samples);
            }
            (JsonNode::Struct(ty), Fill::Struct(fills)) => {
                samples_of(&ty.entries, fills, &path, index, samples);
            }
            _ => {}
        }
    }
}

/// Samples of an array's elements, an entry's or an inner array's: each
/// value's index its position in the innermost array holding it (§7.3).
fn sample_items(
    element: &JsonElement,
    items: &[Option<Element>],
    path: &str,
    interval: Option<f64>,
    samples: &mut Vec<Sample>,
) {
    for (position, item) in (0_u64..).zip(items) {
        let at = format!("{path}[{position}]");
        match (element, item) {
            (JsonElement::Scalar(element), Some(Element::Scalar(raw))) => {
                let offset = interval.map(|ms| offset_ns(position, ms));
                samples.extend(sample(element, raw, &[], at, Some(position), offset));
            }
            (JsonElement::Record(ty), Some(Element::Record(fills))) => {
                samples_of(&ty.entries, fills, &at, Some(position), samples);
            }
            (JsonElement::Array(inner), Some(Element::Array(items))) => {
                sample_items(inner, items, &at, None, samples);
            }
            _ => {}
        }
    }
}

/// The engineering values a message gives (§7.5): its time fields, `kind`
/// where a field reads it and a correlation packet's clocks, raw counts
/// with no conversion, `invalid` where one holds a sentinel; then each
/// entry's field and scalar element, mapped or not, in record order, a
/// `null` element giving none (§5.3).
fn engineering_values(set: &JsonSet, packet: &JsonPacket, draft: &JsonDraft) -> Vec<Engineering> {
    let timing = &packet.timing;
    let correlation = packet.correlation.as_ref();
    let mut values = Vec::new();
    let mut add = |name: &str, raw: Raw, sentinel: bool| {
        let (value, quality) = if sentinel {
            (as_raw(&raw), "invalid")
        } else {
            unconverted(&raw)
        };
        values.push(Engineering {
            path: name.to_string(),
            value,
            quality,
        });
    };
    if let Some(count) = &draft.count {
        if matches!(set.time, JsonTime::Fields(TimeSource::Gps { .. })) {
            let week = u64::from(draft.week);
            add("week", Raw::Uint(week), timing.week_invalid.contains(&week));
        }
        add("t", count.clone(), holds(&timing.count_invalid, count));
    }
    if let (true, Some((_, key))) = (packet.kind_field, packet.keys.first()) {
        let raw = match key {
            Key::Text(text) => Raw::Str(text.clone()),
            Key::Int(n) => Raw::Int(*n),
        };
        add("kind", raw, false);
    }
    if let Some((clock, boot)) = draft.clocks {
        let clock_held = correlation.is_some_and(|c| c.clock_invalid.contains(&clock));
        let boot_held = correlation.is_some_and(|c| c.boot_invalid.contains(&boot));
        add("clock", Raw::Uint(clock), clock_held);
        add("boot", Raw::Uint(boot), boot_held);
    }
    engineering_of(&packet.entries, &draft.fills, "", &mut values);
    values
}

fn engineering_of(
    entries: &[JsonEntry],
    fills: &[Fill],
    prefix: &str,
    values: &mut Vec<Engineering>,
) {
    let record = self::values(entries, fills);
    for (entry, fill) in entries.iter().zip(fills) {
        let path = if prefix.is_empty() {
            entry.name.clone()
        } else {
            format!("{prefix}.{}", entry.name)
        };
        match (&entry.node, fill) {
            (JsonNode::Field(field), Fill::Scalar(raw)) => {
                values.extend(engineering(field, raw, &record, path));
            }
            (JsonNode::Array { element, .. }, Fill::Array(items)) => {
                engineering_items(element, items, &path, values);
            }
            (JsonNode::Struct(ty), Fill::Struct(fills)) => {
                engineering_of(&ty.entries, fills, &path, values);
            }
            _ => {}
        }
    }
}

/// Engineering values of an array's elements, an entry's or an inner
/// array's.
fn engineering_items(
    element: &JsonElement,
    items: &[Option<Element>],
    path: &str,
    values: &mut Vec<Engineering>,
) {
    for (position, item) in items.iter().enumerate() {
        let at = format!("{path}[{position}]");
        match (element, item) {
            (JsonElement::Scalar(element), Some(Element::Scalar(raw))) => {
                values.extend(engineering(element, raw, &[], at));
            }
            (JsonElement::Record(ty), Some(Element::Record(fills))) => {
                engineering_of(&ty.entries, fills, &at, values);
            }
            (JsonElement::Array(inner), Some(Element::Array(items))) => {
                engineering_items(inner, items, &at, values);
            }
            _ => {}
        }
    }
}

/// The fields of a container, and of its structs, whose `invalid_when`
/// holds in its values, with the value of their param that gives back
/// their raw value, where there's surely one ([`Unread`]). Not in arrays,
/// whose params map every element. Then the packet's composites, by name,
/// whose members hold one of their lists.
fn unread(packet: &JsonPacket, fills: &[Fill]) -> Vec<Unread> {
    fn walk(entries: &[JsonEntry], fills: &[Fill], prefix: &str, unread: &mut Vec<Unread>) {
        let record = values(entries, fills);
        for (entry, fill) in entries.iter().zip(fills) {
            let path = if prefix.is_empty() {
                entry.name.clone()
            } else {
                format!("{prefix}.{}", entry.name)
            };
            match (&entry.node, fill) {
                (JsonNode::Field(field), Fill::Scalar(raw)) => {
                    let holds = field
                        .invalid_when
                        .as_ref()
                        .is_some_and(|when| when.holds(&record));
                    if let (true, Some(param), Some(value)) =
                        (holds, &field.param, exact_value(field, raw))
                    {
                        unread.push(Unread {
                            path,
                            param: param.clone(),
                            value,
                        });
                    }
                }
                (JsonNode::Struct(ty), Fill::Struct(fills)) => {
                    walk(&ty.entries, fills, &path, unread);
                }
                _ => {}
            }
        }
    }
    let mut unread = Vec::new();
    walk(&packet.entries, fills, "", &mut unread);
    let record = values(&packet.entries, fills);
    let mut composites: Vec<&CompositeNode> = packet.composites.iter().collect();
    composites.sort_by(|a, b| a.param().cmp(b.param()));
    unread.extend(composites.into_iter().filter_map(|c| c.unread(&record)));
    unread
}

/// A message's event time (§8): what `/t` gives an `iso8601` source;
/// else the count's, ground time where a time field holds a sentinel.
fn event_time_of(set: &JsonSet, packet: &JsonPacket, draft: &JsonDraft) -> EventTime {
    match &set.time {
        JsonTime::Iso8601 => draft
            .stamp
            .as_ref()
            .map_or(EventTime::Invalid, |(_, time)| time.clone()),
        JsonTime::Fields(source) => {
            let timing = &packet.timing;
            if no_reading(
                source,
                draft.count.as_ref(),
                draft.week,
                &timing.count_invalid,
                &timing.week_invalid,
            ) {
                return EventTime::Ground;
            }
            event_time(
                source,
                &[],
                draft.count.as_ref(),
                u64::from(draft.week),
                draft.received,
            )
        }
    }
}
