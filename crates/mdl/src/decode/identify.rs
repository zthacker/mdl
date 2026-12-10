//! Identification: which packet of a set a message is.

use std::collections::BTreeMap;
use std::ops::Bound;

use crate::validate::{Domain, KeyId, KeySet, KeyValue, Values};

/// Packets grouped by the keys they read, most keys first. Validation
/// guarantees that the packets one message can match are each more
/// specific than the next (`decoding.md` §4), so a packet with more keys
/// wins over one with fewer, and packets with as many keys but others
/// never match one message: the first group with a match holds the one.
#[derive(Debug, Clone)]
pub(super) struct Index {
    groups: Vec<Group>,
}

#[derive(Debug, Clone)]
struct Group {
    /// In `KeyId` order: metadata, pointers, bits, byte runs, then keys
    /// that need a trial decode, so the costly ones come last.
    keys: Vec<KeyId>,
    /// The packets whose every key matches one value, by those values in
    /// `keys` order. One of them that matches is more specific than any
    /// packet in `sets` that does.
    exact: BTreeMap<Vec<KeyValue>, usize>,
    /// The packets with a set of values for some key (IR 2.6): each key's
    /// set in `keys` order, every packet before those it's more specific
    /// than, so the first that matches is the one.
    sets: Vec<(Vec<KeySet>, usize)>,
}

impl Group {
    /// Could some packet's keys match these values of the first keys?
    fn could_match(&self, prefix: &[KeyValue]) -> bool {
        let exact = self
            .exact
            .range::<[KeyValue], _>((Bound::Included(prefix), Bound::Unbounded))
            .next()
            .is_some_and(|(values, _)| values.starts_with(prefix));
        exact || self.sets.iter().any(|(sets, _)| matches(sets, prefix))
    }
}

/// Whether each value is in the set at its place; sets past the values
/// aren't checked.
fn matches(sets: &[KeySet], values: &[KeyValue]) -> bool {
    sets.iter()
        .zip(values)
        .all(|(set, value)| set.contains(value))
}

impl Index {
    /// `identities[i]` is packet `i`'s keys and the values each matches.
    pub(super) fn new(identities: Vec<BTreeMap<KeyId, KeySet>>) -> Index {
        let mut by_keys: BTreeMap<Vec<KeyId>, Vec<(Vec<KeySet>, usize)>> = BTreeMap::new();
        for (packet, identity) in identities.into_iter().enumerate() {
            let (keys, sets): (Vec<KeyId>, Vec<KeySet>) = identity.into_iter().unzip();
            by_keys.entry(keys).or_default().push((sets, packet));
        }
        let mut groups: Vec<Group> = by_keys
            .into_iter()
            .map(|(keys, packets)| {
                let mut exact = BTreeMap::new();
                let mut sets = Vec::new();
                for (packet_sets, packet) in packets {
                    let values: Option<Vec<KeyValue>> = packet_sets
                        .iter()
                        .map(|set| match set {
                            KeySet::One(value) => Some(value.clone()),
                            _ => None,
                        })
                        .collect();
                    match values {
                        Some(values) => {
                            exact.insert(values, packet);
                        }
                        None => sets.push((packet_sets, packet)),
                    }
                }
                let sets = most_specific_first(&keys, sets);
                Group { keys, exact, sets }
            })
            .collect();
        // Groups with equally many keys never match one message, so their
        // order among themselves doesn't matter.
        groups.sort_by_key(|group| std::cmp::Reverse(group.keys.len()));
        Index { groups }
    }

    /// An index of packets whose every key matches one value: a set's
    /// command packets, told apart by their constants.
    pub(super) fn of_values(identities: Vec<BTreeMap<KeyId, KeyValue>>) -> Index {
        Index::new(
            identities
                .into_iter()
                .map(|keys| {
                    keys.into_iter()
                        .map(|(key, value)| (key, KeySet::One(value)))
                        .collect()
                })
                .collect(),
        )
    }

    /// The packet whose keys all match, trying the most keys first.
    /// `evaluate` gives a key's value in the message, or `None` if it can't
    /// be read. Each key is evaluated at most once, and a group stops
    /// evaluating as soon as no packet in it matches the values read so far.
    pub(super) fn find(
        &self,
        evaluate: &mut dyn FnMut(&KeyId) -> Option<KeyValue>,
    ) -> Option<usize> {
        let mut known: Vec<(&KeyId, Option<KeyValue>)> = Vec::new();
        'groups: for group in &self.groups {
            let mut values = Vec::with_capacity(group.keys.len());
            for key in &group.keys {
                let value = match known.iter().find(|(seen, _)| *seen == key) {
                    Some((_, value)) => value.clone(),
                    None => {
                        let value = evaluate(key);
                        known.push((key, value.clone()));
                        value
                    }
                };
                match value {
                    Some(value) => values.push(value),
                    None => continue 'groups,
                }
                if !group.could_match(&values) {
                    continue 'groups;
                }
            }
            if let Some(&packet) = group.exact.get(&values) {
                return Some(packet);
            }
            let found = group.sets.iter().find(|(sets, _)| matches(sets, &values));
            if let Some((_, packet)) = found {
                return Some(*packet);
            }
        }
        None
    }
}

/// A group's packets with sets, each before every packet it's more
/// specific than: its values for each key within the other's, and not all
/// the same. That's a partial order, so a packet with none of the rest
/// more specific than it can always go next (Kahn's algorithm); among
/// those, the earliest in the set goes first.
fn most_specific_first(
    keys: &[KeyId],
    packets: Vec<(Vec<KeySet>, usize)>,
) -> Vec<(Vec<KeySet>, usize)> {
    let values: Vec<Vec<Values>> = packets
        .iter()
        .map(|(sets, _)| {
            sets.iter()
                .zip(keys)
                .map(|(set, key)| set.values(Domain::of(key)))
                .collect()
        })
        .collect();
    let more_specific =
        |a: &[Values], b: &[Values]| a.iter().zip(b).all(|(a, b)| a.within(b)) && a != b;
    let count = packets.len();
    // above[i]: how many of the packets not yet placed are more specific
    // than packet i.
    let mut above = vec![0_usize; count];
    for a in &values {
        for (j, b) in values.iter().enumerate() {
            if more_specific(a, b) {
                above[j] += 1;
            }
        }
    }
    let mut placed = vec![false; count];
    let mut order = Vec::with_capacity(count);
    while let Some(next) = (0..count).find(|&i| !placed[i] && above[i] == 0) {
        placed[next] = true;
        order.push(next);
        for (j, b) in values.iter().enumerate() {
            if !placed[j] && more_specific(&values[next], b) {
                above[j] -= 1;
            }
        }
    }
    let mut packets: Vec<Option<(Vec<KeySet>, usize)>> = packets.into_iter().map(Some).collect();
    order
        .into_iter()
        .filter_map(|i| packets.get_mut(i).and_then(Option::take))
        .collect()
}
