//! `include/mdl.h` against the library, from C: `tests/header.c` is built
//! with the system's C compiler, every warning an error, linked with the
//! static library this crate builds, and run on a store.
//!
//! `CC` names the compiler (`cc`, or `cl` for MSVC's target). When the
//! tests are built for a machine that isn't this one, `MDL_C_TARGET` names
//! the Rust target the library is built for, `CC` the C compiler for it
//! and `MDL_C_RUN` what runs its programs (`scripts/big-endian.sh`).

#![cfg(not(miri))]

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
#[cfg(target_env = "msvc")]
const SYSTEM_LIBRARIES: &[&str] = &[
    "kernel32.lib",
    "ntdll.lib",
    "userenv.lib",
    "ws2_32.lib",
    "dbghelp.lib",
    "synchronization.lib",
];
#[cfg(not(any(target_os = "macos", target_env = "msvc")))]
const SYSTEM_LIBRARIES: &[&str] = &["-lpthread", "-ldl", "-lm"];

/// The Rust target the library is built for, where it isn't this
/// machine's: named together with what runs its programs, or not at all.
fn target() -> Option<String> {
    let named = std::env::var("MDL_C_TARGET").ok();
    assert_eq!(
        named.is_some(),
        std::env::var("MDL_C_RUN").is_ok(),
        "MDL_C_TARGET and MDL_C_RUN are given together"
    );
    named
}

/// The static library, built as a C program's build would build it:
/// where it is comes from cargo's own account of what it wrote.
fn library(crate_dir: &Path) -> PathBuf {
    let mut build = Command::new(env!("CARGO"));
    build.args(["build", "--lib", "--locked", "--message-format=json"]);
    if let Some(target) = target() {
        build.args(["--target", &target]);
    }
    let built = build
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
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "a" || extension == "lib")
        })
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
    if let Some(target) = target() {
        assert!(
            library
                .components()
                .any(|part| part.as_os_str() == target.as_str()),
            "{library:?} isn't built for {target}"
        );
    }
    let program = scratch.join("header");
    let default = if cfg!(target_env = "msvc") {
        "cl"
    } else {
        "cc"
    };
    let compiler = std::env::var("CC").unwrap_or_else(|_| default.to_string());
    let mut compile = Command::new(&compiler);
    if cfg!(target_env = "msvc") {
        // As C, with the warnings of its highest level errors.
        compile
            .args(["-nologo", "-std:c11", "-W4", "-WX", "-MD", "-I"])
            .arg(crate_dir.join("include"))
            .arg("-Tc")
            .arg(crate_dir.join("tests/header.c"))
            .arg(&library)
            .args(SYSTEM_LIBRARIES)
            .arg(format!("-Fe:{}", program.display()))
            .arg(format!("-Fo:{}", scratch.join("header.obj").display()));
    } else {
        compile
            .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic", "-I"])
            .arg(crate_dir.join("include"))
            .arg(crate_dir.join("tests/header.c"))
            .arg(&library)
            .args(SYSTEM_LIBRARIES)
            .arg("-o")
            .arg(&program);
    }
    let compiled = compile
        .output()
        .unwrap_or_else(|e| panic!("{compiler} doesn't run: {e}"));
    assert!(
        compiled.status.success(),
        "{}{}",
        String::from_utf8_lossy(&compiled.stdout),
        String::from_utf8_lossy(&compiled.stderr)
    );
    // An emulator, for a program this machine doesn't run itself.
    let runner = std::env::var("MDL_C_RUN").unwrap_or_default();
    let mut words = runner.split_whitespace();
    let mut run = match words.next() {
        Some(emulator) => {
            let mut run = Command::new(emulator);
            run.args(words).arg(&program);
            run
        }
        None => Command::new(&program),
    };
    let ran = run.arg(&store_dir).output().unwrap();
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
}
