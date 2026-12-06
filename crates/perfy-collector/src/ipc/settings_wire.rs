//! The protocol 7 settings requests (ipc.md §6.2-§6.4; #87, #88): `Settings` reads the host's history and recording
//! settings, `SetRetention` and `SetRecording` change them through [`crate::settings_control::Control`].
//!
//! A change is checked in this order, and one refused by these checks changes nothing and counts nothing (a
//! change that passes them and then fails to save counts against the quota): the caller must be a configured
//! reader (`NotAllowed`, [`crate::settings_control::may_change`]); the host must have connected its
//! settings (`Unavailable` while it starts); the caller's quota of changes ([`super::CHANGES_PER_MINUTE`],
//! [`super::CHANGES_PER_DAY`]; `QuotaExceeded`). Every answer is the `Settings` reply, the state after the change.
//!
//! The reply's measured profile comes from the store scan that the `Diagnostics` totals share
//! ([`super::handlers::StoredTotals`]): one scan at a time on a thread of its own, at most every
//! [`super::handlers::STORED_TOTALS_MAX_AGE`]; a reply waits for a scan that is due or in progress at most the
//! query time-out. A scan that fails or is cut short leaves the last profile read (unknown values before the
//! first), so a large store never delays or fails a change.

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

/// The measured profile for a reply: the one of the shared totals when they are recent enough, else the one of
/// the scan this request starts or finds in progress (waiting at most the query time-out), else the last one
/// read, else unknown values.
fn profile(ctx: &Context) -> MeasuredProfile {
    ctx.stored_totals
        .profile(
            &ctx.db_path,
            std::time::Instant::now(),
            ctx.limits.query_timeout,
        )
        .unwrap_or_default()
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
pub fn settings(ctx: &Arc<Context>) -> Result<Reply, Refusal> {
    let control = control(ctx)?;
    let profile = profile(ctx);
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
    let profile = profile(ctx);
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
