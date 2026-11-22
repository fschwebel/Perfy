//! The input traces of fixtures F1-F15 (docs/design/analytics.md §13), shared by `tests/fixtures.rs` (offline
//! classifier) and the collector's offline = online test (`perfy-collector` `offline_tests.rs`, which includes
//! this module by path). Each fixture states why it is synthetic in `tests/fixtures.rs`.

#![allow(dead_code)]

use super::*;
use perfy_analyze::SecondInput;
use perfy_analyze::signals::{ProcessGpu, SdkSignals, ThreadSample};

pub const GAME: u32 = 500;

/// The game process of F3/F4/F9/F10: foreground, under Game Mode unless the fixture says otherwise.
pub fn game_second(t: i64, cpu: f64, thread: f64, util_3d: f64) -> SecondInput {
    let mut i = base(t);
    i.session.foreground = Some(key(GAME));
    i.session.game_mode = Some(true);
    add(
        &mut i,
        [on_dgpu(
            threaded(GAME, "game.exe", cpu, thread, u32::from(thread >= 0.9)),
            ProcessGpu {
                util_3d,
                local_bytes: 8 * GIB,
                nonlocal_bytes: GIB / 4,
                ..ProcessGpu::default()
            },
        )],
    );
    if let Some(g) = i.gpus.first_mut() {
        g.util_3d = Some(util_3d + 0.01);
    }
    i
}

pub fn f1() -> Vec<SecondInput> {
    trace(300, |t| {
        let mut i = base(t);
        if t == 100 || t == 101 {
            i.cpu.busy = Some(1.0);
            i.cpu.busy_core = Some(1.0);
        }
        i
    })
}

pub fn compile_second(t: i64, parked: bool) -> SecondInput {
    let mut i = base(t);
    if !(30..330).contains(&t) {
        return i;
    }
    let busy = if t % 2 == 0 { 0.97 } else { 1.0 };
    i.cpu.busy = Some(if parked { 0.99 } else { busy });
    i.cpu.busy_core = Some(0.99);
    i.cpu.ready_threads = Some(if parked { 60.0 } else { 96.0 });
    i.cpu.max_lp_busy = Some(1.0);
    if parked {
        i.cpu.unparked = Some(16);
        i.cpu.parked_max_busy = Some(0.01);
        i.session.game_mode = Some(true);
    }
    if let Some(sdk) = i.cpu.sdk.as_mut() {
        sdk.ppt_w = Some(160.0);
        sdk.tctl_c = Some(82.0);
    }
    i.cpu.package_power_w = Some(150.0);
    let msbuild = 300;
    let mut procs = vec![process(msbuild, "MSBuild.exe", 0.5)];
    for n in 0..27 {
        let mut cl = threaded(301 + n, "cl.exe", 0.99, 0.99, 1);
        cl.parent = Some(key(msbuild));
        procs.push(cl);
    }
    procs.push(process(400, "MsMpEng.exe", 2.4));
    procs.push(process(401, "devenv.exe", 1.0));
    add(&mut i, procs);
    i
}

pub fn f2() -> Vec<SecondInput> {
    trace(400, |t| compile_second(t, false))
}

pub fn f2b() -> Vec<SecondInput> {
    trace(400, |t| compile_second(t, true))
}

pub fn gpu_bound_second(t: i64) -> SecondInput {
    let mut i = game_second(t, 6.0, 0.6, 0.97);
    i.cpu.busy = Some(0.25);
    i.cpu.busy_core = Some(0.3);
    i.frames = Some(frames(GAME, 8.3, 4.0, 8.0));
    if let Some(g) = i.gpus.first_mut() {
        g.util_3d = Some(0.98);
        g.board_power_w = Some(300.0);
        g.local_bytes = Some((0.72 * DGPU_BYTES as f64) as u64);
    }
    i
}

pub fn f3() -> Vec<SecondInput> {
    trace(120, gpu_bound_second)
}

/// F3b (LUI-12, BC-311): a GPU-bound game whose render thread reads as saturated, from a live capture
/// (dGPU 3D .98, board power 304 W, top thread .97 with k = 1, busy .14; PresentMon
/// F 9.15 ms, GPU busy 8.62 ms, CPU busy 3.4 ms, CPU wait 6.0 ms). CPU_1T and GPU both score 1.
pub fn gpu_bound_spinning_second(t: i64) -> SecondInput {
    let mut i = game_second(t, 1.2, 0.97, 0.97);
    i.cpu.busy = Some(0.14);
    i.cpu.busy_core = Some(0.2);
    i.cpu.max_lp_busy = Some(0.99);
    let mut fr = frames(GAME, 9.15, 3.4, 8.62);
    fr.cpu_wait_ms = Some(6.0);
    i.frames = Some(fr);
    if let Some(g) = i.gpus.first_mut() {
        g.util_3d = Some(0.98);
        g.board_power_w = Some(304.0);
    }
    i
}

pub fn f3b() -> Vec<SecondInput> {
    trace(60, gpu_bound_spinning_second)
}

pub fn main_thread_second(t: i64, presentmon: bool, game_mode: bool) -> SecondInput {
    let mut i = game_second(t, 3.5, 0.99, 0.45);
    i.session.game_mode = Some(game_mode);
    i.cpu.busy = Some(0.15);
    i.cpu.busy_core = Some(0.2);
    i.cpu.max_lp_busy = Some(if presentmon { 0.99 } else { 0.6 });
    add(&mut i, [process(600, "Discord.exe", 1.1)]);
    i.frames = presentmon.then(|| frames(GAME, 16.0, 15.6, 7.0));
    i
}

pub fn f4() -> Vec<SecondInput> {
    trace(60, |t| main_thread_second(t, true, true))
}

pub fn f4b() -> Vec<SecondInput> {
    trace(60, |t| main_thread_second(t, false, true))
}

/// The game runs on CCD1 (no V-Cache), which is not parked and busy 5 × CCD0 (X3D-PLACEMENT: misplaced).
pub fn f4c() -> Vec<SecondInput> {
    trace(120, |t| {
        let mut i = main_thread_second(t, true, false);
        i.cpu.ccd_busy = vec![0.05, 0.25];
        i
    })
}

/// The V-Cache driver placed the game: CCD1 parked (its 16 logical processors), the game on CCD0; Game Mode
/// off does not make it misplaced (X3D-PLACEMENT).
pub fn f4d() -> Vec<SecondInput> {
    trace(120, |t| {
        let mut i = main_thread_second(t, true, false);
        i.cpu.unparked = Some(16);
        i.cpu.ccd_busy = vec![0.3, 0.0];
        i.cpu.ccd_parked = vec![false, true];
        i
    })
}

pub fn f5() -> Vec<SecondInput> {
    trace(120, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.3);
        i.cpu.busy_core = Some(0.35);
        i.mem.available = Some(0.035);
        i.mem.commit = Some(0.93);
        i.mem.pages_input_per_s = Some(6000.0);
        i.mem.compression_growth_bytes_per_s = Some(80e6);
        i.mem.vm_working_set_bytes = Some(41 * GIB);
        if let Some(c) = i.disks.first_mut() {
            c.latency_ms = Some(12.0);
            c.queue = Some(6.0);
            c.busy = Some(0.9);
            c.read_bytes_per_s = Some(400e6);
        }
        let mut vm = process(700, "vmmem", 6.0);
        vm.private_bytes = 41 * GIB;
        add(&mut i, [vm]);
        i
    })
}

pub fn f5b() -> Vec<SecondInput> {
    trace(60, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.25);
        i.mem.commit = Some(0.99);
        i.mem.available = Some(0.45);
        i.mem.pages_input_per_s = Some(20.0);
        i
    })
}

pub fn f6() -> Vec<SecondInput> {
    trace(660, |t| {
        let mut i = base(t);
        if t < 600 {
            i.cpu.busy = Some(0.05);
            if let Some(d) = i.disks.get_mut(1) {
                let cliff = t >= 60;
                d.write_bytes_per_s = Some(if cliff { 25e6 } else { 180e6 });
                d.busy = Some(if cliff { 1.0 } else { 0.98 });
                d.queue = Some(if cliff { 8.0 } else { 1.5 });
                d.latency_ms = Some(if cliff { 350.0 } else { 8.0 });
                d.write_latency_ms = d.latency_ms;
                d.avg_transfer_bytes = Some(1_048_576.0);
            }
            let mut copy = process(800, "explorer.exe", 0.3);
            copy.io_bytes_per_s = 180e6;
            add(&mut i, [copy]);
        }
        i
    })
}

pub fn all_core_second(t: i64, sdk: bool) -> SecondInput {
    let mut i = base(t);
    i.cpu.busy = Some(1.0);
    i.cpu.busy_core = Some(1.0);
    i.cpu.ready_threads = Some(40.0);
    i.cpu.sdk = sdk.then_some(SdkSignals {
        ppt_w: Some(199.5),
        ppt_limit_w: Some(200.0),
        tdc_a: Some(140.0),
        tdc_limit_a: Some(160.0),
        edc_a: Some(180.0),
        edc_limit_a: Some(225.0),
        tctl_c: Some(88.0),
        chtc_limit_c: Some(95.0),
    });
    i.cpu.package_power_w = Some(196.0);
    add(&mut i, [threaded(900, "stress.exe", 31.5, 1.0, 32)]);
    i
}

/// LV-03: a second of a collection stall under load, as the live audit of 0.1.798 exported it (three
/// seconds): only `emi`, `nvme`, `power` and `analytics` reached the store, so the second has the
/// package power and the drives' health, and no CPU busy time, process section, GPU, disk activity, network or
/// memory reading.
pub fn stalled_second(t: i64) -> SecondInput {
    let mut i = SecondInput::empty(perfy_model::time::Timestamp::from_secs(t));
    i.cpu.package_power_w = Some(196.0);
    i.disks = base(t)
        .disks
        .into_iter()
        .map(|d| perfy_analyze::signals::DiskSignals {
            disk: d.disk,
            nvme_thermal_events: d.nvme_thermal_events,
            composite_c: d.composite_c,
            wctemp_c: d.wctemp_c,
            ..perfy_analyze::signals::DiskSignals::default()
        })
        .collect();
    i
}

/// LV-03: 120 s of an all-core build with a stall of three seconds at 60-62 s ([`stalled_second`]).
pub fn build_with_stall() -> Vec<SecondInput> {
    trace(120, |t| {
        if (60..63).contains(&t) {
            stalled_second(t)
        } else {
            all_core_second(t, true)
        }
    })
}

pub fn f7() -> Vec<SecondInput> {
    trace(120, |t| all_core_second(t, true))
}

/// F7 without the SDK (F19, CS-F01): no measured limit, so the plateau rule decides. The clock drops 11.5 % after
/// 20 s at a steady 196 W: `probable_power_limit` (inferred) from 20 s after the drop.
pub fn f7_without_sdk() -> Vec<SecondInput> {
    trace(120, |t| {
        let mut i = all_core_second(t, false);
        i.cpu.freq_mhz = Some(if t < 20 { 5200.0 } else { 4600.0 });
        i
    })
}

pub fn f8() -> Vec<SecondInput> {
    trace(130, |t| {
        let mut i = all_core_second(t, true);
        if let Some(sdk) = i.cpu.sdk.as_mut() {
            sdk.ppt_w = Some(170.0);
            sdk.tctl_c = Some(if t >= 10 { 95.0 } else { 85.0 });
        }
        i.cpu.package_power_w = Some(165.0);

        i.cpu.freq_mhz = Some(if t >= 10 { 4600.0 } else { 5200.0 });
        i
    })
}

/// COOLING-REF (DEC-152) fixtures: an all-core run at 170 W with Tctl reaching 95 °C after 15 s and the given clock
/// (MHz) per second.
pub fn cooling(clock: impl Fn(i64) -> Option<f64>) -> Vec<SecondInput> {
    cooling_run(130, clock)
}

/// [`cooling`] over `n` seconds.
pub fn cooling_run(n: i64, clock: impl Fn(i64) -> Option<f64>) -> Vec<SecondInput> {
    trace(n, |t| {
        let mut i = all_core_second(t, true);
        if let Some(sdk) = i.cpu.sdk.as_mut() {
            sdk.ppt_w = Some(170.0);
            sdk.tctl_c = Some(if t >= 15 { 95.0 } else { 80.0 });
        }
        i.cpu.package_power_w = Some(165.0);
        i.cpu.freq_mhz = clock(t);
        i
    })
}

pub fn spill_second(t: i64) -> SecondInput {
    let mut i = game_second(t, 4.0, 0.7, 0.80);
    i.cpu.busy = Some(0.2);
    let mut fr = frames(GAME, 15.0, 6.0, 11.0);
    fr.frame_p99_ms = Some(15.0 * 3.2);
    i.frames = Some(fr);
    let nonlocal = if t < 30 {
        0.4
    } else {
        (0.4 + 2.2 * (t - 30) as f64 / 60.0).min(2.6)
    };
    if let Some(p) = i
        .processes
        .as_mut()
        .and_then(|p| p.iter_mut().find(|p| p.key == key(GAME)))
        && let Some(g) = p.gpu.first_mut()
    {
        g.local_bytes = (0.95 * DGPU_BYTES as f64) as u64;
        g.nonlocal_bytes = (nonlocal * GIB as f64) as u64;
    }
    if let Some(g) = i.gpus.first_mut() {
        g.local_bytes = Some((0.987 * DGPU_BYTES as f64) as u64);
        g.util_3d = Some(0.80);
    }
    i
}

pub fn f9() -> Vec<SecondInput> {
    trace(180, spill_second)
}

pub fn f9b() -> Vec<SecondInput> {
    trace(90, |t| {
        let mut i = game_second(t, 4.0, 0.7, 0.96);
        i.frames = Some(frames(GAME, 15.0, 6.0, 14.0));
        if let Some(g) = i.gpus.first_mut() {
            g.util_3d = Some(0.97);
            g.local_bytes = Some((0.98 * DGPU_BYTES as f64) as u64);
        }
        i
    })
}

pub fn presenting_second(t: i64, f: f64, gpu_busy: f64, util_3d: f64) -> SecondInput {
    let mut i = game_second(t, 2.0, 0.5, util_3d);
    i.cpu.busy = Some(0.12);
    i.frames = Some(frames(GAME, f, 6.0, gpu_busy));
    i
}

pub fn f10() -> Vec<SecondInput> {
    trace(120, |t| presenting_second(t, 16.67, 8.0, 0.48))
}

pub fn f10b() -> Vec<SecondInput> {
    trace(60, |t| presenting_second(t, 33.3, 20.5, 0.6))
}

/// F10c with a 60 fps cap and sync interval 0.
pub fn f10c_60() -> Vec<SecondInput> {
    trace(60, |t| {
        let mut i = presenting_second(t, 16.67, 6.0, 0.36);
        if let Some(f) = i.frames.as_mut() {
            f.cpu_wait_ms = Some(8.3);
            f.sync_interval = Some(0);
        }
        i
    })
}

/// F10c with a 50 fps cap and no sync interval.
pub fn f10c_50() -> Vec<SecondInput> {
    trace(60, |t| {
        let mut i = presenting_second(t, 20.0, 6.0, 0.30);
        if let Some(f) = i.frames.as_mut() {
            f.cpu_wait_ms = Some(10.0);
        }
        i
    })
}

pub fn f11() -> Vec<SecondInput> {
    trace(60, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.375);
        i.cpu.busy_core = Some(0.75);
        i.cpu.ready_threads = Some(2.0);
        add(
            &mut i,
            [on_dgpu(
                threaded(1000, "ollama.exe", 12.0, 1.0, 12),
                ProcessGpu {
                    util_compute: 0.35,
                    local_bytes: (0.95 * DGPU_BYTES as f64) as u64,
                    ..ProcessGpu::default()
                },
            )],
        );
        if let Some(g) = i.gpus.first_mut() {
            g.util_3d = Some(0.02);
            g.util_compute = Some(0.35);
            g.local_bytes = Some((0.97 * DGPU_BYTES as f64) as u64);
        }
        i
    })
}

pub fn f12() -> Vec<SecondInput> {
    trace(60, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.12);
        i.session.foreground = Some(key(1100));
        add(
            &mut i,
            [on_dgpu(
                process(1100, "msedge.exe", 1.5),
                ProcessGpu {
                    util_3d: 0.05,
                    util_video_codec: 0.08,
                    ..ProcessGpu::default()
                },
            )],
        );
        if let Some(g) = i.gpus.first_mut() {
            g.util_3d = Some(0.08);
            g.util_video_codec = Some(0.08);
        }
        // Even if frame data reached the classifier, a browser is never a PresentMon target.
        i.frames = Some(frames(1100, 16.67, 2.0, 2.0));
        i
    })
}

pub fn vr_second(t: i64, util_3d: f64, codec: f64) -> SecondInput {
    let mut i = base(t);
    i.cpu.busy = Some(0.2);
    i.session.foreground = Some(key(1200));
    add(
        &mut i,
        [
            on_dgpu(
                process(1200, "vrgame.exe", 3.0),
                ProcessGpu {
                    util_3d: util_3d - 0.02,
                    local_bytes: 6 * GIB,
                    ..ProcessGpu::default()
                },
            ),
            on_dgpu(
                process(1201, "OVRServer_x64.exe", 0.5),
                ProcessGpu {
                    util_3d: 0.02,
                    util_video_codec: codec,
                    ..ProcessGpu::default()
                },
            ),
        ],
    );
    if let Some(g) = i.gpus.first_mut() {
        g.util_3d = Some(util_3d);
        g.util_video_codec = Some(codec);
        // As the sources read it (REL-F05): PDH's overall value is the busiest engine, the encoder's included;
        // the vendor library's counts the graphics work only.
        g.util = Some(util_3d.max(codec));
        g.util_vendor = Some(util_3d);
    }
    // PresentMon sees the 60 Hz desktop mirror.
    i.frames = Some(frames(1200, 16.67, 4.0, 5.0));
    i
}

pub fn f13() -> Vec<SecondInput> {
    trace(60, |t| vr_second(t, 0.97, 0.5))
}

pub fn f13b() -> Vec<SecondInput> {
    trace(60, |t| vr_second(t, 0.6, 0.98))
}

/// F13c (REL-F21): a GPU-bound headset game whose render thread spins at .97 while it waits for the GPU, as F3b's
/// does on the desktop. VR has no frame verdict, so CPU_1T and the GPU are both ON at S = 1.
pub fn vr_spinning_second(t: i64) -> SecondInput {
    let mut i = vr_second(t, 0.97, 0.1);
    i.cpu.max_lp_busy = Some(0.99);
    if let Some(game) = i
        .processes
        .as_mut()
        .and_then(|ps| ps.iter_mut().find(|p| p.key.pid == 1200))
    {
        game.top_thread = Some(ThreadSample {
            tid: 12_001,
            busy: 0.97,
        });
        game.saturated_threads = 1;
    }
    i
}

pub fn f13c() -> Vec<SecondInput> {
    trace(60, vr_spinning_second)
}

pub fn f14() -> Vec<SecondInput> {
    trace(60, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.5);
        i.cpu.busy_core = Some(1.0);
        i.cpu.max_lp_busy = Some(1.0);
        add(&mut i, [threaded(1300, "llama-server.exe", 16.0, 1.0, 16)]);
        i
    })
}

pub fn f15() -> Vec<SecondInput> {
    trace(3600, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.05);
        i.cpu.max_lp_busy = Some(1.0);
        add(&mut i, [threaded(1400, "svchost.exe", 1.0, 1.0, 1)]);
        i
    })
}

/// Every fixture trace, by name.
pub fn all() -> Vec<(&'static str, Vec<SecondInput>)> {
    vec![
        ("F1", f1()),
        ("F2", f2()),
        ("F2b", f2b()),
        ("F3", f3()),
        ("F3b", f3b()),
        ("F4", f4()),
        ("F4b", f4b()),
        ("F4c", f4c()),
        ("F4d", f4d()),
        ("F5", f5()),
        ("F5b", f5b()),
        ("F6", f6()),
        ("F7", f7()),
        ("F7 without SDK", f7_without_sdk()),
        ("F8", f8()),
        ("F9", f9()),
        ("F9b", f9b()),
        ("F10", f10()),
        ("F10b", f10b()),
        ("F10c 60 fps", f10c_60()),
        ("F10c 50 fps", f10c_50()),
        ("F11", f11()),
        ("F12", f12()),
        ("F13", f13()),
        ("F13b", f13b()),
        ("F14", f14()),
        ("F15", f15()),
    ]
}

/// F10d (SPIN-CAP, DEC-150): GAME seconds of the calibration evidence of 2026-10-14 (about 43 min).
pub const F10D_SECONDS: i64 = 2597;
/// PresentMon present-mode code 3, hardware independent flip (metrics.md `frame.present_mode`).
pub const HARDWARE_INDEPENDENT_FLIP: u8 = 3;
/// F10d's 20 s frame-time pattern: 15 seconds at 16.7 ms, 2 at 16.6 ms and 3 excursions at 17.6 ms, so that over
/// the trace p10 is 16.6 ms, p50 16.7 ms and p90 17.6 ms (nearest rank), and no 10 s run holds more than 2
/// excursions.
pub const F10D_PATTERN: [f64; 20] = [
    16.7, 16.7, 16.7, 17.6, 16.7, 16.7, 16.6, 16.7, 16.7, 16.7, 17.6, 16.7, 16.7, 16.6, 16.7, 16.7,
    17.6, 16.7, 16.7, 16.7,
];

/// F10d's frame time at second `t`.
pub fn f10d_frame_ms(t: i64) -> f64 {
    F10D_PATTERN[t.rem_euclid(20) as usize]
}

/// One second of F10d's capped game: the limiter spins, so the CPU is busy for the whole frame (16.5 of 16.7 ms)
/// and its main thread reads as saturated; the GPU is busy 14.4 ms (about 86 % of the frame).
pub fn spin_second(t: i64, f: f64) -> SecondInput {
    let mut i = game_second(t, 1.1, 0.99, 0.86);
    i.cpu.busy = Some(0.06);
    i.cpu.busy_core = Some(0.1);
    i.cpu.max_lp_busy = Some(0.99);
    let mut fr = frames(GAME, f, f - 0.2, 14.4);
    fr.cpu_wait_ms = Some(0.1);
    fr.sync_interval = Some(0);
    fr.present_mode = Some(HARDWARE_INDEPENDENT_FLIP);
    fr.dropped = Some(0.0);
    fr.frame_p99_ms = Some(f * 1.1);
    i.frames = Some(fr);
    i
}

/// F10d: the spin-waiting 60 fps limiter on a 60 Hz display (`tests/game_spin_cap.rs`, the collector's relabel
/// tests).
pub fn f10d() -> Vec<SecondInput> {
    trace(F10D_SECONDS, |t| spin_second(t, f10d_frame_ms(t)))
}
