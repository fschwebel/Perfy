//! What a pass of Now builds again (item 509, F9 of the performance hunt of 2026-12-20, P-F06 of the 0.2.4 audit): the
//! tiles and the power estimate are kept from one pass to the next and built again for a new second of data, at each
//! whole second of an age they may write, when a state of the clock changes (a value going stale) and when another
//! input changes; a pass that the pointer drives in between takes the kept ones. Over the gallery's synthetic desktop
//! (a 16-core CPU, two GPUs, three disks, two adapters, with its inventory), as `ui_pass_cost` measures it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[allow(dead_code)]
#[path = "../examples/gallery/machine.rs"]
mod machine;

use eframe::egui;
use perfy::ui::app::{App, AppConfig};
use perfy::ui::format::{FormatProfile, NumberStyle};
use perfy::ui::model::Model;
use perfy::ui::pages::now::{KeptStrip, Strip, power_summary, tiles};
use perfy::ui::power::{Asked, Grid};
use perfy::ui::prefs::{PowerSetting, Prefs, PsuChoice};
use perfy::ui::source::session::InlineFeed;
use perfy::ui::source::trace::TraceSource;
use perfy::ui::source::{ErrorKind, Event, SourceError};
use perfy::ui::tz::TimeZone;
use perfy_model::frame::GroupFrame;
use perfy_model::identity::SeriesId;
use perfy_model::time::{ManualClock, Timestamp};
use std::sync::Arc;

const SECOND: i64 = 1_000_000;

/// The gallery's model at the end of its live hour, and the frames of the hour's last minute, which [`Gallery::second`]
/// replays as the seconds after it.
struct Gallery {
    model: Model,
    cycle: Vec<GroupFrame>,
    /// Seconds replayed after the hour's end.
    played: i64,
}

/// The window over the gallery's live hour, on Now, its clock at the hour's end.
fn gallery_app() -> App {
    let source = TraceSource::new(machine::live_hour()).with_inventory(machine::inventory());
    App::new(AppConfig {
        feed: Box::new(InlineFeed::new(source)),
        clock: Arc::new(ManualClock::new(Timestamp::from_secs(machine::END_S))),
        zone: TimeZone::utc(),
        prefs_store: None,
        prefs: Prefs {
            theme: egui::ThemePreference::Dark,
            number_style: NumberStyle::Point,
        },
        local: Box::new(perfy::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    })
}

impl Gallery {
    fn new() -> Gallery {
        let trace = machine::live_hour();
        let end = machine::END_S * SECOND;
        let cycle: Vec<GroupFrame> = trace
            .frames
            .iter()
            .filter(|f| f.tick.micros() > end - 60 * SECOND)
            .cloned()
            .collect();
        let mut app = gallery_app();
        for _ in 0..8 {
            app.poll();
        }
        let model = app.model.clone();
        assert!(
            model.latest_tick.is_some() && model.inventory.is_some(),
            "the gallery's data arrived"
        );
        Gallery {
            model,
            cycle,
            played: 0,
        }
    }

    /// The latest tick, µs.
    fn latest(&self) -> i64 {
        self.model.latest_tick.expect("a tick").micros()
    }

    /// Applies the frames of one more second, as the collector sends them, with the clock at their tick.
    fn second(&mut self) {
        let end = machine::END_S * SECOND;
        let lo = end - 60 * SECOND + (self.played % 60) * SECOND;
        let shift = (self.played / 60 + 1) * 60 * SECOND;
        let frames: Vec<GroupFrame> = self
            .cycle
            .iter()
            .filter(|f| f.tick.micros() > lo && f.tick.micros() <= lo + SECOND)
            .map(|f| {
                let mut f = f.clone();
                f.tick = Timestamp::from_micros(f.tick.micros() + shift);
                f
            })
            .collect();
        assert!(!frames.is_empty(), "a second of data");
        for f in frames {
            self.model.apply(Event::Frame(f));
        }
        self.played += 1;
        let latest = self.latest();
        self.model.set_now(Timestamp::from_micros(latest));
    }
}

/// What a pass reads besides the model: the number format, the power settings and today's energy answer.
struct Inputs {
    profile: FormatProfile,
    setting: PowerSetting,
    today: Asked,
}

impl Inputs {
    fn new() -> Inputs {
        Inputs {
            profile: FormatProfile::with_style(NumberStyle::Point, TimeZone::utc()),
            setting: PowerSetting::default(),
            today: Asked::default(),
        }
    }

    /// The strip as `kept` gives it.
    fn kept(&self, kept: &KeptStrip, model: &Model) -> Arc<Strip> {
        kept.get(model, &self.profile, &self.setting, &self.today)
    }

    /// The strip built afresh.
    fn fresh(&self, model: &Model) -> Strip {
        Strip {
            tiles: tiles(model, &self.profile),
            power: power_summary(model, &self.profile, &self.setting, &self.today),
        }
    }
}

/// A pass that the pointer drives (240 a second here) shows the tiles built for the second of data: until the ages
/// written in whole seconds change, half a second after the gallery's whole-second ticks, every pass takes the kept
/// strip; the next second of data builds it again, with the new values and the power estimate of that second.
#[test]
fn a_pass_without_new_data_takes_the_kept_tiles_and_a_new_second_builds_them_again() {
    let mut g = Gallery::new();
    let inputs = Inputs::new();
    let kept = KeptStrip::default();
    g.second();
    let start = g.latest();
    let first = inputs.kept(&kept, &g.model);
    assert!(*first == inputs.fresh(&g.model));
    for pass in 1..120 {
        // 4.17 ms apart: 240 passes a second, under half a second.
        g.model
            .set_now(Timestamp::from_micros(start + pass * 4_166));
        let again = inputs.kept(&kept, &g.model);
        assert!(
            Arc::ptr_eq(&first, &again),
            "pass {pass} built the strip again"
        );
    }
    g.second();
    let next = inputs.kept(&kept, &g.model);
    assert!(
        !Arc::ptr_eq(&first, &next),
        "a new second of data builds the strip again"
    );
    assert!(*next == inputs.fresh(&g.model));
    assert_ne!(
        first.power.sparkline.last(),
        next.power.sparkline.last(),
        "the power estimate of the new second"
    );
    assert_ne!(first.tiles, next.tiles, "the values of the new second");
}

/// BC-2976: with no new data, the kept strip is the strip built afresh at every reading of the clock, 37 ms apart over
/// 12 s: while every value is current, as each one goes stale (2.5 of its periods without a sample) and as each age
/// it writes passes a whole second; and it is built again only for those changes, not at every pass.
#[test]
fn the_kept_tiles_equal_fresh_ones_at_every_reading_of_the_clock() {
    let mut g = Gallery::new();
    let inputs = Inputs::new();
    let kept = KeptStrip::default();
    g.second();
    let start = g.latest();
    let mut builds = 0;
    let mut previous: Option<Arc<Strip>> = None;
    let passes = 12 * SECOND / 37_000;
    for pass in 0..passes {
        g.model
            .set_now(Timestamp::from_micros(start + pass * 37_000));
        let strip = inputs.kept(&kept, &g.model);
        assert!(
            *strip == inputs.fresh(&g.model),
            "pass {pass} at +{} µs",
            pass * 37_000
        );
        if previous.as_ref().is_none_or(|p| !Arc::ptr_eq(p, &strip)) {
            builds += 1;
        }
        previous = Some(strip);
    }
    let stale = previous.expect("a strip");
    assert!(
        stale.tiles.iter().any(|(_, t)| t.value.contains("old")),
        "a value went stale: {:?}",
        stale
            .tiles
            .iter()
            .map(|(_, t)| &t.value)
            .collect::<Vec<_>>()
    );
    // The gallery's samples and its connection are on whole seconds: one change of the written ages a second, and a
    // few changes of state (the values going stale, the end of the connection's first seconds); 15 on 2026-12-20.
    assert!(builds <= 24, "{builds} builds for {passes} passes");
}

/// BC-2976: every input of the strip builds it again, to what a fresh build gives: the number format, the power
/// supply, today's energy answer, the records of the tiles' tops, the inventory, the status, the catalogue and the
/// loss of the connection.
#[test]
fn each_input_of_the_tiles_builds_them_again() {
    let mut g = Gallery::new();
    let mut inputs = Inputs::new();
    let kept = KeptStrip::default();
    g.second();
    let mut last = inputs.kept(&kept, &g.model);
    let mut check = |what: &str, model: &Model, inputs: &Inputs| {
        let strip = inputs.kept(&kept, model);
        assert!(
            !Arc::ptr_eq(&last, &strip),
            "{what}: the kept strip was shown"
        );
        assert!(*strip == inputs.fresh(model), "{what}");
        last = strip;
    };
    inputs.profile = FormatProfile::with_style(NumberStyle::Comma, TimeZone::utc());
    check("the number format", &g.model, &inputs);
    inputs.setting.psu = PsuChoice::Certified {
        certification: perfy_model::power::Certification::Plus80(perfy_model::power::Tier::Gold),
        rated_w: 850,
    };
    check("the power supply", &g.model, &inputs);
    let t = Timestamp::from_micros(g.latest());
    let key = (
        Grid::of(Timestamp::from_micros(g.latest() - 3600 * SECOND), t, 64),
        vec![SeriesId(1)],
    );
    inputs.today.sent(7, key.clone(), key.0);
    let refused = Err(SourceError {
        kind: ErrorKind::Unsupported,
        detail: "refused".to_owned(),
        os_code: None,
        attempts: 0,
        server_code: None,
    });
    assert!(inputs.today.accept(7, &refused));
    check("today's energy answer", &g.model, &inputs);
    let query = perfy::ui::pages::now::tops::query(&g.model).expect("a records query");
    let records = perfy_wire::records::Records {
        groups: query
            .groups
            .iter()
            .map(|_| perfy_wire::records::GroupRecord {
                since: None,
                record: Some(perfy_wire::records::MinuteRecord { at: t, mean: 1.0e9 }),
            })
            .collect(),
    };
    g.model.apply(Event::Records {
        query,
        result: Ok(records),
    });
    check("the records", &g.model, &inputs);
    let mut inventory = machine::inventory();
    inventory
        .items
        .retain(|i| !i.key.as_str().starts_with("memory."));
    g.model.apply(Event::Inventory(Some(inventory)));
    check("the inventory", &g.model, &inputs);
    let mut status = (*g.model.status).clone().expect("a status");
    status.no_agent_in_session = !status.no_agent_in_session;
    g.model.apply(Event::Status(status));
    check("the status", &g.model, &inputs);
    if let Some(s) = g.model.series.values_mut().next() {
        s.entity_label.push_str(" renamed");
    }
    check("the catalogue", &g.model, &inputs);
    g.model.apply(Event::Disconnected {
        error: SourceError {
            kind: ErrorKind::Unsupported,
            detail: "gone".to_owned(),
            os_code: None,
            attempts: 0,
            server_code: None,
        },
        retry_in: std::time::Duration::from_secs(5),
    });
    check("the loss of the connection", &g.model, &inputs);
}
