//! The pages of milestones M5 and M7b (docs/design/ui.md §3), Timeline (UIR-40, wire v3), Sessions & events (wire
//! v4) and Components (D15).

pub mod about;
pub mod advice;
pub mod compare;
pub mod components;
pub mod health;
pub mod history;
pub mod learn;
pub mod now;
pub mod recording;
pub mod sensors;
pub mod sessions;
pub mod settings;
pub mod support;
pub mod timeline;

use crate::ui::app::{App, Page};
use eframe::egui;

/// Draws `page` into `ui`: the dispatch of the window, one function per page (BC-760: the caller catches a panic
/// of the page at this boundary).
pub fn show_page(ui: &mut egui::Ui, app: &mut App, page: Page) {
    match page {
        Page::Now => now::show(ui, app),
        Page::History => history::show(ui, app),
        Page::Timeline => timeline::show(ui, app),
        Page::Compare => compare::show(ui, app),
        Page::Components => components::show(ui, app),
        Page::Advice => advice::show(ui, app),
        Page::About => about::show(ui, app),
        Page::Learn => learn::show(ui, app),
        Page::Settings => settings::show(ui, app),
        Page::Sessions => sessions::show(ui, app),
    }
}
