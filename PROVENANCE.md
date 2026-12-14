# Provenance

## Licences of the sources

The repository is licensed `AGPL-3.0-or-later` (`LICENSE`, `README.md`) for now; the goal is MIT. Every source we
copy, port, generate from or link must then be MIT-compatible (MIT, BSD, ISC, Apache-2.0, zlib, CC0, Unlicense,
public domain); GPL, LGPL and AGPL code, tables or ports are excluded, MPL needs review, and sources without a
licence cannot be used. The linked crates are checked by `deny.toml`
(`cargo deny --workspace --locked check licenses`). This is a working inventory, not legal advice.

Verdicts: **ok** (compatible with MIT, notice in `NOTICE.md` where code or data is used) · **replace** (must go
before an MIT release) · **review** (needs a decision) · **unresolved**. Message layouts and other wire-format
facts are protocol facts anyone can observe on the wire; they need a citation, not a licence. Ported code, tables
and algorithms need an MIT-compatible source.

| Source | Licence | Kind | Used for | Verdict |
|---|---|---|---|---|
| [Classic game projects and licences](NOTICE.md) | MIT | game libraries and servers | packet, item, save, stat and quest layouts, bit buffer, character generation and game session behaviour | review |
| [dschu012/d2s](https://github.com/dschu012/d2s) (npm `@dschu012/d2s` 2.0.36) | ISC (npm metadata; the repository has no licence file) | save-file library | d2hero cross-check only: `tools/d2hero/xcheck` installs it at test time; no code or data of it is vendored | ok |
| [ResurrectedTrader/d2s-rs](https://github.com/ResurrectedTrader/d2s-rs) (`d2s` 0.1.1, `435ea1c`) | MIT | save-file library | the D2R save layouts (`spec/save/d2r_head.toml`, `spec/save/d2r_item_lists.toml`, `spec/items/d2r_item.toml`); the item code prefix codes (data: `ITEM_CODE_HUFFMAN` in `xtask/src/bits_runtime.rs.in`) | ok |
| [feored/halbu](https://github.com/feored/halbu) (`halbu` 0.3.0, `89bd5ff`) | MIT | save-file library | cross-reference for the D2R header offsets of versions 99 and 105; no code or data | ok |
| [MephisTools/diablo2-protocol](https://github.com/MephisTools/diablo2-protocol) | MIT | protocol library | S2C packet lengths (data) | ok (notice in `spec/d2gs/s2c_lengths_sources.md`) |
| [jaenster/libd2](https://github.com/jaenster/libd2) (`00004e6`) | MIT (its game-data blobs are excluded by its own notice) | library | S2C packet lengths (data); cross-reference for X-SHA-1 (`packages/bnet/src/xsha1.zig`) and CheckRevision v3a (`packages/bnet/src/checkrev.zig`) in `crates/d2-bnet/src/hash.rs` | ok |
| [jaenster/d2-dedicated-server](https://github.com/jaenster/d2-dedicated-server) realmd (`b661cace` in the layout docs) | MIT | open-source realm server | BNCS, MCP and BNFTP layouts checked against what it reads and writes; CheckRevision v3a (`hash::modern_check_revision`); the MCP ladder buffer (`spec/mcp/mcp_ladder_data.toml`) | ok |
| [blacha/diablo2](https://github.com/blacha/diablo2) (`45c91b3b`) | MIT | protocol library | D2GS Huffman test vectors (`crates/d2-gs/src/d2gs_compression.rs`) | ok |
| [Davnit/bncs.py](https://github.com/Davnit/bncs.py) (branch `develop`, `e5de8dd`) | MIT | client library | Lockdown CheckRevision port (`crates/d2-bnet/src/auth/lockdown.rs`); the Warcraft III server-signature modulus and exponent (`auth/nls.rs`); X-SHA-1 cross-reference (`bncs/hashing/bsha.py`); test vectors (`tests/bnet_auth.rs`) | ok |
| [erocarrera/pefile](https://github.com/erocarrera/pefile) | MIT | PE library | the PE reading behaviour the Lockdown port reproduces (`lockdown.rs` `Pe`) | ok |
| [Hackage `xsha1`](https://hackage.haskell.org/package/xsha1) (Alex Kropivny) | MIT | cryptanalysis library | cross-reference for X-SHA-1 (`hash.rs`); no code | ok |
| [BNETDocs](https://bnetdocs.org) | no explicit content licence; its legal page calls the content "owned by the general public" | public protocol documentation | message layouts, CheckRevision (document 47), NLS/SRP (document 24), status codes | ok (facts) |
| [BNETDocs/bncsutil](https://github.com/BNETDocs/bncsutil) (whole library) | LGPL-2.1-or-later | client library | test oracle only: `crates/d2-bnet/tests/support/auth_vectors` builds it in a separate container and records its outputs as vectors; nothing of it is linked or copied | ok (black box) |
| [pvpgn/pvpgn-server](https://github.com/pvpgn/pvpgn-server) | GPL-2.0-or-later | open-source server | test harness only: `crates/d2-bnet/tests/support/pvpgn` patches and builds a separate server container; `d2-bnet` describes how PvPGN behaves on the wire (interoperability), with no PvPGN code, struct or function names | ok (black box, facts) |
| zlib `contrib/blast/blast.c` (Mark Adler, version 1.3) | zlib | decompressor | PKWARE DCL explode algorithm (`crates/d2-mpq/src/explode.rs`) | ok |
| StormLib MPQ format notes (Ladislav Zezula) and the community MPQ format page | documentation (StormLib itself is MIT) | format documentation | `crates/d2-mpq/src/mpq.rs` | ok (facts) |
| The Phrozen Keep forum threads, the Arreat Summit, Trevin Beattie's save notes, Skywing's Lockdown documentation | public documentation | documentation | facts | ok (facts) |
| Cargo dependencies (`Cargo.lock`) | MIT, Apache-2.0, Unlicense, Zlib, 0BSD, Unicode-3.0 | crates | flate2/miniz_oxide, serde, serde_json, toml, regex and their dependencies | ok (`deny.toml`) |

The full MIT notices of the packet-length sources are in `spec/d2gs/s2c_lengths_sources.md`. Diablo II game data
is not included; tests read an installed game.

## Battle.net auth (`crates/d2-bnet`)

- `auth/lockdown.rs`: a port of bncs.py `lockdown.py` and `bsha.py` (MIT); its PE readers follow pefile (MIT).
  Notices in `NOTICE.md`.
- `auth/nls.rs`: own code written from public protocol documentation (BNETDocs document 24 "NLS/SRP Protocol",
  RFC 2945, SRP-6). The Warcraft III server-signature modulus and exponent come from bncs.py (MIT).
- `auth/cdkey.rs`, `auth/cdkey_starcraft.rs`, `auth/revision.rs`, `auth/bignum.rs` and `hash.rs`: own code.
  `hash.rs` cites libd2, bncs.py, the Hackage `xsha1` package and realmd (all MIT) as cross-references.
- Test vectors: `tests/bnet_auth.rs` records the outputs of bncs.py (MIT) and of BNCSUtil (LGPL-2.1) run as a
  separate program; `tests/support/key_revision/` holds synthetic keys and files with computed outputs. No
  BNCSUtil code is in this repository or linked into it.
