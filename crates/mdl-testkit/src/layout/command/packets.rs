//! Command packets: a set's key, each packet's entries after it, and their
//! places, as `spec/decoding.md` §5.2 reads them.

use proptest::collection::{btree_set, vec};
use proptest::prelude::*;
use proptest::sample::{Index, select};

use super::encoders::{
    as_literal, element_encoder, encoder, length_field, sized_encoder, terminated_encoder,
    with_default,
};
use super::values::{list_value, text_for};
use super::{
    Arg, ArgType, Bounds, Const, Counted, Elements, Encoder, Encoding, Group, Layout, Len, Limits,
    LinkSlot, Placed, Scale, Shape, Source, TEXTS, Through, encoder_of, link_slot, take_link,
};
use super::{Form, int_shape};
use crate::checksum::{Algorithm, algorithm};
use crate::layout::{Inside, Text, inside_one_byte};

/// One entry of a packet after its key, before it's laid out.
#[derive(Debug, Clone)]
enum Item {
    /// The argument at this index of the command's.
    Argument(usize),
    Constant(Shape, Const),
    Target(Shape),
    /// The array at this index of the packet's.
    Array(usize),
    /// A field holding the link value of this name (§3.7).
    Link(String, Shape),
}

/// An entry after the last one, whose length is the rest of the payload
/// but for these (IR 2.5): each takes one size in every payload.
#[derive(Debug, Clone)]
enum Tail {
    /// An argument's field, or a constant.
    Item(Item),
    /// Spare bits.
    Padding(u32),
    /// A checksum, and which earlier byte it covers from.
    Checksum(Algorithm, Index),
}

/// A [`Tail`] as it's drawn: an argument isn't one of the command's yet.
#[derive(Debug, Clone)]
enum TailDraft {
    Argument(Box<Encoder>),
    Drawn(Tail),
}

/// The last entry of a packet, whose length is the rest of the payload.
#[derive(Debug, Clone)]
enum Trailer {
    Argument(Box<Encoder>),
    Target(Shape),
    Array(Box<ArrayDraft>),
}

/// How an array's count is given, before it's laid out (§3.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CountKind {
    Fixed(u32),
    /// A count field, which the arrays with one `id` share.
    Field {
        id: usize,
        bits: u32,
        multiply: u32,
        add: i64,
    },
    Remaining,
}

impl CountKind {
    fn scale(self) -> Scale {
        match self {
            CountKind::Field { multiply, add, .. } => Scale { multiply, add },
            CountKind::Fixed(_) | CountKind::Remaining => Scale::ONE,
        }
    }
}

/// What an array holds, before it's laid out.
#[derive(Debug, Clone)]
enum ElementSpec {
    /// The values of the list argument at this index of the command's.
    Scalar(usize),
    /// Records, whose fields take list arguments or constants. Bit records
    /// are big-endian integers and bools, not padded to whole bytes.
    Records {
        fields: Vec<RecordField<usize>>,
        bits: bool,
    },
}

/// A record's field: one that takes a list argument (`L`), or a constant.
#[derive(Debug, Clone)]
enum RecordField<L> {
    List(L),
    Constant(Shape, Const),
}

#[derive(Debug, Clone)]
struct ArraySpec {
    element: ElementSpec,
    count: CountKind,
}

/// An array as it's generated, before its lists take places among the
/// command's arguments: their element encoders, the bounds they share and
/// the counts it may be given (a count field's raw values, else lengths).
#[derive(Debug, Clone)]
struct ArrayDraft {
    count: CountKind,
    bounds: Bounds,
    counts: Vec<i64>,
    /// A scalar array's one list, or records' fields.
    element: DraftElement,
}

/// A group's default count, if any member has a default, and each
/// member's default list, of the length that count gives it, or none.
pub(super) type GroupDefaults = (Option<i64>, Vec<Option<Arg>>);

#[derive(Debug, Clone)]
enum DraftElement {
    Scalar(Box<Encoder>),
    Records {
        fields: Vec<RecordField<Encoder>>,
        bits: bool,
    },
}

#[derive(Debug, Clone)]
pub(super) struct CommandSpec {
    /// The catalog's arguments, each with a field that encodes it, and
    /// whether this set's packet uses that field.
    arguments: Vec<(Encoder, bool)>,
    /// The entries after the key, in order.
    items: Vec<Item>,
    /// Whether each item asks for the other byte order than its family's.
    flips: Vec<bool>,
    /// Whether each item whose length a field holds has that field right
    /// after the key, rather than right before the item.
    early: Vec<bool>,
    /// Each checksum: before which item it goes, its algorithm, and which
    /// earlier byte it covers from.
    checksums: Vec<(Index, Algorithm, Index)>,
    /// Whether each checksum is stored in the other byte order than its
    /// family's, which it names (IR 2.6, `decoding.md` §5.6); none listed,
    /// all in the family's.
    sum_orders: Vec<bool>,
    trailer: Option<Item>,
    arrays: Vec<ArraySpec>,
    groups: Vec<Group>,
    /// Its link fields, before the family's link values are known.
    links: Vec<LinkSlot>,
    /// The shape its first link field takes as the last entry, whose
    /// length is the rest of the payload, when the packet has no last
    /// entry.
    link_trailer: Option<Shape>,
    /// The entries after the last one (IR 2.5), which sit at the payload's
    /// end.
    trailing: Vec<Tail>,
}

/// Each packet's command with some of its arguments replaced by numbers
/// through piecewise conversions and inverses (IR 2.6): drawn after the
/// commands, one pick for each argument one may take the place of, in
/// order, so what came before is drawn as it was.
pub(super) fn pieced(specs: Vec<CommandSpec>) -> BoxedStrategy<Vec<CommandSpec>> {
    let arguments: Vec<&[(Encoder, bool)]> =
        specs.iter().map(|spec| spec.arguments.as_slice()).collect();
    let picks = super::pieces::picks(&arguments, false);
    (Just(specs), picks)
        .prop_map(|(mut specs, picks)| {
            let mut picks = picks.into_iter();
            for spec in &mut specs {
                super::pieces::replace(&mut spec.arguments, false, &mut picks);
            }
            specs
        })
        .boxed()
}

/// Each packet's command with some of its arguments replaced by time
/// arguments (IR 2.6, `spec/encoding.md` §2.2): drawn after the commands,
/// one pick for each argument a time argument may take, in order, so what
/// came before is drawn as it was.
pub(super) fn timed(specs: Vec<CommandSpec>) -> BoxedStrategy<Vec<CommandSpec>> {
    let arguments: Vec<&[(Encoder, bool)]> =
        specs.iter().map(|spec| spec.arguments.as_slice()).collect();
    let picks = super::times::time_picks(&arguments, false);
    (Just(specs), picks)
        .prop_map(|(mut specs, picks)| {
            let mut picks = picks.into_iter();
            for spec in &mut specs {
                super::times::retime(&mut spec.arguments, false, &mut picks);
            }
            specs
        })
        .boxed()
}

/// Each packet's command with some of its plain str and bytes arguments'
/// buffers holding a size tag (a fixed buffer grows by the tag), or a
/// terminator in a buffer a length field gives (IR 2.5,
/// `spec/encoding.md` §3.4): drawn after the commands, one pick for each
/// such argument in order, so what came before is drawn as it was.
pub(super) fn buffered(specs: Vec<CommandSpec>) -> BoxedStrategy<Vec<CommandSpec>> {
    let count: usize = specs
        .iter()
        .map(|spec| spec.arguments.iter().filter(|(e, _)| bufferable(e)).count())
        .sum();
    let pick = prop_oneof![
        1 => Just(None),
        2 => select(&[8_u32, 16][..]).prop_map(|bits| Some(Inside::Tag(bits))),
        1 => any::<u8>().prop_map(|byte| Some(Inside::Terminator(byte))),
    ];
    (Just(specs), vec(pick, count))
        .prop_map(|(mut specs, picks)| {
            let mut picks = picks.into_iter();
            for spec in &mut specs {
                for (encoder, _) in &mut spec.arguments {
                    if !bufferable(encoder) {
                        continue;
                    }
                    let Some(Some(inside)) = picks.next() else {
                        continue;
                    };
                    let (Shape::Text(_, len) | Shape::Bytes(len)) = &mut encoder.shape else {
                        continue;
                    };
                    *len = match (&*len, inside) {
                        (Len::Fixed(bytes) | Len::Padded(bytes, _), Inside::Tag(bits)) => {
                            Len::Tagged(bytes + bits as usize / 8, bits)
                        }
                        (
                            Len::Field {
                                bits,
                                multiply,
                                add,
                                ..
                            },
                            inside,
                        ) => Len::Field {
                            bits: *bits,
                            multiply: *multiply,
                            add: *add,
                            inside,
                        },
                        _ => continue,
                    };
                }
            }
            specs
        })
        .boxed()
}

/// Each packet's checksums that may have a byte order of their own (CRCs
/// and sums wider than a byte) stored three times in four in the other
/// byte order than their family's, which they name (IR 2.6,
/// `decoding.md` §5.6): drawn after the commands, one pick for each
/// checksum in order, so what came before is drawn as it was.
pub(super) fn checksum_orders(specs: Vec<CommandSpec>) -> BoxedStrategy<Vec<CommandSpec>> {
    let count: usize = specs.iter().map(|spec| spec.checksums.len()).sum();
    (Just(specs), vec(proptest::bool::weighted(0.75), count))
        .prop_map(|(mut specs, picks)| {
            let mut picks = picks.into_iter();
            for spec in &mut specs {
                spec.sum_orders = spec
                    .checksums
                    .iter()
                    .map(|(_, algorithm, _)| picks.next().unwrap_or(false) && algorithm.has_order())
                    .collect();
            }
            specs
        })
        .boxed()
}

/// Whether an argument's buffer may come to hold a size tag or a
/// terminator, an argument that isn't a list, written as it is: a fixed
/// buffer of text or bytes, which keeps its room after the tag, so its
/// default and its states' names still fit; a buffer a length field gives
/// for a str or bytes argument without a default, whose values a request
/// draws from its length when it's made.
fn bufferable(encoder: &Encoder) -> bool {
    if encoder.list.is_some() || !matches!(encoder.through, Through::Plain) {
        return false;
    }
    match encoder.shape.len() {
        Some(Len::Fixed(_) | Len::Padded(..)) => true,
        Some(Len::Field {
            inside: Inside::Value,
            ..
        }) => {
            matches!(encoder.ty, ArgType::Str | ArgType::Bytes)
                && encoder.default.is_none()
                && encoder.unsent_default.is_none()
        }
        _ => false,
    }
}

/// A packet's command, with link fields when `linked`: none, one or two,
/// of any type and size, one of them now and then the last entry. Without
/// them, [`command_spec`] alone, drawing nothing more.
pub(super) fn linked_spec(little: bool, linked: bool) -> BoxedStrategy<CommandSpec> {
    if !linked {
        return command_spec(little);
    }
    let trailer = prop_oneof![
        select(TEXTS).prop_map(|text| Shape::Text(text, Len::Remaining)),
        Just(Shape::Bytes(Len::Remaining)),
    ];
    (
        command_spec(little),
        vec(link_slot(link_shape()), 0..=2),
        proptest::option::weighted(0.3, trailer),
    )
        .prop_map(|(mut spec, links, link_trailer)| {
            spec.links = links;
            spec.link_trailer = link_trailer;
            spec
        })
        .boxed()
}

/// A link field's shape: any a field at the top of a packet takes but the
/// rest of the payload, with no conversion or unit (§3.7).
fn link_shape() -> BoxedStrategy<Shape> {
    let lengths = || {
        prop_oneof![
            (1_usize..=8).prop_map(Len::Fixed),
            (1_usize..=8, any::<u8>()).prop_map(|(n, byte)| Len::Padded(n, byte)),
            any::<u8>().prop_map(Len::Terminator),
            length_field(),
        ]
    };
    // Strings and bytes have the most ways to be refused, so they're the
    // likeliest.
    prop_oneof![
        2 => (1_u32..=64).prop_map(Shape::Uint),
        2 => int_shape(1_u32..=64),
        2 => select(&[32_u32, 64][..]).prop_map(Shape::Float),
        1 => Just(Shape::Bool),
        3 => (select(TEXTS), lengths()).prop_map(|(text, len)| Shape::Text(text, len)),
        2 => lengths().prop_map(Shape::Bytes),
    ]
    .boxed()
}

pub(super) fn command_spec(little: bool) -> BoxedStrategy<CommandSpec> {
    (
        (
            vec((encoder(), proptest::bool::weighted(0.85)), 0..=5),
            vec(constant(), 0..=2),
            proptest::option::weighted(0.4, target_shape()),
            proptest::option::weighted(0.25, trailer(little)),
        ),
        vec((any::<Index>(), algorithm(), any::<Index>()), 0..=2),
        vec(any::<bool>(), 10),
        vec(any::<bool>(), 10),
        vec(array_draft(little), 0..=2),
        any::<bool>(),
        proptest::option::weighted(0.2, left_out_list()),
        vec(
            (
                proptest::bool::weighted(0.3),
                any::<bool>(),
                proptest::bool::weighted(0.3),
            ),
            8,
        ),
    )
        .prop_flat_map(
            |(
                (arguments, constants, target, trailer),
                checksums,
                flips,
                early,
                drafts,
                share,
                left_out,
                limits,
            )| {
                // An argument the set leaves out has a default (§2.4).
                let mut arguments: Vec<(Encoder, bool)> = arguments
                    .into_iter()
                    .map(|(encoder, encoded)| {
                        let encoded = encoded || encoder.default.is_none();
                        (encoder, encoded)
                    })
                    .collect();
                let mut items: Vec<Item> = arguments
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, encoded))| *encoded)
                    .map(|(index, _)| Item::Argument(index))
                    .collect();
                items.extend(
                    constants
                        .into_iter()
                        .map(|(shape, value)| Item::Constant(shape, value)),
                );
                let trailer_draft = match &trailer {
                    Some(Trailer::Array(draft)) => Some((**draft).clone()),
                    _ => None,
                };
                let (arrays, groups) = place_arrays(drafts, trailer_draft, share, &mut arguments);
                let trailer_array = matches!(trailer, Some(Trailer::Array(_)));
                for index in 0..arrays.len() - usize::from(trailer_array) {
                    items.push(Item::Array(index));
                }
                if let Some(encoder) = left_out {
                    arguments.push((encoder, false));
                }
                let trailer = trailer.map(|trailer| match trailer {
                    Trailer::Argument(encoder) => {
                        arguments.push((*encoder, true));
                        Item::Argument(arguments.len() - 1)
                    }
                    Trailer::Target(shape) => Item::Target(shape),
                    Trailer::Array(_) => Item::Array(arrays.len() - 1),
                });
                // One target field at most.
                if let (Some(shape), false) = (target, matches!(trailer, Some(Item::Target(_)))) {
                    items.push(Item::Target(shape));
                }
                let defaults = group_defaults(&groups, &arguments);
                (
                    Just(arguments),
                    Just(items).prop_shuffle(),
                    Just(flips),
                    Just(early),
                    Just(checksums),
                    Just(trailer),
                    Just(arrays),
                    Just(groups),
                    defaults,
                    Just(limits),
                )
            },
        )
        .prop_map(
            |(
                mut arguments,
                items,
                flips,
                early,
                checksums,
                trailer,
                arrays,
                mut groups,
                defaults,
                limits,
            )| {
                for (group, (count, lists)) in groups.iter_mut().zip(defaults) {
                    group.default = count;
                    for ((member, _), list) in group.members.iter().zip(lists) {
                        arguments[*member].0.default = list.map(as_literal);
                    }
                }
                // Some arguments the packet encodes have their range and
                // default in the packet (IR 2.2), and none in the catalog.
                // A packet accepts fewer of an enum's states (IR 2.3) only
                // for an argument it encodes, and requires one (IR 2.3)
                // only if it encodes it.
                for ((encoder, encoded), &(packet, wider, require)) in
                    arguments.iter_mut().zip(limits.iter().cycle())
                {
                    if !*encoded {
                        encoder.unaccepted.clear();
                    }
                    if require && *encoded {
                        require_argument(encoder);
                    }
                    if packet && *encoded && encoder.has_limits() {
                        encoder.limits = Limits::Packet { wider };
                    }
                }
                CommandSpec {
                    arguments,
                    items,
                    flips,
                    early,
                    checksums,
                    sum_orders: Vec::new(),
                    trailer,
                    arrays,
                    groups,
                    links: Vec::new(),
                    link_trailer: None,
                    trailing: Vec::new(),
                }
            },
        )
        .boxed()
}

/// Each packet's command ending in what runs to the end (a str or bytes
/// argument where it has no last entry) and one to three entries of one
/// size after it, which sit at the payload's end (IR 2.5, `decoding.md`
/// §5.2): arguments, constants, spare bits and checksums. Drawn after the
/// commands, so what came before is drawn as it was.
pub(super) fn trailing(specs: Vec<CommandSpec>) -> BoxedStrategy<Vec<CommandSpec>> {
    let ending = with_default(prop_oneof![
        select(TEXTS).prop_map(|text| encoder_of(ArgType::Str, Shape::Text(text, Len::Remaining))),
        Just(encoder_of(ArgType::Bytes, Shape::Bytes(Len::Remaining))),
    ]);
    let tail = prop_oneof![
        3 => sized_encoder().prop_map(|encoder| TailDraft::Argument(Box::new(encoder))),
        2 => constant()
            .prop_map(|(shape, value)| TailDraft::Drawn(Tail::Item(Item::Constant(shape, value)))),
        1 => (1_u32..=16).prop_map(|bits| TailDraft::Drawn(Tail::Padding(bits))),
        2 => (algorithm(), any::<Index>())
            .prop_map(|(algorithm, from)| TailDraft::Drawn(Tail::Checksum(algorithm, from))),
    ];
    let count = specs.len();
    (Just(specs), vec((ending, vec(tail, 1..=3)), count))
        .prop_map(|(mut specs, drawn)| {
            for (spec, (ending, tails)) in specs.iter_mut().zip(drawn) {
                if spec.trailer.is_none() {
                    spec.arguments.push((ending, true));
                    spec.trailer = Some(Item::Argument(spec.arguments.len() - 1));
                }
                for tail in tails {
                    let tail = match tail {
                        TailDraft::Argument(encoder) => {
                            spec.arguments.push((*encoder, true));
                            Tail::Item(Item::Argument(spec.arguments.len() - 1))
                        }
                        TailDraft::Drawn(tail) => tail,
                    };
                    spec.trailing.push(tail);
                }
            }
            specs
        })
        .boxed()
}

/// The spec with its link fields among its items, each holding a value of
/// `links` the packet doesn't hold already; a field left without one isn't
/// laid out. The first is the last entry when it has a shape for that and
/// the packet has no last entry.
fn with_links(mut spec: CommandSpec, links: &[String]) -> CommandSpec {
    let mut free = links.to_vec();
    let mut slots = std::mem::take(&mut spec.links).into_iter();
    if spec.trailer.is_none()
        && let Some(shape) = spec.link_trailer.take()
        && let Some(slot) = slots.next()
        && let Some(name) = take_link(&mut free, &slot.pick)
    {
        spec.trailer = Some(Item::Link(name, shape));
    }
    for slot in slots {
        if let Some(name) = take_link(&mut free, &slot.pick) {
            let at = slot.place.index(spec.items.len() + 1);
            spec.items.insert(at, Item::Link(name, slot.shape));
        }
    }
    spec
}

/// The packet requires the argument (IR 2.3): no request sent with it
/// takes the catalog's default, which only the catalog then has. A list in
/// a group keeps the count the group's defaults give, which is the count
/// any of its other defaulted lists gives.
pub(super) fn require_argument(encoder: &mut Encoder) {
    encoder.required = true;
    encoder.unsent_default = encoder.default.take();
}

/// The arrays, their lists placed among the command's arguments, and the
/// groups those lists form: each array's own, which the second of two
/// arrays that share a count field joins. When `share` and both arrays
/// have count fields, the second takes its count from the first's field,
/// so the field's size and the counts it holds are the first's (those that
/// give the second array a length of at least 0); its `multiply` and `add`
/// stay its own.
fn place_arrays(
    drafts: Vec<ArrayDraft>,
    trailer: Option<ArrayDraft>,
    share: bool,
    arguments: &mut Vec<(Encoder, bool)>,
) -> (Vec<ArraySpec>, Vec<Group>) {
    let mut drafts = drafts;
    let mut shared = false;
    if share
        && let [first, second] = drafts.as_mut_slice()
        && let (CountKind::Field { bits, .. }, CountKind::Field { multiply, add, .. }) =
            (first.count, second.count)
    {
        let scale = Scale { multiply, add };
        let counts: Vec<i64> = first
            .counts
            .iter()
            .copied()
            .filter(|count| scale.reaches(*count))
            .collect();
        if !counts.is_empty() {
            second.count = CountKind::Field {
                id: 0,
                bits,
                multiply,
                add,
            };
            second.bounds = bounds_of(scale, &counts);
            second.counts = counts;
            shared = true;
        }
    }
    let mut arrays = Vec::new();
    let mut groups: Vec<Group> = Vec::new();
    for (index, draft) in drafts.into_iter().chain(trailer).enumerate() {
        // A count field's id: the array's own, or the first's for the
        // second array of two that share it.
        let joins = shared && index == 1;
        let count = match draft.count {
            CountKind::Field {
                bits,
                multiply,
                add,
                ..
            } => CountKind::Field {
                id: if joins { 0 } else { index },
                bits,
                multiply,
                add,
            },
            other => other,
        };
        let scale = count.scale();
        let mut place = |encoder: Encoder| {
            let mut encoder = encoder;
            encoder.list = Some(draft.bounds);
            arguments.push((encoder, true));
            (arguments.len() - 1, scale)
        };
        let (element, members) = match draft.element {
            DraftElement::Scalar(encoder) => {
                let member = place(*encoder);
                (ElementSpec::Scalar(member.0), vec![member])
            }
            DraftElement::Records { fields, bits } => {
                let mut members = Vec::new();
                let fields = fields
                    .into_iter()
                    .map(|field| match field {
                        RecordField::List(encoder) => {
                            let member = place(encoder);
                            members.push(member);
                            RecordField::List(member.0)
                        }
                        RecordField::Constant(shape, value) => RecordField::Constant(shape, value),
                    })
                    .collect();
                (ElementSpec::Records { fields, bits }, members)
            }
        };
        let counts = draft.counts;
        match groups.first_mut() {
            Some(group) if joins => {
                group.members.extend(members);
                // The counts both arrays can be given.
                group.counts.retain(|count| counts.contains(count));
            }
            _ => groups.push(Group {
                members,
                counts,
                default: None,
            }),
        }
        arrays.push(ArraySpec { element, count });
    }
    (arrays, groups)
}

/// Each group's defaults: maybe a count, then for most members a list of
/// the length that count gives it, the others left without one (§2.5).
pub(super) fn group_defaults(
    groups: &[Group],
    arguments: &[(Encoder, bool)],
) -> Vec<BoxedStrategy<GroupDefaults>> {
    groups
        .iter()
        .map(|group| {
            let members: Vec<(Encoder, Scale)> = group
                .members
                .iter()
                .map(|(member, scale)| (arguments[*member].0.clone(), *scale))
                .collect();
            let size = members.len();
            (
                proptest::option::weighted(0.5, select(group.counts.clone())),
                vec(proptest::bool::weighted(0.8), size),
            )
                .prop_flat_map(move |(count, with)| {
                    let lists: Vec<BoxedStrategy<Option<Arg>>> = members
                        .iter()
                        .zip(&with)
                        .map(|((encoder, scale), with)| match count {
                            Some(count) if *with => list_value(encoder, scale.length(count))
                                .prop_map(Some)
                                .boxed(),
                            _ => Just(None).boxed(),
                        })
                        .collect();
                    let count = count.filter(|_| with.iter().any(|with| *with));
                    (Just(count), lists)
                })
                .boxed()
        })
        .collect()
}

/// The bounds of a list whose array takes these counts: the lengths they
/// give, from the least to the most. A `min` of 0 is the default, which is
/// left out.
fn bounds_of(scale: Scale, counts: &[i64]) -> Bounds {
    let least = counts.first().map_or(0, |count| scale.length(*count)) as u32;
    let most = counts.last().map_or(0, |count| scale.length(*count)) as u32;
    Bounds {
        min: (least > 0).then_some(least),
        max: Some(most),
    }
}

/// An array's count other than `remaining`, the bounds its lists then
/// have, and the counts it may be given. A fixed count is the bounds' `min`
/// and `max` both; a count field holds `max`, and its `add` is no more than
/// `min` (`spec/encoding.md` §3.6).
fn counted() -> BoxedStrategy<(CountKind, Bounds, Vec<i64>)> {
    let fixed = (0_u32..=4).prop_map(|count| {
        let kind = CountKind::Fixed(count);
        let counts = vec![i64::from(count)];
        (kind, bounds_of(kind.scale(), &counts), counts)
    });
    let field = (2_u32..=6, 1_u32..=3, -2_i64..=2)
        .prop_flat_map(|(bits, multiply, add)| {
            let step = i64::from(multiply);
            // The least raw value that counts at least 0 values.
            let least = if add >= 0 {
                0
            } else {
                (-add + step - 1) / step
            };
            let most = (1_i64 << bits) - 1;
            (
                Just((bits, multiply, add)),
                least..=(least + 2).min(most),
                0_i64..=2,
            )
                .prop_map(move |(shape, low, span)| (shape, low, (low + span).min(most)))
        })
        .prop_map(|((bits, multiply, add), low, high)| {
            // Its id is set where the array takes its place.
            let kind = CountKind::Field {
                id: 0,
                bits,
                multiply,
                add,
            };
            let counts: Vec<i64> = (low..=high).collect();
            (kind, bounds_of(kind.scale(), &counts), counts)
        });
    prop_oneof![1 => fixed, 2 => field].boxed()
}

/// An array of a list argument's values or of records. Where the count
/// varies, its elements are whole bytes (integers laid out whole), so what
/// follows keeps its bits; bit records go only in a big-endian family,
/// with a fixed count.
fn array_draft(little: bool) -> BoxedStrategy<ArrayDraft> {
    counted()
        .prop_flat_map(move |(count, bounds, counts)| {
            let variable = !matches!(count, CountKind::Fixed(_));
            draft(count, bounds, counts, little, variable)
        })
        .boxed()
}

fn draft(
    count: CountKind,
    bounds: Bounds,
    counts: Vec<i64>,
    little: bool,
    variable: bool,
) -> BoxedStrategy<ArrayDraft> {
    let make = move |element: DraftElement| ArrayDraft {
        count,
        bounds,
        counts: counts.clone(),
        element,
    };
    let scalar = element_encoder(variable, false)
        .prop_map(|encoder| DraftElement::Scalar(Box::new(encoder)));
    // A fixed count of bools, one bit each: flags packed into bits.
    let flags = Just(DraftElement::Scalar(Box::new(encoder_of(
        ArgType::Bool,
        Shape::Bool,
    ))));
    let records = |bits: bool| {
        vec(record_field(bits), 1..=3)
            .prop_filter("a record takes a list", |fields| {
                fields
                    .iter()
                    .any(|field| matches!(field, RecordField::List(_)))
            })
            .prop_map(move |fields| DraftElement::Records { fields, bits })
    };
    let element = match (little, variable) {
        (_, true) => prop_oneof![2 => scalar, 1 => records(false)].boxed(),
        (true, false) => prop_oneof![4 => scalar, 1 => flags, 2 => records(false)].boxed(),
        (false, false) => prop_oneof![
            4 => scalar,
            1 => flags,
            2 => records(false),
            2 => records(true),
        ]
        .boxed(),
    };
    element.prop_map(make).boxed()
}

/// A record's field: a list argument's element, or a constant. A bit
/// record's are big-endian integers and bools.
fn record_field(bits: bool) -> BoxedStrategy<RecordField<Encoder>> {
    let constant = if bits {
        prop_oneof![
            (1_u32..=12).prop_map(Shape::Uint),
            int_shape(2_u32..=12),
            Just(Shape::Bool),
        ]
        .prop_flat_map(|shape| {
            let value = match shape {
                Shape::Bool => any::<bool>().prop_map(Const::Bool).boxed(),
                _ => shape
                    .integers()
                    .unwrap_or(0..=0)
                    .prop_map(Const::Int)
                    .boxed(),
            };
            (Just(shape), value)
        })
        .boxed()
    } else {
        constant()
    };
    prop_oneof![
        3 => element_encoder(false, bits).prop_map(RecordField::List),
        1 => constant.prop_map(|(shape, value)| RecordField::Constant(shape, value)),
    ]
    .boxed()
}

/// The last entry's array: `remaining` elements, whole bytes, a third of
/// the time strings or bytes a terminator ends, whose size varies.
fn remaining_draft(little: bool) -> BoxedStrategy<ArrayDraft> {
    (0_u32..=2, proptest::option::of(0_u32..=3))
        .prop_flat_map(move |(min, extra)| {
            let max = extra.map(|extra| min + extra);
            let bounds = Bounds {
                min: (min > 0).then_some(min),
                max,
            };
            let counts: Vec<i64> = (min..=max.unwrap_or(min + 3)).map(i64::from).collect();
            let terminated = counts.clone();
            prop_oneof![
                2 => draft(CountKind::Remaining, bounds, counts, little, true),
                1 => terminated_encoder().prop_map(move |encoder| ArrayDraft {
                    count: CountKind::Remaining,
                    bounds,
                    counts: terminated.clone(),
                    element: DraftElement::Scalar(Box::new(encoder)),
                }),
            ]
        })
        .boxed()
}

/// A list argument the set leaves out (§2.4), so it has a default: any
/// element, any bounds.
pub(super) fn left_out_list() -> BoxedStrategy<Encoder> {
    (
        element_encoder(false, false),
        0_u32..=2,
        proptest::option::of(0_u32..=3),
    )
        .prop_flat_map(|(encoder, min, extra)| {
            let max = extra.map(|extra| min + extra);
            let mut encoder = encoder;
            encoder.list = Some(Bounds {
                min: (min > 0).then_some(min),
                max,
            });
            let length = min..=max.unwrap_or(min + 3);
            (Just(encoder), length)
        })
        .prop_flat_map(|(encoder, length)| {
            let values = list_value(&encoder, length as usize);
            (Just(encoder), values)
        })
        .prop_map(|(mut encoder, default)| {
            encoder.default = Some(as_literal(default));
            encoder
        })
        .boxed()
}

fn constant() -> BoxedStrategy<(Shape, Const)> {
    let integer = prop_oneof![(1_u32..=64).prop_map(Shape::Uint), int_shape(1_u32..=64)]
        .prop_flat_map(|shape| {
            let values = shape.integers().unwrap_or(0..=0);
            (Just(shape), values.prop_map(Const::Int))
        });
    let text = (
        select(TEXTS),
        prop_oneof![
            (1_usize..=6).prop_map(Len::Fixed),
            (1_usize..=6, any::<u8>()).prop_map(|(n, byte)| Len::Padded(n, byte)),
        ],
    )
        .prop_flat_map(|(text, len)| {
            let value = text_for(text, &len).prop_map(Const::Text);
            (Just(Shape::Text(text, len)), value)
        });
    prop_oneof![
        2 => integer,
        1 => any::<bool>().prop_map(|b| (Shape::Bool, Const::Bool(b))),
        1 => text,
    ]
    .boxed()
}

fn target_shape() -> BoxedStrategy<Shape> {
    let lengths = prop_oneof![
        (1_usize..=8).prop_map(Len::Fixed),
        (1_usize..=8, any::<u8>()).prop_map(|(n, byte)| Len::Padded(n, byte)),
        any::<u8>().prop_map(Len::Terminator),
        length_field(),
    ];
    prop_oneof![
        (1_u32..=64).prop_map(Shape::Uint),
        (1_u32..=64).prop_map(|bits| Shape::Int(bits, Form::TwosComplement)),
        (select(TEXTS), lengths).prop_map(|(text, len)| Shape::Text(text, len)),
    ]
    .boxed()
}

fn trailer(little: bool) -> BoxedStrategy<Trailer> {
    let text = with_default(
        select(TEXTS).prop_map(|text| encoder_of(ArgType::Str, Shape::Text(text, Len::Remaining))),
    );
    let bytes = with_default(Just(encoder_of(
        ArgType::Bytes,
        Shape::Bytes(Len::Remaining),
    )));
    prop_oneof![
        1 => text.prop_map(|encoder| Trailer::Argument(Box::new(encoder))),
        1 => bytes.prop_map(|encoder| Trailer::Argument(Box::new(encoder))),
        1 => select(TEXTS).prop_map(|text| Trailer::Target(Shape::Text(text, Len::Remaining))),
        2 => remaining_draft(little).prop_map(|draft| Trailer::Array(Box::new(draft))),
    ]
    .boxed()
}

/// The first field of every packet, and each packet's value of it: an
/// integer, or a tag in a fixed-length buffer. With a terminator, every
/// tag has one length, so the tags are values of one key (§7.2).
pub(super) fn key(count: usize) -> BoxedStrategy<(Shape, Vec<Const>)> {
    let sizes = select(&[2_u32, 3, 4, 5, 6, 7, 8, 16][..]);
    let integer = prop_oneof![sizes.clone().prop_map(Shape::Uint), int_shape(sizes)].prop_flat_map(
        move |shape| {
            let values = btree_set(shape.integers().unwrap_or(0..=0), count)
                .prop_map(|values| values.into_iter().map(Const::Int).collect::<Vec<_>>())
                .prop_shuffle();
            (Just(shape), values)
        },
    );
    let tag = (2_usize..=6, proptest::option::of(select(&[0_u8, b' '][..])))
        .prop_flat_map(|(bytes, terminator)| {
            let length = match terminator {
                Some(_) => (1..=bytes).boxed(),
                None => Just(bytes).boxed(),
            };
            (Just(bytes), Just(terminator), length)
        })
        .prop_flat_map(move |(bytes, terminator, length)| {
            let len = match terminator {
                Some(byte) => Len::Padded(bytes, byte),
                None => Len::Fixed(bytes),
            };
            let word = vec(select(&b"abcdefghij"[..]), length)
                .prop_map(|letters| letters.into_iter().map(char::from).collect::<String>());
            let tags = btree_set(word, count)
                .prop_map(|tags| tags.into_iter().map(Const::Text).collect::<Vec<_>>())
                .prop_shuffle();
            (Just(Shape::Text(Text::Ascii, len)), tags)
        });
    prop_oneof![2 => integer, 1 => tag].boxed()
}

/// The first field of every packet of a set keyed by bytes (IR 2.6), and
/// each packet's value of it: one key of `n` bytes (§7.2), the values
/// different bytes, more often letters, which strings can spell, than
/// any bytes. A bytes constant holds it in at least one packet, and
/// in each other a bytes constant or a string constant writing those
/// bytes, the same key: `n` letters, fixed or filling a buffer a
/// terminator would end, or `n − 1` letters and the terminator after them
/// in a buffer of `n` to `n + 3` bytes, whose key is those `n` bytes.
pub(super) fn bytes_key(count: usize) -> BoxedStrategy<Vec<(Shape, Const)>> {
    select(&[1_usize, 2, 3, 4, 8, 16][..])
        .prop_flat_map(move |n| {
            let letters = move |count: usize| vec(select(&b"abcdefghij"[..]), count);
            let written = if n >= 2 {
                let terminated = (letters(n - 1), select(&[0_u8, b' '][..])).prop_map(
                    |(mut bytes, terminator)| {
                        bytes.push(terminator);
                        bytes
                    },
                );
                prop_oneof![1 => vec(any::<u8>(), n), 2 => letters(n), 2 => terminated].boxed()
            } else {
                prop_oneof![1 => vec(any::<u8>(), n), 2 => letters(n)].boxed()
            };
            let spellings = vec(
                (
                    0_u8..3,
                    select(TEXTS),
                    select(&[0_u8, b' '][..]),
                    0_usize..=3,
                ),
                count,
            );
            (btree_set(written, count), spellings, any::<Index>())
        })
        .prop_map(move |(written, spellings, bytes_one)| {
            let bytes_one = bytes_one.index(count);
            written
                .into_iter()
                .zip(spellings)
                .enumerate()
                .map(|(index, (bytes, (pick, text, terminator, extra)))| {
                    let pick = if index == bytes_one { 0 } else { pick };
                    spelled(bytes, pick, text, terminator, extra)
                })
                .collect::<Vec<_>>()
        })
        .prop_shuffle()
        .boxed()
}

/// A key's bytes as a constant: a bytes constant (`pick` 0, or bytes no
/// string constant spells), else for letters a fixed string or one filling
/// a buffer `terminator` would end, and for letters and a terminator, a
/// string in a buffer `extra` bytes longer.
fn spelled(bytes: Vec<u8>, pick: u8, text: Text, terminator: u8, extra: usize) -> (Shape, Const) {
    let n = bytes.len();
    let letter = |byte: &u8| (b'a'..=b'j').contains(byte);
    let text_of = |letters: &[u8]| letters.iter().copied().map(char::from).collect::<String>();
    let letters = bytes.iter().all(letter);
    match (pick, bytes.split_last()) {
        (1, _) if letters => (
            Shape::Text(text, Len::Fixed(n)),
            Const::Text(text_of(&bytes)),
        ),
        (2, _) if letters => (
            Shape::Text(text, Len::Padded(n, terminator)),
            Const::Text(text_of(&bytes)),
        ),
        (1 | 2, Some((&last, front)))
            if !front.is_empty() && matches!(last, 0 | b' ') && front.iter().all(letter) =>
        {
            (
                Shape::Text(text, Len::Padded(n + extra, last)),
                Const::Text(text_of(front)),
            )
        }
        _ => (Shape::Bytes(Len::Fixed(n)), Const::Bytes(bytes)),
    }
}

/// The bytes a key constant is sure to write (§7.2): a bytes constant's, a
/// fixed string's, and a string's in a buffer a terminator ends, with the
/// terminator after it unless it fills the buffer. A key's string is
/// letters, which every text encoding writes as ASCII.
pub(super) fn certain_bytes(shape: &Shape, value: &Const) -> Option<Vec<u8>> {
    match (shape, value) {
        (Shape::Bytes(Len::Fixed(_)), Const::Bytes(bytes)) => Some(bytes.clone()),
        (Shape::Text(_, Len::Fixed(_)), Const::Text(text)) => Some(text.as_bytes().to_vec()),
        (Shape::Text(_, Len::Padded(size, terminator)), Const::Text(text)) => {
            let mut bytes = text.as_bytes().to_vec();
            if bytes.len() < *size {
                bytes.push(*terminator);
            }
            Some(bytes)
        }
        _ => None,
    }
}

/// Each packet with some of its constants, at the top level and in byte
/// records, replaced by bytes constants (IR 2.6, §3.2): drawn after the
/// commands, one pick for each such constant in order, so what came before
/// is drawn as it was.
pub(super) fn bytes_constants(specs: Vec<CommandSpec>) -> BoxedStrategy<Vec<CommandSpec>> {
    let count: usize = specs.iter().map(constant_count).sum();
    (
        Just(specs),
        vec(proptest::option::of(bytes_constant()), count),
    )
        .prop_map(|(mut specs, picks)| {
            let mut picks = picks.into_iter();
            for spec in &mut specs {
                for (shape, value) in constants(spec) {
                    if let Some(Some((bytes_shape, bytes))) = picks.next() {
                        *shape = bytes_shape;
                        *value = bytes;
                    }
                }
            }
            specs
        })
        .boxed()
}

/// How many constants [`constants`] gives of a packet.
fn constant_count(spec: &CommandSpec) -> usize {
    let top = spec
        .items
        .iter()
        .filter(|item| matches!(item, Item::Constant(..)))
        .count();
    let records: usize = spec
        .arrays
        .iter()
        .map(|array| match &array.element {
            ElementSpec::Records {
                fields,
                bits: false,
            } => fields
                .iter()
                .filter(|field| matches!(field, RecordField::Constant(..)))
                .count(),
            _ => 0,
        })
        .sum();
    top + records
}

/// A packet's constants at the top level, in item order, then in its byte
/// records, array by array: those a bytes constant may replace.
fn constants(spec: &mut CommandSpec) -> Vec<(&mut Shape, &mut Const)> {
    let top = spec.items.iter_mut().filter_map(|item| match item {
        Item::Constant(shape, value) => Some((shape, value)),
        _ => None,
    });
    let records = spec
        .arrays
        .iter_mut()
        .filter_map(|array| match &mut array.element {
            ElementSpec::Records {
                fields,
                bits: false,
            } => Some(fields),
            _ => None,
        })
        .flatten()
        .filter_map(|field| match field {
            RecordField::Constant(shape, value) => Some((shape, value)),
            RecordField::List(_) => None,
        });
    top.chain(records).collect()
}

/// A bytes constant (IR 2.6): 1 to 6 bytes, now and then 16, of any value.
fn bytes_constant() -> BoxedStrategy<(Shape, Const)> {
    prop_oneof![4 => 1_usize..=6, 1 => Just(16_usize)]
        .prop_flat_map(|n| {
            vec(any::<u8>(), n)
                .prop_map(move |bytes| (Shape::Bytes(Len::Fixed(n)), Const::Bytes(bytes)))
        })
        .boxed()
}

/// Places entries one after another, as `decoding.md` §5.2 reads them.
/// `at` is where the next entry starts if every value of varying length is
/// empty; those take whole bytes, so `at` modulo 8 is exact either way.
struct Placer {
    little: bool,
    at: u64,
    /// Whether `at` is the next entry's position in every payload.
    fixed: bool,
    /// Byte-aligned positions of earlier entries, in every payload.
    starts: Vec<u64>,
    entries: Vec<Placed>,
    /// Whether each entry starts where it does in every payload.
    statics: Vec<bool>,
}

impl Placer {
    fn push(&mut self, entry: Placed) {
        self.statics.push(self.fixed);
        self.entries.push(entry);
    }

    fn pad_to_byte(&mut self) {
        let skip = (8 - self.at % 8) % 8;
        if skip > 0 {
            self.push(Placed::Padding(skip));
            self.at += skip;
        }
    }

    fn note_start(&mut self) {
        if self.fixed && self.at.is_multiple_of(8) && !self.starts.contains(&self.at) {
            self.starts.push(self.at);
        }
    }

    /// Whether a value of `bits` at the next position spans bytes.
    fn spans(&self, bits: Option<u32>) -> bool {
        bits.is_some_and(|bits| !inside_one_byte(self.at, bits))
    }

    /// Strings and bytes start on a byte; little-endian numbers that span
    /// bytes are whole bytes on byte boundaries (widened if need be); a
    /// byte order is spelled only where it differs from the family's and
    /// matters (§2.1, §2.2).
    fn field(&mut self, name: String, shape: Shape, flip: bool, source: Source) {
        let mut shape = shape;
        let mut little = self.little;
        let mut explicit = false;
        if flip && (shape.ordered() || shape.tag_ordered()) {
            little = !little;
            explicit = true;
        }
        let ordered_little = little && shape.ordered();
        if matches!(shape, Shape::Text(..) | Shape::Bytes(_))
            || (ordered_little && self.spans(shape.bits()))
        {
            self.pad_to_byte();
        }
        if let Some(bits) = shape.bits()
            && ordered_little
            && self.spans(Some(bits))
            && bits % 8 != 0
        {
            shape = shape.widened(bits.div_ceil(8) * 8);
        }
        if explicit && !self.spans(shape.bits()) {
            explicit = false;
            little = self.little;
        }
        self.note_start();
        let bits = shape.bits();
        self.push(Placed::Field {
            name,
            shape,
            little,
            explicit,
            source,
            pointer: Vec::new(),
        });
        match bits {
            Some(bits) => self.at += u64::from(bits),
            None => self.fixed = false,
        }
    }

    /// A checksum on a byte boundary, covering from an earlier byte-aligned
    /// position every payload has; with `flipped`, stored in the other
    /// byte order than its family's.
    fn checksum(&mut self, name: String, algorithm: Algorithm, from: &Index, flipped: bool) {
        self.pad_to_byte();
        let candidates: Vec<u64> = self
            .starts
            .iter()
            .copied()
            .filter(|start| *start < self.at)
            .collect();
        let from_bits = match candidates.len() {
            0 => 0,
            count => candidates[from.index(count)],
        };
        self.note_start();
        self.at += u64::from(algorithm.bits());
        self.push(Placed::Checksum {
            name,
            algorithm,
            from_bits,
            little: self.little != flipped,
        });
    }

    /// The field that holds an item's length, if a field does.
    fn length_field(&mut self, item: &Item, name: &str, arguments: &[(Encoder, bool)]) {
        if let Some(Len::Field { bits, .. }) =
            item_shape(item, arguments).as_ref().and_then(Shape::len)
        {
            self.field(
                format!("{name}_len"),
                Shape::Uint(*bits),
                false,
                Source::Length(name.to_string()),
            );
        }
    }

    /// An item, after the field that holds its length unless that field
    /// is placed already.
    fn item(
        &mut self,
        item: &Item,
        flip: bool,
        name: String,
        measured: bool,
        arguments: &[(Encoder, bool)],
    ) {
        if !measured {
            self.length_field(item, &name, arguments);
        }
        let (source, shape) = match item {
            Item::Argument(index) => (Source::Argument(*index), arguments[*index].0.shape.clone()),
            Item::Constant(shape, value) => (Source::Constant(value.clone()), shape.clone()),
            Item::Target(shape) => (Source::Target, shape.clone()),
            Item::Link(link, shape) => (Source::Link(link.clone()), shape.clone()),
            // Laid out by `array`.
            Item::Array(_) => return,
        };
        self.field(name, shape, flip, source);
    }

    /// An array (§3.6), after its count field unless an array that shares
    /// it placed it already. Each element starts where the last ended:
    /// strings, bytes and little-endian numbers start on a byte, which the
    /// array's start then keeps, every element being whole bytes. Records
    /// are laid out from their own start, byte records padded to whole
    /// bytes. A fixed count of elements of one size keeps every later
    /// position static.
    fn array(
        &mut self,
        name: String,
        spec: &ArraySpec,
        flip: bool,
        arguments: &[(Encoder, bool)],
        counts: &mut Vec<(usize, String)>,
        type_name: String,
    ) {
        let count = match spec.count {
            CountKind::Fixed(count) => Counted::Fixed(count),
            CountKind::Remaining => Counted::Remaining,
            CountKind::Field {
                id,
                bits,
                multiply,
                add,
            } => {
                let field = match counts.iter().find(|(placed, _)| *placed == id) {
                    Some((_, field)) => field.clone(),
                    None => {
                        let field = format!("{name}_n");
                        self.field(field.clone(), Shape::Uint(bits), false, Source::Count);
                        counts.push((id, field.clone()));
                        field
                    }
                };
                Counted::Field {
                    name: field,
                    multiply,
                    add,
                }
            }
        };
        // Reading to the packet's end, which is on a byte, it starts on one
        // (`decoding.md` §5.2).
        if matches!(spec.count, CountKind::Remaining) {
            self.pad_to_byte();
        }
        // A varying count keeps what follows on its bits only with whole
        // bytes; a little-endian integer is whole bytes wherever it starts.
        let whole = !matches!(spec.count, CountKind::Fixed(_));
        let (elements, element_bits) = match &spec.element {
            ElementSpec::Scalar(argument) => {
                let mut shape = arguments[*argument].0.shape.clone();
                let mut little = self.little;
                let mut explicit = false;
                if flip && shape.ordered() && shape.bits().is_some_and(|bits| bits >= 16) {
                    little = !little;
                    explicit = true;
                }
                if let Some(bits) = shape.bits()
                    && shape.ordered()
                    && bits % 8 != 0
                    && (whole || little)
                {
                    shape = shape.widened(bits.div_ceil(8) * 8);
                }
                if matches!(shape, Shape::Text(..) | Shape::Bytes(_))
                    || (shape.ordered() && little)
                    || explicit
                {
                    self.pad_to_byte();
                }
                let bits = shape.bits();
                let elements = Elements::Scalar {
                    argument: *argument,
                    shape,
                    little,
                    explicit,
                };
                (elements, bits)
            }
            ElementSpec::Records { fields, bits } => {
                let mut record = Placer {
                    little: self.little,
                    at: 0,
                    fixed: true,
                    starts: Vec::new(),
                    entries: Vec::new(),
                    statics: Vec::new(),
                };
                for (position, field) in fields.iter().enumerate() {
                    let (shape, source) = match field {
                        RecordField::List(argument) => (
                            arguments[*argument].0.shape.clone(),
                            Source::Argument(*argument),
                        ),
                        RecordField::Constant(shape, value) => {
                            (shape.clone(), Source::Constant(value.clone()))
                        }
                    };
                    record.field(format!("r{position}"), shape, false, source);
                }
                if !bits {
                    record.pad_to_byte();
                    self.pad_to_byte();
                }
                let size = record.fixed.then_some(record.at as u32);
                let elements = Elements::Records {
                    name: type_name,
                    entries: record.entries,
                };
                (elements, size)
            }
        };
        self.note_start();
        self.push(Placed::Array {
            name,
            count,
            elements,
            pointer: Vec::new(),
        });
        match (spec.count, element_bits) {
            (CountKind::Fixed(count), Some(bits)) => {
                self.at += u64::from(count) * u64::from(bits);
            }
            _ => self.fixed = false,
        }
    }
}

fn item_shape(item: &Item, arguments: &[(Encoder, bool)]) -> Option<Shape> {
    match item {
        Item::Argument(index) => Some(arguments[*index].0.shape.clone()),
        Item::Constant(shape, _) | Item::Target(shape) | Item::Link(_, shape) => {
            Some(shape.clone())
        }
        Item::Array(_) => None,
    }
}

/// Lays a packet out, its link fields holding values of `links`, the link
/// values its family declares; with `length_bits`, a field of that many
/// bits right after the key that holds the payload's length (IR 2.5), its
/// `length` left for the caller to give.
pub(super) fn lay_out(
    index: usize,
    spec: CommandSpec,
    key: (Shape, Const),
    little: bool,
    apid: Option<i64>,
    links: &[String],
    length_bits: Option<u32>,
) -> Layout {
    let spec = with_links(spec, links);
    let mut placer = Placer {
        little,
        at: 0,
        fixed: true,
        starts: Vec::new(),
        entries: Vec::new(),
        statics: Vec::new(),
    };
    placer.field("op".into(), key.0, false, Source::Constant(key.1));
    if let Some(bits) = length_bits {
        placer.field("len".into(), Shape::Uint(bits), false, Source::Packet);
    }
    let early = |position: usize| spec.early.get(position).copied().unwrap_or(false);
    for (position, item) in spec.items.iter().enumerate() {
        if early(position) {
            placer.length_field(item, &format!("f{position}"), &spec.arguments);
        }
    }
    let count = spec.items.len();
    let orders = spec.sum_orders;
    let checksums: Vec<(usize, Algorithm, Index, bool)> = spec
        .checksums
        .into_iter()
        .enumerate()
        .map(|(k, (before, algorithm, from))| {
            let flipped = orders.get(k).copied().unwrap_or(false);
            (before.index(count + 1), algorithm, from, flipped)
        })
        .collect();
    let mut sums = 0;
    let mut counts = Vec::new();
    for position in 0..=count {
        for (_, algorithm, from, flipped) in checksums.iter().filter(|(at, ..)| *at == position) {
            placer.checksum(format!("c{sums}"), algorithm.clone(), from, *flipped);
            sums += 1;
        }
        let flip = spec.flips.get(position).copied().unwrap_or(false);
        match spec.items.get(position) {
            Some(Item::Array(array)) => placer.array(
                format!("f{position}"),
                &spec.arrays[*array],
                flip,
                &spec.arguments,
                &mut counts,
                format!("t{index}_{position}"),
            ),
            Some(item) => placer.item(
                item,
                flip,
                format!("f{position}"),
                early(position),
                &spec.arguments,
            ),
            None => {}
        }
    }
    match &spec.trailer {
        Some(Item::Array(array)) => placer.array(
            "rest".into(),
            &spec.arrays[*array],
            false,
            &spec.arguments,
            &mut counts,
            format!("t{index}_rest"),
        ),
        Some(trailer) => placer.item(trailer, false, "rest".into(), false, &spec.arguments),
        None => {}
    }
    // After what runs to the end, entries of one size that end on a byte,
    // as it does (IR 2.5).
    for (position, tail) in spec.trailing.iter().enumerate() {
        match tail {
            Tail::Item(item) => {
                placer.item(item, false, format!("t{position}"), false, &spec.arguments);
            }
            Tail::Padding(bits) => {
                placer.push(Placed::Padding(u64::from(*bits)));
                placer.at += u64::from(*bits);
            }
            Tail::Checksum(algorithm, from) => {
                placer.checksum(format!("t{position}"), algorithm.clone(), from, false);
            }
        }
    }
    if !spec.trailing.is_empty() {
        placer.pad_to_byte();
    }
    Layout {
        name: format!("C{index}"),
        command: format!("cmd.c{index}"),
        encoding: Encoding::Binary,
        little,
        apid,
        arguments: spec.arguments,
        entries: placer.entries,
        statics: placer.statics,
        groups: spec.groups,
        links: links.to_vec(),
        length: None,
    }
}
