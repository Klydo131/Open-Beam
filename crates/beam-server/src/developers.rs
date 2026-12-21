//! The Developers page: what can be built on Open Beam, and code to copy.
//!
//! Developers first want an overview of what an interface is for, then
//! working examples mapped to the tasks they have (Meng et al. 2018;
//! Robillard & DeLine 2011, where missing learning resources were the most
//! cited obstacle among 440 Microsoft developers). So the page opens with
//! what each way in is for, then gives snippets that work as pasted: the
//! address is this server's own and the dataset one the reader can see.
//! Only the token is left to fill in, because a secret never belongs on a
//! page. Every way in is read-only and sees what the account, or a token
//! limited to some datasets, may read.

use crate::app::AppState;
use crate::catalog;
use crate::feed;
use crate::web::{layout, page, require_signed_in};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use maud::{html, Markup};
use std::sync::Arc;

/// A titled snippet, written as text so nothing in it is ever markup.
fn snippet(id: &str, title: &str, what: &str, code: &str) -> Markup {
    html! {
        section.panel.snippet id=(id) {
            h2 { (title) }
            p { (what) }
            pre tabindex="0" { code { (code) } }
        }
    }
}

/// The host of `base` without its port, as psql takes it: an IPv6
/// address without its brackets (`http://[::1]:8787` is host `::1`).
fn psql_host(base: &str) -> String {
    let authority = base.split("://").nth(1).unwrap_or("127.0.0.1");
    match authority.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or("127.0.0.1"),
        None => authority.split([':', '/']).next().unwrap_or("127.0.0.1"),
    }
    .to_string()
}

pub async fn page_route(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let signed = match require_signed_in(&state, &headers) {
        Ok(signed) => signed,
        Err(response) => return response,
    };
    let base = feed::base_url(&state, &headers);
    let host = psql_host(&base);
    let dataset = catalog::visible(&state, &signed.session.account)
        .first()
        .map_or_else(|| "your_dataset".to_string(), |e| e.set.name.clone());
    let user = signed.session.account.username.clone();
    let token = "obt_your_token";
    let api = format!("{base}/api/v1");

    let curl = format!(
        "# The datasets you can read\n\
         curl -H \"Authorization: Bearer {token}\" {api}/datasets\n\n\
         # Ten rows, and how many there are in all\n\
         curl -G -H \"Authorization: Bearer {token}\" {api}/datasets/{dataset}/rows \\\n  \
         --data-urlencode \"top=10\" --data-urlencode \"count=true\"\n\n\
         # Totals by a column, worked out on the server\n\
         curl -G -H \"Authorization: Bearer {token}\" {api}/datasets/{dataset}/summary \\\n  \
         --data-urlencode \"group=<column>\" --data-urlencode \"aggregate=count\""
    );
    let python = format!(
        "import io, requests, pandas as pd\n\n\
         API = \"{api}\"\n\
         HEADERS = {{\"Authorization\": \"Bearer {token}\"}}\n\n\
         # Every row, as a DataFrame, through the Parquet download\n\
         r = requests.get(f\"{{API}}/datasets/{dataset}/rows.parquet\", headers=HEADERS, timeout=60)\n\
         r.raise_for_status()\n\
         df = pd.read_parquet(io.BytesIO(r.content))\n\n\
         # Or page through rows as JSON: follow next_skip until it is null.\n\
         # Leave out top: asking for top rows means only that many.\n\
         rows, skip = [], 0\n\
         while True:\n    \
         page = requests.get(f\"{{API}}/datasets/{dataset}/rows\", headers=HEADERS,\n                        \
         params={{\"skip\": skip}}, timeout=60).json()\n    \
         rows += page[\"rows\"]\n    \
         if page[\"next_skip\"] is None:\n        \
         break\n    \
         skip = page[\"next_skip\"]"
    );
    let r = format!(
        "library(httr2)\n\
         library(arrow)\n\n\
         resp <- request(\"{api}/datasets/{dataset}/rows.parquet\") |>\n  \
         req_auth_bearer_token(\"{token}\") |>\n  \
         req_perform()\n\
         df <- read_parquet(resp_body_raw(resp))"
    );
    let javascript = format!(
        "// Node 18+ or a browser page you serve yourself\n\
         const response = await fetch(\"{api}/datasets/{dataset}/rows?top=100\", {{\n  \
         headers: {{ Authorization: \"Bearer {token}\" }},\n\
         }});\n\
         if (!response.ok) throw new Error((await response.json()).error.message);\n\
         const {{ rows }} = await response.json();"
    );
    let duckdb = format!(
        "INSTALL httpfs; LOAD httpfs;\n\
         CREATE SECRET open_beam (\n  \
         TYPE http,\n  \
         EXTRA_HTTP_HEADERS MAP {{'Authorization': 'Bearer {token}'}}\n\
         );\n\
         SELECT * FROM read_parquet('{api}/datasets/{dataset}/rows.parquet') LIMIT 10;"
    );
    let sql = format!(
        "psql \"host={host} port=5433 user={user} dbname=beam sslmode=disable\"\n\
         # Password: your API token. The port is the one your administrator\n\
         # set as postgres_bind; PostgreSQL access is off unless they turned it on.\n\n\
         SELECT * FROM {dataset} LIMIT 10;"
    );
    let mcp = format!(
        "claude mcp add --transport http open-beam {base}/mcp \\\n  \
         --header \"Authorization: Bearer {token}\""
    );

    let body = html! {
        div.intro { div {
            h1 { "Developers" }
            p.lede { "Build on Open Beam from your own code, notebooks, SQL tools and AI assistants. Every way in is read-only and sees exactly what your account can read, or less: a token can be limited to some datasets and to a time." }
        } }
        section.panel {
            h2 { "Which way in" }
            div.tablewrap tabindex="0" role="region" aria-label="Ways to connect" { table {
                thead { tr { th { "To" } th { "Use" } th { "Where" } } }
                tbody {
                    tr { td { "Fetch rows or totals from any language" } td { "REST API (JSON or Parquet)" } td { a href="#curl" { "curl" } ", " a href="#python" { "Python" } ", " a href="#r" { "R" } ", " a href="#javascript" { "JavaScript" } } }
                    tr { td { "Query with SQL in a notebook or on your laptop" } td { "DuckDB reading the Parquet download" } td { a href="#duckdb" { "DuckDB" } } }
                    tr { td { "Use psql, DBeaver or a BI tool that speaks PostgreSQL" } td { "PostgreSQL access" } td { a href="#sql" { "SQL clients" } } }
                    tr { td { "Let an AI assistant answer from the data and the model" } td { "MCP server" } td { a href="#mcp" { "Assistants" } } }
                    tr { td { "Keep Excel or Power BI up to date" } td { "OData feed" } td { "Each dataset's " strong { "Use this data somewhere else" } " panel" } }
                }
            } }
        }
        section.panel {
            h2 { "First, make a token" }
            p {
                "In " a href="/account#tokens" { "Settings, API tokens" } ", create one token per program, limited to the datasets it needs, with an expiry. "
                "Replace " code { (token) } " below with it. Keep it out of code you share: read it from an environment variable or a secrets store."
            }
        }
        (snippet("curl", "curl", "Try the API from a terminal.", &curl))
        (snippet("python", "Python", "Into pandas: Parquet keeps every type exactly (whole numbers, decimals, dates); JSON comes a page at a time.", &python))
        (snippet("r", "R", "Into a data frame with httr2 and arrow.", &r))
        (snippet("javascript", "JavaScript", "From Node, or a page you serve yourself. Open Beam's own pages run no script; yours can.", &javascript))
        (snippet("duckdb", "DuckDB", "Query a dataset with SQL on your own machine, in Python, R, a notebook or the DuckDB shell.", &duckdb))
        (snippet("sql", "SQL clients (PostgreSQL)", "Any PostgreSQL client or driver. The connection is unencrypted: keep it on this machine or behind a tunnel.", &sql))
        (snippet("mcp", "AI assistants (MCP)", "Claude Code shown; other MCP clients take the same address and header. Assistants can describe the model, read rows, work out metrics and answer verified questions.", &mcp))
        section.panel {
            h2 { "Reference" }
            ul {
                li { a href="/api/v1/openapi.json" { "OpenAPI document" } ": every endpoint, parameter and response, for generating a client (OpenAPI 3.1; generators may treat 3.1 as beta)." }
                li { "Rows come a page at a time: while " code { "next_skip" } " is a number, ask again with " code { "skip" } " set to it; it is " code { "null" } " on the last page. " code { "count=true" } " adds the total." }
                li { "Filters, sorting and column choice use OData syntax: " code { "filter=region eq 'EU'" } ", " code { "orderby=amount desc" } ", " code { "select=region,amount" } "." }
                li { "Errors are JSON: " code { "{\"error\": {\"code\": \"…\", \"message\": \"…\"}}" } ", with the HTTP status. A message never holds a file path or stack trace." }
                li { "Long numbers: JSON numbers are exact as written, but JavaScript and many JSON readers keep only about 15 digits. Use Parquet for long identifiers and exact decimals." }
            }
        }
    };
    page(StatusCode::OK, layout("Developers", Some(&signed), body))
}

#[cfg(test)]
mod tests {
    use super::psql_host;

    #[test]
    fn the_psql_host_drops_the_port_and_ipv6_brackets() {
        for (base, host) in [
            ("http://127.0.0.1:8787", "127.0.0.1"),
            ("https://beam.example.org", "beam.example.org"),
            ("http://[::1]:8787", "::1"),
            ("https://beam.example.org/beam", "beam.example.org"),
        ] {
            assert_eq!(psql_host(base), host, "{base}");
        }
    }
}
