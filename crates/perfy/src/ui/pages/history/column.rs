//! The time column of Measurements (DEC-214 step 5, item 293): one left gutter and one right gutter for every chart
//! of the page, so that one time stands at one x on every chart, in view or not, and the plots keep their place when
//! the page is scrolled.
//!
//! Before, the charts shared the widest value axis egui_plot had measured (BC-601); egui_plot 0.37.0 (and 0.38.0)
//! measures an axis only while it is in the visible area (`AxisWidget::ui` reports 0 otherwise), so the column
//! depended on what had been scrolled into view: at 7 days its left edge was at 287.5 pt at the top of the page and
//! at 310.7 pt further down (review note E2). The column is now computed from the value marks every chart's axes will label: each
//! chart's value bounds (fixed, or egui_plot's automatic ones around its answer's values and live samples), its
//! display scale and formatter, at each height egui_plot can give its plot, for both axes of a chart with two units
//! (`chart::axis_marks`); the labels are measured with the body font, at least [`AXIS_MIN`] and at most
//! [`GUTTER_MAX`]. Each chart then lays its plot out in the column and draws its value marks in the gutters itself
//! (`chart::plot`), so that the plots line up whatever their labels. The texts measured are kept by their hash, so
//! that no text is laid out while the answers stay.
//!
//! Other time elements of the page take the same column ([`TimeColumn::plot_x`]): the heat strip under the CPU chart
//! follows its plot; the per-core small charts, which have no value axis, are exempt. The estimated wall power chart
//! (item 294) is a plot of the column like the others: its marks count, from the plot it draws (`power::plot_view`).
//!
//! SD7 (item 298): the left gutter also holds the names of the lanes item's lanes and the heat strip's row labels
//! ("CCD 0 (V-Cache)", "cores 0–7"), in their 12-point font with the lanes' gap before the plot, so that the gutter is
//! the widest of the value marks, the lane names and the row labels, at most [`GUTTER_MAX`]; a longer name or label is
//! elided where it is drawn and shown whole on hover. Before, the strip's labels were cut at the gutter's edge ("CCD 0
//! (V-C" in a 64-point gutter).

use super::chart::{self, AXIS_MIN, AxisMark, ChartView};
use super::cpu;
use crate::ui::app::App;
use crate::ui::model::SeriesInfo;
use eframe::egui;
use perfy_model::time::Timestamp;
use std::hash::{Hash, Hasher};

/// The widest a gutter is, in points (SD7's widest lane-name column): a label wider than it (an absurd value) is cut
/// at the gutter's edge rather than narrowing every plot of the page.
pub(super) const GUTTER_MAX: f32 = 200.0;

/// The gutters of the page's time column (item 293), in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeColumn {
    /// Left of every plot: the widest left value axis of the page's charts, from [`AXIS_MIN`] to [`GUTTER_MAX`].
    pub left: f32,
    /// Right of every plot: the widest right value axis of the page's charts with two units, from [`AXIS_MIN`] to
    /// [`GUTTER_MAX`]; a chart without a right axis leaves it empty. 0 when no chart has one.
    pub right: f32,
}

impl Default for TimeColumn {
    /// The column of a page whose charts label nothing wider than [`AXIS_MIN`] and have one unit each.
    fn default() -> Self {
        TimeColumn {
            left: AXIS_MIN,
            right: 0.0,
        }
    }
}

impl TimeColumn {
    /// The x range of the time axis of an element laid out over `outer` (the room a chart or another time element
    /// of the page is given): from the end of the left gutter to the start of the right one; the start of `outer`
    /// when the room is narrower than the gutters.
    pub fn plot_x(&self, outer: egui::Rangef) -> egui::Rangef {
        let left = (outer.min + self.left).min(outer.max);
        let right = (outer.max - self.right).max(left);
        egui::Rangef::new(left, right)
    }

    /// The column of gutters `left` and `right`, each finite, from [`AXIS_MIN`] to [`GUTTER_MAX`]; `right` 0 when
    /// no chart has a right axis (`None`).
    fn bounded(left: f32, right: Option<f32>) -> TimeColumn {
        let bound = |w: f32| {
            if w.is_finite() {
                w.clamp(AXIS_MIN, GUTTER_MAX)
            } else {
                AXIS_MIN
            }
        };
        TimeColumn {
            left: bound(left),
            right: right.map_or(0.0, bound),
        }
    }
}

/// The value marks a chart's axes label: the left axis's, and the right axis's of a chart with two units.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ChartMarks {
    pub left: Vec<AxisMark>,
    pub right: Option<Vec<AxisMark>>,
}

/// The CPU chart (UIR-13) of each chart of the page, in page order, `None` for an ordinary chart: built once per frame
/// for the time column ([`of`]) and the charts, since building one reads the inventory's CPU facts and every CPU series
/// of the catalogue.
pub(super) fn cpu_charts(ui: &egui::Ui, app: &App) -> Vec<Option<cpu::CpuChart>> {
    app.history
        .charts
        .iter()
        .map(|spec| {
            let infos: Vec<&SeriesInfo> = spec
                .series
                .iter()
                .filter_map(|id| app.model.series.get(id))
                .collect();
            cpu::CpuChart::of(ui, &infos, &app.model)
        })
        .collect()
}

/// The page's time column for this frame: from the marks every chart of the page will label, in view or not
/// (collapsed charts, charts without an answer and the per-core view draw no value axis), the names of the lanes
/// item's lanes and the heat strip's row labels (SD7). `cpus` holds the charts' CPU charts ([`cpu_charts`]); `now` is
/// the page's clock.
pub(super) fn of(
    ui: &egui::Ui,
    app: &App,
    cpus: &[Option<cpu::CpuChart>],
    now: Timestamp,
) -> TimeColumn {
    let h = &app.history;
    let label = chart::label_height(ui);
    let mut marks = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for (i, spec) in h.charts.iter().enumerate() {
        if spec.collapsed {
            continue;
        }
        if spec.is_lanes() {
            names.extend(super::context::NAMES.iter().map(|n| (*n).to_owned()));
            continue;
        }
        // Item 298: a chart's plot and kept lines are named by its number among the charts, as the page draws it.
        let plot = super::compose::number(&h.charts, i).saturating_sub(1);
        // DEC-214: the estimated wall power chart has no series answer; its plot is the estimate of its latest answer
        // (`power::plot_view`), from which it draws, so its marks count as the other charts' (BC-2964).
        if spec.is_power() {
            if let Some((info, data)) = super::power::plot_view(app) {
                let infos = [&info];
                let view = ChartView {
                    index: plot,
                    title: "",
                    height: spec.size.height(),
                    infos: &infos,
                    data,
                    hidden: &h.hidden,
                    range: h.shown(now, (data.from, data.to)),
                    profile: &app.profile,
                    cursor: None,
                    pinned: false,
                    held: false,
                    live: None,
                    column: TimeColumn::default(),
                };
                marks.push(chart::axis_marks(ui, &view, label));
            }
            continue;
        }
        let infos: Vec<&SeriesInfo> = spec
            .series
            .iter()
            .filter_map(|id| app.model.series.get(id))
            .collect();
        if infos.is_empty() {
            continue;
        }
        let Some(Ok(data)) = h.answer(&spec.series) else {
            continue;
        };
        let cpu = cpus.get(i).and_then(Option::as_ref);
        if cpu.is_some() && spec.per_core {
            continue;
        }
        if let Some(c) = cpu {
            names.extend(c.strip_labels());
        }
        let view = ChartView {
            index: plot,
            title: "",
            height: spec.size.height(),
            infos: &infos,
            data,
            hidden: &h.hidden,
            range: h.shown(now, (data.from, data.to)),
            profile: &app.profile,
            cursor: None,
            pinned: false,
            held: false,
            live: h.follow.then_some(&app.model.live),
            column: TimeColumn::default(),
        };
        marks.push(match cpu {
            Some(c) => c.axis_marks(ui, &view, label),
            None => chart::axis_marks(ui, &view, label),
        });
    }
    measure(ui, &marks, &names)
}

/// The column of `marks` and `names`: the widest label of each side with egui_plot's margins (a label whose marks
/// stand closer than its height is not drawn), measured with the body font, and on the left the widest of `names` (the
/// lanes' names and the heat strip's row labels, `lanes::names_width`), bounded ([`TimeColumn::bounded`]).
pub(super) fn measure(ui: &egui::Ui, marks: &[ChartMarks], names: &[String]) -> TimeColumn {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let size_of = |text: &str| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::WHITE)
            .size()
    };
    let names_of = |names: &[String]| {
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        crate::ui::lanes::names_width(ui, &names)
    };
    measure_with(ui.ctx(), &font, (marks, names), (&size_of, &names_of))
}

/// What measures a label of the time column: the size of a value mark in the column's font, and the room a list of
/// names takes in the lanes' font with its gap.
type Measures<'a> = (&'a dyn Fn(&str) -> egui::Vec2, &'a dyn Fn(&[String]) -> f32);

/// [`measure`] with the size of a label from the `measures` (in `font`): the column is kept in egui's memory by the
/// hash of the texts, their spacing, the names, the font and the scale, so that the labels are laid out again only
/// when one of them changes, not at every frame.
fn measure_with(
    ctx: &egui::Context,
    font: &egui::FontId,
    (marks, names): (&[ChartMarks], &[String]),
    (size_of, names_of): Measures<'_>,
) -> TimeColumn {
    let key = {
        let mut hasher = std::hash::DefaultHasher::new();
        font.hash(&mut hasher);
        ctx.pixels_per_point().to_bits().hash(&mut hasher);
        for m in marks {
            for side in std::iter::once(&m.left).chain(m.right.iter()) {
                side.len().hash(&mut hasher);
                for mark in side {
                    mark.text.hash(&mut hasher);
                    mark.spacing.to_bits().hash(&mut hasher);
                }
            }
            m.right.is_some().hash(&mut hasher);
        }
        names.hash(&mut hasher);
        hasher.finish()
    };
    let id = egui::Id::unique("history-time-column");
    if let Some((kept, column)) = ctx.data(|d| d.get_temp::<(u64, TimeColumn)>(id))
        && kept == key
    {
        return column;
    }
    let width = |side: &[AxisMark]| {
        side.iter()
            .filter_map(|mark| {
                let size = size_of(&mark.text);
                (mark.spacing >= size.y).then_some(size.x + 2.0 * chart::MARK_MARGIN)
            })
            .fold(0.0, f32::max)
    };
    let named = if names.is_empty() {
        0.0
    } else {
        names_of(names)
    };
    let left = marks.iter().map(|m| width(&m.left)).fold(named, f32::max);
    let right = marks
        .iter()
        .filter_map(|m| m.right.as_deref().map(width))
        .reduce(f32::max);
    let column = TimeColumn::bounded(left, right);
    ctx.data_mut(|d| d.insert_temp(id, (key, column)));
    column
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(text: &str, spacing: f32) -> AxisMark {
        AxisMark {
            value: 0.0,
            text: text.to_owned(),
            spacing,
        }
    }

    /// Item 293: a column is finite and bounded: at least [`AXIS_MIN`], at most [`GUTTER_MAX`], [`AXIS_MIN`] for a
    /// width that is not finite; no right gutter without a right axis.
    #[test]
    fn a_column_is_finite_and_bounded() {
        let column = |left: f32, right: f32| TimeColumn { left, right };
        assert_eq!(TimeColumn::bounded(10.0, None), column(AXIS_MIN, 0.0));
        assert_eq!(TimeColumn::bounded(83.0, Some(70.0)), column(83.0, 70.0));
        assert_eq!(
            TimeColumn::bounded(5000.0, Some(f32::INFINITY)),
            column(GUTTER_MAX, AXIS_MIN)
        );
        assert_eq!(
            TimeColumn::bounded(f32::NAN, Some(-3.0)),
            column(AXIS_MIN, AXIS_MIN)
        );
        assert_eq!(TimeColumn::default(), column(AXIS_MIN, 0.0));
    }

    /// Item 293: a time element of the page lays its time axis out between the gutters; in a room narrower than them,
    /// at the end of the left gutter or of the room.
    #[test]
    fn the_time_axis_lies_between_the_gutters() {
        let column = TimeColumn {
            left: 80.0,
            right: 70.0,
        };
        assert_eq!(
            column.plot_x(egui::Rangef::new(100.0, 1100.0)),
            egui::Rangef::new(180.0, 1030.0)
        );
        assert_eq!(
            TimeColumn::default().plot_x(egui::Rangef::new(0.0, 500.0)),
            egui::Rangef::new(AXIS_MIN, 500.0)
        );
        assert_eq!(
            column.plot_x(egui::Rangef::new(0.0, 100.0)),
            egui::Rangef::new(80.0, 80.0)
        );
        assert_eq!(
            column.plot_x(egui::Rangef::new(0.0, 50.0)),
            egui::Rangef::new(50.0, 50.0)
        );
    }

    /// Item 293: the widest label of the page sets the gutter, with egui_plot's margins: "4 000 MB/s" on one chart
    /// widens the column of a page whose other chart labels "100 %", which fits the narrowest; a label higher than the
    /// spacing of its marks is not drawn and does not count; a right axis has a gutter of its own.
    #[test]
    fn the_widest_label_sets_the_gutter() {
        type Seen = Option<(TimeColumn, TimeColumn, f32, f32)>;
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, seen: &mut Seen| {
                let font = egui::TextStyle::Body.resolve(ui.style());
                let width = |text: &str| {
                    ui.painter()
                        .layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::WHITE)
                        .size()
                        .x
                };
                let narrow = ChartMarks {
                    left: vec![mark("0 %", 76.5), mark("100 %", 76.5)],
                    right: None,
                };
                let wide = ChartMarks {
                    left: vec![
                        mark("0 MB/s", 40.0),
                        mark("4 000 MB/s", 40.0),
                        mark("40 000 000 MB/s", 10.0),
                    ],
                    right: Some(vec![mark("70 °C", 40.0)]),
                };
                let one = measure(ui, std::slice::from_ref(&narrow), &[]);
                let both = measure(ui, &[narrow, wide], &[]);
                *seen = Some((one, both, width("4 000 MB/s"), width("70 °C")));
            },
            None,
        );
        h.run_steps(1);
        let (one, both, wide, right) = (*h.state()).expect("measured");
        assert_eq!(one, TimeColumn::default(), "\"100 %\" fits the narrowest");
        assert!(wide + 2.0 * chart::MARK_MARGIN > AXIS_MIN, "{wide}");
        assert_eq!(both.left, wide + 2.0 * chart::MARK_MARGIN);
        assert_eq!(both.right, (right + 2.0 * chart::MARK_MARGIN).max(AXIS_MIN));
    }

    /// Item 298 (SD7): the gutter is the widest of the value marks and the names (the lanes' names, the heat strip's
    /// row labels) with the lanes' gap, at most [`GUTTER_MAX`]: "CCD 0 (V-Cache)" widens a column whose marks fit the
    /// narrowest gutter, and a name of 300 characters is bounded. Before, the strip's labels were cut at 64 points.
    #[test]
    fn the_names_widen_the_gutter_within_its_bound() {
        type Seen = Option<(TimeColumn, TimeColumn, TimeColumn, f32)>;
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, seen: &mut Seen| {
                let narrow = ChartMarks {
                    left: vec![mark("0 %", 76.5), mark("100 %", 76.5)],
                    right: None,
                };
                let label = "CCD 0 (V-Cache)".to_owned();
                let named = measure(
                    ui,
                    std::slice::from_ref(&narrow),
                    std::slice::from_ref(&label),
                );
                let lanes: Vec<String> = ["Workload", "Limited by", "Not recorded"]
                    .map(str::to_owned)
                    .to_vec();
                let lanes = measure(ui, &[], &lanes);
                let long = measure(ui, &[narrow], &["x".repeat(300)]);
                let wanted = crate::ui::lanes::names_width(ui, &[label.as_str()]);
                *seen = Some((named, lanes, long, wanted));
            },
            None,
        );
        h.run_steps(1);
        let (named, lanes, long, wanted) = (*h.state()).expect("measured");
        assert!(wanted > AXIS_MIN, "{wanted}");
        assert_eq!(named.left, wanted);
        assert!(
            lanes.left >= AXIS_MIN && lanes.left < GUTTER_MAX,
            "{lanes:?}"
        );
        assert_eq!(long.left, GUTTER_MAX);
    }

    /// Item 293: the labels are laid out again only when one of them changes, not at every frame while the answers
    /// stay.
    #[test]
    fn labels_are_laid_out_again_only_when_one_changes() {
        type State = (usize, ChartMarks);
        let marks = ChartMarks {
            left: vec![mark("0 W", 40.0), mark("100 W", 40.0)],
            right: None,
        };
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, (calls, marks): &mut State| {
                let font = egui::TextStyle::Body.resolve(ui.style());
                let counted = std::cell::Cell::new(0usize);
                let size_of = |text: &str| {
                    counted.set(counted.get() + 1);
                    ui.painter()
                        .layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::WHITE)
                        .size()
                };
                let names_of = |_: &[String]| 0.0;
                measure_with(
                    ui.ctx(),
                    &font,
                    (std::slice::from_ref(marks), &[]),
                    (&size_of, &names_of),
                );
                *calls += counted.get();
            },
            (0, marks),
        );
        h.run_steps(1);
        assert_eq!(h.state().0, 2, "laid out once");
        h.run_steps(3);
        assert_eq!(h.state().0, 2, "not again while the labels stay");
        h.state_mut().1.left[1].text = "150 W".to_owned();
        h.run_steps(1);
        assert_eq!(h.state().0, 4, "again for a label that changed");
    }
}
