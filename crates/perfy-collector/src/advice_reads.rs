//! Item 504 (ADVICE-READS, F4 of `docs/design/review-notes/performance-hunt-2026-12-20.md`): the readers of the Advice
//! evaluation that read their series in many short ranges keep the decoded sealed blocks of each series' last read
//! for the next one (`perfy_store::kept_blocks::DecodedBlocks`, item 260):
//!
//! - the readers of one-hour slices of the game and AI sessions (the game VRAM, the AI placement, the X3D placement,
//!   the Windows game list) and the VRAM history read per session: they go back in time slice by slice, so a 4 h
//!   block, or a day once compacted, is decoded once for its slices instead of once per slice;
//! - the cross scan, which reads the label series, clocks and temperature limits of its blocks: the blocks of the
//!   same day that it reads one after the other are decoded once. It goes through its blocks in the rank of their
//!   hours, not in time order, so a day it comes back to after another day is decoded again, as before. Keeping
//!   more than each series' last read was measured on the 14-day measure store (`docs/dev/overhead.md` section 8.7):
//!   keeping every block that fits in the bound made more decodes (ticks and chunk blobs) than the last read once
//!   the bound was full (240 against 132), and keeping all of them (25 MiB) the same 132.
//!
//! The result is that of plain reads: the store uses a kept block only for the same stored bytes
//! (`StoreView::read_series_kept`, property-tested in perfy-store
//! `reader::tests::kept_reads_equal_reads_as_the_rows_change`; differential tests against plain reads in
//! `advice_reads_tests`).
//!
//! Bound: a reader keeps at most [`KEPT_BYTES`] of decoded blocks, in a value it owns for its own reads and drops when
//! it ends. The readers of an evaluation run one after the other, so an evaluation holds at most [`KEPT_BYTES`] of
//! them at a time (test `advice_reads_tests::each_reader_keeps_at_most_its_bound_of_decoded_blocks`); nothing is kept
//! from one evaluation to the next.

use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_store::kept_blocks::DecodedBlocks;
use perfy_store::reader::RawRead;
use perfy_store::view::{StoreView, ViewError};

/// Bytes of decoded blocks one reader keeps at most [P]: each series keeps the blocks of its last read, one or two
/// (a range across a block's end), and a compacted day of a 1 Hz series takes about 0.1 to 0.3 MB (its blob and its
/// samples packed at one or two bytes each), the day's ticks of its group 0.7 MB (8 bytes each). The cross scan's 6
/// label series (that store has no all-core CPU labels; at most 8) and 3 clock series kept 3.5 MiB at most on the
/// 14-day measure store; a block past the bound is decoded at each read, as before.
pub(crate) const KEPT_BYTES: usize = 16 << 20;

/// How a reader reads its series: plainly, or keeping the decoded blocks of each series' last read for its next read
/// (see the module documentation).
pub(crate) struct SeriesReads {
    kept: Option<DecodedBlocks>,
    /// The reference of the tests: the cross scan reads every label series of the catalogue, as before item 504.
    #[cfg(test)]
    every_label: bool,
}

impl SeriesReads {
    fn with(kept: Option<DecodedBlocks>) -> SeriesReads {
        SeriesReads {
            kept,
            #[cfg(test)]
            every_label: false,
        }
    }

    /// Plain reads: each decodes the blocks it reads.
    pub(crate) fn plain() -> SeriesReads {
        SeriesReads::with(None)
    }

    /// Reads that keep the decoded blocks of each series' last read, at most [`KEPT_BYTES`].
    pub(crate) fn last_read() -> SeriesReads {
        SeriesReads::with(Some(DecodedBlocks::new(KEPT_BYTES)))
    }

    /// The readers as before item 504, the reference of the differential tests: plain reads, and the cross scan
    /// reads every label series.
    #[cfg(test)]
    pub(crate) fn reference() -> SeriesReads {
        SeriesReads {
            kept: None,
            every_label: true,
        }
    }

    /// Reads through `kept`, whatever its budget (the tests of the bound).
    #[cfg(test)]
    pub(crate) fn keeping(kept: DecodedBlocks) -> SeriesReads {
        SeriesReads::with(Some(kept))
    }

    /// [`SeriesReads::reference`] counting its decodes: through decoded blocks with no room, which keep nothing, so
    /// that each read decodes its blocks as a plain read does (the measurements).
    #[cfg(test)]
    pub(crate) fn counted_reference() -> SeriesReads {
        SeriesReads {
            kept: Some(DecodedBlocks::new(0)),
            every_label: true,
        }
    }

    /// The samples of `id` over `[from, to)`, as `StoreView::read_series` gives them.
    pub(crate) fn read(
        &mut self,
        view: &StoreView,
        id: SeriesId,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<RawRead, ViewError> {
        match &mut self.kept {
            Some(kept) => view.read_series_kept(id, from, to, kept),
            None => view.read_series(id, from, to),
        }
    }

    /// Whether the cross scan reads every label series of the catalogue (the tests' reference) rather than those it
    /// uses.
    pub(crate) fn every_label(&self) -> bool {
        #[cfg(test)]
        {
            self.every_label
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    /// The ticks and chunk blobs these reads decoded while keeping blocks (0 for plain reads).
    #[cfg(test)]
    pub(crate) fn decodes(&self) -> u64 {
        self.kept.as_ref().map_or(0, DecodedBlocks::decodes)
    }

    /// The most bytes of decoded blocks these reads kept at any time.
    #[cfg(test)]
    pub(crate) fn peak_bytes(&self) -> usize {
        self.kept.as_ref().map_or(0, DecodedBlocks::peak_bytes)
    }
}
