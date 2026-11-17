//! The `kraken` provider (M9.9, sensors.md §11): the NZXT Kraken cooler's values the console session's agent reads
//! from the cooler's HID reports (coolant temperature, pump and fan speed and duty), on `chip/kraken`, every second.
//!
//! The values are untrusted agent data (ipc.md §7.3): the hub keeps only finite values (one outside its physical
//! range is stored flagged IMPLAUSIBLE by the assembler, DEC-125), at
//! most two messages a second, with read times that never go back. A value older than [`MAX_AGE`] is STALE; a
//! metric the latest message did not carry is SOURCE_ERROR. Without an agent in the console session the provider
//! reports `Absent{NoAgentInSession}`; while the agent's cooler source is not Ok (no listed Kraken, the interface
//! cannot be opened, a cooler that sends no status report) it reports the agent's reason and detail.

use crate::agent_hub::AgentHub;
use perfy_collect::provider::{Cadence, FrameWriter, Provider, ProviderError, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc};
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_model::time::{QpcInstant, qpc_micros_between};
use perfy_wire::agent::{COOLER_SOURCE, CoolerMetric};
use std::sync::Arc;
use std::time::Duration;

/// A cooler message older than this is not used (the agent sends one per second).
pub const MAX_AGE: Duration = Duration::from_secs(5);
/// The cooler's entity.
pub const CHIP: &str = "kraken";

/// The `kraken` provider.
pub struct CoolerProvider {
    hub: Arc<AgentHub>,
}

impl CoolerProvider {
    pub fn new(hub: Arc<AgentHub>) -> CoolerProvider {
        CoolerProvider { hub }
    }
}

fn entity() -> Option<EntityKey> {
    EntityKey::chip(CHIP).ok()
}

impl Provider for CoolerProvider {
    fn source(&self) -> &str {
        COOLER_SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        let Some(entity) = entity() else {
            return Vec::new();
        };
        CoolerMetric::ALL
            .iter()
            .filter_map(|m| {
                perfy_model::metrics::desc(m.metric(), entity.clone(), COOLER_SOURCE).ok()
            })
            .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        if self.hub.no_agent_in_session() {
            return Err(ProviderError::Absent {
                reason: ReasonCode::NoAgentInSession,
                detail: "no agent in the console session".to_owned(),
            });
        }
        // L-1 (security review of #120): the agent's reason as received, never one only the collector derives.
        if let Some(
            SourceStatus::Unavailable { reason, detail }
            | SourceStatus::Degraded { reason, detail },
        ) = self.hub.cooler_status()
        {
            return Err(ProviderError::Absent {
                reason: reason.received(),
                detail: perfy_model::sanitize::text(&detail, perfy_model::sanitize::MAX_DETAIL),
            });
        }
        if let Some(SourceStatus::Disabled { reason }) = self.hub.cooler_status() {
            return Err(ProviderError::Absent {
                reason: reason.received(),
                detail: "the agent's cooler source is disabled".to_owned(),
            });
        }
        let latest = self.hub.cooler().filter(|(qpc, _)| {
            let age = qpc_micros_between(QpcInstant(*qpc), ctx.qpc, ctx.qpc_frequency);
            age <= i64::try_from(MAX_AGE.as_micros()).unwrap_or(i64::MAX)
        });
        for (i, metric) in CoolerMetric::ALL.iter().enumerate() {
            match &latest {
                None => out.invalid(i, SampleFlags::STALE),
                Some((_, values)) => match values.iter().find(|v| v.metric == *metric) {
                    Some(v) => out.put(i, v.value),
                    None => out.invalid(i, SampleFlags::SOURCE_ERROR),
                },
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::agent_hub::{DEFAULT_CONFIGURE, Identity};
    use perfy_model::time::Timestamp;
    use perfy_wire::agent::{AgentMessage, CoolerSample, CoolerValue};

    const FREQ: u64 = 10_000_000;

    fn hub(now_qpc: u64) -> Arc<AgentHub> {
        Arc::new(AgentHub::with(
            DEFAULT_CONFIGURE,
            Box::new(|| Some(1)),
            Box::new(|| Some(Ok(Vec::new()))),
            Box::new(move || (now_qpc, FREQ)),
        ))
    }

    fn ctx(qpc: u64) -> TickCtx {
        TickCtx {
            tick: Timestamp::from_secs(1),
            qpc: QpcInstant(qpc),
            qpc_frequency: FREQ,
        }
    }

    fn identity() -> Identity {
        Identity {
            session: 1,
            sid: "S-1-5-21-1-2-3-1001".to_owned(),
            pid: 4242,
        }
    }

    fn cooler(qpc: u64, values: &[(CoolerMetric, f64)]) -> AgentMessage {
        AgentMessage::Cooler(CoolerSample {
            qpc,
            values: values
                .iter()
                .map(|&(metric, value)| CoolerValue { metric, value })
                .collect(),
        })
    }

    #[test]
    fn the_series_are_the_five_catalogued_cooler_metrics() {
        let d = CoolerProvider::new(hub(0)).describe();
        assert_eq!(d.len(), CoolerMetric::ALL.len());
        for s in &d {
            perfy_model::metrics::check(s).unwrap();
            assert_eq!(s.key.entity.to_string(), "chip/kraken");
        }
    }

    /// Finite values are written, also one outside its range (350 %, flagged later by the assembler); a message
    /// older than five seconds is STALE; without an agent, or with the agent's cooler unavailable, the source is
    /// absent with the reason.
    #[test]
    fn values_are_checked_aged_and_follow_the_agent_status() {
        let now = 100 * FREQ;
        let h = hub(now);
        let mut p = CoolerProvider::new(Arc::clone(&h));
        let mut out = FrameWriter::new();
        assert!(matches!(
            p.sample(&ctx(now), &mut out),
            Err(ProviderError::Absent {
                reason: ReasonCode::NoAgentInSession,
                ..
            })
        ));
        let id = h.register(identity()).unwrap();
        h.apply(
            id,
            cooler(
                now - FREQ,
                &[
                    (CoolerMetric::CoolantTemperature, 38.6),
                    (CoolerMetric::PumpSpeed, 1560.0),
                    (CoolerMetric::PumpDuty, 3.5),
                ],
            ),
        )
        .unwrap();
        p.sample(&ctx(now), &mut out).unwrap();
        assert_eq!(out.entries()[0], (0, Some(38.6), SampleFlags::NONE));
        assert_eq!(out.entries()[1], (1, Some(1560.0), SampleFlags::NONE));
        assert_eq!(
            out.entries()[2],
            (2, Some(3.5), SampleFlags::NONE),
            "350 % is passed on to the assembler's plausibility check"
        );
        assert_eq!(h.counters_of(id).unwrap().rejected, 0);
        out.clear();
        p.sample(&ctx(now + 10 * FREQ), &mut out).unwrap();
        assert!(out.entries().iter().all(|e| e.2 == SampleFlags::STALE));
        assert!(
            h.apply(id, cooler(now - 2 * FREQ, &[])).is_err(),
            "time goes back"
        );
        h.apply(
            id,
            AgentMessage::CoolerStatus(SourceStatus::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: "no supported NZXT Kraken".to_owned(),
            }),
        )
        .unwrap();
        assert!(matches!(
            p.sample(&ctx(now), &mut out),
            Err(ProviderError::Absent {
                reason: ReasonCode::NotPresent,
                ..
            })
        ));
    }

    /// L-1 (security review of #120): an agent cannot make the window say a safety stop is not recorded: its
    /// `StopNotRecorded`, in any status, reaches the source as `Transient`.
    #[test]
    fn an_agents_stop_not_recorded_is_transient() {
        let now = 100 * FREQ;
        let h = hub(now);
        let mut p = CoolerProvider::new(Arc::clone(&h));
        let id = h.register(identity()).unwrap();
        for status in [
            SourceStatus::Unavailable {
                reason: ReasonCode::StopNotRecorded,
                detail: "PawnioDisabled not written".to_owned(),
            },
            SourceStatus::Degraded {
                reason: ReasonCode::StopNotRecorded,
                detail: String::new(),
            },
            SourceStatus::Disabled {
                reason: ReasonCode::StopNotRecorded,
            },
        ] {
            h.apply(id, AgentMessage::CoolerStatus(status.clone()))
                .unwrap();
            let r = p.sample(&ctx(now), &mut FrameWriter::new());
            assert!(
                matches!(
                    r,
                    Err(ProviderError::Absent {
                        reason: ReasonCode::Transient,
                        ..
                    })
                ),
                "{status:?}: {r:?}"
            );
        }
    }

    /// A listed cooler that sends no status report: the agent's Degraded state reaches the source with its reason
    /// and the detail that names the model, and no value is written.
    #[test]
    fn a_cooler_without_reports_keeps_the_agents_reason_and_model() {
        let now = 100 * FREQ;
        let h = hub(now);
        let mut p = CoolerProvider::new(Arc::clone(&h));
        let id = h.register(identity()).unwrap();
        let detail = "NZXT Kraken 2024 Elite RGB: no status report from the cooler yet; Perfy does not ask the \
                      cooler for one";
        h.apply(
            id,
            AgentMessage::CoolerStatus(SourceStatus::Degraded {
                reason: ReasonCode::NotSupported,
                detail: detail.to_owned(),
            }),
        )
        .unwrap();
        let mut out = FrameWriter::new();
        let r = p.sample(&ctx(now), &mut out);
        assert_eq!(
            (r, out.entries().len()),
            (
                Err(ProviderError::Absent {
                    reason: ReasonCode::NotSupported,
                    detail: detail.to_owned(),
                }),
                0
            )
        );
    }

    /// At most two messages a second are kept.
    #[test]
    fn a_flood_of_cooler_messages_is_rate_limited() {
        let now = 100 * FREQ;
        let h = hub(now);
        let id = h.register(identity()).unwrap();
        for i in 0..10 {
            h.apply(
                id,
                cooler(now - FREQ + i * 1000, &[(CoolerMetric::FanSpeed, 600.0)]),
            )
            .unwrap();
        }
        assert_eq!(h.counters_of(id).unwrap().rate_dropped, 9);
    }
}
