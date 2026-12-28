//! Encoding telemetry (`spec/encoding.md` §9) over random valid layouts
//! (`mdl_testkit::layout`), binary and JSON: every message the testkit
//! packed, decoded and its record given back as raw values, encodes to a
//! payload that decodes to the same packet, native id and record, and so
//! to the same samples. The testkit packs each message by its own reading
//! of the decoding spec, over random bytes, so encoding agrees with that
//! reading wherever a value lands, and leaves nothing a value depends on
//! to the bytes around it.
//!
//! Checksums aren't given back: they covered the random bytes, where
//! encoding writes zeros. A JSON payload writes -0 as 0, as RFC 8785 does,
//! so a JSON record is compared with its zeros positive.
//!
//! A message's clocks come back from the event time the testkit reads from
//! them by its own reading of the time spec (its leap seconds, GPS weeks
//! and epochs), given as the request's instants.

#[path = "common/artifacts.rs"]
mod artifacts;

use mdl::bindings::{Bindings, NativeId};
use std::collections::BTreeSet;

use mdl::decode::{Decoded, EventTime, SampleValue, Value};
use mdl::encode::{
    EntryProblem, MetadataValue, ParamProblem, RawValue, TelemetryError, TelemetryRequest,
};
use mdl::ir::Frame;
use mdl::message::{Message, MetaValue, Payload};
use mdl::route::FamilySets;
use mdl::time::Timestamp;
use mdl_testkit::layout::{self, telemetry};
use proptest::prelude::*;

proptest! {
    #[test]
    fn a_decoded_record_encodes_back_to_itself(case in telemetry()) {
        round_trip(&case)?;
    }

    #[test]
    fn a_decoded_json_record_encodes_back_to_itself(case in layout::json_telemetry()) {
        round_trip(&case)?;
    }

    #[test]
    fn a_decoded_boot_record_encodes_back_to_itself(case in layout::boot_telemetry()) {
        round_trip(&case)?;
    }

    /// Buffers that hold a size tag, or a terminator in one a length field
    /// gives (IR 2.5): the tag and the terminator written as encoding
    /// writes them, zeros after a tag in a fixed buffer.
    #[test]
    fn a_decoded_buffer_record_encodes_back_to_itself(case in layout::buffer_telemetry()) {
        round_trip(&case)?;
    }

    /// Arrays of arrays (IR 2.5): raw lists of lists.
    #[test]
    fn a_decoded_grid_record_encodes_back_to_itself(case in layout::grid_telemetry()) {
        round_trip(&case)?;
    }

    #[test]
    fn a_decoded_json_grid_record_encodes_back_to_itself(case in layout::json_grid_telemetry()) {
        round_trip(&case)?;
    }

    /// Entries after what runs to the end (IR 2.5), which the encoder
    /// writes after it, at the payload's end.
    #[test]
    fn a_decoded_trailing_record_encodes_back_to_itself(case in layout::trailing_telemetry()) {
        round_trip(&case)?;
    }

    #[test]
    fn a_decoded_boot_json_record_encodes_back_to_itself(
        case in layout::json_boot_telemetry()
    ) {
        round_trip(&case)?;
    }

    /// The decoded samples given back as params, through inverse
    /// conversions, units, states and composites, and raw values for the
    /// entries no param maps.
    #[test]
    fn a_decoded_message_encodes_back_from_its_samples(case in telemetry()) {
        from_samples(&case)?;
    }

    #[test]
    fn a_decoded_json_message_encodes_back_from_its_samples(case in layout::json_telemetry()) {
        from_samples(&case)?;
    }

    #[test]
    fn a_decoded_buffer_message_encodes_back_from_its_samples(
        case in layout::buffer_telemetry()
    ) {
        from_samples(&case)?;
    }

    /// An array of arrays takes its param's values row after row, a count
    /// the values give worked out from them.
    #[test]
    fn a_decoded_grid_message_encodes_back_from_its_samples(
        case in layout::grid_telemetry()
    ) {
        from_samples(&case)?;
    }

    /// A JSON array of arrays takes raw lists: its param's values don't
    /// say where a row ends.
    #[test]
    fn a_decoded_json_grid_message_encodes_back_from_its_samples(
        case in layout::json_grid_telemetry()
    ) {
        from_samples(&case)?;
    }

    /// A time param's instant encodes to the count nearest it, or its text
    /// (IR 2.6), which decodes to an instant at most half a step of the
    /// count away, rounded down to a nanosecond (`spec/encoding.md` §3.1).
    #[test]
    fn a_decoded_time_message_encodes_back_from_its_samples(case in layout::time_telemetry()) {
        from_samples(&case)?;
    }

    #[test]
    fn a_decoded_json_time_message_encodes_back_from_its_samples(
        case in layout::json_time_telemetry()
    ) {
        from_samples(&case)?;
    }

    /// A selector, count or length field with a time conversion keeps its
    /// raw value, as every field a condition, count or length reads does;
    /// the time params of the rest are given back.
    #[test]
    fn a_decoded_time_reference_message_encodes_back_from_its_samples(
        case in layout::time_reference_telemetry()
    ) {
        from_samples(&case)?;
    }

    #[test]
    fn a_decoded_json_time_reference_message_encodes_back_from_its_samples(
        case in layout::json_time_reference_telemetry()
    ) {
        from_samples(&case)?;
    }

    /// The record without its clocks, and the event time the testkit read
    /// from them.
    #[test]
    fn the_event_time_writes_the_clocks(case in telemetry()) {
        from_event_time(&case)?;
    }

    #[test]
    fn the_event_time_writes_the_json_clocks(case in layout::json_telemetry()) {
        from_event_time(&case)?;
    }

    #[test]
    fn the_event_and_boot_times_write_the_boot_clocks(case in layout::boot_telemetry()) {
        from_event_time(&case)?;
    }

    #[test]
    fn the_event_and_boot_times_write_the_json_boot_clocks(
        case in layout::json_boot_telemetry()
    ) {
        from_event_time(&case)?;
    }

    #[test]
    fn a_correlation_packets_clocks_read_the_instant_they_were_read_at(
        case in layout::boot_telemetry()
    ) {
        correlation_clocks(&case)?;
    }

    #[test]
    fn a_json_correlation_packets_clocks_read_the_instant_they_were_read_at(
        case in layout::json_boot_telemetry()
    ) {
        correlation_clocks(&case)?;
    }

    /// The payload, record, event time, boot instant and metadata the
    /// testkit works out encoding gives (its conformance oracle), without
    /// MDL's encoder.
    #[test]
    fn a_record_encodes_as_the_oracle_works_out(case in telemetry()) {
        as_the_oracle(&case)?;
    }

    /// A set-valued identify key's field takes the value the request gives
    /// it, one only its packet matches (`spec/encoding.md` §9.3).
    #[test]
    fn a_decoded_identify_set_record_encodes_back_to_itself(
        case in layout::identify_telemetry()
    ) {
        round_trip(&case)?;
    }

    #[test]
    fn a_decoded_identify_set_message_encodes_back_from_its_samples(
        case in layout::identify_telemetry()
    ) {
        from_samples(&case)?;
    }

    #[test]
    fn an_identify_set_record_encodes_as_the_oracle_works_out(
        case in layout::identify_telemetry()
    ) {
        as_the_oracle(&case)?;
    }

    /// Keys of every shape take the value the request gives them, and a
    /// metadata key of one value is framed with it (`spec/encoding.md`
    /// §9.3). A packet keyed on a set of metadata values is refused,
    /// `missing_value`, since a request gives no metadata.
    #[test]
    fn a_keyed_record_encodes_as_the_oracle_works_out(case in layout::keys_telemetry()) {
        as_the_oracle(&case)?;
    }

    /// A bytes key of one value is written as its bytes, and one of a set
    /// takes the bytes the request gives (`spec/encoding.md` §9.3).
    #[test]
    fn a_bytes_keyed_record_encodes_as_the_oracle_works_out(
        case in layout::bytes_keys_telemetry()
    ) {
        as_the_oracle(&case)?;
    }

    /// A checksum is stored in the byte order it names, else its family's
    /// (IR 2.6, `spec/encoding.md` §4).
    #[test]
    fn a_record_with_checksums_in_their_own_byte_order_encodes_as_the_oracle_works_out(
        case in layout::checksum_order_telemetry()
    ) {
        as_the_oracle(&case)?;
    }

    /// A JSON key of one value is written at its pointer, a field at a
    /// key's pointer takes the value the request gives it, and a metadata
    /// key of one value is framed with it (`spec/encoding.md` §9.3). A
    /// packet keyed on a set at a pointer no field is at, or on metadata,
    /// is refused, `missing_value`.
    #[test]
    fn a_keyed_json_record_encodes_as_the_oracle_works_out(
        case in layout::json_keys_telemetry()
    ) {
        as_the_oracle(&case)?;
    }

    /// A JSON key of one integer past ±(2^53 − 1), typed as one (IR 2.7),
    /// is written at its pointer as a number in exact digits, and a field
    /// there takes the value the request gives it (`spec/encoding.md`
    /// §9.3).
    #[test]
    fn a_json_record_keyed_on_wide_integers_encodes_as_the_oracle_works_out(
        case in layout::json_wide_keys_telemetry()
    ) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_json_record_encodes_as_the_oracle_works_out(case in layout::json_telemetry()) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_boot_record_encodes_as_the_oracle_works_out(case in layout::boot_telemetry()) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_grid_record_encodes_as_the_oracle_works_out(case in layout::grid_telemetry()) {
        as_the_oracle(&case)?;
    }

    /// A length field (IR 2.5) holds the payload's length, written once the
    /// packet is laid out, before the checksums. (A message whose packet
    /// runs past what it reaches has a length its record can't encode to,
    /// so it has no encoding to round-trip.)
    #[test]
    fn a_length_record_encodes_as_the_oracle_works_out(case in layout::length_telemetry()) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_trailing_record_encodes_as_the_oracle_works_out(case in layout::trailing_telemetry()) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_json_grid_record_encodes_as_the_oracle_works_out(
        case in layout::json_grid_telemetry()
    ) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_json_boot_record_encodes_as_the_oracle_works_out(
        case in layout::json_boot_telemetry()
    ) {
        as_the_oracle(&case)?;
    }

    /// Records whose fields hold times (IR 2.6) as their counts and text.
    #[test]
    fn a_time_record_encodes_as_the_oracle_works_out(case in layout::time_telemetry()) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_json_time_record_encodes_as_the_oracle_works_out(
        case in layout::json_time_telemetry()
    ) {
        as_the_oracle(&case)?;
    }

    /// Records whose selectors, count, length and id fields have a time
    /// conversion: encoding works the counts and lengths out, fixes the id,
    /// and evaluates conditions, from raw values.
    #[test]
    fn a_time_reference_record_encodes_as_the_oracle_works_out(
        case in layout::time_reference_telemetry()
    ) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_json_time_reference_record_encodes_as_the_oracle_works_out(
        case in layout::json_time_reference_telemetry()
    ) {
        as_the_oracle(&case)?;
    }

    /// Fields with an `invalid_when` (IR 2.6) take raw values whether it
    /// holds or not (`spec/encoding.md` §9.2), and their flags take theirs.
    #[test]
    fn a_marked_record_encodes_as_the_oracle_works_out(case in layout::marked_telemetry()) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_json_marked_record_encodes_as_the_oracle_works_out(
        case in layout::json_marked_telemetry()
    ) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_decoded_marked_record_encodes_back_to_itself(case in layout::marked_telemetry()) {
        round_trip(&case)?;
    }

    #[test]
    fn a_decoded_json_marked_record_encodes_back_to_itself(
        case in layout::json_marked_telemetry()
    ) {
        round_trip(&case)?;
    }

    /// A message whose every sample is good, its flags and the fields that
    /// read themselves given raw, so no `invalid_when` holds.
    #[test]
    fn a_decoded_marked_message_encodes_back_from_its_samples(
        case in layout::marked_telemetry()
    ) {
        from_samples(&case)?;
    }

    #[test]
    fn a_decoded_json_marked_message_encodes_back_from_its_samples(
        case in layout::json_marked_telemetry()
    ) {
        from_samples(&case)?;
    }

    /// A param's value is refused where its field's `invalid_when` holds on
    /// the message's raw values, `invalid_raw` at the field
    /// (`spec/encoding.md` §9.2): wherever the flag is, the field itself
    /// included, in a struct, with sentinels beside it.
    #[test]
    fn a_param_value_is_refused_where_its_field_has_no_reading(
        case in layout::marked_telemetry()
    ) {
        refused_where_unread(&case)?;
    }

    #[test]
    fn a_json_param_value_is_refused_where_its_field_has_no_reading(
        case in layout::json_marked_telemetry()
    ) {
        refused_where_unread(&case)?;
    }

    /// A composite with an `invalid` (IR 2.6) takes its members' raw values
    /// whether or not they're one of its lists (`spec/encoding.md` §9.2).
    #[test]
    fn a_listed_record_encodes_as_the_oracle_works_out(case in layout::listed_telemetry()) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_json_listed_record_encodes_as_the_oracle_works_out(
        case in layout::json_listed_telemetry()
    ) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_decoded_listed_record_encodes_back_to_itself(case in layout::listed_telemetry()) {
        round_trip(&case)?;
    }

    #[test]
    fn a_decoded_json_listed_record_encodes_back_to_itself(
        case in layout::json_listed_telemetry()
    ) {
        round_trip(&case)?;
    }

    /// A message whose every sample is good, so no composite's members are
    /// one of its lists, though they may nearly be.
    #[test]
    fn a_decoded_listed_message_encodes_back_from_its_samples(
        case in layout::listed_telemetry()
    ) {
        from_samples(&case)?;
    }

    #[test]
    fn a_decoded_json_listed_message_encodes_back_from_its_samples(
        case in layout::json_listed_telemetry()
    ) {
        from_samples(&case)?;
    }

    /// Families that number bits from either end of a byte, and aligns (IR
    /// 2.6), whose bits are written as zeros.
    #[test]
    fn a_record_of_bits_encodes_as_the_oracle_works_out(case in layout::bits_telemetry()) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_decoded_record_of_bits_encodes_back_to_itself(case in layout::bits_telemetry()) {
        round_trip(&case)?;
    }

    #[test]
    fn a_decoded_message_of_bits_encodes_back_from_its_samples(
        case in layout::bits_telemetry()
    ) {
        from_samples(&case)?;
    }

    /// A field with a piecewise conversion (IR 2.6) takes any raw value, in
    /// a segment or not, and its param's only with an inverse
    /// (`spec/encoding.md` §9.2), which these have none of.
    #[test]
    fn a_pieced_record_encodes_as_the_oracle_works_out(case in layout::pieced_telemetry()) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_json_pieced_record_encodes_as_the_oracle_works_out(
        case in layout::json_pieced_telemetry()
    ) {
        as_the_oracle(&case)?;
    }

    #[test]
    fn a_decoded_pieced_record_encodes_back_to_itself(case in layout::pieced_telemetry()) {
        round_trip(&case)?;
    }

    #[test]
    fn a_decoded_json_pieced_record_encodes_back_to_itself(
        case in layout::json_pieced_telemetry()
    ) {
        round_trip(&case)?;
    }

    #[test]
    fn a_decoded_pieced_message_encodes_back_from_its_samples(
        case in layout::pieced_telemetry()
    ) {
        from_samples(&case)?;
    }

    #[test]
    fn a_decoded_json_pieced_message_encodes_back_from_its_samples(
        case in layout::json_pieced_telemetry()
    ) {
        from_samples(&case)?;
    }

    /// A composite's value that becomes one of its lists is refused,
    /// `invalid_raw` at its members' paths (`spec/encoding.md` §9.2).
    #[test]
    fn a_composites_value_is_refused_where_it_becomes_a_listed_one(
        case in layout::listed_telemetry()
    ) {
        refused_where_unread(&case)?;
    }

    #[test]
    fn a_json_composites_value_is_refused_where_it_becomes_a_listed_one(
        case in layout::json_listed_telemetry()
    ) {
        refused_where_unread(&case)?;
    }

    /// A count or length field is worked out from what it counts or
    /// measures when the request leaves it out (`spec/encoding.md` §9.3),
    /// whether or not its `invalid_when` holds: no value is given for it,
    /// so none is refused.
    #[test]
    fn a_count_or_length_left_out_is_worked_out_where_its_field_has_no_reading(
        case in layout::marked_telemetry()
    ) {
        counts_worked_out(&case)?;
    }
}

/// For each message whose record encodes, the request [`as_the_oracle`]
/// encodes, with the raw values of the packet's top-level count and length
/// fields left out where every entry they count or measure is in the
/// message, encodes to the same payload.
fn counts_worked_out(case: &layout::Telemetry) -> Result<(), TestCaseError> {
    let sets = artifacts::load(&case.bundle, &case.family, &[])?;
    let packets = case.bundle["sets"][0]["packets"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for message in &case.messages {
        let Some(expected) = &message.encoded else {
            continue;
        };
        if expected.refused.is_some() || expected.event_time == layout::EventTime::Invalid {
            continue;
        }
        let Some(packet) = packets.iter().find(|p| p["name"] == message.packet) else {
            continue;
        };
        // Each count or length field, and the entries that read it.
        let mut readers: Vec<(String, String)> = Vec::new();
        for entry in packet["entries"].as_array().into_iter().flatten() {
            let name = entry["name"].as_str().unwrap_or_default().to_string();
            let mut held = vec![&entry["length"]];
            let mut element = entry;
            while element["kind"] == "array" {
                held.push(&element["count"]);
                element = &element["element"];
            }
            for count in held {
                if count["kind"] == "field"
                    && let Some(field) = count["field"].as_str()
                {
                    readers.push((field.to_string(), name.clone()));
                }
            }
        }
        let present = |name: &str| message.record.iter().any(|(held, _)| held == name);
        let left: BTreeSet<&str> = readers
            .iter()
            .map(|(field, _)| field.as_str())
            .filter(|field| {
                readers
                    .iter()
                    .filter(|(read, _)| read == field)
                    .all(|(_, reader)| present(reader))
            })
            .collect();
        if left.is_empty() {
            continue;
        }
        let checksums = checksums(case, &message.packet);
        let mut request = TelemetryRequest::new(
            &case.set,
            &message.packet,
            NativeId::from_text(case.native_id.clone()),
        );
        request.raw = message
            .record
            .iter()
            .filter(|(name, _)| !checksums.contains(name) && !left.contains(name.as_str()))
            .map(|(name, raw)| (name.clone(), testkit_raw(raw)))
            .collect();
        request.at = expected.at.map(instant).transpose()?;
        let encoded = sets.encode_telemetry(&request).map_err(|error| {
            TestCaseError::fail(format!(
                "{error} [{}] with {left:?} left out: {message:?}",
                error.code()
            ))
        })?;
        let json = case.bundle["families"][0]["encoding"] == "json";
        prop_assert_eq!(
            shown(&encoded.payload, json),
            shown(&expected.payload, json),
            "{:?} left out of {:?}",
            left,
            message
        );
    }
    Ok(())
}

/// For each field the testkit says a request can't give a param's value
/// for (`layout::Unread`), the request [`as_the_oracle`] encodes with that
/// field's raw value left out and its param given the value that gives it
/// back is refused, `invalid_raw` at the field's path.
fn refused_where_unread(case: &layout::Telemetry) -> Result<(), TestCaseError> {
    let sets = artifacts::load(&case.bundle, &case.family, &[])?;
    for message in &case.messages {
        let Some(expected) = &message.encoded else {
            continue;
        };
        if expected.refused.is_some() || expected.event_time == layout::EventTime::Invalid {
            continue;
        }
        let checksums = checksums(case, &message.packet);
        for unread in &expected.unread {
            let mut request = TelemetryRequest::new(
                &case.set,
                &message.packet,
                NativeId::from_text(case.native_id.clone()),
            );
            request.raw = message
                .record
                .iter()
                .filter(|(name, _)| !checksums.contains(name))
                .map(|(name, raw)| (name.clone(), testkit_raw(raw)))
                .collect();
            // A composite's path is its members', joined by commas.
            for path in unread.path.split(',') {
                let steps: Vec<&str> = path.split('.').collect();
                prop_assert!(
                    left_out(&mut request.raw, &steps),
                    "{path} isn't in the record: {message:?}"
                );
            }
            request.params = vec![(unread.param.clone(), vec![sample_value(&unread.value)])];
            request.at = expected.at.map(instant).transpose()?;
            match sets.encode_telemetry(&request) {
                Err(TelemetryError::Entry { path, problem, .. })
                    if problem.code() == "invalid_raw" && path == unread.path => {}
                other => {
                    return Err(TestCaseError::fail(format!(
                        "{} given {:?}: expected invalid_raw at it, got {other:?}: {message:?}",
                        unread.param, unread.value
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Takes the raw value at a path of names out of a request's raw values,
/// through structs' records; false if nothing is there.
fn left_out(raw: &mut Vec<(String, RawValue)>, steps: &[&str]) -> bool {
    let Some((first, rest)) = steps.split_first() else {
        return false;
    };
    let Some(at) = raw.iter().position(|(name, _)| name == first) else {
        return false;
    };
    if rest.is_empty() {
        raw.remove(at);
        return true;
    }
    match &mut raw[at].1 {
        RawValue::Record(fields) => left_out(fields, rest),
        _ => false,
    }
}

/// A testkit sample value as a request's param value.
fn sample_value(value: &layout::Expected) -> SampleValue {
    match value {
        layout::Expected::F64(x) => SampleValue::F64(*x),
        layout::Expected::I64(n) => SampleValue::I64(*n),
        layout::Expected::U64(n) => SampleValue::U64(*n),
        layout::Expected::Bool(b) => SampleValue::Bool(*b),
        layout::Expected::Str(text) => SampleValue::Str(text.clone()),
        layout::Expected::Bytes(bytes) => SampleValue::Bytes(bytes.clone()),
        layout::Expected::Enum(name) => SampleValue::Enum(name.clone()),
        layout::Expected::Vector { frame, members } => {
            let frame: Option<Frame> = serde_json::from_value(frame.as_str().into()).ok();
            match (frame, members.as_slice()) {
                (Some(frame), &[x, y, z]) => SampleValue::Vec3 { frame, x, y, z },
                (Some(frame), &[w, x, y, z]) => SampleValue::Quat { frame, w, x, y, z },
                _ => SampleValue::Str(format!("{value:?}")),
            }
        }
        other => SampleValue::Str(format!("{other:?}")),
    }
}

/// Every message the testkit works out an encoding for encodes, from its
/// record without its checksums and the event time a time source no field
/// holds needs, to what the testkit works out (`layout::Encoded`), or to
/// the error it works out encoding refuses it with: `invalid_time` for an
/// event time it can't read, or the code of a `layout::Refusal`.
fn as_the_oracle(case: &layout::Telemetry) -> Result<(), TestCaseError> {
    let sets = artifacts::load(&case.bundle, &case.family, &[])?;
    let json = case.bundle["families"][0]["encoding"] == "json";
    for message in &case.messages {
        let Some(expected) = &message.encoded else {
            continue;
        };
        let checksums = checksums(case, &message.packet);
        let mut request = TelemetryRequest::new(
            &case.set,
            &message.packet,
            NativeId::from_text(case.native_id.clone()),
        );
        request.raw = message
            .record
            .iter()
            .filter(|(name, _)| !checksums.contains(name))
            .map(|(name, raw)| (name.clone(), testkit_raw(raw)))
            .collect();
        request.at = expected.at.map(instant).transpose()?;
        let encoded = sets.encode_telemetry(&request);
        let shown = |payload: &[u8]| shown(payload, json);
        if let Some(refused) = expected.refused {
            match &encoded {
                Err(error) if error.code() == refused.code => continue,
                other => {
                    return Err(TestCaseError::fail(format!(
                        "expected {}, got {other:?}: {message:?}",
                        refused.code
                    )));
                }
            }
        }
        if expected.event_time == layout::EventTime::Invalid {
            match &encoded {
                Err(error) if error.code() == "invalid_time" => continue,
                other => {
                    return Err(TestCaseError::fail(format!(
                        "expected invalid_time, got {other:?}: {message:?}"
                    )));
                }
            }
        }
        let encoded = encoded.map_err(|error| {
            TestCaseError::fail(format!(
                "{error} [{}]: expected {}: {message:?}",
                error.code(),
                shown(&expected.payload)
            ))
        })?;
        prop_assert_eq!(
            shown(&encoded.payload),
            shown(&expected.payload),
            "the testkit's payload for {:?}",
            message
        );
        prop_assert_eq!(
            format!("{:?}", artifacts::record(&encoded.record)),
            format!("{:?}", expected.record)
        );
        let event_time = match encoded.event_time {
            EventTime::Ground => layout::EventTime::Ground,
            EventTime::At(at) => layout::EventTime::At(
                i128::from(at.seconds()) * 1_000_000_000 + i128::from(at.nanos()),
            ),
            EventTime::SinceBoot { value, unit } => layout::EventTime::SinceBoot {
                value,
                unit: unit_name(unit.as_str()),
            },
            other => return Err(TestCaseError::fail(format!("an event time {other:?}"))),
        };
        prop_assert_eq!(&event_time, &expected.event_time);
        prop_assert_eq!(encoded.booted, message.booted.map(instant).transpose()?);
        let metadata: Vec<String> = encoded
            .metadata
            .iter()
            .map(|(name, value)| match value {
                MetadataValue::Uint(n) => format!("{name}={n}"),
                MetadataValue::Int(n) => format!("{name}={n}"),
                MetadataValue::Text(text) => format!("{name}={text:?}"),
                other => format!("{name}={other:?}"),
            })
            .collect();
        let expected_metadata: Vec<String> = expected
            .metadata
            .iter()
            .map(|(name, value)| match value {
                layout::Meta::Uint(n) => format!("{name}={n}"),
                layout::Meta::Int(n) => format!("{name}={n}"),
                layout::Meta::Text(text) => format!("{name}={text:?}"),
            })
            .collect();
        prop_assert_eq!(metadata, expected_metadata);
    }
    Ok(())
}

/// A testkit raw value as a request's.
fn testkit_raw(raw: &layout::Raw) -> RawValue {
    match raw {
        layout::Raw::Uint(n) => RawValue::Integer(i128::from(*n)),
        layout::Raw::Int(n) => RawValue::Integer(i128::from(*n)),
        layout::Raw::Float(x) => RawValue::Float(*x),
        layout::Raw::Bool(b) => RawValue::Bool(*b),
        layout::Raw::Str(text) => RawValue::Text(text.clone()),
        layout::Raw::Bytes(bytes) => RawValue::Bytes(bytes.clone()),
        layout::Raw::Array(items) => RawValue::List(items.iter().map(testkit_raw).collect()),
        layout::Raw::Record(fields) => RawValue::Record(
            fields
                .iter()
                .map(|(name, raw)| (name.clone(), testkit_raw(raw)))
                .collect(),
        ),
        layout::Raw::Null => RawValue::Null,
    }
}

/// A unit's name, as the testkit holds it.
fn unit_name(unit: &str) -> &'static str {
    match unit {
        "s" => "s",
        "ms" => "ms",
        "us" => "us",
        _ => "ns",
    }
}

/// Every message whose event time the testkit reads encodes from its
/// record without its clocks, given that event time (and for boot time, a
/// boot instant: the one a correlation packet teaches, or any other). The
/// encoded message decodes to the same record but its clocks, and to that
/// event time and boot instant: exactly, as each clock holds the testkit's
/// time, but in two cases where the testkit's reading isn't the clock's
/// own. Decoding reads every label inside a leap second as the nanosecond
/// before it, which a clock that can't hold reads earlier. And a float GPS
/// time of week may be a week or more (or below 0), where floats sit
/// further apart (or nearer) than in the week the instant is in, whose
/// time a GPS clock reads. A GPS packet's clocks may not be able to hold
/// the instant it gives, whose week isn't its own, or is sent by its low
/// bits alone: it's refused exactly then ([`gps_refusals`]). A packet with
/// no clock has ground time only, whatever it's given. The event time read
/// back encodes to the same payload.
fn from_event_time(case: &layout::Telemetry) -> Result<(), TestCaseError> {
    let sets = artifacts::load(&case.bundle, &case.family, &[])?;
    let bindings = bindings(case);
    let set = &case.bundle["sets"][0];
    let json = case.bundle["families"][0]["encoding"] == "json";
    let mut read = BTreeSet::new();
    read_fields(set, &mut read);
    // Any boot instant, for the uptime of a packet that teaches none.
    let any_boot: Timestamp = "2001-02-03T04:05:06.789Z".parse().unwrap();
    for message in &case.messages {
        let metadata = metadata_of(message);
        let Ok(decoded) = sets.decode(&message_of(message).with_metadata(&metadata), &bindings)
        else {
            continue;
        };
        let clocks = clock_fields(set, &message.packet);
        if clocks.iter().any(|clock| read.contains(clock)) {
            continue;
        }
        let checksums = checksums(case, &message.packet);
        let raw: Vec<(String, RawValue)> = record_raw(&decoded, &checksums)?
            .into_iter()
            .filter(|(name, _)| !clocks.contains(name))
            .collect();
        let (at, booted) = match (&message.event_time, message.booted) {
            (layout::EventTime::At(at), _) => (instant(*at)?, None),
            (layout::EventTime::SinceBoot { value, unit }, booted) => {
                let boot = match booted {
                    Some(booted) => instant(booted)?,
                    None => any_boot,
                };
                let boot_nanos =
                    i128::from(boot.seconds()) * 1_000_000_000 + i128::from(boot.nanos());
                // An uptime that ends past year 9999 has no event time.
                let Some(at) = wide(boot_nanos + i128::from(*value) * unit_nanos(unit)) else {
                    continue;
                };
                (at, Some(boot))
            }
            // A clock with no reading gives ground time; given a time, it'd
            // read it.
            (layout::EventTime::Ground, _) if !clocks.is_empty() => continue,
            (layout::EventTime::Ground, _) => (any_boot, None),
            (layout::EventTime::Invalid, _) => continue,
        };
        let mut request = TelemetryRequest::new(
            &case.set,
            &message.packet,
            NativeId::from_text(case.native_id.clone()),
        );
        request.raw = raw;
        request.at = Some(at);
        request.booted = booted.or(Some(any_boot));
        let time_of_week = gps_time_of_week(set, &message.packet, &decoded);
        let other_week = time_of_week.is_some_and(|(nanos, _)| !(0.0..604_800e9).contains(&nanos));
        let refusals = gps_refusals(set, &message.packet, &decoded, at);
        let encoded = match sets.encode_telemetry(&request) {
            Ok(encoded) => {
                prop_assert!(
                    refusals.is_empty() || before_leap(at),
                    "encoded at {at}, to be refused by {refusals:?}: {message:?}"
                );
                encoded
            }
            Err(TelemetryError::Entry { path, problem, .. })
                if refusals.contains(&(path.clone(), problem.code())) =>
            {
                continue;
            }
            // A clock that reads earlier may read before its range or onto
            // a reading it lists as no reading.
            Err(error)
                if before_leap(at) && matches!(error.code(), "raw_range" | "invalid_raw") =>
            {
                continue;
            }
            Err(error) => {
                return Err(TestCaseError::fail(format!(
                    "{error} [{}]: at {at}: {message:?}",
                    error.code()
                )));
            }
        };
        match (&message.event_time, encoded.event_time) {
            (layout::EventTime::At(_), EventTime::At(back)) => {
                let outside_week = other_week && time_of_week.is_some_and(|(_, float)| float);
                prop_assert!(
                    back == at || (back < at && (before_leap(at) || outside_week)),
                    "event time {at} read back as {back}, payload {:02x?}",
                    encoded.payload
                );
            }
            (
                layout::EventTime::SinceBoot { value, unit },
                EventTime::SinceBoot {
                    value: back,
                    unit: back_unit,
                },
            ) => {
                prop_assert_eq!((back, back_unit.as_str()), (*value, *unit));
            }
            (layout::EventTime::Ground, EventTime::Ground) => {}
            (expected, back) => {
                return Err(TestCaseError::fail(format!(
                    "event time {expected:?} read back as {back:?}"
                )));
            }
        }
        if let Some(booted) = message.booted {
            prop_assert_eq!(encoded.booted, Some(instant(booted)?));
        } else {
            prop_assert_eq!(encoded.booted, None);
        }
        let without = |record: &mdl::decode::Record<'_>| {
            let text: Vec<String> = record
                .iter()
                .filter(|(name, _)| !clocks.iter().any(|clock| clock == name))
                .filter(|(name, _)| !checksums.iter().any(|checksum| checksum == name))
                .map(|(name, value)| format!("{name}: {value:?}"))
                .collect();
            positive(text.join(", "), json)
        };
        prop_assert_eq!(without(&encoded.record), without(&decoded.record));
        // The time read back is one the clocks hold, so it encodes to the
        // same payload.
        if let EventTime::At(back) = encoded.event_time
            && back != at
        {
            request.at = Some(back);
            let again = sets.encode_telemetry(&request).map_err(|error| {
                TestCaseError::fail(format!("at {back}, read back from {at}: {error}"))
            })?;
            prop_assert_eq!(again.payload, encoded.payload);
        }
    }
    Ok(())
}

/// A correlation packet that teaches a boot instant encodes without its
/// two clocks, given that instant and the one they were read at
/// (`spec/encoding.md` §9.4): each reads what it did, at that instant and
/// at any before the next tick of either. Skipped are a clock past year
/// 9999, which no event time gives, and the nanosecond before a leap second
/// may start, which decoding also gives for every label inside one.
fn correlation_clocks(case: &layout::Telemetry) -> Result<(), TestCaseError> {
    let sets = artifacts::load(&case.bundle, &case.family, &[])?;
    let set = &case.bundle["sets"][0];
    let time = &set["time"];
    let tick = |unit: &serde_json::Value| unit.as_str().map_or(1, unit_nanos);
    let (boot_tick, clock_tick) = (tick(&time["unit"]), tick(&time["correlate"]["clock_unit"]));
    for message in &case.messages {
        let Some(booted) = message.booted else {
            continue;
        };
        let count = |key: &str| {
            let (_, raw) = message
                .record
                .iter()
                .find(|(name, _)| time["correlate"][key] == name.as_str())?;
            match raw {
                layout::Raw::Uint(n) => Some(i128::from(*n)),
                layout::Raw::Int(n) => Some(i128::from(*n)),
                _ => None,
            }
        };
        let Some(uptime) = count("boot_field") else {
            return Err(TestCaseError::fail(format!("no boot clock: {message:?}")));
        };
        let Some(at) = wide(booted + uptime * boot_tick).filter(|at| !before_leap(*at)) else {
            continue;
        };
        let clocks = clock_fields(set, &message.packet);
        let mut request = TelemetryRequest::new(
            &case.set,
            &message.packet,
            NativeId::from_text(case.native_id.clone()),
        );
        request.raw = message
            .record
            .iter()
            .filter(|(name, _)| !clocks.contains(name))
            .map(|(name, raw)| (name.clone(), testkit_raw(raw)))
            .collect();
        request.booted = Some(instant(booted)?);
        let last = wide(nanos(at) + boot_tick.min(clock_tick) - 1);
        // A leap second between the two would be a tick of its own.
        let last = last.filter(|last| !before_leap(*last) && same_day(at, *last));
        for at in std::iter::once(at).chain(last) {
            request.at = Some(at);
            let encoded = sets
                .encode_telemetry(&request)
                .map_err(|error| TestCaseError::fail(format!("at {at}: {error}: {message:?}")))?;
            let record = artifacts::record(&encoded.record);
            prop_assert_eq!(&record, &message.record, "at {}", at);
            prop_assert_eq!(encoded.booted, request.booted, "at {}", at);
        }
    }
    Ok(())
}

/// Whether two instants are in one UTC day.
fn same_day(a: Timestamp, b: Timestamp) -> bool {
    a.seconds().div_euclid(86_400) == b.seconds().div_euclid(86_400)
}

/// The names of a packet's top-level clock fields, by its set's time
/// source: its time field, a GPS week, a correlation's two clocks, and the
/// field an ISO 8601 time reads.
fn clock_fields(set: &serde_json::Value, packet: &str) -> Vec<String> {
    let time = &set["time"];
    let Some(packet) = set["packets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|candidate| candidate["name"] == packet)
    else {
        return Vec::new();
    };
    let mut clocks = Vec::new();
    let mut add = |name: &serde_json::Value| {
        if let Some(name) = name.as_str() {
            clocks.push(name.to_string());
        }
    };
    if !packet["time_field"].is_null() {
        add(&packet["time_field"]);
        if time["kind"] == "gps" {
            add(&time["week_field"]);
        }
    }
    if time["kind"] == "boot" && time["correlate"]["packet"] == packet["name"] {
        add(&time["correlate"]["clock_field"]);
        add(&time["correlate"]["boot_field"]);
    }
    if time["kind"] == "iso8601" {
        for entry in packet["entries"].as_array().into_iter().flatten() {
            if entry["pointer"] == time["pointer"] {
                add(&entry["name"]);
            }
        }
    }
    clocks
}

/// Where encoding the instant a GPS message gives is refused, and the code
/// (`spec/encoding.md` §9.4): at its week field, where the week the
/// instant is in, or its low `week_bits`, is one the field lists as no
/// reading or can't hold, or is before the first; and at its time field,
/// where its reading of the time in that week is one the field lists.
fn gps_refusals(
    set: &serde_json::Value,
    packet: &str,
    decoded: &Decoded<'_>,
    at: Timestamp,
) -> Vec<(String, &'static str)> {
    const WEEK: i128 = 604_800_000_000_000;
    let time = &set["time"];
    let Some(packet) = set["packets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|candidate| candidate["name"] == packet)
        .filter(|packet| time["kind"] == "gps" && !packet["time_field"].is_null())
    else {
        return Vec::new();
    };
    let entry = |name: &serde_json::Value| {
        let entries = packet["entries"].as_array().into_iter().flatten();
        entries.clone().find(|entry| entry["name"] == *name)
    };
    let (Some(count), Some(week)) = (entry(&packet["time_field"]), entry(&time["week_field"]))
    else {
        return Vec::new();
    };
    let named = |entry: &serde_json::Value| entry["name"].as_str().unwrap_or_default().to_string();
    let listed = |entry: &serde_json::Value| -> Vec<i128> {
        let values = entry["invalid"].as_array().into_iter().flatten();
        values
            .filter_map(|value| value.to_string().trim_matches('"').parse().ok())
            .collect()
    };
    let unit = unit_nanos(time["unit"].as_str().unwrap_or("ns"));
    let Some(Value::Uint(number)) = decoded.record.get(&named(week)) else {
        return Vec::new();
    };
    let (nanos, float) = match decoded.record.get(&named(count)) {
        Some(Value::Uint(n)) => (i128::from(*n) * unit, false),
        Some(Value::Float(x)) if x.is_finite() => (float_nanos(*x, unit), true),
        _ => return Vec::new(),
    };
    let number = i128::from(*number) + nanos.div_euclid(WEEK);
    let number = match time["week_bits"].as_u64() {
        _ if at < "1980-01-06T00:00:00Z".parse().unwrap() => -1,
        Some(bits) => number.rem_euclid(1 << bits),
        None => number,
    };
    let mut refusals = Vec::new();
    if !(0..1 << week["size_bits"].as_u64().unwrap_or(64)).contains(&number) {
        refusals.push((named(week), "raw_range"));
    } else if listed(week).contains(&number) {
        refusals.push((named(week), "invalid_raw"));
    }
    let within = nanos.rem_euclid(WEEK);
    let no_reading = if float {
        let reading = float_reading(within, unit, count["size_bits"] == 32);
        listed(count).iter().any(|n| reading == *n as f64)
    } else {
        listed(count).contains(&(within / unit))
    };
    if no_reading {
        refusals.push((named(count), "invalid_raw"));
    }
    refusals
}

/// The whole nanoseconds a float count of this unit reads as
/// (`spec/decoding.md` §8).
fn float_nanos(count: f64, unit: i128) -> i128 {
    (count * unit as f64).floor() as i128
}

/// What a float clock, binary32 with `single`, reads at `nanos`, which
/// isn't negative: the least value read as the latest count at or before it
/// (`spec/encoding.md` §9.4).
fn float_reading(nanos: i128, unit: i128, single: bool) -> f64 {
    let next = |x: f64, up: bool| match (single, up) {
        (true, true) => f64::from((x as f32).next_up()),
        (true, false) => f64::from((x as f32).next_down()),
        (false, true) => x.next_up(),
        (false, false) => x.next_down(),
    };
    // At most a few steps from the quotient, which rounds.
    let near = nanos as f64 / unit as f64;
    let mut x = if single { f64::from(near as f32) } else { near };
    while float_nanos(x, unit) > nanos {
        x = next(x, false);
    }
    while float_nanos(x, unit) < nanos && float_nanos(next(x, true), unit) <= nanos {
        x = next(x, true);
    }
    let read = float_nanos(x, unit);
    while float_nanos(next(x, false), unit) == read {
        x = next(x, false);
    }
    x
}

/// A GPS packet's time of week in nanoseconds, and whether a float holds
/// it.
fn gps_time_of_week(
    set: &serde_json::Value,
    packet: &str,
    decoded: &Decoded<'_>,
) -> Option<(f64, bool)> {
    let time = &set["time"];
    if time["kind"] != "gps" {
        return None;
    }
    let field = set["packets"]
        .as_array()?
        .iter()
        .find(|candidate| candidate["name"] == packet)?["time_field"]
        .as_str()?;
    let unit = unit_nanos(time["unit"].as_str().unwrap_or("ns")) as f64;
    match decoded.record.get(field)? {
        Value::Float(x) => Some((x * unit, true)),
        Value::Uint(n) => Some((*n as f64 * unit, false)),
        _ => None,
    }
}

/// The last nanosecond of a day a leap second could end (June 30 and
/// December 31), which decoding gives for every label inside one.
fn before_leap(at: Timestamp) -> bool {
    let text = at.to_string();
    text.ends_with("-06-30T23:59:59.999999999Z") || text.ends_with("-12-31T23:59:59.999999999Z")
}

fn instant(nanos: i128) -> Result<Timestamp, TestCaseError> {
    wide(nanos).ok_or_else(|| TestCaseError::fail(format!("no instant at {nanos} ns")))
}

/// Nanoseconds since 1970 as an instant, if one is there.
fn wide(nanos: i128) -> Option<Timestamp> {
    let seconds = i64::try_from(nanos.div_euclid(1_000_000_000)).ok()?;
    let nanos = u32::try_from(nanos.rem_euclid(1_000_000_000)).ok()?;
    Timestamp::new(seconds, nanos)
}

fn unit_nanos(unit: &str) -> i128 {
    match unit {
        "s" => 1_000_000_000,
        "ms" => 1_000_000,
        "us" => 1_000,
        _ => 1,
    }
}

/// Every message whose samples are all good encodes from them, and
/// decodes back to them: exactly, but for numbers, which go through a
/// conversion and its inverse in binary64 and may come back a rounding
/// away. A value at the edge of what its field holds may round past it,
/// or onto a raw value the field lists as no reading, which is refused,
/// as is a message whose array is partly samples and
/// partly not, which no request can give. A param whose field's
/// conversion has no inverse, or whose values are all that could count an
/// array in a repeated record, is refused by name, and given raw instead;
/// so is one left over, which maps optional entries in repeated records.
fn from_samples(case: &layout::Telemetry) -> Result<(), TestCaseError> {
    let sets = artifacts::load(&case.bundle, &case.family, &[])?;
    let bindings = bindings(case);
    let time = &case.bundle["sets"][0]["time"]["kind"];
    let timeless = time == "cuc" || time == "iso8601";
    let mut read = BTreeSet::new();
    read_fields(&case.bundle["sets"][0], &mut read);
    let json = case.bundle["families"][0]["encoding"] == "json";
    for message in &case.messages {
        let metadata = metadata_of(message);
        let Ok(decoded) = sets.decode(&message_of(message).with_metadata(&metadata), &bindings)
        else {
            continue;
        };
        if decoded
            .samples
            .iter()
            .any(|sample| sample.quality.as_str() != "good")
        {
            continue;
        }
        let checksums = checksums(case, &message.packet);
        let full = record_raw(&decoded, &checksums)?;
        // Fields a condition, count or length reads keep their raw values:
        // a param can't always give one back exactly (a bool reads any
        // integer but 0 as true).
        let mut raw_params: BTreeSet<String> = decoded
            .samples
            .iter()
            .filter(|sample| {
                sample.path.split(',').any(|path| {
                    let last = path.rsplit('.').next().unwrap_or(path);
                    let name = last.split('[').next().unwrap_or(last);
                    read.contains(name)
                })
            })
            .map(|sample| sample.param.to_string())
            .collect();
        let mut at = None;
        let encoded = loop {
            // A given composite gives its members, so their own params
            // take nothing there.
            let members: BTreeSet<&str> = decoded
                .samples
                .iter()
                .filter(|sample| !raw_params.contains(sample.param))
                .filter(|sample| {
                    matches!(
                        sample.value,
                        SampleValue::Vec3 { .. } | SampleValue::Quat { .. }
                    )
                })
                .flat_map(|sample| sample.path.split(','))
                .collect();
            let samples: Vec<_> = decoded
                .samples
                .iter()
                .filter(|sample| !raw_params.contains(sample.param))
                .filter(|sample| {
                    matches!(
                        sample.value,
                        SampleValue::Vec3 { .. } | SampleValue::Quat { .. }
                    ) || !members.contains(sample.path.as_str())
                })
                .collect();
            let mapped: BTreeSet<String> = samples
                .iter()
                .flat_map(|sample| sample.path.split(',').map(str::to_string))
                .collect();
            let Some(raw) = pruned(full.clone(), "", &mapped) else {
                break None;
            };
            let mut params: Vec<(String, Vec<SampleValue>)> = Vec::new();
            for sample in samples {
                match params.iter_mut().find(|(param, _)| param == sample.param) {
                    Some((_, values)) => values.push(sample.value.clone()),
                    None => params.push((sample.param.to_string(), vec![sample.value.clone()])),
                }
            }
            let mut request = TelemetryRequest::new(
                &case.set,
                &message.packet,
                NativeId::from_text(case.native_id.clone()),
            );
            request.raw = raw;
            request.params = params;
            request.at = at;
            match sets.encode_telemetry(&request) {
                Ok(encoded) => {
                    let members: BTreeSet<String> =
                        members.into_iter().map(str::to_string).collect();
                    break Some((encoded, members, request));
                }
                // A JSON array of arrays takes raw lists, its arrays' lengths.
                Err(TelemetryError::Entry {
                    problem:
                        EntryProblem::NoInverse { param }
                        | EntryProblem::Uncounted { param }
                        | EntryProblem::Unshaped { param },
                    ..
                }) if !raw_params.contains(&param) => {
                    raw_params.insert(param);
                }
                // An optional entry inside an array's records takes no value
                // from its param, so the param's values are left over.
                Err(TelemetryError::Param {
                    param,
                    problem: ParamProblem::Count { .. },
                }) if !raw_params.contains(&param) => {
                    raw_params.insert(param);
                }
                // A packet that holds its own length in a field scaled by 2
                // or 4 encodes to the length its entries reach, which the
                // field may not hold where a longer packet decoded
                // (`spec/encoding.md` §9.3).
                Err(TelemetryError::Entry { path, problem, .. })
                    if problem.code() == "bad_length"
                        && packet_length_field(&case.bundle["sets"][0], &message.packet)
                            == Some(path.as_str()) =>
                {
                    break None;
                }
                // A time source that reads where no entry is takes the
                // testkit's event time.
                Err(TelemetryError::Entry {
                    problem: EntryProblem::NoEventTime,
                    ..
                }) if timeless && at.is_none() => {
                    let layout::EventTime::At(time) = message.event_time else {
                        break None;
                    };
                    at = Some(instant(time)?);
                }
                Err(error)
                    if matches!(error.code(), "raw_range" | "out_of_range" | "invalid_raw") =>
                {
                    break None;
                }
                Err(error) => {
                    return Err(TestCaseError::fail(format!(
                        "{error} [{}]: {message:?}",
                        error.code()
                    )));
                }
            }
        };
        let Some((encoded, members, request)) = encoded else {
            continue;
        };
        let meta: Vec<(&str, MetaValue<'_>)> = encoded
            .metadata
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_meta()))
            .collect();
        let again = decode(&sets, &encoded.payload, &meta, message, &bindings)?;
        prop_assert_eq!(&again.packet.name, &decoded.packet.name);
        prop_assert_eq!(again.samples.len(), decoded.samples.len());
        for (back, given) in again.samples.iter().zip(&decoded.samples) {
            prop_assert_eq!(back.param, given.param);
            prop_assert_eq!(
                &back.path,
                &given.path,
                "{} encoded as {}",
                shown(&message.payload, json),
                shown(&encoded.payload, json)
            );
            // A composite given by its members' own params and raw values
            // isn't held to its lists (`spec/encoding.md` §9.2), so a member
            // beside a listed value may round onto it, as an integer past
            // 2^53 does in a double: then it has no reading.
            let by_own_param = || {
                decoded.samples.iter().any(|sample| {
                    given.path.split(',').any(|path| path == sample.path)
                        && !raw_params.contains(sample.param)
                })
            };
            if back.quality.as_str() == "invalid"
                && raw_params.contains(given.param)
                && by_own_param()
                && holds_a_list(&case.bundle, &message.packet, given.param, &again.record)
            {
                continue;
            }
            // A value in a temperature unit, or a member given through its
            // composite, went through an affine conversion (Cel, K, [degF]):
            // beside the offset, a value smaller than its rounding is lost,
            // so it comes back that rounding away.
            let through = members.contains(&given.path)
                && !matches!(
                    given.value,
                    SampleValue::Vec3 { .. } | SampleValue::Quat { .. }
                );
            let unit = &case.bundle["catalog"]["params"][given.param]["unit"];
            let affine = matches!(unit.as_str(), Some("K" | "Cel" | "[degF]"));
            if let (SampleValue::Time(back_at), SampleValue::Time(given_at)) =
                (&back.value, &given.value)
            {
                let apart = (nanos(*back_at) - nanos(*given_at)).abs() as f64;
                let most = time_tolerance(&case.bundle, given.param, *given_at);
                prop_assert!(
                    apart <= most,
                    "{} at {}: {} came back {}, {} ns apart where {} may be",
                    given.param,
                    given.path,
                    given_at,
                    back_at,
                    apart,
                    most
                );
                continue;
            }
            prop_assert!(
                close(&back.value, &given.value, through || affine),
                "{} at {}: {:?} came back {:?}, payload {:02x?}",
                given.param,
                given.path,
                given.value,
                back.value,
                encoded.payload
            );
        }
        rounds_to_nearest(case, &sets, &bindings, message, &decoded, &request)?;
    }
    Ok(())
}

/// An instant off a time count's grid encodes to the nearest count, a tie
/// away from zero (`spec/encoding.md` §3.1). Each time sample of an
/// integer count on the `utc` scale, whose labels are instants, is moved to
/// the first and last nanoseconds strictly within half a step of its count,
/// which encode to the count, and to a tie either side, where one falls on
/// a nanosecond, and the request encoded again: the field's raw value is
/// the count worked out here. A count the field can't hold is `raw_range`,
/// and one it lists as no reading `invalid_raw`.
fn rounds_to_nearest(
    case: &layout::Telemetry,
    sets: &FamilySets,
    bindings: &Bindings,
    message: &layout::Message,
    decoded: &Decoded<'_>,
    request: &TelemetryRequest,
) -> Result<(), TestCaseError> {
    for (index, sample) in decoded.samples.iter().enumerate() {
        if !matches!(sample.value, SampleValue::Time(_)) {
            continue;
        }
        let Some(count) = UtcCount::of(&case.bundle, sample.param) else {
            continue;
        };
        let held = match raw_at(&decoded.record, &sample.path) {
            Some(Value::Uint(n)) => i128::from(*n),
            Some(Value::Int(n)) => i128::from(*n),
            _ => continue,
        };
        // The sample's place among its param's values in the request.
        let place = decoded.samples[..index]
            .iter()
            .filter(|earlier| earlier.param == sample.param)
            .count();
        for (at, expected) in count.probes(held) {
            let mut probe = request.clone();
            let Some(values) = probe
                .params
                .iter_mut()
                .find(|(param, _)| param == sample.param)
                .map(|(_, values)| values)
            else {
                break;
            };
            let Some(value) = values.get_mut(place) else {
                break;
            };
            *value = SampleValue::Time(at);
            let encoded = match sets.encode_telemetry(&probe) {
                Ok(encoded) => encoded,
                Err(error) if matches!(error.code(), "raw_range" | "invalid_raw") => continue,
                Err(error) => {
                    return Err(TestCaseError::fail(format!(
                        "{} at {}, {at}: {error} [{}]",
                        sample.param,
                        sample.path,
                        error.code()
                    )));
                }
            };
            let meta: Vec<(&str, MetaValue<'_>)> = encoded
                .metadata
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_meta()))
                .collect();
            let again = decode(sets, &encoded.payload, &meta, message, bindings)?;
            let written = match raw_at(&again.record, &sample.path) {
                Some(Value::Uint(n)) => i128::from(*n),
                Some(Value::Int(n)) => i128::from(*n),
                other => {
                    return Err(TestCaseError::fail(format!(
                        "{} at {}: {other:?}",
                        sample.param, sample.path
                    )));
                }
            };
            prop_assert_eq!(
                written,
                expected,
                "{} at {}: {} from count {} encoded as {}",
                sample.param,
                sample.path,
                at,
                held,
                written
            );
        }
    }
    Ok(())
}

/// A time conversion's count on the `utc` scale, in an integer field: a
/// step of `unit / 2^fraction_bits` nanoseconds from `epoch`.
struct UtcCount {
    unit: i128,
    fraction_bits: u32,
    epoch: i128,
}

impl UtcCount {
    /// The conversion of the integer field that maps `param`, when it
    /// counts on the `utc` scale. The generated layouts map each param from
    /// one entry.
    fn of(bundle: &serde_json::Value, param: &str) -> Option<UtcCount> {
        let (conversion, field) = mapping(&bundle["sets"], param)?;
        if conversion["scale"] != "utc" || !matches!(field["type"].as_str(), Some("uint" | "int")) {
            return None;
        }
        let unit = match conversion["unit"].as_str()? {
            "s" => 1_000_000_000,
            "ms" => 1_000_000,
            "us" => 1_000,
            _ => 1,
        };
        Some(UtcCount {
            unit,
            fraction_bits: u32::try_from(conversion["fraction_bits"].as_u64().unwrap_or(0)).ok()?,
            epoch: nanos(conversion["epoch"].as_str()?.parse::<Timestamp>().ok()?),
        })
    }

    /// Instants near count `n` and the count each encodes to: the first and
    /// last nanoseconds strictly within half a step of it, `n`; and the
    /// ties half a step either side, where they fall on a nanosecond, away
    /// from zero. In steps scaled by 2^fraction_bits, nanosecond `d` from
    /// the epoch is `d × 2^f` and count `n` is `n × unit`.
    fn probes(&self, n: i128) -> Vec<(Timestamp, i128)> {
        let scale = 1_i128 << self.fraction_bits;
        let twice = 2 * scale;
        let ceil = |x: i128, y: i128| -(-x).div_euclid(y);
        // 2 |d × 2^f − n × unit| < unit.
        let first = (2 * n * self.unit - self.unit).div_euclid(twice) + 1;
        let last = ceil(2 * n * self.unit + self.unit, twice) - 1;
        let mut probes = Vec::new();
        if first <= last {
            probes.push((first, n));
            probes.push((last, n));
        }
        let above = (2 * n + 1) * self.unit;
        if above % twice == 0 {
            probes.push((above / twice, if n >= 0 { n + 1 } else { n }));
        }
        let below = (2 * n - 1) * self.unit;
        if below % twice == 0 {
            probes.push((below / twice, if n <= 0 { n - 1 } else { n }));
        }
        probes
            .into_iter()
            .filter_map(|(d, count)| {
                let at = self.epoch + d;
                let seconds = i64::try_from(at.div_euclid(1_000_000_000)).ok()?;
                let nanos = u32::try_from(at.rem_euclid(1_000_000_000)).ok()?;
                Some((Timestamp::new(seconds, nanos)?, count))
            })
            .collect()
    }
}

/// Whether the members of `packet`'s composite `param` hold, in `record`,
/// the raw values one of its `invalid` lists does (`spec/decoding.md` §7.4).
fn holds_a_list(
    bundle: &serde_json::Value,
    packet: &str,
    param: &str,
    record: &mdl::decode::Record<'_>,
) -> bool {
    let packets = bundle["sets"][0]["packets"].as_array();
    let composite = packets
        .into_iter()
        .flatten()
        .filter(|given| given["name"] == packet)
        .filter_map(|given| given["composites"].as_array())
        .flatten()
        .find(|composite| composite["canonical"] == param);
    let Some(composite) = composite else {
        return false;
    };
    let members: Vec<Option<&Value<'_>>> = composite["members"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|path| raw_at(record, path.as_str()?))
        .collect();
    let matches = |listed: &serde_json::Value, raw: &Option<&Value<'_>>| {
        // Past ±(2^53 - 1) it's written as a string.
        let listed: Option<i128> = match listed {
            serde_json::Value::String(text) => text.parse().ok(),
            number => number.as_i64().map(i128::from),
        };
        match (listed, raw) {
            (Some(listed), Some(Value::Uint(n))) => i128::from(*n) == listed,
            (Some(listed), Some(Value::Int(n))) => i128::from(*n) == listed,
            (Some(listed), Some(Value::Float(x))) => *x == listed as f64,
            _ => false,
        }
    };
    let lists = composite["invalid"].as_array().into_iter().flatten();
    lists.filter_map(|list| list.as_array()).any(|list| {
        list.len() == members.len() && list.iter().zip(&members).all(|(v, raw)| matches(v, raw))
    })
}

/// A record's raw value at a sample's path (`f2[1].f0`), every index
/// included.
fn raw_at<'r>(record: &'r mdl::decode::Record<'_>, path: &str) -> Option<&'r Value<'r>> {
    let mut parts = path.split('.');
    let first = parts.next()?;
    let mut value = step(record, first)?;
    for part in parts {
        let Value::Record(inner) = value else {
            return None;
        };
        value = step(inner, part)?;
    }
    Some(value)
}

/// One part of a path, `name[2][0]`: the entry, then each index into it.
fn step<'r>(record: &'r mdl::decode::Record<'_>, part: &str) -> Option<&'r Value<'r>> {
    let mut pieces = part.split('[');
    let mut value = record.get(pieces.next()?)?;
    for index in pieces {
        let index: usize = index.strip_suffix(']')?.parse().ok()?;
        let Value::Array(items) = value else {
            return None;
        };
        value = items.get(index)?;
    }
    Some(value)
}

/// Nanoseconds since 1970-01-01T00:00:00Z.
fn nanos(at: Timestamp) -> i128 {
    i128::from(at.seconds()) * 1_000_000_000 + i128::from(at.nanos())
}

/// How far an instant may come back from encoding and decoding it through
/// the time conversion of the field that maps `param` (`spec/encoding.md`
/// §3.1): text exactly; an integer count of steps of `unit / 2^fraction_bits`
/// half a step, and the nanosecond decoding rounds down; a float count its
/// binary64 rounding (binary32 for a 32-bit field) of the time since the
/// epoch, twice, and that nanosecond. The generated layouts map each param
/// from one entry.
fn time_tolerance(bundle: &serde_json::Value, param: &str, at: Timestamp) -> f64 {
    let Some((conversion, field)) = mapping(&bundle["sets"], param) else {
        return 0.0;
    };
    let Some(unit) = conversion["unit"].as_str() else {
        return 0.0;
    };
    let unit = match unit {
        "s" => 1e9,
        "ms" => 1e6,
        "us" => 1e3,
        _ => 1.0,
    };
    if field["type"] == "float" {
        let epoch = conversion["epoch"]
            .as_str()
            .and_then(|text| text.parse::<Timestamp>().ok())
            .map_or(0, nanos);
        // A scale's labels are at most 70 s from UTC's.
        let since = (nanos(at) - epoch).abs() as f64 + 70e9;
        let bits = if field["size_bits"] == 32 { 24 } else { 53 };
        return since * 2_f64.powi(2 - bits) + 2.0;
    }
    let fraction_bits = conversion["fraction_bits"].as_i64().unwrap_or(0);
    unit / 2_f64.powi(fraction_bits as i32) / 2.0 + 1.0
}

/// The conversion of the field or scalar element that maps `param`, and
/// the field or element: the first that does, under `value`.
fn mapping<'v>(
    value: &'v serde_json::Value,
    param: &str,
) -> Option<(&'v serde_json::Value, &'v serde_json::Value)> {
    match value {
        serde_json::Value::Object(map) => {
            if map.get("canonical").and_then(serde_json::Value::as_str) == Some(param) {
                let mut holder = value;
                while holder.get("conversion").is_none() && holder.get("element").is_some() {
                    holder = &holder["element"];
                }
                return Some((&holder["conversion"], holder));
            }
            map.values().find_map(|inner| mapping(inner, param))
        }
        serde_json::Value::Array(items) => items.iter().find_map(|inner| mapping(inner, param)),
        _ => None,
    }
}

/// The names of the fields a set's conditions (`when`, and `invalid_when`
/// in IR 2.6), counts and lengths read.
fn read_fields(value: &serde_json::Value, read: &mut BTreeSet<String>) {
    match value {
        serde_json::Value::Object(map) => {
            let kind = map.get("kind").and_then(serde_json::Value::as_str);
            if let (Some("field" | "compare" | "in"), Some(field)) =
                (kind, map.get("field").and_then(serde_json::Value::as_str))
            {
                read.insert(field.to_string());
            }
            map.values().for_each(|inner| read_fields(inner, read));
        }
        serde_json::Value::Array(items) => items.iter().for_each(|inner| read_fields(inner, read)),
        _ => {}
    }
}

/// The field a set's packet holds its own length in (IR 2.5), if it holds
/// its length in one.
fn packet_length_field<'s>(set: &'s serde_json::Value, packet: &str) -> Option<&'s str> {
    let packets = set["packets"].as_array()?;
    let length = &packets.iter().find(|p| p["name"] == packet)?["length"];
    if length["kind"] != "field" {
        return None;
    }
    length["field"].as_str()
}

/// Sample values equal, or numbers a rounding apart; through an affine
/// unit, a rounding of its offset apart (Kelvin's 273.15 and Fahrenheit's
/// 459.67 are under 500).
fn close(a: &SampleValue, b: &SampleValue, affine: bool) -> bool {
    let near = |x: f64, y: f64| {
        let floor = if affine { 500.0 } else { 0.0 };
        x == y || (x - y).abs() <= 1e-9 * (x.abs().max(y.abs()) + floor)
    };
    match (a, b) {
        (SampleValue::F64(x), SampleValue::F64(y)) => near(*x, *y),
        (
            SampleValue::Vec3 { frame, x, y, z },
            SampleValue::Vec3 {
                frame: f,
                x: x2,
                y: y2,
                z: z2,
            },
        ) => frame == f && near(*x, *x2) && near(*y, *y2) && near(*z, *z2),
        (
            SampleValue::Quat { frame, w, x, y, z },
            SampleValue::Quat {
                frame: f,
                w: w2,
                x: x2,
                y: y2,
                z: z2,
            },
        ) => frame == f && near(*w, *w2) && near(*x, *x2) && near(*y, *y2) && near(*z, *z2),
        _ => a == b,
    }
}

/// Raw values without the ones samples give: `None` when an array is
/// partly samples and partly not, which raw values can't leave out.
fn pruned(
    raw: Vec<(String, RawValue)>,
    prefix: &str,
    mapped: &BTreeSet<String>,
) -> Option<Vec<(String, RawValue)>> {
    let mut kept = Vec::new();
    for (name, value) in raw {
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        if let Some(value) = pruned_value(value, &path, mapped)? {
            kept.push((name, value));
        }
    }
    Some(kept)
}

fn pruned_value(
    value: RawValue,
    path: &str,
    mapped: &BTreeSet<String>,
) -> Option<Option<RawValue>> {
    match value {
        RawValue::Record(entries) => Some(Some(RawValue::Record(pruned(entries, path, mapped)?))),
        RawValue::List(items) => {
            let records = items
                .iter()
                .all(|item| matches!(item, RawValue::Record(_) | RawValue::Null))
                && items.iter().any(|item| matches!(item, RawValue::Record(_)));
            if records {
                let mut kept = Vec::with_capacity(items.len());
                for (index, item) in items.into_iter().enumerate() {
                    kept.push(match item {
                        RawValue::Record(entries) => {
                            RawValue::Record(pruned(entries, &format!("{path}[{index}]"), mapped)?)
                        }
                        other => other,
                    });
                }
                return Some(Some(RawValue::List(kept)));
            }
            // An array of arrays: all of it given by params, or none.
            if items.iter().any(|item| matches!(item, RawValue::List(_))) {
                let mut kept = Vec::with_capacity(items.len());
                let mut given = 0;
                for (index, item) in items.into_iter().enumerate() {
                    match pruned_value(item, &format!("{path}[{index}]"), mapped)? {
                        Some(item) => kept.push(item),
                        None => given += 1,
                    }
                }
                return match given {
                    0 => Some(Some(RawValue::List(kept))),
                    all if all == kept.len() + given && kept.is_empty() => Some(None),
                    _ => None,
                };
            }
            let given = (0..items.len())
                .filter(|index| mapped.contains(&format!("{path}[{index}]")))
                .count();
            match given {
                0 => Some(Some(RawValue::List(items))),
                all if all == items.len() => Some(None),
                _ => None,
            }
        }
        leaf if mapped.contains(path) => {
            let _ = leaf;
            Some(None)
        }
        leaf => Some(Some(leaf)),
    }
}

/// Every message that decodes encodes back from its record; a set whose
/// time source reads where no entry is takes the event time too.
fn round_trip(case: &layout::Telemetry) -> Result<(), TestCaseError> {
    let sets = artifacts::load(&case.bundle, &case.family, &[])?;
    let bindings = bindings(case);
    let time = &case.bundle["sets"][0]["time"]["kind"];
    let timeless = time == "cuc" || time == "iso8601";
    let json = case.bundle["families"][0]["encoding"] == "json";
    for message in &case.messages {
        let metadata = metadata_of(message);
        let Ok(decoded) = sets.decode(&message_of(message).with_metadata(&metadata), &bindings)
        else {
            continue;
        };
        let raw = record_raw(&decoded, &checksums(case, &message.packet))?;
        let mut request = TelemetryRequest::new(
            &case.set,
            &message.packet,
            NativeId::from_text(case.native_id.clone()),
        );
        request.raw = raw;
        let mut encoded = sets.encode_telemetry(&request);
        // A time source that reads where no entry is needs the event time:
        // the testkit's. A clock that can't hold the last nanosecond before
        // a leap second reads earlier, which no entry shows.
        if timeless
            && matches!(
                &encoded,
                Err(TelemetryError::Entry {
                    problem: EntryProblem::NoEventTime,
                    ..
                })
            )
        {
            let layout::EventTime::At(at) = message.event_time else {
                continue;
            };
            request.at = Some(instant(at)?);
            encoded = sets.encode_telemetry(&request);
        }
        let encoded = encoded.map_err(|error| {
            TestCaseError::fail(format!("{error} [{}]: {message:?}", error.code()))
        })?;
        let meta: Vec<(&str, MetaValue<'_>)> = encoded
            .metadata
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_meta()))
            .collect();
        let again = decode(&sets, &encoded.payload, &meta, message, &bindings)?;
        prop_assert_eq!(&again.packet.name, &decoded.packet.name);
        prop_assert_eq!(&again.route.native_id, &decoded.route.native_id);
        let checksums = checksums(case, &message.packet);
        // Every entry's raw value but a checksum's, which covered random
        // bytes, is what the testkit packed.
        let shown = |record: Vec<(String, layout::Raw)>| {
            let text: Vec<String> = record
                .into_iter()
                .filter(|(name, _)| !checksums.contains(name))
                .map(|(name, value)| format!("{name}: {value:?}"))
                .collect();
            positive(text.join(", "), json)
        };
        prop_assert_eq!(
            shown(artifacts::record(&again.record)),
            shown(message.record.clone()),
            "payload {:02x?}",
            encoded.payload
        );
        prop_assert_eq!(
            format!("{:?}", encoded.record),
            format!("{:?}", again.record)
        );
        prop_assert_eq!(
            positive(format!("{:?}", again.samples), json),
            positive(format!("{:?}", decoded.samples), json)
        );
    }
    Ok(())
}

/// A payload as a failing case shows it: JSON as its text.
fn shown(payload: &[u8], json: bool) -> String {
    if json {
        String::from_utf8_lossy(payload).into_owned()
    } else {
        format!("{payload:02x?}")
    }
}

/// A JSON payload's zeros, which it writes positive.
fn positive(text: String, json: bool) -> String {
    if json {
        text.replace("-0.0", "0.0")
    } else {
        text
    }
}

fn decode<'s>(
    sets: &'s FamilySets,
    payload: &[u8],
    metadata: &[(&str, MetaValue<'_>)],
    message: &layout::Message,
    bindings: &Bindings,
) -> Result<Decoded<'s>, TestCaseError> {
    let received = Timestamp::from_unix_nanos(i64::try_from(message.received).unwrap());
    let payload = match message.encoding {
        layout::Encoding::Json => Payload::Json(payload),
        layout::Encoding::Binary => Payload::Binary(payload),
    };
    sets.decode(
        &Message::new(payload, received).with_metadata(metadata),
        bindings,
    )
    .map_err(|error| TestCaseError::fail(format!("the encoded payload: {error}")))
}

/// A decoded record as the raw values a request gives, but its checksums.
fn record_raw(
    decoded: &Decoded<'_>,
    checksums: &[String],
) -> Result<Vec<(String, RawValue)>, TestCaseError> {
    decoded
        .record
        .iter()
        .filter(|(name, _)| !checksums.iter().any(|checksum| checksum == name))
        .map(|(name, value)| Ok((name.to_string(), raw(value)?)))
        .collect()
}

/// The names of a packet's checksums.
fn checksums(case: &layout::Telemetry, packet: &str) -> Vec<String> {
    case.bundle["sets"][0]["packets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|candidate| candidate["name"] == packet)
        .flat_map(|candidate| candidate["entries"].as_array().cloned().unwrap_or_default())
        .filter(|entry| entry["kind"] == "checksum")
        .filter_map(|entry| entry["name"].as_str().map(str::to_string))
        .collect()
}

fn raw(value: &Value<'_>) -> Result<RawValue, TestCaseError> {
    Ok(match value {
        Value::Uint(n) => RawValue::Integer(i128::from(*n)),
        Value::Int(n) => RawValue::Integer(i128::from(*n)),
        Value::Float(x) => RawValue::Float(*x),
        Value::Bool(b) => RawValue::Bool(*b),
        Value::Str(text) => RawValue::Text(text.clone()),
        Value::Bytes(bytes) => RawValue::Bytes(bytes.clone()),
        Value::Array(items) => RawValue::List(items.iter().map(raw).collect::<Result<_, _>>()?),
        Value::Record(record) => RawValue::Record(
            record
                .iter()
                .map(|(name, value)| Ok((name.to_string(), raw(value)?)))
                .collect::<Result<_, TestCaseError>>()?,
        ),
        Value::Null => RawValue::Null,
        other => return Err(TestCaseError::fail(format!("a raw value: {other:?}"))),
    })
}

/// The binding of the case's native id to its set, as the layout tests
/// write it.
fn bindings(case: &layout::Telemetry) -> Bindings {
    let native_id = match case.native_id.parse::<i64>() {
        Ok(n) => n.to_string(),
        Err(_) => format!("\"{}\"", case.native_id),
    };
    Bindings::from_toml(&format!(
        "mdl_version = \"2.0\"\n\n[[binding]]\nfamily = \"{}\"\nnative_id = {native_id}\n\
         asset = \"ASSET\"\nset = \"{}\"\neffective_from = \"1980-01-06T00:00:00Z\"\n",
        case.family, case.set
    ))
    .unwrap()
}

fn message_of(message: &layout::Message) -> Message<'_> {
    let received = Timestamp::from_unix_nanos(i64::try_from(message.received).unwrap());
    let payload = match message.encoding {
        layout::Encoding::Json => Payload::Json(&message.payload),
        layout::Encoding::Binary => Payload::Binary(&message.payload),
    };
    Message::new(payload, received)
}

fn metadata_of(message: &layout::Message) -> Vec<(&str, MetaValue<'_>)> {
    message
        .metadata
        .iter()
        .map(|(name, value)| {
            let value = match value {
                layout::Meta::Uint(n) => MetaValue::Uint(*n),
                layout::Meta::Int(n) => MetaValue::Int(*n),
                layout::Meta::Text(text) => MetaValue::Text(text),
            };
            (name.as_str(), value)
        })
        .collect()
}
