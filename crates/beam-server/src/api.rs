//! The read-only JSON API, version 1.
//!
//! Everything here is also what the AI-assistant connection (`mcp.rs`)
//! uses, so both always give the same answers. Datasets are found through
//! `catalog`, so an account sees exactly what it sees in the browser.
//! Sign in with a browser session, HTTP Basic, or `Authorization: Bearer`
//! with a personal API token.

use crate::app::AppState;
use crate::auth::Viewer;
use crate::catalog::{self, Entry};
use crate::feed::{self, QueryFailure};
use axum::extract::{Extension, Path, Query, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use beam_accounts::Account;
use beam_odata::{Aggregate, Bucket, EdmType};
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// Most rows one Parquet download may hold.
pub const MAX_PARQUET_ROWS: u64 = 5_000_000;

type App = State<Arc<AppState>>;

/// A failed request, as an HTTP status and a message for people.
#[derive(Debug, PartialEq)]
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "There is no dataset with that name.")
    }

    pub fn into_response(self) -> Response {
        feed::error(self.status, &self.message)
    }
}

impl From<QueryFailure> for ApiError {
    fn from(failure: QueryFailure) -> Self {
        match failure {
            QueryFailure::TimedOut => Self::new(StatusCode::SERVICE_UNAVAILABLE, feed::TOO_LONG),
            QueryFailure::OutOfMemory => Self::new(StatusCode::SERVICE_UNAVAILABLE, feed::TOO_BIG),
            QueryFailure::Busy => Self::new(StatusCode::SERVICE_UNAVAILABLE, feed::BUSY),
            QueryFailure::Rejected => Self::new(
                StatusCode::BAD_REQUEST,
                "The query could not be run. Check the filter values.",
            ),
            QueryFailure::Internal => Self::new(StatusCode::INTERNAL_SERVER_ERROR, "Internal error"),
        }
    }
}

impl From<beam_odata::QueryError> for ApiError {
    fn from(error: beam_odata::QueryError) -> Self {
        let status = if error.is_not_implemented() {
            StatusCode::NOT_IMPLEMENTED
        } else {
            StatusCode::BAD_REQUEST
        };
        Self::new(status, error.to_string())
    }
}

fn json_response(value: Value) -> Response {
    ([(CONTENT_TYPE, "application/json; charset=utf-8")], value.to_string()).into_response()
}

pub fn type_name(edm: EdmType) -> &'static str {
    match edm {
        EdmType::Boolean => "boolean",
        EdmType::Int32 | EdmType::Int64 => "integer",
        EdmType::Double => "number",
        EdmType::Decimal { .. } => "decimal",
        EdmType::String => "text",
        EdmType::Date => "date",
        EdmType::DateTimeOffset => "datetime",
    }
}

fn describe(state: &AppState, entry: &Entry) -> Value {
    let owner = entry
        .upload
        .as_ref()
        .and_then(|u| state.accounts.get(u.owner_id).ok())
        .map(|a| a.username);
    let mut columns: Vec<Value> = entry
        .set
        .properties
        .iter()
        .map(|p| json!({ "name": p.name, "type": type_name(p.edm) }))
        .collect();
    let curated = crate::curate::describe(state, entry, &mut columns);
    let fresh = state.engine.freshness(&entry.set.name);
    json!({
        "name": entry.set.name,
        "description": curated["description"],
        "key": entry.set.key,
        "source": if entry.upload.is_some() { "uploaded" } else { "built-in" },
        "owner": owner,
        "data_as_of": crate::fresh::as_of(state, &entry.set.name),
        "data_problem": fresh.and_then(|f| f.problem),
        "columns": columns,
        "verified_questions": curated["verified_questions"],
    })
}

/// Writes one audit line for each read of a dataset through the API or the
/// OData feed: who, how they signed in, which address and the outcome, so
/// an administrator can see what an assistant or a workbook took. The
/// MCP tools write their own line, naming the tool.
pub async fn record_reads(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let path = request.uri().path().to_string();
    let reads_data =
        path.starts_with("/api/v1/datasets/") || (path.starts_with("/odata/") && !path.starts_with("/odata/$"));
    if !reads_data {
        return next.run(request).await;
    }
    let who = request.extensions().get::<Viewer>().map(|v| v.0.clone());
    let auth = request
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_whitespace().next())
        .unwrap_or("session")
        .to_ascii_lowercase();
    let response = next.run(request).await;
    let outcome = if response.status().is_success() {
        "success"
    } else {
        "failure"
    };
    crate::audit::record(
        "data_read",
        outcome,
        who.as_ref(),
        None,
        json!({ "path": path, "auth": auth, "status": response.status().as_u16() }),
    );
    response
}

/// A verified question's answer, worked out from the current data, with who
/// verified it and how it is computed.
pub async fn answer_question(state: &Arc<AppState>, account: &Account, name: &str, id: i64) -> Result<Value, ApiError> {
    let entry = catalog::find(state, account, name).ok_or_else(ApiError::not_found)?;
    let question = state
        .accounts
        .questions(&entry.set.name)
        .unwrap_or_default()
        .into_iter()
        .find(|q| q.id == id)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "There is no verified question with that id on this dataset.",
            )
        })?;
    let options = crate::curate::question_options(&entry.set, &question.settings).map_err(|message| {
        ApiError::new(
            StatusCode::CONFLICT,
            format!("This question no longer fits the data: {message} Ask the dataset's owner to check it."),
        )
    })?;
    let as_of = crate::fresh::as_of(state, &entry.set.name);
    let mut answer = summary(state, account, &entry.set.name, &options).await?;
    let check = crate::curate::Freshness::of(&question, &answer);
    let filter = options.iter().find(|(k, _)| k == "filter").map(|(_, v)| v.as_str());
    answer["provenance"] = provenance(
        "verified_question",
        &entry.set.name,
        filter,
        answer["rows_counted"].as_f64().unwrap_or(0.0),
        check.is_unchanged(),
        as_of,
    );
    Ok(json!({
        "question": question.question,
        "verified_by": question.approved_by,
        "verified_at": question.approved_at,
        "still_verified": check.is_unchanged(),
        "check": check.json(),
        "computed_with": Value::Object(options.into_iter().map(|(k, v)| (k, Value::String(v))).collect()),
        "answer": answer,
    }))
}

pub fn watches(state: &AppState, account: &Account) -> Value {
    Value::Array(
        crate::curate::visible_watches(state, account)
            .iter()
            .map(crate::curate::watch_json)
            .collect(),
    )
}

// ------------------------------------------------- shared with the AI connection

pub fn list_datasets(state: &AppState, account: &Account) -> Value {
    Value::Array(
        catalog::visible(state, account)
            .iter()
            .map(|entry| describe(state, entry))
            .collect(),
    )
}

pub fn dataset(state: &AppState, account: &Account, name: &str) -> Result<Value, ApiError> {
    catalog::find(state, account, name)
        .map(|entry| describe(state, &entry))
        .ok_or_else(ApiError::not_found)
}

/// Translates API option names (`filter`, `select`, …) to the planner's
/// OData names. Unknown options are refused rather than ignored, so a typo
/// cannot silently return unfiltered data.
fn options(pairs: &[(String, String)], allowed: &[&str]) -> Result<Vec<(String, String)>, ApiError> {
    pairs
        .iter()
        .map(|(key, value)| {
            if allowed.contains(&key.as_str()) {
                Ok((format!("${key}"), value.clone()))
            } else {
                Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("Unknown option '{key}'. Allowed: {}.", allowed.join(", ")),
                ))
            }
        })
        .collect()
}

/// One page of rows, with the total when `count=true` and the offset of the
/// next page when there is one.
pub async fn rows(
    state: &Arc<AppState>,
    account: &Account,
    name: &str,
    pairs: &[(String, String)],
) -> Result<Value, ApiError> {
    let entry = catalog::find(state, account, name).ok_or_else(ApiError::not_found)?;
    let options = options(pairs, &["filter", "select", "orderby", "top", "skip", "count"])?;
    let plan = beam_odata::plan(&entry.set, &options, state.max_page_size)?;
    let mut found = feed::run(state, plan.rows_sql.clone(), &plan.rows_params, plan.columns.len()).await?;
    let more = found.len() as u64 > plan.page_size;
    found.truncate(usize::try_from(plan.page_size).unwrap_or(usize::MAX));
    let returned = found.len() as u64;
    let rows: Vec<Value> = found
        .into_iter()
        .map(|row| {
            Value::Object(
                plan.columns
                    .iter()
                    .map(|c| c.name.clone())
                    .zip(row)
                    .collect::<Map<_, _>>(),
            )
        })
        .collect();
    let mut body = Map::new();
    if let Some(sql) = &plan.count_sql {
        let counted = feed::run(state, sql.clone(), &plan.count_params, 1).await?;
        body.insert("count".into(), counted[0][0].clone());
    }
    let wanted_more = plan.top.is_none_or(|top| top > plan.page_size);
    body.insert(
        "next_skip".into(),
        if more && wanted_more {
            json!(plan.skip + returned)
        } else {
            Value::Null
        },
    );
    body.insert("rows".into(), Value::Array(rows));
    Ok(Value::Object(body))
}

/// Grouped totals, as drawn by the Chart view.
pub async fn summary(
    state: &Arc<AppState>,
    account: &Account,
    name: &str,
    pairs: &[(String, String)],
) -> Result<Value, ApiError> {
    let entry = catalog::find(state, account, name).ok_or_else(ApiError::not_found)?;
    // Before the figures are worked out: data taken up meanwhile then makes
    // the answer look older than it is, never newer.
    let as_of = crate::fresh::as_of(state, name);
    let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    if let Some((key, _)) = pairs
        .iter()
        .find(|(k, _)| !["group", "measure", "aggregate", "bucket", "filter"].contains(&k.as_str()))
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Unknown option '{key}'."),
        ));
    }
    let group = get("group")
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "Choose a column to group by with 'group'."))?;
    let aggregate = match get("aggregate").unwrap_or("count") {
        "count" => Aggregate::Count,
        "sum" => Aggregate::Sum,
        "avg" => Aggregate::Average,
        "min" => Aggregate::Min,
        "max" => Aggregate::Max,
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "'aggregate' is one of count, sum, avg, min, max.",
            ))
        }
    };
    let bucket = match get("bucket").unwrap_or("month") {
        "day" => Bucket::Day,
        "month" => Bucket::Month,
        "quarter" => Bucket::Quarter,
        "year" => Bucket::Year,
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "'bucket' is one of day, month, quarter, year.",
            ))
        }
    };
    const LIMIT: u64 = 1_000;
    let planned = beam_odata::plan_summary(
        &entry.set,
        group,
        get("measure"),
        aggregate,
        bucket,
        get("filter"),
        LIMIT,
    )?;
    let query = planned.sql.clone();
    let mut found = feed::run(state, planned.sql, &planned.params, 2).await?;
    let truncated = found.len() as u64 > LIMIT;
    found.truncate(LIMIT as usize);
    let groups: Vec<Value> = found
        .into_iter()
        .map(|row| json!({ "label": row[0], "value": row[1] }))
        .collect();
    let rows = rows_counted(state, &entry.set, get("filter")).await?;
    Ok(json!({
        "groups": groups,
        "truncated": truncated,
        "rows_counted": rows,
        "worked_out_as": worked_out(pairs, rows),
        "query": query,
        "provenance": provenance("ad_hoc", &entry.set.name, get("filter"), rows, false, as_of),
    }))
}

/// Where a number came from, in a form a program can check: what kind of
/// answer it is, from which dataset and rows, when, and whether anyone
/// responsible for the data has verified it. Only a verified question whose
/// answer has not changed since is `verified`; everything else, an AI's own
/// question included, is marked as not verified. `as_of` is how old the data
/// is, from [`crate::fresh::as_of`].
pub fn provenance(
    kind: &str,
    dataset: &str,
    filter: Option<&str>,
    rows: f64,
    verified: bool,
    as_of: Option<String>,
) -> Value {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    json!({
        "kind": kind,
        "verified": verified,
        "dataset": dataset,
        "filter": filter,
        "rows_counted": rows,
        "computed_at": crate::net::rfc3339(seconds),
        "data_as_of": as_of,
    })
}

/// How many rows an answer was worked out from: a fact anyone can check
/// against the table, rather than a badge to trust (Bansal et al., 2021).
pub async fn rows_counted(
    state: &Arc<AppState>,
    set: &beam_odata::EntitySet,
    filter: Option<&str>,
) -> Result<f64, ApiError> {
    let planned = beam_odata::plan_total(set, None, Aggregate::Count, filter)?;
    let found = feed::run(state, planned.sql, &planned.params, 1).await?;
    Ok(found.first().and_then(|r| r[0].as_f64()).unwrap_or(0.0))
}

/// An answer's recipe in words: "Sum of amount by region, from 2 rows
/// where region eq 'EU'".
pub fn worked_out(pairs: &[(String, String)], rows: f64) -> String {
    let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    let measure = get("measure").unwrap_or("?");
    let what = match get("aggregate").unwrap_or("count") {
        "sum" => format!("Sum of {measure}"),
        "avg" => format!("Average of {measure}"),
        "min" => format!("Smallest {measure}"),
        "max" => format!("Largest {measure}"),
        _ => "Count of rows".to_string(),
    };
    let mut text = what;
    if let Some(group) = get("group") {
        text.push_str(&format!(" by {group}"));
        if let Some(bucket) = get("bucket") {
            text.push_str(&format!(" ({bucket})"));
        }
    }
    let rows = crate::chart::format_number(rows);
    text.push_str(&format!(", from {rows} {}", if rows == "1" { "row" } else { "rows" }));
    if let Some(filter) = get("filter") {
        text.push_str(&format!(" where {filter}"));
    }
    text
}

// ------------------------------------------------------------------ routes

pub async fn index() -> Response {
    json_response(json!({
        "name": "Open Beam API",
        "version": "1",
        "openapi": "/api/v1/openapi.json",
        "datasets": "/api/v1/datasets",
    }))
}

pub async fn openapi() -> Response {
    json_response(openapi_document())
}

pub async fn datasets(State(state): App, Extension(viewer): Extension<Viewer>) -> Response {
    json_response(list_datasets(&state, &viewer.0))
}

pub async fn one(State(state): App, Extension(viewer): Extension<Viewer>, Path(name): Path<String>) -> Response {
    match dataset(&state, &viewer.0, &name) {
        Ok(value) => json_response(value),
        Err(error) => error.into_response(),
    }
}

pub async fn rows_route(
    State(state): App,
    Extension(viewer): Extension<Viewer>,
    Path(name): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    match rows(&state, &viewer.0, &name, &pairs).await {
        Ok(value) => json_response(value),
        Err(error) => error.into_response(),
    }
}

pub async fn question_route(
    State(state): App,
    Extension(viewer): Extension<Viewer>,
    Path((name, id)): Path<(String, i64)>,
) -> Response {
    match answer_question(&state, &viewer.0, &name, id).await {
        Ok(value) => json_response(value),
        Err(error) => error.into_response(),
    }
}

pub async fn watches_route(State(state): App, Extension(viewer): Extension<Viewer>) -> Response {
    json_response(watches(&state, &viewer.0))
}

pub async fn summary_route(
    State(state): App,
    Extension(viewer): Extension<Viewer>,
    Path(name): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    match summary(&state, &viewer.0, &name, &pairs).await {
        Ok(value) => json_response(value),
        Err(error) => error.into_response(),
    }
}

/// The same rows as `rows`, all pages, as a Parquet file with stored types.
pub async fn parquet(
    State(state): App,
    Extension(viewer): Extension<Viewer>,
    Path(name): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
    _headers: HeaderMap,
) -> Response {
    let result: Result<Vec<u8>, ApiError> = async {
        let entry = catalog::find(&state, &viewer.0, &name).ok_or_else(ApiError::not_found)?;
        let mut options = options(&pairs, &["filter", "select", "orderby", "top", "skip"])?;
        options.push(("$count".into(), "true".into()));
        let plan = beam_odata::plan(&entry.set, &options, MAX_PARQUET_ROWS)?;
        let counted = feed::run(
            &state,
            plan.count_sql.clone().unwrap_or_default(),
            &plan.count_params,
            1,
        )
        .await?;
        let total = counted[0][0].as_u64().unwrap_or(0).saturating_sub(plan.skip);
        if plan.top.unwrap_or(total).min(total) > MAX_PARQUET_ROWS {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "A Parquet download holds up to 5,000,000 rows. Use a filter, or 'top' and 'skip', to split it.",
            ));
        }
        let worker = state.clone();
        let params = feed::to_params(&plan.rows_params);
        let sql = plan.export_sql;
        match tokio::task::spawn_blocking(move || worker.engine.query_to_parquet(&sql, &params)).await {
            Ok(Ok(bytes)) => Ok(bytes),
            Ok(Err(beam_engine::EngineError::TimedOut)) => Err(QueryFailure::TimedOut.into()),
            Ok(Err(beam_engine::EngineError::OutOfMemory)) => Err(QueryFailure::OutOfMemory.into()),
            Ok(Err(beam_engine::EngineError::Busy)) => Err(QueryFailure::Busy.into()),
            Ok(Err(beam_engine::EngineError::UploadsDisabled)) => Err(ApiError::new(
                StatusCode::NOT_IMPLEMENTED,
                "Parquet downloads need the uploads folder, which is turned off on this server.",
            )),
            Ok(Err(e)) => {
                eprintln!("parquet export failed: {e}");
                Err(QueryFailure::Rejected.into())
            }
            Err(_) => Err(QueryFailure::Internal.into()),
        }
    }
    .await;
    match result {
        Ok(bytes) => {
            // Dataset names are plain identifiers, so they are safe in the header.
            let disposition = HeaderValue::from_str(&format!("attachment; filename=\"{name}.parquet\""))
                .unwrap_or(HeaderValue::from_static("attachment"));
            (
                [
                    (CONTENT_TYPE, HeaderValue::from_static("application/vnd.apache.parquet")),
                    (CONTENT_DISPOSITION, disposition),
                ],
                bytes,
            )
                .into_response()
        }
        Err(error) => error.into_response(),
    }
}

// ----------------------------------------------------------------- OpenAPI

/// Every path this document lists. A test requests each one, so the
/// document cannot describe an address the server does not answer.
#[cfg_attr(not(test), allow(dead_code))]
pub const DOCUMENTED_PATHS: &[&str] = &[
    "/api/v1",
    "/api/v1/openapi.json",
    "/api/v1/datasets",
    "/api/v1/datasets/{name}",
    "/api/v1/datasets/{name}/rows",
    "/api/v1/datasets/{name}/rows.parquet",
    "/api/v1/datasets/{name}/summary",
    "/api/v1/datasets/{name}/questions/{id}",
    "/api/v1/watches",
];

fn openapi_document() -> Value {
    let name = json!({ "name": "name", "in": "path", "required": true, "schema": { "type": "string" }, "description": "Dataset name" });
    let query = |name: &str, description: &str, schema: Value| json!({ "name": name, "in": "query", "required": false, "schema": schema, "description": description });
    let view = vec![
        query(
            "filter",
            "OData $filter expression, for example region eq 'EU' and amount gt 10",
            json!({ "type": "string" }),
        ),
        query("select", "Comma-separated column names", json!({ "type": "string" })),
        query(
            "orderby",
            "Column and direction, for example amount desc",
            json!({ "type": "string" }),
        ),
        query("top", "Most rows to return", json!({ "type": "integer", "minimum": 0 })),
        query("skip", "Rows to skip", json!({ "type": "integer", "minimum": 0 })),
    ];
    let mut rows_parameters = vec![name.clone()];
    rows_parameters.extend(view.clone());
    rows_parameters.push(query(
        "count",
        "Include the total number of matching rows",
        json!({ "type": "boolean" }),
    ));
    let mut parquet_parameters = vec![name.clone()];
    parquet_parameters.extend(view);
    let error = json!({ "description": "Error", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } });
    let ok = |description: &str, schema: Value| json!({ "description": description, "content": { "application/json": { "schema": schema } } });
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Open Beam API",
            "version": "1",
            "description": "Read-only access to the datasets your account can see. Every request needs a browser session, HTTP Basic, or a personal API token sent as Authorization: Bearer <token>.",
            "license": { "name": "MIT", "identifier": "MIT" },
        },
        "security": [{ "token": [] }, { "basic": [] }],
        "paths": {
            "/api/v1": { "get": { "summary": "Where to start", "responses": { "200": ok("Links", json!({ "type": "object" })) } } },
            "/api/v1/openapi.json": { "get": { "summary": "This document", "responses": { "200": ok("OpenAPI 3.1 document", json!({ "type": "object" })) } } },
            "/api/v1/datasets": { "get": { "summary": "Datasets you can see", "responses": { "200": ok("Datasets", json!({ "type": "array", "items": { "$ref": "#/components/schemas/Dataset" } })) } } },
            "/api/v1/datasets/{name}": { "get": { "summary": "One dataset's columns", "parameters": [name], "responses": { "200": ok("Dataset", json!({ "$ref": "#/components/schemas/Dataset" })), "404": error } } },
            "/api/v1/datasets/{name}/rows": { "get": { "summary": "Rows, one page at a time", "parameters": rows_parameters, "responses": { "200": ok("A page of rows", json!({ "$ref": "#/components/schemas/Rows" })), "400": error, "404": error, "503": error } } },
            "/api/v1/datasets/{name}/rows.parquet": { "get": { "summary": "Rows as a Parquet file (up to 5,000,000)", "parameters": parquet_parameters, "responses": { "200": { "description": "Parquet file", "content": { "application/vnd.apache.parquet": {} } }, "400": error, "404": error, "413": error, "503": error } } },
            "/api/v1/datasets/{name}/summary": { "get": { "summary": "Grouped totals, as in the Chart view", "parameters": [
                name,
                query("group", "Column to group by", json!({ "type": "string" })),
                query("aggregate", "count, sum, avg, min or max", json!({ "enum": ["count", "sum", "avg", "min", "max"] })),
                query("measure", "Number column, for every aggregate except count", json!({ "type": "string" })),
                query("bucket", "For date columns: day, month, quarter or year", json!({ "enum": ["day", "month", "quarter", "year"] })),
                query("filter", "OData $filter expression", json!({ "type": "string" })),
            ], "responses": { "200": ok("Groups", json!({ "$ref": "#/components/schemas/Summary" })), "400": error, "404": error, "503": error } } },
            "/api/v1/datasets/{name}/questions/{id}": { "get": { "summary": "Answer a verified question from the current data", "parameters": [
                name,
                json!({ "name": "id", "in": "path", "required": true, "schema": { "type": "integer" }, "description": "Question id, from the dataset's verified_questions" }),
            ], "responses": { "200": ok("Answer, with who verified it and how it is computed", json!({ "type": "object", "properties": {
                "question": { "type": "string" }, "verified_by": { "type": ["string", "null"] }, "verified_at": { "type": "string" },
                "computed_with": { "type": "object" }, "answer": { "$ref": "#/components/schemas/Summary" },
                "still_verified": { "type": "boolean", "description": "False when the answer differs from the one that was verified" },
                "check": { "type": "object", "properties": {
                    "state": { "enum": ["unchanged", "data_changed", "not_recorded"] },
                    "rows_when_verified": { "type": "integer" }, "rows_now": { "type": "integer" }, "says": { "type": "string" },
                } },
            } })), "404": error, "409": error, "503": error } } },
            "/api/v1/watches": { "get": { "summary": "Watches on datasets you can see, alerts first", "responses": { "200": ok("Watches", json!({ "type": "array", "items": { "type": "object", "properties": {
                "id": { "type": "integer" }, "dataset": { "type": "string" }, "name": { "type": "string" },
                "kind": { "enum": ["total", "change", "repeats"] }, "status": { "enum": ["ok", "alert", "error", null] },
                "message": { "type": ["string", "null"] }, "value": { "type": ["number", "null"] }, "last_run": { "type": ["string", "null"] },
            } } })) } } },
        },
        "components": {
            "securitySchemes": {
                "token": { "type": "http", "scheme": "bearer", "description": "A personal API token from Settings" },
                "basic": { "type": "http", "scheme": "basic" },
            },
            "schemas": {
                "Error": { "type": "object", "properties": { "error": { "type": "object", "properties": { "code": { "type": "string" }, "message": { "type": "string" } } } } },
                "Dataset": { "type": "object", "properties": {
                    "name": { "type": "string" }, "description": { "type": ["string", "null"], "description": "Written by the dataset's owner" },
                    "key": { "type": "string" },
                    "verified_questions": { "type": "array", "items": { "type": "object", "properties": { "id": { "type": "integer" }, "question": { "type": "string" }, "verified_by": { "type": ["string", "null"] }, "verified_at": { "type": "string" } } } },
                    "source": { "enum": ["built-in", "uploaded"] }, "owner": { "type": ["string", "null"] },
                    "data_as_of": { "type": ["string", "null"], "format": "date-time" },
                    "data_problem": { "type": ["string", "null"], "description": "Why a newer version of the file is not being served, if one is not." },
                    "columns": { "type": "array", "items": { "type": "object", "properties": { "name": { "type": "string" }, "description": { "type": "string" }, "type": { "enum": ["boolean", "integer", "number", "decimal", "text", "date", "datetime"] } } } },
                } },
                "Rows": { "type": "object", "properties": {
                    "rows": { "type": "array", "items": { "type": "object" } },
                    "count": { "type": "integer", "description": "Present when count=true" },
                    "next_skip": { "type": ["integer", "null"], "description": "Pass as skip for the next page" },
                } },
                "Summary": { "type": "object", "properties": {
                    "groups": { "type": "array", "items": { "type": "object", "properties": { "label": { "type": "string" }, "value": { "type": "number" } } } },
                    "truncated": { "type": "boolean" },
                    "rows_counted": { "type": "number" },
                    "worked_out_as": { "type": "string" },
                    "query": { "type": "string" },
                    "provenance": { "$ref": "#/components/schemas/Provenance" },
                } },
                "Provenance": { "type": "object", "description": "Where the number came from. Only a verified question whose answer is unchanged since it was verified has verified: true.", "properties": {
                    "kind": { "enum": ["ad_hoc", "metric", "verified_question"] },
                    "verified": { "type": "boolean" },
                    "dataset": { "type": "string" },
                    "filter": { "type": ["string", "null"] },
                    "rows_counted": { "type": "number" },
                    "computed_at": { "type": "string", "format": "date-time" },
                    "data_as_of": { "type": ["string", "null"], "format": "date-time", "description": "When the file behind the dataset was last changed; the oldest, if there are several. For an upload, when this version was added." },
                } },
            },
        },
    })
}

#[cfg(test)]
pub fn documented_paths_in_document() -> Vec<String> {
    openapi_document()["paths"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}
