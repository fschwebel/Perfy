//! Synthetic fixture inputs for the classifier tests.
//!
//! Recorded replay traces (docs/dev/testing.md §5) do not exist before the M10 scenario runs, and
//! `ScenarioBuilder` lives in `perfy-replay`, which `perfy-analyze` may not depend on. Until then the fixtures
//! are built here from plain values: [`base`] is an idle second of the reference machine, and each fixture
//! changes the signals its row in docs/design/analytics.md §13 specifies.

#![allow(dead_code)]

pub mod ai;
pub mod cpu;
pub mod render;
pub mod traces;

use perfy_analyze::inventory::{ClassifierConfig, Inventory};
use perfy_analyze::pipeline::{Episode, TickLabel, classify};
use perfy_analyze::signals::{
    CpuSignals, DiskSignals, FrameSignals, GpuSignals, MemSignals, NetSignals, ProcessGpu,
    ProcessKey, ProcessSample, SdkSignals, SecondInput, SessionSignals, ThreadSample,
};
use perfy_model::time::Timestamp;

pub const GIB: u64 = 1024 * 1024 * 1024;
pub const DGPU_BYTES: u64 = 16_974_905_344;
pub const RAM: u64 = 64 * GIB;

pub const EXPLORER: u32 = 100;
pub const DWM: u32 = 101;
pub const SYSTEM: u32 = 4;

pub fn key(pid: u32) -> ProcessKey {
    ProcessKey {
        pid,
        create_time: 133_000_000_000_000_000 + i64::from(pid),
    }
}

pub fn process(pid: u32, image: &str, cpu: f64) -> ProcessSample {
    ProcessSample {
        key: key(pid),
        image: image.into(),
        cpu,
        private_bytes: 200 * 1024 * 1024,
        ..ProcessSample::default()
    }
}

/// A process with one busy thread (`saturated` threads at ≥ 0.9).
pub fn threaded(pid: u32, image: &str, cpu: f64, top: f64, saturated: u32) -> ProcessSample {
    ProcessSample {
        top_thread: Some(ThreadSample {
            tid: pid * 10 + 1,
            busy: top,
        }),
        saturated_threads: saturated,
        ..process(pid, image, cpu)
    }
}

pub fn on_dgpu(mut p: ProcessSample, g: ProcessGpu) -> ProcessSample {
    p.gpu.push(ProcessGpu { adapter: 0, ..g });
    p
}

pub fn frames(pid: u32, f: f64, cpu_busy: f64, gpu_busy: f64) -> FrameSignals {
    FrameSignals {
        process: key(pid),
        fps: Some(1000.0 / f),
        frame_ms: Some(f),
        frame_p99_ms: Some(f * 1.2),
        cpu_busy_ms: Some(cpu_busy),
        gpu_busy_ms: Some(gpu_busy),
        cpu_wait_ms: None,
        sync_interval: None,
        present_mode: None,
        dropped: None,
    }
}

/// An idle second of the reference machine (F1 values: busy .02, g .03, a .56, c .68).
pub fn base(t: i64) -> SecondInput {
    let mut i = SecondInput::empty(Timestamp::from_secs(t));
    i.cpu = CpuSignals {
        busy: Some(0.02),
        busy_core: Some(0.03),
        ready_threads: Some(0.0),
        unparked: Some(32),
        parked_max_busy: Some(0.0),
        max_lp_busy: Some(0.10),
        ccd_busy: vec![0.02, 0.02],
        ccd_parked: vec![false, false],
        freq_mhz: Some(5200.0),
        stored_reference_mhz: None,

        sdk: Some(SdkSignals {
            ppt_w: Some(40.0),
            ppt_limit_w: Some(200.0),
            tdc_a: Some(30.0),
            tdc_limit_a: Some(160.0),
            edc_a: Some(60.0),
            edc_limit_a: Some(225.0),
            tctl_c: Some(45.0),
            chtc_limit_c: Some(95.0),
        }),
        package_power_w: Some(40.0),
        dpc_time: Some(0.001),
        interrupt_time: Some(0.001),
        whea_events: Some(0),
        ccd_unparked: vec![1.0, 1.0],
        msr: None,
        packages: Vec::new(),
    };
    i.mem = MemSignals {
        available: Some(0.56),
        commit: Some(0.68),
        commit_bytes: Some(60 * GIB),
        commit_limit_bytes: Some(88 * GIB),
        pages_input_per_s: Some(5.0),
        standby: Some(0.30),
        compression_growth_bytes_per_s: Some(0.0),
        gpu_committed_bytes: Some(2 * GIB),
        vm_commit_bytes: Some(0),
        vm_working_set_bytes: Some(0),
        vm_cap_bytes: Some(RAM / 2),
    };
    i.gpus = vec![GpuSignals {
        adapter: 0,
        util_3d: Some(0.03),
        util_compute: Some(0.0),
        util_copy: Some(0.0),
        util_video_codec: Some(0.0),
        util_other: Some(0.0),
        util: Some(0.03),
        util_vendor: Some(0.03),
        local_bytes: Some(2 * GIB),
        evicted_bytes_total: Some(0),
        board_power_w: Some(30.0),
        power_cap_w: None,
        hotspot_c: Some(45.0),
        hotspot_limit_c: Some(110.0),
        mem_activity: Some(0.05),
        power_throttle: None,
        thermal_throttle: None,
        ..GpuSignals::default()
    }];
    i.disks = vec![
        DiskSignals {
            disk: 0,
            busy: Some(0.01),
            latency_ms: Some(0.1),
            queue: Some(0.0),
            read_bytes_per_s: Some(100_000.0),
            write_bytes_per_s: Some(200_000.0),
            avg_transfer_bytes: Some(16_384.0),
            read_latency_ms: Some(0.1),
            write_latency_ms: Some(0.1),
            nvme_thermal_events: Some(0),
            composite_c: Some(40.0),
            wctemp_c: Some(80.0),
        },
        DiskSignals {
            disk: 1,
            busy: Some(0.0),
            latency_ms: Some(0.0),
            queue: Some(0.0),
            read_bytes_per_s: Some(0.0),
            write_bytes_per_s: Some(0.0),
            avg_transfer_bytes: None,
            read_latency_ms: Some(0.0),
            write_latency_ms: Some(0.0),
            nvme_thermal_events: None,
            composite_c: None,
            wctemp_c: None,
        },
    ];
    i.nets = vec![NetSignals {
        interface: 0,
        rx_bytes_per_s: Some(20_000.0),
        tx_bytes_per_s: Some(5_000.0),
        phy_bps: Some(1.2e9),
        rssi_dbm: Some(-50.0),
        segments_sent_per_s: Some(10.0),
        segments_retransmitted_per_s: Some(0.0),
        errors_per_s: Some(0.0),
    }];
    i.session = SessionSignals {
        foreground: Some(key(EXPLORER)),
        game_mode: Some(false),
        interactive: Some(true),
        refresh_hz: None,
        display: None,
    };
    i.processes = Some(vec![
        process(SYSTEM, "System", 0.05),
        process(EXPLORER, "explorer.exe", 0.2),
        on_dgpu(
            process(DWM, "dwm.exe", 0.1),
            ProcessGpu {
                util_3d: 0.02,
                local_bytes: 300 * 1024 * 1024,
                ..ProcessGpu::default()
            },
        ),
    ]);
    i
}

/// Adds processes to a second.
pub fn add(i: &mut SecondInput, procs: impl IntoIterator<Item = ProcessSample>) {
    if let Some(p) = i.processes.as_mut() {
        p.extend(procs);
    }
}

/// Builds `n` seconds from `f(t)`.
pub fn trace(n: i64, f: impl Fn(i64) -> SecondInput) -> Vec<SecondInput> {
    (0..n).map(f).collect()
}

pub fn run(inputs: &[SecondInput]) -> (Vec<TickLabel>, Vec<Episode>) {
    classify(
        inputs,
        &Inventory::reference_machine(),
        &ClassifierConfig::default(),
    )
}
