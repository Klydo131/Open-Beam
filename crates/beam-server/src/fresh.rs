//! How old the data is, said wherever a number is shown, and the loop that
//! takes up changed files.
//!
//! Old figures look exactly like current ones, so the date is always given,
//! and when a newer file could not be taken up the page says that too.

use crate::app::AppState;
use maud::{html, Markup};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How often configured files are looked at. A file is taken up at the
/// second look at which it is the same, so 10 to 20 seconds after it stops
/// changing.
const LOOK_EVERY: Duration = Duration::from_secs(10);

/// When the data of `dataset` is from, in RFC 3339: when the file behind it
/// was last changed, or, for an upload, when the version served was added.
pub fn as_of(state: &AppState, dataset: &str) -> Option<String> {
    match state.engine.freshness(dataset) {
        Some(fresh) => Some(stamp(fresh.changed)),
        None => added(state, dataset),
    }
}

fn added(state: &AppState, dataset: &str) -> Option<String> {
    let upload = state.accounts.upload_named(dataset).ok()??;
    Some(from_store(&upload.version_at))
}

/// A time as the accounts file keeps it (`2026-05-22 08:00:00`, UTC), in RFC 3339.
pub fn from_store(time: &str) -> String {
    format!("{}Z", time.replace(' ', "T"))
}

fn stamp(time: SystemTime) -> String {
    crate::net::rfc3339(time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()))
}

/// An RFC 3339 time as people read it: `2026-05-22 08:00 UTC`.
pub fn readable(rfc3339: &str) -> String {
    format!("{} UTC", rfc3339.replace('T', " ").get(..16).unwrap_or(rfc3339))
}

/// The line under a dataset's tabs.
pub fn line(state: &AppState, dataset: &str) -> Markup {
    let Some(fresh) = state.engine.freshness(dataset) else {
        return html! {
            @if let Some(when) = added(state, dataset) {
                p.hint { "Data added " time datetime=(when) { (readable(&when)) } }
            }
        };
    };
    let when = stamp(fresh.changed);
    html! {
        @if let Some(problem) = &fresh.problem {
            p.notice.error role="status" {
                (problem) " Until then you are seeing the data from " time datetime=(when) { (readable(&when)) } "."
            }
        } @else {
            p.hint { "Data from " time datetime=(when) { (readable(&when)) } }
        }
    }
}

/// Takes up changed files, and forgets what was worked out from the old ones.
pub async fn reload(state: &Arc<AppState>) {
    let worker = state.clone();
    let done = tokio::task::spawn_blocking(move || worker.engine.reload_changed())
        .await
        .unwrap_or_default();
    if done.iter().any(|r| r.problem.is_none()) {
        *state.model_checks.lock().await = None;
    }
    for file in done {
        let outcome = if file.problem.is_none() { "success" } else { "refused" };
        crate::audit::record(
            "data_reloaded",
            outcome,
            None,
            None,
            serde_json::json!({ "dataset": file.dataset, "problem": file.problem }),
        );
    }
}

pub async fn keep_up(state: Arc<AppState>) {
    let mut ticks = tokio::time::interval(LOOK_EVERY);
    // A slow reload must not make the next ones fire back to back.
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        reload(&state).await;
    }
}
