//! Random client-form item packets (D2GS 0x9C / 0x9D) through both readings of `d2_items`: the typed progressive
//! decoders (`items` + `item_stats`) and a whole-item decode of the generated layout. Each must read every item
//! completely and return the field values the writer below put in, and the layout must write the body back
//! byte-exact (`d2_items::conformance`).
//!
//! The items are written here in the client form of the item bitstream, independently of both readings, and the
//! writer records the value of every field it writes: those records are the expectations. The tables are hand-made:
//! widths and flags chosen to exercise every branch, not game data. A table with one stat width changed must make
//! the check fail for every item that carries that stat, and only for those.

use std::collections::{BTreeMap, HashMap};

use d2_items::conformance::{Fields, check_frame, generated, legacy};
use d2_items::item_stats::{StatDefs, parse_itemstatcost};
use d2_items::stream::{BaseColumns, SaveTables, StatColumns};

const IDENTIFIED: u32 = 0x10;
const SOCKETED: u32 = 0x800;
const EAR: u32 = 0x1_0000;
const COMPACT: u32 = 0x20_0000;
const PERSONALIZED: u32 = 0x100_0000;
const GAMBLE: u32 = 0x200_0000;
const RUNEWORD: u32 = 0x400_0000;
const LAYOUT_FLAGS: u32 = IDENTIFIED | SOCKETED | EAR | COMPACT | PERSONALIZED | GAMBLE | RUNEWORD;
/// The item formats the writer emits: classic (2) and expansion (101).
const ITEM_FORMATS: [u64; 2] = [2, 101];
/// Damage leads: no param, followed by the values of the next one or two stats.
const LEADS: [u16; 6] = [17, 48, 50, 52, 54, 57];

struct Tables {
    stats: HashMap<u16, (&'static str, StatColumns)>,
    bases: Vec<([u8; 4], BaseColumns)>,
}

impl SaveTables for Tables {
    fn base(&self, code: [u8; 4]) -> Option<BaseColumns> {
        self.bases.iter().find(|(c, _)| *c == code).map(|(_, b)| *b)
    }
    fn stat(&self, id: u16) -> Option<StatColumns> {
        self.stats.get(&id).map(|(_, c)| *c)
    }
}

impl Tables {
    /// The same tables with one stat's `Save Bits` changed.
    fn with_width(mut self, id: u16, bits: u32) -> Self {
        self.stats.get_mut(&id).unwrap().1.save_bits = bits;
        self
    }

    fn new() -> Self {
        let stats = [
            // id, Stat, Save Bits, Save Add, Save Param Bits, ValShift
            (0, "strength", 8, 32, 0, 0),
            (7, "maxhp", 9, 32, 0, 8),
            (17, "item_maxdamage_percent", 9, 0, 0, 0),
            (18, "item_mindamage_percent", 9, 0, 0, 0),
            (31, "armorclass", 11, 10, 0, 0),
            (39, "fireresist", 8, 50, 0, 0),
            (48, "firemindam", 6, 0, 0, 0),
            (49, "firemaxdam", 7, 0, 0, 0),
            (50, "lightmindam", 6, 0, 0, 0),
            (51, "lightmaxdam", 7, 0, 0, 0),
            (52, "magicmindam", 6, 0, 0, 0),
            (53, "magicmaxdam", 7, 0, 0, 0),
            (54, "coldmindam", 8, 0, 0, 0),
            (55, "coldmaxdam", 9, 0, 0, 0),
            (56, "coldlength", 8, 0, 0, 0),
            (57, "poisonmindam", 10, 0, 0, 0),
            (58, "poisonmaxdam", 10, 0, 0, 0),
            (59, "poisonlength", 9, 0, 0, 0),
            (72, "durability", 9, 0, 0, 0),
            (73, "maxdurability", 8, 2, 0, 0),
            (83, "item_addclassskills", 3, 0, 3, 0),
            (97, "item_nonclassskill", 1, 0, 9, 0),
            (107, "item_singleskill", 3, 0, 9, 0),
            (188, "item_addskill_tab", 3, 0, 16, 0),
            (194, "item_numsockets", 4, 0, 0, 0),
            (201, "item_skillongethit", 7, 0, 16, 0),
            (356, "questitemdifficulty", 2, 0, 0, 0),
        ]
        .into_iter()
        .map(|(id, name, bits, add, param, shift)| {
            let c = StatColumns {
                save_bits: bits,
                save_add: add,
                save_param_bits: param,
                csv_bits: bits,
                csv_param: param,
                val_shift: shift,
            };
            (id, (name, c))
        })
        .collect();
        let b = BaseColumns::default();
        let bases = vec![
            (*b"cap ", BaseColumns { armor: true, ..b }),
            (*b"axe ", BaseColumns { weapon: true, ..b }),
            (*b"jav ", BaseColumns { weapon: true, stackable: true, ..b }),
            (*b"gld ", BaseColumns { gold: true, ..b }),
            (*b"bks ", BaseColumns { quest: true, quest_diff_check: true, ..b }),
            (*b"qst ", BaseColumns { quest: true, ..b }),
            (*b"tbk ", BaseColumns { scroll_or_book: true, stackable: true, ..b }),
            (*b"tsc ", BaseColumns { scroll_or_book: true, ..b }),
            (*b"cm1 ", BaseColumns { charm: true, ..b }),
            (*b"hrt ", BaseColumns { body_part: true, ..b }),
            (*b"key ", BaseColumns { stackable: true, ..b }),
            (*b"rin ", b),
        ];
        Self { stats, bases }
    }

    /// The same columns as itemstatcost.txt text, for the typed stat decoder.
    fn itemstatcost(&self) -> String {
        let mut text = String::from("Stat\tID\tSave Bits\tSave Add\tSave Param Bits\tValShift\n");
        let sorted: BTreeMap<_, _> = self.stats.iter().collect();
        for (id, (name, c)) in sorted {
            text += &format!("{name}\t{id}\t{}\t{}\t{}\t{}\n", c.save_bits, c.save_add, c.save_param_bits, c.val_shift);
        }
        text
    }

    fn width(&self, id: u16) -> u32 {
        self.stats[&id].1.save_bits
    }

    fn add(&self, id: u16) -> i64 {
        self.stats[&id].1.save_add
    }
}

/// xorshift64*.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn bits(&mut self, n: u32) -> u64 {
        if n >= 64 { self.next() } else { self.next() & ((1u64 << n) - 1) }
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

/// LSB-first bit writer.
#[derive(Default)]
struct Bits {
    data: Vec<u8>,
    len: usize,
}

impl Bits {
    fn put(&mut self, value: u64, width: u32) {
        for i in 0..width {
            if self.len % 8 == 0 {
                self.data.push(0);
            }
            if (value >> i) & 1 != 0 {
                *self.data.last_mut().unwrap() |= 1 << (self.len % 8);
            }
            self.len += 1;
        }
    }
}

/// The fields one item was written with, rendered as `d2_items::conformance` renders a decoded item, and the
/// stats it carries.
#[derive(Default)]
struct Expect {
    fields: Fields,
    stats: Vec<u16>,
}

impl Expect {
    fn set(&mut self, key: &'static str, value: impl ToString) {
        self.fields.insert(key, value.to_string());
    }
}

fn opt<T: ToString>(v: Option<T>) -> String {
    v.map_or_else(|| "-".to_string(), |v| v.to_string())
}

/// What the generated items covered.
#[derive(Default)]
struct Coverage(BTreeMap<&'static str, usize>);

impl Coverage {
    fn hit(&mut self, what: &'static str) {
        *self.0.entry(what).or_default() += 1;
    }
}

fn gold_amount(r: &mut Rng, w: &mut Bits) -> u64 {
    let big = r.chance(30);
    w.put(u64::from(big), 1);
    let amount = r.bits(if big { 32 } else { 12 });
    w.put(amount, if big { 32 } else { 12 });
    amount
}

/// A name of 1..=15 characters and its terminator.
fn seven_bit_name(r: &mut Rng, w: &mut Bits) -> String {
    let chars: Vec<u8> = (0..1 + r.below(15)).map(|_| 1 + r.below(127) as u8).collect();
    for &c in &chars {
        w.put(u64::from(c), 7);
    }
    w.put(0, 7);
    String::from_utf8_lossy(&chars).into_owned()
}

/// One stat list; the stats as `id/param=value` in save units.
fn stat_list(r: &mut Rng, w: &mut Bits, t: &Tables, cov: &mut Coverage, e: &mut Expect) -> String {
    let mut ids: Vec<u16> = t.stats.keys().copied().collect();
    ids.sort_unstable();
    let mut out = Vec::new();
    let mut last = None;
    for _ in 0..r.below(6) {
        let id = ids[r.below(ids.len() as u64) as usize];
        if id == 0 && last == Some(0) {
            continue;
        }
        last = Some(id);
        w.put(u64::from(id), 9);
        if LEADS.contains(&id) {
            cov.hit("damage lead");
            let n = if id == 54 || id == 57 { 3 } else { 2 };
            for k in 0..n {
                stat_value(r, w, t, e, &mut out, id + k, 0);
            }
            continue;
        }
        let bits = t.stats[&id].1.save_param_bits;
        let param = r.bits(bits);
        if bits > 0 {
            cov.hit("stat param");
            w.put(param, bits);
        }
        stat_value(r, w, t, e, &mut out, id, param);
    }
    w.put(511, 9);
    out.join(" ")
}

fn stat_value(r: &mut Rng, w: &mut Bits, t: &Tables, e: &mut Expect, out: &mut Vec<String>, id: u16, param: u64) {
    let raw = r.bits(t.width(id));
    w.put(raw, t.width(id));
    out.push(format!("{id}/{param}={}", raw as i64 - t.add(id)));
    e.stats.push(id);
}

/// One random client-form item body and what it was written with.
fn item(r: &mut Rng, t: &Tables, cov: &mut Coverage) -> (Vec<u8>, Expect) {
    let mut e = Expect::default();
    let mut flags = 0u32;
    for (bit, percent) in [(IDENTIFIED, 70), (SOCKETED, 20), (COMPACT, 25), (PERSONALIZED, 10), (RUNEWORD, 10)] {
        if r.chance(percent) {
            flags |= bit;
        }
    }
    if flags & COMPACT != 0 && r.chance(15) {
        flags |= EAR;
        flags &= !PERSONALIZED;
    }
    if flags & COMPACT == 0 && r.chance(5) {
        flags |= GAMBLE;
    }
    if r.chance(30) {
        flags |= (r.next() as u32) & !LAYOUT_FLAGS;
    }
    let mut w = Bits::default();
    w.put(u64::from(flags), 32);
    e.set("flags", format!("{flags:#x}"));
    // Mostly a classic or an expansion item; any other 10-bit value reads the same way.
    let format = if r.chance(80) { ITEM_FORMATS[r.below(2) as usize] } else { r.bits(10) };
    cov.hit(match format {
        2 => "format classic",
        101 => "format expansion",
        _ => "format other",
    });
    w.put(format, 10);
    e.set("format", format);
    let mode = r.below(8);
    w.put(mode, 3);
    e.set("mode", mode);
    if mode == 3 || mode == 5 {
        cov.hit("ground");
        let (x, y) = (r.bits(16), r.bits(16));
        w.put(x, 16);
        w.put(y, 16);
        e.set("loc", format!("ground {x},{y}"));
    } else {
        let (body, x, y, page) = (r.bits(4), r.bits(4), r.bits(4), r.bits(3));
        w.put(body, 4);
        w.put(x, 4);
        w.put(y, 4);
        w.put(page, 3);
        e.set("loc", format!("stored {body} {x},{y} page {page}"));
    }
    let (code, base) = t.bases[r.below(t.bases.len() as u64) as usize];
    let code_text = String::from_utf8_lossy(&code).into_owned();
    if flags & COMPACT != 0 {
        if flags & EAR != 0 {
            cov.hit("compact ear");
            let (class, level) = (r.bits(3), r.bits(7));
            w.put(class, 3);
            w.put(level, 7);
            let name = seven_bit_name(r, &mut w);
            e.set("ear", format!("{class} {level} {name}"));
        } else {
            cov.hit("compact");
            w.put(u64::from(u32::from_le_bytes(code)), 32);
            e.set("code", &code_text);
            if base.gold {
                cov.hit("compact gold");
                e.set("gold", gold_amount(r, &mut w));
            }
            if base.quest && base.quest_diff_check {
                cov.hit("compact quest difficulty");
                let raw = r.bits(t.width(356));
                w.put(raw, t.width(356));
                e.set("quest_difficulty", format!("{:?}", Some(raw as i64 - t.add(356))));
            }
        }
    } else {
        w.put(u64::from(u32::from_le_bytes(code)), 32);
        e.set("code", &code_text);
        if flags & GAMBLE != 0 {
            cov.hit("gamble preview");
        } else {
            complete_rest(r, &mut w, t, cov, &mut e, flags, base);
        }
    }
    let pad = ((8 - w.len % 8) % 8) as u32;
    w.put(r.bits(pad), pad);
    (w.data, e)
}

fn complete_rest(r: &mut Rng, w: &mut Bits, t: &Tables, cov: &mut Coverage, e: &mut Expect, flags: u32, base: BaseColumns) {
    let identified = flags & IDENTIFIED != 0;
    let (n_socketed, ilvl) = (r.bits(3), r.bits(7));
    w.put(n_socketed, 3);
    w.put(ilvl, 7);
    e.set("n_socketed", n_socketed);
    e.set("ilvl", ilvl);
    let quality = 1 + r.below(9);
    w.put(quality, 4);
    e.set("quality", quality);
    for (key, width) in [("gfx", 3), ("auto_affix", 11)] {
        let present = r.chance(30);
        w.put(u64::from(present), 1);
        let value = present.then(|| r.bits(width));
        if let Some(v) = value {
            w.put(v, width);
        }
        e.set(key, opt(value));
    }
    let quality_data = match quality {
        1 | 3 => format!("file {}", field(r, w, 3)),
        2 => {
            let mut charm = "-".to_string();
            if base.charm && identified {
                cov.hit("charm affix");
                let prefix = field(r, w, 1) != 0;
                let affix = field(r, w, 11);
                charm = format!("{} {affix}", if prefix { "prefix" } else { "suffix" });
            }
            let body = base.body_part.then(|| {
                cov.hit("body part");
                field(r, w, 10)
            });
            let scroll = base.scroll_or_book.then(|| {
                cov.hit("scroll or book");
                field(r, w, 5)
            });
            format!("normal charm {charm} body {} scroll {}", opt(body), opt(scroll))
        }
        4 => {
            let affixes = identified.then(|| (field(r, w, 11), field(r, w, 11)));
            format!("magic {affixes:?}")
        }
        5 | 7 => {
            let row = identified.then(|| {
                let row = if r.chance(10) { 4095 } else { r.bits(12) };
                w.put(row, 12);
                row
            });
            format!("row {}", opt(row))
        }
        6 | 8 => {
            let names = identified.then(|| (field(r, w, 8), field(r, w, 8)));
            let slots: Vec<String> = (0..6)
                .map(|_| {
                    let present = r.chance(50);
                    w.put(u64::from(present), 1);
                    let affix = present.then(|| r.bits(11));
                    if let Some(a) = affix {
                        w.put(a, 11);
                    }
                    opt(affix)
                })
                .collect();
            format!("rare {names:?} {}", slots.join(","))
        }
        _ => {
            let names = identified.then(|| (field(r, w, 8), field(r, w, 8)));
            format!("tempered {names:?}")
        }
    };
    e.set("quality_data", quality_data);
    let runeword = (flags & RUNEWORD != 0).then(|| {
        cov.hit("runeword");
        let id = r.bits(16);
        w.put(id, 16);
        id
    });
    e.set("runeword", opt(runeword));
    if flags & PERSONALIZED != 0 {
        cov.hit("personalized");
        e.set("personal_name", seven_bit_name(r, w));
    }
    let mut armor_class = None;
    if base.armor {
        cov.hit("armor class");
        let raw = r.bits(t.width(31));
        w.put(raw, t.width(31));
        armor_class = Some(raw as i64 - t.add(31));
    }
    e.set("armor_class", opt(armor_class));
    let mut durability = None;
    let mut gold = None;
    if base.armor || base.weapon {
        let add = t.add(73) as u64;
        let max = if r.chance(20) { add } else { r.bits(t.width(73)) };
        w.put(max, t.width(73));
        let mut current = None;
        if max != add {
            cov.hit("current durability");
            let raw = r.bits(t.width(72));
            w.put(raw, t.width(72));
            current = Some(raw as i64 - t.add(72));
        } else {
            cov.hit("indestructible");
        }
        durability = Some((max as i64 - t.add(73), current));
    } else if base.gold {
        cov.hit("gold");
        gold = Some(gold_amount(r, w));
    }
    e.set("durability", format!("{durability:?}"));
    e.set("gold", opt(gold));
    let quantity = base.stackable.then(|| {
        cov.hit("quantity");
        let q = r.bits(9);
        w.put(q, 9);
        q
    });
    e.set("quantity", opt(quantity));
    let sockets = (flags & SOCKETED != 0).then(|| {
        cov.hit("sockets");
        let s = r.bits(t.width(194));
        w.put(s, t.width(194));
        s
    });
    e.set("sockets", opt(sockets));
    if !identified {
        e.set("set_mask", "-");
        return;
    }
    if quality == 5 {
        let mask = if flags & RUNEWORD != 0 { 0 } else { r.bits(5) };
        if mask != 0 {
            cov.hit("set lists");
        }
        w.put(mask, 5);
        e.set("set_mask", mask);
        let list = stat_list(r, w, t, cov, e);
        e.set("stats base", list);
        for (bit, key) in ["stats set1", "stats set2", "stats set3", "stats set4", "stats set5"].into_iter().enumerate() {
            if mask & (1 << bit) != 0 {
                let list = stat_list(r, w, t, cov, e);
                e.set(key, list);
            }
        }
    } else {
        cov.hit("plain lists");
        e.set("set_mask", "-");
        let list = stat_list(r, w, t, cov, e);
        e.set("stats base", list);
    }
    if flags & RUNEWORD != 0 {
        let list = stat_list(r, w, t, cov, e);
        e.set("stats runeword", list);
    }
}

/// `width` random bits, written.
fn field(r: &mut Rng, w: &mut Bits, width: u32) -> u64 {
    let v = r.bits(width);
    w.put(v, width);
    v
}

/// The body inside a 0x9C (world) or 0x9D (owned) frame; None when the frame would exceed 252 bytes.
fn frame(r: &mut Rng, body: &[u8], cov: &mut Coverage) -> Option<Vec<u8>> {
    let owned = r.chance(50);
    let header = if owned { 13 } else { 8 };
    let len = header + body.len();
    if len > 252 {
        return None;
    }
    let mut f = vec![if owned { 0x9d } else { 0x9c }, r.below(23) as u8, len as u8, r.bits(8) as u8];
    f.extend_from_slice(&(r.next() as u32).to_le_bytes());
    if owned {
        cov.hit("0x9d");
        f.push(r.below(7) as u8);
        f.extend_from_slice(&(r.next() as u32).to_le_bytes());
    }
    f.extend_from_slice(body);
    Some(f)
}

/// 20,000 random frames and what each was written with.
fn frames(t: &Tables, cov: &mut Coverage) -> Vec<(Vec<u8>, Expect)> {
    let mut r = Rng(0x9c9d_2026_1210_0001);
    let mut out = Vec::new();
    while out.len() < 20_000 {
        let (body, e) = item(&mut r, t, cov);
        if let Some(f) = frame(&mut r, &body, cov) {
            out.push((f, e));
        }
    }
    out
}

/// The fields where a reading differs from the writer's, or why it is not complete.
fn differences(expected: &Fields, read: &Fields, complete: bool, who: &str) -> Vec<String> {
    let mut out: Vec<String> = expected
        .keys()
        .chain(read.keys())
        .filter(|k| expected.get(*k) != read.get(*k))
        .map(|k| format!("{who} {k}: written {:?} read {:?}", expected.get(k), read.get(k)))
        .collect();
    out.dedup();
    if !complete {
        out.push(format!("{who}: not read completely"));
    }
    out
}

/// Both readings of one frame against the writer's fields.
fn check(f: &[u8], e: &Expect, t: &Tables, defs: &StatDefs) -> Vec<String> {
    let (typed, typed_complete) = legacy(f, t, defs);
    let (layout, layout_complete) = generated(f, t);
    let mut out = differences(&e.fields, &typed, typed_complete, "typed");
    out.extend(differences(&e.fields, &layout, layout_complete, "layout"));
    out
}

fn hex(f: &[u8]) -> String {
    f.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn client_decoders_read_what_the_writer_wrote() {
    let t = Tables::new();
    let defs = parse_itemstatcost(&t.itemstatcost()).unwrap();
    let mut cov = Coverage::default();
    let frames = frames(&t, &mut cov);
    let mut failures = Vec::new();
    let mut failing = 0;
    for (f, e) in &frames {
        let mut diff = check(f, e, &t, &defs);
        let c = check_frame(f, &t, &defs);
        if !c.agrees() {
            diff.push(format!("check_frame: typed and layout disagree, or the body does not re-encode ({})", c.reencodes));
        }
        if !diff.is_empty() {
            failing += 1;
            if failures.len() < 10 {
                failures.push(format!("{}\n  {}", hex(f), diff.join("\n  ")));
            }
        }
    }
    assert!(failures.is_empty(), "{failing} of {} frames fail, first ones:\n{}", frames.len(), failures.join("\n"));
    for what in [
        "0x9d",
        "ground",
        "compact",
        "compact ear",
        "compact gold",
        "compact quest difficulty",
        "gamble preview",
        "charm affix",
        "body part",
        "scroll or book",
        "runeword",
        "personalized",
        "armor class",
        "current durability",
        "indestructible",
        "gold",
        "quantity",
        "sockets",
        "set lists",
        "plain lists",
        "damage lead",
        "stat param",
        "format classic",
        "format expansion",
        "format other",
    ] {
        assert!(cov.0.get(what).copied().unwrap_or(0) >= 20, "too few items with {what}: {:?}", cov.0);
    }
}

/// One stat width off by one bit makes the check fail for exactly the frames that carry the stat: a stat in the
/// lists (fireresist) and a field before them (armor class, also a list stat).
#[test]
fn a_one_bit_width_change_fails_exactly_the_items_with_that_stat() {
    let t = Tables::new();
    let frames = frames(&t, &mut Coverage::default());
    for (id, bits) in [(39u16, 9u32), (31, 12)] {
        let mutated = Tables::new().with_width(id, bits);
        let defs = parse_itemstatcost(&mutated.itemstatcost()).unwrap();
        let (mut carrying, mut wrong) = (0, Vec::new());
        for (f, e) in &frames {
            let carries = e.stats.contains(&id) || (id == 31 && e.fields.get("armor_class").is_some_and(|a| a != "-"));
            carrying += usize::from(carries);
            let fails = !check(f, e, &mutated, &defs).is_empty();
            if fails != carries && wrong.len() < 10 {
                wrong.push(format!("{} carries stat {id}: {carries}, fails: {fails}", hex(f)));
            }
        }
        assert!(carrying >= 100, "only {carrying} frames carry stat {id}");
        assert!(wrong.is_empty(), "stat {id} at {bits} bits:\n{}", wrong.join("\n"));
    }
}
