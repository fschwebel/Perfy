//! The UI review gallery (`cargo xtask screenshots --gallery`): every page and the states that matter, in dark and
//! light, at 1280 × 800, 1920 × 1080, 2560 × 1440 at 150 %, 1024 × 768 and 960 × 1000 at 150 % (the minimum
//! width), rendered by the real eframe glow window over synthetic data only (`machine.rs`, built from the metric catalogue, and the M5.10 vendor-source fixture):
//! never this machine's data or the installed collector. Feeds are in memory; no pipe is opened.
//!
//! With `--readme` (`cargo xtask screenshots`), it renders the README images instead: eight pages
//! ([`README_SCENES`]), in a 1280 × 800 window (Advice 1280 × 1300, [`README_TALL`]) with the empty bottom cropped
//! ([`crop_empty_bottom`]), in one theme
//! (dark unless `--theme light`), times in UTC, written as `<out>/<page>-<theme>.png` without an index. eframe's `__screenshot` feature is never used: images come from
//! `ViewportCommand::Screenshot` and are encoded with the PNG encoder of the `image` crate already in the UI tree.
//!
//! Interactions (a menu open, a hover, a click, a zoom) are pointer events injected through
//! `eframe::App::raw_input_hook` (the real pointer's events are dropped), at positions found by AccessKit queries
//! on an identical `egui_kittest` harness of the same size and scale. Long pages are captured in parts by injected
//! wheel scrolls until the page stops moving.
//!
//! Writes `<out>/<page>-<state>-<theme>-<size>.png` (parts after the first: `<state>-p2`, ...) and
//! `<out>/images.tsv` (file, description).
//!
//! Usage: `gallery --out <dir> [--only <substring>]` or `gallery --readme --out <dir> [--theme dark|light]`

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![forbid(unsafe_code)]

#[path = "../../tests/common/docs.rs"]
mod docs;
mod labels;
mod machine;

use eframe::egui::{self, Event, Pos2, Vec2};
use eframe::icon_data::IconDataExt;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use perfy::ui::app::{App, AppConfig, Page};
use perfy::ui::format::NumberStyle;
use perfy::ui::pages::history::RangePreset;
use perfy::ui::prefs::Prefs;
use perfy::ui::source::session::{Feed, InlineFeed};
use perfy::ui::source::trace::TraceSource;
use perfy::ui::source::{DataSource, ErrorKind, SourceError, TopProcesses};
use perfy::ui::tz::TimeZone;
use perfy_model::identity::{EntityKey, SourceName};
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_model::time::{ManualClock, Timestamp};
use perfy_replay::trace::Trace;
use perfy_wire::ui::{
    CatalogReply, DiagnosticsReply, Gap, HelloAck, InventorySnapshot, Push, SeriesData,
    SeriesQuery, SeriesSelection, ServiceState, SourceEntry, StatusReply,
};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

/// A window size: file token, pixels, and scale (pixels per point).
struct Size {
    token: &'static str,
    px: [u32; 2],
    scale: f32,
}

impl Size {
    fn points(&self) -> Vec2 {
        egui::vec2(
            self.px[0] as f32 / self.scale,
            self.px[1] as f32 / self.scale,
        )
    }
}

const SIZES: [Size; 5] = [
    Size {
        token: "1280x800",
        px: [1280, 800],
        scale: 1.0,
    },
    Size {
        token: "1920x1080",
        px: [1920, 1080],
        scale: 1.0,
    },
    Size {
        token: "2560x1440s150",
        px: [2560, 1440],
        scale: 1.5,
    },
    Size {
        token: "1024x768",
        px: [1024, 768],
        scale: 1.0,
    },
    // The window's minimum width (640 points, `MIN_WINDOW_SIZE`) at 150 %, the geometry of the 0.1.798 audit
    // (LV-04, LV-05).
    Size {
        token: "960x1000s150",
        px: [960, 1000],
        scale: 1.5,
    },
];

const THEMES: [(egui::ThemePreference, &str); 2] = [
    (egui::ThemePreference::Dark, "dark"),
    (egui::ThemePreference::Light, "light"),
];

/// The window size of the README images (`--readme`); each image is then cropped to its content's height
/// ([`crop_empty_bottom`]). GitHub scales README images down to its text column, so a narrower window keeps the
/// text larger there.
const README_SIZES: [Size; 2] = [
    Size {
        token: "1280x800",
        px: [1280, 800],
        scale: 1.0,
    },
    Size {
        token: "1280x1300",
        px: [1280, 1300],
        scale: 1.0,
    },
];

/// The README pages drawn in the taller window ([`README_SIZES`]`[1]`): Advice, so that the image shows the free
/// fixes and the start of the first workload's advice (#205).
const README_TALL: [&str; 1] = ["advice"];

/// Whether the README image of `page` is taken at the size of index `size_i` of [`README_SIZES`].
fn readme_size_of(page: &str, size_i: usize) -> bool {
    README_TALL.contains(&page) == (size_i == 1)
}

/// Space kept under the last drawn row of a cropped README image, in pixels.
const README_MARGIN_PX: usize = 16;

/// The largest difference, per colour channel, between two pixels of the empty page: egui dithers what it paints,
/// and the light theme's empty rows differ from each other by one level here and there.
const README_DITHER: u8 = 1;

/// `image` without its empty bottom: the rows under the last row that differs from the empty page are dropped,
/// except [`README_MARGIN_PX`] of them. The empty page is the row above the bottom edge (side panel, its separator,
/// page background), not the edge itself, where the window draws the side panel's bottom border; a row that differs
/// from it by the dithering only ([`README_DITHER`]) is empty too. A page whose content reaches the bottom edge keeps
/// its height.
fn crop_empty_bottom(image: &egui::ColorImage) -> egui::ColorImage {
    let [w, h] = image.size;
    if w == 0 || h < 2 || image.pixels.len() != w * h {
        return image.clone();
    }
    let row = |y: usize| &image.pixels[y * w..(y + 1) * w];
    let empty = row(h - 2);
    let near = |a: &egui::Color32, b: &egui::Color32| {
        a.to_array()
            .iter()
            .zip(b.to_array())
            .all(|(x, y)| x.abs_diff(y) <= README_DITHER)
    };
    let last = (0..h - 1)
        .rev()
        .find(|&y| !row(y).iter().zip(empty).all(|(a, b)| near(a, b)))
        .unwrap_or(0);
    let keep = (last + 1 + README_MARGIN_PX).min(h);
    image.region_by_pixels([0, 0], [w, keep])
}

/// The README images (`--readme`), in README order: (page token, state token) of a scene, one image per main page,
/// written as `<page>-<theme>.png`.
const README_SCENES: [(&str, &str); 8] = [
    ("now", "full"),
    ("history", "full-1h-memory"),
    ("timeline", "full"),
    ("compare", "full-result"),
    ("components", "full"),
    ("advice", "full"),
    ("learn", "full"),
    ("settings", "full"),
];

/// How long the frames have stopped in the stale state, in µs.
const STALE_FOR_US: i64 = 30_000_000;

/// The agent's merged GPU status details of [`State::GpuFrozen`] and [`State::GpuUndated`], as the agent writes them
/// (`perfy_agent::gpus::merge_status`, `perfy_agent::gpu::stamp_status`). The gallery machine's discrete GPU is the
/// first of ADLX's list.
const FROZEN_DETAIL: &str = "adlx: Hung: the ADLX sample of GPU 0 is frozen: neither its timestamp nor its values \
                             changed for 3 reads in a row; its values are not sent";
const UNDATED_DETAIL: &str = "adlx: NotSupported: the driver does not advance the ADLX timestamp of GPU 0 while its \
                              values change; its values are sent without that check until the session reopens";

/// How long the ADLX values have stopped in [`State::GpuFrozen`], in seconds.
const FROZEN_FOR_S: i64 = 20;

/// The last samples of the second CCD's effective clocks flagged ESTIMATED in [`State::Estimated`].
const ESTIMATED_SAMPLES: usize = 5;

/// The CPU card's cell whose hover text says the value is estimated ([`State::Estimated`]).
const ESTIMATED_CELL: &str = "CPU CCD 1: Effective clock, mean / maximum";

/// Most parts of one scrolled page.
const MAX_PARTS: u32 = 8;

/// The data states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Every source, a game running, the advice and a comparison.
    Full,
    /// A new install: the collector runs, nothing stored yet.
    Empty,
    NotRunning,
    /// The service runs an older protocol than this window (Hello refused).
    Mismatch,
    /// The service runs a newer protocol than this window (Hello refused).
    MismatchNewer,
    /// Full data, but the frames stopped 30 s ago while the clock went on (a stalled collector).
    Stale,
    Denied,
    /// Connected with data, then the connection closed.
    Lost,
    /// No agent in this session for the last 10 minutes.
    NoAgent,
    /// The broker stopped 10 minutes ago.
    NoBroker,
    /// Seven days at one sample per minute.
    Week,
    /// Full data, but the process top-N answered as the production pipe does today (`Unsupported`).
    FullPipeV1,
    /// Full data on a laptop: the inventory lists a battery (DEC-168: Components has a Battery card).
    Laptop,
    /// Full data with the collector's own cost and a relabel after a classifier upgrade paused by the game (DEC-170).
    Relabel,
    /// Full data, but the driver repeats the same ADLX sample: the agent's merged GPU status is Degraded `Hung` with
    /// the ADLX part, given to `adlx`, `adl` and `nvml`, and the ADLX values stopped 20 s ago (item 309).
    GpuFrozen,
    /// Full data, but the driver does not advance the ADLX timestamp: the agent's merged GPU status is Degraded
    /// `NotSupported` with the ADLX part, the values still sent (item 309).
    GpuUndated,
    /// Full data, with the effective clocks of the second CCD's cores flagged ESTIMATED for the last seconds (the CPU
    /// provider's means over part of their logical processors, item 309).
    Estimated,
    /// Full data, with the SATA hard disk busy writing and its SMART wear not read yet (the first reading is due
    /// within 10 minutes), and removable and virtual drives the service lists but reads nothing from (item 369).
    Drives,
    /// Full data, with the last hour's Bottlenecks answer holding spans whose stored labels were not read, next to a
    /// plain gap, and a count of older spans left out (item 531, item 594).
    NotRead,
    /// Full data, without any sample from 10 to 13 minutes into the last hour (no data) and from 25 to 31 minutes,
    /// whose stored data the service could not read (item 585).
    ChartNotRead,
}

/// A user action, located on the kittest twin.
#[derive(Debug, Clone, Copy)]
enum Action {
    Click(&'static str),
    /// Opens a Know your PC lesson by its id, as a link to it does (DEC-174: a topic below the fold of the
    /// window cannot be clicked).
    Open(&'static str),
    /// Opens Measurements on its estimated wall power chart, as a click on Now's Power (estimated) tile does
    /// (DEC-214; the tile is below the fold of the smallest window).
    PowerChart,
    Hover(&'static str),
    /// Scrolls the page (wheel scrolls over it, as the captures do) until the node is in the window, then hovers it:
    /// a hover text below the fold of the window.
    HoverInView(&'static str),
    /// Hover inside the chart under the title.
    HoverChart(&'static str),
    /// Zoom (ctrl + wheel) by a factor inside the chart under the title.
    ZoomChart(&'static str, f32),
    /// Wait this many seconds.
    Pause(f64),
}

/// An injected input.
#[derive(Debug, Clone, Copy)]
enum Input {
    Click(Pos2),
    /// [`Action::Open`].
    Open(&'static str),
    /// [`Action::PowerChart`].
    PowerChart,
    Hover(Pos2),
    /// A wheel scroll by this many points at a position ([`Action::HoverInView`]).
    Scroll(Pos2, f32),
    Zoom(Pos2, f32),
    Pause(f64),
}

/// The most wheel scrolls [`Action::HoverInView`] makes to bring its node into the window.
const MAX_SCROLLS: u32 = 8;

struct Scene {
    page: Page,
    page_token: &'static str,
    state: State,
    state_token: &'static str,
    range: Option<RangePreset>,
    actions: &'static [Action],
    scroll: bool,
    /// Decimal comma instead of the default number style.
    comma: bool,
    /// A README image: Settings shows the preferences saved, as an installed window does.
    readme: bool,
    what: &'static str,
}

const fn scene(
    page: Page,
    page_token: &'static str,
    state: State,
    state_token: &'static str,
    what: &'static str,
) -> Scene {
    Scene {
        page,
        page_token,
        state,
        state_token,
        range: None,
        actions: &[],
        scroll: true,
        comma: false,
        readme: false,
        what,
    }
}

fn scenes() -> Vec<Scene> {
    use Page::*;
    use State::*;
    let mut v = vec![
        scene(
            Now,
            "now",
            Full,
            "full",
            "Now, full data: every source, 16 cores / 32 threads, 3 disks, 2 network adapters, 2 GPUs, a game with frame timing, process top-N",
        ),
        Scene {
            range: Some(RangePreset::Hour1),
            ..scene(
                History,
                "history",
                Full,
                "full",
                "Measurements, full data, range 1 h, default charts (CPU load draws 35 series: package, 2 CCDs, 32 threads)",
            )
        },
        scene(
            Compare,
            "compare",
            Full,
            "full",
            "Compare, before any comparison is asked for",
        ),
        Scene {
            actions: &[Action::Click("Compare the windows")],
            ..scene(
                Compare,
                "compare",
                Full,
                "full-result",
                "Compare after clicking 'Compare the windows' (synthetic reply for the windows asked: four metrics, comparable)",
            )
        },
        scene(
            Advice,
            "advice",
            Full,
            "full",
            "Advice, full advice document (setup checks, GAME and BUILD workloads, cross-workload item, events): the ranked list of the items to act on with its section chips, the groups collapsed",
        ),
        Scene {
            actions: &[
                // The lower row first: opening a row moves what is under it; at 150 % a click under an opened row was
                // seen to land beside its target (the cause is not known).
                Action::Click("Commit limit nearly reached while RAM was free"),
                Action::Click("BIOS update"),
                Action::Click("Evidence of BIOS update (3)"),
            ],
            ..scene(
                Advice,
                "advice",
                Full,
                "full-expanded",
                "Advice with the rows of D1 (its evidence open) and X.commit (its cause and episodes) expanded",
            )
        },
        Scene {
            actions: &[
                Action::Click("Gaming (2)"),
                Action::Click("Early signals (1)"),
                Action::Click("All good (1)"),
                Action::Click("Not enough data (1)"),
                Action::Click("Details"),
            ],
            ..scene(
                Advice,
                "advice",
                Full,
                "groups",
                "Advice filtered to Gaming, with the early signals, passing checks, waiting checks and details open",
            )
        },
        Scene {
            actions: &[
                Action::Click("BIOS update"),
                Action::Click("BIOS update: decline"),
                Action::Click("Declined (1)"),
            ],
            ..scene(
                Advice,
                "advice",
                Full,
                "declined",
                "Advice after declining D1 (BIOS update): out of the list and the count, under Declined with Undo",
            )
        },
        scene(
            About,
            "about",
            Full,
            "full",
            "About, every source Ok but the battery (a desktop), agent present, inventory",
        ),
        scene(
            About,
            "about",
            Relabel,
            "relabel",
            "About, Perfy's own cost while the relabel after a classifier upgrade is paused by a game",
        ),
        // The top of them only: the whole text is dozens of screens long.
        Scene {
            actions: &[Action::Click("Third-party notices")],
            scroll: false,
            ..scene(
                About,
                "about",
                Full,
                "full-notices",
                "About, the third-party notices opened with their button",
            )
        },
        scene(
            Learn,
            "learn",
            Full,
            "full",
            "Know your PC, the lessons of the gallery machine (a desktop AMD CPU with V-Cache on CCD 0)",
        ),
        Scene {
            actions: &[Action::Open("1.3"), Action::Click("More detail")],
            ..scene(
                Learn,
                "learn",
                Full,
                "lesson",
                "Know your PC, the V-Cache lesson with its More detail open",
            )
        },
        Scene {
            actions: &[Action::Open("2.2"), Action::Click("More detail")],
            ..scene(
                Learn,
                "learn",
                Full,
                "lesson-memory",
                "Know your PC, the memory speed lesson (vendor variants, a [general] branch) with More detail open",
            )
        },
        Scene {
            actions: &[Action::Click("Show all topics"), Action::Open("1.4")],
            ..scene(
                Learn,
                "learn",
                Full,
                "lesson-general",
                "Know your PC, a lesson for other hardware (Intel hybrid) in its general form",
            )
        },
        scene(Settings, "settings", Full, "full", "Settings, connected"),
        Scene {
            range: Some(RangePreset::Min15),
            ..scene(
                History,
                "history",
                Full,
                "full-15min",
                "Measurements, full data, range 15 min, default charts",
            )
        },
        Scene {
            range: Some(RangePreset::Hour1),
            actions: &[Action::Click("Is memory running out?")],
            ..scene(
                History,
                "history",
                Full,
                "full-1h-memory",
                "Measurements, full data, range 1 h, the view 'Is memory running out?'",
            )
        },
        Scene {
            range: Some(RangePreset::Hour1),
            actions: &[Action::Click("What limited my machine?")],
            ..scene(
                History,
                "history",
                Full,
                "full-1h-limited",
                "Measurements, full data, range 1 h, the view 'What limited my machine?' (the Bottlenecks lanes with the CPU, GPU, memory and disk load charts)",
            )
        },
        Scene {
            range: Some(RangePreset::Hour1),
            actions: &[Action::Click("Add series")],
            scroll: false,
            ..scene(
                History,
                "history",
                Full,
                "full-picker-open",
                "Measurements with the series picker (Add a chart) open",
            )
        },
        Scene {
            range: Some(RangePreset::Hour1),
            actions: &[Action::HoverChart("CPU load")],
            scroll: false,
            ..scene(
                History,
                "history",
                Full,
                "full-chart-hover",
                "Measurements with the pointer over the CPU load chart (cursor linked across charts)",
            )
        },
        Scene {
            range: Some(RangePreset::Hour1),
            actions: &[Action::PowerChart],
            scroll: false,
            ..scene(
                History,
                "history",
                Full,
                "full-power-chart",
                "Measurements opened on its estimated wall power chart, as a click on Now's Power (estimated) tile does: the chart added after the charts and scrolled into view (DEC-214)",
            )
        },
        // Item 297: Bottlenecks shows the range it shares with Measurements, here the hour of `timeline_hour`.
        Scene {
            range: Some(RangePreset::Hour1),
            actions: &[Action::Click("Bottlenecks lanes")],
            scroll: false,
            ..scene(
                Timeline,
                "timeline",
                Full,
                "full",
                "Bottlenecks, last hour: game, capped and build runs, episodes, sessions, a mark; the second in the middle explained",
            )
        },
        Scene {
            range: Some(RangePreset::Hour1),
            actions: &[
                Action::Click("Details: off"),
                Action::Click("Bottlenecks lanes"),
            ],
            scroll: false,
            ..scene(
                Timeline,
                "timeline",
                Full,
                "full-details",
                "Bottlenecks with Details on: the resource, score, tag and events lanes; the second in the middle explained",
            )
        },
        // Item 594: the look of item 531, a Not read span told apart from a gap, and the count left out.
        Scene {
            range: Some(RangePreset::Hour1),
            actions: &[Action::Click("Bottlenecks lanes")],
            scroll: false,
            ..scene(
                Timeline,
                "timeline",
                NotRead,
                "not-read",
                "Bottlenecks, last hour: a gap at the start, the 256 spans whose stored labels were not read that a service sends at most (253 of 1 s, then three wide ones, one of 5 min), and a count of older spans left out",
            )
        },
        Scene {
            range: Some(RangePreset::Hour1),
            actions: &[Action::Click("5 min"), Action::Click("Bottlenecks lanes")],
            scroll: false,
            ..scene(
                Timeline,
                "timeline",
                NotRead,
                "not-read-5min",
                "Bottlenecks over the answer with not-read spans, in 5 min strips: a strip whose seconds without a run are mostly not read is drawn Not read",
            )
        },
        Scene {
            range: Some(RangePreset::Hour1),
            actions: &[
                Action::Click("Details: off"),
                Action::Click("Bottlenecks lanes"),
            ],
            scroll: false,
            ..scene(
                Timeline,
                "timeline",
                NotRead,
                "not-read-details",
                "Bottlenecks with Details on, over the answer with not-read spans: the Not read parts in the lanes and the note under them",
            )
        },
        Scene {
            range: Some(RangePreset::Hour1),
            actions: &[Action::Click("What limited my machine?")],
            ..scene(
                History,
                "history",
                NotRead,
                "limited-not-read",
                "Measurements, range 1 h, the view 'What limited my machine?' over the answer with the 256 not-read spans a service sends at most: the Not recorded lane's Not read parts, named in the lane, and the count left out",
            )
        },
        // Item 585: the charts' Not read look, told apart from a gap of no data.
        Scene {
            range: Some(RangePreset::Hour1),
            ..scene(
                History,
                "history",
                ChartNotRead,
                "chart-not-read",
                "Measurements, range 1 h: 3 min with no data at 10 min, and 6 min at 25 min whose stored data do not decode, drawn Not read and counted apart",
            )
        },
        scene(
            Sessions,
            "sessions",
            Full,
            "full",
            "Sessions & events, last 24 h: game and build sessions newest first, the events of the range",
        ),
        scene(
            Components,
            "components",
            Full,
            "full",
            "Components, one row per component of this PC with its device, key values and support chip, all closed",
        ),
        Scene {
            actions: &[
                Action::Click("Component: CPU"),
                Action::Click("Component: BIOS and board"),
            ],
            ..scene(
                Components,
                "components",
                Full,
                "full-open",
                "Components with BIOS and board and CPU open: Details, Live values, What Perfy reads",
            )
        },
        Scene {
            actions: &[Action::Click("Component: Battery")],
            ..scene(
                Components,
                "components",
                Laptop,
                "laptop",
                "Components on a laptop: the Battery row open with the battery's inventory facts",
            )
        },
        Scene {
            actions: &[Action::Click("Component: BIOS and board")],
            ..scene(
                Components,
                "components",
                NoBroker,
                "no-broker",
                "Components with the broker not running: partial rows with their reasons, BIOS and board open",
            )
        },
        scene(
            Components,
            "components",
            Empty,
            "empty",
            "Components on a new install (no inventory yet)",
        ),
        scene(
            Components,
            "components",
            NotRunning,
            "not-running",
            "Components when the collector is not running",
        ),
        Scene {
            range: Some(RangePreset::Min15),
            actions: &[Action::ZoomChart("CPU load", 3.0)],
            scroll: false,
            ..scene(
                History,
                "history",
                Full,
                "zoom-5min",
                "Measurements, range 15 min zoomed 3x to about 5 min (ctrl + wheel over the CPU load chart; axes linked)",
            )
        },
        scene(
            Now,
            "now",
            Empty,
            "empty",
            "Now on a new install: collector running, no series yet",
        ),
        scene(
            History,
            "history",
            Empty,
            "empty",
            "Measurements on a new install",
        ),
        scene(
            Compare,
            "compare",
            Empty,
            "empty",
            "Compare on a new install",
        ),
        scene(
            Advice,
            "advice",
            Empty,
            "empty",
            "Advice on a new install (empty advice document)",
        ),
        scene(
            About,
            "about",
            Empty,
            "empty",
            "About on a new install (sources Ok, no samples, no inventory yet)",
        ),
        scene(
            Settings,
            "settings",
            Empty,
            "empty",
            "Settings on a new install",
        ),
        scene(
            Now,
            "now",
            NotRunning,
            "collector-not-running",
            "Now when the collector service is not running (never connected)",
        ),
        scene(
            History,
            "history",
            NotRunning,
            "collector-not-running",
            "Measurements when the collector is not running",
        ),
        scene(
            Compare,
            "compare",
            NotRunning,
            "collector-not-running",
            "Compare when the collector is not running",
        ),
        scene(
            Advice,
            "advice",
            NotRunning,
            "collector-not-running",
            "Advice when the collector is not running",
        ),
        scene(
            About,
            "about",
            NotRunning,
            "collector-not-running",
            "About when the collector is not running",
        ),
        scene(
            Settings,
            "settings",
            NotRunning,
            "collector-not-running",
            "Settings when the collector is not running",
        ),
        scene(
            Now,
            "now",
            Mismatch,
            "protocol-mismatch",
            "Now when the Perfy service is older than this window (Hello refused)",
        ),
        scene(
            Now,
            "now",
            MismatchNewer,
            "protocol-mismatch-service-newer",
            "Now when the Perfy service is newer than this window (Hello refused)",
        ),
        scene(
            Now,
            "now",
            Stale,
            "stale",
            "Now, full data, with no frame for the last 30 s while the clock goes on (values demoted with their age)",
        ),
        scene(
            Settings,
            "settings",
            Mismatch,
            "protocol-mismatch",
            "Settings with a protocol mismatch",
        ),
        scene(
            Now,
            "now",
            Denied,
            "access-denied",
            "Now when the pipe denies this account (not a Perfy reader)",
        ),
        Scene {
            actions: &[Action::Pause(2.5)],
            ..scene(
                Now,
                "now",
                Lost,
                "connection-lost",
                "Now after the connection closed: the last data stays, banner on top",
            )
        },
        Scene {
            range: Some(RangePreset::Hour1),
            actions: &[Action::Pause(2.5)],
            ..scene(
                History,
                "history",
                Lost,
                "connection-lost",
                "Measurements loaded, then the connection closed",
            )
        },
        scene(
            Now,
            "now",
            NoAgent,
            "no-agent",
            "Now with no agent in this session for 10 min (ADLX, ADL, Kraken and session values stale)",
        ),
        scene(
            About,
            "about",
            NoAgent,
            "no-agent",
            "About with no agent: the 'Start Perfy agent' offer",
        ),
        Scene {
            actions: &[Action::Hover("Start Perfy agent")],
            scroll: false,
            ..scene(
                About,
                "about",
                NoAgent,
                "no-agent-start-tooltip",
                "About, pointer over 'Start Perfy agent' (tooltip)",
            )
        },
        scene(
            Now,
            "now",
            NoBroker,
            "no-broker",
            "Now with the broker stopped 10 min ago (Ryzen Master SDK and PawnIO values stale)",
        ),
        scene(
            About,
            "about",
            NoBroker,
            "no-broker",
            "About with the broker not running",
        ),
        scene(
            Now,
            "now",
            GpuFrozen,
            "gpu-frozen",
            "Now while the driver repeats the same ADLX sample (ADLX values withheld for 20 s): the GPU card's line says so",
        ),
        scene(
            About,
            "about",
            GpuFrozen,
            "gpu-frozen",
            "About with a frozen ADLX sample: ADLX Degraded with what happens, ADL and NVML Ok with ADLX's part headed by its name",
        ),
        Scene {
            actions: &[Action::Click("Component: GPU")],
            ..scene(
                Components,
                "components",
                GpuFrozen,
                "gpu-frozen",
                "Components with a frozen ADLX sample, the GPU row open: its sources and the support line",
            )
        },
        scene(
            Now,
            "now",
            GpuUndated,
            "gpu-undated",
            "Now while the driver does not advance the ADLX timestamp (values still sent): the GPU rows read Ok",
        ),
        scene(
            About,
            "about",
            GpuUndated,
            "gpu-undated",
            "About with an ADLX timestamp the driver does not keep: every GPU source Ok, ADLX with its note",
        ),
        Scene {
            actions: &[Action::Click("Component: GPU")],
            ..scene(
                Components,
                "components",
                GpuUndated,
                "gpu-undated",
                "Components with an ADLX timestamp the driver does not keep, the GPU row open: Supported, the note line",
            )
        },
        scene(
            Now,
            "now",
            Drives,
            "drives",
            "Now with the hard disk busy, its SMART readings not in the replayed minutes, and drives that are not connected: the Disks card's state and gone-devices line stay inside the card",
        ),
        Scene {
            actions: &[Action::HoverInView(ESTIMATED_CELL)],
            scroll: false,
            ..scene(
                Now,
                "now",
                Estimated,
                "value-estimated",
                "Now with the second CCD's effective clock estimated (part of its logical processors had no reading): the hover text says so",
            )
        },
        Scene {
            range: Some(RangePreset::Day7),
            ..scene(
                History,
                "history",
                Week,
                "7days",
                "Measurements, range 7 days over a week at 1 sample/min, nightly sleep gaps and one service stop",
            )
        },
        Scene {
            range: Some(RangePreset::Day7),
            actions: &[Action::HoverChart("CPU load")],
            scroll: false,
            ..scene(
                History,
                "history",
                Week,
                "7days-chart-hover",
                "Measurements 7 days with the pointer over the CPU load chart",
            )
        },
        Scene {
            range: Some(RangePreset::Day1),
            actions: &[Action::Click("Whole history overview")],
            scroll: false,
            ..scene(
                History,
                "history",
                Week,
                "24h-whole-history",
                "Measurements, range 24 h, the whole history (a week at 1 sample/min) open under the range row",
            )
        },
        scene(
            Now,
            "now",
            FullPipeV1,
            "full-pipe-v1",
            "Now, full data, with the process top-N answered as the production UI pipe v1 does today (Unsupported): no foreground application, no process table",
        ),
        Scene {
            comma: true,
            ..scene(
                Now,
                "now",
                Full,
                "full-decimal-comma",
                "Now, full data, number style set to decimal comma (Settings)",
            )
        },
        Scene {
            comma: true,
            range: Some(RangePreset::Hour1),
            ..scene(
                History,
                "history",
                Full,
                "full-decimal-comma",
                "Measurements, full data, range 1 h, decimal comma",
            )
        },
    ];
    v.dedup_by(|a, b| a.page_token == b.page_token && a.state_token == b.state_token);
    v
}

/// The data every state is built from (built once).
struct Data {
    live: Trace,
    week: Trace,
    week_gaps: Vec<Gap>,
    /// The zone the window shows times in.
    zone: TimeZone,
}

/// A source that never connects.
struct Unreachable(SourceError);

impl DataSource for Unreachable {
    fn describe(&self) -> String {
        "pipe".to_owned()
    }
    fn connect(&mut self) -> Result<HelloAck, SourceError> {
        Err(self.0.clone())
    }
    fn disconnect(&mut self) {}
    fn status(&mut self) -> Result<StatusReply, SourceError> {
        Err(self.0.clone())
    }
    fn diagnostics(&mut self) -> Result<DiagnosticsReply, SourceError> {
        Err(self.0.clone())
    }
    fn catalog(&mut self, _epoch: u64) -> Result<CatalogReply, SourceError> {
        Err(self.0.clone())
    }
    fn inventory(&mut self) -> Result<Option<InventorySnapshot>, SourceError> {
        Err(self.0.clone())
    }
    fn query_series(&mut self, _query: &SeriesQuery) -> Result<SeriesData, SourceError> {
        Err(self.0.clone())
    }
    fn subscribe(&mut self, _selection: SeriesSelection) -> Result<u64, SourceError> {
        Err(self.0.clone())
    }
    fn next_push(&mut self, _timeout: Duration) -> Result<Option<(u64, Push)>, SourceError> {
        Err(self.0.clone())
    }
    fn top_processes(&mut self) -> Result<Option<TopProcesses>, SourceError> {
        Err(self.0.clone())
    }
    fn advice(
        &mut self,
        _at: Option<Timestamp>,
    ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
        Err(self.0.clone())
    }
    fn compare(
        &mut self,
        _request: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
        Err(self.0.clone())
    }
}

/// A trace source described as the service pipe (as the window shows it in production); with `drop_at`, its
/// connection closes at that instant.
struct Served {
    inner: TraceSource,
    /// When the connection closes.
    drop_at: Option<std::time::Instant>,
    dropped: bool,
    /// Answers the process top-N as the production pipe source does (`Unsupported`).
    pipe_v1: bool,
    /// The metric of each label series answered from the hour (item 282, `labels::extend`).
    labels: std::collections::BTreeMap<perfy_model::identity::SeriesId, String>,
    /// The Bottlenecks answer with not-read spans of [`State::NotRead`]; without it, [`timeline_hour`].
    not_read: Option<NotReadAnswer>,
}

impl Served {
    fn new(inner: TraceSource) -> Served {
        Served {
            inner,
            drop_at: None,
            dropped: false,
            pipe_v1: false,
            labels: std::collections::BTreeMap::new(),
            not_read: None,
        }
    }
}

impl DataSource for Served {
    fn describe(&self) -> String {
        format!("pipe {}", perfy_ipc::name::UI_PIPE)
    }
    fn connect(&mut self) -> Result<HelloAck, SourceError> {
        if self.dropped {
            return Err(SourceError::new(
                ErrorKind::NotRunning,
                "the pipe does not exist (os error 2)",
            ));
        }
        self.inner.connect()
    }
    fn disconnect(&mut self) {
        self.inner.disconnect();
    }
    fn status(&mut self) -> Result<StatusReply, SourceError> {
        self.inner.status()
    }
    fn diagnostics(&mut self) -> Result<DiagnosticsReply, SourceError> {
        self.inner.diagnostics().map(with_service_figures)
    }
    /// The machine's catalogue with the label series of the hour (item 282) added, under an epoch of its own.
    fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError> {
        let CatalogReply::Full {
            epoch: base,
            mut series,
        } = self.inner.catalog(u64::MAX)?
        else {
            return self.inner.catalog(epoch);
        };
        let ours = base + u64::from(labels::ID0);
        if epoch == ours {
            return Ok(CatalogReply::Unchanged { epoch });
        }
        self.labels = labels::extend(&mut series);
        Ok(CatalogReply::Full {
            epoch: ours,
            series,
        })
    }
    fn inventory(&mut self) -> Result<Option<InventorySnapshot>, SourceError> {
        self.inner.inventory()
    }
    fn query_series(&mut self, query: &SeriesQuery) -> Result<SeriesData, SourceError> {
        if labels::ours(query, &self.labels) {
            return Ok(labels::answer(query, &self.labels).0);
        }
        self.inner.query_series(query)
    }
    /// Item 585: the trace's not-read spans ([`State::ChartNotRead`]); none for the label series of the hour.
    fn query_series_not_read(
        &mut self,
        query: &SeriesQuery,
    ) -> Result<perfy_wire::ui::SeriesDataNotRead, SourceError> {
        if labels::ours(query, &self.labels) {
            let data = labels::answer(query, &self.labels).0;
            return Ok(perfy::ui::source::without_not_read(query, data));
        }
        self.inner.query_series_not_read(query)
    }
    /// The power estimate's energy (Now's "Today", History's and Sessions' energy): without it the trait's default
    /// answered "unsupported" and the README's Now image read "Today: not available".
    fn query_series_means(
        &mut self,
        query: &SeriesQuery,
    ) -> Result<(SeriesData, perfy::ui::source::ColumnMeans), SourceError> {
        if labels::ours(query, &self.labels) {
            let (data, means) = labels::answer(query, &self.labels);
            return Ok((data, perfy::ui::source::ColumnMeans::means_only(means)));
        }
        self.inner.query_series_means(query)
    }
    fn subscribe(&mut self, selection: SeriesSelection) -> Result<u64, SourceError> {
        self.inner.subscribe(selection)
    }
    fn next_push(&mut self, timeout: Duration) -> Result<Option<(u64, Push)>, SourceError> {
        if self
            .drop_at
            .is_some_and(|at| std::time::Instant::now() >= at)
        {
            self.drop_at = None;
            self.dropped = true;
            return Err(SourceError::new(
                ErrorKind::Closed,
                "the pipe has been ended (os error 109)",
            ));
        }
        self.inner.next_push(timeout)
    }
    fn top_processes(&mut self) -> Result<Option<TopProcesses>, SourceError> {
        if self.pipe_v1 {
            // What the production pipe source answers today (wire v1 has no process message).
            return Err(SourceError::new(
                ErrorKind::Unsupported,
                "TopProcesses is not part of UI pipe v1",
            ));
        }
        self.inner.top_processes()
    }
    fn advice(
        &mut self,
        at: Option<Timestamp>,
    ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
        self.inner.advice(at)
    }
    fn compare(
        &mut self,
        request: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
        self.inner.compare(request)?;
        Ok(comparison_for(request))
    }
    fn timeline(
        &mut self,
        _: &perfy_wire::timeline::TimelineRequest,
    ) -> Result<perfy_wire::timeline::TimelineReply, SourceError> {
        Ok(self
            .not_read
            .as_ref()
            .map_or_else(timeline_hour, |a| a.reply.clone()))
    }
    fn timeline_not_read(
        &mut self,
        request: &perfy_wire::timeline::TimelineRequest,
    ) -> Result<perfy_wire::timeline::TimelineNotRead, SourceError> {
        let reply = self.timeline(request)?;
        let (not_read, not_read_left_out) = self
            .not_read
            .as_ref()
            .map_or((Vec::new(), 0), |a| (a.spans.clone(), a.left_out));
        Ok(perfy_wire::timeline::TimelineNotRead {
            reply,
            not_read,
            not_read_left_out,
        })
    }
    fn explain(
        &mut self,
        at: Timestamp,
    ) -> Result<perfy_wire::timeline::ExplainReply, SourceError> {
        Ok(explain_gpu(at))
    }
    fn sessions(
        &mut self,
        request: &perfy_wire::sessions::SessionsRequest,
    ) -> Result<perfy_wire::sessions::SessionsReply, SourceError> {
        Ok(sessions_day(request))
    }
    fn settings(&mut self) -> Result<perfy_wire::settings::SettingsReply, SourceError> {
        self.inner.settings()
    }
    fn set_retention(
        &mut self,
        choice: perfy_model::retention::Choice,
    ) -> Result<perfy_wire::settings::SettingsReply, SourceError> {
        self.inner.set_retention(choice)
    }
    fn set_recording(
        &mut self,
        on: bool,
    ) -> Result<perfy_wire::settings::SettingsReply, SourceError> {
        self.inner.set_recording(on)
    }
    fn health(&mut self) -> Result<perfy_wire::health::HealthReply, SourceError> {
        Ok(perfy_wire::health::HealthReply {
            pages: Some(perfy_wire::health::PageCounts {
                page_size: 4096,
                page_count: 300_000,
                freelist_count: 1200,
            }),
            analytics: Some(perfy_wire::health::AnalyticsCounters {
                queued: 86_400,
                dropped: 0,
                written: 86_400,
                errors: 0,
                foreground_refused: 0,
                targets_refused: 0,
            }),
            frame_timing: Some(perfy_wire::health::FrameTimingCounters {
                targets_gone: 2,
                unconfirmed: 0,
                session_stop_failures: 0,
            }),
            disk_full: false,
            store_error: false,
        })
    }
}

/// The comparison the collector would answer to `request`, from synthetic sessions: its filter and windows are
/// the request's, both windows were classified by the same version (comparable), and the change is the memory
/// speed of the Advice reply's change event (4800 to 6000 MT/s): frame rates rise a little, the CPU runs warmer.
fn comparison_for(
    request: &perfy_wire::advice::CompareRequest,
) -> perfy_wire::advice::CompareReply {
    use perfy_wire::advice::{CompareReply, EstimateLine, LimiterPair, Line, MetricLine, SideLine};
    let filter = match (&request.label, request.workload) {
        (Some(l), _) => format!("perfy run label {:?}", l.as_str()),
        (None, Some(code)) => perfy_analyze::workload::Workload::from_code(code).map_or_else(
            || format!("workload {code} sessions"),
            |w| format!("{} sessions", w.name()),
        ),
        (None, None) => "all workload sessions".to_owned(),
    };
    let est = |n, mean, lo, hi| EstimateLine {
        n,
        mean,
        lo: Some(lo),
        hi: Some(hi),
    };
    let metric = |name: &str, unit: &str, better, a, b, diff| MetricLine {
        name: Line(name.to_owned()),
        unit: Line(unit.to_owned()),
        higher_better: better,
        a: Some(a),
        b: Some(b),
        diff: Some(diff),
    };
    let side = |name: &str, from, to, units, seconds| SideLine {
        name: Line(name.to_owned()),
        from,
        to,
        units,
        seconds,
    };
    CompareReply {
        filter: Line(filter),
        a: side("A", request.a_from, request.a_to, 6, 21_600),
        b: side("B", request.b_from, request.b_to, 7, 25_200),
        metrics: vec![
            metric(
                "frame rate p50",
                "fps",
                Some(true),
                est(6, 128.4, 126.9, 129.8),
                est(7, 136.9, 135.2, 138.4),
                est(0, 8.5, 6.3, 10.7),
            ),
            metric(
                "frame rate p1",
                "fps",
                Some(true),
                est(6, 88.2, 85.1, 91.0),
                est(7, 95.6, 92.8, 98.3),
                est(0, 7.4, 3.6, 11.2),
            ),
            metric(
                "CPU temperature (Tctl)",
                "°C",
                None,
                est(6, 74.1, 73.5, 74.7),
                est(7, 75.0, 74.4, 75.6),
                est(0, 0.9, 0.1, 1.7),
            ),
            metric(
                "unit length",
                "s",
                None,
                est(6, 3600.0, 3240.0, 3960.0),
                est(7, 3600.0, 3300.0, 3900.0),
                est(0, 0.0, -460.0, 460.0),
            ),
        ],
        limiters: vec![
            LimiterPair {
                name: Line("GPU 1002:7550".to_owned()),
                a: 0.652,
                b: 0.688,
            },
            LimiterPair {
                name: Line("CPU_1T".to_owned()),
                a: 0.104,
                b: 0.071,
            },
        ],
        warnings: Vec::new(),
        not_checked: vec![Line("coolant temperature (not measured)".to_owned())],
    }
}

/// The trace source's diagnostics with the figures only a service has (a trace has no database or process): a
/// database of 30 days (the 300 000 pages of 4 KiB of the Health reply, about 2.8 bytes per stored sample), the
/// collector at about 0.2 % of the 32 logical processors with a 42 MiB working set, the last stage committed a
/// second ago.
fn with_service_figures(mut d: DiagnosticsReply) -> DiagnosticsReply {
    d.db_bytes = 300_000 * 4096;
    d.wal_bytes = 4 * 1024 * 1024;
    d.quick_check = perfy_wire::ui::QuickCheck::Ok;
    d.last_stage_commit = end().checked_add_micros(-1_000_000);
    d.process_cpu_time_us = d.uptime_us * 32 * 21 / 10_000;
    d.working_set_bytes = 42 * 1024 * 1024;
    d.private_bytes = 33 * 1024 * 1024;
    d.stored_samples = 412_563_840;
    d.stored_sample_bytes = 1_151_053_000;
    d
}

/// Workload codes (perfy-analyze `Workload`).
const GAME: u8 = 2;
const BUILD: u8 = 3;

/// The last hour of the full state on the Timeline: a game limited by the GPU (the middle of the range), capped
/// by V-Sync, then a mark and a build limited by the CPU, then the game again, capped by V-Sync as on Now.
fn timeline_hour() -> perfy_wire::timeline::TimelineReply {
    use perfy_wire::advice::{EventKind, EventLine, Line, Share};
    use perfy_wire::timeline::*;
    let t = |s: i64| Timestamp::from_secs(machine::END_S - i64::from(machine::LIVE_S) + s);
    let n = |x: &str| Name::cut(x).expect("name");
    let run =
        |a: i64, b: i64, st: LabelState, lim: Option<&str>, w: Option<u8>, c: f32| TimelineRun {
            from: t(a),
            to: t(b),
            seconds: u32::try_from(b - a).expect("short run"),
            state: st,
            limiter: lim.map(n),
            also_on: Vec::new(),
            workload: w,
            confidence: Some(c),
            reason: None,
            tags: Vec::new(),
        };
    let share = |x: &str, v: f32| Share {
        name: Line::cut(x),
        share: v,
    };
    let gpu = "GPU 1002:7550";
    let mut game = run(420, 2100, LabelState::Limited, Some(gpu), Some(GAME), 0.86);
    game.also_on = vec![n("VRAM 1002:7550")];
    game.reason = Some(n("DOMINANT_MAX"));
    let capped = |a, b| {
        let mut r = run(a, b, LabelState::Capped, None, Some(GAME), 0.8);
        r.reason = Some(n("CAPPED_VSYNC"));
        r
    };
    TimelineReply {
        from: t(0),
        to: t(3600),
        per: TimelinePer::Second,
        workload: None,
        runs: vec![
            run(0, 300, LabelState::Idle, None, None, 0.75),
            run(300, 420, LabelState::Unconstrained, None, Some(GAME), 0.7),
            game,
            capped(2100, 2460),
            run(
                2460,
                2580,
                LabelState::Limited,
                Some("VRAM 1002:7550"),
                Some(GAME),
                0.6,
            ),
            run(2580, 2650, LabelState::Idle, None, None, 0.75),
            run(
                2650,
                3300,
                LabelState::Limited,
                Some("CPU_ALL"),
                Some(BUILD),
                0.8,
            ),
            capped(3300, 3600),
        ],
        runs_left_out: 0,
        episodes: vec![
            EpisodeLine {
                start: t(420),
                end: t(2100),
                resource: n(gpu),
                sustained: true,
                confidence: 0.86,
                workload: Some(GAME),
                tags: Vec::new(),
                top: vec![share("game.exe", 0.91)],
            },
            EpisodeLine {
                start: t(2650),
                end: t(3300),
                resource: n("CPU_ALL"),
                sustained: true,
                confidence: 0.8,
                workload: Some(BUILD),
                tags: Vec::new(),
                top: vec![share("cl.exe", 0.27)],
            },
        ],
        episodes_left_out: 0,
        sessions: vec![
            SessionLine {
                start: t(300),
                end: t(2580),
                workload: GAME,
                seconds: 2280,
                limiters: vec![
                    NameSeconds {
                        name: n(gpu),
                        seconds: 1680,
                    },
                    NameSeconds {
                        name: n("VRAM 1002:7550"),
                        seconds: 120,
                    },
                ],
                top: vec![share("game.exe", 0.91)],
                fps_p50: Some(142.0),
                fps_p1: Some(97.0),
            },
            SessionLine {
                start: t(2650),
                end: t(3300),
                workload: BUILD,
                seconds: 650,
                limiters: vec![NameSeconds {
                    name: n("CPU_ALL"),
                    seconds: 650,
                }],
                top: vec![share("cl.exe", 0.27)],
                fps_p50: None,
                fps_p1: None,
            },
            SessionLine {
                start: t(3300),
                end: t(3600),
                workload: GAME,
                seconds: 300,
                limiters: Vec::new(),
                top: vec![share("game.exe", 0.9)],
                fps_p50: Some(60.0),
                fps_p1: Some(55.0),
            },
        ],
        sessions_left_out: 0,
        events: vec![EventLine {
            at: t(2640),
            kind: EventKind::Annotation,
            text: Line::cut("mark build-start"),
        }],
        notes: Vec::new(),
    }
}

/// The hole of [`State::ChartNotRead`], seconds into the last hour: no sample, no data.
const CHART_HOLE_S: (i64, i64) = (600, 780);

/// The span of [`State::ChartNotRead`] whose stored data the service could not read, seconds into the last hour.
const CHART_NOT_READ_S: (i64, i64) = (1500, 1860);

/// [`full_source`] of [`State::ChartNotRead`] (item 585): `live` without any sample in [`CHART_HOLE_S`] and
/// [`CHART_NOT_READ_S`], every series with a span not read over the second, as a service of protocol 11 answers a
/// stored block that does not decode.
fn chart_not_read_source(mut live: Trace) -> TraceSource {
    let t = |s: i64| Timestamp::from_secs(machine::END_S - i64::from(machine::LIVE_S) + s);
    let inside = |at: Timestamp, (a, b): (i64, i64)| at >= t(a) && at < t(b);
    for f in &mut live.frames {
        if inside(f.tick, CHART_HOLE_S) || inside(f.tick, CHART_NOT_READ_S) {
            f.samples.clear();
        }
    }
    let span = perfy_wire::timeline::NotReadSpan {
        from: t(CHART_NOT_READ_S.0),
        to: t(CHART_NOT_READ_S.1),
        cause: perfy_wire::timeline::NotReadCause::Undecodable,
    };
    let ids: Vec<_> = live.header.series.iter().map(|s| s.id).collect();
    ids.into_iter()
        .fold(full_source(live), |s, id| s.with_series_not_read(id, span))
}

/// The Bottlenecks answer of [`State::NotRead`] (item 594).
struct NotReadAnswer {
    reply: perfy_wire::timeline::TimelineReply,
    spans: Vec<perfy_wire::timeline::NotReadSpan>,
    left_out: u32,
}

/// Older not-read spans the service left out in [`State::NotRead`]. A service counts them only past its cap
/// ([`perfy_wire::timeline::MAX_NOT_READ`] spans, the newest, sent), so the answer holds a full list.
const NOT_READ_LEFT_OUT: u32 = 12;

/// The short spans of [`State::NotRead`] before its three wide ones: 1 s each, every 4 s from 400 s, so that the
/// answer holds the full list a service sends with a count left out.
const NOT_READ_SHORT: i64 = perfy_wire::timeline::MAX_NOT_READ as i64 - 3;

/// [`timeline_hour`] with the stored labels of [`perfy_wire::timeline::MAX_NOT_READ`] spans not read, the most a
/// service sends, and a plain gap: the idle run of the first 5 minutes is not stored (a gap, where the older spans
/// left out would lie); 253 spans of 1 s every 4 s from 400 s (a block that does not decode, cut into seconds by the
/// runs between them), then 1500 to 1800 s (5 min, a block that does not decode), 2460 to 2580 s (2 min, a block in
/// quarantine, the whole run of the VRAM limit) and 3300 to 3390 s (90 s) have no run although labels were stored.
fn timeline_not_read_hour() -> NotReadAnswer {
    use perfy_wire::timeline::{NotReadCause, NotReadSpan, TimelineRun};
    let t = |s: i64| Timestamp::from_secs(machine::END_S - i64::from(machine::LIVE_S) + s);
    let secs = |a: Timestamp, b: Timestamp| {
        u32::try_from(b.micros_since(a) / 1_000_000).expect("short run")
    };
    let spans: Vec<NotReadSpan> = (0..NOT_READ_SHORT)
        .map(|k| (400 + 4 * k, 401 + 4 * k, NotReadCause::Undecodable))
        .chain([
            (1500, 1800, NotReadCause::Undecodable),
            (2460, 2580, NotReadCause::Quarantined),
            (3300, 3390, NotReadCause::Undecodable),
        ])
        .map(|(a, b, cause)| NotReadSpan {
            from: t(a),
            to: t(b),
            cause,
        })
        .collect();
    let mut reply = timeline_hour();
    // The gap: the first run is not there.
    reply.runs.remove(0);
    let cut = |runs: Vec<TimelineRun>, span: &NotReadSpan| -> Vec<TimelineRun> {
        let mut out = Vec::new();
        for run in runs {
            if run.to <= span.from || run.from >= span.to {
                out.push(run);
                continue;
            }
            if run.from < span.from {
                let mut head = run.clone();
                head.to = span.from;
                head.seconds = secs(head.from, head.to);
                out.push(head);
            }
            if run.to > span.to {
                let mut tail = run;
                tail.from = span.to;
                tail.seconds = secs(tail.from, tail.to);
                out.push(tail);
            }
        }
        out
    };
    for span in &spans {
        reply.runs = cut(std::mem::take(&mut reply.runs), span);
    }
    NotReadAnswer {
        reply,
        spans,
        left_out: NOT_READ_LEFT_OUT,
    }
}

/// The sessions and events of the last 24 hours (Sessions & events), newest first as the service sends them;
/// the sessions of the last hour are those of `timeline_hour`.
fn sessions_day(
    request: &perfy_wire::sessions::SessionsRequest,
) -> perfy_wire::sessions::SessionsReply {
    use perfy_wire::advice::{EventKind, EventLine, Line, Share};
    use perfy_wire::sessions::{Peak, SessionSummary, SessionsReply, StateSeconds};
    use perfy_wire::timeline::{LabelState, Name, NameSeconds};
    let h = machine::END_S - 3_600;
    let t = |s: i64| Timestamp::from_secs(h + s);
    let n = |x: &str| Name::cut(x).expect("name");
    let share = |x: &str, v: f32| Share {
        name: Line::cut(x),
        share: v,
    };
    let gpu = "GPU 1002:7550";
    let state = |state, seconds| StateSeconds { state, seconds };
    let lim = |x: &str, seconds| NameSeconds {
        name: n(x),
        seconds,
    };
    let peak = |x: &str, score| Peak { name: n(x), score };
    let sessions = vec![
        SessionSummary {
            start: t(3_300),
            end: t(3_600),
            workload: GAME,
            seconds: 300,
            states: vec![state(LabelState::Capped, 300)],
            limiters: Vec::new(),
            peaks: vec![peak(gpu, 0.71)],
            top: vec![share("game.exe", 0.9)],
            fps_p50: Some(60.0),
            fps_p1: Some(55.0),
        },
        SessionSummary {
            start: t(2_650),
            end: t(3_300),
            workload: BUILD,
            seconds: 650,
            states: vec![state(LabelState::Limited, 650)],
            limiters: vec![lim("CPU_ALL", 650)],
            peaks: vec![peak("CPU_ALL", 0.93)],
            top: vec![share("cl.exe", 0.27)],
            fps_p50: None,
            fps_p1: None,
        },
        SessionSummary {
            start: t(300),
            end: t(2_580),
            workload: GAME,
            seconds: 2_280,
            states: vec![
                state(LabelState::Limited, 1_800),
                state(LabelState::Capped, 360),
                state(LabelState::Unconstrained, 120),
            ],
            limiters: vec![lim(gpu, 1_680), lim("VRAM 1002:7550", 120)],
            peaks: vec![peak(gpu, 0.97), peak("VRAM 1002:7550", 0.71)],
            top: vec![share("game.exe", 0.91)],
            fps_p50: Some(142.0),
            fps_p1: Some(97.0),
        },
        SessionSummary {
            start: t(-14_400),
            end: t(-10_800),
            workload: BUILD,
            seconds: 3_600,
            states: vec![
                state(LabelState::Limited, 2_900),
                state(LabelState::Unconstrained, 700),
            ],
            limiters: vec![lim("CPU_ALL", 2_900)],
            peaks: vec![peak("CPU_ALL", 0.95)],
            top: vec![share("rustc.exe", 0.41), share("link.exe", 0.12)],
            fps_p50: None,
            fps_p1: None,
        },
    ];
    // Earlier days of the week: one session each, so that the list reads as a week.
    let earlier = |day: i64, workload, from: i64, seconds: i64, lim_name: &str, top: &str| {
        let start = t(-day * 86_400 + from);
        SessionSummary {
            start,
            end: Timestamp::from_micros(start.micros() + seconds * 1_000_000),
            workload,
            seconds: u32::try_from(seconds).expect("short session"),
            states: vec![state(
                LabelState::Limited,
                u32::try_from(seconds * 3 / 4).expect("short session"),
            )],
            limiters: vec![lim(
                lim_name,
                u32::try_from(seconds * 3 / 4).expect("short session"),
            )],
            peaks: vec![peak(lim_name, 0.9)],
            top: vec![share(top, 0.6)],
            fps_p50: (workload == GAME).then_some(118.0),
            fps_p1: (workload == GAME).then_some(81.0),
        }
    };
    let mut sessions = sessions;
    sessions.extend([
        earlier(1, GAME, -7_200, 5_400, gpu, "game.exe"),
        earlier(2, BUILD, -3_600, 1_800, "CPU_ALL", "cl.exe"),
        earlier(3, GAME, -10_800, 7_200, gpu, "game.exe"),
        earlier(5, BUILD, -20_000, 2_400, "CPU_ALL", "rustc.exe"),
    ]);
    sessions.retain(|x| x.start >= request.from && x.end <= request.to);
    let event = |at, kind, text: &str| EventLine {
        at: t(at),
        kind,
        text: Line::cut(text),
    };
    SessionsReply {
        from: request.from,
        to: request.to,
        workload: request.workload,
        sessions: sessions
            .into_iter()
            .filter(|x| request.workload.is_none_or(|w| w == x.workload))
            .collect(),
        sessions_left_out: 0,
        events: vec![
            event(2_640, EventKind::Annotation, "mark build-start"),
            event(-9_000, EventKind::Wake, "the PC woke up"),
            event(-9_600, EventKind::Sleep, "the PC went to sleep"),
        ],
        events_left_out: 0,
        notes: Vec::new(),
    }
}

/// The Explain trace of a second of the GPU-limited game run.
fn explain_gpu(at: Timestamp) -> perfy_wire::timeline::ExplainReply {
    perfy_wire::timeline::ExplainReply {
        at,
        from: at.checked_add_micros(-300_000_000).unwrap_or(at),
        lines: [
            "state LIMITED, dominant GPU[0], reason DOMINANT_MAX, confidence 0.86 (High), workload GAME",
            "idle gate: ACTIVE",
            "  [x] foreground thread 0.92 >= 0.5",
            "  [x] g 0.97 >= 0.15",
            "resources:",
            "  GPU[0]: raw 0.960, S~ 0.940, ON (up 89, down 0), coverage 0.92, onsets 1",
            "    g = max(3D, Compute) = 0.970; ramp 0.85..0.97 [MS] -> 1.000",
            "  VRAM[0]: raw 0.710, S~ 0.660, ON, caused GPU[0]",
            "  CPU_1T: raw 0.420, S~ 0.400, OFF (up 0, down 120), coverage 1.00, onsets 0",
            "  CPU_ALL: raw 0.000, S~ 0.000, OFF (up 0, down 300), coverage 0.80, onsets 0",
            "confidence: coverage 0.92, margin 0.27, f 1.0 -> 0.86",
        ]
        .iter()
        .map(|l| perfy_wire::advice::Line((*l).to_owned()))
        .collect(),
    }
}

fn end() -> Timestamp {
    Timestamp::from_secs(machine::END_S)
}

/// Every source of `trace`, Ok except those in `down`.
fn status_of(trace: &Trace, down: &[(&str, ReasonCode, &str)], no_agent: bool) -> StatusReply {
    let mut sources: BTreeSet<String> = trace
        .header
        .series
        .iter()
        .map(|s| s.desc.key.source.as_str().to_owned())
        .collect();
    for (s, _, _) in down {
        sources.insert((*s).to_owned());
    }
    StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: no_agent,
        sources: sources
            .into_iter()
            .map(|s| {
                let status = down.iter().find(|(d, _, _)| *d == s).map_or(
                    SourceStatus::Ok,
                    |(_, reason, detail)| SourceStatus::Unavailable {
                        reason: *reason,
                        detail: (*detail).to_owned(),
                    },
                );
                SourceEntry {
                    source: SourceName::new(&s).unwrap_or_else(|e| panic!("source {s}: {e:?}")),
                    status,
                }
            })
            .collect(),
    }
}

/// `trace` without the samples of `sources` in its last `seconds`.
fn silence(mut trace: Trace, sources: &[&str], seconds: i64) -> Trace {
    let ids: BTreeSet<_> = trace
        .header
        .series
        .iter()
        .filter(|s| sources.contains(&s.desc.key.source.as_str()))
        .map(|s| s.id)
        .collect();
    let from = end()
        .checked_add_micros(-seconds * 1_000_000)
        .unwrap_or(end());
    for f in trace.frames.iter_mut().filter(|f| f.tick >= from) {
        f.samples.retain(|(id, _)| !ids.contains(id));
    }
    trace
}

/// The history and recording settings of the images (#87, #88): All, recording on, and the history profile of the
/// options document (section 2) on a PC on half of the time.
fn history_settings() -> perfy_wire::settings::SettingsReply {
    perfy_wire::settings::SettingsReply {
        choice: perfy_model::retention::Choice::KeepSummaries,
        pending: None,
        recording: perfy_wire::settings::Recording::On,
        error: None,
        profile: perfy_wire::settings::MeasuredProfile {
            raw_bytes_per_day: Some(27_050_000),
            minute_bytes_per_day: Some(1_800_000),
            hour_bytes_per_day: Some(100_000),
            rest_bytes_per_day: Some(50_000),
            overhead_permille: Some(1130),
            recording_permille: Some(490),
            observed_days: 15,
        },
    }
}

/// Every source of the trace Ok, and the battery source without a battery, as the service reports a desktop (#121,
/// DEC-167: the sources summary counts it apart).
fn full_status(trace: &Trace) -> StatusReply {
    status_of(trace, &[("battery", ReasonCode::NotPresent, "")], false)
}

/// `status` with the agent's merged GPU status Degraded `reason` with `detail` on each of the agent's GPU sources
/// (`adlx`, `adl`, `nvml`), as the collector gives it to all three; the sources it lacks are added.
fn with_gpu_status(mut status: StatusReply, reason: ReasonCode, detail: &str) -> StatusReply {
    let merged = SourceStatus::Degraded {
        reason,
        detail: detail.to_owned(),
    };
    for id in ["adlx", "adl", "nvml"] {
        status.sources.retain(|e| e.source.as_str() != id);
        status.sources.push(SourceEntry {
            source: SourceName::new(id).unwrap_or_else(|e| panic!("source {id}: {e:?}")),
            status: merged.clone(),
        });
    }
    status
}

/// `trace` with the last [`ESTIMATED_SAMPLES`] samples of the second CCD's effective clocks flagged ESTIMATED: the
/// CPU provider's means over part of a core's logical processors when one had no reading (item 309).
fn estimated(mut trace: Trace) -> Trace {
    let ccd1 = EntityKey::cpu_ccd(0, 1);
    let ids: BTreeSet<_> = trace
        .header
        .series
        .iter()
        .filter(|s| {
            s.desc.key.metric.as_str() == "cpu.freq.effective"
                && s.desc.key.source.as_str() == "pdh-cpu"
                && s.desc.key.entity.as_str().starts_with(ccd1.as_str())
        })
        .map(|s| s.id)
        .collect();
    assert!(!ids.is_empty(), "the second CCD's effective clocks");
    let from = trace.frames.len().saturating_sub(ESTIMATED_SAMPLES);
    for frame in &mut trace.frames[from..] {
        for (id, sample) in &mut frame.samples {
            if ids.contains(id) {
                sample.flags = perfy_model::frame::SampleFlags::ESTIMATED;
            }
        }
    }
    trace
}

/// The drives the service lists in [`State::Drives`] but reads nothing from (removable media, virtual disks; generic
/// names and serials).
const GONE_DRIVES: [(&str, &str); 6] = [
    ("USB Flash Drive 32GB", "0000000000000011"),
    ("USB Flash Drive 64GB", "0000000000000012"),
    ("SD Card Reader", "0000000000000013"),
    ("Virtual Disk 1", "0000000000000014"),
    ("Virtual Disk 2", "0000000000000015"),
    ("Portable SSD 1TB", "0000000000000016"),
];

/// The SATA hard disk's rates in [`State::Drives`]: busy, writing, in B/s, and its write latency in s.
const HDD_BUSY: [(&str, f64); 3] = [
    ("disk.busy", 0.583),
    ("disk.write.bytes", 113.8e6),
    ("disk.write.latency", 0.0041),
];

/// The span of the live ring the window received in [`State::Drives`], in seconds: a window opened a few minutes
/// ago (the service replays about 10 minutes, LD-03), within which a SMART series read every 10 minutes is not late.
const DRIVES_RING_S: i64 = 600;

/// [`State::Drives`] (item 369): the last [`DRIVES_RING_S`] of `trace` with the SATA hard disk busy writing, its SMART
/// series without a sample (a window opened between two SMART readings: the source reads every 10 minutes and the
/// replayed minutes hold none, LD-02), and the drives of [`GONE_DRIVES`] catalogued with the hard disk's series but no
/// sample (not connected). Item 372 (BC-3078): it showed a `disk.wear` the hard disk does not offer beside SMART
/// series with samples, which the window no longer draws.
fn drives(mut trace: Trace) -> Trace {
    let from = end()
        .checked_add_micros(-DRIVES_RING_S * 1_000_000)
        .unwrap_or(end());
    trace.frames.retain(|f| f.tick >= from);
    let (model, serial, _, _) = machine::DISKS[2];
    let hdd =
        EntityKey::disk(model, serial).unwrap_or_else(|e| panic!("the hard disk's key: {e:?}"));
    let of_hdd: Vec<perfy_replay::trace::TraceSeries> = trace
        .header
        .series
        .iter()
        .filter(|s| s.desc.key.entity == hdd)
        .cloned()
        .collect();
    assert!(!of_hdd.is_empty(), "the hard disk's series");
    let smart: BTreeSet<_> = of_hdd
        .iter()
        .filter(|s| s.desc.key.source.as_str() == "ata")
        .map(|s| s.id)
        .collect();
    assert!(!smart.is_empty(), "the hard disk's SMART series");
    for frame in &mut trace.frames {
        frame.samples.retain(|(id, _)| !smart.contains(id));
        for (id, sample) in &mut frame.samples {
            let metric = of_hdd
                .iter()
                .find(|s| s.id == *id)
                .map(|s| s.desc.key.metric.as_str());
            if let Some((_, v)) = HDD_BUSY.iter().find(|(m, _)| Some(*m) == metric) {
                sample.value = Some(*v);
            }
        }
    }
    let mut next = trace
        .header
        .series
        .iter()
        .map(|s| s.id.0)
        .max()
        .unwrap_or(0);
    let mut added = Vec::new();
    let mut add = |series: perfy_replay::trace::TraceSeries| {
        next += 1;
        added.push(perfy_replay::trace::TraceSeries {
            id: perfy_model::identity::SeriesId(next),
            ..series
        });
    };
    for (model, serial) in GONE_DRIVES {
        let key = EntityKey::disk(model, serial).unwrap_or_else(|e| panic!("{model}: {e:?}"));
        for s in of_hdd
            .iter()
            .filter(|s| s.desc.key.source.as_str() != "ata")
        {
            let mut copy = s.clone();
            copy.desc.key.entity = key.clone();
            add(copy);
        }
    }
    trace.header.series.extend(added);
    trace
}

/// A source over `trace` with [`full_status`], this machine's inventory, the advice, a comparison and the history
/// settings.
fn full_source(trace: Trace) -> TraceSource {
    let status = full_status(&trace);
    TraceSource::new(trace)
        .with_live_span()
        .with_status(status)
        .with_inventory(machine::inventory())
        .with_advice(docs::advice_with_expo())
        .with_comparison(docs::comparison())
        .with_settings(history_settings())
}

/// [`full_source`] on a laptop: every source Ok and the inventory with one system battery, its chassis, lid and
/// Modern Standby (generic names, LAP-05 keys).
fn laptop_source(trace: Trace) -> TraceSource {
    let mut inventory = machine::inventory();
    for (k, v) in [
        ("battery.count", "1"),
        ("battery.0.name", "Laptop battery"),
        ("battery.0.maker", "Cell maker"),
        ("battery.0.kind", "system"),
        ("battery.0.chemistry", "LiP"),
        ("battery.0.design", "72.0 Wh"),
        ("battery.0.units", "mWh"),
        ("system.chassis", "notebook"),
        ("system.lid", "yes"),
        ("sleep.modern_standby", "yes"),
    ] {
        inventory.items.push(perfy_wire::ui::InventoryItem {
            key: perfy_wire::ui::InventoryKey::new(k).unwrap_or_else(|e| panic!("{k}: {e:?}")),
            value: v.to_owned(),
        });
    }
    let status = status_of(&trace, &[], false);
    TraceSource::new(trace)
        .with_live_span()
        .with_status(status)
        .with_inventory(inventory)
        .with_advice(docs::advice())
        .with_comparison(docs::comparison())
        .with_settings(history_settings())
}

fn empty_advice() -> perfy_wire::advice::AdviceReply {
    perfy_wire::advice::AdviceReply {
        at: end(),
        inventory_at: None,
        from: end()
            .checked_add_micros(-30 * 86_400_000_000)
            .unwrap_or(end()),
        to: end(),
        versions: vec![1],
        inputs: Vec::new(),
        day0: Vec::new(),
        workloads: Vec::new(),
        cross: Vec::new(),
        events: Vec::new(),
    }
}

fn feed(state: State, data: &Data) -> Box<dyn Feed> {
    let unreachable = |kind, detail: &str| -> Box<dyn Feed> {
        Box::new(InlineFeed::new(Unreachable(SourceError::new(kind, detail))))
    };
    const AGENT: [&str; 4] = ["adlx", "adl", "kraken", "agent"];
    const BROKER: [&str; 2] = ["rmsdk", "pawnio"];
    match state {
        State::Full => Box::new(InlineFeed::new(Served::new(full_source(data.live.clone())))),
        State::Relabel => Box::new(InlineFeed::new(Served::new(full_source(
            machine::live_hour_relabel(),
        )))),
        State::Laptop => Box::new(InlineFeed::new(Served::new(laptop_source(
            data.live.clone(),
        )))),
        State::FullPipeV1 => Box::new(InlineFeed::new(Served {
            pipe_v1: true,
            ..Served::new(full_source(data.live.clone()))
        })),
        State::Empty => {
            let mut empty = data.live.clone();
            let status = status_of(&empty, &[], false);
            empty.header.series.clear();
            empty.header.groups.clear();
            empty.frames.clear();
            empty.processes.clear();
            Box::new(InlineFeed::new(Served::new(
                TraceSource::new(empty)
                    .with_now(end())
                    .with_status(status)
                    .with_advice(empty_advice()),
            )))
        }
        State::NotRunning => unreachable(
            ErrorKind::NotRunning,
            "the pipe Perfy.Ui.v1 does not exist (os error 2)",
        ),
        // The refusal as the pipe client reports it (`SourceError::mismatch` reads its direction from it).
        State::Mismatch => unreachable(
            ErrorKind::ProtocolMismatch,
            &format!(
                "server error ProtocolMismatch: the server speaks protocol {}, build 0.9.0",
                perfy_wire::ui::PROTO_VERSION - 1
            ),
        ),
        State::MismatchNewer => unreachable(
            ErrorKind::ProtocolMismatch,
            &format!(
                "server error ProtocolMismatch: the server speaks protocol {}, build 9.0.0",
                perfy_wire::ui::PROTO_VERSION + 1
            ),
        ),
        State::Stale => Box::new(InlineFeed::new(Served::new(full_source(data.live.clone())))),
        State::Denied => unreachable(ErrorKind::Denied, "Access is denied. (os error 5)"),
        State::Lost => Box::new(InlineFeed::new(Served {
            drop_at: Some(std::time::Instant::now() + Duration::from_millis(2500)),
            ..Served::new(full_source(data.live.clone()))
        })),
        State::NoAgent => {
            let mut trace = silence(data.live.clone(), &AGENT, 600);
            for p in &mut trace.processes {
                p.data.foreground = None;
            }
            let down: Vec<_> = AGENT
                .iter()
                .map(|s| (*s, ReasonCode::NoAgentInSession, ""))
                .collect();
            let status = status_of(&trace, &down, true);
            Box::new(InlineFeed::new(Served::new(
                full_source(trace).with_status(status),
            )))
        }
        State::NoBroker => {
            let trace = silence(data.live.clone(), &BROKER, 600);
            let down: Vec<_> = BROKER
                .iter()
                .map(|s| {
                    (
                        *s,
                        ReasonCode::BrokerNotRunning,
                        "the broker service is not running",
                    )
                })
                .collect();
            let status = status_of(&trace, &down, false);
            Box::new(InlineFeed::new(Served::new(
                full_source(trace).with_status(status),
            )))
        }
        // The agent withholds a frozen sample's values until they change; the collector gives the agent's one GPU
        // status to each of its GPU sources.
        State::GpuFrozen => {
            let trace = silence(data.live.clone(), &["adlx"], FROZEN_FOR_S);
            let status = with_gpu_status(full_status(&trace), ReasonCode::Hung, FROZEN_DETAIL);
            Box::new(InlineFeed::new(Served::new(
                full_source(trace).with_status(status),
            )))
        }
        State::GpuUndated => {
            let trace = data.live.clone();
            let status = with_gpu_status(
                full_status(&trace),
                ReasonCode::NotSupported,
                UNDATED_DETAIL,
            );
            Box::new(InlineFeed::new(Served::new(
                full_source(trace).with_status(status),
            )))
        }
        State::Estimated => Box::new(InlineFeed::new(Served::new(full_source(estimated(
            data.live.clone(),
        ))))),
        State::Drives => Box::new(InlineFeed::new(Served::new(full_source(drives(
            data.live.clone(),
        ))))),
        State::ChartNotRead => Box::new(InlineFeed::new(Served::new(chart_not_read_source(
            data.live.clone(),
        )))),
        State::NotRead => Box::new(InlineFeed::new(Served {
            not_read: Some(timeline_not_read_hour()),
            ..Served::new(full_source(data.live.clone()))
        })),
        State::Week => {
            let mut source = TraceSource::new(data.week.clone())
                .with_inventory(machine::inventory())
                .with_advice(docs::advice());
            for s in &data.week.header.series {
                for g in &data.week_gaps {
                    source = source.with_gap(s.id, *g);
                }
            }
            Box::new(InlineFeed::new(Served::new(source)))
        }
    }
}

fn local() -> perfy::ui::local::FixedLocal {
    use perfy::ui::local::{AgentOffer, LocalFacts, NvmlState, RuntimeState};
    perfy::ui::local::FixedLocal::new(LocalFacts {
        agent: AgentOffer::Available,
        runtimes: vec![
            (
                perfy_model::amd_runtime::ADLX_DLL.to_owned(),
                RuntimeState::Audited("32.0.21030.2001".to_owned()),
            ),
            (
                perfy_model::amd_runtime::ADL_DLL.to_owned(),
                RuntimeState::Audited("32.0.21030.2001".to_owned()),
            ),
        ],
        nvml: NvmlState::Missing,
        pawnio: perfy::ui::local::PawnioCheck::opened(perfy_win::exposure::Exposure::NotExposed),
        hw: Default::default(),
        set_aside: Default::default(),
    })
}

/// How long before the last frame the window connected in [`State::Drives`], in µs: past the first seconds of a
/// connection ([`perfy::ui::tone::FIRST_READING_US`]), so that a drive without a reading is not connected rather than
/// awaited, and a SMART series says when it is read.
const DRIVES_CONNECTED_FOR_US: i64 = 15_000_000;

/// Once the window connected (the live ring replayed): in [`State::Drives`] the clock moves to the last frame, the
/// connection [`DRIVES_CONNECTED_FOR_US`] old.
fn after_connection(state: State, clock: &ManualClock) {
    if state == State::Drives {
        clock.advance_micros(DRIVES_CONNECTED_FOR_US);
    }
}

/// The app of `scene` over the gallery's data, and its clock, which [`after_connection`] moves.
fn build_app_with_clock(
    scene: &Scene,
    theme: egui::ThemePreference,
    data: &Data,
) -> (App, Arc<ManualClock>) {
    // The stale state: the clock is 30 s past the last frame. The drives state connects before the last frame.
    let clock = Arc::new(ManualClock::new(match scene.state {
        State::Stale => end().checked_add_micros(STALE_FOR_US).unwrap_or(end()),
        State::Drives => end()
            .checked_add_micros(-DRIVES_CONNECTED_FOR_US)
            .unwrap_or(end()),
        _ => end(),
    }));
    let mut app = App::new(AppConfig {
        feed: feed(scene.state, data),
        clock: clock.clone(),
        // A fixed zone (see `run`); never read from this machine.
        zone: data.zone.clone(),
        prefs_store: None,
        prefs: Prefs {
            theme,
            number_style: if scene.comma {
                NumberStyle::Comma
            } else {
                Prefs::default().number_style
            },
        },
        local: Box::new(local()),
        endpoint: Some(perfy::ui::source::pipe::Endpoint::service()),
        reconnector: None,
    });
    if let Some(range) = scene.range {
        app.set_history_range(range);
    }
    if scene.readme {
        app.show_prefs_as_saved();
    }
    // DEC-144: the gallery machine's power supply is set, so that Now, History and Sessions show the estimate.
    app.set_power_setting(perfy::ui::prefs::PowerSetting {
        psu: perfy::ui::prefs::PsuChoice::Certified {
            certification: perfy_model::power::Certification::Plus80(
                perfy_model::power::Tier::Gold,
            ),
            rated_w: 850,
        },
        price_per_kwh: Some(0.25),
        price_unit: "EUR".to_owned(),
    });
    // The window opens on Now and replays the live ring; the page is opened once that is done (as a user would),
    // so that History's first query ends at the latest sample.
    app.page = Page::Now;
    (app, clock)
}

/// Finds the positions of the scene's actions on a kittest twin of the same size and scale.
fn locate(
    scene: &Scene,
    size: &Size,
    theme: egui::ThemePreference,
    data: &Data,
) -> Result<Vec<Input>, String> {
    if scene.actions.iter().all(|a| matches!(a, Action::Pause(_))) {
        return Ok(scene
            .actions
            .iter()
            .filter_map(|a| match a {
                Action::Pause(s) => Some(Input::Pause(*s)),
                _ => None,
            })
            .collect());
    }
    twin(scene, size, theme, data).map(|(_, inputs)| inputs)
}

/// Draws `app` over the whole window, as eframe 0.37.0 does (`Context::run_ui`: a root `Ui` over the viewport's
/// rectangle). egui_kittest draws a `build_ui_state` app in a frame with an outer margin of 8 points (egui_kittest
/// 0.37.0, `AppKind::run_ui`): a twin drawn there had 16 points less room each way than the window and stood 8 points
/// in, so that a row that wraps (the View row, which "Add series" ends since item 296) wrapped before another item,
/// and a click located on the twin chose another option in the window (BC-2973).
fn whole_window(ui: &mut egui::Ui, app: &mut App) {
    let window = ui.ctx().viewport_rect();
    ui.scope_builder(egui::UiBuilder::new().max_rect(window), |ui| app.ui(ui));
}

/// A kittest twin of the scene at `size`, after its actions, with the inputs that performed them. The app is drawn
/// over the whole harness ([`whole_window`]), so that the twin's positions are the window's.
fn twin(
    scene: &Scene,
    size: &Size,
    theme: egui::ThemePreference,
    data: &Data,
) -> Result<(Harness<'static, App>, Vec<Input>), String> {
    let points = size.points();
    let (app, clock) = build_app_with_clock(scene, theme, data);
    let mut h = Harness::builder()
        .with_size(points)
        .with_pixels_per_point(size.scale)
        .with_os(egui::os::OperatingSystem::Windows)
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(whole_window, app);
    h.run_steps(20);
    after_connection(scene.state, &clock);
    if scene.readme {
        h.state_mut().dismiss_support_for_screenshots();
    }
    h.state_mut().page = scene.page;
    h.run_steps(20);
    let mut inputs = Vec::new();
    for action in scene.actions {
        let label = match action {
            Action::Click(l)
            | Action::Hover(l)
            | Action::HoverInView(l)
            | Action::HoverChart(l)
            | Action::ZoomChart(l, _) => *l,
            Action::Pause(s) => {
                inputs.push(Input::Pause(*s));
                continue;
            }
            Action::Open(id) => {
                h.state_mut().open_lesson(id);
                h.run_steps(20);
                inputs.push(Input::Open(id));
                continue;
            }
            Action::PowerChart => {
                h.state_mut().open_power_chart();
                h.run_steps(20);
                inputs.push(Input::PowerChart);
                continue;
            }
        };
        if let Action::HoverInView(_) = action {
            // Wheel scrolls over the page, as the captures scroll, until the node's bottom is in the window.
            for _ in 0..MAX_SCROLLS {
                let bottom = h
                    .query_all_by_label(label)
                    .next()
                    .map(|n| n.rect().bottom())
                    .ok_or_else(|| format!("no node labelled {label:?}"))?;
                let below = bottom - points.y * 0.8;
                if below <= 0.0 {
                    break;
                }
                let input = Input::Scroll(
                    egui::pos2(points.x * 0.6, points.y * 0.55),
                    -below.min(points.y * 0.7),
                );
                for events in input_frames(input) {
                    for e in events {
                        h.event(e);
                    }
                    h.run_steps(1);
                }
                h.run_steps(60);
                inputs.push(input);
            }
        }
        let rect = match action {
            Action::HoverChart(_) | Action::ZoomChart(..) => {
                h.query_all_by_label_contains(label).next()
            }
            _ => h.query_all_by_label(label).next(),
        }
        .map(|n| n.rect())
        .ok_or_else(|| format!("no node labelled {label:?}"))?;
        let in_chart = egui::pos2(
            rect.left() + (points.x - rect.left()) * 0.55,
            rect.bottom() + 95.0,
        );
        let input = match action {
            Action::Click(_) => Input::Click(rect.center()),
            Action::Hover(_) | Action::HoverInView(_) => Input::Hover(rect.center()),
            Action::HoverChart(_) => Input::Hover(in_chart),
            Action::ZoomChart(_, f) => Input::Zoom(in_chart, *f),
            Action::Pause(s) => Input::Pause(*s),
            Action::Open(id) => Input::Open(id),
            Action::PowerChart => Input::PowerChart,
        };
        for events in input_frames(input) {
            for e in events {
                h.event(e);
            }
            h.run_steps(1);
        }
        h.run_steps(20);
        inputs.push(input);
    }
    // As the capture (`Step::Act`): no keyboard focus.
    if release_focus(&h.ctx) {
        h.run_steps(FOCUS_RELEASE_FRAMES as usize);
    }
    Ok((h, inputs))
}

/// The frames the gallery waits after it released the keyboard focus, before a capture.
const FOCUS_RELEASE_FRAMES: u32 = 6;

/// Releases the keyboard focus a scene's clicks gave a widget; returns whether one had it. Item 347: a click on
/// Bottlenecks' lanes gives them the focus, drawn as an outline around them, and whether a later frame takes it away
/// depends on timing, so that two of six renders of `timeline-full` showed the outline. The captures show no
/// keyboard focus.
fn release_focus(ctx: &egui::Context) -> bool {
    ctx.memory_mut(|m| match m.focused() {
        Some(id) => {
            m.surrender_focus(id);
            true
        }
        None => false,
    })
}

/// The events of an input, frame by frame.
fn input_frames(input: Input) -> Vec<Vec<Event>> {
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    match input {
        Input::Click(p) => vec![
            vec![Event::PointerMoved(p)],
            vec![button(p, true)],
            vec![button(p, false)],
            vec![Event::PointerGone],
        ],
        Input::Hover(p) => vec![vec![Event::PointerMoved(p)]],
        Input::Scroll(p, dy) => vec![
            vec![
                Event::PointerMoved(p),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, dy),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            vec![Event::PointerGone],
        ],
        Input::Zoom(p, f) => vec![
            vec![Event::PointerMoved(p)],
            vec![Event::Zoom(f)],
            vec![Event::PointerGone],
        ],
        Input::Pause(_) | Input::Open(_) | Input::PowerChart => Vec::new(),
    }
}

/// One image to take.
struct Job {
    scene: usize,
    size: usize,
    theme: usize,
    inputs: Vec<Input>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Start,
    /// Waiting until a time (seconds of egui input time) and a frame count, then going to the next step.
    Wait(f64, u32, &'static str),
    /// Injecting input `i`, frame `k`.
    /// Opening the scene's page.
    Page,
    Act(usize, usize),
    Shoot(u32),
    Awaiting(u32),
    ScrollDone(u32),
    Done,
}

struct Gallery {
    data: Data,
    scenes: Vec<Scene>,
    jobs: Vec<Job>,
    job: usize,
    app: Option<App>,
    /// The clock of `app`, which [`after_connection`] moves.
    clock: Option<Arc<ManualClock>>,
    step: Step,
    next_after_wait: Step,
    events: Vec<Event>,
    current_size: Option<usize>,
    previous: Option<Arc<egui::ColorImage>>,
    /// The image the screenshot callback delivers (egui 0.37: `Context::request_screenshot`).
    shot: Shot,
    out: PathBuf,
    written: Vec<(String, String)>,
    notes: Vec<String>,
    sink: Outcome,
    /// The sizes the jobs index ([`SIZES`] or [`README_SIZES`]).
    sizes: &'static [Size],
    /// README images: named `<page>-<theme>.png`.
    readme: bool,
}

type Outcome = Arc<std::sync::Mutex<Option<Result<(Vec<(String, String)>, Vec<String>), String>>>>;

/// Where the screenshot callback leaves the image for the next frame.
type Shot = Arc<std::sync::Mutex<Option<Arc<egui::ColorImage>>>>;

impl Gallery {
    fn wait(&mut self, ctx: &egui::Context, seconds: f64, frames: u32, then: Step) {
        let now = ctx.input(|i| i.time);
        self.step = Step::Wait(now + seconds, frames, "");
        self.next_after_wait = then;
    }

    fn file(&self, part: u32) -> (String, String) {
        let job = &self.jobs[self.job];
        let scene = &self.scenes[job.scene];
        let state = if part > 1 {
            format!("{}-p{part}", scene.state_token)
        } else {
            scene.state_token.to_owned()
        };
        let name = if self.readme {
            format!("{}-{}.png", scene.page_token, THEMES[job.theme].1)
        } else {
            format!(
                "{}-{}-{}-{}.png",
                scene.page_token, state, THEMES[job.theme].1, self.sizes[job.size].token
            )
        };
        let size = &self.sizes[job.size];
        let what = format!(
            "{}; {} theme; {} px at {} % scale{}",
            scene.what,
            THEMES[job.theme].1,
            format_args!("{}x{}", size.px[0], size.px[1]),
            (size.scale * 100.0).round(),
            if part > 1 {
                format!("; part {part} (scrolled)")
            } else {
                String::new()
            }
        );
        (name, what)
    }

    fn save(&mut self, part: u32, image: &egui::ColorImage) -> Result<(), String> {
        let (name, what) = self.file(part);
        let size = &self.sizes[self.jobs[self.job].size];
        if image.size != [size.px[0] as usize, size.px[1] as usize] {
            self.notes.push(format!(
                "{name}: captured {}x{} instead of {}x{}",
                image.size[0], image.size[1], size.px[0], size.px[1]
            ));
        }
        let cropped;
        let image = if self.readme {
            cropped = crop_empty_bottom(image);
            &cropped
        } else {
            image
        };
        let icon = egui::IconData {
            rgba: image.as_raw().to_vec(),
            width: u32::try_from(image.size[0]).map_err(|e| e.to_string())?,
            height: u32::try_from(image.size[1]).map_err(|e| e.to_string())?,
        };
        let png = icon.to_png_bytes()?;
        let path = self.out.join(&name);
        std::fs::write(&path, png).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("wrote {name}");
        self.written.push((name, what));
        Ok(())
    }

    fn advance(
        &mut self,
        ctx: &egui::Context,
        shot: Option<Arc<egui::ColorImage>>,
    ) -> Result<(), String> {
        match self.step {
            Step::Start => {
                if self.job >= self.jobs.len() {
                    self.step = Step::Done;
                    return Ok(());
                }
                let (scene, size, theme) = {
                    let j = &self.jobs[self.job];
                    (j.scene, j.size, j.theme)
                };
                // A resize is converted to pixels with the zoom in force in the frame that sends it, and a zoom
                // change takes effect at the next frame; a new app also sets its own zoom (the text size) in its
                // first frame. Sent with the new app, the taller Advice image came out 1.5 times too large on a
                // 150 % display (#205). The resize is sent without an app, once the gallery's zoom gives the size's
                // scale, and the app is built after it.
                if self.current_size != Some(size) {
                    self.app = None;
                    if (ctx.pixels_per_point() - self.sizes[size].scale).abs() > 0.01 {
                        self.wait(ctx, 0.1, 2, Step::Start);
                        return Ok(());
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                        self.sizes[size].points(),
                    ));
                    self.current_size = Some(size);
                    self.wait(ctx, 1.2, 20, Step::Start);
                    return Ok(());
                }
                let (app, clock) =
                    build_app_with_clock(&self.scenes[scene], THEMES[theme].0, &self.data);
                self.app = Some(app);
                self.clock = Some(clock);
                self.previous = None;
                // A fresh window state: no scroll offset, plot bounds or open popup of the previous image.
                ctx.memory_mut(|m| {
                    let options = m.options.clone();
                    *m = egui::Memory::default();
                    m.options = options;
                });
                self.events.push(Event::PointerGone);
                // The window already has the job's size (sent above, before the app was built).
                self.wait(ctx, 0.6, 20, Step::Page);
            }
            Step::Page => {
                let page = self.scenes[self.jobs[self.job].scene].page;
                if let Some(clock) = &self.clock {
                    after_connection(self.scenes[self.jobs[self.job].scene].state, clock);
                }
                let readme = self.readme;
                if let Some(app) = self.app.as_mut() {
                    if readme {
                        // The README images show no support line on Now (Components keeps the assessment).
                        app.dismiss_support_for_screenshots();
                    }
                    app.page = page;
                }
                self.wait(ctx, 0.8, 20, Step::Act(0, 0));
            }
            Step::Wait(until, frames, _) => {
                if frames > 0 {
                    self.step = Step::Wait(until, frames - 1, "");
                } else if ctx.input(|i| i.time) >= until {
                    self.step = self.next_after_wait;
                }
            }
            Step::Act(i, k) => {
                let inputs = &self.jobs[self.job].inputs;
                match inputs.get(i).copied() {
                    // Item 347: the capture shows no keyboard focus, whatever the timing of the frames after a click.
                    None if release_focus(ctx) => {
                        self.wait(ctx, 0.3, FOCUS_RELEASE_FRAMES, Step::Shoot(1));
                    }
                    None => self.step = Step::Shoot(1),
                    Some(input) => {
                        if let (Input::Open(id), 0, Some(app)) = (input, k, self.app.as_mut()) {
                            app.open_lesson(id);
                        }
                        if let (Input::PowerChart, 0, Some(app)) = (input, k, self.app.as_mut()) {
                            app.open_power_chart();
                        }
                        let frames = input_frames(input);
                        match frames.get(k) {
                            Some(events) => {
                                self.events.extend(events.iter().cloned());
                                self.step = Step::Act(i, k + 1);
                            }
                            None => {
                                let delay = match input {
                                    Input::Hover(_) => 1.4,
                                    Input::Pause(s) => s,
                                    _ => 0.9,
                                };
                                self.wait(ctx, delay, 10, Step::Act(i + 1, 0));
                            }
                        }
                    }
                }
            }
            Step::Shoot(part) => {
                let slot = Arc::clone(&self.shot);
                let repaint = ctx.clone();
                ctx.request_screenshot(move |image| {
                    if let Ok(mut slot) = slot.lock() {
                        *slot = Some(image);
                    }
                    repaint.request_repaint();
                });
                self.step = Step::Awaiting(part);
            }
            Step::Awaiting(part) => {
                if let Some(image) = shot {
                    let same = self
                        .previous
                        .as_ref()
                        .is_some_and(|p| p.pixels == image.pixels);
                    let scroll = self.scenes[self.jobs[self.job].scene].scroll;
                    if same {
                        self.next_job();
                    } else {
                        self.save(part, &image)?;
                        self.previous = Some(image);
                        if scroll && part < MAX_PARTS {
                            let points = self.sizes[self.jobs[self.job].size].points();
                            let centre = egui::pos2(points.x * 0.6, points.y * 0.55);
                            self.events.push(Event::PointerMoved(centre));
                            self.events.push(Event::MouseWheel {
                                unit: egui::MouseWheelUnit::Point,
                                delta: egui::vec2(0.0, -(points.y * 0.7)),
                                phase: egui::TouchPhase::Move,
                                source: egui::MouseWheelSource::Unknown,
                                modifiers: egui::Modifiers::NONE,
                            });
                            self.wait(ctx, 0.9, 20, Step::ScrollDone(part + 1));
                        } else {
                            self.next_job();
                        }
                    }
                }
            }
            Step::ScrollDone(part) => {
                self.events.push(Event::PointerGone);
                self.wait(ctx, 0.3, 6, Step::Shoot(part));
            }
            Step::Done => {}
        }
        Ok(())
    }

    fn next_job(&mut self) {
        self.job += 1;
        self.step = Step::Start;
    }
}

impl eframe::App for Gallery {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // The real pointer never reaches the pages: only injected input does.
        raw_input.events.retain(|e| {
            !matches!(
                e,
                Event::PointerMoved(_)
                    | Event::MouseMoved(_)
                    | Event::PointerButton { .. }
                    | Event::PointerGone
                    | Event::MouseWheel { .. }
                    | Event::Zoom(_)
                    | Event::Touch { .. }
                    | Event::Key { .. }
                    | Event::Text(_)
            )
        });
        raw_input.events.append(&mut self.events);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let native = ctx.native_pixels_per_point().unwrap_or(1.0);
        let scale = self
            .jobs
            .get(self.job)
            .map_or(1.0, |j| self.sizes[j.size].scale);
        if (ctx.zoom_factor() - scale / native).abs() > f32::EPSILON {
            ctx.set_zoom_factor(scale / native);
        }
        let shot = self.shot.lock().ok().and_then(|mut slot| slot.take());
        if let Err(e) = self.advance(&ctx, shot) {
            self.notes.push(format!("error: {e}"));
            self.step = Step::Done;
        }
        if let Some(app) = self.app.as_mut() {
            app.ui(ui);
        }
        if self.step == Step::Done {
            if let Ok(mut slot) = self.sink.lock() {
                *slot = Some(Ok((self.written.clone(), self.notes.clone())));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint();
    }
}

struct Args {
    out: PathBuf,
    only: Option<String>,
    /// The README images instead of the gallery, in this theme (index in [`THEMES`]).
    readme: Option<usize>,
}

fn parse() -> Result<Args, String> {
    let mut out = None;
    let mut only = None;
    let mut readme = false;
    let mut theme = 0;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--out" => out = args.next().map(PathBuf::from),
            "--only" => only = args.next(),
            "--readme" => readme = true,
            "--theme" => {
                let name = args.next().unwrap_or_default();
                theme = THEMES
                    .iter()
                    .position(|(_, t)| *t == name)
                    .ok_or("--theme takes dark or light")?;
            }
            _ => return Err(format!("unknown argument {a:?}")),
        }
    }
    if readme && only.is_some() {
        return Err("--only is for the gallery".to_owned());
    }
    Ok(Args {
        out: out.ok_or("--out is required")?,
        only,
        readme: readme.then_some(theme),
    })
}

/// The README scenes in README order, each captured without scrolling.
fn readme_scenes() -> Result<Vec<Scene>, String> {
    let mut all = scenes();
    README_SCENES
        .iter()
        .map(|(page, state)| {
            let i = all
                .iter()
                .position(|s| s.page_token == *page && s.state_token == *state)
                .ok_or_else(|| format!("no gallery scene {page}-{state}"))?;
            Ok(Scene {
                scroll: false,
                readme: true,
                ..all.swap_remove(i)
            })
        })
        .collect()
}

fn run(args: Args) -> Result<(), String> {
    // The gallery is a developer tool run from a terminal: its refusal is a line, never a box.
    perfy::ui::check_environment(
        std::env::var_os(perfy::ui::GL_LIBRARY_OVERRIDE).is_some(),
        true,
    )
    .map_err(|e| e.message)?;
    std::fs::create_dir_all(&args.out).map_err(|e| format!("{}: {e}", args.out.display()))?;
    let live = machine::live_hour();
    let (week, week_gaps) = machine::week();
    let data = Data {
        live,
        week,
        week_gaps,
        // Published README images show UTC; the review gallery a Central European zone (UTC+1/+2), as in the UI
        // tests.
        zone: if args.readme.is_some() {
            TimeZone::utc()
        } else {
            TimeZone::by_windows_name("W. Europe Standard Time")
        },
    };
    let (scenes, sizes): (Vec<Scene>, &'static [Size]) = match args.readme {
        Some(_) => (readme_scenes()?, &README_SIZES),
        None => (scenes(), &SIZES),
    };
    let mut jobs = Vec::new();
    let mut notes = Vec::new();
    // Grouped by size, so the window is resized once per size.
    for (size_i, size) in sizes.iter().enumerate() {
        for (theme_i, (theme, theme_token)) in THEMES.iter().enumerate() {
            if args.readme.is_some_and(|t| t != theme_i) {
                continue;
            }
            for (scene_i, scene) in scenes.iter().enumerate() {
                if args.readme.is_some() && !readme_size_of(scene.page_token, size_i) {
                    continue;
                }
                let stem = format!(
                    "{}-{}-{theme_token}-{}",
                    scene.page_token, scene.state_token, size.token
                );
                if args
                    .only
                    .as_ref()
                    .is_some_and(|o| !stem.contains(o.as_str()))
                {
                    continue;
                }
                match locate(scene, size, *theme, &data) {
                    Ok(inputs) => jobs.push(Job {
                        scene: scene_i,
                        size: size_i,
                        theme: theme_i,
                        inputs,
                    }),
                    Err(e) => notes.push(format!("{stem}: not captured: {e}")),
                }
            }
        }
    }
    println!("{} images to take", jobs.len());
    let mut options = perfy::ui::native_options();
    options.viewport = options
        .viewport
        .with_title("Perfy UI gallery")
        .with_inner_size([1280.0, 800.0]);
    let result: Outcome = Arc::default();
    let sink = Arc::clone(&result);
    let out = args.out.clone();
    eframe::run_native(
        "Perfy UI gallery",
        options,
        Box::new(move |_cc| {
            Ok(Box::new(Gallery {
                data,
                scenes,
                jobs,
                job: 0,
                app: None,
                clock: None,
                step: Step::Start,
                next_after_wait: Step::Start,
                events: Vec::new(),
                current_size: None,
                previous: None,
                shot: Shot::default(),
                out,
                written: Vec::new(),
                notes,
                sink,
                sizes,
                readme: args.readme.is_some(),
            }))
        }),
    )
    .map_err(|e| e.to_string())?;
    let outcome = result
        .lock()
        .map_err(|_| "result lock poisoned".to_owned())?
        .take()
        .unwrap_or_else(|| Err("the window closed before the gallery was taken".to_owned()))?;
    let (written, notes) = outcome;
    if args.readme.is_some() {
        // The README folder holds the images only; every image must be taken at its size.
        for n in &notes {
            eprintln!("note: {n}");
        }
        if !notes.is_empty() || written.len() != README_SCENES.len() {
            return Err(format!(
                "{} of {} README images written, {} note(s)",
                written.len(),
                README_SCENES.len(),
                notes.len()
            ));
        }
        println!("{} images written", written.len());
        return Ok(());
    }
    let mut tsv = String::new();
    for (name, what) in &written {
        tsv.push_str(&format!("{name}\t{what}\n"));
    }
    for n in &notes {
        tsv.push_str(&format!("#note\t{n}\n"));
        eprintln!("note: {n}");
    }
    let index = args.out.join("images.tsv");
    let mut previous = std::fs::read_to_string(&index).unwrap_or_default();
    if args.only.is_some() {
        // Keep the lines of images not taken again.
        let names: BTreeSet<&str> = written.iter().map(|(n, _)| n.as_str()).collect();
        previous = previous
            .lines()
            .filter(|l| {
                !l.starts_with("#note") && !names.contains(l.split('\t').next().unwrap_or_default())
            })
            .map(|l| format!("{l}\n"))
            .collect();
        tsv.insert_str(0, &previous);
    }
    std::fs::write(&index, tsv).map_err(|e| format!("{}: {e}", index.display()))?;
    println!("{} images written", written.len());
    Ok(())
}

fn main() -> ExitCode {
    perfy_win::errormode::turn_off_dialogs();
    if let Err(e) = perfy_win::dll::restrict_dll_search_to_system32() {
        eprintln!("gallery: cannot restrict the DLL search path: {e}");
        return ExitCode::FAILURE;
    }
    match parse().and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("gallery: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::NodeT;

    /// Raw identifiers in `text`: three or more dot-separated words of lower-case letters, digits and underscores,
    /// the first starting with a letter (`gpu.util.compute`, `memory.0.configured_speed`), as the catalogue's
    /// metric names and the inventory's keys are written. Version numbers start with a digit; file names have
    /// two words.
    fn raw_ids(text: &str) -> Vec<String> {
        text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
            .map(|t| t.trim_matches('.'))
            .filter(|t| {
                let words: Vec<&str> = t.split('.').collect();
                words.len() >= 3
                    && words[0].starts_with(|c: char| c.is_ascii_lowercase())
                    && words.iter().all(|w| {
                        !w.is_empty()
                            && w.bytes()
                                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                    })
            })
            .map(str::to_owned)
            .collect()
    }

    /// A 4 x 40 test image: the rows above `content` hold text (ink alternating between columns 2 and 3, as
    /// consecutive rows of text differ), the rows from `content` down are the empty page (background and a
    /// separator column).
    fn page(content: usize) -> egui::ColorImage {
        let (bg, sep, ink) = (
            egui::Color32::from_gray(27),
            egui::Color32::from_gray(60),
            egui::Color32::WHITE,
        );
        let pixels = (0..40)
            .flat_map(|y| (0..4).map(move |x| (x, y)))
            .map(|(x, y)| match (x, y < content) {
                (1, _) => sep,
                (x, true) if x == 2 + y % 2 => ink,
                _ => bg,
            })
            .collect();
        egui::ColorImage::new([4, 40], pixels)
    }

    #[test]
    fn the_empty_bottom_is_cropped_to_the_margin() {
        assert_eq!(
            crop_empty_bottom(&page(10)).size,
            [4, 10 + README_MARGIN_PX]
        );
    }

    #[test]
    fn content_down_to_the_bottom_edge_keeps_the_height() {
        assert_eq!(crop_empty_bottom(&page(40)).size, [4, 40]);
    }

    #[test]
    fn the_margin_never_exceeds_the_window() {
        assert_eq!(crop_empty_bottom(&page(30)).size, [4, 40]);
    }

    #[test]
    fn the_cropped_image_keeps_the_top_rows() {
        let image = page(10);
        let cropped = crop_empty_bottom(&image);
        assert_eq!(cropped.pixels[..], image.pixels[..cropped.pixels.len()]);
    }

    /// The window draws the side panel's bottom border on the bottom edge (columns 1 to 193 of the README images at
    /// 1280 x 800, in both themes): the empty page above it is cropped all the same.
    #[test]
    fn the_empty_bottom_is_cropped_above_the_side_panels_bottom_border() {
        let mut image = page(10);
        let border = egui::Color32::from_gray(90);
        for x in 0..2 {
            image.pixels[39 * 4 + x] = border;
        }
        assert_eq!(crop_empty_bottom(&image).size, [4, 10 + README_MARGIN_PX]);
    }

    /// egui dithers what it paints: the light theme's empty rows differ from each other by one level here and there.
    #[test]
    fn dithered_empty_rows_are_cropped() {
        let mut image = page(10);
        for y in (10..40).step_by(3) {
            image.pixels[y * 4] = egui::Color32::from_gray(28);
        }
        assert_eq!(crop_empty_bottom(&image).size, [4, 10 + README_MARGIN_PX]);
    }

    #[test]
    fn raw_ids_are_found_and_versions_and_file_names_are_not() {
        assert_eq!(
            raw_ids("gpu.util.compute 1.0 %; Change: memory.0.configured_speed: 4800 MT/s"),
            ["gpu.util.compute", "memory.0.configured_speed"]
        );
        assert!(
            raw_ids("Perfy 0.1.0, build 32.0.21030.2001; ui.toml; game.exe; Perfy.Ui.v1")
                .is_empty()
        );
    }

    /// The labels and values of every AccessKit node of the gallery scenes of `page` (all pages but the nine
    /// main ones for `None`), in the dark theme at 1280 x 800, after each scene's actions, that hold a raw
    /// identifier (BC-262).
    fn raw_ids_on(page: Option<&str>) -> Vec<String> {
        const MAIN: [&str; 9] = [
            "now",
            "history",
            "timeline",
            "sessions",
            "compare",
            "components",
            "advice",
            "about",
            "settings",
        ];
        let data = data();
        let mut found = Vec::new();
        for scene in scenes().iter().filter(|s| match page {
            Some(p) => s.page_token == p,
            None => !MAIN.contains(&s.page_token),
        }) {
            let (h, _) = twin(scene, &SIZES[0], egui::ThemePreference::Dark, &data)
                .unwrap_or_else(|e| panic!("{}-{}: {e}", scene.page_token, scene.state_token));
            for node in h.query_all_by(|_| true) {
                let n = node.accesskit_node();
                for text in [n.label(), n.value()].into_iter().flatten() {
                    for id in raw_ids(&text) {
                        found.push(format!(
                            "{}-{}: {id} in {text:?}",
                            scene.page_token, scene.state_token
                        ));
                    }
                }
            }
        }
        found.sort();
        found.dedup();
        found
    }

    /// The gallery's data, times in UTC as in the README images.
    fn data() -> Data {
        let (week, week_gaps) = machine::week();
        Data {
            live: machine::live_hour(),
            week,
            week_gaps,
            zone: TimeZone::utc(),
        }
    }

    /// The README scene of `page`, or for a page without a README image (Sessions, Components, About)
    /// its gallery scene `full` drawn as a README image: its twin at the README size, after its actions.
    fn readme_twin(page: &str) -> Harness<'static, App> {
        let data = data();
        let scene = readme_scenes()
            .expect("README scenes")
            .into_iter()
            .find(|s| s.page_token == page)
            .or_else(|| {
                scenes()
                    .into_iter()
                    .find(|s| s.page_token == page && s.state_token == "full")
                    .map(|s| Scene {
                        scroll: false,
                        readme: true,
                        ..s
                    })
            })
            .expect("a README or full scene");
        let size = (0..README_SIZES.len())
            .find(|&i| readme_size_of(page, i))
            .expect("a README size");
        twin(
            &scene,
            &README_SIZES[size],
            egui::ThemePreference::Dark,
            &data,
        )
        .expect("the scene's actions")
        .0
    }

    /// The AccessKit nodes of `scene` drawn as the gallery's window draws it: `Context::run_ui` over the whole window
    /// of `size` (eframe's root `Ui`, no kittest frame), the page opened as `Step::Page` opens it, then `inputs`
    /// injected frame by frame as `Step::Act` injects them, at 60 frames a second with animations on.
    fn window_nodes(
        scene: &Scene,
        size: &Size,
        inputs: &[Input],
        data: &Data,
    ) -> Vec<egui::accesskit::Node> {
        let ctx = egui::Context::default();
        ctx.set_os(egui::os::OperatingSystem::Windows);
        ctx.enable_accesskit();
        let mut app = build_app_with_clock(scene, egui::ThemePreference::Dark, data).0;
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size.points())),
            ..Default::default()
        };
        if let Some(root) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
            root.native_pixels_per_point = Some(size.scale);
        }
        let mut frame = 0u32;
        let mut nodes = Vec::new();
        let mut run = |app: &mut App, events: Vec<Event>| {
            let mut raw = input.clone();
            raw.time = Some(f64::from(frame) / 60.0);
            raw.predicted_dt = 1.0 / 60.0;
            raw.events = events;
            let mut out = ctx.run_ui(raw, |ui| app.ui(ui));
            // No renderer takes the textures.
            out.textures_delta.clear();
            if let Some(update) = out.platform_output.accesskit_update {
                nodes = update.nodes.into_iter().map(|(_, n)| n).collect();
            }
            frame += 1;
        };
        for _ in 0..20 {
            run(&mut app, Vec::new());
        }
        app.page = scene.page;
        for _ in 0..20 {
            run(&mut app, Vec::new());
        }
        for input in inputs {
            for events in input_frames(*input) {
                run(&mut app, events);
            }
            for _ in 0..20 {
                run(&mut app, Vec::new());
            }
        }
        nodes
    }

    /// Item 296 (BC-2973): the twin lays a page out as the window does, so that a click located on it lands on its
    /// target in the window: the README scene of Measurements chooses the view it names, "Is memory running out?", at
    /// the README size and at the narrowest gallery size (960 x 1000 at 150 %, 640 points). Before, egui_kittest drew
    /// the twin in a frame 8 points in from each edge: at 1280 x 800 its View row, which "Add series" ends, wrapped
    /// before another option than the window's, and the click located on the twin chose "Do my games run smoothly?"
    /// in the window.
    #[test]
    fn the_readme_measurements_scene_chooses_its_view_in_the_window() {
        let data = data();
        let scene = scenes()
            .into_iter()
            .find(|s| s.page_token == "history" && s.state_token == "full-1h-memory")
            .expect("the README scene of Measurements");
        for size in SIZES
            .iter()
            .filter(|s| ["1280x800", "960x1000s150"].contains(&s.token))
        {
            let inputs = locate(&scene, size, egui::ThemePreference::Dark, &data)
                .unwrap_or_else(|e| panic!("{}: {e}", size.token));
            let chosen: Vec<String> = window_nodes(&scene, size, &inputs, &data)
                .iter()
                .filter(|n| {
                    n.role() == egui::accesskit::Role::RadioButton
                        && n.toggled() == Some(egui::accesskit::Toggled::True)
                })
                .filter_map(|n| n.label().map(str::to_owned))
                .collect();
            assert!(
                chosen.iter().any(|l| l == "Is memory running out?"),
                "{}: {chosen:?}",
                size.token
            );
        }
    }

    /// The window's model after every frame a subscription to `source` pushes, and how many frames that was.
    fn replayed(mut source: TraceSource) -> (perfy::ui::model::Model, usize) {
        source.connect().expect("connects");
        source.subscribe(SeriesSelection::All).expect("subscribes");
        let mut model = perfy::ui::model::Model::default();
        let mut frames = 0;
        while let Some((_, Push::Frame(f))) = source.next_push(Duration::ZERO).expect("a push") {
            model.apply(perfy::ui::source::Event::Frame(f));
            frames += 1;
        }
        (model, frames)
    }

    /// Item 537: the scenes over the live hour (the README images and their states) replay the 15 minutes the window
    /// keeps of each series, a quarter of the hour's frames (item 510), not the whole hour over several passes.
    #[test]
    fn the_live_hour_scenes_replay_the_live_span() {
        let hour = machine::live_hour();
        let all = hour.frames.len();
        for (name, source) in [
            ("full", full_source(hour.clone())),
            ("laptop", laptop_source(hour)),
        ] {
            let (_, frames) = replayed(source);
            assert!(
                frames * 2 < all,
                "{name}: {frames} of the hour's {all} frames replayed"
            );
        }
    }

    /// Item 537: the live span leaves the window, of each variant of the live hour that a scene shows, what the whole
    /// replay leaves it: the latest tick and every series' ring, latest value and period (the premise of the live
    /// span, `ui_widths` `the_windows_over_the_hour_hold_the_live_data_of_its_whole_replay`). A variant that fails
    /// it must keep the whole replay.
    #[test]
    fn the_live_span_leaves_each_live_hour_variant_the_live_data_of_its_whole_replay() {
        let hour = machine::live_hour();
        let variants = [
            ("hour", hour.clone()),
            ("relabel", machine::live_hour_relabel()),
            (
                "no agent",
                silence(hour.clone(), &["adlx", "adl", "kraken", "agent"], 600),
            ),
            (
                "no broker",
                silence(hour.clone(), &["rmsdk", "pawnio"], 600),
            ),
            ("frozen", silence(hour.clone(), &["adlx"], FROZEN_FOR_S)),
            ("estimated", estimated(hour.clone())),
            ("drives", drives(hour)),
        ];
        let mut differ = Vec::new();
        for (name, trace) in variants {
            let (span, _) = replayed(TraceSource::new(trace.clone()).with_live_span());
            let (whole, _) = replayed(TraceSource::new(trace));
            if span.latest_tick != whole.latest_tick {
                differ.push(format!(
                    "{name}: latest tick {:?} (whole replay: {:?})",
                    span.latest_tick, whole.latest_tick
                ));
            }
            let ids: BTreeSet<_> = span.live.keys().chain(whole.live.keys()).collect();
            for id in ids {
                if format!("{:?}", span.live.get(id)) != format!("{:?}", whole.live.get(id)) {
                    differ.push(format!("{name}: {id:?} holds other live data"));
                }
            }
        }
        assert_eq!(differ, Vec::<String>::new());
    }

    /// Item 296 (BC-139): the live hour shows a game that runs through it: its frame rate is the running game's from
    /// the hour's first second. Before, the vendor fixture's scenario started with the hour, and its 5 loading seconds
    /// at 0 fps drew the 1-hour Frame rate chart down to 0 at its left edge (Min 0.0 fps).
    #[test]
    fn the_live_hour_holds_the_running_games_frame_rate_from_its_first_second() {
        let trace = machine::live_hour();
        let fps = trace
            .header
            .series
            .iter()
            .find(|s| s.desc.key.metric.as_str() == "frame.fps")
            .expect("a frame rate")
            .id;
        let rates: Vec<(Timestamp, f64)> = trace
            .frames
            .iter()
            .flat_map(|f| f.samples.iter().map(move |(id, s)| (f.tick, *id, s.value)))
            .filter(|(_, id, _)| *id == fps)
            .filter_map(|(t, _, v)| Some((t, v?)))
            .collect();
        let start = Timestamp::from_secs(machine::END_S - i64::from(machine::LIVE_S));
        assert_eq!(rates.first().map(|(t, _)| *t), Some(start));
        let low = rates.iter().map(|(_, v)| *v).fold(f64::INFINITY, f64::min);
        assert!(low > 55.0, "lowest frame rate {low}");
    }

    /// Item 296 (BC-139): the week has a frame rate only while its evening game runs, as the collector writes no frame
    /// data without a game (`perfy_collect::frametiming::provider`). Before, it read 0 fps for the other 20 hours of
    /// every day.
    #[test]
    fn the_week_has_a_frame_rate_only_during_its_evening_games() {
        let (trace, _) = machine::week();
        let fps = trace
            .header
            .series
            .iter()
            .find(|s| s.desc.key.metric.as_str() == "frame.fps")
            .expect("a frame rate")
            .id;
        let rates: Vec<(Timestamp, f64)> = trace
            .frames
            .iter()
            .flat_map(|f| f.samples.iter().map(move |(id, s)| (f.tick, *id, s.value)))
            .filter(|(_, id, _)| *id == fps)
            .filter_map(|(t, _, v)| Some((t, v?)))
            .collect();
        assert!(rates.len() >= 6 * 4 * 60, "{} samples", rates.len());
        let outside: Vec<&(Timestamp, f64)> = rates
            .iter()
            .filter(|(t, v)| !machine::in_evening_game(*t) || *v < 50.0)
            .collect();
        assert!(outside.is_empty(), "{:?}", outside.first());
    }

    /// #205: the README shows the memory profile among the free fixes, not the PATH hygiene item, and Measurements
    /// over one hour on the memory view.
    #[test]
    fn the_readme_advice_leads_with_expo_and_measurements_shows_memory() {
        use egui_kittest::kittest::Queryable;
        let advice = readme_twin("advice");
        assert!(
            advice
                .query_all_by_label_contains("Memory profile (EXPO)")
                .next()
                .is_some()
        );
        assert!(
            advice
                .query_all_by_label_contains("PATH folder permissions")
                .next()
                .is_none()
        );
        let history = readme_twin("history");
        assert!(
            history
                .query_all_by_label_contains("Memory")
                .next()
                .is_some()
        );
    }

    /// The README's Now image shows today's energy with its cost at the gallery's price per kWh: the gallery's pipe
    /// source answers the means query (`Served` did not forward it, and the tile read "Today: not available").
    #[test]
    fn the_readme_now_shows_todays_energy_and_its_cost() {
        use egui_kittest::kittest::Queryable;
        let h = readme_twin("now");
        let energy = h
            .query_all_by_label("Summary: Power (estimated): Energy today")
            .next()
            .and_then(|n| n.value())
            .expect("the Energy today line");
        assert!(
            energy.starts_with("Today ")
                && energy.contains("Wh, about ")
                && energy.ends_with("EUR"),
            "{energy}"
        );
    }

    /// BC-301: on the Now page each GPU is its own block, named after the inventory's GPU, discrete first, whose
    /// 15-minute cells line up under its own column headings and belong to that GPU only.
    #[test]
    fn each_gpu_block_holds_its_own_columns() {
        use egui_kittest::kittest::Queryable;
        let h = readme_twin("now");
        let blocks: Vec<_> = h
            .query_all_by_role(egui::accesskit::Role::Group)
            .filter(|b| {
                b.accesskit_node()
                    .label()
                    .is_some_and(|l| l.contains(" GPU"))
            })
            .collect();
        let names: Vec<String> = blocks
            .iter()
            .filter_map(|b| b.accesskit_node().label())
            .collect();
        assert_eq!(
            names,
            [
                "Discrete GPU 16 GB (discrete)",
                "Integrated GPU (integrated)"
            ]
        );
        // DEC-177 (3): one range column headed by its span; the minimum and maximum cells each line up.
        let span = perfy::ui::pages::now::ring_span(&h.state().model, h.state().profile());
        for block in &blocks {
            for column in ["Min (15 min)", "Max (15 min)"] {
                let heading = block.get_by_label(&span).rect().left();
                // BC-600: the cells are right-aligned in cells of one width, so a column is the cells' right edge,
                // which lies under the heading's width: at most one bleed to its left.
                let cells: Vec<(String, f32)> = block
                    .query_all_by_label_contains(&format!(": {column}"))
                    .map(|n| {
                        (
                            n.accesskit_node().label().unwrap_or_default(),
                            n.rect().right(),
                        )
                    })
                    .collect();
                assert!(!cells.is_empty(), "{names:?}");
                let gpus: std::collections::BTreeSet<&str> = cells
                    .iter()
                    .filter_map(|(l, _)| l.split(": ").next())
                    .collect();
                assert_eq!(gpus.len(), 1, "{cells:?}");
                let first = cells[0].1;
                for (label, right) in &cells {
                    assert!(
                        (right - first).abs() < 0.5,
                        "{label} ends at {right}, not {first}"
                    );
                    // The heading is right-aligned over the range: the maximum ends under it.
                    if column == "Max (15 min)" {
                        assert!(*right > heading, "{label} ends left of its heading");
                    }
                }
            }
        }
    }

    /// The README's Compare result answers the windows and units asked for and is comparable.
    #[test]
    fn the_compare_result_answers_the_windows_asked() {
        let h = readme_twin("compare");
        let value = |name: &str| {
            h.query_all_by_label(name)
                .next()
                .and_then(|n| n.value())
                .unwrap_or_else(|| panic!("{name}"))
        };
        let result = value("Result for");
        assert!(
            result.starts_with("Result for all workload sessions; "),
            "{result}"
        );
        for window in ["Window A", "Window B"] {
            let shown = value(window);
            assert!(result.contains(&shown), "{window} {shown} not in {result}");
        }
        assert!(value("Comparability").starts_with("Comparable"));
    }

    /// The README's Settings shows the preferences saved, as an installed window does; the review gallery keeps
    /// the session's note.
    #[test]
    fn the_readme_settings_show_the_preferences_saved() {
        let note = |h: &Harness<'static, App>| {
            h.query_all_by_label("Preferences saved")
                .next()
                .and_then(|n| n.value())
                .expect("the note")
        };
        let h = readme_twin("settings");
        assert_eq!(note(&h), r"Saved per user in %APPDATA%\Perfy\ui.toml");
        let scene = scenes()
            .into_iter()
            .find(|s| s.page_token == "settings")
            .expect("a Settings scene");
        let (h, _) = twin(&scene, &SIZES[0], egui::ThemePreference::Dark, &data()).expect("twin");
        assert_eq!(note(&h), "Not saved (test or screenshot session)");
    }

    /// The README's About shows the collector's figures, not dashes, and the database size once (LUI-48).
    #[test]
    fn about_shows_the_service_figures() {
        let value = |h: &Harness<'static, App>, name: &str| {
            h.query_all_by_label(name)
                .next()
                .and_then(|n| n.value())
                .unwrap_or_else(|| panic!("{name}"))
        };
        let about = readme_twin("about");
        for name in ["Health collector", "Database size", "Bytes per sample"] {
            let v = value(&about, name);
            assert!(!v.contains('\u{2013}'), "{name}: {v}");
        }
        let sizes: Vec<String> = about
            .query_all_by_label("Database size")
            .filter_map(|n| n.value())
            .collect();
        assert_eq!(sizes.len(), 1, "the Storage card's only: {sizes:?}");
    }

    /// The README's Sessions & events lists the sessions of the week and its events, and Components its cards.
    #[test]
    fn the_readme_shows_sessions_and_components() {
        let sessions = readme_twin("sessions");
        let headings = sessions
            .query_all_by(|n| {
                n.label().is_some_and(|l| {
                    l.starts_with("Gaming \u{b7} ") || l.starts_with("Compiling \u{b7} ")
                })
            })
            .count();
        assert_eq!(headings, 8, "the eight sessions of the fixture");
        assert!(
            sessions
                .query_all_by_label_contains("Events (3)")
                .next()
                .is_some()
        );
        let components = readme_twin("components");
        for card in ["BIOS and board", "CPU"] {
            assert!(
                components.query_all_by_label(card).next().is_some(),
                "{card}"
            );
        }
    }

    /// The README's generic machine has CPU facts (assessed Partial, not Not supported); Now's support line is
    /// dismissed there, while Components keeps the assessment.
    #[test]
    fn the_readme_dismisses_the_support_line_but_components_keep_the_assessment() {
        use egui_kittest::kittest::Queryable;
        let now = readme_twin("now");
        assert!(
            now.query_all_by_label("Show hardware support")
                .next()
                .is_none(),
            "Now shows no hardware support line"
        );
        let sensors = readme_twin("components");
        let cpu = sensors
            .query_all_by_label("CPU support")
            .next()
            .and_then(|n| n.accesskit_node().value());
        assert_eq!(
            cpu.as_deref(),
            Some("Partial"),
            "the CPU row says Partial for the generic CPU"
        );
        assert!(
            sensors
                .query_all_by_label_contains("Not supported")
                .next()
                .is_none(),
            "no component is Not supported"
        );
    }

    #[test]
    fn now_shows_no_raw_identifier() {
        let found = raw_ids_on(Some("now"));
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn history_shows_no_raw_identifier() {
        let found = raw_ids_on(Some("history"));
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn timeline_shows_no_raw_identifier() {
        let found = raw_ids_on(Some("timeline"));
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn compare_shows_no_raw_identifier() {
        let found = raw_ids_on(Some("compare"));
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn advice_shows_no_raw_identifier() {
        let found = raw_ids_on(Some("advice"));
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn sensors_shows_no_raw_identifier() {
        let found = raw_ids_on(Some("about"));
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn settings_shows_no_raw_identifier() {
        let found = raw_ids_on(Some("settings"));
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn other_scenes_show_no_raw_identifier() {
        let found = raw_ids_on(None);
        assert!(found.is_empty(), "{found:#?}");
    }

    /// The twin of the gallery scene `page`-`state`, dark, at 1280 x 800, after the scene's actions.
    fn twin_of(page: &str, state: &str, data: &Data) -> Harness<'static, App> {
        let scene = scenes()
            .into_iter()
            .find(|s| s.page_token == page && s.state_token == state)
            .unwrap_or_else(|| panic!("a gallery scene {page}-{state}"));
        twin(&scene, &SIZES[0], egui::ThemePreference::Dark, data)
            .unwrap_or_else(|e| panic!("{page}-{state}: {e}"))
            .0
    }

    /// The value of the first node labelled `name`.
    fn value_named(h: &Harness<'static, App>, name: &str) -> String {
        h.query_all_by_label(name)
            .next()
            .and_then(|n| n.accesskit_node().value())
            .unwrap_or_else(|| panic!("no value named {name:?}"))
    }

    /// The labels and values of every node of `h` that contain `text`.
    fn texts_with(h: &Harness<'static, App>, text: &str) -> Vec<String> {
        h.query_all_by(|_| true)
            .flat_map(|n| {
                let n = n.accesskit_node();
                [n.label(), n.value()]
            })
            .flatten()
            .filter(|t| t.contains(text))
            .collect()
    }

    /// Item 340: the review scenes of the GPU sample states and of an estimated value show each state in its own
    /// words (item 309): a frozen ADLX sample Degraded on ADLX alone, with the driver's repeated sample of "one GPU"
    /// (the gallery machine has two AMD GPUs) on Now, About and Components; an ADLX timestamp the driver does not keep
    /// Ok on every GPU source, with its note; and the hover text of an estimated effective clock.
    #[test]
    fn the_gpu_state_and_estimated_scenes_show_their_states() {
        const REPEATS: &str =
            "The driver repeats the same sample of one GPU; Perfy waits for new values.";
        const NO_TIME: &str = "The driver gives no sample time";
        let data = data();
        let h = twin_of("now", "gpu-frozen", &data);
        assert!(
            !texts_with(&h, "the driver repeats the same sample of one GPU").is_empty(),
            "Now's GPU line"
        );
        let h = twin_of("about", "gpu-frozen", &data);
        assert_eq!(value_named(&h, "adlx status"), "Degraded");
        assert_eq!(value_named(&h, "adlx reason"), REPEATS);
        for id in ["adl", "nvml"] {
            assert_eq!(value_named(&h, &format!("{id} status")), "Ok", "{id}");
            assert_eq!(
                value_named(&h, &format!("{id} reason")),
                format!("AMD GPU (ADLX): {REPEATS}"),
                "{id}"
            );
        }
        let h = twin_of("components", "gpu-frozen", &data);
        assert_eq!(value_named(&h, "GPU: adlx status"), "Degraded");
        // The scene stops every value of ADLX: the line follows the values (item 623).
        assert!(
            !texts_with(&h, &format!("VRAM: not read now. {REPEATS}")).is_empty(),
            "the support line"
        );
        let h = twin_of("now", "gpu-undated", &data);
        assert!(texts_with(&h, "source AMD GPU (ADLX) Degraded").is_empty());
        assert!(!texts_with(&h, "source AMD GPU (ADLX) Ok").is_empty());
        let h = twin_of("about", "gpu-undated", &data);
        for id in ["adlx", "adl", "nvml"] {
            assert_eq!(value_named(&h, &format!("{id} status")), "Ok", "{id}");
        }
        assert!(value_named(&h, "adlx reason").starts_with(NO_TIME));
        let h = twin_of("components", "gpu-undated", &data);
        assert_eq!(value_named(&h, "GPU: adlx status"), "Ok");
        assert!(!texts_with(&h, NO_TIME).is_empty(), "the note");
        // The cell is below the fold of the 800-pixel window: the scene scrolls it into view before the hover.
        let mut h = twin_of("now", "value-estimated", &data);
        let cell = h.get_by_label(ESTIMATED_CELL).rect();
        assert!(cell.bottom() <= SIZES[0].points().y, "{cell:?}");
        // A tooltip shows once the pointer rests (the window waits 1.4 s after a hover).
        h.run_steps(60);
        assert!(
            !texts_with(&h, perfy::ui::model::ESTIMATED_TEXT).is_empty(),
            "the hover text"
        );
    }

    /// Item 369 (BC-305): in the drives scene, the hard disk's SMART state ("no reading yet: SATA health (SMART)
    /// reads every 10 min") and the line of drives that are not connected stay inside the Disks card at the
    /// window's minimum size (960 x 1 000 pixels at 150 %), at 1 280 x 800 and with two columns of cards (1 920 x
    /// 1 080); the state ran past the card and the line wrapped wider than the card.
    #[test]
    fn the_drives_scene_keeps_its_texts_inside_the_disks_card() {
        let data = data();
        let scene = scenes()
            .into_iter()
            .find(|s| s.page_token == "now" && s.state_token == "drives")
            .expect("the drives scene");
        let gone = perfy::ui::pages::now::gone_summary_name(perfy::ui::model::Domain::Disk);
        for size in [&SIZES[4], &SIZES[0], &SIZES[1]] {
            let (h, _) = twin(&scene, size, egui::ThemePreference::Dark, &data)
                .unwrap_or_else(|e| panic!("{}: {e}", size.token));
            // The column's edge: the Memory card's, above the Disks card in the same column at every size (a card's
            // own frame grows with a child that runs past it).
            let card = h
                .get_by_label(&perfy::ui::widgets::card_name("Memory"))
                .rect();
            let disks = h
                .get_by_label(&perfy::ui::widgets::card_name("Disks"))
                .rect();
            assert!(
                disks.right() <= card.right() + 0.5,
                "{}: the Disks card {disks:?} passes its column {card:?}",
                size.token
            );
            let smart = h
                .query_all_by_label_contains("Temperature status")
                .find(|n| {
                    n.accesskit_node().value().is_some_and(|v| {
                        v.starts_with("no reading yet: SATA health (SMART) reads every")
                    })
                })
                .unwrap_or_else(|| panic!("{}: the hard disk's SMART state", size.token));
            for (what, rect) in [
                ("SMART state", smart.rect()),
                ("gone line", h.get_by_label(&gone).rect()),
            ] {
                assert!(
                    rect.right() <= card.right() + 0.5,
                    "{}: the {what} at {rect:?} passes the card {card:?}",
                    size.token
                );
            }
        }
    }

    /// Item 369 (BC-305): with the broker stopped 10 minutes ago, the CPU card keeps to its column at the window's
    /// minimum size: its compact form keeps no room for the ages of the Ryzen Master SDK and PawnIO values (the CCD
    /// table's "66.6 °C, 10 min 01 s old" ran past the card), and the wide form at 1 280 x 800 keeps it.
    #[test]
    fn the_no_broker_cpu_card_keeps_to_its_column() {
        let data = data();
        let scene = scenes()
            .into_iter()
            .find(|s| s.page_token == "now" && s.state_token == "no-broker")
            .expect("the no-broker scene");
        for size in [&SIZES[4], &SIZES[0]] {
            let (h, _) = twin(&scene, size, egui::ThemePreference::Dark, &data)
                .unwrap_or_else(|e| panic!("{}: {e}", size.token));
            // The column's edge: the Memory card's, under the CPU card in the same column.
            let column = h
                .get_by_label(&perfy::ui::widgets::card_name("Memory"))
                .rect();
            let cpu = h.get_by_label(&perfy::ui::widgets::card_name("CPU")).rect();
            assert!(
                cpu.right() <= column.right() + 0.5,
                "{}: the CPU card {cpu:?} passes its column {column:?}",
                size.token
            );
        }
    }

    /// Whether the focus outline (the selection stroke, `lanes::show`) is drawn around `lanes`.
    fn outlined(h: &Harness<'static, App>, lanes: egui::Rect) -> bool {
        let stroke = h.ctx.global_style().visuals.selection.stroke;
        h.output().shapes.iter().any(|c| match &c.shape {
            egui::Shape::Rect(r) => {
                r.stroke == stroke
                    && (r.rect.min - lanes.min).length() < 1.0
                    && (r.rect.max - lanes.max).length() < 1.0
            }
            _ => false,
        })
    }

    /// Item 347: the capture of Bottlenecks' `timeline-full` scene, after its click on the lanes, shows no keyboard
    /// focus: a click on the lanes gives them the focus and its outline, and the gallery releases the focus before a
    /// capture, whatever the timing of the frames after the click (two of six renders showed the outline).
    #[test]
    fn the_capture_shows_no_focus_outline_after_a_click() {
        let data = data();
        let mut h = twin_of("timeline", "full", &data);
        let lanes = h.get_by_label("Bottlenecks lanes").rect();
        assert!(
            h.ctx.memory(|m| m.focused()).is_none(),
            "the twin as captured"
        );
        assert!(!outlined(&h, lanes), "the twin as captured");
        // The scene's click again: it gives the lanes the focus and its outline, and the release takes both away.
        for events in input_frames(Input::Click(lanes.center())) {
            for e in events {
                h.event(e);
            }
            h.run_steps(1);
        }
        h.run_steps(5);
        assert!(h.ctx.memory(|m| m.focused()).is_some(), "the click's focus");
        assert!(outlined(&h, lanes), "the click's outline");
        assert!(release_focus(&h.ctx));
        h.run_steps(FOCUS_RELEASE_FRAMES as usize);
        assert!(!outlined(&h, lanes), "after the release");
    }

    /// Item 594: the review scenes of not-read spans hold what item 531's look is checked on: Bottlenecks words the
    /// plain gap, the spans' total and the count of older spans left out, and Measurements' lanes word the count.
    #[test]
    fn the_not_read_scenes_show_spans_and_the_count_left_out() {
        let data = data();
        let note = perfy::ui::pages::timeline::not_read_left_out_text(NOT_READ_LEFT_OUT)
            .expect("a count above 0 has a note");
        let mut h = twin_of("timeline", "not-read", &data);
        h.run_steps(5);
        assert!(
            !texts_with(&h, "Not recorded: 1 gap").is_empty(),
            "the plain gap: {:?}",
            texts_with(&h, "Not recorded")
        );
        assert!(
            !texts_with(&h, "Not read: 12\u{a0}min").is_empty(),
            "the spans' total: {:?}",
            texts_with(&h, "Not read")
        );
        assert!(
            !texts_with(&h, &note).is_empty(),
            "the note under Bottlenecks"
        );
        let mut h = twin_of("history", "limited-not-read", &data);
        h.run_steps(5);
        assert!(
            !texts_with(&h, &note).is_empty(),
            "the note under Measurements' lanes"
        );
    }

    /// Item 585: the chart scene shows the 6 minutes not read apart from the 3 minutes of no data, in the status line
    /// and in a chart's value at a cursor inside them.
    #[test]
    fn the_chart_not_read_scene_counts_the_span_not_read_apart() {
        let data = data();
        let mut h = twin_of("history", "chart-not-read", &data);
        h.run_steps(5);
        assert!(
            !texts_with(&h, "1 not read (6\u{a0}min\u{a0}00\u{a0}s)").is_empty(),
            "the span not read: {:?}",
            texts_with(&h, "Gaps in range")
        );
        assert!(
            !texts_with(&h, "1 no data (3\u{a0}min\u{a0}00\u{a0}s)").is_empty(),
            "the hole: {:?}",
            texts_with(&h, "Gaps in range")
        );
    }

    /// Review 594-correctness-1: the not-read answer of the review scenes is one a service can send, so that the
    /// images show the look a user meets: the wire codec takes it (a count left out comes only with the full list of
    /// the newest spans, `perfy_wire::timeline::MAX_NOT_READ`). With three spans and the count, it refused it.
    #[test]
    fn the_not_read_answer_of_the_scenes_is_one_the_wire_carries() {
        let a = timeline_not_read_hour();
        let answer = perfy_wire::timeline::TimelineNotRead {
            reply: a.reply,
            not_read: a.spans,
            not_read_left_out: a.left_out,
        };
        let encoded = perfy_wire::codec::to_bytes(&answer);
        assert!(encoded.is_ok(), "{:?}", encoded.err());
    }
}
