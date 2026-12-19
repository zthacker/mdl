# MDL for C++

The runtime API ([spec/api.md](../../spec/api.md)) in C++: one header,
[include/mdl.hpp](include/mdl.hpp), over the C ABI's library
([bindings/c](../c/README.md)). It opens a store that `morphc build`
wrote and decodes and encodes from either side of a link: a ground
system decoding telemetry and encoding commands, or a simulated asset
decoding commands and encoding telemetry.

- C++20 or later. Its checks run with GCC 14 and Clang 18 on Linux, with
  Apple's Clang on macOS, with MSVC on Windows, and with GCC 14 on a
  big-endian machine (s390x under QEMU). [Tests](#tests) says what runs
  where.
- Nothing throws, and nothing needs RTTI: it builds with
  `-fno-exceptions -fno-rtti`. Every call returns a `mdl::Status`, which
  the compiler warns about when it's dropped. The one thing no status
  reports is running out of memory, which ends the process, in this
  header's containers and in MDL alike.
- Values are typed. A request takes C++ values (integers, doubles,
  text, bytes, instants, vectors), and a result is read through
  accessors that give each value only as the kind it is. No JSON, and no
  parsing in your code.
- A result owns the bytes it's read from and is reused call after call,
  as a request is, so a cycle frees nothing, and this header allocates
  nothing once those objects have held a cycle's largest request and
  result, which a test counts. MDL itself allocates while it works. [What lasts how long](#what-lasts-how-long)
  has the rules that come with that.

The header and the library come from one release of MDL.

## Building

A program includes `mdl.hpp`, with `bindings/cpp/include` and
`bindings/c/include` on its include path, and links the C ABI's static
library and the system libraries it names
([bindings/c/README.md](../c/README.md)):

```sh
(cd bindings/c && cargo build --release --locked)   # target/release/libmdl_c.a
c++ -std=c++20 -fno-exceptions -fno-rtti \
    -I bindings/cpp/include -I bindings/c/include \
    my_sim.cpp bindings/c/target/release/libmdl_c.a -lpthread -ldl -lm
```

With MSVC, from a shell that has its environment:

```bat
cl /std:c++20 /EHs-c- /D_HAS_EXCEPTIONS=0 /GR- /MD ^
    /I bindings\cpp\include /I bindings\c\include ^
    my_sim.cpp bindings\c\target\release\mdl_c.lib ^
    kernel32.lib ntdll.lib userenv.lib ws2_32.lib dbghelp.lib synchronization.lib
```

A release of MDL also carries the library built already, with both
headers, for programs whose build has no Rust:
`mdl-c-VERSION-x86_64-unknown-linux-gnu.tar.gz`, which holds
`lib/libmdl_c.a`, `include/mdl.h` and `include/mdl.hpp`. It links on
glibc 2.28 and later, and the program then runs on the glibc it was
linked on and later ones.

```sh
c++ -std=c++20 -fno-exceptions -fno-rtti -I mdl/include \
    my_sim.cpp mdl/lib/libmdl_c.a -lpthread -ldl -lm
```

In Bazel, the library and the two headers are one imported library,
laid out as that archive has them, the library under `lib/` and both
headers under one `include/`:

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

## A simulated asset

[examples/asset.cpp](examples/asset.cpp) is a whole program; this is its
asset's side, as the file has it. The results and the request are
members, made once and used every cycle.

<!-- from examples/asset.cpp -->
```cpp
class Link {
public:
    explicit Link(const mdl::Runtime& runtime) : runtime_(runtime) {}

    // A command's bytes, as the link delivered them: decoded, and acted
    // on.
    bool receive(mdl::Bytes payload, Asset& asset) {
        if (runtime_.decode_command("lab", "lab_v1", mdl::Message().payload(payload),
                                    command_) != mdl::Status::ok) {
            say("command refused", command_.error());
            return false;
        }
        if (command_->command() == "lab.go") {
            asset.level = command_->argument("level").uint64().value_or(asset.level);
            asset.on = command_->argument("mode").text() == "ON";
        }
        return true;
    }

    // The asset's telemetry at `now`, encoded: the bytes to send, which
    // last until the next call.
    mdl::Bytes housekeeping(const Asset& asset, mdl::Instant now) {
        request_.clear()
            .set("lab_v1")
            .packet("HK")
            .native_id("L1")
            .param("lab.level", asset.level)
            .param("lab.mode", asset.on ? "ON" : "SAFE")
            .param("lab.volts", asset.volts)
            .param("lab.rate", mdl::Vec3{mdl::Frame::body, 0.0, 0.0, asset.on ? 0.1 : 0.0})
            .param("lab.att", mdl::Quat{mdl::Frame::body, 1.0, 0.0, 0.0, 0.0})
            .at(now);
        if (runtime_.encode_telemetry("lab", request_, packet_) != mdl::Status::ok) {
            say("telemetry refused", packet_.error());
            return mdl::Bytes();
        }
        return packet_->payload();
    }

private:
    const mdl::Runtime& runtime_;
    mdl::Result<mdl::DecodedCommand> command_;
    mdl::Result<mdl::EncodedTelemetry> packet_;
    mdl::TelemetryRequest request_;
};
```

The bytes `housekeeping` returns are the result's own: they last until
`packet_` is next given to a call.

Opening the store, once:

```cpp
mdl::Runtime runtime;
mdl::Result<mdl::Nothing> problem;
if (mdl::Runtime::open("path/to/store", runtime, problem) != mdl::Status::ok) {
    // problem.error().code() says why: "store_unreadable", "invalid_build", ...
}
```

## Operations

| | |
| --- | --- |
| `Runtime::open(dir, out, problem, bindings)` | Opens a store's directory, with a bindings file's text or without. `open_bytes` takes the files' bytes. |
| `runtime.decode(family, message, result)` | A message to a `Decoded`: its samples, record, event time. |
| `runtime.decode_many(family, messages, result)` | Each message's outcome, one's error not stopping the others. |
| `runtime.encode(family, request, result)` | A `CommandRequest` to an `EncodedCommand`: the payload and the metadata to frame it with. |
| `runtime.decode_command(family, set, message, result)` | A command's payload to a `DecodedCommand`: the command, its arguments, its target. |
| `runtime.encode_telemetry(family, request, result)` | A `TelemetryRequest` to an `EncodedTelemetry`: the payload and its metadata. |
| `runtime.describe(result)` | The build: catalog, families, sets and layouts, as values. |
| `runtime.binding(...)`, `runtime.asset(...)` | What a native id is at an instant, and which native id an asset is. |
| `runtime.warnings(result)` | What the bindings say that the build doesn't fit. |
| `runtime.with_bindings(bindings, out, problem)` | A runtime of the same build with other bindings. |
| `mdl::instant(event_time, booted, result)` | The instant an event time is. Needs no store. |

A `Runtime` is immutable once open: any number of threads call one at
once, each with results and requests of its own. It's moved, not copied.

## Statuses and errors

Every call returns its status, which its result keeps (`result.status()`,
`result.ok()`):

| Status | |
| --- | --- |
| `ok` | The result is there: `result->payload()`, `result.value()`. |
| `error` | MDL refused: `result.error()` has the `code()` (stable: `out_of_range`, `unknown_set`, the codes of [spec/api.md](../../spec/api.md) §4) and a `message()` for people. |
| `invalid` | The request wasn't one the call takes; `result.invalid()` says what was expected. A bug in the caller. |
| `panic` | A bug in MDL, caught; `result.invalid()` holds what it said. |

A result that isn't `ok` holds nothing: its accessors give empty text, no
bytes and absent values, so reading one by mistake reads nothing.

## Values

What a request takes as a value:

| C++ | MDL |
| --- | --- |
| `bool` | boolean |
| any integer type | integer |
| `float`, `double` | float |
| `std::string_view`, `const char*`, `std::string` | text, or an enum's state |
| `mdl::Bytes` (`std::span<const std::uint8_t>`), and what converts to it: an array, a `std::array` or a `std::vector` of `std::uint8_t` | bytes |
| `mdl::Instant` | an instant |
| `mdl::Vec3`, `mdl::Quat` | a vector, a quaternion, in a `mdl::Frame` |
| `mdl::list(values)` | a list of any of these, lists among them: a list argument, or a param the packet holds several times |
| `mdl::View` | a value a result gave, given back as it is |
| `mdl::Absent{}` | no value: an array's element with no reading, in a raw value |

What isn't in the table doesn't compile: a pointer, an array of anything
but bytes, an enum, a character (`'A'` is a letter, not 65). A null
`const char*` is no value.

A span of `std::uint8_t` is bytes; a list of small integers is
`mdl::list(...)`. For a value this table doesn't make (a struct's raw
value), `argument_with`, `param_with`, `raw_with` and `link_with` hand a
`mdl::Writer` to a function that writes it.

What a result gives is a `mdl::View`: one value, read in place.

```cpp
mdl::View value = command->argument("level");
value.kind();      // mdl::Kind::integer
value.uint64();    // std::optional<std::uint64_t>: 7
value.text();      // std::nullopt: it isn't text
```

Each accessor (`boolean`, `int64`, `uint64`, `number`, `text`, `bytes`,
`instant`) gives its value only for a value of that kind, so an integer
is never read as a float or text as bytes. A list has `size()`, `[index]`
and `items()`; an object has `size()`, `[key]`, `has(key)` and
`entries()`. A missing key and an index past the end are absent values,
not errors.

A view is valid while the result it came from is, and until that result
is next given to a call. Copy what has to outlive it.

A message's ground time is when the ground received it. Decoding
telemetry needs one, and a message without one is `invalid`; decoding a
command takes none.

A sample's value is in its param's type and unit only when its quality is
`good` (`sample.good()`); check before using it.

## What lasts how long

Nothing here is checked by the compiler, and a view used too late reads
the next result's bytes, which no sanitizer reports, since the bytes are
reused in place.

- A **view**, and anything read from one (text, bytes, a sample), lasts
  until its result is next given to a call, or destroyed.
- A **`Message`** holds its payload by reference: the bytes must last
  until the call that's given the message returns. A message built from
  a function's returned vector, `mdl::Message(read_packet(), now)`,
  points at bytes that are already gone.
- A **`NativeId`** made from text, and a **`mdl::list`**, refer to what
  they were made from until they're given to a request, which copies it.
  Make them in the call that gives them, not ahead of it.
- A **request** copies everything it's given. `clear()` empties it and
  keeps its room.

What allocates: a result, a request and a message with metadata grow
their own storage as needed and keep it, so make them once and reuse
them. A temporary `Message` with metadata allocates each time it's
built. `open_bytes` allocates per call. Looking a sample up by param, or
a list's item by index, walks from the start.

## Time

An instant is `mdl::Instant{seconds, nanos}` since 1970-01-01T00:00:00Z,
every day 86,400 seconds, or `mdl::Instant::from_unix_nanos(ns)`. A
simulation whose clock isn't the wall's (a `steady_clock`, or one that
runs faster) keeps the instant its clock started at and adds what has
elapsed.

## What it doesn't do

- **Damaged messages.** Encoding gives valid payloads. To test a
  ground's handling of a bad checksum or a cut packet, change the bytes
  after encoding them.
- **Reloading.** A runtime is the store as it was opened. Open it again
  for a new build; the old runtime keeps working until it's destroyed.

## Tests

`just cpp` runs [check.sh](check.sh): the values on their own, the API on
a store, the example above, and every conformance case
([spec/conformance.md](../../spec/conformance.md)) through the typed API,
each built with exceptions and RTTI off and every warning an error, under
ASan and UBSan, as C++20 and as C++23. `CXX` names the compiler: GCC,
Clang, or MSVC as `cl`, which has ASan alone and whose second standard
is its newest (`/std:c++latest`). On Linux, and on Windows with MSVC, it
also builds the example with the lines under [Building](#building) as
they're printed. Three more tests hold the header to what this page says
of it. [tests/threads.cpp](tests/threads.cpp) calls one runtime from
eight threads at once, and where the compiler has ThreadSanitizer, again
with it watching the header's side of each call; the library isn't built
with it, and its own thread test runs under Miri. [tests/loop.cpp](tests/loop.cpp)
runs a simulated asset's cycle some two thousand times and counts the
allocations C++ makes, which must be none once the requests and results
have held the largest cycle. [tests/discard.cpp](tests/discard.cpp) drops
statuses, and must not compile.

`just cpp-bazel` builds and runs the API test, the loop and the example
in Bazel ([bazel/](bazel/)), from the BUILD lines above, on the library
and headers laid out as a release's archive has them; a release runs it
on the archive itself. `just big-endian` runs the C ABI's tests and all
of `just cpp`, without the sanitizers, on s390x under QEMU, on cases the
machine it runs on wrote, so a big-endian build is held to a
little-endian one's results.
