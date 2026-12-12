# dashpost – design and security

How the version store, the publishing API and the login work, and what the risks are. Overview and installation:
[README.md](../README.md).

## Design

### Version model

```
<DASHPOST_ROOT>/   (default /var/www/dashpost/dashboard, served by nginx as /dashboard/)
  <name>                     symlink -> <name>@<version>   (current; what /dashboard/<name>/ shows)
  <name>@<version>/          a published version, immutable, e.g. sales@2026-12-12-140545/
  _versions/<name>.json      the version list (read by the version picker)
  _versions/.lock            lock (the service and local publishes), never reachable through nginx
  _versions/.staging-*       upload in progress (same file system, so rename is atomic)
  _shared/, index.html       the shared runtime (only locally, through bin/dashpost-publish)
  dashboards.json            the list on the start page (rebuilt after every change)
```

- **Version ids** are `YYYY-MM-DD-HHMMSS` in **UTC**, so daylight saving changes never give duplicates. The version
  picker shows local time. If two publishes happen in the same second, the second gets the next free second.
- **Why `<name>@<version>` and not `<name>/v/<version>/`:** pages use relative links (`../_shared/dash.js`, `../`,
  `../_auth/logout`). An older version at the same depth works without rewriting any HTML and without changing
  nginx. `/dashboard/sales@2026-12-12-140545/` is an ordinary URL behind the same login. Everything the store writes
  ends up at `<root>/<name>`, `<root>/<name>@*`, `<root>/_versions/<name>.json` or `<root>/dashboards.json`, that
  is, paths built from a validated name. That is the practical equivalent of "never outside `<name>/`".
- **Atomic publishing:** the upload is unpacked and validated in `_versions/.staging-…`. It is then moved with
  `rename` to `<name>@<version>/`, `_versions/<name>.json` is written (tmp + rename) and the pointer is switched
  (new symlink + `rename` over the old one). A reader always sees either the old or the new version, never a mix.
- **Immutable versions and dedup:** files identical to the previous version become hard links (a 280 kB
  `d3.min.js` is stored once). A version must therefore **never be changed in place**. New version = new directory.
- **Unchanged content** (same tree hash as the current version) gives no new version. The answer then has
  `unchanged: true`.
- **Pruning:** the 20 latest versions are kept per dashboard, the current one included (`DASHPOST_KEEP`). Pinned
  versions (`pin`) are kept in addition. After that the oldest are removed until the dashboard fits its quota.
- **Rollback:** `dashpost rollback <name> <version>` locally, or `dashpost-push --rollback` / `POST …/current`
  through the API. Only the pointer and the list change, so moving forward again works the same way.
- **Migration:** a plain directory `<name>/` (without versions) is moved to `<name>@<version>/` with the note
  "Innehållet före versionshanteringen" (the content from before versioning). This happens automatically on the
  first publish, or for all at once with `dashpost migrate`. Back up the store first.

`_versions/<name>.json`:

```json
{
  "id": "sales",
  "current": "2026-12-19-085512",
  "versions": [
    {"id": "2026-12-19-085512", "published": "2026-12-19T08:55:12Z", "updated": "2026-12-19", "title": "…",
     "by": "sales-routine", "key": "3f9a0c11d2", "files": 11, "bytes": 342383, "tree": "<sha256>",
     "note": "Weekly update", "pinned": false}
  ]
}
```

`by` is the key's name, `local` (bin/dashpost-publish, or `--by`) or `migrering` (migration). `key` is the key's
id, which is not secret. The list is newest first.

### Manifest: dashboard.json

Every version must have `index.html` and `dashboard.json`:

| Field | Rule |
|---|---|
| `id` | same as the dashboard's name: `a-z`, `0-9`, `-`, at most 63 characters, not starting with `-` |
| `title` | text, 1–120 characters |
| `description` | text, at most 500 characters (required, may be empty) |
| `updated` | `YYYY-MM-DD`, the date of the data |
| `source` | optional text, at most 300 characters |
| `tags` | optional list of at most 10 names |
| `x-…` | custom fields, optional |

Unknown fields are an error. That is deliberate, so typos don't go unnoticed.

### Content rules (the same locally and through the API)

- Only regular files and directories. Symlinks, hard links, devices, FIFOs and the like stop the publish.
- Every path segment: starts with a letter or digit, then `A-Z a-z 0-9 . _ -`. No `..`, no absolute paths, no
  hidden files, at most 6 levels and 200 characters. Two files that differ only in case are not accepted.
  Locally, hidden files (`.git` …) are skipped, but in an uploaded archive they are an error.
- Allowed file extensions: `html htm css js mjs json svg png webp jpg jpeg gif ico avif csv tsv txt md woff2`.
- All `*.json` must parse.
- Limits: 20 MB uploaded (compressed), 50 MB unpacked, 20 MB per file, 1000 files. Quota: 200 MB per dashboard
  (all versions, hard links counted once) and 1 GB for the whole store. At least 2 GB must be free on the disk
  afterwards. Everything can be changed with `DASHPOST_*` in the unit file.

### The API (dashpost serve, `/dashboard/_api/v1`)

The service `dashpost serve` only listens on loopback (default `127.0.0.1:7791`) and refuses to start on any other
address. nginx sits in front with TLS (`deploy/nginx-dashpost.conf`).

| Method and path | Access | What |
|---|---|---|
| `GET /health` | none | 204 (for monitoring, reveals nothing) |
| `GET /whoami` | key or session | the key's id, name, scope, mode and expiry (with only a session: `{"session": true}`) |
| `GET /client/dashpost-push` | none | the client script (nothing secret in it) |
| `GET /client/dashpost-skill` | none | the agent skill (`skills/dashpost/SKILL.md`, built into the binary). Open because setup scripts in cloud environments don't see the environment's variables. |
| `GET /client/<name>` | key or session | extra scripts from `DASHPOST_CLIENTS_DIR` |
| `GET, POST /keys`, `POST /keys/<id>/revoke` | **session only** | your own keys on the web (see below) |
| `GET /d` | key or session | dashboards the key may see |
| `GET /d/<name>/versions` | key (scope) or session | the version list |
| `GET /d/<name>/versions/<version\|current>/manifest` | key (scope) or session | the version's dashboard.json |
| `GET /d/<name>/versions/<version\|current>/archive` | key (scope) or session | the version as tar.gz |
| `POST /d/<name>/versions` | **key only** (scope) | publish: the body is tar or tar.gz. `?dry_run=1` only validates, `?overlay=1` lays the files on top of the current version. Optional note in the header `X-Dash-Note` (UTF-8, at most 200 characters). |
| `POST /d/<name>/current` | **key only** (scope) | `{"version": "…"}`: rollback or forward. The body is parsed after the key check; bad JSON gives `invalid`. |
| `POST /mcp` | **key only** | the Claude connector (MCP), see below |
| `POST /oauth/register`, `GET/POST /oauth/authorize`, `POST /oauth/token` | see below | OAuth for the connector |

Answer to a publish:

```json
{"ok": true, "url": "/dashboard/sales@2026-12-19-085512/", "current": "/dashboard/sales/",
 "result": {"version": "2026-12-19-085512", "unchanged": false, "dry_run": false, "files": 11, "bytes": 342383, "pruned": []}}
```

Errors have the form `{"error": "<code>", "message": "<text>"}` with 400 (`invalid`), 401 (`key_required`,
`bad_key`), 403 (`out_of_scope`, `browser`), 404 (`not_found`), 413 (too large), 429 (`rate_limited`), 503 (`busy`)
and 507 (`quota`). Server errors (500, `internal`) send no detail out. The detail is in the log.

**Client:** `bin/dashpost-push` needs only bash, curl and tar (`--help` shows everything). Examples:

```
export DASHPOST_URL=https://example.com/dashboard/_api/v1
export DASHPOST_KEY=…            # or a file in ~/.config/dashpost/push.key (600)
dashpost-push --whoami
dashpost-push --check sales ./site                     # validate without publishing
dashpost-push --note "Week 51" sales ./site            # publish
dashpost-push --versions sales
dashpost-push --get sales current ./fetched            # fetch the current version to build on
dashpost-push --rollback sales 2026-12-12-140545
```

## Security

### Keys

- **One key per publisher and purpose**, for example `sales-routine`. It only covers certain dashboards (`scopes`:
  names, `prefix-*` or `*`) and has a **mode**:
  - `data` (default on the command line): the key may only send `data/*.json|csv|tsv|txt` and `dashboard.json`,
    and of that only `updated` is used. Everything else is taken from the current version. A leaked data key can
    therefore show wrong numbers, but cannot run code in the browser.
  - `full`: the whole dashboard, including HTML and JS. It should only be used locally or in environments you
    trust.
- **Format:** `dpk_<id>_<secret>`. The id is 10 hex characters and not secret. The secret is 32 random bytes
  (256 bits) in base64url.
- **Storage:** `~/.config/dashpost/keys` (600) has one JSON line per key with `SHA-256("dash-publish-key-v1\0" id
  "\0" secret)`, never the secret itself. With 256 bits of entropy a fast hash is enough. The comparison runs in
  constant time, and unknown ids still compute a hash.
- **Issued locally** on the server by the user who owns the store. The key is written exactly once, to stdout or
  to a new file (600) with `--out`:
  ```
  dashpost key new --name sales-routine --scope sales --mode data --days 90
  ```
  The lifetime is 1–365 days (default 90).
- **Revoke:** `dashpost key revoke <id>`. The key file is read on every request, so it takes effect at once.
  Expired and revoked keys stay in the file as a trace, and `key list` shows their state.
- Keys are **never** written to logs, commits, notifications or documentation. The audit log and the journal only
  have id and name. `dashpost-push` sends the key in a header through a file descriptor (`-H @<(…)`), so it does
  not show up in `ps`.

### Transport and access

- HTTPS only, through nginx. The service binds loopback only, and the client refuses `http://` except to
  127.0.0.1/localhost. The port never needs to be opened in the firewall.
- **GET** requires a key (within scope) or a valid login session with an account on the allowlist. The exceptions
  are `/health` and the built-in `/client/dashpost-push` and `/client/dashpost-skill`.
- **Writing** requires `Authorization: Bearer`. The `dash_session` cookie is never accepted for writing, and a
  request with an `Origin` header (every browser POST) is refused with 403. CSRF from a page in the browser is
  therefore not possible. CORS is not enabled.
- **Rate limits:** nginx allows 30 requests/min per IP with burst 20. In the service an IP is locked out for 15
  minutes after 10 wrong keys, a key may publish at most 30 times per hour, and at most 2 heavy jobs (publish,
  archive) run at once.
- **Size:** 20 MB in nginx (`client_max_body_size`) and in the service. Unpacking counts bytes and entries, so a
  gzip bomb is stopped (also in pax headers). Quotas and the minimum free disk space are checked before every new
  version.
- **Unpacking** only writes through validated relative paths into a new, empty directory (`create_new`,
  0644/0755). It never follows symlinks and creates no other file types. The tests (`cargo test`) cover traversal
  (`../`, absolute, `a/../../`), symlinks, hard links, FIFOs, hidden files, wrong extensions, duplicates, broken
  JSON, size limits, gzip bombs, scope, key checks, the data key's restrictions, pruning and rollback.

### Audit log

`~/.local/state/dashpost/audit.log` (600) and the journal (`journalctl -u dashpost`) have one JSON line per
publish, rollback, key event and rejected key. The line has time, IP, action, dashboard, version, the key's id and
name, mode, uploaded size, files, bytes, status and error code. The key itself is never logged, and for a wrong
key only the id part is logged.

### Uploaded HTML on the site's origin (the main risk)

Everything under `/dashboard/` runs on the site's origin, the same origin as the login. A dashboard with malicious
JS (from a leaked **full** key or a tricked agent) could, in a logged-in user's browser:

- read all other dashboards and their data (same origin, the cookie is sent along), and read the API's GETs
  through the session. That gives nothing beyond what the pages already show.
- open `/dashboard/_auth/login` with `window.open` and, since it is the same origin, read and change that page's
  DOM. It could then **capture the rootcard password** as it is typed. The page's CSP does not protect against an
  opener on the same origin.
- **not** read the cookie (HttpOnly) and **not** write through the API (requires a key in a header, and a POST
  with `Origin` is refused).
- send data to other hosts. That is limited by the CSP below (`connect-src`/`img-src 'self'`, `form-action
  'self'`). No CSP can stop navigation to another page.

Measures:
1. **Data keys** wherever possible. External environments never get a full key.
2. **Headers for `/dashboard/`** (in `deploy/nginx-dashpost.conf`): `Content-Security-Policy: default-src 'self';
   script-src 'self' 'unsafe-inline' https://track.webpulseanalytics.com; style-src 'self' 'unsafe-inline';
   img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self' https://track.webpulseanalytics.com;
   frame-src 'self'; frame-ancestors 'self'; form-action 'self'; base-uri 'none'; object-src 'none'`, plus
   `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin` and `X-Frame-Options: SAMEORIGIN`. Hidden
   files give 404. `'unsafe-inline'` is needed because most dashboards have inline scripts. External resources are
   blocked, except the webpulse analytics that the list page (`site/index.html`) loads.
3. **Long term (open question):** put the dashboard content on its own origin (e.g. `dash.example.com`) with its
   own cookie, so uploaded JS never shares an origin with the login page. The CSP could then also be tightened
   with a nonce.

### Cloud sessions and the key

- The key goes in as the **environment variable** `DASHPOST_KEY` in the cloud environment the agent or routine
  uses. The environment must allow network access to the site. The client is fetched without a key:
  ```
  curl -fsS "$DASHPOST_URL/client/dashpost-push" -o /tmp/dashpost-push && chmod +x /tmp/dashpost-push
  ```
- **Risks:**
  - Every session in the environment sees the variable, including those that read untrusted web content. Prompt
    injection could make the agent print the key or send it somewhere.
  - The environment's settings are visible to whoever has access to the account.
- **Mitigations:**
  - One data key per dashboard and routine.
  - Short lifetime: 30–90 days, then renew it.
  - A separate environment for the routine, with as narrow network access as possible.
  - Read the audit log now and then.
  - Revoke at once on suspicion.
- The setup script of a cloud environment does **not** see the environment's variables. That is why
  `/client/dashpost-skill` and `/client/dashpost-push` are open, and the skill is installed from a fixed address
  without a key.
- Worst case with a leaked data key: wrong numbers in a dashboard until someone rolls back. No code runs.

## Security review 2026-12-12 (before the first release)

A review of the API, the clients, `dashpost setup` and the published dashboards that existed. The dependencies
(153 crates in Cargo.lock) were checked against OSV, and no known vulnerabilities were found.

| # | Finding | Severity | Status |
|---|---|---|---|
| 1 | Uploaded HTML/JS shares an origin with the login page. Code from a **full** key can show a fake login (even with the right URL via `history.pushState`) and capture the rootcard password. No CSP or check in the page can stop that on the same origin. | High (requires a full key) | Documented. Measure: data keys by default. Long term: content on its own origin. |
| 2 | "A data key cannot run code" only holds if the dashboard shows data safely. The CSP allows `'unsafe-inline'`, so data put into `innerHTML` without escaping can run script (`<img onerror>`). | High (if the dashboard gets it wrong) | Fixed in the runtime: `dash.esc()` in dash.js, the rule in README, SKILL.md and here. The examples use `textContent`. |
| 3 | The per-IP rate limit relies on `X-Real-IP` from nginx. Without the header everyone counts as the same IP, and an attacker could then lock everyone out for 15 minutes. | Low | The nginx template sets the header. The service binds loopback only, so the header cannot be forged from outside. |
| 4 | `/client/<name>` reads from `DASHPOST_CLIENTS_DIR`. Names are validated, symlinks and files over 1 MB are refused, and a key or session is required. The directory should only be writable by its owner. | Info | Ok |
| 5 | The client fetched from the server is run with `bash`. Whoever controls the server therefore controls the client. HTTPS is required (http only to loopback). | Info | Ok, by design |
| 6 | `dashpost setup` validates origin, user and paths (no injection into unit and nginx files), only writes to an empty directory and does not touch the system. | Info | Ok, with tests |

Rule for dashboards: values from `data/` are shown with `textContent` or `dash.esc()`, never raw in `innerHTML`.
Libraries are kept locally (the CSP blocks external sources). SVG and JS can only be uploaded with a full key.

## Login with GitHub and Google (2026-12-12)

- OAuth 2.0 authorization code with PKCE (S256). `state` is 32 random bytes, valid for 10 minutes, single use,
  and must match the `dash_oauth` cookie (HttpOnly, SameSite=Lax, only `/dashboard/_auth/oauth`). That stops
  login CSRF, that is, someone logging the victim in to the attacker's account.
- The callback address is fixed (`<first origin>/dashboard/_auth/oauth/<provider>/callback`), and `next` goes
  through the same `safe_next` as rootcard.
- The code exchange and the user request only go to the provider's fixed https addresses (no redirect is followed,
  the answer is at most 256 kB). The access token is only used to fetch the user and is not stored. GitHub is
  asked for no scope. Google is asked for `openid email`, and the e-mail address is only used in the log, and only
  if it is verified.
- Accounts are `github:<numeric id>` and `google:<sub>`, not usernames or e-mail addresses, which can change or be
  reused. The allowlist decides, exactly as for rootcard. The provider only does the identification.
- The client secret is read from a file, not from the environment, so it does not show up in `systemctl show` or
  `/proc`.
- Sign-ins in progress are held in memory (at most 256). The nginx template therefore has a rate limit on
  `/dashboard/_auth/` (`dashpost_auth`, 60/min per IP), so a single client cannot fill the list.

## Your own keys on the web (2026-12-12)

- Logged-in users (accounts on the allowlist) create, list and revoke their own keys on
  `/dashboard/_shared/keys.html` through `GET/POST /dashboard/_api/v1/keys` and `POST …/keys/<id>/revoke`. The key
  gets the field `owner`, and you only see and revoke your own.
- CSRF: writing requires a valid session, an `Origin` equal to one of `DASHPOST_ORIGINS` and
  `Content-Type: application/json`. A form on another site cannot meet that, and another origin may not send JSON
  without a preflight, which the service does not answer. The key API (Bearer) still refuses every request with
  `Origin`.
- The default is `*` and `full`, since the goal is for Claude to be able to create dashboards. The page offers
  `data` and limited scopes. At most 20 active keys per account and at most 365 days.
- The risk from finding 1 (full key ⇒ JS on the site's origin) applies to everyone allowed to create full keys.
  Everyone on the allowlist is therefore trusted to publish code. Turn it off with `DASHPOST_SELF_SERVICE=0` if
  that is not the case.

## The Claude connector: MCP and OAuth (2026-12-12)

The ordinary Claude apps (claude.ai, Desktop, mobile, Cowork) have neither a shell with environment variables nor
a file system for skills, and the key must not be pasted into a prompt. dashpost is therefore its own MCP server
with OAuth, which Claude adds as a "custom connector". The same connector works in Claude Code
(`claude mcp add --transport http …`). A key in the request header `Authorization: Bearer …` works as well, with
no OAuth at all.

- **MCP** (`POST /dashboard/_api/v1/mcp`, `src/mcp.rs`): Streamable HTTP without sessions and without SSE. Every
  POST is a JSON-RPC message (or a batch) and gets a JSON answer; notifications get 202. GET/DELETE give 405.
  Methods: `initialize`, `ping`, `tools/list`, `tools/call`. The tools (`whoami`, `list_dashboards`,
  `get_dashboard`, `list_versions`, `dashboard_template`, `publish_dashboard`, `rollback_dashboard`) go through
  the same store and checks as the API: scope and mode, `Store::publish_files` (the same `Writer` as the tar
  unpacking), the per-key rate limit, the `heavy` semaphore and the audit log (`"via": "mcp"`). Errors in the
  tools become `isError`, not protocol errors.
- **Access:** only `Authorization: Bearer <key>`; the session cookie is never accepted here. Without a key or with
  a wrong one the service answers 401 with `WWW-Authenticate: Bearer resource_metadata="…"` (RFC 9728), so the
  client finds the login. `Origin` is not refused (unlike the rest of the API): without cookies there is no CSRF,
  and browser-based MCP clients should work. CORS `*` on `/mcp`, `/oauth/register`, `/oauth/token` and metadata.
- **OAuth 2.1:** the issuer is the site's origin, so the metadata lives at the root:
  `/.well-known/oauth-authorization-server` (RFC 8414) and
  `/.well-known/oauth-protected-resource[/dashboard/_api/v1/mcp]`. The nginx template passes them to
  `dashpost serve`. Only `authorization_code` with PKCE S256.
  - **Registration** (RFC 7591) stores nothing: the client id is `dpc_<base64url(JSON with name, redirect_uris,
    whether the client has a secret)>.<HMAC>` with a key derived from dashpost-auth's secret. A client secret, if
    any, is an HMAC of the id. A redirect_uri must be https, or http to localhost/127.0.0.1/[::1] (Claude Code),
    without a fragment and without `user@`. At most 30 registrations per IP and hour.
  - **Consent:** `/oauth/authorize` checks the client, the redirect_uri (exact match), `response_type=code` and
    PKCE before showing anything; a wrong client or redirect_uri gives an error page, never a redirect. The
    request is kept in memory (15 min, at most 2000) under a random id, and the login gets
    `next=/dashboard/_api/v1/oauth/authorize?req=<id>` (so `next` passes `safe_next` and loses no parameters). The
    page shows the client's name and the host it returns to, the account, and a choice of mode, scope and
    lifetime. The answer requires a session and an `Origin` equal to the site's (CSRF). The page has
    `frame-ancestors 'none'` and `X-Frame-Options: DENY` (clickjacking), but no `form-action`, since browsers also
    apply it to the redirect back to the client.
  - **The code** (32 random bytes) is valid for 5 minutes and only once, even if the exchange fails. The exchange
    requires the same client id, the right secret for clients with a secret, the same redirect_uri if one is
    sent, and PKCE. Failed exchanges count towards the same per-IP lockout as wrong keys.
  - **The access token is an ordinary key** (`owner` = the account, named after the client, e.g. `claude`), with
    the mode, scope and lifetime that were chosen. It shows up and can be revoked on the API keys page, and counts
    towards the limit of 20 active keys. No refresh token: when the key expires or is revoked, Claude asks for a
    new login.
- **Off** if dashpost-auth's secret, `DASHPOST_ORIGINS` or self-service is missing (`DASHPOST_SELF_SERVICE=0`):
  then the metadata and OAuth answer 404, and `/mcp` only accepts keys created by hand.
- **Risks:** the same as for your own keys on the web (a full key can publish JS on the site's origin). What is
  new is that another site can start a consent against its own redirect_uri; the logged-in user must then click
  **Allow** themselves on a page that shows the client's name and host. That is the usual OAuth risk and the
  reason the host is shown. The Claude apps call from Anthropic's servers, so the key passes through them; it is
  stored there as the connector's token.
