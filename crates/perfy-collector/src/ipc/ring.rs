//! The live ring (sensors.md §14, ipc.md §6.3): the frames the runtime assembled over the last 15 minutes,
//! in arrival order, each with a sequence number.
//!
//! The runtime's sink appends every frame it handed to the writer thread ([`LiveRing::push`]: a short lock,
//! never a wait on a subscriber), and the analytics thread each label frame it handed to it (BC-310). Subscribers keep their own cursor (a sequence number) and read from it, so
//! the ring is their bounded queue: a subscriber that falls behind the oldest frame kept is told how many
//! frames it lost (`Lagged`) and continues at the oldest one; it never slows the runtime. A subscriber's connection
//! thread registers its wake-up event ([`LiveRing::watch`], item 255): every push raises the registered events after
//! the frame is in the ring, so the thread wakes for a frame and not on a timer.
//!
//! Seam with the store: a subscription starts at the oldest frame of the ring, and every frame older than
//! that was handed to the writer before it (frames enter the ring after the writer's queue, in the same
//! order), so a client that takes the store's data before the first pushed tick of a group and the pushes
//! from that tick on sees every frame once.
//!
//! Memory (V5, docs/dev/overhead.md): frames are kept packed, about 10 bytes per sample instead of the 32 of a
//! `GroupFrame` sample (series id delta as a varint, a header byte with the flags and the presence of a value,
//! the value's 8 bytes), and unpacked when a subscriber reads them; the frames a read returns are new
//! `GroupFrame` values, unpacked outside the lock.

use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::SeriesId;
use perfy_model::process::ProcessSection;
use perfy_model::time::Timestamp;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// How long frames are kept, by tick.
pub const WINDOW_US: i64 = 15 * 60 * 1_000_000;
/// Most frames kept (15 min of 1 s frames for about 18 groups).
pub const MAX_FRAMES: usize = 16_384;
/// Most samples kept in all (about 10 MiB packed).
pub const MAX_SAMPLES: usize = 1 << 20;

/// The header bit of a sample that has a value (the flags use the low 6 bits).
const HAS_VALUE: u8 = 0x80;

/// A frame as the ring keeps it.
#[derive(Debug)]
struct PackedFrame {
    group: GroupId,
    tick: Timestamp,
    samples: usize,
    bytes: Box<[u8]>,
}

impl PackedFrame {
    fn pack(frame: &GroupFrame) -> PackedFrame {
        let mut bytes = Vec::with_capacity(frame.samples.len() * 10);
        let mut previous = 0i64;
        for (id, sample) in &frame.samples {
            let id = i64::from(id.0);
            let delta = id.wrapping_sub(previous);
            previous = id;
            let mut zz = ((delta << 1) ^ (delta >> 63)) as u64;
            while zz >= 0x80 {
                bytes.push((zz as u8) | 0x80);
                zz >>= 7;
            }
            bytes.push(zz as u8);
            let header = sample.flags.bits() | if sample.value.is_some() { HAS_VALUE } else { 0 };
            bytes.push(header);
            if let Some(v) = sample.value {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
        PackedFrame {
            group: frame.group,
            tick: frame.tick,
            samples: frame.samples.len(),
            bytes: bytes.into_boxed_slice(),
        }
    }

    /// The frame back (a truncated tail, which `pack` never writes, ends the samples early).
    fn unpack(&self) -> GroupFrame {
        let b = &self.bytes;
        let mut pos = 0;
        let mut id = 0i64;
        let mut samples = Vec::with_capacity(self.samples);
        while pos < b.len() {
            let mut zz = 0u64;
            let mut shift = 0u32;
            while let Some(&byte) = b.get(pos) {
                pos += 1;
                if shift < 64 {
                    zz |= u64::from(byte & 0x7f) << shift;
                }
                shift += 7;
                if byte & 0x80 == 0 {
                    break;
                }
            }
            id = id.wrapping_add(((zz >> 1) as i64) ^ -((zz & 1) as i64));
            let Some(&header) = b.get(pos) else { break };
            pos += 1;
            let value = if header & HAS_VALUE != 0 {
                let Some(raw) = b.get(pos..pos + 8) else {
                    break;
                };
                pos += 8;
                let mut le = [0u8; 8];
                le.copy_from_slice(raw);
                Some(f64::from_le_bytes(le))
            } else {
                None
            };
            samples.push((
                SeriesId(u32::try_from(id).unwrap_or(u32::MAX)),
                Sample {
                    value,
                    flags: SampleFlags::from_bits(header & !HAS_VALUE).unwrap_or(SampleFlags::NONE),
                },
            ));
        }
        GroupFrame {
            group: self.group,
            tick: self.tick,
            samples,
        }
    }
}

/// What a subscriber reads.
#[derive(Debug, Default)]
pub struct RingRead {
    /// Frames the cursor had not read and the ring no longer holds.
    pub dropped: u64,
    /// Frames from the cursor on (at most the requested count), with their sequence numbers.
    pub frames: Vec<(u64, Arc<GroupFrame>)>,
    /// The cursor after these frames.
    pub next: u64,
}

#[derive(Debug)]
struct State {
    frames: VecDeque<(u64, Arc<PackedFrame>)>,
    next_seq: u64,
    samples: usize,
    newest_tick_us: Option<i64>,
    window_us: i64,
    max_frames: usize,
    max_samples: usize,
    /// The process rows of the latest tick and the time since the previous tick of their group (UIR-39).
    processes: Option<(Arc<ProcessSection>, Option<u64>)>,
    /// The latest process tick of each group.
    process_ticks: BTreeMap<GroupId, i64>,
}

/// A shared handle to the ring.
#[derive(Debug, Clone)]
pub struct LiveRing {
    state: Arc<Mutex<State>>,
    /// The wake-up events of the subscribers' connection threads (item 255).
    wakers: Arc<super::wakers::Wakers>,
    /// The cursor after the newest frame a read has handed out (tests wait on it: a subscriber has taken a frame,
    /// R477-F9).
    #[cfg(test)]
    served: Arc<std::sync::atomic::AtomicU64>,
}

impl Default for LiveRing {
    fn default() -> Self {
        LiveRing::new(WINDOW_US, MAX_FRAMES, MAX_SAMPLES)
    }
}

impl LiveRing {
    pub fn new(window_us: i64, max_frames: usize, max_samples: usize) -> LiveRing {
        LiveRing {
            state: Arc::new(Mutex::new(State {
                frames: VecDeque::new(),
                next_seq: 0,
                samples: 0,
                newest_tick_us: None,
                window_us,
                max_frames: max_frames.max(1),
                max_samples,
                processes: None,
                process_ticks: BTreeMap::new(),
            })),
            wakers: Arc::default(),
            #[cfg(test)]
            served: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers the wake-up event of a subscriber's connection thread until the returned watch is dropped: each
    /// [`LiveRing::push`] raises it once the frame is in the ring (item 255).
    pub fn watch(&self, wake: Arc<perfy_win::pipe::WakeEvent>) -> super::wakers::Watch<'_> {
        self.wakers.watch(wake)
    }

    /// Appends a frame and drops the oldest frames beyond the window or the caps, then wakes the subscribers.
    pub fn push(&self, frame: GroupFrame) {
        self.append(frame);
        self.wakers.wake_all();
    }

    fn append(&self, frame: GroupFrame) {
        let mut s = self.lock();
        let tick = frame.tick.micros();
        s.newest_tick_us = Some(s.newest_tick_us.map_or(tick, |t| t.max(tick)));
        s.samples = s.samples.saturating_add(frame.samples.len());
        let seq = s.next_seq;
        s.next_seq = seq.saturating_add(1);
        s.frames
            .push_back((seq, Arc::new(PackedFrame::pack(&frame))));
        let newest = s.newest_tick_us.unwrap_or(tick);
        while let Some((_, oldest)) = s.frames.front() {
            let too_old = newest.saturating_sub(oldest.tick.micros()) > s.window_us;
            let too_many = s.frames.len() > s.max_frames || s.samples > s.max_samples;
            if !(too_old || too_many) || s.frames.len() == 1 {
                break;
            }
            let n = oldest.samples;
            s.frames.pop_front();
            s.samples = s.samples.saturating_sub(n);
        }
    }

    /// Keeps the process rows of the latest tick (the `Processes` request, UIR-39) with the time since the previous
    /// tick of the same group, which their deltas cover. Only the latest tick is kept.
    pub fn set_processes(&self, section: ProcessSection) {
        let mut s = self.lock();
        let tick = section.tick.micros();
        let interval = s
            .process_ticks
            .insert(section.group, tick)
            .and_then(|previous| u64::try_from(tick.saturating_sub(previous)).ok())
            .filter(|d| *d > 0);
        s.processes = Some((Arc::new(section), interval));
    }

    /// The latest process rows and the interval their deltas cover; `None` until a group has given two ticks.
    pub fn processes(&self) -> Option<(Arc<ProcessSection>, u64)> {
        let s = self.lock();
        let (section, interval) = s.processes.as_ref()?;
        Some((Arc::clone(section), (*interval)?))
    }

    /// Sequence number of the oldest frame kept (the next one to come when the ring is empty): where a new
    /// subscription starts.
    pub fn oldest(&self) -> u64 {
        let s = self.lock();
        s.frames.front().map_or(s.next_seq, |(seq, _)| *seq)
    }

    /// Up to `max` frames from `cursor` on.
    pub fn read_from(&self, cursor: u64, max: usize) -> RingRead {
        let (oldest, start, packed) = {
            let s = self.lock();
            let oldest = s.frames.front().map_or(s.next_seq, |(seq, _)| *seq);
            let start = cursor.max(oldest);
            let skip = usize::try_from(start.saturating_sub(oldest)).unwrap_or(usize::MAX);
            let packed: Vec<(u64, Arc<PackedFrame>)> =
                s.frames.iter().skip(skip).take(max).cloned().collect();
            (oldest, start, packed)
        };
        let frames: Vec<(u64, Arc<GroupFrame>)> = packed
            .into_iter()
            .map(|(seq, p)| (seq, Arc::new(p.unpack())))
            .collect();
        let next = frames
            .last()
            .map_or(start, |(seq, _)| seq.saturating_add(1));
        #[cfg(test)]
        self.served
            .fetch_max(next, std::sync::atomic::Ordering::SeqCst);
        RingRead {
            dropped: oldest.saturating_sub(cursor),
            frames,
            next,
        }
    }

    /// The wake-up events registered (tests).
    #[cfg(test)]
    pub fn wakers_registered(&self) -> usize {
        self.wakers.count()
    }

    /// The cursor after the newest frame a read has handed out: 1 once frame 0 was taken (tests).
    #[cfg(test)]
    pub fn served(&self) -> u64 {
        self.served.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Frames kept.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.lock().frames.len()
    }

    /// Bytes the kept frames hold on the heap (packed bytes and frame headers).
    #[cfg(test)]
    pub fn heap_bytes(&self) -> usize {
        let s = self.lock();
        s.frames.capacity() * std::mem::size_of::<(u64, Arc<PackedFrame>)>()
            + s.frames
                .iter()
                .map(|(_, p)| p.bytes.len() + std::mem::size_of::<PackedFrame>() + 16)
                .sum::<usize>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_model::frame::{GroupId, Sample, SampleFlags};
    use perfy_model::identity::SeriesId;
    use perfy_model::time::Timestamp;

    fn section(group: u16, secs: i64) -> ProcessSection {
        ProcessSection {
            group: GroupId(group),
            tick: Timestamp::from_secs(secs),
            activity: perfy_model::process::Activity::Unknown,
            data: perfy_model::process::ProcessTick::default(),
        }
    }

    /// UIR-39: the latest rows come with the time since the previous tick of their own group; one tick is not
    /// enough (its deltas cover an unknown interval).
    #[test]
    fn the_latest_process_rows_carry_the_interval_of_their_group() {
        let ring = LiveRing::default();
        assert!(ring.processes().is_none());
        ring.set_processes(section(1, 10));
        assert!(ring.processes().is_none(), "one tick has no interval");
        ring.set_processes(section(2, 11));
        assert!(ring.processes().is_none(), "another group's first tick");
        ring.set_processes(section(1, 12));
        let (latest, interval) = ring.processes().expect("rows");
        assert_eq!(
            (latest.tick, interval),
            (Timestamp::from_secs(12), 2_000_000)
        );
        ring.set_processes(section(2, 16));
        assert_eq!(ring.processes().map(|p| p.1), Some(5_000_000));
        ring.set_processes(section(2, 16));
        assert!(
            ring.processes().is_none(),
            "a repeated tick has no interval"
        );
    }

    fn frame(group: u16, secs: i64, samples: usize) -> GroupFrame {
        GroupFrame {
            group: GroupId(group),
            tick: Timestamp::from_secs(secs),
            samples: (0..samples)
                .map(|i| {
                    (
                        SeriesId(u32::try_from(i).expect("small")),
                        Sample {
                            value: Some(1.0),
                            flags: SampleFlags::NONE,
                        },
                    )
                })
                .collect(),
        }
    }

    /// Frames read back exactly as pushed: values (including -0.0 and extremes), invalid samples, every flag,
    /// series ids in any order. Flags cover every bit, IMPLAUSIBLE (DEC-125) with its kept value included, so the
    /// UI can tag it.
    #[test]
    fn frames_read_back_exactly() {
        let ring = LiveRing::default();
        let values = [
            Some(0.0),
            Some(-0.0),
            Some(f64::MAX),
            Some(-1.5e-300),
            None,
            Some(42.25),
        ];
        let mut pushed = Vec::new();
        for s in 0..40u32 {
            let samples = (0..(s % 7) * 40)
                .map(|i| {
                    let id = if i % 9 == 8 { u32::MAX - i } else { i * 3 + s };
                    (
                        SeriesId(id),
                        Sample {
                            value: values[(i + s) as usize % values.len()],
                            flags: SampleFlags::from_bits(((i * 7 + s) % 128) as u8)
                                .expect("flags"),
                        },
                    )
                })
                .collect();
            let f = GroupFrame {
                group: GroupId(1 + (s % 3) as u16),
                tick: Timestamp::from_secs(i64::from(s)),
                samples,
            };
            pushed.push(f.clone());
            ring.push(f);
        }
        let read = ring.read_from(ring.oldest(), usize::MAX);
        let got: Vec<GroupFrame> = read.frames.iter().map(|(_, f)| (**f).clone()).collect();
        assert_eq!(got.len(), pushed.len());
        for (g, p) in got.iter().zip(&pushed) {
            assert_eq!((g.group, g.tick), (p.group, p.tick));
            assert_eq!(g.samples.len(), p.samples.len());
            for ((gi, gs), (pi, ps)) in g.samples.iter().zip(&p.samples) {
                assert_eq!(gi, pi);
                assert_eq!(gs.flags, ps.flags);
                assert_eq!(gs.value.map(f64::to_bits), ps.value.map(f64::to_bits));
            }
        }
    }

    /// V5: 15 minutes of a 233-series 1 s frame hold about 10 bytes per sample (32 as `GroupFrame`).
    #[test]
    fn a_full_window_holds_about_ten_bytes_per_sample() {
        let ring = LiveRing::default();
        for s in 0..900 {
            let mut f = frame(1, s, 233);
            for (k, (_, sample)) in f.samples.iter_mut().enumerate() {
                sample.value = Some(s as f64 * 0.37 + k as f64);
            }
            ring.push(f);
        }
        let samples = 900 * 233;
        assert!(
            ring.heap_bytes() <= 11 * samples,
            "{} bytes for {samples} samples",
            ring.heap_bytes()
        );
    }

    #[test]
    fn frames_older_than_the_window_are_dropped() {
        let ring = LiveRing::new(10_000_000, 1000, 1000);
        for s in 0..30 {
            ring.push(frame(1, s, 1));
        }
        assert_eq!(ring.len(), 11, "ticks 19..=29");
        assert_eq!(ring.oldest(), 19);
    }

    #[test]
    fn the_frame_and_sample_caps_hold() {
        let ring = LiveRing::new(WINDOW_US, 5, 1000);
        for s in 0..20 {
            ring.push(frame(1, s, 1));
        }
        assert_eq!(ring.len(), 5);
        let ring = LiveRing::new(WINDOW_US, 1000, 10);
        for s in 0..20 {
            ring.push(frame(1, s, 3));
        }
        assert_eq!(ring.len(), 3);
        let ring = LiveRing::new(WINDOW_US, 1000, 2);
        ring.push(frame(1, 0, 50));
        assert_eq!(
            ring.len(),
            1,
            "the newest frame is kept even above the caps"
        );
    }

    #[test]
    fn a_cursor_reads_in_order_without_hole_or_duplicate() {
        let ring = LiveRing::new(WINDOW_US, 100, 1000);
        let mut cursor = ring.oldest();
        let mut seen = Vec::new();
        for s in 0..50 {
            ring.push(frame(1 + u16::try_from(s % 2).expect("0 or 1"), s, 1));
            if s % 7 == 0 {
                let r = ring.read_from(cursor, 3);
                assert_eq!(r.dropped, 0);
                seen.extend(r.frames.iter().map(|(_, f)| f.tick.micros() / 1_000_000));
                cursor = r.next;
            }
        }
        loop {
            let r = ring.read_from(cursor, 4);
            if r.frames.is_empty() {
                break;
            }
            seen.extend(r.frames.iter().map(|(_, f)| f.tick.micros() / 1_000_000));
            cursor = r.next;
        }
        assert_eq!(seen, (0..50).collect::<Vec<_>>());
    }

    #[test]
    fn a_cursor_behind_the_ring_learns_how_many_frames_it_lost() {
        let ring = LiveRing::new(WINDOW_US, 4, 1000);
        let cursor = ring.oldest();
        for s in 0..10 {
            ring.push(frame(1, s, 1));
        }
        let r = ring.read_from(cursor, 100);
        assert_eq!(r.dropped, 6);
        assert_eq!(
            r.frames
                .iter()
                .map(|(_, f)| f.tick.micros() / 1_000_000)
                .collect::<Vec<_>>(),
            [6, 7, 8, 9]
        );
        assert_eq!(r.next, 10);
        assert_eq!(ring.read_from(r.next, 100).frames.len(), 0);
    }
}
