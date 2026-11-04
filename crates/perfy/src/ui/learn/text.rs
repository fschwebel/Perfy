//! The lesson files of Know your PC (docs/design/ui.md section 3.10): a header between two `+++` lines, then a body
//! of a small subset of Markdown: `## ` headings, paragraphs, `- ` list items, `{slot}` placeholders, conditional
//! blocks (`[if <condition>]`, an optional `[else]`, an optional `[general]` for the general form, `[end]`, not
//! nested) and one `---more---` line before "More detail".
//!
//! The files are compiled in, but the parser treats them as untrusted text (AGENTS.md section 15): sizes are bounded,
//! anything outside the format is an error with its line number, and nothing panics. A lesson that does not parse
//! is left out of the page, and a test fails.

use crate::ui::learn::cond::{Cond, valid_key};

/// Largest lesson file, bytes.
pub const MAX_FILE: usize = 8 * 1024;
/// Longest line, bytes.
pub const MAX_LINE: usize = 2200;
/// Longest title, characters.
pub const MAX_TITLE: usize = 60;
/// Most blocks (headings, paragraphs, items, conditional blocks and their contents) in a lesson.
pub const MAX_BLOCKS: usize = 160;
/// Most Advice links, Hardware support rows and sources in the header.
pub const MAX_LIST: usize = 16;
/// Most slots in one paragraph, item or heading.
pub const MAX_SLOTS: usize = 16;
/// Longest named slot, bytes.
pub const MAX_SLOT_NAME: usize = 32;
/// Highest module number.
pub const MAX_MODULE: u8 = 9;

/// The Hardware support rows a lesson may explain (`support::Component::key`).
pub const SUPPORT_KEYS: [&str; 8] = [
    "cpu", "gpu", "memory", "board", "cooler", "storage", "network", "frames",
];

/// What a lesson relies on (its sources line).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Basis {
    /// It quotes this PC's facts.
    Measured,
    /// It relies on Perfy's own tables (the CPU facts table of cpu-support.md, for example).
    Table,
    /// General knowledge, reviewed as text.
    General,
}

impl Basis {
    fn parse(word: &str) -> Option<Basis> {
        match word {
            "measured" => Some(Basis::Measured),
            "table" => Some(Basis::Table),
            "general" => Some(Basis::General),
            _ => None,
        }
    }

    /// The words of the sources line.
    pub fn words(self) -> &'static str {
        match self {
            Basis::Measured => "this PC's facts as Perfy reads them",
            Basis::Table => "Perfy's own tables of hardware facts",
            Basis::General => "general knowledge",
        }
    }
}

/// A placeholder of the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Slot {
    /// `{fact:KEY}`.
    Fact(String),
    /// `{count:PATTERN}`.
    Count(String),
    /// `{name}`: a computed value (`learn::slots`).
    Named(String),
}

/// A piece of a text line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Words(String),
    Slot(Slot),
}

/// One line of text: words and slots.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Text(pub Vec<Piece>);

impl Text {
    /// The slots of the text.
    pub fn slots(&self) -> impl Iterator<Item = &Slot> {
        self.0.iter().filter_map(|p| match p {
            Piece::Slot(s) => Some(s),
            Piece::Words(_) => None,
        })
    }

    /// The text with each slot written as `placeholder`.
    pub fn with_slots_as(&self, placeholder: &str) -> String {
        self.0
            .iter()
            .map(|p| match p {
                Piece::Words(w) => w.as_str(),
                Piece::Slot(_) => placeholder,
            })
            .collect()
    }
}

/// A block of the body.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading(Text),
    Paragraph(Text),
    Item(Text),
    /// `[if cond]` then `[else]` otherwise `[general]` general `[end]`: `general` is what the general form of the
    /// lesson shows (written for any PC); `None` without a `[general]` line, and the block then shows nothing
    /// there.
    If {
        cond: Cond,
        then: Vec<Block>,
        otherwise: Vec<Block>,
        general: Option<Vec<Block>>,
    },
}

/// A parsed lesson.
#[derive(Debug, Clone, PartialEq)]
pub struct Lesson {
    /// `<module>.<n>`: never shown.
    pub id: String,
    pub module: u8,
    /// The `<n>` of the id: the order within the module.
    pub number: u16,
    pub title: String,
    pub applies: Cond,
    /// The Advice rule ids whose items get a "Why?" opening this lesson.
    pub links: Vec<String>,
    /// The Hardware support rows (`support::Component::key`) whose "Why?" opens this lesson.
    pub support: Vec<String>,
    pub sources: Vec<Basis>,
    pub essentials: Vec<Block>,
    pub more: Vec<Block>,
}

impl Lesson {
    /// Every block of the lesson, conditional blocks' contents included, in file order.
    pub fn all_blocks(&self) -> Vec<&Block> {
        fn walk<'a>(blocks: &'a [Block], out: &mut Vec<&'a Block>) {
            for b in blocks {
                out.push(b);
                if let Block::If {
                    then,
                    otherwise,
                    general,
                    ..
                } = b
                {
                    walk(then, out);
                    walk(otherwise, out);
                    walk(general.as_deref().unwrap_or(&[]), out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.essentials, &mut out);
        walk(&self.more, &mut out);
        out
    }

    /// The texts of every heading, paragraph and item, conditional ones included.
    pub fn all_texts(&self) -> Vec<&Text> {
        self.all_blocks()
            .into_iter()
            .filter_map(|b| match b {
                Block::Heading(t) | Block::Paragraph(t) | Block::Item(t) => Some(t),
                Block::If { .. } => None,
            })
            .collect()
    }
}

/// Why a lesson file does not parse: the line (from 1; 0 for the whole file) and what is wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

fn fail<T>(line: usize, message: impl Into<String>) -> Result<T, ParseError> {
    Err(ParseError {
        line,
        message: message.into(),
    })
}

/// Characters a text line never holds: Markdown or HTML markup outside the format.
const MARKUP: [char; 10] = ['`', '*', '<', '>', '|', '\\', '#', '[', ']', '_'];

/// Parses one lesson file.
pub fn parse(file: &str) -> Result<Lesson, ParseError> {
    if file.len() > MAX_FILE {
        return fail(0, format!("larger than {MAX_FILE} bytes"));
    }
    if !file.is_ascii() {
        return fail(0, "not ASCII");
    }
    let mut lines = file
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .enumerate()
        .map(|(n, l)| (n.saturating_add(1), l));
    for (n, line) in lines.clone() {
        if line.len() > MAX_LINE {
            return fail(n, format!("longer than {MAX_LINE} bytes"));
        }
        if line.bytes().any(|b| b.is_ascii_control()) {
            return fail(n, "a control character or a tab");
        }
    }
    match lines.next() {
        Some((_, "+++")) => {}
        _ => return fail(1, "the file starts with a +++ line"),
    }
    let mut header: Vec<(usize, &str, &str)> = Vec::new();
    let mut closed = false;
    for (n, line) in lines.by_ref() {
        if line == "+++" {
            closed = true;
            break;
        }
        let Some((key, value)) = line.split_once('=') else {
            return fail(n, "a header line is key = value");
        };
        let (key, value) = (key.trim(), value.trim());
        if header.iter().any(|(_, k, _)| *k == key) {
            return fail(n, format!("\"{key}\" is given twice"));
        }
        header.push((n, key, value));
    }
    if !closed {
        return fail(0, "the header has no closing +++ line");
    }
    let mut lesson = header_fields(&header)?;
    let mut body = Body::default();
    for (n, line) in lines {
        body.line(n, line)?;
    }
    body.finish()?;
    lesson.essentials = body.essentials;
    lesson.more = body.more;
    Ok(lesson)
}

fn header_fields(header: &[(usize, &str, &str)]) -> Result<Lesson, ParseError> {
    for (n, key, _) in header {
        if ![
            "id", "title", "module", "applies", "links", "support", "sources",
        ]
        .contains(key)
        {
            return fail(*n, format!("unknown header key \"{key}\""));
        }
    }
    let get = |key: &str| header.iter().find(|(_, k, _)| *k == key);
    let need = |key: &str| {
        get(key).ok_or_else(|| ParseError {
            line: 0,
            message: format!("the header has no \"{key}\""),
        })
    };
    let (n, _, id) = need("id")?;
    let Some((module, number)) = id.split_once('.') else {
        return fail(*n, "an id is <module>.<n>");
    };
    let (Ok(module), Ok(number)) = (module.parse::<u8>(), number.parse::<u16>()) else {
        return fail(*n, "an id is <module>.<n>");
    };
    if module > MAX_MODULE || number == 0 || *id != format!("{module}.{number}") {
        return fail(*n, "an id is <module 0-9>.<n from 1>");
    }
    let (n, _, m) = need("module")?;
    if m.parse::<u8>().ok() != Some(module) {
        return fail(*n, "the module is the id's");
    }
    let (n, _, title) = need("title")?;
    if title.is_empty()
        || title.chars().count() > MAX_TITLE
        || title.ends_with('.')
        || title.contains(['{', '}'])
        || title.contains(MARKUP)
    {
        return fail(
            *n,
            format!("a title is 1 to {MAX_TITLE} plain characters, no final period"),
        );
    }
    let (n, _, applies) = need("applies")?;
    let applies = Cond::parse(applies).map_err(|e| ParseError {
        line: *n,
        message: format!("applies: {e}"),
    })?;
    let list = |key: &str| -> Result<Vec<String>, ParseError> {
        let Some((n, _, value)) = get(key) else {
            return Ok(Vec::new());
        };
        let items: Vec<String> = value
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if items.len() > MAX_LIST {
            return fail(*n, format!("more than {MAX_LIST} entries"));
        }
        Ok(items)
    };
    let (n, _, _) = need("links")?;
    let links = list("links")?;
    for l in &links {
        let valid = l.len() <= 24
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')
            && l.bytes().next().is_some_and(|b| b.is_ascii_uppercase());
        if !valid {
            return fail(*n, format!("\"{l}\" is not an Advice rule id"));
        }
    }
    let support = list("support")?;
    if let Some(bad) = support.iter().find(|s| !SUPPORT_KEYS.contains(&s.as_str())) {
        let n = get("support").map_or(0, |(n, _, _)| *n);
        return fail(n, format!("\"{bad}\" is not a Hardware support row"));
    }
    let (n, _, _) = need("sources")?;
    let mut sources = Vec::new();
    for word in list("sources")? {
        match Basis::parse(&word) {
            Some(b) if !sources.contains(&b) => sources.push(b),
            Some(_) => {}
            None => return fail(*n, format!("\"{word}\" is not measured, table or general")),
        }
    }
    if sources.is_empty() {
        return fail(*n, "a lesson names its sources");
    }
    sources.sort();
    Ok(Lesson {
        id: (*id).to_owned(),
        module,
        number,
        title: (*title).to_owned(),
        applies,
        links,
        support,
        sources,
        essentials: Vec::new(),
        more: Vec::new(),
    })
}

/// What the text being read belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Open {
    Paragraph,
    Item,
}

/// The branch of a conditional block being read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Branch {
    Then,
    Else,
    General,
}

/// The body being read.
#[derive(Default)]
struct Body {
    essentials: Vec<Block>,
    more: Vec<Block>,
    in_more: bool,
    /// The open conditional block: its condition, its line, and the branch being read.
    cond: Option<(Cond, usize, Branch)>,
    then: Vec<Block>,
    otherwise: Vec<Block>,
    general: Option<Vec<Block>>,
    /// The paragraph or item being read and its lines.
    text: Vec<String>,
    open: Option<(Open, usize)>,
    blocks: usize,
}

impl Body {
    fn target(&mut self) -> &mut Vec<Block> {
        match (&self.cond, self.in_more) {
            (Some((_, _, Branch::Then)), _) => &mut self.then,
            (Some((_, _, Branch::Else)), _) => &mut self.otherwise,
            (Some((_, _, Branch::General)), _) => self.general.get_or_insert_with(Vec::new),
            (None, false) => &mut self.essentials,
            (None, true) => &mut self.more,
        }
    }

    fn push(&mut self, line: usize, block: Block) -> Result<(), ParseError> {
        self.blocks = self.blocks.saturating_add(1);
        if self.blocks > MAX_BLOCKS {
            return fail(line, format!("more than {MAX_BLOCKS} blocks"));
        }
        self.target().push(block);
        Ok(())
    }

    /// Ends the paragraph or item being read.
    fn flush(&mut self) -> Result<(), ParseError> {
        let Some((kind, line)) = self.open.take() else {
            return Ok(());
        };
        let joined = std::mem::take(&mut self.text).join(" ");
        let text = text_line(line, &joined)?;
        let block = match kind {
            Open::Item => Block::Item(text),
            Open::Paragraph => Block::Paragraph(text),
        };
        self.push(line, block)
    }

    fn line(&mut self, n: usize, line: &str) -> Result<(), ParseError> {
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            return self.flush();
        }
        if let Some(rest) = trimmed.strip_prefix("[if ") {
            self.flush()?;
            let Some(cond) = rest.strip_suffix(']') else {
                return fail(n, "[if ...] ends with ]");
            };
            if self.cond.is_some() {
                return fail(n, "conditional blocks are not nested");
            }
            let cond = Cond::parse(cond).map_err(|e| ParseError {
                line: n,
                message: format!("if: {e}"),
            })?;
            self.cond = Some((cond, n, Branch::Then));
            return Ok(());
        }
        if trimmed == "[else]" {
            self.flush()?;
            return match &mut self.cond {
                Some((_, _, branch @ Branch::Then)) => {
                    *branch = Branch::Else;
                    Ok(())
                }
                Some((_, _, Branch::Else)) => fail(n, "a second [else]"),
                Some(_) => fail(n, "[else] after [general]"),
                None => fail(n, "[else] outside a conditional block"),
            };
        }
        if trimmed == "[general]" {
            self.flush()?;
            return match &mut self.cond {
                Some((_, _, branch @ (Branch::Then | Branch::Else))) => {
                    *branch = Branch::General;
                    self.general = Some(Vec::new());
                    Ok(())
                }
                Some(_) => fail(n, "a second [general]"),
                None => fail(n, "[general] outside a conditional block"),
            };
        }
        if trimmed == "[end]" {
            self.flush()?;
            let Some((cond, at, _)) = self.cond.take() else {
                return fail(n, "[end] outside a conditional block");
            };
            let then = std::mem::take(&mut self.then);
            let otherwise = std::mem::take(&mut self.otherwise);
            let general = self.general.take();
            return self.push(
                at,
                Block::If {
                    cond,
                    then,
                    otherwise,
                    general,
                },
            );
        }
        if trimmed == "---more---" {
            self.flush()?;
            if self.cond.is_some() {
                return fail(n, "---more--- inside a conditional block");
            }
            if self.in_more {
                return fail(n, "a second ---more---");
            }
            self.in_more = true;
            return Ok(());
        }
        if let Some(rest) = trimmed.strip_prefix("## ") {
            self.flush()?;
            let text = text_line(n, rest.trim())?;
            return self.push(n, Block::Heading(text));
        }
        if let Some(rest) = trimmed.strip_prefix("- ") {
            self.flush()?;
            self.open = Some((Open::Item, n));
            self.text.push(rest.trim().to_owned());
            return Ok(());
        }
        let first = trimmed.trim_start();
        if first.starts_with('-') || first.starts_with('+') || first.starts_with('=') {
            return fail(
                n,
                "a line outside the format (only - items, ## headings and text)",
            );
        }
        let ordered = first
            .split_once(". ")
            .is_some_and(|(head, _)| !head.is_empty() && head.bytes().all(|b| b.is_ascii_digit()));
        if ordered {
            return fail(n, "numbered lists are not part of the format");
        }
        if self.open.is_none() {
            self.open = Some((Open::Paragraph, n));
        }
        self.text.push(first.to_owned());
        Ok(())
    }

    fn finish(&mut self) -> Result<(), ParseError> {
        self.flush()?;
        match &self.cond {
            Some((_, at, _)) => fail(*at, "a conditional block without its [end]"),
            None => Ok(()),
        }
    }
}

/// One text (a heading, a paragraph or an item) with its slots.
fn text_line(line: usize, text: &str) -> Result<Text, ParseError> {
    if text.is_empty() {
        return fail(line, "an empty heading or item");
    }
    let mut pieces = Vec::new();
    let mut rest = text;
    let mut slots = 0usize;
    while let Some(open) = rest.find('{') {
        let (before, after) = (
            rest.get(..open).unwrap_or(""),
            rest.get(open..).unwrap_or(""),
        );
        let Some(close) = after.find('}') else {
            return fail(line, "a { without its }");
        };
        let inner = after.get(1..close).unwrap_or("");
        words(line, before, &mut pieces)?;
        pieces.push(Piece::Slot(slot(line, inner)?));
        slots = slots.saturating_add(1);
        if slots > MAX_SLOTS {
            return fail(line, format!("more than {MAX_SLOTS} slots"));
        }
        rest = after.get(close.saturating_add(1)..).unwrap_or("");
    }
    words(line, rest, &mut pieces)?;
    Ok(Text(pieces))
}

fn words(line: usize, text: &str, pieces: &mut Vec<Piece>) -> Result<(), ParseError> {
    if let Some(c) = text.chars().find(|c| MARKUP.contains(c) || *c == '}') {
        return fail(line, format!("\"{c}\" is markup outside the format"));
    }
    if !text.is_empty() {
        pieces.push(Piece::Words(text.to_owned()));
    }
    Ok(())
}

fn slot(line: usize, inner: &str) -> Result<Slot, ParseError> {
    if let Some(key) = inner.strip_prefix("fact:") {
        if !valid_key(key, false) {
            return fail(line, format!("\"{key}\" is not a fact key"));
        }
        return Ok(Slot::Fact(key.to_owned()));
    }
    if let Some(pattern) = inner.strip_prefix("count:") {
        if !valid_key(pattern, true) {
            return fail(line, format!("\"{pattern}\" is not a fact pattern"));
        }
        return Ok(Slot::Count(pattern.to_owned()));
    }
    let valid = !inner.is_empty()
        && inner.len() <= MAX_SLOT_NAME
        && inner.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && inner
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if !valid {
        return fail(line, format!("\"{{{inner}}}\" is not a slot"));
    }
    Ok(Slot::Named(inner.to_owned()))
}

#[cfg(test)]
#[path = "text_tests.rs"]
mod tests;
