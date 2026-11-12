//! Know your PC (docs/design/ui.md section 3.10, DEC-157): lessons on what the parts of this PC are and how they
//! work, chosen by the hardware Perfy has read and quoting this PC's own values. The theory; Advice is the practice.
//!
//! - [`text`] parses the lesson files ([`lessons::ALL`], compiled in), [`cond`] evaluates their conditions over the
//!   inventory facts and the source states (three-valued: an unknown condition hides the lesson), [`slots`] fills
//!   their values.
//! - A lesson shows when its `applies` condition is true; "Show all topics" (a session-only switch of the page) also
//!   shows the others in their general form. No stored history is read and nothing is stored: no read state.
//! - Order: lessons linked from an active Advice item (Alert, Advised, Early signal) first, then module order.
//!
//! The files are parsed once, at the page's first use; a file that does not parse is left out (a test fails), so
//! nothing here can stop the window (AGENTS.md section 15).

pub mod cond;
pub mod lessons;
pub mod slots;
pub mod text;

pub use cond::{Machine, Truth};
pub use text::{Basis, Block, Lesson, ParseError};

use crate::ui::format::FormatProfile;
use std::collections::BTreeSet;

/// Most lessons in "For your PC".
pub const MAX_FOR_YOU: usize = 6;

/// The parsed lessons, by module and number, and the files that did not parse.
#[derive(Debug, Clone, Default)]
pub struct Catalogue {
    pub lessons: Vec<Lesson>,
    pub errors: Vec<(String, ParseError)>,
}

/// The lessons of [`lessons::ALL`], parsed at the first call.
pub fn catalogue() -> &'static Catalogue {
    static CATALOGUE: std::sync::OnceLock<Catalogue> = std::sync::OnceLock::new();
    CATALOGUE.get_or_init(|| Catalogue::parse(lessons::ALL))
}

/// The rule id of an Advice item id: its first word (`D2 stability watch` is rule `D2`).
pub fn rule_of(item_id: &str) -> &str {
    item_id.split_whitespace().next().unwrap_or("")
}

/// A filled line of a lesson: its text and where this PC's values are in it (DEC-174: the page sets them apart).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    pub text: String,
    /// Byte ranges of `text` filled from slots, in order, on character boundaries.
    pub values: Vec<std::ops::Range<usize>>,
}

impl Line {
    /// The text cut into (piece, is a value) in order, empty pieces left out. Ranges that are not in order, overlap,
    /// pass the end or cut a character give the whole text as words: the text is never lost to a bad range.
    pub fn pieces(&self) -> Vec<(&str, bool)> {
        let mut end = 0;
        let valid = self.values.iter().all(|r| {
            let ok = r.start >= end
                && r.start <= r.end
                && self.text.is_char_boundary(r.start)
                && self.text.is_char_boundary(r.end)
                && r.end <= self.text.len();
            end = r.end;
            ok
        });
        if !valid {
            return vec![(self.text.as_str(), false)];
        }
        let mut out = Vec::new();
        let mut at = 0;
        for r in &self.values {
            if let Some(words) = self.text.get(at..r.start).filter(|w| !w.is_empty()) {
                out.push((words, false));
            }
            if let Some(value) = self.text.get(r.clone()).filter(|v| !v.is_empty()) {
                out.push((value, true));
            }
            at = r.end.max(at);
        }
        if let Some(rest) = self.text.get(at..).filter(|w| !w.is_empty()) {
            out.push((rest, false));
        }
        out
    }
}

impl std::ops::Deref for Line {
    type Target = str;
    fn deref(&self) -> &str {
        &self.text
    }
}

impl std::fmt::Display for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

/// One shown piece of a lesson, its slots filled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    Heading(Line),
    Paragraph(Line),
    Item(Line),
}

impl Shown {
    pub fn text(&self) -> &str {
        self.line()
    }

    pub fn line(&self) -> &Line {
        match self {
            Shown::Heading(t) | Shown::Paragraph(t) | Shown::Item(t) => t,
        }
    }
}

/// A lesson as shown: its essentials and its "More detail".
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Rendered {
    pub essentials: Vec<Shown>,
    pub more: Vec<Shown>,
}

/// The lessons of the page.
#[derive(Debug, Clone, Default)]
pub struct Selection<'a> {
    /// "For your PC": lessons that apply, those linked from an active Advice item first (marked `true`), then in
    /// module order; at most [`MAX_FOR_YOU`].
    pub for_you: Vec<(&'a Lesson, bool)>,
    /// "All topics": by module, each lesson with whether it applies; those that do not only with "Show all topics".
    pub modules: Vec<(u8, Vec<(&'a Lesson, bool)>)>,
    /// The lessons that do not apply (not known to apply) to this PC.
    pub other: usize,
}

impl Catalogue {
    /// Parses `files`; a file that does not parse, or repeats an id, is recorded in `errors` and left out.
    pub fn parse(files: &[lessons::File]) -> Catalogue {
        let mut out = Catalogue::default();
        for f in files {
            match text::parse(f.text) {
                Ok(lesson) if out.get(&lesson.id).is_some() => out.errors.push((
                    f.path.to_owned(),
                    ParseError {
                        line: 0,
                        message: format!("the id {} is used twice", lesson.id),
                    },
                )),
                Ok(lesson) => out.lessons.push(lesson),
                Err(e) => out.errors.push((f.path.to_owned(), e)),
            }
        }
        out.lessons.sort_by_key(|l| (l.module, l.number));
        out
    }

    pub fn get(&self, id: &str) -> Option<&Lesson> {
        self.lessons.iter().find(|l| l.id == id)
    }

    /// The lessons that apply to `machine`, in module order.
    pub fn visible<'a>(&'a self, machine: &Machine<'_>) -> Vec<&'a Lesson> {
        self.lessons
            .iter()
            .filter(|l| l.applies.eval(machine) == Truth::True)
            .collect()
    }

    /// The lesson behind Advice rule `rule` (an Advice item's "Why?"): the first that applies and links it.
    pub fn for_rule<'a>(&'a self, machine: &Machine<'_>, rule: &str) -> Option<&'a Lesson> {
        self.visible(machine)
            .into_iter()
            .find(|l| l.links.iter().any(|r| r == rule))
    }

    /// The lesson behind Hardware support row `key` (`support::Component::key`): the first that applies and names
    /// it.
    pub fn for_support<'a>(&'a self, machine: &Machine<'_>, key: &str) -> Option<&'a Lesson> {
        self.visible(machine)
            .into_iter()
            .find(|l| l.support.iter().any(|k| k == key))
    }

    /// The page's lists, with `active` the rule ids of the Advice items to act on.
    pub fn select<'a>(
        &'a self,
        machine: &Machine<'_>,
        active: &BTreeSet<String>,
        show_all: bool,
    ) -> Selection<'a> {
        let visible = self.visible(machine);
        let linked = |l: &Lesson| l.links.iter().any(|r| active.contains(r));
        let mut for_you: Vec<(&Lesson, bool)> = visible.iter().map(|l| (*l, linked(l))).collect();
        // A stable sort keeps module order within each of the two groups.
        for_you.sort_by_key(|(_, linked)| !*linked);
        for_you.truncate(MAX_FOR_YOU);
        let mut modules: Vec<(u8, Vec<(&Lesson, bool)>)> = Vec::new();
        for l in &self.lessons {
            let applies = visible.iter().any(|v| v.id == l.id);
            if !applies && !show_all {
                continue;
            }
            match modules.last_mut() {
                Some((m, list)) if *m == l.module => list.push((l, applies)),
                _ => modules.push((l.module, vec![(l, applies)])),
            }
        }
        Selection {
            for_you,
            modules,
            other: self.lessons.len().saturating_sub(visible.len()),
        }
    }
}

/// `lesson` as shown on `machine`. In the `general` form (a lesson that does not apply, shown by "Show all
/// topics", or any lesson while the service has sent no inventory) no fact is read: every slot is absent and a
/// conditional block shows only its `[general]` branch, nothing without one (DEC-157: the general form never
/// contradicts itself). Otherwise a block shows its first branch when its condition is true, its `[else]` branch
/// when false, neither when unknown, and never its `[general]` branch. A heading whose section is empty is left
/// out.
pub fn render(
    lesson: &Lesson,
    machine: &Machine<'_>,
    profile: &FormatProfile,
    general: bool,
) -> Rendered {
    let machine = if general { &Machine::NONE } else { machine };
    let walk = |blocks: &[Block]| {
        let mut out = Vec::new();
        shown(blocks, machine, profile, general, &mut out);
        without_empty_headings(out)
    };
    Rendered {
        essentials: walk(&lesson.essentials),
        more: walk(&lesson.more),
    }
}

fn shown(
    blocks: &[Block],
    machine: &Machine<'_>,
    profile: &FormatProfile,
    general: bool,
    out: &mut Vec<Shown>,
) {
    for b in blocks {
        match b {
            Block::Heading(t) => {
                if let Some(s) = slots::fill_line(t, machine, profile) {
                    out.push(Shown::Heading(s));
                }
            }
            Block::Paragraph(t) => {
                if let Some(s) = slots::fill_line(t, machine, profile) {
                    out.push(Shown::Paragraph(s));
                }
            }
            Block::Item(t) => {
                if let Some(s) = slots::fill_line(t, machine, profile) {
                    out.push(Shown::Item(s));
                }
            }
            Block::If {
                cond,
                then,
                otherwise,
                general: for_any,
            } => {
                if general {
                    shown(
                        for_any.as_deref().unwrap_or(&[]),
                        machine,
                        profile,
                        general,
                        out,
                    );
                } else {
                    match cond.eval(machine) {
                        Truth::True => shown(then, machine, profile, general, out),
                        Truth::False => shown(otherwise, machine, profile, general, out),
                        Truth::Unknown => {}
                    }
                }
            }
        }
    }
}

fn without_empty_headings(list: Vec<Shown>) -> Vec<Shown> {
    let mut out: Vec<Shown> = Vec::with_capacity(list.len());
    for s in list {
        if matches!(s, Shown::Heading(_)) && matches!(out.last(), Some(Shown::Heading(_))) {
            out.pop();
        }
        out.push(s);
    }
    if matches!(out.last(), Some(Shown::Heading(_))) {
        out.pop();
    }
    out
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
