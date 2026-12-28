//! Time lanes (docs/design/ui.md §3.3, ui-review-2026-10-06.md UIR-40, wireframe §4.5): named rows over one time
//! range, each a list of filled segments (solid or hatched, with an optional text), episode outlines and point marks,
//! under a time axis, with a cursor line. The Timeline page draws its workload, limiter, resource, tag, event and gap
//! lanes with it; Measurements draws its lanes item with it (UIR-46, item 298, [`show_at`]): the names in the left
//! gutter of the page's time column and the plot over the charts' time axis, its time labels centred on their marks as
//! the charts' are.
//!
//! The lane names stand in a column of their own, each a label node, elided with "…" when longer than the column
//! (at most [`LABEL_MAX`] points or [`LABEL_SHARE`] of the width) and whole on hover (LUI-30). The plot is one
//! focusable AccessKit node whose name and value the caller gives (the Timeline's cursor text);
//! the caller's text (the Timeline's cursor line and Explain panel) is the text equivalent of the drawing. A pointer click reports the
//! time under the pointer; the caller reads keys while the widget has focus (the arrow keys are kept from egui's
//! focus navigation then).
//!
//! Times are µs since the Unix epoch. [`cover`] splits a range into spans and the gaps between them, so that a
//! lane's segments and gaps cover the range once, in order, without overlap.
//!
//! Item 312 (BC-175): a caller can keep the tessellation of its lanes between passes ([`KeptDrawing`]): the
//! segments, hatches, outlines and marks of each lane are tessellated once per key and drawn as meshes at each pass
//! with the same vertices, in the same order and with the same clip rects as the shapes they replace, on a dimmed
//! page too (BC-3390); the lane backgrounds, the axis, the cursor and the texts of the segments are drawn at each
//! pass. A plot that moves (a scroll, a resize) draws its shapes one by one until it stands still (BC-3389).

use crate::ui::kept::Kept;
use eframe::egui::epaint::shape_transform::adjust_colors;
use eframe::egui::epaint::{Mesh, TessellationOptions, Tessellator};
use eframe::egui::{self, Color32, Pos2, Rangef, Rect, Sense, Shape, Stroke, Ui};
use std::cell::Cell;
use std::sync::Arc;

/// Height of one lane, in points.
pub const ROW: f32 = 18.0;
/// The narrowest the column of lane names on the left is, in points.
pub const LABEL_MIN: f32 = 96.0;
/// The widest the column of lane names is, in points, and at most [`LABEL_SHARE`] of the widget: a longer name is
/// elided with "…" and shown whole on hover (LUI-30).
pub const LABEL_MAX: f32 = 200.0;
/// The largest share of the widget's width the names take.
pub const LABEL_SHARE: f32 = 0.2;
/// Space between a name and the plot, in points.
const NAME_GAP: f32 = 6.0;
/// Height of the time axis above the lanes, in points.
pub const AXIS: f32 = 16.0;
/// Distance between two hatch lines, in points.
const HATCH: f32 = 6.0;
/// Height of a mark's triangle, in points.
const MARK: f32 = 6.0;
/// The narrowest segment whose text is laid out, in points: a text is drawn only with 3 points either side of it, and
/// no name is narrower than 3 points.
const TEXT_ROOM_MIN: f32 = 9.0;

/// How a segment is filled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fill {
    Solid(Color32),
    /// Diagonal lines over a light fill of the colour (a capped state, a gap).
    Hatched(Color32),
}

/// A filled part of a lane, `[from, to)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub from: i64,
    pub to: i64,
    pub fill: Fill,
    /// Written inside the segment when it is wide enough.
    pub text: Option<String>,
}

/// A point event on a lane (a tag, a change event, an annotation).
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub at: i64,
    pub text: String,
}

/// One named row.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Lane {
    /// The name drawn on the left ("CPU (single thread)"), elided when longer than the name column.
    pub name: String,
    /// The full name or the code behind the short name, on hover of the name.
    pub hover: Option<String>,
    pub segments: Vec<Segment>,
    /// Outlined intervals (limiter episodes), `[from, to)`.
    pub outlines: Vec<(i64, i64)>,
    pub marks: Vec<Mark>,
}

/// The range drawn and its decorations.
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    /// `[from, to)`, µs; `to > from`.
    pub from: i64,
    pub to: i64,
    /// The cursor's time, drawn as a vertical line.
    pub cursor: Option<i64>,
    /// Axis labels at their times.
    pub ticks: Vec<(i64, String)>,
}

/// What happened on the widget this frame.
pub struct Output {
    pub response: egui::Response,
    /// The time under a primary pointer click.
    pub clicked_at: Option<i64>,
    /// The lane under the pointer and the time under it (the names have their own hover text).
    pub hovered: Option<(usize, i64)>,
}

/// Merges the touching segments of one fill and text into one, so that a stretch of one state is one rectangle to
/// draw and is named once: Measurements' lanes item (thousands of one-second runs) and Bottlenecks' Workload lane (item
/// 313: a stretch of one workload was named once per run of the Limited by lane below it). Segments of another fill
/// (another confidence while Bottlenecks shades by it) or with a gap between them stay apart.
pub fn merge_touching(segments: &mut Vec<Segment>) {
    let mut merged: Vec<Segment> = Vec::with_capacity(segments.len());
    for s in segments.drain(..) {
        match merged.last_mut() {
            Some(last) if last.to == s.from && last.fill == s.fill && last.text == s.text => {
                last.to = s.to;
            }
            _ => merged.push(s),
        }
    }
    *segments = merged;
}

/// The segment of `segments` that holds time `t` (`[from, to)`), if any; `segments` in time order without overlap.
pub fn segment_at(segments: &[Segment], t: i64) -> Option<&Segment> {
    let i = segments.partition_point(|s| s.to <= t);
    segments.get(i).filter(|s| s.from <= t)
}

/// A part of a range from [`cover`]: span `index` of the input, or a gap (`None`), over `[from, to)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece {
    pub from: i64,
    pub to: i64,
    pub span: Option<usize>,
}

/// Splits `[from, to)` into the parts of `spans` inside it and the gaps between them, in order, without overlap and
/// without an empty piece. `spans` are expected in time order without overlap; a span starting before the end of the
/// previous one keeps only its later part, and a span outside the range or empty is left out.
pub fn cover((from, to): (i64, i64), spans: &[(i64, i64)]) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut at = from;
    for (i, &(a, b)) in spans.iter().enumerate() {
        let (a, b) = (a.max(at), b.min(to));
        if b <= a {
            continue;
        }
        if a > at {
            out.push(Piece {
                from: at,
                to: a,
                span: None,
            });
        }
        out.push(Piece {
            from: a,
            to: b,
            span: Some(i),
        });
        at = b;
    }
    if at < to {
        out.push(Piece {
            from: at,
            to,
            span: None,
        });
    }
    out
}

/// The x of time `t` on `x` for the range `[from, to)` (not clamped).
pub fn x_of(t: i64, (from, to): (i64, i64), x: Rangef) -> f32 {
    // BC-761: times come from the pipe and may be any `i64`: no plain subtraction.
    let span = to.saturating_sub(from).max(1) as f64;
    x.min + x.span() * (t.saturating_sub(from) as f64 / span) as f32
}

/// The left edge of each label of the time axis, for marks at `(x, label width)` in order (item 295, BC-2967): 2
/// points after its mark, moved in from the plot's right end, or `None` where it would come within
/// `widgets::LABEL_SPACE` points of the label before it. Before, a label within 60 points of the end was drawn before
/// its mark, over the label before it when the labels were wider than half their spacing.
fn label_lefts(marks: &[(f32, f32)], x: Rangef) -> Vec<Option<f32>> {
    let wanted: Vec<(f32, f32)> = marks.iter().map(|&(at, width)| (at + 2.0, width)).collect();
    crate::ui::widgets::spaced_labels(&wanted, (x.min, x.max), crate::ui::widgets::LABEL_SPACE)
}

/// The left edge of each label of the time axis in a time column ([`show_at`], Measurements' lanes item, item 298):
/// centred on its mark, as egui_plot centres the labels of the charts in the same column, so that one time stands at
/// one x on the lanes and on the charts; kept within the plot (the caller labels no mark near an end, as the charts
/// do, BC-260), or `None` where it would come within `widgets::LABEL_SPACE` points of the label before it (BC-2967).
/// Before, these labels started 2 points after their marks, as on Bottlenecks ([`label_lefts`]), about half a label
/// from the charts'.
fn centred_lefts(marks: &[(f32, f32)], x: Rangef) -> Vec<Option<f32>> {
    let wanted: Vec<(f32, f32)> = marks
        .iter()
        .map(|&(at, width)| (at - width / 2.0, width))
        .collect();
    crate::ui::widgets::spaced_labels(&wanted, (x.min, x.max), crate::ui::widgets::LABEL_SPACE)
}

/// The time at `px` on `x` for the range `[from, to)`, clamped into the range (its last µs at most).
pub fn t_at(px: f32, (from, to): (i64, i64), x: Rangef) -> i64 {
    let f = f64::from(((px - x.min) / x.span().max(1.0)).clamp(0.0, 1.0));
    let t = from.saturating_add((to.saturating_sub(from) as f64 * f) as i64);
    t.clamp(from, to.saturating_sub(1).max(from))
}

/// The colour a fill shows over the lane's background `lane`: egui colours are premultiplied, so a translucent
/// fill (a run shaded by its confidence) adds the background's share that it lets through.
pub fn shown(fill: Color32, lane: Color32) -> Color32 {
    let through = 1.0 - f32::from(fill.a()) / 255.0;
    let mix = |f: u8, l: u8| (f32::from(f) + f32::from(l) * through).round().min(255.0) as u8;
    Color32::from_rgb(
        mix(fill.r(), lane.r()),
        mix(fill.g(), lane.g()),
        mix(fill.b(), lane.b()),
    )
}

/// The colour of a segment's text over the lane's background `lane`: black or white, whichever contrasts more with
/// a solid fill as it is drawn over the lane (BC-230: a translucent fill was judged by its premultiplied channels,
/// which read dark, so the light theme's faint fills got white text); on a hatch, which is mostly the lane's
/// background, the theme's `text` colour.
pub fn ink(fill: Fill, text: Color32, lane: Color32) -> Color32 {
    match fill {
        Fill::Solid(c) => contrast(shown(c, lane)),
        Fill::Hatched(_) => text,
    }
}

/// The colour right behind a segment's text: a solid fill as drawn over the lane's background `lane`; on a hatch,
/// whose lines run through the text, a plate of the lane's background drawn under it (BC-230: "Capped (vsync)" read
/// at 1.1:1 against the dark theme's hatch lines).
pub fn text_ground(fill: Fill, lane: Color32) -> Color32 {
    match fill {
        Fill::Solid(c) => shown(c, lane),
        Fill::Hatched(_) => lane,
    }
}

/// Diagonal hatch lines over `rect`, clipped to it.
pub fn hatch(painter: &egui::Painter, rect: Rect, colour: Color32) {
    let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    for line in hatch_lines(rect, colour) {
        painter.add(line);
    }
}

/// The lines of a hatch over `rect`, [`HATCH`] points apart, before the clipping to `rect` ([`hatch`]).
fn hatch_lines(rect: Rect, colour: Color32) -> impl Iterator<Item = Shape> {
    let stroke = Stroke::new(1.0, colour);
    std::iter::successors(Some(rect.left() - rect.height()), |x| Some(x + HATCH))
        .take_while(move |x| *x < rect.right())
        .map(move |x| {
            Shape::line_segment(
                [
                    Pos2::new(x, rect.bottom()),
                    Pos2::new(x + rect.height(), rect.top()),
                ],
                stroke,
            )
        })
}

/// What receives the parts of a lane in the order the plot paints them ([`lane_parts`], item 312): the plot's
/// painter ([`Painted`]), or the tessellation kept between passes ([`Tessellating`]).
trait Parts {
    /// A shape painted with the plot's clip rect.
    fn shape(&mut self, shape: Shape);
    /// The lines of a hatch, painted with a clip rect of their own, `clip`: the segment's within the plot's.
    fn hatch(&mut self, clip: Rect, lines: impl Iterator<Item = Shape>);
    /// The segment `segment` of the lane, in `rect`, wider than [`TEXT_ROOM_MIN`] and with a text, which is laid out
    /// at each pass and drawn only when it fits (a text's tessellation points into the font atlas, which can change
    /// between passes).
    fn text(&mut self, segment: usize, rect: Rect);
}

/// The row of lane `i` in the plot `rect`: under the axis, a point inside the lane's height at the top and bottom.
fn row_of(rect: Rect, i: usize) -> Rect {
    let top = rect.top() + AXIS + ROW * i as f32;
    Rect::from_min_max(
        Pos2::new(rect.left(), top + 1.0),
        Pos2::new(rect.right(), top + ROW - 1.0),
    )
}

/// Gives `out` the parts of `lane` in its row `row` of a plot over `range` on `x` (item 312): what the plot paints of
/// the lane after its background, in the order it paints it. `clip` is the plot's clip rect, and `ink` the theme's
/// text and weak text colours, which draw the outlines and the marks.
fn lane_parts(
    lane: &Lane,
    row: Rect,
    (range, x): ((i64, i64), Rangef),
    clip: Rect,
    (text, weak): (Color32, Color32),
    out: &mut impl Parts,
) {
    for (segment, s) in lane.segments.iter().enumerate() {
        let (a, b) = (
            x_of(s.from, range, x).max(x.min),
            x_of(s.to, range, x).min(x.max),
        );
        if b <= a {
            continue;
        }
        // At least one point wide, so that a one-second run in a day stays visible.
        let r = Rect::from_min_max(
            Pos2::new(a, row.top()),
            Pos2::new(b.max(a + 1.0), row.bottom()),
        );
        match s.fill {
            Fill::Solid(c) => out.shape(Shape::rect_filled(r, 0.0, c)),
            Fill::Hatched(c) => {
                out.shape(Shape::rect_filled(r, 0.0, c.gamma_multiply(0.25)));
                out.hatch(r.intersect(clip), hatch_lines(r, c));
            }
        }
        // A segment of a few points holds no text: it is not laid out (item 298: thousands of one-second runs over
        // hours are as many texts to measure at every frame).
        if s.text.is_some() && r.width() > TEXT_ROOM_MIN {
            out.text(segment, r);
        }
    }
    for &(a, b) in &lane.outlines {
        let (a, b) = (x_of(a, range, x).max(x.min), x_of(b, range, x).min(x.max));
        if b > a {
            out.shape(Shape::rect_stroke(
                Rect::from_min_max(
                    Pos2::new(a, row.top()),
                    Pos2::new(b.max(a + 2.0), row.bottom()),
                ),
                0.0,
                Stroke::new(1.5, text),
                egui::StrokeKind::Inside,
            ));
        }
    }
    for m in &lane.marks {
        let at = x_of(m.at, range, x);
        if !(x.min..=x.max).contains(&at) {
            continue;
        }
        out.shape(Shape::convex_polygon(
            vec![
                Pos2::new(at, row.top() + MARK),
                Pos2::new(at - MARK / 2.0, row.top()),
                Pos2::new(at + MARK / 2.0, row.top()),
            ],
            text,
            Stroke::NONE,
        ));
        out.shape(Shape::line_segment(
            [Pos2::new(at, row.top()), Pos2::new(at, row.bottom())],
            Stroke::new(1.0, weak),
        ));
    }
}

/// The text of `segment` in its rect `r` when it fits with 3 points either side: black or white against a solid
/// fill, the theme's text colour on a plate of the lane's background over a hatch (BC-230).
fn segment_text(
    painter: &egui::Painter,
    segment: Option<&Segment>,
    r: Rect,
    font: &egui::FontId,
    visuals: &egui::Visuals,
) {
    let Some((text, fill)) = segment.and_then(|s| Some((s.text.as_ref()?, s.fill))) else {
        return;
    };
    let text_colour = visuals.text_color();
    let ink = ink(fill, text_colour, visuals.extreme_bg_color);
    let galley = painter.layout_no_wrap(text.clone(), font.clone(), ink);
    if galley.size().x + 6.0 < r.width() {
        let at = Pos2::new(r.left() + 3.0, r.center().y - galley.size().y / 2.0);
        if let Fill::Hatched(_) = fill {
            painter.rect_filled(
                Rect::from_min_size(at, galley.size()).expand(1.0),
                2.0,
                text_ground(fill, visuals.extreme_bg_color),
            );
        }
        painter.galley(at, galley, text_colour);
    }
}

/// Paints the parts of `lane` as they come, shape by shape: the plot without a kept tessellation (Measurements'
/// lanes item), a plot that moves (BC-3389), and a painter of opacity 0.
struct Painted<'a> {
    painter: &'a egui::Painter,
    lane: &'a Lane,
    font: &'a egui::FontId,
    visuals: &'a egui::Visuals,
}

impl Parts for Painted<'_> {
    fn shape(&mut self, shape: Shape) {
        self.painter.add(shape);
    }

    fn hatch(&mut self, clip: Rect, lines: impl Iterator<Item = Shape>) {
        let painter = self.painter.with_clip_rect(clip);
        for line in lines {
            painter.add(line);
        }
    }

    fn text(&mut self, segment: usize, rect: Rect) {
        segment_text(
            self.painter,
            self.lane.segments.get(segment),
            rect,
            self.font,
            self.visuals,
        );
    }
}

/// A part of a lane's tessellation, in the order the plot paints it: the shapes painted with the plot's clip rect,
/// the lines of a hatch with their own clip rect, or a segment whose text is painted at each pass ([`Parts`]).
#[derive(Debug, Clone, PartialEq)]
enum Part {
    Plot(Arc<Mesh>),
    Hatch(Rect, Arc<Mesh>),
    Text { segment: usize, rect: Rect },
}

/// Tessellates the parts of a lane as they come ([`Parts`]), each with the clip rect it is painted with and faded to
/// the painter's opacity, as the window tessellates the shapes they replace.
struct Tessellating<'a> {
    tessellator: &'a mut Tessellator,
    /// The plot's clip rect.
    clip: Rect,
    /// The opacity of the plot's painter ([`faded`]).
    opacity: f32,
    /// The mesh of the shapes since the last hatch or text, and how many shapes went into it.
    mesh: Mesh,
    shapes: usize,
    parts: Vec<Part>,
}

/// `mesh`, kept for many passes: without the room left over from the growth of its vectors.
fn kept_mesh(mut mesh: Mesh) -> Arc<Mesh> {
    mesh.vertices.shrink_to_fit();
    mesh.indices.shrink_to_fit();
    Arc::new(mesh)
}

/// `shape` with the colours a painter of opacity `opacity` gives it as it adds it (egui 0.37 `Painter::add`): below
/// 1, each colour but the placeholder multiplied by the opacity in gamma space. The window tessellates a shape after
/// that change; the kept tessellation is made after it too, and its meshes are added through a painter of opacity 1
/// (BC-3390: Bottlenecks is drawn at `DIMMED_OPACITY` while the window is disconnected, DEC-119).
fn faded(mut shape: Shape, opacity: f32) -> Shape {
    if opacity < 1.0 {
        adjust_colors(&mut shape, move |colour| {
            if *colour != Color32::PLACEHOLDER {
                *colour = colour.gamma_multiply(opacity);
            }
        });
    }
    shape
}

impl Tessellating<'_> {
    /// Ends the mesh of the plot's shapes when a shape went into it, whether or not the tessellator left it out: each
    /// shape painted starts the window's primitive of its clip rect, so the parts keep the window's primitives.
    fn end_mesh(&mut self) {
        if self.shapes > 0 {
            self.shapes = 0;
            let mesh = kept_mesh(std::mem::take(&mut self.mesh));
            self.parts.push(Part::Plot(mesh));
        }
    }

    /// The lane's parts.
    fn parts(mut self) -> Vec<Part> {
        self.end_mesh();
        self.parts
    }
}

impl Parts for Tessellating<'_> {
    fn shape(&mut self, shape: Shape) {
        self.tessellator.set_clip_rect(self.clip);
        self.tessellator
            .tessellate_shape(faded(shape, self.opacity), &mut self.mesh);
        self.shapes += 1;
    }

    fn hatch(&mut self, clip: Rect, lines: impl Iterator<Item = Shape>) {
        self.end_mesh();
        self.tessellator.set_clip_rect(clip);
        let mut mesh = Mesh::default();
        let mut any = false;
        for line in lines {
            self.tessellator
                .tessellate_shape(faded(line, self.opacity), &mut mesh);
            any = true;
        }
        if any {
            self.parts.push(Part::Hatch(clip, kept_mesh(mesh)));
        }
    }

    fn text(&mut self, segment: usize, rect: Rect) {
        self.end_mesh();
        self.parts.push(Part::Text { segment, rect });
    }
}

/// What the tessellation of the lanes depends on beside the lanes themselves (BC-2976): the plot's rect (the rows
/// and the x of each time), its clip rect (each hatch's clip rect, and what the tessellator leaves out), the range
/// drawn, the pixels per point and the tessellation options (rounding to pixels, feathering), the painter's opacity
/// (the colours, [`faded`]), and the theme's text and weak text colours (the outlines and the marks).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Geometry {
    rect: Rect,
    clip: Rect,
    range: (i64, i64),
    pixels_per_point: f32,
    options: TessellationOptions,
    opacity: f32,
    ink: (Color32, Color32),
}

/// The parts of each lane ([`Part`]): a lane is one mesh, cut after each hatch, whose lines are a mesh of their own
/// (they keep their clip rect), and after each segment wider than [`TEXT_ROOM_MIN`] with a text, which is laid out
/// at each pass and painted between the two meshes when it fits.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Drawing {
    lanes: Vec<Vec<Part>>,
}

impl Drawing {
    /// The parts of `lanes` drawn with `g`, tessellated as the window tessellates the shapes they replace: with the
    /// same pixels per point and options, each part with the clip rect it is painted with and faded to the painter's
    /// opacity. Rects, lines and polygons read neither the font atlas's size nor its prepared discs.
    fn of(lanes: &[Lane], g: &Geometry) -> Drawing {
        let mut tessellator = Tessellator::new(g.pixels_per_point, g.options, [1, 1], Vec::new());
        let mut drawn = Vec::with_capacity(lanes.len());
        for (i, lane) in lanes.iter().enumerate() {
            let mut out = Tessellating {
                tessellator: &mut tessellator,
                clip: g.clip,
                opacity: g.opacity,
                mesh: Mesh::default(),
                shapes: 0,
                parts: Vec::new(),
            };
            lane_parts(
                lane,
                row_of(g.rect, i),
                (g.range, g.rect.x_range()),
                g.clip,
                g.ink,
                &mut out,
            );
            drawn.push(out.parts());
        }
        Drawing { lanes: drawn }
    }

    /// The meshes of the drawing, lane by lane (tests).
    #[cfg(test)]
    pub(crate) fn meshes(&self) -> Vec<usize> {
        self.lanes
            .iter()
            .map(|parts| {
                parts
                    .iter()
                    .filter(|p| matches!(p, Part::Plot(_) | Part::Hatch(..)))
                    .count()
            })
            .collect()
    }
}

/// The drawing of a page's lanes kept between passes (item 312, BC-175): each lane's segments, hatches, outlines and
/// marks tessellated once per key of the caller `K`, which names what the lanes are built from (Bottlenecks: the
/// revision of its answer and its options), and [`Geometry`], then drawn at each pass as meshes. Before, each pass
/// added and tessellated a shape per segment (with Details on, about 19 000 over an answer of 4 096 runs).
///
/// The geometry holds the plot's screen position, which a scroll or a resize changes at every pass: a drawing is made
/// only for a plot that stands where the pass before drew it, and a pass whose plot moved draws the shapes one by one
/// (BC-3389: a drawing made at each such pass, left at the next, cost more than the shapes it replaced).
///
/// Bound: one drawing, replaced at each new key or geometry, and the geometry of the last pass; the drawing's size
/// follows the shapes of the lanes drawn: over Bottlenecks' largest answer (4 096 runs at 6 h, Details on, 1 280 x
/// 900 points) about 150 000 vertices and 562 000 indices, 5.0 MiB.
#[derive(Debug)]
pub struct KeptDrawing<K> {
    kept: Kept<(K, Geometry), Arc<Drawing>>,
    /// The geometry of the last pass drawn with this slot.
    last: Cell<Option<Geometry>>,
}

impl<K> Default for KeptDrawing<K> {
    fn default() -> Self {
        KeptDrawing {
            kept: Kept::default(),
            last: Cell::new(None),
        }
    }
}

impl<K: Clone> Clone for KeptDrawing<K> {
    fn clone(&self) -> Self {
        KeptDrawing {
            kept: self.kept.clone(),
            last: self.last.clone(),
        }
    }
}

impl<K: Clone + PartialEq> KeptDrawing<K> {
    /// The drawing of `lanes` with `geometry` for this pass: the kept one while `key` and `geometry` are those it was
    /// made for, a new one when the plot stands where the pass before drew it, and `None` when it moved since
    /// (BC-3389): that pass draws the shapes one by one.
    fn get(&self, key: &K, geometry: Geometry, lanes: &[Lane]) -> Option<Arc<Drawing>> {
        let still = self.last.replace(Some(geometry)) == Some(geometry);
        still.then(|| {
            self.kept.get((key.clone(), geometry), || {
                Arc::new(Drawing::of(lanes, &geometry))
            })
        })
    }

    /// The drawing kept now, whatever its key (tests).
    #[cfg(test)]
    pub(crate) fn kept(&self) -> Option<Arc<Drawing>> {
        self.kept.kept()
    }
}

/// How much wider than its room a text may be and still be kept whole, in points (BC-2972): a room worked out from
/// screen positions (the left gutter of Measurements' time column, the room left of the heat strip's cells) or from a
/// width plus a gap less that gap comes out a hair short of the width it was measured from in f32, at some positions
/// of a page and display scales (a name was cut at 74 of the 2 500 pixels of a 2 000-point page at 125 %). Half a
/// point runs into the gap after the text, never into the plot.
const ELIDE_SLACK: f32 = 0.5;

/// `text` cut to fit `width` points in `font`, ending with "…" when cut; whole when it fits, within
/// [`ELIDE_SLACK`].
pub fn elide(
    fonts: &mut egui::epaint::FontsView<'_>,
    text: &str,
    width: f32,
    font: &egui::FontId,
) -> String {
    let mut fits = |t: &str| {
        fonts
            .layout_no_wrap(t.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
            <= width + ELIDE_SLACK
    };
    if fits(text) {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    // The longest prefix that fits with the ellipsis (binary search over the character count).
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let candidate: String = chars.iter().take(mid).collect::<String>() + "\u{2026}";
        if fits(&candidate) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let kept: String = chars.iter().take(lo).collect();
    kept.trim_end().to_owned() + "\u{2026}"
}

/// The width of the name column for `lanes` in a widget `total` points wide: the widest name and the gap, within
/// [`LABEL_MIN`] and [`LABEL_MAX`] and at most [`LABEL_SHARE`] of `total`.
fn label_width(ui: &Ui, lanes: &[Lane], total: f32, font: &egui::FontId) -> f32 {
    let widest = ui.ctx().fonts_mut(|f| {
        lanes
            .iter()
            .map(|l| {
                f.layout_no_wrap(l.name.clone(), font.clone(), Color32::WHITE)
                    .size()
                    .x
            })
            .fold(0.0, f32::max)
    });
    let most = (total * LABEL_SHARE).clamp(LABEL_MIN, LABEL_MAX);
    (widest + NAME_GAP).clamp(LABEL_MIN, most)
}

/// The font of the lane names and the segments' texts.
fn font() -> egui::FontId {
    egui::FontId::proportional(12.0)
}

/// The room `names` take in a column of lane names: the widest of them and the gap before the plot, in the lanes'
/// font, unbounded (Measurements makes it part of its time column's left gutter, item 298, SD7).
pub fn names_width(ui: &Ui, names: &[&str]) -> f32 {
    let font = font();
    let widest = ui.ctx().fonts_mut(|f| {
        names
            .iter()
            .map(|n| {
                f.layout_no_wrap((*n).to_owned(), font.clone(), Color32::WHITE)
                    .size()
                    .x
            })
            .fold(0.0, f32::max)
    });
    widest + NAME_GAP
}

/// Draws `lanes` over `view` with the full available width: a column of lane names, each a label node (elided to
/// the column, whole on hover, LUI-30), and the plot, one AccessKit node named `name` with the value `value`. With
/// `kept`, the lanes are drawn from the tessellation kept in `kept.0` under the key `kept.1`, which changes whenever
/// `lanes` do, while the plot stands still (item 312, [`KeptDrawing`]).
pub fn show<K: Clone + PartialEq>(
    ui: &mut Ui,
    (name, value): (&str, &str),
    lanes: &[Lane],
    view: &View,
    kept: Option<(&KeptDrawing<K>, &K)>,
) -> Output {
    let font = font();
    let label = label_width(ui, lanes, ui.available_width(), &font);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        ui.vertical(|ui| {
            ui.set_width(label);
            ui.add_space(AXIS);
            for lane in lanes {
                lane_name(ui, lane, label, &font);
            }
        });
        let width = ui.available_width();
        plot(ui, (name, value), lanes, view, &font, (width, false), kept)
    })
    .inner
}

/// [`show`] in a time column (Measurements, item 298): the plot over the screen x range `plot_x`, which starts at or
/// after the left edge of the available room, and the names in the room left of it (elided to it, whole on hover);
/// the room right of the plot stays empty. A range that is not finite, or that starts before the room, puts the plot
/// at the room's left edge. The time labels are centred on their marks, as the charts' ([`centred_lefts`]); a mark
/// whose text is empty keeps its line only.
pub fn show_at(
    ui: &mut Ui,
    (name, value): (&str, &str),
    lanes: &[Lane],
    view: &View,
    plot_x: Rangef,
) -> Output {
    let font = font();
    let left = ui.available_rect_before_wrap().left();
    let names = if plot_x.min.is_finite() {
        (plot_x.min - left).max(0.0)
    } else {
        0.0
    };
    let width = if plot_x.span().is_finite() {
        plot_x.span().max(1.0)
    } else {
        ui.available_width().max(1.0)
    };
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        ui.vertical(|ui| {
            ui.set_width(names);
            ui.add_space(AXIS);
            for lane in lanes {
                lane_name(ui, lane, names, &font);
            }
        });
        plot::<()>(ui, (name, value), lanes, view, &font, (width, true), None)
    })
    .inner
}

/// One lane name in a `width`-point column: elided to fit, with the full name (or the lane's hover text) on hover.
fn lane_name(ui: &mut Ui, lane: &Lane, width: f32, font: &egui::FontId) {
    let shown = ui
        .ctx()
        .fonts_mut(|f| elide(f, &lane.name, width - NAME_GAP, font));
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, ROW), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &shown));
    if ui.is_rect_visible(rect) {
        ui.painter().text(
            Pos2::new(rect.left(), rect.center().y),
            egui::Align2::LEFT_CENTER,
            &shown,
            font.clone(),
            ui.visuals().text_color(),
        );
    }
    let hover = match &lane.hover {
        Some(h) => Some(h.clone()),
        None => (shown != lane.name).then(|| lane.name.clone()),
    };
    if let Some(h) = hover {
        response.on_hover_text(h);
    }
}

/// The plot of the lanes, `width` points wide: the axis (its labels centred on their marks when `centred`, after them
/// otherwise), the segments, outlines and marks (from the tessellation kept in `kept` under its key, when given and
/// the plot stands still), and the cursor.
fn plot<K: Clone + PartialEq>(
    ui: &mut Ui,
    (name, value): (&str, &str),
    lanes: &[Lane],
    view: &View,
    font: &egui::FontId,
    (width, centred): (f32, bool),
    kept: Option<(&KeptDrawing<K>, &K)>,
) -> Output {
    let height = AXIS + ROW * lanes.len() as f32;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), Sense::click());
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
    if response.clicked_by(egui::PointerButton::Primary) {
        response.request_focus();
    }
    if response.has_focus() {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    ..Default::default()
                },
            );
        });
    }
    let range = (view.from, view.to.max(view.from + 1));
    let xr = rect.x_range();
    let at_pos = |p: Pos2| {
        let lane = ((p.y - rect.top() - AXIS) / ROW).floor();
        let lane = (lane >= 0.0 && (lane as usize) < lanes.len()).then_some(lane as usize);
        (lane, t_at(p.x, range, xr))
    };
    let clicked_at = response
        .clicked_by(egui::PointerButton::Primary)
        .then(|| response.interact_pointer_pos())
        .flatten()
        .map(|p| at_pos(p).1);
    let hovered = response.hover_pos().and_then(|p| match at_pos(p) {
        (Some(lane), t) => Some((lane, t)),
        (None, _) => None,
    });
    if !ui.is_rect_visible(rect) {
        return Output {
            response,
            clicked_at,
            hovered,
        };
    }
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals();
    let text_colour = visuals.text_color();
    let weak = visuals.weak_text_color();
    // The axis: a label after each mark, or centred on it in a time column (item 298), left out where it would touch
    // the label before it (BC-2967); a mark whose text is empty keeps its line only.
    let mut labels = Vec::new();
    for (t, label) in &view.ticks {
        let x = x_of(*t, range, xr);
        if !(xr.min..=xr.max).contains(&x) {
            continue;
        }
        painter.line_segment(
            [
                Pos2::new(x, rect.top() + AXIS - 3.0),
                Pos2::new(x, rect.bottom()),
            ],
            Stroke::new(1.0, visuals.faint_bg_color),
        );
        if label.is_empty() {
            continue;
        }
        labels.push((
            x,
            painter.layout_no_wrap(label.clone(), font.clone(), text_colour),
        ));
    }
    let marks: Vec<(f32, f32)> = labels.iter().map(|(x, g)| (*x, g.size().x)).collect();
    let lefts = if centred {
        centred_lefts(&marks, xr)
    } else {
        label_lefts(&marks, xr)
    };
    for ((_, galley), left) in labels.into_iter().zip(lefts) {
        if let Some(left) = left {
            painter.galley(Pos2::new(left, rect.top()), galley, text_colour);
        }
    }
    let clip = painter.clip_rect();
    let ink = (text_colour, weak);
    // Item 312: the tessellation kept by the caller, faded to the painter's opacity (BC-3390: the page is dimmed while
    // the window is disconnected, DEC-119), while the plot stands still (BC-3389). At opacity 0 the shapes are drawn
    // one by one: the painter adds an empty shape in place of each.
    let drawing = kept
        .filter(|_| painter.opacity() > 0.0)
        .and_then(|(slot, key)| {
            let geometry = Geometry {
                rect,
                clip,
                range,
                pixels_per_point: painter.pixels_per_point(),
                options: ui.ctx().tessellation_options(|o| *o),
                opacity: painter.opacity(),
                ink,
            };
            slot.get(key, geometry, lanes)
        });
    // The kept meshes are faded already: a painter of opacity 1 adds them as they are (one that fades would fade a copy
    // of each mesh at every pass, after the tessellation instead of before it).
    let mut opaque = painter.clone();
    opaque.set_opacity(1.0);
    for (i, lane) in lanes.iter().enumerate() {
        let row = row_of(rect, i);
        painter.rect_filled(row, 0.0, visuals.extreme_bg_color);
        match &drawing {
            Some(drawing) => {
                for part in drawing.lanes.get(i).into_iter().flatten() {
                    match part {
                        Part::Plot(mesh) => {
                            opaque.add(Shape::Mesh(Arc::clone(mesh)));
                        }
                        Part::Hatch(clip, mesh) => {
                            opaque
                                .with_clip_rect(*clip)
                                .add(Shape::Mesh(Arc::clone(mesh)));
                        }
                        Part::Text { segment, rect } => {
                            segment_text(
                                &painter,
                                lane.segments.get(*segment),
                                *rect,
                                font,
                                visuals,
                            );
                        }
                    }
                }
            }
            None => {
                let mut out = Painted {
                    painter: &painter,
                    lane,
                    font,
                    visuals,
                };
                lane_parts(lane, row, (range, xr), clip, ink, &mut out);
            }
        }
    }
    if let Some(c) = view.cursor {
        let x = x_of(c, range, xr);
        if (xr.min..=xr.max).contains(&x) {
            painter.line_segment(
                [Pos2::new(x, rect.top() + AXIS), Pos2::new(x, rect.bottom())],
                Stroke::new(2.0, visuals.selection.stroke.color),
            );
        }
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            2.0,
            visuals.selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
    Output {
        response,
        clicked_at,
        hovered,
    }
}

/// Black or white, whichever has the higher WCAG 2 contrast with the opaque colour `fill`.
fn contrast(fill: Color32) -> Color32 {
    let ratio = crate::ui::contrast;
    if ratio(Color32::BLACK, fill) >= ratio(Color32::WHITE, fill) {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

#[cfg(test)]
mod drawn_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn covers(range: (i64, i64), pieces: &[Piece]) -> Result<(), String> {
        let mut at = range.0;
        for p in pieces {
            if p.from != at || p.to <= p.from {
                return Err(format!("piece {p:?} at {at}"));
            }
            at = p.to;
        }
        if at != range.1 {
            return Err(format!("ends at {at}, not {}", range.1));
        }
        Ok(())
    }

    #[test]
    fn spans_and_gaps_cover_the_range() {
        let pieces = cover((0, 100), &[(10, 20), (20, 30), (50, 120)]);
        assert_eq!(
            pieces,
            [
                Piece {
                    from: 0,
                    to: 10,
                    span: None
                },
                Piece {
                    from: 10,
                    to: 20,
                    span: Some(0)
                },
                Piece {
                    from: 20,
                    to: 30,
                    span: Some(1)
                },
                Piece {
                    from: 30,
                    to: 50,
                    span: None
                },
                Piece {
                    from: 50,
                    to: 100,
                    span: Some(2)
                },
            ]
        );
        assert_eq!(
            cover((0, 10), &[]),
            [Piece {
                from: 0,
                to: 10,
                span: None
            }]
        );
    }

    /// UIR-40: whatever the spans (in order, overlapping, outside the range, empty), the pieces cover the range once,
    /// in order and without overlap, and every span piece lies within its span.
    #[test]
    fn pieces_cover_the_range_without_overlap() {
        perfy_testkit::check("lanes-cover", 2000, |rng, _| {
            let from = rng.range_i64(-1_000, 1_000);
            let to = from + rng.range_i64(1, 5_000);
            let n = rng.below(20) as usize;
            let mut spans: Vec<(i64, i64)> = (0..n)
                .map(|_| {
                    let a = rng.range_i64(from - 500, to + 500);
                    (a, a + rng.range_i64(-10, 800))
                })
                .collect();
            if rng.chance(0.5) {
                spans.sort_unstable();
            }
            let pieces = cover((from, to), &spans);
            covers((from, to), &pieces)?;
            for p in &pieces {
                if let Some(i) = p.span {
                    let (a, b) = spans[i];
                    if p.from < a || p.to > b {
                        return Err(format!("{p:?} outside span {i} {:?}", spans[i]));
                    }
                }
            }
            Ok(())
        });
    }

    /// Bug class BC-230: the text of a hatched segment ("Capped (vsync)") was picked against the hatch colour, white
    /// on the light theme's mostly white hatch.
    #[test]
    fn text_on_a_hatch_takes_the_theme_colour() {
        let light = egui::Visuals::light();
        let grey = light.weak_text_color();
        // The former choice, against the hatch colour, differs from the theme's text colour.
        assert_ne!(contrast(grey), light.text_color());
        let lane = light.extreme_bg_color;
        assert_eq!(
            ink(Fill::Hatched(grey), light.text_color(), lane),
            light.text_color()
        );
        assert_eq!(
            ink(
                Fill::Solid(Color32::from_rgb(250, 230, 70)),
                light.text_color(),
                lane
            ),
            Color32::BLACK
        );
        assert_eq!(
            ink(
                Fill::Solid(Color32::from_rgb(0, 34, 80)),
                light.text_color(),
                lane
            ),
            Color32::WHITE
        );
    }

    /// BC-230 (M5.236): the text of a hatched segment (the Timeline's capped state and gaps, hatched in the weak
    /// text colour) reaches the WCAG 2 floor of 4.5:1 against what is right behind it, in both themes; against the
    /// hatch lines alone it does not.
    #[test]
    fn text_on_a_hatch_meets_the_contrast_floor() {
        use crate::ui::{MIN_CONTRAST, contrast as ratio, visuals};
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let v = visuals(theme);
            let fill = Fill::Hatched(v.weak_text_color());
            let text = ink(fill, v.text_color(), v.extreme_bg_color);
            let ground = text_ground(fill, v.extreme_bg_color);
            let r = ratio(text, ground);
            assert!(r >= MIN_CONTRAST, "{theme:?}: {r:.2}:1");
            assert!(ratio(text, v.weak_text_color()) < MIN_CONTRAST, "{theme:?}");
        }
    }

    /// LUI-30: a name that fits is kept whole; a longer one keeps the longest prefix that fits with "…".
    #[test]
    fn long_names_are_elided_to_the_width() {
        let ctx = egui::Context::default();
        let font = egui::FontId::proportional(12.0);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.ctx().fonts_mut(|f| {
                let name = "Disk WDC WD80EAZZ-00BKLB0";
                let whole = f
                    .layout_no_wrap(name.to_owned(), font.clone(), Color32::WHITE)
                    .size()
                    .x;
                assert_eq!(elide(f, name, whole + 1.0, &font), name);
                let cut = elide(f, name, whole / 2.0, &font);
                assert!(cut.ends_with('\u{2026}') && cut.len() < name.len(), "{cut}");
                let width = f
                    .layout_no_wrap(cut.clone(), font.clone(), Color32::WHITE)
                    .size()
                    .x;
                assert!(width <= whole / 2.0 + ELIDE_SLACK, "{cut}: {width}");
                assert_eq!(elide(f, name, 0.0, &font), "\u{2026}");
            })
        });
        out.textures_delta.clear();
    }

    /// BC-2972 (F5 of the review of item 298): a name keeps its whole text in the room measured for it, however that
    /// room is worked out. Measurements' left gutter is the widest name and the gap after it (`names_width`); the
    /// lanes (`show_at`) and the heat strip give each name the room between the left of the page and the plot, less
    /// the gap, from screen positions, which f32 can leave a hair short of the width it was measured from: the name
    /// was cut ("Not record…") at about a sixth of the positions at 100 % and a third at 150 %. Every name the gutter
    /// is measured from, at 100, 125 and 150 % and at every pixel of a 2 000-point page.
    #[test]
    fn a_name_keeps_its_measured_room_wherever_the_page_stands() {
        let font = egui::FontId::proportional(12.0);
        let names = [
            "Workload",
            "Limited by",
            "Not recorded",
            "CCD 0 (V-Cache)",
            "cores 0\u{2013}15",
            "E-cores 2",
        ];
        for ppp in [1.0f32, 1.25, 1.5] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(ppp);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                for name in names {
                    let gutter = names_width(ui, &[name]);
                    let cut: Vec<f32> = ui.ctx().fonts_mut(|f| {
                        (0..(2_000.0 * ppp) as u32)
                            .map(|px| px as f32 / ppp)
                            .filter(|left| {
                                // The plot's left edge as `TimeColumn::plot_x` gives it, and the room left of it.
                                let plot = left + gutter;
                                elide(f, name, plot - left - NAME_GAP, &font) != name
                            })
                            .collect()
                    });
                    assert!(
                        cut.is_empty(),
                        "{name} at {ppp}: cut at {} positions, the first at {:?}",
                        cut.len(),
                        cut.first()
                    );
                }
            });
            out.textures_delta.clear();
        }
    }

    /// Bug class BC-230: a segment shaded by its confidence is translucent; its text colour was chosen from the
    /// premultiplied channels, which read dark, so the light theme's faint fills (Idle, a low-confidence run) got
    /// white text on a light grey at about 2:1. The text of every solid fill the Timeline draws, at every shade,
    /// reaches the 4.5:1 floor against the fill as drawn over the lane, in both themes.
    #[test]
    fn text_on_a_translucent_fill_meets_the_contrast_floor() {
        use crate::ui::{MIN_CONTRAST, contrast as ratio, visuals};
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let v = visuals(theme);
            let lane = v.extreme_bg_color;
            let mut fills = vec![v.text_color(), v.weak_text_color()];
            fills.extend(crate::ui::palette::colours(v.dark_mode));
            for c in fills {
                for shade in [0.2, 0.35, 0.5, 0.75, 1.0] {
                    let fill = Fill::Solid(c.gamma_multiply(shade));
                    let r = ratio(ink(fill, v.text_color(), lane), text_ground(fill, lane));
                    assert!(r >= MIN_CONTRAST, "{theme:?} {c:?} at {shade}: {r:.2}:1");
                }
            }
        }
        // A faint grey over white is light: black text, not white.
        let light = visuals(egui::Theme::Light);
        let faint = Fill::Solid(light.weak_text_color().gamma_multiply(0.6));
        assert_eq!(
            ink(faint, light.text_color(), light.extreme_bg_color),
            Color32::BLACK
        );
    }

    #[test]
    fn times_and_positions_map_both_ways() {
        let x = Rangef::new(100.0, 1100.0);
        let range = (0, 1_000_000);
        assert_eq!(x_of(500_000, range, x), 600.0);
        assert_eq!(t_at(600.0, range, x), 500_000);
        // Outside the plot: clamped to the range's first and last µs.
        assert_eq!(t_at(50.0, range, x), 0);
        assert_eq!(t_at(5_000.0, range, x), 999_999);
    }

    /// BC-761: the times of a reply (a run, an episode, an event) may be any `i64`, and so may the range: the
    /// mapping never overflows and stays finite (the property test of tests/ui_faults.rs found `t - from`).
    #[test]
    fn extreme_times_map_without_overflow() {
        let x = Rangef::new(100.0, 1100.0);
        let extremes = [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX];
        for from in extremes {
            for to in extremes {
                for t in extremes {
                    assert!(!x_of(t, (from, to), x).is_nan(), "{t} in {from}..{to}");
                }
                let at = t_at(600.0, (from, to), x);
                assert!(at >= from.min(to) || to < from, "{at}");
            }
        }
        assert_eq!(cover((0, 10), &[(i64::MIN, i64::MAX)]).len(), 1);
    }

    /// Item 295 (BC-2967): each label of the time axis starts 2 points after its mark and stays within the plot, and
    /// a label that would touch the one before it is left out: "13:03:30" labels (about 52 points at 12 points) on
    /// marks 90 points apart, the last 20 points from the end of a 300-point plot. Before, that last label was drawn
    /// before its mark, from 230 to 282 points, over the one before it (192 to 244).
    #[test]
    fn axis_labels_never_overlap() {
        let x = Rangef::new(0.0, 300.0);
        assert_eq!(
            label_lefts(
                &[(10.0, 52.0), (100.0, 52.0), (190.0, 52.0), (280.0, 52.0)],
                x
            ),
            [Some(12.0), Some(102.0), Some(192.0), None]
        );
        // With room, a label at the end moves in.
        assert_eq!(
            label_lefts(&[(10.0, 40.0), (280.0, 40.0)], x),
            [Some(12.0), Some(260.0)]
        );
    }

    /// Item 298: in a time column each label is centred on its mark, as the charts' labels are; one that would touch
    /// the label before it is left out (BC-2967), and none crosses an end of the plot.
    #[test]
    fn labels_in_a_time_column_are_centred_on_their_marks() {
        let x = Rangef::new(0.0, 300.0);
        assert_eq!(
            centred_lefts(&[(60.0, 40.0), (150.0, 52.0), (180.0, 40.0)], x),
            [Some(40.0), Some(124.0), None]
        );
        assert_eq!(centred_lefts(&[(290.0, 40.0)], x), [Some(260.0)]);
    }
}
