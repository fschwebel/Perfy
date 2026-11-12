//! Settings / About (docs/design/ui.md §3.9, UIR-35): colour mode, number style and text size (UIR-36; per user,
//! stored in `%APPDATA%\Perfy\ui.toml`, with one note per cause when they are not saved), the time zone by its
//! display name with its UTC offset and the display units, one row per quantity (fixed by conventions §7.1), the
//! service's history and recording ([`super::recording`], #87, #88), the connection, and About: both versions and
//! protocols, the data folder, the retention, the database size, the
//! copyright and licence notices with the licence text (DEC-155) and the changelog. Debug builds add a developer
//! setting to connect to a console-host pipe (`perfy-dev-*` / `perfy-test-*`); release builds always use the
//! installed service's pipe.

use crate::ui::app::App;
use crate::ui::format::{FormatProfile, NumberStyle};
use crate::ui::model::Connection;
use crate::ui::prefs::{MAX_PRICE_UNIT, Prefs, PsuChoice, TextSize, parse_price};
use crate::ui::source::Command;
use crate::ui::source::pipe::Endpoint;
use crate::ui::widgets;
use crate::ui::widgets::option_row::option_row;
use eframe::egui::{self, RichText, ThemePreference};
use perfy_ipc::client::{ExpectedOwner, ServerPid};
use perfy_model::power::Certification;
use perfy_model::time::Timestamp;

/// The colour-mode choices, in display order.
pub const THEME_CHOICES: [(ThemePreference, &str); 3] = [
    (ThemePreference::System, "Auto"),
    (ThemePreference::Dark, "Dark"),
    (ThemePreference::Light, "Light"),
];

/// The caption of the accent colour row (DEC-175).
pub const ACCENT_ROW: &str = "Accent colour:";
/// Its hover text.
pub const ACCENT_HOVER: &str = "Windows: the accent colour of Windows Settings, Personalization, Colors, \
     made lighter or darker where needed so that it stays readable. Perfy: Perfy's own cyan.";

/// The hover text of the Text size row: the keys that change it.
pub const TEXT_SIZE_KEYS: &str = "Ctrl+Plus: larger, Ctrl+Minus: smaller, Ctrl+0: 100\u{a0}%. Saved per user; scales the whole window.";

/// Display units (read-only; conventions §7.1), as `format::display_scale` and `format::scale_value` write them:
/// clocks in GHz, in MHz below 1 GHz (an idle GPU) and in the per-core table (UIR-D6), network rates down to bit/s
/// (LB-17), durations in ms with µs below 1 ms, s from 1 s, minutes from 1 min, hours from 1 h and days from 1 d
/// (UIR-24, LA-29: `FormatProfile::duration`).
const UNITS: [(&str, &str); 8] = [
    ("Utilisation", "%"),
    ("Temperature", "°C"),
    ("Power", "W"),
    ("Clock", "GHz, MHz below 1 GHz and in the per-core table"),
    (
        "Duration",
        "ms, µs below 1 ms, s from 1 s, min and s from 1 min, h and min from 1 h, d and h from 1 d",
    ),
    ("Memory and VRAM", "GiB, MiB (IEC)"),
    ("Storage throughput", "MB/s (SI)"),
    (
        "Network throughput",
        "bit/s below 1 kbit/s, kbit/s, Mbit/s, Gbit/s (SI)",
    ),
];

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    ui.heading("Settings");
    let mut prefs: Prefs = app.prefs();
    let mut size = app.text_size();
    let mut accent = app.accent_source();
    widgets::card(ui, "Appearance", |ui| {
        ui.horizontal(|ui| {
            ui.label("Colour mode:");
            for (choice, label) in THEME_CHOICES {
                ui.selectable_value(&mut prefs.theme, choice, label);
            }
        });
        ui.horizontal(|ui| {
            ui.label("Numbers:");
            for style in NumberStyle::ALL {
                ui.selectable_value(&mut prefs.number_style, style, style.label());
            }
        });
        ui.horizontal_wrapped(|ui| {
            let labels: Vec<String> = TextSize::ALL.iter().map(|t| t.label()).collect();
            let current = TextSize::ALL.iter().position(|t| *t == size);
            let row = option_row(ui, "Text size:", &labels, current);
            if let Some(picked) = row.picked.and_then(|i| TextSize::ALL.get(i)) {
                size = *picked;
            }
            let _ = row.response.on_hover_text(TEXT_SIZE_KEYS);
        });
        // DEC-175: the accent colour of Windows Settings, or Perfy's own.
        ui.horizontal_wrapped(|ui| {
            use crate::ui::accent::Source;
            let labels: Vec<&str> = Source::ALL.iter().map(|s| s.label()).collect();
            let current = Source::ALL.iter().position(|s| *s == accent);
            let row = option_row(ui, ACCENT_ROW, &labels, current);
            if let Some(picked) = row.picked.and_then(|i| Source::ALL.get(i)) {
                accent = *picked;
            }
            let _ = row.response.on_hover_text(ACCENT_HOVER);
        });
        if let Some(note) = &app.prefs_note {
            widgets::named_value(ui, "Preferences note", note, false);
        }
        let cause = if app.prefs_store.is_some() || app.prefs_shown_saved {
            SaveCause::Saved
        } else {
            // The window's own folder does not change while it runs: read it once.
            static CAUSE: std::sync::OnceLock<SaveCause> = std::sync::OnceLock::new();
            *CAUSE.get_or_init(|| {
                save_cause(
                    false,
                    std::env::var_os("APPDATA").as_deref(),
                    perfy_win::netpath::check,
                )
            })
        };
        let note = save_note(cause);
        let r = ui.label(RichText::new(note).weak());
        r.widget_info(|| {
            let mut w =
                egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Preferences saved");
            w.current_text_value = Some(note.to_owned());
            w
        });
    });
    app.set_prefs(prefs);
    app.set_text_size(size);
    app.set_accent_source(accent);
    if ui.ctx().options(|o| o.theme_preference) != prefs.theme {
        ui.ctx().set_theme(prefs.theme);
    }
    ui.add_space(8.0);
    power_card(ui, app);
    ui.add_space(8.0);
    // LUI-62: the units and the time zone as rows of their own, the zone by its display name.
    widgets::card(ui, "Units and time", |ui| {
        let times = times_line(
            &app.profile,
            app.zone.fallback,
            &app.zone.name,
            app.clock.now_utc(),
        );
        let _ = row(ui, "Times", "Times", &times)
            .on_hover_text(format!("Windows time zone: {}", app.zone.name));
        let _ = row(ui, "Units", "Units", UNITS_LINE);
        for (what, unit) in UNITS {
            let _ = row(ui, what, &format!("Unit: {what}"), unit);
        }
    });
    ui.add_space(8.0);
    super::recording::card(ui, app);
    ui.add_space(8.0);
    connection(ui, app);
    ui.add_space(8.0);
    widgets::card(ui, "Diagnostics", |ui| {
        let _ = row(
            ui,
            "Frames dropped",
            "Frames dropped",
            &dropped_frames(app.model.lagged_frames),
        );
    });
    ui.add_space(8.0);
    widgets::card(ui, "Installation", |ui| installation(ui, app));
    ui.add_space(8.0);
    widgets::card(ui, "About", |ui| about(ui, app));
}

/// Settings' button that opens Perfy's setup elevated (211c, DEC-194), and the line under it.
pub const CHANGE_COMPONENTS: &str = "Change components";
pub const CHANGE_COMPONENTS_NOTE: &str = "Change components note";
/// What the button does, in one line.
pub const CHANGE_COMPONENTS_LINE: &str = "Opens Perfy's setup with administrator approval: add or remove the \
                                          hardware sensors service and Frame timing, repair or remove Perfy.";

/// The installation: Change components opens Perfy's setup elevated (a standard user's setup cannot change the
/// components; its maintenance page points here).
fn installation(ui: &mut egui::Ui, app: &mut App) {
    if app.settle_change_components() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(250));
    }
    ui.label(CHANGE_COMPONENTS_LINE);
    if ui.button(CHANGE_COMPONENTS).clicked() {
        app.change_components();
    }
    if let Some(note) = app.components_note() {
        let note = note.to_owned();
        let _ = widgets::named_value(ui, CHANGE_COMPONENTS_NOTE, &note, false);
    }
}

/// The title of the power supply card (DEC-144).
pub const POWER_CARD: &str = "Power supply (estimated power)";

/// What the power supply card says first.
pub const POWER_INTRO: &str = "Perfy cannot read the power your PC draws from the wall, nor detect its power \
    supply. Once you give its certification (80 PLUS or Cybenetics ETA) and rated power here, Now, Measurements and \
    Sessions show an estimate from the CPU and graphics card power, the rest of the PC and the typical efficiency \
    of that certification.";

/// The first option of the power supply row.
pub const PSU_NOT_SET: &str = "Not set";

/// The rated power a first certification choice starts with, W.
const DEFAULT_RATED_W: u32 = 850;

/// The options of the certification row: [`PSU_NOT_SET`], then every certification (80 PLUS, then Cybenetics ETA).
pub fn psu_options() -> Vec<&'static str> {
    std::iter::once(PSU_NOT_SET)
        .chain(Certification::ALL.iter().map(|c| c.label()))
        .collect()
}

/// The option of `choice` in [`psu_options`].
fn psu_index(choice: PsuChoice) -> usize {
    match choice {
        PsuChoice::NotSet => 0,
        PsuChoice::Certified { certification, .. } => Certification::ALL
            .iter()
            .position(|c| *c == certification)
            .map_or(0, |i| i + 1),
    }
}

/// The choice of option `index` of [`psu_options`], keeping the rated power of `current`.
pub fn psu_choice(index: usize, current: PsuChoice) -> PsuChoice {
    let rated_w = match current {
        PsuChoice::Certified { rated_w, .. } => rated_w,
        PsuChoice::NotSet => DEFAULT_RATED_W,
    };
    index
        .checked_sub(1)
        .and_then(|i| Certification::ALL.get(i))
        .map_or(PsuChoice::NotSet, |&certification| PsuChoice::Certified {
            certification,
            rated_w,
        })
}

/// The curve line of the card: the generic curve of the certification the estimate uses and where its points come
/// from.
pub fn curve_line(choice: PsuChoice) -> Option<String> {
    let psu = choice.psu()?;
    let curve = psu.curve();
    Some(curve.source.to_owned())
}

/// The power supply card (DEC-144, DEC-146): the certification (not set by default) and the rated power, the
/// generic curve they give, and an optional price per kWh with the user's own unit. Saved with the preferences.
fn power_card(ui: &mut egui::Ui, app: &mut App) {
    use perfy_model::power::RATED_W_RANGE;
    let mut s = app.power_setting().clone();
    let price_key = egui::Id::new("perfy-settings-price-text");
    widgets::card(ui, POWER_CARD, |ui| {
        ui.label(POWER_INTRO);
        let options = psu_options();
        ui.horizontal_wrapped(|ui| {
            let row = option_row(ui, "Certification:", &options, Some(psu_index(s.psu)));
            if let Some(i) = row.picked {
                s.psu = psu_choice(i, s.psu);
            }
        });
        if let PsuChoice::Certified { rated_w, .. } = &mut s.psu {
            ui.horizontal(|ui| {
                let caption = ui.label("Rated power:");
                // The range of `Psu::new`, as whole watts.
                let (low, high) = (RATED_W_RANGE.0 as u32, RATED_W_RANGE.1 as u32);
                ui.add(
                    egui::DragValue::new(rated_w)
                        .range(low..=high)
                        .speed(10.0)
                        .suffix("\u{a0}W"),
                )
                .labelled_by(caption.id)
                .on_hover_text("The power on the label of the power supply (its DC output)");
            });
        }
        if let Some(line) = curve_line(s.psu) {
            let _ = row(ui, "Efficiency curve", "Power supply curve", &line);
        }
        let mut text = ui
            .ctx()
            .data(|d| d.get_temp::<String>(price_key))
            .unwrap_or_else(|| s.price_per_kwh.map(|p| p.to_string()).unwrap_or_default());
        let mut note: Option<&str> = None;
        ui.horizontal_wrapped(|ui| {
            let caption = ui.label("Price per kWh:");
            let edit = ui
                .add(
                    egui::TextEdit::singleline(&mut text)
                        .hint_text("none")
                        .desired_width(90.0),
                )
                .labelled_by(caption.id);
            // A refused text keeps the last valid price and says why while it is shown.
            match parse_price(&text) {
                Ok(p) if edit.changed() => s.price_per_kwh = p,
                Ok(_) => {}
                Err(e) => note = Some(e),
            }
            let caption = ui.label("Price unit:");
            ui.add(
                egui::TextEdit::singleline(&mut s.price_unit)
                    .hint_text(crate::ui::power::DEFAULT_PRICE_UNIT)
                    .char_limit(MAX_PRICE_UNIT)
                    .desired_width(60.0),
            )
            .labelled_by(caption.id);
        });
        if let Some(e) = note {
            widgets::named_value(ui, "Price note", &format!("Price {e}"), false);
        }
        ui.ctx().data_mut(|d| d.insert_temp(price_key, text));
        ui.label(
            RichText::new(format!(
                "Optional: with a price, the energy shown also reads as a cost, in your unit ({} when empty).",
                crate::ui::power::DEFAULT_PRICE_UNIT
            ))
            .weak(),
        );
    });
    app.set_power_setting(s);
}

/// The units row (UIR-35, LUI-62): SI, with memory in IEC binary units.
pub const UNITS_LINE: &str = "SI, fixed (memory and VRAM in GiB and MiB, IEC)";

/// The display names of the Windows time zones Perfy knows (`tz::TimeZone::by_windows_name`), as the Windows
/// Settings app lists them in English.
const ZONE_NAMES: [(&str, &str); 11] = [
    ("UTC", "Coordinated Universal Time"),
    ("Greenwich Standard Time", "Monrovia, Reykjavik"),
    ("GMT Standard Time", "Dublin, Edinburgh, Lisbon, London"),
    (
        "W. Europe Standard Time",
        "Amsterdam, Berlin, Bern, Rome, Stockholm, Vienna",
    ),
    (
        "Romance Standard Time",
        "Brussels, Copenhagen, Madrid, Paris",
    ),
    (
        "Central Europe Standard Time",
        "Belgrade, Bratislava, Budapest, Ljubljana, Prague",
    ),
    (
        "Central European Standard Time",
        "Sarajevo, Skopje, Warsaw, Zagreb",
    ),
    ("E. Europe Standard Time", "Chisinau"),
    (
        "FLE Standard Time",
        "Helsinki, Kyiv, Riga, Sofia, Tallinn, Vilnius",
    ),
    ("GTB Standard Time", "Athens, Bucharest"),
    ("Russian Standard Time", "Moscow, St. Petersburg"),
];

/// The display name of the Windows time zone `zone` ("Amsterdam, Berlin, Bern, Rome, Stockholm, Vienna"), else
/// `zone` itself.
pub fn zone_display_name(zone: &str) -> &str {
    ZONE_NAMES
        .iter()
        .find(|(id, _)| *id == zone)
        .map_or(zone, |(_, name)| name)
}

/// The times row (UIR-35, LUI-62): "Local: Amsterdam, Berlin, Bern, Rome, Stockholm, Vienna (UTC+02:00)".
pub fn times_line(profile: &FormatProfile, fallback: bool, zone: &str, now: Timestamp) -> String {
    if fallback {
        "UTC (the Windows time zone is not in Perfy's table)".to_owned()
    } else {
        format!(
            "Local: {} ({})",
            zone_display_name(zone),
            profile.offset_label(now)
        )
    }
}

/// The installed service's data folder (`perfy-collector` `layout::PROGRAMDATA_ROOT` + `data`).
pub const SERVICE_DATA_DIR: &str = r"C:\ProgramData\Perfy\data";

/// The retention of a service that does not serve the history settings (storage.md §10; `retention_days` is refused
/// by the collector's configuration): the default choice of #87, Keep summaries ("All" before DEC-193).
pub const RETENTION: &str = "Raw samples 30 days, 1-minute rollups 365 days; hourly rollups, label rollups, events, \
     sessions and inventory snapshots are kept";

/// The Retention row: the service's history choice (#87), else [`RETENTION`].
fn retention(model: &crate::ui::model::Model) -> String {
    match &model.settings {
        Some(Ok(s)) if model.is_connected() => super::recording::tiers_text(s.choice),
        _ => RETENTION.to_owned(),
    }
}

/// The data folder line: the service's fixed folder, or why the window does not know it.
fn data_folder(endpoint: Option<&Endpoint>) -> String {
    match endpoint {
        None => "None (recorded trace)".to_owned(),
        Some(e) if *e == Endpoint::service() => {
            format!("{SERVICE_DATA_DIR} (the installed service's)")
        }
        Some(_) => "The console host's --data-dir (the pipe does not report it)".to_owned(),
    }
}

/// The service's line: its build and protocol from the connection's `HelloAck`.
fn service_version(model: &crate::ui::model::Model) -> String {
    match &model.connection {
        Connection::Connected { ack, .. } => format!(
            "Perfy service, build {}, protocol {}",
            perfy_model::sanitize::text(ack.build_id.as_str(), 64),
            ack.proto_version
        ),
        Connection::Connecting => "Connecting".to_owned(),
        Connection::Disconnected { .. } => "Not connected".to_owned(),
    }
}

/// About (UIR-35, UIF-49): both versions and protocols, the data folder, the retention and the database size; the
/// copyright and licence notices with the Licence button (DEC-155).
fn about(ui: &mut egui::Ui, app: &App) {
    let _ = row(
        ui,
        "This window",
        "Window version",
        &format!(
            "Perfy {}, build {}, protocol {}",
            perfy_model::build::version_text(),
            perfy_ipc::BUILD_ID,
            perfy_wire::ui::PROTO_VERSION
        ),
    );
    let _ = row(
        ui,
        "Service",
        "Service version",
        &service_version(&app.model),
    );
    let _ = row(
        ui,
        "Data folder",
        "Data folder",
        &data_folder(app.endpoint.as_ref()),
    );
    let _ = row(ui, "Retention", "Retention", &retention(&app.model));
    let size = app
        .model
        .diagnostics
        .as_ref()
        .filter(|d| d.db_bytes > 0)
        .map_or_else(
            || "\u{2013}".to_owned(),
            |d| {
                app.profile
                    .storage_size(d.db_bytes.saturating_add(d.wal_bytes))
            },
        );
    let _ = row(ui, "Database size", "Database size", &size);
    let _ = row(ui, "Copyright", "Copyright", crate::ui::licence::COPYRIGHT);
    let _ = widgets::named_value(ui, "Licence notice", crate::ui::licence::NOTICE, false);
    licence(ui);
    ui.label(THIRD_PARTY);
    font_licences(ui);
    ui.label("Perfy makes no network connection; all data stays on this computer.");
    changelog(ui);
}

/// The third-party line of About.
pub const THIRD_PARTY: &str = "Third-party notices: egui and eframe (MIT or Apache-2.0); egui's bundled fonts under \
     OFL-1.1 and Ubuntu-font-1.0; the Inter font, Copyright 2016 The Inter Project Authors, under OFL-1.1; the \
     Lucide icons, Copyright 2026 Lucide Icons and Contributors, under ISC, those derived from Feather Copyright \
     2013-present Cole Bemis under MIT; clipboard-win and error-code under BSL-1.0.";

/// The button that shows the licence texts of the embedded fonts.
pub const FONT_LICENCES: &str = "Font licences";

/// The Font licences button of About and, once opened, the licence texts of Inter and Lucide compiled into the
/// window (DEC-174: the OFL and the ISC licence ask that their texts accompany the fonts). One named value per
/// paragraph, `Font licence paragraph <n>`.
fn font_licences(ui: &mut egui::Ui) {
    let key = egui::Id::new("perfy-settings-font-licences-open");
    let open = ui.ctx().data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
    let button = ui
        .button(if open {
            "Hide font licences"
        } else {
            FONT_LICENCES
        })
        .on_hover_text("The licence texts of the Inter font and the Lucide icons");
    let open = if button.clicked() { !open } else { open };
    ui.ctx().data_mut(|d| d.insert_temp(key, open));
    if !open {
        return;
    }
    for (n, p) in font_licence_paragraphs().iter().enumerate() {
        ui.add_space(4.0);
        let name = format!("Font licence paragraph {}", n + 1);
        let _ = widgets::named_value(ui, &name, p, false);
    }
}

/// The paragraphs of the two font licences, Inter's first: blank-line separated blocks with their lines joined.
pub fn font_licence_paragraphs() -> Vec<String> {
    [
        crate::ui::fonts::INTER_LICENCE,
        crate::ui::fonts::LUCIDE_LICENCE,
    ]
    .iter()
    .flat_map(|text| text.split("\n\n"))
    .map(|block| {
        block
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    })
    .filter(|p| !p.is_empty())
    .collect()
}

/// The Licence button of About and, once opened, the licence compiled into the window (DEC-155): the full text of
/// the GNU General Public License, version 3. Open or closed is kept in egui's memory for the session, as for the
/// changelog.
fn licence(ui: &mut egui::Ui) {
    let key = egui::Id::new("perfy-settings-licence-open");
    let open = ui.ctx().data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
    let button = ui
        .button(if open { "Hide licence" } else { "Licence" })
        .on_hover_text("The full text of the GNU General Public License, version 3");
    let open = if button.clicked() { !open } else { open };
    ui.ctx().data_mut(|d| d.insert_temp(key, open));
    if !open {
        return;
    }
    licence_text(ui, crate::ui::licence::compiled());
}

/// The paragraphs of the opened licence: one named value per paragraph, headings strong, indented items indented.
pub fn licence_text(ui: &mut egui::Ui, paragraphs: &[crate::ui::licence::Paragraph]) {
    use crate::ui::licence::Kind;
    if paragraphs.is_empty() {
        let _ = row(ui, "Licence text", "Licence text", "Not in this build");
    }
    for (n, p) in paragraphs.iter().enumerate() {
        ui.add_space(4.0);
        let name = format!("Licence paragraph {}", n + 1);
        let _ = match p.kind {
            Kind::Heading => widgets::named_value(ui, &name, &p.text, true),
            Kind::Item => {
                ui.indent(&name, |ui| widgets::named_value(ui, &name, &p.text, false))
                    .inner
            }
            Kind::Plain => widgets::named_value(ui, &name, &p.text, false),
        };
    }
}

/// The Changelog button of About and, once opened, the changelog compiled into the window (item 27): the main
/// changes per release, newest first, in plain words. Open or closed is kept in egui's memory for the session.
fn changelog(ui: &mut egui::Ui) {
    let key = egui::Id::new("perfy-settings-changelog-open");
    let open = ui.ctx().data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
    let button = ui
        .button(if open { "Hide changelog" } else { "Changelog" })
        .on_hover_text("What changed in each release of Perfy");
    let open = if button.clicked() { !open } else { open };
    ui.ctx().data_mut(|d| d.insert_temp(key, open));
    if !open {
        return;
    }
    changelog_entries(ui, &crate::ui::changelog::entries());
}

/// The entries of the opened changelog: one named value per entry heading and per change.
pub fn changelog_entries(ui: &mut egui::Ui, entries: &[crate::ui::changelog::Entry]) {
    if entries.is_empty() {
        let _ = row(ui, "Changelog", "Changelog", "No entries in this build");
    }
    for (n, entry) in entries.iter().enumerate() {
        ui.add_space(4.0);
        let name = format!("Changelog entry {}", n + 1);
        widgets::named_value(ui, &name, &entry.heading(), true);
        if let Some(summary) = &entry.summary {
            ui.label(RichText::new(summary).weak());
        }
        for (i, bullet) in entry.bullets.iter().enumerate() {
            widgets::named_value(
                ui,
                &format!("{name} item {}", i + 1),
                &format!("\u{2022} {bullet}"),
                false,
            );
        }
    }
}

/// Where the preferences are saved, or why they are not (UIF-68, BC-132: one note per cause).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveCause {
    /// In `%APPDATA%\Perfy\ui.toml`.
    Saved,
    /// `%APPDATA%` is a roaming profile folder on a network share or a mapped network drive, which Perfy never
    /// opens (BC-74).
    NetworkProfile,
    /// `%APPDATA%` is not set, not text, or not an absolute local folder.
    NoLocalProfile,
    /// The window was started without a store: a test or screenshot session.
    Session,
}

/// The cause of [`PrefsStore::user_default`]'s answer, from the same inputs: whether the window has a store, the
/// `APPDATA` folder and the local-path check.
///
/// [`PrefsStore::user_default`]: crate::ui::prefs::PrefsStore::user_default
pub fn save_cause(
    store: bool,
    appdata: Option<&std::ffi::OsStr>,
    local: impl Fn(&str) -> Result<(), perfy_win::netpath::NotLocal>,
) -> SaveCause {
    use perfy_win::netpath::NotLocal;
    if store {
        return SaveCause::Saved;
    }
    match appdata.and_then(std::ffi::OsStr::to_str).map(local) {
        None => SaveCause::NoLocalProfile,
        Some(Err(NotLocal::Unc | NotLocal::RemoteDrive(_))) => SaveCause::NetworkProfile,
        Some(Err(_)) => SaveCause::NoLocalProfile,
        Some(Ok(())) => SaveCause::Session,
    }
}

/// The save note of a cause.
pub fn save_note(cause: SaveCause) -> &'static str {
    match cause {
        SaveCause::Saved => r"Saved per user in %APPDATA%\Perfy\ui.toml",
        SaveCause::NetworkProfile => {
            "Not saved: your roaming profile folder (%APPDATA%) is on a network share, which Perfy never opens; the \
             choices last until the window closes"
        }
        SaveCause::NoLocalProfile => {
            "Not saved: your profile folder (%APPDATA%) is not set or not a local folder; the choices last until \
             the window closes"
        }
        SaveCause::Session => "Not saved (test or screenshot session)",
    }
}

/// Width of the key column of the Settings rows, in points.
const KEY_WIDTH: f32 = 180.0;

/// One "key: value" row whose value wraps in the width left by a key column of fixed width, so that a long pipe
/// name or owner SID never widens the page (BC-137). `name` is the value's accessible name.
fn row(ui: &mut egui::Ui, key: &str, name: &str, value: &str) -> egui::Response {
    let width = ui.available_width();
    let gap = ui.spacing().item_spacing.x;
    let key_width = KEY_WIDTH.min(width * 0.4);
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(key_width - gap, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(key_width - gap);
                ui.label(key);
            },
        );
        let value_width = (width - key_width - gap).max(0.0);
        ui.allocate_ui_with_layout(
            egui::vec2(value_width, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(value_width);
                widgets::named_value(ui, name, value, false)
            },
        )
        .inner
    })
    .inner
}

/// The diagnostics line of the live frames the window dropped behind the live data on this connection (UIR-09,
/// until the Perfy health card of UIR-34).
fn dropped_frames(count: u64) -> String {
    match count {
        0 => "No live frame dropped on this connection".to_owned(),
        n => format!("{n} live frames dropped on this connection (the window fell behind)"),
    }
}

fn connection(ui: &mut egui::Ui, app: &mut App) {
    widgets::card(ui, "Connection", |ui| {
        let (pipe, check) = match &app.endpoint {
            Some(e) => {
                let owner = match &e.check.owner {
                    ExpectedOwner::CurrentUser => "owned by the current user".to_owned(),
                    ExpectedOwner::Sid(sid) if sid == perfy_ipc::sddl::PERFY_SERVICE => {
                        "owned by NT SERVICE\\Perfy".to_owned()
                    }
                    ExpectedOwner::Sid(sid) => format!("owned by {sid}"),
                };
                let pid = match &e.check.pid {
                    ServerPid::Any => String::new(),
                    ServerPid::Is(p) => format!(", process {p}"),
                    ServerPid::Service(s) => format!(", served by the {s} service's process"),
                };
                (e.name.clone(), format!("{owner}{pid}"))
            }
            None => ("none (recorded trace)".to_owned(), "\u{2013}".to_owned()),
        };
        let _ = row(ui, "Pipe", "Pipe", &pipe);
        let _ = row(ui, "Server check", "Server check", &check);
        if ui.button("Reconnect").clicked() {
            app.send(Command::Reconnect);
        }
        if app.reconnector.is_some() {
            ui.separator();
            ui.label(RichText::new("Developer (debug build only)").strong());
            ui.horizontal(|ui| {
                ui.label("Console-host pipe:");
                ui.add(
                    egui::TextEdit::singleline(&mut app.dev_pipe)
                        .hint_text("perfy-dev-<pid>-<hex> or perfy-test-<uuid>")
                        .desired_width(320.0),
                );
                if ui.button("Connect").clicked() {
                    match Endpoint::console(app.dev_pipe.trim()) {
                        Ok(endpoint) => {
                            app.dev_pipe_note = None;
                            app.switch_feed(endpoint);
                        }
                        Err(e) => app.dev_pipe_note = Some(e),
                    }
                }
            });
            if let Some(note) = &app.dev_pipe_note {
                widgets::named_value(ui, "Developer pipe error", note, false);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_win::netpath::NotLocal;
    use std::ffi::OsStr;

    /// UIF-68 (BC-132): "Not saved (test or screenshot session)" was also shown when the roaming profile folder is
    /// on a network share. Each cause has its own note.
    #[test]
    fn each_cause_of_unsaved_preferences_has_its_own_note() {
        let local = |_: &str| Ok(());
        let unc = |_: &str| Err(NotLocal::Unc);
        let mapped = |_: &str| Err(NotLocal::RemoteDrive('Z'));
        let relative = |_: &str| Err(NotLocal::Relative);
        let roaming = Some(OsStr::new(r"\\server\profiles\user\AppData\Roaming"));
        assert_eq!(save_cause(true, roaming, unc), SaveCause::Saved);
        assert_eq!(save_cause(false, roaming, unc), SaveCause::NetworkProfile);
        assert_eq!(
            save_cause(false, Some(OsStr::new(r"Z:\Roaming")), mapped),
            SaveCause::NetworkProfile
        );
        assert_eq!(
            save_cause(false, Some(OsStr::new("Roaming")), relative),
            SaveCause::NoLocalProfile
        );
        assert_eq!(save_cause(false, None, local), SaveCause::NoLocalProfile);
        assert_eq!(
            save_cause(
                false,
                Some(OsStr::new(r"D:\Profile\AppData\Roaming")),
                local
            ),
            SaveCause::Session
        );
        let notes = [
            SaveCause::Saved,
            SaveCause::NetworkProfile,
            SaveCause::NoLocalProfile,
            SaveCause::Session,
        ]
        .map(save_note);
        for (i, a) in notes.iter().enumerate() {
            assert!(notes[i + 1..].iter().all(|b| a != b), "{a}");
        }
        assert!(save_note(SaveCause::NetworkProfile).contains("network share"));
    }

    /// LB-17: the list of display units names every symbol the formats can write for a clock and a network rate
    /// (a GPU clock below 1 GHz reads in MHz, a quiet link in bit/s), as whole words of the line.
    #[test]
    fn the_units_list_names_every_symbol_the_formats_write() {
        use crate::ui::format::scale_value;
        use perfy_model::units::Unit;
        let words = |what: &str| -> Vec<&'static str> {
            UNITS
                .iter()
                .find(|(w, _)| *w == what)
                .map(|(_, line)| {
                    line.split(|c: char| c == ',' || c.is_whitespace() || c == '(' || c == ')')
                        .filter(|w| !w.is_empty())
                        .collect()
                })
                .unwrap_or_default()
        };
        let clock = words("Clock");
        for hz in [4.0e7, 5.0e9] {
            let symbol = scale_value(Unit::Hertz, "gpu.clock", hz).symbol;
            assert!(clock.contains(&symbol), "{symbol} is not in {clock:?}");
        }
        let network = words("Network throughput");
        for bytes in [1.0, 1.0e3, 1.0e6, 1.0e8] {
            let symbol = scale_value(Unit::BytePerSecond, "net.rx", bytes).symbol;
            assert!(network.contains(&symbol), "{symbol} is not in {network:?}");
        }
    }

    /// The cause follows the store's own rule: the store exists exactly when the folder is local.
    #[test]
    fn the_cause_follows_the_store_rule() {
        use crate::ui::prefs::PrefsStore;
        type Check = fn(&str) -> Result<(), NotLocal>;
        let cases: [(&str, Check); 2] = [
            (r"\\server\share", |_| Err(NotLocal::Unc)),
            (r"C:\Roaming", |_| Ok(())),
        ];
        for (dir, check) in cases {
            let store = PrefsStore::user_default_with(Some(OsStr::new(dir)), check).is_some();
            let cause = save_cause(false, Some(OsStr::new(dir)), check);
            assert_eq!(store, cause == SaveCause::Session, "{dir}");
        }
    }

    /// UIR-35, LUI-62: the times row names the zone as Windows Settings does, with the offset of the moment.
    #[test]
    fn the_times_line_names_the_zone_and_its_offset() {
        let p = FormatProfile::user_custom();
        let summer = Timestamp::from_secs(1_791_115_200);
        assert_eq!(
            times_line(&p, false, "W. Europe Standard Time", summer),
            "Local: Amsterdam, Berlin, Bern, Rome, Stockholm, Vienna (UTC+02:00)"
        );
        let winter = Timestamp::from_secs(1_791_115_200 + 60 * 86_400);
        assert!(times_line(&p, false, "W. Europe Standard Time", winter).ends_with("(UTC+01:00)"));
        assert!(times_line(&p, true, "UTC", summer).contains("not in Perfy's table"));
    }

    /// Every display name belongs to a zone of the compiled-in table, and an unknown zone keeps its Windows name.
    #[test]
    fn every_zone_name_is_a_known_zone() {
        for (id, _) in ZONE_NAMES {
            assert!(
                !crate::ui::tz::TimeZone::by_windows_name(id).fallback,
                "{id}"
            );
        }
        assert_eq!(
            zone_display_name("Nowhere Standard Time"),
            "Nowhere Standard Time"
        );
    }

    /// The fixed facts About states are those of the collector and the storage design.
    #[test]
    fn the_data_folder_and_retention_match_the_collector_and_the_design() {
        let layout = include_str!("../../../../perfy-collector/src/layout.rs");
        assert!(
            layout.contains(&format!("{SERVICE_DATA_DIR}\\perfy.db")),
            "the service's database lies in {SERVICE_DATA_DIR}"
        );
        let storage = include_str!("../../../../../docs/design/storage.md");
        for row in [
            "| raw chunks and process blocks | 30 days,",
            "| L1 rollups | 365 days |",
            "| L2 rollups, process aggregates and image names, label rollups, events, episodes, sessions, \
             inventory snapshots | forever |",
        ] {
            assert!(storage.contains(row), "{row}");
        }
        assert!(RETENTION.contains("30 days") && RETENTION.contains("365 days"));
        assert_eq!(data_folder(None), "None (recorded trace)");
        assert!(data_folder(Some(&Endpoint::service())).starts_with(SERVICE_DATA_DIR));
    }
}
