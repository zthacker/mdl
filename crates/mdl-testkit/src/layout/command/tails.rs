//! Command packets told apart only by a name that runs to the end of the
//! payload (`spec/encoding.md` §7.2), with requests, refused requests and
//! damaged payloads, worked out from the spec on this crate's own reading.
//!
//! A generated case is a binary family with one set of two to four command
//! packets. Each writes one header (a sync word and an opcode, the same
//! constants in every packet), maybe a value of its command's argument, and
//! then a name of its own as text running to the end: ASCII, UTF-8 or
//! Latin-1, among them the empty name and names that begin with another.
//! The header can't tell the packets apart, so the name, compared whole,
//! must: a payload whose ending is a name's prefix, or a name with more
//! after it, matches no packet.
//!
//! Requests give the value. Refused requests leave it out. Damaged payloads
//! end in a name no packet has: another one, cut short, or with a byte
//! more, compared byte for byte (a cut through a character's UTF-8 bytes
//! leaves bytes no name has); damage that spells another packet's name
//! isn't planted.
//!
//! In [`tail_checksum_commands`] every packet ends in one checksum after
//! its name (IR 2.5), so the name is compared up to it, and damage that
//! leaves a name there is a bad checksum, worked out with this crate's own
//! checksums; damage that leaves a name and its checksum whole isn't
//! planted.

use proptest::prelude::*;
use proptest::sample::{select, subsequence};
use serde_json::{Map, Value, json};

use super::{
    Arg, Commands, Decoded, Encoding, Fault, Garbled, GarbledKind, Given, Refused, RefusedKind,
    Request, Stage,
};
use crate::checksum::{Algorithm, algorithm};
use crate::layout::Raw;

/// How a name is text (`spec/decoding.md` §2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Text {
    Ascii,
    Utf8,
    Latin1,
}

impl Text {
    /// The bytes a name writes; a name holds only characters its encoding
    /// has (`é` is one byte in Latin-1, two in UTF-8, none in ASCII).
    fn bytes(self, name: &str) -> Vec<u8> {
        match self {
            Text::Utf8 => name.as_bytes().to_vec(),
            Text::Ascii | Text::Latin1 => name.chars().map(|c| c as u32 as u8).collect(),
        }
    }
}

/// A case: the header every packet shares, and each packet's name.
#[derive(Debug, Clone)]
struct Tails {
    little: bool,
    text: Text,
    sync: u16,
    opcode: u8,
    /// The value field's size, if the packets write one.
    value_bits: Option<u32>,
    names: Vec<String>,
    /// The checksum every packet ends in after its name, if they do, and
    /// the first bit it covers: the payload's start, or a byte of the
    /// header (a name may be empty, and a checksum covers a byte).
    checksum: Option<(Algorithm, u64)>,
}

impl Tails {
    fn command(index: usize) -> String {
        format!("lab.w{index}")
    }

    /// The header's bytes, and a value's.
    fn header(&self, value: Option<u64>) -> Vec<u8> {
        let mut bytes = self.ordered(u64::from(self.sync), 16);
        bytes.push(self.opcode);
        if let (Some(bits), Some(value)) = (self.value_bits, value) {
            bytes.extend(self.ordered(value, bits));
        }
        bytes
    }

    /// `value` as `bits` bits in the family's byte order.
    fn ordered(&self, value: u64, bits: u32) -> Vec<u8> {
        let bytes = value.to_be_bytes();
        let mut run = bytes[8 - bits as usize / 8..].to_vec();
        if self.little {
            run.reverse();
        }
        run
    }

    fn payload(&self, index: usize, value: Option<u64>) -> Vec<u8> {
        let body = [self.header(value), self.text.bytes(&self.names[index])].concat();
        match self.sum(&body) {
            Some((algorithm, sum)) => [body.clone(), algorithm.stored(sum, self.little)].concat(),
            None => body,
        }
    }

    /// The checksum's value for the bytes before it, if the packets end
    /// in one.
    fn sum(&self, body: &[u8]) -> Option<(&Algorithm, u64)> {
        let (algorithm, from) = self.checksum.as_ref()?;
        let covered = body.get(usize::try_from(*from / 8).ok()?..)?;
        Some((algorithm, algorithm.compute(covered)))
    }

    /// What decoding a damaged payload gives, where packets end in a
    /// checksum: no packet, unless the bytes between the header and the
    /// checksum are a name; then the checksum, verified first, fails or
    /// the payload decodes (`None`).
    fn sealed(&self, value: Option<u64>, payload: &[u8]) -> Option<(&'static str, Option<String>)> {
        let (algorithm, from) = self.checksum.as_ref()?;
        let width = algorithm.bits() as usize / 8;
        let start = self.header(value).len();
        let stop = payload.len().checked_sub(width);
        match stop.and_then(|stop| payload.get(start..stop)) {
            Some(ending) if self.named(ending) => {}
            _ => return Some(("no_packet", None)),
        }
        // A name ends where the header does at the earliest, so the
        // checksum is at or past its earliest start, and verified first.
        let at = stop?;
        let covered = payload.get(usize::try_from(*from / 8).ok()?..at)?;
        let stored = algorithm.read(payload.get(at..)?, self.little);
        let computed = algorithm.compute(covered);
        (!algorithm.accepts(stored, computed)).then(|| ("bad_checksum", Some("crc".to_string())))
    }

    /// Whether some packet's name is these bytes.
    fn named(&self, ending: &[u8]) -> bool {
        self.names
            .iter()
            .any(|name| self.text.bytes(name) == ending)
    }
}

/// Binary command packets told apart only by a name that runs to the end
/// of the payload, with requests, refused requests and damaged payloads.
pub fn tail_commands() -> BoxedStrategy<Commands> {
    commands_of(tails())
}

/// Binary command packets told apart only by a name that runs to the end
/// of the payload but for the checksum after it (IR 2.5), one algorithm in
/// every packet: from the payload's start, or from a byte of the header.
pub fn tail_checksum_commands() -> BoxedStrategy<Commands> {
    (tails(), algorithm(), any::<proptest::sample::Index>())
        .prop_map(|(mut tails, algorithm, from)| {
            let header = tails.header(Some(0)).len();
            let from = 8 * from.index(header) as u64;
            tails.checksum = Some((algorithm, from));
            tails
        })
        .boxed()
        .prop_flat_map(|tails| commands_of(Just(tails).boxed()))
        .boxed()
}

fn commands_of(tails: BoxedStrategy<Tails>) -> BoxedStrategy<Commands> {
    tails
        .prop_flat_map(|tails| {
            let count = tails.names.len();
            let requests = proptest::collection::vec(request(tails.clone()), count..=count * 2);
            let garbled = match tails.checksum {
                Some(_) => proptest::collection::vec(sealed_garbling(tails.clone()), 1..=4).boxed(),
                None => proptest::collection::vec(garbling(tails.clone()), 1..=3).boxed(),
            };
            (Just(tails), requests, garbled)
        })
        .prop_map(|(tails, requests, garbled)| {
            let refused = match tails.value_bits {
                Some(_) => (0..tails.names.len()).map(refused).collect(),
                None => Vec::new(),
            };
            Commands {
                bundle: bundle(&tails),
                family: "lab".to_string(),
                set: "lab_v1".to_string(),
                requests,
                refused,
                garbled: garbled.into_iter().flatten().collect(),
            }
        })
        .boxed()
}

/// Two to four names, distinct, from the empty one, a stem, the stem's
/// first character, and the stem with one and two more pieces after it,
/// so names often begin one another. A name may hold `é` where the text
/// encoding has it.
fn tails() -> BoxedStrategy<Tails> {
    (
        any::<bool>(),
        select(&[Text::Ascii, Text::Utf8, Text::Latin1][..]),
        any::<u16>(),
        any::<u8>(),
        proptest::option::of(select(&[8_u32, 16, 32, 64][..])),
    )
        .prop_flat_map(|(little, text, sync, opcode, value_bits)| {
            let letters: &'static [char] = match text {
                Text::Ascii => &['a', 'r', 't', '_', '9'],
                Text::Utf8 | Text::Latin1 => &['a', 'r', 't', '_', '9', 'é'],
            };
            let piece = proptest::collection::vec(select(letters), 1..=3)
                .prop_map(|chars| chars.into_iter().collect::<String>());
            (
                Just((little, text, sync, opcode, value_bits)),
                piece.clone(),
                piece.clone(),
                piece,
            )
        })
        .prop_flat_map(|(header, stem, more, most)| {
            let first: String = stem.chars().take(1).collect();
            let mut candidates = vec![
                String::new(),
                stem.clone(),
                first,
                format!("{stem}{more}"),
                format!("{stem}{more}{most}"),
            ];
            candidates.dedup();
            candidates.sort();
            candidates.dedup();
            (Just(header), subsequence(candidates, 2..=4).prop_shuffle())
        })
        .prop_map(|((little, text, sync, opcode, value_bits), names)| Tails {
            little,
            text,
            sync,
            opcode,
            value_bits,
            names,
            checksum: None,
        })
        .boxed()
}

fn bundle(tails: &Tails) -> Value {
    let mut commands = Map::new();
    let mut packets = Vec::new();
    for (index, name) in tails.names.iter().enumerate() {
        let mut entries = vec![
            json!({ "kind": "field", "name": "sync", "type": "uint", "size_bits": 16,
                    "value": tails.sync }),
            json!({ "kind": "field", "name": "opcode", "type": "uint", "size_bits": 8,
                    "value": tails.opcode }),
        ];
        let arguments = match tails.value_bits {
            Some(bits) => {
                entries.push(json!({ "kind": "field", "name": "value", "type": "uint",
                                     "size_bits": bits, "argument": "v" }));
                let max = if bits == 64 {
                    json!(u64::MAX.to_string())
                } else {
                    json!((1_u64 << bits) - 1)
                };
                json!([{ "name": "v", "type": "u64", "range": { "max": max } }])
            }
            None => json!([]),
        };
        let mut variable = json!({ "kind": "field", "name": "variable", "type": "string",
                                   "length": { "kind": "remaining" }, "value": name });
        match tails.text {
            Text::Ascii => variable["text"] = json!("ascii"),
            Text::Latin1 => variable["text"] = json!("latin1"),
            // UTF-8 is the default, written by leaving it out.
            Text::Utf8 => {}
        }
        entries.push(variable);
        if let Some((algorithm, from)) = &tails.checksum {
            let mut checksum = json!({ "kind": "checksum", "name": "crc",
                                       "algorithm": algorithm.json() });
            if *from > 0 {
                checksum["from_bits"] = json!(from);
            }
            entries.push(checksum);
        }
        let mut command = Map::new();
        if tails.value_bits.is_some() {
            command.insert("arguments".into(), arguments);
        }
        commands.insert(Tails::command(index), Value::Object(command));
        packets.push(
            json!({ "name": format!("W{index}"), "canonical": Tails::command(index),
                             "entries": entries }),
        );
    }
    let sets = json!([{ "name": "lab_v1", "family": "lab", "commands": packets }]);
    json!({
        "mdl_version": crate::version_for(&sets),
        "catalog": { "commands": commands },
        "families": [{ "name": "lab", "encoding": "binary",
                       "byte_order": if tails.little { "little" } else { "big" },
                       "alias": { "kind": "fixed", "value": "A1" } }],
        "sets": sets
    })
}

/// A value the value field holds, leaning toward its ends.
fn value(bits: u32) -> BoxedStrategy<u64> {
    let max = if bits == 64 {
        u64::MAX
    } else {
        (1 << bits) - 1
    };
    prop_oneof![Just(0), Just(max), 0..=max].boxed()
}

fn request(tails: Tails) -> BoxedStrategy<Request> {
    let count = tails.names.len();
    let value = match tails.value_bits {
        Some(bits) => value(bits).prop_map(Some).boxed(),
        None => Just(None).boxed(),
    };
    (Just(tails), 0..count, value, any::<bool>())
        .prop_map(|(tails, index, value, as_int)| {
            let payload = tails.payload(index, value);
            let mut record = vec![
                ("sync".to_string(), Raw::Uint(u64::from(tails.sync))),
                ("opcode".to_string(), Raw::Uint(u64::from(tails.opcode))),
            ];
            let mut arguments = Vec::new();
            let mut decoded = Vec::new();
            if let Some(value) = value {
                record.push(("value".to_string(), Raw::Uint(value)));
                let given = match i64::try_from(value) {
                    Ok(n) if as_int => Given::Int(n),
                    _ => Given::Uint(value),
                };
                arguments.push(("v".to_string(), given));
                decoded.push(("v".to_string(), Arg::U64(value)));
            }
            record.push(("variable".to_string(), Raw::Str(tails.names[index].clone())));
            let body_length = payload.len()
                - tails
                    .checksum
                    .as_ref()
                    .map_or(0, |(algorithm, _)| algorithm.bits() as usize / 8);
            if let Some((_, sum)) = tails.sum(&payload[..body_length]) {
                record.push(("crc".to_string(), Raw::Uint(sum)));
            }
            Request {
                command: Tails::command(index),
                arguments,
                target: None,
                link: Vec::new(),
                metadata: Vec::new(),
                again: payload.clone(),
                payload,
                record,
                defaulted: Vec::new(),
                decoded: Decoded {
                    arguments: decoded,
                    defaulted: Vec::new(),
                    target: None,
                    link: Vec::new(),
                },
                respelled: None,
            }
        })
        .boxed()
}

/// A request for packet `index` that leaves out its value, which has no
/// default (§2.1).
fn refused(index: usize) -> Refused {
    let at = Some("v".to_string());
    Refused {
        set: "lab_v1".to_string(),
        command: Tails::command(index),
        arguments: Vec::new(),
        target: None,
        link: Vec::new(),
        code: "missing_argument",
        at: at.clone(),
        faults: vec![Fault {
            kind: RefusedKind::Missing,
            code: "missing_argument",
            stage: Stage::Argument(0),
            argument: Some(0),
            at,
        }],
    }
}

/// A packet's payload ending in a name no packet has, which decoding
/// refuses as no packet (§7.2); none when the damage drawn spells another
/// packet's name.
fn garbling(tails: Tails) -> BoxedStrategy<Option<Garbled>> {
    let count = tails.names.len();
    let value = match tails.value_bits {
        Some(bits) => value(bits).prop_map(Some).boxed(),
        None => Just(None).boxed(),
    };
    let kinds = vec![
        GarbledKind::NoPacket,
        GarbledKind::Cut,
        GarbledKind::MoreBytes,
    ];
    (
        Just(tails),
        0..count,
        value,
        select(kinds),
        any::<u8>(),
        any::<usize>(),
    )
        .prop_map(move |(tails, index, value, kind, byte, pick)| {
            let header = tails.header(value);
            let name = tails.text.bytes(&tails.names[index]);
            let (payload, planted) = match kind {
                // Another packet's name with a byte changed in it, or a
                // byte where it's empty.
                GarbledKind::NoPacket => {
                    let mut ending = tails.text.bytes(&tails.names[pick % count]);
                    match ending.len() {
                        0 => ending.push(byte),
                        length => ending[pick % length] ^= byte.max(1),
                    }
                    ([header, ending].concat(), "another name".to_string())
                }
                // Cut anywhere short of the end, into the header too.
                GarbledKind::Cut => {
                    let whole = [header, name].concat();
                    if whole.is_empty() {
                        return None;
                    }
                    let length = pick % whole.len();
                    (whole[..length].to_vec(), format!("cut to {length} bytes"))
                }
                _ => {
                    let mut whole = [header, name].concat();
                    whole.push(byte);
                    (whole, format!("a byte {byte:#04x} more"))
                }
            };
            // What follows the header is the ending the names compare with;
            // a payload too short for the header has none.
            let reaches = payload.len() >= tails.header(value).len();
            if reaches && tails.named(&payload[tails.header(value).len()..]) {
                return None;
            }
            Some(Garbled {
                set: "lab_v1".to_string(),
                payload,
                encoding: Encoding::Binary,
                metadata: Vec::new(),
                code: "no_packet",
                at: None,
                kind,
                planted,
            })
        })
        .boxed()
}

/// A packet's payload damaged, where packets end in a checksum: another
/// name before its checksum, the payload cut short or a byte longer, or
/// the checksum with a bit flipped; none when what decoding gives is a
/// packet decoded.
fn sealed_garbling(tails: Tails) -> BoxedStrategy<Option<Garbled>> {
    let count = tails.names.len();
    let value = match tails.value_bits {
        Some(bits) => value(bits).prop_map(Some).boxed(),
        None => Just(None).boxed(),
    };
    let kinds = vec![
        GarbledKind::NoPacket,
        GarbledKind::Cut,
        GarbledKind::MoreBytes,
        GarbledKind::Checksum,
    ];
    (
        Just(tails),
        0..count,
        value,
        select(kinds),
        any::<u8>(),
        any::<usize>(),
    )
        .prop_map(move |(tails, index, value, kind, byte, pick)| {
            let whole = tails.payload(index, value);
            let (payload, planted) = match kind {
                // Another packet's name with a byte changed in it, or a
                // byte where it's empty, and the checksum it takes.
                GarbledKind::NoPacket => {
                    let mut ending = tails.text.bytes(&tails.names[pick % count]);
                    match ending.len() {
                        0 => ending.push(byte),
                        length => ending[pick % length] ^= byte.max(1),
                    }
                    let body = [tails.header(value), ending].concat();
                    let (algorithm, sum) = tails.sum(&body)?;
                    let stored = algorithm.stored(sum, tails.little);
                    ([body, stored].concat(), "another name".to_string())
                }
                // Cut anywhere short of the end, into the header too.
                GarbledKind::Cut => {
                    let length = pick % whole.len();
                    (whole[..length].to_vec(), format!("cut to {length} bytes"))
                }
                GarbledKind::MoreBytes => {
                    let mut longer = whole;
                    longer.push(byte);
                    (longer, format!("a byte {byte:#04x} more"))
                }
                // The checksum's last byte with its low bit flipped.
                _ => {
                    let mut flipped = whole;
                    let last = flipped.len() - 1;
                    flipped[last] ^= 1;
                    (flipped, "the checksum's last bit flipped".to_string())
                }
            };
            let (code, at) = tails.sealed(value, &payload)?;
            Some(Garbled {
                set: "lab_v1".to_string(),
                payload,
                encoding: Encoding::Binary,
                metadata: Vec::new(),
                code,
                at,
                kind,
                planted,
            })
        })
        .boxed()
}

#[cfg(test)]
mod tests {
    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::TestRunner;

    use super::*;

    /// Names begin one another often, the empty name comes up, and every
    /// damage is planted.
    #[test]
    fn names_begin_one_another_and_every_damage_is_planted() {
        let mut runner = TestRunner::deterministic();
        let strategy = tail_commands();
        let (mut prefixes, mut empty, mut kinds) = (0, 0, std::collections::BTreeSet::new());
        for _ in 0..300 {
            let case = strategy.new_tree(&mut runner).unwrap().current();
            let names: Vec<String> = case.bundle["sets"][0]["commands"]
                .as_array()
                .unwrap()
                .iter()
                .map(|packet| {
                    packet["entries"].as_array().unwrap().last().unwrap()["value"]
                        .as_str()
                        .unwrap()
                        .to_string()
                })
                .collect();
            if names.iter().any(|a| {
                names
                    .iter()
                    .any(|b| a != b && !a.is_empty() && b.starts_with(a.as_str()))
            }) {
                prefixes += 1;
            }
            if names.iter().any(String::is_empty) {
                empty += 1;
            }
            kinds.extend(case.garbled.iter().map(|garbled| garbled.kind));
        }
        assert!(prefixes > 100, "{prefixes}");
        assert!(empty > 50, "{empty}");
        assert_eq!(kinds.len(), 3, "{kinds:?}");
    }

    /// With a checksum after the name, every damage is planted, and both
    /// codes come about: no packet, and the checksum failing under a name.
    #[test]
    fn a_checksum_after_the_name_fails_under_it_and_every_damage_is_planted() {
        let mut runner = TestRunner::deterministic();
        let strategy = tail_checksum_commands();
        let mut kinds = std::collections::BTreeSet::new();
        let (mut unmatched, mut failed, mut covered_from_header) = (0, 0, 0);
        for _ in 0..300 {
            let case = strategy.new_tree(&mut runner).unwrap().current();
            let first = &case.bundle["sets"][0]["commands"][0]["entries"];
            if first
                .as_array()
                .unwrap()
                .last()
                .unwrap()
                .get("from_bits")
                .is_some()
            {
                covered_from_header += 1;
            }
            for garbled in &case.garbled {
                kinds.insert(garbled.kind);
                match garbled.code {
                    "no_packet" => unmatched += 1,
                    "bad_checksum" => failed += 1,
                    code => panic!("{code}"),
                }
            }
        }
        assert_eq!(kinds.len(), 4, "{kinds:?}");
        assert!(unmatched > 100, "{unmatched}");
        assert!(failed > 100, "{failed}");
        assert!(covered_from_header > 50, "{covered_from_header}");
    }
}
