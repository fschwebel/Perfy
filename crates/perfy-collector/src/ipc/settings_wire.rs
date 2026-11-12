//! The protocol 7 settings requests (ipc.md §6.2-§6.4; #87, #88): `Settings` reads the host's history and recording
//! settings, `SetRetention` and `SetRecording` change them through [`crate::settings_control::Control`].
//!
//! A change is checked in this order, and a refused one changes nothing and counts nothing: the caller must be a
//! configured reader (`NotAllowed`, [`crate::settings_control::may_change`]); the host must have connected its
//! settings (`Unavailable` while it starts); the caller's quota of changes ([`super::CHANGES_PER_MINUTE`],
//! [`super::CHANGES_PER_DAY`]; `QuotaExceeded`). Every answer is the `Settings` reply, the state after the change.
//!
//! The reply's measured profile is read on the query pool as one of the caller's costly store reads, at most every
//! [`crate::settings_control::PROFILE_MAX_AGE`] and one read at a time; a read that fails, times out or is refused
//! leaves the last profile read (unknown values before the first), so a large store never delays or fails a change.

use super::handlers::Refusal;
use super::{Context, NoteLimit};
use crate::settings_control::{self, Control};
use perfy_model::retention::Choice;
use perfy_wire::settings::MeasuredProfile;
use perfy_wire::ui::{ErrorCode, Reply};
use std::sync::Arc;

fn control(ctx: &Context) -> Result<Arc<Control>, Refusal> {
    ctx.settings.get().cloned().ok_or_else(|| {
        (
            ErrorCode::Unavailable,
            "the service is starting; its settings are not ready yet".to_owned(),
        )
    })
}

/// The measured profile for a reply: the last one read when it is recent enough, else one read now on the query
/// pool (waiting at most the query timeout), else the last one read, else unknown values.
fn profile(ctx: &Arc<Context>, sid: &str, control: &Arc<Control>) -> MeasuredProfile {
    if let Some(p) = control.fresh_profile() {
        return p;
    }
    if let Some(read) = control.begin_profile_read() {
        let (db, now) = (ctx.db_path.clone(), ctx.now());
        // The read keeps its result even after the request stopped waiting for it; `read` ends when the job
        // ends or is refused.
        let _ = super::session::on_pool_capped(ctx, sid, move || {
            let p = settings_control::read_profile(&db, now)?;
            read.done(p);
            Ok(Reply::Ack)
        });
    }
    control.last_profile().unwrap_or_default()
}

/// `HistorySpan` (v8, item 219): the oldest row of each retention tier, read on the query pool as one of the caller's
/// costly store reads; a time after the service's clock reads as that clock (the reply's rule).
pub fn history_span(ctx: &Arc<Context>, sid: &str) -> Result<Reply, Refusal> {
    let (db, now) = (ctx.db_path.clone(), ctx.now());
    super::session::on_pool_capped(ctx, sid, move || {
        let view = perfy_store::view::StoreView::open(&db)
            .map_err(|e| super::handlers::unavailable(&db, e))?;
        let span = view
            .tier_span()
            .map_err(|e| (ErrorCode::Internal, e.to_string()))?;
        let at_most_now = |t: Option<perfy_model::time::Timestamp>| t.map(|t| t.min(now));
        Ok(Reply::HistorySpan(perfy_wire::settings::HistorySpan {
            now,
            raw: at_most_now(span.raw),
            minute: at_most_now(span.minute),
            history: at_most_now(span.history),
        }))
    })
}

/// `Settings`.
pub fn settings(ctx: &Arc<Context>, sid: &str) -> Result<Reply, Refusal> {
    let control = control(ctx)?;
    let profile = profile(ctx, sid, &control);
    Ok(Reply::Settings(Box::new(control.reply(profile))))
}

/// A change after the reader rule, the host's readiness and the caller's quota.
fn change(
    ctx: &Arc<Context>,
    sid: &str,
    apply: impl FnOnce(&Control) -> Result<(), Refusal>,
) -> Result<Reply, Refusal> {
    if !settings_control::may_change(&ctx.readers, sid) {
        ctx.log.warn(
            "settings",
            "a settings change from an account that is not a configured reader was refused",
        );
        return Err(settings_control::not_allowed());
    }
    let control = control(ctx)?;
    match ctx.admit_change(sid) {
        Ok(()) => {}
        Err(NoteLimit::Minute) => {
            return Err((
                ErrorCode::QuotaExceeded,
                format!(
                    "at most {} settings changes per minute",
                    super::CHANGES_PER_MINUTE
                ),
            ));
        }
        Err(NoteLimit::Day) => {
            return Err((
                ErrorCode::QuotaExceeded,
                format!(
                    "at most {} settings changes per account per UTC day; try again tomorrow",
                    super::CHANGES_PER_DAY
                ),
            ));
        }
    }
    apply(&control)?;
    let profile = profile(ctx, sid, &control);
    Ok(Reply::Settings(Box::new(control.reply(profile))))
}

/// `SetRetention`.
pub fn set_retention(ctx: &Arc<Context>, sid: &str, choice: Choice) -> Result<Reply, Refusal> {
    change(ctx, sid, |c| c.set_retention(sid, choice))
}

/// `SetRecording`.
pub fn set_recording(ctx: &Arc<Context>, sid: &str, on: bool) -> Result<Reply, Refusal> {
    change(ctx, sid, |c| c.set_recording(sid, on))
}
