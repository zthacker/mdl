# Releasing MDL

A release is a GitHub release of a commit on `main`, and the tag `vX.Y.Z`
on that commit. A maintainer pushes a commit that changes the workspace's
version; the release workflow
([`.github/workflows/release.yml`](.github/workflows/release.yml)) checks,
tests, builds and attests that commit and drafts the release; the
maintainer reads the draft over and publishes it, which creates the tag.

## What a release holds

- **A version**, the workspace's (`version` under `[workspace.package]` in
  `Cargo.toml`), which every crate shares, as each language binding will
  ([compatibility](spec/compatibility.md) §6). The crates follow semantic
  versioning for their Rust API, and before 1.0 a minor release may
  change it. What a release reads and writes (the IR, the store format,
  the result format) follows the compatibility rules whatever the
  version, and the changelog states it.
- **Notes**: the version's section of [CHANGELOG.md](CHANGELOG.md).
- **morphc for each platform**, `morphc-X.Y.Z-<target>.tar.gz`, holding
  `morphc`, both licenses and the README, with its SHA-256 beside it in
  `morphc-X.Y.Z-<target>.tar.gz.sha256`. The targets are
  `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`, statically
  linked so they run on any Linux distribution, and `aarch64-apple-darwin`,
  macOS on Apple silicon. They're built with the Rust the workflow pins
  (`RUST`), from the committed `Cargo.lock`, with nothing cached, and each
  runs the README's worked example before it's packaged. The macOS binary
  isn't signed with an Apple Developer ID or notarized.
- **The Elixir binding's native library for each platform**,
  `libmdl_nif-vX.Y.Z-nif-2.15-<target>.so.tar.gz` (rustler_precompiled's
  name), with its `.sha256`, for `x86_64-unknown-linux-gnu`,
  `aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-musl`,
  `aarch64-unknown-linux-musl`, `aarch64-apple-darwin` and
  `x86_64-apple-darwin` (`scripts/nif.sh`). The glibc ones are built on
  AlmaLinux 8 and checked to need no glibc newer than 2.28; the musl ones
  link musl dynamically and need `libgcc` (Alpine's package of that name).
  On each platform the binding's tests run on the packaged library,
  loaded as a Hex install would load it, before it's released. A mirror
  of these archives, which an app can download from instead
  (`bindings/elixir/README.md`), holds them unchanged and under these
  names, in a directory per version; the package's checksums decide what
  loads.
- **The C ABI's library with the C and C++ headers**,
  `mdl-c-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz`, with its `.sha256`
  (`scripts/c-lib.sh`): `lib/libmdl_c.a`, `include/mdl.h`,
  `include/mdl.hpp`, a README, both licenses and the `Cargo.lock` the
  library was built from, for C and C++ programs whose build has no Rust. The library is static and built on AlmaLinux
  8, so it links on glibc 2.28 and later, and a program runs on the glibc
  it was linked on and later ones. Before it's
  released, the C++ binding's checks (its tests and every conformance
  case, under ASan and UBSan) run on the packaged library and headers,
  there and on the runner, the archive's README's own line builds the
  example, and Bazel builds and tests on the archive as that README
  says to import it.
- **`SHA256SUMS`**, every archive's SHA-256 in one file.
- **A build provenance attestation for each archive**: a signed statement,
  kept by GitHub, of the repository, commit and workflow run that built
  it, which `gh attestation verify` checks.

The Elixir binding is on Hex as the package `mdl`, at the release's
version, from 0.2.0 on; step 9 publishes each version once its GitHub
release is out. The package holds no native source: it downloads the
release's native library for its platform. On a platform the release
doesn't build for, Elixir users depend on this repository at the
release's tag, which builds the library from source. The crates aren't
on crates.io (`publish = false`); once they are, the package can carry
its native source and build from it too.

## Where each archive is built, and why

| Archives | Built on | Why |
| --- | --- | --- |
| morphc, `x86_64-unknown-linux-musl` | `ubuntu-24.04` | Rust's musl targets link musl into the binary, and morphc has no C, so one binary runs on any Linux distribution. The workflow refuses a binary that links anything at run time. |
| morphc, `aarch64-unknown-linux-musl` | `ubuntu-24.04-arm` | The same, built on an Arm runner rather than cross-compiled, so the worked example runs on the binary that's released. |
| morphc, `aarch64-apple-darwin` | `macos-15` | macOS on Apple silicon. There's no Intel macOS morphc; build it from source there. |
| Elixir library, `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` | AlmaLinux 8, in Docker on the Ubuntu runner of each architecture; tested on Elixir's Debian image | A NIF is loaded into the BEAM, so it links the system's C library dynamically, as the BEAM does. glibc's symbols are versioned, and a library built against a newer glibc can need symbols an older one lacks, so it's built against the oldest glibc MDL supports: 2.28, AlmaLinux 8's (RHEL 8, maintained until 2029). It loads on RHEL and its rebuilds from 8, Debian from 10 and Ubuntu from 20.04. `scripts/nif.sh check` refuses a symbol newer than 2.28, or a private one. |
| Elixir library, `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl` | Elixir's Alpine image, built and tested there | For a BEAM on Alpine. Rust's musl targets link musl statically by default, but a NIF shares the BEAM's C library, so `bindings/elixir/native/mdl_nif/.cargo/config.toml` links it dynamically (`-crt-static`); the library then needs `libgcc_s`, from Alpine's `libgcc`, which Alpine's Erlang needs too. |
| Elixir library, `aarch64-apple-darwin`, `x86_64-apple-darwin` | `macos-15`, `macos-15-intel` | Developers running Elixir on either kind of Mac. Each is built and tested on its own kind of runner. |
| C library, `x86_64-unknown-linux-gnu` | AlmaLinux 8, in Docker on `ubuntu-24.04`; tested there with its GCC 14 (`gcc-toolset-14`) and on the runner with `g++-14` | A static library takes its C library from the program that links it, and what it was compiled against decides the oldest that can be: glibc 2.28, as for the Elixir library. It holds no C++, so it ties a program to no C++ standard library, compiler or standard. Other platforms build it from source (`bindings/c/README.md`). |

The Linux images are pinned by digest, and Rust in them comes from a
pinned rustup (`scripts/install-rust.sh`). Each library is tested on the
oldest Elixir and OTP the binding supports.

### A Linux-only deployment

A deployment that runs only on Linux uses the morphc archive for its
machines' architecture, and the library for the C library and
architecture its BEAM runs on: glibc on a Debian, Ubuntu or RHEL-family
image, musl on Alpine. Nothing has to change to use only those. To stop
building the macOS archives in a copy of this repository:

1. Remove the `aarch64-apple-darwin` entry from the `build` job's matrix
   in `release.yml`, and both `-apple-darwin` entries from the `nif` job's.
2. Remove the same two from `targets` in
   `bindings/elixir/lib/mdl/native.ex`. `just check`, `just
   release-check` and the release workflow's verify job refuse a release
   whose two lists differ.
3. Change what names the macOS archives: the count in step 6 below
   (fifteen files: two morphc archives, four native libraries and the C
   library, each with its `.sha256`, and `SHA256SUMS`) and the lists in
   "What a release holds"
   above; in `README.md`, the download instructions and "Other
   languages"; and the platforms in `bindings/elixir/README.md`.

An Elixir developer on a Mac then depends on the repository at a
release's tag, which builds the library from source. The glibc or musl
libraries can be dropped the same way, from both lists.

## Build provenance attestations

**How they're made.** The release job checks each archive against its
`.sha256`, writes `SHA256SUMS`, then runs `actions/attest-build-provenance`
over every archive:

1. It asks GitHub for an OIDC token naming the run: the repository, the
   workflow file, the ref and the commit. That's what the job's
   `id-token: write` permission is for.
2. Sigstore's public certificate authority (Fulcio) exchanges the token
   for a short-lived signing certificate that holds that identity.
3. The action signs an in-toto statement whose subjects are the archives'
   SHA-256 digests, with a SLSA provenance v1 predicate (the repository,
   workflow, commit and run), and records the signature in Sigstore's
   public transparency log (Rekor).
4. It stores the result, a Sigstore bundle, with GitHub under the
   repository (`attestations: write`).

One attestation covers every archive of a release. Dry runs make none.
`SHA256SUMS` and the `.sha256` files aren't attested; they're checked
against the archives, which are.

The certificate names the release workflow at the ref its run was for.
Releases run on pushes to `main`, or by hand on `main`, so the identity is
`https://github.com/zthacker/mdl/.github/workflows/release.yml@refs/heads/main`,
issued by `https://token.actions.githubusercontent.com`. That holds for a
private repository too, but there it's signed by GitHub's own Sigstore
instance and recorded in no public log: `gh attestation verify` still
checks it, and the cosign and public trusted root steps below don't apply
as written.

**Verifying with the GitHub CLI**, version 2.102.0 or later (earlier ones
matched `--signer-workflow` as a prefix only). It needs a login, even for
a public repository:

```sh
gh attestation verify morphc-X.Y.Z-<target>.tar.gz --repo zthacker/mdl \
  --signer-workflow zthacker/mdl/.github/workflows/release.yml \
  --source-ref refs/heads/main --deny-self-hosted-runners
```

Offline, download the bundle and Sigstore's trusted root on a connected
machine, then verify on the offline one, which needs no login:

```sh
gh attestation download morphc-X.Y.Z-<target>.tar.gz --repo zthacker/mdl \
  --predicate-type https://slsa.dev/provenance/v1
# writes sha256:<digest>.jsonl (sha256-<digest>.jsonl on Windows)
gh attestation trusted-root > trusted_root.jsonl

gh attestation verify morphc-X.Y.Z-<target>.tar.gz --repo zthacker/mdl \
  --bundle "sha256:<digest>.jsonl" --custom-trusted-root trusted_root.jsonl \
  --signer-workflow zthacker/mdl/.github/workflows/release.yml \
  --source-ref refs/heads/main --deny-self-hosted-runners
```

A bundle is checked against the names in its certificate, so verifying
from one doesn't notice a repository renamed since. Fetch the trusted root
again whenever newly signed files come in.

**Verifying with cosign** (3.1.3 or later). The bundle is a standard
Sigstore bundle. cosign reads one bundle a file, and a downloaded `.jsonl`
can hold several (one for each run that released the version), so take
one line:

```sh
head -n 1 "sha256:<digest>.jsonl" > morphc.sigstore.json
cosign verify-blob-attestation --bundle morphc.sigstore.json \
  --type https://slsa.dev/provenance/v1 \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity https://github.com/zthacker/mdl/.github/workflows/release.yml@refs/heads/main \
  morphc-X.Y.Z-<target>.tar.gz
```

`--type` is required, since cosign otherwise expects its own predicate
type. Offline, add `--trusted-root` with Sigstore's public trusted root
as a file of its own: `gh attestation trusted-root` prints it as one of
its lines, beside GitHub's own root; it's the line whose certificate
authority is `https://fulcio.sigstore.dev`. With release immutability on,
GitHub also attests a published release's assets itself, under another
predicate type, which `gh release verify-asset vX.Y.Z FILE --repo
zthacker/mdl` checks.

Getting a bundle with no GitHub CLI at all is awkward: the REST API lists
a digest's attestations (`GET
/repos/zthacker/mdl/attestations/sha256:<digest>`), but each one's
`bundle_url` serves the bundle Snappy-compressed, which GitHub doesn't
document (gh's own client decompresses it). A copy whose consumers
have no `gh` can publish the bundle with the release instead: the action
writes it to the file its `bundle-path` output names.

**Where GitHub's attestations aren't available**, as in a copy built on
other CI, sign `SHA256SUMS`, which covers every archive by its digest.
With cosign keyless signing, the CI's OIDC token stands in for GitHub's.
On GitLab, the job declares an `id_tokens` entry `SIGSTORE_ID_TOKEN` with
`aud: sigstore`, which cosign reads, and runs:

```sh
cosign sign-blob --yes --bundle SHA256SUMS.sigstore.json SHA256SUMS
```

cosign 2.x also needs `--new-bundle-format` there. A consumer checks the
signature, then the archives:

```sh
cosign verify-blob SHA256SUMS --bundle SHA256SUMS.sigstore.json \
  --certificate-identity "https://gitlab.com/GROUP/PROJECT//.gitlab-ci.yml@refs/tags/vX.Y.Z" \
  --certificate-oidc-issuer https://gitlab.com
sha256sum -c --ignore-missing SHA256SUMS
```

The identity is the pipeline's configuration at its ref (the double
slash is GitLab's). This shows which pipeline signed the checksums. Unlike
GitHub's attestation, it carries no provenance generated by the platform.

For sites that can't reach Sigstore at all, a maintainer's key signs
`SHA256SUMS` instead, its public key published where consumers already
trust it. With minisign:

```sh
minisign -G -p minisign.pub -s minisign.key                 # once
minisign -Sm SHA256SUMS -s minisign.key -t "MDL X.Y.Z"      # writes SHA256SUMS.minisig
minisign -Vm SHA256SUMS -p minisign.pub                     # a consumer
```

The `-t` comment is signed, so it names the version a signature is for.
With GPG:

```sh
gpg --armor --detach-sign --local-user <fingerprint> --output SHA256SUMS.asc SHA256SUMS
gpg --verify SHA256SUMS.asc SHA256SUMS
```

Then `sha256sum -c --ignore-missing SHA256SUMS` checks the archives.

## Once, in the repository's settings

- **Release immutability** (Settings, General, Releases, "Enable release
  immutability"). A published release's assets can't then be changed or
  deleted, and its tag can't be moved or deleted while the release
  exists; a deleted release's tag name can't be used again. Drafts stay
  editable, which is why the workflow makes one and you publish it. It
  applies to releases published after it's turned on.
- **A tag ruleset for `v*`** that lets only the repository's admins
  create, move or delete release tags (Settings, Rules, Rulesets, New
  ruleset, New tag ruleset: target the pattern `v*`, turn on "Restrict
  creations", "Restrict updates" and "Restrict deletions", and add the
  Repository admin role to the bypass list). Publishing a draft creates
  its tag as whoever publishes it, so an admin's Publish goes through; in
  an organization whose maintainers publish too, add the Maintain role to
  the bypass list. It stops anyone else making a `v` tag by hand.

## The toolchain and the minimum Rust

`RUST` in the release workflow is the Rust every release is built and
tested with. Bump it on purpose, in a commit of its own, once `just check`
passes on that Rust.

The minimum supported Rust is a separate number: 1.88, `rust-version` in
`Cargo.toml`, which CI's `msrv` job tests every change on. It doesn't move
with `RUST`, and it's raised:

- only when something needs it: a dependency version MDL needs, for a fix
  or a feature, or a language or library feature that makes the code
  clearly simpler or safer, never only to keep up;
- only in a minor release (before 1.0, `0.x.0`), never in a patch release;
- only to a Rust released at least six months before the release that
  raises it;
- in one commit that changes `rust-version`, the `msrv` job in
  `check.yml`, the README's two mentions and the comment beside
  `rust-version` in `bindings/elixir/native/mdl_nif/Cargo.toml`, so CI
  tests the new minimum from then on. The release's changelog section
  names it, as each section says what Rust the release builds on.

The workspace's resolver (`resolver = "3"`) prefers, when `cargo update`
picks versions, dependencies that build on `rust-version`, and the `msrv`
job fails on one that doesn't.

The Elixir binding's native library builds with Rustler, whose own minimum
is above MDL's: building the binding from source needs Rust 1.91
(`rust-version` in `bindings/elixir/native/mdl_nif/Cargo.toml`, named in
`bindings/elixir/README.md`). The precompiled libraries need no Rust. The
binding supports Elixir 1.18 and OTP 25 and later, the oldest CI tests;
raising those follows the rules above.

## Making a release

1. **Set the version.** On a branch, set `version` under
   `[workspace.package]` in `Cargo.toml`, and to the same the Elixir
   binding's `@version` in `bindings/elixir/mix.exs`, the C ABI's
   `version` in `bindings/c/Cargo.toml`, its header's `MDL_VERSION` in
   `bindings/c/include/mdl.h` and the C++ header's `mdl::version` in
   `bindings/cpp/include/mdl.hpp` (`just c` fails while the C ABI's two
   differ from the workspace's, `just cpp` while the two headers differ,
   and `just release-check` while any of them differs from the
   workspace's). Then update the four lockfiles that record the workspace
   crates' versions. Each command changes only those version lines:

   ```sh
   cargo update --workspace
   cargo update --workspace --manifest-path fuzz/Cargo.toml
   cargo update --workspace --manifest-path bindings/elixir/native/mdl_nif/Cargo.toml
   cargo update --workspace --manifest-path bindings/c/Cargo.toml
   ```

   Then update the READMEs where they name the version: the download
   and `cargo install` lines in `README.md`, `morphc --version`'s output
   in `crates/morphc/README.md`, and both dependency lines in
   `bindings/elixir/README.md` (Hex's requirement changes only for a
   new minor or major version).

2. **Write the changelog.** In `CHANGELOG.md`, move what's under
   `## [Unreleased]` into a new section headed `## [X.Y.Z] - YYYY-MM-DD`,
   dated the day you'll publish, and leave `## [Unreleased]` above it,
   empty. The section says which IR version, store format and result
   format the release reads and writes (`morphc --version` prints them)
   and what changed since the last release. At the end of the file, add
   the version's link and start `[Unreleased]`'s comparison at the new
   tag.

3. **Check.** Run `just check`. It ends with what the workflow checks
   first, which `just release-check` runs alone: the tag (`v` and the
   workspace's version) is the one the release will have, the changelog
   has a dated section for it that says something, the bindings state
   the same version, and the lockfiles are current. `just release-notes` prints the notes the release will have.

4. **Push the version to `main`**, by merging the branch once CI passes
   or by pushing the commit. A push that changes the version is what
   starts a release; any other push to `main` leaves releases alone.
   From here until you publish, merge nothing else to `main`: if
   something goes wrong, the release is made again from `main`'s head,
   which should still be this commit.

5. **Watch the run.** On the repository's page on GitHub:
   1. Click the **Actions** tab, then **release** in the list of
      workflows on the left.
   2. Click the newest run, named after your commit's message.
   3. Wait until every job has a green check: plan, verify and test,
      morphc for each of three platforms, the Elixir native library for
      each of six, the C library, and draft the release. A job with a red cross failed:
      click it, then its red step, for the log, and see "If something goes
      wrong" below.

6. **Review the draft.**
   1. Click the **Code** tab, then **Releases** in the right-hand column.
   2. Open **MDL X.Y.Z**, marked **Draft**. This draft is the release:
      don't make one with **Draft a new release**, which has no files.
      Read the notes, and check it holds twenty-one files: morphc's
      three archives, the six native libraries and the C library, each
      with its `.sha256`, and `SHA256SUMS`.
   3. Optionally, download the archive for your platform and check it
      (this needs the `gh` CLI, 2.102.0 or later; [Build provenance
      attestations](#build-provenance-attestations) has other ways):

      ```sh
      shasum -a 256 -c morphc-X.Y.Z-<target>.tar.gz.sha256
      gh attestation verify morphc-X.Y.Z-<target>.tar.gz --repo zthacker/mdl \
        --signer-workflow zthacker/mdl/.github/workflows/release.yml \
        --source-ref refs/heads/main --deny-self-hosted-runners
      ```

      The checksum comes from where the archive does, so it catches a
      damaged download, not a replaced one. The attestation is what shows
      the archive is the one this repository's release workflow built,
      from the release's commit.

7. **Publish.** On the draft, click the pencil (**Edit**), check that
   "Set as the latest release" is ticked (unless it's a pre-release,
   which can't be), and click **Publish release** at the bottom. This
   creates the tag `vX.Y.Z` on the release's commit and makes the
   release public.

8. **Pull the tag** into your checkout, if you want it there:
   `git fetch --tags`.

9. **Publish the Elixir package to Hex**, from a clean checkout of the
   tag, logged in to Hex (`mix hex.user auth`, once) as one of the
   package's owners (`mix hex.owner list mdl` names them):

   ```sh
   git switch --detach vX.Y.Z
   scripts/release.sh hex vX.Y.Z
   git switch main
   ```

   It refuses unless the checkout is the tag with no changes, since Hex
   publishes the working tree. It then runs `mix
   rustler_precompiled.download MDL.Native --all`, which downloads every
   native library from the published release (whatever mirror
   `MDL_NATIVE_URL` names, which it unsets) and writes their SHA-256s
   to `checksum-Elixir.MDL.Native.exs`: a Hex install loads only a library
   with one of those checksums. It checks the file names exactly the
   libraries `MDL.Native` downloads, each with the SHA-256 the release's
   `SHA256SUMS` gives, then runs `mix hex.publish`, which lists the
   package's files (the checksum file among them) and asks before
   publishing, then for a one-time code if the account has two-factor
   authentication. It publishes the package, then its docs. The checksum
   file is removed afterwards, whatever happens: in a checkout, its
   presence makes the binding download its library instead of building
   it.

   The download needs the release published and the repository public,
   and it compiles the binding first, from source, so it needs Rust 1.91
   or later and Elixir 1.18 or later.

   Then check the package's page, `https://hex.pm/packages/mdl/X.Y.Z`,
   and its docs, `https://hexdocs.pm/mdl/X.Y.Z` (they can take a minute
   to appear).

10. **Hold `main` to the new release.** In `scripts/compat.sh`, set `tag`
    to `vX.Y.Z`, and push that. `just compat` then builds the new
    release's morphc and checks that `main` still writes the stores it
    writes and still passes the conformance cases it shipped
    ([TESTING.md](TESTING.md)). Until the tag is moved, `main` is
    held to the release before.

## A dry run

The release workflow can run by hand, without releasing anything: the same
checks, tests and builds, the archives kept as the run's artifacts.

1. Click the **Actions** tab, then **release** on the left.
2. Click **Run workflow** (on the right, above the list of runs).
3. Under "Use workflow from", pick the branch to try. Leave "Draft a
   release" unticked.
4. Click the green **Run workflow** button, then the run that appears, and
   watch it as in step 5. The archives are under **Artifacts** at the
   bottom of the run's page.

## If something goes wrong

- **Before publishing**, nothing public exists yet, and no tag either:
  1. If a draft was made, delete it: open it under **Releases**, click the
     trash can (**Delete**), and confirm.
  2. Fix what's wrong on `main`. A fix that doesn't change the version
     doesn't start a release by itself.
  3. Release `main`'s head by hand: **Actions**, **release**, **Run
     workflow**, "Use workflow from" **main**, tick **Draft a release**,
     and click **Run workflow**. Then carry on from step 5.

  For a failure outside the repository (a runner, the network), the
  failed run's **Re-run failed jobs** button builds the same commit
  again. Each job has a time limit several times what it takes when all
  is well, so a step that stalls, on a download say, fails within the
  hour and can be run again (**Re-run failed jobs**, or **Re-run all
  jobs** if that isn't offered). The release job refuses to
  make a second draft of a version: delete the first.
- **After publishing**, never move or reuse a tag: people, lockfiles and
  attestations refer to it. Release a patch version instead. With release
  immutability on, GitHub enforces this.
- **After publishing to Hex**, a version can be reverted only for a short
  time (`mix hex.publish --revert X.Y.Z`; Hex's documentation gives the
  window). After that, retire it (`mix hex.retire mdl X.Y.Z invalid
  --message "..."`) and release a patch version.
