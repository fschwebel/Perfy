//! The window's fonts (DEC-174, PG-09). `perfy.exe` embeds Inter (text, three weights) and Lucide (icons), cut down
//! to what the window uses (assets/fonts/README.md); [`embedded`] puts Inter first in each text family, the icons
//! after it and egui's bundled fonts last, for what Inter lacks.
//!
//! Chinese, Japanese and Korean (ui.md section 3.12 fonts note): Inter and egui's bundled fonts cover Latin, Greek and
//! Cyrillic only, so adapter, device and process names in those scripts (Windows names network adapters in the
//! display language) drew as empty boxes. On a CJK display language (`perfy_win::locale::ui_language`), one Windows
//! font is read by its full path under the Windows folder (`GetSystemWindowsDirectoryW`, not the environment), at
//! most [`MAX_FONT_BYTES`], checked to parse, and appended last to every family, so every other character keeps its
//! embedded glyph. Any other language, or a font that is absent, too large or does not parse, leaves the embedded
//! fonts alone (AGENTS.md section 15: a broken font file never stops the window).

use eframe::egui::{FontData, FontDefinitions, FontFamily};
use perfy_win::locale::Cjk;
use std::io::Read;
use std::sync::Arc;

/// Largest font file read, in bytes (the largest candidate measured here, `mingliub.ttc`, is 35.4 MiB).
pub const MAX_FONT_BYTES: usize = 64 << 20;

/// The name of the appended font in the font definitions.
pub const FALLBACK: &str = "perfy-cjk-fallback";

/// The text font, three weights: cut down to Latin, Greek, Cyrillic, punctuation and symbols, with tabular digits.
pub const INTER_REGULAR: &[u8] =
    include_bytes!("../../../../assets/fonts/Inter-Regular.subset.ttf");
pub const INTER_MEDIUM: &[u8] = include_bytes!("../../../../assets/fonts/Inter-Medium.subset.ttf");
pub const INTER_SEMIBOLD: &[u8] =
    include_bytes!("../../../../assets/fonts/Inter-SemiBold.subset.ttf");
/// The icon font: the Lucide icons of `assets/fonts/icons.txt`, at their private-use code points.
pub const LUCIDE: &[u8] = include_bytes!("../../../../assets/fonts/lucide.subset.ttf");

/// The licence texts of the embedded fonts, shown in Settings, About.
pub const INTER_LICENCE: &str = include_str!("../../../../assets/fonts/Inter-LICENSE.txt");
pub const LUCIDE_LICENCE: &str = include_str!("../../../../assets/fonts/Lucide-LICENSE.txt");

/// The names of the embedded fonts in the font definitions.
pub const REGULAR: &str = "perfy-inter-regular";
pub const MEDIUM: &str = "perfy-inter-medium";
pub const SEMIBOLD: &str = "perfy-inter-semibold";
pub const ICONS: &str = "perfy-lucide";

/// The family of medium text (navigation, chips).
pub fn medium() -> FontFamily {
    FontFamily::Name(MEDIUM.into())
}

/// The family of headings and titles.
pub fn semibold() -> FontFamily {
    FontFamily::Name(SEMIBOLD.into())
}

/// The text families: `Proportional` (Inter Regular) and the two named weights.
pub fn text_families() -> [FontFamily; 3] {
    [FontFamily::Proportional, medium(), semibold()]
}

/// Whether the fonts of `ctx` bind `family`. epaint panics on a family it does not bind, and fonts set during a frame
/// apply from the next one, so a named family is used only once this holds.
pub fn is_bound(ctx: &eframe::egui::Context, family: &FontFamily) -> bool {
    ctx.fonts(|f| f.definitions().families.contains_key(family))
}

/// `family` when the fonts of `ctx` bind it, else `Proportional`.
pub fn bound_or_proportional(ctx: &eframe::egui::Context, family: FontFamily) -> FontFamily {
    if is_bound(ctx, &family) {
        family
    } else {
        FontFamily::Proportional
    }
}

/// [`medium`] once bound in `ctx`, else `Proportional`.
pub fn medium_in(ctx: &eframe::egui::Context) -> FontFamily {
    bound_or_proportional(ctx, medium())
}

/// [`semibold`] once bound in `ctx`, else `Proportional`.
pub fn semibold_in(ctx: &eframe::egui::Context) -> FontFamily {
    bound_or_proportional(ctx, semibold())
}

/// Whether the [`embedded`] fonts are in effect in `ctx`: its named weights are bound.
pub fn embedded_in_effect(ctx: &eframe::egui::Context) -> bool {
    is_bound(ctx, &medium()) && is_bound(ctx, &semibold())
}

/// The window's fonts: Inter first in each text family (regular for `Proportional`, medium and semibold in their
/// named families), then the Lucide icons (private-use code points, which Inter does not have), then egui's
/// bundled fonts for what Inter lacks (emoji, symbols). `Monospace` keeps egui's font, after the icons.
pub fn embedded() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let bundled = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    for (name, bytes) in [
        (REGULAR, INTER_REGULAR),
        (MEDIUM, INTER_MEDIUM),
        (SEMIBOLD, INTER_SEMIBOLD),
        (ICONS, LUCIDE),
    ] {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    for (family, first) in text_families().into_iter().zip([REGULAR, MEDIUM, SEMIBOLD]) {
        let mut list = vec![first.to_owned(), ICONS.to_owned()];
        list.extend(bundled.iter().cloned());
        fonts.families.insert(family, list);
    }
    // First in Monospace: egui's monospace font (Hack) has Powerline glyphs at private-use code points that Lucide
    // also uses (U+E0B2, `download`). The cut-down Lucide file maps only its icons, so no other character changes.
    let mono = fonts.families.entry(FontFamily::Monospace).or_default();
    mono.insert(0, ICONS.to_owned());
    fonts
}

/// The font files tried for a writing system, in order, under `<Windows>\Fonts`: Microsoft YaHei and SimSun,
/// Microsoft JhengHei and MingLiU-ExtB, Yu Gothic Medium and MS Gothic, Malgun Gothic. Each was found on a
/// Windows 11 install with the default fonts; the second of each pair is the fallback when the first is absent
/// (Windows' optional font features can remove them).
pub fn candidates(cjk: Cjk) -> &'static [&'static str] {
    match cjk {
        Cjk::SimplifiedChinese => &["msyh.ttc", "simsun.ttc"],
        Cjk::TraditionalChinese => &["msjh.ttc", "mingliub.ttc"],
        Cjk::Japanese => &["YuGothM.ttc", "msgothic.ttc"],
        Cjk::Korean => &["malgun.ttf"],
    }
}

/// The [`embedded`] fonts with `bytes` appended last to every family.
fn with_fallback(bytes: Vec<u8>) -> FontDefinitions {
    let mut fonts = embedded();
    fonts
        .font_data
        .insert(FALLBACK.to_owned(), Arc::new(FontData::from_owned(bytes)));
    let [proportional, medium, semibold] = text_families();
    for family in [proportional, medium, semibold, FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push(FALLBACK.to_owned());
    }
    fonts
}

/// Whether egui can build its fonts from `fonts`: epaint panics on a font file it cannot parse, so the check runs
/// the same construction under `catch_unwind` before the window installs them. Since epaint 0.37 a family's files
/// are parsed when the family is first used, not by `Fonts::new`, so the check uses every family once.
fn parses(fonts: &FontDefinitions) -> bool {
    let fonts = fonts.clone();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let families: Vec<FontFamily> = fonts.families.keys().cloned().collect();
        let mut built = eframe::egui::epaint::text::Fonts::new(Default::default(), fonts);
        for family in families {
            built.has_glyph(&eframe::egui::FontId::new(14.0, family), 'A');
        }
    }))
    .is_ok()
}

/// The font definitions for the writing system `cjk`: the first candidate `read` returns, not empty, at most
/// [`MAX_FONT_BYTES`] and parsed by egui, appended to the [`embedded`] fonts. `None` (keep the embedded fonts) for
/// no CJK language, or when no candidate qualifies.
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

/// The window's font definitions for the user's display language: the [`embedded`] fonts, with a Windows CJK font
/// last on a Chinese, Japanese or Korean display language.
pub fn for_display_language() -> FontDefinitions {
    definitions(perfy_win::locale::ui_language().cjk(), read_system_font).unwrap_or_else(embedded)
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
        data.bytes().to_vec()
    }

    #[test]
    fn a_cjk_language_appends_the_first_readable_candidate_last() {
        let font = a_real_font();
        let read = |name: &str| (name == "simsun.ttc").then(|| font.clone());
        let fonts = definitions(Some(Cjk::SimplifiedChinese), read).expect("the second candidate");
        let [proportional, medium, semibold] = text_families();
        for family in [proportional, medium, semibold, FontFamily::Monospace] {
            let names = fonts.families.get(&family).expect("family");
            assert_eq!(names.last().map(String::as_str), Some(FALLBACK));
            let embedded = embedded();
            let before = embedded.families.get(&family).expect("family");
            assert_eq!(
                names.get(..before.len()),
                Some(before.as_slice()),
                "embedded fonts first in {family:?}"
            );
        }
        assert!(fonts.font_data.contains_key(FALLBACK));
    }

    #[test]
    fn the_embedded_fonts_parse() {
        assert!(parses(&embedded()));
    }

    #[test]
    fn inter_comes_first_in_each_text_family_and_the_icons_second() {
        let fonts = embedded();
        for (family, first) in text_families().into_iter().zip([REGULAR, MEDIUM, SEMIBOLD]) {
            let names = fonts.families.get(&family).expect("family");
            assert_eq!(
                names.get(..2),
                Some([first.to_owned(), ICONS.to_owned()].as_slice()),
                "{family:?}"
            );
            assert!(names.len() > 2, "egui's bundled fonts follow");
        }
    }

    /// Live numbers do not shift: the cut-down Inter has tabular digits by default (assets/fonts/README.md).
    #[test]
    fn digits_have_one_width_in_every_weight() {
        let mut f = eframe::egui::epaint::text::Fonts::new(Default::default(), embedded());
        let mut view = f.with_pixels_per_point(1.0);
        for family in text_families() {
            let font = FontId::new(14.0, family.clone());
            let widths: Vec<f32> = ('0'..='9').map(|c| view.glyph_width(&font, c)).collect();
            let first = widths.first().copied().expect("ten digits");
            assert!(
                widths.iter().all(|w| (w - first).abs() < 1e-3),
                "{family:?}: {widths:?}"
            );
        }
    }

    #[test]
    fn every_icon_has_a_glyph_in_every_family() {
        let mut f = eframe::egui::epaint::text::Fonts::new(Default::default(), embedded());
        let [proportional, medium, semibold] = text_families();
        for family in [proportional, medium, semibold, FontFamily::Monospace] {
            let font = FontId::new(16.0, family.clone());
            for (name, glyph) in crate::ui::icons::ALL {
                assert!(
                    f.has_glyphs(&font, &glyph.to_string()),
                    "{name} in {family:?}"
                );
            }
        }
    }

    #[test]
    fn the_icon_list_matches_the_committed_names() {
        let names: Vec<&str> = include_str!("../../../../assets/fonts/icons.txt")
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let consts: Vec<&str> = crate::ui::icons::ALL.iter().map(|(n, _)| *n).collect();
        assert_eq!(consts, names);
    }

    #[test]
    fn the_font_licences_are_compiled_in() {
        assert!(INTER_LICENCE.starts_with("Copyright (c) 2016 The Inter Project Authors"));
        assert!(INTER_LICENCE.contains("SIL OPEN FONT LICENSE Version 1.1"));
        assert!(LUCIDE_LICENCE.starts_with("ISC License"));
        assert!(LUCIDE_LICENCE.contains("Copyright (c) 2013-present Cole Bemis"));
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
