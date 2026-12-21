//! Random command layouts (`mdl_testkit::layout::command`), binary and
//! JSON: each request encodes to exactly the payload, raw values and
//! defaulted arguments the testkit worked out from `spec/encoding.md` on
//! its own; the payload decodes back to the command, every argument in
//! catalog order and the target, as §7.4 says; and the decoded request
//! encodes to the payload the testkit expects of it, the same one wherever
//! each inverse undoes its conversion. A JSON payload written another way
//! (members in any order, other spellings, members no field reads) decodes
//! the same. A request with faults planted in it is refused with the code,
//! and naming the argument or field, of the first problem the spec
//! reaches; a payload with a fault planted in it fails to decode with the
//! code the fault gives, naming what it says. Layouts with link values
//! (§3.7) do the same with the link values each request gives, and decode
//! to the raw values their link fields hold, bit for bit. Command packets
//! with a length (IR 2.5) decode the same with bytes past the packet.

#[path = "common/artifacts.rs"]
mod artifacts;

use std::collections::BTreeMap;
use std::fmt::Debug;

use mdl::bindings::NativeId;
use mdl::decode::{CommandDecodeError, DecodeError, DecodedCommand};
use mdl::encode::{
    ArgumentProblem, ArgumentValue, CommandRequest, EncodeError, FieldProblem, RawValue,
};
use mdl::message::{Message, MetaValue, Payload};
use mdl::runtime::EncodedCommand;
use mdl::time::Timestamp;
use mdl_testkit::layout::command::{
    Arg, Commands, Encoding, Given, Request, Target, buffer_commands, bytes_commands,
    checksum_order_commands, commands, grid_commands, json_commands, json_grid_commands,
    json_link_commands, json_optional_commands, json_pieced_commands, json_time_commands,
    length_commands, link_commands, pieced_commands, tail_checksum_commands, tail_commands,
    tail_length_commands, time_commands, trailing_commands,
};
use mdl_testkit::layout::{Raw, bits_commands};
use proptest::prelude::*;

proptest! {
    #[test]
    fn a_command_encodes_and_decodes_as_the_spec_says(case in commands()) {
        encodes_and_decodes(&case)?;
    }

    /// JSON command packets (`spec/encoding.md` §5): each payload is the
    /// canonical JSON the testkit wrote on its own.
    #[test]
    fn a_json_command_encodes_and_decodes_as_the_spec_says(case in json_commands()) {
        encodes_and_decodes(&case)?;
    }

    /// Time arguments (IR 2.6, §2.2, §3.1): instants written as the count
    /// nearest them, ties away from zero, in integer and float fields, or as
    /// text, decoded back to the nanosecond at or before the count; an
    /// instant past what its field counts, or a value of another kind,
    /// refused; and raw values that give no instant refused when decoded.
    #[test]
    fn a_command_with_time_arguments_encodes_and_decodes_as_the_spec_says(
        case in time_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    #[test]
    fn a_json_command_with_time_arguments_encodes_and_decodes_as_the_spec_says(
        case in json_time_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    /// Piecewise conversions and inverses (IR 2.6, §3.1): values in each
    /// segment, where two meet and right beside there, rising, falling and
    /// flat, in the field's unit, and decoded back through the conversion.
    #[test]
    fn a_command_through_piecewise_conversions_encodes_and_decodes_as_the_spec_says(
        case in pieced_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    #[test]
    fn a_json_command_through_piecewise_conversions_encodes_and_decodes_as_the_spec_says(
        case in json_pieced_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    /// Optional fields (IR 2.7, §2.7): a member is written exactly when
    /// the request gives its argument, its default too; no object holds
    /// only members left out; a missing member decodes as the default and
    /// is listed as defaulted, written as `null` or under something that
    /// isn't an object too; the decoded request encodes to the payload
    /// again; and no payload is refused for an optional member it lacks.
    #[test]
    fn a_json_command_with_optional_fields_encodes_and_decodes_as_the_spec_says(
        case in json_optional_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    /// Bytes constants (IR 2.6, §3.2, §7.2): a key of bytes, which a
    /// string constant writing other bytes there shares, and bytes
    /// constants at the top level and in records, written and checked as
    /// the bytes their hex names.
    #[test]
    fn a_command_with_bytes_constants_encodes_and_decodes_as_the_spec_says(
        case in bytes_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    /// Checksums stored in the byte order they name, else their family's
    /// (IR 2.6, `spec/encoding.md` §4, `decoding.md` §5.6), written by
    /// encoding and verified by command decoding, garbled payloads
    /// included.
    #[test]
    fn a_command_with_checksums_in_their_own_byte_order_encodes_and_decodes_as_the_spec_says(
        case in checksum_order_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    /// Bits numbered from either end of a byte, and aligns (IR 2.6,
    /// `spec/decoding.md` §2.1, §5.2): constants, arguments, counts and the
    /// target of any width anywhere their order lets them be, in packets
    /// and in records that end where their last bit does or on a byte.
    #[test]
    fn a_command_laid_out_as_bits_encodes_and_decodes_as_the_spec_says(
        case in bits_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    /// Link values (§3.7) in binary packets, of every type and size.
    #[test]
    fn a_command_with_link_values_encodes_and_decodes_as_the_spec_says(
        case in link_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    /// Buffers that hold a size tag, or a terminator in one a length field
    /// gives (IR 2.5, §3.4).
    #[test]
    fn a_command_with_buffers_encodes_and_decodes_as_the_spec_says(
        case in buffer_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    /// Link values in JSON packets.
    #[test]
    fn a_command_with_arrays_of_arrays_encodes_and_decodes_as_the_spec_says(
        case in grid_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    #[test]
    fn a_json_command_with_arrays_of_arrays_encodes_and_decodes_as_the_spec_says(
        case in json_grid_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    /// Command packets told apart only by a name that runs to the end
    /// (`spec/encoding.md` §7.2).
    #[test]
    fn a_command_told_apart_by_the_name_that_ends_it_encodes_and_decodes_as_the_spec_says(
        case in tail_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    /// What the vendor calls command packets and their fields (IR 2.5)
    /// changes no request's payload, refusal or decoded command.
    #[test]
    fn vendor_names_change_no_command(case in commands()) {
        let mut case = case;
        mdl_testkit::layout::with_vendor_names(&mut case.bundle);
        encodes_and_decodes(&case)?;
    }

    /// A command packet's significance and verifiers (IR 2.5) change no
    /// request's payload, refusal or decoded command, and an encoded
    /// command returns them as the IR writes them, as the testkit spells
    /// a result's values.
    #[test]
    fn significance_and_verifiers_change_no_command(case in commands()) {
        let mut case = case;
        mdl_testkit::layout::with_significance_and_verifiers(&mut case.bundle);
        encodes_and_decodes(&case)?;
        returns_significance_and_verifiers(&case)?;
    }

    /// Entries of one size after what runs to the end, which sit at the
    /// payload's end (IR 2.5).
    #[test]
    fn a_command_with_entries_after_what_runs_to_the_end_encodes_and_decodes_as_the_spec_says(
        case in trailing_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    /// The same with a checksum after the name, which the name is
    /// compared up to (IR 2.5).
    #[test]
    fn a_command_told_apart_by_a_name_before_its_checksum_encodes_and_decodes_as_the_spec_says(
        case in tail_checksum_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    #[test]
    fn a_json_command_with_link_values_encodes_and_decodes_as_the_spec_says(
        case in json_link_commands()
    ) {
        encodes_and_decodes(&case)?;
    }

    /// Command packets with a length (IR 2.5): an exact or at_least one
    /// extends the payload, and a length field holds it.
    #[test]
    fn a_command_with_a_length_encodes_and_decodes_as_the_spec_says(case in length_commands()) {
        encodes_and_decodes(&case)?;
    }

    /// Command packets told apart only by a name that runs to the end of
    /// the length a field gives (IR 2.5).
    #[test]
    fn a_command_told_apart_by_a_name_up_to_its_length_encodes_and_decodes_as_the_spec_says(
        case in tail_length_commands()
    ) {
        encodes_and_decodes(&case)?;
    }
}

/// What decoding gave is what the testkit worked out for the request: the
/// command, its arguments in catalog order and those defaulted, the
/// target, the link values and the record. `context` is shown if it isn't.
fn decodes_as(
    decoded: &DecodedCommand<'_>,
    request: &Request,
    context: &dyn Debug,
) -> Result<(), TestCaseError> {
    prop_assert_eq!(
        decoded.command(),
        request.command.as_str(),
        "{:#?}",
        context
    );
    let arguments: Vec<(String, Arg)> = decoded
        .arguments
        .iter()
        .map(|(name, value)| (name.to_string(), arg(value)))
        .collect();
    prop_assert_eq!(&arguments, &request.decoded.arguments, "{:#?}", context);
    prop_assert_eq!(
        &names(&decoded.defaulted),
        &request.decoded.defaulted,
        "{:#?}",
        context
    );
    prop_assert_eq!(
        &decoded.target.as_ref().map(target),
        &request.decoded.target,
        "{:#?}",
        context
    );
    prop_assert!(
        same_link(&decoded.link, &request.decoded.link),
        "link {:?}, expected {:?}: {:#?}",
        decoded.link,
        request.decoded.link,
        context
    );
    let record = artifacts::record(&decoded.record);
    prop_assert_eq!(&record, &request.record, "{:#?}", context);
    prop_assert_eq!(
        nan_bits(&record),
        nan_bits(&request.record),
        "{:#?}",
        context
    );
    Ok(())
}

/// Each NaN's bits in a record, in record order. A record compares a NaN
/// with any other, but a command's record holds a NaN only from a link
/// value, which keeps its bits (§7.4).
fn nan_bits(record: &[(String, Raw)]) -> Vec<u64> {
    fn walk(raw: &Raw, bits: &mut Vec<u64>) {
        match raw {
            Raw::Float(x) if x.is_nan() => bits.push(x.to_bits()),
            Raw::Array(items) => items.iter().for_each(|item| walk(item, bits)),
            Raw::Record(fields) => fields.iter().for_each(|(_, raw)| walk(raw, bits)),
            _ => {}
        }
    }
    let mut bits = Vec::new();
    for (_, raw) in record {
        walk(raw, &mut bits);
    }
    bits
}

/// Every request of the case encodes, decodes and encodes again as the
/// testkit worked out, and a JSON one's payload written another way
/// decodes the same; every refused request and damaged payload fails as it
/// says.
/// Each request's encoded command, as the runtime API gives it, has its
/// packet's significance and verifiers: the IR's values, as the testkit
/// spells them in a result (`spec/api.md` §3.2, §3.3).
fn returns_significance_and_verifiers(case: &Commands) -> Result<(), TestCaseError> {
    let sets = artifacts::load(&case.bundle, &case.family, &[])?;
    let set = case.bundle["sets"]
        .as_array()
        .and_then(|sets| sets.iter().find(|set| set["name"] == case.set.as_str()))
        .ok_or_else(|| TestCaseError::fail("no set"))?;
    for request in &case.requests {
        let encoded = sets
            .encode(&sent(
                &case.set,
                &request.command,
                &request.arguments,
                request.target.as_ref(),
                &request.link,
            )?)
            .map_err(|error| TestCaseError::fail(format!("{error}: {request:#?}")))?;
        let result =
            serde_json::to_value(EncodedCommand::of(&encoded, &case.family, &request.command))
                .map_err(|error| TestCaseError::fail(error.to_string()))?;
        let packet = set["commands"]
            .as_array()
            .and_then(|packets| {
                packets
                    .iter()
                    .find(|packet| packet["canonical"] == request.command.as_str())
            })
            .ok_or_else(|| TestCaseError::fail("no command packet"))?;
        prop_assert_eq!(&result["significance"], &packet["significance"]);
        prop_assert_eq!(
            &result["verifiers"],
            &mdl_testkit::conformance::result_values(&packet["verifiers"])
        );
    }
    Ok(())
}

fn encodes_and_decodes(case: &Commands) -> Result<(), TestCaseError> {
    let json = case.bundle["families"][0]["encoding"] == "json";
    let sets = artifacts::load(&case.bundle, &case.family, &[])?;
    for request in &case.requests {
        let encoded = sets
            .encode(&sent(
                &case.set,
                &request.command,
                &request.arguments,
                request.target.as_ref(),
                &request.link,
            )?)
            .map_err(|error| TestCaseError::fail(format!("{error}: {request:#?}")))?;
        prop_assert_eq!(&encoded.payload, &request.payload, "{:#?}", request);
        let record = artifacts::record(&encoded.record);
        prop_assert_eq!(&record, &request.record);
        prop_assert_eq!(nan_bits(&record), nan_bits(&request.record));
        prop_assert_eq!(&names(&encoded.defaulted), &request.defaulted);
        let metadata = encoded.metadata();
        prop_assert_eq!(&meta(&metadata), &request.metadata);

        let payload = if json {
            Payload::Json(&encoded.payload)
        } else {
            Payload::Binary(&encoded.payload)
        };
        let message = Message::new(payload, Timestamp::from_unix_nanos(0)).with_metadata(&metadata);
        let decoded = sets
            .decode_command(&case.set, &message)
            .map_err(|error| TestCaseError::fail(format!("{error}: {request:#?}")))?;
        decodes_as(&decoded, request, request)?;

        let again = sets
            .encode(&decoded.request())
            .map_err(|error| TestCaseError::fail(format!("again: {error}: {request:#?}")))?;
        prop_assert_eq!(&again.payload, &request.again, "{:#?}", request);

        // With bytes past the packet, it decodes as it does.
        if let Some(longer) = &request.longer {
            let message = Message::new(Payload::Binary(longer), Timestamp::from_unix_nanos(0))
                .with_metadata(&metadata);
            let decoded = sets
                .decode_command(&case.set, &message)
                .map_err(|error| TestCaseError::fail(format!("longer: {error}: {request:#?}")))?;
            decodes_as(&decoded, request, &format!("{longer:02x?}"))?;
        }

        // The payload written another way decodes as it does.
        if let Some(respelled) = &request.respelled {
            let text = String::from_utf8_lossy(respelled);
            let message = Message::new(Payload::Json(respelled), Timestamp::from_unix_nanos(0))
                .with_metadata(&metadata);
            let decoded = sets
                .decode_command(&case.set, &message)
                .map_err(|error| TestCaseError::fail(format!("respelled: {error}: {text}")))?;
            decodes_as(&decoded, request, &text)?;
            let again = sets.encode(&decoded.request()).map_err(|error| {
                TestCaseError::fail(format!("respelled again: {error}: {text}"))
            })?;
            prop_assert_eq!(&again.payload, &request.again, "{}", text);
        }
    }
    for refused in &case.refused {
        let request = sent(
            &refused.set,
            &refused.command,
            &refused.arguments,
            refused.target.as_ref(),
            &refused.link,
        )?;
        let error = match sets.encode(&request) {
            Ok(encoded) => {
                return Err(TestCaseError::fail(format!(
                    "encoded {:?}: {refused:#?}",
                    encoded.payload
                )));
            }
            Err(error) => error,
        };
        prop_assert_eq!(error.code(), refused.code, "{}: {:#?}", error, refused);
        prop_assert_eq!(
            named(&error),
            refused.at.clone(),
            "{}: {:#?}",
            error,
            refused
        );
    }
    for garbled in &case.garbled {
        let metadata: Vec<(&str, MetaValue<'_>)> = garbled
            .metadata
            .iter()
            .map(|(name, n)| (name.as_str(), MetaValue::Int(*n)))
            .collect();
        let payload = match garbled.encoding {
            Encoding::Json => Payload::Json(&garbled.payload),
            Encoding::Binary => Payload::Binary(&garbled.payload),
        };
        let message = Message::new(payload, Timestamp::from_unix_nanos(0)).with_metadata(&metadata);
        let error = match sets.decode_command(&garbled.set, &message) {
            Ok(decoded) => {
                return Err(TestCaseError::fail(format!(
                    "decoded {:?}: {garbled:#?}",
                    decoded.arguments
                )));
            }
            Err(error) => error,
        };
        prop_assert_eq!(error.code(), garbled.code, "{}: {:#?}", error, garbled);
        prop_assert_eq!(
            decode_named(&error),
            garbled.at.clone(),
            "{}: {:#?}",
            error,
            garbled
        );
    }
    Ok(())
}

/// The request as a caller makes it.
fn sent(
    set: &str,
    command: &str,
    arguments: &[(String, Given)],
    target: Option<&Target>,
    link: &[(String, Raw)],
) -> Result<CommandRequest, TestCaseError> {
    let mut sent = CommandRequest::new(set, command);
    for (name, value) in arguments {
        sent = sent.with_argument(name.as_str(), given(value));
    }
    for (name, raw) in link {
        sent = sent.with_link(name.as_str(), link_value(raw));
    }
    if let Some(target) = target {
        sent = sent.with_target(match target {
            Target::Int(n) => match (i64::try_from(*n), u64::try_from(*n)) {
                (Ok(n), _) => NativeId::from(n),
                (_, Ok(n)) => NativeId::from(n),
                _ => return Err(TestCaseError::fail(format!("no native id is {n}"))),
            },
            Target::Text(text) => NativeId::from_text(text.clone()),
        });
    }
    Ok(sent)
}

/// A value as a caller gives it.
fn given(value: &Given) -> ArgumentValue {
    match value {
        Given::Bool(b) => ArgumentValue::Bool(*b),
        Given::Int(n) => ArgumentValue::Int(*n),
        Given::Uint(n) => ArgumentValue::Uint(*n),
        Given::Float(x) => ArgumentValue::Float(*x),
        Given::Text(text) => ArgumentValue::Text(text.clone()),
        Given::Bytes(bytes) => ArgumentValue::Bytes(bytes.clone()),
        Given::Instant(at) => ArgumentValue::Time(timestamp(*at)),
        Given::List(values) => ArgumentValue::List(values.iter().map(given).collect()),
    }
}

/// A link value as a caller gives it: any integer as an integer.
fn link_value(raw: &Raw) -> RawValue {
    match raw {
        Raw::Uint(n) => RawValue::Integer(i128::from(*n)),
        Raw::Int(n) => RawValue::Integer(i128::from(*n)),
        Raw::Float(x) => RawValue::Float(*x),
        Raw::Bool(b) => RawValue::Bool(*b),
        Raw::Str(text) => RawValue::Text(text.clone()),
        Raw::Bytes(bytes) => RawValue::Bytes(bytes.clone()),
        other => RawValue::Text(format!("not generated: {other:?}")),
    }
}

/// Whether decoding gave the link values the testkit worked out: the same
/// names, and values the same bit for bit, a NaN's payload included, which
/// a link value keeps (§7.4).
fn same_link(decoded: &BTreeMap<&str, RawValue>, expected: &[(String, Raw)]) -> bool {
    let same = |a: &RawValue, b: &RawValue| match (a, b) {
        (RawValue::Float(a), RawValue::Float(b)) => a.to_bits() == b.to_bits(),
        _ => a == b,
    };
    decoded.len() == expected.len()
        && decoded
            .iter()
            .zip(expected)
            .all(|((name, value), (wanted, raw))| name == wanted && same(value, &link_value(raw)))
}

/// The argument (and list value), constant or entry a decoding error
/// names, as a path: `a3[2]`, `f2[1].r0`.
fn decode_named(error: &CommandDecodeError) -> Option<String> {
    match error {
        CommandDecodeError::Constant { field, .. } => Some(field.clone()),
        CommandDecodeError::Argument {
            argument, problem, ..
        } => Some(argument_path(argument, problem)),
        CommandDecodeError::Decode(DecodeError::Entry { path, .. }) => Some(path.clone()),
        _ => None,
    }
}

/// The argument (and list value) or field (and element, and record field)
/// an encoding error names, as a path: `a3[2]`, `f2[1].r0`; or the link
/// value the family doesn't declare.
fn named(error: &EncodeError) -> Option<String> {
    match error {
        EncodeError::UnknownLink { name, .. } => Some(name.clone()),
        EncodeError::Argument {
            argument, problem, ..
        } => Some(argument_path(argument, problem)),
        EncodeError::Field { field, problem, .. } => Some(element_path(field, problem)),
        _ => None,
    }
}

/// A field, or an element of an array and its record's field: in an
/// array of arrays, each index from the outermost (`f2[1][0].r0`).
fn element_path(field: &str, problem: &FieldProblem) -> String {
    match problem {
        FieldProblem::Element {
            index,
            field: Some(inner),
            ..
        } => format!("{field}[{index}].{inner}"),
        FieldProblem::Element { index, problem, .. } => {
            element_path(&format!("{field}[{index}]"), problem)
        }
        _ => field.to_string(),
    }
}

/// An argument, or one value of a list argument: in a list of lists,
/// each index from the outermost (`a3[1][2]`).
fn argument_path(argument: &str, problem: &ArgumentProblem) -> String {
    match problem {
        ArgumentProblem::Item { index, problem } => {
            argument_path(&format!("{argument}[{index}]"), problem)
        }
        _ => argument.to_string(),
    }
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn meta(metadata: &[(&str, MetaValue<'_>)]) -> Vec<(String, i64)> {
    metadata
        .iter()
        .map(|(name, value)| {
            let value = match value {
                MetaValue::Int(n) => *n,
                other => panic!("not generated: {other:?}"),
            };
            (name.to_string(), value)
        })
        .collect()
}

fn arg(value: &ArgumentValue) -> Arg {
    match value {
        ArgumentValue::Bool(b) => Arg::Bool(*b),
        ArgumentValue::Int(n) => Arg::I64(*n),
        ArgumentValue::Uint(n) => Arg::U64(*n),
        ArgumentValue::Float(x) => Arg::F64(*x),
        ArgumentValue::Text(text) => Arg::Text(text.clone()),
        ArgumentValue::Bytes(bytes) => Arg::Bytes(bytes.clone()),
        ArgumentValue::Time(at) => {
            Arg::Time(i128::from(at.seconds()) * 1_000_000_000 + i128::from(at.nanos()))
        }
        ArgumentValue::List(values) => Arg::List(values.iter().map(arg).collect()),
        other => Arg::Text(format!("not generated: {other:?}")),
    }
}

/// An instant the testkit gives, nanoseconds since 1970-01-01T00:00:00Z,
/// in years 0001 to 9999 as every instant it gives is.
fn timestamp(at: i128) -> Timestamp {
    let seconds = i64::try_from(at.div_euclid(1_000_000_000)).unwrap_or(0);
    let nanos = u32::try_from(at.rem_euclid(1_000_000_000)).unwrap_or(0);
    Timestamp::new(seconds, nanos).unwrap_or(Timestamp::UNIX_EPOCH)
}

fn target(id: &NativeId) -> Target {
    match (id.as_int(), id.as_text()) {
        (Some(n), _) => Target::Int(n),
        (None, Some(text)) => Target::Text(text.to_string()),
        (None, None) => Target::Text(String::new()),
    }
}
