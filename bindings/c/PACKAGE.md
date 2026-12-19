# MDL's runtime for C and C++

A prebuilt library of MDL's runtime API (decode, encode, describe and the
rest, as the specification's `api.md` defines them) and the two headers
that call it:

| File | |
| --- | --- |
| `lib/libmdl_c.a` | the library, static. It holds no C++ and needs no C++ runtime |
| `include/mdl.h` | the C header: a few calls that take and give bytes |
| `include/mdl.hpp` | the C++ header over it: typed requests and results. C++20 or later; it uses neither exceptions nor RTTI. It includes `mdl.h` |

`Cargo.lock` lists every crate compiled into the library, with its
version and checksum: Rust's lockfile for the build that made it.

The three are one release of MDL and are used together: `mdl.hpp` doesn't
compile against another release's `mdl.h`, and `mdl_version()` says which
release the library is.

## Linking

A program puts `include/` on its include path and links the library and
the system libraries it needs:

```sh
c++ -std=c++20 -I mdl/include my_sim.cpp mdl/lib/libmdl_c.a -lpthread -ldl -lm
```

A library for a `-linux-gnu` target links on glibc 2.28 and later. The
program then runs on the glibc it was linked on and later ones, as any
program does.

Link one Rust static library into a program: this one holds Rust's
standard library, and a second archive built from Rust brings its own
copy. A program that needs both builds them from source as one library.

In Bazel:

```python
load("@rules_cc//cc:defs.bzl", "cc_import", "cc_library")

cc_import(
    name = "mdl_c",
    static_library = "lib/libmdl_c.a",
)

cc_library(
    name = "mdl",
    hdrs = [
        "include/mdl.h",
        "include/mdl.hpp",
    ],
    includes = ["include"],
    linkopts = [
        "-lpthread",
        "-ldl",
        "-lm",
    ],
    visibility = ["//visibility:public"],
    deps = [":mdl_c"],
)
```

## Documentation

In MDL's repository, at this release's tag: `bindings/cpp/README.md` for
C++, with a worked example of a simulated asset, and `bindings/c/README.md`
for the C calls and the bytes they take and give.

## License

MIT or Apache-2.0, at your option (`LICENSE-MIT`, `LICENSE-APACHE`).
