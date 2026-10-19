//! Sample groups of the collector: one group per cadence period (docs/design/sensors.md section 14).
//!
//! Every provider sampling at the same period shares one group, and so one timestamp column in the store,
//! whatever lane it runs on. Group ids are stored, so this table is append-only: never renumber, rename or
//! reuse an entry. Ids 1 (1 s) and 2 (30 s) match the FAST and SLOW groups of the replay scenarios.

use perfy_model::frame::{GroupId, SampleGroup};
use perfy_model::time::TickGrid;

/// One supported cadence: group id, stored group name, period in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupSpec {
    pub id: GroupId,
    pub name: &'static str,
    pub period_us: i64,
}

const S: i64 = 1_000_000;

/// The group table. Append-only.
pub const GROUPS: [GroupSpec; 9] = [
    spec(1, "1s", S),
    spec(2, "30s", 30 * S),
    spec(3, "10s", 10 * S),
    spec(4, "1min", 60 * S),
    spec(5, "5min", 300 * S),
    spec(6, "10min", 600 * S),
    spec(7, "1h", 3_600 * S),
    spec(8, "2s", 2 * S),
    spec(9, "5s", 5 * S),
];

/// The group of the online classifier's per-second labels (analytics.md §11.1): derived data with its own
/// timestamp column, written after the 1 s frame of the same tick, so it cannot share group 1. Not a provider
/// cadence, so it is not in [`GROUPS`] (whose periods are unique); its id and name are reserved there.
pub const LABEL_GROUP: GroupSpec = spec(10, "labels", S);

const fn spec(id: u16, name: &'static str, period_us: i64) -> GroupSpec {
    GroupSpec {
        id: GroupId(id),
        name,
        period_us,
    }
}

/// The group of a cadence period, or `None` if the period is not in the table.
pub fn group_for_period(period_us: i64) -> Option<GroupSpec> {
    GROUPS.iter().copied().find(|g| g.period_us == period_us)
}

impl GroupSpec {
    pub fn sample_group(self) -> SampleGroup {
        SampleGroup {
            id: self.id,
            // Every period in the table is positive.
            grid: TickGrid::new(self.period_us).unwrap_or_else(|| unreachable!()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_table_is_append_only() {
        let table: String = GROUPS
            .iter()
            .map(|g| format!("{} {} {}\n", g.id.0, g.name, g.period_us))
            .collect();
        let golden =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/groups.txt");
        perfy_testkit::golden::assert_text(&golden, &table);
    }

    #[test]
    fn ids_names_and_periods_are_unique_and_whole_seconds() {
        for (i, a) in GROUPS.iter().enumerate() {
            assert!(a.period_us > 0 && a.period_us % S == 0, "{a:?}");
            for b in &GROUPS[i + 1..] {
                assert!(
                    a.id != b.id && a.name != b.name && a.period_us != b.period_us,
                    "{a:?} {b:?}"
                );
            }
        }
    }

    #[test]
    fn the_label_group_takes_an_id_and_a_name_of_its_own() {
        assert!(
            GROUPS
                .iter()
                .all(|g| g.id != LABEL_GROUP.id && g.name != LABEL_GROUP.name)
        );
        assert_eq!(LABEL_GROUP.period_us, S);
        assert_eq!(group_for_period(S).map(|g| g.id), Some(GroupId(1)));
    }

    #[test]
    fn periods_map_to_their_group_and_others_to_none() {
        assert_eq!(group_for_period(S).map(|g| g.id), Some(GroupId(1)));
        assert_eq!(group_for_period(30 * S).map(|g| g.id), Some(GroupId(2)));
        assert_eq!(group_for_period(1_500_000), None);
        assert_eq!(group_for_period(0), None);
        assert_eq!(group_for_period(-S), None);
    }
}
