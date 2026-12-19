# morphc

The MDL compiler: definitions from any frontend into content-addressed
artifacts, and messages through them. [`examples/README.md`](../../examples/README.md)
walks through every command on a small fleet; this page is the reference.

Each [release](../../README.md#quick-start) has morphc built for Linux and
macOS; in a clone:

```sh
cargo install --locked --path crates/morphc    # or: just morphc <command> ...
```

| Command | Does |
| --- | --- |
| `morphc build INPUT... [--out STORE]` | Read, merge and validate definitions, and write their artifacts to a store. |
| `morphc inspect INPUT...` | Every family and set with its identity; `inspect set NAME`, `inspect param NAME`, `inspect command NAME` for one of them. |
| `morphc decode INPUT... --hex/--payload/--lines/--records` | Decode messages into catalog samples, or command payloads into arguments. |
| `morphc encode INPUT... --command NAME --arg NAME=VALUE` | Encode a command as a set's command packet, with `--packet` a telemetry packet, or with `--requests FILE` many of either. |

Exit codes: 0 done, 1 the definitions have problems (or a message didn't
decode, a command didn't encode), 2 morphc couldn't run.

`morphc --version` prints the release and what it reads and writes, as
in `morphc 0.7.0 (MDL IR 2.6, store format 1, result format 1)`
([compatibility](../../spec/compatibility.md) §6); `-V`, the release alone.

## Inputs

Every command reads the same inputs: `.toml` (MDL TOML), `.xml` (XTCE)
and `.json` (an IR bundle from any tool) files and directories, or `-` for
a bundle on stdin. They merge into one bundle, then validate, and every
problem is reported with its file and position.

- Earlier inputs take precedence on descriptions, deprecation notes and
  limits ([frontends](../../spec/frontends.md) §5). Within a directory,
  TOML files come first, then JSON bundles, then XTCE documents, so a
  hand-written catalog wins over a vendor's import whatever the files are
  called.
- An XTCE import's family, set and alias are set with `--import-family`,
  `--import-set` and `--import-alias` (`fixed:<id>`, `metadata:<name>`,
  `path:<pointer>`, `bits:<offset>:<size>`,
  `bytes:<offset>:<bytes>:<hex|uuid>`), its naming with `--xtce-naming`.
  On the command line every XTCE document is part of one import.
- A build file ([spec](../../spec/build-files.md)) lists the inputs in
  their place, each XTCE input an import of its own with its own options:
  `-c FILE`, or `morphc.toml` in the working directory when no inputs are
  given. Directory walks leave build files out. An XTCE input reads its
  catalog names from aliases in the `MDL` namespace, or from the
  namespaces its `alias_namespaces` lists, the first holding one winning
  (`["OPS", "MDL"]`).
- An input marked `catalog = "owner"` in a build file owns the build's
  catalog: the other inputs map onto its names and can't add their own
  (`catalog_owner`). Their XTCE parameters and meta-commands map by alias
  only; a parameter without one is a field with no catalog name, and a
  meta-command without one is left out, with a warning that names it. An
  XTCE input that's an owner defines its own names, and with
  `refer_namespaces` (`["OPS"]`) maps its items aliased there onto
  another owner's names, which must hold them (`xtce.catalog`), and
  defines only the rest. A misspelt name is reported with the closest
  one the catalog has.
- An input marked `overlay = true` in a build file is an overlay
  ([spec](../../spec/frontends.md) §8): TOML files that add what the
  other inputs leave out, without editing them, laid on once they merge.
  An overlay gives limits and descriptions, a family's link names, a
  set's time and a packet's time field, a field's catalog param and the
  raw values or the condition that mean it has no reading, the member
  values that mean a vector has none, and a command field's link value,
  or that it holds the asset's id (`target = true`), in place of a fixed
  value the vendor wrote as a placeholder, which the overlay restates
  (`value = 0`). It names only what the definitions have
  (`overlay_target`) and never changes a value they hold
  (`overlay_conflict`).
- `inspect`, `decode` and `encode` also take one store, whose latest build
  they use.
- Warnings of one kind are shown once with a count; `--all-warnings` shows
  them all.

## build

With `--out`, each artifact is written to a [store](../../spec/store.md)
under its digest, with a manifest naming the build. Building into a store
again is a rebuild: sets that haven't changed keep their identity, and a
catalog change that would break them is refused. `--fresh` builds without
the store's previous build; `--previous STORE` continues another store's.

## inspect

Nothing is decoded. The overview names every family and set with its
digest, and a family's link values for commands; `inspect set NAME` is a
datasheet of each packet, command packet and struct type: where each entry
starts, its size, type and mapping (`link seq` for a field the link fills
when it sends the command), and a command packet's significance in its
header and each verifier on a line after its entries. Positions
come from the library's layout API, so they're the ones validation and
decoding use; a start marked `*` is the same in every message without being
a static position (decoding spec §5.2). `inspect param NAME` lists every
entry that sends a catalog param, `inspect command NAME` every command
packet that encodes a command. Views come before the inputs.

Definitions show the identities a fresh build gives them; a store shows the
ones its rebuilds kept. Either way a set is shown as its artifact holds it,
packets in name order. Entries are named by path through struct entries and
arrays (`pos.x`, `cells[].v`).

## decode

Messages are given as `--hex`, `--payload FILE`, `--lines FILE` (hex lines
for a binary family, JSON lines for a JSON one) or `--records FILE`, a
capture whose lines are JSON records with each message's own metadata and
ground time:

```json
{"hex": "000000000000002a0bb8", "meta": {"apid": 100, "fmt": 2}, "time": "2026-06-01T12:00:00Z"}
{"text": "{\"sat\":\"PX-7\",\"v\":212}", "time": "2026-06-01T12:00:31Z"}
```

A JSON family's payload is `text`, the document exactly as sent, or `json`,
the document as a value for records written by hand (written again, so its
key order and number spelling are serde_json's, and it can't hold a
duplicate key). `--meta NAME=VALUE` and `--time` give what the link
provides, or what a record leaves out. Blank lines and lines starting with
`#` are skipped.

`--family` names the family when the build has several. With `--bindings`,
each native id resolves to its asset and set as in operations; without,
decoding is a bench test: each native id stands in for an asset of the same
name (marked `stand_in` and "no bindings"), decoded by the family's version
locator, `--set` or its only set. Every message's samples, or the error
that stopped it, are reported. `--command` decodes command payloads into
their arguments with `--set`; `--raw` adds each entry's raw and engineering
value to what people read (the JSON document always has them). Results
are printed when every message is done.

## encode

`--arg NAME=VALUE` is read as the catalog types the argument: a number,
`true` or `false`, a state's name, text, bytes in hex, or a list as a JSON
array, whose elements may be written as decode writes them (large integers
as decimal text). Arguments left out take their defaults. `--set` picks the
set when more than one encodes the command; `--target` gives the asset's
native id, for a packet that carries one; `--link NAME=VALUE` gives a value
the link supplies, by the name the family's `link` declares (a sequence
count, say), read as the field that holds it reads text, as `--raw` reads
it. The output is the payload (hex,
or the text to send for a JSON family), the metadata its link frames it
with, the `def_version` to record, the arguments that took their
defaults, and the command packet's significance and verifiers, as
`inspect` shows them ([spec](../../spec/encoding.md) §10). A command that
can't be encoded is reported with the library's code; a deprecated one
encodes with a warning.

`--packet NAME` encodes one of a set's telemetry packets instead, as an
asset sends it ([spec](../../spec/encoding.md) §9): `--from` gives the
sending asset's native id (a fixed alias's value when left out), `--value
PARAM=VALUE` a param's value, read as `--arg` reads an argument (a vec3 or
quat as a JSON object such as `{"frame": "BODY", "x": 1, "y": 0, "z": 0}`,
and a param the packet holds several times as a JSON array of its values
in order), and `--raw ENTRY=VALUE` a top-level entry's raw value (an
array's as a JSON array, a struct's as a JSON object by entry name). The
identify keys, the family's locators, counts, lengths and checksums are
worked out from the definitions. The output is the payload, the metadata
its link frames it with, and the `def_version` decoding it stamps:

```console
$ morphc encode store --packet SYS_STATUS --from 1 --value eps.bus_voltage=15.2 --value eps.batt_remaining=76
set drone_v1  packet SYS_STATUS  from native id 1
  def_version 9cdb54d367681f74df4f0223c2b3cbbb8cbdd5909ca64839dc2dcfc8d7458617
  payload 0000000000000000000000000000603b00000000000000000000000000004c
  metadata msgid = 1, sysid = 1
```

`--at INSTANT` gives the event time the packet's clocks read, and
`--booted INSTANT` when the asset booted, for clocks that count time since
boot ([spec](../../spec/encoding.md) §9.4). A clock holds its latest
reading at or before the event time, and the output gives the event time
decoding reads back. Here the CUC time code is 833,630,437 s on TAI from
2000:

```console
$ morphc encode store --set ccsds_sat_v1 --packet EPS_HK --from 7 --value eps.bus_voltage=28.5 --value eps.mode=NOMINAL --raw batt_temp_counts=1000 --at 2026-06-01T12:00:00Z
set ccsds_sat_v1  packet EPS_HK  from native id 7
  def_version 6293e3d77620f2f6f26f359bddb24e4c71a7d87e623947aa7d644378d8f365aa
  payload 31b030e5000000076f5403e801
  metadata apid = 100
  event time 2026-06-01T12:00:00Z
```

`--requests FILE` encodes many requests in one run, with the definitions
read once: one request a line, as a JSON object (`-` reads stdin; blank
lines and lines starting with `#` are skipped). It takes the place of the
flags above, each of which is a key:

| A command's request | A telemetry packet's request |
| --- | --- |
| `command`, the catalog command | `packet`, the packet's name |
| `set`, when more than one set encodes it | `set`, when more than one set has it |
| `arguments`, an object by name | `values`, an object of params' values by name |
| `target`, the asset's native id | `from`, the sending asset's native id |
| `link`, an object of link values by name | `raw`, an object of raw values by entry name |
| | `at` and `booted`, instants as RFC 3339 text |

Values are JSON as results write them (below), typed by the definitions:
an integer argument takes `3` and not `3.0`, or past ±(2^53 - 1) decimal
text, bytes are hex text, an instant is RFC 3339 text, a list is an array,
and a param the packet holds several times is an array of its values. So
what decode gives can be given back: a decoded command's `arguments`, or a
decoded message's `record` as `raw`. A line says one thing: a key given
twice is refused, and so is a name given twice in one of its objects, as
two flags of one name are.

```console
$ cat requests.jsonl
{"packet": "SYS_STATUS", "from": 1, "values": {"eps.bus_voltage": 15.2, "eps.batt_remaining": 76}}
{"packet": "SYS_STATUS", "from": 2, "values": {"eps.bus_voltage": 15.2}}
$ morphc encode store --requests requests.jsonl
line 1: set drone_v1  packet SYS_STATUS  from native id 1
  def_version 9cdb54d367681f74df4f0223c2b3cbbb8cbdd5909ca64839dc2dcfc8d7458617
  payload 0000000000000000000000000000603b00000000000000000000000000004c
  metadata msgid = 1, sysid = 1

line 2: error[missing_value]: packet SYS_STATUS, battery_remaining: the message holds it, and no value is given for it, raw or by param

encoded 1 of 2 requests
```

Every request is encoded and reported, whatever became of the ones before
it, and the exit code is 1 when any failed. The results are printed once
the input ends, so this is for a file of requests, not for a stream that
stays open: a program that encodes as it runs uses the library or a
binding. One the library refuses has the library's code; a line that isn't
a request, or that asks for what the definitions don't have (an unknown
command, a set to choose between, a value its type can't read), is
`morphc.invalid_request`.

## JSON output

`--format json` prints one document on stdout, whatever the outcome, except
for a command line clap can't parse (an unknown flag, a missing argument),
which prints its usage on stderr and exits 2:

| Key | Holds |
| --- | --- |
| `report` | The document's format version, 3. |
| `ok` | Whether everything succeeded. |
| `error` | Why morphc couldn't run (exit code 2); null otherwise. |
| `diagnostics` | Each with `severity`, `code`, `message`, `context`, `path` (a JSON Pointer into the bundle, or into the file `context` names, such as a bindings file), and `location` and `first` as `file`, byte offsets `start` and `end`, and lines and columns from 1. |
| `notes` | What to do next, for people. |
| `build`, `inspect`, `decode` or `encode` | The command's result: the artifacts with their digests; a view tagged by `view`, with IR values as the IR writes them and a set's layout; each message with its line and its telemetry (a decoded message as the runtime API gives it, [spec/api.md](../../spec/api.md) §3.1), command (a decoded command, §3.5) or error; the packet (an encoded command, §3.2, its payload in hex whatever the family's encoding), the telemetry (an encoded telemetry packet, §3.6) or the error, and with `--requests`, `ok` and `requests`, each of those with its `line`. Null when the definitions have problems, and left out when morphc couldn't run. |

Values are those of the runtime API (spec/api.md §1): integers past
±(2^53 - 1) are decimal text, non-finite floats `{"non_finite": "NaN"}`
(`"inf"`, `"-inf"`), bytes hex and instants RFC 3339. Codes that aren't
the library's start with `morphc.`. Version 2 of the document took the
runtime API's shapes: a decoded message gained `family` and always has
`record` and `engineering`, and an encoded command gained `family` and
lost `encoding`, its payload hex for a JSON family too. Version 3 took
the decoded command's: it gained `family` and `record`, its `arguments`
became an object of each argument's value, by name, with `defaulted`
listing those the set doesn't encode, and an integer `target` is
written as integers are, where it was always text. A new key keeps the
version, as a decoded message's `booted` did.
