//! Random valid layouts (`mdl_testkit::layout`), binary and JSON: each
//! validates, builds artifacts that read back with their digests, and,
//! loaded from those, decodes every message packed for it to exactly the
//! raw values, samples and event time the testkit worked out from the spec
//! on its own. A damaged message fails with exactly the error the testkit
//! worked out.

mod common;

use mdl::bindings::Bindings;
use mdl::decode::{DecodeError, JsonType, Problem};
use mdl::ir::{Encoding, ScalarType, TextEncoding};
use mdl::message::{Message, MetaValue, Payload};
use mdl::route::{LocatorRole, RouteError};
use mdl::time::Timestamp;
use mdl_testkit::layout::{self, JsonKind, telemetry};
use proptest::prelude::*;

proptest! {
    #[test]
    fn a_valid_layout_decodes_what_was_packed_for_it(case in telemetry()) {
        valid(&case, false)?;
    }

    /// Faults planted in valid messages (`mdl_testkit::layout::damaged`):
    /// each damaged message fails with the error the testkit worked out,
    /// at the entry it names, with what that error reports.
    #[test]
    fn a_damaged_message_fails_where_the_spec_says(case in layout::damaged()) {
        damaged(&case, false)?;
    }

    #[test]
    fn a_valid_json_layout_decodes_what_was_written_for_it(case in layout::json_telemetry()) {
        valid(&case, true)?;
    }

    /// Faults planted in valid JSON messages
    /// (`mdl_testkit::layout::json_damaged`).
    #[test]
    fn a_damaged_json_message_fails_where_the_spec_says(case in layout::json_damaged()) {
        damaged(&case, true)?;
    }

    /// Families that number bits from either end of a byte, with fields of
    /// every width that come and go by a bit, and aligns (IR 2.6).
    #[test]
    fn a_layout_of_bits_decodes_what_was_packed_for_it(case in layout::bits_telemetry()) {
        valid(&case, false)?;
    }

    /// Their messages cut short.
    #[test]
    fn a_cut_message_of_bits_fails_where_the_spec_says(case in layout::bits_damaged()) {
        damaged(&case, false)?;
    }

    /// Layouts whose strings' and bytes' buffers hold a size tag, or a
    /// terminator in a buffer a length field gives (IR 2.5).
    #[test]
    fn a_buffer_layout_decodes_what_was_packed_for_it(case in layout::buffer_telemetry()) {
        valid(&case, false)?;
    }

    #[test]
    fn a_damaged_buffer_message_fails_where_the_spec_says(case in layout::buffer_damaged()) {
        damaged(&case, false)?;
    }

    /// Layouts whose arrays have more than one dimension (IR 2.5).
    #[test]
    fn a_grid_layout_decodes_what_was_packed_for_it(case in layout::grid_telemetry()) {
        valid(&case, false)?;
    }

    #[test]
    fn a_damaged_grid_message_fails_where_the_spec_says(case in layout::grid_damaged()) {
        damaged(&case, false)?;
    }

    /// Layouts whose entry that runs to the end has entries after it,
    /// which sit at the packet's end (IR 2.5).
    #[test]
    fn a_trailing_layout_decodes_what_was_packed_for_it(case in layout::trailing_telemetry()) {
        valid(&case, false)?;
    }

    #[test]
    fn a_damaged_trailing_message_fails_where_the_spec_says(case in layout::trailing_damaged()) {
        damaged(&case, false)?;
    }

    /// Packets that hold their own length in a field (IR 2.5), with bytes
    /// past it now and then.
    #[test]
    fn a_length_layout_decodes_what_was_packed_for_it(case in layout::length_telemetry()) {
        valid(&case, false)?;
    }

    /// Their length fields made to hold other lengths too.
    #[test]
    fn a_damaged_length_message_fails_where_the_spec_says(case in layout::length_damaged()) {
        damaged(&case, false)?;
    }

    /// Fields and elements through a `time` conversion (IR 2.6): counts of
    /// every unit from any epoch on any scale, binary fractions of one, and
    /// RFC 3339 text, each a time param's instant or the quality it has
    /// for want of one.
    #[test]
    fn a_time_layout_decodes_what_was_packed_for_it(case in layout::time_telemetry()) {
        valid(&case, false)?;
    }

    /// Their messages damaged too.
    #[test]
    fn a_damaged_time_message_fails_where_the_spec_says(case in layout::time_damaged()) {
        damaged(&case, false)?;
    }

    /// JSON numbers counting from an epoch and RFC 3339 strings, each a
    /// time param's instant or the quality it has for want of one.
    #[test]
    fn a_json_time_layout_decodes_what_was_written_for_it(case in layout::json_time_telemetry()) {
        valid(&case, true)?;
    }

    /// Their messages damaged too.
    #[test]
    fn a_damaged_json_time_message_fails_where_the_spec_says(
        case in layout::json_time_damaged()
    ) {
        damaged(&case, true)?;
    }

    /// Selectors, count fields, length fields and the id with a time
    /// conversion: conditions, counts, lengths and identification read
    /// their raw values, while their samples and engineering values are
    /// instants.
    #[test]
    fn a_time_reference_layout_decodes_what_was_packed_for_it(
        case in layout::time_reference_telemetry()
    ) {
        valid(&case, false)?;
    }

    /// Their messages damaged too.
    #[test]
    fn a_damaged_time_reference_message_fails_where_the_spec_says(
        case in layout::time_reference_damaged()
    ) {
        damaged(&case, false)?;
    }

    /// JSON selectors with a time conversion: conditions compare their raw
    /// values.
    #[test]
    fn a_json_time_reference_layout_decodes_what_was_written_for_it(
        case in layout::json_time_reference_telemetry()
    ) {
        valid(&case, true)?;
    }

    /// Their messages damaged too.
    #[test]
    fn a_damaged_json_time_reference_message_fails_where_the_spec_says(
        case in layout::json_time_reference_damaged()
    ) {
        damaged(&case, true)?;
    }

    /// What the vendor calls packets, types and entries (IR 2.5) changes
    /// nothing a message decodes to, binary or JSON.
    /// Packets told apart by identify keys that match sets of values
    /// decode each message as the most specific packet it matches
    /// (`mdl_testkit::layout::identify_telemetry`).
    #[test]
    fn an_identify_set_layout_decodes_what_was_packed_for_it(
        case in layout::identify_telemetry()
    ) {
        valid(&case, false)?;
    }

    /// Messages no packet matches, or too short to read a key, fail as
    /// `spec/decoding.md` §4 says (`mdl_testkit::layout::identify_damaged`).
    #[test]
    fn a_damaged_identify_set_message_fails_where_the_spec_says(
        case in layout::identify_damaged()
    ) {
        damaged(&case, false)?;
    }

    /// Packets told apart by identify keys of every shape a binary family
    /// can have (a signed key in each form, one of an odd size at an odd
    /// offset, one in the other byte order, keys on metadata) decode each
    /// message as the most specific packet it matches, a metadata key its
    /// link leaves out giving way (`mdl_testkit::layout::keys_telemetry`).
    #[test]
    fn a_keyed_layout_decodes_what_was_packed_for_it(case in layout::keys_telemetry()) {
        valid(&case, false)?;
    }

    /// Messages whose keys no packet matches fail as `spec/decoding.md`
    /// §4 says (`mdl_testkit::layout::keys_damaged`).
    #[test]
    fn a_damaged_keyed_message_fails_where_the_spec_says(case in layout::keys_damaged()) {
        damaged(&case, false)?;
    }

    /// Packets told apart by a bytes key of 1 to 16 bytes, read in packet
    /// order whatever the family's byte order, decode each message as the
    /// most specific packet it matches, whether its bytes are a value a
    /// set names or one none does (`mdl_testkit::layout::bytes_keys_telemetry`).
    #[test]
    fn a_bytes_keyed_layout_decodes_what_was_packed_for_it(
        case in layout::bytes_keys_telemetry()
    ) {
        valid(&case, false)?;
    }

    /// Messages whose bytes key no packet matches fail as
    /// `spec/decoding.md` §4 says (`mdl_testkit::layout::bytes_keys_damaged`).
    #[test]
    fn a_damaged_bytes_keyed_message_fails_where_the_spec_says(
        case in layout::bytes_keys_damaged()
    ) {
        damaged(&case, false)?;
    }

    /// Fields with an `invalid_when` (IR 2.6, `spec/decoding.md` §7.2) on
    /// a flag before or after them, a shared selector or flag, or their
    /// own raw value, each record of an array of structs reading its own:
    /// where it holds, the field's sample, engineering value and any
    /// composite over it are `invalid`, holding the raw value
    /// (`mdl_testkit::layout::marked_telemetry`).
    #[test]
    fn a_marked_layout_decodes_what_was_packed_for_it(case in layout::marked_telemetry()) {
        valid(&case, false)?;
    }

    /// Their messages damaged too.
    #[test]
    fn a_damaged_marked_message_fails_where_the_spec_says(case in layout::marked_damaged()) {
        damaged(&case, false)?;
    }

    /// JSON fields with an `invalid_when`, optional and conditional ones
    /// reading themselves among them
    /// (`mdl_testkit::layout::json_marked_telemetry`).
    #[test]
    fn a_json_marked_layout_decodes_what_was_written_for_it(
        case in layout::json_marked_telemetry()
    ) {
        valid(&case, true)?;
    }

    /// Their messages damaged too.
    #[test]
    fn a_damaged_json_marked_message_fails_where_the_spec_says(
        case in layout::json_marked_damaged()
    ) {
        damaged(&case, true)?;
    }

    /// Composites with an `invalid` (IR 2.6, `spec/decoding.md` §7.4), their
    /// members holding one of its lists, nearly one, or neither, in fields,
    /// structs, arrays and records: a list that matches whole makes the
    /// sample `invalid`, holding the raw members
    /// (`mdl_testkit::layout::listed_telemetry`).
    #[test]
    fn a_listed_layout_decodes_what_was_packed_for_it(case in layout::listed_telemetry()) {
        valid(&case, false)?;
    }

    /// Their messages damaged too.
    #[test]
    fn a_damaged_listed_message_fails_where_the_spec_says(case in layout::listed_damaged()) {
        damaged(&case, false)?;
    }

    /// JSON composites with an `invalid`, their members absent now and then
    /// (`mdl_testkit::layout::json_listed_telemetry`).
    #[test]
    fn a_json_listed_layout_decodes_what_was_written_for_it(
        case in layout::json_listed_telemetry()
    ) {
        valid(&case, true)?;
    }

    /// Their messages damaged too.
    #[test]
    fn a_damaged_json_listed_message_fails_where_the_spec_says(
        case in layout::json_listed_damaged()
    ) {
        damaged(&case, true)?;
    }

    /// Piecewise conversions (IR 2.6, `spec/decoding.md` §7.1) of fields,
    /// elements and composites' members, whose raw values are at the
    /// segments' ends, beside them, in gaps and past them all
    /// (`mdl_testkit::layout::pieced_telemetry`).
    #[test]
    fn a_pieced_layout_decodes_what_was_packed_for_it(case in layout::pieced_telemetry()) {
        valid(&case, false)?;
    }

    /// Their messages damaged too.
    #[test]
    fn a_damaged_pieced_message_fails_where_the_spec_says(case in layout::pieced_damaged()) {
        damaged(&case, false)?;
    }

    /// JSON numbers through piecewise conversions
    /// (`mdl_testkit::layout::json_pieced_telemetry`).
    #[test]
    fn a_json_pieced_layout_decodes_what_was_written_for_it(
        case in layout::json_pieced_telemetry()
    ) {
        valid(&case, true)?;
    }

    /// Their messages damaged too.
    #[test]
    fn a_damaged_json_pieced_message_fails_where_the_spec_says(
        case in layout::json_pieced_damaged()
    ) {
        damaged(&case, true)?;
    }

    /// Checksums stored in the other byte order than their family's, which
    /// they name (IR 2.6, `spec/decoding.md` §5.6), beside ones in the
    /// family's (`mdl_testkit::layout::checksum_order_telemetry`).
    #[test]
    fn a_layout_with_checksums_in_their_own_byte_order_decodes_what_was_packed_for_it(
        case in layout::checksum_order_telemetry()
    ) {
        valid(&case, false)?;
    }

    /// A damaged message whose checksum is stored in its own byte order
    /// fails where the spec says, `bad_checksum` among it
    /// (`mdl_testkit::layout::checksum_order_damaged`).
    #[test]
    fn a_damaged_message_with_checksums_in_their_own_byte_order_fails_where_the_spec_says(
        case in layout::checksum_order_damaged()
    ) {
        damaged(&case, false)?;
    }

    /// JSON packets told apart by pointer keys of every shape (a member's
    /// member, an array's element, names RFC 6901 escapes, sets naming
    /// integers and text alike) and a metadata key beside them decode each
    /// message as the most specific packet it matches, a key a message
    /// holds nothing readable for giving way
    /// (`mdl_testkit::layout::json_keys_telemetry`).
    #[test]
    fn a_keyed_json_layout_decodes_what_was_written_for_it(
        case in layout::json_keys_telemetry()
    ) {
        valid(&case, true)?;
    }

    /// JSON messages whose keys no packet matches fail as
    /// `spec/decoding.md` §4 says (`mdl_testkit::layout::json_keys_damaged`).
    #[test]
    fn a_damaged_keyed_json_message_fails_where_the_spec_says(
        case in layout::json_keys_damaged()
    ) {
        damaged(&case, true)?;
    }

    /// JSON packets whose pointer keys name integers past ±(2^53 − 1),
    /// each typed as one (IR 2.7), decode a message holding the number in
    /// exact digits, and no message holding its digits as a string or the
    /// integer as a double (`mdl_testkit::layout::json_wide_keys_telemetry`).
    #[test]
    fn a_json_layout_keyed_on_wide_integers_decodes_what_was_written_for_it(
        case in layout::json_wide_keys_telemetry()
    ) {
        valid(&case, true)?;
    }

    /// As the damaged keyed JSON messages, on keys naming wide integers
    /// (`mdl_testkit::layout::json_wide_keys_damaged`).
    #[test]
    fn a_damaged_json_message_keyed_on_wide_integers_fails_where_the_spec_says(
        case in layout::json_wide_keys_damaged()
    ) {
        damaged(&case, true)?;
    }

    #[test]
    fn vendor_names_change_no_decoded_message(
        case in telemetry(),
        json in layout::json_telemetry(),
    ) {
        for (mut case, json) in [(case, false), (json, true)] {
            layout::with_vendor_names(&mut case.bundle);
            valid(&case, json)?;
        }
    }

    /// JSON arrays of arrays, their rows of any length.
    #[test]
    fn a_valid_json_grid_layout_decodes_what_was_written_for_it(
        case in layout::json_grid_telemetry()
    ) {
        valid(&case, true)?;
    }

    /// Layouts with boot time and a correlation packet, whose messages
    /// teach the boot instant the testkit worked out, or nothing.
    #[test]
    fn a_boot_layout_decodes_and_teaches_what_was_packed_for_it(case in layout::boot_telemetry()) {
        valid(&case, false)?;
    }

    #[test]
    fn a_boot_json_layout_decodes_and_teaches_what_was_written_for_it(
        case in layout::json_boot_telemetry()
    ) {
        valid(&case, true)?;
    }
}

/// Every message of a valid case decodes to what the testkit worked out,
/// or, where its event time can't be read, fails with `invalid_time`.
fn valid(case: &layout::Telemetry, json: bool) -> Result<(), TestCaseError> {
    let sets = common::load(&case.bundle, &case.family, &[])?;
    let bindings = bindings(case);
    for message in &case.messages {
        let metadata = metadata_of(message);
        let result = sets.decode(&message_of(message).with_metadata(&metadata), &bindings);
        // An event time that can't be read is the message's error.
        if message.event_time == layout::EventTime::Invalid {
            prop_assert_eq!(
                result.err().map(|error| error.code()),
                Some("invalid_time"),
                "payload {}",
                shown(&message.payload, json)
            );
            continue;
        }
        let decoded = result.map_err(|error| {
            let payload = shown(&message.payload, json);
            TestCaseError::fail(format!("{error}: {payload}: {message:?}"))
        })?;
        common::check(&decoded, message)?;
    }
    Ok(())
}

/// Every damaged message of a case fails with exactly the error the
/// testkit worked out; the others decode as valid ones do.
fn damaged(case: &layout::Telemetry, json: bool) -> Result<(), TestCaseError> {
    let sets = common::load(&case.bundle, &case.family, &[])?;
    let bindings = bindings(case);
    for message in &case.messages {
        let metadata = metadata_of(message);
        let result = sets.decode(&message_of(message).with_metadata(&metadata), &bindings);
        match &message.damage {
            Some(damage) => {
                let error = result.err();
                let failure = error.as_ref().and_then(failure);
                prop_assert_eq!(
                    failure.as_ref(),
                    Some(&damage.failure),
                    "{}: decoding gave {:?}, payload {}",
                    damage.planted,
                    error.map(|error| error.to_string()),
                    shown(&message.payload, json)
                );
            }
            None if message.event_time == layout::EventTime::Invalid => {
                prop_assert_eq!(result.err().map(|error| error.code()), Some("invalid_time"));
            }
            None => {
                let decoded =
                    result.map_err(|error| TestCaseError::fail(format!("{error}: {message:?}")))?;
                common::check(&decoded, message)?;
            }
        }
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

/// The binding of the case's native id to its set: an integer one written
/// as an integer, as bindings files want it.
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

/// A message as a link delivers it, in the encoding the testkit says.
fn message_of(message: &layout::Message) -> Message<'_> {
    let received = Timestamp::from_unix_nanos(i64::try_from(message.received).unwrap());
    let payload = match message.encoding {
        layout::Encoding::Json => Payload::Json(&message.payload),
        layout::Encoding::Binary => Payload::Binary(&message.payload),
    };
    Message::new(payload, received)
}

/// The metadata a link delivers a message with.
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

/// A decoding error as the testkit writes one: the entry it names and what
/// it reports. `None` for an error of a kind the testkit doesn't plant.
fn failure(error: &DecodeError) -> Option<layout::Failure> {
    // Routing and identification name no entry.
    let whole = |problem| {
        Some(layout::Failure {
            path: String::new(),
            problem,
        })
    };
    let (path, problem) = match error {
        DecodeError::Route(route) => {
            return whole(match route {
                RouteError::WrongEncoding {
                    expected, given, ..
                } => layout::Problem::WrongEncoding {
                    expected: encoding(*expected)?,
                    given: encoding(*given)?,
                },
                RouteError::InvalidJson { .. } => layout::Problem::InvalidJson,
                RouteError::UnreadableLocator { locator, .. } => {
                    layout::Problem::UnreadableLocator {
                        role: match locator {
                            LocatorRole::Alias => layout::LocatorRole::Alias,
                            LocatorRole::Version => layout::LocatorRole::Version,
                            _ => return None,
                        },
                    }
                }
                RouteError::UnknownAsset { .. } => layout::Problem::UnknownAsset,
                _ => return None,
            });
        }
        DecodeError::NoPacket { .. } => return whole(layout::Problem::NoPacket),
        // The packet's, so it names no entry.
        DecodeError::TooShort {
            needed,
            given,
            exact,
            ..
        } => {
            let problem = layout::Problem::TooShort {
                needed_bytes: *needed,
                given_bytes: *given,
                exact: *exact,
            };
            let path = String::new();
            return Some(layout::Failure { path, problem });
        }
        DecodeError::Entry { path, problem, .. } => (path, problem),
        _ => return None,
    };
    let problem = match problem {
        Problem::PastEnd {
            needed_bits,
            available_bits,
        } => layout::Problem::PastEnd {
            needed_bits: *needed_bits,
            available_bits: *available_bits,
            padding: false,
        },
        Problem::PaddingPastEnd {
            needed_bits,
            available_bits,
        } => layout::Problem::PastEnd {
            needed_bits: *needed_bits,
            available_bits: *available_bits,
            padding: true,
        },
        Problem::NoTerminator { byte } => layout::Problem::NoTerminator { byte: *byte },
        // As the IR spells it.
        Problem::InvalidText { encoding } => layout::Problem::InvalidText {
            encoding: match encoding {
                TextEncoding::Utf8 => "utf8",
                TextEncoding::Ascii => "ascii",
                TextEncoding::Latin1 => "latin1",
                _ => "an encoding the testkit doesn't know",
            },
        },
        Problem::BadLength { value } | Problem::PacketLength { value } => {
            layout::Problem::BadLength { value: *value }
        }
        Problem::EmptyElement => layout::Problem::EmptyElement,
        Problem::BadChecksum { stored, computed } => layout::Problem::BadChecksum {
            stored: *stored,
            computed: *computed,
        },
        Problem::Missing { pointer } => layout::Problem::Missing {
            pointer: pointer.clone(),
        },
        Problem::WrongType { expected, found } => layout::Problem::WrongType {
            expected: kind(*expected),
            found: kind(*found),
        },
        Problem::OutOfRange { value, expected } => layout::Problem::OutOfRange {
            signed: match expected {
                ScalarType::Uint => false,
                ScalarType::Int => true,
                _ => return None,
            },
            value: value.clone(),
        },
        _ => return None,
    };
    Some(layout::Failure {
        path: path.clone(),
        problem,
    })
}

/// An encoding as the testkit names it.
fn encoding(encoding: Encoding) -> Option<layout::Encoding> {
    Some(match encoding {
        Encoding::Binary => layout::Encoding::Binary,
        Encoding::Json => layout::Encoding::Json,
        _ => return None,
    })
}

/// A JSON type as the testkit names it. JSON has six, so a match on
/// them needs no fallback.
fn kind(ty: JsonType) -> JsonKind {
    match ty {
        JsonType::Null => JsonKind::Null,
        JsonType::Boolean => JsonKind::Bool,
        JsonType::Number => JsonKind::Number,
        JsonType::String => JsonKind::String,
        JsonType::Array => JsonKind::Array,
        JsonType::Object => JsonKind::Object,
    }
}
