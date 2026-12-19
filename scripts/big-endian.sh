#!/usr/bin/env bash
# The C ABI and the C++ binding on a big-endian machine, which
# `just big-endian` runs: s390x, cross-compiled and run under QEMU.
#
# The C ABI's tests run there, the conformance suites among them, whose
# expected results are the suites' own. Then the C++ binding's checks
# (bindings/cpp/check.sh), on cases this machine's build wrote, so what
# the big-endian build decodes and encodes is held to what this one does,
# from a store this one wrote. Without the sanitizers, which the other
# jobs run and QEMU doesn't carry.
#
# Needs the Rust target s390x-unknown-linux-gnu, GCC for s390x
# (s390x-linux-gnu-gcc and -g++, or the ones BIG_ENDIAN_CC and
# BIG_ENDIAN_CXX name) and qemu-s390x: on Ubuntu, the packages
# gcc-14-s390x-linux-gnu, g++-14-s390x-linux-gnu and qemu-user.
set -euo pipefail

cd "$(dirname "$0")/.."
target=s390x-unknown-linux-gnu
cc=${BIG_ENDIAN_CC:-s390x-linux-gnu-gcc}
cxx=${BIG_ENDIAN_CXX:-s390x-linux-gnu-g++}
emulator="qemu-s390x -L /usr/s390x-linux-gnu"

# The compiler's own word that the target is big-endian.
if ! "$cxx" -dM -E -x c++ /dev/null | grep -q '__BYTE_ORDER__ __ORDER_BIG_ENDIAN__'; then
    echo "$cxx doesn't compile for a big-endian machine" >&2
    exit 1
fi

export CARGO_TARGET_S390X_UNKNOWN_LINUX_GNU_LINKER=$cc
export CARGO_TARGET_S390X_UNKNOWN_LINUX_GNU_RUNNER=$emulator
# The C program that uses the header is built for the target too, and run
# as its tests are.
(cd bindings/c && CC=$cc MDL_C_TARGET=$target MDL_C_RUN=$emulator \
    cargo test --locked --target "$target")

CXX=$cxx MDL_CPP_TARGET=$target MDL_CPP_RUN=$emulator MDL_CPP_SANITIZE= \
    MDL_CPP_OUT=${MDL_CPP_OUT:-bindings/c/target/cpp-$target} bindings/cpp/check.sh
echo "big-endian ($target): passed"
