# Frontends

Status: normative from IR v2 (`mdl_version` 2) on. The key words MUST,
MUST NOT, SHOULD and MAY are to be interpreted as described in RFC 2119.

A frontend reads definitions written in some format and produces a
*bundle*: one catalog, and the families and sets, in the IR's JSON shape.
Everything after that (validation, artifacts, decoding, encoding) is the
same whichever frontend wrote the bundle, so two frontends that describe
the same thing produce the same artifacts.

| Frontend | Where | Reads |
| --- | --- | --- |
| JSON | `mdl::json` | a bundle written as the IR itself (§6) |
| TOML | `mdl-toml` | the IR spelled in TOML, in any number of files (`toml.md`) |
| XTCE | `mdl-xtce` | OMG XTCE 1.0 to 1.3 documents: the subset `xtce.md` describes |

An overlay (§8) adds to the bundle what its sources leave out, before
validation, without editing them.

## 1. What a frontend produces

- The bundle MUST pass the reader's checks for a bundle: the number rules
  of `canonical-json.md` §1, the version check, and strict typed reading
  (unknown fields are errors). In Rust, a frontend builds a JSON value and
  reads it with `read::read_bundle_value`, rather than building IR types
  itself, so every frontend is held to the same contract.
- Units are UCUM codes from `units.md`. A frontend MAY accept the
  spellings its own format uses (`degC`, `°C`) and MUST write the code.
- Instants are written in MDL's one spelling (`bindings.md` §2).
- Integers are JSON numbers within ±(2^53 − 1); wider ones are decimal
  strings, as the IR says.

## 2. What a source has that MDL can't represent

A frontend MUST NOT drop anything silently. Whatever the source says that
MDL can't represent is a diagnostic that names the construct and where it
is:

- an **error** when leaving it out, or approximating it, would change any
  decoded or encoded value: an encoding, a calibration, a condition that
  selects a layout. The frontend MUST NOT produce a bundle;
- a **warning** when it carries something MDL doesn't model and decoded
  and encoded values are the same without it: alarm rules beyond limits,
  algorithms, command verifiers. The bundle is produced. Tools SHOULD
  offer a way to treat warnings as errors.

## 3. Diagnostics and locations

A diagnostic has:

- a **severity**, `error` or `warning`;
- a **code**. The reader's codes (`invalid_json`, `wrong_shape`,
  `unsupported_version`, `feature_version` and the others) and validation's (`unit_mismatch`
  and the others) are used as they are. A frontend's own codes start with
  its name and a dot (`toml.syntax`), so they never collide with the
  core's or each other's. A code is never renamed or reused once released;
- a **message** and, where the location alone doesn't say what it is
  about, a **context** for people ("set vendor_x_v2, packet HK, entry
  mode");
- a **path**, the JSON Pointer (RFC 6901) into the bundle, when the
  problem is in the bundle;
- a **span**, the source file and byte range, when one is known;
- for something defined twice, a **first location**: where the first
  definition is, the diagnostic's own span being the second. Validation gives it as a
  JSON Pointer and the source map turns it into a span; a frontend's own
  duplicates give the span directly.

A frontend records a *source map*: for each JSON Pointer into the bundle,
the span of source text its value came from. It SHOULD record one for
every value it takes from a source. A diagnostic whose path has no span of
its own is reported at its nearest ancestor that has one, so a missing
field is reported where its object is, and a value the frontend wrote
itself where the construct it came from is. The climb stops below the
bundle's own lists and maps (the bundle, its `catalog`, the catalog's
`params` and `commands`, `families` and `sets`), whose spans can't stand
for one definition among many: a diagnostic about something the bundle
doesn't have, such as a param a newer catalog removed, has no position.

Positions for people are a line and a column, both counted from 1. The
column counts Unicode scalar values; a tool that needs another count (an
editor that counts UTF-16 code units) works it out from the byte range.

## 4. Frontends that read several files

A frontend that builds one bundle from several files (TOML does):

- takes the files in the order it's given them, which decides which of two
  definitions comes first;
- MUST report anything that two files would put at the same JSON Pointer
  (one param in two catalog files, a `catalog` key other than `params` and
  `commands` in two files) as an error at the later one, with the earlier
  one as its first location (§3). It MUST NOT keep either silently. List
  items never collide, since each file's are appended: two families or two
  sets with one name reach validation, which reports them
  (`duplicate_name`) at the later one, with the earlier one as its first
  location, as it would in one file;
- gives a list or map assembled from several files (the bundle's `sets`,
  the catalog's `params`) no span of its own. A diagnostic about one is
  reported with its path and no position;
- reports its own diagnostics in file order, then by position within each
  file. Validation's follow, in validation's order.

## 5. Bundles from several frontends

A program may read definitions with more than one frontend, a catalog in
TOML beside a vendor's packets imported from XTCE, say, and merge their
bundles into one before validation (the core's `merge`, which `morphc`
uses):

- The bundles merge in the order given, which is also their precedence.
  Families and sets are appended, so two with one name reach validation,
  which reports them (`duplicate_name`), as §4 says of one frontend's
  files. A part's sets may be in a family another part defines, as an
  XTCE import that joins a family's is ([build files](build-files.md)
  §2).
- Catalog params and commands merge by name, so an imported parameter can
  map to a catalog's name. Two definitions of one param MUST agree on
  what decoding depends on: type, unit, states (in order, as the IR lists
  them) and frame. Two of one command MUST have the same arguments, in
  order, agreeing on everything but their descriptions: type, unit,
  states, range, list bounds and default. Any disagreement is an error
  (`duplicate_name`) at the later definition's value, with the earlier's
  as its first location (§3), and its message names both values.
- Limits, descriptions and deprecation notes change neither decoding nor
  encoding. One only the later definition gives is taken from it. When
  both give one and they differ, the earlier's is kept and the later's
  is reported as a warning (`overridden`) at the later value, with the
  earlier's as its first location, and its message names both values.
  Listing a curated catalog first makes its texts and limits win over an
  import's.
- A program MAY close the catalog to all but some sources, its owners
  (the core's `merge_owned`, which `morphc` uses for a build file's
  catalog owners, or `check_owned_catalog` alone). Each catalog param and command a source that
  isn't an owner defines, under a name no owner's source defines, is then
  an error (`catalog_owner`) at its definition. A definition is an
  owner's when its span is in an owner's source; one with no span is no
  owner's, so a bundle built in memory with no source map can't own the
  catalog. A definition restating an owner's name is left to the merge.
  With no owners, nothing is reported. `merge_owned` reports these with
  the merge's own problems and every part's warnings, in file order.
- The merged bundle's IR version is the newest any part has.
- Every part's spans index the same set of sources. Where two parts
  record a span for one JSON Pointer, the earlier part's is kept. The
  bundle and its `catalog` hold values from every part, so once two parts
  merge they have no span, as §4 says of a list or map assembled from
  several files; nor do the catalog's `params` or `commands`, `families`
  or `sets` once two parts give them items. A replaced value's spans are
  dropped, so a diagnostic points into the file its value came from.
- The diagnostics, each part's warnings with the merge's own, are in file
  order, then by position: the order of the files in the shared sources,
  which needn't be the order of the parts. A failed merge returns its
  warnings with its errors.

## 6. The JSON frontend

The JSON frontend reads one bundle document: `{ "mdl_version", "catalog",
"families", "sets" }`. Several files are not merged.

- The text is read with the input rules of `canonical-json.md` §1, then
  typed. A bundle, unlike an artifact, need not be in normal form: it may
  use `null` for an absent value and `[]` or `{}` for an empty list or map.
  That is the only latitude: every other value is spelled as the IR writes
  it, so a tagged object's `kind` is the string naming its kind, never a
  number.
- Every value's span runs from its first character to its last. An object
  member's pointer gets its value's span.
- A syntax error is reported where the parser stopped: at the character it
  couldn't accept or, when the text ends early, at its last character (at
  the very end, an empty span, if the last character is a line break). A
  file that starts with a byte order mark is refused at the mark, saying
  so. A duplicate key is reported at its second appearance, with the first
  as its first location (§3).

## 7. IR versions

A document states the IR version it's written in, `mdl_version`, as
`"major.minor"`. A reader reads its own major version, and minor versions
up to its own; a newer one is `unsupported_version`, saying to upgrade.
Each minor version adds features and changes nothing before it:

| Version | Adds |
| --- | --- |
| 2.0 | The IR. |
| 2.1 | `signed` on an `int` field or scalar element: `sign_magnitude` or `ones_complement` (`decoding.md` §2.1). |
| 2.2 | `arguments` on a command packet: what it accepts of the arguments it encodes (`encoding.md` §2.6). |
| 2.3 | `states` and `required` on a command packet's argument: the enum states it accepts, and whether every request sent with it gives the argument (`encoding.md` §2.6). |
| 2.4 | `inverse` on a telemetry field or scalar element that maps a param through a conversion that doesn't invert exactly: engineering value to raw, as a command field's is (`encoding.md` §3.1), for encoding telemetry. `link` on a family, the names of the values its link supplies when it sends a command, and on a command packet's field, the one it holds (`encoding.md` §3.7). |
| 2.5 | `leading_size_bits` on a `fixed` or `field` length: a size tag at the start of the buffer that gives its value's length, read in the value's `byte_order` when it's wider than a byte (`decoding.md` §2.2). `terminator` on a `field` length, as a `fixed` one has taken since 2.0. An array element of kind `array`: an array of arrays, each level with its own count (`decoding.md` §5.2). `each` on a catalog argument's `list`: a list of lists, which an array of arrays encodes (`encoding.md` §2.5). Entries after one that reads to the end of a packet, which sit at its end, that one stopping where they start (`decoding.md` §5.2). `vendor_name` on a packet, command packet, struct type or entry: what the vendor's own documents call it, for people, never read by decoding or encoding. `length` of kind `field` on a packet: the field that holds its length (`decoding.md` §5.1). `length` on a binary command packet, of any kind (`encoding.md` §3.5). `significance` and `verifiers` on a command packet: how much harm its command can do, and how a ground tells it worked (`encoding.md` §10). |
| 2.6 | `time` as a param's or command argument's type: an instant (`decoding.md` §7.3, `encoding.md` §2.2). `time` as a field's or scalar element's conversion kind: a count since an epoch, or RFC 3339 text, as an instant (`decoding.md` §7.1, `encoding.md` §3.1). A set of values as a packet's identify value, of `kind` `ne`, `in` or `range`: a key that matches more than one value (`decoding.md` §4, `encoding.md` §9.3). `byte_order` on a checksum entry: the order its value is stored in, where it isn't the family's (`decoding.md` §5.6). A bytes field's identify value, and a command packet's bytes field's `value`: its bytes in lowercase hex (`decoding.md` §4, `encoding.md` §3.2, §7.2). A family's alias locator of `kind` `bytes`: whole bytes read as a native id in lowercase hex or a UUID's groups (`decoding.md` §3.1). `invalid_when` on a telemetry field: a condition on its container's fields under which it has no reading (`decoding.md` §7.2, `encoding.md` §9.2). `invalid` on a composite: raw member values that together mean no reading (`decoding.md` §7.4, `encoding.md` §9.2). `piecewise` as a field's or scalar element's conversion kind, and as its inverse's: a `linear` or `poly` conversion for each segment of raw values (`decoding.md` §7.1, `encoding.md` §3.1). `bit_order` on a binary family: `lsb_first`, its bits numbered from each byte's least significant (`decoding.md` §2.1). An entry of kind `align`: the bits left of a byte, so the next entry starts on one (`decoding.md` §5.2). `G`, the gauss, in a unit (`units.md` §2.2). |
| 2.7 | `optional` on a JSON command packet's field that holds an argument: its member is left out when a request leaves the argument out, and a missing member is the argument's default (`encoding.md` §2.7). Telemetry's JSON entries have taken the key since 2.0. An integer typed as one, `{"integer": "9007199254740993"}`, as a JSON Pointer identify key's value, `in` value or `ne` value: how such a key, which reads a string as text, names an integer past ±(2^53 − 1) (`decoding.md` §4, `encoding.md` §9.3). The same as a set's `version`, where the family's version locator is a `path` (`decoding.md` §3.2). |

- A bundle MUST state at least the version of every feature it uses, so a
  document that says 2.0 means what a 2.0 reader understands
  [`feature_version`, at the feature]. A frontend that reads several files
  holds each file to its own version: in TOML, a feature newer than the
  version its file states is an error there, whatever the other files
  state (`toml.md`).
- An artifact MUST state exactly the lowest version that reads it: a set
  that uses a 2.1 feature says 2.1, one that uses a 2.2 feature 2.2, one
  that uses a 2.3 feature 2.3, one that uses a 2.4 feature 2.4, one that
  uses a 2.5 feature 2.5, one that uses a 2.6 feature 2.6, one that uses
  a 2.7 feature 2.7, a family with
  a `bit_order` or a `bytes` alias locator 2.6, one with link values and
  neither 2.4, a catalog with a time param or argument 2.6, one with a
  list of lists but neither 2.5, and every other artifact 2.0.
  A set pins its family by digest, so declaring a link value or a bit
  order re-versions the family's sets, as any change to a family does. What an artifact uses
  decides its version, never the version of the build that writes it,
  and a feature's version never changes. A reader refuses an artifact
  that states less than it uses
  [`feature_version`] or more than it needs [`not_normal_form`]. So an
  artifact's identity (`canonical-json.md` §3), and a set's `def_version`,
  don't change when the IR grows.
- A frontend that writes the version itself states the one its bundle
  needs: the XTCE importer says 2.6 when it imports an absolute time as one
  (`xtce.md` §4.2), restriction criteria as a set of values or on a binary
  field, a check in the other byte order from its family's, or a validity
  condition as a field's `invalid_when` (`xtce.md` §5), a binary constant
  (`xtce.md` §6.1), or a unit that names the gauss (`units.md` §2.2), or
  its family's alias is a `bytes` locator, 2.5 when a string's buffer holds a size
  tag, or a terminator in a buffer another value sizes, or an array has
  more than one dimension, or an entry follows text that runs to the
  packet's end (`xtce.md` §1), or it keeps the document's name for something
  it renames (`xtce.md` §3), or a command packet has a significance or
  verifiers (`xtce.md` §6.4), 2.3 when a referring import's command
  packet accepts some of an argument's states or requires an argument,
  2.2 when one gives a command packet other limits of its own, 2.1 when
  it imports a sign-magnitude or ones' complement integer, and 2.0
  otherwise.

## 8. Overlays

An overlay adds to definitions what their sources leave out, without
editing them: the catalog param a field the vendor didn't alias means,
the raw values that mean a field has no reading, where a set's event
time is, which command field the link fills in and which holds the
asset's id, which field holds a packet's length, a param's limits. A
program lays overlays on the merged bundle (§5), in order, before
validation (the core's `apply_overlays`, which `morphc` uses for a build
file's overlay inputs, [build files](build-files.md) §4). The result is
a bundle like any other: validation, artifacts, decoding and encoding
don't know it was overlaid.

An overlay is a document in the bundle's keys and nesting (`mdl_version`,
`catalog`, `families` and `sets`) that names what it adds to and gives
only these keys, each written as the IR writes it:

| In | Named by | Gives |
| --- | --- | --- |
| `catalog.params` | its key | `limits`, `description`, `deprecated` |
| `catalog.commands` | its key | `description` |
| `families` | `name` | `link` |
| `sets` | `name` | `time`, and what its `types`, `packets` and `commands` give |
| a set's `types` | its key | `entries`, each named by `name`, giving `canonical`, `invalid` and `invalid_when` |
| a set's `packets` | `name` | `length`, `time_field`, `entries` as a struct type's, and `composites`, each named by `canonical`, giving `invalid` |
| a set's `commands` | `name` | `length`, `significance`, `verifiers`, and `entries`, each named by `name`, giving `link` or `target` and the `value` it replaces, or, for the field a `field` length names, only the `value` the length replaces |

- An overlay is read as a bundle is up to its keys (§1): nested no deeper
  than a bundle may be, the number rules (an integral float, `0.0`, is
  the integer it equals), the version check, each `kind` a string, and
  strict typed reading, so a key not listed is `wrong_shape`, as is a
  `target` that's `false` or beside a `link`, a `value` without a `link`
  or `target` but for the field the command packet's `field` length
  names, and a `link` or `target` on that field. `link` needs 2.4
  [`feature_version`, at the link], a packet's `field` length and any
  command packet's `length`, `significance` or `verifiers` 2.5 (at the
  packet's length's `kind` and at the command packet's key), and an
  entry's `invalid_when` and a composite's `invalid` 2.6 (at it). The
  overlaid bundle's IR version is the newest of the bundle's and its
  overlays'.
- The keys an overlay takes grow with releases, as a frontend's do
  (`compatibility.md` §1). A key needs the IR version of what it writes
  into the bundle and no more, so `target`, which IR 2.0 has, needs
  none. A release that doesn't know a key refuses it [`wrong_shape`],
  whatever version the overlay states: an overlay is read by the release
  that builds with it, and never kept in a store.
- Everything it names MUST be in the definitions: a catalog param or
  command, a family, a set, and one of the set's struct types, packets or
  command packets and a top-level entry of one, by name, or a packet's
  composite, by its param. An entry given
  `canonical` is a field or an array, which a catalog param maps: a
  checksum maps to none, nor does a struct entry, whose struct type's
  fields do instead. An entry given `invalid` values is a field, or an
  array whose innermost elements are scalars, which list them
  (`decoding.md` §7.2): a checksum lists none, nor does a struct entry
  or an array of structs, whose struct type's fields list their own. An
  entry given `invalid_when`, `link` or `target` is a field. Anything
  else is an error at the overlay's value [`overlay_target`].
- It adds and never replaces. A key the definitions leave out takes the
  overlay's value, and its span. One they hold with the same value is
  left as it is, so an overlay laid on its own result changes nothing.
  One they hold with another value is an error at the overlay's value,
  with the definitions' as its first location (§3), and its message
  names both [`overlay_conflict`]. So a vendor's mapping stands, and an
  overlay gone stale against a new vendor document fails the build
  rather than being ignored.
- A family's `link` is a list, and an overlay's names are added to the
  family's: the list is kept sorted, each name once.
- An entry's `invalid` is a list the overlay gives whole: an entry that
  lists none takes the overlay's, and one that lists the same values as
  the IR writes them, in any order or repeated, holds the overlay's
  already, as a list of sentinels means the values in it. An empty one
  gives nothing, so it names an entry without giving it any. A
  composite's `invalid`, a list of lists, is given whole the same way,
  each of its lists compared as the IR writes it.
- An overlay's `invalid_when` matches the definitions' only as the IR
  writes it: a condition can be written more than one way (`all` of two
  conditions, in either order), and one written another way is a
  conflict, as working out whether two conditions always agree isn't an
  overlay's to do.
- A command packet's `verifiers` (`encoding.md` §10) is a list too: each
  of the overlay's that the packet doesn't hold, equal key for key, is
  added after the packet's own, in the overlay's order, with its span.
  One it holds already is left as it is, and none is replaced or
  removed, so a vendor's verifiers stand and an operator's join them.
- The one replacement is a command field's fixed `value`. A vendor that
  writes the values its link fills in (a sequence count, a length) as
  fixed placeholders gives each such field a `value`. An overlay's `link`
  takes its place, the value removed with its span, only where the
  overlay restates it as the definitions write it (`{ name = "Count",
  value = 0, link = "sequence_count" }`), so naming the wrong field fails
  rather than changing what a command sends. A field that holds another
  value than the one restated, or holds one the overlay doesn't restate,
  keeps it [`overlay_conflict`]; a restated value on a field that holds
  none is [`overlay_target`]. A field that encodes an argument or holds
  the asset's id (`target`) takes no link value, and one that holds
  another link value keeps it [`overlay_conflict`]. One that holds the
  overlay's link already is left as it is, whatever the overlay
  restates.
- An overlay's `target = true` makes a command field hold the asset's id
  (`encoding.md` §3.3) the same way, for a vendor that writes a fixed
  value where the id goes: on a field with no value, or in place of the
  fixed value the overlay restates (`{ name = "Craft", value = 0, target
  = true }`), with the same refusals for a value that differs, one not
  restated, and one restated that the field doesn't hold. A field that
  encodes an argument or holds a link value keeps it, and one the
  definitions give `target = false` isn't given `true`
  [`overlay_conflict`]. One that holds the asset's id already is left as
  it is, whatever the overlay restates. `target` needs no version, since
  IR 2.0 has it. Whether the field can hold an id, that only one in the
  packet does, and that the field takes its value from nowhere else (a
  later entry's length or count, the packet's length) is validation's to
  say, as it does of definitions: a problem with the `target` itself is
  at the overlay's value, and one with what the definitions hold is
  where they hold it.
- A command packet's `length` that an overlay gives, of kind `field`
  (IR 2.5), replaces its field's placeholder the same way: restated in
  the overlay's `entries` without a `link` (`{ name = "Length", value =
  0 }`), the value is removed, so the field holds the packet's length;
  the same refusals apply, and a field that encodes an argument, holds
  the asset's id or a link value isn't made the length
  [`overlay_conflict`]. Whether the field is one, and one a length can
  come from, is validation's to say. A command packet that holds the
  overlay's length already is left as it is, whatever the overlay
  restates.
- A diagnostic about a value the bundle holds (`overlay_conflict`) has
  that value's pointer as its path (§3). One about the overlay itself, a
  read error or `overlay_target`, has no path, since what it names isn't
  in the bundle: its span locates it in the overlay.
- Overlays are laid on in order, each on the result of those before it,
  so a later overlay may repeat an earlier one's value but not change it.
  When any has a problem, the program reports every overlay's problems
  with the merged bundle's warnings, in file order, and produces no
  bundle.
