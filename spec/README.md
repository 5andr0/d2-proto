# Protocol specs

`cargo xtask gen` reads this directory and writes every generated file;
`cargo xtask check` compares instead of writing and fails on a difference.
The generator is `xtask/` (Rust, no external tools).

| Spec | Generated |
|---|---|
| `d2gs/catalogue.toml` | `crates/d2-gs/src/d2gs_messages.rs` (typed structs, `ServerMessage` / `ClientMessage` with exact readers and writers, the 1.14d sizers), `crates/d2-gs/tests/d2gs_messages.rs` (one wire test per message and direction), `schemas/d2gs/server_messages.ksy` / `client_messages.ksy` (Kaitai documentation only) |
| `<protocol>/<name>.toml` | `crates/<crate>/src/layout/<name>.rs` (plain structs with exact `read` / `write`, `decode` / `encode` of a whole frame; the crate of the directory: `bncs`, `bnftp`, `mcp`, `udp` in `d2-bnet`, `d2gs` in `d2-gs`, `items` in `d2-items`, `save` in `d2-save`, `realm_control` in `d2-realm`), `crates/d2-bits/src/runtime.rs` (the shared bit and byte reader and writer), `crates/d2-tables/src/columns.rs` (`SaveTables` and its columns), `schemas/<protocol>/<name>.ksy` (Kaitai documentation only) |
| `d2gs/tcpip_session.md` | not generated: the open (TCP/IP) game session (handshake, refusal codes, save transfer, compression) and its message inventory; the helpers are `crates/d2-gs/src/open_game.rs` |
| `d2gs/s2c_lengths_sources.md`, `d2gs/s2c_1_14d_overrides.json` | not generated: sources, licence notices and overrides of the fixed table `crates/d2-gs/src/d2gs_s2c_lengths.rs` |

## D2GS catalogue (`d2gs/catalogue.toml`)

Every D2GS game message of the classic LoD 1.14d protocol in both directions
(version 0x0E, uncompressed): 146 server ids (the 143 nonzero
widths plus 0x2B, 0xAD and 0xB1, all width 0) and 103 client ids (the 99
nonzero widths, 0x64, 0x65 and 0x6F with width 0 and the admin id 0xFF).

- `[widths]`: the receive width tables (-1 variable, 0 not framed) and the
  16-byte client admin id 0xFF.
- `[elements]`: list element types, name to fields.
- `[[s2c]]` / `[[c2s]]`: one entry per message id: `op`, `name`, `fields`,
  optional `struct` (the Rust name; default the camel-cased `name`),
  `status` (default `typed`), `owner`, optional `source` (a public
  reference), `note` and `fixture` (wire-test values).

Field kinds (`name:kind`):

| Kind | Meaning |
|---|---|
| `u1` `u2` `u4` `s1` `s2` `s4` | little-endian integers |
| `bN` | N bits, least significant bit first; a run of bits fills whole bytes |
| `bytesN` | N raw bytes (fixed text fields stay raw so a frame round-trips byte for byte) |
| `u2xN` / `u4xN` | N integers, optional `=VALUE` fills omitted trailing entries |
| `strz` | NUL-terminated text (the terminator is not part of the value) |
| `rest` | the bytes to the end of the frame |
| `total1` / `total2` | derived: the whole frame length |
| `count1>F` | derived: the number of elements of list F |
| `len1>F` / `len2>F` | derived: the byte length of F |
| `list:E` | elements of type E (count from a count field, else to the end of the frame) |
| `listN:E` | exactly N elements of type E |
| `sized` | bytes sized by a len field |

Statuses: `typed` (every field named), `partial` (some `unknown_*` fields),
`opaque` (only the width), `size0` (the receiver cannot frame the id; the
layout is kept) and `unused` (the width is defined, but no sender writes the id
and the receiver ignores it; the bytes stay raw). Filler fields are named by
what the sender does: `zero_XX` (writes 0), `pad_XX` (never writes the byte:
stale stack) and `unused_XX` (writes a value the receiver never reads).

Owner ids keep the owning codec (`skill_casts`: server 0x0C 0x0D 0x0E 0x10 0x11
0x4C 0x4D 0x99 0x9A, client 0x05..=0x11; `movement`: server 0x16 0x74 0x8E 0x8F
0xB0, client 0x01..=0x04 0x41 0x4B 0x5F 0x6D). The owner modules keep their
typed API (commands, framing, the 0x16 record count) and read and write every
frame through the catalogue layouts (`ClientOwnerLayout` / `ServerOwnerLayout`);
the wire tests check each owner frame through both APIs.

Direction features (`d2-gs`): the S->C readers and `decode` are behind
`client`, the C->S ones behind `server`; the public `encode` of a direction
behind its sender (`server` for S->C, `client` for C->S). The writers, `frame`
and the shared `Reader` / `Writer` are built when either feature is on, since
every `decode` re-encodes its frame to check it. The message types, opcodes and
sizers have no feature. The generated wire test needs both features.

Wire tests: the generator packs one fixture per message independently of the
generated encoder (deterministic values, overridable per field in `fixture`;
`zeroN` gives N zero bytes, an integer on a list gives its length). Each test
checks the exact encoding, the decode, the sizer and the short-frame
refusal.

### Sources

The widths, variable sizers and layouts describe the wire format. The server
width table agrees with the public packet-length tables in
`d2gs/s2c_lengths_sources.md`. Entries with a `source` name the public
reference they follow, mostly [MephisTools diablo2-protocol 173e5572][mephis]
`data/1.14/d2gs.json`.

[mephis]: https://github.com/MephisTools/diablo2-protocol/blob/173e55723b90a37aa8baabe913cd8e4dfb3fb9b4/data/1.14/d2gs.json

### TCP/IP session (`d2gs/tcpip_session.md`)

A classic game hosted over plain TCP/IP (no realm) uses only catalogue messages:
the raw `AF 01` greeting, C->S 0x68 with game id 1, the save upload in
C->S 0x6C parts, S->C 0x01 / 0x00 / 0x02, C->S 0x6B, and on leave the save
return in S->C 0xB3 parts and 0xB0; a refused join gets S->C 0xB4.
`d2gs/tcpip_session.md` gives the order, the refusal codes, the save
chunking, the framing and the coverage audit of both width tables; the
session rules are code in `d2_gs::open_game`, not spec, since they are not
layouts.

Native sessions negotiate a fixed profile before the greeting. Their optional server
events have separate `d2gs/d2r_*.toml` layouts. For example, [monster status](d2gs/d2r_monster_status.toml)
uses 0xE3 only with `CAP_MONSTER_STATUS`, and [hireling speeds](d2gs/d2r_hireling_speeds.toml)
uses 0xE7 only with `CAP_HIRELING_SPEEDS`. See [session extensions](../README.md#optional-session-extensions).

## Layout specs (`<protocol>/<name>.toml`)

The realm control (`realm_control/`), Battle.net (`bncs/`, `mcp/`, `bnftp/`,
`udp/`) and D2GS session (`d2gs/client_command`, `server_bootstrap`,
`server_world`, and `item_stat_update`, the bit body of the server message
0x3E) layouts. Each file is the Kaitai Struct subset below written
as TOML (keys and meaning as in Kaitai); the generator writes the same tree
back as a `.ksy` under `schemas/` for documentation and Kaitai tooling.

- `meta`: `id`, `endian = "le"`, `bit-endian = "le"`; `doc`, `doc-ref`.
- `meta.direction` (extension): `"c2s"` or `"s2c"` for a message layout of
  one direction. The generated readers and `decode` are then behind the
  receiver's feature (`server` for `c2s`, `client` for `s2c`), the writers and
  `encode` behind the sender's. Without it (save, items, realm control, UDP,
  shared records) nothing is gated. An import must not cross directions.
- `params`, `seq`, `types` (each with its own `params`, `seq`, `types`), `enums`.
- Field attributes: `id`, `type` (`u1`..`u8`, `s1`..`s8`, `u2be` / `u4be`,
  `bN`, a user type with arguments, or `switch-on` / `cases`), `size` (number
  or expression), `size-eos`, `terminator` (+ `eos-error`), `encoding` (the
  value stays bytes), `contents`, `repeat` (`expr` / `eos` / `until`),
  `repeat-expr`, `repeat-until`, `if`, `enum`, `valid` (`min` / `max` /
  `in-enum` / a value), `doc`, `doc-ref`.
- Expressions: integers, field and parameter names, `_root.x` (root
  parameters), `_parent.x`, `_io.eof`, `_.size` (in `repeat-until`),
  `x.as<u2>`, enum values (`e::v`), `* + - >> <<`, comparisons,
  `and` / `or` / `not` and `c ? a : b`.
- `_io.size` and `_io.pos`: the length of the stream and the read position, in
  bytes (the stream is the one the root `read` was given).
- Member paths through user-typed fields: `item.complete.rest.n_socketed`
  reads a field of a field of a field. A step that is an `Option` (a field
  with `if`) may be absent; then the whole path reads `0` (`false` for a
  boolean), so a count of socketed records is 0 when the item has no
  `complete` part. A path may not step through a repeated field.
- `meta.imports` (Kaitai `meta/imports`, written `"../<dir>/<id>"` or
  `"<id>"`): the root type of another spec becomes a user type by its `id`;
  its arguments are the imported root `params` in order (`item(true)` is
  `item` with `server = true`). The generated field has the imported module's
  struct (`crate::layout::item::Item`, or `d2_items::layout::item::Item`
  from another crate). Local types shadow imports. The generator refuses an
  import that does not exist, a `tables` import into a spec without `tables`,
  and an imported root that uses `_parent`.

Rust shape: a field with `if` is an `Option`, a repeated field a `Vec`, a
switch an enum with one variant per case type (plus `Unmatched(Vec<u8>)` for a
sized switch with no matching case and `NoCase` for an unsized one), an enum a
module of `i64` constants with `name(v)`, root `params` a `Params` struct.
Errors are `Eof`, `NoTerminator` and `Invalid` (a failed `valid` or `contents`).

Exact round trip: a sized user type or switch keeps the bytes its type leaves
unread (`<field>_rest`), the root keeps the bytes after its last field
(`trailing`, filled by `decode`), a `terminator` field with `eos-error = false`
records a missing terminator (`<field>_unterminated`), and a `size` +
`terminator` field keeps its whole fixed width (consumers cut at the NUL).

## Run-time table layouts (`items/item.toml`, `items/d2r_item.toml`, `save/char_stats.toml`, `save/item_lists.toml`, `save/d2r_item_lists.toml`)

The item bitstream (D2GS 0x9C / 0x9D and the `.d2s` item lists) and the `.d2s`
`gf` character stats depend on table columns. `meta.tables = "save"` gives a
layout run-time tables: its readers take a `&dyn SaveTables` and its writers
return `Result`. The crate embeds no game data; the caller implements
`SaveTables` from the installed `itemstatcost.txt`, `itemtypes.txt`,
`weapons.txt`, `armor.txt` and `misc.txt` (`d2hero`'s table reader does).

- `type = "bits"` + `width = "<expr>"`: an unsigned field whose width is an
  expression (checked to 0..=64 at run time).
- `_tables.stat(id).<column>`: `save_bits`, `save_add`, `save_param_bits`,
  `csv_bits`, `csv_param`, `val_shift` of an itemstatcost row (by its `ID`).
- `_tables.base(code).<column>`: `armor`, `weapon`, `gold`, `stackable`,
  `quest`, `quest_diff_check`, `charm`, `body_part`, `scroll_or_book`,
  `advanced_stash_stackable` (the `AdvancedStashStackable` column of tables
  that have it, else false) of an item code (types follow the itemtypes
  equivalence chains).
- `type = "item_code_huffman"`: a 4-character item code written as four
  prefix codes (`ITEM_CODE_HUFFMAN` in the runtime; the first bit of a code is
  the first bit of the stream), read and written as the little-endian `u32` of
  the characters. A character without a code is an `Invalid` error; the field
  needs a fallible writer (`meta.tables`).
- A missing row is a `Table` error. Also new: `&` (bitwise and) and `_` (the
  element) in `repeat-until` of a scalar field.
- Each lookup asks for one column (`SaveTables::stat_column` /
  `base_column`, whose defaults read the whole row). A caller that knows only
  some columns answers just those; a column it does not answer is a `Table`
  error at the field that needs it.
- `meta.partial = true` (`items/item.toml`): every type also gets
  `read_partial`, which returns what it read together with the first error as
  a `Stop`: the error and the field path from the root, with the bit where
  each field of the path starts (`complete.rest.quality_data.charm at bit
  92`). Fields before the stop keep their values, a nested value or a list
  keeps what it read (the element being read included), a scalar that fails
  `valid` keeps the value read, and later fields stay default. The root's
  `read_partial` leaves the reader right after the last field; `read` also
  consumes the pad bits of the last byte.

The typed client-form decoders `d2_items::items` and `d2_items::item_stats`
read `items/item.toml` this way: they answer the lookups only with the facts
their caller passed (`NormalTypes`, `TailLayout`, `StatDefs`), so the layout
stops where a fact is missing, and they turn the stop into their own
`ItemStop` / `TailStop` / `StatStop`.

`items/item.toml` is the item bitstream with the root parameter
`server`: `true` is the save form, `false` the client packet form (ids and stat lists only for identified items, nothing
after the code of a gamble preview). Fixed item fields use the stat ids 31, 72,
73, 194 and 356. `d2_items::stream` and `d2_save::char_stats` wrap the two
layouts (`read_item`, `write_item`, `decode_item`, `encode_item`,
`read_char_stats`, `write_char_stats`).

The rest of the `.d2s` file needs no tables: `save/head.toml` is the 765-byte
head (header, "Woo!" quests, "WS" waypoints, NPC introductions) and
`save/skills.toml` the "if" section, whose rank count is the parameter `count`
(the header's skill count at 0x2A, or the caller's fixed count, usually 30),
passed in at run time like the tables. `d2_save::save_header` and `d2_save::save_sections` read and build
these sections through the generated layouts.

`save/item_lists.toml` is the framing of the `.d2s` item sections from the
player's "JM" list to the end of the file: the player list ("JM", count,
root records), the corpse list ("JM", count, per corpse 12 header bytes and
its own "JM" list), and the expansion tail, the mercenary section ("jf",
then a "JM" list when the header names a hireling) and the iron golem
section ("kf", a presence byte, one record). A record is "JM" plus one
imported `items/item` (save form) and then the records of its socketed items
(`item.complete.rest.n_socketed`). Root parameters: `mercenary` (the header
names a hireling) and `expansion` (the header status has the expansion bit).
Source: `@dschu012/d2s` 2.0.36 `lib/d2/items.js` (`readCorpseItems`,
`readMercItems`, `readGolemItems`; public format library). `d2_save::item_save`
reads, validates and appends through these layouts and keeps its API
(`read_item_list`, `read_corpse_list`, `validate_inventory_and_corpse`,
`read_validated_player_items`, `validate_expansion_tail`, the appends); the
byte range of a record is the length the generated writer gives it.
`read_item_section_records` and `read_item_list_records` return the layout
tree with the item model and byte range of every record (player list, corpses,
mercenary list, golem item), for callers that keep the record bytes.

### D2R saves (`save/d2r_head.toml`, `save/d2r_item_lists.toml`, `items/d2r_item.toml`)

The D2R character save, versions 97 to 105, is a separate set of layouts; the
v96 ones above are unchanged. `save/d2r_head.toml` is the head: the header
(335 bytes up to version 103, with the 16-byte name field; 403 bytes from 104,
without it and with six ladder slots), then the quests, waypoints and NPC
introductions as in v96. The "gf" stats and "if" skills are the v96 layouts
(`save/char_stats.toml`, `save/skills.toml`). `save/d2r_item_lists.toml` is
the framing from the player list to the end: as in v96, but an item has no
"JM" of its own, and a Reign of the Warlock character of version 103 or later
ends with the demon section ("lf"). `items/d2r_item.toml` is the item
bitstream: a 3-bit format, the code as prefix codes, four realm words, 8-bit
name characters from version 98, the player-gold bit, chronicle data and the
advanced stash stack size from version 100, and from 105 a quantity presence
bit on every complete item. Root parameter: `version`. Source:
[ResurrectedTrader/d2s-rs](https://github.com/ResurrectedTrader/d2s-rs)
(`d2s` 0.1.1, MIT) and [feored/halbu](https://github.com/feored/halbu)
(MIT), public save format libraries.

`d2_save::d2r` reads and writes a whole save (`D2rSave::parse`, `encode`),
`d2_save::SaveFormat::detect` tells the formats apart by the version, and
`d2_tables::txt_tables::TxtSaveTables` reads the run-time tables from a
directory of .txt tables (the D2R tables are .txt files; a stat id is the `ID`
column, or the row number where the table has none). Item save widths differ
between D2R versions (the resistance stats are 8 bits in the version 97
tables and 9 in later ones), so a save is read with the tables of its version.

Checks:

- `crates/d2-items/tests/conformance.rs` writes 20,000 random 0x9C / 0x9D
  items (every branch of the layout, hand-made tables) and records every field
  it writes. The typed decoders and a whole-item layout decode must both return
  exactly those fields, the layout must re-encode each body byte-exact, and
  both must agree (`d2_items::conformance`). With one stat width off by one bit
  (fireresist in the lists; armor class before them and in the lists), exactly
  the items that carry the stat fail. The items carry the classic (2), the
  expansion (101) and other 10-bit item formats: the format field selects no
  layout, so every format reads alike. The typed stat decoder also refuses
  what the layout reads without checks: a set item with set lists and a
  runeword, stat id 0 twice in a row, and damage-lead rows not named as in the
  installed tables; the test writes none of these. They stay decoder rules,
  not layout validation: the set-and-runeword order is the writer's own, and
  stat id 0 twice and the row names are reader checks of the stream and of the
  installed tables.
- `d2hero wirecheck` decodes recorded 0x9C / 0x9D frames with both decoders
  and re-encodes them; `tools/d2hero/xcheck` compares header, attributes and
  root items of `.d2s` saves with the open-source `@dschu012/d2s` parser.
- `crates/d2-save/tests/item_lists.rs` (reads `D2_PROTO_SAVE_DIR` and
  `D2_PROTO_GAME_DIR` or `D2_SERVER_TEST_DATA`, skipped without them) decodes
  each save from the player list to the end of the file, requires a byte-exact
  encode, and requires the item-save API to agree with the decode for every
  record. The item-save unit tests round-trip their fixtures the same way.
