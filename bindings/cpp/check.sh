#!/usr/bin/env bash
# The C++ binding's checks, which `just cpp` runs.
#
# Builds the C ABI's static library (bindings/c) and what the tests read:
# a store, and every conformance case as a request with a digest of its
# result (bindings/c/examples/cases.rs). Then builds each test under
# tests/, and the example, with exceptions and RTTI off and every warning
# an error, under ASan and UBSan, as C++20 and as C++23, and runs them,
# the threads test under ThreadSanitizer too.
# tests/discard.cpp is the one that must not build.
#
# CXX names the compiler (c++ by default): GCC or Clang, or MSVC as `cl`,
# from a shell with its environment (vcvars64.bat), which has ASan and no
# UBSan. MDL_CPP_OUT is where everything is written
# (bindings/c/target/cpp by default).
# MDL_CPP_LIBRARY and MDL_CPP_INCLUDE name a library built already and the
# directory of both headers, a release's archive unpacked (scripts/c-lib.sh):
# then those are tested, and the tree's library and headers aren't used.
#
# For a machine this one isn't (big-endian s390x under QEMU, say): CXX is
# the cross compiler, MDL_CPP_TARGET the Rust target the library is built
# for, MDL_CPP_RUN what runs its programs (`qemu-s390x -L /usr/s390x-linux-gnu`)
# and MDL_CPP_SANITIZE the sanitizers, `address,undefined` by default and
# empty for none, which an emulator may need. The cases are still written
# here, by this machine's build, so the other machine's results are held
# to this one's.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
c_abi=$here/../c
cxx=${CXX:-c++}
sanitize=${MDL_CPP_SANITIZE-address,undefined}
read -r -a run <<<"${MDL_CPP_RUN:-}"
msvc=false
case "$(basename "$cxx")" in
cl | cl.exe) msvc=true ;;
esac
out=${MDL_CPP_OUT:-$c_abi/target/cpp}
mkdir -p "$out"
# Whole, since the cases are written from another directory.
out=$(cd "$out" && pwd)

if [ -n "${MDL_CPP_LIBRARY:-}" ]; then
    library=$MDL_CPP_LIBRARY
    include=(-I "${MDL_CPP_INCLUDE:?MDL_CPP_INCLUDE names the headers of MDL_CPP_LIBRARY}")
else
    # Where the library is comes from cargo's own account of what it wrote.
    if $msvc; then
        # Cargo's account of it is a Windows path in JSON, so this takes
        # the place cargo always writes it.
        (cd "$c_abi" && cargo build --lib --locked)
        library=${CARGO_TARGET_DIR:-$c_abi/target}/debug/mdl_c.lib
    else
        library=$(cd "$c_abi" && cargo build --lib --locked --message-format=json \
            ${MDL_CPP_TARGET:+--target "$MDL_CPP_TARGET"} |
            grep -o '"[^"]*libmdl_c\.a"' | tail -n 1 | tr -d '"')
    fi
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
if $msvc; then
    system=(kernel32.lib ntdll.lib userenv.lib ws2_32.lib dbghelp.lib synchronization.lib)
else
    case "$(uname -s)" in
    Darwin) system=(-framework CoreFoundation -liconv) ;;
    *) system=(-lpthread -ldl -lm) ;;
    esac
fi

if $msvc; then
    # Dashes, not slashes, which this shell would take for paths.
    flags=(
        -nologo -EHs-c- -D_HAS_EXCEPTIONS=0 -D_CRT_SECURE_NO_WARNINGS -GR-
        -W4 -WX -permissive-
        -O1 -Zi -MD
        "${include[@]}"
    )
    if [ -n "$sanitize" ]; then
        flags+=(-fsanitize=address)
    fi
    # What the compiler says of a status that's dropped.
    dropped_says='C4834'
else
    flags=(
        -fno-exceptions -fno-rtti
        -Wall -Wextra -Wpedantic -Wconversion -Wsign-conversion -Wold-style-cast -Wshadow -Werror
        -O1 -g
        "${include[@]}"
    )
    if [ -n "$sanitize" ]; then
        flags+=("-fsanitize=$sanitize" -fno-sanitize-recover=all)
    fi
    dropped_says='error:.*nodiscard'
fi

# A source built as a standard into a program.
build() {
    local standard=$1 source=$2 program=$3
    if $msvc; then
        (cd "$out" && "$cxx" "$(standard_flag "$standard")" "${flags[@]}" \
            "$(cygpath -w "$source")" "$(cygpath -w "$library")" "${system[@]}" \
            -Fe:"$(basename "$program").exe" -Fo:"$(basename "$program").obj" \
            -Fd:"$(basename "$program").pdb" >"$program.log" 2>&1) || {
            cat "$program.log" >&2
            return 1
        }
    else
        "$cxx" "$(standard_flag "$standard")" "${flags[@]}" "$source" "$library" \
            "${system[@]}" -o "$program"
    fi
}

# A source checked as a standard, and nothing written.
syntax() {
    local standard=$1 source=$2
    shift 2
    if $msvc; then
        (cd "$out" && "$cxx" "$(standard_flag "$standard")" "${flags[@]}" -Zs "$@" \
            "$(cygpath -w "$source")")
    else
        "$cxx" "$(standard_flag "$standard")" "${flags[@]}" -fsyntax-only "$@" "$source"
    fi
}

# c++2b is C++23's name in every GCC and Clang that has it, and MSVC's
# newest standard is its C++23.
standard_flag() {
    if $msvc; then
        case "$1" in
        c++20) echo -std:c++20 ;;
        *) echo -std:c++latest ;;
        esac
    else
        echo "-std=$1"
    fi
}

# The README's own lines for building a program, run as they're printed
# on the example: the release library, and none of the flags above. Where
# the README has lines for this machine (Linux, and Windows with MSVC),
# and the library is the tree's own.
readme_build() {
    local work=$out/readme-build
    rm -rf "$work"
    mkdir -p "$work"
    if $msvc; then
        awk '/^With MSVC/ { found = 1 }
             found && /^```bat$/ { inside = 1; next }
             inside && /^```$/ { exit }
             inside { print }' "$here/README.md" >"$work/build.bat"
        grep -q 'my_sim\.cpp' "$work/build.bat"
        (cd "$c_abi" && cargo build --release --lib --locked)
        cp "$here/examples/asset.cpp" "$here/../../my_sim.cpp"
        (cd "$here/../.." && cmd //c "$(cygpath -w "$work/build.bat")" >"$work/build.log" 2>&1) || {
            cat "$work/build.log" >&2
            rm -f "$here/../../my_sim.cpp"
            return 1
        }
        mv "$here/../../my_sim.exe" "$work/"
        rm -f "$here/../../my_sim.cpp" "$here/../../my_sim.obj"
        "$work/my_sim.exe" "$out/cases/lab" >/dev/null
    else
        awk '/^## Building$/ { found = 1 }
             found && /^```sh$/ { inside = 1; next }
             inside && /^```$/ { exit }
             inside { print }' "$here/README.md" >"$work/build.sh"
        grep -q 'my_sim\.cpp' "$work/build.sh"
        ln -s "$here/../../bindings" "$work/bindings"
        cp "$here/examples/asset.cpp" "$work/my_sim.cpp"
        (cd "$work" && sed "s|^c++ |$cxx |" build.sh | bash -euo pipefail)
        "$work/a.out" "$out/cases/lab" >/dev/null
    fi
    echo "the README's build lines: passed"
}
if [ -z "${MDL_CPP_LIBRARY:-}" ] && [ -z "${MDL_CPP_TARGET:-}" ]; then
    if $msvc || [ "$(uname -s)" = Linux ]; then
        readme_build
    fi
fi

for standard in c++20 c++2b; do
    for test in values api loop threads conformance; do
        build "$standard" "$here/tests/$test.cpp" "$out/$test-$standard"
    done
    # A status that's dropped doesn't compile, and the same calls with
    # each status read do, so it's the dropped statuses that stop it.
    syntax "$standard" "$here/tests/discard.cpp" -DMDL_TEST_KEPT
    if syntax "$standard" "$here/tests/discard.cpp" >"$out/discard-$standard.txt" 2>&1; then
        echo "a dropped status compiles as $standard" >&2
        exit 1
    fi
    dropped=$(grep -c "$dropped_says" "$out/discard-$standard.txt" || true)
    if [ "$dropped" -ne 6 ]; then
        cat "$out/discard-$standard.txt" >&2
        echo "$dropped of the 6 dropped statuses were refused as $standard" >&2
        exit 1
    fi
    # The README's example, built as the tests are, and run.
    build "$standard" "$here/examples/asset.cpp" "$out/asset-$standard"
    ${run[@]+"${run[@]}"} "$out/asset-$standard" "$out/cases/lab" >/dev/null
    ${run[@]+"${run[@]}"} "$out/values-$standard"
    ${run[@]+"${run[@]}"} "$out/api-$standard" "$out/cases/lab"
    ${run[@]+"${run[@]}"} "$out/loop-$standard" "$out/cases/lab"
    ${run[@]+"${run[@]}"} "$out/threads-$standard" "$out/cases/lab"
    # The threads again under ThreadSanitizer, which watches the header's
    # side of each call and what the threads share there.
    if ! $msvc && [ -n "$sanitize" ]; then
        "$cxx" "$(standard_flag "$standard")" "${flags[@]/#-fsanitize=$sanitize/-fsanitize=thread}" \
            "$here/tests/threads.cpp" "$library" "${system[@]}" -o "$out/threads-tsan-$standard"
        ${run[@]+"${run[@]}"} "$out/threads-tsan-$standard" "$out/cases/lab"
    fi
    find "$out/cases/conformance" -name '*.cases' -print0 | sort -z |
        xargs -0 ${run[@]+"${run[@]}"} "$out/conformance-$standard"
    echo "$cxx -std=$standard: passed"
done
