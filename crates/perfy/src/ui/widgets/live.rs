//! The live-value cell (BC-600): a value that changes every second is drawn in a cell of a fixed width, aligned to
//! its right edge, so that a longer text (9.9 % becoming 10.0 %) never widens a column and moves the table.
//!
//! The width of a cell is that of the widest ordinary text of its unit or column ([`unit_width`], [`texts_width`]),
//! measured in the font in use, as wide as the columns were before when every value had two digits. A text one
//! character wider (100.0 %, 105.3 W) extends into the gap to the left of the cell ([`BLEED`]) without changing the
//! cell's footprint; a text wider than that is cut with an ellipsis, the same way everywhere, and its full text stays
//! in the node's accessible value and in a hover text. NaN, infinities and negative values are written by the format
//! profile and take the same width.

use crate::ui::format::{FormatProfile, state_text};
use eframe::egui::{
    Align, Label, Layout, Response, RichText, Role, Sense, TextFormat, TextStyle, TextWrapMode, Ui,
    UiBuilder, Vec2, WidgetInfo, text::LayoutJob,
};
use perfy_model::units::Unit;

/// How far a text wider than its cell extends to the left of it, in points: one digit, within the 8 to 12 points
/// between the cells of a table.
pub const BLEED: f32 = 7.5;

/// The most characters the width of a state's words is sized for.
const STATE_CHARS: usize = 18;

/// The per-second counters whose ordinary values reach millions per second (LC-10): seven digits. A PCIe 5 NVMe
/// drive does over a million random operations per second.
pub const HIGH_RATES: [&str; 6] = [
    "cpu.system_calls",
    "cpu.context_switches",
    "mem.page_faults",
    "mem.repurposed",
    "disk.read.ops",
    "disk.write.ops",
];

/// The counts whose ordinary values reach hundreds of thousands (LE-06): the system's handles (170 000 to 182 000 on
/// the reference machine) and threads; seven digits.
pub const HIGH_COUNTS: [&str; 2] = ["proc.handles", "proc.threads"];

/// The widest ordinary stored values of `unit` (negative ones where the unit has them), in stored units.
fn ordinary(unit: Unit, metric: &str) -> &'static [f64] {
    const GIB: f64 = 1_073_741_824.0;
    match unit {
        Unit::Ratio if metric.ends_with(".duty") => &[1.0],
        Unit::Ratio => &[0.999],
        // BC-2001: a GPU hotspot and some processors pass 100 °C ("104.5 °C").
        Unit::Celsius => &[109.9, -9.9],
        // BC-2001 (DEC-174): a CPU package draws 100 to 300 W against limits of 200 W and more, its TDC and EDC run
        // past 100 A, and a graphics card past 300 W; sized for "99.9 W" the CPU card cut "101.2 ..." once the
        // window drew with Inter's wider digits.
        Unit::Watt | Unit::Ampere => &[999.9],
        Unit::Joule => &[99.9],
        Unit::Volt => &[-12.0],
        // BC-3161 (item 408): a display's refresh rate reads in Hz ("1 000.00 Hz" for the fastest monitors of 2026); a
        // clock's widths ("9.99 GHz") would size its column for a ten-digit number of hertz.
        Unit::Hertz if crate::ui::format::LOW_HERTZ.contains(&metric) => &[1_000.0],
        Unit::Hertz => &[9.99e9, 999e6],
        Unit::Byte if metric.starts_with("disk.") => &[999.9e9],
        Unit::Byte => &[99.9 * GIB, 999.0 * 1_048_576.0],
        // Network rates in bit/s, storage rates in MB/s. LC-10 (BC-2001): an NVMe drive reads several GB/s
        // ("14 800.0 MB/s" on PCIe 5), which a column sized for "999.9 MB/s" cut.
        Unit::BytePerSecond if metric.starts_with("net.") => &[99.99e9 / 8.0, 999.9e6 / 8.0],
        Unit::BytePerSecond => &[99_999.9e6],
        Unit::Second => &[0.0999, 59.9],
        // LE-06 (BC-2001): the system's handles were cut "Handles 170..." at the four digits of the other counts.
        Unit::Count if HIGH_COUNTS.contains(&metric) => &[9_999_999.0],
        Unit::Count => &[9_999.0],
        // LC-10 (BC-2001): system calls, context switches and page faults run in the millions per second on a
        // busy PC; their columns cut "1 533 79..." at the five digits of the other rates.
        Unit::PerSecond if HIGH_RATES.contains(&metric) => &[9_999_999.0],
        Unit::PerSecond => &[99_999.0, 99.9],
        Unit::RevolutionsPerMinute => &[9_999.0],
        Unit::DecibelMilliwatt => &[-100.0],
    }
}

/// The width of the widest of `texts` in the body font, in points.
pub fn texts_width<I, S>(ui: &Ui, texts: I) -> f32
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let font = TextStyle::Body.resolve(ui.style());
    let colour = ui.visuals().text_color();
    texts
        .into_iter()
        .map(|t| {
            ui.painter()
                .layout_no_wrap(t.as_ref().to_owned(), font.clone(), colour)
                .size()
                .x
        })
        .fold(0.0, f32::max)
        .ceil()
}

/// The sizes of texts kept from one pass to the next in egui's memory (P-F06 of the 0.2.4 audit): a pass of Now
/// asked the width of a live value 185 times and the height of a line 245 times, each a layout of several texts.
#[derive(Clone, Default)]
struct KeptSizes {
    /// The pass in which `stamp` was last compared.
    checked_in: u64,
    /// What every size depends on beside its own key ([`sizes_stamp`]).
    stamp: u64,
    sizes: eframe::egui::IdMap<f32>,
}

/// What the size of any text depends on beside the text and its font: the pixels per point (the text size setting
/// is a zoom, and a monitor of another scale changes them) and the fonts bound to each family (set once, when the
/// window starts; in effect from the next pass).
fn sizes_stamp(ctx: &eframe::egui::Context) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    ctx.pixels_per_point().to_bits().hash(&mut hasher);
    ctx.fonts(|f| f.definitions().families.hash(&mut hasher));
    hasher.finish()
}

/// The size kept for `key` in the body font of `ui`, else `measure()`, kept from then on. `key` names the texts
/// measured; the font's size and family as `ui` resolves them are part of the key, and every kept size is dropped
/// when [`sizes_stamp`] changes, compared once per pass. Debug builds measure again at each use and compare
/// (BC-2976: a kept value shown after its input changed).
fn kept_size(
    ui: &Ui,
    key: impl std::hash::Hash + std::fmt::Debug,
    measure: impl FnOnce() -> f32,
) -> f32 {
    let ctx = ui.ctx();
    let font = TextStyle::Body.resolve(ui.style());
    let id = eframe::egui::Id::unique(("perfy-kept-size", font.size.to_bits(), &font.family, key));
    let store = eframe::egui::Id::unique("perfy-kept-sizes");
    let pass = ctx.cumulative_pass_nr();
    // `Err`: the stamp was not compared in this pass yet.
    let found = ctx.data_mut(|d| {
        let kept = d.get_temp_mut_or_default::<KeptSizes>(store);
        if kept.checked_in == pass {
            Ok(kept.sizes.get(&id).copied())
        } else {
            Err(())
        }
    });
    let found = match found {
        Ok(found) => found,
        Err(()) => {
            let stamp = sizes_stamp(ctx);
            ctx.data_mut(|d| {
                let kept = d.get_temp_mut_or_default::<KeptSizes>(store);
                if kept.stamp != stamp {
                    kept.sizes.clear();
                    kept.stamp = stamp;
                }
                kept.checked_in = pass;
                kept.sizes.get(&id).copied()
            })
        }
    };
    if let Some(size) = found {
        #[cfg(debug_assertions)]
        {
            let fresh = measure();
            assert!(
                fresh.to_bits() == size.to_bits(),
                "BC-2976: a kept text size ({size}) differs from a fresh one ({fresh}), so its key misses an input"
            );
        }
        return size;
    }
    let size = measure();
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<KeptSizes>(store)
            .sizes
            .insert(id, size);
    });
    size
}

/// The width of a live value of `unit` and `metric`: the widest of its ordinary texts (the words of a state series).
/// Kept until the font, the pixels per point or the number format changes ([`kept_size`]).
pub fn unit_width(ui: &Ui, profile: &FormatProfile, unit: Unit, metric: &str) -> f32 {
    kept_size(
        ui,
        ("unit", unit, metric, &profile.decimal, &profile.group),
        || measured_unit_width(ui, profile, unit, metric),
    )
}

fn measured_unit_width(ui: &Ui, profile: &FormatProfile, unit: Unit, metric: &str) -> f32 {
    // A mask of reasons (NVML clock events) is sized by its single reasons; the combinations are cut.
    let codes: Vec<i32> = if metric == "gpu.clock.reasons" {
        vec![0, 1, 2, 4, 8, 0x10, 0x20, 0x40, 0x80, 0x100]
    } else {
        (-1..=24).collect()
    };
    let words: Vec<String> = codes
        .into_iter()
        .filter_map(|code| state_text(metric, f64::from(code)))
        .collect();
    if !words.is_empty() {
        // Words are as wide as the longest of them, up to [`STATE_CHARS`] characters: a longer one is cut.
        let cap = texts_width(ui, ["0".repeat(STATE_CHARS)]);
        return texts_width(ui, words).min(cap);
    }
    texts_width(
        ui,
        ordinary(unit, metric)
            .iter()
            .map(|v| profile.quantity(unit, metric, *v)),
    )
}

/// The height of one line of body text, as a plain label takes it. Kept until the font or the pixels per point
/// change ([`kept_size`]).
fn line_height(ui: &Ui) -> f32 {
    kept_size(ui, "line", || {
        let font = TextStyle::Body.resolve(ui.style());
        ui.painter()
            .layout_no_wrap("0".to_owned(), font, ui.visuals().text_color())
            .size()
            .y
    })
}

/// Draws what `add` adds in a cell of `width` points, aligned to the right edge. The cell takes `width` points and
/// one line of height whatever the text; the text may extend [`BLEED`] points to the left of it, a longer text is cut
/// with an ellipsis.
pub fn cell<R>(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let width = if width.is_finite() {
        width.max(0.0)
    } else {
        0.0
    };
    let (_, footprint) = ui.allocate_space(Vec2::new(width, line_height(ui)));
    let drawn = footprint.with_min_x(footprint.left() - BLEED);
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(drawn)
            .layout(Layout::right_to_left(Align::Center))
            .sense(Sense::hover()),
    );
    child.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
    add(&mut child)
}

/// A column heading over a live-value column (CPU-UI-1): the strong text right-aligned in a cell of `width` points,
/// the width of the cells below it, so that the heading ends at the same edge as the values.
pub fn head(ui: &mut Ui, text: &str, width: f32) -> Response {
    cell(ui, width, |ui| ui.label(RichText::new(text).strong()))
}

/// A named text of at most `lines` rows (a value line that can be long, like "Received 3.3 Mbit/s, sent 578 kbit/s")
/// in the width left, in a box of exactly `lines` rows: the box and its accessible node keep their rectangle
/// whether the text takes one row or all of them, and a text beyond the last row is cut with an ellipsis (full text
/// in the node's value).
pub fn block(ui: &mut Ui, name: &str, text: &str, lines: usize) -> Response {
    let lines = lines.max(1);
    let width = ui.available_width();
    let width = if width.is_finite() {
        width.max(0.0)
    } else {
        0.0
    };
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(width, line_height(ui) * lines as f32),
        Sense::hover(),
    );
    let colour = ui.visuals().text_color();
    let mut job = LayoutJob::single_section(
        text.to_owned(),
        TextFormat::simple(TextStyle::Body.resolve(ui.style()), colour),
    );
    job.wrap.max_width = width;
    job.wrap.max_rows = lines;
    job.wrap.overflow_character = Some('\u{2026}');
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(rect.min, galley, colour);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::Unknown, true, name);
        info.current_text_value = Some(text.to_owned());
        info
    });
    response
}

fn elided_id(name: &str) -> eframe::egui::Id {
    eframe::egui::Id::unique(("perfy-live-block-elided", name))
}

/// Whether the text of the block named `name` was cut with an ellipsis when it was last drawn (more rows than
/// the block may take); `false` before it was drawn.
pub fn elided(ctx: &eframe::egui::Context, name: &str) -> bool {
    ctx.data(|d| d.get_temp::<bool>(elided_id(name)))
        .unwrap_or(false)
}

/// The digits a number is padded to when the rows of a block are measured: every number of the text is taken at its
/// widest ordinary form (100.0 %, 999.9 W), so that the rows do not depend on the value of the moment (BC-766).
const PADDED_DIGITS: usize = 3;

/// `text` with every run of digits shorter than [`PADDED_DIGITS`] padded with 8s on the left, but not the decimals
/// after a separator ("9.3 %" is measured as "889.3 %"): the text the rows of a block are reserved for.
fn widest_form(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 8);
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        if c.is_ascii_digit() {
            let len = chars
                .iter()
                .skip(i)
                .take_while(|d| d.is_ascii_digit())
                .count();
            let decimals = i > 0 && chars.get(i - 1).is_some_and(|p| matches!(p, '.' | ','));
            let pad = if decimals {
                0
            } else {
                PADDED_DIGITS.saturating_sub(len)
            };
            out.extend(std::iter::repeat_n('8', pad));
            out.extend(chars.iter().skip(i).take(len));
            i += len;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// [`block`] for a text that is never cut for want of room (LC-09): at least `min_lines` rows, more when the text needs
/// them, up to `max_lines`; only a text beyond the last of those is cut with an ellipsis ([`elided`] says so). The
/// rows are those of the text with its numbers at their widest ([`widest_form`]), or of the text itself when that is
/// longer, so that a value gaining a digit does not change the height of what the block sits in (BC-766); lines that
/// are long by nature may reserve more in `min_lines`.
pub fn block_growing(
    ui: &mut Ui,
    name: &str,
    text: &str,
    min_lines: usize,
    max_lines: usize,
) -> Response {
    let min_lines = min_lines.max(1);
    let max_lines = max_lines.max(min_lines);
    let width = ui.available_width();
    let width = if width.is_finite() {
        width.max(0.0)
    } else {
        0.0
    };
    let colour = ui.visuals().text_color();
    let layout = |text: &str| {
        let mut job = LayoutJob::single_section(
            text.to_owned(),
            TextFormat::simple(TextStyle::Body.resolve(ui.style()), colour),
        );
        job.wrap.max_width = width;
        job.wrap.max_rows = max_lines;
        job.wrap.overflow_character = Some('\u{2026}');
        ui.painter().layout_job(job)
    };
    let galley = layout(text);
    let widest = layout(&widest_form(text)).rows.len();
    let rows = galley.rows.len().max(widest).clamp(min_lines, max_lines);
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(width, line_height(ui) * rows as f32),
        Sense::hover(),
    );
    let elided = galley.elided;
    ui.ctx()
        .data_mut(|d| d.insert_temp(elided_id(name), elided));
    ui.painter().galley(rect.min, galley, colour);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::Unknown, true, name);
        info.current_text_value = Some(text.to_owned());
        info
    });
    response
}

/// A named sentence (a text that changes with the data, like "Capped (vsync)" or "12 other processes") in a cell of
/// `width` points: the cell and its accessible node keep their rectangle whatever the text, the text is aligned to
/// the left edge, and one that does not fit is cut with an ellipsis (full text in the node's value and on hover).
/// The cell is as wide as the widest text the sentence can be ([`texts_width`]).
pub fn sentence(ui: &mut Ui, name: &str, text: &str, width: f32, strong: bool) -> Response {
    let width = if width.is_finite() {
        width.max(0.0)
    } else {
        0.0
    };
    let rich = if strong {
        RichText::new(text).strong()
    } else {
        RichText::new(text)
    };
    let label = Label::new(rich).truncate().halign(Align::Min);
    let response = ui.add_sized(Vec2::new(width, line_height(ui)), label);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::Unknown, true, name);
        info.current_text_value = Some(text.to_owned());
        info
    });
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;

    /// The x position of a widget placed after a cell of `width` points holding `text`, and the cell's text rectangle.
    fn after_cell(text: &str, width: f32) -> (f32, egui::Rect) {
        let ctx = egui::Context::default();
        let mut out = (0.0, egui::Rect::NOTHING);
        // The first pass loads the fonts; measure in the second.
        for _ in 0..2 {
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.horizontal(|ui| {
                    let label = cell(ui, width, |ui| ui.label(text));
                    let next = ui.label("next");
                    out = (next.rect.left(), label.rect);
                });
            });
            output.drop_without_applying_deltas();
        }
        out
    }

    /// BC-600: whatever the text, the widget after the cell stays where it is, and the text ends at the cell's right
    /// edge; a text wider than the cell and its bleed is cut instead of pushing its neighbour.
    #[test]
    fn a_cell_keeps_its_footprint_whatever_its_text() {
        let texts = [
            "9.9 %",
            "10.0 %",
            "100.0 %",
            "\u{2212}1 234 567 890.0 MB/s",
            "NaN NaN NaN NaN NaN NaN NaN",
            "",
        ];
        let width = 60.0;
        let reference = after_cell("9.9 %", width);
        for text in texts {
            let (next, label) = after_cell(text, width);
            assert!(
                (next - reference.0).abs() < 0.5,
                "{text:?}: next widget at {next}, not {}",
                reference.0
            );
            if !text.is_empty() {
                assert!(
                    (label.right() - reference.1.right()).abs() < 0.5,
                    "{text:?}: text ends at {}, not {}",
                    label.right(),
                    reference.1.right()
                );
                assert!(
                    label.width() <= width + BLEED + 0.5,
                    "{text:?}: {} wide",
                    label.width()
                );
            }
        }
    }

    /// The rectangle of a block of `lines` rows holding `text` in a column of `column` points, and of the widget below.
    fn block_rects(text: &str, lines: usize, column: f32) -> (egui::Rect, f32) {
        let ctx = egui::Context::default();
        let mut out = (egui::Rect::NOTHING, 0.0);
        for _ in 0..2 {
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.vertical(|ui| {
                    ui.set_width(column);
                    let r = block(ui, "name", text, lines);
                    let below = ui.label("below");
                    out = (r.rect, below.rect.top());
                });
            });
            output.drop_without_applying_deltas();
        }
        out
    }

    /// BC-766: a block takes its rows whether its text is short, fills them or overflows them, so what is below it
    /// never moves; the text beyond the last row is cut.
    #[test]
    fn a_block_keeps_its_rows_whatever_its_text() {
        let long = "Received 3.3 Mbit/s and sent 578 kbit/s, ".repeat(12);
        let reference = block_rects("1 kbit/s", 2, 180.0);
        for text in [
            "",
            "1 kbit/s",
            "Received 3.3 Mbit/s, sent 578 kbit/s",
            long.as_str(),
        ] {
            let (rect, below) = block_rects(text, 2, 180.0);
            assert!(
                (rect.height() - reference.0.height()).abs() < 0.5
                    && (rect.width() - reference.0.width()).abs() < 0.5
                    && (below - reference.1).abs() < 0.5,
                "{text:.20}: {rect:?}, below at {below}"
            );
        }
    }

    /// A width that is NaN, infinite or negative is a cell of no width, not a panic or an infinite one.
    #[test]
    fn a_cell_survives_absurd_widths() {
        for width in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -5.0] {
            let (next, _) = after_cell("1 %", width);
            assert!(next.is_finite(), "{width}");
        }
    }

    /// The rows of a tile line are reserved for its numbers at their widest (BC-766, LC-09).
    #[test]
    fn numbers_are_measured_at_their_widest() {
        assert_eq!(widest_form("CCD 1 9.3 %"), "CCD 881 889.3 %");
        assert_eq!(widest_form("216.1 W"), "216.1 W");
        assert_eq!(widest_form("p99 18.4 ms"), "p899 818.4 ms");
        assert_eq!(widest_form("12 345 678"), "812 345 678");
        assert_eq!(widest_form("no digits"), "no digits");
        assert_eq!(widest_form(""), "");
    }

    /// LC-10 (BC-2001): a counter that reaches millions per second (system calls, page faults, NVMe operations) is
    /// sized for seven digits and a storage rate for a PCIe 5 NVMe drive, so that Now's scheduler, memory and storage
    /// rows and Components show "1 036 092 /s" and "14 800.0 MB/s" whole; the other rates keep five digits.
    #[test]
    fn rates_in_the_millions_are_sized_for_seven_digits() {
        let ctx = egui::Context::default();
        let profile = FormatProfile::en_us();
        let mut widths = (0.0, 0.0, 0.0, 0.0, 0.0);
        for _ in 0..2 {
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let millions = profile.quantity(Unit::PerSecond, "cpu.system_calls", 1_036_092.0);
                let nvme = profile.quantity(Unit::BytePerSecond, "disk.read.bytes", 14.8e9);
                widths = (
                    unit_width(ui, &profile, Unit::PerSecond, "cpu.system_calls"),
                    texts_width(ui, [millions]),
                    unit_width(ui, &profile, Unit::PerSecond, "mem.pages_input"),
                    unit_width(ui, &profile, Unit::BytePerSecond, "disk.read.bytes"),
                    texts_width(ui, [nvme]),
                );
            });
            output.drop_without_applying_deltas();
        }
        let (high, text, other, storage, nvme) = widths;
        assert!(high >= text, "{high} < {text}");
        assert!(other < text, "{other} >= {text}");
        assert!(storage >= nvme, "{storage} < {nvme}");
        for metric in HIGH_RATES {
            assert!(perfy_model::metrics::is_known(metric), "{metric}");
        }
    }

    /// BC-2001 (DEC-174): power, current and temperature cells hold three digits before the point, in the window's
    /// fonts: a package at "312.4 W" of a "225.0 A" EDC limit, a hotspot at "104.5 °C" (the CPU card cut "101.2 W"
    /// once the window drew with Inter).
    #[test]
    fn power_current_and_temperature_cells_hold_three_digits() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::ui::fonts::embedded());
        let profile = FormatProfile::en_us();
        let cases = [
            (Unit::Watt, "cpu.pkg.power", 312.4),
            (Unit::Ampere, "cpu.pkg.edc", 225.0),
            (Unit::Celsius, "gpu.temp.hotspot", 104.5),
        ];
        let mut widths = Vec::new();
        for _ in 0..2 {
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                widths = cases
                    .iter()
                    .map(|(unit, metric, v)| {
                        let text = profile.quantity(*unit, metric, *v);
                        (
                            text.clone(),
                            unit_width(ui, &profile, *unit, metric),
                            texts_width(ui, [text]),
                        )
                    })
                    .collect();
            });
            output.drop_without_applying_deltas();
        }
        for (text, cell, needed) in widths {
            assert!(cell >= needed, "{text}: {cell} < {needed}");
        }
    }

    /// LE-06 (BC-2001): the system's handles run in the hundreds of thousands, so handles and threads are sized for
    /// seven digits ("250 000" whole, it was cut "170..."); the other counts keep four.
    #[test]
    fn handle_counts_in_the_hundreds_of_thousands_are_sized_for_seven_digits() {
        let ctx = egui::Context::default();
        let profile = FormatProfile::en_us();
        let mut widths = (0.0, 0.0, 0.0);
        for _ in 0..2 {
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let handles = profile.quantity(Unit::Count, "proc.handles", 250_000.0);
                widths = (
                    unit_width(ui, &profile, Unit::Count, "proc.handles"),
                    texts_width(ui, [handles]),
                    unit_width(ui, &profile, Unit::Count, "proc.count"),
                );
            });
            output.drop_without_applying_deltas();
        }
        let (high, text, other) = widths;
        assert!(high >= text, "{high} < {text}");
        assert!(other < text, "{other} >= {text}");
        for metric in HIGH_COUNTS {
            assert!(perfy_model::metrics::is_known(metric), "{metric}");
        }
    }
}
