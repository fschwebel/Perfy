//! The agent's GPU sources as one (CP.1): the AMD source ([`crate::gpu`], ADLX and ADL) and the NVIDIA source
//! ([`crate::nvidia`], NVML) each keep their own session, retries and audits; this merges what they send into the
//! one `Gpus` declaration, `Samples` indices and `GpuStatus` of the agent protocol.
//!
//! - Declaration: the AMD GPUs first, then the NVIDIA ones, re-sent whenever either list changes; a GPU instance
//!   already declared (by the other vendor) is dropped, and the list stops at `MAX_GPUS` GPUs and `MAX_SERIES`
//!   series.
//! - Values: each vendor's GPU positions are shifted to the merged declaration; values of a dropped GPU are left out.
//!   The vendors' `Samples` keep their own read times, in poll order (AMD, then NVIDIA), so times never go back.
//! - Status ([`merge_status`]): `Ok` when a vendor runs (`Ok` or `Degraded`) and none is refused or `Degraded`;
//!   `Degraded` when one runs and another is unavailable for a reason other than `NotPresent` (R26-F03: a refusal
//!   of vendor code stays visible) or a vendor is `Degraded` (security review of item 309, N1), with a refusal's
//!   reason first and each such vendor's name, reason and detail; `Disabled` when all are off; else `Unavailable`
//!   with the most telling reason (a refusal before `NotPresent`) and every vendor's detail. A vendor switched off
//!   (`Disabled`) beside another keeps a part of its own, "<name>: DisabledByConfig: " without a detail, so that the
//!   window shows it off rather than Ok (item 339): `Degraded` when one runs, carrying that part (its reason is the
//!   merged one only when no other vendor has a part), and in `Unavailable` among the others' parts.
//! - Nothing merged is sent before every vendor reported its status, at start and after a new connection.
//! - A resume (`resumed`) is passed to each vendor source.

use crate::link::Source;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_wire::agent::{AgentMessage, Configure, GpuDecl, MAX_GPUS, MAX_SERIES, Samples};
use perfy_wire::model::MAX_DETAIL;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// One vendor source and what it last sent.
pub struct Vendor {
    /// The name used in merged status details (`adlx`, `nvml`).
    pub name: &'static str,
    pub source: Box<dyn Source>,
    /// Set when the agent resumed (the vendor source reads and clears it).
    pub resumed: Arc<AtomicBool>,
    decls: Vec<GpuDecl>,
    status: Option<SourceStatus>,
}

impl Vendor {
    pub fn new(name: &'static str, source: Box<dyn Source>, resumed: Arc<AtomicBool>) -> Vendor {
        Vendor {
            name,
            source,
            resumed,
            decls: Vec::new(),
            status: None,
        }
    }
}

/// The merged GPU source.
pub struct GpuSources {
    resumed: Arc<AtomicBool>,
    vendors: Vec<Vendor>,
    /// Per vendor, per vendor GPU position: the merged position (`None`: dropped).
    maps: Vec<Vec<Option<u8>>>,
    merged: Option<Vec<GpuDecl>>,
    sent_decls: bool,
    sent_status: Option<SourceStatus>,
}

/// The merged declaration of `lists` (in vendor order) and, per vendor, the merged position of each of its GPUs.
pub fn merge_decls(lists: &[&[GpuDecl]]) -> (Vec<GpuDecl>, Vec<Vec<Option<u8>>>) {
    let mut merged: Vec<GpuDecl> = Vec::new();
    let mut series = 0usize;
    let maps = lists
        .iter()
        .map(|list| {
            list.iter()
                .map(|d| {
                    let fits = merged.len() < MAX_GPUS
                        && series.saturating_add(d.supported.len()) <= MAX_SERIES
                        && merged.iter().all(|m| m.instance != d.instance);
                    if !fits {
                        return None;
                    }
                    series = series.saturating_add(d.supported.len());
                    merged.push(d.clone());
                    u8::try_from(merged.len().saturating_sub(1)).ok()
                })
                .collect()
        })
        .collect();
    (merged, maps)
}

/// The merged status of the vendors' statuses (`None`: not reported yet) with their names.
pub fn merge_status(statuses: &[(&str, Option<&SourceStatus>)]) -> Option<SourceStatus> {
    let known: Vec<(&str, &SourceStatus)> = statuses
        .iter()
        .filter_map(|(n, s)| s.map(|s| (*n, s)))
        .collect();
    if known.is_empty() {
        return None;
    }
    // A vendor that runs, Degraded included, makes the merged source run; each other vendor's refusal and each
    // vendor's own Degraded stay visible with the vendor's name (R26-F03; security review of item 309, N1: an Ok
    // NVIDIA source hid the AMD source's Degraded timestamp or frozen sample).
    if known
        .iter()
        .any(|(_, s)| matches!(s, SourceStatus::Ok | SourceStatus::Degraded { .. }))
    {
        // The rank of a part's reason for the merged reason: a refusal, then a Degraded vendor, then a vendor
        // switched off.
        let problems: Vec<(&str, ReasonCode, &str, u8)> = known
            .iter()
            .filter_map(|(n, s)| match s {
                SourceStatus::Unavailable { reason, detail }
                    if *reason != ReasonCode::NotPresent =>
                {
                    Some((*n, *reason, detail.as_str(), 0))
                }
                SourceStatus::Degraded { reason, detail } => {
                    Some((*n, *reason, detail.as_str(), 1))
                }
                // Item 339: a vendor switched off keeps a part of its own, so that the window shows it off rather
                // than Ok; the merged status is Degraded only to carry it.
                SourceStatus::Disabled { reason } => Some((*n, *reason, "", 2)),
                _ => None,
            })
            .collect();
        // A refusal's reason first: it is the one that says vendor code was refused (the first of the best rank).
        let Some(first) = problems.iter().min_by_key(|p| p.3) else {
            return Some(SourceStatus::Ok);
        };
        let parts: Vec<(&str, ReasonCode, &str)> =
            problems.iter().map(|(n, r, d, _)| (*n, *r, *d)).collect();
        return Some(SourceStatus::Degraded {
            reason: first.1,
            detail: merged_detail(&parts),
        });
    }
    let unavailable: Vec<(&str, ReasonCode, &str)> = known
        .iter()
        .filter_map(|(n, s)| match s {
            SourceStatus::Unavailable { reason, detail } => Some((*n, *reason, detail.as_str())),
            _ => None,
        })
        .collect();
    let Some(first) = unavailable.first() else {
        // Every vendor is disabled.
        return known.first().map(|(_, s)| (*s).clone());
    };
    let reason = unavailable
        .iter()
        .find(|(_, r, _)| *r != ReasonCode::NotPresent)
        .map_or(first.1, |(_, r, _)| *r);
    // Item 339: a vendor switched off keeps its part beside the others', in vendor order.
    let parts: Vec<(&str, ReasonCode, &str)> = known
        .iter()
        .filter_map(|(n, s)| match s {
            SourceStatus::Unavailable { reason, detail } => Some((*n, *reason, detail.as_str())),
            SourceStatus::Disabled { reason } => Some((*n, *reason, "")),
            _ => None,
        })
        .collect();
    Some(SourceStatus::Unavailable {
        reason,
        detail: merged_detail(&parts),
    })
}

/// The merged detail of the vendors' `parts` (name, reason, detail): "<name>: <reason>: <detail>" joined by "; ",
/// within the wire's `MAX_DETAIL` bytes (BC-3049). A status whose detail is longer cannot be encoded, and the link
/// drops the whole message (`link::send_or_drop`), so the collector kept the status before it. The names, reasons
/// and separators are kept whole, so that a reader can still split the parts; each vendor's detail is cut on a
/// character boundary, ended with "…", to an equal share of the room left, and a share a short detail does not use
/// goes to the longer ones.
pub fn merged_detail(parts: &[(&str, ReasonCode, &str)]) -> String {
    const SEPARATOR: &str = "; ";
    let heads = parts.iter().fold(0usize, |sum, (n, r, _)| {
        sum.saturating_add(format!("{n}: {r:?}: ").len())
    });
    let separators = SEPARATOR
        .len()
        .saturating_mul(parts.len().saturating_sub(1));
    let mut room = MAX_DETAIL.saturating_sub(heads.saturating_add(separators));
    // Shares, shortest detail first: each takes what it needs up to an equal share of what is left.
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by_key(|i| parts.get(*i).map_or(0, |p| p.2.len()));
    let mut shares = vec![0usize; parts.len()];
    for (k, i) in order.iter().enumerate() {
        let left = order.len().saturating_sub(k).max(1);
        let need = parts.get(*i).map_or(0, |p| p.2.len());
        let share = need.min(room / left);
        if let Some(s) = shares.get_mut(*i) {
            *s = share;
        }
        room = room.saturating_sub(share);
    }
    let joined = parts
        .iter()
        .zip(&shares)
        .map(|((n, r, d), share)| {
            let d = cut(d, *share);
            format!("{n}: {r:?}: {d}")
        })
        .collect::<Vec<_>>()
        .join("; ");
    cut(&joined, MAX_DETAIL)
}

/// `text` within `max` bytes: whole when it fits, else cut on a character boundary and ended with "…" (empty when
/// not even "…" fits).
fn cut(text: &str, max: usize) -> String {
    const ELLIPSIS: &str = "\u{2026}";
    if text.len() <= max {
        return text.to_owned();
    }
    let Some(mut end) = max.checked_sub(ELLIPSIS.len()) else {
        return String::new();
    };
    while !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    format!("{}{ELLIPSIS}", text.get(..end).unwrap_or_default())
}

impl GpuSources {
    pub fn new(resumed: Arc<AtomicBool>, vendors: Vec<Vendor>) -> GpuSources {
        let n = vendors.len();
        GpuSources {
            resumed,
            vendors,
            maps: vec![Vec::new(); n],
            merged: None,
            sent_decls: false,
            sent_status: None,
        }
    }
}

impl Source for GpuSources {
    fn poll(&mut self, now: Instant, out: &mut Vec<AgentMessage>) {
        if self.resumed.swap(false, Ordering::SeqCst) {
            for v in &self.vendors {
                v.resumed.store(true, Ordering::SeqCst);
            }
        }
        let mut samples: Vec<(usize, Samples)> = Vec::new();
        let mut changed = false;
        for (i, v) in self.vendors.iter_mut().enumerate() {
            let mut own = Vec::new();
            v.source.poll(now, &mut own);
            for m in own {
                match m {
                    AgentMessage::Gpus(decls) => {
                        changed |= decls != v.decls;
                        v.decls = decls;
                    }
                    AgentMessage::GpuStatus(s) => v.status = Some(s),
                    AgentMessage::Samples(s) => samples.push((i, s)),
                    other => out.push(other),
                }
            }
        }
        // Nothing merged goes out before every vendor reported (at start and after a new connection).
        if self.vendors.iter().any(|v| v.status.is_none()) {
            return;
        }
        if changed || !self.sent_decls {
            let lists: Vec<&[GpuDecl]> = self.vendors.iter().map(|v| v.decls.as_slice()).collect();
            let (merged, maps) = merge_decls(&lists);
            if self.merged.as_ref() != Some(&merged) || !self.sent_decls {
                out.push(AgentMessage::Gpus(merged.clone()));
                self.merged = Some(merged);
                self.sent_decls = true;
            }
            self.maps = maps;
        }
        for (i, mut s) in samples {
            let Some(map) = self.maps.get(i) else {
                continue;
            };
            s.values = s
                .values
                .into_iter()
                .filter_map(|mut v| {
                    v.gpu = (*map.get(usize::from(v.gpu))?)?;
                    Some(v)
                })
                .collect();
            if self.sent_decls && !s.values.is_empty() {
                out.push(AgentMessage::Samples(s));
            }
        }
        let statuses: Vec<(&str, Option<&SourceStatus>)> = self
            .vendors
            .iter()
            .map(|v| (v.name, v.status.as_ref()))
            .collect();
        if let Some(status) = merge_status(&statuses)
            && self.sent_status.as_ref() != Some(&status)
        {
            out.push(AgentMessage::GpuStatus(status.clone()));
            self.sent_status = Some(status);
        }
    }

    fn connected(&mut self) {
        self.sent_decls = false;
        self.sent_status = None;
        for v in &mut self.vendors {
            v.source.connected();
            v.status = None;
        }
    }

    fn configure(&mut self, settings: &Configure) {
        for v in &mut self.vendors {
            v.source.configure(settings);
        }
    }

    /// Item 255: the first due time of the vendor sources; `None` when none has anything due before a command.
    fn next_due(&self, now: Instant) -> Option<Instant> {
        self.vendors
            .iter()
            .filter_map(|v| v.source.next_due(now))
            .min()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use perfy_wire::agent::{AgentMetric, GpuInstance, GpuValue};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn decl(id: &str, supported: &[AgentMetric]) -> GpuDecl {
        GpuDecl {
            instance: GpuInstance::new(id).unwrap(),
            supported: supported.to_vec(),
            unsupported: Vec::new(),
        }
    }

    const AMD: &str = r"PCI\VEN_1002&DEV_7550\4&1&0&0";
    const NV: &str = r"PCI\VEN_10DE&DEV_2786\4&2&0&8";

    /// A vendor source that sends what the test queues for its next poll.
    #[derive(Clone, Default)]
    struct Scripted(Rc<RefCell<Vec<AgentMessage>>>);

    impl Source for Scripted {
        fn poll(&mut self, _now: Instant, out: &mut Vec<AgentMessage>) {
            out.append(&mut self.0.borrow_mut());
        }
    }

    impl Scripted {
        fn send(&self, m: AgentMessage) {
            self.0.borrow_mut().push(m);
        }
    }

    fn sources() -> (GpuSources, Scripted, Scripted) {
        let (amd, nv) = (Scripted::default(), Scripted::default());
        let flag = || Arc::new(AtomicBool::new(false));
        let merged = GpuSources::new(
            flag(),
            vec![
                Vendor::new("adlx", Box::new(amd.clone()), flag()),
                Vendor::new("nvml", Box::new(nv.clone()), flag()),
            ],
        );
        (merged, amd, nv)
    }

    fn poll(s: &mut GpuSources) -> Vec<AgentMessage> {
        let mut out = Vec::new();
        s.poll(Instant::now(), &mut out);
        out
    }

    fn value(gpu: u8, metric: AgentMetric) -> GpuValue {
        GpuValue {
            gpu,
            metric,
            value: 40.0,
        }
    }

    #[test]
    fn declarations_merge_amd_first_without_repeats_and_within_the_caps() {
        let a = [decl(AMD, &[AgentMetric::Temperature])];
        let n = [
            decl(NV, &[AgentMetric::NvmlTemperature]),
            decl(AMD, &[AgentMetric::NvmlUsage]),
        ];
        let (merged, maps) = merge_decls(&[&a, &n]);
        assert_eq!(merged.len(), 2);
        assert_eq!(maps, [vec![Some(0)], vec![Some(1), None]]);
        let many: Vec<GpuDecl> = (0..12)
            .map(|i| decl(&format!(r"PCI\VEN_10DE&DEV_2786\{i}"), &[]))
            .collect();
        let (merged, maps) = merge_decls(&[&a, &many]);
        assert_eq!(merged.len(), MAX_GPUS);
        assert_eq!(maps[1].iter().flatten().count(), MAX_GPUS - 1);
        assert!(AgentMessage::Gpus(merged).to_payload().is_ok());
    }

    #[test]
    fn the_status_is_ok_when_any_vendor_runs_and_names_every_reason_otherwise() {
        let gone = SourceStatus::Unavailable {
            reason: ReasonCode::NotPresent,
            detail: "amdadlx64.dll not found".to_owned(),
        };
        let refused = SourceStatus::Unavailable {
            reason: ReasonCode::SignatureInvalid,
            detail: "signer".to_owned(),
        };
        let off = SourceStatus::Disabled {
            reason: ReasonCode::DisabledByConfig,
        };
        assert_eq!(merge_status(&[("adlx", None), ("nvml", None)]), None);
        assert_eq!(
            merge_status(&[("adlx", Some(&gone)), ("nvml", Some(&SourceStatus::Ok))]),
            Some(SourceStatus::Ok),
            "a vendor that is not present is no problem"
        );
        assert_eq!(
            merge_status(&[("adlx", Some(&SourceStatus::Ok)), ("nvml", Some(&refused))]),
            Some(SourceStatus::Degraded {
                reason: ReasonCode::SignatureInvalid,
                detail: "nvml: SignatureInvalid: signer".to_owned()
            }),
            "R26-F03: a refusal stays visible while the other vendor runs"
        );
        assert_eq!(
            merge_status(&[("adlx", Some(&off)), ("nvml", Some(&off))]),
            Some(off.clone())
        );
        let Some(SourceStatus::Unavailable { reason, detail }) =
            merge_status(&[("adlx", Some(&gone)), ("nvml", Some(&refused))])
        else {
            panic!("unavailable")
        };
        assert_eq!(
            reason,
            ReasonCode::SignatureInvalid,
            "a refusal before NotPresent"
        );
        assert_eq!(
            detail,
            "adlx: NotPresent: amdadlx64.dll not found; nvml: SignatureInvalid: signer"
        );
    }

    /// Security review of item 309 (N1): on a PC with an AMD GPU and an NVIDIA one, the AMD source's Degraded status
    /// (a timestamp the driver does not keep, a frozen sample) was replaced by Ok as soon as NVML ran. It stays
    /// Degraded with its reason and the vendor's name in the detail.
    #[test]
    fn an_amd_degraded_status_stays_visible_beside_an_nvidia_ok() {
        let frozen = SourceStatus::Degraded {
            reason: ReasonCode::Hung,
            detail: "the ADLX sample of GPU 1 is frozen".to_owned(),
        };
        assert_eq!(
            merge_status(&[("adlx", Some(&frozen)), ("nvml", Some(&SourceStatus::Ok))]),
            Some(SourceStatus::Degraded {
                reason: ReasonCode::Hung,
                detail: "adlx: Hung: the ADLX sample of GPU 1 is frozen".to_owned()
            })
        );
    }

    /// Security review of item 309 (N1): a Degraded vendor runs, so a refusal of the other vendor stays visible
    /// beside it, with the refusal's reason first.
    #[test]
    fn a_refusal_beside_a_degraded_vendor_keeps_both_and_the_refusal_reason() {
        let unkept = SourceStatus::Degraded {
            reason: ReasonCode::NotSupported,
            detail: "timestamp".to_owned(),
        };
        let refused = SourceStatus::Unavailable {
            reason: ReasonCode::SignatureInvalid,
            detail: "signer".to_owned(),
        };
        assert_eq!(
            merge_status(&[("adlx", Some(&unkept)), ("nvml", Some(&refused))]),
            Some(SourceStatus::Degraded {
                reason: ReasonCode::SignatureInvalid,
                detail: "adlx: NotSupported: timestamp; nvml: SignatureInvalid: signer".to_owned()
            })
        );
    }

    /// Item 339: a vendor switched off (`Disabled`) beside a running one had no part in the merged status, which was
    /// Ok or held the other vendor's part only, so the window showed the off vendor Ok. It keeps a part of its own,
    /// "<name>: DisabledByConfig: " (no detail); its reason is the merged one only when no other vendor has a part,
    /// and the merged status is Degraded only to carry it (Ok has no detail). Beside a vendor that does not run, its
    /// part follows the other's under the other's reason. Every vendor off stays Disabled. The detail still fits the
    /// wire.
    #[test]
    fn a_vendor_switched_off_keeps_a_part_of_its_own() {
        let off = SourceStatus::Disabled {
            reason: ReasonCode::DisabledByConfig,
        };
        assert_eq!(
            merge_status(&[("adlx", Some(&SourceStatus::Ok)), ("nvml", Some(&off))]),
            Some(SourceStatus::Degraded {
                reason: ReasonCode::DisabledByConfig,
                detail: "nvml: DisabledByConfig: ".to_owned()
            })
        );
        let frozen = SourceStatus::Degraded {
            reason: ReasonCode::Hung,
            detail: "the ADLX sample of GPU 0 is frozen".to_owned(),
        };
        assert_eq!(
            merge_status(&[("adlx", Some(&frozen)), ("nvml", Some(&off))]),
            Some(SourceStatus::Degraded {
                reason: ReasonCode::Hung,
                detail: "adlx: Hung: the ADLX sample of GPU 0 is frozen; nvml: DisabledByConfig: "
                    .to_owned()
            })
        );
        let failing = SourceStatus::Degraded {
            reason: ReasonCode::Transient,
            detail: "a read failed".to_owned(),
        };
        assert_eq!(
            merge_status(&[("adlx", Some(&off)), ("nvml", Some(&failing))]),
            Some(SourceStatus::Degraded {
                reason: ReasonCode::Transient,
                detail: "adlx: DisabledByConfig: ; nvml: Transient: a read failed".to_owned()
            }),
            "the off vendor first, the other's reason"
        );
        let gone = SourceStatus::Unavailable {
            reason: ReasonCode::NotPresent,
            detail: "nvml.dll not found".to_owned(),
        };
        assert_eq!(
            merge_status(&[("adlx", Some(&off)), ("nvml", Some(&gone))]),
            Some(SourceStatus::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: "adlx: DisabledByConfig: ; nvml: NotPresent: nvml.dll not found".to_owned()
            })
        );
        assert_eq!(
            merge_status(&[("adlx", Some(&off)), ("nvml", Some(&off))]),
            Some(off.clone())
        );
        let long = SourceStatus::Degraded {
            reason: ReasonCode::Hung,
            detail: "x".repeat(400),
        };
        let Some(merged) = merge_status(&[("adlx", Some(&long)), ("nvml", Some(&off))]) else {
            panic!("a merged status")
        };
        assert!(
            AgentMessage::GpuStatus(merged.clone()).to_payload().is_ok(),
            "{merged:?}"
        );
        let SourceStatus::Degraded { detail, .. } = merged else {
            panic!("degraded")
        };
        assert!(detail.ends_with("; nvml: DisabledByConfig: "), "{detail}");
    }

    /// BC-3049 (item 309): two vendors' details of 200 bytes each made a merged detail over the wire's 256 bytes; the
    /// `GpuStatus` message could not be encoded and the link dropped it whole, so the collector kept the status
    /// before it. Each vendor's detail is now cut to its share, on a character boundary, and the names, reasons and
    /// separators stay whole; a short detail leaves its share to the long one.
    #[test]
    fn a_merged_detail_fits_the_wire_with_each_vendors_part() {
        let frozen = SourceStatus::Degraded {
            reason: ReasonCode::Hung,
            detail: format!("the ADLX sample of GPU 0 is frozen: {}", "é".repeat(90)),
        };
        let refused = SourceStatus::Unavailable {
            reason: ReasonCode::SignatureInvalid,
            detail: "x".repeat(200),
        };
        let Some(merged) = merge_status(&[("adlx", Some(&frozen)), ("nvml", Some(&refused))])
        else {
            panic!("a merged status")
        };
        let SourceStatus::Degraded { detail, .. } = &merged else {
            panic!("degraded: {merged:?}")
        };
        assert!(detail.len() <= MAX_DETAIL, "{} bytes", detail.len());
        assert!(
            AgentMessage::GpuStatus(merged.clone()).to_payload().is_ok(),
            "the message encodes"
        );
        let (adlx, nvml) = detail
            .split_once("; nvml: SignatureInvalid: ")
            .expect("both parts");
        assert!(
            adlx.starts_with("adlx: Hung: the ADLX sample of GPU 0 is frozen: é"),
            "{adlx}"
        );
        assert!(
            adlx.ends_with('\u{2026}') && nvml.ends_with('\u{2026}'),
            "{detail}"
        );
        // Equal shares of the room left by the heads and the separator: (256 - 38) / 2 bytes each.
        let adlx_detail = adlx.strip_prefix("adlx: Hung: ").expect("the head");
        assert_eq!((adlx_detail.len(), nvml.len()), (109, 109), "{detail}");
        // A short detail keeps its text whole and leaves the rest of its share to the long one.
        let short = SourceStatus::Degraded {
            reason: ReasonCode::NotSupported,
            detail: "timestamp".to_owned(),
        };
        let Some(SourceStatus::Degraded { detail, .. }) =
            merge_status(&[("adlx", Some(&short)), ("nvml", Some(&refused))])
        else {
            panic!("degraded")
        };
        assert!(detail.starts_with("adlx: NotSupported: timestamp; nvml: SignatureInvalid: xxx"));
        assert!(
            detail.len() <= MAX_DETAIL && detail.len() > MAX_DETAIL - 4,
            "{}",
            detail.len()
        );
        assert_eq!(merged_detail(&[]), "");
    }

    /// The values of each vendor move to the positions of its GPUs in the merged declaration, which is sent again
    /// when either list changes; the status is the merged one.
    #[test]
    fn values_follow_the_merged_positions() {
        let (mut merged, amd, nv) = sources();
        amd.send(AgentMessage::Gpus(vec![decl(
            AMD,
            &[AgentMetric::Temperature],
        )]));
        amd.send(AgentMessage::GpuStatus(SourceStatus::Ok));
        nv.send(AgentMessage::Gpus(Vec::new()));
        nv.send(AgentMessage::GpuStatus(SourceStatus::Unavailable {
            reason: ReasonCode::NotPresent,
            detail: "nvml.dll not found".to_owned(),
        }));
        let out = poll(&mut merged);
        assert_eq!(
            out,
            [
                AgentMessage::Gpus(vec![decl(AMD, &[AgentMetric::Temperature])]),
                AgentMessage::GpuStatus(SourceStatus::Ok)
            ]
        );
        nv.send(AgentMessage::Gpus(vec![decl(
            NV,
            &[AgentMetric::NvmlTemperature],
        )]));
        nv.send(AgentMessage::GpuStatus(SourceStatus::Ok));
        amd.send(AgentMessage::Samples(Samples {
            qpc: 10,
            values: vec![value(0, AgentMetric::Temperature)],
        }));
        nv.send(AgentMessage::Samples(Samples {
            qpc: 11,
            values: vec![
                value(0, AgentMetric::NvmlTemperature),
                value(5, AgentMetric::NvmlUsage),
            ],
        }));
        let out = poll(&mut merged);
        assert_eq!(
            out,
            [
                AgentMessage::Gpus(vec![
                    decl(AMD, &[AgentMetric::Temperature]),
                    decl(NV, &[AgentMetric::NvmlTemperature])
                ]),
                AgentMessage::Samples(Samples {
                    qpc: 10,
                    values: vec![value(0, AgentMetric::Temperature)]
                }),
                AgentMessage::Samples(Samples {
                    qpc: 11,
                    values: vec![value(1, AgentMetric::NvmlTemperature)]
                }),
            ],
            "the NVIDIA GPU is second; an unknown position is left out; the status did not change"
        );
        assert!(poll(&mut merged).is_empty(), "nothing new");
    }

    /// N4-GPUCAP-02: a vendor that declares its GPUs again (a limit first known after open) has the merged
    /// declaration sent again, before the samples of the same poll, which use it.
    #[test]
    fn a_vendor_declaration_that_changes_is_sent_again_before_its_samples() {
        let (mut merged, amd, nv) = sources();
        amd.send(AgentMessage::Gpus(vec![decl(
            AMD,
            &[AgentMetric::Temperature],
        )]));
        amd.send(AgentMessage::GpuStatus(SourceStatus::Ok));
        nv.send(AgentMessage::Gpus(Vec::new()));
        nv.send(AgentMessage::GpuStatus(SourceStatus::Ok));
        assert_eq!(poll(&mut merged).len(), 2);
        let more = vec![decl(
            AMD,
            &[AgentMetric::Temperature, AgentMetric::PowerLimit],
        )];
        let read = Samples {
            qpc: 20,
            values: vec![value(0, AgentMetric::PowerLimit)],
        };
        amd.send(AgentMessage::Gpus(more.clone()));
        amd.send(AgentMessage::Samples(read.clone()));
        assert_eq!(
            poll(&mut merged),
            [AgentMessage::Gpus(more), AgentMessage::Samples(read)]
        );
    }

    /// A new connection sends the merged declaration and status again once both vendors sent theirs again, and a
    /// resume reaches every vendor.
    #[test]
    fn a_new_connection_sends_everything_again_and_a_resume_reaches_every_vendor() {
        let (amd, nv) = (Scripted::default(), Scripted::default());
        let (resumed, amd_flag, nv_flag) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let mut merged = GpuSources::new(
            Arc::clone(&resumed),
            vec![
                Vendor::new("adlx", Box::new(amd.clone()), Arc::clone(&amd_flag)),
                Vendor::new("nvml", Box::new(nv.clone()), Arc::clone(&nv_flag)),
            ],
        );
        amd.send(AgentMessage::Gpus(vec![decl(AMD, &[])]));
        amd.send(AgentMessage::GpuStatus(SourceStatus::Ok));
        nv.send(AgentMessage::Gpus(Vec::new()));
        nv.send(AgentMessage::GpuStatus(SourceStatus::Ok));
        assert_eq!(poll(&mut merged).len(), 2);
        merged.connected();
        amd.send(AgentMessage::Gpus(vec![decl(AMD, &[])]));
        amd.send(AgentMessage::GpuStatus(SourceStatus::Ok));
        assert!(poll(&mut merged).is_empty(), "waits for the NVIDIA source");
        nv.send(AgentMessage::Gpus(Vec::new()));
        nv.send(AgentMessage::GpuStatus(SourceStatus::Ok));
        assert_eq!(
            poll(&mut merged),
            [
                AgentMessage::Gpus(vec![decl(AMD, &[])]),
                AgentMessage::GpuStatus(SourceStatus::Ok)
            ]
        );
        resumed.store(true, Ordering::SeqCst);
        poll(&mut merged);
        assert!(amd_flag.load(Ordering::SeqCst) && nv_flag.load(Ordering::SeqCst));
        assert!(!resumed.load(Ordering::SeqCst));
    }
}
