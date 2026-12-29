//! The key live values of a Components row (DEC-212): two or three values that say how the component is doing now,
//! by the rules of Now (LC-02). CPU, GPU, Memory, Frame timing, Storage and Network take them from Now's summary
//! tiles (`now::tiles`), so that both pages show the same figures, with their age and in the weak colour where the
//! tile shows them so (UIR-07: a value whose input is stale or estimated); the board, the cooling and the battery
//! have no tile and take their current values here, from the series their rows list. A value that is not there reads
//! as a dash; while the window shows no live values (DEC-119) the whole line is a dash.
//!
//! The page reads the tiles of Now's kept strip (`now::KeptStrip`, item 515), once per pass for all its rows: they
//! are built again when what they read changes (a second of data, a whole second of an age), not at each pass.

use crate::ui::app::NO_LIVE_VALUE;
use crate::ui::format::FormatProfile;
use crate::ui::model::{Domain, Model, SeriesInfo};
use crate::ui::widgets::tile::Tile;

/// The separator between two key values.
pub const SEP: &str = " \u{b7} ";

/// One key value: its text and whether it is drawn weak (not current, UIR-07).
pub type KeyValue = (String, bool);

/// The text of the key values joined by [`SEP`]: the line's accessible value and hover text.
pub fn joined(values: &[KeyValue]) -> String {
    values
        .iter()
        .map(|(t, _)| t.as_str())
        .collect::<Vec<_>>()
        .join(SEP)
}

/// The secondary line `name` of `tile`, if it has one, with its weak flag.
fn secondary<'a>(tile: &'a Tile, name: &str) -> Option<(&'a str, bool)> {
    tile.secondary
        .iter()
        .find(|s| s.name == name)
        .map(|s| (s.text.as_str(), s.weak))
}

/// The secondary line `name` of `tile` as a key value.
fn line(tile: Option<&Tile>, name: &str) -> Option<KeyValue> {
    tile.and_then(|t| secondary(t, name))
        .map(|(text, weak)| (text.to_owned(), weak))
}

/// The tile of `domain`.
fn tile(tiles: &[(Domain, Tile)], domain: Domain) -> Option<&Tile> {
    tiles.iter().find(|(d, _)| *d == domain).map(|(_, t)| t)
}

/// The headline of `tile` after `label` ("Load 68.9 %"), weak as the tile draws it; a dash without the tile.
fn headline(tile: Option<&Tile>, label: &str) -> KeyValue {
    let (value, weak) = tile.map_or_else(
        || (NO_LIVE_VALUE.to_owned(), false),
        |t| (t.value.clone(), t.value_weak),
    );
    if label.is_empty() {
        (value, weak)
    } else {
        (format!("{label} {value}"), weak)
    }
}

/// The highest recent value of the series `pick` accepts that a row of Components lists (named, connected,
/// collected), with its series.
fn highest(model: &Model, pick: impl Fn(&SeriesInfo) -> bool) -> Option<(&SeriesInfo, f64)> {
    model
        .series
        .values()
        .filter(|s| pick(s) && super::current(model, s) && !s.is_unnamed_board_input())
        .filter_map(|s| model.recent_value(s.id).map(|v| (s, v)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
}

/// Whether the row `title` shows a current value, in its key values or, once open, among its live values (`series`):
/// what tells "Partly read now" from "Not read now" in the reason of a Not checked row (review of item 623: a source's
/// state said "not read" beside a value, and "partly read" beside dashes). The Battery lists no live values; its charge
/// is its key value.
pub fn shows_a_value(model: &Model, title: &str, series: &[&SeriesInfo]) -> bool {
    series.iter().any(|s| super::current(model, s))
        || (title == "Battery" && highest(model, |s| s.metric() == "battery.charge").is_some())
}

/// "Highest 52.0 °C" of the series `pick` accepts; `None` without one.
fn highest_text(
    model: &Model,
    profile: &FormatProfile,
    label: &str,
    pick: impl Fn(&SeriesInfo) -> bool,
) -> Option<KeyValue> {
    highest(model, pick).map(|(s, v)| {
        (
            format!("{label} {}", profile.quantity(s.desc.unit, s.metric(), v)),
            false,
        )
    })
}

/// The key values of the row `title`, each with its weak flag, those of CPU, GPU, Memory, Frame timing, Storage and
/// Network read from `tiles`, the tiles of Now's strip for `model` and `profile` (`now::tiles`); `None` for a row
/// without live values (Display, OS, Other).
pub fn key_values(
    model: &Model,
    profile: &FormatProfile,
    title: &str,
    tiles: &[(Domain, Tile)],
) -> Option<Vec<KeyValue>> {
    let live = !matches!(title, "Display" | "OS" | "Other");
    if !live {
        return None;
    }
    let dash = || (NO_LIVE_VALUE.to_owned(), false);
    if !model.live_values_shown() {
        return Some(vec![dash()]);
    }
    let parts: Vec<KeyValue> = match title {
        "CPU" => {
            let t = tile(tiles, Domain::Cpu);
            let mut v = vec![headline(t, "Load")];
            match line(t, "Tctl") {
                Some(tctl) => v.push(tctl),
                None => v.extend(highest_text(model, profile, "Package", |s| {
                    s.metric() == "cpu.temp.package"
                })),
            }
            v
        }
        "GPU" => {
            let t = tile(tiles, Domain::Gpu);
            let mut v = vec![headline(t, "Load")];
            // The hotspot without its 15-minute maximum, which the row has no room for (its age, before the
            // maximum, stays).
            if let Some((hot, weak)) = line(t, "Hotspot") {
                let value = hot.split(" (max").next().unwrap_or(&hot).to_owned();
                v.push((value, weak));
            }
            v.extend(line(t, "VRAM"));
            v
        }
        "Memory" => {
            let t = tile(tiles, Domain::Memory);
            let mut v = vec![headline(t, "Used")];
            v.extend(line(t, "Commit"));
            v
        }
        "Frame timing" => {
            let t = tile(tiles, Domain::Frames);
            let mut v = vec![headline(t, "")];
            v.extend(line(t, "p99 frame time"));
            v
        }
        "Storage" => {
            let t = tile(tiles, Domain::Disk);
            // "Active time · <drive>": the value's name, without the drive (the row names the drives).
            let name = t
                .and_then(|t| secondary(t, "Drive"))
                .and_then(|(d, _)| d.split(" \u{b7} ").next())
                .unwrap_or("Busiest drive");
            let mut v = vec![headline(t, name)];
            v.extend(line(t, "Latency"));
            v
        }
        "Network" => {
            let t = tile(tiles, Domain::Network);
            vec![line(t, "Direction").unwrap_or_else(dash)]
        }
        "BIOS and board" => vec![
            highest_text(model, profile, "Hottest sensor", |s| {
                s.domain == Domain::Board && s.metric() == "board.temp"
            })
            .unwrap_or_else(|| (format!("Hottest sensor {NO_LIVE_VALUE}"), false)),
        ],
        "Cooling" => {
            let mut v: Vec<KeyValue> = Vec::new();
            v.extend(highest_text(model, profile, "Coolant", |s| {
                s.metric() == "cooler.temp.coolant"
            }));
            v.extend(highest_text(model, profile, "Fastest fan", |s| {
                matches!(s.metric(), "board.fan.speed" | "cooler.fan.speed")
            }));
            if v.is_empty() {
                v.push(dash());
            }
            v
        }
        "Battery" => vec![
            highest_text(model, profile, "Charge", |s| s.metric() == "battery.charge")
                .unwrap_or_else(|| (format!("Charge {NO_LIVE_VALUE}"), false)),
        ],
        _ => vec![dash()],
    };
    Some(parts)
}

#[cfg(test)]
#[path = "values_tests.rs"]
mod tests;
