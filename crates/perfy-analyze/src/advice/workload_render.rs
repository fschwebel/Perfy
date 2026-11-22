//! The RENDER telemetry rules (advisor.md §6.2, DEC-172): RENDER.cpu, RENDER.gpu and RENDER.vram, for rendering and
//! encoding time. A child of `workload_rules`, as `workload_cpu` and `workload_gpu` are.
//!
//! The kind of render comes from measured use, not from the program's name: the tags `render_cpu`, `render_gpu` and
//! `render_hwenc` of the RENDER seconds (analytics.md §4), counted in the label rollups, so the items read the stored
//! labels whether the live classifier stored them or the relabel (DEC-153) recomputed them. The sessions' busiest
//! programs only choose the wording of a step (a 3D renderer or a video export).

use super::super::rules::{GpuVendor, gpu_vendor};
use super::*;

/// RENDER: a kind of render (`render_gpu`, `render_hwenc`) on less than this share of the rendering time counts as
/// not used, so its step is offered [P].
pub const RENDER_KIND_UNUSED: f64 = 0.05;
/// RENDER.gpu (247): GPU rendering (`render_gpu`) on at least this share of the rendering time [P].
pub const RENDER_GPU_SHARE: f64 = 0.5;

/// 3D renderers that can also render on a graphics card (RENDER.cpu's GPU step), as session image names.
const GPU_CAPABLE_RENDERERS: [&str; 14] = [
    "3dsmax.exe",
    "blender.exe",
    "cinema 4d.exe",
    "commandline.exe",
    "houdini.exe",
    "houdinicore.exe",
    "houdinifx.exe",
    "husk.exe",
    "hython.exe",
    "keyshot.exe",
    "kick.exe",
    "maya.exe",
    "mayabatch.exe",
    "vray.exe",
];

/// Encoders and editors that export video (RENDER.cpu's encoder step), as session image names.
const VIDEO_EXPORTERS: [&str; 14] = [
    "adobe media encoder.exe",
    "adobe premiere pro.exe",
    "aerender.exe",
    "afterfx.exe",
    "ffmpeg.exe",
    "handbrake.exe",
    "handbrake.worker.exe",
    "handbrakecli.exe",
    "melt.exe",
    "qmelt.exe",
    "resolve.exe",
    "svtav1encapp.exe",
    "x264.exe",
    "x265.exe",
];

/// 249: command-line encoders without a hardware encoder of their own (among [`VIDEO_EXPORTERS`]).
const CLI_SOFTWARE_ENCODERS: [&str; 3] = ["svtav1encapp.exe", "x264.exe", "x265.exe"];

/// RENDER.vram (249): sessions a purchase needs at least.
pub const RENDER_VRAM_SESSIONS: usize = 2;

/// Whether one of `names` is among the sessions' busiest programs.
fn among(top: &BTreeSet<String>, names: &[&str]) -> bool {
    names.iter().any(|n| top.contains(*n))
}

/// The GPU's video encoder by the primary GPU's vendor (PG-10's vendor naming). 384: "GPU", not "graphics card": the
/// step is offered for integrated graphics too (Quick Sync is mostly Intel's integrated graphics).
fn video_encoder_step(vendor: Option<GpuVendor>) -> &'static str {
    match vendor {
        Some(GpuVendor::Amd) => {
            "Export with the GPU's video encoder (AMF in the export settings) when its quality is good enough for \
             your use."
        }
        Some(GpuVendor::Nvidia) => {
            "Export with the GPU's video encoder (NVENC in the export settings) when its quality is good enough for \
             your use."
        }
        Some(GpuVendor::Intel) => {
            "Export with the GPU's video encoder (Quick Sync in the export settings) when its quality is good enough \
             for your use."
        }
        None => {
            "Export with the GPU's video encoder (AMF, NVENC or Quick Sync in the export settings) when its quality \
             is good enough for your use."
        }
    }
}

/// The shares of the rendering time by kind, as evidence.
fn kinds_evidence(a: &Agg) -> Evidence {
    ev(
        "label.tags",
        format!(
            "CPU render {}, GPU render {}, hardware video encoder {} of rendering time",
            words::pct(a.share(a.tag_seconds(Tag::RenderCpu))),
            words::pct(a.share(a.tag_seconds(Tag::RenderGpu))),
            words::pct(a.share(a.tag_seconds(Tag::RenderHwenc)))
        ),
    )
}

pub(super) fn render(ctx: &Ctx<'_>, a: &Agg, met: bool, out: &mut Vec<TelemetryItem>) {
    let w = Workload::Render;
    let conf = a.confidence();
    let sessions = ctx.sessions(w);
    let top: BTreeSet<String> = sessions
        .iter()
        .flat_map(|s| s.top.iter())
        .map(|(i, _)| i.to_ascii_lowercase())
        .collect();
    let gpu_render = a.share(a.tag_seconds(Tag::RenderGpu));
    let hw_encode = a.share(a.tag_seconds(Tag::RenderHwenc));
    // 249: the render-on-the-card step needs a discrete card (integrated graphics are not counted as one); the video
    // encoder step needs any GPU, integrated ones included.
    let inv = ctx.inv();
    let has_gpu = !inv.indices("gpu").is_empty();
    let has_discrete = inv
        .indices("gpu")
        .iter()
        .any(|i| inv.get(&format!("gpu.{i}.kind")) == Some("discrete"));

    let cpu = a.share(a.dominant_seconds(kind(ResourceKind::CpuAll)));
    if cpu >= BUILD_CPU_SHARE && a.tag_seconds(Tag::RenderCpu) > 0 {
        let mut item = TelemetryItem::new(
            RuleKey::RenderCpu,
            Some(w),
            cpu,
            format!(
                "All CPU cores were busy and limited rendering in {} of {}: the render or the export used the whole \
                 processor.",
                words::pct(cpu),
                words::time_of(w, a.seconds, a.days.len())
            ),
        );
        item.evidence.push(ev(
            "label.role.cpu_all",
            format!("all cores limited {} of rendering time", words::pct(cpu)),
        ));
        item.evidence.push(kinds_evidence(a));
        if has_discrete && gpu_render < RENDER_KIND_UNUSED && among(&top, &GPU_CAPABLE_RENDERERS) {
            item.actions.push(if top.contains("blender.exe") {
                "Render on the graphics card if your renderer supports it: in Blender with the Cycles engine, tick \
                 the card under Preferences, System, Cycles Render Devices, then choose GPU Compute as the device in \
                 the render properties."
                    .to_owned()
            } else {
                "Render on the graphics card if your renderer supports it.".to_owned()
            });
        }
        if has_gpu && hw_encode < RENDER_KIND_UNUSED && among(&top, &VIDEO_EXPORTERS) {
            // 249: x264, x265 and SvtAv1EncApp encode on the processor only: the step is another program.
            let cli_only = among(&top, &CLI_SOFTWARE_ENCODERS)
                && !VIDEO_EXPORTERS
                    .iter()
                    .any(|e| !CLI_SOFTWARE_ENCODERS.contains(e) && top.contains(*e));
            if !cli_only {
                item.actions
                    .push(video_encoder_step(gpu_vendor(ctx.inv())).to_owned());
            } else {
                item.actions.push(
                    "x264, x265 and SvtAv1EncApp encode on the processor only: to use the GPU's video encoder, \
                     encode with ffmpeg (h264_amf, h264_nvenc, h264_qsv and their HEVC and AV1 forms) or HandBrake \
                     with its hardware encoder, when its quality is good enough for your use."
                        .to_owned(),
                );
            }
        }
        let limited = [
            Tag::ThermalLimit,
            Tag::Pl1Limit,
            Tag::Pl2Limit,
            Tag::PptLimit,
            Tag::ProbablePowerLimit,
        ]
        .iter()
        .any(|t| a.tag_seconds(*t) > 0);
        cpu_line_up(ctx, &mut item, cpu, limited);
        // DEC-205 (AR-04, DEC-172): three days with 10 min of it, or one render that it limited for 2 h.
        let recurred = recur(
            &mut item,
            &Recurrence::of(
                &ctx.inputs.telemetry.days,
                w,
                "every core limited rendering",
                (RECURRENCE_SECONDS, RECURRENCE_DAYS),
                |d| day_dominant(d, ResourceKind::CpuAll),
            )
            .or_sustained(
                longest_session(&sessions, ResourceKind::CpuAll),
                RENDER_SUSTAINED_SECONDS,
            ),
            met,
        );
        with_cause_if_any(&mut item, ctx.inputs.telemetry, ResourceKind::CpuAll, |e| {
            e.workload == Some(w)
        });
        out.push(finish(
            item,
            ctx.severity(Some(w), ResourceKind::CpuAll),
            conf,
            false,
            recurred,
        ));
    }

    let gpu = a.share(a.dominant_seconds(kind(ResourceKind::Gpu)));
    // 247 (DEC-204, AR-05): a render on the card that the card limits is designed behaviour: information, and only when
    // GPU rendering is at least half of the rendering time (one `render_gpu` second used to gate it).
    if gpu >= GPU_SHARE && gpu_render >= RENDER_GPU_SHARE {
        let mut item = TelemetryItem::new(
            RuleKey::RenderGpu,
            Some(w),
            gpu,
            format!(
                "The graphics card limited rendering in {} of {}: the render ran on the card, so its speed is what \
                 the card can do; this is how a GPU render is meant to run.",
                words::pct(gpu),
                words::time_of(w, a.seconds, a.days.len())
            ),
        );
        item.evidence.push(ev(
            "label.role.gpu",
            format!("GPU limited {} of rendering time", words::pct(gpu)),
        ));
        item.evidence.push(kinds_evidence(a));
        item.notes.push(
            "Perfy cannot estimate the gain of a faster graphics card: how fast the render runs on another card is \
             not measured. A faster card must be one that the renderer you use supports (some renderers run on one \
             vendor's cards only)."
                .to_owned(),
        );
        out.push(finish_info(
            item,
            ctx.severity(Some(w), ResourceKind::Gpu),
            conf,
            false,
            false,
            met,
        ));
    }

    let vram_on = a.share(a.on_max(kind(ResourceKind::Vram)));
    let spill = a.share(a.tag_seconds(Tag::Spill));
    if vram_on >= VRAM_SHARE && spill >= SPILL_SHARE {
        // 384 (BC-3100): the state as GAME.vram names it; the item also fires for renders on the processor, whose
        // spilled data is not a scene's and which do not wait for the card.
        let (state, recurring) = vram_state(a);
        let mut item = TelemetryItem::new(
            RuleKey::RenderVram,
            Some(w),
            vram_on,
            format!(
                "Graphics memory (VRAM) was {state} in {} of {}, and data spilled from it to system memory in {}: a \
                 render on the graphics card then waits for the slower system memory.",
                words::pct(vram_on),
                words::time_of(w, a.seconds, a.days.len()),
                words::pct(spill)
            ),
        );
        item.evidence.push(ev(
            "label.role.vram",
            format!(
                "graphics memory {state} {} of rendering time",
                words::pct(vram_on)
            ),
        ));
        item.evidence.push(ev(
            "label.tags",
            format!(
                "spilled to system memory {} of rendering time",
                words::pct(spill)
            ),
        ));
        item.actions.push(
            "Close the other programs that hold graphics memory before rendering (a browser with many tabs, a game, \
             a local AI model)."
                .to_owned(),
        );
        item.actions.push(
            "Reduce the texture sizes, or set the renderer's texture memory limit if it has one."
                .to_owned(),
        );
        // 249: the programs that held the graphics memory in the render's VRAM episodes, named in the step.
        let holders = super::super::cause::of_episodes(
            ctx.inputs
                .telemetry
                .episodes
                .iter()
                .filter(|e| e.resource.kind == ResourceKind::Vram && e.workload == Some(w)),
            super::super::cause::Quantity::of(ResourceKind::Vram),
            (ctx.inputs.telemetry.from, ctx.inputs.telemetry.to),
        );
        if let Some(line) = holders
            .first()
            .filter(|l| !l.value.starts_with("not attributed"))
        {
            item.notes.push(format!(
                "Graphics memory during the renders: {}.",
                line.value
            ));
        }
        // 249: a purchase only for renders on the card (`render_gpu` seconds), with the graphics memory limiting at
        // least two rendering sessions: a CPU render that fills the graphics memory is not helped by a larger card.
        // 384: `vram_sessions` counts the rendering sessions the graphics memory limited, renders on the card or not.
        let vram_sessions = sessions
            .iter()
            .filter(|s| {
                s.limiters
                    .iter()
                    .any(|(r, n)| r.kind == ResourceKind::Vram && *n > 0)
            })
            .count();
        let current = ctx.discrete_gpu().and_then(|(_, v)| v);
        let on_card = a.tag_seconds(Tag::RenderGpu) > 0;
        if on_card && vram_sessions >= RENDER_VRAM_SESSIONS {
            // 384: lower case without a full stop, as every purchase shown after "Purchase (...):".
            item.purchase = Some(Purchase {
                text: match current {
                    Some(bytes) => format!(
                        "a graphics card with more than {} of graphics memory, supported by the renderer you use",
                        value::gib_text(bytes)
                    ),
                    None => "a graphics card with more graphics memory, supported by the renderer you use"
                        .to_owned(),
                },
                cost: Cost::High,
                status: PurchaseStatus::AfterFreeFixes,
            });
        } else if on_card {
            item.notes.push(format!(
                "No purchase yet: a larger graphics card helps only renders that run on the card, and Perfy needs the \
                 graphics memory to limit at least {RENDER_VRAM_SESSIONS} rendering sessions ({vram_sessions} so \
                 far; rendering on the card {} of the rendering time).",
                words::pct(gpu_render)
            ));
        } else {
            item.notes.push(
                "No purchase: no render ran on the graphics card in this period, and a larger graphics card helps \
                 only renders that run on it."
                    .to_owned(),
            );
        }
        // DEC-205 (AR-04, DEC-172): three days with 10 min of it, or one render that it limited for 2 h.
        let recurred = recur(
            &mut item,
            &Recurrence::of(
                &ctx.inputs.telemetry.days,
                w,
                recurring,
                (RECURRENCE_SECONDS, RECURRENCE_DAYS),
                |d| day_on_max(d, ResourceKind::Vram),
            )
            .or_sustained(
                longest_session(&sessions, ResourceKind::Vram),
                RENDER_SUSTAINED_SECONDS,
            ),
            met,
        );
        with_cause_if_any(&mut item, ctx.inputs.telemetry, ResourceKind::Vram, |e| {
            e.workload == Some(w)
        });
        out.push(finish(
            item,
            ctx.severity(Some(w), ResourceKind::Vram),
            conf,
            false,
            recurred,
        ));
    }
}

#[cfg(test)]
#[path = "workload_render_tests.rs"]
mod tests;
