use super::*;
use perfy_model::process::GpuUse;
use perfy_model::time::{QpcInstant, Timestamp};
use perfy_testkit::prop::check;
use perfy_win::nt::{
    PROCESS_ENTRY_SIZE, THREAD_ENTRY_SIZE, THREAD_STATE_READY, THREAD_STATE_WAITING,
};

const BASE: usize = 0x4000_0000;
const MIB: u64 = 1 << 20;

#[derive(Clone)]
struct T {
    tid: u64,
    create: i64,
    /// User + kernel time, 100 ns (all of it put in user time).
    time: i64,
    state: u32,
}

#[derive(Clone)]
struct P {
    name: &'static str,
    pid: u64,
    create: i64,
    cpu: i64,
    ws: u64,
    private: u64,
    read: u64,
    write: u64,
    handles: u32,
    parent: u64,
    threads: Vec<T>,
}

fn proc(name: &'static str, pid: u64) -> P {
    P {
        name,
        pid,
        create: 1_000 + pid as i64,
        cpu: 0,
        ws: MIB,
        private: MIB,
        read: 0,
        write: 0,
        handles: 10,
        parent: 4,
        threads: vec![thread(pid * 10, 0, THREAD_STATE_WAITING)],
    }
}

fn thread(tid: u64, time: i64, state: u32) -> T {
    T {
        tid,
        create: 7,
        time,
        state,
    }
}

fn put(b: &mut [u8], at: usize, bytes: &[u8]) {
    b[at..at + bytes.len()].copy_from_slice(bytes);
}

/// A class-5 buffer in the phnt x64 layout, names after the entries, as the kernel writes it.
fn class5(procs: &[P]) -> Vec<u8> {
    let sizes: Vec<usize> = procs
        .iter()
        .map(|p| PROCESS_ENTRY_SIZE + p.threads.len() * THREAD_ENTRY_SIZE)
        .collect();
    let names_at: usize = sizes.iter().sum();
    let names_len: usize = procs
        .iter()
        .map(|p| p.name.encode_utf16().count() * 2)
        .sum();
    let mut b = vec![0u8; names_at + names_len];
    let (mut at, mut name_at) = (0usize, names_at);
    for (i, (p, size)) in procs.iter().zip(&sizes).enumerate() {
        let next = if i + 1 == procs.len() {
            0
        } else {
            *size as u32
        };
        put(&mut b, at, &next.to_le_bytes());
        put(&mut b, at + 0x04, &(p.threads.len() as u32).to_le_bytes());
        put(&mut b, at + 0x20, &p.create.to_le_bytes());
        put(&mut b, at + 0x28, &p.cpu.to_le_bytes());
        let name_bytes = p.name.encode_utf16().count() * 2;
        put(&mut b, at + 0x38, &(name_bytes as u16).to_le_bytes());
        put(&mut b, at + 0x3A, &(name_bytes as u16).to_le_bytes());
        let ptr = if name_bytes == 0 {
            0
        } else {
            (BASE + name_at) as u64
        };
        put(&mut b, at + 0x40, &ptr.to_le_bytes());
        put(&mut b, at + 0x50, &p.pid.to_le_bytes());
        put(&mut b, at + 0x58, &p.parent.to_le_bytes());
        put(&mut b, at + 0x60, &p.handles.to_le_bytes());
        put(&mut b, at + 0x90, &p.ws.to_le_bytes());
        put(&mut b, at + 0xC8, &p.private.to_le_bytes());
        put(&mut b, at + 0xE8, &p.read.to_le_bytes());
        put(&mut b, at + 0xF0, &p.write.to_le_bytes());
        for (j, t) in p.threads.iter().enumerate() {
            let t_at = at + PROCESS_ENTRY_SIZE + j * THREAD_ENTRY_SIZE;
            put(&mut b, t_at + 0x08, &t.time.to_le_bytes());
            put(&mut b, t_at + 0x10, &t.create.to_le_bytes());
            put(&mut b, t_at + 0x30, &t.tid.to_le_bytes());
            put(&mut b, t_at + 0x44, &t.state.to_le_bytes());
        }
        for u in p.name.encode_utf16() {
            put(&mut b, name_at, &u.to_le_bytes());
            name_at += 2;
        }
        at += size;
    }
    b
}

fn perf(context_switches: u32, system_calls: u32) -> Option<SystemPerformance> {
    Some(SystemPerformance {
        context_switches,
        system_calls,
        available_pages: 0,
        committed_pages: 0,
        commit_limit_pages: 0,
    })
}

fn tick(
    tr: &mut Tracker,
    procs: &[P],
    p: Option<SystemPerformance>,
    dt: Option<f64>,
) -> TickValues {
    let b = class5(procs);
    tr.update(&ProcessSnapshot::new(&b, BASE), p, None, dt)
        .unwrap()
}

fn written(v: &TickValues) -> FrameWriter {
    let mut slots = Slots::new(SERIES.len());
    fill(v, &mut slots);
    let mut w = FrameWriter::new();
    slots.write(&mut w, SampleFlags::SOURCE_ERROR);
    w
}

fn entry(w: &FrameWriter, metric: &str) -> (Option<f64>, SampleFlags) {
    let i = SERIES.iter().position(|s| s.0 == metric).unwrap();
    let e = w.entries().iter().find(|e| e.0 == i).unwrap();
    (e.1, e.2)
}

fn row(tr: &Tracker, pid: u64) -> &ProcessRow {
    tr.last_tick().rows.iter().find(|r| r.pid == pid).unwrap()
}

/// The idle process, a busy compiler, the compression store and a quiet service.
fn machine() -> Vec<P> {
    let mut idle = proc("", 0);
    idle.threads = vec![thread(0, 9_000_000, 2), thread(1, 9_000_000, 2)];
    let mut cargo = proc("cargo.exe", 1200);
    cargo.threads = vec![
        thread(1201, 0, THREAD_STATE_READY),
        thread(1202, 0, THREAD_STATE_READY),
        thread(1203, 0, THREAD_STATE_WAITING),
    ];
    let mut mc = proc("Memory Compression", 2400);
    mc.ws = 512 * MIB;
    vec![idle, proc("System", 4), cargo, mc, proc("svc.exe", 900)]
}

/// `machine()` one second later: cargo's threads ran 0.95, 0.92 and 0.10 s, cargo read 4 MiB.
fn machine_later() -> Vec<P> {
    let mut m = machine();
    let cargo = &mut m[2];
    cargo.cpu = 19_700_000;
    cargo.read = 4 * MIB;
    cargo.threads[0].time = 9_500_000;
    cargo.threads[1].time = 9_200_000;
    cargo.threads[2].time = 1_000_000;
    m
}

#[test]
fn the_first_tick_has_counts_and_reset_rates() {
    let mut tr = Tracker::new();
    let v = tick(&mut tr, &machine(), perf(100, 200), None);
    assert_eq!((v.processes, v.threads, v.handles), (4, 6, 40));
    assert_eq!(v.ready_threads, 2);
    let w = written(&v);
    assert_eq!(
        entry(&w, "mem.compressed"),
        (Some(512.0 * MIB as f64), SampleFlags::NONE)
    );
    for m in [
        "cpu.context_switches",
        "cpu.system_calls",
        "cpu.thread.max_busy",
        "cpu.thread.saturated",
    ] {
        assert_eq!(entry(&w, m), (None, SampleFlags::RESET), "{m}");
    }
}

/// Item 259 (P-F16): the thread count of the collector's own row is given for the self-cost provider; a snapshot
/// without that row gives none.
#[test]
fn the_own_row_gives_its_thread_count() {
    let mut own = proc("perfy-collector.exe", 40);
    own.threads = (0..3)
        .map(|k| thread(400 + k, 0, THREAD_STATE_WAITING))
        .collect();
    let procs = [proc("a.exe", 8), own];
    let mut tr = Tracker::new();
    tr.own_pid = 40;
    let found = tick(&mut tr, &procs, None, None).own_threads;
    tr.own_pid = 12;
    let absent = tick(&mut tr, &procs, None, None).own_threads;
    assert_eq!((found, absent), (Some(3), None));
}

#[test]
fn the_idle_process_is_left_out_of_counts_and_threads() {
    let mut tr = Tracker::new();
    tick(&mut tr, &machine(), None, None);
    let mut later = machine();
    later[0].threads[0].time = 19_000_000;
    let v = tick(&mut tr, &later, None, Some(1.0));
    assert_eq!(v.processes, 4);
    assert_eq!(v.max_thread_busy, Some(0.0));
    assert!(tr.last_tick().rows.iter().all(|r| r.pid != 0));
}

#[test]
fn class2_rates_use_the_interval_and_survive_a_32_bit_wrap() {
    let mut tr = Tracker::new();
    tick(&mut tr, &machine(), perf(u32::MAX - 9, 1_000), None);
    let v = tick(&mut tr, &machine(), perf(10, 3_000), Some(2.0));
    assert_eq!(v.context_switches_per_s, Some(10.0));
    assert_eq!(v.system_calls_per_s, Some(1_000.0));
}

#[test]
fn rates_without_class2_counters_are_reset_but_thread_metrics_stay_valid() {
    let mut tr = Tracker::new();
    tick(&mut tr, &machine(), None, None);
    let v = tick(&mut tr, &machine_later(), None, Some(1.0));
    let w = written(&v);
    assert_eq!(
        entry(&w, "cpu.context_switches"),
        (None, SampleFlags::RESET)
    );
    assert!(entry(&w, "cpu.thread.max_busy").0.is_some());
}

#[test]
fn the_busiest_thread_and_its_saturated_siblings_are_derived() {
    let mut tr = Tracker::new();
    tick(&mut tr, &machine(), None, None);
    let v = tick(&mut tr, &machine_later(), None, Some(1.0));
    assert_eq!(v.max_thread_busy, Some(0.95));
    assert_eq!(v.saturated_threads, Some(2));
    let cargo = row(&tr, 1200);
    assert_eq!(cargo.cpu_time, Some(19_700_000));
    assert_eq!(cargo.io_read_bytes, Some(4 * MIB));
    assert_eq!(cargo.saturated_threads, 2);
    assert_eq!(cargo.busiest_thread_id, Some(1201));
    assert_eq!(&*cargo.image, "cargo.exe");
}

#[test]
fn a_thread_fraction_above_one_is_clamped_and_flagged() {
    let mut tr = Tracker::new();
    tick(&mut tr, &machine(), None, None);
    let mut later = machine();
    later[2].threads[0].time = 10_156_250;
    let w = written(&tick(&mut tr, &later, None, Some(1.0)));
    assert_eq!(
        entry(&w, "cpu.thread.max_busy"),
        (Some(1.0), SampleFlags::CLAMPED)
    );
}

#[test]
fn a_reused_pid_is_a_new_instance_without_deltas() {
    let mut tr = Tracker::new();
    tick(&mut tr, &machine(), None, None);
    let mut later = machine_later();
    later[2].create += 1;
    later[2].name = "rustc.exe";
    tick(&mut tr, &later, None, Some(1.0));
    let r = row(&tr, 1200);
    assert_eq!(
        &*r.image, "rustc.exe",
        "the name is decoded for the new instance"
    );
    assert_eq!((r.cpu_time, r.io_read_bytes), (None, None));
}

#[test]
fn a_counter_that_goes_backwards_gives_no_delta() {
    let mut tr = Tracker::new();
    tick(&mut tr, &machine_later(), None, None);
    let mut earlier = machine();
    earlier[2].private = 64 * MIB;
    tick(&mut tr, &earlier, None, Some(1.0));
    let r = row(&tr, 1200);
    assert_eq!((r.cpu_time, r.io_read_bytes), (None, None));
}

#[test]
fn resume_and_short_intervals_drop_the_baseline() {
    let mut tr = Tracker::new();
    tick(&mut tr, &machine(), perf(1, 1), None);
    let v = tick(&mut tr, &machine_later(), perf(5, 5), Some(0.01));
    assert_eq!(v.max_thread_busy, None);
    tr.reset();
    let v = tick(&mut tr, &machine_later(), perf(9, 9), Some(1.0));
    assert_eq!((v.context_switches_per_s, v.max_thread_busy), (None, None));
    assert_eq!(row(&tr, 1200).cpu_time, None);
}

#[test]
fn compression_is_zero_when_the_store_does_not_exist() {
    let mut tr = Tracker::new();
    let mut m = machine();
    m.remove(3);
    assert_eq!(tick(&mut tr, &m, None, None).compressed_bytes, 0);
}

#[test]
fn a_malformed_snapshot_is_an_error_and_keeps_the_baseline() {
    let mut tr = Tracker::new();
    tick(&mut tr, &machine(), None, None);
    let b = class5(&machine_later());
    let cut = &b[..PROCESS_ENTRY_SIZE * 2];
    assert!(
        tr.update(&ProcessSnapshot::new(cut, BASE), None, None, Some(1.0))
            .is_err()
    );
    let v = tick(&mut tr, &machine_later(), None, Some(2.0));
    assert_eq!(v.max_thread_busy, Some(0.475));
    assert_eq!(row(&tr, 1200).cpu_time, Some(19_700_000));
}

#[test]
fn truncated_or_corrupted_snapshots_never_panic() {
    let b = class5(&machine_later());
    check("process-provider-corrupt", 2_000, |rng, _| {
        let mut tr = Tracker::new();
        tick(&mut tr, &machine(), None, None);
        let mut c = b.clone();
        c.truncate(rng.below(b.len() as u64 + 1) as usize);
        for _ in 0..rng.below(8) {
            if !c.is_empty() {
                let at = rng.below(c.len() as u64) as usize;
                c[at] = rng.below(256) as u8;
            }
        }
        let _ = tr.update(&ProcessSnapshot::new(&c, BASE), None, None, Some(1.0));
        Ok(())
    });
}

fn ranked(pid: u64, cpu: Option<i64>, private: u64, io: u64) -> ProcessRow {
    ProcessRow {
        pid,
        create_time: 1,
        parent_pid: 4,
        image: Arc::from("x.exe"),
        cpu_time: cpu,
        working_set: 0,
        private_bytes: private,
        io_read_bytes: Some(io),
        io_write_bytes: None,
        threads: 1,
        max_thread_busy: None,
        busiest_thread_id: None,
        saturated_threads: 0,
        gpu: None,
        session: None,
        in_run: false,
        run_render: false,
    }
}

#[test]
fn the_top_n_union_ranks_each_resource_and_breaks_ties_by_pid() {
    // 30 processes: CPU high for pids 0..10, private bytes high for 20..30, I/O only on pid 15.
    let rows: Vec<ProcessRow> = (0..30u64)
        .map(|p| {
            let cpu = (p < 10).then_some(1_000 - p as i64);
            let private = if p >= 20 { 1_000 + p } else { 1 };
            ranked(p, cpu, private, if p == 15 { 9 } else { 0 })
        })
        .collect();
    let keep = select_top(&rows, 8);
    let expected: Vec<usize> = (0..8).chain([15]).chain(22..30).collect();
    assert_eq!(keep, expected);
    let ties: Vec<ProcessRow> = (0..12).map(|p| ranked(p, Some(5), 0, 0)).collect();
    assert_eq!(select_top(&ties, 3), [0, 1, 2]);
    assert!(select_top(&[ranked(1, None, 0, 0)], 8).is_empty());
}

fn gpu(util_3d: f64, util_video_codec: f64) -> Option<GpuUse> {
    Some(GpuUse {
        util_3d,
        util_compute: 0.0,
        util_video_codec,
    })
}

#[test]
fn gpu_users_are_ranked_as_a_fourth_resource_from_the_floor() {
    // CPU on pids 0..8 and private bytes on 10..18 fill the first unions; pid 20 decodes video at 6 %, pid 21
    // renders 3D at 45 %, pid 22 stays under the floor.
    let mut rows: Vec<ProcessRow> = (0..23u64)
        .map(|p| {
            let cpu = (p < 8).then_some(1_000 - p as i64);
            let private = if (10..18).contains(&p) { 1_000 + p } else { 1 };
            ranked(p, cpu, private, 0)
        })
        .collect();
    rows[20].gpu = gpu(0.0, 0.06);
    rows[21].gpu = gpu(0.45, 0.0);
    rows[22].gpu = gpu(GPU_RANK_MIN / 2.0, 0.0);
    let keep = select_top(&rows, 8);
    let expected: Vec<usize> = (0..8).chain(10..18).chain([20, 21]).collect();
    assert_eq!(keep, expected);
}

#[test]
fn gpu_use_is_joined_to_the_instance_of_its_pid() {
    let mut tr = Tracker::new();
    let mut game = proc("game.exe", 3000);
    game.private = 2048 * MIB;
    let procs = vec![proc("System", 4), game, proc("svc.exe", 900)];
    let mut by_pid = ByPid::new();
    by_pid.insert(3000, gpu(0.62, 0.0));
    by_pid.insert(900, None);
    let b = class5(&procs);
    tr.update(&ProcessSnapshot::new(&b, BASE), None, Some(&by_pid), None)
        .unwrap();
    assert_eq!(row(&tr, 3000).gpu, gpu(0.62, 0.0));
    assert_eq!(
        row(&tr, 900).gpu,
        None,
        "instances without a valid value yet"
    );
    assert_eq!(
        row(&tr, 4).gpu,
        gpu(0.0, 0.0),
        "no engine instance: no GPU use"
    );
    tick(&mut tr, &procs, None, Some(1.0));
    assert!(
        tr.last_tick().rows.iter().all(|r| r.gpu.is_none()),
        "without a collection, no GPU value"
    );
}

/// LUI-24: the rows and the "other" bucket of a tick add up to that tick's `proc.count` (the idle process in
/// neither), so a reader that takes both from one tick can show a split that adds up.
#[test]
fn the_rows_and_the_other_bucket_add_up_to_the_process_count() {
    let mut procs = machine();
    for pid in 0..40u64 {
        let mut p = proc("w.exe", 3000 + pid);
        p.private = (pid + 1) * MIB;
        procs.push(p);
    }
    let mut tr = Tracker::new();
    let v = tick(&mut tr, &procs, None, None);
    let t = tr.last_tick();
    assert_eq!(
        (t.rows.len() as u32 + t.other.processes, v.processes),
        (44, 44)
    );
}

#[test]
fn processes_outside_the_union_go_to_the_other_bucket() {
    let mut procs = vec![proc("System", 4)];
    for pid in 0..12u64 {
        let mut p = proc("w.exe", 100 + pid);
        p.private = (pid + 1) * MIB;
        procs.push(p);
    }
    let mut tr = Tracker::new();
    tick(&mut tr, &procs, None, None);
    let t = tr.last_tick();
    assert_eq!(t.rows.len(), TOP_N);
    assert_eq!(t.other.processes, 5);
    assert_eq!(t.other.private_bytes, (1 + 1 + 2 + 3 + 4) * MIB);
}

#[test]
fn series_are_system_wide_and_compression_is_on_mem() {
    let s = describe_series().unwrap();
    assert_eq!(s.len(), SERIES.len());
    assert!(s.iter().all(|d| d.key.source.as_str() == SOURCE));
    let compressed = &s[S_COMPRESSED];
    assert_eq!(compressed.key.metric.as_str(), "mem.compressed");
    assert_eq!(compressed.key.entity, EntityKey::memory());
    assert_eq!(compressed.unit, Unit::Byte);
    assert!(
        s[..S_COMPRESSED]
            .iter()
            .all(|d| d.key.entity == EntityKey::system())
    );
}

// --- os tests: hold on any Windows 11 PC ------------------------------------------------------------------------

fn ctx() -> TickCtx {
    TickCtx {
        tick: Timestamp::from_secs(1),
        qpc: QpcInstant(0),
        qpc_frequency: 10_000_000,
    }
}

#[test]
fn os_sampling_twice_gives_counts_then_rates() {
    let mut p = match ProcessProvider::new() {
        Ok(p) => p,
        Err(ProviderError::Unavailable { reason, .. }) => {
            assert_eq!(reason, ReasonCode::OsBuildNotAllowed);
            return;
        }
        Err(e) => panic!("{e}"),
    };
    let mut w = FrameWriter::new();
    p.sample(&ctx(), &mut w).unwrap();
    assert_eq!(w.entries().len(), SERIES.len());
    assert_eq!(
        entry(&w, "cpu.context_switches"),
        (None, SampleFlags::RESET)
    );
    assert!(entry(&w, "proc.count").0.unwrap() > 50.0);
    assert!(entry(&w, "proc.threads").0.unwrap() > entry(&w, "proc.count").0.unwrap());
    std::thread::sleep(std::time::Duration::from_millis(200));
    w.clear();
    p.sample(&ctx(), &mut w).unwrap();
    assert!(entry(&w, "cpu.context_switches").0.unwrap() > 0.0);
    assert!(entry(&w, "cpu.system_calls").0.unwrap() > 0.0);
    let busy = entry(&w, "cpu.thread.max_busy").0.unwrap();
    assert!((0.0..=1.0).contains(&busy));
    let t = p.last_tick();
    assert!(!t.rows.is_empty() && t.rows.len() <= perfy_model::process::MAX_ROWS);
    assert!(
        t.rows.iter().any(|r| r.gpu.is_some()) || p.gpu.is_none(),
        "the second sample carries GPU use when the counter opened"
    );
    assert!(
        t.rows.iter().all(|r| !r.image.contains('\\')),
        "image names only, no paths"
    );
    assert_eq!(
        Some(f64::from(t.rows.len() as u32 + t.other.processes)),
        entry(&w, "proc.count").0,
        "LUI-24: the rows and the other bucket of a tick add up to its process count"
    );
    assert_eq!(
        w.processes(),
        Some(t),
        "the rows are handed to the runtime with the values"
    );
}

/// R477-F12: an `os_` test holds on any Windows 11 PC, so a process provider or reader that does not start fails it,
/// unless this build of Windows is outside the layout allow-list (then the source is not supported here, by design).
fn not_supported_here(what: &str, e: &dyn std::fmt::Debug) {
    let build = perfy_win::nt::os_version().expect("the OS version").build;
    assert!(
        !perfy_win::nt::layout_allowed(build),
        "{what} does not start on build {build}, which the layout allow-list holds: {e:?}"
    );
    eprintln!("skipped: {what} is not supported on build {build}");
}

#[test]
fn os_resume_makes_the_next_rates_invalid() {
    let mut p = match ProcessProvider::new() {
        Ok(p) => p,
        Err(e) => return not_supported_here("the process provider", &e),
    };
    let mut w = FrameWriter::new();
    p.sample(&ctx(), &mut w).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    p.on_event(&RuntimeEvent::Resume);
    w.clear();
    p.sample(&ctx(), &mut w).unwrap();
    assert_eq!(entry(&w, "cpu.thread.max_busy"), (None, SampleFlags::RESET));
}

/// Prints the cost of the snapshot and of the derivation (run with `--no-capture`, in release for budget numbers).
#[test]
fn os_sample_cost_is_reported() {
    let mut reader = match ProcessReader::new() {
        Ok(r) => r,
        Err(e) => return not_supported_here("the process reader", &e),
    };
    let mut tr = Tracker::new();
    let (mut query, mut derive) = (Vec::new(), Vec::new());
    let mut last = None;
    // Instances whose previous threads had to be indexed (item 259), the most in one tick, and the processes.
    let (mut indexed, mut processes) = (0, 0);
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(60));
        let t0 = Instant::now();
        let snap = reader.snapshot().unwrap();
        let t1 = Instant::now();
        let dt = last.map(|l: Instant| t1.duration_since(l).as_secs_f64());
        let v = tr.update(&snap, None, None, dt).unwrap();
        last = Some(t1);
        query.push(t1 - t0);
        derive.push(t1.elapsed());
        indexed = indexed.max(tr.indexed_instances());
        processes = v.processes;
    }
    query.sort();
    derive.sort();
    eprintln!(
        "process snapshot: median {:?}, max {:?}; derivation: median {:?}, max {:?}; {} threads; at most \
         {indexed} of {processes} instances per tick had their threads indexed",
        query[query.len() / 2],
        query[query.len() - 1],
        derive[derive.len() / 2],
        derive[derive.len() - 1],
        tr.thread_times.len()
    );
    // The GPU Engine query of M8.12: collection, array read and aggregation per PID.
    if let Some(mut gpu) = ProcessGpu::new() {
        let mut cost = Vec::new();
        let mut pids = 0;
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_millis(60));
            let t0 = Instant::now();
            pids = gpu.sample().map_or(0, |m| m.len());
            cost.push(t0.elapsed());
        }
        cost.sort();
        eprintln!(
            "GPU Engine per process: median {:?}, max {:?}, {pids} PIDs",
            cost[cost.len() / 2],
            cost[cost.len() - 1]
        );
    }
}

/// DEC-99 item 4: the kept rows of a `perfy run` root's tree are marked over the whole snapshot (cargo, the root,
/// and rustc, its child), an unrelated process is not, and only a root whose process exists is live.
#[test]
fn the_rows_of_an_open_run_tree_are_marked() {
    let mut m = machine();
    let mut rustc = proc("rustc.exe", 1300);
    rustc.parent = 1200;
    m.push(rustc);
    let mut reused = proc("late.exe", 1400);
    // Its parent PID is the root's, but it was created before the root: another process had that PID.
    reused.parent = 1200;
    reused.create = 10;
    m.push(reused);
    let cargo = (1200, 1_000 + 1200);
    let mut tr = Tracker::new();
    tr.set_runs(vec![(cargo, false), ((77, 1), false)]);
    tick(&mut tr, &m, None, None);
    let marked: Vec<u64> = tr
        .last_tick()
        .rows
        .iter()
        .filter(|r| r.in_run)
        .map(|r| r.pid)
        .collect();
    assert_eq!(marked, [1200, 1300]);
    assert_eq!(tr.live_runs(), [cargo], "the root of PID 77 does not exist");
    tr.set_runs(Vec::new());
    tick(&mut tr, &m, None, None);
    assert!(
        tr.last_tick().rows.iter().all(|r| !r.in_run),
        "the run closed"
    );
}

/// DEC-172: the rows of a render run's tree are marked `run_render`, those of a build run are not.
#[test]
fn the_rows_of_a_render_run_are_marked_render() {
    let mut m = machine();
    let mut child = proc("ffmpeg.exe", 1300);
    child.parent = 1200;
    m.push(child);
    let root = (1200, 1_000 + 1200);
    let mut tr = Tracker::new();
    tr.set_runs(vec![(root, true)]);
    tick(&mut tr, &m, None, None);
    let render: Vec<u64> = tr
        .last_tick()
        .rows
        .iter()
        .filter(|r| r.in_run && r.run_render)
        .map(|r| r.pid)
        .collect();
    assert_eq!(render, [1200, 1300]);
    tr.set_runs(vec![(root, false)]);
    tick(&mut tr, &m, None, None);
    assert!(
        tr.last_tick().rows.iter().all(|r| !r.run_render),
        "a build run"
    );
}

// --- Thread baselines per instance (item 259, P-F16) --------------------------------------------------------

/// The previous threads `ids` of one instance: CreateTime 100 + id, time 1 000 x id.
fn bases(ids: &[u64]) -> Vec<ThreadBase> {
    ids.iter()
        .map(|&id| ThreadBase {
            id,
            create_time: 100 + id as i64,
            time: 1_000 * id as i64,
        })
        .collect()
}

/// What a finder over `before` gives for the threads `ids` asked in turn, and whether it indexed `before`.
fn found(before: &[ThreadBase], ids: &[u64]) -> (Vec<Option<i64>>, bool) {
    let mut index = Map::default();
    let mut finder = Finder::new(before, &mut index);
    let times = ids
        .iter()
        .map(|&id| finder.find(id, 100 + id as i64))
        .collect();
    (times, finder.indexed)
}

#[test]
fn threads_in_the_order_of_the_snapshot_before_are_found_without_an_index() {
    let (times, indexed) = found(&bases(&[1, 2, 3, 4]), &[1, 2, 3, 4]);
    assert_eq!(times, [Some(1_000), Some(2_000), Some(3_000), Some(4_000)]);
    assert!(!indexed);
}

#[test]
fn threads_that_exited_are_passed_over_without_an_index() {
    // 2, 3 and 6 exited.
    let (times, indexed) = found(&bases(&[1, 2, 3, 4, 5, 6, 7]), &[1, 4, 5, 7]);
    assert_eq!(times, [Some(1_000), Some(4_000), Some(5_000), Some(7_000)]);
    assert!(!indexed);
}

#[test]
fn new_threads_at_the_end_are_not_found_and_need_no_index() {
    let (times, indexed) = found(&bases(&[1, 2]), &[1, 2, 9, 10]);
    assert_eq!(times, [Some(1_000), Some(2_000), None, None]);
    assert!(!indexed);
}

#[test]
fn threads_listed_in_another_order_are_all_found() {
    let ids: Vec<u64> = (1..=40).collect();
    let reversed: Vec<u64> = ids.iter().rev().copied().collect();
    let (times, indexed) = found(&bases(&ids), &reversed);
    let want: Vec<Option<i64>> = reversed.iter().map(|&id| Some(1_000 * id as i64)).collect();
    assert_eq!(times, want);
    assert!(indexed, "found through the index");
}

#[test]
fn many_exits_in_a_row_are_passed_over_through_the_index() {
    // More threads exited between two that stay than the look-ahead covers.
    let ids: Vec<u64> = (1..=30).collect();
    let (times, indexed) = found(&bases(&ids), &[1, 20, 30]);
    assert_eq!(times, [Some(1_000), Some(20_000), Some(30_000)]);
    assert!(indexed);
}

#[test]
fn a_thread_id_used_again_is_a_new_thread() {
    let before = bases(&[5, 6]);
    let mut index = Map::default();
    let mut finder = Finder::new(&before, &mut index);
    assert_eq!(finder.find(5, 999), None, "another CreateTime");
    assert_eq!(
        finder.find(6, 106),
        Some(6_000),
        "the others are still found"
    );
}

/// The finder gives, for every thread and whatever the order, the exits and the arrivals, what a map of the
/// instance's previous threads gives (the lookup it replaces).
#[test]
fn the_baselines_found_are_those_of_a_map_of_the_previous_threads() {
    check("thread_finder", 3_000, |rng, _| {
        let n = rng.below(80) as usize;
        let before: Vec<ThreadBase> = (0..n)
            .map(|i| ThreadBase {
                id: 4 * (i as u64 + 1),
                create_time: rng.range_i64(1, 1_000),
                time: rng.range_i64(0, 1_000_000),
            })
            .collect();
        // The snapshot after: most threads stay, some exit, some are new, one TID is used again; the order
        // is kept in three cases out of four.
        let mut now: Vec<(u64, i64)> = before
            .iter()
            .filter(|_| rng.below(5) != 0)
            .map(|b| (b.id, b.create_time))
            .collect();
        for k in 0..rng.below(6) {
            now.push((1_000_000 + k, 7));
        }
        if let Some(b) = before.first() {
            now.push((b.id, b.create_time + 1));
        }
        if rng.below(4) == 0 {
            for i in (1..now.len()).rev() {
                now.swap(i, rng.below(i as u64 + 1) as usize);
            }
        }
        let reference: std::collections::HashMap<(u64, i64), i64> = before
            .iter()
            .map(|b| ((b.id, b.create_time), b.time))
            .collect();
        let mut index = Map::default();
        let mut finder = Finder::new(&before, &mut index);
        for (id, create_time) in now {
            let got = finder.find(id, create_time);
            let want = reference.get(&(id, create_time)).copied();
            if got != want {
                return Err(format!(
                    "thread ({id}, {create_time}): {got:?}, not {want:?}"
                ));
            }
        }
        Ok(())
    });
}

/// A process whose threads all changed between two snapshots (short-lived threads) costs one index of its
/// previous threads, built at the first thread not found in order, not a search of them per thread.
#[test]
fn an_instance_whose_threads_all_changed_is_indexed_once() {
    let ids: Vec<u64> = (1..=5_000).collect();
    let before = bases(&ids);
    let mut index = Map::default();
    let mut finder = Finder::new(&before, &mut index);
    assert_eq!(finder.find(10_001, 10_101), None);
    assert!(finder.indexed, "indexed at the first thread not in order");
    // Every further thread is a lookup in that index: the scan never moved past the first entry.
    for id in 10_002..=15_000u64 {
        assert_eq!(finder.find(id, 100 + id as i64), None);
    }
    assert_eq!((finder.next, finder.passed), (0, 0));
}

#[test]
fn the_deltas_of_the_threads_survive_exits_arrivals_and_another_order() {
    // p has threads 1 to 6; in the next snapshot 2 and 3 exited, 7 is new and the rest is listed backwards.
    let mut p = proc("p.exe", 40);
    p.threads = (1..=6)
        .map(|tid| thread(tid, 0, THREAD_STATE_WAITING))
        .collect();
    let mut later = p.clone();
    later.threads = [7, 6, 5, 4, 1]
        .iter()
        .map(|&tid| {
            thread(
                tid,
                if tid == 5 { 9_000_000 } else { 1_000_000 },
                THREAD_STATE_WAITING,
            )
        })
        .collect();
    let mut tr = Tracker::new();
    tick(&mut tr, &[p], None, None);
    let v = tick(&mut tr, &[later], None, Some(1.0));
    assert_eq!(
        v.max_thread_busy,
        Some(0.9),
        "thread 5, found although the order changed"
    );
    assert_eq!(row(&tr, 40).busiest_thread_id, Some(5));
    assert_eq!(tr.indexed_instances(), 1);
}

/// Item 259 (P-F16): the time to find the baseline of every thread of the real process list and to keep the new
/// ones, per tick, per instance in the order of the snapshot before (this build) against one map of all the
/// threads of the system (before it), on the same snapshots, 40 ticks 50 ms apart after a first one. Both find
/// the same threads. Prints the medians; slow tier. Run with `--cargo-profile release` for docs/dev/overhead.md.
#[test]
fn slow_bench_thread_baselines() {
    let Ok(mut reader) = ProcessReader::new() else {
        return;
    };
    let mut map: Map<(u64, i64), i64> = Map::default();
    let mut spare_map: Map<(u64, i64), i64> = Map::default();
    let mut instances: Map<InstanceKey, (usize, usize)> = Map::default();
    let mut spare_instances: Map<InstanceKey, (usize, usize)> = Map::default();
    let mut times: Vec<ThreadBase> = Vec::new();
    let mut spare_times: Vec<ThreadBase> = Vec::new();
    let mut index = Map::default();
    let (mut one_map, mut per_instance) = (Vec::new(), Vec::new());
    for round in 0..41 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        let snap = reader.snapshot().unwrap();
        let start = Instant::now();
        let mut found_in_map = 0u64;
        spare_map.clear();
        for view in snap.iter() {
            let p = view.unwrap();
            if p.info.pid == 0 {
                continue;
            }
            for t in p.threads() {
                let key = (t.thread_id, t.create_time);
                found_in_map += u64::from(map.contains_key(&key));
                spare_map.insert(key, t.user_time.saturating_add(t.kernel_time));
            }
        }
        std::mem::swap(&mut map, &mut spare_map);
        let with_map = start.elapsed();
        let start = Instant::now();
        let mut found_in_order = 0u64;
        spare_times.clear();
        spare_instances.clear();
        for view in snap.iter() {
            let p = view.unwrap();
            if p.info.pid == 0 {
                continue;
            }
            let key = (p.info.pid, p.info.create_time);
            let before = instances
                .get(&key)
                .and_then(|&(first, count)| times.get(first..first + count))
                .unwrap_or(&[]);
            let mut finder = Finder::new(before, &mut index);
            let first = spare_times.len();
            for t in p.threads() {
                found_in_order += u64::from(finder.find(t.thread_id, t.create_time).is_some());
                spare_times.push(ThreadBase {
                    id: t.thread_id,
                    create_time: t.create_time,
                    time: t.user_time.saturating_add(t.kernel_time),
                });
            }
            spare_instances.insert(key, (first, spare_times.len() - first));
        }
        std::mem::swap(&mut times, &mut spare_times);
        std::mem::swap(&mut instances, &mut spare_instances);
        let in_order = start.elapsed();
        assert_eq!(found_in_order, found_in_map, "both find the same threads");
        if round > 0 {
            one_map.push(with_map);
            per_instance.push(in_order);
        }
    }
    one_map.sort();
    per_instance.sort();
    println!(
        "thread baselines of {} threads per tick: per instance, median {:?}; one map of all threads, median {:?}",
        times.len(),
        per_instance[per_instance.len() / 2],
        one_map[one_map.len() / 2]
    );
}
