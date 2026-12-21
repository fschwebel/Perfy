//! Classifier property tests (docs/design/analytics.md §13): S never decreases when a saturation input rises;
//! all-idle input gives 0 episodes; S alternating .55/.65 gives at most 1 episode; missing signals lower
//! confidence and never panic.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use perfy_analyze::explain::explain;
use perfy_analyze::inventory::{ClassifierConfig, DisplayInfo, Inventory};
use perfy_analyze::label::{LabelReason, State};
use perfy_analyze::pipeline::{TickLabel, classify};
use perfy_analyze::score::{self, FrameView, ResourceId, ScoreContext, VramEvidence};
use perfy_analyze::signals::{
    DiskSignals, GpuSignals, NetSignals, ProcessGpu, ProcessSample, SecondInput, ThreadSample,
};
use perfy_analyze::workload::{Workload, WorkloadDecision, WorkloadRule};
use perfy_model::time::Timestamp;
use perfy_testkit::{Rng, check};
use std::cell::Cell;

const CASES: u64 = 2_000;

fn maybe(rng: &mut Rng, lo: f64, hi: f64) -> Option<f64> {
    (!rng.chance(0.15)).then(|| lo + rng.unit_f64() * (hi - lo))
}

/// Raises a value by a random positive amount.
fn raise(rng: &mut Rng, v: f64, scale: f64) -> f64 {
    v + rng.unit_f64() * scale + f64::EPSILON
}

fn ok(before: Option<f64>, after: Option<f64>, what: &str) -> Result<(), String> {
    match (before, after) {
        (Some(b), Some(a)) if a + 1e-12 < b => Err(format!("{what}: S fell from {b} to {a}")),
        (Some(b), None) => Err(format!("{what}: S {b} became unknown")),
        _ => Ok(()),
    }
}

fn ctx<'a>(inv: &'a Inventory, vram: &'a [VramEvidence]) -> ScoreContext<'a> {
    ScoreContext {
        inv,
        wan_bps: None,
        workload: None,
        frames: None,
        frames_applicable: false,
        vram,
        render_gpu: inv.dgpu(),
        model_gpu: inv.dgpu(),
    }
}

fn cpu_input(rng: &mut Rng) -> SecondInput {
    let mut i = SecondInput::empty(Timestamp::from_secs(1));
    i.cpu.busy = maybe(rng, 0.0, 1.1);
    i.cpu.busy_core = maybe(rng, 0.0, 1.1);
    i.cpu.ready_threads = maybe(rng, 0.0, 400.0);
    i.cpu.unparked = (!rng.chance(0.2)).then(|| 1 + rng.below(32) as u32);
    i
}

#[test]
fn cpu_all_never_decreases_when_load_rises() {
    let inv = Inventory::reference_machine();
    check("cpu-all-monotone", CASES, |rng, _| {
        let i = cpu_input(rng);
        let before = score::cpu_all(&i, &ctx(&inv, &[])).s;
        let mut j = i.clone();
        match rng.below(3) {
            0 => j.cpu.busy = j.cpu.busy.map(|v| raise(rng, v, 0.3)),
            1 => j.cpu.busy_core = j.cpu.busy_core.map(|v| raise(rng, v, 0.3)),
            _ => j.cpu.ready_threads = j.cpu.ready_threads.map(|v| raise(rng, v, 100.0)),
        }
        ok(before, score::cpu_all(&j, &ctx(&inv, &[])).s, "CPU_ALL")
    });
}

#[test]
fn cpu_1t_never_decreases_when_the_top_thread_rises() {
    let inv = Inventory::reference_machine();
    check("cpu-1t-monotone", CASES, |rng, _| {
        let mut i = cpu_input(rng);
        let fg = rng.chance(0.5);
        let p = ProcessSample {
            key: key(42),
            image: "app.exe".into(),
            cpu: 1.0,
            saturated_threads: rng.below(4) as u32,
            top_thread: Some(ThreadSample {
                tid: 1,
                busy: rng.unit_f64(),
            }),
            ..ProcessSample::default()
        };
        i.processes = Some(vec![p]);
        if fg {
            i.session.foreground = Some(key(42));
        }
        let before = score::cpu_1t(&i, &ctx(&inv, &[])).s;
        let mut j = i.clone();
        if let Some(t) = j
            .processes
            .as_mut()
            .and_then(|p| p.first_mut())
            .and_then(|p| p.top_thread.as_mut())
        {
            t.busy = raise(rng, t.busy, 0.3);
        }
        ok(before, score::cpu_1t(&j, &ctx(&inv, &[])).s, "CPU_1T")
    });
}

#[test]
fn mem_and_commit_never_decrease_under_more_pressure() {
    check("mem-commit-monotone", CASES, |rng, _| {
        let mut i = SecondInput::empty(Timestamp::from_secs(1));
        i.mem.available = maybe(rng, 0.0, 0.3);
        i.mem.pages_input_per_s = maybe(rng, 0.0, 4000.0);
        i.mem.commit = maybe(rng, 0.8, 1.0);
        let (m0, c0) = (score::mem(&i).s, score::commit(&i).s);
        let mut j = i.clone();
        match rng.below(3) {
            0 => j.mem.available = j.mem.available.map(|a| a - rng.unit_f64() * 0.1),
            1 => j.mem.pages_input_per_s = j.mem.pages_input_per_s.map(|h| raise(rng, h, 1000.0)),
            _ => j.mem.commit = j.mem.commit.map(|c| raise(rng, c, 0.05)),
        }
        ok(m0, score::mem(&j).s, "MEM")?;
        ok(c0, score::commit(&j).s, "COMMIT")
    });
}

fn game_decision() -> WorkloadDecision {
    WorkloadDecision {
        workload: Workload::Game,
        rule: WorkloadRule::GameMode,
        members: vec![key(500)],
    }
}

#[test]
fn gpu_and_vram_never_decrease_when_load_rises() {
    let inv = Inventory::reference_machine();
    let decision = game_decision();
    check("gpu-vram-monotone", CASES, |rng, _| {
        let g = GpuSignals {
            adapter: 0,
            util_3d: maybe(rng, 0.0, 1.0),
            util_compute: maybe(rng, 0.0, 1.0),
            local_bytes: (!rng.chance(0.15)).then(|| (rng.unit_f64() * DGPU_BYTES as f64) as u64),
            ..GpuSignals::default()
        };
        let mut i = SecondInput::empty(Timestamp::from_secs(1));
        let f = 5.0 + rng.unit_f64() * 30.0;
        i.frames = rng
            .chance(0.5)
            .then(|| frames(500, f, f * 0.5, f * rng.unit_f64()));
        let fv = FrameView::from_input(&i, &inv, Some(&decision));
        let ev = [VramEvidence {
            s: maybe(rng, 0.0, 0.2),
            evictions_rising: Some(rng.chance(0.3)),
            nonlocal_growing: rng.chance(0.3),
            top_saturated_threads: Some(rng.below(16) as u32),
        }];
        let c = ScoreContext {
            workload: Some(&decision),
            frames: fv,
            frames_applicable: true,
            ..ctx(&inv, &ev)
        };
        let g0 = score::gpu(&g, &c).s;
        let v0 = score::vram(&g, &c).0.s;
        let mut h = g;
        let mut ev2 = ev;
        let mut fv2 = fv;
        match rng.below(4) {
            0 => h.util_3d = h.util_3d.map(|v| raise(rng, v, 0.3)),
            1 => h.util_compute = h.util_compute.map(|v| raise(rng, v, 0.3)),
            2 => h.local_bytes = h.local_bytes.map(|b| b.saturating_add(rng.below(2 << 30))),
            _ => {
                ev2[0].s = ev2[0].s.map(|s| raise(rng, s, 0.05));
                if let Some(f) = fv2.as_mut() {
                    f.gpu_busy = f.gpu_busy.map(|b| raise(rng, b, 5.0));
                }
            }
        }
        let c2 = ScoreContext {
            workload: Some(&decision),
            frames: fv2,
            frames_applicable: true,
            ..ctx(&inv, &ev2)
        };
        ok(g0, score::gpu(&h, &c2).s, "GPU")?;
        ok(v0, score::vram(&h, &c2).0.s, "VRAM")
    });
}

#[test]
fn disk_and_net_never_decrease_when_load_rises() {
    let inv = Inventory::reference_machine();
    check("disk-net-monotone", CASES, |rng, _| {
        let d = DiskSignals {
            disk: rng.below(2) as usize,
            busy: maybe(rng, 0.0, 1.0),
            latency_ms: maybe(rng, 0.0, 60.0),
            queue: maybe(rng, 0.0, 10.0),
            read_bytes_per_s: maybe(rng, 0.0, 15e9),
            write_bytes_per_s: maybe(rng, 0.0, 15e9),
            avg_transfer_bytes: maybe(rng, 4096.0, 1e6),
            ..DiskSignals::default()
        };
        let n = NetSignals {
            interface: 0,
            rx_bytes_per_s: maybe(rng, 0.0, 2e8),
            tx_bytes_per_s: maybe(rng, 0.0, 2e8),
            phy_bps: maybe(rng, 1e8, 2e9),
            ..NetSignals::default()
        };
        let c = ctx(&inv, &[]);
        let (d0, n0) = (score::disk(&d, &c).s, score::net(&n, &c).s);
        let mut e = d;
        let mut m = n;
        match rng.below(5) {
            0 => e.busy = e.busy.map(|b| raise(rng, b, 0.3)),
            1 => e.latency_ms = e.latency_ms.map(|l| raise(rng, l, 20.0)),
            2 => e.queue = e.queue.map(|q| raise(rng, q, 3.0)),
            3 => e.write_bytes_per_s = e.write_bytes_per_s.map(|w| raise(rng, w, 2e9)),
            _ => m.rx_bytes_per_s = m.rx_bytes_per_s.map(|r| raise(rng, r, 5e7)),
        }
        ok(d0, score::disk(&e, &c).s, "DISK")?;
        ok(n0, score::net(&m, &c).s, "NET")
    });
}

/// A random idle second: every gate input below its threshold, some signals missing.
fn idle_second(rng: &mut Rng, t: i64) -> SecondInput {
    let mut i = base(t);
    i.cpu.busy = maybe(rng, 0.0, 0.099);
    i.cpu.busy_core = maybe(rng, 0.0, 0.2);
    i.mem.available = maybe(rng, 0.11, 0.9);
    i.mem.commit = maybe(rng, 0.0, 1.0);
    if let Some(g) = i.gpus.first_mut() {
        g.util_3d = maybe(rng, 0.0, 0.149);
        g.util_compute = maybe(rng, 0.0, 0.149);
    }
    for d in &mut i.disks {
        d.busy = maybe(rng, 0.0, 0.199);
        d.read_bytes_per_s = maybe(rng, 0.0, 20e6);
        d.write_bytes_per_s = maybe(rng, 0.0, 20e6);
        d.latency_ms = maybe(rng, 0.0, 50.0);
        d.queue = maybe(rng, 0.0, 3.0);
    }
    if rng.chance(0.3) {
        i.nets.clear();
    }
    if rng.chance(0.5) {
        add(
            &mut i,
            [threaded(
                900,
                "svc.exe",
                1.0,
                rng.unit_f64(),
                rng.below(3) as u32,
            )],
        );
    }
    if rng.chance(0.1) {
        i.processes = None;
    }
    i
}

#[test]
fn all_idle_input_gives_no_episode() {
    check("all-idle-no-episode", 300, |rng, _| {
        let n = 30 + rng.below(300) as i64;
        let inputs: Vec<SecondInput> = (0..n).map(|t| idle_second(rng, t)).collect();
        let (labels, episodes) = run(&inputs);
        if let Some(l) = labels.iter().find(|l| l.state != State::Idle) {
            return Err(format!("second {:?} is {:?}", l.t, l.state));
        }
        if episodes.is_empty() {
            Ok(())
        } else {
            Err(format!("{} episodes", episodes.len()))
        }
    });
}

/// `u` giving CPU_ALL = ramp(u, .80, .97) = `s`.
fn busy_for(s: f64) -> f64 {
    0.80 + s * 0.17
}

#[test]
fn scores_alternating_around_onset_give_at_most_one_episode() {
    check("alternating-at-most-one-episode", 300, |rng, _| {
        let lead = rng.below(40) as i64;
        let len = 1 + rng.below(400) as i64;
        let tail = rng.below(40) as i64;
        let phase = rng.below(2) as i64;
        let disk = rng.chance(0.5);
        let inputs: Vec<SecondInput> = (0..lead + len + tail)
            .map(|t| {
                let mut i = base(t);
                if (lead..lead + len).contains(&t) {
                    let s = if (t + phase) % 2 == 0 { 0.55 } else { 0.65 };
                    if disk {
                        i.cpu.busy = Some(0.05);
                        if let Some(d) = i.disks.get_mut(1) {
                            d.busy = Some(0.80 + s * 0.17);
                            d.queue = Some(1.0);
                        }
                    } else {
                        i.cpu.busy = Some(busy_for(s));
                        i.cpu.busy_core = None;
                        i.cpu.ready_threads = None;
                    }
                }
                i
            })
            .collect();
        let (_, episodes) = run(&inputs);
        if episodes.len() <= 1 {
            Ok(())
        } else {
            Err(format!("{} episodes: {episodes:?}", episodes.len()))
        }
    });
}

fn wild(rng: &mut Rng) -> Option<f64> {
    match rng.below(8) {
        0 => None,
        1 => Some(f64::NAN),
        2 => Some([f64::INFINITY, f64::NEG_INFINITY, -1.0, 1e300, -0.0][rng.below(5) as usize]),
        _ => Some(rng.unit_f64() * [1.0, 10.0, 1e3, 1e10][rng.below(4) as usize]),
    }
}

/// The images of the busy process of [`wild_second`], one for each workload rule that a program starts: a game (a
/// presenting foreground), an inference runtime, a compiler, a virtual machine, a browser, a VR compositor and a
/// renderer. RENDER (2026-11-03) had none until item 526, so these properties never gave its rule their hostile
/// values; `hostile_and_missing_inputs_never_panic` fails while a workload gets no second (BC-3428).
const PROGRAMS: [&str; 7] = [
    "game.exe",
    "ollama.exe",
    "cl.exe",
    "vmmem",
    "msedge.exe",
    "OVRServer_x64.exe",
    "blender.exe",
];

fn wild_second(rng: &mut Rng, t: i64) -> SecondInput {
    let mut i = base(t);
    i.cpu.busy = wild(rng);
    i.cpu.busy_core = wild(rng);
    i.cpu.ready_threads = wild(rng);
    i.cpu.unparked = rng.chance(0.5).then(|| rng.below(40) as u32);
    i.cpu.parked_max_busy = wild(rng);
    i.cpu.max_lp_busy = wild(rng);
    i.cpu.freq_mhz = wild(rng);
    i.cpu.package_power_w = wild(rng);
    i.cpu.ccd_busy = (0..rng.below(4))
        .map(|_| wild(rng).unwrap_or(0.0))
        .collect();
    if let Some(s) = i.cpu.sdk.as_mut() {
        s.ppt_w = wild(rng);
        s.ppt_limit_w = wild(rng);
        s.tctl_c = wild(rng);
    }
    i.mem.available = wild(rng);
    i.mem.commit = wild(rng);
    i.mem.pages_input_per_s = wild(rng);
    i.mem.compression_growth_bytes_per_s = wild(rng);
    i.mem.commit_bytes = rng.chance(0.5).then(|| rng.next_u64());
    i.mem.gpu_committed_bytes = rng.chance(0.5).then(|| rng.next_u64());
    if let Some(g) = i.gpus.first_mut() {
        g.adapter = rng.below(4) as usize;
        g.util_3d = wild(rng);
        g.util_compute = wild(rng);
        g.util_video_codec = wild(rng);
        g.local_bytes = rng.chance(0.7).then(|| rng.next_u64());
        g.evicted_bytes_total = rng.chance(0.7).then(|| rng.next_u64());
        g.board_power_w = wild(rng);
    }
    for d in &mut i.disks {
        d.disk = rng.below(4) as usize;
        d.busy = wild(rng);
        d.latency_ms = wild(rng);
        d.queue = wild(rng);
        d.write_bytes_per_s = wild(rng);
        d.nvme_thermal_events = rng.chance(0.5).then(|| rng.next_u64());
    }
    for n in &mut i.nets {
        n.interface = rng.below(3) as usize;
        n.rx_bytes_per_s = wild(rng);
        n.phy_bps = wild(rng);
        n.segments_sent_per_s = wild(rng);
        n.segments_retransmitted_per_s = wild(rng);
    }
    if rng.chance(0.5) {
        let mut f = frames(500, 16.0, 8.0, 8.0);
        f.frame_ms = wild(rng);
        f.gpu_busy_ms = wild(rng);
        f.cpu_busy_ms = wild(rng);
        f.cpu_wait_ms = wild(rng);
        f.frame_p99_ms = wild(rng);
        f.fps = wild(rng);
        f.dropped = wild(rng);
        f.sync_interval = [None, Some(0), Some(1), Some(4)][rng.below(4) as usize];
        i.frames = Some(f);
    }
    i.session.game_mode = [None, Some(true), Some(false)][rng.below(3) as usize];
    // Item 482: the display index is the agent's report (any index, listed or not).
    i.session.display =
        [None, Some(0), Some(1), Some(2), Some(15), Some(u8::MAX)][rng.below(6) as usize];
    let mut a = threaded(
        500,
        PROGRAMS[rng.below(PROGRAMS.len() as u64) as usize],
        wild(rng).unwrap_or(f64::NAN),
        wild(rng).unwrap_or(1.0),
        rng.below(40) as u32,
    );
    a.gpu.push(ProcessGpu {
        adapter: rng.below(3) as usize,
        util_3d: wild(rng).unwrap_or(0.0),
        util_compute: wild(rng).unwrap_or(0.0),
        util_video_codec: wild(rng).unwrap_or(0.0),
        local_bytes: rng.next_u64(),
        nonlocal_bytes: rng.next_u64(),
    });
    let mut b = process(501, "child.exe", 1.0);
    // Parent cycle: a <-> b.
    a.parent = Some(key(501));
    b.parent = Some(key(500));
    add(&mut i, [a, b]);
    if rng.chance(0.2) {
        i.processes = None;
    }
    i.session.foreground = rng.chance(0.7).then(|| key(500));
    i
}

/// A display refresh the OS could report: ordinary, zero, NaN, infinite, negative or absurd.
fn wild_refresh(rng: &mut Rng) -> f64 {
    [
        60.0,
        144.0,
        0.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -60.0,
        1e300,
        1e-300,
    ][rng.below(9) as usize]
}

fn wild_display(rng: &mut Rng) -> Option<DisplayInfo> {
    rng.chance(0.85).then(|| DisplayInfo {
        refresh_hz: wild_refresh(rng),
        vrr: rng.chance(0.5),
    })
}

/// Item 482: none to three listed displays, each with wild facts or none.
fn wild_displays(rng: &mut Rng) -> Vec<Option<DisplayInfo>> {
    (0..rng.below(4)).map(|_| wild_display(rng)).collect()
}

/// The invariants of every label, whatever the input (the fault battery, AGENTS.md section 15).
fn well_formed(labels: &[TickLabel]) -> Result<(), String> {
    for l in labels {
        if !l.confidence.is_finite() || !(0.0..=1.0).contains(&l.confidence) {
            return Err(format!("confidence {} out of range", l.confidence));
        }
        // Finite scores and headroom, a dominant resource among those on.
        if let Some((r, v)) = l.smoothed.iter().find(|(_, v)| !v.is_finite()) {
            return Err(format!("smoothed score of {r:?} is {v}"));
        }
        if l.headroom.is_some_and(|h| !h.is_finite()) {
            return Err(format!("headroom {:?}", l.headroom));
        }
        if let Some(d) = l.dominant
            && !l.on.contains(&d)
        {
            return Err(format!("dominant {d:?} is not among {:?}", l.on));
        }
    }
    Ok(())
}

/// Hostile and missing inputs never panic and give well-formed labels, and the campaign labels seconds of every
/// workload, so that each workload's rules meet the hostile values (item 526: RENDER never came up, BC-3428).
#[test]
fn hostile_and_missing_inputs_never_panic() {
    let cfg = ClassifierConfig::default();
    let mut labelled = std::collections::BTreeSet::new();
    check("hostile-inputs-no-panic", 300, |rng, _| {
        let mut inv = Inventory::reference_machine();
        inv.displays = wild_displays(rng);
        let n = 1 + rng.below(90) as i64;
        let mut t = 0;
        let inputs: Vec<SecondInput> = (0..n)
            .map(|_| {
                // Mostly consecutive ticks, sometimes a gap or a repeat.
                t += [1, 1, 1, 1, 0, 7][rng.below(6) as usize];
                wild_second(rng, t)
            })
            .collect();
        let (labels, _) = classify(&inputs, &inv, &cfg);
        well_formed(&labels)?;
        labelled.extend(labels.iter().filter_map(|l| l.workload));
        if let Some(last) = inputs.last() {
            let _ = explain(&inputs, &inv, &cfg, last.t).map(|e| e.render());
        }
        Ok(())
    });
    // BC-3412: only the whole campaign gathers every workload.
    if perfy_testkit::prop::whole_campaigns() {
        let missing: Vec<&Workload> = Workload::all()
            .iter()
            .filter(|w| !labelled.contains(*w))
            .collect();
        assert!(missing.is_empty(), "no second labelled {missing:?}");
    }
}

/// PG-06: on hostile seconds the render GPU is a discrete adapter of the inventory or none, and the first discrete one
/// when the second says nothing about the others (no process rows, no GPU memory, no busy value, NaN); two discrete
/// cards included, and hostile seconds classify without a panic on them.
#[test]
fn the_render_gpu_is_a_discrete_adapter_in_range_or_none() {
    use perfy_analyze::inventory::GpuKind;
    let cfg = ClassifierConfig::default();
    let mut two = Inventory::reference_machine();
    if let Some(g) = two.gpus.get_mut(1) {
        g.kind = GpuKind::Discrete;
    }
    let mut none = Inventory::reference_machine();
    for g in &mut none.gpus {
        g.kind = GpuKind::Integrated;
    }
    check("render-gpu-in-range", 1_000, |rng, _| {
        let i = wild_second(rng, 1);
        for inv in [&Inventory::reference_machine(), &two, &none] {
            let r = inv.render_gpu(&i);
            let discrete = |a: usize| inv.gpus.get(a).is_some_and(|g| g.kind == GpuKind::Discrete);
            if r.is_some_and(|a| !discrete(a)) || (r.is_none() && inv.dgpu().is_some()) {
                return Err(format!("render GPU {r:?} on {:?}", inv.gpus));
            }
        }
        let mut blind = i.clone();
        blind.processes = None;
        // Item 408 (BC-3142): every reading of the load the choice reads (`GpuSignals::load`) is blank.
        for g in &mut blind.gpus {
            g.util = Some(f64::NAN);
            g.util_3d = None;
            g.util_compute = None;
            g.util_other = None;
            g.util_vendor = Some(f64::NAN);
        }
        if two.render_gpu(&blind) != two.dgpu() {
            return Err("without signals the render GPU is the first discrete one".to_owned());
        }
        let (labels, _) = classify(&[i], &two, &cfg);
        well_formed(&labels)
    });
}

/// A GAME second held by a spin-waiting limiter at `f` ms (DEC-150): the CPU busy for the whole frame, the GPU for
/// most of it, no dropped frames.
fn spin_second(t: i64, f: f64) -> SecondInput {
    let mut i = base(t);
    i.session.foreground = Some(key(500));
    i.session.game_mode = Some(true);
    i.cpu.busy = Some(0.06);
    i.cpu.busy_core = Some(0.1);
    i.cpu.max_lp_busy = Some(0.99);
    add(
        &mut i,
        [on_dgpu(
            threaded(500, "game.exe", 1.1, 0.99, 1),
            ProcessGpu {
                util_3d: 0.86,
                local_bytes: 8 * GIB,
                ..ProcessGpu::default()
            },
        )],
    );
    let mut fr = frames(500, f, f - 0.2, f * 0.86);
    fr.cpu_wait_ms = Some(0.1);
    fr.sync_interval = Some(0);
    fr.dropped = Some(0.0);
    fr.frame_p99_ms = Some(f * 1.1);
    i.frames = Some(fr);
    i
}

/// N3S-F04: runs of 10 to 30 pinned seconds (the evaluation path of the spin-waiting limiter rule: target, sort,
/// nearest rank, spread, excursion), a display refresh that may be 0, NaN or infinite, and wild values in single
/// fields of single seconds: never a panic, well-formed labels, and the rule is reached.
#[test]
fn pinned_spin_runs_with_wild_single_fields_never_panic() {
    let cfg = ClassifierConfig::default();
    let caps = [30.0, 60.0, 72.0, 90.0, 120.0, 144.0, 165.0, 240.0];
    let spin_seconds = Cell::new(0_u64);
    check("pinned-spin-runs-wild-fields", 300, |rng, _| {
        let mut inv = Inventory::reference_machine();
        inv.displays = wild_displays(rng);
        let f = 1000.0 / caps[rng.below(8) as usize];
        let n = 10 + rng.below(21) as i64;
        let wild_share = [0.0, 0.05, 0.15][rng.below(3) as usize];
        let inputs: Vec<SecondInput> = (0..n)
            .map(|t| {
                let mut i = spin_second(t, f);
                if rng.chance(wild_share)
                    && let Some(fr) = i.frames.as_mut()
                {
                    let v = wild(rng);
                    match rng.below(8) {
                        0 => fr.frame_ms = v,
                        1 => fr.fps = v,
                        2 => fr.cpu_busy_ms = v,
                        3 => fr.gpu_busy_ms = v,
                        4 => fr.cpu_wait_ms = v,
                        5 => fr.frame_p99_ms = v,
                        6 => fr.dropped = v,
                        _ => {
                            fr.sync_interval =
                                [None, Some(0), Some(1), Some(7)][rng.below(4) as usize]
                        }
                    }
                }
                i
            })
            .collect();
        let (labels, _) = classify(&inputs, &inv, &cfg);
        well_formed(&labels)?;
        for l in &labels {
            if l.reason == Some(LabelReason::CappedSpin) {
                spin_seconds.set(spin_seconds.get() + 1);
                if l.state != State::Capped {
                    return Err(format!("CAPPED_SPIN in state {:?}", l.state));
                }
            }
        }
        if let Some(last) = inputs.last() {
            let _ = explain(&inputs, &inv, &cfg, last.t).map(|e| e.render());
        }
        Ok(())
    });
    // BC-3412: one replayed run holds at most 30 seconds.
    if perfy_testkit::prop::whole_campaigns() {
        assert!(
            spin_seconds.get() > 500,
            "the property must reach the rule: {} CAPPED_SPIN seconds",
            spin_seconds.get()
        );
    }
}

/// GPU-bound game second (F3) with every signal present.
fn gpu_bound(t: i64) -> SecondInput {
    let mut i = base(t);
    i.session.foreground = Some(key(500));
    i.session.game_mode = Some(true);
    i.cpu.busy = Some(0.25);
    add(
        &mut i,
        [on_dgpu(
            threaded(500, "game.exe", 6.0, 0.6, 0),
            ProcessGpu {
                util_3d: 0.9,
                local_bytes: 8 * GIB,
                ..ProcessGpu::default()
            },
        )],
    );
    i.frames = Some(frames(500, 8.3, 4.0, 8.0));
    if let Some(g) = i.gpus.first_mut() {
        g.util_3d = Some(0.92);
        g.board_power_w = Some(300.0);
    }
    i
}

/// Compile second (F2) with every signal present.
fn compile(t: i64) -> SecondInput {
    let mut i = base(t);
    i.cpu.busy = Some(0.93);
    i.cpu.busy_core = Some(0.95);
    i.cpu.ready_threads = Some(96.0);
    add(&mut i, [threaded(300, "cl.exe", 28.0, 0.99, 1)]);
    i
}

/// Memory-pressure second (F5) with every signal present.
fn pressure(t: i64) -> SecondInput {
    let mut i = base(t);
    i.cpu.busy = Some(0.3);
    i.mem.available = Some(0.04);
    i.mem.pages_input_per_s = Some(800.0);
    i.mem.compression_growth_bytes_per_s = Some(80e6);
    i
}

/// Drops one random signal of the dominant resource's coverage list.
fn drop_signal(which: usize, i: &mut SecondInput, choice: u64) {
    match which {
        0 => match choice {
            0 => {
                if let Some(g) = i.gpus.first_mut() {
                    g.board_power_w = None;
                    g.hotspot_c = None;
                }
            }
            1 => i.frames = None,
            2 => {
                if let Some(f) = i.frames.as_mut() {
                    f.gpu_busy_ms = None;
                }
            }
            _ => {
                if let Some(g) = i.gpus.first_mut() {
                    g.util_compute = None;
                }
            }
        },
        1 => match choice {
            0 => i.cpu.busy_core = None,
            1 => i.cpu.ready_threads = None,
            2 => i.cpu.unparked = None,
            _ => i.cpu.sdk = None,
        },
        _ => match choice {
            0 => i.mem.pages_input_per_s = None,
            1 => i.mem.commit = None,
            2 => i.mem.compression_growth_bytes_per_s = None,
            _ => i.mem.commit_limit_bytes = None,
        },
    }
}

#[test]
fn missing_signals_never_raise_confidence() {
    let builders: [fn(i64) -> SecondInput; 3] = [gpu_bound, compile, pressure];
    let expected = [ResourceId::gpu(0), ResourceId::CPU_ALL, ResourceId::MEM];
    check("missing-signals-lower-confidence", 300, |rng, _| {
        let which = rng.below(3) as usize;
        let build = builders[which];
        let full: Vec<SecondInput> = (0..40).map(build).collect();
        let (full_labels, _) = run(&full);
        let reference = full_labels.last().ok_or("labels")?;
        if reference.dominant != Some(expected[which]) {
            return Err(format!(
                "scenario {which} dominant {:?}",
                reference.dominant
            ));
        }
        let mask: Vec<u64> = (0..1 + rng.below(3)).map(|_| rng.below(4)).collect();
        let degraded: Vec<SecondInput> = full
            .iter()
            .map(|f| {
                let mut f = f.clone();
                for &c in &mask {
                    drop_signal(which, &mut f, c);
                }
                f
            })
            .collect();
        let (labels, _) = run(&degraded);
        let l = labels.last().ok_or("labels")?;
        if l.dominant != reference.dominant {
            return Ok(());
        }
        if l.confidence <= reference.confidence + 1e-12 {
            Ok(())
        } else {
            Err(format!(
                "scenario {which}, dropped {mask:?}: confidence rose from {} to {}",
                reference.confidence, l.confidence
            ))
        }
    });
}
