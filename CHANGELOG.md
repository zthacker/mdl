# Changelog

Each release of MDL, newest first. A release states the versions it reads
and writes: the IR, the artifact store's format, and the runtime API's
result format ([spec/compatibility.md](spec/compatibility.md) says what
each covers and what an upgrade can break). `morphc --version` prints
them too.

## [Unreleased]

### Definitions

- MDL IR 2.7: a field of a JSON command packet that holds an argument
  can be `optional: true`, for a receiver that fills in a member its
  command leaves out. A request that gives the argument writes the
  member, a value equal to the default too; a request that leaves it out
  writes no member, and no object that would hold only such members.
  Decoding a command reads a member that's missing, or `null`, as the
  argument's default and lists it as defaulted, so a decoded command says
  whether the member was sent, and nothing about an argument's values
  changes: every argument still has one. The argument has a default with
  the packet, the packet's own or the catalog's, and the packet doesn't
  require it; a constant, the target, a link value, an array and a
  record's field are always written (`command_shape`), and so is every
  field of a binary packet (`wrong_encoding`). Since that default is no
  longer sent, the definitions here state what the receiver does with a
  missing member: a packet whose receiver fills in another value than
  the catalog's default gives it as its own. A set that uses it states
  IR 2.7 ([spec/encoding.md](spec/encoding.md) §2.7, §7.4).
- MDL IR 2.7: an identify key that is a JSON Pointer can name an integer
  past ±(2^53 − 1). Such a key reads a string as text, and the IR writes
  a wide integer only as a string, so until now `"9007199254740993"`
  there matched the text and nothing but a range matched the number. The
  integer is now written typed, `{"integer": "9007199254740993"}`, as
  the key's value, an `in` value or `ne`'s value: it matches the JSON
  number and not the string of the same digits, and telemetry encoding
  writes it as a number in exact digits. It is for pointer keys and wide
  integers only, so every value keeps one spelling: within ±(2^53 − 1)
  the number is the only form (`integer_as_string`), and a field or
  metadata key, which compares by value, takes the string as before
  (`identify_value`). In TOML a wide integer written as an integer at
  such a key is that integer. A set that uses it states IR 2.7
  ([spec/decoding.md](spec/decoding.md) §4,
  [spec/encoding.md](spec/encoding.md) §9.3).
- MDL IR 2.7: a set's version can name an integer past ±(2^53 − 1)
  where its family's version locator is a `path`. A `path` locator
  compares exactly, as a pointer key does, so until now a set whose
  version was `"9007199254740993"` took messages that hold that string
  and none that hold the number (`unknown_version`), with no way to
  write the other. The version takes the same typed form,
  `"version": {"integer": "9007199254740993"}`, under the same rules
  for its text: the number in a message is that version, the string of
  its digits is another, which a set may have beside it, and telemetry
  encoding writes it as a number in exact digits. A `bits` or `metadata`
  locator compares by value, where the string is already the integer,
  and refuses the typed form (`set_version`). In TOML a set's version
  written as an integer past ±(2^53 − 1) is that integer where the
  family's locator is a `path`, whichever file the family is in. A set
  that uses it states IR 2.7 ([spec/decoding.md](spec/decoding.md)
  §3.2, [spec/encoding.md](spec/encoding.md) §9.3).

### Compatibility

- This release reads and writes MDL IR 2.7. A set with an optional
  command field states 2.7, and an earlier release refuses it, and the
  definitions, by naming the version they need
  (`unsupported_version`); a store that holds one such set is refused
  whole by an earlier release, its other sets with it. Every other
  artifact is written as before,
  with the same bytes and digest, and an earlier release reads it:
  `just compat` now holds each change to that against the last release's
  morphc, over every definitions document the conformance suites hold,
  and runs the conformance cases that release shipped against the change.
- `DecodedCommand::request()` (the Rust API) leaves out an argument that
  a missing optional member defaulted, so the request still encodes to
  the payload it was decoded from. A consumer that builds a request from
  a decoded command's `arguments` leaves out the same ones: those listed
  in `defaulted` ([spec/api.md](spec/api.md) §3.5).
- A TOML file that gives a JSON Pointer identify key an integer past
  ±(2^53 − 1), written as a TOML integer, changes meaning: it built as
  the text of the integer's digits and now names the integer, so the
  file states `mdl_version = "2.7"` or is refused where the integer is
  (`feature_version`). To keep matching the text, write it in quotes.
  JSON definitions don't change: a string there was and is text.
- The same holds of a set's `version` written as a TOML integer past
  ±(2^53 − 1) where the family's version locator is a `path`: it built
  as the text of the digits and now names the integer, in a file that
  states `mdl_version = "2.7"`. Under a `bits` or `metadata` locator it
  is the decimal string it was. Where the family comes from another
  frontend's input, not a TOML file, such an integer is now refused
  (`toml.number`), since it could mean either: write
  `{ integer = "..." }` or the string.
- In the Rust API an identify key's constants are `ir::Constant`, a
  `Scalar` or a typed integer, where `IdentifyValue::Is`,
  `IdentifySet::Ne` and `IdentifySet::In` held a `Scalar`. Integers and
  text convert as before; `Constant::integer` gives an integer as a
  pointer key names it. `Set::version` is an `Option<Constant>` too,
  where it was an `Option<Scalar>`.

### Tools and the runtime API

- `morphc inspect set` notes `optional` on an entry that may be missing
  from a JSON payload, telemetry's and a command's.
- `morphc inspect set` shows a typed integer at a JSON Pointer key as
  the number it is, and text in quotes: `/type = 9007199254740993` beside
  `/type = "9007199254740993"`. A range's bounds past ±(2^53 − 1), which
  it showed in quotes, are shown as the integers they are.
- `morphc inspect` shows a set's typed version as the number it is,
  `version 9007199254740993`, and a version written as a string in
  quotes.
- `morphc decode --command` says of a defaulted argument that the
  payload doesn't hold it, where it said the set doesn't encode it: that
  wasn't so of an optional field's.
- Conformance: cases of optional command fields. Hand-written ones
  (`encoding/optional.json` and `decoding_commands/optional.json`), and
  generated encoding and command decoding cases of JSON command packets
  most of whose argument fields are optional, with defaults in the
  catalog and in the packet, requests that leave those arguments out,
  give them and give their defaults, and each payload a second time
  written another way, a missing member as `null` or under something
  that isn't an object (`json-optional-commands`); the files already
  there are unchanged.
- Conformance: cases of typed integers at JSON Pointer keys.
  Hand-written ones, decoded (`decoding/typed_integers.json`) and in
  encoded telemetry (`encoding_telemetry/typed_integers.json`), and
  generated decoding and telemetry encoding cases of JSON packets whose
  pointer keys name integers past ±(2^53 − 1) as a key's value, listed,
  beside the text of their digits, and left out (`json-wide-keys`), with
  messages that hold such an integer's digits as a string or the integer
  as a double, which no packet matches (`json-wide-keys-damaged`); the
  files already there are unchanged.
- Conformance: hand-written cases of set versions typed as integers,
  routed (`decoding/typed_versions.json`) and in encoded telemetry
  (`encoding_telemetry/typed_versions.json`): the number, the string of
  its digits, the integers either side, the ends of what a `path`
  locator reads, and the number written as a double, which the locator
  doesn't read.

## [0.7.0] - 2026-12-19

C and C++ programs can use the runtime API. A C ABI, `mdl.h` and a static
library, carries every operation, a C++ header over it gives typed
requests and results with no exceptions and no RTTI, and a release holds
the library built for Linux on x86_64 with both headers, so a C or C++
build needs no Rust. An overlay can say which command field holds the
asset's id, an XTCE input that owns the catalog can take some of its
names from another owner, and `morphc encode` can take many requests in
one run. `morphc encode --packet` now reads an enum's label or text in a
JSON array of values as it's written, where it kept the quotes. Nothing
here changes what definitions build to or how a message decodes: a store
an earlier release built still opens, and one this release builds is
read by 0.6.0. An overlay with `target`, or a build file with
`refer_namespaces`, needs this release to build. It reads and writes MDL
IR 2.6 (and reads 2.0 to 2.5), store format 1 and result format 1;
morphc's JSON report is version 3. It builds on Rust 1.88 or later.

### Definitions

- An overlay can say a command field holds the asset's id: `target =
  true` on a command packet's entry, where it could give a `link` (the
  core's `CommandEntryOverlay::target`). A vendor that writes
  a fixed value where the id goes gets the same care a link's placeholder
  does: the overlay restates the value (`{ name = "Craft", value = 0,
  target = true }`), so naming the wrong field fails the build rather
  than changing what a command sends. A field that encodes an argument or
  holds a link value keeps it (`overlay_conflict`), and an entry gives
  `link` or `target`, not both. The definitions that result are the ones
  with `target` written into the field, with the same digest, and need no
  newer IR version. An overlay that gives one is read from this release
  on: an earlier one refuses the key (`wrong_shape`), as any release
  refuses an overlay key it doesn't know, which
  [spec/compatibility.md](spec/compatibility.md) §1 now says
  ([spec/frontends.md](spec/frontends.md) §8).
- An XTCE input that owns the catalog can take some of its names from
  another owner: `refer_namespaces = ["OPS"]` in the build file (the
  importer's `Options::refer_namespaces`). A parameter or meta-command
  with an alias in one of those namespaces is mapped onto the param or
  command of that name, exactly as an input that owns nothing maps it,
  the vendor's limits on a command's arguments becoming its packet's
  own, and the input defines and owns everything else. The name must be
  one an owner without refer namespaces defines: a misspelt one fails at
  the alias with the closest name (`xtce.catalog`, a new code), and so
  does one only the input itself defines. Such an owner is read after the
  owners that need nothing and before the inputs that refer to the
  catalog, wherever the build file lists it, so those can map onto its
  names, and it waits while an input before it has problems. It changes
  no input that doesn't use it, and needs no newer IR version. A build
  file with the key is read from this release on
  ([spec/build-files.md](spec/build-files.md) §3,
  [spec/xtce.md](spec/xtce.md) §3).

### Tools and the runtime API

- A C++ binding, in `bindings/cpp`: one header, `mdl.hpp`, over the C
  ABI below, for C++20 and later, with no exceptions, no RTTI and nothing
  but the standard library. Requests are typed (`mdl::Message`,
  `mdl::CommandRequest`, `mdl::TelemetryRequest`), a C++ type saying which
  value an argument is: a span of `std::uint8_t` is bytes, `mdl::list()`
  a list, `mdl::Instant` an instant, `mdl::Vec3` and `mdl::Quat` a
  vector and a quaternion, and what is none of these (a pointer, an enum,
  a character) doesn't compile. Results are typed too (`mdl::Decoded`,
  `mdl::Sample`, `mdl::EncodedCommand`, `mdl::DecodedCommand`,
  `mdl::EncodedTelemetry`, `mdl::Binding`, `mdl::Description`,
  `mdl::Error`) and read where they lie: a `mdl::Result` owns the bytes
  and is reused call after call, as a request is, so a loop that encodes
  and decodes allocates nothing in the header once they have held its
  largest request and result, which a test counts.
  Every call returns a `[[nodiscard]]` status. It covers the whole
  runtime API, and passes every conformance case as C++20 and C++23
  under ASan and UBSan, with GCC 14 and Clang on Linux and Apple's Clang
  on macOS; as C++20 and MSVC's newest standard under ASan, with MSVC on
  Windows; and with no sanitizer on a big-endian machine (s390x under
  QEMU). The C ABI's tests pass on each of those too. One runtime is
  called from several threads with ThreadSanitizer watching the header's
  side of each call (the library's side is Rust's to check, and its own
  thread test runs under Miri), and its README's Bazel rules are built
  and tested with Bazel 8 and 9
  ([bindings/cpp/README.md](bindings/cpp/README.md), with a simulated
  asset as its worked example).
- A release now carries the C ABI's library built already, with `mdl.h`
  and `mdl.hpp`: `mdl-c-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz`, a static
  library that links on glibc 2.28 and later and holds no C++, so a C or C++
  program links MDL without building Rust, whatever its compiler and
  standard library. The C++ binding's checks run on the packaged library
  and headers before it's released ([RELEASING.md](RELEASING.md)).
- A C ABI for the runtime API, in `bindings/c`: `mdl.h` and a static
  library. `mdl_open` (or `mdl_open_bytes`)
  gives a runtime, and `mdl_call` runs one operation on it: decode,
  decode_many, encode, decode_command, encode_telemetry, describe,
  binding, asset, instant and the open's warnings. A request and a result
  are one value of `spec/api.md` §1 each, in CBOR (RFC 8949), so text,
  bytes, every 64-bit integer and an instant (RFC 9581's tag 1001) are
  each their own type, and nothing is parsed from text. A call returns a
  status and never unwinds: `MDL_OK` with the result, `MDL_ERROR` with
  MDL's error as `spec/api.md` §4 gives it, `MDL_INVALID` for a request
  that isn't one, `MDL_PANIC` for a bug in MDL. A runtime is shared by
  any number of threads; a caller's buffer is reused call after call. It
  passes every conformance suite through the ABI, is the one crate that
  holds unsafe code, in one module, and its tests run under Miri
  ([bindings/c/README.md](bindings/c/README.md)). The ABI isn't stable
  across releases yet: the header and the library are used from one.
- `morphc encode --requests FILE` encodes many requests in one run, with
  the definitions read once: a command or a telemetry packet a line, as a
  JSON object whose keys are the flags' (`command`, `set`, `arguments`,
  `target`, `link`; `packet`, `set`, `from`, `values`, `raw`, `at`,
  `booted`), `-` for stdin. Values are JSON as results write them, so a
  decoded command's `arguments`, or a decoded message's `record` as `raw`,
  can be given back. Every request is reported with its line, and one that
  fails doesn't stop the rest: the library's refusal has its code, and a
  line that isn't a request `morphc.invalid_request`, a key given twice
  among them. The JSON report holds them under `encode` as `ok` and
  `requests`, a new shape under a flag that's new, so the report is still
  version 3
  ([crates/morphc/README.md](crates/morphc/README.md)).
- `morphc encode --packet` reads an enum's label or text in a JSON array
  of a param's values (`--value mode='["SAFE", "ON"]'`) as it's written.
  Each was read with its quotes, so a label matched no state
  (`unknown_state`), and text was written with the quotes in it, without
  a word; a single value, outside an array, was always right. A raw float
  that isn't finite can be given in a JSON array or object as results
  write it (`{"non_finite": "inf"}`), and so can a float param's and a
  vector's component.

## [0.6.0] - 2026-12-17

Definitions can say more of what vendors send. A value can be an instant,
a calibration can have a curve for each range, a packet can be told apart
by a set of values or by bytes, and a family can number bits from either
end of a byte, with entries that align what follows. A field can have no
reading because a flag says so, and a vector because its components do
together. The XTCE importer reads absolute times, context calibrators,
validity conditions, restriction criteria on sets of values and on bytes,
and CRCs written in a value's encoding, takes catalog names from a build
file, and can accept named departures from XTCE. Rebuilding can change a
set's def_version once: an XTCE import with absolute times, validity
conditions, or a unit that's now read or left out is a new set, and such
a unit needs one build with `--fresh`. Some definitions that could never
decode, or that put an entry in another's bits, are now refused when
building, and a message cut short before an array that runs to its
packet's end is now an error (Compatibility, below). It reads and writes
MDL IR 2.6 (and reads 2.0 to 2.5), store format 1 and result format 1,
so a store an earlier release built still opens, and a store that uses
what's new needs this release; morphc's JSON report is version 3. It
builds on Rust 1.88 or later.

### Definitions

- MDL IR 2.6: a param or command argument can be a `time`, an instant
  ([spec/decoding.md](spec/decoding.md) §7.3,
  [spec/encoding.md](spec/encoding.md) §2.2). A field or scalar element
  gives one through a `time` conversion: a count of `s`, `ms`, `us` or
  `ns`, or of binary fractions of one (`fraction_bits`, 1 to 64, a CCSDS
  time code's fine bytes), since an `epoch` on a `scale`, in an integer
  or float field; or RFC 3339 text in a string field (`decoding.md`
  §7.1). A time maps only a time param and has no unit, a time param no
  unit or limits, and a time argument no unit or range; a default is an
  instant in its one spelling. A catalog or set that uses one states
  2.6; every other artifact keeps its version and its digest.
- An `elapsed` time source's `time_field`, and a correlation's
  `clock_field`, may carry a `time` conversion that restates what they
  count (the same epoch, scale and unit, no fraction bits), so the field
  maps a time param while event time reads the count
  ([spec/decoding.md](spec/decoding.md) §8). Any other conversion on a
  clock field is still `reference_type`.
- A verifier compares a time param with an instant, by `eq` to `ge`,
  instants comparing in time order ([spec/encoding.md](spec/encoding.md)
  §10); a `change` condition is still numbers only.
- XTCE absolute times are imported as times, the import stating IR 2.6
  ([spec/xtce.md](spec/xtce.md) §4.2). An absolute time parameter, an
  aggregate's member or an array's elements of one were raw counts that
  mapped to no param; they're `time` params now, when the count is of
  whole seconds, milliseconds, microseconds or nanoseconds, or for an
  integer of binary fractions of one, whatever its size, sign or byte
  order. The event time's parameter is one too: a CUC time code
  stays a field, which was padding, so a condition may read it and a
  packet be told apart by it. A count no conversion says is still a raw
  count, with a warning saying why. A referring import maps one only onto
  a `time` param, and warns where the catalog's is of another type.
- XTCE absolute time arguments are imported, which were unsupported, as
  `time` arguments whose `initialValue` is the default
  ([spec/xtce.md](spec/xtce.md) §6.2). One whose count no conversion says,
  or that an `ArgumentAssignment` gives a value, is still
  `xtce.unsupported`. Each type is an `xtce.differs` warning, since Yamcs
  holds whole milliseconds and drops the fraction of a count where MDL
  writes the nearest. A verifier's comparison of an absolute time is
  imported too, its value a dateTime.
- An identify key can match a set of values (IR 2.6), an object tagged
  with its `kind`: `ne`, all but one `value`; `in`, any of two or more
  `values`; `range`, an integer from `min` to `max`, both included, either
  left out, as far as the key's integers go: for metadata and a pointer,
  −2^63 to 2^64 − 1, digits past them being text
  ([spec/decoding.md](spec/decoding.md) §3.2, §4). Of the packets that
  match a message, the most specific wins: one with every key the other
  has, each matching only values the other's matches, so a packet for
  APID 150 wins over one for APIDs 100 to 199. With one value a key, that
  is the rule as before. Validation refuses a set that matches every
  value its key can read, or none, and still refuses two packets one
  message can match where neither is more specific (`ambiguous_identify`).
  A set that uses one states 2.6. At a pointer a value written as a string
  is text, whatever it spells, so a value, `in` or `ne` there names no
  integer past ±(2^53 − 1), which the IR writes only as a string; only a
  `range` matches one (`decoding.md` §4).
- A bytes field of a fixed length (no terminator or size tag) can be an
  identify key, and a command packet's bytes field can hold a constant
  (IR 2.6). The value is the field's bytes in lowercase hex, two digits a
  byte, exactly the field's length (`"c0ff"` for 2 bytes), written the
  same in TOML and the IR ([spec/decoding.md](spec/decoding.md) §4,
  [spec/encoding.md](spec/encoding.md) §3.2, §7.2). A bytes key compares
  bytes exactly and matches one value, `in` or `ne`; bytes have no order,
  so never a `range`. A bytes constant tells command packets apart by the
  bytes it writes, the same key as a string constant writing those bytes
  there. Encoding telemetry fixes a bytes key of one value, and takes the
  bytes a request gives for one that matches a set. A set that uses either
  states 2.6.
- A family's alias locator can read whole bytes (IR 2.6): `{ kind =
  "bytes", offset_bits, bytes, form }`, from a byte boundary, in packet
  order whatever the family's byte order, as text in its `form`: `hex`,
  lowercase, two digits a byte, or `uuid`, 16 bytes as lowercase
  8-4-4-4-12 ([spec/decoding.md](spec/decoding.md) §3.1). The text is a
  native id like any other, compared by value, so the hex `1011` is the
  integer 1011. Bindings name an asset by that one spelling, and a row a
  bytes alias can't read (`"0A0B"`, too few digits, a UUID without its
  hyphens) is `native_id` ([spec/bindings.md](spec/bindings.md) §6).
  Encoding telemetry writes the native id's bytes there, into the bytes
  field of that length if one is. A version locator can't be `bytes`
  (`bytes_version`). A family with one states 2.6, and so does an XTCE
  import given one as its alias.
- A checksum can name its own `byte_order` (IR 2.6), as a field can: the
  order its value's bytes are stored in, where it isn't the family's, so a
  little-endian CRC can follow a big-endian header
  ([spec/decoding.md](spec/decoding.md) §5.6). The algorithm still runs
  over the covered bytes in packet order. Validation refuses one that is
  the family's (`explicit_default`), and one on a checksum of 8 bits or
  on `iso8473`, which fixes its own (`byte_order`). A set that uses one
  states 2.6.
- An overlay can give `invalid`, the raw values that mean no reading, to a
  field or to an array whose innermost elements are scalars, in a packet
  or a struct type ([spec/frontends.md](spec/frontends.md) §8), so a
  vendor's field can have sentinels without the vendor's files being
  edited. It adds and never replaces, as for its other keys: an entry
  that lists none takes the overlay's, one that lists the same values in
  any order keeps them, and one that lists others is `overlay_conflict`.
  A struct entry, a checksum or an array of structs lists none
  (`overlay_target`). It needs no newer IR version.
- A telemetry field can say when it has no reading with `invalid_when`
  (IR 2.6): a condition, written as a `when` is, on the raw values of
  top-level fields of its packet or struct, before or after it, itself
  among them, so a validity flag beside a field can mark it
  ([spec/decoding.md](spec/decoding.md) §7.2). The fields it reads are
  unconditional and not optional, but for the field itself; a command
  field takes none (`command_shape`), nor does a clock, whose sentinels
  say when it has no reading, and none reads a packet's length field
  (`reference_type`). A set that uses one states 2.6. An overlay stating
  2.6 can give one to a field that has none: one the definitions hold
  stands when the overlay's is written the same, and another is
  `overlay_conflict`; an array, a struct entry or a checksum takes none
  (`overlay_target`) ([spec/frontends.md](spec/frontends.md) §8).
- A composite can list raw member values that together mean no reading
  with `invalid` (IR 2.6), where no member alone does:
  `invalid = [[0, 0, 0]]` for a velocity that is absent only when all
  three components are 0 ([spec/decoding.md](spec/decoding.md) §7.4).
  Each list has one value for each member (`composite_shape`), an
  integer the member can hold (`value_range`); a float member matches it
  by value. A set that uses one states 2.6. An overlay stating 2.6 can
  give them to a packet's composite, named by its param, which is how an
  imported definition gets them: the same lists in any order are kept,
  and others are `overlay_conflict`
  ([spec/frontends.md](spec/frontends.md) §8).
- A conversion can be `piecewise` (IR 2.6): a `linear` or `poly`
  conversion for each segment of raw values, as a sensor's curve is often
  given ([spec/decoding.md](spec/decoding.md) §7.1). A segment holds its
  `min` and `max`, and not its `above` and `below`; only the first may be
  open below and only the last open above, and a single segment has at
  least one end. Segments are in increasing raw order, hold a number each
  and don't overlap (`segment_ends`), and may leave gaps. A set that uses
  one states 2.6. A field encodes a value through a piecewise conversion
  only with an `inverse`, which can be any kind an inverse takes;
  `piecewise` is now one, its segments' ends being values in the field's
  unit. For a command argument, a piecewise inverse has a segment for
  every value in range and only rises or only falls, and a piecewise
  conversion has one for every raw value between what the range's ends
  become ([spec/encoding.md](spec/encoding.md) §3.1).
- A binary family can number bits from each byte's least significant,
  with `bit_order = "lsb_first"` (IR 2.6), as bit-packed formats that
  fill a byte from its lowest bit do
  ([spec/decoding.md](spec/decoding.md) §2.1): bit 0 is 0x01 of byte 0
  and bit 8 is 0x01 of byte 1, in `offset_bits`, in what follows in
  sequence and in `bits` locators. A little-endian value may then start
  and end anywhere, bit `i` of it being bit `offset + i`, and a
  big-endian one is whole bytes on byte boundaries or inside one byte, as
  a little-endian one is otherwise. Whole bytes on byte boundaries read
  as they did. `msb_first` is the default and is never spelled. Such a
  family states 2.6. An XTCE import can't join one (`xtce.options`),
  since XTCE counts bits from the most significant.
- An entry of kind `align` (IR 2.6) skips the bits left of a byte, and
  nothing where it starts on one, so the next entry starts on a byte
  however many bits before it are there
  ([spec/decoding.md](spec/decoding.md) §5.2): a bitfield whose fields
  come and go ends with one, at the end of an array's records too. It has
  no keys, takes either bit order, and is written as zeros. A struct that
  holds one starts on a byte. After an entry that reads to the end,
  padding says the same (`reads_to_end`).
- The gauss, `G`, is a unit (IR 2.6, [spec/units.md](spec/units.md) §2.2):
  UCUM's 1e-4 T, prefixed as any metric unit is, so `mG` converts to and
  from `uT`. A catalog or set with a unit that names it states 2.6.
- XTCE context calibrators are imported as a `piecewise` conversion, the
  import stating IR 2.6, where they were unsupported
  ([spec/xtce.md](spec/xtce.md) §4): a `FloatParameterType`'s
  `ContextCalibratorList` whose contexts compare only its parameter's own
  raw value (`useCalibratedValue="false"`). The first context that
  matches calibrates a value, and the `DefaultCalibrator` one that none
  does; without one, it's `out_of_calibration`. Contexts that read
  another parameter, or a calibrated value, are still unsupported.
- XTCE units in `mG` are imported, the import stating IR 2.6, and so are
  logarithmic ones, as annotations of the same text: `dBm` is `{dBm}`,
  `dB[mW]` is `{dB[mW]}`, and `B`, `Np` and anything else that starts with
  `dB` likewise ([spec/xtce.md](spec/xtce.md) §4). MDL converts none of
  them. All were left out with a warning, as a bare `G` still is, alone
  or in a unit like `G2/Hz`: UCUM reads the gauss, but documents often
  mean standard gravity by it.
- XTCE validity conditions are imported, where they were left out with a
  warning ([spec/xtce.md](spec/xtce.md) §5). A parameter's
  `ValidityCondition` that only says its value isn't some raw values
  (`!=` its own value, alone or in a `ComparisonList`) is each field's
  sentinels, but a one-bit boolean's; any other is its `invalid_when`,
  not the condition, and the import states IR 2.6. One MDL can't say for
  a field (an array's, a checksum's, a command's, the packet's event
  time's, or one comparing a field elsewhere or under a condition) is
  still left out of that field with an `xtce.ignored` warning, once for
  each cause, so a document that imported still does.
- An XTCE condition whose deepest comparison names an enumeration label
  on several raw values, 31 levels deep, is refused at import
  (`xtce.unsupported`): the label is a level more, past MDL's bound of
  32. It was imported, and refused at build (`nesting_depth`)
  ([spec/xtce.md](spec/xtce.md) §5).
- XTCE restriction criteria are imported as identify keys that match a
  set of values ([spec/xtce.md](spec/xtce.md) §5), where only `==` with
  one raw value was: `!=`, `<`, `<=`, `>` and `>=`, an enumeration label
  on several raw values, a boolean wider than a bit, and an
  `ORedConditions` whose conditions all compare one field. A
  `ComparisonList`, an `ANDedConditions` and the containers a packet is
  built on narrow a field's values and an OR adds to them; the key is one
  value, `in` the values `==` comparisons name, `ne` or one `range`. Any
  other set, and an OR of two fields, is still `xtce.unsupported`. A
  comparison no value of its field meets is `xtce.invalid`, and criteria
  every value of a field meets make no key, with an `xtce.ignored`
  warning.
- XTCE binary values are imported as bytes, the import stating IR 2.6
  ([spec/xtce.md](spec/xtce.md) §5, §6.1), where they were
  `xtce.unsupported`: restriction criteria on a fixed-size binary field
  are a bytes identify key (`==` one value, ORed `==` values `in`, `!=`
  `ne`), and a value assigned to a fixed-size binary argument, or given a
  binary parameter in a command's entries by the sent command's
  criteria, is a bytes constant. A value is hexadecimal digits in either
  case, an odd number read with a leading 0, as Yamcs reads them, written
  in lowercase hex. A value that isn't hexadecimal, a constant of another
  length than its field's, and an `==` comparison with one are
  `xtce.invalid`; an ordering comparison, a binary field whose size
  another value gives, and a condition on a binary field are still
  `xtce.unsupported`.
- The XTCE import writes an identify value, or a condition's value, past
  ±(2^53 − 1) as a string, as the IR has integers that size written; it
  wrote a number, which validation refused (`inexact_integer`). A
  compared value above 2^63 − 1, which a 64-bit unsigned field holds, is
  read in restriction criteria, conditions and a sent command's criteria,
  where it was refused as not an integer; one past what any 64-bit field
  holds is refused, saying so ([spec/xtce.md](spec/xtce.md) §5). A
  hexadecimal value with a sign after its `0x` is refused too: `0x-10`
  read as −16, and one such value made a debug build panic.
- XTCE checks written in a value's integer encoding, where XTCE 1.0 to
  1.2 put them, are imported as checksum entries where they have one
  reading ([spec/xtce.md](spec/xtce.md) §5); they were all
  `xtce.unsupported`. A CRC with a `width`, a `sum8` or, in 1.3, an XOR as
  wide as its value, counted from the container's start, is read as the
  value holding a check over the packet's bytes before it, with an
  `xtce.inferred` warning saying which bytes. A parameter holding one,
  in a container or a command container, leaves the catalog unless
  another field maps it; an argument holding one is no catalog argument,
  since encoding works the check out, and its initial value is left out
  with an `xtce.ignored` warning. Any other placement, a width other
  than the value's, a 1.0 or 1.1 CRC, and a value an aggregate, an array
  or an embedded container holds are still `xtce.unsupported`, each
  saying why.
- An XTCE check whose parameter is in the other byte order from its
  family's is imported as a checksum naming its own byte order, the import
  stating IR 2.6 ([spec/xtce.md](spec/xtce.md) §5); it was
  `xtce.unsupported`. So a little-endian CRC behind a big-endian header
  imports as written, from a 1.3 container's check or a check in the
  value's encoding.
- An XTCE import can be given catalog names from outside its documents,
  one table each for parameters, meta-commands and arguments, by path,
  each read as an MDL alias on that item would be
  ([spec/xtce.md](spec/xtce.md) §3). So a referring import can name a
  vendor's commands, which it leaves out without an alias, and its
  parameters, without editing the vendor's XTCE. An inherited argument is
  named by the meta-command that declares it. A path naming nothing, or an
  abstract meta-command, is `xtce.options`, and a name the alias the
  import would read contradicts is `xtce.invalid`.
- An XTCE import can accept named departures from XTCE, each read its one
  way with an `xtce.departure` warning at every occurrence naming what
  XTCE requires ([spec/xtce.md](spec/xtce.md) §1): `location_value`, a
  `value` attribute on `LocationInContainerInBits` in place of its
  `FixedValue` child, read as that `FixedValue`. Without the departure,
  each such location is one `xtce.invalid` error naming the option, where
  it was two `xtce.unsupported` errors; with a child as well, it's
  `xtce.invalid` either way.
- A second departure from XTCE, `unsized_string`: a `Variable` string
  whose `DynamicValue` reads Yamcs's `_yamcs_ignore`, with neither a
  `TerminationChar` nor a `LeadingSize`, is read as text that runs to the
  end of the packet, in telemetry and in commands
  ([spec/xtce.md](spec/xtce.md) §1). Without the departure it's
  `xtce.invalid`, as before, and the error now names it.
- A `LocationInContainerInBits` holding no value is `xtce.invalid`,
  saying what XTCE requires; it was reported as a location worked out
  from other values, which is still `xtce.unsupported`. One holding two
  values is `xtce.invalid` too.

### Decoding and encoding

- Decoding gives a time field's instant, in its sample and its
  engineering value: a count exactly, rounded down to whole nanoseconds,
  through the leap-second table for `tai`, `gps` and `tt`; text read as
  the `iso8601` time source reads it. One with no instant, past years
  0001 to 9999 or text that isn't RFC 3339, is `out_of_range`, and NaN
  or an infinity `non_finite` ([spec/decoding.md](spec/decoding.md)
  §7.1). Its raw value is the count or the text, as before.
- Encoding writes a time argument, and telemetry encoding a time param,
  as the count nearest the instant (ties away from zero in an integer
  field, the nearest double in a float one) or as the instant's text; one
  the field can't hold is `raw_range`, and a value that isn't an instant
  `wrong_type`
  ([spec/encoding.md](spec/encoding.md) §3.1, §9.2). Decoding a command
  gives a time argument's instant, and a count with none is
  `out_of_range` (§7.4).
- Encoding telemetry from the event time fills a field that holds a whole
  CUC time code, as it does one that holds its coarse or its fine bytes;
  it was `missing_value` ([spec/encoding.md](spec/encoding.md) §9.4).
- Encoding telemetry gives a key that matches a set of values the value
  the request gives its field, which must be one of the set
  (`wrong_constant`); a value a more specific packet matches decodes as
  that packet (`decodes_otherwise`), and a set on metadata, or at a
  pointer no field is at, is `missing_value`, since a request gives no
  metadata ([spec/encoding.md](spec/encoding.md) §9.3).
- Encoding telemetry frames a packet with a metadata identify key's
  integer past ±(2^53 − 1), which the IR writes as a string, as that
  integer ([spec/api.md](spec/api.md) §1), as it does a native id; it
  framed it as text. So does a set's version read by metadata, and so
  does encoding a command with a packet's metadata
  (`conformance/encoding/payloads.json`).
- Encoding telemetry refuses a param's value for a field the definitions
  fix unless decoding the fixed raw value gives it: one that only rounds
  to that raw value, such as 1.1 for an identify key of 2 scaled by 0.5,
  2.4 ms for one that decodes to 2 ms, or a clock's param given the event
  time when that falls between two counts, nearer the one before (the
  event time writes the count before it, §9.4), is `wrong_constant`, as
  [spec/encoding.md](spec/encoding.md) §9.3 says. It was accepted, and
  the packet written with the fixed raw value. A composite's member still
  agrees through the raw value it gives, which §9.3 now says.
- Decoding gives a field whose `invalid_when` holds quality `invalid` and
  its raw value, in its sample, its engineering value and a composite
  it's a member of, as a sentinel does
  ([spec/decoding.md](spec/decoding.md) §7.2). Encoding telemetry refuses
  a param's or a composite member's value for such a field, the condition
  worked out on the message's raw values (`invalid_raw`); a raw value is
  written as given ([spec/encoding.md](spec/encoding.md) §9.2).
- Decoding gives a composite whose members' raw values match one of its
  `invalid` lists quality `invalid` and its raw members, its members' own
  samples and engineering values unchanged
  ([spec/decoding.md](spec/decoding.md) §7.4). Encoding telemetry refuses
  a composite's value that becomes one of them, rounded there or not
  (`invalid_raw`); raw member values are written as given.
- Decoding gives a raw value in no segment of a `piecewise` conversion
  quality `out_of_calibration` and its raw value, as one outside a table
  has; decoding a command refuses it (`out_of_range`). Encoding telemetry
  refuses a param's value in no segment of a `piecewise` inverse
  (`out_of_range`) ([spec/encoding.md](spec/encoding.md) §9.2).

### Compatibility

- Upgrade what reads a store before what writes it. Rebuilding unchanged
  XTCE can now give a catalog or set that states IR 2.6 (absolute times,
  most validity conditions, a unit in gauss), and 0.5.0 then refuses the
  whole store (`unsupported_version`), its other sets with it. To go back,
  build it with 0.5.0 and `--fresh`.
- An XTCE `LocationInContainerInBits` holding two values, which XTCE's
  schema doesn't allow (two of `FixedValue`, `DynamicValue` and
  `DiscreteLookupList`), is refused (`xtce.invalid`): a `FixedValue`
  among them was read and the other left out without a word
  ([spec/xtce.md](spec/xtce.md) §5).
- IR versions are assigned upstream, each release that adds to the IR
  taking the next minor version; a fork states none for features of its
  own, which are keys of its own, and field names starting with `x_` are
  reserved for forks: none of the IR's objects has one
  ([spec/compatibility.md](spec/compatibility.md) §1).
- An XTCE document with absolute times imports differently
  ([spec/xtce.md](spec/xtce.md) §4.2). A catalog it defines gains a `time`
  param for each whose count can be read as a time, and its set then
  states IR 2.6, so the set's `def_version` changes once; the raw record
  of a packet with a CUC time code gains its field. Event times don't
  change, but for CUC time codes that gave none and now give one: one that
  a condition, a count or a length reads or a packet is told apart by, one
  scaled in `milliseconds` or a smaller unit, and one whose scale is
  written as a double's shortest text (`5.960464477539063E-8`).
- An absolute time parameter now takes a catalog name, as any parameter
  does, and its field a conversion, so a build with one can fail that
  didn't:
  - a referring import whose parameter's alias names no param of the
    catalog is `unknown_canonical`: define it there, as a `time`, or take
    the alias out;
  - a name something else has, in the document (`xtce.name`) or defined
    otherwise by another input (`duplicate_name`), one that can't be a
    catalog name (`xtce.name`, `invalid_name`), or two aliases in one
    namespace the import reads (`xtce.invalid`): give the parameter an
    alias, or correct those it has;
  - an overlay that maps the parameter's field is `overlay_conflict` where
    the import maps it, and `canonical_type` where the overlay's param
    isn't a `time`: take the mapping out, or make the param a `time`;
  - an overlay that gives the set its `time` is `overlay_conflict` where
    the import now gives another: take it out;
  - an overlay that times packets by the parameter's field (`time_field`)
    is `reference_type` where the set's `time` isn't what the field
    counts: correct the overlay's `time`, or take the `time_field` out.
- An XTCE document with validity conditions imports differently
  ([spec/xtce.md](spec/xtce.md) §5): a set with a field one is now read
  for is another `def_version`, stating IR 2.6 unless the conditions only
  rule out raw values, and not a one-bit boolean's. A value its condition
  says isn't valid is decoded with quality `invalid` and its raw value,
  where it was `good` and converted, and encoding telemetry refuses one
  given for it (`invalid_raw`).
- A set with an identify key that matches a set of values states IR 2.6,
  which 0.5.0 doesn't read (`unsupported_version`); every other set keeps
  its version and digest. In the Rust API, `Packet::identify` holds an
  `IdentifyValue`, one value (`Is`) or an `IdentifySet`, where it held a
  `Scalar`; integers, text and a `Scalar` still convert to one value with
  `.into()`.
- An XTCE document whose restriction criteria were unsupported may import
  now, its set stating IR 2.6 where a key matches a set of values
  ([spec/xtce.md](spec/xtce.md) §5). One whose criteria compare a field
  with a value its type can't hold, which imported and then failed
  validation, is now an import error (`xtce.invalid`).
- An XTCE parameter or argument in gauss with a prefix (`mG`, `nG`) or a
  logarithmic unit now has one, where it had none, so a set that holds it
  is another `def_version`, and a referring import whose catalog param or
  argument has no unit is `unit_mismatch`: give it the same one (`{dBm}`),
  or for an `f64` in `mG` any unit that converts (`uT`). A set or catalog
  with a unit in gauss states IR 2.6, which 0.5.0 doesn't read
  (`unsupported_version`), so upgrade what reads it first.
- A message whose packet ends before an array that runs to its end
  (`remaining`) starts is now `past_end`
  ([spec/decoding.md](spec/decoding.md) §5.5), as it is before text that
  does, so it gives no samples at all. It decoded, with an array of no
  elements, so nothing showed that it was cut short, or that its length
  field was wrong. That takes an offset: the array's own, or that of an
  entry before it that the message leaves out. One that ends where the
  array starts still has none. Definitions and their digests don't change.
  If a sender stops early on purpose when there are no elements, give the
  array a `when` on an earlier field that says so; without one, the two
  can't be told apart.
- A packet whose exact length ends before the entry that runs to its end
  starts is refused when building (`out_of_bounds`,
  [spec/decoding.md](spec/decoding.md) §5.2): no message would decode.
  Lengthen the packet, or move the entry. A store that holds one still
  opens.
- An XTCE unit with a bare `C` or `F` in a product, such as `C/min`, is
  left out with a warning ([spec/xtce.md](spec/xtce.md) §4), as either is
  alone: documents mostly mean degrees, and it was read as coulombs or
  farads. So the parameter or argument has no unit, its set is another
  `def_version`, and a referring import whose catalog gives one is
  `unit_mismatch`: take the catalog's unit out, or if the document is
  yours, write `K` in it for a change in degrees Celsius (`K/min`). A
  real coulomb or farad is read with a prefix (`uC`, `pF/m`).
- Where a unit that's now read (`mG`, `dBm`) or left out (`C/min`) gives a
  param or a command's argument another unit, in the catalog an import
  defines or in yours once you correct it, a rebuild of a store an earlier
  release wrote is refused (`changed_param`, `changed_command`), as any
  change of unit is: what's already kept under that name is in the old
  one. Build once with `--fresh`, which gives every set a new
  `def_version`; the store keeps its artifacts, so an old one still
  resolves. Or, in a catalog of your own, add a param or command with the
  new unit, deprecate the old one, and name the new one in the document's
  alias, or in the import's `aliases` where the document has none.
- A telemetry encoding request that gives a fixed field a param's value
  that only rounds to its raw value is now refused (`wrong_constant`;
  Decoding and encoding, above): give the value decoding the raw value
  gives, or the raw value itself. A simulator that gives both the event
  time (`--at`) and its clock field's param the same instant is the
  likeliest to meet it: where the instant falls between two counts, give
  the clock's param the count's instant, or give the event time alone.
- A telemetry encoding request that gives two composites sharing a member
  that don't agree on it is now refused (`duplicate_value`,
  [spec/encoding.md](spec/encoding.md) §9.2): one of them was left out of
  the message without a word. Give one of the two, or values that agree.
- A definition is refused that an entry taking no bits let through: an
  array with a fixed count of 0, or text or bytes of a fixed length of 0,
  placed by `offset_bits` past the rest of its struct type. It ends the
  struct where it sits, as decoding has always read it, but validation
  sized the struct without it ([spec/decoding.md](spec/decoding.md)
  §5.2). So an entry could be placed in bits the struct or what follows it
  takes (`overlap`), a packet have an exact length that some or all of its
  messages don't fit (`out_of_bounds`), or text, bytes or a whole-byte
  value start inside a byte (`alignment`), the last two failing as a
  message was decoded.
  Place the empty entry within its struct, or take it out. Only a build
  refuses it: a store that holds such a set still opens, and is read as it
  was ([spec/compatibility.md](spec/compatibility.md) §7), though
  `describe` and `morphc inspect` now give the struct its right size.

### Tools and the runtime API

- `morphc build --import-alias` takes a bytes locator,
  `bytes:<offset>:<bytes>:<hex|uuid>`, offsets in bits, and `morphc
  inspect` shows one as `bytes 4..16 hex`, in bytes.
- A build file's input can give an XTCE import its aliases (`aliases = {
  commands = { "/Sat/Eps/SetMode" = "eps.set_mode" } }`,
  [spec/build-files.md](spec/build-files.md) §1); a table naming nothing,
  an empty path, or an empty name or one with whitespace at an end is
  refused. In Rust, `Options::with_aliases` and `mdl_xtce::Aliases`.
- A build file's input can name the XTCE departures its documents make
  that the import reads (`departures = ["location_value"]`,
  [spec/build-files.md](spec/build-files.md) §1); a list naming none, one
  MDL doesn't read or one twice is refused. In Rust,
  `Options::with_departures` and `mdl_xtce::Departure`.
- `morphc inspect` shows a key's set as `apid in 100..=199`, `apid >= 100`,
  `kind != 0` or `type in "HK", "HK2"`.
- `morphc inspect` shows a field's `invalid_when` among its notes, as
  `invalid when mark == 0`, and a composite's invalid values after its
  frame, as `invalid (0, 0, 0)`.
- `morphc inspect` shows a family's `bit_order` after its byte order, as
  `binary, little-endian, lsb_first`, and under `bit_order` in its JSON,
  and an align as `(align)` with the bits it can skip.
- `morphc inspect` shows a piecewise conversion segment by segment, as
  `piecewise (x < 0: linear scale 0.5 offset 1; 0 <= x <= 4095:
  polynomial 1 + 0.02*x)`.
- `morphc inspect` shows an array's elements' inverse and invalid values,
  as it shows a field's, which it left out.
- Results give a time param's sample, a time field's engineering value
  and a time argument as an instant ([spec/api.md](spec/api.md) §1):
  text in JSON, integer nanoseconds in Elixir.
- `morphc encode` takes a time argument or param as an instant in its
  one spelling (`--arg at=2026-06-01T12:00:00.25Z`), and `morphc inspect`
  shows a time conversion as `time: s since 1958-01-01T00:00:00Z on tai
  in steps of 2^-16 s`.
- Elixir: `MDL.encode/3` takes a time argument, and
  `MDL.encode_telemetry/3` a time param's value, as `{:time, ns}`; an
  integer there would be a number.
- Conformance: a case gives a time argument, or a time param's value
  to encode as telemetry, as `{"instant": "2026-06-01T12:00:00.25Z"}`,
  an instant in its one spelling
  ([spec/conformance.md](spec/conformance.md) §3). Hand-written cases
  of time values in each suite: decoding counts of every unit, binary
  fractions, negative and float counts, counts in an array and a struct
  and as JSON numbers, every scale, a leap second and the offset before
  1972, and text (`conformance/decoding/time_values.json`); encoding to
  the nearest count, ties away from zero, in integer fields, the nearest
  double and then binary32 in float fields, and as text
  (`conformance/encoding/time_arguments.json`); decoding those commands
  back (`conformance/decoding_commands/time_arguments.json`); and encoding
  time params (`conformance/encoding_telemetry/time_values.json`).
- Conformance: generated decoding cases of time values, counts of every
  unit from any epoch on any scale, binary fractions of a unit, and RFC
  3339 text, in binary and JSON payloads (`binary-times`,
  `binary-times-damaged`, `json-times` and `json-times-damaged`), and
  telemetry encoding cases of the same layouts, whose requests give the
  raw counts and text; the files already there are unchanged.
- Conformance: generated encoding and command decoding cases of time
  arguments, instants written as the nearest count (ties away from zero)
  in integer and float fields or as text, binary and JSON, with refused
  requests and payloads whose time values give no instant
  (`time-commands` and `json-time-commands`); the files already there are
  unchanged.
- Conformance: hand-written cases of identify keys that match a set of
  values, on fields, metadata (at its integers' ends too) and JSON
  Pointers, the most specific packet winning
  (`conformance/decoding/identify_sets.json`), and of encoding telemetry
  with them (`conformance/encoding_telemetry/identify_sets.json`).
- Conformance: hand-written cases of identify keys on bytes fields
  (`conformance/decoding/bytes_keys.json`,
  `conformance/encoding_telemetry/bytes_keys.json`) and of bytes constants
  in command packets (`conformance/decoding_commands/bytes_constants.json`,
  `conformance/encoding/bytes_constants.json`).
- Conformance: hand-written cases of a bytes alias locator, its bindings
  and their warnings (`conformance/decoding/bytes_locator.json`), and of
  encoding telemetry with one
  (`conformance/encoding_telemetry/bytes_locator.json`).
- Conformance: generated decoding cases of binary packets told apart by
  identify keys that match sets of values, nested two deep and by a
  second key, now and then beside a catch-all, each message decoded as
  the most specific packet it matches; the damaged ones hold values no
  packet matches, or are too short to read a key, so a less specific
  packet takes them where one matches (`binary-identify-sets` and
  `binary-identify-sets-damaged`). Telemetry encoding cases of the same
  layouts; the files already there are unchanged.
- Conformance: generated decoding cases of binary packets told apart by
  identify keys of every shape a binary family has: the `id`, a header
  field that is signed in each form (a sign-magnitude or ones' complement
  key of 0 matching its second zero too), of 9 to 15 bits at either end
  of two bytes, or in the other byte order from the family's, and integer
  and text metadata, past 2^53 as well; each key one value or a set,
  nested two deep and now and then beside a catch-all. A message may
  give an integer metadata value as decimal text, a value of the other
  type, which only `ne` holds (text for an integer key, digits past
  2^64 − 1 among it; an integer for a text one), or leave a metadata key
  out, so a less specific packet takes it and decodes it; the damaged ones
  hold values no packet matches (`binary-identify-keys` and
  `binary-identify-keys-damaged`). Telemetry encoding cases of the same
  layouts, refused (`missing_value`) where a packet's metadata key is a
  set; the files already there are unchanged.
- Conformance: generated decoding cases of binary packets told apart by
  a bytes identify key of 1, 2, 4, 12 or 16 bytes after the `id`, read in
  packet order whatever the family's byte order: one value, a list or
  every value but one, beside the `id` and now and then metadata keys,
  nested two deep and now and then beside a catch-all. A message holds
  bytes a set names or bytes none does; the damaged ones hold values no
  packet matches (`binary-bytes-keys` and `binary-bytes-keys-damaged`).
  Telemetry encoding cases of the same layouts, refused
  (`missing_value`) where a packet's metadata key is a set; the files
  already there are unchanged.
- Conformance: generated encoding and command decoding cases of command
  packets told apart by a key of 1, 2, 3, 4, 8 or 16 bytes, which a bytes
  constant holds in at least one packet and a bytes or string constant in
  each other: letters, fixed or filling a buffer a terminator would end,
  or one letter fewer and the terminator after them, the same key in a
  buffer that may be longer. Some constants at the top level and in
  records are bytes constants too. A payload whose key is a packet's with
  its last byte changed is no packet, and a constant that isn't a key
  holding other bytes is `wrong_constant` (`bytes-commands`); the files
  already there are unchanged.
- Conformance: generated decoding, telemetry encoding, encoding and
  command decoding cases of CRCs and sums wider than a byte stored in the
  other byte order than their family's, which they name, three times in
  four, beside checksums in the family's order, in little- and big-endian
  families alike, with damaged messages and garbled payloads whose
  checksum fails (`binary-checksum-orders`,
  `binary-checksum-orders-damaged` and `checksum-order-commands`); the
  files already there are unchanged.
- Conformance: generated decoding cases of JSON packets told apart by
  identify keys of every shape a JSON family has: pointers to a member,
  a member's member, an array's element (`/ids/1`, through an array or
  an object) and members whose names RFC 6901 escapes (`/a~1b`, `/~0k`),
  which compare exactly, so the text `"5"` isn't 5, and an integer or
  text metadata key beside them, which compares by value; each key one
  value or a set, sets naming integers and text alike, ranges out to
  −2^63 and 2^64 − 1, nested two deep and now and then beside a
  catch-all. A message may hold an integer in any of JSON's spellings,
  or nothing a key reads at its pointer (nothing at all, a container
  without the next token, `null`, a bool, a fraction, an array, an
  object or a number past 64 bits), so a less specific packet takes it
  and decodes it; now and then a packet has a field at a key's pointer;
  the damaged ones hold values no packet matches (`json-identify-keys`
  and `json-identify-keys-damaged`). Telemetry encoding cases of the same
  layouts: a key of one value is written at its pointer, a field at a
  key's pointer takes the value given, and a set at a pointer no field is
  at, or on metadata, is refused (`missing_value`); the files already
  there are unchanged.
- Conformance: generated decoding cases where the fields a condition, a
  count, a length or identification reads hold times, which they read
  raw while their samples and engineering values are instants: binary
  selectors, count fields, strings' length fields, a packet's length
  field and its `id`, and JSON selectors (`binary-time-references`,
  `binary-time-references-damaged`, `json-time-references` and
  `json-time-references-damaged`), and telemetry encoding cases of the
  same layouts; the files already there are unchanged. Hand-written
  cases of the same in decoding
  (`conformance/decoding/time_references.json`), and in telemetry
  encoding of a count field and a selector given instants, which they
  write as the nearest counts, and of an identify key given one
  (`conformance/encoding_telemetry/time_references.json`).
- Conformance: hand-written cases of piecewise conversions: raw values at
  each kind of end and in none (`conformance/decoding/piecewise.json`),
  commands through a piecewise inverse and back
  (`conformance/encoding/piecewise.json`,
  `conformance/decoding_commands/piecewise.json`), and telemetry through
  one (`conformance/encoding_telemetry/piecewise.json`).
- Conformance: hand-written cases of bits numbered from the least
  significant, in families of either byte order, and of aligns: presence
  bits, records and variants that each end on a byte, flags after
  big-endian fields, and a 64-bit value from the middle of a byte
  (`conformance/decoding/bit_order.json`), most of the same messages
  written (`conformance/encoding_telemetry/bit_order.json`), and a command with
  aligned records, written and read (`conformance/encoding/bit_order.json`,
  `conformance/decoding_commands/bit_order.json`).
- Conformance: hand-written cases of the gauss: fields in `mG` and `G`
  into params in `uT` and `mG` (`conformance/decoding/gauss.json`), and an
  argument in `uT` into a field in `mG` (`conformance/encoding/gauss.json`).
- Conformance: generated cases of layouts that number bits from either end
  of a byte, with aligns: decoding fields of every width that come and go
  by the bits of a presence field, in packets, structs and the records of
  arrays, whole messages and cut ones (`binary-bits` and
  `binary-bits-damaged`), telemetry encoding cases of the same layouts,
  and encoding and command decoding cases of constants, arguments, counts
  and the target anywhere their order lets them be (`bits-commands`); the
  files already there are unchanged.
- Conformance: generated cases of piecewise conversions: decoding fields,
  elements and composites' members through them, with raw values at the
  segments' ends and right beside them (`binary-pieced`,
  `binary-pieced-damaged`, `json-pieced` and `json-pieced-damaged`),
  telemetry encoding cases of the same layouts, and encoding and command
  decoding cases of arguments through piecewise conversions and inverses
  (`pieced-commands` and `json-pieced-commands`); the files already there
  are unchanged.
- Conformance: generated decoding cases of fields with an `invalid_when`
  on a flag before or after them, a selector or flag they share, or their
  own raw value, in packets, structs and the records of arrays, on a
  composite's members, and on count and length fields, which counts and
  lengths still read raw (`binary-marked`, `binary-marked-damaged`,
  `json-marked` and `json-marked-damaged`), and telemetry encoding cases
  of the same layouts. Where a field's `invalid_when` holds, a second
  case gives its param a value there, which is `invalid_raw`
  ([spec/conformance.md](spec/conformance.md) §6.2); the files already
  there are unchanged.
- Conformance: generated decoding cases of composites with an `invalid`,
  their members in fields, structs, arrays and records, holding one of
  its lists whole, nearly, or not (`binary-listed`,
  `binary-listed-damaged`, `json-listed` and `json-listed-damaged`), and
  telemetry encoding cases of the same layouts, a second case giving a
  composite a value that becomes one of its lists, which is `invalid_raw`
  ([spec/conformance.md](spec/conformance.md) §6.2); the files already
  there are unchanged.
- spec/encoding.md §7.4 says the instant a count inside a leap second
  decodes to may encode again to another count, or be `raw_range` where
  that count is past its field, which MDL already did.
- spec/api.md §3.1 listed an engineering value's forms without the
  instant a `time` conversion gives, which results already returned.
- spec/decoding.md §7.2 says a float compares with an integer sentinel's
  nearest binary64, so past 2^53 it may match one it can't hold, which
  MDL already did.

## [0.5.0] - 2026-12-04

An operator can add to a vendor's definitions without editing them: an
overlay gives what the vendor's files leave out, such as a field the
link fills in, a catalog mapping or a param's limits. A packet can hold
its own length in a field, which encoding writes and decoding checks. A
command packet can say how much harm its command can do and how a ground
tells it worked, and an encoded command returns both. Definitions can
name what the vendor calls each packet, command packet, struct type and
entry, and hold arrays of arrays, lists of lists, strings in buffers
with a size tag or a terminator, and entries after one that runs to the
end. The XTCE importer reads absolute time parameters as the event time,
significance and verifiers, alias namespaces chosen per input, and
arrays and strings it couldn't before. Rebuilding an XTCE import that
renames anything, or has significance or verifiers, gives its set a new
def_version once, and a JSON array element that names a `text` encoding
is now refused when building (Compatibility, below). It reads and writes
MDL IR 2.5 (and reads 2.0 to 2.4), store format 1 and result format 1,
so a store an earlier release built still opens, and a store that uses
what's new needs this release; morphc's JSON report is version 3. It
builds on Rust 1.88 or later.

### Definitions

- An XTCE input in a build file can name the alias namespaces its catalog
  names are read from, in order (`alias_namespaces = ["OPS", "MDL"]`):
  the first that holds an alias for a parameter, meta-command or argument
  names it, and a member's name adds its part to its parameter's. `MDL`
  alone is read by default, as before
  ([spec/build-files.md](spec/build-files.md), [spec/xtce.md](spec/xtce.md)
  §3). An item with two aliases in any namespace the import reads is
  refused (`xtce.invalid`), and a list that names no namespace, an empty
  one, one with whitespace at an end or one twice is refused by the build
  file (or `xtce.options` from the importer). The warning for aliases
  left out names the namespaces read ("the import reads only the MDL
  namespace"), and an `AliasSet` on anything else, a member or a type
  say, is left out because MDL reads aliases on parameters, meta-commands
  and arguments only.
- An XTCE `ArgumentRefEntry` may name an argument its meta-command
  inherits, as XTCE allows, with an `xtce.differs` warning, since Yamcs
  refuses such a document ([spec/xtce.md](spec/xtce.md) §6.1). One naming
  an argument of a meta-command built on its own is still
  `xtce.reference`, and an argument is in one entry across the command's
  containers. The warning for an argument no entry writes names the
  command that doesn't take it, since a command built on its meta-command
  may.
- MDL IR 2.5: a string's or bytes' buffer, `fixed` or one a length field
  gives (`field`), can start with a size tag (`leading_size_bits`, whole
  bytes, 8 to 64 bits) that gives its value's length, the rest being
  padding, and a `field` buffer can name a `terminator`, as a `fixed` one
  has since 2.0 ([spec/decoding.md](spec/decoding.md) §2.2). A tag wider
  than a byte reads in the value's `byte_order`, which a string or bytes
  field may name only then. A buffer holds a terminator or a tag, not
  both, and a tag fits its fixed buffer (`field_size`). A set that uses
  either states 2.5; every other artifact keeps its version and its
  digest.
- XTCE strings in a buffer are imported, which were unsupported: a
  `Fixed` size with a `LeadingSize`, and a `DynamicValue` size with a
  `LeadingSize` or a `TerminationChar`, read as Yamcs reads them, the
  import stating IR 2.5 ([spec/xtce.md](spec/xtce.md) §4, §6.2). A size
  tag inside a buffer is whole bytes. A string argument's buffer is
  written as Yamcs writes it; one whose size an `ArgumentAssignment`
  fixes is a fixed buffer. A `TerminationChar` beside a `LeadingSize`,
  which XTCE gives no meaning, is left out with a warning.
- MDL IR 2.5: an array's elements can be arrays
  (`element = { kind = "array", count = ..., element = ... }`), giving it
  more dimensions: its first index picks an inner array, the next an
  element of that one, the last varying fastest
  ([spec/decoding.md](spec/decoding.md) §5.2). In a binary payload each
  level has a count, `fixed` or from an earlier field of the entry's
  container, so the arrays of one level have one count, and only the
  entry's count may be `remaining`; a JSON array's arrays are each as
  long as the document makes them. The entry's `canonical` maps the
  scalars its innermost arrays hold, and a composite's member names one
  by an index for each level, each within a fixed count. Each level
  counts toward the nesting limit of 32, with struct types.
  `sample_interval_ms` on an array of arrays is refused
  (`sample_interval`), and so is one in a command packet
  (`command_shape`): a list argument has one dimension. A set that uses
  one states 2.5.
- XTCE arrays of several dimensions are imported, which were
  unsupported: a `DimensionList` of several `Dimension`s, the first
  outermost, as XTCE stores them and Yamcs reads them, and an array type
  whose elements are arrays, the import stating IR 2.5
  ([spec/xtce.md](spec/xtce.md) §4). An XTCE 1.1 array type takes its
  dimensions from its entry, as many as its `numberOfDimensions`. Such an
  array is no composite (`xtce.invalid`). Array arguments of several
  dimensions are below.
- MDL IR 2.5: a catalog list argument can be a list of lists, its
  `list` taking an `each` that bounds each of its lists, which may have
  an `each` of its own, as deep as 32 levels
  ([spec/encoding.md](spec/encoding.md) §2.5). A command packet's array
  of arrays encodes one, a level of lists for each level of arrays
  (`canonical_type` when they disagree), its innermost elements scalars
  or records whose fields take such lists. Each level's `each` fits that
  level's count as a list fits an array's (`value_range`), and below the
  first level a count field's lists hold a value at least, since an
  array of none there takes no bits (§3.6). Defaults are lists of lists,
  and those that go together have one shape. A catalog with `each`
  states 2.5, its first feature past 2.0. Lists nest at most 32 levels
  (`nesting_depth`), so a command's array of arrays has at most 32.
- XTCE array arguments of several dimensions, or of an array type, are
  imported as lists of lists, the first dimension outermost
  ([spec/xtce.md](spec/xtce.md) §6.1), with `xtce.differs` for one of
  several dimensions, which Yamcs refuses to send, and for a dimension
  below the first whose size argument can be 0, which MDL sends with a
  value at least. An initial value is JSON arrays nested as deep; one
  for an array of an array type, whose rows Yamcs reads as text, is
  unsupported.
- A command packet's string constant that runs to the end (`remaining`),
  at a static byte-aligned position, is one of its keys, matching a
  payload whose every byte from there to its end is the constant's
  ([spec/encoding.md](spec/encoding.md) §7.2). Packets that differ only
  in a trailing name, as writes to named variables do, are told apart
  without metadata: `rate` from `rate_limit`, a prefix matching nothing,
  and `""` a payload that ends there. Such a key and a fixed-length one
  at the same position are different keys. It adds no IR key
  (Compatibility, below).
- MDL IR 2.5: entries can follow one that runs to the end of a packet (a
  `remaining` string or bytes, or an array of a `remaining` count), in
  telemetry and commands. They sit at the packet's end and it stops where
  they start ([spec/decoding.md](spec/decoding.md) §5.2), so a packet
  can end in a checksum after a name, as writes to named variables often
  do. Each has one size (a field with `size_bits` or a `fixed` length,
  padding, an array of a fixed count, a struct of a type with one size,
  or a checksum) and no `when` or `offset_bits`, together they take whole
  bytes, and the entry that runs to the end then has no `when`
  (`reads_to_end`, `alignment`). A string key that runs to the end is
  compared up to them (§7.2 of [spec/encoding.md](spec/encoding.md)). A
  set with them states 2.5, at the first of them.
- MDL IR 2.5: a packet, command packet, struct type or named entry can
  say what the vendor's own documents call it (`vendor_name`), where that
  isn't its name, for people to recognize: `describe` and `morphc
  inspect` show it, and decoding and encoding never read it. It's one
  line of text, never empty (`empty`), with no character that doesn't
  show as itself (a control character, a line separator, a zero-width
  character, a direction mark) and no whitespace at its ends
  (`invalid_name`), and not the name itself
  (`explicit_default`), and two things may share one. A set with one
  states 2.5.
- The XTCE importer keeps the document's name as `vendor_name` wherever
  it renames: to fit MDL's names, to tell shared names apart
  (`/Sat/EPS/Status` and `/Sat/ADCS/Status` both keep `Status`), and under
  qualified naming ([spec/xtce.md](spec/xtce.md) §3).
- A JSON array's element that names a `text` encoding is refused when
  building (`wrong_encoding`), as a JSON field that names one has been: a
  JSON string is already text. Earlier releases accepted it and ignored
  it, so the two spellings meant the same element and gave it two
  digests. Delete the line and rebuild: `morphc build` points at each
  one.
- MDL IR 2.5: a packet can hold its own length in a field, `length = {
  kind = "field", field = "PacketLength", add = 7 }`: `raw * multiply +
  add` bytes, as a count from a field is, so a space packet's, which
  holds its length less 7, reads as written
  ([spec/decoding.md](spec/decoding.md) §5.1). The field is a top-level
  `uint` with no condition at a static position; it's no identify key,
  clock or GPS week field, gives no entry its count or length, and no
  condition, locator or CUC time code reads it (`reference_type`); and
  its largest length is at most 2^64 - 1 (`field_size`). Command packets
  take a `length` too, of any kind (§3.5 of
  [spec/encoding.md](spec/encoding.md)), whose field takes no argument,
  constant, link value or target (`command_shape`). A set with a length
  field, or with a command packet's length, states 2.5.
- Overlays: what an operator knows that a vendor's definitions leave out,
  added without editing them ([spec/frontends.md](spec/frontends.md) §8).
  An overlay names a catalog param or command, family, set, struct type,
  packet, command packet or entry the definitions have, by name, and
  gives a param's limits, description or deprecation note, a command's
  description, a family's link names, a set's time, a packet's or command
  packet's length, a packet's time field, a field's or array's catalog
  param, or a command field's link value. It's laid on the merged
  definitions before validation (`mdl::source::apply_overlays`), and the
  result is an ordinary bundle.
  An overlay adds and never replaces: naming what the definitions don't
  have is `overlay_target`, and giving a value they hold another of is
  `overlay_conflict`, naming both, so an overlay gone stale fails the
  build. The one replacement is a command field's fixed value, a vendor's
  placeholder for what the link fills in or for the packet's length,
  which a link value, or the length a command packet's length field
  holds, takes the place of where the overlay restates it (`{ name =
  "Count", value = 0, link = "sequence_count" }`, `{ name =
  "PacketLength", value = 0 }`), so naming the wrong field fails too. An
  overlay is read as a bundle is, up to its keys. In TOML, each overlay
  is a file of its own (`mdl_toml::read_overlay`,
  [spec/toml.md](spec/toml.md) §4).
- XTCE absolute time parameters are imported, which were unsupported
  ([spec/xtce.md](spec/xtce.md) §4.2). One is the set's event time: the
  one the packets hold in a field, or of several, the one an XTCE
  input's `time_parameter` names
  (`time_parameter = "/Sat/Header/PacketTime"`,
  [spec/build-files.md](spec/build-files.md); `xtce.options` if it names
  none they hold, or none of several). A CCSDS unsegmented time code (an
  unsigned big-endian integer of 1 to 4 bytes of seconds and 1 to 3 of
  binary fraction, scaled by 2^-8 per fraction byte) at one position in
  every packet is a `cuc` time, its bits padding where they are, which
  the time code reads; a count of seconds, milliseconds, microseconds or
  nanoseconds is an `elapsed` time, read from each packet's field
  (`time_field`). XTCE doesn't say which time scale a count runs on, so
  its epochs are read as Yamcs reads them: `TAI` from 1958 and `GPS`
  from 1980 counting every second, `J2000` on TT, `UNIX` as Unix time,
  and a date or dateTime as a UTC instant counted on every second, TAI
  and UTC as one before 1972; a nonzero `offset` moves the epoch on, and
  `POSIX`, no XTCE epoch, is `xtce.invalid`. Its fields hold its raw
  count and map to no param. The other absolute time parameters, and one
  no time source can read (an `OffsetFrom`, no `ReferenceTime`, a
  calibrator, minutes or longer, another scale, a time code not at one
  position in every packet, or one a packet is told apart by or
  something else reads), are fields of their raw count with an
  `xtce.differs` warning, as Yamcs reads them as instants. A time
  written as text or in a `BinaryDataEncoding`, and absolute time
  arguments, are still unsupported.
- MDL IR 2.5: a command packet can say how much harm its command can do
  and how a ground tells it worked ([spec/encoding.md](spec/encoding.md)
  §10). `significance = { level, reason }` takes one of six ordered
  levels, `none`, `watch`, `warning`, `distress`, `critical` and
  `severe`. `verifiers` is a list, each with a `stage` (from
  `transferred_to_range` to `complete`, and `failed`), an optional
  `name` and `description`, a condition on decoded telemetry (a
  canonical param compared with a value, `all` and `any` of those, a
  telemetry packet of the set arriving, or a numeric param changing by
  an amount) and a check window in milliseconds from the command's
  release or the last verifier to pass. Validation checks the params are
  the catalog's, the values their types, the packets the set's and the
  windows in order (`verifier_condition`, `check_window`, and the codes
  for unknown names, states and empty text). Neither changes a byte that
  encodes or decodes; MDL carries them, and a ground evaluates
  verifiers, on the latest values of the asset's telemetry by its own
  clock, as the specification pins.
- An overlay can give a command packet's `significance`, and add
  verifiers it doesn't hold after its own
  ([spec/frontends.md](spec/frontends.md) §8).
- XTCE: a meta-command's `DefaultSignificance` and `VerifierSet` are
  imported, which were left out ([spec/xtce.md](spec/xtce.md) §6.4).
  Consequence levels are read as Yamcs reads them, XTCE 1.2's and 1.3's
  `normal`, `user1`, `user2`, `vital`, `critical` and `forbidden` as
  `none` to `severe`, and 1.1's as they are. A meta-command takes its
  base's significance unless it gives one, and its base's verifiers,
  root first, its own of a stage XTCE gives once replacing the one it
  inherits even where MDL leaves it out. Comparisons, comparison lists
  and boolean expressions are read in the catalog param's type, a 32-bit
  float's as the 32-bit float nearest, as decoding gives it; an empty
  list is `xtce.invalid`; a `ContainerRef` is a packet arriving and a
  `ParameterValueChange` a change; `CheckWindow` durations are worked
  out exactly. A verifier MDL can't hold (an algorithm, two parameters
  compared, a raw value a calibrator changes, argument restrictions, a
  value in another unit than a referred catalog's) is left out with an
  `xtce.ignored` warning, as are `spaceSystemAtRisk`,
  `ContextSignificanceList` and `ReturnParmRef`. An `xs:duration`
  anywhere in an import is now read exactly from its decimal text, and
  one whose seconds are written `1.` or `.5`, as XML Schema 1.1 allows,
  or that gives 0 years or months, is read.

### Decoding and encoding

- Decoding reads a buffer's value after its size tag, or up to its
  terminator, and the entry takes the whole buffer; a buffer shorter than
  its tag, or a tag that counts past its buffer, is `bad_length`
  ([spec/decoding.md](spec/decoding.md) §2.2). Encoding writes a fixed
  buffer's tag, the value and zeros to its end, and a buffer a length
  field gives as the value and one terminator, or a tag and the value,
  the length field holding the whole buffer
  ([spec/encoding.md](spec/encoding.md) §3.4, §3.5); telemetry encodes
  them the same way.
- Decoding reads an array of arrays row after row: a record holds lists of
  lists, a value's path has an index for each level (`grid[1][2]`), and a
  sample's index is its position in its innermost array, so the result
  format is unchanged ([spec/decoding.md](spec/decoding.md) §7.3). A
  binary row of no elements, from a count field of 0 while the arrays
  holding it have some, takes no bits and is `empty_element` (§5.5), or
  `past_end` when the packet ends first. Telemetry encoding takes a
  param's values row after row, and lists of lists as raw values; a count
  a field holds is worked out from the values when every other count is
  known (whole rows, `bad_count` otherwise), and a JSON array of arrays
  takes raw lists, since a param's values don't say where a row ends
  (`missing_value`) ([spec/encoding.md](spec/encoding.md) §9.2).
- Encoding a command takes a list of lists for an array of arrays and
  writes it row after row: each list is checked against its level's
  bounds (`list_length`, naming each index from the outermost:
  `value 1: value 0:`), a value where a list is due is `wrong_type`, a
  count field holds the length its level's lists share (`bad_count` when
  they differ) or raw value 0 when no list is at its level, and the
  lists that fill one array's records have one shape (`bad_count`)
  ([spec/encoding.md](spec/encoding.md) §2.5, §3.6). Decoding a command
  gives lists of lists back, checked the same way, and they encode to the
  same payload, but for a count field whose level holds no lists, which
  may hold any raw value and encodes again as 0 (§7.4).
- Decoding a command compares a string that runs to the end with the
  rest of the payload: a payload whose ending is no packet's is
  `no_packet` ([spec/encoding.md](spec/encoding.md) §7.2).
- Decoding reads what runs to the end up to the entries after it, as if
  the packet ended there, and them from where it stops: a value or
  element that would cross that point, or a packet too short for them
  after its start, is `past_end` ([spec/decoding.md](spec/decoding.md)
  §5.2). A checksum among them has a static position counted back from
  the end and, in a packet long enough for its entries at their
  smallest, is verified before any entry is read, after those at static
  positions, so damage it covers is `bad_checksum` (§5.6).
  Encoding writes them after what runs to the end, and telemetry encoding
  refuses what runs to the end ending anywhere but where they start
  (`bad_length`, [spec/encoding.md](spec/encoding.md) §9.5).
- A list's value outside the range a set's packet narrows its argument
  to says the range is the set's, as a single value does: `value 1: 50 is
  outside its range, 0 to 10 in set lab_v1 (0 to 100 in the catalog)`.
- Decoding a JSON command calls a null where a list's value goes null
  (`null isn't a raw value this argument's type takes`), where it said "a
  composite value".
- Decoding reads a length field before anything else: a payload that
  ends before it is `past_end`, and a length below 0 `bad_length`, both
  naming the field. The length then serves as an exact one: a shorter
  payload is `too_short`, a longer one is accepted and only the length's
  bytes are the packet, and what runs to the end runs to the packet's
  end ([spec/decoding.md](spec/decoding.md) §5.1). A key without a static
  position is read within that length (§4), and a command's string key
  that runs to the end ends there ([spec/encoding.md](spec/encoding.md)
  §7.2). Decoding a command reads a command packet's length as a
  telemetry packet's.
- Encoding writes a length field once the packet is laid out, before the
  checksums, which cover it: `(n - add) / multiply` for a payload of `n`
  bytes, a whole number of at least 0 that the field holds (`bad_length`,
  naming the field). A command packet's `exact` or `at_least` length
  extends its payload, which what runs to the end must then fill
  (`bad_length`). Telemetry encoding refuses a value given for a length
  field that isn't the length (`wrong_constant`).

### Compatibility

- A catalog with a list of lists states IR 2.5, which 0.4.0 doesn't read
  (`unsupported_version`), so a store with one needs this release.
- A set whose command packets are told apart only by a string that runs
  to the end states only the version its other features need (2.0 when
  none), since the key adds nothing to the IR. So 0.4.0 and earlier
  releases read its store and refuse it on open (`invalid_build`, with
  `ambiguous_identify`, or `unsupported_version` where its other
  features are newer than the release), never misreading it: upgrade the
  services that read a store before building one that relies on it. In a set 0.4.0
  builds, a payload whose ending differs from its packet's constant gives
  `no_packet`, where it gave `wrong_constant`.
- A set with entries after one that runs to the end states IR 2.5,
  which 0.4.0 doesn't read (`unsupported_version`), and 0.4.0 refused
  such a definition when building (`reads_to_end`). Definitions that
  0.4.0 builds are unchanged.
- An XTCE import that renames anything now states IR 2.5, for the
  vendor's names it keeps, so rebuilding one with this release gives its
  set a new `def_version` once, and 0.4.0 doesn't read it
  (`unsupported_version`). An import that renames nothing is unchanged.
- The JSON element rule above is the third a build refuses before 1.0
  while a store an earlier release built with it still opens
  ([spec/compatibility.md](spec/compatibility.md) §7). The runtime reads
  such a store as the element without its `text`.
- Overlays add no IR key: an overlaid set is the one its keys written
  into the definitions would give, with the same digest and version.
- A set with a length field, or a command packet's length, states IR
  2.5, which 0.4.0 doesn't read (`unsupported_version`). Definitions
  0.4.0 builds are unchanged.
- A set with a command packet's significance or verifiers states IR 2.5,
  which 0.4.0 doesn't read (`unsupported_version`), and an XTCE import
  with either states it too, so rebuilding one gives its set a new
  `def_version` once. An encoded command has two new keys,
  `significance` and `verifiers`, so the result format stays 1; a reader
  that refuses unknown keys needs to take them, and the conformance
  encoding cases list them.

### Tools and the runtime API

- `morphc inspect` shows what a buffer holds besides its value:
  `string(16, size uint16)`, `string(n, ..0x00)`.
- Conformance: generated decoding, telemetry encoding, encoding and
  command decoding cases of buffers that hold size tags and terminators
  (`binary-buffers`, `binary-buffers-damaged` and `buffer-commands` in
  each suite's `oracle/`); the files already there are unchanged.
- `morphc inspect` shows each count of an array of arrays, its own
  first: `uint16 x 4 x cols`, or `uint8[][]` in a JSON payload.
- Conformance: generated decoding and telemetry encoding cases of arrays
  of arrays (`binary-grids`, `binary-grids-damaged` and `json-grids`);
  the files already there are unchanged.
- `morphc encode` takes a list of lists as a JSON array of arrays
  (`--arg cells=[[1,2],[3,4]]`), and `morphc inspect` shows its bounds,
  `list of ..3 lists of 1..3`, and the array that encodes it,
  `cells in cells[][]`.
- Elixir: `MDL.encode/3` takes a list of lists as nested lists, each a
  proper list, at most 32 deep (`ArgumentError` past them), and decoded
  commands give them back.
- Conformance: generated encoding and command decoding cases of commands
  whose arrays hold arrays (`grid-commands` and `json-grid-commands`); the
  files already there are unchanged, and a request's `list` value may
  hold lists ([spec/conformance.md](spec/conformance.md) §3).
- Conformance: generated encoding and command decoding cases of commands
  told apart only by a name that runs to the end (`tail-commands`); the
  files already there are unchanged.
- Conformance: generated decoding, telemetry encoding, encoding and
  command decoding cases with entries after what runs to the end
  (`binary-trailing`, `binary-trailing-damaged` and `trailing-commands`),
  and encoding and command decoding cases of commands told apart by a
  name before the checksum that ends them (`tail-checksum-commands`); the
  files already there are unchanged.
- `morphc inspect` shows what the vendor calls a packet, command packet,
  struct type or entry: `packet EPS_HK; vendor name HK`, and `vendor name
  Status` in an entry's notes.
- A build file's input with `overlay = true` is an overlay: its TOML
  files are laid on the definitions the other inputs read, in order, once
  they merge, and its problems are reported with theirs
  ([spec/build-files.md](spec/build-files.md) §4). An overlay imports
  nothing and owns no names, so it takes no import options or `catalog`,
  and a file read both as definitions and as an overlay is refused.
- `morphc` names a build file's input `.` as `.` when it runs in the
  build file's directory; its messages left the name empty.
- `morphc inspect` shows a length a field holds, `length PacketLength + 7
  bytes`, and a command packet's length, and notes the field as `length
  of the packet`.
- Conformance: generated decoding, telemetry encoding, encoding and
  command decoding cases of packets that hold their length in a field,
  and of command packets with each kind of length (`binary-length`,
  `binary-length-damaged`, `length-commands` and
  `tail-length-commands`); the files already there are unchanged.
- `mdl::layout::static_offsets` gives the static position of each entry
  of a set's container before the set is validated, and
  `mdl::time::Timestamp::label_on` an instant's label on a time scale,
  for importers that place time codes and write epochs.
  `mdl_xtce::Options::time_parameter` is the build file's
  `time_parameter`.
- An encoded command gives its packet's `significance` and `verifiers`
  as the IR writes them, absent and empty when it has none
  ([spec/api.md](spec/api.md) §3.2): `EncodedCommand::significance` and
  `verifiers`, and `MDL.Encoded`'s `:significance` and `:verifiers` in
  Elixir. `morphc inspect` shows a command packet's significance in its
  header and its verifiers after its entries, and `morphc encode` prints
  them after the payload. `SignificanceLevel`, `VerifierStage`,
  `WindowStart` and `CompareOp` have `as_str`, their IR spellings.
- Conformance: every encoding case's result lists `significance` and
  `verifiers`, and `significance.json` has a packet with both. The
  testkit's `layout::with_significance_and_verifiers` gives a bundle's
  command packets both, which a property test shows change no request's
  payload, refusal or decoded command.

## [0.4.0] - 2026-11-29

For simulators and test rigs, telemetry encodes: values for one of a
set's packets become the payload an asset sends, and its clocks read the
event time. A command can carry values the link fills in when it sends
it, such as a sequence count, and a NaN in a 32-bit float field keeps
its bits. The Elixir package can download its native library from a
mirror of the releases. It reads and writes MDL IR 2.4 (and reads 2.0 to
2.3), store format 1 and result format 1, so a store an earlier release
built still opens, and a store that uses a telemetry inverse or link
values needs this release; morphc's JSON report is version 3. It builds
on Rust 1.88 or later.

### Definitions

- MDL IR 2.4: a telemetry field or scalar array element that maps a param
  through a conversion that doesn't invert exactly (a polynomial, a
  spline, a step table, a table whose values rise and fall) may have an
  `inverse`, engineering value to raw, as a command packet's field has
  since IR 2.0, for encoding telemetry
  ([spec/frontends.md](spec/frontends.md) §7). One on any other telemetry
  entry is refused. A set that uses one states 2.4; every other artifact
  keeps its version and its digest.
- MDL IR 2.4: fields the link fills when it sends a command. A family
  lists the values its link supplies (`link = ["seq"]`), and a command
  packet's field holds one by name (`link = "seq"`), as its raw value:
  a sequence count, say ([spec/encoding.md](spec/encoding.md) §3.7). A
  link field is at the top of its packet, unconverted, and holds a value
  its family declares, once per packet; a name the family doesn't declare
  is a build error (`unknown_link`). A family that declares link values,
  and a set with a link field, state 2.4.

### Decoding and encoding

- Telemetry encodes: values for one of a set's packets become the payload,
  and the metadata a link frames it with, that decoding reads back as
  those values, sent by a given native id: what a simulated asset does to
  send telemetry ([spec/encoding.md](spec/encoding.md) §9).
  - Params' values go through their fields' inverse conversions, units,
    states and composites, a param the message holds several times taking
    its values in record order; raw values give entries as decoding's
    record holds them, and an entry without a value is refused
    (`missing_value`).
  - The family's locators, the packet's identify keys, counts, lengths and
    checksums come from the definitions, and a value given for one of
    them must agree (`wrong_constant`).
  - The payload is decoded before it's returned, and refused if decoding
    gives anything else, such as another packet whose identify keys its
    values match too (`decodes_otherwise`).
  - The packet's clocks read the event time, and for time since boot the
    asset's boot instant, given as instants (§9.4): CUC time codes,
    elapsed counts on any scale with its leap seconds, GPS weeks (of
    fewer bits too) and times of week, ISO 8601 text, and a boot set's
    uptime and correlation clocks. A clock holds its latest reading at or
    before the event time, and the result gives the event time and boot
    instant decoding reads back. A packet with no clock takes the instants
    and has ground time only.
  - New codes: `unknown_packet`, `native_id`, `unknown_param`,
    `absent_entry`, `unknown_entry`, `duplicate_value`, `no_inverse`,
    `invalid_raw` and `decodes_otherwise`; `invalid_time` names a clock
    whose value decoding can't read as a time.
- A command request gives its link values by name, and each link field
  is written with them, before lengths, counts and checksums, so a
  checksum after it covers it. A name the family doesn't declare is refused
  (`unknown_link`), and so is a value the packet needs and the request
  leaves out (`missing_link`); a declared value the packet doesn't write
  is ignored. Decoding a command never identifies a packet by a link
  field: it reads the value into the record and gives the link values by
  name, so the decoded request carries them and encodes to the bytes
  sent wherever its arguments do. In Rust,
  `CommandRequest::with_link` and `DecodedCommand::link`.
- A NaN in a 32-bit float field keeps its sign, payload and whether it
  signals: decoding reads it as the binary64 with its fraction bits at the
  top ([spec/decoding.md](spec/decoding.md) §2.1), and encoding writes
  those bits back ([spec/encoding.md](spec/encoding.md) §4). 0.3.0 read
  such a NaN through a float conversion, which quiets a signaling one. A
  NaN given without bits (`{"non_finite": "NaN"}`, Elixir's `:nan`) is
  the positive quiet NaN, 0x7FF8000000000000, 0x7FC00000 in a 32-bit
  field ([spec/api.md](spec/api.md) §1).
- A raw value, for encoding telemetry and for a link value, is of the
  kind its field's type takes ([spec/encoding.md](spec/encoding.md)
  §9.2): an integer field takes an integer; a float field a float, or an
  integer a double holds exactly; a bool, string or bytes field its own
  kind. So a float with no fraction is refused for an integer field
  (`wrong_type`), and so is 2^53 + 1 for a float field.

### Compatibility

- A set that uses a telemetry inverse states IR 2.4, which 0.3.0 doesn't
  read (`unsupported_version`), so a store with one needs this release.
  The result format is still 1: encoding telemetry is a new operation.
- A family that declares link values states IR 2.4 too. A set pins its
  family's digest, so declaring them gives every set of the family a new
  `def_version`, as any change to a family does.

### Tools and the runtime API

- The runtime API gains `encode_telemetry` ([spec/api.md](spec/api.md)
  §2.9) and its result, an encoded telemetry packet (§3.6). In Rust,
  `FamilySets::encode_telemetry` and `Runtime::encode_telemetry`. In
  Elixir, `MDL.encode_telemetry/3` takes a map of the set, packet and
  native id, params' values (a value, or a list for a param the packet
  holds several times), raw values (bytes as `{:bytes, binary}`, lists
  and maps by entry name), and the instants `:at` and `:booted`, and gives
  an `%MDL.EncodedTelemetry{}`, whose event time for a packet with no
  clock is `{:ground, nil}`. `MDL.instant/2` takes that too.
- In Elixir, an improper list (`[1 | 2]`) given to `MDL.encode/3` as a
  list argument, to `MDL.decode_many/3` as its messages, or to
  `MDL.open_bytes/3` as its artifacts, raises `ArgumentError`, as an
  argument of the wrong shape does; 0.3.0's native library panicked on
  it, which Rustler raised as `:nif_panicked`.
- The Elixir package can download its native library from a mirror of
  the releases: `config :mdl, native_url:` a URL, or `{url, headers}` for
  a server that wants a token, or `MDL_NATIVE_URL`, a URL that replaces
  the config's when set. `{version}` in the URL is the package's version.
  A header's value may be `{:env, "NAME"}`, read from that variable when
  the archive is downloaded, so the app's config, and a release's
  `sys.config`, holds only the name; neither MDL nor rustler_precompiled
  writes a header's value anywhere. The archive is still used only if its
  SHA-256 is one the package lists. The location is read when `mdl`
  compiles: after changing it, `mix deps.compile mdl --force`. A test
  downloads from a local server as a Hex install would, checks that
  neither the build nor a release holds the token, and refuses an archive
  whose checksum differs.
- Telemetry encoding cases, in `conformance/encoding_telemetry/`:
  requests, each value tagged with its kind, and the packet or error the
  spec gives, worked out by hand, for binary and JSON payloads,
  conversions, composites, checksums, every time source and every error
  code; and 279 more, in `conformance/encoding_telemetry/oracle/`,
  generated by the testkit's oracle from the decoding cases' undamaged
  layouts, each message's record with the packet the oracle works out
  encoding it gives: written over zeros, a JSON document in canonical
  form ([spec/conformance.md](spec/conformance.md) §6). A binding must
  pass them too; the runtime and the Elixir binding run them in their
  tests.
- `morphc encode --packet NAME` encodes a telemetry packet, from `--value
  PARAM=VALUE`, `--raw ENTRY=VALUE`, the sender `--from ID`, and the event
  time and boot instant `--at` and `--booted`, and prints its payload,
  metadata, `def_version` and event time. Its JSON report gives it under
  `telemetry` and stays version 3. A float's raw value may be `nan`,
  which is the quiet NaN; `-nan` and `+nan` are refused, as a NaN given
  as text has no sign.
- Floats in binary fields, in `conformance/encoding_telemetry/floats.json`:
  a NaN without bits in a 32-bit and a 64-bit field, the infinities, and
  rounding to the nearest binary32, ties to even.
- Link values through the runtime API ([spec/api.md](spec/api.md) §2.4,
  §3.5): encode takes them, raw values by name, and a decoded command
  gives `link`, the value each link field holds by its name, an empty
  object for a packet with none. A new key, so the result format stays 1;
  a consumer that compares decoded commands whole sees it. describe gives
  them as the IR has them: a family's `link` and each field's.
  - In Elixir, `MDL.encode/3` takes `:link`, a map of names to raw values,
    and `%MDL.DecodedCommand{}` has `:link`.
  - `morphc encode --link NAME=VALUE` gives one, read as the field that
    holds it reads text; `decode --command` shows each as `link seq = 5`;
    `inspect` lists a family's link values and shows `link seq` as a link
    field's source.
- Link value cases, in `conformance/encoding/link.json` and
  `conformance/decoding_commands/link.json`. A request in an encoding case
  may give `link` ([spec/conformance.md](spec/conformance.md) §3), and
  every decoded command in the command decoding cases has its `link`.
- Generated link value cases: 150 encoding cases and 136 command decoding
  cases in the `link-commands` and `json-link-commands` files of
  `conformance/encoding/oracle/` and `conformance/decoding_commands/oracle/`.
  The testkit's oracle works them out from layouts whose families declare
  link values and whose packets hold them in fields of every type and
  size, with requests that give them, refused ones (each link code, and a
  link value's name ordered against the set, the command, the arguments
  and the fields), and damaged payloads. A request whose link value is a
  NaN other than the positive quiet one, which no case's JSON spells, has
  a command decoding case only ([spec/conformance.md](spec/conformance.md)
  §3.2, §4). The generated files from before are unchanged.

## [0.3.0] - 2026-11-22

For the Elixir binding's users, command payloads decode through the
runtime API, and boot time turns into instants. Conformance suites give
any binding the spec's results to check itself against, and XTCE imports
gain 1.3, container checks and sizes, and composites. It reads and
writes MDL IR 2.3 (and reads 2.0 to 2.2), store format 1 and result
format 1, so a store an earlier release built still opens; morphc's JSON
report is version 3. It builds on Rust 1.88 or later.

### Definitions

- An XTCE aggregate or array parameter can be a composite, one vector
  sample rather than one sample per member or element
  ([spec/xtce.md](spec/xtce.md) §4.1). Ancillary data in the MDL
  namespace says so, which Yamcs leaves out:
  - `MDL.frame`, on the parameter or its type, makes three numeric
    members a vec3 and four a quat in that frame, an array's with a
    fixed count;
  - `MDL.members` names the members in MDL's order, for a quaternion sent
    scalar last: an aggregate's by name, an array's by the indices XTCE
    numbers its elements with.

  An import that owns its catalog defines the vec3 or quat param, in the
  composite's frame and its members' unit; a GEODETIC composite, or one
  whose members are in different units, needs a referring import whose
  catalog defines it. A marked parameter in a repeated entry, an
  embedded container or an array's elements is unsupported. Unmarked
  aggregates and arrays import as before.

- XTCE 1.3 documents (`http://www.omg.org/spec/XTCE/20250214`) are read,
  and the spellings of its namespace documents written for Yamcs use,
  with a warning, as for 1.2's. What 1.3 changes that MDL reads:
  - its time units: `milliseconds`, `microseconds`, `nanoseconds`,
    `picoseconds`, `minutes` and `hours` are MDL's `ms`, `us`, `ns`, `ps`,
    `min` and `h`, in any XTCE version; a `units` that's no XTCE time unit
    is now an error, where it was a warning;
  - an alarm marked `disabled` gives no limits;
  - an aggregate argument type's `initialValue`, a JSON object of its
    members, gives each member it names a default beneath the member's
    own initial value; before 1.3 it's still left out, as Yamcs reads
    those documents;
  - a SpaceSystem's `systemType` and `assetType` are left out, with a
    warning;
  - a binary parameter type's context alarms, which 1.3 renames
    `ContextAlarmList`, are left out with a warning under either name, as
    all alarms but a number type's limits are; XTCE 1.0 to 1.2's
    `BinaryContextAlarmList` was refused.
- A reference to an array's element (`Cells[2]`), or into an argument's
  members or elements, which XTCE 1.3 allows, is reported as unsupported
  (`xtce.unsupported`) rather than as naming nothing.
- An XTCE container's `BinaryEncoding`, which was refused, is read:
  - its `SizeInBits` pads the container's entries to that many bits,
    counted from the start of the packet as entry locations are (an
    embedded container's from its own start), in telemetry and command
    containers and in any XTCE version. Yamcs reads a size only for an
    embedded container, so padding any other is an `xtce.differs`
    warning;
  - XTCE 1.3's checks over a packet's bytes (`ErrorDetectCorrect`) that
    name the parameter holding their value (`parameterRef`) make it a
    checksum entry, which decoding verifies and encoding works out: a CRC
    of 8 to 64 bits, `sum8`, or XOR, covering the bytes from
    `bitsFromReference` up to the value. The parameter gives no sample and
    leaves the catalog unless another packet's field maps it. A check
    naming no parameter, as before 1.3 none can, is left out with a
    warning, as it is from a packet that doesn't hold the parameter;
    parity, `sum16` to `sum32` (XTCE doesn't say what they add), the other
    checksums XTCE names, and a check followed in bits by anything but
    another check are unsupported.
- A command packet that gives its own limits (IR 2.2, 2.3) for an
  argument named `kind` was refused when read, from JSON or TOML: the
  reader took the argument's name for a tagged object's `kind`. It reads
  now, and a store holding one opens.
- A checksum covers at least one byte in every message: its `from_bits`
  (0 when not given) is below the earliest bit the entries before it let
  it start at. 0.2.0 refused one only when its own `offset_bits` came
  before `from_bits`. A build now refuses (`checksum`) any other that can
  start at or before `from_bits`, in any frontend: in a message where it
  started at `from_bits` it covered no bytes, and in one where it started
  before, decoding and encoding gave `invalid_layout`.

### Decoding and encoding

- Opened without bindings, a family with several sets and no version
  locator refused every message as `missing_set` before reading it. Its
  messages now route as any other's, in the order `decoding.md` §3.3
  gives: a payload that isn't valid JSON is `invalid_json` and an alias
  that can't be read is `unreadable_locator`, and the rest are still
  `missing_set`. Looking up such a family's binding or asset without
  bindings is still `missing_set`.
- The specification now gives the order of a command payload's checks,
  as MDL has always run them, so the first failure is the same error in
  every implementation: the set, the payload's encoding, identification,
  every entry read, then the constants in entry order, then the arguments
  in the catalog's order, wherever the packet writes them
  ([spec/encoding.md](spec/encoding.md) §7.5).
- A native id is never empty, as a bindings file already required, and
  empty text names no asset ([spec/api.md](spec/api.md) §1):
  - an alias that reads it, at a `metadata` name or a `path` pointer, is
    `unreadable_locator`, where without bindings it stood for an asset of
    its own and with them was `unknown_asset`;
  - a command given it as its target is `missing_target`, where a string
    target field wrote empty text and an integer one gave `target_type`;
  - `binding` and `asset` find no asset for it, with bindings or
    without, where without bindings they gave a stand-in.

  A decoded command still reports a target field's empty text as the
  payload holds it.

### Compatibility

- The checksum rule above is the second a build refuses before 1.0 while
  a store an earlier release built with it still opens. The store reads
  as it did: in a message where such a checksum covers no bytes, it's
  compared with what its algorithm gives for none, and where it starts
  before `from_bits`, the message is `invalid_layout`. Such a rule now
  covers a definition that can fail to do what it's for in a message it
  allows, as well as a second spelling of one meaning
  ([spec/compatibility.md](spec/compatibility.md) §7). Rebuilding a set
  with one fails at the checksum, located in its source file: give it a
  `from_bits` before its earliest start, or put an entry before it.
- A new key in a morphc JSON report keeps the report's version, as a new
  key keeps the result format's
  ([spec/compatibility.md](spec/compatibility.md) §4).
- The empty native id rule above refuses at runtime what 0.2.0 accepted:
  a command to an empty target, which encoded, and, without bindings, a
  message whose alias reads empty text, which decoded as a stand-in, and
  `binding` and `asset` for empty text, which gave a stand-in and now
  give none. With bindings such a message was already refused, as
  `unknown_asset`, and its code is now `unreadable_locator`.

### Tools and the runtime API

- Decoding cases, in `conformance/decoding/`: language-neutral JSON files
  of definitions, bindings, messages and the results the spec gives for
  them, each worked out by hand and citing the sections it follows, for
  values, layouts, checksums, routing, bindings, JSON payloads,
  conversions and qualities, composites and event time, with the warnings
  opening with the bindings gives; and 377 more, in
  `conformance/decoding/oracle/`, generated from random binary and JSON
  layouts by the testkit's oracle, damaged messages among them and
  layouts with boot time whose correlation packets teach a boot instant
  or nothing, each with
  the result or error the oracle works out from the spec, in code
  separate from MDL's decoder ([spec/conformance.md](spec/conformance.md)
  §2.3 says what that does and doesn't check; `just conformance` writes
  them). Encoding cases, in `conformance/encoding/`: requests, each
  argument's value tagged with its kind, and the encoded command or error
  the spec gives, worked out by hand, for argument types and resolution,
  ranges and lists, a packet's own limits, raw values, binary and JSON
  payloads; and 262 more, in `conformance/encoding/oracle/`, generated
  from random command layouts by the testkit's oracle, refused requests
  among them. A binding of the runtime API must pass both through its own
  API ([spec/conformance.md](spec/conformance.md), a new specification);
  the runtime and the Elixir binding run them in their tests.
- The runtime decodes command payloads: `decode_command` takes a family,
  the set that decodes the payload and the message, its payload and
  metadata, and gives the catalog command and every argument's value, the
  arguments the set leaves to their defaults, the target and the
  payload's record, or the error that stopped it
  ([spec/api.md](spec/api.md) §2.7, §3.5). It's what a simulated asset
  does with a command it receives, and what command history records. In
  Elixir, `MDL.decode_command/3` gives an `%MDL.DecodedCommand{}`. The
  result format is still 1: the operation and its result are new.
- Command decoding cases, in `conformance/decoding_commands/`: payloads
  with their metadata, and the command or error the spec gives for them,
  worked out by hand, for which packet a payload and its metadata are,
  constants, arguments through their conversions and the catalog's
  limits, defaults, targets, checksums, lists, binary and JSON payloads,
  and the order of the checks; and 263 more, in
  `conformance/decoding_commands/oracle/`, from the encoding cases'
  generated layouts, each request's payload decoded back and garbled
  payloads among them ([spec/conformance.md](spec/conformance.md) §4). A
  binding must pass them too; the runtime and the Elixir binding run
  them in their tests.
- `morphc decode --command --format json` writes each command as the
  runtime API's `decode_command` gives it, so the document's format
  version is 3: a command gained `family` and `record`, its `arguments`
  are an object of each argument's value, by name, where they were a list
  of names, values and `defaulted` flags, `defaulted` lists the arguments
  that took their defaults, and an integer `target` is written as
  integers are, where it was always text. The other commands' results are
  unchanged, so a consumer of them need only accept version 3. What
  morphc prints for people is unchanged.
- A decoded message gains `booted`: the instant its asset booted, which
  the message teaches as its set's correlation packet, when both clocks
  read good and the instant is within years 0001 to 9999, and absent
  otherwise ([spec/api.md](spec/api.md) §3.1). Correlating boot time
  takes state across messages, which the runtime doesn't keep: a
  consumer keeps the latest `booted` per family and asset, a message's
  own included, in the order messages arrive, and a `since_boot` event
  time's instant is that plus its `value` in its `unit`
  ([spec/decoding.md](spec/decoding.md) §8.2). The result
  format is still 1: the key is new. In Elixir, `%MDL.Decoded{}` gains
  `:booted`. morphc's JSON report gains it too and stays version 3, and
  morphc prints the boot instant a correlation packet teaches. In Rust,
  `mdl::decode::boot_instant` gives it for a decoded message, and the
  `Correlator` keeps it. Every decoding case's result has the key, and
  new hand-written cases correlate on the UTC and TAI scales, across a
  leap second, past year 9999 and before year 0001, and with a clock that
  holds its sentinel; the generated cases gain binary and JSON layouts
  that always have boot time.
- A new runtime operation, `instant`, turns an event time into an
  instant, from the boot instant the caller keeps for its asset: an `at`
  time's own, a `since_boot` time's after the boot instant, counted
  exactly, within years 0001 to 9999, and absent for a ground time, for
  time since boot without a boot instant, and past that range
  ([spec/api.md](spec/api.md) §2.8). It's pure and takes no handle. In
  Rust it's `mdl::runtime::instant`, which the `Correlator` now uses; in
  Elixir, `MDL.instant/2`, which takes any instant MDL gives, as an
  integer of any size. Instant cases, in `conformance/instants/`, give
  event times and boot instants with the instant the spec gives, worked
  out by hand, for each kind and unit, the ends of the range, and counts
  past 2^53 and past what 64 bits of nanoseconds hold
  ([spec/conformance.md](spec/conformance.md) §5); a binding must pass
  them too.
- The specification now says what the runtime has always given for a
  composite sample that isn't `good`: each member is its raw value as a
  float, unconverted, so a composite's value is always its frame and
  floats ([spec/decoding.md](spec/decoding.md) §7.4).

### Releases

- The Elixir binding is on Hex as `mdl`, from 0.2.0 on, and each
  release is published there after its GitHub release (RELEASING.md).
  The package downloads the native library the release built for its
  platform, Linux on x86_64 and aarch64, and macOS, so installing it
  needs no Rust; on other platforms the binding is still a git
  dependency on this repository.

## [0.2.0] - 2026-11-21

Command limits for each vendor in a mixed fleet, and a vendor's next
flight software imported from XTCE as another set of its family. It
reads and writes MDL IR 2.3 (and reads 2.0 to 2.2), store format 1 and
result format 1, and builds on Rust 1.88 or later.

### Definitions

- MDL IR 2.3. A command packet can list the states of an enum argument
  it accepts (`states`), for an asset whose flight software lacks some
  of the catalog's modes. The list holds catalog states, in the catalog's
  order, each once, and the default the packet sends must be one of them.
  A listed state the catalog's argument doesn't have is `unknown_state`,
  now a validation code too, with the closest name suggested.
- A command packet can require an argument (`required = true`, IR 2.3),
  for a vendor that needs a value the catalog lets other vendors leave
  out. The catalog's default is then never sent with that packet, and
  isn't checked against it. A new validation code, `required_default`,
  refuses a packet that requires an argument and gives it a default of
  its own.
- A set that uses neither key states the version it did before, and
  keeps its digest.
- A build file's XTCE input can join a family another input defines
  (`join = "vendor_x"`, naming its `set`, with `set_version` for a family
  with a version locator): a vendor's second flight software as another
  set of its family, which bindings or the version locator choose
  between. Its documents define no family, and take the family's byte
  order and alias. A new XTCE code, `xtce.options`, reports a join the
  import can't follow, at the import.
- An XTCE import that refers to a catalog owner's names now reads that
  catalog. An enumerated argument whose labels are some of the catalog
  argument's states gives the states its packet accepts, and an argument
  with no initial value whose catalog argument has a default is required,
  so the default the catalog keeps for other vendors is never sent with
  this vendor's packet (IR 2.3). Limits in the catalog argument's own
  unit no longer write it. A set rebuilt where any of these apply gets a
  new `def_version`, and a request that left such an argument to the
  catalog's default is refused (`missing_argument`) until it gives one.
- A command packet's `unit` that is the argument's own is refused when
  building (`explicit_default`), beside a range or a default too, where
  0.1.0 accepted it. Limits without a unit are in the argument's own
  already, so the two spellings meant the same packet and gave it two
  digests. Delete the line and rebuild: `morphc build` points at each
  one. XTCE imports no longer write it (above). A store 0.1.0 built with
  it still opens: the runtime reads it as the packet without it.

### Decoding and encoding

- A new problem code, `unsupported_state`, for a catalog state the packet
  doesn't accept, whether given to encode or held in a command payload.
  Its message names the states the packet does accept. A name the
  catalog doesn't have is still `unknown_state`, and a definition that
  lists no states gets the same codes as before.
- A required argument left out is `missing_argument`, as one without a
  default is, and its message says the set requires it.

### Compatibility

- Before 1.0, a release may refuse to build a definition only because
  it spells something two ways where the IR means one, naming each such
  rule in its release notes; a store an earlier release built with it
  still opens ([spec/compatibility.md](spec/compatibility.md) §7). The
  packet unit above is the first. From 1.0 on, a build refuses only what
  an earlier release handled wrongly.
- A frontend's output can change from one release to the next, so a set
  rebuilt from unchanged files can get a new `def_version`; the release
  notes say when ([spec/compatibility.md](spec/compatibility.md) §2). The
  XTCE changes above are this release's.
- Upgrade the services that read a store before rebuilding it with this
  release: a rebuilt set that uses IR 2.3 (`states`, `required`) is
  refused by 0.1.0 (`unsupported_version`), and this release opens every
  store 0.1.0 built.

### Tools and the runtime API

- `morphc` reads an XTCE input that refers to the catalog or joins a
  family after the inputs it's read with. One that joins a family no
  input that read defines waits while an input has problems, rather than
  report a family missing that the input with problems may define, and
  one whose catalog doesn't merge waits too; morphc names each, and why.
- Rust API: `mdl_xtce::read_with` gives an import what the rest of a
  build defines, the catalog it refers to and the families it can join.
  A referring import read without a catalog is refused (`xtce.options`).
  `mdl::validate::closest` is public, for a frontend that suggests the
  name meant.

### Releases

- A push to `main` that changes the workspace's version drafts its
  release; publishing the draft creates the tag. Run by hand, the release
  workflow is a dry run of any branch, or, ticked, a release of `main`'s
  head. Pushing a tag no longer starts a release (RELEASING.md).

## [0.1.0] - 2026-11-21

The first release. It reads and writes MDL IR 2.2, store format 1 and
result format 1, and builds on Rust 1.88 or later.

### Definitions

- The IR: a catalog of canonical params and commands, families that say
  how a link's payloads are framed and who sent them, and sets that lay
  out each version of a family's packets and command packets. Binary
  payloads at any bit offset in either byte order, and JSON payloads read
  by pointer.
- Frontends: TOML, written by hand; XTCE 1.0 to 1.2, imported as Yamcs
  reads it, with MDL aliases mapping its parameters and meta-commands to
  catalog names; and the IR as JSON, from any tool. Bundles from several
  frontends merge into one.
- Validation that reports every problem at once, located in its source
  file wherever it has one, with the closest catalog name suggested for a
  misspelt one.
- Build files listing a project's inputs, each XTCE input an import of its
  own, and catalog owners that close the catalog to every other input.
- Per-packet argument limits (IR 2.2): a command packet can narrow an
  argument's range and default for its own asset.

### Artifacts and stores

- Content-addressed artifacts: each catalog, family and set named by the
  SHA-256 of its canonical JSON (RFC 8785). A set's digest is the
  `def_version` stamped on what it decodes, and a compatible rebuild keeps
  it.
- Artifact stores that keep every artifact a build ever wrote, written
  crash-safely, with a manifest naming the latest build.

### Decoding and encoding

- Routing by each family's alias and version locators, and bindings files
  that say which asset each native id is, over time.
- Decoding to the raw record, engineering values through linear,
  polynomial, state, table and spline conversions, and canonical samples
  with a quality each; composites (vectors and quaternions with their
  frames); and event time from CUC, GPS week and seconds, elapsed counts,
  ISO 8601 text, or time since boot correlated to absolute time, across
  UTC, TAI, GPS and TT with leap seconds.
- Encoding catalog commands as each set's command packets, with
  arguments checked against their types, states, ranges and lists, and
  checksums.

### Tools and the runtime API

- `morphc`: build, inspect, decode and encode, for people or as one JSON
  document for tools.
- The runtime API every language binding calls ([spec/api.md](spec/api.md)):
  open a store, decode, encode, describe the build, and look up bindings,
  with results whose shape and values are specified, and which of them a
  binding may give its language's own forms.
- The Elixir binding (`bindings/elixir`): the runtime API for Elixir 1.18
  or later, as a git dependency on this repository, which builds its
  native library with Rust 1.91 or later. Its results are structs with
  atom fields, MDL's own enumerations are atoms, and every name from
  definitions or messages is a string, so reloading stores never grows
  the atom table. Every call that does MDL's work runs on a dirty
  scheduler.

### Releases

- Prebuilt `morphc` for Linux on x86_64 and aarch64 (statically linked)
  and macOS on Apple silicon, with SHA-256 checksums and build provenance
  attestations ([RELEASING.md](RELEASING.md)).
- Precompiled native libraries for the Elixir binding, for Linux on
  x86_64 and aarch64 with glibc 2.28 or later or with musl, and macOS on
  Apple silicon and Intel, each tested with the binding's suite on its
  platform, with a checksum and an attestation. A Hex package that
  downloads them, so that installing needs no Rust, is planned.

[Unreleased]: https://github.com/zthacker/mdl/compare/v0.7.0...HEAD
[0.7.0]: https://github.com/zthacker/mdl/releases/tag/v0.7.0
[0.6.0]: https://github.com/zthacker/mdl/releases/tag/v0.6.0
[0.5.0]: https://github.com/zthacker/mdl/releases/tag/v0.5.0
[0.4.0]: https://github.com/zthacker/mdl/releases/tag/v0.4.0
[0.3.0]: https://github.com/zthacker/mdl/releases/tag/v0.3.0
[0.2.0]: https://github.com/zthacker/mdl/releases/tag/v0.2.0
[0.1.0]: https://github.com/zthacker/mdl/releases/tag/v0.1.0
