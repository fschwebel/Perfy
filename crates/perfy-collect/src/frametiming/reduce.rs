//! Per-second reduction of PresentMon frames (analytics.md §1 and §7.2): the classifier and the store get one
//! value per second, medians for the per-frame times.
//!
//! The rows a second collects are the frames that arrived since the previous tick (PresentMon writes a frame
//! once its display is known, a few frames after its present). At most [`MAX_ROWS_PER_SECOND`] are kept; more
//! are counted ([`Second::overflow`]) and ignored, so a flood of rows costs bounded memory and time.

use super::csv::{PresentMode, Row};

/// Most frames kept per second (2000 fps: a 0.5 ms frame time).
pub const MAX_ROWS_PER_SECOND: usize = 2000;

/// The frames of the second being collected, with the QPC time each was read at (in reading order).
#[derive(Debug, Default)]
pub struct Second {
    rows: Vec<Row>,
    read_at: Vec<u64>,
    /// Frames beyond [`MAX_ROWS_PER_SECOND`], ignored.
    pub overflow: u64,
}

impl Second {
    /// Keeps `row`, read at QPC time `at`, unless the second is full (then it is counted in
    /// [`Second::overflow`]).
    pub fn add(&mut self, row: Row, at: u64) {
        if self.rows.len() < MAX_ROWS_PER_SECOND {
            self.rows.push(row);
            self.read_at.push(at);
        } else {
            self.overflow = self.overflow.saturating_add(1);
        }
    }

    /// The second's frames; the second starts empty again.
    pub fn take(&mut self) -> Vec<Row> {
        self.read_at.clear();
        std::mem::take(&mut self.rows)
    }

    /// The frames read before QPC time `before`; the later ones stay for the next second.
    pub fn take_before(&mut self, before: u64) -> Vec<Row> {
        let n = self.read_at.partition_point(|t| *t < before);
        if n == self.rows.len() {
            return self.take();
        }
        let later = self.rows.split_off(n);
        self.read_at.drain(..n);
        std::mem::replace(&mut self.rows, later)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

/// One second of frames of the target process.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameSecond {
    pub frames: u32,
    /// Frames never displayed.
    pub dropped: u32,
    /// Presents per second: frames / their summed present intervals.
    pub fps: Option<f64>,
    /// Median and 99th percentile (nearest rank) of the present interval, ms: F of §7.2.
    pub frame_ms_p50: f64,
    pub frame_ms_p99: f64,
    /// Median CPU busy and CPU wait per frame, ms.
    pub cpu_busy_ms_p50: f64,
    pub cpu_wait_ms_p50: f64,
    /// Median GPU busy per frame, ms (frames where PresentMon measured it).
    pub gpu_busy_ms_p50: Option<f64>,
    /// Median estimated display latency of the displayed frames, ms: CPU busy (frame start to Present())
    /// plus the time from Present() to display.
    pub display_latency_ms_p50: Option<f64>,
    /// Median input-to-photon latency of the frames with an input, ms.
    pub input_latency_ms_p50: Option<f64>,
    /// The most frequent presentation mode (the lower code on a tie).
    pub present_mode: PresentMode,
    /// The most frequent sync interval (the lower value on a tie).
    pub sync_interval: i32,
    /// Whether most frames allowed tearing (false on a tie).
    pub allows_tearing: bool,
}

/// Median of finite values (mean of the two middle values for an even count); `None` when empty. The values are
/// reordered (a selection in linear time, not a sort; the same values as the sorted order's middle ones).
pub fn median(values: &mut [f64]) -> Option<f64> {
    let n = values.len();
    if n == 0 {
        return None;
    }
    let (below, middle, _) = values.select_nth_unstable_by(n / 2, f64::total_cmp);
    let upper = *middle;
    if n % 2 == 1 {
        return Some(upper);
    }
    let lower = below.iter().copied().max_by(f64::total_cmp)?;
    Some((lower + upper) / 2.0)
}

/// Nearest-rank percentile `p` (0 < p ≤ 1) of `values`; `None` when empty. The values are reordered (a selection,
/// as in [`median`]).
pub fn percentile(values: &mut [f64], p: f64) -> Option<f64> {
    let n = values.len();
    if n == 0 {
        return None;
    }
    let rank = (p * n as f64).ceil().max(1.0) as usize;
    let (_, value, _) = values.select_nth_unstable_by(rank.min(n) - 1, f64::total_cmp);
    Some(*value)
}

/// The most frequent value; the smallest one on a tie.
fn mode<T: Ord + Copy>(values: impl Iterator<Item = T>) -> Option<T> {
    let mut all: Vec<T> = values.collect();
    all.sort_unstable();
    let mut best: Option<(T, usize)> = None;
    let mut i = 0;
    while let Some(&v) = all.get(i) {
        let run = all.iter().skip(i).take_while(|x| **x == v).count();
        if best.is_none_or(|(_, n)| run > n) {
            best = Some((v, run));
        }
        i += run;
    }
    best.map(|(v, _)| v)
}

/// Reduces one second of frames; `None` when there were none.
pub fn reduce(rows: &[Row]) -> Option<FrameSecond> {
    if rows.is_empty() {
        return None;
    }
    let frames = u32::try_from(rows.len()).unwrap_or(u32::MAX);
    let dropped = u32::try_from(rows.iter().filter(|r| !r.displayed()).count()).unwrap_or(0);
    let mut intervals: Vec<f64> = rows.iter().map(|r| r.between_presents_ms).collect();
    let total: f64 = intervals.iter().sum();
    // SG4-F24: intervals near 0 (only crafted output gives them) cannot make the rate unbounded.
    let fps = (total > 0.0)
        .then(|| (f64::from(frames) * 1000.0 / total).min(perfy_model::metrics::MAX_FRAME_FPS));
    let collect =
        |f: &dyn Fn(&Row) -> Option<f64>| -> Vec<f64> { rows.iter().filter_map(f).collect() };
    let tearing = rows.iter().filter(|r| r.allows_tearing).count();
    Some(FrameSecond {
        frames,
        dropped,
        fps,
        frame_ms_p50: median(&mut intervals.clone())?,
        frame_ms_p99: percentile(&mut intervals, 0.99)?,
        cpu_busy_ms_p50: median(&mut collect(&|r| Some(r.cpu_busy_ms)))?,
        cpu_wait_ms_p50: median(&mut collect(&|r| Some(r.cpu_wait_ms)))?,
        gpu_busy_ms_p50: median(&mut collect(&|r| r.gpu_busy_ms)),
        display_latency_ms_p50: median(&mut collect(&|r| {
            r.until_displayed_ms.map(|u| r.cpu_busy_ms + u)
        })),
        input_latency_ms_p50: median(&mut collect(&|r| r.input_latency_ms)),
        present_mode: mode(rows.iter().map(|r| r.present_mode))?,
        sync_interval: mode(rows.iter().map(|r| r.sync_interval))?,
        allows_tearing: tearing * 2 > rows.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ms: f64) -> Row {
        Row {
            pid: 7,
            sync_interval: 1,
            allows_tearing: false,
            present_mode: PresentMode::HardwareIndependentFlip,
            qpc: 1,
            between_presents_ms: ms,
            between_display_ms: Some(ms),
            until_displayed_ms: Some(10.0),
            cpu_busy_ms: 4.0,
            cpu_wait_ms: ms - 4.0,
            gpu_busy_ms: Some(9.0),
            input_latency_ms: None,
        }
    }

    #[test]
    fn sixty_frames_of_a_vsync_game_reduce_to_its_medians() {
        let rows: Vec<Row> = (0..60).map(|_| frame(16.667)).collect();
        let s = reduce(&rows).unwrap();
        assert_eq!(s.frames, 60);
        assert_eq!(s.dropped, 0);
        assert!((s.fps.unwrap() - 60.0).abs() < 0.01);
        assert_eq!(s.frame_ms_p50, 16.667);
        assert_eq!(s.frame_ms_p99, 16.667);
        assert_eq!(s.cpu_busy_ms_p50, 4.0);
        assert_eq!(s.gpu_busy_ms_p50, Some(9.0));
        assert_eq!(s.display_latency_ms_p50, Some(14.0));
        assert_eq!(s.input_latency_ms_p50, None);
        assert_eq!(s.present_mode, PresentMode::HardwareIndependentFlip);
        assert_eq!(s.sync_interval, 1);
        assert!(!s.allows_tearing);
    }

    /// SG4-F24: tiny present intervals (crafted output) cannot give an unbounded fps.
    #[test]
    fn the_fps_is_bounded() {
        let rows: Vec<Row> = (0..10).map(|_| frame(1e-9)).collect();
        let fps = reduce(&rows).unwrap().fps.unwrap();
        assert_eq!(fps, perfy_model::metrics::MAX_FRAME_FPS);
    }

    #[test]
    fn a_stutter_shows_in_the_p99_not_the_median() {
        let mut rows: Vec<Row> = (0..99).map(|_| frame(10.0)).collect();
        rows.push(frame(50.0));
        let s = reduce(&rows).unwrap();
        assert_eq!(s.frame_ms_p50, 10.0);
        assert_eq!(s.frame_ms_p99, 10.0, "nearest rank: the 99th of 100");
        rows.push(frame(50.0));
        assert_eq!(reduce(&rows).unwrap().frame_ms_p99, 50.0);
    }

    #[test]
    fn dropped_frames_count_and_leave_the_display_latency() {
        let mut rows = vec![frame(10.0), frame(10.0), frame(10.0)];
        rows[1].until_displayed_ms = None;
        rows[2].until_displayed_ms = None;
        rows[2].gpu_busy_ms = None;
        let s = reduce(&rows).unwrap();
        assert_eq!(s.dropped, 2);
        assert_eq!(s.display_latency_ms_p50, Some(14.0));
        assert_eq!(s.gpu_busy_ms_p50, Some(9.0));
    }

    #[test]
    fn the_most_frequent_mode_and_interval_win_ties_go_low() {
        let mut rows = vec![frame(10.0), frame(10.0)];
        rows[0].present_mode = PresentMode::ComposedFlip;
        rows[0].sync_interval = 0;
        rows[0].allows_tearing = true;
        let s = reduce(&rows).unwrap();
        assert_eq!(s.present_mode, PresentMode::HardwareIndependentFlip);
        assert_eq!(s.sync_interval, 0);
        assert!(!s.allows_tearing);
    }

    #[test]
    fn an_empty_second_or_zero_intervals_give_no_rate() {
        assert_eq!(reduce(&[]), None);
        assert_eq!(reduce(&[frame(0.0)]).unwrap().fps, None);
    }

    #[test]
    fn a_full_second_counts_the_overflow() {
        let mut s = Second::default();
        for i in 0..MAX_ROWS_PER_SECOND + 5 {
            s.add(frame(1.0), i as u64);
        }
        assert_eq!(s.len(), MAX_ROWS_PER_SECOND);
        assert_eq!(s.overflow, 5);
        assert_eq!(s.take().len(), MAX_ROWS_PER_SECOND);
        assert!(s.is_empty());
    }

    /// SG4-F02 with a shared snapshot: only the rows read before the snapshot's time are handed over.
    #[test]
    fn the_rows_read_after_a_time_stay_for_the_next_second() {
        let mut s = Second::default();
        for (i, at) in [10u64, 20, 20, 30, 40].into_iter().enumerate() {
            s.add(frame(i as f64 + 1.0), at);
        }
        let first = s.take_before(30);
        assert_eq!(
            first
                .iter()
                .map(|r| r.between_presents_ms)
                .collect::<Vec<_>>(),
            [1.0, 2.0, 3.0],
            "read at 10 and 20, not at 30"
        );
        assert_eq!(s.len(), 2);
        assert!(s.take_before(5).is_empty());
        assert_eq!(s.take_before(u64::MAX).len(), 2);
        assert!(s.is_empty());
        s.add(frame(1.0), 50);
        assert_eq!(s.take_before(51).len(), 1);
    }

    /// The selections give the sorted order's values, bit for bit (V5.19 replaced the sorts).
    #[test]
    fn median_and_percentile_equal_their_sorted_definitions() {
        perfy_testkit::check("frame-reduce-selection", 20_000, |rng, _| {
            let n = rng.below(40) as usize;
            // Few distinct values, so that ties and equal neighbours are common; signed zeros included.
            let pool = [0.0, -0.0, 1.5, 2.25, 16.667, 16.668, 60_000.0];
            let values: Vec<f64> = (0..n)
                .map(|_| pool[rng.below(pool.len() as u64) as usize])
                .collect();
            let mut sorted = values.clone();
            sorted.sort_by(f64::total_cmp);
            let want_median = match n {
                0 => None,
                _ if n % 2 == 1 => Some(sorted[n / 2]),
                _ => Some((sorted[n / 2 - 1] + sorted[n / 2]) / 2.0),
            };
            let got = median(&mut values.clone());
            if got.map(f64::to_bits) != want_median.map(f64::to_bits) {
                return Err(format!(
                    "median of {values:?}: {got:?}, sorted {want_median:?}"
                ));
            }
            for p in [0.01, 0.5, 0.99, 1.0] {
                let want = (n > 0).then(|| {
                    let rank = (p * n as f64).ceil().max(1.0) as usize;
                    sorted[rank.min(n) - 1]
                });
                let got = percentile(&mut values.clone(), p);
                if got.map(f64::to_bits) != want.map(f64::to_bits) {
                    return Err(format!("p{p} of {values:?}: {got:?}, sorted {want:?}"));
                }
            }
            Ok(())
        });
    }

    #[test]
    fn median_and_percentile_follow_their_definitions() {
        assert_eq!(median(&mut [3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&mut [4.0, 1.0, 2.0, 3.0]), Some(2.5));
        assert_eq!(percentile(&mut [5.0, 1.0, 3.0], 0.5), Some(3.0));
        assert_eq!(percentile(&mut [5.0], 0.99), Some(5.0));
        assert_eq!(percentile(&mut [], 0.5), None);
    }
}
