# The open (TCP/IP) game session

How a 1.14d game client joins a game hosted over plain TCP/IP (the game's "Open Battle.net" / TCP/IP menu,
no realm), and which D2GS messages carry it. The layouts are in `catalogue.toml`; the session helpers are
`d2_gs::open_game`, the client join is `d2_gs::d2gs::Session::connect_open` and `d2_gs::d2gs::probe_open`,
the refusal codes `d2_gs::system_error::code`. Tests: `crates/d2-gs/tests/tcpip_session.rs` (byte vectors and
a loopback TCP join).

## Session messages

S→C means server to client. C→S means client to server. All messages below have typed layouts.
See also the [third-party notices](../../NOTICE.md) and MephisTools `d2gs.json`.

| Opcode | Direction | Name | Codec or coverage |
|---|---|---|---|
| 0xAF | S→C | `compression_info` | `AF 01` greeting constant, vectors |
| 0xB0 | S→C | `connection_terminated` | probe failure, vector |
| 0x01 | S→C | `game_flags` | loopback join |
| 0x00 | S→C | `game_loading` | loopback join |
| 0x02 | S→C | `load_successful` | loopback join |
| 0xB2 | S→C | `game_list_entry` | entry and terminator vectors |
| 0xB3 | S→C | `save_part` | `return_parts`, `ReturnAssembler`, vectors |
| 0xB4 | S→C | `system_error` | named codes, join refusal error, vectors |
| 0x67 | C→S | `new_game` | vector |
| 0x68 | C→S | `join_game` | open-game constants, `join_request`, vectors |
| 0x69 | C→S | `end_game` | vector |
| 0x6A | C→S | `join_list` | vector (not sent by the TCP/IP join) |
| 0x6B | C→S | `join_act` | loopback join |
| 0x6C | C→S | `save_upload` | `upload_parts`, `UploadAssembler`, vectors, loopback join |
| 0x6D | C→S | `ping` | typed (move codec) |
| 0x6E | C→S | `disconnect` | typed |

## Connections

The server listens on TCP port 4000 (`open_game::GAME_PORT`) and takes at most 8 players
(`open_game::MAX_PLAYERS`).

1. **Probe.** The client's TCP/IP menu first connects, waits for 0xAF (the server is up) or 0xB0 (refused),
   and closes the connection without sending anything. It then starts the game with game id 1.
2. **Greeting.** On every accepted connection the server sends `AF 01` raw, without a length prefix and
   uncompressed. Every later server message is compressed (below). The client never compresses.
3. **Join.** The client sends 0x68 (37 bytes): `token` from the client's settings (0 by default), `game_id` 1
   (`open_game::OPEN_GAME_ID`), its class, `version` 0x0E, `product_constant` 0xED5FCC50 (expansion) or
   0x2185EDD6 (classic; the server checks neither), `join_constant` 0x91A519B6, its language and its name (16 bytes, zero padded).
4. **Save upload.** Right after 0x68, without waiting, the client sends its character save as 0x6C parts
   (below).
5. **Checks.** The server answers a refused join with 0xB4 (codes below). It checks, in order: game id 1, an
   open game and a free, valid name (6); the version 0x0E (16); fewer than 8 players (15). Requests that fail
   the plain checks (name of more than 16 bytes or bad characters, language 14 or more, class 7 or more, an
   invalid token) are dropped without a reply.
6. **Game.** The server sends 0x01 (game flags), 0x00, then 0x02 at once (no realm to wait for).
7. **Act.** On 0x02 the client sends 0x6B. The server loads the uploaded save; a save it refuses gets 0xB4
   with a save code before any world data. Otherwise the act loads (0x03 and the world).
8. **Leave.** On 0x69 the server sends the character save back as 0xB3 parts, then 0xB0.

The menu never sends 0x6A; a server answers it with one 0xB2 entry per game, then a terminator entry (empty
name, count 0, game id 0xFFFF).

A host without a client that creates the game (0x67) must create game 1 itself before the first join.

## Refusal codes (0xB4)

`d2_gs::system_error::code` names them; `system_error_key` gives the text the client shows.

| Code | Name | When |
|---|---|---|
| 1–5, 7–14 | `BAD_CHARACTER` … `BAD_FILE` | the save loader refuses the save or one of its sections (character, quests, waypoints, stats, skills, inventory, corpses, header, hirelings, introductions, items, corpse items, the file); 14 also when no player unit results |
| 6 | `ILLEGAL_JOIN` | game id not 1, no open game, name taken or invalid |
| 15 | `GAME_FULL` | 8 players already |
| 16 | `VERSION_MISMATCH` | `version` not 0x0E |
| 17, 18 | `NIGHTMARE_LOCKED`, `HELL_LOCKED` | the character has not unlocked the game's difficulty |
| 19 | `SOFTCORE_IN_HARDCORE` | softcore character, hardcore game |
| 20 | `HARDCORE_IN_SOFTCORE` | hardcore character, softcore game |
| 21 | `DEAD_HARDCORE` | dead hardcore character |
| 23 | `CLASSIC_IN_EXPANSION` | classic character, expansion game |
| 24 | `EXPANSION_IN_CLASSIC` | expansion character or class in a classic game |
| 25 | `JOIN_FAILED` | the join failed |
| 26 | `ILLEGAL_JOIN_2` | second illegal-join code |

`Session::connect_open` turns a 0xB4 during the join into an `io::Error` of kind `ConnectionRefused` that
names the code.

## Save transfer

**Upload (0x6C, client to server).** `save_size` is the whole save on every part. The client sends
`save_size / 255` full parts (255 data bytes, 262-byte frames), then always one last part of
`save_size mod 255` bytes, which is empty (a 7-byte frame) when the size is a multiple of 255. The trailing
byte of each frame is unset. The server refuses a save of 0x2000 bytes or more, and a part that would take
the received data past the size given by the first part; the save is complete when the received data
reaches that size. `open_game::upload_parts` builds the parts, `open_game::UploadAssembler` joins them with
these checks.

**Return (0xB3, server to client).** Only an open-game (or LAN) host sends the save back: on leave (0x69),
at server shutdown, and when Diablo's and Baal's quests end. Parts carry up to 255 bytes, `first_part` is 1 on
the first part (the client restarts its buffer there), and `save_size` is the whole save on every part; the
client has the save when it has received `save_size` bytes. During play the server sends one part every sixth
message flush; three failed sends disconnect the client. `open_game::return_parts` builds the parts,
`open_game::ReturnAssembler` joins them.

## Compression and framing

After the greeting every server message is compressed with the D2GS Huffman code
(`d2_gs::d2gs_compression`): the server packs one or more messages into a frame of at most 0x204 bytes,
compresses it, and prefixes the compressed size in one byte (below 0xF0) or two bytes (`0xF0 | high`, low).
Client messages are never compressed and have no prefix; the server cuts them by the client width table
(`[widths] client` in `catalogue.toml`; 0x6C is `byte[1] + 7`).

## Coverage audit

Both 1.14d width tables against the catalogue (`cargo xtask gen` prints the counts):

- Server to client: 146 ids, every nonzero width of the server table plus the width-0 ids 0x2B, 0xAD and
  0xB1. 130 typed (nine through the skill-cast codec, five through the movement codec), 3 `size0` (0x2B,
  0xAD, 0xB1: width 0, the client cannot frame them) and 13 `unused` (0x12, 0x13, 0x14, 0x24, 0x25, 0x45,
  0x54, 0x66, 0x6E..0x72: a width, but no sender and the client ignores them).
- Client to server: 103 ids, every nonzero width of the client table, the width-0 ids 0x64, 0x65 and 0x6F
  and the 16-byte admin id 0xFF. 96 typed, 3 `size0` (0x64, 0x65, 0x6F) and 4 `unused` (0x2E, 0x42, 0x43,
  0x52: the server ignores them and the client never sends them).
- No entry is `partial` or `opaque`. Every message of the open-game session is typed and has a byte vector
  in `tests/tcpip_session.rs` or the generated wire test.

## Unresolved

- The expansion `product_constant` is 0xED5FCC50 in recorded 1.14d frames
  (`crates/d2-gs/tests/fixtures`). The server ignores this field. The classic value
  0x2185EDD6 still needs confirmation against a classic frame.
- The administrative replies of a server with a realm service (0xFA, 0xFB, 0xFC, 0xFD, 0xFF 0x01) are sent
  unframed and uncompressed and are not in the server width table. They are not part of an open game and
  have no layout here.
