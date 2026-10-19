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
//!
//! Everything is sent again after a reconnection. The agent runs BitLocker as a source of its own ([`Parts`]), so
//! that a slow shell property store does not hold the foreground and idle values (AGENTS.md §15).

use crate::link::Source;
use perfy_win::gamestore::{Children, Stamp};
use perfy_wire::agent::{
    AgentMessage, ForegroundProcess, GameListed, GameListing, GameMode, ImageName, Volume,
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

/// The volumes of a BitLocker read: volumes whose property is empty (not BitLocker-capable) or outside 0-255 are
/// left out.
pub fn volumes(read: &[(u8, Option<i64>)]) -> Vec<Volume> {
    read.iter()
        .filter_map(|&(letter, state)| {
            Some(Volume {
                letter,
                protection: u8::try_from(state?).ok()?,
            })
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
}

impl Parts {
    /// Input idle, foreground app and Game Mode.
    pub const SESSION: Parts = Parts {
        idle: true,
        foreground: true,
        game: true,
        bitlocker: false,
    };
    /// BitLocker only.
    pub const BITLOCKER: Parts = Parts {
        idle: false,
        foreground: false,
        game: false,
        bitlocker: true,
    };
    pub const ALL: Parts = Parts {
        idle: true,
        foreground: true,
        game: true,
        bitlocker: true,
    };
}

/// The session source: foreground app, input idle, Game Mode and BitLocker (those of its [`Parts`]).
pub struct SessionSource {
    parts: Parts,
    idle: Every,
    foreground: Every,
    game: Every,
    bitlocker: Every,
    game_list: Every,
    sent_foreground: Option<Option<ForegroundProcess>>,
    sent_listing: Option<GameListed>,
    /// The last game list read (L1), reused for a new foreground while the key is unchanged.
    game_cache: Option<Children>,
    sent_game: Option<GameMode>,
    sent_bitlocker: Option<Vec<Volume>>,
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
            game_list: Every::new(GAME_LIST_EVERY),
            sent_foreground: None,
            sent_listing: None,
            game_cache: None,
            sent_game: None,
            sent_bitlocker: None,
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
            let current = volumes(&read);
            if self.sent_bitlocker.as_ref() != Some(&current) {
                out.push(AgentMessage::BitLocker(current.clone()));
                self.sent_bitlocker = Some(current);
            }
        }
    }

    fn connected(&mut self) {
        *self = SessionSource::with(self.parts);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn empty_and_out_of_range_protection_values_are_left_out() {
        assert_eq!(
            volumes(&[
                (b'C', Some(1)),
                (b'D', None),
                (b'E', Some(300)),
                (b'F', Some(2))
            ]),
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
        out.clear();
        s.poll(t + Duration::from_millis(1500), &mut out);
        assert!(
            out.iter()
                .any(|m| matches!(m, AgentMessage::InputIdle { .. }))
        );
        assert!(
            !out.iter()
                .any(|m| matches!(m, AgentMessage::GameMode(_) | AgentMessage::BitLocker(_)))
        );
        // A reconnection sends everything again.
        s.connected();
        out.clear();
        s.poll(t + Duration::from_secs(2), &mut out);
        assert!(out.iter().any(|m| matches!(m, AgentMessage::GameMode(_))));
    }
}
