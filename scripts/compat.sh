#!/usr/bin/env bash
# This tree beside the last release, two ways:
#
# 1. Stores (crates/morphc/tests/releases.rs): this tree's morphc and the
#    last release's build every definitions document the conformance suites
#    hold. What the last release reads must build to the same store with
#    both, byte for byte, and what needs a newer IR it must refuse by
#    saying so.
# 2. Results: the conformance cases the last release shipped, as they were
#    then, run against this tree. A case that's edited here to fit a change
#    still fails there.
#
# The last release's morphc is built from its tag, once, under target/.
# MDL_EARLIER_TAG names another release.
set -euo pipefail
cd "$(dirname "$0")/.."

# The release this tree is held to: the newest one. RELEASING.md says when
# to move it.
tag=${MDL_EARLIER_TAG:-v0.7.0}

root=$PWD/target/earlier/$tag
morphc=$root/bin/morphc
if [ ! -x "$morphc" ] || [ ! -d "$root/src/conformance" ]; then
    if ! git rev-parse -q --verify "refs/tags/$tag^{commit}" >/dev/null; then
        git fetch --depth 1 origin "refs/tags/$tag:refs/tags/$tag"
    fi
    rm -rf "$root/src"
    mkdir -p "$root/src"
    git archive "$tag" | tar -x -C "$root/src"
    cargo install --locked --path "$root/src/crates/morphc" --root "$root" \
        --target-dir "$root/target"
fi
echo "compat: this tree beside $("$morphc" --version)"
MDL_EARLIER_MORPHC=$morphc cargo test --locked -p morpheus-morphc --test releases -- \
    --ignored --nocapture
echo "compat: $tag's conformance cases against this tree"
MDL_CONFORMANCE_DIR=$root/src/conformance cargo test --locked -p morpheus-mdl \
    --test conformance --test conformance_canonical
