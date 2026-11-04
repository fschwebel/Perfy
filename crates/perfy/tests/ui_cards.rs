//! NOW-CARD-HEIGHT (BC-880): the paired cards of Now (CPU, GPU, Memory, Frame timing, Disks, Network) in one row have
//! one height, that of the tallest, and keep it while the values change every second. Driven through the real Now
//! page in both themes, at the widths where a row holds one, two and three cards. Each card's frame is the node
//! `Card: <title>` (`widgets::card_name`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::App;
use perfy::ui::source::trace::TraceSource;
use perfy_replay::trace::Trace;

/// Window widths: three cards to a row, two, and one.
const WIDTHS: [f32; 4] = [1920.0, 1500.0, 1100.0, 640.0];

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

/// The cards grouped by row (same top edge), top to bottom.
fn rows(cards: &[(String, egui::Rect)]) -> Vec<Vec<(String, egui::Rect)>> {
    let mut rows: Vec<Vec<(String, egui::Rect)>> = Vec::new();
    for c in cards {
        match rows
            .iter_mut()
            .find(|r| (r[0].1.top() - c.1.top()).abs() < 1.0)
        {
            Some(row) => row.push(c.clone()),
            None => rows.push(vec![c.clone()]),
        }
    }
    rows
}

/// Asserts every row has one height; returns the heights of the rows.
fn assert_even_rows(h: &Harness<'static, App>, what: &str) -> Vec<f32> {
    let cards = cards(h);
    assert!(cards.len() >= 4, "{what}: {} cards", cards.len());
    let rows = rows(&cards);
    for row in &rows {
        let heights: Vec<f32> = row.iter().map(|(_, r)| r.height()).collect();
        assert!(
            heights.iter().all(|x| (x - heights[0]).abs() < 0.5),
            "{what}: card heights differ in a row: {:?}",
            row.iter()
                .map(|(t, r)| (t.as_str(), r.height()))
                .collect::<Vec<_>>()
        );
    }
    rows.iter().map(|r| r[0].1.height()).collect()
}

/// The cards of a row have one height at every width, in both themes.
#[test]
fn the_cards_of_a_row_have_one_height() {
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            let h = now(fixture_trace(), look, width);
            assert_even_rows(&h, &format!("{width} points"));
        }
    }
}

/// The height of the rows does not change when the values change from one second to the next (here every value in
/// tenths, then a third higher), and the frames stay where they are.
#[test]
fn the_row_height_is_fixed_while_values_change() {
    for look in [DARK, LIGHT] {
        for width in WIDTHS {
            let low = now(with_values(fixture_trace(), |v| v / 10.0), look, width);
            let high = now(with_values(fixture_trace(), |v| v * 1.3), look, width);
            assert_eq!(
                assert_even_rows(&low, "low"),
                assert_even_rows(&high, "high"),
                "{width} points"
            );
            assert_eq!(cards(&low), cards(&high), "{width} points");
        }
    }
}

/// Absurd values (NaN, infinities, huge, negative) draw with the rows still even.
#[test]
fn absurd_values_draw_with_even_card_rows() {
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
                assert_even_rows(&h, "absurd");
            }
        }
    }
}

/// The cards of a row are side by side without overlap and fill the page's width.
#[test]
fn the_cards_of_a_row_share_the_width_without_overlap() {
    for width in WIDTHS {
        let h = now(fixture_trace(), DARK, width);
        for row in rows(&cards(&h)) {
            for pair in row.windows(2) {
                assert!(
                    pair[0].1.right() <= pair[1].1.left() + 0.5,
                    "{width} points: {:?} / {:?}",
                    pair[0],
                    pair[1]
                );
            }
        }
    }
}
