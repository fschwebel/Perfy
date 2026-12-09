//! Failure containment of the pages (AGENTS.md section 15, BC-760): a page that panics while it draws is caught at its
//! boundary, the window shows a short notice in its place and every other page, the side bar and the top line keep
//! working. The page is drawn again after a back-off (one second, doubling to [`MAX_RETRY_S`]) or when the user asks
//! ("Try again now"); a page that draws without a panic is forgiven.
//!
//! The caught message is bounded and made display-safe ([`perfy_model::sanitize`]), shown under the notice and
//! readable through [`PageFault`]; the panic hook still reports the panic on the console, if there is one.
//!
//! A part of a page can have a boundary of its own ([`Part`], item 298): the lanes item of Measurements fails alone,
//! with a notice in its place, while the charts of the page keep drawing. Its faults are kept by page and part
//! ([`Boundary`]), with the same back-off.

use crate::ui::format::with_unit;
use crate::ui::widgets;
use eframe::egui::{self, RichText};
use perfy_model::sanitize;
use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// The back-off after the first failure of a page, in seconds.
pub const FIRST_RETRY_S: f64 = 1.0;

/// The longest back-off, in seconds.
pub const MAX_RETRY_S: f64 = 30.0;

/// The most bytes of a caught message kept for the notice.
const MAX_MESSAGE: usize = 200;

/// The accessible name of the notice.
pub const NOTICE: &str = "Page failure notice";

/// The accessible name of the notice in place of a part of a page ([`Part`]).
pub const PART_NOTICE: &str = "Part failure notice";

/// A part of a page with a fault boundary of its own (item 298), or the whole page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// The whole page.
    Whole,
    /// The lanes item of Measurements' chart list (item 298, `pages::history::context`).
    HistoryLanes,
}

/// What a fault is kept under: a page and a part of it ([`Part::Whole`] for the page's own boundary).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Boundary {
    pub page: crate::ui::app::Page,
    pub part: Part,
}

impl From<crate::ui::app::Page> for Boundary {
    fn from(page: crate::ui::app::Page) -> Self {
        Boundary {
            page,
            part: Part::Whole,
        }
    }
}

/// What is known of a page that failed to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct PageFault {
    /// The panic message, bounded and display-safe.
    pub message: String,
    /// How many draws in a row failed.
    pub failures: u32,
    /// The window time (seconds, `egui::InputState::time`) at which the page is drawn again.
    retry_at: f64,
}

impl PageFault {
    /// Seconds until the page is drawn again at `now`; zero when it is due.
    pub fn retry_in(&self, now: f64) -> f64 {
        let wait = self.retry_at - now;
        if wait.is_finite() { wait.max(0.0) } else { 0.0 }
    }
}

/// The back-off after `failures` failures in a row, in seconds: one second, doubling, at most [`MAX_RETRY_S`].
pub fn backoff(failures: u32) -> f64 {
    let doublings = failures.saturating_sub(1).min(16);
    (FIRST_RETRY_S * f64::from(1_u32 << doublings)).min(MAX_RETRY_S)
}

/// The failed pages and parts of pages, by their boundary (a page alone is its whole page's boundary).
#[derive(Debug, Default)]
pub struct PageFaults(Vec<(Boundary, PageFault)>);

impl PageFaults {
    /// The fault of `at` (a page, or a part of one), whether or not it is due for a new attempt.
    pub fn get(&self, at: impl Into<Boundary>) -> Option<&PageFault> {
        let at = at.into();
        self.0.iter().find(|(b, _)| *b == at).map(|(_, f)| f)
    }

    /// The fault of `at` while its back-off runs at `now`.
    pub fn waiting(&self, at: impl Into<Boundary>, now: f64) -> Option<&PageFault> {
        self.get(at).filter(|f| f.retry_in(now) > 0.0)
    }

    /// Notes one more failure of `at` at `now`.
    pub fn record(&mut self, at: impl Into<Boundary>, now: f64, message: String) {
        let at = at.into();
        let now = if now.is_finite() { now } else { 0.0 };
        let failures = self.get(at).map_or(1, |f| f.failures.saturating_add(1));
        let fault = PageFault {
            message,
            failures,
            retry_at: now + backoff(failures),
        };
        match self.0.iter_mut().find(|(b, _)| *b == at) {
            Some((_, slot)) => *slot = fault,
            None => self.0.push((at, fault)),
        }
    }

    /// Forgets the fault of `at` (it drew without a panic).
    pub fn clear(&mut self, at: impl Into<Boundary>) {
        let at = at.into();
        self.0.retain(|(b, _)| *b != at);
    }

    /// Makes `at` due at once, keeping its count of failures.
    pub fn retry_now(&mut self, at: impl Into<Boundary>) {
        let at = at.into();
        if let Some((_, f)) = self.0.iter_mut().find(|(b, _)| *b == at) {
            f.retry_at = f64::NEG_INFINITY;
        }
    }

    /// Every fault on `page`: the page's own and those of its parts.
    pub fn on_page(&self, page: crate::ui::app::Page) -> Vec<(Part, &PageFault)> {
        self.0
            .iter()
            .filter(|(b, _)| b.page == page)
            .map(|(b, f)| (b.part, f))
            .collect()
    }
}

/// Runs `draw`; a panic is caught and returned as its bounded, display-safe message.
pub fn catch<R>(draw: impl FnOnce() -> R) -> Result<R, String> {
    catch_unwind(AssertUnwindSafe(draw)).map_err(|payload| message_of(payload.as_ref()))
}

fn message_of(payload: &(dyn Any + Send)) -> String {
    let raw = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".to_owned());
    sanitize::text(&raw, MAX_MESSAGE)
}

/// Draws the notice in place of the page `title`; returns whether "Try again now" was pressed.
pub fn notice(ui: &mut egui::Ui, title: &str, fault: &PageFault, now: f64) -> bool {
    notice_of(
        ui,
        (title, "The other pages keep working.", NOTICE),
        fault,
        now,
    )
}

/// Draws the notice in place of the part `title` of a page ([`Part`]), whose `rest` keeps working ("The charts keep
/// working."), named [`PART_NOTICE`]; returns whether "Try again now" was pressed.
pub fn part_notice(
    ui: &mut egui::Ui,
    title: &str,
    rest: &str,
    fault: &PageFault,
    now: f64,
) -> bool {
    notice_of(ui, (title, rest, PART_NOTICE), fault, now)
}

/// The notice in place of `title`, saying that `rest` keeps working, as one node named `name`.
fn notice_of(
    ui: &mut egui::Ui,
    (title, rest, name): (&str, &str, &str),
    fault: &PageFault,
    now: f64,
) -> bool {
    let wait = fault.retry_in(now).ceil();
    let again = if wait >= 1.0 {
        // Whole seconds, at most MAX_RETRY_S: the cast cannot truncate.
        format!(
            "Perfy tries again in {}.",
            with_unit(&format!("{wait:.0}"), "s")
        )
    } else {
        "Perfy is trying again.".to_owned()
    };
    let summary = format!(
        "{title} could not be drawn. {rest} {again} {}: {}",
        crate::ui::source_names::TECHNICAL_DETAIL,
        fault.message
    );
    let mut pressed = false;
    let shown = ui.vertical(|ui| {
        ui.horizontal(|ui| {
            widgets::dot(ui, widgets::error_colour(ui));
            ui.label(RichText::new(format!("{title} could not be drawn")).strong());
        });
        ui.label(rest);
        ui.label(RichText::new(again).weak());
        ui.label(
            RichText::new(format!(
                "{}: {}",
                crate::ui::source_names::TECHNICAL_DETAIL,
                fault.message
            ))
            .weak(),
        );
        if ui.button("Try again now").clicked() {
            pressed = true;
        }
    });
    // One node for the whole notice.
    ui.interact(
        shown.response.rect,
        ui.scope_id().with(("perfy-page-failure-notice", name)),
        egui::Sense::hover(),
    )
    .widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, name);
        info.current_text_value = Some(summary.clone());
        info
    });
    pressed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::app::Page;

    #[test]
    fn the_back_off_doubles_from_one_second_to_thirty() {
        let steps: Vec<f64> = (1..=8).map(backoff).collect();
        assert_eq!(steps, [1.0, 2.0, 4.0, 8.0, 16.0, 30.0, 30.0, 30.0]);
        assert_eq!(backoff(0), 1.0);
        assert_eq!(backoff(u32::MAX), 30.0);
    }

    #[test]
    fn a_caught_panic_gives_its_message_bounded_and_display_safe() {
        let text = catch(|| panic!("index {} out of range\u{1b}[31m", 7)).expect_err("panics");
        assert!(text.starts_with("index 7 out of range"), "{text}");
        assert!(!text.contains('\u{1b}'), "{text:?}");
        let long = catch(|| panic!("{}", "x".repeat(10_000))).expect_err("panics");
        assert!(long.len() <= MAX_MESSAGE + 8, "{}", long.len());
        let odd = catch(|| std::panic::panic_any(42_u8)).expect_err("panics");
        assert_eq!(odd, "no message");
    }

    #[test]
    fn a_draw_without_panic_returns_its_value() {
        assert_eq!(catch(|| 3), Ok(3));
    }

    #[test]
    fn a_page_waits_out_its_back_off_and_is_forgiven_by_a_good_draw() {
        let mut faults = PageFaults::default();
        assert!(faults.get(Page::Now).is_none());
        faults.record(Page::Now, 10.0, "boom".to_owned());
        assert!(faults.waiting(Page::Now, 10.5).is_some());
        assert!(faults.waiting(Page::Now, 11.0).is_none(), "due after 1 s");
        assert!(faults.waiting(Page::History, 10.5).is_none());
        faults.record(Page::Now, 11.0, "boom".to_owned());
        assert_eq!(faults.get(Page::Now).map(|f| f.failures), Some(2));
        assert!(
            faults.waiting(Page::Now, 12.5).is_some(),
            "2 s the second time"
        );
        faults.retry_now(Page::Now);
        assert!(faults.waiting(Page::Now, 11.0).is_none());
        faults.clear(Page::Now);
        assert!(faults.get(Page::Now).is_none());
    }

    /// Item 298: a part of a page keeps its own fault, back-off and forgiveness; the page's own boundary and the
    /// other pages are not affected.
    #[test]
    fn a_part_of_a_page_fails_alone() {
        let mut faults = PageFaults::default();
        let lanes = Boundary {
            page: Page::History,
            part: Part::HistoryLanes,
        };
        faults.record(lanes, 10.0, "boom".to_owned());
        assert!(faults.waiting(lanes, 10.5).is_some());
        assert!(faults.get(Page::History).is_none(), "the page draws");
        faults.record(Page::History, 10.0, "page".to_owned());
        faults.clear(Page::History);
        assert_eq!(faults.get(lanes).map(|f| f.failures), Some(1));
        faults.retry_now(lanes);
        assert!(faults.waiting(lanes, 10.5).is_none());
        faults.clear(lanes);
        assert!(faults.get(lanes).is_none());
    }

    #[test]
    fn a_non_finite_time_never_breaks_the_schedule() {
        let mut faults = PageFaults::default();
        faults.record(Page::Now, f64::NAN, "boom".to_owned());
        let fault = faults.get(Page::Now).expect("recorded").clone();
        assert!(fault.retry_in(f64::NAN).is_finite());
        assert!(fault.retry_in(f64::INFINITY).is_finite());
    }
}
