//! Decodes the stat lists of every S2C 0x9C / 0x9D item in captured frame files with the server's save columns
//! and, for comparison, with a second (installed) itemstatcost.txt. Host-only check: the tables are read from a
//! local directory of the server's excel tables (itemstatcost, armor, weapons, misc, itemtypes) and never committed.
//!
//! Usage: `item_stats_check <server txt dir> [--installed <itemstatcost.txt>] <frames file>...`
//! A frames file holds lines with an `s2c` cell and the frame hex as the last cell (space- or tab-separated).
//! An item counts as exact when its stat lists end with their 511 terminators and only zero padding follows.

use d2_items::item_stats::{decode_item_stats, parse_itemstatcost, StatDefs, StatStop};
use d2_items::items::{decode_item_packet, ItemBase, ItemLocation, ItemQuality, ItemStop, NormalTypes, StatLists, TailLayout};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

struct Table {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Table {
    fn read(path: &Path) -> Result<Table, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut lines = text.lines().map(|l| l.strip_suffix('\r').unwrap_or(l).split('\t').map(str::to_owned).collect::<Vec<_>>());
        let header = lines.next().ok_or_else(|| format!("{} is empty", path.display()))?;
        Ok(Table { header, rows: lines.collect() })
    }
    fn col(&self, name: &str) -> Option<usize> {
        self.header.iter().position(|h| h == name)
    }
    fn cell<'a>(&self, row: &'a [String], name: &str) -> &'a str {
        self.col(name).and_then(|i| row.get(i)).map_or("", |c| c.trim())
    }
}

struct Base {
    types: Vec<String>,
    stackable: bool,
}

struct Tables {
    bases: HashMap<String, Base>,
    equiv: HashMap<String, Vec<String>>,
}

impl Tables {
    fn load(dir: &Path) -> Result<Tables, String> {
        let mut bases = HashMap::new();
        for name in ["armor.txt", "weapons.txt", "misc.txt"] {
            let t = Table::read(&dir.join(name))?;
            for r in &t.rows {
                let code = t.cell(r, "code");
                if code.is_empty() {
                    continue;
                }
                let types = [t.cell(r, "type"), t.cell(r, "type2")].into_iter().filter(|s| !s.is_empty()).map(str::to_owned).collect();
                bases.insert(code.to_owned(), Base { types, stackable: t.cell(r, "stackable") == "1" });
            }
        }
        let t = Table::read(&dir.join("itemtypes.txt"))?;
        let mut equiv = HashMap::new();
        for r in &t.rows {
            let code = t.cell(r, "Code");
            if !code.is_empty() {
                let up = [t.cell(r, "Equiv1"), t.cell(r, "Equiv2")].into_iter().filter(|s| !s.is_empty()).map(str::to_owned).collect();
                equiv.insert(code.to_owned(), up);
            }
        }
        Ok(Tables { bases, equiv })
    }

    /// The game's item type test: the base's type or type2, or one of their Equiv ancestors, is `want`.
    fn is_type(&self, base: &Base, want: &str) -> bool {
        let mut seen = HashSet::new();
        let mut todo: Vec<String> = base.types.clone();
        while let Some(t) = todo.pop() {
            if t == want {
                return true;
            }
            if seen.insert(t.clone()) {
                todo.extend(self.equiv.get(&t).cloned().unwrap_or_default());
            }
        }
        false
    }
}

fn layout(t: &Tables, base: &Base, defs: &StatDefs) -> Option<TailLayout> {
    let armor = t.is_type(base, "armo");
    let weapon = !armor && t.is_type(base, "weap");
    Some(TailLayout {
        armor,
        weapon,
        gold: !armor && !weapon && t.is_type(base, "gold"),
        stackable: base.stackable,
        armor_class: defs.save_width(31)?,
        max_durability: defs.save_width(73)?,
        durability: defs.save_width(72)?,
        sockets: defs.save_width(194)?,
    })
}

fn frames(path: &Path) -> Result<Vec<Vec<u8>>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    for line in text.lines() {
        let cells: Vec<&str> = line.split(|c: char| c == '\t' || c == ' ').filter(|c| !c.is_empty()).collect();
        let Some(i) = cells.iter().position(|c| *c == "s2c") else { continue };
        let Some(hex) = cells.last().filter(|h| h.len() >= 2 && (h.starts_with("9c") || h.starts_with("9d"))) else { continue };
        let _ = i;
        let bytes: Option<Vec<u8>> = (0..hex.len() / 2).map(|k| u8::from_str_radix(&hex[2 * k..2 * k + 2], 16).ok()).collect();
        if let Some(b) = bytes {
            out.push(b);
        }
    }
    Ok(out)
}

#[derive(Default)]
struct Tally {
    exact: usize,
    stops: BTreeMap<String, usize>,
}

fn check(t: &Tables, defs: &StatDefs, frame: &[u8]) -> Option<Result<(), String>> {
    let (packet, _) = decode_item_packet(frame).ok()??;
    let bits = &packet.item;
    if bits.stop != Some(ItemStop::Tables) && bits.stop != Some(ItemStop::NeedsItemType) {
        return None;
    }
    let complete = bits.complete?;
    let Some(ItemBase::Code(code)) = &bits.base else { return None };
    let code = code.as_str()?.trim().to_owned();
    let Some(base) = t.bases.get(&code) else { return Some(Err(format!("base {code} not in the tables"))) };
    let types = (complete.quality == ItemQuality::Normal).then(|| NormalTypes {
        charm: t.is_type(base, "char"),
        monster_body_part: t.is_type(base, "body") && !t.is_type(base, "play"),
        scroll_or_book: t.is_type(base, "scro") || t.is_type(base, "book"),
    });
    let again = bits.continue_tail(types, layout(t, base, defs)?);
    let tail = again.tail.as_ref()?;
    if tail.stat_lists != StatLists::Present {
        return None;
    }
    let stats = decode_item_stats(&again, defs);
    Some(match (stats.stop, stats.padding_only()) {
        (None, Some(true)) => Ok(()),
        (None, other) => Err(format!("{code}: trailing bits not padding ({other:?})")),
        (Some(StatStop::Truncated { stat, field }), _) => Err(format!("{code}: truncated at stat {stat:?} {field}")),
        (Some(stop), _) => Err(format!("{code}: {stop:?}")),
    })
}

/// Every 0x9C / 0x9D frame, decoded as far as the server's tables allow: `(action, outcome)`. Outcomes: `gold N`
/// (compact gold with its amount), `compact` (a compact item whose bits after the code are zero padding),
/// `complete` (tail and stat lists read to their 511 terminators), or the reason the decode stopped.
fn classify(t: &Tables, defs: &StatDefs, frame: &[u8]) -> (String, String, String) {
    let Ok(Some((packet, _))) = decode_item_packet(frame) else { return ("?".into(), "?".into(), "packet does not decode".into()) };
    let action = format!("{:02x} {:?}", packet.action.raw(), packet.action);
    let bits = &packet.item;
    let place = match (&bits.mode, &bits.location) {
        (Some(m), Some(ItemLocation::Stored { body_loc, x, y, .. })) => format!("{m:?} {body_loc:?} {x},{y}"),
        (Some(m), Some(ItemLocation::Ground { .. })) => format!("{m:?} ground"),
        (m, _) => format!("{m:?}"),
    };
    let code = match &bits.base {
        Some(ItemBase::Code(c)) => c.as_str().unwrap_or("?").trim().to_owned(),
        Some(ItemBase::Ear { .. }) => return (action, place, "ear".into()),
        None => return (action, place, format!("no base ({:?})", bits.stop)),
    };
    let Some(base) = t.bases.get(&code) else { return (action, place, format!("base {code} not in the tables")) };
    let compact = bits.flags.is_some_and(|f| f.compact());
    if compact {
        if t.is_type(base, "gold") {
            return (action, place, match bits.compact_gold() {
                Some(n) => format!("gold {}", if n >= 4096 { "32-bit" } else { "12-bit" }),
                None => "gold amount truncated".into(),
            });
        }
        let rest = bits.bitstream_len * 8 - bits.tail_bit.min(bits.bitstream_len * 8);
        let zero = (bits.tail_bit..bits.bitstream_len * 8).all(|i| bits.stream[i / 8] >> (i % 8) & 1 == 0);
        // A quest base would carry the quest difficulty here; this check does not read it.
        return (action, place, if zero { "compact".into() } else { format!("compact {code}: {rest} non-zero trailing bits") });
    }
    match check(t, defs, frame) {
        Some(Ok(())) => (action, place, "complete".into()),
        Some(Err(why)) => (action, place, why),
        None => {
            let Some(layout) = layout(t, base, defs) else { return (action, place, "no layout".into()) };
            let types = bits.complete.as_ref().filter(|c| c.quality == ItemQuality::Normal).map(|_| NormalTypes {
                charm: t.is_type(base, "char"),
                monster_body_part: t.is_type(base, "body") && !t.is_type(base, "play"),
                scroll_or_book: t.is_type(base, "scro") || t.is_type(base, "book"),
            });
            let again = bits.continue_tail(types, layout);
            match (&again.tail, again.stop) {
                (Some(tail), _) if tail.stat_lists != StatLists::Present => (action, place, "complete (no stat lists)".into()),
                (_, stop) => (action, place, format!("{code}: stop {stop:?}")),
            }
        }
    }
}

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let dir = args.next().ok_or("usage: item_stats_check <server txt dir> [--installed <itemstatcost.txt>] <frames file>...")?;
    let dir = Path::new(&dir);
    let read_defs = |p: &Path| -> Result<StatDefs, String> { parse_itemstatcost(&std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?) };
    let server = read_defs(&dir.join("itemstatcost.txt"))?;
    let tables = Tables::load(dir)?;
    let mut installed = None;
    let mut files = Vec::new();
    while let Some(a) = args.next() {
        if a == "--installed" {
            installed = Some(read_defs(Path::new(&args.next().ok_or("--installed needs a path")?))?);
        } else {
            files.push(a);
        }
    }
    let mut seen = HashSet::new();
    let mut tallies: Vec<(&str, StatDefs, Tally)> = vec![("server", server.clone(), Tally::default())];
    if let Some(i) = installed {
        // The client's view: installed rows (names and all ids), wire columns from the installed table.
        tallies.push(("installed", i.clone(), Tally::default()));
        tallies.push(("installed+server columns", i.with_server_columns(&server), Tally::default()));
    }
    let mut items = 0;
    for f in &files {
        for frame in frames(Path::new(f))? {
            if !seen.insert(frame.clone()) {
                continue;
            }
            let mut counted = false;
            for (_, defs, tally) in tallies.iter_mut() {
                match check(&tables, defs, &frame) {
                    None => {}
                    Some(Ok(())) => {
                        tally.exact += 1;
                        counted = true;
                    }
                    Some(Err(why)) => {
                        *tally.stops.entry(why).or_default() += 1;
                        counted = true;
                    }
                }
            }
            items += usize::from(counted);
        }
    }
    println!("{items} distinct identified items with stat lists ({} distinct item frames)", seen.len());
    for (name, _, tally) in &tallies {
        let bad: usize = tally.stops.values().sum();
        println!("{name}: {} exact, {bad} not", tally.exact);
        for (why, n) in tally.stops.iter().take(12) {
            println!("  {n:>4}  {why}");
        }
    }
    // Per action: where the item is and how far it decodes (the server columns).
    let mut by: BTreeMap<(String, String, String), usize> = BTreeMap::new();
    for frame in &seen {
        let (action, place, outcome) = classify(&tables, &server, frame);
        let place = place.split(' ').take(2).collect::<Vec<_>>().join(" ");
        *by.entry((action, place, outcome)).or_default() += 1;
    }
    println!("
item actions (distinct frames, server columns)");
    for ((action, place, outcome), n) in &by {
        println!("{n:>5}  {action:<26} {place:<22} {outcome}");
    }
    Ok(())
}
