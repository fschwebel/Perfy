//! `--source synthetic`: two deterministic series at 1 Hz for the console host's end-to-end tests, so that
//! pipe tests do not depend on this machine's sensors.
//!
//! - `test.tick` (count, LSB 1): the tick's UTC second.
//! - `test.wave` (ratio, LSB 0.001): the tick's second modulo 100, divided by 100.
//!
//! Both values are exact multiples of their resolution, so stored values equal the live ones.

use perfy_collect::provider::{Cadence, FrameWriter, Provider, ProviderError, TickCtx};
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
use perfy_model::units::{Resolution, Unit};

/// Source name of the synthetic series.
pub const SOURCE: &str = "synthetic";

pub struct Synthetic;

fn desc(metric: &str, unit: Unit, lsb: f64) -> Option<SeriesDesc> {
    Some(SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).ok()?,
            entity: EntityKey::system(),
            source: SourceName::new(SOURCE).ok()?,
        },
        unit,
        kind: SeriesKind::Gauge,
        resolution: Resolution::new(lsb)?,
        counter_bits: None,
    })
}

impl Provider for Synthetic {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        [
            desc("test.tick", Unit::Count, 1.0),
            desc("test.wave", Unit::Ratio, 0.001),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let secs = ctx.tick.micros().div_euclid(1_000_000);
        out.put(0, secs as f64);
        out.put(1, secs.rem_euclid(100) as f64 / 100.0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_series_are_described() {
        let d = Synthetic.describe();
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].key.metric.as_str(), "test.tick");
        assert_eq!(d[1].key.metric.as_str(), "test.wave");
    }
}
