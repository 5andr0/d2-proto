// Independent cross-check of d2hero saves with the open-source dschu012/d2s parser (npm @dschu012/d2s).
//
//   node xcheck.cjs --d2hero PATH/d2hero.exe --game GAMEDIR --d2s PATH/node_modules/@dschu012/d2s SAVE.d2s...
//
// The d2s parser gets its constants from the same classic server archives (read through `d2hero cat`), so no game
// data is stored here. For every save it compares the header, attributes, skills, waypoints and every item
// (location, code, quality, unique/set/runeword ids, flags, sockets and the stat lists) with `d2hero dump`.
// Exit code 0 when every save matches, 1 otherwise.
"use strict";
const { execFileSync } = require("child_process");
const fs = require("fs");
const path = require("path");

const args = process.argv.slice(2);
const opt = (k) => {
  const i = args.indexOf("--" + k);
  if (i < 0) return undefined;
  const v = args[i + 1];
  args.splice(i, 2);
  return v;
};
const exe = opt("d2hero");
const game = opt("game");
const pkg = opt("d2s");
if (!exe || !game || !pkg || args.length === 0) {
  console.error("usage: node xcheck.cjs --d2hero EXE --game DIR --d2s PKGDIR SAVE.d2s...");
  process.exit(2);
}
const d2s = require(path.resolve(pkg));
// d2s's display enhancer replaces fields with derived values (for example the defense with the base maximum);
// switch it off so both tools are compared on the raw saved fields.
require(path.join(path.resolve(pkg), "lib", "d2", "attribute_enhancer.js")).enhanceAttributes = async () => {};

const cat = (p) => execFileSync(exe, ["cat", "--game", game, p], { maxBuffer: 64 << 20 });

// Classic .tbl string tables: header, index array, then hash nodes (used u8, index u16, hash u32, key offset u32,
// string offset u32, length u16). Public format documentation (for example the Phrozen Keep file guides).
function readTbl(buf) {
  const n = buf.readUInt16LE(2);
  const hashSize = buf.readUInt32LE(4);
  const nodes = 21 + 2 * n;
  const out = [];
  for (let i = 0; i < hashSize; i++) {
    const o = nodes + 17 * i;
    if (buf[o] === 0) continue;
    const ko = buf.readUInt32LE(o + 7);
    const so = buf.readUInt32LE(o + 11);
    const z = (at) => {
      let e = at;
      while (e < buf.length && buf[e] !== 0) e++;
      return buf.toString("latin1", at, e);
    };
    out.push([z(ko), z(so)]);
  }
  return out.map(([k, v]) => k.replace(/[\t\r\n]/g, " ") + "\t" + v.replace(/[\t\r\n]/g, " ")).join("\n");
}

const TXT = ["CharStats", "PlayerClass", "SkillDesc", "skills", "RareSuffix", "RarePrefix", "MagicPrefix", "MagicSuffix",
  "Properties", "ItemStatCost", "Runes", "SetItems", "UniqueItems", "ItemTypes", "Armor", "Weapons", "Misc", "Gems"];
const files = {};
for (const t of TXT) files[t + ".txt"] = cat(`data\\global\\excel\\${t}.txt`).toString("latin1");
for (const t of ["string", "expansionstring", "patchstring"]) files[t + ".txt"] = readTbl(cat(`data\\local\\lng\\eng\\${t}.tbl`));
files["strings.txt"] = ""; // the parser tests for this name before it reads string.txt and the others
const constants = d2s.readConstantData(files);
d2s.setConstantData(96, constants);

// dschu's location ids against d2hero's modes and pages.
const STORE = { 1: 1, 4: 4, 5: 5 };

// d2s merges a stat with its followers (ItemStatCost "np", e.g. min/max/length damage) into one entry and keeps
// skill parameters in front of the value; expand it to one "id=value" per stat like d2hero lists them.
function theirKeys(list) {
  const out = [];
  for (const a of list || []) {
    const np = (constants.magical_properties[a.id] || {}).np;
    if (np) a.values.forEach((v, i) => out.push(`${a.id + i}=${v}`));
    else if (a.id === 204) out.push(`${a.id}=${a.values[2]}/${a.values[3]}`);
    else out.push(`${a.id}=${a.values[a.values.length - 1]}`);
  }
  return out.sort().join(",");
}
// d2s stores every stat value in a 16-bit integer (ReadUInt16 over the stat's save bits), so the 22-bit by-time
// values (Encode 4) keep only their low 16 bits there; compare the same 16 bits for stats wider than 16 bits.
function oursKeys(list) {
  const wide = (id) => ((constants.magical_properties[id] || {}).sB || 0) > 16;
  return (list || [])
    .map((s) => (s.id === 204 ? `${s.id}=${s.value & 255}/${s.value >> 8}` : `${s.id}=${wide(s.id) ? s.value & 0xffff : s.value}`))
    .sort()
    .join(",");
}

function cmpItem(where, ours, theirs, diffs) {
  const d = (what, a, b) => {
    if (a !== b) diffs.push(`${where}: ${what} d2hero=${a} d2s=${b}`);
  };
  if (ours.ear) {
    // An ear has no stored code; d2s keeps its class, level and name in ear_attributes.
    const e = theirs.ear_attributes || {};
    d("ear", `${ours.ear.class}/${ours.ear.level}/${ours.ear.name}`, `${e.class}/${e.level}/${e.name}`);
  } else d("code", ours.code, theirs.type);
  d("mode", ours.mode, theirs.location_id);
  if (ours.mode === 1) d("body location", ours.body_loc, theirs.equipped_id);
  if (ours.mode === 0) d("storage page", STORE[ours.page], theirs.alt_position_id);
  d("x", ours.x, theirs.position_x);
  d("y", ours.y, theirs.position_y);
  d("compact", ours.compact ? 1 : 0, theirs.simple_item);
  d("ethereal", ours.ethereal ? 1 : 0, theirs.ethereal);
  d("identified", ours.identified ? 1 : 0, theirs.identified);
  d("socketed items", (ours.socketed || []).length, theirs.nr_of_items_in_sockets || 0);
  if (ours.compact) return;
  d("item level", ours.ilvl, theirs.level);
  d("quality", ours.quality, theirs.quality);
  if (ours.defense !== undefined) d("defense", ours.defense, theirs.defense_rating);
  if (ours.max_durability !== undefined) d("max durability", ours.max_durability, theirs.max_durability);
  if (ours.durability !== undefined) d("durability", ours.durability, theirs.current_durability);
  if (ours.quantity !== undefined) d("quantity", ours.quantity, theirs.quantity);
  if (ours.sockets !== undefined) d("sockets", ours.sockets, theirs.total_nr_of_sockets);
  // d2s reads the 16-bit runeword field as a 12-bit runes.txt id plus 4 padding bits; compare the same 12 bits.
  if (ours.runeword_id !== undefined) d("runeword id (low 12 bits)", ours.runeword_id & 0xfff, theirs.runeword_id);
  if (ours.unique_id !== undefined) d("unique id", ours.unique_id, theirs.unique_id);
  if (ours.set_id !== undefined) d("set id", ours.set_id, theirs.set_id);
  if (ours.prefix_id !== undefined) d("magic prefix", ours.prefix_id, theirs.magic_prefix);
  if (ours.suffix_id !== undefined) d("magic suffix", ours.suffix_id, theirs.magic_suffix);
  // Stat lists: d2hero lists [own, set tiers..., runeword]; d2s has magic_attributes, set_attributes[] and
  // runeword_attributes. Compare the multiset of stat ids and the final value of every stat.
  const lists = ours.stats || [];
  const own = lists[0] || [];
  d("magic stats", oursKeys(own), theirKeys(theirs.magic_attributes));
  const setLists = ours.set_mask !== undefined ? lists.slice(1, 1 + (lists.length - 1 - (ours.runeword ? 1 : 0))) : [];
  if (setLists.length || (theirs.set_attributes || []).length) {
    d("set stat list count", setLists.length, (theirs.set_attributes || []).length);
    setLists.forEach((l, i) => d(`set stats ${i}`, oursKeys(l), theirKeys((theirs.set_attributes || [])[i])));
  }
  if (ours.runeword) d("runeword stats", oursKeys(lists[lists.length - 1]), theirKeys(theirs.runeword_attributes));
  (ours.socketed || []).forEach((c, i) => cmpItem(`${where}/socket ${i}`, c, (theirs.socketed_items || [])[i] || {}, diffs));
}

(async () => {
  let bad = 0;
  for (const p of args) {
    const diffs = [];
    try {
      const buf = fs.readFileSync(p);
      const ours = JSON.parse(execFileSync(exe, ["dump", "--game", game, p], { maxBuffer: 64 << 20 }).toString());
      const c = await d2s.read(buf, constants);
      const h = c.header;
      const d = (what, a, b) => {
        if (a !== b) diffs.push(`${what}: d2hero=${a} d2s=${b}`);
      };
      d("name", ours.name, h.name);
      d("class", ours.class, h.class);
      d("level", ours.level, h.level);
      const st = Object.fromEntries(ours.stats.map((s) => [s.stat, s.value]));
      const a = c.attributes;
      d("strength", st.strength || 0, a.strength || 0);
      d("energy", st.energy || 0, a.energy || 0);
      d("dexterity", st.dexterity || 0, a.dexterity || 0);
      d("vitality", st.vitality || 0, a.vitality || 0);
      // d2s reports whole points; the save keeps 1/256 (a level gain of 1.5 life leaves halves).
      d("max life", Math.floor((st.maxhp || 0) / 256), a.max_hp || 0);
      d("max mana", Math.floor((st.maxmana || 0) / 256), a.max_mana || 0);
      d("experience", st.experience || 0, a.experience || 0);
      d("gold", st.gold || 0, a.gold || 0);
      d("stash gold", st.goldbank || 0, a.stashed_gold || 0);
      d("skill count", ours.skills.length, c.skills.length);
      ours.skills.forEach((s, i) => d(`skill ${i}`, typeof s === "object" ? s.rank : s, (c.skills[i] || {}).points));
      d("items", ours.items.length, c.items.length);
      ours.items.forEach((it, i) => cmpItem(`item ${i} ${it.code}`, it, c.items[i] || {}, diffs));
      const mi = ours.merc_items || [];
      d("merc items", mi.length, (c.merc_items || []).length);
      mi.forEach((it, i) => cmpItem(`merc item ${i} ${it.code}`, it, (c.merc_items || [])[i] || {}, diffs));
      // d2s's own writer: report whether it reproduces the file (informational).
      let rewrite = "n/a";
      try {
        const w = Buffer.from(await d2s.write(c, constants));
        let at = 0;
        const skip = (i) => i >= 12 && i < 16; // checksum
        while (at < w.length && at < buf.length && (w[at] === buf[at] || skip(at))) at++;
        rewrite = w.equals(buf) ? "identical" : `differs from byte ${at} (${w.length} vs ${buf.length} bytes)`;
      } catch (e) {
        rewrite = "write failed: " + e.message;
      }
      if (diffs.length) {
        bad++;
        console.log(`DIFF  ${p} (${diffs.length} differences; d2s rewrite ${rewrite})`);
        diffs.slice(0, 40).forEach((x) => console.log("      " + x));
      } else {
        console.log(`MATCH ${p}: ${ours.items.length} items, ${mi.length} merc items; d2s rewrite ${rewrite}`);
      }
    } catch (e) {
      bad++;
      console.log(`ERROR ${p}: ${e.stack || e}`);
    }
  }
  console.log(`${args.length - bad} of ${args.length} saves match d2s`);
  process.exit(bad ? 1 : 0);
})();
