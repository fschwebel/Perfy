//! Frame timing (M8, docs/design/sensors.md section 8): the bundled PresentMon console executable, run as a
//! child of the collector for the foreground game only.
//!
//! - [`pin`]: the pinned executable (M8.1).
//! - [`csv`]: the parser of its output, untrusted input (TM-63).
//! - [`reduce`]: the per-second reduction the store and the classifier use.
//! - [`child`]: the verified start of the child (fixed arguments, job, mitigations, output pipes).
//! - [`supervisor`]: one child for the current target, its readers, limits, restarts and stop.
//! - [`check`]: the target's (PID, CreateTime) and session rule, checked on a fresh process snapshot before each
//!   start and before rows are handed over (SG4-F02).
//! - [`provider`]: the `presentmon` provider writing the `frame.*` series.
//! - [`targeting`]: the debounced target the collector's analytics hands to the supervisor.

pub mod check;
pub mod child;
pub mod csv;
pub mod pin;
pub mod provider;
pub mod reduce;
pub mod supervisor;
pub mod targeting;
