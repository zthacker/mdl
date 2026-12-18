//! `include/mdl.h` against the library, from C: `tests/header.c` is built
//! with the system's C compiler, every warning an error, linked with the
//! static library this crate builds, and run on a store.

#![cfg(all(unix, not(miri)))]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use mdl::artifact::build;
use mdl::read::read_bundle_value;
use mdl::store;
use mdl::validate::validate;
use serde_json::json;

/// The system libraries Rust's standard library and MDL's dependencies
/// need of a C program that links the static library
/// (`cargo rustc -- --print native-static-libs` lists them).
#[cfg(target_os = "macos")]
const SYSTEM_LIBRARIES: &[&str] = &["-framework", "CoreFoundation", "-liconv"];
#[cfg(not(target_os = "macos"))]
const SYSTEM_LIBRARIES: &[&str] = &["-lpthread", "-ldl", "-lm"];

/// The static library, built as a C program's build would build it:
/// where it is comes from cargo's own account of what it wrote.
fn library(crate_dir: &Path) -> PathBuf {
    let built = Command::new(env!("CARGO"))
        .args(["build", "--lib", "--locked", "--message-format=json"])
        .current_dir(crate_dir)
        .output()
        .unwrap_or_else(|e| panic!("cargo doesn't run: {e}"));
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    String::from_utf8_lossy(&built.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|message| message["reason"] == "compiler-artifact")
        .filter(|message| message["target"]["name"] == "mdl_c")
        .flat_map(|message| message["filenames"].as_array().cloned().unwrap_or_default())
        .filter_map(|name| name.as_str().map(PathBuf::from))
        .find(|path| path.extension().is_some_and(|extension| extension == "a"))
        .expect("the build wrote a static library")
}

#[test]
fn a_c_program_uses_the_header_as_it_says() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join("header");
    if scratch.exists() {
        fs::remove_dir_all(&scratch).unwrap();
    }
    let bundle = json!({
        "mdl_version": "2.0",
        "catalog": { "commands": { "lab.go": { "arguments": [
            { "name": "level", "type": "u64", "range": { "max": 255 } }
        ] } } },
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "L1" } }],
        "sets": [{ "name": "lab_v1", "family": "lab", "commands": [
            { "name": "GO", "canonical": "lab.go", "entries": [
                { "kind": "field", "name": "level", "type": "uint", "size_bits": 8,
                  "argument": "level" }
            ] }
        ] }]
    });
    let validated = validate(read_bundle_value(&bundle).unwrap().value).unwrap();
    let store_dir = scratch.join("store");
    store::write(&store_dir, &build(&validated).unwrap(), None).unwrap();

    let library = library(crate_dir);
    let program = scratch.join("header");
    let compiler = std::env::var("CC").unwrap_or_else(|_| "cc".to_string());
    let compiled = Command::new(&compiler)
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic", "-I"])
        .arg(crate_dir.join("include"))
        .arg(crate_dir.join("tests/header.c"))
        .arg(&library)
        .args(SYSTEM_LIBRARIES)
        .arg("-o")
        .arg(&program)
        .output()
        .unwrap_or_else(|e| panic!("{compiler} doesn't run: {e}"));
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let ran = Command::new(&program).arg(&store_dir).output().unwrap();
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
}
