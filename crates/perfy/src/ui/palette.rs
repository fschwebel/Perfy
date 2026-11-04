//! The colour system of charts (UIR-29, ui-review-2026-10-06.md §3.3): six categorical colours per theme, derived
//! from the Okabe-Ito set (blue, orange, bluish green, reddish purple, sky blue, vermillion) with their lightness and
//! chroma moved until the checks below hold, and the rules that use them:
//!
//! - Beyond six series in a chart the colours repeat with another dash (dotted, then dashed) instead of adding
//!   colours ([`dash`]).
//! - Roles (§3.1): a package and the busiest thread are neutral (the text colour), CCD n takes colour n + 1. In a
//!   chart of reads and writes each drive or adapter takes its own colour, its reads and receives solid and its
//!   writes and sends dashed ([`role`]; PA-09: a dotted second drive at one sample a second read as scattered dots).
//! - The series under the pointer is drawn at [`HOVER_WIDTH`] and the others at [`DIM`] of their opacity.
//! - Now's sparklines stay neutral (UIR-D4); the heat strip keeps its sequential map (`widgets::heat_strip`).
//!
//! The checks, computed by the tests of this module from the colours as written: every pair is at least
//! [`MIN_DELTA_E`] apart (CIE 1976 ΔE in L\*a\*b\*) in normal vision and under protanopia, deuteranopia and
//! tritanopia simulated with the matrices of Machado, Oliveira and Fernandes (2009) at severity 1; every colour has a
//! contrast of at least [`MIN_CONTRAST`] (WCAG 2) against the plot background of its theme (egui's
//! `extreme_bg_color`); and no colour takes the hue of the ok or error token (at least [`MIN_HUE_GAP`] degrees
//! apart in L\*a\*b\*).

use eframe::egui::{Color32, Visuals};

/// Colours per theme.
pub const COUNT: usize = 6;

/// The least CIE 1976 colour difference between two colours of one palette, in every simulated vision.
pub const MIN_DELTA_E: f64 = 20.0;

/// The least WCAG 2 contrast of a colour against its theme's plot background (graphical objects, WCAG 1.4.11).
pub const MIN_CONTRAST: f64 = 3.0;

/// The least hue angle between a colour and the ok or error token, in degrees.
pub const MIN_HUE_GAP: f64 = 12.0;

/// The width of the series under the pointer, in points.
pub const HOVER_WIDTH: f32 = 2.5;

/// The opacity of the other series while one is under the pointer.
pub const DIM: f32 = 0.4;

/// The dark theme's colours, on egui's grey-10 plot background: blue, orange, bluish green, reddish purple, sky
/// blue, vermillion. The orange is moved off the warning token's amber (DEC-134, Y-04: at least [`MIN_DELTA_E`]
/// away).
pub const DARK: [Color32; COUNT] = [
    Color32::from_rgb(0x1b, 0x68, 0xaa),
    Color32::from_rgb(0xfe, 0x9c, 0x18),
    Color32::from_rgb(0x0c, 0x9e, 0x70),
    Color32::from_rgb(0xc3, 0x77, 0xa6),
    Color32::from_rgb(0x66, 0xc2, 0xf7),
    Color32::from_rgb(0xd5, 0x5e, 0x00),
];

/// The light theme's colours, on egui's white plot background: the same hues, darker where white needs it; the sky
/// blue turns lavender to stay apart from the blue under tritanopia. The orange is lighter than the warning token's
/// amber (DEC-134, Y-04) and the vermillion a little darker, so that the two stay apart under tritanopia.
pub const LIGHT: [Color32; COUNT] = [
    Color32::from_rgb(0x13, 0x62, 0xa4),
    Color32::from_rgb(0xd2, 0x80, 0x00),
    Color32::from_rgb(0x08, 0x9e, 0x71),
    Color32::from_rgb(0x96, 0x65, 0x88),
    Color32::from_rgb(0x83, 0x91, 0xcb),
    Color32::from_rgb(0xc2, 0x50, 0x24),
];

/// The Timeline's workload colours on the dark theme (LC-17, user report 2026-10-15: the Workload lane drew every
/// workload in one grey), by workload code 1 to 8 (analytics.md section 4: VR, Game, Build, AI, virtual machine,
/// Media, Other, Render): muted violet, teal, olive, sand, slate, mauve, sage and plum (DEC-172), another family than the saturated resource
/// hues of the Limited by lane (CPU blue, GPU orange, memory green, disk purple, network vermillion), so that no
/// colour means a workload in one lane and a resource in the next. "No workload" is the lane's own background.
pub const WORKLOAD_DARK: [Color32; 8] = [
    Color32::from_rgb(0x87, 0x7d, 0xae),
    Color32::from_rgb(0x4b, 0x8e, 0x93),
    Color32::from_rgb(0x94, 0x8d, 0x57),
    Color32::from_rgb(0xc0, 0xa1, 0x7c),
    Color32::from_rgb(0x5d, 0x80, 0x99),
    Color32::from_rgb(0x9b, 0x6f, 0x86),
    Color32::from_rgb(0x94, 0xa6, 0x85),
    Color32::from_rgb(0x80, 0x48, 0x98),
];

/// The workload colours of the light theme: the same hues, darker for the white lane background; the mauve paler,
/// to stay apart from the disk's purple and its second shade.
pub const WORKLOAD_LIGHT: [Color32; 8] = [
    Color32::from_rgb(0x60, 0x58, 0x89),
    Color32::from_rgb(0x2f, 0x74, 0x79),
    Color32::from_rgb(0x72, 0x6c, 0x38),
    Color32::from_rgb(0x9d, 0x7e, 0x58),
    Color32::from_rgb(0x3e, 0x62, 0x79),
    Color32::from_rgb(0x98, 0x7c, 0x8a),
    Color32::from_rgb(0x6b, 0x7c, 0x5d),
    Color32::from_rgb(0x78, 0x30, 0x80),
];

/// The names of the workload colours, for the text equivalent of the legend, in the order of [`WORKLOAD_DARK`].
pub const WORKLOAD_COLOUR_NAMES: [&str; 8] = [
    "violet", "teal", "olive", "sand", "slate", "mauve", "sage", "plum",
];

/// The least CIE 1976 colour difference between two workload colours, and between a workload colour and any shade
/// of a resource family, in normal vision: the bands also carry their workload's name.
pub const MIN_WORKLOAD_DELTA_E: f64 = 15.0;

/// The least colour difference between two workload colours under a simulated colour-vision deficiency: muted
/// colours come closer there, and the name in the band tells them apart.
pub const MIN_WORKLOAD_CVD_DELTA_E: f64 = 5.0;

/// The least WCAG 2 contrast of the name written on a band (normal text, WCAG 1.4.3).
pub const MIN_TEXT_CONTRAST: f64 = 4.5;

/// The least hue angle between a workload colour and the error token, in degrees: wider than [`MIN_HUE_GAP`], so
/// that no routine second reads as an error (LUI-31: "Other" was drawn close to the error red).
pub const WORKLOAD_ERROR_GAP: f64 = 30.0;

/// The workload codes that have a colour (analytics.md section 4: VR, Game, Build, AI, virtual machine, Media, Other,
/// Render).
pub const COLOURED_WORKLOADS: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

/// The colour of a workload on the Timeline (LC-17), by its code ([`WORKLOAD_DARK`], [`WORKLOAD_LIGHT`]); `None` for
/// an unknown code, which the Timeline draws neutral. The one table of workload colours: no other page colours
/// workloads.
pub fn workload(code: u8, dark: bool) -> Option<Color32> {
    let table = if dark {
        &WORKLOAD_DARK
    } else {
        &WORKLOAD_LIGHT
    };
    table.get(usize::from(code.checked_sub(1)?)).copied()
}

/// The resource families of the Timeline's colours (DEC-130): one hue each, from the chart palette, and two shades of
/// it for the two resources of a family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Cpu,
    Gpu,
    Memory,
    Disk,
    Network,
}

/// The least CIE 1976 colour difference between the two shades of one family, in every simulated vision.
pub const MIN_SHADE_DELTA_E: f64 = 10.0;

/// The least colour difference between a shade and any colour of another family, in every simulated vision: the
/// lanes name their resource, so this only keeps two neighbouring fills from merging; the five hues themselves keep
/// [`MIN_DELTA_E`].
pub const MIN_FAMILY_DELTA_E: f64 = 5.0;

impl Family {
    pub const ALL: [Family; 5] = [
        Family::Cpu,
        Family::Gpu,
        Family::Memory,
        Family::Disk,
        Family::Network,
    ];

    /// The family's name in the legend: the resources that share its hue.
    pub fn name(self) -> &'static str {
        match self {
            Family::Cpu => "CPU",
            Family::Gpu => "GPU and VRAM",
            Family::Memory => "Memory and commit",
            Family::Disk => "Disk",
            Family::Network => "Network",
        }
    }

    /// The hue in words, for the text equivalent of the legend.
    pub fn colour_name(self) -> &'static str {
        match self {
            Family::Cpu => "blue",
            Family::Gpu => "orange",
            Family::Memory => "bluish green",
            Family::Disk => "reddish purple",
            Family::Network => "vermillion",
        }
    }

    /// The hue of the family, or its second shade (CPU single thread, VRAM, commit): the chart colour moved a part
    /// of the way toward white on the dark theme and toward black on the light one, so that it keeps its contrast
    /// with the background.
    pub fn colour(self, second: bool, dark: bool) -> Color32 {
        let p = colours(dark);
        let hue = match self {
            Family::Cpu => p[0],
            Family::Gpu => p[1],
            Family::Memory => p[2],
            Family::Disk => p[3],
            Family::Network => p[5],
        };
        if !second {
            return hue;
        }
        let (to, by) = if dark { (255.0, 0.45) } else { (0.0, 0.4) };
        let mix = |v: u8| (f32::from(v) + (to - f32::from(v)) * by).round() as u8;
        Color32::from_rgb(mix(hue.r()), mix(hue.g()), mix(hue.b()))
    }
}

/// The name of a workload's colour, for the text equivalent of the Timeline's legend; "grey" for an unknown code.
pub fn workload_colour_name(code: u8) -> &'static str {
    code.checked_sub(1)
        .and_then(|i| WORKLOAD_COLOUR_NAMES.get(usize::from(i)))
        .copied()
        .unwrap_or("grey")
}

/// The palette of a theme.
pub fn colours(dark: bool) -> &'static [Color32; COUNT] {
    if dark { &DARK } else { &LIGHT }
}

/// The `n`-th categorical colour of the theme of `visuals`, repeating after [`COUNT`].
pub fn categorical(n: usize, visuals: &Visuals) -> Color32 {
    colours(visuals.dark_mode)
        .get(n % COUNT)
        .copied()
        .unwrap_or(Color32::GRAY)
}

/// How a line is dashed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dash {
    Solid,
    Dotted,
    Dashed,
}

impl Dash {
    /// The egui_plot style of the dash.
    pub fn line_style(self) -> egui_plot::LineStyle {
        match self {
            Dash::Solid => egui_plot::LineStyle::Solid,
            Dash::Dotted => egui_plot::LineStyle::dotted_dense(),
            Dash::Dashed => egui_plot::LineStyle::dashed_loose(),
        }
    }
}

/// The dash of the `n`-th series of a chart: solid for the first [`COUNT`], then dotted, then dashed, so that a
/// colour repeats only with another dash.
pub fn dash(n: usize) -> Dash {
    [Dash::Solid, Dash::Dotted, Dash::Dashed]
        .get((n / COUNT) % 3)
        .copied()
        .unwrap_or(Dash::Solid)
}

/// The role of a read or write metric: 0 for reads and receives (a solid line), 1 for writes and sends (dashed);
/// `None` for other metrics.
pub fn role(metric: &str) -> Option<usize> {
    if metric.starts_with("disk.read.") || metric == "net.rx" {
        Some(0)
    } else if metric.starts_with("disk.write.") || metric == "net.tx" {
        Some(1)
    } else {
        None
    }
}

/// `colour` dimmed to [`DIM`] of its opacity, for a series that is not under the pointer.
pub fn dimmed(colour: Color32) -> Color32 {
    colour.gamma_multiply(DIM)
}

/// Colour science for the checks of this module and of the heat strip's map.
#[cfg(test)]
pub(crate) mod science {
    use eframe::egui::Color32;

    /// A vision to simulate.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Vision {
        Normal,
        Protanopia,
        Deuteranopia,
        Tritanopia,
    }

    impl Vision {
        pub const ALL: [Vision; 4] = [
            Vision::Normal,
            Vision::Protanopia,
            Vision::Deuteranopia,
            Vision::Tritanopia,
        ];

        /// The simulation matrix on linear RGB: Machado, Oliveira and Fernandes (2009), severity 1.0.
        fn matrix(self) -> [[f64; 3]; 3] {
            match self {
                Vision::Normal => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                Vision::Protanopia => [
                    [0.152_286, 1.052_583, -0.204_868],
                    [0.114_503, 0.786_281, 0.099_216],
                    [-0.003_882, -0.048_116, 1.051_998],
                ],
                Vision::Deuteranopia => [
                    [0.367_322, 0.860_646, -0.227_968],
                    [0.280_085, 0.672_501, 0.047_413],
                    [-0.011_820, 0.042_940, 0.968_881],
                ],
                Vision::Tritanopia => [
                    [1.255_528, -0.076_749, -0.178_779],
                    [-0.078_411, 0.930_809, 0.147_602],
                    [0.004_733, 0.691_367, 0.303_900],
                ],
            }
        }
    }

    /// An sRGB channel as linear light.
    fn linear(v: u8) -> f64 {
        let v = f64::from(v) / 255.0;
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }

    /// The CIE L\*a\*b\* (D65) of `c` as seen with `vision`.
    pub fn lab(c: Color32, vision: Vision) -> [f64; 3] {
        let rgb = [linear(c.r()), linear(c.g()), linear(c.b())];
        let m = vision.matrix();
        let s: [f64; 3] = std::array::from_fn(|i| {
            (0..3)
                .map(|j| m[i][j] * rgb[j])
                .sum::<f64>()
                .clamp(0.0, 1.0)
        });
        let x = 0.412_456_4 * s[0] + 0.357_576_1 * s[1] + 0.180_437_5 * s[2];
        let y = 0.212_672_9 * s[0] + 0.715_152_2 * s[1] + 0.072_175_0 * s[2];
        let z = 0.019_333_9 * s[0] + 0.119_192_0 * s[1] + 0.950_304_1 * s[2];
        let f = |t: f64| {
            if t > 216.0 / 24_389.0 {
                t.cbrt()
            } else {
                (24_389.0 / 27.0 * t + 16.0) / 116.0
            }
        };
        let (fx, fy, fz) = (f(x / 0.950_47), f(y), f(z / 1.088_83));
        [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
    }

    /// The CIE 1976 colour difference of two colours as seen with `vision`.
    pub fn delta_e(a: Color32, b: Color32, vision: Vision) -> f64 {
        let (a, b) = (lab(a, vision), lab(b, vision));
        ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
    }

    /// The hue angle of `c` in L\*a\*b\*, in degrees from 0 to 360.
    pub fn hue(c: Color32) -> f64 {
        let [_, a, b] = lab(c, Vision::Normal);
        b.atan2(a).to_degrees().rem_euclid(360.0)
    }

    /// The angle between two hues, in degrees from 0 to 180.
    pub fn hue_gap(a: f64, b: f64) -> f64 {
        let d = (a - b).rem_euclid(360.0);
        d.min(360.0 - d)
    }
}

#[cfg(test)]
mod tests {
    use super::science::{Vision, delta_e, hue, hue_gap};
    use super::*;
    use crate::ui::widgets;
    use eframe::egui;

    /// The plot background, the ok and the error token of a theme, read from the window's visuals.
    fn tokens(theme: egui::Theme) -> (Color32, Color32, Color32) {
        let mut out = (
            Color32::TRANSPARENT,
            Color32::TRANSPARENT,
            Color32::TRANSPARENT,
        );
        let h = egui_kittest::Harness::builder()
            .with_theme(theme)
            .build_ui_state(
                |ui, out: &mut (Color32, Color32, Color32)| {
                    *out = (
                        ui.visuals().extreme_bg_color,
                        widgets::ok_colour(ui),
                        widgets::error_colour(ui),
                    );
                },
                out,
            );
        out = *h.state();
        out
    }

    /// UIR-29: every pair of each palette stays at least 20 apart in normal vision and under the three simulated
    /// colour-vision deficiencies.
    #[test]
    fn the_palettes_stay_apart_under_simulated_colour_blindness() {
        for (name, palette) in [("dark", &DARK), ("light", &LIGHT)] {
            for vision in Vision::ALL {
                for i in 0..COUNT {
                    for j in i + 1..COUNT {
                        let d = delta_e(palette[i], palette[j], vision);
                        assert!(
                            d >= MIN_DELTA_E,
                            "{name} {vision:?}: colours {} and {} are {d:.1} apart",
                            i + 1,
                            j + 1
                        );
                    }
                }
            }
        }
    }

    /// UIR-29: every colour reaches 3:1 against its theme's plot background and keeps away from the hues of the ok
    /// and error tokens.
    #[test]
    fn the_palettes_contrast_with_the_plot_and_avoid_the_status_hues() {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let (background, ok, error) = tokens(theme);
            for (n, c) in colours(theme == egui::Theme::Dark).iter().enumerate() {
                let ratio = crate::ui::contrast(*c, background);
                assert!(
                    ratio >= MIN_CONTRAST,
                    "{theme:?} colour {}: {ratio:.2}:1",
                    n + 1
                );
                for (token, t) in [("ok", ok), ("error", error)] {
                    let gap = hue_gap(hue(*c), hue(t));
                    assert!(
                        gap >= MIN_HUE_GAP,
                        "{theme:?} colour {} near {token}: {gap:.0}°",
                        n + 1
                    );
                }
            }
        }
    }

    /// The warning token of a theme, read from the window's visuals.
    fn warn_token(theme: egui::Theme) -> Color32 {
        let h = egui_kittest::Harness::builder()
            .with_theme(theme)
            .build_ui_state(
                |ui, out: &mut Color32| *out = widgets::warn_colour(ui),
                Color32::TRANSPARENT,
            );
        *h.state()
    }

    /// DEC-134 (P3a, Y-04): no chart colour is the warning colour. Each stays at least [`MIN_DELTA_E`] from the
    /// warning token in normal vision (CIE 1976), as the colours keep that distance from each other: colour 2 was
    /// 19.7 (dark) and 19.2 (light) away, and a routine series read as a warning. The light theme's warning token
    /// is a darker shade of the same amber, so a hue gap there is not possible without a brown; the distance is in
    /// lightness and chroma.
    #[test]
    fn the_palettes_stay_apart_from_the_warning_colour() {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let warn = warn_token(theme);
            for (n, c) in colours(theme == egui::Theme::Dark).iter().enumerate() {
                let d = delta_e(*c, warn, Vision::Normal);
                assert!(
                    d >= MIN_DELTA_E,
                    "{theme:?} colour {} is {d:.1} from the warning colour",
                    n + 1
                );
            }
        }
    }

    /// Bug class BC-326 (LUI-31), LC-17: the Timeline's workload colours (each theme's) are distinct from each other
    /// (and still apart under the simulated colour-vision deficiencies), from every shade of the resource families and
    /// from the lane's background (the "No workload" seconds); they contrast with that background, keep away from the
    /// ok hue and well away from the error hue, and the name written on a band reaches 4.5:1 with its ink, also at
    /// the lowest confidence shading.
    #[test]
    fn the_workload_colours_stay_apart_and_avoid_the_status_hues() {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let dark = theme == egui::Theme::Dark;
            let (background, ok, error) = tokens(theme);
            let set: Vec<Color32> = COLOURED_WORKLOADS
                .iter()
                .map(|w| workload(*w, dark).expect("a colour"))
                .collect();
            let families: Vec<Color32> = Family::ALL
                .iter()
                .flat_map(|f| [f.colour(false, dark), f.colour(true, dark)])
                .collect();
            for (i, a) in set.iter().enumerate() {
                let ratio = crate::ui::contrast(*a, background);
                assert!(
                    ratio >= MIN_CONTRAST,
                    "{theme:?} workload {i}: {ratio:.2}:1"
                );
                let (to_ok, to_error) = (hue_gap(hue(*a), hue(ok)), hue_gap(hue(*a), hue(error)));
                assert!(
                    to_ok >= MIN_HUE_GAP,
                    "{theme:?} workload {i} near ok: {to_ok:.0}°"
                );
                assert!(
                    to_error >= WORKLOAD_ERROR_GAP,
                    "{theme:?} workload {i} near error: {to_error:.0}°"
                );
                for f in &families {
                    let d = delta_e(*a, *f, Vision::Normal);
                    assert!(
                        d >= MIN_WORKLOAD_DELTA_E,
                        "{theme:?} workload {i} near resource {f:?}: {d:.1}"
                    );
                }
                let d = delta_e(*a, background, Vision::Normal);
                assert!(d >= MIN_WORKLOAD_DELTA_E, "{theme:?} workload {i}: {d:.1}");
                // The name on the band: black or white ink over the fill as drawn, solid or at the lowest shading.
                for fill in [*a, a.gamma_multiply(0.35)] {
                    let ground = crate::ui::lanes::shown(fill, background);
                    let ink =
                        crate::ui::lanes::ink(crate::ui::lanes::Fill::Solid(fill), ok, background);
                    let ratio = crate::ui::contrast(ink, ground);
                    assert!(
                        ratio >= MIN_TEXT_CONTRAST,
                        "{theme:?} workload {i} text: {ratio:.2}:1"
                    );
                }
                for b in &set[i + 1..] {
                    for vision in Vision::ALL {
                        let d = delta_e(*a, *b, vision);
                        let least = if vision == Vision::Normal {
                            MIN_WORKLOAD_DELTA_E
                        } else {
                            MIN_WORKLOAD_CVD_DELTA_E
                        };
                        assert!(d >= least, "{theme:?} {vision:?}: {a:?} {b:?} {d:.1}");
                    }
                }
            }
            assert_eq!(workload(0, dark), None);
            assert_eq!(workload(9, dark), None);
        }
        assert_eq!(workload_colour_name(3), "olive");
        assert_eq!(workload_colour_name(8), "plum");
        assert_eq!(workload_colour_name(99), "grey");
    }

    /// The simulation is the published one: pure red seen with protanopia is a dark olive.
    /// DEC-130: the five family hues and their second shades stay apart under the simulated colour-vision
    /// deficiencies, reach 3:1 against the plot background and keep away from the ok and error hues.
    #[test]
    fn the_family_colours_stay_apart_contrast_and_avoid_the_status_hues() {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let dark = theme == egui::Theme::Dark;
            let (background, ok, error) = tokens(theme);
            let all: Vec<(String, Color32)> = Family::ALL
                .iter()
                .flat_map(|f| {
                    [false, true].into_iter().map(move |second| {
                        (format!("{} {second}", f.name()), f.colour(second, dark))
                    })
                })
                .collect();
            for vision in Vision::ALL {
                for (i, (a, ca)) in all.iter().enumerate() {
                    for (b, cb) in &all[i + 1..] {
                        let d = delta_e(*ca, *cb, vision);
                        assert!(
                            d >= MIN_FAMILY_DELTA_E,
                            "{theme:?} {vision:?}: {a} and {b} are {d:.1} apart"
                        );
                        if a.trim_end_matches(" true").trim_end_matches(" false")
                            == b.trim_end_matches(" true").trim_end_matches(" false")
                        {
                            assert!(
                                d >= MIN_SHADE_DELTA_E,
                                "{theme:?} {vision:?}: the shades of {a} are {d:.1} apart"
                            );
                        }
                    }
                }
                for (i, f) in Family::ALL.iter().enumerate() {
                    for g in &Family::ALL[i + 1..] {
                        let d = delta_e(f.colour(false, dark), g.colour(false, dark), vision);
                        assert!(
                            d >= MIN_DELTA_E,
                            "{theme:?} {vision:?}: {f:?} and {g:?}: {d:.1}"
                        );
                    }
                }
            }
            for (name, c) in &all {
                let ratio = crate::ui::contrast(*c, background);
                assert!(ratio >= MIN_CONTRAST, "{theme:?} {name}: {ratio:.2}:1");
                for (token, t) in [("ok", ok), ("error", error)] {
                    let gap = hue_gap(hue(*c), hue(t));
                    assert!(
                        gap >= MIN_HUE_GAP,
                        "{theme:?} {name} near {token}: {gap:.0} degrees"
                    );
                }
            }
        }
    }

    #[test]
    fn the_simulation_matches_machado_2009() {
        let [l, a, b] = science::lab(Color32::RED, Vision::Protanopia);
        let [l0, ..] = science::lab(Color32::RED, Vision::Normal);
        assert!(l < l0 - 10.0, "{l} vs {l0}");
        assert!(b > a, "{a} {b}");
        assert!(delta_e(Color32::WHITE, Color32::BLACK, Vision::Normal) > 99.9);
    }

    /// Beyond six series a colour repeats only with another dash.
    #[test]
    fn colours_repeat_with_another_dash_beyond_six() {
        let styles: Vec<(usize, Dash)> = (0..18).map(|n| (n % COUNT, dash(n))).collect();
        for (i, a) in styles.iter().enumerate() {
            for b in &styles[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert_eq!(dash(5), Dash::Solid);
        assert_eq!(dash(6), Dash::Dotted);
    }

    #[test]
    fn reads_take_colour_1_and_writes_colour_2() {
        assert_eq!(role("disk.read.bytes"), Some(0));
        assert_eq!(role("net.rx"), Some(0));
        assert_eq!(role("disk.write.bytes"), Some(1));
        assert_eq!(role("net.tx"), Some(1));
        assert_eq!(role("cpu.busy"), None);
        // The lifetime total written is not a write rate.
        assert_eq!(role("disk.written"), None);
    }
}
