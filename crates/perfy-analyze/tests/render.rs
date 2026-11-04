//! RENDER (DEC-172, analytics.md §4): renders on the processor, on the graphics card and with the video encoder are
//! told apart by measured use, a frame-by-frame animation is one session, and modelling in the same program is not
//! a render.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use perfy_analyze::label::{State, Tag};
use perfy_analyze::pipeline::TickLabel;
use perfy_analyze::score::ResourceId;
use perfy_analyze::session::SessionTracker;
use perfy_analyze::signals::{ProcessGpu, SecondInput};
use perfy_analyze::workload::Workload;

const BLENDER: u32 = 500;

/// A second of a Blender render on every core (Cycles on the CPU) from 30 s to 630 s; every 60 s a 3-s save of the
/// frame with one busy core, writing to disk.
fn cpu_render_second(t: i64) -> SecondInput {
    let mut i = base(t);
    if !(30..630).contains(&t) {
        return i;
    }
    let saving = (t - 30) % 60 >= 57;
    let cpus = if saving { 1.0 } else { 31.5 };
    i.cpu.busy = Some(cpus / 32.0);
    i.cpu.busy_core = Some(cpus / 32.0);
    i.cpu.ready_threads = Some(if saving { 1.0 } else { 40.0 });
    i.cpu.max_lp_busy = Some(1.0);
    if saving && let Some(d) = i.disks.first_mut() {
        d.write_bytes_per_s = Some(400.0e6);
    }
    add(
        &mut i,
        [threaded(
            BLENDER,
            "blender.exe",
            cpus,
            0.99,
            if saving { 1 } else { 32 },
        )],
    );
    i
}

/// A second of an OptiX render (Cycles on the graphics card) from 30 s to 330 s.
fn gpu_render_second(t: i64) -> SecondInput {
    let mut i = base(t);
    if !(30..330).contains(&t) {
        return i;
    }
    i.cpu.busy = Some(0.05);
    i.cpu.busy_core = Some(0.05);
    if let Some(g) = i.gpus.first_mut() {
        g.util = Some(0.98);
        g.util_compute = Some(0.97);
    }
    add(
        &mut i,
        [on_dgpu(
            process(BLENDER, "blender.exe", 1.0),
            ProcessGpu {
                util_compute: 0.97,
                local_bytes: 6 * GIB,
                ..ProcessGpu::default()
            },
        )],
    );
    i
}

/// A second of a HandBrake export with the graphics card's encoder from 30 s to 330 s.
fn hardware_export_second(t: i64) -> SecondInput {
    let mut i = base(t);
    if !(30..330).contains(&t) {
        return i;
    }
    i.cpu.busy = Some(0.12);
    i.cpu.busy_core = Some(0.12);
    if let Some(g) = i.gpus.first_mut() {
        g.util = Some(0.6);
        g.util_video_codec = Some(0.6);
    }
    add(
        &mut i,
        [on_dgpu(
            process(600, "HandBrake.Worker.exe", 3.0),
            ProcessGpu {
                util_video_codec: 0.6,
                ..ProcessGpu::default()
            },
        )],
    );
    i
}

/// Modelling in Blender: the program holds most of a quiet PC's CPU time on one or two cores.
fn modelling_second(t: i64) -> SecondInput {
    let mut i = base(t);
    i.cpu.busy = Some(0.06);
    i.cpu.busy_core = Some(0.06);
    add(&mut i, [threaded(BLENDER, "blender.exe", 1.8, 0.9, 1)]);
    i
}

fn render_seconds(labels: &[TickLabel]) -> Vec<&TickLabel> {
    labels
        .iter()
        .filter(|l| l.workload == Some(Workload::Render))
        .collect()
}

#[test]
fn a_cpu_render_is_render_with_the_cpu_tag_and_one_session_through_its_saves() {
    let trace = trace(700, cpu_render_second);
    let (labels, _) = run(&trace);
    let render = render_seconds(&labels);
    assert_eq!(
        render.len(),
        600,
        "every second of the render, its saves included"
    );
    assert!(
        render
            .iter()
            .filter(|l| l.tags.contains(Tag::RenderCpu))
            .count()
            >= 540
    );
    assert!(render.iter().all(|l| !l.tags.contains(Tag::RenderGpu)));
    let limited = render
        .iter()
        .filter(|l| l.state == State::Limited && l.dominant == Some(ResourceId::CPU_ALL))
        .count();
    assert!(limited >= 500, "CPU_ALL limits the render: {limited}");
    let mut tracker = SessionTracker::new();
    let mut sessions: Vec<_> = trace
        .iter()
        .zip(&labels)
        .filter_map(|(i, l)| tracker.observe(i, l))
        .collect();
    sessions.extend(tracker.finish());
    let renders: Vec<_> = sessions
        .iter()
        .filter(|s| s.workload == Workload::Render)
        .collect();
    assert_eq!(renders.len(), 1, "{sessions:?}");
}

#[test]
fn a_gpu_render_and_a_hardware_export_carry_their_own_tags() {
    let (labels, _) = run(&trace(400, gpu_render_second));
    let render = render_seconds(&labels);
    assert_eq!(render.len(), 300);
    assert!(
        render
            .iter()
            .all(|l| l.tags.contains(Tag::RenderGpu) && !l.tags.contains(Tag::RenderCpu))
    );
    let (labels, _) = run(&trace(400, hardware_export_second));
    let render = render_seconds(&labels);
    assert_eq!(render.len(), 300);
    assert!(
        render
            .iter()
            .all(|l| l.tags.contains(Tag::RenderHwenc) && !l.tags.contains(Tag::RenderGpu))
    );
}

#[test]
fn modelling_in_a_rendering_program_is_not_a_render() {
    let (labels, _) = run(&trace(300, modelling_second));
    assert!(render_seconds(&labels).is_empty());
}
