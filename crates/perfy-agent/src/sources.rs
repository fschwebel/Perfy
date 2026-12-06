//! The agent's session sources (sensors.md §2 "A" rows; SG3a-04): what the collector cannot read from Session 0.
//!
//! - Foreground app: the process of the foreground window as its PID, CreateTime and image name (M8.18; DEC-80:
//!   `cargo.exe`, never the path, never a window title); sent when it changes. The CreateTime and the image name
//!   come from a class-5 process snapshot (the name the collector's own snapshot shows), taken only when the
//!   foreground PID changes.
//! - Input idle: milliseconds since the last input (`GetLastInputInfo`), every second; the collector keeps only
//!   the Interactive flag derived from it.
//! - Game Mode: the per-user setting `HKCU\Software\Microsoft\GameBar` `AutoGameModeEnabled` (absent means on,
//!   the Windows 11 default; 0 means off), read every 30 s and sent when it changes.
//! - BitLocker: `System.Volume.BitLockerProtection` of each fixed volume through the shell property store (no WMI,
//!   no administrator rights), read at each connection and every 10 minutes, sent when it changes.
//! - Game listing (X3D-PLACEMENT): whether Windows lists the foreground image as a game, from the per-user list
//!   `HKCU\System\GameConfigStore\Children` (`perfy_win::gamestore`, undocumented, read best effort), read when
//!   the foreground changes and every 30 s, sent with the foreground's PID and CreateTime when it changes. Only the
//!   yes, no or unknown answer leaves the agent, never the list or a path.
//! - Xbox Game Bar (item 395): whether a package of the family `Microsoft.XboxGamingOverlay_8wekyb3d8bbwe` is
//!   installed for the user (`perfy_win::package`, `GetPackagesByPackageFamily`, which answers for the calling user, so
//!   only the agent can ask it), read at start and every 600 s in its own source, sent when it changes; any error is
//!   sent as unknown.
//! - Refresh rate (item 406): the rate Windows runs the display that shows the foreground window at
//!   (`perfy_win::display::showing`: the active display mode, not the monitor's EDID timing), in its own source so
//!   that a display driver slow to answer stalls only this read. The foreground window and its display are looked at
//!   every second (two cheap calls, no title read: DEC-80); the rate is read at once when either changed and every
//!   [`REFRESH_EVERY`] otherwise, and every read is sent (none without a foreground window on a display or when a step
//!   of the read fails), so the service can tell a fresh report from a stale one.
//! - Foreground display (item 466): with each refresh read, which display shows the foreground window, as its index in
//!   the inventory's display list ([`foreground_reports`]): the position of that display in the list the `Displays`
//!   report is made of, counted among the displays that are not virtual, as the inventory lists them
//!   (`perfy_wire::agent::inventory_index`); none without a foreground window on a display, when the read fails, or on
//!   a virtual display or a cloned source. Item 483 (R466-F2): the rate and the index come from one read of the display
//!   configuration (`perfy_win::display::showing`), so they always describe the same display.
//!
//! Everything is sent again after a reconnection. The agent runs BitLocker as a source of its own ([`Parts`]), so
//! that a slow shell property store does not hold the foreground and idle values (AGENTS.md §15).

use crate::link::Source;
use perfy_win::gamestore::{Children, Stamp};
use perfy_wire::agent::{
    AgentMessage, ConnectedDisplay, DisplayConnection, ForegroundProcess, GameBar, GameListed,
    GameListing, GameMode, ImageName, MAX_DISPLAYS, MonitorId, Volume, WslConfig,
};
use std::time::{Duration, Instant};

/// How often the input idle time is sent.
pub const IDLE_EVERY: Duration = Duration::from_secs(1);
/// How often the foreground window is checked.
pub const FOREGROUND_EVERY: Duration = Duration::from_secs(1);
/// How often the Game Mode setting is read.
pub const GAME_MODE_EVERY: Duration = Duration::from_secs(30);
/// How often the BitLocker states are read.
pub const BITLOCKER_EVERY: Duration = Duration::from_secs(600);
/// Item 222: how often the user's `.wslconfig` is read (a change shows within this time).
pub const WSL_EVERY: Duration = Duration::from_secs(600);
/// Largest `.wslconfig` hashed, bytes (the service's own limit when it reads the file itself).
pub const MAX_WSLCONFIG: usize = 1 << 20;
/// Item 223: how often the connected displays are read; a change is sent once two reads in a row agree.
pub const DISPLAYS_EVERY: Duration = Duration::from_secs(15);
/// Item 395: how often the Xbox Game Bar's installation is checked (an install or a removal shows within this time;
/// the inventory takes an agent fact change at most every 10 minutes anyway).
pub const GAME_BAR_EVERY: Duration = Duration::from_secs(600);
/// Item 406: how often the foreground window and the display that shows it are looked at (`GetForegroundWindow` and
/// `MonitorFromWindow`); a change reads the refresh rate at once, as the foreground app is checked every second.
pub const REFRESH_CHECK_EVERY: Duration = Duration::from_secs(1);
/// Item 406: how often the refresh rate is read again while the foreground window and its display stay the same, to
/// catch a change of the display mode on that display (a game that switches the mode after it came to the front, a
/// change in Settings): such a change shows within 5 s. A read costs about 11 µs (development PC, 200 reads of a
/// debug build, 2026-11-22), so the period is not set by its cost but by the display-driver calls and messages it
/// takes (one of each per 5 s instead of per second) against the seconds a mode change goes unseen (at most 5 per
/// change; mode changes are rare). The service judges a report stale after three periods
/// (`agent_hub::REFRESH_REPORT_MAX_AGE`, 15 s), so a read that hangs stops the series instead of repeating a rate.
pub const REFRESH_EVERY: Duration = Duration::from_secs(5);

/// When the refresh rate is read (item 406): at the first look, when the place of the foreground window (the window
/// and the display that shows it, or none) differs from the place of the last read, and [`REFRESH_EVERY`] after the
/// last read otherwise. Generic over the place so that the schedule is tested without windows.
#[derive(Debug, Clone)]
struct RefreshWatch<T> {
    /// The place at the last read; `None` before the first.
    last: Option<Option<T>>,
    /// When the next read is due for an unchanged place.
    next: Option<Instant>,
}

impl<T: PartialEq> RefreshWatch<T> {
    fn new() -> RefreshWatch<T> {
        RefreshWatch {
            last: None,
            next: None,
        }
    }

    /// Whether a read is due at `now` with the foreground at `place`; a due read is recorded as done.
    fn due(&mut self, now: Instant, place: Option<T>) -> bool {
        let moved = self.last.as_ref() != Some(&place);
        let due = moved || self.next.is_none_or(|n| now >= n);
        if due {
            self.last = Some(place);
            self.next = now.checked_add(REFRESH_EVERY);
        }
        due
    }
}

/// The two reports of one read of the display that shows the foreground window at `place`, made by `read` (one read of
/// the display configuration, `perfy_win::display::showing`), in the order they are sent:
/// - `ForegroundRefresh` (item 406): the rate in hertz Windows runs that display at;
/// - `ForegroundDisplay` (item 466): its index in the inventory's display list, from its position in the list the
///   `Displays` report is made of ([`displays_report`], at most [`MAX_DISPLAYS`] displays) counted among the displays
///   that are not virtual ([`perfy_wire::agent::inventory_index`]); none for a virtual display or one beyond the report.
///
/// Neither without a place (no foreground window on a display) or when the read fails. Item 483 (R466-F2): both come
/// from the one read, so a change of the displays between two reads cannot pair one display's rate with another
/// display's index.
pub fn foreground_reports<T>(
    place: Option<T>,
    read: impl FnOnce(T) -> perfy_win::Result<perfy_win::display::Showing>,
) -> [AgentMessage; 2] {
    let showing = place.and_then(|p| read(p).ok());
    let rate = showing
        .as_ref()
        .and_then(|s| s.rate)
        .map(perfy_win::display::RefreshRate::hz);
    let index = showing.and_then(|s| {
        perfy_wire::agent::inventory_index(&displays_report(&s.connected), s.position?)
    });
    [
        AgentMessage::ForegroundRefresh(rate),
        AgentMessage::ForegroundDisplay(index),
    ]
}

/// The Xbox Game Bar's state from the count of its packages installed for the user (item 395): installed with at
/// least one, not installed with none, unknown when the query failed or answered garbage (`perfy_win::package`).
pub fn game_bar(count: perfy_win::Result<u32>) -> GameBar {
    match count {
        Ok(0) => GameBar::NotInstalled,
        Ok(_) => GameBar::Installed,
        Err(_) => GameBar::Unknown,
    }
}

/// The `Displays` report of the displays Windows shows the desktop on (item 223): at most [`MAX_DISPLAYS`], in
/// Windows' order (primary first); an instance id that is not a valid [`MonitorId`] is sent as none.
pub fn displays_report(connected: &[perfy_win::display::Connected]) -> Vec<ConnectedDisplay> {
    use perfy_win::display::Connection;
    connected
        .iter()
        .take(MAX_DISPLAYS)
        .map(|c| ConnectedDisplay {
            monitor: c
                .instance_id
                .as_deref()
                .and_then(|id| MonitorId::new(id).ok()),
            connection: match c.connection {
                Connection::BuiltIn => DisplayConnection::BuiltIn,
                Connection::Hdmi => DisplayConnection::Hdmi,
                Connection::DisplayPort => DisplayConnection::DisplayPort,
                Connection::Dvi => DisplayConnection::Dvi,
                Connection::Vga => DisplayConnection::Vga,
                Connection::Wireless => DisplayConnection::Wireless,
                Connection::Usb => DisplayConnection::Usb,
                Connection::Virtual => DisplayConnection::Virtual,
                Connection::Other => DisplayConnection::Other,
            },
            primary: c.primary,
        })
        .collect()
}

/// The state of `<profile>\.wslconfig` (item 222): absent, its SHA-256, or why it was not read. No profile, or one on
/// a network path, is not looked at (BC-74); a link or a folder in the file's place is not followed.
pub fn wsl_config_in(profile: Option<&std::path::Path>) -> WslConfig {
    use perfy_win::vendor::Refusal;
    let Some(profile) = profile else {
        return WslConfig::NotChecked;
    };
    if perfy_win::netpath::check(&profile.to_string_lossy()).is_err() {
        return WslConfig::NotChecked;
    }
    let path = profile.join(".wslconfig");
    // The service's reader (`perfy_collect::inventory::read_file_no_follow`): no reparse point or second link
    // followed, at most `MAX_WSLCONFIG` bytes read.
    match perfy_win::fsobj::open_file(&path.to_string_lossy()) {
        Ok(None) => WslConfig::Absent,
        Ok(Some(mut file)) => match file.read_limited(MAX_WSLCONFIG) {
            Ok(Some(bytes)) => WslConfig::Present(perfy_win::sha256::sha256(&bytes)),
            Ok(None) => WslConfig::TooLarge,
            Err(_) => WslConfig::Unreadable,
        },
        Err(Refusal::NotLocal(_) | Refusal::InvalidPath(_)) => WslConfig::NotChecked,
        // An open error that does not show a file there says nothing of the file (the service's mapping, BC-2840).
        Err(Refusal::Os(e))
            if e.api() == "CreateFileW"
                && !e.code().is_some_and(|(_, c)| {
                    perfy_win::fsobj::OPEN_ERRORS_OF_A_FILE_THERE.contains(&c)
                }) =>
        {
            WslConfig::NotChecked
        }
        Err(_) => WslConfig::Unreadable,
    }
}

/// The report to send after a read of `current`: the first read at once, then `Some` when it equals the previous
/// read (`read`) and differs from the last one sent; `read` becomes `current`.
fn stable_change<T: Clone + PartialEq>(
    read: &mut Option<T>,
    sent: &Option<T>,
    current: T,
) -> Option<T> {
    let stable = sent.is_none() || read.as_ref() == Some(&current);
    *read = Some(current.clone());
    (stable && sent.as_ref() != Some(&current)).then_some(current)
}

/// The state of the signed-in user's `.wslconfig` (`%USERPROFILE%`).
fn wsl_config_now() -> WslConfig {
    let profile = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from);
    wsl_config_in(profile.as_deref())
}
/// How often the game list is read again for an unchanged foreground (Game Bar's "Remember this is a game").
pub const GAME_LIST_EVERY: Duration = Duration::from_secs(30);

const GAME_BAR_KEY: &str = r"Software\Microsoft\GameBar";
const GAME_MODE_VALUE: &str = "AutoGameModeEnabled";

/// The Game Mode setting from the `AutoGameModeEnabled` value (`None`: absent).
pub fn game_mode(value: Option<u32>) -> GameMode {
    match value {
        Some(0) => GameMode::Off,
        _ => GameMode::On,
    }
}

/// Whether Windows lists `image` as a game (X3D-PLACEMENT): `Yes` when an entry of the list names it (case-
/// insensitive, as Windows file names), `No` when the whole list was read without one, `Unknown` without the list
/// (the key is absent or did not read) or when the list is incomplete (more subkeys than the bound, subkeys that
/// did not read, or a subkey count that changed during the read, L4) and does not name it. Entries without a path (Store titles) may list a packaged game under
/// another name: with any of them, an unnamed image is `No` only when `packaged` says the process is clearly not
/// packaged (`Some(false)`: not under `\WindowsApps\` and no package identity), else `Unknown` (M1, BC-971).
pub fn game_listing(list: Option<&Children>, image: &str, packaged: Option<bool>) -> GameListing {
    let Some(list) = list else {
        return GameListing::Unknown;
    };
    let wanted = image.to_lowercase();
    if list.exes.iter().any(|x| x.to_lowercase() == wanted) {
        GameListing::Yes
    } else if list.truncated
        || list.changed
        || list.skipped > 0
        || (list.pathless > 0 && packaged != Some(false))
    {
        GameListing::Unknown
    } else {
        GameListing::No
    }
}

/// L1: whether the cached list still answers for a new foreground: the stamp read before its walk equals the key's
/// stamp now (no subkey added or removed since) and the walk did not race a change. A value written inside an
/// entry does not change the stamp; the 30 s re-read catches it.
pub fn cache_valid(cached: Option<&Children>, now: Option<Stamp>) -> bool {
    match (cached, now) {
        (Some(c), Some(now)) => !c.changed && c.stamp == Some(now),
        _ => false,
    }
}

/// The game listing of `fg` (a read error is `Unknown`), from `cache` when [`cache_valid`] and `reread` is false
/// (a new foreground), else from a fresh read that replaces the cache (the 30 s tick).
fn listed_now(cache: &mut Option<Children>, fg: &ForegroundProcess, reread: bool) -> GameListed {
    if reread || !cache_valid(cache.as_ref(), perfy_win::gamestore::stamp().ok().flatten()) {
        *cache = perfy_win::gamestore::children().ok().flatten();
    }
    let list = cache.as_ref();
    // The package check only matters for an image that no path names while pathless entries exist.
    let packaged = list
        .filter(|l| l.pathless > 0)
        .and_then(|_| perfy_win::gamestore::packaged(fg.pid));
    GameListed {
        pid: fg.pid,
        create_time: fg.create_time,
        listed: game_listing(list, fg.image.as_str(), packaged),
    }
}

/// The volumes of a BitLocker read (`None`: that volume's read failed): volumes whose property is empty (not
/// BitLocker-capable) or outside 0-254 are left out. Item 460 (review 447, D3-02): a volume whose read failed keeps
/// the value `last` sent for it, or reads [`Volume::NOT_READ`] ("not known") without one; the others keep their
/// own (one failing volume lost every volume's state, the system volume's included).
pub fn volumes(read: &[(u8, Option<Option<i64>>)], last: Option<&[Volume]>) -> Vec<Volume> {
    read.iter()
        .filter_map(|&(letter, state)| match state {
            Some(value) => Some(Volume {
                letter,
                protection: u8::try_from(value?)
                    .ok()
                    .filter(|p| *p != Volume::NOT_READ)?,
            }),
            None => Some(
                last.and_then(|l| l.iter().find(|v| v.letter == letter).copied())
                    .unwrap_or(Volume {
                        letter,
                        protection: Volume::NOT_READ,
                    }),
            ),
        })
        .collect()
}

/// When a periodic read is due.
#[derive(Debug, Clone, Copy)]
struct Every {
    period: Duration,
    next: Option<Instant>,
}

impl Every {
    fn new(period: Duration) -> Every {
        Every { period, next: None }
    }

    fn due(&mut self, now: Instant) -> bool {
        if self.next.is_some_and(|n| now < n) {
            return false;
        }
        self.next = Some(now + self.period);
        true
    }
}

/// Which values a [`SessionSource`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parts {
    pub idle: bool,
    pub foreground: bool,
    pub game: bool,
    pub bitlocker: bool,
    /// The user's `.wslconfig` state (item 222), with the slow facts.
    pub wsl: bool,
    /// The connected displays (item 223).
    pub displays: bool,
    /// Whether the Xbox Game Bar is installed (item 395).
    pub game_bar: bool,
    /// The refresh rate of the display that shows the foreground window (item 406).
    pub refresh: bool,
}

impl Parts {
    /// No part.
    pub const NONE: Parts = Parts {
        idle: false,
        foreground: false,
        game: false,
        bitlocker: false,
        wsl: false,
        displays: false,
        game_bar: false,
        refresh: false,
    };
    /// Input idle, foreground app and Game Mode.
    pub const SESSION: Parts = Parts {
        idle: true,
        foreground: true,
        game: true,
        ..Parts::NONE
    };
    /// BitLocker only.
    pub const BITLOCKER: Parts = Parts {
        bitlocker: true,
        ..Parts::NONE
    };
    /// The `.wslconfig` state only (item 222): a source of its own, so that a file another process of the user holds
    /// (an oplock or a lock) stalls only this read, which the source's watchdog then reports.
    pub const WSL: Parts = Parts {
        wsl: true,
        ..Parts::NONE
    };
    /// The connected displays only (item 223): a source of its own, so that a display driver slow to answer stalls
    /// only this read.
    pub const DISPLAYS: Parts = Parts {
        displays: true,
        ..Parts::NONE
    };
    /// The Xbox Game Bar's installation only (item 395): a source of its own, so that a package query that waits on
    /// Windows' package store stalls only this read.
    pub const GAME_BAR: Parts = Parts {
        game_bar: true,
        ..Parts::NONE
    };
    /// The refresh rate of the foreground window's display only (item 406): a source of its own, so that a display
    /// driver slow to answer stalls only this read, never the foreground app or the input idle time.
    pub const REFRESH: Parts = Parts {
        refresh: true,
        ..Parts::NONE
    };
    pub const ALL: Parts = Parts {
        idle: true,
        foreground: true,
        game: true,
        bitlocker: true,
        wsl: true,
        displays: true,
        game_bar: true,
        refresh: true,
    };
}

/// The session source: foreground app, input idle, Game Mode and BitLocker (those of its [`Parts`]).
pub struct SessionSource {
    parts: Parts,
    idle: Every,
    foreground: Every,
    game: Every,
    bitlocker: Every,
    wsl: Every,
    displays: Every,
    game_bar: Every,
    game_list: Every,
    sent_foreground: Option<Option<ForegroundProcess>>,
    sent_listing: Option<GameListed>,
    /// The last game list read (L1), reused for a new foreground while the key is unchanged.
    game_cache: Option<Children>,
    sent_game: Option<GameMode>,
    sent_bitlocker: Option<Vec<Volume>>,
    sent_wsl: Option<WslConfig>,
    /// The last displays read, and the last sent: the first report is sent at once, a change once two reads in a
    /// row agree (a mode change or a monitor waking up does not send a passing state).
    read_displays: Option<Vec<ConnectedDisplay>>,
    sent_displays: Option<Vec<ConnectedDisplay>>,
    sent_game_bar: Option<GameBar>,
    /// Item 406: the look at the foreground window's place, and when the refresh rate is read.
    refresh_check: Every,
    refresh: RefreshWatch<perfy_win::display::Shown>,
}

impl Default for SessionSource {
    fn default() -> Self {
        SessionSource::with(Parts::ALL)
    }
}

impl SessionSource {
    /// A source of `parts` only.
    pub fn with(parts: Parts) -> SessionSource {
        SessionSource {
            parts,
            idle: Every::new(IDLE_EVERY),
            foreground: Every::new(FOREGROUND_EVERY),
            game: Every::new(GAME_MODE_EVERY),
            bitlocker: Every::new(BITLOCKER_EVERY),
            wsl: Every::new(WSL_EVERY),
            displays: Every::new(DISPLAYS_EVERY),
            game_bar: Every::new(GAME_BAR_EVERY),
            game_list: Every::new(GAME_LIST_EVERY),
            sent_foreground: None,
            sent_listing: None,
            game_cache: None,
            sent_game: None,
            sent_bitlocker: None,
            sent_wsl: None,
            read_displays: None,
            sent_displays: None,
            sent_game_bar: None,
            refresh_check: Every::new(REFRESH_CHECK_EVERY),
            refresh: RefreshWatch::new(),
        }
    }
}

/// The foreground process: the last one while the foreground PID stays the same, else the instance of the new
/// PID in a fresh class-5 snapshot (`None` when the snapshot fails or no longer lists it).
fn foreground_now(last: Option<&ForegroundProcess>) -> Option<ForegroundProcess> {
    let pid = perfy_win::window::foreground_process_id()?;
    if let Some(known) = last.filter(|f| f.pid == pid) {
        return Some(known.clone());
    }
    let mut reader = perfy_win::nt::ProcessReader::new().ok()?;
    let snapshot = reader.snapshot().ok()?;
    let view = snapshot
        .iter()
        .flatten()
        .find(|v| v.info.pid == u64::from(pid))?;
    Some(ForegroundProcess {
        pid,
        create_time: view.info.create_time,
        image: ImageName::new(&view.image_name()).ok()?,
    })
}

impl Source for SessionSource {
    fn poll(&mut self, now: Instant, out: &mut Vec<AgentMessage>) {
        if self.parts.idle
            && self.idle.due(now)
            && let Ok(idle_ms) = perfy_win::window::input_idle_ms()
        {
            out.push(AgentMessage::InputIdle { idle_ms });
        }
        if self.parts.foreground && self.foreground.due(now) {
            let last = self.sent_foreground.as_ref().and_then(Option::as_ref);
            let current = foreground_now(last);
            let changed = self.sent_foreground.as_ref() != Some(&current);
            if changed {
                out.push(AgentMessage::Foreground(current.clone()));
                self.sent_foreground = Some(current.clone());
            }
            // The listing follows its foreground report: at once for a new foreground, then every 30 s.
            if let Some(fg) = current
                && (changed || self.game_list.due(now))
            {
                // A new foreground reuses the cached list while the key is unchanged; the tick reads it again.
                let listing = listed_now(&mut self.game_cache, &fg, !changed);
                if changed || self.sent_listing != Some(listing) {
                    out.push(AgentMessage::GameListed(listing));
                    self.sent_listing = Some(listing);
                }
                if changed {
                    self.game_list.next = Some(now + GAME_LIST_EVERY);
                }
            }
        }
        if self.parts.game
            && self.game.due(now)
            && let Ok(value) = perfy_win::reg::hkcu_dword(GAME_BAR_KEY, GAME_MODE_VALUE)
        {
            let mode = game_mode(value);
            if self.sent_game != Some(mode) {
                out.push(AgentMessage::GameMode(mode));
                self.sent_game = Some(mode);
            }
        }
        if self.parts.bitlocker
            && self.bitlocker.due(now)
            && let Ok(read) = perfy_win::shellprop::bitlocker_protection()
        {
            let read: Vec<(u8, Option<Option<i64>>)> = read
                .iter()
                .map(|(letter, state)| (*letter, state.as_ref().ok().copied()))
                .collect();
            let current = volumes(&read, self.sent_bitlocker.as_deref());
            if self.sent_bitlocker.as_ref() != Some(&current) {
                out.push(AgentMessage::BitLocker(current.clone()));
                self.sent_bitlocker = Some(current);
            }
        }
        if self.parts.wsl && self.wsl.due(now) {
            let current = wsl_config_now();
            if self.sent_wsl != Some(current) {
                out.push(AgentMessage::WslConfig(current));
                self.sent_wsl = Some(current);
            }
        }
        // A failed read (a locked or remote desktop) sends nothing: the service keeps the last report.
        if self.parts.displays
            && self.displays.due(now)
            && let Ok(connected) = perfy_win::display::connected()
        {
            let current = displays_report(&connected);
            if let Some(report) =
                stable_change(&mut self.read_displays, &self.sent_displays, current)
            {
                out.push(AgentMessage::Displays(report.clone()));
                self.sent_displays = Some(report);
            }
        }
        // Item 395: a query that fails is sent as unknown, so the service never keeps a stale "absent" or
        // "present" after an error. A query that hangs sends nothing (the watchdog reports it): the service keeps
        // the last value until it answers, as for the agent's other facts (R399-F02).
        if self.parts.game_bar && self.game_bar.due(now) {
            let current = game_bar(perfy_win::package::family_count(
                perfy_win::package::XBOX_GAME_BAR_FAMILY,
            ));
            if self.sent_game_bar != Some(current) {
                out.push(AgentMessage::GameBar(current));
                self.sent_game_bar = Some(current);
            }
        }
        // Item 406: every read is sent, a failed one as no rate, so the service never keeps a rate for a display that
        // changed; a read that hangs sends nothing (the watchdog reports it) and the service lets its rate go stale.
        // Item 466: the display that shows the window goes with every rate, under the same rules; item 483: both from
        // one read of the display configuration.
        if self.parts.refresh && self.refresh_check.due(now) {
            let place = perfy_win::display::foreground();
            if self.refresh.due(now, place) {
                out.extend(foreground_reports(place, perfy_win::display::showing));
            }
        }
    }

    fn connected(&mut self) {
        *self = SessionSource::with(self.parts);
    }

    /// The first due time of its parts (item 255): one that was never read is due now. The game list is read again
    /// at a foreground check (every second), and the refresh rate at a look at the foreground window's place (every
    /// second, item 406), so neither adds a time of its own.
    fn next_due(&self, now: Instant) -> Option<Instant> {
        let p = self.parts;
        [
            (p.idle, self.idle),
            (p.foreground, self.foreground),
            (p.game, self.game),
            (p.bitlocker, self.bitlocker),
            (p.wsl, self.wsl),
            (p.displays, self.displays),
            (p.game_bar, self.game_bar),
            (p.refresh, self.refresh_check),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, every)| every.next.unwrap_or(now))
        .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Item 222: the `.wslconfig` states of a profile folder: absent, hashed, too large, a folder in its place, and no
    /// profile.
    #[test]
    fn the_wsl_configuration_is_read_as_its_state() {
        let dir = std::env::temp_dir().join(format!("perfy-agent-wsl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(wsl_config_in(Some(&dir)), WslConfig::Absent);
        std::fs::write(dir.join(".wslconfig"), b"[wsl2]\nmemory=8GB\n").unwrap();
        assert_eq!(
            wsl_config_in(Some(&dir)),
            WslConfig::Present(perfy_win::sha256::sha256(b"[wsl2]\nmemory=8GB\n"))
        );
        std::fs::write(dir.join(".wslconfig"), vec![b' '; MAX_WSLCONFIG + 1]).unwrap();
        assert_eq!(wsl_config_in(Some(&dir)), WslConfig::TooLarge);
        std::fs::remove_file(dir.join(".wslconfig")).unwrap();
        std::fs::create_dir(dir.join(".wslconfig")).unwrap();
        assert_eq!(wsl_config_in(Some(&dir)), WslConfig::Unreadable);
        assert_eq!(wsl_config_in(None), WslConfig::NotChecked);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Item 223: the first display report is sent at once; a change once two reads in a row agree.
    #[test]
    fn a_display_report_is_sent_when_two_reads_agree() {
        let (mut read, mut sent) = (None, None);
        let mut step = |v: u8, sent: &mut Option<u8>| {
            let out = stable_change(&mut read, sent, v);
            if let Some(v) = out {
                *sent = Some(v);
            }
            out
        };
        assert_eq!(step(2, &mut sent), Some(2));
        assert_eq!(step(2, &mut sent), None);
        assert_eq!(step(1, &mut sent), None);
        assert_eq!(step(2, &mut sent), None);
        assert_eq!(step(1, &mut sent), None);
        assert_eq!(step(1, &mut sent), Some(1));
    }

    /// Item 223: the report keeps Windows' order and connections, drops an invalid instance id and stops at
    /// MAX_DISPLAYS.
    #[test]
    fn the_display_report_maps_each_connected_display() {
        use perfy_win::display::{Connected, Connection};
        let panel = Connected {
            instance_id: Some("DISPLAY\\LEN40A0\\4&1A2B&0&UID8388688".to_owned()),
            connection: Connection::BuiltIn,
            primary: true,
        };
        let odd = Connected {
            instance_id: Some("not a monitor".to_owned()),
            connection: Connection::Virtual,
            primary: false,
        };
        let report = displays_report(&[panel, odd]);
        assert_eq!(
            report,
            vec![
                ConnectedDisplay {
                    monitor: Some(MonitorId::new("DISPLAY\\LEN40A0\\4&1A2B&0&UID8388688").unwrap()),
                    connection: DisplayConnection::BuiltIn,
                    primary: true,
                },
                ConnectedDisplay {
                    monitor: None,
                    connection: DisplayConnection::Virtual,
                    primary: false,
                },
            ]
        );
        let many: Vec<Connected> = (0..40)
            .map(|_| Connected {
                instance_id: None,
                connection: Connection::Hdmi,
                primary: false,
            })
            .collect();
        assert_eq!(displays_report(&many).len(), MAX_DISPLAYS);
    }

    /// Item 395: a package count gives installed or not installed; every failure of the query, an error code or a
    /// garbage answer (`perfy_win::package::count_of`), gives unknown, never "not installed". The API itself is
    /// imported statically and present on every Windows 11 (R399-F01).
    #[test]
    fn the_game_bar_is_unknown_on_any_error_of_the_package_query() {
        use perfy_win::package::count_of;
        assert_eq!(game_bar(Ok(0)), GameBar::NotInstalled);
        assert_eq!(game_bar(Ok(1)), GameBar::Installed);
        assert_eq!(game_bar(Ok(3)), GameBar::Installed);
        // Arbitrary error codes (127, 120), access denied, out of memory.
        for code in [127, 120, 5, 8] {
            assert_eq!(game_bar(count_of(code, 0)), GameBar::Unknown, "{code}");
        }
        // Garbage: a success with packages, a short buffer with none, an implausible count.
        for (status, count) in [(0, 1), (122, 0), (122, u32::MAX)] {
            assert_eq!(
                game_bar(count_of(status, count)),
                GameBar::Unknown,
                "{status} {count}"
            );
        }
        assert_eq!(game_bar(count_of(0, 0)), GameBar::NotInstalled);
        assert_eq!(game_bar(count_of(122, 1)), GameBar::Installed);
    }

    /// Item 395: the Game Bar source reports once at start, then only when its state changes, and again after a
    /// reconnection.
    #[test]
    fn os_the_game_bar_source_reports_at_start_and_after_a_reconnection() {
        let mut s = SessionSource::with(Parts::GAME_BAR);
        let t = Instant::now();
        let mut out = Vec::new();
        s.poll(t, &mut out);
        assert!(
            matches!(out.as_slice(), [AgentMessage::GameBar(_)]),
            "{out:?}"
        );
        out.clear();
        s.poll(t + GAME_BAR_EVERY, &mut out);
        assert!(out.is_empty(), "the same state is not sent again: {out:?}");
        s.connected();
        out.clear();
        s.poll(t + GAME_BAR_EVERY * 2, &mut out);
        assert!(
            matches!(out.as_slice(), [AgentMessage::GameBar(_)]),
            "{out:?}"
        );
    }

    /// Item 406: the refresh rate is read at the first look, at once when the foreground window or its display
    /// changes (none counts as a place: a window that leaves every display, or no foreground window), and every 5 s
    /// otherwise, counted from the last read.
    #[test]
    fn the_refresh_rate_is_read_on_a_change_of_place_and_every_5_s() {
        let t = Instant::now();
        let s = Duration::from_secs;
        let mut w = RefreshWatch::new();
        assert!(w.due(t, Some(1u8)), "first look");
        assert!(!w.due(t + s(1), Some(1)));
        assert!(!w.due(t + s(4), Some(1)));
        assert!(w.due(t + REFRESH_EVERY, Some(1)), "5 s after the last read");
        assert!(w.due(t + s(6), Some(2)), "another window or display");
        assert!(!w.due(t + s(7), Some(2)));
        assert!(!w.due(t + s(10), Some(2)), "the period restarts at a read");
        assert!(w.due(t + s(11), Some(2)));
        assert!(w.due(t + s(12), None), "no foreground window on a display");
        assert!(!w.due(t + s(13), None));
        assert!(w.due(t + s(14), Some(2)), "back to a window");
        assert_eq!(REFRESH_EVERY, s(5));
    }

    /// Item 406: a read gives the rate in hertz; no place (no foreground window on a display) reads nothing, and a
    /// failed read is sent as no rate, so the service stores no value for it rather than the last rate.
    #[test]
    fn a_failed_or_impossible_refresh_read_is_sent_as_no_rate() {
        use perfy_win::display::{RefreshRate, Showing};
        let rate = |rate: Option<RefreshRate>| {
            let [refresh, _] = foreground_reports(Some(7u8), |_| {
                Ok(Showing {
                    connected: Vec::new(),
                    position: None,
                    rate,
                })
            });
            refresh
        };
        assert_eq!(
            rate(RefreshRate::new(144, 1)),
            AgentMessage::ForegroundRefresh(Some(144.0))
        );
        assert_eq!(
            rate(RefreshRate::new(60_000, 1_001)),
            AgentMessage::ForegroundRefresh(Some(60_000.0 / 1_001.0))
        );
        assert_eq!(rate(None), AgentMessage::ForegroundRefresh(None));
        assert_eq!(
            foreground_reports(Some(7u8), |_| Err(perfy_win::Error::win32(
                "QueryDisplayConfig",
                5
            ))),
            [
                AgentMessage::ForegroundRefresh(None),
                AgentMessage::ForegroundDisplay(None)
            ],
            "a failed read"
        );
        let mut read = false;
        assert_eq!(
            foreground_reports(None::<u8>, |_| {
                read = true;
                Ok(Showing {
                    connected: Vec::new(),
                    position: None,
                    rate: RefreshRate::new(60, 1),
                })
            }),
            [
                AgentMessage::ForegroundRefresh(None),
                AgentMessage::ForegroundDisplay(None)
            ]
        );
        assert!(!read, "nothing to read without a place");
        // Whatever Windows answers, what is sent encodes: a valid rate is finite (the codec refuses NaN).
        for (n, d) in [(1, u32::MAX), (u32::MAX, 1), (u32::MAX, u32::MAX)] {
            let m = rate(RefreshRate::new(n, d));
            assert!(m.to_payload().is_ok(), "{m:?}");
        }
    }

    /// Item 483 (R466-F2): the rate and the index of one report come from one read of the display configuration, so
    /// they name the same display: here the second display of the list, at 60 Hz, while the primary runs at 144 Hz.
    /// Before, the rate and the index came from two reads.
    #[test]
    fn the_rate_and_the_index_come_from_one_read() {
        use perfy_win::display::{Connected, Connection, RefreshRate, Showing};
        let display = |primary| Connected {
            instance_id: None,
            connection: Connection::DisplayPort,
            primary,
        };
        let mut reads = 0;
        let reports = foreground_reports(Some(7u8), |_| {
            reads += 1;
            Ok(Showing {
                connected: vec![display(true), display(false)],
                position: Some(1),
                rate: RefreshRate::new(60, 1),
            })
        });
        assert_eq!(reads, 1);
        assert_eq!(
            reports,
            [
                AgentMessage::ForegroundRefresh(Some(60.0)),
                AgentMessage::ForegroundDisplay(Some(1))
            ]
        );
    }

    /// Item 406: the refresh source sends one report at its first poll, nothing before its next look, one at least at
    /// each period (the foreground may also change meanwhile), and one again after a reconnection; item 466: each
    /// rate with the display that shows the window, and nothing else.
    #[test]
    fn os_the_refresh_source_reports_at_start_each_period_and_after_a_reconnection() {
        let mut s = SessionSource::with(Parts::REFRESH);
        let t = Instant::now();
        let mut out = Vec::new();
        let pairs = |out: &[AgentMessage]| {
            !out.is_empty()
                && out.chunks(2).all(|c| {
                    matches!(
                        c,
                        [
                            AgentMessage::ForegroundRefresh(_),
                            AgentMessage::ForegroundDisplay(_)
                        ]
                    )
                })
        };
        s.poll(t, &mut out);
        assert!(pairs(&out), "{out:?}");
        out.clear();
        s.poll(t + REFRESH_CHECK_EVERY / 2, &mut out);
        assert!(out.is_empty(), "before the next look: {out:?}");
        for k in 1..=2u32 {
            out.clear();
            s.poll(t + REFRESH_EVERY * k, &mut out);
            assert!(pairs(&out), "period {k}: {out:?}");
        }
        s.connected();
        out.clear();
        s.poll(t + REFRESH_EVERY * 2 + REFRESH_CHECK_EVERY / 2, &mut out);
        assert!(pairs(&out), "after a reconnection: {out:?}");
    }

    /// Item 466: the display that shows the window is sent as its index in the inventory's list: its position in the
    /// connected list counted without the virtual displays before it. A virtual display, a position beyond the
    /// `Displays` report's 16 displays, no position (a cloned source, a source no display has), a failed read and no
    /// place send no index.
    #[test]
    fn the_foreground_display_is_its_index_among_the_displays_the_inventory_lists() {
        use perfy_win::display::{Connected, Connection, Showing};
        let display = |connection, primary| Connected {
            instance_id: None,
            connection,
            primary,
        };
        // The `ForegroundDisplay` report of a read of `connected` with the window at `position`.
        let display_report = |connected: Vec<Connected>, position: Option<usize>| {
            let [_, index] = foreground_reports(Some(7u8), move |_| {
                Ok(Showing {
                    connected,
                    position,
                    rate: None,
                })
            });
            index
        };
        let list = vec![
            display(Connection::DisplayPort, true),
            display(Connection::Virtual, false),
            display(Connection::Hdmi, false),
        ];
        let at = |position: Option<usize>| display_report(list.clone(), position);
        assert_eq!(at(Some(0)), AgentMessage::ForegroundDisplay(Some(0)));
        assert_eq!(
            at(Some(2)),
            AgentMessage::ForegroundDisplay(Some(1)),
            "the virtual display before it is not counted"
        );
        assert_eq!(
            at(Some(1)),
            AgentMessage::ForegroundDisplay(None),
            "a virtual display"
        );
        assert_eq!(at(Some(3)), AgentMessage::ForegroundDisplay(None));
        assert_eq!(at(None), AgentMessage::ForegroundDisplay(None));
        let many: Vec<Connected> = (0..20).map(|_| display(Connection::Hdmi, false)).collect();
        let far = |position| display_report(many.clone(), Some(position));
        assert_eq!(far(15), AgentMessage::ForegroundDisplay(Some(15)));
        assert_eq!(
            far(16),
            AgentMessage::ForegroundDisplay(None),
            "beyond the report"
        );
        // A failed read and no place: a_failed_or_impossible_refresh_read_is_sent_as_no_rate.
        for index in 0..=15 {
            assert!(far(index).to_payload().is_ok(), "{index}");
        }
    }

    #[test]
    fn game_mode_is_on_unless_set_to_zero() {
        assert_eq!(game_mode(None), GameMode::On);
        assert_eq!(game_mode(Some(1)), GameMode::On);
        assert_eq!(game_mode(Some(0)), GameMode::Off);
    }

    fn list(exes: &[&str], truncated: bool, skipped: u32) -> Children {
        Children {
            exes: exes.iter().map(|e| (*e).to_owned()).collect(),
            read: u32::try_from(exes.len()).unwrap(),
            pathless: 0,
            truncated,
            skipped,
            stamp: None,
            changed: false,
        }
    }

    /// X3D-PLACEMENT: a listed image is yes whatever its case; a complete list without it is no.
    #[test]
    fn an_image_named_by_the_game_list_is_listed() {
        let l = list(&["Game.exe", "other.exe"], false, 0);
        assert_eq!(game_listing(Some(&l), "game.EXE", None), GameListing::Yes);
        assert_eq!(game_listing(Some(&l), "ÉGame.exe", None), GameListing::No);
        assert_eq!(game_listing(Some(&l), "notepad.exe", None), GameListing::No);
    }

    /// Fault cases: the key absent, an incomplete list (more subkeys than the bound), subkeys that did not read,
    /// garbage entries (no name survived) give unknown unless the image is found anyway.
    #[test]
    fn an_absent_incomplete_or_unreadable_list_is_unknown() {
        assert_eq!(game_listing(None, "game.exe", None), GameListing::Unknown);
        let huge = list(&["a.exe"], true, 0);
        assert_eq!(
            game_listing(Some(&huge), "game.exe", None),
            GameListing::Unknown
        );
        assert_eq!(game_listing(Some(&huge), "A.EXE", None), GameListing::Yes);
        let garbage = list(&[], false, 3);
        assert_eq!(
            game_listing(Some(&garbage), "game.exe", None),
            GameListing::Unknown
        );
        let raced = Children {
            changed: true,
            ..list(&["a.exe"], false, 0)
        };
        assert_eq!(
            game_listing(Some(&raced), "game.exe", Some(false)),
            GameListing::Unknown,
            "L4: the list changed during the read"
        );
        assert_eq!(game_listing(Some(&raced), "a.exe", None), GameListing::Yes);
        assert_eq!(
            game_listing(Some(&list(&[], false, 0)), "game.exe", None),
            GameListing::No,
            "an empty but complete list"
        );
        assert_eq!(
            game_listing(Some(&list(&["x.exe"], false, 0)), "", None),
            GameListing::No
        );
    }

    /// L1: a cached list answers for a new foreground only while the key's stamp is the one read before its walk
    /// and the walk did not race a change; no stamp (key absent or unreadable) reads the list again.
    #[test]
    fn the_cached_game_list_is_reused_only_while_the_key_is_unchanged() {
        let at = |subkeys, written| Stamp { subkeys, written };
        let cached = Children {
            stamp: Some(at(87, 10)),
            ..list(&["a.exe"], false, 0)
        };
        assert!(cache_valid(Some(&cached), Some(at(87, 10))));
        assert!(
            !cache_valid(Some(&cached), Some(at(88, 11))),
            "a subkey added"
        );
        assert!(!cache_valid(Some(&cached), Some(at(87, 11))), "rewritten");
        assert!(!cache_valid(Some(&cached), None), "the key is gone");
        assert!(!cache_valid(None, Some(at(87, 10))), "nothing cached");
        let raced = Children {
            changed: true,
            ..cached.clone()
        };
        assert!(!cache_valid(Some(&raced), Some(at(87, 10))));
        let unstamped = Children {
            stamp: None,
            ..cached
        };
        assert!(!cache_valid(Some(&unstamped), None));
    }

    /// M1 (BC-971): with pathless entries (Store titles), an unnamed image is unknown unless the process is
    /// clearly not packaged; a named image stays yes.
    #[test]
    fn pathless_entries_make_an_unnamed_image_unknown_unless_it_is_not_packaged() {
        let store = Children {
            pathless: 60,
            ..list(&["steam_game.exe"], false, 0)
        };
        let no_path = |packaged| game_listing(Some(&store), "store_game.exe", packaged);
        assert_eq!(no_path(Some(true)), GameListing::Unknown);
        assert_eq!(
            no_path(None),
            GameListing::Unknown,
            "the check did not answer"
        );
        assert_eq!(no_path(Some(false)), GameListing::No);
        assert_eq!(
            game_listing(Some(&store), "STEAM_GAME.exe", Some(true)),
            GameListing::Yes
        );
    }

    /// Item 460: a volume whose read failed keeps the value last sent for it, or reads "not read" without one; the
    /// other volumes keep their own.
    #[test]
    fn a_volume_whose_read_failed_keeps_its_last_value_and_the_others_theirs() {
        let v = |letter: u8, protection: u8| Volume { letter, protection };
        let read = [(b'C', Some(Some(1))), (b'D', None), (b'E', None)];
        assert_eq!(
            volumes(&read, Some(&[v(b'C', 2), v(b'D', 1)])),
            vec![v(b'C', 1), v(b'D', 1), v(b'E', Volume::NOT_READ)]
        );
        assert_eq!(
            volumes(&read, None),
            vec![
                v(b'C', 1),
                v(b'D', Volume::NOT_READ),
                v(b'E', Volume::NOT_READ)
            ]
        );
    }

    #[test]
    fn empty_and_out_of_range_protection_values_are_left_out() {
        assert_eq!(
            volumes(
                &[
                    (b'C', Some(Some(1))),
                    (b'D', Some(None)),
                    (b'E', Some(Some(300))),
                    (b'F', Some(Some(2))),
                    (b'G', Some(Some(255)))
                ],
                None
            ),
            vec![
                Volume {
                    letter: b'C',
                    protection: 1
                },
                Volume {
                    letter: b'F',
                    protection: 2
                }
            ]
        );
    }

    #[test]
    fn os_each_part_is_due_at_its_own_period_and_an_early_poll_reads_nothing() {
        let t = Instant::now();
        for (parts, period) in [
            (Parts::SESSION, IDLE_EVERY),
            (Parts::BITLOCKER, BITLOCKER_EVERY),
            (Parts::WSL, WSL_EVERY),
            (Parts::DISPLAYS, DISPLAYS_EVERY),
            (Parts::GAME_BAR, GAME_BAR_EVERY),
            (Parts::REFRESH, REFRESH_CHECK_EVERY),
        ] {
            let mut s = SessionSource::with(parts);
            assert_eq!(s.next_due(t), Some(t), "never read: due now");
            let mut out = Vec::new();
            s.poll(t, &mut out);
            assert_eq!(s.next_due(t), Some(t + period), "{parts:?}");
            // A wake-up before the due time (spurious, or the clock read again) reads and sends nothing.
            out.clear();
            s.poll(t + period / 2, &mut out);
            assert_eq!(
                (out, s.next_due(t + period / 2)),
                (Vec::new(), Some(t + period)),
                "{parts:?}"
            );
        }
        let none = SessionSource::with(Parts::NONE);
        assert_eq!(none.next_due(t), None, "no part: nothing is ever due");
    }

    #[test]
    fn os_the_first_poll_reports_everything_and_the_next_only_the_idle_time() {
        let mut s = SessionSource::default();
        let mut out = Vec::new();
        let t = Instant::now();
        s.poll(t, &mut out);
        assert!(
            out.iter()
                .any(|m| matches!(m, AgentMessage::InputIdle { .. }))
        );
        assert!(out.iter().any(|m| matches!(m, AgentMessage::Foreground(_))));
        // A listing comes with a foreground process, right after its report.
        let fg = out
            .iter()
            .position(|m| matches!(m, AgentMessage::Foreground(Some(_))));
        let listed = out
            .iter()
            .position(|m| matches!(m, AgentMessage::GameListed(_)));
        assert_eq!(fg.is_some(), listed.is_some(), "{out:?}");
        assert!(fg <= listed);
        assert!(out.iter().any(|m| matches!(m, AgentMessage::GameMode(_))));
        assert!(out.iter().any(|m| matches!(m, AgentMessage::BitLocker(_))));
        // Item 395: the Game Bar state, whatever this machine answers.
        assert!(out.iter().any(|m| matches!(m, AgentMessage::GameBar(_))));
        out.clear();
        s.poll(t + Duration::from_millis(1500), &mut out);
        assert!(
            out.iter()
                .any(|m| matches!(m, AgentMessage::InputIdle { .. }))
        );
        assert!(!out.iter().any(|m| matches!(
            m,
            AgentMessage::GameMode(_) | AgentMessage::BitLocker(_) | AgentMessage::GameBar(_)
        )));
        // A reconnection sends everything again.
        s.connected();
        out.clear();
        s.poll(t + Duration::from_secs(2), &mut out);
        assert!(out.iter().any(|m| matches!(m, AgentMessage::GameMode(_))));
    }
}
