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
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::Response;
use beam_odata::{Aggregate, EdmType, Property};
use maud::html;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

/// Most columns and rows shown; totals always cover every row.
const MAX_COLUMNS: usize = 12;
const MAX_ROWS: usize = 200;

#[derive(Deserialize, Default)]
pub struct PivotQuery {
    rows: Option<String>,
    columns: Option<String>,
    agg: Option<String>,
    measure: Option<String>,
    bucket: Option<String>,
    show: Option<String>,
    /// `xlsx` downloads the pivot shown, as a workbook.
    download: Option<String>,
    column: Option<String>,
    op: Option<String>,
    value: Option<String>,
}

/// A group's label, `None` for the empty group: kept apart from text
/// that happens to read "(empty)", which is a different group.
type Label = Option<String>;

/// Each group shown, with its total.
type Totals = Vec<(Label, f64)>;

/// How a label is written on the page and in a workbook.
fn shown(label: &Label) -> &str {
    label.as_deref().unwrap_or("(empty)")
}

/// How a pivot's figures are shown, as in Excel's "Show Values As".
#[derive(Clone, Copy, PartialEq, Eq)]
enum Show {
    Value,
    /// Each figure as a share of its row's total.
    Row,
    /// Each figure as a share of its column's total.
    Column,
    /// Each figure as a share of everything.
    Total,
}

/// `part` as a percentage of `whole`, when both are known and whole is not 0.
fn share(part: Option<f64>, whole: Option<f64>) -> Option<f64> {
    match (part, whole) {
        (Some(p), Some(w)) if w != 0.0 => Some(p / w * 100.0),
        _ => None,
    }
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
    uri: Uri,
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
    // Only counts and sums add up, so only they have shares.
    let adds_up = matches!(aggregate.2, Aggregate::Count | Aggregate::Sum);
    let show = match query.show.as_deref() {
        Some("row") if adds_up => Show::Row,
        Some("column") if adds_up => Show::Column,
        Some("total") if adds_up => Show::Total,
        _ => Show::Value,
    };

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
    let filter_column = filter_column.filter(|_| filter_text.is_some());
    match calc.narrowed(set, filter_text.clone()) {
        Ok(narrowed) => filter_text = narrowed,
        Err(message) => problem = Some(message),
    }

    // Totals for each group, in order and only as many as are shown, then
    // the cells for exactly those groups. Each query is small whatever the
    // number of groups, and totals never depend on how many cells fit.
    let mut cells: Vec<(Label, Label, f64)> = Vec::new();
    let mut row_totals: Totals = Vec::new();
    let mut column_totals: Totals = Vec::new();
    let mut grand = None;
    let (mut more_rows, mut more_columns) = (false, false);
    let mut ran = None;
    let label = |v: &Value| v.as_str().map(str::to_string);
    let measured = measure.map(|p| p.name.as_str()).filter(|_| !counting);
    if let (Some(r), Some(c)) = (rows_by, columns_by) {
        let groups = |by: &str, limit: usize| {
            beam_odata::plan_groups(
                set,
                by,
                measured,
                aggregate.2,
                bucket.2,
                filter_text.as_deref(),
                limit as u64,
            )
        };
        let planned = (
            groups(&r.name, MAX_ROWS),
            groups(&c.name, MAX_COLUMNS),
            beam_odata::plan_total(set, measured, aggregate.2, filter_text.as_deref()),
        );
        match planned {
            (Ok(rp), Ok(cp), Ok(gp)) if r.name != c.name => {
                let read = |found: Vec<Vec<Value>>| -> Totals {
                    found
                        .into_iter()
                        .map(|line| (label(&line[0]), line[1].as_f64().unwrap_or(f64::NAN)))
                        .collect()
                };
                let outcome = async {
                    let rows = read(feed::run(&state, rp.sql, &rp.params, 2).await?);
                    let columns = read(feed::run(&state, cp.sql, &cp.params, 2).await?);
                    let total = feed::run(&state, gp.sql, &gp.params, 1).await?;
                    Ok::<_, feed::QueryFailure>((rows, columns, total))
                };
                match outcome.await {
                    Ok((mut rows, mut columns, total)) => {
                        more_rows = rows.len() > MAX_ROWS;
                        more_columns = columns.len() > MAX_COLUMNS;
                        rows.truncate(MAX_ROWS);
                        columns.truncate(MAX_COLUMNS);
                        grand = total.first().and_then(|t| t[0].as_f64());
                        let row_keys: Vec<Label> = rows.iter().map(|t| t.0.clone()).collect();
                        let column_keys: Vec<Label> = columns.iter().map(|t| t.0.clone()).collect();
                        let planned = beam_odata::plan_cells(
                            set,
                            &r.name,
                            &c.name,
                            measured,
                            aggregate.2,
                            bucket.2,
                            filter_text.as_deref(),
                            &row_keys,
                            &column_keys,
                        );
                        ran = planned.as_ref().ok().map(|s| feed::shown_query(&s.sql, &s.params));
                        match planned {
                            Ok(p) => {
                                match feed::run(&state, p.sql, &p.params, 3).await {
                                    Ok(found) => {
                                        cells = found
                                            .into_iter()
                                            .map(|line| {
                                                (label(&line[0]), label(&line[1]), line[2].as_f64().unwrap_or(f64::NAN))
                                            })
                                            .collect();
                                    }
                                    Err(feed::QueryFailure::TimedOut) => problem = Some(feed::TOO_LONG),
                                    Err(_) => problem = Some(
                                        "That summary could not be worked out. Check the filter value and try again.",
                                    ),
                                }
                            }
                            Err(_) => problem = Some("Choose two different columns, and a number column to add up."),
                        }
                        row_totals = rows;
                        column_totals = columns;
                    }
                    Err(feed::QueryFailure::TimedOut) => problem = Some(feed::TOO_LONG),
                    Err(_) => {
                        problem = Some("That summary could not be worked out. Check the filter value and try again.")
                    }
                }
            }
            _ => problem = Some("Choose two different columns, and a number column to add up."),
        }
    } else {
        problem = Some("This dataset needs two columns to make a pivot.");
    }
    let row_labels: Vec<Label> = row_totals.iter().map(|t| t.0.clone()).collect();
    let column_labels: Vec<Label> = column_totals.iter().map(|t| t.0.clone()).collect();
    let raw_cell = |row: &Label, col: &Label| cells.iter().find(|c| c.0 == *row && c.1 == *col).map(|c| c.2);
    let total_of = |list: &[(Label, f64)], label: &Label| list.iter().find(|t| t.0 == *label).map(|t| t.1);
    // Excel's rules: in "% of row" every row total is 100% and a column's
    // total is its share of everything; "% of column" the other way round.
    let cell = |row: &Label, col: &Label| -> Option<f64> {
        let v = raw_cell(row, col);
        match show {
            Show::Value => v,
            Show::Row => share(v, total_of(&row_totals, row)),
            Show::Column => share(v, total_of(&column_totals, col)),
            Show::Total => share(v, grand),
        }
    };
    let row_total = |row: &Label| -> Option<f64> {
        let v = total_of(&row_totals, row);
        match show {
            Show::Value => v,
            Show::Row => share(v, v),
            Show::Column | Show::Total => share(v, grand),
        }
    };
    let column_total = |col: &Label| -> Option<f64> {
        let v = total_of(&column_totals, col);
        match show {
            Show::Value => v,
            Show::Column => share(v, v),
            Show::Row | Show::Total => share(v, grand),
        }
    };
    let grand_shown = match show {
        Show::Value => grand,
        _ => share(grand, grand),
    };
    let text = |v: Option<f64>| match (v, show) {
        (None, _) => "—".to_string(),
        (Some(v), Show::Value) => format_number(v),
        (Some(v), _) => format!("{}%", format_number(v)),
    };
    let largest = row_labels
        .iter()
        .flat_map(|r| column_labels.iter().map(move |c| (r, c)))
        .filter_map(|(r, c)| cell(r, c))
        .map(f64::abs)
        .filter(|v| v.is_finite())
        .fold(0.0, f64::max);
    let what = match (counting, measure) {
        (false, Some(m)) => format!("{} {}", aggregate.1, m.name),
        _ => "Number of rows".to_string(),
    };
    let named = |p: Option<&Property>| match p {
        Some(p) if is_date(p) => format!("{} ({})", p.name, bucket.1),
        Some(p) => p.name.clone(),
        None => String::new(),
    };
    let mut carried: Vec<(&str, &str)> = match filter_column {
        Some(p) => vec![
            ("column", p.name.as_str()),
            ("op", op.as_str()),
            ("value", filter_value.as_str()),
        ],
        None => Vec::new(),
    };
    carried.extend(calc.and_pairs());
    carried.extend(calc.calc_pairs());
    // A row label opens the rows behind it, when the label is the value: the
    // same ones the figures count. A view holds two conditions, so with two
    // already there is no room for the label.
    let rows_link = |label: &Label| -> Option<String> {
        let r = rows_by?;
        let label = label.as_deref()?;
        if r.edm != EdmType::String || (filter_column.is_some() && calc.and.is_some()) {
            return None;
        }
        let mut rows = calc.clone();
        if let Some(p) = filter_column {
            rows.and = Some((p.name.clone(), op.clone(), filter_value.clone()));
        }
        (rows.column, rows.op, rows.value) = (Some(r.name.clone()), Some("eq".into()), Some(label.into()));
        Some(format!("/datasets/{}?{}", set.name, table::view_query(&rows, 1, None)))
    };

    let title = format!("{} by {} and {}", what, named(rows_by), named(columns_by));
    if query.download.as_deref() == Some("xlsx") {
        let grid = Grid {
            title: &title,
            corner: format!("{} / {}", named(rows_by), named(columns_by)),
            rows: &row_labels,
            columns: &column_labels,
            percent: show != Show::Value,
        };
        let filter = filter_text.clone();
        let built = grid.workbook(
            &set.name,
            filter.as_deref(),
            &cell,
            &row_total,
            &column_total,
            grand_shown,
        );
        return match built {
            Ok(bytes) => crate::export::attachment(
                bytes,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                &format!("{}_pivot.xlsx", set.name),
            ),
            Err(_) => web::message_page(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Something went wrong",
                "The download could not be prepared.",
            ),
        };
    }
    let download = {
        let mut q = form_urlencoded::Serializer::new(String::new());
        for (key, value) in &pairs {
            if key != "download" {
                q.append_pair(key, value);
            }
        }
        q.append_pair("download", "xlsx");
        format!("/datasets/{}/pivot?{}", set.name, q.finish())
    };
    let body = html! {
        p.crumbs { a href="/" { "Home" } " / " (set.name) }
        h1 { (set.name) }
        (table::dataset_tabs(set, Tab::Pivot, &carried, table::can_manage(&signed, &entry)))
        (crate::practice::panel(&state, &signed, &uri, &[&set.name]))
        (crate::fresh::line(&state, &set.name))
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
            label for="show" { "as" }
            select #show name="show" {
                option value="value" selected[show == Show::Value] { "values" }
                option value="row" selected[show == Show::Row] { "% of row" }
                option value="column" selected[show == Show::Column] { "% of column" }
                option value="total" selected[show == Show::Total] { "% of grand total" }
            }
            button type="submit" { "Show" }
        }
        @if filter_text.is_some() { (table::only_some(filter_column, &calc)) }
        @if query.show.as_deref().is_some_and(|s| s != "value") && show == Show::Value {
            p.hint { "Shares are shown for counts and sums, which add up to a total." }
        }
        @if let Some(problem) = problem { p.notice.error role="alert" { (problem) } }
        @if !row_labels.is_empty() {
            section.panel {
                div.titlebar {
                    h2 { (title) }
                    div.actions { a.button.quiet href=(download) download { "Download Excel" } }
                }
                @if more_columns || more_rows {
                    p.hint {
                        @if more_columns { "Only the first " (column_labels.len()) " columns are shown. " }
                        @if more_rows { "Only the first " (row_labels.len()) " rows are shown. " }
                        "Totals always cover every row; filter the data to see the rest."
                    }
                }
                div.tablewrap tabindex="0" role="region" aria-label="Pivot table" { table.pivot {
                    thead { tr {
                        th scope="col" { (named(rows_by)) " \u{2193} / " (named(columns_by)) " \u{2192}" }
                        @for col in &column_labels { th.num scope="col" class=[col.is_none().then_some("blank")] { (shown(col)) } }
                        th.num.total.row-total scope="col" { "Total" }
                    } }
                    tbody {
                        @for row in &row_labels {
                            tr {
                                th scope="row" {
                                    @match rows_link(row) {
                                        Some(href) => a href=(href) { (shown(row)) },
                                        None => span class=[row.is_none().then_some("blank")] { (shown(row)) },
                                    }
                                }
                                @for col in &column_labels {
                                    @match cell(row, col) {
                                        Some(v) => td class={ "num " (shade(v, largest)) } { (text(Some(v))) },
                                        None => td.num.null { "—" },
                                    }
                                }
                                td.num.total.row-total { (text(row_total(row))) }
                            }
                        }
                    }
                    tfoot { tr {
                        th scope="row" { "Total" }
                        @for col in &column_labels { td.num.total { (text(column_total(col))) } }
                        td.num.total.row-total { (text(grand_shown)) }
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

/// A pivot as shown, for writing to a workbook.
struct Grid<'a> {
    title: &'a str,
    corner: String,
    rows: &'a [Label],
    columns: &'a [Label],
    /// Figures are percentages, written as fractions with a % format so
    /// Excel, Power BI and Sheets see numbers, not text.
    percent: bool,
}

impl Grid<'_> {
    #[allow(clippy::too_many_arguments)]
    fn workbook(
        &self,
        dataset: &str,
        filter: Option<&str>,
        cell: &dyn Fn(&Label, &Label) -> Option<f64>,
        row_total: &dyn Fn(&Label) -> Option<f64>,
        column_total: &dyn Fn(&Label) -> Option<f64>,
        grand: Option<f64>,
    ) -> Result<Vec<u8>, rust_xlsxwriter::XlsxError> {
        use rust_xlsxwriter::{Format, Workbook};
        let mut book = Workbook::new();
        let bold = Format::new().set_bold();
        let number = if self.percent {
            Format::new().set_num_format("0.00%")
        } else {
            Format::new().set_num_format("#,##0.##")
        };
        let total = number.clone().set_bold();
        let sheet = book.add_worksheet().set_name("Pivot")?;
        // People's labels are written as text, never as formulas.
        // Excel refuses a cell over 32,767 characters, so every label fits.
        let fit = crate::present::fits_a_cell;
        sheet.write_string_with_format(0, 0, fit(self.title), &bold)?;
        sheet.write_string_with_format(2, 0, fit(&self.corner), &bold)?;
        let last = self.columns.len() as u16 + 1;
        for (i, col) in self.columns.iter().enumerate() {
            sheet.write_string_with_format(2, i as u16 + 1, fit(shown(col)), &bold)?;
        }
        sheet.write_string_with_format(2, last, "Total", &bold)?;
        let put = |sheet: &mut rust_xlsxwriter::Worksheet, r: u32, c: u16, v: Option<f64>, f: &Format| match v {
            Some(v) if v.is_finite() => sheet
                .write_number_with_format(r, c, if self.percent { v / 100.0 } else { v }, f)
                .map(|_| ()),
            _ => Ok(()),
        };
        for (i, row) in self.rows.iter().enumerate() {
            let r = 3 + i as u32;
            sheet.write_string_with_format(r, 0, fit(shown(row)), &bold)?;
            for (j, col) in self.columns.iter().enumerate() {
                put(sheet, r, j as u16 + 1, cell(row, col), &number)?;
            }
            put(sheet, r, last, row_total(row), &total)?;
        }
        let r = 3 + self.rows.len() as u32;
        sheet.write_string_with_format(r, 0, "Total", &bold)?;
        for (j, col) in self.columns.iter().enumerate() {
            put(sheet, r, j as u16 + 1, column_total(col), &total)?;
        }
        put(sheet, r, last, grand, &total)?;
        sheet.set_freeze_panes(3, 1)?;
        sheet.autofit();
        let about = book.add_worksheet().set_name("About")?;
        let lines = [
            ("Dataset", dataset.to_string()),
            ("Pivot", fit(self.title)),
            ("Filter", filter.unwrap_or("none: every row").to_string()),
            (
                "Totals",
                "Worked out from the rows, not by adding up the cells, so they are right for averages and smallest or largest values too.".to_string(),
            ),
        ];
        for (i, (key, value)) in lines.iter().enumerate() {
            about.write_string_with_format(i as u32, 0, *key, &bold)?;
            about.write_string(i as u32, 1, value)?;
        }
        about.set_column_width(1, 90)?;
        book.save_to_buffer()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shades_rise_with_size_and_empty_groups_have_their_own_key() {
        assert_eq!(shade(0.0, 10.0), "heat-0");
        assert_eq!(shade(1.0, 10.0), "heat-1");
        assert_eq!(shade(10.0, 10.0), "heat-5");
        assert_eq!(shade(-10.0, 10.0), "heat-5", "by size, whatever the sign");
        assert_eq!(shown(&None), "(empty)");
        assert_eq!(
            shown(&Some("(empty)".into())),
            "(empty)",
            "written the same, kept apart by key"
        );
    }
}
