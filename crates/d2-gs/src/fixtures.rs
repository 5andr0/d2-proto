//! The recorded D2GS frame fixtures of `tests/fixtures/`, for the tests of consumers (feature `fixtures`).
//! Lines are `s2c <hex>` or `c2s <hex>` frames and `#` comments; see `tests/d2gs_live_frames.rs` for the reader.

pub const D2GS_LIVE: &str = include_str!("../tests/fixtures/d2gs_live.txt");
pub const D2GS_LIVE_PLAYER_STATS: &str = include_str!("../tests/fixtures/d2gs_live_player_stats.txt");
pub const D2GS_LIVE_QUESTS: &str = include_str!("../tests/fixtures/d2gs_live_quests.txt");
pub const D2GS_LIVE_WAYPOINTS: &str = include_str!("../tests/fixtures/d2gs_live_waypoints.txt");
