//! Faults planted in valid telemetry messages, and the error each one
//! gives (`spec/decoding.md` §5, §9).
//!
//! The writer notes each step decoding takes and the bits it needs
//! ([`Step`]). Decoding reads a packet's entries in order and stops at
//! the first failure (§3.3), so a damaged message's error is the first of
//! its steps that fails for its payload's length. Where two faults are
//! planted, the one decoding reaches first is the error; and a fault in a
//! message whose event time can't be read is still the error, since
//! extraction comes before the event time.

use std::ops::Range;

use proptest::prelude::*;
use proptest::sample::Index;

use super::{
    Bound, Counted, ElementNode, Entry, Node, count_scales, element_bits, fixed_checks, present,
};
use crate::checksum::Algorithm;
use crate::layout::faults::{FaultKind, Garbling, Held, Picks, Place, Route, Stated, Tamper, pick};
use crate::layout::time::received;
use crate::layout::{
    Damage, Draft, Encoding, Failure, Kind, LENGTH_FIELD, Length, LengthField, Message,
    PacketLayout, Problem, Raw, Text, TimeSource, draft, encode, length_field, pack, packet_bytes,
    write_message,
};

impl Garbling {
    /// Its name, for a failing case's report.
    fn name(self) -> &'static str {
        match self {
            Garbling::CutOff => "cut_off",
            Garbling::High => "high",
            Garbling::Never => "never",
            Garbling::Overlong => "overlong",
            Garbling::PastMax => "past_max",
            Garbling::Stray => "stray",
            Garbling::Surrogate => "surrogate",
        }
    }

    fn sequence(self) -> &'static [u8] {
        match self {
            Garbling::CutOff => &[0xe2, 0x82],
            Garbling::High => &[0xe9],
            Garbling::Never => &[0xff],
            Garbling::Overlong => &[0xc0, 0xaf],
            Garbling::PastMax => &[0xf4, 0x90, 0x80, 0x80],
            Garbling::Stray => &[0x80],
            Garbling::Surrogate => &[0xed, 0xa0, 0x80],
        }
    }
}

impl Held {
    /// The raw value it puts in a field of `bits`.
    fn raw(self, bits: u32) -> u64 {
        match self {
            Held::Largest if bits >= 64 => u64::MAX,
            Held::Largest => (1 << bits) - 1,
            Held::Negative | Held::Zero => 0,
        }
    }
}

impl FaultKind {
    /// Whether faults of the kind give the payload its length. Of two
    /// faults planted together, at most one does.
    fn cuts(self) -> bool {
        match self {
            FaultKind::Cut | FaultKind::More => true,
            FaultKind::AsBinary
            | FaultKind::AsJson
            | FaultKind::Checksum
            | FaultKind::Count
            | FaultKind::Document
            | FaultKind::Length
            | FaultKind::Locator
            | FaultKind::Malformed
            | FaultKind::Missing
            | FaultKind::OutOfRange
            | FaultKind::PacketLength
            | FaultKind::SharedCount
            | FaultKind::Text
            | FaultKind::Unbound
            | FaultKind::Unmatched
            | FaultKind::WrongType => false,
        }
    }
}

/// A step decoding takes, as the writer notes it.
#[derive(Debug, Clone)]
pub(in crate::layout) enum Step {
    /// The packet's `length` (§5.1): a payload of fewer than `bytes` bytes
    /// is `too_short`; with `exact`, only its first `bytes` are the packet.
    Packet { bytes: u32, exact: bool },
    /// The packet's length field (IR 2.5, §5.1), read first: a payload
    /// that ends before it does is `past_end`, and a length below 0
    /// `bad_length`, both named by it; then the length it gives is as an
    /// `exact` one.
    Measured(LengthField),
    /// A checksum at a static position, verified before any entry is read,
    /// in order of position; one past the packet's end isn't a problem
    /// yet (§5.6).
    Verify(Check),
    /// A checksum after what runs to the end (IR 2.5), `back` bits from
    /// the packet's end to its start, verified next, where that puts it at
    /// or past its `earliest` start (§5.6): in a packet too short for the
    /// entries at their smallest, the walk finds the problem. Its `at` is
    /// the packet's to place.
    VerifyEnd {
        check: Check,
        back: u64,
        earliest: u64,
    },
    /// A checksum the walk reaches: past the end if the packet ends inside
    /// its value, else verified then, unless it's at a static position,
    /// and so verified already.
    Checksum { check: Check, fixed: bool },
    /// Reading `place` needs the packet's bits up to `needs`: a packet
    /// that ends before fails with `short`, named by `path`.
    Reach {
        path: String,
        needs: u64,
        short: Short,
        place: Place,
    },
    /// Fails whatever the packet's length.
    Fail(Failure),
    /// An array that runs to the end reads another element only if the
    /// packet goes past `at` (§5.2).
    More { at: u64 },
    /// What runs to the end, from `start`, with `bits` of entries after it
    /// that sit at the packet's end (IR 2.5, §5.2). A packet too short for
    /// them after its start fails with `past_end`, named by `path`. It
    /// stops where they start, so the steps it takes fail against that
    /// point. `end` is the length of the message it's written in and the
    /// number of steps it takes, which are the next ones; none where
    /// decoding stops inside it, its steps then all those after. A packet
    /// of another length moves where it stops and what they read, which
    /// the values don't tell.
    Trailing {
        path: String,
        start: u64,
        bits: u64,
        end: Option<(u64, usize)>,
    },
    /// A packet that ends before `needs` leaves what decoding does
    /// unknown.
    Opaque { needs: u64 },
    /// What decoding does from here can't be told from the values: a
    /// count or length past those they hold.
    Unknown,
}

/// A checksum where a message has it (§5.6): it covers the bits from
/// `from` up to `at`, where its value starts.
#[derive(Debug, Clone)]
pub(in crate::layout) struct Check {
    pub(in crate::layout) path: String,
    pub(in crate::layout) from: u64,
    pub(in crate::layout) at: u64,
    pub(in crate::layout) algorithm: Algorithm,
    /// Whether the family is little-endian, which a CRC's or a sum's
    /// value follows.
    pub(in crate::layout) little: bool,
}

impl Check {
    /// Where its value ends.
    pub(in crate::layout) fn end(&self) -> u64 {
        self.at + u64::from(self.algorithm.bits())
    }

    /// Its value's bits.
    pub(in crate::layout) fn value(&self) -> Range<u64> {
        self.at..self.end()
    }

    /// `bad_checksum`, if the value the packet's `bytes` hold for it isn't
    /// one its algorithm accepts for the bytes it covers. `None` too if
    /// the bytes end before its value does.
    fn failure(&self, bytes: &[u8]) -> Option<Failure> {
        let span = |from: u64, to: u64| -> Option<&[u8]> {
            bytes.get(usize::try_from(from / 8).ok()?..usize::try_from(to / 8).ok()?)
        };
        let stored = self.algorithm.read(span(self.at, self.end())?, self.little);
        let computed = self.algorithm.compute(span(self.from, self.at)?);
        (!self.algorithm.accepts(stored, computed)).then(|| Failure {
            path: self.path.clone(),
            problem: Problem::BadChecksum { stored, computed },
        })
    }
}

/// The checksums among `steps`: each verified before the walk, and each
/// the walk reaches.
pub(in crate::layout) fn checks(steps: &[Step]) -> impl Iterator<Item = &Check> {
    steps.iter().filter_map(|step| match step {
        Step::Verify(check) | Step::Checksum { check, .. } => Some(check),
        _ => None,
    })
}

/// What a packet that ends too soon fails with.
#[derive(Debug, Clone, Copy)]
pub(in crate::layout) enum Short {
    PastEnd,
    /// Padding: `past_end`, named by its container (§5.2).
    Padding,
    /// A value up to a terminator the packet doesn't reach.
    NoTerminator(u8),
}

/// What decoding a payload does.
#[derive(Debug, Clone)]
enum Outcome {
    Decodes,
    /// Fails, reading `place` short if that's how.
    Fails(Failure, Option<Place>),
    Unknown,
}

/// What decoding `payload` does, by the steps its values take.
fn outcome(steps: &[Step], payload: &[u8]) -> Outcome {
    // usize is at most 64 bits on every target Rust supports.
    let mut bits = 8 * payload.len() as u64;
    let mut packet = payload;
    // While what runs to the end is read: the index of the first step past
    // it, where it stops, and whether the packet is as long as the message
    // it's written in.
    let mut window: Option<(usize, u64, bool)> = None;
    let mut index = 0;
    while let Some(step) = steps.get(index) {
        index += 1;
        // Past what runs to the end, the entries after it read where the
        // message has them only in a packet of its length.
        if let Some((end, _, same)) = window
            && index > end
        {
            if !same {
                return Outcome::Unknown;
            }
            window = None;
        }
        let limit = window.map_or(bits, |(_, stop, _)| stop);
        match step {
            Step::Packet { bytes, exact } => {
                let needed = usize::try_from(*bytes).unwrap_or(usize::MAX);
                if payload.len() < needed {
                    let problem = Problem::TooShort {
                        needed_bytes: u64::from(*bytes),
                        given_bytes: payload.len() as u64,
                        exact: *exact,
                    };
                    let path = String::new();
                    return Outcome::Fails(Failure { path, problem }, Some(Place::Length));
                }
                if *exact {
                    packet = &payload[..needed];
                    bits = 8 * needed as u64;
                }
            }
            Step::Measured(field) => {
                let fails = |problem| {
                    let path = LENGTH_FIELD.to_string();
                    Outcome::Fails(Failure { path, problem }, Some(Place::Length))
                };
                if bits < field.end() {
                    return fails(Problem::PastEnd {
                        needed_bits: field.end(),
                        available_bits: bits,
                        padding: false,
                    });
                }
                let length = field.length(held_length(payload, field));
                if length < 0 {
                    return fails(Problem::BadLength { value: length });
                }
                let needed = usize::try_from(length).unwrap_or(usize::MAX);
                if payload.len() < needed {
                    let problem = Problem::TooShort {
                        needed_bytes: u64::try_from(length).unwrap_or(u64::MAX),
                        given_bytes: payload.len() as u64,
                        exact: true,
                    };
                    let path = String::new();
                    return Outcome::Fails(Failure { path, problem }, Some(Place::Length));
                }
                packet = &payload[..needed];
                bits = 8 * needed as u64;
            }
            Step::Verify(check) if check.end() <= bits => {
                if let Some(failure) = check.failure(packet) {
                    return Outcome::Fails(failure, None);
                }
            }
            Step::VerifyEnd {
                check,
                back,
                earliest,
            } => {
                let at = bits.checked_sub(*back).filter(|at| at >= earliest);
                if let Some(at) = at {
                    let check = Check {
                        at,
                        ..check.clone()
                    };
                    if let Some(failure) = check.failure(packet) {
                        return Outcome::Fails(failure, None);
                    }
                }
            }
            Step::Trailing {
                path,
                start,
                bits: after,
                end,
            } => {
                let needs = start + after;
                if bits < needs {
                    let problem = Problem::PastEnd {
                        needed_bits: needs,
                        available_bits: bits,
                        padding: false,
                    };
                    let path = path.clone();
                    return Outcome::Fails(Failure { path, problem }, Some(Place::Trailing));
                }
                window = Some(match end {
                    Some((length, taken)) => (index + taken, bits - after, bits == *length),
                    None => (steps.len(), bits - after, false),
                });
            }
            Step::Checksum { check, .. } if check.end() > limit => {
                let problem = Problem::PastEnd {
                    needed_bits: check.end(),
                    available_bits: limit,
                    padding: false,
                };
                let path = check.path.clone();
                return Outcome::Fails(Failure { path, problem }, Some(Place::Checksum));
            }
            Step::Checksum {
                check,
                fixed: false,
            } => {
                if let Some(failure) = check.failure(packet) {
                    return Outcome::Fails(failure, None);
                }
            }
            Step::Reach {
                path,
                needs,
                short,
                place,
            } if *needs > limit => {
                let problem = match short {
                    Short::NoTerminator(byte) => Problem::NoTerminator { byte: *byte },
                    Short::PastEnd | Short::Padding => Problem::PastEnd {
                        needed_bits: *needs,
                        available_bits: limit,
                        padding: matches!(short, Short::Padding),
                    },
                };
                let path = path.clone();
                return Outcome::Fails(Failure { path, problem }, Some(*place));
            }
            Step::Fail(failure) => return Outcome::Fails(failure.clone(), None),
            // An array that runs to the end and stops here: the entries
            // after it come next, if any do.
            Step::More { at } if limit <= *at => match window {
                Some((end, _, _)) => index = end,
                None => return Outcome::Decodes,
            },
            Step::Opaque { needs } if *needs > limit => return Outcome::Unknown,
            Step::Unknown => return Outcome::Unknown,
            _ => {}
        }
    }
    match window {
        Some((_, _, false)) => Outcome::Unknown,
        _ => Outcome::Decodes,
    }
}

/// The raw value a packet's length field holds in `payload`, which
/// reaches its end: whole bytes on a byte, in the family's order.
fn held_length(payload: &[u8], field: &LengthField) -> u64 {
    let first = (field.offset / 8) as usize;
    let bytes = &payload[first..first + (field.bits / 8) as usize];
    let fold = |raw: u64, byte: &u8| (raw << 8) | u64::from(*byte);
    if field.little {
        bytes.iter().rev().fold(0, fold)
    } else {
        bytes.iter().fold(0, fold)
    }
}

// ---- Planting ---------------------------------------------------------------

/// A message of `packet` with a fault planted in it, or two. A kind of
/// fault is picked first, each kind as likely as the others, then a route
/// of that kind, then one of the route's faults. A message nothing can be
/// planted in is left as it is.
pub(in crate::layout) fn damaged_message(
    packet: PacketLayout,
    time: TimeSource,
) -> BoxedStrategy<Message> {
    received()
        .prop_flat_map(move |ground| {
            let picks = Picks::arbitrary();
            (
                draft(&packet, &time, ground, Vec::new()),
                picks,
                Just(packet.clone()),
                Just(time.clone()),
            )
        })
        .prop_map(|(draft, picks, packet, time)| damage(&packet, &time, draft, &picks))
        .boxed()
}

/// What decoding a message of `packet` holding `draft`'s values fails
/// with, given only its first `bytes`, by the steps decoding it takes.
/// `None` where it decodes, or the steps can't tell.
pub(in crate::layout) fn failure_within(
    packet: &PacketLayout,
    time: &TimeSource,
    draft: &Draft,
    bytes: usize,
) -> Option<Failure> {
    let mut noise = draft.noise.clone();
    let written = write_message(
        packet,
        time,
        &draft.values,
        &mut noise,
        &draft.timing,
        None,
        false,
    );
    match outcome(&written.steps, noise.get(..bytes)?) {
        Outcome::Fails(failure, _) => Some(failure),
        Outcome::Decodes | Outcome::Unknown => None,
    }
}

/// A fault, and what was planted, for a failing case's report.
#[derive(Debug, Clone)]
struct Plant {
    route: Route,
    change: Change,
    planted: String,
}

#[derive(Debug, Clone)]
enum Change {
    /// The message delivered as a JSON payload, which the family's
    /// encoding is checked against before anything else (§3.3).
    AsJson,
    /// The payload cut to this many bytes.
    Cut(usize),
    /// One more element in the array that runs to the end, the payload
    /// cut to this many bytes inside it.
    More(usize),
    /// A count or length field, at this place in the record, holding this
    /// raw value.
    Hold(Vec<Seg>, u64),
    /// A string's bytes, at this path, replaced by these.
    Garble(String, Vec<u8>),
    /// The packet's length field holding this raw value.
    Stated(u64),
    /// This bit of the payload flipped, once the message is written.
    Flip(u64),
    /// A change made, each checksum at a static position then holding
    /// the valid message's value.
    Hidden(Box<Change>),
}

/// A step of a place in a record.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Seg {
    Name(String),
    Index(usize),
}

fn damage(packet: &PacketLayout, time: &TimeSource, mut draft: Draft, picks: &Picks) -> Message {
    // A fault changes the message, not the length its length field holds,
    // but for one planted there.
    let length = packet_bytes(packet, time, &draft.values, &draft.noise, &draft.timing);
    draft.timing.stated = length.map(|(_, raw)| raw);
    let valid = pack(packet, time, draft.clone());
    let plants = plants(packet, time, &draft, &valid.payload, &picks.detail);
    let Some(first) = pick(&plants, |plant| plant.route, |_| true, &picks.first) else {
        return valid;
    };
    // A second fault of another kind; at most one of them cuts the
    // payload to a length.
    let kind = first.route.kind();
    let second = picks.second.as_ref().and_then(|second| {
        pick(
            &plants,
            |plant| plant.route,
            |other| other != kind && !(other.cuts() && kind.cuts()),
            second,
        )
    });
    let mut attempts = vec![vec![first]];
    if let Some(second) = second {
        attempts.insert(0, vec![first, second]);
    }
    for attempt in attempts {
        let changes: Vec<&Change> = attempt.iter().map(|plant| &plant.change).collect();
        let as_json = attempt.iter().any(|plant| plant.route == Route::AsJson);
        let (payload, outcome) = apply(packet, time, &draft, &valid.payload, &changes);
        let failure = match outcome {
            // Whatever else is planted.
            _ if as_json => Failure {
                path: String::new(),
                problem: Problem::WrongEncoding {
                    expected: Encoding::Binary,
                    given: Encoding::Json,
                },
            },
            Outcome::Fails(failure, _) => failure,
            Outcome::Decodes | Outcome::Unknown => continue,
        };
        let routes: Vec<Route> = attempt.iter().map(|plant| plant.route).collect();
        let planted: Vec<&str> = attempt.iter().map(|plant| plant.planted.as_str()).collect();
        return Message {
            payload,
            encoding: if as_json {
                Encoding::Json
            } else {
                Encoding::Binary
            },
            damage: Some(Damage {
                routes,
                planted: planted.join("; "),
                failure,
            }),
            encoded: None,
            ..valid
        };
    }
    valid
}

/// The payload with `changes` made to the message, cut to the `valid`
/// payload's length unless a change cuts it, and what decoding it does.
/// What a flipped bit changes is known only for a bit nothing depends on
/// but checksums in the message as changed: one of a checksum's value, or
/// one the writer finds inert. Two changes to one value aren't both made,
/// so what decoding does isn't known then either.
fn apply(
    packet: &PacketLayout,
    time: &TimeSource,
    draft: &Draft,
    valid: &[u8],
    changes: &[&Change],
) -> (Vec<u8>, Outcome) {
    let mut values = draft.values.clone();
    let mut noise = draft.noise.clone();
    let mut timing = draft.timing.clone();
    let mut stated = false;
    let mut garbled = None;
    let mut bytes = valid.len();
    let mut flips = Vec::new();
    let mut hidden = false;
    let mut held: Vec<&[Seg]> = Vec::new();
    for &change in changes {
        let change = match change {
            Change::Hidden(change) => {
                hidden = true;
                change.as_ref()
            }
            change => change,
        };
        match change {
            Change::AsJson => {}
            Change::Cut(cut) => bytes = bytes.min(*cut),
            Change::More(cut) => {
                let Some(room) = one_more(&packet.body.entries, &mut values) else {
                    return (noise, Outcome::Unknown);
                };
                noise.resize(noise.len() + room, 0);
                bytes = *cut;
            }
            Change::Hold(spot, _) if held.contains(&spot.as_slice()) => {
                return (noise, Outcome::Unknown);
            }
            Change::Garble(..) if garbled.is_some() => return (noise, Outcome::Unknown),
            Change::Stated(_) if stated => return (noise, Outcome::Unknown),
            Change::Stated(raw) => {
                timing.stated = Some(*raw);
                stated = true;
            }
            Change::Hold(spot, raw) => match value_at(&mut values, spot) {
                Some(value) => {
                    *value = Raw::Uint(*raw);
                    held.push(spot);
                }
                None => return (noise, Outcome::Unknown),
            },
            Change::Garble(path, planted) => garbled = Some((path.clone(), planted.clone())),
            Change::Flip(bit) => flips.push(*bit),
            Change::Hidden(_) => return (noise, Outcome::Unknown),
        }
    }
    let written = write_message(packet, time, &values, &mut noise, &timing, garbled, false);
    // A static checksum is where it is in either message.
    if hidden {
        for step in &written.steps {
            if let Step::Verify(check) = step {
                let span = bytes_of(check.value());
                let Some(kept) = valid.get(span.clone()) else {
                    return (noise, Outcome::Unknown);
                };
                noise[span].copy_from_slice(kept);
            }
        }
    }
    for bit in flips {
        let mut inert = written
            .inert
            .iter()
            .cloned()
            .chain(checks(&written.steps).map(Check::value));
        if !inert.any(|span| span.contains(&bit)) {
            return (noise, Outcome::Unknown);
        }
        noise[(bit / 8) as usize] ^= 0x80 >> (bit % 8);
    }
    noise.truncate(bytes);
    let outcome = outcome(&written.steps, &noise);
    (noise, outcome)
}

/// The bytes that whole-byte `bits` are.
fn bytes_of(bits: Range<u64>) -> Range<usize> {
    (bits.start / 8) as usize..(bits.end / 8) as usize
}

/// Writes the last element of the array the body ends with once more, if
/// it runs to the end and has one; returns the most bytes the element
/// takes.
fn one_more(entries: &[Entry], values: &mut [(String, Raw)]) -> Option<usize> {
    let Some(Node::Array(array)) = entries.last().map(|entry| &entry.node) else {
        return None;
    };
    if !matches!(array.count, Counted::Remaining) {
        return None;
    }
    let Some((_, Raw::Array(items))) = values.last_mut() else {
        return None;
    };
    let last = items.last()?.clone();
    items.push(last);
    usize::try_from(element_bits(&array.element, Bound::Most).div_ceil(8)).ok()
}

/// The value at a place in a record.
fn value_at<'r>(record: &'r mut [(String, Raw)], spot: &[Seg]) -> Option<&'r mut Raw> {
    let (Seg::Name(first), rest) = spot.split_first()? else {
        return None;
    };
    let mut value = &mut record.iter_mut().find(|(name, _)| name == first)?.1;
    for seg in rest {
        value = match (seg, value) {
            (Seg::Index(i), Raw::Array(items)) => items.get_mut(*i)?,
            (Seg::Name(name), Raw::Record(fields)) => {
                &mut fields.iter_mut().find(|(field, _)| field == name)?.1
            }
            _ => return None,
        };
    }
    Some(value)
}

// ---- What can be planted ----------------------------------------------------

/// Every fault the message, whose payload is `valid`, can be given that
/// decoding fails with.
fn plants(
    packet: &PacketLayout,
    time: &TimeSource,
    draft: &Draft,
    valid: &[u8],
    detail: &Index,
) -> Vec<Plant> {
    let length = valid.len();
    let mut plants = vec![Plant {
        route: Route::AsJson,
        change: Change::AsJson,
        planted: "delivered as a JSON payload".to_string(),
    }];
    let mut noise = draft.noise.clone();
    let written = write_message(
        packet,
        time,
        &draft.values,
        &mut noise,
        &draft.timing,
        None,
        false,
    );
    // Every shorter length that fails.
    for cut in 1..length {
        if let Outcome::Fails(_, Some(place)) = outcome(&written.steps, &noise[..cut]) {
            plants.push(Plant {
                route: Route::Cut(place),
                change: Change::Cut(cut),
                planted: format!("cut to {cut} bytes"),
            });
        }
    }
    // Part of one more element after an array that runs to the end.
    let mut values = draft.values.clone();
    if let Some(room) = one_more(&packet.body.entries, &mut values) {
        let mut noise = draft.noise.clone();
        noise.resize(noise.len() + room, 0);
        let more = write_message(
            packet,
            time,
            &values,
            &mut noise,
            &draft.timing,
            None,
            false,
        );
        let end = more.end.map_or(0, |end| end.div_ceil(8) as usize);
        for cut in length + 1..end {
            if let Outcome::Fails(_, Some(place)) = outcome(&more.steps, &noise[..cut]) {
                plants.push(Plant {
                    route: Route::More(place),
                    change: Change::More(cut),
                    planted: format!("one more element, the payload cut to {cut} bytes"),
                });
            }
        }
    }
    let mut found = Targets::default();
    targets(&packet.body.entries, &draft.values, &[], "", &mut found);
    let mut held = Vec::new();
    for count in &found.counts {
        // A raw value that gives the first array it counts a count below
        // 0; and one that gives the first a count of 0 or more and a later
        // one a count below 0, which fails after the arrays before it have
        // read their elements.
        let counts = |raw: u64| {
            let raw = i128::from(raw);
            count
                .scales
                .iter()
                .map(move |(multiply, add)| raw * i128::from(*multiply) + i128::from(*add))
        };
        if counts(Held::Negative.raw(count.bits))
            .next()
            .is_some_and(|first| first < 0)
        {
            held.push((
                Route::Count(Held::Negative),
                count.spot.clone(),
                &count.path,
                Held::Negative.raw(count.bits),
            ));
        }
        let shared = (0..=Held::Largest.raw(count.bits).min(8)).find(|&raw| {
            counts(raw).next().is_some_and(|first| first >= 0) && counts(raw).any(|n| n < 0)
        });
        if let Some(raw) = shared {
            held.push((Route::SharedCount, count.spot.clone(), &count.path, raw));
        }
        held.push((
            Route::Count(Held::Largest),
            count.spot.clone(),
            &count.path,
            Held::Largest.raw(count.bits),
        ));
        // An inner array's count of 0: its arrays take no bits.
        if count.inner && counts(Held::Zero.raw(count.bits)).any(|n| n == 0) {
            held.push((
                Route::Count(Held::Zero),
                count.spot.clone(),
                &count.path,
                Held::Zero.raw(count.bits),
            ));
        }
    }
    for length in &found.lengths {
        if length.add < 0 {
            held.push((
                Route::Length(Held::Negative),
                length.spot.clone(),
                &length.path,
                Held::Negative.raw(length.bits),
            ));
        }
        held.push((
            Route::Length(Held::Largest),
            length.spot.clone(),
            &length.path,
            Held::Largest.raw(length.bits),
        ));
    }
    for (route, spot, path, raw) in held {
        let change = Change::Hold(spot, raw);
        if let (_, Outcome::Fails(..)) = apply(packet, time, draft, valid, &[&change]) {
            plants.push(Plant {
                route,
                change,
                planted: format!("{path} holding {raw}"),
            });
        }
    }
    // The packet's length field holding another length (IR 2.5, §5.1).
    if let (Some(field), Some(raw)) = (packet.length_field, draft.timing.stated) {
        let mut stated = vec![(Stated::Largest, field.largest())];
        if raw > 0 {
            stated.push((Stated::Zero, 0));
        }
        if raw > 1 {
            stated.push((Stated::Less, raw - 1));
        }
        for (route, value) in stated {
            let change = Change::Stated(value);
            if value != raw
                && let (_, Outcome::Fails(..)) = apply(packet, time, draft, valid, &[&change])
            {
                plants.push(Plant {
                    route: Route::PacketLength(route),
                    change,
                    planted: format!("{LENGTH_FIELD} holding {value}"),
                });
            }
        }
    }
    for text in &found.texts {
        for &form in garblings(text.text) {
            let Some(bytes) = garble(text, form, detail) else {
                continue;
            };
            let planted = format!("{} as {bytes:02x?} ({})", text.path, form.name());
            let change = Change::Garble(text.path.clone(), bytes);
            if let (_, Outcome::Fails(..)) = apply(packet, time, draft, valid, &[&change]) {
                plants.push(Plant {
                    route: Route::Text(form),
                    change,
                    planted,
                });
            }
        }
    }
    // The count, length, length field and string faults again, where
    // checksums at static positions keep the valid message's values: kept
    // where one of them is the error.
    let mut hidden = Vec::new();
    if !fixed_checks(&packet.body.entries).is_empty() {
        for plant in &plants {
            if !matches!(
                plant.change,
                Change::Hold(..) | Change::Garble(..) | Change::Stated(_)
            ) {
                continue;
            }
            let change = Change::Hidden(Box::new(plant.change.clone()));
            let failure = match apply(packet, time, draft, valid, &[&change]) {
                (_, Outcome::Fails(failure, _)) => failure,
                _ => continue,
            };
            if let Problem::BadChecksum { .. } = failure.problem {
                hidden.push(Plant {
                    route: Route::Checksum(Tamper::Hidden),
                    change,
                    planted: format!("{}, under checksums verified first", plant.planted),
                });
            }
        }
    }
    plants.extend(hidden);
    // A bit of each checksum's value flipped, and a bit it covers that
    // nothing but checksums depends on.
    for step in &written.steps {
        let Step::Checksum { check, .. } = step else {
            continue;
        };
        let width = check.algorithm.bits() as usize;
        let mut flips = vec![(
            Tamper::Stored,
            check.at + detail.index(width) as u64,
            "of its value",
        )];
        let covered: Vec<u64> = written
            .inert
            .iter()
            .flat_map(|span| span.start.max(check.from)..span.end.min(check.at))
            .collect();
        if !covered.is_empty() {
            flips.push((
                Tamper::Covered,
                covered[detail.index(covered.len())],
                "it covers",
            ));
        }
        for (tamper, bit, what) in flips {
            let change = Change::Flip(bit);
            if let (_, Outcome::Fails(..)) = apply(packet, time, draft, valid, &[&change]) {
                plants.push(Plant {
                    route: Route::Checksum(tamper),
                    change,
                    planted: format!("{}: bit {bit}, {what}, flipped", check.path),
                });
            }
        }
    }
    plants
}

/// The ways bytes can fail to be text in an encoding. Latin-1 has none.
fn garblings(text: Text) -> &'static [Garbling] {
    match text {
        Text::Utf8 => &[
            Garbling::Stray,
            Garbling::Overlong,
            Garbling::Surrogate,
            Garbling::PastMax,
            Garbling::Never,
            Garbling::CutOff,
        ],
        Text::Ascii => &[Garbling::High],
        Text::Latin1 => &[],
    }
}

/// A string's value garbled: as many bytes as it had, letters but for
/// `form`'s sequence, at a place `detail` picks (at the very end, for a
/// sequence the end cuts off). `None` if the value is too short, or the
/// sequence holds its terminator.
fn garble(text: &TextTarget, form: Garbling, detail: &Index) -> Option<Vec<u8>> {
    let sequence = form.sequence();
    let length = text.bytes.len();
    if length < sequence.len() || text.terminator.is_some_and(|t| sequence.contains(&t)) {
        return None;
    }
    let letter = if text.terminator == Some(b'a') {
        b'b'
    } else {
        b'a'
    };
    let mut bytes = vec![letter; length];
    let at = if form == Garbling::CutOff {
        length - sequence.len()
    } else {
        detail.index(length - sequence.len() + 1)
    };
    bytes[at..at + sequence.len()].copy_from_slice(sequence);
    Some(bytes)
}

/// What a message's values hold that faults can be planted in.
#[derive(Debug, Default)]
struct Targets {
    counts: Vec<CountTarget>,
    lengths: Vec<LengthTarget>,
    texts: Vec<TextTarget>,
}

/// A count field, and the `(multiply, add)` of each array it counts, in
/// order, and whether it counts an inner array of an array of arrays.
#[derive(Debug)]
struct CountTarget {
    spot: Vec<Seg>,
    path: String,
    bits: u32,
    scales: Vec<(u32, i64)>,
    inner: bool,
}

/// A length field.
#[derive(Debug)]
struct LengthTarget {
    spot: Vec<Seg>,
    path: String,
    bits: u32,
    add: i64,
}

/// A string's value, in its encoding.
#[derive(Debug)]
struct TextTarget {
    path: String,
    text: Text,
    bytes: Vec<u8>,
    terminator: Option<u8>,
}

/// The targets among a container's values, at `spot` and `path`.
fn targets(
    entries: &[Entry],
    record: &[(String, Raw)],
    spot: &[Seg],
    path: &str,
    found: &mut Targets,
) {
    let place = |name: &str| {
        let mut place = spot.to_vec();
        place.push(Seg::Name(name.to_string()));
        let path = if path.is_empty() {
            name.to_string()
        } else {
            format!("{path}.{name}")
        };
        (place, path)
    };
    let scales = count_scales(entries);
    let bits_of = |name: &str| {
        entries.iter().find_map(|entry| match &entry.node {
            Node::Field(field) if field.name == name => Some(field.kind.bits()),
            _ => None,
        })
    };
    for (entry, (name, raw)) in present(entries, record) {
        let (here, at) = place(name);
        match (&entry.node, raw) {
            (Node::Field(field), raw) => {
                if let Some(counted) = scales.get(name.as_str()) {
                    found.counts.push(CountTarget {
                        spot: here,
                        path: at.clone(),
                        bits: field.kind.bits(),
                        scales: counted.scales.clone(),
                        inner: counted.inner,
                    });
                }
                if let Some(Length::Field { add, .. }) = field.kind.length() {
                    let name = length_field(name);
                    let (spot, path) = place(&name);
                    found.lengths.push(LengthTarget {
                        spot,
                        path,
                        bits: bits_of(&name).unwrap_or(0),
                        add,
                    });
                }
                text_target(&field.kind, raw, &at, found);
            }
            (Node::Array(array), Raw::Array(items)) => {
                element_targets(&array.element, items, &here, &at, found);
            }
            (Node::Struct(node), Raw::Record(fields)) => {
                targets(&node.ty.entries, fields, &here, &at, found);
            }
            _ => {}
        }
    }
}

/// The targets among an array's elements, an entry's or an inner
/// array's, at `spot` and `path`.
fn element_targets(
    element: &ElementNode,
    items: &[Raw],
    spot: &[Seg],
    path: &str,
    found: &mut Targets,
) {
    for (index, item) in items.iter().enumerate() {
        let mut place = spot.to_vec();
        place.push(Seg::Index(index));
        let path = format!("{path}[{index}]");
        match (element, item) {
            (ElementNode::Scalar(scalar), raw) => text_target(&scalar.kind, raw, &path, found),
            (ElementNode::Struct(ty), Raw::Record(fields)) => {
                targets(&ty.entries, fields, &place, &path, found);
            }
            (ElementNode::Array(inner), Raw::Array(items)) => {
                element_targets(&inner.element, items, &place, &path, found);
            }
            _ => {}
        }
    }
}

fn text_target(kind: &Kind, raw: &Raw, path: &str, found: &mut Targets) {
    if let (Kind::Text { length, text }, Raw::Str(value)) = (kind, raw) {
        found.texts.push(TextTarget {
            path: path.to_string(),
            text: *text,
            bytes: encode(value, *text),
            terminator: length.terminator(),
        });
    }
}
