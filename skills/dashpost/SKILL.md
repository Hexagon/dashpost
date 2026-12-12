---
name: dashpost
description: Publish or update a dashboard on a dashpost server (versioned static dashboards behind login). Use when asked to publish, update, roll back or fetch a dashboard and DASHPOST_URL plus a key (DASHPOST_KEY or DASHPOST_KEY_FILE) are available.
---

# Publishing dashboards with dashpost

A dashpost server hosts static dashboards at `/dashboard/<name>/`. Every publish becomes an immutable version
(`<name>@YYYY-MM-DD-HHMMSS`), so a mistake is fixed by rolling back, never by editing in place.

## Setup

You need `DASHPOST_URL` (for example `https://example.com/dashboard/_api/v1`) and a key in `DASHPOST_KEY` or in the
file named by `DASHPOST_KEY_FILE`. Never print, log or commit the key. Fetch the client with the key:

```sh
curl -fsS -H @<(printf 'Authorization: Bearer %s\n' "$DASHPOST_KEY") \
  "$DASHPOST_URL/client/dashpost-push" -o /tmp/dashpost-push && chmod +x /tmp/dashpost-push
/tmp/dashpost-push --whoami      # name, scopes (which dashboards), mode (data|full), expiry
```

## Key modes

- `data`: you may only change `data/*.{json,csv,tsv,txt}` and the `updated` date in `dashboard.json`. Layout, HTML
  and JS come from the current version. The client sends only those files automatically.
- `full`: you may publish the whole dashboard (HTML, JS, CSS, images).

## Workflow

1. Update an existing dashboard: fetch the current version, change the data, publish.
   ```sh
   /tmp/dashpost-push --get <name> current ./work
   # edit ./work/data/*.json, set "updated" in ./work/dashboard.json to today's date (YYYY-MM-DD)
   /tmp/dashpost-push --check <name> ./work                 # validate without publishing
   /tmp/dashpost-push --note "short reason" <name> ./work   # publish
   ```
2. New dashboard (needs a `full` key): `/tmp/dashpost-push --init <name> ./work`, edit, then publish as above.
3. Roll back: `/tmp/dashpost-push --versions <name>`, then `/tmp/dashpost-push --rollback <name> <version>`.

## Rules the server enforces

- `index.html` and `dashboard.json` (`id` = name, `title`, `description`, `updated`; optional `source`, `tags`,
  `x-…`; unknown fields are rejected). Names: `a-z`, `0-9`, `-`.
- Only regular files; no symlinks or hidden files. Extensions: `html htm css js mjs json svg png webp jpg jpeg gif
  ico avif csv tsv txt md woff2`. All JSON must parse.
- Pages run under a strict CSP: no external scripts, styles, fonts or fetches. Bundle libraries as local files.
- Shared runtime: `../_shared/theme.css` and `../_shared/dash.js` (`dash.source`, `dash.data`, `dash.draw`,
  `dash.esc`).
- When you write a dashboard (full key), never put data into HTML unescaped: use `textContent`, or `dash.esc()`
  inside `innerHTML` templates. The CSP allows inline scripts, so unescaped data would let anyone with a data key
  run code in viewers' browsers.
- Unchanged content gives `"unchanged": true` and no new version.

Errors come back as `{"error": "<code>", "message": "…"}`. `invalid` means fix the files, `out_of_scope` means the
key does not cover that dashboard, `rate_limited` or `busy` means wait and retry once. Report anything else to the
user instead of retrying.
