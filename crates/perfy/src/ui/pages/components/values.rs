//! The key live values of a Components row (DEC-212): two or three values that say how the component is doing now,
//! by the rules of Now (LC-02). CPU, GPU, Memory, Frame timing, Storage and Network take them from Now's summary
//! tiles (`now::tiles`), so that both pages show the same figures; the board, the cooling and the battery have no
//! tile and take their values here, from the series their rows list. A value that is not there reads as a dash; while
//! the window shows no live values (DEC-119) the whole line is a dash.

use crate::ui::app::NO_LIVE_VALUE;
use crate::ui::format::FormatProfile;
use crate::ui::model::{Domain, Model, SeriesInfo};
use crate::ui::pages::now;
use crate::ui::widgets::tile::Tile;

/// The separator between two key values.
const SEP: &str = " \u{b7} ";

/// The text of the secondary line `name` of `tile`, if it has one.
fn secondary<'a>(tile: &'a Tile, name: &str) -> Option<&'a str> {
    tile.secondary
        .iter()
        .find(|s| s.name == name)
        .map(|s| s.text.as_str())
}

/// The tile of `domain`.
fn tile(tiles: &[(Domain, Tile)], domain: Domain) -> Option<&Tile> {
    tiles.iter().find(|(d, _)| *d == domain).map(|(_, t)| t)
}

/// The highest recent value of the series `pick` accepts that a row of Components lists (named, connected,
/// collected), with its series.
fn highest(model: &Model, pick: impl Fn(&SeriesInfo) -> bool) -> Option<(&SeriesInfo, f64)> {
    model
        .series
        .values()
        .filter(|s| pick(s) && super::shown(model, s) && !s.is_unnamed_board_input())
        .filter_map(|s| {
            model
                .recent_value(s.id)
                .filter(|v| v.is_finite())
                .map(|v| (s, v))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
}

/// "Highest 52.0 °C" of the series `pick` accepts; `None` without one.
fn highest_text(
    model: &Model,
    profile: &FormatProfile,
    label: &str,
    pick: impl Fn(&SeriesInfo) -> bool,
) -> Option<String> {
    highest(model, pick)
        .map(|(s, v)| format!("{label} {}", profile.quantity(s.desc.unit, s.metric(), v)))
}

/// The key values of the row `title`, joined; `None` for a row without live values (Display, OS, Other).
pub fn key_values(model: &Model, profile: &FormatProfile, title: &str) -> Option<String> {
    let live = !matches!(title, "Display" | "OS" | "Other");
    if !live {
        return None;
    }
    if !model.live_values_shown() {
        return Some(NO_LIVE_VALUE.to_owned());
    }
    let tiles = now::tiles(model, profile);
    let dash = || NO_LIVE_VALUE.to_owned();
    let parts: Vec<String> = match title {
        "CPU" => {
            let t = tile(&tiles, Domain::Cpu);
            let load = t.map_or_else(dash, |t| t.value.clone());
            let mut v = vec![format!("Load {load}")];
            match t.and_then(|t| secondary(t, "Tctl")) {
                Some(tctl) => v.push(tctl.to_owned()),
                None => v.extend(highest_text(model, profile, "Package", |s| {
                    s.metric() == "cpu.temp.package"
                })),
            }
            v
        }
        "GPU" => {
            let t = tile(&tiles, Domain::Gpu);
            let mut v = vec![format!("Load {}", t.map_or_else(dash, |t| t.value.clone()))];
            // The hotspot without its 15-minute maximum, which the row has no room for.
            if let Some(hot) = t.and_then(|t| secondary(t, "Hotspot")) {
                v.push(hot.split(" (max").next().unwrap_or(hot).to_owned());
            }
            v.extend(t.and_then(|t| secondary(t, "VRAM")).map(str::to_owned));
            v
        }
        "Memory" => {
            let t = tile(&tiles, Domain::Memory);
            let mut v = vec![format!("Used {}", t.map_or_else(dash, |t| t.value.clone()))];
            v.extend(t.and_then(|t| secondary(t, "Commit")).map(str::to_owned));
            v
        }
        "Frame timing" => {
            let t = tile(&tiles, Domain::Frames);
            let mut v = vec![t.map_or_else(dash, |t| t.value.clone())];
            v.extend(
                t.and_then(|t| secondary(t, "p99 frame time"))
                    .map(str::to_owned),
            );
            v
        }
        "Storage" => {
            let t = tile(&tiles, Domain::Disk);
            let value = t.map_or_else(dash, |t| t.value.clone());
            // "Active time · <drive>": the value's name, without the drive (the row names the drives).
            let name = t
                .and_then(|t| secondary(t, "Drive"))
                .and_then(|d| d.split(" \u{b7} ").next())
                .unwrap_or("Busiest drive");
            let mut v = vec![format!("{name} {value}")];
            v.extend(t.and_then(|t| secondary(t, "Latency")).map(str::to_owned));
            v
        }
        "Network" => {
            let t = tile(&tiles, Domain::Network);
            vec![
                t.and_then(|t| secondary(t, "Direction"))
                    .map_or_else(dash, str::to_owned),
            ]
        }
        "BIOS and board" => vec![
            highest_text(model, profile, "Hottest sensor", |s| {
                s.domain == Domain::Board && s.metric() == "board.temp"
            })
            .unwrap_or_else(|| format!("Hottest sensor {}", dash())),
        ],
        "Cooling" => {
            let mut v: Vec<String> = Vec::new();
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
                .unwrap_or_else(|| format!("Charge {}", dash())),
        ],
        _ => vec![dash()],
    };
    Some(parts.join(SEP))
}
