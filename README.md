# d2-proto

[![License](https://img.shields.io/badge/license-AGPL--3.0--or--later-blue.svg)](https://github.com/5andr0/d2-proto/blob/main/LICENSE)
[![Discord](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fdiscord.com%2Fapi%2Fv10%2Finvites%2FSaaFAgVAN5%3Fwith_counts%3Dtrue&query=%24.approximate_presence_count&suffix=%20online&label=&logo=discord&logoColor=ffffff&color=7389D8&labelColor=6A7EC2)](https://discord.gg/SaaFAgVAN5)
![Status](https://img.shields.io/badge/status-work%20in%20progress-yellow)
![Development](https://img.shields.io/badge/development-alpha-orange)

**[Browse the Kaitai Struct schemas (.ksy)](schemas/)** for Diablo II 1.14d network protocols,
character saves and items. This repository also provides the Rust readers and writers shared by
`d2r-client` and `d2-server`.

## Kaitai Struct schemas

The generated `.ksy` files are checked into Git. You can read or download them directly from GitHub
without running the generator.

| Format | Schemas |
|---|---|
| Game traffic (D2GS) | [Client messages](schemas/d2gs/client_messages.ksy) · [Server messages](schemas/d2gs/server_messages.ksy) · [Session and framing](schemas/d2gs/) |
| Characters and items | [Save files](schemas/save/) · [Item bitstreams](schemas/items/) |
| Battle.net | [BNCS](schemas/bncs/) · [MCP](schemas/mcp/) · [BNFTP](schemas/bnftp/) · [UDP](schemas/udp/) |
| Server-to-server traffic | [Realm control](schemas/realm_control/) |

Some layouts use [project extensions](spec/README.md) and may need adaptation for standard
Kaitai Struct tools. For example, [item fields](schemas/items/item.ksy) can have bit widths
that depend on tables from the game installation.

To change a layout, edit the [TOML specifications](spec/). They describe a subset of Kaitai
Struct and a catalogue of D2GS messages. Run `cargo xtask gen` to regenerate the `.ksy` files,
Rust codecs and tests together. Run `cargo xtask check` to verify that they agree.

## Optional session extensions

A native TCP/IP session exchanges a [profile](schemas/d2gs/d2r_profile.ksy) before the game
greeting. Both endpoints must agree on protocol version, installed build, save version, capabilities
and layout. Use `Session::connect_open_d2r` with `d2_gs::d2r::Profile`. A mismatch ends the
connection before login and save upload. Classic sessions keep their original greeting.

Use `TxtSaveTables::load_d2r` with top-level data for builds 93847 or 95032 and
`D2rSave::parse_native` and `encode_native` for v105 characters. Session events include
[Terror Zones](schemas/d2gs/d2r_terror_zone.ksy), [Warlock minions](schemas/d2gs/d2r_warlock_state.ksy)
and [successful targeted skills](schemas/d2gs/d2r_warlock_skill_success.ksy).
These extensions use this project's own wire formats.

Native layout 2 gives the creator an explicit Terror Zone choice. Use
`c2s::NewGame::with_d2r_terror_zones(enabled)` for the native open-game request.
The server reads `d2r_terror_zones()` only after negotiation. The 46-byte request
keeps the name at bytes 21 through 36. Byte 43 holds the choice, with 0 for off
and 1 for on subject to creator eligibility. Other values fail native creation.
The capability bit describes event support and stays set even for a disabled game.
Guests cannot change the option. Layout 1 peers fail negotiation before login.
Classic requests retain their original bytes and ignore this setting.

For [monster status](schemas/d2gs/d2r_monster_status.ksy), include `CAP_MONSTER_STATUS` (16)
and for [hireling speeds](schemas/d2gs/d2r_hireling_speeds.ksy), include `CAP_HIRELING_SPEEDS`
(128) in both profiles before connecting. The full capability mask is now 159. Peers using 15 or
31 can still connect to each other without the newer events. The profile stays fixed for the
session.

Send `d2_gs::d2r::Event::MonsterStatus` to each observer when the monster is assigned and
whenever its level or immunities change for that observer. Each seven-byte frame contains
`0xE3`, a little-endian `u32` unit ID, a `u8` level (zero is valid) and a `u8` immunity mask.
Bits 0 through 5 mean physical, magic, fire, lightning, cold and poison, in order. Bits 6
and 7 must be zero. A zero mask clears all immunities.

Send `d2_gs::d2r::Event::HirelingSpeeds` to each observer right after each regular hireling
assignment (`0xAC`) and whenever the hireling's base attack speed or cast speed changes (base
stats plus equipped items, excluding temporary buffs and debuffs). Each seven-byte frame contains
`0xE7`, a little-endian `u32` unit ID, a `u8` `attack_speed` (`100 - WSM + diminished(gear IAS)`,
clamped to `u8`), and a `u8` `cast_speed` (`100 + diminished(gear FCR)`, clamped to `100..=175`,
for Act III Iron Wolf hirelings; always `0` for all other hireling types).

Both `Session::next_world_frame` and `Session::try_next_world_frame` return
`WorldEvent::Other(0xE3)` or `WorldEvent::Other(0xE7)` for these events. Call
`d2_gs::d2r::Event::decode` on the returned frame bytes to read the full replacement status.

For a gateway that supports the [MCP extension](schemas/mcp/mcp_server.ksy), call
`McpSession::character_acts` after `char_list2`. The optional act is zero-based. The legacy
character list and its ladder marker remain unchanged.

For a known compatible **private 3.4 realm**, MCP `0xE3` version 1 offers two explicit operations.
Call `McpSession::begin_terror_eligibility` after `char_list2`, then pass its nonce and a wait time to
`poll_terror_eligibility`. Each named character has a mask for Normal (1), Nightmare (2) and Hell (4).
The gateway returns at most 64 unique names. A zero mask is valid. The roster is informational.
The gateway validates eligibility against the signed-in founder when creating the game.

After choosing a character, `begin_create_game_with_terror_zones(&game, enabled)` sends the
choice and the ordinary create body in a single request. Use `poll_create_game_with_terror_zones`
with the returned nonce. Both operations use a version byte, operation byte (1 or 2) and a
little-endian 32-bit nonce. A create response must also match the 16-bit game request ID.
Gateway codecs are `mcp_client::TerrorZones` and `mcp_server::TerrorZones`. Use the typed codecs
for roster uniqueness, name checks and empty rosters on refusal.

One operation can be pending per connection. On `Ok(None)`, keep polling the original nonce.
If the outcome is uncertain, reconcile the game list before any new attempt. Never automatically
retry creation or fall back to ordinary creation. Legacy and unknown peers use the existing
methods without probing for this extension.

## Repository layout

```
spec/       protocol and file layouts (data); spec/README.md
xtask/      the generator: `cargo xtask gen` writes the generated files, `cargo xtask check` compares them
schemas/    Kaitai Struct schemas for documentation and tooling
crates/
  d2-bits     the reader and writer of the generated layouts, the .d2s bit reader and writer, the server bit buffer
  d2-mpq      read-only MoPaQ archive reader
  d2-tables   the installed tables the layouts read (SaveTables), tab-separated tables, classic itemstatcost discovery
  d2-items    the item bitstream, shared by the D2GS item packets and the save
  d2-save     the .d2s file: classic v96 and D2R 97 to 105, one character model, D2R to classic conversion
  d2-gs       game server messages (c2s and s2c), framing, compression, the feature codecs
  d2-bnet     BNCS, MCP, BNFTP, auth, UDP datagrams and the realm session
  d2-realm    realm control links (D2CS, D2GS, D2DBS, bnetd), decode only
  d2-compat   hand-written rules that fit a later build's text tables to the 1.14d wire and content;
              no dependencies, no table rows
tools/
  d2hero      test-character command line tool on top of d2-save
```

| Depends on | |
|---|---|
| `d2-tables` | `d2-bits`, `d2-mpq` |
| `d2-items` | `d2-bits`, `d2-tables` |
| `d2-save` | `d2-bits`, `d2-tables`, `d2-items` |
| `d2-gs` | `d2-bits`, `d2-tables`, `d2-items` |
| `d2-bnet`, `d2-realm` | `d2-bits` |

`d2-gs` and `d2-bnet` have two direction features, both on by default:

| Feature | Builds |
|---|---|
| `client` | client-to-server encoders, server-to-client decoders, and the client side: the D2GS session, world decoder and state trackers, the realm session (`d2_bnet::session`, `d2_bnet::realm`) |
| `server` | server-to-client encoders (with `d2_gs::d2gs_send`), client-to-server decoders, compression on the send side |

Message types, constants, opcodes and sizers build without either feature. A generated decoder checks the
frame by writing the message back, so the private writers of a direction are built whenever either feature
is on; only the public `encode` follows the sender. With both features the API is the one of earlier
revisions. A consumer that needs one direction takes `default-features = false` with that feature, and
enables the other one in `[dev-dependencies]` for round-trip tests; `d2-gs` `fixtures` works with either.
The integration tests and two of the examples need both features (`required-features`). `d2-realm` has no
direction features: its links are server-to-server and every message is read and written by both ends.

```toml
# A server: S->C encoders and C->S decoders; the tests also read its own frames back.
[dependencies]
d2-gs = { git = "https://github.com/5andr0/d2-proto", rev = "<commit>", default-features = false, features = ["server"] }
[dev-dependencies]
d2-gs = { git = "https://github.com/5andr0/d2-proto", rev = "<commit>", features = ["client", "fixtures"] }
```

No game data is embedded: the item and save layouts read the installed tables through `d2_tables::SaveTables`.
`d2-compat` holds keyed rules, not copied rows; a rule whose key the loaded tables lack is refused.

Consumers pin a revision of this repository and, inside the `d2/` layout, use the sibling checkout
(`../d2-proto`) through a committed `[patch]` in their `.cargo/config.toml`:

```toml
# Cargo.toml
d2-gs = { git = "https://github.com/5andr0/d2-proto", rev = "<commit>" }
d2-save = { git = "https://github.com/5andr0/d2-proto", rev = "<commit>" }

# .cargo/config.toml
[patch."https://github.com/5andr0/d2-proto"]
d2-gs = { path = "../d2-proto/crates/d2-gs" }
d2-save = { path = "../d2-proto/crates/d2-save" }
```

## TCP/IP games

`d2-gs` carries the open (TCP/IP) game session of the 1.14d client in both directions: the client joins with
`d2_gs::d2gs::Session::connect_open` (after an optional `probe_open`, as the game's menu does), and a host
builds on `d2_gs::open_game`: the port and join constants, the save upload (C->S 0x6C) and return (S->C 0xB3)
in parts with their assemblers, and the join request; `d2_gs::system_error::code` names the refusal codes
(S->C 0xB4). The handshake order, refusal codes, save chunking and compression are in
[`spec/d2gs/tcpip_session.md`](spec/d2gs/tcpip_session.md).

Tests: `cargo test --workspace`.

## Licence

Copyright (C) 2026 the d2-proto contributors

This program is free software: you can redistribute it and/or modify it under the terms of the GNU Affero
General Public License as published by the Free Software Foundation, either version 3 of the License, or (at
your option) any later version. Every crate and tool here declares `AGPL-3.0-or-later`.

This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the
implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU Affero General Public
License in `LICENSE` for more details.

Third-party material keeps its own licence and notices; `PROVENANCE.md` lists the sources and their licences,
and `NOTICE.md` keeps their licence notices.
Diablo II game data is not part of this repository and not covered by this licence.
