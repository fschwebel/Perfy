//! The shape of a page read from AccessKit (BC-600): the rectangle of every labelled node, so that a test can show
//! that live values changing never move a table. A named value is right-aligned in a fixed cell, so only its right
//! edge and its row are compared (a tile's texts, left-aligned: their left edge and rows); every other node (headings,
//! labels, cards, bars) must keep its whole rectangle.

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use perfy::ui::app::App;

/// Tolerance on a position, in points.
const EPS: f32 = 0.5;

/// Sentences that change with the data and sit in a cell of a fixed size: their whole rectangle must stay.
pub const SENTENCES: [&str; 2] = ["Other processes", "Frame state"];

/// One labelled node.
#[derive(Debug, Clone)]
pub struct Shape {
    pub label: String,
    /// Whether the node is a named value (a node with a value).
    pub value: bool,
    pub rect: egui::Rect,
}

/// An AccessKit box in points. A labelled node without a box has no shape and is left out of the snapshots: egui 0.37
/// also names a container by its hover text, with no box.
fn points(r: egui::accesskit::Rect, ppp: f32) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(r.x0 as f32 / ppp, r.y0 as f32 / ppp),
        egui::pos2(r.x1 as f32 / ppp, r.y1 as f32 / ppp),
    )
}

/// The labelled nodes of the current frame, in tree order, without the summary strip's tiles (they are not tables).
pub fn snapshot(h: &Harness<'static, App>) -> Vec<Shape> {
    let ppp = h.ctx.pixels_per_point();
    h.query_all_by_label_contains("")
        .filter_map(|n| {
            let label = n.accesskit_node().label()?;
            if label.starts_with("Summary: ") {
                return None;
            }
            Some(Shape {
                value: n.accesskit_node().value().is_some(),
                label,
                rect: points(n.accesskit_node().bounding_box()?, ppp),
            })
        })
        .collect()
}

/// [`snapshot`] with the summary strip's tiles: the whole page, from its top, in window coordinates.
pub fn snapshot_all(h: &Harness<'static, App>) -> Vec<Shape> {
    let ppp = h.ctx.pixels_per_point();
    h.query_all_by_label_contains("")
        .filter_map(|n| {
            let label = n.accesskit_node().label()?;
            Some(Shape {
                value: n.accesskit_node().value().is_some(),
                label,
                rect: points(n.accesskit_node().bounding_box()?, ppp),
            })
        })
        .collect()
}

/// How `after` differs in shape from `before`; empty when no table, column or card moved.
pub fn differences(before: &[Shape], after: &[Shape]) -> Vec<String> {
    let mut out = Vec::new();
    if before.len() != after.len() {
        out.push(format!(
            "{} nodes before, {} after",
            before.len(),
            after.len()
        ));
        return out;
    }
    for (a, b) in before.iter().zip(after) {
        if a.label != b.label {
            out.push(format!("node {:?} became {:?}", a.label, b.label));
            continue;
        }
        // A tile's texts are left-aligned in a tile of fixed size: their left edge and rows must stay, not their end.
        let moved = if SENTENCES.contains(&a.label.as_str()) {
            (a.rect.min - b.rect.min).abs().max_elem() > EPS
                || (a.rect.max - b.rect.max).abs().max_elem() > EPS
        } else if a.label.starts_with("Summary: ") && a.value {
            (a.rect.left() - b.rect.left()).abs() > EPS
                || (a.rect.top() - b.rect.top()).abs() > EPS
                || (a.rect.bottom() - b.rect.bottom()).abs() > EPS
        } else if a.value {
            (a.rect.right() - b.rect.right()).abs() > EPS
                || (a.rect.top() - b.rect.top()).abs() > EPS
                || (a.rect.bottom() - b.rect.bottom()).abs() > EPS
        } else {
            (a.rect.min - b.rect.min).abs().max_elem() > EPS
                || (a.rect.max - b.rect.max).abs().max_elem() > EPS
        };
        if moved {
            out.push(format!("{:?}: {:?} became {:?}", a.label, a.rect, b.rect));
        }
    }
    let total = out.len();
    out.truncate(6);
    if total > 6 {
        out.push(format!("... and {} more", total - 6));
    }
    out
}

/// [`snapshot`] of what lies below the summary strip, from the title `title` of the first card down, with
/// y measured from that title: the strip's tiles change height with their text, which moves every card, and the
/// tiles are not tables.
pub fn snapshot_from(h: &Harness<'static, App>, title: &str) -> Vec<Shape> {
    let below_strip = h
        .query_all_by_label_contains("Summary: ")
        .map(|n| n.rect().bottom())
        .fold(f32::NEG_INFINITY, f32::max);
    let top = h
        .query_all_by_label(title)
        .map(|n| n.rect().top())
        .filter(|t| *t > below_strip)
        .fold(f32::INFINITY, f32::min);
    snapshot(h)
        .into_iter()
        .filter(|s| s.rect.top() >= top - 0.5)
        .map(|mut s| {
            s.rect = s.rect.translate(egui::vec2(0.0, -top));
            s
        })
        .collect()
}
