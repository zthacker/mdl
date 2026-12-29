# Decoding

Status: normative from IR v2 (`mdl_version` 2) on. The key words MUST,
MUST NOT, SHOULD and MAY are to be interpreted as described in RFC 2119.

Decoding turns one message into who sent it, which packet it is, every
value the packet defines, its canonical samples and its event time. Two
implementations given the same artifacts, bindings and message MUST
produce the same result, or the same error code; the decoding cases of
[conformance.md](conformance.md) §2 are examples of this document that
every implementation runs. Decoding is a pure function of those inputs:
decoding a message again later gives the same result, which is what
makes replaying raw data safe.

A message decodes completely or not at all. Any failure in this document
rejects the whole message with the code in brackets; nothing partial is
returned. Bad *values* are different: they become samples with a quality
flag (§7.3), and the message still decodes.

## 1. Inputs

- **Artifacts:** a family, its sets, and the catalogs they pin, loaded and
  validated. Sets loaded together for one family MUST have unique names
  and versions.
- **Bindings:** an asset registry as `spec/bindings.md` defines it.
- **The message:**
  - a payload: binary bytes, or one JSON document as bytes;
  - metadata: values the link provides, by name, each an unsigned
    integer, a signed integer or text, each name at most once;
  - ground time: when the message was received.

## 2. Values

### 2.1 Bits

Bits are numbered from the most significant bit of each byte, in both
byte orders: bit 0 is the top bit of byte 0 (0x80), bit 8 the top bit of
byte 1. A value of 1 to 64 bits at bit `o` is read as an unsigned integer:

- **big-endian:** bits `o` to `o + size - 1`, most significant first;
- **little-endian:** whole bytes on byte boundaries, least significant
  byte first, or, for a value inside one byte, as big-endian (byte order
  doesn't apply within a byte). A little-endian value that is neither (8
  bits from bit 3, 12 bits from a byte boundary) has no reading, and
  validation refuses it.

A binary family with the `bit_order` `lsb_first` (IR 2.6) numbers bits
from the least significant bit of each byte instead, in both byte orders:
bit 0 is 0x01 of byte 0, bit 7 is 0x80, and bit 8 is 0x01 of byte 1. Every
position in its sets and its locators counts this way, so a bitfield's
first bit is its first byte's lowest. Byte boundaries are where they were:
a value of whole bytes on byte boundaries reads the same either way. The
byte orders trade places:

- **little-endian:** bits `o` to `o + size - 1`, least significant first,
  so bit `i` of the value is bit `o + i`;
- **big-endian:** whole bytes on byte boundaries, most significant byte
  first, or, for a value inside one byte, as little-endian. A big-endian
  value that is neither has no reading, and validation refuses it.

`[0x39, 0x12]` in such a family holds 4 bits at 0, which read 9, and 12
bits at 4, little-endian, which read 0x123. `msb_first` is the default and
is never spelled [`explicit_default`], and only a binary family has a
`bit_order` [`wrong_encoding`].

Below, a value's bits *run on* from one byte to the next when its byte
order is the first of its family's two here: big-endian with bits numbered
from the most significant, little-endian with bits numbered from the
least. A value whose bits don't is whole bytes on byte boundaries or lies
inside one byte [`alignment`].

A field or scalar array element is read in its own `byte_order` when it
has one, and in its family's otherwise; the rules above apply by that
order. This describes, for example, a little-endian payload behind a
big-endian header. Only `uint`, `int` and `float` values have a byte
order, a string or bytes value whose size tag is wider than a byte
(§2.2, IR 2.5), whose byte order is the tag's, and a checksum wider than
a byte whose algorithm doesn't fix its own order (§5.6, IR 2.6)
[`byte_order` otherwise].
Each layout has one spelling: a value's `byte_order` MUST NOT be its
family's, and MUST NOT be given on a value that lies inside one byte at
every start residue it has (§5.2). `bits` locators (§3.1) always use the
family's order.

A signed (`int`) value is the unsigned value read in its size as two's
complement, or, when it says so in `signed` (IR 2.1), in another form:

- `sign_magnitude`: the top bit is the sign, set for a negative value, and
  the other bits are the magnitude. 16-bit `0x8005` is −5.
- `ones_complement`: a value with the top bit set is the negative of the
  bitwise NOT of its bits. 16-bit `0xFFFA` is −5.

Both hold ±(2^(n−1) − 1) in n bits, and both have a second zero (`0x8000`
and `0xFFFF` in 16 bits), which reads as 0. Two's complement is the
default and is never spelled, so each layout has one spelling: `signed`
MUST NOT be `twos_complement` [`explicit_default`]. Only a binary `int`
has a signed form [`field_size`, `wrong_encoding` in a self-describing
family], and it has at least 2 bits, since in 1 bit either form holds
only zero [`field_size`]. An identify key read in one form is a
different key from the same bits read in another (§4), as from the same
bits read in the other byte order.

A `float` is IEEE 754 binary32 or binary64. A binary32 is read as the
binary64 of the same value; a NaN, which has none, keeps its sign, and
its 23 fraction bits become the top 23 of the binary64's 52, the rest 0.
So it keeps its payload and whether it signals, which a float conversion
needn't (IEEE 754 quiets a signaling NaN), and encoding writes it back
bit for bit (`encoding.md` §4). A `bool` is one bit, true if set. A read
past the end of the packet is `past_end`.

### 2.2 Text and bytes

Strings and bytes start on a byte boundary and are a whole number of
bytes. Text is decoded strictly: UTF-8 MUST be valid, ASCII MUST be below
0x80, and Latin-1 maps each byte to the code point of the same value;
anything else is `invalid_text`. A fixed length keeps every byte, padding
included, unless it names a `terminator`: then the value is the bytes
before the first terminator byte among them, or all of them when there's
none, and the rest is padding, which isn't decoded (a C `char[16]`). The
entry takes its whole length either way. The value ends at the first
terminator, so it can't hold one; trailing padding to strip from a value
that may contain the padding byte (`"HELLO WORLD   "`) is another thing,
which a terminator doesn't describe.

A length taken from a field (§5.4) is a buffer as a fixed one is, and
may name a `terminator` too (IR 2.5). Either kind of buffer may instead
start with a size tag (`leading_size_bits`, IR 2.5): an unsigned integer
of that many bits, read in the value's byte order (§2.1), whose value is
the number of bytes after it that are the value; the rest of the buffer
is padding, which isn't decoded. A buffer shorter than its tag, or a tag
that counts more bytes than its buffer has after it, is [`bad_length`].
A tag is whole bytes, 8 to 64 bits, no longer than a fixed buffer, and a
buffer names a terminator or a tag, not both [`field_size`].

### 2.3 JSON payloads

A JSON payload MUST be valid UTF-8 JSON (RFC 8259) with no duplicate
object member names at any depth, comparing names after unescaping, code
point by code point, with no normalization (RFC 8259 §8.3: `é` and `e`
followed by U+0301 are two names); otherwise the message is
`invalid_json`. Parsers differ on these, so the rules are explicit:

- of two duplicate names, parsers keep different ones, so a payload with
  any is refused;
- a number whose value rounds to positive or negative infinity as a
  binary64 (`1e400`) is refused, as artifacts refuse one
  (`spec/canonical-json.md` §1); `1.7976931348623158e308` rounds to the
  largest finite binary64 and is accepted;
- a string with an unpaired surrogate, escaped (`\ud800`) or not, is
  refused; noncharacters (U+FFFF) are accepted;
- arrays and objects nested 128 or more deep are refused (127 levels are
  accepted, the document being the first);
- a byte order mark before the document is refused, which RFC 8259 §8.1
  lets a parser do (artifacts refuse one too, `spec/canonical-json.md`
  §1).

A JSON number is **an integer** when its value is an exact integer: an
integer literal between −2^63 and 2^64 − 1, or a number with no fractional
part within ±(2^53 − 1). The value of any number other than an integer
literal in that range is its nearest binary64, ties to even (IEEE 754's
default), as a `float` field reads it (§5.3). So `42`, `42.0` and `4.2e1`
are all 42, and `-0` is 0; `1.0000000000000001` is 1, `1e-400` is 0, and
`4503599627370496.5` is 4503599627370496 (a tie, to even); `1.5` and
`1e20` are not integers, and neither is an integer literal beyond that
range.

## 3. Routing

### 3.1 Locators

A family's alias and version locators read one value from the message:

| Locator | Reads |
| --- | --- |
| `bits` | an unsigned integer at its position (§2.1), in the family's byte order and bit order, so where that byte order's values don't run on from byte to byte (a little-endian family without `bit_order`, say) it is whole bytes on byte boundaries or inside one byte |
| `bytes` | (IR 2.6, an alias locator only) its `bytes` whole bytes from `offset_bits`, a byte boundary, in packet order whatever the family's byte order, as text in its `form`: `hex`, lowercase, two digits a byte (`0a0b0c`), or `uuid`, 16 bytes as lowercase hex in groups of 8, 4, 4, 4 and 12 digits joined by `-` (`00112233-4455-6677-8899-aabbccddeeff`) |
| `metadata` | the named metadata value; a name given more than once can't be read |
| `path` | the JSON value at its pointer: a string, or a number that is an integer (§2.3) |
| `fixed` | its text |

A locator that finds nothing usable is `unreadable_locator`: a `bits` or
`bytes` locator past the end of the payload, for one. A native id is
never empty (`api.md` §1), so an alias locator that reads empty text, at
a `metadata` name or a `path` pointer, finds nothing usable too (a
`fixed` value is never empty, by validation, `bits` read an integer, and
`bytes` read at least one byte).

A `bytes` locator's text is a native id like any other, compared by value
(§3.2): the hex of bytes `10 11` is `1011`, an integer's one decimal
spelling, so it is the native id 1011, which bindings write as the
integer (`bindings.md` §3); the hex of `00 10` is `0010`, which is text.

### 3.2 Comparing

- **Native ids** compare by value (`spec/bindings.md` §3): text in an
  integer's one decimal spelling (optional `-`, no leading zeros, not
  `-0`) between −2^63 and 2^64 − 1 is that integer.
- **Versions** compare the way validation compares set versions: read by
  a `path` locator, exactly (the string `"2"` and the number 2 differ);
  read by `bits` or `metadata`, by value (`"2"` is 2; `"02"` is text).
  A set's version is a number or a string, so where a `path` locator
  reads it, an integer past ±(2^53 − 1), which the IR writes only as a
  string, is typed as one (IR 2.7, §4), as in
  `"version": {"integer": "9007199254740993"}`: the number
  9007199254740993 in a message is that version, and the string of its
  digits is another, which a set may have beside it. Its text follows
  §4's rules [`set_version`; within ±(2^53 − 1), `integer_as_string`].
  Read by `bits` or `metadata` the string is already the integer, so
  there the typed form is refused [`set_version`].

### 3.3 Order

The checks run in this order, and the first failure is the message's
error:

1. the payload is in the family's encoding [`wrong_encoding`];
2. the alias locator [`invalid_json`, `unreadable_locator`];
3. the asset: the binding in effect at the message's ground time
   (`spec/bindings.md` §4) [`unknown_asset`];
4. the set:
   - for a family with a version locator, a binding that names a set is
     [`unexpected_set`]; then the version locator [`invalid_json`,
     `unreadable_locator`], and a loaded set with that version
     [`unknown_version`];
   - for a family without one, the binding's set [`missing_set`], which
     is loaded [`unknown_set`].

After routing, a decoder identifies the packet (§4), extracts it (§5),
then reads its event time (§8); here too, the first failure is the error.
A JSON payload is parsed once: by routing, if a locator reads it, and
otherwise as decoding starts, so a payload that isn't valid JSON is
`invalid_json` before identification (never `no_packet`).

## 4. Identification

Each packet's identify keys resolve as validation resolves them: a JSON
Pointer; a metadata name the family declares; or a top-level integer,
bool or (IR 2.6) bytes field of the packet, by its static position (§5.2)
if it has one. Values compare as in §3.2: pointers exactly, metadata and
integer fields by value, bytes as bytes.
At a pointer a value written as a string is text, whatever it spells. The
IR writes an integer past ±(2^53 − 1) only as a string, so there such an
integer is typed as one (IR 2.7): an object with the one member `integer`,
its decimal string, as in `{"integer": "9007199254740993"}`. It names the
number 9007199254740993, where the string `"9007199254740993"` names the
text of those digits. A typed integer is a pointer key's value, an `in`
value or `ne`'s value, and nowhere else in a packet's keys
[`identify_value`]: a field or
metadata key compares by value, so there the string is already the
integer, and a `range`'s bounds are integers however they're written. (A
set's version takes the typed form too, where a `path` locator reads it,
§3.2.) Its
text
is the one decimal spelling (§3.2) [`identify_value`] of an integer past
±(2^53 − 1), within which the number is the only form
[`integer_as_string`], and from −2^63 to 2^64 − 1, the integers a pointer
reads (§2.3) [`identify_value`].

A key matches one value, written as the value itself, or (IR 2.6) a set
of values, an object tagged with its `kind`:

| `kind` | Matches |
| --- | --- |
| `ne` | any value the key reads but `value` |
| `in` | any of `values`, two or more different ones |
| `range` | an integer from `min` to `max`, both included; with one of them left out, as far as the key's values go that way |

Validation keeps each value one the key can read (an integer a field
holds; for `range`, integers only, `min` below `max`), and refuses a set
that matches every value the key can read, which tells no packets apart,
or none: on a 1-bit unsigned field, `ne 0` matches 1 and is kept, and
`in [0, 1]` matches both values and is refused.

A bytes field is a key when it holds a fixed number of bytes, one or
more, with no terminator or size tag (a `fixed` length without them).
Its value is its bytes in lowercase hex, two digits a byte, exactly the
field's length (`"c0ff"` for a 2-byte field), and compares them exactly.
Bytes have no order, so a bytes key matches one value, `in` or `ne`,
never a `range`.

A field key at a static position is its position, size, signed form
(unsigned, two's complement, sign-magnitude or ones' complement) and byte
order (§2.1), whatever the field is named: two packets whose keys read
the same bits in the same way share a key. A bytes key at a static
position is its position and length, whatever it's named; an integer key
over the same bits is another key. Read in different forms, or in
different byte orders, the same bits are different keys, except that
inside one byte both orders read the same. A key compares values, so a
key of 0 in a form with two zeros matches either.

- A message matches a packet when every key's value in the message is one
  the packet's key matches. A packet is more specific than another when
  it has every key the other has, each matching only values the other's
  matches, and isn't the same: with one value a key, when its keys
  strictly contain the other's. Validation guarantees that of any two
  packets one message can match, one is more specific than the other, so
  a decoder MUST choose the most specific match: a packet for APID 150
  wins over one for APIDs 100 to 199 where both match. An empty identify
  (the catch-all) matches every message.
- A key that can't be read (missing metadata, bits past the end, nothing
  at a pointer, a field that can't be decoded) doesn't match, whatever it
  matches, `ne` included; a more specific packet then gives way to a less
  specific one. A pointer reads a string, or an integer from −2^63 to
  2^64 − 1: a fraction, a bool, `null`, an array or an object there
  can't be read. Metadata reads text, or an integer from −2^63 to
  2^64 − 1, given as one or as text in its one decimal spelling (§3.2);
  digits past those ends are text, which no `range` holds.
- A field key without a static position is read by decoding its packet up
  to that field and no further. A failure before the field means the key
  can't be read; a failure after it MUST NOT affect identification (if the
  packet is chosen, decoding it reports the failure). It's read within the
  packet its length makes of the payload (§5.1) where the payload is that
  long: the first bytes an `exact` length gives, or a length field, when
  the field can be read and gives a length of at least 0; otherwise
  within the payload.
- No matching packet is [`no_packet`].
- A packet's length takes no part in identification but where a length
  field ends the packet before a key read within it, as above, which
  then can't be read: a payload whose keys match a packet but that's
  shorter than its length is [`too_short`], not a less specific packet.

Implementations MAY try packets in any order that gives this result. MDL's
groups packets by key set, tries groups from most keys to fewest, reads
cheap keys first, and stops a group as soon as no packet in it can match.

## 5. Extraction

### 5.1 Length

A packet's `length`:

- `exact`: a payload shorter than it is [`too_short`]; a longer one is
  accepted and only the first `bytes` bytes are the packet, so layouts may
  grow at the end;
- `at_least`: a payload shorter than it is [`too_short`];
- `field` (IR 2.5): the packet holds its own length, in bytes, in a
  top-level field, `field`, as `raw * multiply + add` (defaults 1 and 0;
  a space packet's length field holds its length less 7, `add: 7`). The
  field is read first, at its static position (§5.2): a payload that
  ends before the field does is [`past_end`], and a length below 0 is
  [`bad_length`], both named by the field. The length is then as an
  `exact` one: a payload shorter than it is [`too_short`], and a longer
  one is accepted, only that many bytes being the packet. A length that
  ends the packet before an entry does, the field itself among them,
  fails where that entry is read, as any short packet does;
- none: the payload is the packet.

Validation guarantees that a length field is an unconditional `uint` at a
static position, that the largest length it can give is at most
2^64 − 1, and that it's no identify key, clock or GPS week field, nor
any entry's count or length (§5.4), so it alone says where the packet
ends. No condition reads it, `when` or `invalid_when` (§7.2), and no
locator or CUC time code reads its bits, since encoding works it out
from the entries present (`encoding.md` §9.3).

Everything below reads within the packet, the length field again among
its entries.

### 5.2 Binary entries

Entries are decoded in order within their container (a packet, or a
struct).

- **Position.** An entry with `offset_bits` starts there, relative to its
  container's start; one without starts where the previous entry ended,
  or at the container's start.
- **Conditions.** An entry with `when` is present only if its condition
  holds (§5.4). An absent entry ends where it would have started: an
  absent entry with `offset_bits` still moves the next sequential entry to
  that offset.
- **Overlap.** Entries that follow one another never overlap. A
  container's entries form *runs*: one from its start, and a new one at
  each entry with `offset_bits`, which the sequential entries after it
  continue. An entry's *extent* runs from its earliest start to its
  furthest end, unbounded when its size or start has no bound; an entry
  that never takes a bit has none. Its smallest size is with a count or
  length taken from a field at 0, whatever its `add`. Two entries of
  different runs whose extents share a bit MUST NOT both be unconditional.
  A conditional entry MAY share bits with an entry of another run only as
  an alternative reading of them: when that entry is conditional too, or
  when that entry, unconditional, covers in every placement (from its
  latest start to its earliest start plus its smallest size) every bit the
  conditional one can read. A build MUST refuse any other overlap. A store
  an earlier release built with one it let through still opens
  ([compatibility.md](compatibility.md) §7), each entry read where these
  rules put it.
- **Static positions.** An entry's position is static when no message can
  move it: it has `offset_bits`, or it is its container's first entry, or
  the entry before it has a static position and either an exact size or is
  an align (IR 2.6), which then always ends at the same byte. Exact sizes
  are those of an entry without `when` that is a field with `size_bits` or
  a `fixed` length, padding, an array with a `fixed` count of elements
  with an exact size (an element that is an array has one when it has a
  `fixed` count of elements with one), a struct whose type has an exact
  size, or any checksum. A `fixed` count of 0 doesn't give an array of
  elements without one an exact size, though it always takes no bits. A
  struct type has an exact size when every entry of it has a static
  position and an exact size or is an align; its size is then the furthest
  end of its entries. Identification (§4), checksums (§5.6) and the count check
  (§5.5) depend on them, so every decoder MUST compute them this way.
- **Starts within a byte.** The alignment rules of §2.1 and §2.2, and
  whether a narrow value's `byte_order` can matter, depend on the bits
  within a byte (0 to 7) where an entry can start: its *start residues*.
  They decide which definitions are valid, so every validator MUST
  compute them this way:
  - an entry with `offset_bits` starts at `offset_bits mod 8`; a
    container's first sequential entry at 0; one after an align at 0; any
    other sequential entry at every `(s + z) mod 8`, for a start residue
    `s` and a size residue `z` of the entry before it;
  - an entry's size residues are: for a field or padding of `n` bits,
    `n mod 8`; for strings, bytes and checksums, 0; for an array, 0 if 0
    is its element's only size residue, else `c × e mod 8` for a `fixed`
    count `c` of elements whose size `e` never varies, every `k × e mod 8`
    for `k` from 0 up to its largest count when the count varies, and
    every residue when the element size varies; for a struct, its size
    `mod 8` when that never varies, else every residue where its type's
    last entry can end (where any of its entries can end, if one has
    `offset_bits`), which for an align is 0. An entry with `when` adds 0
    to its size residues;
  - a struct's size never varies when its type's smallest size is its
    largest. Its smallest is the furthest, over its entries without
    `when`, of each one's earliest start plus its smallest size (for an
    align, its earliest start rounded up to a byte); its largest is the
    furthest end of any of its entries, one that takes no bits ending
    where it starts. That is more than having an exact
    size, as static positions need (above): a type whose conditional
    entries lie within what its others always reach has one size too;
  - an array's element `k` starts at every `(s + z₁ + … + zₖ) mod 8`, for
    a start residue `s` of the array and size residues `z₁ … zₖ` of its
    element, for every `k` below its largest count (every `k`, when the
    count has no bound). Element 0 is checked even for a count of 0, so a
    layout's validity doesn't depend on its count. Each element is held to
    the rules above at each of its starts, as an entry is. An element that
    is an array has an array's size residues, and its own elements start
    likewise from each of its starts, so it's the innermost elements that
    are held to the rules;
  - a struct type's entries are computed from residue 0, so a struct MUST
    start on a byte when its type holds (directly, in an array or in a
    nested struct) a string, bytes, an align, a value of whole bytes or
    one narrower than a byte whose bits don't run on (§2.1), or a value of
    at most 8 bits that names its own `byte_order`. A `bool` has no byte
    order (§2.1), so it is none of these.
- **Fields** read a value (§2.1, §2.2). A string or bytes field's length
  is `fixed` or taken from a field (§5.4), a buffer with a `terminator`
  or a size tag inside it or neither (§2.2), up to a `terminator` byte
  (which ends the value but isn't part of it; none before the packet's
  end is [`no_terminator`]), or the rest of the packet (`remaining`),
  but for any entries after it (IR 2.5, below).
- **Structs** decode their type's entries from their start. A struct's
  size is the furthest end of its present entries, or zero if none is
  present.
- **Arrays** decode their elements one after another. The count is
  `fixed`, taken from a field (§5.4), or `remaining`: elements until the
  packet ends, or the entries after it start (IR 2.5, below). An array's
  elements may themselves be arrays (IR 2.5), an array of arrays, each
  level with its count, `fixed` or taken from a field of the entry's
  container, so the inner arrays of one level all have the same count;
  only the entry's count may be `remaining`. The
  entry's first index picks one of its arrays and the next an element of
  that one, so the last index varies fastest. A packet ends on a byte, so
  an array with a `remaining` count MUST start on a byte and have elements
  of whole bytes; bits left after its last element would otherwise be read
  as another. An element MUST be able to take a bit: one that never does
  could never be read (§5.5, [`empty_element`]). An array with a
  `remaining` count MUST have elements that always take one, or it would
  never end.
- **Padding** skips its bits. It has no path: a packet that ends inside
  it is [`past_end`], named by its container (an array element's or a
  struct's path, or none at a packet's top level), and the error says
  it's padding.
- **Aligns** (IR 2.6) skip the bits left of the byte they start in: none
  on a byte boundary, else up to seven, so the next sequential entry
  starts on a byte whatever came before. One has no key but its `kind`:
  it's always there, it follows the entry before it, and it's otherwise as
  padding is, its bits its own (Overlap, above) and its errors padding's.
  Its furthest end is its latest start rounded up to a byte, and what
  follows it starts no earlier than its earliest start rounded up; its
  smallest size is the fewest bits it skips from any of its start
  residues. One that starts past the packet's end is [`past_end`], even
  with nothing to skip. One that never has anything to skip is allowed, so
  a definition needn't count the bits before it. This is how a bitfield
  whose fields come and go ends on a byte, at the end of an array's
  element as much as of a packet.
- **Checksums** are verified (§5.6).
- **Reading to the end.** An entry reads to the end when it's a string
  or bytes of a `remaining` length or an array of a `remaining` count.
  At most one entry of a packet does, at its top level; a struct type
  has no end of its own to read to [`reads_to_end`]. Entries MAY follow
  it (IR 2.5). They sit at the packet's end, so each has an exact size
  (as for static positions above, so none has `when` and none is an
  align, whose place padding takes) and none has `offset_bits`
  [`reads_to_end`]; together they take whole bytes, as the packet and
  the entry before them do [`alignment`]; and the entry that reads to
  the end has no `when`, or they'd follow whatever precedes it when it's
  absent [`reads_to_end`]. In a packet of exact length, the earliest
  each of them can end MUST be within that length [`out_of_bounds`]. A
  build MUST refuse one that ends before the entry that reads to the end
  can start, unless that entry has a `when` [`out_of_bounds`]: no
  message would decode (§5.5). The entry that reads to the end stops
  where they start, the packet's end less their size: it reads as if the
  packet ended there, so a value or element that would cross that point
  is [`past_end`], and so is a packet too short for them after its
  start, named by the entry that reads to the end, which needs its start
  plus their size. They're then read in order from where it stopped.

### 5.3 JSON entries

Entries have pointers relative to their container (the document, a
struct's object, or an array element). A pointer is a JSON Pointer (RFC
6901): each token, unescaped (`~1` is `/`, then `~0` is `~`), names a
member of an object, or in an array the element at that index if the
token is one (`0`, or ASCII digits with no leading zero). An index at or
past the array's end finds nothing, however many digits it has, and `-`
and every other token find nothing in an array. So `/a/1` finds 9 in
both `{"a": [7, 9]}` and `{"a": {"1": 9}}`, and `/a/01` finds only a
member `"01"`.

The document MUST be an object, whatever the packet's entries and however
the packet was chosen [`wrong_type`, with an empty path]. A pointer finds
nothing in a string, a number, a boolean or `null`, and in an array only
an index token (`/0`) finds anything, so this mostly shows for a packet
chosen without reading the document: a catch-all, or one keyed only by
metadata.

The empty pointer is its container's whole object, so validation refuses
it for a field or an array, as it does for a `path` locator (§3.1), a
pointer identify key (§4) and an `iso8601` time (§8)
[`invalid_pointer`]. A struct may be at it: the struct reads that
object's members itself.

- A field reads the value at its pointer, which MUST be of its JSON type:
  a number for a `uint`, `int` or `float` field, a boolean for a `bool`
  field, a string for a `string` field [`wrong_type`]. A `uint` or `int`
  field takes a number that is an integer (§2.3) within its type's 64-bit
  range [`out_of_range`]; a `float` field takes any number's value as the
  nearest binary64, so `-0` is −0.0 there.
- A struct decodes its type's entries against the object at its pointer;
  an array, each element of the JSON array at its pointer, a record
  element against its object and an array element against its JSON array,
  which may be of any length. A struct's value or a record element that
  isn't an object, or an array's value that isn't an array, is
  [`wrong_type`], even when every entry of the struct type is optional.
- **Missing values.** If the pointer finds nothing, or `null`, an entry
  with `optional: true` is absent; any other entry is [`missing_value`].
  A command packet's optional field (IR 2.7) is read the same way, and
  its argument is then its default (`encoding.md` §2.7).
- **`null` elements.** A `null` element of an array is no reading at that
  position: it keeps its index (so later elements keep theirs), and gives
  no sample and no engineering value (§7.5).

### 5.4 References

Conditions, counts and lengths use the raw values (before any conversion)
of earlier fields of the same container. Validation keeps those fields
unconditional and not optional. A field's `invalid_when` reads later
ones too (§7.2).

- `compare` and `in` compare a field with integers by value (a bool is 0
  or 1), or a string field with strings exactly. `mask_any` holds if
  `field & value` isn't 0; `mask_all` if it equals `value`. A field takes
  the comparisons its type allows: `eq`, `ne` and `in` an integer, bool
  or string field; `lt`, `le`, `gt` and `ge` an integer one; `mask_any`
  and `mask_all` an unsigned one. A string of fixed length 0 is always
  empty, so no condition compares it.
- A count or length from a field is `raw * multiply + add` (defaults 1
  and 0). A negative result is [`bad_length`], named by the entry whose
  count or length it is.

### 5.5 Safety

A decoder MUST NOT allocate in proportion to a count or length before
checking it against the bits left in the packet. Before reading any
element of an array with a `fixed` or `field` count, the count is
checked against the bits left: as `count * size` bits for elements with
an exact size (§5.2), else as `count` bits, since every element takes at
least one. A count past them is [`past_end`], named by the array. An
array that starts past the packet's end is [`past_end`] whatever its
count, 0 and `remaining` among them, as text and bytes of no length are,
and an align (§5.2). An element that takes no bits is [`empty_element`].
A validated definition gives it only in an array of arrays whose inner
count, taken from a field, is 0 while the count of the arrays holding
them isn't: those inner arrays take no bits, so such a message is
refused, and an element's taking at least one bit keeps every count
bounded by the packet. Otherwise every element can take a bit (§5.2),
and since a condition needs an always-present field of its container
that isn't always empty (§5.4), and counts and lengths need fields too,
every element takes at least one; the check guards definitions that
weren't validated.
Strings and bytes are checked before they're copied. A decoder MUST NOT
recurse deeper than the definition nests (validation caps it at 32), and
MUST NOT panic or crash on any payload.

### 5.6 Checksums

A `checksum` entry sits at a packet's top level, starts on a byte
boundary, and holds an unsigned integer of its algorithm's width, in its
own `byte_order` where it gives one (IR 2.6), else in the family's,
unless the algorithm fixes its own, whatever byte order the packet's
fields name. The order is only how the value's bytes are stored: the
algorithm runs over the covered bytes in packet order either way. Each
layout has one spelling, so a checksum's `byte_order` MUST NOT be its
family's [`explicit_default`], and MUST NOT be given for a checksum of 8
bits, which lies inside one byte, or for `iso8473`, which fixes its own
order [`byte_order`]. It covers the
packet's bytes from `from_bits` (default 0, a byte boundary) up to its own
start. A decoder computes the checksum of those bytes; if the stored value
isn't one the algorithm accepts for it (the computed value, for all but
`iso8473`), the message is [`bad_checksum`].

It covers at least one byte in every message: `from_bits` MUST be below
its *earliest start*, which is its `offset_bits` if it has one, else 0
for a packet's first entry, else the earliest start of the entry before
it plus that entry's smallest size (nothing, for an entry with `when`),
or, after an align, the align's earliest start rounded up to a byte.
A build MUST refuse any other (`checksum`). A store an earlier release
built with one still opens ([compatibility.md](compatibility.md) §7),
and the checksum is read as written: over no bytes, the stored value is
compared with what the algorithm gives for none, and a message where it
starts before `from_bits` is [`invalid_layout`].

A checksum at a static position (§5.2) is verified before any other entry
of the packet is extracted, so damage anywhere it covers is
`bad_checksum`, not whatever error the damaged entry would cause, but
for a length field (IR 2.5), which §5.1 reads first: a damaged one gives
the error its length does, `too_short` or `past_end` say, or
`bad_checksum` when its length still holds the checksum; those
checksums are verified in order of position, whatever order they're
listed in. One that reaches past the packet's end (§5.1) isn't a problem
yet: the entries are then read in order, and the first that reaches past
the end is the error [`past_end`]. A checksum among the entries after
one that reads to the end (§5.2, IR 2.5) has a static position counted
back from the packet's end: the end less the bits from its start to the
end. It's verified before any entry is extracted too, after those at
static positions, in order of position, when that position is at or past
its earliest start, so that the packet holds its entries at their
smallest. One in a packet too short for that isn't a problem yet: the
entries are read in order, and the first that fails is the error.
Any other checksum is verified when the decoder reaches it.

- `crc`, with `width` (8 to 64 bits, whole bytes), `poly`, `init`,
  `reflect_in`, `reflect_out` and `xor_out`, the parameters of the CRC
  catalogue's model. A register of `width` bits starts at `init`. For each
  byte (with its bit order reversed if `reflect_in`), the byte is
  exclusive-ored into the register's top 8 bits; then, 8 times, the
  register shifts left one bit and, if the bit shifted out was 1, is
  exclusive-ored with `poly`. After the last byte, the register's bit
  order is reversed if `reflect_out`, and it is exclusive-ored with
  `xor_out`. For the bytes `123456789`, `width` 16, `poly` 0x1021, `init`
  0xFFFF, no reflection and `xor_out` 0 (CRC-16/IBM-3740), the result is
  0x29B1. Reflected, the register still starts at `init` as written: with
  `init` 0xB2AA, `reflect_in` and `reflect_out` and the rest the same
  (CRC-16/RIELLO), the result is 0x63D0.
- `sum`, with `width` (8 to 64 bits, whole bytes): the bytes added as
  unsigned integers, modulo 2^width.
- `xor`: the bytes exclusive-ored together, 8 bits.
- `iso8473`: the ISO checksum of ISO 8473-1 (Fletcher's checksum, modulo
  255) that ECSS PUS uses for packet error control, as ECSS-E-70-41A
  Annex A.2 specifies it. C0 and C1 start at 0; for each byte, C0 becomes
  C0 + byte and C1 becomes C1 + C0, modulo 255. The first check byte is
  −(C0 + C1) and the second is C1, modulo 255, each written as 255 where it
  would be 0. The two bytes are stored first then second, whatever the
  family's byte order, so as a 16-bit value the first is the high byte. A
  decoder accepts what the standard's decoding procedure accepts: not
  exactly one check byte 0, and C0 and C1 both 0 after the covered bytes
  and both check bytes. That is the computed value, and also 0x0000 when
  the computed value is 0xFFFF. For the bytes `AB CD EF 01` the check bytes
  are `9C F8`; for `00 00`, `FF FF`.

Names like `CRC-32` are a frontend convenience; an artifact always holds
the parameters.

## 6. Records

The decoded record lists each present entry by name, in definition order,
with its raw value: unsigned, signed, float, bool, string, bytes, array,
nested record, or null (§5.3). Padding, aligns and absent entries aren't
listed. Paths name entries: names joined by `.`, array elements by `[index]`, as
in `cells[2].volts`, and the elements of an array of arrays by an index
for each level, `grid[1][2]`.

## 7. Meaning

### 7.1 Conversions

- `linear`: `raw * scale + offset`;
- `poly`: `c0 + c1·x + c2·x² + …`, evaluated by Horner's rule;
- `states`: the state whose `raw` equals the raw integer (a `raw` past
  ±(2^53 − 1) is written as a decimal string, and compares as its
  integer);
- `table`: through its points (below);
- `spline`: the natural cubic spline through its points (below);
- `piecewise` (IR 2.6): the conversion of the segment that holds the raw
  value (below);
- `time` (IR 2.6): an instant, from a count or from text (below).

An integer becomes the nearest binary64 value before any conversion but
`states` and `time`.

**Tables and splines.** Their points `(r₀, v₀) … (rₙ, vₙ)` are in strictly
increasing raw order; validation guarantees at least two. A raw value `x`:

- equal to a point's raw value is that point's value, exactly;
- otherwise between `r₀` and `rₙ`, falls in the segment from point `i` to
  point `i + 1` where `rᵢ < x < rᵢ₊₁`;
- otherwise, below `r₀` or above `rₙ`, is outside the points. Without
  `extrapolate: true` it has no engineering value (quality
  `out_of_calibration`, §7.3). With it, the first or last segment's formula
  continues past its end, as below.

NaN is never outside: it goes through as NaN (quality `non_finite`). An
infinity is outside, below `r₀` or above `rₙ`, but as a value read its
quality is `non_finite`, which ranks above `out_of_calibration` (§7.3).

A `table` with `linear` interpolation (the default) gives, in segment `i`
(and extrapolated, in the first or last segment),
`vᵢ + ((x − rᵢ) × (vᵢ₊₁ − vᵢ)) / (rᵢ₊₁ − rᵢ)`. With `step` interpolation it
gives `vᵢ`, the value of the last point below `x`; extrapolated, the
value of the nearest end point.

A `spline` gives the natural cubic spline: second derivatives `M₀ = Mₙ =
0` at the ends, and inside, with `hᵢ = rᵢ₊₁ − rᵢ` and `sᵢ = (vᵢ₊₁ −
vᵢ) / hᵢ`, the solution of `hᵢ₋₁Mᵢ₋₁ + 2(hᵢ₋₁ + hᵢ)Mᵢ + hᵢMᵢ₊₁ = 6(sᵢ −
sᵢ₋₁)` by this sweep, with `c₀ = d₀ = 0`:

- for `i` from 1 to `n − 1`: `p = 2 × (hᵢ₋₁ + hᵢ) − hᵢ₋₁ × cᵢ₋₁`,
  `cᵢ = hᵢ / p`, `dᵢ = (6 × (sᵢ − sᵢ₋₁) − hᵢ₋₁ × dᵢ₋₁) / p`;
- then `Mₙ₋₁ = dₙ₋₁`, and for `i` from `n − 2` down to 1: `Mᵢ = dᵢ − cᵢ ×
  Mᵢ₊₁`.

In segment `i`, with `L = rᵢ₊₁ − x` and `R = x − rᵢ`, the value is
`(Mᵢ × L × L × L + Mᵢ₊₁ × R × R × R) / (6 × hᵢ) + ((vᵢ − Mᵢ × hᵢ × hᵢ / 6) ×
L) / hᵢ + ((vᵢ₊₁ − Mᵢ₊₁ × hᵢ × hᵢ / 6) × R) / hᵢ`. Extrapolated, the
spline goes on straight at its end slopes: below `r₀`, `v₀ + (x − r₀) ×
(s₀ − h₀ × M₁ / 6)`; above `rₙ`, `vₙ + (x − rₙ) × (sₙ₋₁ + hₙ₋₁ × Mₙ₋₁ /
6)`. With two points, `M₀ = M₁ = 0` and the segment formula above gives a
straight line; it is still that formula, not the table's.

**Piecewise conversions.** A `piecewise` conversion (IR 2.6) has at least
one segment, each with ends and a `linear` or `poly` conversion of its
own. A segment holds a raw value `x` when `min ≤ x` or `above < x`,
whichever lower end it gives, and `x ≤ max` or `x < below`, whichever
upper one, all compared as binary64 values. An end it doesn't give holds
everything on that side: the first segment may have no lower end and the
last no upper one, but a single segment gives at least one end. Each
segment holds at least one finite number, and starts after the one before
it ends, so at most one holds `x` [`segment_ends`]. `x` goes through that
segment's conversion; a raw value in no segment has no engineering value
(quality `out_of_calibration`, §7.3). NaN goes through as NaN, as for a
table, and an infinity is `non_finite` whether or not a segment holds it.

With these segments, raw 500 is 12.5, raw 1000 is 30, and raw 4096 is
`out_of_calibration`:

```json
{ "kind": "piecewise", "segments": [
    { "min": 0, "below": 1000,
      "conversion": { "kind": "poly", "coefficients": [0, 0.02, 0.00001] } },
    { "min": 1000, "max": 4095,
      "conversion": { "kind": "linear", "scale": 0.04, "offset": -10 } }
] }
```

**Arithmetic.** Conversions use IEEE 754 binary64 arithmetic, each
operation rounded to nearest, ties to even, on its own and in the order
written: a linear conversion multiplies, then adds; Horner's rule
multiplies, then adds, coefficient by coefficient from the highest;
tables and splines evaluate their formulas with the usual precedence
(× and ÷ before + and −), parentheses first, and left to right among
operations of equal precedence: `Mᵢ × L × L × L` is
`((Mᵢ × L) × L) × L`. An
implementation MUST NOT fuse a multiply and an add into one operation,
reorder operations, or replace a division with a multiplication by a
reciprocal; any of these changes the last bit of some results.
`encoding.md` relies on the same rule.

**Times.** A `time` conversion gives an instant, a `time` param's value.
With `epoch`, `scale` and `unit` it reads a number: a count of units
(`s`, `ms`, `us` or `ns`) since `epoch` on `scale`, as an `elapsed` time
source counts (§8). An integer `n` is `floor(n × u / 2^f)` nanoseconds
after the epoch, `u` being the unit in nanoseconds and `f` the
conversion's `fraction_bits` (0 when absent), counted exactly: two fine
bytes of a CCSDS time code count in steps of 2^-16 s, which is `unit`
`s` with `fraction_bits` 16. A float `x` is `x × u` nanoseconds, in
binary64, rounded down to whole nanoseconds, and a float count has no
fraction bits. The epoch plus that count is a label on the scale, which
§8.1 turns into an instant. With none of those keys it reads text: an
RFC 3339 instant, read as an `iso8601` time source reads one (§8), at any
UTC offset, its fraction truncated to nanoseconds, and a leap second
(`23:59:60`) as the last nanosecond before it. A raw value that gives no
instant, one outside years 0001 to 9999 or text that isn't RFC 3339, has
quality `out_of_range`; NaN, an infinity, or a float count whose
nanoseconds overflow to an infinity, `non_finite` (§7.3).

### 7.2 Sentinels

A raw value that matches one of its entry's `invalid` values means "no
reading". The value's type picks the comparison: a string compares with
string sentinels exactly (so `"9999"` on a string field is text); a float
compares numerically, as a binary64, with an integer sentinel's nearest
binary64, ties to even (so -0.0 is 0, and past 2^53 it may match an
integer it can't hold); an integer or bool compares with integer sentinels
by value (a decimal string is its integer).

A field's `invalid_when` (IR 2.6) is a condition, written as a `when`
is (§5.4), under which the field has no reading whatever its value: a
validity flag beside it, say. It's worked out once the field's
container is read, its packet or its struct (so each element of an array
of structs reads its own), and its comparisons read top-level fields of
that container, before or after the field, the field itself among them.
Validation keeps the fields it reads unconditional and not optional,
but for the field itself, which is there wherever it's read
[`reference_type`]. A command packet's field has none
[`command_shape`], nor has a clock (§8), whose sentinels say when it has
no reading [`reference_type`].

### 7.3 Samples

Each present field or scalar array element mapped to a catalog param
(through any depth of structs, through arrays of structs, and through
arrays of arrays, whose `canonical` maps the scalars their innermost
arrays hold) gives one sample, in record order; composites follow, in the
order the set artifact lists them, by canonical name. A sample is
`{param, value, path, index, time_offset, quality}`:

- `path` is the record path of the value, every index included. `index`,
  for a value inside an array (a scalar element, or a field of a struct
  element at any depth), is its position in the innermost array holding
  it: `cells[2].volts` has index 2, as does `grid[1][2]`.
- `time_offset`, for an array with `sample_interval_ms`: element *i* is
  taken *i* × interval after the packet's event time, in whole
  nanoseconds: `round(i × interval_ms × 1000000)`, evaluated in binary64
  from left to right, with ties rounding away from zero. Otherwise there
  is none.
- `quality`, from most to least trustworthy:

  | Quality | Meaning |
  | --- | --- |
  | `good` | |
  | `unknown_state` | no state matches the raw integer, or a string isn't one of the param's states |
  | `out_of_calibration` | the raw value is outside a table's or spline's points, and it doesn't extrapolate, or in no segment of a `piecewise` conversion |
  | `out_of_range` | the param's type can't hold the raw value (a JSON integer past an i64 param), or a `time` conversion gives it no instant (§7.1) |
  | `non_finite` | NaN or an infinity, read or produced by a conversion or a unit conversion |
  | `invalid` | a sentinel, or an `invalid_when` that holds (§7.2); for a composite, member values it lists (§7.4) |

  The first that applies, from the bottom up, is the quality. Any quality
  added later takes its place in this order. A string field's text is one
  of its param's states only when it equals the state's name code point
  by code point, with no normalization, as §2.3 compares member names:
  `e` followed by U+0301 isn't the state `é`.
- `value` is the param's value when the quality is `good`, and the raw
  value otherwise. By param type: `f64`, the number through its
  conversion, then from the field's unit into the param's (`units.md`
  §4); `i64` and `u64`, the integer; `bool`, a bool, or
  an integer that isn't 0; `str` and `bytes`, as read; `enum`, the state
  name from a `states` conversion, or a string field's text; `time`, the
  instant its `time` conversion gives.

### 7.4 Composites

A composite gives one `vec3` (x, y, z) or `quat` (w, x, y, z) sample from
its members, numbers through their conversions and then into the param's
unit (a geodetic position's latitude and longitude into `deg`), in the
composite's frame. There is no sample when any member is absent: when its
entry, or a struct or array entry holding it, is absent (a conditional
entry whose condition fails, an optional entry that finds nothing or
`null`), when its index is past a JSON array's end, or when it, or the
record element holding it, is a `null` element. Its quality is that of its
least trustworthy member; if that isn't `good`, every member is its raw
value as a binary64, with no conversion or unit applied (an integer is
its nearest binary64, §7.1), so a composite's value is always its frame
and binary64 members. Its `path` is the members' paths joined by `,`.
It has no `index` and no `time_offset`, even when its members are array
elements.

A composite's `invalid` (IR 2.6) lists raw member values that together
mean "no reading", where no member alone does: a velocity of three zeros,
say, when one component of a real velocity can be 0. Each list holds a
value for each member, in the members' order [`composite_shape`], an
integer the member can hold, as a numeric field's own sentinels are
[`value_range`]. When every member's raw value matches its value in one
of the lists, as it would match its own sentinel (§7.2), the composite's
quality is `invalid`; its members' own samples and engineering values
aren't changed.

A composite's `frame` is its source's, which validation requires to be
one consumers can convert into its param's frame. A vec3's frame converts
into itself and along any chain of these: `ECEF` and `ECI_J2000` into
each other (with time), `NED` and `ENU` into each other (axis order), and
`NED`, `ENU` and `GEODETIC` into `ECEF` (with the asset's position). A
quat keeps its frame. A param's frame is never `GEODETIC`, which is
latitude, longitude and altitude, a source's frame only. So:

| Param's frame | A vec3's source frame |
| --- | --- |
| `ECEF`, `ECI_J2000` | `ECEF`, `ECI_J2000`, `NED`, `ENU`, `GEODETIC` |
| `NED`, `ENU` | `NED`, `ENU` |
| `BODY` | `BODY` |

### 7.5 Engineering values

Any field or scalar element, mapped or not, has an engineering value:
its raw value through its conversion (a state name for `states`), or its
raw value if it has no conversion, in the field's own unit, not a
param's. Its quality follows the rules of §7.3 that need no param, with
a conversion or without: `invalid` for a sentinel or an `invalid_when`
that holds, `non_finite` for NaN or an infinity, and
`out_of_calibration`, `unknown_state` and, from a `time` conversion that
gives no instant, `out_of_range` from its own conversion; never an
`out_of_range` or a string's `unknown_state` that's about a param. When
its quality isn't `good`, its value is the raw value, as a sample's is
(§7.3). A JSON array's `null` element, which is no reading (§5.3), has
none, and neither has a checksum, which is no field.
Implementations SHOULD compute these on request, not while decoding.

## 8. Event time

A set's `time` gives each message's event time, a UTC instant (or, for
`boot`, a time since boot):

- **none:** ground time only.
- **`cuc`:** a CCSDS unsegmented time code at `offset_bits`:
  `coarse_bytes` of whole seconds, then `fine_bytes` of binary fraction,
  both big-endian (as CCSDS defines them, whatever the family's byte
  order), counted from `epoch` on its `scale`. The fraction is truncated
  to whole nanoseconds: `floor(fine * 10^9 / 2^(8 * fine_bytes))`.
- **`elapsed`:** the packet's `time_field`, a count of `unit`s (`s`,
  `ms`, `us`, `ns`) since `epoch` on its `scale`. An integer count is
  exact; a float count is multiplied by the unit in nanoseconds in
  binary64 and rounded down to whole nanoseconds. Unix time is seconds
  since `1970-01-01T00:00:00Z` on the `utc` scale. A packet without a
  `time_field` has ground time only.
- **`gps`:** GPS time: the week in the packet's field named by the source's
  `week_field`, and the time of week, in `unit`s, in its `time_field`
  (converted as for `elapsed`), from `1980-01-06T00:00:00` on the `gps`
  scale. With `week_bits`, the week field's value is taken modulo
  2^`week_bits` and the full week is the one congruent to it nearest the
  message's ground time: with `G` the ground time's week (its GPS label,
  §8.1, less the epoch, divided by 604,800 s and rounded down), the week
  is `w + c × 2^week_bits`, where `c` is `floor((G − w + 2^(week_bits − 1))
  / 2^week_bits)` and not below 0. A packet without a `time_field` has
  ground time only.
- **`iso8601`:** the string at `pointer`, which MUST be an RFC 3339
  instant: any UTC offset from −23:59 to +23:59, `T`, `t` or a space
  between date and time, `Z` or `z`, and any number of fraction digits
  (truncated to nanoseconds). A seconds value of 60 is accepted in any
  minute and reads as the last nanosecond of second 59 of that minute, as
  Unix time has no leap seconds (`23:59:60Z` is `23:59:59.999999999Z`).
  The range check applies to the instant in UTC, not the written date:
  `0000-12-31T23:00:00-02:00` is `0001-01-01T01:00:00Z` and accepted,
  while `9999-12-31T23:59:59-01:00` is past year 9999 and refused.
- **`boot`:** the packet's `time_field`, time since the asset booted, in
  the time source's unit, returned as it is; a packet without a
  `time_field` has ground time only.

A `time_field` and a GPS week field are top-level fields that are
unconditional and not optional; validation refuses anything else
(`reference_type`). They, and a correlation's `clock_field` and
`boot_field`, are read raw, as counts: validation refuses a `conversion`
on them, and any `unit` but the one the source counts them in
(`reference_type`): a `time_field`'s and a `boot_field`'s the source's
`unit`, a `clock_field`'s the correlation's `clock_unit`, a GPS week
field's `wk`. Restating it lets a time field map to a param in another
unit (uptime in `ms` to a param in `s`) while event time reads the count.
An `elapsed` source's `time_field` and a correlation's `clock_field`,
which count from an epoch, may instead restate what they count as a
`time` conversion (IR 2.6), with the source's `epoch`, `scale` and
`unit` (the correlation's `epoch`, `scale` and `clock_unit`) and no
`fraction_bits` [`reference_type` otherwise], so the field maps a `time`
param while event time reads the count; such a conversion gives the
instant event time does.
A `time_field` or GPS week field that holds one of its sentinels (§7.2)
has no reading, so the packet has ground time only, whatever the other
field holds: the sentinel check comes first. By source, a `time_field` is a `uint` (`boot`); a
`uint`, `int` or `float` (`elapsed`); a `uint` or `float` (`gps`); a GPS
week field and a correlation's `clock_field` and `boot_field` are `uint`.
Every packet with a `time_field` in a `gps` set has the week field.

An event time that can't be read (bits past the end, no string at the
pointer, text that isn't an RFC 3339 instant, a count that isn't a
number, an instant outside years 0001 to 9999) is [`invalid_time`].

### 8.1 Time scales and leap seconds

A `cuc` or `elapsed` source, and a correlation (§8.2), states its `scale`:
`utc`, `tai`, `gps` or `tt` (`gps` time is always on the `gps` scale).
The epoch's date and time are read on that scale, whatever the `Z` its
RFC 3339 form ends with: `1958-01-01T00:00:00Z` on `tai` is 1958-01-01
00:00:00 TAI. The count is added to it, giving a *label*: nanoseconds
since 1970-01-01T00:00:00 on the scale, every day counted as 86,400
seconds.

- **`utc`:** the label is the Unix time of the instant. Like Unix time it
  has no leap seconds; a clock that counts them is on another scale.
- **`tai`:** International Atomic Time, which counts every second and so
  runs ahead of UTC by the leap seconds. With `A` the TAI − UTC in effect,
  the instant is the label less `A`. TAI − UTC is the offset of the last
  table entry whose UTC start is at or before the instant, which as a TAI
  label is the last entry whose start plus its offset is at or before the
  label. A label at or after an entry's start plus the previous entry's
  offset (the first entry's previous offset is its own, so no leap second
  precedes it) but before its start plus its own offset falls inside that
  entry's leap second (`23:59:60` UTC), and is the instant before the
  entry starts: `23:59:59.999999999`. An entry whose offset falls (a
  negative leap second) has no such interval.
- **`gps`:** GPS time, 19 seconds behind TAI: the label plus 19 s,
  converted as `tai`.
- **`tt`:** Terrestrial Time, 32.184 seconds ahead of TAI: the label less
  32.184 s, converted as `tai`.

Before the table's first entry, its offset (10 s) applies; after its last,
the last. MDL doesn't reproduce UTC before 1972-01-01, whose offsets were
fractional and drifting (and 0 at the 1958 TAI epoch): instants on `tai`,
`gps` or `tt` before then apply 10 s, and may differ from historical UTC
by up to 10 s. Implementations MUST use this table, which follows IERS
Bulletin C 72 (July 2026): no leap second at the end of 2026, and 37 s
from 2017 on. It is known to be right until **2027-07-01T00:00:00Z**, the
next date a leap second could be inserted; event times on `tai`, `gps` or
`tt` from then on use its last offset, and may differ by a second from a
newer table. A new IERS bulletin is a new version of this table.

| From (UTC) | TAI − UTC | From (UTC) | TAI − UTC |
| --- | --- | --- | --- |
| 1972-01-01 | 10 s | 1985-07-01 | 23 s |
| 1972-07-01 | 11 s | 1988-01-01 | 24 s |
| 1973-01-01 | 12 s | 1990-01-01 | 25 s |
| 1974-01-01 | 13 s | 1991-01-01 | 26 s |
| 1975-01-01 | 14 s | 1992-07-01 | 27 s |
| 1976-01-01 | 15 s | 1993-07-01 | 28 s |
| 1977-01-01 | 16 s | 1994-07-01 | 29 s |
| 1978-01-01 | 17 s | 1996-01-01 | 30 s |
| 1979-01-01 | 18 s | 1997-07-01 | 31 s |
| 1980-01-01 | 19 s | 1999-01-01 | 32 s |
| 1981-07-01 | 20 s | 2006-01-01 | 33 s |
| 1982-07-01 | 21 s | 2009-01-01 | 34 s |
| 1983-07-01 | 22 s | 2012-07-01 | 35 s |
| | | 2015-07-01 | 36 s |
| | | 2017-01-01 | 37 s |

Going the other way, for `gps` week resolution (§8) and for encoding
telemetry (`encoding.md` §9.4), a UTC instant's label on a scale is the
instant plus the TAI − UTC in effect at it (less 19 s for `gps`, plus
32.184 s for `tt`).

### 8.2 Correlation

Turning boot time into an instant takes state across messages, which a
decoder doesn't keep. A consumer that does (MDL offers one) keeps, per
family and asset, the instant the asset booted, from the latest
`correlate` packet it has observed, in the order messages arrive, the
message's own included: the instant its `clock_field` gives, a count of
`clock_unit`s since the correlation's `epoch` on its `scale` (converted
as §8.1; Unix time is `1970-01-01T00:00:00Z` on `utc`), minus its
`boot_field` (in the time source's unit), both read at one moment. If
either clock's quality isn't `good`, the packet teaches nothing: its
engineering quality (§7.5), whether or not it's mapped, which for these
unconverted fields is `invalid` when it holds one of its sentinels and
`good` otherwise. The counts are taken exactly, however large: a 64-bit
count of seconds is some 1.8 × 10^28 nanoseconds, past what 64 bits hold
(96 are enough). A `clock_field` instant past year 9999 is no fault in
itself, but a boot instant outside years 0001 to 9999 is no instant, so a
packet giving one teaches nothing too. A packet that teaches nothing
leaves the asset's boot instant as it was. A boot time's instant is the
boot instant plus the boot time, if that's within years 0001 to 9999;
otherwise its message has no instant. Messages before an asset's first
correlation have no instant; those between a reboot and the next
correlation get the previous boot's. Boot instants are ordinary instants,
so a consumer can save and restore them across restarts. The runtime API
gives the boot instant each correlation packet teaches with its decoded
message (`api.md` §3.1, `booted`), so the consumer keeps only the latest
one per family and asset.

## 9. Error codes

| Code | Where |
| --- | --- |
| `wrong_encoding`, `invalid_json`, `unreadable_locator`, `unknown_asset`, `unknown_version`, `unknown_set`, `missing_set`, `unexpected_set` | routing (§3) |
| `no_packet` | identification (§4) |
| `too_short` | length (§5.1) |
| `past_end`, `no_terminator`, `invalid_text`, `empty_element`, `bad_length`, `missing_value`, `wrong_type`, `out_of_range`, `bad_checksum` | an entry (§5); the error names the entry's path, which is empty for the document (§5.3) |
| `invalid_time` | event time (§8) |
| `invalid_layout` | a definition that didn't pass validation; never for one a build accepts, though a store an earlier release built can give it for a checksum that starts before its `from_bits` (§5.6), for text, bytes or a whole-byte value that a struct ending in an entry of no bits puts inside a byte (§5.2), or, written, for records such an entry takes past a packet's exact length or into another entry |
