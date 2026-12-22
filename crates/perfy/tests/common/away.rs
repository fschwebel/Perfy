//! A source the test takes away and brings back (item 527, BC-3431): while [`Away::gone`] is set, connecting and the
//! live pushes fail as when the service is not running, so that the session drops the connection, or does not make
//! one, and keeps the commands sent meanwhile in its queue until "Reconnect now" connects it again. It counts the
//! Advice and Compare requests it answers.

use perfy::ui::source::{DataSource, ErrorKind, SourceError, TopProcesses};
use perfy_model::time::Timestamp;
use perfy_wire::ui::{
    CatalogReply, DiagnosticsReply, HelloAck, InventorySnapshot, Push, SeriesData, SeriesQuery,
    SeriesSelection, StatusReply,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// `inner`, with a switch that takes the service away.
pub struct Away<S> {
    inner: S,
    /// Set: the service is not running.
    pub gone: Arc<AtomicBool>,
    /// The Advice requests answered.
    pub advice: Arc<AtomicUsize>,
    /// The Compare requests answered.
    pub compare: Arc<AtomicUsize>,
}

impl<S: DataSource> Away<S> {
    /// `inner`, the service away from the start: the window has not connected yet.
    pub fn gone_from_the_start(inner: S) -> Away<S> {
        Away {
            inner,
            gone: Arc::new(AtomicBool::new(true)),
            advice: Arc::default(),
            compare: Arc::default(),
        }
    }

    fn not_gone(&self) -> Result<(), SourceError> {
        if self.gone.load(Ordering::SeqCst) {
            Err(SourceError::new(
                ErrorKind::NotRunning,
                "the pipe does not exist",
            ))
        } else {
            Ok(())
        }
    }
}

impl<S: DataSource> DataSource for Away<S> {
    fn describe(&self) -> String {
        self.inner.describe()
    }
    fn connect(&mut self) -> Result<HelloAck, SourceError> {
        self.not_gone()?;
        self.inner.connect()
    }
    fn disconnect(&mut self) {
        self.inner.disconnect();
    }
    fn status(&mut self) -> Result<StatusReply, SourceError> {
        self.inner.status()
    }
    fn diagnostics(&mut self) -> Result<DiagnosticsReply, SourceError> {
        self.inner.diagnostics()
    }
    fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError> {
        self.inner.catalog(epoch)
    }
    fn inventory(&mut self) -> Result<Option<InventorySnapshot>, SourceError> {
        self.inner.inventory()
    }
    fn query_series(&mut self, q: &SeriesQuery) -> Result<SeriesData, SourceError> {
        self.inner.query_series(q)
    }
    fn query_series_means(
        &mut self,
        q: &SeriesQuery,
    ) -> Result<(SeriesData, perfy::ui::source::ColumnMeans), SourceError> {
        self.inner.query_series_means(q)
    }
    fn subscribe(&mut self, s: SeriesSelection) -> Result<u64, SourceError> {
        self.inner.subscribe(s)
    }
    fn next_push(&mut self, wait: Duration) -> Result<Option<(u64, Push)>, SourceError> {
        self.not_gone()?;
        self.inner.next_push(wait)
    }
    fn top_processes(&mut self) -> Result<Option<TopProcesses>, SourceError> {
        self.inner.top_processes()
    }
    fn advice(
        &mut self,
        at: Option<Timestamp>,
    ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
        self.advice.fetch_add(1, Ordering::SeqCst);
        self.inner.advice(at)
    }
    fn compare(
        &mut self,
        r: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
        self.compare.fetch_add(1, Ordering::SeqCst);
        self.inner.compare(r)
    }
    fn timeline(
        &mut self,
        r: &perfy_wire::timeline::TimelineRequest,
    ) -> Result<perfy_wire::timeline::TimelineReply, SourceError> {
        self.inner.timeline(r)
    }
    fn timeline_not_read(
        &mut self,
        r: &perfy_wire::timeline::TimelineRequest,
    ) -> Result<perfy_wire::timeline::TimelineNotRead, SourceError> {
        self.inner.timeline_not_read(r)
    }
    fn explain(
        &mut self,
        at: Timestamp,
    ) -> Result<perfy_wire::timeline::ExplainReply, SourceError> {
        self.inner.explain(at)
    }
    fn health(&mut self) -> Result<perfy_wire::health::HealthReply, SourceError> {
        self.inner.health()
    }
    fn sessions(
        &mut self,
        r: &perfy_wire::sessions::SessionsRequest,
    ) -> Result<perfy_wire::sessions::SessionsReply, SourceError> {
        self.inner.sessions(r)
    }
    fn advice_status(&mut self) -> Result<perfy_wire::advice::AdviceStatusReply, SourceError> {
        self.inner.advice_status()
    }
    fn settings(&mut self) -> Result<perfy_wire::settings::SettingsReply, SourceError> {
        self.inner.settings()
    }
    fn history_span(&mut self) -> Result<perfy_wire::settings::HistorySpan, SourceError> {
        self.inner.history_span()
    }
    fn records(
        &mut self,
        q: &perfy_wire::records::RecordsQuery,
    ) -> Result<perfy_wire::records::Records, SourceError> {
        self.inner.records(q)
    }
}
