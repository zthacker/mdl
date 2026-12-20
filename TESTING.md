# Testing MDL

How MDL is checked: what CI runs and when, what each kind of test covers
and how long it runs, and how to add conformance cases for a new feature.
The specifications in `spec/` are normative, so every expected value in a
test is worked out from them. A snapshot (the generated conformance cases,
the XTCE golden bundles, the kitchen sink's TOML twin) is read against
them each time it's regenerated.

## What CI runs

[`.github/workflows/check.yml`](.github/workflows/check.yml):

| Job | When | What |
| --- | --- | --- |
| `just check` | every push to `main` and every pull request | formatting and clippy (`-D warnings`) for the workspace and the fuzz harness; every test, property tests at 256 cases each; the core's tests again with `serde_json/arbitrary_precision`, which any crate in a consumer's build can turn on; the docs with `-D warnings`; the release scripts' tests and `scripts/release.sh check` |
| tests on the minimum Rust (`msrv`) | every push to `main` and every pull request | `cargo test --workspace --locked` on the minimum supported Rust ([RELEASING.md](RELEASING.md#the-toolchain-and-the-minimum-rust)) |
| this tree beside the last release | every push to `main` and every pull request | `just compat`: this tree's morphc beside the last release's, built from its tag, over every definitions document the conformance suites hold, the full fixture in JSON and TOML, and the TOML examples. Definitions the last release reads build to the same store with both, byte for byte, and to the same artifacts when they state this tree's IR version; definitions that need a newer IR, and the stores built from them, the last release refuses by naming the version they need. Then the conformance cases the last release shipped run against this tree as they were, so a case edited to fit a change still fails |
| fuzz targets build | every push to `main` and every pull request | every fuzz target built as the fuzz jobs build it, so a harness that stops building fails before it's merged |
| Elixir binding | every push to `main` and every pull request | `just elixir` on Elixir 1.18 with OTP 25 and on Elixir 1.20 with OTP 29, the oldest and newest the binding supports |
| C ABI | every push to `main` and every pull request | `just c`: the crate's formatting, clippy and tests, which run every conformance suite through the ABI and build a C program against the header |
| C ABI under Miri | every push to `main` and every pull request | `just c-miri`: the unsafe code's tests under Miri, on the fuzz jobs' nightly |
| C++ binding | every push to `main` and every pull request | `just cpp` with `g++-14` and with `clang++-18`: the header's tests (its allocations counted over a simulated asset's loop, a dropped status refused by the compiler, and one runtime called from eight threads, under ThreadSanitizer too, among them), its example, the README's build lines as printed and every conformance case, as C++20 and C++23, without exceptions or RTTI, under ASan and UBSan |
| C ABI and C++ binding, macOS | every push to `main` and every pull request | the C ABI's tests and `just cpp` with Apple's Clang and its standard library |
| C++ binding in Bazel | every push to `main` and every pull request | `just cpp-bazel` on Bazel 8 and Bazel 9, with GCC 14: the README's BUILD lines import the library and both headers, and Bazel builds and runs the API test, the loop and the example as C++23 |
| C ABI and C++ binding, big-endian | every push to `main` and every pull request | `just big-endian`: the C ABI's tests, its C program built for the target, and `just cpp` without the sanitizers, on s390x under QEMU, the C++ cases written by the runner's own build |
| C ABI and C++ binding, Windows | every push to `main` and every pull request | the C ABI's tests, its C program built by MSVC as C, and `bindings/cpp/check.sh` with MSVC: the header's tests, its example, the README's build line as printed and every conformance case, as C++20 and as MSVC's newest standard, without exceptions or RTTI, under ASan |
| property tests at 10,000 cases | pushes to `main` | `just props` |
| fuzz, one job a target | pushes to `main` | each target for 60 seconds; `layouts` and `shapes` for 300 |

Every action is pinned to a commit, every job to a runner image
(`ubuntu-24.04`), the fuzz nightly to a date (`MDL_FUZZ_TOOLCHAIN`) and
cargo-fuzz to a version, so a failure reproduces.

## Before a change merges

CI runs the property tests at depth and the fuzzers only after a merge, on
`main`, so a change does more than pass check.yml:

- `just check`, `just elixir`, `just c` and `just cpp` pass. The bindings
  build the core from source, so a core change can break them.
- A change to decoding, encoding, validation, a frontend or the testkit
  passes `just props`, and the fuzz targets it reaches have run for a
  while (below).
- A test written for a bug fails with the bug put back: put it back by
  hand, see the test fail, then restore the file exactly.
- Snapshots it changes are regenerated on purpose and their diffs read:
  the generated conformance cases (`just conformance`), the XTCE golden
  bundles (`UPDATE_XTCE_GOLDEN=1 cargo test -p morpheus-mdl-xtce --test
  golden`) and the kitchen sink's TOML twin (`UPDATE_TOML_TWIN=1 cargo
  test -p morpheus-mdl-toml --test equivalence`).
- `spec/` says what it does, [CHANGELOG.md](CHANGELOG.md) lists it under
  `[Unreleased]`, and the README and `examples/` cover what users see.

## Property tests

The property tests use [proptest](https://docs.rs/proptest). Their
generators are in `crates/mdl-testkit`, which never calls MDL's decoder or
encoder: it packs each message, or works out each payload, by its own
reading of the specifications, so a test compares two independent
readings.

| Test | What it checks |
| --- | --- |
| `crates/mdl/tests/round_trip.rs` | any bundle the IR's shape allows reads and writes back to the same canonical JSON and digest, a loose spelling reads as the same bundle, and two bundles are equal exactly when their canonical JSON is |
| `crates/mdl/tests/layouts.rs` | random valid layouts, binary and JSON, times among their fields (those a condition, count, length or identify key reads, raw, too), validate and build, and decode every message packed for them to exactly the raw values, samples and event time the testkit worked out; a damaged message fails with exactly the error it worked out |
| `crates/mdl/tests/commands.rs` | random command layouts, time arguments among them: each request encodes to exactly the payload the testkit worked out from `spec/encoding.md`, and the payload decodes back to the command |
| `crates/mdl/tests/telemetry_encoding.rs` | every message the testkit packed, decoded and encoded again, gives a payload that decodes to the same packet, record and samples, a time param's instant as near as its field's count or text holds it (`spec/encoding.md` §3.1) |
| `crates/mdl/tests/fleet.rs` | random fleets: messages routed by alias, version or binding at their ground time, identified, or refused with the error their fault calls for |
| `crates/mdl/tests/overlays.rs` | a bundle split into a smaller bundle and an overlay gives back the whole bundle when the overlay is laid on it |
| `crates/mdl/tests/bindings_files.rs` | random bindings files resolve every native id at every instant as `spec/bindings.md` says, and faulty ones give exactly the diagnostics it calls for |
| `crates/mdl-toml/tests/round_trip.rs` | any bundle spelled in TOML reads as the bundle its JSON reads as |

Unit modules beside the code have property tests of their own: bits,
checksums, conversions, time, units, the JSON reader and others.

`just check` runs 256 cases a property, proptest's default. `just props`
runs 10,000, in the `props` profile: optimized, with the overflow checks
and debug assertions a release build drops, which are what integer edge
cases trip. `PROPTEST_CASES` sets any other count. A failure prints the
smallest case proptest found and records its seed in the test's
`.proptest-regressions` file, which is committed, so every later run tries
it first.

The kitchen sink, `crates/mdl/tests/fixtures/full_bundle.json`, uses every
kind and option the IR has, which `crates/mdl/tests/coverage.rs` checks
against the testkit's list of them (`mdl_testkit::coverage`). The
testkit's own tests check that its generators reach each one too
(`bundles_reach_every_feature_of_the_ir` and the other `reach_every`
tests), and that its refused command requests reach every error code
they're meant to (`faults_reach_every_code` and the others). A new IR
feature goes into the list, the kitchen sink and its TOML twin, and the
generators.

## Fuzzing

Each target in `fuzz/` takes libFuzzer's bytes and panics when something
the specifications or the API promise doesn't hold; a panic inside MDL is
a bug on its own. What each target checks is in `crates/mdl-fuzz`:

| Target | Input | What it checks |
| --- | --- | --- |
| `canonical` | any bytes, as JSON | what reads strictly also reads without duplicate keys and has a canonical form; a canonical form reads strictly and is its own canonical form |
| `read` | any bytes, as a bundle | the reader and the JSON frontend both read it or neither, as the same bundle |
| `artifact` | any bytes, as an artifact | one that reads has its canonical text's digest, and reads from that text again as itself |
| `bindings` | a bindings file | what reads is checked against the kitchen sink; every error and diagnostic has a message |
| `toml` | TOML files, split at NUL bytes | every span a diagnostic gives lies in a file read, and the frontend's own diagnostics come in file order |
| `xtce` | XTCE documents, split at NUL bytes | the same, for the importer with its default options |
| `decode` | metadata and a payload for the kitchen sink | decoding the same message twice gives the same result, and what decodes passes the decoded-message checks |
| `decode_command` | metadata and a command payload for the kitchen sink | what decodes passes the command payload checks |
| `encode` | a command request for the kitchen sink | what encodes decodes back to the same command with every argument the catalog gives it, and the decoded request encodes again |
| `units` | one or two unit codes | a code converts a value to itself unchanged; two codes are compatible both ways or neither, and convert exactly when they're compatible |
| `timestamp` | an instant, in MDL's spelling and as RFC 3339 | MDL's spelling reads only as itself, and an instant read either way writes back in it and reads back the same |
| `shapes` | a seed for the testkit's bundle generator | the bundle reads as the testkit says |
| `layouts` | a kind of layout, a seed and damage to plant | a valid definition the testkit generates decodes its own first payload, damaged as the input says, and passes the decoded-message or command payload checks |

Every target that reaches a bundle goes on as a consumer would: validates
it, builds its artifacts, reads each back with its digest, and assembles
each family. Past validation, every step must work.

`just fuzz <target> [seconds]` runs one target, 60 seconds by default
(nightly Rust and `cargo install cargo-fuzz`), as a release build with
debug assertions and overflow checks, at most 10 seconds an input and 512
MB an allocation. The files:

- `fuzz/seeds/<target>`: hand-picked inputs; for `layouts`, four for each
  generator, made as `LAYOUT_KINDS` says.
- `fuzz/corpus/<target>`: the corpus grown from them, committed. `just
  fuzz-cmin <target>` adds what a run found that adds coverage, up to 4 KB
  an input, and removes nothing; `just fuzz-reset <target>` minimizes it
  again from the seeds, now and then.
- `fuzz/grown/<target>`: what a local run finds, untracked.
- `fuzz/regressions/<target>`: each crash found, kept once fixed.
- `fuzz/dicts`: the JSON, TOML and XML dictionaries the targets use.

`crates/mdl-fuzz/tests/replay.rs` runs every committed input through its
target on stable Rust, in `just check`, so a regression shows without
libFuzzer. `layouts` and `shapes` keep seeds only: a change to a generator
changes what a seed makes, so a crash they find is kept as a unit test of
its definition and payload instead. After `Cargo.lock` changes, `just
fuzz-lock` gives the harness the same versions.

How long: CI runs each target for 60 seconds a push to `main` (300 for
`layouts` and `shapes`, whose inputs each build a whole definition, about
10 a second for `layouts`). For every target but those two, which keep
seeds only, it keeps what each run grows in a cache the next run starts
from, so coverage builds up across pushes. A change to what a target
reaches gets a longer local run before it merges, half an hour or more
(`just fuzz decode 1800`), and what it finds is added with `just
fuzz-cmin`.

A crash in CI is uploaded as the run's `fuzz-crash-<target>` artifact.
In `fuzz/`, `cargo +nightly fuzz run --debug-assertions <target> <file>`
reproduces it and `cargo +nightly fuzz tmin --debug-assertions <target>
<file>` shrinks it. `--debug-assertions` matters: `just fuzz` and CI build
with it, and without it an integer overflow doesn't panic. Once fixed,
the input goes in `fuzz/regressions/<target>`. An input kept for time,
memory or a leak needs a unit test as well: the replay test has no memory
limit or leak checker.

## The XTCE corpus

`just corpus <dir>` tries the XTCE importer on real documents. Each `.xml`
file under `<dir>` that holds a SpaceSystem is imported, alone and, if
alone it has references it can't resolve, with the rest of its directory;
what imports is validated and built, and each packet decoded from payloads
made for it, under the fuzz targets' checks. The report,
`target/xtce-corpus.md`, says what each import gave and what was refused
and why; the run fails only for a bug in MDL. No corpus is committed or
run in CI. Public XTCE to try: [Yamcs](https://github.com/yamcs/yamcs)
(its `examples` and the test resources of `yamcs-core` and `yamcs-xtce`)
and [space_packet_parser](https://github.com/medley56/space_packet_parser)
(`tests/test_data`).

## Conformance cases

The conformance suites ([spec/conformance.md](spec/conformance.md)) say
what MDL does as language-neutral JSON files under `conformance/`, which
any implementation or binding can run. This repository runs them in four
places: `crates/mdl/tests/conformance.rs` (and `conformance_canonical.rs`
for canonical JSON), which also checks that each section a case cites is
a heading of its file, the Elixir binding's
`bindings/elixir/test/mdl/conformance_test.exs`, the C ABI's
`bindings/c/tests/conformance.rs` and the C++ binding's
`bindings/cpp/tests/conformance.cpp`.

Their expected results come from three places, none of them MDL's output:

- **By hand.** The files directly in a suite's directory. Each case cites
  the narrowest sections its result follows from (`spec`) and shows how
  (`note`).
- **The testkit's oracle.** The files in each suite's `oracle/`
  directory. The oracle builds each message from values it chose, or each
  payload from a request, and works forward from the specifications to the
  result or the error, in code separate from MDL's. It has the same
  authors as MDL and the property tests run MDL against it, so the two
  agree by construction; the hand-written cases and other implementations
  are the check on a misreading they share. `just conformance` writes them
  from fixed seeds. They're a snapshot: regenerate them on purpose, read
  the diff, and run both runners again.
- **A JavaScript engine.** The canonical JSON vectors, which
  `node conformance/canonical/generate.mjs` writes, since RFC 8785 is
  defined against ECMAScript's number formatting.

### Adding cases for a new feature

1. **By hand.** Add cases to the file of the suite whose behavior changed,
   or a new file in its directory (the runners read every `.json` file
   under it). Work each expected result out from the spec text, cite the
   narrowest sections, and show the arithmetic in the note: a byte layout,
   a conversion worked through. Cover the errors the feature adds as well
   as the values. Run `cargo test -p morpheus-mdl --test conformance`,
   `just elixir`, `just c` and `just cpp`.
2. **Generated.** Teach the testkit the feature: a generator in
   `crates/mdl-testkit/src/layout` that makes layouts using it, with the
   result each message or request gives by the oracle's own reading of the
   spec, and damage that trips each error it adds. Add a property test in
   `crates/mdl/tests` that runs MDL against it. Then add a `Kind` in
   `crates/mdl-testkit/src/bin/conformance.rs` (its name, the generator,
   how many layouts, and what its files hold) and run `just conformance`.
   Give it a fuzz kind too: append its name to `LAYOUT_KINDS` in
   `crates/mdl-fuzz/src/generated.rs` (at the end, so every committed seed
   keeps its generator) and add its four seeds to `fuzz/seeds/layouts`,
   made as that list's doc says; a unit test checks each seed names its
   generator.
   Each kind draws from seeds of its own (its name, then its index), so a
   new kind leaves the other kinds' files as they were; a change to a
   generator they share changes them, and the diff shows it.
3. **A new suite**, for a new kind of case (as telemetry encoding was):
   its file format in `spec/conformance.md`, as a new section and a row of
   §1; its directory under `conformance/`; and a runner in both places
   (§7).
