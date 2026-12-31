//! One window per user session (ui.md §1.1): `perfy` and `perfy ui` take the mutex `Local\Perfy.Ui.<user SID>`
//! before opening the window. When another process holds it, the new process looks for the window of another
//! `perfy.exe` of the same image, user and session ([`perfy_win::window::find_peer_windows`]), restores it if it is
//! minimized, brings it to the foreground and exits 0 without opening a window.
//!
//! Squatting: any process of the user's session can create the name first. When no matching window appears
//! within [`PEER_WAIT`], the window opens anyway and the fallback is logged, so holding the name denies nothing.
//! The command-line clients (`report`, `export`, `mark`, `run`, `--version`, `--help`) never get here.
//!
//! Test seam (debug builds only): `perfy ui --test-instance perfy-test-<id>` uses the mutex `Local\<id>` and, in
//! place of the eframe window, a hidden stand-in window of class `<id>` that runs until `WM_CLOSE`; it prints
//! [`STAND_IN_READY`] once the window exists.

use perfy_win::pipe::StopEvent;
use perfy_win::session::SingleInstance;
use perfy_win::window::{Activation, PeerWindow, SessionWindow};
use std::io::Write;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

/// The class winit 0.30 registers for every window (`platform_impl/windows/mod.rs`: `class_name: "Window Class"`);
/// eframe 0.37 offers no way to set another one. A test pins the locked winit version.
pub const WINDOW_CLASS: &str = "Window Class";

/// How long a second process waits for the first one's window before it opens its own.
pub const PEER_WAIT: Duration = Duration::from_secs(2);

/// Interval between two window searches while waiting.
const POLL: Duration = Duration::from_millis(50);

/// Prefix of the names `--test-instance` accepts.
pub const TEST_PREFIX: &str = "perfy-test-";

/// What the stand-in window prints on stdout once it exists.
pub const STAND_IN_READY: &str = "perfy-ui-stand-in-ready";

/// The named mutex and the window class of one kind of window instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    /// The single-instance mutex.
    pub mutex: String,
    /// The window class another instance's window has.
    pub class: String,
    /// The test seam: a hidden stand-in window replaces the eframe window.
    pub stand_in: bool,
}

impl Instance {
    /// The installed window: `Local\Perfy.Ui.<user SID>` and winit's class.
    pub fn production() -> Result<Instance, String> {
        let sid = perfy_win::token::process_user_sid()
            .map_err(|e| format!("the user SID cannot be read: {e}"))?;
        Ok(Instance {
            mutex: production_mutex(&sid),
            class: WINDOW_CLASS.to_owned(),
            stand_in: false,
        })
    }

    /// The test seam for `name` (already checked by [`test_instance_name`]).
    pub fn test(name: &str) -> Instance {
        Instance {
            mutex: format!(r"Local\{name}"),
            class: name.to_owned(),
            stand_in: true,
        }
    }
}

/// The mutex of the installed window for the user `sid` (`Local\` is the namespace of the session).
pub fn production_mutex(sid: &str) -> String {
    format!(r"Local\Perfy.Ui.{sid}")
}

/// Checks a `--test-instance` name: debug builds only, `perfy-test-` then at most 64 ASCII letters, digits or
/// hyphens.
pub fn test_instance_name(name: &str) -> Result<String, String> {
    if !cfg!(debug_assertions) {
        return Err("--test-instance is available in debug builds only".to_owned());
    }
    let rest = name.strip_prefix(TEST_PREFIX).unwrap_or("");
    if rest.is_empty()
        || rest.len() > 64
        || !rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(format!(
            "--test-instance needs a name {TEST_PREFIX}<letters, digits or hyphens>"
        ));
    }
    Ok(name.to_owned())
}

/// The outcome of [`claim`].
pub enum Claim {
    /// Open the window. The lock is held while it is alive; none when the name could not be taken (the fallback).
    Open(Option<SingleInstance>),
    /// Another instance's window was found and activated: exit without a window.
    Activated { pid: u32, activation: Activation },
}

/// Takes the mutex of `instance`, or finds and activates the window of the process that holds it, waiting at most
/// `wait` for that window to appear. Every fallback to opening a window anyway is reported through `log`.
pub fn claim(instance: &Instance, wait: Duration, log: &mut dyn FnMut(&str)) -> Claim {
    match SingleInstance::acquire(&instance.mutex) {
        Ok(Some(lock)) => return Claim::Open(Some(lock)),
        Ok(None) => {}
        Err(e) => {
            log(&format!(
                "the single-instance mutex cannot be created ({e}); opening the window anyway"
            ));
            return Claim::Open(None);
        }
    }
    let deadline = Instant::now() + wait;
    loop {
        match perfy_win::window::find_peer_windows(&instance.class) {
            Ok(peers) => {
                if let Some(claim) = activate_first(&peers) {
                    return claim;
                }
            }
            Err(e) => {
                log(&format!(
                    "the windows of other Perfy instances cannot be listed ({e}); opening the window anyway"
                ));
                return Claim::Open(None);
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(POLL);
    }
    // The holder may have exited meanwhile: take the name if it is free now.
    let lock = SingleInstance::acquire(&instance.mutex).ok().flatten();
    log(&format!(
        "another process holds the single-instance name but no Perfy window of this user appeared within {} s; \
         opening the window anyway",
        wait.as_secs_f32()
    ));
    Claim::Open(lock)
}

/// Activates the first of `peers` that still exists.
fn activate_first(peers: &[PeerWindow]) -> Option<Claim> {
    peers.iter().find_map(|peer| {
        perfy_win::window::activate(peer)
            .ok()
            .map(|activation| Claim::Activated {
                pid: peer.pid,
                activation,
            })
    })
}

/// The line `perfy` prints when it exits because a window is already open.
pub fn activated_message(pid: u32, activation: Activation) -> String {
    let what = if !activation.visible {
        "its window is still opening"
    } else if activation.foreground {
        "its window was brought to the front"
    } else {
        "Windows did not let its window take the foreground"
    };
    format!("Perfy is already open (process {pid}); {what}")
}

/// The test seam's stand-in for the eframe window: a hidden window of class `class` that runs until `WM_CLOSE`.
/// Item 255 (BC-2975): it waits for a message without a time-out, on a stop event that nothing raises (it woke every
/// 100 ms to look at a flag that nothing set); should the event not be created, it falls back to that loop.
pub fn run_stand_in(class: &str) -> Result<(), String> {
    let window = SessionWindow::create(class).map_err(|e| e.to_string())?;
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{STAND_IN_READY}");
    let _ = out.flush();
    match StopEvent::new() {
        Ok(never) => window.run_until(&never, |_| {}),
        Err(_) => window.run(&AtomicBool::new(false), |_| {}),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_production_name_is_per_session_and_user() {
        assert_eq!(
            production_mutex("S-1-5-21-1-2-3-1001"),
            r"Local\Perfy.Ui.S-1-5-21-1-2-3-1001"
        );
        let me = Instance::production().expect("the user SID");
        assert!(me.mutex.starts_with(r"Local\Perfy.Ui.S-1-"), "{}", me.mutex);
        assert_eq!(me.class, WINDOW_CLASS);
        assert!(!me.stand_in);
    }

    /// winit's window class is a constant of its Windows backend: a winit upgrade must re-check it.
    #[test]
    fn the_window_class_is_the_one_of_the_locked_winit() {
        let lock = include_str!("../../../../Cargo.lock");
        let version = lock
            .split("[[package]]")
            .find(|p| p.contains("\nname = \"winit\"\n"))
            .and_then(|p| p.lines().find_map(|l| l.strip_prefix("version = ")))
            .expect("winit in Cargo.lock");
        assert_eq!(
            version, "\"0.30.13\"",
            "re-check WINDOW_CLASS for this winit"
        );
        assert_eq!(WINDOW_CLASS, "Window Class");
    }

    #[test]
    fn test_instance_names_are_debug_only_and_bounded() {
        let good = perfy_ipc::name::test_name();
        assert_eq!(test_instance_name(&good).is_ok(), cfg!(debug_assertions));
        for bad in [
            "",
            "perfy-test-",
            "Perfy.Ui",
            r"perfy-test-a\b",
            "perfy-test-a b",
            "other-name",
            &format!("perfy-test-{}", "a".repeat(65)),
        ] {
            assert!(test_instance_name(bad).is_err(), "{bad:?}");
        }
        let seam = Instance::test("perfy-test-1");
        assert_eq!(seam.mutex, r"Local\perfy-test-1");
        assert_eq!(seam.class, "perfy-test-1");
        assert!(seam.stand_in);
    }

    #[test]
    fn os_a_free_name_is_taken_and_held() {
        let instance = Instance::test(&perfy_ipc::name::test_name());
        let mut logs = Vec::new();
        let Claim::Open(Some(lock)) = claim(&instance, PEER_WAIT, &mut |m| logs.push(m.to_owned()))
        else {
            panic!("the free name was not taken");
        };
        assert!(logs.is_empty(), "{logs:?}");
        assert!(SingleInstance::acquire(&instance.mutex).unwrap().is_none());
        drop(lock);
        assert!(SingleInstance::acquire(&instance.mutex).unwrap().is_some());
    }

    /// A name held by a process without a matching window (here: this one) delays the start by the wait only.
    #[test]
    fn os_a_held_name_without_a_window_falls_back_after_the_wait() {
        let instance = Instance::test(&perfy_ipc::name::test_name());
        let squat = SingleInstance::acquire(&instance.mutex).unwrap().unwrap();
        let wait = Duration::from_millis(300);
        let start = Instant::now();
        let mut logs = Vec::new();
        let claim = claim(&instance, wait, &mut |m| logs.push(m.to_owned()));
        assert!(start.elapsed() >= wait);
        assert!(matches!(claim, Claim::Open(None)));
        assert_eq!(logs.len(), 1);
        assert!(logs[0].contains("no Perfy window"), "{logs:?}");
        drop(squat);
    }

    #[test]
    fn the_message_says_whether_the_window_came_forward() {
        let front = Activation {
            visible: true,
            restored: true,
            foreground: true,
        };
        assert!(activated_message(42, front).contains("process 42"));
        assert!(activated_message(42, front).contains("brought to the front"));
        let refused = Activation {
            visible: true,
            restored: false,
            foreground: false,
        };
        assert!(activated_message(42, refused).contains("did not let"));
        let hidden = Activation {
            visible: false,
            ..refused
        };
        assert!(activated_message(42, hidden).contains("still opening"));
    }
}
