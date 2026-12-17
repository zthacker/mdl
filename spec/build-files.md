# Build files

Status: normative for `morphc`. The key words MUST, MUST NOT, SHOULD and
MAY are to be interpreted as described in RFC 2119.

A build file lists the definition inputs of one bundle, each with its own
import options, so one build can import several XTCE systems as families
of their own. `morphc` reads the one given with `-c`, or `morphc.toml` in
the working directory (not a parent of it) when a command is given no
inputs.

```toml
version = 1

[[input]]
path    = "catalog"
catalog = "owner"

[[input]]
path   = "vendors/demosat.xml"
family = "demosat"
alias  = { kind = "fixed", value = "DemoSat" }

[[input]]
path   = "vendors/imager"
family = "imager"
naming = "qualified"

[[input]]
path    = "ops/demosat.toml"
overlay = true
```

## 1. Format

A build file is a TOML document with these top-level keys and no others:

| Key | Type | |
| --- | --- | --- |
| `version` | integer | The format's version, `1`; 1 when left out. A reader MUST refuse another version, naming it, before it checks the other keys, so a newer format is reported as one. |
| `input` | array of tables | Required, at least one. |

Each `input` table has these keys and no others:

| Key | Type | |
| --- | --- | --- |
| `path` | string | Required. A definition file or directory, as an input on morphc's command line. A relative path is taken from the directory the build file really lives in (after following links to it), so a link to a build file lists the same inputs as the file. Not `-`. |
| `family` | string | The imported family's name (XTCE import option). |
| `join` | string | A family another input defines, which the input's XTCE documents add a set to, in place of `family` (§2). |
| `set` | string | The imported set's name. Required with `join`. |
| `set_version` | integer or string | The set's version, which a joined family with a version locator reads from each payload. Only with `join`. |
| `alias` | table | Where an imported asset's own id is, written as a family's `alias` is in the IR: `{ kind = "fixed", value = "..." }`, `{ kind = "metadata", name = "..." }`, `{ kind = "path", pointer = "..." }`, `{ kind = "bits", offset_bits = ..., size_bits = ... }` or (IR 2.6) `{ kind = "bytes", offset_bits = ..., bytes = ..., form = "hex" }`. A `metadata` alias also declares its name in the family's `metadata`. |
| `naming` | string | `short` or `qualified`: how names are made from XTCE names. |
| `alias_namespaces` | array of strings | The alias namespaces catalog names are read from, in order, the first that holds an item's alias naming it ([xtce](xtce.md) §3): `["OPS", "MDL"]` for a vendor whose own namespace names its parameters and commands. |
| `refer_namespaces` | array of strings | For an input that owns the catalog (§3): the alias namespaces whose aliases name another owner's params and commands, which the input maps onto and doesn't define ([xtce](xtce.md) §3): `["OPS"]` for a vendor whose documents name the operator's shared items in `OPS` and define the rest. |
| `time_parameter` | string | The absolute time parameter whose time stamp is the set's event time, by its path or, if no other has it, its name ([xtce](xtce.md) §4): `"/Sat/Header/PacketTime"`. Needed only when the packets hold more than one. |
| `aliases` | table | Catalog names from outside the input's documents, read as MDL aliases on those items ([xtce](xtce.md) §3): `parameters`, `commands` and `arguments`, each a table from an item's path to its name, `{ commands = { "/Sat/Eps/SetMode" = "eps.set_mode" } }`. |
| `departures` | array of strings | The departures from XTCE the input's documents make that the import reads, each its one way, with a warning at each ([xtce](xtce.md) §1): `["location_value", "unsized_string"]`. |
| `catalog` | string | `owner`: the input's definitions are the build's catalog (§3). Not an import option: any input may own the catalog. |
| `overlay` | boolean | `true`: the input's files are overlays, laid on the definitions the other inputs read (§4). Not an import option. |

The keys an input takes grow with releases under the same `version`: a
reader refuses a key it doesn't know, so a build file that uses a newer
key needs the release that has it, and a file that uses none reads as
it always did. `version` changes only when a key that exists would
mean something else.

Each option left out takes the importer's default ([xtce](xtce.md)): the
family named after the first root SpaceSystem, the set after the family,
a fixed alias of the first root SpaceSystem's name, `short` naming,
aliases read from the `MDL` namespace alone, and no departures from XTCE.

A reader MUST reject an unknown key, a missing `path`, a `catalog` other
than `owner`, an input with import options (`family`, `join`, `set`,
`set_version`, `alias`, `naming`, `alias_namespaces`,
`refer_namespaces`, `time_parameter`,
`departures`, `aliases`) but no XTCE document to apply them to, an
`alias_namespaces` that names no namespace, an empty namespace, one with
whitespace at an end or one namespace twice, a `refer_namespaces` on an
input that doesn't own the catalog, or one that names no namespace, an
empty one, one with whitespace at an end, one twice, or one of the
input's alias namespaces (`MDL` when it names none), a `time_parameter`
that's
empty or has whitespace at an end, a `departures` that names none, one
MDL doesn't read, or one twice, an `aliases` that names nothing, a path
in it that's empty, or a name in it that's empty or has whitespace at an
end,
an input with `join` and `family`, with `join` but no `set`, with
`set_version` but no `join`, or with `join` and `catalog`: the inputs
that refer to an owner's catalog are read with it, before any input that
joins a family, so an owner joins none. It MUST also reject `overlay =
false`, the default, and an overlay with import options or `catalog`: an
overlay adds to definitions, so it imports nothing and owns no names.

## 2. Meaning

- The inputs are read as the same paths would be on the command line, in
  order. Within a directory, TOML files come first, then JSON bundles, then
  XTCE documents. A file reached by more than one input is read once, as
  part of the first, with that input's options.
- Every TOML file but an overlay's (§4) is read into one bundle, and every
  JSON file is a bundle of its own, as on the command line. Each input's
  XTCE documents are one import, with that input's options: one family
  and set per input, where the command line makes every XTCE document
  part of one. References
  between XTCE documents resolve within one import, so documents that
  refer to each other are one input (their directory, say).
- The bundles merge in the order of their first file, earlier ones taking
  precedence ([frontends](frontends.md) §5). The TOML bundle's place is
  its first file's, so a TOML input listed after an XTCE or JSON input
  that follows an earlier TOML input still takes precedence over it; morphc
  says so when a build file lists inputs that way.
- An input with `join` adds a set to a family another input defines,
  whichever frontend defines it: a vendor's second flight software as another
  set of the family its first defines, which bindings or the family's
  version locator choose between. Its documents define no family. They
  take the family's byte order and alias (an `alias` the input gives
  must be the family's), and give the set `set_version` exactly when the
  family has a version locator ([xtce](xtce.md) §3). Two inputs that each
  define one family are still an error (`duplicate_name`).
- An XTCE input that refers to the catalog (§3) is read after the inputs
  that need nothing, with the catalog of those that read, and one that
  joins a family after that, with every family read so far. An owner with
  `refer_namespaces` is read between the two: after the inputs that need
  nothing, with their catalog, and before the inputs that refer to the
  catalog, which read its names too. So an alias in a refer namespace
  names an item of an owner that has none, and two owners with refer
  namespaces don't read each other's names. Such an owner waits while an
  input read before it has problems, rather than report as unknown a
  name that input may define. One that
  joins a family no input that read defines waits while an input has
  problems, rather than report a family that input may define, and one
  whose catalog doesn't merge waits too: `morphc` names each input it
  didn't read, and why.
- A build file holds only what decides the bundle. Where artifacts are
  written, which bindings resolve assets and how results are reported are
  the command's.
- A directory walk leaves out files named `morphc.toml`, so a build file
  kept beside definitions isn't read as one.

## 3. Catalog owners

An input with `catalog = "owner"` owns the build's catalog, and several
inputs may. A build with an owner has a closed catalog: its names are
those the owners' files define, and the other inputs map onto them, so a
misspelt name fails the build instead of becoming a param no dashboard
shows. A build with no owner is open, each input adding to the catalog.

- A file is an owner's when the input it's read as part of (§2) is an
  owner. A file an owner includes that an earlier input, not an owner,
  already reads is an error, since it would be read as that input's and
  own nothing: an owner is listed before a directory holding it.
- An XTCE input that isn't an owner is imported referring to the catalog
  ([xtce](xtce.md) §3, §6.1): a parameter's alias, in the first of the
  input's alias namespaces that holds one, names an owner's param, and a
  parameter without one is a field with no catalog name; a meta-command's
  alias names an owner's command, whose packet keeps what the vendor says
  of its arguments beyond the owner's as its own limits (ranges and
  initial values, the states an enumerated argument accepts, and
  `required` where the vendor gives no initial value and the owner's
  command a default, [xtce](xtce.md) §6.1), and a meta-command without one
  is left out, with a warning that names it [`xtce.ignored`].
- An XTCE input that is an owner defines a param for each parameter and
  a command for each meta-command, as an import does in an open build.
  With `refer_namespaces`, it defines all but those with an alias in one
  of them (the first that holds one): each of those is mapped onto the
  param or command of that name as an input that isn't an owner maps
  it, and the name MUST be one the inputs read before it define
  [`xtce.catalog`, at the alias, with the closest name when one is a
  few letters off], so one only this input defines isn't taken either
  ([xtce](xtce.md) §3).
- A catalog param or command that a file other than an owner's defines,
  under a name no owner's file defines, is an error at that definition
  (`catalog_owner`) ([frontends](frontends.md) §5). A JSON or XTCE file
  that restates an owner's name merges with it as definitions from
  several frontends do. TOML files are one bundle, so a TOML file that
  restates an owner's name is the TOML frontend's conflict
  (`toml.conflict`): a vendor's TOML maps onto the owner's names rather
  than restating them.
- A name that maps onto nothing in the catalog (an XTCE alias, a TOML
  field's `canonical`) is reported by validation (`unknown_canonical`,
  `unknown_command`), whose message suggests the catalog's closest name
  when one is a few letters off (an edit for each four letters, at least
  one, ignoring case), for the first hundred such names.

## 4. Overlays

An input with `overlay = true` adds to the definitions the other inputs
read without editing them ([frontends](frontends.md) §8): an operator's
limits, event time, link values and catalog names for a vendor's
document, say.

- Its files are MDL TOML: a `.toml` file, or a directory of them. Any
  other file it reaches is an error. Each file is one overlay
  ([toml](toml.md) §4).
- A file is read as definitions or as an overlay, never both: one an
  overlay input reaches that another input reads as definitions, or the
  other way round, is an error, whichever is listed first. An overlay is
  kept outside the directories other inputs walk.
- Once every other input is read and the definitions merge, the overlays
  are laid on in the order of their files, then the bundle is validated.
  The overlays are read whether or not the definitions are, so the
  problems of both are reported at once.
- An overlay isn't one of the TOML files read into one bundle (§2), so
  where an overlay input is listed decides nothing about precedence.
- A TOML file given on the command line is definitions: only a build file
  names overlays.
