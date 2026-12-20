//! Item 312 (BC-175): lanes drawn from the tessellation a caller keeps between passes ([`KeptDrawing`]) give the
//! window the primitives of the shapes drawn one by one, vertex for vertex; a lane of runs adds one shape to a pass
//! whatever their number; and the kept tessellation follows each input of its key and geometry (BC-2976).

use super::*;
use eframe::egui::epaint::Primitive;

/// The window of these tests, in points.
const SIZE: egui::Vec2 = egui::vec2(1000.0, 400.0);

/// A window of `size` points at `ppp` pixels per point, in `theme`.
struct Window {
    ctx: egui::Context,
    input: egui::RawInput,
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

    /// Two passes drawing `lanes` over `view` (inside the clip rect `clip` when given), from the tessellation kept in
    /// `kept` under its key when given; the second pass.
    fn draw(
        &self,
        lanes: &[Lane],
        view: &View,
        kept: Option<(&KeptDrawing<u32>, &u32)>,
        clip: Option<Rect>,
    ) -> Pass {
        let pass = || {
            let mut out = self.ctx.run_ui(self.input.clone(), |ui| {
                if let Some(clip) = clip {
                    ui.set_clip_rect(clip);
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
        };
        pass();
        pass()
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

/// Item 312: the lanes drawn from the kept tessellation give the window the primitives that the shapes drawn one by
/// one give (the same clip rects, vertices, indices and colours), at 100, 125 and 150 % in both themes, the plot whole
/// and inside a clip rect that cuts it.
#[test]
fn the_kept_tessellation_draws_what_the_shapes_draw() {
    let lanes = mixed();
    let cut = Rect::from_min_max(Pos2::new(330.0, 30.0), Pos2::new(720.5, 75.3));
    let mut differences = Vec::new();
    for ppp in [1.0, 1.25, 1.5] {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            for clip in [None, Some(cut)] {
                let kept = KeptDrawing::default();
                let one_by_one =
                    Window::new(SIZE, ppp, theme).draw(&lanes, &view(1_000_000), None, clip);
                let from_kept = Window::new(SIZE, ppp, theme).draw(
                    &lanes,
                    &view(1_000_000),
                    Some((&kept, &1)),
                    clip,
                );
                assert!(kept.kept().is_some(), "drawn from the kept tessellation");
                if let Some(d) = difference(&one_by_one.0, &from_kept.0) {
                    let light = theme == egui::Theme::Light;
                    let cut = clip.is_some();
                    differences.push(format!("{ppp}, light {light}, cut {cut}: {d}"));
                }
            }
        }
    }
    assert!(differences.is_empty(), "{differences:#?}");
}

/// BC-175: with the kept tessellation, a lane of runs adds as many shapes to a pass over 4 096 runs as over 8 (before
/// item 312, one shape per run).
#[test]
fn the_shapes_of_a_pass_do_not_grow_with_the_runs() {
    let shapes = |runs: i64| {
        let lane = Lane {
            name: "Workload".to_owned(),
            segments: (0..runs)
                .map(|i| {
                    let c = Color32::from_rgb(40, 90, 200).gamma_multiply(if i % 2 == 0 {
                        1.0
                    } else {
                        0.5
                    });
                    segment(i * 200, (i + 1) * 200, Fill::Solid(c), Some("Gaming"))
                })
                .collect(),
            ..Lane::default()
        };
        let kept = KeptDrawing::default();
        Window::new(SIZE, 1.0, egui::Theme::Dark)
            .draw(&[lane], &view(1_000_000), Some((&kept, &1)), None)
            .1
    };
    assert_eq!(shapes(4_096), shapes(8));
}

/// Item 312: a lane is one mesh, cut after each hatch, whose lines are a mesh of their own (they keep their clip
/// rect), and after each segment wide enough for a text (laid out at each pass): the narrow runs and their two texts
/// are 2 meshes, the 151 hatches between solid runs 303, the outlines and marks 1, the runs across the range's ends (a
/// text, then a hatch) 3, and the empty lane none.
#[test]
fn a_lane_is_one_mesh_cut_at_each_hatch_and_text() {
    let kept = KeptDrawing::default();
    Window::new(SIZE, 1.0, egui::Theme::Dark).draw(
        &mixed(),
        &view(1_000_000),
        Some((&kept, &1)),
        None,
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
    window.draw(&lanes, &view(1_000_000), Some((&kept, &1)), None);
    let former = kept.kept().expect("a kept tessellation");
    window.draw(&lanes, &view(1_000_000), Some((&kept, &2)), None);
    assert_eq!(Arc::strong_count(&former), 1);
}

/// What a pass of [`the_kept_tessellation_follows_each_of_its_inputs`] draws with.
struct Inputs<'a> {
    window: &'a Window,
    key: u32,
    lanes: &'a [Lane],
    view: View,
    clip: Option<Rect>,
}

/// BC-2976: the kept tessellation stays from pass to pass, and is made again when the key changes (with the lanes it
/// names) and when the plot's size, its clip rect, the range, the pixels per point, the theme or the tessellation
/// options change. Debug builds compare a kept tessellation with a new one at each use (`Kept::get`), so a geometry
/// missing an input fails here: each case is drawn after the base inputs, whose tessellation it would otherwise reuse.
#[test]
fn the_kept_tessellation_follows_each_of_its_inputs() {
    let lanes = mixed();
    let kept = KeptDrawing::<u32>::default();
    let tessellated = |i: &Inputs| {
        i.window
            .draw(i.lanes, &i.view, Some((&kept, &i.key)), i.clip);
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
    let cut = Rect::from_min_max(Pos2::new(330.0, 30.0), Pos2::new(720.5, 75.3));
    let cases = [
        (
            "the key",
            Inputs {
                key: 2,
                lanes: &other,
                ..base_of(&window, &lanes)
            },
        ),
        (
            "the size",
            Inputs {
                window: &narrower,
                ..base_of(&window, &lanes)
            },
        ),
        (
            "the clip rect",
            Inputs {
                clip: Some(cut),
                ..base_of(&window, &lanes)
            },
        ),
        (
            "the range",
            Inputs {
                view: view(2_000_000),
                ..base_of(&window, &lanes)
            },
        ),
        (
            "the pixels per point",
            Inputs {
                window: &finer,
                ..base_of(&window, &lanes)
            },
        ),
        (
            "the theme",
            Inputs {
                window: &light,
                ..base_of(&window, &lanes)
            },
        ),
        (
            "the tessellation options",
            Inputs {
                window: &no_feathering,
                ..base_of(&window, &lanes)
            },
        ),
    ];
    for (what, inputs) in cases {
        let before = tessellated(&base);
        let after = tessellated(&inputs);
        assert!(
            !Arc::ptr_eq(&before, &after) && *before != *after,
            "{what} changes the tessellation"
        );
    }
}

/// The base inputs of [`the_kept_tessellation_follows_each_of_its_inputs`]: `lanes` in `window`, key 1, the whole
/// range, no clip rect.
fn base_of<'a>(window: &'a Window, lanes: &'a [Lane]) -> Inputs<'a> {
    Inputs {
        window,
        key: 1,
        lanes,
        view: view(1_000_000),
        clip: None,
    }
}
