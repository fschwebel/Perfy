//! Where the window opens (WINDOW-PLACE): a pure function from the saved place and the monitors to the outer
//! position and the inner size, so that every rule has a unit test.
//!
//! Units: positions and work areas are physical pixels of the virtual desktop; sizes are device-independent points
//! (1 point = `scale` pixels on a monitor of that scale, 1.5 at 150 %), so a window keeps its size in points when it
//! moves to a monitor of another scale.
//!
//! - First start (no saved place, or one that fails the rule below): the monitor the window starts on (the one under
//!   the pointer, else the first), the size of [`SHARE`] of its work area, at most [`DEFAULT_SIZE`] and never above
//!   the work area, centred on it.
//! - Restore: the saved place is used when its title bar lies within the work area of one monitor and at least a
//!   third of the window is on that work area; else the first-start rule applies. A size is brought within
//!   [`MIN_SIZE`] and the work area of the monitor the window is on. A saved "maximized" is kept whichever way the
//!   rest goes: the window opens maximized on the monitor it starts on.
//! - Absurd values (not finite, huge, a size of zero or less) count as no saved place.

use eframe::egui;

/// A rectangle in physical pixels, `right` and `bottom` exclusive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Area {
    fn width(&self) -> f64 {
        self.right - self.left
    }

    fn height(&self) -> f64 {
        self.bottom - self.top
    }

    fn surface(&self) -> f64 {
        self.width().max(0.0) * self.height().max(0.0)
    }

    /// The part of `self` that lies on `other`.
    fn overlap(&self, other: &Area) -> Area {
        Area {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    fn contains(&self, inner: &Area) -> bool {
        inner.left >= self.left
            && inner.top >= self.top
            && inner.right <= self.right
            && inner.bottom <= self.bottom
    }
}

/// A monitor: its work area (less the taskbar) in pixels and its scale (DPI / 96).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Screen {
    pub work: Area,
    pub scale: f64,
}

/// The place saved at the last close: the outer position in pixels, the inner size in points, and whether the window
/// was maximized (the position and size then are those of the window before it was maximized).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Saved {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
    pub maximized: bool,
}

/// Where and how large the window opens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// The outer position, pixels.
    pub left: f64,
    pub top: f64,
    /// The inner size, points.
    pub width: f64,
    pub height: f64,
    /// The scale of the monitor the window opens on.
    pub scale: f64,
    pub maximized: bool,
    /// The saved place was used (else the first-start rule).
    pub restored: bool,
}

/// The largest first-start size, points (what the window opened at before WINDOW-PLACE).
pub const DEFAULT_SIZE: (f64, f64) = (1280.0, 800.0);
/// The smallest window, points (as `ui::native_options`).
pub const MIN_SIZE: (f64, f64) = (640.0, 400.0);
/// The share of the work area a first-start window takes.
pub const SHARE: f64 = 0.8;
/// What the frame adds to the inner size, points: the invisible resize borders on both sides, and the title bar with
/// the bottom border. An estimate on the safe side, so that the outer window stays within the work area.
pub const FRAME: (f64, f64) = (16.0, 47.0);
/// The height of the title bar, points.
pub const TITLE_BAR: f64 = 32.0;
/// How much of each side of the title bar may lie outside the work area, points (the invisible resize border of a
/// window that touches the screen edge).
pub const EDGE_SLACK: f64 = 16.0;
/// The part of the window that must be on a work area for a saved place to be used.
pub const MIN_VISIBLE: f64 = 1.0 / 3.0;
/// The largest position or size accepted from the preferences, pixels or points.
const SANE: f64 = 100_000.0;

fn sane(v: f64) -> bool {
    v.is_finite() && v.abs() <= SANE
}

/// The largest inner size on `screen`, points: its work area less the frame, at least one point.
fn room(screen: &Screen) -> (f64, f64) {
    let s = screen.scale;
    (
        (screen.work.width() / s - FRAME.0).max(1.0),
        (screen.work.height() / s - FRAME.1).max(1.0),
    )
}

/// The outer window in pixels for an inner size in points at `left`, `top`.
fn outer(left: f64, top: f64, size: (f64, f64), scale: f64) -> Area {
    Area {
        left,
        top,
        right: left + (size.0 + FRAME.0) * scale,
        bottom: top + (size.1 + FRAME.1) * scale,
    }
}

/// The first-start place on `screen`.
fn first_start(screen: &Screen, maximized: bool) -> Placement {
    let (room_w, room_h) = room(screen);
    let s = screen.scale;
    let width = DEFAULT_SIZE
        .0
        .min(SHARE * screen.work.width() / s)
        .min(room_w);
    let height = DEFAULT_SIZE
        .1
        .min(SHARE * screen.work.height() / s)
        .min(room_h);
    let frame = outer(0.0, 0.0, (width, height), s);
    Placement {
        left: screen.work.left + (screen.work.width() - frame.right).max(0.0) / 2.0,
        top: screen.work.top + (screen.work.height() - frame.bottom).max(0.0) / 2.0,
        width,
        height,
        scale: s,
        maximized,
        restored: false,
    }
}

/// The saved place on the screen where enough of it is visible, if there is one.
fn restore(saved: &Saved, screens: &[Screen]) -> Option<Placement> {
    if !(sane(saved.left) && sane(saved.top) && sane(saved.width) && sane(saved.height))
        || saved.width <= 0.0
        || saved.height <= 0.0
    {
        return None;
    }
    // The screen with the most of the window on it; each screen sizes the window at its own scale.
    let mut best: Option<(f64, Candidate)> = None;
    for screen in screens {
        let candidate = Candidate::on(saved, screen);
        let seen = candidate.window().overlap(&screen.work).surface();
        if best.as_ref().is_none_or(|(most, _)| seen > *most) {
            best = Some((seen, candidate));
        }
    }
    let (seen, c) = best?;
    let window = c.window();
    let slack = EDGE_SLACK * c.scale;
    let bar = Area {
        left: window.left + slack,
        top: window.top,
        right: window.right - slack,
        bottom: window.top + TITLE_BAR * c.scale,
    };
    if seen < MIN_VISIBLE * window.surface() || !c.work.contains(&bar) {
        return None;
    }
    Some(Placement {
        left: c.left,
        top: c.top,
        width: c.size.0,
        height: c.size.1,
        scale: c.scale,
        maximized: saved.maximized,
        restored: true,
    })
}

/// The saved place as it would be on one screen.
struct Candidate {
    left: f64,
    top: f64,
    size: (f64, f64),
    scale: f64,
    work: Area,
}

impl Candidate {
    /// The saved size at the scale of `screen`, within [`MIN_SIZE`] and the room of the screen; a side that had to
    /// shrink is also moved in, so that it does not run off the work area.
    fn on(saved: &Saved, screen: &Screen) -> Candidate {
        let (room_w, room_h) = room(screen);
        let size = (
            saved.width.max(MIN_SIZE.0).min(room_w),
            saved.height.max(MIN_SIZE.1).min(room_h),
        );
        let (mut left, mut top) = (saved.left, saved.top);
        let frame = outer(0.0, 0.0, size, screen.scale);
        if size.0 < saved.width {
            left = left
                .min(screen.work.right - frame.right)
                .max(screen.work.left);
        }
        if size.1 < saved.height {
            top = top
                .min(screen.work.bottom - frame.bottom)
                .max(screen.work.top);
        }
        Candidate {
            left,
            top,
            size,
            scale: screen.scale,
            work: screen.work,
        }
    }

    fn window(&self) -> Area {
        outer(self.left, self.top, self.size, self.scale)
    }
}

/// Where the window opens, given the saved place (if any), the monitors and the index of the monitor it starts on
/// (out of range: the first). `None` when there is no usable monitor: the system places the window.
pub fn place(saved: Option<&Saved>, screens: &[Screen], start: usize) -> Option<Placement> {
    let screens: Vec<Screen> = screens
        .iter()
        .copied()
        .filter(|s| {
            s.scale.is_finite()
                && s.scale >= 0.25
                && s.scale <= 16.0
                && sane(s.work.left)
                && sane(s.work.top)
                && sane(s.work.right)
                && sane(s.work.bottom)
                && s.work.width() > 0.0
                && s.work.height() > 0.0
        })
        .collect();
    let first = screens.get(start).or_else(|| screens.first())?;
    let maximized = saved.is_some_and(|s| s.maximized);
    saved
        .and_then(|s| restore(s, &screens))
        .or_else(|| Some(first_start(first, maximized)))
}

// ---------------------------------------------------------------------------------------------------------------
// Putting the window there

/// How many frames the window is nudged towards its [`Placement`] at most (a monitor of another scale needs a
/// second pass after the window has moved; the system may refuse a size).
pub const MAX_TRIES: u8 = 6;

/// How far the window may lie from its placement, pixels, before it is moved again.
const TOLERANCE_PX: f32 = 2.0;

/// The commands that bring the window to `target`, none once it is there. `outer` and `inner` are the window's
/// rectangles in egui points, `native` the monitor's scale and `zoom` the text zoom: egui turns a command in points
/// into pixels with `native * zoom`, so the position in pixels is exact and the size in points of the placement
/// (device-independent) becomes `width * native` pixels.
pub fn commands(
    target: &Placement,
    outer: Option<egui::Rect>,
    inner: Option<egui::Rect>,
    native: f32,
    zoom: f32,
) -> Vec<egui::ViewportCommand> {
    let (native, zoom) = (native.max(0.1), zoom.max(0.1));
    let ppp = native * zoom;
    let size = egui::vec2(target.width as f32 / zoom, target.height as f32 / zoom);
    let want_inner = egui::vec2(target.width as f32 * native, target.height as f32 * native);
    let at = egui::pos2(target.left as f32 / ppp, target.top as f32 / ppp);
    let mut out = Vec::new();
    let size_off = inner.is_none_or(|r| {
        let have = r.size() * ppp;
        (have.x - want_inner.x).abs() > TOLERANCE_PX || (have.y - want_inner.y).abs() > TOLERANCE_PX
    });
    let place_off = outer.is_none_or(|r| {
        let have = r.min * ppp;
        (have.x - target.left as f32).abs() > TOLERANCE_PX
            || (have.y - target.top as f32).abs() > TOLERANCE_PX
    });
    if size_off {
        out.push(egui::ViewportCommand::InnerSize(size));
    }
    if place_off {
        out.push(egui::ViewportCommand::OuterPosition(at));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(left: f64, top: f64, width: f64, height: f64, scale: f64) -> Screen {
        Screen {
            work: Area {
                left,
                top,
                right: left + width,
                bottom: top + height,
            },
            scale,
        }
    }

    /// 2560 x 1440 at 100 % less a 48-pixel taskbar.
    fn big() -> Screen {
        screen(0.0, 0.0, 2560.0, 1392.0, 1.0)
    }

    fn saved(left: f64, top: f64, width: f64, height: f64) -> Saved {
        Saved {
            left,
            top,
            width,
            height,
            maximized: false,
        }
    }

    fn outer_of(p: &Placement) -> Area {
        outer(p.left, p.top, (p.width, p.height), p.scale)
    }

    /// The outer window lies within the screen's work area.
    fn within(p: &Placement, s: &Screen) -> bool {
        s.work.contains(&outer_of(p))
    }

    #[test]
    fn a_first_start_is_the_default_size_centred_on_a_big_screen() {
        let p = place(None, &[big()], 0).expect("a place");
        assert!(!p.restored && !p.maximized);
        assert_eq!((p.width, p.height), DEFAULT_SIZE);
        let window = outer_of(&p);
        let (spare_x, spare_y) = (
            (window.left - 0.0) - (2560.0 - window.right),
            (window.top - 0.0) - (1392.0 - window.bottom),
        );
        assert!(spare_x.abs() < 1e-9 && spare_y.abs() < 1e-9, "{p:?}");
    }

    #[test]
    fn a_first_start_on_a_small_work_area_takes_a_share_of_it_and_stays_inside() {
        // 1366 x 768 less a taskbar at 100 %: 80 % of the height is 584 points.
        let small = screen(0.0, 0.0, 1366.0, 720.0, 1.0);
        let p = place(None, &[small], 0).expect("a place");
        assert!((p.width - 0.8 * 1366.0).abs() < 1e-9, "{p:?}");
        assert!((p.height - 0.8 * 720.0).abs() < 1e-9, "{p:?}");
        assert!(within(&p, &small), "{p:?}");
        // The user's report: 1920 x 1200 pixels at 150 % (1280 x 800 points) did not fit 2560 x 1440 at 150 %
        // (1707 x 960 points less the taskbar): the share, not the default, rules there.
        let scaled = screen(0.0, 0.0, 1707.0 * 1.5, 928.0 * 1.5, 1.5);
        let p = place(None, &[scaled], 0).expect("a place");
        assert!(p.height <= 0.8 * 928.0 + 1e-9 && p.width <= 1280.0, "{p:?}");
        assert!(within(&p, &scaled), "{p:?}");
    }

    #[test]
    fn a_tiny_work_area_still_holds_the_window() {
        let tiny = screen(100.0, 50.0, 300.0, 200.0, 2.0);
        let p = place(None, &[tiny], 0).expect("a place");
        assert!(within(&p, &tiny), "{p:?}");
        assert!(p.width >= 1.0 && p.height >= 1.0);
    }

    #[test]
    fn a_first_start_is_centred_on_the_monitor_it_starts_on() {
        let second = screen(2560.0, -200.0, 1920.0, 1032.0, 1.25);
        let p = place(None, &[big(), second], 1).expect("a place");
        assert!(within(&p, &second), "{p:?}");
        assert_eq!(p.scale, 1.25);
        let window = outer_of(&p);
        assert!(
            ((window.left - second.work.left) - (second.work.right - window.right)).abs() < 1e-9
        );
        // An index out of range falls back to the first monitor.
        let p = place(None, &[big(), second], 7).expect("a place");
        assert!(within(&p, &big()), "{p:?}");
    }

    #[test]
    fn a_saved_place_that_is_visible_is_restored_as_it_was() {
        let s = saved(300.0, 120.0, 1100.0, 700.0);
        let p = place(Some(&s), &[big()], 0).expect("a place");
        assert!(p.restored && !p.maximized);
        assert_eq!(
            (p.left, p.top, p.width, p.height),
            (300.0, 120.0, 1100.0, 700.0)
        );
    }

    #[test]
    fn a_saved_place_on_a_removed_monitor_falls_back_to_the_first_start_rule() {
        // Saved on a second monitor to the right, which is gone.
        let s = saved(3000.0, 100.0, 1100.0, 700.0);
        let p = place(Some(&s), &[big()], 0).expect("a place");
        assert!(!p.restored);
        assert_eq!(p, place(None, &[big()], 0).expect("a place"));
        // Saved to the left of the only monitor (negative coordinates).
        let s = saved(-2000.0, 100.0, 1100.0, 700.0);
        assert!(!place(Some(&s), &[big()], 0).expect("a place").restored);
    }

    #[test]
    fn a_saved_place_on_a_monitor_to_the_left_is_restored_while_it_is_attached() {
        let left = screen(-1920.0, 0.0, 1920.0, 1032.0, 1.0);
        let s = saved(-1700.0, 80.0, 1000.0, 700.0);
        let p = place(Some(&s), &[left, big()], 1).expect("a place");
        assert!(p.restored, "{p:?}");
        assert_eq!((p.left, p.top), (-1700.0, 80.0));
    }

    #[test]
    fn a_window_needs_its_title_bar_and_a_third_of_it_on_a_work_area() {
        // A title bar above the work area: not reachable.
        let s = saved(200.0, -40.0, 1100.0, 700.0);
        assert!(!place(Some(&s), &[big()], 0).expect("a place").restored);
        // A title bar under the taskbar.
        let s = saved(200.0, 1380.0, 1100.0, 700.0);
        assert!(!place(Some(&s), &[big()], 0).expect("a place").restored);
        // Mostly beyond the right edge: the title bar is cut and under a third is visible.
        let s = saved(2400.0, 100.0, 1100.0, 700.0);
        assert!(!place(Some(&s), &[big()], 0).expect("a place").restored);
        // The resize border outside the screen edge (a snapped window at x = -7) is no reason to refuse.
        let s = saved(-7.0, 0.0, 1270.0, 1300.0);
        assert!(place(Some(&s), &[big()], 0).expect("a place").restored);
        // Two thirds below the work area, the title bar inside: a third is visible, so restored.
        let s = saved(200.0, 900.0, 1100.0, 1200.0);
        let p = place(Some(&s), &[big()], 0).expect("a place");
        assert!(p.restored, "{p:?}");
    }

    #[test]
    fn a_maximized_window_keeps_its_flag_and_its_normal_place() {
        let s = Saved {
            maximized: true,
            ..saved(300.0, 120.0, 1100.0, 700.0)
        };
        let p = place(Some(&s), &[big()], 0).expect("a place");
        assert!(p.restored && p.maximized);
        assert_eq!((p.left, p.top), (300.0, 120.0));
        // The monitor is gone: the first-start place, still maximized.
        let s = Saved {
            maximized: true,
            ..saved(9000.0, 120.0, 1100.0, 700.0)
        };
        let p = place(Some(&s), &[big()], 0).expect("a place");
        assert!(!p.restored && p.maximized);
    }

    #[test]
    fn mixed_scales_keep_the_size_in_points_and_stay_on_the_monitor() {
        // A 150 % monitor on the left of a 100 % one. Saved on the 150 % one at 1280 x 800 points (1920 x 1200 px).
        let left = screen(-2560.0, 0.0, 2560.0, 1392.0, 1.5);
        let right = screen(0.0, 0.0, 2560.0, 1392.0, 1.0);
        let s = saved(-2400.0, 20.0, 1280.0, 800.0);
        let p = place(Some(&s), &[left, right], 1).expect("a place");
        assert!(p.restored && p.scale == 1.5, "{p:?}");
        assert_eq!((p.width, p.height), (1280.0, 800.0));
        // The same place on the 100 % monitor is 1280 x 800 pixels.
        let s = saved(100.0, 20.0, 1280.0, 800.0);
        let p = place(Some(&s), &[left, right], 0).expect("a place");
        assert!(p.restored && p.scale == 1.0, "{p:?}");
        // A size in points too big for a 200 % monitor is brought within its work area.
        let dense = screen(0.0, 0.0, 2560.0, 1392.0, 2.0);
        let s = saved(100.0, 20.0, 1280.0, 800.0);
        let p = place(Some(&s), &[dense], 0).expect("a place");
        assert!(p.restored, "{p:?}");
        assert!(
            p.width <= 2560.0 / 2.0 - FRAME.0 && p.height <= 1392.0 / 2.0 - FRAME.1,
            "{p:?}"
        );
    }

    #[test]
    fn a_saved_size_is_kept_within_the_smallest_window() {
        let s = saved(300.0, 120.0, 10.0, 5.0);
        let p = place(Some(&s), &[big()], 0).expect("a place");
        assert!(p.restored);
        assert_eq!((p.width, p.height), MIN_SIZE);
    }

    #[test]
    fn absurd_saved_values_give_the_first_start_place() {
        let first = place(None, &[big()], 0).expect("a place");
        let absurd = [
            saved(f64::NAN, 0.0, 1000.0, 700.0),
            saved(0.0, f64::INFINITY, 1000.0, 700.0),
            saved(0.0, 0.0, f64::NEG_INFINITY, 700.0),
            saved(0.0, 0.0, 1000.0, f64::NAN),
            saved(1e30, 0.0, 1000.0, 700.0),
            saved(0.0, -1e300, 1000.0, 700.0),
            saved(0.0, 0.0, 1e12, 700.0),
            saved(0.0, 0.0, 0.0, 700.0),
            saved(0.0, 0.0, -1000.0, -700.0),
            saved(f64::MAX, f64::MAX, f64::MAX, f64::MAX),
            saved(f64::MIN, f64::MIN, f64::MIN_POSITIVE, f64::MIN_POSITIVE),
        ];
        for s in absurd {
            let p = place(Some(&s), &[big()], 0).expect("a place");
            assert_eq!(p, first, "{s:?}");
        }
    }

    #[test]
    fn absurd_monitors_are_ignored_and_no_monitor_leaves_the_place_to_the_system() {
        assert_eq!(place(None, &[], 0), None);
        let bad = [
            screen(0.0, 0.0, 0.0, 100.0, 1.0),
            screen(0.0, 0.0, 100.0, 100.0, 0.0),
            screen(0.0, 0.0, 100.0, 100.0, f64::NAN),
            screen(f64::NAN, 0.0, 100.0, 100.0, 1.0),
            screen(0.0, 0.0, 1e12, 100.0, 1.0),
        ];
        assert_eq!(place(None, &bad, 0), None);
        let mut mixed = bad.to_vec();
        mixed.push(big());
        let p = place(None, &mixed, 0).expect("the good monitor");
        assert!(within(&p, &big()));
    }

    #[test]
    fn every_place_stays_within_a_work_area_for_any_work_area_and_scale() {
        for scale in [0.5, 1.0, 1.25, 1.5, 2.0, 3.0] {
            for (w, h) in [
                (640.0, 400.0),
                (1024.0, 728.0),
                (1366.0, 720.0),
                (3840.0, 2072.0),
            ] {
                let s = screen(-123.0, 77.0, w, h, scale);
                let p = place(None, &[s], 0).expect("a place");
                assert!(within(&p, &s), "{scale} {w}x{h}: {p:?}");
            }
        }
    }

    fn target() -> Placement {
        Placement {
            left: 300.0,
            top: 120.0,
            width: 1280.0,
            height: 800.0,
            scale: 1.5,
            maximized: false,
            restored: true,
        }
    }

    #[test]
    fn a_window_at_its_placement_needs_no_command() {
        // At 150 % with a 115 % text zoom: 1.725 pixels per point.
        let ppp = 1.5 * 1.15;
        let inner = egui::Rect::from_min_size(
            egui::pos2(310.0 / ppp, 160.0 / ppp),
            egui::vec2(1280.0 * 1.5 / ppp, 800.0 * 1.5 / ppp),
        );
        let outer = egui::Rect::from_min_size(
            egui::pos2(300.0 / ppp, 120.0 / ppp),
            egui::vec2(1300.0 / ppp, 900.0 / ppp),
        );
        assert!(commands(&target(), Some(outer), Some(inner), 1.5, 1.15).is_empty());
    }

    #[test]
    fn a_window_elsewhere_is_moved_in_pixels_and_sized_in_points() {
        let cmds = commands(&target(), None, None, 1.0, 1.0);
        assert_eq!(
            cmds,
            vec![
                egui::ViewportCommand::InnerSize(egui::vec2(1280.0, 800.0)),
                egui::ViewportCommand::OuterPosition(egui::pos2(300.0, 120.0)),
            ]
        );
        // On a 200 % monitor with a 125 % zoom the command in points divides out both factors.
        let cmds = commands(&target(), None, None, 2.0, 1.25);
        assert_eq!(
            cmds,
            vec![
                egui::ViewportCommand::InnerSize(egui::vec2(1280.0 / 1.25, 800.0 / 1.25)),
                egui::ViewportCommand::OuterPosition(egui::pos2(300.0 / 2.5, 120.0 / 2.5)),
            ]
        );
    }

    #[test]
    fn only_what_is_off_is_sent_again() {
        // At 150 % without zoom: 1.5 pixels per point; 1280 x 800 points are 1920 x 1200 pixels, and the pixel
        // position (300, 120) is the point position (200, 80).
        let size_ok = egui::vec2(1280.0, 800.0);
        let at = |x, y| egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(10.0, 10.0));
        let inner = |size| egui::Rect::from_min_size(egui::pos2(0.0, 0.0), size);
        // Right size, wrong place: only the position.
        let cmds = commands(
            &target(),
            Some(at(10.0, 10.0)),
            Some(inner(size_ok)),
            1.5,
            1.0,
        );
        assert_eq!(
            cmds,
            vec![egui::ViewportCommand::OuterPosition(egui::pos2(
                200.0, 80.0
            ))]
        );
        // Right place, wrong size: only the size.
        let cmds = commands(
            &target(),
            Some(at(200.0, 80.0)),
            Some(inner(egui::vec2(900.0, 800.0))),
            1.5,
            1.0,
        );
        assert_eq!(cmds, vec![egui::ViewportCommand::InnerSize(size_ok)]);
        // Within the tolerance of a pixel or two: nothing.
        let cmds = commands(
            &target(),
            Some(at(200.0 + 1.0 / 1.5, 80.0)),
            Some(inner(egui::vec2(1280.0 - 1.0 / 1.5, 800.0))),
            1.5,
            1.0,
        );
        assert!(cmds.is_empty(), "{cmds:?}");
    }

    #[test]
    fn absurd_scales_and_zooms_never_divide_by_zero() {
        for (native, zoom) in [(0.0, 1.0), (1.0, 0.0), (f32::NAN, f32::NAN), (-3.0, -1.0)] {
            let cmds = commands(&target(), None, None, native, zoom);
            assert_eq!(cmds.len(), 2, "{native} {zoom}");
        }
    }
}
