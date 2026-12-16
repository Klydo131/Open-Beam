# Security Policy

## Reporting a vulnerability

Please do not open a public issue for security problems. Use GitHub's
[private vulnerability reporting](https://github.com/Klydo131/Open-Beam/security/advisories/new)
so the report reaches the maintainers privately. Include the version or commit,
what you observed, and steps to reproduce it. You can expect an acknowledgement
within seven days.

## Supported versions

Open Beam is pre-1.0. Security fixes are applied to the `main` branch only.

## What Open Beam does to protect you

The threat model and defences are described in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#security-model). In short: the
service is read-only, listens only on your own machine by default, requires
sign-in, reads only the files you configure, and treats every network request
as untrusted.

Against attacks that need no account:

- **Slow and flooding clients.** A client must send a request's headers
  within 10 seconds, an idle connection is closed after 10 seconds, and a
  request must be answered within 10 minutes. At most 1,024 connections are
  open at once and 64 from any one address; more are closed at once.
- **Password guessing.** Five failures lock a username for five minutes;
  30 failures from one address, across any usernames, lock that address,
  so one common password cannot be tried against every account. New
  passwords are at least 15 characters (NIST SP 800-63B-4, for a password
  that is the only factor); those that guessing tools try first (common passwords with digits
  added, keyboard runs, one repeated character) are refused.
- **Other websites.** A page on another site cannot post forms here, load
  our data as a script or image, frame our pages, or time our answers to
  learn about a visitor: browsers label such requests and they are refused.
  Following a link from another site still works. Pages on other
  subdomains of the same site (`same-site`) count as ours, as they do for
  cookies, so do not run untrusted sites on sibling subdomains. Pages share no window
  with other sites (`Cross-Origin-Opener-Policy`), nothing here may be
  embedded elsewhere (`Cross-Origin-Resource-Policy`), and no page may ask
  for the camera, microphone, location or other devices.
- **Crawlers and AI bots.** `robots.txt` and an `X-Robots-Tag` header ask
  every crawler, search engine and AI training bot to keep nothing; those
  that ignore the request still meet the sign-in.
- **HTTPS.** When `public_url` is an `https://` address, browsers are told
  to use only HTTPS for a year (HSTS) and to upgrade any plain link.
- **Dependencies.** Every dependency is checked against the RustSec
  advisory database on each change and weekly, and updates are proposed
  weekly. Reports can also be sent as described in
  `/.well-known/security.txt` (RFC 9116).

## Known limits

- **Behind a reverse proxy, list it in `trusted_proxies`.** Otherwise every
  visitor arrives from the proxy's address and the per-address sign-in limit
  does not apply (the per-username and overall limits still do). Once
  listed, the proxy's `X-Forwarded-For` names the visitor, read from the
  right; the header is ignored from every other address. Connection limits
  per address still see the proxy, which has only the overall limit, so
  limit connections per visitor in the proxy itself.
- **PostgreSQL connections** are limited to 64 at once and 8 from any
  one address other than this machine, apart from the website's.
- **PostgreSQL clients that read slowly** hold one of two places kept for
  streamed results, apart from the places every other query uses, so they
  can delay each other but not the website or the data feed.
- **Joined text is cut to 10,000 characters.** A formula's `&`, and `||`,
  `concat` and `concat_ws` over PostgreSQL, stop there, however often a
  query feeds a result back in. The engine allows one value up to 4 GB, and
  reaching that inside a join stops the engine for every user until a
  restart. For the same reason PostgreSQL refuses `repeat`, `format`,
  `printf`, `regexp_replace`, `string_agg`, `listagg` and recursive
  queries; takes `lpad`/`rpad` only with a written length up to 10,000 and
  `replace` only with written text that cannot grow; takes lists only of
  written values; and refuses a column built from a long chain of other
  columns' names, which the engine expands in full without being
  interruptible.
- **Run Open Beam under something that restarts it.** After an internal
  error the query engine refuses all work until it is opened again, so
  Open Beam then reports 503 at `/healthz` and exits with status 1 within
  two seconds, rather than keep serving only errors. Use
  `--restart unless-stopped` with Docker, or `Restart=on-failure` with
  systemd.
- **Compressed uploads may stand for at most 256 MB.** An Excel file is
  measured as it is unpacked. A Parquet file is measured before it is
  read: its compressed pages from its own record, then what they stand
  for, the bytes of its text plus eight for every other value, since a
  value stored once can repeat on every row. Parquet columns of lists or
  groups of values cannot be measured that way and are refused.
- **File uploads may take up to 10 minutes to arrive;** every other
  request's body must arrive within 30 seconds.

- **No built-in TLS yet.** To serve Open Beam beyond your own machine, place it
  behind an HTTPS reverse proxy and set `public_url` to the HTTPS address, so
  that passwords and session cookies are never sent in the clear. Setting
  `public_url` is also what lets sign-in and other forms work when the proxy
  passes on a different host name than the one in the browser.
- **Checking a new upload runs as a query.** Reading the whole file for
  the review page, and the readings it offers, run under the query time
  limit and in the places for running queries, so a large file or a
  reloaded page cannot hold the engine for longer than one query may.
- **Uploaded files are parsed on the server.** CSV and Parquet are read by
  DuckDB and Excel workbooks by `calamine`. Uploads are limited in size, and
  workbooks that declare more than 256 MB unpacked are refused, but a declared
  size can be falsified, so a crafted workbook can still use a lot of memory.
  Only signed-in accounts can upload.
- **Dataset names are shared across all accounts.** Two datasets cannot
  have the same name, so when a name is refused as "already in use", that
  tells you some dataset by that name exists, even one you cannot see. Avoid
  putting sensitive words in dataset names.
- **Sign-in attempts are limited per username, per address and in total.**
  Five failures lock a username for five minutes, 30 lock an address,
  attempts in flight count towards that,
  an attempt abandoned part-way counts as a failure, at most four password
  checks run at once, and when 32 more are already waiting the server answers
  that it is busy instead of queueing.
- **Built-in datasets are visible to every account.** Datasets from
  `beam.toml` are shared with everyone; datasets added in the browser are
  private to their owner, the people they share with, and administrators.
- **Feed clients send the password with each request.** This is how HTTP Basic
  authentication works; it is the method Excel and Power BI support for OData.
- **Calculated columns are parsed, not passed on.** A formula is read by
  Open Beam's own parser: names must be the dataset's columns and are
  quoted, text is quoted, kinds are checked, and no function can name a
  table, a file or a setting. A formula may be 500 characters, nest 32
  deep and compile to at most 16 KB of SQL, so planning it stays quick;
  the query time limit only starts once a query is planned.
- **Queries are limited in time and memory.** Every query is cancelled after
  `query_timeout_seconds` (30 by default). The engine may use
  `memory_limit_mb` (half the computer's memory by default); a query needing
  more spills to temporary files in the upload folder, capped by
  `spill_limit_mb`, and past that stops with a clear message. At most
  `max_concurrent_queries` run at once. Some engine operations cannot spill,
  so a single very large query can still fail rather than finish.
- **Fast copies of datasets live in the upload folder.** Each file dataset
  is kept as a compressed column-store copy in `.cache` inside the upload
  folder; it holds the same data as the original, so protect that folder as
  you protect the data files.
- **Metrics are for administrators.** `/admin/system` and `/metrics` need an
  administrator. The slow-query log keeps statements with quoted values
  replaced, but table and column names remain visible.
- **PostgreSQL access is unencrypted.** It is off by default. When turned on
  with `postgres_bind`, it accepts only personal API tokens, never account
  passwords, but the token travels in the clear. Keep it on `127.0.0.1` or
  reach it through an encrypted tunnel.
- **API tokens are bearer credentials.** Anyone holding a token can read what
  it may read until it expires, is revoked, the account is disabled, or the
  account is removed. A new token expires in 90 days unless its owner
  chooses otherwise (at most a year, or never), and can be limited to some
  datasets on every way in (RFC 9700, least privilege). Tokens made before
  this existed never expire. Every token is read-only. An open PostgreSQL
  connection looks its token up again before each statement, so one that
  expires or is revoked, or an account that is disabled, ends it. A limited
  token's AI assistant sees only the part of the model about its datasets.
  Open Beam stores only a digest of each token.
- **AI assistants read data you let them read.** The MCP endpoint is
  read-only and tells the assistant to treat dataset contents as data, but an
  assistant may still be misled by text inside a dataset. Connect assistants
  only to datasets you are willing to show them.
- **Watches run on the server's behalf.** A watch is set up by the
  dataset's owner or an administrator and its results, including totals, are
  shown to everyone who can see the dataset. Results are recorded only while
  the dataset exists.
- **The model (ontology) is written by an administrator** and trusted like
  `beam.toml`. It may only name datasets from the configuration, never
  uploads, so it cannot reveal a private dataset. AI assistants receive it
  marked as a description of the data, not instructions. The Model page
  shows a few example rows of each object and the first rows breaking
  each rule; these come from configured datasets, which every account
  can read already. Administrators
  can change it on the Model page. Saving replaces the model file, which
  needs write access to the folder that holds it; without that access a
  change is refused and nothing changes.
- **The configuration file and the machine are trusted.** Anyone who can edit
  `beam.toml` chooses which files are served, and anyone who can run commands
  on the machine can create an administrator.
- **Sign-in limiting is per username.** Someone who can reach the sign-in page
  can keep a known username locked by guessing repeatedly. Limit who can reach
  the page, and note that the lock clears by itself after five minutes.
- **The security record goes to standard error.** Every sign-in (web,
  data feed and PostgreSQL, succeeded or not), sign-out, refused API
  token, refused administrator page, refused form token, form posted from
  another site, account change, API token change and model change is
  written as one JSON line, and so is every read of a dataset through the
  REST API, the OData feed and each MCP tool call (`data_read`: the path
  or tool, the dataset, how the reader signed in and, for MCP, the rows
  counted). Each line has the time in UTC, the account and, where
  known, the visitor's address (after OWASP ASVS 5.0 chapter V16). No
  password, token or cookie is written, and a name typed at sign-in is
  written only when it names an account. Open Beam does not keep or rotate
  these lines: let the service manager (systemd, Docker) keep them,
  ideally on another machine, so someone who breaks in cannot erase them.
  Attempts turned away because a name or address is locked out are
  recorded without the name. A refusal that repeats (the same kind, from
  the same address, for the same account) is written at most once a
  minute, with a count of the ones left out, so a flood of guesses
  cannot flood the record: 300 wrong passwords in a row write six lines.
  Sign-ins that fail for names that are not accounts are limited the same
  way. A count written when its minute has passed carries that time, not
  the time of the attempts it counts.

## Your data and credentials

Open Beam ships with no accounts, no default password and no hosted service,
and sends no telemetry. Accounts are created by you on first run and stored in
`beam-accounts.sqlite`, which holds password hashes, not passwords. Do not
commit `beam.toml`, the accounts file, data files or passwords to a public
repository; this project's `.gitignore` excludes them for that reason.

`beam backup` copies the accounts file, the model and uploaded files to a
folder; protect backups as you protect the server, since they hold the
same password hashes and data. `beam restore` checks every file's digest
and the database before changing anything, so a backup altered or
damaged since it was made is refused.
