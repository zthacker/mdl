#!/usr/bin/env bash
# The C++ binding in a Bazel build, which `just cpp-bazel` runs: the
# README's BUILD lines import the C ABI's library and both headers, laid
# out as a release's archive has them, and Bazel builds and runs the
# header's API test, its loop test and the example on them, as C++23 with
# exceptions and RTTI off. Linux only, as the archive is.
#
# BAZEL names Bazel or Bazelisk (bazelisk by default); the Bazel it runs
# is .bazelversion's unless USE_BAZEL_VERSION names another. CC names the
# C++ compiler Bazel finds. MDL_CPP_OUT is where everything is written
# (bindings/c/target/cpp by default). MDL_CPP_LIBRARY and MDL_CPP_INCLUDE
# name a library built already and the directory of both headers, a
# release's archive unpacked (scripts/c-lib.sh): then those are built on,
# and the tree's library and headers aren't used.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
cpp=$here/..
c_abi=$here/../../c
bazel=${BAZEL:-bazelisk}
out=${MDL_CPP_OUT:-$c_abi/target/cpp}
mkdir -p "$out"
# Whole, since the cases are written from another directory.
out=$(cd "$out" && pwd)
workspace=$out/bazel

if [ -n "${MDL_CPP_LIBRARY:-}" ]; then
    library=$MDL_CPP_LIBRARY
    include=${MDL_CPP_INCLUDE:?MDL_CPP_INCLUDE names the headers of MDL_CPP_LIBRARY}
    headers=("$include/mdl.h" "$include/mdl.hpp")
else
    library=$(cd "$c_abi" && cargo build --lib --locked --message-format=json |
        grep -o '"[^"]*libmdl_c\.a"' | tail -n 1 | tr -d '"')
    headers=("$c_abi/include/mdl.h" "$cpp/include/mdl.hpp")
fi
if [ ! -f "$library" ]; then
    echo "there's no static library at ${library:-the place the build names}" >&2
    exit 1
fi
(cd "$c_abi" && cargo run --quiet --locked --example cases -- "$out/cases")

# The BUILD lines a README gives after "In Bazel".
build_lines() {
    awk '/^In Bazel/ { found = 1 }
         found && /^```python$/ { inside = 1; next }
         inside && /^```$/ { exit }
         inside { print }' "$1"
}

rm -rf "$workspace"
mkdir -p "$workspace/mdl/lib" "$workspace/mdl/include"
cp "$here/MODULE.bazel" "$here/BUILD.bazel" "$here/.bazelrc" "$here/.bazelversion" "$workspace/"
cp "$cpp/tests/api.cpp" "$cpp/tests/loop.cpp" "$cpp/tests/check.hpp" "$cpp/examples/asset.cpp" \
    "$workspace/"
cp -R "$out/cases/lab" "$workspace/lab"
cp "$library" "$workspace/mdl/lib/libmdl_c.a"
cp "${headers[@]}" "$workspace/mdl/include/"
build_lines "$cpp/README.md" >"$workspace/mdl/BUILD.bazel"
if [ "$(wc -l <"$workspace/mdl/BUILD.bazel")" -lt 10 ]; then
    echo "bindings/cpp/README.md has no BUILD lines after \"In Bazel\"" >&2
    exit 1
fi
# The archive's own README gives the same lines.
if ! build_lines "$c_abi/PACKAGE.md" | diff - "$workspace/mdl/BUILD.bazel" >/dev/null; then
    echo "bindings/c/PACKAGE.md's BUILD lines aren't bindings/cpp/README.md's" >&2
    exit 1
fi

cd "$workspace"
"$bazel" test //...
ran=$("$bazel" query 'tests(//...)' 2>/dev/null | wc -l)
if [ "$ran" -ne 3 ]; then
    echo "Bazel ran $ran tests, not 3" >&2
    exit 1
fi
echo "Bazel $("$bazel" --version | cut -d' ' -f2): passed"
"$bazel" shutdown
