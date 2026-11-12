//! The window's visual system (DEC-174, #140, docs/design/ui.md section 4.1): one set of design tokens (a text
//! scale, a spacing scale, corner radii, surfaces and an accent colour per theme) that the shell and the shared
//! components of `ui::kit` read, so that every page takes the same look from one place. The user picked look A,
//! "Slate", of the three proposals rendered on 2026-11-05.
//!
//! The tokens live in the egui context ([`install`], [`current`]), not in a global, so that tests never share state.
//!
//! The accent marks navigation, selection, links and the "On your PC" callouts; it never carries a status (the ok,
//! warning and error colours of `widgets` keep that role, BC-480) and never colours a chart series (`ui::palette`).

use eframe::egui::{self, Color32, CornerRadius, FontId, Margin, Stroke, TextStyle};

/// Text sizes, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scale {
    /// Secondary lines: sources, counts, chips.
    pub caption: f32,
    pub body: f32,
    /// Section and card headings.
    pub subheading: f32,
    /// egui's `Heading`.
    pub heading: f32,
    /// A page's title.
    pub title: f32,
    /// The running text of a lesson.
    pub reading: f32,
}

/// Spacing steps, in points: `xs` between a line and its caption, `s` between rows, `m` inside a card, `l` between
/// cards and sections, `xl` around a page's header.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Space {
    pub xs: f32,
    pub s: f32,
    pub m: f32,
    pub l: f32,
    pub xl: f32,
}

/// The surfaces and the accent of one theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Surfaces {
    /// The page behind the cards.
    pub page: Color32,
    /// The side bar and the top bar.
    pub chrome: Color32,
    pub card: Color32,
    /// The card border.
    pub card_stroke: Color32,
    /// A row or card under the pointer.
    pub hover: Color32,
    pub text: Color32,
    /// Secondary text, at least 4.5:1 on `page` and `card`.
    pub weak: Color32,
    /// The accent on `page` and `card`, at least 4.5:1 (it is also a text colour: links, the module of a lesson).
    pub accent: Color32,
    /// A fill tinted with the accent (selected navigation entry, callout background).
    pub accent_fill: Color32,
    /// Text on `accent_fill`, at least 4.5:1.
    pub on_accent_fill: Color32,
}

/// The design tokens of the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub scale: Scale,
    pub space: Space,
    /// Corner radius of cards and callouts.
    pub radius: u8,
    /// Corner radius of buttons, chips and navigation entries.
    pub radius_small: u8,
    pub dark: Surfaces,
    pub light: Surfaces,
    /// The width of the side bar, points.
    pub nav_width: f32,
    /// Below this window width the side bar is a rail of icons, [`Look::rail_width`] wide.
    pub rail_below: f32,
    /// The width of the rail of icons, points.
    pub rail_width: f32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// The window's look ("Slate"): slate surfaces, a cyan accent, comfortable spacing, cards with a hairline border.
pub const SLATE: Look = Look {
    scale: Scale {
        caption: 12.5,
        body: 14.0,
        subheading: 16.0,
        heading: 19.0,
        title: 26.0,
        reading: 15.0,
    },
    space: Space {
        xs: 4.0,
        s: 8.0,
        m: 14.0,
        l: 20.0,
        xl: 28.0,
    },
    radius: 10,
    radius_small: 6,
    dark: Surfaces {
        page: rgb(0x14171c),
        chrome: rgb(0x101317),
        card: rgb(0x1b1f26),
        card_stroke: rgb(0x2a303a),
        hover: rgb(0x232833),
        text: rgb(0xe4e7eb),
        weak: rgb(0x9aa3ae),
        accent: rgb(0x4cc9de),
        accent_fill: rgb(0x173a42),
        on_accent_fill: rgb(0xd8f6fb),
    },
    light: Surfaces {
        page: rgb(0xf3f5f7),
        chrome: rgb(0xe9ecf0),
        card: rgb(0xffffff),
        card_stroke: rgb(0xd9dde3),
        hover: rgb(0xeef1f4),
        text: rgb(0x1a1e24),
        weak: rgb(0x58616d),
        accent: rgb(0x0b7285),
        accent_fill: rgb(0xd5f0f4),
        on_accent_fill: rgb(0x0a4f5c),
    },
    nav_width: 196.0,
    rail_below: 1000.0,
    rail_width: 52.0,
};

impl Look {
    pub fn surfaces(&self, dark: bool) -> &Surfaces {
        if dark { &self.dark } else { &self.light }
    }
}

impl Default for Look {
    fn default() -> Look {
        SLATE
    }
}

/// The id under which the context keeps the look.
fn key() -> egui::Id {
    egui::Id::new("perfy-look")
}

/// The look installed in `ctx`; [`SLATE`] before [`install`].
pub fn current(ctx: &egui::Context) -> Look {
    ctx.data(|d| d.get_temp::<Look>(key())).unwrap_or(SLATE)
}

/// The named text styles.
pub const TITLE: &str = "title";
pub const SUBHEADING: &str = "subheading";
pub const CAPTION: &str = "caption";

/// The text styles of `look`: egui's body, button, monospace and heading styles at the look's sizes (headings in
/// the semibold family), and the named styles `title`, `subheading` and `caption`. They name the embedded font
/// families, so they are installed only once those are in effect (`App::ui`).
pub fn text_styles(look: &Look) -> std::collections::BTreeMap<TextStyle, FontId> {
    let s = &look.scale;
    let semibold = crate::ui::fonts::semibold();
    [
        (TextStyle::Body, FontId::proportional(s.body)),
        (TextStyle::Button, FontId::proportional(s.body)),
        (TextStyle::Monospace, FontId::monospace(s.body - 1.0)),
        (TextStyle::Heading, FontId::new(s.heading, semibold.clone())),
        (
            TextStyle::Name(TITLE.into()),
            FontId::new(s.title, semibold.clone()),
        ),
        (
            TextStyle::Name(SUBHEADING.into()),
            FontId::new(s.subheading, semibold),
        ),
        (
            TextStyle::Name(CAPTION.into()),
            FontId::proportional(s.caption),
        ),
    ]
    .into_iter()
    .collect()
}

/// egui's visuals of `theme` with the surfaces and the accent of `look`. The plot background
/// (`extreme_bg_color`) stays egui's, which the chart palette's contrast checks are made against (`ui::palette`).
pub fn visuals(look: &Look, theme: egui::Theme) -> egui::Visuals {
    let mut v = crate::ui::visuals(theme);
    let s = look.surfaces(theme == egui::Theme::Dark);
    v.panel_fill = s.page;
    v.window_fill = s.card;
    v.faint_bg_color = s.hover;
    v.weak_text_color = Some(s.weak);
    v.hyperlink_color = s.accent;
    v.selection.bg_fill = s.accent_fill;
    v.selection.stroke = Stroke::new(1.0, s.on_accent_fill);
    v.window_corner_radius = CornerRadius::same(look.radius);
    v.menu_corner_radius = CornerRadius::same(look.radius_small);
    v.window_stroke = Stroke::new(1.0, s.card_stroke);
    let small = CornerRadius::same(look.radius_small);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = small;
    }
    v.widgets.noninteractive.fg_stroke.color = s.text;
    v.widgets.noninteractive.bg_stroke.color = s.card_stroke;
    v.widgets.inactive.fg_stroke.color = s.text;
    v.widgets.hovered.bg_stroke.color = s.accent;
    v.widgets.active.bg_stroke.color = s.accent;
    v
}

/// Installs `look` in `ctx`: its tokens, text styles and spacing, and its visuals for both themes (the Auto mode
/// switches between them).
pub fn install(ctx: &egui::Context, look: Look) {
    ctx.data_mut(|d| d.insert_temp(key(), look));
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        ctx.set_visuals_of(theme, visuals(&look, theme));
        ctx.style_mut_of(theme, |style| {
            // Added to egui's styles, not in place of them: a style the look does not size keeps egui's.
            style.text_styles.extend(text_styles(&look));
            let sp = &look.space;
            // Rows stay close (4 points, egui uses 3); the room is between cards and sections (`l`, `xl`).
            style.spacing.item_spacing = egui::vec2(sp.s, sp.xs);
            style.spacing.button_padding = egui::vec2(sp.s * 1.25, sp.xs + 1.0);
            style.spacing.interact_size.y = (look.scale.body + 2.0 * (sp.xs + 1.0)).max(20.0);
            style.spacing.menu_margin = Margin::same(sp.s as i8);
            style.spacing.window_margin = Margin::same(sp.m as i8);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{MIN_CONTRAST, contrast};

    fn both() -> [(&'static str, Surfaces); 2] {
        [("dark", SLATE.dark), ("light", SLATE.light)]
    }

    #[test]
    fn text_weak_text_and_the_accent_meet_the_contrast_floor_on_pages_and_cards() {
        for (theme, s) in both() {
            for (what, fg) in [("text", s.text), ("weak", s.weak), ("accent", s.accent)] {
                for (on, bg) in [("page", s.page), ("card", s.card), ("hover", s.hover)] {
                    let c = contrast(fg, bg);
                    assert!(c >= MIN_CONTRAST, "{theme}: {what} on {on} is {c:.2}");
                }
            }
        }
    }

    #[test]
    fn text_on_the_accent_fill_meets_the_contrast_floor() {
        for (theme, s) in both() {
            let c = contrast(s.on_accent_fill, s.accent_fill);
            assert!(c >= MIN_CONTRAST, "{theme}: {c:.2}");
        }
    }

    #[test]
    fn the_chrome_carries_text_and_weak_text() {
        for (theme, s) in both() {
            for (what, fg) in [("text", s.text), ("weak", s.weak)] {
                let c = contrast(fg, s.chrome);
                assert!(c >= MIN_CONTRAST, "{theme}: {what} on chrome is {c:.2}");
            }
        }
    }

    #[test]
    fn the_look_is_installed_in_the_context_and_read_back() {
        let ctx = egui::Context::default();
        assert_eq!(current(&ctx), SLATE, "the default before install");
        let mut other = SLATE;
        other.radius = 3;
        install(&ctx, other);
        assert_eq!(current(&ctx).radius, 3);
    }
}
