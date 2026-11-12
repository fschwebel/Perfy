//! 211c (DEC-194): Settings' Installation card has a Change components button that opens Perfy's setup elevated
//! through the window's local actions (`Local::change_components`; injected here: no test starts a program or asks
//! for an approval), and says what happened: approval asked, setup open, approval declined, Perfy not installed by
//! its setup. Driven through AccessKit on this machine's trace, in both themes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use egui_kittest::kittest::Queryable;
use perfy::ui::app::{CHANGE_COMPONENTS_ASKED, CHANGE_COMPONENTS_OPEN};
use perfy::ui::local::{FixedLocal, SETUP_DECLINED, SETUP_NOT_INSTALLED};
use perfy::ui::pages::settings::{
    CHANGE_COMPONENTS, CHANGE_COMPONENTS_LINE, CHANGE_COMPONENTS_NOTE,
};
use perfy::ui::source::session::InlineFeed;
use std::sync::atomic::Ordering;

fn settings(look: Look, local: FixedLocal) -> egui_kittest::Harness<'static, perfy::ui::app::App> {
    let mut h = harness(app_with_local(
        Box::new(InlineFeed::new(trace_source())),
        look,
        Box::new(local),
    ));
    h.run();
    open(&mut h, "Settings");
    h
}

fn click_change(h: &mut egui_kittest::Harness<'static, perfy::ui::app::App>) {
    h.get_by_label(CHANGE_COMPONENTS).scroll_to_me();
    h.run();
    h.get_by_label(CHANGE_COMPONENTS).click();
    h.run();
}

#[test]
fn change_components_opens_the_setup_after_the_approval() {
    for look in [DARK, LIGHT] {
        let mut local = FixedLocal::default();
        local.change_outcome = None;
        let changes = local.changes();
        let mut h = settings(look, local);
        assert!(
            h.query_by_label(CHANGE_COMPONENTS_LINE).is_some(),
            "the line says what the button does"
        );
        assert_eq!(changes.load(Ordering::SeqCst), 0, "asked before a click");
        assert!(
            !has_value(&h, CHANGE_COMPONENTS_NOTE),
            "a note before a click"
        );
        click_change(&mut h);
        assert_eq!(changes.load(Ordering::SeqCst), 1);
        assert_eq!(
            value_of(&h, CHANGE_COMPONENTS_NOTE),
            CHANGE_COMPONENTS_ASKED
        );
        // A second click while the approval is awaited asks nothing more.
        click_change(&mut h);
        assert_eq!(changes.load(Ordering::SeqCst), 1);
    }
    let local = FixedLocal::default();
    let mut h = settings(DARK, local);
    click_change(&mut h);
    h.run();
    assert_eq!(value_of(&h, CHANGE_COMPONENTS_NOTE), CHANGE_COMPONENTS_OPEN);
}

#[test]
fn a_declined_approval_or_a_missing_product_says_why() {
    let mut local = FixedLocal::default();
    local.change_outcome = Some(Err(SETUP_DECLINED.to_owned()));
    let mut h = settings(DARK, local);
    click_change(&mut h);
    h.run();
    assert_eq!(
        value_of(&h, CHANGE_COMPONENTS_NOTE),
        format!("Perfy's setup did not open: {SETUP_DECLINED}")
    );
    let mut local = FixedLocal::default();
    local.change = Err(SETUP_NOT_INSTALLED.to_owned());
    let mut h = settings(LIGHT, local);
    click_change(&mut h);
    assert_eq!(
        value_of(&h, CHANGE_COMPONENTS_NOTE),
        format!("Perfy's setup did not open: {SETUP_NOT_INSTALLED}")
    );
}
