//! Checking two lists against each other in the browser: an invoice against
//! agreed prices, what arrived against what was ordered, a count against the
//! system.
//!
//! The page does what people do by hand with VLOOKUP and a calculator, and
//! shows its working: which items differ, and how those differences add up
//! to the difference between the two totals. Deciding what each one means
//! stays with the person. A check is described by its address, so it can be
//! saved and opened again on newer data; every step reads the datasets the
//! person may see at that moment.

use crate::app::AppState;
use crate::catalog;
use crate::chart::format_number;
use crate::export::{self, About, Kind, EXPORT_LIMIT};
use crate::feed::{self, QueryFailure};
use crate::web::{check_csrf, layout, message_page, notice, page, redirect, require_signed_in};
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use beam_accounts::{Account, AccountError, SavedView, MAX_VIEW_NAME_CHARS};
use beam_odata::{plan_check, Allowance, Check, EdmType, EntitySet, Outcome, Property, Side};
use beam_odata::{ALIKE_WIDTH, ITEM_WIDTH, TOTALS};
use maud::{html, Markup};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

type App = State<Arc<AppState>>;
type Choices = HashMap<String, String>;

/// Items listed on the page; a download holds them all.
const LISTED: u64 = 100;
/// Pairs of items listed as probably the same.
const PAIRS: u64 = 12;
/// Saved checks are kept with saved views, under this in place of a
/// dataset's name. No dataset can have it.
const SAVED_UNDER: &str = "";

const PROBLEMS: [Outcome; 3] = [Outcome::Different, Outcome::OnlyFirst, Outcome::OnlySecond];

/// A check fully chosen, with names as the datasets spell them.
struct Chosen {
    first: EntitySet,
    second: EntitySet,
    items: (String, String),
    amounts: Option<(String, String)>,
    /// As typed: `5` or `2%`.
    allow: String,
    allowance: Allowance,
}

/// How far the choices have come.
enum Step {
    Start,
    Lists(EntitySet, EntitySet),
    Ready(Box<Chosen>),
}

fn chosen<'a>(choices: &'a Choices, key: &str) -> &'a str {
    choices.get(key).map_or("", |v| v.trim())
}

/// `5` or `2%`; empty is none.
fn allowance(text: &str) -> Option<Allowance> {
    let number = |text: &str| {
        let value: f64 = text.trim().replace(',', "").parse().ok()?;
        (value.is_finite() && value >= 0.0).then_some(value)
    };
    match text.strip_suffix('%') {
        _ if text.is_empty() => Some(Allowance::Amount(0.0)),
        Some(share) => Some(Allowance::Share(number(share)? / 100.0)),
        None => Some(Allowance::Amount(number(text)?)),
    }
}

fn is_number(edm: EdmType) -> bool {
    matches!(
        edm,
        EdmType::Int32 | EdmType::Int64 | EdmType::Double | EdmType::Decimal { .. }
    )
}

/// How far the choices get, and what is wrong with them if they stop short.
fn read(state: &AppState, account: &Account, choices: &Choices) -> (Step, Option<&'static str>) {
    let (first, second) = (chosen(choices, "first"), chosen(choices, "second"));
    if first.is_empty() && second.is_empty() {
        return (Step::Start, None);
    }
    let find = |name: &str| catalog::find(state, account, name).map(|entry| entry.set);
    let (Some(first), Some(second)) = (find(first), find(second)) else {
        return (Step::Start, Some("Choose two datasets from the lists."));
    };
    if first.name == second.name {
        return (Step::Start, Some("Choose two different datasets."));
    }
    let names = ["first_item", "second_item", "first_amount", "second_amount"].map(|key| chosen(choices, key));
    if names.iter().all(|name| name.is_empty()) {
        return (Step::Lists(first, second), None);
    }
    let column = |set: &EntitySet, name: &str| set.property(name).map(|p| (p.name.clone(), p.edm));
    let (Some(first_item), Some(second_item)) = (column(&first, names[0]), column(&second, names[1])) else {
        let why = "Choose the column that names the item in each list.";
        return (Step::Lists(first, second), Some(why));
    };
    let amounts = match (names[2], names[3]) {
        ("", "") => None,
        (a, b) => match (column(&first, a), column(&second, b)) {
            (Some(a), Some(b)) if is_number(a.1) && is_number(b.1) => Some((a.0, b.0)),
            _ => {
                let why = "Choose the amount to compare in both lists, or in neither.";
                return (Step::Lists(first, second), Some(why));
            }
        },
    };
    let allow = chosen(choices, "allow").to_string();
    let Some(allowance) = allowance(&allow) else {
        let why = "The difference to allow is a number such as 5, or a share such as 2%.";
        return (Step::Lists(first, second), Some(why));
    };
    let check = Chosen {
        first,
        second,
        items: (first_item.0, second_item.0),
        amounts,
        allow,
        allowance,
    };
    (Step::Ready(Box::new(check)), None)
}

impl Chosen {
    fn plan(&self) -> Option<Check> {
        let side = |set, item, amount| Side { set, item, amount };
        let (a, b) = match &self.amounts {
            Some((a, b)) => (Some(a.as_str()), Some(b.as_str())),
            None => (None, None),
        };
        plan_check(
            side(&self.first, &self.items.0, a),
            side(&self.second, &self.items.1, b),
            self.allowance,
        )
        .ok()
    }

    /// The check as an address, always written the same way.
    fn settings(&self) -> String {
        let (a, b) = self.amounts.clone().unwrap_or_default();
        let mut out = form_urlencoded::Serializer::new(String::new());
        for (key, value) in [
            ("first", &self.first.name),
            ("second", &self.second.name),
            ("first_item", &self.items.0),
            ("second_item", &self.items.1),
            ("first_amount", &a),
            ("second_amount", &b),
            ("allow", &self.allow),
        ] {
            if !value.is_empty() {
                out.append_pair(key, value);
            }
        }
        out.finish()
    }

    fn words(&self, outcome: Outcome) -> String {
        match outcome {
            Outcome::Different => "Different".into(),
            Outcome::OnlyFirst => format!("Only in {}", self.first.name),
            Outcome::OnlySecond => format!("Only in {}", self.second.name),
            Outcome::Agree => "Agree".into(),
        }
    }

    /// What was compared, for whoever reads a copy of the result.
    fn described(&self) -> String {
        let (a, b) = (&self.first.name, &self.second.name);
        let mut text = format!(
            "{a} checked against {b}, matching {} with {}",
            self.items.0, self.items.1
        );
        if let Some((x, y)) = &self.amounts {
            text.push_str(&format!(" and comparing {x} with {y}"));
            if !self.allow.is_empty() {
                text.push_str(&format!(", allowing a difference of {}", self.allow));
            }
        }
        text
    }
}

struct Item {
    name: Option<String>,
    outcome: Outcome,
    rows: [f64; 2],
    amounts: [Option<f64>; 2],
    difference: f64,
    /// The value exactly as each list holds it, when it holds only one.
    raw: [Option<String>; 2],
}

fn item(row: Vec<Value>) -> Option<Item> {
    let text = |i: usize| row[i].as_str().map(str::to_string);
    let number = |i: usize| row[i].as_f64();
    Some(Item {
        name: text(0),
        outcome: Outcome::parse(row[1].as_str()?)?,
        rows: [number(2)?, number(3)?],
        amounts: [number(4), number(5)],
        difference: number(6)?,
        raw: [text(7), text(8)],
    })
}

struct Found {
    totals: [f64; TOTALS],
    items: Vec<Item>,
    alike: Vec<(String, String)>,
}

fn failed(failure: QueryFailure) -> &'static str {
    match failure {
        QueryFailure::TimedOut => feed::TOO_LONG,
        _ => "The lists could not be compared just now. Try again in a moment.",
    }
}

async fn items(
    state: &Arc<AppState>,
    plan: &Check,
    outcomes: &[Outcome],
    limit: u64,
) -> Result<Vec<Item>, QueryFailure> {
    let rows = feed::run(state, plan.items(outcomes, limit), &plan.params, ITEM_WIDTH).await?;
    Ok(rows.into_iter().filter_map(item).collect())
}

async fn answer(state: &Arc<AppState>, plan: &Check, outcomes: &[Outcome]) -> Result<Found, QueryFailure> {
    let rows = feed::run(state, plan.totals(), &plan.params, TOTALS).await?;
    let mut totals = [0.0; TOTALS];
    for (slot, value) in totals.iter_mut().zip(rows.first().ok_or(QueryFailure::Internal)?) {
        *slot = value.as_f64().ok_or(QueryFailure::Rejected)?;
    }
    let alike = if totals[1] > 0.0 && totals[2] > 0.0 {
        feed::run(state, plan.alike(PAIRS), &plan.params, ALIKE_WIDTH)
            .await?
            .iter()
            .filter_map(|row| Some((row[0].as_str()?.to_string(), row[1].as_str()?.to_string())))
            .collect()
    } else {
        Vec::new()
    };
    Ok(Found {
        totals,
        items: items(state, plan, outcomes, LISTED).await?,
        alike,
    })
}

/// A difference with its sign, or a dash for none.
pub fn signed_number(value: f64) -> String {
    match format_number(value) {
        zero if zero == "0" => "–".into(),
        text if text.starts_with('-') => text.replacen('-', "−", 1),
        text => format!("+{text}"),
    }
}

fn rows_of(set: &EntitySet, column: &str, value: &str) -> String {
    let mut link = form_urlencoded::Serializer::new(String::new());
    link.append_pair("column", column)
        .append_pair("op", "eq")
        .append_pair("value", value);
    format!("/datasets/{}?{}", set.name, link.finish())
}

fn result(check: &Chosen, found: &Found, shown: Option<Outcome>) -> Markup {
    let [different, only_first, only_second, agree, total_first, gone, added, moved, allowed, total_second, many_first, many_second, blank_first, blank_second] =
        found.totals;
    let (first, second) = (&check.first.name, &check.second.name);
    let settings = check.settings();
    let count = |o: Outcome| match o {
        Outcome::Different => different,
        Outcome::OnlyFirst => only_first,
        Outcome::OnlySecond => only_second,
        Outcome::Agree => agree,
    };
    let problems = different + only_first + only_second;
    let listed = shown.map_or(problems, count);
    let amounts = check.amounts.is_some();
    html! {
        section #result {
            h2.section { "Result" }
            div.stats {
                div.good[agree > 0.0] { strong { (format_number(agree)) } span { "agree" } }
                @if amounts { div.warn[different > 0.0] { strong { (format_number(different)) } span { "different" } } }
                div.warn[only_first > 0.0] { strong { (format_number(only_first)) } span { "only in " (first) } }
                div.warn[only_second > 0.0] { strong { (format_number(only_second)) } span { "only in " (second) } }
            }
            @if problems == 0.0 {
                p.notice.ok role="status" { "The two lists agree on every item." }
            } @else if agree + different == 0.0 {
                div.finding { p { "No item is in both lists. Check that " strong { (check.items.0) } " and " strong { (check.items.1) } " name the same thing." } }
            }
            @if !found.alike.is_empty() {
                div.finding {
                    p { strong { "Probably the same, written differently." } " They count as missing until the spelling is corrected in one of the lists:" }
                    ul.plain { @for (a, b) in &found.alike { li { (a) " in " (first) ", " (b) " in " (second) } } }
                }
            }
            @for (name, many, blank, column) in [(first, many_first, blank_first, &check.items.0), (second, many_second, blank_second, &check.items.1)] {
                @if many > 0.0 && amounts { p.hint { (format_number(many)) @if many == 1.0 { " item is" } @else { " items are" } " on several rows of " (name) "; the amounts were added up." } }
                @if blank > 0.0 { p.hint { (format_number(blank)) @if blank == 1.0 { " row" } @else { " rows" } " of " (name) @if blank == 1.0 { " has" } @else { " have" } " nothing in " (column) " and cannot be matched." } }
            }
        }
        @if amounts && problems > 0.0 {
            section {
                h2.section { "Why the totals differ" }
                div.tablewrap tabindex="0" role="region" aria-label="Why the totals differ" {
                    table {
                        tbody {
                            tr { th scope="row" { "Total of " (first) } td.num { (format_number(total_first)) } }
                            @if gone != 0.0 { tr { th scope="row" { "Only in " (first) } td.num { (signed_number(-gone)) } } }
                            @if added != 0.0 { tr { th scope="row" { "Only in " (second) } td.num { (signed_number(added)) } } }
                            @if different > 0.0 { tr { th scope="row" { "Different amounts" } td.num { (signed_number(moved)) } } }
                            @if format_number(allowed) != "0" { tr { th scope="row" { "Small differences you allow" } td.num { (signed_number(allowed)) } } }
                            tr { th scope="row" { "Total of " (second) } td.num { strong { (format_number(total_second)) } } }
                        }
                    }
                }
            }
        }
        section {
            h2.section { "Items" }
            nav.saved-views aria-label="Which items to show" {
                a.quiet href={ "/check?" (settings) "#result" } aria-current=[shown.is_none().then_some("true")] { "To look into (" (format_number(problems)) ")" }
                @for outcome in Outcome::ALL.into_iter().filter(|o| count(*o) > 0.0) {
                    a.quiet href={ "/check?" (settings) "&show=" (outcome.code()) "#result" } aria-current=[(shown == Some(outcome)).then_some("true")] { (check.words(outcome)) " (" (format_number(count(outcome))) ")" }
                }
            }
            @if found.items.is_empty() {
                p.hint { "None." }
            } @else {
                @if listed > LISTED as f64 {
                    p.hint { "The first " (LISTED) @if amounts { ", largest difference first" } ". The download has them all." }
                }
                div.tablewrap tabindex="0" role="region" aria-label="Items" {
                    table {
                        thead { tr {
                            th scope="col" { "Item" } th scope="col" { "Result" }
                            @if amounts {
                                th.num scope="col" { (first) } th.num scope="col" { (second) } th.num scope="col" { "Difference" }
                            } @else {
                                th.num scope="col" { "Rows in " (first) } th.num scope="col" { "Rows in " (second) }
                            }
                        } }
                        tbody { @for item in &found.items { tr {
                            th scope="row" { @match &item.name { Some(name) => (crate::chart::shorten(name, 60)), None => span.muted { "empty" } } }
                            td { (check.words(item.outcome)) }
                            @for (i, (set, column)) in [(&check.first, &check.items.0), (&check.second, &check.items.1)].into_iter().enumerate() {
                                td.num { (cell(item, i, amounts, set, column)) }
                            }
                            @if amounts { td.num { strong { (signed_number(item.difference)) } } }
                        } } }
                    }
                }
            }
            div.actions {
                a.button.quiet href={ "/check/excel?" (settings) } { "Download Excel" }
                a.button.quiet href={ "/check/csv?" (settings) } { "Download CSV" }
            }
            p.hint { "Downloads hold every item that does not agree, to work through or send on." @if amounts { " A difference is " (second) " less " (first) "." } }
        }
    }
}

/// One list's side of an item: the amount, or how many rows, leading to
/// those rows.
fn cell(item: &Item, side: usize, amounts: bool, set: &EntitySet, column: &str) -> Markup {
    let rows = item.rows[side];
    let text = match item.amounts[side] {
        _ if rows == 0.0 => return html! { span.muted { "–" } },
        Some(amount) => format_number(amount),
        None if amounts => "empty".into(),
        None => format_number(rows),
    };
    html! {
        @match &item.raw[side] {
            Some(raw) => a href=(rows_of(set, column, raw)) { (text) },
            None => (text),
        }
        @if amounts && rows > 1.0 { br; span.muted { "in " (format_number(rows)) " rows" } }
    }
}

fn select(id: &str, label: &str, options: &[&str], picked: &str, empty: &str, required: bool) -> Markup {
    html! {
        label for=(id) { (label) }
        select id=(id) name=(id) required[required] {
            option value="" { (empty) }
            @for option in options { option value=(option) selected[*option == picked] { (option) } }
        }
    }
}

/// The first column fit for the purpose with the same name in both lists,
/// other than `not`.
fn alike<'a>(
    first: &'a EntitySet,
    second: &'a EntitySet,
    fits: fn(&&Property) -> bool,
    not: &str,
) -> Option<(&'a str, &'a str)> {
    first.properties.iter().filter(fits).find_map(|p| {
        let other = second
            .properties
            .iter()
            .filter(fits)
            .find(|o| o.name.eq_ignore_ascii_case(&p.name))?;
        (p.name != not && p.name != beam_engine::ROW_KEY).then_some((p.name.as_str(), other.name.as_str()))
    })
}

fn columns_form(first: &EntitySet, second: &EntitySet, choices: &Choices, again: bool) -> Markup {
    let all = |set: &EntitySet, numbers: bool| -> Vec<String> {
        set.properties
            .iter()
            .filter(|p| p.name != beam_engine::ROW_KEY && (!numbers || is_number(p.edm)))
            .map(|p| p.name.clone())
            .collect()
    };
    let picked = |key: &str, otherwise: &str| match choices.get(key) {
        Some(value) => value.clone(),
        None => otherwise.to_string(),
    };
    let item = alike(first, second, |p| matches!(p.edm, EdmType::String), "")
        .or_else(|| alike(first, second, |p| !matches!(p.edm, EdmType::Boolean), ""))
        .unwrap_or_default();
    let item = (picked("first_item", item.0), picked("second_item", item.1));
    // Named alike, or the only number either list has.
    let only = |set: &EntitySet, item: &str| {
        let mut names = all(set, true);
        names.retain(|name| name != item);
        (names.len() == 1).then(|| names.remove(0))
    };
    let amount = alike(first, second, |p| is_number(p.edm), &item.0)
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .or_else(|| only(first, &item.0).zip(only(second, &item.1)))
        .unwrap_or_default();
    let field = |id: &str, set: &EntitySet, numbers: bool, value: &str| {
        let names = all(set, numbers);
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let empty = if numbers {
            "Nothing, only which items are there"
        } else {
            "Choose…"
        };
        select(id, &format!("In {}", set.name), &names, value, empty, !numbers)
    };
    html! {
        form.panel.narrow method="get" action="/check#result" {
            input type="hidden" name="first" value=(first.name);
            input type="hidden" name="second" value=(second.name);
            h2 { "2. Match" }
            fieldset {
                legend { "What names the item, such as an order or part number?" }
                (field("first_item", first, false, &item.0))
                (field("second_item", second, false, &item.1))
            }
            fieldset {
                legend { "What should be equal, such as a quantity or an amount?" }
                (field("first_amount", first, true, &picked("first_amount", &amount.0)))
                (field("second_amount", second, true, &picked("second_amount", &amount.1)))
            }
            label for="allow" { "Difference to allow (optional)" }
            input #allow name="allow" value=(picked("allow", "")) inputmode="text" maxlength="20" autocomplete="off" aria-describedby="allow-hint";
            p.hint #allow-hint { "An amount such as 5, or a share such as 2%." }
            div.actions { button.quiet[again] type="submit" { "Check" } }
        }
    }
}

fn saved_list(saved: &[SavedView], here: &str) -> Markup {
    html! {
        @if !saved.is_empty() {
            nav.saved-views aria-label="Your saved checks" {
                span { "Your checks" }
                @for view in saved {
                    a.quiet href={ "/check?" (view.settings) } aria-current=[(view.settings == here).then_some("true")] { (view.name) }
                }
            }
        }
    }
}

fn save_or_remove(saved: &[SavedView], here: &str, csrf: &str) -> Markup {
    html! {
        @if let Some(view) = saved.iter().find(|view| view.settings == here) {
            form.filter method="post" action={ "/check/" (view.id) "/remove" } {
                input type="hidden" name="csrf" value=(csrf);
                span { "This is your saved check " strong { (view.name) } "." }
                button.quiet type="submit" { "Remove this check" }
            }
        } @else {
            form.filter method="post" action="/check/save" {
                input type="hidden" name="csrf" value=(csrf);
                input type="hidden" name="settings" value=(here);
                label for="check-name" { "Save this check as" }
                input #check-name name="name" required maxlength=(MAX_VIEW_NAME_CHARS) autocomplete="off" aria-describedby="check-hint";
                button.quiet type="submit" { "Save check" }
                span.hint #check-hint { "Only you see it. Opening it checks the lists as they are then." }
            }
        }
    }
}

pub async fn show(State(state): App, Query(choices): Query<Choices>, headers: HeaderMap) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let account = &signed.session.account;
    let (step, mut problem) = read(&state, account, &choices);
    let mut status = if problem.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::OK
    };
    let shown = Outcome::parse(chosen(&choices, "show"));
    let mut found = None;
    if let Step::Ready(check) = &step {
        let outcomes = shown.map_or(PROBLEMS.to_vec(), |o| vec![o]);
        let answered = match check.plan() {
            Some(plan) => answer(&state, &plan, &outcomes).await,
            None => Err(QueryFailure::Rejected),
        };
        match answered {
            Ok(answered) => found = Some(answered),
            Err(failure) => {
                problem = Some(failed(failure));
                status = StatusCode::SERVICE_UNAVAILABLE;
            }
        }
    }
    let saved = state.accounts.views(account.id, SAVED_UNDER).unwrap_or_default();
    let names: Vec<String> = catalog::visible(&state, account)
        .into_iter()
        .map(|e| e.set.name)
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let (lists, here) = match &step {
        Step::Start => (None, String::new()),
        Step::Lists(first, second) => (Some((first, second)), String::new()),
        Step::Ready(check) => (Some((&check.first, &check.second)), check.settings()),
    };
    let steps = html! {
        form.panel.narrow method="get" action="/check" {
            h2 { "1. Choose the two lists" }
            (select("first", "First, such as what was agreed or ordered", &names, chosen(&choices, "first"), "Choose…", true))
            (select("second", "Second, such as what was billed or received", &names, chosen(&choices, "second"), "Choose…", true))
            div.actions { button.quiet[lists.is_some()] type="submit" { "Continue" } }
        }
        @if let Some((first, second)) = lists { (columns_form(first, second, &choices, found.is_some())) }
    };
    let body = html! {
        p.crumbs { a href="/" { "Datasets" } " / Check two lists" }
        h1 { "Check two lists" }
        p.lead { "Find what is missing or different between two lists, such as an invoice and the agreed prices, a delivery and its order, or a stock count and the system." }
        (notice(&choices))
        @if let Some(problem) = &problem { p.notice.error role="alert" { (problem) } }
        (saved_list(&saved, &here))
        (crate::learn::spot("check", "choose the two lists, then Continue."))
        @if names.len() < 2 {
            section.panel.narrow {
                p { "You need two datasets to check, one for each list." }
                a.button href="/data/new" { "Add data" }
            }
        } @else if let (Step::Ready(check), Some(found)) = (&step, &found) {
            p { strong { (check.first.name) } " against " strong { (check.second.name) } ", matching " (check.items.0) " with " (check.items.1)
                @if let Some((a, b)) = &check.amounts { ", comparing " (a) " with " (b) @if !check.allow.is_empty() { ", allowing " (check.allow) } } "." }
            (result(check, found, shown))
            (save_or_remove(&saved, &here, &signed.session.csrf))
            details.panel { summary { "Change this check" } (steps) }
        } @else {
            (steps)
        }
    };
    page(status, layout("Check two lists", Some(&signed), body))
}

pub async fn excel(state: App, choices: Query<Choices>, headers: HeaderMap) -> Response {
    download(state, choices, headers, Kind::Excel).await
}

pub async fn csv(state: App, choices: Query<Choices>, headers: HeaderMap) -> Response {
    download(state, choices, headers, Kind::Csv).await
}

async fn download(State(state): App, Query(choices): Query<Choices>, headers: HeaderMap, kind: Kind) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let refuse = |status, why: &str| message_page(status, "Nothing to download", why);
    let (Step::Ready(check), _) = read(&state, &signed.session.account, &choices) else {
        return refuse(StatusCode::BAD_REQUEST, "Choose the lists and columns to check first.");
    };
    let Some(plan) = check.plan() else {
        return refuse(StatusCode::BAD_REQUEST, "These columns cannot be checked.");
    };
    let found = match items(&state, &plan, &PROBLEMS, EXPORT_LIMIT + 1).await {
        Ok(found) => found,
        Err(failure) => return refuse(StatusCode::SERVICE_UNAVAILABLE, failed(failure)),
    };
    if found.len() as u64 > EXPORT_LIMIT {
        return refuse(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Downloads hold up to 100,000 rows, and more items than that do not agree. Check that the two columns name the same thing.",
        );
    }
    let column = |name: String, edm| Property { name, edm };
    let (first, second) = (&check.first.name, &check.second.name);
    let mut columns = vec![
        column("Item".into(), EdmType::String),
        column("Result".into(), EdmType::String),
    ];
    if check.amounts.is_some() {
        columns.extend([
            column(format!("{first} amount"), EdmType::Double),
            column(format!("{second} amount"), EdmType::Double),
            column("Difference".into(), EdmType::Double),
        ]);
    }
    columns.extend([
        column(format!("{first} rows"), EdmType::Double),
        column(format!("{second} rows"), EdmType::Double),
    ]);
    let rows: Vec<Vec<Value>> = found
        .into_iter()
        .map(|item| {
            let mut row = vec![item.name.into(), check.words(item.outcome).into()];
            if check.amounts.is_some() {
                row.extend([item.amounts[0].into(), item.amounts[1].into(), item.difference.into()]);
            }
            row.extend(item.rows.map(|n| Value::from(n as u64)));
            row
        })
        .collect();
    if kind == Kind::Excel {
        if let Some(problem) = export::excel_limit(&columns, &rows) {
            return refuse(StatusCode::BAD_REQUEST, problem);
        }
    }
    let ages: Vec<String> = [first, second]
        .into_iter()
        .filter_map(|name| {
            Some(format!(
                "{name}: {}",
                crate::fresh::readable(&crate::fresh::as_of(&state, name)?)
            ))
        })
        .collect();
    let about = About {
        dataset: format!("{first} and {second}"),
        description: Some(check.described()),
        filter: Some("items that do not agree".into()),
        sort: None,
        made_at: export::made_at(),
        as_of: (!ages.is_empty()).then(|| ages.join("; ")),
        meanings: vec![("Difference".into(), format!("{second} less {first}"))],
    };
    export::download(kind, "check", columns, rows, about).await
}

#[derive(Deserialize)]
pub struct SaveForm {
    csrf: String,
    name: String,
    settings: String,
}

pub async fn save(State(state): App, headers: HeaderMap, Form(form): Form<SaveForm>) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    let account = &signed.session.account;
    // Written again by our own code, so only a check that works is kept.
    let choices: Choices = form_urlencoded::parse(form.settings.as_bytes()).into_owned().collect();
    let (Step::Ready(check), _) = read(&state, account, &choices) else {
        return redirect("/check?error=check");
    };
    let settings = check.settings();
    let outcome = match state.accounts.save_view(account.id, SAVED_UNDER, &form.name, &settings) {
        Ok(()) => "ok=check-saved",
        Err(AccountError::InvalidText) => "error=check",
        Err(AccountError::TooMany(_)) => "error=checks-full",
        Err(_) => "error=failed",
    };
    redirect(&format!("/check?{settings}&{outcome}"))
}

#[derive(Deserialize)]
pub struct RemoveForm {
    csrf: String,
}

pub async fn remove(
    State(state): App,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<RemoveForm>,
) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    redirect(
        match state.accounts.remove_view(signed.session.account.id, SAVED_UNDER, id) {
            Ok(()) => "/check?ok=check-removed",
            Err(_) => "/check?error=failed",
        },
    )
}
