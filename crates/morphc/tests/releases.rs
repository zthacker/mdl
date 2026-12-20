//! Stores across releases: this build's morphc beside an earlier
//! release's, over every definitions document the conformance suites
//! hold, the full fixture in JSON and in TOML, and the TOML examples.
//!
//! The IR grows by minor versions, and a store states the lowest version
//! that reads it (`spec/compatibility.md` §1, §2). So for definitions the
//! earlier release reads, both releases write the same store, byte for
//! byte, and for definitions that need a newer IR the earlier release
//! refuses the definitions (`unsupported_version`) and the store this
//! build writes from them, naming the version needed, and nothing worse.
//! And a bundle that states this build's version without using anything
//! new builds to the artifacts it built to before.
//!
//! It needs the earlier release's morphc, so it's ignored unless asked
//! for: `scripts/compat.sh` builds that morphc from its tag and runs this
//! with `MDL_EARLIER_MORPHC` naming it. The script also runs the
//! conformance cases that release shipped against this build.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

/// The conformance suites whose files hold definitions.
const SUITES: [&str; 4] = [
    "decoding",
    "decoding_commands",
    "encoding",
    "encoding_telemetry",
];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every `.json` file under `dir`, in name order.
fn json_files(dir: &Path, found: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("{}: {err}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            json_files(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "json") {
            found.push(path);
        }
    }
}

/// Definitions to build: a JSON bundle, or TOML files as they are.
enum Document {
    /// A conformance file's definitions, or the full fixture.
    Bundle(Value),
    /// A TOML file or a directory of them, under the repository.
    Toml(PathBuf),
}

/// The TOML inputs: the full fixture's twin, which goes through the other
/// frontend, and the examples that are TOML alone.
const TOML: [&str; 4] = [
    "crates/mdl-toml/tests/fixtures/full_bundle.toml",
    "examples/beacon/beacon.toml",
    "examples/toml/mission",
    "examples/toml/mixed_versions",
];

/// Each definitions document, with the file it's from.
fn documents() -> Vec<(String, Document)> {
    let repo = repo();
    let mut files = Vec::new();
    for suite in SUITES {
        json_files(&repo.join("conformance").join(suite), &mut files);
    }
    let mut found = Vec::new();
    for path in files {
        let text = fs::read_to_string(&path).unwrap();
        let file: Value = serde_json::from_str(&text).unwrap();
        let name = path.strip_prefix(&repo).unwrap().display().to_string();
        match file.get("definitions") {
            Some(definitions) => found.push((name, Document::Bundle(definitions.clone()))),
            None => panic!("{name} has no definitions"),
        }
    }
    let fixture = "crates/mdl/tests/fixtures/full_bundle.json";
    let text = fs::read_to_string(repo.join(fixture)).unwrap();
    let bundle = Document::Bundle(serde_json::from_str(&text).unwrap());
    found.push((fixture.to_string(), bundle));
    for path in TOML {
        found.push((path.to_string(), Document::Toml(repo.join(path))));
    }
    found
}

/// The IR minor version `2.N` spells.
fn minor(version: &str) -> Option<u64> {
    version.strip_prefix("2.")?.parse().ok()
}

/// The newest IR minor version a TOML file, or a file of a directory,
/// states: its `mdl_version = "2.N"` line.
fn toml_version(path: &Path) -> u64 {
    let files = if path.is_dir() {
        let entries = fs::read_dir(path).unwrap();
        entries.map(|entry| entry.unwrap().path()).collect()
    } else {
        vec![path.to_path_buf()]
    };
    let stated = files.iter().filter_map(|file| {
        let text = fs::read_to_string(file).unwrap();
        let line = text
            .lines()
            .find_map(|line| line.strip_prefix("mdl_version = "))?;
        minor(line.trim().trim_matches('"'))
    });
    stated
        .max()
        .unwrap_or_else(|| panic!("{}: no mdl_version", path.display()))
}

fn run(morphc: &Path, args: &[&str]) -> Output {
    Command::new(morphc)
        .args(args)
        .output()
        .unwrap_or_else(|err| panic!("{}: {err}", morphc.display()))
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The IR minor version a morphc reads and writes, from `--version`:
/// `morphc 0.7.0 (MDL IR 2.6, store format 1, result format 1)`.
fn ir_minor(morphc: &Path) -> u64 {
    let output = run(morphc, &["--version"]);
    let text = said(&output);
    let version = text
        .split("MDL IR 2.")
        .nth(1)
        .and_then(|rest| rest.split(',').next())
        .unwrap_or_else(|| panic!("{}: no IR version in {text:?}", morphc.display()));
    version.trim().parse().unwrap()
}

/// A store's files by name, each with its bytes.
fn files(store: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(store)
        .unwrap_or_else(|err| panic!("{}: {err}", store.display()))
        .map(|entry| {
            let path = entry.unwrap().path();
            assert!(path.is_file(), "{} isn't a file", path.display());
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, fs::read(&path).unwrap())
        })
        .collect()
}

/// The newest IR minor version one of a store's artifacts states.
fn newest_artifact(store: &BTreeMap<String, Vec<u8>>) -> u64 {
    let stated = store.values().filter_map(|bytes| {
        let value: Value = serde_json::from_slice(bytes).ok()?;
        minor(value.get("mdl_version")?.as_str()?)
    });
    stated.max().expect("a store holds artifacts")
}

/// An earlier release refuses what it can't read by saying so: with
/// morphc's exit code for it (1 for definitions with a problem, 2 for a
/// store it can't open), the IR version needed, and nothing worse.
fn refused_as_too_new(output: &Output, code: i32, says: &str, what: &str) {
    let text = said(output);
    assert_eq!(output.status.code(), Some(code), "{what}: {text}");
    assert!(text.contains(says), "{what}: {text}");
    assert!(text.contains("needs MDL IR 2."), "{what}: {text}");
    assert!(!text.contains("panicked"), "{what}: {text}");
}

/// The two morphcs, and the IR minor version the earlier one reads.
struct Releases<'a> {
    ours: &'a Path,
    earlier: &'a Path,
    earlier_ir: u64,
    our_ir: u64,
}

/// What one definitions document showed.
#[derive(Default)]
struct Seen {
    /// Both releases built it, to the same store.
    same: usize,
    /// The earlier release refused the store this build wrote from it.
    newer: usize,
    /// Stating this build's IR version changed none of its artifacts.
    raised: usize,
}

impl Releases<'_> {
    /// Builds `document` with both releases in `scratch`, a directory of
    /// this call's own, and holds the earlier one to what the module's
    /// doc says.
    fn check(&self, name: &str, document: &Document, scratch: &Path) -> Seen {
        let text = |path: &Path| path.to_str().unwrap().to_string();
        let (new_store, old_store) = (scratch.join("new"), scratch.join("old"));
        let raised_store = scratch.join("raised");
        for store in [&new_store, &old_store, &raised_store] {
            if store.exists() {
                fs::remove_dir_all(store).unwrap();
            }
        }
        let (input, stated) = match document {
            Document::Bundle(definitions) => {
                let bundle = scratch.join("bundle.json");
                fs::write(&bundle, serde_json::to_vec(definitions).unwrap()).unwrap();
                let stated = definitions["mdl_version"].as_str().and_then(minor);
                (
                    bundle,
                    stated.unwrap_or_else(|| panic!("{name}: no mdl_version")),
                )
            }
            Document::Toml(path) => (path.clone(), toml_version(path)),
        };
        let build = |morphc: &Path, store: &Path| {
            run(morphc, &["build", &text(&input), "--out", &text(store)])
        };
        let mut seen = Seen::default();
        let built = build(self.ours, &new_store);
        assert_eq!(built.status.code(), Some(0), "{name}: {}", said(&built));
        let new_files = files(&new_store);
        let old = build(self.earlier, &old_store);
        if stated <= self.earlier_ir {
            // Definitions the earlier release reads build to the same
            // store: the same artifacts under the same digests, and the
            // same manifest.
            assert_eq!(old.status.code(), Some(0), "{name}: {}", said(&old));
            let old_files = files(&old_store);
            assert_eq!(
                old_files.keys().collect::<Vec<_>>(),
                new_files.keys().collect::<Vec<_>>(),
                "{name}: the stores hold different files"
            );
            for (file, bytes) in &new_files {
                assert!(old_files[file] == *bytes, "{name}: {file} differs");
            }
            seen.same = 1;
        } else {
            let what = format!("{name}: building");
            refused_as_too_new(&old, 1, "unsupported_version", &what);
            assert!(
                !old_store.exists() || files(&old_store).is_empty(),
                "{name}: a refused build wrote a store"
            );
        }
        // The earlier release opens this build's store unless one of its
        // artifacts needs a newer IR, and then it says so.
        let opened = run(self.earlier, &["inspect", &text(&new_store)]);
        if newest_artifact(&new_files) <= self.earlier_ir {
            assert_eq!(opened.status.code(), Some(0), "{name}: {}", said(&opened));
        } else {
            let what = format!("{name}: opening the store");
            refused_as_too_new(&opened, 2, "is an artifact this MDL can't read", &what);
            seen.newer = 1;
        }
        // A bundle that states this build's IR version, and uses nothing
        // newer than it did, builds to the same artifacts: each states the
        // lowest version that reads it, whatever its document states.
        if let (Document::Bundle(definitions), true) = (document, stated < self.our_ir) {
            let mut raised = definitions.clone();
            raised["mdl_version"] = Value::String(format!("2.{}", self.our_ir));
            let bundle = scratch.join("raised.json");
            fs::write(&bundle, serde_json::to_vec(&raised).unwrap()).unwrap();
            let built = run(
                self.ours,
                &["build", &text(&bundle), "--out", &text(&raised_store)],
            );
            assert_eq!(built.status.code(), Some(0), "{name}: {}", said(&built));
            assert!(
                files(&raised_store) == new_files,
                "{name}: stating IR 2.{} changed the store",
                self.our_ir
            );
            seen.raised = 1;
        }
        seen
    }
}

#[test]
#[ignore = "needs an earlier release's morphc: run scripts/compat.sh"]
fn an_earlier_release_writes_the_same_stores_and_refuses_what_it_cant_read() {
    let earlier = PathBuf::from(
        std::env::var_os("MDL_EARLIER_MORPHC")
            .expect("MDL_EARLIER_MORPHC names an earlier release's morphc"),
    );
    let ours = Path::new(env!("CARGO_BIN_EXE_morphc"));
    let (earlier_ir, our_ir) = (ir_minor(&earlier), ir_minor(ours));
    assert!(
        earlier_ir <= our_ir,
        "the earlier morphc reads IR 2.{earlier_ir}, newer than this build's 2.{our_ir}"
    );
    let releases = Releases {
        ours,
        earlier: &earlier,
        earlier_ir,
        our_ir,
    };
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join("releases");
    if scratch.exists() {
        fs::remove_dir_all(&scratch).unwrap();
    }
    let documents = documents();
    // Each document is a few runs of morphc, so they're shared out among
    // threads, each with a directory of its own.
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    let share = documents.len().div_ceil(workers);
    let seen: Vec<Seen> = std::thread::scope(|scope| {
        let running: Vec<_> = documents
            .chunks(share)
            .enumerate()
            .map(|(worker, documents)| {
                let dir = scratch.join(worker.to_string());
                let releases = &releases;
                scope.spawn(move || {
                    fs::create_dir_all(&dir).unwrap();
                    documents
                        .iter()
                        .map(|(name, document)| releases.check(name, document, &dir))
                        .collect::<Vec<Seen>>()
                })
            })
            .collect();
        running
            .into_iter()
            .flat_map(|worker| match worker.join() {
                Ok(seen) => seen,
                Err(panic) => std::panic::resume_unwind(panic),
            })
            .collect()
    });
    let same: usize = seen.iter().map(|seen| seen.same).sum();
    let newer: usize = seen.iter().map(|seen| seen.newer).sum();
    let raised: usize = seen.iter().map(|seen| seen.raised).sum();
    // Each kind was seen, or the checks above checked nothing.
    assert!(same >= 2000, "only {same} definitions built by both");
    if earlier_ir < our_ir {
        assert!(
            newer >= 1,
            "no store needed an IR newer than 2.{earlier_ir}"
        );
        assert!(
            raised >= 2000,
            "only {raised} bundles restated as 2.{our_ir}"
        );
    }
    eprintln!(
        "{same} stores the same from both; {newer} an IR 2.{earlier_ir} morphc refuses; \
         {raised} the same when they state IR 2.{our_ir}"
    );
}
