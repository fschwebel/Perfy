//! The progress of the relabel after a classifier upgrade (RELABEL-PROGRESS, DEC-170; docs/design/analytics.md
//! §11.3): the codes of the self-cost series `self.relabel.pause`, shared by the collector that writes them and the
//! window that reads them.

/// Why the relabel does not progress (`self.relabel.pause`, a state series).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RelabelPause {
    /// It runs, or nothing is left.
    None = 0,
    /// A game ran in the last minute.
    Game = 1,
    /// A VR app ran in the last minute.
    Vr = 2,
    /// Memory, commit or the store's disk was saturated (a LIMITED second) in the last minute.
    Limited = 3,
    /// The PC runs on battery.
    Battery = 4,
    /// The store's disk is full.
    DiskFull = 5,
    /// Blocks are left but none can be planned now: they wait for newer data to be sealed, or for the next try
    /// after an error.
    Waiting = 6,
}

impl RelabelPause {
    pub const ALL: [RelabelPause; 7] = [
        RelabelPause::None,
        RelabelPause::Game,
        RelabelPause::Vr,
        RelabelPause::Limited,
        RelabelPause::Battery,
        RelabelPause::DiskFull,
        RelabelPause::Waiting,
    ];

    /// The stored code.
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// The pause of a stored value: `None` for anything but an exact code (NaN, infinities, negatives, fractions,
    /// unknown codes).
    pub fn from_value(v: f64) -> Option<RelabelPause> {
        RelabelPause::ALL
            .into_iter()
            .find(|p| f64::from(p.code()) == v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_reads_back_and_absurd_values_are_dropped() {
        let back: Vec<Option<RelabelPause>> = RelabelPause::ALL
            .iter()
            .map(|p| RelabelPause::from_value(f64::from(p.code())))
            .collect();
        assert_eq!(
            back,
            RelabelPause::ALL.map(Some).to_vec(),
            "every code reads back"
        );
        let absurd = [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            -1.0,
            0.5,
            7.0,
            1e300,
        ];
        assert_eq!(
            absurd.map(RelabelPause::from_value),
            [None; 7],
            "no pause for an absurd value"
        );
    }
}
