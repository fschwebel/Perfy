//! CPU support fixtures F16-F21 (docs/design/cpu-support.md §8.3) and the CS-F01 and N3C-F06 regressions: the
//! inputs, shared by `tests/cpu_support.rs` (the classifier on the §8.1 layouts) and the collector's offline =
//! online test (`perfy-collector` `recompute_tests.rs`, on `perfy_analyze::synth::Machine`). ScenarioBuilder-style
//! synthetic inputs: the hardware is not on this machine.

use super::traces::{all_core_second, main_thread_second};
use super::*;
use perfy_analyze::signals::{MsrSignals, SecondInput};
use perfy_model::board::intel_msr::throttle;

/// A game presenting in the foreground of the i9-13900K with P-cores 0.15 and E-cores 0.65 busy.
pub fn ecore_game(t: i64) -> SecondInput {
    let mut i = main_thread_second(t, true, false);
    i.cpu.ccd_busy = vec![0.15, 0.65, 0.65, 0.65, 0.65];
    i.cpu.ccd_unparked = vec![1.0; 5];
    i
}

/// F16: a game on the E-cores of a hybrid part, in the foreground, for 40 s and more.
pub fn f16() -> Vec<SecondInput> {
    trace(120, ecore_game)
}

/// F17: the same game behind Perfy's own window from second 20 (GAME-FOCUS).
pub fn f17() -> Vec<SecondInput> {
    trace(120, |t| {
        let mut i = ecore_game(t);
        add(&mut i, [process(700, "perfy.exe", 0.2)]);
        if t >= 20 {
            i.session.foreground = Some(key(700));
        }
        i
    })
}

/// An Intel all-core second without the SDK, with the broker's limits and the given throttle bits.
pub fn intel_all_core(t: i64, bits: Option<u32>, power: f64) -> SecondInput {
    let mut i = all_core_second(t, false);
    i.cpu.package_power_w = Some(power);
    i.cpu.msr = Some(MsrSignals {
        package_temp_c: Some(80.0),
        temp_limit_c: Some(100.0),
        throttle: bits,
        pl1_w: Some(125.0),
        pl2_w: Some(253.0),
        pl1_time_s: Some(56.0),
    });
    i
}

/// F18: a PL1 plateau from the broker's bits.
pub fn f18() -> Vec<SecondInput> {
    trace(120, |t| {
        intel_all_core(t, Some(throttle::POWER | throttle::PL1), 125.0)
    })
}

/// An Intel all-core second without the SDK or the broker at 240 W with the given clock.
pub fn intel_unlimited(t: i64, mhz: f64) -> SecondInput {
    let mut i = all_core_second(t, false);
    i.cpu.package_power_w = Some(240.0);
    i.cpu.freq_mhz = Some(mhz);
    i
}

/// F19: a plateau without the broker (5.5 GHz for 20 s, then 4.84 GHz).
pub fn f19() -> Vec<SecondInput> {
    trace(120, |t| {
        intel_unlimited(t, if t < 20 { 5500.0 } else { 4840.0 })
    })
}

/// F19's Thermal Velocity Boost variant: a 3 % step, no power limit.
pub fn f19_tvb() -> Vec<SecondInput> {
    trace(120, |t| {
        intel_unlimited(t, if t < 20 { 5500.0 } else { 5335.0 })
    })
}

/// CS-F01: an Intel all-core load at 240 W without limit data and with steady clocks.
pub fn cs_f01() -> Vec<SecondInput> {
    trace(120, |t| intel_unlimited(t, 5500.0))
}

/// F20: a game across both CCDs of a 7950X.
pub fn f20() -> Vec<SecondInput> {
    trace(120, |t| {
        let mut i = main_thread_second(t, true, false);
        i.cpu.ccd_busy = vec![0.40, 0.35];
        i
    })
}

/// F21: PROCHOT without the processor's thermal bit, at a light load.
pub fn f21() -> Vec<SecondInput> {
    trace(60, |t| {
        let mut i = base(t);
        i.cpu.busy = Some(0.3);
        i.cpu.busy_core = Some(0.35);
        i.cpu.msr = Some(MsrSignals {
            throttle: Some(throttle::PROCHOT),
            ..MsrSignals::default()
        });
        i
    })
}

/// N3C-F06: a PL1-limited run at 125 W with the clock 16 % below its first 10 s; no MSR sample at second 80 and
/// from second 100 on.
pub fn n3c_f06() -> Vec<SecondInput> {
    trace(150, |t| {
        let mut i = intel_all_core(t, Some(throttle::POWER | throttle::PL1), 125.0);
        i.cpu.freq_mhz = Some(if t < 10 { 5500.0 } else { 4620.0 });
        if t == 80 || t >= 100 {
            i.cpu.msr = None;
        }
        i
    })
}
