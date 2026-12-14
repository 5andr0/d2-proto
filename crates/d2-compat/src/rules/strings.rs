//! The string files. Every file whose entries the host's tables or messages name is read; the
//! overlay that repeats other files' entries for one language is not.

use super::StringRules;

pub(super) const STRINGS: StringRules = StringRules {
    files: &[
        "bnet.json",
        "commands.json",
        "item-gems.json",
        "item-modifiers.json",
        "item-nameaffixes.json",
        "item-names.json",
        "item-runes.json",
        "keybinds.json",
        "levels.json",
        "mercenaries.json",
        "monsters.json",
        "npcs.json",
        "objects.json",
        "presence-states.json",
        "quests.json",
        "shrines.json",
        "skills.json",
        "ui-controller.json",
        "ui.json",
        "vo.json",
    ],
    language: "enUS",
};
