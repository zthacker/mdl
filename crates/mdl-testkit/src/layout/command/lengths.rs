//! Command packets with a `length` (IR 2.5, `spec/encoding.md` §3.5,
//! `decoding.md` §5.1), worked out on this crate's own reading of the spec.
//!
//! A generated case is a binary layout as [`super::commands`] makes one,
//! each packet with a length of one of three kinds:
//!
//! - `exact`, where every entry before what runs to the end has a static
//!   position and an exact size: the payload is extended with zeros to it,
//!   and decoding reads that many bytes and no more. With what runs to the
//!   end, the length is a payload's size, and a value that leaves the
//!   payload longer or shorter is refused, named by what runs to the end;
//! - `at_least`: a shorter payload extended with zeros to it. With what
//!   runs to the end, the length is at most a payload's size, and a value
//!   that leaves the payload shorter is refused, named by what runs to the
//!   end;
//! - `field`: a field of 5, 8, 11 or 16 bits right after the key holds the
//!   payload's byte length `n` as `(n − add) / multiply`, `multiply` 1, 2
//!   or 4 and `add` from −3 to 7, written before the checksums. A payload
//!   whose size isn't a whole number of `multiply` past `add`, or that the
//!   field can't hold, is refused, named by the field.
//!
//! The first request for each packet is the one its length was chosen for,
//! so every packet has a request that encodes. The others encode, or are
//! refused for their size, at the last stage (§3.5). Each request that
//! encodes also has its payload with bytes after the packet, which decodes
//! as it does, where decoding leaves them unread: after an `exact` length
//! or a length field's, or after the last entry of a packet of an
//! `at_least` length with nothing that runs to the end.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};

use super::bundle::assemble;
use super::faults::{length_garbling, refusal};
use super::packets::{CommandSpec, key, lay_out, linked_spec};
use super::requests::{Parts, outcome, pack, parts, values};
use super::{
    Commands, Counted, Elements, Encoding, Fault, Layout, PacketLength, Placed, Refused,
    RefusedKind, Request, Stage,
};

/// What's drawn for a packet's length before its layout is known.
#[derive(Debug, Clone)]
struct LengthDraft {
    /// 0 for `exact`, 1 for `at_least`, 2 or 3 for `field`.
    kind: u8,
    /// Bytes past the payload an `exact` length has, where nothing runs
    /// to the end.
    slack: usize,
    /// An `at_least` length's bytes, or a length field's `add`, among
    /// those the packet's payloads allow.
    pick: Index,
    bits: u32,
    multiply: u32,
}

fn length_draft() -> BoxedStrategy<LengthDraft> {
    (
        0_u8..4,
        0_usize..=3,
        any::<Index>(),
        select(&[5_u32, 8, 11, 16][..]),
        select(&[1_u32, 2, 4][..]),
    )
        .prop_map(|(kind, slack, pick, bits, multiply)| LengthDraft {
            kind,
            slack,
            pick,
            bits,
            multiply,
        })
        .boxed()
}

/// A binary command layout of one to three packets, each with a `length`,
/// with requests, refused requests and damaged payloads.
pub fn length_commands() -> BoxedStrategy<Commands> {
    (any::<bool>(), any::<bool>())
        .prop_flat_map(|(little, metadata)| {
            let specs = vec((linked_spec(little, false), length_draft()), 1..=3);
            (Just(little), Just(metadata), specs)
        })
        .prop_flat_map(|(little, metadata, specs)| {
            let count = specs.len();
            let apids = vec(0_i64..3, count).prop_map(move |apids| {
                apids
                    .into_iter()
                    .map(|apid| metadata.then_some(apid))
                    .collect::<Vec<_>>()
            });
            (Just(little), Just(metadata), Just(specs), key(count), apids)
        })
        .prop_flat_map(|(little, metadata, specs, (key, values), apids)| {
            // Each packet laid out with a length field of the bits drawn,
            // where it's to have one, and its first request.
            let drafted: Vec<Drafted> = specs
                .into_iter()
                .zip(values.clone())
                .zip(apids)
                .enumerate()
                .map(|(index, (((spec, draft), value), apid))| {
                    let field = draft.kind >= 2;
                    let layout = lay_out(
                        index,
                        spec.clone(),
                        (key.clone(), value.clone()),
                        little,
                        apid,
                        &[],
                        field.then_some(draft.bits),
                    );
                    Drafted {
                        spec,
                        draft,
                        layout,
                        index,
                        value,
                        apid,
                    }
                })
                .collect();
            let firsts: Vec<BoxedStrategy<Parts>> = drafted
                .iter()
                .map(|drafted| parts(&drafted.layout))
                .collect();
            (
                Just(little),
                Just(metadata),
                Just(key),
                Just(values),
                Just(drafted),
                firsts,
            )
        })
        .prop_flat_map(|(little, metadata, key, keys, drafted, firsts)| {
            let layouts: Vec<Layout> = drafted
                .into_iter()
                .zip(&firsts)
                .map(|(drafted, first)| measured(drafted, &key, little, first))
                .collect();
            let requests: Vec<BoxedStrategy<Drawn>> = layouts
                .iter()
                .map(|layout| vec((parts(layout), vec(any::<u8>(), 1..=3)), 0..=2).boxed())
                .collect();
            let first_extra: Vec<BoxedStrategy<Vec<u8>>> = layouts
                .iter()
                .map(|_| vec(any::<u8>(), 1..=3).boxed())
                .collect();
            let refused: Vec<BoxedStrategy<Vec<Refused>>> = layouts
                .iter()
                .map(|layout| vec(refusal(layout.clone()), 1..=3).boxed())
                .collect();
            (
                Just(little),
                Just(metadata),
                Just(keys),
                Just(layouts),
                Just(firsts),
                first_extra,
                requests,
                refused,
            )
        })
        .prop_flat_map(
            |(little, metadata, keys, layouts, firsts, first_extra, drawn, refused)| {
                let mut requests: Vec<Vec<Request>> = Vec::new();
                let mut sized: Vec<Vec<Refused>> = Vec::new();
                let mut garbled = Vec::new();
                for (((layout, first), extra), more) in
                    layouts.iter().zip(firsts).zip(first_extra).zip(drawn)
                {
                    let mut encoded = vec![encodes(layout, first.clone(), &extra)];
                    let mut admitted = vec![first];
                    let mut refusals = Vec::new();
                    for (parts, extra) in more {
                        match sized_refusal(layout, &parts) {
                            Some(refused) => refusals.push(refused),
                            None => {
                                encoded.push(encodes(layout, parts.clone(), &extra));
                                admitted.push(parts);
                            }
                        }
                    }
                    requests.push(encoded);
                    sized.push(refusals);
                    garbled.push(
                        vec(
                            length_garbling(layout.clone(), keys.clone(), admitted),
                            1..=3,
                        )
                        .boxed(),
                    );
                }
                (
                    Just(little),
                    Just(metadata),
                    Just(layouts),
                    Just(requests),
                    Just(refused),
                    Just(sized),
                    garbled,
                )
            },
        )
        .prop_map(
            |(little, metadata, layouts, requests, refused, sized, garbled)| {
                let mut case = assemble(Encoding::Binary, little, metadata, &layouts, requests);
                case.refused = refused.into_iter().flatten().collect();
                case.refused.extend(sized.into_iter().flatten());
                case.garbled = garbled.into_iter().flatten().collect();
                case
            },
        )
        .boxed()
}

/// A packet's requests after its first, each with bytes to put after its
/// payload if it encodes.
type Drawn = Vec<(Parts, Vec<u8>)>;

/// A packet laid out with what it needs for the length drawn for it.
#[derive(Debug, Clone)]
struct Drafted {
    spec: CommandSpec,
    draft: LengthDraft,
    layout: Layout,
    index: usize,
    value: super::Const,
    apid: Option<i64>,
}

/// The packet with its length, chosen so that `first`'s payload has it:
/// `exact` where the entries before what runs to the end (all of them, if
/// nothing does) have one size, else `at_least`, at that payload's size,
/// past it by the slack drawn where nothing runs to the end; `at_least`
/// from 1 byte up to that size, or 4 bytes past it where nothing runs to
/// the end; a length field's `add` one that leaves that size a whole
/// number of `multiply` past it, which the field holds, the field laid
/// out again 16 bits wide where none of 5 to 11 bits does.
fn measured(drafted: Drafted, key: &super::Shape, little: bool, first: &Parts) -> Layout {
    let Drafted {
        spec,
        draft,
        mut layout,
        index,
        value,
        apid,
    } = drafted;
    let rest = runs_to_end(&layout);
    let size = natural(&layout, first);
    match draft.kind {
        0 if one_size(&layout, rest) => {
            let slack = if rest.is_some() { 0 } else { draft.slack };
            layout.length = Some(PacketLength::Exact(size + slack));
        }
        0 | 1 => {
            let most = if rest.is_some() { size } else { size + 4 };
            let bytes = 1 + draft.pick.index(most.max(1));
            layout.length = Some(PacketLength::AtLeast(bytes));
        }
        _ => {
            let mut size = size;
            let mut field = length_field(&layout);
            let held = |field: Option<(usize, u64, u32, bool)>, size: usize| {
                field.map_or_else(Vec::new, |(_, _, bits, _)| adds(size, draft.multiply, bits))
            };
            if held(field, size).is_empty() {
                layout = lay_out(
                    index,
                    spec,
                    (key.clone(), value),
                    little,
                    apid,
                    &[],
                    Some(16),
                );
                size = natural(&layout, first);
                field = length_field(&layout);
            }
            let adds = held(field, size);
            if let (Some((entry, at, bits, field_little)), false) = (field, adds.is_empty()) {
                layout.length = Some(PacketLength::Field {
                    entry,
                    at,
                    bits,
                    little: field_little,
                    multiply: draft.multiply,
                    add: adds[draft.pick.index(adds.len())],
                });
            }
        }
    }
    layout
}

/// The `add`s from −3 to 7 that leave a payload of `size` bytes a whole
/// number of `multiply` past them, which a field of `bits` holds.
fn adds(size: usize, multiply: u32, bits: u32) -> Vec<i64> {
    let most = (1_i64 << bits) - 1;
    (-3_i64..=7)
        .filter(|add| {
            let rest = size as i64 - add;
            rest >= 0 && rest % i64::from(multiply) == 0 && rest / i64::from(multiply) <= most
        })
        .collect()
}

/// The packet's length field: its entry index, first bit, bits and byte
/// order. It comes after the key and any padding, each of one size.
fn length_field(layout: &Layout) -> Option<(usize, u64, u32, bool)> {
    let entry = layout.entries.iter().position(|entry| {
        matches!(
            entry,
            Placed::Field {
                source: super::Source::Packet,
                ..
            }
        )
    })?;
    let at = layout
        .entries
        .iter()
        .take(entry)
        .map(entry_bits)
        .sum::<Option<u64>>()?;
    match &layout.entries[entry] {
        Placed::Field { shape, little, .. } => Some((entry, at, shape.bits()?, *little)),
        _ => None,
    }
}

/// The index of the entry that runs to the end of the packet, if one does.
pub(super) fn runs_to_end(layout: &Layout) -> Option<usize> {
    layout.entries.iter().position(|entry| match entry {
        Placed::Field { shape, .. } => matches!(shape.len(), Some(super::Len::Remaining)),
        Placed::Array { count, .. } => matches!(count, Counted::Remaining),
        Placed::Padding(_) | Placed::Checksum { .. } => false,
    })
}

/// Whether every entry before what runs to the end (every entry, if
/// nothing does) has one size, so each has a static position and the
/// furthest end of each is known: what validation keeps within an `exact`
/// length (`decoding.md` §5.2, `encoding.md` §3.5).
fn one_size(layout: &Layout, rest: Option<usize>) -> bool {
    let before = rest.unwrap_or(layout.entries.len());
    layout
        .entries
        .iter()
        .take(before)
        .all(|entry| entry_bits(entry).is_some())
}

/// An entry's bits, when it has one size: a field of a size or a fixed
/// buffer, padding, a checksum, or an array of a fixed count of elements
/// of one size.
fn entry_bits(entry: &Placed) -> Option<u64> {
    match entry {
        Placed::Field { shape, .. } => shape.bits().map(u64::from),
        Placed::Padding(bits) => Some(*bits),
        Placed::Checksum { algorithm, .. } => Some(u64::from(algorithm.bits())),
        Placed::Array {
            count: Counted::Fixed(count),
            elements,
            ..
        } => {
            let each = match elements {
                Elements::Scalar { shape, .. } => shape.bits().map(u64::from),
                Elements::Records { entries, .. } => {
                    entries.iter().map(entry_bits).sum::<Option<u64>>()
                }
            }?;
            Some(each * u64::from(*count))
        }
        Placed::Array { .. } => None,
    }
}

/// The bytes the request's entries reach, before any length extends them
/// (§4).
pub(super) fn natural(layout: &Layout, parts: &Parts) -> usize {
    let bare = Layout {
        length: None,
        ..layout.clone()
    };
    let values = values(&bare, &parts.given);
    pack(&bare, &values, parts.target.as_ref(), &parts.link)
        .payload
        .len()
}

/// Whether the packet's length takes a payload whose entries reach `size`
/// bytes, as encoding finds once it's laid out (§3.5): a size a length
/// field holds, and one that leaves what runs to the end ending at an
/// `exact` or `at_least` length. Otherwise `bad_length`, and the entry it
/// names.
pub(super) fn admits(layout: &Layout, size: usize) -> Result<(), String> {
    let name = |entry: usize| match layout.entries.get(entry) {
        Some(Placed::Field { name, .. } | Placed::Array { name, .. }) => name.clone(),
        _ => String::new(),
    };
    match &layout.length {
        None => Ok(()),
        Some(PacketLength::Exact(bytes)) => match runs_to_end(layout) {
            Some(rest) if size != *bytes => Err(name(rest)),
            _ => Ok(()),
        },
        Some(PacketLength::AtLeast(bytes)) => match runs_to_end(layout) {
            Some(rest) if size < *bytes => Err(name(rest)),
            _ => Ok(()),
        },
        Some(PacketLength::Field {
            entry,
            bits,
            multiply,
            add,
            ..
        }) => {
            let rest = size as i64 - add;
            let most = (1_i128 << bits) - 1;
            let whole = rest >= 0 && rest % i64::from(*multiply) == 0;
            if whole && i128::from(rest / i64::from(*multiply)) <= most {
                Ok(())
            } else {
                Err(name(*entry))
            }
        }
    }
}

/// The payload extended to an `exact` or `at_least` length, and for a
/// length field, its entry index and the raw value it then holds, written
/// in place (§3.5, §4).
pub(super) fn extend(layout: &Layout, payload: &mut Vec<u8>) -> Option<(usize, u64)> {
    match layout.length.as_ref()? {
        PacketLength::Exact(bytes) | PacketLength::AtLeast(bytes) => {
            if payload.len() < *bytes {
                payload.resize(*bytes, 0);
            }
            None
        }
        PacketLength::Field {
            entry,
            at,
            bits,
            little,
            multiply,
            add,
        } => {
            let rest = (payload.len() as i64 - add).max(0) / i64::from(*multiply);
            let raw = crate::layout::fit(rest as u64, *bits);
            crate::layout::put_bits(payload, *at, *bits, raw, *little);
            Some((*entry, raw))
        }
    }
}

/// What reading a payload's `length` gives (`decoding.md` §5.1): how many
/// of its bytes are the packet, or the code decoding fails with and the
/// entry it names. A length field is read first: a payload that ends
/// before it does is `past_end`, a length below 0 `bad_length`, both named
/// by it; a payload shorter than the length is `too_short`.
pub(super) fn packet_of(
    layout: &Layout,
    payload: &[u8],
) -> Result<usize, (&'static str, Option<String>)> {
    match &layout.length {
        None => Ok(payload.len()),
        Some(PacketLength::Exact(bytes)) if payload.len() >= *bytes => Ok(*bytes),
        Some(PacketLength::AtLeast(bytes)) if payload.len() >= *bytes => Ok(payload.len()),
        Some(PacketLength::Exact(_) | PacketLength::AtLeast(_)) => Err(("too_short", None)),
        Some(PacketLength::Field {
            entry,
            at,
            bits,
            little,
            multiply,
            add,
        }) => {
            let name = match layout.entries.get(*entry) {
                Some(Placed::Field { name, .. }) => Some(name.clone()),
                _ => None,
            };
            if (8 * payload.len() as u64) < at + u64::from(*bits) {
                return Err(("past_end", name));
            }
            let raw = read_bits(payload, *at, *bits, *little);
            let n = i128::from(raw) * i128::from(*multiply) + i128::from(*add);
            if n < 0 {
                return Err(("bad_length", name));
            }
            if n > payload.len() as i128 {
                return Err(("too_short", None));
            }
            Ok(n as usize)
        }
    }
}

/// The `bits` bits at `offset`, as a field reads them (`decoding.md`
/// §2.1): a little-endian value across bytes whole bytes, low byte first;
/// any other most significant bit first.
pub(super) fn read_bits(payload: &[u8], offset: u64, bits: u32, little: bool) -> u64 {
    if little && !crate::layout::inside_one_byte(offset, bits) {
        let first = (offset / 8) as usize;
        return (0..(bits / 8) as usize)
            .map(|k| u64::from(payload[first + k]) << (8 * k))
            .sum();
    }
    (0..bits).fold(0, |value, i| {
        let at = offset + u64::from(i);
        let bit = (payload[(at / 8) as usize] >> (7 - at % 8)) & 1;
        (value << 1) | u64::from(bit)
    })
}

/// A request that encodes, with its payload and bytes `extra` after it
/// where decoding leaves them unread.
fn encodes(layout: &Layout, parts: Parts, extra: &[u8]) -> Request {
    let mut request = outcome(layout, parts, None);
    let unread = match &layout.length {
        Some(PacketLength::AtLeast(_)) => runs_to_end(layout).is_none(),
        Some(_) => true,
        None => false,
    };
    if unread {
        request.longer = Some([request.payload.clone(), extra.to_vec()].concat());
    }
    request
}

/// The request refused for its payload's size (§3.5), if the packet's
/// length doesn't take it: `bad_length`, named by the length field or by
/// what runs to the end, caught once the payload is laid out, after
/// every argument and entry.
fn sized_refusal(layout: &Layout, parts: &Parts) -> Option<Refused> {
    let at = admits(layout, natural(layout, parts)).err()?;
    let fault = Fault {
        kind: RefusedKind::PacketLength,
        code: "bad_length",
        stage: Stage::Packet,
        argument: None,
        at: Some(at.clone()),
    };
    Some(Refused {
        set: "fam_v1".into(),
        command: layout.command.clone(),
        arguments: parts.named.clone(),
        target: parts.target.clone(),
        link: parts.link.clone(),
        code: "bad_length",
        at: Some(at),
        faults: vec![fault],
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{adds, read_bits};
    use crate::layout::{fit, put_bits};

    proptest! {
        /// A field's bits read back as written, in either byte order, at
        /// any position and size the layouts give a length field.
        #[test]
        fn bits_read_back_as_written(
            value in any::<u64>(),
            bits in prop_oneof![1_u32..=16, Just(24_u32), Just(32_u32)],
            offset in 0_u64..=17,
            little in any::<bool>(),
        ) {
            // A little-endian value across bytes is whole bytes on a byte.
            let offset = if little && (offset % 8 + u64::from(bits) > 8) {
                offset / 8 * 8
            } else {
                offset
            };
            let bits = if little && (offset % 8 + u64::from(bits) > 8) {
                bits.div_ceil(8) * 8
            } else {
                bits
            };
            let value = fit(value, bits);
            let mut payload = vec![0xa5_u8; 8];
            put_bits(&mut payload, offset, bits, value, little);
            prop_assert_eq!(read_bits(&payload, offset, bits, little), value);
        }
    }

    /// The `add`s a length field takes for a size leave it a whole number
    /// of `multiply` the field holds.
    #[test]
    fn adds_leave_a_whole_number_the_field_holds() {
        assert_eq!(adds(10, 4, 8), vec![-2, 2, 6]);
        assert_eq!(adds(3, 1, 8), vec![-3, -2, -1, 0, 1, 2, 3]);
        // 5 bits hold at most 31: 40 - add must be at most 31.
        assert_eq!(adds(40, 1, 5), Vec::<i64>::new());
        assert_eq!(adds(36, 1, 5), vec![5, 6, 7]);
    }
}
