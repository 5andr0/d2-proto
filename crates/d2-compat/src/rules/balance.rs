//! The `balance_114` profile: the values a stock client has in the rows it shares with the
//! later build. Each table names its rows by key and its columns by name, like every other
//! rule, so a changed row is refused rather than reverted half way.
//!
//! A level preset's `Expansion` column is not listed: [`super::LayoutRules::expansion_presets`]
//! derives it.

use super::BalanceRules;

mod assets;
mod display;
mod gameplay;
mod missing_strings;

pub(super) const BALANCE: BalanceRules = BalanceRules {
    gameplay: gameplay::GAMEPLAY,
    display: display::DISPLAY,
    assets: assets::ASSETS,
    missing_strings: missing_strings::MISSING_STRINGS,
    animations: &[],
};
