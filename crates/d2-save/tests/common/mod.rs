//! Synthetic tables, items and saves shared by the save tests, written bit by bit from the documented layout.

#![allow(dead_code)]

use std::path::PathBuf;

use d2_bits::Writer;
use d2_save::save_header::checksum;
use d2_tables::table::Table;
use d2_tables::txt_tables::TxtSaveTables;

// ---------------------------------------------------------------- tables

pub const ISC: &str = "Stat\tID\tSave Bits\tSave Add\tSave Param Bits\tCSvBits\tCSvParam\tValShift
strength\t0\t8\t32\t0\t10\t0\t0
energy\t1\t7\t32\t0\t10\t0\t0
dexterity\t2\t7\t32\t0\t10\t0\t0
vitality\t3\t7\t32\t0\t10\t0\t0
statpts\t4\t0\t0\t0\t10\t0\t0
newskills\t5\t0\t0\t0\t8\t0\t0
hitpoints\t6\t0\t0\t0\t21\t0\t8
maxhp\t7\t9\t32\t0\t21\t0\t8
mana\t8\t0\t0\t0\t21\t0\t8
maxmana\t9\t8\t32\t0\t21\t0\t8
stamina\t10\t0\t0\t0\t21\t0\t8
maxstamina\t11\t8\t32\t0\t21\t0\t8
level\t12\t0\t0\t0\t7\t0\t0
experience\t13\t0\t0\t0\t32\t0\t0
gold\t14\t0\t0\t0\t25\t0\t0
goldbank\t15\t0\t0\t0\t25\t0\t0
item_maxdamage_percent\t17\t9\t0\t0\t0\t0\t0
item_mindamage_percent\t18\t9\t0\t0\t0\t0\t0
armorclass\t31\t11\t10\t0\t0\t0\t0
durability\t72\t9\t0\t0\t0\t0\t0
maxdurability\t73\t8\t0\t0\t0\t0\t0
item_addclassskills\t83\t3\t0\t3\t0\t0\t0
item_numsockets\t194\t4\t0\t0\t0\t0\t0
questitemdifficulty\t356\t2\t0\t0\t0\t0\t0
";

pub const TYPES: &str = "ItemType\tCode\tEquiv1\tEquiv2
Armor\tarmo\t\t
Torso\ttors\tarmo\t
Weapon\tweap\t\t
Axe\taxe\tweap\t
Javelin\tjave\tweap\t
Misc\tmisc\t\t
Gold\tgold\tmisc\t
Potion\tpoti\tmisc\t
Rune\trune\tmisc\t
Charm\tchar\tmisc\t
Small Charm\tscha\tchar\t
Book\tbook\tmisc\t
Quest\tques\t\t
";

pub const WEAPONS: &str = "name\tcode\ttype\ttype2\tstackable
Hand Axe\thax\taxe\t\t0
Javelin\tjav\tjave\t\t1
";

pub const ARMOR: &str = "name\tcode\ttype\ttype2
Quilted Armor\tqui\ttors\t
";

pub const MISC: &str = "name\tcode\ttype\ttype2\tstackable\tquest\tquestdiffcheck\tAdvancedStashStackable
Gold\tgld\tgold\t\t0\t0\t0\t0
Minor Healing Potion\thp1\tpoti\t\t0\t0\t0\t0
El Rune\tr01\trune\t\t0\t0\t0\t1
Small Charm\tcm1\tscha\t\t0\t0\t0\t0
Tome of Town Portal\ttbk\tbook\t\t1\t0\t0\t0
Book of Skill\tass\tques\t\t0\t1\t1\t0
Ear\tear\tmisc\t\t0\t0\t0\t0
";

pub fn tables() -> TxtSaveTables {
    let t = |name: &str, text: &str| Table::parse(name, text.as_bytes());
    TxtSaveTables::from_tables(
        &t("itemstatcost.txt", ISC),
        &t("itemtypes.txt", TYPES),
        [&t("weapons.txt", WEAPONS), &t("armor.txt", ARMOR), &t("misc.txt", MISC)],
    )
}

// ---------------------------------------------------------------- items, bit by bit

pub fn code(s: &[u8; 4]) -> u64 {
    u64::from(u32::from_le_bytes(*s))
}

/// The bits of one item, written field by field in layout order.
pub struct Bits(pub Writer);

impl Bits {
    /// Flags, format 101 (high bit and 2), mode 0, stored at body 0, (x, y) on page 1.
    pub fn stored(flags: u32, x: u64, y: u64) -> Self {
        let mut w = Writer::default();
        w.bits(u64::from(flags), 32);
        w.bits(1, 1);
        w.bits(2, 2);
        w.bits(0, 3);
        w.bits(0, 4);
        w.bits(x, 4);
        w.bits(y, 4);
        w.bits(1, 3);
        Self(w)
    }
    pub fn b(mut self, v: u64, n: u32) -> Self {
        self.0.bits(v, n);
        self
    }
    pub fn code(mut self, c: &[u8; 4]) -> Self {
        self.0.item_code_huffman(code(c), "code").unwrap();
        self
    }
    pub fn name(mut self, s: &[u8], width: u32) -> Self {
        for &c in s.iter().chain([&0]) {
            self.0.bits(u64::from(c), width);
        }
        self
    }
    /// The four realm words behind the presence bit, or the bit alone.
    pub fn realm(self, words: Option<[u32; 4]>) -> Self {
        match words {
            None => self.b(0, 1),
            Some(w) => w.iter().fold(self.b(1, 1), |s, &x| s.b(u64::from(x), 32)),
        }
    }
    pub fn bytes(self) -> Vec<u8> {
        self.0.finish()
    }
}

pub const COMPACT: u32 = 0x20_0000;
pub const IDENTIFIED: u32 = 0x10;
pub const SOCKETED: u32 = 0x800;
pub const EAR: u32 = 0x1_0000;
pub const PERSONALIZED: u32 = 0x100_0000;
pub const CHRONICLE: u32 = 0x1000_0000;
pub const CHRONICLE_COMPACT: u32 = 0x2000_0000;


/// A complete item up to the realm bit: socket count, seed, level, quality, no graphics, no auto affix and the
/// quality fields written by `quality`.
pub fn complete(flags: u32, c: &[u8; 4], n_socketed: u64, quality: u64, quality_bits: impl FnOnce(Bits) -> Bits) -> Bits {
    let bits = Bits::stored(flags, 1, 2).code(c).b(n_socketed, 3).b(0xDEAD_BEEF, 32).b(85, 7).b(quality, 4).b(0, 1).b(0, 1);
    quality_bits(bits)
}

// ---------------------------------------------------------------- whole saves

pub struct Character {
    pub version: u32,
    pub class: u8,
    pub game_version: u8,
    pub status: u8,
    pub merc_seed: u32,
    pub name: &'static str,
}

/// The head: the header at its documented offsets, then quests, waypoints and NPC introductions.
pub fn head(c: &Character) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend([0x55, 0xAA, 0x55, 0xAA]);
    b.extend(c.version.to_le_bytes());
    b.extend([0; 8]);
    b.extend(1u32.to_le_bytes());
    if c.version < 104 {
        let mut name = [0u8; 16];
        if c.version <= 97 {
            name[..c.name.len()].copy_from_slice(c.name.as_bytes());
        }
        b.extend(name);
    }
    assert_eq!(b.len(), if c.version < 104 { 0x24 } else { 0x14 });
    b.extend([c.status, 0, 0, 0, c.class, 0x10, 30, 42]);
    b.extend([0x11u8; 12]);
    for _ in 0..16 {
        b.extend([0xFF, 0xFF, 0, 0]);
    }
    for _ in 0..4 {
        b.extend([0xFF, 0xFF, 0, 0]);
    }
    b.extend([0xFF; 32]);
    b.extend([0x80, 0, 0]);
    b.extend(0x1234_5678u32.to_le_bytes());
    b.extend(0u32.to_le_bytes());
    b.extend(c.merc_seed.to_le_bytes());
    b.extend([0; 8]);
    let preview_name = |b: &mut Vec<u8>, len: usize| {
        let mut name = vec![0u8; len];
        if c.version > 97 {
            name[..c.name.len()].copy_from_slice(c.name.as_bytes());
        }
        b.extend(name);
    };
    if c.version >= 104 {
        assert_eq!(b.len(), 0xAF);
        b.extend([0x22; 48]);
        b.extend([0x33; 24]);
        b.extend([7, c.game_version, 0, 0]);
        assert_eq!(b.len(), 0xFB);
        b.extend([0x44; 48]);
        preview_name(&mut b, 96);
        b.extend([0; 8]);
        assert_eq!(b.len(), 0x193);
    } else {
        assert_eq!(b.len(), 0xBF);
        b.extend([0x22; 16]);
        b.extend([7, c.game_version, 0, 0]);
        b.extend([0x33; 8]);
        assert_eq!(b.len(), 0xDB);
        b.extend([0x44; 48]);
        assert_eq!(b.len(), 0x10B);
        preview_name(&mut b, 60);
        b.extend([0; 8]);
        assert_eq!(b.len(), 0x14F);
    }
    b.extend(b"Woo!");
    b.extend(6u32.to_le_bytes());
    b.extend(298u16.to_le_bytes());
    b.extend([0x01; 288]);
    b.extend(b"WS");
    b.extend(1u32.to_le_bytes());
    b.extend(80u16.to_le_bytes());
    for _ in 0..3 {
        b.extend(0x0102u16.to_le_bytes());
        b.extend([0; 22]);
    }
    b.extend([0x01, 0x77]);
    b.extend(52u16.to_le_bytes());
    b.extend([0x05; 48]);
    b
}

/// A save: the head, strength 15 and level 42 in "gf", 30 skill ranks, the player items, an empty corpse list,
/// then for an expansion character "jf" (with the mercenary items when there is one) and "kf", and for a
/// Reign of the Warlock character of version 103 or later an empty demon section.
pub fn save(c: &Character, player_items: &[Vec<u8>], merc_items: &[Vec<u8>]) -> Vec<u8> {
    let mut b = head(c);
    let mut w = Writer::default();
    w.bytes(b"gf");
    w.bits(0, 9);
    w.bits(15, 10);
    w.bits(12, 9);
    w.bits(42, 7);
    w.bits(511, 9);
    b.extend(w.finish());
    b.extend(b"if");
    b.extend((0..30).collect::<Vec<u8>>());
    let list = |b: &mut Vec<u8>, items: &[Vec<u8>]| {
        b.extend(b"JM");
        b.extend((items.len() as u16).to_le_bytes());
        items.iter().for_each(|i| b.extend(i));
    };
    list(&mut b, player_items);
    b.extend(b"JM\0\0");
    let expansion = if c.version >= 104 { c.game_version >= 2 } else { c.status & 0x20 != 0 };
    if expansion {
        b.extend(b"jf");
        if c.merc_seed != 0 {
            list(&mut b, merc_items);
        }
        b.extend(b"kf\0");
        if c.version >= 103 && c.game_version == 3 {
            b.extend([1, 0, b'l', b'f', 0, 0]);
        }
    }
    seal(&mut b);
    b
}

/// Sets the size and checksum fields after a change.
pub fn seal(bytes: &mut [u8]) {
    let size = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&size.to_le_bytes());
    let sum = checksum(bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
}

pub fn potion(version: u32) -> Vec<u8> {
    let bits = Bits::stored(IDENTIFIED | COMPACT, 0, 0).code(b"hp1 ").realm(None);
    if version >= 102 { bits.b(0, 1).bytes() } else { bits.bytes() }
}

/// A socketed charm-free armor holding one rune.
pub fn armor_with_rune(version: u32) -> Vec<Vec<u8>> {
    let mut bits = complete(IDENTIFIED | SOCKETED, b"qui ", 1, 2, |b| b).realm(None).b(30, 11).b(20, 8).b(20, 9);
    if version >= 105 {
        bits = bits.b(0, 1);
    }
    bits = bits.b(1, 4).b(511, 9);
    if version >= 102 {
        bits = bits.b(0, 1);
    }
    let mut rune = Bits::stored(IDENTIFIED | COMPACT, 0, 0).code(b"r01 ").realm(None);
    if (100..=101).contains(&version) {
        rune = rune.b(1, 8);
    } else if version >= 102 {
        rune = rune.b(0, 1);
    }
    vec![bits.bytes(), rune.bytes()]
}

// ---------------------------------------------------------------- real saves

pub fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}
