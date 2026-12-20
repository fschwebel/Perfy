//! The programs that hold GPU memory on Now's GPU panel (item 434): named by their image ("ollama.exe") from a lookup
//! by process ID in the window, "process 2328" when the name cannot be read, no 15-minute range on those rows, and one
//! note under them when they hold much less than the VRAM in use. Synthetic series through the real UI paths, in both
//! themes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use perfy::ui::local::FixedLocal;
use perfy::ui::pages::now::{
    GPU_USERS_NOTE_NAME, NOTE_LISTED_SHARE, NOTE_MIN_UNEXPLAINED, gpu_users_note,
};
use perfy::ui::source::session::InlineFeed;
use perfy::ui::source::trace::TraceSource;
use perfy_model::identity::EntityKey;
use perfy_model::units::Unit;
use perfy_replay::scenario::{ScenarioBuilder, Signal};

const GIB: f64 = 1_073_741_824.0;
const MIB: f64 = 1_048_576.0;

/// The GPU's label on the panel.
const GPU: &str = "GPU 10DE:2684";

/// What the synthetic GPU holds: its VRAM in use and the two largest memory users (process ID, VRAM in bytes).
struct Gpu {
    used: f64,
    first: (f64, f64),
    second: Option<(f64, f64)>,
}

/// A 100-s trace that ends where the committed trace ends, with the GPU's load, VRAM and memory users.
fn source(g: &Gpu) -> TraceSource {
    let end = fixture_trace().frames.last().expect("frames").tick;
    let start =
        perfy_model::time::Timestamp::from_micros((end.micros() / 1_000_000 - 100) * 1_000_000);
    let group = perfy_model::frame::GroupId(7);
    let mut b = ScenarioBuilder::new("ui_gpu_users", "test case", start, 100).expect("scenario");
    b.group(group, 1_000_000).expect("group");
    let key = EntityKey::gpu(r"PCI\VEN_10DE&DEV_2684&SUBSYS_00000000&REV_A1\0&0&0&00000003")
        .expect("gpu key");
    let mut series = vec![
        ("gpu.util", "nvml", 0.42),
        ("gpu.vram.used", "nvml", g.used),
        ("gpu.proc.first.pid", "", g.first.0),
        ("gpu.proc.first.local", "", g.first.1),
        ("gpu.proc.first.non_local", "", 0.0),
    ];
    if let Some((pid, local)) = g.second {
        series.extend([
            ("gpu.proc.second.pid", "", pid),
            ("gpu.proc.second.local", "", local),
            ("gpu.proc.second.non_local", "", 0.0),
        ]);
    }
    for (metric, source, value) in series {
        // An empty source is the catalogue's own for the metric.
        let source = if source.is_empty() {
            perfy_model::metrics::rows(metric)
                .next()
                .expect("catalogued")
                .source
        } else {
            source
        };
        b.series(
            group,
            perfy_model::metrics::desc(metric, key.clone(), source).expect("catalogued"),
            Signal::constant(value),
        )
        .expect("series");
    }
    TraceSource::new(b.build().expect("trace"))
}

/// Now over `g` with `local` as the window's local checks.
fn now(
    g: &Gpu,
    local: FixedLocal,
    look: Look,
) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let feed = Box::new(InlineFeed::new(source(g)));
    let mut h = harness(app_with_local(feed, look, Box::new(local)));
    h.run();
    tall(&mut h);
    h.run();
    h
}

/// The user of the GPU that the examples in the brief describe: 141 MiB and 44 MiB held by two programs, 23.5 GiB of
/// VRAM in use.
fn the_screenshot_gpu() -> Gpu {
    Gpu {
        used: 23.5 * GIB,
        first: (2328.0, 141.0 * MIB),
        second: Some((4100.0, 44.0 * MIB)),
    }
}

fn names(list: &[(u64, &str)]) -> FixedLocal {
    let local = FixedLocal::default();
    *local.known_names().lock().unwrap() = list
        .iter()
        .map(|(pid, name)| (*pid, (*name).to_owned()))
        .collect();
    local
}

/// The programs are named by their image, each ID asked for once: "ollama.exe" and "chrome.exe" for the IDs the series
/// hold, not "2328" and "4100".
#[test]
fn the_memory_users_are_named_by_their_image_in_both_themes() {
    for look in [DARK, LIGHT] {
        let local = names(&[(2328, "ollama.exe"), (4100, "chrome.exe"), (7, "other.exe")]);
        let asked = local.image_name_requests();
        let h = now(&the_screenshot_gpu(), local, look);
        assert_eq!(
            value_of(&h, &format!("{GPU}: Largest GPU memory user")),
            "ollama.exe"
        );
        assert_eq!(
            value_of(&h, &format!("{GPU}: Second GPU memory user")),
            "chrome.exe"
        );
        // The names of other processes are not shown: only the IDs the series hold are asked for.
        assert_eq!(*asked.lock().unwrap(), [vec![2328u64, 4100]]);
        assert!(!has_value(
            &h,
            &format!("{GPU}: Largest GPU memory user (PID)")
        ));
    }
}

/// A name that cannot be read reads "process 2328": an ID that names no running process, and a read that fails (a
/// Windows build outside the checked layouts); the rest of the panel keeps drawing.
#[test]
fn a_name_that_cannot_be_read_reads_process_and_its_id_in_both_themes() {
    for look in [DARK, LIGHT] {
        // 2328 is named, 4100 has ended.
        let h = now(&the_screenshot_gpu(), names(&[(2328, "ollama.exe")]), look);
        assert_eq!(
            value_of(&h, &format!("{GPU}: Largest GPU memory user")),
            "ollama.exe"
        );
        assert_eq!(
            value_of(&h, &format!("{GPU}: Second GPU memory user")),
            "process 4100"
        );
        // The read fails.
        let mut local = names(&[(2328, "ollama.exe")]);
        local.names_error = Some("Windows build not supported".to_owned());
        let h = now(&the_screenshot_gpu(), local, look);
        assert_eq!(
            value_of(&h, &format!("{GPU}: Largest GPU memory user")),
            "process 2328"
        );
        assert_eq!(
            value_of(&h, &format!("{GPU}: Second GPU memory user")),
            "process 4100"
        );
        assert!(
            has_value(&h, &format!("{GPU}: Load")),
            "the panel still draws"
        );
        assert!(has_value(&h, &format!("{GPU}: Largest user's VRAM")));
        // A process ID grouped by digits would read "4 100".
        assert!(!value_of(&h, &format!("{GPU}: Second GPU memory user")).contains("4 100"));
    }
}

/// A row of names or IDs shows no 15-minute range: its minimum and maximum cells are not drawn (they were dashes),
/// while the amounts beside them keep theirs.
#[test]
fn the_rows_of_names_have_no_range_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = now(&the_screenshot_gpu(), names(&[(2328, "ollama.exe")]), look);
        for row in ["Largest GPU memory user", "Second GPU memory user"] {
            for column in ["Min (15 min)", "Max (15 min)"] {
                assert!(
                    !has_value(&h, &format!("{GPU}: {row}: {column}")),
                    "{row}: {column}"
                );
            }
        }
        assert!(has_value(
            &h,
            &format!("{GPU}: Largest user's VRAM: Min (15 min)")
        ));
    }
}

/// The note under the memory users, from the figures the panel has: the screenshot's GPU (185 MiB listed of 23.5 GiB in
/// use) reads it, in the words of the brief, and nothing is said when the programs listed hold most of the VRAM.
#[test]
fn the_note_explains_the_vram_that_no_listed_program_holds_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = now(&the_screenshot_gpu(), FixedLocal::default(), look);
        let p = profile(look);
        let q = |v: f64| p.quantity(Unit::Byte, "gpu.vram.used", v);
        assert_eq!(
            value_of(&h, &format!("{GPU}: {GPU_USERS_NOTE_NAME}")),
            format!(
                "The programs listed hold {} of the {} in use; the rest belongs to other or shared programs, or to \
                 WSL or a virtual machine using the GPU.",
                q(185.0 * MIB),
                q(23.5 * GIB)
            )
        );
        // The programs listed hold 9 of the 10 GiB in use: no note.
        let busy = Gpu {
            used: 10.0 * GIB,
            first: (2328.0, 9.0 * GIB),
            second: None,
        };
        let h = now(&busy, FixedLocal::default(), look);
        assert!(!has_value(&h, &format!("{GPU}: {GPU_USERS_NOTE_NAME}")));
    }
}

/// The threshold of the note: the listed programs hold less than half of the VRAM in use and leave at least 1 GiB.
#[test]
fn the_note_shows_on_one_side_of_its_threshold_only() {
    let p = profile(DARK);
    // Just below half: a note. At half and above: none.
    let used = 8.0 * GIB;
    assert!(gpu_users_note(&p, used, used * NOTE_LISTED_SHARE - 1.0).is_some());
    assert!(gpu_users_note(&p, used, used * NOTE_LISTED_SHARE).is_none());
    assert!(gpu_users_note(&p, used, used * 0.9).is_none());
    // The unexplained part must reach 1 GiB: 1.05 GiB in use, 100 MiB listed leaves less than that.
    assert!(gpu_users_note(&p, 1.05 * GIB, 100.0 * MIB).is_none());
    assert!(gpu_users_note(&p, 1.0 * GIB + 200.0 * MIB, 100.0 * MIB).is_some());
    assert!(
        gpu_users_note(&p, NOTE_MIN_UNEXPLAINED, 0.0).is_some(),
        "exactly 1 GiB unexplained"
    );
    assert!(gpu_users_note(&p, NOTE_MIN_UNEXPLAINED - 1.0, 0.0).is_none());
    // Nothing listed and a lot in use: the note says 0 B were listed rather than hiding the gap.
    assert!(
        gpu_users_note(&p, 4.0 * GIB, 0.0)
            .expect("a note")
            .starts_with("The programs listed hold ")
    );
    // Values that are not readings give no note.
    for (used, listed) in [
        (f64::NAN, 0.0),
        (4.0 * GIB, f64::NAN),
        (f64::INFINITY, 0.0),
        (4.0 * GIB, f64::INFINITY),
        (-1.0, 0.0),
        (4.0 * GIB, -1.0),
    ] {
        assert!(
            gpu_users_note(&p, used, listed).is_none(),
            "{used} {listed}"
        );
    }
}

/// Absurd IDs and values draw: a process ID that is not an ID is "process" with nothing to name, and the panel draws.
#[test]
fn absurd_ids_and_sizes_still_draw_in_both_themes() {
    for look in [DARK, LIGHT] {
        for (pid, local) in [(0.0, 1.0), (-5.0, 1.0), (1.5, 1.0), (1.0e18, f64::MAX)] {
            let g = Gpu {
                used: 4.0 * GIB,
                first: (pid, local),
                second: None,
            };
            let h = now(&g, names(&[(1, "x.exe")]), look);
            assert!(has_value(&h, &format!("{GPU}: Load")), "{pid}");
        }
    }
}

/// The names are read again after their period or when the IDs change, never faster than the minimum gap, and a
/// name is made display-safe and bounded before it is shown.
#[test]
fn a_name_read_is_repeated_only_after_its_period_and_the_name_is_made_display_safe() {
    use perfy::ui::gpu_users::{MAX_NAME, MIN_GAP_US, REFRESH_US, refresh};
    let local = names(&[(2328, "ollama\u{7}.exe"), (4100, &"x".repeat(300))]);
    let requests = local.image_name_requests();
    let mut h = now(&the_screenshot_gpu(), local.clone(), DARK);
    let first = requests.lock().unwrap().len();
    assert_eq!(first, 1);
    let at = h.state().model.now().expect("a clock reading");
    let later = |us: i64| perfy_model::time::Timestamp::from_micros(at.micros() + us);
    // Within the period with the same IDs: no new read.
    refresh(&mut h.state_mut().model, &local, later(MIN_GAP_US + 1));
    assert_eq!(requests.lock().unwrap().len(), first);
    // After the period: read again, the same IDs asked for.
    refresh(&mut h.state_mut().model, &local, later(REFRESH_US + 1));
    assert_eq!(requests.lock().unwrap().len(), first + 1);
    // The name shown has no control character and at most MAX_NAME bytes.
    let model = &h.state().model;
    let one = model.gpu_users.label(2328);
    let two = model.gpu_users.label(4100);
    assert!(!one.chars().any(char::is_control), "{one:?}");
    assert!(two.len() <= MAX_NAME + 8, "{two:?}");
    assert!(two.len() < 300);
}

/// A failed read leaves the IDs without names, with the reason, and a later read that works names them again.
#[test]
fn a_failed_name_read_is_said_and_the_next_one_recovers() {
    use perfy::ui::gpu_users::{REFRESH_US, refresh};
    let mut local = names(&[(2328, "ollama.exe")]);
    local.names_error = Some("Windows build not supported".to_owned());
    let mut h = now(&the_screenshot_gpu(), local.clone(), DARK);
    assert_eq!(h.state().model.gpu_users.name(2328), None);
    assert_eq!(
        h.state().model.gpu_users.failure(),
        Some("Windows build not supported")
    );
    local.names_error = None;
    let at = h.state().model.now().expect("a clock reading");
    let later = perfy_model::time::Timestamp::from_micros(at.micros() + REFRESH_US + 1);
    refresh(&mut h.state_mut().model, &local, later);
    assert_eq!(h.state().model.gpu_users.name(2328), Some("ollama.exe"));
    assert_eq!(h.state().model.gpu_users.failure(), None);
}
