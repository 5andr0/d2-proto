// Cross-check: d2hero dumps (generated layouts) against @dschu012/d2s 2.0.36 on the same saves.
// usage: npm install (in this directory), then node d2s-xcheck.cjs PKG_DIR SAVES_DIR DUMPS_DIR
// PKG_DIR holds node_modules; DUMPS_DIR holds `d2hero dump` output named after each save (NAME.json for NAME.d2s).
const fs = require("fs");
const path = require("path");
const [pkg, savesDir, dumpsDir] = process.argv.slice(2);
const d2s = require(path.join(pkg, "node_modules/@dschu012/d2s"));
// The package's bundled version-96 constants (built from the classic txt files).
d2s.setConstantData(96, require(path.join(pkg, "node_modules/@dschu012/d2s/lib/data/versions/96_constant_data")).constants);

const ATTR = ["strength", "energy", "dexterity", "vitality", "unused_stats", "unused_skill_points", "current_hp",
  "max_hp", "current_mana", "max_mana", "current_stamina", "max_stamina", "level", "experience", "gold", "stashed_gold"];
const FOLLOWERS = new Set([18, 49, 51, 53, 55, 56, 58, 59]);

function heroStats(list) {
  const out = [];
  for (const s of list || []) {
    if (FOLLOWERS.has(s.id)) { out.push(s.value); continue; }
    out.push("#" + s.id);
    const p = s.param ?? 0;
    // d2s splits the packed parameters the way the stat descriptions read them.
    if (s.id === 188) out.push(p & 7, p >> 3, s.value);
    else if (s.id >= 195 && s.id <= 203) out.push(p & 63, p >> 6, s.value);
    else if (s.id >= 204 && s.id <= 213) out.push(p & 63, p >> 6, s.value & 255, s.value >> 8);
    else if (s.param !== undefined) out.push(p, s.value);
    else out.push(s.value);
  }
  return out.join(" ");
}

function d2sStats(list) {
  const out = [];
  for (const a of list || []) {
    out.push("#" + a.id);
    for (const v of a.values || []) out.push(v);
  }
  return out.join(" ");
}

function heroItem(it) {
  return {
    code: it.code,
    ilvl: it.ilvl ?? null,
    quality: it.quality ?? null,
    defense: it.defense ?? null,
    max_durability: it.max_durability ?? null,
    durability: it.durability ?? null,
    sockets: it.sockets ?? null,
    quantity: it.quantity ?? null,
    unique_id: it.unique_id ?? null,
    runeword_id: it.runeword_id === undefined ? null : it.runeword_id & 0xfff, // d2s keeps the low 12 bits
    socketed: (it.socketed || []).map((c) => c.code).join(","),
    stats: heroStats((it.stats || [])[0]),
    extra_stats: (it.stats || []).slice(1).map(heroStats).join(" | "),
  };
}

function d2sItem(it) {
  const complete = !it.simple_item;
  const armor = it.defense_rating !== undefined && it.defense_rating !== null && it.defense_rating !== 0;
  return {
    code: (it.type || "").trim(),
    ilvl: complete ? it.level : null,
    quality: complete ? it.quality : null,
    defense: complete && armor ? it.defense_rating : null,
    max_durability: complete && it.max_durability !== undefined && it.max_durability !== null && ((it.categories || []).includes("Weapon") || (it.categories || []).includes("Armor") || it.max_durability !== 0) ? it.max_durability : null,
    durability: complete && it.max_durability ? it.current_durability : null,
    sockets: complete && it.socketed ? it.total_nr_of_sockets : null,
    quantity: complete && it.quantity ? it.quantity : null,
    unique_id: complete && it.quality === 7 ? it.unique_id : null,
    runeword_id: complete && it.given_runeword ? it.runeword_id : null,
    socketed: (it.socketed_items || []).map((c) => (c.type || "").trim()).join(","),
    stats: complete ? d2sStats(it.magic_attributes) : "",
    extra_stats: complete ? [...(it.set_attributes || []).map(d2sStats), ...(it.given_runeword ? [d2sStats(it.runeword_attributes)] : [])].join(" | ") : "",
  };
}

(async () => {
  const fields = {};
  let saves = 0, cleanSaves = 0, items = 0, cleanItems = 0, failed = 0;
  const shown = [];
  for (const f of fs.readdirSync(savesDir).filter((f) => f.endsWith(".d2s")).sort()) {
    const hero = JSON.parse(fs.readFileSync(path.join(dumpsDir, f.replace(/\.d2s$/, ".json")), "utf8"));
    let save;
    try {
      save = await d2s.read(fs.readFileSync(path.join(savesDir, f)));
    } catch (e) {
      failed++;
      console.log(`D2S-ERROR ${f}: ${e.message || e}`);
      continue;
    }
    saves++;
    let clean = true;
    const diff = (where, k, a, b) => {
      clean = false;
      fields[k] = (fields[k] || 0) + 1;
      if (shown.length < 60) shown.push(`DIFF ${f} ${where} ${k}: d2hero ${JSON.stringify(a)} d2s ${JSON.stringify(b)}`);
    };
    if (hero.name !== save.header.name) diff("header", "name", hero.name, save.header.name);
    if (hero.level !== save.header.level) diff("header", "level", hero.level, save.header.level);
    for (const s of hero.stats) {
      const name = ATTR[s.id];
      if (!name) continue;
      const v = s.id >= 6 && s.id <= 11 ? s.value / 256 : s.value;
      const w = save.attributes[name];
      if (Math.abs(v - w) > 1e-9 && Math.floor(v) !== w) diff("attributes", name, v, w);
    }
    for (const [label, mine, theirs] of [["items", hero.items, save.items], ["merc", hero.merc_items || [], save.merc_items || []]]) {
      if (mine.length !== theirs.length) diff(label, "count", mine.length, theirs.length);
      for (let i = 0; i < Math.min(mine.length, theirs.length); i++) {
        items++;
        const a = heroItem(mine[i]), b = d2sItem(theirs[i]);
        let same = true;
        for (const k of Object.keys(a)) {
          if (JSON.stringify(a[k]) !== JSON.stringify(b[k])) { same = false; diff(`${label}[${i}] ${a.code}`, k, a[k], b[k]); }
        }
        if (same) cleanItems++;
      }
    }
    if (clean) cleanSaves++;
  }
  for (const line of shown) console.log(line);
  console.log(`${cleanSaves} of ${saves} saves agree (${failed} d2s read errors); ${cleanItems} of ${items} root items agree`);
  for (const [k, n] of Object.entries(fields).sort()) console.log(`  field ${k}: ${n}`);
})();
