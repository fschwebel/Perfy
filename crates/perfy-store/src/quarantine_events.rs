//! What was moved to quarantine, told without the `quarantine` table (security review quarantine-readers-1, BC-3980).
//!
//! One damaged page of that table, which is empty in an ordinary store, failed every read of it: the daily label rollup
//! at every pass, and with it the raw retention, which waits for its mark, and each request of Timeline, Advice,
//! Compare and Explain, over ranges in which nothing was ever moved. The readers of [`crate::quarantine`] now go on
//! without the table when one of its pages is damaged (SQLITE_CORRUPT). An I/O error may be gone at the next read, and
//! what is told without the table can leave out more than was moved, so only the reads whose answer is not stored
//! take it the same way ([`does_not_read`]): the daily job, the relabel and the repair, which store theirs, fail and
//! read the table again in a later pass.
//!
//! Each move writes a `Quarantine` event in its transaction, with the time of the row. A range without such an event had
//! no row moved, and reads as with a sound table. Around an event, what is no longer stored counts as moved, so that
//! its seconds stay unknown and none is read as good: the ticks row of a group's block, else the chunk of a series. The
//! event names neither the group nor the series nor the origin, so more can count than was moved: a series that had
//! no sample in that block, or another series of a day that was compacted since.

use crate::quarantine::{
    QuarantinedBlock, QuarantinedBlocks, QuarantinedRaw, QuarantinedRawRead, REASON_CHARS,
};
use crate::rollup::day_start;
use crate::seal::{BLOCK_4H_US, BLOCK_DAY_US, block_span_us, block_start};
use crate::typed::integer_at;
use perfy_model::frame::GroupId;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use rusqlite::{Connection, ErrorCode, OptionalExtension};

/// True for an error that says that the table does not read, for a read whose answer is not stored: a damaged page, or
/// a sector the disk cannot read. An interrupt, a busy database and every other error are the caller's. A read whose
/// answer can be stored asks [`crate::stage_rows::is_damage`] instead.
pub(crate) fn does_not_read(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::SystemIoFailure)
    )
}

/// The reason of a block that counts as moved, for `why` the table does not read.
pub(crate) fn reason(why: &rusqlite::Error) -> String {
    format!(
        "or another row of that time was: the table of the rows moved to quarantine does not read, {why}"
    )
    .chars()
    .take(REASON_CHARS)
    .collect()
}

/// The times of the rows moved to quarantine, from their events, in order, each once. A raw or process row's time is the
/// start of its block (its first tick when the stored start was damaged), a stage row's the start of its samples.
pub(crate) struct MovedStarts {
    pub starts: Vec<Timestamp>,
    /// More than the `max` of the read lie in the range.
    pub more: bool,
}

impl MovedStarts {
    /// Those in `[from, to)`, at most `max`.
    pub(crate) fn read(
        conn: &Connection,
        from: Timestamp,
        to: Timestamp,
        max: usize,
    ) -> rusqlite::Result<MovedStarts> {
        let mut st = conn.prepare(
            "SELECT DISTINCT ts FROM event WHERE ts >= ?1 AND ts < ?2 AND kind = ?3 ORDER BY ts LIMIT ?4",
        )?;
        let limit = i64::try_from(max).unwrap_or(i64::MAX).saturating_add(1);
        let mut rows = st.query((
            from.micros(),
            to.micros(),
            crate::event::EventKind::Quarantine as i64,
            limit,
        ))?;
        let mut starts = Vec::new();
        while let Some(r) = rows.next()? {
            starts.extend(integer_at(r, 0)?.map(Timestamp::from_micros));
        }
        let more = starts.len() > max;
        starts.truncate(max);
        Ok(MovedStarts { starts, more })
    }

    /// The blocks of `group` that these times can stand for, in order. A time that starts a block of a shorter span is
    /// that of another group's row; one within a block is that of a stage row, or of a row of that block whose start was
    /// damaged.
    fn blocks(&self, conn: &Connection, group: GroupId) -> rusqlite::Result<Vec<Block>> {
        let period = conn
            .query_row(
                "SELECT period_us FROM sample_group WHERE id = ?1",
                [i64::from(group.0)],
                |r| integer_at(r, 0),
            )
            .optional()?
            .flatten();
        let span = period.map_or(BLOCK_4H_US, block_span_us);
        let mut starts: Vec<Timestamp> = self
            .starts
            .iter()
            .map(|t| (t, block_start(*t, span)))
            .filter(|(t, start)| *t == start || t.micros().rem_euclid(BLOCK_4H_US) != 0)
            .map(|(_, start)| start)
            .collect();
        starts.dedup();
        let mut out = Vec::with_capacity(starts.len());
        // The last day asked, and whether its blocks were merged.
        let mut merged = None;
        for start in starts {
            crate::interrupt::check()?;
            let midnight = day_start(start);
            let day_merged = match merged {
                Some((day, m)) if day == midnight => m,
                _ => span < BLOCK_DAY_US && holds_merged_blocks(conn, group, midnight, span)?,
            };
            merged = Some((midnight, day_merged));
            let one_span = Timestamp::from_micros(start.micros().saturating_add(span));
            if day_merged {
                out.push(Block {
                    start,
                    end: one_span,
                    ticks: false,
                });
                if start != midnight {
                    continue;
                }
            }
            // The end of a stored block; after a start that is no midnight, at most one span later, since the ticks row
            // after it may be the one that was moved.
            let end = crate::relabel::block_end(conn, group, start)?;
            out.push(Block {
                start,
                end: if start == midnight {
                    end
                } else {
                    end.min(one_span)
                },
                ticks: day_merged || ticks_stored(conn, group, start)?,
            });
        }
        Ok(out)
    }
}

/// A block of a group around the time of a move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Block {
    start: Timestamp,
    end: Timestamp,
    /// The group's ticks row of the block is stored, so that at most chunks of it were moved. Not told for a block that
    /// a compaction merged into its day since: it counts as gone.
    ticks: bool,
}

/// Whether the event of a move lies in `[from, to)`, whatever the origin of its row.
pub(crate) fn any(conn: &Connection, from: Timestamp, to: Timestamp) -> rusqlite::Result<bool> {
    Ok(!MovedStarts::read(conn, from, to, 1)?.starts.is_empty())
}

/// Whether the ticks row of `group` of the block at `start` is stored.
fn ticks_stored(conn: &Connection, group: GroupId, start: Timestamp) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM raw_ticks WHERE sample_group = ?1 AND block_start = ?2)",
        (i64::from(group.0), start.micros()),
        |r| r.get(0),
    )
}

/// Whether the ticks row of `group` at `midnight` holds a tick past the block of `span` that starts there: a compaction
/// merged the day's blocks into it. False for a row that is gone or does not decode.
fn holds_merged_blocks(
    conn: &Connection,
    group: GroupId,
    midnight: Timestamp,
    span: i64,
) -> rusqlite::Result<bool> {
    let last = conn
        .query_row(
            concat!(
                "SELECT ",
                crate::ticks::ticks_data!("data"),
                " FROM raw_ticks WHERE sample_group = ?1 AND block_start = ?2"
            ),
            (i64::from(group.0), midnight.micros()),
            |r| {
                Ok(crate::ticks::stored(r.get_ref(0)?)
                    .ok()
                    .and_then(|blob| crate::ticks::decode_ticks(blob).ok())
                    .and_then(|ticks| ticks.last().copied()))
            },
        )
        .optional()?
        .flatten();
    Ok(last.is_some_and(|t| t.micros() >= midnight.micros().saturating_add(span)))
}

/// The blocks of `series` of `group` around the moves' events in `[from, to)` whose ticks row, or whose chunk of the
/// series, is no longer stored: [`crate::quarantine::raw_blocks_of`] for `why` the table does not read.
pub(crate) fn blocks_of(
    conn: &Connection,
    (group, series): (GroupId, SeriesId),
    (from, to): (Timestamp, Timestamp),
    max: usize,
    why: &rusqlite::Error,
) -> rusqlite::Result<QuarantinedBlocks> {
    let moved = MovedStarts::read(conn, day_start(from), to, max)?;
    let mut out = QuarantinedBlocks {
        more: moved.more,
        ..QuarantinedBlocks::default()
    };
    for b in moved.blocks(conn, group)? {
        let whole = b.ticks
            && conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM raw_chunk WHERE series = ?1 AND block_start = ?2)",
                (i64::from(series.0), b.start.micros()),
                |r| r.get(0),
            )?;
        if whole || b.end <= from {
            continue;
        }
        if out.blocks.len() >= max {
            out.more = true;
            break;
        }
        out.blocks.push(QuarantinedBlock {
            ts: b.start,
            end: b.end,
            reason: reason(why),
            chunk: b.ticks,
        });
    }
    Ok(out)
}

/// For each block of `groups` around the moves' events in `[from, to)`: a ticks row when it is no longer stored, else
/// one chunk per series of the group that has none there: [`crate::quarantine::raw_rows_of_groups`] for `why` the table
/// does not read. At most `max` rows.
pub(crate) fn rows_of_groups(
    conn: &Connection,
    groups: &[GroupId],
    (from, to): (Timestamp, Timestamp),
    max: usize,
    why: &rusqlite::Error,
) -> rusqlite::Result<QuarantinedRawRead> {
    let moved = MovedStarts::read(conn, day_start(from), to, max)?;
    let mut blocks = Vec::new();
    for group in groups {
        blocks.extend(moved.blocks(conn, *group)?.into_iter().map(|b| (b, *group)));
    }
    blocks.sort_unstable();
    let mut out = QuarantinedRawRead {
        more: moved.more,
        unread: Some(why.to_string()),
        ..QuarantinedRawRead::default()
    };
    let mut without_chunk = conn.prepare(
        "SELECT s.id FROM series s WHERE s.sample_group = ?1 \
         AND NOT EXISTS (SELECT 1 FROM raw_chunk c WHERE c.series = s.id AND c.block_start = ?2)",
    )?;
    for (b, group) in blocks {
        crate::interrupt::check()?;
        if b.end <= from {
            continue;
        }
        let row = |series| QuarantinedRaw {
            group,
            series,
            block: QuarantinedBlock {
                ts: b.start,
                end: b.end,
                reason: reason(why),
                chunk: b.ticks,
            },
        };
        if b.ticks {
            let mut rows = without_chunk.query((i64::from(group.0), b.start.micros()))?;
            while out.rows.len() <= max
                && let Some(r) = rows.next()?
            {
                let series = integer_at(r, 0)?.and_then(|s| u32::try_from(s).ok());
                out.rows.extend(series.map(|s| row(Some(SeriesId(s)))));
            }
        } else {
            out.rows.push(row(None));
        }
        if out.rows.len() > max {
            out.rows.truncate(max);
            out.more = true;
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "quarantine_events_tests.rs"]
mod tests;
