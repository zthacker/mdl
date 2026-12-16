//! A packet's body: the fields, arrays, structs and checksums after its
//! header and time fields, the composites over its numbers, and the
//! packet's `length`. Laid out as `spec/decoding.md` §5.2 reads them:
//! entries one after another; arrays of fixed, field (§5.4) and remaining
//! counts, each element starting where the last ended; struct entries and
//! elements read from their own start, of struct types that nest;
//! checksums over the bytes before them (§5.6). And the values a message
//! holds in them, written bit by bit (§2.1, §2.2), with the record (§6)
//! and samples (§7.3, §7.4) they decode to.
//!
//! What varies in size (an array counted by a field, or running to the
//! end) is whole bytes, so where each later entry starts within a byte is
//! known, and the alignment rules apply as they do to a fixed layout.

use std::collections::BTreeMap;
use std::iter::once;
use std::ops::Range;

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use proptest::strategy::Union;
use serde_json::{Map, Value, json};

use super::composite::{CompositeNode, CompositeSpec, hold, listings, mix, plain};
use super::condition::{
    Condition, Flag, Mark, Op, Operand, Selector, Test, WhenSpec, condition_json, leaning, mark,
    when_spec,
};
use super::faults::Place;
use super::meaning::{engineering, exact_value, sample};
use super::time::{TimeMeaning, count_meaning};
use super::{
    Engineering, Failure, FieldSpec, Form, Inside, Kind, Length, Meaning, Placed, Problem, Raw,
    Sample, Sentinel, Slot, Text, Unread, bytes_value, encode, field_json, field_spec, fit,
    inside_one_byte, interval, kind, length_field, meaning, offset_ns, param_json, pieces,
    put_bits, raw_value, remaining_kind, scalar_json, sentinels, spec_of, text_value,
};
use crate::checksum::{Algorithm, algorithm};
use composite::{composite_source, member, resolve};
use faults::{Check, Short, Step};

/// The most elements an array whose count varies has in a message.
const MOST_ELEMENTS: u32 = 5;

/// The most elements an inner array of an array of arrays has. Rows stay
/// short: every count, length and string in them is a fault damaging a
/// message can plant, each worked out on its own.
const MOST_INNER: u32 = 2;

// ---- What a body is -------------------------------------------------------

/// A packet's body, before it's laid out.
#[derive(Debug, Clone)]
pub(super) struct BodySpec {
    items: Vec<ItemSpec>,
    /// A checksum after the items, over the packet so far, as packets so
    /// often end.
    end: Option<ChecksumSpec>,
    /// What runs to the packet's end, last (§5.2) but for `trailing`.
    trailer: Option<Trailer>,
    /// Items of one size after what runs to the end, which sit at the
    /// packet's end (IR 2.5, §5.2); none without a trailer.
    trailing: Vec<ItemSpec>,
    length: LengthSpec,
    composites: Vec<CompositeSpec>,
    /// The order the packet lists its composites in, which needn't be
    /// their names' (samples follow the names').
    listed: Vec<usize>,
    /// A `time` conversion on the packet's `id`, which identification
    /// reads raw (§4), and on its length field, which its length reads raw
    /// (§5.1): none but in [`time_reference_body_spec`].
    id_time: Option<TimeMeaning>,
    length_time: Option<TimeMeaning>,
}

impl BodySpec {
    /// A body of fields alone.
    pub(super) fn fields(fields: Vec<FieldSpec>) -> BodySpec {
        BodySpec {
            items: fields.into_iter().map(ItemSpec::Field).collect(),
            end: None,
            trailer: None,
            trailing: Vec::new(),
            length: LengthSpec::None,
            composites: Vec::new(),
            listed: Vec::new(),
            id_time: None,
            length_time: None,
        }
    }

    /// Its packet's length field, if the packet holds its own length.
    pub(super) fn field_length(&self) -> Option<FieldLength> {
        match self.length {
            LengthSpec::Field(field) => Some(field),
            _ => None,
        }
    }

    /// The `time` conversion on its packet's `id`, if it has one.
    pub(super) fn id_time(&self) -> Option<&TimeMeaning> {
        self.id_time.as_ref()
    }

    /// The `time` conversion on its packet's length field, if it has one.
    pub(super) fn length_time(&self) -> Option<&TimeMeaning> {
        self.length_time.as_ref()
    }
}

/// An entry of a body or struct type, before it's laid out.
#[derive(Debug, Clone)]
enum ItemSpec {
    Field(FieldSpec),
    Array(ArraySpec),
    /// A struct entry, of a struct type of its own.
    Struct(TypeSpec),
    /// Spare bits: padding of this many.
    Spare(u32),
    /// An item `gap` bits past where it would start, at an explicit
    /// offset, where the position before it is known (§5.2).
    Offset {
        gap: u32,
        item: Box<ItemSpec>,
    },
    /// An item present only when a condition on a selector holds (§5.4).
    Conditional {
        when: WhenSpec,
        item: Box<ItemSpec>,
    },
    /// Two readings of the same bits ([`Alternatives`]).
    Alternatives(Box<Alternatives>),
    /// A checksum, at a packet's top level (§5.6).
    Checksum(ChecksumSpec),
}

/// Two fields reading the same bits at one offset, at most one of them
/// present: a union a selector picks a reading of. The first is there
/// when `when` holds, the second when `other` does, never both.
#[derive(Debug, Clone)]
struct Alternatives {
    when: WhenSpec,
    other: Test,
    first: FieldSpec,
    second: FieldSpec,
}

/// A checksum entry, before it's laid out.
#[derive(Debug, Clone)]
struct ChecksumSpec {
    algorithm: Algorithm,
    cover: Cover,
    /// Whether an `iso8473` checksum that computes 0xFFFF holds 0x0000,
    /// which decoders accept too (§5.6). Over bytes that are all 0, such
    /// as padding, it computes that.
    zero: bool,
    /// Whether it's stored in the other byte order than its family's,
    /// which it names (IR 2.6, §5.6): only where its algorithm has one.
    flipped: bool,
}

/// What a checksum covers: at least one byte before where it starts at
/// the earliest, which validation requires (§5.6). A body starts after
/// the packet's id, so the packet's start is always before it.
#[derive(Debug, Clone)]
enum Cover {
    /// The packet from its start, `from_bits` left out.
    All,
    /// From a byte this picks before where it starts at the earliest,
    /// spelled as `from_bits`.
    From(Index),
    /// A byte of padding put right before it, from where that byte starts
    /// at the earliest: only that byte, where its position is static.
    Padding,
}

/// A packet's `length` (§5.1), before its body is laid out, which decides
/// the bytes a message fills it with.
#[derive(Debug, Clone, Copy)]
pub(super) enum LengthSpec {
    None,
    /// `exact`, where every entry before what runs to the end has a static
    /// position and an exact size (§5.2): `slack` unread bytes past the
    /// last entry, or what runs to the end holding `fill` elements of an
    /// exact size, or `fill` bytes. Elsewhere `at_least`, `slack` bytes
    /// under the least a message reaches.
    Exact {
        slack: u32,
        fill: u32,
    },
    /// `at_least`, from 1 byte up to the least a message reaches, as this
    /// picks: a payload cut short of it is `too_short`, one cut past it
    /// fails where its entries do.
    AtLeast(Index),
    /// A length field (IR 2.5): the packet holds its own length, which
    /// the body leaves to the packet ([`FieldLength`]).
    Field(FieldLength),
}

/// A packet's length field (IR 2.5, §5.1), before the packet is laid
/// out: a `uint` of `bits`, whole bytes, holding the packet's length `n`
/// as `(n - add) / multiply`. `multiply` is 1 where something runs to the
/// end, which then runs to the packet's end, so `n` is what the message
/// reaches, no more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::layout) struct FieldLength {
    pub(in crate::layout) bits: u32,
    pub(in crate::layout) multiply: u32,
    pub(in crate::layout) add: i64,
}

/// What runs to the end of the packet.
#[derive(Debug, Clone)]
enum Trailer {
    /// An array of a `remaining` count.
    Array(ArraySpec),
    /// A string or bytes of a `remaining` length.
    Field(FieldSpec),
}

#[derive(Debug, Clone)]
struct ArraySpec {
    count: CountSpec,
    element: ElementSpec,
    /// For mapped scalar elements, sometimes: the time between samples, in
    /// milliseconds.
    interval: Option<f64>,
}

#[derive(Debug, Clone)]
enum CountSpec {
    Fixed(u32),
    /// From a count field of `bits`, as `raw * multiply + add` (§5.4): the
    /// container's last count field if `share` and the arrays can agree on
    /// its values, else a new one right before the array. The field may
    /// mean anything a uint can (a count is its raw value), and have
    /// sentinels.
    Field {
        bits: u32,
        multiply: u32,
        add: i64,
        share: bool,
        meaning: Meaning,
        invalid: Vec<Sentinel>,
        mapped: bool,
        /// Its `invalid_when` (IR 2.6), where it's a new field: only in a
        /// marked body.
        mark: Option<Box<Mark>>,
    },
    Remaining,
}

#[derive(Debug, Clone)]
enum ElementSpec {
    Scalar(FieldSpec),
    Struct(TypeSpec),
    /// Arrays of an element (IR 2.5): an array of arrays.
    Array(Box<InnerSpec>),
}

/// An array that is an element of another, before it's laid out.
#[derive(Debug, Clone)]
struct InnerSpec {
    count: InnerCount,
    element: ElementSpec,
}

/// An inner array's count: fixed, at least 1 (validation refuses arrays
/// of none as elements, which take no bits), or from a count field of its
/// own, placed before the entry, that gives every inner array of its
/// level one count of 1 to [`MOST_INNER`]: an inner array of none would
/// take no bits, which decoding refuses (§5.5).
#[derive(Debug, Clone)]
enum InnerCount {
    Fixed(u32),
    Field {
        bits: u32,
        multiply: u32,
        add: i64,
        meaning: Meaning,
        invalid: Vec<Sentinel>,
        mapped: bool,
        /// Its `invalid_when` (IR 2.6): only in a marked body.
        mark: Option<Box<Mark>>,
    },
}

/// A struct type: its entries, the first a field.
#[derive(Debug, Clone)]
struct TypeSpec {
    items: Vec<ItemSpec>,
}

/// Any body: fields, arrays, structs and spare bits in any order,
/// sometimes an array, string or bytes that runs to the end, and up to two
/// composites, whose members' items mix with the rest.
pub(super) fn body_spec() -> BoxedStrategy<BodySpec> {
    (
        vec(item_spec(2, true), 1..=6),
        proptest::option::weighted(0.3, checksum_spec()),
        proptest::option::weighted(0.3, trailer_spec()),
        length_spec(),
        vec(composite_source(), 0..=2),
    )
        .prop_flat_map(|(items, end, trailer, length, sources)| {
            let total = items.len() + sources.iter().map(|s| s.items.len()).sum::<usize>();
            let order = Just((0..total).collect::<Vec<usize>>()).prop_shuffle();
            let listed = Just((0..sources.len()).collect::<Vec<usize>>()).prop_shuffle();
            let tail = (end, trailer, length);
            (Just(items), Just(tail), Just(sources), order, listed)
        })
        .prop_map(|(items, (end, trailer, length), sources, order, listed)| {
            let (items, composites) = mix(items, sources, &order);
            BodySpec {
                items,
                end,
                trailer,
                trailing: Vec::new(),
                length,
                composites,
                listed,
                id_time: None,
                length_time: None,
            }
        })
        .boxed()
}

/// Any body [`body_spec`] makes, always with what runs to the end (one
/// drawn after the body where it has none), and one to three items of one
/// size after it (IR 2.5, §5.2): fields, spare bits, fixed records, arrays
/// of a fixed count, checksums. What's drawn for them comes after the
/// body, so [`body_spec`] makes what it made before them, seed for seed.
pub(super) fn trailing_body_spec() -> BoxedStrategy<BodySpec> {
    (body_spec(), trailer_spec(), vec(trailing_item(), 1..=3))
        .prop_map(|(mut spec, trailer, trailing)| {
            spec.trailer.get_or_insert(trailer);
            spec.trailing = trailing;
            spec
        })
        .boxed()
}

/// An item of one size in every message (§5.2), never under a condition
/// or at an offset, to follow what runs to the end.
fn trailing_item() -> BoxedStrategy<ItemSpec> {
    let array = (1_u32..=3, spec_of(fixed_kind())).prop_flat_map(|(count, element)| {
        let element = ElementSpec::Scalar(element);
        (Just(count), interval_for(&element), Just(element)).prop_map(
            |(count, interval, element)| {
                ItemSpec::Array(ArraySpec {
                    count: CountSpec::Fixed(count),
                    element,
                    interval,
                })
            },
        )
    });
    prop_oneof![
        4 => spec_of(fixed_kind()).prop_map(ItemSpec::Field),
        1 => (1_u32..=16).prop_map(ItemSpec::Spare),
        1 => record_spec().prop_map(ItemSpec::Struct),
        1 => array,
        2 => checksum_spec().prop_map(ItemSpec::Checksum),
    ]
    .boxed()
}

/// Any body [`body_spec`] makes, with some of its strings' and bytes'
/// buffers holding a size tag (a fixed buffer grows by the tag), or a
/// terminator in a buffer a length field gives (IR 2.5, §2.2). What's
/// drawn for them comes after the body, one pick for each buffer in the
/// order [`each_field`] visits them.
pub(super) fn buffered_body_spec() -> BoxedStrategy<BodySpec> {
    body_spec()
        .prop_flat_map(|spec| {
            let mut count = 0;
            let mut counted = spec.clone();
            each_field(&mut counted, &mut |_, _| count += 1);
            (Just(spec), vec(buffer_pick(), count))
        })
        .prop_map(|(mut spec, picks)| {
            let mut picks = picks.into_iter();
            each_field(&mut spec, &mut |field, entry| {
                if let Some(pick) = picks.next() {
                    buffer(field, entry, pick);
                }
            });
            spec
        })
        .boxed()
}

/// Any body [`body_spec`] makes, with some of its arrays given one or two
/// more dimensions: arrays of arrays (IR 2.5, §5.2). What's drawn for
/// them comes after the body, one pick for each array in the order
/// [`each_array`] visits them, so [`body_spec`] makes what it made before
/// them, seed for seed. An array that holds a composite's members keeps
/// its shape, so the composite's paths stay its members'.
pub(super) fn grid_body_spec() -> BoxedStrategy<BodySpec> {
    body_spec()
        .prop_flat_map(|spec| {
            let mut count = 0;
            let mut counted = spec.clone();
            each_array(&mut counted, &mut |_, _| count += 1);
            (Just(spec), vec(dimensions(), count))
        })
        .prop_map(|(mut spec, picks)| {
            let mut picks = picks.into_iter();
            each_array(&mut spec, &mut |array, to_end| {
                if let Some(pick) = picks.next() {
                    nest(array, to_end, pick);
                }
            });
            spec
        })
        .boxed()
}

/// Any body [`body_spec`] makes, with some of its integer, float and text
/// fields and scalar elements given a `time` conversion (IR 2.6,
/// `spec/decoding.md` §7.1), mapping a time param where they map one: a
/// count from an epoch, in binary fractions of a unit now and then for an
/// integer, or RFC 3339 text in a NUL-terminated 40-byte buffer, which
/// holds any form the testkit writes (up to 12 fraction digits, 38
/// bytes). What's drawn for them comes after the body, one pick for each
/// field in the order [`each_field`] visits them, so [`body_spec`] makes
/// what it made before them, seed for seed. A composite's members stay
/// numbers.
pub(super) fn timed_body_spec() -> BoxedStrategy<BodySpec> {
    body_spec()
        .prop_flat_map(|spec| {
            let mut count = 0;
            let mut counted = spec.clone();
            each_field(&mut counted, &mut |_, _| count += 1);
            (Just(spec), vec(time_pick(), count))
        })
        .prop_map(|(mut spec, picks)| {
            let members: Vec<usize> = spec
                .composites
                .iter()
                .flat_map(|composite| composite.members.iter().map(|(item, _)| *item))
                .collect();
            let mut picks = picks.into_iter();
            for (index, item) in spec.items.iter_mut().enumerate() {
                let mut one = BodySpec::fields(Vec::new());
                one.items.push(item.clone());
                let mut changed = false;
                each_field(&mut one, &mut |field, _| {
                    if let Some(pick) = picks.next()
                        && !members.contains(&index)
                    {
                        changed |= timed(field, pick, true);
                    }
                });
                if changed && let Some(timed_item) = one.items.pop() {
                    *item = timed_item;
                }
            }
            spec
        })
        .boxed()
}

/// What a field becomes in a timed body: what it was, or a time.
#[derive(Debug, Clone)]
pub(super) enum TimePick {
    Keep,
    /// A count's conversion for an integer field, and for a float one,
    /// which takes no fraction bits.
    Time {
        integer: TimeMeaning,
        float: TimeMeaning,
    },
}

pub(super) fn time_pick() -> BoxedStrategy<TimePick> {
    prop_oneof![
        1 => Just(TimePick::Keep),
        2 => (count_meaning(false), count_meaning(true))
            .prop_map(|(integer, float)| TimePick::Time { integer, float }),
    ]
    .boxed()
}

/// A field as `pick` says: an integer or float a count, text RFC 3339, in
/// a binary payload in a buffer that holds any form the testkit writes
/// (`buffer`); a bool or bytes as it was. True if it changed.
pub(super) fn timed(field: &mut FieldSpec, pick: TimePick, buffer: bool) -> bool {
    let TimePick::Time { integer, float } = pick else {
        return false;
    };
    field.meaning = match &mut field.kind {
        Kind::Uint(_) | Kind::Int(..) => Meaning::Time(integer),
        Kind::Float(_) => Meaning::Time(float),
        Kind::Text { length, .. } => {
            if buffer {
                *length = Length::Fixed {
                    bytes: 40,
                    terminator: Some(0),
                    tag: None,
                };
            }
            Meaning::Time(TimeMeaning::Text)
        }
        Kind::Bool | Kind::Bytes(_) => return false,
    };
    true
}

/// Any body [`timed_body_spec`] makes, with some of the fields read for
/// their raw values given a `time` conversion (IR 2.6), mapping a time
/// param where they map one: the selectors conditions test, arrays' count
/// fields, and the fields that hold strings' and bytes' lengths (§5.4),
/// and the packet's `id`, which identifies it (§4). (A timed body has no
/// arrays of arrays, so no inner array's count field.) Now and then the
/// packet holds its own length in a field (§5.1), drawn as
/// [`length_body_spec`] draws one, which may have one too.
/// Conditions, counts, lengths and identification read the raw value,
/// never the instant. An integer counts from an epoch; a text selector
/// reads RFC 3339 text in the buffer a timed text field has, holding an
/// instant now and then where its conditions compare one letter. What's
/// drawn for them comes after the body, one pick for each field in the
/// order [`each_reference`] visits them, so [`timed_body_spec`] makes
/// what it made before them, seed for seed.
pub(super) fn time_reference_body_spec() -> BoxedStrategy<BodySpec> {
    timed_body_spec()
        .prop_flat_map(|spec| {
            let mut count = 0;
            let mut counted = spec.clone();
            each_reference(&mut counted, &mut |_| count += 1);
            (
                Just(spec),
                vec(time_pick(), count),
                proptest::option::weighted(0.3, field_length()),
                time_pick(),
                time_pick(),
            )
        })
        .prop_map(|(mut spec, picks, length, id, size)| {
            let mut picks = picks.into_iter();
            each_reference(&mut spec, &mut |reference| {
                let Some(pick) = picks.next() else {
                    return;
                };
                match reference {
                    Reference::Selector(field) => {
                        timed(field, pick, true);
                    }
                    Reference::Count(meaning) => {
                        if let Some(time) = count_of(pick) {
                            *meaning = Meaning::Time(time);
                        }
                    }
                }
            });
            if let Some(field) = length {
                hold_length(&mut spec, field);
            }
            spec.id_time = count_of(id);
            if spec.field_length().is_some() {
                spec.length_time = count_of(size);
            }
            spec
        })
        .boxed()
}

/// Any body [`body_spec`] makes, some of its fields given an
/// `invalid_when` (IR 2.6, §7.2): a test on a new flag right before the
/// field or after it, on the container's last selector or flag of the
/// test's kind, or on the field's own raw value: an integer's, a bool's,
/// or a string's made one ASCII letter, which leans on the letters its test
/// compares as a text selector does. Fields of struct types too, so each
/// record of an array of structs reads its own flag, and a composite's
/// members, but not the alternative readings of one set of bits nor what
/// runs to the end; then the count fields and the fields that hold a
/// string's or bytes' length, which decoding reads raw where their test
/// holds (§5.4). What's drawn for them comes after the body, one pick for
/// each field in the order [`each_field`] visits them, then one for each
/// count and length [`each_count`] visits in the result, so [`body_spec`]
/// makes what it made before them, seed for seed.
pub(super) fn marked_body_spec() -> BoxedStrategy<BodySpec> {
    body_spec()
        .prop_flat_map(|spec| {
            let mut marks = Vec::new();
            let mut counted = spec.clone();
            each_field(&mut counted, &mut |field, entry| {
                if entry {
                    marks.push(mark(&field.kind, true));
                }
            });
            (Just(spec), marks)
        })
        .prop_map(|(mut spec, marks)| {
            let mut marks = marks.into_iter();
            each_field(&mut spec, &mut |field, entry| {
                if entry {
                    field.mark = marks.next().flatten();
                    if let (Kind::Text { .. }, Some(Flag::Itself)) =
                        (&field.kind, field.mark.as_ref().map(|mark| &mark.flag))
                    {
                        field.kind = Selector::Text.kind();
                        field.meaning = Meaning::Str;
                        field.invalid = Vec::new();
                    }
                }
            });
            spec
        })
        .prop_flat_map(|spec| {
            let mut marks = Vec::new();
            let mut counted = spec.clone();
            each_count(&mut counted, &mut |bits, _| {
                marks.push(mark(&Kind::Uint(bits), false));
            });
            (Just(spec), marks)
        })
        .prop_map(|(mut spec, marks)| {
            let mut marks = marks.into_iter();
            each_count(&mut spec, &mut |_, mark| *mark = marks.next().flatten());
            spec
        })
        .boxed()
}

/// Any body [`body_spec`] makes, most of its composites given an `invalid`
/// (IR 2.6, §7.4), and some plain members, drawn after it, so
/// [`body_spec`] makes what it made before them, seed for seed.
pub(super) fn listed_body_spec() -> BoxedStrategy<BodySpec> {
    body_spec()
        .prop_flat_map(|spec| {
            let lists = listings(&spec.composites);
            (Just(spec), lists)
        })
        .prop_map(|(mut spec, lists)| {
            for (composite, listing) in spec.composites.iter_mut().zip(lists) {
                for (item, inside) in composite.list(listing) {
                    if let Some(member) = spec.items.get_mut(item).and_then(|i| member(i, inside)) {
                        plain(member);
                    }
                }
            }
            spec
        })
        .boxed()
}

/// Any body [`body_spec`] makes, most of its number fields and scalar
/// elements given a `piecewise` conversion (IR 2.6, §7.1) in the units
/// they had, a composite's members too. What's drawn for them comes after
/// the body, one pick for each field in the order [`each_field`] visits
/// them, so [`body_spec`] makes what it made before them, seed for seed.
pub(super) fn pieced_body_spec() -> BoxedStrategy<BodySpec> {
    body_spec()
        .prop_flat_map(|spec| {
            let mut picks = Vec::new();
            let mut counted = spec.clone();
            each_field(&mut counted, &mut |field, _| {
                picks.push(pieces::pick(field))
            });
            (Just(spec), picks)
        })
        .prop_map(|(mut spec, picks)| {
            let mut picks = picks.into_iter();
            each_field(&mut spec, &mut |field, _| {
                pieces::pieced(field, picks.next().flatten());
            });
            spec
        })
        .boxed()
}

/// Each count field and each field that holds a string's or bytes' length
/// (§5.4) a body holds, in order, by its size in bits and its mark: in
/// structs, arrays and what runs to the end, an inner array's count field
/// too. A count field that shares the container's last is visited too,
/// though only that one is laid out.
fn each_count(spec: &mut BodySpec, visit: &mut dyn FnMut(u32, &mut Option<Box<Mark>>)) {
    fn walk(item: &mut ItemSpec, visit: &mut dyn FnMut(u32, &mut Option<Box<Mark>>)) {
        match item {
            ItemSpec::Field(field) => {
                if let Some(Length::Field { bits, .. }) = field.kind.length() {
                    visit(bits, &mut field.length_mark);
                }
            }
            ItemSpec::Array(array) => {
                if let CountSpec::Field { bits, mark, .. } = &mut array.count {
                    visit(*bits, mark);
                }
                element(&mut array.element, visit);
            }
            ItemSpec::Struct(ty) => ty.items.iter_mut().for_each(|i| walk(i, visit)),
            ItemSpec::Offset { item, .. } | ItemSpec::Conditional { item, .. } => {
                walk(item, visit);
            }
            ItemSpec::Spare(_) | ItemSpec::Alternatives(_) | ItemSpec::Checksum(_) => {}
        }
    }
    fn element(spec: &mut ElementSpec, visit: &mut dyn FnMut(u32, &mut Option<Box<Mark>>)) {
        match spec {
            ElementSpec::Scalar(_) => {}
            ElementSpec::Struct(ty) => ty.items.iter_mut().for_each(|i| walk(i, visit)),
            ElementSpec::Array(inner) => {
                if let InnerCount::Field { bits, mark, .. } = &mut inner.count {
                    visit(*bits, mark);
                }
                element(&mut inner.element, visit);
            }
        }
    }
    spec.items.iter_mut().for_each(|i| walk(i, visit));
    if let Some(Trailer::Array(array)) = &mut spec.trailer {
        element(&mut array.element, visit);
    }
}

/// A field a body reads for its raw value (§5.4), as [`each_reference`]
/// visits it.
enum Reference<'s> {
    /// A selector a condition tests, of any kind a condition compares.
    Selector(&'s mut FieldSpec),
    /// A count field or a field that holds a length, a uint: its meaning.
    Count(&'s mut Meaning),
}

/// Each field a body reads for its raw value (§5.4), in order: each
/// condition's selector, then its item; each count field, then its
/// array's elements; and the field that holds a string's or bytes'
/// length. In structs, arrays and what runs to the end. A selector or
/// count field that shares the container's last is visited too, though
/// only that one is laid out.
fn each_reference(spec: &mut BodySpec, visit: &mut dyn FnMut(Reference<'_>)) {
    fn walk(item: &mut ItemSpec, visit: &mut dyn FnMut(Reference<'_>)) {
        match item {
            ItemSpec::Field(field) => {
                if let Some(Length::Field { .. }) = field.kind.length() {
                    visit(Reference::Count(&mut field.length_meaning));
                }
            }
            ItemSpec::Array(array) => {
                if let CountSpec::Field { meaning, .. } = &mut array.count {
                    visit(Reference::Count(meaning));
                }
                element(&mut array.element, visit);
            }
            ItemSpec::Struct(ty) => ty.items.iter_mut().for_each(|i| walk(i, visit)),
            ItemSpec::Offset { item, .. } => walk(item, visit),
            ItemSpec::Conditional { when, item } => {
                visit(Reference::Selector(&mut when.field));
                walk(item, visit);
            }
            ItemSpec::Alternatives(pair) => visit(Reference::Selector(&mut pair.when.field)),
            ItemSpec::Spare(_) | ItemSpec::Checksum(_) => {}
        }
    }
    fn element(spec: &mut ElementSpec, visit: &mut dyn FnMut(Reference<'_>)) {
        match spec {
            ElementSpec::Scalar(_) => {}
            ElementSpec::Struct(ty) => ty.items.iter_mut().for_each(|i| walk(i, visit)),
            ElementSpec::Array(inner) => {
                if let InnerCount::Field { meaning, .. } = &mut inner.count {
                    visit(Reference::Count(meaning));
                }
                element(&mut inner.element, visit);
            }
        }
    }
    spec.items.iter_mut().for_each(|i| walk(i, visit));
    if let Some(Trailer::Array(array)) = &mut spec.trailer {
        element(&mut array.element, visit);
    }
}

/// The count `pick` gives an integer field, if it gives one.
fn count_of(pick: TimePick) -> Option<TimeMeaning> {
    match pick {
        TimePick::Time { integer, .. } => Some(integer),
        TimePick::Keep => None,
    }
}

/// The counts of the dimensions an array gets: none now and then, mostly
/// one or two.
fn dimensions() -> BoxedStrategy<Vec<InnerCount>> {
    prop_oneof![1 => Just(0_usize), 3 => Just(1), 2 => Just(2)]
        .prop_flat_map(|levels| vec(inner_count(), levels))
        .boxed()
}

/// An inner array's count: a fixed 1 or 2, or a count field.
fn inner_count() -> BoxedStrategy<InnerCount> {
    let field = (
        2_u32..=8,
        prop_oneof![3 => Just(1_u32), 1 => Just(2_u32)],
        0_i64..=1,
    )
        .prop_flat_map(|(bits, multiply, add)| {
            let kind = Kind::Uint(bits);
            (meaning(&kind), sentinels(&kind), any::<bool>()).prop_map(
                move |(meaning, invalid, mapped)| InnerCount::Field {
                    bits,
                    multiply,
                    add,
                    meaning,
                    invalid,
                    mapped,
                    mark: None,
                },
            )
        });
    prop_oneof![2 => (1_u32..=MOST_INNER).prop_map(InnerCount::Fixed), 1 => field].boxed()
}

/// Each array a body holds, in order, and whether it runs to the packet's
/// end: in structs, under conditions and offsets, but not the items that
/// hold a composite's members.
fn each_array(spec: &mut BodySpec, visit: &mut dyn FnMut(&mut ArraySpec, bool)) {
    // An array of structs: the arrays in its struct type first, then the
    // array, which nesting wraps the struct type in.
    fn array(array: &mut ArraySpec, to_end: bool, visit: &mut dyn FnMut(&mut ArraySpec, bool)) {
        if let ElementSpec::Struct(ty) = &mut array.element {
            ty.items.iter_mut().for_each(|i| walk(i, visit));
        }
        visit(array, to_end);
    }
    fn walk(item: &mut ItemSpec, visit: &mut dyn FnMut(&mut ArraySpec, bool)) {
        match item {
            ItemSpec::Array(inner) => array(inner, false, visit),
            ItemSpec::Struct(ty) => ty.items.iter_mut().for_each(|i| walk(i, visit)),
            ItemSpec::Offset { item: inner, .. } | ItemSpec::Conditional { item: inner, .. } => {
                walk(inner, visit);
            }
            ItemSpec::Field(_)
            | ItemSpec::Spare(_)
            | ItemSpec::Alternatives(_)
            | ItemSpec::Checksum(_) => {}
        }
    }
    let held: Vec<usize> = spec
        .composites
        .iter()
        .flat_map(|composite| composite.members.iter().map(|(item, _)| *item))
        .collect();
    for (index, item) in spec.items.iter_mut().enumerate() {
        if !held.contains(&index) {
            walk(item, visit);
        }
    }
    if let Some(Trailer::Array(trailer)) = &mut spec.trailer {
        array(trailer, true, visit);
    }
}

/// An array given more dimensions, the first of `counts` outermost: its
/// element becomes arrays of it. An array that runs to the end takes only
/// fixed ones: its elements must never be empty, or it would never end
/// (§5.2); so does an array of bools. Its samples aren't one sequence in
/// time then, so it has no interval.
fn nest(array: &mut ArraySpec, to_end: bool, counts: Vec<InnerCount>) {
    // A count that varies keeps the elements whole bytes, which a bool,
    // one bit, can't be widened to.
    let bool_element =
        matches!(&array.element, ElementSpec::Scalar(spec) if spec.kind == Kind::Bool);
    // Records get one more dimension at most: each holds entries of its
    // own.
    let levels = match array.element {
        ElementSpec::Struct(_) => 1,
        _ => 2,
    };
    let counts: Vec<InnerCount> = counts
        .into_iter()
        .filter(|count| (!to_end && !bool_element) || matches!(count, InnerCount::Fixed(_)))
        .take(levels)
        .collect();
    if counts.is_empty() {
        return;
    }
    let mut element = array.element.clone();
    for count in counts.into_iter().rev() {
        element = ElementSpec::Array(Box::new(InnerSpec { count, element }));
    }
    array.element = element;
    array.interval = None;
}

/// What a buffer may come to hold besides its value.
#[derive(Debug, Clone, Copy)]
enum BufferPick {
    Keep,
    Tag(u32),
    Terminator(u8),
}

fn buffer_pick() -> BoxedStrategy<BufferPick> {
    prop_oneof![
        1 => Just(BufferPick::Keep),
        2 => select(&[8_u32, 16][..]).prop_map(BufferPick::Tag),
        1 => any::<u8>().prop_map(BufferPick::Terminator),
    ]
    .boxed()
}

/// Each field and scalar element a body holds, in order, and whether it's
/// a field: in structs and arrays, under conditions and offsets, not the
/// alternative readings of one set of bits, whose sizes are each other's,
/// nor what runs to the end.
fn each_field(spec: &mut BodySpec, visit: &mut dyn FnMut(&mut FieldSpec, bool)) {
    fn walk(item: &mut ItemSpec, visit: &mut dyn FnMut(&mut FieldSpec, bool)) {
        match item {
            ItemSpec::Field(field) => visit(field, true),
            ItemSpec::Array(array) => {
                let mut element = &mut array.element;
                while let ElementSpec::Array(inner) = element {
                    element = &mut inner.element;
                }
                match element {
                    ElementSpec::Scalar(element) => visit(element, false),
                    ElementSpec::Struct(ty) => ty.items.iter_mut().for_each(|i| walk(i, visit)),
                    ElementSpec::Array(_) => {}
                }
            }
            ItemSpec::Struct(ty) => ty.items.iter_mut().for_each(|i| walk(i, visit)),
            ItemSpec::Offset { item: inner, .. } | ItemSpec::Conditional { item: inner, .. } => {
                walk(inner, visit);
            }
            ItemSpec::Spare(_) | ItemSpec::Alternatives(_) | ItemSpec::Checksum(_) => {}
        }
    }
    spec.items.iter_mut().for_each(|i| walk(i, visit));
}

/// A field's buffer as `pick` says: a fixed buffer with a size tag (the
/// value keeping its room), or a buffer a length field gives with a tag or
/// a terminator. A length field's buffer changes only for plain text or
/// bytes without sentinels, whose values are drawn from its length when a
/// message is made, and only where some value can then be sent.
fn buffer(field: &mut FieldSpec, entry: bool, pick: BufferPick) {
    let plain = matches!(field.meaning, Meaning::Str | Meaning::Bytes) && field.invalid.is_empty();
    let (Kind::Text { length, .. } | Kind::Bytes(length)) = &mut field.kind else {
        return;
    };
    let changed = match (*length, pick) {
        (
            Length::Fixed {
                bytes, tag: None, ..
            },
            BufferPick::Tag(bits),
        ) => Length::Fixed {
            bytes: bytes + bits / 8,
            terminator: None,
            tag: Some(bits),
        },
        (
            Length::Field {
                bits,
                multiply,
                add,
                inside: Inside::Value,
            },
            BufferPick::Tag(_) | BufferPick::Terminator(_),
        ) if entry && plain => Length::Field {
            bits,
            multiply,
            add,
            inside: match pick {
                BufferPick::Tag(tag) => Inside::Tag(tag),
                BufferPick::Terminator(byte) => Inside::Terminator(byte),
                BufferPick::Keep => Inside::Value,
            },
        },
        _ => return,
    };
    if changed.value_bytes().iter().any(|&bytes| bytes > 0) {
        *length = changed;
    }
}

/// An entry of a body or struct type: struct entries and arrays of
/// structs only while `depth` allows another level; now and then under a
/// condition. At a packet's `top` level, also at an offset (a conditional
/// one too), a pair of alternative readings, or a checksum, sometimes at
/// an offset. In a struct type an entry
/// with an offset makes the struct end, for what follows, wherever any of
/// its entries can (§5.2), so offsets there come only in fixed records
/// ([`record_spec`]), whose size is exact.
fn item_spec(depth: u32, top: bool) -> BoxedStrategy<ItemSpec> {
    let mut items = vec![
        (6, field_spec().prop_map(ItemSpec::Field).boxed()),
        (4, array_spec(depth).prop_map(ItemSpec::Array).boxed()),
        (2, (1_u32..=16).prop_map(ItemSpec::Spare).boxed()),
    ];
    if depth > 0 {
        items.push((2, type_spec(depth - 1).prop_map(ItemSpec::Struct).boxed()));
    }
    let plain = Union::new_weighted(items).boxed();
    let offset = (0_u32..=24, plain.clone()).prop_map(|(gap, item)| ItemSpec::Offset {
        gap,
        item: Box::new(item),
    });
    let gap = if top {
        proptest::option::weighted(0.4, 0_u32..=16).boxed()
    } else {
        Just(None).boxed()
    };
    let conditional = (when_spec(), plain.clone(), gap).prop_map(|(when, item, gap)| {
        let item = match gap {
            Some(gap) => ItemSpec::Offset {
                gap,
                item: Box::new(item),
            },
            None => item,
        };
        ItemSpec::Conditional {
            when,
            item: Box::new(item),
        }
    });
    if !top {
        return prop_oneof![10 => plain, 3 => conditional].boxed();
    }
    let checksum = prop_oneof![
        2 => checksum_spec().prop_map(ItemSpec::Checksum),
        1 => (0_u32..=24, checksum_spec()).prop_map(|(gap, spec)| ItemSpec::Offset {
            gap,
            item: Box::new(ItemSpec::Checksum(spec)),
        }),
    ];
    prop_oneof![
        10 => plain,
        2 => offset,
        3 => conditional,
        1 => alternatives_spec(),
        2 => checksum,
    ]
    .boxed()
}

/// A checksum of any algorithm, from the packet's start half the time.
fn checksum_spec() -> BoxedStrategy<ChecksumSpec> {
    let cover = prop_oneof![
        4 => Just(Cover::All),
        3 => any::<Index>().prop_map(Cover::From),
        1 => Just(Cover::Padding),
    ];
    (algorithm(), cover, any::<bool>())
        .prop_map(|(algorithm, cover, zero)| ChecksumSpec {
            algorithm,
            cover,
            zero,
            flipped: false,
        })
        .boxed()
}

/// Any body [`body_spec`] makes, its checksums that may have a byte order
/// of their own (CRCs and sums wider than a byte) stored three times in
/// four in the other byte order than their family's, which they name (IR
/// 2.6, §5.6). One pick for each checksum in order, the items' then the
/// one that ends the body, drawn after the body, so [`body_spec`] makes
/// what it made before, seed for seed.
pub(super) fn checksum_order_body_spec() -> BoxedStrategy<BodySpec> {
    body_spec()
        .prop_flat_map(|spec| {
            let mut counted = spec.clone();
            let count = checksums(&mut counted).len();
            (Just(spec), vec(proptest::bool::weighted(0.75), count))
        })
        .prop_map(|(mut spec, picks)| {
            for (checksum, pick) in checksums(&mut spec).into_iter().zip(picks) {
                checksum.flipped = pick && checksum.algorithm.has_order();
            }
            spec
        })
        .boxed()
}

/// A body's checksums: its items', at an offset or not, then the one that
/// ends it.
fn checksums(spec: &mut BodySpec) -> Vec<&mut ChecksumSpec> {
    let items = spec.items.iter_mut().filter_map(checksum_of);
    items.chain(spec.end.as_mut()).collect()
}

/// A top-level item's checksum, at an offset or not.
fn checksum_of(item: &mut ItemSpec) -> Option<&mut ChecksumSpec> {
    match item {
        ItemSpec::Checksum(spec) => Some(spec),
        ItemSpec::Offset { item, .. } => match item.as_mut() {
            ItemSpec::Checksum(spec) => Some(spec),
            _ => None,
        },
        _ => None,
    }
}

/// Any body [`body_spec`] makes, its packet holding its own length in a
/// field (IR 2.5, §5.1) in place of any other length: 8 to 32 bits wide,
/// `multiply` 1, 2 or 4 (1 where something runs to the end) and `add`
/// from -3 to 7. What's drawn for it comes after the body, so
/// [`body_spec`] makes what it made before it, seed for seed.
pub(super) fn length_body_spec() -> BoxedStrategy<BodySpec> {
    (body_spec(), field_length())
        .prop_map(|(mut spec, field)| {
            hold_length(&mut spec, field);
            spec
        })
        .boxed()
}

/// A packet's length field: 8 to 32 bits wide, `multiply` 1, 2 or 4 and
/// `add` from -3 to 7.
fn field_length() -> BoxedStrategy<FieldLength> {
    (
        select(&[8_u32, 16, 24, 32][..]),
        select(&[1_u32, 2, 4][..]),
        -3_i64..=7,
    )
        .prop_map(|(bits, multiply, add)| FieldLength {
            bits,
            multiply,
            add,
        })
        .boxed()
}

/// The body's packet holding its own length in `field`, in place of any
/// other length: `multiply` 1 where something runs to the end.
fn hold_length(spec: &mut BodySpec, field: FieldLength) {
    let multiply = if spec.trailer.is_some() {
        1
    } else {
        field.multiply
    };
    spec.length = LengthSpec::Field(FieldLength { multiply, ..field });
}

/// No length half the time, else `exact` or `at_least`.
fn length_spec() -> BoxedStrategy<LengthSpec> {
    prop_oneof![
        2 => Just(LengthSpec::None),
        1 => (0_u32..=2, 0..=MOST_ELEMENTS)
            .prop_map(|(slack, fill)| LengthSpec::Exact { slack, fill }),
        1 => any::<Index>().prop_map(LengthSpec::AtLeast),
    ]
    .boxed()
}

/// Kinds of a fixed size: numbers, and text and bytes of a fixed length.
fn fixed_kind() -> BoxedStrategy<Kind> {
    prop_oneof![
        3 => (1_u32..=64).prop_map(Kind::Uint),
        3 => (1_u32..=64).prop_map(|bits| Kind::Int(bits, Form::TwosComplement)),
        1 => (2_u32..=64, select(&[Form::SignMagnitude, Form::OnesComplement][..]))
            .prop_map(|(bits, form)| Kind::Int(bits, form)),
        2 => select(&[32_u32, 64][..]).prop_map(Kind::Float),
        1 => (1_u32..=8).prop_map(|bytes| Kind::Text {
            length: Length::fixed(bytes),
            text: Text::Ascii,
        }),
        1 => (1_u32..=8).prop_map(|bytes| Kind::Bytes(Length::fixed(bytes))),
    ]
    .boxed()
}

/// A fixed record: one to four fields of a fixed size (bools too), each
/// after the first at an offset 0 to 16 bits past where it would start.
/// Its size is exact, so a struct of it ends at one place within a byte.
fn record_spec() -> BoxedStrategy<TypeSpec> {
    let kinds = prop_oneof![4 => fixed_kind(), 1 => Just(Kind::Bool)].boxed();
    (
        spec_of(kinds.clone()),
        vec((0_u32..=16, spec_of(kinds)), 0..=3),
    )
        .prop_map(|(first, rest)| TypeSpec {
            items: once(ItemSpec::Field(first))
                .chain(rest.into_iter().map(|(gap, spec)| ItemSpec::Offset {
                    gap,
                    item: Box::new(ItemSpec::Field(spec)),
                }))
                .collect(),
        })
        .boxed()
}

/// Two fixed-size fields, no bools, reading the same bits: under a test
/// and its `not`, or, on an unsigned selector, equal to two values.
fn alternatives_spec() -> BoxedStrategy<ItemSpec> {
    let kinds = fixed_kind();
    (
        when_spec(),
        spec_of(kinds.clone()),
        spec_of(kinds),
        any::<bool>(),
        any::<u64>(),
    )
        .prop_map(|(mut when, first, second, values, picked)| {
            let other = match when.selector {
                Selector::Uint(bits) if values => {
                    let a = i128::from(picked % (1 << bits));
                    let b = (a + 1) % (1 << bits);
                    when.test = Test::Compare(Op::Eq, Operand::Int(a));
                    Test::Compare(Op::Eq, Operand::Int(b))
                }
                _ => Test::Not(Box::new(when.test.clone())),
            };
            ItemSpec::Alternatives(Box::new(Alternatives {
                when,
                other,
                first,
                second,
            }))
        })
        .boxed()
}

/// An array of a fixed count (now and then none) or one from a field.
fn array_spec(depth: u32) -> BoxedStrategy<ArraySpec> {
    let count = prop_oneof![
        3 => prop_oneof![1 => Just(0_u32), 8 => 1_u32..=4].prop_map(CountSpec::Fixed),
        2 => count_field(),
    ];
    count
        .prop_flat_map(move |count| {
            let varying = !matches!(count, CountSpec::Fixed(_));
            (Just(count), element_spec(depth, varying))
        })
        .prop_flat_map(|(count, element)| (Just(count), interval_for(&element), Just(element)))
        .prop_map(|(count, interval, element)| ArraySpec {
            count,
            element,
            interval,
        })
        .boxed()
}

/// An array, string or bytes that runs to the end of the packet. More of
/// its arrays are of records than elsewhere: one more record, cut short,
/// fails at what it holds, an array or padding as well as a field.
fn trailer_spec() -> BoxedStrategy<Trailer> {
    let element = prop_oneof![
        2 => element_spec(1, true),
        1 => type_spec(0).prop_map(ElementSpec::Struct),
    ];
    let array = element
        .prop_flat_map(|element| (interval_for(&element), Just(element)))
        .prop_map(|(interval, element)| {
            Trailer::Array(ArraySpec {
                count: CountSpec::Remaining,
                element,
                interval,
            })
        });
    // Terminated strings and bytes, often: one more element of them, cut
    // short, finds no terminator.
    let kinds = prop_oneof![
        3 => (select(&[Text::Utf8, Text::Ascii, Text::Latin1][..]), any::<u8>())
            .prop_map(|(text, byte)| Kind::Text { length: Length::Terminated(byte), text }),
        1 => any::<u8>().prop_map(|byte| Kind::Bytes(Length::Terminated(byte))),
    ];
    let terminated = spec_of(kinds.boxed()).prop_map(|spec| {
        Trailer::Array(ArraySpec {
            count: CountSpec::Remaining,
            element: ElementSpec::Scalar(spec),
            interval: None,
        })
    });
    prop_oneof![
        3 => array,
        1 => terminated,
        1 => spec_of(remaining_kind()).prop_map(Trailer::Field),
    ]
    .boxed()
}

/// A count field: 2 to 16 bits, scaled now and then. An array that would
/// share the last one takes a negative `add` a third of the time, so a
/// raw value can give the arrays before it a count and it none.
fn count_field() -> BoxedStrategy<CountSpec> {
    (
        2_u32..=16,
        prop_oneof![3 => Just(1_u32), 1 => 2_u32..=3],
        proptest::bool::weighted(0.6),
        any::<bool>(),
    )
        .prop_flat_map(|(bits, multiply, share, mapped)| {
            let add = if share {
                prop_oneof![Just(0_i64), -2_i64..=-1, 1_i64..=2].boxed()
            } else {
                prop_oneof![3 => Just(0_i64), 1 => -2_i64..=2].boxed()
            };
            let kind = Kind::Uint(bits);
            (add, meaning(&kind), sentinels(&kind)).prop_map(move |(add, meaning, invalid)| {
                CountSpec::Field {
                    bits,
                    multiply,
                    add,
                    share,
                    meaning,
                    invalid,
                    mapped,
                    mark: None,
                }
            })
        })
        .boxed()
}

/// An array's element: a scalar, not a bool if the count varies (a varying
/// count keeps whole bytes, and a bool is one bit), or a struct while
/// `depth` allows another level.
fn element_spec(depth: u32, varying: bool) -> BoxedStrategy<ElementSpec> {
    // Integers narrower than a byte, often: bit-packed elements, and
    // little-endian ones that must each sit inside a byte.
    let kinds = prop_oneof![
        3 => kind(Slot::Element { varying }),
        1 => (1_u32..=7).prop_map(Kind::Uint),
        1 => (1_u32..=7).prop_map(|bits| Kind::Int(bits, Form::TwosComplement)),
        1 => (2_u32..=7, select(&[Form::SignMagnitude, Form::OnesComplement][..]))
            .prop_map(|(bits, form)| Kind::Int(bits, form)),
    ];
    let scalar = spec_of(kinds.boxed()).prop_map(ElementSpec::Scalar);
    if depth == 0 {
        return scalar.boxed();
    }
    prop_oneof![
        2 => scalar,
        1 => type_spec(depth - 1).prop_map(ElementSpec::Struct),
    ]
    .boxed()
}

/// A struct type: a field, then up to three entries more; or a fixed
/// record.
fn type_spec(depth: u32) -> BoxedStrategy<TypeSpec> {
    let general =
        (field_spec(), vec(item_spec(depth, false), 0..=3)).prop_map(|(first, rest)| TypeSpec {
            items: once(ItemSpec::Field(first)).chain(rest).collect(),
        });
    prop_oneof![4 => general, 1 => record_spec()].boxed()
}

/// An interval between samples, sometimes, for mapped scalar elements.
fn interval_for(element: &ElementSpec) -> BoxedStrategy<Option<f64>> {
    match element {
        ElementSpec::Scalar(spec) if spec.mapped => {
            proptest::option::weighted(0.35, interval()).boxed()
        }
        _ => Just(None).boxed(),
    }
}

// ---- Laid out -------------------------------------------------------------

/// A body's or struct type's entry, laid out: where it is when it says,
/// when it's present, and what it reads.
#[derive(Debug, Clone)]
pub(super) struct Entry {
    /// Its `offset_bits`, from its container's start: a packet's, for a
    /// body's entries.
    offset: Option<u64>,
    /// Present only when this holds (§5.4).
    when: Option<Condition>,
    node: Node,
}

/// What an entry reads.
#[derive(Debug, Clone)]
pub(super) enum Node {
    Padding(u64),
    Field(Placed),
    Array(ArrayNode),
    Struct(StructNode),
    Checksum(ChecksumNode),
}

/// A checksum (§5.6), at a packet's top level, on a byte.
#[derive(Debug, Clone)]
pub(super) struct ChecksumNode {
    name: String,
    algorithm: Algorithm,
    /// The first bit it covers, a byte boundary: spelled as `from_bits`
    /// when `spelled`, even at 0.
    from: u64,
    spelled: bool,
    /// Where it is in every message, when its position is static (§5.2):
    /// decoding verifies it before it reads any entry then.
    fixed: Option<u64>,
    /// After what runs to the end (IR 2.5), the bits from its start to the
    /// packet's end, which give it a static position counted back from
    /// there: decoding verifies it before it reads any entry too, after
    /// those at static positions, where that's at or past `earliest`
    /// (§5.6).
    back: Option<u64>,
    /// The earliest it starts (§5.6): where its offset puts it, or where
    /// the entries before it end at their smallest.
    earliest: u64,
    /// Whether a CRC's or a sum's value is stored little-endian: its
    /// family's order, or with `flipped` the other, which it names.
    little: bool,
    flipped: bool,
    /// Whether an `iso8473` checksum that computes 0xFFFF holds 0x0000.
    zero: bool,
    /// Whether the byte right before it is padding it covers, written as
    /// 0 rather than noise: over that byte alone, an `iso8473` checksum
    /// computes 0xFFFF.
    padded: bool,
}

impl ChecksumNode {
    /// It as decoding verifies it, at `at` and named by `path`.
    fn check(&self, path: &str, at: u64) -> Check {
        Check {
            path: path.to_string(),
            from: self.from,
            at,
            algorithm: self.algorithm.clone(),
            little: self.little,
        }
    }
}

/// The checksums at static positions (§5.2), in order of position, each
/// with where it is.
fn fixed_sums(entries: &[Entry]) -> Vec<(&ChecksumNode, u64)> {
    let mut fixed: Vec<(&ChecksumNode, u64)> = entries
        .iter()
        .filter_map(|entry| match &entry.node {
            Node::Checksum(node) => node.fixed.map(|at| (node, at)),
            _ => None,
        })
        .collect();
    fixed.sort_by_key(|(_, at)| *at);
    fixed
}

/// The checksums decoding verifies before it reads any entry (§5.6), in
/// order of position.
pub(super) fn fixed_checks(entries: &[Entry]) -> Vec<Check> {
    fixed_sums(entries)
        .into_iter()
        .map(|(node, at)| node.check(&node.name, at))
        .collect()
}

/// The checksums after what runs to the end (IR 2.5), in order of
/// position, each with the bits from its start to the packet's end and
/// its earliest start: decoding verifies them next, where they're at or
/// past it (§5.6). Each check's `at` is left at 0, for the payload's
/// length to place.
pub(super) fn end_checks(entries: &[Entry]) -> Vec<(Check, u64, u64)> {
    entries
        .iter()
        .filter_map(|entry| match &entry.node {
            Node::Checksum(node) => node
                .back
                .map(|back| (node.check(&node.name, 0), back, node.earliest)),
            _ => None,
        })
        .collect()
}

/// The entries of a container that its values say are present, each with
/// its value: padding and absent entries left out.
fn present<'e>(
    entries: &'e [Entry],
    record: &'e [(String, Raw)],
) -> impl Iterator<Item = (&'e Entry, &'e (String, Raw))> {
    entries
        .iter()
        .filter(|entry| !matches!(entry.node, Node::Padding(_)))
        .filter(move |entry| entry.when.as_ref().is_none_or(|when| when.holds(record)))
        .zip(record)
}

#[derive(Debug, Clone)]
pub(super) struct ArrayNode {
    name: String,
    count: Counted,
    element: ElementNode,
    interval: Option<f64>,
}

#[derive(Debug, Clone)]
enum Counted {
    Fixed(u32),
    Field {
        field: String,
        multiply: u32,
        add: i64,
    },
    Remaining,
}

#[derive(Debug, Clone)]
enum ElementNode {
    Scalar(Placed),
    Struct(TypeNode),
    /// Arrays of an element: an array of arrays.
    Array(Box<InnerNode>),
}

impl ElementNode {
    /// What the innermost arrays hold: this element, unless it's arrays.
    fn innermost(&self) -> &ElementNode {
        let mut element = self;
        while let ElementNode::Array(inner) = element {
            element = &inner.element;
        }
        element
    }
}

/// An array that is an element of another, laid out: its count, fixed or
/// from a field of the entry's container, and its elements.
#[derive(Debug, Clone)]
struct InnerNode {
    count: Counted,
    element: ElementNode,
}

impl ArrayNode {
    /// Each of its dimensions' counts: its own, then each inner level's.
    fn counts(&self) -> Vec<&Counted> {
        let mut counts = vec![&self.count];
        let mut element = &self.element;
        while let ElementNode::Array(inner) = element {
            counts.push(&inner.count);
            element = &inner.element;
        }
        counts
    }
}

/// A struct type, laid out from its own start.
#[derive(Debug, Clone)]
pub(super) struct TypeNode {
    name: String,
    entries: Vec<Entry>,
}

#[derive(Debug, Clone)]
pub(super) struct StructNode {
    name: String,
    ty: TypeNode,
}

/// A packet's body, laid out.
#[derive(Debug, Clone)]
pub(super) struct Body {
    /// Where it starts, in every message.
    pub(super) start: u64,
    pub(super) entries: Vec<Entry>,
    /// Its struct types, for the set.
    types: Vec<TypeNode>,
    composites: Vec<CompositeNode>,
    /// The order the packet lists its composites in.
    listed: Vec<usize>,
    /// The furthest bit a message reaches.
    pub(super) most_bits: u64,
    /// Its packet's `length` (§5.1), if it has one.
    pub(super) length: Option<PacketLength>,
    /// For a packet of exact length ending in what runs to the end: the
    /// elements or bytes each message gives it.
    fill: Option<u32>,
    /// Where entries follow what runs to the end (IR 2.5): its index among
    /// the entries, and the bits they take.
    pub(super) trailing: Option<(usize, u64)>,
}

/// A packet's `length` (§5.1), in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PacketLength {
    pub(super) bytes: u32,
    pub(super) exact: bool,
}

/// How a body's params and struct types are named, and the types laid
/// out so far.
struct Names {
    packet: String,
    params: String,
    types: Vec<TypeNode>,
}

/// Lays a body out from bit `start`, in a family of the given byte order.
/// Its entries are named `f0`, `f1` and on, and their params and struct
/// types after the packet's.
pub(super) fn lay_out(
    spec: BodySpec,
    little: bool,
    start: u64,
    packet: &str,
    params: &str,
) -> Body {
    let mut names = Names {
        packet: packet.to_string(),
        params: params.to_string(),
        types: Vec::new(),
    };
    let mut placer = Placer::new(little, start, params.to_string());
    for (position, item) in spec.items.into_iter().enumerate() {
        placer.item(format!("f{position}"), item, &mut names);
    }
    if let Some(end) = spec.end {
        placer.checksum("check".into(), end);
    }
    // Where every message's bytes are known up to what runs to the end.
    let exact = placer.exact;
    let placed = match spec.trailer {
        Some(Trailer::Array(trailer)) => {
            placer.array("rest".into(), trailer, None, &mut names);
            true
        }
        Some(Trailer::Field(trailer)) => {
            placer.field("rest".into(), trailer, None);
            true
        }
        None => false,
    };
    // Where what runs to the end starts, or where the last entry ends.
    let at = placer.at;
    let rest = placer.entries.len().checked_sub(1).filter(|_| placed);
    // What follows what runs to the end, ending on a byte, as it does.
    let mut trailing = None;
    if let Some(rest) = rest.filter(|_| !spec.trailing.is_empty()) {
        for (position, item) in spec.trailing.into_iter().enumerate() {
            placer.item(format!("t{position}"), item, &mut names);
        }
        placer.pad_to_byte();
        let bits = placer.at - at;
        let mut left = bits;
        for entry in placer.entries.iter_mut().skip(rest + 1) {
            if let Node::Checksum(node) = &mut entry.node {
                node.back = Some(left);
            }
            left -= exact_node(&entry.node).unwrap_or(0);
        }
        trailing = Some((rest, bits));
    }
    let entries = placer.entries;
    let trailing_bits = trailing.map_or(0, |(_, bits)| bits);
    let ending = rest.and_then(|rest| entries.get(rest));
    let (length, fill) = packet_length(
        spec.length,
        ending,
        &entries,
        exact,
        (at, trailing_bits),
        start,
    );
    let composites = spec
        .composites
        .into_iter()
        .enumerate()
        .filter_map(|(index, composite)| {
            resolve(composite, &format!("{params}.c{index}"), &entries)
        })
        .collect();
    let most_bits = extent(&entries, 0, start, Bound::Most);
    Body {
        start,
        entries,
        types: names.types,
        composites,
        listed: spec.listed,
        most_bits,
        length,
        fill,
        trailing,
    }
}

/// The packet's `length` as `spec` asks for it, and what a message fills
/// what runs to its end with, for entries ending at `at` (where what runs
/// to the end, `ending`, starts, if something does, with `trailing` bits
/// after it) from `start`. `exact` only where `exact` says every entry
/// before what runs to the end has a static position and an exact size,
/// and only for elements of an exact size, so each message's bytes are
/// known and validation finds every entry inside the length. Elsewhere
/// `at_least`, at most the least a message reaches.
fn packet_length(
    spec: LengthSpec,
    ending: Option<&Entry>,
    entries: &[Entry],
    exact: bool,
    (at, trailing): (u64, u64),
    start: u64,
) -> (Option<PacketLength>, Option<u32>) {
    let least = least_reach(entries, start).div_ceil(8);
    let least = u32::try_from(least).unwrap_or(u32::MAX).max(1);
    let at_least = |bytes: u32| {
        let length = PacketLength {
            bytes: bytes.max(1),
            exact: false,
        };
        (Some(length), None)
    };
    let exactly = |bits: u64| {
        let bytes = u32::try_from(bits.div_ceil(8)).unwrap_or(u32::MAX);
        Some(PacketLength { bytes, exact: true })
    };
    let (slack, fill) = match spec {
        LengthSpec::None | LengthSpec::Field(_) => return (None, None),
        LengthSpec::AtLeast(index) => {
            let bytes = index.index(least as usize) + 1;
            return at_least(u32::try_from(bytes).unwrap_or(least));
        }
        LengthSpec::Exact { slack, .. } if !exact => return at_least(least.saturating_sub(slack)),
        LengthSpec::Exact { slack, fill } => (slack, fill),
    };
    match ending.map(|entry| &entry.node) {
        Some(Node::Array(array)) if matches!(array.count, Counted::Remaining) => {
            match exact_bits(&array.element) {
                Some(each) => (exactly(at + u64::from(fill) * each + trailing), Some(fill)),
                None => at_least(least.saturating_sub(slack)),
            }
        }
        Some(Node::Field(field)) if field.kind.length() == Some(Length::Remaining) => {
            (exactly(at + 8 * u64::from(fill) + trailing), Some(fill))
        }
        _ => (exactly(at + 8 * u64::from(slack)), None),
    }
}

/// The least a message's body reaches, from `start` (§5.2): where its
/// unconditional entries end, at their least, those with an offset placed
/// at it.
fn least_reach(entries: &[Entry], start: u64) -> u64 {
    let mut at = start;
    let mut furthest = start;
    for entry in entries {
        if let Some(offset) = entry.offset {
            at = offset;
        }
        if entry.when.is_some() {
            continue;
        }
        at += node_bits(&entry.node, Bound::Least);
        furthest = furthest.max(at);
    }
    furthest
}

/// Places entries one after another (§5.2), or at offsets. `at` is where
/// the next entry starts, exactly while `exact` holds: until something
/// whose size varies, or that may be absent. After that only `at` modulo 8
/// is known, which is exact anyway, since what varies is whole bytes.
struct Placer {
    little: bool,
    /// Where the container's entries start.
    start: u64,
    at: u64,
    /// Whether `at` is where the next entry starts in every message.
    exact: bool,
    /// Whether the next entry is placed at an explicit offset: `at`.
    pending_offset: bool,
    /// What this container's params' names start with.
    params: String,
    entries: Vec<Entry>,
    counts: Vec<CountField>,
    /// The container's selector and flag fields, and their kinds.
    selectors: Vec<(String, Selector)>,
}

/// A container's count field, and the scales, `(multiply, add)`, of the
/// arrays it counts.
struct CountField {
    name: String,
    bits: u32,
    scales: Vec<(u32, i64)>,
}

impl Placer {
    fn new(little: bool, at: u64, params: String) -> Placer {
        Placer {
            little,
            start: at,
            at,
            exact: true,
            pending_offset: false,
            params,
            entries: Vec::new(),
            counts: Vec::new(),
            selectors: Vec::new(),
        }
    }

    /// Adds an entry at `at`, which it doesn't move: at an explicit offset
    /// if one is pending, and under `when`. A pending offset goes on the
    /// first entry an item adds, which may be its selector, count or
    /// length field or padding: the item's entries move together. A
    /// conditional entry is whole bytes, so what follows starts at one
    /// place within a byte whether it's there or not; one that can't be is
    /// always there. What follows an entry without an exact size, or with
    /// a condition, has no static position (§5.2).
    fn push(&mut self, node: Node, when: Option<Condition>) {
        let whole = node_bits(&node, Bound::Least).is_multiple_of(8)
            && node_bits(&node, Bound::Most).is_multiple_of(8);
        let entry = Entry {
            offset: std::mem::take(&mut self.pending_offset).then_some(self.at),
            when: when.filter(|_| whole),
            node,
        };
        if entry.when.is_some() || exact_node(&entry.node).is_none() {
            self.exact = false;
        }
        self.entries.push(entry);
    }

    /// The earliest the next entry can start: what's before it at its
    /// least, conditional entries absent. Unlike `at`, which counts them
    /// present.
    fn least_at(&self) -> u64 {
        let mut at = self.start;
        for entry in &self.entries {
            if let Some(offset) = entry.offset {
                at = offset;
            }
            if entry.when.is_none() {
                at += node_bits(&entry.node, Bound::Least);
            }
        }
        at
    }

    fn pad_to_byte(&mut self) {
        let skip = (8 - self.at % 8) % 8;
        if skip > 0 {
            self.push(Node::Padding(skip), None);
            self.at += skip;
        }
    }

    fn item(&mut self, name: String, item: ItemSpec, names: &mut Names) {
        self.place(name, item, None, names);
    }

    /// Places an item, under `when` if given.
    fn place(&mut self, name: String, item: ItemSpec, when: Option<Condition>, names: &mut Names) {
        match item {
            ItemSpec::Field(spec) => self.field(name, spec, when),
            ItemSpec::Array(spec) => self.array(name, spec, when, names),
            ItemSpec::Struct(spec) => {
                let whole = when.is_some();
                let ty = struct_type(self.little, spec, false, false, whole, names);
                if needs_byte(&ty.entries) {
                    self.pad_to_byte();
                }
                let bits = least_bits(&ty.entries);
                self.push(Node::Struct(StructNode { name, ty }), when);
                self.at += bits;
            }
            ItemSpec::Spare(bits) => {
                let bits = if when.is_some() {
                    bits.div_ceil(8) * 8
                } else {
                    bits
                };
                self.push(Node::Padding(u64::from(bits)), when);
                self.at += u64::from(bits);
            }
            // Only where the position before it is known: an offset past
            // what may vary would have to clear its largest size.
            ItemSpec::Offset { gap, item } => {
                if self.exact {
                    self.at += u64::from(gap);
                    self.pending_offset = true;
                }
                self.place(name, *item, when, names);
                self.pending_offset = false;
            }
            ItemSpec::Conditional { when: spec, item } => {
                let field = self.selector(&name, "sel", spec.selector, spec.field, spec.share);
                let condition = Condition {
                    field,
                    test: spec.test,
                };
                self.place(name, *item, Some(condition), names);
            }
            ItemSpec::Alternatives(pair) => {
                let Alternatives {
                    when,
                    other,
                    first,
                    second,
                } = *pair;
                self.alternatives(&name, when, other, first, second);
            }
            // Never under a condition: a checksum is always there.
            ItemSpec::Checksum(spec) => self.checksum(name, spec),
        }
    }

    /// A checksum (§5.6), on a byte: at an offset if one is pending, which
    /// is rounded up to a byte so the checksum, or the padding it covers,
    /// takes it. It covers the packet from its start, from a byte before
    /// where it starts at the earliest, or a byte of padding before it. Its
    /// position is static when what's before it has static positions and
    /// exact sizes, or it has an offset (§5.2).
    fn checksum(&mut self, name: String, spec: ChecksumSpec) {
        if self.pending_offset {
            self.at = self.at.next_multiple_of(8);
        } else {
            self.pad_to_byte();
        }
        if let Cover::Padding = spec.cover {
            self.push(Node::Padding(8), None);
            self.at += 8;
        }
        // The earliest it starts: where its offset puts it, if it has one.
        let least = if self.pending_offset {
            self.at
        } else {
            self.least_at()
        };
        let from = match spec.cover {
            Cover::All => None,
            // A body starts after the packet's id, so there's a byte to
            // pick; were there none, validation would refuse the layout.
            Cover::From(index) => {
                let bytes = usize::try_from(least / 8).unwrap_or(0);
                Some(8 * index.index(bytes.max(1)) as u64)
            }
            Cover::Padding => Some(least - 8),
        };
        let bits = u64::from(spec.algorithm.bits());
        let node = ChecksumNode {
            name,
            algorithm: spec.algorithm,
            from: from.unwrap_or(0),
            spelled: from.is_some(),
            fixed: self.exact.then_some(self.at),
            back: None,
            earliest: least,
            little: self.little != spec.flipped,
            flipped: spec.flipped,
            zero: spec.zero,
            padded: matches!(spec.cover, Cover::Padding),
        };
        self.push(Node::Checksum(node), None);
        self.at += bits;
    }

    /// The selector a condition tests, or the flag an `invalid_when`
    /// does: the container's last selector or flag, if `share` and it's of
    /// this kind; else a new field, named after the item with `suffix`,
    /// right before it.
    fn selector(
        &mut self,
        item: &str,
        suffix: &str,
        selector: Selector,
        spec: FieldSpec,
        share: bool,
    ) -> String {
        if share
            && let Some((name, kind)) = self.selectors.last()
            && *kind == selector
        {
            return name.clone();
        }
        let name = format!("{item}_{suffix}");
        self.field(name.clone(), spec, None);
        self.selectors.push((name.clone(), selector));
        name
    }

    /// Two fields at one offset on a byte, the first present under the
    /// test, the second under `other`, and what follows at an offset past
    /// both: the second, absent, would end where it started. Where the
    /// position isn't known, the first alone, under its test.
    fn alternatives(
        &mut self,
        name: &str,
        spec: WhenSpec,
        other: Test,
        first: FieldSpec,
        second: FieldSpec,
    ) {
        let field = self.selector(name, "sel", spec.selector, spec.field, spec.share);
        let first_when = Condition {
            field: field.clone(),
            test: spec.test,
        };
        if !self.exact {
            self.field(format!("{name}_a"), first, Some(first_when));
            return;
        }
        self.pad_to_byte();
        let start = self.at;
        self.pending_offset = true;
        self.field(format!("{name}_a"), first, Some(first_when));
        let first_end = self.at;
        self.at = start;
        self.pending_offset = true;
        let second_when = Condition { field, test: other };
        self.field(format!("{name}_b"), second, Some(second_when));
        self.at = self.at.max(first_end);
        self.pending_offset = true;
        self.exact = true;
    }

    /// A field: strings and bytes start on a byte, after the field that
    /// holds their length if one does; little-endian numbers that span
    /// bytes are whole bytes on byte boundaries (widened if need be); a
    /// byte order is spelled only where it differs from the family's and
    /// matters (§2.1, §2.2, §5.4). A marked field's flag (`<field>_flag`)
    /// comes right before it, or right after it, and is always there.
    fn field(&mut self, name: String, mut spec: FieldSpec, when: Option<Condition>) {
        let mut after = None;
        let invalid_when = spec.mark.take().map(|mark| {
            let Mark { flag, test } = *mark;
            let field = match flag {
                Flag::Itself => name.clone(),
                Flag::Before {
                    selector,
                    field,
                    share,
                } => self.selector(&name, "flag", selector, field, share),
                Flag::After { selector, field } => {
                    let flag = format!("{name}_flag");
                    after = Some((flag.clone(), selector, field));
                    flag
                }
            };
            Condition { field, test }
        });
        if let Some(Length::Field { bits, .. }) = spec.kind.length() {
            let length = FieldSpec {
                kind: Kind::Uint(bits),
                meaning: (*spec.length_meaning).clone(),
                invalid: Vec::new(),
                flip: false,
                mapped: false,
                length_meaning: Box::new(Meaning::U64),
                mark: spec.length_mark.take(),
                length_mark: None,
            };
            self.field(length_field(&name), length, None);
        }
        let param = spec.mapped.then(|| format!("{}.{name}", self.params));
        let FieldSpec {
            mut kind,
            mut meaning,
            invalid,
            flip,
            ..
        } = spec;
        // A conditional number is whole bytes (see `push`).
        if when.is_some() && kind.ordered() && kind.bits() % 8 != 0 {
            (kind, meaning) = widened(&kind, meaning);
        }
        let mut little = self.little;
        let mut explicit = false;
        if flip && (kind.ordered() || kind.tag_ordered()) {
            little = !self.little;
            explicit = true;
        }
        let ordered_little = little && kind.ordered();
        if kind.on_a_byte() || (ordered_little && !inside_one_byte(self.at, kind.bits())) {
            self.pad_to_byte();
        }
        if ordered_little && !inside_one_byte(self.at, kind.bits()) && kind.bits() % 8 != 0 {
            (kind, meaning) = widened(&kind, meaning);
        }
        // Inside one byte the order doesn't apply, so it isn't spelled.
        if explicit && inside_one_byte(self.at, kind.bits()) {
            explicit = false;
            little = self.little;
        }
        let bits = kind.bits();
        self.push(
            Node::Field(Placed {
                name,
                param,
                kind,
                meaning,
                invalid,
                little,
                explicit,
                invalid_when: invalid_when.map(Box::new),
            }),
            when,
        );
        self.at += u64::from(bits);
        if let Some((flag, selector, spec)) = after {
            self.field(flag.clone(), spec, None);
            self.selectors.push((flag, selector));
        }
    }

    /// An array (§5.2), after its count field. A remaining count starts it
    /// on a byte, since it reads to the packet's end. A conditional one has
    /// whole-byte elements, as one whose count varies does.
    fn array(&mut self, name: String, spec: ArraySpec, when: Option<Condition>, names: &mut Names) {
        let count = match spec.count {
            CountSpec::Fixed(count) => Counted::Fixed(count),
            CountSpec::Remaining => {
                self.pad_to_byte();
                Counted::Remaining
            }
            CountSpec::Field {
                bits,
                multiply,
                add,
                share,
                meaning,
                invalid,
                mapped,
                mark,
            } => Counted::Field {
                field: self.count_field(
                    &name,
                    (multiply, add),
                    share,
                    FieldSpec {
                        kind: Kind::Uint(bits),
                        meaning,
                        invalid,
                        flip: false,
                        mapped,
                        length_meaning: Box::new(Meaning::U64),
                        mark,
                        length_mark: None,
                    },
                ),
                multiply,
                add,
            },
        };
        let fixed = match count {
            Counted::Fixed(count) => Some(count),
            Counted::Field { .. } | Counted::Remaining => None,
        };
        // Every innermost element of an array of arrays follows the one
        // before, so with every count fixed they're one run of elements;
        // validation checks element 0 of each level even for a count of 0
        // (§5.2), so each level counts at least one.
        let shaped = fixed
            .zip(fixed_elements(&spec.element))
            .map(|(count, each)| match &spec.element {
                ElementSpec::Array(_) => count.max(1).saturating_mul(each),
                _ => count,
            })
            .filter(|_| when.is_none());
        let element = self.element_node(&name, spec.element, 1, shaped, names);
        let bits = fixed.map_or(0, |count| {
            u64::from(count) * element_bits(&element, Bound::Least)
        });
        self.push(
            Node::Array(ArrayNode {
                name,
                count,
                element,
                interval: spec.interval,
            }),
            when,
        );
        self.at += bits;
    }

    /// An array's element: an array of arrays' inner arrays, their count
    /// fields placed before the entry, the outermost first (`level` 1),
    /// then what the innermost hold, `shaped` as [`Placer::element`] takes
    /// it: every innermost element's count when it's fixed.
    fn element_node(
        &mut self,
        array: &str,
        spec: ElementSpec,
        level: usize,
        shaped: Option<u32>,
        names: &mut Names,
    ) -> ElementNode {
        match spec {
            ElementSpec::Scalar(spec) => ElementNode::Scalar(self.element(array, spec, shaped)),
            ElementSpec::Struct(spec) => {
                let ty = struct_type(self.little, spec, true, shaped.is_none(), false, names);
                if needs_byte(&ty.entries) {
                    self.pad_to_byte();
                }
                ElementNode::Struct(ty)
            }
            ElementSpec::Array(nested) => {
                let count = self.inner_count(array, level, nested.count);
                let element = self.element_node(array, nested.element, level + 1, shaped, names);
                ElementNode::Array(Box::new(InnerNode { count, element }))
            }
        }
    }

    /// An inner array's count: fixed, or from a count field of its own,
    /// named after the array and the level, right before the entry.
    fn inner_count(&mut self, array: &str, level: usize, count: InnerCount) -> Counted {
        match count {
            InnerCount::Fixed(count) => Counted::Fixed(count),
            InnerCount::Field {
                bits,
                multiply,
                add,
                meaning,
                invalid,
                mapped,
                mark,
            } => {
                let name = format!("{array}_n{level}");
                let spec = FieldSpec {
                    kind: Kind::Uint(bits),
                    meaning,
                    invalid,
                    flip: false,
                    mapped,
                    length_meaning: Box::new(Meaning::U64),
                    mark,
                    length_mark: None,
                };
                self.field(name.clone(), spec, None);
                Counted::Field {
                    field: name,
                    multiply,
                    add,
                }
            }
        }
    }

    /// A scalar element, its array starting at the next position. Its byte
    /// order is spelled only at 16 bits and more, which never sit inside
    /// one byte. A varying count, or a little-endian number that can't sit
    /// inside one byte wherever an element starts, takes whole bytes; text,
    /// bytes and little-endian whole bytes start the array on a byte.
    fn element(&mut self, array: &str, spec: FieldSpec, fixed: Option<u32>) -> Placed {
        let param = spec.mapped.then(|| format!("{}.{array}", self.params));
        let FieldSpec {
            mut kind,
            mut meaning,
            invalid,
            flip,
            ..
        } = spec;
        let mut little = self.little;
        let mut explicit = false;
        if flip && ((kind.ordered() && kind.bits() >= 16) || kind.tag_ordered()) {
            little = !little;
            explicit = true;
        }
        let bits = kind.bits();
        if kind.ordered() && bits % 8 != 0 {
            let widen = match fixed {
                None => true,
                Some(_) if !little => false,
                Some(_) if bits > 8 => true,
                Some(count) => {
                    if !narrow_fits(self.at, bits, count) {
                        self.pad_to_byte();
                    }
                    !narrow_fits(self.at, bits, count)
                }
            };
            if widen {
                (kind, meaning) = widened(&kind, meaning);
            }
        }
        if kind.on_a_byte() || (kind.ordered() && little && kind.bits() % 8 == 0) {
            self.pad_to_byte();
        }
        Placed {
            name: array.to_string(),
            param,
            kind,
            meaning,
            invalid,
            little,
            explicit,
            invalid_when: None,
        }
    }

    /// The count field for an array: the container's last, if `share` and
    /// it can hold values that give every array it counts, this one too, a
    /// count of 0 to [`MOST_ELEMENTS`]; else a new one, named after the
    /// array, right before it.
    fn count_field(
        &mut self,
        array: &str,
        scale: (u32, i64),
        share: bool,
        spec: FieldSpec,
    ) -> String {
        if share && let Some(last) = self.counts.last_mut() {
            let mut scales = last.scales.clone();
            scales.push(scale);
            if raw_range(last.bits, &scales).is_some() {
                last.scales = scales;
                return last.name.clone();
            }
        }
        let name = format!("{array}_n");
        let bits = spec.kind.bits();
        self.field(name.clone(), spec, None);
        // Placed in a little-endian family, it may have been widened. A
        // flag may follow it.
        let bits = self
            .entries
            .iter()
            .rev()
            .find_map(|entry| match &entry.node {
                Node::Field(field) if field.name == name => Some(field.kind.bits()),
                _ => None,
            })
            .unwrap_or(bits);
        self.counts.push(CountField {
            name: name.clone(),
            bits,
            scales: vec![scale],
        });
        name
    }
}

/// The same kind of integer in whole bytes, and its meaning. Widening
/// keeps every value, state, point and sentinel it held, but an i64 param
/// takes a uint of at most 63 bits.
fn widened(kind: &Kind, meaning: Meaning) -> (Kind, Meaning) {
    let kind = kind.widened(kind.bits().div_ceil(8) * 8);
    let meaning = if kind == Kind::Uint(64) && meaning == Meaning::I64 {
        Meaning::U64
    } else {
        meaning
    };
    (kind, meaning)
}

/// How many innermost elements one element holds where validation checks
/// them, when every inner array's count is fixed (each at least 1): 1 for
/// an element that isn't an array.
fn fixed_elements(element: &ElementSpec) -> Option<u32> {
    match element {
        ElementSpec::Scalar(_) | ElementSpec::Struct(_) => Some(1),
        ElementSpec::Array(inner) => match inner.count {
            InnerCount::Fixed(count) => fixed_elements(&inner.element)?.checked_mul(count.max(1)),
            InnerCount::Field { .. } => None,
        },
    }
}

/// Whether little-endian elements of `bits`, under a byte, each sit inside
/// one byte from `start` on, `count` of them (§5.2 checks element 0 even
/// for a count of 0).
fn narrow_fits(start: u64, bits: u32, count: u32) -> bool {
    (0..u64::from(count.max(1))).all(|k| inside_one_byte(start + k * u64::from(bits), bits))
}

/// A struct type laid out from its own start (§5.2: places within a byte
/// inside it count from 0), named and kept for the set. As an array's
/// element it's padded to whole bytes when it needs a byte start (each
/// element does then), when the count varies, or when its own size does:
/// §5.2 counts every residue after elements whose size varies, unless
/// they're whole bytes. A conditional struct is padded to whole bytes too
/// (`whole`).
fn struct_type(
    little: bool,
    spec: TypeSpec,
    element: bool,
    varying: bool,
    whole: bool,
    names: &mut Names,
) -> TypeNode {
    let index = names.types.len();
    let name = format!("{}_t{index}", names.packet);
    // Its place is kept while the types inside it are laid out.
    names.types.push(TypeNode {
        name: name.clone(),
        entries: Vec::new(),
    });
    let mut inner = Placer::new(little, 0, format!("{}.t{index}", names.params));
    for (position, item) in spec.items.into_iter().enumerate() {
        inner.item(format!("f{position}"), item, names);
    }
    let sized = least_bits(&inner.entries) == most_bits(&inner.entries);
    if whole || (element && (varying || !sized || needs_byte(&inner.entries))) {
        inner.pad_to_byte();
    }
    let ty = TypeNode {
        name,
        entries: inner.entries,
    };
    names.types[index] = ty.clone();
    ty
}

/// Whether a struct of these entries starts on a byte (§5.2): it holds,
/// directly, in an array or in a nested struct, a string, bytes, a
/// little-endian value, or a value of at most 8 bits that names its own
/// byte order. A bool has no byte order (§2.1), so it doesn't count.
fn needs_byte(entries: &[Entry]) -> bool {
    let scalar = |field: &Placed| {
        field.kind.on_a_byte()
            || (field.kind.ordered()
                && (field.little || (field.explicit && field.kind.bits() <= 8)))
    };
    entries.iter().any(|entry| match &entry.node {
        Node::Padding(_) => false,
        Node::Field(field) => scalar(field),
        Node::Array(array) => match array.element.innermost() {
            ElementNode::Scalar(element) => scalar(element),
            ElementNode::Struct(ty) => needs_byte(&ty.entries),
            ElementNode::Array(_) => false,
        },
        Node::Struct(node) => needs_byte(&node.ty.entries),
        Node::Checksum(_) => true,
    })
}

/// Which end of a size that varies.
#[derive(Debug, Clone, Copy)]
enum Bound {
    /// Every count that varies at 0, every length at its least, every
    /// conditional entry absent.
    Least,
    /// Every count that varies at [`MOST_ELEMENTS`], every length at the
    /// most a message gives it, every conditional entry present.
    Most,
}

/// The fewest bits a struct type's entries take.
fn least_bits(entries: &[Entry]) -> u64 {
    extent(entries, 0, 0, Bound::Least)
}

/// The most bits a struct type's entries take in a message.
fn most_bits(entries: &[Entry]) -> u64 {
    extent(entries, 0, 0, Bound::Most)
}

/// The furthest end of a container's entries at `bound`, those without an
/// offset placed one after another from `start`, those with one at it
/// past `origin`, the container's start (§5.2). An absent entry ends
/// where it would have started.
fn extent(entries: &[Entry], origin: u64, start: u64, bound: Bound) -> u64 {
    let mut at = start;
    let mut furthest = start;
    for entry in entries {
        if let Some(offset) = entry.offset {
            at = origin + offset;
        }
        if entry.when.is_none() || matches!(bound, Bound::Most) {
            at += node_bits(&entry.node, bound);
        }
        furthest = furthest.max(at);
    }
    furthest
}

/// What a node reads, at `bound` where it varies.
fn node_bits(node: &Node, bound: Bound) -> u64 {
    match node {
        Node::Padding(bits) => *bits,
        Node::Field(field) => scalar_bits(field, bound),
        Node::Array(array) => {
            let count = match (&array.count, bound) {
                (Counted::Fixed(count), _) => *count,
                (Counted::Field { .. } | Counted::Remaining, Bound::Least) => 0,
                (Counted::Field { .. } | Counted::Remaining, Bound::Most) => MOST_ELEMENTS,
            };
            u64::from(count) * element_bits(&array.element, bound)
        }
        Node::Struct(node) => extent(&node.ty.entries, 0, 0, bound),
        Node::Checksum(node) => u64::from(node.algorithm.bits()),
    }
}

/// An element's size, at `bound` where it varies.
fn element_bits(element: &ElementNode, bound: Bound) -> u64 {
    match element {
        ElementNode::Scalar(element) => scalar_bits(element, bound),
        ElementNode::Struct(ty) => extent(&ty.entries, 0, 0, bound),
        ElementNode::Array(inner) => {
            let count = match (&inner.count, bound) {
                (Counted::Fixed(count), _) => *count,
                (Counted::Field { .. } | Counted::Remaining, Bound::Least) => 0,
                (Counted::Field { .. } | Counted::Remaining, Bound::Most) => MOST_INNER,
            };
            u64::from(count) * element_bits(&inner.element, bound)
        }
    }
}

/// An element's exact size (§5.2), if it has one: a number's, a bool's, a
/// fixed length's, or a struct's whose entries all have one. An array has
/// one only with a `fixed` count of elements that have one, even a count
/// of 0, which makes every element the same size without giving it an
/// exact one.
fn exact_bits(element: &ElementNode) -> Option<u64> {
    match element {
        ElementNode::Scalar(element) => exact_scalar(element),
        ElementNode::Struct(ty) => exact_entries(&ty.entries),
        ElementNode::Array(inner) => match inner.count {
            Counted::Fixed(count) => Some(exact_bits(&inner.element)? * u64::from(count)),
            Counted::Field { .. } | Counted::Remaining => None,
        },
    }
}

/// A struct type's exact size: the furthest end of its entries, when every
/// one has an exact size, none of them conditional.
fn exact_entries(entries: &[Entry]) -> Option<u64> {
    let mut at = 0;
    let mut furthest = 0;
    for entry in entries {
        if entry.when.is_some() {
            return None;
        }
        if let Some(offset) = entry.offset {
            at = offset;
        }
        at += exact_node(&entry.node)?;
        furthest = furthest.max(at);
    }
    Some(furthest)
}

/// What a node reads, if it has an exact size (§5.2): padding, a field of
/// a fixed size, an array of a fixed count of elements with one, a struct
/// whose type has one, or a checksum.
fn exact_node(node: &Node) -> Option<u64> {
    match node {
        Node::Padding(bits) => Some(*bits),
        Node::Field(field) => exact_scalar(field),
        Node::Array(array) => match array.count {
            Counted::Fixed(count) => Some(exact_bits(&array.element)? * u64::from(count)),
            Counted::Field { .. } | Counted::Remaining => None,
        },
        Node::Struct(node) => exact_entries(&node.ty.entries),
        Node::Checksum(node) => Some(u64::from(node.algorithm.bits())),
    }
}

fn exact_scalar(field: &Placed) -> Option<u64> {
    match field.kind.length() {
        None | Some(Length::Fixed { .. }) => Some(u64::from(field.kind.bits())),
        Some(_) => None,
    }
}

fn scalar_bits(field: &Placed, bound: Bound) -> u64 {
    u64::from(match bound {
        Bound::Least => field.kind.bits(),
        Bound::Most => field.kind.most_bits(),
    })
}

/// The raw values a count field of `bits` can hold that give each array
/// it counts, by its `(multiply, add)`, a count of 0 to
/// [`MOST_ELEMENTS`]: the lowest and highest, or `None` if there are none.
fn raw_range(bits: u32, scales: &[(u32, i64)]) -> Option<(u64, u64)> {
    raw_range_between(bits, scales, 0, MOST_ELEMENTS)
}

/// [`raw_range`], each count from `least` to `most`.
fn raw_range_between(
    bits: u32,
    scales: &[(u32, i64)],
    least: u32,
    most: u32,
) -> Option<(u64, u64)> {
    let largest = if bits >= 64 {
        u64::MAX
    } else {
        (1 << bits) - 1
    };
    let mut low = 0_i128;
    let mut high = i128::from(largest);
    for &(multiply, add) in scales {
        let (multiply, add) = (i128::from(multiply), i128::from(add));
        low = low.max((i128::from(least) + multiply - 1 - add).div_euclid(multiply));
        high = high.min((i128::from(most) - add).div_euclid(multiply));
    }
    if low > high {
        return None;
    }
    Some((u64::try_from(low).ok()?, u64::try_from(high).ok()?))
}

// ---- As IR JSON -----------------------------------------------------------

impl Body {
    /// Its entries, padding included.
    pub(super) fn entries_json(&self) -> Vec<Value> {
        self.entries.iter().map(entry_json).collect()
    }

    /// Every param it maps, as the catalog defines them.
    pub(super) fn params(&self) -> Vec<(String, Value)> {
        let mut params = Vec::new();
        params_of(&self.entries, &mut params);
        params.extend(self.composites.iter().map(CompositeNode::param_json));
        params
    }

    /// Its struct types, by name.
    pub(super) fn types_json(&self) -> Vec<(String, Value)> {
        self.types
            .iter()
            .map(|ty| {
                let entries: Vec<Value> = ty.entries.iter().map(entry_json).collect();
                (ty.name.clone(), json!({ "entries": entries }))
            })
            .collect()
    }

    /// Its composites, in the order the packet lists them.
    pub(super) fn composites_json(&self) -> Vec<Value> {
        self.listed
            .iter()
            .filter_map(|&index| self.composites.get(index))
            .map(CompositeNode::json)
            .collect()
    }
}

fn entry_json(entry: &Entry) -> Value {
    let mut json = node_json(&entry.node);
    if let Some(offset) = entry.offset {
        json["offset_bits"] = json!(offset);
    }
    if let Some(when) = &entry.when {
        json["when"] = condition_json(&when.field, &when.test);
    }
    json
}

fn node_json(node: &Node) -> Value {
    match node {
        Node::Padding(bits) => json!({ "kind": "padding", "size_bits": bits }),
        Node::Field(field) => field_json(field),
        Node::Array(array) => {
            let mut json = json!({ "kind": "array", "name": array.name,
                                   "count": count_json(&array.count),
                                   "element": element_json(&array.element) });
            if let ElementNode::Scalar(Placed {
                param: Some(param), ..
            }) = array.element.innermost()
            {
                json["canonical"] = json!(param);
            }
            if let Some(interval) = array.interval {
                json["sample_interval_ms"] = json!(interval);
            }
            json
        }
        Node::Struct(node) => {
            json!({ "kind": "struct", "name": node.name, "struct": node.ty.name })
        }
        Node::Checksum(node) => {
            let mut json = json!({ "kind": "checksum", "name": node.name,
                                   "algorithm": node.algorithm.json() });
            if node.spelled {
                json["from_bits"] = json!(node.from);
            }
            if node.flipped {
                json["byte_order"] = json!(if node.little { "little" } else { "big" });
            }
            json
        }
    }
}

fn element_json(element: &ElementNode) -> Value {
    match element {
        ElementNode::Scalar(element) => {
            let mut json = scalar_json(element);
            json.insert("kind".into(), json!("scalar"));
            Value::Object(json)
        }
        ElementNode::Struct(ty) => json!({ "kind": "struct", "name": ty.name }),
        ElementNode::Array(inner) => json!({ "kind": "array", "count": count_json(&inner.count),
                                             "element": element_json(&inner.element) }),
    }
}

fn count_json(count: &Counted) -> Value {
    match count {
        Counted::Fixed(count) => json!({ "kind": "fixed", "count": count }),
        Counted::Field {
            field,
            multiply,
            add,
        } => {
            let mut count = Map::new();
            count.insert("kind".into(), json!("field"));
            count.insert("field".into(), json!(field));
            if *multiply != 1 {
                count.insert("multiply".into(), json!(multiply));
            }
            if *add != 0 {
                count.insert("add".into(), json!(add));
            }
            Value::Object(count)
        }
        Counted::Remaining => json!({ "kind": "remaining" }),
    }
}

fn params_of(entries: &[Entry], params: &mut Vec<(String, Value)>) {
    let mut add = |field: &Placed| {
        if let Some(param) = &field.param {
            params.push((param.clone(), param_json(&field.meaning)));
        }
    };
    let mut inner = Vec::new();
    for entry in entries {
        match &entry.node {
            Node::Padding(_) | Node::Checksum(_) => {}
            Node::Field(field) => add(field),
            Node::Array(array) => match array.element.innermost() {
                ElementNode::Scalar(element) => add(element),
                ElementNode::Struct(ty) => inner.push(&ty.entries),
                ElementNode::Array(_) => {}
            },
            Node::Struct(node) => inner.push(&node.ty.entries),
        }
    }
    for entries in inner {
        params_of(entries, params);
    }
}

// ---- Values ---------------------------------------------------------------

impl Body {
    /// Values for a message's body ([`values`]), what runs to the end
    /// holding what a packet of exact length gives it, and the members of a
    /// composite with an `invalid` one of its lists, or nearly, now and
    /// then.
    pub(super) fn values(&self) -> BoxedStrategy<Vec<(String, Raw)>> {
        // What runs to the end is the last entry but for those after it.
        let last = self.entries.len().saturating_sub(1);
        let ending = self.trailing.map_or(last, |(rest, _)| rest);
        let drawn = values(&self.entries, self.fill.map(|fill| (ending, fill)));
        if !self.composites.iter().any(CompositeNode::has_lists) {
            return drawn;
        }
        let held: Vec<_> = self.composites.iter().map(CompositeNode::held).collect();
        let composites = self.composites.clone();
        (drawn, held)
            .prop_map(move |(mut record, held)| {
                for (composite, raws) in composites.iter().zip(held) {
                    for (steps, raw) in composite.steps().zip(raws.into_iter().flatten()) {
                        hold(&mut record, steps, raw);
                    }
                }
                record
            })
            .boxed()
    }
}

/// Values for a container's present entries: each one's raw value, by
/// name, in order, its count fields holding counts its arrays can have,
/// and its length fields the lengths of their values; with `fill`, the
/// entry at its index, which runs to the end, holding that many elements
/// or bytes. An entry whose condition its selector's value fails is
/// absent. A checksum holds 0 until it's written.
fn values(entries: &[Entry], fill: Option<(usize, u32)>) -> BoxedStrategy<Vec<(String, Raw)>> {
    let counts = count_ranges(entries);
    let selected = selector_values(entries);
    let raws: Vec<BoxedStrategy<u64>> = counts
        .iter()
        .map(|(_, (low, high))| (*low..=*high).boxed())
        .collect();
    let entries = entries.to_vec();
    raws.prop_flat_map(move |raws| {
        let held: BTreeMap<String, u64> = counts
            .iter()
            .map(|(name, _)| name.clone())
            .zip(raws)
            .collect();
        let drawn: Vec<BoxedStrategy<Option<(String, Raw)>>> = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let fill = fill
                    .filter(|(ending, _)| index == *ending)
                    .map(|(_, fill)| fill);
                entry_value(&entry.node, &held, &selected, fill)
            })
            .collect();
        let entries = entries.clone();
        drawn.prop_map(move |drawn| {
            let mut record: Vec<(String, Raw)> = Vec::new();
            for (entry, value) in entries.iter().zip(drawn) {
                let Some(value) = value else {
                    continue;
                };
                if entry.when.as_ref().is_none_or(|when| when.holds(&record)) {
                    record.push(value);
                }
            }
            measure(&entries, &mut record);
            record
        })
    })
    .boxed()
}

/// Gives each length field of a container the raw value its entry's value
/// takes: `(bytes - add) / multiply` (§5.4).
fn measure(entries: &[Entry], record: &mut [(String, Raw)]) {
    for entry in entries {
        let Node::Field(field) = &entry.node else {
            continue;
        };
        let Some(length @ Length::Field { .. }) = field.kind.length() else {
            continue;
        };
        let bytes = record
            .iter()
            .find(|(name, _)| *name == field.name)
            .and_then(|(_, raw)| value_bytes(&field.kind, raw));
        let Some(raw) = bytes.and_then(|bytes| length.field_raw(bytes)) else {
            continue;
        };
        let name = length_field(&field.name);
        if let Some(entry) = record.iter_mut().find(|(entry, _)| *entry == name) {
            entry.1 = Raw::Uint(raw);
        }
    }
}

/// How many bytes a string's or bytes' value is, in its encoding.
fn value_bytes(kind: &Kind, raw: &Raw) -> Option<usize> {
    match (kind, raw) {
        (Kind::Text { text, .. }, Raw::Str(value)) => Some(encode(value, *text).len()),
        (Kind::Bytes(_), Raw::Bytes(value)) => Some(value.len()),
        _ => None,
    }
}

/// The values each selector and flag field of a container leans on: what
/// its conditions and `invalid_when`s compare with and the values beside
/// it (for a mask, the mask, none of it, all but its lowest bit, and every
/// other bit), so each test holds about half the time.
fn selector_values(entries: &[Entry]) -> BTreeMap<String, Vec<Raw>> {
    let mut operands: BTreeMap<&str, Vec<(Op, Operand)>> = BTreeMap::new();
    for entry in entries {
        let marked = match &entry.node {
            Node::Field(field) => field.invalid_when.as_deref(),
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
            let Node::Field(field) = &entry.node else {
                return None;
            };
            let compared = operands.get(field.name.as_str())?;
            let raws = leaning(&field.kind, compared);
            (!raws.is_empty()).then(|| (field.name.clone(), raws))
        })
        .collect()
}

/// Each count field of a container, and the raw values it can hold.
fn count_ranges(entries: &[Entry]) -> Vec<(String, (u64, u64))> {
    // An inner array's count field gives a count of 1 (§5.5) to
    // [`MOST_INNER`].
    let scales = count_scales(entries);
    entries
        .iter()
        .filter_map(|entry| match &entry.node {
            Node::Field(field) => {
                let counted = scales.get(field.name.as_str())?;
                let range = if counted.inner {
                    raw_range_between(field.kind.bits(), &counted.scales, 1, MOST_INNER)?
                } else {
                    raw_range(field.kind.bits(), &counted.scales)?
                };
                Some((field.name.clone(), range))
            }
            _ => None,
        })
        .collect()
}

/// What each count field of a container counts, by name: the `(multiply,
/// add)` of each array, in order, and whether one of them is an inner
/// array of an array of arrays.
#[derive(Debug, Default)]
pub(super) struct CountScales {
    pub(super) scales: Vec<(u32, i64)>,
    pub(super) inner: bool,
}

/// Each count field of a container's arrays, at any level, and what it
/// counts.
pub(super) fn count_scales(entries: &[Entry]) -> BTreeMap<&str, CountScales> {
    let mut counted: BTreeMap<&str, CountScales> = BTreeMap::new();
    for entry in entries {
        if let Node::Array(array) = &entry.node {
            for (level, count) in array.counts().into_iter().enumerate() {
                if let Counted::Field {
                    field,
                    multiply,
                    add,
                } = count
                {
                    let held = counted.entry(field).or_default();
                    held.scales.push((*multiply, *add));
                    held.inner |= level > 0;
                }
            }
        }
    }
    counted
}

/// A node's value, if it has one; with `fill`, what runs to the end
/// holding that many elements or bytes.
fn entry_value(
    node: &Node,
    held: &BTreeMap<String, u64>,
    selected: &BTreeMap<String, Vec<Raw>>,
    fill: Option<u32>,
) -> BoxedStrategy<Option<(String, Raw)>> {
    let named = |name: &str, values: BoxedStrategy<Raw>| {
        let name = name.to_string();
        values
            .prop_map(move |raw| Some((name.clone(), raw)))
            .boxed()
    };
    match node {
        Node::Padding(_) => Just(None).boxed(),
        Node::Checksum(node) => named(&node.name, Just(Raw::Uint(0)).boxed()),
        Node::Field(field) if fill.is_some() => {
            let length = Length::fixed(fill.unwrap_or(0));
            let values = match &field.kind {
                Kind::Text { text, .. } => text_value(length, *text),
                _ => bytes_value(length),
            };
            named(&field.name, values)
        }
        Node::Field(field) => match (held.get(&field.name), selected.get(&field.name)) {
            (Some(raw), _) => named(&field.name, Just(Raw::Uint(*raw)).boxed()),
            (None, Some(leaned)) => {
                let values = prop_oneof![3 => select(leaned.clone()), 1 => raw_value(field)];
                named(&field.name, values.boxed())
            }
            (None, None) => named(&field.name, raw_value(field)),
        },
        Node::Array(array) => {
            let element = element_value(&array.element, held);
            let items = match &array.count {
                Counted::Fixed(count) => vec(element, *count as usize).boxed(),
                Counted::Field {
                    field,
                    multiply,
                    add,
                } => {
                    let raw = held.get(field).copied().unwrap_or(0);
                    let count = i128::from(raw) * i128::from(*multiply) + i128::from(*add);
                    vec(element, usize::try_from(count).unwrap_or(0)).boxed()
                }
                Counted::Remaining => match fill {
                    Some(count) => vec(element, count as usize).boxed(),
                    None => vec(element, 0..=MOST_ELEMENTS as usize).boxed(),
                },
            };
            named(&array.name, items.prop_map(Raw::Array).boxed())
        }
        Node::Struct(node) => named(
            &node.name,
            values(&node.ty.entries, None).prop_map(Raw::Record).boxed(),
        ),
    }
}

/// An element's value: an inner array's as many elements as its count
/// says, fixed or from its count field's raw value among `held`.
fn element_value(element: &ElementNode, held: &BTreeMap<String, u64>) -> BoxedStrategy<Raw> {
    match element {
        ElementNode::Scalar(element) => raw_value(element),
        ElementNode::Struct(ty) => values(&ty.entries, None).prop_map(Raw::Record).boxed(),
        ElementNode::Array(inner) => {
            let count = match &inner.count {
                Counted::Fixed(count) => *count as usize,
                Counted::Field {
                    field,
                    multiply,
                    add,
                } => {
                    let raw = held.get(field).copied().unwrap_or(0);
                    let count = i128::from(raw) * i128::from(*multiply) + i128::from(*add);
                    usize::try_from(count).unwrap_or(0)
                }
                Counted::Remaining => 0,
            };
            vec(element_value(&inner.element, held), count)
                .prop_map(Raw::Array)
                .boxed()
        }
    }
}

// ---- Writing --------------------------------------------------------------

/// Writes a message's values into its payload as decoding reads them back
/// (§2.1, §2.2, §5.2), and notes each step decoding takes and the bits it
/// needs ([`Step`]). Counts and lengths are worked out from their fields
/// as decoding works them out (§5.4), so a planted count or length is
/// followed as far as the values go.
pub(super) struct Writer<'p> {
    payload: &'p mut [u8],
    /// A string's path, and the bytes written for its value instead.
    garbled: Option<(String, Vec<u8>)>,
    steps: Vec<Step>,
    /// Each checksum written, by name, with its value.
    sums: Vec<(String, u64)>,
    /// Bits nothing decoding does depends on but checksums over them, so
    /// one of them flipped changes what decodes, not how: padding, numbers
    /// and bools no condition, count or length takes, and bytes and
    /// Latin-1 text no terminator ends (every byte is Latin-1, and a fixed
    /// length takes its bytes wherever a terminator falls).
    inert: Vec<Range<u64>>,
    /// Bits present entries read that aren't inert. Where entries overlap
    /// (an alternative reading of the same bits), an inert span loses
    /// them.
    read: Vec<Range<u64>>,
    /// Whether it writes as encoding does (`spec/encoding.md` §3.4, §9.5):
    /// a fixed length's terminator fills the rest of it, where decoding
    /// reads only up to the first, and a checksum holds the value its
    /// algorithm computes, never another one decoding accepts.
    encoding: bool,
    /// The packet's entry that runs to the end, by index, and the bits of
    /// the entries after it (IR 2.5), for the top-level container.
    trailing: Option<(usize, u64)>,
}

impl<'p> Writer<'p> {
    /// A writer into `payload`, after the steps already taken, writing as
    /// encoding does when `encoding` says to.
    pub(super) fn new(
        payload: &'p mut [u8],
        garbled: Option<(String, Vec<u8>)>,
        steps: Vec<Step>,
        encoding: bool,
    ) -> Writer<'p> {
        Writer {
            payload,
            garbled,
            steps,
            sums: Vec::new(),
            inert: Vec::new(),
            read: Vec::new(),
            encoding,
            trailing: None,
        }
    }

    /// The writer, for a packet whose entry at `index` runs to the end
    /// with `bits` of entries after it (IR 2.5).
    pub(super) fn with_trailing(mut self, trailing: Option<(usize, u64)>) -> Writer<'p> {
        self.trailing = trailing;
        self
    }

    /// A container's `values` as its record has them: each checksum
    /// holding the value written for it.
    pub(super) fn record(&self, values: &[(String, Raw)]) -> Vec<(String, Raw)> {
        values
            .iter()
            .map(|(name, raw)| {
                let sum = self.sums.iter().find(|(sum, _)| sum == name);
                let raw = sum.map_or_else(|| raw.clone(), |(_, value)| Raw::Uint(*value));
                (name.clone(), raw)
            })
            .collect()
    }

    /// The steps decoding takes, and the inert bits no other present entry
    /// reads.
    pub(super) fn finish(self) -> (Vec<Step>, Vec<Range<u64>>) {
        let inert = without(&self.inert, &self.read);
        (self.steps, inert)
    }

    /// Writes each checksum at a static position the walk didn't reach, in
    /// order of position: decoding verifies it before the walk all the
    /// same (§5.6).
    pub(super) fn unreached_checksums(&mut self, entries: &[Entry]) {
        for (node, at) in fixed_sums(entries) {
            if !self.sums.iter().any(|(name, _)| *name == node.name) {
                self.sum(node, at, &node.name);
            }
        }
    }

    /// Writes a checksum's value at `at`, worked out over the bytes it
    /// covers as they are. They're all written by now: entries are written
    /// in order, and none at an offset is written before one already
    /// written. The padding right before it, if it covers one, is cleared
    /// first; a checksum before it covers none of it.
    fn sum(&mut self, node: &ChecksumNode, at: u64, path: &str) {
        if node.padded {
            self.payload[(at / 8 - 1) as usize] = 0;
        }
        let covered = &self.payload[(node.from / 8) as usize..(at / 8) as usize];
        let mut value = node.algorithm.compute(covered);
        if node.zero && !self.encoding && node.algorithm == Algorithm::Iso8473 && value == 0xffff {
            value = 0;
        }
        let stored = node.algorithm.stored(value, node.little);
        let first = (at / 8) as usize;
        self.payload[first..first + stored.len()].copy_from_slice(&stored);
        self.sums.push((path.to_string(), value));
    }

    /// Writes a container's present values, leaving padding as it was, its
    /// entries named under `path`: entries without an offset one after
    /// another from `at`, those with one at it past `origin`, the
    /// container's start; an absent entry ends where it would have started
    /// (§5.2). Returns where it ends, or `None` where decoding stops
    /// inside it.
    pub(super) fn container(
        &mut self,
        entries: &[Entry],
        record: &[(String, Raw)],
        origin: u64,
        at: u64,
        path: &str,
    ) -> Option<u64> {
        let mut at = at;
        let mut furthest = at;
        let mut values = record.iter();
        let referenced = referenced(entries);
        let padding = if path.is_empty() {
            Place::Padding
        } else if path.ends_with(']') {
            Place::PaddingInElement
        } else {
            Place::PaddingInStruct
        };
        // At the top level, the entry that runs to the end, if entries
        // follow it.
        let trailing = self.trailing.filter(|_| path.is_empty());
        for (index, entry) in entries.iter().enumerate() {
            if let Some(offset) = entry.offset {
                at = origin + offset;
            }
            if entry.when.as_ref().is_some_and(|when| !when.holds(record)) {
                continue;
            }
            if let Node::Padding(bits) = &entry.node {
                self.inert.push(at..at + bits);
                at += bits;
                furthest = furthest.max(at);
                self.reach(path, at, Short::Padding, padding);
                continue;
            }
            let Some((name, raw)) = values.next() else {
                return self.unknown();
            };
            let here = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}.{name}")
            };
            // What runs to the end is told first where it stops; its end,
            // once written, and the steps it took, after.
            let mark = trailing
                .filter(|(rest, _)| *rest == index)
                .map(|(_, bits)| {
                    self.steps.push(Step::Trailing {
                        path: here.clone(),
                        start: at,
                        bits,
                        end: None,
                    });
                    self.steps.len()
                });
            at = match (&entry.node, raw) {
                (Node::Field(field), raw) => {
                    let end = self.scalar(field, raw, at, &here, record, Place::Field)?;
                    if inert(field) && !referenced.contains(&field.name) {
                        let value = at + tag_bits(field);
                        if value > at {
                            self.read.push(at..value);
                        }
                        self.inert.push(value..end);
                    } else {
                        self.read.push(at..end);
                    }
                    end
                }
                (Node::Checksum(node), _) => {
                    self.sum(node, at, &here);
                    let check = node.check(&here, at);
                    let end = check.end();
                    // One counted back from the end is verified first too,
                    // in every message the walk reaches it in (§5.6).
                    let fixed = node.fixed.is_some() || node.back.is_some();
                    self.steps.push(Step::Checksum { check, fixed });
                    end
                }
                (Node::Array(array), Raw::Array(items)) => {
                    self.array(array, items, at, &here, record)?
                }
                (Node::Struct(node), Raw::Record(fields)) => {
                    self.container(&node.ty.entries, fields, at, at, &here)?
                }
                _ => return self.unknown(),
            };
            if let Some(mark) = mark {
                let taken = self.steps.len() - mark;
                if let Some(Step::Trailing { bits, end, .. }) = self.steps.get_mut(mark - 1) {
                    *end = Some((at + *bits, taken));
                }
            }
            furthest = furthest.max(at);
        }
        Some(furthest)
    }

    /// A field or scalar element at `at`. `scope` is its container's
    /// values, which hold the field its length is taken from, if any.
    fn scalar(
        &mut self,
        field: &Placed,
        raw: &Raw,
        at: u64,
        path: &str,
        scope: &[(String, Raw)],
        place: Place,
    ) -> Option<u64> {
        let Some(length) = field.kind.length() else {
            let end = put(field, raw, self.payload, at);
            self.reach(path, end, Short::PastEnd, place);
            return Some(end);
        };
        let (value, text) = match (&field.kind, raw) {
            (Kind::Text { text, .. }, Raw::Str(value)) => (encode(value, *text), Some(*text)),
            (Kind::Bytes(_), Raw::Bytes(value)) => (value.clone(), None),
            _ => return self.unknown(),
        };
        let garbled = match &self.garbled {
            Some((spot, bytes)) if spot == path => Some(bytes.clone()),
            _ => None,
        };
        let bytes = garbled.clone().unwrap_or(value);
        // Its start is checked first: one past the packet's end, at an
        // offset, is past the end there, with its start as the bits it
        // needs. That figure is MDL's report; the spec gives the code and
        // the path.
        self.reach(path, at, Short::PastEnd, place);
        let end = match length {
            Length::Fixed { .. } => {
                let end = put_run(
                    self.payload,
                    at,
                    &bytes,
                    length,
                    field.little,
                    self.encoding,
                );
                self.reach(path, end, Short::PastEnd, place);
                end
            }
            // Decoding looks for the terminator in what the packet has.
            Length::Terminated(byte) => {
                let end = put_run(
                    self.payload,
                    at,
                    &bytes,
                    length,
                    field.little,
                    self.encoding,
                );
                self.reach(path, end, Short::NoTerminator(byte), Place::Terminator);
                end
            }
            // The length is checked against the bits left before anything
            // is copied (§5.5).
            Length::Field { multiply, add, .. } => {
                let Some(raw) = held(scope, &length_field(&field.name)) else {
                    return self.unknown();
                };
                let said = raw * i128::from(multiply) + i128::from(add);
                let Ok(said) = u64::try_from(said) else {
                    return self.fail(path, Problem::BadLength { value: said });
                };
                let needs = at.saturating_add(said.saturating_mul(8));
                if said != (bytes.len() + length.extra()) as u64 {
                    self.reach(path, needs, Short::PastEnd, place);
                    return self.unknown();
                }
                let end = put_run(
                    self.payload,
                    at,
                    &bytes,
                    length,
                    field.little,
                    self.encoding,
                );
                self.reach(path, end, Short::PastEnd, place);
                end
            }
            // It reads whatever is left. A packet that ends inside its
            // planted bytes may leave them out, so that's no longer known.
            Length::Remaining => {
                let end = put_run(
                    self.payload,
                    at,
                    &bytes,
                    length,
                    field.little,
                    self.encoding,
                );
                if garbled.is_some() {
                    self.steps.push(Step::Opaque { needs: end });
                }
                end
            }
        };
        match (garbled, text) {
            (Some(_), Some(text)) => self.fail(
                path,
                Problem::InvalidText {
                    encoding: text.name(),
                },
            ),
            _ => Some(end),
        }
    }

    /// An array at `at` (§5.2): elements one after another, as many as its
    /// count, or until the packet ends.
    fn array(
        &mut self,
        array: &ArrayNode,
        items: &[Raw],
        at: u64,
        path: &str,
        scope: &[(String, Raw)],
    ) -> Option<u64> {
        self.counted(&array.count, &array.element, items, at, path, scope)
    }

    /// The elements of one of an entry's arrays at `at`: the entry's own,
    /// or an inner array's, whose count comes from the entry's container,
    /// `scope`, as the entry's does.
    fn counted(
        &mut self,
        count: &Counted,
        element: &ElementNode,
        items: &[Raw],
        at: u64,
        path: &str,
        scope: &[(String, Raw)],
    ) -> Option<u64> {
        let mut at = at;
        let count = match count {
            Counted::Fixed(count) => i128::from(*count),
            Counted::Field {
                field,
                multiply,
                add,
            } => match held(scope, field) {
                Some(raw) => raw * i128::from(*multiply) + i128::from(*add),
                None => return self.unknown(),
            },
            Counted::Remaining => {
                for (index, item) in items.iter().enumerate() {
                    self.steps.push(Step::More { at });
                    at = self.element(element, item, at, &format!("{path}[{index}]"), scope)?;
                }
                return Some(at);
            }
        };
        let Ok(count) = u64::try_from(count) else {
            return self.fail(path, Problem::BadLength { value: count });
        };
        // Checked against the bits left before any element is read (§5.5):
        // as count × size for elements with an exact size, else a bit each.
        // Validation refuses an element that never takes a bit (§5.2), so
        // an exact size is at least 1.
        let exact = exact_bits(element);
        let each = exact.unwrap_or(1);
        let needs = at.saturating_add(count.saturating_mul(each));
        let place = match exact {
            Some(_) => Place::Array,
            None => Place::ArrayBitEach,
        };
        self.reach(path, needs, Short::PastEnd, place);
        if count > items.len() as u64 {
            return self.unknown();
        }
        for (index, item) in items.iter().take(count as usize).enumerate() {
            let item_path = format!("{path}[{index}]");
            let end = self.element(element, item, at, &item_path, scope)?;
            // An inner array of no elements takes no bits, which an element
            // can't (§5.5); every other element takes at least one.
            if end == at && matches!(element, ElementNode::Array(_)) {
                return self.fail(&item_path, Problem::EmptyElement);
            }
            at = end;
        }
        Some(at)
    }

    fn element(
        &mut self,
        element: &ElementNode,
        item: &Raw,
        at: u64,
        path: &str,
        scope: &[(String, Raw)],
    ) -> Option<u64> {
        match (element, item) {
            (ElementNode::Scalar(element), raw) => {
                let end = self.scalar(element, raw, at, path, &[], Place::Element)?;
                if inert(element) {
                    let value = at + tag_bits(element);
                    if value > at {
                        self.read.push(at..value);
                    }
                    self.inert.push(value..end);
                } else {
                    self.read.push(at..end);
                }
                Some(end)
            }
            (ElementNode::Struct(ty), Raw::Record(fields)) => {
                self.container(&ty.entries, fields, at, at, path)
            }
            (ElementNode::Array(inner), Raw::Array(items)) => {
                self.counted(&inner.count, &inner.element, items, at, path, scope)
            }
            _ => self.unknown(),
        }
    }

    fn reach(&mut self, path: &str, needs: u64, short: Short, place: Place) {
        self.steps.push(Step::Reach {
            path: path.to_string(),
            needs,
            short,
            place,
        });
    }

    /// Decoding fails here: the walk stops.
    fn fail(&mut self, path: &str, problem: Problem) -> Option<u64> {
        self.steps.push(Step::Fail(Failure {
            path: path.to_string(),
            problem,
        }));
        None
    }

    /// What decoding does from here can't be told from the values.
    fn unknown(&mut self) -> Option<u64> {
        self.steps.push(Step::Unknown);
        None
    }
}

/// Whether a bit of the field's value can be flipped without changing
/// anything decoding does but the value ([`Writer::inert`]), where no
/// condition, count or length takes the field.
fn inert(field: &Placed) -> bool {
    match &field.kind {
        Kind::Text {
            text: Text::Latin1,
            length,
        }
        | Kind::Bytes(length) => !matches!(length, Length::Terminated(_)),
        Kind::Text { .. } => false,
        Kind::Uint(_) | Kind::Int(..) | Kind::Float(_) | Kind::Bool => true,
    }
}

/// The bits of the size tag a field's buffer starts with, which decoding
/// reads to find its value: none without one.
fn tag_bits(field: &Placed) -> u64 {
    field
        .kind
        .length()
        .and_then(Length::tag)
        .map_or(0, u64::from)
}

/// `spans` without the bits of `taken`.
fn without(spans: &[Range<u64>], taken: &[Range<u64>]) -> Vec<Range<u64>> {
    let mut left = spans.to_vec();
    for cut in taken {
        left = left
            .into_iter()
            .flat_map(|span| {
                [
                    span.start..span.end.min(cut.start),
                    span.start.max(cut.end)..span.end,
                ]
            })
            .filter(|span| !span.is_empty())
            .collect();
    }
    left
}

/// The fields of a container that conditions, counts and lengths take.
fn referenced(entries: &[Entry]) -> Vec<String> {
    let mut names = Vec::new();
    for entry in entries {
        if let Some(when) = &entry.when {
            names.push(when.field.clone());
        }
        match &entry.node {
            Node::Array(array) => {
                for count in array.counts() {
                    if let Counted::Field { field, .. } = count {
                        names.push(field.clone());
                    }
                }
            }
            Node::Field(field) if matches!(field.kind.length(), Some(Length::Field { .. })) => {
                names.push(length_field(&field.name));
            }
            _ => {}
        }
    }
    names
}

/// A count or length field's raw value, among its container's values.
fn held(scope: &[(String, Raw)], name: &str) -> Option<i128> {
    scope.iter().find_map(|(field, raw)| match raw {
        Raw::Uint(n) if field == name => Some(i128::from(*n)),
        _ => None,
    })
}

/// Writes one scalar at `at`; returns where it ends.
fn put(field: &Placed, raw: &Raw, payload: &mut [u8], at: u64) -> u64 {
    let bits = field.kind.bits();
    match (&field.kind, raw) {
        (_, Raw::Uint(n)) => put_bits(payload, at, bits, *n, field.little),
        (Kind::Int(_, form), Raw::Int(n)) => put_bits(
            payload,
            at,
            bits,
            form.bits_of(i128::from(*n), bits),
            field.little,
        ),
        (_, Raw::Int(n)) => put_bits(payload, at, bits, fit(*n as u64, bits), field.little),
        (Kind::Float(32), Raw::Float(x)) => put_bits(
            payload,
            at,
            32,
            u64::from(super::binary32_bits(*x)),
            field.little,
        ),
        (_, Raw::Float(x)) => put_bits(payload, at, 64, x.to_bits(), field.little),
        (_, Raw::Bool(b)) => put_bits(payload, at, 1, u64::from(*b), false),
        (Kind::Text { length, text }, Raw::Str(value)) => {
            return put_run(
                payload,
                at,
                &encode(value, *text),
                *length,
                field.little,
                false,
            );
        }
        (Kind::Bytes(length), Raw::Bytes(value)) => {
            return put_run(payload, at, value, *length, field.little, false);
        }
        (_, Raw::Str(_) | Raw::Bytes(_) | Raw::Array(_) | Raw::Record(_) | Raw::Null) => {}
    }
    at + u64::from(bits)
}

/// Writes a string's or bytes' value at `at`, a byte (§2.2): after the
/// size tag its buffer starts with, if any, its value's length in the
/// value's byte order (`little`), and before the terminator its length
/// ends it with, if any, filling the rest of a fixed length when `fill`
/// says to (with zeros after a tag, as encoding writes them); returns
/// where the entry ends: a fixed length takes every byte, a terminator
/// takes one more, a buffer a length field gives what it holds.
fn put_run(
    payload: &mut [u8],
    at: u64,
    value: &[u8],
    length: Length,
    little: bool,
    fill: bool,
) -> u64 {
    let start = (at / 8) as usize;
    let tag_bytes = length.tag().map_or(0, |bits| bits as usize / 8);
    if let Some(bits) = length.tag() {
        put_bits(payload, at, bits, value.len() as u64, little);
    }
    let first = start + tag_bytes;
    payload[first..first + value.len()].copy_from_slice(value);
    let after = first + value.len();
    let taken = match length {
        Length::Fixed { bytes, .. } => {
            let end = start + bytes as usize;
            match length.terminator() {
                Some(byte) if after < end => {
                    let stop = if fill { end } else { after + 1 };
                    payload[after..stop].fill(byte);
                }
                _ if fill && length.tag().is_some() => payload[after..end].fill(0),
                _ => {}
            }
            bytes as usize
        }
        Length::Terminated(byte) => {
            payload[after] = byte;
            value.len() + 1
        }
        Length::Field { .. } => {
            if let Some(byte) = length.terminator() {
                payload[after] = byte;
            }
            tag_bytes + value.len() + usize::from(length.terminator().is_some())
        }
        Length::Remaining => value.len(),
    };
    at + 8 * taken as u64
}

// ---- Samples --------------------------------------------------------------

impl Body {
    /// The samples a message's values give (§7.3): each mapped field and
    /// scalar element in record order, then the composites by name (§7.4).
    pub(super) fn samples(&self, record: &[(String, Raw)]) -> Vec<Sample> {
        let mut samples = Vec::new();
        samples_of(&self.entries, record, "", None, &mut samples);
        let mut composites: Vec<&CompositeNode> = self.composites.iter().collect();
        composites.sort_by(|a, b| a.param().cmp(b.param()));
        samples.extend(composites.into_iter().filter_map(|c| c.sample(record)));
        samples
    }

    /// The engineering values a message's values give (§7.5): each field
    /// and scalar element, mapped or not, in record order.
    pub(super) fn engineering(&self, record: &[(String, Raw)]) -> Vec<Engineering> {
        let mut values = Vec::new();
        engineering_of(&self.entries, record, "", &mut values);
        values
    }

    /// The fields a request can give a param's value for where their
    /// `invalid_when` holds in a message of these values, then the
    /// composites it can where one of their lists does ([`Unread`]).
    pub(super) fn unread(&self, record: &[(String, Raw)]) -> Vec<Unread> {
        let mut unread = Vec::new();
        unread_of(&self.entries, record, "", &mut unread);
        let mut composites: Vec<&CompositeNode> = self.composites.iter().collect();
        composites.sort_by(|a, b| a.param().cmp(b.param()));
        unread.extend(composites.into_iter().filter_map(|c| c.unread(record)));
        unread
    }
}

/// The fields of a container, and of its structs, whose `invalid_when`
/// holds in its values, at paths under `prefix`, with the value of their
/// param that gives back their raw value, where there's surely one. Not
/// in arrays, whose params map every element.
fn unread_of(entries: &[Entry], record: &[(String, Raw)], prefix: &str, unread: &mut Vec<Unread>) {
    for (entry, (name, raw)) in present(entries, record) {
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        match (&entry.node, raw) {
            (Node::Field(field), raw) => {
                let holds = field
                    .invalid_when
                    .as_ref()
                    .is_some_and(|when| when.holds(record));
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
            (Node::Struct(node), Raw::Record(fields)) => {
                unread_of(&node.ty.entries, fields, &path, unread);
            }
            _ => {}
        }
    }
}

/// Engineering values of a container's values, at paths under `prefix`.
fn engineering_of(
    entries: &[Entry],
    record: &[(String, Raw)],
    prefix: &str,
    values: &mut Vec<Engineering>,
) {
    for (entry, (name, raw)) in present(entries, record) {
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        match (&entry.node, raw) {
            (Node::Field(field), raw) => values.extend(engineering(field, raw, record, path)),
            (Node::Array(array), Raw::Array(items)) => {
                engineering_items(&array.element, items, &path, values);
            }
            (Node::Struct(node), Raw::Record(fields)) => {
                engineering_of(&node.ty.entries, fields, &path, values);
            }
            _ => {}
        }
    }
}

/// Engineering values of an array's elements, an entry's or an inner
/// array's, at paths under `path`.
fn engineering_items(
    element: &ElementNode,
    items: &[Raw],
    path: &str,
    values: &mut Vec<Engineering>,
) {
    for (position, item) in items.iter().enumerate() {
        let at = format!("{path}[{position}]");
        match (element, item) {
            (ElementNode::Scalar(element), raw) => {
                values.extend(engineering(element, raw, &[], at));
            }
            (ElementNode::Struct(ty), Raw::Record(fields)) => {
                engineering_of(&ty.entries, fields, &at, values);
            }
            (ElementNode::Array(inner), Raw::Array(items)) => {
                engineering_items(&inner.element, items, &at, values);
            }
            _ => {}
        }
    }
}

/// Samples of a container's values, at paths under `prefix`, inside an
/// array element at `index` (the innermost array's).
fn samples_of(
    entries: &[Entry],
    record: &[(String, Raw)],
    prefix: &str,
    index: Option<u64>,
    samples: &mut Vec<Sample>,
) {
    for (entry, (name, raw)) in present(entries, record) {
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        match (&entry.node, raw) {
            (Node::Field(field), raw) => {
                samples.extend(sample(field, raw, record, path, index, None));
            }
            (Node::Array(array), Raw::Array(items)) => {
                sample_items(&array.element, items, &path, array.interval, samples);
            }
            (Node::Struct(node), Raw::Record(fields)) => {
                samples_of(&node.ty.entries, fields, &path, index, samples);
            }
            _ => {}
        }
    }
}

/// Samples of an array's elements, an entry's or an inner array's, at
/// paths under `path`: each value's index is its position in the
/// innermost array holding it (§7.3), and an interval times the elements
/// of an array of one dimension.
fn sample_items(
    element: &ElementNode,
    items: &[Raw],
    path: &str,
    interval: Option<f64>,
    samples: &mut Vec<Sample>,
) {
    for (position, item) in (0_u64..).zip(items) {
        let at = format!("{path}[{position}]");
        match (element, item) {
            (ElementNode::Scalar(element), raw) => {
                let offset = interval.map(|ms| offset_ns(position, ms));
                samples.extend(sample(element, raw, &[], at, Some(position), offset));
            }
            (ElementNode::Struct(ty), Raw::Record(fields)) => {
                samples_of(&ty.entries, fields, &at, Some(position), samples);
            }
            (ElementNode::Array(inner), Raw::Array(items)) => {
                sample_items(&inner.element, items, &at, None, samples);
            }
            _ => {}
        }
    }
}

mod composite;
pub(super) mod faults;
#[cfg(test)]
mod tests;
