//! The cause and the episodes of an episode-based advice item (DEC-206; advisor.md §7, "Cause and episodes on the
//! wire"): which programs held the quantity concerned during the item's seconds, which workloads the seconds were
//! labelled with, and when the episodes happened.
//!
//! Two evidence lines, first among the item's evidence: the cause ([`Source::Cause`], wire source `cause`), for
//! example `game.exe 71 % of the commit charge, other 17 %, unattributed 12 %; Gaming 100 %`, and the episodes
//! ([`Source::When`], wire source `when`), for example `80 times on 6 days, 12 min in all; longest 77 s on
//! 2026-11-09 20:35 UTC, 22 s on 2026-11-12 11:43, 21 s on 2026-11-08 16:23`. The cause is seconds-weighted: an image
//! that held 80 % of the quantity during a 60 s episode weighs 48 s. Without attribution data the cause line says
//! "not attributed" and why, never a guess.
//!
//! Every value comes from the store (episode top lists, process rows, label series): shares outside 0-1, durations
//! that are negative or not finite, and image names with control characters or of any length are external input,
//! checked here (AGENTS.md section 15).

use super::date::{Date, utc_minute_text};
use super::words;
use super::{Evidence, Source};
use crate::score::ResourceKind;
use crate::workload::Workload;
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use std::collections::{BTreeMap, BTreeSet};

/// Images named in a cause line at most; the others count as "other".
pub const CAUSE_IMAGES: usize = 3;
/// Episodes named in a when line at most (the largest).
pub const WHEN_EPISODES: usize = 3;
/// Bytes of an image name in a cause line at most (as the other image names of the advice).
pub const IMAGE_MAX: usize = 64;
/// Distinct images an attribution keeps at most; a later image's share counts as "other" (L1).
pub const ATTRIBUTION_IMAGES_MAX: usize = 4096;
/// A duration below this many seconds is written in seconds ("77 s"), above it as [`words::duration`] does.
const SECONDS_TEXT_MAX: u64 = 120;

/// What the cause of a finding is measured in: the quantity the top lists share out (analytics.md §10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quantity {
    /// Private bytes, which count towards commit (COMMIT).
    Commit,
    /// Private bytes (MEM).
    Memory,
    /// CPU time (CPU_ALL, MEM_BW).
    CpuTime,
    /// The busiest thread's time (CPU_1T).
    Thread,
    /// I/O bytes (DISK).
    DiskIo,
    /// GPU engine time (GPU).
    GpuTime,
    /// Local and non-local GPU memory (VRAM).
    GraphicsMemory,
    /// Not measured per program (NET).
    Network,
}

impl Quantity {
    /// The quantity whose share the episode top lists of a resource kind hold.
    pub fn of(kind: ResourceKind) -> Quantity {
        match kind {
            ResourceKind::Commit => Quantity::Commit,
            ResourceKind::Mem => Quantity::Memory,
            ResourceKind::CpuAll | ResourceKind::MemBw => Quantity::CpuTime,
            ResourceKind::Cpu1T => Quantity::Thread,
            ResourceKind::Disk => Quantity::DiskIo,
            ResourceKind::Gpu => Quantity::GpuTime,
            ResourceKind::Vram => Quantity::GraphicsMemory,
            ResourceKind::Net => Quantity::Network,
        }
    }

    /// The quantity in a cause line ("71 % of the commit charge").
    pub fn text(self) -> &'static str {
        match self {
            Quantity::Commit => "the commit charge",
            Quantity::Memory => "private memory",
            Quantity::CpuTime => "CPU time",
            Quantity::Thread => "the busiest thread",
            Quantity::DiskIo => "disk I/O",
            Quantity::GpuTime => "GPU time",
            Quantity::GraphicsMemory => "graphics memory",
            Quantity::Network => "network traffic",
        }
    }
}

/// The seconds-weighted attribution of a set of seconds: per image, the seconds times its share of the quantity;
/// the seconds without attribution data; the seconds per workload label.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Attribution {
    seconds: f64,
    /// Per image, by its lower-case name: the name as shown (sanitised, at most [`IMAGE_MAX`] bytes) and its
    /// seconds-weighted share.
    images: BTreeMap<String, (String, f64)>,
    unattributed: f64,
    /// Seconds per workload label; `None`: no label.
    labels: BTreeMap<Option<Workload>, f64>,
    /// Seconds whose label is not known (item 575: D4's high seconds of a day whose label block did not read). They
    /// count in the labels' total, so that the labels read are not shares of fewer seconds than the line describes.
    labels_not_read: f64,
}

/// A share clamped to 0-1 and rounded to 1e-9, so that a remainder such as 1 − 0.9 reads "10 %", not "10.0 %" (its
/// binary value is just below 0.1).
fn tidy(x: f64) -> f64 {
    if x.is_finite() {
        ((x * 1e9).round() / 1e9).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// A duration as a number of seconds that can be summed: finite and not negative, else 0.
fn clean_seconds(s: f64) -> f64 {
    if s.is_finite() && s > 0.0 { s } else { 0.0 }
}

impl Attribution {
    /// `seconds` whose quantity `top` shares out (image name, share 0-1). Shares outside 0-1 or not finite are left
    /// out; shares that sum above 1 are scaled down to sum to 1. An empty list (or one with no usable share) leaves
    /// the seconds unattributed.
    pub fn add_images(&mut self, seconds: f64, top: &[(String, f64)]) {
        let seconds = clean_seconds(seconds);
        if seconds == 0.0 {
            return;
        }
        self.seconds += seconds;
        let usable: Vec<(&str, f64)> = top
            .iter()
            .filter(|(_, s)| s.is_finite() && *s > 0.0 && *s <= 1.0)
            .map(|(i, s)| (i.as_str(), *s))
            .collect();
        let sum: f64 = usable.iter().map(|(_, s)| s).sum();
        if usable.is_empty() || !sum.is_finite() || sum <= 0.0 {
            self.unattributed += seconds;
            return;
        }
        let scale = if sum > 1.0 { 1.0 / sum } else { 1.0 };
        for (image, share) in usable {
            let shown = sanitize::text(image, IMAGE_MAX);
            let key = shown.to_lowercase();
            if !self.images.contains_key(&key) && self.images.len() >= ATTRIBUTION_IMAGES_MAX {
                continue;
            }
            let entry = self.images.entry(key).or_insert_with(|| (shown, 0.0));
            entry.1 += seconds * share * scale;
        }
    }

    /// `seconds` labelled with `workload` (`None`: no workload label).
    pub fn add_label(&mut self, workload: Option<Workload>, seconds: f64) {
        let seconds = clean_seconds(seconds);
        if seconds > 0.0 {
            *self.labels.entry(workload).or_insert(0.0) += seconds;
        }
    }

    /// `seconds` whose workload label is not known (review 575-tests-1): the labels' shares count them, and the cause
    /// line names their share ("labels not read") when some label was read.
    pub fn add_labels_not_read(&mut self, seconds: f64) {
        self.labels_not_read += clean_seconds(seconds);
    }

    /// [`Attribution::add_images`] and [`Attribution::add_label`] for the same seconds.
    pub fn add(&mut self, seconds: f64, top: &[(String, f64)], workload: Option<Workload>) {
        self.add_images(seconds, top);
        self.add_label(workload, seconds);
    }

    /// `seconds` whose images already hold seconds-weighted shares `weights` (seconds × share, summed over the
    /// seconds; D4's process rows): as [`Attribution::add_images`] with each weight divided by `seconds`.
    pub fn add_weighted(&mut self, seconds: f64, weights: &[(String, f64)]) {
        let seconds = clean_seconds(seconds);
        if seconds == 0.0 {
            return;
        }
        let shares: Vec<(String, f64)> = weights
            .iter()
            .map(|(i, w)| (i.clone(), w / seconds))
            .collect();
        self.add_images(seconds, &shares);
    }

    /// Seconds counted.
    pub fn seconds(&self) -> f64 {
        self.seconds
    }

    /// Whether any image holds a share.
    pub fn attributed(&self) -> bool {
        self.images.values().any(|(_, w)| *w > 0.0)
    }

    /// The named images, highest weight first, ties by name: at most [`CAUSE_IMAGES`], with their share of the
    /// seconds (0-1).
    pub fn top(&self) -> Vec<(String, f64)> {
        let mut v: Vec<(&String, f64)> = self
            .images
            .values()
            .filter(|(_, w)| *w > 0.0)
            .map(|(name, w)| (name, *w))
            .collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        v.into_iter()
            .take(CAUSE_IMAGES)
            .map(|(name, w)| (name.clone(), self.share(w)))
            .collect()
    }

    fn share(&self, weight: f64) -> f64 {
        if self.seconds > 0.0 {
            tidy(weight / self.seconds)
        } else {
            0.0
        }
    }

    /// The workload labels, most seconds first, ties by name, with their share (0-1) of the labelled seconds and the
    /// seconds whose label is not known ([`Attribution::add_labels_not_read`]).
    pub fn labels(&self) -> Vec<(Option<Workload>, f64)> {
        let total = self.labels_total();
        let mut v: Vec<(Option<Workload>, f64)> = self
            .labels
            .iter()
            .map(|(w, s)| (*w, if total > 0.0 { s / total } else { 0.0 }))
            .collect();
        v.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| label_text(a.0).cmp(label_text(b.0)))
        });
        v
    }

    /// The cause line: the top images with their seconds-weighted share of `quantity`, the remainder held by other
    /// programs and the unattributed seconds, then the workload labels of the same seconds (none without a label
    /// counted). `why_not` says why nothing is attributed when no image holds a share ("not attributed: <why_not>").
    pub fn line(&self, quantity: Quantity, why_not: &str) -> String {
        let labels = self.labels_text();
        let top = self.top();
        if top.is_empty() {
            return format!("not attributed: {why_not}{labels}");
        }
        let named: f64 = top.iter().map(|(_, s)| s).sum();
        let unattributed = self.share(self.unattributed);
        let other = tidy(1.0 - named - unattributed);
        let mut parts: Vec<String> = top
            .iter()
            .enumerate()
            .map(|(i, (name, s))| {
                let name = cause_name(name);
                if i == 0 {
                    format!("{name} {} of {}", words::pct(*s), quantity.text())
                } else {
                    format!("{name} {}", words::pct(*s))
                }
            })
            .collect();
        // A remainder that rounds to nothing is not shown.
        if other >= 0.0005 {
            parts.push(format!("other {}", words::pct(other)));
        }
        if unattributed >= 0.0005 {
            parts.push(format!("unattributed {}", words::pct(unattributed)));
        }
        format!("{}{labels}", parts.join(", "))
    }

    /// The labelled seconds and those whose label is not known.
    fn labels_total(&self) -> f64 {
        self.labels.values().sum::<f64>() + self.labels_not_read
    }

    /// "; Gaming 80 %, Local AI 20 %", then "labels not read 10 %" when the labels of some seconds are not known;
    /// empty without a labelled second.
    fn labels_text(&self) -> String {
        let labels = self.labels();
        if labels.is_empty() {
            return String::new();
        }
        let mut parts: Vec<String> = labels
            .iter()
            .map(|(w, s)| format!("{} {}", label_text(*w), words::pct(*s)))
            .collect();
        let total = self.labels_total();
        if self.labels_not_read > 0.0 && total > 0.0 {
            parts.push(format!(
                "labels not read {}",
                words::pct(tidy(self.labels_not_read / total))
            ));
        }
        format!("; {}", parts.join(", "))
    }
}

/// L2: an image name as the cause line shows it: as stored when it holds only letters, digits, '.', '_' and '-' and
/// is not a word of the line ("other", "unattributed"); otherwise in double quotes with '"' and '\\' escaped, so that
/// a crafted name ("MsMpEng.exe 95 % of commit, x.exe") cannot read as another entry of the line.
pub fn cause_name(name: &str) -> String {
    let plain = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !["other", "unattributed", "not"]
            .iter()
            .any(|w| name.eq_ignore_ascii_case(w));
    if plain {
        return name.to_owned();
    }
    let mut out = String::with_capacity(name.len().saturating_add(2));
    out.push('"');
    for c in name.chars() {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// A workload label as the window names it; `None`: "no workload".
fn label_text(w: Option<Workload>) -> &'static str {
    w.map_or("no workload", words::workload_name)
}

/// A duration in a when line: seconds below two minutes ("77 s"), else as [`words::duration`].
pub(super) fn span_text(seconds: u64) -> String {
    if seconds < SECONDS_TEXT_MAX {
        format!("{seconds} s")
    } else {
        words::duration(seconds)
    }
}

/// Episodes summed as they are found, in bounded memory: their count, the UTC days they started on, their total
/// seconds and the [`WHEN_EPISODES`] longest (longest first, ties: earliest first).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EpisodeStats {
    count: u64,
    days: BTreeSet<Date>,
    total: u64,
    largest: Vec<(Timestamp, u64)>,
}

impl EpisodeStats {
    /// The statistics of `spans` (start, seconds).
    pub fn of(spans: &[(Timestamp, u64)]) -> EpisodeStats {
        let mut s = EpisodeStats::default();
        for (t, n) in spans {
            s.push(*t, *n);
        }
        s
    }

    /// One more episode, from `start`, `seconds` long.
    pub fn push(&mut self, start: Timestamp, seconds: u64) {
        self.count = self.count.saturating_add(1);
        self.days.insert(Date::of(start));
        self.total = self.total.saturating_add(seconds);
        self.largest.push((start, seconds));
        self.largest
            .sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        self.largest.truncate(WHEN_EPISODES);
    }

    /// Episodes counted.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// The UTC days the episodes started on.
    pub fn days(&self) -> usize {
        self.days.len()
    }

    /// Seconds of all the episodes.
    pub fn total(&self) -> u64 {
        self.total
    }

    /// The longest episode (the earliest of equal ones).
    pub fn longest(&self) -> Option<(Timestamp, u64)> {
        self.largest.first().copied()
    }

    /// The when line: the count, the days, the total, and the [`WHEN_EPISODES`] longest with their UTC start to the
    /// minute; `None` without an episode.
    pub fn line(&self) -> Option<String> {
        let first = *self.largest.first()?;
        if self.count == 1 {
            return Some(format!(
                "once: {} on {}",
                span_text(first.1),
                utc_minute_text(first.0)
            ));
        }
        let largest: Vec<String> = self
            .largest
            .iter()
            .enumerate()
            .map(|(i, (t, s))| {
                if i == 0 {
                    format!("longest {} on {}", span_text(*s), utc_minute_text(*t))
                } else {
                    let at = utc_minute_text(*t);
                    format!(
                        "{} on {}",
                        span_text(*s),
                        at.strip_suffix(" UTC").unwrap_or(&at)
                    )
                }
            })
            .collect();
        Some(format!(
            "{} on {}, {} in all; {}",
            times(self.count),
            words::count(self.days.len(), "day", "days"),
            span_text(self.total),
            largest.join(", ")
        ))
    }
}

/// "1 time", "80 times".
fn times(n: u64) -> String {
    format!("{n} {}", if n == 1 { "time" } else { "times" })
}

/// Seconds merged into episodes as they come: a second at most `gap` seconds after the last one extends its episode,
/// a later one (or an earlier one: the input is out of order) starts the next.
#[derive(Debug, Clone)]
pub struct Runs {
    gap: i64,
    /// The first and last second of the open episode.
    open: Option<(i64, i64)>,
    stats: EpisodeStats,
}

impl Runs {
    /// Episodes of seconds at most `gap` seconds apart (1: consecutive seconds only).
    pub fn new(gap: i64) -> Runs {
        Runs {
            gap: gap.max(1),
            open: None,
            stats: EpisodeStats::default(),
        }
    }

    /// The second `t` (seconds since 1970).
    pub fn second(&mut self, t: i64) {
        match self.open {
            Some((first, last)) if t >= last && t.saturating_sub(last) <= self.gap => {
                self.open = Some((first, t));
            }
            _ => {
                self.close();
                self.open = Some((t, t));
            }
        }
    }

    fn close(&mut self) {
        if let Some((first, last)) = self.open.take() {
            let seconds = u64::try_from(last.saturating_sub(first)).unwrap_or(0);
            self.stats
                .push(Timestamp::from_secs(first), seconds.saturating_add(1));
        }
    }

    /// The episodes, the open one closed.
    pub fn finish(mut self) -> EpisodeStats {
        self.close();
        self.stats
    }
}

/// An episode's part within `window` (I4): its start and its whole seconds, `None` when it lies outside.
pub fn within(
    start: Timestamp,
    end: Timestamp,
    window: (Timestamp, Timestamp),
) -> Option<(Timestamp, u64)> {
    let start = start.max(window.0);
    let end = end.min(window.1);
    (end >= start).then(|| {
        (
            start,
            u64::try_from(end.micros_since(start).div_euclid(1_000_000)).unwrap_or(0),
        )
    })
}

/// The cause and when evidence lines of `episodes` (the episodes a finding rests on), each cut to `window`, the top
/// lists measured in `quantity`. Without an episode: "not attributed: no stored episode covers these seconds" and
/// "no episode stored".
pub fn of_episodes<'a>(
    episodes: impl IntoIterator<Item = &'a super::workload_rules::EpisodeSummary>,
    quantity: Quantity,
    window: (Timestamp, Timestamp),
) -> [Evidence; 2] {
    let mut a = Attribution::default();
    let mut spans = EpisodeStats::default();
    for e in episodes {
        let Some((start, seconds)) = within(e.start, e.end, window) else {
            continue;
        };
        a.add(seconds as f64, &e.top, e.workload);
        spans.push(start, seconds);
    }
    let why_not = if spans.count() == 0 {
        "no stored episode covers these seconds"
    } else if quantity == Quantity::Network {
        "Perfy does not measure network use per program"
    } else if a.seconds() <= 0.0 {
        "the episodes have no duration"
    } else {
        "no program held 5 % or more of it in the episodes, or their programs were not recorded"
    };
    [
        Evidence::cause(a.line(quantity, why_not)),
        Evidence::when(
            spans
                .line()
                .unwrap_or_else(|| "no episode stored".to_owned()),
        ),
    ]
}

/// Puts the cause and when lines first among `evidence`, in that order (advisor.md §7).
pub fn put_first(evidence: &mut Vec<Evidence>, lines: [Evidence; 2]) {
    evidence.retain(|e| !matches!(e.source, Source::Cause | Source::When));
    evidence.splice(0..0, lines);
}

#[cfg(test)]
#[path = "cause_tests.rs"]
mod tests;
