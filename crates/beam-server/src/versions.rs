//! A new version of a dataset someone added: see what would change, then
//! approve it, and go back if it was wrong.
//!
//! The name stays, so everything built on it stays too: who it is shared
//! with, descriptions, saved views, checked answers, watches, and the
//! workbooks that read it. Nothing is served until a person who manages the
//! dataset has seen the difference and pressed the button.

// Handlers return the page to show as the `Err` side of small helpers.
#![allow(clippy::result_large_err)]

use crate::app::AppState;
use crate::auth::Signed;
use crate::chart::format_number;
use crate::check::signed_number;
use crate::review::{engine_cleaning, owned_draft, CsrfForm};
use crate::uploads::{format_of, managed};
use crate::web::{check_csrf, layout, message_page, notice, page, redirect, require_signed_in};
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use beam_accounts::{Cleaning, Upload};
use beam_engine::{Comparison, EngineError, Preview, Total};
use maud::{html, Markup};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

type App = State<Arc<AppState>>;

/// One change of version at a time, so the file served and the file on
/// record cannot come from two different clicks.
static CHANGING: Mutex<()> = Mutex::new(());

const FAILED: &str = "Something went wrong and nothing was changed. Please try again.";

/// Why a file could not be compared or used, for the person who added it.
fn reason(error: &EngineError) -> String {
    match error {
        EngineError::Misfit(why) => why.clone(),
        EngineError::TimedOut | EngineError::Busy => {
            "Comparing took longer than one query may. Try again when the server is less busy.".into()
        }
        EngineError::OutOfMemory => "Comparing needs more memory than Open Beam is allowed to use.".into(),
        EngineError::UnpacksTooLarge => "The file unpacks to more than Open Beam accepts.".into(),
        _ => "The file could not be compared.".into(),
    }
}

async fn compare(
    state: &Arc<AppState>,
    upload: &Upload,
    file: &str,
    key: Option<&String>,
) -> Result<Comparison, EngineError> {
    let (worker, name, file, key) = (state.clone(), upload.name.clone(), file.to_string(), key.cloned());
    let cleaning = engine_cleaning(&upload.cleaning);
    tokio::task::spawn_blocking(move || {
        worker
            .engine
            .compare_version(&name, &file, format_of(&file), &cleaning, key.as_deref())
    })
    .await
    .unwrap_or(Err(EngineError::Busy))
}

fn moved(total: &Total) -> bool {
    [total.removed, total.added, total.changed]
        .iter()
        .any(|part| format_number(*part) != "0")
}

/// The difference itself: how many rows, what moved each total, and
/// examples. `at` is the page it is shown on, for choosing another column.
fn difference(found: &Comparison, at: &str, before: &str, after: &str) -> Markup {
    let count = |n: u64| format_number(n as f64);
    let (moving, still): (Vec<&Total>, Vec<&Total>) = found.totals.iter().partition(|t| moved(t));
    html! {
        div.stats {
            div { strong { (count(found.added)) } span { "rows added" } }
            div { strong { (count(found.removed)) } span { "rows gone" } }
            @if found.key.is_some() { div { strong { (count(found.changed)) } span { "rows changed" } } }
            div { strong { (count(found.rows_before)) " → " (count(found.rows_after)) } span { "rows in all" } }
        }
        @if let Some(key) = &found.key {
            @if found.keys.len() > 1 {
                form.row.matchby method="get" action=(at) {
                    label for="key" { "Rows are matched by" }
                    select #key name="key" {
                        @for option in &found.keys { option value=(option) selected[option == key] { (option) } }
                    }
                    button.quiet type="submit" { "Match again" }
                }
            } @else {
                p.hint { "Rows are matched by " strong { (key) } "." }
            }
        } @else {
            p.hint { "No column tells every row apart, so a row that was edited counts as one gone and one added." }
        }
        @if found.is_same() {
            p.notice.ok role="status" { "Both versions hold the same rows." }
        }
        @if !moving.is_empty() {
            section {
                h2.section { "Why the totals move" }
                div.tablewrap tabindex="0" role="region" aria-label="What moves each total" {
                    table {
                        thead { tr {
                            th scope="col" { "Total of" } th.num scope="col" { (before) }
                            th.num scope="col" { "Rows gone" } th.num scope="col" { "Rows added" }
                            @if found.key.is_some() { th.num scope="col" { "Rows changed" } }
                            th.num scope="col" { (after) }
                        } }
                        tbody { @for total in &moving { tr {
                            th scope="row" { (total.column) }
                            td.num { (format_number(total.before)) }
                            td.num { (signed_number(-total.removed)) }
                            td.num { (signed_number(total.added)) }
                            @if found.key.is_some() { td.num { (signed_number(total.changed)) } }
                            td.num { strong { (format_number(total.after)) } }
                        } } }
                    }
                }
                @if !still.is_empty() {
                    p.hint { "Not moved: " (still.iter().take(10).map(|t| t.column.as_str()).collect::<Vec<_>>().join(", ")) "." }
                }
            }
        }
        @if !found.examples.is_empty() {
            section {
                h2.section { @if found.changed > found.examples.len() as u64 { "First " (found.examples.len()) " changed rows" } @else { "Changed rows" } }
                p.hint {
                    "Different values in: "
                    @for (i, (column, rows)) in found.changed_columns.iter().take(10).enumerate() {
                        @if i > 0 { ", " } (column) " (" (count(*rows)) ")"
                    }
                    "."
                }
                div.tablewrap tabindex="0" role="region" aria-label="Changed rows" {
                    table {
                        thead { tr {
                            th scope="col" { (found.key.as_deref().unwrap_or_default()) } th scope="col" { "Column" }
                            th scope="col" { (before) } th scope="col" { (after) }
                        } }
                        tbody { @for row in &found.examples { @for (i, (column, was, now)) in row.cells.iter().take(5).enumerate() { tr {
                            td { @if i == 0 { strong { (row.key) } } @else { span.muted { (row.key) } } }
                            td { (column) } (value(was)) (value(now))
                        } } } }
                    }
                }
            }
        }
    }
}

fn value(cell: &Option<String>) -> Markup {
    match cell {
        Some(text) => html! { td { (crate::chart::shorten(text, 80)) } },
        None => html! { td.null { "empty" } },
    }
}

/// Offered on a draft's review page: datasets with the same columns, which
/// this file may be the next version of.
pub fn offer(state: &AppState, signed: &Signed, draft: i64, preview: &Preview) -> Markup {
    let mut wanted: Vec<&str> = preview.columns.iter().map(|c| c.name.as_str()).collect();
    wanted.sort_unstable();
    let same: Vec<String> = crate::catalog::visible(state, &signed.session.account)
        .into_iter()
        .filter(|entry| crate::table::can_manage(signed, entry))
        .filter(|entry| {
            let mut has: Vec<&str> = entry.set.properties.iter().map(|p| p.name.as_str()).collect();
            has.retain(|name| *name != entry.set.key);
            has.sort_unstable();
            has == wanted
        })
        .map(|entry| entry.set.name)
        .take(5)
        .collect();
    html! {
        @if !same.is_empty() {
            section.panel {
                h2 { "Is this a newer version?" }
                p { "It has the same columns as a dataset you already have. Update that one to keep its sharing, descriptions, saved views, checked answers and watches." }
                div.actions {
                    @for name in &same { a.button.quiet href={ "/data/drafts/" (draft) "/update/" (name) } { "Compare with " (name) } }
                }
            }
        }
    }
}

/// What using a draft as the new version of a dataset would change.
pub async fn proposal(
    State(state): App,
    Path((id, name)): Path<(i64, String)>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let draft = match owned_draft(&state, &signed, id) {
        Ok(draft) => draft,
        Err(response) => return response,
    };
    let upload = match managed(&state, &signed, &name) {
        Ok(entry) => entry.upload,
        Err(response) => return response,
    };
    let Some(upload) = upload else { return redirect("/") };
    // Taken before comparing: if the dataset changes from here on, what is
    // approved is no longer what was shown.
    let seen = state.engine.version(&name);
    let found = compare(&state, &upload, &draft.file, query.get("key")).await;
    let at = format!("/data/drafts/{id}/update/{name}");
    let status = if found.is_ok() {
        StatusCode::OK
    } else {
        StatusCode::BAD_REQUEST
    };
    let body = html! {
        p.crumbs { a href="/" { "Home" } " / " a href={ "/datasets/" (name) } { (name) } " / Update" }
        h1 { "Update " (name) }
        @if query.contains_key("changed") {
            p.notice.error role="alert" { (name) " was updated while you were looking. This is the difference from what is there now." }
        }
        (notice(&query))
        @match &found {
            Ok(found) => {
                p.lead { "From " strong { (draft.original_name) } ". Nothing changes until you press " strong { "Use this version" } "." }
                @if let Some(left_out) = crate::lines::LeftOut::kept(&draft.left_out) {
                    p.hint {
                        (crate::chart::format_number(left_out.lines.len() as f64)) " lines of the file that are not rows are left out, such as a heading or a total. "
                        a href={ "/data/drafts/" (id) } { "See them" }
                    }
                    (crate::review::totals_said(&left_out))
                }
                (difference(found, &at, "Now", "New version"))
                @if found.is_same() {
                    p { "There is nothing to update. " a href={ "/datasets/" (name) } { "Back to " (name) } }
                } @else {
                form.panel method="post" action=(at) {
                    input type="hidden" name="csrf" value=(signed.session.csrf);
                    input type="hidden" name="seen" value=(seen);
                    h2 { "Use this version?" }
                    p { "Everyone who can see " strong { (name) } " gets the new rows, in the browser and in Excel and Power BI. Its sharing, descriptions, saved views, checked answers and watches stay. The version there now is kept, so you can go back." }
                    div.actions {
                        button type="submit" { "Use this version" }
                        a.button.quiet href={ "/data/drafts/" (id) } { "Not now" }
                    }
                }
                }
            }
            Err(error) => {
                p.notice.error role="alert" { "This file cannot become the new version of " (name) ". " (reason(error)) }
                section.panel.narrow {
                    p { "Nothing was changed. Correct the file and add it again, or save it as a dataset of its own." }
                    div.actions {
                        a.button href={ "/data/new?for=" (name) } { "Add another file" }
                        a.button.quiet href={ "/data/drafts/" (id) } { "Review it as a new dataset" }
                    }
                }
            }
        }
    };
    page(status, layout(&format!("Update {name}"), Some(&signed), body))
}

#[derive(Deserialize)]
pub struct ApproveForm {
    csrf: String,
    #[serde(default)]
    seen: String,
}

enum Refused {
    /// The dataset is not the one the person looked at any more.
    Changed,
    Failed,
}

pub async fn approve(
    State(state): App,
    Path((id, name)): Path<(i64, String)>,
    headers: HeaderMap,
    Form(form): Form<ApproveForm>,
) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    if let Err(response) = owned_draft(&state, &signed, id) {
        return response;
    }
    if let Err(response) = managed(&state, &signed, &name) {
        return response;
    }
    let (worker, dataset) = (state.clone(), name.clone());
    let done = tokio::task::spawn_blocking(move || {
        let _changing = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
        let state = &*worker;
        let _file = crate::review::DRAFT_FILE.lock().unwrap_or_else(|e| e.into_inner());
        // Read again now that nobody else can change them.
        let (Ok(Some(draft)), Ok(Some(upload))) = (state.accounts.draft(id), state.accounts.upload_named(&dataset))
        else {
            return Err(Refused::Failed);
        };
        if state.engine.version(&dataset) != form.seen {
            return Err(Refused::Changed);
        }
        let failed = |e: &dyn std::fmt::Display| {
            eprintln!("dataset '{dataset}' not updated: {e}");
            Refused::Failed
        };
        let used = state
            .engine
            .replace_upload(
                &dataset,
                &draft.file,
                format_of(&draft.file),
                &engine_cleaning(&upload.cleaning),
            )
            .map_err(|e| failed(&e))?;
        let cleaning = Cleaning {
            read_as: used
                .read_as
                .iter()
                .map(|(column, read_as)| (column.clone(), read_as.code().to_string()))
                .collect(),
            ..upload.cleaning.clone()
        };
        match state.accounts.new_version(id, upload.id, &cleaning) {
            Ok(unkept) => {
                state.forget_preview(&draft.file);
                if let Some(file) = unkept {
                    crate::uploads::remove_file(state, &file);
                }
                Ok(())
            }
            Err(e) => {
                serve_again(state, &upload);
                Err(failed(&e))
            }
        }
    })
    .await
    .unwrap_or(Err(Refused::Failed));
    match done {
        Ok(()) => {
            audit(&signed, &name, "new version");
            redirect(&format!("/datasets/{name}?ok=updated"))
        }
        Err(Refused::Changed) => redirect(&format!("/data/drafts/{id}/update/{name}?changed=1")),
        Err(Refused::Failed) => message_page(StatusCode::INTERNAL_SERVER_ERROR, "Not updated", FAILED),
    }
}

/// Puts the engine back on the file on record after a change that failed.
fn serve_again(state: &AppState, upload: &Upload) {
    let cleaning = engine_cleaning(&upload.cleaning);
    if let Err(e) = state
        .engine
        .replace_upload(&upload.name, &upload.file, format_of(&upload.file), &cleaning)
    {
        eprintln!("dataset '{}' could not be put back: {e}", upload.name);
    }
}

fn audit(signed: &Signed, dataset: &str, what: &str) {
    crate::audit::record(
        "data_updated",
        "success",
        Some(&signed.session.account),
        None,
        serde_json::json!({ "dataset": dataset, "change": what }),
    );
}

/// The Sharing tab's part about versions.
pub fn panel(upload: &Upload, csrf: &str) -> Markup {
    let when = |at: &str| crate::fresh::readable(&crate::fresh::from_store(at));
    html! {
        section.panel.narrow {
            h2 { "Versions" }
            p { "The data here was added " (when(&upload.version_at)) "." }
            div.actions { a.button href={ "/data/new?for=" (upload.name) } { "Update with a new file" } }
            @if let Some((_, at)) = &upload.previous {
                p.hint { "The other version, added " (when(at)) ", is kept too." }
                div.actions {
                    a.button.quiet href={ "/datasets/" (upload.name) "/versions" } { "Compare the two" }
                    form.row method="post" action={ "/datasets/" (upload.name) "/versions/swap" } {
                        input type="hidden" name="csrf" value=(csrf);
                        button.quiet type="submit" { "Use the other version" }
                    }
                }
            }
        }
    }
}

/// The difference between the two versions kept, for whoever manages the
/// dataset: rows taken out may have been taken out for a reason.
pub async fn versions(
    State(state): App,
    Path(name): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let upload = match managed(&state, &signed, &name) {
        Ok(entry) => entry.upload,
        Err(response) => return response,
    };
    let Some((upload, (file, at))) = upload.and_then(|u| u.previous.clone().map(|p| (u, p))) else {
        return redirect(&format!("/datasets/{name}/share"));
    };
    // Told in the order the versions were added, whichever is served now.
    let older_first = at <= upload.version_at;
    let found = compare(&state, &upload, &file, query.get("key"))
        .await
        .map(|c| if older_first { c.reversed() } else { c });
    let when = |at: &str| crate::fresh::readable(&crate::fresh::from_store(at));
    let (first, second) = if older_first {
        (&at, &upload.version_at)
    } else {
        (&upload.version_at, &at)
    };
    let body = html! {
        p.crumbs { a href="/" { "Home" } " / " a href={ "/datasets/" (name) } { (name) } " / Versions" }
        h1 { "What changed in " (name) }
        p.lead { "From the version added " (when(first)) " to the one added " (when(second)) ". The " (if older_first { "newer" } else { "older" }) " one is in use." }
        @match &found {
            Ok(found) => (difference(found, &format!("/datasets/{name}/versions"), "Older", "Newer")),
            Err(error) => p.notice.error role="alert" { (reason(error)) },
        }
        p { a href={ "/datasets/" (name) "/share" } { "Back to Sharing" } }
    };
    page(StatusCode::OK, layout(&format!("{name} versions"), Some(&signed), body))
}

/// Serves the other version kept. The same button undoes it.
pub async fn swap(
    State(state): App,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    if let Err(response) = managed(&state, &signed, &name) {
        return response;
    }
    let (worker, dataset) = (state.clone(), name.clone());
    let done = tokio::task::spawn_blocking(move || {
        let _changing = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
        let state = &*worker;
        let Ok(Some(upload)) = state.accounts.upload_named(&dataset) else {
            return false;
        };
        let Some((file, _)) = &upload.previous else {
            return false;
        };
        let cleaning = engine_cleaning(&upload.cleaning);
        if let Err(e) = state.engine.replace_upload(&dataset, file, format_of(file), &cleaning) {
            eprintln!("dataset '{dataset}' not put back: {e}");
            return false;
        }
        if let Err(e) = state.accounts.swap_versions(upload.id) {
            eprintln!("dataset '{dataset}' not put back: {e}");
            serve_again(state, &upload);
            return false;
        }
        true
    })
    .await
    .unwrap_or(false);
    if !done {
        return message_page(StatusCode::INTERNAL_SERVER_ERROR, "Not changed", FAILED);
    }
    audit(&signed, &name, "other version");
    redirect(&format!("/datasets/{name}?ok=swapped"))
}
