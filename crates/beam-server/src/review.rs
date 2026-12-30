//! Review before saving: a newly added file is a private draft until its
//! owner has looked at it and pressed Save.
//!
//! The review shows what the file contains and the problems worth knowing
//! about before anyone relies on it: empty rows, rows that repeat exactly
//! (often the same thing reported twice), and columns with no values. The
//! owner decides what to tidy. Tidying never edits the file; it is applied
//! whenever the dataset is read, so what was left out can always be checked.

// Handlers return the page to show as the `Err` side of small helpers.
#![allow(clippy::result_large_err)]

use crate::app::AppState;
use crate::auth::Signed;
use crate::chart::{format_number, shorten};
use crate::check::signed_number;
use crate::lines::{Ask, LeftOut, Why};
use crate::uploads::{base_name, format_of, unused_name};
use crate::web::{check_csrf, layout, message_page, notice, page, redirect, require_signed_in};
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use beam_accounts::{Cleaning, Draft, Store};
use beam_engine::{ColumnType, Engine};
use maud::html;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// Rows shown in the preview.
pub const PREVIEW_ROWS: usize = 20;
/// Drafts nobody saves or discards are removed after this many days.
pub const DRAFT_DAYS: u32 = 7;
/// Lines left out that are listed, and how much of each is shown.
const LINES_LISTED: usize = 50;
const LINE_CHARS: usize = 160;

/// Held while a draft's file on record becomes a dataset, or another file, so
/// a draft read again in one tab is never saved from the file it had before.
pub(crate) static DRAFT_FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

type App = State<Arc<AppState>>;

fn type_label(ty: ColumnType) -> &'static str {
    match ty {
        ColumnType::Boolean => "Yes / no",
        ColumnType::Int32 | ColumnType::Int64 => "Whole number",
        ColumnType::Float64 | ColumnType::Decimal { .. } => "Number",
        ColumnType::Text => "Text",
        ColumnType::Date => "Date",
        ColumnType::Timestamp => "Date and time",
    }
}

/// What the engine applies when reading an upload saved with `cleaning`.
/// A reading whose code this version does not know is reported and left
/// out, so the column stays as the file has it.
pub fn engine_cleaning(cleaning: &Cleaning) -> beam_engine::Cleaning {
    beam_engine::Cleaning {
        drop_empty_rows: cleaning.drop_empty_rows,
        drop_duplicate_rows: cleaning.drop_duplicate_rows,
        read_as: cleaning
            .read_as
            .iter()
            .filter_map(|(column, code)| match beam_engine::ReadAs::parse(code) {
                Some(read_as) => Some((column.clone(), read_as)),
                None => {
                    eprintln!("beam: unknown reading {code} for column {column} left out");
                    None
                }
            })
            .collect(),
        strict_dates: cleaning.strict_dates,
    }
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The draft, if it belongs to `signed`. Anyone else's draft looks missing,
/// administrators included: a draft has not entered the database yet.
pub fn owned_draft(state: &AppState, signed: &Signed, id: i64) -> Result<Draft, Response> {
    match state.accounts.draft(id) {
        Ok(Some(draft)) if draft.owner_id == signed.session.account.id => Ok(draft),
        _ => Err(message_page(
            StatusCode::NOT_FOUND,
            "Draft not found",
            "It may have been saved or discarded already.",
        )),
    }
}

fn suggested_name(state: &AppState, draft: &Draft) -> String {
    let stem = draft
        .original_name
        .rsplit_once('.')
        .map_or(draft.original_name.as_str(), |(stem, _)| stem);
    unused_name(state, stem).unwrap_or_else(|| base_name(stem))
}

pub async fn review(
    State(state): App,
    Path(id): Path<i64>,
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
    let preview = match state.remembered_preview(&draft.file) {
        Some(preview) => Ok(Ok(preview)),
        None => {
            let worker = state.clone();
            let file = draft.file.clone();
            tokio::task::spawn_blocking(move || {
                let preview = worker.engine.preview(&file, format_of(&file), PREVIEW_ROWS)?;
                worker.remember_preview(&file, preview.clone());
                Ok::<_, beam_engine::EngineError>(Arc::new(preview))
            })
            .await
        }
    };
    // Readings are worked out over the whole file; one that cannot be
    // worked out is simply not offered.
    // Worked out once per draft, under the engine's time limit; when that
    // runs out none are offered, and a reload does not try again.
    let suggestions = match state.remembered_readings(&draft.file) {
        Some(kept) => kept,
        None => {
            let worker = state.clone();
            let file = draft.file.clone();
            let found = tokio::task::spawn_blocking(move || worker.engine.read_as_suggestions(&file, format_of(&file)))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            state.remember_readings(&draft.file, found)
        }
    };
    // One choice per column: a single reading, or several the person
    // must choose between.
    let mut readings: Vec<(String, Vec<beam_engine::Suggestion>)> = Vec::new();
    for suggestion in suggestions.iter().cloned() {
        match readings.iter_mut().find(|(c, _)| *c == suggestion.column) {
            Some((_, list)) => list.push(suggestion),
            None => readings.push((suggestion.column.clone(), vec![suggestion])),
        }
    }
    let preview = match preview {
        Ok(Ok(preview)) => preview,
        Ok(Err(beam_engine::EngineError::TimedOut | beam_engine::EngineError::Busy)) => {
            return message_page(
                StatusCode::SERVICE_UNAVAILABLE,
                "This draft took too long to check",
                "Reading the whole file took longer than one query may. Try again when the server is less busy, or add a smaller file, or the same data as Parquet, which reads much faster.",
            )
        }
        _ => {
            return message_page(
                StatusCode::INTERNAL_SERVER_ERROR,
                "This draft cannot be read",
                "Discard it from the Datasets page and add the file again.",
            )
        }
    };
    let name = query
        .get("name")
        .cloned()
        .unwrap_or_else(|| suggested_name(&state, &draft));
    let left_out = LeftOut::kept(&draft.left_out);
    let wrong_total = left_out.as_ref().is_some_and(|l| !l.misfits.is_empty());
    let problems = preview.empty_rows > 0 || preview.duplicate_rows > 0 || !preview.empty_columns.is_empty();
    let csrf = &signed.session.csrf;

    let body = html! {
        p.crumbs { a href="/" { "Home" } " / Review" }
        h1 { "Review before saving" }
        (notice(&query))
        p.lead { "From " strong { (draft.original_name) } ". Only you can see this draft. Nothing is saved as a dataset until you press " strong { "Save" } "." }
        @if let Some(origin) = &draft.origin { p { (origin) } }
        div.stats {
            div { strong { (preview.row_count) } span { "rows" } }
            div { strong { (preview.columns.len()) } span { "columns" } }
            div class=(if problems || wrong_total { "warn" } else { "good" }) {
                strong { (if problems || wrong_total { "Check" } else { "Ready" }) }
                span { (if problems || wrong_total { "a few things to look at" } else { "no problems found" }) }
            }
        }
        @if format_of(&draft.file) == beam_engine::Format::Csv && draft.origin.is_none() {
            (lines_panel(draft.id, left_out.as_ref(), csrf))
        }
        (crate::versions::offer(&state, &signed, draft.id, &preview))
        form.panel method="post" action={ "/data/drafts/" (draft.id) "/save" } {
            input type="hidden" name="csrf" value=(csrf);
            h2 { "Checks" }
            @if !problems {
                p { "No empty rows, no repeated rows, and every column has values." }
            }
            @if preview.empty_rows > 0 {
                div.finding {
                    p { strong { (plural(preview.empty_rows, "row is", "rows are")) " completely empty." } " Usually these are gaps at the end of a spreadsheet." }
                    label.check { input type="checkbox" name="drop_empty" value="yes" checked; "Leave out empty rows" }
                }
            }
            @if preview.duplicate_rows > 0 {
                div.finding {
                    p {
                        strong { (plural(preview.duplicate_rows, "row repeats", "rows repeat")) " an earlier row exactly." }
                        " If each row should be one person or one event, these were probably reported twice. If identical rows can genuinely happen, keep them."
                    }
                    label.check { input type="checkbox" name="drop_duplicates" value="yes"; "Keep only one copy of repeated rows" }
                }
            }
            @if !preview.empty_columns.is_empty() {
                div.finding {
                    p { strong { "No values in: " (preview.empty_columns.join(", ")) "." } " The column is kept so the layout matches your file." }
                }
            }
            @if !readings.is_empty() {
                h2 { "Numbers and dates kept as text" }
                p {
                    "Excel and Google Sheets would turn these into numbers or dates as the file opens, guessing the day and month order from the computer's settings. "
                    "Open Beam guesses nothing: say how to read them, or leave them as text. Values that do not fit are left empty."
                }
                @for (index, (column, options)) in readings.iter().enumerate() {
                    div.finding {
                        p { strong { (column) } }
                        @if options.len() == 1 {
                            @let one = &options[0];
                            label.check {
                                input type="checkbox" name={ "read_as_" (index) } value={ (one.read_as.code()) "|" (column) } checked[one.left_empty == 0];
                                span { "Read as " (one.read_as.label().to_lowercase()) }
                            }
                            (reading_facts(one))
                        } @else {
                            p.hint { "Every value fits more than one reading, so only you can say which is right." }
                            label.check { input type="radio" name={ "read_as_" (index) } value="" checked; span { "Leave as text" } }
                            @for option in options {
                                label.check {
                                    input type="radio" name={ "read_as_" (index) } value={ (option.read_as.code()) "|" (column) };
                                    span { "Read as " (option.read_as.label().to_lowercase()) }
                                }
                                (reading_facts(option))
                            }
                        }
                    }
                }
            }
            p.hint { "Tidying does not change your file. It is applied whenever the dataset is read, so it can always be checked." }
            h2 { "Name" }
            label for="name" { "Dataset name" }
            input #name name="name" value=(name) maxlength="48" required;
            p.hint { "Letters, digits and underscores. This is also its name in Excel and Power BI." }
            div.actions {
                button type="submit" { "Save dataset" }
            }
        }
        section.panel {
            h2 { "Columns" }
            ul.columns-found {
                @for column in &preview.columns {
                    li { strong { (column.name) } span.muted { (type_label(column.ty)) } }
                }
            }
        }
        section {
            h2.section { @if preview.rows.len() == 1 { "The first row" } @else { "First " (preview.rows.len()) " rows" } }
            div.tablewrap tabindex="0" role="region" aria-label="First rows of the file" {
                table {
                    thead { tr { @for column in &preview.columns { th { (column.name) } } } }
                    tbody {
                        @for row in &preview.rows {
                            tr {
                                @for value in row {
                                    @match value {
                                        Value::String(text) => td { (text) },
                                        _ => td.null { "—" },
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        form.panel.narrow method="post" action={ "/data/drafts/" (draft.id) "/discard" } {
            input type="hidden" name="csrf" value=(csrf);
            h2 { "Not what you wanted?" }
            p { "Discarding deletes this draft. " @if draft.origin.is_some() { "The datasets it came from are" } @else { "Your original file is" } " not affected." }
            button.quiet type="submit" { "Discard draft" }
        }
    };
    page(StatusCode::OK, layout("Review before saving", Some(&signed), body))
}

/// What the file's own totals say about its rows.
pub(crate) fn totals_said(left_out: &LeftOut) -> maud::Markup {
    html! {
        @if !left_out.misfits.is_empty() {
            div.finding {
                p { strong { "A total in the file is not what its rows add up to." } " A row may be missing, or the total is wrong. Worth asking whoever sent it." }
                ul {
                    @for misfit in &left_out.misfits {
                        li {
                            "Row " (misfit.row) ", " (misfit.column) ": the file says " strong { (format_number(misfit.says)) }
                            ", the rows add up to " strong { (format_number(misfit.adds_up_to)) }
                            " (" (signed_number(misfit.says - misfit.adds_up_to)) ")."
                        }
                    }
                }
            }
        } @else if left_out.fits > 0 {
            p { @if left_out.fits == 1 { "The total in the file" } @else { "The " (left_out.fits) " totals in the file" } " and its rows agree." }
        }
    }
}

/// Every line left out, with the reason.
pub(crate) fn left_out_lines(left_out: &LeftOut) -> maud::Markup {
    html! {
        div.tablewrap tabindex="0" role="region" aria-label="Lines left out" {
            table {
                thead { tr { th scope="col" { "Row" } th scope="col" { "What it says" } th scope="col" { "Why" } } }
                tbody {
                    @for line in left_out.lines.iter().take(LINES_LISTED) {
                        @let said = left_out.cells(line).join(" · ");
                        tr {
                            td { (line.row) }
                            @if said.is_empty() { td.null { "empty" } } @else { td { (shorten(&said, LINE_CHARS)) } }
                            td { (match line.why {
                                Why::Heading => "Heading",
                                Why::Names => "Column names again",
                                Why::Total => "Total",
                                Why::Note => "Note",
                            }) }
                        }
                    }
                }
            }
        }
        @if left_out.lines.len() > LINES_LISTED {
            p.hint { "The first " (LINES_LISTED) " of " (format_number(left_out.lines.len() as f64)) " are shown." }
        }
    }
}

/// Which lines of the file are its rows, and another answer if this is wrong.
fn lines_panel(draft: i64, left_out: Option<&LeftOut>, csrf: &str) -> maud::Markup {
    let names = left_out.map_or(1, |l| l.names);
    let form = html! {
        form method="post" action={ "/data/drafts/" (draft) "/lines" } {
            input type="hidden" name="csrf" value=(csrf);
            label for="names" { "Row with the column names" }
            input #names name="names" type="number" min="1" step="1" value=(names) required;
            label.check { input type="checkbox" name="tidy" value="yes" checked; "Leave out totals and notes" }
            div.actions {
                button.quiet type="submit" { "Read again" }
                @if left_out.is_some() { button.quiet type="submit" name="keep" value="all" formnovalidate { "Keep every line" } }
            }
        }
    };
    html! {
        @match left_out {
            Some(left_out) => section.panel {
                h2 { "Which lines are rows" }
                p {
                    "The column names are in " strong { "row " (left_out.names) } ". "
                    (plural(left_out.lines.len() as u64, "line that is not a row is", "lines that are not rows are"))
                    " left out. Below the names, a line with an amount is only left out if it is a total."
                }
                (totals_said(left_out))
                (left_out_lines(left_out))
                details { summary { "Not right?" } (form) }
            },
            None => details.panel {
                summary { "Are the column names not in the first row, or are there totals below?" }
                (form)
            }
        }
    }
}

#[derive(Deserialize)]
pub struct LinesForm {
    csrf: String,
    #[serde(default)]
    names: String,
    tidy: Option<String>,
    keep: Option<String>,
}

/// Reads a draft's file again, with the column names where the person says.
pub async fn lines(
    State(state): App,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<LinesForm>,
) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    let draft = match owned_draft(&state, &signed, id) {
        Ok(draft) => draft,
        Err(response) => return response,
    };
    let ask = match (form.keep.is_some(), form.names.trim().parse()) {
        (true, _) => Ask::AsItStands,
        (false, Ok(row)) => Ask::Names {
            row,
            tidy: form.tidy.as_deref() == Some("yes"),
        },
        (false, Err(_)) => return redirect(&format!("/data/drafts/{id}?error=lines")),
    };
    let done = tokio::task::spawn_blocking(move || crate::uploads::reread(&state, &draft, ask)).await;
    let failed = if matches!(done, Ok(Ok(()))) { "" } else { "?error=lines" };
    redirect(&format!("/data/drafts/{id}{failed}"))
}

/// How many values a reading takes, an example, and what it leaves empty.
fn reading_facts(s: &beam_engine::Suggestion) -> maud::Markup {
    html! {
        p.hint {
            (plural(s.converted, "value fits", "values fit"))
            @if let Some((before, after)) = &s.example { ", such as " code { (before) } " read as " code { (after) } }
            "."
            @if s.left_empty > 0 {
                " " strong { (plural(s.left_empty, "value would be left empty", "values would be left empty")) }
                @if let Some(misfit) = &s.misfit { ", such as " code { (misfit) } }
                "."
            }
        }
    }
}

pub async fn save(
    State(state): App,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let field = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let form = SaveForm {
        csrf: field("csrf").unwrap_or_default(),
        name: field("name").unwrap_or_default(),
        drop_empty: field("drop_empty"),
        drop_duplicates: field("drop_duplicates"),
    };
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    let _file = DRAFT_FILE.lock().unwrap_or_else(|e| e.into_inner());
    let draft = match owned_draft(&state, &signed, id) {
        Ok(draft) => draft,
        Err(response) => return response,
    };
    let typed = form.name.trim();
    let name = if typed.is_empty() {
        suggested_name(&state, &draft)
    } else {
        base_name(typed)
    };
    let back = |error: &str| {
        let mut query = form_urlencoded::Serializer::new(String::new());
        query.append_pair("error", error).append_pair("name", &name);
        redirect(&format!("/data/drafts/{id}?{}", query.finish()))
    };
    if state
        .engine
        .datasets()
        .iter()
        .any(|d| d.name.eq_ignore_ascii_case(&name))
    {
        return back("name-taken");
    }
    // Each reading names a known code and a column; one per column.
    let mut read_as: Vec<(String, String)> = Vec::new();
    for (key, value) in &pairs {
        if !key.starts_with("read_as_") || value.is_empty() {
            continue;
        }
        let Some((code, column)) = value.split_once('|') else {
            return back("failed");
        };
        if beam_engine::ReadAs::parse(code).is_none() || read_as.iter().any(|(c, _)| c == column) {
            return back("failed");
        }
        read_as.push((column.to_string(), code.to_string()));
    }
    let cleaning = Cleaning {
        drop_empty_rows: form.drop_empty.as_deref() == Some("yes"),
        drop_duplicate_rows: form.drop_duplicates.as_deref() == Some("yes"),
        read_as,
        strict_dates: true,
    };
    let engine_cleaning = engine_cleaning(&cleaning);
    if let Err(e) = state
        .engine
        .add_upload_cleaned(&name, &draft.file, format_of(&draft.file), engine_cleaning)
    {
        eprintln!("draft {} not saved: {e}", draft.file);
        return back("failed");
    }
    match state.accounts.save_draft(draft.id, &name, cleaning) {
        Ok(_) => {
            state.forget_preview(&draft.file);
            redirect(&format!("/datasets/{name}"))
        }
        Err(e) => {
            let _ = state.engine.remove(&name);
            back(if matches!(e, beam_accounts::AccountError::NameTaken) {
                "name-taken"
            } else {
                "failed"
            })
        }
    }
}

struct SaveForm {
    csrf: String,
    name: String,
    drop_empty: Option<String>,
    drop_duplicates: Option<String>,
}

#[derive(Deserialize)]
pub struct CsrfForm {
    pub csrf: String,
}

pub async fn discard(
    State(state): App,
    Path(id): Path<i64>,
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
    let draft = match owned_draft(&state, &signed, id) {
        Ok(draft) => draft,
        Err(response) => return response,
    };
    remove_draft(&state.engine, &state.accounts, &draft);
    state.forget_preview(&draft.file);
    redirect("/?ok=discarded")
}

pub(crate) fn remove_draft(engine: &Engine, accounts: &Store, draft: &Draft) {
    if let Some(dir) = engine.upload_dir() {
        if let Err(e) = std::fs::remove_file(dir.join(&draft.file)) {
            eprintln!("could not remove {}: {e}", draft.file);
        }
    }
    let _ = accounts.delete_draft(draft.id);
}

/// Deletes drafts nobody saved or discarded within `days` days, files included.
pub fn remove_expired_drafts(engine: &Engine, accounts: &Store, days: u32) {
    for draft in accounts.expired_drafts(days).unwrap_or_default() {
        remove_draft(engine, accounts, &draft);
    }
}
