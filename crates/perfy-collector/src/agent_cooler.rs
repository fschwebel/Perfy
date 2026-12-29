//! The `kraken` provider (M9.9, sensors.md §11): the NZXT Kraken cooler's values the console session's agent reads
//! from the cooler's HID reports (coolant temperature, pump and fan speed and duty), on `chip/kraken`, every second.
//!
//! The values are untrusted agent data (ipc.md §7.3): the hub keeps only finite values (one outside its physical range
//! is stored flagged IMPLAUSIBLE by the assembler, DEC-125), at most two messages a second, with read times that never
//! go back. Each message is written once, at the first tick that finds it, and the next ticks write nothing while it is
//! within [`CARRY`] (one second and 0.8 s); after it the series are STALE (item 309, ING-12, DEC-223). A metric the
//! message did not carry is SOURCE_ERROR, once. Without an agent in the console session the provider reports
//! `Absent{NoAgentInSession}`; while the agent's cooler source is not Ok (no listed Kraken, the interface cannot be
//! opened, a cooler that sends no status report) it reports the agent's reason and detail.

use crate::agent_hub::AgentHub;
use perfy_collect::provider::{Cadence, FrameWriter, Provider, ProviderError, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc};
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_model::time::{QpcInstant, qpc_micros_between};
use perfy_wire::agent::{COOLER_SOURCE, CoolerMetric};
use std::sync::Arc;
use std::time::Duration;

/// How long the latest cooler message is carried (item 309, ING-12, DEC-223): the agent's period (one message a
/// second) plus 0.8 s. Each message is written once, at the first tick that finds it; within the carry a later
/// tick writes nothing for the series (no sample at that tick); past it the series are STALE. It was 5 s, and the
/// message was written again at every tick meanwhile. Margin: a message carries the cooler's latest report, read up
/// to about 0.4 s before the send (one report interval of 0.3 s and one drain of 0.1 s), and the next send comes at
/// most 1.1 s later (one send period and one drain), so a tick finds a message at most about 1.5 s old while the
/// cooler reports: 0.3 s to spare (1.5 s, the first carry, left none; security review of item 309, L5).
pub const CARRY: Duration = Duration::from_millis(1800);
/// The cooler's entity.
pub const CHIP: &str = "kraken";

/// The `kraken` provider.
pub struct CoolerProvider {
    hub: Arc<AgentHub>,
    /// The QPC time of the message whose values were written last (item 309, ING-12).
    written: Option<u64>,
}

impl CoolerProvider {
    pub fn new(hub: Arc<AgentHub>) -> CoolerProvider {
        CoolerProvider { hub, written: None }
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
            age <= i64::try_from(CARRY.as_micros()).unwrap_or(i64::MAX)
        });
        let Some((qpc, values)) = latest else {
            for i in 0..CoolerMetric::ALL.len() {
                out.invalid(i, SampleFlags::STALE);
            }
            return Ok(());
        };
        // Item 309 (ING-12): a message is written once; within its carry the next ticks write nothing.
        if self.written == Some(qpc) {
            return Ok(());
        }
        for (i, metric) in CoolerMetric::ALL.iter().enumerate() {
            match values.iter().find(|v| v.metric == *metric) {
                Some(v) => out.put(i, v.value),
                None => out.invalid(i, SampleFlags::SOURCE_ERROR),
            }
        }
        self.written = Some(qpc);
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

    /// Item 648 (BC-3896): a connected agent cannot make the window say that no agent runs in the session, or promise
    /// that Perfy tries a part again within the hour: its `NoAgentInSession` and `PartRestarting` reach the source
    /// as `Transient`.
    #[test]
    fn an_agents_reason_that_only_the_collector_derives_is_transient() {
        let now = 100 * FREQ;
        let h = hub(now);
        let mut p = CoolerProvider::new(Arc::clone(&h));
        let id = h.register(identity()).unwrap();
        for reason in [ReasonCode::NoAgentInSession, ReasonCode::PartRestarting] {
            let status = SourceStatus::Unavailable {
                reason,
                detail: "sent by the agent".to_owned(),
            };
            h.apply(id, AgentMessage::CoolerStatus(status)).unwrap();
            let r = p.sample(&ctx(now), &mut FrameWriter::new());
            assert!(
                matches!(
                    r,
                    Err(ProviderError::Absent {
                        reason: ReasonCode::Transient,
                        ..
                    })
                ),
                "{reason:?}: {r:?}"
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

    /// Item 309 (ING-12, DEC-223): a message is written once, at the first tick that finds it; the next ticks write
    /// nothing while it is within one second and 0.8 s of its read (before, it was written again at every tick for
    /// 5 s), then the series are STALE; the next message is written. A metric the message does not carry is
    /// SOURCE_ERROR once, and a value outside its range is written once as received. The agent's session values
    /// keep coming meanwhile.
    #[test]
    fn a_cooler_message_is_written_once_and_carried_one_period_and_the_slack() {
        let now = 100 * FREQ;
        let h = hub(now);
        let mut p = CoolerProvider::new(Arc::clone(&h));
        let mut session = crate::agent_source::SessionProvider::new(Arc::clone(&h));
        let id = h.register(identity()).unwrap();
        let tick = |p: &mut CoolerProvider, at: u64| {
            let mut out = FrameWriter::new();
            p.sample(&ctx(at), &mut out).unwrap();
            out.entries().to_vec()
        };
        h.apply(
            id,
            cooler(
                now - FREQ / 10,
                &[
                    (CoolerMetric::CoolantTemperature, 38.6),
                    (CoolerMetric::PumpDuty, 3.5),
                ],
            ),
        )
        .unwrap();
        let first = tick(&mut p, now);
        assert_eq!(
            first,
            [
                (0, Some(38.6), SampleFlags::NONE),
                (1, None, SampleFlags::SOURCE_ERROR),
                (2, Some(3.5), SampleFlags::NONE),
                (3, None, SampleFlags::SOURCE_ERROR),
                (4, None, SampleFlags::SOURCE_ERROR)
            ]
        );
        assert_eq!(tick(&mut p, now + FREQ / 2), [], "the same message again");
        assert_eq!(tick(&mut p, now + FREQ), [], "1.1 s old: carried");
        assert_eq!(tick(&mut p, now + 17 * FREQ / 10), [], "1.8 s old: carried");
        let stale = tick(&mut p, now + 18 * FREQ / 10);
        assert!(
            stale.len() == 5 && stale.iter().all(|e| e.2 == SampleFlags::STALE),
            "1.9 s old: {stale:?}"
        );
        h.apply(
            id,
            // The hub's clock stays at `now`: a read time at most 1 s ahead of it (MAX_QPC_AHEAD).
            cooler(
                now + 9 * FREQ / 10,
                &[(CoolerMetric::CoolantTemperature, 38.8)],
            ),
        )
        .unwrap();
        assert_eq!(
            tick(&mut p, now + 2 * FREQ)[0],
            (0, Some(38.8), SampleFlags::NONE)
        );
        h.apply(id, AgentMessage::GameMode(perfy_wire::agent::GameMode::On))
            .unwrap();
        let mut out = FrameWriter::new();
        session.sample(&ctx(now + 2 * FREQ), &mut out).unwrap();
        assert!(
            out.entries().contains(&(1, Some(1.0), SampleFlags::NONE)),
            "the session provider of the same agent: {:?}",
            out.entries()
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
