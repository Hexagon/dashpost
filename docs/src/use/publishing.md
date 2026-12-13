---
title: Publishing
parent: Using dashpost
nav_order: 1
---

Get the key first: log in, then **API keys** ([how](/use/)). Set it for the commands below:

```sh
export DASHPOST_URL=https://your.site/dashboard/_api/v1
export DASHPOST_KEY=dpk_…
```

## Get the client

`dashpost-push` is a single bash script that needs only `bash`, `curl` and `tar`. The server hands out the version
that matches it, without a key (the script holds nothing secret):

```sh
curl -fsS "$DASHPOST_URL/client/dashpost-push" -o dashpost-push && chmod +x dashpost-push
./dashpost-push --whoami
```

`--whoami` shows the key's name, which dashboards it covers (`scopes`), its mode and when it expires. The key is
sent in a header through a file descriptor, so it never shows up in `ps` or in shell history.

## Your keys: data or full

| Mode | May change | Use it for |
|---|---|---|
| `data` (the usual) | `data/*.json`, `.csv`, `.tsv`, `.txt` and the `updated` date | regular updates, agents, cron jobs |
| `full` | everything: HTML, JavaScript, CSS, images | creating a dashboard or changing its layout |

With a data key you can still point the client at the whole dashboard directory: it asks the server for the key's
mode and only sends `dashboard.json` and `data/`. The layout always comes from the current version, and of
`dashboard.json` only `updated` is used. A data key cannot create a dashboard: the first version needs a full key.

## A new dashboard (full key)

```sh
./dashpost-push --init sales ./sales     # template with sample data, works offline
# edit ./sales/index.html and ./sales/data/data.json
./dashpost-push --check sales ./sales    # the server validates, nothing is published
./dashpost-push --note "First version" sales ./sales
```

The answer contains the URL of the new version, and `https://example.com/dashboard/sales/` shows it right away.

## Updating data (data key)

```sh
mkdir -p upd/data && cp sales.json upd/data/sales.json
./dashpost-push --note "Week 51" sales ./upd      # a dashboard.json with today's date is added
```

Or start from what is published (`--get sales current ./sales`), change `data/`, and publish the directory.
`--get` writes into a new or empty directory.

Publishing identical content does not create a new version (`"unchanged": true`).

## All commands

```text
dashpost-push --init <name> <dir>                    new dashboard from the template
dashpost-push [--note TEXT] [--overlay] <name> <dir> publish a new version
dashpost-push --check <name> <dir>                   validate on the server only
dashpost-push --get <name> [<version>|current] <dir> download a version
dashpost-push --versions <name>                      list versions (JSON)
dashpost-push --rollback <name> <version>            make an older version current
dashpost-push --list                                 dashboards the key covers
dashpost-push --whoami                               about the key
```

`--overlay` (full key) lays the files on top of the current version instead of replacing it; nothing is removed.
With a data key every upload works that way, with or without `--overlay`.
`--url <address>` overrides `DASHPOST_URL`. The key can also be in a file named by `DASHPOST_KEY_FILE` (default
`~/.config/dashpost/push.key`). The client refuses `http://` except to `127.0.0.1` and `localhost`. On an HTTP error it prints the server's JSON
answer to stderr. Exit codes:
0 ok, 1 error (validation, key, network), 2 wrong usage.

## When it fails

Errors come back as JSON, `{"error": "<code>", "message": "…"}`:

| Code | HTTP | Meaning |
|---|---|---|
| `invalid` | 400 | something in the files breaks a rule; the message says which file |
| `key_required`, `bad_key` | 401 | no key, or a wrong, expired or revoked key |
| `out_of_scope` | 403 | the key does not cover that dashboard |
| `browser` | 403 | a write came from a browser (it had an `Origin` header); writes only work from scripts |
| `not_found` | 404 | no such dashboard or version (a data key cannot create a dashboard) |
| – | 413 | the upload is larger than 20 MB (the answer comes from nginx or the server, not as JSON) |
| `rate_limited` | 429 | too many publishes (30 per key and hour) or too many wrong keys from your IP (10 locks it for 15 minutes) |
| `busy` | 503 | the server is handling other uploads; try again in a minute |
| `quota` | 507 | the dashboard or the server is full; ask the server owner |
| `internal` | 500 | a server error; the details are only in the server's log |

The full list of endpoints is in the [API reference](/use/api/).
