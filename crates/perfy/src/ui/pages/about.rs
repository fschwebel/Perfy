//! About (docs/design/ui.md §3.8, DEC-212): Perfy's own technical information, below Settings in the side bar.
//! In order: the versions and licence (both versions and protocols, the data folder, the retention, the copyright and licence notices with the licence text, DEC-155, and the changelog), Perfy health
//! (`super::health`), Perfy's own cost and the collector process, the agent of this session with its Start button,
//! the sources table (each source's status, reason, feeds and reads), the storage efficiency, the connection (the
//! pipe and Reconnect; debug builds add a developer setting to connect to a console-host pipe), the diagnostics
//! (live frames dropped) and the installation (Change components). The cards of the sources, the agent and Perfy's
//! cost are drawn by `super::sensors`, which keeps the shared derivations (`merged_sources`, `sources_summary`,
//! `collector_figures`); the versions, the connection and the installation moved here from Settings.

use crate::ui::app::App;
use crate::ui::model::Connection;
use crate::ui::source::Command;
use crate::ui::source::pipe::Endpoint;
use crate::ui::widgets;
use eframe::egui::{self, RichText};
use perfy_ipc::client::{ExpectedOwner, ServerPid};

use super::settings::row;

/// The title of the card of both versions and the licence.
pub const VERSIONS: &str = "Version and licence";

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    ui.heading("About");
    super::sensors::page_card(ui, VERSIONS, |ui| about(ui, app));
    ui.add_space(8.0);
    super::sensors::about_cards(ui, app);
    connection(ui, app);
    ui.add_space(8.0);
    super::sensors::page_card(ui, "Diagnostics", |ui| {
        let _ = row(
            ui,
            SKIPPED_UPDATES,
            SKIPPED_UPDATES,
            &dropped_frames(app.model.lagged_frames),
        );
    });
    ui.add_space(8.0);
    super::sensors::page_card(ui, "Installation", |ui| installation(ui, app));
}

/// The Diagnostics row of the live updates the window skipped (item 623, R-B-19: "Frames dropped" named the pipe's
/// messages, not the frames of Frame timing).
pub const SKIPPED_UPDATES: &str = "Live updates skipped";

/// About's button that opens Perfy's setup elevated (211c, DEC-194), and the line under it.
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

/// The installed service's data folder (`perfy-collector` `layout::PROGRAMDATA_ROOT` + `data`).
pub const SERVICE_DATA_DIR: &str = r"C:\ProgramData\Perfy\data";

/// The retention of a service that does not serve the history settings (storage.md §10; `retention_days` is refused
/// by the collector's configuration): the default choice of #87, Keep summaries ("All" before DEC-193), in the tier
/// names of DEC-198 (item 623, R-B-03).
pub const RETENTION: &str = "Per-second data 1 month, minute summaries 1 year, hourly summaries and events kept; \
     inventory snapshots are kept";

/// The Retention row: the service's history choice (#87); [`RETENTION`] for a service (or a trace) that does not
/// serve the history settings; else that it is not known. Item 447: the default choice was shown while
/// disconnected, before the settings arrived and after a failed request, untrue on a PC whose history size is 1 day.
fn retention(model: &crate::ui::model::Model) -> String {
    match &model.settings {
        _ if !model.is_connected() => NOT_KNOWN_DISCONNECTED.to_owned(),
        Some(Ok(s)) => super::recording::tiers_text(s.choice),
        Some(Err(e)) if e.kind == crate::ui::source::ErrorKind::Unsupported => RETENTION.to_owned(),
        Some(Err(_)) => NOT_KNOWN_FAILED.to_owned(),
        None => NOT_KNOWN_YET.to_owned(),
    }
}

/// The Retention row while the window has no connection.
pub const NOT_KNOWN_DISCONNECTED: &str = "Not known while the service is not connected";

/// The Retention row before the service's settings arrive.
pub const NOT_KNOWN_YET: &str = "Not known yet: the service's history settings have not arrived";

/// The Retention row when the service could not give its settings (Settings, History and recording says why).
pub const NOT_KNOWN_FAILED: &str = "Not known: the service did not give its history settings (Settings, History and recording says why)";

/// The data folder line: the service's fixed folder, or why the window does not know it.
fn data_folder(endpoint: Option<&Endpoint>) -> String {
    match endpoint {
        None => "None (recorded trace)".to_owned(),
        Some(e) if *e == Endpoint::service() => {
            format!("{SERVICE_DATA_DIR} (the installed service's)")
        }
        // Item 623 (R-B-19): the folder in words, not the option's name alone.
        Some(_) => {
            "The data folder the console host was started with (the console host does not report it)".to_owned()
        }
    }
}

/// The service's line: its build and protocol from the connection's `HelloAck`; "Console host" for a console
/// host's pipe (item 623, R-B-13).
fn service_version(model: &crate::ui::model::Model, endpoint: Option<&Endpoint>) -> String {
    match &model.connection {
        Connection::Connected { ack, .. } => format!(
            "{}, build {}, protocol {}",
            crate::ui::app::server_name(endpoint),
            perfy_model::sanitize::text(ack.build_id.as_str(), 64),
            ack.proto_version
        ),
        Connection::Connecting => "Connecting".to_owned(),
        Connection::Disconnected { .. } => "Not connected".to_owned(),
    }
}

/// The versions and licence (UIR-35, UIF-49): both versions and protocols, the data folder and the retention; the
/// copyright and licence notices with the Licence button (DEC-155). The database size is the Storage card's, on the
/// same page (LUI-48: one size per page).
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
        &service_version(&app.model, app.endpoint.as_ref()),
    );
    let _ = row(
        ui,
        "Data folder",
        "Data folder",
        &data_folder(app.endpoint.as_ref()),
    );
    let _ = row(ui, "Retention", "Retention", &retention(&app.model));
    let _ = row(ui, "Copyright", "Copyright", crate::ui::licence::COPYRIGHT);
    let _ = widgets::named_value(ui, "Licence notice", crate::ui::licence::NOTICE, false);
    licence(ui);
    ui.label(THIRD_PARTY);
    third_party(ui);
    font_licences(ui);
    ui.label("Perfy makes no network connection; all data stays on this computer.");
    changelog(ui);
}

/// The third-party line of About.
pub const THIRD_PARTY: &str = "Perfy contains libraries and fonts made by other people. The Third-party notices \
     button below names each of them, with its copyright and its licence. Fonts: Inter, Copyright 2016 The Inter \
     Project Authors, under OFL-1.1; the Lucide icons, Copyright 2026 Lucide Icons and Contributors, under ISC, \
     those derived from Feather Copyright 2013-present Cole Bemis under MIT; egui's bundled fonts under OFL-1.1, \
     Ubuntu-font-1.0 and MIT.";

/// The button that shows the notices of everything Perfy contains.
pub const THIRD_PARTY_NOTICES: &str = "Third-party notices";

/// The Third-party notices button of About and, once opened, the notices compiled into the window (item 713): every
/// library, font and other work the package contains, with its copyright lines and the text of its licence. Open or
/// closed is kept in egui's memory for the session, as for the licence.
fn third_party(ui: &mut egui::Ui) {
    let key = egui::Id::unique("perfy-about-notices-open");
    let open = ui.ctx().data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
    let button = ui
        .button(if open {
            "Hide third-party notices"
        } else {
            THIRD_PARTY_NOTICES
        })
        .on_hover_text(
            "The libraries, fonts and other works that Perfy contains, with their copyright and licence texts",
        );
    let open = if button.clicked() { !open } else { open };
    ui.ctx().data_mut(|d| d.insert_temp(key, open));
    if open {
        ui.add_space(4.0);
        crate::ui::notices::draw(ui, crate::ui::notices::compiled());
    }
}

/// The button that shows the licence texts of the embedded fonts.
pub const FONT_LICENCES: &str = "Font licences";

/// The Font licences button of About and, once opened, the licence texts of Inter and Lucide compiled into the
/// window (DEC-174: the OFL and the ISC licence ask that their texts accompany the fonts). One named value per
/// paragraph, `Font licence paragraph <n>`.
fn font_licences(ui: &mut egui::Ui) {
    let key = egui::Id::unique("perfy-settings-font-licences-open");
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
    let key = egui::Id::unique("perfy-settings-licence-open");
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
    let key = egui::Id::unique("perfy-settings-changelog-open");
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

/// The diagnostics line of the live updates the window skipped behind the live data on this connection (UIR-09,
/// until the Perfy health card of UIR-34; the pipe's live frames, worded for the reader since item 623).
fn dropped_frames(count: u64) -> String {
    match count {
        0 => "None on this connection".to_owned(),
        n => format!(
            "{} on this connection (the window fell behind)",
            crate::ui::glossary::counted(n, "live update", "live updates")
        ),
    }
}

fn connection(ui: &mut egui::Ui, app: &mut App) {
    super::sensors::page_card(ui, "Connection", |ui| {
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
                // Item 623 (R-B-20): the field carries its caption's name, as UIR-36 asks of every text box.
                let caption = ui.label("Console-host pipe:");
                ui.add(
                    crate::ui::widgets::text_field(&mut app.dev_pipe)
                        .hint_text("perfy-dev-<pid>-<hex> or perfy-test-<uuid>")
                        .desired_width(320.0),
                )
                .labelled_by(caption.id);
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

    /// Item 447 (BC-3260): the default history size only for a source that does not serve the settings; otherwise
    /// "not known" while disconnected, before the answer and after a failed request.
    #[test]
    fn the_retention_row_is_not_the_default_while_the_settings_are_unknown() {
        use crate::ui::model::Model;
        use crate::ui::source::{ErrorKind, Event, SourceError};
        let mut m = Model::default();
        assert_eq!(retention(&m), NOT_KNOWN_DISCONNECTED);
        m.apply(Event::Connected {
            ack: perfy_wire::ui::HelloAck {
                proto_version: perfy_wire::ui::PROTO_VERSION,
                build_id: perfy_wire::ui::BuildId::new(perfy_wire::BUILD_ID).expect("valid"),
            },
            description: "test".to_owned(),
        });
        assert_eq!(retention(&m), NOT_KNOWN_YET);
        m.settings = Some(Err(SourceError::new(ErrorKind::Server, "busy")));
        assert_eq!(retention(&m), NOT_KNOWN_FAILED);
        m.settings = Some(Err(SourceError::new(ErrorKind::Unsupported, "older")));
        assert_eq!(
            retention(&m),
            RETENTION,
            "an older service keeps its fixed default"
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
        // Item 623 (R-B-03): the older service's line is the default choice's, as Settings words it.
        let default =
            super::super::recording::tiers_text(perfy_model::retention::Choice::KeepSummaries);
        assert_eq!(
            Some(RETENTION.to_lowercase().as_str()),
            default
                .split_once(": ")
                .map(|(_, kept)| kept.to_lowercase())
                .as_deref()
        );
        assert_eq!(data_folder(None), "None (recorded trace)");
        assert!(data_folder(Some(&Endpoint::service())).starts_with(SERVICE_DATA_DIR));
    }

    /// Item 735 (BC-4003): the setup's two texts for a user who is not an administrator (the maintenance page and one
    /// refusal) show only where User Account Control is off. Change components asks nobody for an approval there and
    /// opens the same page again, so they name an administrator's account and Settings, and never this button.
    #[test]
    fn the_setups_texts_for_a_standard_user_name_a_way_that_works() {
        let wxs = include_str!("../../../../../installer/perfy.wxs");
        let way = "Sign in to Windows with an administrator account, open Settings &gt; Apps &gt; Installed apps, \
                   find Perfy and choose Modify.";
        assert_eq!(wxs.matches(way).count(), 2);
        let wrong: Vec<&str> = wxs
            .lines()
            .filter(|l| l.contains(&format!("click {CHANGE_COMPONENTS}")))
            .collect();
        assert_eq!(wrong, Vec::<&str>::new());
    }
}
