//! DEC-177 (3), replacing NOW-CARD-HEIGHT (BC-880): the cards of Now (CPU, GPU, Memory, Frame timing, Disks,
//! Network) stand in columns by their place in that order, each column stacking its cards without a gap beside a
//! short card, and keep their places while the values change every second. Driven through the real Now page in
//! both themes, at widths with two columns (one far wider than the threshold, DEC-179) and one. Each card's frame
//! is the node `Card: <title>` (`widgets::card_name`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::App;
use perfy::ui::source::trace::TraceSource;
use perfy_replay::trace::Trace;

/// Window widths: two columns (a very wide window and a common one) and one (near the threshold and narrow).
const WIDTHS: [f32; 4] = [2600.0, 1920.0, 1500.0, 640.0];

/// `trace` with every value of every series passed through `f`.
fn with_values(mut trace: Trace, f: impl Fn(f64) -> f64) -> Trace {
    for frame in &mut trace.frames {
        for (_, sample) in &mut frame.samples {
            sample.value = sample.value.map(&f);
        }
    }
    trace
}

fn now(trace: Trace, look: Look, width: f32) -> Harness<'static, App> {
    let mut h = source_harness(TraceSource::new(trace), look);
    h.set_size(egui::vec2(width, 8000.0));
    h.run();
    h
}

fn rect_of(node: &egui_kittest::kittest::AccessKitNode<'_>) -> egui::Rect {
    let r = node.bounding_box().expect("bounds");
    egui::Rect::from_min_max(
        egui::pos2(r.x0 as f32, r.y0 as f32),
        egui::pos2(r.x1 as f32, r.y1 as f32),
    )
}

/// The card frames with their titles, in page order.
fn cards(h: &Harness<'static, App>) -> Vec<(String, egui::Rect)> {
    let mut found: Vec<(String, egui::Rect)> = h
        .query_all_by_label_contains("Card: ")
        .filter_map(|n| {
            let label = n.accesskit_node().label()?;
            let title = label.strip_prefix("Card: ")?.to_owned();
            Some((title, rect_of(&n.accesskit_node())))
        })
        .collect();
    found.sort_by(|a, b| {
        a.1.top()
            .total_cmp(&b.1.top())
            .then(a.1.left().total_cmp(&b.1.left()))
    });
    found
}

/// The cards grouped by column (same left edge), left to right, each top to bottom.
fn columns(cards: &[(String, egui::Rect)]) -> Vec<Vec<(String, egui::Rect)>> {
    let mut columns: Vec<Vec<(String, egui::Rect)>> = Vec::new();
    for c in cards {
        match columns
            .iter_mut()
            .find(|col| (col[0].1.left() - c.1.left()).abs() < 1.0)
        {
            Some(col) => col.push(c.clone()),
            None => columns.push(vec![c.clone()]),
        }
    }
    columns.sort_by(|a, b| a[0].1.left().total_cmp(&b[0].1.left()));
    for col in &mut columns {
        col.sort_by(|a, b| a.1.top().total_cmp(&b.1.top()));
    }
    columns
}

/// The most room between two cards of a column, in points: the item spacing, never a gap left by a taller card
/// beside it.
const STACK_GAP: f32 = 12.0;

/// Asserts the columns start at one top edge, stack their cards with at most [`STACK_GAP`] between them, and do
/// not overlap; returns the columns' titles.
fn assert_stacked(h: &Harness<'static, App>, what: &str) -> Vec<Vec<String>> {
    let cards = cards(h);
    assert!(cards.len() >= 4, "{what}: {} cards", cards.len());
    let columns = columns(&cards);
    let top = columns[0][0].1.top();
    for col in &columns {
        assert!(
            (col[0].1.top() - top).abs() < 0.5,
            "{what}: the columns start at different heights: {:?}",
            columns.iter().map(|c| c[0].1.top()).collect::<Vec<_>>()
        );
        for pair in col.windows(2) {
            let gap = pair[1].1.top() - pair[0].1.bottom();
            assert!(
                (0.0..=STACK_GAP).contains(&gap),
                "{what}: {} points between {} and {}",
                gap,
                pair[0].0,
                pair[1].0
            );
        }
    }
    for (i, a) in cards.iter().enumerate() {
        for b in cards.iter().skip(i + 1) {
            assert!(
                a.1.intersect(b.1).area() < 1.0,
                "{what}: {} overlaps {}",
                a.0,
                b.0
            );
        }
    }
    columns
        .iter()
        .map(|c| c.iter().map(|(t, _)| t.clone()).collect())
        .collect()
}

/// Each column stacks its cards without a gap, at every width, in both themes; the cards keep the priority order
/// across the columns (card `i` in column `i % n`).
#[test]
fn each_column_stacks_its_cards_without_a_gap() {
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            let h = now(fixture_trace(), look, width);
            let columns = assert_stacked(&h, &format!("{width} points"));
            let n = columns.len();
            let order: Vec<String> = cards(&h).into_iter().map(|(t, _)| t).collect();
            let mut by_place = order.clone();
            by_place.sort_by_key(|t| {
                columns
                    .iter()
                    .enumerate()
                    .find_map(|(c, col)| col.iter().position(|x| x == t).map(|r| r * n + c))
                    .unwrap_or(usize::MAX)
            });
            let first = ["CPU", "GPU", "Memory"];
            for (title, expected) in by_place.iter().zip(first.iter().take(n)) {
                assert_eq!(title, expected, "{width} points: {columns:?}");
            }
        }
    }
}

/// The cards keep their places when the values change from one second to the next (here every value in tenths,
/// then a third higher).
#[test]
fn the_cards_keep_their_places_while_values_change() {
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            let low = now(with_values(fixture_trace(), |v| v / 10.0), look, width);
            let high = now(with_values(fixture_trace(), |v| v * 1.3), look, width);
            assert_eq!(cards(&low), cards(&high), "{width} points");
        }
    }
}

/// Absurd values (NaN, infinities, huge, negative) draw with the columns still stacked.
#[test]
fn absurd_values_draw_with_stacked_columns() {
    let absurd: [fn(f64) -> f64; 4] = [
        |_| f64::NAN,
        |_| f64::INFINITY,
        |_| 1.0e300,
        |v| -v * 1.0e15,
    ];
    for look in [DARK, LIGHT] {
        for f in absurd {
            for width in WIDTHS {
                let h = now(with_values(fixture_trace(), f), look, width);
                assert_stacked(&h, "absurd");
            }
        }
    }
}
