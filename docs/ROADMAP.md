# Roadmap

Milestones are ordered. Each one should leave the project usable on its own.

## 0.1 — Data feed for Excel and Power BI

- [x] Rust workspace with separate engine, protocol and server crates
- [x] CSV and Parquet datasets declared in `beam.toml`
- [x] Query datasets: summarise, join and de-duplicate with SQL
- [x] Read-only OData v4 feed: service document, `$metadata`, `$select`,
      `$filter`, `$orderby`, `$top`, `$skip`, `$count`, server-driven paging
- [x] Sealed engine: file access limited to configured datasets
- [x] Continuous integration on Linux, Windows and macOS

## 0.2 — Web interface and accounts

- [x] Accounts stored in a local SQLite file, with Argon2id password hashing
- [x] Two roles: administrator and user
- [x] First-run set-up, sign-in, sign-out, change password
- [x] Account management: add, change role, disable, reset password
- [x] Dataset browser: sort, filter and page through tables
- [x] Feed sign-in with account credentials
- [x] Sign-in attempt limiting, anti-forgery tokens, strict content policy

## 0.3 — Your own data, together

- [x] Add CSV, Excel (.xlsx) and Parquet files from the browser
- [x] Uploaded datasets are private to their owner until shared
- [x] Review before saving: private drafts, checks for empty and repeated
      rows and empty columns, optional tidying applied on read
- [x] Read statements and printed reports as they come: find the column names, leave
      out headings and totals, and check the file's own total against its rows
- [x] People directory and personal contacts
- [x] Update a dataset with a new file: see what would change and why each
      total moves, approve it, go back if it was wrong
- [x] Check two lists against each other: what is missing or different, and why
      the totals differ; save the check for next time
- [x] Home shows what needs you: undecided differences, watches and drafts, the
      most money first
- [x] Guess first: say what you expect of a check, then compare
- [x] A practice job on made-up lists: real pages, mistakes explained, help that fades
- [x] Record what was decided about each difference, by whom and why, and show it
      again when the item comes back
- [x] Follow disputes: what is waiting and since when, what was corrected, and a
      file for the other side
- [x] Time limits for disputing, counted from the date of each bill
- [x] Ready-made checks for a freight invoice, goods received and a stock count
- [x] Match by two columns together, such as an order and its part
- [x] Filter by two conditions, kept by Chart, Pivot and downloads
- [x] Watch only the rows a filter shows
- [x] Share and stop sharing dataset by dataset; delete your own datasets
- [x] Download the current view as Excel or CSV; Google Sheets import guidance
- [x] Basic and Advanced modes in Settings; profile name and team
- [x] Advanced: column choice, more filters, feed address and Power Query for a view
- [x] Starts with no configuration file and opens the browser
- [x] Release workflow building downloads for Windows, macOS and Linux
- [x] Personal API tokens, created and revoked in Settings
- [x] Read-only REST API with an OpenAPI description, and Parquet downloads
- [x] Read-only MCP server for AI assistants
- [x] A time limit on every query
- [ ] First published release, and signed downloads
- [x] Combine datasets from the browser (join, de-duplicate) without SQL

## 0.4 — Connect to your data

- [ ] PostgreSQL and SQLite as dataset sources
- [ ] Excel workbooks (`.xlsx`) as dataset sources
- [x] Take up changed data files without restarting, and say how old the data is
- [ ] Built-in TLS

## 0.5 — Dashboards and automation

- [x] Charts on dataset pages: bars and lines, grouped by column or period
- [ ] Dashboards built from panels
- [x] Saved views
- [ ] Scheduled refresh and other automation
- [x] Export to CSV and Excel

## 0.6 — PostgreSQL wire protocol

- [x] Read-only SQL access for PostgreSQL-compatible clients (off by default)
- [ ] Catalog compatibility for the drivers used by Power BI and Excel
- [ ] Built-in encryption for PostgreSQL connections
- [x] Per-query time limits
- [x] Engine memory limit with capped spill to disk, and a cap on queries running at once
- [x] Column-store copies of file datasets for fast queries
- [x] System page and Prometheus metrics for administrators

## 0.7 — Platform

- [ ] Review and sign-off workflow for reported figures
- [x] Audit log of account and data-access events
- [x] Read-only access for AI assistants over MCP
- [x] Descriptions of datasets and columns, verified questions, and hourly watches
- [ ] Notifications when a watch raises an alert
- [ ] An optional Ask page using the user's own key or a local model, limited to the same tools
- [ ] An accuracy check kit: run your own questions against verified answers
- [ ] Optional assistant integrations using the user's own credentials
- [ ] Sandboxed WebAssembly extensions
- [ ] Stable, versioned Rust and HTTP APIs
