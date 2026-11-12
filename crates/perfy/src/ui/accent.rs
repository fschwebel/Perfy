//! The accent from Windows (DEC-175, #142, docs/design/ui.md section 4.1): the accent colour set in Windows
//! Settings, Personalization, Colors, made into the look's accent tokens for each theme. Windows stores it in
//! `HKCU\Software\Microsoft\Windows\DWM\AccentColor` (a DWORD, 0xAABBGGRR), read through `perfy_win::reg` by
//! `ui::local`; this module only derives colours, so it is pure and tested on any colour.
//!
//! Like Windows' own lighter and darker shades, the accent is lightened for the dark theme and darkened for the
//! light theme until it keeps 4.5:1 on the page, the card and the hover tint; the tinted fill and the text on it are
//! derived from it with the same floor. A colour that cannot reach the floor (none can fail: white and black always
//! do) would leave the look's own accent.

use crate::ui::contrast;
use crate::ui::look::{Look, Surfaces};
use eframe::egui::Color32;

/// Where the accent comes from (ui.toml `accent`, Settings "Accent colour").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Source {
    /// The Windows accent colour, else the look's own.
    #[default]
    Windows,
    /// The look's own accent.
    Perfy,
}

impl Source {
    pub const ALL: [Source; 2] = [Source::Windows, Source::Perfy];

    /// The value in ui.toml.
    pub fn key(self) -> &'static str {
        match self {
            Source::Windows => "windows",
            Source::Perfy => "perfy",
        }
    }

    pub fn from_key(key: &str) -> Option<Source> {
        Source::ALL.into_iter().find(|s| s.key() == key)
    }

    /// The option's label in Settings.
    pub fn label(self) -> &'static str {
        match self {
            Source::Windows => "Windows",
            Source::Perfy => "Perfy",
        }
    }
}

/// The colour of a DWM `AccentColor` value (0xAABBGGRR); the alpha byte is ignored.
pub fn from_dwm(value: u32) -> Color32 {
    let [r, g, b, _] = value.to_le_bytes();
    Color32::from_rgb(r, g, b)
}

/// The least contrast of the accent tokens with what they are drawn on.
pub const FLOOR: f64 = crate::ui::MIN_CONTRAST;

/// `a` moved towards `b` by `t` (0 to 1), per channel.
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |x: u8, y: u8| {
        let v = f32::from(x) + (f32::from(y) - f32::from(x)) * t;
        v.round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(ch(a.r(), b.r()), ch(a.g(), b.g()), ch(a.b(), b.b()))
}

/// The least contrast of `fg` with each of `backgrounds`.
fn least(fg: Color32, backgrounds: &[Color32]) -> f64 {
    backgrounds
        .iter()
        .map(|bg| contrast(fg, *bg))
        .fold(f64::INFINITY, f64::min)
}

/// `colour` moved towards `towards` in small steps until it has [`FLOOR`] on every background; `towards` itself
/// (white or black) when no step does.
fn until_readable(colour: Color32, towards: Color32, backgrounds: &[Color32]) -> Color32 {
    (0..=50)
        .map(|i| mix(colour, towards, i as f32 / 50.0))
        .find(|c| least(*c, backgrounds) >= FLOOR)
        .unwrap_or(towards)
}

/// The accent tokens of one theme for the Windows accent `base`: the accent (lightened on a dark theme, darkened on a
/// light one until it keeps [`FLOOR`] on the page, the card and the hover tint), its tinted fill (the accent over the
/// card at a fifth on dark, a sixth on light) and the text on that fill (the accent moved towards the theme's text
/// until it keeps [`FLOOR`]).
pub fn surfaces_with(s: &Surfaces, base: Color32, dark: bool) -> Surfaces {
    let backgrounds = [s.page, s.card, s.hover];
    let (lighter, darker) = (Color32::WHITE, Color32::BLACK);
    let accent = until_readable(base, if dark { lighter } else { darker }, &backgrounds);
    let accent_fill = mix(s.card, accent, if dark { 0.20 } else { 0.16 });
    let on_accent_fill =
        until_readable(accent, if dark { lighter } else { darker }, &[accent_fill]);
    Surfaces {
        accent,
        accent_fill,
        on_accent_fill,
        ..*s
    }
}

/// `look` with the accent of `windows` when the source is Windows and Windows gives one; `look` itself otherwise.
pub fn applied(look: Look, source: Source, windows: Option<Color32>) -> Look {
    match (source, windows) {
        (Source::Windows, Some(base)) => Look {
            dark: surfaces_with(&look.dark, base, true),
            light: surfaces_with(&look.light, base, false),
            ..look
        },
        _ => look,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::look::SLATE;

    /// Saturated, pale, dark, grey and status-like accents, as Windows' colour picker allows.
    const ACCENTS: [u32; 10] = [
        0xFFD47800, // the default blue, #0078D4
        0xFF00FFFF, // yellow
        0xFF00FF00, // green
        0xFF0000FF, // red
        0xFFFFFFFF, // white
        0xFF000000, // black
        0xFF808080, // grey
        0xFF4B0082, // purple-ish
        0xFF2B1D0E, // a very dark navy
        0xFFF5EFFF, // a very pale pink
    ];

    #[test]
    fn the_dwm_value_is_read_as_red_green_blue() {
        assert_eq!(from_dwm(0xFFD47800), Color32::from_rgb(0x00, 0x78, 0xD4));
        assert_eq!(from_dwm(0x00112233), Color32::from_rgb(0x33, 0x22, 0x11));
    }

    #[test]
    fn every_accent_keeps_the_floor_in_both_themes() {
        for value in ACCENTS {
            let look = applied(SLATE, Source::Windows, Some(from_dwm(value)));
            for (theme, s) in [("dark", look.dark), ("light", look.light)] {
                for (on, bg) in [("page", s.page), ("card", s.card), ("hover", s.hover)] {
                    let c = contrast(s.accent, bg);
                    assert!(c >= FLOOR, "{value:08X} {theme}: accent on {on} {c:.2}");
                }
                let c = contrast(s.on_accent_fill, s.accent_fill);
                assert!(c >= FLOOR, "{value:08X} {theme}: text on the fill {c:.2}");
            }
        }
    }

    #[test]
    fn random_accents_keep_the_floor() {
        perfy_testkit::check("accent-floor", 4000, |rng, _| {
            let value = (rng.next_u64() & 0xFFFF_FFFF) as u32;
            let look = applied(SLATE, Source::Windows, Some(from_dwm(value)));
            for s in [look.dark, look.light] {
                if least(s.accent, &[s.page, s.card, s.hover]) < FLOOR {
                    return Err(format!("{value:08X}: accent {:?}", s.accent));
                }
                if contrast(s.on_accent_fill, s.accent_fill) < FLOOR {
                    return Err(format!(
                        "{value:08X}: text on the fill {:?}",
                        s.on_accent_fill
                    ));
                }
            }
            Ok(())
        });
    }

    #[test]
    fn the_default_blue_keeps_its_hue_and_only_the_accent_changes() {
        let look = applied(SLATE, Source::Windows, Some(from_dwm(0xFFD47800)));
        assert!(look.dark.accent.b() > look.dark.accent.r(), "still blue");
        assert!(look.light.accent.b() > look.light.accent.r(), "still blue");
        for (a, b) in [(look.dark, SLATE.dark), (look.light, SLATE.light)] {
            assert_eq!(
                (a.page, a.card, a.text, a.weak),
                (b.page, b.card, b.text, b.weak)
            );
            assert_ne!(a.accent, b.accent);
        }
    }

    #[test]
    fn perfy_or_no_windows_accent_keeps_the_looks_own() {
        let blue = Some(from_dwm(0xFFD47800));
        assert_eq!(applied(SLATE, Source::Perfy, blue), SLATE);
        assert_eq!(applied(SLATE, Source::Windows, None), SLATE);
    }

    #[test]
    fn the_source_round_trips_through_its_key() {
        for s in Source::ALL {
            assert_eq!(Source::from_key(s.key()), Some(s));
        }
        assert_eq!(Source::from_key("purple"), None);
        assert_eq!(Source::default(), Source::Windows);
    }
}
