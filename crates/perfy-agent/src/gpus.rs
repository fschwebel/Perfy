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
//!   with the most telling reason (a refusal before `NotPresent`) and every vendor's detail.
//! - Nothing merged is sent before every vendor reported its status, at start and after a new connection.
//! - A resume (`resumed`) is passed to each vendor source.

use crate::link::Source;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_wire::agent::{AgentMessage, Configure, GpuDecl, MAX_GPUS, MAX_SERIES, Samples};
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
        let problems: Vec<(&str, ReasonCode, &str, bool)> = known
            .iter()
            .filter_map(|(n, s)| match s {
                SourceStatus::Unavailable { reason, detail }
                    if *reason != ReasonCode::NotPresent =>
                {
                    Some((*n, *reason, detail.as_str(), true))
                }
                SourceStatus::Degraded { reason, detail } => {
                    Some((*n, *reason, detail.as_str(), false))
                }
                _ => None,
            })
            .collect();
        // A refusal's reason first: it is the one that says vendor code was refused.
        let Some(first) = problems.iter().find(|p| p.3).or_else(|| problems.first()) else {
            return Some(SourceStatus::Ok);
        };
        let detail = problems
            .iter()
            .map(|(n, r, d, _)| format!("{n}: {r:?}: {d}"))
            .collect::<Vec<_>>()
            .join("; ");
        return Some(SourceStatus::Degraded {
            reason: first.1,
            detail,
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
    let detail = unavailable
        .iter()
        .map(|(n, r, d)| format!("{n}: {r:?}: {d}"))
        .collect::<Vec<_>>()
        .join("; ");
    Some(SourceStatus::Unavailable { reason, detail })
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
