//! The application shell (docs/design/ui.md §3): the side bar with the nine pages (those not built yet shown
//! disabled), the top line with the connection state and the live limiter line (UIR-08), the colour mode, and the
//! page area. All data comes from a [`Feed`]; the shell polls it every frame and never blocks on it.

use crate::ui::format::FormatProfile;
use crate::ui::guard::{self, PageFault, PageFaults};
use crate::ui::model::{Connection, Model};
use crate::ui::pages;
use crate::ui::prefs::{Prefs, PrefsStore, TextSize, ViewState, WindowRect};
use crate::ui::source::pipe::Endpoint;
use crate::ui::source::session::Feed;
use crate::ui::source::{Command, Event, SettingsChange};
use crate::ui::tz::TimeZone;
use crate::ui::widgets;
use eframe::egui::{self, RichText, ThemePreference};
use perfy_model::time::{Clock, Timestamp};
use std::sync::Arc;

/// What draws one page into `ui` (BC-760).
pub type PageDrawer = fn(&mut egui::Ui, &mut App, Page);

/// What runs inside the fault boundary of a part of a page before the part draws (item 298): nothing in the window;
/// a test sets one that panics, to show that the rest of the page keeps drawing (BC-760).
pub type PartHook = fn(&mut App, guard::Part);

/// The window's [`PartHook`]: nothing.
fn no_part_hook(_: &mut App, _: guard::Part) {}

/// The pages of the side bar, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Now,
    History,
    Timeline,
    Sessions,
    Compare,
    Components,
    Advice,
    Learn,
    Settings,
    /// Perfy's own technical information (DEC-212): its versions, health, cost, agent, sources and connection.
    About,
}

impl Page {
    pub const ALL: [Page; 10] = [
        Page::Now,
        Page::History,
        Page::Timeline,
        Page::Sessions,
        Page::Compare,
        Page::Components,
        Page::Advice,
        Page::Learn,
        Page::Settings,
        Page::About,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Page::Now => "Now",
            Page::History => "Measurements",
            Page::Timeline => "Bottlenecks",
            Page::Sessions => "Sessions & events",
            Page::Compare => "Compare",
            Page::Components => "Components",
            Page::Advice => "Advice",
            Page::Learn => crate::ui::pages::learn::TITLE,
            Page::Settings => "Settings",
            Page::About => "About",
        }
    }

    /// The page's icon in the side bar and its header (DEC-174).
    pub fn icon(self) -> char {
        use crate::ui::icons;
        match self {
            Page::Now => icons::ACTIVITY,
            Page::History => icons::CHART_LINE,
            Page::Timeline => icons::GAUGE,
            Page::Sessions => icons::HISTORY,
            Page::Compare => icons::GIT_COMPARE,
            Page::Components => icons::BOXES,
            Page::Advice => icons::LIGHTBULB,
            Page::Learn => icons::GRADUATION_CAP,
            Page::Settings => icons::SETTINGS,
            Page::About => icons::INFO,
        }
    }

    /// Whether the page is built; one not built would stay in the side bar, disabled (UIR-D9 not taken, DEC-110).
    /// Every page is built since the Sessions & events page.
    pub fn is_available(self) -> bool {
        true
    }

    /// The digit of the page's Ctrl+digit shortcut; `None` for Settings (Ctrl+,). Fixed per page, not by side-bar
    /// position, so that a page added or removed moves no other page's key (DEC-212: About took the 8 of Sensors &
    /// coverage, which it replaced, and Know your PC kept its 9).
    pub fn digit(self) -> Option<usize> {
        match self {
            Page::Now => Some(1),
            Page::History => Some(2),
            Page::Timeline => Some(3),
            Page::Sessions => Some(4),
            Page::Compare => Some(5),
            Page::Components => Some(6),
            Page::Advice => Some(7),
            Page::About => Some(8),
            Page::Learn => Some(9),
            Page::Settings => None,
        }
    }

    /// The available page of Ctrl+`digit`.
    pub fn of_digit(digit: usize) -> Option<Page> {
        Page::ALL
            .into_iter()
            .find(|p| p.is_available() && p.digit() == Some(digit))
    }

    /// The page's key in ui.toml (UIR-37).
    pub fn key(self) -> &'static str {
        match self {
            Page::Now => "now",
            Page::History => "history",
            Page::Timeline => "timeline",
            Page::Sessions => "sessions",
            Page::Compare => "compare",
            Page::Components => "components",
            Page::Advice => "advice",
            Page::Learn => "learn",
            Page::Settings => "settings",
            Page::About => "about",
        }
    }

    /// The available page of a key from ui.toml. The key of the former Sensors & coverage page
    /// ([`RETIRED_SENSORS_KEY`], DEC-212) opens [`RETIRED_SENSORS_PAGE`].
    pub fn from_key(key: &str) -> Option<Page> {
        if key == RETIRED_SENSORS_KEY {
            return Some(RETIRED_SENSORS_PAGE);
        }
        Page::ALL
            .into_iter()
            .find(|p| p.key() == key && p.is_available())
    }

    /// The keyboard shortcut of the page ("Ctrl+2", "Ctrl+,"); `None` for a page not available yet.
    pub fn shortcut(self) -> Option<String> {
        if !self.is_available() {
            return None;
        }
        match self.digit() {
            Some(d) => Some(format!("Ctrl+{d}")),
            None => Some("Ctrl+,".to_owned()),
        }
    }
}

/// The ui.toml key of the former Sensors & coverage page (DEC-212).
pub const RETIRED_SENSORS_KEY: &str = "sensors";

/// The page a stored [`RETIRED_SENSORS_KEY`] opens.
pub const RETIRED_SENSORS_PAGE: Page = Page::Components;

/// The digit keys of Ctrl+1 to Ctrl+9.
const DIGITS: [egui::Key; 9] = [
    egui::Key::Num1,
    egui::Key::Num2,
    egui::Key::Num3,
    egui::Key::Num4,
    egui::Key::Num5,
    egui::Key::Num6,
    egui::Key::Num7,
    egui::Key::Num8,
    egui::Key::Num9,
];

/// The keys the numeric keypad sends with Num Lock off: their physical key is a digit, but they are not one.
const NAVIGATION: [egui::Key; 10] = [
    egui::Key::ArrowDown,
    egui::Key::ArrowLeft,
    egui::Key::ArrowRight,
    egui::Key::ArrowUp,
    egui::Key::Home,
    egui::Key::End,
    egui::Key::PageUp,
    egui::Key::PageDown,
    egui::Key::Insert,
    egui::Key::Delete,
];

/// The digit (1 to 9) of a Ctrl+digit key press, by the key's position on the keyboard (BC-335): on a layout whose
/// top row types symbols without Shift, egui's logical key is `Quote` for the 4 key and `Minus` (zoom out) for the 6
/// key. Shift is allowed, Alt is not: Ctrl+Alt is AltGr, which types `{` or `[` on those keys.
pub fn ctrl_digit(event: &egui::Event) -> Option<usize> {
    let egui::Event::Key {
        key,
        physical_key,
        pressed: true,
        modifiers,
        ..
    } = event
    else {
        return None;
    };
    if !modifiers.command || modifiers.alt || NAVIGATION.contains(key) {
        return None;
    }
    let position = physical_key.unwrap_or(*key);
    DIGITS.iter().position(|d| *d == position).map(|i| i + 1)
}

/// A label whose accessible name is `name` and whose value is `value` (as `widgets::named_value`, with any style).
fn labelled(ui: &mut egui::Ui, name: &str, text: RichText, value: &str) -> egui::Response {
    let response = ui.label(text);
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
    response
}

/// The opacity of a page drawn while disconnected (DEC-119): readable, but plainly not current.
pub const DIMMED_OPACITY: f32 = 0.45;

/// The accessible name of the top bar's service badge (DEC-119).
pub const SERVICE_BADGE: &str = "Service state";

/// The accessible name of the disconnected banner's heading (DEC-119).
pub const BANNER_HEADING: &str = "Disconnected heading";

/// What the window says while a request to the service timed out (DEC-119, BUSY-BANNER): the service is slow, not
/// stopped; the page keeps its values (aged), without the red banner.
pub const BUSY_TEXT: &str = "The service is busy (a query timed out)";

/// The accessible name of the busy notice.
pub const BUSY_NOTICE: &str = "Busy notice";

/// What a live value reads while disconnected (DEC-119).
pub const NO_LIVE_VALUE: &str = "\u{2013}";

/// How long a started agent may take to appear in the collector's status before its Start button is enabled again.
pub const AGENT_START_WAIT_US: i64 = 30_000_000;

/// What the window says when the agent it started as process `pid` ended with `code` before the service listed it
/// (item 207, R13-F01): another agent that did not give way, a refusal at the start check, or the code (a Windows
/// status such as an access violation in hexadecimal).
pub fn agent_exit_note(pid: u32, code: u32) -> String {
    use crate::ui::local::{AGENT_EXIT_ALREADY_RUNNING, AGENT_EXIT_REFUSED};
    match code {
        AGENT_EXIT_ALREADY_RUNNING => "The agent could not start: another Perfy agent runs in this session, the \
             service does not list it, and it did not close. End perfy-agent.exe in Task Manager (Details), or sign \
             out and in again."
            .to_owned(),
        // Item 496 (W-10, W-13): the account's rule in words, and the place in full.
        AGENT_EXIT_REFUSED => format!(
            "The agent started as process {pid} refused to run: it runs only for the account that installed Perfy, \
             and never as administrator. Open Perfy from the Start menu, signed in with that account; {AGENT_ROW}"
        ),
        0..=255 => format!(
            "The agent started as process {pid} ended with code {code} before the service listed it; {AGENT_ROW}"
        ),
        _ => format!(
            "The agent started as process {pid} ended with code 0x{code:08X} before the service listed it; \
             {AGENT_ROW}"
        ),
    }
}

/// Where the agent notes send the reader (item 496, W-13: "see About" did not say where on About).
pub const AGENT_ROW: &str = "the row Perfy agent of About, Sources says its state";

/// The agent note while another agent, which a `--replace` start left because it is starting, has yet to be listed
/// by the service (review L3 of item 207).
pub const AGENT_STARTING: &str =
    "Another Perfy agent is starting in this session; Perfy waits for the service to list it";

/// The start of the agent note after the window started the agent by itself (AGENT-AUTOSTART, DEC-180).
pub const AUTOSTARTED: &str = "Perfy started the agent by itself.";

/// The start of the agent note after the window's own start of the agent failed (AGENT-AUTOSTART, DEC-180).
pub const AUTOSTART_FAILED: &str = "Perfy tried to start the agent by itself.";

/// How often the window asks the service's history and recording settings while connected (#87, #88), besides at
/// each connection, after each change and on F5: a stop made elsewhere shows within this time.
pub const SETTINGS_REFRESH_US: i64 = 60_000_000;

/// The accessible name of the top bar's "Times in UTC+02:00" (UIR-42).
pub const TIME_OFFSET: &str = "Time offset";

/// The key of the disconnected banner's "Details" in ui.toml's `[sections]` (UIR-37).
const BANNER_DETAILS: &str = "banner_details";

/// The hover text of a side-bar entry whose page is not built yet.
pub const NOT_AVAILABLE: &str = "Not available yet";

/// Age beyond which the live label reads "label stale": 3 s past the time a label is written, which is
/// [`perfy_analyze::pipeline::LOOKAHEAD`] seconds after its own second (the classifier writes one label per second,
/// each settled with the two seconds after it, DEC-224).
pub const LABEL_STALE_US: i64 = 3_000_000 + perfy_analyze::pipeline::LOOKAHEAD as i64 * 1_000_000;

/// The longest time between two frames of the window while nothing else asks for one and no live data arrives
/// (UIR-07): ages, staleness and the reconnect countdown move with the clock.
pub const REPAINT_PERIOD: std::time::Duration = std::time::Duration::from_secs(1);

/// How much later than [`REPAINT_PERIOD`] the frame after one that drew live data is asked for (P-F05 of the 0.2.4
/// audit). The service sends a batch of live data every second and each batch asks for its own frame
/// ([`crate::ui::wake_window`]), so this timer is only what draws the window when a batch does not come. Asked at the
/// period itself it fired within some milliseconds of the next batch's frame, before or after it, and the window drew
/// up to two frames per second of data; this much later, a batch up to a quarter of a second late is still drawn by
/// one frame.
pub const LIVE_GRACE: std::time::Duration = std::time::Duration::from_millis(250);

/// The delay after which a frame asks for the next one: [`REPAINT_PERIOD`], and [`LIVE_GRACE`] more when live data
/// arrived since the frame before.
pub fn repaint_delay(live_data_arrived: bool) -> std::time::Duration {
    if live_data_arrived {
        REPAINT_PERIOD.saturating_add(LIVE_GRACE)
    } else {
        REPAINT_PERIOD
    }
}

/// Where the size of the page's content as laid out in the last pass is kept.
fn page_size_id() -> egui::Id {
    egui::Id::unique("perfy-page-size")
}

/// The size of the page's content (what its scroll bar spans) as laid out in the last pass; `None` before one. A
/// card drawn as its place only keeps it (item 509).
pub fn page_content_size(ctx: &egui::Context) -> Option<egui::Vec2> {
    ctx.data(|d| d.get_temp(page_size_id()))
}

/// The countdown text of the disconnected banner, rounded up to whole seconds.
fn next_attempt_text(retry_in: std::time::Duration) -> String {
    if retry_in.is_zero() {
        return "Reconnecting".to_owned();
    }
    let secs = retry_in.as_micros().div_ceil(1_000_000);
    // BC-225: no line break between the number and its unit.
    format!(
        "Next attempt in {}",
        crate::ui::format::with_unit(&secs.to_string(), "s")
    )
}

/// A function that opens a new feed on a console-host pipe (debug builds: the developer pipe setting).
pub type Reconnector = Box<dyn FnMut(Endpoint) -> Box<dyn Feed>>;

/// What the application is built from.
pub struct AppConfig {
    pub feed: Box<dyn Feed>,
    /// "Now" for time ranges when no live frame has arrived.
    pub clock: Arc<dyn Clock>,
    pub zone: TimeZone,
    /// `None`: preferences are not persisted (tests, screenshots).
    pub prefs_store: Option<PrefsStore>,
    /// Preferences to start with when there is no store.
    pub prefs: Prefs,
    /// Local checks and the agent start (`local::SystemLocal` in the window, `local::FixedLocal` in tests).
    pub local: Box<dyn crate::ui::local::Local>,
    /// The pipe in use, shown in Settings; `None` for the in-memory trace source.
    pub endpoint: Option<Endpoint>,
    /// Debug builds only: switches to a console-host pipe.
    pub reconnector: Option<Reconnector>,
}

/// How often the window reads the Windows accent colour again, seconds (DEC-175).
pub const ACCENT_PERIOD: f64 = 2.0;

/// The application state.
pub struct App {
    feed: Box<dyn Feed>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) zone: TimeZone,
    pub(crate) prefs: Prefs,
    pub(crate) prefs_note: Option<String>,
    pub(crate) prefs_store: Option<PrefsStore>,
    /// What the window keeps between sessions besides `prefs`, written to the same file (UIR-36, UIR-37).
    pub(crate) view: ViewState,
    pub(crate) profile: FormatProfile,
    pub(crate) endpoint: Option<Endpoint>,
    pub(crate) reconnector: Option<Reconnector>,
    pub(crate) dev_pipe: String,
    pub(crate) dev_pipe_note: Option<String>,
    /// The look installed in the context; `None` until the embedded fonts are in effect.
    /// The look installed in the context: the look with the accent of [`App::windows_accent`] or its own.
    installed_look: Option<crate::ui::look::Look>,
    /// The Windows accent colour last read (DEC-175) and when (egui input time, seconds).
    windows_accent: Option<eframe::egui::Color32>,
    accent_read_at: f64,
    /// The side bar is a rail of icons this frame: the window is narrower than the look's `rail_below`.
    nav_rail: bool,
    pub page: Page,
    /// Where the window was put at start (WINDOW-PLACE) and how many frames it was nudged towards it: the window is
    /// created at the system's place and moved to the placement within the first frames, which also covers a monitor
    /// of another scale than the one it was created on. `None` once there (or when no placement was computed).
    placing: Option<(crate::ui::window_place::Placement, u8)>,
    /// The window's place the last time it was neither maximized, minimized nor full screen: what is stored.
    normal_window: Option<WindowRect>,
    /// Whether the window is maximized (stored with the place).
    window_maximized: bool,
    /// The History charts stored by series key, until the catalogue arrives and they are resolved (UIR-37).
    pending_charts: Option<Vec<Vec<crate::ui::prefs::SeriesRef>>>,
    /// Whether the History charts were set this session (stored or default), so that they may be stored.
    charts_known: bool,
    /// The collapsing headers whose stored state was applied this session (`App::section_initial`).
    sections_applied: std::collections::BTreeSet<String>,
    /// The window's context, from the first frame on: [`App::save_view`] reads the window's place from it.
    ctx: Option<egui::Context>,
    pub model: Model,
    pub(crate) history: pages::history::HistoryState,
    pub(crate) compare: pages::compare::CompareState,
    pub(crate) advice: pages::advice::AdviceState,
    /// Know your PC: the lesson shown and "Show all topics", for this session only (DEC-157).
    pub(crate) learn: pages::learn::LearnState,
    /// The Hardware support card's "Save the report" (HW-REPORT-BUTTON).
    pub(crate) report: crate::ui::report_save::ReportSave,
    /// What the card's "Copy the report" last did (DEC-248, HRS-1); `None` before the first copy.
    pub(crate) support_copied: Option<crate::ui::report_save::Copied>,
    /// What the card's "Open the issue form" last did (item 439): `Ok` once Windows took the address, the reason
    /// otherwise; `None` before the first click.
    pub(crate) support_form: Option<Result<(), String>>,
    pub(crate) timeline: pages::timeline::TimelineState,
    /// The window's Timeline answers, which Bottlenecks and Measurements read (item 297, one request per key).
    pub(crate) timelines: pages::timeline::cache::TimelineCache,
    pub(crate) sessions: pages::sessions::SessionsState,
    /// The inputs of the estimated power over the local day so far, for the energy of today on the Power (estimated)
    /// tile of Now (DEC-144).
    pub(crate) now_power: crate::ui::power::Asked,
    /// When the records that set the top of Now's tiles were last asked on this connection (item 479, DEC-251).
    pub(crate) now_records: pages::now::tops::Asked,
    /// Now's tiles, kept from one pass to the next until what they read changes (item 509).
    pub(crate) now_strip: pages::now::KeptStrip,
    pub(crate) local: Box<dyn crate::ui::local::Local>,
    /// The local facts, read when Components or About first shows and on "Check again".
    pub(crate) local_facts: Option<crate::ui::local::LocalFacts>,
    /// The outcome of the last agent start.
    pub(crate) agent_note: Option<String>,
    /// Why the last Open Task Manager click opened nothing (NOW-TASK-MANAGER); `None` after a success.
    pub(crate) task_manager_note: Option<String>,
    /// What the last Change components click gave (211c), shown under the button.
    pub(crate) components_note: Option<String>,
    /// Whether the answer to the last Change components click is awaited.
    components_pending: bool,
    /// Whether the window has decided on its own agent start (AGENT-AUTOSTART, DEC-180): once, at the first status.
    agent_autostart_done: bool,
    /// The process id of an agent started from the Start button and not yet listed in the collector's status: the
    /// Start buttons of About and Now stay disabled while it is set (UIR-17, UIR-18). Phase 1 track S
    /// sets and clears it.
    pub(crate) pending_agent_start: Option<u32>,
    /// When the pending agent start began, on the UI clock.
    pending_agent_since: Option<Timestamp>,
    /// The pending start's ALREADY_RUNNING exit (review L3 of item 207): the window waits for the service to list
    /// the other agent, which may be starting, until the end of the wait.
    pending_agent_exit: Option<u32>,
    next_request: u64,
    applied_theme: Option<ThemePreference>,
    /// The text size last applied as the window's zoom factor.
    applied_text_size: Option<TextSize>,
    /// The text size whose minimum window size was last sent (PG-08); the native options set the normal size's.
    min_size_for: TextSize,
    /// The window title last sent to the viewport.
    applied_title: Option<String>,
    /// F5 was pressed this frame: the current page re-runs its query ([`App::take_page_refresh`]).
    page_refresh: bool,
    /// Settings shows the preferences as saved although there is no store (the README images).
    pub(crate) prefs_shown_saved: bool,
    /// What draws a page ([`pages::show_page`]; tests replace it to make a page fail, BC-760).
    page_drawer: PageDrawer,
    /// What runs inside a part's boundary before it draws ([`App::draw_part`]; tests make a part fail with it).
    part_hook: PartHook,
    /// The pages, and the parts of pages with a boundary of their own, that panicked while drawing, with their
    /// back-off (BC-760, item 298).
    page_faults: PageFaults,
    /// What Now holds while it is paused (NOW-PAUSE); `None` while it shows live values.
    pub(crate) now_pause: Option<pages::now::Pause>,
    /// Settings' History and recording card: its open confirmation and the change in flight (#87, #88).
    pub(crate) recording: pages::recording::RecordingState,
    /// When the settings were last asked on this connection, on the UI clock; `None` asks at the next frame.
    settings_asked: Option<Timestamp>,
    /// When the history span was last asked (item 219), while Settings is shown.
    span_asked: Option<Timestamp>,
    /// Whether a live frame was taken from the feed since the last frame of the window was drawn
    /// ([`repaint_delay`]).
    live_since_draw: bool,
}

impl App {
    /// Settings shows the preferences as an installed window does ("Saved per user in %APPDATA%\Perfy\ui.toml")
    /// although this window has no store and writes nothing: for the README images (`gallery --readme`), whose
    /// window is a screenshot session.
    pub fn show_prefs_as_saved(&mut self) {
        self.prefs_shown_saved = true;
    }

    pub fn new(config: AppConfig) -> App {
        let (prefs, view, prefs_note) = match &config.prefs_store {
            Some(store) => store.load(),
            None => (config.prefs, ViewState::default(), None),
        };
        let profile = FormatProfile::with_style(prefs.number_style, config.zone.clone());
        let page = view
            .page
            .as_deref()
            .and_then(Page::from_key)
            .unwrap_or(Page::Now);
        let window_maximized = view.window.is_some_and(|w| w.maximized);
        let compare = compare_state(&view.compare);
        let history = match view.history.range.as_deref().and_then(range_from_key) {
            Some(preset) => pages::history::HistoryState::with_range(preset),
            None => pages::history::HistoryState::default(),
        };
        let pending_charts = view.history.charts.clone();
        let timeline_view = view.timeline;
        let agent_session = for_endpoint(config.local.agent_session(), config.endpoint.as_ref());
        App {
            feed: config.feed,
            clock: config.clock,
            zone: config.zone,
            prefs,
            prefs_note,
            prefs_store: config.prefs_store,
            view,
            profile,
            endpoint: config.endpoint,
            reconnector: config.reconnector,
            dev_pipe: String::new(),
            dev_pipe_note: None,
            page,
            placing: None,
            normal_window: None,
            window_maximized,
            ctx: None,
            model: Model::in_session(agent_session),
            history,
            pending_charts,
            charts_known: false,
            sections_applied: std::collections::BTreeSet::new(),
            compare,
            advice: pages::advice::AdviceState::default(),
            learn: pages::learn::LearnState::default(),
            report: crate::ui::report_save::ReportSave::default(),
            support_copied: None,
            support_form: None,
            timeline: pages::timeline::TimelineState::with_view(timeline_view),
            timelines: pages::timeline::cache::TimelineCache::default(),
            sessions: pages::sessions::SessionsState::default(),
            now_power: crate::ui::power::Asked::default(),
            now_records: pages::now::tops::Asked::default(),
            now_strip: pages::now::KeptStrip::default(),
            local: config.local,
            local_facts: None,
            agent_note: None,
            task_manager_note: None,
            components_note: None,
            components_pending: false,
            agent_autostart_done: false,
            pending_agent_start: None,
            pending_agent_since: None,
            pending_agent_exit: None,
            next_request: 1,
            applied_theme: None,
            installed_look: None,
            windows_accent: None,
            accent_read_at: f64::NEG_INFINITY,
            nav_rail: false,
            applied_text_size: None,
            min_size_for: TextSize::Normal,
            applied_title: None,
            page_refresh: false,
            prefs_shown_saved: false,
            page_drawer: pages::show_page,
            part_hook: no_part_hook,
            page_faults: PageFaults::default(),
            now_pause: None,
            recording: pages::recording::RecordingState::default(),
            settings_asked: None,
            span_asked: None,
            live_since_draw: false,
        }
    }

    /// Replaces what draws a page, so that a test can make one page fail and show that the others keep working
    /// (BC-760). The window never calls it.
    pub fn set_page_drawer(&mut self, drawer: PageDrawer) {
        self.page_drawer = drawer;
    }

    /// The fault of `page` if its last draw panicked, `None` once it draws again (BC-760).
    pub fn page_fault(&self, page: Page) -> Option<&PageFault> {
        self.page_faults.get(page)
    }

    /// Sets what runs inside a part's fault boundary before the part draws, so that a test can make one part of a
    /// page fail and show that the rest of the page keeps drawing (item 298). The window never calls it.
    pub fn set_part_hook(&mut self, hook: PartHook) {
        self.part_hook = hook;
    }

    /// The fault of `part` of `page` if its last draw panicked, `None` once it draws again (item 298).
    pub fn part_fault(&self, page: Page, part: guard::Part) -> Option<&PageFault> {
        self.page_faults.get(guard::Boundary { page, part })
    }

    /// Every fault on `page`, its own and those of its parts (item 298): a part's boundary catches a panic that the
    /// page's would otherwise show, so a check of the page's own fault alone misses it.
    pub fn faults_on(&self, page: Page) -> Vec<(guard::Part, &PageFault)> {
        self.page_faults.on_page(page)
    }

    /// Draws `part` of the current page with `draw` inside a fault boundary of its own (item 298, AGENTS.md section
    /// 15): a panic is caught there, and a notice named [`guard::PART_NOTICE`] takes the part's place, saying that the
    /// `rest` of the page keeps working, until the back-off ends or "Try again now" is pressed. Returns what `draw`
    /// returned, `None` while the notice stands.
    pub(crate) fn draw_part<R>(
        &mut self,
        ui: &mut egui::Ui,
        (part, title, rest): (guard::Part, &str, &str),
        draw: impl FnOnce(&mut egui::Ui, &mut App) -> R,
    ) -> Option<R> {
        let at = guard::Boundary {
            page: self.page,
            part,
        };
        let now = ui.input(|i| i.time);
        if let Some(fault) = self.page_faults.waiting(at, now).cloned() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(
                    fault.retry_in(now).clamp(0.0, guard::MAX_RETRY_S),
                ));
            if guard::part_notice(ui, title, rest, &fault, now) {
                self.page_faults.retry_now(at);
                ui.ctx().request_repaint();
            }
            return None;
        }
        let hook = self.part_hook;
        match guard::catch(|| {
            hook(self, part);
            draw(ui, self)
        }) {
            Ok(drawn) => {
                self.page_faults.clear(at);
                Some(drawn)
            }
            Err(caught) => {
                self.page_faults.record(at, now, caught.detail());
                if let Some(fault) = self.page_faults.get(at).cloned() {
                    guard::part_notice(ui, title, rest, &fault, now);
                }
                ui.ctx().request_repaint();
                None
            }
        }
    }

    /// Draws the current page; a panic is caught at the page's boundary and a notice takes its place until the
    /// back-off ends or "Try again now" is pressed (BC-760, AGENTS.md section 15). Nothing else is affected.
    fn draw_page(&mut self, ui: &mut egui::Ui) {
        let page = self.page;
        let now = ui.input(|i| i.time);
        if let Some(fault) = self.page_faults.waiting(page, now).cloned() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(
                    fault.retry_in(now).clamp(0.0, guard::MAX_RETRY_S),
                ));
            if guard::notice(ui, page.title(), &fault, now) {
                self.page_faults.retry_now(page);
                ui.ctx().request_repaint();
            }
            return;
        }
        let drawer = self.page_drawer;
        match guard::catch(|| drawer(ui, self, page)) {
            Ok(()) => self.page_faults.clear(page),
            Err(caught) => {
                self.page_faults.record(page, now, caught.detail());
                if let Some(fault) = self.page_faults.get(page).cloned() {
                    guard::notice(ui, page.title(), &fault, now);
                }
                ui.ctx().request_repaint();
            }
        }
    }

    /// The format profile in use.
    pub fn profile(&self) -> &FormatProfile {
        &self.profile
    }

    pub fn prefs(&self) -> Prefs {
        self.prefs
    }

    /// The power supply and price of the estimated whole-PC power (DEC-144).
    pub fn power_setting(&self) -> &crate::ui::prefs::PowerSetting {
        &self.view.power
    }

    /// Changes and stores the power setting (Settings, Power supply; tests and screenshots).
    pub fn set_power_setting(&mut self, setting: crate::ui::prefs::PowerSetting) {
        if setting != self.view.power {
            self.view.power = setting;
            self.save_prefs();
        }
    }

    /// Selects the History range (the screenshot example shows "All").
    pub fn set_history_range(&mut self, range: pages::history::RangePreset) {
        self.history = pages::history::HistoryState::with_range(range);
    }

    /// Whether the History page holds an answer to its latest query.
    pub fn history_answered(&self) -> bool {
        matches!(self.history.data, Some(Ok(_)))
    }

    /// The span of the range Measurements and Bottlenecks share (a selection, a step or a custom range); `None` for a
    /// preset.
    pub fn history_span(&self) -> Option<(Timestamp, Timestamp)> {
        self.history.span()
    }

    /// Opens Know your PC's lesson `id` the next time that page is drawn (tests and screenshots; the window opens a
    /// lesson from its lists and the "Why?" links).
    pub fn open_lesson(&mut self, id: &str) {
        self.learn.open(id);
    }

    /// Know your PC's "Show all topics" (session only).
    pub fn set_learn_show_all(&mut self, on: bool) {
        self.learn.show_all = on;
    }

    /// The process id of an agent start that the collector has not listed yet.
    pub fn pending_agent_start(&self) -> Option<u32> {
        self.pending_agent_start
    }

    /// Whether the Advice page holds an answer (not "being prepared", ADVICE-BG).
    pub fn advice_answered(&self) -> bool {
        self.advice.data.is_some() && !self.advice.is_preparing()
    }

    /// Pulls the feed's events into the model and routes query answers to their pages. The model's clock reading
    /// is set first, so that ages and the reconnect deadline are measured on the wall clock (UIR-07).
    pub fn poll(&mut self) {
        self.model.set_now(self.clock.now_utc());
        for event in self.feed.poll() {
            if matches!(event, Event::Frame(_)) {
                self.live_since_draw = true;
            }
            if matches!(event, Event::Connected { .. }) {
                // #87, #88: the settings are asked again on each connection, and nothing asked on the previous one
                // is waited for.
                self.settings_asked = None;
                self.span_asked = None;
                self.now_records = pages::now::tops::Asked::default();
                self.recording.reset();
            }
            // Item 565: the session of this window, asked again with each connection and each status reply (every
            // 5 s while connected), so that a session switch that keeps the pipe (a Remote Desktop connection that
            // takes the console session over, a reconnection at the computer's own screen) is seen.
            if matches!(event, Event::Connected { .. } | Event::Status(_)) {
                self.refresh_agent_session();
            }
            // BC-761: no page sees a time that its arithmetic could overflow on.
            match self.model.apply(crate::ui::sane::event(event)) {
                Some(Event::Series {
                    request,
                    result,
                    not_read,
                }) => {
                    use crate::ui::pages::timeline::scores::{self, Next, Scope};
                    // Item 282: the stored record of the second Bottlenecks explains.
                    match self.timeline.accept_record(
                        request,
                        &result,
                        &self.model.series,
                        self.model.connected_at,
                    ) {
                        Next::NotOurs => {
                            // Item 283: the score lanes of Bottlenecks, else the History page.
                            let now = self.clock.now_utc();
                            if !self.timeline.score_lanes.accept(request, &result, now) {
                                self.history.accept(request, &result, &not_read);
                            }
                        }
                        Next::Taken => {}
                        Next::AskMinute(at) => scores::ask(self, at, Scope::Minute),
                    }
                }
                Some(Event::SeriesMeans { request, result }) => {
                    let ours = self.timeline.accept_record_means(
                        request,
                        &result,
                        &self.model.series,
                        self.model.connected_at,
                    );
                    if ours == crate::ui::pages::timeline::scores::Next::NotOurs
                        && !self.history.power.accept(request, &result)
                        && !self.now_power.accept(request, &result)
                        // Item 295: the overview of Measurements' whole history.
                        && !self.history.accept_navigator(request, &result)
                    {
                        self.sessions.accept_energy(request, &result);
                    }
                }
                Some(Event::Advice { request, result }) => {
                    self.advice.accept(request, result, self.model.connected_at);
                }
                Some(Event::Compare { request, result }) => {
                    self.compare
                        .accept(request, result, self.model.connected_at);
                }
                Some(Event::Timeline { request, result }) => {
                    // Item 297: one cache for Bottlenecks and Measurements' lanes item.
                    // Item 618: with the live labels, which tell the end of the range not labelled yet.
                    let live = crate::ui::pages::timeline::cache::LiveLabels {
                        ring: self.model.label_ring(),
                        now: self.clock.now_utc(),
                    };
                    let _ = self
                        .timelines
                        .accept(request, result, self.model.connected_at, &live);
                }
                Some(Event::Explain { request, result }) => {
                    self.timeline
                        .accept_explain(request, result, self.model.connected_at);
                }
                Some(Event::Sessions { request, result }) => {
                    self.sessions.accept(request, result);
                }
                Some(Event::SessionDetail { request, result }) => {
                    self.sessions.accept_detail(request, result);
                }
                Some(Event::Superseded { request }) => {
                    // BC-2963: a request a newer one of its kind replaced unsent; its owner asks again.
                    let _ = self.timelines.superseded(request)
                        || self.timeline.superseded(request)
                        || self.sessions.superseded(request);
                }
                Some(Event::SettingsChanged { change, result }) => {
                    self.recording.accept(change, &result);
                    let started = matches!(
                        (change, &result),
                        (
                            SettingsChange::Recording(true),
                            Ok(perfy_wire::settings::SettingsReply {
                                recording: perfy_wire::settings::Recording::On,
                                ..
                            })
                        )
                    );
                    if started {
                        self.agent_after_recording_on();
                    }
                }
                _ => {}
            }
        }
        self.settle_agent_start();
        self.autostart_agent();
        self.restore_history_charts();
        // Item 298 (BC-2971): the lanes item offered to a list stored before it is settled whatever the page shown.
        self.history.settle_stored(&self.model);
        self.ask_settings();
    }

    /// Asks the history and recording settings (#87, #88) at each connection and every [`SETTINGS_REFRESH_US`]
    /// while connected. Over a service older than protocol 7 the session sends nothing and answers at once.
    fn ask_settings(&mut self) {
        if !self.model.is_connected() {
            return;
        }
        let now = self.clock.now_utc();
        let due = self
            .settings_asked
            .is_none_or(|t| now.micros_since(t) >= SETTINGS_REFRESH_US || now < t);
        if due {
            self.settings_asked = Some(now);
            self.send(Command::Settings);
        }
        // Item 219: the age of the stored history, so that a shortening that deletes nothing is not asked; only while
        // Settings is shown (security review of 219, L2: a store-wide read, not every minute on every page), at once
        // when it opens and every minute while it stays open.
        let span_due = self.page == Page::Settings
            && (self.model.history_span.is_none() && self.span_asked.is_none()
                || self
                    .span_asked
                    .is_some_and(|t| now.micros_since(t) >= SETTINGS_REFRESH_US || now < t));
        if span_due {
            self.span_asked = Some(now);
            self.send(Command::HistorySpan);
        }
    }

    /// RS-5 (DEC-185, DEC-189): the window that turned recording on starts the agent, which the stop ended, on the
    /// installed service only (a console host's agent would be the service's), whether or not the agent starts at
    /// sign-in: the user who turns recording on wants what the stop ended back.
    fn agent_after_recording_on(&mut self) {
        let service = self
            .endpoint
            .as_ref()
            .is_some_and(|e| e.name == perfy_ipc::name::UI_PIPE);
        // Item 565 (BC-3515): an agent started from another session than the console's is not counted.
        self.refresh_agent_session();
        if service && self.model.agent_session.counts_agent_started_here() {
            self.start_agent();
        }
    }

    /// AGENT-AUTOSTART (DEC-180): the window opened on the installed service, whose first status says no agent runs
    /// in this session, starts the agent once by itself, as the Start buttons do, while the agent starts at sign-in
    /// (`Local::agent_starts_at_sign_in`: an agent turned off in Windows' Startup apps stays off). An upgrade ends the
    /// agent and Restart Manager does not start it again under Administrator protection (DEC-111); the window, which
    /// the upgrade closes too, is the first thing the user opens. Only at the first status (in the console session,
    /// item 565): an agent that ends while the window is open (the user quit it) is not started again; a console
    /// host's window starts nothing (its agent would be the installed service's).
    fn autostart_agent(&mut self) {
        if self.agent_autostart_done {
            return;
        }
        let Some(missing) = self.model.status.as_ref().map(|s| s.no_agent_in_session) else {
            return;
        };
        // Item 565: an agent started from another session than the console's is not counted, so the start waits for
        // the first status this window gets in the console session (its session can become the console's later; a
        // session switch can also leave no console session for a moment).
        if !self.model.agent_session.counts_agent_started_here() {
            return;
        }
        self.agent_autostart_done = true;
        let service = self
            .endpoint
            .as_ref()
            .is_some_and(|e| e.name == perfy_ipc::name::UI_PIPE);
        if missing && service && self.local.agent_starts_at_sign_in() {
            self.start_agent();
            let started = self.pending_agent_start.is_some();
            self.agent_note = self.agent_note.take().map(|note| {
                if started {
                    format!("{AUTOSTARTED} {note}")
                } else {
                    format!("{AUTOSTART_FAILED} {note}")
                }
            });
        }
    }

    /// Once the catalogue is known: the stored History charts, resolved by series key, replace the defaults
    /// (UIR-37), the estimated wall power chart and the lanes item in their places (DEC-214, item 298). Charts whose
    /// series are all gone are dropped; if none is left, or none was stored, the defaults apply (BC-325). A list
    /// stored before the lanes item (no `layout` key) gets it once at its top if it is the former Overview
    /// (`HistoryState::offer_lanes`, settled by [`App::poll`] whatever the page shown).
    fn restore_history_charts(&mut self) {
        if self.charts_known || self.model.series.is_empty() {
            return;
        }
        self.charts_known = true;
        let Some(stored) = self.pending_charts.take() else {
            return;
        };
        let keys = self.model.series.values().map(|s| (s.id, &s.desc.key));
        let charts = resolve_layout(&stored, keys);
        if !charts.is_empty() {
            self.history.restore_charts(charts);
            if self.view.history.layout.is_none() {
                self.history.offer_lanes();
            }
        }
    }

    /// Opens Measurements on its estimated wall power chart (DEC-214): the chart is added at the end once the charts
    /// are set, if the page has none and room, and the page scrolls to it. The click on Now's Power (estimated) tile
    /// while a power supply is set; tests.
    pub fn open_power_chart(&mut self) {
        self.page = Page::History;
        self.history.want_power_chart();
    }

    /// Whether F5 asked the current page to run its query again this frame; the page that reads it clears it.
    /// History reads it in its range bar and Compare before its "Compare the windows" button (kittests
    /// `f5_queries_the_history_charts_again_in_both_themes`, `f5_compares_the_current_choices_in_both_themes`);
    /// Advice is refreshed by the shell.
    pub fn take_page_refresh(&mut self) -> bool {
        std::mem::take(&mut self.page_refresh)
    }

    /// The window title: the problem in the taskbar and in Alt+Tab (UIR-09, DEC-119), "Perfy - service not
    /// running" while the service is stopped.
    pub fn window_title(&self) -> String {
        match &self.model.connection {
            Connection::Disconnected { error, .. } => {
                format!("{} - {}", crate::ui::TITLE, error.title_problem())
            }
            _ => crate::ui::TITLE.to_owned(),
        }
    }

    /// The opacity the current page is drawn with: [`DIMMED_OPACITY`] while disconnected, except on Settings
    /// (DEC-119); 1 otherwise.
    pub fn page_opacity(&self) -> f32 {
        page_opacity(self.page, &self.model.connection)
    }

    /// The keyboard shortcuts (UIR-09): Ctrl+1.. the numbered pages, Ctrl+, Settings, F5 refresh or reconnect;
    /// Ctrl+Plus, Ctrl+Minus and Ctrl+0 the text size (UIR-36).
    fn shortcuts(&mut self, ctx: &egui::Context) {
        let (chosen, refresh) = ctx.input_mut(|i| {
            let mut chosen = None;
            // Every Ctrl+digit press is taken here, by its physical key, so that egui's zoom (Ctrl+Minus, the 6 key
            // on a symbol-row layout) never sees it (BC-335).
            i.events.retain(|e| match ctrl_digit(e) {
                Some(n) => {
                    if let Some(page) = Page::of_digit(n) {
                        chosen = Some(page);
                    }
                    false
                }
                None => true,
            });
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma) {
                chosen = Some(Page::Settings);
            }
            (chosen, i.consume_key(egui::Modifiers::NONE, egui::Key::F5))
        });
        if let Some(page) = chosen {
            self.page = page;
        }
        // Ctrl+Plus, Ctrl+Minus and Ctrl+0 step the saved text size (UIR-36) instead of egui's unsaved zoom, which
        // is off (`App::ui`). Ctrl+digit presses were taken above, so the 6 key of a symbol-row layout is never
        // Ctrl+Minus here.
        let size = self.view.text_size;
        let step = ctx.input_mut(|i| {
            let mut key = |k| i.consume_key(egui::Modifiers::COMMAND, k);
            if key(egui::Key::Num0) {
                Some(TextSize::Normal)
            } else if key(egui::Key::Plus) | key(egui::Key::Equals) {
                Some(size.larger())
            } else if key(egui::Key::Minus) {
                Some(size.smaller())
            } else {
                None
            }
        });
        if let Some(size) = step {
            self.set_text_size(size);
        }
        if refresh {
            self.refresh();
        }
    }

    /// F5: reconnect while disconnected; otherwise refresh status and diagnostics and the current page's query.
    fn refresh(&mut self) {
        if matches!(self.model.connection, Connection::Disconnected { .. })
            || self.model.busy.is_some()
        {
            self.send(Command::Reconnect);
            return;
        }
        self.send(Command::Refresh);
        // The history and recording settings are asked again at the end of this frame's poll, the tiles' records
        // by Now.
        self.settings_asked = None;
        self.span_asked = None;
        self.now_records = pages::now::tops::Asked::default();
        if self.page == Page::Advice && !self.advice.is_pending() {
            // The page requests again when it holds no answer.
            self.advice = pages::advice::AdviceState::default();
        }
        self.page_refresh = true;
    }

    /// Sends a command to the feed.
    pub(crate) fn send(&mut self, command: Command) {
        self.feed.send(command);
    }

    /// A new request id for a query.
    pub(crate) fn request_id(&mut self) -> u64 {
        let id = self.next_request;
        self.next_request += 1;
        id
    }

    /// The end of the time ranges ending now: the wall clock, so that a stalled collector shows as an empty right
    /// edge rather than a frozen window (UIR-07, BC-155); at least just after the latest live tick, so that the
    /// newest sample stays inside the range when the clock reads the tick's own second.
    pub(crate) fn range_end(&self) -> Timestamp {
        let now = self.clock.now_utc();
        self.model
            .latest_tick
            .and_then(|t| t.checked_add_micros(1_000_000))
            .map_or(now, |after| after.max(now))
    }

    /// Changes and stores the preferences.
    pub(crate) fn set_prefs(&mut self, prefs: Prefs) {
        if prefs == self.prefs {
            return;
        }
        self.prefs = prefs;
        self.profile = FormatProfile::with_style(prefs.number_style, self.zone.clone());
        self.save_prefs();
    }

    /// Dismisses Now's hardware support line for the limitations the loaded model has now (see
    /// [`App::dismiss_support`]): for the README images (`gallery --readme`), whose generic machine is assessed
    /// Partial. Components keeps showing the assessment.
    #[doc(hidden)]
    pub fn dismiss_support_for_screenshots(&mut self) {
        let keys = self.model.support().limit_keys();
        self.dismiss_support(keys);
    }

    /// Hides Now's hardware support line while its limitations are `keys` (DEC-151) and stores that at once, so a
    /// dismissal survives a window that is closed without saving its view.
    pub(crate) fn dismiss_support(&mut self, mut keys: std::collections::BTreeSet<String>) {
        // DEC-166: the dismissed off notices of Now share the set (`ui::off::DISMISS_PREFIX`) and are kept.
        keys.extend(
            self.view
                .support_dismissed
                .iter()
                .filter(|k| k.starts_with(crate::ui::off::DISMISS_PREFIX))
                .cloned(),
        );
        self.view.support_dismissed = keys;
        self.save_prefs();
    }

    /// Writes the preferences and the view state to the store, if any; a failure becomes the Settings note.
    pub(crate) fn save_prefs(&mut self) {
        if let Some(store) = &self.prefs_store {
            self.prefs_note = store
                .save(&self.prefs, &self.view)
                .err()
                .map(|e| format!("preferences not saved: {}", e.kind()));
        }
    }

    /// Stores what the window keeps between sessions (UIR-37): the page shown, the window's place (its outer
    /// position and inner size) and the Compare choices. eframe calls it when the window closes.
    pub fn save_view(&mut self) {
        self.view.page = Some(self.page.key().to_owned());
        self.view.timeline.details = self.timeline.details;
        self.view.timeline.shade = self.timeline.shade;
        self.view.compare = compare_view(&self.compare);
        self.view.history.range = RANGE_KEYS
            .iter()
            .find(|(p, _)| *p == self.history.range)
            .map(|(_, key)| (*key).to_owned());
        // Charts not set this session (no catalogue yet), or none of whose series the current catalogue names (it
        // is empty or was replaced since), keep what was stored; no chart at all is stored as "the defaults"
        // (BC-325). The estimated wall power chart and the lanes item are stored in their places as their reserved keys
        // (DEC-214, item 298), with the form of the list (`prefs::LAYOUT_LANES`); a page of them only is stored as it
        // is. A list stored before the lanes item keeps its earlier form while the item's one-time offer waits to be
        // settled (BC-2971: the window closed before the model could judge the list), so that it is offered again.
        if self.charts_known {
            use crate::ui::prefs::SeriesRef;
            let charts: Vec<Vec<SeriesRef>> = self
                .history
                .charts
                .iter()
                .map(|chart| {
                    if chart.is_power() {
                        return vec![SeriesRef::wall_power()];
                    }
                    if chart.is_lanes() {
                        return vec![SeriesRef::context_lanes()];
                    }
                    chart
                        .iter()
                        .filter_map(|id| self.model.series.get(id))
                        .map(|s| SeriesRef {
                            metric: s.desc.key.metric.as_str().to_owned(),
                            entity: s.desc.key.entity.as_str().to_owned(),
                            source: s.desc.key.source.as_str().to_owned(),
                        })
                        .collect::<Vec<_>>()
                })
                .filter(|chart| !chart.is_empty())
                .collect();
            let named = charts.iter().any(|chart| {
                !matches!(chart.as_slice(), [r] if r.is_wall_power() || r.is_context_lanes())
            });
            let reserved_only = !self
                .history
                .charts
                .iter()
                .any(pages::history::Chart::of_series);
            if self.history.charts.is_empty() {
                self.view.history.charts = None;
            } else if named || reserved_only {
                self.view.history.charts = Some(charts);
                if !self.history.lanes_offer_pending() {
                    self.view.history.layout = Some(crate::ui::prefs::LAYOUT_LANES);
                }
            }
        }
        // The place of the window as it was last seen un-maximized, with the maximized flag (WINDOW-PLACE).
        if let Some(rect) = self.normal_window {
            self.view.window = Some(WindowRect {
                maximized: self.window_maximized,
                ..rect
            });
        } else if let Some(w) = self.view.window.as_mut() {
            w.maximized = self.window_maximized;
        }
        self.save_prefs();
    }

    /// The stored state of the collapsing header `key` (a bare TOML key, unique in the window), the first time the
    /// header is drawn this session; `None` afterwards and when nothing is stored. Pass it to
    /// `CollapsingHeader::open`, then give the header's state to [`App::section_record`] (UIR-37).
    pub(crate) fn section_initial(&mut self, key: &str) -> Option<bool> {
        if self.sections_applied.contains(key) {
            return None;
        }
        self.sections_applied.insert(key.to_owned());
        self.view.sections.get(key).copied()
    }

    /// Notes whether the collapsing header `key` is open, for [`App::save_view`] (UIR-37).
    pub(crate) fn section_record(&mut self, key: &str, open: bool) {
        if self.view.sections.get(key) != Some(&open) {
            self.view.sections.insert(key.to_owned(), open);
        }
    }

    /// The text size in use (UIR-36).
    pub fn text_size(&self) -> TextSize {
        self.view.text_size
    }

    /// The window opened at `placement` (`ui::window_place`): the first frames move and size it exactly, and it is
    /// maximized afterwards when the stored place says so (WINDOW-PLACE).
    #[must_use]
    pub fn with_window_placement(
        mut self,
        placement: Option<crate::ui::window_place::Placement>,
    ) -> App {
        self.placing = placement.map(|p| (p, 0));
        self
    }

    /// Puts the window at its placement while one is pending, else notes its place for [`App::save_view`]: the
    /// outer position in pixels and the inner size in points at a zoom of 1, as long as the window is neither
    /// maximized, minimized nor full screen (the place stored is that of the window before it was maximized).
    fn settle_window(&mut self, ctx: &egui::Context) {
        let (outer, inner, native, maximized, minimized, fullscreen) = ctx.input(|i| {
            let v = i.viewport();
            (
                v.outer_rect,
                v.inner_rect,
                v.native_pixels_per_point,
                v.maximized,
                v.minimized,
                v.fullscreen,
            )
        });
        let zoom = ctx.zoom_factor();
        let native = native.unwrap_or(1.0);
        if let Some((target, tries)) = self.placing {
            let commands = crate::ui::window_place::commands(&target, outer, inner, native, zoom);
            if commands.is_empty() || tries >= crate::ui::window_place::MAX_TRIES {
                if target.maximized {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
                }
                self.placing = None;
            } else {
                for command in commands {
                    ctx.send_viewport_cmd(command);
                }
                self.placing = Some((target, tries + 1));
            }
            return;
        }
        if let Some(maximized) = maximized {
            self.window_maximized = maximized;
        }
        if maximized != Some(true)
            && minimized != Some(true)
            && fullscreen != Some(true)
            && let (Some(outer), Some(inner)) = (outer, inner)
        {
            let ppp = native * zoom;
            self.normal_window = Some(WindowRect {
                x: outer.min.x * ppp,
                y: outer.min.y * ppp,
                width: inner.width() * zoom,
                height: inner.height() * zoom,
                maximized: false,
            });
        }
    }

    /// Changes and stores the text size; the window's zoom follows at the next frame (UIR-36).
    /// Where the accent colour comes from (DEC-175).
    pub fn accent_source(&self) -> crate::ui::accent::Source {
        self.view.accent
    }

    /// Chooses where the accent colour comes from; saved with the view, applied at the next frame.
    pub fn set_accent_source(&mut self, source: crate::ui::accent::Source) {
        if source == self.view.accent {
            return;
        }
        self.view.accent = source;
        // Read Windows again at once when it becomes the source.
        self.accent_read_at = f64::NEG_INFINITY;
        self.save_prefs();
    }

    pub fn set_text_size(&mut self, size: TextSize) {
        if size == self.view.text_size {
            return;
        }
        self.view.text_size = size;
        self.save_prefs();
    }

    /// Replaces the feed (debug builds: developer pipe).
    pub(crate) fn switch_feed(&mut self, endpoint: Endpoint) {
        if let Some(reconnect) = self.reconnector.as_mut() {
            self.feed = reconnect(endpoint.clone());
            self.endpoint = Some(endpoint);
            self.model = Model::default();
            // Item 623: the new endpoint may be a console host, whose agent texts differ.
            self.refresh_agent_session();
            self.history = pages::history::HistoryState::default();
            self.advice = pages::advice::AdviceState::default();
            self.compare = pages::compare::CompareState::default();
            self.timeline = pages::timeline::TimelineState::default();
            self.timelines = pages::timeline::cache::TimelineCache::default();
            self.sessions = pages::sessions::SessionsState::default();
            self.now_power = crate::ui::power::Asked::default();
            self.now_records = pages::now::tops::Asked::default();
            self.recording.reset();
            self.settings_asked = None;
            self.span_asked = None;
        }
    }

    /// Takes the feed's events and draws one frame of the whole window (the tests, the gallery and the screenshots;
    /// the window itself goes through [`eframe::App`]: `logic`, then `ui`).
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.poll();
        self.draw(ui);
    }

    /// Draws one frame of the whole window from the model as [`App::poll`] left it.
    pub fn draw(&mut self, ui: &mut egui::Ui) {
        // Ages, staleness and the reconnect countdown change without new data: draw at least once a second. While
        // live data arrives, each second's batch asks for its own frame and this timer waits a little longer, for a
        // batch that does not come (P-F05).
        let live = std::mem::take(&mut self.live_since_draw);
        ui.ctx().request_repaint_after(repaint_delay(live));
        if self.applied_theme.is_none() {
            // DEC-174: the embedded Inter and Lucide fonts (a Windows CJK font last on a CJK display language,
            // PG-09). Here rather than in `ui::run`, so that the gallery and the UI tests draw as the window does.
            ui.ctx().set_fonts(crate::ui::fonts::for_display_language());
            // Names and texts from the collector, devices and the store may hold characters no installed font has:
            // they are drawn as a box, never a panic (egui 0.37's default for the window; egui_kittest 0.37 sets
            // `Panic`, so the UI tests draw such text as the window does).
            ui.ctx()
                .set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
            // Until the look is installed (next block), egui's visuals with weak text at the contrast floor.
            crate::ui::apply_visuals(ui.ctx());
            // The text size replaces egui's keyboard zoom, which is not saved (UIR-36, `App::shortcuts`).
            ui.ctx().options_mut(|o| o.zoom_with_keyboard = false);
        }
        // The look's tokens, text styles, spacing and visuals for both themes, once the fonts set above are in effect
        // (egui 0.37 applies them at once in a pass that has laid out no text yet, as the window's first, else from the
        // next pass; the look's text styles name the embedded families).
        // DEC-175: the accent follows Windows unless the user chose Perfy's own, read again every
        // `ACCENT_PERIOD` seconds, so that a change in Windows Settings shows without a restart.
        let now = ui.input(|i| i.time);
        if self.view.accent == crate::ui::accent::Source::Windows
            && now - self.accent_read_at >= ACCENT_PERIOD
        {
            self.windows_accent = self.local.windows_accent();
            self.accent_read_at = now;
        }
        let look = crate::ui::accent::applied(
            crate::ui::look::SLATE,
            self.view.accent,
            self.windows_accent,
        );
        if self.installed_look != Some(look) && crate::ui::fonts::embedded_in_effect(ui.ctx()) {
            crate::ui::look::install(ui.ctx(), look);
            self.installed_look = Some(look);
        }
        if self.applied_theme != Some(self.prefs.theme) {
            ui.ctx().set_theme(self.prefs.theme);
            self.applied_theme = Some(self.prefs.theme);
        }
        if self.ctx.is_none() {
            self.ctx = Some(ui.ctx().clone());
        }
        // The text size scales the whole window over the system's scale (UIR-36).
        if self.applied_text_size != Some(self.view.text_size) {
            ui.ctx().set_zoom_factor(self.view.text_size.zoom());
            self.applied_text_size = Some(self.view.text_size);
        }
        // egui-winit converts a command in points with the zoom in effect when it runs: the window is put at its
        // placement once the zoom set above applies (a new zoom applies at the next pass).
        if (ui.ctx().zoom_factor() - self.view.text_size.zoom()).abs() < 1e-6 {
            self.settle_window(ui.ctx());
            // PG-08: the minimum window keeps its 640 x 400 points of layout at every text size; egui-winit
            // turns the size into pixels with the zoom in effect, so it is sent again once a new size applies.
            if self.min_size_for != self.view.text_size {
                let monitor = ui.ctx().input(|i| i.viewport().monitor_size);
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::MinInnerSize(
                        crate::ui::min_window_size(monitor),
                    ));
                self.min_size_for = self.view.text_size;
            }
        }
        let title = self.window_title();
        if self.applied_title.as_ref() != Some(&title) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.applied_title = Some(title);
        }
        self.shortcuts(ui.ctx());
        // ADVICE-BADGE: the side bar counts the advice to act on, whatever the page.
        pages::advice::keep_fresh(self);
        // HW-REPORT-BUTTON: a report asked for is written once its worker built it, whatever the page.
        crate::ui::report_save::poll(self);
        // Item 434: the names of the programs that hold GPU memory, read while Now shows them.
        if self.page == Page::Now {
            crate::ui::gpu_users::refresh(
                &mut self.model,
                self.local.as_ref(),
                self.clock.now_utc(),
            );
        }
        // DEC-174: the bars on the look's chrome surface, the page on its page surface, with the look's margins.
        let look = crate::ui::look::current(ui.ctx());
        let surfaces = *look.surfaces(ui.visuals().dark_mode);
        let edge = egui::Stroke::new(1.0, surfaces.card_stroke);
        let bar_margin = egui::Margin::symmetric(look.space.m as i8, look.space.s as i8);
        egui::Panel::top("perfy-top")
            .frame(
                egui::Frame::new()
                    .fill(surfaces.chrome)
                    .inner_margin(bar_margin)
                    .stroke(edge),
            )
            .show(ui, |ui| self.top_bar(ui));
        // DEC-174: in a narrow window the side bar is a rail of icons, so that the page keeps its room.
        self.nav_rail = ui.max_rect().width() < look.rail_below;
        egui::Panel::left("perfy-nav")
            .resizable(false)
            .exact_size(if self.nav_rail {
                look.rail_width
            } else {
                look.nav_width
            })
            .frame(
                egui::Frame::new()
                    .fill(surfaces.chrome)
                    .inner_margin(egui::Margin::same(look.space.s as i8))
                    .stroke(edge),
            )
            .show(ui, |ui| self.nav(ui));
        let page_margin = egui::Margin {
            left: if self.nav_rail {
                look.space.m
            } else {
                look.space.xl
            } as i8,
            right: look.space.m as i8,
            top: look.space.m as i8,
            bottom: 0,
        };
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(surfaces.page)
                    .inner_margin(page_margin),
            )
            .show(ui, |ui| {
                if let Connection::Disconnected { error, .. } = &self.model.connection {
                    let error = error.clone();
                    let retry_in = self.model.retry_in().unwrap_or_default();
                    self.disconnected_banner(ui, &error, retry_in);
                } else if self.model.busy.is_some() {
                    self.busy_notice(ui);
                }
                // DEC-184: every page says that recording is stopped, and since when.
                if let Some(since) = self.model.recording_stopped() {
                    pages::recording::banner(ui, self, since);
                }
                let opacity = self.page_opacity();
                // PA-01, BC-373: one scroll state per page, so that a page opens at its own offset, not the last page's.
                let page = egui::ScrollArea::vertical()
                    .id_salt(("page", self.page.title()))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // DEC-119: a page drawn while disconnected is dimmed but stays readable and scrollable.
                        ui.multiply_opacity(opacity);
                        // LUI-38, BC-327: every page ends where the floating scroll bar starts.
                        widgets::clear_of_scroll_bar(ui);
                        self.draw_page(ui);
                    });
                widgets::name_scroll_bars(ui.ctx(), page.id, PAGE_SCROLL);
                ui.ctx()
                    .data_mut(|d| d.insert_temp(page_size_id(), page.content_size));
            });
        // A refresh no page took lapses with the frame.
        self.page_refresh = false;
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        // DEC-174: the top bar is chrome: its text one step under the body size, so that the live line keeps its
        // room beside the time offset in the narrowest window (BC-2850).
        let look = crate::ui::look::current(ui.ctx());
        let chrome = egui::FontId::proportional(look.scale.caption + 0.5);
        ui.style_mut()
            .text_styles
            .insert(egui::TextStyle::Body, chrome.clone());
        ui.style_mut()
            .text_styles
            .insert(egui::TextStyle::Button, chrome);
        ui.horizontal(|ui| {
            // LV-04 (BC-2850): the UTC offset, the one mention outside the range lines (UIR-42, UIR-D17), is laid
            // out first at the right end; the title, connection and live label take the room left of it.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let offset = widgets::named_value(
                    ui,
                    TIME_OFFSET,
                    &crate::ui::glossary::times_in(&self.profile, self.clock.now_utc()),
                    false,
                );
                // LE-29 (U27 C): the label names today's offset; its hover text says that each time uses its own
                // date's, so a time from before a daylight-saving change is not read with this one.
                ui.ctx().accesskit_node_builder(offset.id, |n| {
                    n.set_description(crate::ui::glossary::TIMES_IN_HOVER)
                });
                offset.on_hover_text(crate::ui::glossary::TIMES_IN_HOVER);
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    self.top_bar_status(ui);
                });
            });
        });
    }

    /// The left part of the top bar: the title, the connection state and the live limiter line.
    fn top_bar_status(&mut self, ui: &mut egui::Ui) {
        let look = crate::ui::look::current(ui.ctx());
        ui.label(
            RichText::new(crate::ui::TITLE)
                .size(look.scale.subheading)
                .family(crate::ui::fonts::semibold_in(ui.ctx())),
        );
        if let Connection::Disconnected { error, .. } = &self.model.connection {
            service_badge(ui, error.badge());
        }
        ui.separator();
        // Item 623 (A-12): a console host is not the installed service; the top bar names what it is connected to.
        let server = if is_console_host(self.endpoint.as_ref()) {
            "Console host"
        } else {
            "Service"
        };
        let (text, details, colour) = match &self.model.connection {
            // BC-480 (Y-14): a normal transient state, neutral as in Settings and History.
            Connection::Connecting => (
                "Connecting".to_owned(),
                String::new(),
                ui.visuals().weak_text_color(),
            ),
            Connection::Connected { description, ack } => {
                let state = self
                    .model
                    .status
                    .as_ref()
                    .map_or("connected", |s| match s.state {
                        perfy_wire::ui::ServiceState::Starting => "starting",
                        perfy_wire::ui::ServiceState::Running => "running",
                        perfy_wire::ui::ServiceState::Stopping => "stopping",
                    });
                (
                    format!("{server} {state}"),
                    self.connection_details(description, ack),
                    widgets::ok_colour(ui),
                )
            }
            Connection::Disconnected { error, .. } => (
                error.headline().to_owned(),
                String::new(),
                widgets::error_colour(ui),
            ),
        };
        // A busy service is slow, not stopped: the warning colour, not the error's.
        let (text, colour) = if self.model.busy.is_some()
            && !matches!(self.model.connection, Connection::Disconnected { .. })
        {
            (format!("{server} busy"), widgets::warn_colour(ui))
        } else {
            (text, colour)
        };
        // The pipe, builds and server check are in the hover text; the accessible value carries them too.
        let value = if details.is_empty() {
            text.clone()
        } else {
            format!("{text} ({})", details.replace('\n', "; "))
        };
        let dot = widgets::dot(ui, colour);
        let shown = labelled(ui, "Connection", RichText::new(&text), &value);
        if !details.is_empty() {
            dot.on_hover_text(&details);
            shown.on_hover_text(&details);
        }
        self.limiter_line(ui);
    }

    /// The hover text of a connected state: the pipe, both builds and the server check.
    fn connection_details(&self, description: &str, ack: &perfy_wire::ui::HelloAck) -> String {
        let mut lines = vec![
            description.to_owned(),
            format!(
                "{} build {}, this window {}",
                if is_console_host(self.endpoint.as_ref()) {
                    "console host"
                } else {
                    "service"
                },
                ack.build_id.as_str(),
                perfy_wire::BUILD_ID
            ),
        ];
        if let Some(endpoint) = &self.endpoint {
            lines.push(server_check_sentence(endpoint).to_owned());
        }
        lines.join("\n")
    }

    /// The live limiter line (UIR-08): "Workload: Gaming   Limited by: GPU   High confidence" with the dominant resource's swatch, the codes in
    /// the hover text; "label stale (n s)" in the warning colour when the label is older than [`LABEL_STALE_US`];
    /// hidden when the catalogue has no label series.
    fn limiter_line(&self, ui: &mut egui::Ui) {
        if !self.model.has_label_series() {
            return;
        }
        ui.separator();
        // DEC-119: no live label while disconnected.
        if !self.model.live_values_shown() {
            widgets::named_value(ui, LIMITER_LINE, NO_LIVE_VALUE, false);
            return;
        }
        let Some(label) = self.model.current_label(self.clock.now_utc()) else {
            widgets::named_value(ui, LIMITER_LINE, "Waiting for the classifier", false);
            return;
        };
        if let Some(text) = crate::ui::glossary::stale_label(&label) {
            widgets::dot(ui, widgets::warn_colour(ui));
            widgets::named_value(ui, LIMITER_LINE, &text, false)
                .on_hover_text(crate::ui::glossary::label_hover(&label));
            return;
        }
        // LUI-31: the dot is in the text colour, as the Timeline's limiter lane is neutral (no hue names a resource
        // in one place and a workload or a series in another).
        if label.dominant.is_some() {
            widgets::dot(ui, ui.visuals().text_color());
        } else {
            widgets::dot_space(ui);
        }
        let devices = self.model.device_names();
        let fps = self.model.current_fps();
        widgets::limiter_fields(
            ui,
            LIMITER_LINE,
            &crate::ui::glossary::limiter_fields(&label, &devices, fps),
            &crate::ui::glossary::label_line_with(&label, &devices, fps),
            &crate::ui::glossary::label_hover_with(&label, &devices),
        );
    }

    /// The side bar (UIR-09): the pages in order, then a separator, Settings and About. Every entry takes keyboard focus (Tab,
    /// arrow keys) and names its shortcut in its hover text; an entry whose page is not built yet is marked
    /// disabled for AccessKit, describes itself as "Not available yet" and shows that text on hover and on focus.
    fn nav(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        let after = [Page::Settings, Page::About];
        for page in Page::ALL.into_iter().filter(|p| !after.contains(p)) {
            self.nav_entry(ui, page);
        }
        // DEC-128: Settings follows the pages after a separator, not in the bottom corner; About under it (DEC-212).
        ui.separator();
        for page in after {
            self.nav_entry(ui, page);
        }
    }

    fn nav_entry(&mut self, ui: &mut egui::Ui, page: Page) {
        let title = page.title();
        match page.shortcut() {
            Some(key) => {
                // ADVICE-BADGE: "Advice (5)", the count in the warning colour when an item is an Alert, with the
                // meaning in the accessible name.
                let badge = (page == Page::Advice)
                    .then(|| pages::advice::badge(self))
                    .flatten();
                let selected = self.page == page;
                let response = match badge {
                    Some(badge) => {
                        // Without an alert the count is drawn like the title (ADVICE-BADGE).
                        let colour = (badge.alerts > 0).then(|| widgets::warn_colour(ui));
                        let count = badge.text();
                        let response = crate::ui::kit::nav_item(
                            ui,
                            page.icon(),
                            title,
                            Some((&count, colour)),
                            selected,
                            self.nav_rail,
                        );
                        let name = badge.name();
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(egui::Role::Button, true, selected, &name)
                        });
                        response
                    }
                    None => crate::ui::kit::nav_item(
                        ui,
                        page.icon(),
                        title,
                        None,
                        selected,
                        self.nav_rail,
                    ),
                }
                .on_hover_text(format!("{title} ({key})"));
                if response.clicked() {
                    self.page = page;
                }
            }
            None => {
                let weak = ui.visuals().weak_text_color();
                let response = ui.add(egui::Button::selectable(
                    false,
                    RichText::new(title).color(weak),
                ));
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::Button, false, false, title)
                });
                ui.ctx().accesskit_node_builder(response.id, |node| {
                    node.set_description(NOT_AVAILABLE);
                });
                if response.has_focus() && !response.hovered() {
                    response.show_tooltip_text(NOT_AVAILABLE);
                }
                response.on_hover_text(NOT_AVAILABLE);
            }
        }
    }

    /// The notice of a busy service (BUSY-BANNER): one line in the warning colour above the page, which stays as it
    /// is (not dimmed, values kept), with when the session asks again.
    fn busy_notice(&mut self, ui: &mut egui::Ui) {
        let retry_in = self.model.busy_retry_in().unwrap_or_default();
        // BOUND: a request that stayed busy several times in a row is named with its error, not retried silently.
        let repeated = self
            .model
            .busy
            .as_ref()
            .and_then(|b| b.repeated.as_ref())
            .map(|e| format!("{} ({})", e.cause(), e.detail));
        let mut text = format!("{BUSY_TEXT}. {}", next_attempt_text(retry_in));
        if let Some(r) = &repeated {
            text.push(' ');
            text.push_str(r);
        }
        let shown = ui.vertical(|ui| {
            ui.horizontal(|ui| {
                widgets::dot(ui, widgets::warn_colour(ui));
                ui.label(RichText::new(BUSY_TEXT).strong());
                ui.label(RichText::new(next_attempt_text(retry_in)).weak());
                if ui.button("Try again now").clicked() {
                    self.send(Command::Reconnect);
                }
            });
            if let Some(r) = &repeated {
                ui.label(r);
            }
        });
        // One node for the whole notice.
        ui.interact(
            shown.response.rect,
            ui.scope_id().with("perfy-busy-notice"),
            egui::Sense::hover(),
        )
        .widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, BUSY_NOTICE);
            info.current_text_value = Some(text.clone());
            info
        });
        ui.add_space(6.0);
    }

    /// The disconnected banner (UIR-18, DEC-119): across the page on the alert fill with white text, a heading
    /// that names the state ("The Perfy service is not running"), the cause and what to do (UIR-06), the countdown
    /// (UIR-07) and "Reconnect now", and the raw text under a collapsed "Details".
    fn disconnected_banner(
        &mut self,
        ui: &mut egui::Ui,
        error: &crate::ui::source::SourceError,
        retry_in: std::time::Duration,
    ) {
        let fill = widgets::alert_fill(ui.visuals().dark_mode);
        let shown = egui::Frame::new()
            .fill(fill)
            .corner_radius(4)
            .inner_margin(egui::Margin {
                left: 14,
                right: 10,
                top: 10,
                bottom: 10,
            })
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                widgets::alert_visuals(ui.visuals_mut());
                let heading = error.banner_heading();
                labelled(
                    ui,
                    BANNER_HEADING,
                    RichText::new(heading).heading().strong(),
                    heading,
                );
                // The cause without a first sentence that repeats the heading.
                let cause = error.cause();
                let cause = cause
                    .strip_prefix(heading)
                    .and_then(|rest| rest.strip_prefix(". "))
                    .unwrap_or(&cause);
                labelled(ui, "Cause", RichText::new(cause).strong(), cause);
                ui.horizontal(|ui| {
                    widgets::named_value(ui, "Next attempt", &next_attempt_text(retry_in), false);
                    // The fill as text on white: the same contrast as the banner's text (DEC-119).
                    let reconnect =
                        egui::Button::new(RichText::new("Reconnect now").color(fill).strong())
                            .fill(widgets::ALERT_TEXT);
                    if ui.add(reconnect).clicked() {
                        self.send(Command::Reconnect);
                    }
                });
                let initial = self.section_initial(BANNER_DETAILS);
                let details = egui::CollapsingHeader::new("Details")
                    .id_salt("perfy-banner-details")
                    .default_open(false)
                    .open(initial)
                    .show(ui, |ui| {
                        labelled(
                            ui,
                            "Error detail",
                            RichText::new(&error.detail),
                            &error.detail,
                        );
                    });
                self.section_record(BANNER_DETAILS, details.openness > 0.5);
            });
        let rect = shown.response.rect;
        // One AccessKit node for the whole banner, so that its extent can be checked.
        ui.interact(
            rect,
            ui.scope_id().with("perfy-banner"),
            egui::Sense::hover(),
        )
        .widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Unknown, true, "Disconnected banner")
        });
        ui.add_space(8.0);
    }

    /// Asks the session of this window again ([`crate::ui::agent_session::AgentSession`], item 565): two cheap
    /// session queries, made at each connection, at each status reply (every 5 s while connected) and just before
    /// each start of the agent, never per frame.
    fn refresh_agent_session(&mut self) {
        self.model.agent_session = for_endpoint(self.local.agent_session(), self.endpoint.as_ref());
    }

    /// Starts the agent for the Start buttons of About and Now (UIR-17, UIR-18), unless a start is
    /// pending: the buttons stay disabled ([`App::can_start_agent`]) until the collector lists an agent or
    /// [`AGENT_START_WAIT_US`] passes. Every start path comes here, so the session is asked again first: an agent
    /// started from a session other than the console's would not be counted (item 565, BC-3515).
    pub fn start_agent(&mut self) {
        if !self.can_start_agent() {
            return;
        }
        self.refresh_agent_session();
        if let Some(why) = self.model.agent_session.start_refusal() {
            self.agent_note = Some(format!("The agent did not start: {why}"));
            return;
        }
        match self.local.start_agent() {
            Ok(pid) => {
                self.pending_agent_start = Some(pid);
                self.pending_agent_since = Some(self.clock.now_utc());
                self.pending_agent_exit = None;
                self.agent_note = Some(format!(
                    "Started perfy-agent.exe {} (process {pid}) as you; the service lists it within a few \
                     seconds",
                    crate::ui::local::AGENT_START_ARGS.join(" ")
                ));
            }
            Err(e) => {
                self.agent_note = Some(format!(
                    "The agent did not start: {}",
                    perfy_model::sanitize::text(&e, perfy_model::sanitize::MAX_DETAIL)
                ));
            }
        }
        self.send(Command::Refresh);
    }

    /// The outcome of the last agent start, until the collector lists the agent.
    pub fn agent_note(&self) -> Option<&str> {
        self.agent_note.as_deref()
    }

    /// The click on Now's Open Task Manager (NOW-TASK-MANAGER): Windows Task Manager as this user; a failure is
    /// said under the button until the next click.
    pub fn open_task_manager(&mut self) {
        self.task_manager_note = self
            .local
            .open_task_manager()
            .err()
            .map(|e| format!("Task Manager did not open: {e}"));
    }

    /// The click on Settings' Change components (211c, DEC-194): opens Perfy's setup elevated, through Windows'
    /// administrator approval; what happened is said under the button.
    pub fn change_components(&mut self) {
        if self.components_pending {
            return;
        }
        match self.local.change_components() {
            Ok(()) => {
                self.components_pending = true;
                self.components_note = Some(CHANGE_COMPONENTS_ASKED.to_owned());
            }
            Err(e) => {
                self.components_note = Some(format!(
                    "Perfy's setup did not open: {}",
                    perfy_model::sanitize::text(&e, perfy_model::sanitize::MAX_DETAIL)
                ));
            }
        }
    }

    /// The answer to the last Change components click, once known; `true` while it is awaited (the page asks for
    /// a repaint then).
    pub fn settle_change_components(&mut self) -> bool {
        if !self.components_pending {
            return false;
        }
        match self.local.change_components_outcome() {
            None => true,
            Some(outcome) => {
                self.components_pending = false;
                self.components_note = Some(match outcome {
                    Ok(()) => CHANGE_COMPONENTS_OPEN.to_owned(),
                    Err(e) => format!(
                        "Perfy's setup did not open: {}",
                        perfy_model::sanitize::text(&e, perfy_model::sanitize::MAX_DETAIL)
                    ),
                });
                false
            }
        }
    }

    /// What the last Change components click gave.
    pub fn components_note(&self) -> Option<&str> {
        self.components_note.as_deref()
    }

    /// Whether a Start Perfy agent button is enabled: no start is pending.
    pub fn can_start_agent(&self) -> bool {
        self.pending_agent_start.is_none()
    }

    /// Ends a pending agent start: the collector's status lists an agent (the note goes), the started process
    /// ended (the note says how, [`agent_exit_note`], item 207), or the wait passed.
    fn settle_agent_start(&mut self) {
        let Some(pid) = self.pending_agent_start else {
            return;
        };
        if self
            .model
            .status
            .as_ref()
            .is_some_and(|s| !s.no_agent_in_session)
        {
            self.pending_agent_start = None;
            self.pending_agent_since = None;
            self.pending_agent_exit = None;
            self.agent_note = None;
            return;
        }
        // Review L3: ALREADY_RUNNING means another agent holds the session and was not replaced, either because it
        // is starting (younger than 30 s: it is left to connect) or because it did not close. The window waits for
        // the service to list an agent until the end of the wait, and only then says the agent could not start.
        if self.pending_agent_exit.is_none()
            && let Some(code) = self.local.agent_exit(pid)
        {
            if code == crate::ui::local::AGENT_EXIT_ALREADY_RUNNING {
                self.pending_agent_exit = Some(code);
                self.agent_note = Some(AGENT_STARTING.to_owned());
            } else {
                self.pending_agent_start = None;
                self.pending_agent_since = None;
                self.agent_note = Some(agent_exit_note(pid, code));
                return;
            }
        }
        let waited = self
            .pending_agent_since
            .map_or(0, |t| self.clock.now_utc().micros_since(t));
        if waited > AGENT_START_WAIT_US {
            self.pending_agent_start = None;
            self.pending_agent_since = None;
            self.agent_note = Some(match self.pending_agent_exit.take() {
                Some(code) => agent_exit_note(pid, code),
                None => format!(
                    "The agent started as process {pid} is not listed by the service after {}; {AGENT_ROW}",
                    crate::ui::format::with_unit(
                        &(AGENT_START_WAIT_US / 1_000_000).to_string(),
                        "s"
                    )
                ),
            });
        }
    }
}

impl eframe::App for App {
    /// The feed's events are taken here and not in `ui` (BC-2944): eframe calls `logic` before every pass and, with
    /// no pass at all, when a repaint is requested while the window is minimized or hidden. Taken only in `ui`, the
    /// live data of a minimized window stayed queued for as long as it was minimized.
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        App::draw(self, ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_view();
    }
}

/// The agent session of a window on `endpoint`: [`crate::ui::agent_session::AgentSession::ConsoleHost`] on a
/// console host's pipe, whose agent is one started with that pipe (item 623, A-05, R-B-12), else `session`. `perfy
/// report` and `perfy report --hardware` take their session the same way (item 647 review), so that a report on a
/// console host's pipe reads its status as the window on that pipe does.
pub fn for_endpoint(
    session: crate::ui::agent_session::AgentSession,
    endpoint: Option<&Endpoint>,
) -> crate::ui::agent_session::AgentSession {
    if is_console_host(endpoint) {
        crate::ui::agent_session::AgentSession::ConsoleHost
    } else {
        session
    }
}

/// The accessible names of the live workload and limiter line, in the top bar and on Now (item 623, A-18): one
/// value, "No workload   Not limited (idle)", was named "Workload" in one place and "Limiter" in the other.
pub const LIMITER_LINE: &str = "Workload and limiter";
/// The accessible name of the page's scroll bar (item 623, A-18).
pub const PAGE_SCROLL: &str = "Page";
pub const NOW_LIMITER_LINE: &str = "Now: Workload and limiter";

/// Whether `endpoint` is a console host's pipe (debug builds only), not the installed service's.
pub fn is_console_host(endpoint: Option<&Endpoint>) -> bool {
    endpoint.is_some_and(|e| e.name != perfy_ipc::name::UI_PIPE)
}

/// What the window is connected to, as the top bar and About name it (item 623, A-12, R-B-13): "Console host" for a
/// console host's pipe, which is not the installed service, else "Perfy service".
pub fn server_name(endpoint: Option<&Endpoint>) -> &'static str {
    if is_console_host(endpoint) {
        "Console host"
    } else {
        "Perfy service"
    }
}

/// The hover sentence of the checks made on the server before connecting: the owner and the service's process for
/// the installed service; only the owner, the current user, for a console host (`ServerCheck::console_host`).
pub fn server_check_sentence(endpoint: &Endpoint) -> &'static str {
    match endpoint.check.pid {
        perfy_ipc::client::ServerPid::Any => {
            "the pipe's owner (the current user) was checked before connecting"
        }
        _ => "the pipe's owner and the service's process were checked before connecting",
    }
}

/// The opacity of `page` under `connection` (DEC-119): [`DIMMED_OPACITY`] while disconnected, except on Settings and
/// About, which stay as they are (their controls, the pipe in use and Reconnect matter most then; the Connection
/// card moved to About, DEC-212); 1 otherwise.
pub fn page_opacity(page: Page, connection: &Connection) -> f32 {
    if matches!(connection, Connection::Disconnected { .. })
        && !matches!(page, Page::Settings | Page::About)
    {
        DIMMED_OPACITY
    } else {
        1.0
    }
}

/// The note under the range line of History and Timeline while disconnected (UIR-07, DEC-119): their answers are
/// dated ranges and stay, dimmed, and the note names the state ("From before the disconnection. The Perfy service
/// is not running."); `None` otherwise.
pub fn disconnected_note(connection: &Connection) -> Option<String> {
    match connection {
        Connection::Disconnected { error, .. } => Some(format!(
            "From before the disconnection. {}.",
            error.banner_heading()
        )),
        _ => None,
    }
}

/// The line of a page while the window connects (LE-28).
pub const CONNECTING: &str = "Connecting to the service";

/// The one line a page shows while it has nothing to show without the service, in one wording on every page
/// (LE-28: four wordings, and Now showed its title only): "Not connected: <page> needs the service" while
/// disconnected (the shell's banner says why), [`CONNECTING`] while connecting; `None` while connected. `page` is the
/// side bar's name of the page.
pub fn not_connected_text(connection: &Connection, page: &str) -> Option<String> {
    match connection {
        Connection::Disconnected { .. } => Some(format!("Not connected: {page} needs the service")),
        Connection::Connecting => Some(CONNECTING.to_owned()),
        Connection::Connected { .. } => None,
    }
}

/// The top bar's service badge (DEC-119): `text` ("Service stopped") in white on the alert fill.
fn service_badge(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new()
        .fill(widgets::alert_fill(ui.visuals().dark_mode))
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            labelled(
                ui,
                SERVICE_BADGE,
                RichText::new(text).color(widgets::ALERT_TEXT).strong(),
                text,
            );
        });
}

/// The keys of the History range presets in ui.toml.
pub const RANGE_KEYS: [(pages::history::RangePreset, &str); 7] = [
    (pages::history::RangePreset::Min15, "15m"),
    (pages::history::RangePreset::Hour1, "1h"),
    (pages::history::RangePreset::Hour6, "6h"),
    (pages::history::RangePreset::Day1, "24h"),
    (pages::history::RangePreset::Day7, "7d"),
    (pages::history::RangePreset::Day30, "30d"),
    (pages::history::RangePreset::All, "all"),
];

fn range_from_key(key: &str) -> Option<pages::history::RangePreset> {
    RANGE_KEYS.iter().find(|(_, k)| *k == key).map(|(p, _)| *p)
}

/// The series ids of charts stored by series key (UIR-37), from the catalogue's `(id, key)` pairs: the series with
/// the same metric, entity and source, else one with the same metric and entity (its source was replaced); a series
/// no longer in the catalogue is dropped, and so is a chart left without series.
pub fn resolve_charts<'a>(
    stored: &[Vec<crate::ui::prefs::SeriesRef>],
    catalogue: impl Iterator<
        Item = (
            perfy_model::identity::SeriesId,
            &'a perfy_model::identity::SeriesKey,
        ),
    >,
) -> Vec<Vec<perfy_model::identity::SeriesId>> {
    let catalogue: Vec<_> = catalogue.collect();
    let find = |r: &crate::ui::prefs::SeriesRef| {
        let same = |k: &perfy_model::identity::SeriesKey| {
            k.metric.as_str() == r.metric && k.entity.as_str() == r.entity
        };
        catalogue
            .iter()
            .find(|(_, k)| same(k) && k.source.as_str() == r.source)
            .or_else(|| catalogue.iter().find(|(_, k)| same(k)))
            .map(|(id, _)| *id)
    };
    stored
        .iter()
        .map(|chart| {
            let mut ids: Vec<_> = Vec::new();
            for id in chart.iter().filter_map(find) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            ids
        })
        .filter(|ids| !ids.is_empty())
        .collect()
}

/// The charts stored by series key (UIR-37) as the charts of the page: each chart of series resolved as
/// [`resolve_charts`] does (a chart left without series is dropped), a chart of
/// [`crate::ui::prefs::SeriesRef::wall_power`] alone as the estimated wall power chart, in its place (DEC-214), and one
/// of [`crate::ui::prefs::SeriesRef::context_lanes`] alone as the Bottlenecks lanes item (item 298); one of each at
/// most.
pub fn resolve_layout<'a>(
    stored: &[Vec<crate::ui::prefs::SeriesRef>],
    catalogue: impl Iterator<
        Item = (
            perfy_model::identity::SeriesId,
            &'a perfy_model::identity::SeriesKey,
        ),
    >,
) -> Vec<pages::history::Chart> {
    use pages::history::Chart;
    let catalogue: Vec<_> = catalogue.collect();
    let mut charts: Vec<Chart> = Vec::new();
    for chart in stored {
        if matches!(chart.as_slice(), [r] if r.is_wall_power()) {
            if !charts.iter().any(Chart::is_power) {
                charts.push(Chart::power());
            }
            continue;
        }
        if matches!(chart.as_slice(), [r] if r.is_context_lanes()) {
            if !charts.iter().any(Chart::is_lanes) {
                charts.push(Chart::lanes());
            }
            continue;
        }
        let resolved = resolve_charts(std::slice::from_ref(chart), catalogue.iter().copied());
        charts.extend(resolved.into_iter().map(Chart::of));
    }
    charts
}

/// The keys of the Compare modes in ui.toml.
const COMPARE_MODES: [(pages::compare::Mode, &str); 3] = [
    (pages::compare::Mode::Change, "change"),
    (pages::compare::Mode::Runs, "runs"),
    (pages::compare::Mode::Periods, "periods"),
];

/// The Compare choices as stored (UIR-37): the mode by key, the side by length and the units by workload code, so
/// that a reordered list keeps them. The anchor is not kept: the next session opens on the latest change (UIR-D18).
fn compare_view(c: &pages::compare::CompareState) -> crate::ui::prefs::CompareView {
    use pages::compare::{SIDES, WORKLOADS};
    crate::ui::prefs::CompareView {
        mode: c.mode.and_then(|m| {
            COMPARE_MODES
                .iter()
                .find(|(mode, _)| *mode == m)
                .map(|(_, key)| (*key).to_owned())
        }),
        side_s: SIDES.get(c.side).map(|(s, _)| *s),
        workload: WORKLOADS
            .get(c.workload)
            .and_then(|(code, _)| *code)
            .map(i64::from),
        label: c.label.clone(),
        a_start: c.a_start.clone(),
        b_start: c.b_start.clone(),
    }
}

/// The Compare page's state from stored choices; an unknown key or length gives that choice's default.
fn compare_state(v: &crate::ui::prefs::CompareView) -> pages::compare::CompareState {
    use pages::compare::{CompareState, DEFAULT_SIDE, SIDES, WORKLOADS};
    let mut s = CompareState::default();
    s.mode = v.mode.as_deref().and_then(|key| {
        COMPARE_MODES
            .iter()
            .find(|(_, k)| *k == key)
            .map(|(mode, _)| *mode)
    });
    s.side = v
        .side_s
        .and_then(|len| SIDES.iter().position(|(l, _)| *l == len))
        .unwrap_or(DEFAULT_SIDE);
    s.workload = WORKLOADS
        .iter()
        .position(|(code, _)| code.map(i64::from) == v.workload)
        .unwrap_or(0);
    s.label = v.label.clone();
    s.a_start = v.a_start.clone();
    s.b_start = v.b_start.clone();
    s
}

/// What Settings says after a Change components click (211c): Windows asks first.
pub const CHANGE_COMPONENTS_ASKED: &str = "Windows asks for administrator approval; then Perfy's setup opens (Change components, Repair, Remove).";
/// What Settings says once the elevated setup started.
pub const CHANGE_COMPONENTS_OPEN: &str = "Perfy's setup is open in its own window.";
