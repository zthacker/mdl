//! Requests, the payload each encodes to (`spec/encoding.md` §3, §4), and
//! what decoding that payload gives back (§7.4).

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;

use super::values::{
    bytes_for, list_value, spell, text_for, to_argument, unrounded, value, value_of, wide_doubles,
};
use super::{
    Arg, ArgType, Const, Counted, Decoded, Elements, Encoder, Encoding, Given, Layout, Len, Placed,
    Request, Shape, Source, Target, Through, json,
};
use crate::layout::{Raw, Text, binary32, binary32_bits, convert, encode, put_bits};

/// A valid request, before what it encodes to is worked out: each
/// argument's spelled value, if given, by catalog index; the target; the
/// given arguments in the order the request gives them; and its link
/// values, by name, in code point order.
#[derive(Debug, Clone)]
pub(super) struct Parts {
    pub(super) given: Vec<Option<Given>>,
    pub(super) target: Option<Target>,
    pub(super) named: Vec<(String, Given)>,
    pub(super) link: Vec<(String, Raw)>,
}

/// A request for a packet's command, with the payload it encodes to and
/// what decoding that payload gives back; for a JSON packet, the seed its
/// payload is written another way with.
pub(super) fn request(layout: Layout) -> BoxedStrategy<Request> {
    let seed = match layout.encoding {
        Encoding::Binary => Just(None).boxed(),
        Encoding::Json => any::<u64>().prop_map(Some).boxed(),
    };
    (Just(layout.clone()), parts(&layout), seed)
        .prop_map(|(layout, parts, seed)| outcome(&layout, parts, seed))
        .boxed()
}

/// A valid request's parts: values the catalog allows, arguments with
/// defaults sometimes left out, in any order. The lists of a group take one
/// count, their defaults' when the request leaves one of them out, each
/// list as long as that count makes its array. A layout without link
/// values draws nothing for them.
pub(super) fn parts(layout: &Layout) -> BoxedStrategy<Parts> {
    let choices: Vec<BoxedStrategy<(i64, Vec<bool>)>> = layout
        .groups
        .iter()
        .map(|group| {
            let leave = vec(any::<bool>(), group.members.len());
            (select(group.counts.clone()), leave).boxed()
        })
        .collect();
    let target = match layout.target() {
        Some(shape) => target_value(shape).prop_map(Some).boxed(),
        None => Just(None).boxed(),
    };
    let link = if layout.links.is_empty() {
        Just(Vec::new()).boxed()
    } else {
        link_values(layout)
    };
    (Just(layout.clone()), choices, target, link)
        .prop_flat_map(|(layout, choices, target, link)| {
            let given: Vec<BoxedStrategy<Option<Given>>> = (0..layout.arguments.len())
                .map(|index| given_value(&layout, &choices, index))
                .collect();
            (given, Just(target), Just(link))
        })
        .prop_flat_map(|(given, target, link)| {
            let named: Vec<(String, Given)> = given
                .iter()
                .enumerate()
                .filter_map(|(index, given)| {
                    given.clone().map(|given| (format!("a{index}"), given))
                })
                .collect();
            (
                Just(given),
                Just(target),
                Just(named).prop_shuffle(),
                Just(link),
            )
        })
        .prop_map(|(given, target, named, link)| Parts {
            given,
            target,
            named,
            link,
        })
        .boxed()
}

/// The link values a valid request gives (§1, §3.7): a value each of the
/// packet's link fields holds, and now and then one for a value the family
/// declares that the packet doesn't hold, which encoding ignores, of any
/// kind, even one no field of the packet's could take. By name, in code
/// point order.
fn link_values(layout: &Layout) -> BoxedStrategy<Vec<(String, Raw)>> {
    let held = layout.link_fields();
    let values: Vec<BoxedStrategy<Option<(String, Raw)>>> = layout
        .links
        .iter()
        .map(|name| {
            let name = name.clone();
            match held.iter().find(|(_, link, _)| *link == name) {
                Some((_, _, shape)) => link_value(shape, layout.encoding)
                    .prop_map(move |raw| Some((name.clone(), raw)))
                    .boxed(),
                None => proptest::option::weighted(0.3, ignored_value())
                    .prop_map(move |raw| raw.map(|raw| (name.clone(), raw)))
                    .boxed(),
            }
        })
        .collect();
    values
        .prop_map(|values| values.into_iter().flatten().collect())
        .boxed()
}

/// A raw value a link field of `shape` takes (§3.7, §9.2): an integer it
/// holds; a float, or an integer a double holds exactly, in a float field,
/// which in a binary one takes any value (NaN with any payload, signaling
/// or quiet, and the infinities included) and in a 32-bit one leans toward
/// values binary32 rounding decides, and in a JSON one any finite double;
/// a bool; text or bytes of a length the field takes, without its
/// terminator.
fn link_value(shape: &Shape, encoding: Encoding) -> BoxedStrategy<Raw> {
    let binary = encoding == Encoding::Binary;
    match shape {
        Shape::Uint(_) | Shape::Int(..) => {
            let held = shape.integers().unwrap_or(0..=0);
            let (low, high) = (*held.start(), *held.end());
            let signed = matches!(shape, Shape::Int(..));
            prop_oneof![
                2 => held,
                1 => select(vec![low, high, 0.clamp(low, high)]),
            ]
            .prop_map(move |n| integer_raw(n, signed))
            .boxed()
        }
        Shape::Float(32) if binary => prop_oneof![
            // Every binary32, NaNs with every payload among them.
            4 => any::<u32>().prop_map(|bits| Raw::Float(binary32(bits))),
            // A binary32 NaN of either sign, signaling or quiet, with any
            // payload, which random bits seldom give: the field keeps it
            // bit for bit (§4), where a float conversion quiets one.
            2 => (any::<bool>(), any::<bool>(), 1_u32..(1 << 22)).prop_map(
                |(negative, quiet, payload)| {
                    let sign = if negative { 0x8000_0000 } else { 0 };
                    let quiet = if quiet { 0x0040_0000 } else { 0 };
                    Raw::Float(binary32(sign | 0x7F80_0000 | quiet | payload))
                }
            ),
            // Any double binary32's range rounds to a finite value from,
            // and halfway between two neighbouring binary32 values.
            2 => (-f64::from(f32::MAX)..=f64::from(f32::MAX)).prop_map(Raw::Float),
            2 => any::<f32>()
                .prop_filter("a finite binary32 below the largest", |f| {
                    f.is_finite() && *f != f32::MAX
                })
                .prop_map(|f| Raw::Float((f64::from(f) + f64::from(f.next_up())) / 2.0)),
            // The largest double that doesn't round past binary32's range.
            1 => select(vec![1.0, -1.0])
                .prop_map(|sign: f64| Raw::Float(sign * binary32_edge().next_down())),
            // A binary64 NaN, whose top 23 fraction bits are all its
            // binary32 keeps, sometimes none of them set.
            1 => (any::<bool>(), 1_u64..(1 << 29), any::<u64>()).prop_map(|(negative, low, high)| {
                let sign = if negative { 1 << 63 } else { 0 };
                let fraction = if high % 2 == 0 { low } else { (high & ((1 << 52) - 1)) | 1 };
                Raw::Float(f64::from_bits(sign | (0x7FF << 52) | fraction))
            }),
            2 => exact_integer(),
        ]
        .boxed(),
        Shape::Float(_) if binary => prop_oneof![
            // Any bits, with NaN, the infinities and both zeros more often
            // than random bits give them.
            4 => any::<u64>().prop_map(|bits| Raw::Float(f64::from_bits(bits))),
            1 => select(vec![
                0x7FF8_0000_0000_0000_u64,
                0x7FF0_0000_0000_0001,
                0xFFF8_0000_0000_0001,
                0x7FF0_0000_0000_0000,
                0xFFF0_0000_0000_0000,
                0x8000_0000_0000_0000,
                1,
            ])
            .prop_map(|bits| Raw::Float(f64::from_bits(bits))),
            2 => exact_integer(),
        ]
        .boxed(),
        Shape::Float(_) => prop_oneof![
            3 => wide_doubles().prop_map(Raw::Float),
            1 => select(vec![0.0, -0.0]).prop_map(Raw::Float),
            2 => exact_integer(),
        ]
        .boxed(),
        Shape::Bool => any::<bool>().prop_map(Raw::Bool).boxed(),
        Shape::Text(text, len) => text_for(*text, len).prop_map(Raw::Str).boxed(),
        Shape::Bytes(len) => bytes_for(len).prop_map(Raw::Bytes).boxed(),
    }
}

/// An integer a double holds exactly, which a float field takes as that
/// double (§9.2): small ones, ones near 2^24, where binary32 starts to
/// round them, and up to 2^53 either way.
fn exact_integer() -> BoxedStrategy<Raw> {
    const LIMIT: i64 = 1 << 53;
    prop_oneof![
        -1000_i64..=1000,
        (1_i64 << 24) - 3..=(1 << 24) + 3,
        select(vec![LIMIT, -LIMIT, LIMIT - 1]),
        -LIMIT..=LIMIT,
    ]
    .prop_map(Raw::Int)
    .boxed()
}

/// The double halfway between binary32's largest value and the next
/// power of two, 2^128 − 2^103: it and anything past it round past
/// binary32's range, ties going to even (§3.1).
pub(super) fn binary32_edge() -> f64 {
    f64::from(f32::MAX) + 2_f64.powi(103)
}

/// A value for a link value the packet doesn't hold, which encoding
/// ignores: of any kind.
pub(super) fn ignored_value() -> BoxedStrategy<Raw> {
    prop_oneof![
        any::<u32>().prop_map(|n| Raw::Uint(u64::from(n))),
        any::<i32>().prop_map(|n| Raw::Int(i64::from(n))),
        (-1e6..1e6_f64).prop_map(Raw::Float),
        any::<bool>().prop_map(Raw::Bool),
        text_for(Text::Utf8, &Len::Fixed(3)).prop_map(Raw::Str),
        vec(any::<u8>(), 0..=3).prop_map(Raw::Bytes),
    ]
    .boxed()
}

/// An integer raw value: a signed field's as an int, else as a uint.
fn integer_raw(n: i128, signed: bool) -> Raw {
    if signed {
        Raw::Int(n as i64)
    } else {
        Raw::Uint(n as u64)
    }
}

/// The value a request gives an argument, or none: a list of the length its
/// group's count gives it, unless the request leaves it out.
fn given_value(
    layout: &Layout,
    choices: &[(i64, Vec<bool>)],
    index: usize,
) -> BoxedStrategy<Option<Given>> {
    let (encoder, encoded) = &layout.arguments[index];
    let spelled = |values: BoxedStrategy<Arg>| {
        (values, any::<u8>())
            .prop_map(|(value, how)| spell(&value, how))
            .boxed()
    };
    let in_group = layout
        .groups
        .iter()
        .zip(choices)
        .find_map(|(group, choice)| {
            let place = group
                .members
                .iter()
                .position(|(member, _)| *member == index)?;
            Some((group, choice, place))
        });
    if let Some((group, (count, leave), place)) = in_group {
        // A list with a default may be left out, and takes it; the group's
        // other lists then take the count it gives.
        let left_out = |at: usize| {
            let (member, _) = group.members[at];
            leave[at] && layout.arguments[member].0.default.is_some()
        };
        if left_out(place) {
            return Just(None).boxed();
        }
        let count = match group.default {
            Some(default) if (0..group.members.len()).any(left_out) => default,
            _ => *count,
        };
        let (_, scale) = group.members[place];
        return spelled(list_value(encoder, scale.length(count)))
            .prop_map(Some)
            .boxed();
    }
    match (&encoder.default, *encoded) {
        (None, _) => spelled(value(encoder)).prop_map(Some).boxed(),
        // An optional field's argument (IR 2.7) left out, given, or given
        // its default, which is written like any value.
        (Some(default), true) if encoder.optional => prop_oneof![
            2 => Just(None),
            2 => spelled(value(encoder)).prop_map(Some),
            1 => spelled(Just(default.clone()).boxed()).prop_map(Some),
        ]
        .boxed(),
        (Some(_), true) => proptest::option::of(spelled(value(encoder))).boxed(),
        // A set that leaves an argument out takes only its default.
        (Some(default), false) => {
            proptest::option::of(spelled(Just(default.clone()).boxed())).boxed()
        }
    }
}

/// A native id a target field holds: an integer it holds (maybe spelled as
/// text), or text it takes, which may spell an integer and is never empty
/// (`spec/api.md` §1).
fn target_value(shape: &Shape) -> BoxedStrategy<Target> {
    match shape {
        Shape::Text(text, len) => {
            let avoid = len.terminator();
            let integer = len.lengths().prop_flat_map(decimal).prop_filter_map(
                "an integer the buffer takes",
                move |digits| {
                    let fits = !avoid.is_some_and(|byte| digits.as_bytes().contains(&byte));
                    match native(&digits) {
                        Target::Int(n) if fits => Some(n),
                        _ => None,
                    }
                },
            );
            prop_oneof![
                text_for(*text, len)
                    .prop_filter("a native id is never empty", |text| !text.is_empty())
                    .prop_map(Target::Text),
                (integer, any::<bool>()).prop_map(|(n, as_text)| spelled_id(n, as_text)),
            ]
            .boxed()
        }
        _ => {
            let held = shape.integers().unwrap_or(0..=0);
            (held, any::<bool>())
                .prop_map(|(n, as_text)| spelled_id(n, as_text))
                .boxed()
        }
    }
}

fn spelled_id(n: i128, as_text: bool) -> Target {
    if as_text {
        Target::Text(n.to_string())
    } else {
        Target::Int(n)
    }
}

/// An integer's decimal spelling of exactly `n` characters, maybe negative.
fn decimal(n: usize) -> BoxedStrategy<String> {
    (any::<bool>(), any::<u64>())
        .prop_map(move |(negative, seed)| {
            let negative = negative && n >= 2;
            let digits = if negative { n - 1 } else { n };
            if digits == 0 || digits > 19 {
                return String::new();
            }
            let least = if digits == 1 {
                u64::from(negative)
            } else {
                10_u64.pow(digits as u32 - 1)
            };
            let most = 10_u128.pow(digits as u32) - 1;
            let span = most - u128::from(least) + 1;
            let magnitude = u128::from(least) + u128::from(seed) % span;
            if negative {
                format!("-{magnitude}")
            } else {
                magnitude.to_string()
            }
        })
        .boxed()
}

/// A native id as text (`spec/bindings.md` §3): an integer when it's in an
/// integer's one decimal spelling and between −2^63 and 2^64 − 1.
pub(super) fn native(text: &str) -> Target {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let canonical = !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && text != "-0";
    match text.parse::<i128>() {
        Ok(n) if canonical && (i128::from(i64::MIN)..=i128::from(u64::MAX)).contains(&n) => {
            Target::Int(n)
        }
        _ => Target::Text(text.to_string()),
    }
}

/// What a request encodes to, and what decoding that gives back.
pub(super) fn outcome(layout: &Layout, parts: Parts, seed: Option<u64>) -> Request {
    let Parts {
        given,
        target,
        named,
        link,
    } = parts;
    let values = values(layout, &given);
    let respelled = seed.map(|seed| json::respelled(layout, &values, target.as_ref(), &link, seed));
    let written = packed(layout, &values, target.as_ref(), &link);
    let decoded_values: Vec<Option<Arg>> = layout
        .arguments
        .iter()
        .zip(&written.arguments)
        .map(|((encoder, _), raw)| raw.as_ref().map(|raw| decoded_value(encoder, raw)))
        .collect();
    let arguments: Vec<(String, Arg)> = layout
        .arguments
        .iter()
        .zip(&decoded_values)
        .enumerate()
        .filter_map(|(index, ((encoder, _), decoded))| {
            // What its field holds, else its default: for an argument the
            // set doesn't encode, and for one whose optional field's
            // member is missing (§2.7).
            let value = decoded.clone().or_else(|| encoder.default.clone());
            value.map(|value| (format!("a{index}"), value))
        })
        .collect();
    let decoded_target = written.target.as_ref().map(|raw| match raw {
        Raw::Uint(n) => Target::Int(i128::from(*n)),
        Raw::Int(n) => Target::Int(i128::from(*n)),
        Raw::Str(text) => native(text),
        other => Target::Text(format!("not generated: {other:?}")),
    });
    // A link field gives the raw value it holds, as a request gives one
    // (§7.4).
    let again = packed(
        layout,
        &decoded_values,
        decoded_target.as_ref(),
        &written.link,
    )
    .payload;
    let names = |pick: &dyn Fn(usize, bool) -> bool| -> Vec<String> {
        layout
            .arguments
            .iter()
            .enumerate()
            .filter(|(index, (_, encoded))| pick(*index, *encoded))
            .map(|(index, _)| format!("a{index}"))
            .collect()
    };
    Request {
        command: layout.command.clone(),
        arguments: named,
        target,
        link,
        metadata: layout
            .apid
            .map(|apid| vec![("apid".to_string(), apid)])
            .unwrap_or_default(),
        payload: written.payload,
        record: written.record,
        defaulted: names(&|index, _| given[index].is_none()),
        decoded: Decoded {
            arguments,
            defaulted: names(&|index, encoded| !encoded || values[index].is_none()),
            target: decoded_target,
            link: written.link,
        },
        again,
        respelled,
        longer: None,
    }
}

/// Each encoded argument's value, given or its default, by catalog index;
/// none for one left out whose field is optional, which is then not
/// written (IR 2.7, §2.7).
pub(super) fn values(layout: &Layout, given: &[Option<Given>]) -> Vec<Option<Arg>> {
    layout
        .arguments
        .iter()
        .zip(given)
        .map(|((encoder, encoded), given)| match (encoded, given) {
            (false, _) => None,
            (true, Some(given)) => Some(value_of(given, &encoder.ty)),
            (true, None) if encoder.optional => None,
            (true, None) => encoder.default.clone(),
        })
        .collect()
}

/// A payload and what its fields hold.
pub(super) struct Packed {
    pub(super) payload: Vec<u8>,
    pub(super) record: Vec<(String, Raw)>,
    /// Each encoded argument's raw value, by argument index.
    pub(super) arguments: Vec<Option<Raw>>,
    pub(super) target: Option<Raw>,
    /// Each link field's raw value, by the link value it holds, in code
    /// point order.
    pub(super) link: Vec<(String, Raw)>,
    /// Each field's, checksum's and array's place in the payload, by entry
    /// index: its first bit and how many bits it takes.
    pub(super) places: Vec<Option<(u64, u64)>>,
    /// Each array's elements' places, by entry index (none for other
    /// entries).
    pub(super) elements: Vec<Vec<ElementPlace>>,
}

/// An array element's place, and in a record each of its entries' places
/// (padding's too), in record order.
#[derive(Debug, Clone)]
pub(super) struct ElementPlace {
    pub(super) start: u64,
    pub(super) size: u64,
    pub(super) fields: Vec<(u64, u64)>,
}

/// What a request encodes to, in its packet's encoding: a binary packet
/// as [`pack`] packs it, a JSON one as `json.rs` writes it.
pub(super) fn packed(
    layout: &Layout,
    values: &[Option<Arg>],
    target: Option<&Target>,
    link: &[(String, Raw)],
) -> Packed {
    match layout.encoding {
        Encoding::Binary => pack(layout, values, target, link),
        Encoding::Json => json::pack(layout, values, target, link),
    }
}

/// Each field's raw value and each array's elements or records, by entry
/// index (§3.1 to §3.4, §3.6, §3.7); none yet for a length or count field,
/// whose values follow from others.
pub(super) fn raws(
    layout: &Layout,
    values: &[Option<Arg>],
    target: Option<&Target>,
    link: &[(String, Raw)],
) -> Vec<Option<Raw>> {
    let field_raw = |shape: &Shape, source: &Source, item: Option<usize>| match source {
        Source::Constant(value) => Some(constant_raw(shape, value)),
        Source::Argument(index) => {
            let value = values[*index].as_ref()?;
            let value = match (value, item) {
                (Arg::List(items), Some(item)) => items.get(item)?,
                (value, _) => value,
            };
            Some(raw_of(&layout.arguments[*index].0, shape, value))
        }
        Source::Target => target.map(|target| target_raw(shape, target)),
        Source::Link(name) => link
            .iter()
            .find(|(given, _)| given == name)
            .map(|(_, raw)| link_raw(shape, raw)),
        Source::Length(_) | Source::Count | Source::Packet => None,
    };
    layout
        .entries
        .iter()
        .map(|entry| match entry {
            Placed::Field { shape, source, .. } => field_raw(shape, source, None),
            Placed::Array { elements, .. } => Some(Raw::Array(match elements {
                Elements::Scalar {
                    argument, shape, ..
                } => match &values[*argument] {
                    Some(Arg::List(items)) => items
                        .iter()
                        .map(|item| raw_of(&layout.arguments[*argument].0, shape, item))
                        .collect(),
                    _ => Vec::new(),
                },
                Elements::Records { entries, .. } => {
                    // As many records as its lists have values, which is
                    // one length.
                    let count = entries
                        .iter()
                        .find_map(|entry| match entry {
                            Placed::Field {
                                source: Source::Argument(index),
                                ..
                            } => match &values[*index] {
                                Some(Arg::List(items)) => Some(items.len()),
                                _ => None,
                            },
                            _ => None,
                        })
                        .unwrap_or(0);
                    (0..count)
                        .map(|item| {
                            Raw::Record(
                                entries
                                    .iter()
                                    .filter_map(|entry| match entry {
                                        Placed::Field {
                                            name,
                                            shape,
                                            source,
                                            ..
                                        } => Some((
                                            name.clone(),
                                            field_raw(shape, source, Some(item))?,
                                        )),
                                        _ => None,
                                    })
                                    .collect(),
                            )
                        })
                        .collect()
                }
            })),
            _ => None,
        })
        .collect()
}

/// Packs a binary packet (`spec/encoding.md` §3, §4): each field's raw
/// value, an array's elements or records, a length field's from the field
/// it measures and a count field's from the arrays it counts, written bit
/// by bit in place; then the payload extended to the packet's `exact` or
/// `at_least` length, or its byte length written in its length field (IR
/// 2.5, §3.5); then each checksum in order of position over the bytes it
/// covers.
pub(super) fn pack(
    layout: &Layout,
    values: &[Option<Arg>],
    target: Option<&Target>,
    link: &[(String, Raw)],
) -> Packed {
    let mut raws = raws(layout, values, target, link);
    // The packet's length field takes its bits now, and its value once
    // the payload is laid out.
    for (k, entry) in layout.entries.iter().enumerate() {
        if let Placed::Field {
            source: Source::Packet,
            ..
        } = entry
        {
            raws[k] = Some(Raw::Uint(0));
        }
    }
    // A count field holds the number of elements of the arrays it counts,
    // which is one number.
    for k in 0..layout.entries.len() {
        let Placed::Field {
            name: field,
            source: Source::Count,
            ..
        } = &layout.entries[k]
        else {
            continue;
        };
        let counted =
            layout
                .entries
                .iter()
                .zip(&raws)
                .find_map(|(entry, raw)| match (entry, raw) {
                    (
                        Placed::Array {
                            count:
                                Counted::Field {
                                    name,
                                    multiply,
                                    add,
                                },
                            ..
                        },
                        Some(Raw::Array(items)),
                    ) if name == field => Some((items.len() as i64 - add) / i64::from(*multiply)),
                    _ => None,
                });
        raws[k] = counted.map(|raw| Raw::Uint(raw as u64));
    }
    // A length field holds the byte length of the field it names.
    for k in 0..layout.entries.len() {
        let Placed::Field {
            source: Source::Length(measured),
            ..
        } = &layout.entries[k]
        else {
            continue;
        };
        let named = layout
            .entries
            .iter()
            .position(|entry| matches!(entry, Placed::Field { name, .. } if name == measured));
        if let Some(j) = named
            && let Placed::Field { shape, .. } = &layout.entries[j]
            && let (Some(len @ Len::Field { multiply, add, .. }), Some(raw)) =
                (shape.len(), raws[j].clone())
        {
            // The buffer: the value, and its terminator or size tag.
            let n = value_bytes(&raw, shape).len() as i64 + len.extra();
            raws[k] = Some(Raw::Uint(((n - add) / i64::from(*multiply)) as u64));
        }
    }
    let mut payload = Vec::new();
    let mut at = 0_u64;
    let mut places = vec![None; layout.entries.len()];
    let mut elements_at = vec![Vec::new(); layout.entries.len()];
    for (k, entry) in layout.entries.iter().enumerate() {
        let start = at;
        match (entry, &raws[k]) {
            (Placed::Padding(bits), _) => at += bits,
            (Placed::Field { shape, little, .. }, Some(raw)) => {
                at += write(&mut payload, at, shape, *little, raw);
            }
            (Placed::Field { .. }, None) => continue,
            (Placed::Checksum { algorithm, .. }, _) => {
                let size = u64::from(algorithm.bits());
                grow(&mut payload, at + size);
                at += size;
            }
            (Placed::Array { elements, .. }, Some(Raw::Array(items))) => {
                for item in items {
                    let first = at;
                    let mut fields_at = Vec::new();
                    match (elements, item) {
                        (Elements::Scalar { shape, little, .. }, raw) => {
                            at += write(&mut payload, at, shape, *little, raw)
                        }
                        (Elements::Records { entries, .. }, Raw::Record(fields)) => {
                            // A record's entries in order, from its start,
                            // each field's raw value found by its name.
                            for entry in entries {
                                let from = at;
                                match entry {
                                    Placed::Padding(bits) => at += bits,
                                    Placed::Field {
                                        name,
                                        shape,
                                        little,
                                        ..
                                    } => {
                                        let raw = fields.iter().find(|(field, _)| field == name);
                                        if let Some((_, raw)) = raw {
                                            at += write(&mut payload, at, shape, *little, raw);
                                        }
                                    }
                                    _ => {}
                                }
                                fields_at.push((from, at - from));
                            }
                        }
                        _ => {}
                    }
                    elements_at[k].push(ElementPlace {
                        start: first,
                        size: at - first,
                        fields: fields_at,
                    });
                }
            }
            (Placed::Array { .. }, _) => continue,
        }
        places[k] = Some((start, at - start));
    }
    grow(&mut payload, at);
    if let Some((k, raw)) = super::lengths::extend(layout, &mut payload) {
        raws[k] = Some(Raw::Uint(raw));
    }
    for (k, value) in write_checksums(layout, &mut payload, &places) {
        raws[k] = Some(Raw::Uint(value));
    }
    let gathered = gathered(layout, raws);
    Packed {
        payload,
        record: gathered.record,
        arguments: gathered.arguments,
        target: gathered.target,
        link: gathered.link,
        places,
        elements: elements_at,
    }
}

/// What decoding a payload gives back of its entries' raw values.
pub(super) struct Gathered {
    /// Each field, checksum and array, in packet order.
    pub(super) record: Vec<(String, Raw)>,
    /// Each encoded argument's raw value, by argument index.
    pub(super) arguments: Vec<Option<Raw>>,
    pub(super) target: Option<Raw>,
    /// Each link field's raw value, by the link value it holds, in code
    /// point order.
    pub(super) link: Vec<(String, Raw)>,
}

/// What decoding gives back, from each entry's raw value.
pub(super) fn gathered(layout: &Layout, raws: Vec<Option<Raw>>) -> Gathered {
    let mut record = Vec::new();
    let mut arguments = vec![None; layout.arguments.len()];
    let mut target_raw = None;
    let mut link = Vec::new();
    for (entry, raw) in layout.entries.iter().zip(raws) {
        let (name, raw) = match (entry, raw) {
            (Placed::Field { name, source, .. }, Some(raw)) => {
                match source {
                    Source::Argument(index) => arguments[*index] = Some(raw.clone()),
                    Source::Target => target_raw = Some(raw.clone()),
                    Source::Link(held) => link.push((held.clone(), raw.clone())),
                    _ => {}
                }
                (name, raw)
            }
            (Placed::Checksum { name, .. }, Some(raw)) => (name, raw),
            (Placed::Array { name, elements, .. }, Some(raw)) => {
                if let Raw::Array(items) = &raw {
                    lists(elements, items, &mut arguments);
                }
                (name, raw)
            }
            _ => continue,
        };
        record.push((name.clone(), raw));
    }
    link.sort_by(|a, b| a.0.cmp(&b.0));
    Gathered {
        record,
        arguments,
        target: target_raw,
        link,
    }
}

/// Writes each checksum, in order of position, over the bytes it covers
/// as they are by then (`spec/encoding.md` §4), and gives each one's value
/// by entry index.
pub(super) fn write_checksums(
    layout: &Layout,
    payload: &mut [u8],
    places: &[Option<(u64, u64)>],
) -> Vec<(usize, u64)> {
    let mut values = Vec::new();
    for (k, entry) in layout.entries.iter().enumerate() {
        if let (
            Placed::Checksum {
                algorithm,
                from_bits,
                little,
                ..
            },
            Some((start, _)),
        ) = (entry, places[k])
        {
            let (start, from) = ((start / 8) as usize, (from_bits / 8) as usize);
            let value = algorithm.compute(&payload[from..start]);
            let stored = algorithm.stored(value, *little);
            payload[start..start + stored.len()].copy_from_slice(&stored);
            values.push((k, value));
        }
    }
    values
}

/// Each list argument an array holds, as the raw values it takes: a scalar
/// array's elements, or a record field's value in each record.
fn lists(elements: &Elements, items: &[Raw], arguments: &mut [Option<Raw>]) {
    match elements {
        Elements::Scalar { argument, .. } => {
            arguments[*argument] = Some(Raw::Array(items.to_vec()))
        }
        Elements::Records { entries, .. } => {
            for entry in entries {
                if let Placed::Field {
                    name,
                    source: Source::Argument(index),
                    ..
                } = entry
                {
                    let values = items
                        .iter()
                        .filter_map(|item| match item {
                            Raw::Record(fields) => fields
                                .iter()
                                .find(|(field, _)| field == name)
                                .map(|(_, raw)| raw.clone()),
                            _ => None,
                        })
                        .collect();
                    arguments[*index] = Some(Raw::Array(values));
                }
            }
        }
    }
}

/// Writes a raw value at `at` as a field of `shape` writes it, and gives
/// the bits it takes.
fn write(payload: &mut Vec<u8>, at: u64, shape: &Shape, little: bool, raw: &Raw) -> u64 {
    match shape {
        Shape::Text(_, len) | Shape::Bytes(len) => {
            let bytes = buffer(value_bytes(raw, shape), len, little);
            grow(payload, at + 8 * bytes.len() as u64);
            let first = (at / 8) as usize;
            payload[first..first + bytes.len()].copy_from_slice(&bytes);
            8 * bytes.len() as u64
        }
        _ => {
            let size = shape.bits().unwrap_or(0);
            grow(payload, at + u64::from(size));
            put_bits(payload, at, size, pattern(raw, shape), little);
            u64::from(size)
        }
    }
}

/// Makes the payload at least `bits` long, in whole bytes of zeros.
fn grow(payload: &mut Vec<u8>, bits: u64) {
    let bytes = bits.div_ceil(8) as usize;
    if payload.len() < bytes {
        payload.resize(bytes, 0);
    }
}

/// An integer, bool or float raw value as the bits a field writes: a
/// 32-bit float's NaN as §4 writes one.
fn pattern(raw: &Raw, shape: &Shape) -> u64 {
    match (raw, shape) {
        (Raw::Uint(n), _) => *n,
        (Raw::Int(n), Shape::Int(bits, form)) => form.bits_of(i128::from(*n), *bits),
        (Raw::Bool(b), _) => u64::from(*b),
        (Raw::Float(x), Shape::Float(32)) => u64::from(binary32_bits(*x)),
        (Raw::Float(x), _) => x.to_bits(),
        _ => 0,
    }
}

/// A string's or bytes value's bytes, before its length's padding.
fn value_bytes(raw: &Raw, shape: &Shape) -> Vec<u8> {
    match (raw, shape) {
        (Raw::Str(value), Shape::Text(text, _)) => encode(value, *text),
        (Raw::Bytes(bytes), _) => bytes.clone(),
        _ => Vec::new(),
    }
}

/// A value's bytes as its length writes them (§3.4): a terminator padding
/// a fixed buffer, or written after the value; a size tag before it, in
/// the field's byte order (`little`), zeros padding a fixed buffer.
pub(super) fn buffer(mut bytes: Vec<u8>, len: &Len, little: bool) -> Vec<u8> {
    if let Some(bits) = len.tag() {
        let mut tag = vec![0_u8; bits as usize / 8];
        put_bits(&mut tag, 0, bits, bytes.len() as u64, little);
        tag.extend(bytes);
        bytes = tag;
    }
    match len {
        Len::Padded(size, byte) => bytes.resize(*size, *byte),
        Len::Tagged(size, _) => bytes.resize(*size, 0),
        Len::Terminator(byte) => bytes.push(*byte),
        Len::Field { .. } => {
            if let Some(byte) = len.terminator() {
                bytes.push(byte);
            }
        }
        _ => {}
    }
    bytes
}

fn constant_raw(shape: &Shape, value: &Const) -> Raw {
    match (shape, value) {
        (Shape::Int(..), Const::Int(n)) => Raw::Int(*n as i64),
        (_, Const::Int(n)) => Raw::Uint(*n as u64),
        (_, Const::Bool(b)) => Raw::Bool(*b),
        (_, Const::Text(text)) => Raw::Str(text.clone()),
        (_, Const::Bytes(bytes)) => Raw::Bytes(bytes.clone()),
    }
}

/// The raw value an argument's value becomes in its field (§3.1, §3.4).
pub(super) fn raw_of(encoder: &Encoder, shape: &Shape, value: &Arg) -> Raw {
    let integer = |n: i128| match shape {
        Shape::Int(..) => Raw::Int(n as i64),
        Shape::Bool => Raw::Bool(n != 0),
        _ => Raw::Uint(n as u64),
    };
    match value {
        Arg::Bool(b) => integer(i128::from(*b)),
        Arg::U64(n) => integer(i128::from(*n)),
        Arg::I64(n) => integer(i128::from(*n)),
        Arg::F64(v) => {
            let x = unrounded(encoder, *v).unwrap_or(f64::NAN);
            match shape {
                Shape::Float(32) => Raw::Float(f64::from(x as f32)),
                Shape::Float(_) => Raw::Float(x),
                // Ties away from zero.
                _ => integer(x.round() as i128),
            }
        }
        Arg::Text(name) => match &encoder.through {
            Through::States(states) => states
                .iter()
                .find(|(_, state)| state == name)
                .map_or(Raw::Str(name.clone()), |(raw, _)| integer(*raw)),
            _ => Raw::Str(name.clone()),
        },
        Arg::Bytes(bytes) => Raw::Bytes(bytes.clone()),
        // A request's instant is one its field holds (`times.rs`).
        Arg::Time(at) => match &encoder.through {
            Through::Time(time) => super::times::time_raw(time, shape, *at).unwrap_or(Raw::Uint(0)),
            _ => Raw::Uint(0),
        },
        Arg::List(items) => Raw::Array(
            items
                .iter()
                .map(|item| raw_of(encoder, shape, item))
                .collect(),
        ),
    }
}

/// A target field's raw value (§3.3): the id's integer, or its text, an
/// integer written in decimal.
fn target_raw(shape: &Shape, target: &Target) -> Raw {
    let id = match target {
        Target::Text(text) => native(text),
        Target::Int(n) => Target::Int(*n),
    };
    match (shape, id) {
        (Shape::Int(..), Target::Int(n)) => Raw::Int(n as i64),
        (Shape::Uint(_), Target::Int(n)) => Raw::Uint(n as u64),
        (_, Target::Int(n)) => Raw::Str(n.to_string()),
        (_, Target::Text(text)) => Raw::Str(text),
    }
}

/// The raw value a link field holds for a value its field takes (§3.7,
/// §9.2): an integer's in an integer field; in a float field a float's,
/// or the double an integer is, a 32-bit field's rounded to binary32 and
/// a NaN as §4 narrows one, as the payload's bits read back (`decoding.md`
/// §2.1); a bool, text or bytes as given.
fn link_raw(shape: &Shape, given: &Raw) -> Raw {
    let integer = match given {
        Raw::Uint(n) => Some(i128::from(*n)),
        Raw::Int(n) => Some(i128::from(*n)),
        _ => None,
    };
    let float = |x: f64| match shape {
        Shape::Float(32) => Raw::Float(binary32(binary32_bits(x))),
        _ => Raw::Float(x),
    };
    match (shape, given, integer) {
        (Shape::Uint(_) | Shape::Int(..), _, Some(n)) => {
            integer_raw(n, matches!(shape, Shape::Int(..)))
        }
        (Shape::Float(_), Raw::Float(x), _) => float(*x),
        (Shape::Float(_), _, Some(n)) => float(n as f64),
        (_, given, _) => given.clone(),
    }
}

/// What an argument's raw value decodes to (`spec/encoding.md` §7.4): an
/// f64 through the field's conversion, into the argument's unit, held to
/// its range.
pub(super) fn decoded_value(encoder: &Encoder, raw: &Raw) -> Arg {
    // A list argument, each element as a value of the argument's type.
    if let Raw::Array(items) = raw {
        return Arg::List(
            items
                .iter()
                .map(|item| decoded_value(encoder, item))
                .collect(),
        );
    }
    let integer = match raw {
        Raw::Uint(n) => i128::from(*n),
        Raw::Int(n) => i128::from(*n),
        Raw::Bool(b) => i128::from(*b),
        _ => 0,
    };
    match &encoder.ty {
        ArgType::Bool => Arg::Bool(integer != 0),
        ArgType::U64 => Arg::U64(integer as u64),
        ArgType::I64 => Arg::I64(integer as i64),
        ArgType::F64 => {
            let r = match raw {
                Raw::Float(x) => *x,
                _ => integer as f64,
            };
            let x = match &encoder.through {
                Through::Exact(conversion) | Through::Inverse { conversion, .. } => {
                    convert(conversion, r).unwrap_or(f64::NAN)
                }
                _ => r,
            };
            let mut value = to_argument(encoder, x);
            if let Some(max) = encoder.max
                && value > max
            {
                value = max;
            }
            if let Some(min) = encoder.min
                && value < min
            {
                value = min;
            }
            Arg::F64(value)
        }
        ArgType::Enum(_) => match (&encoder.through, raw) {
            (Through::States(states), _) => Arg::Text(
                states
                    .iter()
                    .find(|(state_raw, _)| *state_raw == integer)
                    .map(|(_, name)| name.clone())
                    .unwrap_or_default(),
            ),
            (_, Raw::Str(text)) => Arg::Text(text.clone()),
            _ => Arg::Text(String::new()),
        },
        ArgType::Str => match raw {
            Raw::Str(text) => Arg::Text(text.clone()),
            _ => Arg::Text(String::new()),
        },
        ArgType::Bytes => match raw {
            Raw::Bytes(bytes) => Arg::Bytes(bytes.clone()),
            _ => Arg::Bytes(Vec::new()),
        },
        // The instant its conversion gives; a request's raw value always
        // gives one (`times.rs`).
        ArgType::Time => match &encoder.through {
            Through::Time(time) => Arg::Time(super::times::decoded_time(time, raw).unwrap_or(0)),
            _ => Arg::Time(0),
        },
    }
}
