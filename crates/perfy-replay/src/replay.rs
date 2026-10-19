//! Replay of a trace in tick order, driven by a manual clock.
//!
//! [`ReplaySource`] reads a trace (from memory or a stream) and hands out its frames tick by tick. It owns
//! a [`ManualClock`] shared with the code under test: [`ReplaySource::step`] moves the clock to the next
//! tick and returns every frame of that tick; [`ReplaySource::due`] returns the frames whose tick the
//! clock has reached, for a runtime that advances the clock itself. The clock never moves backwards, and
//! nothing ever sleeps.
//!
//! The collector's replay provider (`perfy_collect::providers::replay`, docs/design/sensors.md §14) reads
//! a trace with [`crate::trace::TraceReader`] directly, one provider per sample group; this source serves
//! tests and analytics fixtures that step through a trace without the runtime.

use crate::trace::{Trace, TraceEntry, TraceError, TraceHeader, TraceReader};
use perfy_model::frame::GroupFrame;
use perfy_model::process::ProcessSection;
use perfy_model::time::{Clock, ManualClock, Timestamp};
use std::io::{Cursor, Read};
use std::sync::Arc;

/// All frames of one tick.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayTick {
    pub at: Timestamp,
    /// In increasing group id order.
    pub frames: Vec<GroupFrame>,
    /// The process rows of some of these frames (version 2 traces), in the same order.
    pub processes: Vec<ProcessSection>,
}

/// Yields the frames of a trace in tick order and keeps a manual clock at the replayed time.
pub struct ReplaySource {
    reader: TraceReader<Box<dyn Read + Send>>,
    peeked: Option<TraceEntry>,
    clock: Arc<ManualClock>,
    failed: bool,
}

impl std::fmt::Debug for ReplaySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplaySource")
            .field("note", &self.reader.header().note)
            .field("next_tick", &self.peeked.as_ref().map(|p| p.frame.tick))
            .field("clock", &self.clock.now_utc())
            .finish_non_exhaustive()
    }
}

impl ReplaySource {
    /// Replays a stream holding a trace file. The header and the first frame are read at once; the clock
    /// starts at the first frame's tick (at the Unix epoch for a trace without frames).
    pub fn open<R: Read + Send + 'static>(input: R) -> Result<ReplaySource, TraceError> {
        let boxed: Box<dyn Read + Send> = Box::new(input);
        let mut reader = TraceReader::new(boxed)?;
        let peeked = reader.next_entry()?;
        let start = peeked
            .as_ref()
            .map_or(Timestamp::from_micros(0), |e| e.frame.tick);
        Ok(ReplaySource {
            reader,
            peeked,
            clock: Arc::new(ManualClock::new(start)),
            failed: false,
        })
    }

    /// Replays an in-memory trace. It is encoded first, so it obeys exactly the rules of a trace file.
    pub fn from_trace(trace: &Trace) -> Result<ReplaySource, TraceError> {
        ReplaySource::open(Cursor::new(trace.to_bytes()?))
    }

    pub fn header(&self) -> &TraceHeader {
        self.reader.header()
    }

    /// The clock of the replay, to be shared with the code under test.
    pub fn clock(&self) -> Arc<ManualClock> {
        Arc::clone(&self.clock)
    }

    /// The tick of the next frame, without consuming it.
    pub fn next_tick(&mut self) -> Result<Option<Timestamp>, TraceError> {
        Ok(self.peek()?.map(|e| e.frame.tick))
    }

    fn peek(&mut self) -> Result<Option<&TraceEntry>, TraceError> {
        if self.peeked.is_none() {
            match self.reader.next_entry() {
                Ok(next) => self.peeked = next,
                Err(e) => {
                    self.failed = true;
                    return Err(e);
                }
            }
        }
        Ok(self.peeked.as_ref())
    }

    /// Takes the next entry if `wanted` accepts its frame.
    fn take_if(
        &mut self,
        wanted: impl Fn(&GroupFrame) -> bool,
    ) -> Result<Option<TraceEntry>, TraceError> {
        match self.peek()? {
            Some(e) if wanted(&e.frame) => Ok(self.peeked.take()),
            _ => Ok(None),
        }
    }

    fn advance_clock_to(&self, t: Timestamp) {
        let delta = t.micros_since(self.clock.now_utc());
        if delta > 0 {
            self.clock.advance_micros(delta);
        }
    }

    /// Moves the clock to the next tick (never backwards) and returns all frames of that tick; `None` at
    /// the end of the trace.
    pub fn step(&mut self) -> Result<Option<ReplayTick>, TraceError> {
        let Some(first) = self.take_if(|_| true)? else {
            return Ok(None);
        };
        let at = first.frame.tick;
        let mut frames = Vec::new();
        let mut processes = Vec::new();
        let mut next = Some(first);
        while let Some(e) = next {
            frames.push(e.frame);
            processes.extend(e.processes);
            next = self.take_if(|f| f.tick == at)?;
        }
        self.advance_clock_to(at);
        Ok(Some(ReplayTick {
            at,
            frames,
            processes,
        }))
    }

    /// Every frame not yet returned whose tick is at or before the clock's current time, in order, with
    /// its process rows.
    pub fn due(&mut self) -> Result<Vec<TraceEntry>, TraceError> {
        let now = self.clock.now_utc();
        let mut out = Vec::new();
        while let Some(e) = self.take_if(|f| f.tick <= now)? {
            out.push(e);
        }
        Ok(out)
    }
}

/// Iterates over [`ReplaySource::step`]; stops after the end of the trace or after the first error.
impl Iterator for ReplaySource {
    type Item = Result<ReplayTick, TraceError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        self.step().transpose()
    }
}
