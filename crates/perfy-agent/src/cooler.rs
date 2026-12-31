//! The cooler source (M9.9, sensors.md §11, gate item SG5-06): the status reports of an NZXT Kraken of the models in
//! `perfy_model::board::kraken::MODELS`, read from its vendor-defined HID interface in the reader's session. The Kraken
//! 2023 sends a status report by itself about every 300 ms (measured, read passively; report header 0x75 0x02), so the
//! agent only reads: the interface is opened with read access only (`perfy_win::hid::HidDevice::open`), nothing is ever
//! written to the cooler, and no setting changes. Each poll drains the reports the HID driver buffered (without
//! waiting), decodes them with `perfy_model::board::kraken::status` (one layout for every listed model; the source is
//! due every 100 ms while the interface is open, and at its next open otherwise, item 255), and once a second sends the
//! latest decoded values, with the QPC time of the read: each report once, and none older than [`MAX_AGE`] (item 309,
//! ING-12, DEC-223; before, the last report went out again at every send for 3 s after the cooler stopped). The other
//! listed models send their report in answer to a request, according to the sources, and Perfy sends none
//! *(unverified)*.
//!
//! The source reports its state as `CoolerStatus`: `Unavailable{NotPresent}` without a listed Kraken (an NZXT
//! product of any other ID is never opened), `Unavailable{Transient}` after a read error or 10 s without a status
//! report once one arrived, `Degraded{NotSupported}` naming the model when the cooler has sent no status report in
//! its first 10 s (not an error: Perfy does not ask for one), `Ok` while reports arrive. These 10 s are awake time,
//! counted read by read with each step at most [`QUIET_STEP_MAX`] (item 549, BC-2680): `Instant` counts a sleep of
//! the PC, and the first read after a wake, before the cooler's next report, took the sleep for a silent cooler.
//! After the error and the silent states the interface is closed and opened again after a backoff of 1 s doubling
//! to 60 s, reset by a report (BC-91). Every state is sent again after a reconnection.

use crate::link::Source;
use perfy_model::board::kraken;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_wire::agent::{AgentMessage, CoolerMetric, CoolerSample, CoolerValue};
use std::time::{Duration, Instant};

/// How often the latest values are sent.
pub const SEND_EVERY: Duration = Duration::from_secs(1);
/// How often an open interface's buffer is drained (the agent's polling period before item 255, kept): each value's
/// QPC time stays within this of the report's arrival. Recommendation 20 of the 0.2.4 audit (P-F17, a read kept
/// pending) would replace this drain.
pub const DRAIN_EVERY: Duration = Duration::from_millis(100);
/// A report older than this is not sent (item 309, ING-12, DEC-223): one send period and one drain, the most a
/// report waits for the next send while the cooler sends; an older one is a report of a cooler that stopped
/// sending. It was 3 s, and the same report went out again at every send meanwhile.
pub const MAX_AGE: Duration = Duration::from_millis(1100);
/// Without a status report for this long, in awake time, the interface is closed and opened again.
pub const SILENCE: Duration = Duration::from_secs(10);
/// The longest step between two reads of an open interface that counts toward [`SILENCE`] (item 549, BC-2680): the
/// reads come every [`DRAIN_EVERY`]; a longer step is a sleep of the PC, which `Instant` counts, or a source thread
/// held up or not connected that long, and only this much of it counts.
pub const QUIET_STEP_MAX: Duration = Duration::from_secs(1);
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

/// An opened cooler: its model's name (`perfy_model::board::kraken::MODELS`) and its interface.
pub struct Opened {
    pub model: &'static str,
    pub reports: Box<dyn Reports>,
}

/// Opens the cooler's interface.
pub type Opener = Box<dyn FnMut() -> Result<Opened, (ReasonCode, String)>>;

/// The detail of the source without a listed Kraken.
pub const NO_KRAKEN: &str = "no supported NZXT Kraken";

/// What the detail of a present cooler that has sent no status report says after its model's name.
pub const NO_REPORT_YET: &str =
    "no status report from the cooler yet; Perfy does not ask the cooler for one";

/// The real interface: a Kraken's vendor HID collection, opened as the user.
struct HidReports(perfy_win::hid::HidDevice);

impl Reports for HidReports {
    fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
        self.0.read(Duration::ZERO).map_err(|e| e.to_string())
    }
}

/// The interface to open among `found`, with its model's name: the first vendor-defined collection (usage page
/// 0xFF00 or above) of NZXT's vendor ID and a listed product ID; an interface of any other product is never chosen.
pub fn pick(found: &[perfy_win::hid::HidInfo]) -> Option<(&perfy_win::hid::HidInfo, &'static str)> {
    found
        .iter()
        .filter(|i| i.vendor_id == kraken::VENDOR_ID && i.usage_page >= 0xFF00)
        .find_map(|i| Some((i, kraken::model(i.product_id)?)))
}

/// Opens the first vendor-defined HID collection of a listed Kraken ([`pick`]) for reading only.
pub fn open_kraken() -> Result<Opened, (ReasonCode, String)> {
    let ids: Vec<u16> = kraken::MODELS.iter().map(|(id, _)| *id).collect();
    let found = perfy_win::hid::find(kraken::VENDOR_ID, &ids)
        .map_err(|e| (ReasonCode::Transient, format!("HID interfaces: {e}")))?;
    let (info, model) = pick(&found).ok_or((ReasonCode::NotPresent, NO_KRAKEN.to_owned()))?;
    let device = perfy_win::hid::HidDevice::open(info)
        .map_err(|e| (ReasonCode::Transient, format!("{model}: {e}")))?;
    Ok(Opened {
        model,
        reports: Box::new(HidReports(device)),
    })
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
    /// The open cooler's model.
    model: &'static str,
    /// Whether a status report was ever decoded: silence afterwards is a fault, before it the cooler waits for a
    /// request Perfy does not send.
    heard: bool,
    next_open: Option<Instant>,
    backoff: Duration,
    /// The latest decoded report: when it was read, its QPC time and its values.
    latest: Option<(Instant, u64, Vec<CoolerValue>)>,
    /// Whether `latest` was decoded since the last send (item 309, ING-12): each report is sent once.
    unsent: bool,
    next_send: Option<Instant>,
    /// The previous read of the open interface (its open at first); `None` while it is closed.
    read_at: Option<Instant>,
    /// The awake time without a status report since the last one or the open, counted read by read, each step at
    /// most [`QUIET_STEP_MAX`] (item 549).
    quiet: Duration,
    status: SourceStatus,
    sent_status: Option<SourceStatus>,
}

impl CoolerSource {
    pub fn new(open: Opener, qpc: Box<dyn Fn() -> u64>) -> CoolerSource {
        CoolerSource {
            open,
            qpc,
            device: None,
            model: "",
            heard: false,
            next_open: None,
            backoff: BACKOFF_FIRST,
            latest: None,
            unsent: false,
            next_send: None,
            read_at: None,
            quiet: Duration::ZERO,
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

    /// Closes the interface and waits before the next open (doubling, BC-91).
    fn close(&mut self, now: Instant) {
        self.device = None;
        self.read_at = None;
        self.quiet = Duration::ZERO;
        self.next_open = Some(now + self.backoff);
        self.backoff = (self.backoff * 2).min(BACKOFF_MAX);
    }

    /// Closes the interface after a failure.
    fn fail(&mut self, now: Instant, reason: ReasonCode, detail: String) {
        self.close(now);
        // BC-3049: an OS error text of any length; a detail over the wire's cap cannot be encoded, and the link
        // would drop the whole status.
        self.status = SourceStatus::Unavailable {
            reason,
            detail: perfy_model::sanitize::text(&detail, perfy_wire::model::MAX_DETAIL),
        };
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
                        self.unsent = true;
                        self.heard = true;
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
        let fresh = self.latest.as_ref().is_some_and(|(t, _, _)| *t == now);
        let step = self.read_at.map_or(Duration::ZERO, |at| {
            now.saturating_duration_since(at).min(QUIET_STEP_MAX)
        });
        self.read_at = Some(self.read_at.map_or(now, |at| at.max(now)));
        self.quiet = if fresh {
            Duration::ZERO
        } else {
            self.quiet.saturating_add(step)
        };
        if self.quiet >= SILENCE {
            if self.heard {
                self.fail(
                    now,
                    ReasonCode::Transient,
                    "no status report for 10 s".to_owned(),
                );
            } else {
                // Present, never heard: a cooler that waits for a status request (not an error).
                let detail = format!("{}: {NO_REPORT_YET}", self.model);
                self.close(now);
                self.status = SourceStatus::Degraded {
                    reason: ReasonCode::NotSupported,
                    detail,
                };
            }
        } else if fresh {
            self.backoff = BACKOFF_FIRST;
            self.status = SourceStatus::Ok;
        }
    }
}

impl Source for CoolerSource {
    fn poll(&mut self, now: Instant, out: &mut Vec<AgentMessage>) {
        if self.device.is_none() && self.next_open.is_none_or(|t| now >= t) {
            match (self.open)() {
                Ok(opened) => {
                    self.device = Some(opened.reports);
                    self.model = opened.model;
                    self.read_at = Some(now);
                    self.quiet = Duration::ZERO;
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
            // Item 309 (ING-12): each report once, never the same one again.
            if let Some((at, qpc, values)) = &self.latest
                && self.unsent
                && now.saturating_duration_since(*at) <= MAX_AGE
                && self.status.is_ok()
            {
                out.push(AgentMessage::Cooler(CoolerSample {
                    qpc: *qpc,
                    values: values.clone(),
                }));
                self.unsent = false;
            }
        }
    }

    fn connected(&mut self) {
        self.sent_status = None;
        self.next_send = None;
    }

    /// Item 255: with the interface open, the buffer is drained every [`DRAIN_EVERY`]; without it, the next open
    /// (`None` there: at once). Nothing is sent without an open interface: its state goes out at the poll that
    /// changes it.
    fn next_due(&self, now: Instant) -> Option<Instant> {
        if self.device.is_some() {
            now.checked_add(DRAIN_EVERY)
        } else {
            Some(self.next_open.unwrap_or(now))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    /// An unsolicited status report (header 0x75 0x02; status fields of a live read, other bytes zero).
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

    /// A source whose opener finds a cooler of `model` (none for `None`), its read queue and its open count.
    fn source_of(model: Option<&'static str>) -> (CoolerSource, Queue, Rc<RefCell<u32>>) {
        let queue: Queue = Rc::new(RefCell::new(VecDeque::new()));
        let opens = Rc::new(RefCell::new(0u32));
        let (q, o) = (Rc::clone(&queue), Rc::clone(&opens));
        let open: Opener = Box::new(move || {
            *o.borrow_mut() += 1;
            match model {
                Some(model) => Ok(Opened {
                    model,
                    reports: Box::new(Script(Rc::clone(&q))),
                }),
                None => Err((ReasonCode::NotPresent, NO_KRAKEN.to_owned())),
            }
        });
        (CoolerSource::new(open, Box::new(|| 42)), queue, opens)
    }

    fn source(present: bool) -> (CoolerSource, Queue, Rc<RefCell<u32>>) {
        source_of(present.then_some("NZXT Kraken 2024 Elite RGB"))
    }

    /// A HID interface of NZXT's vendor ID for the selection tests.
    fn interface(product_id: u16, usage_page: u16) -> perfy_win::hid::HidInfo {
        perfy_win::hid::HidInfo {
            path: vec![0],
            vendor_id: kraken::VENDOR_ID,
            product_id,
            version: 0x0100,
            usage_page,
            usage: 1,
            input_len: 64,
            output_len: 64,
            feature_len: 64,
        }
    }

    /// Every listed model's vendor collection is chosen and named after its product ID (sensors.md §11).
    #[test]
    fn each_listed_kraken_is_opened_under_its_model_name() {
        let chosen: Vec<(u16, Option<(u16, &str)>)> = kraken::MODELS
            .iter()
            .map(|(id, _)| {
                let found = [interface(*id, 0x0001), interface(*id, 0xFF00)];
                (*id, pick(&found).map(|(i, model)| (i.usage_page, model)))
            })
            .collect();
        assert_eq!(
            chosen,
            [
                (0x300E, Some((0xFF00, "NZXT Kraken 2023"))),
                (0x300C, Some((0xFF00, "NZXT Kraken 2023 Elite"))),
                (0x3012, Some((0xFF00, "NZXT Kraken 2024 Elite RGB"))),
                (0x3014, Some((0xFF00, "NZXT Kraken 2024 Plus"))),
                (0x3008, Some((0xFF00, "NZXT Kraken Z53/Z63/Z73"))),
            ]
        );
    }

    /// An NZXT product that is not listed (the X53/X63/X73 at 0x2007 and 0x2014, which stream only after an
    /// initialisation command; any other ID), a listed ID of another vendor and a listed Kraken's non-vendor
    /// collection are never opened.
    #[test]
    fn an_unlisted_product_is_not_opened() {
        let mut other_vendor = interface(0x300E, 0xFF00);
        other_vendor.vendor_id = 0x1234;
        let found = [
            interface(0x2007, 0xFF00),
            interface(0x2014, 0xFF00),
            interface(0x300D, 0xFF00),
            interface(0x0000, 0xFF00),
            other_vendor,
            interface(0x300C, 0x0001),
        ];
        assert_eq!(pick(&found), None);
    }

    /// Every listed model decodes the same report to the same values: one decoder for the family.
    #[test]
    fn every_model_reads_the_same_report_alike() {
        let samples: Vec<Vec<CoolerValue>> = kraken::MODELS
            .iter()
            .map(|(_, model)| {
                let (mut s, q, _) = source_of(Some(model));
                q.borrow_mut().push_back(Ok(Some(report())));
                let mut out = Vec::new();
                s.poll(Instant::now(), &mut out);
                out.into_iter()
                    .find_map(|m| match m {
                        AgentMessage::Cooler(c) => Some(c.values),
                        _ => None,
                    })
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(samples.len(), kraken::MODELS.len());
        assert_eq!(samples[0].len(), 5, "{samples:?}");
        assert!(samples.iter().all(|v| *v == samples[0]), "{samples:?}");
    }

    /// A listed cooler that sends no status report (one that waits for the request Perfy does not send) is
    /// Degraded, not an error: the detail names the model and says why; no values are sent; the state stays
    /// the same across the reopenings until a report arrives.
    #[test]
    fn a_present_cooler_without_reports_is_degraded_and_named() {
        let (mut s, q, opens) = source_of(Some("NZXT Kraken 2024 Elite RGB"));
        let t = Instant::now();
        let mut out = Vec::new();
        for secs in 0..=40 {
            s.poll(t + Duration::from_secs(secs), &mut out);
        }
        let statuses: Vec<&SourceStatus> = out
            .iter()
            .filter_map(|m| match m {
                AgentMessage::CoolerStatus(st) => Some(st),
                _ => None,
            })
            .collect();
        let silent = SourceStatus::Degraded {
            reason: ReasonCode::NotSupported,
            detail: "NZXT Kraken 2024 Elite RGB: no status report from the cooler yet; Perfy does not ask the \
                     cooler for one"
                .to_owned(),
        };
        assert_eq!(statuses.last(), Some(&&silent), "{statuses:?}");
        assert_eq!(
            statuses.iter().filter(|st| ***st == silent).count(),
            1,
            "sent once: {statuses:?}"
        );
        assert!(!out.iter().any(|m| matches!(m, AgentMessage::Cooler(_))));
        assert!(*opens.borrow() >= 2, "opened again after a backoff");
        out.clear();
        q.borrow_mut().push_back(Ok(Some(report())));
        for secs in 41..=130 {
            s.poll(t + Duration::from_secs(secs), &mut out);
            if out.iter().any(|m| matches!(m, AgentMessage::Cooler(_))) {
                break;
            }
        }
        assert!(
            out.contains(&AgentMessage::CoolerStatus(SourceStatus::Ok)),
            "{out:?}"
        );
    }

    /// Garbage, short, empty and all-ones reports, with or without the status header, never panic the source;
    /// a report it cannot decode sends no values.
    #[test]
    fn garbage_reports_never_panic() {
        let (mut s, q, _) = source(true);
        let t = Instant::now();
        let mut out = Vec::new();
        let mut step = 0u64;
        for len in 0..=80usize {
            for fill in [0x00u8, 0x75, 0xFF] {
                for header in [None, Some([0x75u8, 0x01]), Some([0x75, 0x02])] {
                    let mut r = vec![fill; len];
                    if let Some(h) = header {
                        for (b, v) in r.iter_mut().zip(h) {
                            *b = v;
                        }
                    }
                    q.borrow_mut().push_back(Ok(Some(r)));
                    step += 1;
                    s.poll(t + Duration::from_millis(step), &mut out);
                }
            }
        }
        for m in &out {
            if let AgentMessage::Cooler(c) = m {
                assert!(c.values.iter().all(|v| v.value.is_finite()), "{c:?}");
            }
        }
        let (mut s, q, _) = source(true);
        let mut out = Vec::new();
        q.borrow_mut().push_back(Ok(Some(vec![0x11; 64])));
        q.borrow_mut().push_back(Ok(Some(Vec::new())));
        s.poll(t, &mut out);
        assert!(!out.iter().any(|m| matches!(m, AgentMessage::Cooler(_))));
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

    /// The cooler messages among `out`.
    fn coolers(out: &[AgentMessage]) -> usize {
        out.iter()
            .filter(|m| matches!(m, AgentMessage::Cooler(_)))
            .count()
    }

    /// Item 309 (ING-12, DEC-223): a report is sent once; a send with no report since sends nothing (before, the
    /// last report went out again at every send for 3 s), and the next report is sent at the next send. The
    /// source stays Ok meanwhile.
    #[test]
    fn each_report_is_sent_once() {
        let (mut s, q, _) = source(true);
        let t = Instant::now();
        q.borrow_mut().push_back(Ok(Some(report())));
        let mut out = Vec::new();
        s.poll(t, &mut out);
        assert_eq!(coolers(&out), 1);
        out.clear();
        s.poll(t + Duration::from_millis(1000), &mut out);
        assert_eq!(coolers(&out), 0, "the same report again: {out:?}");
        q.borrow_mut().push_back(Ok(Some(report())));
        s.poll(t + Duration::from_millis(1500), &mut out);
        s.poll(t + Duration::from_millis(2000), &mut out);
        assert_eq!(coolers(&out), 1, "the next report: {out:?}");
        assert!(
            !out.iter()
                .any(|m| matches!(m, AgentMessage::CoolerStatus(_)))
        );
    }

    /// Item 309 (ING-12): a report that waited more than one send period and one drain is not sent: the cooler
    /// stopped sending (before, up to 3 s).
    #[test]
    fn a_report_older_than_one_send_period_is_not_sent() {
        let (mut s, q, _) = source(true);
        let t = Instant::now();
        let mut out = Vec::new();
        s.poll(t, &mut out);
        q.borrow_mut().push_back(Ok(Some(report())));
        s.poll(t + Duration::from_millis(500), &mut out);
        assert_eq!(coolers(&out), 0, "before the next send");
        s.poll(t + Duration::from_millis(1700), &mut out);
        assert_eq!(coolers(&out), 0, "1.2 s old at the send: {out:?}");
        q.borrow_mut().push_back(Ok(Some(report())));
        s.poll(t + Duration::from_millis(2700), &mut out);
        assert_eq!(coolers(&out), 1, "a fresh report goes out");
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
                detail: "no supported NZXT Kraken".to_owned()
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
        // Read every 100 ms, as the source is due while open: a longer step counts at most 1 s (item 549).
        for ms in (1300..=12_000).step_by(100) {
            s.poll(t + Duration::from_millis(ms), &mut out);
        }
        assert!(
            out.iter().any(|m| matches!(
                m,
                AgentMessage::CoolerStatus(SourceStatus::Unavailable { detail, .. }) if detail.contains("10 s")
            )),
            "{out:?}"
        );
    }

    /// Item 549 (BC-2680): an 8-hour sleep is not taken for a silent cooler. A report, 2 s of polls without one
    /// before the sleep and 5 s after it make 8 s of awake silence (the sleep counts one second): the interface stays
    /// open and the status Ok. Before, the first poll after the wake measured 8 hours on `Instant` and closed it.
    #[test]
    fn a_sleep_is_not_taken_for_a_silent_cooler() {
        let (mut s, q, opens) = source(true);
        let t = Instant::now();
        q.borrow_mut().push_back(Ok(Some(report())));
        let mut out = Vec::new();
        let wake = t + Duration::from_secs(8 * 3600);
        let looks = (0..=20)
            .map(|n| t + Duration::from_millis(100 * n))
            .chain((0..=50).map(|n| wake + Duration::from_millis(100 * n)));
        for at in looks {
            s.poll(at, &mut out);
        }
        assert_eq!((s.status.clone(), *opens.borrow()), (SourceStatus::Ok, 1));
    }

    /// Item 549 (BC-2680): a sleep counts one step of [`QUIET_STEP_MAX`] (1 s) toward [`SILENCE`], and the silence
    /// counted before it goes on after the wake: a report, 2 s of reads without one, an 8-hour sleep, then reads every
    /// 100 ms close the interface as silent at the read that reaches 10 s (2 + 1 + 7 s), 7 s after the wake.
    #[test]
    fn a_silence_across_a_sleep_counts_the_sleep_as_one_step() {
        let (mut s, q, _) = source(true);
        let t = Instant::now();
        q.borrow_mut().push_back(Ok(Some(report())));
        let mut out = Vec::new();
        for n in 0..=20 {
            s.poll(t + Duration::from_millis(100 * n), &mut out);
        }
        let wake = t + Duration::from_secs(8 * 3600);
        let silent = |out: &[AgentMessage]| {
            out.iter().any(|m| {
                matches!(
                    m,
                    AgentMessage::CoolerStatus(SourceStatus::Unavailable { detail, .. })
                        if detail == "no status report for 10 s"
                )
            })
        };
        let closed_at = (0..=100)
            .map(|n| Duration::from_millis(100 * n))
            .find(|after| {
                s.poll(wake + *after, &mut out);
                silent(&out)
            });
        assert_eq!(closed_at, Some(Duration::from_secs(7)));
    }

    /// BC-3049 (item 309): a read error of 300 bytes made a status detail the wire cannot carry; the link dropped
    /// the status whole. It is cut to the wire's 256 bytes and the status encodes.
    #[test]
    fn a_long_read_error_still_makes_a_status_that_encodes() {
        let (mut s, q, _) = source(true);
        let t = Instant::now();
        q.borrow_mut().push_back(Ok(Some(report())));
        let mut out = Vec::new();
        s.poll(t, &mut out);
        q.borrow_mut().push_back(Err("r".repeat(300)));
        s.poll(t + Duration::from_millis(100), &mut out);
        let Some(last @ AgentMessage::CoolerStatus(SourceStatus::Unavailable { detail, .. })) =
            out.last()
        else {
            panic!("{out:?}")
        };
        assert!(
            detail.len() <= perfy_wire::model::MAX_DETAIL,
            "{} bytes",
            detail.len()
        );
        assert!(last.to_payload().is_ok());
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
            ("preflight.rs", include_str!("preflight.rs")),
            ("preflight_tests.rs", include_str!("preflight_tests.rs")),
            ("source_scan_tests.rs", include_str!("source_scan_tests.rs")),
            ("sources.rs", include_str!("sources.rs")),
            ("stop.rs", include_str!("stop.rs")),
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

    /// Item 255: without a cooler the source is due at its next open (1 s, then doubling: 2 s), with an open
    /// interface every 100 ms (the drain); a poll before the next open opens nothing.
    #[test]
    fn the_source_is_due_at_its_next_open_or_its_next_drain() {
        let t = Instant::now();
        let (mut absent, _, opens) = source(false);
        assert_eq!(absent.next_due(t), Some(t), "never opened: due now");
        let mut out = Vec::new();
        absent.poll(t, &mut out);
        assert_eq!(absent.next_due(t), Some(t + BACKOFF_FIRST));
        absent.poll(t + BACKOFF_FIRST / 2, &mut out);
        assert_eq!(*opens.borrow(), 1, "an early poll opens nothing");
        absent.poll(t + BACKOFF_FIRST, &mut out);
        assert_eq!(
            (*opens.borrow(), absent.next_due(t + BACKOFF_FIRST)),
            (2, Some(t + BACKOFF_FIRST * 3))
        );
        let (mut present, _, _) = source(true);
        present.poll(t, &mut out);
        assert_eq!(present.next_due(t), Some(t + DRAIN_EVERY));
    }

    /// M9.9 live, as the user: the real source opens the listed Kraken of the PC the hardware tier runs on and
    /// reports its values within a few seconds; nothing is written to the cooler.
    #[test]
    fn hw_the_real_source_reads_the_cooler() {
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
