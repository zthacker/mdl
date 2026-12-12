//! Packets told apart by identify keys of every shape a binary family can
//! have (IR 2.6, `spec/decoding.md` §4): the byte-wide `id`; a header key
//! `k` that is signed in one of three forms, of an odd size at an odd
//! offset, or in the other byte order from its family's; and metadata
//! keys, an integer `lane` and a text `tag`, which a message's link may
//! leave out, or give a value of the other type that only `ne` holds.

use std::collections::BTreeSet;

use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use serde_json::json;

use super::{Domain, EXACT, Family, Identity, Key, Val, draw, framed, meta_int, values_in};
use crate::layout::time::{TimeSource, received, time_fields, time_source};
use crate::layout::{
    Damage, Failure, Form, HeaderField, Message, Meta, PacketLayout, PacketShape, Problem, Route,
    Telemetry, assemble, body_spec, lay_out, message_at,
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
        }
    }

    /// Values its sets are drawn from: its ends, around zero, and between.
    fn anchors(self) -> Vec<i128> {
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
        picked.into_iter().collect()
    }

    /// The header fields that hold it, in a family of this byte order.
    fn fields(self, little: bool) -> Vec<HeaderField> {
        match self {
            Shape::Signed { bits, form } => vec![HeaderField {
                name: "k",
                bits,
                signed: Some(form),
                little: None,
            }],
            Shape::Odd { bits, first } => {
                // A little-endian value of an odd size has no reading
                // (§2.1), so in a little-endian family it names big.
                let key = HeaderField {
                    name: "k",
                    bits,
                    signed: None,
                    little: little.then_some(false),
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
            }],
        }
    }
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
            Key::K => self
                .shape
                .map(Shape::anchors)
                .unwrap_or_default()
                .into_iter()
                .map(Val::Int)
                .collect(),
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

/// A plan, and one to four packets' identities on its keys, nested as
/// validation requires, now and then with a catch-all, each of them some
/// message's packet.
fn family() -> BoxedStrategy<(Plan, Family)> {
    plan()
        .prop_flat_map(|plan| {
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
    header: Vec<u64>,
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
                header = match shape {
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
                };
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
    (time_source(), family())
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
        let strategy = family();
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
        };
        assert_eq!(twos.raw(0xFFFF), Raw::Int(-1));
        assert_eq!(twos.raw(0x8000), Raw::Int(-32768));
    }
}
