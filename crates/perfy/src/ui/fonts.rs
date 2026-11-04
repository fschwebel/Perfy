//! The window's font fallback for Chinese, Japanese and Korean text (PG-09, ui.md section 3.12 fonts note): egui's
//! bundled fonts cover Latin, Greek and Cyrillic only, so adapter, device and process names in those scripts (Windows
//! names network adapters in the display language) drew as empty boxes. On a CJK display language
//! (`perfy_win::locale::ui_language`), one Windows font is read by its full path under the Windows folder
//! (`GetSystemWindowsDirectoryW`, not the environment), at most [`MAX_FONT_BYTES`], checked to parse, and appended
//! last to the proportional and monospace families, so every other character keeps its bundled glyph. Any other
//! language, or a font that is absent, too large or does not parse, leaves the bundled fonts alone (AGENTS.md
//! section 15: a broken font file never stops the window).

use eframe::egui::{FontData, FontDefinitions, FontFamily};
use perfy_win::locale::Cjk;
use std::io::Read;
use std::sync::Arc;

/// Largest font file read, in bytes (the largest candidate measured here, `mingliub.ttc`, is 35.4 MiB).
pub const MAX_FONT_BYTES: usize = 64 << 20;

/// The name of the appended font in the font definitions.
pub const FALLBACK: &str = "perfy-cjk-fallback";

/// The font files tried for a writing system, in order, under `<Windows>\Fonts`: Microsoft YaHei and SimSun,
/// Microsoft JhengHei and MingLiU-ExtB, Yu Gothic Medium and MS Gothic, Malgun Gothic. Each was found on this
/// Windows 11 build (26300) on 2026-11-03; the second of each pair is the fallback when the first is absent
/// (Windows' optional font features can remove them).
pub fn candidates(cjk: Cjk) -> &'static [&'static str] {
    match cjk {
        Cjk::SimplifiedChinese => &["msyh.ttc", "simsun.ttc"],
        Cjk::TraditionalChinese => &["msjh.ttc", "mingliub.ttc"],
        Cjk::Japanese => &["YuGothM.ttc", "msgothic.ttc"],
        Cjk::Korean => &["malgun.ttf"],
    }
}

/// egui's default fonts with `bytes` appended last to the proportional and monospace families.
fn with_fallback(bytes: Vec<u8>) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    fonts
        .font_data
        .insert(FALLBACK.to_owned(), Arc::new(FontData::from_owned(bytes)));
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push(FALLBACK.to_owned());
    }
    fonts
}

/// Whether egui can build its fonts from `fonts`: epaint panics on a font file it cannot parse, so the check runs
/// the same construction under `catch_unwind` before the window installs them.
fn parses(fonts: &FontDefinitions) -> bool {
    let fonts = fonts.clone();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        drop(eframe::egui::epaint::text::Fonts::new(
            Default::default(),
            fonts,
        ));
    }))
    .is_ok()
}

/// The font definitions for the writing system `cjk`: the first candidate `read` returns, not empty, at most
/// [`MAX_FONT_BYTES`] and parsed by egui, appended to the defaults. `None` (keep the bundled fonts) for no CJK
/// language, or when no candidate qualifies.
pub fn definitions(
    cjk: Option<Cjk>,
    read: impl Fn(&str) -> Option<Vec<u8>>,
) -> Option<FontDefinitions> {
    candidates(cjk?).iter().find_map(|name| {
        let bytes = read(name).filter(|b| !b.is_empty() && b.len() <= MAX_FONT_BYTES)?;
        let fonts = with_fallback(bytes);
        parses(&fonts).then_some(fonts)
    })
}

/// The bytes of the font file `name` under `<Windows>\Fonts`, `None` when the folder cannot be named, or the file
/// is absent, unreadable or larger than [`MAX_FONT_BYTES`] (read at most one byte past the limit).
pub fn read_system_font(name: &str) -> Option<Vec<u8>> {
    let root = perfy_win::oscheck::system_root().ok()?;
    let path = std::path::Path::new(&root).join("Fonts").join(name);
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(u64::try_from(MAX_FONT_BYTES).ok()?.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= MAX_FONT_BYTES).then_some(bytes)
}

/// The window's font definitions for the user's display language, `None` to keep the bundled fonts.
pub fn for_display_language() -> Option<FontDefinitions> {
    definitions(perfy_win::locale::ui_language().cjk(), read_system_font)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::FontId;

    /// The bytes of one of egui's bundled fonts: a real font that parses, as a stand-in for a Windows font.
    fn a_real_font() -> Vec<u8> {
        let defaults = FontDefinitions::default();
        let data = defaults
            .font_data
            .values()
            .next()
            .expect("egui bundles fonts");
        data.font.to_vec()
    }

    #[test]
    fn a_cjk_language_appends_the_first_readable_candidate_last() {
        let font = a_real_font();
        let read = |name: &str| (name == "simsun.ttc").then(|| font.clone());
        let fonts = definitions(Some(Cjk::SimplifiedChinese), read).expect("the second candidate");
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            let names = fonts.families.get(&family).expect("family");
            assert_eq!(names.last().map(String::as_str), Some(FALLBACK));
            let defaults = FontDefinitions::default();
            let before = defaults.families.get(&family).expect("family");
            assert_eq!(
                names.get(..before.len()),
                Some(before.as_slice()),
                "defaults first"
            );
        }
        assert!(fonts.font_data.contains_key(FALLBACK));
    }

    #[test]
    fn missing_empty_oversized_or_broken_fonts_and_other_languages_give_none() {
        assert!(definitions(Some(Cjk::Korean), |_| None).is_none());
        assert!(definitions(Some(Cjk::Korean), |_| Some(Vec::new())).is_none());
        assert!(definitions(Some(Cjk::Korean), |_| Some(vec![0; MAX_FONT_BYTES + 1])).is_none());
        assert!(
            definitions(Some(Cjk::Japanese), |_| Some(b"not a font at all".to_vec())).is_none()
        );
        assert!(definitions(None, |_| Some(a_real_font())).is_none());
    }

    #[test]
    fn each_writing_system_has_candidates() {
        for cjk in [
            Cjk::SimplifiedChinese,
            Cjk::TraditionalChinese,
            Cjk::Japanese,
            Cjk::Korean,
        ] {
            assert!(!candidates(cjk).is_empty(), "{cjk:?}");
        }
    }

    /// On this PC the first candidate of each writing system exists, and with it a Chinese adapter name has
    /// glyphs, which the bundled fonts lack (os_: any Windows 11 PC with the default fonts).
    #[test]
    fn os_the_windows_fonts_draw_cjk_names() {
        let name = "\u{4ee5}\u{592a}\u{7f51}";
        let has = |fonts: FontDefinitions| {
            let mut f = eframe::egui::epaint::text::Fonts::new(Default::default(), fonts);
            f.has_glyphs(&FontId::proportional(14.0), name)
        };
        assert!(
            !has(FontDefinitions::default()),
            "the bundled fonts have no CJK glyphs"
        );
        let fonts = definitions(Some(Cjk::SimplifiedChinese), read_system_font).expect("msyh.ttc");
        assert!(has(fonts));
        for cjk in [Cjk::TraditionalChinese, Cjk::Japanese, Cjk::Korean] {
            assert!(
                definitions(Some(cjk), read_system_font).is_some(),
                "{cjk:?}"
            );
        }
    }
}
