//! The efficiency curves of power supplies (DEC-144, DEC-146, sensors.md §17): one generic curve per certification,
//! each a short table of (DC load as a fraction of the rated power, efficiency 0-1) points with its source. The
//! estimate interpolates between the points (`power::efficiency`). The curves are generic: they describe a unit of
//! that certification, not a model, and a real unit is usually a little above them.
//!
//! Sources:
//! - 80 PLUS Bronze to Titanium: the 230 V EU internal (non-redundant) requirement points of the 80 PLUS programme
//!   (CLEAResult), the minimum a certified unit reaches at 20 %, 50 % and 100 % of its rated power (and 10 % for
//!   Titanium). Written without network access from the published requirement table *(unverified: check against the
//!   programme's table)*. A real unit is usually a little above its tier's points, so an estimate from a tier curve
//!   is slightly high.
//! - Cybenetics ETA Bronze to Diamond (230 V EU): the ETA levels are defined by one average efficiency over the
//!   loads of the Cybenetics test, not by points. The 230 V bounds of the levels (hwbusters.com, "The story behind
//!   Cybenetics", ETA requirements: Bronze 84 to under 87 %, Silver 87 to under 89 %, Gold 89 to under 91 %, Platinum
//!   91 to under 93 %, Titanium 93 to under 95 %, Diamond 95 % and over) are the only sourced numbers. The points
//!   are derived, not published, in three steps:
//!   1. the shape is the 80 PLUS 230 V curve of the same name (Diamond: Titanium), with a 10 % point added for the
//!      levels that have none, 4 points of efficiency below the 20 % point as on the Titanium curve *(unverified:
//!      from memory, not from a published table)*;
//!   2. the mean of the four points (10 %, 20 %, 50 %, 100 % of the rated power, equal weights) is moved, by one
//!      offset added to every point, to the middle of the level's band (the band's lower bound plus 0.5 points for
//!      Diamond, which has no upper bound): 85.5, 88, 90, 92, 94 and 95.5 %;
//!   3. the points are kept to a quarter of a point.
//!
//!   The Cybenetics average is weighted over many load combinations, so the four-point mean is an approximation,
//!   and the points are generic (a unit of the level), *unverified*.

use crate::power::{Certification, Curve, EtaLevel, Tier};

/// 80 PLUS Bronze, 230 V EU internal.
pub const BRONZE: Curve = Curve {
    key: "80plus_bronze",
    name: "80 PLUS Bronze",
    source: "generic 80 PLUS Bronze curve (requirement points, 230 V EU internal)",
    points: &[(0.2, 0.85), (0.5, 0.88), (1.0, 0.85)],
};

/// 80 PLUS Silver, 230 V EU internal.
pub const SILVER: Curve = Curve {
    key: "80plus_silver",
    name: "80 PLUS Silver",
    source: "generic 80 PLUS Silver curve (requirement points, 230 V EU internal)",
    points: &[(0.2, 0.87), (0.5, 0.90), (1.0, 0.87)],
};

/// 80 PLUS Gold, 230 V EU internal.
pub const GOLD: Curve = Curve {
    key: "80plus_gold",
    name: "80 PLUS Gold",
    source: "generic 80 PLUS Gold curve (requirement points, 230 V EU internal)",
    points: &[(0.2, 0.90), (0.5, 0.92), (1.0, 0.89)],
};

/// 80 PLUS Platinum, 230 V EU internal.
pub const PLATINUM: Curve = Curve {
    key: "80plus_platinum",
    name: "80 PLUS Platinum",
    source: "generic 80 PLUS Platinum curve (requirement points, 230 V EU internal)",
    points: &[(0.2, 0.92), (0.5, 0.94), (1.0, 0.90)],
};

/// 80 PLUS Titanium, 230 V EU internal (the only tier with a 10 % point).
pub const TITANIUM: Curve = Curve {
    key: "80plus_titanium",
    name: "80 PLUS Titanium",
    source: "generic 80 PLUS Titanium curve (requirement points, 230 V EU internal)",
    points: &[(0.1, 0.90), (0.2, 0.94), (0.5, 0.96), (1.0, 0.94)],
};

/// Cybenetics ETA Bronze (average 84 to under 87 %, 230 V EU): the 80 PLUS Bronze shape at a mean of 85.5 %.
pub const ETA_BRONZE: Curve = Curve {
    key: "eta_bronze",
    name: "Cybenetics ETA Bronze",
    source: "generic Cybenetics ETA Bronze curve (230 V EU, derived from the level's average efficiency)",
    points: &[(0.1, 0.8175), (0.2, 0.8575), (0.5, 0.8875), (1.0, 0.8575)],
};

/// Cybenetics ETA Silver (average 87 to under 89 %, 230 V EU): the 80 PLUS Silver shape at a mean of 88 %.
pub const ETA_SILVER: Curve = Curve {
    key: "eta_silver",
    name: "Cybenetics ETA Silver",
    source: "generic Cybenetics ETA Silver curve (230 V EU, derived from the level's average efficiency)",
    points: &[(0.1, 0.8425), (0.2, 0.8825), (0.5, 0.9125), (1.0, 0.8825)],
};

/// Cybenetics ETA Gold (average 89 to under 91 %, 230 V EU): the 80 PLUS Gold shape at a mean of 90 %.
pub const ETA_GOLD: Curve = Curve {
    key: "eta_gold",
    name: "Cybenetics ETA Gold",
    source: "generic Cybenetics ETA Gold curve (230 V EU, derived from the level's average efficiency)",
    points: &[(0.1, 0.8675), (0.2, 0.9075), (0.5, 0.9275), (1.0, 0.8975)],
};

/// Cybenetics ETA Platinum (average 91 to under 93 %, 230 V EU): the 80 PLUS Platinum shape at a mean of 92 %.
pub const ETA_PLATINUM: Curve = Curve {
    key: "eta_platinum",
    name: "Cybenetics ETA Platinum",
    source: "generic Cybenetics ETA Platinum curve (230 V EU, derived from the level's average efficiency)",
    points: &[(0.1, 0.89), (0.2, 0.93), (0.5, 0.95), (1.0, 0.91)],
};

/// Cybenetics ETA Titanium (average 93 to under 95 %, 230 V EU): the 80 PLUS Titanium shape at a mean of 94 %.
pub const ETA_TITANIUM: Curve = Curve {
    key: "eta_titanium",
    name: "Cybenetics ETA Titanium",
    source: "generic Cybenetics ETA Titanium curve (230 V EU, derived from the level's average efficiency)",
    points: &[(0.1, 0.905), (0.2, 0.945), (0.5, 0.965), (1.0, 0.945)],
};

/// Cybenetics ETA Diamond (average 95 % and over, 230 V EU): the 80 PLUS Titanium shape at a mean of 95.5 %.
pub const ETA_DIAMOND: Curve = Curve {
    key: "eta_diamond",
    name: "Cybenetics ETA Diamond",
    source: "generic Cybenetics ETA Diamond curve (230 V EU, derived from the level's average efficiency)",
    points: &[(0.1, 0.92), (0.2, 0.96), (0.5, 0.98), (1.0, 0.96)],
};

/// The curve of an 80 PLUS tier.
pub fn tier_curve(tier: Tier) -> &'static Curve {
    match tier {
        Tier::Bronze => &BRONZE,
        Tier::Silver => &SILVER,
        Tier::Gold => &GOLD,
        Tier::Platinum => &PLATINUM,
        Tier::Titanium => &TITANIUM,
    }
}

/// The curve of a Cybenetics ETA level.
pub fn eta_curve(level: EtaLevel) -> &'static Curve {
    match level {
        EtaLevel::Bronze => &ETA_BRONZE,
        EtaLevel::Silver => &ETA_SILVER,
        EtaLevel::Gold => &ETA_GOLD,
        EtaLevel::Platinum => &ETA_PLATINUM,
        EtaLevel::Titanium => &ETA_TITANIUM,
        EtaLevel::Diamond => &ETA_DIAMOND,
    }
}

/// The generic curve of a certification.
pub fn certification_curve(certification: Certification) -> &'static Curve {
    match certification {
        Certification::Plus80(tier) => tier_curve(tier),
        Certification::Eta(level) => eta_curve(level),
    }
}
