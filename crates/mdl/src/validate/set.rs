//! Set checks: names and references, versions, time, identification, and
//! numbers inside layouts and conversions.

use std::collections::{BTreeMap, BTreeSet};

use super::MAX_NESTING;
use super::command;
use super::keys::{Domain, KeySet};
use super::layout::{
    Container, Layout, Shape, Sizing, check_scale, exact_type_sizes, static_offsets, type_name,
};
use super::mapping;
use super::rules::{
    MAX_SAFE_INTEGER, bytes_value, check_finite, check_integer_spelling, check_member_pointer,
    check_not_empty, check_pointer, check_scalar, check_unit_code, check_vendor_name, did_you_mean,
    fixed_bytes, integer_text, integer_value, is_identifier, is_token,
};
use crate::bits::{IntForm, Order};
use crate::checksum;
use crate::convert::time::MAX_FRACTION_BITS;
use crate::convert::{segment_ends, spline_is_finite};
use crate::diagnostics::{Code, Place, Report};
use crate::ir::{
    ArrayEntry, BitOrder, Bundle, ByteLength, ByteOrder, Catalog, Checksum, ChecksumEntry,
    Composite, Condition, Constant, Conversion, Count, Element, Encoding, Entry, Family, Field,
    FromField, IdentifySet, IdentifyValue, Interpolation, Length, Locator, Packet, Point, Scalar,
    ScalarElement, ScalarType, Segment, Set, StructType, TextEncoding, Time, TimeScale, TimeUnit,
};
use crate::layout::{ContainerLayout, Placement, SetLayout};
use crate::time::Timestamp;

/// What entries may refer to.
struct Scope<'a> {
    catalog: &'a Catalog,
    types: &'a BTreeMap<String, StructType>,
}

pub(super) fn check_all(
    bundle: &Bundle,
    families: &BTreeMap<&str, &Family>,
    root: &Place,
    report: &mut Report,
) {
    let mut names: BTreeMap<&str, usize> = BTreeMap::new();
    let mut versions: BTreeMap<(&str, KeyValue), &str> = BTreeMap::new();
    for (index, set) in bundle.sets.iter().enumerate() {
        let place = root.item("sets", index, "set", &set.name);
        if !is_token(&set.name) {
            report.error(
                Code::InvalidName,
                &place.key("name"),
                "set names are lowercase letters, digits and '_', starting with a letter",
            );
        }
        if let Some(first) = names.get(set.name.as_str()) {
            report.duplicate(
                Code::DuplicateName,
                &place,
                &root.at("sets", *first),
                format!("set {} is defined twice", set.name),
            );
        } else {
            names.insert(&set.name, index);
        }

        let family = families.get(set.family.as_str()).copied();
        match family {
            None => report.error(
                Code::UnknownFamily,
                &place.key("family"),
                format!("family {} isn't defined", set.family),
            ),
            Some(family) => check_version(set, family, &mut versions, &place, report),
        }
        check_time(set, family.map(|f| f.encoding), &place, report);

        let scope = Scope {
            catalog: &bundle.catalog,
            types: &set.types,
        };
        let heights = check_types(set, &scope, &place, report);
        for (index, packet) in set.packets.iter().enumerate() {
            let packet_place = place.item("packets", index, "packet", &packet.name);
            check_entry_depths(&packet.entries, &heights, &packet_place, report);
        }
        for (index, packet) in set.commands.iter().enumerate() {
            let packet_place = place.item("commands", index, "command", &packet.name);
            check_entry_depths(&packet.entries, &heights, &packet_place, report);
        }
        let type_sizes = exact_type_sizes(&set.types, &heights);
        check_packets(set, family, &scope, &type_sizes, &place, report);
        check_command_lengths(set, family, &type_sizes, &place, report);
        let narrowed = command::narrowed_arguments(set, &bundle.catalog, &place, report);
        let writes =
            command::check_packets(set, family, &bundle.catalog, &narrowed, &place, report);
        command::check_record_uses(set, &place, report);
        for (index, packet) in set.commands.iter().enumerate() {
            let packet_place = place.item("commands", index, "command", &packet.name);
            check_entries(
                &packet.entries,
                Container::Command,
                &scope,
                &packet_place,
                report,
            );
        }
        if let Some(family) = family {
            check_layout(
                set,
                family,
                &bundle.catalog,
                &heights,
                &type_sizes,
                &place,
                report,
            );
            command::check_distinct(set, family, &type_sizes, &place, report);
            command::check_writes(&writes, family, report);
        }
    }
}

/// Layout and canonical mapping, which need the family's encoding.
fn check_layout(
    set: &Set,
    family: &Family,
    catalog: &Catalog,
    heights: &BTreeMap<&str, usize>,
    type_sizes: &BTreeMap<&str, u64>,
    place: &Place,
    report: &mut Report,
) {
    let containers = |sizing| check_containers(set, family, heights, type_sizes, sizing, place);
    let (found, resized) = containers(Sizing::Spec);
    // A set that was fine as releases to 0.5.0 sized its types is one they
    // may have built, and a store of theirs is read with it.
    if resized && !found.is_empty() && containers(Sizing::To0_5).0.is_empty() {
        report.absorb_as_build_refusals(found);
    } else {
        report.absorb(found);
    }
    let records = set.record_types();
    for (name, struct_type) in &set.types {
        let type_place = place.map_item("types", name, "type");
        mapping::check_entries(&struct_type.entries, catalog, &type_place, report);
        // A command record's fields are checked with its command packets.
        if !records.contains(name.as_str()) {
            command::check_telemetry_fields(&struct_type.entries, &type_place, report);
        }
    }
    let type_mappings = mapping::type_mappings(&set.types, heights, catalog, place, report);
    for (index, packet) in set.packets.iter().enumerate() {
        let packet_place = place.item("packets", index, "packet", &packet.name);
        mapping::check_entries(&packet.entries, catalog, &packet_place, report);
        command::check_telemetry_fields(&packet.entries, &packet_place, report);
        mapping::check_composites(packet, &set.types, catalog, &packet_place, report);
        mapping::check_duplicate_mappings(packet, &type_mappings, catalog, &packet_place, report);
        check_fixed_regions(set, family, packet, &packet_place, report);
    }
}

/// Where the entries of each of the set's containers are and how big, with
/// struct types sized by `sizing`: what's wrong with them, and whether
/// releases to 0.5.0 took some type's size otherwise.
fn check_containers(
    set: &Set,
    family: &Family,
    heights: &BTreeMap<&str, usize>,
    type_sizes: &BTreeMap<&str, u64>,
    sizing: Sizing,
    place: &Place,
) -> (Report, bool) {
    let mut report = Report::default();
    let mut resized = false;
    let mut layout = Layout {
        binary: family.encoding == Encoding::Binary,
        byte_order: family.byte_order,
        bit_order: family.bit_order.unwrap_or(BitOrder::MsbFirst),
        types: BTreeMap::new(),
        type_sizes: type_sizes.clone(),
        sizing,
    };
    // A type's size is known before anything that uses it is checked.
    let mut order: Vec<(&String, &StructType)> = set.types.iter().collect();
    order.sort_by_key(|(name, _)| heights.get(name.as_str()).copied().unwrap_or(0));
    for (name, struct_type) in order {
        let shape = layout.check_container(
            &struct_type.entries,
            None,
            Container::StructType,
            &place.map_item("types", name, "type"),
            &mut report,
        );
        if let Some(shape) = shape {
            resized |= shape.resized;
            layout.types.insert(name, shape);
        }
    }
    for (index, packet) in set.packets.iter().enumerate() {
        layout.check_container(
            &packet.entries,
            packet.length.as_ref(),
            Container::Packet,
            &place.item("packets", index, "packet", &packet.name),
            &mut report,
        );
    }
    for (index, packet) in set.commands.iter().enumerate() {
        layout.check_container(
            &packet.entries,
            packet.length.as_ref(),
            Container::Command,
            &place.item("commands", index, "command", &packet.name),
            &mut report,
        );
    }
    (report, resized)
}

/// Bits read from every packet regardless of layout (the family's
/// locators, a CUC time code) must fit a packet of exact length.
fn check_fixed_regions(
    set: &Set,
    family: &Family,
    packet: &Packet,
    place: &Place,
    report: &mut Report,
) {
    let Some(crate::ir::Length::Exact { bytes }) = &packet.length else {
        return;
    };
    let length_bits = u64::from(*bytes) * 8;
    let mut regions: Vec<(&str, u64, u64)> = Vec::new();
    for (what, locator) in [
        ("alias", Some(&family.alias)),
        ("version", family.version.as_ref()),
    ] {
        if let Some((offset, size)) = locator.and_then(payload_bits) {
            regions.push((what, offset, size));
        }
    }
    if let Some(Time::Cuc {
        offset_bits,
        coarse_bytes,
        fine_bytes,
        ..
    }) = &set.time
    {
        regions.push((
            "CUC time code",
            u64::from(*offset_bits),
            (u64::from(*coarse_bytes) + u64::from(*fine_bytes)) * 8,
        ));
    }
    for (what, offset, size) in regions {
        if offset + size > length_bits {
            report.error(
                Code::OutOfBounds,
                &place.key("length"),
                format!(
                    "packet {} is {bytes} bytes, too short for the {what} at bits {offset} to {}",
                    packet.name,
                    offset + size - 1
                ),
            );
        }
    }
}

/// The bits a `bits` or `bytes` locator reads in the payload: its offset
/// and size.
pub(crate) fn payload_bits(locator: &Locator) -> Option<(u64, u64)> {
    match locator {
        Locator::Bits {
            offset_bits,
            size_bits,
        } => Some((u64::from(*offset_bits), u64::from(*size_bits))),
        Locator::Bytes {
            offset_bits, bytes, ..
        } => Some((u64::from(*offset_bits), u64::from(*bytes) * 8)),
        _ => None,
    }
}

/// A value as a key reads it. Bits and metadata read integers, so a
/// decimal string compares by value (`"2"` is `2`); a JSON Pointer reads a
/// JSON value, where the string `"2"` and the number `2` differ; a run of
/// bytes compares byte for byte.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum KeyValue {
    Int(i128),
    Str(String),
    Bytes(Vec<u8>),
}

/// A constant as metadata compares it, by value (`decoding.md` §3.2): an
/// integer, or text in an integer's one decimal spelling from -2^63 to
/// 2^64 - 1, is that integer; other text, digits past those ends among it,
/// is text.
pub(crate) fn by_value(scalar: &Scalar) -> KeyValue {
    let Domain { low, high, .. } = Domain::INTEGER_OR_TEXT;
    match integer_value(scalar).filter(|n| (low..=high).contains(n)) {
        Some(n) => KeyValue::Int(n),
        None => exact(scalar),
    }
}

/// A constant as a bytes key compares it (IR 2.6): the bytes its
/// lowercase hex names. Validation refuses any other value; one reads as
/// itself, exactly.
pub(crate) fn hex(scalar: &Scalar) -> KeyValue {
    match scalar {
        Scalar::Str(text) => {
            crate::text::from_hex(text).map_or_else(|| exact(scalar), KeyValue::Bytes)
        }
        Scalar::Int(_) => exact(scalar),
    }
}

pub(crate) fn exact(scalar: &Scalar) -> KeyValue {
    match scalar {
        Scalar::Int(n) => KeyValue::Int(i128::from(*n)),
        Scalar::Str(text) => KeyValue::Str(text.clone()),
    }
}

/// An identify constant as its key compares it, `read` being how the key
/// reads a plain one. A typed integer (IR 2.7) is its integer however the
/// key reads; validation keeps it to JSON Pointer keys.
pub(crate) fn constant(constant: &Constant, read: fn(&Scalar) -> KeyValue) -> KeyValue {
    match constant {
        Constant::Scalar(scalar) => read(scalar),
        Constant::Integer(text) => match typed_integer(text) {
            Ok(n) => KeyValue::Int(n),
            // Refused by validation; its text keeps this total.
            Err(_) => KeyValue::Str(text.clone()),
        },
    }
}

/// Why a typed integer's text isn't one (IR 2.7, `decoding.md` §4).
pub(crate) enum NotTyped {
    /// Not an integer's one decimal spelling.
    Spelling,
    /// Within ±(2^53 − 1), where the bare number is the only form.
    Number(i128),
    /// Outside −2^63 to 2^64 − 1, which no JSON Pointer reads as an
    /// integer (§2.3).
    Outside,
}

/// The integer a typed constant names: its one decimal spelling, past
/// ±(2^53 − 1) and from −2^63 to 2^64 − 1.
pub(crate) fn typed_integer(text: &str) -> Result<i128, NotTyped> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let spelled = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && text != "-0";
    if !spelled {
        return Err(NotTyped::Spelling);
    }
    let Domain { low, high, .. } = Domain::INTEGER_OR_TEXT;
    // No spelling of more than 20 digits is within 64 bits.
    match integer_text(text) {
        Some(n) if n.unsigned_abs() <= MAX_SAFE_INTEGER as u128 => Err(NotTyped::Number(n)),
        Some(n) if (low..=high).contains(&n) => Ok(n),
        _ => Err(NotTyped::Outside),
    }
}

fn show(scalar: &Scalar) -> String {
    match scalar {
        Scalar::Int(n) => n.to_string(),
        Scalar::Str(s) => format!("{s:?}"),
    }
}

fn show_constant(constant: &Constant) -> String {
    match constant {
        Constant::Scalar(scalar) => show(scalar),
        Constant::Integer(text) => text.clone(),
    }
}

fn check_version<'a>(
    set: &'a Set,
    family: &'a Family,
    versions: &mut BTreeMap<(&'a str, KeyValue), &'a str>,
    place: &Place,
    report: &mut Report,
) {
    // A bytes version locator is refused already (`bytes_version`), so
    // the family reads no version to hold the sets' versions to.
    if matches!(family.version, Some(Locator::Bytes { .. })) {
        return;
    }
    let version_place = place.key("version");
    match (&family.version, &set.version) {
        (Some(_), None) => report.error(
            Code::SetVersion,
            &version_place,
            format!(
                "family {} reads a layout version from each message, so each of its sets has a \
                 version",
                family.name
            ),
        ),
        (None, Some(_)) => report.error(
            Code::SetVersion,
            &version_place,
            format!(
                "family {} has no version locator, so its sets have no version (the asset \
                 registry picks the set)",
                family.name
            ),
        ),
        (Some(locator), Some(Constant::Integer(text))) => {
            // A typed integer (IR 2.7) is for a version a JSON Pointer
            // reads, where a string is text.
            let typed_place = version_place.key("integer");
            if !matches!(locator, Locator::Path { .. }) {
                return report.error(
                    Code::SetVersion,
                    &typed_place,
                    format!(
                        "an integer is typed only where a `path` locator reads the version, and \
                         family {}'s compares by value, so write the integer as the string \
                         {text:?}",
                        family.name
                    ),
                );
            }
            check_typed(text, Code::SetVersion, &typed_place, report);
            let Ok(n) = typed_integer(text) else {
                return;
            };
            if let Some(other) = versions.insert((&family.name, KeyValue::Int(n)), &set.name) {
                report.error(
                    Code::SetVersion,
                    &version_place,
                    format!(
                        "sets {other} and {} both have version {text} in family {}",
                        set.name, family.name
                    ),
                );
            }
        }
        (Some(locator), Some(Constant::Scalar(version))) => {
            check_scalar(version, "version", &version_place, report);
            if let Scalar::Str(text) = version {
                check_not_empty(text, "version", &version_place, report);
            }
            if matches!(locator, Locator::Metadata { .. }) {
                check_integer_spelling(version, "version", &version_place, report);
            }
            if let Locator::Bits { size_bits, .. } = locator {
                check_integer_spelling(version, "version", &version_place, report);
                let max = if *size_bits >= 64 {
                    i128::from(u64::MAX)
                } else {
                    (1_i128 << size_bits) - 1
                };
                let fits = integer_value(version).is_some_and(|n| (0..=max).contains(&n));
                if !fits {
                    report.error(
                        Code::SetVersion,
                        &version_place,
                        format!(
                            "version {} can't come from family {}'s {size_bits}-bit version \
                             locator, which reads integers from 0 to {max}",
                            show(version),
                            family.name
                        ),
                    );
                }
            }
            let key = match locator {
                Locator::Path { .. } => exact(version),
                _ => by_value(version),
            };
            if let Some(other) = versions.insert((&family.name, key), &set.name) {
                report.error(
                    Code::SetVersion,
                    &version_place,
                    format!(
                        "sets {other} and {} both have version {} in family {}",
                        set.name,
                        show(version),
                        family.name
                    ),
                );
            }
        }
        (None, None) => {}
    }
}

fn check_time(set: &Set, encoding: Option<Encoding>, place: &Place, report: &mut Report) {
    let Some(time) = &set.time else {
        return;
    };
    let set_place = place;
    let place = place.key("time");
    match time {
        Time::Cuc {
            coarse_bytes,
            fine_bytes,
            epoch,
            ..
        } => {
            if encoding.is_some_and(|e| e != Encoding::Binary) {
                report.error(
                    Code::WrongEncoding,
                    &place,
                    "CUC time is in binary payloads; self-describing families use iso8601",
                );
            }
            if let Time::Cuc { offset_bits, .. } = time
                && offset_bits % 8 != 0
            {
                report.error(
                    Code::Alignment,
                    &place.key("offset_bits"),
                    format!("a CUC time code starts on a byte boundary, not at bit {offset_bits}"),
                );
            }
            if !(1..=4).contains(coarse_bytes) || *fine_bytes > 3 {
                report.error(
                    Code::CucSize,
                    &place,
                    format!(
                        "a CUC time code has 1 to 4 coarse bytes and 0 to 3 fine bytes, not \
                         {coarse_bytes} and {fine_bytes}"
                    ),
                );
            }
            check_epoch(epoch, &place.key("epoch"), report);
        }
        Time::Elapsed { epoch, .. } => check_epoch(epoch, &place.key("epoch"), report),
        Time::Gps { week_bits, .. } => {
            if let Some(bits) = week_bits
                && !(1..=32).contains(bits)
            {
                report.error(
                    Code::BitSize,
                    &place.key("week_bits"),
                    format!("a rolling-over week count has 1 to 32 bits, not {bits}"),
                );
            }
        }
        Time::Iso8601 { pointer } => {
            if encoding == Some(Encoding::Binary) {
                report.error(
                    Code::WrongEncoding,
                    &place,
                    "iso8601 time is in self-describing payloads; binary families use cuc or boot",
                );
            }
            check_member_pointer(pointer, "an iso8601 time", &place.key("pointer"), report);
        }
        Time::Boot { correlate, unit } => {
            let correlate_place = place.key("correlate");
            check_epoch(&correlate.epoch, &correlate_place.key("epoch"), report);
            if correlate.clock_field == correlate.boot_field {
                report.error(
                    Code::CorrelateFields,
                    &correlate_place,
                    format!(
                        "clock_field and boot_field both name {}; the correlation packet carries \
                         two clocks in two fields",
                        correlate.boot_field
                    ),
                );
            }
            match set
                .packets
                .iter()
                .enumerate()
                .find(|(_, p)| p.name == correlate.packet)
            {
                None => report.error(
                    Code::UnknownPacket,
                    &correlate_place.key("packet"),
                    format!(
                        "packet {} isn't defined in set {}",
                        correlate.packet, set.name
                    ),
                ),
                Some((packet_index, packet)) => {
                    let packet_place =
                        set_place.item("packets", packet_index, "packet", &packet.name);
                    for (key, field, counts) in [
                        (
                            "clock_field",
                            &correlate.clock_field,
                            unit_code(correlate.clock_unit),
                        ),
                        ("boot_field", &correlate.boot_field, unit_code(*unit)),
                    ] {
                        let field_place = correlate_place.key(key);
                        let absolute = (key == "clock_field").then_some(Absolute {
                            epoch: &correlate.epoch,
                            scale: correlate.scale,
                            unit: correlate.clock_unit,
                        });
                        match top_level_field(packet, field) {
                            Some((index, field)) => check_clock_field(
                                field,
                                key,
                                (&[ScalarType::Uint], counts, absolute),
                                &field_place,
                                &packet_place.item("entries", index, "field", &field.name),
                                report,
                            ),
                            None => report.error(
                                Code::UnknownEntry,
                                &field_place,
                                format!("packet {} has no top-level field {field}", packet.name),
                            ),
                        }
                    }
                }
            }
        }
    }
}

fn check_epoch(epoch: &str, place: &Place, report: &mut Report) {
    if epoch.parse::<Timestamp>().is_err() {
        report.error(
            Code::InvalidEpoch,
            place,
            format!(
                "epoch {epoch:?} is not an instant like \"2000-01-01T00:00:00Z\" \
                 (YYYY-MM-DDTHH:MM:SS, optional fraction without trailing zeros, then Z)"
            ),
        );
    }
}

/// What an absolute clock counts: `unit`s since `epoch` on `scale`.
#[derive(Clone, Copy)]
struct Absolute<'a> {
    epoch: &'a str,
    scale: TimeScale,
    unit: TimeUnit,
}

impl Absolute<'_> {
    /// Whether `conversion` is a `time` one that counts exactly what this
    /// clock does, in whole units, so its field maps a time param while
    /// event time reads the count (`spec/decoding.md` §8).
    fn restated_by(self, conversion: &Conversion) -> bool {
        matches!(
            conversion,
            Conversion::Time {
                epoch: Some(epoch),
                scale: Some(scale),
                unit: Some(unit),
                fraction_bits: None,
            } if epoch == self.epoch && *scale == self.scale && *unit == self.unit
        )
    }
}

/// The count a packet's `time_field` is, when it's an absolute one: an
/// `elapsed` source's. A `gps` time of week and a `boot` time aren't
/// counted from an epoch.
fn absolute_clock(time: Option<&Time>) -> Option<Absolute<'_>> {
    match time {
        Some(Time::Elapsed { unit, epoch, scale }) => Some(Absolute {
            epoch,
            scale: *scale,
            unit: *unit,
        }),
        _ => None,
    }
}

/// The field types a packet's `time_field` may have, by time source:
/// `None` when the source reads no `time_field`.
fn clock_types(time: Option<&Time>) -> Option<(&'static [ScalarType], &'static str)> {
    match time? {
        Time::Boot { unit, .. } => Some((&[ScalarType::Uint], unit_code(*unit))),
        Time::Elapsed { unit, .. } => Some((
            &[ScalarType::Uint, ScalarType::Int, ScalarType::Float],
            unit_code(*unit),
        )),
        Time::Gps { unit, .. } => Some((&[ScalarType::Uint, ScalarType::Float], unit_code(*unit))),
        Time::Cuc { .. } | Time::Iso8601 { .. } => None,
    }
}

/// A time unit's UCUM code.
fn unit_code(unit: TimeUnit) -> &'static str {
    match unit {
        TimeUnit::S => "s",
        TimeUnit::Ms => "ms",
        TimeUnit::Us => "us",
        TimeUnit::Ns => "ns",
    }
}

/// A clock (a packet's `time_field`, a GPS week, a correlation's two
/// clocks) is read from every message it's in, so it's a number of one of
/// `types` that's always there. It's read raw, as a count of `unit` (§8),
/// so it has no conversion, and no unit but that one, which it may restate
/// so it can map to a param in another unit. `place` is where the source
/// names it; `entry` is the field itself.
fn check_clock_field(
    field: &Field,
    what: &str,
    (types, unit, absolute): (&[ScalarType], &str, Option<Absolute<'_>>),
    place: &Place,
    entry: &Place,
    report: &mut Report,
) {
    match (&field.conversion, absolute) {
        (None, _) => {}
        (Some(conversion), Some(absolute)) if absolute.restated_by(conversion) => {}
        (Some(Conversion::Time { .. }), Some(absolute)) => report.error(
            Code::ReferenceType,
            &entry.key("conversion"),
            format!(
                "{what} {} counts {} since {} on {}, so a time conversion on it restates that \
                 exactly",
                field.name,
                unit_code(absolute.unit),
                absolute.epoch,
                absolute.scale.as_str()
            ),
        ),
        (Some(_), Some(_)) => report.error(
            Code::ReferenceType,
            &entry.key("conversion"),
            format!(
                "{what} {} is read raw, as a count, so it has no conversion but a time \
                 conversion that restates its count",
                field.name
            ),
        ),
        (Some(_), None) => report.error(
            Code::ReferenceType,
            &entry.key("conversion"),
            format!(
                "{what} {} is read raw, as a count, so it has no conversion",
                field.name
            ),
        ),
    }
    if let Some(given) = field.unit.as_deref().filter(|given| *given != unit) {
        report.error(
            Code::ReferenceType,
            &entry.key("unit"),
            format!(
                "{what} {} is read raw, as a count of {unit:?}, so its unit is {unit:?} or none, \
                 not {given:?}",
                field.name
            ),
        );
    }
    let problem = if !types.contains(&field.ty) {
        Some(format!("a {} field", type_name(field.ty)))
    } else if field.when.is_some() {
        Some("conditional".to_string())
    } else if field.optional == Some(true) {
        Some("optional".to_string())
    } else {
        None
    };
    if let Some(problem) = problem {
        let names: Vec<&str> = types.iter().map(|ty| type_name(*ty)).collect();
        report.error(
            Code::ReferenceType,
            place,
            format!(
                "{what} {} is read from every message, so it's an unconditional {} field, not \
                 {problem}",
                field.name,
                names.join(" or ")
            ),
        );
    }
    // Its sentinels say when a clock has no reading (decoding.md §8,
    // §8.2); a condition on the packet's other fields doesn't.
    if field.invalid_when.is_some() {
        report.error(
            Code::ReferenceType,
            &entry.key("invalid_when"),
            format!(
                "{what} {} is a clock, so it has no invalid_when: its invalid values say when it \
                 has no reading",
                field.name
            ),
        );
    }
}

/// Each command packet's `length` (IR 2.5): binary payloads only, and a
/// length field as a packet's is (`encoding.md` §3.5). Whether the field
/// gets a value from anywhere else is checked with its other sources.
fn check_command_lengths(
    set: &Set,
    family: Option<&Family>,
    type_sizes: &BTreeMap<&str, u64>,
    place: &Place,
    report: &mut Report,
) {
    for (index, packet) in set.commands.iter().enumerate() {
        let Some(length) = &packet.length else {
            continue;
        };
        let length_place = place
            .item("commands", index, "command", &packet.name)
            .key("length");
        if family.is_some_and(|family| family.encoding != Encoding::Binary) {
            report.error(
                Code::WrongEncoding,
                &length_place,
                "only binary payloads have a length",
            );
        } else if let Length::Field(from) = length {
            let holder = format!("command packet {}", packet.name);
            check_length_field(
                from,
                &packet.entries,
                type_sizes,
                &holder,
                &length_place,
                report,
            );
        }
    }
}

/// A length a field holds (IR 2.5, `decoding.md` §5.1), for the packet or
/// command packet `holder` names: a top-level `uint` with no condition at
/// a static position (§5.2), so decoding reads it before anything else,
/// whose largest length is at most 2^64 - 1 bytes, and that gives no
/// entry its count or length, so it alone says where the packet ends. No
/// condition reads it, `when` or `invalid_when`: encoding works it out
/// from the entries present.
/// The field and its static position, or `None` once something's
/// reported.
pub(super) fn check_length_field<'e>(
    from: &FromField,
    entries: &'e [Entry],
    type_sizes: &BTreeMap<&str, u64>,
    holder: &str,
    place: &Place,
    report: &mut Report,
) -> Option<(&'e Field, u64)> {
    if !check_scale(from, place, report) {
        return None;
    }
    let field_place = place.key("field");
    let name = from.field.as_str();
    let named = |entry: &Entry| match entry {
        Entry::Field(field) => field.name == name,
        Entry::Array(array) => array.name == name,
        Entry::Struct(inner) => inner.name == name,
        Entry::Checksum(checksum) => checksum.name == name,
        Entry::Padding(_) | Entry::Align(_) => false,
    };
    let Some(index) = entries.iter().position(named) else {
        report.error(
            Code::UnknownEntry,
            &field_place,
            format!("{holder} has no top-level field {name}"),
        );
        return None;
    };
    let need = "a packet's length comes from an unsigned integer field with no condition, at a \
                static position";
    let offset = static_offsets(entries, type_sizes)
        .get(index)
        .copied()
        .flatten();
    let problem = match entries.get(index) {
        Some(Entry::Field(field)) if field.ty != ScalarType::Uint => {
            Some(format!("{name} is a {} field", type_name(field.ty)))
        }
        Some(Entry::Field(field)) if field.when.is_some() => {
            Some(format!("{name} is conditional, so it may be absent"))
        }
        Some(Entry::Field(_)) if offset.is_none() => Some(format!(
            "{name} has none: an entry before it may be absent or vary in size, so it \
                 can't be found before the packet's length is known; give it offset_bits"
        )),
        Some(Entry::Field(_)) => None,
        _ => Some(format!("{name} isn't a field")),
    };
    if let Some(problem) = problem {
        report.error(
            Code::ReferenceType,
            &field_place,
            format!("{need}; {problem}"),
        );
        return None;
    }
    let (Some(Entry::Field(field)), Some(offset)) = (entries.get(index), offset) else {
        return None;
    };
    for entry in entries {
        let when = match entry {
            Entry::Field(other) => other.when.as_ref(),
            Entry::Array(array) => array.when.as_ref(),
            Entry::Struct(inner) => inner.when.as_ref(),
            Entry::Padding(padding) => padding.when.as_ref(),
            Entry::Align(_) | Entry::Checksum(_) => None,
        };
        // A field's invalid_when (IR 2.6) is worked out with the entries'
        // values too, before the length is known.
        let invalid_when = match entry {
            Entry::Field(other) => other.invalid_when.as_ref(),
            _ => None,
        };
        let reader = match entry {
            Entry::Padding(_) => "padding".to_string(),
            Entry::Align(_) => "an align".to_string(),
            Entry::Field(other) => other.name.clone(),
            Entry::Array(array) => array.name.clone(),
            Entry::Struct(inner) => inner.name.clone(),
            Entry::Checksum(checksum) => checksum.name.clone(),
        };
        for (condition, key) in [(when, "condition"), (invalid_when, "invalid_when")] {
            if condition.is_some_and(|condition| reads_field(condition, name)) {
                report.error(
                    Code::ReferenceType,
                    &field_place,
                    format!(
                        "{name} holds the packet's length, which encoding works out from the \
                         entries present, so {reader}'s {key} can't read it"
                    ),
                );
            }
        }
        let what = match entry {
            Entry::Field(other) => match &other.length {
                Some(ByteLength::Field { from, .. }) if from.field == name => {
                    format!("{}'s length", other.name)
                }
                _ => continue,
            },
            Entry::Array(array)
                if array.counts().into_iter().any(
                    |count| matches!(count, Some(Count::Field(from)) if from.field == name),
                ) =>
            {
                format!("{}'s count", array.name)
            }
            _ => continue,
        };
        report.error(
            Code::ReferenceType,
            &field_place,
            format!("{name} holds the packet's length, so it can't also give {what}"),
        );
    }
    // An invalid size is reported with the field.
    let bits = field.size_bits.filter(|bits| (1..=64).contains(bits))?;
    let max_raw = if bits == 64 {
        u64::MAX
    } else {
        (1_u64 << bits) - 1
    };
    if from.max_value(max_raw).is_none() {
        report.error(
            Code::FieldSize,
            place,
            format!(
                "{name} holds up to {max_raw}, which gives a length of {max_raw} * {} + {} \
                 bytes, past 2^64 - 1",
                from.multiply.unwrap_or(1),
                from.add.unwrap_or(0)
            ),
        );
    }
    Some((field, offset))
}

/// Whether `condition` reads field `name`.
fn reads_field(condition: &Condition, name: &str) -> bool {
    match condition {
        Condition::Compare { field, .. } | Condition::In { field, .. } => field == name,
        Condition::All { conditions } | Condition::Any { conditions } => {
            conditions.iter().any(|inner| reads_field(inner, name))
        }
        Condition::Not { condition } => reads_field(condition, name),
    }
}

/// A telemetry packet's length field, at its static position `offset`.
struct LengthRoles<'a> {
    set: &'a Set,
    family: Option<&'a Family>,
    packet: &'a Packet,
    field: &'a Field,
    offset: u64,
}

impl LengthRoles<'_> {
    /// The field holds nothing else a decoder reads it for: it isn't an
    /// identify key, whose value is fixed, nor a clock the packet's event
    /// time is read from, and no locator or CUC time code reads its bits,
    /// so encoding writes nothing else there.
    fn check(&self, place: &Place, report: &mut Report) {
        let LengthRoles {
            set,
            family,
            packet,
            field,
            offset,
        } = *self;
        let name = field.name.as_str();
        let mut roles = Vec::new();
        if packet.identify.contains_key(name) {
            roles.push("an identify key, whose value is fixed".to_string());
        }
        if packet.time_field.as_deref() == Some(name) {
            roles.push("the packet's time field".to_string());
        }
        match &set.time {
            Some(Time::Gps { week_field, .. })
                if packet.time_field.is_some() && week_field == name =>
            {
                roles.push("its GPS week field".to_string());
            }
            Some(Time::Boot { correlate, .. })
                if correlate.packet == packet.name
                    && (correlate.clock_field == name || correlate.boot_field == name) =>
            {
                roles.push("a clock its asset's boot instant is worked out from".to_string());
            }
            _ => {}
        }
        for role in roles {
            report.error(
                Code::ReferenceType,
                place,
                format!("{name} holds the packet's length, so it can't be {role}"),
            );
        }
        let end = offset.saturating_add(u64::from(field.size_bits.unwrap_or(0)));
        let mut regions: Vec<(String, u64, u64)> = Vec::new();
        if let Some(family) = family {
            for (what, locator) in [
                ("alias", Some(&family.alias)),
                ("version", family.version.as_ref()),
            ] {
                if let Some((start, size)) = locator.and_then(payload_bits) {
                    regions.push((
                        format!("bits family {}'s {what} locator reads", family.name),
                        start,
                        start + size,
                    ));
                }
            }
        }
        if let Some(Time::Cuc {
            offset_bits,
            coarse_bytes,
            fine_bytes,
            ..
        }) = &set.time
        {
            let start = u64::from(*offset_bits);
            let size = (u64::from(*coarse_bytes) + u64::from(*fine_bytes)) * 8;
            regions.push(("the CUC time code's bits".to_string(), start, start + size));
        }
        for (what, start, stop) in regions {
            if start < end && offset < stop {
                report.error(
                    Code::ReferenceType,
                    place,
                    format!(
                        "{name} holds the packet's length, so it can't take any of {what}, \
                         which encoding writes there"
                    ),
                );
            }
        }
    }
}

/// A top-level field of a packet by name, with its position in `entries`.
fn top_level_field<'a>(packet: &'a Packet, name: &str) -> Option<(usize, &'a Field)> {
    packet
        .entries
        .iter()
        .enumerate()
        .find_map(|(index, entry)| match entry {
            Entry::Field(field) if field.name == name => Some((index, field)),
            _ => None,
        })
}

fn check_types<'a>(
    set: &'a Set,
    scope: &Scope,
    place: &Place,
    report: &mut Report,
) -> BTreeMap<&'a str, usize> {
    for (name, struct_type) in &set.types {
        let type_place = place.map_item("types", name, "type");
        if !is_identifier(name) {
            report.error(
                Code::InvalidName,
                &type_place,
                "type names are letters, digits and '_', not starting with a digit",
            );
        }
        check_vendor_name(struct_type.vendor_name.as_ref(), name, &type_place, report);
        if struct_type.entries.is_empty() {
            report.error(
                Code::Empty,
                &type_place.key("entries"),
                "a struct type has at least one entry",
            );
        }
        check_entries(
            &struct_type.entries,
            Container::StructType,
            scope,
            &type_place,
            report,
        );
    }
    check_type_graph(&set.types, place, report)
}

fn check_packets(
    set: &Set,
    family: Option<&Family>,
    scope: &Scope,
    type_sizes: &BTreeMap<&str, u64>,
    place: &Place,
    report: &mut Report,
) {
    let encoding = family.map(|f| f.encoding);
    let clock_types = clock_types(set.time.as_ref());
    let mut names: BTreeMap<&str, usize> = BTreeMap::new();
    let mut identities = Vec::with_capacity(set.packets.len());
    for (index, packet) in set.packets.iter().enumerate() {
        let packet_place = place.item("packets", index, "packet", &packet.name);
        if !is_identifier(&packet.name) {
            report.error(
                Code::InvalidName,
                &packet_place.key("name"),
                "packet names are letters, digits and '_', not starting with a digit",
            );
        }
        check_vendor_name(
            packet.vendor_name.as_ref(),
            &packet.name,
            &packet_place,
            report,
        );
        if let Some(first) = names.get(packet.name.as_str()) {
            report.duplicate(
                Code::DuplicateName,
                &packet_place,
                &place.at("packets", *first),
                format!("packet {} is defined twice in this set", packet.name),
            );
        } else {
            names.insert(&packet.name, index);
        }

        if let Some(time_field) = &packet.time_field {
            let field_place = packet_place.key("time_field");
            match clock_types {
                None => report.error(
                    Code::TimeField,
                    &field_place,
                    "time_field only applies when the set's time is boot, elapsed or gps",
                ),
                Some((types, unit)) => match top_level_field(packet, time_field) {
                    Some((index, field)) => check_clock_field(
                        field,
                        "time_field",
                        (types, unit, absolute_clock(set.time.as_ref())),
                        &field_place,
                        &packet_place.item("entries", index, "field", &field.name),
                        report,
                    ),
                    None => report.error(
                        Code::UnknownEntry,
                        &field_place,
                        format!("packet {} has no top-level field {time_field}", packet.name),
                    ),
                },
            }
            // A GPS time also needs the week, in a field of the same name in
            // every timed packet.
            if let Some(Time::Gps { week_field, .. }) = &set.time {
                match top_level_field(packet, week_field) {
                    Some((index, field)) => check_clock_field(
                        field,
                        "week field",
                        (&[ScalarType::Uint], "wk", None),
                        &field_place,
                        &packet_place.item("entries", index, "field", &field.name),
                        report,
                    ),
                    None => report.error(
                        Code::UnknownEntry,
                        &field_place,
                        format!(
                            "packet {} has a time_field, so it needs the GPS week field \
                             {week_field} at its top level",
                            packet.name
                        ),
                    ),
                }
            }
        }
        if packet.length.is_some() && encoding.is_some_and(|e| e != Encoding::Binary) {
            report.error(
                Code::WrongEncoding,
                &packet_place.key("length"),
                "only binary payloads have a length",
            );
        } else if let Some(Length::Field(from)) = &packet.length {
            let length_place = packet_place.key("length");
            let holder = format!("packet {}", packet.name);
            let field = check_length_field(
                from,
                &packet.entries,
                type_sizes,
                &holder,
                &length_place,
                report,
            );
            if let Some((field, offset)) = field {
                let roles = LengthRoles {
                    set,
                    family,
                    packet,
                    field,
                    offset,
                };
                roles.check(&length_place.key("field"), report);
            }
        }
        identities.push(resolve_identify(
            index,
            packet,
            family,
            type_sizes,
            &packet_place,
            report,
        ));
        check_entries(
            &packet.entries,
            Container::Packet,
            scope,
            &packet_place,
            report,
        );
        for (index, composite) in packet.composites.iter().enumerate() {
            let composite_place =
                packet_place.item("composites", index, "composite", &composite.canonical);
            check_canonical(
                &composite.canonical,
                scope,
                &composite_place.key("canonical"),
                report,
            );
            if composite.members.is_empty() {
                report.error(
                    Code::Empty,
                    &composite_place.key("members"),
                    "a composite lists its member entries",
                );
            }
            check_composite_invalid(composite, &composite_place, report);
        }
    }
    check_ambiguity(set, &identities, place, report);
}

/// What an identify key reads, so keys in different packets can be compared
/// by what they read rather than by name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum KeyId {
    Metadata(String),
    Pointer(String),
    /// A field at a known position, read in `order` as `form`: the same
    /// bits read in the other order, or as another form, are another key.
    Bits {
        offset: u64,
        size: u32,
        form: IntForm,
        order: Order,
    },
    /// Whole bytes at a known byte-aligned position: a fixed-length string
    /// constant of a command packet, as the bytes it writes.
    Bytes {
        offset: u64,
        length: u32,
    },
    /// Every byte from a known byte-aligned position to the packet's end,
    /// but for the `trailing_bits` after it (IR 2.5): a command packet's
    /// string constant that runs to the end, as the bytes it writes. Equal
    /// to no `Bytes` key at the same position, nor to one that leaves
    /// other bits at the end or ends the packet elsewhere.
    Rest {
        offset: u64,
        trailing_bits: u64,
        end: PacketEnd,
    },
    /// A field whose position isn't known statically: equal to no other key.
    Unplaced {
        packet: usize,
        name: String,
    },
}

/// Where a packet ends, as its `length` says (`decoding.md` §5.1), for a
/// key read up to there (`encoding.md` §7.2).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PacketEnd {
    /// The payload's end: the packet has no length, or an `at_least` one.
    Payload,
    /// After this many bytes, in a payload that has them.
    Exact(u32),
    /// Where its length field says, in a payload that has that many bytes.
    Field(LengthField),
}

impl PacketEnd {
    pub(crate) fn of(length: Option<&Length>, field: Option<&LengthField>) -> PacketEnd {
        match (length, field) {
            (Some(Length::Exact { bytes }), _) => PacketEnd::Exact(*bytes),
            (Some(Length::Field(_)), Some(field)) => PacketEnd::Field(field.clone()),
            _ => PacketEnd::Payload,
        }
    }

    /// How many bytes of `payload` the packet is; `None` when it doesn't
    /// end inside the payload, or its length can't be read or is below 0.
    pub(crate) fn within(&self, payload: &[u8]) -> Option<usize> {
        match self {
            PacketEnd::Payload => Some(payload.len()),
            PacketEnd::Exact(bytes) => usize::try_from(*bytes)
                .ok()
                .filter(|bytes| *bytes <= payload.len()),
            PacketEnd::Field(field) => {
                let length = field.read(payload).ok()?;
                usize::try_from(length)
                    .ok()
                    .filter(|length| *length <= payload.len())
            }
        }
    }
}

/// A packet's length field (IR 2.5) as decoding reads it: at its static
/// position, unsigned, in its byte order (big inside one byte, where both
/// read alike, so two packets that read the same bits read the same
/// length), as `raw * multiply + add`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct LengthField {
    pub(crate) offset: u64,
    pub(crate) size: u32,
    pub(crate) order: Order,
    pub(crate) multiply: u32,
    pub(crate) add: i64,
}

impl LengthField {
    /// The length of a validated packet's `length` field, or `None`.
    pub(crate) fn of(
        length: Option<&Length>,
        entries: &[Entry],
        family: &Family,
        type_sizes: &BTreeMap<&str, u64>,
    ) -> Option<LengthField> {
        let from = length?.length_field()?;
        let offsets = static_offsets(entries, type_sizes);
        let (index, field) = entries
            .iter()
            .enumerate()
            .find_map(|(index, entry)| match entry {
                Entry::Field(field) if field.name == from.field => Some((index, field)),
                _ => None,
            })?;
        let offset = offsets.get(index).copied().flatten()?;
        let size = field.size_bits?;
        Some(LengthField {
            offset,
            size,
            order: key_order(field, family, offset, size),
            multiply: from.multiply.unwrap_or(1),
            add: from.add.unwrap_or(0),
        })
    }

    /// Where the field ends, in bits from the packet's start.
    pub(crate) fn end_bits(&self) -> u64 {
        self.offset.saturating_add(u64::from(self.size))
    }

    /// The length `payload` says the packet is, in bytes, which may be
    /// below 0: `raw * multiply + add`. An error when the payload ends
    /// before the field does.
    pub(crate) fn read(&self, payload: &[u8]) -> Result<i128, crate::bits::BitsError> {
        let raw = crate::bits::read_bits(payload, self.offset, self.size, self.order)?;
        Ok(i128::from(raw) * i128::from(self.multiply) + i128::from(self.add))
    }
}

/// Where every entry of a binary set's containers can be, worked out by
/// the walk [`check_layout`] makes. Only meaningful for a validated set and
/// its family; `None` for a self-describing one.
pub(crate) fn layout_of(set: &Set, family: &Family) -> Option<SetLayout> {
    if family.encoding != Encoding::Binary {
        return None;
    }
    // A set only an earlier release builds may be placed only as it was.
    laid_out(set, family, Sizing::Spec).or_else(|| laid_out(set, family, Sizing::To0_5))
}

fn laid_out(set: &Set, family: &Family, sizing: Sizing) -> Option<SetLayout> {
    // A validated set reports nothing here.
    let mut scratch = Report::default();
    let place = Place::root("");
    let heights = check_type_graph(&set.types, &place, &mut scratch);
    let type_sizes = exact_type_sizes(&set.types, &heights);
    let mut layout = Layout {
        binary: true,
        byte_order: family.byte_order,
        bit_order: family.bit_order.unwrap_or(BitOrder::MsbFirst),
        types: BTreeMap::new(),
        type_sizes: type_sizes.clone(),
        sizing,
    };
    let laid = |name: &str,
                entries: &[Entry],
                placed: (Option<Shape>, Vec<Option<Placement>>)|
     -> Option<(ContainerLayout, Shape)> {
        let (shape, placements) = placed;
        let shape = shape?;
        let placements: Vec<Placement> = placements.into_iter().collect::<Option<_>>()?;
        let entries = placements
            .into_iter()
            .zip(static_offsets(entries, &type_sizes))
            .map(|(placement, offset)| Placement {
                static_offset_bits: offset,
                ..placement
            })
            .collect();
        let container = ContainerLayout {
            name: name.to_string(),
            entries,
            size_min_bits: shape.size.min,
            size_max_bits: shape.size.max,
        };
        Some((container, shape))
    };
    let mut order: Vec<(&String, &StructType)> = set.types.iter().collect();
    order.sort_by_key(|(name, _)| heights.get(name.as_str()).copied().unwrap_or(0));
    let mut types = BTreeMap::new();
    for (name, struct_type) in order {
        let placed = layout.place_container(
            &struct_type.entries,
            None,
            Container::StructType,
            &place,
            &mut scratch,
        );
        let (container, shape) = laid(name, &struct_type.entries, placed)?;
        layout.types.insert(name, shape);
        types.insert(name.clone(), container);
    }
    let mut packets = Vec::new();
    for packet in &set.packets {
        let placed = layout.place_container(
            &packet.entries,
            packet.length.as_ref(),
            Container::Packet,
            &place,
            &mut scratch,
        );
        packets.push(laid(&packet.name, &packet.entries, placed)?.0);
    }
    let mut commands = Vec::new();
    for packet in &set.commands {
        let placed = layout.place_container(
            &packet.entries,
            packet.length.as_ref(),
            Container::Command,
            &place,
            &mut scratch,
        );
        commands.push(laid(&packet.name, &packet.entries, placed)?.0);
    }
    Some(SetLayout {
        packets,
        commands,
        types,
    })
}

/// The static position (`decoding.md` §5.2) of each of `entries`, a
/// container of a set with these struct types, before the set is
/// validated: a struct type that's undefined or in a cycle has no exact
/// size, so what follows it has no static position.
pub(crate) fn entry_offsets(
    types: &BTreeMap<String, StructType>,
    entries: &[Entry],
) -> Vec<Option<u64>> {
    // A set in progress may have problems; they're validation's to report.
    let mut scratch = Report::default();
    let heights = check_type_graph(types, &Place::root(""), &mut scratch);
    let type_sizes = exact_type_sizes(types, &heights);
    static_offsets(entries, &type_sizes)
}

/// The identify keys of each packet of a set, resolved exactly as
/// validation resolves them, so the decoder identifies packets the way the
/// ambiguity check assumed. Also the exact size of each struct type that
/// has one. Only meaningful for a validated set and its family.
pub(crate) fn decoding_facts<'a>(
    set: &'a Set,
    family: &Family,
) -> (Vec<BTreeMap<KeyId, KeySet>>, BTreeMap<&'a str, u64>) {
    // A validated set reports nothing here.
    let mut scratch = Report::default();
    let place = Place::root("");
    let heights = check_type_graph(&set.types, &place, &mut scratch);
    let type_sizes = exact_type_sizes(&set.types, &heights);
    let identities = set
        .packets
        .iter()
        .enumerate()
        .map(|(index, packet)| {
            resolve_identify(
                index,
                packet,
                Some(family),
                &type_sizes,
                &place,
                &mut scratch,
            )
            .keys
        })
        .collect();
    (identities, type_sizes)
}

struct Identity {
    keys: BTreeMap<KeyId, KeySet>,
    /// Field keys whose position isn't known, for the diagnostic's advice.
    unplaced: Vec<String>,
    /// False when the family is unknown or a key didn't resolve: the
    /// identity is then partial, and comparing it would report overlaps
    /// that are really the earlier error.
    complete: bool,
}

fn resolve_identify(
    packet_index: usize,
    packet: &Packet,
    family: Option<&Family>,
    type_sizes: &BTreeMap<&str, u64>,
    place: &Place,
    report: &mut Report,
) -> Identity {
    let offsets = static_offsets(&packet.entries, type_sizes);
    let mut identity = Identity {
        keys: BTreeMap::new(),
        unplaced: Vec::new(),
        complete: family.is_some(),
    };
    for (key, value) in &packet.identify {
        let key_place = place.map_item("identify", key, "identify");
        check_identify_scalars(value, &key_place, report);
        let Some(family) = family else {
            continue;
        };
        let packet_keys = PacketKeys {
            index: packet_index,
            packet,
            family,
            offsets: &offsets,
        };
        let resolved = packet_keys.resolve(key, value, &key_place, &mut identity.unplaced, report);
        match resolved {
            Some((id, value)) => {
                identity.keys.insert(id, value);
            }
            None => identity.complete = false,
        }
    }
    identity
}

/// What resolving one packet's identify keys needs.
struct PacketKeys<'a> {
    index: usize,
    packet: &'a Packet,
    family: &'a Family,
    offsets: &'a [Option<u64>],
}

impl PacketKeys<'_> {
    fn resolve(
        &self,
        key: &str,
        value: &IdentifyValue,
        place: &Place,
        unplaced: &mut Vec<String>,
        report: &mut Report,
    ) -> Option<(KeyId, KeySet)> {
        let PacketKeys {
            index: packet_index,
            packet,
            family,
            offsets,
        } = *self;
        let declared = family.metadata.iter().any(|m| m == key);
        if key.is_empty() && family.encoding == Encoding::Json {
            report.error(
                Code::InvalidPointer,
                place,
                "the empty pointer is the whole document, a JSON object (decoding.md §5.3), \
                 never a string or an integer to identify by; point it at a member, like \"/ch\"",
            );
            return None;
        }
        if key.starts_with('/') {
            if family.encoding == Encoding::Binary {
                report.error(
                    Code::WrongEncoding,
                    place,
                    "JSON Pointer keys only apply to self-describing payloads; binary packets \
                 identify by their own top-level fields or declared metadata",
                );
                return None;
            }
            check_pointer(key, place, report);
            let set = key_set(value, &Reads::Pointer, place, report)?;
            return Some((KeyId::Pointer(key.to_string()), set));
        }
        let field = match family.encoding {
            Encoding::Binary => top_level_field(packet, key),
            Encoding::Json => None,
        };
        match (field, declared) {
            (Some(_), true) => {
                report.error(
                    Code::DuplicateName,
                    place,
                    format!(
                        "{key} names both a top-level field of packet {} and metadata family {} \
                     declares, so which one identifies the packet is unclear; rename the field \
                     or the metadata",
                        packet.name, family.name
                    ),
                );
                None
            }
            (Some((index, field)), false) => {
                let set = key_set(value, &Reads::Field(field), place, report)?;
                let id = match (offsets[index], field.size_bits, fixed_bytes(field)) {
                    (Some(offset), Some(size), _) if field.when.is_none() => KeyId::Bits {
                        offset,
                        size,
                        form: IntForm::of(field.ty, field.signed)?,
                        order: key_order(field, family, offset, size),
                    },
                    // A bytes field at a known byte boundary: its bytes,
                    // compared exactly (IR 2.6).
                    (Some(offset), None, Some(length))
                        if field.when.is_none() && offset.is_multiple_of(8) =>
                    {
                        KeyId::Bytes { offset, length }
                    }
                    _ => {
                        unplaced.push(key.to_string());
                        KeyId::Unplaced {
                            packet: packet_index,
                            name: key.to_string(),
                        }
                    }
                };
                Some((id, set))
            }
            (None, true) => {
                let set = key_set(value, &Reads::Metadata, place, report)?;
                Some((KeyId::Metadata(key.to_string()), set))
            }
            (None, false) => {
                let what = if family.encoding == Encoding::Binary {
                    format!(
                        "{key:?} is neither a top-level field of packet {} nor a metadata name \
                     family {} declares",
                        packet.name, family.name
                    )
                } else {
                    format!(
                        "{key:?} is neither a JSON Pointer (\"/ch\") nor a metadata name family {} \
                     declares",
                        family.name
                    )
                };
                report.error(Code::UnknownMetadata, place, what);
                None
            }
        }
    }
}

/// The order an identify key at these bits is read in: the field's own byte
/// order, else its family's. Inside one byte both read the same, so such a
/// key is the same key whichever order its field names. Layout validation
/// already refuses a `byte_order` there; this keeps a refused definition
/// from adding an ambiguity error on top.
pub(super) fn key_order(field: &Field, family: &Family, offset: u64, size: u32) -> Order {
    // A binary family without one is reported; big keeps the checks going.
    let order = Order::of(family).unwrap_or(Order::BIG_BYTES);
    if offset % 8 + u64::from(size) <= 8 {
        return order.with(Some(ByteOrder::Big));
    }
    order.with(field.byte_order)
}

/// Every constant an identify key's value holds, each one a JSON reader
/// keeps, and a typed integer (IR 2.7) one that needs typing (checked
/// whatever the key reads).
fn check_identify_scalars(value: &IdentifyValue, place: &Place, report: &mut Report) {
    match value {
        IdentifyValue::Is(value) => check_constant(value, place, report),
        IdentifyValue::Set(IdentifySet::Ne { value }) => {
            check_constant(value, &place.key("value"), report);
        }
        IdentifyValue::Set(IdentifySet::In { values }) => {
            for (index, value) in values.iter().enumerate() {
                let place = place.key("values").index(index);
                check_constant(value, &place, report);
            }
        }
        IdentifyValue::Set(IdentifySet::Range { min, max }) => {
            for (name, bound) in [("min", min), ("max", max)] {
                if let Some(bound) = bound {
                    check_scalar(bound, "range bound", &place.key(name), report);
                }
            }
        }
    }
}

fn check_constant(constant: &Constant, place: &Place, report: &mut Report) {
    match constant {
        Constant::Scalar(scalar) => check_scalar(scalar, "identify value", place, report),
        Constant::Integer(text) => {
            check_typed(text, Code::IdentifyValue, &place.key("integer"), report);
        }
    }
}

/// A typed integer's text (IR 2.7, `decoding.md` §4), at `place`, its
/// `integer` member: `code` is its owner's, an identify value's or a set
/// version's.
fn check_typed(text: &str, code: Code, place: &Place, report: &mut Report) {
    match typed_integer(text) {
        Ok(_) => {}
        Err(NotTyped::Spelling) => report.error(
            code,
            place,
            format!(
                "a typed integer is an integer in its one decimal spelling (an optional -, no \
                 leading zeros, not -0), which {text:?} isn't"
            ),
        ),
        Err(NotTyped::Number(n)) => report.error(
            Code::IntegerAsString,
            place,
            format!(
                "{n} is within ±(2^53 - 1), where an integer is written as the number, typed or \
                 not; write it as {n}"
            ),
        ),
        Err(NotTyped::Outside) => report.error(
            code,
            place,
            format!(
                "{text} is outside -2^63 to 2^64 - 1, the integers a JSON Pointer reads, so it \
                 can never match"
            ),
        ),
    }
}

/// How an identify key reads its value from a message (`decoding.md`
/// §3.2, §4): a field's integer or bytes, metadata by value, or the JSON
/// value at a pointer exactly.
enum Reads<'a> {
    Field(&'a Field),
    Metadata,
    Pointer,
}

impl Reads<'_> {
    /// A constant as the key compares it, when the key can read it.
    fn value(&self, value: &Constant, place: &Place, report: &mut Report) -> Option<KeyValue> {
        let scalar = match (value, self) {
            (Constant::Scalar(scalar), _) => scalar,
            // Its text is checked with the other constants.
            (Constant::Integer(text), Reads::Pointer) => {
                return typed_integer(text).ok().map(KeyValue::Int);
            }
            (Constant::Integer(text), _) => {
                let instead = match self.bytes_field() {
                    Some(_) => "a bytes key's value is its bytes in lowercase hex".to_string(),
                    None => format!(
                        "this key compares by value, so write the integer as the string {text:?}"
                    ),
                };
                report.error(
                    Code::IdentifyValue,
                    &place.key("integer"),
                    format!(
                        "an integer is typed only for a JSON Pointer key, where a string is \
                         text; {instead}"
                    ),
                );
                return None;
            }
        };
        match self {
            Reads::Field(field) => check_field_value(field, scalar, place, report),
            Reads::Metadata => {
                check_integer_spelling(scalar, "identify value", place, report);
                Some(by_value(scalar))
            }
            Reads::Pointer => Some(exact(scalar)),
        }
    }

    /// A range's bound: an integer, one the field holds for a field key.
    fn bound(&self, bound: &Scalar, place: &Place, report: &mut Report) -> Option<i128> {
        let field = match self {
            Reads::Field(field) => Some((*field, field_kind(field, place, report)?)),
            Reads::Metadata | Reads::Pointer => None,
        };
        check_integer_spelling(bound, "range bound", place, report);
        let Some(n) = integer_value(bound) else {
            report.error(
                Code::IdentifyValue,
                place,
                format!(
                    "range bound {} isn't an integer; a range holds integers",
                    show(bound)
                ),
            );
            return None;
        };
        let Some((field, kind)) = field else {
            return Some(n);
        };
        let (size, low, high) = field_values(field)?;
        if !(low..=high).contains(&n) {
            report.error(
                Code::IdentifyValue,
                place,
                format!(
                    "range bound {n} is outside what {kind} {size}-bit field {} holds ({low} to \
                     {high})",
                    field.name
                ),
            );
            return None;
        }
        Some(n)
    }

    /// The bytes field it reads, if it reads one.
    fn bytes_field(&self) -> Option<&Field> {
        match self {
            Reads::Field(field) if field.ty == ScalarType::Bytes => Some(field),
            _ => None,
        }
    }

    /// What the key can read; `None` where a field's size is already
    /// reported.
    fn domain(&self) -> Option<Domain> {
        match self {
            Reads::Field(field) if field.ty == ScalarType::Bytes => Some(Domain::BYTES),
            Reads::Field(field) => {
                let (_, low, high) = field_values(field)?;
                Some(Domain {
                    low,
                    high,
                    others: false,
                })
            }
            Reads::Metadata | Reads::Pointer => Some(Domain::INTEGER_OR_TEXT),
        }
    }
}

/// An identify key's value as the set of values it matches (IR 2.6 for a
/// set): each constant one the key can read, `in` two or more different
/// ones, a range of integers with a bound and more than one value; never
/// no value the key can read, nor every one, which tells no packets apart.
fn key_set(
    value: &IdentifyValue,
    reads: &Reads,
    place: &Place,
    report: &mut Report,
) -> Option<KeySet> {
    let set = match value {
        IdentifyValue::Is(value) => KeySet::One(reads.value(value, place, report)?),
        IdentifyValue::Set(IdentifySet::Ne { value }) => {
            KeySet::AllBut(reads.value(value, &place.key("value"), report)?)
        }
        IdentifyValue::Set(IdentifySet::In { values }) => {
            let list = place.key("values");
            if values.len() < 2 {
                report.error(
                    Code::IdentifyValue,
                    &list,
                    "a set of identify values lists two or more; a key that matches one value \
                     is written as that value",
                );
                return None;
            }
            let mut set = BTreeSet::new();
            let mut whole = true;
            for (index, value) in values.iter().enumerate() {
                let item = list.index(index);
                match reads.value(value, &item, report) {
                    Some(read) if set.contains(&read) => {
                        report.error(
                            Code::IdentifyValue,
                            &item,
                            format!(
                                "identify value {} is listed twice, as the key compares values",
                                show_constant(value)
                            ),
                        );
                        whole = false;
                    }
                    Some(read) => {
                        set.insert(read);
                    }
                    None => whole = false,
                }
            }
            if !whole {
                return None;
            }
            KeySet::Any(set)
        }
        IdentifyValue::Set(IdentifySet::Range { min, max }) => {
            if let Some(field) = reads.bytes_field() {
                report.error(
                    Code::IdentifyValue,
                    place,
                    format!(
                        "bytes have no order, so a key on bytes field {} matches one value, `in` \
                         or `ne`, never a range",
                        field.name
                    ),
                );
                return None;
            }
            if min.is_none() && max.is_none() {
                report.error(
                    Code::IdentifyValue,
                    place,
                    "a range gives min, max or both; without either it matches every integer",
                );
                return None;
            }
            let low = match min {
                Some(min) => Some(reads.bound(min, &place.key("min"), report)?),
                None => None,
            };
            let high = match max {
                Some(max) => Some(reads.bound(max, &place.key("max"), report)?),
                None => None,
            };
            if let (Some(low), Some(high)) = (low, high)
                && low >= high
            {
                let why = if low == high {
                    "a range of one value is written as that value"
                } else {
                    "min is above max, so the range holds nothing"
                };
                report.error(Code::IdentifyValue, place, why);
                return None;
            }
            KeySet::Range {
                min: low,
                max: high,
            }
        }
    };
    // A one-byte field holds 256 values, each of which `in` may list.
    let every_byte = reads.bytes_field().and_then(fixed_bytes) == Some(1)
        && matches!(&set, KeySet::Any(values) if values.len() == 256);
    if let Some(domain) = reads.domain() {
        let values = set.values(domain);
        let refused = if values.is_empty() {
            Some("this matches no value the key can read, so the packet never matches")
        } else if values.is_all(domain) || every_byte {
            Some(
                "this matches every value the key can read, so it tells no packets apart; leave \
                 the key out",
            )
        } else {
            None
        };
        if let Some(why) = refused {
            report.error(Code::IdentifyValue, place, why);
            return None;
        }
    }
    Some(set)
}

/// What kind of field a field key reads: an integer or bool.
fn field_kind(field: &Field, place: &Place, report: &mut Report) -> Option<&'static str> {
    match field.ty {
        ScalarType::Uint => Some("unsigned"),
        ScalarType::Int => Some("signed"),
        ScalarType::Bool => Some("bool"),
        _ => {
            report.error(
                Code::IdentifyValue,
                place,
                format!(
                    "identify keys that name a field need an integer, bool or bytes field; {} \
                     isn't one",
                    field.name
                ),
            );
            None
        }
    }
}

/// A field's size, and the lowest and highest integers it holds; `None`
/// for a size the layout check reports.
fn field_values(field: &Field) -> Option<(u32, i128, i128)> {
    let size = field.size_bits.filter(|s| (1..=64).contains(s))?;
    let (low, high) = IntForm::of(field.ty, field.signed)?.range(size);
    Some((size, low, high))
}

/// An identify value for a field key: an integer the field can hold, or
/// for a bytes field (IR 2.6) the bytes it holds, in lowercase hex.
fn check_field_value(
    field: &Field,
    value: &Scalar,
    place: &Place,
    report: &mut Report,
) -> Option<KeyValue> {
    if field.ty == ScalarType::Bytes {
        if fixed_bytes(field) == Some(0) {
            report.error(
                Code::IdentifyValue,
                place,
                format!(
                    "field {} holds no bytes, so every message holds the same, and it tells no \
                     packets apart",
                    field.name
                ),
            );
            return None;
        }
        return bytes_value(
            field,
            value,
            "identify value",
            Code::IdentifyValue,
            place,
            report,
        )
        .map(KeyValue::Bytes);
    }
    let kind = field_kind(field, place, report)?;
    check_integer_spelling(value, "identify value", place, report);
    let Some(n) = integer_value(value) else {
        report.error(
            Code::IdentifyValue,
            place,
            format!(
                "identify value {value:?} isn't an integer, so field {} can never hold it",
                field.name
            ),
        );
        return None;
    };
    // An invalid size is reported by the layout check; skip the range then.
    let (size, low, high) = field_values(field)?;
    if !(low..=high).contains(&n) {
        report.error(
            Code::IdentifyValue,
            place,
            format!(
                "identify value {n} is out of range for {kind} {size}-bit field {} ({low} to \
                 {high}), so it can never match",
                field.name
            ),
        );
        return None;
    }
    Some(KeyValue::Int(n))
}

/// Packets are tried most specific first. A message matches a packet when
/// every identify key matches. If two packets can both match one message,
/// the more specific one wins ([`more_specific`]); if neither is (they're
/// identical, or each matches messages the other doesn't), decoding would
/// depend on packet order, so that's an error.
fn check_ambiguity(set: &Set, identities: &[Identity], place: &Place, report: &mut Report) {
    for (index, later) in identities.iter().enumerate() {
        let conflicts: Vec<usize> = identities[..index]
            .iter()
            .enumerate()
            .filter(|(_, earlier)| overlap_without_winner(earlier, later))
            .map(|(i, _)| i)
            .collect();
        let Some(&first) = conflicts.first() else {
            continue;
        };
        let names: Vec<&str> = conflicts
            .iter()
            .take(3)
            .map(|i| set.packets[*i].name.as_str())
            .collect();
        let others = match conflicts.len() {
            4 => " and 1 other".to_string(),
            n if n > 4 => format!(" and {} others", n - 3),
            _ => String::new(),
        };
        let mut message = format!(
            "packet {} can match the same message as {}{others}, and neither is more specific \
             (with every key of the other's, each matching only values the other's matches, \
             and not the same); give them a key with values apart",
            set.packets[index].name,
            names.join(", ")
        );
        let unplaced: BTreeSet<&str> = later
            .unplaced
            .iter()
            .chain(&identities[first].unplaced)
            .map(String::as_str)
            .collect();
        if !unplaced.is_empty() {
            let list: Vec<&str> = unplaced.into_iter().collect();
            message.push_str(&format!(
                ". The position of {} isn't known without decoding, so it counts as a different \
                 key in each packet; an explicit offset_bits lets this check see it's the same \
                 field",
                list.join(", ")
            ));
        }
        report.error(
            Code::AmbiguousIdentify,
            &place
                .item("packets", index, "packet", &set.packets[index].name)
                .key("identify"),
            message,
        );
    }
}

fn overlap_without_winner(a: &Identity, b: &Identity) -> bool {
    if !a.complete || !b.complete {
        return false;
    }
    // One message matches both only if each key they share has a value in
    // both sets; a key one of them leaves out matches anything there.
    let apart = a.keys.iter().any(|(key, set)| {
        b.keys.get(key).is_some_and(|other| {
            let domain = Domain::of(key);
            !set.values(domain).meets(&other.values(domain))
        })
    });
    !apart && !more_specific(a, b) && !more_specific(b, a)
}

/// Whether `a` is more specific than `b` (`decoding.md` §4): it has every
/// key `b` has, each matching only values `b`'s matches, and it isn't the
/// same as `b`. With one value a key, that's keys strictly containing the
/// other's, as before sets (IR 2.6).
fn more_specific(a: &Identity, b: &Identity) -> bool {
    let mut same = a.keys.len() == b.keys.len();
    for (key, other) in &b.keys {
        let Some(set) = a.keys.get(key) else {
            return false;
        };
        let domain = Domain::of(key);
        let (values, other) = (set.values(domain), other.values(domain));
        if !values.within(&other) {
            return false;
        }
        same &= values == other;
    }
    !same
}

/// The entries of a container: names, and each entry's own rules. A
/// struct type can't hold a checksum; a command packet's telemetry-only
/// keys are reported by command.rs.
fn check_entries(
    entries: &[Entry],
    kind: Container,
    scope: &Scope,
    container: &Place,
    report: &mut Report,
) {
    let top_level = kind != Container::StructType;
    let mut names: BTreeMap<&str, usize> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        let (label, name, vendor_name) = match entry {
            Entry::Field(field) => (
                "field",
                Some(field.name.as_str()),
                field.vendor_name.as_ref(),
            ),
            Entry::Array(array) => (
                "array",
                Some(array.name.as_str()),
                array.vendor_name.as_ref(),
            ),
            Entry::Struct(entry) => (
                "struct",
                Some(entry.name.as_str()),
                entry.vendor_name.as_ref(),
            ),
            Entry::Checksum(checksum) => (
                "checksum",
                Some(checksum.name.as_str()),
                checksum.vendor_name.as_ref(),
            ),
            Entry::Padding(_) => ("padding", None, None),
            Entry::Align(_) => ("align", None, None),
        };
        let place = container.item("entries", index, label, name.unwrap_or(""));
        if let Some(name) = name {
            check_vendor_name(vendor_name, name, &place, report);
            if !is_identifier(name) {
                report.error(
                    Code::InvalidName,
                    &place.key("name"),
                    "entry names are letters, digits and '_', not starting with a digit (no dots \
                     or brackets: output paths use them)",
                );
            }
            if let Some(first) = names.get(name) {
                report.duplicate(
                    Code::DuplicateName,
                    &place,
                    &container.at("entries", *first),
                    format!("entry {name} is defined twice here"),
                );
            } else {
                names.insert(name, index);
            }
        }
        match entry {
            Entry::Field(field) => check_field(field, kind, scope, &place, report),
            Entry::Array(array) => check_array(array, kind, scope, &place, report),
            Entry::Struct(entry) => {
                check_type_ref(&entry.struct_type, scope, &place.key("struct"), report);
                if let Some(pointer) = &entry.pointer {
                    check_pointer(pointer, &place.key("pointer"), report);
                }
                if let Some(when) = &entry.when {
                    check_condition(when, &place.key("when"), 1, report);
                }
            }
            Entry::Padding(padding) => {
                if let Some(when) = &padding.when {
                    check_condition(when, &place.key("when"), 1, report);
                }
            }
            Entry::Align(_) => {}
            Entry::Checksum(checksum) => check_checksum(checksum, top_level, &place, report),
        }
    }
}

/// A checksum covers whole bytes of a packet up to its own start, with
/// parameters that fit its width. That it covers at least one wherever
/// the entries before it put it is checked with the layout, which knows
/// where that can be.
fn check_checksum(checksum: &ChecksumEntry, top_level: bool, place: &Place, report: &mut Report) {
    if !top_level {
        report.error(
            Code::Checksum,
            place,
            "a checksum covers a packet's bytes, so it sits at the packet's top level, not in a \
             struct type",
        );
    }
    let algorithm_place = place.key("algorithm");
    let width = match &checksum.algorithm {
        Checksum::Crc { width, .. } | Checksum::Sum { width } => Some(*width),
        Checksum::Xor {} | Checksum::Iso8473 {} => None,
    };
    if let Some(width) = width
        && !checksum::is_width(width)
    {
        report.error(
            Code::Checksum,
            &algorithm_place.key("width"),
            format!("a checksum is whole bytes from 8 to 64 bits wide, not {width}"),
        );
    }
    if let Checksum::Crc {
        width,
        poly,
        init,
        xor_out,
        ..
    } = &checksum.algorithm
    {
        for (key, value) in [("poly", poly), ("init", init), ("xor_out", xor_out)] {
            let value_place = algorithm_place.key(key);
            check_scalar(value, key, &value_place, report);
            check_integer_spelling(value, key, &value_place, report);
            let fits = checksum::is_width(*width)
                && integer_value(value)
                    .and_then(|n| u64::try_from(n).ok())
                    .is_some_and(|n| n <= checksum::mask(u32::from(*width)));
            if checksum::is_width(*width) && !fits {
                report.error(
                    Code::Checksum,
                    &value_place,
                    format!("{key} is an unsigned integer that fits the CRC's {width} bits"),
                );
            }
        }
    }
    if let Some(from) = checksum.from_bits {
        if !from.is_multiple_of(8) {
            report.error(
                Code::Alignment,
                &place.key("from_bits"),
                format!(
                    "a checksum covers whole bytes, so from_bits is a byte boundary, not {from}"
                ),
            );
        }
        if let Some(offset) = checksum.offset_bits
            && from > offset
        {
            report.error(
                Code::Checksum,
                &place.key("from_bits"),
                format!(
                    "a checksum covers bytes before its own start ({offset}), so from_bits can't \
                     be {from}"
                ),
            );
        }
    }
}

fn check_field(field: &Field, kind: Container, scope: &Scope, place: &Place, report: &mut Report) {
    if let Some(canonical) = field
        .canonical
        .as_ref()
        .filter(|_| kind != Container::Command)
    {
        check_canonical(canonical, scope, &place.key("canonical"), report);
    }
    if let Some(pointer) = &field.pointer {
        check_member_pointer(pointer, "a field", &place.key("pointer"), report);
    }
    if let Some(unit) = &field.unit {
        check_unit_code(unit, &place.key("unit"), report);
    }
    check_time_unit(
        field.conversion.as_ref(),
        field.unit.is_some(),
        place,
        report,
    );
    check_text(field.text, place, report);
    if let Some(conversion) = &field.conversion {
        check_conversion(conversion, &place.key("conversion"), report);
    }
    if let Some(inverse) = &field.inverse {
        check_conversion(inverse, &place.key("inverse"), report);
    }
    check_invalid(&field.invalid, place, report);
    if let Some(invalid_when) = &field.invalid_when {
        check_condition(invalid_when, &place.key("invalid_when"), 1, report);
    }
    if let Some(when) = &field.when {
        check_condition(when, &place.key("when"), 1, report);
    }
}

/// A field or element through a `time` conversion gives an instant, which
/// has no unit.
fn check_time_unit(
    conversion: Option<&Conversion>,
    has_unit: bool,
    place: &Place,
    report: &mut Report,
) {
    if has_unit && matches!(conversion, Some(Conversion::Time { .. })) {
        report.error(
            Code::ConversionType,
            &place.key("unit"),
            "a time conversion gives an instant, which has no unit",
        );
    }
}

fn check_text(text: Option<TextEncoding>, place: &Place, report: &mut Report) {
    if text == Some(TextEncoding::Utf8) {
        report.error(
            Code::ExplicitDefault,
            &place.key("text"),
            "utf8 is the default text encoding; omit text",
        );
    }
}

fn check_array(
    array: &ArrayEntry,
    kind: Container,
    scope: &Scope,
    place: &Place,
    report: &mut Report,
) {
    if let Some(canonical) = array
        .canonical
        .as_ref()
        .filter(|_| kind != Container::Command)
    {
        check_canonical(canonical, scope, &place.key("canonical"), report);
    }
    if let Some(interval) = array.sample_interval_ms {
        let interval_place = place.key("sample_interval_ms");
        check_finite(interval, "sample_interval_ms", &interval_place, report);
        if interval.is_finite() && interval <= 0.0 {
            report.error(
                Code::SampleInterval,
                &interval_place,
                format!("sample_interval_ms must be positive, not {interval}"),
            );
        }
        if array.canonical.is_none() {
            report.error(
                Code::SampleInterval,
                &interval_place,
                "sample_interval_ms spaces out canonical samples, so it needs canonical",
            );
        }
    }
    if let Some(pointer) = &array.pointer {
        check_member_pointer(pointer, "an array", &place.key("pointer"), report);
    }
    if array.sample_interval_ms.is_some() && matches!(array.element, Element::Array(_)) {
        report.error(
            Code::SampleInterval,
            &place.key("sample_interval_ms"),
            "sample_interval_ms times an array's elements one after another, and this array's \
             elements are arrays: an array of arrays has more than one dimension",
        );
    }
    check_array_element(&array.element, scope, &place.key("element"), report);
    if let Some(when) = &array.when {
        check_condition(when, &place.key("when"), 1, report);
    }
}

/// An array's element, and an array element's own, at any depth.
fn check_array_element(element: &Element, scope: &Scope, place: &Place, report: &mut Report) {
    match element {
        Element::Scalar(element) => check_element(element, place, report),
        Element::Struct { name } => check_type_ref(name, scope, place, report),
        Element::Array(inner) => {
            check_array_element(&inner.element, scope, &place.key("element"), report);
        }
    }
}

fn check_element(element: &ScalarElement, place: &Place, report: &mut Report) {
    if let Some(unit) = &element.unit {
        check_unit_code(unit, &place.key("unit"), report);
    }
    check_time_unit(
        element.conversion.as_ref(),
        element.unit.is_some(),
        place,
        report,
    );
    check_text(element.text, place, report);
    if let Some(conversion) = &element.conversion {
        check_conversion(conversion, &place.key("conversion"), report);
    }
    if let Some(inverse) = &element.inverse {
        check_conversion(inverse, &place.key("inverse"), report);
    }
    check_invalid(&element.invalid, place, report);
}

fn check_invalid(invalid: &[Scalar], place: &Place, report: &mut Report) {
    for (index, value) in invalid.iter().enumerate() {
        check_scalar(value, "invalid value", &place.at("invalid", index), report);
    }
}

/// A composite's `invalid` (IR 2.6) lists a value for each member, in the
/// members' order. Whether each suits its member is checked with the
/// composite's mapping, once the members resolve.
fn check_composite_invalid(composite: &Composite, place: &Place, report: &mut Report) {
    for (index, values) in composite.invalid.iter().enumerate() {
        let values_place = place.at("invalid", index);
        if !composite.members.is_empty() && values.len() != composite.members.len() {
            report.error(
                Code::CompositeShape,
                &values_place,
                format!(
                    "these invalid values are {} for {} members; a composite's list one value \
                     for each member, in their order",
                    values.len(),
                    composite.members.len()
                ),
            );
        }
        for (k, value) in values.iter().enumerate() {
            check_scalar(value, "invalid value", &values_place.index(k), report);
        }
    }
}

/// A `time` conversion that counts gives `epoch`, `scale` and `unit`, and
/// one of text none of them; `fraction_bits`, which only a count has, is 1
/// to 64, 0 being the default. Whether it suits its field's type is checked
/// with the field.
fn check_time_conversion(
    epoch: Option<&str>,
    scale: Option<TimeScale>,
    unit: Option<TimeUnit>,
    fraction_bits: Option<u8>,
    place: &Place,
    report: &mut Report,
) {
    let keys = [
        ("epoch", epoch.is_some()),
        ("scale", scale.is_some()),
        ("unit", unit.is_some()),
    ];
    let counts = keys.iter().any(|(_, given)| *given);
    let missing: Vec<&str> = keys
        .iter()
        .filter(|(_, given)| !given)
        .map(|(key, _)| *key)
        .collect();
    if counts && !missing.is_empty() {
        report.error(
            Code::ConversionType,
            place,
            format!(
                "a time conversion that counts gives epoch, scale and unit (one of text gives \
                 none), and this one has no {}",
                missing.join(" or ")
            ),
        );
    }
    if let Some(epoch) = epoch {
        check_epoch(epoch, &place.key("epoch"), report);
    }
    let bits_place = place.key("fraction_bits");
    match fraction_bits {
        Some(_) if !counts => report.error(
            Code::ConversionType,
            &bits_place,
            "fraction_bits are a count's fractions of a unit; a time conversion of text has none",
        ),
        Some(0) => report.error(
            Code::ExplicitDefault,
            &bits_place,
            "0 is the default fraction_bits (whole units); omit it",
        ),
        Some(bits) if bits > MAX_FRACTION_BITS => report.error(
            Code::ValueRange,
            &bits_place,
            format!("a count has at most {MAX_FRACTION_BITS} fraction bits, not {bits}"),
        ),
        _ => {}
    }
}

fn check_canonical(name: &str, scope: &Scope, place: &Place, report: &mut Report) {
    if !scope.catalog.params.contains_key(name) {
        let close = report.suggestion("param", name, || {
            did_you_mean(name, scope.catalog.params.keys())
        });
        report.error(
            Code::UnknownCanonical,
            place,
            format!("param {name} isn't in the catalog{close}"),
        );
    }
}

fn check_type_ref(name: &str, scope: &Scope, place: &Place, report: &mut Report) {
    if !scope.types.contains_key(name) {
        report.error(
            Code::UnknownType,
            place,
            format!("struct type {name} isn't defined in this set's types"),
        );
    }
}

fn check_conversion(conversion: &Conversion, place: &Place, report: &mut Report) {
    match conversion {
        Conversion::Time {
            epoch,
            scale,
            unit,
            fraction_bits,
        } => check_time_conversion(
            epoch.as_deref(),
            *scale,
            *unit,
            *fraction_bits,
            place,
            report,
        ),
        Conversion::Linear { scale, offset } => {
            check_finite(*scale, "scale", &place.key("scale"), report);
            check_finite(*offset, "offset", &place.key("offset"), report);
        }
        Conversion::Poly { coefficients } => {
            if coefficients.is_empty() {
                report.error(
                    Code::Empty,
                    &place.key("coefficients"),
                    "a polynomial has at least one coefficient",
                );
            }
            for (index, c) in coefficients.iter().enumerate() {
                check_finite(
                    *c,
                    "a coefficient",
                    &place.at("coefficients", index),
                    report,
                );
            }
        }
        Conversion::Table {
            points,
            interpolation,
            extrapolate,
        } => {
            check_points(points, place, report);
            if *interpolation == Some(Interpolation::Linear) {
                report.error(
                    Code::ExplicitDefault,
                    &place.key("interpolation"),
                    "linear is the default interpolation; omit it",
                );
            }
            check_extrapolate(*extrapolate, place, report);
        }
        Conversion::Spline {
            points,
            extrapolate,
        } => {
            if check_points(points, place, report) && !spline_is_finite(points) {
                report.error(
                    Code::NonFinite,
                    &place.key("points"),
                    "a spline through these points has an infinite slope or curvature; space the \
                     points further apart",
                );
            }
            check_extrapolate(*extrapolate, place, report);
        }
        Conversion::States { states } => {
            if states.is_empty() {
                report.error(
                    Code::Empty,
                    &place.key("states"),
                    "a states conversion lists at least one state",
                );
            }
            let mut raws = BTreeSet::new();
            for (index, state) in states.iter().enumerate() {
                let state_place = place.at("states", index);
                let raw_place = state_place.key("raw");
                check_scalar(&state.raw, "raw value", &raw_place, report);
                check_integer_spelling(&state.raw, "raw value", &raw_place, report);
                check_not_empty(&state.name, "a state name", &state_place, report);
                let Some(raw) = integer_value(&state.raw) else {
                    report.error(
                        Code::ReferenceType,
                        &raw_place,
                        "a state's raw value is an integer: a number, or a decimal string past \
                         ±(2^53 - 1)",
                    );
                    continue;
                };
                if !raws.insert(raw) {
                    report.error(
                        Code::DuplicateValue,
                        &state_place,
                        format!("raw value {raw} has two states"),
                    );
                }
            }
        }
        Conversion::Piecewise { segments } => check_segments(segments, place, report),
    }
}

/// A piecewise conversion's segments: at least one, each a linear or
/// polynomial conversion of at least one number, in increasing raw order
/// and without overlaps, so a raw value is in one at most.
fn check_segments(segments: &[Segment], place: &Place, report: &mut Report) {
    if segments.is_empty() {
        report.error(
            Code::Empty,
            &place.key("segments"),
            "a piecewise conversion has at least one segment",
        );
    }
    // Where the segment before ends, once its ends are known to be good.
    let mut before: Option<f64> = None;
    for (index, segment) in segments.iter().enumerate() {
        let segment_place = place.at("segments", index);
        let conversion_place = segment_place.key("conversion");
        match &segment.conversion {
            Conversion::Linear { .. } | Conversion::Poly { .. } => {
                check_conversion(&segment.conversion, &conversion_place, report);
            }
            _ => report.error(
                Code::ConversionType,
                &conversion_place,
                "a segment's conversion is linear or poly",
            ),
        }
        let first = index == 0;
        let last = index + 1 == segments.len();
        if !check_segment_ends(segment, (first, last), &segment_place, report) {
            before = None;
            continue;
        }
        let (start, end) = segment_ends(segment);
        if let Some(before) = before
            && start <= before
        {
            report.error(
                Code::SegmentEnds,
                &segment_place,
                "segments go in increasing raw order without overlaps, and this one starts \
                 before the one before it ends",
            );
        }
        before = Some(end);
    }
}

/// A segment's own ends: finite, one at most of `min` and `above` and of
/// `max` and `below`, given wherever another segment is on that side, with
/// a number between them. Whether they are.
fn check_segment_ends(
    segment: &Segment,
    (is_first, is_last): (bool, bool),
    place: &Place,
    report: &mut Report,
) -> bool {
    let ends = [
        ("min", segment.min),
        ("above", segment.above),
        ("max", segment.max),
        ("below", segment.below),
    ];
    let mut good = true;
    for (key, end) in ends {
        if let Some(end) = end {
            check_finite(end, key, &place.key(key), report);
            good &= end.is_finite();
        }
    }
    let [(_, min), (_, above), (_, max), (_, below)] = ends;
    let mut wrong = |at: &Place, message: &str| {
        good = false;
        report.error(Code::SegmentEnds, at, message);
    };
    if min.is_some() && above.is_some() {
        wrong(
            &place.key("above"),
            "a segment has one lower end: min, which it holds, or above, which it doesn't",
        );
    }
    if max.is_some() && below.is_some() {
        wrong(
            &place.key("below"),
            "a segment has one upper end: max, which it holds, or below, which it doesn't",
        );
    }
    let open_below = min.is_none() && above.is_none();
    let open_above = max.is_none() && below.is_none();
    if open_below && open_above && is_first && is_last {
        wrong(
            place,
            "a single segment with no ends holds every raw value; write its conversion as the \
             field's",
        );
    }
    if open_below && !is_first {
        wrong(
            place,
            "only the first segment may have no lower end; give this one a min or an above",
        );
    }
    if open_above && !is_last {
        wrong(
            place,
            "only the last segment may have no upper end; give this one a max or a below",
        );
    }
    if !good {
        return false;
    }
    let (start, end) = segment_ends(segment);
    let holds_a_number = start <= end && start < f64::INFINITY && end > f64::NEG_INFINITY;
    if !holds_a_number {
        report.error(
            Code::SegmentEnds,
            place,
            "no number is between this segment's ends",
        );
    }
    holds_a_number
}

/// A table's or spline's points: at least two, finite, in strictly
/// increasing raw order, so each raw value falls in one segment, with
/// finite differences between neighbours. Whether they are.
fn check_points(points: &[Point], place: &Place, report: &mut Report) -> bool {
    let mut good = points.len() >= 2;
    if points.len() < 2 {
        report.error(
            Code::Empty,
            &place.key("points"),
            "a table or spline has at least two points",
        );
    }
    for (index, point) in points.iter().enumerate() {
        let point_place = place.at("points", index);
        check_finite(point.raw, "raw", &point_place.key("raw"), report);
        check_finite(point.value, "value", &point_place.key("value"), report);
        good &= point.raw.is_finite() && point.value.is_finite();
    }
    for (index, pair) in points.windows(2).enumerate() {
        let gaps_finite =
            (pair[1].raw - pair[0].raw).is_finite() && (pair[1].value - pair[0].value).is_finite();
        if good && !gaps_finite {
            good = false;
            report.error(
                Code::NonFinite,
                &place.at("points", index + 1),
                "the difference from the point before is too large for a double",
            );
        }
        if pair[1].raw <= pair[0].raw {
            good = false;
            report.error(
                Code::NotSorted,
                &place.at("points", index + 1).key("raw"),
                format!(
                    "points go in strictly increasing raw order, and {} doesn't come after {}",
                    pair[1].raw, pair[0].raw
                ),
            );
        }
    }
    good
}

fn check_extrapolate(extrapolate: Option<bool>, place: &Place, report: &mut Report) {
    if extrapolate == Some(false) {
        report.error(
            Code::ExplicitDefault,
            &place.key("extrapolate"),
            "false is the default for extrapolate; omit it",
        );
    }
}

/// Conditions nest at most `MAX_NESTING` deep; deeper ones are reported and
/// not walked, so the check's own recursion is bounded too.
fn check_condition(condition: &Condition, place: &Place, depth: usize, report: &mut Report) {
    if depth > MAX_NESTING {
        report.error(
            Code::NestingDepth,
            place,
            format!("conditions nest deeper than the limit of {MAX_NESTING} levels"),
        );
        return;
    }
    match condition {
        Condition::Compare { value, .. } => {
            check_scalar(value, "condition value", &place.key("value"), report);
        }
        Condition::In { values, .. } => {
            if values.is_empty() {
                report.error(
                    Code::Empty,
                    &place.key("values"),
                    "an `in` condition lists at least one value",
                );
            }
            for (index, value) in values.iter().enumerate() {
                check_scalar(value, "condition value", &place.at("values", index), report);
            }
        }
        Condition::All { conditions } | Condition::Any { conditions } => {
            if conditions.is_empty() {
                report.error(
                    Code::Empty,
                    &place.key("conditions"),
                    "`all` and `any` list at least one condition",
                );
            }
            for (index, inner) in conditions.iter().enumerate() {
                check_condition(inner, &place.at("conditions", index), depth + 1, report);
            }
        }
        Condition::Not { condition } => {
            check_condition(condition, &place.key("condition"), depth + 1, report)
        }
    }
}

/// Struct types may nest, never contain themselves, and nest at most
/// `MAX_NESTING` deep, each level of an array of arrays counting as a level
/// of nesting, so decoding depth is bounded by a fixed limit every
/// implementation shares. The walk is iterative: a type graph is a flat map
/// in JSON, so its depth isn't bounded by the parser's nesting limit.
fn check_type_graph<'a>(
    types: &'a BTreeMap<String, StructType>,
    place: &Place,
    report: &mut Report,
) -> BTreeMap<&'a str, usize> {
    let uses: BTreeMap<&str, BTreeSet<&str>> = types
        .iter()
        .map(|(name, struct_type)| (name.as_str(), used_types(&struct_type.entries)))
        .collect();
    // On the stack while being explored; height once done (cycle members
    // count as height 1 so the walk can finish).
    let mut on_stack: BTreeSet<&str> = BTreeSet::new();
    let mut height: BTreeMap<&str, usize> = BTreeMap::new();
    let mut cycles: BTreeSet<BTreeSet<&str>> = BTreeSet::new();
    for &start in uses.keys() {
        if height.contains_key(start) {
            continue;
        }
        let mut stack: Vec<(&str, std::collections::btree_set::Iter<&str>)> =
            vec![(start, uses[start].iter())];
        on_stack.insert(start);
        while let Some((name, next)) = stack.last_mut() {
            let name = *name;
            match next.next().copied() {
                None => {
                    let below = types
                        .get(name)
                        .into_iter()
                        .flat_map(|struct_type| &struct_type.entries)
                        .map(|entry| entry_depth(entry, &height))
                        .max()
                        .unwrap_or(0);
                    height.insert(name, below + 1);
                    on_stack.remove(name);
                    stack.pop();
                }
                Some(used) if on_stack.contains(used) => {
                    let at = stack.iter().position(|(n, _)| *n == used).unwrap_or(0);
                    let mut cycle: Vec<&str> = stack[at..].iter().map(|(n, _)| *n).collect();
                    cycle.push(used);
                    let members: BTreeSet<&str> = cycle.iter().copied().collect();
                    if cycles.insert(members) {
                        report.error(
                            Code::TypeCycle,
                            &place.map_item("types", cycle[0], "type"),
                            format!("struct types contain themselves: {}", cycle.join(" -> ")),
                        );
                    }
                }
                Some(used) if height.contains_key(used) => {}
                Some(used) => {
                    if let Some(next) = uses.get(used) {
                        on_stack.insert(used);
                        stack.push((used, next.iter()));
                    }
                }
            }
        }
    }
    if let Some((name, deepest)) = height
        .iter()
        .max_by_key(|(name, h)| (**h, std::cmp::Reverse(**name)))
        && *deepest > MAX_NESTING
    {
        report.error(
            Code::NestingDepth,
            &place.map_item("types", name, "type"),
            format!(
                "struct type {name} nests {deepest} levels deep, counting arrays of arrays; the \
                 limit is {MAX_NESTING}"
            ),
        );
    }
    height
}

pub(super) fn used_types(entries: &[Entry]) -> BTreeSet<&str> {
    entries
        .iter()
        .filter_map(nesting)
        .filter_map(|(used, _)| used)
        .collect()
}

/// What an entry nests: the struct type it holds, if any, and how many
/// levels of arrays of arrays lie on the way to it, or to its scalars.
/// `None` for an entry that nests nothing.
fn nesting(entry: &Entry) -> Option<(Option<&str>, usize)> {
    match entry {
        Entry::Struct(entry) => Some((Some(entry.struct_type.as_str()), 0)),
        Entry::Array(array) => {
            let held = match array.element.innermost() {
                Element::Struct { name } => Some(name.as_str()),
                _ => None,
            };
            Some((held, array.element.array_levels()))
        }
        Entry::Field(_) | Entry::Padding(_) | Entry::Align(_) | Entry::Checksum(_) => None,
    }
}

/// How deep an entry nests: its levels of arrays of arrays, and the height
/// of the struct type it holds. A type with no height yet (it's missing,
/// or in a cycle, both reported) adds nothing.
fn entry_depth(entry: &Entry, heights: &BTreeMap<&str, usize>) -> usize {
    match nesting(entry) {
        Some((held, levels)) => {
            levels + held.map_or(0, |name| heights.get(name).copied().unwrap_or(0))
        }
        None => 0,
    }
}

/// A packet's entries nest at most `MAX_NESTING` deep, counting the levels
/// of their arrays of arrays with the struct types they hold, as a struct
/// type's height counts them.
fn check_entry_depths(
    entries: &[Entry],
    heights: &BTreeMap<&str, usize>,
    container: &Place,
    report: &mut Report,
) {
    for (index, entry) in entries.iter().enumerate() {
        let depth = entry_depth(entry, heights);
        if depth > MAX_NESTING
            && let Entry::Array(array) = entry
        {
            report.error(
                Code::NestingDepth,
                &container
                    .item("entries", index, "array", &array.name)
                    .key("element"),
                format!(
                    "array {} nests {depth} levels deep, counting its arrays of arrays and the \
                     struct types they hold; the limit is {MAX_NESTING}",
                    array.name
                ),
            );
        }
    }
}
