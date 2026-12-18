#!/usr/bin/env bash
# The C++ binding's checks, which `just cpp` runs.
#
# Builds the C ABI's static library (bindings/c) and what the tests read:
# a store, and every conformance case as a request with a digest of its
# result (bindings/c/examples/cases.rs). Then builds each test under
# tests/, and the example, with exceptions and RTTI off and every warning
# an error, under ASan and UBSan, as C++20 and as C++23, and runs them.
#
# CXX names the compiler (c++ by default). MDL_CPP_OUT is where
# everything is written (bindings/c/target/cpp by default).
# MDL_CPP_LIBRARY and MDL_CPP_INCLUDE name a library built already and the
# directory of both headers, a release's archive unpacked (scripts/c-lib.sh):
# then those are tested, and the tree's library and headers aren't used.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
c_abi=$here/../c
cxx=${CXX:-c++}
out=${MDL_CPP_OUT:-$c_abi/target/cpp}
mkdir -p "$out"

if [ -n "${MDL_CPP_LIBRARY:-}" ]; then
    library=$MDL_CPP_LIBRARY
    include=(-I "${MDL_CPP_INCLUDE:?MDL_CPP_INCLUDE names the headers of MDL_CPP_LIBRARY}")
else
    # Where the library is comes from cargo's own account of what it wrote.
    library=$(cd "$c_abi" && cargo build --lib --locked --message-format=json |
        grep -o '"[^"]*libmdl_c\.a"' | tail -n 1 | tr -d '"')
    include=(-I "$here/include" -I "$c_abi/include")
fi
if [ ! -f "$library" ]; then
    echo "there's no static library at ${library:-the place the build names}" >&2
    exit 1
fi
(cd "$c_abi" && cargo run --quiet --locked --example cases -- "$out/cases")

# Every suite wrote its cases, and there are as many files as there
# should be: a generator that wrote none would otherwise pass with nothing
# run.
for suite in decoding decoding_commands encoding encoding_telemetry instants; do
    if [ -z "$(find "$out/cases/conformance/$suite" -name '*.cases' 2>/dev/null | head -n 1)" ]; then
        echo "the $suite suite wrote no cases" >&2
        exit 1
    fi
done
files=$(find "$out/cases/conformance" -name '*.cases' | wc -l)
if [ "$files" -lt 2000 ]; then
    echo "only $files cases files were written" >&2
    exit 1
fi

# The README's example is examples/asset.cpp's own lines.
block=$out/readme-example.txt
awk '/^<!-- from examples\/asset.cpp -->$/ { found = 1; next }
     found && /^```cpp$/ { inside = 1; next }
     inside && /^```$/ { exit }
     inside { print }' "$here/README.md" >"$block"
first=$(head -n 1 "$block")
start=$(grep -n -F -x -- "$first" "$here/examples/asset.cpp" | head -n 1 | cut -d: -f1)
lines=$(wc -l <"$block")
if [ -z "$start" ] || [ "$lines" -lt 10 ] ||
    ! sed -n "${start},$((start + lines - 1))p" "$here/examples/asset.cpp" | diff - "$block" >/dev/null; then
    echo "the README's example isn't examples/asset.cpp's lines" >&2
    exit 1
fi

# The system libraries Rust's standard library and MDL's dependencies need
# of a program that links the static library (bindings/c/README.md).
case "$(uname -s)" in
Darwin) system=(-framework CoreFoundation -liconv) ;;
*) system=(-lpthread -ldl -lm) ;;
esac

flags=(
    -fno-exceptions -fno-rtti
    -Wall -Wextra -Wpedantic -Wconversion -Wsign-conversion -Wold-style-cast -Wshadow -Werror
    -fsanitize=address,undefined -fno-sanitize-recover=all
    -O1 -g
    "${include[@]}"
)

# c++2b is C++23's name in every compiler that has it.
for standard in c++20 c++2b; do
    for test in values api conformance; do
        "$cxx" "-std=$standard" "${flags[@]}" "$here/tests/$test.cpp" "$library" \
            "${system[@]}" -o "$out/$test-$standard"
    done
    # The README's example, built as the tests are, and run.
    "$cxx" "-std=$standard" "${flags[@]}" "$here/examples/asset.cpp" "$library" \
        "${system[@]}" -o "$out/asset-$standard"
    "$out/asset-$standard" "$out/cases/lab" >/dev/null
    "$out/values-$standard"
    "$out/api-$standard" "$out/cases/lab"
    find "$out/cases/conformance" -name '*.cases' -print0 | sort -z |
        xargs -0 "$out/conformance-$standard"
    echo "$cxx -std=$standard: passed"
done
