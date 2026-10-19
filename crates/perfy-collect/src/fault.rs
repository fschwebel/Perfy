//! The fault battery's provider (docs/dev/testing.md, "Fault battery"; AGENTS.md §15): a provider whose
//! behaviour a test switches while the runtime runs, to show that one failing source leaves every other source,
//! the store, the classifier and the pipes working.
//!
//! - [`FaultProvider::new`] writes `series` gauges (`fault.m0`, `fault.m1`, ...) of its own source with the tick's
//!   second as value while [`Fault::None`] is set; [`FaultProvider::wrap`] wraps a real provider instead and
//!   forwards every call to it while no fault is set.
//! - [`FaultControl`] (cloneable) sets the [`Fault`], counts the `sample()` calls and releases hung calls.
//!
//! Test support only: no host registers it. It holds no `unsafe` code and no OS call.

#[cfg(all(feature = "fault-battery", not(debug_assertions)))]
compile_error!("the `fault-battery` feature must never be enabled in a release build");

use crate::provider::{Cadence, FrameWriter, Provider, ProviderError, RuntimeEvent, TickCtx};
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
use perfy_model::status::ReasonCode;
use perfy_model::units::{Resolution, Unit};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// What the provider does on its next calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Healthy: writes its values (or forwards to the wrapped provider).
    None,
    /// `sample()` panics.
    Panic,
    /// `on_event()` panics (the next lifecycle event).
    PanicInEvent,
    /// `on_event()` blocks until the fault changes or [`FaultControl::release`].
    HangInEvent,
    /// `description_changed()` says yes and `describe()` panics.
    PanicInDescribe,
    /// `sample()` blocks until [`FaultControl::release`].
    Hang,
    /// `sample()` returns this error.
    Error(ProviderError),
    /// `sample()` writes absurd values: NaN, infinities, the largest finite values, negatives, an index out of
    /// range and a duplicate index.
    Garbage,
    /// `sample()` alternates values, a transient error and an absent component, call after call.
    Flap,
    /// `description_changed()` says yes on every tick and `describe()` alternates between two series sets.
    Churn,
}

/// The absurd values [`Fault::Garbage`] writes, in turn.
pub const GARBAGE: [f64; 8] = [
    f64::NAN,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::MAX,
    f64::MIN,
    -1.0,
    1e300,
    f64::MIN_POSITIVE,
];

#[derive(Debug)]
struct State {
    fault: Fault,
    calls: u64,
    released: bool,
    /// Calls blocked in [`Fault::Hang`].
    hanging: u32,
}

#[derive(Debug)]
struct Inner {
    state: Mutex<State>,
    cv: Condvar,
}

/// Controls a [`FaultProvider`] from the test.
#[derive(Debug, Clone)]
pub struct FaultControl(Arc<Inner>);

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FaultControl {
    fn new(fault: Fault) -> FaultControl {
        FaultControl(Arc::new(Inner {
            state: Mutex::new(State {
                fault,
                calls: 0,
                released: false,
                hanging: 0,
            }),
            cv: Condvar::new(),
        }))
    }

    /// Sets the fault of the next calls.
    pub fn set(&self, fault: Fault) {
        lock(&self.0.state).fault = fault;
        self.0.cv.notify_all();
    }

    pub fn fault(&self) -> Fault {
        lock(&self.0.state).fault.clone()
    }

    /// `sample()` calls so far (including those that failed).
    pub fn calls(&self) -> u64 {
        lock(&self.0.state).calls
    }

    /// Waits until `sample()` was called at least `n` times; false after `timeout`.
    pub fn wait_calls(&self, n: u64, timeout: Duration) -> bool {
        self.wait(timeout, |s| s.calls >= n)
    }

    /// Waits until a call is blocked in [`Fault::Hang`] or [`Fault::HangInEvent`]; false after `timeout`.
    pub fn wait_hanging(&self, timeout: Duration) -> bool {
        self.wait(timeout, |s| s.hanging > 0)
    }

    /// Lets every hung call return, now and later (the fault becomes [`Fault::None`]).
    pub fn release(&self) {
        let mut s = lock(&self.0.state);
        s.released = true;
        s.fault = Fault::None;
        self.0.cv.notify_all();
    }

    fn wait(&self, timeout: Duration, done: impl Fn(&State) -> bool) -> bool {
        let end = Instant::now() + timeout;
        let mut s = lock(&self.0.state);
        while !done(&s) {
            let Some(left) = end.checked_duration_since(Instant::now()) else {
                return false;
            };
            s = self
                .0
                .cv
                .wait_timeout(s, left.min(Duration::from_millis(50)))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }

    /// Counts a `sample()` call and returns the fault to apply.
    fn enter(&self) -> Fault {
        let mut s = lock(&self.0.state);
        s.calls = s.calls.saturating_add(1);
        self.0.cv.notify_all();
        s.fault.clone()
    }

    /// Blocks while the fault is `fault` and the control has not been released.
    fn hang(&self, fault: &Fault) {
        let mut s = lock(&self.0.state);
        s.hanging = s.hanging.saturating_add(1);
        self.0.cv.notify_all();
        while !s.released && s.fault == *fault {
            s = self
                .0
                .cv
                .wait_timeout(s, Duration::from_millis(50))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        s.hanging = s.hanging.saturating_sub(1);
    }
}

/// A provider that fails on demand (see the module documentation).
pub struct FaultProvider {
    source: String,
    cadence: Cadence,
    series: usize,
    inner: Option<Box<dyn Provider>>,
    control: FaultControl,
    /// Calls of `sample()` under [`Fault::Flap`] and [`Fault::Garbage`].
    turn: usize,
    /// [`Fault::Churn`]: which of the two series sets `describe()` returns.
    flip: bool,
}

/// One gauge `metric` of `source` (count, LSB 1).
pub fn gauge(source: &str, metric: &str) -> Option<SeriesDesc> {
    Some(SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).ok()?,
            entity: EntityKey::system(),
            source: SourceName::new(source).ok()?,
        },
        unit: Unit::Count,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(1.0)?,
        counter_bits: None,
    })
}

impl FaultProvider {
    /// A provider of `series` gauges of `source`, with `fault` set.
    pub fn new(
        source: &str,
        cadence: Cadence,
        series: usize,
        fault: Fault,
    ) -> (FaultProvider, FaultControl) {
        let control = FaultControl::new(fault);
        let provider = FaultProvider {
            source: source.to_owned(),
            cadence,
            series,
            inner: None,
            control: control.clone(),
            turn: 0,
            flip: false,
        };
        (provider, control)
    }

    /// Wraps a real provider: its source, cadence and series, with `fault` injected on demand.
    pub fn wrap(inner: Box<dyn Provider>, fault: Fault) -> (FaultProvider, FaultControl) {
        let control = FaultControl::new(fault);
        let provider = FaultProvider {
            source: inner.source().to_owned(),
            cadence: inner.cadence(),
            series: 0,
            inner: Some(inner),
            control: control.clone(),
            turn: 0,
            flip: false,
        };
        (provider, control)
    }

    fn own_series(&self) -> Vec<SeriesDesc> {
        let suffix = if self.flip { "b" } else { "" };
        (0..self.series)
            .filter_map(|i| gauge(&self.source, &format!("fault.m{i}{suffix}")))
            .collect()
    }

    fn healthy(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        if let Some(inner) = &mut self.inner {
            return inner.sample(ctx, out);
        }
        let second = ctx.tick.micros().div_euclid(1_000_000);
        for i in 0..self.series {
            #[allow(clippy::cast_precision_loss)]
            out.put(i, second as f64);
        }
        Ok(())
    }
}

impl Provider for FaultProvider {
    fn source(&self) -> &str {
        &self.source
    }

    #[allow(clippy::panic)]
    fn describe(&self) -> Vec<SeriesDesc> {
        if self.control.fault() == Fault::PanicInDescribe {
            panic!("injected fault: describe");
        }
        match &self.inner {
            Some(inner) => inner.describe(),
            None => self.own_series(),
        }
    }

    fn cadence(&self) -> Cadence {
        self.cadence
    }

    #[allow(clippy::panic)]
    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let fault = self.control.enter();
        self.turn = self.turn.wrapping_add(1);
        match fault {
            Fault::None
            | Fault::PanicInEvent
            | Fault::HangInEvent
            | Fault::PanicInDescribe
            | Fault::Churn => self.healthy(ctx, out),
            Fault::Panic => panic!("injected fault: sample"),
            Fault::Hang => {
                self.control.hang(&Fault::Hang);
                self.healthy(ctx, out)
            }
            Fault::Error(e) => Err(e),
            Fault::Garbage => {
                let n = self.series.max(1);
                for i in 0..n {
                    let k = self.turn.wrapping_add(i) % GARBAGE.len();
                    out.put(i, GARBAGE.get(k).copied().unwrap_or(f64::NAN));
                }
                out.put(n.saturating_add(5), 1.0);
                out.put(usize::MAX, 1.0);
                out.put(0, 2.0);
                Ok(())
            }
            Fault::Flap => match self.turn % 3 {
                0 => self.healthy(ctx, out),
                1 => Err(ProviderError::Transient("injected fault: flap".to_owned())),
                _ => Err(ProviderError::Absent {
                    reason: ReasonCode::NotPresent,
                    detail: "injected fault: flap".to_owned(),
                }),
            },
        }
    }

    #[allow(clippy::panic)]
    fn on_event(&mut self, event: &RuntimeEvent) {
        match self.control.fault() {
            Fault::PanicInEvent => panic!("injected fault: on_event"),
            Fault::HangInEvent => self.control.hang(&Fault::HangInEvent),
            _ => {}
        }
        if let Some(inner) = &mut self.inner {
            inner.on_event(event);
        }
    }

    fn description_changed(&mut self) -> bool {
        match self.control.fault() {
            Fault::PanicInDescribe => true,
            Fault::Churn if self.inner.is_none() => {
                self.flip = !self.flip;
                true
            }
            _ => self
                .inner
                .as_mut()
                .is_some_and(|inner| inner.description_changed()),
        }
    }
}
