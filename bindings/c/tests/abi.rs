//! The C ABI's own promises (`include/mdl.h`), apart from MDL's results,
//! which `tests/conformance.rs` checks: what each status means, what a
//! buffer then holds, and that pointers the header allows are taken.

use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;

use mdl::artifact::build;
use mdl::read::read_bundle_value;
use mdl::runtime::Value;
use mdl::store::Manifest;
use mdl::validate::validate;
use mdl_c::abi::{
    MDL_ERROR, MDL_INVALID, MDL_OK, MdlBuffer, MdlBytes, MdlRuntime, mdl_buffer_data,
    mdl_buffer_free, mdl_buffer_new, mdl_call, mdl_open, mdl_open_bytes, mdl_runtime_free,
    mdl_version, mdl_with_bindings,
};
use mdl_c::{cbor, ops};
use serde_json::json;

/// A store's files: its manifest and each artifact, as bytes.
struct Files {
    manifest: Vec<u8>,
    artifacts: Vec<Vec<u8>>,
}

/// A store of one binary family, `lab`, whose set decodes a packet of one
/// byte and encodes a command of one, as its files' bytes.
fn files() -> Files {
    let bundle = json!({
        "mdl_version": "2.0",
        "catalog": {
            "params": { "lab.level": { "type": "u64" } },
            "commands": { "lab.go": { "arguments": [
                { "name": "level", "type": "u64", "range": { "max": 255 } }
            ] } }
        },
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "L1" } }],
        "sets": [{
            "name": "lab_v1",
            "family": "lab",
            "packets": [{ "name": "HK", "entries": [
                { "kind": "field", "name": "level", "type": "uint", "size_bits": 8,
                  "canonical": "lab.level" }
            ] }],
            "commands": [{ "name": "GO", "canonical": "lab.go", "entries": [
                { "kind": "field", "name": "level", "type": "uint", "size_bits": 8,
                  "argument": "level" }
            ] }]
        }]
    });
    let validated = validate(read_bundle_value(&bundle).unwrap().value).unwrap();
    let built = build(&validated).unwrap();
    let artifacts = std::iter::once(&built.catalog)
        .chain(built.families.values())
        .chain(built.sets.values())
        .map(|written| written.canonical.clone().into_bytes())
        .collect();
    Files {
        manifest: serde_json::to_vec(&Manifest::of(&built)).unwrap(),
        artifacts,
    }
}

/// The store written under the test's own directory.
fn store(test: &str) -> PathBuf {
    let files = files();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("abi")
        .join(test);
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("manifest.json"), &files.manifest).unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&files.manifest).unwrap();
    let digests = std::iter::once(&manifest["catalog"])
        .chain(manifest["families"].as_object().unwrap().values())
        .chain(manifest["sets"].as_object().unwrap().values());
    for (digest, artifact) in digests.zip(&files.artifacts) {
        let name = format!("{}.json", digest.as_str().unwrap());
        fs::write(dir.join(name), artifact).unwrap();
    }
    dir
}

/// The store opened from its files' bytes, with a bindings file's text if
/// any: the status, the runtime, and the buffer the open was given.
fn open_files(bindings: Option<&str>) -> (u32, *mut MdlRuntime, *mut MdlBuffer) {
    let files = files();
    let artifacts: Vec<MdlBytes> = files
        .artifacts
        .iter()
        .map(|file| MdlBytes {
            data: file.as_ptr(),
            len: file.len(),
        })
        .collect();
    let (at, len) = bindings.map_or((ptr::null(), 0), |text| (text.as_ptr(), text.len()));
    let mut runtime = ptr::null_mut();
    let problem = mdl_buffer_new();
    // SAFETY: each pointer is given with its length or count, and the
    // buffer and the place for the runtime are this call's.
    let status = unsafe {
        mdl_open_bytes(
            files.manifest.as_ptr(),
            files.manifest.len(),
            artifacts.as_ptr(),
            artifacts.len(),
            at,
            len,
            &mut runtime,
            problem,
        )
    };
    (status, runtime, problem)
}

/// A copy of a buffer's bytes; none where it gives null and no length.
fn bytes_of(buffer: *const MdlBuffer) -> Vec<u8> {
    let mut len = usize::MAX;
    // SAFETY: the buffer is live, and its bytes are copied before it's
    // used again.
    unsafe {
        let data = mdl_buffer_data(buffer, &mut len);
        if len == 0 {
            assert!(data.is_null());
            return Vec::new();
        }
        std::slice::from_raw_parts(data, len).to_vec()
    }
}

/// What a buffer holds, as the value it is.
fn held(buffer: *const MdlBuffer) -> Value {
    let bytes = bytes_of(buffer);
    cbor::read(&bytes).unwrap_or_else(|e| panic!("{e}: {bytes:02x?}"))
}

fn open(dir: &Path, bindings: Option<&str>) -> (u32, *mut MdlRuntime, *mut MdlBuffer) {
    let dir = dir.to_str().unwrap();
    let (at, len) = bindings.map_or((ptr::null(), 0), |text| (text.as_ptr(), text.len()));
    let mut runtime = ptr::null_mut();
    let problem = mdl_buffer_new();
    // SAFETY: each pointer is given with its length, and the buffer and
    // the place for the runtime are this call's.
    let status = unsafe { mdl_open(dir.as_ptr(), dir.len(), at, len, &mut runtime, problem) };
    (status, runtime, problem)
}

fn object(entries: &[(&str, Value)]) -> Value {
    Value::Object(
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect(),
    )
}

fn written(value: &Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    cbor::write(value, &mut bytes).unwrap();
    bytes
}

fn text(value: &str) -> Value {
    Value::Text(value.to_string())
}

fn get<'v>(value: &'v Value, key: &str) -> &'v Value {
    match value {
        Value::Object(entries) => entries
            .iter()
            .find(|(held, _)| held == key)
            .map(|(_, value)| value)
            .unwrap_or_else(|| panic!("no {key} in {value:?}")),
        _ => panic!("{value:?} isn't an object"),
    }
}

fn go(level: i128) -> Vec<u8> {
    written(&object(&[
        ("family", text("lab")),
        ("set", text("lab_v1")),
        ("command", text("lab.go")),
        ("arguments", object(&[("level", Value::Integer(level))])),
    ]))
}

/// A status says what the buffer holds: the result, MDL's error, or why
/// the request isn't one. One buffer serves each call in turn, and a
/// runtime outlives the buffers its calls were given.
#[test]
fn a_status_says_what_the_buffer_holds() {
    let (status, runtime, problem) = open_files(None);
    assert_eq!(status, MDL_OK);
    assert!(!runtime.is_null());
    // An open's buffer holds nothing when it worked.
    assert!(bytes_of(problem).is_empty());

    let call = |op: u32, request: &[u8]| {
        // SAFETY: the runtime and the buffer are live, and the request's
        // bytes are a slice's.
        let status = unsafe { mdl_call(runtime, op, request.as_ptr(), request.len(), problem) };
        (status, held(problem))
    };
    let (status, encoded) = call(ops::ENCODE, &go(7));
    assert_eq!(status, MDL_OK);
    assert_eq!(get(&encoded, "payload"), &Value::Bytes(vec![7]));
    // MDL's refusal is an error, with its code.
    let (status, error) = call(ops::ENCODE, &go(256));
    assert_eq!(status, MDL_ERROR);
    assert_eq!(get(&error, "code"), &text("out_of_range"));
    assert_eq!(get(&error, "problems"), &Value::List(Vec::new()));
    // A request of the wrong shape, bytes that aren't CBOR, an operation
    // that isn't one and one that takes no request are the caller's.
    let wrong = written(&object(&[
        ("family", text("lab")),
        ("sets", text("lab_v1")),
    ]));
    for (op, request, said) in [
        (
            ops::ENCODE,
            wrong.as_slice(),
            "an encode request is an object of",
        ),
        (
            ops::ENCODE,
            &[0xff][..],
            "the request isn't CBOR this binding reads: ",
        ),
        (
            ops::ENCODE,
            &[][..],
            "the request isn't CBOR this binding reads: ",
        ),
        (99, &[0xf6][..], "99 isn't an operation"),
        (0, &[0xa0][..], "0 isn't an operation"),
        (ops::DESCRIBE, &[0xf6][..], "the operation takes no request"),
        (
            ops::WARNINGS,
            &[0xa0, 0xa0][..],
            "the operation takes no request",
        ),
    ] {
        let (status, why) = call(op, request);
        assert_eq!(status, MDL_INVALID, "{why:?}");
        assert!(
            matches!(&why, Value::Text(why) if why.starts_with(said)),
            "{why:?}"
        );
    }
    // The buffer holds the last call's result alone.
    let (status, decoded) = call(
        ops::DECODE,
        &written(&object(&[
            ("family", text("lab")),
            ("payload", Value::Bytes(vec![42])),
            (
                "ground_time",
                Value::Instant(mdl::time::Timestamp::from_unix_nanos(1_000_000_000)),
            ),
        ])),
    );
    assert_eq!(status, MDL_OK, "{decoded:?}");
    assert_eq!(get(&decoded, "packet"), &text("HK"));
    // An operation with nothing to ask takes no bytes, or an empty object.
    for request in [&[][..], &[0xa0][..]] {
        let (status, warnings) = call(ops::WARNINGS, request);
        assert_eq!((status, warnings), (MDL_OK, Value::List(Vec::new())));
        assert_eq!(call(ops::DESCRIBE, request).0, MDL_OK);
    }

    // A call's result can be read after the runtime is gone.
    // SAFETY: the runtime is freed once, and the buffer after its last use.
    unsafe {
        let status = mdl_call(runtime, ops::DESCRIBE, ptr::null(), 0, problem);
        assert_eq!(status, MDL_OK);
        mdl_runtime_free(runtime);
        assert!(matches!(get(&held(problem), "sets"), Value::List(sets) if sets.len() == 1));
        mdl_buffer_free(problem);
    }
}

/// What the header lets a caller leave out is taken: null with no length,
/// no buffer, no place for a length, and freeing null. A null pointer
/// with a length, or no place for a runtime, is the caller's mistake,
/// said and not followed.
#[test]
fn null_is_taken_where_the_header_says() {
    let files = files();
    let artifacts: Vec<MdlBytes> = files
        .artifacts
        .iter()
        .map(|file| MdlBytes {
            data: file.as_ptr(),
            len: file.len(),
        })
        .collect();
    let open = |out: *mut *mut MdlRuntime, problem: *mut MdlBuffer| {
        // SAFETY: each pointer is given with its length or count; `out`
        // and `problem` are null or the caller's own.
        unsafe {
            mdl_open_bytes(
                files.manifest.as_ptr(),
                files.manifest.len(),
                artifacts.as_ptr(),
                artifacts.len(),
                ptr::null(),
                0,
                out,
                problem,
            )
        }
    };
    // SAFETY: every pointer is null or given with its length, and what
    // comes back is freed once.
    unsafe {
        mdl_buffer_free(ptr::null_mut());
        mdl_runtime_free(ptr::null_mut());
        let mut len = usize::MAX;
        mdl_buffer_data(ptr::null(), &mut len);
        assert_eq!(len, 0);

        // No buffer for the problem, and none for a result.
        let mut runtime = ptr::null_mut();
        assert_eq!(open(&mut runtime, ptr::null_mut()), MDL_OK);
        let request = go(1);
        assert_eq!(
            mdl_call(
                runtime,
                ops::ENCODE,
                request.as_ptr(),
                request.len(),
                ptr::null_mut()
            ),
            MDL_OK
        );
        let buffer = mdl_buffer_new();
        mdl_buffer_data(buffer, ptr::null_mut());

        // A null request with a length isn't read.
        assert_eq!(
            mdl_call(runtime, ops::ENCODE, ptr::null(), 4, buffer),
            MDL_INVALID
        );
        assert_eq!(held(buffer), text("a null pointer was given with a length"));
        // Every operation but instant needs a runtime.
        assert_eq!(
            mdl_call(
                ptr::null(),
                ops::ENCODE,
                request.as_ptr(),
                request.len(),
                buffer
            ),
            MDL_INVALID
        );
        assert_eq!(held(buffer), text("the operation needs an opened store"));
        // No place for the runtime: nothing is opened, so nothing leaks.
        assert_eq!(open(ptr::null_mut(), buffer), MDL_INVALID);
        assert_eq!(held(buffer), text("the place for the runtime is null"));
        // An open that works leaves nothing in a buffer that held a problem.
        let mut again = ptr::null_mut();
        assert_eq!(open(&mut again, buffer), MDL_OK);
        let mut len = usize::MAX;
        mdl_buffer_data(buffer, &mut len);
        assert_eq!(len, 0);
        mdl_runtime_free(again);
        // Artifacts counted but not given aren't read.
        let mut none = ptr::null_mut();
        let status = mdl_open_bytes(
            files.manifest.as_ptr(),
            files.manifest.len(),
            ptr::null(),
            3,
            ptr::null(),
            0,
            &mut none,
            buffer,
        );
        assert_eq!((status, none.is_null()), (MDL_INVALID, true));
        assert_eq!(held(buffer), text("a null pointer was given with a length"));
        mdl_runtime_free(runtime);
        mdl_buffer_free(buffer);
    }
}

/// A store that doesn't open leaves no runtime and says why; one opens
/// from its files' bytes as from its directory; and a runtime with other
/// bindings shares the build and leaves the first as it was.
#[test]
#[cfg_attr(
    miri,
    ignore = "reads a store's directory, which Miri's file system can't"
)]
fn a_store_opens_from_a_directory_or_from_bytes() {
    let dir = store("opening");
    let (status, missing, problem) = open(&dir.join("nowhere"), None);
    assert_eq!(status, MDL_ERROR);
    assert!(missing.is_null());
    assert_eq!(get(&held(problem), "code"), &text("store_unreadable"));
    let (status, refused, said) = open(&dir, Some("this isn't a bindings file"));
    assert_eq!(status, MDL_ERROR);
    assert!(refused.is_null());
    assert_eq!(get(&held(said), "code"), &text("invalid_toml"));

    let manifest = fs::read(dir.join("manifest.json")).unwrap();
    let files: Vec<Vec<u8>> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().is_some_and(|name| name != "manifest.json"))
        .map(|path| fs::read(path).unwrap())
        .collect();
    let artifacts: Vec<MdlBytes> = files
        .iter()
        .map(|file| MdlBytes {
            data: file.as_ptr(),
            len: file.len(),
        })
        .collect();
    let describe = |runtime: *const MdlRuntime| {
        // SAFETY: the runtime and the buffer are live.
        let status = unsafe { mdl_call(runtime, ops::DESCRIBE, ptr::null(), 0, problem) };
        assert_eq!(status, MDL_OK);
        held(problem)
    };
    let (status, from_dir, other) = open(&dir, None);
    assert_eq!(status, MDL_OK);
    // SAFETY: each pointer is given with its length or count, and what
    // comes back is freed once.
    unsafe {
        let mut from_bytes = ptr::null_mut();
        let status = mdl_open_bytes(
            manifest.as_ptr(),
            manifest.len(),
            artifacts.as_ptr(),
            artifacts.len(),
            ptr::null(),
            0,
            &mut from_bytes,
            problem,
        );
        assert_eq!(status, MDL_OK, "{:?}", held(problem));
        assert_eq!(describe(from_bytes), describe(from_dir));
        // Without its artifacts, the manifest names files that aren't there.
        let mut none = ptr::null_mut();
        let status = mdl_open_bytes(
            manifest.as_ptr(),
            manifest.len(),
            ptr::null(),
            0,
            ptr::null(),
            0,
            &mut none,
            problem,
        );
        assert_eq!((status, none.is_null()), (MDL_ERROR, true));
        assert_eq!(get(&held(problem), "code"), &text("store_unreadable"));

        // Bindings that name a set the build lacks open, with a warning.
        let bindings = "mdl_version = \"2.0\"\n\n[[binding]]\nfamily = \"lab\"\n\
                        native_id = \"L1\"\nasset = \"bench\"\nset = \"lab_v9\"\n\
                        effective_from = \"2026-01-01T00:00:00Z\"\n";
        let mut bound = ptr::null_mut();
        let status = mdl_with_bindings(
            from_dir,
            bindings.as_ptr(),
            bindings.len(),
            &mut bound,
            problem,
        );
        assert_eq!(status, MDL_OK, "{:?}", held(problem));
        assert_eq!(
            mdl_call(bound, ops::WARNINGS, ptr::null(), 0, problem),
            MDL_OK
        );
        assert!(
            matches!(held(problem), Value::List(warnings) if warnings.len() == 1),
            "{:?}",
            held(problem)
        );
        assert_eq!(
            mdl_call(from_dir, ops::WARNINGS, ptr::null(), 0, problem),
            MDL_OK
        );
        assert_eq!(held(problem), Value::List(Vec::new()));
        let mut unbound = ptr::null_mut();
        assert_eq!(
            mdl_with_bindings(bound, ptr::null(), 0, &mut unbound, problem),
            MDL_OK
        );
        assert_eq!(describe(unbound), describe(from_dir));
        assert_eq!(
            mdl_with_bindings(ptr::null(), ptr::null(), 0, &mut unbound, problem),
            MDL_INVALID
        );
        for runtime in [from_dir, from_bytes, bound] {
            mdl_runtime_free(runtime);
        }
        for buffer in [problem, said, other] {
            mdl_buffer_free(buffer);
        }
    }
}

/// The library, its header and the workspace state one version, so a
/// release that moves one moves them all: a header and a library are told
/// apart from another release's by it.
#[test]
fn the_version_is_the_runtimes() {
    // SAFETY: the text is static and NUL-terminated.
    let version = unsafe { std::ffi::CStr::from_ptr(mdl_version()) };
    let version = version.to_str().unwrap();
    assert_eq!(version, env!("CARGO_PKG_VERSION"));
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let stated = |file: &str, before: &str| {
        let text = fs::read_to_string(crate_dir.join(file)).unwrap();
        let line = text
            .lines()
            .find_map(|line| line.strip_prefix(before))
            .unwrap_or_else(|| panic!("{file} has no line starting {before:?}"));
        line.trim().trim_matches('"').to_string()
    };
    assert_eq!(stated("include/mdl.h", "#define MDL_VERSION "), version);
    // The workspace's own version is the first `version =` of its manifest.
    assert_eq!(stated("../../Cargo.toml", "version = "), version);
}

/// Threads share a runtime, each with a buffer of its own, as the header
/// says they may.
#[test]
fn threads_share_a_runtime() {
    let (status, runtime, problem) = open_files(None);
    assert_eq!(status, MDL_OK);
    // A pointer crosses to a thread as its address; the runtime it names
    // is shared, which is what's under test.
    let address = runtime as usize;
    let threads: Vec<_> = (0..4u8)
        .map(|level| {
            std::thread::spawn(move || {
                let runtime = address as *const MdlRuntime;
                let buffer = mdl_buffer_new();
                let request = go(i128::from(level));
                for _ in 0..8 {
                    // SAFETY: the runtime outlives the threads, which are
                    // joined before it's freed; the buffer is this
                    // thread's own.
                    let status = unsafe {
                        mdl_call(
                            runtime,
                            ops::ENCODE,
                            request.as_ptr(),
                            request.len(),
                            buffer,
                        )
                    };
                    assert_eq!(status, MDL_OK);
                    assert_eq!(get(&held(buffer), "payload"), &Value::Bytes(vec![level]));
                }
                // SAFETY: the buffer is freed once, by the thread that made it.
                unsafe { mdl_buffer_free(buffer) };
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    // SAFETY: no thread is left that uses them.
    unsafe {
        mdl_runtime_free(runtime);
        mdl_buffer_free(problem);
    }
}

/// What a native id is at an instant, and which is an asset, with the
/// bindings a runtime was opened with and with the stand-in it uses
/// without any; none where there's none.
#[test]
fn a_binding_and_an_asset_are_looked_up() {
    let bindings = "mdl_version = \"2.0\"\n\n[[binding]]\nfamily = \"lab\"\n\
                    native_id = \"L1\"\nasset = \"bench\"\nset = \"lab_v1\"\n\
                    effective_from = \"2026-01-01T00:00:00Z\"\n";
    let (status, bound, buffer) = open_files(Some(bindings));
    assert_eq!(status, MDL_OK, "{:?}", held(buffer));
    let (status, unbound, other) = open_files(None);
    assert_eq!(status, MDL_OK);
    let at = |seconds: i64| Value::Instant(mdl::time::Timestamp::new(seconds, 0).unwrap());
    // 2026-06-01 and 2025-06-01.
    let (during, before) = (at(1_780_272_000), at(1_748_736_000));
    let ask = |runtime: *const MdlRuntime, op: u32, entries: &[(&str, Value)]| {
        let request = written(&object(entries));
        // SAFETY: the runtime and the buffer are live, and the request's
        // bytes are a vector's.
        let status = unsafe { mdl_call(runtime, op, request.as_ptr(), request.len(), buffer) };
        (status, held(buffer))
    };
    let binding = |runtime, id: Value, at: &Value| {
        ask(
            runtime,
            ops::BINDING,
            &[
                ("family", text("lab")),
                ("native_id", id),
                ("at", at.clone()),
            ],
        )
    };
    let asset = |runtime, name: &str, at: &Value| {
        ask(
            runtime,
            ops::ASSET,
            &[
                ("family", text("lab")),
                ("asset", text(name)),
                ("at", at.clone()),
            ],
        )
    };

    let (status, found) = binding(bound, text("L1"), &during);
    assert_eq!(status, MDL_OK, "{found:?}");
    assert_eq!(get(&found, "asset"), &text("bench"));
    assert_eq!(get(&found, "set"), &text("lab_v1"));
    assert_eq!(get(&found, "native_id"), &text("L1"));
    assert_eq!(binding(bound, text("L1"), &before), (MDL_OK, Value::Absent));
    assert_eq!(binding(bound, text("L2"), &during), (MDL_OK, Value::Absent));
    assert_eq!(asset(bound, "bench", &during), (MDL_OK, found.clone()));
    assert_eq!(asset(bound, "bench", &before), (MDL_OK, Value::Absent));
    assert_eq!(asset(bound, "L1", &during), (MDL_OK, Value::Absent));
    // Without bindings, a native id is the asset its name spells.
    let (status, stand_in) = binding(unbound, text("L1"), &before);
    assert_eq!(status, MDL_OK, "{stand_in:?}");
    assert_eq!(get(&stand_in, "asset"), &text("L1"));
    assert_eq!(asset(unbound, "L1", &before), (MDL_OK, stand_in));
    let (status, integer) = binding(unbound, Value::Integer(7), &before);
    assert_eq!(status, MDL_OK);
    assert_eq!(get(&integer, "native_id"), &Value::Integer(7));

    let (status, error) = ask(
        bound,
        ops::BINDING,
        &[
            ("family", text("nope")),
            ("native_id", text("L1")),
            ("at", during.clone()),
        ],
    );
    assert_eq!(status, MDL_ERROR);
    assert_eq!(get(&error, "code"), &text("unknown_family"));
    // An asset is named by text, and a native id isn't an instant.
    let (status, _) = ask(
        bound,
        ops::ASSET,
        &[
            ("family", text("lab")),
            ("asset", Value::Integer(1)),
            ("at", during.clone()),
        ],
    );
    assert_eq!(status, MDL_INVALID);
    let (status, _) = binding(bound, during.clone(), &during);
    assert_eq!(status, MDL_INVALID);
    // SAFETY: each is freed once, after its last use.
    unsafe {
        mdl_runtime_free(bound);
        mdl_runtime_free(unbound);
        mdl_buffer_free(buffer);
        mdl_buffer_free(other);
    }
}

/// The header's numbers are the library's: each status and operation
/// macro in `include/mdl.h` is the constant the Rust side matches on, and
/// neither list has one the other lacks.
#[test]
fn the_headers_numbers_are_the_librarys() {
    let header =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("include/mdl.h")).unwrap();
    let defined = |prefix: &str, but: &[&str]| -> Vec<(String, u32)> {
        let mut found: Vec<(String, u32)> = header
            .lines()
            .filter_map(|line| line.strip_prefix("#define "))
            .filter_map(|rest| rest.split_once(' '))
            .filter(|(name, _)| name.starts_with(prefix) && !but.contains(name))
            .map(|(name, value)| {
                let digits = value
                    .trim()
                    .strip_prefix("UINT32_C(")
                    .and_then(|value| value.strip_suffix(')'))
                    .unwrap_or_else(|| panic!("{name} isn't UINT32_C(n): {value}"));
                (name.to_string(), digits.parse().unwrap())
            })
            .collect();
        found.sort();
        found
    };
    let named = |list: &[(&str, u32)]| -> Vec<(String, u32)> {
        let mut list: Vec<(String, u32)> = list
            .iter()
            .map(|(name, value)| (name.to_string(), *value))
            .collect();
        list.sort();
        list
    };
    assert_eq!(
        defined("MDL_OP_", &[]),
        named(&[
            ("MDL_OP_DECODE", ops::DECODE),
            ("MDL_OP_DECODE_MANY", ops::DECODE_MANY),
            ("MDL_OP_ENCODE", ops::ENCODE),
            ("MDL_OP_DECODE_COMMAND", ops::DECODE_COMMAND),
            ("MDL_OP_ENCODE_TELEMETRY", ops::ENCODE_TELEMETRY),
            ("MDL_OP_DESCRIBE", ops::DESCRIBE),
            ("MDL_OP_BINDING", ops::BINDING),
            ("MDL_OP_ASSET", ops::ASSET),
            ("MDL_OP_INSTANT", ops::INSTANT),
            ("MDL_OP_WARNINGS", ops::WARNINGS),
        ])
    );
    assert_eq!(
        defined("MDL_", &["MDL_H", "MDL_VERSION"])
            .into_iter()
            .filter(|(name, _)| !name.starts_with("MDL_OP_"))
            .collect::<Vec<_>>(),
        named(&[
            ("MDL_OK", MDL_OK),
            ("MDL_ERROR", MDL_ERROR),
            ("MDL_INVALID", MDL_INVALID),
            ("MDL_PANIC", mdl_c::abi::MDL_PANIC),
        ])
    );
    // No two operations share a number, nor two statuses.
    for prefix in ["MDL_OP_", "MDL_"] {
        let mut numbers: Vec<u32> = defined(prefix, &["MDL_H", "MDL_VERSION"])
            .into_iter()
            .filter(|(name, _)| prefix == "MDL_OP_" || !name.starts_with("MDL_OP_"))
            .map(|(_, number)| number)
            .collect();
        numbers.sort_unstable();
        let count = numbers.len();
        numbers.dedup();
        assert_eq!(numbers.len(), count, "{prefix}");
    }
}

/// A path is bytes on Unix, so one that isn't UTF-8 is looked for like
/// any other: a store that isn't there is MDL's error, and never the
/// caller's mistake.
#[cfg(unix)]
#[test]
#[cfg_attr(
    miri,
    ignore = "reads a store's directory, which Miri's file system can't"
)]
fn a_path_is_bytes_on_unix() {
    let path = b"no/such/st\xffre";
    let mut runtime = ptr::null_mut();
    let problem = mdl_buffer_new();
    // SAFETY: the path is given with its length, and the buffer and the
    // place for the runtime are this call's.
    let status = unsafe {
        mdl_open(
            path.as_ptr(),
            path.len(),
            ptr::null(),
            0,
            &mut runtime,
            problem,
        )
    };
    assert_eq!(status, MDL_ERROR);
    assert_eq!(get(&held(problem), "code"), &text("store_unreadable"));
    // SAFETY: the buffer is freed once.
    unsafe { mdl_buffer_free(problem) };
}
