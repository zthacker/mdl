# Encoding

Status: normative from IR v2 (`mdl_version` 2) on. The key words MUST,
MUST NOT, SHOULD and MAY are to be interpreted as described in RFC 2119.

Encoding turns a canonical command and its arguments into the payload of
a set's command packet, and values for one of a set's telemetry packets
into the payload an asset sends (§9). Two implementations given the same
artifacts and request MUST produce the same payload byte for byte, or the
same error code; the encoding cases of [conformance.md](conformance.md)
§3 are examples of this document that every implementation runs.
Encoding is a pure function of those inputs.

A command encodes completely or not at all. Any failure in this document
refuses the whole request with the code in brackets. An encoder never
clamps, truncates or substitutes a value.

`decoding.md` defines bits, byte orders, text encodings, positions and
checksums; this document uses those definitions and doesn't repeat them.

## 1. Inputs

- **Artifacts:** a family, its sets, and the catalogs they pin, loaded and
  validated, as for decoding.
- **The request:**
  - the set that encodes the command, by name [`unknown_set`]. An asset's
    binding names its set when its family has no version locator; with a
    version locator, the caller chooses;
  - the canonical command, which the set MUST encode
    [`unknown_command`];
  - arguments: values by name, each a bool, an integer (−2^63 to
    2^64 − 1), a double, text or bytes, or for a list argument a list of
    these, and for a list of lists a list of such lists;
  - the target: the native id of the asset the command is sent to,
    needed only by a packet with a target field (§3.3);
  - link values: raw values by name, which a packet's link fields hold
    (§3.7). Each name MUST be one the family's `link` declares (IR 2.4),
    whether or not the packet writes it [`unknown_link`]; a declared
    value the packet doesn't write is ignored, so a link can give every
    command all the values it supplies. The names are checked after the
    command and before the arguments, in code point order, so the first
    undeclared name in that order is the error.

## 2. Arguments

### 2.1 Resolution

- Each given argument MUST be one of the command's
  [`unknown_argument`], given once [`duplicate_argument`].
- An argument left out takes its default, the packet's where it gives
  one (§2.6); one without a default is [`missing_argument`], as is one
  the packet requires (§2.6), whatever the catalog's default. The result
  lists the defaulted arguments.
- Arguments are checked in two passes, and the first problem is the
  error. First the given names, in the order given [`unknown_argument`,
  `duplicate_argument`]; then every argument of the command, in catalog
  order: a given value by its type, range and list (§2.2, §2.3, §2.5),
  then by §2.4, or a left-out one by its default [`missing_argument`].
  So a request built from a map,
  whose keys come in no particular order, is refused the same way
  however they come.

### 2.2 Types

Numbers compare by value: `3`, `3.0` and an unsigned `3` are the same
number.

| Argument type | Accepts |
| --- | --- |
| `f64` | a double, or an integer a double holds exactly |
| `i64`, `u64` | an integer, or a double with no fraction, within the type's range [`out_of_range`] |
| `bool` | a bool |
| `str` | text |
| `bytes` | bytes |
| `enum` | text naming one of its states [`unknown_state`] that the packet accepts (§2.6) [`unsupported_state`] |
| `time` (IR 2.6) | an instant |

Anything else is [`wrong_type`], not `out_of_range`: a double with a
fraction for an integer argument, or an integer a double doesn't hold
exactly for an `f64` one. A double for an `f64` argument MUST be finite
[`non_finite`].
Defaults are values like any other: a bytes default is written in the catalog
as lowercase hex, an integer past ±(2^53 − 1) as a decimal string, and a time
default as an instant in its one spelling (`bindings.md` §2),
`"2026-01-01T00:00:00Z"`. A list argument's default is a JSON array of them
(§2.5). A number with no fraction is an integer when it's in the i64 range and
a double past it, as canonical JSON reads it, so an `f64` default of 1e21 is
written as a number and an integer argument's wide default as a string.

Validation guarantees that a default encodes in every command packet that
encodes its argument and doesn't require it (§2.6): it becomes a raw value
its field holds (§3.1 to
§3.4), and a length its length field holds (§3.5); each value of a list
default does so in the array's element, or in its record's field. So a
request that leaves an argument out never fails on the argument's default.

### 2.3 Ranges

A numeric argument with a `range` MUST lie within it, ends included, and
within the packet's where it gives one (§2.6) [`out_of_range`]. Only a numeric
argument has one: validation refuses a range on any other, a `time` argument's
included [`param_shape`]. A range's ends are values of the argument's type,
written as defaults are (§2.2): an `f64` argument's are numbers, and a `u64`
or `i64` argument's are integers, written past ±(2^53 − 1) as decimal strings,
so `{ "min": 1, "max": "1152921504606846975" }` is 1 to 2^60 − 1. Validation
reports an end as it reports a default: an end past ±(2^53 − 1) written as a
number is `unsafe_integer`, one within it written as a string
`integer_as_string`, and an end that isn't a value of the argument's type (a
fraction, other text, an integer the type doesn't hold) `value_range`. An
integer is compared with a bound exactly, not after converting it to a double.

### 2.4 Arguments a set leaves out

A set may leave out an argument that has a default (an older layout, from
before the argument was added). With that set the argument can only be
its default; any other value is [`not_default`].

### 2.5 Lists

An argument with `list` takes a list of values, and one without takes a
single value [`wrong_type`]. The list's length MUST lie within `list`'s
`min` and `max`, ends included, an absent end being open
[`list_length`]. Then each value is checked as §2.2 and §2.3 check a
single value, against the argument's type, states and range; the first
value that fails is the error, naming its index (counted from 0).

A list of lists (IR 2.5) is an argument whose `list` has `each`: each of
its values is a list in turn, whose length MUST lie within `each`'s
`min` and `max` [`list_length`], and that `each` may have an `each` of
its own, one level for each dimension of the array that encodes the
argument (§3.6). A value that isn't a list where one is due is
[`wrong_type`]. Values are checked in order, a list's length before its
values, and the first that fails is the error, naming its index and the
index of each list it's in, from the outermost (`value 1: value 0:`).
Lists nest at most 32 levels (validation refuses deeper ones,
`nesting_depth`), so an array of arrays that encodes one has at most 32
levels, where a telemetry array of arrays may have 33.

A list argument's default is a list whose length lies within `list`, each
value one its type, states and range allow, or for a list of lists a list
within `each` in turn. Lists that go together (§3.6) have defaults that
do: those that fill one array's records have one shape (one length, and
in an array of arrays as many lists, each as long, at every level), and
those that a count field counts give it one value, which it can hold:
the lists of arrays that share the field (one length when the arrays'
`multiply` and `add` agree), and the lists at a level of an array of
arrays that a field counts (one length). Validation guarantees both, so
the defaults of a command's lists encode together; a caller's list that
disagrees with a defaulted one is [`bad_count`]. As for any argument with
a default, a set may leave a list argument out (§2.4), and then only its
default can be sent: a list equal to it value by value, in order.

### 2.6 A packet's own limits

A command packet MAY narrow what it accepts of the arguments it encodes
(`arguments`, IR 2.2), as a vendor's packet under a fleet's catalog does:
by argument name, a `range`, a `default` or both, in `unit`, the
argument's when it's left out; for an enum argument, the `states` it
accepts; and whether it's `required` (both IR 2.3).

- A value is checked against the catalog's range and the packet's, so
  it MUST lie within both [`out_of_range`], whose message names the
  range the two leave (`0 to 60`) and, when the catalog's alone would
  allow the value, says that range is the set's and gives the catalog's.
  A packet range wider than the catalog's narrows nothing. A list
  argument's values are each checked.
- An enum argument's `states` are those of the catalog's states the
  packet accepts, as a vendor whose flight software lacks a mode does. A
  state the catalog has and the packet doesn't accept is
  [`unsupported_state`], whose message names the states it accepts; a
  name the catalog doesn't have is [`unknown_state`], as without them. So
  a consumer can tell a state no asset has from one this packet doesn't.
  A list argument's values are each checked. Listing every state isn't
  the same as leaving `states` out: it fixes what the packet accepts, so a
  state a later catalog adds isn't accepted there and its field needn't
  give it a raw value, where without `states` the packet accepts every
  state its catalog has.
- The packet's default is the argument's default with that packet; the
  catalog's is used only where the packet gives none.
- `required: true` means every request sent with the packet gives the
  argument, as a vendor's packet needs a value the fleet's catalog lets
  other vendors leave out. Left out, it's [`missing_argument`], whose
  message says the set requires it, even where the catalog has a
  default: that default isn't sent with the packet. `false` is the
  default. An argument the catalog gives no default may be required too:
  that changes nothing now, and keeps the packet's meaning if a later
  catalog gives it one.
- A `unit` other than the argument's converts the range's ends and the
  default into the argument's unit (`units.md` §4) before anything is
  compared, which only an `f64` argument's limits can need: an integer
  argument's are in its own unit.
- Validation guarantees that each names an argument of the command
  [`unknown_argument`] that the packet encodes [`unmapped_argument`] and
  gives a range, a default, states or `required` [`empty`], in a unit other
  than the argument's own, which is what leaving it out means
  [`explicit_default`, when building: a stored build an earlier release
  wrote with it still opens, `compatibility.md` §7], that converts
  [`unit_mismatch`], given only beside
  a range or a default, the values it's for [`command_shape`]; that
  `required` is written only
  as `true` [`explicit_default`] and never beside a default of the
  packet's own, which would never be sent [`required_default`]; that the
  two ranges share a value [`value_range`]; that states are given only
  for an enum argument [`param_shape`], at least one [`empty`], each one
  of the argument's states [`unknown_state`, suggesting the closest name]
  listed once [`duplicate_name`] and in the catalog's order
  [`not_sorted`], so a set of states has one spelling and a set one
  digest; and that the default
  the packet sends is one both ranges allow and one of its states
  [`default_value`]. A packet that requires an argument sends no default,
  so the catalog's isn't checked against it. Its other guarantees (§2.2,
  §2.5, §3.1) hold for the argument as the packet narrows it, so a packet
  that keeps an argument to what its field holds encodes it, whatever the
  catalog allows.
- Decoding a command (§7.4) tests a value against the narrowed range and
  states, and an argument the packet leaves out decodes to its default as
  above.

### 2.7 Members a request leaves out

A field of a JSON command packet that holds an argument MAY be
`optional: true` (IR 2.7), for a receiver that fills in a member its
command leaves out.

- A request that gives the argument writes the member, whatever the
  value: one equal to the default is written as any other is.
- A request that leaves the argument out writes no member at the field's
  pointer. The argument is its default, the packet's where it gives one
  (§2.6), and the result lists it as defaulted, as it lists every argument
  a request leaves out (§2.1). An object that would hold only such
  members isn't written either, since objects are created as members are
  written (§5).
- Nothing else leaves a member out. An encoder never drops a value a
  request gives, and never writes one the request didn't give at an
  optional field.
- The default is then the receiver's to apply, so here the definitions
  state what the receiver does, where a default that is sent can't be
  wrong about it. A packet whose receiver fills in another value than the
  catalog's default gives that value as its own default (§2.6).
- Decoding (§7.4) reads a member that's missing, or `null`, as the
  argument left out: the argument is its default and is listed as
  defaulted. A member that's there is its value and isn't listed, one
  equal to the default too. So a decoded command says whether the member
  held a value. A missing member's default is the value the definitions
  give, never one read through the field: where a field's conversion
  doesn't undo its inverse exactly (§3.1), a member that was written from
  the default decodes to what its raw value converts to, which can differ
  from the default a missing member has.
- A missing member is whatever its pointer doesn't find
  (`decoding.md` §5.3): the member itself, or an object on the way that's
  missing, `null` or not an object. A member under another name is a key
  no field reads (§7.3), so decoding can't tell a misspelt member from
  one left out: both are the default.
- The default a missing member has is the one in the set that decodes
  it, its catalog's included, which the set's `def_version` names. A
  payload kept with the `def_version` it was sent with decodes to the same
  default for good; decoded with a later set whose default differs, it's
  that set's. A default that must not move with the catalog is given as
  the packet's own.
- Validation guarantees that `optional` is given only on a field at the
  top of the packet, not in an array's records, and not on an array
  [`command_shape`]; in a JSON family [`wrong_encoding`]; as `true`
  [`explicit_default`]; on a field that holds an argument, not a value,
  the target or a link value; and that the argument has a default with
  the packet and the packet doesn't require it (§2.6) [`command_shape`].
  So a constant that identifies the packet (§7.2) is always there.

## 3. Raw values

Each field of the packet gets one raw value, from exactly one source, as
does each field of an array's records; scalar elements get theirs from a
list argument (§3.6).

Raw values are worked out entry by entry, in order: a field's from its
source, an array's elements in index order, and for an array of records,
first the comparison of its lists' lengths, then each record's fields in
entry order. Then, in a binary payload, length fields, in the order of
the entries whose lengths they hold (§3.5), and then arrays' counts, in
entry order (§3.6). The first problem is the error.

### 3.1 Arguments

An argument becomes its field's raw value:

- **unconverted:** as it is (a bool into an integer field is 0 or 1; an
  enum into a string field is the state's name);
- **`linear`:** `(value − offset) / scale`;
- **`states`:** the raw value listed for the state's name. Validation
  guarantees that the conversion names only the argument's states, each
  once, and lists a raw value for each state the packet accepts (§2.6),
  every state of the argument where the packet doesn't say
  [`canonical_type`]. It may list one for a state the packet doesn't
  accept, which decoding a command names and then refuses (§7.4);
- **`table`** with `linear` interpolation whose values only rise or only
  fall: the table read backwards, from value to raw: its points with raw
  and value swapped (and reversed, if the values fall), as a linear table
  (`decoding.md` §7.1), extrapolating if the table does;
- **`time`** (IR 2.6): a `time` argument's instant as the count or the
  text `decoding.md` §7.1 reads. A count is from `epoch` on `scale`: the
  instant as a label on the scale (`decoding.md` §8.1) less the epoch's,
  `d` nanoseconds. In an integer field it's the integer nearest `d ×
  2^f / u`, `u` being the unit in nanoseconds and `f` the
  `fraction_bits` (0 when absent), ties away from zero, worked out
  exactly; in a float field, the binary64 nearest `d / u`, ties to even.
  Text is the instant in its one spelling (`bindings.md` §2): 12:00:00.25
  on 1 June 2026 is `"2026-06-01T12:00:00.25Z"`, which a `fixed` buffer
  without a terminator or a size tag holds only if it's exactly that
  long (§3.4) [`bad_length`];
- **any other conversion** (`poly`, `spline`, a `step` table, a table whose
  values rise and fall, `piecewise`): the field's `inverse`, a `linear`,
  `poly`, `table` or `piecewise` (IR 2.6) conversion from value to raw,
  applied to the value: the ends of a `piecewise` inverse's segments are
  values in the field's unit. The first kinds invert exactly and take no
  `inverse`; these need one.

Decoding a count written for an instant gives an instant at most half a
step of the count, and the nanosecond decoding rounds down, from it
(`decoding.md` §7.1): 12:00:00.6 written in whole seconds is 12:00:01.

An `f64` argument's value is first converted from the argument's unit
into the field's (`units.md` §4), so 25 `Cel` into a `K` field is 298.15
before its inverse; ranges stay in the argument's unit. Other argument
types are in their field's unit already.

Arithmetic follows `decoding.md` §7.1: binary64, each operation rounded
on its own in the order written, no fused multiply-add, no reciprocal. A
linear inverse subtracts, then divides; it does not multiply by `1 /
scale`. So 0.15 at scale 0.1 is 1.4999999999999998, and an inverse
`[-0.1, 10]` at 0.36 is 3.4999999999999996.

Validation guarantees that an argument encoded through anything but a
`linear`, `states` or `time` conversion has a range with both ends; that both
ends go through the inverse (inside an inverse table's points, unless it
extrapolates); that the raw values they become, rounded as below, lie inside
the field's table's or spline's points, unless it extrapolates; and that an
explicit `inverse` only rises or only falls over the range: that its values
never both increase and decrease from one input to the next, the inputs being,
for a `table`, `min`, the raw value of every point strictly between `min` and
`max`, and `max` (which checks it exactly), and for a `poly`, the 4097 points
`min + (k × (max − min)) / 4096`, for k from 0 to 4096. A `linear` inverse
always qualifies. It also guarantees that the range's ends, in the field's
unit, through the inverse and rounded as below, fit an integer field (its size
in a binary payload, 64 bits in a JSON one), so every value in range does. An
absent end is the argument type's own, which for an unconverted `u64` or `i64`
argument is compared as the integer it is: such an argument needs no range to
fill a 64-bit field. A `bool` argument's integer field holds 1, which a 1-bit
`int` doesn't. In a float field, each end the range gives becomes a finite raw
value, a finite binary32 for a 32-bit field; an absent end isn't checked, so
an argument without a range can still be [`raw_range`] past binary32's
largest. A `time` argument has no range, so nothing says its field holds every
instant: one it can't is [`raw_range`] (in 48 bits holding 2^-16 s steps from
1958, 2094 and on).

For a `piecewise` conversion or inverse (IR 2.6), validation guarantees that
every value of the range is in a segment of the inverse, and that every raw
value between what the range's two ends become is in a segment of the
conversion: in an integer field, every integer between them, and in a float
field, every binary64 value, in a 32-bit one too. A `piecewise` inverse's
values, from each segment that holds a value of the range to the next, never
both increase and decrease. The inputs are, for a segment that's `linear`, the
least and the greatest binary64 value that both it and the range hold, and for
one that's `poly`, the 4097 points between those two, the last being the
greatest itself, which the sum above may round past, each through that
segment's own conversion. Within a segment its values are compared as they are;
the last of one segment and the first of the next, rounded as below, so a step
back where two segments meet that rounding hides is none. The range in all these
checks, `min` and `max` among them, is in the field's unit.

A result for an integer field is rounded to the nearest integer, ties away
from zero (0.25 s at 0.1 s per count is raw 3; the two results above are
raw 1 and raw 3). A result for a 32-bit float field is rounded to the
nearest binary32, ties to even, subnormals kept. The raw value MUST fit
its field [`raw_range`]: an integer within the field's size (binary) or 64
bits (JSON), a float finite, a binary32 finite after rounding.

### 3.2 Constants

A field's `value` is its raw value. In a bool field 0 is false and 1 is
true. In a bytes field (IR 2.6) it's the field's bytes in lowercase hex,
two digits a byte, exactly the field's length, which is a `fixed` length
with no terminator or size tag (`decoding.md` §4).

### 3.3 Target

A field with `"target": true` holds the target's native id
[`missing_target`]. Empty text is no native id (`api.md` §1), so it names
no target either, in any target field [`missing_target`], before the id's
type is checked. An integer field takes an integer id that fits it
[`target_type`, `raw_range`]; a string field takes the id's text, an
integer id written in decimal. A packet without a target field ignores
the target, empty or not.

### 3.4 Strings and bytes

In a binary payload, text is written in the field's encoding: UTF-8 as it
is, ASCII only below 0x80, Latin-1 only up to U+00FF [`invalid_text`].
Then, by the field's length:

- `fixed`: the bytes MUST be exactly that many [`bad_length`]; the
  caller pads a shorter value, and decoding keeps the padding;
- `fixed` with a `terminator`: the bytes MUST be at most that many
  [`bad_length`] and MUST NOT contain the terminator byte
  [`contains_terminator`]; the terminator fills the rest of the length
  (none when the bytes fill it), so a NUL terminator pads as C's
  `strncpy` does and a space pads with spaces;
- `fixed` with `leading_size_bits` (IR 2.5): the bytes MUST be at most
  that many less the tag's [`bad_length`]; the tag holds their count, in
  the field's byte order, and MUST hold it [`bad_length`]; zeros fill the
  rest of the length;
- `terminator`: the bytes MUST NOT contain the terminator byte
  [`contains_terminator`], which is written after them;
- `field`: any length the length field can give (§3.5); with a
  `terminator` (IR 2.5), the bytes MUST NOT contain it
  [`contains_terminator`], and one is written after them; with
  `leading_size_bits` (IR 2.5), a tag holding their count, which it MUST
  hold [`bad_length`], is written before them;
- `remaining`: any length.

Validation guarantees that the name of every state of an `enum` argument
that a string field writes is text the field can hold, as above. The
catalog doesn't bound a `str` or `bytes` argument's length, so a caller's
value can still be [`bad_length`].

### 3.5 Lengths

A field that a later entry takes its length from holds that entry's byte
length `n` as `(n − add) / multiply`, which MUST be a whole number of at
least 0 that fits the length field [`bad_length`, on the entry whose
length it is]. `n` is the whole buffer: the value, and its terminator or
size tag (§3.4).

A binary command packet may have a `length` (IR 2.5), as a telemetry
packet may (`decoding.md` §5.1). The payload is extended to an `exact`
or `at_least` length (§4). Validation keeps every entry within an
`exact` length but one that runs to the packet's end (a `remaining`
length or count) and the entries after it, so that one's value MUST
leave the payload no longer than the length; and once the payload is
extended, it MUST end where the payload does, or where the entries after
it start (IR 2.5), as decoding reads it [both `bad_length`, on the entry
that runs to the end]. A `field` length's field holds the payload's byte
length `n`, known once the packet is laid out (§4), as
`(n − add) / multiply`, which MUST be a whole number of at least 0 that
fits the field [`bad_length`, on the field]. Validation guarantees that
the field takes no argument, constant, link value or target, and gives
no entry its count or length.

### 3.6 Arrays

An array encodes list arguments, one element per value:

- **scalar elements:** element *i* is the value *i* of the array's
  `argument`, turned into a raw value as §3.1 to §3.4 turn a field's, the
  element taken as a field (its type, size, conversion, `inverse`, unit,
  text and length);
- **struct elements (records):** record *i* holds, in each field that
  names an argument, that list's value *i*, and in each field with a
  `value`, the constant, each as §3.1 to §3.4 say. The lists a record's
  fields take MUST have the same length [`bad_count`], which is the
  number of records;
- **array elements (an array of arrays, IR 2.5):** a list of lists,
  element *i* being the array that list *i* fills, level by level down
  to the innermost elements, which are scalars or records as above. The
  argument's `list` bounds the outer array, its `each` the arrays inside
  it, and so on, so the list has a level for each level of arrays
  (validation guarantees it). The lists a record's fields take MUST have
  the same shape [`bad_count`]: at every level, as many lists, each as
  long.

The array's `count` then holds:

- `fixed`: the number of elements MUST be the count [`bad_count`];
- `field`: the count field holds the number of elements `n` as `(n −
  add) / multiply`, which MUST be a whole number of at least 0 that fits
  it [`bad_count`]. Several arrays may take their count from one field;
  each MUST give it the same value [`bad_count`, on the later array], so
  arrays with the same `multiply` and `add` hold lists of one length. A
  field gives one length or counts arrays, not both (validation
  guarantees it);
- `remaining`: any number of elements.

In an array of arrays each level has a count, the entry's and then each
element array's, which holds as above for every array at its level: a
`fixed` count is the length of each, and a count field holds the length
they all have [`bad_count`, naming the field and two lengths that
differ], so the lists at a level a field counts have one length. A count
field whose level holds no arrays (an array above it is empty) counts
nothing, and its raw value is 0.

Validation guarantees that every list the catalog allows fits, level by
level, `each` against the arrays inside: a `fixed` count is the list's
`min` and `max` both, and a count field holds the list's `max` and has
an `add` no greater than its `min`. Below the first level a count field
counts every array there, so its lists' `min` is at least 1: an array of
no elements takes no bits, and decoding refuses it (`decoding.md` §5.5,
[`empty_element`]). Only a `multiply` the length doesn't divide, lists
of different lengths or shapes in one array's records or at a level a
field counts, and arrays sharing a count that disagree remain
[`bad_count`].

A problem with one element is that element's error, naming its index
(each index, from the outermost, in an array of arrays), and for a
record the field.

### 3.7 Link values

A field with `link` (IR 2.4) holds the raw value the request gives by
that name: what the sender's link supplies when it sends the command,
such as a sequence count [`missing_link`]. The value is checked as a raw
value given for telemetry is (§9.2): against the field's type
[`wrong_type`] and its size and length [`raw_range`, `bad_length`,
`invalid_text`, `contains_terminator`]. A binary float field takes any
value, NaN and the infinities included, a 32-bit one rounded to the
nearest binary32 and a NaN written as §4 writes one; a JSON one takes a
finite number.

Validation guarantees that a link field is at the top of its packet,
never in an array's records, with no `conversion` or `unit`; that the
name is one its family's `link` declares; and that a packet holds each
link value at most once, so its payload can't hold two copies that
disagree. A link value is a raw value like any other, worked out in its
place among the entries (§3): a length or count is never one, and a
checksum after it covers it.

## 4. Binary payloads

- **Positions.** Each entry is written where decoding reads it (§5.2 of
  `decoding.md`): at its `offset_bits`, or where the previous entry ended.
  Validation guarantees that no two entries overlap. An array's elements
  follow one another from the array's position: a scalar element takes
  the bits a field of its shape takes, and a record lays its entries out
  from its own start, as `decoding.md` §5 lays out a struct's, ending at
  the furthest end of its entries.
- **Values.** Integers and bools are written as `decoding.md` §2.1 reads
  them, in the field's `byte_order` or else the family's, and in the
  family's `bit_order`, an `int` in its size in its signed form (two's
  complement unless `signed` says otherwise), 0 always as the zero with no
  bits set; floats as IEEE 754 binary32 or binary64, in the same byte
  order, a value in a 32-bit field as its nearest binary32 (§3.1) and a
  NaN with its sign and the top 23 of its 52 fraction bits, the quiet bit
  (the top one) set when those are all 0, which would write an infinity.
  So a NaN decoding read from a 32-bit field (`decoding.md` §2.1) is
  written back bit for bit. Strings and bytes start on a byte boundary. An `int` in sign-magnitude or
  ones' complement holds ±(2^(n−1) − 1), one negative value fewer than
  two's complement, which is the range its arguments are checked
  against.
- **Padding and gaps.** Bits no entry covers, padding and what an align
  skips (IR 2.6) included, are 0.
- **Size.** The payload ends where its furthest entry ends (after its
  last bit, or at its start for an entry that takes no bits, such as an
  empty `remaining` value), rounded up to a whole byte, and is then
  extended to an `exact` or `at_least` length (§3.5).
- **A length field** (§3.5) is written once the size is known, before
  the checksums, so a checksum after it covers it.
- **Checksums** are written after every other entry, in order of
  position, so a checksum covers the final value of any checksum before
  it. Each is computed as `decoding.md` §5.6 defines and stored in the
  byte order it names, else its family's, or its algorithm's own. An
  `iso8473` checksum is always written as
  computed, never as 0x0000.

## 5. JSON payloads

The payload is one JSON object, `{}` for a packet with no entries. Each
field's raw value is written at its pointer, with objects created along
the way; every pointer token is an object key. An optional field whose
argument the request left out is the one entry that isn't written
(§2.7), and a payload none of whose entries is written is `{}`. An array is written at its
pointer as a JSON array of its elements, in order: a scalar element as a
field's value, a record as an object with each of its fields at its
pointer inside it. Validation guarantees that no pointer of a command
field, array or record field is empty (the whole object) and that, among
the entries of one object, no pointer equals another or leads into it.

The text is written as the JSON Canonicalization Scheme (RFC 8785) writes
JSON: no whitespace, object members in order of their keys' UTF-16 code
units, strings escaped as it requires, and doubles as ECMAScript's
`Number.prototype.toString` writes them with ECMA-262's Note 2, as RFC
8785 requires: the fewest digits that read back as the double; of those,
the one nearest it; and of two equally near, the even one (`1.5`, `0` for
0.0 and −0.0, `1e+21`; `5e-324` for the least subnormal, which `3e-324` to
`7e-324` all read back as; and `1214.1973266601562` for
1214.19732666015625, not the equally near `1214.1973266601563`). The one
difference is integers: an integer field's value is written in exact
decimal digits whatever its size, where RFC 8785 would write the nearest
double. So a payload whose integers are all within ±(2^53 − 1) is RFC 8785
canonical JSON.

## 6. The result

- the payload: bytes, or the JSON text as UTF-8. A binary packet with no
  entries has an empty payload, which the link frames on its own;
- the packet, whose `metadata` the link frames the payload with;
- the set's digest, to record with what was sent;
- the raw value of each field and checksum, and each array's elements
  (raw values, or records of them), as decoding the payload gives them:
  an optional field that wasn't written (§2.7) has none;
- the defaulted arguments, in catalog order;
- the command's `deprecated` note, if it has one. A deprecated command
  still encodes; a caller SHOULD warn;
- the packet's significance and verifiers (§10), which encoding doesn't
  read.

## 7. Decoding commands

Decoding a command turns a command payload back into its catalog command
and arguments: what a simulated asset does with a command it receives,
and what command history records. It is the inverse of §1 to §6: every
payload an encoder writes MUST decode, and its arguments MUST encode to
the same payload again wherever §7.4 says they do.

### 7.1 Inputs

The artifacts, the set that decodes the payload, by name (as for
encoding, the caller chooses) [`unknown_set`], and a message as
`decoding.md` §1 defines it: the payload and the link's metadata. The
payload MUST be in the family's encoding [`wrong_encoding`,
`invalid_json`]. A command packet's metadata is part of its identity
(§7.2), so the message MUST carry the metadata the link framed the
command with; command history keeps it with the payload.

### 7.2 Identification

A command packet's keys are its metadata, by value, and its constant
fields that can be read without decoding anything else:

- binary: integer and bool fields at static positions (`decoding.md`
  §5.2), as the raw unsigned bits they write, read in the field's byte
  order as `decoding.md` §4 defines a key (an `int` 8-bit −1 and a `uint`
  8-bit 255 are the same key and value); bytes fields of a fixed length
  (IR 2.6) at static byte-aligned positions, as the bytes they hold; and
  fixed-length string fields at static byte-aligned positions, as the
  bytes they write. A bytes constant and a string constant that write the
  same bytes there are the same key and value. In a buffer
  with a `terminator`, only the value and the one terminator after it
  are certain, so those bytes are the key (all of the buffer when the
  value fills it): `"PING"` in an 8-byte NUL-terminated buffer is the
  5-byte key `PING\0`. Constants of one length then share a key, and
  constants of different lengths are different keys; and string fields
  that run to the end (`remaining`) at static byte-aligned positions, as
  the bytes they write, compared with everything from their position to
  the payload's end but for the entries after them (IR 2.5), which sit
  there (`decoding.md` §5.2): `"rate"` doesn't match a payload ending
  `rate_limit`, and `""` matches one that ends there. In a packet with a
  `length` that cuts the payload (§7.3), the key ends at the packet's
  end, so it can't be read from a payload shorter than an `exact`
  length, nor from one whose length field can't be read, gives a length
  below 0 or gives more bytes than the payload has. Such a key is another
  key than a fixed-length one at the same position, than one with entries
  of another size after it, than one in a packet that ends elsewhere
  (another `exact` length, or another length field or adjustment), and,
  as for any key, than one at another position;
- JSON: integer and string fields, by pointer, compared exactly: a
  string with a string, a number by its value (`decoding.md` §2.3, so
  `42.0` is the key 42), never a string with a number.

Fields inside arrays are never keys, nor are link fields (§3.7), whose
value is whatever the sender's link wrote.

A constant key is the bits its field writes, so in sign-magnitude or ones'
complement a key of 0 matches only the zero with no bits set, which is
what an encoder writes; a telemetry key of 0 compares values and matches
either zero (`decoding.md` §4). A constant that isn't a key and holds the
other zero reads as 0, so it passes §7.3's check.

Validation guarantees that every two command packets of a set share a key
with different values, so a payload matches at most one. A payload
matches a packet when every key's value in the message equals the
packet's; a key that can't be read (missing metadata, bits past the end)
doesn't match. No match is [`no_packet`].

### 7.3 The packet

The packet's entries are read as `decoding.md` §5 reads a packet's, with
the same errors (`past_end`, `bad_checksum`, `missing_value` and the
rest; a JSON payload that isn't an object is `wrong_type`, §5.3). A
binary command packet's `length` (IR 2.5) is read as `decoding.md` §5.1
reads a packet's, first [`too_short`, and for a length field `past_end`
and `bad_length`]; without one, the payload is the packet. Bytes past
the packet or after its last entry, or keys of a JSON payload that no
field reads, are ignored, so layouts may grow at the end. A checksum covers
only bytes before it, so bytes past the packet are covered by the link's
framing alone; a `remaining` value or array takes in whatever follows it
up to the entries after it, which are read from the payload's end
(`decoding.md` §5.2), so a packet keyed by a string that runs to the end
(§7.2) can't grow at the end: bytes added after the string become part
of what its key compares.
Every constant field MUST hold its value, including those that took no
part in identification and those in every record of an array
[`wrong_constant`]. The error names the field by its path, as
`decoding.md` §9 names an entry: `waypoints[1].kind` for a record's. A
link field holds any value its field can, and is read as any field is.

### 7.4 Arguments

A float raw value MUST be finite [`non_finite`], which is checked before
its conversion: NaN and ±infinity are `non_finite` through any
conversion, as `decoding.md` §7.3 ranks `non_finite` above
`out_of_calibration` for telemetry. Each argument the packet encodes is
then its field's raw value:

- through a `states` conversion, the name of the state listing the raw
  value [`unknown_state`], which the packet MUST accept
  [`unsupported_state`];
- through a `time` conversion, the instant `decoding.md` §7.1 gives,
  which MUST be one: within years 0001 to 9999, or text that's RFC 3339
  [`out_of_range`];
- through any other conversion, as `decoding.md` §7.1 converts it; a raw
  value outside a table's or spline's points that doesn't extrapolate, or
  in no segment of a `piecewise` conversion, is [`out_of_range`]; an
  `f64` value then converts from the field's unit into the argument's
  (`units.md` §4), and the range test below takes the range's ends into
  the field's unit first;
- unconverted, as it is: an integer as the nearest double for an `f64`
  argument, 0 or 1 as false or true for a `bool` argument
  [`out_of_range`].

A decoded value has its argument's type, whatever its field's type or its
default's spelling: an `i64` argument read from a `uint` field is a
signed integer, and a `u64` default written `0` is unsigned.

The value MUST be one the catalog allows, as the packet narrows it
(§2.6), by §2.2 and §2.3, with the same codes, but an `f64` argument
with a range is tested on its raw value, finite by then, in this order:

1. the raw value MUST lie between what the range's two ends become by
   §3.1 (the inverse conversion and its rounding, without the fit check),
   ends included, in either order; an open end counts as the largest
   finite double of its sign. An integer raw value is compared with the
   ends exactly, as §2.3 compares integers with bounds, never after
   converting it to a double [`out_of_range`];
2. the argument is the converted raw value, held to the range: a value
   past an end, infinite included, is that end. Past is strictly beyond
   by value, so -0.0 at an end of 0 stays -0.0.

So 3600.06 s at 0.1 s per count encodes to raw 36001, which converts to
3600.1 s and decodes as 3600.06 s when the range ends there. With an
inverse that only rises or only falls over the range (linear ones always
do, as do tables read backwards; validation checks every explicit
inverse, §3.1), a raw value the encoder
writes for an in-range value is never refused, whether or not the inverse
undoes the conversion exactly. A polynomial is checked at 4097 points and
worked out in binary64, so one that turns between two of them, or rounds the
other way beside an end of the range, can still write a raw value just past
what that end becomes, which is refused.

Encoding the decoded arguments gives the same payload when every converted
field's inverse undoes its conversion: when the raw value, converted and then
encoded again by §3.1, is the raw value. That holds for unconverted arguments
and states, for linear conversions into integer fields whose offset doesn't
swamp the scaled value, for text times written in their one spelling
(`bindings.md` §2), and for integer counts of time in whole units or in steps
of at least 2 ns (an instant holds whole nanoseconds, so a count of 2^-32 s
steps may come back a step away) but for one inside a leap second on `tai`,
`gps` or `tt`, which reads as the nanosecond before it, as every count in that
second does: encoding that instant again may give another count, or
[`raw_range`] where that count is past the field. It need not hold for a float
field with a conversion, or for a polynomial whose `inverse` is approximate;
there the decoded argument is what the raw value means by the field's
conversion, and the record holds the raw value exactly. A buffer's padding,
after a terminator or after the value a size tag counts, isn't part of its
value, so a payload padded otherwise than §3.4 pads decodes, and encodes again
with §3.4's padding.

A list argument is its array's elements in order, each converted as above
from its raw value: a scalar element's, or in each record the field that
names the argument. The list's length MUST be one `list` allows
[`list_length`]; then the first value the catalog doesn't allow is the
error, naming its index. A list of lists is its array of arrays' arrays
in order, each a list as above, level by level: each list's length MUST
be one its level's bounds allow [`list_length`], and an error names each
index from the outermost. A count field whose level holds no arrays
counts nothing (§3.6): it may hold any raw value, and it encodes again
as raw value 0. A `null` element, which `decoding.md` §5.3 reads as no
reading, is no value: it's [`wrong_type`], naming its index. A `null`
record gives none to any of its lists, so the first of them in catalog
order is refused at that index; it has no constants to check (§7.3).

An argument the set doesn't encode is its default, and the result lists
it as defaulted. So is one whose optional field's member is missing or
`null` (§2.7, `decoding.md` §5.3): it's its default as the packet gives
it (§2.6), and it's listed; a member that's there is read as any is, with
the same errors, and isn't listed. The arguments without those a missing
member defaulted are the request that encodes to the same payload: given
one of those, the encoder would write its member. A packet with a target field gives the target's native
id: an integer field's integer, or a string field's text (text in an
integer's one decimal spelling is that integer). A string field's empty
text, which no encoder writes, is reported as it is: command history
shows what was sent. A packet's link fields give their raw values by
the link values they hold, as a request gives them (§3.7): with the
arguments and the target, they make a request that encodes to the same
payload wherever the arguments do; a NaN keeps its bits, in a 32-bit
field too (§4; `decoding.md` §2.1).

### 7.5 Order

The checks run in this order, and the first failure is the error:

1. the set (§7.1) [`unknown_set`];
2. the payload's encoding (§7.1) [`wrong_encoding`, `invalid_json`];
3. identification (§7.2) [`no_packet`];
4. the packet's entries, read as `decoding.md` §5 reads them, with its
   errors (§7.3);
5. the constants, in entry order, and in an array of records each
   record's in turn (§7.3) [`wrong_constant`];
6. the arguments, in the catalog's order, each by §7.4: a list's length
   before its elements, and its elements in order.

So a payload that ends early is `past_end` even when a constant it holds
is wrong, and of two arguments the catalog refuses, the error is the one
the catalog lists first, wherever the packet writes it.

## 8. Error codes

| Code | Where |
| --- | --- |
| `unknown_set`, `unknown_command`, `unknown_link` | the request (§1) |
| `unknown_argument`, `duplicate_argument`, `missing_argument`, `wrong_type`, `non_finite`, `unknown_state`, `unsupported_state`, `out_of_range`, `not_default`, `list_length` | an argument (§2, §7.4); the error names it, and a list's value by its index (each index, from the outermost, in a list of lists) |
| `raw_range`, `missing_target`, `target_type`, `missing_link`, `wrong_type`, `invalid_text`, `contains_terminator`, `bad_length`, `bad_count` | a field or array (§3); the error names it, and an array's element by its index; `wrong_type` here is a link value of another kind than its field holds (§3.7) |
| `no_packet`, `wrong_constant`, and the routing and entry codes of `decoding.md` | decoding a command (§7) |
| `unknown_packet`, `native_id`, `unknown_param` | encoding telemetry, the request (§9.1) |
| `missing_value`, `absent_entry`, `unknown_entry`, `duplicate_value`, `wrong_type`, `non_finite`, `unknown_state`, `no_inverse`, `out_of_range`, `invalid_raw`, `raw_range`, `bad_length`, `bad_count`, `invalid_text`, `contains_terminator`, `wrong_constant` | encoding telemetry, an entry or a param's values (§9.2 to §9.5); the error names the entry by its record path (`decoding.md` §7), or the param |
| `invalid_time`, `decodes_otherwise` | encoding telemetry, the check (§9.6); `invalid_time` names the clock |
| `invalid_layout` | a definition that didn't pass validation; never for one a build accepts, though a store an earlier release built can give it for a checksum that starts before its `from_bits` (`decoding.md` §5.6), for text, bytes or a whole-byte value that a struct ending in an entry of no bits puts inside a byte (§5.2 there), or, written, for records such an entry takes past a packet's exact length or into another entry |

## 9. Encoding telemetry

Encoding telemetry turns values for one of a set's packets into the
payload, and the metadata a link frames it with, that decoding
(`decoding.md`) reads back as those values, sent by a given native id:
what a simulated asset does to send telemetry. Raw values come back
exactly; a param's value comes back as its field holds it, rounded to the
field's resolution or through an approximate `inverse`. It refuses the
whole request on any failure, with the codes of §8.

### 9.1 Inputs

- **Artifacts:** as §1 says.
- **The request:**
  - the set, by name [`unknown_set`], and one of its packets, by name
    [`unknown_packet`];
  - the native id of the asset that sends it, never empty (`api.md` §1),
    which the family's alias locator can read (§9.3) [`native_id`];
  - params' values by name, each a list of values in the param's unit:
    one for each sample decoding gives the param from the message, in
    record order (`decoding.md` §7), but at the entries §9.2 says take
    another value. A param the packet doesn't map, through its fields,
    arrays, structs and the records of its arrays, or as a composite, is
    refused [`unknown_param`], as is a param given twice
    [`duplicate_value`];
  - raw values by entry name, as decoding's record holds them: a field's a
    raw value; an array's a list, an array of arrays' a list of lists, a
    JSON array's `null` element no reading; a struct's, or a record
    element's, an object of its entries' raw values by name;
  - optionally, the event time, an instant: when the values were taken,
    which the packet's clocks read (§9.4);
  - optionally, the instant the asset booted, which clocks that count
    time since boot read with the event time.

### 9.2 Values

Entries are worked out in the order decoding reads them (`decoding.md`
§5), each container's in entry order.

- An entry's condition is evaluated over the raw values worked out before
  it, as decoding evaluates it. An entry whose condition doesn't hold
  isn't in the message, and a raw value given for it is refused
  [`absent_entry`].
- A field or scalar element takes at most one value given: its raw value;
  as a member of a composite the request gives, the composite's
  component; or the next value of the param it maps. A param's values go,
  in record order, to the entries that map it and take neither of the
  others. A raw value and a composite's member for one entry are refused
  [`duplicate_value`], as are the components of composites that share a
  member, unless they agree: the raw value one of them becomes is also
  the one each of the others becomes, or decodes to the value the other
  gives. The message holds the first that does, taking the composites by
  canonical name. A param's values left over are refused too
  [`bad_count`], as are raw values for entries the container doesn't have
  [`unknown_entry`].
- An optional JSON entry is in the message when it takes a value: a
  field when it's given one, an array when it's given elements, a struct
  when it's given a raw value or a composite member in it is given, or a
  param that something in it maps has values left. Inside an array's
  records, a param's values don't say which records hold an optional
  entry, so there one is in the message only when it's given a raw value
  or a composite's member (a struct a raw object, which may be empty).
- Any other entry in the message without a value is refused
  [`missing_value`], but an entry the definitions fix (§9.3).
- A raw value is checked against its field's type [`wrong_type`]: a
  `uint` or `int` field takes an integer; a `float` field a float, or an
  integer a double holds exactly, which is that double; a `bool` field a
  bool; a `string` field text; and a `bytes` field bytes. So a float with
  no fraction is no integer's raw value, and 2^53 + 1 is no float's. It's
  then checked against its field's size as §3 checks a field's raw value
  [`raw_range`, `bad_length`, `invalid_text`, `contains_terminator`].
  A binary float field takes any
  value, NaN and the infinities included, a 32-bit one rounded to the
  nearest binary32 as §3.1 rounds (a finite value that rounds past
  binary32's range is refused [`raw_range`]) and a NaN written as §4
  writes one; a JSON one takes a finite number. A raw value may be one
  of the field's `invalid` values, or be given where the field's
  `invalid_when` holds (IR 2.6), and a composite's members' raw values
  may be a list of its `invalid` (IR 2.6): that's how a sender says it
  has no reading.
- A param's value becomes a raw value by the param's type (`decoding.md`
  §7.2):
  - an `f64` param's number, finite [`non_finite`], goes from the
    param's unit into the field's (`units.md` §4), through the inverse of
    the field's conversion as §3.1 says, and is rounded and fit as §3.1
    says [`raw_range`]. A conversion that doesn't invert exactly, on a
    field with no `inverse` (IR 2.4), refuses it [`no_inverse`], as does
    a `linear` conversion of scale 0, which gives every raw value its
    offset; a number outside an inverted table, which doesn't
    extrapolate, or in no segment of a `piecewise` inverse, is refused
    [`out_of_range`];
  - an `i64` or `u64` param's integer is the raw value;
  - a `bool` param's value is a bool field's, or 1 or 0 in an integer
    field;
  - a `str` or `bytes` param's value is the field's;
  - an `enum` param's state, one of the param's [`unknown_state`], is the
    raw value its field's `states` conversion lists for it
    [`unknown_state`], or a string field's text;
  - a `time` param's instant is the count or the text its field's `time`
    conversion writes for it, as §3.1 writes an argument's
    [`raw_range`].

  A value of another kind is refused [`wrong_type`]. A raw value it
  becomes that the field lists as `invalid` is refused [`invalid_raw`]:
  decoding would read no reading. So is a value for a field whose
  `invalid_when` (IR 2.6) holds on the raw values its container holds,
  wherever they come from [`invalid_raw`].
- A composite's value is a vec3 or a quat in the composite's frame
  [`wrong_type`]. Its components go to its members, in order, each as an
  `f64` param's number from the param's unit (degrees for a geodetic
  latitude and longitude). One whose components become, member by
  member, the raw values of one of the lists in the composite's
  `invalid` (IR 2.6) is refused once its members are worked out
  [`invalid_raw`]: decoding would read no reading (`decoding.md` §7.4).
- An array has as many elements as its fixed count, its count field's
  value or the raw list given says; otherwise as many as the values its
  param has left, with the elements composite members fill, or for
  records, as the values left of the first param a field of theirs maps.
  Inside an array's records, a param's values don't say which are the
  record's, so there an array's count needs a fixed count, a count
  field's value or a raw list [`missing_value`]. A raw list of another
  length than a count says is refused [`bad_count`]. Records of padding
  and aligns alone take no values, nor do records of structs and
  fixed-count arrays of such records, or of none, so they come from a raw
  list of empty records, or a fixed count: a count field's value alone
  doesn't make them [`missing_value`].
- An array of arrays (IR 2.5) holds a param's values row after row, the
  last index fastest. Each level's count is its fixed count, its count
  field's value, or the length of the raw lists at its depth, every one
  of which a count field gives the same length [`bad_count`]. Otherwise,
  in a binary payload, the one count not known may be worked out from
  the values its param has left, which fill whole arrays of that level
  [`bad_count`]; with more than one not known, as when one field counts
  two levels, the count fields need raw values [`missing_value`]. A
  binary array of no elements takes no bits, which decoding refuses
  (`decoding.md` §5.5), so a row of none is refused [`bad_count`]. A
  JSON array's arrays may each have their own length, so a param's values
  don't say where one ends: its elements come from raw lists
  [`missing_value`], and an empty list of values gives it no rows.

### 9.3 What the definitions fix

- The family's alias locator reads the native id (`decoding.md` §3.1):
  `bits` hold it as an unsigned integer they fit [`native_id`]; `bytes`
  hold the bytes it is the one spelling of, in the locator's form
  [`native_id`], and a top-level bytes field of that fixed length at
  those bytes takes them as its value; `metadata` frames the packet with
  it; `path` puts it at its pointer, a number or text; a `fixed` alias is
  always its value, which the native id must be, compared by value
  [`native_id`].
- A version locator reads the set's version, in the same ways; at a
  `path` locator's pointer, one typed as an integer (IR 2.7,
  `decoding.md` §3.2) is written as a number, in exact digits (§5).
- An identify key (`decoding.md` §4) that matches one value is that
  value: a top-level field's (a bytes field's, the bytes its hex names),
  metadata's, or the value at a JSON Pointer, where an integer typed as
  one (IR 2.7) is written as a number, in exact digits (§5).
  One that matches a set of values (IR 2.6) fixes none: the top-level
  field it reads takes the value given, which must be one of the set
  [`wrong_constant`], and one a more specific packet matches too decodes
  as that packet (§9.6) [`decodes_otherwise`]. A set on metadata, or at a
  pointer no top-level field is at, is [`missing_value`]: a request gives
  no metadata, and gives a pointer's value only through its field.
- A count or length field holds what it counts or measures, of the
  entries given values: `(n - add) / multiply`, a whole number of at
  least 0 that the field holds [`bad_count`, `bad_length`]. Given a value
  of its own, it counts an array whose elements come from a param's
  values. An entry it measures that then isn't in the message, by its
  condition, refuses the request as a value given for it does: a raw
  value [`absent_entry`], or a param's values, which are left over
  [`bad_count`].
- The packet's length field (`decoding.md` §5.1, IR 2.5) holds the
  payload's byte length `n` as `(n − add) / multiply`, once the payload
  is laid out (§9.5): a whole number of at least 0 that the field holds
  [`bad_length`].
- A checksum is worked out over the payload, last (§9.5).
- The packet's clocks read the event time (§9.4).

A top-level field takes the value where it holds what a locator reads
(the same bits read the same way, or the same pointer) or what an
identify key of one value names. A field the definitions fix may also be
given a value: a raw value must be the same, as must the raw value a
composite's member gives (a composite converts as a whole, frames
included, so a member's number needn't be what decoding gives); and a
param's value must be what decoding the fixed raw value gives (a `bool`
param reads any integer but 0 as true), not just one that encodes to it
[`wrong_constant`]. Two definitions that fix one value differently
refuse the request: [`native_id`] when one is the alias,
[`wrong_constant`] otherwise.

### 9.4 Event time

A packet's clocks (`decoding.md` §8) read the request's event time, and
the asset's boot instant, which fix them as the definitions fix values
(§9.3): a value given for a clock field must be its reading, and a
param's value what decoding the reading gives [`wrong_constant`]. A clock
holds its latest reading at or before the event time, as a clock that
ticks does. Readings start from the event time's *label* on the clock's
scale (`decoding.md` §8.1, going the other way):

- **`cuc`:** the label less the epoch's: its whole seconds in the
  `coarse_bytes`, from 0 to 2^(8 × `coarse_bytes`) − 1 [`raw_range`], and
  in the `fine_bytes` the largest fraction that decoding reads as at most
  its `n` nanoseconds into the second, `floor(((n + 1) × 2^(8 ×
  fine_bytes) − 1) / 10^9)`. Both are written over the payload at
  `offset_bits`, big-endian, and a top-level field that holds exactly the
  coarse bytes, the fine bytes or the whole code, as decoding reads them
  (an unsigned integer of that size at that position, read big-endian, or
  one whole byte), takes them.
- **`elapsed`:** the time field holds the label less the epoch's, in
  `unit`s, rounded down.
- **`gps`:** the week field holds the event time's GPS week, the label on
  the `gps` scale less 1980-01-06T00:00:00 in whole weeks, and the time
  field the time into that week, from 0 up to a week, in `unit`s, rounded
  down. With `week_bits`, the week field holds the week modulo
  2^`week_bits`, which decoding takes back to the week as received at the
  event time. A time before the first week is refused [`raw_range`].
- **`iso8601`:** the event time in MDL's one spelling of an instant
  (`bindings.md` §2), at the pointer: the top-level field there holds it,
  or where none does it's written into the document (§9.5).
- **`boot`:** the time field holds the event time less the boot instant,
  in `unit`s, rounded down; the request gives both. The correlation
  packet's `boot_field` holds the same, and its `clock_field` the label on
  the correlation's scale less its epoch's, in `clock_unit`s, rounded
  down.

An integer count is the whole number of units, rounded down. A float
count is the least value of the field's format (binary32 for a 32-bit
field of a binary payload, binary64 otherwise) that decoding reads
(`decoding.md` §8: times the unit in binary64, rounded down to whole
nanoseconds) as the latest count of nanoseconds it can at or before the
event time's; a GPS time of week counts from the start of the event
time's week. A count the
field can't hold is refused [`raw_range`], as is one before the clock's
start (before the epoch, or the boot instant) in an unsigned field. A
reading the field lists as `invalid` is refused [`invalid_raw`]: decoding
would read no reading, and give ground time only.

Decoding the readings gives the event time back where the clocks hold its
label exactly, and otherwise the instant of the latest label before it
they hold, within one tick of a clock. So the last nanosecond before a
leap second, which decoding also gives for every label inside the leap
second, reads on a clock coarser than a nanosecond as the latest label it
holds before the leap second.

A packet with no clock (a set with no time source, or a packet with no
time field that isn't a boot set's correlation packet) ignores the
instants, and has ground time only. A clock the request's instants don't
set (any, without the event time; a boot clock, without the boot
instant) takes a value given like any field, and given none is refused
[`missing_value`]. A CUC time code, whether or not fields hold it, and an
ISO 8601 pointer that no top-level field has are written from the event
time alone, so they need it [`missing_value`].

### 9.5 The payload

- **Binary:** each entry at the position decoding finds it
  (`decoding.md` §5.2), with the size decoding measures; bits no entry
  covers are 0. The payload ends at the furthest entry's end, extended to
  an `exact` or `at_least` length, which an `exact` length's entries
  can't pass [`bad_length`], and to the bits of the locators and a CUC
  time code, which are written there. An
  entry that runs to the packet's end (a `remaining` count or length)
  must end where the payload does, or where the entries after it start,
  which sit at its end (IR 2.5, `decoding.md` §5.2) [`bad_length`].
  A length field is written then (§9.3), and checksums are written
  last, in order of position, as §4 says.
- **JSON:** each entry at its pointer in its container's object, objects
  created along the way, written as §5 writes JSON, so -0 is 0. Then the
  values locators, identify keys and an ISO 8601 time read where no field
  holds them are put at their pointers, where another entry's value
  can't be [`wrong_constant`].

### 9.6 The check

The payload, framed with its metadata, is decoded as from the native id,
received at the event time (without one, at 1970-01-01T00:00:00Z), so a
GPS week of fewer bits than the week is the event time's. A clock whose
value decoding can't read as a time is refused [`invalid_time`], naming
the time field, the field or pointer an ISO 8601 time reads, or `time`
for a CUC time code. Unless decoding gives this set, this packet, the
native id and every raw value worked out, and, given an event time, an
instant at or before it (a time since boot counted from the boot
instant), the request is refused [`decodes_otherwise`]: decoding
identifies another packet whose identify keys these values match too, or
the bits of a locator or a CUC time code are written over a field's.

### 9.7 The result

- the payload, and the metadata the link frames it with, by name;
- the set's digest, which decoding the payload stamps;
- the raw value of each entry in the message, as decoding the payload
  gives them;
- the event time decoding the payload gives, as received at the event
  time (without one, at 1970-01-01T00:00:00Z, so a GPS week of fewer bits
  than the week, given raw, is one of the first cycle), and for the set's
  correlation packet the boot instant it teaches (`decoding.md` §8.2).

## 10. Significance and verifiers

A command packet MAY say how much harm its command can do and how a
ground tells it worked (IR 2.5). Neither changes what encodes or decodes:
encoding returns them with the payload (§6), so a ground can ask for
confirmation before sending a command and follow a sent one through its
stages. MDL doesn't evaluate verifiers; a ground does, against the
telemetry it decodes.

**Significance**, `{ level, reason }`. `level` is one of these, least
first:

| Level | Meaning |
| --- | --- |
| `none` | every command no level above fits |
| `watch` | defined by the mission, above `none` |
| `warning` | defined by the mission, above `watch` |
| `distress` | not critical, but essential to the mission: sent at the wrong time, it could cause the mission's momentary loss |
| `critical` | sent at the wrong time or in the wrong configuration, it could cause irreversible loss or damage to the mission |
| `severe` | not meant for nominal or foreseen contingency operations, only for unforeseen ones, and it could cause irreversible damage |

The last three follow ISO 14950's vital, critical and forbidden
telecommands. `reason`, which MAY be left out, says why; it isn't empty
[`empty`].

**Verifiers**, a list of `{ stage, name, description, when, window }`:

- `stage` is what the verifier shows: the command was
  `transferred_to_range` (handed to the station or relay that sends it),
  `sent_from_range`, `received` by the asset, `accepted` as valid,
  `queued`, in `execution`, `complete`, or, for `failed`, that it failed,
  at whatever stage. A stage MAY have several verifiers, in the list's
  order.
- `name`, which MAY be left out, is a label for people: one line of text,
  every character showing as itself, with no whitespace at its ends
  [`invalid_name`], not empty [`empty`], and unique among the packet's
  verifiers [`duplicate_name`]. `description`, which MAY be left out,
  isn't empty [`empty`].
- `when` is a condition on decoded telemetry, a canonical param's value
  being the one decoding gives it, in the catalog's unit:
  - `{ kind = "compare", param, op, value }`: the value of `param`, one of
    the catalog's [`unknown_canonical`], compares with `value` by `op`:
    `eq`, `ne`, `lt`, `le`, `gt` or `ge`. `value` has the param's type: a
    number in its type's range for an `f64`, `i64` or `u64` (an integer
    past ±(2^53 − 1) a decimal string, as elsewhere [`unsafe_integer`,
    `integer_as_string`]), a state for an `enum` [`unknown_state`], text
    for a `str`, lowercase hex for `bytes`, a boolean for a `bool`, an
    instant in its one spelling (`bindings.md` §2) for a `time` (IR
    2.6). Only a number and an instant, which compare in time order, take
    `lt`, `le`, `gt` and `ge`; no verifier takes `mask_any` or
    `mask_all`; and a `vec3` or `quat` isn't compared
    [`verifier_condition`].
  - `{ kind = "all", conditions }` and `{ kind = "any", conditions }`:
    every condition of a list, or one of them, holds; the list isn't
    empty [`empty`].
  - `{ kind = "packet", packet }`: telemetry packet `packet` of the set
    arrives [`unknown_packet`].
  - `{ kind = "change", param, by }`: numeric param `param` moves from its
    last value when the window opens by `by` or more in `by`'s
    direction, a rise for a positive `by` and a fall for a negative one;
    `by` is finite [`non_finite`] and not 0, and the param is an `f64`,
    `i64` or `u64` [`verifier_condition`].
- `window`, `{ start_ms, stop_ms, relative_to }`, is when to look: the
  condition holds between `start_ms` and `stop_ms` milliseconds after the
  instant `relative_to` names, `release` (when the command was sent) or
  `last_passed` (when its last verifier to pass passed, or its release
  before any has). Both are finite [`non_finite`], and
  0 ≤ `start_ms` ≤ `stop_ms` [`check_window`].

**Evaluation.** A ground evaluates a sent command's verifiers on the
telemetry it decodes from the asset the command was sent to, by its own
clock: `release` is when it sent the command, and `last_passed` when the
last verifier to pass passed, by that clock too. While a window is open,
a condition is checked when the window opens and again each time a
message from the asset is decoded, on the latest value of each param it
names, one decoded before the window opened included: so `compare` holds
when that value compares as it says, `all` when its conditions hold at
once, `any` when one does, and a param with no value yet doesn't compare.
`packet` holds once a message of the packet is decoded in the window.
`change` counts from the param's latest value when the window opens, or
with none yet from the first value decoded after. A verifier passes the
first time its condition holds in its window; if the window closes first,
its stage isn't verified (it timed out). A `failed` verifier that passes
means the command failed.
