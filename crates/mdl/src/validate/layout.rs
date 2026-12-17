//! Layout: where entries are, how big they are, and whether they fit.
//!
//! A binary container (a packet or a struct type) is walked once, in order.
//! Each entry gets a *start range* (the earliest and latest bit it can start
//! at, the latest unbounded when it can't be known) and size bounds, plus
//! the set of bit positions modulo 8 it can start at. From these:
//!
//! - **Overlap** (decoding.md §5.2). Entries placed one after another
//!   never overlap, so each explicit `offset_bits` starts a new *run*, and
//!   the possible extents of entries in different runs are compared,
//!   whatever order they're listed in. Two unconditional entries that can
//!   read the same bits are an error. A conditional entry may overlap
//!   another only as an alternative reading: when both are conditional, or
//!   when one region contains the other.
//! - **Exact length.** In a packet of exact length, every entry's furthest
//!   possible end fits. Layouts whose size varies beyond that use
//!   `at_least`.
//! - **Alignment.** A value's bits run on from one byte to the next when
//!   its byte order suits its family's bit order: big-endian with bits
//!   numbered from the most significant, little-endian with bits numbered
//!   from the least (IR 2.6). Such a value may start anywhere. Strings,
//!   bytes, values of whole bytes in the other byte order and struct types
//!   containing any of those start on a byte for every possible start; a
//!   value narrower than a byte in the other byte order fits inside one. A
//!   value's byte order is its own `byte_order`, else its family's. A
//!   `byte_order` on a value that lies inside one byte wherever it can
//!   start changes nothing, so it's refused. A struct type holding a value
//!   whose rules depend on where it starts within a byte, or an `align`
//!   (IR 2.6), starts on a byte itself, so positions checked inside the
//!   type are the ones it's read at.
//! - **References.** Counts, lengths and conditions use fields decoded
//!   before them, always present, of a type that suits the use.
//! - **Trailing entries** (IR 2.5). Entries after one that runs to the end
//!   of a packet sit at its end, and that one stops where they start, so
//!   they have one size, no condition and no `offset_bits`, and take whole
//!   bytes; the one before them is always there.
//!
//! A struct's size, for the entries that follow it, is the furthest end of
//! its entries.
//!
//! An entry whose size can't be known because of an error reported for it
//! (an undefined struct type, an invalid size) stops position checks for
//! the rest of its container, so the error isn't echoed onto every later
//! entry. Self-describing containers get the shape and reference checks
//! that apply to them.

use std::collections::{BTreeMap, BTreeSet};

use super::MAX_NESTING;
use super::rules::{MAX_SAFE_INTEGER, check_int, check_integer_spelling, integer_value};
use crate::bits::{IntForm, Order, left_of_byte};
use crate::diagnostics::{Code, Place, Report};
use crate::ir::{
    ArrayEntry, BitOrder, ByteLength, ByteOrder, Checksum, ChecksumEntry, CompareOp, Condition,
    Conversion, Count, Element, Entry, Field, FromField, Length, Scalar, ScalarElement, ScalarType,
    Signed, StructType, TextEncoding, reads_to_end,
};
use crate::layout::Placement;

/// Size bounds in bits. `max` is `None` when unbounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Size {
    pub(super) min: u64,
    pub(super) max: Option<u64>,
}

impl Size {
    fn fixed(bits: u64) -> Size {
        Size {
            min: bits,
            max: Some(bits),
        }
    }

    fn exact(self) -> Option<u64> {
        (self.max == Some(self.min)).then_some(self.min)
    }

    /// Present or absent: between nothing and the full size.
    fn optional(self) -> Size {
        Size {
            min: 0,
            max: self.max,
        }
    }
}

/// A set of bit positions modulo 8, one bit per residue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Residues(u8);

impl Residues {
    const ANY: Residues = Residues(0xff);
    const ALIGNED: Residues = Residues(1);

    fn at(bit: u64) -> Residues {
        Residues(1 << (bit % 8))
    }

    fn aligned(self) -> bool {
        self == Residues::ALIGNED
    }

    fn iter(self) -> impl Iterator<Item = u64> {
        (0..8).filter(move |r| self.0 & (1 << r) != 0)
    }

    /// Every `a + b` modulo 8.
    fn plus(self, other: Residues) -> Residues {
        let mut out = 0_u8;
        for a in self.iter() {
            for b in other.iter() {
                out |= 1 << ((a + b) % 8);
            }
        }
        Residues(out)
    }

    fn union(self, other: Residues) -> Residues {
        Residues(self.0 | other.0)
    }

    /// Where element k of an array starts, relative to element 0, for
    /// every k below `max_count` (any k when `None`; seven steps reach
    /// every residue), when each element's size modulo 8 is one of `step`.
    /// Element 0 is there even for a count of 0 (decoding.md §5.2).
    fn repeated(step: Residues, max_count: Option<u64>) -> Residues {
        let steps = max_count.map_or(7, |n| n.saturating_sub(1).min(7));
        let mut out = Residues::ALIGNED;
        for _ in 0..steps {
            out = out.union(out.plus(step));
        }
        out
    }

    /// Every `k * step` modulo 8 for k from 0 up to `max_count`.
    fn multiples(step: u64, max_count: Option<u64>) -> Residues {
        let limit = max_count.map_or(8, |n| n.min(8));
        let mut out = Residues::ALIGNED;
        for k in 1..=limit {
            out = out.union(Residues::at(k * (step % 8)));
        }
        out
    }
}

/// How a container's largest size is worked out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sizing {
    /// To the furthest end of any entry (`decoding.md` §5.2).
    Spec,
    /// As releases to 0.5.0 did, leaving out an entry that never takes a bit
    /// unless it's the last listed. What only the right size shows a build
    /// refuses, and a set they built is read as they read it
    /// (`compatibility.md` §7).
    To0_5,
}

/// What a container's users need to know about it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Shape {
    pub(super) size: Size,
    /// The container's size modulo 8, over every possible size.
    size_residues: Residues,
    /// It holds something that must start on a byte, so it does too.
    needs_byte: bool,
    /// It holds a value narrower than a byte whose place within a byte
    /// matters, so it starts on a byte: positions checked inside it are
    /// then the positions it's read at.
    holds_narrow: bool,
    /// Releases to 0.5.0 took its largest size otherwise ([`Sizing`]).
    pub(super) resized: bool,
}

/// What every container in one set shares.
pub(super) struct Layout<'a> {
    pub(super) binary: bool,
    pub(super) byte_order: Option<ByteOrder>,
    /// Which end of a byte the family numbers bits from.
    pub(super) bit_order: BitOrder,
    /// Struct types checked so far; a type is checked before anything that
    /// uses it. A type missing here had an error reported.
    pub(super) types: BTreeMap<&'a str, Shape>,
    /// The exact size of each struct type that has one (§5.2), whose
    /// structs can follow an entry that runs to the end.
    pub(super) type_sizes: BTreeMap<&'a str, u64>,
    pub(super) sizing: Sizing,
}

/// One entry's size facts.
#[derive(Debug, Clone, Copy)]
struct Facts {
    /// Its size where the container's layout is concerned: from nothing
    /// for a conditional entry.
    size: Size,
    /// Its size when present.
    present: Size,
    size_residues: Residues,
    /// Must start on a byte.
    needs_byte: bool,
    /// A struct (or an array of them) whose type holds narrow values, so it
    /// starts on a byte.
    holds_narrow: bool,
    /// A value narrower than a byte whose bits don't run on into the next:
    /// must fit inside one.
    narrow: Option<u64>,
    /// A value of at most 8 bits that names its own byte order: the order
    /// only matters if it can straddle a byte boundary.
    own_narrow: Option<u64>,
    /// An array that reads to the end of the packet, which ends on a byte,
    /// so it starts on one.
    to_end: bool,
    /// For an array: what each element needs where it starts.
    element: Option<ElementFacts>,
}

/// What an array's innermost elements need where they start: its own
/// elements', or for an array of arrays, those of the arrays they hold.
#[derive(Debug, Clone, Copy)]
struct ElementFacts {
    size: Size,
    /// Where the innermost elements start, modulo 8, relative to the
    /// array's start.
    offsets: Residues,
    /// How many levels of arrays of arrays lie between the array and its
    /// innermost elements.
    levels: usize,
    needs_byte: bool,
    holds_narrow: bool,
    narrow: Option<u64>,
    own_narrow: Option<u64>,
}

impl Facts {
    fn plain(size: Size, size_residues: Residues) -> Facts {
        Facts {
            size,
            present: size,
            size_residues,
            needs_byte: false,
            holds_narrow: false,
            narrow: None,
            own_narrow: None,
            to_end: false,
            element: None,
        }
    }

    /// Facts of a struct entry or element, from its type's shape.
    fn of_struct(shape: &Shape) -> Facts {
        Facts {
            needs_byte: shape.needs_byte,
            holds_narrow: shape.holds_narrow,
            ..Facts::plain(shape.size, shape.size_residues)
        }
    }

    /// Whether this entry is, or holds, a value narrower than a byte whose
    /// place within a byte matters: a struct holding it starts on a byte.
    fn is_narrow(&self) -> bool {
        self.holds_narrow
            || self.narrow.is_some()
            || self.own_narrow.is_some()
            || self
                .element
                .is_some_and(|e| e.holds_narrow || e.narrow.is_some() || e.own_narrow.is_some())
    }
}

/// An earlier field, for references.
struct Earlier<'a> {
    field: &'a Field,
    conditional: bool,
}

/// What an entry may refer to while its container is walked.
struct Scope<'a> {
    earlier: BTreeMap<&'a str, Earlier<'a>>,
    all: BTreeSet<&'a str>,
    /// A command packet, whose fields have no sentinels (command.rs
    /// reports any).
    command: bool,
}

impl Scope<'_> {
    /// A field's sentinels, as the value checks should see them.
    fn sentinels<'s>(&self, invalid: &'s [Scalar]) -> &'s [Scalar] {
        if self.command { &[] } else { invalid }
    }
}

/// What kind of container entries are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Container {
    Packet,
    StructType,
    /// A command packet: telemetry-only keys are reported by command.rs,
    /// so the shared checks leave them alone.
    Command,
}

/// Where an entry can be, for the overlap check.
struct Extent {
    /// Earliest possible start.
    start: u64,
    /// Latest possible start; `None` when unbounded.
    latest_start: Option<u64>,
    /// Smallest size when present.
    min_size: u64,
    /// Furthest possible end; `None` when unbounded.
    end: Option<u64>,
    /// Always exactly these bits (fixed start and size).
    exact: bool,
    conditional: bool,
    run: usize,
    index: usize,
}

impl Extent {
    fn end(&self) -> u64 {
        self.end.unwrap_or(u64::MAX)
    }

    fn overlaps(&self, other: &Extent) -> bool {
        self.start < other.end() && other.start < self.end()
    }

    /// Every placement of `other` lies within bits `self` covers in every
    /// placement where it's present: from its latest start to its earliest
    /// start plus its smallest size.
    fn surely_contains(&self, other: &Extent) -> bool {
        self.latest_start
            .is_some_and(|latest| latest <= other.start)
            && other.end() <= self.start.saturating_add(self.min_size)
    }
}

impl<'a> Layout<'a> {
    /// Check one container; return its shape, or `None` when an error
    /// reported for it makes its size unknown. `length` is a packet's
    /// declared length.
    pub(super) fn check_container(
        &self,
        entries: &'a [Entry],
        length: Option<&Length>,
        container: Container,
        place: &Place,
        report: &mut Report,
    ) -> Option<Shape> {
        self.place_container(entries, length, container, place, report)
            .0
    }

    /// [`check_container`](Self::check_container), also giving where each
    /// entry of a binary container can be: `None` for one whose size an
    /// error makes unknown, and for every entry after it. The static
    /// position is left for the caller.
    pub(super) fn place_container(
        &self,
        entries: &'a [Entry],
        length: Option<&Length>,
        container: Container,
        place: &Place,
        report: &mut Report,
    ) -> (Option<Shape>, Vec<Option<Placement>>) {
        let mut placements = Vec::with_capacity(entries.len());
        let in_struct = container == Container::StructType;
        let mut scope = Scope {
            earlier: BTreeMap::new(),
            all: entries.iter().filter_map(entry_name).collect(),
            command: container == Container::Command,
        };
        for (index, entry) in entries.iter().enumerate().filter(|_| !scope.command) {
            check_optional(
                entry,
                self.binary,
                &entry_place(place, index, entry),
                report,
            );
        }
        if !scope.command {
            check_invalid_when(entries, place, report);
        }
        if !self.binary {
            for (index, entry) in entries.iter().enumerate() {
                let entry_place = entry_place(place, index, entry);
                self.check_json_entry(entry, &scope, &entry_place, report);
                remember(entry, &mut scope);
            }
            return (None, placements);
        }

        // Where the next sequential entry starts: earliest, latest.
        let mut cursor = (0_u64, Some(0_u64));
        let mut residues = Residues::ALIGNED;
        let mut run = 0;
        let mut explicit_jumps = false;
        // Where any entry can end, modulo 8: a struct with explicit offsets
        // ends at the furthest of these.
        let mut end_residues = Residues(0);
        let mut min_end = 0_u64;
        // The furthest any entry can end, one that never takes a bit
        // included, as a struct ends there; `None` once one is unbounded.
        let mut max_end = Some(0_u64);
        let mut known = true;
        let mut needs_byte = false;
        let mut holds_narrow = false;
        // The entry that reads to the end, and its index. In a packet, the
        // entries after it sit at the end, and it stops where they start.
        let mut to_the_end: Option<(&str, usize)> = None;
        // The bits those trailing entries take, while each has one size.
        let mut trailing_bits = Some(0_u64);
        let mut extents: Vec<Extent> = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            let entry_place = entry_place(place, index, entry);
            let name = entry_label(entry);
            let trails = !in_struct && to_the_end.is_some();
            // A trailing entry refused here has no place to check.
            let mut misplaced = false;
            match to_the_end {
                Some((earlier, _)) if in_struct => report.error(
                    Code::ReadsToEnd,
                    &entry_place,
                    format!(
                        "{name} comes after {earlier}, which reads to the end of the container"
                    ),
                ),
                Some((earlier, at)) => {
                    if index == at + 1
                        && let Some(ending) = entries.get(at)
                        && entry_condition(ending).is_some()
                    {
                        report.error(
                            Code::ReadsToEnd,
                            &self::entry_place(place, at, ending).key("when"),
                            format!(
                                "{earlier} has entries after it, which sit at the packet's end \
                                 where it stops, so it's always there: it can't have a when"
                            ),
                        );
                    }
                    let size = self.check_trailing(entry, earlier, &entry_place, report);
                    misplaced = size.is_none();
                    trailing_bits = trailing_bits
                        .zip(size)
                        .and_then(|(sum, size)| sum.checked_add(size));
                }
                None => {}
            }
            if in_struct && reads_to_end(entry) {
                report.error(
                    Code::ReadsToEnd,
                    &entry_place,
                    "a struct type has no end of its own to read to; read to the end only at \
                     the top level of a packet",
                );
            }
            let (start, start_residues) = match explicit_offset(entry) {
                Some(offset) => {
                    run = index + 1;
                    explicit_jumps = true;
                    ((offset, Some(offset)), Residues::at(offset))
                }
                None => (cursor, residues),
            };
            // A checksum in a struct type is refused already. Its start is
            // known after an error only where its offset gives it.
            if let Entry::Checksum(checksum) = entry
                && !in_struct
                && (known || checksum.offset_bits.is_some())
            {
                check_coverage(checksum, start, &entry_place, report);
            }
            let facts = self.entry_facts(entry, start_residues, &scope, &entry_place, report);
            remember(entry, &mut scope);
            let Some(facts) = facts else {
                known = false;
                placements.push(None);
                continue;
            };
            known &= !misplaced;
            if !known {
                placements.push(None);
                continue;
            }
            let conditional = entry_condition(entry).is_some();
            placements.push(Some(Placement {
                static_offset_bits: None,
                start_min_bits: start.0,
                start_max_bits: start.1,
                size_min_bits: facts.present.min,
                size_max_bits: facts.present.max,
                conditional,
            }));
            // An align skips to a byte of the container, which is one of the
            // packet only where the container starts on one.
            needs_byte |= facts.needs_byte || matches!(entry, Entry::Align(_));
            holds_narrow |= facts.is_narrow();
            self.check_alignment(name, &facts, start_residues, &entry_place, report);
            // An align ends where the byte it starts in does, so the later
            // it starts the less it skips.
            let (earliest_end, end, end_at) = match entry {
                Entry::Align(_) => (
                    start.0.checked_next_multiple_of(8).unwrap_or(u64::MAX),
                    start.1.and_then(|start| start.checked_next_multiple_of(8)),
                    Residues::ALIGNED,
                ),
                _ => (
                    start.0.saturating_add(facts.size.min),
                    start
                        .1
                        .zip(facts.size.max)
                        .and_then(|(s, m)| s.checked_add(m)),
                    start_residues.plus(facts.size_residues),
                ),
            };
            if let Some(Length::Exact { bytes }) = length {
                let limit = u64::from(*bytes) * 8;
                // What reads to the end has no largest size, but it starts
                // in the packet or no message decodes. A store may hold one:
                // text there was always past_end, and an array was empty.
                if reads_to_end(entry) && !conditional && start.0 > limit {
                    report.build_refusal(
                        Code::OutOfBounds,
                        &entry_place,
                        format!(
                            "{name} can't start before bit {}, past the packet's exact length of \
                             {bytes} bytes ({limit} bits), so no message would decode",
                            start.0
                        ),
                    );
                }
                let past = match end {
                    Some(end) => (end > limit).then(|| format!("can reach bit {end}")),
                    // Reading to the end is bounded by the payload itself,
                    // and an entry unbounded only because an earlier one is
                    // has that one reported already.
                    None if facts.size.max.is_none() && !reads_to_end(entry) => {
                        Some("has no bound on where it ends".into())
                    }
                    // A trailing entry sits at the end, wherever it is, so
                    // only its earliest end can be too far.
                    None if trails => (earliest_end > limit)
                        .then(|| format!("can't end before bit {earliest_end}")),
                    None => None,
                };
                if let Some(past) = past {
                    report.error(
                        Code::OutOfBounds,
                        &entry_place,
                        format!(
                            "{name} {past}, past the packet's exact length of {bytes} bytes \
                             ({limit} bits); use an at_least length if the size varies"
                        ),
                    );
                }
            }
            if !conditional {
                min_end = min_end.max(earliest_end);
            }
            max_end = max_end.zip(end).map(|(far, end)| far.max(end));
            // One that never takes a bit has no extent: an align that can
            // only start on a byte among them, whatever its start residues.
            let skips_nothing = matches!(entry, Entry::Align(_)) && end == Some(start.0);
            if facts.size.max != Some(0) && !skips_nothing {
                extents.push(Extent {
                    start: start.0,
                    latest_start: start.1,
                    min_size: facts.size.min,
                    end,
                    exact: start.1 == Some(start.0) && facts.size.exact().is_some(),
                    conditional,
                    run,
                    index,
                });
            }
            cursor = (earliest_end, end);
            residues = end_at;
            end_residues = end_residues.union(residues);
            if reads_to_end(entry) {
                to_the_end = Some((name, index));
            }
        }
        // The packet ends on a byte, and so does what reads to the end.
        if let (Some((earlier, at)), Some(bits)) = (to_the_end, trailing_bits)
            && !in_struct
            && !bits.is_multiple_of(8)
            && let Some(ending) = entries.get(at)
        {
            report.error(
                Code::Alignment,
                &entry_place(place, at, ending),
                format!(
                    "the entries after {earlier} take {bits} bits, and they end the packet, \
                     which ends on a byte, as {earlier} does: give them whole bytes"
                ),
            );
        }
        // Overlaps among the entries placed before any error are still real.
        report_overlaps(entries, &extents, place, report);
        if !known {
            return (None, placements);
        }
        let to_0_5 = cursor.1.and_then(|end| {
            extents
                .iter()
                .try_fold(end, |far, e| e.end.map(|x| far.max(x)))
        });
        let size = Size {
            min: min_end,
            max: match self.sizing {
                Sizing::Spec => max_end,
                Sizing::To0_5 => to_0_5,
            },
        };
        let size_residues = match size.exact() {
            Some(bits) => Residues::at(bits),
            None if explicit_jumps => end_residues.union(residues),
            None => residues,
        };
        let shape = Shape {
            size,
            size_residues,
            needs_byte,
            holds_narrow,
            resized: to_0_5 != max_end,
        };
        (Some(shape), placements)
    }

    /// An entry after `earlier`, which reads to the end of a packet: it
    /// sits at the packet's end (IR 2.5), counted back from there, so it
    /// has no offset of its own, no condition, and one size (§5.2), which
    /// is returned.
    fn check_trailing(
        &self,
        entry: &Entry,
        earlier: &str,
        place: &Place,
        report: &mut Report,
    ) -> Option<u64> {
        let name = entry_label(entry);
        let why = format!(
            "{name} comes after {earlier}, which reads to the end of the packet but for the \
             entries after it, so they sit at its end"
        );
        if explicit_offset(entry).is_some() {
            report.error(
                Code::ReadsToEnd,
                &place.key("offset_bits"),
                format!("{why}: {name} can't have offset_bits"),
            );
            return None;
        }
        if entry_condition(entry).is_some() {
            report.error(
                Code::ReadsToEnd,
                &place.key("when"),
                format!("{why}, always: {name} can't have a when"),
            );
            return None;
        }
        let size = exact_size(entry, &self.type_sizes);
        if matches!(entry, Entry::Align(_)) {
            report.error(
                Code::ReadsToEnd,
                place,
                format!(
                    "{why}, each with one size in every message: use padding of that size in \
                     place of the align"
                ),
            );
        } else if size.is_none() {
            report.error(
                Code::ReadsToEnd,
                place,
                format!("{why}, each with one size in every message: {name}'s size varies"),
            );
        }
        size
    }

    /// A checksum's own byte order: one that can matter, and isn't the
    /// family's (decoding.md §5.6).
    fn check_checksum_order(
        &self,
        checksum: &ChecksumEntry,
        order: ByteOrder,
        bits: u64,
        place: &Place,
        report: &mut Report,
    ) {
        let order_place = place.key("byte_order");
        if matches!(checksum.algorithm, Checksum::Iso8473 {}) {
            report.error(
                Code::ByteOrder,
                &order_place,
                "iso8473 stores its first check byte, then its second, whatever the byte order; \
                 omit byte_order",
            );
        } else if bits <= 8 {
            report.error(
                Code::ByteOrder,
                &order_place,
                format!(
                    "a checksum of {bits} bits lies inside one byte, where byte order doesn't \
                     apply; omit byte_order"
                ),
            );
        } else if Some(order) == self.byte_order {
            report.error(
                Code::ExplicitDefault,
                &order_place,
                format!(
                    "{} is the family's byte order, the default; omit byte_order",
                    order_name(order)
                ),
            );
        }
    }

    /// How a value lies in the payload, in its `own` byte order where it
    /// names one; `None` where the family doesn't say its own.
    fn order(&self, own: Option<ByteOrder>) -> Option<Order> {
        Some(Order {
            bytes: own.or(self.byte_order)?,
            bits: self.bit_order,
        })
    }

    /// The byte order whose values' bits don't run on from byte to byte, as
    /// messages name it: one of them is whole bytes on byte boundaries, or
    /// fits inside one.
    fn whole_order(&self) -> &'static str {
        match self.bit_order {
            BitOrder::MsbFirst => "little-endian",
            BitOrder::LsbFirst => "big-endian",
        }
    }

    /// Where that comes from, when it's the family's `bit_order`.
    fn in_bit_order(&self) -> &'static str {
        match self.bit_order {
            BitOrder::MsbFirst => "",
            BitOrder::LsbFirst => " in an lsb_first family",
        }
    }

    /// Size facts of one binary entry that can start at `start`, checking
    /// its shape and references. `None` when an error reported here makes
    /// its size unknown.
    fn entry_facts(
        &self,
        entry: &Entry,
        start: Residues,
        scope: &Scope,
        place: &Place,
        report: &mut Report,
    ) -> Option<Facts> {
        let facts = match entry {
            Entry::Field(field) => {
                if field.pointer.is_some() {
                    report.error(
                        Code::WrongEncoding,
                        &place.key("pointer"),
                        "binary entries are located with offset_bits, not pointer",
                    );
                }
                check_values(
                    field.ty,
                    field.size_bits,
                    field.signed,
                    field.conversion.as_ref(),
                    scope.sentinels(&field.invalid),
                    place,
                    report,
                );
                self.scalar_facts(ScalarShape::of_field(field), Some(scope), place, report)?
            }
            Entry::Padding(padding) => {
                if padding.size_bits == 0 {
                    report.error(
                        Code::FieldSize,
                        &place.key("size_bits"),
                        "padding skips at least one bit",
                    );
                    return None;
                }
                let bits = u64::from(padding.size_bits);
                Facts::plain(Size::fixed(bits), Residues::at(bits))
            }
            Entry::Align(_) => {
                let skips = || start.iter().map(left_of_byte);
                let size = Size {
                    min: skips().min().unwrap_or(0),
                    max: Some(skips().max().unwrap_or(0)),
                };
                let residues = skips().map(Residues::at).fold(Residues(0), Residues::union);
                Facts::plain(size, residues)
            }
            Entry::Checksum(checksum) => {
                let bits = u64::from(checksum.algorithm.width_bits());
                if let Some(order) = checksum.byte_order {
                    self.check_checksum_order(checksum, order, bits, place, report);
                }
                let mut facts = Facts::plain(Size::fixed(bits), Residues::at(bits));
                facts.needs_byte = true;
                facts
            }
            Entry::Array(array) => self.array_facts(array, scope, place, report)?,
            Entry::Struct(entry) => {
                if entry.pointer.is_some() {
                    report.error(
                        Code::WrongEncoding,
                        &place.key("pointer"),
                        "binary entries are located with offset_bits, not pointer",
                    );
                }
                Facts::of_struct(self.types.get(entry.struct_type.as_str())?)
            }
        };
        Some(match entry_condition(entry) {
            Some(when) => {
                check_condition_refs(when, scope, &place.key("when"), 1, report);
                Facts {
                    size: facts.size.optional(),
                    size_residues: facts.size_residues.union(Residues::ALIGNED),
                    ..facts
                }
            }
            None => facts,
        })
    }

    fn array_facts(
        &self,
        array: &ArrayEntry,
        scope: &Scope,
        place: &Place,
        report: &mut Report,
    ) -> Option<Facts> {
        if array.pointer.is_some() {
            report.error(
                Code::WrongEncoding,
                &place.key("pointer"),
                "binary entries are located with offset_bits, not pointer",
            );
        }
        self.counted_facts(
            array.count.as_ref(),
            &array.element,
            false,
            scope,
            place,
            report,
        )
    }

    /// Facts of an array at `place`, an entry or (`inner`) an array
    /// element, from its elements' and its count. An inner array's count
    /// comes from the entry's container, as the entry's does.
    fn counted_facts(
        &self,
        count: Option<&Count>,
        element: &Element,
        inner: bool,
        scope: &Scope,
        place: &Place,
        report: &mut Report,
    ) -> Option<Facts> {
        let element_place = place.key("element");
        let element = match element {
            Element::Scalar(element) => {
                check_values(
                    element.ty,
                    element.size_bits,
                    element.signed,
                    element.conversion.as_ref(),
                    &element.invalid,
                    &element_place,
                    report,
                );
                self.element_facts(element, &element_place, report)?
            }
            Element::Struct { name } => Facts::of_struct(self.types.get(name.as_str())?),
            Element::Array(nested) => self.counted_facts(
                nested.count.as_ref(),
                &nested.element,
                true,
                scope,
                &element_place,
                report,
            )?,
        };
        if element.size.max == Some(0) {
            report.error(
                Code::FieldSize,
                &place.key("element"),
                "an array element takes at least one bit; decoding refuses an empty one \
                 (empty_element), so an array of them could never be read",
            );
            return None;
        }
        let count_place = place.key("count");
        let (size, max_count) = match count {
            None => {
                report.error(
                    Code::WrongEncoding,
                    &count_place,
                    "binary arrays say how many elements they have: count",
                );
                return None;
            }
            Some(Count::Fixed { count }) => {
                let n = u64::from(*count);
                // No elements read no bits, however many an element can take.
                let max = match n {
                    0 => Some(0),
                    _ => element.size.max.and_then(|m| m.checked_mul(n)),
                };
                (
                    Size {
                        min: element.size.min.saturating_mul(n),
                        max,
                    },
                    Some(n),
                )
            }
            Some(Count::Field(from)) => {
                let max_count = check_from_field(from, "count", scope, &count_place, report)?;
                (
                    Size {
                        min: 0,
                        max: element.size.max.and_then(|m| m.checked_mul(max_count)),
                    },
                    Some(max_count),
                )
            }
            Some(Count::Remaining { .. }) if inner => {
                report.error(
                    Code::ReadsToEnd,
                    &count_place,
                    "an array inside an array has a count, fixed or from a field; only an entry \
                     runs to the end of its container",
                );
                return None;
            }
            Some(Count::Remaining { .. }) => {
                if element.size.min == 0 {
                    report.error(
                        Code::FieldSize,
                        &count_place,
                        "an array that runs to the end of its container needs elements that are \
                         never empty, or it would never end",
                    );
                    return None;
                }
                // A packet ends on a byte, so bits after the last element,
                // short of a byte, would be read as the start of another.
                if !element.size_residues.aligned() {
                    report.error(
                        Code::Alignment,
                        &place.key("element"),
                        "an array that runs to the end of the packet has elements of whole \
                         bytes: the packet ends on a byte, so bits left after the last element \
                         would be read as another",
                    );
                    return None;
                }
                (Size { min: 0, max: None }, None)
            }
        };
        let step = element.size_residues;
        let size_residues = match (count, element.size.exact()) {
            _ if step.aligned() => Residues::ALIGNED,
            (Some(Count::Fixed { count }), Some(bits)) => bits
                .checked_mul(u64::from(*count))
                .map_or(Residues::ANY, Residues::at),
            (_, Some(bits)) => Residues::multiples(bits, max_count),
            (_, None) => Residues::ANY,
        };
        let offsets = Residues::repeated(step, max_count);
        let innermost = match element.element {
            // Its elements are arrays: theirs are the innermost, each
            // starting where its array does, plus its own offset there.
            Some(held) => ElementFacts {
                offsets: offsets.plus(held.offsets),
                levels: held.levels + 1,
                ..held
            },
            None => ElementFacts {
                size: element.size,
                offsets,
                levels: 0,
                needs_byte: element.needs_byte,
                holds_narrow: element.holds_narrow,
                narrow: element.narrow,
                own_narrow: element.own_narrow,
            },
        };
        Some(Facts {
            size,
            present: size,
            size_residues,
            needs_byte: element.needs_byte,
            holds_narrow: false,
            narrow: None,
            own_narrow: None,
            to_end: matches!(count, Some(Count::Remaining { .. })),
            element: Some(innermost),
        })
    }

    fn element_facts(
        &self,
        element: &ScalarElement,
        place: &Place,
        report: &mut Report,
    ) -> Option<Facts> {
        match &element.length {
            Some(ByteLength::Field { .. }) => {
                report.error(
                    Code::ReferenceType,
                    &place.key("length"),
                    "an array element has no fields of its own to take its length from; use a \
                     struct element",
                );
                None
            }
            Some(ByteLength::Remaining { .. }) => {
                report.error(
                    Code::ReadsToEnd,
                    &place.key("length"),
                    "an array element can't read to the end of the container",
                );
                None
            }
            _ => self.scalar_facts(ScalarShape::of_element(element), None, place, report),
        }
    }

    /// Facts of a binary scalar, checking that its size or length suits its
    /// type. `scope` resolves a length taken from an earlier field.
    fn scalar_facts(
        &self,
        shape: ScalarShape,
        scope: Option<&Scope>,
        place: &Place,
        report: &mut Report,
    ) -> Option<Facts> {
        let ScalarShape {
            ty,
            size_bits,
            byte_order,
            signed,
            length,
            text,
        } = shape;
        // The value's own order, when it validly names one. A string's or
        // bytes value's is its size tag's, which has one when it's wider
        // than a byte (decoding.md §2.2).
        let mut own_order = None;
        if let Some(order) = byte_order {
            let order_place = place.key("byte_order");
            let tag_bits = length.and_then(ByteLength::leading_size_bits);
            if matches!(ty, ScalarType::String | ScalarType::Bytes)
                && !tag_bits.is_some_and(|bits| bits > 8)
            {
                let why = match tag_bits {
                    Some(bits) => format!("its {bits}-bit size tag lies inside one byte"),
                    None => "it has no size tag".to_string(),
                };
                report.error(
                    Code::ByteOrder,
                    &order_place,
                    format!(
                        "a {}'s byte order is its size tag's, when the tag is wider than a \
                         byte; {why}",
                        type_name(ty)
                    ),
                );
            } else if ty == ScalarType::Bool {
                report.error(
                    Code::ByteOrder,
                    &order_place,
                    "only uint, int and float values, and strings' and bytes' size tags wider \
                     than a byte, have a byte order; this one is bool",
                );
            } else if Some(order) == self.byte_order {
                report.error(
                    Code::ExplicitDefault,
                    &order_place,
                    format!(
                        "{} is the family's byte order, the default; omit byte_order",
                        order_name(order)
                    ),
                );
            } else {
                own_order = Some(order);
            }
        }
        if text.is_some() && ty != ScalarType::String {
            report.error(
                Code::FieldSize,
                &place.key("text"),
                "only string fields have a text encoding",
            );
        }
        match signed {
            Some(_) if ty != ScalarType::Int => report.error(
                Code::FieldSize,
                &place.key("signed"),
                format!(
                    "only int values have a signed form; this one is {}",
                    type_name(ty)
                ),
            ),
            Some(Signed::TwosComplement) => report.error(
                Code::ExplicitDefault,
                &place.key("signed"),
                "two's complement is the default; omit signed",
            ),
            _ => {}
        }
        if let ScalarType::String | ScalarType::Bytes = ty {
            if size_bits.is_some() {
                report.error(
                    Code::FieldSize,
                    &place.key("size_bits"),
                    "strings and bytes are sized by length in bytes, not size_bits",
                );
            }
            let length_place = place.key("length");
            let size = match length {
                None => {
                    report.error(
                        Code::FieldSize,
                        &length_place,
                        "strings and bytes say their length",
                    );
                    return None;
                }
                Some(
                    length @ ByteLength::Fixed {
                        bytes, terminator, ..
                    },
                ) => {
                    if *bytes == 0 && terminator.is_some() {
                        report.error(
                            Code::FieldSize,
                            &length_place.key("terminator"),
                            "an empty buffer holds no value to end; leave out its terminator",
                        );
                    }
                    check_buffer(length, &length_place, report);
                    Size::fixed(u64::from(*bytes) * 8)
                }
                Some(length @ ByteLength::Field { from, .. }) => {
                    check_buffer(length, &length_place, report);
                    let scope = scope?;
                    let max = check_from_field(from, "length", scope, &length_place, report)?;
                    Size {
                        min: 0,
                        max: max.checked_mul(8),
                    }
                }
                Some(ByteLength::Terminator { .. }) => Size { min: 8, max: None },
                Some(ByteLength::Remaining { .. }) => Size { min: 0, max: None },
            };
            return Some(Facts {
                needs_byte: true,
                ..Facts::plain(size, Residues::ALIGNED)
            });
        }
        if length.is_some() {
            report.error(
                Code::FieldSize,
                &place.key("length"),
                "only strings and bytes have a length; numbers have size_bits",
            );
        }
        // In one bit, sign-magnitude and ones' complement hold only zero.
        let two_zeros = ty == ScalarType::Int
            && matches!(signed, Some(Signed::SignMagnitude | Signed::OnesComplement));
        let (allowed, rule) = match ty {
            ScalarType::Float => (matches!(size_bits, Some(32 | 64)), "32 or 64"),
            ScalarType::Bool => (size_bits == Some(1), "1"),
            _ if two_zeros => (size_bits.is_some_and(|s| (2..=64).contains(&s)), "2 to 64"),
            _ => (size_bits.is_some_and(|s| (1..=64).contains(&s)), "1 to 64"),
        };
        let bits = match size_bits {
            Some(bits) if allowed => u64::from(bits),
            _ => {
                let shown = size_bits.map_or("no size".to_string(), |s| format!("{s} bits"));
                let what = match signed {
                    Some(Signed::SignMagnitude) if two_zeros => "sign-magnitude int",
                    Some(Signed::OnesComplement) if two_zeros => "ones' complement int",
                    _ => type_name(ty),
                };
                report.error(
                    Code::FieldSize,
                    &place.key("size_bits"),
                    format!("a {what} field has {rule} bits, not {shown}"),
                );
                return None;
            }
        };
        // Only numbers have a byte order (decoding.md §2.1): a bool reads
        // the same wherever it sits.
        let runs_on = ty == ScalarType::Bool || self.order(byte_order).is_none_or(Order::runs_on);
        let whole_bytes = bits % 8 == 0;
        if !runs_on && bits > 8 && !whole_bytes {
            report.error(
                Code::Alignment,
                &place.key("size_bits"),
                format!(
                    "a {} value wider than a byte is whole bytes{}; {bits} bits isn't",
                    self.whole_order(),
                    self.in_bit_order()
                ),
            );
        }
        Some(Facts {
            needs_byte: !runs_on && whole_bytes,
            narrow: (!runs_on && bits < 8).then_some(bits),
            own_narrow: (own_order.is_some() && bits <= 8).then_some(bits),
            ..Facts::plain(Size::fixed(bits), Residues::at(bits))
        })
    }

    /// Every possible start must suit what the entry holds.
    fn check_alignment(
        &self,
        name: &str,
        facts: &Facts,
        start: Residues,
        place: &Place,
        report: &mut Report,
    ) {
        let not_on_byte = |what: &str| {
            format!(
                "{name} holds {what}, which start on a byte, but it can start at bit {} of a byte",
                start.iter().find(|r| *r != 0).unwrap_or(0)
            )
        };
        if facts.needs_byte && !start.aligned() {
            report.error(
                Code::Alignment,
                place,
                not_on_byte(&format!(
                    "strings, bytes, whole-byte {} values, an align or structs of them",
                    self.whole_order()
                )),
            );
            return;
        }
        if facts.to_end && !start.aligned() {
            report.error(
                Code::Alignment,
                place,
                format!(
                    "{name} runs to the end of the packet, which ends on a byte, so it starts on \
                     one, but it can start at bit {} of a byte",
                    start.iter().find(|r| *r != 0).unwrap_or(0)
                ),
            );
            return;
        }
        if facts.holds_narrow && !start.aligned() {
            report.error(
                Code::Alignment,
                place,
                format!(
                    "{name} holds a value narrower than a byte whose place within a byte matters \
                     (a {} one{}, or one with its own byte_order), so it starts on a byte, but \
                     it can start at bit {} of a byte",
                    self.whole_order(),
                    self.in_bit_order(),
                    start.iter().find(|r| *r != 0).unwrap_or(0)
                ),
            );
            return;
        }
        if let Some(bits) = facts.narrow
            && let Some(r) = start.iter().find(|r| r + bits > 8)
        {
            report.error(
                Code::Alignment,
                place,
                format!(
                    "a {} value narrower than a byte fits inside one byte{}; {name} ({bits} bits) \
                     can start at bit {r} of a byte",
                    self.whole_order(),
                    self.in_bit_order()
                ),
            );
            return;
        }
        if let Some(bits) = facts.own_narrow
            && start.iter().all(|r| r + bits <= 8)
        {
            report.error(
                Code::ByteOrder,
                &place.key("byte_order"),
                format!(
                    "{name} always fits inside one byte, where byte order doesn't apply; omit \
                     byte_order"
                ),
            );
            return;
        }
        if let Some(element) = facts.element {
            // Element k starts at the array's start plus k element sizes,
            // for k below the count; in an array of arrays, each inner
            // array's elements likewise from where it starts.
            let element_starts = start.plus(element.offsets);
            let size = element.size;
            let elements = if element.levels == 0 {
                "elements"
            } else {
                "innermost elements"
            };
            if (element.needs_byte || element.holds_narrow) && !element_starts.aligned() {
                let sizes = if element.levels == 0 {
                    "the element size must be whole bytes (it is"
                } else {
                    "they and the arrays holding them must be whole bytes (an innermost element \
                     is"
                };
                report.error(
                    Code::Alignment,
                    place,
                    format!(
                        "{name}'s {elements} must each start on a byte, so {sizes} {} to {} bits)",
                        size.min,
                        size.max.map_or("unbounded".to_string(), |m| m.to_string())
                    ),
                );
            } else if let Some(bits) = element.narrow
                && let Some(r) = element_starts.iter().find(|r| r + bits > 8)
            {
                report.error(
                    Code::Alignment,
                    place,
                    format!(
                        "{name}'s {} {bits}-bit {elements} must each fit inside one byte{}, but \
                         one can start at bit {r} of a byte",
                        self.whole_order(),
                        self.in_bit_order()
                    ),
                );
            } else if let Some(bits) = element.own_narrow
                && element_starts.iter().all(|r| r + bits <= 8)
            {
                let mut order_place = place.key("element");
                for _ in 0..element.levels {
                    order_place = order_place.key("element");
                }
                report.error(
                    Code::ByteOrder,
                    &order_place.key("byte_order"),
                    format!(
                        "{name}'s {elements} always fit inside one byte, where byte order \
                         doesn't apply; omit byte_order"
                    ),
                );
            }
        }
    }

    fn check_json_entry(&self, entry: &Entry, scope: &Scope, place: &Place, report: &mut Report) {
        let wrong = |report: &mut Report, key: &str, message: &str| {
            report.error(Code::WrongEncoding, &place.key(key), message.to_string());
        };
        let binary_only = "self-describing entries are located with pointer; offset_bits, \
                           size_bits, byte_order, signed, length and count only apply to binary \
                           payloads";
        let needs_pointer = "self-describing entries say where they are: pointer";
        match entry {
            Entry::Padding(_) => report.error(
                Code::WrongEncoding,
                place,
                "padding only applies to binary payloads",
            ),
            Entry::Align(_) => report.error(
                Code::WrongEncoding,
                place,
                "an align only applies to binary payloads",
            ),
            Entry::Checksum(_) => report.error(
                Code::WrongEncoding,
                place,
                "checksums only apply to binary payloads",
            ),
            Entry::Field(field) => {
                if field.pointer.is_none() {
                    wrong(report, "pointer", needs_pointer);
                }
                for (present, key) in [
                    (field.offset_bits.is_some(), "offset_bits"),
                    (field.size_bits.is_some(), "size_bits"),
                    (field.byte_order.is_some(), "byte_order"),
                    (field.signed.is_some(), "signed"),
                    (field.length.is_some(), "length"),
                ] {
                    if present {
                        wrong(report, key, binary_only);
                    }
                }
                if field.text.is_some() {
                    wrong(
                        report,
                        "text",
                        "text encodings only apply to binary strings",
                    );
                }
                if field.ty == ScalarType::Bytes {
                    wrong(report, "type", "bytes fields only apply to binary payloads");
                }
                check_values(
                    field.ty,
                    None,
                    None,
                    field.conversion.as_ref(),
                    scope.sentinels(&field.invalid),
                    place,
                    report,
                );
            }
            Entry::Array(array) => {
                if array.pointer.is_none() {
                    wrong(report, "pointer", needs_pointer);
                }
                if array.offset_bits.is_some() {
                    wrong(report, "offset_bits", binary_only);
                }
                if array.count.is_some() {
                    wrong(report, "count", binary_only);
                }
                // An array of arrays: each inner array is as long as the
                // document says.
                let mut element = &array.element;
                let mut element_place = place.key("element");
                while let Element::Array(inner) = element {
                    if inner.count.is_some() {
                        report.error(
                            Code::WrongEncoding,
                            &element_place.key("count"),
                            binary_only,
                        );
                    }
                    element = &inner.element;
                    element_place = element_place.key("element");
                }
                if let Element::Scalar(element) = element {
                    if element.size_bits.is_some()
                        || element.byte_order.is_some()
                        || element.signed.is_some()
                        || element.length.is_some()
                    {
                        report.error(Code::WrongEncoding, &element_place, binary_only);
                    }
                    // Earlier releases accepted it and ignored it, so an
                    // element with it means what one without it does:
                    // building refuses the second spelling, and a store
                    // that has it still opens (compatibility.md §7).
                    if element.text.is_some() {
                        report.build_refusal(
                            Code::WrongEncoding,
                            &element_place.key("text"),
                            "text encodings only apply to binary strings",
                        );
                    }
                    if element.ty == ScalarType::Bytes {
                        report.error(
                            Code::WrongEncoding,
                            &element_place.key("type"),
                            "bytes only apply to binary payloads",
                        );
                    }
                    check_values(
                        element.ty,
                        None,
                        None,
                        element.conversion.as_ref(),
                        &element.invalid,
                        &element_place,
                        report,
                    );
                }
            }
            Entry::Struct(entry) => {
                if entry.pointer.is_none() {
                    wrong(report, "pointer", needs_pointer);
                }
                if entry.offset_bits.is_some() {
                    wrong(report, "offset_bits", binary_only);
                }
            }
        }
        if let Some(when) = entry_condition(entry) {
            check_condition_refs(when, scope, &place.key("when"), 1, report);
        }
    }
}

/// A scalar's type and how it's sized, from a field or an array element.
#[derive(Clone, Copy)]
struct ScalarShape<'a> {
    ty: ScalarType,
    size_bits: Option<u32>,
    byte_order: Option<ByteOrder>,
    signed: Option<Signed>,
    length: Option<&'a ByteLength>,
    text: Option<TextEncoding>,
}

impl<'a> ScalarShape<'a> {
    fn of_field(field: &'a Field) -> Self {
        ScalarShape {
            ty: field.ty,
            size_bits: field.size_bits,
            byte_order: field.byte_order,
            signed: field.signed,
            length: field.length.as_ref(),
            text: field.text,
        }
    }

    fn of_element(element: &'a ScalarElement) -> Self {
        ScalarShape {
            ty: element.ty,
            size_bits: element.size_bits,
            byte_order: element.byte_order,
            signed: element.signed,
            length: element.length.as_ref(),
            text: element.text,
        }
    }
}

fn remember<'a>(entry: &'a Entry, scope: &mut Scope<'a>) {
    if let Entry::Field(field) = entry {
        scope.earlier.insert(
            &field.name,
            Earlier {
                field,
                // An optional field may be missing, so references treat it
                // like a conditional one.
                conditional: field.when.is_some() || field.optional == Some(true),
            },
        );
    }
}

/// Each field's `invalid_when` (IR 2.6) reads fields of its own container
/// as a `when` does, but wherever they are in it, itself among them, since
/// it's worked out once the whole container is read (`decoding.md` §7.2).
/// A field that may be absent may still read itself: where it's absent,
/// it has no reading to mark.
fn check_invalid_when(entries: &[Entry], place: &Place, report: &mut Report) {
    let mut scope = Scope {
        earlier: BTreeMap::new(),
        all: BTreeSet::new(),
        command: false,
    };
    for entry in entries {
        remember(entry, &mut scope);
    }
    for (index, entry) in entries.iter().enumerate() {
        let Entry::Field(field) = entry else {
            continue;
        };
        let Some(condition) = &field.invalid_when else {
            continue;
        };
        let itself = Earlier {
            field,
            conditional: false,
        };
        let held = scope.earlier.insert(&field.name, itself);
        let at = entry_place(place, index, entry).key("invalid_when");
        check_condition_refs(condition, &scope, &at, 1, report);
        if let Some(held) = held {
            scope.earlier.insert(&field.name, held);
        }
    }
}

/// `optional` is for self-describing payloads, whose members can be
/// missing, and is only ever spelled `true`.
fn check_optional(entry: &Entry, binary: bool, place: &Place, report: &mut Report) {
    let optional = match entry {
        Entry::Field(field) => field.optional,
        Entry::Array(array) => array.optional,
        Entry::Struct(inner) => inner.optional,
        Entry::Padding(_) | Entry::Align(_) | Entry::Checksum(_) => None,
    };
    match optional {
        Some(false) => report.error(
            Code::ExplicitDefault,
            &place.key("optional"),
            "optional: false is the default; omit it",
        ),
        Some(true) if binary => report.error(
            Code::WrongEncoding,
            &place.key("optional"),
            "a binary entry is always there unless a condition says otherwise; optional only \
             applies to self-describing payloads, whose members can be missing",
        ),
        _ => {}
    }
}

fn entry_place(container: &Place, index: usize, entry: &Entry) -> Place {
    let (label, name) = match entry {
        Entry::Field(field) => ("field", field.name.as_str()),
        Entry::Array(array) => ("array", array.name.as_str()),
        Entry::Struct(entry) => ("struct", entry.name.as_str()),
        Entry::Checksum(checksum) => ("checksum", checksum.name.as_str()),
        Entry::Padding(_) => ("padding", ""),
        Entry::Align(_) => ("align", ""),
    };
    container.item("entries", index, label, name)
}

fn entry_name(entry: &Entry) -> Option<&str> {
    match entry {
        Entry::Field(field) => Some(&field.name),
        Entry::Array(array) => Some(&array.name),
        Entry::Struct(entry) => Some(&entry.name),
        Entry::Checksum(checksum) => Some(&checksum.name),
        Entry::Padding(_) | Entry::Align(_) => None,
    }
}

/// An entry as messages name it.
fn entry_label(entry: &Entry) -> &str {
    match entry {
        Entry::Padding(_) => "padding",
        Entry::Align(_) => "an align",
        _ => entry_name(entry).unwrap_or_default(),
    }
}

fn entry_condition(entry: &Entry) -> Option<&Condition> {
    match entry {
        Entry::Field(field) => field.when.as_ref(),
        Entry::Array(array) => array.when.as_ref(),
        Entry::Struct(entry) => entry.when.as_ref(),
        Entry::Padding(padding) => padding.when.as_ref(),
        Entry::Align(_) | Entry::Checksum(_) => None,
    }
}

fn explicit_offset(entry: &Entry) -> Option<u64> {
    match entry {
        Entry::Field(field) => field.offset_bits,
        Entry::Array(array) => array.offset_bits,
        Entry::Struct(entry) => entry.offset_bits,
        Entry::Padding(padding) => padding.offset_bits,
        Entry::Align(_) => None,
        Entry::Checksum(checksum) => checksum.offset_bits,
    }
    .map(u64::from)
}

/// A buffer's value ends at a terminator or follows a size tag, not both,
/// and a tag is whole bytes, 8 to 64 bits, inside a fixed buffer
/// (decoding.md §2.2).
fn check_buffer(length: &ByteLength, place: &Place, report: &mut Report) {
    let Some(bits) = length.leading_size_bits() else {
        return;
    };
    let tag_place = place.key("leading_size_bits");
    if length.buffer_terminator().is_some() {
        report.error(
            Code::FieldSize,
            &tag_place,
            "a buffer's value ends at a terminator or follows a size tag, not both",
        );
    }
    if !bits.is_multiple_of(8) || !(8..=64).contains(&bits) {
        report.error(
            Code::FieldSize,
            &tag_place,
            format!("a size tag is whole bytes, 8 to 64 bits, not {bits}"),
        );
    } else if let ByteLength::Fixed { bytes, .. } = length
        && u64::from(*bytes) * 8 < u64::from(bits)
    {
        report.error(
            Code::FieldSize,
            &tag_place,
            format!("a {bits}-bit size tag doesn't fit a buffer of {bytes} bytes"),
        );
    }
}

pub(super) fn type_name(ty: ScalarType) -> &'static str {
    match ty {
        ScalarType::Uint => "uint",
        ScalarType::Int => "int",
        ScalarType::Float => "float",
        ScalarType::Bool => "bool",
        ScalarType::String => "string",
        ScalarType::Bytes => "bytes",
    }
}

fn order_name(order: ByteOrder) -> &'static str {
    match order {
        ByteOrder::Big => "big",
        ByteOrder::Little => "little",
    }
}

/// Unconditional pairs from different runs must not overlap; a pair with a
/// conditional entry may overlap only if both are conditional or one region
/// contains the other. Each entry is reported once, at the later-listed
/// entry of its first conflict.
fn report_overlaps(entries: &[Entry], extents: &[Extent], container: &Place, report: &mut Report) {
    let mut conflicts: BTreeMap<usize, usize> = BTreeMap::new();
    let mut record = |a: &Extent, b: &Extent| {
        let (earlier, later) = if a.index < b.index { (a, b) } else { (b, a) };
        conflicts.entry(later.index).or_insert(earlier.index);
    };

    // Unconditional pairs, in one sweep by start: an extent overlaps some
    // earlier-starting extent of another run exactly when the furthest end
    // among those runs passes its start. Keep the furthest end overall and
    // the furthest from any other run.
    let mut unconditional: Vec<&Extent> = extents.iter().filter(|e| !e.conditional).collect();
    unconditional.sort_by_key(|e| (e.start, e.index));
    let mut best: Option<&Extent> = None;
    let mut second: Option<&Extent> = None;
    for &extent in &unconditional {
        let rival = match best {
            Some(b) if b.run != extent.run => Some(b),
            _ => second,
        };
        if let Some(rival) = rival
            && rival.end() > extent.start
        {
            record(rival, extent);
        }
        match best {
            Some(b) if b.end() >= extent.end() => {
                if b.run != extent.run && second.is_none_or(|s| s.end() < extent.end()) {
                    second = Some(extent);
                }
            }
            _ => {
                if let Some(b) = best
                    && b.run != extent.run
                {
                    second = Some(b);
                }
                best = Some(extent);
            }
        }
    }

    // Pairs with a conditional entry: few in practice, checked directly.
    for conditional in extents.iter().filter(|e| e.conditional) {
        for other in extents {
            if other.index == conditional.index || other.run == conditional.run {
                continue;
            }
            let allowed = other.conditional
                || conditional.surely_contains(other)
                || other.surely_contains(conditional);
            if !allowed && conditional.overlaps(other) {
                record(conditional, other);
            }
        }
    }

    let by_index: BTreeMap<usize, &Extent> = extents.iter().map(|e| (e.index, e)).collect();
    for (later, earlier) in conflicts {
        let (a, b) = (by_index[&earlier], by_index[&later]);
        let verb = if a.exact && b.exact {
            "overlaps"
        } else {
            "can overlap"
        };
        let earlier_name = entry_label(&entries[earlier]);
        let later_name = entry_label(&entries[later]);
        report.error(
            Code::Overlap,
            &entry_place(container, later, &entries[later]),
            format!("{later_name} {verb} {earlier_name}: they can read the same bits"),
        );
    }
}

/// A checksum covers at least one byte before its own start, from
/// `from_bits` or the packet's start, wherever the entries before it put
/// it: `from_bits` is below the earliest bit it can start at
/// (decoding.md §5.6). Every release refused a `from_bits` past the
/// checksum's own `offset_bits`, which set.rs reports with its other
/// rules, in a stored build too. The rest of the rule came later, and a
/// store an earlier release built with what it refuses is read as written
/// (`compatibility.md` §7): a checksum of no bytes, or `invalid_layout` for
/// a message where it starts before `from_bits`.
fn check_coverage(
    checksum: &ChecksumEntry,
    (earliest, latest): (u64, Option<u64>),
    place: &Place,
    report: &mut Report,
) {
    let from = checksum.from_bits.map_or(0, u64::from);
    let past_offset = checksum
        .offset_bits
        .is_some_and(|offset| from > u64::from(offset));
    if from < earliest || past_offset {
        return;
    }
    let start = if latest == Some(earliest) {
        format!("its own start (bit {earliest})")
    } else {
        format!("its own start, which can be bit {earliest}")
    };
    match checksum.from_bits {
        Some(_) => report.build_refusal(
            Code::Checksum,
            &place.key("from_bits"),
            format!(
                "a checksum covers at least one byte before {start}, so from_bits can't be {from}"
            ),
        ),
        None => report.build_refusal(
            Code::Checksum,
            place,
            format!(
                "a checksum covers at least one byte before {start}, counted from the packet's \
                 start without from_bits"
            ),
        ),
    }
}

/// A count or length taken from an earlier field: it must be an
/// unconditional unsigned integer decoded before this entry. Returns the
/// largest value it can produce, or `None` after reporting why not.
fn check_from_field(
    from: &FromField,
    what: &str,
    scope: &Scope,
    place: &Place,
    report: &mut Report,
) -> Option<u64> {
    if !check_scale(from, place, report) {
        return None;
    }
    let field_place = place.key("field");
    let earlier = lookup(&from.field, scope, &field_place, report)?;
    let field = earlier.field;
    if field.ty != ScalarType::Uint || earlier.conditional {
        report.error(
            Code::ReferenceType,
            &field_place,
            format!(
                "a {what} comes from an unconditional unsigned integer field; {} is {}",
                field.name,
                if earlier.conditional {
                    "conditional, so it may be absent".to_string()
                } else {
                    format!("a {} field", type_name(field.ty))
                }
            ),
        );
        return None;
    }
    let bits = field.size_bits.filter(|s| (1..=64).contains(s))?;
    let max_raw = if bits == 64 {
        u64::MAX
    } else {
        (1_u64 << bits) - 1
    };
    from.max_value(max_raw)
}

/// A count's or length's `multiply` and `add`: `multiply` at least 1,
/// neither spelling its default, `add` a safe integer. False when
/// `multiply` is 0, which leaves nothing to work out.
pub(super) fn check_scale(from: &FromField, place: &Place, report: &mut Report) -> bool {
    match from.multiply {
        Some(0) => {
            report.error(
                Code::FieldSize,
                &place.key("multiply"),
                "multiply is at least 1",
            );
            return false;
        }
        Some(1) => report.error(
            Code::ExplicitDefault,
            &place.key("multiply"),
            "1 is the default multiply; omit it",
        ),
        _ => {}
    }
    match from.add {
        Some(0) => report.error(
            Code::ExplicitDefault,
            &place.key("add"),
            "0 is the default add; omit it",
        ),
        Some(add) => check_int(add, "add", &place.key("add"), report),
        None => {}
    }
    true
}

fn lookup<'s>(
    name: &str,
    scope: &'s Scope,
    place: &Place,
    report: &mut Report,
) -> Option<&'s Earlier<'s>> {
    match scope.earlier.get(name) {
        Some(earlier) => Some(earlier),
        None if scope.all.contains(name) => {
            report.error(
                Code::ForwardReference,
                place,
                format!(
                    "{name} is decoded after this entry; a reference can only use entries \
                     decoded before it"
                ),
            );
            None
        }
        None => {
            report.error(
                Code::UnknownEntry,
                place,
                format!("there is no field {name} in this container"),
            );
            None
        }
    }
}

/// References in a condition: earlier, unconditional fields of a type the
/// comparison suits, with values the field can hold.
fn check_condition_refs(
    condition: &Condition,
    scope: &Scope,
    place: &Place,
    depth: usize,
    report: &mut Report,
) {
    if depth > MAX_NESTING {
        return;
    }
    let field_ref = |name: &str, report: &mut Report| -> Option<&Field> {
        let earlier = lookup(name, scope, &place.key("field"), report)?;
        if earlier.conditional {
            report.error(
                Code::ReferenceType,
                &place.key("field"),
                format!(
                    "{name} is conditional, so it may be absent; conditions use fields that are \
                     always there (a conditional struct with unconditional fields inside works)"
                ),
            );
            return None;
        }
        // It always holds "", so a condition on it always gives one answer,
        // and an element whose only other entries are conditional on it
        // could take no bits (decoding.md §5.4, §5.5).
        if let Some(ByteLength::Fixed { bytes: 0, .. }) = earlier.field.length {
            report.error(
                Code::ReferenceType,
                &place.key("field"),
                format!(
                    "{name} has a fixed length of 0, so it's always empty and a condition on it \
                     always gives the same answer"
                ),
            );
            return None;
        }
        Some(earlier.field)
    };
    match condition {
        Condition::Compare { field, op, value } => {
            let Some(field) = field_ref(field, report) else {
                return;
            };
            let ordering = !matches!(op, CompareOp::Eq | CompareOp::Ne);
            let mask = matches!(op, CompareOp::MaskAny | CompareOp::MaskAll);
            let suits = match field.ty {
                ScalarType::Uint => true,
                ScalarType::Int => !mask,
                ScalarType::Bool | ScalarType::String => !ordering,
                ScalarType::Float | ScalarType::Bytes => false,
            };
            if !suits {
                report.error(
                    Code::ReferenceType,
                    &place.key("op"),
                    format!(
                        "this comparison doesn't apply to {} field {}: conditions compare integer, \
                         bool or string fields, masks need unsigned integers, and ordering needs \
                         numbers",
                        type_name(field.ty),
                        field.name
                    ),
                );
                return;
            }
            check_condition_value(field, value, &place.key("value"), report);
        }
        Condition::In { field, values } => {
            let Some(field) = field_ref(field, report) else {
                return;
            };
            if matches!(field.ty, ScalarType::Float | ScalarType::Bytes) {
                report.error(
                    Code::ReferenceType,
                    &place.key("field"),
                    format!(
                        "conditions compare integer, bool or string fields; {} is a {} field",
                        field.name,
                        type_name(field.ty)
                    ),
                );
                return;
            }
            for (index, value) in values.iter().enumerate() {
                check_condition_value(field, value, &place.at("values", index), report);
            }
        }
        Condition::All { conditions } | Condition::Any { conditions } => {
            for (index, inner) in conditions.iter().enumerate() {
                check_condition_refs(
                    inner,
                    scope,
                    &place.at("conditions", index),
                    depth + 1,
                    report,
                );
            }
        }
        Condition::Not { condition } => {
            check_condition_refs(condition, scope, &place.key("condition"), depth + 1, report)
        }
    }
}

fn check_condition_value(field: &Field, value: &Scalar, place: &Place, report: &mut Report) {
    match (field.ty, value) {
        (ScalarType::String, Scalar::Str(_)) => {}
        (ScalarType::String, Scalar::Int(_)) => report.error(
            Code::ReferenceType,
            place,
            format!(
                "{} is a string field, so it compares with strings",
                field.name
            ),
        ),
        _ => {
            check_integer_spelling(value, "condition value", place, report);
            match (
                integer_value(value),
                integer_range(field.ty, field.size_bits, field.signed),
            ) {
                (None, _) => report.error(
                    Code::ReferenceType,
                    place,
                    format!(
                        "{} holds integers, so it compares with integers",
                        field.name
                    ),
                ),
                (Some(n), Some((low, high))) if !(low..=high).contains(&n) => report.error(
                    Code::ValueRange,
                    place,
                    format!(
                        "{} holds {low} to {high}, so it can never be {n}",
                        field.name
                    ),
                ),
                _ => {}
            }
        }
    }
}

/// Conversions and sentinel values that suit a field's type and range.
fn check_values(
    ty: ScalarType,
    size_bits: Option<u32>,
    signed: Option<Signed>,
    conversion: Option<&Conversion>,
    invalid: &[Scalar],
    place: &Place,
    report: &mut Report,
) {
    let numeric = matches!(ty, ScalarType::Uint | ScalarType::Int | ScalarType::Float);
    let integer = matches!(ty, ScalarType::Uint | ScalarType::Int);
    let range = integer_range(ty, size_bits, signed);
    if let Some(conversion) = conversion {
        let conversion_place = place.key("conversion");
        match conversion {
            Conversion::Linear { .. }
            | Conversion::Poly { .. }
            | Conversion::Table { .. }
            | Conversion::Spline { .. }
            | Conversion::Piecewise { .. }
                if !numeric =>
            {
                report.error(
                    Code::ConversionType,
                    &conversion_place,
                    format!(
                        "linear, poly, table, spline and piecewise conversions need a number, \
                         not a {} field",
                        type_name(ty)
                    ),
                )
            }
            Conversion::States { .. } if !integer => report.error(
                Code::ConversionType,
                &conversion_place,
                format!(
                    "a states conversion needs an integer field, not a {} field",
                    type_name(ty)
                ),
            ),
            Conversion::Time {
                epoch,
                scale,
                unit,
                fraction_bits,
            } => {
                let counts = epoch.is_some() || scale.is_some() || unit.is_some();
                if counts && !numeric {
                    report.error(
                        Code::ConversionType,
                        &conversion_place,
                        format!(
                            "a time conversion that counts needs a number, not a {} field",
                            type_name(ty)
                        ),
                    );
                } else if !counts && ty != ScalarType::String {
                    report.error(
                        Code::ConversionType,
                        &conversion_place,
                        format!(
                            "a time conversion of text needs a string field, not a {} field",
                            type_name(ty)
                        ),
                    );
                } else if ty == ScalarType::Float && fraction_bits.is_some() {
                    report.error(
                        Code::ConversionType,
                        &conversion_place.key("fraction_bits"),
                        "a float count holds its own fraction, so it has no fraction_bits",
                    );
                }
            }
            Conversion::States { states } => {
                if let Some((low, high)) = range {
                    for (index, state) in states.iter().enumerate() {
                        // A raw value that isn't an integer is reported
                        // with the set's conversions.
                        let Some(raw) = integer_value(&state.raw) else {
                            continue;
                        };
                        if !(low..=high).contains(&raw) {
                            report.error(
                                Code::ValueRange,
                                &conversion_place.at("states", index),
                                format!(
                                    "raw value {raw} can never come from this field ({low} to \
                                     {high})"
                                ),
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }
    for (index, value) in invalid.iter().enumerate() {
        let value_place = place.at("invalid", index);
        // A number beyond ±(2^53 - 1) is already reported as unsafe.
        if let Scalar::Int(n) = value
            && n.unsigned_abs() > MAX_SAFE_INTEGER as u64
        {
            continue;
        }
        match ty {
            ScalarType::String => {
                if matches!(value, Scalar::Int(_)) {
                    report.error(
                        Code::ValueRange,
                        &value_place,
                        "a string field's invalid values are strings",
                    );
                }
            }
            ScalarType::Uint | ScalarType::Int | ScalarType::Float => {
                check_integer_spelling(value, "invalid value", &value_place, report);
                match (integer_value(value), range) {
                    (None, _) => report.error(
                        Code::ValueRange,
                        &value_place,
                        "a numeric field's invalid values are integers",
                    ),
                    (Some(n), Some((low, high))) if !(low..=high).contains(&n) => report.error(
                        Code::ValueRange,
                        &value_place,
                        format!(
                            "invalid value {n} can never come from this field ({low} to {high})"
                        ),
                    ),
                    _ => {}
                }
            }
            ScalarType::Bool | ScalarType::Bytes => {
                report.error(
                    Code::ValueRange,
                    &value_place,
                    format!(
                        "invalid values apply to numeric and string fields, not {}",
                        type_name(ty)
                    ),
                );
                break;
            }
        }
    }
}

/// The raw values an integer or bool field can hold, when its size is known.
pub(super) fn integer_range(
    ty: ScalarType,
    size_bits: Option<u32>,
    signed: Option<Signed>,
) -> Option<(i128, i128)> {
    if ty == ScalarType::Bool {
        return Some((0, 1));
    }
    let bits = size_bits.filter(|s| (1..=64).contains(s))?;
    match ty {
        ScalarType::Uint | ScalarType::Int => IntForm::of(ty, signed).map(|form| form.range(bits)),
        _ => None,
    }
}

/// The entry of a packet that reads to the end, with the entries after it,
/// which sit at the end (IR 2.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Trailing {
    /// The index of the entry that reads to the end.
    pub(crate) index: usize,
    /// The bits the entries after it take: where it stops, counted back
    /// from the packet's end. 0 when nothing follows it.
    pub(crate) bits: u64,
}

/// The packet's entry that reads to the end and the bits after it, with
/// struct types' exact sizes in `type_sizes`; `None` when no entry reads
/// to the end, or when an entry after it has no exact size (validation
/// refuses that).
pub(crate) fn trailing(entries: &[Entry], type_sizes: &BTreeMap<&str, u64>) -> Option<Trailing> {
    let index = entries.iter().position(reads_to_end)?;
    let bits = entries
        .iter()
        .skip(index + 1)
        .try_fold(0_u64, |sum, entry| {
            sum.checked_add(exact_size(entry, type_sizes)?)
        })?;
    Some(Trailing { index, bits })
}

/// The bit offset of each entry where it is *static*, as
/// `spec/decoding.md` §5.2 defines it: an explicit `offset_bits`, the first
/// entry, or an entry after one that ends at one ([`static_end`], with
/// struct types' sizes in `type_sizes`).
/// Identification compares field keys by this position, and decoding
/// verifies checksums at one first, so every implementation must compute
/// it the same way.
pub(crate) fn static_offsets(
    entries: &[Entry],
    type_sizes: &BTreeMap<&str, u64>,
) -> Vec<Option<u64>> {
    let mut cursor = Some(0_u64);
    entries
        .iter()
        .map(|entry| {
            let offset = explicit_offset(entry).or(cursor);
            cursor = offset.and_then(|offset| static_end(entry, offset, type_sizes));
            offset
        })
        .collect()
}

/// Where an entry at the static offset `offset` ends, when no message can
/// change it: past its exact size, or for an align, at the next byte. An
/// end that doesn't fit in 64 bits is unknown, not wrapped.
fn static_end(entry: &Entry, offset: u64, type_sizes: &BTreeMap<&str, u64>) -> Option<u64> {
    let size = match entry {
        Entry::Align(_) => left_of_byte(offset),
        _ => exact_size(entry, type_sizes)?,
    };
    offset.checked_add(size)
}

/// Exact sizes of struct types, smallest nesting first, for
/// [`static_offsets`]. A type has an exact size when every entry has a
/// static offset and end; its size is then its furthest end.
pub(super) fn exact_type_sizes<'a>(
    types: &'a BTreeMap<String, StructType>,
    heights: &BTreeMap<&str, usize>,
) -> BTreeMap<&'a str, u64> {
    let mut order: Vec<(&String, &StructType)> = types.iter().collect();
    order.sort_by_key(|(name, _)| heights.get(name.as_str()).copied().unwrap_or(0));
    let mut sizes: BTreeMap<&str, u64> = BTreeMap::new();
    for (name, struct_type) in order {
        let offsets = static_offsets(&struct_type.entries, &sizes);
        let ends: Option<Vec<u64>> = struct_type
            .entries
            .iter()
            .zip(offsets)
            .map(|(entry, offset)| static_end(entry, offset?, &sizes))
            .collect();
        if let Some(end) = ends.and_then(|ends| ends.into_iter().max()) {
            sizes.insert(name, end);
        }
    }
    sizes
}

/// Size in bits when it can't vary between messages, wherever the entry is.
/// A conditional entry may be absent, so its size varies, and an align's
/// depends on where it starts ([`static_end`]).
pub(crate) fn exact_size(entry: &Entry, type_sizes: &BTreeMap<&str, u64>) -> Option<u64> {
    match entry {
        Entry::Field(field) if field.when.is_none() => {
            simple_size(field.ty, field.size_bits, field.length.as_ref())
        }
        Entry::Padding(padding) if padding.when.is_none() => Some(u64::from(padding.size_bits)),
        Entry::Array(array) if array.when.is_none() => {
            counted_size(array.count.as_ref(), &array.element, type_sizes)
        }
        Entry::Struct(entry) if entry.when.is_none() => {
            type_sizes.get(entry.struct_type.as_str()).copied()
        }
        Entry::Checksum(checksum) => Some(u64::from(checksum.algorithm.width_bits())),
        _ => None,
    }
}

/// An array's size in bits when it can't vary: a fixed count of elements
/// that have one size, an array element's own the same way.
fn counted_size(
    count: Option<&Count>,
    element: &Element,
    type_sizes: &BTreeMap<&str, u64>,
) -> Option<u64> {
    let Some(Count::Fixed { count }) = count else {
        return None;
    };
    let element_size = match element {
        Element::Scalar(element) => {
            simple_size(element.ty, element.size_bits, element.length.as_ref())
        }
        Element::Struct { name } => type_sizes.get(name.as_str()).copied(),
        Element::Array(inner) => counted_size(inner.count.as_ref(), &inner.element, type_sizes),
    }?;
    element_size.checked_mul(u64::from(*count))
}

fn simple_size(ty: ScalarType, size_bits: Option<u32>, length: Option<&ByteLength>) -> Option<u64> {
    match ty {
        ScalarType::String | ScalarType::Bytes => match length? {
            ByteLength::Fixed { bytes, .. } => Some(u64::from(*bytes) * 8),
            _ => None,
        },
        _ => size_bits.map(u64::from),
    }
}
