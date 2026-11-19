//! Layout faults read from the AccessKit tree (BC-305): sibling nodes that overlap and nodes that reach past the
//! window. Scroll bars are left out, content is clipped to its scroll area's viewport, text is compared by its rows
//! (a label wrapping in a flowing row has a box that covers the widgets before it), and a click target laid over
//! its own content (a Now tile: the whole tile is the button) is not an overlap.

use eframe::egui;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{AccessKitNode, NodeT, Queryable};

/// Overlap tolerated between siblings, and reach tolerated past the window, in points.
const SLACK: f32 = 1.0;

/// A node's rectangle in points.
fn rect_of(node: &AccessKitNode<'_>, ppp: f32) -> Option<egui::Rect> {
    node.bounding_box().map(|r| {
        egui::Rect::from_min_max(
            egui::pos2(r.x0 as f32 / ppp, r.y0 as f32 / ppp),
            egui::pos2(r.x1 as f32 / ppp, r.y1 as f32 / ppp),
        )
    })
}

/// A short name for a node: its label or value, else its first named descendant's.
fn name_of(node: &AccessKitNode<'_>) -> String {
    let own = node
        .label()
        .filter(|l| !l.is_empty())
        .or_else(|| node.value().filter(|v| !v.is_empty()));
    match own {
        Some(text) => text.chars().take(48).collect(),
        None => node
            .children()
            .map(|c| name_of(&c))
            .find(|n| !n.starts_with('<'))
            .unwrap_or_else(|| format!("<{:?}>", node.role())),
    }
}

/// A child node with its extent and, for a scroll area's content, its viewport (whether the bar is vertical, and
/// its rectangle).
type Kid<'t> = (AccessKitNode<'t>, egui::Rect, Option<(bool, egui::Rect)>);

/// The extents of `kids` without the scroll bars, each with the scroll bar that follows it, if any: a scroll
/// area's content comes just before its bar, whose rectangle spans the viewport (its height for a vertical bar, its
/// width for a horizontal one). Content is clipped to its viewport: what is outside is scrolled out of view, not
/// drawn over its neighbours.
fn kid_extents<'t>(kids: &[AccessKitNode<'t>], ppp: f32) -> Vec<Kid<'t>> {
    let mut out = Vec::new();
    for (i, k) in kids.iter().enumerate() {
        if k.role() == Role::ScrollBar {
            continue;
        }
        let Some(r) = extent(k, ppp) else { continue };
        let view = kids
            .get(i + 1)
            .filter(|n| n.role() == Role::ScrollBar)
            .and_then(|n| rect_of(n, ppp))
            .map(|v| (v.height() > v.width(), v));
        let r = match view {
            Some((true, v)) => egui::Rect::from_x_y_ranges(
                r.x_range(),
                r.top().max(v.top())..=r.bottom().min(v.bottom()),
            ),
            Some((false, v)) => egui::Rect::from_x_y_ranges(
                r.left().max(v.left())..=r.right().min(v.right()),
                r.y_range(),
            ),
            None => r,
        };
        if r.width() > 0.0 && r.height() > 0.0 {
            out.push((*k, r, view));
        }
    }
    out
}

/// The extent of a node: its own bounds, else the union of its descendants' (scroll bars left out, content
/// clipped to its scroll area's viewport).
fn extent(node: &AccessKitNode<'_>, ppp: f32) -> Option<egui::Rect> {
    rect_of(node, ppp).or_else(|| {
        let kids: Vec<AccessKitNode<'_>> = node.children().collect();
        kid_extents(&kids, ppp)
            .into_iter()
            .map(|(_, r, _)| r)
            .reduce(|a, b| a.union(b))
    })
}

/// Where `node` draws, within its extent `extent`: the rows of its text (AccessKit text runs) for a text node, else
/// its extent. A label that wraps inside a flowing row starts after the widgets before it and continues under them;
/// its box covers them, its rows do not.
fn ink(node: &AccessKitNode<'_>, extent: egui::Rect, ppp: f32) -> Vec<egui::Rect> {
    let rows: Vec<egui::Rect> = node
        .children()
        .filter(|c| c.role() == Role::TextRun)
        .filter_map(|c| rect_of(&c, ppp))
        .map(|r| r.intersect(extent))
        .filter(|r| r.is_positive())
        .collect();
    if rows.is_empty() { vec![extent] } else { rows }
}

/// Whether `node` is the frame of a card of a row (`widgets::card_row`), named `Card: <title>`.
fn is_card(node: &AccessKitNode<'_>) -> bool {
    node.label().is_some_and(|l| l.starts_with("Card: "))
}

/// Whether `node` describes the chart that is the background of a Now tile (`Summary: <title>: chart` and
/// `Summary: <title>: 15 min`): it spans the whole tile, behind its texts, by design.
fn is_chart_background(node: &AccessKitNode<'_>) -> bool {
    node.children().len() == 0
        && node.label().is_some_and(|l| {
            l.starts_with("Summary: ") && (l.ends_with(": chart") || l.ends_with(": 15 min"))
        })
}

/// Whether `a` is a click target laid over `b`, its own content (a Now tile: the whole tile is the button), or the
/// chart behind it.
fn covers(a: &AccessKitNode<'_>, ra: egui::Rect, rb: egui::Rect) -> bool {
    (a.role() == Role::Button || is_chart_background(a))
        && a.children().len() == 0
        && ra.expand(SLACK).contains_rect(rb)
}

/// Whether `node`, at `r`, is a leaf that is not wholly in the window: egui gives a label its text rows only while it
/// is visible (`Label` paints and selects text only for a visible rectangle), so such a label has only its box, which
/// covers the widgets before it in a flowing row, and the sweep, which does not scroll, cannot see it drawn. Leaves
/// out the false overlap of a wrapping label below the fold; nodes with children (cards, rows) are still compared.
fn unseen(node: &AccessKitNode<'_>, r: egui::Rect, window: egui::Rect) -> bool {
    node.children().len() == 0 && !window.expand(SLACK).contains_rect(r)
}

/// Every pair of overlapping siblings and every node past the window under `node`; `scrolled` while inside a
/// horizontal scroll area (its content may extend past the window: it scrolls).
fn faults_under(
    node: &AccessKitNode<'_>,
    ppp: f32,
    window: egui::Rect,
    scrolled: bool,
    out: &mut Vec<String>,
) {
    let all: Vec<AccessKitNode<'_>> = node.children().collect();
    let kids = kid_extents(&all, ppp);
    for (i, (a, ra, _)) in kids.iter().enumerate() {
        for (b, rb, _) in &kids[i + 1..] {
            if covers(a, *ra, *rb) || covers(b, *rb, *ra) {
                continue;
            }
            if unseen(a, *ra, window) || unseen(b, *rb, window) {
                continue;
            }
            // A card's frame (NOW-CARD-HEIGHT) holds its content by design; two cards must not overlap.
            if is_card(a) != is_card(b) {
                continue;
            }
            let worst = ink(a, *ra, ppp)
                .into_iter()
                .flat_map(|x| ink(b, *rb, ppp).into_iter().map(move |y| x.intersect(y)))
                .filter(|c| c.width() > SLACK && c.height() > SLACK)
                .max_by(|c, d| c.area().total_cmp(&d.area()));
            if let Some(common) = worst {
                out.push(format!(
                    "overlap {:.0}x{:.0}: {:?} {:?} / {:?} {:?}",
                    common.width(),
                    common.height(),
                    name_of(a),
                    ra,
                    name_of(b),
                    rb
                ));
            }
        }
    }
    if !scrolled
        && let Some(r) = rect_of(node, ppp)
        && (r.right() > window.right() + SLACK || r.left() < window.left() - SLACK)
    {
        out.push(format!("past the window: {:?} {r:?}", name_of(node)));
    }
    for c in &all {
        // Inside a horizontal scroll area, content may extend past the window: it scrolls.
        let hscroll = kids
            .iter()
            .any(|(k, _, v)| k.id() == c.id() && v.is_some_and(|(vertical, _)| !vertical));
        faults_under(c, ppp, window, scrolled || hscroll, out);
    }
}

/// The faults of `h` as it is drawn now: "overlap WxH: <a> <rect> / <b> <rect>" and "past the window: <a> <rect>",
/// in points.
pub fn faults<S>(h: &Harness<'_, S>) -> Vec<String> {
    let ppp = h.ctx.pixels_per_point();
    let window = h.ctx.viewport_rect();
    let mut out = Vec::new();
    faults_under(&h.root().accesskit_node(), ppp, window, false, &mut out);
    out
}

/// The rows of a wrapped run of items (`horizontal_wrapped`, BC-2994), from the top down: the left edge of each row's
/// first item. The items are the labelled nodes of `h` with a size (labels, buttons, check boxes, swatches, named
/// values) whose centres lie from `top` to `bottom` and that start at `left` or after it, a label or a named value by
/// the rows of its text (AccessKit text runs: a text that wraps to the next row has a box from the row before; a
/// button's text sits inside its padding, so a button counts by its box); a row holds the items whose centres lie
/// within 4 points of its first one's.
pub fn row_lefts<S>(h: &Harness<'_, S>, left: f32, (top, bottom): (f32, f32)) -> Vec<f32> {
    let ppp = h.ctx.pixels_per_point();
    let mut items: Vec<egui::Rect> = h
        .query_all_by_label_contains("")
        .flat_map(|n| {
            let node = n.accesskit_node();
            let runs: Vec<egui::Rect> = if matches!(node.role(), Role::Label | Role::Unknown) {
                node.children()
                    .filter(|c| c.role() == Role::TextRun)
                    .filter_map(|c| rect_of(&c, ppp))
                    .collect()
            } else {
                Vec::new()
            };
            if runs.is_empty() {
                // egui 0.37 also names a container by its hover text, with no box: no item.
                rect_of(&node, ppp).into_iter().collect()
            } else {
                runs
            }
        })
        .filter(|r| {
            r.width() > 0.0
                && r.height() > 0.0
                && r.left() >= left - SLACK
                && (top..=bottom).contains(&r.center().y)
        })
        .collect();
    items.sort_by(|a, b| a.center().y.total_cmp(&b.center().y));
    let mut rows: Vec<(f32, f32)> = Vec::new();
    for r in items {
        match rows.last_mut() {
            Some((y, first)) if (r.center().y - *y).abs() <= 4.0 => *first = first.min(r.left()),
            _ => rows.push((r.center().y, r.left())),
        }
    }
    rows.into_iter().map(|(_, first)| first).collect()
}
