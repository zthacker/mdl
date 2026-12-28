//! Writes the generated conformance cases under `conformance/`, or under
//! the directory given: decoding cases in `decoding/oracle/`, encoding
//! cases in `encoding/oracle/`, command decoding cases in
//! `decoding_commands/oracle/` and telemetry encoding cases in
//! `encoding_telemetry/oracle/` (`spec/conformance.md` §2.3, §3.2, §4,
//! §6.2), the command decoding cases from the encoding cases' layouts and
//! the telemetry encoding cases from the undamaged decoding ones. Each is
//! a fixed sample of the oracle's layouts, each from a seed of its own, so
//! running it again with the same testkit and proptest writes the same
//! files. The files are a snapshot: regenerate them on purpose, and review
//! the diff. `just conformance` runs it, as
//! `cargo run -p mdl-testkit --bin conformance [dir]`.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use mdl_testkit::conformance::{
    case_file, command_decoding_case_file, encoding_case_file, telemetry_encoding_case_file,
};
use mdl_testkit::layout::command::{self, Commands};
use mdl_testkit::layout::{self, Telemetry};
use proptest::strategy::{BoxedStrategy, Strategy, ValueTree};
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use serde_json::Value;

/// A kind of file: its name, the generator, how many layouts, and what its
/// files hold.
struct Kind<T> {
    name: &'static str,
    strategy: BoxedStrategy<T>,
    count: usize,
    holds: &'static str,
}

fn decoding_kinds() -> Vec<Kind<Telemetry>> {
    vec![
        Kind {
            name: "binary",
            strategy: layout::telemetry(),
            count: 24,
            holds: "a binary layout as layout::telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-damaged",
            strategy: layout::damaged(),
            count: 24,
            holds: "a binary layout as layout::damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "json",
            strategy: layout::json_telemetry(),
            count: 12,
            holds: "a JSON layout as layout::json_telemetry() makes it, and its messages",
        },
        Kind {
            name: "json-damaged",
            strategy: layout::json_damaged(),
            count: 12,
            holds: "a JSON layout as layout::json_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "binary-boot",
            strategy: layout::boot_telemetry(),
            count: 12,
            holds: "a binary layout with boot time and a correlation packet, as layout::boot_telemetry() makes it, and its messages",
        },
        Kind {
            name: "json-boot",
            strategy: layout::json_boot_telemetry(),
            count: 8,
            holds: "a JSON layout with boot time and a correlation packet, as layout::json_boot_telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-buffers",
            strategy: layout::buffer_telemetry(),
            count: 24,
            holds: "a binary layout whose buffers hold size tags or terminators, as layout::buffer_telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-buffers-damaged",
            strategy: layout::buffer_damaged(),
            count: 24,
            holds: "a binary layout whose buffers hold size tags or terminators, as layout::buffer_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "binary-grids",
            strategy: layout::grid_telemetry(),
            count: 24,
            holds: "a binary layout whose arrays may have more than one dimension, as layout::grid_telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-grids-damaged",
            strategy: layout::grid_damaged(),
            count: 24,
            holds: "a binary layout whose arrays may have more than one dimension, as layout::grid_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "json-grids",
            strategy: layout::json_grid_telemetry(),
            count: 12,
            holds: "a JSON layout whose arrays may have more than one dimension, as layout::json_grid_telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-trailing",
            strategy: layout::trailing_telemetry(),
            count: 24,
            holds: "a binary layout whose entry that runs to the end has entries after it, as layout::trailing_telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-trailing-damaged",
            strategy: layout::trailing_damaged(),
            count: 24,
            holds: "a binary layout whose entry that runs to the end has entries after it, as layout::trailing_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "binary-length",
            strategy: layout::length_telemetry(),
            count: 12,
            holds: "a binary layout whose packets hold their own length in a field, as layout::length_telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-length-damaged",
            strategy: layout::length_damaged(),
            count: 12,
            holds: "a binary layout whose packets hold their own length in a field, as layout::length_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "binary-times",
            strategy: layout::time_telemetry(),
            count: 24,
            holds: "a binary layout whose fields and elements may hold times, counts from an epoch or RFC 3339 text, as layout::time_telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-times-damaged",
            strategy: layout::time_damaged(),
            count: 24,
            holds: "a binary layout whose fields and elements may hold times, counts from an epoch or RFC 3339 text, as layout::time_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "json-times",
            strategy: layout::json_time_telemetry(),
            count: 12,
            holds: "a JSON layout whose fields and elements may hold times, numbers counting from an epoch or RFC 3339 text, as layout::json_time_telemetry() makes it, and its messages",
        },
        Kind {
            name: "json-times-damaged",
            strategy: layout::json_time_damaged(),
            count: 12,
            holds: "a JSON layout whose fields and elements may hold times, numbers counting from an epoch or RFC 3339 text, as layout::json_time_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "binary-time-references",
            strategy: layout::time_reference_telemetry(),
            count: 24,
            holds: "a binary layout whose fields may hold times, the selectors, count fields, length fields and id that conditions, counts, lengths and identification read raw among them, as layout::time_reference_telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-time-references-damaged",
            strategy: layout::time_reference_damaged(),
            count: 24,
            holds: "a binary layout whose fields may hold times, the selectors, count fields, length fields and id that conditions, counts, lengths and identification read raw among them, as layout::time_reference_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "json-time-references",
            strategy: layout::json_time_reference_telemetry(),
            count: 12,
            holds: "a JSON layout whose fields may hold times, the selectors that conditions read raw among them, as layout::json_time_reference_telemetry() makes it, and its messages",
        },
        Kind {
            name: "json-time-references-damaged",
            strategy: layout::json_time_reference_damaged(),
            count: 12,
            holds: "a JSON layout whose fields may hold times, the selectors that conditions read raw among them, as layout::json_time_reference_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "binary-identify-sets",
            strategy: layout::identify_telemetry(),
            count: 24,
            holds: "a binary layout of packets told apart by identify keys that match sets of values, nested so the most specific packet a message matches wins, as layout::identify_telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-identify-sets-damaged",
            strategy: layout::identify_damaged(),
            count: 24,
            holds: "a binary layout of packets told apart by identify keys that match sets of values, as layout::identify_damaged() makes it, and its messages, some holding values no packet matches and some too short to read a key",
        },
        Kind {
            name: "binary-identify-keys",
            strategy: layout::keys_telemetry(),
            count: 24,
            holds: "a binary layout of packets told apart by identify keys on the id, a signed, odd-sized or other-order header field and metadata, as layout::keys_telemetry() makes it, and its messages, some leaving metadata out or giving an integer as text",
        },
        Kind {
            name: "binary-identify-keys-damaged",
            strategy: layout::keys_damaged(),
            count: 24,
            holds: "a binary layout of packets told apart by identify keys on the id, a signed, odd-sized or other-order header field and metadata, as layout::keys_damaged() makes it, and its messages, some holding values or leaving out metadata so that no packet matches",
        },
        Kind {
            name: "binary-bytes-keys",
            strategy: layout::bytes_keys_telemetry(),
            count: 24,
            holds: "a binary layout of packets told apart by a bytes identify key of 1 to 16 bytes after the id, beside the id and metadata, as layout::bytes_keys_telemetry() makes it, and its messages, holding bytes a set names or bytes none does",
        },
        Kind {
            name: "binary-bytes-keys-damaged",
            strategy: layout::bytes_keys_damaged(),
            count: 24,
            holds: "a binary layout of packets told apart by a bytes identify key of 1 to 16 bytes after the id, beside the id and metadata, as layout::bytes_keys_damaged() makes it, and its messages, some holding bytes or leaving out metadata so that no packet matches",
        },
        Kind {
            name: "binary-checksum-orders",
            strategy: layout::checksum_order_telemetry(),
            count: 24,
            holds: "a binary layout whose CRCs and sums wider than a byte are stored, three times in four, in the other byte order than their family's, which they name, as layout::checksum_order_telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-checksum-orders-damaged",
            strategy: layout::checksum_order_damaged(),
            count: 24,
            holds: "a binary layout whose CRCs and sums wider than a byte are stored, three times in four, in the other byte order than their family's, which they name, as layout::checksum_order_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "json-identify-keys",
            strategy: layout::json_keys_telemetry(),
            count: 24,
            holds: "a JSON layout of packets told apart by identify keys at pointers through members, an array's element and escaped names, compared exactly, and on metadata, compared by value, as layout::json_keys_telemetry() makes it, and its messages, some holding nothing a key reads there",
        },
        Kind {
            name: "json-identify-keys-damaged",
            strategy: layout::json_keys_damaged(),
            count: 24,
            holds: "a JSON layout of packets told apart by identify keys at pointers through members, an array's element and escaped names, compared exactly, and on metadata, compared by value, as layout::json_keys_damaged() makes it, and its messages, some holding values or nothing a key reads so that no packet matches",
        },
        Kind {
            name: "binary-marked",
            strategy: layout::marked_telemetry(),
            count: 24,
            holds: "a binary layout whose fields, count fields and length fields may have an invalid_when on a flag before or after them, a shared selector or flag, or their own raw value, in packets, structs and the records of arrays, as layout::marked_telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-marked-damaged",
            strategy: layout::marked_damaged(),
            count: 24,
            holds: "a binary layout whose fields, count fields and length fields may have an invalid_when on a flag before or after them, a shared selector or flag, or their own raw value, in packets, structs and the records of arrays, as layout::marked_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "json-marked",
            strategy: layout::json_marked_telemetry(),
            count: 12,
            holds: "a JSON layout whose fields may have an invalid_when on a flag before or after them, a shared selector or flag, or their own raw value, optional and conditional fields among them, as layout::json_marked_telemetry() makes it, and its messages",
        },
        Kind {
            name: "json-marked-damaged",
            strategy: layout::json_marked_damaged(),
            count: 12,
            holds: "a JSON layout whose fields may have an invalid_when on a flag before or after them, a shared selector or flag, or their own raw value, optional and conditional fields among them, as layout::json_marked_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "binary-listed",
            strategy: layout::listed_telemetry(),
            count: 24,
            holds: "a binary layout whose composites may have an invalid, lists of raw member values that together mean no reading, over members in fields, structs, arrays and records, some messages holding a list whole or nearly, as layout::listed_telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-listed-damaged",
            strategy: layout::listed_damaged(),
            count: 24,
            holds: "a binary layout whose composites may have an invalid, lists of raw member values that together mean no reading, over members in fields, structs, arrays and records, some messages holding a list whole or nearly, as layout::listed_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "json-listed",
            strategy: layout::json_listed_telemetry(),
            count: 12,
            holds: "a JSON layout whose composites may have an invalid, lists of raw member values that together mean no reading, over members in fields, structs, arrays and records, some messages holding a list whole or nearly, as layout::json_listed_telemetry() makes it, and its messages",
        },
        Kind {
            name: "json-listed-damaged",
            strategy: layout::json_listed_damaged(),
            count: 12,
            holds: "a JSON layout whose composites may have an invalid, lists of raw member values that together mean no reading, over members in fields, structs, arrays and records, some messages holding a list whole or nearly, as layout::json_listed_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "binary-pieced",
            strategy: layout::pieced_telemetry(),
            count: 24,
            holds: "a binary layout whose number fields, elements and composites' members may have a piecewise conversion, with every kind of end, gaps and segments of one value, many messages holding raw values at the ends and right beside them, as layout::pieced_telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-pieced-damaged",
            strategy: layout::pieced_damaged(),
            count: 24,
            holds: "a binary layout whose number fields, elements and composites' members may have a piecewise conversion, with every kind of end, gaps and segments of one value, many messages holding raw values at the ends and right beside them, as layout::pieced_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "json-pieced",
            strategy: layout::json_pieced_telemetry(),
            count: 12,
            holds: "a JSON layout whose number fields, elements and composites' members may have a piecewise conversion, with every kind of end, gaps and segments of one value, many messages holding raw values at the ends and right beside them, as layout::json_pieced_telemetry() makes it, and its messages",
        },
        Kind {
            name: "json-pieced-damaged",
            strategy: layout::json_pieced_damaged(),
            count: 12,
            holds: "a JSON layout whose number fields, elements and composites' members may have a piecewise conversion, with every kind of end, gaps and segments of one value, many messages holding raw values at the ends and right beside them, as layout::json_pieced_damaged() makes it, and its messages, faults planted in most of them",
        },
        Kind {
            name: "binary-bits",
            strategy: layout::bits_telemetry(),
            count: 24,
            holds: "a binary layout that numbers bits from either end of a byte, fields of every width coming and going by the bits of a presence field, with aligns, in packets, structs and the records of arrays, as layout::bits_telemetry() makes it, and its messages",
        },
        Kind {
            name: "binary-bits-damaged",
            strategy: layout::bits_damaged(),
            count: 24,
            holds: "a binary layout that numbers bits from either end of a byte, fields of every width coming and going by the bits of a presence field, with aligns, in packets, structs and the records of arrays, as layout::bits_damaged() makes it, and its messages, some cut short",
        },
        Kind {
            name: "json-wide-keys",
            strategy: layout::json_wide_keys_telemetry(),
            count: 24,
            holds: "a JSON layout of packets told apart by identify keys at pointers that name integers past 2^53 too, each typed as one, as a key's value, listed, beside the text of its digits, and left out, as layout::json_wide_keys_telemetry() makes it, and its messages, which hold those integers in exact digits, some holding one as a double or nothing a key reads there",
        },
        Kind {
            name: "json-wide-keys-damaged",
            strategy: layout::json_wide_keys_damaged(),
            count: 24,
            holds: "a JSON layout of packets told apart by identify keys at pointers that name integers past 2^53 too, each typed as one, as layout::json_wide_keys_damaged() makes it, and its messages, some holding a wide integer's digits as a string, the integer as a double, or other values or nothing a key reads so that no packet matches",
        },
    ]
}

/// The decoding kinds whose messages aren't damaged, from the same seeds,
/// so the same layouts.
fn telemetry_kinds() -> Vec<Kind<Telemetry>> {
    decoding_kinds()
        .into_iter()
        .filter(|kind| !kind.name.ends_with("-damaged"))
        .collect()
}

fn encoding_kinds() -> Vec<Kind<Commands>> {
    vec![
        Kind {
            name: "commands",
            strategy: command::commands(),
            count: 24,
            holds: "a binary command layout as layout::command::commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "json-commands",
            strategy: command::json_commands(),
            count: 12,
            holds: "a JSON command layout as layout::command::json_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "link-commands",
            strategy: command::link_commands(),
            count: 12,
            holds: "a binary command layout with link values as layout::command::link_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "buffer-commands",
            strategy: command::buffer_commands(),
            count: 24,
            holds: "a binary command layout whose buffers hold size tags or terminators, as layout::command::buffer_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "json-link-commands",
            strategy: command::json_link_commands(),
            count: 8,
            holds: "a JSON command layout with link values as layout::command::json_link_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "grid-commands",
            strategy: command::grid_commands(),
            count: 24,
            holds: "a binary command layout whose arrays hold arrays, as layout::command::grid_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "json-grid-commands",
            strategy: command::json_grid_commands(),
            count: 12,
            holds: "a JSON command layout whose arrays hold arrays, as layout::command::json_grid_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "tail-commands",
            strategy: command::tail_commands(),
            count: 16,
            holds: "a binary command layout whose packets are told apart only by a name that runs to the end, as layout::command::tail_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "tail-checksum-commands",
            strategy: command::tail_checksum_commands(),
            count: 16,
            holds: "a binary command layout whose packets are told apart only by a name before the checksum that ends them, as layout::command::tail_checksum_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "trailing-commands",
            strategy: command::trailing_commands(),
            count: 24,
            holds: "a binary command layout whose entry that runs to the end has entries after it, as layout::command::trailing_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "length-commands",
            strategy: command::length_commands(),
            count: 24,
            holds: "a binary command layout whose packets have a length, exact, at least or in a field, as layout::command::length_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "time-commands",
            strategy: command::time_commands(),
            count: 24,
            holds: "a binary command layout some of whose arguments are times, counted from an epoch or written as RFC 3339 text, as layout::command::time_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "json-time-commands",
            strategy: command::json_time_commands(),
            count: 12,
            holds: "a JSON command layout some of whose arguments are times, counted from an epoch or written as RFC 3339 text, as layout::command::json_time_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "tail-length-commands",
            strategy: command::tail_length_commands(),
            count: 16,
            holds: "a binary command layout whose packets are told apart only by a name that runs to the end of the length a field gives, as layout::command::tail_length_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "bytes-commands",
            strategy: command::bytes_commands(),
            count: 24,
            holds: "a binary command layout keyed by bytes, which string constants writing other bytes there share, with bytes constants at the top level and in records, as layout::command::bytes_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "checksum-order-commands",
            strategy: command::checksum_order_commands(),
            count: 24,
            holds: "a binary command layout whose CRCs and sums wider than a byte are stored, three times in four, in the other byte order than their family's, which they name, as layout::command::checksum_order_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "pieced-commands",
            strategy: command::pieced_commands(),
            count: 24,
            holds: "a binary command layout some of whose number arguments go through a piecewise conversion, a piecewise inverse or both, their values where segments meet and right beside there, and between, as layout::command::pieced_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "json-pieced-commands",
            strategy: command::json_pieced_commands(),
            count: 12,
            holds: "a JSON command layout some of whose number arguments go through a piecewise conversion, a piecewise inverse or both, their values where segments meet and right beside there, and between, as layout::command::json_pieced_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "bits-commands",
            strategy: layout::bits_commands(),
            count: 24,
            holds: "a binary command layout that numbers bits from either end of a byte, with constants, arguments, counts and the target of any width, and aligns, at the top level and in records, as layout::bits_commands() makes it, its requests and its refused requests",
        },
        Kind {
            name: "json-optional-commands",
            strategy: command::json_optional_commands(),
            count: 16,
            holds: "a JSON command layout most of whose fields that hold an argument are optional, with defaults in the catalog and in the packet, as layout::command::json_optional_commands() makes it, its requests, which leave those arguments out, give them and give their defaults, and its refused requests",
        },
    ]
}

fn main() -> Result<(), Box<dyn Error>> {
    let root = std::env::args()
        .nth(1)
        .map_or_else(|| PathBuf::from("conformance"), PathBuf::from);
    let decoding = write_suite(
        &root.join("decoding/oracle"),
        &decoding_kinds(),
        case_file,
        "the result or error the oracle works out forward from decoding.md, in code separate from \
         MDL's decoder; spec/conformance.md section 2.3 says what that does and doesn't check.",
    )?;
    let encoding = write_suite(
        &root.join("encoding/oracle"),
        &encoding_kinds(),
        encoding_case_file,
        "the command or error the oracle works out forward from encoding.md, in code separate from \
         MDL's encoder; spec/conformance.md section 3.2 says what that does and doesn't check.",
    )?;
    // The encoding cases' layouts, from the same seeds: each request's
    // payload decodes back to what it encoded.
    let commands = write_suite(
        &root.join("decoding_commands/oracle"),
        &encoding_kinds(),
        command_decoding_case_file,
        "the command or error the oracle works out forward from encoding.md for each payload, in \
         code separate from MDL's decoder; spec/conformance.md section 4 says what that does and \
         doesn't check.",
    )?;
    // The decoding cases' undamaged layouts, from the same seeds: each
    // message's record with the packet encoding it gives.
    let telemetry = write_suite(
        &root.join("encoding_telemetry/oracle"),
        &telemetry_kinds(),
        telemetry_encoding_case_file,
        "the packet or error the oracle works out encoding its record gives, from encoding.md, in \
         code separate from MDL's encoder; spec/conformance.md section 6.2 says what that does and \
         doesn't check.",
    )?;
    println!(
        "wrote {decoding} decoding cases, {encoding} encoding cases, {commands} command \
         decoding cases and {telemetry} telemetry encoding cases under {}",
        root.display()
    );
    Ok(())
}

/// Writes one suite's files into `dir`, each layout's from its own seed,
/// and returns how many cases they hold.
fn write_suite<T: std::fmt::Debug>(
    dir: &Path,
    kinds: &[Kind<T>],
    file: fn(&T, &str, &str) -> Value,
    each_with: &str,
) -> Result<usize, Box<dyn Error>> {
    fs::create_dir_all(dir)?;
    remove_written(dir, kinds)?;
    let mut cases = 0;
    for kind in kinds {
        for index in 0..kind.count {
            let mut runner = TestRunner::new_with_rng(
                Config::default(),
                TestRng::from_seed(RngAlgorithm::ChaCha, &seed(kind.name, index)),
            );
            let generated = kind
                .strategy
                .new_tree(&mut runner)
                .map_err(|reason| format!("{} {index}: {reason}", kind.name))?
                .current();
            let origin = format!("{} seed {index}", kind.name);
            let about = format!(
                "Generated by the testkit's oracle (crates/mdl-testkit, {origin}): {}, each with \
                 {each_with}",
                kind.holds
            );
            let written = file(&generated, &about, &origin);
            let count = written["cases"].as_array().map_or(0, Vec::len);
            // A file needs a case (spec/conformance.md): a layout whose
            // messages give none has no file.
            if count == 0 {
                continue;
            }
            cases += count;
            let path = dir.join(format!("{}-{index:02}.json", kind.name));
            fs::write(&path, serde_json::to_string_pretty(&written)? + "\n")?;
        }
    }
    Ok(cases)
}

/// A layout's seed: its kind's name, then its index.
fn seed(kind: &str, index: usize) -> [u8; 32] {
    let mut seed = [0; 32];
    let name = kind.as_bytes();
    let length = name.len().min(24);
    seed[..length].copy_from_slice(&name[..length]);
    seed[24..].copy_from_slice(&(index as u64).to_le_bytes());
    seed
}

/// Removes the files an earlier run wrote, so a smaller sample leaves none
/// behind: only names of the kinds' own pattern, `<kind>-<nn>.json`.
fn remove_written<T>(dir: &Path, kinds: &[Kind<T>]) -> Result<(), Box<dyn Error>> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let written = kinds.iter().any(|kind| {
            name.strip_prefix(kind.name)
                .and_then(|rest| rest.strip_prefix('-'))
                .and_then(|rest| rest.strip_suffix(".json"))
                .is_some_and(|number| {
                    number.len() == 2 && number.bytes().all(|b| b.is_ascii_digit())
                })
        });
        if written {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}
