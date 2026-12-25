//! Downloads: the current Table view as CSV or as an Excel workbook.
//!
//! The rows are exactly the ones on screen across every page: same filter,
//! same sort, same columns. Larger results are refused with an explanation
//! rather than quietly cut short.

use crate::app::AppState;
use crate::catalog;
use crate::feed;
use crate::table::{self, readable_timestamp, TableQuery};
use crate::uploads::csv_field;
use crate::web::{message_page, require_signed_in};
use axum::extract::{Path, Query, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use beam_odata::{EdmType, Property};
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook};
use serde_json::Value;
use std::sync::Arc;

/// Most rows one download may hold. Larger data belongs in Excel or Power BI
/// through the feed, which pages through any number of rows.
pub const EXPORT_LIMIT: u64 = 100_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Csv,
    Excel,
}

/// Neutralises text that a spreadsheet would run as a formula when the CSV
/// is opened (OWASP "CSV injection"): such cells gain a leading apostrophe.
fn csv_text(text: &str) -> String {
    // Spreadsheets skip leading spaces before deciding a cell is a formula.
    let risky = text
        .trim_start_matches(' ')
        .starts_with(['=', '+', '-', '@', '\t', '\r']);
    csv_field(&if risky { format!("'{text}") } else { text.to_string() })
}

/// Excel's own limits on a sheet. Exceeding them would make the file fail to
/// build or open, so the person is told why instead.
fn excel_limit(columns: &[Property], rows: &[Vec<Value>]) -> Option<&'static str> {
    const MAX_COLUMNS: usize = 16_384;
    const MAX_CELL_CHARACTERS: usize = 32_767;
    if columns.len() > MAX_COLUMNS {
        return Some("Excel sheets hold at most 16,384 columns. Choose fewer columns, or use Download CSV.");
    }
    let too_long = rows.iter().flatten().any(|value| match value {
        Value::String(text) => text.chars().count() > MAX_CELL_CHARACTERS,
        _ => false,
    });
    too_long.then_some(
        "A cell in this view is longer than Excel allows (32,767 characters). Use Download CSV, which keeps it whole.",
    )
}

pub fn to_csv(columns: &[Property], rows: &[Vec<Value>]) -> Vec<u8> {
    let mut out = String::new();
    let header: Vec<String> = columns.iter().map(|c| csv_text(&c.name)).collect();
    out.push_str(&header.join(","));
    out.push_str("\r\n");
    for row in rows {
        let fields: Vec<String> = row
            .iter()
            .zip(columns)
            .map(|(value, column)| match value {
                Value::Null => String::new(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                Value::String(s) if column.edm == EdmType::DateTimeOffset => readable_timestamp(s),
                Value::String(s) => csv_text(s),
                other => csv_text(&other.to_string()),
            })
            .collect();
        out.push_str(&fields.join(","));
        out.push_str("\r\n");
    }
    // A byte-order mark so Excel opens non-English text correctly.
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(out.as_bytes());
    bytes
}

/// What a workbook says about its own data on its "About" sheet, so a
/// copy passed around in Excel, Power BI or Google Sheets still says where
/// it came from and what each column means.
#[derive(Debug, Clone, Default)]
pub struct About {
    pub dataset: String,
    /// What one row is, from the dataset's description or the model.
    pub description: Option<String>,
    /// The filter in force, in words, if any.
    pub filter: Option<String>,
    pub sort: Option<String>,
    /// UTC, when the file was made.
    pub made_at: String,
    /// When the data was last changed, if known.
    pub as_of: Option<String>,
    /// Per column: its meaning, if written.
    pub meanings: Vec<(String, String)>,
}

/// Plain words for a column's type.
fn type_words(edm: EdmType) -> &'static str {
    match edm {
        EdmType::Boolean => "Yes / no",
        EdmType::Int32 | EdmType::Int64 => "Whole number",
        EdmType::Double | EdmType::Decimal { .. } => "Number",
        EdmType::String => "Text",
        EdmType::Date => "Date",
        EdmType::DateTimeOffset => "Date and time (UTC)",
    }
}

/// Excel keeps 15 significant digits and silently turns the rest into
/// zeros, so a whole number with more is written as text, exactly.
const EXCEL_DIGITS: f64 = 1e15;

/// A name for the Excel table: one that is not also a cell address
/// ("q1", "ab12") or the R/C shorthand, which Excel refuses.
fn table_name(dataset: &str) -> String {
    let letters = dataset.trim_end_matches(|c: char| c.is_ascii_digit());
    let cell_like = letters.len() < dataset.len()
        && !letters.is_empty()
        && letters.len() <= 3
        && letters.chars().all(|c| c.is_ascii_alphabetic());
    let mut name: String = dataset
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() || !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        name.insert_str(0, "t_");
    }
    if cell_like || ["r", "c"].contains(&name.to_ascii_lowercase().as_str()) {
        name.push_str("_data");
    }
    name.chars().take(255).collect()
}

pub fn to_excel(
    sheet_name: &str,
    columns: &[Property],
    rows: &[Vec<Value>],
    about: &About,
) -> Result<Vec<u8>, rust_xlsxwriter::XlsxError> {
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.set_name(sheet_name.chars().take(31).collect::<String>())?;
    let bold = Format::new().set_bold();
    let date = Format::new().set_num_format("yyyy-mm-dd");
    let datetime = Format::new().set_num_format("yyyy-mm-dd hh:mm:ss");
    for (index, column) in columns.iter().enumerate() {
        sheet.write_string_with_format(0, index as u16, &column.name, &bold)?;
    }
    for (row_index, row) in rows.iter().enumerate() {
        let r = row_index as u32 + 1;
        for (index, (value, column)) in row.iter().zip(columns).enumerate() {
            let c = index as u16;
            match value {
                Value::Null => {}
                Value::Bool(b) => {
                    sheet.write_boolean(r, c, *b)?;
                }
                Value::Number(n) => match n.as_f64() {
                    // Whole numbers of 16 digits or more lose digits in Excel.
                    Some(f) if !(f.fract() == 0.0 && f.abs() >= EXCEL_DIGITS) => {
                        sheet.write_number(r, c, f)?;
                    }
                    _ => {
                        sheet.write_string(r, c, n.to_string())?;
                    }
                },
                Value::String(s) if matches!(column.edm, EdmType::Date | EdmType::DateTimeOffset) => {
                    let text = readable_timestamp(s);
                    let shown = text.split('.').next().unwrap_or(&text);
                    match ExcelDateTime::parse_from_str(shown) {
                        Ok(when) if column.edm == EdmType::Date => {
                            sheet.write_datetime_with_format(r, c, &when, &date)?
                        }
                        Ok(when) => sheet.write_datetime_with_format(r, c, &when, &datetime)?,
                        Err(_) => sheet.write_string(r, c, s)?,
                    };
                }
                // Written as text, never as a formula, whatever it starts with.
                Value::String(s) => {
                    sheet.write_string(r, c, s)?;
                }
                other => {
                    sheet.write_string(r, c, other.to_string())?;
                }
            }
        }
    }
    if !columns.is_empty() {
        sheet.set_freeze_panes(1, 0)?;
        if rows.is_empty() {
            sheet.autofilter(0, 0, 0, columns.len() as u16 - 1)?;
        } else {
            // A named table: Power BI lists it by name and refreshes it
            // reliably, and Google Sheets imports it as a table of its own.
            let headers: Vec<rust_xlsxwriter::TableColumn> = columns
                .iter()
                .map(|c| rust_xlsxwriter::TableColumn::new().set_header(&c.name))
                .collect();
            let table = rust_xlsxwriter::Table::new()
                .set_name(table_name(&about.dataset))
                .set_columns(&headers);
            sheet.add_table(0, 0, rows.len() as u32, columns.len() as u16 - 1, &table)?;
        }
        sheet.autofit();
    }
    // Everything a reader needs to trust the copy, written as text only.
    let info = workbook.add_worksheet().set_name("About")?;
    let wrap = Format::new().set_text_wrap();
    let mut line = 0u32;
    let mut pair =
        |info: &mut rust_xlsxwriter::Worksheet, key: &str, value: &str| -> Result<(), rust_xlsxwriter::XlsxError> {
            info.write_string_with_format(line, 0, key, &bold)?;
            info.write_string_with_format(line, 1, value, &wrap)?;
            line += 1;
            Ok(())
        };
    pair(info, "Dataset", &about.dataset)?;
    if let Some(text) = &about.description {
        pair(info, "What one row is", text)?;
    }
    pair(info, "Rows", &rows.len().to_string())?;
    pair(info, "Filter", about.filter.as_deref().unwrap_or("none: every row"))?;
    if let Some(sort) = &about.sort {
        pair(info, "Sorted by", sort)?;
    }
    if let Some(as_of) = &about.as_of {
        pair(info, "Data from", as_of)?;
    }
    pair(info, "Made", &format!("{} UTC, from Open Beam", about.made_at))?;
    pair(
        info,
        "Note",
        "Long numbers (16 digits or more) are written as text so no digit is lost; Excel keeps only 15.",
    )?;
    line += 1;
    for (column, heading) in ["Column", "Type", "Meaning"].iter().enumerate() {
        info.write_string_with_format(line, column as u16, *heading, &bold)?;
    }
    for column in columns {
        line += 1;
        info.write_string(line, 0, &column.name)?;
        info.write_string(line, 1, type_words(column.edm))?;
        if let Some((_, meaning)) = about.meanings.iter().find(|(c, _)| *c == column.name) {
            info.write_string_with_format(line, 2, meaning, &wrap)?;
        }
    }
    info.set_column_width(0, 22)?;
    info.set_column_width(1, 22)?;
    info.set_column_width(2, 70)?;
    workbook.save_to_buffer()
}

pub async fn csv(
    state: State<Arc<AppState>>,
    name: Path<String>,
    pairs: Query<Vec<(String, String)>>,
    headers: HeaderMap,
) -> Response {
    export(state, name, pairs, headers, Kind::Csv).await
}

pub async fn excel(
    state: State<Arc<AppState>>,
    name: Path<String>,
    pairs: Query<Vec<(String, String)>>,
    headers: HeaderMap,
) -> Response {
    export(state, name, pairs, headers, Kind::Excel).await
}

async fn export(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
    headers: HeaderMap,
    kind: Kind,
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
    let calculated = match query.calculated(&entry.set) {
        Ok(set) => set,
        Err(why) => return message_page(StatusCode::BAD_REQUEST, "Nothing to download", &why),
    };
    let set = &calculated;
    let view = table::view(set, &query);
    if let Some(problem) = view.problem {
        return message_page(StatusCode::BAD_REQUEST, "Nothing to download", problem);
    }
    let mut options = view.options(set);
    options.push(("$top".into(), EXPORT_LIMIT.to_string()));
    let failed = || {
        message_page(
            StatusCode::BAD_REQUEST,
            "Nothing to download",
            "That view could not be read. Go back and check the filter.",
        )
    };
    let Ok(plan) = beam_odata::plan(set, &options, EXPORT_LIMIT) else {
        return failed();
    };
    let as_of = crate::fresh::as_of(&state, &name).map(|at| crate::fresh::readable(&at));
    let rows = match feed::run(&state, plan.rows_sql, &plan.rows_params, plan.columns.len()).await {
        Ok(rows) => rows,
        Err(feed::QueryFailure::TimedOut) => {
            return message_page(StatusCode::SERVICE_UNAVAILABLE, "That took too long", feed::TOO_LONG)
        }
        Err(_) => return failed(),
    };
    if rows.len() as u64 > EXPORT_LIMIT {
        return message_page(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Too many rows to download",
            "Downloads hold up to 100,000 rows. Filter the table first, or connect Excel or Power BI to the data feed, which has no limit.",
        );
    }
    if kind == Kind::Excel {
        if let Some(problem) = excel_limit(&plan.columns, &rows) {
            return message_page(StatusCode::BAD_REQUEST, "This view does not fit in Excel", problem);
        }
    }
    let columns = plan.columns;
    let set_name = set.name.clone();
    let notes = state.accounts.notes(&set.name).unwrap_or_default();
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let about = About {
        dataset: set.name.clone(),
        description: notes.iter().find(|n| n.column.is_empty()).map(|n| n.text.clone()),
        filter: view.filter.clone(),
        sort: view.sort.map(|c| {
            format!(
                "{c}, {}",
                if view.descending {
                    "largest or latest first"
                } else {
                    "smallest or earliest first"
                }
            )
        }),
        made_at: crate::net::rfc3339(seconds)
            .replace('T', " ")
            .trim_end_matches('Z')
            .to_string(),
        as_of,
        meanings: notes
            .iter()
            .filter(|n| !n.column.is_empty())
            .map(|n| (n.column.clone(), n.text.clone()))
            .chain(
                query
                    .calc
                    .iter()
                    .map(|(name, formula)| (name.clone(), format!("Calculated: {formula}"))),
            )
            .collect(),
    };
    let built = tokio::task::spawn_blocking(move || match kind {
        Kind::Csv => Ok(to_csv(&columns, &rows)),
        Kind::Excel => to_excel(&set_name, &columns, &rows, &about).map_err(|e| e.to_string()),
    })
    .await;
    let Ok(Ok(bytes)) = built else {
        return message_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong",
            "The download could not be prepared.",
        );
    };
    let (content_type, extension) = match kind {
        Kind::Csv => ("text/csv; charset=utf-8", "csv"),
        Kind::Excel => (
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "xlsx",
        ),
    };
    // Dataset names are plain identifiers, so they are safe inside the header.
    let disposition = HeaderValue::from_str(&format!("attachment; filename=\"{}.{extension}\"", set.name))
        .unwrap_or(HeaderValue::from_static("attachment"));
    (
        [
            (CONTENT_TYPE, HeaderValue::from_static(content_type)),
            (CONTENT_DISPOSITION, disposition),
        ],
        bytes,
    )
        .into_response()
}

/// A file to download, named `file_name` (a plain name made by the server).
pub fn attachment(bytes: Vec<u8>, content_type: &'static str, file_name: &str) -> Response {
    let disposition = HeaderValue::from_str(&format!("attachment; filename=\"{file_name}\""))
        .unwrap_or(HeaderValue::from_static("attachment"));
    (
        [
            (CONTENT_TYPE, HeaderValue::from_static(content_type)),
            (CONTENT_DISPOSITION, disposition),
        ],
        bytes,
    )
        .into_response()
}

/// A Power BI Desktop connection file (.pbids): opening it starts Power
/// BI on this server's data feed, asks for the Open Beam sign-in, and lists
/// the datasets to choose from. It holds the address only, never a
/// password, and names the feed's root so scheduled refresh can test the
/// connection (Microsoft Learn, "Use PBIDS files to get data").
pub async fn pbids(state: State<Arc<AppState>>, Path(name): Path<String>, headers: HeaderMap) -> Response {
    let State(state) = state;
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if catalog::find(&state, &signed.session.account, &name).is_none() {
        return message_page(
            StatusCode::NOT_FOUND,
            "Dataset not found",
            "There is no dataset with that name.",
        );
    }
    let body = serde_json::json!({
        "version": "0.1",
        "connections": [{
            "details": {
                "protocol": "odata",
                "address": { "url": format!("{}/odata/", feed::base_url(&state, &headers)) }
            },
            "mode": "Import"
        }]
    });
    let disposition = HeaderValue::from_str(&format!("attachment; filename=\"{name}.pbids\""))
        .unwrap_or(HeaderValue::from_static("attachment"));
    (
        [
            (CONTENT_TYPE, HeaderValue::from_static("application/json")),
            (CONTENT_DISPOSITION, disposition),
        ],
        body.to_string(),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn columns() -> Vec<Property> {
        let p = |name: &str, edm| Property { name: name.into(), edm };
        vec![
            p("name", EdmType::String),
            p("amount", EdmType::Double),
            p("when", EdmType::DateTimeOffset),
            p("ok", EdmType::Boolean),
        ]
    }

    #[test]
    fn csv_neutralises_formulas_but_not_negative_numbers() {
        let rows = vec![
            vec![
                json!("=HYPERLINK(\"http://evil\")"),
                json!(-5),
                json!("2025-01-07T09:15:00.000000Z"),
                json!(true),
            ],
            vec![json!("@SUM(A1)"), Value::Null, Value::Null, json!(false)],
            vec![json!("plain, with comma"), json!(1.5), Value::Null, Value::Null],
        ];
        let text = String::from_utf8(to_csv(&columns(), &rows)[3..].to_vec()).unwrap();
        assert_eq!(
            text,
            "name,amount,when,ok\r\n\
             \"'=HYPERLINK(\"\"http://evil\"\")\",-5,2025-01-07 09:15:00,true\r\n\
             '@SUM(A1),,,false\r\n\
             \"plain, with comma\",1.5,,\r\n"
        );
    }

    #[test]
    fn excel_files_are_real_workbooks_that_read_back() {
        use calamine::{Data, Reader, Xlsx};
        let rows = vec![vec![
            json!("=1+1"),
            json!(12.5),
            json!("2025-01-07T09:15:00.000000Z"),
            json!(true),
        ]];
        let about = About {
            dataset: "q1".into(),
            filter: Some("region eq 'EU'".into()),
            meanings: vec![("amount".into(), "Money taken, in euros.".into())],
            ..About::default()
        };
        let bytes = to_excel(
            "a_very_long_dataset_name_that_exceeds_the_limit",
            &columns(),
            &rows,
            &about,
        )
        .unwrap();
        assert!(bytes.starts_with(b"PK\x03\x04"));
        let mut workbook: Xlsx<_> = calamine::open_workbook_from_rs(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(
            workbook.sheet_names(),
            vec!["a_very_long_dataset_name_that_e".to_string(), "About".to_string()]
        );
        // The data is a named table, which Power BI and Google Sheets read
        // as one; "q1" alone would be a cell address, which Excel refuses.
        workbook.load_tables().unwrap();
        assert_eq!(workbook.table_names(), vec!["q1_data"]);
        let about = workbook.worksheet_range("About").unwrap();
        let text: Vec<String> = about.rows().flatten().map(|c| c.to_string()).collect();
        for expected in [
            "region eq 'EU'",
            "Money taken, in euros.",
            "Date and time (UTC)",
            "Yes / no",
        ] {
            assert!(text.iter().any(|t| t == expected), "About lacks {expected}: {text:?}");
        }
        let range = workbook.worksheet_range_at(0).unwrap().unwrap();
        assert_eq!(range.get((0, 1)), Some(&Data::String("amount".into())));
        assert_eq!(
            range.get((1, 0)),
            Some(&Data::String("=1+1".into())),
            "text, not a formula"
        );
        assert_eq!(range.get((1, 1)), Some(&Data::Float(12.5)));
        assert_eq!(range.get((1, 3)), Some(&Data::Bool(true)));
        let Some(Data::DateTime(when)) = range.get((1, 2)) else {
            panic!("expected a date")
        };
        assert_eq!(when.to_ymd_hms_milli(), (2025, 1, 7, 9, 15, 0, 0));
    }

    #[test]
    fn long_whole_numbers_are_written_as_text_so_no_digit_is_lost() {
        use calamine::{Data, Reader, Xlsx};
        let one = vec![Property {
            name: "id".into(),
            edm: EdmType::Int64,
        }];
        let rows = vec![vec![json!(1234567890123456_i64)], vec![json!(123456789012345_i64)]];
        let bytes = to_excel("ids", &one, &rows, &About::default()).unwrap();
        let mut workbook: Xlsx<_> = calamine::open_workbook_from_rs(std::io::Cursor::new(bytes)).unwrap();
        let range = workbook.worksheet_range_at(0).unwrap().unwrap();
        assert_eq!(
            range.get((1, 0)),
            Some(&Data::String("1234567890123456".into())),
            "16 digits: text"
        );
        assert_eq!(
            range.get((2, 0)),
            Some(&Data::Float(123456789012345.0)),
            "15 digits: a number"
        );
        for (dataset, table) in [
            ("sales", "sales"),
            ("ab12", "ab12_data"),
            ("r", "r_data"),
            ("2024", "t_2024"),
        ] {
            assert_eq!(table_name(dataset), table);
        }
    }

    #[test]
    fn spaces_do_not_hide_a_formula_and_excel_limits_are_explained() {
        assert_eq!(csv_text(" =1+1"), "' =1+1");
        assert_eq!(csv_text("  @x"), "'  @x");
        assert_eq!(csv_text(" plain"), "\" plain\"");
        let long = vec![vec![json!("x".repeat(32_768))]];
        let one = vec![Property {
            name: "a".into(),
            edm: EdmType::String,
        }];
        assert!(excel_limit(&one, &long).unwrap().contains("32,767"));
        assert!(excel_limit(&one, &[vec![json!("short")]]).is_none());
        let wide: Vec<Property> = (0..16_385)
            .map(|n| Property {
                name: format!("c{n}"),
                edm: EdmType::Double,
            })
            .collect();
        assert!(excel_limit(&wide, &[]).unwrap().contains("16,384"));
    }
}
