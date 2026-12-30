//! Adding data from the browser, and sharing it with colleagues.
//!
//! An upload is checked, written under a name the server chooses, parsed once
//! by the engine, and only then recorded as belonging to the person who added
//! it. Nothing an uploader types becomes part of a file path.

// Handlers return the page to show as the `Err` side of small helpers.
#![allow(clippy::result_large_err)]

use crate::app::AppState;
use crate::auth::Signed;
use crate::catalog::{self, Entry};
use crate::lines;
use crate::table::{self, Tab};
use crate::web::{check_csrf, layout, message_page, notice, page, redirect, require_signed_in};
use axum::extract::{Form, Multipart, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use beam_accounts::{Account, AccountError, Draft, Upload};
use beam_engine::Format;
use maud::html;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::sync::Arc;

/// Largest unpacked size accepted for an Excel workbook. Workbooks are zip
/// archives; this refuses ones that declare an implausible unpacked size.
const MAX_XLSX_ENTRIES: usize = 10_000;
/// Longest tag or run of text accepted inside a workbook part.
const MAX_XML_RUN: usize = 4 * 1024 * 1024;

type App = State<Arc<AppState>>;

/// What kind of file was sent, judged by its name and confirmed by its bytes.
#[derive(Debug, PartialEq, Eq)]
pub enum Kind {
    Csv,
    Parquet,
    Excel,
}

fn kind_of(file_name: &str, bytes: &[u8]) -> Result<Kind, &'static str> {
    let extension = file_name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    let kind = match extension.as_str() {
        "csv" | "tsv" | "txt" => Kind::Csv,
        "parquet" => Kind::Parquet,
        "xlsx" => Kind::Excel,
        "xls" => return Err("Older .xls workbooks are not supported. Save it as .xlsx in Excel and try again."),
        _ => return Err("Choose a CSV, Excel (.xlsx) or Parquet file."),
    };
    if bytes.is_empty() {
        return Err("That file is empty.");
    }
    let looks_right = match kind {
        Kind::Csv => !bytes.iter().take(64 * 1024).any(|b| *b == 0),
        Kind::Parquet => bytes.starts_with(b"PAR1") && bytes.ends_with(b"PAR1"),
        Kind::Excel => bytes.starts_with(b"PK\x03\x04"),
    };
    if looks_right {
        Ok(kind)
    } else {
        Err("That file's contents do not match its name. Check it opens in its usual program.")
    }
}

/// Quotes one CSV field when it needs it.
pub fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) || text.starts_with(' ') || text.ends_with(' ') {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

/// Most cells, counting the empty ones, a converted sheet may expand to. A
/// workbook can name a far corner such as XFD1048576 in a few bytes; without
/// this bound that would become billions of empty cells.
const MAX_SHEET_CELLS: u64 = 50_000_000;
/// Most cells holding a value that a sheet may contain.
const MAX_FILLED_CELLS: usize = 10_000_000;
/// However sparse, a sheet may always fill a grid this size.
const SMALL_GRID_CELLS: u64 = 1_000_000;
/// Beyond that, empty cells allowed for each filled one. Real sheets are
/// mostly filled; a few values scattered across a huge grid would otherwise
/// turn a few kilobytes into tens of megabytes of empty fields.
const EMPTY_PER_FILLED: u64 = 16;

fn cell_text(cell: &calamine::DataRef<'_>) -> Option<String> {
    use calamine::DataRef;
    Some(match cell {
        DataRef::Empty | DataRef::Error(_) => return None,
        DataRef::String(s) | DataRef::DateTimeIso(s) | DataRef::DurationIso(s) => csv_field(s),
        DataRef::SharedString(s) => csv_field(s),
        DataRef::Int(i) => i.to_string(),
        DataRef::Float(f) => f.to_string(),
        DataRef::Bool(b) => b.to_string(),
        DataRef::DateTime(dt) if dt.is_datetime() => {
            let (y, mo, d, h, mi, s, _) = dt.to_ymd_hms_milli();
            if dt.as_f64() < 1.0 {
                // A time of day with no date.
                format!("{h:02}:{mi:02}:{s:02}")
            } else if (h, mi, s) == (0, 0, 0) {
                format!("{y:04}-{mo:02}-{d:02}")
            } else {
                format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
            }
        }
        DataRef::DateTime(dt) => dt.as_f64().to_string(),
    })
}

/// Converts the first sheet of a workbook to CSV for the engine to read.
///
/// Cells are read one at a time, and the sheet's extent is known, and
/// bounded, before anything is built; at most one row is held at a time.
/// The result may be at most `max_bytes`, the same limit a CSV upload has.
/// Also returns the row of the sheet that the CSV starts at.
fn excel_to_csv(bytes: &[u8], max_bytes: usize) -> Result<(Vec<u8>, u64), &'static str> {
    use calamine::{Reader, Xlsx};
    let unreadable = "That workbook could not be read. Check it opens in Excel.";
    let too_large = "That workbook is too large to add.";
    // One workbook at a time: a conversion can briefly need several times
    // the file's unpacked size in memory, and uploads at once would add up.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| unreadable)?;
        if archive.len() > MAX_XLSX_ENTRIES {
            return Err(too_large);
        }
        // The XML reader holds one tag or one run of text in memory at a
        // time, and briefly needs several times its size. A cell holds at
        // most 32,767 characters, so a far longer run is refused before the
        // workbook is opened. Each part is unpacked once to check; the zip
        // reader stops at the size the part declares.
        let mut unpacked: u64 = 0;
        let mut shared_strings: u64 = 0;
        let mut chunk = vec![0u8; 64 * 1024];
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).map_err(|_| unreadable)?;
            unpacked = unpacked.saturating_add(entry.size());
            // Always found under this name; it is read whole, and can hold
            // no more text than the CSV it becomes.
            if entry
                .name()
                .is_ok_and(|n| n.to_ascii_lowercase().ends_with("sharedstrings.xml"))
            {
                shared_strings = shared_strings.saturating_add(entry.size());
            }
            if unpacked > beam_engine::MAX_UNPACKED_UPLOAD || shared_strings > (max_bytes as u64).saturating_mul(2) {
                return Err(too_large);
            }
            let mut run: usize = 0;
            loop {
                let n = std::io::Read::read(&mut entry, &mut chunk).map_err(|_| unreadable)?;
                if n == 0 {
                    break;
                }
                for &byte in &chunk[..n] {
                    run = if byte == b'<' || byte == b'>' { 0 } else { run + 1 };
                    if run > MAX_XML_RUN {
                        return Err(too_large);
                    }
                }
            }
        }
    }
    let mut workbook: Xlsx<_> = calamine::open_workbook_from_rs(Cursor::new(bytes)).map_err(|_| unreadable)?;
    let first = workbook
        .sheet_names()
        .first()
        .cloned()
        .ok_or("That workbook has no sheets.")?;
    let filled = |cell: &calamine::DataRef<'_>| !matches!(cell, calamine::DataRef::Empty | calamine::DataRef::Error(_));
    // The sheet is read twice so no more than one row is ever held: once for
    // where its values are, once to write them out.
    let (mut count, mut previous_row) = (0u64, 0u32);
    let (mut top, mut left, mut bottom, mut right) = (u32::MAX, u32::MAX, 0u32, 0u32);
    let mut reader = workbook.worksheet_cells_reader(&first).map_err(|_| unreadable)?;
    while let Some(cell) = reader.next_cell().map_err(|_| unreadable)? {
        if !filled(cell.get_value()) {
            continue;
        }
        count += 1;
        if count > MAX_FILLED_CELLS as u64 {
            return Err(too_large);
        }
        let (row, col) = cell.get_position();
        if row < previous_row {
            return Err("That sheet stores its rows out of order. Open it in a spreadsheet program, save it again and try once more.");
        }
        previous_row = row;
        (top, left) = (top.min(row), left.min(col));
        (bottom, right) = (bottom.max(row), right.max(col));
    }
    drop(reader);
    if count == 0 {
        return Err("The first sheet of that workbook is empty.");
    }
    let width = u64::from(right - left) + 1;
    let height = u64::from(bottom - top) + 1;
    if width > beam_engine::MAX_UPLOAD_COLUMNS as u64 {
        return Err("That sheet has more columns than Open Beam accepts (1,000).");
    }
    let grid = width.saturating_mul(height);
    if grid > MAX_SHEET_CELLS || grid > count.saturating_mul(EMPTY_PER_FILLED).saturating_add(SMALL_GRID_CELLS) {
        return Err(too_large);
    }
    let mut out = Vec::new();
    let mut fields = vec![String::new(); width as usize];
    let mut row = top;
    let write_row = |fields: &mut Vec<String>, out: &mut Vec<u8>| -> Result<(), &'static str> {
        writeln!(out, "{}", fields.join(",")).map_err(|_| unreadable)?;
        fields.iter_mut().for_each(String::clear);
        if out.len() > max_bytes {
            return Err(too_large);
        }
        Ok(())
    };
    let mut reader = workbook.worksheet_cells_reader(&first).map_err(|_| unreadable)?;
    while let Some(cell) = reader.next_cell().map_err(|_| unreadable)? {
        let Some(text) = cell_text(cell.get_value()) else {
            continue;
        };
        let (at, col) = cell.get_position();
        while row < at {
            write_row(&mut fields, &mut out)?;
            row += 1;
        }
        fields[(col - left) as usize] = text;
    }
    write_row(&mut fields, &mut out)?;
    Ok((out, u64::from(top) + 1))
}

/// A dataset name derived from what the person typed or the file's name:
/// lower case, letters, digits and underscores, starting with a letter.
pub fn base_name(text: &str) -> String {
    let mut name = String::new();
    for c in text.trim().chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            name.push(c);
        } else if !name.ends_with('_') {
            name.push('_');
        }
        if name.len() >= 48 {
            break;
        }
    }
    let name = name.trim_matches('_').to_string();
    match name.chars().next() {
        Some(c) if c.is_ascii_alphabetic() => name,
        Some(_) => format!("data_{name}"),
        None => "data".to_string(),
    }
}

fn random_file_name(extension: &str) -> Result<String, &'static str> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "Could not store that file. Please try again.")?;
    Ok(format!(
        "{}.{extension}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}

// ------------------------------------------------------------------ pages

/// The page for choosing a file; `update` names the dataset it is meant to
/// become the new version of, if any.
fn upload_page(signed: &Signed, state: &AppState, update: &str, error: Option<&str>) -> Response {
    let limit_mb = state.max_upload_bytes / (1024 * 1024);
    let status = if error.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::OK
    };
    let body = html! {
        p.crumbs { a href="/" { "Home" } @if !update.is_empty() { " / " a href={ "/datasets/" (update) } { (update) } } " / " (if update.is_empty() { "Add data" } else { "Update" }) }
        h1 { @if update.is_empty() { "Add data" } @else { "Update " (update) } }
        @if let Some(error) = error { p.notice.error role="alert" { (error) } }
        @if update.is_empty() { (crate::learn::spot("add", "choose a CSV, Excel or Parquet file, then check the preview.")) }
        section.panel.narrow {
            form method="post" action="/data" enctype="multipart/form-data" {
                input type="hidden" name="csrf" value=(signed.session.csrf);
                @if !update.is_empty() { input type="hidden" name="for" value=(update); }
                label for="file" { (if update.is_empty() { "File" } else { "New file" }) }
                input #file name="file" type="file" required accept=".csv,.tsv,.txt,.xlsx,.parquet";
                p.hint { "CSV, Excel (.xlsx, first sheet) or Parquet, up to " (limit_mb) " MB. A heading above the column names and totals below the rows are fine: you see what is left out before you save." }
                button type="submit" { (if update.is_empty() { "Upload and review" } else { "Upload and compare" }) }
            }
        }
        @if !update.is_empty() {
            section.panel.narrow {
                h2 { "What happens next" }
                ol {
                    li { "You see which rows are new, gone or changed, and what that does to each total." }
                    li { "Only when you press " strong { "Use this version" } " does anything change." }
                    li { "Sharing, descriptions, saved views, checked answers, decisions and watches stay. You can go back to the version before." }
                }
                p.hint { "The new file needs the same column names, in any order." }
            }
        } @else {
        section.panel.narrow {
            h2 { "Already added two datasets?" }
            p { a href="/data/combine" { "Combine two datasets" } ": look up columns from one in the other, or stack their rows." }
        }
        section.panel.narrow {
            h2 { "What happens next" }
            ol {
                li { "You see a preview and a check for problems such as empty or repeated rows." }
                li { "You choose a name and whether to tidy those problems." }
                li { "Only when you press " strong { "Save" } " does it become a dataset. Until then nobody else can see it." }
            }
            p.hint { "Once saved, it is visible to you and administrators. Share it from its " strong { "Sharing" } " tab." }
        }
        }
    };
    page(status, layout("Add data", Some(signed), body))
}

pub async fn upload_form(
    State(state): App,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let update = query.get("for").map_or("", String::as_str);
    if !update.is_empty() {
        if let Err(response) = managed(&state, &signed, update) {
            return response;
        }
    }
    upload_page(&signed, &state, update, None)
}

pub async fn upload(State(state): App, headers: HeaderMap, mut multipart: Multipart) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let (mut csrf, mut file, mut update) = (String::new(), None, String::new());
    loop {
        match multipart.next_field().await {
            Ok(Some(field)) => {
                let field_name = field.name().unwrap_or_default().to_string();
                let file_name = field.file_name().unwrap_or_default().to_string();
                let Ok(bytes) = field.bytes().await else {
                    return upload_page(
                        &signed,
                        &state,
                        &update,
                        Some("That file is too large, or the upload was interrupted."),
                    );
                };
                match field_name.as_str() {
                    "csrf" => csrf = String::from_utf8_lossy(&bytes).into_owned(),
                    "for" => update = String::from_utf8_lossy(&bytes).into_owned(),
                    "file" if bytes.len() > state.max_upload_bytes => {
                        let limit = state.max_upload_bytes / (1024 * 1024);
                        let message = if limit == 0 {
                            "That file is too large to add.".to_string()
                        } else {
                            format!("That file is larger than {limit} MB.")
                        };
                        return upload_page(&signed, &state, &update, Some(&message));
                    }
                    "file" => file = Some((file_name, bytes)),
                    _ => {}
                }
            }
            Ok(None) => break,
            Err(_) => {
                return upload_page(
                    &signed,
                    &state,
                    &update,
                    Some("That file is too large, or the upload was interrupted."),
                )
            }
        }
    }
    if let Err(response) = check_csrf(&signed, &csrf) {
        return response;
    }
    if !update.is_empty() {
        if let Err(response) = managed(&state, &signed, &update) {
            return response;
        }
    }
    let Some((file_name, bytes)) = file else {
        return upload_page(&signed, &state, &update, Some("Choose a file to add."));
    };
    let kind = match kind_of(&file_name, &bytes) {
        Ok(kind) => kind,
        Err(message) => return upload_page(&signed, &state, &update, Some(message)),
    };
    let owner = signed.session.account.id;
    let worker = state.clone();
    let stored = tokio::task::spawn_blocking(move || store_draft(&worker, owner, &file_name, kind, &bytes, None))
        .await
        .unwrap_or(Err("Could not add that file. Please try again."));
    match stored {
        Ok(draft) if update.is_empty() => redirect(&format!("/data/drafts/{draft}")),
        Ok(draft) => redirect(&format!("/data/drafts/{draft}/update/{update}")),
        Err(message) => upload_page(&signed, &state, &update, Some(message)),
    }
}

/// The format a stored file is read with, from the extension the server gave it.
pub fn format_of(file: &str) -> Format {
    if file.ends_with(".parquet") {
        Format::Parquet
    } else {
        Format::Csv
    }
}

/// Stores an upload as a draft, after checking the engine can read it as a
/// table. Returns the draft's id. Leaves nothing behind if any step fails.
/// `origin` says how the server made it from other datasets, if it did.
/// In a file someone added, lines that are not rows are left out and kept
/// with the draft; see [`crate::lines`].
pub fn store_draft(
    state: &AppState,
    owner: i64,
    original_name: &str,
    kind: Kind,
    bytes: &[u8],
    origin: Option<&str>,
) -> Result<i64, &'static str> {
    let (contents, extension, start) = match kind {
        Kind::Excel => {
            let (csv, start) = excel_to_csv(bytes, state.max_upload_bytes)?;
            (std::borrow::Cow::Owned(csv), "csv", start)
        }
        Kind::Csv => (std::borrow::Cow::Borrowed(bytes), "csv", 1),
        Kind::Parquet => (std::borrow::Cow::Borrowed(bytes), "parquet", 1),
    };
    let rows = (extension == "csv" && origin.is_none())
        .then(|| lines::read(&contents, start, lines::Ask::Find).ok())
        .flatten()
        // Should what is left not read as a table, the whole file may.
        .and_then(|(rows, left_out)| Some((store_file(state, &rows, extension).ok()?, left_out.to_text())));
    let (file, left_out) = match rows {
        Some(read) => read,
        None => (store_file(state, &contents, extension)?, None),
    };
    match state
        .accounts
        .create_draft(owner, &file, original_name, origin, left_out.as_deref())
    {
        Ok(draft) => Ok(draft.id),
        Err(e) => {
            eprintln!("draft {file} not recorded: {e}");
            remove_file(state, &file);
            Err("Could not add that file. Please try again.")
        }
    }
}

/// Reads a draft's file again the way `ask` says, from the whole file as it
/// was added.
pub fn reread(state: &AppState, draft: &Draft, ask: lines::Ask) -> Result<(), &'static str> {
    let failed = "That did not work. Please try again.";
    if format_of(&draft.file) != Format::Csv || draft.origin.is_some() {
        return Err(failed);
    }
    let dir = state.engine.upload_dir().ok_or(failed)?;
    let mut contents = std::fs::read(dir.join(&draft.file)).map_err(|_| failed)?;
    let before = draft.left_out.as_deref().and_then(lines::LeftOut::from_text);
    let start = before.as_ref().map_or(1, |left_out| left_out.start);
    if let Some(left_out) = &before {
        contents = lines::restore(&contents, left_out).ok_or(failed)?;
    }
    let (rows, left_out) = lines::read(&contents, start, ask).map_err(|_| failed)?;
    let file = store_file(state, &rows, "csv")?;
    let _file = crate::review::DRAFT_FILE.lock().unwrap_or_else(|e| e.into_inner());
    if state
        .accounts
        .reread_draft(draft.id, &draft.file, &file, left_out.to_text().as_deref())
        .is_err()
    {
        remove_file(state, &file);
        return Err(failed);
    }
    state.forget_preview(&draft.file);
    remove_file(state, &draft.file);
    Ok(())
}

/// Writes a file under a name of the server's choosing, if the engine can
/// read it as a table. Returns that name.
fn store_file(state: &AppState, contents: &[u8], extension: &str) -> Result<String, &'static str> {
    let dir = state
        .engine
        .upload_dir()
        .ok_or("Adding data is turned off on this server.")?;
    let file = random_file_name(extension)?;
    let path = dir.join(&file);
    let stored = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut handle| handle.write_all(contents));
    if stored.is_err() {
        let _ = std::fs::remove_file(&path);
        return Err("Could not store that file. Please try again.");
    }
    // The review page shows this same preview, so it is worked out once here.
    match state
        .engine
        .preview(&file, format_of(&file), crate::review::PREVIEW_ROWS)
    {
        Ok(preview) => state.remember_preview(&file, preview),
        Err(e) => {
            eprintln!("upload {file} not readable: {e}");
            let _ = std::fs::remove_file(&path);
            return Err(match e {
                beam_engine::EngineError::OutOfMemory => {
                    "Checking that file needs more memory than Open Beam is allowed to use. Try a smaller file, or ask an administrator to raise memory_limit_mb."
                }
                beam_engine::EngineError::Busy => "Open Beam is busy with other work. Try again in a moment.",
                beam_engine::EngineError::TimedOut => {
                    "Checking that file took longer than the time limit. Try a smaller file, or ask an administrator to raise query_timeout_seconds."
                }
                beam_engine::EngineError::UnpacksTooLarge => {
                    "That file unpacks to more than 256 MB, which Open Beam does not accept. Split it into smaller files."
                }
                beam_engine::EngineError::Nested => {
                    "That file has a column of lists or groups of values, which Open Beam does not accept. Flatten it into plain columns and try again."
                }
                beam_engine::EngineError::TooWide => {
                    "That file has more than 1,000 columns, which Open Beam does not accept."
                }
                beam_engine::EngineError::ReservedColumn => {
                    "That file has a column named __beam_position, which Open Beam keeps for itself. Rename that column and try again."
                }
                _ => "That file could not be read as a table. Check that its first row holds the column names.",
            });
        }
    }
    Ok(file)
}

/// Adds a file the server made itself as `owner`'s dataset, with no review.
pub fn add_ready(state: &AppState, owner: i64, name: &str, csv: &[u8]) -> Result<Upload, &'static str> {
    let failed = "Could not add that data. Please try again.";
    let id = store_draft(
        state,
        owner,
        name,
        Kind::Csv,
        csv,
        Some("Made-up numbers, for practice."),
    )?;
    let draft = state.accounts.draft(id).ok().flatten().ok_or(failed)?;
    let saved = unused_name(state, name).and_then(|name| {
        let as_is = beam_engine::Cleaning::default();
        state
            .engine
            .add_upload_cleaned(&name, &draft.file, Format::Csv, as_is)
            .ok()?;
        let saved = state.accounts.save_draft(id, &name, beam_accounts::Cleaning::default());
        if saved.is_err() {
            let _ = state.engine.remove(&name);
        }
        saved.ok()
    });
    state.forget_preview(&draft.file);
    saved.ok_or_else(|| {
        crate::review::remove_draft(&state.engine, &state.accounts, &draft);
        failed
    })
}

/// A dataset name nobody is using, from what was typed: sales, sales_2, …
pub fn unused_name(state: &AppState, wanted: &str) -> Option<String> {
    let base = base_name(wanted);
    let names: Vec<String> = state
        .engine
        .datasets()
        .into_iter()
        .map(|d| d.name.to_ascii_lowercase())
        .collect();
    (1..1000)
        .map(|n| if n == 1 { base.clone() } else { format!("{base}_{n}") })
        .find(|candidate| !names.contains(candidate))
}

// ---------------------------------------------------------------- sharing

/// The dataset, if `signed` may manage it; otherwise the page to show instead.
pub fn managed(state: &AppState, signed: &Signed, name: &str) -> Result<Entry, Response> {
    let not_found = || {
        message_page(
            StatusCode::NOT_FOUND,
            "Dataset not found",
            "There is no dataset with that name.",
        )
    };
    let entry = catalog::find(state, &signed.session.account, name).ok_or_else(not_found)?;
    if entry.upload.is_none() {
        return Err(message_page(
            StatusCode::FORBIDDEN,
            "Built-in dataset",
            "This dataset comes from the server's configuration. Everyone with an account can see it.",
        ));
    }
    if !table::can_manage(signed, &entry) {
        crate::audit::record(
            "access_denied",
            "refused",
            Some(&signed.session.account),
            None,
            serde_json::json!({ "needs": "owner", "dataset": entry.set.name }),
        );
        return Err(message_page(
            StatusCode::FORBIDDEN,
            "Not your dataset",
            "Only the person who added this dataset, or an administrator, can change it or who sees it.",
        ));
    }
    Ok(entry)
}

pub async fn sharing(
    State(state): App,
    Path(name): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let entry = match managed(&state, &signed, &name) {
        Ok(entry) => entry,
        Err(response) => return response,
    };
    let Some(upload) = entry.upload.as_ref() else {
        return redirect("/");
    };
    let everyone = state.accounts.list().unwrap_or_default();
    let shared = state.accounts.shares(upload.id).unwrap_or_default();
    let contacts = state.accounts.contacts(signed.session.account.id).unwrap_or_default();
    let owner = everyone.iter().find(|a| a.id == upload.owner_id);
    let candidates: Vec<&Account> = everyone
        .iter()
        .filter(|a| a.active && a.id != upload.owner_id && !shared.contains(&a.id))
        .collect();
    let (close, others): (Vec<&Account>, Vec<&Account>) =
        candidates.into_iter().partition(|a| contacts.contains(&a.id));
    let csrf = &signed.session.csrf;
    let set = &entry.set;

    let body = html! {
        p.crumbs { a href="/" { "Home" } " / " (set.name) }
        h1 { (set.name) }
        (table::dataset_tabs(set, Tab::Share, &[], true))
        (notice(&query))
        (crate::versions::panel(upload, csrf))
        @if let Some(left_out) = lines::LeftOut::kept(&state.accounts.left_out(upload.id).unwrap_or_default()) {
            section.panel.narrow {
                h2 { "Lines left out of the file" }
                (crate::review::totals_said(&left_out))
                (crate::review::left_out_lines(&left_out))
            }
        }
        section.panel.narrow {
            h2 { "Who can see this dataset" }
            ul.people {
                @if let Some(owner) = owner {
                    li { span { strong { (owner.name()) } " " span.muted { "@" (owner.username) } } span.badge { "Owner" } }
                }
                @for account in everyone.iter().filter(|a| shared.contains(&a.id)) {
                    li {
                        span { strong { (account.name()) } " " span.muted { "@" (account.username) } }
                        form.row method="post" action={ "/datasets/" (set.name) "/share/" (account.id) "/remove" } {
                            input type="hidden" name="csrf" value=(csrf);
                            button.quiet type="submit" { "Stop sharing" }
                        }
                    }
                }
            }
            p.hint { "Administrators can see every dataset." }
        }
        section.panel.narrow {
            h2 { "Share with a colleague" }
            @if close.is_empty() && others.is_empty() {
                p { "Everyone with an account can already see it." }
            } @else {
                (crate::learn::spot("share", "pick a colleague and select Share."))
                form method="post" action={ "/datasets/" (set.name) "/share" } {
                    input type="hidden" name="csrf" value=(csrf);
                    label for="account" { "Colleague" }
                    select #account name="account" {
                        @if !close.is_empty() {
                            optgroup label="Your contacts" {
                                @for account in &close { option value=(account.id) { (account.name()) " (@" (account.username) ")" } }
                            }
                        }
                        @if !others.is_empty() {
                            optgroup label="Everyone else" {
                                @for account in &others { option value=(account.id) { (account.name()) " (@" (account.username) ")" } }
                            }
                        }
                    }
                    button type="submit" { "Share" }
                }
                p.hint { "They will see it on their Datasets page and in Excel and Power BI." }
            }
        }
        section.panel.narrow.danger {
            h2 { "Delete this dataset" }
            p { "Removes it for everyone, including from Excel and Power BI, with what was written and decided about it. The original file on your computer is not affected." }
            form method="post" action={ "/datasets/" (set.name) "/delete" } {
                input type="hidden" name="csrf" value=(csrf);
                label.check { input type="checkbox" name="confirm" value="yes" required; "I understand this cannot be undone" }
                button.danger type="submit" { "Delete dataset" }
            }
        }
    };
    page(
        StatusCode::OK,
        layout(&format!("{} sharing", set.name), Some(&signed), body),
    )
}

#[derive(Deserialize)]
pub struct ShareForm {
    csrf: String,
    account: i64,
}

pub async fn share(
    State(state): App,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<ShareForm>,
) -> Response {
    change_share(
        &state,
        &headers,
        &name,
        &form.csrf,
        |state, upload| {
            // Sharing with the owner would add nothing and clutter the list.
            let owner = state
                .accounts
                .uploads()?
                .into_iter()
                .find(|u| u.id == upload)
                .map(|u| u.owner_id);
            if owner == Some(form.account) {
                return Err(AccountError::NotFound);
            }
            state.accounts.share(upload, form.account)
        },
        "shared",
    )
    .await
}

#[derive(Deserialize)]
pub struct CsrfForm {
    csrf: String,
}

pub async fn unshare(
    State(state): App,
    Path((name, account)): Path<(String, i64)>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    change_share(
        &state,
        &headers,
        &name,
        &form.csrf,
        |state, upload| state.accounts.unshare(upload, account),
        "unshared",
    )
    .await
}

async fn change_share(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    name: &str,
    csrf: &str,
    change: impl FnOnce(&AppState, i64) -> Result<(), AccountError>,
    ok: &str,
) -> Response {
    let signed = match require_signed_in(state, headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, csrf) {
        return response;
    }
    let entry = match managed(state, &signed, name) {
        Ok(entry) => entry,
        Err(response) => return response,
    };
    let Some(upload) = entry.upload else {
        return redirect("/");
    };
    let outcome = match change(state, upload.id) {
        Ok(()) => format!("ok={ok}"),
        Err(_) => "error=not-found".to_string(),
    };
    redirect(&format!("/datasets/{name}/share?{outcome}"))
}

#[derive(Deserialize)]
pub struct DeleteForm {
    csrf: String,
    #[serde(default)]
    confirm: String,
}

pub async fn delete(
    State(state): App,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<DeleteForm>,
) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&signed, &form.csrf) {
        return response;
    }
    let entry = match managed(&state, &signed, &name) {
        Ok(entry) => entry,
        Err(response) => return response,
    };
    let Some(upload) = entry.upload else {
        return redirect("/");
    };
    if form.confirm != "yes" {
        return redirect(&format!("/datasets/{name}/share?error=confirm"));
    }
    if remove_dataset(&state, &upload).is_err() {
        return message_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong",
            "The dataset could not be deleted.",
        );
    }
    redirect("/?ok=deleted")
}

/// Deletes a dataset, what was written about it, and its files.
pub fn remove_dataset(state: &AppState, upload: &Upload) -> Result<(), ()> {
    state.engine.remove(&upload.name).map_err(|_| ())?;
    state.accounts.delete_upload(upload.id).map_err(|_| ())?;
    remove_file(state, &upload.file);
    if let Some((file, _)) = &upload.previous {
        remove_file(state, file);
    }
    Ok(())
}

/// Deletes a file from the upload directory that nothing uses any more.
pub fn remove_file(state: &AppState, file: &str) {
    if let Some(dir) = state.engine.upload_dir() {
        if let Err(e) = std::fs::remove_file(dir.join(file)) {
            eprintln!("could not remove {file}: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_tidied_from_whatever_was_typed() {
        for (typed, name) in [
            ("Q1 Sales (final).xlsx", "q1_sales_final_xlsx"),
            ("2025 budget", "data_2025_budget"),
            ("../../etc/passwd", "etc_passwd"),
            ("Ünïcödé", "n_c_d"),
            ("", "data"),
            ("___", "data"),
        ] {
            assert_eq!(base_name(typed), name, "{typed}");
        }
        assert!(base_name(&"x".repeat(200)).len() <= 48);
    }

    #[test]
    fn file_kinds_are_checked_by_name_and_contents() {
        assert_eq!(kind_of("a.CSV", b"a,b\n1,2\n"), Ok(Kind::Csv));
        assert_eq!(kind_of("a.parquet", b"PAR1....PAR1"), Ok(Kind::Parquet));
        assert_eq!(kind_of("a.xlsx", b"PK\x03\x04rest"), Ok(Kind::Excel));
        assert!(kind_of("a.csv", b"").is_err());
        assert!(kind_of("a.csv", b"MZ\x00\x00binary").is_err());
        assert!(kind_of("a.parquet", b"a,b\n").is_err());
        assert!(kind_of("a.xlsx", b"a,b\n").is_err());
        assert!(kind_of("a.exe", b"a,b").is_err());
        assert!(kind_of("a.xls", b"a,b").unwrap_err().contains(".xlsx"));
        assert!(kind_of("noextension", b"a,b").is_err());
    }

    #[test]
    fn csv_fields_are_quoted_only_when_needed() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("two\nlines"), "\"two\nlines\"");
        assert_eq!(csv_field(" padded"), "\" padded\"");
    }

    #[test]
    fn excel_workbooks_become_csv_with_real_dates() {
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.write(0, 0, "region").unwrap();
        sheet.write(0, 1, "units").unwrap();
        sheet.write(0, 2, "sold on").unwrap();
        sheet.write(1, 0, "North, East").unwrap();
        sheet.write(1, 1, 12).unwrap();
        let date = rust_xlsxwriter::ExcelDateTime::parse_from_str("2025-03-01").unwrap();
        let format = rust_xlsxwriter::Format::new().set_num_format("yyyy-mm-dd");
        sheet.write_with_format(1, 2, &date, &format).unwrap();
        sheet.write(2, 0, "South").unwrap();
        sheet.write(2, 1, 4.5).unwrap();
        let bytes = workbook.save_to_buffer().unwrap();
        let csv = String::from_utf8(excel_to_csv_for_test(&bytes).unwrap()).unwrap();
        assert_eq!(csv, "region,units,sold on\n\"North, East\",12,2025-03-01\nSouth,4.5,\n");
        assert!(excel_to_csv_for_test(b"PK\x03\x04 not really a zip").is_err());
    }

    /// `base` with each part's text passed through `change`, as a crafted
    /// file could have it.
    fn rewritten(base: &[u8], change: impl Fn(&str, String) -> String) -> Vec<u8> {
        let mut archive = zip::ZipArchive::new(Cursor::new(base)).unwrap();
        let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).unwrap();
            let name = entry.name().unwrap().to_string();
            let mut text = String::new();
            std::io::Read::read_to_string(&mut entry, &mut text).unwrap();
            out.start_file(name.as_str(), zip::write::SimpleFileOptions::default())
                .unwrap();
            out.write_all(change(&name, text).as_bytes()).unwrap();
        }
        out.finish().unwrap().into_inner()
    }

    #[test]
    fn text_read_whole_is_held_to_the_upload_limit_before_it_is_read() {
        // 6 MB of shared text that no cell uses: the CSV would be tiny, but
        // the shared part is read into memory whole, so the budget refuses it.
        let base = workbook(&[(0, 0, "note"), (1, 0, "x")]);
        let unused = format!("<si><t>{}</t></si>", "y".repeat(30_000)).repeat(200);
        let crafted = rewritten(&base, |name, text| {
            if name.ends_with("sharedStrings.xml") {
                text.replace("</sst>", &format!("{unused}</sst>"))
            } else {
                text
            }
        });
        assert_eq!(
            excel_to_csv(&crafted, 1024 * 1024),
            Err("That workbook is too large to add.")
        );
        assert!(
            excel_to_csv(&crafted, 8 * 1024 * 1024).is_ok(),
            "the same file fits a larger limit"
        );
    }

    #[test]
    fn one_huge_run_of_text_is_refused_wherever_it_sits() {
        // A 5 MB run between two tags inside a worksheet.
        let base = workbook(&[(0, 0, "note"), (1, 0, "x")]);
        let crafted = rewritten(&base, |name, text| {
            if name.ends_with("sheet1.xml") {
                text.replace("<sheetData>", &format!("<sheetData><!--{}-->", "a".repeat(5 << 20)))
            } else {
                text
            }
        });
        assert_eq!(
            excel_to_csv_for_test(&crafted),
            Err("That workbook is too large to add.")
        );
        assert!(excel_to_csv_for_test(&base).is_ok());
    }

    #[test]
    fn rows_stored_out_of_order_are_refused_not_misread() {
        // Rows are written as they are read, so one stored before an earlier
        // row is refused rather than placed wrongly or held in memory.
        let base = workbook(&[(0, 0, "first"), (1, 0, "second")]);
        assert_eq!(excel_to_csv_for_test(&base).unwrap(), b"first\nsecond\n");
        let crafted = rewritten(&base, |name, text| {
            if !name.ends_with("sheet1.xml") {
                return text;
            }
            let (one, two, end) = (
                text.find("<row r=\"1\"").unwrap(),
                text.find("<row r=\"2\"").unwrap(),
                text.find("</sheetData>").unwrap(),
            );
            format!("{}{}{}{}", &text[..one], &text[two..end], &text[one..two], &text[end..])
        });
        assert!(excel_to_csv_for_test(&crafted).unwrap_err().contains("out of order"));
    }

    fn excel_to_csv_for_test(bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
        excel_to_csv(bytes, crate::app::DEFAULT_MAX_UPLOAD_MB * 1024 * 1024).map(|(csv, _)| csv)
    }

    fn workbook(cells: &[(u32, u16, &str)]) -> Vec<u8> {
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        for (row, col, text) in cells {
            sheet.write(*row, *col, *text).unwrap();
        }
        workbook.save_to_buffer().unwrap()
    }

    #[test]
    fn a_far_corner_cell_is_refused_without_building_the_grid() {
        // A few kilobytes that would expand to 16,384 x 1,048,576 cells.
        let corner = workbook(&[(0, 0, "name"), (1, 0, "x"), (1_048_575, 16_383, "far")]);
        assert!(corner.len() < 20_000);
        assert!(excel_to_csv_for_test(&corner).unwrap_err().contains("more columns"));
        let tall = workbook(&[(0, 0, "name"), (0, 999, "z"), (1_048_575, 0, "far")]);
        assert_eq!(
            excel_to_csv_for_test(&tall).unwrap_err(),
            "That workbook is too large to add."
        );
        // Just under the grid limit, but almost every cell empty.
        let sparse = workbook(&[(0, 0, "name"), (0, 999, "z"), (49_998, 0, "far")]);
        assert_eq!(
            excel_to_csv_for_test(&sparse).unwrap_err(),
            "That workbook is too large to add."
        );
        // Full rows are fine, and the result obeys the upload size limit.
        let rows: Vec<(u32, u16, String)> = (0..2_000)
            .flat_map(|r| (0..10).map(move |c| (r, c, format!("v{r}"))))
            .collect();
        let rows: Vec<(u32, u16, &str)> = rows.iter().map(|(r, c, t)| (*r, *c, t.as_str())).collect();
        let dense = workbook(&rows);
        assert!(excel_to_csv_for_test(&dense).is_ok());
        assert_eq!(
            excel_to_csv(&dense, 10_000).unwrap_err(),
            "That workbook is too large to add."
        );
        // A sheet that starts away from A1 keeps its shape.
        let offset = workbook(&[(2, 2, "a"), (2, 3, "b"), (3, 3, "1")]);
        assert_eq!(
            String::from_utf8(excel_to_csv_for_test(&offset).unwrap()).unwrap(),
            "a,b\n,1\n"
        );
    }

    #[test]
    fn excel_time_only_cells_stay_times() {
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.write(0, 0, "starts").unwrap();
        let time = rust_xlsxwriter::ExcelDateTime::parse_from_str("12:30:00").unwrap();
        sheet
            .write_with_format(1, 0, &time, &rust_xlsxwriter::Format::new().set_num_format("hh:mm"))
            .unwrap();
        let csv = String::from_utf8(excel_to_csv_for_test(&workbook.save_to_buffer().unwrap()).unwrap()).unwrap();
        assert_eq!(csv, "starts\n12:30:00\n");
    }
}
