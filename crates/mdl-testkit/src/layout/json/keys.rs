//! JSON packets told apart by identify keys of every shape a JSON family
//! can have (IR 2.6, `spec/decoding.md` §4), as `layout/keys.rs` reads §4:
//! JSON Pointers, `/kind` always and now and then `/hdr/sub`, `/ids/1`,
//! `/a~1b` or `/~0k`, which compare exactly (the text `"5"` isn't 5), and
//! a metadata key `lane` beside them, which compares by value. A key's
//! sets may name integers and text alike. A pointer that finds nothing it
//! can read (nothing, a fraction, a bool, `null`, an array, an object, or
//! a number past −2^63 to 2^64 − 1) matches nothing, as metadata a link
//! leaves out does, so a more specific packet gives way to a less
//! specific one.
//!
//! Each packet's body is one [`json_telemetry`](super::json_telemetry)'s
//! packets have. Now and then a packet has a field at one of its keys'
//! pointers, which reads the key's value too: that's how a request gives
//! a value to a key that matches several (`spec/encoding.md` §9.3).

use std::collections::BTreeSet;

use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;
use proptest::sample::{Index, select, subsequence};
use serde_json::json;

use super::doc::{self, Doc, Spell};
use super::{
    Fill, JsonDraft, JsonEntry, JsonNode, JsonSet, JsonTime, TEXT, UNREADABLE, alias, assemble,
    document, draft, encoded_with, engineering_values, event_time_of, filler, index_of, json_time,
    lay_out, nest, packet_spec, placed, record, samples,
};
use crate::layout::keys::{
    Cell, Domain, EXACT, Family, Identity, Key, Reads, Set, Unnested, Val, conflicts, draw, framed,
    identify_json, meta_int, unnested, value_in,
};
use crate::layout::time::{TimeFields, TimeSource, time_fields};
use crate::layout::{
    Damage, Encoding, Failure, FieldSpec, Form, Kind, Meaning, Message, Meta, Problem, Raw,
    Refusal, Route, Telemetry, Validation,
};

/// The keys a JSON family may have beside `/kind`, up to three of them.
const OTHER_KEYS: [Key; 5] = [Key::Sub, Key::Slot, Key::Slash, Key::Tilde, Key::Lane];

/// A JSON family's keys: a pointer compares exactly, metadata by value,
/// and either reads integers from −2^63 to 2^64 − 1 and text (§4).
fn keys_of(plan: &[Key]) -> Vec<(Key, Domain)> {
    plan.iter()
        .map(|key| {
            let reads = if key.metadata() {
                Reads::Metadata
            } else {
                Reads::Pointer
            };
            let domain = Domain::Either {
                min: i128::from(i64::MIN),
                max: i128::from(u64::MAX),
                reads,
            };
            (*key, domain)
        })
        .collect()
}

/// The values a key's sets are drawn from: integers around zero, at 64
/// bits' ends and either side of 2^53, which a pointer's sets name only
/// as a range's bounds; and text, among it at a pointer an integer's
/// decimal text, which isn't that integer there, and for metadata text no
/// integer is, as metadata reads an integer's text as the integer.
fn anchors(key: Key) -> Vec<Val> {
    const MIN: i128 = i64::MIN as i128;
    const MAX: i128 = u64::MAX as i128;
    let (ints, texts): (&[i128], &[&str]) = match key {
        Key::Kind => (
            &[MIN, -1, 0, 1, 5, 7, EXACT, EXACT + 1, MAX],
            &["5", "7", "A", "HK"],
        ),
        Key::Lane => (
            &[MIN, -1, 0, 1, 7, 100, EXACT, EXACT + 1, MAX],
            &["HK", "05", "abc"],
        ),
        Key::Sub => (&[-1, 0, 1, 2, 3, 100], &["1", "x"]),
        Key::Slot => (&[0, 1, 10, 255, 1 << 32], &["10"]),
        Key::Slash | Key::Tilde => (&[1, 2], &["a", "b", ""]),
        // A JSON family has no header fields, nor a `tag`.
        Key::Id | Key::K | Key::Tag => (&[], &[]),
    };
    ints.iter()
        .map(|n| Val::Int(*n))
        .chain(texts.iter().map(|text| Val::Text(text.to_string())))
        .collect()
}

/// One to four packets' identities on `/kind` and up to three other keys,
/// nested as validation requires, now and then with a catch-all, each of
/// them some message's packet.
fn family() -> BoxedStrategy<Family> {
    subsequence(OTHER_KEYS.to_vec(), 0..=3)
        .prop_flat_map(|others| {
            let plan: Vec<Key> = std::iter::once(Key::Kind).chain(others).collect();
            let draws = vec(draw(&keys_of(&plan), anchors), 2..=10);
            (Just(plan), draws, option::weighted(0.25, any::<Index>()))
        })
        .prop_map(|(plan, draws, catch_all)| Family::build(keys_of(&plan), &draws, catch_all))
        .prop_filter("a packet to decode", |family| !family.identities.is_empty())
        .boxed()
}

/// Two to six packets on `/kind` and up to three other keys, as
/// [`family`] draws them, kept whether they nest or not, in a bundle of
/// their own: each packet with no entries, its `identify` its keys alone,
/// and for each the earlier packets it can't be told apart from.
pub(super) fn validation() -> BoxedStrategy<Validation> {
    unnested_case()
        .prop_map(|(_, _, validation)| validation)
        .boxed()
}

/// A [`validation`] case, with its keys and its packets' identities.
fn unnested_case() -> BoxedStrategy<Unnested> {
    subsequence(OTHER_KEYS.to_vec(), 0..=3)
        .prop_flat_map(|others| {
            let plan: Vec<Key> = std::iter::once(Key::Kind).chain(others).collect();
            let draws = vec(draw(&keys_of(&plan), anchors), 2..=4);
            let again = option::weighted(0.2, (any::<Index>(), any::<Index>()));
            (
                Just(plan),
                draws,
                again,
                option::weighted(0.15, any::<Index>()),
            )
        })
        .prop_map(|(plan, draws, again, catch_all)| {
            let keys = keys_of(&plan);
            let identities = unnested(&keys, &draws, again, catch_all);
            let conflicts = conflicts(&keys, &identities);
            let names: Vec<String> = (0..identities.len()).map(|k| format!("P{k}")).collect();
            let packets: Vec<serde_json::Value> = identities
                .iter()
                .zip(&names)
                .map(|(identity, name)| {
                    let mut packet = json!({ "name": name, "entries": [] });
                    if !identity.is_empty() {
                        packet["identify"] = identify_json(identity);
                    }
                    packet
                })
                .collect();
            let sets = json!([{ "name": "fam_v1", "family": "fam", "packets": packets }]);
            let mut family = json!({
                "name": "fam",
                "encoding": "json",
                "alias": { "kind": "fixed", "value": "A1" }
            });
            let metadata: Vec<&str> = keys
                .iter()
                .filter(|(key, _)| key.metadata())
                .map(|(key, _)| key.name())
                .collect();
            if !metadata.is_empty() {
                family["metadata"] = json!(metadata);
            }
            let bundle = json!({
                "mdl_version": crate::version_for(&sets),
                "catalog": {},
                "families": [family],
                "sets": sets
            });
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

/// A pointer key's reference tokens, RFC 6901's escapes undone.
fn tokens(key: Key) -> Vec<String> {
    let tokens: &[&str] = match key {
        Key::Kind => &["kind"],
        Key::Sub => &["hdr", "sub"],
        Key::Slot => &["ids", "1"],
        Key::Slash => &["a/b"],
        Key::Tilde => &["~k"],
        Key::Id | Key::K | Key::Lane | Key::Tag => &[],
    };
    tokens.iter().map(|token| token.to_string()).collect()
}

/// The name of a field at a key's pointer.
fn field_name(key: Key) -> &'static str {
    match key {
        Key::Kind => "kind",
        Key::Sub => "sub",
        Key::Slot => "slot",
        Key::Slash => "slash",
        Key::Tilde => "tilde",
        Key::Id | Key::K | Key::Lane | Key::Tag => "",
    }
}

/// A field at a key's pointer, of a type that reads some of the values
/// the packet's messages hold there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reader {
    Int,
    Uint,
    Text,
}

const READERS: [Reader; 3] = [Reader::Int, Reader::Uint, Reader::Text];

impl Reader {
    /// The integers it reads.
    fn range(self) -> Option<(i128, i128)> {
        match self {
            Reader::Int => Some((i128::from(i64::MIN), i128::from(i64::MAX))),
            Reader::Uint => Some((0, i128::from(u64::MAX))),
            Reader::Text => None,
        }
    }

    /// Whether it reads some of a cell's values.
    fn reads(self, cell: &Cell) -> bool {
        match (self.range(), cell) {
            (Some((low, high)), Cell::Ints { first, last }) => *first <= high && *last >= low,
            (None, Cell::Text(_) | Cell::Spare(_)) => true,
            _ => false,
        }
    }

    /// The values of a cell it reads, and a value among them.
    fn value_in(self, cell: &Cell) -> BoxedStrategy<Option<Val>> {
        match (self.range(), cell) {
            (Some((low, high)), Cell::Ints { first, last }) => value_in(&Cell::Ints {
                first: (*first).max(low),
                last: (*last).min(high),
            }),
            _ => value_in(cell),
        }
    }

    fn raw(self, value: &Val) -> Option<Raw> {
        match (self, value) {
            (Reader::Int, Val::Int(n)) => i64::try_from(*n).ok().map(Raw::Int),
            (Reader::Uint, Val::Int(n)) => u64::try_from(*n).ok().map(Raw::Uint),
            (Reader::Text, Val::Text(text)) => Some(Raw::Str(text.clone())),
            _ => None,
        }
    }

    fn field(self, mapped: bool) -> FieldSpec {
        let (kind, meaning) = match self {
            Reader::Int => (Kind::Int(64, Form::TwosComplement), Meaning::I64),
            Reader::Uint => (Kind::Uint(64), Meaning::U64),
            Reader::Text => (TEXT, Meaning::Str),
        };
        FieldSpec {
            kind,
            meaning,
            invalid: Vec::new(),
            flip: false,
            mapped,
            length_meaning: Box::new(Meaning::U64),
            mark: None,
            length_mark: None,
        }
    }
}

/// Whether a packet has a field at a key's pointer, of which type, and
/// whether it maps to a param.
type Choice = (bool, Index, bool);

/// A field a packet has at a key's pointer: the key's place in its
/// family's keys, the field's type, and whether it maps to a param.
#[derive(Debug, Clone, Copy)]
struct Field {
    at: usize,
    reader: Reader,
    mapped: bool,
}

/// The fields packet `k` has at its keys' pointers, as `choices` asks for
/// them, each kept where some message the packet decodes holds a value it
/// reads there; and those messages' cells.
fn readers(family: &Family, k: usize, choices: &[Choice]) -> (Vec<Field>, Vec<Vec<usize>>) {
    let identity = &family.identities[k];
    let mut region = family.regions[k].clone();
    let mut kept = Vec::new();
    for (at, ((key, _), (wanted, pick, mapped))) in family.keys.iter().zip(choices).enumerate() {
        if !wanted || !key.pointer() || !identity.contains_key(key) {
            continue;
        }
        let fit: Vec<Reader> = READERS
            .into_iter()
            .filter(|reader| {
                region
                    .iter()
                    .any(|cells| reader.reads(&family.cells[at][cells[at]]))
            })
            .collect();
        if fit.is_empty() {
            continue;
        }
        let reader = fit[pick.index(fit.len())];
        region.retain(|cells| reader.reads(&family.cells[at][cells[at]]));
        kept.push(Field {
            at,
            reader,
            mapped: *mapped,
        });
    }
    (kept, region)
}

/// Encoding refuses a packet with a set at a pointer no field is at: a
/// request gives a pointer's value only through its field (§9.3).
const SET_AT_POINTER: Refusal = Refusal {
    code: "missing_value",
    section: "encoding.md §9.3",
    why: "Its packet's identify key at a pointer matches a set of values, and no field is at \
          the pointer to give one.",
};

/// A value as a document holds it.
fn value_doc(value: &Val) -> Doc {
    match value {
        Val::Int(n) => Doc::Int(*n),
        Val::Text(text) => Doc::Str(text.clone()),
    }
}

/// What a message holds at `tokens` where a pointer there reads nothing
/// (§4): nothing at all; on the way, a member that isn't a container, or
/// a container without the pointer's next token; or at the pointer a
/// fraction, a bool, `null`, an array, an object, or a number past −2^63
/// to 2^64 − 1.
fn unreadable(tokens: &[String], spell: &mut Spell) -> Option<(String, Doc)> {
    let (first, rest) = tokens.split_first()?;
    let way = if rest.is_empty() {
        [0, 3][spell.pick(2)]
    } else {
        spell.pick(4)
    };
    match way {
        0 => None,
        1 => {
            let scalar = [Doc::Int(5), Doc::Str("x".into()), Doc::Bool(false)];
            Some((first.clone(), scalar[spell.pick(scalar.len())].clone()))
        }
        2 => {
            let container = match rest.first().and_then(|token| index_of(token)) {
                Some(index) if spell.pick(2) == 0 => {
                    Doc::Array((0..index).map(|_| filler(spell)).collect())
                }
                _ => Doc::Object(Vec::new()),
            };
            Some((first.clone(), container))
        }
        _ => {
            let at = spell.pick(UNREADABLE.len() + 1);
            let value = match UNREADABLE.get(at) {
                Some(unusable) => unusable.value()?,
                None => Doc::Literal("-9223372036854775809".into()),
            };
            nest(tokens, value, spell)
        }
    }
}

/// What a message of a packet holds for its keys before it's written:
/// the values, one per key in its family's order, `None` where it holds
/// nothing a key reads; whether its link gives an integer as text; and
/// its draft.
#[derive(Debug, Clone)]
struct Held {
    values: Vec<Option<Val>>,
    as_text: bool,
    draft: JsonDraft,
}

/// Packet `k`'s message holding `held`: decoded as packet `k` where
/// `identity` says how it's encoded, or unheld, matching no packet.
fn pack(
    set: &JsonSet,
    family: &Family,
    k: usize,
    fields: &[Field],
    held: Held,
    identity: Option<&Identity>,
) -> Message {
    let packet = &set.packets[k];
    let mut draft = held.draft;
    let first_field = packet.entries.len().saturating_sub(fields.len());
    // Where the packet decodes the message, a field at a key's pointer
    // holds the key's value; otherwise the key's value is written as any
    // other key's is.
    let mut by_field = BTreeSet::new();
    for (place, field) in fields.iter().enumerate() {
        let raw = identity
            .and_then(|_| held.values[field.at].as_ref())
            .and_then(|value| field.reader.raw(value));
        let fill = match raw {
            Some(raw) => {
                by_field.insert(field.at);
                Fill::Scalar(raw)
            }
            None => Fill::Skipped(None),
        };
        if let Some(slot) = draft.fills.get_mut(first_field + place) {
            *slot = fill;
        }
    }
    let mut spell = Spell::new(draft.seed);
    let mut document = document(set, packet, &draft, &mut spell);
    let mut metadata = Vec::new();
    for (at, ((key, _), value)) in family.keys.iter().zip(&held.values).enumerate() {
        if key.metadata() {
            match value {
                Some(Val::Int(n)) => {
                    metadata.push((key.name().to_string(), meta_int(*n, held.as_text)))
                }
                Some(Val::Text(text)) => {
                    metadata.push((key.name().to_string(), Meta::Text(text.clone())));
                }
                None => {}
            }
            continue;
        }
        if by_field.contains(&at) {
            continue;
        }
        let tokens = tokens(*key);
        let member = match value {
            Some(value) => nest(&tokens, value_doc(value), &mut spell),
            None => unreadable(&tokens, &mut spell),
        };
        if let (Some(member), Doc::Object(members)) = (member, &mut document) {
            let place = spell.pick(members.len() + 1);
            members.insert(place, member);
        }
    }
    let payload = doc::write(&document, &mut spell).into_bytes();
    let (damage, encoded) = match identity {
        Some(identity) => {
            // Encoding writes a key of one value at its pointer, and a
            // field there the value given it (§9.3).
            let fielded = |key: &Key| fields.iter().any(|field| family.keys[field.at].0 == *key);
            let keyed: Vec<(Vec<String>, Doc)> = identity
                .iter()
                .filter(|(key, _)| key.pointer() && !fielded(key))
                .filter_map(|(key, set)| match set {
                    Set::Is(value) => Some((tokens(*key), value_doc(value))),
                    _ => None,
                })
                .collect();
            let unfielded = identity
                .iter()
                .any(|(key, set)| key.pointer() && !fielded(key) && !matches!(set, Set::Is(_)));
            let mut encoded = encoded_with(set, packet, &draft, keyed);
            if let Some(encoded) = encoded.as_mut() {
                match framed(identity) {
                    Err(refused) => encoded.refused = Some(refused),
                    Ok(_) if unfielded => encoded.refused = Some(SET_AT_POINTER),
                    Ok(framed) => encoded.metadata = framed,
                }
            }
            (None, encoded)
        }
        None => {
            let damage = Damage {
                routes: vec![Route::Unheld],
                planted: "keys holding values no packet matches".to_string(),
                failure: Failure {
                    path: String::new(),
                    problem: Problem::NoPacket,
                },
            };
            (Some(damage), None)
        }
    };
    Message {
        packet: packet.name.clone(),
        payload,
        record: record(set, packet, &draft),
        samples: samples(packet, &draft),
        engineering: engineering_values(set, packet, &draft),
        received: draft.received,
        event_time: event_time_of(set, packet, &draft),
        booted: None,
        encoding: Encoding::Json,
        metadata,
        damage,
        encoded,
    }
}

/// A message of packet `k` holding the values of one of `combinations`:
/// its fields' keys' values those they read.
fn message(
    set: &JsonSet,
    family: &Family,
    k: usize,
    fields: &[Field],
    combinations: Vec<Vec<usize>>,
    identity: Option<Identity>,
) -> BoxedStrategy<Message> {
    let readers: Vec<Option<Reader>> = (0..family.keys.len())
        .map(|at| {
            fields
                .iter()
                .find(|field| field.at == at)
                .map(|field| field.reader)
                .filter(|_| identity.is_some())
        })
        .collect();
    let cells = family.cells.clone();
    let values = select(combinations).prop_flat_map(move |combination| {
        let values: Vec<BoxedStrategy<Option<Val>>> = combination
            .iter()
            .zip(&cells)
            .zip(&readers)
            .map(|((at, cells), reader)| match reader {
                Some(reader) => reader.value_in(&cells[*at]),
                None => value_in(&cells[*at]),
            })
            .collect();
        values
    });
    let (set, family, fields) = (set.clone(), family.clone(), fields.to_vec());
    (values, proptest::bool::weighted(0.3), draft(&set, k))
        .prop_map(move |(values, as_text, draft)| {
            let held = Held {
                values,
                as_text,
                draft,
            };
            pack(&set, &family, k, &fields, held, identity.as_ref())
        })
        .boxed()
}

/// A time source a set of keyed packets may have: any but boot time,
/// whose correlation packet `json.rs` keys by its own `kind`.
fn keyed_time() -> BoxedStrategy<JsonTime> {
    json_time()
        .prop_filter("no correlation packet", |time| {
            !matches!(time, JsonTime::Fields(TimeSource::Boot { .. }))
        })
        .boxed()
}

/// Layouts of JSON packets told apart by identify keys of every shape
/// ([`family`]), with one to three messages for each, holding values only
/// it matches, a cell's edges often; a key a message holds nothing
/// readable for gives way to a less specific packet, which decodes it.
/// With `damaged`, some messages hold values no packet matches
/// (`no_packet`).
pub(super) fn case(damaged: bool) -> BoxedStrategy<Telemetry> {
    (alias(), keyed_time(), family())
        .prop_flat_map(|(alias, time, family)| {
            let packets = family.identities.len();
            let fields = match &time {
                JsonTime::Fields(source) => time_fields(source),
                JsonTime::Iso8601 => Just(TimeFields::default()).boxed(),
            };
            let choice = (
                proptest::bool::weighted(0.5),
                any::<Index>(),
                proptest::bool::weighted(0.5),
            );
            let choices = vec(vec(choice, family.keys.len()), packets);
            (
                Just(alias),
                Just(time),
                Just(family),
                vec(packet_spec(fields), packets),
                choices,
            )
        })
        .prop_flat_map(move |(alias, time, family, specs, choices)| {
            // Its keys are this module's: its fields at their pointers
            // come after its own entries.
            let mut set = lay_out("", alias, time, None, false, specs, None);
            set.keys_elsewhere = true;
            let mut packed = Vec::new();
            for (k, (packet, choices)) in set.packets.iter_mut().zip(&choices).enumerate() {
                let (fields, region) = readers(&family, k, choices);
                packet.keys.clear();
                packet.kind_field = false;
                let params = format!("j{k}");
                for field in &fields {
                    let key = family.keys[field.at].0;
                    let name = field_name(key);
                    let spec = field.reader.field(field.mapped);
                    packet.entries.push(JsonEntry {
                        name: name.to_string(),
                        tokens: tokens(key),
                        optional: false,
                        when: None,
                        node: JsonNode::Field(placed(name, spec, &params)),
                    });
                }
                packed.push((fields, region));
            }
            let messages: Vec<BoxedStrategy<Vec<Message>>> = packed
                .into_iter()
                .enumerate()
                .map(|(k, (fields, region))| {
                    let identity = family.identities[k].clone();
                    let held = message(&set, &family, k, &fields, region, Some(identity));
                    let one = if damaged && !family.unheld.is_empty() {
                        let unheld =
                            message(&set, &family, k, &fields, family.unheld.clone(), None);
                        prop_oneof![2 => held, 1 => unheld].boxed()
                    } else {
                        held
                    };
                    vec(one, 1..=3).boxed()
                })
                .collect();
            (Just(set), Just(family), messages)
        })
        .prop_map(|(set, family, messages)| {
            let mut telemetry = assemble(&set, messages.into_iter().flatten().collect());
            for (k, identity) in family.identities.iter().enumerate() {
                if !identity.is_empty() {
                    telemetry.bundle["sets"][0]["packets"][k]["identify"] = family.json(identity);
                }
            }
            if family.keys.iter().any(|(key, _)| key.metadata()) {
                telemetry.bundle["families"][0]["metadata"] = json!(["lane"]);
            }
            let version = crate::version_for(&telemetry.bundle["sets"]);
            telemetry.bundle["mdl_version"] = json!(version);
            telemetry
        })
        .boxed()
}

#[cfg(test)]
mod tests {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    use serde_json::Value;

    use super::*;

    const POINTERS: [Key; 5] = [Key::Kind, Key::Sub, Key::Slot, Key::Slash, Key::Tilde];

    /// What a document holds at a pointer, as a reach test names it.
    fn found_at(document: &Value, pointer: &str) -> &'static str {
        match document.pointer(pointer) {
            None => "nothing",
            Some(Value::Null) => "null",
            Some(Value::Bool(_)) => "bool",
            Some(Value::Array(_)) => "array",
            Some(Value::Object(_)) => "object",
            Some(Value::String(text)) if text.parse::<i128>().is_ok() => "integer text",
            Some(Value::String(_)) => "text",
            Some(Value::Number(number)) => {
                let integer = number
                    .as_i64()
                    .map(i128::from)
                    .or(number.as_u64().map(i128::from));
                match (integer, number.as_f64()) {
                    (Some(n), _) if n.abs() > EXACT => "integer past 2^53",
                    (Some(_), _) => "integer",
                    (None, Some(x)) if x.fract() != 0.0 => "fraction",
                    // Only an integer within ±2^53 is written with an
                    // exponent or a fraction of zeros; wider ones in
                    // digits, which read as one.
                    (None, Some(x)) if x.abs() <= EXACT as f64 => "integer spelled otherwise",
                    _ => "number past 64 bits",
                }
            }
        }
    }

    /// Where a pointer reads nothing, the document holds nothing a key
    /// reads there: no string, and no integer from −2^63 to 2^64 − 1.
    #[test]
    fn an_unreadable_pointer_reads_nothing() {
        for key in POINTERS {
            let tokens = tokens(key);
            let mut ways = BTreeSet::new();
            for seed in 0..300 {
                let mut spell = Spell::new(seed);
                let members: Vec<(String, Doc)> =
                    unreadable(&tokens, &mut spell).into_iter().collect();
                let document: Value =
                    serde_json::from_str(&doc::canonical(&Doc::Object(members))).unwrap();
                ways.insert(found_at(&document, key.name()));
                // Nothing at a nested pointer: nothing on the way, a
                // scalar there, or a container without the next token.
                if tokens.len() > 1 && document.pointer(key.name()).is_none() {
                    ways.insert(match document.get(&tokens[0]) {
                        None => "nothing on the way",
                        Some(Value::Array(_) | Value::Object(_)) => "a container without the token",
                        Some(_) => "a scalar on the way",
                    });
                }
            }
            for readable in ["text", "integer text", "integer", "integer past 2^53"] {
                assert!(
                    !ways.contains(readable),
                    "{key:?} reads {readable}: {ways:?}"
                );
            }
            for way in [
                "nothing",
                "null",
                "bool",
                "array",
                "object",
                "fraction",
                "number past 64 bits",
            ] {
                assert!(ways.contains(way), "{key:?} never holds {way}: {ways:?}");
            }
            if tokens.len() > 1 {
                for way in [
                    "nothing on the way",
                    "a scalar on the way",
                    "a container without the token",
                ] {
                    assert!(ways.contains(way), "{key:?} never holds {way}: {ways:?}");
                }
            }
        }
    }

    /// The families drawn reach every key's every kind of set, sets of
    /// integers and text, integers past 2^53 as a range's bounds, nesting,
    /// and a more specific packet giving way where a key reads nothing.
    #[test]
    fn keyed_json_families_reach_every_case() {
        let mut runner = TestRunner::deterministic();
        let strategy = family();
        let mut found = BTreeSet::new();
        for _ in 0..400 {
            let family = strategy.new_tree(&mut runner).unwrap().current();
            if !family.unheld.is_empty() {
                found.insert("values no packet matches".to_string());
            }
            for (k, identity) in family.identities.iter().enumerate() {
                if identity.is_empty() {
                    found.insert("catch-all".to_string());
                }
                for (key, set) in identity {
                    let name = key.name();
                    let form = match set {
                        Set::Is(_) => "is",
                        Set::In(_) => "in",
                        Set::Ne(_) => "ne",
                        Set::Range { .. } => "range",
                    };
                    found.insert(format!("{name} {form}"));
                    match set {
                        Set::Is(Val::Text(_)) => {
                            found.insert(format!("{name} is text"));
                        }
                        Set::In(values)
                            if values.iter().any(|value| matches!(value, Val::Int(_)))
                                && values.iter().any(|value| matches!(value, Val::Text(_))) =>
                        {
                            found.insert(format!("{name} in of integers and text"));
                        }
                        Set::Ne(Val::Text(_)) => {
                            found.insert(format!("{name} ne of text"));
                        }
                        Set::Range { min, max }
                            if min.iter().chain(max.iter()).any(|n| n.abs() > EXACT) =>
                        {
                            found.insert(format!("{name} range past 2^53"));
                        }
                        _ => {}
                    }
                }
                let below = (0..family.identities.len())
                    .filter(|j| family.above[k][*j])
                    .count();
                if below >= 2 {
                    found.insert("nested two deep".to_string());
                }
                for combination in &family.regions[k] {
                    for (at, (key, _)) in family.keys.iter().enumerate() {
                        let cell = &family.cells[at][combination[at]];
                        if matches!(cell, Cell::Spare(_))
                            && matches!(identity.get(key), Some(Set::Ne(_)))
                        {
                            found.insert(format!("{} text no set names, held by ne", key.name()));
                        }
                        if *cell != Cell::Absent {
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
                            found.insert(format!(
                                "{} reads nothing, a packet giving way",
                                key.name()
                            ));
                        }
                    }
                }
            }
        }
        let mut wanted: Vec<String> = [
            "values no packet matches",
            "catch-all",
            "nested two deep",
            "/kind is text",
            "/kind in of integers and text",
            "/kind ne of text",
            "/kind range past 2^53",
            "/kind text no set names, held by ne",
            "lane in of integers and text",
            "lane range past 2^53",
            "lane text no set names, held by ne",
        ]
        .iter()
        .map(|want| want.to_string())
        .collect();
        for key in POINTERS.iter().chain([Key::Lane].iter()) {
            for form in ["is", "in", "ne", "range"] {
                wanted.push(format!("{} {form}", key.name()));
            }
            wanted.push(format!("{} reads nothing, a packet giving way", key.name()));
        }
        let missing: Vec<&String> = wanted
            .iter()
            .filter(|want| !found.contains(*want))
            .collect();
        assert!(missing.is_empty(), "never reached: {missing:?}");
    }

    /// The messages drawn hold at each pointer every value a key reads and
    /// every kind that reads nothing, `/ids/1` through an array and an
    /// object; metadata as an integer, its text and other text, or left
    /// out; fields of each type at keys' pointers; and are refused
    /// encoding for a set on metadata, or at a pointer no field is at,
    /// while a set at a pointer a field is at takes the value given it.
    #[test]
    fn keyed_json_messages_reach_every_case() {
        let mut runner = TestRunner::deterministic();
        let strategy = case(true);
        let mut found = BTreeSet::new();
        for _ in 0..300 {
            let telemetry = strategy.new_tree(&mut runner).unwrap().current();
            let packets = telemetry.bundle["sets"][0]["packets"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let mut keyed = BTreeSet::new();
            for packet in &packets {
                if let Some(identify) = packet["identify"].as_object() {
                    keyed.extend(identify.keys().cloned());
                }
                for entry in packet["entries"].as_array().into_iter().flatten() {
                    let pointer = entry["pointer"].as_str().unwrap_or_default();
                    if POINTERS.iter().any(|key| key.name() == pointer) {
                        found.insert(format!("a field of {} at a key", entry["type"]));
                    }
                }
            }
            for message in &telemetry.messages {
                if message.damage.is_some() {
                    found.insert("no packet".to_string());
                }
                match message.encoded.as_ref().map(|encoded| encoded.refused) {
                    Some(Some(refused)) if refused == SET_AT_POINTER => {
                        found.insert("refused, a set at a pointer".to_string());
                    }
                    Some(Some(_)) => {
                        found.insert("refused, a set on metadata".to_string());
                    }
                    Some(None) => {
                        found.insert("encoded".to_string());
                        // A set at a pointer whose packet encodes: a field
                        // there took the value given (§9.3).
                        let set_at_pointer = packets
                            .iter()
                            .find(|packet| packet["name"] == message.packet.as_str())
                            .and_then(|packet| packet["identify"].as_object())
                            .is_some_and(|keys| {
                                keys.iter()
                                    .any(|(key, value)| key.starts_with('/') && value.is_object())
                            });
                        if set_at_pointer {
                            found.insert("a set at a pointer, given by its field".to_string());
                        }
                    }
                    None => {}
                }
                if keyed.contains("lane") {
                    let lane = message.metadata.iter().find(|(name, _)| name == "lane");
                    let kind = match lane {
                        None => "left out",
                        Some((_, Meta::Text(text))) if text.parse::<i128>().is_ok() => {
                            "integer text"
                        }
                        Some((_, Meta::Text(_))) => "text",
                        Some(_) => "integer",
                    };
                    found.insert(format!("lane {kind}"));
                }
                let Ok(document) = serde_json::from_slice::<Value>(&message.payload) else {
                    continue;
                };
                for key in POINTERS {
                    if keyed.contains(key.name()) {
                        found.insert(format!(
                            "{} {}",
                            key.name(),
                            found_at(&document, key.name())
                        ));
                    }
                }
                if keyed.contains("/ids/1") {
                    match document.get("ids") {
                        Some(Value::Array(_)) => found.insert("/ids/1 in an array".to_string()),
                        Some(Value::Object(_)) => found.insert("/ids/1 in an object".to_string()),
                        _ => false,
                    };
                }
            }
        }
        let mut wanted: Vec<String> = [
            "no packet",
            "refused, a set at a pointer",
            "refused, a set on metadata",
            "encoded",
            "a set at a pointer, given by its field",
            "a field of \"int\" at a key",
            "a field of \"uint\" at a key",
            "a field of \"string\" at a key",
            "lane left out",
            "lane integer",
            "lane integer text",
            "lane text",
            "/kind integer",
            "/kind integer past 2^53",
            "/kind integer spelled otherwise",
            "/kind integer text",
            "/kind text",
            "/ids/1 in an array",
            "/ids/1 in an object",
            "/a~1b text",
            "/~0k text",
            "/hdr/sub integer",
        ]
        .iter()
        .map(|want| want.to_string())
        .collect();
        for unread in [
            "nothing",
            "null",
            "bool",
            "array",
            "object",
            "fraction",
            "number past 64 bits",
        ] {
            wanted.push(format!("/kind {unread}"));
        }
        let missing: Vec<&String> = wanted
            .iter()
            .filter(|want| !found.contains(*want))
            .collect();
        assert!(missing.is_empty(), "never reached: {missing:?}");
    }

    /// As the binary keys' validation cases, on JSON Pointer keys and a
    /// metadata key.
    #[test]
    fn validation_cases_reach_every_clash() {
        use std::collections::BTreeMap;

        use crate::layout::keys::relation;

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
            "crossing on Kind, integers and text",
            "crossing on Sub, integers and text",
            "crossing on Lane, integers and text",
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
