//! Registration: the series every provider describes are registered with the store, and each
//! (provider, local index) is mapped to the store's [`SeriesId`].
//!
//! perfy-collect does not depend on perfy-store: the host implements [`SeriesRegistrar`] (with
//! `perfy_store::writer::Writer::register_group` and `register_series`, before the writer thread is spawned).
//! A provider whose cadence is not in the group table ([`crate::groups`]), whose `describe()` panics or whose
//! series the store refuses is kept with an `Unavailable` status and never scheduled, as is a provider that knows
//! before its first sample that it cannot run ([`crate::provider::Provider::known_status`], item 647). A series id
//! already claimed by an earlier provider (two providers describing the same series key) is not mapped for the
//! later one, so that a frame never holds a series twice.

use crate::groups::{GroupSpec, group_for_period};
use crate::provider::{Cadence, Provider};
use perfy_model::frame::GroupId;
use perfy_model::identity::{SeriesDesc, SeriesId};
use perfy_model::status::{ReasonCode, SourceStatus};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// An error reported by the host's store or frame sink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkError(pub String);

impl fmt::Display for SinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SinkError {}

/// Registers groups and series with the store (implemented by the host).
pub trait SeriesRegistrar {
    /// Registers a sample group, or checks that the stored one has the same name and period.
    fn register_group(&mut self, group: &GroupSpec) -> Result<(), SinkError>;
    /// Registers a series in `group` and returns its id (the same id for the same series key).
    fn register_series(&mut self, desc: &SeriesDesc, group: GroupId)
    -> Result<SeriesId, SinkError>;
}

/// The store refused a sample group: nothing can be recorded for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterError {
    pub group: GroupId,
    pub detail: String,
}

impl fmt::Display for RegisterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "cannot register sample group {}: {}",
            self.group.0, self.detail
        )
    }
}

impl std::error::Error for RegisterError {}

/// A provider after registration.
pub struct RegisteredProvider {
    pub(crate) provider: Box<dyn Provider>,
    pub source: String,
    pub cadence: Cadence,
    /// `None` when the cadence is not in the group table.
    pub group: Option<GroupSpec>,
    /// Store series id of each local index; `None` for a series that could not be mapped.
    pub series: Vec<Option<SeriesId>>,
    /// What `describe()` returned (empty if it panicked); the runtime compares later descriptions with it.
    pub descs: Vec<SeriesDesc>,
    /// `Ok`, or `Unavailable` when the provider cannot be scheduled.
    pub status: SourceStatus,
}

impl RegisteredProvider {
    pub fn provider(&self) -> &dyn Provider {
        self.provider.as_ref()
    }

    /// Whether the runtime schedules this provider.
    pub fn schedulable(&self) -> bool {
        self.group.is_some() && self.status.is_ok()
    }
}

impl fmt::Debug for RegisteredProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisteredProvider")
            .field("source", &self.source)
            .field("cadence", &self.cadence)
            .field("group", &self.group)
            .field("series", &self.series)
            .field("descs", &self.descs.len())
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// Every provider with its series mapping, ready for the runtime.
#[derive(Debug)]
pub struct Registration {
    pub(crate) providers: Vec<RegisteredProvider>,
    /// Human-readable remarks (duplicate series, refused series) for the host's log.
    pub notes: Vec<String>,
}

impl Registration {
    /// Providers in registration order; their position is the provider index used in statuses.
    pub fn providers(&self) -> &[RegisteredProvider] {
        &self.providers
    }

    /// The store series id of `local` index of provider `provider`.
    pub fn series_id(&self, provider: usize, local: usize) -> Option<SeriesId> {
        self.providers
            .get(provider)?
            .series
            .get(local)
            .copied()
            .flatten()
    }

    /// The sample groups in use, by id.
    pub fn groups(&self) -> Vec<GroupSpec> {
        let map: BTreeMap<GroupId, GroupSpec> = self
            .providers
            .iter()
            .filter(|p| p.schedulable())
            .filter_map(|p| p.group.map(|g| (g.id, g)))
            .collect();
        map.into_values().collect()
    }
}

fn unavailable(reason: ReasonCode, detail: String) -> SourceStatus {
    SourceStatus::Unavailable { reason, detail }
}

/// Describes every provider and registers its group and series.
pub fn register(
    providers: Vec<Box<dyn Provider>>,
    registrar: &mut dyn SeriesRegistrar,
) -> Result<Registration, RegisterError> {
    let mut out = Vec::with_capacity(providers.len());
    let mut notes = Vec::new();
    let mut registered_groups = BTreeSet::new();
    let mut claimed: BTreeMap<SeriesId, String> = BTreeMap::new();
    for provider in providers {
        let source = catch_unwind(AssertUnwindSafe(|| provider.source().to_owned()))
            .unwrap_or_else(|_| String::from("?"));
        let described = catch_unwind(AssertUnwindSafe(|| {
            (
                provider.cadence(),
                provider.describe(),
                provider.known_status(),
            )
        }));
        let (cadence, descs, known) = match described {
            Ok(d) => d,
            Err(_) => {
                out.push(RegisteredProvider {
                    provider,
                    source,
                    cadence: Cadence::FAST_1S,
                    group: None,
                    series: Vec::new(),
                    descs: Vec::new(),
                    status: unavailable(ReasonCode::Panicked, "panicked in describe()".into()),
                });
                continue;
            }
        };
        let Some(group) = group_for_period(cadence.period_us) else {
            let detail = format!("cadence {} us is not in the group table", cadence.period_us);
            out.push(RegisteredProvider {
                provider,
                source,
                cadence,
                group: None,
                series: vec![None; descs.len()],
                descs,
                status: unavailable(ReasonCode::NotSupported, detail),
            });
            continue;
        };
        if registered_groups.insert(group.id) {
            registrar
                .register_group(&group)
                .map_err(|e| RegisterError {
                    group: group.id,
                    detail: e.0,
                })?;
        }
        let mut series = Vec::with_capacity(descs.len());
        // Item 647: a provider that knows it cannot run starts with that status, not Ok, and is not scheduled.
        let mut status = match known {
            Some((reason, detail)) => unavailable(reason, detail),
            None => SourceStatus::Ok,
        };
        for (local, desc) in descs.iter().enumerate() {
            match registrar.register_series(desc, group.id) {
                Ok(id) => {
                    if let Some(owner) = claimed.get(&id) {
                        notes.push(format!(
                            "{source}: series {local} (id {}) is already written by {owner}; ignored",
                            id.0
                        ));
                        series.push(None);
                    } else {
                        claimed.insert(id, source.clone());
                        series.push(Some(id));
                    }
                }
                Err(e) => {
                    notes.push(format!(
                        "{source}: series {local} refused by the store: {e}"
                    ));
                    status = unavailable(
                        ReasonCode::NotSupported,
                        format!("series {local} refused by the store: {e}"),
                    );
                    series.push(None);
                }
            }
        }
        out.push(RegisteredProvider {
            provider,
            source,
            cadence,
            group: Some(group),
            series,
            descs,
            status,
        });
    }
    Ok(Registration {
        providers: out,
        notes,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::provider::{FrameWriter, Lane, ProviderError, TickCtx};
    use perfy_model::identity::{EntityKey, MetricName, SeriesKey, SeriesKind, SourceName};
    use perfy_model::units::{Resolution, Unit};

    pub(crate) fn desc(metric: &str, source: &str) -> SeriesDesc {
        SeriesDesc {
            key: SeriesKey {
                metric: MetricName::new(metric).expect("metric"),
                entity: EntityKey::system(),
                source: SourceName::new(source).expect("source"),
            },
            unit: Unit::Ratio,
            kind: SeriesKind::Gauge,
            resolution: Resolution::new(0.001).expect("resolution"),
            counter_bits: None,
        }
    }

    /// An in-memory catalogue: ids by series key, in registration order from 1.
    #[derive(Default)]
    pub(crate) struct MemRegistrar {
        pub groups: Vec<GroupSpec>,
        pub series: Vec<(SeriesKey, GroupId)>,
        pub refuse_metric: Option<String>,
        pub refuse_groups: bool,
    }

    impl SeriesRegistrar for MemRegistrar {
        fn register_group(&mut self, group: &GroupSpec) -> Result<(), SinkError> {
            if self.refuse_groups {
                return Err(SinkError("read-only".into()));
            }
            self.groups.push(*group);
            Ok(())
        }

        fn register_series(
            &mut self,
            desc: &SeriesDesc,
            group: GroupId,
        ) -> Result<SeriesId, SinkError> {
            if self.refuse_metric.as_deref() == Some(desc.key.metric.as_str()) {
                return Err(SinkError("unit conflict".into()));
            }
            if let Some(i) = self.series.iter().position(|(k, _)| *k == desc.key) {
                return Ok(SeriesId(i as u32 + 1));
            }
            self.series.push((desc.key.clone(), group));
            Ok(SeriesId(self.series.len() as u32))
        }
    }

    struct Described {
        source: &'static str,
        cadence: Cadence,
        metrics: Vec<&'static str>,
        panic: bool,
    }

    impl Provider for Described {
        fn source(&self) -> &str {
            self.source
        }
        fn describe(&self) -> Vec<SeriesDesc> {
            assert!(!self.panic, "describe failed");
            self.metrics.iter().map(|m| desc(m, self.source)).collect()
        }
        fn cadence(&self) -> Cadence {
            self.cadence
        }
        fn sample(&mut self, _: &TickCtx, _: &mut FrameWriter) -> Result<(), ProviderError> {
            Ok(())
        }
    }

    fn provider(
        source: &'static str,
        period_s: i64,
        metrics: &[&'static str],
    ) -> Box<dyn Provider> {
        Box::new(Described {
            source,
            cadence: Cadence {
                period_us: period_s * 1_000_000,
                lane: if period_s == 1 {
                    Lane::Fast
                } else {
                    Lane::Slow
                },
            },
            metrics: metrics.to_vec(),
            panic: false,
        })
    }

    #[test]
    fn series_map_to_store_ids_and_groups_follow_the_period() {
        let mut reg = MemRegistrar::default();
        let r = register(
            vec![
                provider("a", 1, &["cpu.busy", "cpu.idle"]),
                provider("b", 30, &["disk.temp"]),
                provider("c", 1, &["mem.used"]),
            ],
            &mut reg,
        )
        .expect("register");
        assert_eq!(r.series_id(0, 1), Some(SeriesId(2)));
        assert_eq!(r.series_id(1, 0), Some(SeriesId(3)));
        assert_eq!(r.series_id(2, 0), Some(SeriesId(4)));
        assert_eq!(r.series_id(2, 1), None);
        let ids: Vec<u16> = r.groups().iter().map(|g| g.id.0).collect();
        assert_eq!(ids, [1, 2]);
        assert_eq!(reg.groups.len(), 2, "each group is registered once");
        assert_eq!(reg.series[2].1, GroupId(2));
    }

    #[test]
    fn a_series_key_claimed_twice_is_mapped_only_for_the_first_provider() {
        let mut reg = MemRegistrar::default();
        let r = register(
            vec![
                provider("a", 1, &["cpu.busy"]),
                provider("a", 1, &["cpu.busy"]),
            ],
            &mut reg,
        )
        .expect("register");
        assert_eq!(r.series_id(0, 0), Some(SeriesId(1)));
        assert_eq!(r.series_id(1, 0), None);
        assert!(r.providers()[1].status.is_ok());
        assert_eq!(r.notes.len(), 1);
    }

    #[test]
    fn unsupported_cadences_refused_series_and_panics_make_the_provider_unavailable() {
        let mut reg = MemRegistrar {
            refuse_metric: Some("disk.temp".into()),
            ..MemRegistrar::default()
        };
        let odd = Described {
            source: "odd",
            cadence: Cadence {
                period_us: 1_500_000,
                lane: Lane::Slow,
            },
            metrics: vec!["x.y"],
            panic: false,
        };
        let panicky = Described {
            source: "p",
            cadence: Cadence::FAST_1S,
            metrics: vec![],
            panic: true,
        };
        let r = register(
            vec![
                Box::new(odd),
                provider("b", 30, &["disk.temp"]),
                Box::new(panicky),
            ],
            &mut reg,
        )
        .expect("register");
        let reasons: Vec<_> = r.providers().iter().map(|p| p.status.reason()).collect();
        assert_eq!(
            reasons,
            [
                Some(ReasonCode::NotSupported),
                Some(ReasonCode::NotSupported),
                Some(ReasonCode::Panicked)
            ]
        );
        assert!(r.providers().iter().all(|p| !p.schedulable()));
        assert!(r.groups().is_empty());
    }

    /// Item 647 (BC-3901): an unstarted provider (its factory failed, or the hardware sensors service could not be
    /// queried) is registered with the status it knows, so the statuses the runtime starts with, which the host
    /// publishes before any sample, give its reason; they gave Ok until its first sample. A provider that runs
    /// still starts Ok and scheduled.
    #[test]
    fn an_unstarted_provider_starts_with_its_known_status_and_is_not_scheduled() {
        use crate::assembler::{Assembler, Budgets};
        use crate::provider::Unstarted;
        let error = ProviderError::Unavailable {
            reason: ReasonCode::BrokerNotRunning,
            detail: "could not be queried: error 5".into(),
        };
        let r = register(
            vec![
                provider("a", 1, &["cpu.busy"]),
                Box::new(Unstarted::new("rmsdk", &error)),
            ],
            &mut MemRegistrar::default(),
        )
        .expect("register");
        let first: Vec<(String, SourceStatus, bool)> = Assembler::new(&r, 0, 0, Budgets::default())
            .statuses()
            .into_iter()
            .zip(r.providers())
            .map(|(s, p)| (s.source, s.status, p.schedulable()))
            .collect();
        assert_eq!(
            first,
            [
                ("a".to_owned(), SourceStatus::Ok, true),
                (
                    "rmsdk".to_owned(),
                    unavailable(
                        ReasonCode::BrokerNotRunning,
                        "could not be queried: error 5".into()
                    ),
                    false
                ),
            ]
        );
    }

    #[test]
    fn a_refused_group_fails_registration() {
        let mut reg = MemRegistrar {
            refuse_groups: true,
            ..MemRegistrar::default()
        };
        let err = register(vec![provider("a", 1, &["cpu.busy"])], &mut reg).expect_err("refused");
        assert_eq!(err.group, GroupId(1));
    }
}
