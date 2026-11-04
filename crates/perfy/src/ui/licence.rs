//! The licence in the window (DEC-155; the Appropriate Legal Notices that sections 0 and 5(d) of the GNU General
//! Public License ask of an interactive program): the copyright notice and the licence notice of Settings, About,
//! and the full text of the GNU General Public License, version 3, compiled into the window from the `LICENSE` file
//! of the repository root (no network).
//!
//! The text is shown as its paragraphs (the blocks between blank lines), each block's lines joined by one space, so
//! that it wraps at any window width; the words and their order are the file's. A block whose first line starts with
//! [`HEADING_INDENT`] spaces or more is a heading (the file centres its titles); a block whose every line starts with
//! [`ITEM_INDENT`] spaces or more is an indented item (the lettered conditions and the sample notices). Any text
//! parses (AGENTS.md section 15).

use std::sync::LazyLock;

/// The licence as compiled: the `LICENSE` file of the repository root, verbatim.
pub const TEXT: &str = include_str!("../../../../LICENSE");

/// The copyright notice of About.
pub const COPYRIGHT: &str = "Copyright (C) 2026 the Perfy authors";

/// The licence notice of About: that Perfy may be redistributed under the licence, that it comes with no warranty,
/// and where the full text is.
pub const NOTICE: &str = "Perfy is free software: you can redistribute it and/or modify it under the terms of the \
     GNU General Public License, version 3 or (at your option) any later version. It comes with absolutely no \
     warranty, to the extent permitted by applicable law. The Licence button below shows the full text.";

/// Leading spaces from which the first line of a block makes it a heading.
pub const HEADING_INDENT: usize = 8;

/// Leading spaces that every line of a block has when it is an indented item.
pub const ITEM_INDENT: usize = 4;

/// What a paragraph of the licence is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A centred title ("Preamble", "TERMS AND CONDITIONS").
    Heading,
    /// An indented block: a lettered condition or a sample notice.
    Item,
    /// Running text.
    Plain,
}

/// One paragraph of the licence: its kind and its lines, trimmed and joined by one space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paragraph {
    pub kind: Kind,
    pub text: String,
}

/// The leading white space of `line`, in characters.
fn indent(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).count()
}

/// The paragraph of the non-blank `lines` of one block; `None` for an empty block.
fn paragraph(lines: &[&str]) -> Option<Paragraph> {
    let first = lines.first()?;
    let kind = if indent(first) >= HEADING_INDENT {
        Kind::Heading
    } else if lines.iter().all(|l| indent(l) >= ITEM_INDENT) {
        Kind::Item
    } else {
        Kind::Plain
    };
    let text = lines
        .iter()
        .map(|l| l.trim())
        .collect::<Vec<&str>>()
        .join(" ");
    Some(Paragraph { kind, text })
}

/// The paragraphs of `text`, in order. Never fails: an empty text has none.
pub fn paragraphs(text: &str) -> Vec<Paragraph> {
    let mut out = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    for line in text.lines().chain(std::iter::once("")) {
        if line.trim().is_empty() {
            out.extend(paragraph(&block));
            block.clear();
        } else {
            block.push(line);
        }
    }
    out
}

/// The paragraphs of the compiled licence, parsed once.
pub fn compiled() -> &'static [Paragraph] {
    static PARAGRAPHS: LazyLock<Vec<Paragraph>> = LazyLock::new(|| paragraphs(TEXT));
    &PARAGRAPHS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<&str> {
        text.split_whitespace().collect()
    }

    /// The compiled text is the canonical `gpl-3.0.txt` of the Free Software Foundation, byte for byte (its
    /// SHA-256 as published by gnu.org on 2026-10-31).
    #[test]
    fn the_compiled_licence_is_the_gnu_gpl_version_3_verbatim() {
        assert_eq!(
            perfy_win::sha256::hex(&perfy_win::sha256::sha256(TEXT.as_bytes()))
                .to_ascii_lowercase(),
            "3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986"
        );
        assert!(TEXT.trim_start().starts_with("GNU GENERAL PUBLIC LICENSE"));
    }

    /// Every word of the file is shown, in its order, and nothing else.
    #[test]
    fn the_paragraphs_keep_every_word_in_order() {
        let shown: Vec<String> = compiled().iter().map(|p| p.text.clone()).collect();
        assert_eq!(words(&shown.join(" ")), words(TEXT));
        assert!(compiled().iter().all(|p| !p.text.is_empty()));
    }

    /// The centred titles are headings, the lettered conditions items, and the running text plain.
    #[test]
    fn the_titles_are_headings_and_the_lettered_conditions_items() {
        let p = compiled();
        assert_eq!(
            p.first().map(|p| (p.kind, p.text.as_str())),
            Some((
                Kind::Heading,
                "GNU GENERAL PUBLIC LICENSE Version 3, 29 June 2007"
            ))
        );
        let headings: Vec<&str> = p
            .iter()
            .filter(|p| p.kind == Kind::Heading)
            .map(|p| p.text.as_str())
            .collect();
        assert_eq!(
            headings,
            [
                "GNU GENERAL PUBLIC LICENSE Version 3, 29 June 2007",
                "Preamble",
                "TERMS AND CONDITIONS",
                "END OF TERMS AND CONDITIONS",
                "How to Apply These Terms to Your New Programs"
            ]
        );
        let item = p
            .iter()
            .find(|p| {
                p.text
                    .starts_with("d) If the work has interactive user interfaces")
            })
            .map(|p| p.kind);
        assert_eq!(item, Some(Kind::Item));
        let plain = p
            .iter()
            .find(|p| p.text.starts_with("0. Definitions."))
            .map(|p| p.kind);
        assert_eq!(plain, Some(Kind::Plain));
    }

    #[test]
    fn any_text_parses_without_failing() {
        assert!(paragraphs("").is_empty());
        assert!(paragraphs("\n\n \n\t\n").is_empty());
        let crlf = paragraphs("  One\r\ntwo\r\n\r\n          Title\r\n");
        assert_eq!(
            crlf,
            [
                Paragraph {
                    kind: Kind::Plain,
                    text: "One two".to_owned()
                },
                Paragraph {
                    kind: Kind::Heading,
                    text: "Title".to_owned()
                }
            ]
        );
        let junk = paragraphs("\u{0}\u{1}x\n\u{a0}\u{a0}\u{a0}\u{a0}y\n\n\u{feff}");
        assert_eq!(junk.len(), 2);
    }
}
