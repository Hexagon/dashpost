---
title: API reference
nav_title: API
parent: Using dashpost
nav_order: 6
---

`dashpost-push` covers everything below, so you only need this to write your own client. The API lives at
`https://your.site/dashboard/_api/v1`. Send the key as `Authorization: Bearer dpk_…`.

## Endpoints

| Method and path | Needs | Does |
|---|---|---|
| `GET /health` | nothing | `204`, for monitoring |
| `GET /whoami` | key | `{"id", "name", "scopes", "mode", "expires"}` |
| `GET /client/dashpost-push` | nothing | the client script |
| `GET /client/dashpost-skill` | nothing | the agent skill (`SKILL.md`) that matches this server |
| `GET /client/<name>` | key or login | an extra script from the server's `DASHPOST_CLIENTS_DIR`, if any |
| `GET /d` | key or login | the dashboards the key covers, as a JSON array of names |
| `GET /d/<name>/versions` | key (scope) or login | the version list, newest first |
| `GET /d/<name>/versions/<version>/manifest` | key (scope) or login | that version's `dashboard.json` |
| `GET /d/<name>/versions/<version>/archive` | key (scope) or login | that version as `tar.gz` |
| `POST /d/<name>/versions` | key (scope) | publish a new version |
| `POST /d/<name>/current` | key (scope) | `{"version": "…"}`: make that version current (rollback or forward) |

| `POST /mcp` | key | the [Claude connector](/use/claude/) (MCP, Streamable HTTP, JSON responses only) |
| `/oauth/register`, `/oauth/authorize`, `/oauth/token` | – | OAuth 2.1 for the connector: dynamic client registration, login and consent, PKCE (S256) |

The OAuth metadata is at `https://your.site/.well-known/oauth-authorization-server` and
`https://your.site/.well-known/oauth-protected-resource/dashboard/_api/v1/mcp`. The access token it hands out is an
ordinary key, so `/mcp` also accepts any key you create yourself.

`<version>` is a version id such as `2026-12-12-140545`, or `current`.

## Publishing

The body is a `tar` or `tar.gz` of the dashboard directory, paths relative to it, at most 20 MB.

| Option | |
|---|---|
| `?dry_run=1` | validate only; nothing is published, and it does not count against the rate limit |
| `?overlay=1` | lay the files on top of the current version instead of replacing it |
| `X-Dash-Note: <text>` | a note shown in the version dropdown (UTF-8, at most 200 characters) |

With a `data` key the upload may only contain `dashboard.json` and `data/*.{json,csv,tsv,txt}`; the rest comes from
the current version, and of `dashboard.json` only `updated` is used.

```json
{"ok": true, "url": "/dashboard/sales@2026-12-19-085512/", "current": "/dashboard/sales/",
 "result": {"version": "2026-12-19-085512", "unchanged": false, "dry_run": false, "files": 11, "bytes": 342383, "pruned": []}}
```

`unchanged: true` means the content was identical to the current version, so no new version was made. `pruned`
lists the old versions removed to stay within the limits.

## Rules

- Writes need a key in the header. The login cookie is never accepted for writing, and any write with an `Origin`
  header (that is, from a browser) is refused with `403 browser`.
- Rate limits: 30 publishes per key and hour, and an IP that sends 10 wrong keys is locked out for 15 minutes.
  nginx also limits each IP to 30 requests a minute (burst 20).
- Errors are JSON, `{"error": "<code>", "message": "…"}`; the codes are listed under
  [Publishing](/use/publishing/#when-it-fails).
