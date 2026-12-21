//! Item 312 (BC-175): lanes drawn from the tessellation a caller keeps between passes ([`KeptDrawing`]) give the
//! window the primitives of the shapes drawn one by one, vertex for vertex, on a dimmed page too (BC-3390); a lane of
//! solid runs, none wider than [`TEXT_ROOM_MIN`] with a text, adds the same shapes to a pass whatever their number,
//! and each hatched run adds two; a plot that moves draws its shapes one by one until it stands still (BC-3389); and
//! the kept tessellation follows each input of its key and geometry (BC-2976).

use super::*;
use crate::ui::app::DIMMED_OPACITY;
use eframe::egui::epaint::Primitive;

/// The window of these tests, in points.
const SIZE: egui::Vec2 = egui::vec2(1000.0, 400.0);

/// A window of `size` points at `ppp` pixels per point, in `theme`.
struct Window {
    ctx: egui::Context,
    input: egui::RawInput,
}

/// Where and how a pass draws the lanes: inside the clip rect `clip` when given, `shift` points down the window (a
/// page scrolled), at the opacity `opacity` (a page dimmed while the window is disconnected, DEC-119).
#[derive(Debug, Clone, Copy)]
struct Place {
    clip: Option<Rect>,
    shift: f32,
    opacity: f32,
}

/// The lanes at the top of the window, whole and opaque.
const WHOLE: Place = Place {
    clip: None,
    shift: 0.0,
    opacity: 1.0,
};

/// A clip rect that cuts the plot of [`mixed`] at the top of the window, inside it on every side (the plot spans
/// about 96 to 1 000 points across and 0 to 106 down).
fn cut() -> Rect {
    Rect::from_min_max(Pos2::new(330.0, 30.0), Pos2::new(720.5, 75.3))
}

/// The primitives of a pass as the window tessellates its shapes: each clip rect with its mesh (`None` for a paint
/// callback), and the number of shapes the pass added.
type Pass = (Vec<(Rect, Option<Mesh>)>, usize);

impl Window {
    fn new(size: egui::Vec2, ppp: f32, theme: egui::Theme) -> Window {
        let ctx = egui::Context::default();
        ctx.set_theme(theme);
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            ..Default::default()
        };
        if let Some(v) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
            v.native_pixels_per_point = Some(ppp);
        }
        Window { ctx, input }
    }

    /// One pass drawing `lanes` over `view` at `place`, from the tessellation kept in `kept` under its key when given
    /// and the plot stands where the pass before drew it.
    fn pass(
        &self,
        lanes: &[Lane],
        view: &View,
        kept: Option<(&KeptDrawing<u32>, &u32)>,
        place: Place,
    ) -> Pass {
        let mut out = self.ctx.run_ui(self.input.clone(), |ui| {
            if let Some(clip) = place.clip {
                ui.set_clip_rect(clip);
            }
            ui.multiply_opacity(place.opacity);
            if place.shift > 0.0 {
                ui.add_space(place.shift);
            }
            show(ui, ("Lanes", "value"), lanes, view, kept);
        });
        out.textures_delta.clear();
        let shapes = out.shapes.len();
        let primitives = self
            .ctx
            .tessellate(out.shapes, out.pixels_per_point)
            .into_iter()
            .map(|p| {
                let mesh = match p.primitive {
                    Primitive::Mesh(mesh) => Some(mesh),
                    Primitive::Callback(_) => None,
                };
                (p.clip_rect, mesh)
            })
            .collect::<Vec<_>>();
        (primitives, shapes)
    }

    /// Two passes at the same `place` ([`Window::pass`]); the second, which `kept`, when given, draws from its
    /// tessellation.
    fn draw(
        &self,
        lanes: &[Lane],
        view: &View,
        kept: Option<(&KeptDrawing<u32>, &u32)>,
        place: Place,
    ) -> Pass {
        self.pass(lanes, view, kept, place);
        self.pass(lanes, view, kept, place)
    }
}

/// The first difference between the primitives `a` and `b`, in a few words; `None` when they are equal.
fn difference(a: &[(Rect, Option<Mesh>)], b: &[(Rect, Option<Mesh>)]) -> Option<String> {
    if a.len() != b.len() {
        return Some(format!("{} primitives against {}", a.len(), b.len()));
    }
    let corners = |r: Rect| format!("{},{} to {},{}", r.min.x, r.min.y, r.max.x, r.max.y);
    a.iter().zip(b).enumerate().find_map(|(i, (x, y))| {
        (x != y).then(|| {
            let vertices = |m: &Option<Mesh>| m.as_ref().map_or(0, |m| m.vertices.len());
            format!(
                "primitive {i}: clip {} against {}, {} vertices against {}",
                corners(x.0),
                corners(y.0),
                vertices(&x.1),
                vertices(&y.1)
            )
        })
    })
}

fn segment(from: i64, to: i64, fill: Fill, text: Option<&str>) -> Segment {
    Segment {
        from,
        to,
        fill,
        text: text.map(str::to_owned),
    }
}

/// The range from 0 to `to` µs, with a cursor and two marks. Over 0 to 1 000 000 µs a millisecond is less than a
/// point: the window is 1 000 points wide, the column of the names included.
fn view(to: i64) -> View {
    View {
        from: 0,
        to,
        cursor: Some(500_000),
        ticks: vec![(250_000, "a".to_owned()), (750_000, "b".to_owned())],
    }
}

/// Lanes with every part of a drawing: runs narrower than a point (each widened to one, over the next), translucent
/// and opaque; hatched runs between solid ones; wide runs with a text that fits, one too narrow to lay out and one
/// that does not fit, and a hatched one with the plate of its text; outlines and marks inside, across and outside
/// the range; runs across its ends and after it; and a lane without any.
fn mixed() -> Vec<Lane> {
    let blue = Color32::from_rgb(40, 90, 200);
    let amber = Color32::from_rgb(230, 160, 30);
    let grey = Color32::from_gray(140);
    let mut narrow: Vec<Segment> = (0..400)
        .map(|i| {
            let c = if i % 2 == 0 {
                blue
            } else {
                amber.gamma_multiply(0.5)
            };
            segment(i * 1_000, (i + 1) * 1_000, Fill::Solid(c), Some("Gaming"))
        })
        .collect();
    narrow.extend([
        segment(600_000, 800_000, Fill::Solid(blue), Some("Gaming")),
        segment(800_000, 805_000, Fill::Solid(amber), Some("Rendering")),
        segment(
            805_000,
            850_000,
            Fill::Solid(amber),
            Some("A text far longer than its segment"),
        ),
    ]);
    let mut hatched: Vec<Segment> = (0..300)
        .map(|i| {
            let fill = if i % 2 == 0 {
                Fill::Hatched(grey)
            } else {
                Fill::Solid(amber)
            };
            segment(i * 1_000, (i + 1) * 1_000, fill, None)
        })
        .collect();
    hatched.extend([
        segment(
            400_000,
            700_000,
            Fill::Hatched(grey),
            Some("Capped (vsync)"),
        ),
        segment(700_000, 720_000, Fill::Solid(blue), None),
    ]);
    let marked = Lane {
        name: "Marks".to_owned(),
        outlines: vec![(-50_000, 10), (100_000, 300_000), (950_000, 1_200_000)],
        marks: [0, 500_000, 999_999, 1_000_000, 2_000_000]
            .map(|at| Mark {
                at,
                text: "mark".to_owned(),
            })
            .to_vec(),
        ..Lane::default()
    };
    let ends = vec![
        segment(
            -100_000,
            50_000,
            Fill::Solid(blue),
            Some("Before the range"),
        ),
        segment(990_000, 1_500_000, Fill::Hatched(grey), None),
        segment(2_000_000, 3_000_000, Fill::Solid(amber), None),
    ];
    let lane = |name: &str, segments: Vec<Segment>| Lane {
        name: name.to_owned(),
        segments,
        ..Lane::default()
    };
    vec![
        lane("Narrow", narrow),
        lane("Hatched", hatched),
        marked,
        lane("Ends", ends),
        lane("Empty", Vec::new()),
    ]
}

/// A lane of `runs` runs of 200 µs from 0, every other one from the first hatched when `hatched` (else all solid),
/// each with a text and narrower than a point over [`view`]'s range: each is drawn a point wide, with no room for its
/// text.
fn narrow_runs(runs: i64, hatched: bool) -> Lane {
    let blue = Color32::from_rgb(40, 90, 200);
    Lane {
        name: "Workload".to_owned(),
        segments: (0..runs)
            .map(|i| {
                let fill = if hatched && i % 2 == 0 {
                    Fill::Hatched(blue)
                } else {
                    Fill::Solid(blue.gamma_multiply(if i % 2 == 0 { 1.0 } else { 0.5 }))
                };
                segment(i * 200, (i + 1) * 200, fill, Some("Gaming"))
            })
            .collect(),
        ..Lane::default()
    }
}

/// The shapes a pass adds for `lane` drawn at `place`, from a kept tessellation.
fn shapes_of(lane: Lane, place: Place) -> usize {
    let kept = KeptDrawing::default();
    Window::new(SIZE, 1.0, egui::Theme::Dark)
        .draw(&[lane], &view(1_000_000), Some((&kept, &1)), place)
        .1
}

/// Item 312: the lanes drawn from the kept tessellation give the window the primitives that the shapes drawn one by
/// one give (the same clip rects, vertices, indices and colours), at 100, 125 and 150 % in both themes, the plot whole
/// and inside a clip rect that cuts it, opaque and dimmed (BC-3390: the kept meshes are faded as egui fades a shape).
#[test]
fn the_kept_tessellation_draws_what_the_shapes_draw() {
    let lanes = mixed();
    let mut differences = Vec::new();
    for ppp in [1.0, 1.25, 1.5] {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            for clip in [None, Some(cut())] {
                for opacity in [1.0, DIMMED_OPACITY] {
                    let place = Place {
                        clip,
                        shift: 0.0,
                        opacity,
                    };
                    let kept = KeptDrawing::default();
                    let one_by_one =
                        Window::new(SIZE, ppp, theme).draw(&lanes, &view(1_000_000), None, place);
                    let from_kept = Window::new(SIZE, ppp, theme).draw(
                        &lanes,
                        &view(1_000_000),
                        Some((&kept, &1)),
                        place,
                    );
                    assert!(kept.kept().is_some(), "drawn from the kept tessellation");
                    if let Some(d) = difference(&one_by_one.0, &from_kept.0) {
                        let light = theme == egui::Theme::Light;
                        let cut = clip.is_some();
                        differences.push(format!(
                            "{ppp}, light {light}, cut {cut}, opacity {opacity}: {d}"
                        ));
                    }
                }
            }
        }
    }
    assert!(differences.is_empty(), "{differences:#?}");
}

/// BC-175: with the kept tessellation, a lane of solid runs, none wider than [`TEXT_ROOM_MIN`] with a text, adds as
/// many shapes to a pass over 4 096 runs as over 8, opaque and dimmed (BC-3390). Before item 312, one shape per run
/// (4 103 against 15); dimmed, before its review, too.
#[test]
fn a_lane_of_narrow_solid_runs_adds_the_same_shapes_whatever_their_number() {
    let counts = [
        (8, 1.0),
        (4_096, 1.0),
        (8, DIMMED_OPACITY),
        (4_096, DIMMED_OPACITY),
    ]
    .map(|(runs, opacity)| shapes_of(narrow_runs(runs, false), Place { opacity, ..WHOLE }));
    assert!(counts.iter().all(|&n| n == counts[0]), "{counts:?}");
}

/// BC-175, what is left of it: with the kept tessellation, each hatched run still adds two shapes to a pass, the end
/// of its lane's mesh and its lines, which keep a clip rect of their own: the 2 048 hatched runs among 4 096 add 4 096
/// shapes.
#[test]
fn each_hatched_run_adds_two_shapes_to_a_pass() {
    let solid = shapes_of(narrow_runs(4_096, false), WHOLE);
    let hatched = shapes_of(narrow_runs(4_096, true), WHOLE);
    assert_eq!(hatched - solid, 2 * 2_048);
}

/// Item 312: a lane is one mesh, cut after each hatch, whose lines are a mesh of their own (they keep their clip
/// rect), and after each segment wider than [`TEXT_ROOM_MIN`] with a text, whether or not the text fits (it is laid
/// out at each pass and drawn only when it fits): the narrow runs and their two texts, one of which does not fit, are
/// 2 meshes, the 151 hatches between solid runs 303, the outlines and marks 1, the runs across the range's ends (a
/// text, then a hatch) 3, and the empty lane none.
#[test]
fn a_lane_is_one_mesh_cut_at_each_hatch_and_text() {
    let kept = KeptDrawing::default();
    Window::new(SIZE, 1.0, egui::Theme::Dark).draw(
        &mixed(),
        &view(1_000_000),
        Some((&kept, &1)),
        WHOLE,
    );
    let drawing = kept.kept().expect("a kept tessellation");
    assert_eq!(drawing.meshes(), [2, 303, 1, 3, 0]);
}

/// The bound of [`KeptDrawing`]: one tessellation; a pass under a new key releases the former one, which only this
/// test still holds.
#[test]
fn a_new_key_releases_the_former_tessellation() {
    let lanes = mixed();
    let kept = KeptDrawing::default();
    let window = Window::new(SIZE, 1.0, egui::Theme::Dark);
    window.draw(&lanes, &view(1_000_000), Some((&kept, &1)), WHOLE);
    let former = kept.kept().expect("a kept tessellation");
    window.draw(&lanes, &view(1_000_000), Some((&kept, &2)), WHOLE);
    assert_eq!(Arc::strong_count(&former), 1);
}

/// BC-3389: while the plot moves (the page scrolled a point at each pass), each pass draws the shapes one by one and
/// makes no tessellation, which the next pass would leave; the first pass that finds the plot where the pass before
/// drew it tessellates the lanes. Before, each moving pass tessellated them again.
#[test]
fn a_moving_plot_is_tessellated_once_it_stands_still() {
    let lanes = mixed();
    let window = Window::new(SIZE, 1.0, egui::Theme::Dark);
    let kept = KeptDrawing::default();
    let at = |shift: f32| {
        window.pass(
            &lanes,
            &view(1_000_000),
            Some((&kept, &1)),
            Place { shift, ..WHOLE },
        );
    };
    for shift in [0.0, 1.0, 2.0, 1.0, 0.0, 1.0] {
        at(shift);
    }
    let moving = kept.kept();
    at(1.0);
    assert!(
        moving.is_none() && kept.kept().is_some(),
        "tessellated while moving: {}",
        moving.is_some()
    );
}

/// What a pass of [`the_kept_tessellation_follows_each_of_its_inputs`] draws with.
struct Inputs<'a> {
    window: &'a Window,
    key: u32,
    lanes: &'a [Lane],
    view: View,
    place: Place,
}

/// BC-2976: the kept tessellation stays from pass to pass, and is made again when the key changes (with the lanes it
/// names) and when the plot's position or size, its clip rect, the range, the pixels per point, the opacity, the
/// theme or the tessellation options change. Debug builds compare a kept tessellation with a new one at each use
/// (`Kept::get`), so a geometry missing an input fails here: each case is drawn after inputs that differ from it in
/// that input alone, whose tessellation it would otherwise reuse (the plot's position: under the same clip rect).
#[test]
fn the_kept_tessellation_follows_each_of_its_inputs() {
    let lanes = mixed();
    let kept = KeptDrawing::<u32>::default();
    let tessellated = |i: &Inputs| {
        i.window
            .draw(i.lanes, &i.view, Some((&kept, &i.key)), i.place);
        kept.kept().expect("a kept tessellation")
    };
    let window = Window::new(SIZE, 1.0, egui::Theme::Dark);
    let base = base_of(&window, &lanes);
    let first = tessellated(&base);
    let again = tessellated(&base);
    assert!(Arc::ptr_eq(&first, &again), "kept from pass to pass");
    let mut other = lanes.clone();
    if let Some(s) = other.first_mut().and_then(|l| l.segments.first_mut()) {
        s.fill = Fill::Solid(Color32::from_rgb(200, 40, 40));
    }
    let narrower = Window::new(egui::vec2(900.0, 400.0), 1.0, egui::Theme::Dark);
    let finer = Window::new(SIZE, 1.25, egui::Theme::Dark);
    let light = Window::new(SIZE, 1.0, egui::Theme::Light);
    let no_feathering = Window::new(SIZE, 1.0, egui::Theme::Dark);
    no_feathering
        .ctx
        .tessellation_options_mut(|o| o.feathering = false);
    let under_cut = Place {
        clip: Some(cut()),
        ..WHOLE
    };
    let cases = [
        (
            "the key",
            base_of(&window, &lanes),
            Inputs {
                key: 2,
                lanes: &other,
                ..base_of(&window, &lanes)
            },
        ),
        (
            "the plot's position",
            Inputs {
                place: under_cut,
                ..base_of(&window, &lanes)
            },
            Inputs {
                place: Place {
                    shift: 3.0,
                    ..under_cut
                },
                ..base_of(&window, &lanes)
            },
        ),
        (
            "the plot's size",
            base_of(&window, &lanes),
            Inputs {
                window: &narrower,
                ..base_of(&window, &lanes)
            },
        ),
        (
            "the clip rect",
            base_of(&window, &lanes),
            Inputs {
                place: under_cut,
                ..base_of(&window, &lanes)
            },
        ),
        (
            "the range",
            base_of(&window, &lanes),
            Inputs {
                view: view(2_000_000),
                ..base_of(&window, &lanes)
            },
        ),
        (
            "the pixels per point",
            base_of(&window, &lanes),
            Inputs {
                window: &finer,
                ..base_of(&window, &lanes)
            },
        ),
        (
            "the opacity",
            base_of(&window, &lanes),
            Inputs {
                place: Place {
                    opacity: DIMMED_OPACITY,
                    ..WHOLE
                },
                ..base_of(&window, &lanes)
            },
        ),
        (
            "the theme",
            base_of(&window, &lanes),
            Inputs {
                window: &light,
                ..base_of(&window, &lanes)
            },
        ),
        (
            "the tessellation options",
            base_of(&window, &lanes),
            Inputs {
                window: &no_feathering,
                ..base_of(&window, &lanes)
            },
        ),
    ];
    for (what, before, after) in cases {
        let before = tessellated(&before);
        let after = tessellated(&after);
        assert!(
            !Arc::ptr_eq(&before, &after) && *before != *after,
            "{what} changes the tessellation"
        );
    }
}

/// The base inputs of [`the_kept_tessellation_follows_each_of_its_inputs`]: `lanes` in `window`, key 1, the whole
/// range, at the top of the window, whole and opaque.
fn base_of<'a>(window: &'a Window, lanes: &'a [Lane]) -> Inputs<'a> {
    Inputs {
        window,
        key: 1,
        lanes,
        view: view(1_000_000),
        place: WHOLE,
    }
}
