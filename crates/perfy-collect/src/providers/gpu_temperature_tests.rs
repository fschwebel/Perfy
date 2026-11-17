//! The settle time of the D3DKMT temperature provider (item 261, candidate S-F01 of the audit of 2026-11-15;
//! docs/dev/testing.md, "Fault battery"): a scripted source in place of D3DKMT, and a gate of each test's own,
//! so that each test shows which calls the provider makes around a read that fails, is slow or returns
//! nonsense, and around a device change. A settle time is ended by the test ([`after_the_settle_time`]), never
//! waited for, so that no test depends on the load of the PC.

#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::super::gpu_settle::{BASE, CAP, QUIET};
use super::*;
use perfy_model::time::{QpcInstant, Timestamp};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DGPU: &str = r"PCI\VEN_1002&DEV_7550\4&1";
const IGPU: &str = r"PCI\VEN_1002&DEV_13C0\4&2";

/// What the scripted adapters do; a test changes it between ticks.
#[derive(Default)]
struct Script {
    gpus: Vec<&'static str>,
    fail_enumerate: bool,
    /// The GPUs, by position in `gpus`, whose read fails.
    fail_read: Vec<usize>,
    /// The GPUs whose handle a driver reset made stale: their reads fail until the next enumeration.
    stale: Vec<usize>,
    /// How long each read takes.
    slow_read: Option<Duration>,
    /// The temperature every read returns, in tenths of a degree Celsius.
    deci: u32,
    /// Each read panics (after the script's lock is released).
    panic_read: bool,
    reads: usize,
    enumerations: usize,
}

struct Scripted(Arc<Mutex<Script>>);

const FAILED: perfy_win::Error = perfy_win::Error::Timeout {
    api: "scripted D3DKMT call",
};

impl TempSource for Scripted {
    fn enumerate(&mut self) -> Result<Vec<EntityKey>, perfy_win::Error> {
        let mut s = self.0.lock().unwrap();
        s.enumerations += 1;
        if s.fail_enumerate {
            return Err(FAILED);
        }
        s.stale.clear();
        Ok(s.gpus
            .iter()
            .map(|id| EntityKey::gpu(id).unwrap())
            .collect())
    }

    fn read(&mut self, index: usize) -> Result<u32, perfy_win::Error> {
        let (slow, result) = {
            let mut s = self.0.lock().unwrap();
            s.reads += 1;
            let result = if s.fail_read.contains(&index) || s.stale.contains(&index) {
                Err(FAILED)
            } else {
                Ok(s.deci)
            };
            if s.panic_read {
                drop(s);
                #[allow(clippy::panic)]
                {
                    panic!("injected fault")
                }
            }
            (s.slow_read, result)
        };
        if let Some(wait) = slow {
            std::thread::sleep(wait);
        }
        result
    }
}

/// A provider over scripted GPUs at 45.0 °C, with a gate of its own, and the script. The calls of the
/// construction (one enumeration, one read per GPU) are not counted.
fn provider(gpus: &[&'static str]) -> (GpuTemperature, Arc<Mutex<Script>>) {
    let script = Arc::new(Mutex::new(Script {
        gpus: gpus.to_vec(),
        deci: 450,
        ..Script::default()
    }));
    let gate: &'static Gate = Box::leak(Box::new(Gate::new(BASE, CAP, QUIET)));
    let p = GpuTemperature::with(Box::new(Scripted(Arc::clone(&script))), gate).unwrap();
    {
        let mut s = script.lock().unwrap();
        (s.reads, s.enumerations) = (0, 0);
    }
    (p, script)
}

/// One tick: the entry of each described GPU, in order.
fn tick(p: &mut GpuTemperature) -> Vec<(Option<f64>, SampleFlags)> {
    let ctx = TickCtx {
        tick: Timestamp::from_secs(0),
        qpc: QpcInstant(0),
        qpc_frequency: 10_000_000,
    };
    let mut out = FrameWriter::new();
    p.sample(&ctx, &mut out).unwrap();
    let mut entries = out.entries().to_vec();
    entries.sort_by_key(|e| e.0);
    entries.into_iter().map(|(_, v, f)| (v, f)).collect()
}

fn calls(script: &Mutex<Script>) -> (usize, usize) {
    let s = script.lock().unwrap();
    (s.reads, s.enumerations)
}

const VALUE: (Option<f64>, SampleFlags) = (Some(45.0), SampleFlags::NONE);
const ERROR: (Option<f64>, SampleFlags) = (None, SampleFlags::SOURCE_ERROR);

/// Ends the settle times that run, the gate's and each GPU's, as their end would.
fn after_the_settle_time(p: &mut GpuTemperature) {
    p.gate.end();
    for g in &mut p.gpus {
        g.settle.end();
    }
}

/// Longer than [`SLOW_READ`].
const SLOW: Duration = Duration::from_millis(150);

#[test]
fn a_healthy_gpu_is_read_on_every_tick_and_never_enumerated_again() {
    let (mut p, script) = provider(&[DGPU]);
    for _ in 0..40 {
        assert_eq!(tick(&mut p), [VALUE]);
    }
    assert_eq!(calls(&script), (40, 0));
}

/// Fault battery, "error": after a read that fails, that GPU is not read until its settle time is over.
#[test]
fn after_a_read_that_fails_no_call_is_made_during_the_settle_time() {
    let (mut p, script) = provider(&[DGPU]);
    script.lock().unwrap().fail_read = vec![0];
    assert_eq!(tick(&mut p), [ERROR]);
    for _ in 0..5 {
        assert_eq!(tick(&mut p), [ERROR], "a source error, without a call");
    }
    assert_eq!(
        calls(&script),
        (1, 0),
        "the read that failed, nothing since"
    );
}

#[test]
fn the_reads_go_on_after_the_settle_time() {
    let (mut p, script) = provider(&[DGPU]);
    script.lock().unwrap().fail_read = vec![0];
    assert_eq!(tick(&mut p), [ERROR]);
    script.lock().unwrap().fail_read.clear();
    after_the_settle_time(&mut p);
    assert_eq!(tick(&mut p), [VALUE]);
}

/// Fault battery, "slow" (a hang that ends): a read slower than its limit (dxgkrnl or the driver held it) keeps
/// its value, and no D3DKMT call follows it until the gate's settle time is over.
#[test]
fn a_slow_read_keeps_its_value_and_starts_a_settle_time() {
    let (mut p, script) = provider(&[DGPU]);
    script.lock().unwrap().slow_read = Some(SLOW);
    assert_eq!(tick(&mut p), [VALUE]);
    script.lock().unwrap().slow_read = None;
    assert_eq!(tick(&mut p), [ERROR]);
    assert_eq!(calls(&script).0, 1, "no read after the slow one");
    after_the_settle_time(&mut p);
    assert_eq!(tick(&mut p), [VALUE]);
}

#[test]
fn no_other_gpu_is_read_in_the_tick_of_a_slow_read() {
    let (mut p, script) = provider(&[DGPU, IGPU]);
    script.lock().unwrap().slow_read = Some(SLOW);
    assert_eq!(tick(&mut p), [VALUE, ERROR]);
    assert_eq!(calls(&script).0, 1, "the second GPU was not read");
}

/// DEC-216: a GPU whose read keeps failing does not lower the rate of another GPU whose driver answers.
#[test]
fn a_gpu_whose_reads_fail_leaves_the_other_one_read_on_every_tick() {
    let (mut p, script) = provider(&[DGPU, IGPU]);
    script.lock().unwrap().fail_read = vec![0];
    for _ in 0..10 {
        assert_eq!(tick(&mut p), [ERROR, VALUE]);
    }
    assert_eq!(
        calls(&script).0,
        1 + 10,
        "the dGPU once, the iGPU on every tick"
    );
}

/// Fault battery, "garbage values": the "not reported" sentinel and an absurd temperature are values of a call
/// that succeeded, not a failure; the reads go on.
#[test]
fn nonsense_temperatures_start_no_settle_time() {
    let (mut p, script) = provider(&[DGPU]);
    script.lock().unwrap().deci = 0;
    assert_eq!(tick(&mut p), [(None, SampleFlags::NONE)], "not reported");
    script.lock().unwrap().deci = u32::MAX;
    let absurd = tick(&mut p);
    assert_eq!(
        absurd[0].1,
        SampleFlags::NONE,
        "kept as read for the runtime's range check"
    );
    script.lock().unwrap().deci = 450;
    assert_eq!(tick(&mut p), [VALUE]);
    assert_eq!(calls(&script).0, 3);
}

/// After a failed read the handles may predate a driver reset: the adapters are enumerated again before the
/// next read, once the settle time is over and the rate limit of the enumerations allows it.
#[test]
fn the_adapters_are_enumerated_again_after_the_settle_time_of_a_failed_read() {
    let (mut p, script) = provider(&[DGPU]);
    for _ in 0..REINVENTORY_TICKS {
        tick(&mut p);
    }
    script.lock().unwrap().fail_read = vec![0];
    assert_eq!(tick(&mut p), [ERROR]);
    assert_eq!(tick(&mut p), [ERROR]);
    assert_eq!(calls(&script).1, 0, "not within the settle time");
    script.lock().unwrap().fail_read.clear();
    after_the_settle_time(&mut p);
    assert_eq!(tick(&mut p), [VALUE]);
    assert_eq!(calls(&script).1, 1, "once, before the read");
}

/// A driver reset makes the handles of both GPUs stale; the dGPU's read fails one tick before the iGPU's, so
/// their settle times end one tick apart. Ends the settle time of GPU `first` and the tick after it of the
/// other, `rounds` times in turn as their ends would come, and returns the entries of each such tick.
fn offset_settle_times(
    p: &mut GpuTemperature,
    script: &Mutex<Script>,
    rounds: usize,
) -> Vec<Vec<(Option<f64>, SampleFlags)>> {
    script.lock().unwrap().stale = vec![0];
    assert_eq!(tick(p), [ERROR, VALUE]);
    script.lock().unwrap().stale = vec![0, 1];
    assert_eq!(tick(p), [ERROR, ERROR], "the dGPU settles, the iGPU fails");
    (0..rounds)
        .map(|round| {
            p.gpus[round % 2].settle.end();
            tick(p)
        })
        .collect()
}

/// BC-2978: the enumeration that renews stale handles does not wait for every GPU's settle time to be over at
/// once. Without that, two GPUs whose reads fail one tick apart settle in turn for good: each fails again with
/// its stale handle when its settle time ends, while the other still settles.
#[test]
fn gpus_whose_settle_times_are_offset_get_new_handles_and_are_read_again() {
    let (mut p, script) = provider(&[DGPU, IGPU]);
    for _ in 0..REINVENTORY_TICKS {
        tick(&mut p);
    }
    let seen = offset_settle_times(&mut p, &script, 6);
    assert_eq!(
        seen[0],
        [VALUE, ERROR],
        "enumerated when the dGPU's settle time ended; the iGPU, still settling, is not read"
    );
    assert!(
        seen[1..].iter().all(|t| *t == [VALUE, VALUE]),
        "both read from the next tick on: {seen:?}"
    );
    assert_eq!(calls(&script).1, 1, "one enumeration");
}

/// BC-2978, device change: it is taken when the first GPU with a stale handle is out of its settle time; a GPU
/// that still settles stays described, with its new handle, and is not read by it.
#[test]
fn a_device_change_during_offset_settle_times_leaves_the_settling_gpu_unread() {
    let (mut p, script) = provider(&[DGPU, IGPU]);
    let _ = offset_settle_times(&mut p, &script, 0);
    p.on_event(&RuntimeEvent::DeviceChange);
    assert_eq!(calls(&script).1, 0, "both settle: not at the event");
    let before = calls(&script).0;
    p.gpus[0].settle.end();
    assert_eq!(tick(&mut p), [VALUE, ERROR]);
    assert_eq!(
        calls(&script),
        (before + 2, 1),
        "the dGPU read by the enumeration and by the tick, the iGPU not at all"
    );
    assert_eq!(p.describe().len(), 2, "the iGPU stays described");
    p.gpus[1].settle.end();
    assert_eq!(tick(&mut p), [VALUE, VALUE]);
}

#[test]
fn a_device_change_takes_the_set_of_gpus_again_at_once_while_healthy() {
    let (mut p, script) = provider(&[DGPU]);
    script.lock().unwrap().gpus = vec![DGPU, IGPU];
    p.on_event(&RuntimeEvent::DeviceChange);
    assert_eq!(p.describe().len(), 2);
    assert_eq!(tick(&mut p), [VALUE, VALUE]);
}

/// A device change that comes during a settle time makes no D3DKMT call; the set is taken again by the first
/// tick after it, which is still written for the set described so far, and described again before the next.
#[test]
fn a_device_change_during_a_settle_time_is_taken_after_it() {
    let (mut p, script) = provider(&[DGPU]);
    script.lock().unwrap().fail_read = vec![0];
    assert_eq!(tick(&mut p), [ERROR]);
    {
        let mut s = script.lock().unwrap();
        s.fail_read.clear();
        s.gpus = vec![DGPU, IGPU];
    }
    p.on_event(&RuntimeEvent::DeviceChange);
    let during = (calls(&script), p.describe().len(), p.description_changed());
    assert_eq!(during, ((1, 0), 1, false), "no call, the set as it was");
    after_the_settle_time(&mut p);
    assert_eq!(tick(&mut p), [VALUE], "this tick for the described GPU");
    assert!(
        p.description_changed(),
        "described again before the next tick"
    );
    assert_eq!(tick(&mut p), [VALUE, VALUE]);
}

/// A device change whose GPUs cannot all be asked, because the read of the first one was slow, keeps the set
/// as it was and takes it after the settle time, instead of leaving out the GPUs not asked.
#[test]
fn a_device_change_cut_short_by_a_slow_read_is_taken_after_the_settle_time() {
    let (mut p, script) = provider(&[DGPU]);
    {
        let mut s = script.lock().unwrap();
        s.gpus = vec![DGPU, IGPU];
        s.slow_read = Some(SLOW);
    }
    p.on_event(&RuntimeEvent::DeviceChange);
    assert_eq!(p.describe().len(), 1, "the set as it was");
    script.lock().unwrap().slow_read = None;
    after_the_settle_time(&mut p);
    tick(&mut p);
    assert!(p.description_changed());
    assert_eq!(p.describe().len(), 2);
}

#[test]
fn an_enumeration_that_fails_starts_a_settle_time_and_stays_due() {
    let (mut p, script) = provider(&[DGPU]);
    script.lock().unwrap().fail_enumerate = true;
    p.on_event(&RuntimeEvent::DeviceChange);
    assert_eq!(tick(&mut p), [ERROR], "no read within the settle time");
    assert_eq!(calls(&script), (0, 1));
    {
        let mut s = script.lock().unwrap();
        s.fail_enumerate = false;
        s.gpus = vec![DGPU, IGPU];
    }
    after_the_settle_time(&mut p);
    tick(&mut p);
    assert_eq!(
        p.describe().len(),
        2,
        "the device change was taken after it"
    );
}

/// A GPU that the enumeration made after a failed read no longer lists: its series is a source error, without a
/// call, and the other GPU is read on every tick.
#[test]
fn a_gpu_that_is_gone_from_the_enumeration_leaves_the_other_one_read() {
    let (mut p, script) = provider(&[DGPU, IGPU]);
    for _ in 0..REINVENTORY_TICKS {
        tick(&mut p);
    }
    // The dGPU's read fails once, and the enumeration made after the settle time no longer lists it.
    script.lock().unwrap().fail_read = vec![0];
    tick(&mut p);
    {
        let mut s = script.lock().unwrap();
        s.fail_read.clear();
        s.gpus = vec![IGPU];
    }
    after_the_settle_time(&mut p);
    let before = calls(&script);
    assert_eq!(tick(&mut p), [ERROR, VALUE]);
    assert_eq!(tick(&mut p), [ERROR, VALUE], "and on the next tick");
    assert_eq!(
        calls(&script),
        (before.0 + 2, before.1 + 1),
        "the iGPU read twice, one enumeration"
    );
}

/// Fault battery, "panic": a read that panics (the runtime's boundary catches it) leaves the gate open and the
/// provider usable: the next tick reads.
#[test]
fn a_read_that_panics_leaves_the_d3dkmt_calls_possible() {
    let (mut p, script) = provider(&[DGPU]);
    script.lock().unwrap().panic_read = true;
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tick(&mut p)));
    assert!(caught.is_err());
    script.lock().unwrap().panic_read = false;
    assert!(!p.gate.settling());
    assert_eq!(tick(&mut p), [VALUE]);
}

// --- Item 261: the enumerations at construction and the reads of a device change go through the gate ---------

/// A provider over scripted GPUs at 45.0 °C built after `prepare` set up its gate and script (a settle time that
/// runs, an enumeration or a read that fails), and the script; the calls of the construction are counted.
fn built(
    gpus: &[&'static str],
    prepare: impl FnOnce(&Gate, &mut Script),
) -> (GpuTemperature, Arc<Mutex<Script>>) {
    let script = Arc::new(Mutex::new(Script {
        gpus: gpus.to_vec(),
        deci: 450,
        ..Script::default()
    }));
    let gate: &'static Gate = Box::leak(Box::new(Gate::new(BASE, CAP, QUIET)));
    prepare(gate, &mut script.lock().unwrap());
    let p = GpuTemperature::with(Box::new(Scripted(Arc::clone(&script))), gate).unwrap();
    (p, script)
}

/// One tick: the reason of the `Absent` answer (`None`: `Ok`), and the entry of each described GPU.
fn sample(p: &mut GpuTemperature) -> (Option<ReasonCode>, Vec<(Option<f64>, SampleFlags)>) {
    let ctx = TickCtx {
        tick: Timestamp::from_secs(0),
        qpc: QpcInstant(0),
        qpc_frequency: 10_000_000,
    };
    let mut out = FrameWriter::new();
    let reason = match p.sample(&ctx, &mut out) {
        Ok(()) => None,
        Err(ProviderError::Absent { reason, .. }) => Some(reason),
        Err(e) => panic!("{e}"),
    };
    let mut entries = out.entries().to_vec();
    entries.sort_by_key(|e| e.0);
    (
        reason,
        entries.into_iter().map(|(_, v, f)| (v, f)).collect(),
    )
}

/// A provider constructed during a settle time makes no D3DKMT call and describes no GPU; the first tick after
/// the settle time takes the set, described before the next tick, which reads both GPUs.
#[test]
fn a_provider_constructed_during_a_settle_time_describes_its_gpus_after_it() {
    let (mut p, script) = built(&[DGPU, IGPU], |gate, _| gate.start());
    let at_start = (calls(&script), p.describe().len());
    let during = sample(&mut p);
    p.gate.end();
    let after = sample(&mut p);
    let changed = p.description_changed();
    assert_eq!(
        (at_start, during, after, changed, p.describe().len()),
        (
            ((0, 0), 0),
            (Some(ReasonCode::Transient), vec![]),
            (None, vec![]),
            true,
            2
        )
    );
    assert_eq!(sample(&mut p), (None, vec![VALUE, VALUE]));
}

/// Fault battery, "error": an enumeration that fails at construction does not make the provider unavailable;
/// it starts the settle time, and the enumeration is made again after it.
#[test]
fn an_enumeration_that_fails_at_construction_is_made_again_after_the_settle_time() {
    let (mut p, script) = built(&[DGPU], |_, s| s.fail_enumerate = true);
    assert!(p.gate.settling(), "the failed enumeration started it");
    for _ in 0..5 {
        assert_eq!(sample(&mut p), (Some(ReasonCode::Transient), vec![]));
    }
    assert_eq!(calls(&script), (0, 1), "no call within the settle time");
    script.lock().unwrap().fail_enumerate = false;
    p.gate.end();
    sample(&mut p);
    assert!(p.description_changed());
    assert_eq!(sample(&mut p), (None, vec![VALUE]));
}

/// A described GPU whose read fails at a device change (its driver still recovers) stays described, is not read
/// during its own settle time and is read again after it; the other GPU is read on every tick.
#[test]
fn a_described_gpu_whose_read_fails_at_a_device_change_is_read_again_after_its_settle_time() {
    let (mut p, script) = provider(&[DGPU, IGPU]);
    script.lock().unwrap().fail_read = vec![0];
    p.on_event(&RuntimeEvent::DeviceChange);
    assert_eq!(p.describe().len(), 2, "still described");
    let during: Vec<_> = (0..3).map(|_| tick(&mut p)).collect();
    assert_eq!(during, vec![vec![ERROR, VALUE]; 3]);
    assert_eq!(
        calls(&script).0,
        2 + 3,
        "both at the event, then the iGPU only"
    );
    script.lock().unwrap().fail_read.clear();
    p.gpus[0].settle.end();
    assert_eq!(tick(&mut p), [VALUE, VALUE]);
}

/// A GPU new at a device change whose read fails (its driver is not up yet) is read again under its own settle
/// time and joins the set once it answers; the GPU described before is read on every tick meanwhile.
#[test]
fn a_new_gpu_whose_read_fails_at_a_device_change_joins_once_it_answers() {
    let (mut p, script) = provider(&[DGPU]);
    {
        let mut s = script.lock().unwrap();
        s.gpus = vec![DGPU, IGPU];
        s.fail_read = vec![1];
    }
    p.on_event(&RuntimeEvent::DeviceChange);
    assert_eq!(p.describe().len(), 1);
    assert_eq!(tick(&mut p), [VALUE], "the iGPU waits for its settle time");
    script.lock().unwrap().fail_read.clear();
    p.candidates[0].settle.end();
    assert_eq!(tick(&mut p), [VALUE]);
    assert!(p.description_changed(), "the iGPU answered");
    assert_eq!(tick(&mut p), [VALUE, VALUE]);
}

/// Fault battery, "panic" (BC-2984): a read of a GPU not described yet that panics leaves it a candidate (the
/// runtime keeps the provider and calls it again); it is read again and joins once it answers.
#[test]
fn a_candidate_whose_read_panics_stays_a_candidate() {
    let (mut p, script) = built(&[IGPU], |_, s| s.fail_read = vec![0]);
    assert_eq!(p.candidates.len(), 1);
    p.candidates[0].settle.end();
    script.lock().unwrap().panic_read = true;
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sample(&mut p)));
    assert!(caught.is_err());
    {
        let mut s = script.lock().unwrap();
        s.panic_read = false;
        s.fail_read.clear();
    }
    assert_eq!(p.candidates.len(), 1, "still a candidate after the panic");
    sample(&mut p);
    assert!(p.description_changed(), "the GPU answered");
    assert_eq!(sample(&mut p), (None, vec![VALUE]));
}

/// A GPU whose reads never answer is asked [`CANDIDATE_TRIES`] times, each after its own settle time, then left
/// out: no further call. Alone, the provider then says that no adapter answers.
#[test]
fn a_gpu_that_never_answers_is_left_out_after_its_tries() {
    let (mut p, script) = built(&[DGPU], |_, s| s.fail_read = vec![0]);
    let first = sample(&mut p);
    for _ in 0..10 {
        for c in &mut p.candidates {
            c.settle.end();
        }
        sample(&mut p);
    }
    assert_eq!(
        (
            first.0,
            calls(&script).0,
            sample(&mut p).0,
            p.describe().len()
        ),
        (
            Some(ReasonCode::Transient),
            CANDIDATE_TRIES as usize,
            Some(ReasonCode::NotSupported),
            0
        )
    );
}

/// An enumeration that lists no GPU at the start leaves the provider unavailable, as before item 261.
#[test]
fn an_enumeration_without_a_gpu_at_construction_is_not_present() {
    let script = Arc::new(Mutex::new(Script::default()));
    let gate: &'static Gate = Box::leak(Box::new(Gate::new(BASE, CAP, QUIET)));
    let built = GpuTemperature::with(Box::new(Scripted(script)), gate);
    assert!(matches!(
        built,
        Err(ProviderError::Unavailable {
            reason: ReasonCode::NotPresent,
            ..
        })
    ));
}
