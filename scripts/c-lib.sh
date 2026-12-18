#!/usr/bin/env bash
# The C ABI's prebuilt library with the C and C++ headers (RELEASING.md),
# built and tested as the release workflow does, one target at a time:
#
#   scripts/c-lib.sh build TARGET   build bindings/c's static library for
#                                   TARGET and package it with both headers,
#                                   in dist/
#   scripts/c-lib.sh test TARGET    check what the archive holds, then run
#                                   the C++ binding's checks
#                                   (bindings/cpp/check.sh) on the packaged
#                                   library and headers, nothing of them
#                                   taken from the tree; CXX names the
#                                   compiler
#
# The archive is mdl-c-VERSION-TARGET.tar.gz, one directory of that name:
#
#   lib/libmdl_c.a      the library: no C++ in it, and no C++ runtime needed
#   include/mdl.h       the C header
#   include/mdl.hpp     the C++ header, which includes mdl.h
#   README.md           how to link it (bindings/c/PACKAGE.md)
#   Cargo.lock          every crate compiled into the library, and its
#                       version (bindings/c/Cargo.lock)
#   LICENSE-MIT, LICENSE-APACHE
#
# A glibc library is built on AlmaLinux 8, whose glibc (2.28) is then the
# oldest a program linking it can run on, and tested there too.
set -euo pipefail
cd "$(dirname "$0")/.."

usage="usage: scripts/c-lib.sh build TARGET | test TARGET"
command=${1:-}
target=${2:-}
if [ -z "$target" ]; then
    echo "$usage" >&2
    exit 2
fi
version=$(scripts/release.sh version)
name="mdl-c-$version-$target"
dist=$PWD/dist
archive=$dist/$name.tar.gz
crate=bindings/c

# What the archive holds, one path a line, sorted.
contents() {
    printf '%s\n' Cargo.lock LICENSE-APACHE LICENSE-MIT README.md include/mdl.h include/mdl.hpp lib/libmdl_c.a
}

sha256() {
    if command -v sha256sum > /dev/null; then
        sha256sum "$@"
    else
        shasum -a 256 "$@"
    fi
}

build() {
    # The crate's own target directory, whatever the environment says, so
    # what's packaged is what this build made.
    export CARGO_TARGET_DIR=$PWD/$crate/target
    (cd "$crate" && cargo build --release --locked --lib --target "$target")
    local work
    work=$(mktemp -d)
    mkdir -p "$work/$name/lib" "$work/$name/include"
    cp "$CARGO_TARGET_DIR/$target/release/libmdl_c.a" "$work/$name/lib/"
    cp "$crate/include/mdl.h" bindings/cpp/include/mdl.hpp "$work/$name/include/"
    cp "$crate/PACKAGE.md" "$work/$name/README.md"
    cp "$crate/Cargo.lock" "$work/$name/"
    cp LICENSE-MIT LICENSE-APACHE "$work/$name/"
    mkdir -p "$dist"
    # Without macOS's AppleDouble files, which COPYFILE_DISABLE stops (other
    # tars ignore it), or its extended attributes.
    local no_xattrs=()
    case "$target" in
        *-apple-darwin) no_xattrs=(--no-xattrs) ;;
    esac
    COPYFILE_DISABLE=1 tar ${no_xattrs[@]+"${no_xattrs[@]}"} -czf "$archive" -C "$work" "$name"
    rm -rf "$work"
    (cd "$dist" && sha256 "$name.tar.gz" > "$name.tar.gz.sha256")
    cat "$archive.sha256"
}

test_packaged() {
    if [ ! -f "$archive" ]; then
        echo "$archive isn't there; scripts/c-lib.sh build $target makes it" >&2
        exit 1
    fi
    local work
    work=$(mktemp -d)
    # Expanded now: the trap runs after this function's locals are gone.
    trap "rm -rf '$work'" EXIT
    tar -xzf "$archive" -C "$work"
    local held
    held=$(cd "$work" && find . ! -type d | sed 's|^\./||' | LC_ALL=C sort)
    if [ "$held" != "$(contents | sed "s|^|$name/|")" ]; then
        echo "$name.tar.gz holds" $held >&2
        echo "it should hold only" $(contents) "under $name/" >&2
        exit 1
    fi
    # The README, the lockfile and the licenses are the tree's.
    local file
    for file in LICENSE-MIT LICENSE-APACHE; do
        cmp "$file" "$work/$name/$file"
    done
    cmp "$crate/PACKAGE.md" "$work/$name/README.md"
    cmp "$crate/Cargo.lock" "$work/$name/Cargo.lock"
    # The C++ binding's checks, on the packaged library and headers. The
    # cases they read are written by the tree's own build, into a target
    # directory apart from the one the library was built in unless the
    # environment names one.
    export MDL_CPP_LIBRARY=$work/$name/lib/libmdl_c.a
    export MDL_CPP_INCLUDE=$work/$name/include
    export MDL_CPP_OUT=$work/out
    export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$work/target}
    bindings/cpp/check.sh
    echo "$name.tar.gz passes the C++ binding's checks"
}

case "$command" in
    build) build ;;
    test) test_packaged ;;
    *)
        echo "$usage" >&2
        exit 2
        ;;
esac
