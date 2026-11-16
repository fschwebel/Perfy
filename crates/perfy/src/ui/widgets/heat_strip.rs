//! The CPU heat strip of ui-review-2026-10-06.md §3.1, one widget in two layouts over the topology of
//! [`crate::ui::cpu_view`]:
//!
//! - Now ([`now`]): one 14 x 14-point cell per logical processor, grouped per CCD under a "CCD 0" label, one column
//!   per core with the SMT siblings stacked. The groups wrap to the width the strip is given, and a group wider
//!   than it wraps its cores (PG-08). Each cell is an AccessKit node (`CPU 11: load`).
//! - History ([`history`]): one row per logical processor in the order CCD > core > SMT, a 1-point separator between
//!   CCDs, a row-group label ("CCD 0", "cores 0–7") per CCD left of the cells, and one column per query column,
//!   placed by the caller under the chart's time axis. The cells are an image built once per answer
//!   ([`HistoryImage`]). The strip is one AccessKit node with a text summary; it reports the row under the pointer
//!   and the row clicked.
//!
//! Colours come from a sequential, colour-blind-safe map of the cividis class over 0-100 % Load, the same in both
//! themes. A cell without data is not filled (transparent); a parked logical processor is hatched with no fill.
//! [`caption`] draws the scale.

use crate::ui::cpu_view::{Logical, Topology, logical_label};
use crate::ui::format::{FormatProfile, with_unit};
use eframe::egui::{
    self, Color32, FontId, Rangef, Rect, Response, Sense, Stroke, Ui, Vec2, WidgetInfo, WidgetType,
    pos2, vec2,
};

/// What one cell shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cell {
    /// Load in percent (0-100).
    Load(f32),
    /// A parked logical processor: hatched, no fill.
    Parked,
    /// No sample: transparent.
    Missing,
}

impl Cell {
    /// The accessible value: "87 %", "parked" or "no data".
    pub fn text(self, profile: &FormatProfile) -> String {
        match self {
            Cell::Load(v) if v.is_finite() => with_unit(&profile.number(f64::from(v), 0), "%"),
            Cell::Load(_) | Cell::Missing => "no data".to_owned(),
            Cell::Parked => "parked".to_owned(),
        }
    }
}

/// The cividis map (Nuñez, Anderton and Renslow, 2018) in 18 steps from 0 to 100 %: dark blue to yellow, with
/// lightness increasing throughout, readable with colour-vision deficiencies.
pub const CIVIDIS: [[u8; 3]; 18] = [
    [0, 32, 76],
    [0, 42, 102],
    [0, 52, 110],
    [39, 63, 108],
    [60, 74, 107],
    [76, 85, 107],
    [91, 95, 109],
    [104, 106, 112],
    [117, 117, 117],
    [131, 129, 120],
    [146, 140, 120],
    [161, 152, 118],
    [176, 165, 114],
    [192, 177, 109],
    [209, 191, 102],
    [225, 204, 92],
    [243, 219, 79],
    [255, 233, 69],
];

/// The colour of `load` percent, clamped to 0-100 %; linear between the steps of [`CIVIDIS`]. NaN maps to 0 %.
pub fn colour(load: f32) -> Color32 {
    let last = CIVIDIS.len() - 1;
    let t = if load.is_finite() {
        (load / 100.0).clamp(0.0, 1.0) * last as f32
    } else {
        0.0
    };
    let i = (t.floor() as usize).min(last - 1);
    let f = t - i as f32;
    let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * f).round() as u8;
    let (Some(&a), Some(&b)) = (CIVIDIS.get(i), CIVIDIS.get(i + 1)) else {
        return Color32::GRAY;
    };
    Color32::from_rgb(mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2]))
}

/// Side of a Now cell in points.
pub const NOW_CELL: f32 = 14.0;
/// Space between Now cells.
pub const NOW_GAP: f32 = 2.0;
/// Height of the "CCD 0" label above each Now group.
pub const NOW_LABEL: f32 = 16.0;
/// Space between two Now groups.
pub const NOW_GROUP_GAP: f32 = 14.0;
/// Space between two rows of Now groups, and between the rows of cores of a group that wraps (PG-08).
pub const NOW_ROW_GAP: f32 = 6.0;

/// The Now layout, relative to the strip's top-left corner.
#[derive(Debug, Clone, PartialEq)]
pub struct NowLayout {
    /// The top-left corner of every logical processor's cell.
    pub cells: Vec<(Logical, Vec2)>,
    /// The position of each group's "CCD 0" label, by (package, group).
    pub labels: Vec<((u16, u16), Vec2)>,
    pub size: Vec2,
}

/// The Now layout of `t` within `max_width` points (PG-08): the groups left to right, each with one column per core
/// and one row per SMT rank, and its label above it. A group that does not fit beside the previous ones starts a new
/// row of groups; a group wider than `max_width` wraps its cores in rows of as many columns as fit, at least one.
/// `f32::INFINITY` lays every group in one row.
pub fn now_layout(t: &Topology, max_width: f32) -> NowLayout {
    let step = NOW_CELL + NOW_GAP;
    let max_width = if max_width.is_nan() {
        f32::INFINITY
    } else {
        max_width
    };
    // The columns of one group that fit: floor((max_width + gap) / step), at least one (the cast saturates).
    let fit = ((max_width + NOW_GAP) / step).floor().max(1.0) as usize;
    let mut layout = NowLayout {
        cells: Vec::new(),
        labels: Vec::new(),
        size: Vec2::ZERO,
    };
    // The left edge of the next group, the top and height of the current row of groups, and whether it has one.
    let (mut x0, mut y0, mut row_height, mut in_row) = (0.0f32, 0.0f32, 0.0f32, false);
    for ccd in &t.ccds {
        let ranks = ccd.cores.iter().map(|k| k.lps.len()).max().unwrap_or(0);
        let columns = ccd.cores.len().min(fit);
        let per_row = columns.max(1);
        let core_rows = ccd.cores.len().div_ceil(per_row);
        let width = (columns as f32 * step - NOW_GAP).max(0.0);
        // One row of cores: its SMT ranks and the gap to the next row of cores.
        let block = ranks as f32 * step + NOW_ROW_GAP;
        let height = NOW_LABEL + (core_rows as f32 * block - NOW_ROW_GAP - NOW_GAP).max(0.0);
        if in_row && x0 + NOW_GROUP_GAP + width > max_width {
            y0 += row_height + NOW_ROW_GAP;
            (x0, row_height, in_row) = (0.0, 0.0, false);
        }
        if in_row {
            x0 += NOW_GROUP_GAP;
        }
        layout.labels.push(((ccd.package, ccd.ccd), vec2(x0, y0)));
        for (i, core) in ccd.cores.iter().enumerate() {
            let x = x0 + (i % per_row) as f32 * step;
            let top = y0 + NOW_LABEL + (i / per_row) as f32 * block;
            for (row, &lp) in core.lps.iter().enumerate() {
                let logical = Logical {
                    package: ccd.package,
                    ccd: ccd.ccd,
                    core: core.core,
                    lp,
                    smt: u16::try_from(row).unwrap_or(u16::MAX),
                };
                layout
                    .cells
                    .push((logical, vec2(x, top + row as f32 * step)));
            }
        }
        x0 += width;
        layout.size.x = layout.size.x.max(x0);
        row_height = row_height.max(height);
        in_row = true;
    }
    layout.size.y = y0 + row_height;
    layout
}

/// Draws the Now layout. `cell_of` gives each logical processor's cell and its hover text ("CPU 11 (CCD 0 core 5,
/// SMT 1): 87 %, effective clock 5.08 GHz, not parked"); an empty hover text shows the position only.
pub fn now(
    ui: &mut Ui,
    t: &Topology,
    profile: &FormatProfile,
    cell_of: impl Fn(&Logical) -> (Cell, String),
) -> Response {
    // PG-08: the groups wrap to the width left in the card (24 cores in five groups take 430 points in one row).
    let layout = now_layout(t, ui.available_width());
    let (rect, response) = ui.allocate_exact_size(layout.size, Sense::hover());
    let painter = ui.painter_at(rect.expand(1.0));
    let ink = ui.visuals().text_color();
    // One group of all cores is no level to name: the label space stays, the label is not drawn.
    let labelled = if t.is_single_group() {
        &[][..]
    } else {
        &layout.labels[..]
    };
    for ((package, ccd), offset) in labelled {
        painter.text(
            rect.min + *offset,
            egui::Align2::LEFT_TOP,
            t.label(*package, *ccd),
            FontId::proportional(12.0),
            ink,
        );
    }
    for (logical, offset) in &layout.cells {
        let cell_rect = Rect::from_min_size(rect.min + *offset, Vec2::splat(NOW_CELL));
        let (cell, hover) = cell_of(logical);
        paint_cell(&painter, cell_rect, cell, ink);
        let name = format!("{}: load", logical_label(logical.lp));
        let value = cell.text(profile);
        let id = ui.id().with(("heat-strip-now", logical.lp));
        let r = ui.interact(cell_rect, id, Sense::hover());
        r.widget_info(|| {
            let mut info = WidgetInfo::labeled(WidgetType::Other, true, &name);
            info.current_text_value = Some(value.clone());
            info
        });
        r.on_hover_text(if hover.is_empty() {
            t.tooltip(logical)
        } else {
            hover
        });
    }
    response
}

/// Height of a History row in points.
pub const HISTORY_ROW: f32 = 4.0;
/// Separator between two CCDs in the History layout.
pub const HISTORY_SEPARATOR: f32 = 1.0;

/// The History rows: every logical processor in the order CCD > core > SMT with the y of its row, a separator
/// between CCDs; and the strip's height.
pub fn history_rows(t: &Topology) -> (Vec<(Logical, f32)>, f32) {
    let mut rows = Vec::new();
    let mut y = 0.0;
    let mut previous: Option<(u16, u16)> = None;
    for l in t.logical() {
        if previous.is_some_and(|p| p != (l.package, l.ccd)) {
            y += HISTORY_SEPARATOR;
        }
        previous = Some((l.package, l.ccd));
        rows.push((l, y));
        y += HISTORY_ROW;
    }
    (rows, y)
}

/// The rectangles a History image is drawn in: one per CCD, whose rows are contiguous in the image and on the
/// screen between two separators, as (screen rectangle, texture rectangle). The columns span `columns_x`; `top` is
/// the strip's top.
pub fn history_quads(rows: &[(Logical, f32)], columns_x: Rangef, top: f32) -> Vec<(Rect, Rect)> {
    let n = rows.len().max(1) as f32;
    let mut quads = Vec::new();
    let mut start = 0;
    while let Some(first) = rows.get(start) {
        let group = (first.0.package, first.0.ccd);
        let end = rows
            .iter()
            .skip(start)
            .position(|(l, _)| (l.package, l.ccd) != group)
            .map_or(rows.len(), |k| start + k);
        let last_y = rows.get(end.saturating_sub(1)).map_or(first.1, |r| r.1);
        let (y0, y1) = (top + first.1, top + last_y + HISTORY_ROW);
        quads.push((
            Rect::from_x_y_ranges(columns_x, y0..=y1),
            Rect::from_min_max(pos2(0.0, start as f32 / n), pos2(1.0, end as f32 / n)),
        ));
        start = end;
    }
    quads
}

/// The row at `y` points below the top of a History strip, if any (not on a separator).
pub fn history_row_at(rows: &[(Logical, f32)], y: f32) -> Option<Logical> {
    rows.iter()
        .find(|(_, top)| (*top..*top + HISTORY_ROW).contains(&y))
        .map(|(l, _)| *l)
}

/// The row-group label of a core group in two lines: its name ("CCD 0", with " (V-Cache)" on the V-Cache CCD,
/// VCACHE-LABELS; "P-cores"; "E-cores 2"; "All cores") and "cores 0–7".
fn group_label_in(t: &Topology, ccd: &crate::ui::cpu_view::Ccd) -> String {
    t.group_cores_label(ccd).replacen(" \u{b7} ", "\n", 1)
}

/// Each line of the History strip's row-group labels ([`group_label_in`]), in strip order: what the page's left gutter
/// is measured from (SD7, item 298).
pub fn history_label_lines(t: &Topology) -> Vec<String> {
    t.ccds
        .iter()
        .flat_map(|ccd| {
            group_label_in(t, ccd)
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The room between a row-group label and the cells, in points (the lanes' gap before their plot).
const LABEL_GAP: f32 = 6.0;

/// [`group_label_in`] for a topology of CCDs with the relative V-Cache rule only.
#[cfg(test)]
fn group_label(ccd: &crate::ui::cpu_view::Ccd, vcache: Option<u16>) -> String {
    let t = Topology {
        vcache,
        ..Topology::default()
    };
    group_label_in(&t, ccd)
}

/// What the pointer did on a History strip.
#[derive(Debug, Clone)]
pub struct HistoryStrip {
    pub response: Response,
    /// The row under the pointer, and the pointer's x.
    pub hovered: Option<(Logical, f32)>,
    /// The row clicked.
    pub clicked: Option<Logical>,
}

/// The cells of a History strip as an image of one texel per cell: a texel column per query column, a texel row
/// per logical processor in strip order ([`history_rows`]). It is built and uploaded once per answer and drawn as
/// one textured rectangle per CCD (UIR-38): as a mesh, 32 x 2 048 cells were 262 144 vertices to build and
/// tessellate at every frame. A cell without data, or parked, is transparent; parked cells are hatched over it.
#[derive(Clone)]
pub struct HistoryImage {
    texture: egui::TextureHandle,
    columns: usize,
    /// The parked cells: row in strip order, column.
    parked: Vec<(usize, usize)>,
}

impl HistoryImage {
    /// The image of `columns` columns of `t`'s logical processors; `cell_of` gives the cell of a logical processor
    /// in a column (the column maximum on the raw tier, the bucket mean on rollup tiers). `name` names the texture.
    pub fn new(
        ctx: &egui::Context,
        name: &str,
        t: &Topology,
        columns: usize,
        cell_of: impl Fn(&Logical, usize) -> Cell,
    ) -> HistoryImage {
        let (rows, _) = history_rows(t);
        let (width, height) = (columns.max(1), rows.len().max(1));
        let mut pixels = vec![Color32::TRANSPARENT; width * height];
        let mut parked = Vec::new();
        for (r, (logical, _)) in rows.iter().enumerate() {
            for c in 0..columns {
                match cell_of(logical, c) {
                    Cell::Load(v) if v.is_finite() => {
                        if let Some(pixel) = pixels.get_mut(r * width + c) {
                            *pixel = colour(v);
                        }
                    }
                    Cell::Parked => parked.push((r, c)),
                    Cell::Load(_) | Cell::Missing => {}
                }
            }
        }
        let image = egui::ColorImage::new([width, height], pixels);
        HistoryImage {
            texture: ctx.load_texture(name, image, egui::TextureOptions::NEAREST),
            columns,
            parked,
        }
    }

    /// The number of columns.
    pub fn columns(&self) -> usize {
        self.columns
    }
}

/// Draws the History layout across the available width: cells between `cells_x` (the screen x range of the
/// chart's plot), row-group labels left of it, each line elided to the room left of the cells and whole on hover
/// (SD7, item 298: the page's gutter is measured from them, at most 200 points). The columns of `image` span the
/// screen x range `columns_x` evenly, so that each stands under its time. The strip is one AccessKit node named
/// `name` whose value is `summary` ("busiest: CPU 3, 92 % at 13:42").
pub fn history(
    ui: &mut Ui,
    t: &Topology,
    cells_x: Rangef,
    columns_x: Rangef,
    image: &HistoryImage,
    name: &str,
    summary: &str,
) -> HistoryStrip {
    let (rows, height) = history_rows(t);
    let width = ui.available_width().max(1.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let text_colour = ui.visuals().text_color();
    let label_painter = ui.painter_at(Rect::from_x_y_ranges(
        rect.left()..=cells_x.min.max(rect.left()),
        rect.y_range().expand(16.0),
    ));
    let font = FontId::proportional(12.0);
    let room = cells_x.min - rect.left() - LABEL_GAP;
    // The labels cut to their room, with the place and the whole text of each one that was cut.
    let mut cut: Vec<(Rect, String)> = Vec::new();
    for ccd in &t.ccds {
        if let Some((_, y)) = rows
            .iter()
            .find(|(l, _)| (l.package, l.ccd) == (ccd.package, ccd.ccd))
        {
            let whole = group_label_in(t, ccd);
            let shown: Vec<String> = ui.ctx().fonts_mut(|f| {
                whole
                    .lines()
                    .map(|line| crate::ui::lanes::elide(f, line, room, &font))
                    .collect()
            });
            let shown = shown.join("\n");
            let galley = label_painter.layout_no_wrap(shown.clone(), font.clone(), text_colour);
            let at = rect.min + vec2(0.0, *y);
            if shown != whole {
                cut.push((Rect::from_min_size(at, galley.size()), whole));
            }
            label_painter.galley(at, galley, text_colour);
        }
    }
    if let Some(p) = response.hover_pos()
        && let Some((_, whole)) = cut.iter().find(|(r, _)| r.contains(p))
    {
        response.clone().on_hover_text_at_pointer(whole);
    }
    let cells = Rect::from_x_y_ranges(cells_x, rect.y_range());
    let painter = ui.painter_at(cells.intersect(rect));
    for (screen, uv) in history_quads(&rows, columns_x, rect.top()) {
        painter.image(image.texture.id(), screen, uv, Color32::WHITE);
    }
    let step = columns_x.span() / image.columns.max(1) as f32;
    for &(r, c) in &image.parked {
        let x = columns_x.min + c as f32 * step;
        let y = rect.top() + rows.get(r).map_or(0.0, |(_, y)| *y);
        let cell_rect = Rect::from_x_y_ranges(x..=x + step, y..=y + HISTORY_ROW);
        hatch(&painter, cell_rect, Stroke::new(1.0, text_colour));
    }
    let row_under = |p: egui::Pos2| {
        cells
            .contains(p)
            .then(|| history_row_at(&rows, p.y - rect.top()))
            .flatten()
    };
    let hovered = response
        .hover_pos()
        .and_then(|p| row_under(p).map(|l| (l, p.x)));
    let clicked = if response.clicked() {
        response.interact_pointer_pos().and_then(row_under)
    } else {
        None
    };
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(WidgetType::Other, true, name);
        info.current_text_value = Some(summary.to_owned());
        info
    });
    HistoryStrip {
        response,
        hovered,
        clicked,
    }
}

/// The scale under a strip: the colour bar from 0 % to 100 % and `text` ("column maximum, raw samples"), left out
/// when empty so that no empty label node reaches AccessKit. The text wraps under the bar when it does not fit
/// beside it (BC-305: kept on one line, it widened the History page past a 900-point window).
pub fn caption(ui: &mut Ui, text: &str) -> Response {
    ui.horizontal_wrapped(|ui| {
        ui.label(with_unit("0", "%"));
        let (rect, _) = ui.allocate_exact_size(vec2(120.0, 10.0), Sense::hover());
        let mut mesh = egui::Mesh::default();
        let steps = 60;
        let w = rect.width() / steps as f32;
        for i in 0..steps {
            let r = Rect::from_min_size(
                pos2(rect.left() + i as f32 * w, rect.top()),
                vec2(w, rect.height()),
            );
            mesh.add_colored_rect(r, colour(i as f32 * 100.0 / (steps - 1) as f32));
        }
        ui.painter().add(egui::Shape::mesh(mesh));
        ui.label(format!("{} Load", with_unit("100", "%")));
        if !text.is_empty() {
            ui.label(text);
        }
    })
    .response
}

/// Fills a Now cell, hatches it when parked, or outlines it faintly when it has no data.
fn paint_cell(painter: &egui::Painter, r: Rect, cell: Cell, ink: Color32) {
    match cell {
        Cell::Load(v) if v.is_finite() => {
            painter.rect_filled(r, 2.0, colour(v));
        }
        Cell::Parked => {
            hatch(painter, r, Stroke::new(1.0, ink));
            painter.rect_stroke(r, 2.0, Stroke::new(1.0, ink), egui::StrokeKind::Inside);
        }
        Cell::Load(_) | Cell::Missing => {
            painter.rect_stroke(
                r,
                2.0,
                Stroke::new(1.0, ink.gamma_multiply(0.4)),
                egui::StrokeKind::Inside,
            );
        }
    }
}

/// Diagonal lines 4 points apart across `r`, clipped to it.
fn hatch(painter: &egui::Painter, r: Rect, stroke: Stroke) {
    let clipped = painter.with_clip_rect(r.intersect(painter.clip_rect()));
    let h = r.height();
    let mut x = r.left() - h;
    while x < r.right() {
        clipped.line_segment([pos2(x, r.bottom()), pos2(x + h, r.top())], stroke);
        x += 4.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::format::NumberStyle;
    use crate::ui::tz::TimeZone;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    /// 2 CCDs of 8 cores with 2 SMT siblings each, numbered as Windows numbers them.
    fn topology() -> Topology {
        let keys: Vec<String> = (0..32u16)
            .map(|lp| {
                let core = lp / 2;
                format!("cpu/pkg0/ccd{}/core{core}/lp{lp}", core / 8)
            })
            .collect();
        Topology::from_keys(keys.iter().map(String::as_str))
    }

    fn profile() -> FormatProfile {
        FormatProfile::with_style(NumberStyle::Point, TimeZone::utc())
    }

    fn lightness(c: Color32) -> f32 {
        0.2126 * f32::from(c.r()) + 0.7152 * f32::from(c.g()) + 0.0722 * f32::from(c.b())
    }

    /// UIR-29: the map gets lighter from each step to the next in normal vision and under protanopia, deuteranopia
    /// and tritanopia (Machado 2009, `palette::science`), so that a higher load reads lighter with any of them.
    #[test]
    fn the_map_gets_lighter_under_simulated_colour_blindness() {
        use crate::ui::palette::science::{Vision, lab};
        for vision in Vision::ALL {
            let l: Vec<f64> = CIVIDIS
                .iter()
                .map(|c| lab(Color32::from_rgb(c[0], c[1], c[2]), vision)[0])
                .collect();
            for (i, w) in l.windows(2).enumerate() {
                assert!(
                    w[1] > w[0],
                    "{vision:?}: step {} is {:.1}, step {} is {:.1}",
                    i,
                    w[0],
                    i + 1,
                    w[1]
                );
            }
        }
    }

    #[test]
    fn the_map_gets_lighter_from_0_to_100_percent() {
        let steps: Vec<f32> = (0..=100).map(|p| lightness(colour(p as f32))).collect();
        assert!(steps.windows(2).all(|w| w[0] <= w[1]), "{steps:?}");
        assert_eq!(colour(-5.0), colour(0.0));
        assert_eq!(colour(250.0), colour(100.0));
        assert_eq!(colour(100.0), Color32::from_rgb(255, 233, 69));
        assert!(colour(50.0).a() == 255, "no data cell is drawn transparent");
    }

    #[test]
    fn now_cells_stack_smt_siblings_in_one_column_per_core() {
        let layout = now_layout(&topology(), f32::INFINITY);
        assert_eq!(layout.cells.len(), 32);
        assert_eq!(layout.labels.len(), 2);
        let at = |lp: u16| {
            layout
                .cells
                .iter()
                .find(|(l, _)| l.lp == lp)
                .map(|(_, o)| *o)
        };
        // CPU 10 and 11 share core 5: same column, SMT 1 one row lower.
        let (a, b) = (at(10).expect("CPU 10"), at(11).expect("CPU 11"));
        assert_eq!(a.x, b.x);
        assert_eq!(b.y - a.y, NOW_CELL + NOW_GAP);
        // CCD 1 starts right of CCD 0 after the group gap.
        let ccd0_end = at(14).expect("CPU 14").x + NOW_CELL;
        assert_eq!(at(16).expect("CPU 16").x, ccd0_end + NOW_GROUP_GAP);
        assert_eq!(layout.labels[1].1.x, at(16).expect("CPU 16").x);
        assert_eq!(layout.size.y, NOW_LABEL + 2.0 * NOW_CELL + NOW_GAP);
    }

    /// A topology of `groups`, each `(cores, logical processors per core)`, numbered in order.
    fn topology_of(groups: &[(u16, u16)]) -> Topology {
        let mut keys = Vec::new();
        let (mut core, mut lp) = (0u16, 0u16);
        for (g, &(cores, threads)) in groups.iter().enumerate() {
            for _ in 0..cores {
                for _ in 0..threads {
                    keys.push(format!("cpu/pkg0/ccd{g}/core{core}/lp{lp}"));
                    lp += 1;
                }
                core += 1;
            }
        }
        Topology::from_keys(keys.iter().map(String::as_str))
    }

    /// The CPUs of the window's fixtures (`tests/ui_cpu_families.rs`), two groups of two core types (PG-05), and
    /// the many-core parts of PG-08: 64 and 96 cores in CCDs of 8, and in two and three groups of 32.
    fn many_topologies() -> Vec<(&'static str, Topology)> {
        let ccds = |n: usize| vec![(8, 2); n];
        let hybrid = |p_threads: u16| [(8, p_threads), (4, 1), (4, 1), (4, 1), (4, 1)];
        vec![
            ("Ryzen 9 9950X3D", topology_of(&ccds(2))),
            ("Ryzen 7 7700X", topology_of(&ccds(1))),
            ("Ryzen 5 8600G", topology_of(&[(6, 2)])),
            ("i9-13900K", topology_of(&hybrid(2))),
            ("Core Ultra 9 285K", topology_of(&hybrid(1))),
            ("two core types", topology_of(&[(4, 2), (8, 2)])),
            ("64 cores in 8 CCDs", topology_of(&ccds(8))),
            ("96 cores in 12 CCDs", topology_of(&ccds(12))),
            ("64 cores in 2 groups", topology_of(&[(32, 2); 2])),
            ("96 cores in 3 groups", topology_of(&[(32, 2); 3])),
        ]
    }

    /// PG-08: at every width from 200 to 2 000 points, every cell lies inside the width and below its group's
    /// label, with one cell per logical processor; no two cells overlap and no group, its label included, overlaps
    /// another. Before, the groups stood side by side whatever the width: 430 points for 24 cores, 1 666 for 96.
    #[test]
    fn the_now_layout_fits_any_width_with_one_cell_per_processor() {
        let cell = |o: Vec2| Rect::from_min_size(pos2(o.x, o.y), Vec2::splat(NOW_CELL));
        for (name, t) in many_topologies() {
            let mut want: Vec<u16> = t
                .ccds
                .iter()
                .flat_map(|c| &c.cores)
                .flat_map(|k| k.lps.iter().copied())
                .collect();
            want.sort_unstable();
            for width in (200..=2000).step_by(50).map(|w| w as f32) {
                let layout = now_layout(&t, width);
                let at = format!("{name} at {width}");
                let mut drawn: Vec<u16> = layout.cells.iter().map(|(l, _)| l.lp).collect();
                drawn.sort_unstable();
                assert_eq!(drawn, want, "{at}: one cell per logical processor");
                assert!(layout.size.x <= width, "{at}: {} wide", layout.size.x);
                for (l, o) in &layout.cells {
                    let r = cell(*o);
                    let label = layout.labels.iter().find(|(c, _)| *c == (l.package, l.ccd));
                    assert!(
                        r.min.x >= 0.0
                            && r.max.x <= width
                            && r.max.y <= layout.size.y
                            && label.is_some_and(|(_, p)| r.min.y >= p.y + NOW_LABEL),
                        "{at}: CPU {} at {r:?}",
                        l.lp
                    );
                }
                for (i, (a, oa)) in layout.cells.iter().enumerate() {
                    for (b, ob) in layout.cells.iter().skip(i + 1) {
                        assert!(
                            !cell(*oa).intersects(cell(*ob)),
                            "{at}: CPU {} over CPU {}",
                            a.lp,
                            b.lp
                        );
                    }
                }
                // Each group from its label's corner to its last cell.
                let groups: Vec<(u16, Rect)> = layout
                    .labels
                    .iter()
                    .map(|((_, ccd), p)| {
                        let label = Rect::from_min_size(pos2(p.x, p.y), vec2(1.0, NOW_LABEL));
                        let extent = layout
                            .cells
                            .iter()
                            .filter(|(l, _)| l.ccd == *ccd)
                            .fold(label, |r, (_, o)| r.union(cell(*o)));
                        (*ccd, extent)
                    })
                    .collect();
                for (i, (a, ra)) in groups.iter().enumerate() {
                    for (b, rb) in groups.iter().skip(i + 1) {
                        assert!(
                            !ra.intersects(*rb),
                            "{at}: group {a} {ra:?} over group {b} {rb:?}"
                        );
                    }
                }
            }
        }
    }

    /// PG-08: a group that does not fit beside the previous one starts a row under it; a group wider than the width
    /// wraps its cores, each core keeping its SMT siblings in one column; the i9-13900K's groups fit in one row of
    /// exactly 430 points.
    #[test]
    fn a_group_moves_to_a_new_row_and_a_wide_group_wraps_its_cores() {
        let step = NOW_CELL + NOW_GAP;
        let at = |layout: &NowLayout, lp: u16| {
            layout
                .cells
                .iter()
                .find(|(l, _)| l.lp == lp)
                .map(|(_, o)| *o)
        };
        // Two CCDs of 8 cores at 200 points: CCD 1 under CCD 0.
        let two = now_layout(&topology(), 200.0);
        let below = NOW_LABEL + 2.0 * step - NOW_GAP + NOW_ROW_GAP;
        assert_eq!(
            (two.labels[1].1, at(&two, 16)),
            (vec2(0.0, below), Some(vec2(0.0, below + NOW_LABEL)))
        );
        // One group of 32 cores at 200 points: 12 columns; core 12 (CPU 24 and 25) starts the second row of cores.
        let wide = now_layout(&topology_of(&[(32, 2)]), 200.0);
        let second = NOW_LABEL + 2.0 * step + NOW_ROW_GAP;
        assert_eq!(
            (at(&wide, 24), at(&wide, 25), wide.size),
            (
                Some(vec2(0.0, second)),
                Some(vec2(0.0, second + step)),
                vec2(
                    12.0 * step - NOW_GAP,
                    NOW_LABEL + 3.0 * (2.0 * step + NOW_ROW_GAP) - NOW_ROW_GAP - NOW_GAP
                )
            )
        );
        // 24 cores in five groups: one row of 430 points, the fourth E-core cluster under the first group at 429.
        let intel = topology_of(&[(8, 2), (4, 1), (4, 1), (4, 1), (4, 1)]);
        assert_eq!(now_layout(&intel, 430.0).size.x, 430.0);
        assert_eq!(now_layout(&intel, 429.0).labels[4].1, vec2(0.0, below));
    }

    #[test]
    fn history_rows_follow_ccd_core_smt_with_one_separator() {
        let (rows, height) = history_rows(&topology());
        let order: Vec<u16> = rows.iter().map(|(l, _)| l.lp).collect();
        assert_eq!(order, (0..32).collect::<Vec<u16>>());
        assert_eq!(rows[16].1 - rows[15].1, HISTORY_ROW + HISTORY_SEPARATOR);
        assert_eq!(height, 32.0 * HISTORY_ROW + HISTORY_SEPARATOR);
    }

    #[test]
    fn each_now_cell_is_an_accessible_node_with_its_load() {
        let t = topology();
        let p = profile();
        let harness = Harness::new_ui(|ui| {
            now(ui, &t, &p, |l| match l.lp {
                3 => (Cell::Parked, String::new()),
                4 => (Cell::Missing, String::new()),
                lp => (Cell::Load(f32::from(lp) * 3.0), String::new()),
            });
        });
        let value = |name: &str| harness.get_by_label(name).value();
        assert_eq!(value("CPU 11: load").as_deref(), Some("33\u{a0}%"));
        assert_eq!(value("CPU 3: load").as_deref(), Some("parked"));
        assert_eq!(value("CPU 4: load").as_deref(), Some("no data"));
        assert_eq!(harness.query_all_by_label_contains(": load").count(), 32);
    }

    /// UIR-13: the rows follow CCD > core > SMT even when SMT siblings are not numbered next to each other (CPU k and
    /// CPU k + 16 on core k).
    #[test]
    fn history_rows_follow_cores_not_windows_numbers() {
        let keys: Vec<String> = (0..32u16)
            .map(|lp| {
                let core = lp % 16;
                format!("cpu/pkg0/ccd{}/core{core}/lp{lp}", core / 8)
            })
            .collect();
        let t = Topology::from_keys(keys.iter().map(String::as_str));
        let (rows, _) = history_rows(&t);
        let order: Vec<u16> = rows.iter().map(|(l, _)| l.lp).collect();
        assert_eq!(&order[..6], [0, 16, 1, 17, 2, 18]);
        assert_eq!(&order[16..18], [8, 24]);
    }

    /// UIR-38: the image is drawn in one rectangle per CCD; each covers its CCD's rows on the screen (not the
    /// separator) and the same rows of the image, so that every texel row lands on its logical processor's row.
    #[test]
    fn each_ccd_is_one_rectangle_over_its_rows() {
        let (rows, height) = history_rows(&topology());
        let quads = history_quads(&rows, Rangef::new(100.0, 612.0), 50.0);
        assert_eq!(quads.len(), 2);
        let (screen0, uv0) = quads[0];
        let (screen1, uv1) = quads[1];
        assert_eq!(screen0.x_range(), Rangef::new(100.0, 612.0));
        assert_eq!(
            screen0.y_range(),
            Rangef::new(50.0, 50.0 + 16.0 * HISTORY_ROW)
        );
        assert_eq!(
            screen1.y_range(),
            Rangef::new(50.0 + 16.0 * HISTORY_ROW + HISTORY_SEPARATOR, 50.0 + height)
        );
        assert_eq!((uv0.top(), uv0.bottom()), (0.0, 0.5));
        assert_eq!((uv1.top(), uv1.bottom()), (0.5, 1.0));
        assert_eq!((uv0.left(), uv0.right()), (0.0, 1.0));
        // One texel row per screen row of HISTORY_ROW points.
        assert_eq!(screen0.height() / (uv0.height() * 32.0), HISTORY_ROW);
    }

    #[test]
    fn row_groups_are_labelled_in_two_lines() {
        assert_eq!(
            group_label(&topology().ccds[1], None),
            "CCD 1\ncores 8\u{2013}15"
        );
    }

    /// VCACHE-LABELS: the V-Cache CCD is marked from the L3 facts; the other CCD, and every CCD without the
    /// facts, is not.
    #[test]
    fn the_v_cache_ccd_is_marked_in_the_row_group_label() {
        let t = topology();
        assert_eq!(
            group_label(&t.ccds[0], Some(0)),
            "CCD 0 (V-Cache)\ncores 0\u{2013}7"
        );
        assert_eq!(group_label(&t.ccds[1], Some(0)), "CCD 1\ncores 8\u{2013}15");
        assert_eq!(group_label(&t.ccds[0], None), "CCD 0\ncores 0\u{2013}7");
    }

    #[test]
    fn a_row_is_found_by_its_height_but_not_on_a_separator() {
        let (rows, _) = history_rows(&topology());
        assert_eq!(history_row_at(&rows, 0.0).map(|l| l.lp), Some(0));
        assert_eq!(history_row_at(&rows, 4.5).map(|l| l.lp), Some(1));
        assert_eq!(history_row_at(&rows, 16.0 * HISTORY_ROW + 0.5), None);
        assert_eq!(
            history_row_at(&rows, 16.0 * HISTORY_ROW + HISTORY_SEPARATOR + 0.5).map(|l| l.lp),
            Some(16)
        );
        assert_eq!(history_row_at(&rows, 200.0), None);
    }

    /// The labels of a caption: "0 %", "100 % Load" and the text, if any.
    fn caption_labels(text: &'static str) -> Vec<String> {
        let harness = Harness::new_ui(move |ui| {
            caption(ui, text);
        });
        harness
            .query_all_by_role(egui::accesskit::Role::Label)
            .map(|n| n.value().unwrap_or_default())
            .collect()
    }

    /// The Now card's caption has no text of its own: it adds no empty label node for screen readers to read out.
    #[test]
    fn a_caption_without_text_has_no_empty_label() {
        assert_eq!(caption_labels(""), ["0\u{a0}%", "100\u{a0}% Load"]);
        assert_eq!(
            caption_labels("column maximum, raw samples"),
            ["0\u{a0}%", "100\u{a0}% Load", "column maximum, raw samples"]
        );
    }

    #[test]
    fn the_history_strip_is_one_node_with_its_summary() {
        let t = topology();
        let harness = Harness::new_ui(|ui| {
            let left = ui.max_rect().left() + 80.0;
            let image = HistoryImage::new(ui.ctx(), "strip", &t, 64, |l, c| {
                Cell::Load(f32::from(l.lp) + c as f32)
            });
            history(
                ui,
                &t,
                Rangef::new(left, left + 128.0),
                Rangef::new(left, left + 128.0),
                &image,
                "CPU heat strip",
                "busiest: CPU 31, 94 % at 13:42",
            );
        });
        let node = harness.get_by_label("CPU heat strip");
        assert_eq!(
            node.value().as_deref(),
            Some("busiest: CPU 31, 94 % at 13:42")
        );
    }
}
