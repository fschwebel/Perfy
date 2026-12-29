//! The History CPU chart of ui-review-2026-10-06.md §3.1 and UIR-13 (UIR-D2 B): the package Load line (neutral,
//! 2 points), one Load line per CCD (role colours 1 and 2), the busiest software thread (`cpu.thread.max_busy`,
//! neutral and dashed), and the band "Range across logical processors" computed here from the logical processors'
//! envelopes (`cpu_view::spread`). Under the plot, the heat strip (`widgets::heat_strip::history`) has one row per
//! logical processor in the order CCD > core > SMT and one cell per query column, under the chart's time axis.
//! Clicking a strip row adds that logical processor's Load line to the chart, and removes it again; added lines
//! are listed in the legend table and can be removed with a button.
//!
//! A chart is drawn this way when its series are all `cpu.busy` and `cpu.thread.max_busy` and one of them is a
//! package's Load (the default CPU chart, `DEFAULT_CHARTS`). Every logical processor's series is queried with the
//! chart (32 + 2 + 1 + 1 = 36 ids on this machine, within the 64 of a query), but only the added ones are lines.
//! The added lines and whether the band is shown are kept in egui's memory per chart.
//!
//! What the chart derives from an answer (the band, every series' segments, the strip's values and image) is kept
//! in egui's memory per chart and derived again only for a new answer ([`Derived`], UIR-38): a frame borrows the
//! segments and draws the strip as one image per CCD, instead of recomputing 36 x 2 048 columns and tessellating
//! 32 x 2 048 cells each time.

use super::HistoryData;
use super::axis::x_of;
use super::chart::{
    self, AnswerLines, Band, ChartOutput, ChartSeries, ChartView, Segments, Style, answer_lines,
    column_x, gap_between, timestamp_of,
};
use super::column::ChartMarks;
use super::legend::LegendRow;
use crate::ui::cpu_view::{self, CpuEntity, CpuRole, GroupKind, Logical, Topology};
use crate::ui::format::{FormatProfile, display_scale, with_unit};
use crate::ui::model::{Model, SeriesInfo};
use crate::ui::palette::{self, Dash};
use crate::ui::widgets::{self, heat_strip};
use eframe::egui::{self, Color32, Rangef};
use egui_plot::PlotPoint;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;
use perfy_wire::ui::{Column, Gap, Tier};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The Load metric of packages, CCDs and logical processors.
pub const LOAD: &str = "cpu.busy";
/// The CPU share of the busiest software thread.
pub const BUSIEST: &str = "cpu.thread.max_busy";
/// The name of the band across logical processors, in the legend and on the plot.
pub const BAND: &str = "Range across logical processors";

/// The title of the CPU chart.
const TITLE: &str = "CPU load";

/// Small charts per row in the "Per core" view (UIR-30).
const PER_ROW: usize = 4;

/// The height of each small chart of the "Per core" view, in points.
const PER_CORE_HEIGHT: f32 = 60.0;

/// What the user chose on a CPU chart: the logical processors added as lines, in the order added, and whether
/// the band is hidden. Kept in egui's memory under the chart's series.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Choices {
    lines: Vec<u16>,
    band_hidden: bool,
}

/// The CPU chart of one History chart's series.
pub(super) struct CpuChart {
    /// The lines, in legend order: package, CCDs, busiest thread, added logical processors; each relabelled as the
    /// CPU views name it ("CCD 0: Load", "CPU 11: Load", "System: Busiest thread") and with its style.
    lines: Vec<(SeriesInfo, Style)>,
    /// Every logical processor's series by Windows number.
    logical: Vec<(u16, SeriesId)>,
    topology: Topology,
    choices: Choices,
    key: egui::Id,
    /// The neutral colour (package, busiest thread and band): the theme's text colour.
    neutral: Color32,
}

/// The style of a line.
fn style(colour: Color32, width: f32, dash: Dash) -> Style {
    Style {
        colour,
        width,
        dash,
    }
}

impl CpuChart {
    /// The CPU chart of `infos`, or `None` when they are not the series of one (see the module documentation);
    /// The inventory's CPU facts (`model`) name the core groups in the lines' labels and the strip's row labels: the
    /// V-Cache CCD is marked, an Intel part reads "P-cores" and "E-cores 1". The facts are read only once the series are
    /// known to be a CPU chart's: reading them goes through every CPU series of the catalogue and the inventory, and
    /// every chart of the page is asked at every frame.
    pub fn of(ui: &egui::Ui, infos: &[&SeriesInfo], model: &Model) -> Option<CpuChart> {
        if !infos
            .iter()
            .all(|i| i.metric() == LOAD || i.metric() == BUSIEST)
        {
            return None;
        }
        let mut packages = Vec::new();
        let mut ccds = Vec::new();
        let mut busiest = Vec::new();
        let mut logical = Vec::new();
        for &info in infos {
            if info.metric() == BUSIEST {
                busiest.push(info);
                continue;
            }
            match cpu_view::parse_entity(info.desc.key.entity.as_str()) {
                Some(CpuEntity::Package { package }) => packages.push((package, info)),
                Some(CpuEntity::Ccd { package, ccd }) => ccds.push(((package, ccd), info)),
                Some(CpuEntity::Logical { lp, .. }) => logical.push((lp, info)),
                Some(CpuEntity::Core { .. }) | None => {}
            }
        }
        if packages.is_empty() {
            return None;
        }
        let vcache = model.vcache_ccd();
        let facts = model.cpu_facts();
        packages.sort_by_key(|(p, _)| *p);
        ccds.sort_by_key(|(k, _)| *k);
        logical.sort_by_key(|(lp, _)| *lp);
        let key = egui::Id::unique("history-cpu-chart")
            .with(infos.iter().map(|i| i.id.0).collect::<Vec<u32>>());
        let choices: Choices = ui.data(|d| d.get_temp(key)).unwrap_or_default();
        let neutral = cpu_view::role_colour(CpuRole::Package, ui.visuals());
        let relabel = |info: &SeriesInfo, entity: String, metric: &str| SeriesInfo {
            entity_label: entity,
            metric_label: metric.to_owned(),
            ..info.clone()
        };
        // DEC-190: a second processor's line is neutral too, dotted, so that the two read apart.
        let mut lines: Vec<(SeriesInfo, Style)> = packages
            .iter()
            .zip(0usize..)
            .map(|((_, info), n)| {
                let dash = if n == 0 { Dash::Solid } else { Dash::Dotted };
                ((*info).clone(), style(neutral, 2.0, dash))
            })
            .collect();
        // One group of all cores (on each processor) draws the package's line a second time: no group level.
        let mut per_package: BTreeMap<u16, Vec<u16>> = BTreeMap::new();
        for ((package, ccd), _) in &ccds {
            per_package.entry(*package).or_default().push(*ccd);
        }
        let all_cores = !ccds.is_empty()
            && per_package.iter().all(|(package, groups)| {
                matches!(groups.as_slice(), [ccd] if facts.kind(*package, *ccd) == GroupKind::Cores)
                    && packages.iter().any(|(p, _)| p == package)
            });
        if all_cores {
            ccds.clear();
        }
        let keys: Vec<&str> = logical
            .iter()
            .map(|(_, i)| i.desc.key.entity.as_str())
            .collect();
        // VCACHE-LABELS: the heat strip's row labels mark the V-Cache CCD from the same L3 facts.
        let topology = Topology::from_keys(keys).with_facts(facts, vcache);
        for ((package, ccd), info) in &ccds {
            let number = topology.colour_number(*package, *ccd);
            lines.push((
                relabel(info, topology.label(*package, *ccd), &info.metric_label),
                style(
                    cpu_view::role_colour(CpuRole::Ccd(number), ui.visuals()),
                    1.5,
                    Dash::Solid,
                ),
            ));
        }
        let busiest_colour = cpu_view::role_colour(CpuRole::BusiestThread, ui.visuals());
        for info in &busiest {
            lines.push((
                relabel(info, info.entity_label.clone(), cpu_view::BUSIEST_THREAD),
                style(busiest_colour, 1.5, Dash::Dashed),
            ));
        }
        // Added lines take the categorical colours after the CCDs' (UIR-29), with another dash after six.
        for (k, lp) in choices.lines.iter().enumerate() {
            if let Some((_, info)) = logical.iter().find(|(l, _)| l == lp) {
                let n = ccds.len() + k;
                lines.push((
                    relabel(info, cpu_view::logical_label(*lp), &info.metric_label),
                    style(palette::categorical(n, ui.visuals()), 1.5, palette::dash(n)),
                ));
            }
        }
        Some(CpuChart {
            lines,
            logical: logical.iter().map(|(lp, i)| (*lp, i.id)).collect(),
            topology,
            choices,
            key,
            neutral,
        })
    }

    pub fn title(&self) -> String {
        TITLE.to_owned()
    }

    /// Each line of the heat strip's row labels ("CCD 0 (V-Cache)", "cores 0–7"), which stand in the page's left
    /// gutter (SD7, item 298).
    pub fn strip_labels(&self) -> Vec<String> {
        heat_strip::history_label_lines(&self.topology)
    }

    /// The legend rows: one per line, in the colours and dashes the lines are drawn with.
    pub fn legend_rows(&self) -> Vec<LegendRow<'_>> {
        self.lines
            .iter()
            .map(|(info, style)| LegendRow {
                info,
                colour: style.colour,
                dash: style.dash,
            })
            .collect()
    }

    /// The series of the logical processor numbered `lp`.
    fn logical_id(&self, lp: u16) -> Option<SeriesId> {
        self.logical
            .iter()
            .find(|(l, _)| *l == lp)
            .map(|(_, id)| *id)
    }

    /// What the chart derives from `data`: kept in egui's memory under the chart and derived again only when
    /// `data` is another answer (UIR-38).
    fn derived(&self, ctx: &egui::Context, data: &HistoryData) -> Arc<Derived> {
        let id = self.key.with("derived");
        if let Some(d) = ctx.data(|m| m.get_temp::<Arc<Derived>>(id))
            && d.request == data.request
        {
            return d;
        }
        let d = Arc::new(Derived::of(self, ctx, data));
        ctx.data_mut(|m| m.insert_temp(id, Arc::clone(&d)));
        d
    }

    /// The series to plot: the band first, then the visible lines, borrowed from `derived`. A package keeps its own
    /// min-max band only when no logical processor has data (no band across them); both bands are in parts between
    /// gaps (D2).
    fn series<'d>(&self, view: &ChartView<'_>, derived: &'d Derived) -> Vec<ChartSeries<'d>> {
        let bands = &derived.bands;
        let mut series: Vec<ChartSeries<'d>> = Vec::new();
        if !self.choices.band_hidden && !bands.is_empty() {
            series.push(ChartSeries {
                id: None,
                name: BAND.to_owned(),
                style: style(self.neutral, 0.0, Dash::Solid),
                segments: Cow::Borrowed(&[]),
                bands: Cow::Borrowed(bands),
            });
        }
        for (info, style) in &self.lines {
            if view.hidden.contains(&info.id) {
                continue;
            }
            let Some((segments, own)) = derived.lines.get(&info.id) else {
                continue;
            };
            let keep_own = bands.is_empty() && info.metric() == LOAD;
            series.push(ChartSeries {
                id: Some(info.id),
                name: info.caption(),
                style: *style,
                segments: Cow::Borrowed(segments),
                bands: if keep_own {
                    Cow::Borrowed(own)
                } else {
                    Cow::Borrowed(&[])
                },
            });
        }
        series
    }

    /// The value marks the chart's axis will label, for the page's time column (item 293, `chart::marks_of`); `label`
    /// is the height of an axis label.
    pub fn axis_marks(&self, ui: &egui::Ui, view: &ChartView<'_>, label: f32) -> ChartMarks {
        let scale = display_scale(Unit::Ratio, LOAD, 1.0);
        let derived = self.derived(ui.ctx(), view.data);
        let series = self.series(view, &derived);
        let map = chart::Map::factor(scale.factor);
        chart::marks_of(ui.ctx(), view, &series, &scale, None, &|_| map, label)
    }

    /// Draws the chart, the heat strip under it and the strip's caption; returns what the pointer did. A click on a
    /// strip row adds or removes that logical processor's line, and asks to show it when the legend hid it.
    pub fn draw(&self, ui: &mut egui::Ui, view: &ChartView<'_>) -> ChartOutput {
        let scale = display_scale(Unit::Ratio, LOAD, 1.0);
        let derived = self.derived(ui.ctx(), view.data);
        let series = self.series(view, &derived);
        let lines: Vec<&SeriesInfo> = self
            .lines
            .iter()
            .map(|(i, _)| i)
            .filter(|i| !view.hidden.contains(&i.id))
            .collect();
        let map = chart::Map::factor(scale.factor);
        let (mut out, transform) = chart::plot(ui, view, series, &scale, &lines, None, &|_| map);
        let Some(image) = &derived.image else {
            return out;
        };
        let data = view.data;
        let strip = &derived.strip;
        let frame = *transform.frame();
        let screen_x = |t: f64| transform.position_from_point(&PlotPoint::new(t, 0.0)).x;
        let summary = strip.summary(data, view.profile);
        ui.add_space(2.0);
        let drawn = heat_strip::history(
            ui,
            &self.topology,
            frame.x_range(),
            Rangef::new(screen_x(x_of(data.from)), screen_x(x_of(data.to))),
            image,
            &format!("Measurements {TITLE}: heat strip"),
            &summary,
        );
        // A pointer at rest under a placed cursor is no pointer (SD10).
        let hover = drawn.hovered.filter(|_| !view.held).map(|(_, x)| {
            timestamp_of(
                transform
                    .value_from_position(egui::pos2(x, frame.center().y))
                    .x,
            )
        });
        // The cursor of the plot, of the strip or of another chart, as a line across the strip.
        if let Some(t) = out.hover.or(hover).or(view.cursor) {
            let x = screen_x(x_of(t));
            if frame.x_range().contains(x) {
                ui.painter().vline(
                    x,
                    drawn.response.rect.y_range(),
                    egui::Stroke::new(1.0, ui.visuals().strong_text_color()),
                );
            }
        }
        if let (Some((l, _)), Some(t)) = (drawn.hovered, hover) {
            // N4-UI-04: no value inside a gap of the logical processor's series, as "At cursor".
            let id = self.logical_id(l.lp);
            let gaps = id
                .and_then(|id| data.envelopes.get(&id))
                .map_or(&[][..], |e| e.gaps.as_slice());
            let value = strip_value(
                strip.value_at(&l, data, t, gaps),
                (data, id, gaps),
                t,
                view.profile,
            );
            let text = format!(
                "{}: {value} at {}",
                self.topology.position(&l).cell_name(l.lp),
                view.profile.time(t)
            );
            drawn.response.clone().on_hover_text_at_pointer(text);
            out.hover = out.hover.or(Some(t));
        }
        if let Some(l) = drawn.clicked {
            let mut choices = self.choices.clone();
            if let Some(i) = choices.lines.iter().position(|lp| *lp == l.lp) {
                choices.lines.remove(i);
            } else {
                choices.lines.push(l.lp);
                out.show = self.logical_id(l.lp);
            }
            ui.data_mut(|d| d.insert_temp(self.key, choices));
        }
        heat_strip::caption(ui, &caption(data.tier));
        out
    }

    /// The "Per core" view (UIR-30): one small chart per core (4 per row, 60 points high, 0-100 %), each with the
    /// Load lines of its logical processors (SMT 0 in colour 1, SMT 1 in colour 2), on the page's linked time axis
    /// and cursor. Each is an AccessKit node "Measurements <title> core <n> chart". Returns the time under the pointer.
    pub fn draw_per_core(&self, ui: &mut egui::Ui, view: &ChartView<'_>) -> ChartOutput {
        let derived = self.derived(ui.ctx(), view.data);
        let cores: Vec<((u16, u16), &cpu_view::Core)> = self
            .topology
            .ccds
            .iter()
            .flat_map(|c| c.cores.iter().map(move |k| ((c.package, c.ccd), k)))
            .collect();
        let (x0, x1) = (x_of(view.range.0), x_of(view.range.1));
        let gap = ui.spacing().item_spacing.x;
        let width =
            ((ui.available_width() - gap * (PER_ROW as f32 - 1.0)) / PER_ROW as f32).max(80.0);
        let mut out = ChartOutput::default();
        for row in cores.chunks(PER_ROW) {
            ui.horizontal(|ui| {
                for &(group, core) in row {
                    let name = format!("Measurements {} core {} chart", view.title, core.core);
                    let lines: Vec<(Color32, &Segments)> = core
                        .lps
                        .iter()
                        .zip(0usize..)
                        .filter_map(|(lp, smt)| {
                            let id = self.logical_id(*lp)?;
                            let (segments, _) = derived.lines.get(&id)?;
                            Some((palette::categorical(smt, ui.visuals()), segments))
                        })
                        .collect();
                    let response = egui_plot::Plot::new(("history-core", view.index, core.core))
                        .width(width)
                        .height(PER_CORE_HEIGHT)
                        .link_axis(egui::Id::unique("history-x"), [true, false])
                        .link_cursor(egui::Id::unique("history-x"), [true, false])
                        .allow_zoom(false)
                        .allow_drag(false)
                        .allow_scroll(false)
                        .allow_boxed_zoom(false)
                        .allow_double_click_reset(false)
                        .show_x(false)
                        .show_y(false)
                        .show_crosshair(!view.held)
                        .show_axes([false, false])
                        .show(ui, |plot| {
                            plot.set_plot_bounds_x(x0..=x1);
                            plot.set_plot_bounds_y(0.0..=100.0);
                            for (colour, segments) in lines {
                                for seg in segments.iter() {
                                    plot.line(
                                        egui_plot::Line::new(
                                            format!("core {}", core.core),
                                            egui_plot::PlotPoints::Borrowed(seg.as_slice()),
                                        )
                                        .color(colour)
                                        .width(1.0),
                                    );
                                }
                            }
                        });
                    let r = &response.response;
                    r.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Unknown, true, name.clone())
                    });
                    // The core's name in the corner of its chart, cut with an ellipsis to the chart's width (BC-3249:
                    // the clip cut "Core 31 (P2)" mid-word in an 80-point chart), whole on hover.
                    let frame = *response.transform.frame();
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let whole = self.topology.core_name(group.0, group.1, core.core);
                    let shown = ui.ctx().fonts_mut(|f| {
                        crate::ui::lanes::elide(f, &whole, (frame.width() - 8.0).max(0.0), &font)
                    });
                    ui.painter().with_clip_rect(frame).text(
                        frame.left_top() + egui::vec2(4.0, 2.0),
                        egui::Align2::LEFT_TOP,
                        &shown,
                        font,
                        ui.visuals().text_color(),
                    );
                    if shown != whole {
                        r.clone().on_hover_text(whole);
                    }
                    if let Some(p) = r.hover_pos().filter(|_| !view.held) {
                        out.hover = Some(timestamp_of(response.transform.value_from_position(p).x));
                    }
                }
            });
        }
        out
    }

    /// Under the legend table: the band's row (show checkbox, swatch, its range over the chart's range) and a
    /// "Remove CPU n line" button per added line.
    pub fn band_row(&self, ui: &mut egui::Ui, view: &ChartView<'_>) {
        let derived = self.derived(ui.ctx(), view.data);
        let bands = &derived.bands;
        let mut choices = self.choices.clone();
        ui.horizontal(|ui| {
            let mut shown = !choices.band_hidden;
            let r = ui.add(egui::Checkbox::without_text(&mut shown));
            r.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::CheckBox,
                    true,
                    !self.choices.band_hidden,
                    format!("Show {BAND}"),
                )
            });
            choices.band_hidden = !shown;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 10.0), egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, 0.0, self.neutral.gamma_multiply(0.25));
            ui.label(BAND);
            // Item 238: the value at the cursor, as the lines' "At cursor", then the range over the chart's range.
            let envelopes: Vec<&perfy_wire::ui::SeriesEnvelope> = self
                .logical
                .iter()
                .filter_map(|(_, id)| view.data.envelopes.get(id))
                .collect();
            let at = view.cursor.map(|t| band_at(view.data, &envelopes, t));
            widgets::named_value(
                ui,
                &format!("Measurements {BAND}"),
                &band_text(bands, at, view.profile),
                false,
            );
        });
        ui.horizontal_wrapped(|ui| {
            for lp in &self.choices.lines {
                let label = format!("Remove {} line", cpu_view::logical_label(*lp));
                if ui.button(label).clicked() {
                    choices.lines.retain(|l| l != lp);
                }
            }
        });
        if choices != self.choices {
            ui.data_mut(|d| d.insert_temp(self.key, choices));
        }
    }
}

/// What a CPU chart derives from one answer (UIR-38). Before, every frame computed the band over the 32 logical
/// processors' columns twice, copied every line's points and built the strip as a mesh of one rectangle per cell:
/// 7.2 ms per frame for 36 series x 2 048 columns in a release build, above the 4 ms budget.
struct Derived {
    /// The answer's request id.
    request: u64,
    /// The band across logical processors, split at the gaps of the chart's series, in display units (%).
    bands: Vec<Band>,
    /// Every series' line segments and own min-max band, in display units.
    lines: AnswerLines,
    strip: Strip,
    /// The heat strip's image; `None` without a CCD in the topology (no strip).
    image: Option<heat_strip::HistoryImage>,
}

impl Derived {
    fn of(chart: &CpuChart, ctx: &egui::Context, data: &HistoryData) -> Derived {
        let factor = display_scale(Unit::Ratio, LOAD, 1.0).factor;
        let envelopes: Vec<&[Column]> = chart
            .logical
            .iter()
            .filter_map(|(_, id)| data.envelopes.get(id))
            .map(|e| e.columns.as_slice())
            .collect();
        let gaps: Vec<&Gap> = data
            .envelopes
            .values()
            .flat_map(|e| e.gaps.iter())
            .collect();
        let lines = answer_lines(data, factor);
        let strip = Strip::of(chart, data);
        // The image is at most as wide as the largest texture the renderer takes (BC-222): a wider answer merges
        // neighbouring columns into one texel, keeping their highest load.
        let columns = usize::from(data.px);
        let texels = columns.min(ctx.input(|i| i.max_texture_side).max(1));
        let image = (!chart.topology.ccds.is_empty()).then(|| {
            heat_strip::HistoryImage::new(
                ctx,
                &format!("Measurements {TITLE}: heat strip"),
                &chart.topology,
                texels,
                |l, c| strip.merged_cell(l, c, columns, texels),
            )
        });
        Derived {
            request: data.request,
            bands: spread_band(data, envelopes, &gaps, factor),
            lines,
            strip,
            image,
        }
    }
}

/// The band across logical processors from their envelopes' columns, a new part after each gap of `gaps`; values
/// times `factor`.
pub(super) fn spread_band(
    data: &HistoryData,
    envelopes: Vec<&[Column]>,
    gaps: &[&Gap],
    factor: f64,
) -> Vec<Band> {
    let mut bands: Vec<Band> = Vec::new();
    let mut last: Option<u16> = None;
    for c in cpu_view::spread(envelopes) {
        let x = column_x(data, c.index);
        let split = last.is_none_or(|p| gap_between(data, gaps.iter().copied(), p, c.index));
        if split {
            bands.push((Vec::new(), Vec::new(), Vec::new()));
        }
        if let Some(b) = bands.last_mut() {
            b.0.push(x);
            b.1.push(f64::from(c.min) * factor);
            b.2.push(f64::from(c.max) * factor);
        }
        last = Some(c.index);
    }
    bands
}

/// The band across logical processors at time `t`, in percent: the least minimum and the greatest maximum of the
/// columns "At cursor" reads for each of `envelopes` (`chart::column_at`); `None` when none has one there.
fn band_at(
    data: &HistoryData,
    envelopes: &[&perfy_wire::ui::SeriesEnvelope],
    t: Timestamp,
) -> Option<(f64, f64)> {
    let columns: Vec<&Column> = envelopes
        .iter()
        .filter_map(|e| chart::column_at(e, data, t, None))
        .collect();
    let lo = columns.iter().map(|c| c.min).reduce(f32::min)?;
    let hi = columns.iter().map(|c| c.max).reduce(f32::max)?;
    Some((f64::from(lo) * 100.0, f64::from(hi) * 100.0))
}

/// The band's text: with a cursor (`at`), its range there, as the lines' "At cursor" ("12,0–80,0 % at cursor" or
/// "no data at cursor"), then its range over the chart's range ("3,0–99,0 % over the range"); "–" without data.
/// Item 238: the text had only the range over the chart's range, which moves with a live range even while the
/// cursor stays on one moment, and was read as the value at the cursor.
fn band_text(bands: &[Band], at: Option<Option<(f64, f64)>>, profile: &FormatProfile) -> String {
    let span = |lo: f64, hi: f64| {
        with_unit(
            &format!("{}\u{2013}{}", profile.number(lo, 1), profile.number(hi, 1)),
            "%",
        )
    };
    let lo = bands
        .iter()
        .flat_map(|b| b.1.iter())
        .copied()
        .fold(f64::INFINITY, f64::min);
    let hi = bands
        .iter()
        .flat_map(|b| b.2.iter())
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    if !(lo.is_finite() && hi.is_finite()) {
        return "\u{2013}".to_owned();
    }
    let range = format!("{} over the range", span(lo, hi));
    match at {
        None => range,
        Some(Some((a, b))) if a.is_finite() && b.is_finite() => {
            format!("{} at cursor, {range}", span(a, b))
        }
        Some(_) => format!("no data at cursor, {range}"),
    }
}

/// What a strip cell holds on `tier`: the column maximum on raw samples, the bucket mean on rollups.
pub(super) fn caption(tier: Tier) -> String {
    let rule = match tier {
        Tier::Raw => "column maximum, raw samples",
        Tier::Minute => "bucket mean, 1-minute rollups",
        Tier::Hour => "bucket mean, 1-hour rollups",
    };
    format!("Logical processors: {rule}; click a row to add or remove its line")
}

/// The strip's values: per logical processor in strip order, per column, the cell value in percent (NaN without
/// data).
struct Strip {
    rows: Vec<(u16, Vec<f32>)>,
    /// What the cells show, per row of `rows`: its values, and in a column without a sample the value of the nearest
    /// column with one within the row's sample period, unless a gap touches the column ([`filled_row`], item 238).
    shown: Vec<Vec<f32>>,
    /// The highest cell: value, logical processor and column.
    busiest: Option<(f32, u16, usize)>,
}

impl Strip {
    fn of(chart: &CpuChart, data: &HistoryData) -> Strip {
        let columns = usize::from(data.px);
        let mut shown = Vec::new();
        let rows: Vec<(u16, Vec<f32>)> = chart
            .topology
            .logical()
            .map(|l| {
                let mut values = vec![f32::NAN; columns];
                let env = chart
                    .logical_id(l.lp)
                    .and_then(|id| data.envelopes.get(&id));
                for c in env.iter().flat_map(|e| e.columns.iter()) {
                    let v = match data.tier {
                        Tier::Raw => c.max,
                        Tier::Minute | Tier::Hour => c.last,
                    };
                    if let Some(cell) = values.get_mut(usize::from(c.index)) {
                        *cell = v * 100.0;
                    }
                }
                let reach = env.map_or(0, |e| chart::reach(e, data, None));
                let gaps = env.map_or(&[][..], |e| e.gaps.as_slice());
                shown.push(filled_row(&values, usize::from(reach), |c| {
                    column_touches_gap(data, c, gaps)
                }));
                (l.lp, values)
            })
            .collect();
        let busiest = Strip::busiest(&rows);
        Strip {
            rows,
            shown,
            busiest,
        }
    }

    /// The highest cell of `rows`: the first one in strip order and time among equals.
    fn busiest(rows: &[(u16, Vec<f32>)]) -> Option<(f32, u16, usize)> {
        let mut best: Option<(f32, u16, usize)> = None;
        for (lp, values) in rows {
            for (c, v) in values.iter().enumerate().filter(|(_, v)| v.is_finite()) {
                if best.is_none_or(|b| *v > b.0) {
                    best = Some((*v, *lp, c));
                }
            }
        }
        best
    }

    fn row(&self, lp: u16) -> Option<&[f32]> {
        self.rows
            .iter()
            .find(|(l, _)| *l == lp)
            .map(|(_, v)| v.as_slice())
    }

    fn cell(&self, l: &Logical, column: usize) -> heat_strip::Cell {
        let shown = self
            .rows
            .iter()
            .position(|(lp, _)| *lp == l.lp)
            .and_then(|i| self.shown.get(i));
        match shown.and_then(|r| r.get(column)) {
            Some(v) if v.is_finite() => heat_strip::Cell::Load(*v),
            _ => heat_strip::Cell::Missing,
        }
    }

    /// The cell of texel `texel` when `columns` columns are drawn in `texels` texels (`texels <= columns`): the
    /// highest load of the columns it covers.
    fn merged_cell(
        &self,
        l: &Logical,
        texel: usize,
        columns: usize,
        texels: usize,
    ) -> heat_strip::Cell {
        let texels = texels.max(1);
        let first = texel * columns / texels;
        let end = ((texel + 1) * columns / texels).max(first + 1);
        let highest = (first..end)
            .filter_map(|c| match self.cell(l, c) {
                heat_strip::Cell::Load(v) => Some(v),
                _ => None,
            })
            .reduce(f32::max);
        highest.map_or(heat_strip::Cell::Missing, heat_strip::Cell::Load)
    }

    /// The value of a logical processor at time `t`, in percent: its column's, or, when that column has none and `t`
    /// is not inside one of `gaps` (the gaps of its series), the nearest column with a value within one sample period
    /// (BC-2670, N4-UI-04, as `chart::column_at`).
    fn value_at(&self, l: &Logical, data: &HistoryData, t: Timestamp, gaps: &[Gap]) -> Option<f32> {
        let span = i128::from(data.to.micros_since(data.from));
        if t < data.from || t >= data.to || span <= 0 {
            return None;
        }
        let col = i128::from(t.micros_since(data.from)) * i128::from(data.px) / span;
        let col = usize::try_from(col).ok()?;
        let row = self.row(l.lp)?;
        let own = row.get(col).is_some_and(|v| v.is_finite());
        if !own && gaps.iter().any(|g| g.from <= t && t < g.to) {
            return None;
        }
        nearest_value(row, col)
    }

    /// "busiest: CPU 3, 92 % at 13:42:10": the highest cell and when; "no data" without any.
    fn summary(&self, data: &HistoryData, profile: &FormatProfile) -> String {
        match self.busiest {
            Some((v, lp, c)) => {
                let t = timestamp_of(column_x(data, u16::try_from(c).unwrap_or(u16::MAX)));
                format!(
                    "busiest: {}, {} at {}",
                    cpu_view::logical_label(lp),
                    with_unit(&profile.number(f64::from(v), 0), "%"),
                    super::chart::cursor_label(profile, t, (data.from, data.to))
                )
            }
            None => "no data".to_owned(),
        }
    }
}

/// Item 238: the cells a heat-strip row shows. A query asks one column per pixel, so a 1 s series over 15 minutes
/// leaves many columns without a sample (LE-12); drawn empty, they striped the strip with dark columns. A column
/// without a value takes the value of the nearest column with one within `reach` columns (the earlier one on a tie,
/// as `chart::column_at` reads the "At cursor" value), unless `in_gap(column)`: a gap touches it, and it stays empty.
fn filled_row(values: &[f32], reach: usize, in_gap: impl Fn(usize) -> bool) -> Vec<f32> {
    let mut before: Vec<Option<usize>> = Vec::with_capacity(values.len());
    let mut last = None;
    for (i, v) in values.iter().enumerate() {
        if v.is_finite() {
            last = Some(i);
        }
        before.push(last);
    }
    let mut after: Vec<Option<usize>> = vec![None; values.len()];
    let mut next = None;
    for (i, v) in values.iter().enumerate().rev() {
        if v.is_finite() {
            next = Some(i);
        }
        if let Some(slot) = after.get_mut(i) {
            *slot = next;
        }
    }
    values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            if v.is_finite() || reach == 0 || in_gap(i) {
                return *v;
            }
            let b = before
                .get(i)
                .copied()
                .flatten()
                .filter(|b| i.abs_diff(*b) <= reach);
            let a = after
                .get(i)
                .copied()
                .flatten()
                .filter(|a| a.abs_diff(i) <= reach);
            let near = match (b, a) {
                (Some(b), Some(a)) if a.abs_diff(i) < i.abs_diff(b) => Some(a),
                (Some(b), _) => Some(b),
                (None, a) => a,
            };
            near.and_then(|n| values.get(n))
                .copied()
                .unwrap_or(f32::NAN)
        })
        .collect()
}

/// Whether one of `gaps` overlaps column `column` of `data`.
fn column_touches_gap(data: &HistoryData, column: usize, gaps: &[Gap]) -> bool {
    let span = i128::from(data.to.micros_since(data.from));
    let px = i128::from(data.px);
    if gaps.is_empty() || span <= 0 || px <= 0 {
        return false;
    }
    let at = |c: i128| {
        let us = i128::from(data.from.micros()) + c * span / px;
        i64::try_from(us).unwrap_or(i64::MAX)
    };
    let c = i128::try_from(column).unwrap_or(i128::MAX);
    let (start, end) = (at(c), at(c.saturating_add(1)));
    gaps.iter()
        .any(|g| g.from.micros() < end && start < g.to.micros())
}

/// Most columns a value stands for on either side of it ([`nearest_value`]).
const MAX_REACH: usize = 64;

/// The value text of the heat strip's hover for a logical processor at `t`: `value` (`Strip::value_at`) in percent;
/// without one, "not read (...)" inside a not-read span of the processor's series `id` whose gap at `t` (in `gaps`) has
/// no known cause, as its legend row's "At cursor" reads (`legend::not_read_at`, review 585-window-2), else "no data".
fn strip_value(
    value: Option<f32>,
    (data, id, gaps): (&HistoryData, Option<SeriesId>, &[Gap]),
    t: Timestamp,
    profile: &FormatProfile,
) -> String {
    if let Some(v) = value {
        return with_unit(&profile.number(f64::from(v), 0), "%");
    }
    id.and_then(|id| super::legend::not_read_at(data, id, super::gaps::at(gaps, t), t, profile))
        .unwrap_or_else(|| "no data".to_owned())
}

/// The value of `row` (one per column, NaN without a sample) at column `col`, or of the nearest column with a value
/// within the row's sample period: the median distance between neighbouring columns with values, at most
/// [`MAX_REACH`]; the earlier one on a tie. A row of one value is read at its own column only (BC-2670).
fn nearest_value(row: &[f32], col: usize) -> Option<f32> {
    let v = *row.get(col)?;
    if v.is_finite() {
        return Some(v);
    }
    let filled: Vec<usize> = row
        .iter()
        .enumerate()
        .filter(|(_, v)| v.is_finite())
        .map(|(i, _)| i)
        .collect();
    let mut steps: Vec<usize> = filled
        .windows(2)
        .filter_map(|w| match w {
            [a, b] => b.checked_sub(*a),
            _ => None,
        })
        .collect();
    if steps.is_empty() {
        return None;
    }
    let middle = steps.len() / 2;
    let (_, median, _) = steps.select_nth_unstable(middle);
    let reach = (*median).clamp(1, MAX_REACH);
    let after = filled.partition_point(|i| *i < col);
    let before = after.checked_sub(1).and_then(|j| filled.get(j)).copied();
    let after = filled.get(after).copied();
    let near = match (before, after) {
        (Some(b), Some(a)) if a.abs_diff(col) < col.abs_diff(b) => Some(a),
        (Some(b), _) => Some(b),
        (None, a) => a,
    }
    .filter(|i| i.abs_diff(col) <= reach)?;
    row.get(near).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_wire::ui::GapReason;

    /// BC-2670 (LE-12): the heat strip's hover reads the nearest column with a value within the row's sample period,
    /// as "At cursor" does, and "no data" farther from any value.
    #[test]
    fn the_hover_value_takes_the_nearest_column_within_the_sample_period() {
        let mut row = vec![f32::NAN; 30];
        for i in (0..12).step_by(3) {
            row[i] = i as f32;
        }
        row[27] = 27.0;
        assert_eq!(nearest_value(&row, 3), Some(3.0));
        assert_eq!(nearest_value(&row, 4), Some(3.0));
        assert_eq!(nearest_value(&row, 5), Some(6.0));
        assert_eq!(
            nearest_value(&row, 18),
            None,
            "farther than the period from any value"
        );
        assert_eq!(nearest_value(&row, 30), None, "outside the row");
        assert_eq!(
            nearest_value(&[f32::NAN, 5.0, f32::NAN], 0),
            None,
            "one value: its own column only"
        );
        assert_eq!(nearest_value(&[], 0), None);
    }

    /// Review probe P7's answer: 30 s at 90 columns, the sample of second k (load k %) at column 3k, without the tick
    /// of 10 s, for which the store reports the gap [9 s, 11 s); its envelope and the strip of one logical processor.
    fn missed_tick() -> (HistoryData, perfy_wire::ui::SeriesEnvelope, Strip) {
        let s = |k: i64| Timestamp::from_micros(k * 1_000_000);
        let data = HistoryData {
            request: 1,
            from: s(0),
            to: s(30),
            px: 90,
            tier: Tier::Raw,
            envelopes: std::collections::BTreeMap::new(),
            not_read: Default::default(),
        };
        let env = perfy_wire::ui::SeriesEnvelope {
            id: SeriesId(1),
            columns: (0..30u16)
                .filter(|k| *k != 10)
                .map(|k| {
                    let v = f32::from(k) / 100.0;
                    Column {
                        index: k * 3,
                        first: v,
                        min: v,
                        max: v,
                        last: v,
                    }
                })
                .collect(),
            gaps: vec![Gap {
                from: s(9),
                to: s(11),
                reason: GapReason::Unknown,
            }],
        };
        let mut row = vec![f32::NAN; 90];
        for c in &env.columns {
            if let Some(cell) = row.get_mut(usize::from(c.index)) {
                *cell = c.max * 100.0;
            }
        }
        let strip = Strip {
            rows: vec![(0, row)],
            shown: Vec::new(),
            busiest: None,
        };
        (data, env, strip)
    }

    /// Logical processor 0 of the strip of [`missed_tick`].
    const LP0: Logical = Logical {
        package: 0,
        ccd: 0,
        core: 0,
        lp: 0,
        smt: 0,
    };

    /// N4-UI-04 (BC-2670): inside a gap the hover reads no value, as "At cursor" does; it read the sample at the gap's
    /// edge: 9, 9 and 11 % at 9.5 s, 10.0 s and 10.6 s (review probe P7).
    #[test]
    fn the_hover_reads_no_value_inside_a_gap() {
        let (data, env, strip) = missed_tick();
        let at = |us: i64| strip.value_at(&LP0, &data, Timestamp::from_micros(us), &env.gaps);
        assert_eq!(
            [at(9_500_000), at(10_000_000), at(10_600_000)],
            [None, None, None]
        );
    }

    /// Review 585-window-2 (BC-3546): inside a not-read span of the logical processor's series, the heat strip's hover
    /// reads "not read", as the series' "At cursor" does; elsewhere in a gap "no data", and a value as a percentage.
    /// Before, it read "no data" inside the span too.
    #[test]
    fn the_hover_reads_not_read_inside_a_not_read_span() {
        let (mut data, env, strip) = missed_tick();
        let s = |k: i64| Timestamp::from_micros(k * 1_000_000);
        data.not_read = super::super::NotRead::one(
            SeriesId(1),
            (vec![(s(9).micros(), s(10).micros())], 0),
            (data.from, data.to),
        );
        let p = FormatProfile::day_first();
        let hover = |t: Timestamp| {
            let value = strip.value_at(&LP0, &data, t, &env.gaps);
            strip_value(value, (&data, Some(SeriesId(1)), &env.gaps), t, &p)
        };
        let us = Timestamp::from_micros;
        let (inside, gap, sampled) = (hover(us(9_500_000)), hover(us(10_600_000)), hover(s(20)));
        assert!(
            inside.starts_with("not read (the stored data do not decode, ")
                && gap == "no data"
                && sampled.ends_with('%'),
            "{inside} / {gap} / {sampled}"
        );
    }

    /// N4-UI-04 (BC-2670): the hover and "At cursor" (`chart::column_at`) read the same value at every column of an
    /// answer with a gap.
    #[test]
    fn the_hover_reads_what_at_cursor_reads_at_every_column() {
        let (data, env, strip) = missed_tick();
        for column in 0..90i64 {
            let t = Timestamp::from_micros(column * 1_000_000 / 3 + 1);
            let hover = strip.value_at(&LP0, &data, t, &env.gaps);
            let cursor = chart::column_at(&env, &data, t, None).map(|c| c.max * 100.0);
            assert_eq!(hover, cursor, "column {column}");
        }
    }

    /// Item 238: a strip row of a 1 s series at three columns per second shows a value in every column (the dark
    /// columns between samples striped the strip), except the columns a gap touches: the missed tick [9 s, 11 s) of
    /// [`missed_tick`] stays empty.
    #[test]
    fn a_strip_row_fills_columns_between_samples_but_not_a_gap() {
        let (data, env, strip) = missed_tick();
        let row = &strip.rows[0].1;
        let reach = usize::from(chart::reach(&env, &data, None));
        let shown = filled_row(row, reach, |c| column_touches_gap(&data, c, &env.gaps));
        let empty: Vec<usize> = (0..90).filter(|c| !shown[*c].is_finite()).collect();
        assert_eq!(empty, (28..33).collect::<Vec<usize>>());
        // A filled column shows its nearest sample's value, the earlier one on a tie.
        // Second k (load k %) is column 3k: column 1 reads second 0, columns 2 and 4 second 1.
        assert_eq!([shown[1], shown[2], shown[4]], [0.0, 1.0, 1.0]);
        assert_eq!(
            [shown[27], shown[33]],
            [9.0, 11.0],
            "the samples at the gap's edges"
        );
    }

    /// Item 238: a column without a sample stays empty farther than the reach from any sample, and with no reach.
    #[test]
    fn a_strip_row_fills_only_within_the_reach() {
        let mut row = vec![f32::NAN; 10];
        row[0] = 5.0;
        row[9] = 7.0;
        let shown = filled_row(&row, 2, |_| false);
        let empty: Vec<usize> = (0..10).filter(|c| !shown[*c].is_finite()).collect();
        assert_eq!(empty, [3, 4, 5, 6]);
        assert!(filled_row(&row, 0, |_| false)[1].is_nan());
    }

    fn answer(px: u16) -> HistoryData {
        HistoryData {
            request: 1,
            from: Timestamp::from_micros(0),
            to: Timestamp::from_micros(i64::from(px) * 1_000_000),
            px,
            tier: Tier::Raw,
            envelopes: std::collections::BTreeMap::new(),
            not_read: Default::default(),
        }
    }

    /// UIR-13: the band is, per column, the least column minimum and the greatest column maximum of the logical
    /// processors' envelopes, over the columns where one of them has data; a gap splits it without losing a column.
    #[test]
    fn the_band_is_the_range_of_the_logical_processors_envelopes() {
        perfy_testkit::check("history-cpu-band", 300, |rng, _| {
            let data = answer(48);
            let mut envelopes: Vec<Vec<Column>> = Vec::new();
            for _ in 0..1 + rng.below(6) {
                let mut columns = Vec::new();
                for index in 0..48u16 {
                    if !rng.chance(0.7) {
                        continue;
                    }
                    let (a, b) = (rng.unit_f64() as f32, rng.unit_f64() as f32);
                    columns.push(Column {
                        index,
                        first: a,
                        min: a.min(b),
                        max: a.max(b),
                        last: b,
                    });
                }
                envelopes.push(columns);
            }
            // A gap from column `cut` to column `cut + 2` (BC-3500: before, the gap lay inside one column and never
            // split the band, so the split was never checked); the column between holds no sample.
            let cut = rng.below(46) as u16;
            for columns in &mut envelopes {
                columns.retain(|c| c.index != cut + 1);
            }
            let gap = Gap {
                from: Timestamp::from_micros(i64::from(cut) * 1_000_000 + 100_000),
                to: Timestamp::from_micros(i64::from(cut + 2) * 1_000_000 + 900_000),
                reason: GapReason::Suspend,
            };
            let gaps = [&gap];
            let bands = spread_band(
                &data,
                envelopes.iter().map(Vec::as_slice).collect(),
                &gaps,
                1.0,
            );
            let flat: Vec<(f64, f64, f64)> = bands
                .iter()
                .flat_map(|(x, lo, hi)| {
                    x.iter().zip(lo).zip(hi).map(|((x, lo), hi)| (*x, *lo, *hi))
                })
                .collect();
            let mut expected = Vec::new();
            for index in 0..48u16 {
                let cells: Vec<&Column> = envelopes
                    .iter()
                    .flat_map(|e| e.iter().filter(|c| c.index == index))
                    .collect();
                if cells.is_empty() {
                    continue;
                }
                let lo = cells.iter().map(|c| c.min).fold(f32::INFINITY, f32::min);
                let hi = cells
                    .iter()
                    .map(|c| c.max)
                    .fold(f32::NEG_INFINITY, f32::max);
                expected.push((column_x(&data, index), f64::from(lo), f64::from(hi)));
            }
            if flat != expected {
                return Err(format!("{flat:?} != {expected:?}"));
            }
            // One split when columns lie on both sides of the gap: the first part ends at or before the gap's first
            // column, the second starts at or after its last.
            let before = envelopes.iter().flatten().any(|c| c.index <= cut);
            let after = envelopes.iter().flatten().any(|c| c.index >= cut + 2);
            let parts = usize::from(before) + usize::from(after);
            if bands.len() != parts {
                return Err(format!("{} parts, {parts} expected", bands.len()));
            }
            if let [before, after] = bands.as_slice() {
                let (end, start) = (before.0.last(), after.0.first());
                let at_gap = end.zip(start).is_some_and(|(a, b)| {
                    *a <= column_x(&data, cut) && *b >= column_x(&data, cut + 2)
                });
                if !at_gap {
                    return Err(format!("split not at the gap: {end:?} {start:?}"));
                }
            }
            Ok(())
        });
    }

    /// Item 238: with a cursor, the band's text leads with its range at the cursor, read as the lines' "At cursor"
    /// (the nearest column within the sample period, none inside a gap), then its range over the chart's range;
    /// the value at a moment does not depend on the rest of the range.
    #[test]
    fn the_band_text_reads_the_cursor_then_the_range() {
        let p = FormatProfile::day_first();
        let (data, env, _) = missed_tick();
        let mut second = env.clone();
        for c in &mut second.columns {
            c.min /= 2.0;
        }
        let envelopes = [&env, &second];
        let s = |us: i64| Timestamp::from_micros(us);
        // Column 13 has no sample: second 4 (column 12, 4 % and 2 %) is the nearest.
        // Percent from f32 fractions: compared to 0.001 %.
        let read = |data: &HistoryData, us: i64| {
            band_at(data, &envelopes, s(us)).map(|(a, b)| ((a * 1e3).round(), (b * 1e3).round()))
        };
        assert_eq!(read(&data, 4_400_000), Some((2000.0, 4000.0)));
        assert_eq!(read(&data, 10_000_000), None, "inside the gap");
        let bands: Vec<Band> = vec![(vec![0.5], vec![0.0], vec![29.0])];
        assert_eq!(
            band_text(&bands, Some(Some((2.0, 4.0))), &p),
            "2,0\u{2013}4,0\u{a0}% at cursor, 0,0\u{2013}29,0\u{a0}% over the range"
        );
        assert_eq!(
            band_text(&bands, Some(None), &p),
            "no data at cursor, 0,0\u{2013}29,0\u{a0}% over the range"
        );
        // The same moment in a shorter range reads the same value at the cursor.
        let mut shorter = data.clone();
        shorter.to = s(15_000_000);
        shorter.px = 45;
        assert_eq!(read(&shorter, 4_400_000), Some((2000.0, 4000.0)));
    }

    /// BC-225: the band's range and the strip's summary join number and "%" with a no-break space.
    #[test]
    fn band_and_strip_texts_join_number_and_unit_with_a_no_break_space() {
        let p = FormatProfile::day_first();
        let bands: Vec<Band> = vec![(vec![0.5], vec![3.0], vec![99.0])];
        assert_eq!(
            band_text(&bands, None, &p),
            "3,0\u{2013}99,0\u{a0}% over the range"
        );
        assert_eq!(band_text(&[], None, &p), "\u{2013}");
        let data = answer(4);
        let strip = Strip {
            rows: vec![(3, vec![10.0, 92.0, f32::NAN, 5.0])],
            shown: Vec::new(),
            busiest: Some((92.0, 3, 1)),
        };
        let t = timestamp_of(column_x(&data, 1));
        assert_eq!(
            strip.summary(&data, &p),
            format!("busiest: CPU 3, 92\u{a0}% at {}", p.time(t))
        );
    }

    /// UIR-13: the strip caption names the rule of its cells for each tier.
    #[test]
    fn the_strip_caption_names_the_tier_rule() {
        assert!(caption(Tier::Raw).contains("column maximum, raw samples"));
        assert!(caption(Tier::Minute).contains("bucket mean, 1-minute rollups"));
        assert!(caption(Tier::Hour).contains("bucket mean, 1-hour rollups"));
    }

    /// The 36 series of this machine's CPU chart: 32 logical processors (2 CCDs of 8 cores, 2 SMT siblings each),
    /// 2 CCDs, the package and the busiest thread.
    fn cpu_infos() -> Vec<SeriesInfo> {
        use perfy_model::identity::EntityKey;
        let info = |id: u32, metric: &str, entity: EntityKey, source: &str| SeriesInfo {
            id: SeriesId(id),
            desc: perfy_model::metrics::desc(metric, entity, source).expect("catalogued"),
            domain: crate::ui::model::Domain::Cpu,
            metric_label: "Load".to_owned(),
            entity_label: format!("Series {id}"),
        };
        let mut infos: Vec<SeriesInfo> = (0..32u16)
            .map(|lp| {
                let core = lp / 2;
                info(
                    u32::from(lp) + 1,
                    LOAD,
                    EntityKey::cpu_logical(0, core / 8, core, lp),
                    "pdh-cpu",
                )
            })
            .collect();
        infos.push(info(33, LOAD, EntityKey::cpu_ccd(0, 0), "pdh-cpu"));
        infos.push(info(34, LOAD, EntityKey::cpu_ccd(0, 1), "pdh-cpu"));
        infos.push(info(35, LOAD, EntityKey::cpu_package(0), "pdh-cpu"));
        infos.push(info(36, BUSIEST, EntityKey::system(), "nt-proc"));
        infos
    }

    /// An answer of `px` columns of seeded random values for every series of `infos`.
    fn cpu_answer(infos: &[SeriesInfo], px: u16, seed: u64) -> HistoryData {
        let mut data = answer(px);
        let mut rng = perfy_testkit::Rng::new(seed);
        for i in infos {
            let columns = (0..px)
                .map(|index| {
                    let (a, b) = (rng.unit_f64() as f32, rng.unit_f64() as f32);
                    Column {
                        index,
                        first: a,
                        min: a.min(b),
                        max: a.max(b),
                        last: b,
                    }
                })
                .collect();
            data.envelopes.insert(
                i.id,
                perfy_wire::ui::SeriesEnvelope {
                    id: i.id,
                    columns,
                    gaps: Vec::new(),
                },
            );
        }
        data
    }

    /// §3.1: the package line and the busiest thread are neutral and CCD n takes role colour n, the colours of the
    /// Now CCD table's swatches (`cpu_view::role_colour`), in both themes.
    #[test]
    fn the_cpu_lines_take_the_role_colours_in_both_themes() {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let infos = cpu_infos();
            type Seen = Vec<(String, Color32)>;
            let mut h = egui_kittest::Harness::builder()
                .with_theme(theme)
                .build_ui_state(
                    move |ui, (seen, text): &mut (Seen, Color32)| {
                        let refs: Vec<&SeriesInfo> = infos.iter().collect();
                        let chart =
                            CpuChart::of(ui, &refs, &Model::default()).expect("a CPU chart");
                        *seen = chart
                            .legend_rows()
                            .iter()
                            .map(|r| (r.info.caption(), r.colour))
                            .collect();
                        *text = ui.visuals().text_color();
                    },
                    (Vec::new(), Color32::TRANSPARENT),
                );
            h.run_steps(1);
            let (seen, text) = h.state().clone();
            assert_eq!(
                seen,
                [
                    ("Series 35: Load".to_owned(), text),
                    (
                        "CCD 0: Load".to_owned(),
                        palette::categorical(0, &theme.default_visuals())
                    ),
                    (
                        "CCD 1: Load".to_owned(),
                        palette::categorical(1, &theme.default_visuals())
                    ),
                    ("Series 36: Busiest thread".to_owned(), text),
                ]
            );
        }
    }

    /// UIR-38: what the chart derives from an answer is kept between frames while the answer stays, and derived
    /// again from a new answer.
    #[test]
    fn the_derived_values_are_kept_until_a_new_answer() {
        let infos = cpu_infos();
        let first = cpu_answer(&infos, 64, 1);
        let mut second = cpu_answer(&infos, 64, 2);
        second.request = first.request + 1;
        let state = (first, Vec::<Arc<Derived>>::new());
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            move |ui, (data, seen): &mut (HistoryData, Vec<Arc<Derived>>)| {
                let refs: Vec<&SeriesInfo> = infos.iter().collect();
                let chart = CpuChart::of(ui, &refs, &Model::default()).expect("a CPU chart");
                seen.push(chart.derived(ui.ctx(), data));
            },
            state,
        );
        h.run_steps(3);
        let kept = &h.state().1;
        assert!(kept.windows(2).all(|w| Arc::ptr_eq(&w[0], &w[1])));
        let before = Arc::clone(&kept[0]);
        h.state_mut().0 = second.clone();
        h.run_steps(1);
        let after = h.state().1.last().cloned().expect("derived");
        assert!(!Arc::ptr_eq(&before, &after));
        assert_eq!(after.request, second.request);
        let envelopes: Vec<&[Column]> = (1..=32u32)
            .filter_map(|id| second.envelopes.get(&SeriesId(id)))
            .map(|e| e.columns.as_slice())
            .collect();
        assert_eq!(after.bands, spread_band(&second, envelopes, &[], 100.0));
    }

    /// BC-222: the heat strip's image is never wider than the largest texture the renderer takes
    /// (`max_texture_side`, 2 048 in the test harness and under glow on this machine): a plot wider than that in
    /// pixels (2 560 x 1 440 at 150 %) queried more columns, and the window ended in a panic on the upload.
    #[test]
    fn the_strip_image_fits_the_largest_texture() {
        let infos = cpu_infos();
        let data = cpu_answer(&infos, 4096, 1);
        let state = (data, None::<(usize, usize)>);
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            move |ui, (data, seen): &mut (HistoryData, Option<(usize, usize)>)| {
                let refs: Vec<&SeriesInfo> = infos.iter().collect();
                let chart = CpuChart::of(ui, &refs, &Model::default()).expect("a CPU chart");
                let derived = chart.derived(ui.ctx(), data);
                let columns = derived
                    .image
                    .as_ref()
                    .map_or(0, heat_strip::HistoryImage::columns);
                // A texel keeps the higher load of the two columns it covers.
                let l = chart
                    .topology
                    .logical()
                    .next()
                    .expect("a logical processor");
                let load = |c| match derived.strip.cell(&l, c) {
                    heat_strip::Cell::Load(v) => v,
                    _ => f32::NAN,
                };
                assert_eq!(
                    derived.strip.merged_cell(&l, 1, 4096, 2048),
                    heat_strip::Cell::Load(load(2).max(load(3)))
                );
                *seen = Some((columns, ui.ctx().input(|i| i.max_texture_side)));
            },
            state,
        );
        h.run_steps(1);
        let (columns, side) = h.state().1.expect("drawn");
        assert!(side < 4096, "the harness's limit: {side}");
        assert!(
            columns > 0 && columns <= side,
            "{columns} columns for {side}"
        );
    }

    /// UIR-13 and UIR-38 budget: the CPU chart of 36 series (32 logical processors, 2 CCDs, the package, the
    /// busiest thread) over 2 048 columns, with its 32 x 2 048 heat strip, drawn and tessellated per frame, with the
    /// page's time column computed from its marks (item 293). Records the mean frame time: 7.2 ms in a release build
    /// before UIR-38, 2.5-3.2 ms after (budget 4 ms), 2.6 ms with the time column. Fails only above 1 s (a hang), so
    /// that a loaded machine does not fail it.
    #[test]
    fn slow_the_cpu_chart_of_36_series_and_2048_columns_fits_the_frame_budget() {
        const PX: u16 = 2048;
        let infos = cpu_infos();
        let data = cpu_answer(&infos, PX, 36);
        let profile = FormatProfile::day_first();
        let hidden = std::collections::BTreeSet::new();
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(2200.0, 800.0))
            .with_pixels_per_point(1.0)
            .build_ui(move |ui| {
                let refs: Vec<&SeriesInfo> = infos.iter().collect();
                let chart = CpuChart::of(ui, &refs, &Model::default()).expect("a CPU chart");
                let view = ChartView {
                    index: 0,
                    title: TITLE,
                    height: 170.0,
                    infos: &refs,
                    data: &data,
                    hidden: &hidden,
                    range: (data.from, data.to),
                    profile: &profile,
                    cursor: None,
                    pinned: false,
                    held: false,
                    live: None,
                    column: super::super::column::TimeColumn::default(),
                };
                let marks = chart.axis_marks(ui, &view, chart::label_height(ui));
                let column = super::super::column::measure(ui, &[marks], &chart.strip_labels());
                chart.draw(ui, &ChartView { column, ..view });
            });
        h.step();
        let frames = 20u32;
        let start = std::time::Instant::now();
        let mut vertices = 0;
        for _ in 0..frames {
            h.step();
            let output = h.output();
            let meshes = h
                .ctx
                .tessellate(output.shapes.clone(), output.pixels_per_point);
            vertices = meshes
                .iter()
                .map(|m| match &m.primitive {
                    egui::epaint::Primitive::Mesh(mesh) => mesh.vertices.len(),
                    egui::epaint::Primitive::Callback(_) => 0,
                })
                .sum::<usize>();
        }
        let per_frame = start.elapsed() / frames;
        eprintln!(
            "history CPU chart, 36 series x {PX} columns and a 32 x {PX} strip: {:.2} ms per frame (draw and tessellation, {} build), {vertices} vertices",
            per_frame.as_secs_f64() * 1e3,
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            }
        );
        assert!(
            per_frame < std::time::Duration::from_secs(1),
            "{per_frame:?}"
        );
    }
}
