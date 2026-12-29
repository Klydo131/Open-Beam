//! The Table view of a dataset, and the choices it shares with exports.
//!
//! A view is described entirely by its address (`?sort=…&column=…`), so it can
//! be bookmarked, shared with a colleague, downloaded, or turned into the
//! feed address that Excel and Power BI use, and all four agree.

use crate::app::AppState;
use crate::auth::Signed;
use crate::catalog::{self, Entry};
use crate::feed;
use crate::web::{self, layout, message_page, page, require_signed_in};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::Response;
use beam_accounts::{Mode, Role};
use beam_odata::{EdmType, EntitySet, Property};
use maud::{html, Markup};
use serde_json::Value;
use std::sync::Arc;

const PAGE_ROWS: u64 = 50;

/// Comparisons offered in the filter form: code, label, shown in Basic mode.
const OPERATORS: &[(&str, &str, bool)] = &[
    ("eq", "equals", true),
    ("contains", "contains", true),
    ("ne", "does not equal", true),
    ("gt", "is greater than", true),
    ("ge", "is at least", true),
    ("lt", "is less than", true),
    ("le", "is at most", true),
    ("startswith", "starts with", false),
    ("endswith", "ends with", false),
    ("same", "equals, ignoring capitals", false),
    ("empty", "is empty", false),
    ("notempty", "is not empty", false),
];

/// A comparison as a person reads it.
pub fn comparison_words(op: &str) -> &str {
    match op {
        "same" => "equals",
        _ => OPERATORS.iter().find(|(code, _, _)| *code == op).map_or(op, |o| o.1),
    }
}

/// Comparisons that need no value.
pub fn needs_value(op: &str) -> bool {
    !matches!(op, "empty" | "notempty")
}

/// What a person chose to look at. Built from the query string by hand
/// because a column list repeats the same key (`cols=a&cols=b`).
#[derive(Default, Clone)]
pub struct TableQuery {
    pub page: Option<u64>,
    pub sort: Option<String>,
    pub dir: Option<String>,
    pub column: Option<String>,
    pub op: Option<String>,
    pub value: Option<String>,
    /// A second condition rows must also meet: column, comparison, value.
    pub and: Option<(String, String, String)>,
    pub cols: Vec<String>,
    /// Calculated columns: `(name, formula)`, in order.
    pub calc: Vec<(String, String)>,
}

/// Most calculated columns one view may add.
pub const MAX_CALCULATED: usize = 3;

impl TableQuery {
    pub fn from_pairs(pairs: &[(String, String)]) -> Self {
        let mut query = TableQuery::default();
        for (key, value) in pairs {
            match key.as_str() {
                "page" => query.page = value.parse().ok(),
                "sort" => query.sort = Some(value.clone()),
                "dir" => query.dir = Some(value.clone()),
                "column" => query.column = Some(value.clone()),
                "op" => query.op = Some(value.clone()),
                "value" => query.value = Some(value.clone()),
                "cols" if query.cols.len() < 512 => query.cols.push(value.clone()),
                _ => {}
            }
        }
        let last = |key: &str| pairs.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        if let (Some(column), Some(op)) = (last("and_column"), last("and_op")) {
            let value = last("and_value").unwrap_or_default();
            if !value.trim().is_empty() || !needs_value(&op) {
                query.and = Some((column, op, value));
            }
        }
        // Each `calc_name` pairs with the `calc` after it.
        let names = pairs
            .iter()
            .filter(|(k, _)| k == "calc_name")
            .map(|(_, v)| v.trim().to_string());
        let formulas = pairs.iter().filter(|(k, _)| k == "calc").map(|(_, v)| v.clone());
        query.calc = names
            .zip(formulas)
            .filter(|(name, formula)| !name.is_empty() && !formula.trim().is_empty())
            .take(MAX_CALCULATED + 1)
            .collect();
        query
    }

    /// `set` with this view's calculated columns, or why they cannot be made.
    pub fn calculated(&self, set: &EntitySet) -> Result<EntitySet, String> {
        if self.calc.len() > MAX_CALCULATED {
            return Err(format!("A view may add at most {MAX_CALCULATED} calculated columns."));
        }
        set.with_calculated(&self.calc)
    }

    /// `filter` with the second condition added, or why it cannot be.
    pub fn narrowed(&self, set: &EntitySet, filter: Option<String>) -> Result<Option<String>, &'static str> {
        let Some((column, op, value)) = &self.and else {
            return Ok(filter);
        };
        let also = filter_expression(set.property(column).ok_or(MISSING_COLUMN)?, op, value)?;
        Ok(Some(filter.map_or(also.clone(), |first| format!("{first} and {also}"))))
    }

    /// The second condition as address pairs, to carry into links.
    pub fn and_pairs(&self) -> Vec<(&str, &str)> {
        self.and
            .iter()
            .flat_map(|(column, op, value)| {
                [
                    ("and_column", column.as_str()),
                    ("and_op", op.as_str()),
                    ("and_value", value.as_str()),
                ]
            })
            .collect()
    }

    /// The calculated columns as address pairs, to carry into links.
    pub fn calc_pairs(&self) -> Vec<(&str, &str)> {
        self.calc
            .iter()
            .flat_map(|(name, formula)| [("calc_name", name.as_str()), ("calc", formula.as_str())])
            .collect()
    }
}

/// A `TableQuery` checked against a dataset's columns.
pub struct View<'a> {
    pub sort: Option<&'a str>,
    pub descending: bool,
    /// The OData `$filter` expression, when a usable filter was chosen.
    pub filter: Option<String>,
    pub filter_column: Option<&'a Property>,
    pub op: &'a str,
    pub value: &'a str,
    /// Columns to show, in dataset order. All of them unless some were chosen.
    pub columns: Vec<&'a Property>,
    pub problem: Option<&'static str>,
}

impl View<'_> {
    pub fn chosen_subset(&self, set: &EntitySet) -> bool {
        self.columns.len() < set.properties.len()
    }

    /// Query options for the planner, without paging.
    pub fn options(&self, set: &EntitySet) -> Vec<(String, String)> {
        let mut options = Vec::new();
        if let Some(column) = self.sort {
            let direction = if self.descending { "desc" } else { "asc" };
            options.push(("$orderby".into(), format!("{column} {direction}")));
        }
        if let Some(filter) = &self.filter {
            options.push(("$filter".into(), filter.clone()));
        }
        if self.chosen_subset(set) {
            let names: Vec<&str> = self.columns.iter().map(|p| p.name.as_str()).collect();
            options.push(("$select".into(), names.join(",")));
        }
        options
    }
}

/// Says on a chart or a pivot that it leaves rows out.
pub fn only_some(filter_column: Option<&Property>, query: &TableQuery) -> Markup {
    let and = query.and.as_ref().map(|(column, _, _)| column.as_str());
    let columns: Vec<&str> = filter_column.map(|p| p.name.as_str()).into_iter().chain(and).collect();
    html! {
        @if !columns.is_empty() {
            p.hint { "Only rows where " strong { (columns.join(" and ")) } @if columns.len() > 1 { " match" } @else { " matches" } " the filter set on the Table view are included." }
        }
    }
}

const MISSING_COLUMN: &str = "This view uses a column this dataset does not have. Choose the columns again.";

pub fn view<'a>(set: &'a EntitySet, query: &'a TableQuery) -> View<'a> {
    let sort = query.sort.as_deref().filter(|column| set.property(column).is_some());
    let op = query.op.as_deref().unwrap_or("");
    let value = query.value.as_deref().unwrap_or("").trim();
    let filter_column = query.column.as_deref().and_then(|column| set.property(column));
    let filtering = !value.is_empty() || !needs_value(op);
    // An address can outlive a column it names. Leaving that part out in
    // silence would show, or download, every row as if it were the few.
    let gone = |column: &String| set.property(column).is_none();
    let missing =
        query.sort.iter().chain(&query.cols).any(gone) || (filtering && query.column.as_ref().is_some_and(gone));
    let (mut filter, mut problem) = (None, missing.then_some(MISSING_COLUMN));
    if let Some(property) = filter_column {
        if filtering {
            match filter_expression(property, op, value) {
                Ok(expression) => filter = Some(expression),
                Err(message) => problem = Some(message),
            }
        }
    }
    match query.narrowed(set, filter.clone()) {
        Ok(narrowed) => filter = narrowed,
        Err(message) => problem = Some(message),
    }
    let chosen: Vec<&Property> = set.properties.iter().filter(|p| query.cols.contains(&p.name)).collect();
    View {
        sort,
        descending: query.dir.as_deref() == Some("desc"),
        filter,
        filter_column,
        op,
        value,
        columns: if chosen.is_empty() {
            set.properties.iter().collect()
        } else {
            chosen
        },
        problem,
    }
}

/// Turns the filter form into an OData `$filter` expression. Values are
/// written as OData literals; the planner then binds them as parameters.
pub fn filter_expression(property: &Property, op: &str, value: &str) -> Result<String, &'static str> {
    let value = value.trim();
    let name = &property.name;
    let text = || format!("'{}'", value.to_lowercase().replace('\'', "''"));
    match op {
        "empty" => return Ok(format!("{name} eq null")),
        "notempty" => return Ok(format!("{name} ne null")),
        // As a check of two lists reads them.
        "same" if property.edm == EdmType::String => {
            let value = value.replace('\'', "''");
            return Ok(format!("toupper(trim({name})) eq toupper('{value}')"));
        }
        "contains" | "startswith" | "endswith" => {
            if property.edm != EdmType::String {
                return Err("That comparison works on text columns. Choose another one.");
            }
            return Ok(format!("{op}(tolower({name}), {})", text()));
        }
        _ => {}
    }
    if !OPERATORS.iter().any(|(code, _, _)| *code == op) {
        return Err("Choose a comparison.");
    }
    let literal = match property.edm {
        EdmType::String => format!("'{}'", value.replace('\'', "''")),
        EdmType::Boolean => match value.to_ascii_lowercase().as_str() {
            "true" | "yes" => "true".to_string(),
            "false" | "no" => "false".to_string(),
            _ => return Err("Enter true or false."),
        },
        EdmType::Int32 | EdmType::Int64 | EdmType::Double | EdmType::Decimal { .. } => {
            if let Ok(whole) = value.parse::<i64>() {
                whole.to_string()
            } else {
                match value.parse::<f64>() {
                    Ok(number) if number.is_finite() => number.to_string(),
                    _ => return Err("Enter a number."),
                }
            }
        }
        EdmType::Date | EdmType::DateTimeOffset => {
            let shaped = value.len() >= 10 && value.bytes().all(|b| b.is_ascii_digit() || b"-:T.Z+".contains(&b));
            if !shaped {
                return Err("Enter a date as YYYY-MM-DD.");
            }
            value.to_string()
        }
    };
    let op = if op == "same" { "eq" } else { op };
    Ok(format!("{name} {op} {literal}"))
}

/// The query string that reproduces a view, optionally with a different
/// page or sort. Empty when nothing was chosen.
pub fn view_query(query: &TableQuery, page: u64, sort: Option<(&str, &str)>) -> String {
    let mut link = form_urlencoded::Serializer::new(String::new());
    let sort = sort.or(query.sort.as_deref().zip(query.dir.as_deref().or(Some("asc"))));
    if let Some((column, dir)) = sort {
        link.append_pair("sort", column).append_pair("dir", dir);
    }
    if let (Some(column), Some(op)) = (&query.column, &query.op) {
        let value = query.value.as_deref().unwrap_or("");
        if !value.trim().is_empty() || !needs_value(op) {
            link.append_pair("column", column)
                .append_pair("op", op)
                .append_pair("value", value);
        }
    }
    for (key, value) in query.and_pairs() {
        link.append_pair(key, value);
    }
    for column in &query.cols {
        link.append_pair("cols", column);
    }
    for (key, value) in query.calc_pairs() {
        link.append_pair(key, value);
    }
    if page > 1 {
        link.append_pair("page", &page.to_string());
    }
    link.finish()
}

fn with_query(path: &str, query: &str) -> String {
    if query.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{query}")
    }
}

fn table_link(set: &EntitySet, query: &TableQuery, page: u64, sort: Option<(&str, &str)>) -> String {
    with_query(&format!("/datasets/{}", set.name), &view_query(query, page, sort))
}

/// The form that adds a calculated column, and the ones already added.
/// Everything else on screen is carried in hidden fields, so adding a
/// column keeps the filter, sort and column choice.
fn calculated_columns(set: &EntitySet, query: &TableQuery, view: &View, problem: Option<&str>) -> Markup {
    let without = |index: usize| {
        let mut kept = query.clone();
        kept.calc.remove(index);
        let gone = &query.calc[index].0;
        kept.cols.retain(|c| c != gone);
        // So nothing is left sorting or filtering by a column that is gone.
        kept.sort = kept.sort.filter(|c| c != gone);
        kept.column = kept.column.filter(|c| c != gone);
        kept.and = kept.and.filter(|(c, _, _)| c != gone);
        table_link(set, &kept, 1, None)
    };
    let direction = if view.descending { "desc" } else { "asc" };
    html! {
        (crate::learn::spot("formula", "name the new column, write a formula such as amount * 1.12, then Add column."))
        details.panel.tools open[problem.is_some() || !query.calc.is_empty()] {
            summary { "Calculated columns" }
            @if let Some(problem) = problem { p.notice.error role="alert" { (problem) } }
            @if !query.calc.is_empty() {
                ul.calculated {
                    @for (index, (name, formula)) in query.calc.iter().enumerate() {
                        li { strong { (name) } " = " code { (formula) } " " a href=(without(index)) { "Remove" } }
                    }
                }
            }
            @if query.calc.len() < MAX_CALCULATED {
                form.filter method="get" action={ "/datasets/" (set.name) } {
                    @if let Some(column) = view.sort {
                        input type="hidden" name="sort" value=(column);
                        input type="hidden" name="dir" value=(direction);
                    }
                    @if let (Some(column), true) = (view.filter_column, view.filter.is_some()) {
                        input type="hidden" name="column" value=(column.name);
                        input type="hidden" name="op" value=(view.op);
                        input type="hidden" name="value" value=(view.value);
                    }
                    @for (key, value) in query.and_pairs() { input type="hidden" name=(key) value=(value); }
                    @for column in &query.cols { input type="hidden" name="cols" value=(column); }
                    @for (key, value) in query.calc_pairs() { input type="hidden" name=(key) value=(value); }
                    label for="calc_name" { "New column" }
                    input #calc_name name="calc_name" required maxlength="64" placeholder="with_tax" pattern="[A-Za-z_][A-Za-z0-9_]*";
                    label for="calc" { "=" }
                    input #calc name="calc" required maxlength=(beam_odata::formula::MAX_LENGTH) placeholder="amount * 1.12";
                    button type="submit" { "Add column" }
                }
            }
            p.hint {
                "Formulas work as in Excel and Google Sheets: + - * /, & to join text, = <> < > <= >= to compare, and "
                code { "IF" } ", " code { "AND" } ", " code { "OR" } ", " code { "NOT" } ", " code { "ISBLANK" } ", "
                code { "ROUND" } ", " code { "ABS" } ", " code { "MIN" } ", " code { "MAX" } ", "
                code { "YEAR" } ", " code { "MONTH" } ", " code { "DAY" } ", "
                code { "UPPER" } ", " code { "LOWER" } ", " code { "TRIM" } ", " code { "LEN" } ", " code { "LEFT" } ", " code { "RIGHT" } ". "
                "Text goes in double quotes. Unlike a spreadsheet, an empty value stays empty rather than counting as 0, and dividing by zero gives an empty value. "
                "The column lasts as long as this address: save the view, download it, or chart it."
            }
        }
    }
}

/// Groups a run of digits in threes: `1234567` becomes `1,234,567`.
pub fn group_digits(digits: &str) -> String {
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn thousands(n: u64) -> String {
    group_digits(&n.to_string())
}

/// Feed timestamps are ISO 8601 with microseconds. On a page, show them the
/// way a person writes them: `2025-01-07 09:15:00`, keeping any fraction.
pub fn readable_timestamp(text: &str) -> String {
    let text = text.strip_suffix('Z').unwrap_or(text).replacen('T', " ", 1);
    match text.split_once('.') {
        Some((whole, fraction)) if fraction.bytes().all(|b| b == b'0') => whole.to_string(),
        _ => text,
    }
}

fn is_number(edm: EdmType) -> bool {
    matches!(
        edm,
        EdmType::Int32 | EdmType::Int64 | EdmType::Double | EdmType::Decimal { .. }
    )
}

/// Digits after the point in `n` as written, ignoring a lone `.0`.
fn fraction_digits(n: &serde_json::Number) -> usize {
    let text = n.to_string();
    match text.split_once('.') {
        Some((_, fraction)) if !text.contains(['e', 'E']) => fraction.trim_end_matches('0').len(),
        _ => 0,
    }
}

/// Most decimals shown for one column.
const MAX_PLACES: usize = 6;

/// Decimal places for each column on this page: the most any of its values
/// has, so a column of amounts lines up (35.83, 429.10, 697.00). Only the
/// display changes; downloads and feeds keep the values as they are.
fn places(rows: &[Vec<Value>], columns: usize) -> Vec<usize> {
    let mut places = vec![0; columns];
    for row in rows {
        for (at, value) in row.iter().enumerate().take(columns) {
            if let Value::Number(n) = value {
                places[at] = places[at].max(fraction_digits(n).min(MAX_PLACES));
            }
        }
    }
    places
}

/// `n` with `places` decimals, by adding zeros to its own digits: never
/// rounded or passed through a float, so long values stay exact. A value
/// with more decimals than that keeps them all.
fn number_text(n: &serde_json::Number, places: usize) -> String {
    let text = n.to_string();
    if places == 0 || text.contains(['e', 'E']) {
        return text;
    }
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let fraction = fraction.trim_end_matches('0');
    if fraction.len() > places {
        return text;
    }
    format!("{whole}.{fraction:0<places$}")
}

fn cell(value: &Value, edm: EdmType, places: usize) -> Markup {
    match value {
        Value::Null => html! { td.null { "—" } },
        Value::String(s) if edm == EdmType::DateTimeOffset => html! { td { (readable_timestamp(s)) } },
        Value::Number(n) if n.to_string().contains(['e', 'E']) => html! { td.num { (n.to_string()) } },
        Value::Number(n) => html! { td.num { (number_text(n, places)) } },
        Value::Bool(b) => html! { td { (if *b { "true" } else { "false" }) } },
        Value::String(s) => html! { td { (s) } },
        other => html! { td { (other.to_string()) } },
    }
}

/// The tabs above every view of a dataset.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Table,
    Chart,
    Pivot,
    About,
    Share,
}

/// Whether `signed` may share and delete this dataset: its owner, or an administrator.
pub fn can_manage(signed: &Signed, entry: &Entry) -> bool {
    let account = &signed.session.account;
    entry
        .upload
        .as_ref()
        .is_some_and(|upload| upload.owner_id == account.id || account.role == Role::Admin)
}

pub fn dataset_tabs(set: &EntitySet, current: Tab, filter: &[(&str, &str)], manage: bool) -> Markup {
    let mut query = form_urlencoded::Serializer::new(String::new());
    for (name, value) in filter {
        query.append_pair(name, value);
    }
    let query = query.finish();
    let base = format!("/datasets/{}", set.name);
    html! {
        nav.tabs aria-label="Views" {
            a href=(with_query(&base, &query)) aria-current=[(current == Tab::Table).then_some("page")] { "Table" }
            a href=(with_query(&format!("{base}/chart"), &query)) aria-current=[(current == Tab::Chart).then_some("page")] { "Chart" }
            a href=(with_query(&format!("{base}/pivot"), &query)) aria-current=[(current == Tab::Pivot).then_some("page")] { "Pivot" }
            a href={ (base) "/about" } aria-current=[(current == Tab::About).then_some("page")] { "About" }
            @if manage {
                a href={ (base) "/share" } aria-current=[(current == Tab::Share).then_some("page")] { "Sharing" }
            }
        }
    }
}

fn pairs_query(pairs: &[(&str, &str)]) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

/// The formula that loads a feed address in Power Query (Excel and Power BI).
pub fn power_query(url: &str) -> String {
    format!(
        "let\n    Source = OData.Feed(\"{}\", null, [Implementation = \"2.0\"])\nin\n    Source",
        url.replace('"', "\"\"")
    )
}

pub async fn dataset(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let Some(entry) = catalog::find(&state, &signed.session.account, &name) else {
        return message_page(
            StatusCode::NOT_FOUND,
            "Dataset not found",
            "There is no dataset with that name.",
        );
    };
    let query = TableQuery::from_pairs(&pairs);
    let (calculated, calc_problem) = match query.calculated(&entry.set) {
        Ok(set) => (set, None),
        Err(why) => (entry.set.clone(), Some(why)),
    };
    let set = &calculated;
    let view = view(set, &query);
    let advanced = signed.session.account.mode == Mode::Advanced;

    let page_number = query.page.unwrap_or(1).clamp(1, 1_000_000);
    let mut problem = view.problem;
    let mut options = view.options(set);
    options.push(("$top".into(), PAGE_ROWS.to_string()));
    options.push(("$skip".into(), ((page_number - 1) * PAGE_ROWS).to_string()));
    options.push(("$count".into(), "true".into()));

    let mut rows = Vec::new();
    let mut ran = None;
    let mut total = 0;
    // Say which choice could have failed: the filter, a formula, or both.
    let failed = match (view.filter.is_some(), query.calc.is_empty()) {
        (_, true) => "That filter could not be applied. Check the value and try again.",
        (false, false) => "A calculated column could not be worked out for these rows. Check its formula.",
        (true, false) => "That view could not be worked out. Check the filter value and the calculated columns.",
    };
    match beam_odata::plan(set, &options, PAGE_ROWS) {
        Ok(plan) => {
            ran = Some(feed::shown_query(&plan.rows_sql, &plan.rows_params));
            let width = plan.columns.len();
            let counted = match &plan.count_sql {
                Some(sql) => feed::run(&state, sql.clone(), &plan.count_params, 1).await,
                None => Ok(Vec::new()),
            };
            match (
                feed::run(&state, plan.rows_sql, &plan.rows_params, width).await,
                counted,
            ) {
                (Ok(mut fetched), Ok(count)) => {
                    fetched.truncate(PAGE_ROWS as usize);
                    rows = fetched;
                    total = count
                        .first()
                        .and_then(|r| r.first())
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                }
                (Err(feed::QueryFailure::TimedOut), _) | (_, Err(feed::QueryFailure::TimedOut)) => {
                    problem = Some(feed::TOO_LONG)
                }
                _ => problem = Some(failed),
            }
        }
        Err(_) => problem = Some(failed),
    }

    let first = (page_number - 1) * PAGE_ROWS + 1;
    let last = first + rows.len() as u64 - u64::from(!rows.is_empty());
    let has_next = page_number * PAGE_ROWS < total;
    let filtered = view.filter.is_some();
    // The Chart view keeps the filter chosen here.
    let mut carried: Vec<(&str, &str)> = match (view.filter_column, filtered) {
        (Some(property), true) => vec![
            ("column", property.name.as_str()),
            ("op", view.op),
            ("value", view.value),
        ],
        _ => Vec::new(),
    };
    carried.extend(query.and_pairs());
    if calc_problem.is_none() {
        carried.extend(query.calc_pairs());
    }
    let here = view_query(&query, 1, None);
    let feed_url = with_query(&format!("{}/odata/{}", feed::base_url(&state, &headers), set.name), &{
        let mut feed_query = form_urlencoded::Serializer::new(String::new());
        for (key, value) in view.options(set) {
            feed_query.append_pair(&key, &value);
        }
        feed_query.finish()
    });
    let saved = state
        .accounts
        .views(signed.session.account.id, &set.name)
        .unwrap_or_default();
    let works = problem.is_none() && calc_problem.is_none();
    let told: std::collections::HashMap<String, String> = pairs
        .iter()
        .filter(|(key, _)| key == "ok" || key == "error")
        .cloned()
        .collect();
    let direction = |descending: bool| if descending { "desc" } else { "asc" };
    let clear = TableQuery {
        cols: query.cols.clone(),
        calc: query.calc.clone(),
        ..TableQuery::default()
    };
    let unfiltered = table_link(set, &clear, 1, view.sort.map(|c| (c, direction(view.descending))));

    let repeats = crate::model::repeat_notes(&state, &signed.session.account, &set.name).await;
    let body = html! {
        p.crumbs { a href="/" { "Home" } " / " (set.name) }
        (crate::learn::spot("download", "the Download buttons on the right give you exactly the rows on screen."))
        div.titlebar {
            h1 { (set.name) }
            div.actions {
                @if can_manage(&signed, &entry) { a.button.quiet href={ "/data/new?for=" (set.name) } { "Update data" } }
                a.button.quiet href=(with_query(&format!("/datasets/{}/export.csv", set.name), &here)) download { "Download CSV" }
                a.button href=(with_query(&format!("/datasets/{}/export.xlsx", set.name), &here)) download { "Download Excel" }
            }
        }
        (dataset_tabs(set, Tab::Table, &carried, can_manage(&signed, &entry)))
        (crate::practice::panel(&state, &signed, &uri, &[&set.name]))
        (crate::fresh::line(&state, &set.name))
        (web::notice(&told))
        (crate::views::links(set, &saved, &here))
        @for note in &repeats { p.notice role="status" { (note) } }
        (crate::model::card(&state, &set.name))
        (crate::learn::spot("filter", "choose a column, a condition and a value, then Apply."))
        form.filter method="get" action={ "/datasets/" (set.name) } {
            @if let Some(column) = view.sort {
                input type="hidden" name="sort" value=(column);
                input type="hidden" name="dir" value=(direction(view.descending));
            }
            @for column in &query.cols { input type="hidden" name="cols" value=(column); }
            @for (key, value) in query.calc_pairs() { input type="hidden" name=(key) value=(value); }
            label for="column" { "Show rows where" }
            select #column name="column" {
                @for property in &set.properties {
                    // Until someone chooses, start on the first real column rather than the row number.
                    @let chosen = match query.column.as_deref() {
                        Some(column) => column == property.name,
                        None => Some(property) == set.properties.iter().find(|p| p.name != beam_engine::ROW_KEY),
                    };
                    option value=(property.name) selected[chosen] { (property.name) }
                }
            }
            select name="op" aria-label="Comparison" {
                @for (code, label, basic) in OPERATORS {
                    @if *basic || advanced || view.op == *code {
                        option value=(code) selected[view.op == *code] { (label) }
                    }
                }
            }
            input name="value" value=(view.value) aria-label="Value" placeholder="value";
            @if advanced || query.and.is_some() {
                @let (column, op, value) = query.and.clone().unwrap_or_default();
                label for="and_column" { "and" }
                select #and_column name="and_column" {
                    @for property in set.properties.iter().filter(|p| p.name != beam_engine::ROW_KEY) {
                        option value=(property.name) selected[column == property.name] { (property.name) }
                    }
                }
                select name="and_op" aria-label="Second comparison" {
                    @for (code, label, basic) in OPERATORS {
                        @if *basic || advanced || op == *code { option value=(code) selected[op == *code] { (label) } }
                    }
                }
                input name="and_value" value=(value) aria-label="Second value" placeholder="value";
            }
            button type="submit" { "Apply" }
            @if filtered { a.quiet.button href=(&unfiltered) { "Clear" } }
        }
        // Basic hides these controls, never their existence: people who
        // start in a reduced interface know less of what the full one can
        // do (Findlater & McGrenere, 2007), so each is named here.
        @if !advanced {
            p.hint.more-options {
                "More filter conditions, choosing columns, and a live Excel or Power BI connection for this exact view are in Advanced mode: "
                a href="/account#interface" { "switch in Settings" } "."
            }
        }
        @if advanced {
            details.panel.tools open[view.chosen_subset(set)] {
                summary { "Columns" }
                form.columns method="get" action={ "/datasets/" (set.name) } {
                    @if let Some(column) = view.sort {
                        input type="hidden" name="sort" value=(column);
                        input type="hidden" name="dir" value=(direction(view.descending));
                    }
                    @for (key, value) in &carried { input type="hidden" name=(key) value=(value); }
                    @for property in &set.properties {
                        label.check {
                            input type="checkbox" name="cols" value=(property.name)
                                checked[!view.chosen_subset(set) || query.cols.contains(&property.name)];
                            (property.name)
                        }
                    }
                    button type="submit" { "Show these columns" }
                }
            }
        }
        (calculated_columns(set, &query, &view, calc_problem.as_deref()))
        (crate::views::save_or_remove(set, &saved, &here, works, &signed.session.csrf))
        // A watch reads the dataset's own columns, so not calculated ones.
        @if works && query.calc.is_empty() && crate::curate::can_curate(&signed.session.account, &entry) {
            @if filtered || query.and.is_some() {
                p.hint { a href={ (with_query(&format!("/datasets/{}/about", set.name), &pairs_query(&carried))) "#watch" } { "Watch only these rows" } }
            }
        }
        @if let Some(problem) = problem { p.notice.error role="alert" { (problem) } }
        div.tablewrap.rows tabindex="0" role="region" aria-label="Rows" {
            table {
                thead {
                    tr {
                        @for property in &view.columns {
                            @let active = view.sort == Some(property.name.as_str());
                            @let next = if active && !view.descending { "desc" } else { "asc" };
                            th class=[is_number(property.edm).then_some("num")] aria-sort=[active.then_some(if view.descending { "descending" } else { "ascending" })] {
                                a href=(table_link(set, &query, 1, Some((&property.name, next)))) {
                                    // The row number the engine adds reads as a plain "#".
                                    (if property.name == beam_engine::ROW_KEY { "#" } else { property.name.as_str() })
                                    @if active { span.arrow aria-hidden="true" { (if view.descending { " ▼" } else { " ▲" }) } }
                                }
                            }
                        }
                    }
                }
                tbody {
                    @let places = places(&rows, view.columns.len());
                    @for row in &rows {
                        tr { @for ((value, property), places) in row.iter().zip(&view.columns).zip(&places) { (cell(value, property.edm, *places)) } }
                    }
                }
            }
        }
        @if rows.is_empty() && problem.is_none() {
            p.empty {
                @if total > 0 {
                    "There are no rows on page " (thousands(page_number)) ". "
                    a href=(table_link(set, &query, 1, None)) { "Go to the first page" }
                } @else if filtered {
                    "No rows match this filter. "
                    a href=(&unfiltered) { "Show all rows" }
                } @else {
                    "This dataset has no rows."
                }
            }
        }
        nav.pager aria-label="Pages" {
            @if !rows.is_empty() {
                span { "Rows " (thousands(first)) "–" (thousands(last)) " of " (thousands(total)) }
            }
            @if page_number > 1 && !rows.is_empty() { a href=(table_link(set, &query, page_number - 1, None)) { "Previous" } }
            @if has_next { a href=(table_link(set, &query, page_number + 1, None)) { "Next" } }
        }
        @if let Some(ran) = &ran { (ran) }
        (crate::learn::spot("excel", "copy the Power BI address below into Get Data, OData feed."))
        section.panel.elsewhere {
            h2 { "Use this data somewhere else" }
            ul.destinations {
                li {
                    strong { "Excel" }
                    span { "Select " a href=(with_query(&format!("/datasets/{}/export.xlsx", set.name), &here)) download { "Download Excel" } " and open the file." }
                }
                li {
                    strong { "Google Sheets" }
                    span { "Select " a href=(with_query(&format!("/datasets/{}/export.xlsx", set.name), &here)) download { "Download Excel" } ", then in Sheets choose File > Import > Upload. Numbers and dates arrive as numbers and dates, and the data as a table. A CSV would be re-read by Sheets, which can turn codes into numbers and guess date order." }
                }
                li {
                    strong { "Power BI" }
                    span {
                        "On Windows, open " a href={ "/datasets/" (set.name) "/power-bi.pbids" } download { "this connection file" } " in Power BI Desktop, or choose Get Data > OData feed and enter "
                        code { (feed::base_url(&state, &headers)) "/odata/" } ". Sign in with Basic using your Open Beam username and, as the password, an API token from Settings (or your password), then tick " strong { (set.name) } ". It stays up to date when you refresh."
                    }
                }
            }
            p.hint { "Downloads contain exactly what is shown above: the same filter, sort and columns." }
        }
        @if advanced {
            details.panel.tools {
                summary { "Connect this exact view to Excel or Power BI" }
                p { "This address returns exactly the rows and columns shown above. Use it with " strong { "From OData Feed" } " and sign in with " strong { "Basic" } "." }
                input.copy readonly value=(feed_url) aria-label="Feed address for this view";
                p { "Or paste this into a blank query in Power Query:" }
                textarea.copy readonly rows="5" aria-label="Power Query formula for this view" { (power_query(&feed_url)) }
            }
        }
    };
    page(StatusCode::OK, layout(&set.name, Some(&signed), body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_columns_and_presence_filters_survive_the_round_trip() {
        let pairs: Vec<(String, String)> = [
            ("cols", "a"),
            ("cols", "b"),
            ("column", "a"),
            ("op", "empty"),
            ("value", ""),
            ("page", "x"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let query = TableQuery::from_pairs(&pairs);
        assert_eq!((query.cols.len(), query.page), (2, None));
        assert_eq!(
            view_query(&query, 2, None),
            "column=a&op=empty&value=&cols=a&cols=b&page=2"
        );
    }

    #[test]
    fn power_query_formula_quotes_the_address() {
        assert_eq!(
            power_query("http://h/odata/s?$filter=a eq \"x\""),
            "let\n    Source = OData.Feed(\"http://h/odata/s?$filter=a eq \"\"x\"\"\", null, [Implementation = \"2.0\"])\nin\n    Source"
        );
    }

    #[test]
    fn a_column_shows_one_number_of_decimals() {
        let n = |t: &str| serde_json::from_str::<Value>(t).unwrap();
        let rows = vec![
            vec![n("35.83"), n("10001")],
            vec![n("429.1"), n("10002")],
            vec![n("697.0"), n("3")],
        ];
        let places = places(&rows, 2);
        assert_eq!(places, vec![2, 0]);
        let shown: Vec<String> = rows
            .iter()
            .map(|r| match &r[0] {
                Value::Number(x) => number_text(x, places[0]),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(shown, ["35.83", "429.10", "697.00"]);
        assert_eq!(number_text(&serde_json::Number::from(10001), 0), "10001");
        // A value written with many digits is capped, not shown in full.
        let long = vec![vec![n("0.30000000000000004")]];
        assert_eq!(super::places(&long, 1), vec![MAX_PLACES]);
    }

    #[test]
    fn padding_keeps_every_digit() {
        let n = |t: &str| match serde_json::from_str::<Value>(t).unwrap() {
            Value::Number(n) => n,
            _ => unreachable!(),
        };
        assert_eq!(number_text(&n("9007199254740993"), 2), "9007199254740993.00");
        assert_eq!(number_text(&n("-3.5"), 2), "-3.50");
        assert_eq!(number_text(&n("1e-7"), 2), "1e-7");
        assert_eq!(number_text(&n("0.1234567"), 2), "0.1234567");
    }
}
