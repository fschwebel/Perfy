//! The "Power (estimated)" tile of Now's summary strip (DEC-144, sensors.md §17), after Network: the estimated wall
//! power of the whole PC from the CPU and graphics card power, the rest-of-PC allowance and the power supply's
//! efficiency, as the headline (the mean of the last 5 s, DEC-145; this second's estimate in the hover text); the DC split (CPU, graphics card, rest of the PC), today's energy (and its
//! cost with a price set) and the 15-minute sparkline of the estimate below it. Not set in Settings, the estimate
//! assumes a supply (DEC-199: 750 W 80 PLUS Gold, or a laptop's adapter), a line names it and another points to
//! Settings, Power supply; a missing input is named, never guessed: in a few words on the tile, in full in the hover
//! text (item 620). The
//! efficiency used is in the hover text. Today's energy is derived from the stored inputs' column means
//! (`QuerySeriesMeans`, asked by [`ask_today`] only while a power supply is set).

use super::strip::with_sparkline;
use crate::ui::app::App;
use crate::ui::format::{FormatProfile, with_unit};
use crate::ui::model::Model;
use crate::ui::power::{self, Asked, Sources};
use crate::ui::prefs::PowerSetting;
use crate::ui::source::Command;
use crate::ui::widgets::tile::{Secondary, Tile};
use perfy_model::power::{Bound, Estimate, Psu};
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;

/// The tile's title.
pub const TITLE: &str = "Power (estimated)";

/// The hint line while no power supply is set (item 220): the estimate assumes one, the tile shows its headline with
/// this line only (the split and the assumed supply in the hover text), as short as before, and its click opens
/// Settings, Power supply. Without an estimate the hint is in the hover text, after the reason (item 620).
pub const NOT_SET_HINT: &str = "Choose your power supply in Settings";

/// The headline while an input is missing; the line under it ([`REASON`]) names it.
pub const NO_ESTIMATE: &str = "No estimate";

/// The name of the line under [`NO_ESTIMATE`]: why, in a few words on one line (`power::short_reason`, item 620).
pub const REASON: &str = "Reason";

/// The click target of the tile while no power supply is set, and once it is: Measurements, on its estimated wall
/// power chart, added when the page has none (DEC-214), named by the chart's title (`pages::history::POWER_TITLE`).
pub const OPEN_SETTINGS: &str = "Open Settings, Power supply";
pub const OPEN_HISTORY: &str = "Open Measurements, Estimated wall power (whole PC)";

const DASH: &str = "\u{2013}";

/// The efficiency line's notes while most of the last 15 minutes were below the curve's lowest point, or above the
/// rated power.
pub const BELOW_NOTE: &str = "; for most of the last 15\u{a0}min the load was below the curve's lowest point, where \
                              the supply is less efficient, so the estimate is low";
pub const ABOVE_NOTE: &str =
    "; for most of the last 15\u{a0}min the load was above the rated power";

/// What the headline is (DEC-145, [`power::LIVE_MEAN_US`]).
pub const MEAN_WORDS: &str = "the mean of the last 5\u{a0}s";

/// The rest of the PC's activity against the allowance of this kind of PC: DEC-145's allowance rises with the load
/// between its idle and its load figures. Item 447: the desktop's 40 and 60 W were the bounds on a laptop too,
/// whose rest is 4 to 10 W, so it always read "idle".
pub fn rest_activity(rest_w: f64, allowance: perfy_model::power::Allowance) -> &'static str {
    if rest_w <= allowance.idle_w {
        "idle"
    } else if rest_w >= allowance.load_w {
        "under load"
    } else {
        "light load"
    }
}

/// The DC split: "DC load 460 W: CPU 120 W, graphics card 280 W, rest of the PC 60 W (under load)"; the parts are
/// rounded so that they add up to the DC load shown (LD-06, `power::whole_parts`).
pub fn split_text(
    p: &FormatProfile,
    e: &Estimate,
    s: &Sources,
    allowance: perfy_model::power::Allowance,
) -> String {
    let [cpu_w, gpu_w, rest_w] = match power::whole_parts(&[e.cpu_w, e.gpu_w, e.rest_w])[..] {
        [c, g, r] => [c, g, r],
        _ => [e.cpu_w, e.gpu_w, e.rest_w],
    };
    let mut parts = vec![format!("CPU {}", power::watts(p, cpu_w))];
    match s.cards.len() {
        0 => {}
        1 => parts.push(format!("graphics card {}", power::watts(p, gpu_w))),
        n => parts.push(format!("{n} graphics cards {}", power::watts(p, gpu_w))),
    }
    let activity = rest_activity(e.rest_w, allowance);
    parts.push(format!(
        "rest of the PC {} ({activity})",
        power::watts(p, rest_w)
    ));
    format!("DC load {}: {}", power::watts(p, e.dc_w), parts.join(", "))
}

/// "Efficiency 95.7 % at 46 % of 1000 W (80 PLUS Titanium)", with a note when the load of most of the
/// last 15 minutes was outside the curve's points (`side`, [`power::ring_bound`], N6 F8: the latest tick's side
/// would come and go every second around the lowest point). `since`: where the window's rings start while they hold
/// less than 15 minutes (`Model::ring_start`, LD-03), which the note names instead.
pub fn efficiency_text(
    p: &FormatProfile,
    e: &Estimate,
    psu: &Psu,
    (side, since): (Bound, Option<Timestamp>),
) -> String {
    let rated = psu.rated_w();
    let load = if rated > 0.0 { e.dc_w / rated } else { 0.0 };
    let name = psu.label();
    let mut text = format!(
        "Efficiency {} at {} of {} ({name})",
        with_unit(&p.number(e.efficiency.value * 100.0, 1), "%"),
        with_unit(&p.number((load * 100.0).clamp(0.0, 1e6), 0), "%"),
        power::watts(p, rated)
    );
    let note = match side {
        Bound::Inside => return text,
        Bound::BelowFirst => BELOW_NOTE,
        Bound::AboveLast => ABOVE_NOTE,
    };
    match since {
        Some(t) => text.push_str(&note.replace(
            "the last 15\u{a0}min",
            &format!("the time since {}", p.time(t)),
        )),
        None => text.push_str(note),
    }
    text
}

/// The name of the tile's line naming a processor left out of the estimate (#185).
pub const LEFT_OUT: &str = "Left out";

/// "The CPU power of processor 2 has no value; the estimate leaves it out" (#185).
fn left_out_sentence(reason: &str) -> String {
    capitalised(&format!("{reason}; the estimate leaves it out"))
}

/// `text` with its first letter in upper case.
fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The reason of a missing input as a sentence: "The board power of AMD Radeon RX 9070 has no value".
fn reason_sentence(m: perfy_model::power::Missing, s: &Sources) -> String {
    capitalised(&power::missing_reason(m, s))
}

/// Asks the store for the inputs of the local day so far, while a power supply is set and the collector is
/// connected; again only when the day's columns or the inputs change (every 120 s at most).
pub(super) fn ask_today(app: &mut App) {
    // Item 220: an assumed supply shows no energy today (the tile keeps the short form until one is chosen).
    if app.power_setting().psu.psu().is_none() || !app.model.is_connected() {
        return;
    }
    let Some(base) = power::today_grid(&app.profile, app.model.latest_tick) else {
        return;
    };
    // N6 F3: wider columns once the store answered from a coarser tier.
    let floor = app.now_power.floor_us(&base);
    let grid =
        power::today_grid_at_least(&app.profile, app.model.latest_tick, floor).unwrap_or(base);
    let ids = power::sources(&app.model).all_ids();
    if ids.is_empty() {
        return;
    }
    let key = (grid, ids);
    if app.now_power.wants(&key) {
        let request = app.request_id();
        let query = grid.query(&key.1);
        app.now_power.sent(request, key, base);
        app.send(Command::QueryMeans { request, query });
    }
}

/// "Today 3.21 kWh, about 0.99 EUR", or why there is no figure yet.
fn today_text(
    model: &Model,
    p: &FormatProfile,
    setting: &PowerSetting,
    psu: &Psu,
    s: &Sources,
    asked: &Asked,
) -> String {
    let (Some(latest), Some(((grid, _), answer))) = (model.latest_tick, asked.answer()) else {
        return "Today: loading".to_owned();
    };
    if answer.is_err() {
        return "Today: not available".to_owned();
    }
    // An answer from before midnight is not today's.
    let last_column = Timestamp::from_micros(grid.to().micros().saturating_sub(1));
    if p.date(last_column) != p.date(latest) {
        return "Today: loading".to_owned();
    }
    match power::today_energy(p, latest, psu, s, grid, answer) {
        Some(e) if power::approximate(answer) => format!(
            "Today {} ({})",
            power::energy_and_cost(p, &e, setting),
            power::APPROXIMATE
        ),
        Some(e) => format!("Today {}", power::energy_and_cost(p, &e, setting)),
        None => "Today: no estimate".to_owned(),
    }
}

/// The tile. `today` is the answer [`ask_today`] asked for.
pub fn tile(model: &Model, profile: &FormatProfile, setting: &PowerSetting, today: &Asked) -> Tile {
    tile_with(model, profile, setting, today, None)
}

/// [`tile`], its ring of estimates taken from `kept` where their inputs did not change (item 509), else computed.
pub(super) fn tile_with(
    model: &Model,
    profile: &FormatProfile,
    setting: &PowerSetting,
    today: &Asked,
    kept: Option<&power::KeptEstimates>,
) -> Tile {
    let mut t = Tile {
        title: TITLE.to_owned(),
        value: DASH.to_owned(),
        stale: !model.is_connected(),
        ..Tile::default()
    };
    // Item 220: without a power supply chosen in Settings the estimate assumes one, says so, and the tile opens
    // Settings, Power supply (its hint line says where to choose it).
    let supply = power::supply(&setting.psu, model);
    let psu = supply.psu;
    t.open = Some(
        if supply.assumed {
            OPEN_SETTINGS
        } else {
            OPEN_HISTORY
        }
        .to_owned(),
    );
    let s = power::sources(model);
    let estimates = match kept {
        Some(kept) => kept.get(model, &psu, &s),
        None => power::ring_estimates(model, &psu, &s),
    };
    let ring: Vec<(i64, f64)> = estimates.iter().map(|(t, e)| (*t, e.wall_w)).collect();
    // DEC-119: while disconnected no value looks current; the shell's banner says why. The sparkline, dated
    // history, stays (drawn weak).
    if model.live_values_shown() && model.waiting_for_data() {
        // LC-15: a connection just made has no current value yet: the tile reads as the others do (a dash for each
        // value) and keeps the lines it has with values, so that the row and the page below do not move; it is not
        // "No estimate" with a reason about a CPU power that is only not there yet.
        t.secondary
            .push(Secondary::new("CPU", format!("CPU {DASH}")));
        match s.cards.len() {
            0 => {}
            1 => t
                .secondary
                .push(Secondary::new("Graphics card", format!("Graphics {DASH}"))),
            n => t
                .secondary
                .push(Secondary::new("Graphics card", format!("{n} cards {DASH}"))),
        }
        t.secondary.push(Secondary::new(
            "Rest of the PC",
            format!("Rest of PC {DASH}"),
        ));
        t.secondary.push(Secondary::new(
            "Power supply loss",
            format!("PSU loss {DASH}"),
        ));
        t.secondary.push(
            Secondary::new(
                "Energy today",
                today_text(model, profile, setting, &psu, &s, today),
            )
            .lines(2),
        );
    } else if model.live_values_shown() {
        match power::live(model, &psu, &s) {
            Ok(now) => {
                // DEC-145: the headline and its split are the mean of the last 5 s; this second's in the hover.
                let e = power::recent_mean(&estimates).unwrap_or(now);
                let w = |v: f64| power::watts(profile, v);
                t.value = w(e.wall_w);
                // LD-06: the lines are rounded so that they add up to the headline (largest remainder).
                let loss_w = (e.wall_w - e.dc_w).max(0.0);
                let [cpu_w, gpu_w, rest_w, loss_w] =
                    match power::whole_parts(&[e.cpu_w, e.gpu_w, e.rest_w, loss_w])[..] {
                        [c, g, r, l] => [c, g, r, l],
                        _ => [e.cpu_w, e.gpu_w, e.rest_w, loss_w],
                    };
                t.secondary
                    .push(Secondary::new("CPU", format!("CPU {}", w(cpu_w))));
                match s.cards.len() {
                    0 => {}
                    1 => t.secondary.push(Secondary::new(
                        "Graphics card",
                        format!("Graphics {}", w(gpu_w)),
                    )),
                    n => t.secondary.push(Secondary::new(
                        "Graphics card",
                        format!("{n} cards {}", w(gpu_w)),
                    )),
                }
                t.secondary.push(Secondary::new(
                    "Rest of the PC",
                    format!("Rest of PC {}", w(rest_w)),
                ));
                // LC-11: the split is the DC load of the parts and the headline the wall power, so that the lines sum
                // to the headline the supply's loss is a line of its own.
                t.secondary.push(Secondary::new(
                    "Power supply loss",
                    format!("PSU loss {}", w(loss_w)),
                ));
                // #185: a processor without a CPU power value is left out of the estimate, and named.
                let left_out = power::left_out_reason(&power::live_cpu(model, &s).1)
                    .map(|reason| left_out_sentence(&reason));
                if let Some(text) = &left_out {
                    t.secondary
                        .push(Secondary::sentence(LEFT_OUT, text.clone()));
                }
                t.secondary.push(
                    Secondary::new(
                        "Energy today",
                        today_text(model, profile, setting, &psu, &s, today),
                    )
                    .lines(2),
                );
                t.hover = Some(format!(
                    "Wall power, {}: {MEAN_WORDS}.\n{}\nThis second: {} at the wall; {}\n{}",
                    power::ESTIMATED,
                    split_text(profile, &e, &s, psu.allowance()),
                    w(now.wall_w),
                    split_text(profile, &now, &s, psu.allowance()),
                    efficiency_text(
                        profile,
                        &now,
                        &psu,
                        (power::ring_bound(&estimates), model.ring_start())
                    )
                ));
                if let (Some(hover), Some(text)) = (t.hover.as_mut(), left_out) {
                    hover.push_str(&format!("\n{text}."));
                }
            }
            Err(m) => {
                // Item 620 (A-03): the reason in a few words on one line, also while no supply is chosen (choosing
                // one gives no estimate before the input is there); the full sentence, with the card's name and
                // what it needs, in the hover text.
                t.value = NO_ESTIMATE.to_owned();
                let no_agent = model
                    .status
                    .as_ref()
                    .is_some_and(|st| st.no_agent_in_session);
                t.secondary
                    .push(Secondary::new(REASON, power::short_reason(m, &s, no_agent)));
                t.hover = Some(format!("{}.", reason_sentence(m, &s)));
            }
        }
    }
    let refused = t.value == NO_ESTIMATE;
    if supply.assumed && refused {
        // Item 620: the reason line stays; the hint goes to the hover text after the reason, as choosing a supply
        // helps only once the missing input is there.
        t.hover = Some(match t.hover.take() {
            Some(h) => format!("{h}\n{NOT_SET_HINT}."),
            None => format!("{NOT_SET_HINT}."),
        });
    } else if supply.assumed {
        // Item 220: the headline and the hint only, so that the tile is as short as before an estimate was shown
        // without a supply; the split and a processor left out are in the hover text already, and the assumed
        // supply is named before them.
        t.secondary = vec![Secondary::new("Hint", NOT_SET_HINT)];
        let assumed = power::assumed_text(profile, &psu);
        t.hover = Some(match t.hover.take() {
            Some(h) => format!("{assumed}.\n{h}"),
            None => format!("{assumed}."),
        });
    }
    // Item 623 (A-13): a tile that refuses the estimate shows no top either: the record would be an estimate from
    // the inputs it has (the CPU's power alone, without the graphics card's), which the tile refuses.
    let t = with_sparkline(t, (model, profile), Unit::Watt, "power.wall", ring, None);
    if refused {
        return t;
    }
    // DEC-251: the top is the highest 1-minute mean of the CPU and graphics power since they last changed.
    super::tops::power(t, model, profile, &psu)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Item 447 (BC-3256): a laptop's rest of the PC is idle, light or under load against the laptop allowance (4 and
    /// 10 W), not the desktop's 40 and 60 W, under which 10 W always read "idle".
    #[test]
    fn the_rest_of_a_laptop_is_judged_against_the_laptop_allowance() {
        use perfy_model::power::{DESKTOP, LAPTOP};
        let laptop: Vec<&str> = [3.0, 7.0, 10.0]
            .into_iter()
            .map(|w| rest_activity(w, LAPTOP))
            .collect();
        assert_eq!(laptop, ["idle", "light load", "under load"]);
        let desktop: Vec<&str> = [10.0, 50.0, 60.0]
            .into_iter()
            .map(|w| rest_activity(w, DESKTOP))
            .collect();
        assert_eq!(desktop, ["idle", "light load", "under load"]);
    }

    /// DEC-214, BC-2965: once a power supply is set, the click target names the Measurements chart the click opens
    /// on by its title; it named the former "Power (estimated)" section, which the chart replaced.
    #[test]
    fn the_click_target_names_the_chart_it_opens() {
        assert_eq!(
            OPEN_HISTORY,
            format!(
                "Open Measurements, {}",
                crate::ui::pages::history::POWER_TITLE
            )
        );
    }
}
