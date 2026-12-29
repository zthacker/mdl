//! morphc end to end: the real binary run the way a user, a CI job or a
//! frontend in another language (piping a bundle) would, checking exit
//! codes, output and the store it writes.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use mdl::ir::{Digest, IrVersion};
use mdl::{runtime, store};
use serde_json::{Value, json};

const FULL_BUNDLE: &str = include_str!("../../mdl/tests/fixtures/full_bundle.json");

/// The paired fixtures: a TOML catalog and an XTCE satellite whose bus
/// voltage maps to the catalog's name.
fn paired() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/paired")
}

/// An empty directory for one test, under Cargo's scratch directory.
fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The paired fixtures copied into a test's scratch directory, to edit.
fn paired_copy(test: &str) -> PathBuf {
    let dir = scratch(test);
    let defs = dir.join("defs");
    fs::create_dir(&defs).unwrap();
    for file in ["catalog.toml", "sat.xml"] {
        fs::copy(paired().join(file), defs.join(file)).unwrap();
    }
    dir
}

fn edit(path: &Path, from: &str, to: &str) {
    let text = fs::read_to_string(path).unwrap();
    assert!(text.contains(from), "{from:?} isn't in {}", path.display());
    fs::write(path, text.replace(from, to)).unwrap();
}

fn morphc_in(dir: &Path, args: &[&str], stdin: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_morphc"))
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("morphc runs");
    let mut input = child.stdin.take().expect("stdin is piped");
    if let Some(text) = stdin {
        // A morphc that refuses its arguments exits without reading what's
        // piped in, and the write may find the pipe closed: that's the
        // run the test asked for, and what morphc said is checked after.
        match input.write_all(text.as_bytes()) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => {}
            Err(err) => panic!("write stdin: {err}"),
        }
    }
    drop(input);
    child.wait_with_output().expect("morphc finishes")
}

fn morphc(args: &[&str]) -> Output {
    morphc_in(&paired(), args, None)
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The artifact lines of a build's stdout, without digests: `set sat
/// unchanged (written)`.
fn artifacts(out: &Output) -> Vec<String> {
    stdout(out)
        .lines()
        .filter(|line| !line.starts_with("ok: "))
        .map(|line| {
            line.split_whitespace()
                .filter(|word| word.len() != 64)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn manifest(store: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(store.join("manifest.json")).unwrap()).unwrap()
}

#[test]
fn a_catalog_and_an_xtce_import_build_together() {
    let out = morphc(&["build", "catalog.toml", "sat.xml"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(0), "{err}");
    assert_eq!(
        artifacts(&out),
        ["catalog", "family sat", "set sat"],
        "{}",
        stdout(&out)
    );
    assert!(
        stdout(&out).ends_with("ok: 4 params, 0 commands, 1 family, 1 set (MDL IR 2.0)\n"),
        "{}",
        stdout(&out)
    );
    assert!(
        err.contains(
            "warning[overridden]: param eps.bus_voltage has description \"Bus voltage\" here, \
             but the earlier definition's \"Main power bus voltage\" takes precedence\n  \
             --> sat.xml:31:79"
        ),
        "{err}"
    );
    assert!(
        err.contains("= the first is at catalog.toml:10:15"),
        "{err}"
    );
    assert!(
        err.ends_with("morphc: 4 warnings (3 xtce.ignored, 1 overridden)\n"),
        "{err}"
    );
}

#[test]
fn a_warning_code_is_shown_once_unless_all_are_asked_for() {
    let grouped = stderr(&morphc(&["build", "catalog.toml", "sat.xml"]));
    assert_eq!(grouped.matches("warning[xtce.ignored]").count(), 1);
    assert!(
        grouped.contains("= and 2 more xtce.ignored warnings (--all-warnings shows them)"),
        "{grouped}"
    );
    let all = stderr(&morphc(&[
        "build",
        "catalog.toml",
        "sat.xml",
        "--all-warnings",
    ]));
    assert_eq!(all.matches("warning[xtce.ignored]").count(), 3, "{all}");
    assert!(!all.contains("more xtce.ignored"), "{all}");
}

#[test]
fn input_order_is_precedence() {
    let dir = morphc_in(&paired().join(".."), &["build", "paired"], None);
    assert_eq!(dir.status.code(), Some(0), "{}", stderr(&dir));
    let files = morphc(&["build", "catalog.toml", "sat.xml"]);
    assert_eq!(stdout(&dir), stdout(&files));

    let reversed = morphc(&["build", "sat.xml", "catalog.toml"]);
    assert_eq!(reversed.status.code(), Some(0), "{}", stderr(&reversed));
    assert!(
        stderr(&reversed).contains(
            "param eps.bus_voltage has description \"Main power bus voltage\" here, but the \
             earlier definition's \"Bus voltage\" takes precedence"
        ),
        "{}",
        stderr(&reversed)
    );
    // The catalog's text is in its own artifact, so the identity differs.
    assert_ne!(stdout(&reversed), stdout(&files));
}

#[test]
fn a_disagreement_between_frontends_is_an_error_in_both_files() {
    let dir = paired_copy("disagreement");
    edit(
        &dir.join("defs/catalog.toml"),
        "unit        = \"V\"",
        "unit        = \"mV\"",
    );
    let out = morphc_in(&dir, &["build", "defs"], None);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(
        err.contains(
            "error[duplicate_name]: param eps.bus_voltage is defined again with unit V; the \
             earlier definition has mV"
        ),
        "{err}"
    );
    assert!(err.contains("--> defs/sat.xml:"), "{err}");
    assert!(
        err.contains("= the first is at defs/catalog.toml:8:15"),
        "{err}"
    );
    assert!(
        err.ends_with("morphc: 1 error, 3 warnings (3 xtce.ignored)\n"),
        "{err}"
    );
    assert_eq!(stdout(&out), "");
}

#[test]
fn json_output_has_every_diagnostic_and_the_artifacts() {
    let out = morphc(&["build", "catalog.toml", "sat.xml", "--format", "json"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stderr(&out), "");
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(report["ok"], true);
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 4);
    let overridden = &diagnostics[3];
    assert_eq!(overridden["code"], "overridden");
    assert_eq!(
        overridden["path"],
        "/catalog/params/eps.bus_voltage/description"
    );
    assert_eq!(overridden["location"]["file"], "sat.xml");
    assert_eq!(overridden["location"]["line"], 31);
    assert_eq!(overridden["first"]["file"], "catalog.toml");
    let build = &report["build"];
    assert_eq!(build["sets"], 1);
    let catalog = &build["artifacts"][0];
    assert_eq!(catalog["kind"], "catalog");
    assert!(
        catalog["digest"]
            .as_str()
            .unwrap()
            .parse::<Digest>()
            .is_ok()
    );
    assert_eq!(catalog["status"], Value::Null);
}

#[test]
fn a_store_holds_each_artifact_under_its_digest_and_a_manifest() {
    let dir = scratch("store");
    let store = dir.join("store");
    let store_arg = store.to_str().unwrap();
    let out = morphc_in(&paired(), &["build", ".", "--out", store_arg], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        artifacts(&out),
        [
            "catalog (written)",
            "family sat (written)",
            "set sat (written)"
        ]
    );
    let manifest = manifest(&store);
    assert_eq!(manifest["manifest"], 1);
    let mut names = Vec::new();
    for entry in fs::read_dir(&store).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_string();
        if name == "manifest.json" {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(
            format!("{}.json", Digest::of_canonical(&text)),
            name,
            "a file's name is the digest of its bytes"
        );
        names.push(name);
    }
    names.sort();
    let mut named = vec![
        manifest["catalog"].as_str().unwrap().to_string(),
        manifest["families"]["sat"].as_str().unwrap().to_string(),
        manifest["sets"]["sat"].as_str().unwrap().to_string(),
    ];
    named.iter_mut().for_each(|digest| digest.push_str(".json"));
    named.sort();
    assert_eq!(names, named);

    // The same build again writes nothing and changes nothing.
    let again = morphc_in(&paired(), &["build", ".", "--out", store_arg], None);
    assert_eq!(
        artifacts(&again),
        [
            "catalog unchanged",
            "family sat unchanged",
            "set sat unchanged"
        ]
    );
    let summary = format!("; 0 new artifacts written to {store_arg}\n");
    assert!(stdout(&again).ends_with(&summary), "{}", stdout(&again));
}

#[test]
fn a_rebuild_keeps_unchanged_sets_and_refuses_a_breaking_catalog() {
    let dir = paired_copy("rebuild");
    let catalog = dir.join("defs/catalog.toml");
    let build = |extra: &[&str]| {
        let mut args = vec!["build", "defs", "--out", "store"];
        args.extend_from_slice(extra);
        morphc_in(&dir, &args, None)
    };
    let first = build(&[]);
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    let before = manifest(&dir.join("store"));

    edit(
        &catalog,
        "Main power bus voltage",
        "Main power bus voltage, 28 V nominal",
    );
    let compatible = build(&[]);
    assert_eq!(compatible.status.code(), Some(0), "{}", stderr(&compatible));
    assert_eq!(
        artifacts(&compatible),
        [
            "catalog changed (written)",
            "family sat unchanged",
            "set sat unchanged"
        ]
    );
    let after = manifest(&dir.join("store"));
    assert_eq!(after["sets"], before["sets"]);
    assert_ne!(after["catalog"], before["catalog"]);
    // The set still pins the first catalog, which the store keeps.
    let first_catalog = format!("{}.json", before["catalog"].as_str().unwrap());
    assert!(dir.join("store").join(first_catalog).is_file());

    // Removing a param breaks the catalog: sets can't keep their identity.
    edit(
        &catalog,
        "[catalog.params.\"eps.batt_temp\"]\ntype        = \"f64\"\nunit        = \"Cel\"\n\
         description = \"Battery temperature\"\n",
        "",
    );
    let breaking = build(&[]);
    let err = stderr(&breaking);
    assert_eq!(breaking.status.code(), Some(1), "{err}");
    assert!(err.contains("error[removed_param]"), "{err}");
    assert!(
        err.contains("note: the catalog isn't compatible with the one in store"),
        "{err}"
    );
    assert_eq!(
        manifest(&dir.join("store")),
        after,
        "a failed build leaves the store"
    );

    let fresh = build(&["--fresh"]);
    assert_eq!(fresh.status.code(), Some(0), "{}", stderr(&fresh));
    assert_eq!(
        artifacts(&fresh),
        [
            "catalog changed (written)",
            "family sat unchanged",
            "set sat changed (written)"
        ]
    );
}

#[test]
fn a_rebuild_into_a_new_store_brings_the_catalogs_kept_sets_pin() {
    let dir = paired_copy("previous");
    let first = morphc_in(&dir, &["build", "defs", "--out", "old"], None);
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    edit(
        &dir.join("defs/catalog.toml"),
        "Battery temperature",
        "Battery pack temperature",
    );
    let out = morphc_in(
        &dir,
        &["build", "defs", "--previous", "old", "--out", "new"],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        artifacts(&out),
        [
            "catalog changed (written)",
            "family sat unchanged (written)",
            "set sat unchanged (written)"
        ]
    );
    let old = manifest(&dir.join("old"));
    let pinned = format!("{}.json", old["catalog"].as_str().unwrap());
    assert!(dir.join("new").join(pinned).is_file());
    assert!(
        stdout(&out).ends_with("; 4 new artifacts written to new\n"),
        "the older catalog is counted: {}",
        stdout(&out)
    );
    // The new store reads back on its own.
    let again = morphc_in(&dir, &["build", "defs", "--out", "new"], None);
    assert_eq!(again.status.code(), Some(0), "{}", stderr(&again));
    assert!(
        artifacts(&again)
            .iter()
            .all(|row| row.ends_with("unchanged"))
    );
}

#[test]
fn a_fresh_build_shows_what_the_store_no_longer_names() {
    let dir = paired_copy("removed");
    let first = morphc_in(&dir, &["build", "defs", "--out", "store"], None);
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    let out = morphc_in(
        &dir,
        &["build", "defs/catalog.toml", "--out", "store", "--fresh"],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        artifacts(&out),
        [
            "catalog changed (written)",
            "family sat removed",
            "set sat removed"
        ]
    );
}

#[test]
fn a_damaged_store_stops_the_build() {
    let dir = paired_copy("damaged");
    let first = morphc_in(&dir, &["build", "defs", "--out", "store"], None);
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    let manifest = manifest(&dir.join("store"));
    let set = dir.join("store").join(format!(
        "{}.json",
        manifest["sets"]["sat"].as_str().unwrap()
    ));
    let catalog = dir
        .join("store")
        .join(format!("{}.json", manifest["catalog"].as_str().unwrap()));
    fs::copy(&set, &catalog).unwrap();
    let out = morphc_in(&dir, &["build", "defs", "--out", "store"], None);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("not the one its name says"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_store_beside_the_definitions_isnt_read_as_definitions() {
    let dir = paired_copy("store_inside");
    for _ in 0..2 {
        let out = morphc_in(&dir, &["build", "defs", "--out", "defs/store"], None);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    }
    let out = morphc_in(&dir, &["build", "defs/store"], None);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("defs/store is an artifact store, not definitions"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_bundle_on_stdin_builds() {
    let out = morphc_in(&paired(), &["build", "-"], Some(FULL_BUNDLE));
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains("ok: "), "{}", stdout(&out));
}

/// A release states the versions it reads and writes
/// (`spec/compatibility.md` §6): `--version` gives them, from the library
/// morphc is built with; `-V`, the release alone.
#[test]
fn the_version_states_what_morphc_reads_and_writes() {
    let release = env!("CARGO_PKG_VERSION");
    let out = morphc(&["--version"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        format!(
            "morphc {release} (MDL IR {}, store format {}, result format {})\n",
            IrVersion::CURRENT,
            store::Manifest::VERSION,
            runtime::FORMAT
        )
    );
    let out = morphc(&["-V"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), format!("morphc {release}\n"));
}

#[test]
fn what_morphc_cant_run_exits_2() {
    let cases: [(&[&str], &str); 8] = [
        (&["build", "README.md"], "isn't a definition file"),
        (&["build", "-", "-"], "`-` (stdin) is given twice"),
        (
            &["build", "sat.xml", "--import-alias", "bits:x:8"],
            "isn't a locator",
        ),
        (&["build", "nowhere"], "can't read nowhere"),
        (
            &["build", "catalog.toml", "--import-family", "x"],
            "the XTCE options apply to .xml inputs",
        ),
        (
            &["build", "sat.xml", "--import-alias", "serial"],
            "isn't a locator",
        ),
        (
            &["build", "sat.xml", "--import-alias", "bytes:0:2:HEX"],
            "isn't a locator",
        ),
        (
            &["build", "sat.xml", "--import-alias", "bytes:0:2"],
            "isn't a locator",
        ),
    ];
    let dir = scratch("cant_run");
    fs::write(dir.join("README.md"), "# not definitions\n").unwrap();
    fs::copy(paired().join("catalog.toml"), dir.join("catalog.toml")).unwrap();
    fs::copy(paired().join("sat.xml"), dir.join("sat.xml")).unwrap();
    for (args, message) in cases {
        let out = morphc_in(&dir, args, None);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(stderr(&out).contains(message), "{args:?}: {}", stderr(&out));
    }
    let usage = morphc_in(&dir, &["build", "catalog.toml", "--fresh"], None);
    assert_eq!(usage.status.code(), Some(2), "--fresh needs --out");
}

#[test]
fn a_directory_puts_hand_written_definitions_before_imports() {
    let dir = scratch("directory_order");
    let defs = dir.join("defs");
    fs::create_dir(&defs).unwrap();
    fs::copy(paired().join("sat.xml"), defs.join("a_sat.xml")).unwrap();
    fs::copy(paired().join("catalog.toml"), defs.join("z_catalog.toml")).unwrap();
    let out = morphc_in(&dir, &["build", "defs"], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stderr(&out)
            .contains("the earlier definition's \"Main power bus voltage\" takes precedence"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn files_are_found_by_extension_in_any_case_and_read_once() {
    let dir = scratch("extensions");
    let defs = dir.join("defs");
    fs::create_dir(&defs).unwrap();
    fs::copy(paired().join("catalog.toml"), defs.join("catalog.toml")).unwrap();
    fs::copy(paired().join("sat.xml"), defs.join("SAT.XML")).unwrap();
    let out = morphc_in(
        &dir,
        &["build", "defs", "defs/catalog.toml", "defs/SAT.XML"],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(artifacts(&out), ["catalog", "family sat", "set sat"]);
}

#[test]
fn stores_inside_the_definitions_are_left_out_and_other_manifests_arent_stores() {
    let dir = paired_copy("store_detection");
    let first = morphc_in(&dir, &["build", "defs", "--out", "store"], None);
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    // A store whose first build stopped before its manifest.
    let unfinished = dir.join("defs/unfinished");
    fs::create_dir(&unfinished).unwrap();
    let catalog = format!(
        "{}.json",
        manifest(&dir.join("store"))["catalog"].as_str().unwrap()
    );
    fs::copy(dir.join("store").join(&catalog), unfinished.join(&catalog)).unwrap();
    let out = morphc_in(&dir, &["build", "defs"], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    // Another tool's manifest doesn't make a store: its directory is read,
    // and the manifest with it, which isn't a bundle.
    let web = dir.join("defs/web");
    fs::create_dir(&web).unwrap();
    fs::write(web.join("manifest.json"), "{ \"name\": \"console\" }\n").unwrap();
    let out = morphc_in(&dir, &["build", "defs"], None);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("--> defs/web/manifest.json:1:1"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn an_out_that_is_an_input_directory_is_refused() {
    let dir = paired_copy("out_is_input");
    let out = morphc_in(&dir, &["build", "defs", "--out", "defs"], None);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("is an input directory"),
        "{}",
        stderr(&out)
    );
    assert!(!dir.join("defs/manifest.json").exists());
}

#[test]
fn fresh_replaces_a_damaged_manifest_but_not_one_of_another_version() {
    let dir = paired_copy("fresh_manifest");
    let first = morphc_in(&dir, &["build", "defs", "--out", "store"], None);
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    let path = dir.join("store/manifest.json");
    let good = fs::read_to_string(&path).unwrap();

    fs::write(&path, "{").unwrap();
    let rebuild = morphc_in(&dir, &["build", "defs", "--out", "store"], None);
    assert_eq!(rebuild.status.code(), Some(2));
    assert!(
        stderr(&rebuild).contains("(--fresh builds without it)"),
        "{}",
        stderr(&rebuild)
    );
    let fresh = morphc_in(&dir, &["build", "defs", "--out", "store", "--fresh"], None);
    assert_eq!(fresh.status.code(), Some(0), "{}", stderr(&fresh));
    assert!(stderr(&fresh).contains("isn't JSON"), "{}", stderr(&fresh));
    assert!(
        stderr(&fresh).contains("this build replaces it"),
        "{}",
        stderr(&fresh)
    );
    assert_eq!(artifacts(&fresh), ["catalog", "family sat", "set sat"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), good);

    let newer = good.replace("\"manifest\": 1", "\"manifest\": 2");
    fs::write(&path, &newer).unwrap();
    let refused = morphc_in(&dir, &["build", "defs", "--out", "store", "--fresh"], None);
    assert_eq!(refused.status.code(), Some(2));
    assert!(
        stderr(&refused).contains("manifest version 2"),
        "{}",
        stderr(&refused)
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), newer);

    let unknown = good.replace("\"manifest\": 1", "\"manifest\": 1,\n  \"owner\": \"ops\"");
    fs::write(&path, unknown).unwrap();
    let rebuild = morphc_in(&dir, &["build", "defs", "--out", "store"], None);
    assert_eq!(rebuild.status.code(), Some(2));
    assert!(
        stderr(&rebuild).contains("unknown field `owner`"),
        "{}",
        stderr(&rebuild)
    );
}

#[test]
fn a_build_continuing_another_store_is_shown_against_the_manifest_it_replaces() {
    let dir = paired_copy("lineage");
    let catalog = dir.join("defs/catalog.toml");
    let build = |args: &[&str]| morphc_in(&dir, args, None);
    for store in ["p", "o"] {
        let out = build(&["build", "defs", "--out", store]);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    }
    edit(&catalog, "Battery temperature", "Battery pack temperature");
    let later = build(&["build", "defs", "--out", "o"]);
    assert_eq!(later.status.code(), Some(0), "{}", stderr(&later));
    edit(&catalog, "Battery pack temperature", "Battery temperature");

    let out = build(&["build", "defs", "--previous", "p", "--out", "o"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        artifacts(&out),
        [
            "catalog changed",
            "family sat unchanged",
            "set sat unchanged"
        ]
    );
    assert!(
        stderr(&out).contains(
            "the manifest in o names another build; this one, continuing from p, replaces it"
        ),
        "{}",
        stderr(&out)
    );
}

#[test]
fn an_artifact_in_another_formatting_with_its_digest_is_kept() {
    let dir = paired_copy("formatting");
    let first = morphc_in(&dir, &["build", "defs", "--out", "store"], None);
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    let set = dir.join("store").join(format!(
        "{}.json",
        manifest(&dir.join("store"))["sets"]["sat"]
            .as_str()
            .unwrap()
    ));
    let value: Value = serde_json::from_str(&fs::read_to_string(&set).unwrap()).unwrap();
    let pretty = serde_json::to_string_pretty(&value).unwrap();
    fs::write(&set, &pretty).unwrap();
    let out = morphc_in(&dir, &["build", "defs", "--out", "store", "--fresh"], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(&set).unwrap(), pretty);
}

#[test]
fn json_output_reports_problems_and_failures_too() {
    let dir = paired_copy("json_failures");
    edit(
        &dir.join("defs/catalog.toml"),
        "unit        = \"V\"",
        "unit        = \"mV\"",
    );
    let problems = morphc_in(&dir, &["build", "defs", "--format", "json"], None);
    assert_eq!(problems.status.code(), Some(1));
    let report: Value = serde_json::from_str(&stdout(&problems)).unwrap();
    assert_eq!(report["report"], 3);
    assert_eq!(report["ok"], false);
    assert_eq!(report["build"], Value::Null);
    let error = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["severity"] == "error")
        .unwrap();
    assert_eq!(error["path"], "/catalog/params/eps.bus_voltage/unit");
    assert_eq!(error["context"], Value::Null);
    let location = &error["location"];
    assert_eq!(location["file"], "defs/sat.xml");
    assert!(location["start"].as_u64().unwrap() < location["end"].as_u64().unwrap());

    let failed = morphc_in(&dir, &["build", "nowhere", "--format", "json"], None);
    assert_eq!(failed.status.code(), Some(2));
    let report: Value = serde_json::from_str(&stdout(&failed)).unwrap();
    assert_eq!(report["ok"], false);
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("can't read nowhere")
    );
}

#[test]
fn help_groups_the_import_options_apart() {
    let help = stdout(&morphc(&["build", "--help"]));
    let (options, import) = help.split_once("XTCE import:").unwrap();
    for flag in [
        "--out",
        "--previous",
        "--fresh",
        "--all-warnings",
        "--format",
    ] {
        assert!(options.contains(flag), "{flag}: {help}");
        assert!(!import.contains(flag), "{flag}: {help}");
    }
    for flag in [
        "--import-family",
        "--import-set",
        "--import-alias",
        "--xtce-naming",
    ] {
        assert!(import.contains(flag), "{flag}: {help}");
    }
}

#[test]
fn a_reader_that_goes_away_doesnt_change_the_exit_code() {
    let dir = scratch("broken_pipe");
    let many = "<LongDescription>Left out</LongDescription>".repeat(3000);
    let xml = fs::read_to_string(paired().join("sat.xml"))
        .unwrap()
        .replace(
            "<IntegerParameterType name=\"Id\" signed=\"false\" shortDescription=\"Packet id\">",
            &format!("<IntegerParameterType name=\"Id\" signed=\"false\">{many}"),
        );
    fs::write(dir.join("sat.xml"), xml).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_morphc"))
        .current_dir(&dir)
        .args(["build", "sat.xml", "--format", "json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("morphc runs");
    // Far more than a pipe holds, so morphc is still writing when the
    // reader goes.
    drop(child.stdout.take());
    let out = child.wait_with_output().expect("morphc finishes");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[cfg(unix)]
#[test]
fn links_to_files_are_followed_and_links_to_directories_only_when_given() {
    use std::os::unix::fs::symlink;
    let dir = scratch("links");
    let vendor = dir.join("vendor");
    fs::create_dir(&vendor).unwrap();
    fs::copy(paired().join("sat.xml"), vendor.join("sat.xml")).unwrap();
    let defs = dir.join("defs");
    fs::create_dir(&defs).unwrap();
    fs::copy(paired().join("catalog.toml"), defs.join("catalog.toml")).unwrap();
    symlink(vendor.join("sat.xml"), defs.join("sat.xml")).unwrap();
    symlink(&vendor, defs.join("vendor_dir")).unwrap();

    let out = morphc_in(&dir, &["build", "defs"], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(artifacts(&out), ["catalog", "family sat", "set sat"]);
    // The linked file and its target are one file, read once.
    let twice = morphc_in(&dir, &["build", "defs", "vendor/sat.xml"], None);
    assert_eq!(stdout(&twice), stdout(&out));
    let given = morphc_in(
        &dir,
        &["build", "defs/catalog.toml", "defs/vendor_dir"],
        None,
    );
    assert_eq!(given.status.code(), Some(0), "{}", stderr(&given));
    assert_eq!(stdout(&given), stdout(&out));

    symlink(dir.join("gone.toml"), defs.join("gone.toml")).unwrap();
    let dangling = morphc_in(&dir, &["build", "defs"], None);
    assert_eq!(dangling.status.code(), Some(2));
    assert!(
        stderr(&dangling).contains("defs/gone.toml is a link to nothing"),
        "{}",
        stderr(&dangling)
    );
}

// ---- inspect --------------------------------------------------------------------

#[test]
fn an_import_reads_its_asset_id_from_bytes() {
    let dir = scratch("bytes_alias");
    fs::copy(paired().join("sat.xml"), dir.join("sat.xml")).unwrap();
    let alias = ["--import-alias", "bytes:16:4:hex"];
    let out = morphc_in(&dir, &[&["build", "sat.xml"][..], &alias].concat(), None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = morphc_in(&dir, &[&["inspect", "sat.xml"][..], &alias].concat(), None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("asset id: bytes 2..6 hex;"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn inspect_names_every_family_and_set_with_the_digests_build_gives() {
    let built = morphc(&["build", "."]);
    let overview = morphc(&["inspect", "."]);
    assert_eq!(overview.status.code(), Some(0), "{}", stderr(&overview));
    let text = stdout(&overview);
    let digest = |kind: &str| {
        stdout(&built)
            .lines()
            .find(|line| line.starts_with(kind))
            .and_then(|line| line.split_whitespace().find(|w| w.len() == 64))
            .unwrap()
            .to_string()
    };
    assert!(
        text.starts_with(&format!(
            "catalog  {}  4 params, 0 commands\n",
            digest("catalog ")
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!("family sat  {}\n", digest("family sat"))),
        "{text}"
    );
    assert!(
        text.contains("  binary, big-endian; asset id: fixed Sat; set chosen by binding\n"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "  set sat  {}  1 packet, 0 commands\n",
            digest("set sat")
        )),
        "{text}"
    );
}

/// A set's version typed as an integer (IR 2.7) is shown as the number it
/// is, and the text of the same digits in quotes; the JSON keeps the IR's
/// spelling of each.
#[test]
fn inspect_shows_a_typed_version_as_its_integer() {
    let dir = scratch("inspect_typed_version");
    fs::write(
        dir.join("web.toml"),
        r#"mdl_version = "2.7"

[catalog]

[[families]]
name = "web"
encoding = "json"
alias = { kind = "fixed", value = "web-1" }
version = { kind = "path", pointer = "/v" }

[[sets]]
name = "web_wide"
family = "web"
version = 9007199254740993

[[sets.packets]]
name = "P"

[[sets]]
name = "web_text"
family = "web"
version = "9007199254740993"

[[sets.packets]]
name = "P"
"#,
    )
    .unwrap();
    let overview = morphc_in(&dir, &["inspect", "web.toml"], None);
    assert_eq!(overview.status.code(), Some(0), "{}", stderr(&overview));
    let text = stdout(&overview);
    assert!(text.contains("set chosen by the version at"), "{text}");
    let line = |set: &str| {
        text.lines()
            .find(|line| line.starts_with(&format!("  set {set} ")))
            .unwrap_or_else(|| panic!("{text}"))
            .to_string()
    };
    assert!(
        line("web_wide").ends_with("  version 9007199254740993, 1 packet, 0 commands"),
        "{text}"
    );
    assert!(
        line("web_text").ends_with("  version \"9007199254740993\", 1 packet, 0 commands"),
        "{text}"
    );
    let sheet = morphc_in(&dir, &["inspect", "set", "web_wide", "web.toml"], None);
    assert!(
        stdout(&sheet).contains("\n  version 9007199254740993\n"),
        "{}",
        stdout(&sheet)
    );
    let sheet = morphc_in(&dir, &["inspect", "set", "web_text", "web.toml"], None);
    assert!(
        stdout(&sheet).contains("\n  version \"9007199254740993\"\n"),
        "{}",
        stdout(&sheet)
    );

    let json = morphc_in(&dir, &["inspect", "web.toml", "--format", "json"], None);
    let report: Value = serde_json::from_str(&stdout(&json)).unwrap();
    let sets = report["inspect"]["families"][0]["sets"].as_array().unwrap();
    let version = |name: &str| {
        sets.iter()
            .find(|set| set["name"] == name)
            .map(|set| set["version"].clone())
            .unwrap()
    };
    assert_eq!(
        version("web_wide"),
        serde_json::json!({ "integer": "9007199254740993" })
    );
    assert_eq!(version("web_text"), "9007199254740993");
}

/// What the vendor calls a packet, command packet, struct type or entry
/// (IR 2.5) is shown beside its name, and the JSON carries it in the set.
#[test]
fn inspect_shows_what_the_vendor_calls_things() {
    let dir = scratch("inspect_vendor_names");
    fs::write(
        dir.join("lab.toml"),
        r#"mdl_version = "2.5"

[catalog.commands."lab.set"]
arguments = [{ name = "level", type = "u64", range = { max = 255 } }]

[[families]]
name = "lab"
encoding = "binary"
byte_order = "big"
alias = { kind = "fixed", value = "L1" }

[[sets]]
name = "lab_v1"
family = "lab"

[sets.types.rec]
vendor_name = "Record"
entries = [{ kind = "field", name = "a", type = "uint", size_bits = 8, vendor_name = "A value" }]

[[sets.packets]]
name = "HK"
vendor_name = "Housekeeping"

[[sets.packets.entries]]
kind = "field"
name = "v"
type = "uint"
size_bits = 8
vendor_name = "Bus voltage"

[[sets.packets.entries]]
kind = "struct"
name = "r"
struct = "rec"

[[sets.commands]]
name = "SET"
vendor_name = "Set it"
canonical = "lab.set"

[[sets.commands.entries]]
kind = "field"
name = "op"
type = "uint"
size_bits = 8
value = 1

[[sets.commands.entries]]
kind = "field"
name = "level"
type = "uint"
size_bits = 8
argument = "level"
vendor_name = "Level (counts)"
"#,
    )
    .unwrap();
    let out = morphc_in(&dir, &["inspect", "set", "lab_v1", "lab.toml"], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    for shown in [
        "\npacket HK; vendor name Housekeeping\n",
        "\ncommand SET; vendor name Set it; encodes lab.set\n",
        "\ntype rec; vendor name Record\n",
    ] {
        assert!(text.contains(shown), "{shown:?} in {text}");
    }
    for (entry, vendor) in [
        ("v", "Bus voltage"),
        ("level", "Level (counts)"),
        ("a", "A value"),
    ] {
        let line = text
            .lines()
            .find(|line| line.split_whitespace().nth(2) == Some(entry))
            .unwrap_or_else(|| panic!("no line for {entry} in {text}"));
        assert!(line.ends_with(&format!("vendor name {vendor}")), "{line}");
    }

    let json = morphc_in(
        &dir,
        &["inspect", "set", "lab_v1", "lab.toml", "--format", "json"],
        None,
    );
    let report: Value = serde_json::from_str(&stdout(&json)).unwrap();
    let set = &report["inspect"]["set"];
    assert_eq!(set["packets"][0]["vendor_name"], "Housekeeping");
    assert_eq!(
        set["commands"][0]["entries"][1]["vendor_name"],
        "Level (counts)"
    );
}

#[test]
fn inspect_set_shows_where_each_entry_sits() {
    let out = morphc(&["inspect", "set", "sat", "."]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("  family sat: binary, big-endian\n"),
        "{text}"
    );
    assert!(text.contains("\npacket HK\n"), "{text}");
    assert!(
        text.contains(
            "  16   16    BusVoltage  uint16  eps.bus_voltage  unit V; linear scale 0.01 offset 0\n"
        ),
        "{text}"
    );

    let json = morphc(&["inspect", "set", "sat", ".", "--format", "json"]);
    let report: Value = serde_json::from_str(&stdout(&json)).unwrap();
    let inspect = &report["inspect"];
    assert_eq!(inspect["view"], "set");
    assert_eq!(inspect["set"]["packets"][0]["name"], "HK");
    let entries = inspect["layout"]["packets"][0]["entries"]
        .as_array()
        .unwrap();
    let starts: Vec<u64> = entries
        .iter()
        .map(|e| e["static_offset_bits"].as_u64().unwrap())
        .collect();
    assert_eq!(starts, [0, 8, 16]);
    assert_eq!(
        inspect["set"]["packets"][0]["entries"]
            .as_array()
            .unwrap()
            .len(),
        entries.len()
    );
}

/// A signed form other than two's complement is part of an entry's type.
#[test]
fn inspect_set_shows_signed_forms() {
    let out = morphc_in(
        &paired(),
        &["inspect", "set", "sink_v1", "-"],
        Some(FULL_BUNDLE),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("  32   16    trim     int16 sign-magnitude "),
        "{text}"
    );
    assert!(
        text.contains("  48   24    offsets  int8 ones' complement x 3"),
        "{text}"
    );
}

/// A checksum that names its own byte order shows it, as a field does.
#[test]
fn inspect_set_shows_a_checksums_own_byte_order() {
    let dir = scratch("inspect_checksum_order");
    let file = dir.join("impulse.toml");
    fs::write(
        &file,
        r#"mdl_version = "2.6"

[catalog]
params = {}

[[families]]
name = "impulse"
encoding = "binary"
byte_order = "big"
alias = { kind = "fixed", value = "S1" }

[[sets]]
name = "impulse_v1"
family = "impulse"

[[sets.packets]]
name = "HK"

[[sets.packets.entries]]
kind = "field"
name = "apid"
type = "uint"
size_bits = 16

[[sets.packets.entries]]
kind = "checksum"
name = "crc"
byte_order = "little"
algorithm = { kind = "crc", width = 32, poly = 79764919, init = 4294967295, reflect_in = true, reflect_out = true, xor_out = 4294967295 }
"#,
    )
    .unwrap();
    let out = morphc(&["inspect", "set", "impulse_v1", file.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("  16   32    crc    crc32 le"), "{text}");
}

/// A family that numbers bits from each byte's least significant says so
/// beside its byte order, and an align shows where it is and what it skips
/// (IR 2.6), as the kitchen sink's sink_uuid has both.
#[test]
fn inspect_shows_a_familys_bit_order_and_aligns() {
    let overview = morphc_in(&paired(), &["inspect", "-"], Some(FULL_BUNDLE));
    assert_eq!(overview.status.code(), Some(0), "{}", stderr(&overview));
    let text = stdout(&overview);
    assert!(
        text.contains("  binary, little-endian, lsb_first; asset id: bytes 0..16 uuid;"),
        "{text}"
    );
    assert!(
        text.contains("  binary, big-endian; asset id: bytes 1..5 hex;"),
        "{text}"
    );

    let set = morphc_in(
        &paired(),
        &["inspect", "set", "sink_uuid_v1", "-"],
        Some(FULL_BUNDLE),
    );
    assert_eq!(set.status.code(), Some(0), "{}", stderr(&set));
    let text = stdout(&set);
    assert!(
        text.contains("  family sink_uuid: binary, little-endian, lsb_first\n"),
        "{text}"
    );
    assert!(
        text.contains("  170  1     ok       bool\n  171  5     (align)  align\n"),
        "{text}"
    );

    let json = morphc_in(
        &paired(),
        &["inspect", "--format", "json", "-"],
        Some(FULL_BUNDLE),
    );
    assert_eq!(json.status.code(), Some(0), "{}", stderr(&json));
    let report: Value = serde_json::from_str(&stdout(&json)).unwrap();
    let bit_order = |name: &str| {
        let families = report["inspect"]["families"].as_array().unwrap();
        let family = families.iter().find(|family| family["name"] == name);
        family.unwrap()["bit_order"].clone()
    };
    assert_eq!(bit_order("sink_uuid"), "lsb_first");
    assert_eq!(bit_order("sink_bytes"), Value::Null);
}

/// A field's invalid_when (IR 2.6) shows beside its other notes: the
/// kitchen sink's stamp has no reading while mark is 0.
#[test]
fn inspect_set_shows_when_a_field_has_no_reading() {
    let out = morphc_in(
        &paired(),
        &["inspect", "set", "sink_v1", "-"],
        Some(FULL_BUNDLE),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains(
            "  48   160   stamp  string(20)  sink.stamp      time from RFC 3339 text; invalid when \
             mark == 0\n"
        ),
        "{text}"
    );
}

/// A piecewise conversion (IR 2.6) is shown segment by segment, as the
/// kitchen sink's trim has one.
#[test]
fn inspect_set_shows_a_piecewise_conversions_segments() {
    let out = morphc_in(
        &paired(),
        &["inspect", "set", "sink_v1", "-"],
        Some(FULL_BUNDLE),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains(
            "  piecewise (x < 0: linear scale 0.01 offset 0; 0 <= x <= 30000: polynomial 0 + 0.02*x)\n"
        ),
        "{text}"
    );
}

/// An array's line shows what its elements' raw values mean as a field's
/// does: the conversion, the inverse and the values that are no reading,
/// as the kitchen sink's temps have.
#[test]
fn inspect_set_shows_what_an_arrays_elements_mean() {
    let out = morphc_in(
        &paired(),
        &["inspect", "set", "sink_v1", "-"],
        Some(FULL_BUNDLE),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    let line = text
        .lines()
        .find(|line| line.contains("  sink.temps  unit Cel; spline"));
    assert!(
        line.is_some_and(|line| line.ends_with(
            "spline through 3 points; inverse piecewise (x <= 0: linear scale 1 offset 0; x > 0: \
             linear scale 0.8333333333333334 offset 0); invalid -128"
        )),
        "{text}"
    );
}

/// A composite's line lists the raw member values that together mean no
/// reading (IR 2.6), as the kitchen sink's velocity has.
#[test]
fn inspect_set_shows_a_composites_invalid_values() {
    let mut bundle: Value = serde_json::from_str(FULL_BUNDLE).unwrap();
    let out = |bundle: &Value| {
        let out = morphc_in(
            &paired(),
            &["inspect", "set", "sink_v1", "-"],
            Some(&bundle.to_string()),
        );
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        stdout(&out)
    };
    let text = out(&bundle);
    for line in [
        "  composite sink.velocity of ve, vn, vu in ENU; invalid (0, 0, 0)\n",
        "  composite nav.pos_ecef of lat, lon, alt in GEODETIC\n",
    ] {
        assert!(text.contains(line), "{text}");
    }
    let packets = bundle["sets"][5]["packets"].as_array_mut().unwrap();
    let mixed = packets.iter_mut().find(|p| p["name"] == "MIXED").unwrap();
    mixed["composites"][1]["invalid"] = json!([[0, 0, 0], [-1, -1, -1]]);
    let text = out(&bundle);
    assert!(
        text.contains("in ENU; invalid (0, 0, 0), (-1, -1, -1)\n"),
        "{text}"
    );
}

/// An array of arrays shows each count, its own first, and a count field
/// says which level it counts.
#[test]
fn inspect_set_shows_each_count_of_an_array_of_arrays() {
    let out = morphc_in(
        &paired(),
        &["inspect", "set", "sink_v1", "-"],
        Some(FULL_BUNDLE),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("  32   8        cols   uint8                        count of grid[]\n"),
        "{text}"
    );
    assert!(
        text.contains("  40   0..4080  grid   int8 x 2 x cols  sink.temps  unit Cel\n"),
        "{text}"
    );
}

/// A length a field holds (IR 2.5) shows with its packet, and the field
/// says what it holds; a command packet's length shows with it too.
#[test]
fn inspect_set_shows_packet_lengths() {
    let out = morphc_in(
        &paired(),
        &["inspect", "set", "sink_v1", "-"],
        Some(FULL_BUNDLE),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("packet FRAMED; length len * 2 + 6 bytes; identified by msg = 5\n"),
        "{text}"
    );
    assert!(
        text.contains("  32   16    len    uint16                      length of the packet\n"),
        "{text}"
    );
    assert!(
        text.contains(
            "command SYNC; encodes sink.sync; significance critical (Starts the link's sequence \
             again); exact 3 bytes; metadata msg = 9\n"
        ),
        "{text}"
    );
}

/// A command packet's significance shows in its header and each verifier
/// on a line of its own, in inspect and in what encode prints, and encode's
/// JSON report has them as the IR writes them (spec/api.md §3.2).
#[test]
fn inspect_and_encode_show_significance_and_verifiers() {
    let out = morphc_in(
        &paired(),
        &["inspect", "set", "sink_v1", "-"],
        Some(FULL_BUNDLE),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    let lines = [
        "command MARK; encodes sink.mark; significance distress; metadata msg = 9\n",
        "  verifier transferred_to_range: packet MIXED arrives, 0 to 1000 ms after release\n",
        "  verifier sent_from_range: sink.armed == true, 0 to 1000 ms after the last verifier \
         passed\n",
        "  verifier accepted \"ack\": packet MIXED arrives, 0 to 5000 ms after release\n",
        "  verifier complete: eps.bus_voltage >= 6.5 and (eps.mode != \"NOMINAL\" or sink.count \
         < 10), 0 to 30000.5 ms after the last verifier passed\n",
        "  verifier failed: eps.bus_current falls by 0.5 or more, 0 to 60000 ms after release\n",
    ];
    for line in lines {
        assert!(text.contains(line), "{line}\n{text}");
    }

    let dir = scratch("encode_significance");
    fs::write(dir.join("full.json"), FULL_BUNDLE).unwrap();
    let args = [
        "encode",
        "full.json",
        "--set",
        "sink_v1",
        "--command",
        "sink.sync",
        "--link",
        "seq=5",
    ];
    let out = morphc_in(&dir, &args, None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("  significance critical (Starts the link's sequence again)\n"),
        "{text}"
    );
    assert!(
        text.contains(
            "  verifier failed: eps.bus_current falls by 0.5 or more, 0 to 60000 ms after release\n"
        ),
        "{text}"
    );
    let mut json = args.to_vec();
    json.extend(["--format", "json"]);
    let report: Value = serde_json::from_str(&stdout(&morphc_in(&dir, &json, None))).unwrap();
    let packet = &report["encode"]["packet"];
    assert_eq!(
        packet["significance"],
        json!({ "level": "critical", "reason": "Starts the link's sequence again" })
    );
    assert_eq!(packet["verifiers"].as_array().map(Vec::len), Some(8));
    assert_eq!(
        packet["verifiers"][3],
        json!({ "stage": "accepted", "name": "ack",
                "description": "A mixed packet acknowledges it",
                "when": { "kind": "packet", "packet": "MIXED" },
                "window": { "start_ms": 0.0, "stop_ms": 5000.0, "relative_to": "release" } })
    );
}

#[test]
fn inspect_set_shows_ranges_counts_and_pointers() {
    let binary = morphc_in(
        &paired(),
        &["inspect", "set", "vendor_x_v2", "-"],
        Some(FULL_BUNDLE),
    );
    assert_eq!(binary.status.code(), Some(0), "{}", stderr(&binary));
    let text = stdout(&binary);
    assert!(
        text.contains("command LOAD_TABLE; encodes eps.load_table; metadata apid = 300\n"),
        "{text}"
    );
    assert!(
        text.contains("len     uint16             length of table\n"),
        "{text}"
    );
    assert!(
        text.contains("  32..524312  16         crc     crc16\n"),
        "{text}"
    );
    assert!(text.contains("  32   16    check   iso8473\n"), "{text}");

    let json = morphc_in(
        &paired(),
        &["inspect", "set", "vendor_j_v1", "-"],
        Some(FULL_BUNDLE),
    );
    assert_eq!(json.status.code(), Some(0), "{}", stderr(&json));
    let text = stdout(&json);
    assert!(text.contains("  family vendor_j: json\n"), "{text}");
    assert!(text.contains("  /cells  cells  struct cell[]\n"), "{text}");
    // A member that may be missing says so: a command's (IR 2.7) here.
    assert!(
        text.contains("  /args/delay  delay  float   delay_s       unit s; optional\n"),
        "{text}"
    );
    assert!(
        text.contains("  /args/mode   mode   string  mode\n"),
        "{text}"
    );

    let report: Value = serde_json::from_str(&stdout(&morphc_in(
        &paired(),
        &["inspect", "set", "vendor_j_v1", "-", "--format", "json"],
        Some(FULL_BUNDLE),
    )))
    .unwrap();
    assert_eq!(report["inspect"]["layout"], Value::Null);
    assert_eq!(report["inspect"]["encoding"], "json");
}

#[test]
fn inspect_describes_lengths_conditions_conversions_and_unfixed_starts() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/shapes");
    let out = morphc_in(&dir, &["inspect", "set", "s", "shapes.json"], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    let table = text.split_once("packet P\n").unwrap().1;
    assert_eq!(
        table,
        "  bit     size  entry  type                  maps to  notes
  0       8     n      uint8
  8       64    label  string(8, ..0x00)
  72      0     none   uint8 x 0                      when n == 0
  72*     16    v      uint16                a.v      polynomial 1 + 0.5*x + 2*x^2
  88*     8     flags  uint8                          when not (n == 0)
  88..96  0..   rest   uint8 x (to the end)  a.rest
  * starts there in every message, without a static position (decoding spec 5.2)
"
    );
    let overview = stdout(&morphc_in(&dir, &["inspect", "shapes.json"], None));
    assert!(overview.contains("asset id: bits 0..8;"), "{overview}");
}

#[test]
fn inspect_param_lists_every_entry_that_sends_it() {
    let out = morphc(&["inspect", "param", "eps.bus_voltage", "."]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        "param eps.bus_voltage  f64, V\n  Main power bus voltage\n  limits red low 24, red high \
         34\n\nsent by\n  set sat  packet HK  entry BusVoltage  (unit V; linear scale 0.01 \
         offset 0)\n"
    );
    let unsent = morphc(&["inspect", "param", "eps.batt_temp", "."]);
    assert!(
        stdout(&unsent).ends_with("\nno packet sends it\n"),
        "{}",
        stdout(&unsent)
    );
}

/// A range end past ±(2^53 - 1), which the IR writes as a decimal string,
/// is shown as the integer it is.
#[test]
fn inspect_command_shows_a_wide_range_end_as_its_integer() {
    let out = morphc_in(
        &paired(),
        &["inspect", "command", "sink.mark", "-"],
        Some(FULL_BUNDLE),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("    stamp  u64, range 1..1152921504606846975\n"),
        "{text}"
    );
}

/// The two-vendor fixture: one catalog command, sys.set_mode, whose
/// DETUMBLE mode vendor B's packet doesn't accept.
fn vendors() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/vendors")
}

/// Vendor A's FIRE requires pulse_ms (IR 2.3), so leaving it out is
/// refused there, while vendor B's, which doesn't encode it, sends the
/// catalog's default.
#[test]
fn a_packet_requires_its_own_arguments() {
    let fire = |set: &str, arguments: &[&str]| {
        let mut args = vec![
            "encode",
            "vendors.toml",
            "--set",
            set,
            "--command",
            "effector.fire",
            "--arg",
            "target_id=7",
        ];
        for argument in arguments {
            args.extend(["--arg", argument]);
        }
        morphc_in(&vendors(), &args, None)
    };
    let refused = fire("vendor_a", &[]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        stdout(&refused).contains(
            "error[missing_argument]: command effector.fire, argument pulse_ms: the set requires \
             it, so the catalog's default, 200, isn't sent"
        ),
        "{}",
        stdout(&refused)
    );
    let sent = fire("vendor_a", &["pulse_ms=500"]);
    assert!(
        stdout(&sent).contains("  payload 02000701f4\n"),
        "{}",
        stdout(&sent)
    );
    let defaulted = fire("vendor_b", &[]);
    assert!(
        stdout(&defaulted).contains("  payload 040700\n  defaulted pulse_ms\n"),
        "{}",
        stdout(&defaulted)
    );
    let inspected = morphc_in(
        &vendors(),
        &["inspect", "command", "effector.fire", "vendors.toml"],
        None,
    );
    assert!(
        stdout(&inspected).ends_with(
            "\nencoded by\n  set vendor_a  command FIRE  (target_id in target, pulse_ms in \
             pulse)\n    limits  pulse_ms  required\n  set vendor_b  command FIRE  (target_id \
             in tgt)\n"
        ),
        "{}",
        stdout(&inspected)
    );
}

#[test]
fn a_packet_accepts_only_its_own_states() {
    let set_mode = |set: &str, mode: &str| {
        morphc_in(
            &vendors(),
            &[
                "encode",
                "vendors.toml",
                "--set",
                set,
                "--command",
                "sys.set_mode",
                "--arg",
                &format!("mode={mode}"),
            ],
            None,
        )
    };
    // An encoding refused is the report, on stdout.
    let refused = set_mode("vendor_b", "DETUMBLE");
    assert!(!refused.status.success());
    assert!(
        stdout(&refused).contains(
            "error[unsupported_state]: command sys.set_mode, argument mode: the set doesn't \
             accept state \"DETUMBLE\"; it accepts \"SAFE\" and \"NOMINAL\""
        ),
        "{}",
        stdout(&refused)
    );
    let unknown = set_mode("vendor_b", "BOGUS");
    assert!(
        stdout(&unknown).contains("error[unknown_state]"),
        "{}",
        stdout(&unknown)
    );
    let sent = set_mode("vendor_b", "NOMINAL");
    assert!(
        stdout(&sent).contains("  payload 0301\n"),
        "{}",
        stdout(&sent)
    );
    let sent = set_mode("vendor_a", "DETUMBLE");
    assert!(
        stdout(&sent).contains("  payload 0102\n"),
        "{}",
        stdout(&sent)
    );
    // Inspect shows what each packet accepts before anyone sends it.
    let inspected = morphc_in(
        &vendors(),
        &["inspect", "command", "sys.set_mode", "vendors.toml"],
        None,
    );
    assert!(
        stdout(&inspected).ends_with(
            "\nencoded by\n  set vendor_a  command SET_MODE  (mode)\n  set vendor_b  command MODE  \
             (mode in md)\n    limits  mode  states SAFE NOMINAL\n"
        ),
        "{}",
        stdout(&inspected)
    );
    let json = morphc_in(
        &vendors(),
        &[
            "inspect",
            "command",
            "sys.set_mode",
            "vendors.toml",
            "--format",
            "json",
        ],
        None,
    );
    let json: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(
        json["inspect"]["packets"][1]["limits"],
        serde_json::json!({ "mode": { "states": ["SAFE", "NOMINAL"] } })
    );
}

#[test]
fn inspect_command_lists_every_packet_that_encodes_it() {
    let out = morphc_in(
        &paired(),
        &["inspect", "command", "eps.load_table", "-"],
        Some(FULL_BUNDLE),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("  arguments\n    table  bytes\n    slot  u64, range ..7, default 0\n"),
        "{text}"
    );
    assert!(
        text.ends_with("\nencoded by\n  set vendor_x_v2  command LOAD_TABLE  (slot, table)\n"),
        "{text}"
    );
    // A packet's own limits (IR 2.2) follow it.
    let set_mode = morphc_in(
        &paired(),
        &["inspect", "command", "eps.set_mode", "-"],
        Some(FULL_BUNDLE),
    );
    assert!(
        stdout(&set_mode).contains(
            "  set vendor_j_v1  command SET_MODE  (mode, delay_s in delay)\n    limits  delay_s  \
             min, range ..10, default 0\n"
        ),
        "{}",
        stdout(&set_mode)
    );
    let json = morphc_in(
        &paired(),
        &[
            "inspect",
            "command",
            "eps.load_table",
            "-",
            "--format",
            "json",
        ],
        Some(FULL_BUNDLE),
    );
    let report: Value = serde_json::from_str(&stdout(&json)).unwrap();
    let packet = &report["inspect"]["packets"][0];
    assert_eq!(packet["packet"], "LOAD_TABLE");
    assert_eq!(packet["arguments"][1]["argument"], "table");
}

#[test]
fn inspect_reads_a_stores_latest_build() {
    let dir = paired_copy("inspect_store");
    let first = morphc_in(&dir, &["build", "defs", "--out", "store"], None);
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    let before = manifest(&dir.join("store"));
    edit(
        &dir.join("defs/catalog.toml"),
        "Battery temperature",
        "Battery pack temperature",
    );
    let rebuild = morphc_in(&dir, &["build", "defs", "--out", "store"], None);
    assert_eq!(rebuild.status.code(), Some(0), "{}", stderr(&rebuild));

    let out = morphc_in(&dir, &["inspect", "store"], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    let after = manifest(&dir.join("store"));
    assert!(text.contains(after["catalog"].as_str().unwrap()), "{text}");
    assert!(
        text.contains(&format!(
            "    pins the older catalog {}\n",
            before["catalog"].as_str().unwrap()
        )),
        "{text}"
    );
    let param = morphc_in(&dir, &["inspect", "param", "eps.batt_temp", "store"], None);
    assert!(
        stdout(&param).contains("  Battery pack temperature\n"),
        "{}",
        stdout(&param)
    );

    let xtce = morphc_in(&dir, &["inspect", "store", "--import-family", "x"], None);
    assert_eq!(xtce.status.code(), Some(2));
    assert!(
        stderr(&xtce).contains("store is an artifact store"),
        "{}",
        stderr(&xtce)
    );
}

#[test]
fn inspect_reports_problems_and_unknown_names() {
    let dir = paired_copy("inspect_problems");
    let unknown = morphc_in(&dir, &["inspect", "set", "nope", "defs"], None);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(
        stderr(&unknown).contains("there's no set nope; the sets are sat"),
        "{}",
        stderr(&unknown)
    );
    let param = morphc_in(&dir, &["inspect", "param", "nope", "defs"], None);
    assert!(
        stderr(&param).contains("the catalog has no param nope"),
        "{}",
        stderr(&param)
    );

    edit(
        &dir.join("defs/catalog.toml"),
        "unit        = \"V\"",
        "unit        = \"mV\"",
    );
    let broken = morphc_in(&dir, &["inspect", "defs", "--format", "json"], None);
    assert_eq!(broken.status.code(), Some(1));
    let report: Value = serde_json::from_str(&stdout(&broken)).unwrap();
    assert_eq!(report["ok"], false);
    assert_eq!(report["inspect"], Value::Null);
}

#[test]
fn inspect_shows_definitions_as_a_store_of_them_would() {
    let dir = paired_copy("inspect_modes");
    let built = morphc_in(&dir, &["build", "defs", "--out", "store"], None);
    assert_eq!(built.status.code(), Some(0), "{}", stderr(&built));
    let full = scratch("inspect_modes_full");
    fs::write(full.join("full.json"), FULL_BUNDLE).unwrap();
    let stored = morphc_in(&full, &["build", "full.json", "--out", "store"], None);
    assert_eq!(stored.status.code(), Some(0), "{}", stderr(&stored));
    let json = |dir: &Path, args: &[&str]| -> Value {
        let mut args = args.to_vec();
        args.extend(["--format", "json"]);
        let out = morphc_in(dir, &args, None);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        serde_json::from_str::<Value>(&stdout(&out)).unwrap()["inspect"].clone()
    };
    assert_eq!(
        json(&dir, &["inspect", "set", "sat", "defs"]),
        json(&dir, &["inspect", "set", "sat", "store"])
    );
    // Packets come in name order either way, as the artifacts list them.
    for view in [&["inspect"][..], &["inspect", "set", "vendor_j_v1"]] {
        let mut defs = view.to_vec();
        defs.push("full.json");
        let mut store = view.to_vec();
        store.push("store");
        assert_eq!(json(&full, &defs), json(&full, &store), "{view:?}");
    }
}

#[test]
fn inspect_param_shows_a_composites_frame_and_conditions() {
    let out = morphc_in(
        &paired(),
        &["inspect", "param", "nav.pos_ecef", "-", "--format", "json"],
        Some(FULL_BUNDLE),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let composite = report["inspect"]["uses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|use_| use_["set"] == "vendor_x_v2")
        .unwrap();
    assert_eq!(composite["entry"], Value::Null);
    assert_eq!(
        composite["members"],
        serde_json::json!(["pos.x", "pos.y", "pos.z"])
    );
    assert_eq!(composite["frame"], "ECI_J2000");
    let text = stdout(&morphc_in(
        &paired(),
        &["inspect", "param", "nav.pos_ecef", "-"],
        Some(FULL_BUNDLE),
    ));
    assert!(
        text.contains("composite of pos.x, pos.y, pos.z  (in ECI_J2000)"),
        "{text}"
    );
}

#[test]
fn inspect_view_words_come_first() {
    let dir = paired_copy("view_words");
    for args in [
        &["inspect", "defs", "set", "sat"][..],
        &["inspect", "--all-warnings", "set", "sat", "defs"],
    ] {
        let out = morphc_in(&dir, args, None);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(
            stderr(&out)
                .contains("views come before the inputs (`morphc inspect set NAME INPUT...`)"),
            "{args:?}: {}",
            stderr(&out)
        );
    }
    // A directory named like a view.
    fs::rename(dir.join("defs"), dir.join("set")).unwrap();
    let word = morphc_in(&dir, &["inspect", "set"], None);
    assert_eq!(word.status.code(), Some(2));
    let path = morphc_in(&dir, &["inspect", "./set"], None);
    assert_eq!(path.status.code(), Some(0), "{}", stderr(&path));

    let unknown = morphc_in(
        &dir,
        &["inspect", "set", "nope", "./set", "--format", "json"],
        None,
    );
    assert_eq!(unknown.status.code(), Some(2));
    let report: Value = serde_json::from_str(&stdout(&unknown)).unwrap();
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("there's no set nope")
    );
    assert!(report.get("inspect").is_none());
}

// ---- decode ------------------------------------------------------------------------

fn examples(dir: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(dir)
}

/// EPS_HK as the library's example test builds it: CUC time 0,
/// spacecraft 101, 28410 mV, 2000 counts, NOMINAL.
const EPS_HK: &str = "000000000000 0065 6efa 07d0 01";

const BEACON_BINDINGS: &str = "mdl_version = \"2.0\"

[[binding]]
family = \"beacon\"
native_id = 7
asset = \"NODE-7\"
effective_from = \"2026-01-01T00:00:00Z\"
";

#[test]
fn decode_routes_identifies_and_gives_catalog_samples() {
    let mission = examples("toml");
    let args = [
        "decode",
        "mission",
        "--set",
        "ccsds_sat_v1",
        "--hex",
        EPS_HK,
        "--meta",
        "apid=100",
        "--time",
        "2026-06-01T12:00:31Z",
    ];
    let out = morphc_in(&mission, &args, None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    let (head, table) = text.split_once("  param").unwrap();
    assert!(
        head.starts_with(
            "set ccsds_sat_v1  packet EPS_HK  native id 101 (no bindings)\n  def_version "
        ),
        "{text}"
    );
    assert!(
        head.ends_with("  event time 1999-12-31T23:59:28Z\n"),
        "{text}"
    );
    assert_eq!(
        table,
        "            value    unit  from
  eps.bus_voltage  28.41    V     bus_mv
  eps.batt_temp    30.0     Cel   batt_temp_counts
  eps.mode         NOMINAL        mode
"
    );

    let mut json_args = args.to_vec();
    json_args.extend(["--format", "json"]);
    let report: Value =
        serde_json::from_str(&stdout(&morphc_in(&mission, &json_args, None))).unwrap();
    let message = &report["decode"]["messages"][0];
    assert_eq!(message["ok"], true);
    let telemetry = &message["telemetry"];
    assert_eq!(telemetry["asset"], "101");
    assert_eq!(telemetry["native_id"], 101);
    assert_eq!(telemetry["stand_in"], true);
    assert_eq!(telemetry["event_time"]["kind"], "at");
    assert!(
        telemetry["def_version"]
            .as_str()
            .unwrap()
            .parse::<Digest>()
            .is_ok()
    );
    assert_eq!(telemetry["samples"][0]["param"], "eps.bus_voltage");
    assert_eq!(telemetry["samples"][0]["value"], 28.41);
    assert_eq!(telemetry["samples"][0]["unit"], "V");
    assert_eq!(telemetry["samples"][2]["value"], "NOMINAL");
}

#[test]
fn decode_reads_json_payloads_and_shows_raw_entries() {
    let dir = scratch("decode_json");
    fs::write(
        dir.join("line.json"),
        r#"{"sat":"PX-7","ch":"BATT.T","v":212,"t":"2026-06-01T12:00:30.25Z"}"#,
    )
    .unwrap();
    let mission = examples("toml/mission");
    let mission_arg = mission.to_str().unwrap();
    let args = [
        "decode",
        mission_arg,
        "--family",
        "json_sat",
        "--payload",
        "line.json",
        "--raw",
        "--format",
        "json",
    ];
    let out = morphc_in(&dir, &args, None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let telemetry = &report["decode"]["messages"][0]["telemetry"];
    assert_eq!(telemetry["asset"], "PX-7");
    assert_eq!(telemetry["event_time"]["time"], "2026-06-01T12:00:30.25Z");
    let celsius = telemetry["samples"][0]["value"].as_f64().unwrap();
    assert!((celsius - 100.0).abs() < 1e-9, "{celsius}");
    assert_eq!(telemetry["record"]["v"].as_f64(), Some(212.0));
    assert_eq!(telemetry["engineering"][0]["path"], "v");
}

#[test]
fn decode_lines_reports_every_message_and_exits_1_when_one_fails() {
    let dir = scratch("decode_lines");
    fs::write(
        dir.join("capture.txt"),
        "# beacons\n0007016efa\n00 07 02 0b 19 00 fa\n\n0007\nzz\n",
    )
    .unwrap();
    fs::write(dir.join("bindings.toml"), BEACON_BINDINGS).unwrap();
    let defs = examples("toml/mixed_versions");
    let defs = defs.to_str().unwrap();
    let args = [
        "decode",
        defs,
        "--lines",
        "capture.txt",
        "--bindings",
        "bindings.toml",
        "--time",
        "2026-06-01T12:00:00Z",
    ];
    let out = morphc_in(&dir, &args, None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.starts_with("line 2: set beacon_v1  packet BEACON  asset NODE-7 (native id 7)\n"),
        "{text}"
    );
    assert!(
        text.contains("\nline 3: set beacon_v2  packet BEACON  asset NODE-7 (native id 7)\n"),
        "{text}"
    );
    assert!(
        text.contains("\nline 5: error[unreadable_locator]: "),
        "{text}"
    );
    assert!(
        text.contains("\nline 6: error[morphc.invalid_hex]: \"zz\" isn't a hex byte\n"),
        "{text}"
    );
    assert!(text.ends_with("\ndecoded 2 of 4 messages\n"), "{text}");

    let mut json = args.to_vec();
    json.extend(["--format", "json"]);
    let report: Value = serde_json::from_str(&stdout(&morphc_in(&dir, &json, None))).unwrap();
    assert_eq!(report["ok"], false);
    let lines: Vec<(u64, bool)> = report["decode"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["line"].as_u64().unwrap(), m["ok"].as_bool().unwrap()))
        .collect();
    assert_eq!(lines, [(2, true), (3, true), (5, false), (6, false)]);

    // Before the binding takes effect, the id is no asset.
    let early = morphc_in(
        &dir,
        &[
            "decode",
            defs,
            "--hex",
            "0007016efa",
            "--bindings",
            "bindings.toml",
            "--time",
            "2025-06-01T00:00:00Z",
        ],
        None,
    );
    assert_eq!(early.status.code(), Some(1));
    assert!(
        stdout(&early).starts_with("error[unknown_asset]: "),
        "{}",
        stdout(&early)
    );
}

#[test]
fn decode_refuses_bindings_that_dont_fit_the_build() {
    let dir = scratch("decode_bad_bindings");
    fs::write(
        dir.join("bindings.toml"),
        BEACON_BINDINGS.replace(
            "asset = \"NODE-7\"",
            "asset = \"NODE-7\"\nset = \"beacon_v1\"",
        ),
    )
    .unwrap();
    let defs = examples("toml/mixed_versions");
    let out = morphc_in(
        &dir,
        &[
            "decode",
            defs.to_str().unwrap(),
            "--hex",
            "0007016efa",
            "--bindings",
            "bindings.toml",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(
        err.contains("error[binding_set]: family beacon reads a layout version"),
        "{err}"
    );
    assert!(err.contains("= bindings.toml at /binding/0/set\n"), "{err}");
    let json = morphc_in(
        &dir,
        &[
            "decode",
            defs.to_str().unwrap(),
            "--hex",
            "0007016efa",
            "--bindings",
            "bindings.toml",
            "--format",
            "json",
        ],
        None,
    );
    let report: Value = serde_json::from_str(&stdout(&json)).unwrap();
    let problem = &report["diagnostics"][0];
    assert_eq!(problem["path"], "/binding/0/set");
    assert_eq!(problem["context"], "bindings.toml at /binding/0/set");
}

#[test]
fn decode_command_gives_the_command_and_its_arguments() {
    let dir = scratch("decode_command");
    fs::write(dir.join("full.json"), FULL_BUNDLE).unwrap();
    fs::write(
        dir.join("cmd.json"),
        r#"{"op":"set_mode","args":{"mode":"NOMINAL","delay":2.5}}"#,
    )
    .unwrap();
    let args = [
        "decode",
        "full.json",
        "--command",
        "--set",
        "vendor_j_v1",
        "--payload",
        "cmd.json",
    ];
    let out = morphc_in(&dir, &args, None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.starts_with("set vendor_j_v1  command SET_MODE  encodes eps.set_mode\n"),
        "{text}"
    );
    assert!(
        text.ends_with("  mode     NOMINAL\n  delay_s  2.5\n"),
        "{text}"
    );
    let mut json = args.to_vec();
    json.extend(["--format", "json"]);
    let report: Value = serde_json::from_str(&stdout(&morphc_in(&dir, &json, None))).unwrap();
    // The runtime API's decoded command (spec/api.md §3.5).
    let command = &report["decode"]["messages"][0]["command"];
    assert_eq!(command["family"], "vendor_j");
    assert_eq!(command["set"], "vendor_j_v1");
    assert_eq!(command["packet"], "SET_MODE");
    assert_eq!(command["command"], "eps.set_mode");
    assert_eq!(
        command["arguments"],
        serde_json::json!({ "mode": "NOMINAL", "delay_s": 2.5 })
    );
    assert_eq!(command["defaulted"], serde_json::json!([]));
    assert_eq!(command["target"], Value::Null);
}

#[test]
fn decode_against_a_store_uses_its_identities() {
    let dir = scratch("decode_store");
    let mission = examples("toml/mission");
    let built = morphc_in(
        &dir,
        &["build", mission.to_str().unwrap(), "--out", "store"],
        None,
    );
    assert_eq!(built.status.code(), Some(0), "{}", stderr(&built));
    let out = morphc_in(
        &dir,
        &[
            "decode",
            "store",
            "--set",
            "ccsds_sat_v1",
            "--hex",
            EPS_HK,
            "--meta",
            "apid=100",
            "--format",
            "json",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(
        report["decode"]["messages"][0]["telemetry"]["def_version"],
        manifest(&dir.join("store"))["sets"]["ccsds_sat_v1"]
    );
}

#[test]
fn decode_says_what_it_needs() {
    let dir = scratch("decode_needs");
    fs::write(dir.join("full.json"), FULL_BUNDLE).unwrap();
    fs::write(dir.join("bindings.toml"), BEACON_BINDINGS).unwrap();
    let mixed = examples("toml/mixed_versions");
    let mixed = mixed.to_str().unwrap();
    let cases: [(&[&str], &str); 8] = [
        (
            &["decode", "full.json", "--hex", "00"],
            "say which with --family or --set",
        ),
        (
            &["decode", "full.json", "--family", "vendor_j", "--hex", "00"],
            "the family is JSON",
        ),
        (
            &["decode", "full.json", "--set", "nope", "--hex", "00"],
            "there's no set nope",
        ),
        (
            &["decode", mixed, "--set", "beacon_v1", "--hex", "00"],
            "picks each message's set by its version, so --set beacon_v1 isn't used",
        ),
        (
            &[
                "decode",
                mixed,
                "--set",
                "beacon_v1",
                "--bindings",
                "bindings.toml",
                "--hex",
                "00",
            ],
            "with --bindings, each asset's binding names its set",
        ),
        (
            &["decode", "-", "--lines", "-"],
            "can't both come from stdin",
        ),
        (
            &["decode", mixed, "--hex", "0", "--meta", "apid"],
            "isn't NAME=VALUE",
        ),
        (
            &["decode", mixed, "--hex", "00", "--time", "noon"],
            "--time",
        ),
    ];
    for (args, message) in cases {
        let out = morphc_in(&dir, args, None);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
        assert!(stderr(&out).contains(message), "{args:?}: {}", stderr(&out));
    }
}

// ---- encode ------------------------------------------------------------------------

#[test]
fn encode_writes_the_bytes_the_library_pins() {
    let xtce = examples("xtce");
    let encode = |args: &[&str]| {
        let mut all = vec!["encode", "demosat.xml"];
        all.extend_from_slice(args);
        morphc_in(&xtce, &all, None)
    };
    let set_mode = encode(&[
        "--command",
        "eps.set_mode",
        "--arg",
        "mode=NOMINAL",
        "--arg",
        "delay=30",
    ]);
    assert_eq!(set_mode.status.code(), Some(0), "{}", stderr(&set_mode));
    let text = stdout(&set_mode);
    assert!(
        text.starts_with("set demosat  command SetMode  encodes eps.set_mode\n"),
        "{text}"
    );
    assert!(text.ends_with("  payload 1064c00000000102001e\n"), "{text}");

    let track = encode(&[
        "--command",
        "demosat.adcs.track",
        "--arg",
        "waypoints_azimuth=[100, 200]",
        "--arg",
        "waypoints_elevation=[10, 20]",
        "--format",
        "json",
    ]);
    let report: Value = serde_json::from_str(&stdout(&track)).unwrap();
    let packet = &report["encode"]["packet"];
    assert_eq!(packet["payload"], "1065c000000002020064000a00c80014");
    assert_eq!(packet["family"], "demosat");
    assert_eq!(packet["command"], "demosat.adcs.track");
    assert_eq!(packet["record"]["N"], 2);

    let defaulted = encode(&["--command", "eps.set_mode", "--arg", "mode=SAFE"]);
    assert!(
        stdout(&defaulted).ends_with("  payload 1064c000000001010000\n  defaulted delay\n"),
        "{}",
        stdout(&defaulted)
    );

    let late = encode(&[
        "--command",
        "demosat.eps.setcharge",
        "--arg",
        "current=5.01",
    ]);
    assert_eq!(late.status.code(), Some(1));
    assert!(
        stdout(&late)
            .starts_with("error[out_of_range]: command demosat.eps.setcharge, argument current: "),
        "{}",
        stdout(&late)
    );
    let uneven = encode(&[
        "--command",
        "demosat.adcs.track",
        "--arg",
        "waypoints_azimuth=[100, 200]",
        "--arg",
        "waypoints_elevation=[10]",
        "--format",
        "json",
    ]);
    assert_eq!(uneven.status.code(), Some(1));
    let report: Value = serde_json::from_str(&stdout(&uneven)).unwrap();
    assert_eq!(report["ok"], false);
    assert_eq!(report["encode"]["error"]["code"], "bad_count");
}

#[test]
fn encode_gives_the_metadata_and_decodes_back() {
    let dir = scratch("encode_round_trip");
    fs::write(dir.join("full.json"), FULL_BUNDLE).unwrap();
    let out = morphc_in(
        &dir,
        &[
            "encode",
            "full.json",
            "--set",
            "vendor_x_v2",
            "--command",
            "eps.load_table",
            "--arg",
            "table=c0ffee",
            "--arg",
            "slot=3",
            "--format",
            "json",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let packet = &report["encode"]["packet"];
    assert_eq!(packet["metadata"], serde_json::json!({ "apid": 300 }));
    assert_eq!(packet["deprecated"], Value::Null);
    let payload = packet["payload"].as_str().unwrap();
    assert!(payload.starts_with("0303"), "{payload}");

    let back = morphc_in(
        &dir,
        &[
            "decode",
            "full.json",
            "--command",
            "--set",
            "vendor_x_v2",
            "--hex",
            payload,
            "--meta",
            "apid=300",
            "--format",
            "json",
        ],
        None,
    );
    assert_eq!(back.status.code(), Some(0), "{}", stderr(&back));
    let report: Value = serde_json::from_str(&stdout(&back)).unwrap();
    let command = &report["decode"]["messages"][0]["command"];
    assert_eq!(
        command["arguments"],
        serde_json::json!({ "table": "c0ffee", "slot": 3 })
    );
    assert_eq!(command["defaulted"], serde_json::json!([]));

    let json = morphc_in(
        &dir,
        &[
            "encode",
            "full.json",
            "--set",
            "vendor_j_v1",
            "--command",
            "eps.set_mode",
            "--arg",
            "mode=SAFE",
            "--arg",
            "delay_s=2.5",
        ],
        None,
    );
    assert_eq!(json.status.code(), Some(0), "{}", stderr(&json));
    assert!(
        stdout(&json).contains(
            "  payload {\"args\":{\"delay\":2.5,\"mode\":\"SAFE\"},\"op\":\"set_mode\"}\n"
        ),
        "{}",
        stdout(&json)
    );
}

/// A telemetry packet encodes from its params' values, with its identify
/// key and its family's alias framed as metadata: the drone's SYS_STATUS
/// is the first message of the walkthrough's capture, byte for byte
/// (`examples/fleet/drone.jsonl`).
#[test]
fn encode_packet_writes_what_the_capture_holds() {
    let dir = examples("");
    let base = [
        "encode",
        "toml/mission",
        "xtce/demosat.xml",
        "--packet",
        "SYS_STATUS",
        "--from",
        "1",
        "--value",
        "eps.bus_voltage=15.2",
    ];
    let mut args = base.to_vec();
    args.extend(["--value", "eps.batt_remaining=76"]);
    let out = morphc_in(&dir, &args, None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).ends_with(
            "set drone_v1  packet SYS_STATUS  from native id 1\n  def_version \
             9cdb54d367681f74df4f0223c2b3cbbb8cbdd5909ca64839dc2dcfc8d7458617\n  payload \
             0000000000000000000000000000603b00000000000000000000000000004c\n  metadata msgid = \
             1, sysid = 1\n"
        ),
        "{}",
        stdout(&out)
    );
    args.extend(["--format", "json"]);
    let out = morphc_in(&dir, &args, None);
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(report["report"], 3);
    let telemetry = &report["encode"]["telemetry"];
    assert_eq!(telemetry["native_id"], 1);
    assert_eq!(
        telemetry["metadata"],
        serde_json::json!({ "msgid": 1, "sysid": 1 })
    );
    assert_eq!(
        telemetry["record"],
        serde_json::json!({ "voltage_battery": 15200, "battery_remaining": 76 })
    );

    // A value left out is the library's error, naming the entry.
    let out = morphc_in(&dir, &base, None);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stdout(&out).contains(
            "error[missing_value]: packet SYS_STATUS, battery_remaining: the message holds it, \
             and no value is given for it, raw or by param\n"
        ),
        "{}",
        stdout(&out)
    );
    // A raw value takes the place of a param's.
    let mut raw = base.to_vec();
    raw.extend(["--raw", "battery_remaining=76"]);
    let out = morphc_in(&dir, &raw, None);
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    // --value is for --packet.
    let out = morphc_in(
        &dir,
        &[
            "encode",
            "toml/mission",
            "--command",
            "eps.set_mode",
            "--value",
            "eps.mode=SAFE",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
}

/// The CUC time code is written from --at: 2026-06-01T12:00:00Z is
/// 833,630,437 s (0x31b030e5) on TAI from 2000-01-01, TAI being 37 s ahead
/// of UTC then, worked out apart from MDL. 28.5 V is 28,500 mV (0x6f54).
#[test]
fn encode_packet_writes_its_clock_from_the_event_time() {
    let dir = examples("");
    let base = [
        "encode",
        "toml/mission",
        "xtce/demosat.xml",
        "--set",
        "ccsds_sat_v1",
        "--packet",
        "EPS_HK",
        "--from",
        "7",
        "--value",
        "eps.bus_voltage=28.5",
        "--value",
        "eps.mode=NOMINAL",
        "--raw",
        "batt_temp_counts=1000",
    ];
    let mut args = base.to_vec();
    args.extend(["--at", "2026-06-01T12:00:00Z"]);
    let out = morphc_in(&dir, &args, None);
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    let text = stdout(&out);
    assert!(
        text.contains(
            "  payload 31b030e5000000076f5403e801\n  metadata apid = 100\n  event time \
             2026-06-01T12:00:00Z\n"
        ),
        "{text}"
    );
    args.extend(["--format", "json"]);
    let out = morphc_in(&dir, &args, None);
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(
        report["encode"]["telemetry"]["event_time"],
        serde_json::json!({ "kind": "at", "time": "2026-06-01T12:00:00Z" })
    );
    // Without it, nothing gives the time code.
    let out = morphc_in(&dir, &base, None);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stdout(&out).contains("error[missing_value]: packet EPS_HK, time:"),
        "{}",
        stdout(&out)
    );
    // --at is for --packet.
    let out = morphc_in(
        &dir,
        &[
            "encode",
            "toml/mission",
            "--command",
            "eps.set_mode",
            "--at",
            "2026-06-01T12:00:00Z",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
}

#[test]
fn encode_says_what_it_needs() {
    let dir = scratch("encode_needs");
    fs::write(dir.join("full.json"), FULL_BUNDLE).unwrap();
    let cases: [(&[&str], &str); 5] = [
        (
            &["encode", "full.json", "--command", "nope"],
            "the catalog has no command nope",
        ),
        (
            &["encode", "full.json", "--command", "eps.set_mode"],
            "encode command eps.set_mode; say which with --set",
        ),
        (
            &[
                "encode",
                "full.json",
                "--set",
                "vendor_x_v2",
                "--command",
                "eps.load_table",
                "--arg",
                "slot=x",
            ],
            "--arg slot: \"x\" isn't an unsigned integer",
        ),
        (
            &[
                "encode",
                "full.json",
                "--set",
                "vendor_x_v2",
                "--command",
                "eps.load_table",
                "--arg",
                "slot",
            ],
            "isn't NAME=VALUE",
        ),
        (
            &[
                "encode",
                "full.json",
                "--set",
                "nope",
                "--command",
                "eps.set_mode",
            ],
            "there's no set nope",
        ),
    ];
    for (args, message) in cases {
        let out = morphc_in(&dir, args, None);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
        assert!(stderr(&out).contains(message), "{args:?}: {}", stderr(&out));
    }
    let unknown = morphc_in(
        &dir,
        &[
            "encode",
            "full.json",
            "--set",
            "vendor_x_v2",
            "--command",
            "eps.load_table",
            "--arg",
            "table=00",
            "--arg",
            "volume=11",
        ],
        None,
    );
    assert_eq!(unknown.status.code(), Some(1), "{}", stderr(&unknown));
    assert!(
        stdout(&unknown).starts_with("error[unknown_argument]: "),
        "{}",
        stdout(&unknown)
    );
}

/// vendor_x_v2's HK: time 0, native id 42, 3000 counts (30 V), NOMINAL,
/// flags 1 (the position is there, the label isn't), two current samples,
/// position (1, 2, 3), an empty label length, and no blobs.
const VENDOR_X_HK: &str = "000000000000 002a 0bb8 01 01 02 03e8fc18 00000001 00000002 00000003 00";

#[test]
fn decode_records_carry_each_messages_own_metadata_and_time() {
    let dir = scratch("decode_records");
    fs::write(dir.join("full.json"), FULL_BUNDLE).unwrap();
    let hk = VENDOR_X_HK.replace(' ', "");
    fs::write(
        dir.join("capture.jsonl"),
        format!(
            "# two formats on one link\n\
             {{\"hex\": \"{hk}\", \"meta\": {{\"apid\": 100}}, \"time\": \"2026-06-01T12:00:00Z\"}}\n\
             {{\"hex\": \"{hk}\", \"meta\": {{\"apid\": 100, \"fmt\": 9}}}}\n\
             {{\"json\": {{}}}}\n\
             not json\n"
        ),
    )
    .unwrap();
    let args = [
        "decode",
        "full.json",
        "--family",
        "vendor_x",
        "--records",
        "capture.jsonl",
        "--meta",
        "fmt=2",
        "--raw",
        "--format",
        "json",
    ];
    let out = morphc_in(&dir, &args, None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let messages = report["decode"]["messages"].as_array().unwrap();
    let outcomes: Vec<(u64, Value)> = messages
        .iter()
        .map(|m| (m["line"].as_u64().unwrap(), m["error"]["code"].clone()))
        .collect();
    assert_eq!(
        outcomes,
        [
            (2, Value::Null),
            (3, Value::from("unknown_version")),
            (4, Value::from("morphc.invalid_record")),
            (5, Value::from("morphc.invalid_record")),
        ]
    );
    let telemetry = &messages[0]["telemetry"];
    assert_eq!(telemetry["set"], "vendor_x_v2");
    assert_eq!(telemetry["native_id"], 42);
    let samples = telemetry["samples"].as_array().unwrap();
    let value =
        |param: &str| samples.iter().find(|s| s["param"] == param).unwrap()["value"].clone();
    assert_eq!(value("eps.bus_voltage"), 30.0);
    assert_eq!(value("eps.mode"), "NOMINAL");
    assert_eq!(
        value("nav.pos_ecef"),
        serde_json::json!({ "frame": "ECI_J2000", "x": 1.0, "y": 2.0, "z": 3.0 })
    );
    let currents: Vec<(Value, Value)> = samples
        .iter()
        .filter(|s| s["param"] == "eps.bus_current")
        .map(|s| (s["index"].clone(), s["value"].clone()))
        .collect();
    assert_eq!(
        currents,
        [
            (Value::from(0), Value::from(1.0)),
            (Value::from(1), Value::from(-1.0))
        ]
    );
    assert_eq!(telemetry["record"]["blobs"], serde_json::json!([]));

    // For people, entries keep the packet's order and an empty array shows.
    let mut human = args.to_vec();
    human.truncate(human.len() - 2);
    let text = stdout(&morphc_in(&dir, &human, None));
    let entries = text.split_once("  entries\n").unwrap().1;
    let names: Vec<&str> = entries
        .lines()
        .skip(1)
        .take_while(|line| line.starts_with("  ") && !line.starts_with("  line"))
        .map(|line| line.split_whitespace().next().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "bus_counts",
            "mode",
            "flags",
            "n",
            "samples[0]",
            "samples[1]",
            "pos.x",
            "pos.y",
            "pos.z",
            "label_len",
            "blobs"
        ]
    );
    assert!(entries.contains("  blobs       []"), "{entries}");
}

#[test]
fn decode_lines_read_json_documents_for_a_json_family() {
    let dir = scratch("decode_json_lines");
    let mission = examples("toml/mission");
    fs::write(
        dir.join("capture.jsonl"),
        "{\"sat\":\"PX-7\",\"ch\":\"BATT.T\",\"v\":212,\"t\":\"2026-06-01T12:00:30.25Z\"}\n\
         {\"sat\":\"PX-7\",\"ch\":\"PWR.BUS.V\",\"v\":28400,\"t\":\"2026-06-01T12:00:31Z\"}\n",
    )
    .unwrap();
    let out = morphc_in(
        &dir,
        &[
            "decode",
            mission.to_str().unwrap(),
            "--family",
            "json_sat",
            "--lines",
            "capture.jsonl",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("line 2: set json_sat_v1  packet PWR_BUS_V  native id PX-7 (no bindings)\n"),
        "{text}"
    );
    assert!(
        text.contains("  eps.bus_voltage  28.4   V     v\n"),
        "{text}"
    );
    assert!(text.ends_with("decoded 2 of 2 messages\n"), "{text}");
}

#[test]
fn decode_command_refuses_bindings() {
    let dir = scratch("decode_command_bindings");
    fs::write(dir.join("full.json"), FULL_BUNDLE).unwrap();
    fs::write(dir.join("bindings.toml"), BEACON_BINDINGS).unwrap();
    let out = morphc_in(
        &dir,
        &[
            "decode",
            "full.json",
            "--command",
            "--set",
            "vendor_j_v1",
            "--bindings",
            "bindings.toml",
            "--hex",
            "00",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("command payloads are decoded with --set, not --bindings"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn encode_takes_arguments_as_decode_writes_them_and_reports_the_librarys_codes() {
    let xtce = examples("xtce");
    let encode = |args: &[&str]| {
        let mut all = vec!["encode", "demosat.xml"];
        all.extend_from_slice(args);
        morphc_in(&xtce, &all, None)
    };
    // Integers in lists as decimal text, as decode writes large ones.
    let track = encode(&[
        "--command",
        "demosat.adcs.track",
        "--arg",
        "waypoints_azimuth=[\"100\", 200]",
        "--arg",
        "waypoints_elevation=[10, \"20\"]",
    ]);
    assert!(
        stdout(&track).contains("  payload 1065c000000002020064000a00c80014\n"),
        "{}",
        stdout(&track)
    );
    let cases: [(&[&str], &str); 4] = [
        (
            &[
                "--command",
                "demosat.adcs.point",
                "--arg",
                "target=SUN",
                "--arg",
                "rate=NaN",
            ],
            "non_finite",
        ),
        (
            &[
                "--command",
                "eps.set_mode",
                "--arg",
                "mode=SAFE",
                "--arg",
                "mode=NOMINAL",
            ],
            "duplicate_argument",
        ),
        (
            &["--command", "eps.set_mode", "--arg", "mode=1"],
            "unknown_state",
        ),
        (
            &["--command", "eps.set_mode", "--arg", "mode=OFF"],
            "unknown_state",
        ),
    ];
    for (args, code) in cases {
        let out = encode(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {}", stderr(&out));
        assert!(
            stdout(&out).starts_with(&format!("error[{code}]: ")),
            "{args:?}: {}",
            stdout(&out)
        );
    }
}

/// vendor_j_v1's delay is an optional field (IR 2.7): a request that
/// leaves delay_s out writes no member, and decoding a payload without it
/// shows the default and says the payload doesn't hold it.
#[test]
fn an_optional_member_is_left_out_and_decodes_as_its_default() {
    let dir = scratch("optional_member");
    fs::write(dir.join("full.json"), FULL_BUNDLE).unwrap();
    let requests = concat!(
        r#"{"command":"eps.set_mode","set":"vendor_j_v1","arguments":{"mode":"SAFE"}}"#,
        "\n",
        r#"{"command":"eps.set_mode","set":"vendor_j_v1","arguments":{"mode":"SAFE","delay_s":0}}"#,
        "\n",
    );
    let encoded = morphc_in(
        &dir,
        &["encode", "full.json", "--requests", "-"],
        Some(requests),
    );
    assert_eq!(encoded.status.code(), Some(0), "{}", stderr(&encoded));
    let text = stdout(&encoded);
    let (left_out, given) = (
        r#"{"args":{"mode":"SAFE"},"op":"set_mode"}"#,
        r#"{"args":{"delay":0,"mode":"SAFE"},"op":"set_mode"}"#,
    );
    assert!(
        text.contains(&format!("  payload {left_out}\n  defaulted delay_s\n")),
        "{text}"
    );
    assert!(text.contains(&format!("  payload {given}\n\n")), "{text}");

    let decode = |payload: &str| {
        fs::write(dir.join("payload.json"), payload).unwrap();
        let out = morphc_in(
            &dir,
            &[
                "decode",
                "full.json",
                "--command",
                "--set",
                "vendor_j_v1",
                "--payload",
                "payload.json",
            ],
            None,
        );
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        stdout(&out)
    };
    let text = decode(left_out);
    assert!(
        text.contains("  delay_s  0.0   (default; the payload doesn't hold it)\n"),
        "{text}"
    );
    let text = decode(given);
    assert!(text.contains("  delay_s  0.0\n"), "{text}");
    assert!(!text.contains("default"), "{text}");
}

#[test]
fn encode_writes_the_target_only_where_a_packet_carries_it() {
    let dir = scratch("encode_target");
    fs::write(dir.join("full.json"), FULL_BUNDLE).unwrap();
    let carried = morphc_in(
        &dir,
        &[
            "encode",
            "full.json",
            "--set",
            "legacy_v1",
            "--command",
            "eps.set_mode",
            "--arg",
            "mode=NOMINAL",
            "--target",
            "SAT-9",
            "--format",
            "json",
        ],
        None,
    );
    assert_eq!(carried.status.code(), Some(0), "{}", stderr(&carried));
    let report: Value = serde_json::from_str(&stdout(&carried)).unwrap();
    assert_eq!(report["encode"]["packet"]["record"]["unit"], "SAT-9");

    // Decoded back, the target is where it's sent, and delay_s, which
    // legacy_v1 doesn't encode, has the catalog's default.
    let payload = report["encode"]["packet"]["payload"].as_str().unwrap();
    let decode = |format: &str| {
        let out = morphc_in(
            &dir,
            &[
                "decode",
                "full.json",
                "--command",
                "--set",
                "legacy_v1",
                "--hex",
                payload,
                "--format",
                format,
            ],
            None,
        );
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        stdout(&out)
    };
    let text = decode("human");
    assert!(
        text.contains("  delay_s  0.0      (default; the payload doesn't hold it)\n")
            && text.ends_with("  sent to SAT-9\n"),
        "{text}"
    );
    let report: Value = serde_json::from_str(&decode("json")).unwrap();
    let command = &report["decode"]["messages"][0]["command"];
    assert_eq!(
        command["arguments"],
        serde_json::json!({ "mode": "NOMINAL", "delay_s": 0.0 })
    );
    assert_eq!(command["defaulted"], serde_json::json!(["delay_s"]));
    assert_eq!(command["target"], "SAT-9");

    let nowhere = morphc_in(
        &dir,
        &[
            "encode",
            "full.json",
            "--set",
            "vendor_x_v2",
            "--command",
            "eps.set_mode",
            "--arg",
            "mode=SAFE",
            "--arg",
            "delay_s=0",
            "--target",
            "42",
        ],
        None,
    );
    assert_eq!(nowhere.status.code(), Some(2));
    assert!(
        stderr(&nowhere).contains("carries no asset id, so --target goes nowhere"),
        "{}",
        stderr(&nowhere)
    );

    // A native id is never empty (spec/api.md §1): empty text names no
    // target.
    let empty = morphc_in(
        &dir,
        &[
            "encode",
            "full.json",
            "--set",
            "legacy_v1",
            "--command",
            "eps.set_mode",
            "--arg",
            "mode=NOMINAL",
            "--target",
            "",
        ],
        None,
    );
    assert_eq!(empty.status.code(), Some(1), "{}", stderr(&empty));
    assert!(
        stdout(&empty).starts_with("error[missing_target]: ")
            && stdout(&empty).contains("empty text, which is no native id"),
        "{}",
        stdout(&empty)
    );

    let elsewhere = morphc_in(
        &dir,
        &[
            "encode",
            "full.json",
            "--set",
            "vendor_j_v2",
            "--command",
            "eps.set_mode",
            "--arg",
            "mode=SAFE",
        ],
        None,
    );
    assert_eq!(elsewhere.status.code(), Some(1));
    assert!(
        stdout(&elsewhere).starts_with("error[unknown_command]: "),
        "{}",
        stdout(&elsewhere)
    );
}

#[test]
fn encode_warns_about_a_deprecated_command_and_reads_bytes_with_separators() {
    let dir = scratch("encode_deprecated");
    let mut bundle: Value = serde_json::from_str(FULL_BUNDLE).unwrap();
    bundle["catalog"]["commands"]["eps.load_table"]["deprecated"] = Value::from("use eps.load");
    fs::write(dir.join("full.json"), bundle.to_string()).unwrap();
    let out = morphc_in(
        &dir,
        &[
            "encode",
            "full.json",
            "--set",
            "vendor_x_v2",
            "--command",
            "eps.load_table",
            "--arg",
            "table=0xc0 0xff ee",
            "--arg",
            "slot=1",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("  deprecated: use eps.load\n"),
        "{}",
        stdout(&out)
    );
    assert!(
        stderr(&out).contains(
            "warning[morphc.deprecated_command]: command eps.load_table is deprecated: use eps.load"
        ),
        "{}",
        stderr(&out)
    );
    let payload = stdout(&out)
        .lines()
        .find_map(|line| line.strip_prefix("  payload "))
        .unwrap()
        .to_string();
    assert!(payload.contains("c0ffee"), "{payload}");
}

#[test]
fn decode_records_take_a_json_payload_byte_for_byte_and_a_time_each() {
    let dir = scratch("decode_record_text");
    fs::write(dir.join("full.json"), FULL_BUNDLE).unwrap();
    // The payload as sent, with a duplicate key the decoder refuses; the
    // `json` convenience can't hold one, so it would hide it.
    let text = r#"{"ch":"THM","heater":1,"heater":2,"t":"2026-06-01T12:00:00Z"}"#;
    let record = serde_json::json!({ "text": text }).to_string();
    fs::write(dir.join("capture.jsonl"), format!("{record}\n")).unwrap();
    let out = morphc_in(
        &dir,
        &[
            "decode",
            "full.json",
            "--set",
            "vendor_j_v1",
            "--records",
            "capture.jsonl",
            "--meta",
            "x=1",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("line 1: error[invalid_json]: "),
        "{}",
        stdout(&out)
    );

    // Each record's time decides its binding.
    fs::write(dir.join("bindings.toml"), BEACON_BINDINGS).unwrap();
    fs::write(
        dir.join("beacons.jsonl"),
        "{\"hex\": \"0007016efa\", \"time\": \"2025-12-31T23:59:59Z\"}\n\
         {\"hex\": \"0007016efa\", \"time\": \"2026-01-01T00:00:00Z\"}\n",
    )
    .unwrap();
    let mixed = examples("toml/mixed_versions");
    let out = morphc_in(
        &dir,
        &[
            "decode",
            mixed.to_str().unwrap(),
            "--records",
            "beacons.jsonl",
            "--bindings",
            "bindings.toml",
        ],
        None,
    );
    let text = stdout(&out);
    assert!(text.starts_with("line 1: error[unknown_asset]: "), "{text}");
    assert!(
        text.contains("\nline 2: set beacon_v1  packet BEACON  asset NODE-7 (native id 7)\n"),
        "{text}"
    );
}

// ---- build files ---------------------------------------------------------------------

/// A project with a TOML catalog and two XTCE systems, each its own
/// import in the build file.
fn project(test: &str) -> PathBuf {
    let dir = scratch(test);
    let defs = dir.join("defs");
    fs::create_dir_all(defs.join("vendors")).unwrap();
    copy_file(
        &examples("toml/mission/catalog.toml"),
        &defs.join("catalog.toml"),
    );
    copy_file(
        &examples("xtce/demosat.xml"),
        &defs.join("vendors/demosat.xml"),
    );
    copy_file(
        &examples("xtce/imager.xml"),
        &defs.join("vendors/imager.xml"),
    );
    fs::write(
        defs.join("morphc.toml"),
        "[[input]]\npath = \"catalog.toml\"\n\n\
         [[input]]\npath = \"vendors/demosat.xml\"\n\n\
         [[input]]\npath = \"vendors/imager.xml\"\nfamily = \"camera\"\nnaming = \"qualified\"\n",
    )
    .unwrap();
    dir
}

fn copy_file(from: &Path, to: &Path) {
    fs::copy(from, to).unwrap();
}

#[test]
fn a_build_file_imports_each_xtce_input_as_a_family() {
    let dir = project("buildfile_imports");
    let out = morphc_in(&dir, &["build", "-c", "defs/morphc.toml"], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let rows = artifacts(&out);
    assert!(rows.contains(&"family camera".to_string()), "{rows:?}");
    assert!(rows.contains(&"family demosat".to_string()), "{rows:?}");
    // Paths are relative to the build file, and the file names it.
    assert!(
        stderr(&out).contains("--> defs/vendors/demosat.xml:"),
        "{}",
        stderr(&out)
    );

    // On the command line, every XTCE document is one import: one family,
    // whose single set holds both vendors' packets, which collide.
    let flat = morphc_in(
        &dir,
        &[
            "build",
            "defs/catalog.toml",
            "defs/vendors/demosat.xml",
            "defs/vendors/imager.xml",
        ],
        None,
    );
    assert_eq!(flat.status.code(), Some(1), "{}", stderr(&flat));
    assert!(
        stderr(&flat).contains("error[ambiguous_identify]"),
        "{}",
        stderr(&flat)
    );

    // inspect, decode and encode read it too.
    let inspect = morphc_in(&dir, &["inspect", "-c", "defs/morphc.toml"], None);
    assert_eq!(inspect.status.code(), Some(0), "{}", stderr(&inspect));
    assert!(
        stdout(&inspect).contains("\nfamily camera  "),
        "{}",
        stdout(&inspect)
    );
}

#[test]
fn a_build_file_names_the_alias_namespaces_an_input_reads() {
    let dir = project("buildfile_namespaces");
    let defs = dir.join("defs");
    let build_file = defs.join("morphc.toml");
    edit(
        &build_file,
        "path = \"catalog.toml\"\n",
        "path = \"catalog.toml\"\ncatalog = \"owner\"\n",
    );
    // The vendor's alias, misspelt, in a namespace of its own.
    edit(
        &defs.join("vendors/demosat.xml"),
        "nameSpace=\"MDL\" alias=\"eps.batt_temp\"",
        "nameSpace=\"OPS\" alias=\"eps.bat_temp\"",
    );
    let build = || {
        morphc_in(
            &dir,
            &["build", "-c", "defs/morphc.toml", "--all-warnings"],
            None,
        )
    };

    // By default, an import reads MDL's aliases alone.
    let out = build();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stderr(&out).contains(
            "warning[xtce.ignored]: aliases in OPS aren't imported: the import reads only the \
             MDL namespace"
        ),
        "{}",
        stderr(&out)
    );

    // Named, OPS is read first, and its alias maps onto the owner's names.
    edit(
        &build_file,
        "path = \"vendors/demosat.xml\"\n",
        "path = \"vendors/demosat.xml\"\nalias_namespaces = [\"OPS\", \"MDL\"]\n",
    );
    let typo = build();
    assert_eq!(typo.status.code(), Some(1), "{}", stderr(&typo));
    assert!(
        stderr(&typo).contains(
            "error[unknown_canonical]: param eps.bat_temp isn't in the catalog; did you mean \
             eps.batt_temp?\n   --> defs/vendors/demosat.xml:"
        ),
        "{}",
        stderr(&typo)
    );
    edit(
        &defs.join("vendors/demosat.xml"),
        "alias=\"eps.bat_temp\"",
        "alias=\"eps.batt_temp\"",
    );
    let out = build();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(!stderr(&out).contains("aliases in OPS"), "{}", stderr(&out));

    // A list the import couldn't read is the build file's.
    let named = "alias_namespaces = [\"OPS\", \"MDL\"]";
    for (list, problem) in [
        (
            "alias_namespaces = []",
            "gives alias_namespaces naming none; give at least one, or leave it out for MDL \
             alone",
        ),
        (
            "alias_namespaces = [\"OPS\", \"\"]",
            "gives an empty alias namespace",
        ),
        (
            "alias_namespaces = [\"OPS\", \"MDL\", \"OPS\"]",
            "names alias namespace OPS twice",
        ),
        (
            "alias_namespaces = [\"OPS\", \" \"]",
            "gives an empty alias namespace",
        ),
        (
            "alias_namespaces = [\"OPS\", \"MDL \"]",
            "gives alias namespace \"MDL \" with whitespace at an end; namespaces compare \
             exactly",
        ),
    ] {
        edit(&build_file, named, list);
        let out = build();
        assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
        assert!(
            stderr(&out).contains(&format!(
                "error[morphc.build_file]: input vendors/demosat.xml {problem}\n"
            )),
            "{}",
            stderr(&out)
        );
        edit(&build_file, list, named);
    }

    // It's an import option, for XTCE documents.
    edit(
        &build_file,
        "catalog = \"owner\"\n",
        "catalog = \"owner\"\nalias_namespaces = [\"OPS\"]\n",
    );
    let out = build();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("input defs/catalog.toml has import options but no .xml files"),
        "{}",
        stderr(&out)
    );
}

/// A vendor's command that means DemoSat's own SetHeater, which only the
/// DemoSat import defines.
const AUX_HEATER: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<SpaceSystem name="Aux" xmlns="http://www.omg.org/spec/XTCE/20180204">
  <CommandMetaData>
    <ArgumentTypeSet>
      <BooleanArgumentType name="Flag"><IntegerDataEncoding sizeInBits="8"/></BooleanArgumentType>
      <IntegerArgumentType name="Minutes" signed="false">
        <UnitSet><Unit>min</Unit></UnitSet>
        <IntegerDataEncoding sizeInBits="16"/>
      </IntegerArgumentType>
    </ArgumentTypeSet>
    <MetaCommandSet>
      <MetaCommand name="Heat">
        <AliasSet><Alias nameSpace="MDL" alias="demosat.eps.setheater"/></AliasSet>
        <ArgumentList>
          <Argument name="on" argumentTypeRef="Flag"/>
          <Argument name="minutes" argumentTypeRef="Minutes"/>
        </ArgumentList>
        <CommandContainer name="Heat"><EntryList>
          <FixedValueEntry name="Op" binaryValue="09" sizeInBits="8"/>
          <ArgumentRefEntry argumentRef="on"/>
          <ArgumentRefEntry argumentRef="minutes"/>
        </EntryList></CommandContainer>
      </MetaCommand>
    </MetaCommandSet>
  </CommandMetaData>
</SpaceSystem>
"#;

/// An owner's refer namespaces: its items with an alias there are
/// another owner's, mapped as a referring input maps them, and it defines
/// and owns the rest, which the referring inputs can map onto in turn,
/// wherever the inputs are listed.
#[test]
fn a_build_file_names_the_refer_namespaces_of_an_owner() {
    let dir = project("buildfile_refer");
    let defs = dir.join("defs");
    let build_file = defs.join("morphc.toml");
    edit(
        &build_file,
        "path = \"catalog.toml\"\n",
        "path = \"catalog.toml\"\ncatalog = \"owner\"\n",
    );
    let build = |store: &str| {
        morphc_in(
            &dir,
            &["build", "-c", "defs/morphc.toml", "-o", store, "--fresh"],
            None,
        )
    };
    let set_of = |store: &str| -> (Value, Value) {
        let store = dir.join(store);
        let manifest = manifest(&store);
        let artifact = |digest: &Value| -> Value {
            let path = store.join(format!("{}.json", digest.as_str().unwrap()));
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
        };
        (
            artifact(&manifest["catalog"])["catalog"].clone(),
            artifact(&manifest["sets"]["demosat"])["set"].clone(),
        )
    };
    let named = |items: &Value, name: &str| -> Value {
        items
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == name)
            .cloned()
            .unwrap()
    };

    // Referring throughout, the vendor's unaliased items have no names.
    let out = build("refer");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let (refer_catalog, refer_set) = set_of("refer");
    assert!(refer_catalog["params"].get("demosat.eps.uptime").is_none());

    // Owning its catalog but for MDL's aliases, it defines them, and the
    // inputs listed before it map onto them: the imager's clock, and a
    // vendor's command, whose packet requires the argument the command
    // gives a default, which it can only say knowing the command.
    fs::write(defs.join("vendors/aux.xml"), AUX_HEATER).unwrap();
    let aux = "[[input]]\npath = \"vendors/aux.xml\"\n";
    let text = fs::read_to_string(&build_file).unwrap();
    let demosat = "[[input]]\npath = \"vendors/demosat.xml\"\n";
    let imager = "[[input]]\npath = \"vendors/imager.xml\"\nfamily = \"camera\"\n\
                  naming = \"qualified\"\n";
    assert!(text.contains(demosat) && text.contains(imager), "{text}");
    let mixed = "catalog = \"owner\"\nalias_namespaces = [\"VENDOR\"]\n\
                 refer_namespaces = [\"MDL\"]\n";
    let clock = "aliases = { parameters = { \"/Imager/Time\" = \"demosat.eps.uptime\" } }\n";
    let rest = text.replace(demosat, "").replace(imager, "");
    fs::write(
        &build_file,
        format!("{aux}\n{imager}{clock}\n{demosat}{mixed}\n{rest}"),
    )
    .unwrap();
    let out = build("mixed");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(!stderr(&out).contains("overridden"), "{}", stderr(&out));
    let (catalog, set) = set_of("mixed");
    // The owner's names stand as the catalog file gives them, and the
    // vendor's own join them.
    assert_eq!(
        catalog["commands"]["eps.set_mode"],
        refer_catalog["commands"]["eps.set_mode"]
    );
    assert_eq!(
        catalog["params"]["eps.bus_voltage"],
        refer_catalog["params"]["eps.bus_voltage"]
    );
    assert_eq!(catalog["params"]["demosat.eps.uptime"]["type"], "u64");
    assert!(catalog["commands"].get("demosat.eps.setheater").is_some());
    // What refers is mapped as the referring input mapped it.
    assert_eq!(
        named(&set["commands"], "SetMode"),
        named(&refer_set["commands"], "SetMode")
    );
    let hk = |set: &Value| named(&set["packets"], "EPS_HK")["entries"].clone();
    for field in ["BattTemp", "BusVoltage"] {
        assert_eq!(named(&hk(&set), field), named(&hk(&refer_set), field));
    }
    assert_eq!(
        named(&hk(&set), "Uptime")["canonical"],
        "demosat.eps.uptime"
    );
    assert!(named(&hk(&refer_set), "Uptime").get("canonical").is_none());
    let camera = manifest(&dir.join("mixed"));
    let camera = &camera["sets"]["camera"];
    let camera: Value = serde_json::from_str(
        &fs::read_to_string(dir.join(format!("mixed/{}.json", camera.as_str().unwrap()))).unwrap(),
    )
    .unwrap();
    assert!(
        camera
            .to_string()
            .contains("\"canonical\":\"demosat.eps.uptime\""),
        "{camera}"
    );
    let aux = manifest(&dir.join("mixed"));
    let aux = &aux["sets"]["aux"];
    let aux: Value = serde_json::from_str(
        &fs::read_to_string(dir.join(format!("mixed/{}.json", aux.as_str().unwrap()))).unwrap(),
    )
    .unwrap();
    let heat = &aux["set"]["commands"][0];
    assert_eq!(heat["canonical"], "demosat.eps.setheater");
    assert_eq!(
        heat["arguments"],
        serde_json::json!({ "on": { "required": true } })
    );

    // An alias there names another owner's item: a misspelt one fails at
    // the alias, and the advice about references between documents isn't
    // given for it.
    let vendor = defs.join("vendors/demosat.xml");
    edit(&vendor, "alias=\"eps.batt_temp\"", "alias=\"eps.bat_temp\"");
    let typo = build("mixed");
    assert_eq!(typo.status.code(), Some(1), "{}", stderr(&typo));
    assert!(
        stderr(&typo).contains(
            "error[xtce.catalog]: the alias names param eps.bat_temp, which the catalog the import \
             is given doesn't have: an alias in a refer namespace names a param of an input read \
             before this one; did you mean eps.batt_temp?\n   --> defs/vendors/demosat.xml:"
        ),
        "{}",
        stderr(&typo)
    );
    assert!(
        !stderr(&typo).contains("references between XTCE documents"),
        "{}",
        stderr(&typo)
    );
    edit(&vendor, "alias=\"eps.bat_temp\"", "alias=\"eps.batt_temp\"");

    // While an input it's read after has problems, it waits: that input
    // may define the names its aliases give.
    let catalog = defs.join("catalog.toml");
    let whole = fs::read_to_string(&catalog).unwrap();
    fs::write(&catalog, format!("{whole}\noops = = 1\n")).unwrap();
    let broken = build("mixed");
    assert_eq!(broken.status.code(), Some(1), "{}", stderr(&broken));
    assert!(
        stderr(&broken).contains(
            "note: not read yet, since an input that didn't read may define the names their \
             refer namespaces give: defs/vendors/demosat.xml\n"
        ) && !stderr(&broken).contains("xtce.catalog"),
        "{}",
        stderr(&broken)
    );
    fs::write(&catalog, whole).unwrap();

    // A list the import couldn't follow is the build file's.
    let given = "refer_namespaces = [\"MDL\"]";
    for (list, problem) in [
        (
            "refer_namespaces = []",
            "gives refer_namespaces naming none; leave it out to name none",
        ),
        (
            "refer_namespaces = [\"MDL\", \"\"]",
            "gives an empty refer namespace",
        ),
        (
            "refer_namespaces = [\"MDL\", \"OPS\", \"MDL\"]",
            "names refer namespace MDL twice",
        ),
        (
            "refer_namespaces = [\"MDL \"]",
            "gives refer namespace \"MDL \" with whitespace at an end; namespaces compare \
             exactly",
        ),
        (
            "refer_namespaces = [\"MDL\", \"VENDOR\"]",
            "names VENDOR as an alias namespace and a refer namespace; an alias there names an \
             item the input defines, or another owner's, not both",
        ),
    ] {
        edit(&build_file, given, list);
        let out = build("mixed");
        assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
        assert!(
            stderr(&out).contains(&format!(
                "error[morphc.build_file]: input vendors/demosat.xml {problem}\n"
            )),
            "{}",
            stderr(&out)
        );
        edit(&build_file, list, given);
    }
    // It's an import option, for XTCE documents.
    edit(
        &build_file,
        "path = \"catalog.toml\"\ncatalog = \"owner\"\n",
        "path = \"catalog.toml\"\ncatalog = \"owner\"\nrefer_namespaces = [\"OPS\"]\n",
    );
    let out = build("mixed");
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("input defs/catalog.toml has import options but no .xml files"),
        "{}",
        stderr(&out)
    );
    edit(&build_file, "refer_namespaces = [\"OPS\"]\n", "");
    // MDL is the alias namespace of an input that names none.
    edit(&build_file, "alias_namespaces = [\"VENDOR\"]\n", "");
    let out = build("mixed");
    assert!(
        stderr(&out).contains(
            "input vendors/demosat.xml names MDL as an alias namespace and a refer namespace"
        ),
        "{}",
        stderr(&out)
    );
    // They're an owner's: an input that owns nothing refers throughout
    // where another owns the catalog, and defines throughout where none
    // does.
    edit(
        &build_file,
        "catalog = \"owner\"\nrefer_namespaces",
        "refer_namespaces",
    );
    let out = build("mixed");
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains(
            "error[morphc.build_file]: input vendors/demosat.xml gives refer_namespaces, which \
             are for an input that owns the catalog (catalog = \"owner\")"
        ),
        "{}",
        stderr(&out)
    );
}

/// An alias in a refer namespace names an item of an owner that has no
/// refer namespaces, an XTCE one as much as a TOML one, wherever it's
/// listed; two owners that have them don't read each other's names.
#[test]
fn an_owners_refer_namespaces_name_the_owners_that_have_none() {
    let dir = project("buildfile_refer_owners");
    let defs = dir.join("defs");
    // DemoSat's uptime is the imager's clock, the vendor says.
    edit(
        &defs.join("vendors/demosat.xml"),
        "<Parameter name=\"Uptime\" parameterTypeRef=\"UptimeType\"/>",
        "<Parameter name=\"Uptime\" parameterTypeRef=\"UptimeType\"><AliasSet>\
         <Alias nameSpace=\"MDL\" alias=\"imager.time\"/></AliasSet></Parameter>",
    );
    let build_file = defs.join("morphc.toml");
    let write = |imager: &str| {
        fs::write(
            &build_file,
            format!(
                "[[input]]\npath = \"vendors/demosat.xml\"\ncatalog = \"owner\"\n\
                 alias_namespaces = [\"VENDOR\"]\nrefer_namespaces = [\"MDL\"]\n\n\
                 [[input]]\npath = \"vendors/imager.xml\"\nfamily = \"camera\"\n\
                 naming = \"qualified\"\ncatalog = \"owner\"\n{imager}\n\
                 [[input]]\npath = \"catalog.toml\"\ncatalog = \"owner\"\n"
            ),
        )
        .unwrap();
    };
    let build = || {
        morphc_in(
            &dir,
            &["build", "-c", "defs/morphc.toml", "-o", "store", "--fresh"],
            None,
        )
    };
    write("");
    let out = build();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let store = dir.join("store");
    let manifest = manifest(&store);
    let artifact = |digest: &Value| -> Value {
        let path = store.join(format!("{}.json", digest.as_str().unwrap()));
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    };
    let params = artifact(&manifest["catalog"])["catalog"]["params"].clone();
    assert!(params.get("imager.time").is_some(), "{params}");
    assert!(params.get("demosat.eps.uptime").is_none(), "{params}");
    let set = artifact(&manifest["sets"]["demosat"]);
    assert!(
        set.to_string().contains("\"canonical\":\"imager.time\""),
        "{set}"
    );

    // With refer namespaces of its own, the imager is read beside DemoSat
    // and not before it.
    write("refer_namespaces = [\"OPS\"]\n");
    let out = build();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains(
            "error[xtce.catalog]: the alias names param imager.time, which the catalog the import \
             is given doesn't have"
        ),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_build_file_aliases_the_items_an_input_doesnt() {
    let dir = project("buildfile_aliases");
    let defs = dir.join("defs");
    let build_file = defs.join("morphc.toml");
    edit(
        &build_file,
        "path = \"catalog.toml\"\n",
        "path = \"catalog.toml\"\ncatalog = \"owner\"\n",
    );
    // The vendor doesn't alias SetMode, so a referring import leaves it out.
    edit(
        &defs.join("vendors/demosat.xml"),
        "<AliasSet><Alias nameSpace=\"MDL\" alias=\"eps.set_mode\"/></AliasSet>",
        "",
    );
    let build = || {
        morphc_in(
            &dir,
            &["build", "-c", "defs/morphc.toml", "--all-warnings"],
            None,
        )
    };
    let encode = || {
        morphc_in(
            &dir,
            &[
                "encode",
                "-c",
                "defs/morphc.toml",
                "--command",
                "eps.set_mode",
                "--arg",
                "mode=NOMINAL",
            ],
            None,
        )
    };
    let out = build();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("meta-command /DemoSat/EPS/SetMode isn't imported"),
        "{}",
        stderr(&out)
    );

    // The build file aliases it, and its command encodes.
    let named = "aliases = { commands = { \"/DemoSat/EPS/SetMode\" = \"eps.set_mode\" } }";
    edit(
        &build_file,
        "path = \"vendors/demosat.xml\"\n",
        &format!("path = \"vendors/demosat.xml\"\n{named}\n"),
    );
    let out = build();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        !stderr(&out).contains("SetMode isn't imported"),
        "{}",
        stderr(&out)
    );
    let out = encode();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("encodes eps.set_mode"),
        "{}",
        stdout(&out)
    );

    // A table the import couldn't read is the build file's.
    for (table, problem) in [
        (
            "aliases = {}",
            "gives aliases naming none; leave it out to name none",
        ),
        (
            "aliases = { commands = { \"/DemoSat/EPS/SetMode\" = \"\" } }",
            "gives command /DemoSat/EPS/SetMode an empty alias",
        ),
        (
            "aliases = { commands = { \"/DemoSat/EPS/SetMode\" = \"eps.set_mode \" } }",
            "gives command /DemoSat/EPS/SetMode the alias \"eps.set_mode \", with whitespace \
             at an end; names compare exactly",
        ),
    ] {
        edit(&build_file, named, table);
        let out = build();
        assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
        assert!(
            stderr(&out).contains(&format!(
                "error[morphc.build_file]: input vendors/demosat.xml {problem}\n"
            )),
            "{}",
            stderr(&out)
        );
        edit(&build_file, table, named);
    }

    // A value that isn't a table says what it should be.
    edit(&build_file, named, "aliases = \"x\"");
    let out = build();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains(
            "expected a table of parameters, commands and arguments, each from path to name"
        ),
        "{}",
        stderr(&out)
    );
    edit(&build_file, "aliases = \"x\"", named);

    // A path that names nothing is the import's.
    edit(&build_file, "/DemoSat/EPS/SetMode", "/DemoSat/SetMode");
    let out = build();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains(
            "error[xtce.options]: the aliases name meta-command /DemoSat/SetMode, which no \
             document has"
        ),
        "{}",
        stderr(&out)
    );
    edit(&build_file, "/DemoSat/SetMode", "/DemoSat/EPS/SetMode");

    // It's an import option, for XTCE documents.
    edit(
        &build_file,
        "catalog = \"owner\"\n",
        &format!("catalog = \"owner\"\n{named}\n"),
    );
    let out = build();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("input defs/catalog.toml has import options but no .xml files"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_build_file_names_the_departures_an_input_accepts() {
    let dir = project("buildfile_departures");
    let defs = dir.join("defs");
    let build_file = defs.join("morphc.toml");
    // The vendor writes a location's value as an attribute, which XTCE
    // doesn't have.
    edit(
        &defs.join("vendors/demosat.xml"),
        "<ParameterRefEntry parameterRef=\"BattTemp\"/>",
        "<ParameterRefEntry parameterRef=\"BattTemp\"><LocationInContainerInBits \
         referenceLocation=\"previousEntry\" value=\"0\"/></ParameterRefEntry>",
    );
    let build = || {
        morphc_in(
            &dir,
            &["build", "-c", "defs/morphc.toml", "--all-warnings"],
            None,
        )
    };
    let out = build();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains(
            "error[xtce.invalid]: LocationInContainerInBits has a value attribute, which XTCE \
             doesn't have: XTCE gives the location in a FixedValue child. To read value as the \
             FixedValue, accept the departure location_value in the import's options"
        ),
        "{}",
        stderr(&out)
    );

    // Accepted, it's read as the FixedValue, with a warning.
    let accepted = "departures = [\"location_value\"]";
    edit(
        &build_file,
        "path = \"vendors/demosat.xml\"\n",
        &format!("path = \"vendors/demosat.xml\"\n{accepted}\n"),
    );
    let out = build();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stderr(&out).contains(
            "warning[xtce.departure]: LocationInContainerInBits has a value attribute, which \
             XTCE doesn't have: read as its FixedValue, as the import's departures allow; XTCE \
             gives the location in a FixedValue child"
        ),
        "{}",
        stderr(&out)
    );

    // A list the import couldn't read is the build file's.
    for (list, problem) in [
        (
            "departures = []",
            "gives departures naming none; leave it out to accept none",
        ),
        (
            "departures = [\"location-value\"]",
            "names departure \"location-value\", which MDL doesn't read; it reads location_value, \
             unsized_string",
        ),
        (
            "departures = [\"location_value\", \"location_value\"]",
            "names departure location_value twice",
        ),
    ] {
        edit(&build_file, accepted, list);
        let out = build();
        assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
        assert!(
            stderr(&out).contains(&format!(
                "error[morphc.build_file]: input vendors/demosat.xml {problem}\n"
            )),
            "{}",
            stderr(&out)
        );
        edit(&build_file, list, accepted);
    }

    // It's an import option, for XTCE documents.
    edit(
        &build_file,
        "path = \"catalog.toml\"\n",
        &format!("path = \"catalog.toml\"\n{accepted}\n"),
    );
    let out = build();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("input defs/catalog.toml has import options but no .xml files"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_catalog_owner_closes_the_catalog_to_the_other_inputs() {
    let dir = project("buildfile_owner");
    let defs = dir.join("defs");
    edit(
        &defs.join("morphc.toml"),
        "path = \"catalog.toml\"\n",
        "path = \"catalog.toml\"\ncatalog = \"owner\"\n",
    );
    let build = || {
        morphc_in(
            &dir,
            &["build", "-c", "defs/morphc.toml", "--all-warnings"],
            None,
        )
    };

    // The vendors' aliases map onto the owner's names, and nothing else
    // joins the catalog: a meta-command without an alias is left out, named.
    let out = build();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("ok: 4 params, 1 command, 2 families, 2 sets"),
        "{}",
        stdout(&out)
    );
    assert!(
        stderr(&out).contains(
            "warning[xtce.ignored]: meta-command /DemoSat/EPS/SetHeater isn't imported: the \
             catalog is another input's, and without an alias in the MDL namespace it names no \
             command there"
        ),
        "{}",
        stderr(&out)
    );

    // A misspelt alias is a name the owner doesn't define.
    let demosat = defs.join("vendors/demosat.xml");
    edit(
        &demosat,
        "alias=\"eps.batt_temp\"",
        "alias=\"eps.bat_temp\"",
    );
    let typo = build();
    assert_eq!(typo.status.code(), Some(1), "{}", stderr(&typo));
    assert!(
        stderr(&typo).contains(
            "error[unknown_canonical]: param eps.bat_temp isn't in the catalog; did you mean \
             eps.batt_temp?\n   --> defs/vendors/demosat.xml:"
        ),
        "{}",
        stderr(&typo)
    );
    edit(
        &demosat,
        "alias=\"eps.bat_temp\"",
        "alias=\"eps.batt_temp\"",
    );

    // Another input may restate an owner's name, but not add one, whatever
    // its frontend. TOML files are one bundle, so it's each file's
    // definitions that count.
    fs::write(
        defs.join("extra.toml"),
        "mdl_version = \"2.0\"\n\n[catalog.params.\"eps.heater\"]\ntype = \"bool\"\n",
    )
    .unwrap();
    fs::write(
        defs.join("extra.json"),
        r#"{
  "mdl_version": "2.0",
  "catalog": {
    "params": { "eps.batt_temp": { "type": "f64", "unit": "Cel" } },
    "commands": { "eps.reboot": {} }
  }
}
"#,
    )
    .unwrap();
    edit(
        &defs.join("morphc.toml"),
        "catalog = \"owner\"\n",
        "catalog = \"owner\"\n\n[[input]]\npath = \"extra.toml\"\n\n[[input]]\npath = \"extra.json\"\n",
    );
    let added = build();
    assert_eq!(added.status.code(), Some(1), "{}", stderr(&added));
    let err = stderr(&added);
    let owned = |what: &str, at: &str| {
        format!(
            "error[catalog_owner]: this build's catalog is owned by other inputs, which don't \
             define {what}; define it there, or map onto a name they define\n --> {at}"
        )
    };
    assert!(
        err.contains(&owned("param eps.heater", "defs/extra.toml:3:")),
        "{err}"
    );
    assert!(
        err.contains(&owned("command eps.reboot", "defs/extra.json:5:")),
        "{err}"
    );
    assert_eq!(err.matches("error[").count(), 2, "{err}");
    // The imports' warnings are reported with the errors.
    assert!(
        err.contains("warning[xtce.ignored]: meta-command /DemoSat/EPS/SetHeater"),
        "{err}"
    );

    // An owner listed after a directory holding it would be read as that
    // directory's, and so own nothing.
    fs::write(
        defs.join("ordered.toml"),
        "[[input]]\npath = \".\"\n\n[[input]]\npath = \"catalog.toml\"\ncatalog = \"owner\"\n",
    )
    .unwrap();
    let ordered = morphc_in(&dir, &["build", "-c", "defs/ordered.toml"], None);
    assert_eq!(ordered.status.code(), Some(2), "{}", stderr(&ordered));
    assert!(
        stderr(&ordered).contains(
            "defs/catalog.toml is read as part of input defs, listed before the catalog owner \
             that includes it, so it wouldn't be owned; list the owner first"
        ),
        "{}",
        stderr(&ordered)
    );

    // An input is the owner or says nothing.
    edit(
        &defs.join("morphc.toml"),
        "catalog = \"owner\"",
        "catalog = \"own\"",
    );
    let bad = build();
    assert!(
        stderr(&bad).contains("error[morphc.build_file]: unknown variant `own`, expected `owner`"),
        "{}",
        stderr(&bad)
    );
}

/// The overlay a build file names for the project's DemoSat import, whose
/// catalog is closed: limits and a description for the owner's params, a
/// catalog param for a field the vendor never aliased, the raw value that
/// means another has no reading, the event time from the vendor's uptime
/// count, and the command header's sequence count and
/// length, which the vendor wrote as zeros, given by the link in place of
/// the zeros the overlay restates.
const DEMOSAT_OVERLAY: &str = r#"mdl_version = "2.4"

[catalog.params."eps.bus_voltage"]
limits = { red_low = 6.0, red_high = 9.0 }

[catalog.params."eps.heater"]
description = "Battery heater on"

[[families]]
name = "demosat"
link = ["sequence_count", "length"]

[[sets]]
name = "demosat"
time = { kind = "elapsed", unit = "s", epoch = "2026-01-01T00:00:00Z", scale = "utc" }

[[sets.packets]]
name = "EPS_HK"
time_field = "Uptime"
entries = [
    { name = "Heater", canonical = "eps.heater" },
    { name = "BattTemp", invalid = [-2048] },
]

[[sets.commands]]
name = "SetMode"
entries = [
    { name = "Count", value = 0, link = "sequence_count" },
    { name = "Length", value = 0, link = "length" },
]
"#;

/// The line of `text` holding `needle`, counted from 1.
fn line_of(text: &str, needle: &str) -> usize {
    text.lines().position(|line| line.contains(needle)).unwrap() + 1
}

#[test]
fn an_overlay_adds_what_a_vendor_document_leaves_out() {
    let dir = project("buildfile_overlay");
    let defs = dir.join("defs");
    let build_file = defs.join("morphc.toml");
    edit(
        &build_file,
        "path = \"catalog.toml\"\n",
        "path = \"catalog.toml\"\ncatalog = \"owner\"\n",
    );
    let catalog = defs.join("catalog.toml");
    let mut text = fs::read_to_string(&catalog).unwrap();
    text.push_str("\n[catalog.params.\"eps.heater\"]\ntype = \"bool\"\n");
    fs::write(&catalog, text).unwrap();
    let ops = defs.join("ops.toml");
    fs::write(&ops, DEMOSAT_OVERLAY).unwrap();
    let mut text = fs::read_to_string(&build_file).unwrap();
    text.push_str("\n[[input]]\npath = \"ops.toml\"\noverlay = true\n");
    fs::write(&build_file, text).unwrap();
    let store = dir.join("store");
    let build = || {
        morphc_in(
            &dir,
            &["build", "-c", "defs/morphc.toml", "-o", "store", "--fresh"],
            None,
        )
    };

    // The vendor's document is left as it is; the build holds what the
    // overlay adds, at the overlay's version.
    let out = build();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).ends_with(
            "ok: 5 params, 1 command, 2 families, 2 sets (MDL IR 2.4); 5 new artifacts written \
             to store\n"
        ),
        "{}",
        stdout(&out)
    );
    // An overlay isn't one of the definitions' TOML files, so where it's
    // listed says nothing about precedence.
    assert!(!stderr(&out).contains("one bundle"), "{}", stderr(&out));
    let manifest = manifest(&store);
    let artifact = |digest: &Value| -> Value {
        let path = store.join(format!("{}.json", digest.as_str().unwrap()));
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    };
    let params = &artifact(&manifest["catalog"])["catalog"]["params"];
    assert_eq!(
        params["eps.bus_voltage"]["limits"],
        serde_json::json!({ "red_low": 6, "red_high": 9 })
    );
    assert_eq!(params["eps.heater"]["description"], "Battery heater on");
    let family = artifact(&manifest["families"]["demosat"]);
    assert_eq!(
        family["family"]["link"],
        serde_json::json!(["length", "sequence_count"])
    );
    let set = &artifact(&manifest["sets"]["demosat"])["set"];
    assert_eq!(
        set["time"],
        serde_json::json!({ "kind": "elapsed", "unit": "s", "epoch": "2026-01-01T00:00:00Z",
                            "scale": "utc" })
    );
    let packets = set["packets"].as_array().unwrap();
    let hk = packets.iter().find(|p| p["name"] == "EPS_HK").unwrap();
    assert_eq!(hk["time_field"], "Uptime");
    let heater = hk["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "Heater")
        .unwrap();
    assert_eq!(heater["canonical"], "eps.heater");
    let temp = hk["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "BattTemp")
        .unwrap();
    assert_eq!(temp["invalid"], serde_json::json!([-2048]));
    let entries = set["commands"][0]["entries"].as_array().unwrap();
    for (name, link) in [("Count", "sequence_count"), ("Length", "length")] {
        let entry = entries.iter().find(|e| e["name"] == name).unwrap();
        assert_eq!(entry["link"], link, "{entry}");
        assert!(entry.get("value").is_none(), "{entry}");
    }

    // An overlay never replaces what the definitions hold: the catalog's
    // description for eps.set_mode stands, and both places are named.
    let catalog_text = fs::read_to_string(&catalog).unwrap();
    let held = line_of(&catalog_text, "description = \"Switch the power mode\"");
    fs::write(
        &ops,
        format!("{DEMOSAT_OVERLAY}\n[catalog.commands.\"eps.set_mode\"]\ndescription = \"Set the mode\"\n"),
    )
    .unwrap();
    let given = line_of(
        &fs::read_to_string(&ops).unwrap(),
        "description = \"Set the mode\"",
    );
    let conflict = build();
    assert_eq!(conflict.status.code(), Some(1), "{}", stderr(&conflict));
    let err = stderr(&conflict);
    assert!(
        err.contains(&format!(
            "error[overlay_conflict]: command eps.set_mode's description is \"Switch the power \
             mode\" in the definitions, and this overlay gives \"Set the mode\"; an overlay adds \
             what they leave out and never replaces it\n  --> defs/ops.toml:{given}:15"
        )),
        "{err}"
    );
    assert!(
        err.contains(&format!("= the first is at defs/catalog.toml:{held}:15")),
        "{err}"
    );

    // A value the overlay gives that validation refuses is reported where
    // the overlay gives it.
    let wide = DEMOSAT_OVERLAY.replace("invalid = [-2048]", "invalid = [-2049]");
    fs::write(&ops, &wide).unwrap();
    let line = line_of(&wide, "invalid = [-2049]");
    let column = wide.lines().nth(line - 1).unwrap().find("-2049").unwrap() + 1;
    let refused = build();
    assert_eq!(refused.status.code(), Some(1), "{}", stderr(&refused));
    assert!(
        stderr(&refused).contains(&format!(
            "error[value_range]: invalid value -2049 can never come from this field (-2048 to \
             2047)\n  --> defs/ops.toml:{line}:{column}"
        )),
        "{}",
        stderr(&refused)
    );

    // What it names must be there.
    fs::write(
        &ops,
        DEMOSAT_OVERLAY.replace("name = \"EPS_HK\"", "name = \"EPS_TM\""),
    )
    .unwrap();
    let target = build();
    assert_eq!(target.status.code(), Some(1), "{}", stderr(&target));
    assert!(
        stderr(&target).contains(&format!(
            "error[overlay_target]: set demosat has no packet EPS_TM\n  --> defs/ops.toml:{}:",
            line_of(DEMOSAT_OVERLAY, "[[sets.packets]]")
        )),
        "{}",
        stderr(&target)
    );

    // An overlay's problems show with the definitions' warnings, and with
    // their problems, in file order wherever the overlay is listed.
    fs::write(
        &ops,
        DEMOSAT_OVERLAY.replacen(
            "name = \"demosat\"\n",
            "name = \"demosat\"\ncolour = \"red\"\n",
            1,
        ),
    )
    .unwrap();
    let alone = build();
    assert_eq!(alone.status.code(), Some(1), "{}", stderr(&alone));
    let err = stderr(&alone);
    let colour = "error[wrong_shape]: unknown field `colour`, expected `name` or `link`\n  --> \
                  defs/ops.toml:";
    assert!(err.contains(colour), "{err}");
    assert!(
        err.contains("warning[xtce.ignored]: SpaceSystem EPS's shortDescription"),
        "{err}"
    );
    edit(
        &catalog,
        "unit        = \"V\"\n",
        "unit        = \"V\"\nunits = 1\n",
    );
    let units = "error[wrong_shape]: unknown field `units`";
    fs::write(
        defs.join("first.toml"),
        "[[input]]\npath = \"ops.toml\"\noverlay = true\n\n\
         [[input]]\npath = \"catalog.toml\"\ncatalog = \"owner\"\n\n\
         [[input]]\npath = \"vendors/demosat.xml\"\n",
    )
    .unwrap();
    for (build_file, overlay_first) in [("defs/morphc.toml", false), ("defs/first.toml", true)] {
        let both = morphc_in(&dir, &["build", "-c", build_file], None);
        assert_eq!(both.status.code(), Some(1), "{}", stderr(&both));
        let err = stderr(&both);
        let (Some(at_colour), Some(at_units)) = (err.find(colour), err.find(units)) else {
            panic!("{err}");
        };
        assert_eq!(at_colour < at_units, overlay_first, "{err}");
    }
    edit(
        &catalog,
        "unit        = \"V\"\nunits = 1\n",
        "unit        = \"V\"\n",
    );
    fs::write(&ops, DEMOSAT_OVERLAY).unwrap();

    // A link value replaces only the placeholder the overlay restates, so
    // naming the opcode by mistake fails rather than changing what the
    // command sends.
    let count = "{ name = \"Count\", value = 0, link = \"sequence_count\" }";
    let mistaken = DEMOSAT_OVERLAY.replace(count, &count.replace("Count", "Opcode"));
    fs::write(&ops, &mistaken).unwrap();
    let line = line_of(&mistaken, "name = \"Opcode\"");
    let column = mistaken
        .lines()
        .nth(line - 1)
        .unwrap()
        .find("value = 0")
        .unwrap()
        + 9;
    let opcode = build();
    assert_eq!(opcode.status.code(), Some(1), "{}", stderr(&opcode));
    assert!(
        stderr(&opcode).contains(&format!(
            "error[overlay_conflict]: field Opcode holds fixed value 1 in the definitions, and \
             this overlay restates 0; a link value replaces only the placeholder it restates\n  \
             --> defs/ops.toml:{line}:{column}"
        )),
        "{}",
        stderr(&opcode)
    );
    fs::write(&ops, DEMOSAT_OVERLAY).unwrap();

    // Overlays are MDL TOML, and a file is definitions or an overlay.
    let refused = |build_file: &str, message: &str| {
        fs::write(defs.join("refused.toml"), build_file).unwrap();
        let out = morphc_in(&dir, &["build", "-c", "defs/refused.toml"], None);
        assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
        assert!(stderr(&out).contains(message), "{}", stderr(&out));
    };
    refused(
        "[[input]]\npath = \"catalog.toml\"\n\n[[input]]\npath = \"vendors\"\noverlay = true\n",
        "defs/vendors/demosat.xml is in an overlay input, and overlays are MDL TOML (.toml); \
         give it as an input of its own",
    );
    refused(
        "[[input]]\npath = \".\"\n\n[[input]]\npath = \"ops.toml\"\noverlay = true\n",
        "defs/ops.toml is read as definitions by input defs and as an overlay by input \
         defs/ops.toml; a file is one or the other",
    );
    refused(
        "[[input]]\npath = \"ops.toml\"\noverlay = true\n\n[[input]]\npath = \".\"\n",
        "defs/ops.toml is read as definitions by input defs and as an overlay by input \
         defs/ops.toml; a file is one or the other",
    );
    // Said before the owner's rule, whose advice would lead here.
    refused(
        "[[input]]\npath = \"ops.toml\"\noverlay = true\n\n\
         [[input]]\npath = \".\"\ncatalog = \"owner\"\n",
        "defs/ops.toml is read as definitions by input defs and as an overlay by input \
         defs/ops.toml; a file is one or the other",
    );
    // From the build file's own directory, `.` is named so.
    fs::write(
        defs.join("here.toml"),
        "[[input]]\npath = \".\"\n\n[[input]]\npath = \"ops.toml\"\noverlay = true\n",
    )
    .unwrap();
    let here = morphc_in(&defs, &["build", "-c", "here.toml"], None);
    assert_eq!(here.status.code(), Some(2), "{}", stderr(&here));
    assert!(
        stderr(&here).contains(
            "ops.toml is read as definitions by input . and as an overlay by input ops.toml"
        ),
        "{}",
        stderr(&here)
    );

    // The build file says so only where it means something.
    for (input, problem) in [
        (
            "overlay = false",
            "gives overlay = false, the default; leave it out",
        ),
        (
            "overlay = true\nfamily = \"ops\"",
            "is an overlay and gives import options; an overlay is MDL TOML that adds to the \
             definitions the other inputs read",
        ),
        (
            "overlay = true\ncatalog = \"owner\"",
            "is an overlay and owns the catalog; an overlay adds to the definitions, and the \
             catalog's owners define its names",
        ),
    ] {
        refused(
            &format!(
                "[[input]]\npath = \"catalog.toml\"\n\n[[input]]\npath = \"ops.toml\"\n{input}\n"
            ),
            &format!("error[morphc.build_file]: input ops.toml {problem}\n"),
        );
    }
}

/// A vendor's command writes a zero where the asset's id goes. An
/// overlay says the field holds it, restating the zero, and the command
/// is then sent to the asset the request names: the vendor's document is
/// left as it is.
#[test]
fn an_overlay_makes_a_placeholder_hold_the_assets_id() {
    let dir = project("buildfile_overlay_target");
    let defs = dir.join("defs");
    edit(
        &defs.join("vendors/demosat.xml"),
        "            <ArgumentRefEntry argumentRef=\"Opcode\"/>\n",
        "            <ArgumentRefEntry argumentRef=\"Opcode\"/>\n            \
         <FixedValueEntry name=\"Craft\" binaryValue=\"00\" sizeInBits=\"8\"/>\n",
    );
    let build = |store: &str| {
        morphc_in(
            &dir,
            &["build", "-c", "defs/morphc.toml", "-o", store, "--fresh"],
            None,
        )
    };
    let encode = |store: &str, more: &[&str]| {
        let mut args = vec![
            "encode",
            store,
            "--command",
            "eps.set_mode",
            "--arg",
            "mode=SAFE",
        ];
        args.extend(more);
        morphc_in(&dir, &args, None)
    };

    // As the vendor wrote it, the byte after the opcode is always zero and
    // the packet carries no id.
    let out = build("plain");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let plain = encode("plain", &[]);
    assert!(
        stdout(&plain).contains("\n  payload 1064c00000000100010000\n"),
        "{}",
        stdout(&plain)
    );
    let nowhere = encode("plain", &["--target", "7"]);
    assert_eq!(nowhere.status.code(), Some(2), "{}", stdout(&nowhere));
    assert!(
        stderr(&nowhere).contains("command packet SetMode carries no asset id"),
        "{}",
        stderr(&nowhere)
    );

    let overlay = "mdl_version = \"2.0\"\n\n[[sets]]\nname = \"demosat\"\n\n\
                   [[sets.commands]]\nname = \"SetMode\"\n\
                   entries = [{ name = \"Craft\", value = 0, target = true }]\n";
    let ops = defs.join("ops.toml");
    fs::write(&ops, overlay).unwrap();
    let build_file = defs.join("morphc.toml");
    let mut text = fs::read_to_string(&build_file).unwrap();
    text.push_str("\n[[input]]\npath = \"ops.toml\"\noverlay = true\n");
    fs::write(&build_file, text).unwrap();
    let out = build("store");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains("(MDL IR 2.0)"), "{}", stdout(&out));
    let sent = encode("store", &["--target", "7"]);
    assert_eq!(sent.status.code(), Some(0), "{}", stderr(&sent));
    assert!(
        stdout(&sent).contains("\n  payload 1064c00000000107010000\n"),
        "{}",
        stdout(&sent)
    );
    let unnamed = encode("store", &[]);
    assert_eq!(unnamed.status.code(), Some(1), "{}", stdout(&unnamed));
    assert!(
        stdout(&unnamed).starts_with("error[missing_target]: command packet SetMode, Craft: "),
        "{}",
        stdout(&unnamed)
    );
    let wide = encode("store", &["--target", "300"]);
    assert!(
        stdout(&wide).starts_with("error[raw_range]: command packet SetMode, Craft: "),
        "{}",
        stdout(&wide)
    );
    // The same command sent the other way names the asset it was for.
    let back = morphc_in(
        &dir,
        &[
            "decode",
            "store",
            "--command",
            "--set",
            "demosat",
            "--hex",
            "1064c00000000107010000",
        ],
        None,
    );
    assert!(
        stdout(&back).ends_with("\n  delay  0\n  sent to 7\n"),
        "{}{}",
        stdout(&back),
        stderr(&back)
    );

    // Naming the opcode by mistake fails rather than changing what the
    // command sends, where the overlay restates the value.
    let mistaken = overlay.replace("Craft", "Opcode");
    fs::write(&ops, &mistaken).unwrap();
    let line = line_of(&mistaken, "name = \"Opcode\"");
    let column = mistaken
        .lines()
        .nth(line - 1)
        .unwrap()
        .find("value = 0")
        .unwrap()
        + 9;
    let opcode = build("store");
    assert_eq!(opcode.status.code(), Some(1), "{}", stderr(&opcode));
    assert!(
        stderr(&opcode).contains(&format!(
            "error[overlay_conflict]: field Opcode holds fixed value 1 in the definitions, and \
             this overlay restates 0; the asset's id replaces only the placeholder it restates\n \
             --> defs/ops.toml:{line}:{column}"
        )),
        "{}",
        stderr(&opcode)
    );

    // What validation says about the id's field is reported in the
    // overlay: here, two fields made to hold it.
    let twice = overlay.replace(
        "entries = [",
        "entries = [{ name = \"Count\", value = 0, target = true }, ",
    );
    fs::write(&ops, &twice).unwrap();
    let two = build("store");
    assert_eq!(two.status.code(), Some(1), "{}", stderr(&two));
    assert!(
        stderr(&two).contains("already holds the target's native id")
            && stderr(&two).contains(&format!(
                "\n --> defs/ops.toml:{}:",
                line_of(&twice, "name = \"Craft\"")
            )),
        "{}",
        stderr(&two)
    );
}

#[test]
fn a_build_file_in_the_working_directory_is_found_and_left_out_of_walks() {
    let dir = project("buildfile_found");
    let defs = dir.join("defs");
    let found = morphc_in(&defs, &["build"], None);
    assert_eq!(found.status.code(), Some(0), "{}", stderr(&found));
    assert!(artifacts(&found).contains(&"family camera".to_string()));

    // Walking a directory reads its definitions, not its build file.
    let walk = dir.join("walk");
    fs::create_dir(&walk).unwrap();
    copy_file(
        &examples("toml/mission/catalog.toml"),
        &walk.join("catalog.toml"),
    );
    fs::write(
        walk.join("morphc.toml"),
        "[[input]]\npath = \"catalog.toml\"\n",
    )
    .unwrap();
    let walked = morphc_in(&dir, &["build", "walk"], None);
    assert_eq!(walked.status.code(), Some(0), "{}", stderr(&walked));
    let named = morphc_in(&dir, &["build", "defs/morphc.toml"], None);
    assert_eq!(named.status.code(), Some(2));
    assert!(
        stderr(&named).contains("is a build file, not definitions; give it with -c"),
        "{}",
        stderr(&named)
    );

    let empty = scratch("buildfile_none");
    let none = morphc_in(&empty, &["build"], None);
    assert_eq!(none.status.code(), Some(2));
    assert!(
        stderr(&none).contains("or run where a morphc.toml is"),
        "{}",
        stderr(&none)
    );
}

#[test]
fn a_build_file_says_what_it_needs() {
    let dir = project("buildfile_needs");
    let write = |text: &str| fs::write(dir.join("bad.toml"), text).unwrap();
    let build = |args: &[&str]| morphc_in(&dir, args, None);

    let both = build(&["build", "defs/catalog.toml", "-c", "defs/morphc.toml"]);
    assert!(
        stderr(&both).contains("give inputs or a build file (-c), not both"),
        "{}",
        stderr(&both)
    );
    let flags = build(&["build", "-c", "defs/morphc.toml", "--import-family", "x"]);
    assert!(
        stderr(&flags).contains("each input's import options are written in it"),
        "{}",
        stderr(&flags)
    );

    write("[[input]]\npath = \"defs/catalog.toml\"\nfamilly = \"x\"\n");
    let unknown = build(&["build", "-c", "bad.toml"]);
    let err = stderr(&unknown);
    assert!(
        err.contains("error[morphc.build_file]: unknown field `familly`"),
        "{err}"
    );
    assert!(err.contains(" --> bad.toml:3:1\n"), "{err}");

    write("input = []\n");
    assert!(stderr(&build(&["build", "-c", "bad.toml"])).contains("it lists no inputs"));
    write("[[input]]\npath = \"-\"\n");
    assert!(stderr(&build(&["build", "-c", "bad.toml"])).contains("not stdin"));
    write("[[input]]\npath = \"defs/catalog.toml\"\nfamily = \"x\"\n");
    let options = build(&["build", "-c", "bad.toml"]);
    assert!(
        stderr(&options).contains("input defs/catalog.toml has import options but no .xml files"),
        "{}",
        stderr(&options)
    );
    write(
        "[[input]]\npath = \"defs/vendors/imager.xml\"\nalias = { kind = \"path\", pointer = \"/id\" }\n",
    );
    let alias = build(&["build", "-c", "bad.toml"]);
    // A path alias on a binary family: a definitions problem, located
    // like any other.
    assert_eq!(alias.status.code(), Some(1), "{}", stderr(&alias));
    let said = stderr(&alias);
    assert!(
        said.contains("error[wrong_encoding]: path locators only apply"),
        "{said}"
    );
    assert!(said.contains(" --> defs/vendors/imager.xml:"), "{said}");
    for out in [both, flags, unknown] {
        assert_eq!(out.status.code(), Some(2));
    }
}

/// An XTCE import whose alias a build file reads from metadata builds,
/// and a message carrying that metadata decodes as the asset bound to it.
#[test]
fn a_build_files_metadata_alias_builds_and_decodes() {
    let dir = scratch("buildfile_metadata_alias");
    fs::write(
        dir.join("sat.xml"),
        r#"<SpaceSystem name="SmallSat" xmlns="http://www.omg.org/spec/XTCE/20180204"><TelemetryMetaData><ParameterTypeSet><IntegerParameterType name="U8" signed="false"><IntegerDataEncoding sizeInBits="8"/></IntegerParameterType></ParameterTypeSet><ParameterSet><Parameter name="Mode" parameterTypeRef="U8"/></ParameterSet><ContainerSet><SequenceContainer name="Status"><EntryList><ParameterRefEntry parameterRef="Mode"/></EntryList></SequenceContainer></ContainerSet></TelemetryMetaData></SpaceSystem>"#,
    )
    .unwrap();
    fs::write(
        dir.join("morphc.toml"),
        "[[input]]\npath = \"sat.xml\"\nalias = { kind = \"metadata\", name = \"scid\" }\n",
    )
    .unwrap();
    fs::write(
        dir.join("bindings.toml"),
        "mdl_version = \"2.0\"\n\n[[binding]]\nfamily = \"smallsat\"\nnative_id = 42\nasset = \"SAT-1\"\n\
         set = \"smallsat\"\neffective_from = \"2026-01-01T00:00:00Z\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("capture.jsonl"),
        "{\"hex\": \"07\", \"meta\": {\"scid\": 42}, \"time\": \"2026-06-01T12:00:00Z\"}\n",
    )
    .unwrap();
    let built = morphc_in(
        &dir,
        &["build", "-c", "morphc.toml", "--out", "store"],
        None,
    );
    assert_eq!(built.status.code(), Some(0), "{}", stderr(&built));
    let args = [
        "decode",
        "store",
        "--family",
        "smallsat",
        "--records",
        "capture.jsonl",
        "--bindings",
        "bindings.toml",
        "--format",
        "json",
    ];
    let out = morphc_in(&dir, &args, None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let telemetry = &report["decode"]["messages"][0]["telemetry"];
    assert_eq!(telemetry["asset"], "SAT-1", "{report:#}");
    assert_eq!(telemetry["native_id"], 42, "{report:#}");
    assert_eq!(telemetry["samples"][0]["value"], 7, "{report:#}");
}

#[test]
fn a_build_file_error_is_located_for_tools_too() {
    let dir = scratch("buildfile_json_error");
    fs::write(
        dir.join("morphc.toml"),
        "[[input]]\npath = \"x\"\nfamilly = \"y\"\n",
    )
    .unwrap();
    let out = morphc_in(&dir, &["build", "--format", "json"], None);
    assert_eq!(out.status.code(), Some(2));
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let problem = &report["diagnostics"][0];
    assert_eq!(problem["code"], "morphc.build_file");
    assert_eq!(problem["location"]["file"], "morphc.toml");
    assert_eq!(problem["location"]["line"], 3);
    assert!(report["error"].as_str().unwrap().contains("familly"));

    for (text, message) in [
        (
            "version = 2\n[[input]]\npath = \"x\"\nwhatever = 1\n",
            "build file format 2; this morphc reads format 1",
        ),
        (
            "version = \"1\"\n[[input]]\npath = \"x\"\n",
            "version is an integer, 1",
        ),
    ] {
        fs::write(dir.join("morphc.toml"), text).unwrap();
        let out = morphc_in(&dir, &["build"], None);
        assert_eq!(out.status.code(), Some(2));
        assert!(stderr(&out).contains(message), "{}", stderr(&out));
    }
    let dir_given = morphc_in(&dir, &["build", "-c", "."], None);
    assert!(
        stderr(&dir_given).contains("is a directory; -c takes a build file"),
        "{}",
        stderr(&dir_given)
    );
}

#[test]
fn a_build_file_says_when_the_order_it_lists_isnt_the_order_of_precedence() {
    let dir = project("buildfile_order");
    let defs = dir.join("defs");
    copy_file(
        &examples("toml/mission/drone.toml"),
        &defs.join("drone.toml"),
    );
    fs::write(
        defs.join("order.toml"),
        "version = 1\n\n[[input]]\npath = \"drone.toml\"\n\n[[input]]\npath = \"vendors/demosat.xml\"\n\n\
         [[input]]\npath = \"catalog.toml\"\n",
    )
    .unwrap();
    let out = morphc_in(&dir, &["build", "-c", "defs/order.toml"], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("catalog.toml comes after "), "{err}");
    assert!(err.contains("so it takes precedence over it"), "{err}");
    // The catalog's text wins, as the note says.
    assert!(
        err.contains("the earlier definition's \"Main power bus voltage\" takes precedence"),
        "{err}"
    );
    // Found in the working directory, it says so.
    let found = morphc_in(&defs, &["build"], None);
    assert!(
        stderr(&found).contains(
            "note: no inputs were given, so the definitions are the ones ./morphc.toml lists"
        ),
        "{}",
        stderr(&found)
    );
}

#[test]
fn a_build_file_keeps_an_xtce_system_whole_and_reads_a_file_once() {
    let dir = scratch("buildfile_split");
    let xtce = "http://www.omg.org/spec/XTCE/20180204";
    fs::write(
        dir.join("a.xml"),
        format!(r#"<SpaceSystem name="Root" xmlns="{xtce}"><TelemetryMetaData><ParameterTypeSet><IntegerParameterType name="U8" signed="false"><IntegerDataEncoding sizeInBits="8"/></IntegerParameterType></ParameterTypeSet></TelemetryMetaData></SpaceSystem>"#),
    )
    .unwrap();
    fs::write(
        dir.join("b.xml"),
        format!(r#"<SpaceSystem name="Other" xmlns="{xtce}"><TelemetryMetaData><ParameterSet><Parameter name="X" parameterTypeRef="/Root/U8"/></ParameterSet><ContainerSet><SequenceContainer name="HK"><EntryList><ParameterRefEntry parameterRef="X"/></EntryList></SequenceContainer></ContainerSet></TelemetryMetaData></SpaceSystem>"#),
    )
    .unwrap();
    let together = morphc_in(&dir, &["build", "a.xml", "b.xml"], None);
    assert_eq!(together.status.code(), Some(0), "{}", stderr(&together));
    fs::write(
        dir.join("morphc.toml"),
        "[[input]]\npath = \"a.xml\"\n\n[[input]]\npath = \"b.xml\"\n",
    )
    .unwrap();
    let split = morphc_in(&dir, &["build"], None);
    assert_eq!(split.status.code(), Some(1), "{}", stderr(&split));
    let err = stderr(&split);
    assert!(err.contains("error[xtce.reference]"), "{err}");
    assert!(
        err.contains("note: references between XTCE documents resolve within one import"),
        "{err}"
    );

    // A file listed twice is read once, with its first input's options.
    let fleet = scratch("buildfile_twice");
    copy_dir_all(&examples("xtce"), &fleet.join("xtce"));
    fs::write(
        fleet.join("morphc.toml"),
        "[[input]]\npath = \"xtce/imager.xml\"\nfamily = \"a\"\n\n[[input]]\npath = \"xtce\"\nfamily = \"b\"\n",
    )
    .unwrap();
    let twice = morphc_in(&fleet, &["build"], None);
    assert_eq!(twice.status.code(), Some(0), "{}", stderr(&twice));
    let rows = artifacts(&twice);
    assert!(
        rows.contains(&"family a".to_string()) && rows.contains(&"family b".to_string()),
        "{rows:?}"
    );
}

#[test]
fn a_build_file_takes_aliases_absolute_paths_and_links() {
    let dir = project("buildfile_forms");
    let defs = dir.join("defs");
    let demosat = defs.join("vendors/demosat.xml");
    fs::write(
        dir.join("forms.toml"),
        format!(
            "[[input]]\npath = {:?}\nalias = {{ kind = \"fixed\", value = \"SAT-9\" }}\n",
            demosat.to_str().unwrap()
        ),
    )
    .unwrap();
    let fixed = morphc_in(&dir, &["inspect", "-c", "forms.toml"], None);
    assert_eq!(fixed.status.code(), Some(0), "{}", stderr(&fixed));
    assert!(
        stdout(&fixed).contains("asset id: fixed SAT-9;"),
        "{}",
        stdout(&fixed)
    );
    fs::write(
        dir.join("forms.toml"),
        "[[input]]\npath = \"defs/vendors/demosat.xml\"\nalias = { kind = \"bits\", offset_bits = 0, size_bits = 8 }\n",
    )
    .unwrap();
    let bits = morphc_in(&dir, &["inspect", "-c", "forms.toml"], None);
    assert_eq!(bits.status.code(), Some(0), "{}", stderr(&bits));
    assert!(
        stdout(&bits).contains("asset id: bits 0..8;"),
        "{}",
        stdout(&bits)
    );

    #[cfg(unix)]
    {
        // A link reads the inputs the file it points at lists.
        std::os::unix::fs::symlink(defs.join("morphc.toml"), dir.join("link.toml")).unwrap();
        let linked = morphc_in(&dir, &["build", "-c", "link.toml"], None);
        assert_eq!(linked.status.code(), Some(0), "{}", stderr(&linked));
        assert!(artifacts(&linked).contains(&"family camera".to_string()));
    }
}

fn copy_dir_all(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_dir_all(&path, &target);
        } else {
            fs::copy(&path, &target).unwrap();
        }
    }
}

// ---- an XTCE import joining a family ----------------------------------------------------

/// Vendor X's two flight software versions, an XTCE document each, as one
/// family under an owner's catalog, with bindings that move X-1 from the
/// first to the second in June; copied into a test's scratch directory.
fn joined(test: &str) -> PathBuf {
    let dir = scratch(test);
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/joined");
    for entry in fs::read_dir(&fixture).unwrap() {
        let entry = entry.unwrap();
        copy_file(&entry.path(), &dir.join(entry.file_name()));
    }
    dir
}

#[test]
fn an_xtce_import_joins_a_family_another_input_defines() {
    let dir = joined("joined_family");
    let build = morphc_in(&dir, &["build", "--all-warnings"], None);
    assert_eq!(build.status.code(), Some(0), "{}", stderr(&build));
    assert_eq!(
        artifacts(&build),
        [
            "catalog",
            "family vendor_x",
            "set vendor_x_v1",
            "set vendor_x_v2"
        ]
    );
    assert!(
        stdout(&build).ends_with("ok: 1 param, 2 commands, 1 family, 2 sets (MDL IR 2.3)\n"),
        "{}",
        stdout(&build)
    );

    // The bindings say which set decodes X-1's housekeeping, on either side
    // of the switch: millivolts, then a status byte and centivolts.
    let decode = |hex: &str, time: &str| {
        let out = morphc_in(
            &dir,
            &[
                "decode",
                "--hex",
                hex,
                "--bindings",
                "bindings.toml",
                "--time",
                time,
            ],
            None,
        );
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        stdout(&out)
    };
    let march = decode("6ef4", "2026-03-01T00:00:00Z");
    assert!(
        march.starts_with("set vendor_x_v1  packet HK  asset X-1 (native id VendorX)\n"),
        "{march}"
    );
    assert!(
        march.contains("  eps.bus_voltage  28.404  V     BusVoltage\n"),
        "{march}"
    );
    let july = decode("010b18", "2026-07-01T00:00:00Z");
    assert!(
        july.starts_with("set vendor_x_v2  packet HK  asset X-1 (native id VendorX)\n"),
        "{july}"
    );
    assert!(july.contains("  eps.bus_voltage  28.40"), "{july}");

    // What each version's packets accept is what its XTCE says beyond the
    // owner's catalog: the first has no DETUMBLE mode, and gives the pulse
    // no initial value, so the catalog's default isn't sent with it; both
    // keep the pulse to 1000 ms, in the catalog's unit.
    let encode = |set: &str, command: &str, arguments: &[&str]| {
        let mut args = vec!["encode", "--set", set, "--command", command];
        for argument in arguments {
            args.extend(["--arg", argument]);
        }
        let out = morphc_in(&dir, &args, None);
        (out.status.code(), stdout(&out))
    };
    let (code, text) = encode("vendor_x_v1", "sys.set_mode", &["mode=DETUMBLE"]);
    assert_eq!(code, Some(1), "{text}");
    assert!(
        text.contains(
            "error[unsupported_state]: command sys.set_mode, argument mode: the set doesn't \
             accept state \"DETUMBLE\"; it accepts \"SAFE\" and \"NOMINAL\""
        ),
        "{text}"
    );
    let (code, text) = encode("vendor_x_v2", "sys.set_mode", &["mode=DETUMBLE"]);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("  payload 0102\n"), "{text}");
    let (code, text) = encode("vendor_x_v1", "effector.fire", &["target_id=7"]);
    assert_eq!(code, Some(1), "{text}");
    assert!(
        text.contains(
            "error[missing_argument]: command effector.fire, argument pulse_ms: the set \
             requires it, so the catalog's default, 200, isn't sent"
        ),
        "{text}"
    );
    let (code, text) = encode(
        "vendor_x_v1",
        "effector.fire",
        &["target_id=7", "pulse_ms=500"],
    );
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("  payload 02000701f4\n"), "{text}");
    let inspected = morphc_in(&dir, &["inspect", "command", "sys.set_mode"], None);
    assert!(
        stdout(&inspected).ends_with(
            "\nencoded by\n  set vendor_x_v1  command SetMode  (mode)\n    limits  mode  \
             states SAFE NOMINAL\n  set vendor_x_v2  command SetMode  (mode)\n"
        ),
        "{}",
        stdout(&inspected)
    );
    let inspected = morphc_in(&dir, &["inspect", "command", "effector.fire"], None);
    assert!(
        stdout(&inspected)
            .contains("  set vendor_x_v1  command Fire  (target_id, pulse_ms)\n    limits  pulse_ms  range 50..1000, required\n"),
        "{}",
        stdout(&inspected)
    );

    // Two inputs that each define the family are the conflict they were.
    edit(
        &dir.join("morphc.toml"),
        "join = \"vendor_x\"",
        "family = \"vendor_x\"",
    );
    let twice = morphc_in(&dir, &["build"], None);
    assert_eq!(twice.status.code(), Some(1), "{}", stderr(&twice));
    assert!(
        stderr(&twice).contains(
            "error[duplicate_name]: family vendor_x is defined twice\n --> vendor_x_v2.xml:4:1"
        ),
        "{}",
        stderr(&twice)
    );
}

#[test]
fn a_join_the_build_cant_follow_is_refused() {
    let dir = joined("joined_refused");
    let build_file = dir.join("morphc.toml");
    let original = fs::read_to_string(&build_file).unwrap();
    let build_with = |from: &str, to: &str| {
        assert!(original.contains(from), "{from:?}");
        fs::write(&build_file, original.replace(from, to)).unwrap();
        let out = morphc_in(&dir, &["build"], None);
        (out.status.code(), stderr(&out))
    };
    let join = "join = \"vendor_x\"";

    // What the import can't join is reported at it, naming its set.
    let (code, err) = build_with(join, "join = \"vendor_y\"");
    assert_eq!(code, Some(1), "{err}");
    assert!(
        err.contains(
            "error[xtce.options]: set vendor_x_v2 joins family vendor_y, which no other input \
             defines; did you mean vendor_x?\n --> vendor_x_v2.xml:4:1"
        ),
        "{err}"
    );
    let (code, err) = build_with(
        join,
        "join = \"vendor_x\"\nalias = { kind = \"fixed\", value = \"X-2\" }",
    );
    assert_eq!(code, Some(1), "{err}");
    assert!(
        err.contains(
            "error[xtce.options]: set vendor_x_v2 joins family vendor_x, whose alias is \
             {\"kind\":\"fixed\",\"value\":\"VendorX\"}, but the alias option is \
             {\"kind\":\"fixed\",\"value\":\"X-2\"}; leave it out to take the family's"
        ),
        "{err}"
    );
    fs::write(
        dir.join("drone.toml"),
        "mdl_version = \"2.0\"\n\n[[families]]\nname = \"drone\"\nencoding = \"json\"\nalias = { \
         kind = \"path\", pointer = \"/id\" }\n",
    )
    .unwrap();
    let (code, err) = build_with(
        "[[input]]\npath = \"vendor_x_v2.xml\"\njoin = \"vendor_x\"",
        "[[input]]\npath = \"drone.toml\"\n\n[[input]]\npath = \"vendor_x_v2.xml\"\njoin = \"drone\"",
    );
    assert_eq!(code, Some(1), "{err}");
    assert!(
        err.contains(
            "error[xtce.options]: set vendor_x_v2 can't join family drone: the family is JSON, \
             and an XTCE import is binary"
        ),
        "{err}"
    );

    // What no input could follow is the build file's.
    for (from, to, problem) in [
        (
            join,
            "join = \"vendor_x\"\nfamily = \"other\"",
            "input vendor_x_v2.xml names family other and joins family vendor_x; give one",
        ),
        (
            "set  = \"vendor_x_v2\"",
            "",
            "input vendor_x_v2.xml joins family vendor_x, so it names the set it adds to it \
             (set)",
        ),
        (
            "set    = \"vendor_x_v1\"",
            "set    = \"vendor_x_v1\"\nset_version = 1",
            "input vendor_x_v1.xml gives set_version, which is for a set that joins a family \
             (join)",
        ),
        (
            "catalog = \"owner\"",
            "catalog = \"owner\"\njoin = \"vendor_x\"\nset = \"x\"",
            "input catalog.toml owns the catalog and joins family vendor_x: the inputs that \
             refer to an owner's catalog are read with it, before any input that joins a \
             family, so an owner can't join one",
        ),
    ] {
        let (code, err) = build_with(from, to);
        assert_eq!(code, Some(2), "{err}");
        assert!(
            err.contains(&format!("error[morphc.build_file]: {problem}\n")),
            "{err}"
        );
    }

    // An import that joins a family the input with problems would have
    // defined waits for it: it's named, not reported missing a family.
    fs::write(&build_file, &original).unwrap();
    let v1 = dir.join("vendor_x_v1.xml");
    edit(
        &v1,
        "parameterTypeRef=\"Millivolts\"",
        "parameterTypeRef=\"Milivolts\"",
    );
    let out = morphc_in(&dir, &["build"], None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("error[xtce.reference]: Milivolts"), "{err}");
    assert!(!err.contains("xtce.options"), "{err}");
    assert!(
        err.contains(
            "note: not read yet, since the family each joins is in no input that read, and an \
             input that didn't read may define it: vendor_x_v2.xml\n"
        ),
        "{err}"
    );
    // A referring import reads whatever else has problems, so its own are
    // reported with theirs: the owner's catalog and the first version both.
    let catalog = dir.join("catalog.toml");
    edit(&catalog, "[catalog.params.", "[catalog.params");
    let out = morphc_in(&dir, &["build"], None);
    let err = stderr(&out);
    assert!(err.contains("error[toml.syntax]"), "{err}");
    assert!(err.contains("error[xtce.reference]: Milivolts"), "{err}");
    edit(&catalog, "[catalog.params", "[catalog.params.");
    // A catalog that doesn't merge is reported once, and each import that
    // refers to it waits for it, named.
    fs::write(
        dir.join("conflict.json"),
        "{\"mdl_version\": \"2.0\", \"catalog\": {\"commands\": {\"effector.fire\": \
         {\"arguments\": [{\"name\": \"target_id\", \"type\": \"u64\"}]}}}}",
    )
    .unwrap();
    edit(
        &v1,
        "parameterTypeRef=\"Milivolts\"",
        "parameterTypeRef=\"Millivolts\"",
    );
    fs::write(
        &build_file,
        original.clone() + "\n[[input]]\npath = \"conflict.json\"\ncatalog = \"owner\"\n",
    )
    .unwrap();
    let out = morphc_in(&dir, &["build"], None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert_eq!(err.matches("error[duplicate_name]").count(), 1, "{err}");
    assert!(
        err.contains(
            "note: not read yet, since the catalog they refer to doesn't merge: \
             vendor_x_v1.xml, vendor_x_v2.xml\n"
        ),
        "{err}"
    );
    fs::write(&build_file, &original).unwrap();
    edit(
        &v1,
        "parameterTypeRef=\"Millivolts\"",
        "parameterTypeRef=\"Milivolts\"",
    );
    // One with problems that defines nothing it needs holds nothing back:
    // the second version still reads, and its own problems are reported
    // in the same run.
    edit(
        &v1,
        "parameterTypeRef=\"Milivolts\"",
        "parameterTypeRef=\"Millivolts\"",
    );
    fs::write(dir.join("vendor_y.xml"), "<SpaceSystem name=\"VendorY\"").unwrap();
    fs::write(
        &build_file,
        original.replace(
            join,
            "join = \"vendor_x\"\nalias = { kind = \"fixed\", value = \"X-2\" }",
        ) + "\n[[input]]\npath = \"vendor_y.xml\"\nfamily = \"vendor_y\"\n",
    )
    .unwrap();
    let out = morphc_in(&dir, &["build"], None);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("error[xtce.syntax]"), "{err}");
    assert!(
        err.contains("error[xtce.options]: set vendor_x_v2 joins family vendor_x, whose alias"),
        "{err}"
    );
    assert!(!err.contains("not read yet"), "{err}");
}

/// A store whose set an earlier release wrote with a spelling this release
/// refuses to build (a packet's limits restating the argument's own unit,
/// `spec/compatibility.md` §7) still decodes and encodes.
#[test]
fn a_store_with_a_spelling_builds_now_refuse_still_reads() {
    let dir = joined("joined_spelling");
    let out = morphc_in(&dir, &["build", "--out", "store"], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    // What 0.1.0's importer wrote for vendor X's pulse: its unit, which is
    // the catalog's.
    let store_dir = dir.join("store");
    let manifest_path = store_dir.join(store::MANIFEST);
    let mut manifest: Value =
        serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    let digest = manifest["sets"]["vendor_x_v1"]
        .as_str()
        .unwrap()
        .to_string();
    let mut set: Value = serde_json::from_str(
        &fs::read_to_string(store_dir.join(format!("{digest}.json"))).unwrap(),
    )
    .unwrap();
    let fire = set["set"]["commands"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|command| command["name"] == "Fire")
        .unwrap();
    fire["arguments"]["pulse_ms"]["unit"] = Value::from("ms");
    let canonical = mdl::canonical::to_canonical_string(&set).unwrap();
    let digest = Digest::of_canonical(&canonical);
    fs::write(store_dir.join(format!("{digest}.json")), &canonical).unwrap();
    manifest["sets"]["vendor_x_v1"] = Value::from(digest.to_string());
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    let encode = |pulse: &str| {
        morphc_in(
            &dir,
            &[
                "encode",
                "store",
                "--set",
                "vendor_x_v1",
                "--command",
                "effector.fire",
                "--arg",
                "target_id=7",
                "--arg",
                pulse,
            ],
            None,
        )
    };
    let sent = encode("pulse_ms=500");
    assert_eq!(sent.status.code(), Some(0), "{}", stderr(&sent));
    assert!(
        stdout(&sent).contains("  payload 02000701f4\n"),
        "{}",
        stdout(&sent)
    );
    let refused = encode("pulse_ms=1500");
    assert_eq!(refused.status.code(), Some(1), "{}", stderr(&refused));
    assert!(
        stdout(&refused).contains("error[out_of_range]"),
        "{}",
        stdout(&refused)
    );
}

/// An XTCE aggregate parameter marked with `MDL.frame` (xtce.md §4.1)
/// builds into one composite and decodes to one vector sample.
#[test]
fn an_xtce_aggregate_marked_with_a_frame_decodes_to_one_vector() {
    let dir = scratch("xtce_composite");
    fs::write(
        dir.join("sat.xml"),
        r#"<SpaceSystem name="Sat" xmlns="http://www.omg.org/spec/XTCE/20180204">
  <TelemetryMetaData>
    <ParameterTypeSet>
      <FloatParameterType name="Rate"><UnitSet><Unit>rad/s</Unit></UnitSet><FloatDataEncoding sizeInBits="32"/></FloatParameterType>
      <AggregateParameterType name="Vec"><MemberList>
        <Member name="x" typeRef="Rate"/><Member name="y" typeRef="Rate"/><Member name="z" typeRef="Rate"/>
      </MemberList></AggregateParameterType>
    </ParameterTypeSet>
    <ParameterSet>
      <Parameter name="Rate" parameterTypeRef="Vec">
        <AncillaryDataSet><AncillaryData name="MDL.frame">BODY</AncillaryData></AncillaryDataSet>
      </Parameter>
    </ParameterSet>
    <ContainerSet>
      <SequenceContainer name="ADCS"><EntryList><ParameterRefEntry parameterRef="Rate"/></EntryList></SequenceContainer>
    </ContainerSet>
  </TelemetryMetaData>
</SpaceSystem>"#,
    )
    .unwrap();
    // x 1.0, y 2.0, z -0.5, big-endian binary32.
    let out = morphc_in(
        &dir,
        &[
            "decode",
            "sat.xml",
            "--hex",
            "3f80000040000000bf000000",
            "--format",
            "json",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(
        report["decode"]["messages"][0]["telemetry"]["samples"],
        serde_json::json!([{
            "param": "sat.rate",
            "value": { "frame": "BODY", "x": 1.0, "y": 2.0, "z": -0.5 },
            "unit": "rad/s",
            "path": "Rate_x,Rate_y,Rate_z",
            "index": null,
            "time_offset_ns": null,
            "quality": "good"
        }])
    );
}

/// A marked XTCE array numbered 1 to 4, scalar last, reordered by
/// `MDL.members` (xtce.md §4.1), decodes to one quaternion sample.
#[test]
fn an_xtce_array_marked_with_a_frame_decodes_to_one_quaternion() {
    let dir = scratch("xtce_array_composite");
    fs::write(
        dir.join("sat.xml"),
        r#"<SpaceSystem name="Sat" xmlns="http://www.omg.org/spec/XTCE/20180204">
  <TelemetryMetaData>
    <ParameterTypeSet>
      <FloatParameterType name="Q"><FloatDataEncoding sizeInBits="32"/></FloatParameterType>
      <ArrayParameterType name="Quat" arrayTypeRef="Q">
        <AncillaryDataSet><AncillaryData name="MDL.frame">ECI_J2000</AncillaryData></AncillaryDataSet>
        <DimensionList><Dimension>
          <StartingIndex><FixedValue>1</FixedValue></StartingIndex>
          <EndingIndex><FixedValue>4</FixedValue></EndingIndex>
        </Dimension></DimensionList>
      </ArrayParameterType>
    </ParameterTypeSet>
    <ParameterSet>
      <Parameter name="Att" parameterTypeRef="Quat">
        <AncillaryDataSet><AncillaryData name="MDL.members">4 1 2 3</AncillaryData></AncillaryDataSet>
      </Parameter>
    </ParameterSet>
    <ContainerSet>
      <SequenceContainer name="ADCS"><EntryList><ParameterRefEntry parameterRef="Att"/></EntryList></SequenceContainer>
    </ContainerSet>
  </TelemetryMetaData>
</SpaceSystem>"#,
    )
    .unwrap();
    // q1 0.5, q2 -0.5, q3 0.25, q4 0.75 (the scalar), big-endian binary32.
    let out = morphc_in(
        &dir,
        &[
            "decode",
            "sat.xml",
            "--hex",
            "3f000000bf0000003e8000003f400000",
            "--format",
            "json",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(
        report["decode"]["messages"][0]["telemetry"]["samples"],
        serde_json::json!([{
            "param": "sat.att",
            "value": { "frame": "ECI_J2000", "w": 0.75, "x": 0.5, "y": -0.5, "z": 0.25 },
            "unit": null,
            "path": "Att[3],Att[0],Att[1],Att[2]",
            "index": null,
            "time_offset_ns": null,
            "quality": "good"
        }])
    );
}

/// Text gives a NaN no bits of its own, so `nan` is the quiet NaN
/// (spec/api.md §1), 0x7fc00000 in a 32-bit field, and a NaN with a sign
/// is refused.
#[test]
fn encode_packet_writes_nan_as_the_quiet_nan() {
    let dir = scratch("encode_packet_nan");
    fs::create_dir(dir.join("defs")).unwrap();
    fs::write(
        dir.join("defs/probe.toml"),
        r#"mdl_version = "2.0"

[catalog]

[[families]]
name       = "probe"
encoding   = "binary"
byte_order = "big"
alias      = { kind = "fixed", value = "p-1" }

[[sets]]
name   = "probe_v1"
family = "probe"

[[sets.packets]]
name = "F"

[[sets.packets.entries]]
kind      = "field"
name      = "single"
type      = "float"
size_bits = 32
"#,
    )
    .unwrap();
    for nan in ["nan", "NaN"] {
        let raw = format!("single={nan}");
        let out = morphc_in(
            &dir,
            &["encode", "defs", "--packet", "F", "--raw", &raw],
            None,
        );
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        assert!(
            stdout(&out).contains("payload 7fc00000\n"),
            "{}",
            stdout(&out)
        );
    }
    for signed in ["-nan", "+nan"] {
        let raw = format!("single={signed}");
        let out = morphc_in(
            &dir,
            &["encode", "defs", "--packet", "F", "--raw", &raw],
            None,
        );
        assert_ne!(out.status.code(), Some(0), "{}", stdout(&out));
        let shown = format!("{}{}", stdout(&out), stderr(&out));
        assert!(
            shown.contains(&format!(
                "\"{signed}\" gives a NaN a sign, which it doesn't take: write nan"
            )),
            "{shown}"
        );
    }
}

/// The kitchen sink's SYNC holds the link value seq: --link gives it, as
/// the field reads text, and decode and inspect show it.
#[test]
fn encode_takes_the_values_a_packets_link_supplies() {
    let dir = scratch("encode_link");
    fs::write(dir.join("full.json"), FULL_BUNDLE).unwrap();
    let encode = |links: &[&str]| {
        let mut args = vec![
            "encode",
            "full.json",
            "--set",
            "sink_v1",
            "--command",
            "sink.sync",
            "--format",
            "json",
        ];
        for link in links {
            args.extend(["--link", link]);
        }
        morphc_in(&dir, &args, None)
    };
    // The opcode 10, then seq 5 in 16 bits, little-endian like the family.
    let out = encode(&["seq=5"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(report["encode"]["packet"]["payload"], "0a0500");
    assert_eq!(
        report["encode"]["packet"]["record"],
        serde_json::json!({ "op": 10, "seq": 5 })
    );

    // Left out, misspelt, given twice or not the field's kind.
    let refused = |links: &[&str], shown: &str| {
        let out = encode(links);
        assert_ne!(out.status.code(), Some(0), "{links:?}");
        let text = format!("{}{}", stdout(&out), stderr(&out));
        assert!(text.contains(shown), "{links:?}: {text}");
    };
    refused(&[], "\"missing_link\"");
    refused(&["sequence=5"], "\"unknown_link\"");
    refused(&["seq=1", "seq=2"], "--link seq is given twice");
    refused(&["seq=five"], "--link seq: \"five\" isn't an integer");

    // Decoded, the link value is shown with the command.
    let decode = |format: &str| {
        let out = morphc_in(
            &dir,
            &[
                "decode",
                "full.json",
                "--command",
                "--set",
                "sink_v1",
                "--meta",
                "msg=9",
                "--hex",
                "0a0700",
                "--format",
                format,
            ],
            None,
        );
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        stdout(&out)
    };
    let text = decode("human");
    assert!(text.ends_with("  link seq = 7\n"), "{text}");
    let report: Value = serde_json::from_str(&decode("json")).unwrap();
    assert_eq!(
        report["decode"]["messages"][0]["command"]["link"],
        serde_json::json!({ "seq": 7 })
    );

    // Inspected, the family lists it and SYNC's field names it.
    let out = morphc_in(&dir, &["inspect", "full.json"], None);
    assert!(
        stdout(&out).contains("  link values for commands: seq\n"),
        "{}",
        stdout(&out)
    );
    let out = morphc_in(&dir, &["inspect", "set", "sink_v1", "full.json"], None);
    let sync = stdout(&out);
    assert!(
        sync.lines()
            .any(|line| line.contains("seq") && line.contains("link seq")),
        "{sync}"
    );
}

/// lab.grid takes rows of up to three values (IR 2.5), which GRID writes
/// after their counts: rows, then cols.
const GRID_BUNDLE: &str = r#"{
  "mdl_version": "2.5",
  "catalog": { "commands": { "lab.grid": { "arguments": [
    { "name": "cells", "type": "i64", "range": { "min": -100, "max": 100 },
      "list": { "max": 3, "each": { "min": 1, "max": 3 } }, "default": [[1]] }
  ] } } },
  "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                 "alias": { "kind": "fixed", "value": "A1" } }],
  "sets": [{ "name": "lab_v1", "family": "lab", "commands": [
    { "name": "GRID", "canonical": "lab.grid", "entries": [
      { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 1 },
      { "kind": "field", "name": "rows", "type": "uint", "size_bits": 8 },
      { "kind": "field", "name": "cols", "type": "uint", "size_bits": 8 },
      { "kind": "array", "name": "cells", "count": { "kind": "field", "field": "rows" },
        "element": { "kind": "array", "count": { "kind": "field", "field": "cols" },
                     "element": { "kind": "scalar", "type": "int", "size_bits": 16 } },
        "argument": "cells" }
    ] }
  ] }]
}"#;

#[test]
fn a_list_of_lists_is_given_as_an_array_of_arrays() {
    let encode = |cells: &str| {
        morphc_in(
            &vendors(),
            &[
                "encode",
                "-",
                "--set",
                "lab_v1",
                "--command",
                "lab.grid",
                "--arg",
                &format!("cells={cells}"),
            ],
            Some(GRID_BUNDLE),
        )
    };
    // rows 2, cols 2, then each row's int16s.
    let sent = encode("[[1,2],[3,4]]");
    assert_eq!(sent.status.code(), Some(0), "{}", stderr(&sent));
    assert!(
        stdout(&sent).contains("  payload 0102020001000200030004\n"),
        "{}",
        stdout(&sent)
    );
    let flat = encode("[1,2]");
    assert_eq!(flat.status.code(), Some(2));
    assert!(
        stderr(&flat)
            .contains("--arg cells: 1 isn't a JSON array; each value of a list of lists is a list"),
        "{}",
        stderr(&flat)
    );
    let single = encode("7");
    assert!(
        stderr(&single).contains(
            "--arg cells: \"7\" isn't a JSON array; a list of lists is given as [[1, 2], [3]]"
        ),
        "{}",
        stderr(&single)
    );
    let decoded = morphc_in(
        &vendors(),
        &[
            "decode",
            "-",
            "--command",
            "--set",
            "lab_v1",
            "--hex",
            "0102020001000200030004",
        ],
        Some(GRID_BUNDLE),
    );
    assert!(
        stdout(&decoded).contains("  cells  [[1,2],[3,4]]\n"),
        "{}",
        stdout(&decoded)
    );
    let inspected = morphc_in(
        &vendors(),
        &["inspect", "command", "lab.grid", "-"],
        Some(GRID_BUNDLE),
    );
    let text = stdout(&inspected);
    assert!(
        text.contains(
            "    cells  i64, range -100..100, list of ..3 lists of 1..3, default [[1]]\n"
        ),
        "{text}"
    );
    assert!(
        text.ends_with("\nencoded by\n  set lab_v1  command GRID  (cells in cells[][])\n"),
        "{text}"
    );
}

/// Two XTCE absolute time parameters, a CUC time code from TAI's epoch in
/// every packet's header and a Unix time in Status's body.
const TIMED_XTCE: &str = r#"<SpaceSystem name="Sat" xmlns="http://www.omg.org/spec/XTCE/20180204">
  <TelemetryMetaData>
    <ParameterTypeSet>
      <IntegerParameterType name="U8" signed="false"><IntegerDataEncoding sizeInBits="8"/></IntegerParameterType>
      <IntegerParameterType name="U16" signed="false"><IntegerDataEncoding sizeInBits="16"/></IntegerParameterType>
      <AbsoluteTimeParameterType name="Cuc">
        <Encoding units="seconds" scale="1.52587890625E-5"><IntegerDataEncoding sizeInBits="48"/></Encoding>
        <ReferenceTime><Epoch>TAI</Epoch></ReferenceTime>
      </AbsoluteTimeParameterType>
      <AbsoluteTimeParameterType name="Unix">
        <Encoding><IntegerDataEncoding sizeInBits="32"/></Encoding>
        <ReferenceTime><Epoch>UNIX</Epoch></ReferenceTime>
      </AbsoluteTimeParameterType>
    </ParameterTypeSet>
    <ParameterSet>
      <Parameter name="Id" parameterTypeRef="U8"/>
      <Parameter name="Time" parameterTypeRef="Cuc"/>
      <Parameter name="Count" parameterTypeRef="U16"/>
      <Parameter name="Sent" parameterTypeRef="Unix"/>
    </ParameterSet>
    <ContainerSet>
      <SequenceContainer name="Header" abstract="true">
        <EntryList><ParameterRefEntry parameterRef="Id"/><ParameterRefEntry parameterRef="Time"/></EntryList>
      </SequenceContainer>
      <SequenceContainer name="Status">
        <EntryList><ParameterRefEntry parameterRef="Count"/><ParameterRefEntry parameterRef="Sent"/></EntryList>
        <BaseContainer containerRef="Header">
          <RestrictionCriteria><Comparison parameterRef="Id" value="1"/></RestrictionCriteria>
        </BaseContainer>
      </SequenceContainer>
    </ContainerSet>
  </TelemetryMetaData>
</SpaceSystem>
"#;

/// The build file names which absolute time parameter is the event time
/// (spec/xtce.md §4.2): the CUC time code, which decodes to the instant the
/// spacecraft stamped, and both are time params. Worked out on its own: 22,645 days from 1958-01-01
/// to 2020-01-01, plus the 37 s TAI ran ahead of UTC then, is
/// 1,956,528,037 s (0x749e3fa5), and a fine part of 0x8000 is half a
/// second.
#[test]
fn an_xtce_time_stamp_is_the_event_time() {
    let dir = scratch("xtce_time_stamp");
    fs::write(dir.join("sat.xml"), TIMED_XTCE).unwrap();
    let build_file = dir.join("morphc.toml");
    // Without inputs, morphc reads ./morphc.toml.
    let decode = || {
        morphc_in(
            &dir,
            &[
                "decode",
                "--set",
                "sat",
                "--hex",
                "01 749e3fa5 8000 002a 00000000",
            ],
            None,
        )
    };
    // Two of them, so the build file names it.
    fs::write(&build_file, "[[input]]\npath = \"sat.xml\"\n").unwrap();
    let out = decode();
    assert_ne!(out.status.code(), Some(0));
    assert!(
        stderr(&out).contains(
            "the packets hold absolute time parameters /Sat/Sent and /Sat/Time, and a set has \
             one event time: name the one it is with time_parameter"
        ),
        "{}",
        stderr(&out)
    );
    fs::write(
        &build_file,
        "[[input]]\npath = \"sat.xml\"\ntime_parameter = \"/Sat/Time\"\n",
    )
    .unwrap();
    let out = decode();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("  event time 2020-01-01T00:00:00.5Z\n"),
        "{text}"
    );
    let value = |param: &str| {
        text.lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>())
            .find(|words| words.first() == Some(&param))
            .and_then(|words| words.get(1).map(ToString::to_string))
    };
    assert_eq!(value("sat.count").as_deref(), Some("42"), "{text}");
    assert_eq!(
        value("sat.time").as_deref(),
        Some("2020-01-01T00:00:00.5Z"),
        "{text}"
    );
    assert_eq!(
        value("sat.sent").as_deref(),
        Some("1970-01-01T00:00:00Z"),
        "{text}"
    );
    assert!(!stderr(&out).contains("absolute time"), "{}", stderr(&out));
    // An empty name is no name.
    fs::write(
        &build_file,
        "[[input]]\npath = \"sat.xml\"\ntime_parameter = \" \"\n",
    )
    .unwrap();
    assert!(stderr(&decode()).contains("gives a time_parameter naming nothing"));
    // Names compare exactly.
    fs::write(
        &build_file,
        "[[input]]\npath = \"sat.xml\"\ntime_parameter = \"/Sat/Time \"\n",
    )
    .unwrap();
    assert!(
        stderr(&decode()).contains(
            "gives time_parameter \"/Sat/Time \" with whitespace at an end; names compare exactly"
        ),
        "{}",
        stderr(&decode())
    );
    // It's an import option, which only XTCE documents take.
    fs::write(dir.join("extra.toml"), "").unwrap();
    fs::write(
        &build_file,
        "[[input]]\npath = \"sat.xml\"\ntime_parameter = \"/Sat/Time\"\n\n\
         [[input]]\npath = \"extra.toml\"\ntime_parameter = \"/Sat/Time\"\n",
    )
    .unwrap();
    let out = decode();
    assert!(
        stderr(&out).contains("input extra.toml has import options but no .xml files"),
        "{}",
        stderr(&out)
    );
}

/// A time argument and a time param are given as instants in their one
/// spelling (IR 2.6), and inspect says what a time conversion counts. The
/// definitions are TOML, whose datetimes are instants.
#[test]
fn a_time_is_given_as_an_instant_and_shown_as_what_it_counts() {
    let dir = scratch("time_argument");
    fs::write(
        dir.join("clock.toml"),
        r#"mdl_version = "2.6"

[catalog.params."obc.time"]
type = "time"

[catalog.commands."obc.exec_at"]
arguments = [
    { name = "at", type = "time" },
    { name = "soon", type = "time", default = 2026-01-01T00:00:01Z },
]

[[families]]
name = "clock"
encoding = "binary"
byte_order = "big"
alias = { kind = "fixed", value = "c" }

[[sets]]
name = "clock_v1"
family = "clock"

[[sets.packets]]
name = "T"

[[sets.packets.entries]]
kind = "field"
name = "cuc"
type = "uint"
size_bits = 48
conversion = { kind = "time", epoch = 1958-01-01T00:00:00Z, scale = "tai", unit = "s", fraction_bits = 16 }
canonical = "obc.time"

[[sets.commands]]
name = "EXEC_AT"
canonical = "obc.exec_at"

[[sets.commands.entries]]
kind = "field"
name = "opcode"
type = "uint"
size_bits = 8
value = 27

[[sets.commands.entries]]
kind = "field"
name = "at"
type = "uint"
size_bits = 48
conversion = { kind = "time", epoch = "1958-01-01T00:00:00Z", scale = "tai", unit = "s", fraction_bits = 16 }
argument = "at"

[[sets.commands.entries]]
kind = "field"
name = "soon"
type = "int"
size_bits = 32
conversion = { kind = "time", epoch = 2026-01-01T00:00:00Z, scale = "utc", unit = "ms" }
argument = "soon"
"#,
    )
    .unwrap();
    // 2000-01-01T00:00:00Z is 15,340 days and 32 leap seconds of TAI after
    // 1958; 0x4000 fine is a quarter second.
    let cuc = ((15_340_u64 * 86_400 + 32) << 16) + 0x4000;
    let cuc = format!("{cuc:012x}");
    let encode = |at: &str| {
        morphc_in(
            &dir,
            &[
                "encode",
                "clock.toml",
                "--command",
                "obc.exec_at",
                "--arg",
                &format!("at={at}"),
            ],
            None,
        )
    };
    let out = encode("2000-01-01T00:00:00.25Z");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).ends_with(&format!("  payload 1b{cuc}000003e8\n  defaulted soon\n")),
        "{}",
        stdout(&out)
    );
    // One spelling: no trailing zeros, UTC.
    let out = encode("2000-01-01T00:00:00.250Z");
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("--arg at: "), "{}", stderr(&out));

    let out = morphc_in(
        &dir,
        &[
            "encode",
            "clock.toml",
            "--packet",
            "T",
            "--value",
            "obc.time=2000-01-01T00:00:00.25Z",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains(&format!("  payload {cuc}\n")),
        "{}",
        stdout(&out)
    );

    let out = morphc_in(&dir, &["inspect", "set", "clock_v1", "clock.toml"], None);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    for shown in [
        "time: s since 1958-01-01T00:00:00Z on tai in steps of 2^-16 s",
        "time: ms since 2026-01-01T00:00:00Z on utc",
    ] {
        assert!(text.contains(shown), "{shown:?} in {text}");
    }
}

/// The `encode` object of each request of a `--requests` run, as JSON.
fn requested(dir: &Path, inputs: &[&str], requests: &str) -> (Output, Vec<Value>) {
    let mut args = vec!["encode"];
    args.extend(inputs);
    args.extend(["--requests", "-", "--format", "json"]);
    let out = morphc_in(dir, &args, Some(requests));
    let report: Value = serde_json::from_str(&stdout(&out))
        .unwrap_or_else(|err| panic!("{err}: {} {}", stdout(&out), stderr(&out)));
    assert_eq!(report["report"], 3);
    let requests = report["encode"]["requests"].as_array().unwrap().clone();
    assert_eq!(
        report["encode"]["ok"],
        requests.iter().all(|r| r["ok"] == true)
    );
    assert_eq!(report["ok"], report["encode"]["ok"]);
    (out, requests)
}

/// Every request of a file is encoded and reported with its line, the
/// ones after a failure too: the library's refusal keeps its code, and a
/// line that isn't a request, or asks for what the definitions don't
/// have, has morphc's.
#[test]
fn encode_requests_encodes_every_line_and_fails_each_alone() {
    let dir = scratch("encode_requests");
    fs::write(dir.join("full.json"), FULL_BUNDLE).unwrap();
    let lines = r#"# two that encode, then every way one doesn't
{"command": "eps.load_table", "set": "vendor_x_v2", "arguments": {"table": "c0ffee", "slot": 3}}

{"command": "eps.set_mode", "set": "vendor_j_v1", "arguments": {"mode": "SAFE", "delay_s": 2.5}}
{"command": "eps.set_mode", "set": "vendor_j_v1", "arguments": {"mode": "NOPE"}}
{"command": "eps.nothing"}
{"command": "eps.load_table", "set": "vendor_x_v2", "arguments": {"table": 5, "slot": 3}}
not json
[1, 2]
{"command": "eps.set_mode", "packet": "HK"}
{"set": "vendor_x_v2"}
{"command": "eps.set_mode", "values": {}}
{"packet": "HK", "arguments": {}}
{"command": "eps.set_mode"}
{"command": "eps.set_mode", "set": 5}
{"command": "eps.set_mode", "set": "vendor_j_v1", "arguments": []}
{"command": "eps.set_mode", "set": "vendor_j_v1", "target": 1.5}
{"packet": "HK", "at": "noon"}
{"command": "eps.set_mode", "set": "vendor_j_v1", "arguments": {"mode": "SAFE"}, "target": "box-1"}
"#;
    fs::write(dir.join("requests.jsonl"), lines).unwrap();
    let out = morphc_in(
        &dir,
        &["encode", "full.json", "--requests", "requests.jsonl"],
        None,
    );
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let text = stdout(&out);
    for shown in [
        "line 2: set vendor_x_v2  command LOAD_TABLE  encodes eps.load_table\n",
        "  payload 03030003c0ffee4598\n  metadata apid = 300\n\nline 4: set vendor_j_v1",
        "  payload {\"args\":{\"delay\":2.5,\"mode\":\"SAFE\"},\"op\":\"set_mode\"}\n\n",
        "line 5: error[unknown_state]: command eps.set_mode, argument mode: \"NOPE\" isn't one \
         of its states\n\n",
        "line 6: error[morphc.invalid_request]: the catalog has no command eps.nothing\n",
        "line 7: error[morphc.invalid_request]: arguments.table: 5 isn't a bytes value\n",
        "line 8: error[morphc.invalid_request]: not a JSON request: expected ident (column 2)\n",
        "line 9: error[morphc.invalid_request]: invalid type: sequence, expected a request, \
         which is a JSON object\n",
        "line 10: error[morphc.invalid_request]: a request names a command or a packet, not \
         both\n",
        "line 11: error[morphc.invalid_request]: a request names what to encode with \
         \"command\" or \"packet\"\n",
        "line 12: error[morphc.invalid_request]: unknown key \"values\"; a command's request \
         has command, set, arguments, target, link\n",
        "line 13: error[morphc.invalid_request]: unknown key \"arguments\"; a telemetry \
         packet's request has packet, set, from, values, raw, at, booted\n",
        "line 14: error[morphc.invalid_request]: sets legacy_v1, vendor_j_v1, vendor_x_v2 \
         encode command eps.set_mode; say which with \"set\"\n",
        "line 15: error[morphc.invalid_request]: set is a name, and 5 isn't text\n",
        "line 16: error[morphc.invalid_request]: invalid type: sequence, expected arguments as \
         an object of names and values (column ",
        "line 17: error[morphc.invalid_request]: target is a native id, and 1.5 isn't text or \
         an integer\n",
        "line 18: error[morphc.invalid_request]: at: ",
        "line 19: error[morphc.invalid_request]: command packet SET_MODE carries no asset id, \
         so \"target\" goes nowhere; leave it out\n",
    ] {
        assert!(text.contains(shown), "{shown:?} in {text}");
    }
    assert!(text.ends_with("\nencoded 2 of 17 requests\n"), "{text}");

    let (out, requests) = requested(&dir, &["full.json"], lines);
    assert_eq!(out.status.code(), Some(1));
    let lines_and_codes: Vec<(u64, &str)> = requests
        .iter()
        .map(|r| {
            assert_eq!(r["ok"], r.get("error").is_none());
            assert_eq!(r.get("packet").is_some(), r.get("error").is_none());
            assert_eq!(r.get("telemetry"), None);
            (
                r["line"].as_u64().unwrap(),
                r["error"]["code"].as_str().unwrap_or("ok"),
            )
        })
        .collect();
    let mut expected = vec![(2, "ok"), (4, "ok"), (5, "unknown_state")];
    expected.extend((6..=19).map(|line| (line, "morphc.invalid_request")));
    assert_eq!(lines_and_codes, expected);
    assert_eq!(requests[0]["packet"]["payload"], "03030003c0ffee4598");

    // A file whose requests all encode, and one with none, succeed.
    let good: String = lines.lines().take(4).map(|l| format!("{l}\n")).collect();
    let (out, requests) = requested(&dir, &["full.json"], &good);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(requests.len(), 2);
    let out = morphc_in(
        &dir,
        &["encode", "full.json", "--requests", "-"],
        Some("# none\n\n"),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "encoded 0 of 0 requests\n");

    // The flags give one request, so none goes with a file of them.
    for flag in [
        ["--command", "eps.set_mode"],
        ["--packet", "HK"],
        ["--set", "vendor_j_v1"],
        ["--arg", "mode=SAFE"],
        ["--target", "box-1"],
        ["--link", "seq=1"],
        ["--value", "eps.mode=SAFE"],
        ["--raw", "mode=1"],
        ["--from", "box-1"],
        ["--at", "2026-06-01T12:00:00Z"],
        ["--booted", "2026-06-01T12:00:00Z"],
    ] {
        let mut args = vec!["encode", "full.json", "--requests", "requests.jsonl"];
        args.extend(flag);
        let out = morphc_in(&dir, &args, None);
        assert_eq!(out.status.code(), Some(2), "{flag:?}: {}", stdout(&out));
        assert!(stderr(&out).contains("cannot be used with"), "{flag:?}");
    }
    let out = morphc_in(
        &dir,
        &["encode", "full.json", "--requests", "nowhere"],
        None,
    );
    assert_eq!(out.status.code(), Some(2), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("can't read nowhere"),
        "{}",
        stderr(&out)
    );
}

/// A line says one thing. A key given twice is refused, where a JSON map
/// would keep the last; a name given twice in `arguments` or `raw` goes to
/// the library, which refuses it as it refuses two flags. A line's errors
/// name its keys, a vector's component is read as a float is written, and
/// definitions and requests can't both come from stdin.
#[test]
fn encode_requests_refuse_what_a_line_says_twice() {
    let dir = scratch("encode_requests_twice");
    fs::write(dir.join("full.json"), FULL_BUNDLE).unwrap();
    let lines = r#"{"command": "eps.set_mode", "command": "eps.load_table"}
{"command": "sink.configure", "set": "sink_v1", "target": 5, "target": 6}
{"command": "sink.configure", "set": "sink_v1", "target": 5, "arguments": {"taps": [2, 4]}, "arguments": {"taps": [6]}}
{"command": "sink.configure", "set": "sink_v1", "target": 5, "arguments": {"taps": [2, 4], "taps": [6]}}
{"packet": "TIMES", "set": "sink_v1", "from": 3, "at": "2026-06-01T12:00:00Z", "raw": {"mark": 16, "mark": 32}}
{"command": "sink.configure", "set": "sink_v1", "target": 5, "arguments": {"taps": 3}}
{"packet": "TIMES", "set": "sink_v1"}
{"packet": "MIXED", "set": "sink_v1", "from": 3, "at": "2026-06-01T12:00:00Z", "values": {"sink.velocity": {"frame": "ENU", "x": {"non_finite": "inf"}, "y": 2.5, "z": 1}}}
{"packet": "MIXED", "set": "sink_v1", "from": 3, "values": {"sink.velocity": {"frame": "ENU", "x": "1", "y": 2.5, "z": 1}}}
{"packet": "MIXED", "set": "sink_v1", "from": 3, "values": {"sink.temps": {"x": 1}}}
"#;
    let (out, requests) = requested(&dir, &["full.json"], lines);
    assert_eq!(out.status.code(), Some(1));
    let said: Vec<(&str, &str)> = requests
        .iter()
        .map(|r| {
            (
                r["error"]["code"].as_str().unwrap_or("ok"),
                r["error"]["message"].as_str().unwrap_or(""),
            )
        })
        .collect();
    let expected = [
        (
            "morphc.invalid_request",
            "\"command\" is given twice (column ",
        ),
        (
            "morphc.invalid_request",
            "\"target\" is given twice (column ",
        ),
        (
            "morphc.invalid_request",
            "\"arguments\" is given twice (column ",
        ),
        (
            "duplicate_argument",
            "command sink.configure, argument taps: ",
        ),
        ("duplicate_value", "packet TIMES, mark: "),
        (
            "morphc.invalid_request",
            "arguments.taps: 3 isn't a JSON array, which a list is given as",
        ),
        (
            "morphc.invalid_request",
            "say which asset sends packet TIMES with \"from\"",
        ),
        ("non_finite", "packet MIXED, ve: inf isn't a finite number"),
        ("morphc.invalid_request", "values.sink.velocity: "),
        ("morphc.invalid_request", "values.sink.temps: "),
    ];
    assert_eq!(said.len(), expected.len());
    for (line, ((code, message), (expected_code, starts))) in said.iter().zip(expected).enumerate()
    {
        assert_eq!(*code, expected_code, "line {}: {message}", line + 1);
        assert!(message.starts_with(starts), "line {}: {message}", line + 1);
    }
    assert!(said[8].1.ends_with(" has no number x"), "{}", said[8].1);
    assert!(!said[9].1.contains("frame"), "{}", said[9].1);

    // Whichever of the two is piped in, nothing is read first.
    for piped in [FULL_BUNDLE, lines] {
        let out = morphc_in(&dir, &["encode", "-", "--requests", "-"], Some(piped));
        assert_eq!(out.status.code(), Some(2), "{}", stdout(&out));
        assert!(
            stderr(&out).contains("the definitions and the requests can't both come from stdin"),
            "{}",
            stderr(&out)
        );
    }
}

/// A request in a file encodes as the same request given by flags does,
/// or is refused as it is: commands of a binary and a JSON family, a
/// list, a target, one without an argument it needs, and telemetry
/// packets from
/// params' values, raw values and an event time.
#[test]
fn encode_requests_encode_what_the_flags_do() {
    let dir = scratch("encode_requests_flags");
    fs::write(dir.join("full.json"), FULL_BUNDLE).unwrap();
    let examples = examples("");
    let cases: [(&Path, &[&str], &[&str], &str); 8] = [
        (
            &dir,
            &["full.json"],
            &[
                "--set",
                "sink_v1",
                "--command",
                "sink.configure",
                "--arg",
                "taps=[1.5,2]",
                "--target",
                "5",
            ],
            r#"{"command": "sink.configure", "set": "sink_v1", "arguments": {"taps": [1.5, 2]}, "target": 5}"#,
        ),
        (
            &dir,
            &["full.json"],
            &[
                "--set",
                "vendor_x_v2",
                "--command",
                "eps.load_table",
                "--arg",
                "table=c0ffee",
                "--arg",
                "slot=3",
            ],
            r#"{"command": "eps.load_table", "set": "vendor_x_v2", "arguments": {"table": "c0ffee", "slot": 3}}"#,
        ),
        (
            &dir,
            &["full.json"],
            &[
                "--set",
                "vendor_j_v1",
                "--command",
                "eps.set_mode",
                "--arg",
                "mode=SAFE",
                "--arg",
                "delay_s=2.5",
            ],
            r#"{"command": "eps.set_mode", "set": "vendor_j_v1", "arguments": {"mode": "SAFE", "delay_s": 2.5}}"#,
        ),
        (
            &dir,
            &["full.json"],
            &[
                "--set",
                "legacy_v1",
                "--command",
                "eps.set_mode",
                "--arg",
                "mode=NOMINAL",
                "--target",
                "box-1",
            ],
            r#"{"command": "eps.set_mode", "set": "legacy_v1", "arguments": {"mode": "NOMINAL"}, "target": "box-1"}"#,
        ),
        (
            &dir,
            &["full.json"],
            &["--set", "legacy_v1", "--command", "eps.set_mode"],
            r#"{"command": "eps.set_mode", "set": "legacy_v1"}"#,
        ),
        (
            &examples,
            &["toml/mission"],
            &[
                "--set",
                "drone_v1",
                "--packet",
                "SYS_STATUS",
                "--from",
                "1",
                "--value",
                "eps.bus_voltage=15.2",
                "--value",
                "eps.batt_remaining=76",
            ],
            r#"{"packet": "SYS_STATUS", "set": "drone_v1", "from": 1, "values": {"eps.bus_voltage": 15.2, "eps.batt_remaining": 76}}"#,
        ),
        (
            &examples,
            &["toml/mission"],
            &[
                "--packet",
                "SYS_STATUS",
                "--from",
                "1",
                "--value",
                "eps.bus_voltage=15.2",
                "--raw",
                "battery_remaining=76",
            ],
            r#"{"packet": "SYS_STATUS", "from": "1", "values": {"eps.bus_voltage": [15.2]}, "raw": {"battery_remaining": 76}}"#,
        ),
        (
            &examples,
            &["toml/mission", "xtce/demosat.xml"],
            &[
                "--set",
                "ccsds_sat_v1",
                "--packet",
                "EPS_HK",
                "--from",
                "101",
                "--at",
                "2026-06-01T12:00:00Z",
                "--value",
                "eps.bus_voltage=28.5",
                "--value",
                "eps.batt_current=1.5",
                "--value",
                "eps.mode=NOMINAL",
            ],
            r#"{"packet": "EPS_HK", "set": "ccsds_sat_v1", "from": 101, "at": "2026-06-01T12:00:00Z", "values": {"eps.bus_voltage": 28.5, "eps.batt_current": 1.5, "eps.mode": "NOMINAL"}}"#,
        ),
    ];
    for (dir, inputs, flags, line) in cases {
        let mut args = vec!["encode"];
        args.extend(inputs);
        args.extend(flags);
        args.extend(["--format", "json"]);
        let by_flags = morphc_in(dir, &args, None);
        let report: Value = serde_json::from_str(&stdout(&by_flags)).unwrap();
        let (out, requests) = requested(dir, inputs, line);
        assert_eq!(out.status.code(), by_flags.status.code(), "{line}");
        let mut request = requests[0].clone();
        assert_eq!(
            request.as_object_mut().unwrap().remove("line"),
            Some(json!(1))
        );
        assert_eq!(request, report["encode"], "{line}");
    }
}

/// What decode gives can be given back: each message of the walkthrough's
/// capture, decoded, then its raw record as a request, is the payload and
/// metadata the capture holds.
#[test]
fn encode_requests_take_back_what_decode_gives() {
    let fleet = examples("fleet");
    let capture = fs::read_to_string(fleet.join("drone.jsonl")).unwrap();
    let sent: Vec<Value> = capture
        .lines()
        .filter(|line| line.starts_with('{'))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let decoded = morphc_in(
        &fleet,
        &[
            "decode",
            "--family",
            "drone",
            "--records",
            "drone.jsonl",
            "--format",
            "json",
        ],
        None,
    );
    assert_eq!(decoded.status.code(), Some(0), "{}", stderr(&decoded));
    let report: Value = serde_json::from_str(&stdout(&decoded)).unwrap();
    let lines: String = report["decode"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| {
            let telemetry = &message["telemetry"];
            let request = json!({
                "packet": telemetry["packet"],
                "set": telemetry["set"],
                "from": telemetry["native_id"],
                "raw": telemetry["record"],
            });
            format!("{request}\n")
        })
        .collect();
    let (out, requests) = requested(&fleet, &[], &lines);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(requests.len(), sent.len());
    assert!(sent.len() >= 3);
    for (request, sent) in requests.iter().zip(&sent) {
        assert_eq!(request["telemetry"]["payload"], sent["hex"]);
        assert_eq!(request["telemetry"]["metadata"], sent["meta"]);
    }
}

/// A conformance case's tagged value (`spec/conformance.md` §3, §6) as
/// the JSON results write, which a request holds.
fn untagged(value: &Value) -> Value {
    let Some((kind, inner)) = value.as_object().and_then(|tagged| tagged.iter().next()) else {
        return value.clone();
    };
    match (kind.as_str(), inner) {
        ("list", Value::Array(items)) => items.iter().map(untagged).collect(),
        ("record", Value::Object(members)) => members
            .iter()
            .map(|(name, member)| (name.clone(), untagged(member)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        _ => inner.clone(),
    }
}

fn untagged_members(members: &Value) -> Value {
    members
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, value)| (name.clone(), untagged(value)))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// The hand-written conformance cases that encode, and the first file of
/// each generated kind, encode to the same result as requests in a file:
/// payload, metadata, record and the rest. Their values are tagged, and a
/// request's aren't, so a value of another kind than its type's (a float
/// for an integer argument, which the library takes) is one morphc may
/// refuse; it never encodes one differently.
#[test]
fn encode_requests_encode_the_conformance_cases() {
    let dir = scratch("encode_requests_conformance");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance");
    let mut files = Vec::new();
    for suite in ["encoding", "encoding_telemetry"] {
        for at in [root.join(suite), root.join(suite).join("oracle")] {
            for entry in fs::read_dir(&at).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                let generated = at.ends_with("oracle");
                if name.ends_with(".json") && (!generated || name.ends_with("-00.json")) {
                    files.push(path);
                }
            }
        }
    }
    files.sort();
    let (mut same, mut refused) = (Vec::new(), 0);
    for path in &files {
        let file: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        fs::write(dir.join("defs.json"), file["definitions"].to_string()).unwrap();
        let cases = file["cases"].as_array().unwrap();
        let lines: String = cases
            .iter()
            .map(|case| {
                let asked = &case["request"];
                let mut request = serde_json::Map::new();
                request.insert("set".to_string(), asked["set"].clone());
                if asked.get("command").is_some() {
                    request.insert("command".to_string(), asked["command"].clone());
                    request.insert(
                        "arguments".to_string(),
                        untagged_members(&asked["arguments"]),
                    );
                    if let Some(id) = asked.get("native_id") {
                        request.insert("target".to_string(), id.clone());
                    }
                    if let Some(link) = asked.get("link") {
                        request.insert("link".to_string(), untagged_members(link));
                    }
                } else {
                    request.insert("packet".to_string(), asked["packet"].clone());
                    request.insert("from".to_string(), asked["native_id"].clone());
                    let values = asked["params"]
                        .as_object()
                        .unwrap()
                        .iter()
                        .map(|(name, values)| {
                            let values = values.as_array().unwrap().iter().map(untagged);
                            (name.clone(), values.collect::<Value>())
                        })
                        .collect::<serde_json::Map<_, _>>();
                    request.insert("values".to_string(), values.into());
                    request.insert("raw".to_string(), untagged_members(&asked["raw"]));
                    for key in ["at", "booted"] {
                        if let Some(instant) = asked.get(key) {
                            request.insert(key.to_string(), instant.clone());
                        }
                    }
                }
                format!("{}\n", Value::Object(request))
            })
            .collect();
        let (_, requests) = requested(&dir, &["defs.json"], &lines);
        assert_eq!(requests.len(), cases.len(), "{}", path.display());
        for (case, request) in cases.iter().zip(&requests) {
            let Some(expected) = case.get("encoded") else {
                continue;
            };
            let name = format!(
                "{}/{}",
                path.file_name().unwrap().to_string_lossy(),
                case["name"].as_str().unwrap()
            );
            if request["ok"] == false {
                assert_eq!(
                    request["error"]["code"], "morphc.invalid_request",
                    "{name}: {request}"
                );
                refused += 1;
                continue;
            }
            let mut encoded = request
                .get("packet")
                .or_else(|| request.get("telemetry"))
                .unwrap_or_else(|| panic!("{name}: {request}"))
                .clone();
            encoded.as_object_mut().unwrap().remove("def_version");
            assert_eq!(&encoded, expected, "{name}");
            same.push(name);
        }
    }
    assert!(same.len() >= 200, "{} cases", same.len());
    assert!(
        refused * 5 < same.len(),
        "{refused} refused, {}",
        same.len()
    );
    // Refusing a case passes above, so these are named: lists, a list of
    // lists, link values, an enum's label as a param's value, and a raw
    // float that isn't finite, as results write them.
    for case in [
        "grid-commands-00.json/request-00-lab.c0",
        "arguments.json/a-list-and-its-count",
        "bit_order.json/records-that-end-on-a-byte",
        "raw_values.json/records-from-lists",
        "raw_values.json/no-records",
        "binary.json/params-through-their-conversions",
        "floats.json/infinities-keep-their-sign",
        "floats.json/a-nan-without-bits-is-the-quiet-nan",
    ] {
        assert!(same.iter().any(|name| name == case), "{case}");
    }
}

/// A param the packet holds several times is given as a JSON array, and
/// an enum's label in one is the label: it was read with its quotes, so
/// no state matched.
#[test]
fn encode_packet_takes_labels_in_a_list_of_values() {
    let dir = scratch("encode_labels");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance");
    let file: Value = serde_json::from_str(
        &fs::read_to_string(root.join("encoding_telemetry/binary.json")).unwrap(),
    )
    .unwrap();
    fs::write(dir.join("defs.json"), file["definitions"].to_string()).unwrap();
    let out = morphc_in(
        &dir,
        &[
            "encode",
            "defs.json",
            "--packet",
            "HK",
            "--from",
            "7",
            "--value",
            "eps.volts=28.5",
            "--value",
            "eps.mode=[\"NOMINAL\"]",
            "--value",
            "eps.temp=21.5",
            "--raw",
            "samples=[9,8]",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("  payload 07016f5401086602090805fd\n"),
        "{}",
        stdout(&out)
    );
}

/// A deprecated command is warned about once, however many requests send
/// it.
#[test]
fn encode_requests_warn_once_about_a_deprecated_command() {
    let dir = scratch("encode_requests_deprecated");
    let deprecated = FULL_BUNDLE.replacen(
        "\"eps.load_table\": {",
        "\"eps.load_table\": { \"deprecated\": \"use eps.load\",",
        1,
    );
    assert_ne!(deprecated, FULL_BUNDLE);
    fs::write(dir.join("full.json"), deprecated).unwrap();
    let line = r#"{"command": "eps.load_table", "set": "vendor_x_v2", "arguments": {"table": "c0ffee", "slot": 3}}"#;
    let out = morphc_in(
        &dir,
        &["encode", "full.json", "--requests", "-", "--all-warnings"],
        Some(&format!("{line}\n{line}\n")),
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stderr(&out)
            .matches("warning[morphc.deprecated_command]: command eps.load_table is deprecated")
            .count(),
        1,
        "{}",
        stderr(&out)
    );
    assert_eq!(
        stdout(&out).matches("  deprecated: use eps.load\n").count(),
        2
    );
}
