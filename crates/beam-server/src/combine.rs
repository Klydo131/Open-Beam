//! Combining two datasets in the browser, without SQL.
//!
//! Two ways, named for what people do in a spreadsheet: *look up* columns
//! from another dataset by a matching value, or *stack* the rows of one
//! under the other's. Before anything is made the page says what would
//! happen: how many rows find a match, which values stand for several rows,
//! which columns line up.
//!
//! The result is a copy that starts as a private draft, reviewed and saved
//! like any file someone adds. So it holds nothing its maker could not
//! already download, and nobody else sees it until its maker shares it.

use crate::app::AppState;
use crate::catalog;
use crate::chart::format_number;
use crate::feed;
use crate::model::{figures, same_kind};
use crate::uploads::{store_draft, Kind};
use crate::web::{check_csrf, layout, page, redirect, require_signed_in};
use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use beam_accounts::Account;
use beam_engine::{Dataset, EngineError, Stacked, ROW_KEY};
use beam_odata::{EdmType, EntitySet, Property};
use maud::{html, Markup};
use std::collections::HashMap;
use std::sync::Arc;

type App = State<Arc<AppState>>;
type Choices = HashMap<String, String>;

/// Repeated values and columns listed on the page.
const LISTED: usize = 12;

const LOOKUP: &str = "lookup";
const STACK: &str = "stack";

/// Two datasets the person may read, and how to combine them.
struct Pair {
    first: EntitySet,
    second: EntitySet,
    stack: bool,
}

/// What a lookup matches: a column of the first dataset, and the one of the
/// second that holds the same values.
struct Match {
    column: Property,
    key: Property,
}

fn chosen<'a>(choices: &'a Choices, key: &str) -> &'a str {
    choices.get(key).map_or("", String::as_str)
}

/// The datasets chosen, `None` before any are. Every step reads them again,
/// so access that ended meanwhile ends here too.
fn pair(state: &AppState, account: &Account, choices: &Choices) -> Result<Option<Pair>, String> {
    let (first, second) = (chosen(choices, "first"), chosen(choices, "second"));
    if first.is_empty() && second.is_empty() {
        return Ok(None);
    }
    let find = |name: &str| {
        catalog::find(state, account, name)
            .map(|entry| entry.set)
            .ok_or("Choose two datasets from the lists.")
    };
    let pair = Pair {
        first: find(first)?,
        second: find(second)?,
        stack: match chosen(choices, "how") {
            LOOKUP => false,
            STACK => true,
            _ => return Err("Choose how to combine them.".into()),
        },
    };
    if pair.first.name == pair.second.name {
        return Err("Choose two different datasets.".into());
    }
    Ok(Some(pair))
}

fn columns(set: &EntitySet) -> impl Iterator<Item = &Property> {
    set.properties.iter().filter(|p| p.name != ROW_KEY)
}

/// The columns to match by, `None` before any are chosen.
fn matched(pair: &Pair, choices: &Choices) -> Result<Option<Match>, String> {
    let (column, key) = (chosen(choices, "column"), chosen(choices, "key"));
    if column.is_empty() && key.is_empty() {
        return Ok(None);
    }
    let find = |set: &EntitySet, name: &str| {
        columns(set)
            .find(|p| p.name == name)
            .cloned()
            .ok_or(format!("Choose a column of {}.", set.name))
    };
    let found = Match {
        column: find(&pair.first, column)?,
        key: find(&pair.second, key)?,
    };
    if !same_kind(found.column.edm, found.key.edm) {
        return Err(format!(
            "{} in {} and {} in {} hold different kinds of value, such as numbers and text, so no row could match. Choose two columns of the same kind.",
            found.column.name, pair.first.name, found.key.name, pair.second.name
        ));
    }
    Ok(Some(found))
}

/// Columns likely to match: the first with the same name and kind on both
/// sides, preferring the second dataset's own key.
fn suggested(pair: &Pair) -> Option<(&str, &str)> {
    let alike = |key: &&Property| {
        columns(&pair.first).find(|c| c.name.eq_ignore_ascii_case(&key.name) && same_kind(c.edm, key.edm))
    };
    let key = columns(&pair.second)
        .filter(|k| k.name == pair.second.key)
        .chain(columns(&pair.second))
        .find(|k| alike(k).is_some())?;
    Some((alike(&key)?.name.as_str(), key.name.as_str()))
}

/// What a lookup would do, counted over every row.
struct Counted {
    rows: f64,
    found: f64,
    missing: f64,
    empty: f64,
    /// Values of the key that stand for several rows, with how many.
    repeated: f64,
    examples: Vec<(String, f64)>,
}

async fn count(state: &Arc<AppState>, pair: &Pair, by: &Match) -> Option<Counted> {
    let (first, second) = (&pair.first, &pair.second);
    let (column, key) = (by.column.name.as_str(), by.key.name.as_str());
    let [found, missing] = figures(state, beam_odata::plan_link_check(first, column, second, key).ok()).await?;
    let [rows, _, empty] = figures(state, beam_odata::plan_key_check(first, column).ok()).await?;
    let [repeated, _] = figures(state, beam_odata::plan_repeats(second, &[key], None).ok()).await?;
    let mut examples = Vec::new();
    if repeated > 0.0 {
        let planned = beam_odata::plan_repeated_values(second, key, LISTED).ok()?;
        for row in feed::run(state, planned.sql, &planned.params, 2).await.ok()? {
            examples.push((row[0].as_str()?.to_string(), row[1].as_f64()?));
        }
    }
    Some(Counted {
        rows,
        found,
        missing,
        empty,
        repeated,
        examples,
    })
}

fn names(columns: &[&Stacked]) -> String {
    let mut text: Vec<&str> = columns.iter().take(LISTED).map(|c| c.name.as_str()).collect();
    let more = format!("{} more", columns.len().saturating_sub(LISTED));
    if columns.len() > LISTED {
        text.push(&more);
    }
    text.join(", ")
}

/// How the columns line up when stacked, or why stacking makes no sense.
fn stack_report(pair: &Pair, columns: &[Stacked]) -> Result<Markup, String> {
    let (first, second) = (&pair.first.name, &pair.second.name);
    let pick = |want: fn(&Stacked) -> bool| columns.iter().filter(|c| want(c)).collect::<Vec<_>>();
    let both = pick(|c| c.first.is_some() && c.second.is_some());
    let only_first = pick(|c| c.second.is_none());
    let only_second = pick(|c| c.first.is_none());
    let as_text = pick(Stacked::as_text);
    if both.is_empty() {
        return Err(format!(
            "{first} and {second} have no column names in common, so their rows cannot share columns. Look up columns instead, or rename the columns in one file."
        ));
    }
    Ok(html! {
        p { "Columns with the same name go together: " strong { (names(&both)) } "." }
        @for (only, owner, other) in [(&only_first, first, second), (&only_second, second, first)] {
            @if !only.is_empty() {
                div.finding { p { "Only in " (owner) ": " strong { (names(only)) } ". Rows from " (other) " leave these empty." } }
            }
        }
        @if !as_text.is_empty() {
            div.finding { p { "Different kinds of value: " strong { (names(&as_text)) } ". Kept as text, so nothing is lost." } }
        }
        p.hint { "If the same record is in both, the next page counts the repeated rows and offers to keep one of each." }
    })
}

fn lookup_report(pair: &Pair, by: &Match, counted: &Counted) -> Markup {
    let (first, second) = (&pair.first.name, &pair.second.name);
    let all = counted.found == counted.rows;
    html! {
        div.stats {
            div { strong { (format_number(counted.rows)) } span { "rows in " (first) ", all kept" } }
            div class=(if all { "good" } else { "warn" }) { strong { (format_number(counted.found)) } span { "find a match in " (second) } }
            div { strong { (format_number(counted.missing)) } span { "have no match" } }
            @if counted.empty > 0.0 {
                div { strong { (format_number(counted.empty)) } span { "have nothing in " (by.column.name) } }
            }
        }
        @if counted.found < counted.rows {
            p { "Rows without a match are kept, with the added columns empty." @if by.column.edm == EdmType::String { " Text must match exactly, capitals and spaces included." } }
        }
        @if counted.repeated > 0.0 {
            div.finding {
                p {
                    strong { (format_number(counted.repeated)) @if counted.repeated == 1.0 { " value stands" } @else { " values stand" } " for several rows of " (second) "." }
                    " The first of those rows is used, so no row of " (first) " is counted twice. If the rows disagree, decide which is right before you rely on this:"
                }
                ul.plain {
                    @for (value, rows) in &counted.examples {
                        li { a href=(rows_with(&pair.second, &by.key, value)) { (value) } ", " (format_number(*rows)) " rows" }
                    }
                }
            }
        }
        p { "Added columns are named after " (second) ", such as " code { (second) "_" (by.key.name) } "." }
    }
}

fn rows_with(set: &EntitySet, key: &Property, value: &str) -> String {
    let mut link = form_urlencoded::Serializer::new(String::new());
    link.append_pair("column", &key.name)
        .append_pair("op", "eq")
        .append_pair("value", value);
    format!("/datasets/{}?{}", set.name, link.finish())
}

fn select(id: &str, label: &str, options: &[&str], picked: &str) -> Markup {
    html! {
        label for=(id) { (label) }
        select id=(id) name=(id) required {
            option value="" { "Choose…" }
            @for option in options { option value=(option) selected[*option == picked] { (option) } }
        }
    }
}

/// The page, at whichever step `choices` have reached.
async fn show(
    state: &Arc<AppState>,
    signed: &crate::auth::Signed,
    choices: &Choices,
    refused: Option<&str>,
) -> Response {
    let account = &signed.session.account;
    let mut problem = refused.map(str::to_string);
    let mut note = |error: String| {
        problem.get_or_insert(error);
    };
    let pair = pair(state, account, choices).unwrap_or_else(|error| {
        note(error);
        None
    });
    let by = match &pair {
        Some(pair) if !pair.stack => matched(pair, choices).unwrap_or_else(|error| {
            note(error);
            None
        }),
        _ => None,
    };
    // What would happen, and the fields that make it so.
    let mut ready = None;
    if let Some(pair) = &pair {
        if pair.stack {
            if let (Some(a), Some(b)) = datasets(state, pair) {
                match stack_report(pair, &beam_engine::stacked(&a, &b)) {
                    Ok(report) => ready = Some(report),
                    Err(error) => note(error),
                }
            }
        } else if let Some(by) = &by {
            match count(state, pair, by).await {
                Some(counted) => ready = Some(lookup_report(pair, by, &counted)),
                None => note("The rows could not be counted just now. Try again in a moment.".into()),
            }
        }
    }

    let all: Vec<String> = catalog::visible(state, account)
        .into_iter()
        .map(|e| e.set.name)
        .collect();
    let all: Vec<&str> = all.iter().map(String::as_str).collect();
    let carried = |keys: &[&'static str]| {
        html! { @for key in keys { input type="hidden" name=(key) value=(chosen(choices, key)); } }
    };
    let (status, how) = (
        if refused.is_some() {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::OK
        },
        chosen(choices, "how"),
    );
    let body = html! {
        p.crumbs { a href="/" { "Datasets" } " / " a href="/data/new" { "Add data" } " / Combine" }
        h1 { "Combine two datasets" }
        p.lead { "Make one table from two. Nothing is made until you have seen what would happen." }
        @if let Some(problem) = &problem { p.notice.error role="alert" { (problem) } }
        @if state.engine.upload_dir().is_none() {
            p.notice { "Adding data is turned off on this server, so datasets cannot be combined here." }
        } @else if all.len() < 2 {
            section.panel.narrow {
                p { "You need two datasets to combine." }
                a.button href="/data/new" { "Add data" }
            }
        } @else {
            (crate::learn::spot("combine", "choose how to combine and the two datasets, then Continue."))
            form.panel.narrow method="get" action="/data/combine" {
                h2 { "1. Choose" }
                fieldset {
                    legend { "How" }
                    label.choice {
                        input type="radio" name="how" value=(LOOKUP) required checked[how != STACK];
                        span { strong { "Look up columns" } br; "Keep every row of the first and add the matching row of the second, as VLOOKUP does." }
                    }
                    label.choice {
                        input type="radio" name="how" value=(STACK) checked[how == STACK];
                        span { strong { "Stack rows" } br; "Put the rows of the second under the first, for files with the same columns, such as one a month." }
                    }
                }
                (select("first", "First dataset", &all, chosen(choices, "first")))
                (select("second", "Second dataset", &all, chosen(choices, "second")))
                div.actions { button.quiet[pair.is_some()] type="submit" { "Continue" } }
            }
            @if let Some(pair) = pair.as_ref().filter(|p| !p.stack) {
                @let (column, key) = match &by {
                    Some(by) => (by.column.name.as_str(), by.key.name.as_str()),
                    None => suggested(pair).unwrap_or_default(),
                };
                form.panel.narrow method="get" action="/data/combine" {
                    (carried(&["how", "first", "second"]))
                    h2 { "2. Match" }
                    p { "Which columns hold the same thing, such as a customer number?" }
                    (select("column", &format!("Column of {}", pair.first.name), &columns(&pair.first).map(|p| p.name.as_str()).collect::<Vec<_>>(), column))
                    (select("key", &format!("Column of {}", pair.second.name), &columns(&pair.second).map(|p| p.name.as_str()).collect::<Vec<_>>(), key))
                    div.actions { button.quiet[ready.is_some()] type="submit" { "Check the match" } }
                }
            }
            @if let Some(report) = &ready {
                form.panel method="post" action="/data/combine" {
                    h2 { "What would happen" }
                    (report)
                    input type="hidden" name="csrf" value=(signed.session.csrf);
                    (carried(&["how", "first", "second", "column", "key"]))
                    p.hint { "You get a copy to review and name, which only you can see until you share it. It does not change when the two datasets do. Its description will name them; you can edit that." }
                    div.actions { button type="submit" { "Combine and review" } }
                }
            }
        }
    };
    page(status, layout("Combine two datasets", Some(signed), body))
}

fn datasets(state: &AppState, pair: &Pair) -> (Option<Dataset>, Option<Dataset>) {
    (
        state.engine.dataset(&pair.first.name),
        state.engine.dataset(&pair.second.name),
    )
}

pub async fn form(State(state): App, Query(choices): Query<Choices>, headers: HeaderMap) -> Response {
    match require_signed_in(&state, &headers) {
        Ok(signed) => show(&state, &signed, &choices, None).await,
        Err(response) => response,
    }
}

pub async fn combine(State(state): App, headers: HeaderMap, Form(choices): Form<Choices>) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, chosen(&choices, "csrf")) {
        return response;
    }
    match make(&state, &signed.session.account, &choices).await {
        Ok(draft) => redirect(&format!("/data/drafts/{draft}")),
        Err(problem) => show(&state, &signed, &choices, Some(&problem)).await,
    }
}

/// Makes the combined table and stores it as a draft; returns the draft's id.
async fn make(state: &Arc<AppState>, account: &Account, choices: &Choices) -> Result<i64, String> {
    let pair = pair(state, account, choices)?.ok_or("Choose two datasets from the lists.")?;
    let (Some(first), Some(second)) = datasets(state, &pair) else {
        return Err("One of those datasets is no longer there.".into());
    };
    let by = if pair.stack {
        stack_report(&pair, &beam_engine::stacked(&first, &second))?;
        None
    } else {
        Some(matched(&pair, choices)?.ok_or("Choose the columns to match.")?)
    };
    let (a, b) = (&first.name, &second.name);
    let (title, how) = match &by {
        Some(by) => (
            format!("{a} with {b}"),
            format!(
                "Every row of {a}, with the columns of {b} where {} equals its {}.",
                by.column.name, by.key.name
            ),
        ),
        None => (
            format!("{a} and {b}"),
            format!("The rows of {a}, then the rows of {b}."),
        ),
    };
    let origin = format!("{how} A copy: it does not change when they do.");
    let (worker, owner) = (state.clone(), account.id);
    tokio::task::spawn_blocking(move || {
        let made = match &by {
            Some(by) => worker
                .engine
                .lookup_to_parquet(&first, &by.column.name, &second, &by.key.name, &second.name),
            None => worker.engine.stack_to_parquet(&first, &second),
        };
        let bytes = made.map_err(|e| match e {
            EngineError::InvalidQuery { reason, .. } => format!("{reason}. Rename that column and try again."),
            EngineError::TimedOut => {
                "Combining them took longer than the time limit. Try smaller datasets, or ask an administrator to raise query_timeout_seconds.".into()
            }
            EngineError::Busy => "Open Beam is busy with other work. Try again in a moment.".into(),
            e => {
                eprintln!("datasets not combined: {e}");
                "Those datasets could not be combined. They may be too large for this server.".into()
            }
        })?;
        if bytes.len() > worker.max_upload_bytes {
            return Err("The combined table is larger than a file may be on this server.".into());
        }
        store_draft(&worker, owner, &title, Kind::Parquet, &bytes, Some(&origin)).map_err(str::to_string)
    })
    .await
    .unwrap_or_else(|_| Err("Those datasets could not be combined. Please try again.".into()))
}
