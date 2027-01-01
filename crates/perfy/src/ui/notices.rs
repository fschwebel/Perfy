//! The third-party notices in the window (item 713): `THIRD-PARTY-NOTICES.txt` of the repository root, compiled in (no
//! network), which the package also installs next to `perfy.exe`. `cargo xtask licence --notices` writes the file and
//! the gate keeps it equal to what the package ships.
//!
//! The text is far longer than a page (about 2,000 lines), so it is shown as rows of one line each, wrapped here once
//! per width and text size, and only the rows in view are laid out ([`crate::ui::widgets::rows_in_page`]). The rules
//! of `=` and `-` of the file are left out, its titles are strong, the lines of an entry (a work's name, then its
//! indented facts) stay lines of their own, and the lines of any other block are joined so that they wrap at any
//! width. Any text parses (AGENTS.md section 15).

use eframe::egui;
use std::sync::{Arc, LazyLock};

/// The notices as compiled.
pub const TEXT: &str = include_str!("../../../../THIRD-PARTY-NOTICES.txt");

/// How far the lines under an entry's name are indented in the file, in spaces.
const INDENT: &str = "  ";

/// What stands before those lines in the window.
const SHOWN_INDENT: &str = "    ";

/// One line of the notices before wrapping; an empty text is the space between two blocks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    /// A title, or the name of a work.
    pub strong: bool,
    pub indented: bool,
    pub text: String,
}

/// Whether `line` is a rule: 80 times the same `=` or `-`.
fn is_rule(line: &str) -> bool {
    line.len() == 80 && (line.bytes().all(|b| b == b'=') || line.bytes().all(|b| b == b'-'))
}

/// The lines of one block of `block` (never empty), a title when a rule touches it.
fn block_lines(block: &[&str], title: bool) -> Vec<Line> {
    let line = |text: &str, strong: bool, indented: bool| Line {
        strong,
        indented,
        text: text.trim().to_owned(),
    };
    let Some((first, rest)) = block.split_first() else {
        return Vec::new();
    };
    let entry = !first.starts_with(' ')
        && !rest.is_empty()
        && rest.iter().all(|l| {
            l.strip_prefix(INDENT)
                .is_some_and(|t| !t.starts_with([' ', '\t']))
        });
    if entry {
        return std::iter::once(line(first, true, false))
            .chain(rest.iter().map(|l| line(l, false, true)))
            .collect();
    }
    let joined = block.iter().map(|l| l.trim()).collect::<Vec<_>>().join(" ");
    vec![line(&joined, title, false)]
}

/// The lines of `text`, an empty one between two blocks. Never fails: an empty text has none.
pub fn lines(text: &str) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    let mut after_rule = false;
    let mut close = |block: &mut Vec<&str>, title: bool| {
        if !block.is_empty() {
            if !out.is_empty() {
                out.push(Line::default());
            }
            out.extend(block_lines(block, title));
            block.clear();
        }
    };
    for line in text.lines() {
        if is_rule(line) {
            // The title above a rule, or between two of them.
            close(&mut block, true);
            after_rule = true;
        } else if line.trim().is_empty() {
            // A line alone under a rule.
            let title = after_rule && block.len() == 1;
            close(&mut block, title);
            after_rule = false;
        } else {
            block.push(line);
        }
    }
    close(&mut block, false);
    out
}

/// The lines of the compiled notices, parsed once.
pub fn compiled() -> &'static [Line] {
    static LINES: LazyLock<Vec<Line>> = LazyLock::new(|| lines(TEXT));
    &LINES
}

/// `text` cut into rows no wider than `width`, `width_of` giving the width of a character: at a space when there is
/// one, inside a word that is wider than a row by itself otherwise. Every row holds at least one character.
fn wrap(text: &str, width: f32, width_of: &mut impl FnMut(char) -> f32) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut used = 0.0_f32;
    let space = width_of(' ');
    for word in text.split_whitespace() {
        let wide: f32 = word.chars().map(&mut *width_of).sum();
        if !row.is_empty() {
            if used + space + wide <= width {
                row.push(' ');
                used += space;
            } else {
                rows.push(std::mem::take(&mut row));
                used = 0.0;
            }
        }
        if wide <= width {
            row.push_str(word);
            used += wide;
            continue;
        }
        for c in word.chars() {
            let one = width_of(c);
            if !row.is_empty() && used + one > width {
                rows.push(std::mem::take(&mut row));
                used = 0.0;
            }
            row.push(c);
            used += one;
        }
    }
    if !row.is_empty() || rows.is_empty() {
        rows.push(row);
    }
    rows
}

/// The rows of `lines` at `width` points: each line wrapped, its rows in its own style, an indented line's rows
/// `indent` points narrower.
pub fn rows(
    lines: &[Line],
    width: f32,
    indent: f32,
    mut width_of: impl FnMut(char) -> f32,
) -> Vec<Line> {
    lines
        .iter()
        .flat_map(|l| {
            let room = if l.indented { width - indent } else { width };
            wrap(&l.text, room, &mut width_of)
                .into_iter()
                .map(|text| Line {
                    strong: l.strong,
                    indented: l.indented,
                    text,
                })
        })
        .collect()
}

/// The part of the width the rows are wrapped to: the sum of the characters' widths leaves out what the font adds or
/// takes between two of them.
const ROOM: f32 = 0.97;

/// The rows of `lines` as `ui` draws them, kept in egui's memory under `key` until the width or the text size
/// changes, so that a pass costs the rows in view only.
fn rows_for(ui: &egui::Ui, key: egui::Id, lines: &[Line]) -> Arc<Vec<Line>> {
    type Kept = (u32, u32, usize, Arc<Vec<Line>>);
    let width = ui.available_width().floor().max(1.0);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let at = (width.to_bits(), font.size.to_bits(), lines.len());
    if let Some((w, s, n, kept)) = ui.ctx().data(|d| d.get_temp::<Kept>(key))
        && (w, s, n) == at
    {
        return kept;
    }
    let made = ui.ctx().fonts_mut(|fonts| {
        let mut width_of = |c| fonts.glyph_width(&font, c);
        let indent = SHOWN_INDENT.chars().map(&mut width_of).sum();
        rows(lines, width * ROOM, indent, width_of)
    });
    let made = Arc::new(made);
    ui.ctx()
        .data_mut(|d| d.insert_temp::<Kept>(key, (at.0, at.1, at.2, Arc::clone(&made))));
    made
}

/// Draws `lines` in the page's scroll, the rows in view only: one named value per row, `Third-party notices line <n>`.
pub fn draw(ui: &mut egui::Ui, lines: &[Line]) {
    let rows = rows_for(ui, egui::Id::unique("perfy-about-notices-rows"), lines);
    crate::ui::widgets::rows_in_page(ui, rows.len(), |ui, i| {
        let Some(row) = rows.get(i) else { return };
        let indent = if row.indented { SHOWN_INDENT } else { "" };
        let mut text = egui::RichText::new(format!("{indent}{}", row.text));
        if row.strong {
            text = text.strong();
        }
        // One line whatever the widths add up to: the rows are placed by their number.
        let response = ui.add(egui::Label::new(text).extend());
        if row.text.is_empty() {
            return;
        }
        response.widget_info(|| {
            let name = format!("Third-party notices line {}", i + 1);
            let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, name);
            info.current_text_value = Some(row.text.clone());
            info
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<&str> {
        text.split_whitespace().collect()
    }

    /// Every word of the file is shown, in its order, and nothing else but its rules is left out.
    #[test]
    fn the_rows_keep_every_word_of_the_file_in_order() {
        let text: Vec<&str> = TEXT.lines().filter(|l| !is_rule(l)).collect();
        for width in [40.0, 90.0, 400.0] {
            let shown: Vec<String> = rows(compiled(), width, 2.0, |_| 1.0)
                .into_iter()
                .map(|r| r.text)
                .collect();
            // A word wider than a row is cut: compared without white space.
            assert_eq!(
                words(&shown.join(" ")).concat(),
                words(&text.join("\n")).concat(),
                "{width}"
            );
        }
    }

    #[test]
    fn no_row_is_wider_than_the_room() {
        for r in rows(compiled(), 60.0, 4.0, |_| 1.0) {
            let room = if r.indented { 56 } else { 60 };
            assert!(r.text.chars().count() <= room, "{:?}", r.text);
        }
    }

    #[test]
    fn titles_entries_and_paragraphs_are_told_apart() {
        let rule = "=".repeat(80);
        let thin = "-".repeat(80);
        let text = format!(
            "Intro one\ntwo.\n\n{rule}\nPART 1\n{rule}\n\nFonts\n{thin}\n\nInter 4.1\n  Licence: OFL-1.1\n  In: perfy.exe\n"
        );
        let of = |strong, indented, text: &str| Line {
            strong,
            indented,
            text: text.to_owned(),
        };
        assert_eq!(
            lines(&text),
            [
                of(false, false, "Intro one two."),
                Line::default(),
                of(true, false, "PART 1"),
                Line::default(),
                of(true, false, "Fonts"),
                Line::default(),
                of(true, false, "Inter 4.1"),
                of(false, true, "Licence: OFL-1.1"),
                of(false, true, "In: perfy.exe"),
            ]
        );
    }

    #[test]
    fn any_text_and_any_width_give_rows() {
        assert!(lines("").is_empty());
        for text in ["\u{0}", "---", "  x", "a\r\n\r\n  b", &"w".repeat(500)] {
            for width in [f32::NAN, -5.0, 0.0, 1.0, f32::INFINITY] {
                let made = rows(&lines(text), width, 10.0, |_| 7.0);
                assert!(made.len() <= 600, "{text:?} at {width}");
            }
        }
    }
}
