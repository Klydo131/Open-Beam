//! Pivot: a two-way summary, as Excel's PivotTable and Power BI's matrix
//! show it. One value per pair of groups, with totals for each row, each
//! column and everything.
//!
//! Built on what the evidence says matters: more than 85% of real pivot
//! tables use only Sum or Count (Jansen & Hermans, 2018), so one value per
//! cell is enough; novices are confused when the rows behind a number are
//! hidden (TouchPivot, CHI 2017), so each row label opens those rows; and
//! totals are worked out from the rows themselves, never by adding up
//! cells, which would give a wrong total for an average or a smallest
//! value. Shading helps the eye but the number is always written, so no
//! meaning is carried by colour alone (WCAG 1.4.1).

use crate::app::AppState;
use crate::catalog;
use crate::chart::{format_number, is_date, is_numeric, AGGREGATES, BUCKETS};
use crate::feed;
use crate::table::{self, filter_expression, Tab};
use crate::web::{self, layout, page, require_signed_in};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use beam_odata::{Aggregate, EdmType, Property};
use maud::html;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

/// Most columns and rows shown; totals always cover every row.
const MAX_COLUMNS: usize = 12;
const MAX_ROWS: usize = 200;
/// Most pairs read from the engine.
const MAX_CELLS: u64 = 20_000;

#[derive(Deserialize, Default)]
pub struct PivotQuery {
    rows: Option<String>,
    columns: Option<String>,
    agg: Option<String>,
    measure: Option<String>,
    bucket: Option<String>,
    column: Option<String>,
    op: Option<String>,
    value: Option<String>,
}

/// Groups in order: dates and numbers in their own order, text by size.
fn ordered_labels(totals: &[(String, f64)], natural: bool) -> Vec<String> {
    let mut labels = totals.to_vec();
    if natural {
        labels.sort_by(|a, b| match (a.0.parse::<f64>(), b.0.parse::<f64>()) {
            (Ok(x), Ok(y)) => x.total_cmp(&y),
            _ => a.0.cmp(&b.0),
        });
    } else {
        labels.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()).then(a.0.cmp(&b.0)));
    }
    labels.into_iter().map(|(label, _)| label).collect()
}

/// One of five shades for a value, by its size against the largest.
fn shade(value: f64, largest: f64) -> &'static str {
    if largest <= 0.0 || !value.is_finite() {
        return "heat-0";
    }
    match (value.abs() / largest * 5.0).ceil() as u8 {
        0 => "heat-0",
        1 => "heat-1",
        2 => "heat-2",
        3 => "heat-3",
        4 => "heat-4",
        _ => "heat-5",
    }
}

pub async fn pivot(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Query(query): Query<PivotQuery>,
    Query(pairs): Query<Vec<(String, String)>>,
    headers: HeaderMap,
) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let Some(entry) = catalog::find(&state, &signed.session.account, &name) else {
        return web::message_page(
            StatusCode::NOT_FOUND,
            "Dataset not found",
            "There is no dataset with that name.",
        );
    };
    // Calculated columns from the Table view can be charted like any other.
    let calc = table::TableQuery::from_pairs(&pairs);
    let calculated = match calc.calculated(&entry.set) {
        Ok(set) => set,
        Err(why) => return web::message_page(StatusCode::BAD_REQUEST, "That column cannot be made", &why),
    };
    let set = &calculated;
    let groupable: Vec<&Property> = set
        .properties
        .iter()
        .filter(|p| p.name != beam_engine::ROW_KEY)
        .collect();
    let pick_group = |wanted: Option<&str>, skip: Option<&str>| {
        wanted
            .and_then(|c| groupable.iter().find(|p| p.name == c && Some(c) != skip).copied())
            .or_else(|| {
                groupable
                    .iter()
                    .find(|p| p.edm == EdmType::String && Some(p.name.as_str()) != skip)
                    .copied()
            })
            .or_else(|| groupable.iter().find(|p| Some(p.name.as_str()) != skip).copied())
    };
    let rows_by = pick_group(query.rows.as_deref(), None);
    let columns_by = pick_group(query.columns.as_deref(), rows_by.map(|p| p.name.as_str()));
    let numeric: Vec<&Property> = set.properties.iter().filter(|p| is_numeric(p)).collect();
    let measure = query
        .measure
        .as_deref()
        .and_then(|c| numeric.iter().find(|p| p.name == c).copied())
        .or(numeric.first().copied());
    let mut aggregate = AGGREGATES
        .iter()
        .find(|a| Some(a.0) == query.agg.as_deref())
        .unwrap_or(&AGGREGATES[0]);
    let bucket = BUCKETS
        .iter()
        .find(|b| Some(b.0) == query.bucket.as_deref())
        .unwrap_or(&BUCKETS[1]);
    let mut problem: Option<&str> = None;
    if aggregate.2 != Aggregate::Count && measure.is_none() {
        problem = Some("This dataset has no number columns to summarise, so rows are counted instead.");
        aggregate = &AGGREGATES[0];
    }
    let counting = aggregate.2 == Aggregate::Count;

    let filter_value = query.value.as_deref().unwrap_or("").trim().to_string();
    let op = query.op.clone().unwrap_or_default();
    let filter_column = query.column.as_deref().and_then(|c| set.property(c));
    let mut filter_text = None;
    if let (Some(property), true) = (filter_column, !filter_value.is_empty() || !table::needs_value(&op)) {
        match filter_expression(property, &op, &filter_value) {
            Ok(expression) => filter_text = Some(expression),
            Err(message) => problem = Some(message),
        }
    }

    // Cells, row totals, column totals and the grand total, from one query.
    let mut cells: Vec<(String, String, f64)> = Vec::new();
    let (mut row_totals, mut column_totals) = (Vec::new(), Vec::new());
    let mut grand = None;
    let mut cut = false;
    let mut ran = None;
    if let (Some(r), Some(c)) = (rows_by, columns_by) {
        let planned = beam_odata::plan_crosstab(
            set,
            &r.name,
            &c.name,
            measure.map(|p| p.name.as_str()).filter(|_| !counting),
            aggregate.2,
            bucket.2,
            filter_text.as_deref(),
            MAX_CELLS,
        );
        ran = planned.as_ref().ok().map(|s| feed::shown_query(&s.sql, &s.params));
        match planned {
            Ok(summary) => match feed::run(&state, summary.sql, &summary.params, 4).await {
                Ok(found) => {
                    cut = found.len() as u64 > MAX_CELLS;
                    for line in found.into_iter().take(MAX_CELLS as usize) {
                        let text = |v: &Value| v.as_str().map(str::to_string);
                        let value = line[2].as_f64().unwrap_or(f64::NAN);
                        match (line[3].as_i64(), text(&line[0]), text(&line[1])) {
                            (Some(3), _, _) => grand = Some(value),
                            (Some(2), _, Some(col)) => column_totals.push((col, value)),
                            (Some(1), Some(row), _) => row_totals.push((row, value)),
                            (Some(0), Some(row), Some(col)) => cells.push((row, col, value)),
                            _ => {}
                        }
                    }
                }
                Err(feed::QueryFailure::TimedOut) => problem = Some(feed::TOO_LONG),
                Err(_) => problem = Some("That summary could not be worked out. Check the filter value and try again."),
            },
            Err(_) => problem = Some("Choose two different columns, and a number column to add up."),
        }
    } else {
        problem = Some("This dataset needs two columns to make a pivot.");
    }
    let natural = |p: Option<&Property>| p.is_some_and(|p| !matches!(p.edm, EdmType::String | EdmType::Boolean));
    let mut row_labels = ordered_labels(&row_totals, natural(rows_by));
    let mut column_labels = ordered_labels(&column_totals, natural(columns_by));
    let more_rows = row_labels.len().saturating_sub(MAX_ROWS);
    let more_columns = column_labels.len().saturating_sub(MAX_COLUMNS);
    row_labels.truncate(MAX_ROWS);
    column_labels.truncate(MAX_COLUMNS);
    let largest = cells
        .iter()
        .map(|c| c.2.abs())
        .filter(|v| v.is_finite())
        .fold(0.0, f64::max);
    let cell = |row: &str, col: &str| cells.iter().find(|c| c.0 == row && c.1 == col).map(|c| c.2);
    let total_of = |list: &[(String, f64)], label: &str| list.iter().find(|t| t.0 == label).map(|t| t.1);
    let what = match (counting, measure) {
        (false, Some(m)) => format!("{} {}", aggregate.1, m.name),
        _ => "Number of rows".to_string(),
    };
    let named = |p: Option<&Property>| match p {
        Some(p) if is_date(p) => format!("{} ({})", p.name, bucket.1),
        Some(p) => p.name.clone(),
        None => String::new(),
    };
    // A row label opens the rows behind it, when the label is the value.
    let rows_link = |label: &str| -> Option<String> {
        let r = rows_by?;
        (r.edm == EdmType::String && label != "(empty)").then(|| {
            let mut q = form_urlencoded::Serializer::new(String::new());
            q.append_pair("column", &r.name)
                .append_pair("op", "eq")
                .append_pair("value", label);
            format!("/datasets/{}?{}", set.name, q.finish())
        })
    };
    let mut carried: Vec<(&str, &str)> = match (filter_column, filter_text.is_some()) {
        (Some(p), true) => vec![
            ("column", p.name.as_str()),
            ("op", op.as_str()),
            ("value", filter_value.as_str()),
        ],
        _ => Vec::new(),
    };
    carried.extend(calc.calc_pairs());

    let body = html! {
        p.crumbs { a href="/" { "Datasets" } " / " (set.name) }
        h1 { (set.name) }
        (table::dataset_tabs(set, Tab::Pivot, &carried, table::can_manage(&signed, &entry)))
        (crate::model::card(&state, &set.name))
        (crate::learn::spot("pivot", "choose what to add up, a column for rows and one across, then Show."))
        form.filter method="get" action={ "/datasets/" (set.name) "/pivot" } {
            @for (key, value) in &carried { input type="hidden" name=(key) value=(value); }
            label for="agg" { "Show" }
            select #agg name="agg" {
                @for (code, label, _) in AGGREGATES { option value=(code) selected[*code == aggregate.0] { (label) } }
            }
            @if !numeric.is_empty() {
                select name="measure" aria-label="Number column" {
                    @for p in &numeric { option value=(p.name) selected[measure.is_some_and(|m| m.name == p.name)] { (p.name) } }
                }
            }
            label for="rows" { "for each" }
            select #rows name="rows" {
                @for p in &groupable { option value=(p.name) selected[rows_by.is_some_and(|r| r.name == p.name)] { (p.name) } }
            }
            label for="columns" { "across" }
            select #columns name="columns" {
                @for p in &groupable { option value=(p.name) selected[columns_by.is_some_and(|c| c.name == p.name)] { (p.name) } }
            }
            @if rows_by.is_some_and(is_date) || columns_by.is_some_and(is_date) {
                label for="bucket" { "dates by" }
                select #bucket name="bucket" {
                    @for (code, label, _) in BUCKETS { option value=(code) selected[*code == bucket.0] { (label) } }
                }
            }
            button type="submit" { "Show" }
        }
        @if let Some(problem) = problem { p.notice.error role="alert" { (problem) } }
        @if !row_labels.is_empty() {
            section.panel {
                h2 { (what) " by " (named(rows_by)) " and " (named(columns_by)) }
                @if more_columns > 0 || more_rows > 0 || cut {
                    p.hint {
                        @if more_columns > 0 { "The " (column_labels.len()) " largest of " (column_labels.len() + more_columns) " columns are shown. " }
                        @if more_rows > 0 { "The first " (row_labels.len()) " of " (row_labels.len() + more_rows) " rows are shown. " }
                        @if cut { "There are too many pairs to show them all; filter the data first. " }
                        "Totals always cover every row."
                    }
                }
                div.tablewrap { table.pivot {
                    thead { tr {
                        th scope="col" { (named(rows_by)) " \u{2193} / " (named(columns_by)) " \u{2192}" }
                        @for col in &column_labels { th.num scope="col" { (col) } }
                        th.num.total.row-total scope="col" { "Total" }
                    } }
                    tbody {
                        @for row in &row_labels {
                            tr {
                                th scope="row" {
                                    @match rows_link(row) {
                                        Some(href) => a href=(href) { (row) },
                                        None => (row),
                                    }
                                }
                                @for col in &column_labels {
                                    @match cell(row, col) {
                                        Some(v) => td class={ "num " (shade(v, largest)) } { (format_number(v)) },
                                        None => td.num.null { "—" },
                                    }
                                }
                                td.num.total.row-total { (total_of(&row_totals, row).map_or("—".into(), format_number)) }
                            }
                        }
                    }
                    tfoot { tr {
                        th scope="row" { "Total" }
                        @for col in &column_labels { td.num.total { (total_of(&column_totals, col).map_or("—".into(), format_number)) } }
                        td.num.total.row-total { (grand.map_or("—".into(), format_number)) }
                    } }
                } }
                p.hint { "Totals are worked out from the rows, not by adding up the cells, so they are right for averages, smallest and largest values too. Darker cells hold larger values. Select a row's name to see its rows." }
            }
        }
        @if let Some(ran) = &ran { (ran) }
    };
    page(
        StatusCode::OK,
        layout(&format!("{} pivot", set.name), Some(&signed), body),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shades_rise_with_size_and_groups_keep_their_order() {
        assert_eq!(shade(0.0, 10.0), "heat-0");
        assert_eq!(shade(1.0, 10.0), "heat-1");
        assert_eq!(shade(10.0, 10.0), "heat-5");
        assert_eq!(shade(-10.0, 10.0), "heat-5", "by size, whatever the sign");
        let totals = vec![("9".to_string(), 1.0), ("10".to_string(), 5.0), ("2".to_string(), 3.0)];
        assert_eq!(
            ordered_labels(&totals, true),
            ["2", "9", "10"],
            "numbers in number order"
        );
        assert_eq!(ordered_labels(&totals, false), ["10", "2", "9"], "text by size");
    }
}
