//! The "AI inference" card of Now (docs/design/ai-inference.md section 5, AI.4): while the classifier's live label
//! says the workload is local AI, where the model is (the inference process's VRAM and system memory as a bar), which
//! phase runs, what limits generation, the token-rate ceiling of the placement and the hidden slow-downs with their
//! actions. Everything comes from live series the AI backend stores (`gpu.proc.*`, `label.tags`, `label.role.mem_bw`)
//! and the inventory; the card is hidden otherwise.
//!
//! Colours follow the warning rule: generation bound by VRAM bandwidth is neutral; `offload`, `wrong_gpu` and
//! `vram_taken` are warnings with an action.

use crate::ui::format::{FormatProfile, with_unit};
use crate::ui::model::Model;
use crate::ui::widgets;
use eframe::egui::{self, Color32, RichText};
use perfy_analyze::advice::{facts::PlatformFacts, value};
use perfy_analyze::ai::{Limiter, Phase, limiter_of};
use perfy_analyze::label::{Tag, Tags};
use perfy_analyze::workload::Workload;
use perfy_model::units::Unit;
use std::sync::OnceLock;

/// What the process line says P is.
const NO_PROCESS: &str = "the process holding the most GPU memory";

/// What the card shows, read from the live model.
#[derive(Debug, Clone, PartialEq)]
pub struct AiNow {
    /// The inference process P: the one holding the most GPU memory.
    pub image: String,
    pub pid: u64,
    /// The GPU entity key it was read on.
    pub entity: String,
    /// P's local memory (VRAM on a discrete GPU) and non-local memory (system memory used through the GPU), bytes.
    pub vram_bytes: u64,
    pub shared_bytes: u64,
    /// The other process holding GPU memory on the adapter, if any: image and local bytes.
    pub other: Option<(String, u64)>,
    pub phase: Phase,
    pub limiter: Limiter,
    pub tags: Tags,
}

/// A byte count from a live value: finite and not negative, else none.
fn bytes(v: Option<f64>) -> Option<u64> {
    v.filter(|v| v.is_finite() && *v >= 0.0).map(|v| v as u64)
}

/// The image of process `pid` among the process rows of the latest tick, else `PID n`.
fn image_of(model: &Model, pid: u64) -> String {
    let row = model
        .processes
        .as_ref()
        .and_then(|p| p.as_ref().ok())
        .and_then(Option::as_ref)
        .and_then(|t| t.section.data.rows.iter().find(|r| r.pid == pid));
    match row {
        Some(r) if !r.image.is_empty() => perfy_model::sanitize::text(&r.image, 64),
        _ => format!("PID {pid}"),
    }
}

/// The card's data while the live workload is local AI and the label is fresh; `None` otherwise or without the
/// per-process GPU memory series.
pub fn read(model: &Model) -> Option<AiNow> {
    if !model.live_values_shown() {
        return None;
    }
    let label = model.current_label(model.now()?)?;
    if label.workload != Some(Workload::Ai) || crate::ui::glossary::stale_label(&label).is_some() {
        return None;
    }
    let on_sys = |metric: &str| {
        model
            .series_of(metric)
            .find(|s| s.desc.key.entity.as_str() == "sys")
            .and_then(|s| model.last_value(s.id))
    };
    let tags = Tags::from_bits(
        on_sys("label.tags")
            .filter(|v| v.is_finite() && *v >= 0.0 && *v < 9.0e15)
            .map_or(0, |v| v as u64),
    );
    // The role series sit on the resource's own entity (memory), not on `sys`: 0 off, 1 on, 2 on but excluded, 3 dominant.
    let mem_bw_on = model
        .series_of("label.role.mem_bw")
        .find_map(|s| model.last_value(s.id))
        .is_some_and(|v| v >= 1.0);
    // The adapter on which the largest holder holds the most GPU memory.
    let value_on = |entity: &str, metric: &str| {
        model
            .series_of(metric)
            .find(|s| s.desc.key.entity.as_str() == entity)
            .and_then(|s| model.last_value(s.id))
    };
    let entity = model
        .series_of("gpu.proc.first.local")
        .map(|s| s.desc.key.entity.as_str())
        .max_by_key(|e| {
            bytes(value_on(e, "gpu.proc.first.local"))
                .unwrap_or(0)
                .saturating_add(bytes(value_on(e, "gpu.proc.first.non_local")).unwrap_or(0))
        })?;
    let pid = bytes(value_on(entity, "gpu.proc.first.pid"))?;
    let vram_bytes = bytes(value_on(entity, "gpu.proc.first.local")).unwrap_or(0);
    let shared_bytes = bytes(value_on(entity, "gpu.proc.first.non_local")).unwrap_or(0);
    let other = bytes(value_on(entity, "gpu.proc.second.pid"))
        .filter(|p| *p != pid && *p != 0)
        .map(|p| {
            (
                image_of(model, p),
                bytes(value_on(entity, "gpu.proc.second.local")).unwrap_or(0),
            )
        });
    let phase = if tags.contains(Tag::Generate) {
        Phase::Generate
    } else if tags.contains(Tag::Prefill) {
        Phase::Prefill
    } else {
        Phase::Idle
    };
    Some(AiNow {
        image: image_of(model, pid),
        pid,
        entity: entity.to_owned(),
        vram_bytes,
        shared_bytes,
        other,
        phase,
        limiter: limiter_of(tags, mem_bw_on),
        tags,
    })
}

/// The first letter in capitals.
fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn facts() -> &'static PlatformFacts {
    static FACTS: OnceLock<PlatformFacts> = OnceLock::new();
    FACTS.get_or_init(PlatformFacts::builtin)
}

/// The token-rate ceiling of the placement (ai-inference.md 4.4, AI-D1) with its inputs, or `None` without the GPU's
/// VRAM bandwidth (the facts of the discrete GPU's PCI id) or the configured memory speed (the inventory).
pub fn ceiling_text(model: &Model, profile: &FormatProfile, ai: &AiNow) -> Option<String> {
    let pci = super::strip::pci_id(&ai.entity)?;
    let today = perfy_analyze::advice::date::Date::from_days(
        model.now()?.micros().div_euclid(86_400_000_000),
    );
    let gpu = facts()
        .gpus
        .iter()
        .find(|f| f.value.matches(&pci) && f.valid_on(today))?;
    let inventory = model.inventory.as_ref()?.as_ref()?;
    let mts = inventory
        .items
        .iter()
        .filter(|i| {
            i.key
                .as_str()
                .strip_prefix("memory.")
                .is_some_and(|r| r.ends_with(".configured_speed"))
        })
        .find_map(|i| value::mts(&i.value))?;
    // Item 387 (BC-3110): the channels the modules use, read as the advice reads them; two are assumed, and said, only
    // when the inventory does not tell.
    let channels = memory_channels(inventory);
    let bw_dram = value::dram_bandwidth_on(mts, channels.unwrap_or(value::DRAM_CHANNELS_ASSUMED));
    let channels_text = channels.map_or_else(
        || {
            format!(
                "{} assumed",
                value::channels_text(value::DRAM_CHANNELS_ASSUMED)
            )
        },
        value::channels_text,
    );
    let bw_vram = value::vram_bandwidth(gpu.value.vram_bandwidth_gbps);
    let g = value::ceiling_gains(ai.vram_bytes, ai.shared_bytes, bw_vram, bw_dram, 1.0)?;
    // H2-17: the sizes in the units and the number style of the placement line above, the caveat in plain words.
    let size = |metric: &str, b: u64| profile.quantity(Unit::Byte, metric, b as f64);
    // Item 387 (BC-3113): in the wording of the advice's placement ceiling: "about", whole tokens, and why the real
    // rates are higher (the AI process's whole memory stands in for the model), never "at most".
    let mut text = format!(
        "About {} tokens per second as the model is placed now ({} in graphics memory, {} in system memory at {}, \
         {channels_text}).",
        profile.number(g.now, 0),
        size("gpu.proc.first.local", ai.vram_bytes),
        size("gpu.proc.first.non_local", ai.shared_bytes),
        with_unit(&profile.number(bw_dram / 1e9, 1), "GB/s")
    );
    if let Some(all) = g.all_in_vram {
        text.push_str(&format!(
            " With the whole model in graphics memory, about {}.",
            profile.number(all, 0)
        ));
    }
    text.push_str(
        " Perfy counts the AI process's whole memory as the model, so the real rates are somewhat higher.",
    );
    Some(text)
}

/// The memory channels of the service's inventory ([`value::memory_channels`] over its `memory.` items); `None` when
/// they are not told or an item does not form a valid snapshot.
fn memory_channels(inventory: &perfy_wire::ui::InventorySnapshot) -> Option<u32> {
    use perfy_model::inventory::{Item, Snapshot};
    let items: Vec<Item> = inventory
        .items
        .iter()
        .filter(|i| i.key.as_str().starts_with("memory."))
        .filter_map(|i| Item::new(i.key.as_str(), &i.value).ok())
        .collect();
    let snapshot = Snapshot::new(inventory.taken_at, items).ok()?;
    value::memory_channels(perfy_analyze::advice::rules::Inv(Some(&snapshot)))
}

/// What a limiter means, in the hover text of the "Limited by" line (H2-17; it named a rule of a design document).
pub const fn limiter_hover(limiter: Limiter) -> &'static str {
    match limiter {
        Limiter::Offload => {
            "Part of the model does not fit in graphics memory and is read from system memory, which is slower and \
             sets the generation speed"
        }
        Limiter::IntegratedGpu => {
            "The model runs on the integrated GPU although the PC has a discrete GPU"
        }
        Limiter::GpuPower => "The GPU reached its power limit while generating",
        Limiter::GpuThermal => "The GPU reached its temperature limit while generating",
        Limiter::VramBandwidth => {
            "Generating a token reads the whole model, so the speed of the graphics memory is the limit; this is \
             normal"
        }
        Limiter::CpuInference => {
            "The model runs on the processor, and the system memory bandwidth sets the speed"
        }
        Limiter::Unconstrained => "Nothing measured limits the runtime at the moment",
        Limiter::Waiting => "The runtime is idle between replies",
    }
}

/// The hidden slow-downs present, each with its action (ai-inference.md 4.5); `warning` is true for the three that
/// are warnings with an action.
pub fn notes(ai: &AiNow, profile: &FormatProfile) -> Vec<(Tag, bool, String)> {
    let mut out = Vec::new();
    if ai.tags.contains(Tag::Offload) {
        out.push((
            Tag::Offload,
            true,
            "Part of the model is in system memory, which sets the speed. Free fixes: unload what is not needed, a \
             smaller quantisation, a shorter context, close the programs that hold VRAM."
                .to_owned(),
        ));
    }
    if ai.tags.contains(Tag::WrongGpu) {
        out.push((
            Tag::WrongGpu,
            true,
            "The model runs on the integrated GPU: select the discrete GPU in the runtime."
                .to_owned(),
        ));
    }
    if ai.tags.contains(Tag::VramTaken) {
        let holder = ai.other.as_ref().map_or(String::new(), |(image, b)| {
            format!(
                ": {image} holds {}",
                profile.quantity(Unit::Byte, "gpu.proc.second.local", *b as f64)
            )
        });
        out.push((
            Tag::VramTaken,
            true,
            format!("Other programs hold VRAM that the model could use{holder}. Close them or move them to another GPU."),
        ));
    }
    if ai.tags.contains(Tag::KvGrowth) {
        out.push((
            Tag::KvGrowth,
            false,
            "The context cache grew until the model no longer fits in VRAM: a shorter context or a smaller KV cache \
             type."
                .to_owned(),
        ));
    }
    if ai.tags.contains(Tag::CpuSplit) {
        out.push((
            Tag::CpuSplit,
            false,
            "Layers run on every CPU core: fewer CPU threads may help when the system-memory part dominates (a runtime \
             setting)."
                .to_owned(),
        ));
    }
    out
}

/// The placement bar: the model's VRAM and system-memory parts side by side, the system-memory part in the warning
/// colour while the model is offloaded. Purely visual: the text beside it states the sizes.
fn placement_bar(ui: &mut egui::Ui, ai: &AiNow, width: f32) {
    const HEIGHT: f32 = 8.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, HEIGHT), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let text = ui.visuals().text_color();
    let painter = ui.painter();
    painter.rect_filled(rect, 1.0, text.gamma_multiply(0.2));
    let total = ai.vram_bytes.saturating_add(ai.shared_bytes);
    if total == 0 {
        return;
    }
    let vram = (ai.vram_bytes as f64 / total as f64) as f32;
    let mut left = rect;
    left.set_width(rect.width() * vram);
    painter.rect_filled(left, 1.0, text);
    let mut right = rect;
    right.min.x = left.max.x;
    let shared: Color32 = if ai.tags.contains(Tag::Offload) {
        widgets::warn_colour(ui)
    } else {
        text.gamma_multiply(0.5)
    };
    ui.painter().rect_filled(right, 1.0, shared);
}

/// Draws the card; `false` (nothing drawn) while the workload is not local AI.
pub(super) fn show(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile) -> bool {
    let Some(ai) = read(model) else {
        return false;
    };
    widgets::card(ui, "AI inference", |ui| {
        let q = |metric: &str, b: u64| profile.quantity(Unit::Byte, metric, b as f64);
        widgets::named_value(
            ui,
            "AI process",
            &format!("{} (PID {}), {NO_PROCESS}", ai.image, ai.pid),
            false,
        );
        ui.add_space(2.0);
        // H2-17: the bar spans the card, as the tiles' bars span their tile.
        placement_bar(ui, &ai, ui.available_width());
        widgets::named_value(
            ui,
            "AI placement",
            &format!(
                "{} in VRAM, {} in system memory",
                q("gpu.proc.first.local", ai.vram_bytes),
                q("gpu.proc.first.non_local", ai.shared_bytes)
            ),
            false,
        );
        widgets::named_value(ui, "AI phase", &capitalised(ai.phase.text()), false);
        widgets::with_dot(
            ui,
            (ai.limiter.is_warning()).then(|| widgets::warn_colour(ui)),
            |ui| {
                widgets::named_value(
                    ui,
                    "AI limiter",
                    &format!("Limited by: {}", ai.limiter.text()),
                    false,
                )
                .on_hover_text(limiter_hover(ai.limiter));
            },
        );
        if let Some(ceiling) = ceiling_text(model, profile, &ai) {
            widgets::named_value(ui, "AI token ceiling", &ceiling, false);
        }
        let notes = notes(&ai, profile);
        for (tag, warning, text) in &notes {
            widgets::with_dot(ui, (*warning).then(|| widgets::warn_colour(ui)), |ui| {
                widgets::named_value(ui, &format!("AI note: {}", tag.name()), text, false);
            });
        }
        if notes.is_empty() {
            ui.label(RichText::new("No hidden slow-down found.").weak());
        }
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// H2-17: every limiter's hover text is a sentence about what limits the model, with no reference to a rule
    /// number or a design document.
    #[test]
    fn every_limiter_has_a_plain_hover_text() {
        for limiter in [
            Limiter::Offload,
            Limiter::IntegratedGpu,
            Limiter::GpuPower,
            Limiter::GpuThermal,
            Limiter::VramBandwidth,
            Limiter::CpuInference,
            Limiter::Unconstrained,
            Limiter::Waiting,
        ] {
            let text = limiter_hover(limiter);
            assert!(text.len() > 20, "{text}");
            for internal in ["Rule", ".md", "section", "4.3"] {
                assert!(!text.contains(internal), "{internal} in {text}");
            }
        }
    }
}
