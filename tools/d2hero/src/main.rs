//! d2hero: an open-source command-line hero tool for classic 1.14d (.d2s v96) characters. It also reads D2R
//! saves (versions 97 to 105): `dump` and `roundtrip` tell the formats apart by the save version.
//!
//! All game data comes from the game server's own classic archives at run time (`--game <dir>` or the
//! D2HERO_GAME environment variable) and, for D2R saves, from a directory of the D2R .txt tables
//! (`--d2r-tables <dir>` or D2HERO_D2R_TABLES); nothing derived from the game is stored in this tool.

mod build;
mod d2r;
mod d2s;
mod import;
mod item;
mod tables;
mod wirecheck;

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
d2hero - classic 1.14d character (.d2s v96) tool; reads D2R saves (versions 97 to 105) too

USAGE:
  d2hero gen       [--game DIR] LOADOUT.json -o OUT.d2s [--name NAME] [--seed N]
  d2hero edit      [--game DIR] IN.d2s PATCH.json -o OUT.d2s [--seed N]
  d2hero dump      [--game DIR] [--d2r-tables DIR] SAVE.d2s
  d2hero roundtrip [--game DIR] [--d2r-tables DIR] SAVE.d2s...
  d2hero convert   [--game DIR] [--d2r-tables DIR] SAVE.d2s -o OUT.d2s [--to classic|d2r] [--drop]
  d2hero selftest  [--game DIR] LOADOUT.json...
  d2hero wirecheck [--game DIR] FRAMES.tsv...
  d2hero totals    [--game DIR] LOADOUT.json|SAVE.d2s...   join stat messages (0x1D/0x1E/0x1F, skills, merc) and item totals
  d2hero import    [--game DIR] LOADOUT.json|SAVE.d2s [--account NAME] [--password PW] [--char NAME]
                   [--admin http://127.0.0.1:18080] [--env PATH/.env] [--seed N] [--out SAVE.d2s]
  d2hero tables    [--game DIR]
  d2hero cat       [--game DIR] 'data\\global\\excel\\NAME.txt'

DIR is a classic game directory with the patch, expansion and base archives (Windows or macOS names);
default: the D2HERO_GAME environment variable. 'dump' and 'roundtrip' read a D2R save with the D2R .txt
tables of --d2r-tables DIR (the directory of itemstatcost.txt or an extracted root with data/global/excel;
default: D2HERO_D2R_TABLES); item widths differ between save versions, so a subdirectory named by the save
version (DIR/97) is used when it exists. They need only the tables of the formats they meet.
'convert' reads a save of either format into the character model and writes it in the chosen format
(default: classic). It prints what has no place in the classic format (D2R-only items, rows, stats and
header data, values beyond a classic width) and refuses such a save unless --drop leaves those parts out.
'--to d2r' writes a D2R save back in its own version. A D2R shared stash (.d2i) is not converted. 'import' reads the realm admin token from REALMD_ADMIN_TOKEN
or the realm compose .env (--env, else D2HERO_REALM_ENV) and never prints it; it prints the account, password and character to this console only.
";

/// Options without a value.
const FLAGS: [&str; 1] = ["drop"];

struct Args {
    pos: Vec<String>,
    opts: Vec<(String, String)>,
}

impl Args {
    fn parse(v: &[String]) -> Args {
        let (mut pos, mut opts) = (Vec::new(), Vec::new());
        let mut i = 0;
        while i < v.len() {
            if let Some(k) = v[i].strip_prefix("--").filter(|k| FLAGS.contains(k)) {
                opts.push((k.to_string(), String::new()));
                i += 1;
            } else if let Some(k) = v[i].strip_prefix("--").or_else(|| if v[i] == "-o" { Some("out") } else { None }) {
                opts.push((k.to_string(), v.get(i + 1).cloned().unwrap_or_default()));
                i += 2;
            } else {
                pos.push(v[i].clone());
                i += 1;
            }
        }
        Args { pos, opts }
    }
    fn has(&self, k: &str) -> bool {
        self.opts.iter().any(|(a, _)| a == k)
    }
    fn get(&self, k: &str) -> Option<&str> {
        self.opts.iter().rev().find(|(a, _)| a == k).map(|(_, b)| b.as_str())
    }
}

fn game_dir(a: &Args) -> Result<PathBuf, String> {
    a.get("game").map(PathBuf::from).or_else(|| std::env::var_os("D2HERO_GAME").map(PathBuf::from)).ok_or_else(|| "no game directory: pass --game DIR or set D2HERO_GAME".to_string())
}

fn load(a: &Args) -> Result<tables::GameData, String> {
    tables::GameData::load(&game_dir(a)?)
}

fn load_d2r(a: &Args, version: u32) -> Result<d2_tables::txt_tables::TxtSaveTables, String> {
    let dir: PathBuf = a
        .get("d2r-tables")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("D2HERO_D2R_TABLES").map(PathBuf::from))
        .ok_or("a D2R save needs its tables: pass --d2r-tables DIR or set D2HERO_D2R_TABLES")?;
    // Item save widths differ between save versions: a directory of version-numbered table sets serves each
    // version from its own.
    let versioned = dir.join(version.to_string());
    d2r::load_tables(if versioned.is_dir() { &versioned } else { &dir })
}

/// The tables of each format, loaded when a save of that format first needs them.
struct Lazy<'a> {
    a: &'a Args,
    classic: Option<tables::GameData>,
    d2r: std::collections::HashMap<u32, d2_tables::txt_tables::TxtSaveTables>,
}

impl<'a> Lazy<'a> {
    fn new(a: &'a Args) -> Self {
        Lazy { a, classic: None, d2r: Default::default() }
    }
    fn classic(&mut self) -> Result<&tables::GameData, String> {
        if self.classic.is_none() {
            self.classic = Some(load(self.a)?);
        }
        Ok(self.classic.as_ref().unwrap())
    }
    fn d2r(&mut self, version: u32) -> Result<&d2_tables::txt_tables::TxtSaveTables, String> {
        if !self.d2r.contains_key(&version) {
            let t = load_d2r(self.a, version)?;
            self.d2r.insert(version, t);
        }
        Ok(&self.d2r[&version])
    }
    /// Parses and re-encodes a save of either format.
    fn reencode(&mut self, d: &[u8]) -> Result<Vec<u8>, String> {
        match d2_save::SaveFormat::detect(d).map_err(|e| e.to_string())? {
            d2_save::SaveFormat::Classic => {
                let gd = self.classic()?;
                d2s::Save::parse(d, gd).and_then(|s| s.encode(gd))
            }
            d2_save::SaveFormat::D2r(version) => {
                let t = self.d2r(version)?;
                let s = d2_save::d2r::D2rSave::parse(d, t).map_err(|e| e.to_string())?;
                s.encode(t).map_err(|e| e.to_string())
            }
        }
    }
}

fn read_json(p: &str) -> Result<Value, String> {
    let t = std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?;
    serde_json::from_str(&t).map_err(|e| format!("{p}: {e}"))
}

fn rng(a: &Args) -> build::Rng {
    match a.get("seed").and_then(|s| s.parse::<u64>().ok()) {
        Some(s) => build::Rng::seeded(s),
        None => build::Rng::from_os(),
    }
}

fn write_out(p: &str, d: &[u8]) -> Result<(), String> {
    if let Some(dir) = Path::new(p).parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(p, d).map_err(|e| format!("{p}: {e}"))
}

/// Encodes, parses back and re-encodes: the generated bytes must survive the reader exactly.
fn verify(gd: &tables::GameData, s: &d2s::Save) -> Result<Vec<u8>, String> {
    s.encode_verified(gd).map(|(_, bytes)| bytes).map_err(|error| match error {
        d2s::VerificationError::Encode(error) => error,
        d2s::VerificationError::Parse(error) => format!("generated save does not parse back: {error}"),
        d2s::VerificationError::ByteMismatch => "generated save does not re-encode byte-exact".into(),
    })
}

fn generate(a: &Args, gd: &tables::GameData, path: &str) -> Result<(d2s::Save, Value, Vec<u8>), String> {
    let mut lo = read_json(path)?;
    if let Some(n) = a.get("name") {
        lo["name"] = json!(n);
    }
    let (b, warnings) = build::build_save(gd, &lo, rng(a))?;
    for w in &warnings {
        eprintln!("warning: {w}");
    }
    let bytes = verify(gd, &b.save)?;
    Ok((b.save, b.summary, bytes))
}

fn run() -> Result<ExitCode, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = argv.first().cloned() else {
        print!("{USAGE}");
        return Ok(ExitCode::from(2));
    };
    let a = Args::parse(&argv[1..]);
    match cmd.as_str() {
        "gen" => {
            let gd = load(&a)?;
            let lo = a.pos.first().ok_or("gen needs LOADOUT.json")?;
            let out = a.get("out").ok_or("gen needs -o OUT.d2s")?;
            let (_, summary, bytes) = generate(&a, &gd, lo)?;
            write_out(out, &bytes)?;
            println!("{}", serde_json::to_string_pretty(&json!({"out": out, "bytes": bytes.len(), "summary": summary})).unwrap());
        }
        "edit" => {
            let gd = load(&a)?;
            let (inp, patch) = (a.pos.first().ok_or("edit needs IN.d2s")?, a.pos.get(1).ok_or("edit needs PATCH.json")?);
            let out = a.get("out").ok_or("edit needs -o OUT.d2s")?;
            let data = std::fs::read(inp).map_err(|e| format!("{inp}: {e}"))?;
            let mut s = d2s::Save::parse(&data, &gd)?;
            let warnings = build::apply_patch(&gd, &mut s, &read_json(patch)?, rng(&a))?;
            for w in &warnings {
                eprintln!("warning: {w}");
            }
            let bytes = verify(&gd, &s)?;
            write_out(out, &bytes)?;
            let cls = gd.classes[s.class() as usize].clone();
            println!("{}", serde_json::to_string_pretty(&json!({"out": out, "bytes": bytes.len(), "summary": build::summarize(&gd, &s, &cls)})).unwrap());
        }
        "dump" => {
            let p = a.pos.first().ok_or("dump needs SAVE.d2s")?;
            let d = std::fs::read(p).map_err(|e| format!("{p}: {e}"))?;
            let out = match d2_save::SaveFormat::detect(&d).map_err(|e| format!("{p}: {e}"))? {
                d2_save::SaveFormat::Classic => {
                    let gd = load(&a)?;
                    d2s::Save::parse(&d, &gd)?.to_json(&gd)
                }
                d2_save::SaveFormat::D2r(version) => {
                    let t = load_d2r(&a, version)?;
                    let s = d2_save::d2r::D2rSave::parse(&d, &t).map_err(|e| format!("{p}: {e}"))?;
                    d2r::to_json(&s)
                }
            };
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
        }
        "roundtrip" | "rt" => {
            let mut tables = Lazy::new(&a);
            let mut bad = 0;
            for p in &a.pos {
                let d = std::fs::read(p).map_err(|e| format!("{p}: {e}"))?;
                match tables.reencode(&d) {
                    Ok(e) if e == d => println!("EXACT {p} ({} bytes)", d.len()),
                    Ok(e) => {
                        bad += 1;
                        let at = e.iter().zip(&d).position(|(x, y)| x != y).unwrap_or(e.len().min(d.len()));
                        println!("DIFF  {p}: {} vs {} bytes, first difference at byte {at}", d.len(), e.len());
                    }
                    Err(e) => {
                        bad += 1;
                        println!("ERROR {p}: {e}");
                    }
                }
            }
            println!("{} of {} saves re-encode byte-exact", a.pos.len() - bad, a.pos.len());
            return Ok(if bad == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE });
        }
        "convert" => {
            use d2_save::character;
            use d2_save::convert::{Policy, to_classic};
            let p = a.pos.first().ok_or("convert needs SAVE.d2s")?;
            let out = a.get("out").ok_or("convert needs -o OUT.d2s")?;
            let d = std::fs::read(p).map_err(|e| format!("{p}: {e}"))?;
            let from = d2_save::SaveFormat::detect(&d).map_err(|e| format!("{p}: {e}"))?;
            let mut tables = Lazy::new(&a);
            let model = match from {
                d2_save::SaveFormat::Classic => character::read(&d, &tables.classic()?.save_tables),
                d2_save::SaveFormat::D2r(version) => character::read(&d, tables.d2r(version)?),
            }
            .map_err(|e| format!("{p}: {e}"))?;
            let to = a.get("to").unwrap_or("classic");
            let bytes = match to {
                "classic" => {
                    let policy = if a.has("drop") { Policy::Drop } else { Policy::Refuse };
                    let gd = tables.classic()?;
                    let conv = to_classic(&model, &gd.save_tables, gd, policy).map_err(|e| format!("{p}: {e}"))?;
                    print!("{}", conv.report);
                    character::write(&conv.character, d2_save::SaveFormat::Classic, &gd.save_tables)
                }
                "d2r" => {
                    // A D2R save is written in its own version; a classic character has no D2R data to write.
                    let version = model.d2r.as_ref().map_or(d2_save::d2r::DEFAULT_VERSION, |d| d.version);
                    let empty = d2_tables::txt_tables::TxtSaveTables::default();
                    let t = if model.d2r.is_some() { tables.d2r(version)? } else { &empty };
                    character::write(&model, d2_save::SaveFormat::D2r(version), t)
                }
                t => return Err(format!("unknown target format '{t}' (classic or d2r)")),
            }
            .map_err(|e| format!("{p}: {e}"))?;
            write_out(out, &bytes)?;
            println!("{p} ({from:?}) -> {out} ({to}, {} bytes)", bytes.len());
        }
        "wirecheck" => {
            // The generated client-form item layout against the legacy item decoders on recorded frames.
            let gd = load(&a)?;
            let ok = wirecheck::run(&game_dir(&a)?, &gd, &a.pos)?;
            return Ok(if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE });
        }
        "selftest" => {
            let gd = load(&a)?;
            let mut bad = 0;
            for p in &a.pos {
                match generate(&a, &gd, p) {
                    Ok((s, summary, bytes)) => println!("OK    {p}: {} {} level {}, {} items, {} merc items, {} bytes, +all {} +class {} fcr {} fhr {}", s.name(), summary["class"].as_str().unwrap_or(""), s.level(), s.items().len(), summary["merc_items"], bytes.len(), summary["plus_all_skills"], summary["plus_class_skills"], summary["fcr"], summary["fhr"]),
                    Err(e) => {
                        bad += 1;
                        println!("FAIL  {p}: {e}");
                    }
                }
            }
            return Ok(if bad == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE });
        }
        "totals" => {
            // Stat messages the server sends on join, computed from a loadout or a save (see build::packet_totals).
            let gd = load(&a)?;
            let mut out = Vec::new();
            for p in &a.pos {
                let save = if p.to_ascii_lowercase().ends_with(".json") {
                    generate(&a, &gd, p)?.0
                } else {
                    let d = std::fs::read(p).map_err(|e| format!("{p}: {e}"))?;
                    d2s::Save::parse(&d, &gd)?
                };
                let mut t = build::packet_totals(&gd, &save);
                t["source"] = json!(p);
                out.push(t);
            }
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
        }
        "import" => {
            let gd = load(&a)?;
            let src = a.pos.first().ok_or("import needs LOADOUT.json or SAVE.d2s")?;
            return import::run(&a.opts, &gd, src, rng(&a)).map(|_| ExitCode::SUCCESS);
        }
        "tables" => {
            let gd = load(&a)?;
            println!("archives: {}", gd.source);
            for (n, txt, bin) in &gd.record_counts {
                println!("{n}: {txt} txt records, bin {}", bin.map(|b| b.to_string()).unwrap_or("-".into()));
            }
            for c in &gd.classes {
                println!("{} ({}): {} class skills {:?}", c.name, c.code, c.skills.len(), c.skills);
            }
        }
        "cat" => {
            let set = d2_mpq::ArchiveSet::open_dir(&game_dir(&a)?)?;
            let p = a.pos.first().ok_or("cat needs an archive path")?;
            let (_, d) = set.read(p)?.ok_or_else(|| format!("{p} is not in the archives"))?;
            use std::io::Write;
            std::io::stdout().write_all(&d).map_err(|e| e.to_string())?;
        }
        "help" | "--help" | "-h" => print!("{USAGE}"),
        c => return Err(format!("unknown command '{c}'\n{USAGE}")),
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
