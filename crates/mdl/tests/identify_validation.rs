//! Sets whose packets' identify keys aren't kept nested
//! (`mdl_testkit::layout`'s `*_validation` generators), binary and JSON:
//! validation refuses each packet some message can match alike with an
//! earlier one, neither more specific (`spec/decoding.md` §4), as
//! `ambiguous_identify` at its `identify`, naming the first three of those
//! earlier packets, and nothing else; a set whose packets nest validates.
//! Which packets clash is the testkit's own reading of §4, apart from
//! validation's.

use mdl::diagnostics::Code;
use mdl::read::read_bundle_value;
use mdl::validate::validate;
use mdl_testkit::layout::{
    Validation, identify_validation, json_keys_validation, json_wide_keys_validation,
    keys_validation,
};
use proptest::prelude::*;

proptest! {
    /// Sets over a byte-wide `id` and `sub`, each key one value, values
    /// listed, every value but one or a range.
    #[test]
    fn packets_whose_identify_sets_clash_are_refused(case in identify_validation()) {
        as_the_testkit_says(&case)?;
    }

    /// Keys of every shape a binary family has: signed in each form, odd
    /// sizes, the other byte order, bytes, and metadata integers and text.
    #[test]
    fn packets_whose_keys_of_every_shape_clash_are_refused(case in keys_validation()) {
        as_the_testkit_says(&case)?;
    }

    /// JSON Pointer keys, compared exactly, beside a metadata key.
    #[test]
    fn json_packets_whose_pointer_keys_clash_are_refused(case in json_keys_validation()) {
        as_the_testkit_says(&case)?;
    }

    /// JSON Pointer keys naming integers past ±(2^53 − 1), each typed as
    /// one (IR 2.7), which compare as integers between packets.
    #[test]
    fn json_packets_whose_wide_pointer_keys_clash_are_refused(
        case in json_wide_keys_validation()
    ) {
        as_the_testkit_says(&case)?;
    }
}

/// Validation gives exactly one `ambiguous_identify` for each packet that
/// clashes with an earlier one, at its `identify`, its message naming the
/// first three of them (and how many more), and no other diagnostic.
fn as_the_testkit_says(case: &Validation) -> Result<(), TestCaseError> {
    let bundle = read_bundle_value(&case.bundle)
        .map_err(|error| TestCaseError::fail(format!("read: {error}\n{:#}", case.bundle)))?
        .value;
    let found: Vec<(Code, String, String)> = match validate(bundle) {
        Ok(_) => Vec::new(),
        Err(diagnostics) => diagnostics
            .iter()
            .map(|d| (d.code, d.path.clone(), d.message.clone()))
            .collect(),
    };
    let expected: Vec<(String, String)> = case
        .conflicts
        .iter()
        .enumerate()
        .filter(|(_, earlier)| !earlier.is_empty())
        .map(|(later, earlier)| {
            let names: Vec<&str> = earlier
                .iter()
                .take(3)
                .map(|k| case.packets[*k].as_str())
                .collect();
            let more = match earlier.len() {
                4 => " and 1 other".to_string(),
                n if n > 4 => format!(" and {} others", n - 3),
                _ => String::new(),
            };
            let named = format!(
                "packet {} can match the same message as {}{more},",
                case.packets[later],
                names.join(", ")
            );
            (format!("/sets/0/packets/{later}/identify"), named)
        })
        .collect();
    let paths: Vec<(Code, &str)> = found
        .iter()
        .map(|(code, path, _)| (*code, path.as_str()))
        .collect();
    let wanted: Vec<(Code, &str)> = expected
        .iter()
        .map(|(path, _)| (Code::AmbiguousIdentify, path.as_str()))
        .collect();
    prop_assert_eq!(&paths, &wanted, "{:?}\n{:#}", found, case.bundle);
    for ((_, _, message), (_, named)) in found.iter().zip(&expected) {
        prop_assert!(
            message.starts_with(named.as_str()),
            "{message}\nwanted {named}"
        );
    }
    Ok(())
}
