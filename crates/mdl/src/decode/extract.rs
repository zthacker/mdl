//! Extraction: a packet's entries, read from binary or JSON payloads.

use std::collections::BTreeMap;

use serde_json::Value as Json;

use super::{JsonType, Problem, Record, Value};
use crate::bits::{BitsError, IntForm, Order, left_of_byte, read_bits, single_to_double};
use crate::canonical::number_text;
use crate::checksum::{Algorithm, Compiled};
use crate::ir::{
    ArrayEntry, ByteLength, ByteOrder, ChecksumEntry, CompareOp, Condition, Count, Element, Entry,
    Field, FromField, Scalar, ScalarElement, ScalarType, Signed, StructType, TextEncoding,
};
use crate::route::json_integer;
use crate::text;
use crate::validate::Trailing;
use crate::validate::rules::integer_value;

/// Each field of a container by name, with its index among the
/// container's entries, so references are found without a scan.
pub(super) type FieldNames = BTreeMap<String, usize>;

/// What the walkers need from a set and its compiled program.
#[derive(Clone, Copy)]
pub(super) struct Tables<'a> {
    pub(super) types: &'a BTreeMap<String, StructType>,
    pub(super) type_sizes: &'a BTreeMap<String, u64>,
    pub(super) type_names: &'a BTreeMap<String, FieldNames>,
}

impl<'a> Tables<'a> {
    fn struct_type(&self, name: &str) -> Result<(&'a [Entry], &'a FieldNames), Problem> {
        match (self.types.get(name), self.type_names.get(name)) {
            (Some(struct_type), Some(names)) => Ok((&struct_type.entries, names)),
            _ => Err(Problem::Layout("a struct type that isn't defined")),
        }
    }
}

/// The fields of the container being decoded, for conditions, counts and
/// lengths.
struct Scope<'r, 'a> {
    record: &'r Record<'a>,
    names: &'a FieldNames,
}

impl<'r, 'a> Scope<'r, 'a> {
    fn get(&self, name: &str) -> Result<&'r Value<'a>, Problem> {
        self.names
            .get(name)
            .and_then(|&index| self.record.at_entry(index))
            .ok_or(Problem::Layout("a reference to a field not decoded yet"))
    }
}

/// Where the walker is, for naming an entry that fails.
#[derive(Debug, Clone, Copy)]
pub(super) enum Segment<'a> {
    Name(&'a str),
    Index(u64),
}

/// The parts of a field or array element that decide how it's read.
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

/// A packet's checksums, compiled once.
#[derive(Debug, Clone, Default)]
pub(super) struct PacketChecksums {
    /// Each checksum ready to compute, by entry index.
    pub(super) compiled: BTreeMap<usize, Compiled>,
    /// Checksums at a static position, as (entry index, bit).
    pub(super) fixed: Vec<(usize, u64)>,
    /// Checksums after an entry that reads to the end, at a static
    /// position counted back from the packet's end (IR 2.5), as (entry
    /// index, bits from its start to the end, its earliest start), in
    /// order of position.
    pub(super) from_end: Vec<(usize, u64, u64)>,
}

/// What a packet's top level has that a struct type doesn't.
#[derive(Clone, Copy, Default)]
struct Top<'a> {
    checksums: Option<&'a PacketChecksums>,
    trailing: Option<Trailing>,
}

/// Reads entries from a binary packet. Positions are in bits from the
/// start of the packet; `bytes` is the packet, cut to its exact length.
pub(super) struct BinaryWalker<'a, 'p> {
    tables: Tables<'a>,
    bytes: &'p [u8],
    /// The family's order: every value's that doesn't name a byte order of
    /// its own.
    order: Order,
    path: Vec<Segment<'a>>,
    /// The packet's checksums, for its top level only.
    checksums: Option<&'a PacketChecksums>,
    /// The checksums verified before the walk, as (entry index, bit), so
    /// the walk only reads them.
    verified: Vec<(usize, u64)>,
    /// The packet's entry that reads to the end, when entries follow it.
    trailing: Option<Trailing>,
}

impl<'a, 'p> BinaryWalker<'a, 'p> {
    pub(super) fn new(tables: Tables<'a>, bytes: &'p [u8], order: Order) -> Self {
        BinaryWalker {
            tables,
            bytes,
            order,
            path: Vec::new(),
            checksums: None,
            verified: Vec::new(),
            trailing: None,
        }
    }

    pub(super) fn with_checksums(mut self, checksums: Option<&'a PacketChecksums>) -> Self {
        self.checksums = checksums;
        self
    }

    /// The packet's entry that reads to the end and the bits of the
    /// entries after it, when it has some.
    pub(super) fn with_trailing(mut self, trailing: Option<Trailing>) -> Self {
        self.trailing = trailing.filter(|trailing| trailing.bits > 0);
        self
    }

    /// Verifies the packet's checksums at static positions before anything
    /// else is read, so damage anywhere they cover is a bad checksum. Only
    /// a bad checksum fails here; the walk finds any other problem again,
    /// in order. Those counted back from the end come after the others,
    /// each verified where that puts it at or past its earliest start: a
    /// payload too short for the packet's entries at their smallest isn't
    /// a checksum problem yet, and the walk finds it.
    pub(super) fn verify_fixed(&mut self, entries: &'a [Entry]) -> Result<(), Problem> {
        let Some(checksums) = self.checksums else {
            return Ok(());
        };
        let end = self.end();
        let from_end = checksums
            .from_end
            .iter()
            .filter_map(|&(index, back, earliest)| {
                let at = end.checked_sub(back)?;
                (at >= earliest).then_some((index, at))
            });
        for (index, at) in checksums.fixed.iter().copied().chain(from_end) {
            let Some(Entry::Checksum(checksum)) = entries.get(index) else {
                continue;
            };
            match self.checksum(checksum, checksums.compiled.get(&index), 0, at) {
                Ok(_) => self.verified.push((index, at)),
                Err(problem @ Problem::BadChecksum { .. }) => {
                    self.path.push(Segment::Name(&checksum.name));
                    return Err(problem);
                }
                Err(_) => {}
            }
        }
        Ok(())
    }

    /// The path of the entry being read, or of the one that failed.
    pub(super) fn path(&self) -> &[Segment<'a>] {
        &self.path
    }

    fn end(&self) -> u64 {
        // usize is at most 64 bits on every target Rust supports.
        (self.bytes.len() as u64).saturating_mul(8)
    }

    /// A packet's top-level entries from bit `start`: the record and the
    /// furthest end of its present entries. With `until`, stop once the
    /// field of that name is decoded (identification reads a key this way).
    pub(super) fn entries(
        &mut self,
        entries: &'a [Entry],
        names: &'a FieldNames,
        start: u64,
        until: Option<&str>,
    ) -> Result<(Record<'a>, u64), Problem> {
        let top = Top {
            checksums: self.checksums,
            trailing: self.trailing,
        };
        self.container(entries, names, start, until, top)
    }

    /// A container's entries, as [`entries`](Self::entries) reads them,
    /// with what a packet's top level has (none of it in a struct type).
    fn container(
        &mut self,
        entries: &'a [Entry],
        names: &'a FieldNames,
        start: u64,
        until: Option<&str>,
        top: Top<'a>,
    ) -> Result<(Record<'a>, u64), Problem> {
        let checksums = top.checksums;
        let mut record = Record::default();
        let mut cursor = start;
        let mut furthest = start;
        for (index, entry) in entries.iter().enumerate() {
            let at = match offset(entry) {
                Some(offset) => start
                    .checked_add(u64::from(offset))
                    .ok_or(Problem::PastEnd {
                        needed_bits: u64::MAX,
                        available_bits: self.end(),
                    })?,
                None => cursor,
            };
            if let Some(condition) = when(entry) {
                let scope = Scope {
                    record: &record,
                    names,
                };
                if !holds(condition, &|name| scope.get(name))? {
                    cursor = at;
                    continue;
                }
            }
            // What reads to the end stops where the entries after it start.
            // A payload too short for them is that entry's problem, so it's
            // raised once the entry is on the path.
            let cut = match top.trailing {
                Some(trailing) if trailing.index == index => {
                    Some(self.stop_before(at, trailing.bits))
                }
                _ => None,
            };
            let end = match entry {
                Entry::Padding(padding) => self
                    .span(at, u64::from(padding.size_bits))
                    .map_err(in_padding)?,
                Entry::Align(_) => self.span(at, left_of_byte(at)).map_err(in_padding)?,
                Entry::Field(field) => {
                    self.path.push(Segment::Name(&field.name));
                    let scope = Scope {
                        record: &record,
                        names,
                    };
                    let shape = ScalarShape::of_field(field);
                    let cut = cut.transpose()?;
                    let (value, size) =
                        self.within(cut, |walker| walker.scalar(shape, at, &scope))?;
                    self.path.pop();
                    record.push(index, &field.name, value);
                    if until == Some(field.name.as_str()) {
                        return Ok((record, at + size));
                    }
                    at + size
                }
                Entry::Array(array) => {
                    self.path.push(Segment::Name(&array.name));
                    let scope = Scope {
                        record: &record,
                        names,
                    };
                    let cut = cut.transpose()?;
                    let (value, size) =
                        self.within(cut, |walker| walker.array(array, at, &scope))?;
                    self.path.pop();
                    record.push(index, &array.name, value);
                    at + size
                }
                Entry::Struct(inner) => {
                    self.path.push(Segment::Name(&inner.name));
                    let (entries, inner_names) = self.tables.struct_type(&inner.struct_type)?;
                    let (value, end) =
                        self.container(entries, inner_names, at, None, Top::default())?;
                    self.path.pop();
                    record.push(index, &inner.name, Value::Record(value));
                    end
                }
                Entry::Checksum(checksum) => {
                    self.path.push(Segment::Name(&checksum.name));
                    let compiled = checksums.and_then(|checksums| checksums.compiled.get(&index));
                    let verified = checksums.is_some() && self.verified.contains(&(index, at));
                    let value = if verified {
                        self.stored(checksum, compiled, at)?
                    } else {
                        self.checksum(checksum, compiled, start, at)?
                    };
                    self.path.pop();
                    record.push(index, &checksum.name, Value::Uint(value));
                    at + u64::from(checksum.algorithm.width_bits())
                }
            };
            cursor = end;
            furthest = furthest.max(end);
        }
        Ok((record, furthest))
    }

    /// A checksum's stored value, after checking it against the bytes it
    /// covers: from `from_bits` past the container's start up to `at`.
    fn checksum(
        &self,
        checksum: &ChecksumEntry,
        compiled: Option<&Compiled>,
        start: u64,
        at: u64,
    ) -> Result<u64, Problem> {
        let fallback;
        let compiled = match compiled {
            Some(compiled) => compiled,
            None => {
                fallback = Compiled::new(resolve(checksum)?);
                &fallback
            }
        };
        let stored = self.stored(checksum, Some(compiled), at)?;
        let from = start.saturating_add(u64::from(checksum.from_bits.unwrap_or(0)));
        if !from.is_multiple_of(8) || !at.is_multiple_of(8) || from > at {
            return Err(Problem::Layout(
                "a checksum covers whole bytes before its own start",
            ));
        }
        let covered = usize::try_from(from / 8)
            .ok()
            .zip(usize::try_from(at / 8).ok())
            .and_then(|(first, end)| self.bytes.get(first..end))
            .ok_or(Problem::Layout("a checksum range inside the packet"))?;
        let computed = compiled.compute(covered);
        if !compiled.algorithm().matches(stored, computed) {
            return Err(Problem::BadChecksum { stored, computed });
        }
        Ok(stored)
    }

    /// A checksum's stored value, unchecked.
    fn stored(
        &self,
        checksum: &ChecksumEntry,
        compiled: Option<&Compiled>,
        at: u64,
    ) -> Result<u64, Problem> {
        let algorithm = match compiled {
            Some(compiled) => *compiled.algorithm(),
            None => resolve(checksum)?,
        };
        read_bits(
            self.bytes,
            at,
            checksum.algorithm.width_bits(),
            algorithm.order(self.order, checksum.byte_order),
        )
        .map_err(bits_problem)
    }

    /// Where an entry at `at` that reads to the end stops, in bytes: the
    /// packet's end less the `bits` of the entries after it, which sit
    /// there. A packet too short for them is past its end.
    fn stop_before(&self, at: u64, bits: u64) -> Result<usize, Problem> {
        let end = self.end();
        match end.checked_sub(bits) {
            Some(stop) if stop >= at => {
                usize::try_from(stop / 8).map_err(|_| Problem::Layout("a position"))
            }
            _ => Err(Problem::PastEnd {
                needed_bits: at.saturating_add(bits),
                available_bits: end,
            }),
        }
    }

    /// `read`, with the packet ending at byte `cut` when there is one, so
    /// nothing it reads reaches the bytes after.
    fn within<T>(
        &mut self,
        cut: Option<usize>,
        read: impl FnOnce(&mut Self) -> Result<T, Problem>,
    ) -> Result<T, Problem> {
        let whole = self.bytes;
        if let Some(stop) = cut {
            self.bytes = whole.get(..stop).unwrap_or(whole);
        }
        let result = read(self);
        self.bytes = whole;
        result
    }

    /// The end of `size` bits from `at`, if they're inside the packet.
    fn span(&self, at: u64, size: u64) -> Result<u64, Problem> {
        let end = self.end();
        match at.checked_add(size) {
            Some(stop) if stop <= end => Ok(stop),
            stop => Err(Problem::PastEnd {
                needed_bits: stop.unwrap_or(u64::MAX),
                available_bits: end,
            }),
        }
    }

    fn scalar(
        &self,
        scalar: ScalarShape<'a>,
        at: u64,
        scope: &Scope<'_, 'a>,
    ) -> Result<(Value<'a>, u64), Problem> {
        match scalar.ty {
            ScalarType::Uint | ScalarType::Int | ScalarType::Bool | ScalarType::Float => {
                let size = scalar.size_bits.unwrap_or(0);
                let order = self.order.with(scalar.byte_order);
                let raw = read_bits(self.bytes, at, size, order).map_err(bits_problem)?;
                let value = match (scalar.ty, size) {
                    (ScalarType::Uint, _) => Value::Uint(raw),
                    (ScalarType::Int, _) => {
                        let form = IntForm::of(scalar.ty, scalar.signed)
                            .ok_or(Problem::Layout("an integer"))?;
                        let value = i64::try_from(form.read(raw, size))
                            .map_err(|_| Problem::Layout("an int of 1 to 64 bits"))?;
                        Value::Int(value)
                    }
                    (ScalarType::Bool, _) => Value::Bool(raw != 0),
                    (_, 32) => {
                        let bits = u32::try_from(raw).map_err(|_| Problem::Layout("a float"))?;
                        Value::Float(single_to_double(bits))
                    }
                    (_, 64) => Value::Float(f64::from_bits(raw)),
                    _ => return Err(Problem::Layout("floats are 32 or 64 bits")),
                };
                Ok((value, u64::from(size)))
            }
            ScalarType::String | ScalarType::Bytes => {
                let order = self.order.with(scalar.byte_order);
                let (bytes, size) = self.byte_run(scalar.length, at, order, scope)?;
                let value = if scalar.ty == ScalarType::String {
                    Value::Str(text(bytes, scalar.text)?)
                } else {
                    Value::Bytes(bytes.to_vec())
                };
                Ok((value, size))
            }
        }
    }

    /// The bytes of a string or bytes value at `at`, and its size in bits.
    /// A size tag reads in `order`, the value's own or its family's.
    fn byte_run(
        &self,
        length: Option<&ByteLength>,
        at: u64,
        order: Order,
        scope: &Scope<'_, 'a>,
    ) -> Result<(&'p [u8], u64), Problem> {
        let end = self.end();
        if at > end {
            return Err(Problem::PastEnd {
                needed_bits: at,
                available_bits: end,
            });
        }
        if !at.is_multiple_of(8) {
            return Err(Problem::Layout("strings and bytes start on a byte"));
        }
        let bytes = self.bytes;
        let first = usize::try_from(at / 8).map_err(|_| Problem::Layout("a position"))?;
        let rest = bytes.get(first..).unwrap_or_default();
        let len = match length {
            Some(ByteLength::Fixed { bytes, .. }) => u64::from(*bytes),
            Some(ByteLength::Field { from, .. }) => from_field(from, scope)?,
            Some(ByteLength::Remaining {}) => rest.len() as u64,
            Some(ByteLength::Terminator { byte }) => {
                let Some(position) = rest.iter().position(|b| b == byte) else {
                    return Err(Problem::NoTerminator { byte: *byte });
                };
                // The terminator is part of the value's size, not its bytes.
                return Ok((&rest[..position], (position as u64 + 1) * 8));
            }
            None => return Err(Problem::Layout("strings and bytes have a length")),
        };
        let stop = self.span(at, len.saturating_mul(8))?;
        let count = usize::try_from(len).map_err(|_| Problem::Layout("a length"))?;
        let run = &rest[..count];
        // In a buffer the value ends at the first terminator, or is as long
        // as the size tag at its start says, and the rest is padding; the
        // entry takes every byte either way.
        let value = match (
            length.and_then(ByteLength::buffer_terminator),
            length.and_then(ByteLength::leading_size_bits),
        ) {
            (Some(byte), _) => run
                .iter()
                .position(|b| *b == byte)
                .map_or(run, |end| &run[..end]),
            (None, Some(bits)) => tagged(run, bits, order)?,
            (None, None) => run,
        };
        Ok((value, stop - at))
    }

    fn array(
        &mut self,
        array: &'a ArrayEntry,
        at: u64,
        scope: &Scope<'_, 'a>,
    ) -> Result<(Value<'a>, u64), Problem> {
        self.counted(array.count.as_ref(), &array.element, at, scope)
    }

    /// An array's elements from bit `at`, an entry's or an array element's.
    /// An inner array's count comes from the entry's container, as the
    /// entry's does, so every inner array has the same count.
    fn counted(
        &mut self,
        count: Option<&'a Count>,
        element: &'a Element,
        at: u64,
        scope: &Scope<'_, 'a>,
    ) -> Result<(Value<'a>, u64), Problem> {
        let end = self.end();
        let count = match count {
            Some(Count::Fixed { count }) => Some(u64::from(*count)),
            Some(Count::Field(from)) => Some(from_field(from, scope)?),
            Some(Count::Remaining {}) => None,
            None => return Err(Problem::Layout("binary arrays have a count")),
        };
        let exact_bits = self.element_bits(element);
        let mut items = Vec::new();
        if let Some(count) = count {
            // Every element takes at least one bit, and exactly
            // `exact_bits` when that's known, so the bits left bound the
            // count before anything is allocated.
            let least = exact_bits.unwrap_or(1).max(1);
            self.span(at, count.saturating_mul(least))?;
            if exact_bits.is_some() {
                items.reserve_exact(usize::try_from(count).unwrap_or(0));
            }
        } else {
            // One that starts past the end isn't an array of none.
            self.span(at, 0)?;
        }
        let mut cursor = at;
        let mut index = 0_u64;
        loop {
            let done = match count {
                Some(count) => index == count,
                None => cursor >= end,
            };
            if done {
                break;
            }
            self.path.push(Segment::Index(index));
            let (value, size) = self.element(element, cursor, scope)?;
            if size == 0 {
                return Err(Problem::EmptyElement);
            }
            self.path.pop();
            items.push(value);
            cursor += size;
            index += 1;
        }
        Ok((Value::Array(items), cursor - at))
    }

    fn element(
        &mut self,
        element: &'a Element,
        at: u64,
        scope: &Scope<'_, 'a>,
    ) -> Result<(Value<'a>, u64), Problem> {
        match element {
            Element::Scalar(scalar) => self.scalar(ScalarShape::of_element(scalar), at, scope),
            Element::Struct { name } => {
                let (entries, names) = self.tables.struct_type(name)?;
                let (value, end) = self.container(entries, names, at, None, Top::default())?;
                Ok((Value::Record(value), end - at))
            }
            Element::Array(inner) => self.counted(inner.count.as_ref(), &inner.element, at, scope),
        }
    }

    /// An element's size when every element has the same one.
    fn element_bits(&self, element: &Element) -> Option<u64> {
        match element {
            Element::Scalar(scalar) => match (scalar.ty, &scalar.length) {
                (ScalarType::String | ScalarType::Bytes, Some(ByteLength::Fixed { bytes, .. })) => {
                    Some(u64::from(*bytes) * 8)
                }
                (ScalarType::String | ScalarType::Bytes, _) => None,
                _ => scalar.size_bits.map(u64::from),
            },
            Element::Struct { name } => self.tables.type_sizes.get(name.as_str()).copied(),
            // A fixed count of elements of one size (decoding.md §5.2).
            Element::Array(inner) => match inner.count {
                Some(Count::Fixed { count }) => self
                    .element_bits(&inner.element)?
                    .checked_mul(u64::from(count)),
                _ => None,
            },
        }
    }
}

/// Reads entries from a JSON document.
pub(super) struct JsonWalker<'a> {
    tables: Tables<'a>,
    path: Vec<Segment<'a>>,
}

impl<'a> JsonWalker<'a> {
    pub(super) fn new(tables: Tables<'a>) -> Self {
        JsonWalker {
            tables,
            path: Vec::new(),
        }
    }

    pub(super) fn path(&self) -> &[Segment<'a>] {
        &self.path
    }

    /// A packet's entries. The document is their container, so it's an
    /// object, whatever the entries are (`decoding.md` §5.3).
    pub(super) fn packet(
        &mut self,
        entries: &'a [Entry],
        names: &'a FieldNames,
        document: &Json,
    ) -> Result<Record<'a>, Problem> {
        self.entries(entries, names, object(document)?)
    }

    /// A container's entries, with pointers relative to `node`.
    pub(super) fn entries(
        &mut self,
        entries: &'a [Entry],
        names: &'a FieldNames,
        node: &Json,
    ) -> Result<Record<'a>, Problem> {
        let mut record = Record::default();
        for (index, entry) in entries.iter().enumerate() {
            if let Some(condition) = when(entry) {
                let scope = Scope {
                    record: &record,
                    names,
                };
                if !holds(condition, &|name| scope.get(name))? {
                    continue;
                }
            }
            match entry {
                Entry::Field(field) => {
                    self.path.push(Segment::Name(&field.name));
                    if let Some(found) = member(node, field.pointer.as_deref(), field.optional)? {
                        record.push(index, &field.name, json_scalar(field.ty, found)?);
                    }
                    self.path.pop();
                }
                Entry::Array(array) => {
                    self.path.push(Segment::Name(&array.name));
                    if let Some(found) = member(node, array.pointer.as_deref(), array.optional)? {
                        let value = self.array(array, found)?;
                        record.push(index, &array.name, value);
                    }
                    self.path.pop();
                }
                Entry::Struct(inner) => {
                    self.path.push(Segment::Name(&inner.name));
                    if let Some(found) = member(node, inner.pointer.as_deref(), inner.optional)? {
                        let (entries, inner_names) = self.tables.struct_type(&inner.struct_type)?;
                        let value = self.entries(entries, inner_names, object(found)?)?;
                        record.push(index, &inner.name, Value::Record(value));
                    }
                    self.path.pop();
                }
                Entry::Padding(_) => return Err(Problem::Layout("padding in a JSON payload")),
                Entry::Align(_) => return Err(Problem::Layout("an align in a JSON payload")),
                Entry::Checksum(_) => return Err(Problem::Layout("a checksum in a JSON payload")),
            }
        }
        Ok(record)
    }

    fn array(&mut self, array: &'a ArrayEntry, value: &Json) -> Result<Value<'a>, Problem> {
        self.items(&array.element, value)
    }

    /// The elements of the JSON array `value`, an entry's or an array
    /// element's, each as long as the document makes it.
    fn items(&mut self, element: &'a Element, value: &Json) -> Result<Value<'a>, Problem> {
        let Json::Array(items) = value else {
            return Err(Problem::WrongType {
                expected: JsonType::Array,
                found: JsonType::of(value),
            });
        };
        let mut decoded = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            self.path.push(Segment::Index(index as u64));
            decoded.push(match element {
                // No reading at this position; later elements keep theirs.
                _ if item.is_null() => Value::Null,
                Element::Scalar(scalar) => json_scalar(scalar.ty, item)?,
                Element::Struct { name } => {
                    let (entries, names) = self.tables.struct_type(name)?;
                    Value::Record(self.entries(entries, names, object(item)?)?)
                }
                Element::Array(inner) => self.items(&inner.element, item)?,
            });
            self.path.pop();
        }
        Ok(Value::Array(decoded))
    }
}

/// The value at an entry's pointer. Nothing there, or `null`, makes an
/// optional entry absent (`None`) and is an error for any other.
fn member<'j>(
    node: &'j Json,
    pointer: Option<&str>,
    optional: Option<bool>,
) -> Result<Option<&'j Json>, Problem> {
    let pointer = pointer.ok_or(Problem::Layout("JSON entries have a pointer"))?;
    match node.pointer(pointer) {
        None | Some(Json::Null) if optional == Some(true) => Ok(None),
        None | Some(Json::Null) => Err(Problem::Missing {
            pointer: pointer.to_string(),
        }),
        Some(value) => Ok(Some(value)),
    }
}

/// A document, a struct's value or a record element: an object, whatever
/// the entries it holds are (`decoding.md` §5.3).
fn object(value: &Json) -> Result<&Json, Problem> {
    if value.is_object() {
        Ok(value)
    } else {
        Err(Problem::WrongType {
            expected: JsonType::Object,
            found: JsonType::of(value),
        })
    }
}

fn json_scalar<'a>(ty: ScalarType, value: &Json) -> Result<Value<'a>, Problem> {
    let wrong = |expected: JsonType| Problem::WrongType {
        expected,
        found: JsonType::of(value),
    };
    match ty {
        ScalarType::Uint | ScalarType::Int => {
            let Json::Number(number) = value else {
                return Err(wrong(JsonType::Number));
            };
            let out_of_range = || Problem::OutOfRange {
                value: number_text(number),
                expected: ty,
            };
            let integer = json_integer(number).ok_or_else(out_of_range)?;
            if ty == ScalarType::Uint {
                u64::try_from(integer)
                    .map(Value::Uint)
                    .map_err(|_| out_of_range())
            } else {
                i64::try_from(integer)
                    .map(Value::Int)
                    .map_err(|_| out_of_range())
            }
        }
        ScalarType::Float => value
            .as_f64()
            .map(Value::Float)
            .ok_or_else(|| wrong(JsonType::Number)),
        ScalarType::Bool => value
            .as_bool()
            .map(Value::Bool)
            .ok_or_else(|| wrong(JsonType::Boolean)),
        ScalarType::String => value
            .as_str()
            .map(|text| Value::Str(text.to_string()))
            .ok_or_else(|| wrong(JsonType::String)),
        ScalarType::Bytes => Err(Problem::Layout("bytes in a JSON payload")),
    }
}

fn offset(entry: &Entry) -> Option<u32> {
    match entry {
        Entry::Field(field) => field.offset_bits,
        Entry::Array(array) => array.offset_bits,
        Entry::Struct(inner) => inner.offset_bits,
        Entry::Padding(padding) => padding.offset_bits,
        Entry::Align(_) => None,
        Entry::Checksum(checksum) => checksum.offset_bits,
    }
}

pub(crate) fn when(entry: &Entry) -> Option<&Condition> {
    match entry {
        Entry::Field(field) => field.when.as_ref(),
        Entry::Array(array) => array.when.as_ref(),
        Entry::Struct(inner) => inner.when.as_ref(),
        Entry::Padding(padding) => padding.when.as_ref(),
        Entry::Align(_) | Entry::Checksum(_) => None,
    }
}

/// Does `condition` hold for the fields decoded so far, which `get` finds
/// by name? Validation keeps references to earlier, unconditional fields
/// of a type the comparison suits, and nesting within `MAX_NESTING`.
/// Encoding telemetry decides which entries a message holds by the same
/// rules.
pub(crate) fn holds<'v, 'a: 'v>(
    condition: &Condition,
    get: &dyn Fn(&str) -> Result<&'v Value<'a>, Problem>,
) -> Result<bool, Problem> {
    match condition {
        Condition::Compare { field, op, value } => compare(get(field)?, *op, value),
        Condition::In { field, values } => {
            let field = get(field)?;
            for value in values {
                if compare(field, CompareOp::Eq, value)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Condition::All { conditions } => {
            for inner in conditions {
                if !holds(inner, get)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        Condition::Any { conditions } => {
            for inner in conditions {
                if holds(inner, get)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Condition::Not { condition } => Ok(!holds(condition, get)?),
    }
}

fn compare(field: &Value<'_>, op: CompareOp, value: &Scalar) -> Result<bool, Problem> {
    if let (Value::Str(text), Scalar::Str(expected)) = (field, value) {
        return match op {
            CompareOp::Eq => Ok(text == expected),
            CompareOp::Ne => Ok(text != expected),
            _ => Err(Problem::Layout("strings compare only for equality")),
        };
    }
    let raw = match field {
        Value::Uint(n) => i128::from(*n),
        Value::Int(n) => i128::from(*n),
        Value::Bool(b) => i128::from(*b),
        _ => {
            return Err(Problem::Layout(
                "conditions compare integers, bools or strings",
            ));
        }
    };
    let expected = integer_value(value).ok_or(Problem::Layout("an integer condition value"))?;
    Ok(match op {
        CompareOp::Eq => raw == expected,
        CompareOp::Ne => raw != expected,
        CompareOp::Lt => raw < expected,
        CompareOp::Le => raw <= expected,
        CompareOp::Gt => raw > expected,
        CompareOp::Ge => raw >= expected,
        CompareOp::MaskAny => raw & expected != 0,
        CompareOp::MaskAll => raw & expected == expected,
    })
}

/// A count or length from an earlier field: `raw * multiply + add`.
fn from_field(from: &FromField, scope: &Scope<'_, '_>) -> Result<u64, Problem> {
    let Value::Uint(raw) = scope.get(&from.field)? else {
        return Err(Problem::Layout(
            "a count or length from a field that isn't a uint",
        ));
    };
    // At most 2^64 * 2^32 + 2^63, far inside an i128.
    let value = i128::from(*raw) * i128::from(from.multiply.unwrap_or(1))
        + i128::from(from.add.unwrap_or(0));
    u64::try_from(value).map_err(|_| Problem::BadLength { value })
}

/// The value in `run`, a buffer that starts with a size tag of `bits` bits
/// in `order`: the bytes after the tag that it counts (`decoding.md`
/// §2.2).
fn tagged(run: &[u8], bits: u32, order: Order) -> Result<&[u8], Problem> {
    let tag_bytes = bits / 8;
    let buffer = run.len() as u64;
    let short = Problem::ShortBuffer { buffer, tag_bytes };
    let after = run
        .get(usize::try_from(tag_bytes).map_err(|_| short.clone())?..)
        .ok_or_else(|| short.clone())?;
    let size = read_bits(run, 0, bits, order).map_err(|_| short)?;
    let room = after.len() as u64;
    match usize::try_from(size) {
        Ok(n) if size <= room => Ok(&after[..n]),
        _ => Err(Problem::TagPastBuffer { size, room }),
    }
}

/// A read past the end inside padding, which says so: padding has no path
/// of its own to name it by.
fn in_padding(problem: Problem) -> Problem {
    match problem {
        Problem::PastEnd {
            needed_bits,
            available_bits,
        } => Problem::PaddingPastEnd {
            needed_bits,
            available_bits,
        },
        other => other,
    }
}

fn text(bytes: &[u8], encoding: Option<TextEncoding>) -> Result<String, Problem> {
    text::decode(bytes, encoding).ok_or(Problem::InvalidText {
        encoding: text::encoding_of(encoding),
    })
}

/// A checksum's algorithm, for a checksum the program didn't compile.
fn resolve(checksum: &ChecksumEntry) -> Result<Algorithm, Problem> {
    Algorithm::resolve(&checksum.algorithm).ok_or(Problem::Layout(
        "a checksum whose parameters don't fit its width",
    ))
}

fn bits_problem(err: BitsError) -> Problem {
    match err {
        BitsError::PastEnd {
            end_bits,
            payload_bits,
        } => Problem::PastEnd {
            needed_bits: end_bits,
            available_bits: payload_bits,
        },
        BitsError::Misaligned => {
            Problem::Layout("a value spanning bytes in this byte order must be whole bytes")
        }
        BitsError::BadSize => Problem::Layout("numbers are 1 to 64 bits"),
        BitsError::TooWide => Problem::Layout("a value wider than its size"),
    }
}
