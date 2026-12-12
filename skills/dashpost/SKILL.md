---
name: dashpost
description: Publish, update, roll back or fetch dashboards on a dashpost server (versioned static dashboards behind login). Use whenever the user asks to publish, update or show something as a dashboard, or mentions dashpost.
---

# Publishing dashboards with dashpost

A dashpost server hosts static dashboards (HTML, JS, CSS and data files) at `<site>/dashboard/<name>/`, behind a
login. Every publish becomes an immutable version, so a mistake is fixed by publishing again or rolling back,
never by editing in place. The viewer's dashboard has a dropdown with all versions.

## 1. Get the client and check the key

`DASHPOST_URL` is the API address (like `https://example.com/dashboard/_api/v1`) and `DASHPOST_KEY` the key.
Never print, log, commit or send the key anywhere else.

If they are not set (for example in the Claude app, which has no environment variables), look for a file
`dashpost.env` in this skill's own directory (in the Claude app usually `/mnt/skills/user/dashpost/`). If it
exists, start every shell command that uses the API with `set -a; . <that path>; set +a;`, since each command
may run in a fresh shell. If neither exists, ask the user to set up a key as described on their dashpost
site's API keys page; do not ask them to paste the key into the chat.

```sh
curl -fsS -H @<(printf 'Authorization: Bearer %s\n' "$DASHPOST_KEY") \
  "$DASHPOST_URL/client/dashpost-push" -o /tmp/dashpost-push && chmod +x /tmp/dashpost-push
/tmp/dashpost-push --whoami   # name, scopes (which dashboards; * = all), mode (full|data), expiry
/tmp/dashpost-push --list     # dashboards that exist and the key covers
```

- mode `full`: you may create dashboards and publish everything (HTML, JS, CSS, data).
- mode `data`: you may only change `data/*.{json,csv,tsv,txt}` and the date; the page comes from the current
  version. The client sends only those files by itself.

## 2a. A new dashboard (full key)

```sh
/tmp/dashpost-push --init <name> /tmp/<name>   # index.html, dashboard.json and data/data.json to start from
```

Then write the dashboard: put the data in `data/*.json`, edit `index.html`, and set `title`, `description` and
`updated` (today, `YYYY-MM-DD`) in `dashboard.json`. Keep `id` equal to the name (`a-z`, `0-9`, `-`).

## 2b. Update an existing dashboard

```sh
/tmp/dashpost-push --get <name> current /tmp/<name>   # what is published now
# change /tmp/<name>/data/*.json (and index.html if the key is full); set "updated" to today
```

With a data key a directory with only `data/` is enough; the client adds today's date.

## 3. Validate and publish

```sh
/tmp/dashpost-push --check <name> /tmp/<name>                   # validates, publishes nothing
/tmp/dashpost-push --note "<short reason>" <name> /tmp/<name>    # publish
```

The answer has `url` (this version) and `current`; the dashboard is at the site's address plus `current`, e.g.
`https://example.com/dashboard/<name>/`. Give the user that link and the version.

Roll back: `/tmp/dashpost-push --versions <name>`, then `/tmp/dashpost-push --rollback <name> <version>`.

## Writing the page

- Load the shared theme and runtime, and declare data sources:
  ```html
  <link rel="stylesheet" href="../_shared/theme.css">
  <script src="../_shared/dash.js"></script>
  <script type="application/json" id="dash-sources">{"sales": "data/sales.json"}</script>
  ```
  `dash.data("sales")` gives `{status: "loading"|"ok"|"error", data}`; `dash.draw("x", (el) => …)` draws every
  element with `data-draw="x"` whenever data arrives. Plain JavaScript that fetches `data/…` also works.
- **Show data safely:** `textContent`, or `dash.esc()` inside `innerHTML` templates. Never raw values from data in
  HTML: the page allows inline scripts, so unescaped data could run code for every viewer.
- **No external resources** (CDN scripts, fonts, APIs): the page's CSP blocks them. Put libraries (e.g. a copy of
  d3 or Chart.js) next to `index.html`, or draw with plain SVG/canvas.
- Allowed files: `html htm css js mjs json svg png webp jpg jpeg gif ico avif csv tsv txt md woff2`; no hidden
  files or symlinks. All JSON must parse. Up to 20 MB per upload.
- `dashboard.json` fields: `id`, `title`, `description`, `updated`, optional `source`, `tags`, `x-…`; unknown
  fields are rejected.

## Errors

The server answers `{"error": "<code>", "message": "…"}`:

- `invalid`: fix what the message names and publish again.
- `out_of_scope`: the key does not cover that dashboard. `key_required`, `bad_key`: the key is missing, wrong,
  expired or revoked. Tell the user; don't retry.
- `rate_limited`, `busy`: wait a minute and retry once.
- `quota`: tell the user.
