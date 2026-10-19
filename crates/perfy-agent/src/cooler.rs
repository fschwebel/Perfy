//! The cooler source (M9.9, sensors.md §11, gate item SG5-06): the NZXT Kraken 2023's status reports, read from its
//! vendor-defined HID interface in the reader's session.
//!
//! The cooler sends a status report by itself about every 300 ms (measured on this machine on 2026-10-05, report
//! header 0x75 0x02), so the agent only reads: the interface is opened with read access only
//! (`perfy_win::hid::HidDevice::open`), nothing is ever written to the cooler, and no setting changes. Each poll
//! drains the reports
//! the HID driver buffered (without waiting), decodes them with `perfy_model::board::kraken::status`, and once a
//! second sends the latest decoded values, with the QPC time of the read.
//!
//! The source reports its state as `CoolerStatus`: `Unavailable{NotPresent}` without a Kraken 2023,
//! `Unavailable{Transient}` after a read error or 10 s without a status report (the interface is then closed and
//! opened again after a backoff of 1 s doubling to 60 s, reset by a report, BC-91), `Ok` while reports arrive. Every
//! state is sent again after a reconnection.

use crate::link::Source;
use perfy_model::board::kraken;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_wire::agent::{AgentMessage, CoolerMetric, CoolerSample, CoolerValue};
use std::time::{Duration, Instant};

/// How often the latest values are sent.
pub const SEND_EVERY: Duration = Duration::from_secs(1);
/// Values older than this are not sent.
pub const MAX_AGE: Duration = Duration::from_secs(3);
/// Without a status report for this long, the interface is closed and opened again.
pub const SILENCE: Duration = Duration::from_secs(10);
/// Most reports read in one poll (the HID driver buffers 32 by default).
pub const MAX_DRAIN: usize = 32;
/// The first and the longest wait before opening the interface again.
pub const BACKOFF_FIRST: Duration = Duration::from_secs(1);
pub const BACKOFF_MAX: Duration = Duration::from_secs(60);

/// An open cooler interface, as the source reads it.
pub trait Reports {
    /// One buffered input report, or `None` when none is waiting.
    fn next(&mut self) -> Result<Option<Vec<u8>>, String>;
}

/// Opens the cooler's interface.
pub type Opener = Box<dyn FnMut() -> Result<Box<dyn Reports>, (ReasonCode, String)>>;

/// The real interface: the Kraken 2023's vendor HID collection, opened as the user.
struct HidReports(perfy_win::hid::HidDevice);

impl Reports for HidReports {
    fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
        self.0.read(Duration::ZERO).map_err(|e| e.to_string())
    }
}

/// Opens the first vendor-defined HID collection (usage page 0xFF00 or above) of the Kraken 2023.
pub fn open_kraken() -> Result<Box<dyn Reports>, (ReasonCode, String)> {
    let found = perfy_win::hid::find(kraken::VENDOR_ID, kraken::PRODUCT_ID)
        .map_err(|e| (ReasonCode::Transient, format!("HID interfaces: {e}")))?;
    let info = found
        .iter()
        .find(|i| i.usage_page >= 0xFF00)
        .ok_or((ReasonCode::NotPresent, "no NZXT Kraken 2023".to_owned()))?;
    let device = perfy_win::hid::HidDevice::open(info)
        .map_err(|e| (ReasonCode::Transient, format!("the Kraken interface: {e}")))?;
    Ok(Box::new(HidReports(device)))
}

/// The cooler values of a decoded report, in metric order (absent fields left out).
pub fn values(s: &kraken::Status) -> Vec<CoolerValue> {
    [
        (CoolerMetric::CoolantTemperature, s.coolant),
        (CoolerMetric::PumpSpeed, s.pump_speed),
        (CoolerMetric::PumpDuty, s.pump_duty),
        (CoolerMetric::FanSpeed, s.fan_speed),
        (CoolerMetric::FanDuty, s.fan_duty),
    ]
    .into_iter()
    .filter_map(|(metric, v)| {
        Some(CoolerValue {
            metric,
            value: f64::from(v?),
        })
    })
    .collect()
}

/// The cooler source.
pub struct CoolerSource {
    open: Opener,
    qpc: Box<dyn Fn() -> u64>,
    device: Option<Box<dyn Reports>>,
    next_open: Option<Instant>,
    backoff: Duration,
    /// The latest decoded report: when it was read, its QPC time and its values.
    latest: Option<(Instant, u64, Vec<CoolerValue>)>,
    next_send: Option<Instant>,
    opened_at: Option<Instant>,
    status: SourceStatus,
    sent_status: Option<SourceStatus>,
}

impl CoolerSource {
    pub fn new(open: Opener, qpc: Box<dyn Fn() -> u64>) -> CoolerSource {
        CoolerSource {
            open,
            qpc,
            device: None,
            next_open: None,
            backoff: BACKOFF_FIRST,
            latest: None,
            next_send: None,
            opened_at: None,
            status: SourceStatus::Unavailable {
                reason: ReasonCode::Transient,
                detail: "not opened yet".to_owned(),
            },
            sent_status: None,
        }
    }

    /// The production source: the real interface and the system QPC.
    pub fn real() -> CoolerSource {
        CoolerSource::new(Box::new(open_kraken), Box::new(perfy_win::clock::qpc_now))
    }

    /// Closes the interface after a failure and waits before the next open (doubling, BC-91).
    fn fail(&mut self, now: Instant, reason: ReasonCode, detail: String) {
        self.device = None;
        self.opened_at = None;
        self.next_open = Some(now + self.backoff);
        self.backoff = (self.backoff * 2).min(BACKOFF_MAX);
        self.status = SourceStatus::Unavailable { reason, detail };
    }

    fn read_reports(&mut self, now: Instant) {
        let Some(device) = self.device.as_mut() else {
            return;
        };
        let mut failed = None;
        for _ in 0..MAX_DRAIN {
            match device.next() {
                Ok(Some(report)) => {
                    if let Some(s) = kraken::status(&report) {
                        self.latest = Some((now, (self.qpc)(), values(&s)));
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        if let Some(e) = failed {
            self.fail(now, ReasonCode::Transient, format!("read: {e}"));
            return;
        }
        let last = self
            .latest
            .as_ref()
            .map(|(t, _, _)| *t)
            .max(self.opened_at)
            .unwrap_or(now);
        if now.saturating_duration_since(last) >= SILENCE {
            self.fail(
                now,
                ReasonCode::Transient,
                "no status report for 10 s".to_owned(),
            );
        } else if self.latest.as_ref().is_some_and(|(t, _, _)| *t == now) {
            self.backoff = BACKOFF_FIRST;
            self.status = SourceStatus::Ok;
        }
    }
}

impl Source for CoolerSource {
    fn poll(&mut self, now: Instant, out: &mut Vec<AgentMessage>) {
        if self.device.is_none() && self.next_open.is_none_or(|t| now >= t) {
            match (self.open)() {
                Ok(device) => {
                    self.device = Some(device);
                    self.opened_at = Some(now);
                    self.next_open = None;
                }
                Err((reason, detail)) => self.fail(now, reason, detail),
            }
        }
        self.read_reports(now);
        if self.sent_status.as_ref() != Some(&self.status) {
            out.push(AgentMessage::CoolerStatus(self.status.clone()));
            self.sent_status = Some(self.status.clone());
        }
        if self.next_send.is_none_or(|t| now >= t) {
            self.next_send = Some(now + SEND_EVERY);
            if let Some((at, qpc, values)) = &self.latest
                && now.saturating_duration_since(*at) <= MAX_AGE
                && self.status.is_ok()
            {
                out.push(AgentMessage::Cooler(CoolerSample {
                    qpc: *qpc,
                    values: values.clone(),
                }));
            }
        }
    }

    fn connected(&mut self) {
        self.sent_status = None;
        self.next_send = None;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    /// The unsolicited report of this machine's cooler (status fields of the live read, other bytes zero).
    fn report() -> Vec<u8> {
        let mut r = vec![0u8; 64];
        r[..2].copy_from_slice(&[0x75, 0x02]);
        r[15..27].copy_from_slice(&[
            0x26, 0x06, 0x18, 0x06, 0x23, 0x23, 0x01, 0x00, 0x9f, 0x02, 0x23, 0x23,
        ]);
        r
    }

    type Queue = Rc<RefCell<VecDeque<Result<Option<Vec<u8>>, String>>>>;

    /// A scripted interface: the queued reads, then nothing.
    struct Script(Queue);

    impl Reports for Script {
        fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
            Ok(self.0.borrow_mut().pop_front().transpose()?.flatten())
        }
    }

    fn source(present: bool) -> (CoolerSource, Queue, Rc<RefCell<u32>>) {
        let queue: Queue = Rc::new(RefCell::new(VecDeque::new()));
        let opens = Rc::new(RefCell::new(0u32));
        let (q, o) = (Rc::clone(&queue), Rc::clone(&opens));
        let open: Opener = Box::new(move || {
            *o.borrow_mut() += 1;
            if present {
                Ok(Box::new(Script(Rc::clone(&q))) as Box<dyn Reports>)
            } else {
                Err((ReasonCode::NotPresent, "no NZXT Kraken 2023".to_owned()))
            }
        });
        (CoolerSource::new(open, Box::new(|| 42)), queue, opens)
    }

    #[test]
    fn reports_become_one_message_a_second_with_the_decoded_values() {
        let (mut s, q, _) = source(true);
        let t = Instant::now();
        q.borrow_mut().push_back(Ok(Some(report())));
        q.borrow_mut().push_back(Ok(Some(report())));
        let mut out = Vec::new();
        s.poll(t, &mut out);
        assert_eq!(out[0], AgentMessage::CoolerStatus(SourceStatus::Ok));
        let AgentMessage::Cooler(sample) = &out[1] else {
            panic!("{out:?}")
        };
        assert_eq!(sample.qpc, 42);
        assert_eq!(sample.values.len(), 5);
        assert_eq!(sample.values[0].metric, CoolerMetric::CoolantTemperature);
        assert!((sample.values[0].value - 38.6).abs() < 1e-4);
        out.clear();
        q.borrow_mut().push_back(Ok(Some(report())));
        s.poll(t + Duration::from_millis(300), &mut out);
        assert!(out.is_empty(), "at most one message a second: {out:?}");
        s.poll(t + Duration::from_millis(1000), &mut out);
        assert!(matches!(out[0], AgentMessage::Cooler(_)));
    }

    #[test]
    fn without_a_kraken_the_source_says_so_and_retries_with_a_growing_wait() {
        let (mut s, _, opens) = source(false);
        let t = Instant::now();
        let mut out = Vec::new();
        s.poll(t, &mut out);
        assert_eq!(
            out,
            [AgentMessage::CoolerStatus(SourceStatus::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: "no NZXT Kraken 2023".to_owned()
            })]
        );
        for ms in [500, 1000, 2000, 3000, 7000] {
            s.poll(t + Duration::from_millis(ms), &mut out);
        }
        assert_eq!(*opens.borrow(), 4, "at 0, 1, 3 and 7 s");
    }

    #[test]
    fn a_read_error_or_a_silent_interface_closes_it_and_opens_it_again() {
        let (mut s, q, opens) = source(true);
        let t = Instant::now();
        q.borrow_mut().push_back(Ok(Some(report())));
        let mut out = Vec::new();
        s.poll(t, &mut out);
        q.borrow_mut().push_back(Err("device removed".to_owned()));
        s.poll(t + Duration::from_millis(100), &mut out);
        assert!(matches!(
            out.last(),
            Some(AgentMessage::CoolerStatus(SourceStatus::Unavailable {
                reason: ReasonCode::Transient,
                ..
            }))
        ));
        s.poll(t + Duration::from_millis(1200), &mut out);
        assert_eq!(*opens.borrow(), 2);
        out.clear();
        s.poll(t + Duration::from_secs(12), &mut out);
        assert!(
            out.iter().any(|m| matches!(
                m,
                AgentMessage::CoolerStatus(SourceStatus::Unavailable { detail, .. }) if detail.contains("10 s")
            )),
            "{out:?}"
        );
    }

    #[test]
    fn other_reports_are_ignored_and_a_reconnection_sends_the_state_again() {
        let (mut s, q, _) = source(true);
        let t = Instant::now();
        let mut other = report();
        other[0] = 0x11;
        q.borrow_mut().push_back(Ok(Some(other)));
        let mut out = Vec::new();
        s.poll(t, &mut out);
        assert!(!out.iter().any(|m| matches!(m, AgentMessage::Cooler(_))));
        s.connected();
        out.clear();
        s.poll(t + Duration::from_millis(10), &mut out);
        assert!(matches!(out[0], AgentMessage::CoolerStatus(_)));
    }

    /// SG5-06 (SG5-F07): nothing in the agent or in the HID layer can send to a HID device. A source scan of the
    /// production code (comments and test items left out, each up to its own end: BC-2402, the scan stopped at the
    /// first `#[cfg(test)]` of each file) of every agent module and of `perfy_win::hid`: no write call in any
    /// syntax, no output or feature report, no device control, no write access, no cooler query.
    #[test]
    fn the_agent_and_the_hid_layer_never_write_to_a_device() {
        let sources = [
            ("args.rs", include_str!("args.rs")),
            ("checks.rs", include_str!("checks.rs")),
            ("contain.rs", include_str!("contain.rs")),
            ("contain_tests.rs", include_str!("contain_tests.rs")),
            ("cooler.rs", include_str!("cooler.rs")),
            ("gpu.rs", include_str!("gpu.rs")),
            ("gpus.rs", include_str!("gpus.rs")),
            ("link.rs", include_str!("link.rs")),
            ("logging.rs", include_str!("logging.rs")),
            ("main.rs", include_str!("main.rs")),
            ("nvidia.rs", include_str!("nvidia.rs")),
            ("source_scan_tests.rs", include_str!("source_scan_tests.rs")),
            ("sources.rs", include_str!("sources.rs")),
            ("supervisor.rs", include_str!("supervisor.rs")),
            ("worker.rs", include_str!("worker.rs")),
            (
                "perfy-win hid.rs",
                include_str!("../../perfy-win/src/hid.rs"),
            ),
        ];
        let modules: Vec<String> = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".rs"))
            .collect();
        for m in &modules {
            assert!(
                sources.iter().any(|(n, _)| n == m),
                "{m} is not scanned: add it to this list"
            );
        }
        for (name, src) in sources {
            let production = crate::source_scan_tests::without_test_items(src);
            let code: String = production
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join(
                    "
",
                );
            for forbidden in [
                "WriteFile",
                "HidD_Set",
                "DeviceIoControl",
                "GENERIC_WRITE",
                "GENERIC_ALL",
                "write(",
                "write_all(",
                "Query",
            ] {
                assert!(!code.contains(forbidden), "{name} contains {forbidden}");
            }
        }
    }

    /// M9.9 live, as the user: the real source opens this machine's Kraken 2023 and reports its values within a
    /// few seconds; nothing is written to the cooler.
    #[test]
    fn hw_the_real_source_reads_the_kraken() {
        let mut s = CoolerSource::real();
        let end = Instant::now() + Duration::from_secs(5);
        let mut out = Vec::new();
        while Instant::now() < end {
            s.poll(Instant::now(), &mut out);
            if out.iter().any(|m| matches!(m, AgentMessage::Cooler(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let sample = out
            .iter()
            .find_map(|m| match m {
                AgentMessage::Cooler(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no cooler values: {out:?}"));
        for v in &sample.values {
            println!("{:?} = {}", v.metric, v.value);
            assert!(v.metric.in_range(v.value));
        }
        assert!(sample.values.len() >= 4, "{sample:?}");
    }
}
