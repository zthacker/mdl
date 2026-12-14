//! Packets told apart by identify keys that match sets of values (IR 2.6,
//! `spec/decoding.md` §4), as this module reads §4, apart from `mdl`'s
//! reading of it. A packet's keys are its byte-wide header fields `id`
//! and `sub`, each matching one value, values listed (`in`), every value
//! but one (`ne`) or a range. A message matches a packet when each of the
//! packet's keys reads a value the key matches; a key the message is too
//! short to hold matches nothing. Of the packets a message matches, the
//! most specific wins: one with every key the other has, each matching
//! only values the other's does, and not the same.
//!
//! A set's packets are kept nested, as validation requires: any two
//! either match no message alike, or one is more specific than the other.

use std::collections::{BTreeMap, BTreeSet};

use proptest::collection::{btree_set, vec};
use proptest::option;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use serde_json::{Map, Value, json};

use super::body::faults::failure_within;
use super::time::{TimeFields, TimeSource, received, time_fields, time_source};
use super::{
    BodySpec, Damage, Failure, HeaderField, HeaderValue, Message, PacketLayout, PacketShape, Place,
    Problem, Route, Telemetry, Validation, assemble, body_spec, draft, lay_out, message_at,
};

/// Values sets are drawn from, so that drawn sets nest and fall apart
/// often: a byte's ends, and runs around 10 to 20 and 100.
const ANCHORS: [u8; 16] = [
    0, 1, 2, 9, 10, 11, 14, 15, 16, 19, 20, 21, 99, 100, 254, 255,
];

/// The most packets a set has.
const MOST_PACKETS: usize = 4;

/// The values an identify key matches, in the form the IR writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Form {
    Is(u8),
    /// Two or more values, in order.
    In(Vec<u8>),
    Ne(u8),
    /// At least one bound, and never every value.
    Range {
        min: Option<u8>,
        max: Option<u8>,
    },
}

impl Form {
    fn holds(&self, value: u8) -> bool {
        match self {
            Form::Is(one) => value == *one,
            Form::In(values) => values.contains(&value),
            Form::Ne(one) => value != *one,
            Form::Range { min, max } => {
                min.is_none_or(|min| min <= value) && max.is_none_or(|max| value <= max)
            }
        }
    }

    /// The values it matches.
    fn values(&self) -> BTreeSet<u8> {
        (0..=u8::MAX).filter(|value| self.holds(*value)).collect()
    }

    /// The values where what it matches changes: each run's first and
    /// last values, those just past them, and a byte's ends.
    fn edges(&self) -> BTreeSet<u8> {
        (0..=u8::MAX)
            .filter(|&value| {
                let before = value.checked_sub(1).map(|v| self.holds(v));
                let after = value.checked_add(1).map(|v| self.holds(v));
                before != Some(self.holds(value)) || after != Some(self.holds(value))
            })
            .collect()
    }

    fn json(&self) -> Value {
        match self {
            Form::Is(value) => json!(value),
            Form::In(values) => json!({ "kind": "in", "values": values }),
            Form::Ne(value) => json!({ "kind": "ne", "value": value }),
            Form::Range { min, max } => {
                let mut range = json!({ "kind": "range" });
                if let Some(min) = min {
                    range["min"] = json!(min);
                }
                if let Some(max) = max {
                    range["max"] = json!(max);
                }
                range
            }
        }
    }
}

/// A packet's identify keys, by the header field each reads. None for the
/// catch-all, which matches every message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Identity {
    keys: BTreeMap<&'static str, Form>,
}

impl Identity {
    /// Whether some message matches both: on each key both have, some
    /// value both match.
    fn meets(&self, other: &Identity) -> bool {
        self.keys
            .iter()
            .all(|(key, form)| match other.keys.get(key) {
                Some(theirs) => (0..=u8::MAX).any(|value| form.holds(value) && theirs.holds(value)),
                None => true,
            })
    }

    /// Whether it has every key `other` has, each matching only values
    /// `other`'s does.
    fn within(&self, other: &Identity) -> bool {
        other.keys.iter().all(|(key, theirs)| {
            self.keys
                .get(key)
                .is_some_and(|form| form.values().is_subset(&theirs.values()))
        })
    }

    /// Whether it's more specific than `other`: within it, and not the
    /// same.
    fn more_specific(&self, other: &Identity) -> bool {
        self.within(other) && !other.within(self)
    }

    /// Whether it and `other` may be packets of one set: no message
    /// matches both, or one is more specific (§4).
    fn nests_with(&self, other: &Identity) -> bool {
        !self.meets(other) || self.more_specific(other) || other.more_specific(self)
    }

    fn json(&self) -> Value {
        let keys: Map<String, Value> = self
            .keys
            .iter()
            .map(|(key, form)| (key.to_string(), form.json()))
            .collect();
        Value::Object(keys)
    }
}

/// A set's packets' identities, which is more specific than which, and
/// the values each packet's messages hold.
#[derive(Debug, Clone)]
struct Family {
    identities: Vec<Identity>,
    /// Whether its packets have a `sub` field, which some key reads.
    sub: bool,
    /// `above[k][j]`: whether packet `k` is more specific than `j`.
    above: Vec<Vec<bool>>,
    /// Each packet's keys as tables of the values they match, by `id` and
    /// `sub`; `None` for a key it hasn't.
    tables: Vec<[Option<Table>; 2]>,
    /// The values each packet's messages hold.
    regions: Vec<Vec<Held>>,
    /// The values no packet matches.
    unheld: Vec<Held>,
}

/// The key values a message holds: its `id`, and its `sub` where its
/// packets have one. A `sub` the message is too short to hold is `None`,
/// and then a key on it matches nothing (§4).
type Held = (u8, Option<u8>);

/// Whether a key matches each of a byte's values.
type Table = [bool; 256];

impl Family {
    fn new(identities: Vec<Identity>) -> Family {
        let sub = identities
            .iter()
            .any(|identity| identity.keys.contains_key("sub"));
        let above = identities
            .iter()
            .map(|k| identities.iter().map(|j| k.more_specific(j)).collect())
            .collect();
        let table = |form: &Form| -> Table {
            std::array::from_fn(|v| u8::try_from(v).is_ok_and(|v| form.holds(v)))
        };
        let tables = identities
            .iter()
            .map(|identity| ["id", "sub"].map(|key| identity.keys.get(key).map(table)))
            .collect();
        let mut family = Family {
            identities,
            sub,
            above,
            tables,
            regions: Vec::new(),
            unheld: Vec::new(),
        };
        family.regions = vec![Vec::new(); family.identities.len()];
        for held in family.every_held() {
            match family.winner(held) {
                Some(k) => family.regions[k].push(held),
                None => family.unheld.push(held),
            }
        }
        family
    }

    /// The packet a message holding these values decodes as: of those it
    /// matches, the one more specific than every other, or `None` where
    /// it matches none. The packets one message matches nest, so keeping
    /// whichever is the more specific as each comes gives the most
    /// specific of them.
    fn winner(&self, (id, sub): Held) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (k, [ids, subs]) in self.tables.iter().enumerate() {
            let id_matches = ids.as_ref().is_none_or(|ids| ids[usize::from(id)]);
            let sub_matches = subs
                .as_ref()
                .is_none_or(|subs| sub.is_some_and(|sub| subs[usize::from(sub)]));
            if id_matches && sub_matches && best.is_none_or(|best| self.above[k][best]) {
                best = Some(k);
            }
        }
        best
    }

    /// The catch-all, the one packet a message too short to hold its `id`
    /// can match.
    fn catch_all(&self) -> Option<usize> {
        self.identities
            .iter()
            .position(|identity| identity.keys.is_empty())
    }

    /// Every value a message's keys can hold.
    fn every_held(&self) -> Vec<Held> {
        let subs: Vec<Option<u8>> = if self.sub {
            (0..=u8::MAX).map(Some).collect()
        } else {
            vec![None]
        };
        (0..=u8::MAX)
            .flat_map(|id| subs.iter().map(move |sub| (id, *sub)))
            .collect()
    }

    /// Of `region`, the values at a key's edges, or a byte's ends, which a
    /// message holds now and then.
    fn edges(&self, region: &[Held]) -> Vec<Held> {
        let mut ids = BTreeSet::from([0, u8::MAX]);
        let mut subs = ids.clone();
        for identity in &self.identities {
            if let Some(form) = identity.keys.get("id") {
                ids.extend(form.edges());
            }
            if let Some(form) = identity.keys.get("sub") {
                subs.extend(form.edges());
            }
        }
        region
            .iter()
            .copied()
            .filter(|(id, sub)| ids.contains(id) && sub.is_none_or(|sub| subs.contains(&sub)))
            .collect()
    }
}

/// A set: one value, two or three listed, every value but one, or a range
/// with one bound or two (a bound at a byte's end now and then), never
/// every value, which validation refuses.
fn form() -> BoxedStrategy<Form> {
    let anchor = || select(&ANCHORS[..]);
    prop_oneof![
        anchor().prop_map(Form::Is),
        btree_set(anchor(), 2..=3).prop_map(|values| Form::In(values.into_iter().collect())),
        anchor().prop_map(Form::Ne),
        (option::of(anchor()), option::of(anchor()))
            .prop_filter_map("a range of some values", |(min, max)| range(min, max)),
    ]
    .boxed()
}

/// A range from `min` to `max`, if it holds some values and not all.
fn range(min: Option<u8>, max: Option<u8>) -> Option<Form> {
    let every = min.is_none_or(|min| min == 0) && max.is_none_or(|max| max == u8::MAX);
    let none = min.zip(max).is_some_and(|(min, max)| min >= max);
    (!every && !none).then_some(Form::Range { min, max })
}

/// A set of only some of `values`: one of them, two of them, or a range
/// within one of their runs. `None` where they're too few.
fn narrower(values: &BTreeSet<u8>, pick: Index, how: usize) -> Option<Form> {
    let list: Vec<u8> = values.iter().copied().collect();
    if list.len() < 2 {
        return None;
    }
    let first = list[pick.index(list.len())];
    match how % 3 {
        0 => Some(Form::Is(first)),
        1 => {
            let second = list[(pick.index(list.len()) + 1 + how) % list.len()];
            let mut both = vec![first, second];
            both.sort_unstable();
            both.dedup();
            (both.len() == 2).then_some(Form::In(both))
        }
        _ => {
            // A range from it to the end of its run.
            let mut end = first;
            while end < u8::MAX && values.contains(&(end + 1)) {
                end += 1;
            }
            range(Some(first), Some(end))
        }
    }
}

/// How a packet's identity is drawn: afresh, or narrowed from one already
/// kept, so that packets nest often. A fresh one keys on `id`, on `id`
/// and `sub`, or now and then on `sub` alone.
#[derive(Debug, Clone)]
struct Draw {
    narrow: bool,
    of: Index,
    pick: Index,
    how: usize,
    id: Form,
    sub: Option<Form>,
    sub_only: bool,
}

fn draw() -> BoxedStrategy<Draw> {
    (
        any::<bool>(),
        any::<Index>(),
        any::<Index>(),
        0..6_usize,
        form(),
        option::weighted(0.3, form()),
        proptest::bool::weighted(0.15),
    )
        .prop_map(|(narrow, of, pick, how, id, sub, sub_only)| Draw {
            narrow,
            of,
            pick,
            how,
            id,
            sub,
            sub_only,
        })
        .boxed()
}

/// The identity a draw gives, given those already kept.
fn candidate(draw: &Draw, kept: &[Identity]) -> Identity {
    if !draw.narrow || kept.is_empty() {
        let keys = match (&draw.sub, draw.sub_only) {
            (Some(sub), true) => BTreeMap::from([("sub", sub.clone())]),
            (None, true) => BTreeMap::from([("sub", draw.id.clone())]),
            (Some(sub), false) => BTreeMap::from([("id", draw.id.clone()), ("sub", sub.clone())]),
            (None, false) => BTreeMap::from([("id", draw.id.clone())]),
        };
        return Identity { keys };
    }
    let mut keys = kept[draw.of.index(kept.len())].keys.clone();
    let key = if draw.how.is_multiple_of(2) {
        "id"
    } else {
        "sub"
    };
    let narrowed = keys
        .get(key)
        .and_then(|form| narrower(&form.values(), draw.pick, draw.how / 2));
    match narrowed {
        Some(form) => {
            keys.insert(key, form);
        }
        // A key it hasn't: one more key makes it more specific.
        None if !keys.contains_key(key) => {
            let form = match (key, &draw.sub) {
                ("sub", Some(sub)) => sub.clone(),
                _ => draw.id.clone(),
            };
            keys.insert(key, form);
        }
        None => {}
    }
    Identity { keys }
}

/// One to four packets' identities, nested as validation requires, now
/// and then with a catch-all, each of them some message's packet.
fn family() -> BoxedStrategy<Family> {
    (vec(draw(), 2..=10), option::weighted(0.25, any::<Index>()))
        .prop_map(|(draws, catch_all)| {
            let mut kept: Vec<Identity> = Vec::new();
            for draw in &draws {
                if kept.len() == MOST_PACKETS - usize::from(catch_all.is_some()) {
                    break;
                }
                let candidate = candidate(draw, &kept);
                if kept.iter().all(|other| candidate.nests_with(other)) {
                    kept.push(candidate);
                }
            }
            if let Some(at) = catch_all {
                kept.insert(at.index(kept.len() + 1), Identity::default());
            }
            // A packet more specific packets cover whole decodes nothing.
            let family = Family::new(kept);
            if family.regions.iter().all(|region| !region.is_empty()) {
                return family;
            }
            let decoding: Vec<Identity> = family
                .identities
                .into_iter()
                .zip(family.regions)
                .filter(|(_, region)| !region.is_empty())
                .map(|(identity, _)| identity)
                .collect();
            Family::new(decoding)
        })
        .boxed()
}

/// Two to six packets' identities from [`family`]'s draws, kept whether
/// they nest or not, now and then a catch-all and one of them again (the
/// catch-all among them), with
/// no body past their keys; and for each packet the earlier ones some
/// message can match alike, neither more specific (§4), which validation
/// refuses it for.
pub(in crate::layout) fn validation() -> BoxedStrategy<Validation> {
    unnested_case()
        .prop_map(|(_, validation)| validation)
        .boxed()
}

/// A [`validation`] case, with its packets' identities.
fn unnested_case() -> BoxedStrategy<(Vec<Identity>, Validation)> {
    (
        any::<bool>(),
        vec(draw(), 2..=MOST_PACKETS),
        option::weighted(0.2, (any::<Index>(), any::<Index>())),
        option::weighted(0.15, any::<Index>()),
    )
        .prop_map(|(little, draws, again, catch_all)| {
            let mut kept: Vec<Identity> = Vec::new();
            for draw in &draws {
                let candidate = candidate(draw, &kept);
                kept.push(candidate);
            }
            // The catch-all first, so the one repeated may be it.
            if let Some(at) = catch_all {
                kept.insert(at.index(kept.len() + 1), Identity::default());
            }
            if let Some((which, at)) = again {
                let copy = kept[which.index(kept.len())].clone();
                kept.insert(at.index(kept.len() + 1), copy);
            }
            let conflicts: Vec<Vec<usize>> = kept
                .iter()
                .enumerate()
                .map(|(later, identity)| {
                    (0..later)
                        .filter(|&earlier| !kept[earlier].nests_with(identity))
                        .collect()
                })
                .collect();
            let header: Vec<HeaderField> = if kept.iter().any(|i| i.keys.contains_key("sub")) {
                vec![HeaderField::uint("sub", 8)]
            } else {
                Vec::new()
            };
            let time = TimeSource::None;
            let packets: Vec<PacketLayout> = kept
                .iter()
                .enumerate()
                .map(|(index, identity)| {
                    let shape = PacketShape {
                        name: format!("P{index}"),
                        params: format!("p{index}"),
                        id: 0,
                        identify: identity.json(),
                        header: header.clone(),
                    };
                    let body = BodySpec::fields(Vec::new());
                    lay_out(shape, little, &time, TimeFields::default(), None, body)
                })
                .collect();
            let names = packets.iter().map(|packet| packet.name.clone()).collect();
            let messages = vec![Vec::new(); packets.len()];
            let validation = Validation {
                bundle: assemble(little, &time, &packets, messages).bundle,
                packets: names,
                conflicts,
            };
            (kept, validation)
        })
        .boxed()
}

/// Layouts of packets told apart by identify keys that match sets of
/// values ([`family`]), with one to three messages for each, holding
/// values only it matches, a key's edges now and then. With `damaged`,
/// some messages hold values no packet matches (`no_packet`), and some
/// are cut short of their `sub`, or of everything, which a key on what's
/// cut off then can't read: a less specific packet, or the catch-all,
/// takes the message where one matches, and fails on so short a payload.
pub(in crate::layout) fn case(damaged: bool) -> BoxedStrategy<Telemetry> {
    (any::<bool>(), time_source(), family())
        .prop_flat_map(|(little, time, family)| {
            let packets = family.identities.len();
            let specs = vec((body_spec(), time_fields(&time)), packets);
            (Just(little), Just(time), Just(family), specs)
        })
        .prop_flat_map(move |(little, time, family, specs)| {
            let header: Vec<HeaderField> = if family.sub {
                vec![HeaderField::uint("sub", 8)]
            } else {
                Vec::new()
            };
            let layouts: Vec<PacketLayout> = specs
                .into_iter()
                .enumerate()
                .map(|(index, (body, count))| {
                    let shape = PacketShape {
                        name: format!("P{index}"),
                        params: format!("p{index}"),
                        id: 0,
                        identify: family.identities[index].json(),
                        header: header.clone(),
                    };
                    lay_out(shape, little, &time, count, None, body)
                })
                .collect();
            let messages: Vec<BoxedStrategy<Vec<Message>>> = layouts
                .iter()
                .zip(&family.regions)
                .map(|(layout, region)| {
                    let keys = Keys {
                        held: held(region, &family.edges(region)),
                        unheld: family.unheld.clone(),
                    };
                    let message = keyed_message(layout, &time, &keys, &family, &layouts, damaged);
                    vec(message, 1..=3).boxed()
                })
                .collect();
            (Just(little), Just(time), Just(layouts), messages)
        })
        .prop_map(|(little, time, packets, messages)| assemble(little, &time, &packets, messages))
        .boxed()
}

/// The values a packet's messages hold, and those no packet matches.
struct Keys {
    held: BoxedStrategy<Held>,
    unheld: Vec<Held>,
}

/// One of a packet's values: as often at an edge as anywhere.
fn held(region: &[Held], edges: &[Held]) -> BoxedStrategy<Held> {
    let anywhere = select(region.to_vec());
    if edges.is_empty() {
        anywhere.boxed()
    } else {
        prop_oneof![select(edges.to_vec()), anywhere].boxed()
    }
}

/// The layout with `id` in its id field.
fn with_id(layout: &PacketLayout, id: u8) -> PacketLayout {
    PacketLayout {
        id,
        ..layout.clone()
    }
}

/// The header values of a message holding `sub`.
fn header(sub: Option<u8>) -> Vec<HeaderValue> {
    sub.into_iter()
        .map(|sub| HeaderValue::Bits(u64::from(sub)))
        .collect()
}

/// A message of `layout`, its keys holding values only its packet matches;
/// with `damaged`, now and then values no packet matches, or cut short of
/// its `sub`.
fn keyed_message(
    layout: &PacketLayout,
    time: &TimeSource,
    keys: &Keys,
    family: &Family,
    layouts: &[PacketLayout],
    damaged: bool,
) -> BoxedStrategy<Message> {
    let (layout, time) = (layout.clone(), time.clone());
    let valid = {
        let (layout, time) = (layout.clone(), time.clone());
        (keys.held.clone(), received())
            .prop_flat_map(move |((id, sub), ground)| {
                message_at(with_id(&layout, id), time.clone(), ground, header(sub))
            })
            .boxed()
    };
    if !damaged {
        return valid;
    }
    let mut ways = vec![(2, valid.clone())];
    if !keys.unheld.is_empty() {
        let unheld = (valid.clone(), select(keys.unheld.clone()))
            .prop_map(|(message, held)| unheld_message(message, held))
            .boxed();
        ways.push((1, unheld));
    }
    // Cut to its id where it has a sub, or to nothing.
    let cuts: Vec<usize> = if family.sub { vec![0, 1] } else { vec![0] };
    let (family, layouts) = (family.clone(), layouts.to_vec());
    let short = (keys.held.clone(), received(), select(cuts))
        .prop_flat_map(move |((id, sub), ground, cut)| {
            let taker = match cut {
                0 => family.catch_all(),
                _ => family.winner((id, None)),
            };
            let taker = taker.map(|k| with_id(&layouts[k], id));
            let message = message_at(with_id(&layout, id), time.clone(), ground, header(sub));
            let taken = match &taker {
                Some(taker) => draft(taker, &time, ground, header(sub))
                    .prop_map(Some)
                    .boxed(),
                None => Just(None).boxed(),
            };
            (message, Just(taker), taken, Just(time.clone()), Just(cut))
        })
        .prop_map(|(message, taker, taken, time, cut)| {
            let failure = match (taker, taken) {
                (Some(taker), Some(draft)) => failure_within(&taker, &time, &draft, cut),
                _ => Some(Failure {
                    path: String::new(),
                    problem: Problem::NoPacket,
                }),
            };
            short_message(message, cut, failure)
        })
        .boxed();
    ways.push((1, short));
    proptest::strategy::Union::new_weighted(ways).boxed()
}

/// `message` with its keys holding values no packet matches: `no_packet`.
fn unheld_message(mut message: Message, (id, sub): Held) -> Message {
    message.payload[0] = id;
    if let Some(sub) = sub {
        message.payload[1] = sub;
    }
    let shown = sub.map_or(String::new(), |sub| format!(" and sub {sub}"));
    message.damage = Some(Damage {
        routes: vec![Route::Unheld],
        planted: format!("id {id}{shown}, which no packet matches"),
        failure: Failure {
            path: String::new(),
            problem: Problem::NoPacket,
        },
    });
    message.encoded = None;
    message
}

/// `message` cut to `cut` bytes, its id or nothing, so a key on what's
/// cut off can't be read, failing as `failure` says; as it was where
/// nothing says how it fails.
fn short_message(mut message: Message, cut: usize, failure: Option<Failure>) -> Message {
    let Some(failure) = failure else {
        return message;
    };
    message.payload.truncate(cut);
    let planted = match cut {
        0 => "cut to nothing, short of its id".to_string(),
        _ => format!("cut to {cut} byte, short of its sub"),
    };
    message.damage = Some(Damage {
        routes: vec![Route::Cut(Place::Header)],
        planted,
        failure,
    });
    message.encoded = None;
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(keys: &[(&'static str, Form)]) -> Identity {
        Identity {
            keys: keys.iter().cloned().collect(),
        }
    }

    #[test]
    fn the_most_specific_packet_matched_wins() {
        let wide = identity(&[(
            "id",
            Form::Range {
                min: Some(10),
                max: Some(19),
            },
        )]);
        let one = identity(&[("id", Form::Is(15))]);
        let two_keys = identity(&[("id", Form::Is(15)), ("sub", Form::In(vec![1, 2]))]);
        let apart = identity(&[("id", Form::Ne(15))]);
        assert!(one.more_specific(&wide));
        assert!(two_keys.more_specific(&one));
        assert!(!wide.more_specific(&wide));
        // In and a range holding the same values are the same set.
        let listed = identity(&[("id", Form::In(vec![10, 11]))]);
        let ranged = identity(&[(
            "id",
            Form::Range {
                min: Some(10),
                max: Some(11),
            },
        )]);
        assert!(!listed.more_specific(&ranged) && !ranged.more_specific(&listed));
        assert!(!listed.nests_with(&ranged));
        // `ne 15` meets the range on 10 to 14 and 16 to 19: neither is more
        // specific.
        assert!(!apart.nests_with(&wide));
        let family = Family::new(vec![
            Identity::default(),
            wide.clone(),
            one.clone(),
            two_keys.clone(),
        ]);
        assert_eq!(family.winner((15, Some(2))), Some(3));
        assert_eq!(family.winner((15, Some(3))), Some(2));
        assert_eq!(family.winner((12, Some(2))), Some(1));
        assert_eq!(family.winner((30, Some(2))), Some(0));
        // A sub too short to read gives way to a packet without a key on it.
        assert_eq!(family.winner((15, None)), Some(2));
        let keyed = Family::new(vec![two_keys]);
        assert_eq!(keyed.winner((15, None)), None);
    }

    #[test]
    fn forms_hold_their_values_and_edges() {
        let upper = Form::Range {
            min: Some(10),
            max: None,
        };
        assert!(upper.holds(255) && upper.holds(10) && !upper.holds(9));
        assert_eq!(upper.edges(), BTreeSet::from([0, 9, 10, 255]));
        assert_eq!(Form::Ne(0).edges(), BTreeSet::from([0, 1, 255]));
        assert_eq!(
            Form::Range {
                min: None,
                max: Some(3)
            }
            .json(),
            json!({ "kind": "range", "max": 3 })
        );
        assert_eq!(range(Some(0), None), None);
        assert_eq!(range(Some(5), Some(5)), None);
        assert_eq!(
            range(Some(0), Some(5)),
            Some(Form::Range {
                min: Some(0),
                max: Some(5)
            })
        );
    }

    /// An identify value as the IR writes it, read back.
    fn form_of(value: &Value) -> Form {
        let byte = |value: &Value| value.as_u64().and_then(|n| u8::try_from(n).ok());
        match value["kind"].as_str() {
            Some("in") => Form::In(
                value["values"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(byte)
                    .collect(),
            ),
            Some("ne") => Form::Ne(byte(&value["value"]).unwrap_or(0)),
            Some(_) => Form::Range {
                min: byte(&value["min"]),
                max: byte(&value["max"]),
            },
            None => Form::Is(byte(value).unwrap_or(0)),
        }
    }

    /// The generators reach every form of key, packets nested two deep
    /// and by a second key, the catch-all, messages at a key's edges and
    /// a byte's ends, and each way a damaged message fails.
    #[test]
    fn identify_layouts_reach_every_case() {
        use proptest::strategy::ValueTree;
        use proptest::test_runner::TestRunner;

        let mut runner = TestRunner::deterministic();
        let strategy = super::super::identify_damaged();
        let mut found = BTreeSet::new();
        for _ in 0..200 {
            let case = strategy.new_tree(&mut runner).unwrap().current();
            let packets = case.bundle["sets"][0]["packets"].as_array().unwrap();
            let identities: Vec<Identity> = packets
                .iter()
                .map(|packet| {
                    let keys = packet["identify"].as_object().cloned().unwrap_or_default();
                    let keys = keys
                        .iter()
                        .map(|(key, value)| {
                            let key = if key == "id" { "id" } else { "sub" };
                            (key, form_of(value))
                        })
                        .collect();
                    Identity { keys }
                })
                .collect();
            let mut edges = BTreeSet::new();
            for identity in &identities {
                if identity.keys.is_empty() {
                    found.insert("catch-all");
                }
                if identity.keys.contains_key("sub") {
                    found.insert("sub");
                }
                for form in identity.keys.values() {
                    found.insert(match form {
                        Form::Is(_) => "is",
                        Form::In(_) => "in",
                        Form::Ne(_) => "ne",
                        Form::Range {
                            min: Some(_),
                            max: Some(_),
                        } => "range",
                        Form::Range { min: Some(_), .. } => "range:min",
                        Form::Range { .. } => "range:max",
                    });
                    if let Form::Range { min, max } = form
                        && (*min == Some(0) || *max == Some(u8::MAX))
                    {
                        found.insert("range:bound at a byte's end");
                    }
                }
                if let Some(form) = identity.keys.get("id") {
                    edges.extend(
                        form.edges()
                            .into_iter()
                            .filter(|v| *v != 0 && *v != u8::MAX),
                    );
                }
            }
            for (k, a) in identities.iter().enumerate() {
                let below = identities.iter().filter(|b| a.more_specific(b)).count();
                if below >= 2 {
                    found.insert("nested two deep");
                }
                for b in &identities[k..] {
                    let (one, two) = if a.keys.len() > b.keys.len() {
                        (b, a)
                    } else {
                        (a, b)
                    };
                    if one.keys.len() == 1 && two.keys.len() == 2 && two.more_specific(one) {
                        found.insert("a second key more specific");
                        if one.keys.contains_key("sub") {
                            found.insert("a sub-only packet under a two-key one");
                        }
                    }
                }
            }
            for message in &case.messages {
                match &message.damage {
                    Some(damage) => match (&damage.routes[..], &damage.failure.problem) {
                        ([Route::Unheld], _) => found.insert("unheld"),
                        ([Route::Cut(_)], problem) => {
                            let none = *problem == Problem::NoPacket;
                            found.insert(match (message.payload.is_empty(), none) {
                                (true, true) => "cut to nothing: no packet",
                                (true, false) => "cut to nothing: taken",
                                (false, true) => "short: no packet",
                                (false, false) => "short: taken",
                            })
                        }
                        _ => found.insert("other damage"),
                    },
                    None => {
                        let id = message.payload[0];
                        if id == 0 || id == u8::MAX {
                            found.insert("a byte's end");
                        }
                        if edges.contains(&id) {
                            found.insert("an edge");
                        }
                        true
                    }
                };
            }
        }
        for case in [
            "is",
            "in",
            "ne",
            "range",
            "range:min",
            "range:max",
            "range:bound at a byte's end",
            "sub",
            "catch-all",
            "nested two deep",
            "a second key more specific",
            "a sub-only packet under a two-key one",
            "a byte's end",
            "an edge",
            "unheld",
            "short: no packet",
            "short: taken",
            "cut to nothing: no packet",
            "cut to nothing: taken",
        ] {
            assert!(
                found.contains(case),
                "no identify layout reaches {case}: {found:?}"
            );
        }
        assert!(!found.contains("other damage"), "{found:?}");
    }

    /// A message holds a range's bounds far more often than chance would
    /// put it there: half its draws are at an edge.
    #[test]
    fn messages_are_drawn_at_edges_often() {
        use proptest::strategy::ValueTree;
        use proptest::test_runner::TestRunner;

        let family = Family::new(vec![identity(&[(
            "id",
            Form::Range {
                min: Some(100),
                max: Some(200),
            },
        )])]);
        let region = &family.regions[0];
        let edges = family.edges(region);
        assert_eq!(edges, [(100, None), (200, None)]);
        let strategy = held(region, &edges);
        let mut runner = TestRunner::deterministic();
        let at_bounds = (0..400)
            .filter(|_| {
                let (id, _) = strategy.new_tree(&mut runner).unwrap().current();
                id == 100 || id == 200
            })
            .count();
        // Half the draws, give or take; chance alone gives 2 in 101.
        assert!(at_bounds > 120, "{at_bounds} of 400 at a bound");
    }

    /// A draw that narrows a kept identity gives one inside it: a value of
    /// it, two of them, a range within it, or the same values and one more
    /// key.
    #[test]
    fn narrowed_draws_nest_inside_what_they_narrow() {
        use proptest::strategy::ValueTree;
        use proptest::test_runner::TestRunner;

        let kept = identity(&[(
            "id",
            Form::Range {
                min: Some(10),
                max: Some(19),
            },
        )]);
        let mut runner = TestRunner::deterministic();
        for _ in 0..100 {
            let mut draw = draw().new_tree(&mut runner).unwrap().current();
            draw.narrow = true;
            let narrowed = candidate(&draw, std::slice::from_ref(&kept));
            assert!(narrowed.within(&kept), "{draw:?}: {narrowed:?}");
        }
    }

    proptest! {
        /// Every family's packets nest, and each decodes some message.
        #[test]
        fn families_nest(family in family()) {
            let identities = &family.identities;
            for (k, a) in identities.iter().enumerate() {
                for b in &identities[k + 1..] {
                    prop_assert!(a.nests_with(b), "{a:?} and {b:?}");
                }
            }
            prop_assert!(family.regions.iter().all(|region| !region.is_empty()));
        }
    }

    /// Sets of packets not kept nested reach validation's every outcome on
    /// `id` and `sub`: a later packet more specific than an earlier one and
    /// the reverse, the same identity twice (two catch-alls among them), the
    /// same values spelled two ways, keys each other hasn't, sets that
    /// cross, each narrower on a key of its own, one with more keys and the
    /// other with narrower values, a packet clashing with two or more; a
    /// quarter to four in five of the sets are refused, the rest accepted.
    /// The conflicts are exactly the pairs that clash.
    #[test]
    fn validation_cases_reach_every_clash() {
        use proptest::strategy::ValueTree;
        use proptest::test_runner::TestRunner;

        let form = |form: &Form| match form {
            Form::Is(_) => "is",
            Form::In(_) => "in",
            Form::Ne(_) => "ne",
            Form::Range { .. } => "range",
        };
        let mut runner = TestRunner::deterministic();
        let strategy = unnested_case();
        let mut found: BTreeMap<String, usize> = BTreeMap::new();
        let mut note = |label: String| *found.entry(label).or_default() += 1;
        let (mut refusals, cases) = (0, 3000);
        for _ in 0..cases {
            let (identities, case) = strategy.new_tree(&mut runner).unwrap().current();
            let refused = case.conflicts.iter().any(|earlier| !earlier.is_empty());
            if refused {
                refusals += 1;
            }
            if case.conflicts.iter().any(|earlier| earlier.len() >= 2) {
                note("clashing with two or more earlier".to_string());
            }
            for later in 0..identities.len() {
                for earlier in 0..later {
                    let (a, b) = (&identities[earlier], &identities[later]);
                    let clash = !a.nests_with(b);
                    assert_eq!(clash, case.conflicts[later].contains(&earlier));
                    if !a.meets(b) {
                        continue;
                    }
                    let mut labels = Vec::new();
                    if b.more_specific(a) {
                        labels.push("later more specific".to_string());
                    } else if a.more_specific(b) {
                        labels.push("earlier more specific".to_string());
                    } else if a == b && a.keys.is_empty() {
                        labels.push("identical catch-alls".to_string());
                    } else if a == b {
                        labels.push("identical".to_string());
                    } else if a.within(b) && b.within(a) {
                        labels.push("the same values spelled two ways".to_string());
                    } else {
                        let ours: BTreeSet<&&str> = a.keys.keys().collect();
                        let theirs: BTreeSet<&&str> = b.keys.keys().collect();
                        if !ours.is_subset(&theirs) && !theirs.is_subset(&ours) {
                            labels.push("keys apart".to_string());
                        }
                        for (key, mine) in &a.keys {
                            let Some(other) = b.keys.get(key) else {
                                continue;
                            };
                            let (x, y) = (mine.values(), other.values());
                            if !x.is_subset(&y) && !y.is_subset(&x) {
                                let mut forms = [form(mine), form(other)];
                                forms.sort_unstable();
                                labels.push(format!("crossing {}/{}", forms[0], forms[1]));
                                labels.push(format!("crossing on {key}"));
                            }
                        }
                        if labels.is_empty() && ours == theirs {
                            labels.push("each narrower on a key of its own".to_string());
                        } else if labels.is_empty() {
                            labels.push("more keys, narrower values on the other".to_string());
                        }
                    }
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
            "crossing in/range",
            "crossing on id",
            "crossing on sub",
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
