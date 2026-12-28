//! Targets for definitions the testkit generates from a seed in the input.
//! Coverage picks the seeds that reach new code, though one changed bit
//! gives an unrelated case. A later change to a generator changes what a
//! seed makes, so a crash found here is kept as a unit test of its
//! definition and payload, not as an input: the replay test refuses inputs
//! in `fuzz/regressions` for these targets.

use std::collections::BTreeSet;

use mdl::bindings::Bindings;
use mdl::message::{Message, MetaValue, Payload};
use mdl::read::read_bundle_value;
use mdl::route::FamilySets;
use mdl::time::Timestamp;
use mdl::validate::validate;
use mdl_testkit::layout::{self, command};
use mdl_testkit::shape;
use proptest::strategy::{BoxedStrategy, Strategy, ValueTree};
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use serde_json::Value;

use crate::input::Input;
use crate::messages::{check_command_payload, check_decoded, check_error};
use crate::pipeline::{assemble, load};

/// A bundle from `mdl_testkit::shape::bundle()`, IR that reads but needn't
/// validate. Layout: a seed, 32 bytes. The bundle reads, as the testkit
/// says, and goes on as a consumer takes it.
pub fn shapes(data: &[u8]) {
    let mut input = Input::new(data);
    let Some(bundle) = generated(shape::bundle(), input.take(32)) else {
        return;
    };
    let loaded = match read_bundle_value(&bundle) {
        Ok(loaded) => loaded,
        Err(error) => panic!("the testkit's bundle didn't read (a testkit or reader bug): {error}"),
    };
    if let Err(diagnostics) = load(loaded.value) {
        for diagnostic in diagnostics.iter() {
            assert!(!diagnostic.message.is_empty(), "{diagnostic:?}");
        }
    }
}

/// The generators `layouts` chooses among, by name, in the order its kind
/// byte counts them: every testkit generator of telemetry or commands but
/// the damaged ones, whose faults the input's damage stands in for. A new
/// one goes at the end, so every committed seed keeps the generator its
/// kind byte names.
///
/// Each has four seeds in `fuzz/seeds/layouts`, named `<name>-<damage>`,
/// each its index in this list and a 32-byte seed, then damage:
/// - `whole`: the SHA-256 of its name, and no damage;
/// - `cut`: the same seed, and `03`, cutting three bytes off the payload;
/// - `flip`: the SHA-256 of `<name>-flip`, and `00 0100 80`, flipping the
///   top bit of the payload's second byte;
/// - `zeros`: 32 zero bytes, and no damage.
///
/// The seeds of the first twenty were made by earlier recipes.
pub(crate) const LAYOUT_KINDS: [&str; 46] = [
    "telemetry",
    "json_telemetry",
    "commands",
    "json_commands",
    "link_commands",
    "json_link_commands",
    "buffer_telemetry",
    "buffer_commands",
    "grid_telemetry",
    "json_grid_telemetry",
    "grid_commands",
    "json_grid_commands",
    "tail_commands",
    "trailing_telemetry",
    "tail_checksum_commands",
    "trailing_commands",
    "time_telemetry",
    "json_time_telemetry",
    "time_commands",
    "json_time_commands",
    "time_reference_telemetry",
    "json_time_reference_telemetry",
    "identify_telemetry",
    "keys_telemetry",
    "json_keys_telemetry",
    "bytes_keys_telemetry",
    "checksum_order_telemetry",
    "bytes_commands",
    "checksum_order_commands",
    "length_telemetry",
    "length_commands",
    "tail_length_commands",
    "boot_telemetry",
    "json_boot_telemetry",
    "marked_telemetry",
    "json_marked_telemetry",
    "listed_telemetry",
    "json_listed_telemetry",
    "pieced_telemetry",
    "json_pieced_telemetry",
    "pieced_commands",
    "json_pieced_commands",
    "bits_telemetry",
    "bits_commands",
    "json_optional_commands",
    "json_wide_keys_telemetry",
];

/// The generators of boot sets, whose correlation packet's first message
/// `layouts` decodes too.
const BOOT_KINDS: [&str; 2] = ["boot_telemetry", "json_boot_telemetry"];

/// A generator of telemetry layouts and their messages, or of command
/// layouts and their requests.
enum Generator {
    Telemetry(BoxedStrategy<layout::Telemetry>),
    Commands(BoxedStrategy<command::Commands>),
}

/// The testkit's generator of this name, one [`LAYOUT_KINDS`] lists.
fn generator(name: &str) -> Option<Generator> {
    let telemetry = |strategy| Some(Generator::Telemetry(strategy));
    let commands = |strategy| Some(Generator::Commands(strategy));
    match name {
        "telemetry" => telemetry(layout::telemetry()),
        "json_telemetry" => telemetry(layout::json_telemetry()),
        "buffer_telemetry" => telemetry(layout::buffer_telemetry()),
        "grid_telemetry" => telemetry(layout::grid_telemetry()),
        "json_grid_telemetry" => telemetry(layout::json_grid_telemetry()),
        "trailing_telemetry" => telemetry(layout::trailing_telemetry()),
        "time_telemetry" => telemetry(layout::time_telemetry()),
        "json_time_telemetry" => telemetry(layout::json_time_telemetry()),
        "time_reference_telemetry" => telemetry(layout::time_reference_telemetry()),
        "json_time_reference_telemetry" => telemetry(layout::json_time_reference_telemetry()),
        "identify_telemetry" => telemetry(layout::identify_telemetry()),
        "keys_telemetry" => telemetry(layout::keys_telemetry()),
        "json_keys_telemetry" => telemetry(layout::json_keys_telemetry()),
        "bytes_keys_telemetry" => telemetry(layout::bytes_keys_telemetry()),
        "checksum_order_telemetry" => telemetry(layout::checksum_order_telemetry()),
        "length_telemetry" => telemetry(layout::length_telemetry()),
        "boot_telemetry" => telemetry(layout::boot_telemetry()),
        "json_boot_telemetry" => telemetry(layout::json_boot_telemetry()),
        "marked_telemetry" => telemetry(layout::marked_telemetry()),
        "json_marked_telemetry" => telemetry(layout::json_marked_telemetry()),
        "listed_telemetry" => telemetry(layout::listed_telemetry()),
        "json_listed_telemetry" => telemetry(layout::json_listed_telemetry()),
        "pieced_telemetry" => telemetry(layout::pieced_telemetry()),
        "json_pieced_telemetry" => telemetry(layout::json_pieced_telemetry()),
        "bits_telemetry" => telemetry(layout::bits_telemetry()),
        "commands" => commands(command::commands()),
        "json_commands" => commands(command::json_commands()),
        "link_commands" => commands(command::link_commands()),
        "json_link_commands" => commands(command::json_link_commands()),
        "buffer_commands" => commands(command::buffer_commands()),
        "grid_commands" => commands(command::grid_commands()),
        "json_grid_commands" => commands(command::json_grid_commands()),
        "tail_commands" => commands(command::tail_commands()),
        "tail_checksum_commands" => commands(command::tail_checksum_commands()),
        "trailing_commands" => commands(command::trailing_commands()),
        "time_commands" => commands(command::time_commands()),
        "json_time_commands" => commands(command::json_time_commands()),
        "pieced_commands" => commands(command::pieced_commands()),
        "json_pieced_commands" => commands(command::json_pieced_commands()),
        "bytes_commands" => commands(command::bytes_commands()),
        "checksum_order_commands" => commands(command::checksum_order_commands()),
        "length_commands" => commands(command::length_commands()),
        "tail_length_commands" => commands(command::tail_length_commands()),
        "bits_commands" => commands(layout::bits_commands()),
        "json_optional_commands" => commands(command::json_optional_commands()),
        "json_wide_keys_telemetry" => telemetry(layout::json_wide_keys_telemetry()),
        _ => None,
    }
}

/// A valid definition the testkit generates, and its own first payload,
/// damaged as the input says. Layout:
/// - what to generate: a byte, modulo the 46 generators `LAYOUT_KINDS`
///   names: telemetry and commands, binary and JSON, of every kind the
///   testkit's oracles make (link values, buffers, arrays of arrays,
///   names and entries after what runs to the end, packet lengths, times,
///   boot time, identify keys of every shape and sets of values, bytes
///   keys and constants, checksums in their own byte order, fields with
///   an `invalid_when`, composites with an `invalid`, piecewise
///   conversions and inverses, bits numbered from either end of a byte
///   and aligns, optional fields of JSON command packets, pointer keys
///   naming integers past 2^53);
/// - a seed, 32 bytes;
/// - the damage, as `damaged` reads it.
///
/// With no damage, the payload is the valid message, so every seed decodes
/// a whole one. Telemetry is decoded with the first message's metadata and
/// ground time, and what decodes passes `check_decoded`; for a boot
/// generator, the correlation packet's first message too, with the same
/// damage, which no other message reaches (it comes last). A command
/// payload is decoded by the generated set with its request's metadata,
/// and passes `check_command_payload`.
pub fn layouts(data: &[u8]) {
    let mut input = Input::new(data);
    let kind = LAYOUT_KINDS[input.choose(LAYOUT_KINDS.len())];
    let seed = input.take(32);
    match generator(kind) {
        Some(Generator::Telemetry(strategy)) => {
            let Some(case) = generated(strategy, seed) else {
                return;
            };
            let damage = input.rest();
            if let Some(first) = case.messages.first() {
                telemetry(&case, first, Input::new(damage));
            }
            let correlated = case
                .messages
                .iter()
                .find(|message| message.packet == layout::CORRELATION_PACKET);
            if let (true, Some(message)) = (BOOT_KINDS.contains(&kind), correlated) {
                telemetry(&case, message, Input::new(damage));
            }
        }
        Some(Generator::Commands(strategy)) => {
            if let Some(case) = generated(strategy, seed) {
                commands(&case, input);
            }
        }
        // Every name LAYOUT_KINDS lists has its generator (a unit test
        // below says so).
        None => {}
    }
}

/// A payload damaged as the input says: a cut, a byte, the bytes taken
/// off its end, modulo its length and one; an offset, two bytes,
/// little-endian, modulo the length left and one; then the rest of the
/// input, XORed in from the offset and running on past the end. All zeros
/// leave it as it was.
fn damaged(payload: &[u8], mut input: Input<'_>) -> Vec<u8> {
    let cut = usize::from(input.byte()) % (payload.len() + 1);
    let mut bytes = payload[..payload.len() - cut].to_vec();
    let offset = usize::from(input.u16()) % (bytes.len() + 1);
    for (index, byte) in input.rest().iter().enumerate() {
        match bytes.get_mut(offset + index) {
            Some(at) => *at ^= byte,
            None => bytes.push(*byte),
        }
    }
    bytes
}

/// A message of the case decoded, damaged as the input says.
fn telemetry(case: &layout::Telemetry, first: &layout::Message, damage: Input<'_>) {
    let payload = damaged(&first.payload, damage);
    let payload = payload.as_slice();
    let sets = family_sets(&case.bundle, &case.family);
    let bindings = binding(case);
    let metadata: Vec<(&str, MetaValue<'_>)> = first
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
        .collect();
    let Ok(received) = i64::try_from(first.received) else {
        return;
    };
    let payload = match first.encoding {
        layout::Encoding::Json => Payload::Json(payload),
        layout::Encoding::Binary => Payload::Binary(payload),
    };
    let message =
        Message::new(payload, Timestamp::from_unix_nanos(received)).with_metadata(&metadata);
    let first_time = sets.decode(&message, &bindings);
    let second_time = sets.decode(&message, &bindings);
    assert_eq!(
        format!("{first_time:?}"),
        format!("{second_time:?}"),
        "the same message decoded twice"
    );
    match first_time {
        Ok(decoded) => check_decoded(&decoded, &params(&case.bundle)),
        Err(error) => check_error(error.code(), &error),
    }
}

fn commands(case: &command::Commands, damage: Input<'_>) {
    let Some(first) = case.requests.first() else {
        return;
    };
    let sets = family_sets(&case.bundle, &case.family);
    let json = case.bundle["families"][0]["encoding"] == "json";
    let metadata: Vec<(&str, MetaValue<'_>)> = first
        .metadata
        .iter()
        .map(|(name, n)| (name.as_str(), MetaValue::Int(*n)))
        .collect();
    let payload = damaged(&first.payload, damage);
    let payload = if json {
        Payload::Json(&payload)
    } else {
        Payload::Binary(&payload)
    };
    let message = Message::new(payload, Timestamp::from_unix_nanos(0)).with_metadata(&metadata);
    check_command_payload(&sets, &case.set, json, &message);
}

/// The case `strategy` makes from a seed: the first 32 bytes given, zeros
/// past them.
fn generated<S: Strategy>(strategy: S, seed: &[u8]) -> Option<S::Value> {
    let mut bytes = [0; 32];
    bytes[..seed.len().min(32)].copy_from_slice(&seed[..seed.len().min(32)]);
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &bytes);
    // `PROPTEST_MAX_LOCAL_REJECTS` would change what a filtered strategy
    // makes; pinned, the case depends on the seed alone.
    let config = Config {
        max_local_rejects: 65_536,
        ..Config::default()
    };
    let mut runner = TestRunner::new_with_rng(config, rng);
    strategy
        .new_tree(&mut runner)
        .ok()
        .map(|tree| tree.current())
}

/// A generated bundle's family, assembled; the testkit's layouts are
/// valid.
pub(crate) fn family_sets(bundle: &Value, family: &str) -> FamilySets {
    let read = match read_bundle_value(bundle) {
        Ok(loaded) => loaded.value,
        Err(error) => panic!("the testkit's layout didn't read (a testkit or reader bug): {error}"),
    };
    let valid = match validate(read) {
        Ok(valid) => valid,
        Err(diagnostics) => {
            panic!("the testkit's layout isn't valid (a testkit or validator bug): {diagnostics:?}")
        }
    };
    match assemble(&valid)
        .into_iter()
        .find(|(name, _)| name == family)
    {
        Some((_, sets)) => sets,
        None => panic!("the testkit's family {family} wasn't assembled"),
    }
}

/// The binding the testkit's case names: its native id to an asset of its
/// set.
fn binding(case: &layout::Telemetry) -> Bindings {
    let native_id = match case.native_id.parse::<i64>() {
        Ok(n) => n.to_string(),
        Err(_) => format!("\"{}\"", case.native_id),
    };
    let text = format!(
        "mdl_version = \"2.0\"\n\n[[binding]]\nfamily = \"{}\"\nnative_id = {native_id}\n\
         asset = \"ASSET\"\nset = \"{}\"\neffective_from = \"1980-01-06T00:00:00Z\"\n",
        case.family, case.set
    );
    match Bindings::from_toml(&text) {
        Ok(bindings) => bindings,
        Err(error) => panic!("the testkit's binding didn't read: {error}: {text}"),
    }
}

/// A generated bundle's catalog params.
fn params(bundle: &Value) -> BTreeSet<String> {
    bundle["catalog"]["params"]
        .as_object()
        .map(|params| params.keys().cloned().collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use mdl_testkit::layout::CORRELATION_PACKET;

    use super::{BOOT_KINDS, Generator, LAYOUT_KINDS, damaged, generated, generator};
    use crate::input::Input;

    /// Every generator `layouts` names exists; each has its four seeds
    /// (`<generator>-cut`, `-flip`, `-whole` and `-zeros`), whose kind byte
    /// names it, so no seed fuzzes another generator than its name says;
    /// and its `whole` seed generates a case, in the encoding its name
    /// says, a boot generator's with a correlation packet's message to
    /// decode.
    #[test]
    fn every_layouts_seed_names_its_generator() {
        let seeds = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/seeds/layouts");
        let mut named = 0;
        for entry in fs::read_dir(&seeds).unwrap() {
            let path = entry.unwrap().path();
            let file = path.file_name().unwrap().to_string_lossy().to_string();
            let Some((name, damage)) = file.rsplit_once('-') else {
                panic!("{file}: not named <generator>-<damage>");
            };
            assert!(
                ["cut", "flip", "whole", "zeros"].contains(&damage),
                "{file}: no damage of that name"
            );
            let bytes = fs::read(&path).unwrap();
            let Some(&kind) = bytes.first() else {
                panic!("{file} is empty");
            };
            // Below the count, so appending a generator keeps its meaning.
            assert!(
                usize::from(kind) < LAYOUT_KINDS.len(),
                "{file}'s kind byte {kind} is past the generators"
            );
            assert_eq!(
                LAYOUT_KINDS[usize::from(kind)],
                name,
                "{file}'s kind byte names another generator"
            );
            named += 1;
        }
        assert_eq!(
            named,
            4 * LAYOUT_KINDS.len(),
            "a generator without its four seeds"
        );
        for name in LAYOUT_KINDS {
            let whole = fs::read(seeds.join(format!("{name}-whole"))).unwrap();
            let made = match generator(name) {
                Some(Generator::Telemetry(strategy)) => generated(strategy, &whole[1..])
                    .filter(|case| {
                        !BOOT_KINDS.contains(&name)
                            || case
                                .messages
                                .iter()
                                .any(|message| message.packet == CORRELATION_PACKET)
                    })
                    .map(|case| case.bundle),
                Some(Generator::Commands(strategy)) => {
                    generated(strategy, &whole[1..]).map(|case| case.bundle)
                }
                None => panic!("no generator named {name}"),
            };
            let Some(bundle) = made else {
                panic!("{name}'s whole seed generates no case, or no boot case");
            };
            let encoding = if name.starts_with("json_") {
                "json"
            } else {
                "binary"
            };
            assert_eq!(
                bundle["families"][0]["encoding"], encoding,
                "{name} generates another encoding than its name says"
            );
        }
    }

    #[test]
    fn no_damage_leaves_the_payload_as_it_was() {
        assert_eq!(damaged(b"abcd", Input::new(&[])), b"abcd");
        assert_eq!(damaged(b"abcd", Input::new(&[0; 6])), b"abcd");
    }

    #[test]
    fn damage_cuts_then_xors_from_the_offset_past_the_end() {
        // Cut one byte ("abc"), start at 2, flip 'c' to 'b', then add 'z'.
        assert_eq!(
            damaged(b"abcd", Input::new(&[1, 2, 0, 0x01, b'z'])),
            b"abbz"
        );
    }
}
