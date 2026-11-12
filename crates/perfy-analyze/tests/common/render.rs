//! RENDER fixtures (DEC-172, analytics.md §4), synthetic inputs of the reference machine: a render on the processor
//! with a save every minute, a render on the graphics card, an export with the video encoder, and modelling in the
//! same program, which is not a render.

use super::{GIB, add, base, on_dgpu, process, threaded, trace};
use perfy_analyze::signals::{ProcessGpu, SecondInput};

pub const BLENDER: u32 = 500;

/// A second of a Blender render on every core (Cycles on the CPU) from 30 s to 630 s; every 60 s a 3-s save of the
/// frame with one busy core, writing to disk.
pub fn cpu_render_second(t: i64) -> SecondInput {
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
pub fn gpu_render_second(t: i64) -> SecondInput {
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
pub fn hardware_export_second(t: i64) -> SecondInput {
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
pub fn modelling_second(t: i64) -> SecondInput {
    let mut i = base(t);
    i.cpu.busy = Some(0.06);
    i.cpu.busy_core = Some(0.06);
    add(&mut i, [threaded(BLENDER, "blender.exe", 1.8, 0.9, 1)]);
    i
}

pub fn cpu_render() -> Vec<SecondInput> {
    trace(700, cpu_render_second)
}

pub fn gpu_render() -> Vec<SecondInput> {
    trace(400, gpu_render_second)
}

pub fn hardware_export() -> Vec<SecondInput> {
    trace(400, hardware_export_second)
}

pub fn modelling() -> Vec<SecondInput> {
    trace(300, modelling_second)
}
