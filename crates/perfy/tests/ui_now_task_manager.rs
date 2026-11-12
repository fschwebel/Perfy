//! NOW-TASK-MANAGER: the Processes card of Now ends with "Open Task Manager", which opens Windows Task Manager
//! through the window's local actions (`Local::open_task_manager`; injected here: no test starts a program), and
//! says why when it did not open. Driven through AccessKit on this machine's trace, in both themes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use egui_kittest::kittest::Queryable;
use perfy::ui::local::FixedLocal;
use perfy::ui::pages::now::{OPEN_TASK_MANAGER, TASK_MANAGER_NOTE};
use perfy::ui::source::session::InlineFeed;
use std::sync::atomic::Ordering;

fn now(look: Look, local: FixedLocal) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let mut h = harness(app_with_local(
        Box::new(InlineFeed::new(trace_source())),
        look,
        Box::new(local),
    ));
    h.run();
    h
}

/// Scrolls to the button, as a user does (the Processes card is the last of the page), and clicks it.
fn click_open(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) {
    h.get_by_label(OPEN_TASK_MANAGER).scroll_to_me();
    h.run();
    h.get_by_label(OPEN_TASK_MANAGER).click();
    h.run();
}

#[test]
fn the_processes_card_opens_task_manager() {
    for look in [DARK, LIGHT] {
        let local = FixedLocal::default();
        let opened = local.task_managers();
        let mut h = now(look, local);
        assert_eq!(opened.load(Ordering::SeqCst), 0, "opened before a click");
        click_open(&mut h);
        assert_eq!(opened.load(Ordering::SeqCst), 1);
        assert!(
            h.query_all_by_label(TASK_MANAGER_NOTE).next().is_none(),
            "a note after an opening that worked"
        );
    }
}

#[test]
fn a_task_manager_that_did_not_open_says_why() {
    let mut local = FixedLocal::default();
    local.task_manager = Err("The system cannot find the file specified. (os error 2)".to_owned());
    let mut h = now(DARK, local);
    click_open(&mut h);
    assert_eq!(
        value_of(&h, TASK_MANAGER_NOTE),
        "Task Manager did not open: The system cannot find the file specified. (os error 2)"
    );
}
