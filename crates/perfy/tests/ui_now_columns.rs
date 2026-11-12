//! NOW-COLUMNS (BC-2912): the number of card columns of Now depends on the page width alone
//! (`perfy::ui::pages::now::per_row`), two at most (DEC-179). Widening the window step by step and narrowing it
//! again gives the same columns at each width, a wider window never has fewer, and at every width each card fits
//! its column (an overflowing card is wider than the others, whose frames fill their columns). Driven through the
//! real Now page with the committed trace (the development PC) and the fixture, in both themes. Every card and tile
//! ends inside the window at every width.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use perfy::ui::app::App;

const CARDS: [&str; 6] = ["CPU", "GPU", "Memory", "Frame timing", "Disks", "Network"];

/// The titles of the strip's tiles that lead to a card (`tile::open_name`).
const TILES: [&str; 6] = ["CPU", "GPU", "Memory", "Frames", "Storage", "Network"];

/// What one width gave: the number of columns (distinct left edges of the cards), the widths of the cards and the
/// right edges of the cards and tiles.
struct Seen {
    width: f32,
    columns: usize,
    cards: Vec<(&'static str, f32)>,
    rights: Vec<(String, f32)>,
}

fn look_at(h: &mut Harness<'static, App>, width: f32) -> Seen {
    h.set_size(egui::vec2(width, 3000.0));
    h.run();
    let mut lefts: Vec<f32> = Vec::new();
    let mut cards = Vec::new();
    let mut rights = Vec::new();
    for title in CARDS {
        let name = perfy::ui::widgets::card_name(title);
        let found = h.query_all_by_label(&name).next().map(|n| n.rect());
        if let Some(r) = found {
            if !lefts.iter().any(|l| (l - r.left()).abs() < 1.0) {
                lefts.push(r.left());
            }
            cards.push((title, r.width()));
            rights.push((name, r.right()));
        }
    }
    for title in TILES {
        let name = perfy::ui::widgets::tile::open_name(title);
        let found = h.query_all_by_label(&name).next().map(|n| n.rect());
        if let Some(r) = found {
            rights.push((name, r.right()));
        }
    }
    Seen {
        width,
        columns: lefts.len(),
        cards,
        rights,
    }
}

/// Window widths from 640 to 3 000 points by 20, the widths around the side bar's widening (1 000 to 1 020), around
/// the threshold of two columns and around the former one of three (DEC-178, removed by DEC-179).
fn widths() -> Vec<f32> {
    let mut w: Vec<f32> = (0..=118).map(|i| 640.0 + 20.0 * i as f32).collect();
    w.extend([
        1005.0, 1010.0, 1015.0, 1525.0, 1530.0, 1535.0, 2145.0, 2150.0, 2155.0,
    ]);
    w.sort_by(f32::total_cmp);
    w
}

fn check(mut h: Harness<'static, App>, data: &str) {
    let ws = widths();
    let up: Vec<Seen> = ws.iter().map(|w| look_at(&mut h, *w)).collect();
    let mut down: Vec<Seen> = ws.iter().rev().map(|w| look_at(&mut h, *w)).collect();
    down.reverse();
    let differ: Vec<String> = up
        .iter()
        .zip(&down)
        .filter(|(a, b)| a.columns != b.columns)
        .map(|(a, b)| {
            format!(
                "{}: {} widening, {} narrowing",
                a.width, a.columns, b.columns
            )
        })
        .collect();
    assert!(
        differ.is_empty(),
        "{data}: the columns depend on the way to the width: {differ:?}"
    );
    let drops: Vec<String> = up
        .windows(2)
        .filter(|p| p[1].columns < p[0].columns)
        .map(|p| {
            format!(
                "{} -> {}: {} -> {}",
                p[0].width, p[1].width, p[0].columns, p[1].columns
            )
        })
        .collect();
    assert!(
        drops.is_empty(),
        "{data}: fewer columns on a wider window: {drops:?}"
    );
    for seen in up.iter().chain(&down) {
        assert_eq!(
            seen.cards.len(),
            CARDS.len(),
            "{data} at {}: a card is missing",
            seen.width
        );
        assert_eq!(
            seen.rights.len(),
            CARDS.len() + TILES.len(),
            "{data} at {}: a card or tile is missing",
            seen.width
        );
        let narrowest = seen.cards.iter().map(|c| c.1).fold(f32::INFINITY, f32::min);
        let wider: Vec<&(&str, f32)> = seen
            .cards
            .iter()
            .filter(|c| c.1 > narrowest + 1.0)
            .collect();
        assert!(
            wider.is_empty(),
            "{data} at {} ({} columns of {narrowest}): wider than its column: {wider:?}",
            seen.width,
            seen.columns
        );
    }
    // Every card and tile ends inside the window, at every width and both ways.
    let outside: Vec<String> = up
        .iter()
        .chain(&down)
        .flat_map(|s| {
            s.rights
                .iter()
                .filter(|(_, right)| *right > s.width + 0.5)
                .map(move |(name, right)| format!("{} at {}: right edge {right}", name, s.width))
        })
        .collect();
    assert!(
        outside.is_empty(),
        "{data}: past the window's right edge: {outside:?}"
    );
    for n in [1, 2] {
        assert!(
            up.iter().any(|s| s.columns == n),
            "{data}: no width with {n} columns"
        );
    }
    // DEC-179: two columns at most, however wide the window.
    let more: Vec<f32> = up
        .iter()
        .chain(&down)
        .filter(|s| s.columns > 2)
        .map(|s| s.width)
        .collect();
    assert!(more.is_empty(), "{data}: more than two columns at {more:?}");
}

#[test]
fn the_columns_follow_the_width_alone_on_this_machine() {
    check(trace_harness(DARK), "this machine, dark");
}

#[test]
fn the_columns_follow_the_width_alone_with_the_fixture() {
    check(source_harness(fixture_source(), DARK), "fixture, dark");
}

#[test]
fn the_columns_follow_the_width_alone_in_the_light_theme() {
    check(source_harness(fixture_source(), LIGHT), "fixture, light");
}
