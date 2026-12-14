//! Packets told apart by identify keys of every shape a binary family can
//! have (IR 2.6, `spec/decoding.md` §4): the byte-wide `id`; a header key
//! `k` that is signed in one of three forms, of an odd size at an odd
//! offset, in the other byte order from its family's, or (from
//! [`bytes_case`]) a bytes field of 1 to 16 bytes, read in packet order
//! whatever the family's byte order; and metadata keys, an integer `lane`
//! and a text `tag`, which a message's link may leave out, or give a value
//! of the other type that only `ne` holds.

use std::collections::BTreeSet;

use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use serde_json::json;

use super::{
    Domain, EXACT, Family, Identity, Key, Unnested, Val, conflicts, draw, framed, hex,
    identify_json, meta_int, unhex, unnested, values_in,
};
use crate::layout::time::{TimeFields, TimeSource, received, time_fields, time_source};
use crate::layout::{
    BodySpec, Damage, Failure, Form, HeaderField, HeaderValue, Message, Meta, PacketLayout,
    PacketShape, Problem, Route, Telemetry, Validation, assemble, body_spec, lay_out, message_at,
};

/// Text a `tag` holds.
const TAGS: [&str; 5] = ["A", "B", "HK", "HK2", "X"];

/// What a set's header key `k` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// An `int` of 8 or 16 bits in a form.
    Signed { bits: u32, form: Form },
    /// A `uint` of 9 to 15 bits, before a spare filling its two bytes or
    /// after it, so at an odd offset.
    Odd { bits: u32, first: bool },
    /// A 16-bit `uint` in the other byte order from its family's.
    Flipped,
    /// A bytes field of `length` bytes (IR 2.6).
    Bytes { length: u32 },
}

impl Shape {
    fn domain(self) -> Domain {
        match self {
            Shape::Signed { bits, form } => {
                let range = form.range(bits);
                Domain::Ints {
                    min: *range.start(),
                    max: *range.end(),
                }
            }
            Shape::Odd { bits, .. } => Domain::Ints {
                min: 0,
                max: (1 << bits) - 1,
            },
            Shape::Flipped => Domain::Ints {
                min: 0,
                max: i128::from(u16::MAX),
            },
            Shape::Bytes { length } => Domain::Bytes { length },
        }
    }

    /// Values its sets are drawn from: an integer's ends, around zero, and
    /// between; [`bytes_anchors`] for bytes.
    fn anchors(self) -> Vec<Val> {
        if let Shape::Bytes { length } = self {
            return bytes_anchors(length);
        }
        let Domain::Ints { min, max } = self.domain() else {
            return Vec::new();
        };
        let middle = (min + max).div_euclid(2);
        let picked: BTreeSet<i128> = [
            min,
            min + 1,
            -2,
            -1,
            0,
            1,
            2,
            10,
            middle,
            middle + 1,
            max - 1,
            max,
        ]
        .into_iter()
        .filter(|value| min <= *value && *value <= max)
        .collect();
        picked.into_iter().map(Val::Int).collect()
    }

    /// The header fields that hold it, in a family of this byte order.
    fn fields(self, little: bool) -> Vec<HeaderField> {
        match self {
            Shape::Signed { bits, form } => vec![HeaderField {
                name: "k",
                bits,
                signed: Some(form),
                little: None,
                bytes: false,
            }],
            Shape::Odd { bits, first } => {
                // A little-endian value of an odd size has no reading
                // (§2.1), so in a little-endian family it names big.
                let key = HeaderField {
                    name: "k",
                    bits,
                    signed: None,
                    little: little.then_some(false),
                    bytes: false,
                };
                let spare = HeaderField::uint("spare", 16 - bits);
                if first {
                    vec![key, spare]
                } else {
                    vec![spare, key]
                }
            }
            Shape::Flipped => vec![HeaderField {
                name: "k",
                bits: 16,
                signed: None,
                little: Some(!little),
                bytes: false,
            }],
            Shape::Bytes { length } => vec![HeaderField::bytes("k", length)],
        }
    }
}

/// A bytes key's anchors, of `length` bytes: all zeros, the low byte 1 or
/// 2, all ones, the top bit alone, a counting run and an id repeating
/// `c0 ff ee`, in order.
fn bytes_anchors(length: u32) -> Vec<Val> {
    let n = length as usize;
    let low = |byte: u8| {
        let mut bytes = vec![0; n];
        if let Some(last) = bytes.last_mut() {
            *last = byte;
        }
        bytes
    };
    let mut top = vec![0; n];
    if let Some(first) = top.first_mut() {
        *first = 0x80;
    }
    let counting: Vec<u8> = (0x0a_u8..).take(n).collect();
    let id: Vec<u8> = [0xc0, 0xff, 0xee].into_iter().cycle().take(n).collect();
    let picked: BTreeSet<Vec<u8>> = [vec![0; n], low(1), low(2), vec![0xff; n], top, counting, id]
        .into_iter()
        .collect();
    picked
        .into_iter()
        .map(|bytes| Val::Text(hex(&bytes)))
        .collect()
}

/// The integers the `lane` metadata key's sets are drawn from: what
/// metadata holds at its ends, around zero, and either side of 2^53.
const LANES: [i128; 10] = [
    -(1 << 63),
    -1,
    0,
    1,
    2,
    7,
    100,
    EXACT,
    EXACT + 1,
    u64::MAX as i128,
];

/// The values ids are drawn from: a byte's ends, and runs around 10 to 20
/// and 100.
const IDS: [i128; 12] = [0, 1, 2, 9, 10, 11, 19, 20, 99, 100, 254, 255];

/// The keys a set's packets may have, and the family they're in.
#[derive(Debug, Clone)]
struct Plan {
    little: bool,
    shape: Option<Shape>,
    lane: bool,
    tag: bool,
}

impl Plan {
    fn keys(&self) -> Vec<(Key, Domain)> {
        let mut keys = vec![(
            Key::Id,
            Domain::Ints {
                min: 0,
                max: i128::from(u8::MAX),
            },
        )];
        if let Some(shape) = self.shape {
            keys.push((Key::K, shape.domain()));
        }
        if self.lane {
            keys.push((
                Key::Lane,
                Domain::Ints {
                    min: -(1 << 63),
                    max: u64::MAX as i128,
                },
            ));
        }
        if self.tag {
            keys.push((Key::Tag, Domain::Text));
        }
        keys
    }

    fn anchors(&self, key: Key) -> Vec<Val> {
        match key {
            Key::Id => IDS.iter().map(|n| Val::Int(*n)).collect(),
            Key::K => self.shape.map(Shape::anchors).unwrap_or_default(),
            Key::Lane => LANES.iter().map(|n| Val::Int(*n)).collect(),
            Key::Tag => TAGS
                .iter()
                .map(|text| Val::Text(text.to_string()))
                .collect(),
            // A binary family has no pointers.
            Key::Kind | Key::Sub | Key::Slot | Key::Slash | Key::Tilde => Vec::new(),
        }
    }
}

fn plan() -> BoxedStrategy<Plan> {
    let form = select(
        &[
            Form::TwosComplement,
            Form::SignMagnitude,
            Form::OnesComplement,
        ][..],
    );
    let shape = prop_oneof![
        (select(&[8_u32, 16][..]), form).prop_map(|(bits, form)| Shape::Signed { bits, form }),
        (9_u32..=15, any::<bool>()).prop_map(|(bits, first)| Shape::Odd { bits, first }),
        Just(Shape::Flipped),
    ];
    (
        any::<bool>(),
        option::weighted(0.8, shape),
        proptest::bool::weighted(0.5),
        proptest::bool::weighted(0.4),
    )
        .prop_map(|(little, shape, lane, tag)| Plan {
            little,
            shape,
            lane,
            tag,
        })
        .boxed()
}

/// A plan whose `k` is a bytes key of 1, 2, 4, 12 or 16 bytes (IR 2.6),
/// 12 and 16 being the sizes of a vendor's ids and UUIDs, beside the id
/// and now and then metadata.
fn bytes_plan() -> BoxedStrategy<Plan> {
    (
        any::<bool>(),
        select(&[1_u32, 2, 4, 12, 16][..]),
        proptest::bool::weighted(0.5),
        proptest::bool::weighted(0.4),
    )
        .prop_map(|(little, length, lane, tag)| Plan {
            little,
            shape: Some(Shape::Bytes { length }),
            lane,
            tag,
        })
        .boxed()
}

/// A plan, and one to four packets' identities on its keys, nested as
/// validation requires, now and then with a catch-all, each of them some
/// message's packet.
fn family(plan: BoxedStrategy<Plan>) -> BoxedStrategy<(Plan, Family)> {
    plan.prop_flat_map(|plan| {
        let draws = vec(draw(&plan.keys(), |key| plan.anchors(key)), 2..=10);
        (Just(plan), draws, option::weighted(0.25, any::<Index>()))
    })
    .prop_map(|(plan, draws, catch_all)| {
        let family = Family::build(plan.keys(), &draws, catch_all);
        (plan, family)
    })
    .prop_filter("a packet to decode", |(_, family)| {
        !family.identities.is_empty()
    })
    .boxed()
}

/// What a message's keys hold, laid out: its id, its header's bits, and its
/// link's metadata, an integer now and then as its decimal text, which
/// compares by value (§3.2). Whether a zero is written as its form's
/// second zero, which matches a key of 0 as well (§4).
#[derive(Debug, Clone)]
struct Written {
    id: u8,
    header: Vec<HeaderValue>,
    metadata: Vec<(String, Meta)>,
    second_zero: bool,
}

fn written(
    plan: &Plan,
    family: &Family,
    values: &[Option<Val>],
    spare: u64,
    as_text: bool,
    negative_zero: bool,
) -> Written {
    let mut id = 0;
    let mut header = Vec::new();
    let mut metadata = Vec::new();
    let mut second_zero = false;
    for ((key, _), value) in family.keys.iter().zip(values) {
        match (key, value) {
            (Key::Id, Some(Val::Int(n))) => id = u8::try_from(*n).unwrap_or_default(),
            (Key::K, Some(Val::Int(n))) => {
                let Some(shape) = plan.shape else {
                    continue;
                };
                let bits = match shape {
                    Shape::Signed { bits, form } => {
                        let zeros = form != Form::TwosComplement;
                        if *n == 0 && zeros && negative_zero {
                            second_zero = true;
                            let all = (1_u64 << bits) - 1;
                            let negative = match form {
                                Form::SignMagnitude => 1 << (bits - 1),
                                _ => all,
                            };
                            vec![negative]
                        } else {
                            vec![form.bits_of(*n, bits)]
                        }
                    }
                    Shape::Odd { bits, first } => {
                        let spare = spare & ((1 << (16 - bits)) - 1);
                        let key = u64::try_from(*n).unwrap_or_default();
                        if first {
                            vec![key, spare]
                        } else {
                            vec![spare, key]
                        }
                    }
                    Shape::Flipped => vec![u64::try_from(*n).unwrap_or_default()],
                    Shape::Bytes { .. } => Vec::new(),
                };
                header = bits.into_iter().map(HeaderValue::Bits).collect();
            }
            // A bytes key's hex, as its bytes; hex that isn't the IR's
            // writes no key, which every property then fails on.
            (Key::K, Some(Val::Text(text))) => {
                header = unhex(text).map(HeaderValue::Bytes).into_iter().collect();
            }
            (Key::Lane | Key::Tag, Some(Val::Int(n))) => {
                metadata.push((key.name().to_string(), meta_int(*n, as_text)));
            }
            (Key::Lane | Key::Tag, Some(Val::Text(text))) => {
                metadata.push((key.name().to_string(), Meta::Text(text.clone())));
            }
            _ => {}
        }
    }
    Written {
        id,
        header,
        metadata,
        second_zero,
    }
}

/// A message of `layout` holding these key values: decoded as `layout`'s
/// packet where `identity` says how it's encoded, or unheld, matching no
/// packet.
fn message(
    plan: &Plan,
    family: &Family,
    layout: &PacketLayout,
    time: &TimeSource,
    combinations: Vec<Vec<usize>>,
    identity: Option<Identity>,
) -> BoxedStrategy<Message> {
    let (plan, family, layout, time) = (plan.clone(), family.clone(), layout.clone(), time.clone());
    (
        values_in(&family, combinations),
        any::<u64>(),
        proptest::bool::weighted(0.3),
        any::<bool>(),
        received(),
    )
        .prop_flat_map(move |(values, spare, as_text, negative_zero, ground)| {
            let written = written(&plan, &family, &values, spare, as_text, negative_zero);
            let keyed = PacketLayout {
                id: written.id,
                ..layout.clone()
            };
            let message = message_at(keyed, time.clone(), ground, written.header.clone());
            (message, Just(written), Just(identity.clone()))
        })
        .prop_map(|(mut message, written, identity)| {
            message.metadata = written.metadata.clone();
            match &identity {
                Some(identity) => match framed(identity) {
                    Err(refused) => {
                        if let Some(encoded) = message.encoded.as_mut() {
                            encoded.refused = Some(refused);
                        }
                    }
                    // A second zero encodes back as the first, which the
                    // message doesn't hold as written.
                    Ok(_) if written.second_zero => message.encoded = None,
                    Ok(framed) => {
                        if let Some(encoded) = message.encoded.as_mut() {
                            encoded.metadata = framed;
                        }
                    }
                },
                None => {
                    message.damage = Some(Damage {
                        routes: vec![Route::Unheld],
                        planted: "keys holding values no packet matches".to_string(),
                        failure: Failure {
                            path: String::new(),
                            problem: Problem::NoPacket,
                        },
                    });
                    message.encoded = None;
                }
            }
            message
        })
        .boxed()
}

/// Layouts of packets told apart by identify keys of every shape a binary
/// family can have ([`family`]), with one to three messages for each,
/// holding values only it matches, a cell's edges often; a metadata key a
/// message's link leaves out gives way to a less specific packet, which
/// decodes it. With `damaged`, some messages hold values no packet
/// matches (`no_packet`).
pub(in crate::layout) fn case(damaged: bool) -> BoxedStrategy<Telemetry> {
    keyed(plan(), damaged)
}

/// Layouts as [`case`] makes them, their `k` a bytes key ([`bytes_plan`]):
/// messages hold a value a set names or one none does.
pub(in crate::layout) fn bytes_case(damaged: bool) -> BoxedStrategy<Telemetry> {
    keyed(bytes_plan(), damaged)
}

/// Layouts of a family drawn from `plan`, as [`case`] says.
fn keyed(plan: BoxedStrategy<Plan>, damaged: bool) -> BoxedStrategy<Telemetry> {
    (time_source(), family(plan))
        .prop_flat_map(|(time, (plan, family))| {
            let packets = family.identities.len();
            let specs = vec((body_spec(), time_fields(&time)), packets);
            (Just(time), Just((plan, family)), specs)
        })
        .prop_flat_map(move |(time, (plan, family), specs)| {
            let little = plan.little;
            let header = plan
                .shape
                .map_or_else(Vec::new, |shape| shape.fields(little));
            let layouts: Vec<PacketLayout> = specs
                .into_iter()
                .enumerate()
                .map(|(index, (body, count))| {
                    let shape = PacketShape {
                        name: format!("P{index}"),
                        params: format!("p{index}"),
                        id: 0,
                        identify: family.json(&family.identities[index]),
                        header: header.clone(),
                    };
                    lay_out(shape, little, &time, count, None, body)
                })
                .collect();
            let messages: Vec<BoxedStrategy<Vec<Message>>> = layouts
                .iter()
                .zip(&family.regions)
                .zip(&family.identities)
                .map(|((layout, region), identity)| {
                    let held = message(
                        &plan,
                        &family,
                        layout,
                        &time,
                        region.clone(),
                        Some(identity.clone()),
                    );
                    let one = if damaged && !family.unheld.is_empty() {
                        let unheld =
                            message(&plan, &family, layout, &time, family.unheld.clone(), None);
                        prop_oneof![2 => held, 1 => unheld].boxed()
                    } else {
                        held
                    };
                    vec(one, 1..=3).boxed()
                })
                .collect();
            (Just(time), Just((plan, family)), Just(layouts), messages)
        })
        .prop_map(|(time, (plan, family), packets, messages)| {
            let mut telemetry = assemble(plan.little, &time, &packets, messages);
            let metadata: Vec<&str> = family
                .keys
                .iter()
                .filter(|(key, _)| key.metadata())
                .map(|(key, _)| key.name())
                .collect();
            if !metadata.is_empty() {
                telemetry.bundle["families"][0]["metadata"] = json!(metadata);
            }
            telemetry
        })
        .boxed()
}

/// Two to six packets on the keys of a plan [`case`] or [`bytes_case`]
/// draws, kept whether they nest or not ([`unnested`]), with no body past
/// their keys, and for each the earlier packets it can't be told apart
/// from ([`conflicts`]).
pub(in crate::layout) fn validation() -> BoxedStrategy<Validation> {
    unnested_case()
        .prop_map(|(_, _, validation)| validation)
        .boxed()
}

/// A [`validation`] case, with its keys and its packets' identities.
fn unnested_case() -> BoxedStrategy<Unnested> {
    prop_oneof![3 => plan(), 1 => bytes_plan()]
        .prop_flat_map(|plan| {
            let draws = vec(draw(&plan.keys(), |key| plan.anchors(key)), 2..=4);
            let again = option::weighted(0.2, (any::<Index>(), any::<Index>()));
            (
                Just(plan),
                draws,
                again,
                option::weighted(0.15, any::<Index>()),
            )
        })
        .prop_map(|(plan, draws, again, catch_all)| {
            let keys = plan.keys();
            let identities = unnested(&keys, &draws, again, catch_all);
            let conflicts = conflicts(&keys, &identities);
            let little = plan.little;
            let header = plan
                .shape
                .map_or_else(Vec::new, |shape| shape.fields(little));
            let packets: Vec<PacketLayout> = identities
                .iter()
                .enumerate()
                .map(|(index, identity)| {
                    let shape = PacketShape {
                        name: format!("P{index}"),
                        params: format!("p{index}"),
                        id: 0,
                        identify: identify_json(identity),
                        header: header.clone(),
                    };
                    let body = BodySpec::fields(Vec::new());
                    lay_out(
                        shape,
                        little,
                        &TimeSource::None,
                        TimeFields::default(),
                        None,
                        body,
                    )
                })
                .collect();
            let names = packets.iter().map(|packet| packet.name.clone()).collect();
            let messages = vec![Vec::new(); packets.len()];
            let mut bundle = assemble(little, &TimeSource::None, &packets, messages).bundle;
            let metadata: Vec<&str> = keys
                .iter()
                .filter(|(key, _)| key.metadata())
                .map(|(key, _)| key.name())
                .collect();
            if !metadata.is_empty() {
                bundle["families"][0]["metadata"] = json!(metadata);
            }
            let validation = Validation {
                bundle,
                packets: names,
                conflicts,
            };
            (keys, identities, validation)
        })
        .prop_filter("two packets", |(_, _, case)| case.packets.len() >= 2)
        .boxed()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::super::{Cell, Set, subset};
    use super::*;
    use crate::layout::Raw;

    fn int(n: i128) -> Val {
        Val::Int(n)
    }

    #[test]
    fn a_metadata_key_left_out_gives_way_to_a_less_specific_packet() {
        let plan = Plan {
            little: false,
            shape: None,
            lane: true,
            tag: false,
        };
        let general: Identity = BTreeMap::from([(Key::Id, Set::Is(int(5)))]);
        let specific: Identity = BTreeMap::from([
            (Key::Id, Set::Is(int(5))),
            (Key::Lane, Set::In(vec![int(1), int(2)])),
        ]);
        let family = Family::new(plan.keys(), vec![general, specific]);
        let lane = family
            .keys
            .iter()
            .position(|(k, _)| *k == Key::Lane)
            .unwrap();
        let absent = family.cells[lane].len() - 1;
        assert_eq!(family.cells[lane][absent], Cell::Absent);
        let id = family.keys.iter().position(|(k, _)| *k == Key::Id).unwrap();
        let five = family.cells[id]
            .iter()
            .position(|cell| cell.sample() == Some(int(5)))
            .unwrap();
        let one = family.cells[lane]
            .iter()
            .position(|cell| cell.sample() == Some(int(1)))
            .unwrap();
        let mut held = vec![0; family.keys.len()];
        held[id] = five;
        held[lane] = one;
        assert_eq!(family.winner(&held), Some(1));
        held[lane] = absent;
        assert_eq!(family.winner(&held), Some(0));
    }

    /// The families drawn reach every key shape, form and nesting, and a
    /// more specific packet giving way where its metadata is left out.
    #[test]
    fn keyed_families_reach_every_case() {
        use proptest::strategy::ValueTree;
        use proptest::test_runner::TestRunner;

        let mut runner = TestRunner::deterministic();
        let strategy = family(plan());
        let mut found = BTreeSet::new();
        for _ in 0..400 {
            let (plan, family) = strategy.new_tree(&mut runner).unwrap().current();
            match plan.shape {
                Some(Shape::Signed { form, bits }) => {
                    found.insert(format!("signed {form:?}"));
                    found.insert(format!("signed of {bits} bits"));
                    if plan.little {
                        found.insert("signed in a little family".to_string());
                    }
                }
                Some(Shape::Odd { first, .. }) => {
                    found.insert(format!("odd, first {first}"));
                    if plan.little {
                        found.insert("odd in a little family".to_string());
                    }
                }
                Some(Shape::Flipped) => {
                    found.insert(format!("flipped in a little family {}", plan.little));
                }
                Some(Shape::Bytes { .. }) => panic!("only bytes_plan draws a bytes key"),
                None => {}
            }
            if !family.unheld.is_empty() {
                found.insert("values no packet matches".to_string());
            }
            for (k, identity) in family.identities.iter().enumerate() {
                if identity.is_empty() {
                    found.insert("catch-all".to_string());
                }
                for (key, set) in identity {
                    let form = match set {
                        Set::Is(_) => "is",
                        Set::In(_) => "in",
                        Set::Ne(_) => "ne",
                        Set::Range { .. } => "range",
                    };
                    found.insert(format!("{} {form}", key.name()));
                    if let Set::Range { min: Some(min), .. } = set
                        && *min < 0
                    {
                        found.insert(format!("{} range from below zero", key.name()));
                    }
                    let past_exact = |value: &Val| matches!(value, Val::Int(n) if n.abs() > EXACT);
                    let wide = match set {
                        Set::Is(value) | Set::Ne(value) => past_exact(value),
                        Set::In(values) => values.iter().any(past_exact),
                        Set::Range { min, max } => {
                            min.iter().chain(max.iter()).any(|n| n.abs() > EXACT)
                        }
                    };
                    if wide {
                        found.insert(format!("{} past 2^53", key.name()));
                    }
                }
                // A range more specific than an ne holding the same
                // integers: only the text the ne holds tells them apart.
                for (j, other) in family.identities.iter().enumerate() {
                    for (key, domain) in &family.keys {
                        if let (Some(ranged @ Set::Range { .. }), Some(all_but @ Set::Ne(_))) =
                            (identity.get(key), other.get(key))
                            && family.above[k][j]
                            && subset(domain, false, all_but, ranged)
                        {
                            found.insert(format!(
                                "{} range inside an ne of its integers",
                                key.name()
                            ));
                        }
                    }
                }
                let below = (0..family.identities.len())
                    .filter(|j| family.above[k][*j])
                    .count();
                if below >= 2 {
                    found.insert("nested two deep".to_string());
                }
                // A message this packet decodes with a metadata key left
                // out that a more specific packet, matching it otherwise,
                // reads: that packet gave way.
                for combination in &family.regions[k] {
                    for (at, (key, _)) in family.keys.iter().enumerate() {
                        if matches!(family.cells[at][combination[at]], Cell::Other(_))
                            && matches!(identity.get(key), Some(Set::Ne(_)))
                        {
                            found.insert(format!("{} of the other type, held by ne", key.name()));
                        }
                        if family.cells[at][combination[at]] != Cell::Absent {
                            continue;
                        }
                        let gave_way = family.identities.iter().enumerate().any(|(j, other)| {
                            family.above[j][k]
                                && other.contains_key(key)
                                && family.keys.iter().enumerate().all(|(b, (other_key, _))| {
                                    b == at
                                        || other.get(other_key).is_none_or(|set| {
                                            family.cells[b][combination[b]]
                                                .sample()
                                                .is_some_and(|value| set.holds(&value))
                                        })
                                })
                        });
                        if gave_way {
                            found.insert(format!("{} left out, a packet giving way", key.name()));
                        }
                    }
                }
            }
        }
        let wanted = [
            "signed TwosComplement",
            "signed SignMagnitude",
            "signed OnesComplement",
            "signed of 8 bits",
            "signed of 16 bits",
            "odd, first true",
            "odd, first false",
            "signed in a little family",
            "odd in a little family",
            "flipped in a little family true",
            "flipped in a little family false",
            "values no packet matches",
            "catch-all",
            "nested two deep",
            "id is",
            "id in",
            "id ne",
            "id range",
            "k is",
            "k in",
            "k ne",
            "k range",
            "k range from below zero",
            "lane is",
            "lane in",
            "lane ne",
            "lane range",
            "lane range from below zero",
            "lane past 2^53",
            "tag is",
            "tag in",
            "tag ne",
            "lane left out, a packet giving way",
            "tag left out, a packet giving way",
            "lane of the other type, held by ne",
            "lane range inside an ne of its integers",
            "tag of the other type, held by ne",
        ];
        let missing: Vec<&str> = wanted
            .iter()
            .copied()
            .filter(|want| !found.contains(*want))
            .collect();
        assert!(missing.is_empty(), "never reached: {missing:?}");
    }

    /// The messages drawn hold metadata as integers and as their decimal
    /// text, values of the other type, leave metadata out, write a signed
    /// key's second zero, hold values no packet matches, and are refused
    /// encoding for a set on metadata.
    #[test]
    fn keyed_messages_reach_every_case() {
        use proptest::strategy::ValueTree;
        use proptest::test_runner::TestRunner;

        let mut runner = TestRunner::deterministic();
        let strategy = case(true);
        let mut found = BTreeSet::new();
        for _ in 0..300 {
            let telemetry = strategy.new_tree(&mut runner).unwrap().current();
            let family = &telemetry.bundle["families"][0];
            let declared: Vec<String> = family["metadata"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|name| name.as_str().map(str::to_string))
                .collect();
            let header = &telemetry.bundle["sets"][0]["packets"][0]["entries"];
            let signed = header
                .as_array()
                .into_iter()
                .flatten()
                .find(|entry| entry["name"] == "k" && entry["type"] == "int")
                .and_then(|entry| entry["size_bits"].as_u64());
            for message in &telemetry.messages {
                if message.damage.is_some() {
                    found.insert("no packet".to_string());
                    continue;
                }
                if message
                    .encoded
                    .as_ref()
                    .is_some_and(|encoded| encoded.refused.is_some())
                {
                    found.insert("refused".to_string());
                }
                // Text in an integer's one spelling metadata reads (§3.2).
                let integer = |text: &str| {
                    text.parse::<i128>().is_ok_and(|n| {
                        n.to_string() == text
                            && (i128::from(i64::MIN)..=i128::from(u64::MAX)).contains(&n)
                    })
                };
                for name in &declared {
                    let kind = match message.metadata.iter().find(|(held, _)| held == name) {
                        None => "left out",
                        Some((_, Meta::Text(text))) if integer(text) => "integer text",
                        Some((_, Meta::Text(_))) => "text",
                        Some(_) => "integer",
                    };
                    found.insert(format!("{name} {kind}"));
                }
                let zero = message
                    .record
                    .iter()
                    .any(|(name, raw)| name == "k" && *raw == Raw::Int(0));
                let second_zero = match signed {
                    Some(8) => matches!(message.payload.get(1), Some(0x80 | 0xFF)),
                    Some(16) => matches!(
                        message.payload.get(1..3),
                        Some([0x80 | 0xFF, _] | [_, 0x80 | 0xFF])
                    ),
                    _ => false,
                };
                if zero && second_zero {
                    found.insert("a second zero".to_string());
                }
            }
        }
        let wanted = [
            "no packet",
            "refused",
            "lane left out",
            "lane integer text",
            "lane integer",
            "lane text",
            "tag left out",
            "tag text",
            "tag integer",
            "tag integer text",
            "a second zero",
        ];
        let missing: Vec<&str> = wanted
            .iter()
            .copied()
            .filter(|want| !found.contains(*want))
            .collect();
        assert!(missing.is_empty(), "never reached: {missing:?}");
    }

    /// The bytes families drawn reach every length in both byte orders,
    /// each set form on `k`, sets beside metadata keys, nesting two deep,
    /// a catch-all and values no packet matches.
    #[test]
    fn bytes_keyed_families_reach_every_case() {
        use proptest::strategy::ValueTree;
        use proptest::test_runner::TestRunner;

        let mut runner = TestRunner::deterministic();
        let strategy = family(bytes_plan());
        let mut found = BTreeSet::new();
        for _ in 0..300 {
            let (plan, family) = strategy.new_tree(&mut runner).unwrap().current();
            let Some(Shape::Bytes { length }) = plan.shape else {
                panic!("a bytes plan's k is bytes");
            };
            found.insert(format!("length {length}"));
            found.insert(format!("little family {}", plan.little));
            if !family.unheld.is_empty() {
                found.insert("values no packet matches".to_string());
            }
            for (k, identity) in family.identities.iter().enumerate() {
                if identity.is_empty() {
                    found.insert("catch-all".to_string());
                }
                let below = (0..family.identities.len())
                    .filter(|j| family.above[k][*j])
                    .count();
                if below >= 2 {
                    found.insert("nested two deep".to_string());
                }
                if let Some(set) = identity.get(&Key::K) {
                    let form = match set {
                        Set::Is(_) => "is",
                        Set::In(_) => "in",
                        Set::Ne(_) => "ne",
                        Set::Range { .. } => "range",
                    };
                    found.insert(format!("k {form}"));
                    if identity.keys().any(|key| key.metadata()) {
                        found.insert("k beside metadata".to_string());
                    }
                }
            }
        }
        let wanted = [
            "length 1",
            "length 2",
            "length 4",
            "length 12",
            "length 16",
            "little family true",
            "little family false",
            "values no packet matches",
            "catch-all",
            "nested two deep",
            "k is",
            "k in",
            "k ne",
            "k beside metadata",
        ];
        let missing: Vec<&str> = wanted
            .iter()
            .copied()
            .filter(|want| !found.contains(*want))
            .collect();
        assert!(missing.is_empty(), "never reached: {missing:?}");
        assert!(!found.contains("k range"), "a bytes key has no range");
    }

    /// The bytes messages drawn hold a value a set names and one none
    /// does, and some hold values no packet matches; the bundle writes `k`
    /// as a fixed bytes field and its sets in lowercase hex.
    #[test]
    fn bytes_keyed_messages_reach_every_case() {
        use proptest::strategy::ValueTree;
        use proptest::test_runner::TestRunner;

        let mut runner = TestRunner::deterministic();
        let strategy = bytes_case(true);
        let mut found = BTreeSet::new();
        for _ in 0..200 {
            let telemetry = strategy.new_tree(&mut runner).unwrap().current();
            let packets = telemetry.bundle["sets"][0]["packets"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let mut named = BTreeSet::new();
            for packet in &packets {
                let k = packet["entries"]
                    .as_array()
                    .and_then(|entries| entries.iter().find(|entry| entry["name"] == "k"))
                    .cloned()
                    .unwrap_or_default();
                assert_eq!(k["type"], "bytes", "{k}");
                let length = k["length"]["bytes"].as_u64().unwrap() as usize;
                let set = &packet["identify"]["k"];
                let values: Vec<&serde_json::Value> = match set {
                    serde_json::Value::Null => Vec::new(),
                    serde_json::Value::String(_) => vec![set],
                    _ if set["kind"] == "in" => set["values"].as_array().unwrap().iter().collect(),
                    _ => vec![&set["value"]],
                };
                for value in values {
                    let text = value.as_str().unwrap();
                    assert_eq!(text.len(), 2 * length, "{text}");
                    assert_eq!(text, text.to_lowercase(), "{text}");
                    named.insert(text.to_string());
                }
            }
            for message in &telemetry.messages {
                if message.damage.is_some() {
                    found.insert("no packet".to_string());
                    continue;
                }
                let held = message.record.iter().find_map(|(name, raw)| match raw {
                    Raw::Bytes(bytes) if name == "k" => Some(hex(bytes)),
                    _ => None,
                });
                match held {
                    Some(text) if named.contains(&text) => {
                        found.insert("a named value".to_string())
                    }
                    Some(_) => found.insert("a value no set names".to_string()),
                    None => found.insert("no k".to_string()),
                };
            }
        }
        let wanted = ["no packet", "a named value", "a value no set names"];
        let missing: Vec<&str> = wanted
            .iter()
            .copied()
            .filter(|want| !found.contains(*want))
            .collect();
        assert!(missing.is_empty(), "never reached: {missing:?}");
        assert!(!found.contains("no k"), "every message holds k");
    }

    /// A bytes key's anchors are distinct values of its length, in order,
    /// none of them the spare values every set holds alike.
    #[test]
    fn a_bytes_keys_anchors_are_its_length_and_leave_the_spares_out() {
        for length in [1_u32, 2, 4, 12, 16] {
            let anchors = bytes_anchors(length);
            let texts: Vec<String> = anchors
                .iter()
                .map(|value| match value {
                    Val::Text(text) => text.clone(),
                    Val::Int(_) => panic!("bytes anchors are hex"),
                })
                .collect();
            assert!(texts.iter().all(|text| text.len() == 2 * length as usize));
            assert!(texts.windows(2).all(|pair| pair[0] < pair[1]), "{texts:?}");
            assert!(texts.len() >= 6, "{texts:?}");
            for spare in super::super::spare_bytes(length) {
                assert!(!texts.contains(&spare), "{spare}");
            }
        }
        assert_eq!(
            bytes_anchors(2),
            ["0000", "0001", "0002", "0a0b", "8000", "c0ff", "ffff"]
                .map(|text| Val::Text(text.to_string()))
        );
    }

    /// A flipped key names the other byte order from its family's; an odd
    /// one names big in a little-endian family, where a little-endian odd
    /// size has no reading (§2.1), and nothing in a big-endian one.
    #[test]
    fn a_keys_own_byte_order_is_named_where_it_differs() {
        for little in [false, true] {
            let flipped = &Shape::Flipped.fields(little)[0];
            let other = if little { "big" } else { "little" };
            assert_eq!(flipped.json(little)["byte_order"], json!(other));
            let odd = Shape::Odd {
                bits: 11,
                first: true,
            }
            .fields(little);
            let named = odd[0].json(little).get("byte_order").cloned();
            assert_eq!(named, little.then(|| json!("big")), "little {little}");
        }
    }

    #[test]
    fn a_signed_keys_second_zero_reads_as_zero() {
        for form in [Form::SignMagnitude, Form::OnesComplement] {
            let field = HeaderField {
                name: "k",
                bits: 8,
                signed: Some(form),
                little: None,
                bytes: false,
            };
            let negative = match form {
                Form::SignMagnitude => 0x80,
                _ => 0xFF,
            };
            assert_eq!(field.raw(negative), Raw::Int(0), "{form:?}");
        }
        let twos = HeaderField {
            name: "k",
            bits: 16,
            signed: Some(Form::TwosComplement),
            little: None,
            bytes: false,
        };
        assert_eq!(twos.raw(0xFFFF), Raw::Int(-1));
        assert_eq!(twos.raw(0x8000), Raw::Int(-32768));
    }

    /// Sets of packets not kept nested reach validation's every outcome: a
    /// later packet more specific than an earlier one and the reverse, and
    /// each way two packets clash (the same identity, keys each other
    /// hasn't, sets that cross on every kind of key, bytes among them, each
    /// narrower on a key of its own, one with more keys and the other with
    /// narrower values, two catch-alls, the same values spelled two ways), a
    /// packet clashing with two or more; a
    /// quarter to four in five of the sets are refused, the rest accepted.
    /// The testkit's conflicts are exactly the pairs that clash.
    #[test]
    fn validation_cases_reach_every_clash() {
        use proptest::strategy::ValueTree;
        use proptest::test_runner::TestRunner;

        use super::super::relation;
        use super::unnested_case;

        let mut runner = TestRunner::deterministic();
        let strategy = unnested_case();
        let mut found: BTreeMap<String, usize> = BTreeMap::new();
        let mut note = |label: String| *found.entry(label).or_default() += 1;
        let (mut refusals, cases) = (0, 3000);
        for _ in 0..cases {
            let (keys, identities, case) = strategy.new_tree(&mut runner).unwrap().current();
            let refused = case.conflicts.iter().any(|earlier| !earlier.is_empty());
            if refused {
                refusals += 1;
            }
            if case.conflicts.iter().any(|earlier| earlier.len() >= 2) {
                note("clashing with two or more earlier".to_string());
            }
            for later in 0..identities.len() {
                for earlier in 0..later {
                    let labels = relation(&keys, &identities[earlier], &identities[later]);
                    let clash = !labels.is_empty() && !labels[0].ends_with("more specific");
                    assert_eq!(clash, case.conflicts[later].contains(&earlier));
                    labels.into_iter().for_each(&mut note);
                }
            }
        }
        let share = 100 * refusals / cases;
        assert!((25..=80).contains(&share), "{refusals} of {cases} refused");
        for label in [
            "later more specific",
            "earlier more specific",
            "identical",
            "keys apart",
            "crossing in/in",
            "crossing range/range",
            "crossing in/ne",
            "crossing ne/range",
            "crossing on K, integers",
            "crossing on K, bytes",
            "crossing on Lane, integers",
            "crossing on Tag, text",
            "identical catch-alls",
            "the same values spelled two ways",
            "each narrower on a key of its own",
            "more keys, narrower values on the other",
            "clashing with two or more earlier",
        ] {
            let count = found.get(label).copied().unwrap_or(0);
            assert!(count >= 10, "{label} reached {count} times: {found:?}");
        }
    }
}
