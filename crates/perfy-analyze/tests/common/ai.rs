//! AI inference fixtures (docs/design/ai-inference.md §8, AI.2), ScenarioBuilder-style synthetic inputs of the
//! reference machine until scenario S4 records them: a model in VRAM generating, a model 1.3 × VRAM with part
//! of it in system memory, CPU-only inference, a model on the integrated GPU, a model loading while a game
//! holds VRAM, and a KV cache that grows until part of the model moves to system memory.

use super::{DGPU_BYTES, add, base, key, on_dgpu, threaded, trace};
use perfy_analyze::signals::{GpuSignals, ProcessGpu, ProcessSample, SecondInput};

pub const GB: u64 = 1_000_000_000;
pub const OLLAMA: u32 = 1000;
pub const GAME: u32 = 2000;
/// The desktop window manager's VRAM in `base` (300 MiB).
const DWM_VRAM: u64 = 300 * 1024 * 1024;

/// The ollama runner: `cpu` CPUs, `saturated` threads at full load.
pub fn ollama(cpu: f64, saturated: u32) -> ProcessSample {
    threaded(OLLAMA, "ollama.exe", cpu, 1.0, saturated)
}

/// The dGPU of a second: compute engine, memory activity and local memory in use.
pub fn dgpu(i: &mut SecondInput, compute: f64, mem_activity: f64, local: u64) {
    if let Some(g) = i.gpus.first_mut() {
        g.util_3d = Some(0.02);
        g.util_compute = Some(compute);
        g.mem_activity = Some(mem_activity);
        g.local_bytes = Some(local);
    }
}

fn ramp(t: i64, from: f64, to: f64, start: i64, end: i64) -> f64 {
    if t <= start {
        from
    } else if t >= end {
        to
    } else {
        from + (to - from) * (t - start) as f64 / (end - start) as f64
    }
}

/// A model of 12 GB in VRAM generating: the compute engine busy (a kernel waiting on memory counts as busy),
/// memory activity .88. GPU on, `generate` and `vram_bw`: the limiter is VRAM bandwidth (neutral).
pub fn in_vram_generating() -> Vec<SecondInput> {
    trace(90, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.05);
        i.cpu.busy_core = Some(0.08);
        add(
            &mut i,
            [on_dgpu(
                ollama(1.0, 1),
                ProcessGpu {
                    util_compute: 0.97,
                    local_bytes: 12 * GB,
                    nonlocal_bytes: GB / 5,
                    ..ProcessGpu::default()
                },
            )],
        );
        dgpu(&mut i, 0.97, 0.88, 12 * GB + DWM_VRAM);
        i
    })
}

/// A 21 GB model on the 17 GB card (1.3 × VRAM): 15.6 GB in VRAM, the rest moves to system memory while it
/// loads (0 to 5.5 GB over 20 s), 12 CPU threads at full load, the GPU waits (.35).
pub fn offload_1_3x() -> Vec<SecondInput> {
    trace(90, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.375);
        i.cpu.busy_core = Some(0.75);
        i.cpu.ready_threads = Some(2.0);
        let vram = (15.6 * GB as f64) as u64;
        add(
            &mut i,
            [on_dgpu(
                ollama(12.0, 12),
                ProcessGpu {
                    util_compute: 0.35,
                    local_bytes: vram,
                    nonlocal_bytes: (ramp(t, 0.0, 5.5, 0, 20) * GB as f64) as u64,
                    ..ProcessGpu::default()
                },
            )],
        );
        dgpu(&mut i, 0.35, 0.3, vram + DWM_VRAM);
        i
    })
}

/// CPU-only inference: 16 threads at full load, no GPU memory or engine use, `u_core` .95.
pub fn cpu_only() -> Vec<SecondInput> {
    trace(60, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.5);
        i.cpu.busy_core = Some(0.95);
        add(&mut i, [ollama(16.0, 16)]);
        i
    })
}

/// The model on the integrated GPU (adapter 1): 6 GB there, compute .9 on it, nothing on the dGPU.
pub fn igpu_selected() -> Vec<SecondInput> {
    trace(60, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.06);
        i.cpu.busy_core = Some(0.1);
        let mut p = ollama(1.0, 2);
        p.gpu.push(ProcessGpu {
            adapter: 1,
            util_compute: 0.9,
            local_bytes: 400 * 1024 * 1024,
            nonlocal_bytes: (5.6 * GB as f64) as u64,
            ..ProcessGpu::default()
        });
        add(&mut i, [p]);
        i.gpus.push(GpuSignals {
            adapter: 1,
            util_3d: Some(0.02),
            util_compute: Some(0.9),
            util_copy: Some(0.0),
            util_video_codec: Some(0.0),
            util_other: Some(0.0),
            local_bytes: Some(450 * 1024 * 1024),
            ..GpuSignals::default()
        });
        i
    })
}

/// A paused game holds 10 GB of VRAM while a model loads: the model gets 6.4 GB of VRAM over 20 s, then 4 GB
/// go to system memory (10-30 s); 8 CPU threads at full load.
pub fn game_holds_vram() -> Vec<SecondInput> {
    trace(60, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.3);
        i.cpu.busy_core = Some(0.5);
        let vram = (ramp(t, 0.0, 6.4, 0, 20) * GB as f64) as u64;
        add(
            &mut i,
            [
                on_dgpu(
                    threaded(GAME, "game.exe", 0.3, 0.2, 0),
                    ProcessGpu {
                        util_3d: 0.05,
                        local_bytes: 10 * GB,
                        ..ProcessGpu::default()
                    },
                ),
                on_dgpu(
                    ollama(8.0, 8),
                    ProcessGpu {
                        util_compute: 0.3,
                        local_bytes: vram,
                        nonlocal_bytes: (ramp(t, 0.0, 4.0, 10, 30) * GB as f64) as u64,
                        ..ProcessGpu::default()
                    },
                ),
            ],
        );
        dgpu(&mut i, 0.3, 0.3, 10 * GB + vram + DWM_VRAM);
        i
    })
}

/// A long reply: the model generates from VRAM (13 GB) while its KV cache grows 40 MB/s from 30 s; from 75 s
/// the VRAM is full and part of it moves to system memory (0 to 1.5 GB by 90 s).
pub fn kv_growth() -> Vec<SecondInput> {
    trace(100, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.05);
        i.cpu.busy_core = Some(0.08);
        let vram = ((13.0 + ramp(t, 0.0, 2.4, 30, 90)) * GB as f64) as u64;
        add(
            &mut i,
            [on_dgpu(
                ollama(1.0, 1),
                ProcessGpu {
                    util_compute: 0.97,
                    local_bytes: vram,
                    nonlocal_bytes: (ramp(t, 0.0, 1.5, 75, 90) * GB as f64) as u64,
                    ..ProcessGpu::default()
                },
            )],
        );
        dgpu(&mut i, 0.97, 0.88, (vram + DWM_VRAM).min(DGPU_BYTES));
        i
    })
}

/// The ollama server (PID 999) and its runner (PID 1000, a child of the server) holding 12 GB of VRAM, with 0 to
/// 3 GB moving to system memory over the first 20 s; from 60 s to 62 s, between replies, the runner has no
/// stored process row (R24-F02).
pub fn runner_drops_out() -> Vec<SecondInput> {
    trace(100, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.15);
        i.cpu.busy_core = Some(0.3);
        let server = threaded(OLLAMA - 1, "ollama.exe", 0.5, 0.5, 0);
        let mut runner = on_dgpu(
            ollama(1.0, 1),
            ProcessGpu {
                util_compute: 0.3,
                local_bytes: 12 * GB,
                nonlocal_bytes: (ramp(t, 0.0, 3.0, 0, 20) * GB as f64) as u64,
                ..ProcessGpu::default()
            },
        );
        runner.parent = Some(key(OLLAMA - 1));
        if (60..63).contains(&t) {
            add(&mut i, [server]);
        } else {
            add(&mut i, [server, runner]);
        }
        dgpu(&mut i, 0.3, 0.3, 12 * GB + DWM_VRAM);
        i
    })
}

/// #83, the captured S4 window set aside in calibration run A: a model of 13.9 GB in
/// VRAM generating on Vulkan compute. The PDH engine counters see nothing (3D .008, Compute 0, also for
/// the process; PDH's busiest engine .008), the vendor library's overall utilisation (ADLX) reads .97, memory
/// activity .77, the package CPU 4.7 % busy. The stored labels were IDLE in 111 of 119 s: the idle gate read only
/// the engines, and the thinned process rows hid the runtime from the AI rule.
pub fn in_vram_engines_invisible() -> Vec<SecondInput> {
    trace(90, |t| {
        let mut i = engines_invisible_second(t);
        if let Some(g) = i.gpus.first_mut() {
            g.util = Some(0.97);
            g.util_vendor = Some(0.97);
        }
        i
    })
}

/// The #83 load as a driver could show it without a vendor library (REL-F05): on PDH's Other engine class, .97,
/// which PDH's busiest engine repeats; no ADLX or NVML reading.
pub fn in_vram_load_on_other() -> Vec<SecondInput> {
    trace(90, |t| {
        let mut i = engines_invisible_second(t);
        if let Some(g) = i.gpus.first_mut() {
            g.util_other = Some(0.97);
            g.util = Some(0.97);
            g.util_vendor = None;
        }
        i
    })
}

/// A second of the #83 capture without its overall readings: the engine counters, the runtime and its memory.
fn engines_invisible_second(t: i64) -> SecondInput {
    let mut i = base(t);
    i.cpu.busy = Some(0.047);
    i.cpu.busy_core = Some(0.08);
    add(
        &mut i,
        [on_dgpu(
            ollama(1.0, 1),
            ProcessGpu {
                util_3d: 0.008,
                util_compute: 0.0,
                local_bytes: 12 * GB,
                nonlocal_bytes: GB / 5,
                ..ProcessGpu::default()
            },
        )],
    );
    if let Some(g) = i.gpus.first_mut() {
        g.util_3d = Some(0.008);
        g.util_compute = Some(0.0);
        g.util = Some(0.008);
        g.util_vendor = None;
        g.mem_activity = Some(0.77);
        g.local_bytes = Some(12 * GB + DWM_VRAM);
    }
    i
}

/// #84, the captured S4c window: a deliberate partial offload. The runtime holds
/// 10.9 GB in VRAM (the adapter 14.6 GB of 17 GB, v = .86, not full) and its host-side layer buffers grow
/// to 18.1 GB of non-local memory while it loads, then stay; 12 CPU threads compute the CPU layers
/// (package 38.6 % busy). The stored labels were VRAM-dominant with `spill` in 117 of 117 s: the growth
/// of the buffers read as a spill.
pub fn partial_offload_host_buffers() -> Vec<SecondInput> {
    trace(90, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.386);
        i.cpu.busy_core = Some(0.75);
        i.cpu.ready_threads = Some(2.0);
        add(
            &mut i,
            [on_dgpu(
                ollama(12.0, 12),
                ProcessGpu {
                    util_compute: 0.0,
                    local_bytes: (10.9 * GB as f64) as u64,
                    nonlocal_bytes: (ramp(t, 0.0, 18.1, 0, 10) * GB as f64) as u64,
                    ..ProcessGpu::default()
                },
            )],
        );
        if let Some(g) = i.gpus.first_mut() {
            // The capture's overall utilisation, kept as the vendor library's reading, as #83's (the same runtime
            // on Vulkan compute).
            g.util = Some(0.46);
            g.util_vendor = Some(0.46);
            g.mem_activity = Some(0.11);
            g.local_bytes = Some((14.6 * GB as f64) as u64);
        }
        i
    })
}

pub fn all() -> Vec<(&'static str, Vec<SecondInput>)> {
    vec![
        ("in_vram_generating", in_vram_generating()),
        ("in_vram_engines_invisible", in_vram_engines_invisible()),
        ("in_vram_load_on_other", in_vram_load_on_other()),
        ("offload_1_3x", offload_1_3x()),
        (
            "partial_offload_host_buffers",
            partial_offload_host_buffers(),
        ),
        ("cpu_only", cpu_only()),
        ("igpu_selected", igpu_selected()),
        ("game_holds_vram", game_holds_vram()),
        ("kv_growth", kv_growth()),
        ("runner_drops_out", runner_drops_out()),
    ]
}
