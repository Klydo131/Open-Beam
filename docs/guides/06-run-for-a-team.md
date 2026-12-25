# 6. Run Open Beam for a team

Open Beam is a single long-running program. To share it, run it on a machine
that stays on and put HTTPS in front of it.

## What kind of hosting works

| Hosting | Suitable | Why |
| --- | --- | --- |
| A computer or server you control | Yes | Runs the `beam` program directly. |
| A virtual machine from any cloud provider | Yes | Same as above. |
| A container platform that runs long-lived services | Yes | Build the binary into a container image. |
| Serverless or edge function platforms | No | They run short-lived functions and cannot host a long-running native program with an embedded database engine. |
| A static website host | No | Open Beam is a server, not a set of files. |

A tunnel or reverse-proxy service can sit in front of any of the suitable
options to provide the HTTPS address.

> These are general requirements. Open Beam has not yet been tested on
> specific hosting providers; reports of what works are welcome.

## Step 1: Create the administrator on the server

Open Beam will not listen beyond its own computer until an administrator
exists; otherwise the first visitor would be offered that account. On the
server, run:

```bash
export BEAM_ADMIN_PASSWORD='choose-a-long-password'
```

```bash
cargo run --release -- --config beam.toml create-admin yourname
```

## Step 2: Put HTTPS in front

Keep Open Beam listening on `127.0.0.1` and let a reverse proxy on the same
machine accept HTTPS and forward to it. For example, with
[Caddy](https://caddyserver.com), which obtains certificates automatically:

```text
beam.example.org {
    reverse_proxy 127.0.0.1:8787
}
```

## Step 3: Tell Open Beam its public address

So that the links it sends to Excel and Power BI are correct, set in
`beam.toml`:

```toml
public_url = "https://beam.example.org"
```

This is required, not only tidy: Open Beam refuses form posts whose origin
does not match its own address, which protects against forged requests.
Without `public_url`, a proxy that passes on a different host name makes
sign-in and every other form fail.

## Step 4: Keep it running

Use your operating system's service manager (systemd on Linux, Task Scheduler
or a service wrapper on Windows) to start Open Beam at boot, and to start it
again if it stops. If the query engine ever fails inside, Open Beam exits
on purpose rather than answer every request with an error, so a restart
brings it back:

```text
[Service]
Restart=on-failure
```

With Docker, use `--restart unless-stopped`.

## Step 5: Add your team

Sign in at your public address and add an account for each person. See
[Manage accounts](05-manage-accounts.md).

## Keep an eye on it

Administrators get a **System** page: how much memory the query engine
uses against its limit, temporary spill files, how fast queries are, how
many timed out or ran out of memory, and the slowest recent ones.

Monitoring tools such as Prometheus and Grafana can read the same figures
at `/metrics`, signed in as an administrator, for example with a personal
API token:

```text
scrape_configs:
  - job_name: open-beam
    authorization: { credentials: "obt_your_admin_token" }
    static_configs: [{ targets: ["127.0.0.1:8787"] }]
```

To change the limits, see `memory_limit_mb`, `spill_limit_mb` and
`max_concurrent_queries` in `beam.example.toml`.

On Linux, start the server with `MALLOC_ARENA_MAX=2` set. The system's
memory allocator otherwise keeps a separate pool for each thread that has
run a query, and holds on to freed memory there. In a test of 4,000 mixed
requests over a 2-million-row file, eight at a time, the whole process
settled near 600 MiB without the setting and stayed between 204 and
245 MiB with it, at the same speed. The query engine's own memory was back
to zero after every request either way. For a systemd service:

```text
[Service]
Environment=MALLOC_ARENA_MAX=2
```

## Back up

Two things are yours to keep safe: `beam.toml` and the accounts file
`beam-accounts.sqlite`. Back them up together with your data files.

## Where the data lives

Open Beam does not host your data. It reads the files you list, from wherever
you keep them, and stores only accounts in a small SQLite file beside
`beam.toml`.

### When a file changes

Replace a data file and Open Beam takes it up by itself, 10 to 20 seconds
after the file stops changing. No restart is needed. Every page and chart,
Excel, Power BI and every dataset worked out from the file move to the new
data together. The line under a dataset's tabs says when its data last
changed.

If the new file cannot be used, the last good data stays and the page says
why. That happens when:

- **the file is missing or cannot be read**: put it back;
- **its columns are different**: restart Open Beam to use the new columns;
- **values no longer fit their column**, such as words, or decimals in a
  column that held whole numbers: correct the file, or restart Open Beam to
  read its columns afresh.

A large refresh in Excel or Power BI that is overtaken by new data stops
with an error instead of mixing old and new rows. Refresh again.

Two things still need a restart: changes to `beam.toml`, and a link that now
points at a different file. When adding data is turned off
(`max_upload_mb = 0`), files are read directly each time instead, so changes
show at once.

Reading directly from PostgreSQL and SQLite
databases that you operate is on the [roadmap](../ROADMAP.md).
