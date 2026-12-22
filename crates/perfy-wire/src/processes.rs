//! The process rows of the latest tick on the UI pipe (protocol 3, UIR-39; docs/design/ipc.md §6.4): the request
//! `Processes` and its reply, an optional [`ProcessSnapshot`] that carries the [`ProcessTick`] of
//! `perfy_model::process` (the top-N union and the "other" bucket) with the group, the tick and the interval the
//! rows' deltas cover.
//!
//! Every count and value is checked: at most [`MAX_ROWS`] rows, each (PID, CreateTime) once, a foreground that
//! names one of the rows, image names of at most [`MAX_IMAGE`] bytes, CPU-time deltas not negative, fractions
//! finite and not negative, an interval of 1 µs to 1 h. A row's `session` is never sent (it serves the collector's
//! frame-target check only): the decoder sets it to `None`, and the encoder ignores it. Image names are external
//! text (any Unicode): clients escape them before display (`perfy_model::sanitize`).

use crate::codec::{
    DecodeError, EncodeError, Reader, Wire, Writer, decode_list, decode_text, encode_list,
    encode_text,
};
use perfy_model::frame::GroupId;
use perfy_model::process::{GpuUse, MAX_ROWS, OtherBucket, ProcessRow, ProcessTick};
use perfy_model::time::Timestamp;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Longest image name in bytes (`MAX_PATH`).
pub const MAX_IMAGE: usize = 260;
/// Longest interval the deltas of a snapshot may cover: one hour.
pub const MAX_INTERVAL_US: u64 = 3_600_000_000;

fn fraction_ok(v: f64) -> bool {
    v.is_finite() && v >= 0.0
}

fn check_fraction_encode(v: f64, what: &'static str) -> Result<(), EncodeError> {
    if fraction_ok(v) {
        Ok(())
    } else {
        Err(EncodeError::Invalid(what))
    }
}

fn check_fraction_decode(v: f64, what: &'static str) -> Result<f64, DecodeError> {
    if fraction_ok(v) {
        Ok(v)
    } else {
        Err(DecodeError::Invalid(what))
    }
}

impl Wire for GpuUse {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        for v in [self.util_3d, self.util_compute, self.util_video_codec] {
            check_fraction_encode(v, "negative GPU engine use")?;
            v.encode(w)?;
        }
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let what = "negative GPU engine use";
        Ok(GpuUse {
            util_3d: check_fraction_decode(f64::decode(r)?, what)?,
            util_compute: check_fraction_decode(f64::decode(r)?, what)?,
            util_video_codec: check_fraction_decode(f64::decode(r)?, what)?,
        })
    }
}

impl Wire for OtherBucket {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if self.cpu_time < 0 {
            return Err(EncodeError::Invalid("negative CPU time"));
        }
        self.processes.encode(w)?;
        self.cpu_time.encode(w)?;
        self.private_bytes.encode(w)?;
        self.io_bytes.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let bucket = OtherBucket {
            processes: u32::decode(r)?,
            cpu_time: i64::decode(r)?,
            private_bytes: u64::decode(r)?,
            io_bytes: u64::decode(r)?,
        };
        if bucket.cpu_time < 0 {
            return Err(DecodeError::Invalid("negative CPU time"));
        }
        Ok(bucket)
    }
}

/// Wire layout of a row: `pid`, `create_time`, `parent_pid`, `image` (text ≤ 260 B), `cpu_time` (option, ≥ 0),
/// `working_set`, `private_bytes`, `io_read_bytes`, `io_write_bytes` (options), `threads`, `max_thread_busy`
/// (option, finite ≥ 0), `busiest_thread_id` (option), `saturated_threads`, `in_run`, `gpu` (option). No session.
impl Wire for ProcessRow {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if self.cpu_time.is_some_and(|c| c < 0) {
            return Err(EncodeError::Invalid("negative CPU time"));
        }
        if let Some(b) = self.max_thread_busy {
            check_fraction_encode(b, "negative thread busy fraction")?;
        }
        self.pid.encode(w)?;
        self.create_time.encode(w)?;
        self.parent_pid.encode(w)?;
        encode_text(w, &self.image, "image name", MAX_IMAGE)?;
        self.cpu_time.encode(w)?;
        self.working_set.encode(w)?;
        self.private_bytes.encode(w)?;
        self.io_read_bytes.encode(w)?;
        self.io_write_bytes.encode(w)?;
        self.threads.encode(w)?;
        self.max_thread_busy.encode(w)?;
        self.busiest_thread_id.encode(w)?;
        self.saturated_threads.encode(w)?;
        self.in_run.encode(w)?;
        self.gpu.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let pid = u64::decode(r)?;
        let create_time = i64::decode(r)?;
        let parent_pid = u64::decode(r)?;
        let image: Arc<str> = Arc::from(decode_text(r, "image name", MAX_IMAGE)?);
        let cpu_time = Option::<i64>::decode(r)?;
        if cpu_time.is_some_and(|c| c < 0) {
            return Err(DecodeError::Invalid("negative CPU time"));
        }
        let working_set = u64::decode(r)?;
        let private_bytes = u64::decode(r)?;
        let io_read_bytes = Option::<u64>::decode(r)?;
        let io_write_bytes = Option::<u64>::decode(r)?;
        let threads = u32::decode(r)?;
        let max_thread_busy = match Option::<f64>::decode(r)? {
            Some(b) => Some(check_fraction_decode(b, "negative thread busy fraction")?),
            None => None,
        };
        Ok(ProcessRow {
            pid,
            create_time,
            parent_pid,
            image,
            cpu_time,
            working_set,
            private_bytes,
            io_read_bytes,
            io_write_bytes,
            threads,
            max_thread_busy,
            busiest_thread_id: Option::<u64>::decode(r)?,
            saturated_threads: u32::decode(r)?,
            session: None,
            in_run: bool::decode(r)?,
            run_render: false,
            gpu: Option::<GpuUse>::decode(r)?,
        })
    }
}

/// The rows' rules: each instance once, and a foreground that names one of them.
fn tick_valid(t: &ProcessTick) -> Result<(), &'static str> {
    let mut seen = BTreeSet::new();
    if !t.rows.iter().all(|r| seen.insert(r.key())) {
        return Err("a process instance is listed twice");
    }
    if t.foreground.is_some_and(|k| !seen.contains(&k)) {
        return Err("the foreground names no row");
    }
    Ok(())
}

/// Wire layout: rows (list ≤ 32), other bucket, foreground (option of `pid` u64, `create_time` i64).
impl Wire for ProcessTick {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        tick_valid(self).map_err(EncodeError::Invalid)?;
        encode_list(w, &self.rows, "process rows", MAX_ROWS)?;
        self.other.encode(w)?;
        match self.foreground {
            None => w.u8(0),
            Some((pid, create_time)) => {
                w.u8(1);
                pid.encode(w)?;
                create_time.encode(w)?;
            }
        }
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let rows = decode_list(r, "process rows", MAX_ROWS)?;
        let other = OtherBucket::decode(r)?;
        let foreground = match r.u8()? {
            0 => None,
            1 => Some((u64::decode(r)?, i64::decode(r)?)),
            other => {
                return Err(DecodeError::UnknownTag {
                    what: "option marker",
                    tag: u64::from(other),
                });
            }
        };
        let tick = ProcessTick {
            rows,
            other,
            foreground,
        };
        tick_valid(&tick).map_err(DecodeError::Invalid)?;
        Ok(tick)
    }
}

/// The process rows of one tick: the group that sampled them, the tick, the interval their deltas cover (1 µs to
/// [`MAX_INTERVAL_US`]) and the rows.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessSnapshot {
    pub group: GroupId,
    pub tick: Timestamp,
    pub interval_us: u64,
    pub data: ProcessTick,
}

impl Wire for ProcessSnapshot {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if !(1..=MAX_INTERVAL_US).contains(&self.interval_us) {
            return Err(EncodeError::TooLarge {
                what: "process interval",
                max: MAX_INTERVAL_US,
            });
        }
        self.group.encode(w)?;
        self.tick.encode(w)?;
        self.interval_us.encode(w)?;
        self.data.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let group = GroupId::decode(r)?;
        let tick = Timestamp::decode(r)?;
        let interval_us = u64::decode(r)?;
        if !(1..=MAX_INTERVAL_US).contains(&interval_us) {
            return Err(DecodeError::TooLarge {
                what: "process interval",
                max: MAX_INTERVAL_US,
            });
        }
        Ok(ProcessSnapshot {
            group,
            tick,
            interval_us,
            data: ProcessTick::decode(r)?,
        })
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;
    use crate::codec::{from_bytes, to_bytes};

    fn row(pid: u64) -> ProcessRow {
        ProcessRow {
            pid,
            create_time: 1_000 + pid as i64,
            parent_pid: 4,
            image: Arc::from("game.exe"),
            cpu_time: Some(5_000_000),
            working_set: 1 << 30,
            private_bytes: 2 << 30,
            io_read_bytes: Some(10),
            io_write_bytes: None,
            threads: 64,
            max_thread_busy: Some(0.9),
            busiest_thread_id: Some(77),
            saturated_threads: 1,
            session: None,
            in_run: false,
            run_render: false,
            gpu: Some(GpuUse {
                util_3d: 0.97,
                util_compute: 0.0,
                util_video_codec: 0.1,
            }),
        }
    }

    fn snapshot() -> ProcessSnapshot {
        ProcessSnapshot {
            group: GroupId(1),
            tick: Timestamp::from_secs(1_790_000_000),
            interval_us: 1_000_000,
            data: ProcessTick {
                rows: vec![row(10), row(11)],
                other: OtherBucket {
                    processes: 318,
                    cpu_time: 12,
                    private_bytes: 3,
                    io_bytes: 4,
                },
                foreground: Some((10, 1_010)),
            },
        }
    }

    #[test]
    fn a_snapshot_round_trips_without_the_session() {
        let s = snapshot();
        assert_eq!(
            from_bytes::<ProcessSnapshot>(&to_bytes(&s).expect("encodes")),
            Ok(s.clone())
        );
        let mut with_session = s.clone();
        with_session.data.rows[0].session = Some(1);
        assert_eq!(
            to_bytes(&with_session),
            to_bytes(&s),
            "the session is never sent"
        );
    }

    #[test]
    fn duplicate_instances_and_a_foreign_foreground_are_refused() {
        let mut twice = snapshot();
        twice.data.rows.push(row(10));
        assert!(to_bytes(&twice).is_err());
        let mut foreign = snapshot();
        foreign.data.foreground = Some((99, 0));
        assert!(to_bytes(&foreign).is_err());
        // The same refusals in the decoder, from bytes written by hand.
        let mut bytes = to_bytes(&snapshot()).expect("encodes");
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01; // the foreground's CreateTime no longer matches row 10
        assert_eq!(
            from_bytes::<ProcessSnapshot>(&bytes),
            Err(DecodeError::Invalid("the foreground names no row"))
        );
    }

    #[test]
    fn values_outside_their_ranges_are_refused() {
        let mut negative = snapshot();
        negative.data.rows[0].cpu_time = Some(-1);
        assert!(to_bytes(&negative).is_err());
        let mut busy = snapshot();
        busy.data.rows[0].max_thread_busy = Some(-0.5);
        assert!(to_bytes(&busy).is_err());
        let mut long = snapshot();
        long.data.rows[0].image = Arc::from("x".repeat(MAX_IMAGE + 1).as_str());
        assert!(to_bytes(&long).is_err());
        for interval in [0, MAX_INTERVAL_US + 1] {
            let mut s = snapshot();
            s.interval_us = interval;
            assert_eq!(
                to_bytes(&s),
                Err(EncodeError::TooLarge {
                    what: "process interval",
                    max: MAX_INTERVAL_US
                }),
                "{interval}"
            );
        }
        let mut many = snapshot();
        many.data.rows = (0..=MAX_ROWS as u64).map(row).collect();
        many.data.foreground = None;
        assert!(to_bytes(&many).is_err());
    }
}
