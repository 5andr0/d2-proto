# d2hero

An open-source command-line hero tool for classic 1.14d characters (`.d2s` version 96). It reads, writes,
generates and edits saves, including exact item bitstreams, and imports characters into a realmd realm.

Every table comes from the game server's own classic archives at run time (`--game DIR`, or the `D2HERO_GAME`
environment variable): `patch_d2.mpq`, `d2exp.mpq` and `d2data.mpq` (Windows or macOS names). The tool stores no game
data, and nothing it reads from the archives is committed.

```
cargo build --release
d2hero gen       --game DIR presets/sorceress99.json -o TestSorceress.d2s
d2hero edit      --game DIR IN.d2s patch.json -o OUT.d2s
d2hero dump      --game DIR SAVE.d2s            # JSON: header, stats, skills, quests, waypoints, items, merc
d2hero roundtrip --game DIR SAVE.d2s...         # parse + re-encode; exit 1 unless every save is byte-exact
d2hero convert   --game DIR SAVE.d2s -o OUT.d2s [--to classic|d2r] [--drop]   # either format -> the chosen one
d2hero selftest  --game DIR presets/*.json      # build each loadout and check encode -> parse -> encode
d2hero totals    --game DIR presets/*.json      # stat messages the server sends on join (0x1D/0x1E/0x1F, skills, merc)
d2hero import    --game DIR presets/paladin99.json [--account NAME] [--password PW] [--char NAME]
d2hero tables    --game DIR                     # archive set, table record counts, class skill lists
d2hero cat       --game DIR 'data\global\excel\Runes.txt'
```

`dump` and `roundtrip` also read D2R saves (versions 97 to 105) with the D2R `.txt` tables of `--d2r-tables DIR`
(or `D2HERO_D2R_TABLES`; a subdirectory named by the save version is used when it exists). `convert` reads a save
of either format into the d2-save character model and writes it as a classic save (the default) or, for a D2R
save, back in its own version. It prints the conversion report: what has no classic place (items, rows, stats and
header data only D2R has, values beyond a classic width). A save with such parts is refused unless `--drop` leaves
them out; nothing is clamped. A D2R shared stash (`.d2i`) has no classic counterpart and is not converted.

`import` creates the account (random name and password unless given) and imports the character through realmd's
admin API (`--admin`, default `http://127.0.0.1:18080`). It reads the bearer token from `REALMD_ADMIN_TOKEN` or from
the realm compose `.env` (`--env`, or the path in `D2HERO_REALM_ENV`) and never prints it.
The account, password and character are printed to the local console only. Character names are unique across the
realm; a loadout import appends random letters to the preset name.

Completing quests (`"quests"` in a loadout or a patch) also marks the NPCs of every completed act as introduced (the
save's NPC section, bytes 717-740) and, after Act V, the Harrogath NPCs' congratulations as heard (A5Q6 word bits
4-9), so the server offers no introduction texts. `D2HERO_NPC_INTROS=0` leaves those bits clear. The
welcome-back bits (741-764) stay clear either way.

`tests/keys.json` covers ears, gold piles, a by-time affix and ethereal items; it is a test loadout, not a play preset.

The loadout format and the item keys follow `presets/` and `tests/keys.json`; `src/build.rs` documents each key.

`xcheck/xcheck.cjs` cross-checks saves against the independent open-source parser
[dschu012/d2s](https://github.com/dschu012/d2s) (npm `@dschu012/d2s`), with that parser's constants built from the
same server archives:

```
node xcheck/xcheck.cjs --d2hero target/release/d2hero.exe --game DIR --d2s node_modules/@dschu012/d2s SAVE.d2s...
```
