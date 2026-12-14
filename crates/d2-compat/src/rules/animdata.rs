//! Animation timing a client takes from its own animation data. The server times attacks and
//! skills by the same records, so they keep the speed a stock client uses.

use super::Animation;

pub(super) const ANIMATIONS: &[Animation] = &[
    // The assassin's second claw attack and fourth skill animation, one and two handed.
    Animation {
        name: "AIA2HT1",
        speed: 208,
    },
    Animation {
        name: "AIA2HT2",
        speed: 208,
    },
    Animation {
        name: "AIS4HT1",
        speed: 208,
    },
    Animation {
        name: "AIS4HT2",
        speed: 208,
    },
];
