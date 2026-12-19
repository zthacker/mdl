# MDL's C ABI

The runtime API ([spec/api.md](../../spec/api.md)) behind a C ABI:
[include/mdl.h](include/mdl.h) and a static library. It opens a store
that `morphc build` wrote, decodes messages, encodes commands, and does
the same from an asset's side (decoding commands, encoding telemetry).

It's the layer language bindings are built on. A C++ program uses
`bindings/cpp`'s header, which wraps it in typed C++. A C program, or
another language's binding, calls it as below.

The library and the header come from one release and are used together:
the ABI isn't stable across MDL's releases yet. `mdl_version()` is the
header's `MDL_VERSION` when they match.

## Building and linking

```sh
cd bindings/c && cargo build --release --locked
# target/release/libmdl_c.a, with include/mdl.h
```

A program links the archive and the system libraries Rust's standard
library needs, which `cargo rustc --release --lib -- --print
native-static-libs` lists: on Linux `-lpthread -ldl -lm`, on macOS
`-framework CoreFoundation -liconv`, and on Windows with MSVC, where the
library is `target\release\mdl_c.lib`, `kernel32.lib ntdll.lib
userenv.lib ws2_32.lib dbghelp.lib synchronization.lib`. The archive
holds no C++ and needs no C++ runtime.

Its tests, the C program that uses the header among them, run on Linux
on x86_64, on macOS, on Windows with MSVC, and on a big-endian machine:
s390x, cross-compiled and run under QEMU (`just big-endian`).

## Calls

| Call | |
| --- | --- |
| `mdl_open`, `mdl_open_bytes` | A store from its directory, or from its files' bytes, with a bindings file's text or without one. Gives a runtime. |
| `mdl_with_bindings` | A runtime of the same build with other bindings, or none. |
| `mdl_call` | One operation on a runtime. |
| `mdl_buffer_new`, `mdl_buffer_data`, `mdl_buffer_free` | The bytes a call's result is written into. |
| `mdl_runtime_free` | |
| `mdl_version` | The runtime's version. |

Every call returns a status, and its buffer then holds what the status
says:

| Status | The buffer holds |
| --- | --- |
| `MDL_OK` | the operation's result (api.md §3); nothing for an open |
| `MDL_ERROR` | MDL's error (api.md §4): an object of `code`, `message` and `problems` |
| `MDL_INVALID` | why the request isn't one the call takes, as text: the caller's mistake |
| `MDL_PANIC` | what a panic said, as text: a bug in MDL, which never unwinds into the caller (Rust's panic hook prints it to stderr as well) |

A runtime is immutable, so any number of threads call with one at once.
A buffer is one thread's at a time; one buffer serves call after call,
and its bytes are the last call's until the next. MDL allocates while it
works, and aborts the process if memory runs out; the caller frees
nothing per call.

## Values

A request and a result are one value of api.md §1 each, in CBOR
(RFC 8949), with definite lengths:

| Value | CBOR |
| --- | --- |
| integer | an unsigned or negative integer, from −2^64 to 2^64 − 1 |
| float | a float: written as 64 bits, read at any width |
| boolean | `true`, `false` |
| text | a text string |
| bytes | a byte string |
| instant | tag 1001 (RFC 9581) over `{1: seconds, -9: nanoseconds}`, since 1970-01-01T00:00:00Z: those two keys and no others, the second optional when read |
| absent | `null` |
| list | an array |
| object | a map with text keys, each once |

Text, bytes, integers and instants are told apart by their CBOR types, so
nothing is spelled as a string that isn't text. A result has the keys
api.md §3 gives it; a reader finds each by its name, as their order isn't
promised.

A request is read strictly: bytes that aren't one such value, a key an
operation doesn't take, or a value of the wrong kind is `MDL_INVALID`.

## Requests

Each is an object. Keys marked optional may be left out.

| Operation | Request | Result |
| --- | --- | --- |
| `MDL_OP_DECODE` | `family` (text), `payload` (bytes), `ground_time` (instant), `metadata` (optional: object of integers and text) | a decoded message (§3.1) |
| `MDL_OP_DECODE_MANY` | `family`, `messages` (a list of objects of `payload`, `ground_time` and optionally `metadata`) | a list, one for each message: `{"decoded": ...}` or `{"error": ...}` |
| `MDL_OP_ENCODE` | `family`, `set`, `command` (text), and optionally `arguments` (object of values by name), `native_id` (integer or text), `link` (object of raw values by name) | an encoded command (§3.2) |
| `MDL_OP_DECODE_COMMAND` | `family`, `set`, `payload`, `metadata` (optional) | a decoded command (§3.5) |
| `MDL_OP_ENCODE_TELEMETRY` | `family`, `set`, `packet`, `native_id`, and optionally `params` (object of a value, or a list of values, by param), `raw` (object of raw values by entry), `at` and `booted` (instants) | an encoded telemetry packet (§3.6) |
| `MDL_OP_BINDING` | `family`, `native_id`, `at` (instant) | a binding (§3.4), or absent |
| `MDL_OP_ASSET` | `family`, `asset` (text), `at` | a binding, or absent |
| `MDL_OP_INSTANT` | `event_time` (as a decoded message holds it), `booted` (optional instant). Needs no runtime. | an instant, or absent |
| `MDL_OP_DESCRIBE` | an empty object, or no bytes | a description (§3.3) |
| `MDL_OP_WARNINGS` | an empty object, or no bytes | a list of problems: the open's warnings (§2.1) |

An argument's or a param's value is an integer, a float, a boolean, text
(or an enum's state), bytes or an instant; a list argument's is a list of
them. A vector or quaternion param's is an object of `frame` (text, as
results give it) and floats `x`, `y`, `z`, and `w` for a quaternion. A
raw value is as a decoded message's record holds it: an integer, a
float, a boolean, text, bytes, a list, an object, or absent for an
array's element with no reading.

## Tests

`just c` runs them: the conformance suites
([spec/conformance.md](../../spec/conformance.md)) through the ABI, the
ABI's own promises, and a C program built against the header with every
warning an error. `just c-miri` runs the unsafe code's tests under Miri.
