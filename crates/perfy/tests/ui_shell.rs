//! Behaviour tests of the window shell through AccessKit (docs/design/ui.md §6, testing.md §11), with the in-memory
//! trace source, in dark and light themes: side-bar navigation, theme switching and persistence, the disconnected and
//! refused connection states, the wall-clock freshness and countdown (UIR-07), the live limiter line (UIR-08), and
//! the bundled fonts.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
#[path = "../src/source_scan_tests.rs"]
mod source_scan;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::{App, AppConfig};
use perfy::ui::format::NumberStyle;
use perfy::ui::prefs::{Prefs, PrefsStore};
use perfy::ui::source::pipe::{Endpoint, PipeSource};
use perfy::ui::source::session::{Feed, InlineFeed, Wake};
use perfy::ui::source::trace::TraceSource;
use perfy::ui::source::{Command, DataSource, Event};
use perfy_ipc::client::{ExpectedOwner, ServerCheck, ServerPid};
use perfy_model::frame::{GroupFrame, Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::time::{ManualClock, Timestamp};
use perfy_replay::trace::{Trace, TraceSeries};
use std::sync::Arc;

/// A harness whose app and session share one manual clock starting at the trace's end, so a test can let time
/// pass without frames (the session retries on that clock, unlike `source_harness`).
fn clocked_harness(
    source: impl DataSource + 'static,
    look: Look,
) -> (Harness<'static, App>, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::new(last_tick(&trace())));
    let app = App::new(AppConfig {
        feed: Box::new(InlineFeed::with_clock(source, clock.clone())),
        clock: clock.clone(),
        zone: zone(),
        prefs_store: None,
        prefs: Prefs {
            theme: look.theme,
            number_style: look.numbers,
        },
        local: Box::new(perfy::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    });
    let mut h = harness(app);
    h.run();
    (h, clock)
}

/// Lets `seconds` pass on `clock` and draws the window again.
fn wait(h: &mut Harness<'static, App>, clock: &ManualClock, seconds: i64) {
    clock.advance_micros(seconds * 1_000_000);
    h.run();
}

/// DEC-174: below the look's `rail_below` the side bar is a rail of icons; each entry keeps its name and opens its
/// page, and the rail is narrower than the full side bar, in both themes.
#[test]
fn the_rail_of_a_narrow_window_opens_every_page() {
    let look = perfy::ui::look::SLATE;
    for theme in [DARK, LIGHT] {
        let mut h = trace_harness(theme);
        for width in [700.0, 1280.0] {
            h.set_size(egui::vec2(width, 900.0));
            h.run_steps(3);
            let rail = width < look.rail_below;
            let nav = h
                .get_by_role_and_label(egui::accesskit::Role::Button, "Settings")
                .rect();
            if rail {
                assert!(nav.width() <= look.rail_width, "{width}: {nav:?}");
            } else {
                assert!(nav.width() > look.rail_width, "{width}: {nav:?}");
            }
            for page in perfy::ui::app::Page::ALL {
                // The entry's button, known by its place in the side bar (BC-3531); Advice is named with its count.
                open(&mut h, page.title());
                assert_eq!(h.state().page, page, "{width}: {}", page.title());
            }
        }
    }
}

#[test]
fn the_side_bar_opens_every_page() {
    let mut h = trace_harness(DARK);
    for (page, marker) in [
        ("Measurements", "Measurements range"),
        ("Sessions & events", "Sessions status"),
        ("About", "Stored samples"),
        ("Compare", "Window A"),
        ("Components", "Inventory"),
        ("Advice", "Advice status"),
        ("Know your PC", "Know your PC intro"),
        ("Bottlenecks", "Bottlenecks status"),
        ("Settings", "Preferences saved"),
        ("About", "Pipe"),
        ("Now", "As of"),
    ] {
        open(&mut h, page);
        assert!(has_value(&h, marker), "{page} shows {marker}");
        assert!(
            !h.get_by_role_and_label(egui::accesskit::Role::Button, page)
                .accesskit_node()
                .is_disabled(),
            "{page}"
        );
    }
}

#[test]
fn choosing_dark_light_then_auto_switches_the_colour_mode() {
    let mut h = trace_harness(DARK);
    open(&mut h, "Settings");
    h.get_by_label("Light").click();
    h.run();
    assert_eq!(h.ctx.theme(), egui::Theme::Light);
    h.get_by_label("Dark").click();
    h.run();
    assert_eq!(h.ctx.theme(), egui::Theme::Dark);
    h.get_by_label("Auto").click();
    h.run();
    assert_eq!(
        h.ctx.options(|o| o.theme_preference),
        egui::ThemePreference::System
    );
}

/// "Auto" follows the operating system's theme, injected here.
#[test]
fn auto_follows_the_injected_system_theme() {
    let auto = Look {
        theme: egui::ThemePreference::System,
        numbers: NumberStyle::Point,
    };
    let mut h = trace_harness(auto);
    for system in [egui::Theme::Light, egui::Theme::Dark, egui::Theme::Light] {
        h.input_mut().system_theme = Some(system);
        h.run();
        assert_eq!(h.ctx.theme(), system);
    }
}

#[test]
fn the_colour_mode_and_number_style_persist_per_user() {
    let dir = TempDir::new("prefs");
    let path = dir.0.join("Perfy").join("ui.toml");
    let new = |look| {
        let feed = Box::new(InlineFeed::new(trace_source()));
        let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
        h.run();
        h
    };
    let mut h = new(LIGHT);
    // No file yet: the defaults (Auto, decimal point) apply, not the look passed without a store.
    assert_eq!(
        h.ctx.options(|o| o.theme_preference),
        egui::ThemePreference::System
    );
    open(&mut h, "Settings");
    h.get_by_label("Dark").click();
    h.run();
    h.get_by_label(NumberStyle::Comma.label()).click();
    h.run();
    let text = std::fs::read_to_string(&path).expect("preferences written");
    assert!(
        text.contains("theme = \"dark\"") && text.contains("number_style = \"comma\""),
        "{text}"
    );
    let h2 = new(LIGHT);
    assert_eq!(
        h2.ctx.options(|o| o.theme_preference),
        egui::ThemePreference::Dark
    );
    assert!(value_of(&h2, "Memory: Used").contains(','));
}

#[test]
fn a_missing_collector_shows_not_running_and_the_next_attempt() {
    let endpoint = Endpoint::console(&perfy_ipc::name::test_name()).expect("valid name");
    let mut h = source_harness(PipeSource::new(endpoint), DARK);
    h.run();
    assert_eq!(value_of(&h, "Connection"), "Service not running");
    // DEC-119: the banner's heading names the state.
    assert_eq!(
        value_of(&h, perfy::ui::app::BANNER_HEADING),
        "The Perfy service is not running"
    );
    // UIR-06: the banner says the cause (Windows error 2) and what to do, then the raw text.
    // The heading's sentence is not repeated.
    let not_running = "Start it in Services (service \"Perfy\") or restart the computer";
    assert!(value_of(&h, "Cause").starts_with(not_running), "banner");
    // The raw text is under a collapsed "Details".
    assert!(!has_value(&h, "Error detail"));
    h.get_by_label("Details").click();
    h.run();
    assert!(!value_of(&h, "Error detail").is_empty());
    assert_eq!(value_of(&h, "Next attempt"), "Next attempt in 1\u{a0}s");
    // Every page still renders.
    for page in ["Measurements", "About", "Compare", "Settings"] {
        open(&mut h, page);
        assert!(value_of(&h, "Cause").starts_with(not_running), "{page}");
    }
}

/// A pipe owned by another account than the expected one is refused before a byte is written.
#[test]
fn a_server_with_the_wrong_owner_is_refused() {
    let name = perfy_ipc::name::test_name();
    let _squatter = perfy_win::pipe::Pipe::create_server(
        &name,
        None,
        &perfy_win::pipe::ServerOptions {
            first_instance: true,
            max_instances: 4,
            out_buffer: 4096,
            in_buffer: 4096,
        },
    )
    .expect("pipe created");
    let endpoint = Endpoint {
        name,
        check: ServerCheck {
            owner: ExpectedOwner::Sid(perfy_ipc::sddl::SYSTEM.to_owned()),
            pid: ServerPid::Any,
        },
    };
    let mut h = source_harness(PipeSource::new(endpoint), LIGHT);
    h.run();
    let shown = value_of(&h, "Connection");
    assert!(shown.starts_with("Connection refused"), "{shown}");
    h.get_by_label("Details").click();
    h.run();
    assert!(value_of(&h, "Error detail").contains("nothing was sent"));
}

/// The bundled fonts render the symbols the formats use: °, µ, ≤, the dashes, the no-break group separators, the
/// middle dot and × (the UI uses the proportional family only). They have no arrows (↓, ↑, →).
#[test]
fn the_bundled_fonts_have_every_glyph_the_formats_use() {
    let h = trace_harness(DARK);
    let id = egui::FontId::new(14.0, egui::FontFamily::Proportional);
    assert!(
        h.ctx
            .fonts_mut(|f| f.has_glyphs(&id, "°µ≤−–\u{00A0}\u{202F}\u{b7}\u{2022}×"))
    );
}

/// Characters in UI string literals that are never drawn: trademark signs the device names drop (`device_names`).
const NOT_DRAWN: [char; 2] = ['\u{2122}', '\u{ae}'];

/// Bug class BC-370: every character of every string and character literal in the UI code (`src/ui`, outside the
/// test modules) has a glyph in the bundled fonts, so a text never draws a missing-glyph box (an arrow "→" in the
/// change texts did).
#[test]
fn the_bundled_fonts_have_every_glyph_the_ui_literals_use() {
    let h = trace_harness(DARK);
    let id = egui::FontId::new(14.0, egui::FontFamily::Proportional);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui");
    let mut missing = Vec::new();
    for (path, line, c) in ui_literal_chars(&root) {
        if c.is_control() || NOT_DRAWN.contains(&c) {
            continue;
        }
        if !h.ctx.fonts_mut(|f| f.has_glyphs(&id, &c.to_string())) {
            missing.push(format!("U+{:04X} at {}:{line}", c as u32, path.display()));
        }
    }
    assert!(missing.is_empty(), "no glyph: {missing:#?}");
}

/// The characters of the string and character literals in the `.rs` files under `dir`, with their file and line,
/// escapes decoded; comments and the `#[cfg(test)]` items, each up to its own end (BC-2402: the scan stopped at a
/// file's first `#[cfg(test)]` line), are skipped. A non-ASCII character outside a literal fails the scan, so a
/// literal the scanner misreads cannot hide one.
fn ui_literal_chars(dir: &std::path::Path) -> Vec<(std::path::PathBuf, usize, char)> {
    let mut out = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for entry in std::fs::read_dir(&d).expect("the UI sources") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).expect("a UI source");
                let code = source_scan::without_test_items(&text);
                for (line, c) in literal_chars(&code, &path) {
                    out.push((path.clone(), line, c));
                }
            }
        }
    }
    out
}

/// The literal characters of `code` with their line numbers (see [`ui_literal_chars`]).
fn literal_chars(code: &str, path: &std::path::Path) -> Vec<(usize, char)> {
    let s: Vec<char> = code.chars().collect();
    let mut out = Vec::new();
    let (mut i, mut line) = (0, 1);
    let at = |i: usize| s.get(i).copied().unwrap_or('\0');
    while i < s.len() {
        let c = s[i];
        if c == '\n' {
            line += 1;
            i += 1;
        } else if c == '/' && at(i + 1) == '/' {
            while i < s.len() && s[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && at(i + 1) == '*' {
            i += 2;
            while i < s.len() && !(s[i] == '*' && at(i + 1) == '/') {
                line += usize::from(s[i] == '\n');
                i += 1;
            }
            i += 2;
        } else if c == 'r'
            && (at(i + 1) == '"' || at(i + 1) == '#')
            && !ident_char(at(i.wrapping_sub(1)))
        {
            let mut j = i + 1;
            while at(j) == '#' {
                j += 1;
            }
            if at(j) != '"' {
                i += 1;
                continue;
            }
            let close: String = std::iter::once('"')
                .chain(std::iter::repeat_n('#', j - i - 1))
                .collect();
            let close: Vec<char> = close.chars().collect();
            i = j + 1;
            while i < s.len() && s[i..].get(..close.len()) != Some(&close[..]) {
                line += usize::from(s[i] == '\n');
                out.push((line, s[i]));
                i += 1;
            }
            i += close.len();
        } else if c == '"' {
            i += 1;
            while i < s.len() && s[i] != '"' {
                let (ch, next) = unescape(&s, i);
                line += usize::from(s[i] == '\n');
                if let Some(ch) = ch {
                    out.push((line, ch));
                }
                i = next;
            }
            i += 1;
        } else if c == '\'' && (at(i + 1) == '\\' || at(i + 2) == '\'') {
            let (ch, next) = unescape(&s, i + 1);
            out.extend(ch.map(|ch| (line, ch)));
            i = next + 1;
        } else {
            assert!(
                c.is_ascii(),
                "U+{:04X} outside a literal at {}:{line}",
                c as u32,
                path.display()
            );
            i += 1;
        }
    }
    out
}

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The character at `s[i]` in a literal, escapes decoded (`None` for a line continuation), and the next index.
fn unescape(s: &[char], i: usize) -> (Option<char>, usize) {
    if s[i] != '\\' {
        return (Some(s[i]), i + 1);
    }
    match s.get(i + 1).copied().unwrap_or('\0') {
        'u' => {
            let end = (i..s.len())
                .find(|&j| s[j] == '}')
                .expect("a closed \\u escape");
            let hex: String = s[i + 3..end].iter().collect();
            let code = u32::from_str_radix(&hex.replace('_', ""), 16).expect("a hex escape");
            (char::from_u32(code), end + 1)
        }
        'x' => {
            let hex: String = s[i + 2..i + 4].iter().collect();
            let code = u32::from_str_radix(&hex, 16).expect("a hex escape");
            (char::from_u32(code), i + 4)
        }
        '\n' => {
            let mut j = i + 1;
            while s.get(j).is_some_and(|c| c.is_whitespace()) {
                j += 1;
            }
            (None, j)
        }
        'n' => (Some('\n'), i + 2),
        't' => (Some('\t'), i + 2),
        'r' => (Some('\r'), i + 2),
        '0' => (Some('\0'), i + 2),
        other => (Some(other), i + 2),
    }
}

/// UIR-07, bug class BC-155: with no frame for 10 s, a 1 Hz series reads stale (it stayed "fresh" while its age
/// was measured against the newest tick).
#[test]
fn values_go_stale_when_the_clock_advances_without_frames() {
    for look in [DARK, LIGHT] {
        let (mut h, clock) = clocked_harness(trace_source(), look);
        let name = "Memory: Used status";
        let before = value_of_node(&h, name);
        assert!(before.starts_with("fresh"), "{before}");
        wait(&mut h, &clock, 10);
        let after = value_of_node(&h, name);
        assert!(
            after.starts_with("stale: no sample for 10\u{a0}s"),
            "{after}"
        );
    }
}

/// UIR-07: the reconnect countdown is a deadline on the clock, so it moves between attempts.
#[test]
fn the_reconnect_countdown_moves_with_the_clock() {
    for look in [DARK, LIGHT] {
        let endpoint = Endpoint::console(&perfy_ipc::name::test_name()).expect("valid name");
        let (mut h, clock) = clocked_harness(PipeSource::new(endpoint), look);
        assert_eq!(value_of(&h, "Next attempt"), "Next attempt in 1\u{a0}s");
        // Failed attempts at 1 s and 3 s; the third, at 7 s, sets an 8 s delay.
        for step in [1, 2, 4] {
            wait(&mut h, &clock, step);
        }
        assert_eq!(value_of(&h, "Next attempt"), "Next attempt in 8\u{a0}s");
        wait(&mut h, &clock, 3);
        assert_eq!(value_of(&h, "Next attempt"), "Next attempt in 5\u{a0}s");
    }
}

/// The value of a node with any role labelled `name`.
fn value_of_node(h: &Harness<'static, App>, name: &str) -> String {
    h.get_by_label(name)
        .value()
        .unwrap_or_else(|| panic!("{name} has no value"))
}

/// The committed trace plus one frame of the classifier's label series after its last frame: `values` are
/// (metric, entity key, value), and the entity `gpu` stands for the trace's GPU. Returns the trace and the tick.
fn labelled_trace(values: &[(&str, &str, f64)]) -> (Trace, Timestamp) {
    let mut t = trace();
    let last = t.frames.last().expect("frames").clone();
    let previous = t
        .frames
        .iter()
        .rev()
        .skip(1)
        .find(|f| f.group == last.group)
        .expect("two frames of the last group");
    let tick = last
        .tick
        .checked_add_micros(last.tick.micros_since(previous.tick))
        .expect("tick");
    let gpu = t
        .header
        .series
        .iter()
        .map(|s| s.desc.key.entity.clone())
        .find(|k| k.kind() == "gpu")
        .expect("a GPU in the trace");
    let first = t
        .header
        .series
        .iter()
        .map(|s| s.id.0)
        .max()
        .expect("series")
        + 1;
    let mut samples = Vec::new();
    for (next, (metric, entity, value)) in (first..).zip(values) {
        let entity = if *entity == "gpu" {
            gpu.clone()
        } else {
            EntityKey::parse(entity).expect("entity key")
        };
        let desc = perfy_model::metrics::desc(metric, entity, "analytics").expect("catalogued");
        t.header.series.push(TraceSeries {
            id: SeriesId(next),
            group: last.group,
            desc,
        });
        let sample = Sample {
            value: Some(*value),
            flags: SampleFlags::NONE,
        };
        samples.push((SeriesId(next), sample));
    }
    t.frames.push(GroupFrame {
        group: last.group,
        tick,
        samples,
    });
    (t, tick)
}

/// The recorded trace with one more frame, one tick after the last of its group, where the series of `metric` from
/// `source` reads `value`. A series the trace does not have is added on the entity and in the group of the trace's
/// first series of the same domain (`mem.*`, `disk.*`), from the same source if there is one.
fn trace_with_value(metric: &str, source: &str, value: f64) -> (Trace, Timestamp) {
    let mut t = trace();
    let domain = metric.split('.').next().expect("domain");
    let existing = t
        .header
        .series
        .iter()
        .find(|s| s.desc.key.metric.as_str() == metric && s.desc.key.source.as_str() == source)
        .map(|s| (s.id, s.group));
    let series = existing.unwrap_or_else(|| {
        let of_domain =
            |s: &&TraceSeries| s.desc.key.metric.as_str().split('.').next() == Some(domain);
        let sibling = t
            .header
            .series
            .iter()
            .filter(of_domain)
            .find(|s| s.desc.key.source.as_str() == source)
            .or_else(|| t.header.series.iter().find(of_domain))
            .expect("a series of the domain");
        let (entity, group) = (sibling.desc.key.entity.clone(), sibling.group);
        let id = SeriesId(
            t.header
                .series
                .iter()
                .map(|s| s.id.0)
                .max()
                .expect("series")
                + 1,
        );
        let desc = perfy_model::metrics::desc(metric, entity, source).expect("catalogued");
        t.header.series.push(TraceSeries { id, group, desc });
        (id, group)
    });
    let ticks: Vec<Timestamp> = t
        .frames
        .iter()
        .filter(|f| f.group == series.1)
        .map(|f| f.tick)
        .collect();
    let [.., previous, last] = ticks[..] else {
        panic!("two frames of the group");
    };
    let tick = last
        .checked_add_micros(last.micros_since(previous))
        .expect("tick");
    let sample = Sample {
        value: Some(value),
        flags: SampleFlags::NONE,
    };
    t.frames.push(GroupFrame {
        group: series.1,
        tick,
        samples: vec![(series.0, sample)],
    });
    (t, tick)
}

/// BC-337 (LUI-23): an NVMe composite temperature of 321 K (47.85 °C; the source's resolution is 1 K) reads 48 °C
/// on Now, as the store keeps it, not 47.9 °C; in both themes.
#[test]
fn a_whole_kelvin_temperature_reads_in_whole_degrees() {
    for look in [DARK, LIGHT] {
        let (trace, tick) = trace_with_value("disk.temp", "nvme", 47.85);
        let (mut h, clock) = clocked_harness(TraceSource::new(trace), look);
        clock.advance_micros(tick.micros_since(last_tick(&common::trace())));
        h.run();
        let caption = h
            .state()
            .model
            .series_of("disk.temp")
            .next()
            .map(|s| s.caption())
            .expect("disk temperature series");
        assert_eq!(value_of(&h, &caption), "48\u{a0}°C", "{caption}");
    }
}

/// M5.311 (LUI-27): on Now a standby cache lifetime of 1 810 s reads "30 min 10 s", and no throttling time at all
/// "0 s"; in both themes.
#[test]
fn long_and_zero_durations_read_in_words_on_now() {
    for look in [DARK, LIGHT] {
        for (metric, source, value, expected) in [
            (
                "mem.standby.lifetime",
                "pdh-mem",
                1810.0,
                "30\u{a0}min\u{a0}10\u{a0}s",
            ),
            ("disk.throttle.time", "nvme", 0.0, "0\u{a0}s"),
        ] {
            let (trace, tick) = trace_with_value(metric, source, value);
            let (mut h, clock) = clocked_harness(TraceSource::new(trace), look);
            clock.advance_micros(tick.micros_since(last_tick(&common::trace())));
            h.run();
            let caption = h
                .state()
                .model
                .series_of(metric)
                .next()
                .map(|s| s.caption())
                .expect("series");
            assert_eq!(value_of(&h, &caption), expected, "{caption}");
        }
    }
}

/// M5.312 (LUI-54): a negative value on Now carries U+2212 MINUS SIGN, not a hyphen-minus: "−56 dBm"; in both
/// themes.
#[test]
fn negative_values_use_the_minus_sign() {
    for look in [DARK, LIGHT] {
        let (trace, tick) = trace_with_value("net.wifi.rssi", "wlan", -56.0);
        let (mut h, clock) = clocked_harness(TraceSource::new(trace), look);
        clock.advance_micros(tick.micros_since(last_tick(&common::trace())));
        h.run();
        let caption = h
            .state()
            .model
            .series_of("net.wifi.rssi")
            .next()
            .map(|s| s.caption())
            .expect("series");
        assert_eq!(value_of(&h, &caption), "\u{2212}56\u{a0}dBm", "{caption}");
    }
}

/// M5.313 (LUI-16): once the capture ends (no frame for a minute, the game left the foreground), the Frames tile
/// reads "No capture", says why and when the last capture ended, instead of "No game captured"; in both themes.
#[test]
fn the_frames_tile_says_why_nothing_is_captured() {
    for look in [DARK, LIGHT] {
        let (mut h, clock) = clocked_harness(fixture_source(), look);
        h.run();
        assert_ne!(value_of(&h, "Summary: Frames"), "No capture");
        let frames = fixture_trace();
        let fps = frames
            .header
            .series
            .iter()
            .find(|s| s.desc.key.metric.as_str() == "frame.fps")
            .map(|s| s.id)
            .expect("frame.fps");
        let last = frames
            .frames
            .iter()
            .filter(|f| {
                f.samples
                    .iter()
                    .any(|(id, s)| *id == fps && s.value.is_some_and(|v| v > 0.0))
            })
            .map(|f| f.tick)
            .max()
            .expect("frames");
        wait(&mut h, &clock, 60);
        assert_eq!(value_of(&h, "Summary: Frames"), "No capture");
        assert_eq!(
            value_of(&h, "Summary: Frames: Reason"),
            "No game in the foreground"
        );
        assert_eq!(
            value_of(&h, "Summary: Frames: Last capture"),
            format!("Last capture ended {}", profile(look).time(last))
        );
        // 286: the frame rate of the last 15 minutes stays drawn after the capture ends (switching to Perfy ends it).
        assert!(
            h.query_by_label("Summary: Frames: chart").is_some(),
            "the frame rate chart is gone"
        );
    }
}

/// M5.314 (LUI-17): the Storage tile names what its value is and which drive it belongs to ("Active time · <drive>"),
/// and gives the read and write rates as those of all drives; in both themes.
#[test]
fn the_storage_tile_names_its_drive_and_its_totals() {
    for look in [DARK, LIGHT] {
        let (trace, tick) = trace_with_value("disk.busy", "pdh", 0.078);
        let (mut h, clock) = clocked_harness(TraceSource::new(trace), look);
        clock.advance_micros(tick.micros_since(last_tick(&common::trace())));
        h.run();
        let p = profile(look);
        assert_eq!(
            value_of(&h, "Summary: Storage"),
            p.quantity(perfy_model::units::Unit::Ratio, "disk.busy", 0.078)
        );
        let drive = h
            .state()
            .model
            .series_of("disk.busy")
            .next()
            .map(|s| s.entity_label.clone())
            .expect("disk.busy");
        let busiest = value_of(&h, "Summary: Storage: Drive");
        assert!(
            busiest.starts_with(&format!("Active time \u{b7} {drive}")),
            "{busiest}"
        );
        let all = value_of(&h, "Summary: Storage: All drives");
        assert!(
            all.starts_with("All drives: read ") && all.contains(", write "),
            "{all}"
        );
        assert!(!has_value(&h, "Summary: Storage: Read"));
    }
}

/// M5.316 (LUI-56): with the inventory's two 32 GiB modules, the Memory tile says what is installed and what Windows
/// cannot use, and its hover text gives the modules and the reason; in both themes.
#[test]
fn the_memory_tile_gives_the_installed_capacity() {
    let item = |k: &str, v: &str| perfy_wire::ui::InventoryItem {
        key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
        value: v.to_owned(),
    };
    for look in [DARK, LIGHT] {
        let inventory = perfy_wire::ui::InventorySnapshot {
            taken_at: last_tick(&trace()),
            items: vec![
                item("memory.count", "2"),
                item("memory.0.size", "32 GiB"),
                item("memory.1.size", "32 GiB"),
            ],
        };
        let h = source_harness(trace_source().with_inventory(inventory), look);
        let app = h.state();
        let last = |metric: &str| {
            app.model
                .series_of(metric)
                .find_map(|s| app.model.last_value(s.id))
                .expect("value")
        };
        let usable = last("mem.used") + last("mem.available");
        let q = |b: f64| {
            app.profile()
                .quantity(perfy_model::units::Unit::Byte, "mem.total", b)
        };
        let installed = 64.0 * 1_073_741_824.0;
        assert_eq!(
            value_of(&h, "Summary: Memory: Installed"),
            format!(
                "{} installed, {} reserved",
                q(installed),
                q(installed - usable)
            )
        );
        let tiles = perfy::ui::pages::now::tiles(&app.model, app.profile());
        let hover = tiles
            .iter()
            .find(|(_, t)| t.title == "Memory")
            .and_then(|(_, t)| t.hover.clone())
            .expect("hover text");
        assert!(
            hover.starts_with(&format!(
                "Installed: {} (2 \u{d7} {}).",
                q(installed),
                q(installed / 2.0)
            )),
            "{hover}"
        );
    }
}

/// UIR-08: the top bar's Workload line follows the classifier's live label (workload, dominant resource or state
/// with its reason, confidence class as "confidence high", PA-17), and reads "label stale" once no label arrived for
/// more than 3 s.
#[test]
fn the_workload_line_shows_the_live_label() {
    let limited: &[(&str, &str, f64)] = &[
        ("label.state", "sys", 2.0),
        ("label.workload", "sys", 2.0),
        ("label.confidence", "sys", 0.8),
        ("label.reason", "sys", 1.0),
        ("label.role.cpu_all", "cpu/pkg0", 1.0),
        ("label.role.gpu", "gpu", 3.0),
    ];
    let capped: &[(&str, &str, f64)] = &[
        ("label.state", "sys", 4.0),
        ("label.workload", "sys", 2.0),
        ("label.confidence", "sys", 0.6),
        ("label.reason", "sys", 4.0),
    ];
    let idle: &[(&str, &str, f64)] = &[("label.state", "sys", 1.0)];
    for look in [DARK, LIGHT] {
        for (values, expected) in [
            (
                limited,
                "Workload: Gaming   Limited by: GPU   High confidence",
            ),
            (
                capped,
                "Workload: Gaming   Capped by vsync   Medium confidence",
            ),
            (idle, "No workload   Not limited (idle)"),
        ] {
            let (trace, tick) = labelled_trace(values);
            let (mut h, clock) = clocked_harness(TraceSource::new(trace), look);
            clock.advance_micros(tick.micros_since(last_tick(&common::trace())));
            h.run();
            assert_eq!(value_of(&h, perfy::ui::app::LIMITER_LINE), expected);
            wait(&mut h, &clock, 6);
            assert_eq!(
                value_of(&h, perfy::ui::app::LIMITER_LINE),
                "label stale (6\u{a0}s)"
            );
        }
    }
}

/// Bug class BC-571: the top bar's Workload text starts at the same place whether or not the limiter dot is shown
/// (it moved right by the dot's width when a limiter appeared).
#[test]
fn the_workload_text_does_not_move_when_the_limiter_dot_appears() {
    let limited: &[(&str, &str, f64)] = &[
        ("label.state", "sys", 2.0),
        ("label.workload", "sys", 2.0),
        ("label.confidence", "sys", 0.8),
        ("label.reason", "sys", 1.0),
        ("label.role.gpu", "gpu", 3.0),
    ];
    let idle: &[(&str, &str, f64)] = &[("label.state", "sys", 1.0)];
    // Item 458 (b): the idle line starts with "No workload", without a field name.
    let left = |values: &[(&str, &str, f64)], first: &str| {
        let (trace, tick) = labelled_trace(values);
        let (mut h, clock) = clocked_harness(TraceSource::new(trace), DARK);
        clock.advance_micros(tick.micros_since(last_tick(&common::trace())));
        h.run();
        h.get_all_by_label(first)
            .next()
            .expect("top bar field")
            .rect()
            .left()
    };
    assert_eq!(left(limited, "Workload:"), left(idle, "No workload"));
}

/// Bug class BC-326 (LUI-31): the dot before the dominant limiter, in the top bar and on Now's limiter line, is in
/// the text colour, as the Timeline's limiter lane is neutral; it took a series colour by resource kind, which
/// matched no lane. In both themes.
#[test]
fn the_limiter_dots_take_the_text_colour() {
    let limited: &[(&str, &str, f64)] = &[
        ("label.state", "sys", 2.0),
        ("label.workload", "sys", 2.0),
        ("label.confidence", "sys", 0.8),
        ("label.reason", "sys", 1.0),
        ("label.role.gpu", "gpu", 3.0),
    ];
    for look in [DARK, LIGHT] {
        let (trace, tick) = labelled_trace(limited);
        let (mut h, clock) = clocked_harness(TraceSource::new(trace), look);
        clock.advance_micros(tick.micros_since(last_tick(&common::trace())));
        h.run();
        let text = h.ctx.global_style().visuals.text_color();
        let shapes = h.output().shapes.clone();
        for name in [
            perfy::ui::app::LIMITER_LINE,
            perfy::ui::app::NOW_LIMITER_LINE,
        ] {
            let label = h.get_by_label(name).rect();
            // The dot nearest before the label (the connection state has its own dot further left).
            let dot = shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Circle(d)
                        if d.radius == 4.5
                            && d.center.x < label.left()
                            && label.y_range().contains(d.center.y) =>
                    {
                        Some((d.center.x, d.fill))
                    }
                    _ => None,
                })
                .max_by(|a, b| a.0.total_cmp(&b.0))
                .unwrap_or_else(|| panic!("no dot before {name}"));
            assert_eq!(dot.1, text, "{name}");
        }
    }
}

/// Bug class BC-480 (Y-14, LA-26): "Connecting" is a normal transient state: its dot is weak in the top bar, as
/// Settings and History show it (it was in the warning colour); and the top bar and Now's limiter line follow one
/// stale-label rule, the label's age (Now marked a current label stale while connecting). In both themes.
#[test]
fn connecting_is_neutral_and_both_limiter_lines_agree() {
    use perfy::ui::model::Connection;
    let limited: &[(&str, &str, f64)] = &[
        ("label.state", "sys", 2.0),
        ("label.workload", "sys", 2.0),
        ("label.confidence", "sys", 0.8),
        ("label.reason", "sys", 1.0),
        ("label.role.gpu", "gpu", 3.0),
    ];
    for look in [DARK, LIGHT] {
        let (trace, tick) = labelled_trace(limited);
        let (mut h, clock) = clocked_harness(TraceSource::new(trace), look);
        clock.advance_micros(tick.micros_since(last_tick(&common::trace())));
        h.state_mut().model.connection = Connection::Connecting;
        h.run();
        assert_eq!(
            dot_before(&h, "Connection"),
            Some(visuals(&h).weak_text_color())
        );
        assert_eq!(
            value_of(&h, perfy::ui::app::NOW_LIMITER_LINE),
            value_of(&h, perfy::ui::app::LIMITER_LINE)
        );
    }
}

/// Bug class BC-375: the live limiter line names the limiting device as the inventory names it, in the top bar and
/// on Now alike ("GPU Test Radeon limited"); both said "GPU limited" while the Timeline named the device. In both
/// themes.
#[test]
fn the_limiter_lines_name_the_device_from_the_inventory() {
    let limited: &[(&str, &str, f64)] = &[
        ("label.state", "sys", 2.0),
        ("label.workload", "sys", 2.0),
        ("label.confidence", "sys", 0.8),
        ("label.reason", "sys", 1.0),
        ("label.role.gpu", "gpu", 3.0),
    ];
    for look in [DARK, LIGHT] {
        let (trace, tick) = labelled_trace(limited);
        let gpu = trace
            .header
            .series
            .iter()
            .find(|s| s.desc.key.metric.as_str() == "label.role.gpu")
            .expect("the role series")
            .desc
            .key
            .entity
            .as_str()
            .to_owned();
        let pci = perfy::ui::pages::now::pci_id(&gpu).expect("a PCI id");
        let item = |k: &str, v: &str| perfy_wire::ui::InventoryItem {
            key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
            value: v.to_owned(),
        };
        let inventory = perfy_wire::ui::InventorySnapshot {
            taken_at: tick,
            items: vec![
                item("gpu.0.device", &pci),
                item("gpu.0.name", "Test Radeon"),
            ],
        };
        let source = TraceSource::new(trace).with_inventory(inventory);
        let (mut h, clock) = clocked_harness(source, look);
        clock.advance_micros(tick.micros_since(last_tick(&common::trace())));
        h.run();
        let line = value_of(&h, perfy::ui::app::LIMITER_LINE);
        assert_eq!(
            line,
            "Workload: Gaming   Limited by: GPU Test Radeon   High confidence"
        );
        assert_eq!(value_of(&h, perfy::ui::app::NOW_LIMITER_LINE), line);
    }
}

/// The top bar's text nodes other than the time offset that overlap it horizontally, as "name (left-right)".
fn over_the_offset(h: &Harness<'static, App>) -> Vec<String> {
    let offset = h.get_by_label(perfy::ui::app::TIME_OFFSET).rect();
    let labels = h.query_all_by_role(egui::accesskit::Role::Label);
    let named = h.query_all_by_role(egui::accesskit::Role::Unknown);
    labels
        .chain(named)
        .map(|n| {
            let name = n.accesskit_node().label().or(n.value()).unwrap_or_default();
            (name, n.rect())
        })
        .filter(|(name, _)| name != perfy::ui::app::TIME_OFFSET && !name.is_empty())
        .filter(|(_, r)| {
            r.y_range().intersects(offset.y_range())
                && r.right() > offset.left() + 0.5
                && r.left() < offset.right()
        })
        .map(|(name, r)| format!("{name} ({}-{})", r.left(), r.right()))
        .collect()
}

/// Whether a text node named `name` is on the top bar's line.
fn in_the_top_bar(h: &Harness<'static, App>, name: &str) -> bool {
    let offset = h.get_by_label(perfy::ui::app::TIME_OFFSET).rect();
    h.query_all_by_label(name)
        .any(|n| n.rect().y_range().intersects(offset.y_range()))
}

/// Bug class BC-2850 (LV-04): in a 640 pt window the top bar's live label ran under "Times in UTC+01:00" ("Medium
/// confi" drawn over it); the offset is laid out first, and the confidence gives way when the rest does not fit,
/// with the longest "Limited by" text. The full line stays in the accessible value; at 1280 pt the confidence is
/// shown. In both themes.
#[test]
fn the_top_bar_leaves_the_time_offset_clear_at_the_narrowest_width() {
    let limited: &[(&str, &str, f64)] = &[
        ("label.state", "sys", 2.0),
        ("label.workload", "sys", 3.0),
        ("label.confidence", "sys", 0.6),
        ("label.reason", "sys", 1.0),
        ("label.role.cpu_all", "cpu/pkg0", 3.0),
    ];
    for look in [DARK, LIGHT] {
        let (trace, tick) = labelled_trace(limited);
        let (mut h, clock) = clocked_harness(TraceSource::new(trace), look);
        clock.advance_micros(tick.micros_since(last_tick(&common::trace())));
        h.run();
        let line = value_of(&h, perfy::ui::app::LIMITER_LINE);
        assert!(line.ends_with("Medium confidence"), "{line}");
        assert!(line.contains("Limited by: CPU (all cores)"), "{line}");
        assert!(in_the_top_bar(&h, "Medium confidence"), "1280 pt");
        h.set_size(egui::vec2(perfy::ui::MIN_WINDOW_SIZE[0], 900.0));
        h.run_steps(4);
        assert_eq!(over_the_offset(&h), Vec::<String>::new(), "{look:?}");
        assert_eq!(
            value_of(&h, perfy::ui::app::LIMITER_LINE),
            line,
            "the accessible value"
        );
        h.set_size(egui::vec2(1280.0, 900.0));
        h.run_steps(4);
        assert!(in_the_top_bar(&h, "Medium confidence"), "wide again");
    }
}

/// LV-04: the longest live label ("Capped by a frame limiter that keeps the CPU busy") is cut with an ellipsis
/// before the time offset at 640 pt instead of running under it; its accessible value is whole. In both themes.
#[test]
fn the_longest_live_label_is_cut_before_the_time_offset() {
    let capped: &[(&str, &str, f64)] = &[
        ("label.state", "sys", 4.0),
        ("label.workload", "sys", 2.0),
        ("label.confidence", "sys", 0.9),
        ("label.reason", "sys", 9.0),
    ];
    for look in [DARK, LIGHT] {
        let (trace, tick) = labelled_trace(capped);
        let (mut h, clock) = clocked_harness(TraceSource::new(trace), look);
        clock.advance_micros(tick.micros_since(last_tick(&common::trace())));
        h.set_size(egui::vec2(perfy::ui::MIN_WINDOW_SIZE[0], 900.0));
        h.run_steps(4);
        assert_eq!(over_the_offset(&h), Vec::<String>::new(), "{look:?}");
        assert_eq!(
            value_of(&h, perfy::ui::app::LIMITER_LINE),
            "Workload: Gaming   Capped by a frame limiter that keeps the CPU busy   High confidence"
        );
    }
}

/// The top of the page heading `title` (the side-bar entry of the same name is further left).
fn heading_top(h: &Harness<'static, App>, title: &str) -> f32 {
    h.get_all_by_label(title)
        .map(|n| n.rect())
        .max_by(|a, b| a.left().total_cmp(&b.left()))
        .expect("the page heading")
        .top()
}

/// Bug class BC-373 (PA-01): every page has its own scroll offset; the pages shared the shell's one scroll area,
/// so a page opened at the offset the previous page was left at (Settings opened at its Times row after
/// scrolling Sensors). Scrolling Sensors down leaves Settings at its top, and Sensors keeps its own offset, in
/// both themes.
#[test]
fn each_page_keeps_its_own_scroll_offset() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(fixture_source(), look);
        // A short window, in which Settings scrolls too.
        h.set_size(egui::vec2(1280.0, 400.0));
        h.state_mut().page = perfy::ui::app::Page::Settings;
        h.run_steps(4);
        let settings_top = heading_top(&h, "Settings");
        h.state_mut().page = perfy::ui::app::Page::About;
        h.run_steps(4);
        let sensors_top = heading_top(&h, "About");
        h.event(egui::Event::PointerMoved(egui::pos2(700.0, 300.0)));
        for _ in 0..10 {
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, -10.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            });
            h.run_steps(2);
        }
        h.run_steps(60);
        let scrolled = heading_top(&h, "About");
        assert!(
            scrolled < sensors_top - 100.0,
            "Sensors did not scroll: {scrolled}"
        );
        h.state_mut().page = perfy::ui::app::Page::Settings;
        h.run_steps(4);
        assert_eq!(
            heading_top(&h, "Settings"),
            settings_top,
            "Settings opened scrolled"
        );
        h.state_mut().page = perfy::ui::app::Page::About;
        h.run_steps(4);
        assert_eq!(
            heading_top(&h, "About"),
            scrolled,
            "Sensors lost its offset"
        );
    }
}

/// UIR-08: without label series in the catalogue the top bar has no Workload line (it showed a placeholder).
#[test]
fn the_workload_line_is_hidden_without_label_series() {
    for look in [DARK, LIGHT] {
        let h = trace_harness(look);
        assert!(!has_value(&h, perfy::ui::app::LIMITER_LINE));
    }
}

/// UIR-42 (UIR-D17): the top bar states the UTC offset of the shown times once, on every page, at the clock's
/// reading (it was defined in the glossary but never drawn).
#[test]
fn the_top_bar_states_the_utc_offset_on_every_page() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        let offset = profile(look).offset_label(last_tick(&trace()));
        assert!(offset.starts_with("UTC+0"), "{offset}");
        // The window opens on Now.
        for page in [
            None,
            Some("Measurements"),
            Some("Compare"),
            Some("Settings"),
        ] {
            if let Some(page) = page {
                open(&mut h, page);
            }
            assert_eq!(
                value_of(&h, perfy::ui::app::TIME_OFFSET),
                format!("Times in {offset}"),
                "{page:?}"
            );
        }
    }
}

/// LE-29 (decision U27 C): hovering "Times in UTC+01:00" says that each time uses the offset of its own
/// date (4 s of hover showed nothing, while the times of dates before the October change read in UTC+02:00); the
/// accessible description carries the same text. In both themes.
#[test]
fn the_time_offset_says_each_time_uses_its_dates_offset() {
    let hover = perfy::ui::glossary::TIMES_IN_HOVER;
    assert!(hover.contains("its own date"), "{hover}");
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        let node = h.get_by_label(perfy::ui::app::TIME_OFFSET);
        assert_eq!(
            node.accesskit_node().description().as_deref(),
            Some(hover),
            "{look:?}"
        );
        assert!(
            h.query_by_label(hover).is_none(),
            "no tooltip before the hover"
        );
        h.get_by_label(perfy::ui::app::TIME_OFFSET).hover();
        h.run_steps(60);
        assert!(h.query_by_label(hover).is_some(), "{look:?}: the tooltip");
    }
}

/// Every page is built since SESSIONS-PAGE; a page not built would say "Not available yet", naming no milestone
/// (UIR-08, BC-156).
#[test]
fn every_page_is_available() {
    assert_eq!(perfy::ui::app::NOT_AVAILABLE, "Not available yet");
    for page in perfy::ui::app::Page::ALL {
        assert!(page.is_available(), "{}", page.title());
    }
}

/// A source that refuses every connection with one error.
struct Refusing(perfy::ui::source::SourceError);

fn closed<T>() -> Result<T, perfy::ui::source::SourceError> {
    Err(perfy::ui::source::SourceError::new(
        perfy::ui::source::ErrorKind::Closed,
        "not connected",
    ))
}

impl DataSource for Refusing {
    fn describe(&self) -> String {
        "refusing".to_owned()
    }
    fn connect(&mut self) -> Result<perfy_wire::ui::HelloAck, perfy::ui::source::SourceError> {
        Err(self.0.clone())
    }
    fn disconnect(&mut self) {}
    fn status(&mut self) -> Result<perfy_wire::ui::StatusReply, perfy::ui::source::SourceError> {
        closed()
    }
    fn diagnostics(
        &mut self,
    ) -> Result<perfy_wire::ui::DiagnosticsReply, perfy::ui::source::SourceError> {
        closed()
    }
    fn catalog(
        &mut self,
        _: u64,
    ) -> Result<perfy_wire::ui::CatalogReply, perfy::ui::source::SourceError> {
        closed()
    }
    fn inventory(
        &mut self,
    ) -> Result<Option<perfy_wire::ui::InventorySnapshot>, perfy::ui::source::SourceError> {
        closed()
    }
    fn query_series(
        &mut self,
        _: &perfy_wire::ui::SeriesQuery,
    ) -> Result<perfy_wire::ui::SeriesData, perfy::ui::source::SourceError> {
        closed()
    }
    fn subscribe(
        &mut self,
        _: perfy_wire::ui::SeriesSelection,
    ) -> Result<u64, perfy::ui::source::SourceError> {
        closed()
    }
    fn next_push(
        &mut self,
        _: std::time::Duration,
    ) -> Result<Option<(u64, perfy_wire::ui::Push)>, perfy::ui::source::SourceError> {
        closed()
    }
    fn top_processes(
        &mut self,
    ) -> Result<Option<perfy::ui::source::TopProcesses>, perfy::ui::source::SourceError> {
        closed()
    }
    fn advice(
        &mut self,
        _: Option<Timestamp>,
    ) -> Result<perfy_wire::advice::AdviceReply, perfy::ui::source::SourceError> {
        closed()
    }
    fn compare(
        &mut self,
        _: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, perfy::ui::source::SourceError> {
        closed()
    }
}

/// UIR-06, bug class BC-132: each direction of a version mismatch has its own cause and remedy, and the next
/// attempt is a minute away.
#[test]
fn each_mismatch_direction_has_its_own_banner() {
    let refusal = |proto: u32, build: &str| {
        Refusing(perfy::ui::source::SourceError::new(
            perfy::ui::source::ErrorKind::ProtocolMismatch,
            &format!(
                "server error ProtocolMismatch: the server speaks protocol {proto}, build {build}"
            ),
        ))
    };
    let proto = perfy_wire::ui::PROTO_VERSION;
    for look in [DARK, LIGHT] {
        for (source, cause) in [
            (
                refusal(proto - 1, "0.0.1"),
                "The Perfy service is older than this window (service 0.0.1, window ",
            ),
            (
                refusal(proto + 1, "99.0.0"),
                "This window is older than the Perfy service (service 99.0.0, window ",
            ),
        ] {
            let (h, _) = clocked_harness(source, look);
            let shown = value_of(&h, "Cause");
            assert!(shown.starts_with(cause), "{shown}");
            assert_eq!(value_of(&h, "Next attempt"), "Next attempt in 60\u{a0}s");
        }
    }
}

/// UIR-09: the side-bar entry of Sessions & events, the last one built, takes keyboard focus and is enabled; no
/// entry says "Not available yet".
#[test]
fn the_sessions_entry_takes_focus_and_is_enabled() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        let entry = "Sessions & events";
        let node = h.get_by_role_and_label(egui::accesskit::Role::Button, entry);
        assert!(!node.accesskit_node().is_disabled(), "{entry}");
        node.focus();
        h.run();
        assert!(
            h.get_by_role_and_label(egui::accesskit::Role::Button, entry)
                .is_focused(),
            "{entry} takes focus"
        );
        assert!(h.query_by_label("Not available yet").is_none());
    }
}

/// UIR-09: the arrow keys move the focus along the side bar.
#[test]
fn the_arrow_keys_move_along_the_side_bar() {
    let mut h = trace_harness(DARK);
    let entry = |h: &Harness<'static, App>, name: &str| {
        h.get_by_role_and_label(egui::accesskit::Role::Button, name)
            .is_focused()
    };
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Now")
        .focus();
    h.run();
    h.key_press(egui::Key::ArrowDown);
    h.run();
    assert!(entry(&h, "Measurements"));
    h.key_press(egui::Key::ArrowUp);
    h.run();
    assert!(entry(&h, "Now"));
}

/// UIR-09: Ctrl+1 to Ctrl+9 select the pages by their own digits, Ctrl+, opens Settings; the hover texts name the
/// shortcuts.
#[test]
fn keyboard_shortcuts_select_pages() {
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Num2);
        h.run();
        assert!(
            has_value(&h, "Measurements range"),
            "Ctrl+2 opens Measurements"
        );
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Comma);
        h.run();
        assert!(has_value(&h, "Preferences saved"), "Ctrl+, opens Settings");
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Num8);
        h.run();
        assert!(has_value(&h, "Pipe"), "Ctrl+8 opens About");
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Num9);
        h.run();
        assert!(
            has_value(&h, "Know your PC intro"),
            "Ctrl+9 opens Know your PC"
        );
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Num1);
        h.run();
        assert!(has_value(&h, "As of"), "Ctrl+1 opens Now");
    }
    // DEC-212: the side bar ends with Settings and About, and About took the Ctrl+8 of Sensors & coverage, which it
    // replaced; no other page's key moved.
    use perfy::ui::app::Page;
    let keys: Vec<(Page, Option<String>)> = Page::ALL.iter().map(|p| (*p, p.shortcut())).collect();
    assert_eq!(
        keys,
        [
            (Page::Now, Some("Ctrl+1".to_owned())),
            (Page::History, Some("Ctrl+2".to_owned())),
            (Page::Timeline, Some("Ctrl+3".to_owned())),
            (Page::Sessions, Some("Ctrl+4".to_owned())),
            (Page::Compare, Some("Ctrl+5".to_owned())),
            (Page::Components, Some("Ctrl+6".to_owned())),
            (Page::Advice, Some("Ctrl+7".to_owned())),
            (Page::Learn, Some("Ctrl+9".to_owned())),
            (Page::Settings, Some("Ctrl+,".to_owned())),
            (Page::About, Some("Ctrl+8".to_owned())),
        ]
    );
}

/// A key press as egui-winit reports it on a layout whose top row types symbols without Shift: `key` is the logical
/// key of the character the key types, `physical` the key at that position on a US keyboard.
fn symbol_row_press(
    h: &Harness<'static, App>,
    key: egui::Key,
    physical: egui::Key,
    modifiers: egui::Modifiers,
) {
    h.event_modifiers(
        egui::Event::Key {
            key,
            physical_key: Some(physical),
            pressed: true,
            repeat: false,
            modifiers,
        },
        modifiers,
    );
}

/// BC-335 (LUI-14): on such a layout the 4 key types `'` (egui `Quote`) and the 6 key `-` (egui `Minus`, its zoom-out
/// shortcut). Ctrl+4 opens Sessions & events and Ctrl+6 Components, by the key's position, and the zoom stays at
/// 100 %; Ctrl+AltGr+4 (`{`) and the keypad's Ctrl+Left select no page; Ctrl+, (the M position) opens Settings. In
/// both themes.
#[test]
fn ctrl_digit_selects_pages_by_key_position_on_a_symbol_row_layout() {
    use egui::{Key, Modifiers};
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        symbol_row_press(&h, Key::Quote, Key::Num4, Modifiers::COMMAND);
        h.run();
        assert!(
            has_value(&h, "Sessions status"),
            "Ctrl+4 opens Sessions & events"
        );
        symbol_row_press(&h, Key::Minus, Key::Num6, Modifiers::COMMAND);
        h.run();
        h.run();
        assert!(has_value(&h, "Inventory"), "Ctrl+6 opens Components");
        assert_eq!(h.ctx.zoom_factor(), 1.0, "Ctrl+6 does not zoom out");
        symbol_row_press(
            &h,
            Key::Quote,
            Key::Num4,
            Modifiers::COMMAND | Modifiers::ALT,
        );
        h.run();
        assert!(has_value(&h, "Inventory"), "AltGr+4 types a brace, no page");
        symbol_row_press(&h, Key::Comma, Key::M, Modifiers::COMMAND);
        h.run();
        assert!(has_value(&h, "Preferences saved"), "Ctrl+, opens Settings");
        symbol_row_press(&h, Key::ArrowLeft, Key::Num4, Modifiers::COMMAND);
        h.run();
        assert!(
            has_value(&h, "Preferences saved"),
            "the keypad's Ctrl+Left is not Ctrl+4"
        );
    }
}

/// UIR-09: the window title names the problem, so the taskbar and Alt+Tab show it.
#[test]
fn the_window_title_names_the_problem() {
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut h = harness(App::new(AppConfig {
        feed: Box::new(Scripted(events.clone())),
        clock: Arc::new(ManualClock::new(last_tick(&trace()))),
        zone: zone(),
        prefs_store: None,
        prefs: Prefs::default(),
        local: Box::new(perfy::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    }));
    h.run();
    events
        .borrow_mut()
        .push(perfy::ui::source::Event::Disconnected {
            error: perfy::ui::source::SourceError::new(
                perfy::ui::source::ErrorKind::NotRunning,
                "x",
            ),
            retry_in: std::time::Duration::from_secs(1),
        });
    h.step();
    let titles: Vec<&egui::ViewportCommand> = h.output().viewport_output[&egui::ViewportId::ROOT]
        .commands
        .iter()
        .filter(|c| matches!(c, egui::ViewportCommand::Title(_)))
        .collect();
    assert_eq!(
        titles,
        [&egui::ViewportCommand::Title(
            "Perfy - service not running".to_owned()
        )]
    );
    // DEC-119: the title is sent once per change, and goes back to "Perfy" on reconnection.
    let sent = |h: &Harness<'static, App>| {
        h.output().viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .filter(|c| matches!(c, egui::ViewportCommand::Title(_)))
            .cloned()
            .collect::<Vec<_>>()
    };
    h.step();
    assert_eq!(sent(&h), [], "not sent again while unchanged");
    events
        .borrow_mut()
        .push(perfy::ui::source::Event::Connected {
            ack: perfy_wire::ui::HelloAck {
                proto_version: perfy_wire::ui::PROTO_VERSION,
                build_id: perfy_wire::ui::BuildId::new(perfy_wire::BUILD_ID).expect("valid"),
            },
            description: "scripted".to_owned(),
        });
    h.step();
    assert_eq!(sent(&h), [egui::ViewportCommand::Title("Perfy".to_owned())]);
    h.step();
    assert_eq!(sent(&h), []);
    let connected = trace_harness(DARK);
    assert_eq!(connected.state().window_title(), "Perfy");
    let (mismatch, _) = clocked_harness(
        Refusing(perfy::ui::source::SourceError::new(
            perfy::ui::source::ErrorKind::ProtocolMismatch,
            "x",
        )),
        DARK,
    );
    assert_eq!(mismatch.state().window_title(), "Perfy - version mismatch");
}

/// UIR-09: F5 reconnects at once while disconnected.
#[test]
fn f5_reconnects_while_disconnected() {
    let endpoint = Endpoint::console(&perfy_ipc::name::test_name()).expect("valid name");
    let (mut h, _clock) = clocked_harness(PipeSource::new(endpoint), DARK);
    assert_eq!(value_of(&h, "Next attempt"), "Next attempt in 1\u{a0}s");
    h.key_press(egui::Key::F5);
    h.run();
    // The second attempt failed at once: the backoff doubled.
    assert_eq!(value_of(&h, "Next attempt"), "Next attempt in 2\u{a0}s");
}

/// UIR-09: the top bar shows the state only; the pipe moves to the hover text and the accessible value.
#[test]
fn the_top_bar_shows_the_state_and_hides_the_pipe() {
    let h = trace_harness(LIGHT);
    let value = value_of(&h, "Connection");
    assert!(
        value.starts_with("Service running (recorded trace; service build "),
        "{value}"
    );
    assert!(h.query_by_label("Last sample").is_none(), "no Last sample");
}

/// A feed that delivers the events a test pushes.
struct Scripted(std::rc::Rc<std::cell::RefCell<Vec<perfy::ui::source::Event>>>);

impl perfy::ui::source::session::Feed for Scripted {
    fn send(&mut self, _: perfy::ui::source::Command) {}
    fn poll(&mut self) -> Vec<perfy::ui::source::Event> {
        std::mem::take(&mut *self.0.borrow_mut())
    }
}

/// UIR-19: the window uses weak text at the contrast floor in both themes, Auto included: the look's weak colour
/// (DEC-174), on the look's page surface.
#[test]
fn weak_text_meets_the_contrast_floor_in_both_themes() {
    for (look, theme) in [(DARK, egui::Theme::Dark), (LIGHT, egui::Theme::Light)] {
        let h = trace_harness(look);
        let visuals = h.ctx.style_of(h.ctx.theme()).visuals.clone();
        assert_eq!(
            visuals.weak_text_color(),
            perfy::ui::look::visuals(&perfy::ui::look::SLATE, theme).weak_text_color()
        );
        assert!(
            perfy::ui::contrast(visuals.weak_text_color(), visuals.panel_fill)
                >= perfy::ui::MIN_CONTRAST
        );
    }
    let auto = Look {
        theme: egui::ThemePreference::System,
        numbers: NumberStyle::Point,
    };
    let mut h = trace_harness(auto);
    for system in [egui::Theme::Light, egui::Theme::Dark] {
        h.input_mut().system_theme = Some(system);
        h.run();
        assert_eq!(
            h.ctx.style_of(h.ctx.theme()).visuals.weak_text_color(),
            perfy::ui::look::visuals(&perfy::ui::look::SLATE, system).weak_text_color()
        );
    }
}

/// DEC-119: a stopped service is plain on every page: a "Service stopped" badge beside the title, the banner with its
/// heading, and every page but Settings and About dimmed (opacity is not in the AccessKit tree: the shell's decision is
/// read). A connected window has neither badge nor banner and is not dimmed. In both themes. Every page of the side
/// bar, from `Page::ALL` (BC-3428: the list written here by hand had no Sessions & events, Components or Know your
/// PC).
#[test]
fn a_stopped_service_shows_its_badge_and_banner_on_every_page_in_both_themes() {
    use perfy::ui::app::{BANNER_HEADING, DIMMED_OPACITY, Page, SERVICE_BADGE};
    for look in [DARK, LIGHT] {
        let endpoint = Endpoint::console(&perfy_ipc::name::test_name()).expect("valid name");
        let (mut h, _) = clocked_harness(PipeSource::new(endpoint), look);
        for page in Page::ALL {
            let title = page.title();
            open(&mut h, title);
            assert_eq!(h.state().page, page);
            assert_eq!(value_of(&h, SERVICE_BADGE), "Service stopped", "{title}");
            assert_eq!(
                value_of(&h, BANNER_HEADING),
                "The Perfy service is not running",
                "{title}"
            );
            assert!(h.query_by_label("Disconnected banner").is_some(), "{title}");
            let expected = if matches!(page, Page::Settings | Page::About) {
                1.0
            } else {
                DIMMED_OPACITY
            };
            assert_eq!(h.state().page_opacity(), expected, "{title}");
        }
        let connected = trace_harness(look);
        assert!(!has_value(&connected, SERVICE_BADGE));
        assert!(!has_value(&connected, BANNER_HEADING));
        assert_eq!(connected.state().page_opacity(), 1.0);
    }
}

/// DEC-119: a service that runs but cannot be used reads "Service unreachable", with the banner heading of its
/// cause.
#[test]
fn an_unreachable_service_has_its_own_badge_and_heading_in_both_themes() {
    use perfy::ui::app::{BANNER_HEADING, SERVICE_BADGE};
    for look in [DARK, LIGHT] {
        for (error, heading) in [
            // A time-out is a busy service, not an unreachable one (BUSY-BANNER, tests/ui_busy.rs): the connection
            // that closes under the window is.
            (
                perfy::ui::source::SourceError::new(perfy::ui::source::ErrorKind::Closed, "x"),
                "Perfy cannot reach its service",
            ),
            (
                perfy::ui::source::SourceError::new(perfy::ui::source::ErrorKind::Denied, "x"),
                "Perfy is not allowed to read its service",
            ),
        ] {
            let (h, _) = clocked_harness(Refusing(error), look);
            assert_eq!(value_of(&h, SERVICE_BADGE), "Service unreachable");
            assert_eq!(value_of(&h, BANNER_HEADING), heading);
        }
    }
}

/// UIR-18: the disconnected banner spans the page, says the cause with "service", and offers "Reconnect now".
#[test]
fn the_disconnected_banner_spans_the_page() {
    for look in [DARK, LIGHT] {
        let endpoint = Endpoint::console(&perfy_ipc::name::test_name()).expect("valid name");
        let (h, _) = clocked_harness(PipeSource::new(endpoint), look);
        assert!(value_of(&h, "Cause").contains("service"));
        assert!(h.query_by_label("Reconnect now").is_some());
        // The banner spans the page, not a corner box.
        let banner = h.get_by_label("Disconnected banner").rect();
        assert!(banner.width() > 0.9 * (SIZE[0] - 200.0), "{banner:?}");
    }
}

/// UIR-17, UIR-18: a Start is not repeated while it is pending; the note goes once the collector lists the agent,
/// and the button returns after 30 s without it.
#[test]
fn an_agent_start_waits_for_the_collector_to_list_the_agent() {
    let local = perfy::ui::local::FixedLocal::default();
    let starts = local.starts();
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let clock = Arc::new(ManualClock::new(last_tick(&trace())));
    let mut h = harness(App::new(AppConfig {
        feed: Box::new(Scripted(events.clone())),
        clock: clock.clone(),
        zone: zone(),
        prefs_store: None,
        prefs: Prefs::default(),
        local: Box::new(local),
        endpoint: None,
        reconnector: None,
    }));
    let mut status = {
        let mut source = trace_source();
        source.connect().expect("connects");
        source.status().expect("a status")
    };
    let mut push_status = |h: &mut Harness<'static, App>, no_agent: bool| {
        status.no_agent_in_session = no_agent;
        events
            .borrow_mut()
            .push(perfy::ui::source::Event::Status(status.clone()));
        h.run();
    };
    push_status(&mut h, true);
    h.state_mut().start_agent();
    h.state_mut().start_agent();
    h.run();
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(h.state().pending_agent_start(), Some(4321));
    assert!(!h.state().can_start_agent());
    push_status(&mut h, true);
    assert!(!h.state().can_start_agent(), "still waiting");
    push_status(&mut h, false);
    assert!(h.state().can_start_agent());
    assert_eq!(h.state().agent_note(), None);
    // A start the collector never lists frees the button after the wait.
    push_status(&mut h, true);
    h.state_mut().start_agent();
    wait(&mut h, &clock, 31);
    assert!(h.state().can_start_agent());
    let note = h.state().agent_note().expect("a note");
    assert!(
        note.contains("is not listed by the service after 30\u{a0}s"),
        "{note}"
    );
}

/// Pushes a status saying whether no agent runs in the session, and runs a frame.
type PushStatus = Box<dyn FnMut(&mut Harness<'static, App>, bool)>;
/// The started agent's exit code, which a test sets (`None`: it runs).
type ExitCode = Arc<std::sync::Mutex<Option<u32>>>;

/// A window on a scripted service that lists no agent, after a click on Start: the harness, its clock, the started
/// agent's exit code and the status pusher.
fn started_agent() -> (
    Harness<'static, App>,
    Arc<ManualClock>,
    ExitCode,
    PushStatus,
) {
    let local = perfy::ui::local::FixedLocal::default();
    let exit = local.agent_exit_code();
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let clock = Arc::new(ManualClock::new(last_tick(&trace())));
    let mut h = harness(App::new(AppConfig {
        feed: Box::new(Scripted(events.clone())),
        clock: clock.clone(),
        zone: zone(),
        prefs_store: None,
        prefs: Prefs::default(),
        local: Box::new(local),
        endpoint: None,
        reconnector: None,
    }));
    let mut status = {
        let mut source = trace_source();
        source.connect().expect("connects");
        source.status().expect("a status")
    };
    let mut push: PushStatus = Box::new(move |h, no_agent| {
        status.no_agent_in_session = no_agent;
        events
            .borrow_mut()
            .push(perfy::ui::source::Event::Status(status.clone()));
        h.run();
    });
    push(&mut h, true);
    h.state_mut().start_agent();
    h.run();
    (h, clock, exit, push)
}

/// Review L3 of item 207: a `--replace` start that ends with ALREADY_RUNNING left another agent, which may be
/// starting (younger than 30 s); the window says so and waits for the service to list it: listed, the note goes;
/// not listed after 30 s, the note says the agent could not start, with what to do.
#[test]
fn an_agent_left_starting_is_waited_for() {
    let (mut h, clock, exit, mut push) = started_agent();
    *exit.lock().unwrap() = Some(4);
    wait(&mut h, &clock, 1);
    assert!(!h.state().can_start_agent(), "still waiting");
    assert_eq!(h.state().agent_note(), Some(perfy::ui::app::AGENT_STARTING));
    push(&mut h, false);
    assert!(h.state().can_start_agent());
    assert_eq!(h.state().agent_note(), None, "listed: the note goes");

    let (mut h, clock, exit, _push) = started_agent();
    *exit.lock().unwrap() = Some(4);
    wait(&mut h, &clock, 1);
    assert_eq!(h.state().agent_note(), Some(perfy::ui::app::AGENT_STARTING));
    wait(&mut h, &clock, 30);
    assert!(h.state().can_start_agent());
    assert_eq!(
        h.state().agent_note(),
        Some(
            "The agent could not start: another Perfy agent runs in this session, the service does not list it, \
             and it did not close. End perfy-agent.exe in Task Manager (Details), or sign out and in again."
        )
    );
}

/// AGENT-UPGRADE (item 207, R13-F01): a started agent that ends before the service lists it frees the button at
/// once, and the note says how it ended instead of "not listed" after 30 s: a refusal, or the code (a Windows
/// status in hexadecimal). ALREADY_RUNNING: `an_agent_left_starting_is_waited_for`. Item 292 follow-up review I-8:
/// the refusal is the agent's `REFUSED` (5), and 3, the C runtime's `abort`, is a code like any other.
#[test]
fn an_agent_that_ends_at_start_says_why() {
    for (code, says) in [
        (
            perfy::ui::local::AGENT_EXIT_REFUSED,
            "The agent started as process 4321 refused to run: it runs only for the account that installed Perfy, \
             and never as administrator. Open Perfy from the Start menu, signed in with that account; the row \
             Perfy agent of About, Sources says its state",
        ),
        (
            3,
            "The agent started as process 4321 ended with code 3 before the service listed it; the row Perfy \
             agent of About, Sources says its state",
        ),
        (
            1,
            "The agent started as process 4321 ended with code 1 before the service listed it; the row Perfy \
             agent of About, Sources says its state",
        ),
        (
            0xC000_0005,
            "The agent started as process 4321 ended with code 0xC0000005 before the service listed it; the row \
             Perfy agent of About, Sources says its state",
        ),
    ] {
        let (mut h, clock, exit, _push) = started_agent();
        assert!(!h.state().can_start_agent(), "running: still waiting");
        assert!(
            h.state()
                .agent_note()
                .is_some_and(|n| n.starts_with("Started perfy-agent.exe --supervise --replace")),
            "{:?}",
            h.state().agent_note()
        );
        *exit.lock().unwrap() = Some(code);
        wait(&mut h, &clock, 1);
        assert!(
            h.state().can_start_agent(),
            "code {code}: the button is back"
        );
        assert_eq!(h.state().agent_note(), Some(says), "code {code}");
        // The note stays: the wait no longer ends in "not listed".
        wait(&mut h, &clock, 31);
        assert_eq!(h.state().agent_note(), Some(says), "code {code}");
    }
}

/// The `### BC-nn` headings of `text` whose ID appears more than once, in file order.
fn duplicate_bug_class_ids(text: &str) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut twice = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("### BC-") else {
            continue;
        };
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            continue; // the template's "BC-nn"
        }
        if !seen.insert(digits.clone()) {
            twice.push(format!("BC-{digits}"));
        }
    }
    twice
}

/// M5.100: two parallel tracks each recorded a class under BC-130 and BC-131, so "Bug class: BC-130" named two
/// classes. Every ID heading of docs/dev/bug-classes.md is used once (a merged class keeps a pointer heading).
#[test]
fn bug_class_ids_are_unique() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/dev/bug-classes.md");
    let text = std::fs::read_to_string(path).expect("docs/dev/bug-classes.md");
    assert!(
        text.contains("### BC-01 "),
        "bug-classes.md has no catalogue"
    );
    assert_eq!(duplicate_bug_class_ids(&text), Vec::<String>::new());
}

/// The text of each `- **Search**:` field of `text` (its first line and the indented lines that continue it, joined
/// with a space), with the ID of its entry.
fn bug_class_search_fields(text: &str) -> Vec<(String, String)> {
    let mut fields: Vec<(String, String)> = Vec::new();
    let mut id = String::new();
    let mut open = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("### BC-") {
            id = format!(
                "BC-{}",
                rest.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
            );
            open = false;
        } else if let Some(rest) = line.strip_prefix("- **Search**:") {
            fields.push((id.clone(), rest.trim().to_owned()));
            open = true;
        } else if open && line.starts_with("  ") && !line.trim().is_empty() {
            if let Some((_, field)) = fields.last_mut() {
                field.push(' ');
                field.push_str(line.trim());
            }
        } else {
            open = false;
        }
    }
    fields
}

/// The globs that `field` passes to `rg` with `--glob`, `--iglob` or `-g`, as byte ranges of `field`, in every
/// spelling `rg` reads: a space (a line break of the field is joined as one), `=` or nothing between the flag and
/// the glob, the glob quoted or not.
fn rg_glob_spans(field: &str) -> Vec<std::ops::Range<usize>> {
    let mut spans = Vec::new();
    for flag in ["--iglob", "--glob", "-g"] {
        for (at, _) in field.match_indices(flag) {
            let starts_a_word = field[..at]
                .chars()
                .next_back()
                .is_none_or(|c| c.is_whitespace() || matches!(c, '`' | '(' | ','));
            let after = at + flag.len();
            let ends_the_flag = field[after..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'));
            if !starts_a_word || !ends_the_flag {
                continue;
            }
            let rest = &field[after..];
            let rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
            let start = field.len() - rest.len();
            let span = match rest.chars().next() {
                Some(quote @ ('\'' | '"')) => {
                    let len = rest[1..].find(quote).unwrap_or(rest.len() - 1);
                    start + 1..start + 1 + len
                }
                _ => {
                    let len = rest
                        .find(|c: char| c.is_whitespace() || matches!(c, '`' | ',' | ')'))
                        .unwrap_or(rest.len());
                    start..start + len
                }
            };
            spans.push(span);
        }
    }
    spans.sort_by_key(|span| span.start);
    spans
}

/// Whether `field` passes `rg` a glob that keeps files by a name with "test" in it (`--glob '*tests*.rs'`,
/// `-g "*test*"`, `--iglob=*Test*`): a glob that starts with `!` leaves files out, and one without "test" is no
/// scope for test code.
fn field_keeps_files_by_a_test_name(field: &str) -> bool {
    rg_glob_spans(field).into_iter().any(|span| {
        let glob = field[span].to_ascii_lowercase();
        !glob.starts_with('!') && glob.contains("test")
    })
}

/// `field` without the globs it passes to `rg`, so that a glob such as `'!**/tests/**'` does not read as a scope.
fn outside_rg_globs(field: &str) -> String {
    let mut outside = String::new();
    let mut from = 0;
    for span in rg_glob_spans(field) {
        if span.start >= from {
            outside.push_str(&field[from..span.start]);
            from = span.end;
        }
    }
    outside.push_str(&field[from..]);
    outside
}

/// The classes whose `Search` field keeps test code by a file-name glob (BC-3444) without covering both scopes such
/// a glob misses: it matches no file under a `tests/` folder (checked on 2026-12-21 for `*tests*.rs`, `*tests*` and
/// `*test*`: none of the 404 files) and no `#[cfg(test)]` module of a file whose name lacks "test", so a rerun of
/// the search misses those instances. A field passes when, outside its globs, it names both the `tests/` folders
/// and the `#[cfg(test)]` modules; one of the two leaves the other scope out.
fn classes_searching_tests_by_file_name(text: &str) -> Vec<String> {
    bug_class_search_fields(text)
        .into_iter()
        .filter(|(_, field)| {
            let outside = outside_rg_globs(field);
            field_keeps_files_by_a_test_name(field)
                && !(outside.contains("tests/") && outside.contains("cfg(test)"))
        })
        .map(|(id, _)| id)
        .collect()
}

/// The classes whose `Search` line still keeps test code with `--glob "*test*"` when the check below was written
/// (2026-12-23): found by it, not widened yet. BC-3064 also names `crates/*/tests/`, but no `#[cfg(test)]` module.
/// A class leaves this list when its line runs over all of `crates`, kept to test code (the test fails while a
/// widened class stays listed); a new line never joins it.
const SEARCHES_STILL_BY_FILE_NAME: [&str; 6] = [
    "BC-2503", "BC-2504", "BC-2510", "BC-3064", "BC-3413", "BC-3463",
];

/// One crafted class for each spelling of a test-name glob that `rg` reads and for each scope a field can name, so
/// that a break of any one of them in the check changes the list.
const CRAFTED_SEARCH_LINES: &str = "### BC-1 Quoted after a space\n\n- **Search**: `rg -n \"x\" crates --glob \
     '*tests*.rs'`.\n\n### BC-2 Short flag\n\n- **Search**: `rg -n \"x\" crates -g \
     \"*test*\"`.\n\n### BC-3 Glob on a continuation line\n\n- **Search**: `rg -n \"y\" crates --glob\n  \
     '*tests*'`.\n- **Prevention**: z.\n\n### BC-4 Equals sign\n\n- **Search**: `rg -n \"x\" crates \
     --glob='*tests*.rs'`.\n\n### BC-5 Short flag joined\n\n- **Search**: `rg -n \"x\" crates -g'*test*'`.\n\n### \
     BC-6 Case-insensitive flag\n\n- **Search**: `rg -n \"x\" crates --iglob '*Tests*'`.\n\n### BC-7 Unquoted\n\n- \
     **Search**: `rg -n \"x\" crates --glob *tests*.rs`.\n\n### BC-8 Tests folders left out\n\n- **Search**: `rg -n \
     \"x\" crates --glob '*tests*.rs' --glob '!**/tests/**'`, the `#[cfg(test)]` modules.\n\n### BC-9 Tests folders \
     only\n\n- **Search**: `rg -n \"x\" crates --glob \"*test*\"`, `crates/*/tests/`.\n\n### BC-20 Negated\n\n- \
     **Search**: `rg -n \"x\" crates --glob '!*tests*'`, `-g '*.rs'`.\n\n### BC-21 Both scopes\n\n- **Search**: `rg \
     -n \"x\" crates --glob '*tests*.rs'`, the `tests/` folders and the `#[cfg(test)]` modules.\n\n### BC-22 No \
     glob\n\n- **Search**: `rg -n \"x\" crates`, kept to test code.\n- **Seen in**: `-g '*tests*'`.\n\n### BC-23 \
     Flag-like word\n\n- **Search**: `rg -n \"x\" crates`, then Perfy-gate -gtest.\n\n### BC-24 Negated after an \
     equals sign\n\n- **Search**: `rg -n \"x\" crates --glob='!*tests*'`.\n";

/// BC-3444: BC-3334's search kept test code with `--glob '*tests*.rs'` and missed 15 files with store writers, and
/// seven other classes' searches had the same scope. A `Search` line that keeps test code by a file-name glob is
/// refused unless it also names the `tests/` folders and the `#[cfg(test)]` modules: it runs over all of `crates`
/// and keeps the hits in test code.
#[test]
fn no_search_line_keeps_test_code_by_a_file_name_glob_alone() {
    assert_eq!(
        classes_searching_tests_by_file_name(CRAFTED_SEARCH_LINES),
        [
            "BC-1", "BC-2", "BC-3", "BC-4", "BC-5", "BC-6", "BC-7", "BC-8", "BC-9"
        ],
        "the check itself"
    );
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/dev/bug-classes.md");
    let text = std::fs::read_to_string(path).expect("docs/dev/bug-classes.md");
    let flagged = classes_searching_tests_by_file_name(&text);
    let new: Vec<&String> = flagged
        .iter()
        .filter(|id| !SEARCHES_STILL_BY_FILE_NAME.contains(&id.as_str()))
        .collect();
    assert_eq!(new, Vec::<&String>::new(), "lines to widen");
    let widened: Vec<&str> = SEARCHES_STILL_BY_FILE_NAME
        .into_iter()
        .filter(|id| !flagged.iter().any(|f| f == id))
        .collect();
    assert_eq!(
        widened,
        Vec::<&str>::new(),
        "widened lines to take out of SEARCHES_STILL_BY_FILE_NAME"
    );
}

/// The `### BC-nn` headings that `text` holds inside a line rather than at its start, outside a code span, in file
/// order (a code span may run over a line break, not over a blank line).
fn bug_class_headings_inside_a_line(text: &str) -> Vec<String> {
    let mut inside = Vec::new();
    let mut in_code = false;
    for line in text.lines() {
        if line.trim().is_empty() {
            in_code = false;
            continue;
        }
        let mut from = 0;
        for (at, _) in line.match_indices("### BC-") {
            in_code ^= line[from..at].matches('`').count() % 2 == 1;
            from = at;
            let digits: String = line[at + "### BC-".len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if at > 0 && !in_code && !digits.is_empty() {
                inside.push(format!("BC-{digits}"));
            }
        }
        in_code ^= line[from..].matches('`').count() % 2 == 1;
    }
    inside
}

/// Item 528's record joined three new entries, BC-3453 to BC-3455, into the lines of BC-977's last instance, where
/// neither `bug_class_ids_are_unique` nor `every_bug_class_named_has_its_heading` saw them (they read headings at the
/// start of a line). A heading inside a line, outside a code span, is an entry copied into another one (BC-2989).
#[test]
fn no_bug_class_heading_is_inside_a_line() {
    assert_eq!(
        bug_class_headings_inside_a_line(
            "### BC-7 A class\n\n- **Instances**: one.  ### BC-8 Copied ; **Class**: x\n- the line `### BC-9 A` \
             and `a span\n  that runs on ### BC-10 here`; ### BC-nn.\n\n### BC-11 Next\n"
        ),
        ["BC-8"],
        "the check itself"
    );
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/dev/bug-classes.md");
    let text = std::fs::read_to_string(path).expect("docs/dev/bug-classes.md");
    assert_eq!(
        bug_class_headings_inside_a_line(&text),
        Vec::<String>::new()
    );
}

/// The lines of the catalogue (section 3 of `text`) that start a bullet at the margin other than a field (`- **Class**:`
/// and the others), each cut to 60 characters: an instance written there ends its entry's Instances list.
fn catalogue_bullets_outside_their_field(text: &str) -> Vec<String> {
    text.lines()
        .skip_while(|line| *line != "## 3. Catalogue")
        .filter(|line| line.starts_with("- ") && !line.starts_with("- **"))
        .map(|line| line.chars().take(60).collect())
        .collect()
}

/// 2026-12-22: twenty instances sat at the margin of the catalogue, outside their entry's Instances list (two entries
/// had none), so an instance of BC-975 appended later landed under one of them (BC-2989). Every bullet at the margin
/// of the catalogue is a field; an instance is indented under `- **Instances**:`.
#[test]
fn every_catalogue_bullet_at_the_margin_is_a_field() {
    assert_eq!(
        catalogue_bullets_outside_their_field(
            "## 2. Template\n\n- an example\n\n## 3. Catalogue\n\n### BC-7 A\n\n- **Instances**:\n  - one.\n- two.\n"
        ),
        ["- two."],
        "the check itself"
    );
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/dev/bug-classes.md");
    let text = std::fs::read_to_string(path).expect("docs/dev/bug-classes.md");
    assert_eq!(
        catalogue_bullets_outside_their_field(&text),
        Vec::<String>::new()
    );
}

/// Item 292 security review F4: an edit of one class deleted the heading of the next one, BC-2912, so its body read
/// as part of BC-2909 and three references named a heading that no longer existed. Every ID the catalogue names has
/// its `### BC-nn` heading, except the former numbers a class's "Numbering" line records (a number another track
/// holds, or one never used).
#[test]
fn every_bug_class_named_has_its_heading() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/dev/bug-classes.md");
    let text = std::fs::read_to_string(path).expect("docs/dev/bug-classes.md");
    assert_eq!(
        bug_class_ids_without_heading(
            "### BC-7 A class\n\n- **Numbering**: recorded as BC-6,\n  then BC-5.\n- As BC-7 and BC-70 (BC-8); \
             ABC-9.\n"
        ),
        ["BC-70", "BC-8"],
        "the check itself"
    );
    assert_eq!(bug_class_ids_without_heading(&text), Vec::<String>::new());
}

/// The `BC-nn` IDs that `text` names without a `### BC-nn` heading, in the order of their first mention: not those of
/// a "Numbering" bullet (its first line and the lines that continue it), nor an ID inside a longer word (`ABC-9`).
fn bug_class_ids_without_heading(text: &str) -> Vec<String> {
    let id = |rest: &str| -> String { rest.chars().take_while(char::is_ascii_digit).collect() };
    let headings: std::collections::BTreeSet<String> = text
        .lines()
        .filter_map(|line| line.strip_prefix("### BC-"))
        .map(id)
        .filter(|digits| !digits.is_empty())
        .collect();
    let mut missing: Vec<String> = Vec::new();
    let mut numbering = false;
    for line in text.lines() {
        if line.starts_with("- **Numbering**") {
            numbering = true;
        } else if !line.starts_with("  ") {
            numbering = false;
        }
        if numbering {
            continue;
        }
        for (at, _) in line.match_indices("BC-") {
            let inside_a_word = line[..at]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
            let digits = id(&line[at + 3..]);
            let named = format!("BC-{digits}");
            if !inside_a_word
                && !digits.is_empty()
                && !headings.contains(&digits)
                && !missing.contains(&named)
            {
                missing.push(named);
            }
        }
    }
    missing
}

/// The gallery's synthetic machine, for the inventory check below.
#[allow(dead_code)]
#[path = "../examples/gallery/machine.rs"]
mod gallery_machine;

/// The inventory keys the collector writes (`perfy_collect::inventory`, docs/design/sensors.md "Inventory"), with
/// `#` for an instance number.
const COLLECTOR_KEYS: &[&str] = &[
    "bios.vendor",
    "bios.version",
    "bios.date",
    "board.manufacturer",
    "board.product",
    "cpu.name",
    "cpu.microcode",
    // The CPU and core-group facts (cpu-support.md section 5.2); `pkg#` and `ccd#` stand for `pkgP` and `ccdC`.
    "cpu.vendor",
    "cpu.family",
    "cpu.model",
    "cpu.stepping",
    "cpu.hybrid",
    "cpu.smt",
    "cpu.pkg#.ccd#.kind",
    "cpu.pkg#.ccd#.cores",
    "cpu.pkg#.ccd#.lps",
    "cpu.pkg#.ccd#.efficiency_class",
    "cpu.pkg#.ccd#.l2_bytes",
    "cpu.pkg#.ccd#.l3_bytes",
    "memory.slots",
    "memory.count",
    "memory.slot.#.locator",
    "memory.slot.#.bank",
    "memory.slot.#.populated",
    "memory.#.locator",
    "memory.#.bank",
    "memory.#.type",
    "memory.#.size",
    "memory.#.speed",
    "memory.#.configured_speed",
    "memory.#.configured_voltage",
    "memory.#.manufacturer",
    "memory.#.part_number",
    "display.count",
    "display.#.monitor",
    "display.#.edid",
    "display.#.name",
    "display.#.mode",
    "display.#.refresh_rates",
    "display.#.vertical_range",
    "display.#.vrr",
    "gpu.count",
    "gpu.#.name",
    "gpu.#.device",
    "gpu.#.vram",
    "gpu.#.bar_max",
    "gpu.#.resizable_bar",
    "gpu.#.kind",
    "gpu.#.dedicated_bytes",
    "gpu.#.hags",
    "disk.count",
    "disk.#.model",
    "disk.#.class",
    "net.count",
    "net.#.entity",
    "net.#.alias",
    "power.plan",
    "power.plan_guid",
    "vbs.state",
    "hvci.state",
];

/// A key with its instance numbers as `#` (also in `pkgP` and `ccdC`, which become `pkg#` and `ccd#`).
fn key_shape(key: &str) -> String {
    let numbered = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    key.split('.')
        .map(|p| {
            if numbered(p) {
                "#".to_owned()
            } else if p.strip_prefix("pkg").is_some_and(numbered) {
                "pkg#".to_owned()
            } else if p.strip_prefix("ccd").is_some_and(numbered) {
                "ccd#".to_owned()
            } else {
                p.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// BC-139: the gallery's inventory used keys the collector never writes (`cpu.0.*`, `memory.N.capacity`, `os.*`,
/// `gpu.N.driver`) and numbered its GPUs from 1. Every key is now one the collector writes, each count matches its
/// instances, the GPUs are numbered in the order of their entity keys, and each network interface names the entity
/// of its series.
#[test]
fn the_gallery_inventory_uses_the_collectors_keys() {
    let inventory = gallery_machine::inventory();
    let items: std::collections::BTreeMap<String, String> = inventory
        .items
        .iter()
        .map(|i| (i.key.as_str().to_owned(), i.value.clone()))
        .collect();
    let unknown: Vec<&String> = items
        .keys()
        .filter(|k| !COLLECTOR_KEYS.contains(&key_shape(k).as_str()))
        .collect();
    assert_eq!(
        unknown,
        Vec::<&String>::new(),
        "keys the collector never writes"
    );
    let instances = |prefix: &str| -> std::collections::BTreeSet<u32> {
        items
            .keys()
            .filter_map(|k| k.strip_prefix(prefix)?.split('.').next()?.parse().ok())
            .collect()
    };
    for (count, prefix) in [
        ("memory.slots", "memory.slot."),
        ("memory.count", "memory."),
        ("display.count", "display."),
        ("gpu.count", "gpu."),
        ("disk.count", "disk."),
        ("net.count", "net."),
    ] {
        let n: u32 = items[count].parse().expect("a count");
        assert_eq!(instances(prefix), (0..n).collect(), "{count}");
    }
    let trace = gallery_machine::live_hour();
    let entities = |family: &str| -> Vec<String> {
        let mut list: Vec<String> = trace
            .header
            .series
            .iter()
            .map(|s| s.desc.key.entity.as_str().to_owned())
            .filter(|e| e.starts_with(family))
            .collect();
        list.sort();
        list.dedup();
        list
    };
    let gpus = entities("gpu/");
    assert_eq!(gpus.len(), 2);
    for (i, gpu) in gpus.iter().enumerate() {
        let device = &items[&format!("gpu.{i}.device")];
        let dev = device.split(':').nth(1).expect("ven:dev");
        assert!(gpu.contains(&format!("DEV_{dev}")), "gpu.{i} is {gpu}");
    }
    let nets: Vec<String> = (0..2)
        .map(|i| items[&format!("net.{i}.entity")].clone())
        .collect();
    for net in &nets {
        assert!(entities("net/").contains(net), "{net} has no series");
    }
}

/// UIR-36: History's presets are one option row, an AccessKit radio group whose checked option is the range shown;
/// Right on the focused row chooses the next preset.
#[test]
fn the_history_presets_are_one_option_row_in_both_themes() {
    use egui::accesskit::{Role, Toggled};
    for look in [DARK, LIGHT] {
        let mut h = trace_harness(look);
        open(&mut h, "Measurements");
        let checked = |h: &Harness<'static, App>| -> Vec<String> {
            h.get_by_role_and_label(Role::RadioGroup, "Range:")
                .get_all_by_role(Role::RadioButton)
                .filter(|b| b.accesskit_node().toggled() == Some(Toggled::True))
                .filter_map(|b| b.accesskit_node().label())
                .collect()
        };
        let group = h.get_by_role_and_label(Role::RadioGroup, "Range:");
        assert_eq!(group.get_all_by_role(Role::RadioButton).count(), 7);
        assert_eq!(checked(&h), ["15 min"]);
        group.focus();
        h.run();
        h.key_press(egui::Key::ArrowRight);
        h.run();
        assert_eq!(checked(&h), ["1 h"]);
    }
}

/// M5.310 (LUI-47, UIR-36): Settings has the Text size row; choosing 130 % scales the window and is saved.
/// Ctrl+Minus, Ctrl+Plus and Ctrl+0 step the same saved size instead of egui's unsaved zoom, which stays at the
/// chosen size. In both themes.
#[test]
fn text_size_is_chosen_in_settings_and_with_ctrl_plus_and_minus() {
    use egui::accesskit::Role;
    use egui::{Key, Modifiers};
    use perfy::ui::prefs::TextSize;
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("text-size-row");
        let path = dir.0.join("Perfy").join("ui.toml");
        let feed = Box::new(InlineFeed::new(trace_source()));
        let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
        h.run();
        open(&mut h, "Settings");
        h.get_by_role_and_label(Role::RadioButton, "130\u{a0}%")
            .click();
        h.run();
        h.run();
        assert_eq!(h.state().text_size(), TextSize::Larger);
        assert!((h.ctx.pixels_per_point() - 1.3).abs() < 1e-6);
        let saved = || std::fs::read_to_string(&path).expect("preferences written");
        assert!(saved().contains("text_size = 130\n"), "{}", saved());
        let press = |h: &mut Harness<'static, App>, key| {
            h.key_press_modifiers(Modifiers::COMMAND, key);
            h.run();
            h.run();
        };
        press(&mut h, Key::Minus);
        assert_eq!(h.state().text_size(), TextSize::Large, "Ctrl+Minus");
        assert!(
            (h.ctx.zoom_factor() - 1.15).abs() < 1e-6,
            "no egui zoom step"
        );
        assert!(saved().contains("text_size = 115\n"), "{}", saved());
        press(&mut h, Key::Num0);
        assert_eq!(h.state().text_size(), TextSize::Normal, "Ctrl+0");
        press(&mut h, Key::Plus);
        assert_eq!(h.state().text_size(), TextSize::Large, "Ctrl+Plus");
        assert!((h.ctx.zoom_factor() - 1.15).abs() < 1e-6);
    }
}

/// UIR-36: a text size of 130 % scales the window (pixels per point = system scale × 1.3), is written to ui.toml
/// and applies again in the next session; in both themes.
#[test]
fn text_size_130_sets_the_scale_and_persists() {
    use perfy::ui::prefs::TextSize;
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("text-size");
        let path = dir.0.join("Perfy").join("ui.toml");
        let new = || {
            let feed = Box::new(InlineFeed::new(trace_source()));
            let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
            h.run();
            h
        };
        let mut h = new();
        assert_eq!(h.ctx.pixels_per_point(), 1.0);
        h.state_mut().set_text_size(TextSize::Larger);
        h.run();
        assert!(
            (h.ctx.pixels_per_point() - 1.3).abs() < 1e-6,
            "{}",
            h.ctx.pixels_per_point()
        );
        let text = std::fs::read_to_string(&path).expect("preferences written");
        assert!(text.contains("[view]\ntext_size = 130\n"), "{text}");
        let h2 = new();
        assert_eq!(h2.state().text_size(), TextSize::Larger);
        assert!((h2.ctx.pixels_per_point() - 1.3).abs() < 1e-6);
    }
}

/// UIR-37, WINDOW-PLACE: the page shown and the window's place are written when the window closes
/// (`App::save_view`, called by eframe's `on_exit`): the outer position in pixels, the inner size in points at a
/// zoom of 1, and whether the window is maximized (a maximized window stores the place it had before). The next
/// window opens on that page.
#[test]
fn the_page_and_the_window_place_persist_per_user() {
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("view");
        let path = dir.0.join("Perfy").join("ui.toml");
        let new = || {
            let feed = Box::new(InlineFeed::new(trace_source()));
            let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
            h.run();
            h
        };
        let mut h = new();
        open(&mut h, "Measurements");
        // A monitor at 150 %: 1.5 pixels per point; the inner size is in points, so 1000 x 700 points at any scale.
        let set =
            |h: &mut Harness<'static, App>, outer: egui::Rect, inner: egui::Rect, maximized| {
                let viewport = h
                    .input_mut()
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default();
                viewport.native_pixels_per_point = Some(1.5);
                viewport.outer_rect = Some(outer);
                viewport.inner_rect = Some(inner);
                viewport.maximized = Some(maximized);
                h.run();
            };
        let rect = |x, y, w, h| egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
        set(
            &mut h,
            rect(100.0, 80.0, 1016.0, 739.0),
            rect(108.0, 111.0, 1000.0, 700.0),
            false,
        );
        h.state_mut().save_view();
        let text = std::fs::read_to_string(&path).expect("preferences written");
        assert!(
            text.contains("page = \"history\"")
                && text.contains(
                    "[window]\nleft = 150.0\ntop = 120.0\nwidth = 1000.0\nheight = 700.0\nmaximized = false\n"
                ),
            "{text}"
        );
        // Maximized: the place before is kept and the flag is stored.
        set(
            &mut h,
            rect(-5.0, -5.0, 1700.0, 900.0),
            rect(0.0, 30.0, 1690.0, 860.0),
            true,
        );
        h.state_mut().save_view();
        let text = std::fs::read_to_string(&path).expect("preferences written");
        assert!(
            text.contains(
                "[window]\nleft = 150.0\ntop = 120.0\nwidth = 1000.0\nheight = 700.0\nmaximized = true\n"
            ),
            "{text}"
        );
        let h2 = new();
        assert_eq!(h2.state().page, perfy::ui::app::Page::History);
        let stored = PrefsStore::at(&path)
            .load()
            .1
            .window
            .expect("a stored place");
        assert_eq!(
            (
                stored.x,
                stored.y,
                stored.width,
                stored.height,
                stored.maximized
            ),
            (150.0, 120.0, 1000.0, 700.0, true)
        );
    }
}

/// BC-325 (LUI-15): closing the window while the catalogue names none of the charts' series (it is gone with the
/// connection) keeps the stored charts, and closing it with every chart removed stores no list, so the next
/// session opens the defaults; in both themes.
#[test]
fn charts_are_stored_only_when_the_catalogue_names_them() {
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("history-gone");
        let path = dir.0.join("Perfy").join("ui.toml");
        let new = || {
            let feed = Box::new(InlineFeed::new(trace_source()));
            let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
            h.run();
            h
        };
        let count =
            |h: &Harness<'static, App>| h.query_all_by_label_contains("Remove chart").count();
        let mut h = new();
        // The next sessions open on History, the page stored at close.
        open(&mut h, "Measurements");
        let defaults = count(&h);
        h.get_by_label("Remove chart 1").click();
        h.run();
        h.state_mut().save_view();
        let text = || std::fs::read_to_string(&path).expect("preferences written");
        // Charts below the window have no node: the stored line gives their number.
        let stored = text()
            .lines()
            .find(|l| l.starts_with("charts = "))
            .map(|l| format!("{l}\n"))
            .expect("charts stored");
        assert_ne!(stored, "charts = 0\n");
        let mut h = new();
        h.state_mut().model = perfy::ui::model::Model::default();
        h.state_mut().save_view();
        assert!(text().contains(&stored), "catalogue gone: {}", text());
        let mut h = new();
        while h.query_by_label("Remove chart 1").is_some() {
            h.get_by_label("Remove chart 1").click();
            h.run();
        }
        // Item 298: the lanes item too.
        h.get_by_label("Remove lanes").click();
        h.run();
        h.state_mut().save_view();
        assert!(!text().contains("charts ="), "{}", text());
        let h = new();
        assert_eq!(count(&h), defaults, "the defaults again");
    }
}

/// UIR-37: the History range preset and the charts (stored by series key) are written when the window closes and
/// shown again in the next session instead of the defaults.
#[test]
fn the_history_range_and_charts_persist_per_user() {
    use egui::accesskit::{Role, Toggled};
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("history-view");
        let path = dir.0.join("Perfy").join("ui.toml");
        let new = || {
            let feed = Box::new(InlineFeed::new(trace_source()));
            let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
            h.run();
            h
        };
        let count =
            |h: &Harness<'static, App>| h.query_all_by_label_contains("Remove chart").count();
        let mut h = new();
        open(&mut h, "Measurements");
        let defaults = count(&h);
        assert!(defaults >= 2, "{defaults}");
        h.get_by_label("1 h").click();
        h.run();
        h.get_by_label("Remove chart 1").click();
        h.run();
        assert_eq!(count(&h), defaults - 1);
        h.state_mut().save_view();
        let text = std::fs::read_to_string(&path).expect("preferences written");
        // Item 298: the list holds the lanes item and the charts.
        assert!(
            text.contains("[history]\nrange = \"1h\"\n")
                && text.contains(&format!("charts = {defaults}\n")),
            "{text}"
        );
        let mut h2 = new();
        h2.run();
        assert_eq!(
            count(&h2),
            defaults - 1,
            "the stored charts, not the defaults"
        );
        let one_hour = h2
            .get_by_role_and_label(Role::RadioGroup, "Range:")
            .get_all_by_role(Role::RadioButton)
            .find(|b| b.accesskit_node().label().as_deref() == Some("1 h"))
            .map(|b| b.accesskit_node().toggled());
        assert_eq!(one_hour, Some(Some(Toggled::True)));
    }
}

/// UIR-37: a chart stored by series key resolves after the collector numbers its series again, falls back to the
/// same metric and entity when the source changed, and drops a series that is gone.
#[test]
fn a_chart_stored_by_key_resolves_after_the_series_ids_change() {
    use perfy::ui::app::resolve_charts;
    use perfy::ui::prefs::SeriesRef;
    let trace = trace();
    let series: Vec<_> = trace.header.series.iter().take(3).collect();
    assert_eq!(series.len(), 3);
    let by_key = |s: &perfy_replay::trace::TraceSeries| SeriesRef {
        metric: s.desc.key.metric.as_str().to_owned(),
        entity: s.desc.key.entity.as_str().to_owned(),
        source: s.desc.key.source.as_str().to_owned(),
    };
    let moved_source = SeriesRef {
        source: "another_source".to_owned(),
        ..by_key(series[1])
    };
    let gone = SeriesRef {
        metric: "no.such.metric".to_owned(),
        ..by_key(series[2])
    };
    let stored = vec![
        vec![by_key(series[0]), moved_source],
        vec![gone],
        vec![by_key(series[2])],
    ];
    // The next session numbers the same series from 1 000.
    let renumbered: Vec<(SeriesId, &perfy_model::identity::SeriesKey)> = trace
        .header
        .series
        .iter()
        .map(|s| (SeriesId(s.id.0 + 1000), &s.desc.key))
        .collect();
    let new_id = |s: &perfy_replay::trace::TraceSeries| SeriesId(s.id.0 + 1000);
    assert_eq!(
        resolve_charts(&stored, renumbered.into_iter()),
        vec![
            vec![new_id(series[0]), new_id(series[1])],
            vec![new_id(series[2])]
        ]
    );
}

/// UIR-37: a collapsing header keeps its state between sessions: the disconnected banner's "Details", opened, is
/// open again in the next window.
#[test]
fn an_opened_details_section_stays_open_in_the_next_session() {
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("sections");
        let path = dir.0.join("Perfy").join("ui.toml");
        let endpoint = Endpoint::console(&perfy_ipc::name::test_name()).expect("valid name");
        let new = || {
            let feed = Box::new(InlineFeed::new(PipeSource::new(endpoint.clone())));
            let mut h = harness(app(feed, look, Some(PrefsStore::at(&path)), None));
            h.run();
            h
        };
        let mut h = new();
        assert!(!has_value(&h, "Error detail"), "closed by default");
        h.get_by_label("Details").click();
        h.run();
        assert!(has_value(&h, "Error detail"));
        h.state_mut().save_view();
        let text = std::fs::read_to_string(&path).expect("preferences written");
        assert!(
            text.contains("[sections]\nbanner_details = true\n"),
            "{text}"
        );
        let h2 = new();
        assert!(has_value(&h2, "Error detail"), "open again");
    }
}

/// UIR-37 with UIR-36, WINDOW-PLACE: the placement is in points at a zoom of 1 and pixels, and egui-winit converts a
/// command with the zoom in effect when it runs. The size is therefore sent only once the stored text size applies
/// (it was sent in the first frame, at zoom 1.0, so a window stored at 130 % reopened 1.3 times smaller), as the
/// placement's points divided by the zoom, and the window is put there again until it is.
#[test]
fn the_window_size_is_sent_at_the_stored_text_size() {
    let dir = TempDir::new("zoomed-window");
    let path = dir.0.join("Perfy").join("ui.toml");
    std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
    std::fs::write(
        &path,
        "theme = \"dark\"\nnumber_style = \"comma\"\n\n[view]\ntext_size = 130\n",
    )
    .expect("stored view");
    let feed = Box::new(InlineFeed::new(trace_source()));
    let placement = perfy::ui::window_place::Placement {
        left: 10.0,
        top: 10.0,
        width: 1000.0,
        height: 700.0,
        scale: 1.0,
        maximized: false,
        restored: true,
    };
    let mut app =
        app(feed, DARK, Some(PrefsStore::at(&path)), None).with_window_placement(Some(placement));
    // egui's own frame loop (the harness resizes in points, not as egui-winit does): after each frame, the zoom
    // in effect is the one egui-winit converts that frame's commands with.
    let ctx = egui::Context::default();
    // One pass per frame, as egui-winit runs a frame that requests no discard.
    ctx.options_mut(|o| o.max_passes = std::num::NonZeroUsize::MIN);
    let mut sent_at_zoom = Vec::new();
    for _ in 0..4 {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.ui(ui));
        output.textures_delta.clear();
        for command in output.viewport_output.values().flat_map(|v| &v.commands) {
            if let egui::ViewportCommand::InnerSize(size) = command {
                sent_at_zoom.push((*size, ctx.zoom_factor()));
            }
        }
    }
    assert!(!sent_at_zoom.is_empty(), "the size is sent");
    for (size, zoom) in sent_at_zoom {
        assert_eq!(zoom, 1.3, "only once the text size applies");
        assert!(
            (size - egui::vec2(1000.0 / 1.3, 700.0 / 1.3)).length() < 1e-3,
            "{size:?}"
        );
    }
}

/// DEC-128: the live limiter line has labelled fields; a limiting drive reads "Disk D: (HDD)" (its letter and
/// medium, the model in the hover text); the "Limited by" label explains itself on hover. Top bar and Now agree. In
/// both themes.
#[test]
fn the_limiter_line_names_the_drive_by_letter_and_medium() {
    // The trace's own drive (its key in the committed trace): a second key of the model is another drive (BC-3041).
    let disk = EntityKey::disk("WDC WD80EAZZ-00BKLB0", "SERIAL-1").expect("key");
    let limited: &[(&str, &str, f64)] = &[
        ("label.state", "sys", 2.0),
        ("label.workload", "sys", 2.0),
        ("label.confidence", "sys", 0.8),
        ("label.reason", "sys", 1.0),
        ("label.role.disk", disk.as_str(), 3.0),
    ];
    for look in [DARK, LIGHT] {
        let (trace, tick) = labelled_trace(limited);
        let item = |k: &str, v: &str| perfy_wire::ui::InventoryItem {
            key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
            value: v.to_owned(),
        };
        let inventory = perfy_wire::ui::InventorySnapshot {
            taken_at: tick,
            items: vec![
                item("disk.0.model", "WDC WD80EAZZ-00BKLB0"),
                item("disk.0.class", "hdd"),
                item("disk.0.volumes", "D:"),
            ],
        };
        let source = TraceSource::new(trace).with_inventory(inventory);
        let (mut h, clock) = clocked_harness(source, look);
        clock.advance_micros(tick.micros_since(last_tick(&common::trace())));
        h.run();
        let line = value_of(&h, perfy::ui::app::LIMITER_LINE);
        assert_eq!(
            line,
            "Workload: Gaming   Limited by: Disk D: (HDD)   High confidence"
        );
        assert_eq!(value_of(&h, perfy::ui::app::NOW_LIMITER_LINE), line);
        h.get_all_by_label("Limited by:")
            .next()
            .expect("the field name")
            .hover();
        h.run_steps(60);
        assert!(
            h.query_by_label_contains(perfy::ui::glossary::LIMITED_BY_HOVER)
                .is_some(),
            "the explanation is shown on hover"
        );
    }
}

/// DEC-128: Settings is in the list of pages, after a separator, not in the bottom-left corner. In both themes.
#[test]
fn settings_follows_the_pages_in_the_side_bar() {
    for look in [DARK, LIGHT] {
        let h = source_harness(fixture_source(), look);
        let entry = |title: &str| {
            h.get_all_by_label(title)
                .map(|n| n.rect())
                .min_by(|a, b| a.left().total_cmp(&b.left()))
                .expect("a side-bar entry")
        };
        let last = entry("Know your PC");
        let settings = entry("Settings");
        let gap = settings.top() - last.bottom();
        assert!(
            (0.0..40.0).contains(&gap),
            "Settings is {gap} points below the last page"
        );
        assert!(settings.bottom() < SIZE[1] - 200.0, "{settings:?}");
    }
}

/// N25: the side bar names the two analysis pages by the question they answer, and no entry keeps the old names.
#[test]
fn the_side_bar_names_the_pages_by_the_question_they_answer() {
    for look in [DARK, LIGHT] {
        let h = trace_harness(look);
        let button = |name: &str| {
            h.query_all_by_role_and_label(egui::accesskit::Role::Button, name)
                .count()
        };
        assert_eq!(button("Measurements"), 1);
        assert_eq!(button("Bottlenecks"), 1);
        assert_eq!(button("History"), 0);
        assert_eq!(button("Timeline"), 0);
        let titles: Vec<&str> = perfy::ui::app::Page::ALL
            .iter()
            .map(|p| p.title())
            .collect();
        assert_eq!(titles[1..3], ["Measurements", "Bottlenecks"]);
    }
}

/// N25: a ui.toml written before the rename, with the page key "history" or "timeline", opens the renamed page.
#[test]
fn a_saved_old_page_key_opens_the_renamed_page() {
    for (key, page, heading) in [
        ("history", perfy::ui::app::Page::History, "Measurements"),
        ("timeline", perfy::ui::app::Page::Timeline, "Bottlenecks"),
    ] {
        let dir = TempDir::new("old-page-key");
        let path = dir.0.join("Perfy").join("ui.toml");
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a folder");
        std::fs::write(&path, format!("[view]\npage = \"{key}\"\n")).expect("written");
        let feed = Box::new(InlineFeed::new(trace_source()));
        let mut h = harness(app(feed, DARK, Some(PrefsStore::at(&path)), None));
        h.run();
        assert_eq!(h.state().page, page, "{key}");
        assert_eq!(h.state().page.title(), heading);
        // The side-bar entry and the page heading.
        assert_eq!(h.query_all_by_label(heading).count(), 2, "{heading}");
    }
}

/// LE-28: without a service every page says so in one wording, "Not connected: <page> needs the service", Now
/// included (it showed its title only); Bottlenecks and Sessions read "Waiting for the connection to the service",
/// Advice "Loading the advice from the service", and the Hardware support summary "0 of 8 components supported"
/// although nothing was checked. In both themes.
#[test]
fn every_page_says_it_needs_the_service_in_one_wording_in_both_themes() {
    for look in [DARK, LIGHT] {
        let endpoint = perfy::ui::source::pipe::Endpoint::console(&perfy_ipc::name::test_name())
            .expect("valid name");
        let mut h = source_harness(perfy::ui::source::pipe::PipeSource::new(endpoint), look);
        for page in [
            "Now",
            "Measurements",
            "Bottlenecks",
            "Sessions & events",
            "Components",
            "Advice",
        ] {
            // The window opens on Now, whose heading has the same name as its side-bar entry.
            if page != "Now" {
                open(&mut h, page);
            }
            h.run();
            let expected = format!("Not connected: {page} needs the service");
            let found: Vec<String> = h
                .query_all_by_label_contains("")
                .filter_map(|n| n.value())
                .filter(|v| {
                    v.starts_with("Not connected: ") || v.contains("connection to the service")
                })
                .collect();
            assert!(found.contains(&expected), "{page}: {found:?}");
            assert!(
                !found
                    .iter()
                    .any(|v| v.contains("Waiting for the connection")),
                "{page}: {found:?}"
            );
        }
        open(&mut h, "Components");
        h.run();
        let summary = value_of(&h, perfy::ui::pages::components::SUMMARY);
        assert!(!summary.contains("0 components"), "{summary}");
        assert!(
            summary.starts_with("Not checked now: BIOS and board, CPU"),
            "{summary}"
        );
    }
}

/// PG-08: the minimum window keeps its 640 x 400 points of layout at every text size: once a chosen text size
/// applies, the minimum is sent again (egui-winit turns it into pixels with that zoom); the normal size sends it only
/// after a change (the native options set it). Before, it was never sent again, and a text size of 130 % left 492
/// points of layout at the minimum width.
#[test]
fn the_minimum_window_is_sent_again_once_a_text_size_applies() {
    use perfy::ui::prefs::TextSize;
    let feed = Box::new(InlineFeed::new(trace_source()));
    let mut app = app(feed, DARK, None, None);
    let ctx = egui::Context::default();
    ctx.options_mut(|o| o.max_passes = std::num::NonZeroUsize::MIN);
    let frames = |app: &mut App| {
        let mut sent = Vec::new();
        for _ in 0..4 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.ui(ui));
            output.textures_delta.clear();
            for command in output.viewport_output.values().flat_map(|v| &v.commands) {
                if let egui::ViewportCommand::MinInnerSize(size) = command {
                    sent.push((*size, ctx.zoom_factor()));
                }
            }
        }
        sent
    };
    let normal = frames(&mut app);
    app.set_text_size(TextSize::Larger);
    let larger = frames(&mut app);
    app.set_text_size(TextSize::Normal);
    let back = frames(&mut app);
    let min = egui::vec2(640.0, 400.0);
    assert_eq!(
        (normal, larger, back),
        (vec![], vec![(min, 1.3)], vec![(min, 1.0)])
    );
}

/// Bug class BC-2903: a status line led by a dot wraps under its text, never under the dot (a hanging indent): in a
/// narrow area a long text starts right of the dot on every line, and without a dot it starts at the edge.
#[test]
fn a_line_led_by_a_dot_wraps_under_its_text() {
    let text = "The configuration file was refused and the defaults are used until an administrator fixes it; the \
                service says which line in its log.";
    let left_of = |dot: Option<egui::Color32>| {
        let mut h = Harness::builder()
            .with_size(egui::vec2(240.0, 400.0))
            .build_ui(move |ui| {
                perfy::ui::widgets::with_dot(ui, dot, |ui| {
                    perfy::ui::widgets::named_value(ui, "Note", text, false);
                });
            });
        h.run();
        let r = h.get_by_label("Note").rect();
        assert!(r.height() > 40.0, "the text wraps: {r:?}");
        r.left()
    };
    let plain = left_of(None);
    let dotted = left_of(Some(egui::Color32::RED));
    assert!(dotted >= plain + 10.0, "{dotted} vs {plain}");
}

/// DEC-175: the accent follows the Windows accent colour, made readable for the theme; a change in Windows Settings
/// shows within the refresh period; "Accent colour: Perfy" in Settings goes back to the look's own, is saved in
/// ui.toml and kept in the next session. In both themes.
#[test]
fn the_accent_follows_windows_unless_perfy_is_chosen() {
    use egui::accesskit::Role;
    use perfy::ui::accent::{Source, applied, from_dwm};
    use perfy::ui::look::SLATE;
    let blue = Some(from_dwm(0xFFD4_7800));
    let red = Some(from_dwm(0xFF00_00FF));
    for look in [DARK, LIGHT] {
        let dir = TempDir::new("accent");
        let path = dir.0.join("Perfy").join("ui.toml");
        let local = perfy::ui::local::FixedLocal::default();
        let windows = local.accent();
        *windows.lock().expect("lock") = blue;
        let new = |local: &perfy::ui::local::FixedLocal| {
            let feed = Box::new(InlineFeed::new(trace_source()));
            let mut h = harness(app_with(
                feed,
                look,
                Some(PrefsStore::at(&path)),
                None,
                Box::new(local.clone()),
            ));
            h.run();
            h
        };
        let mut h = new(&local);
        let dark = h.ctx.theme() == egui::Theme::Dark;
        let shown =
            |h: &Harness<'static, App>| h.ctx.style_of(h.ctx.theme()).visuals.hyperlink_color;
        let expected = |source, windows| applied(SLATE, source, windows).surfaces(dark).accent;
        assert_eq!(
            shown(&h),
            expected(Source::Windows, blue),
            "the Windows blue"
        );
        assert_ne!(shown(&h), SLATE.surfaces(dark).accent);
        // A change in Windows Settings shows within the refresh period (the harness steps 1/60 s).
        *windows.lock().expect("lock") = red;
        let steps = (perfy::ui::app::ACCENT_PERIOD * 60.0) as usize + 10;
        h.run_steps(steps);
        assert_eq!(shown(&h), expected(Source::Windows, red), "the Windows red");
        // Settings, Accent colour: Perfy.
        open(&mut h, "Settings");
        h.get_by_role_and_label(Role::RadioButton, "Perfy").click();
        h.run();
        h.run();
        assert_eq!(h.state().accent_source(), Source::Perfy);
        assert_eq!(shown(&h), SLATE.surfaces(dark).accent, "Perfy's own");
        let saved = std::fs::read_to_string(&path).expect("preferences written");
        assert!(saved.contains("accent = \"perfy\""), "{saved}");
        let h2 = new(&local);
        assert_eq!(h2.state().accent_source(), Source::Perfy, "kept");
        assert_eq!(shown(&h2), SLATE.surfaces(dark).accent);
    }
}

/// BC-2944: a window that is not drawn still takes the feed's events. While the window is minimized or hidden eframe
/// runs no pass and calls only `App::logic` at each repaint request: the model follows the live data with no frame
/// drawn. Taken in `ui` only, the events of a minimized window stayed queued.
#[test]
fn a_window_that_is_not_drawn_takes_the_live_data() {
    let trace = trace();
    let mut app = app(Box::new(InlineFeed::new(trace_source())), DARK, None, None);
    eframe::App::logic(
        &mut app,
        &egui::Context::default(),
        &mut eframe::Frame::_new_kittest(),
    );
    assert_eq!(app.model.latest_tick, Some(last_tick(&trace)));
}

/// The delays of the repaints `ctx` is asked for from now on, in order.
fn repaint_delays(ctx: &egui::Context) -> Arc<std::sync::Mutex<Vec<std::time::Duration>>> {
    let delays = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&delays);
    ctx.set_request_repaint_callback(move |info| {
        seen.lock().expect("lock").push(info.delay);
    });
    delays
}

/// P-F05: live data alone asks for one repaint after a delay (egui 0.36 took its predicted frame time off the delay,
/// egui 0.37 passes it as asked), so that the frames of one second are drawn together.
#[test]
fn live_data_asks_for_a_repaint_after_a_delay() {
    let ctx = egui::Context::default();
    let delays = repaint_delays(&ctx);
    perfy::ui::wake_window(&ctx, Wake::Soon);
    let asked = delays.lock().expect("lock").clone();
    assert!(
        matches!(asked.as_slice(), [d] if !d.is_zero() && *d <= perfy::ui::LIVE_REPAINT_DELAY),
        "{asked:?}"
    );
}

/// A change of the connection or an answer to a request is shown without a delay.
#[test]
fn an_answer_asks_for_a_repaint_at_once() {
    let ctx = egui::Context::default();
    let delays = repaint_delays(&ctx);
    perfy::ui::wake_window(&ctx, Wake::Now);
    let asked = delays.lock().expect("lock").clone();
    assert_eq!(asked, [std::time::Duration::ZERO]);
}

/// P-F05: the pass that draws a batch of live data asks for no pass before the 1 s tick, where the pass after a
/// repaint asked at once is followed by a second one (egui 0.36: "Each request results in two repaints"). Asked at
/// once, each arrival of live data was drawn twice.
#[test]
fn a_batch_of_live_data_is_drawn_in_one_pass() {
    let mut app = app(Box::new(InlineFeed::new(trace_source())), DARK, None, None);
    let ctx = egui::Context::default();
    // The delay before the next pass that one pass asks for.
    let mut pass = |ctx: &egui::Context| {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.ui(ui));
        output.textures_delta.clear();
        output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .expect("the root viewport")
            .repaint_delay
    };
    // The first passes follow each other (fonts, look, layout); at rest only the 1 s tick is asked for.
    let mut at_rest = false;
    for _ in 0..16 {
        at_rest = !pass(&ctx).is_zero();
        if at_rest {
            break;
        }
    }
    assert!(at_rest, "the window comes to rest");
    perfy::ui::wake_window(&ctx, Wake::Soon);
    let after_live_data = pass(&ctx);
    perfy::ui::wake_window(&ctx, Wake::Now);
    let after_an_answer = pass(&ctx);
    assert_eq!(
        (after_live_data.is_zero(), after_an_answer.is_zero()),
        (false, true)
    );
}

/// DEC-212: the side bar keeps ten entries; About is the last, under Settings, and Sensors & coverage is gone. In both
/// themes and at the narrowest window, where the side bar is a rail of icons.
#[test]
fn about_is_under_settings_and_sensors_and_coverage_is_gone() {
    use egui::accesskit::Role;
    for look in [DARK, LIGHT] {
        for width in [SIZE[0], perfy::ui::MIN_WINDOW_SIZE[0]] {
            let mut h = trace_harness(look);
            h.set_size(egui::vec2(width, SIZE[1]));
            h.run();
            let top = |name: &str| h.get_by_role_and_label(Role::Button, name).rect().top();
            assert!(top("Settings") < top("About"), "{width}");
            let titles: Vec<&str> = perfy::ui::app::Page::ALL
                .iter()
                .map(|p| p.title())
                .collect();
            assert_eq!(titles.len(), 10);
            assert_eq!(titles.last(), Some(&"About"));
            assert!(!titles.contains(&"Sensors & coverage"));
            assert!(h.query_by_label("Sensors & coverage").is_none(), "{width}");
        }
    }
}

/// A feed that hands over the committed trace at its first poll and after that the events a test queues, as the
/// data thread hands over the batches of the service.
struct QueuedFeed {
    trace: InlineFeed<TraceSource>,
    queued: Arc<std::sync::Mutex<Vec<Event>>>,
}

impl Feed for QueuedFeed {
    fn send(&mut self, command: Command) {
        self.trace.send(command);
    }

    fn poll(&mut self) -> Vec<Event> {
        let mut events = self.trace.poll();
        events.append(&mut self.queued.lock().expect("lock"));
        events
    }
}

/// The times, in seconds, at which a window on Now is drawn over `seconds` when one batch of live data arrives at
/// each time of `batches` (ascending). The window is drawn as eframe draws it: when the earliest repaint asked
/// since its last pass is due, by the data thread ([`perfy::ui::wake_window`]) or by the pass before.
fn pass_times(batches: &[f64], seconds: f64) -> Vec<f64> {
    let last = trace().frames.last().expect("frames").clone();
    let queued = Arc::new(std::sync::Mutex::new(Vec::new()));
    let clock = Arc::new(ManualClock::new(last.tick));
    let mut app = App::new(AppConfig {
        feed: Box::new(QueuedFeed {
            trace: InlineFeed::new(trace_source()),
            queued: Arc::clone(&queued),
        }),
        clock: clock.clone(),
        zone: zone(),
        prefs_store: None,
        prefs: Prefs {
            theme: DARK.theme,
            number_style: DARK.numbers,
        },
        local: Box::new(perfy::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    });
    let ctx = egui::Context::default();
    let delays = repaint_delays(&ctx);
    // The earliest repaint asked since the last call, in seconds from now.
    let asked = || {
        let mut delays = delays.lock().expect("lock");
        let earliest = delays.iter().min().map(std::time::Duration::as_secs_f64);
        delays.clear();
        earliest
    };
    let mut pass = |at: f64| {
        let input = egui::RawInput {
            time: Some(at),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| app.ui(ui));
        output.textures_delta.clear();
    };
    // The first passes follow each other (fonts, look, layout), until one asks for the next after a delay.
    let mut next_pass = None;
    for _ in 0..16 {
        pass(0.0);
        next_pass = asked().filter(|delay| *delay > 0.0);
        if next_pass.is_some() {
            break;
        }
    }
    assert!(next_pass.is_some(), "the window comes to rest");
    let mut now = 0.0;
    let mut passes = Vec::new();
    let mut batches = batches.iter().copied().peekable();
    let mut ticks = 0_i64;
    loop {
        let batch = batches.peek().copied();
        let (at, is_batch) = match (batch, next_pass) {
            (Some(b), Some(p)) if b <= p => (b, true),
            (Some(b), None) => (b, true),
            (_, Some(p)) => (p, false),
            (None, None) => break,
        };
        if at > seconds {
            break;
        }
        clock.advance_micros(((at - now) * 1e6).round() as i64);
        now = at;
        if is_batch {
            batches.next();
            ticks += 1;
            let mut frame = last.clone();
            frame.tick = last
                .tick
                .checked_add_micros(ticks * 1_000_000)
                .expect("tick");
            queued.lock().expect("lock").push(Event::Frame(frame));
            perfy::ui::wake_window(&ctx, Wake::Soon);
            if let Some(delay) = asked() {
                next_pass = Some(next_pass.map_or(now + delay, |p: f64| p.min(now + delay)));
            }
        } else {
            pass(now);
            passes.push(now);
            next_pass = asked().map(|delay| now + delay);
        }
    }
    passes
}

/// P-F05: while a batch of live data arrives every second, the window is drawn once per batch, within
/// `LIVE_REPAINT_DELAY` of it. With the 1 s timer asked again by every pass, the timer's pass and the batch's pass
/// came some milliseconds apart and the window was drawn up to twice per second of data.
#[test]
fn live_data_every_second_is_drawn_once_a_second() {
    let batches: Vec<f64> = (0..10).map(|k| 0.5 + f64::from(k)).collect();
    let passes = pass_times(&batches, 10.0);
    assert_eq!(passes.len(), batches.len(), "{passes:?}");
    // Since egui 0.37 the pass comes the whole delay after its batch (0.36 came its predicted frame time earlier): a
    // wait of the delay itself, up to the rounding of the times in seconds, is within it.
    let delay = perfy::ui::LIVE_REPAINT_DELAY.as_secs_f64() + 1e-9;
    for (pass, batch) in passes.iter().zip(&batches) {
        let wait = pass - batch;
        assert!(wait > 0.0 && wait <= delay, "{passes:?}");
    }
}

/// The moments of `passes`: a pass that changes a text with the clock (the workload label turns stale 3 s after
/// its last sample) is followed at once by the passes that lay the changed text out, at the same moment.
fn moments(mut passes: Vec<f64>) -> Vec<f64> {
    passes.dedup();
    passes
}

/// UIR-07: without live data the window is still drawn once a second, so that ages, staleness and the reconnect
/// countdown move with the clock.
#[test]
fn without_live_data_the_window_is_drawn_once_a_second() {
    let passes = moments(pass_times(&[], 10.0));
    assert_eq!(passes.len(), 10, "{passes:?}");
    let period = perfy::ui::app::REPAINT_PERIOD.as_secs_f64();
    let mut before = 0.0;
    for pass in &passes {
        assert!(
            pass - before <= period && pass - before > 0.9 * period,
            "{passes:?}"
        );
        before = *pass;
    }
}

/// A batch that comes 0.2 s later or earlier than a second after the one before is still drawn by one pass; when
/// the batches stop, the timer draws the window `LIVE_GRACE` later than a second after the last batch's pass, then
/// every second.
#[test]
fn a_late_batch_is_drawn_once_and_a_missing_one_by_the_timer() {
    // Gaps of 1.2 s and 0.8 s in turn, then no batch.
    let batches = [0.5, 1.7, 2.5, 3.7, 4.5];
    let passes = pass_times(&batches, 8.0);
    let (with_data, after): (Vec<f64>, Vec<f64>) = passes.iter().partition(|p| **p < 5.0);
    let after = moments(after);
    assert_eq!(with_data.len(), batches.len(), "{passes:?}");
    let last = with_data.last().copied().expect("a pass");
    let period = perfy::ui::app::REPAINT_PERIOD.as_secs_f64();
    let grace = perfy::ui::app::LIVE_GRACE.as_secs_f64();
    let first_gap = after.first().copied().expect("a timer pass") - last;
    assert!(
        first_gap > period && first_gap <= period + grace,
        "{passes:?}"
    );
    assert!(
        after.windows(2).all(|w| w[1] - w[0] <= period),
        "{passes:?}"
    );
    assert_eq!(after.len(), 3, "{passes:?}");
}
