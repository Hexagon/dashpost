---
title: Writing a dashboard
nav_title: Dashboards
parent: Using dashpost
nav_order: 2
---

A dashboard is a directory:

```text
sales/
├── index.html
├── dashboard.json
└── data/
    └── numbers.json
```

## dashboard.json

```json
{ "id": "sales", "title": "Sales", "description": "Monthly sales per region.", "updated": "2026-12-12" }
```

| Field | |
|---|---|
| `id` | the dashboard's name: `a-z`, `0-9` and `-`, at most 63 characters, not starting with `-` |
| `title` | 1–120 characters, shown on the start page |
| `description` | required, up to 500 characters (may be empty) |
| `updated` | `YYYY-MM-DD`, the date of the data |
| `source` | optional text, up to 300 characters |
| `tags` | optional list of at most 10 names (`a-z`, `0-9`, `-`) |
| `x-…` | optional fields of your own |

Unknown fields are rejected, so typos don't go unnoticed.

## Rules

- `index.html` and `dashboard.json` are required.
- Only regular files: no symlinks, hard links or hidden files. Path segments start with a letter or digit and
  contain only `A-Z a-z 0-9 . _ -`; at most 6 levels and 200 characters. Two names that differ only in case are
  rejected.
- Allowed file types: `html htm css js mjs json svg png webp jpg jpeg gif ico avif csv tsv txt md woff2`.
- Every `.json` file must parse.
- Pages run under a strict Content Security Policy: **no external scripts, styles, fonts or requests**. Put
  libraries such as d3 or Chart.js next to `index.html`.
- Limits (defaults): 20 MB per upload (compressed), 50 MB unpacked, 20 MB per file, 1000 files. The server
  owner can change them.

## The runtime: dash.js

Every dashboard can load the shared theme and runtime:

```html
<link rel="stylesheet" href="../_shared/theme.css">
<script src="../_shared/dash.js"></script>
<script type="application/json" id="dash-sources">{"numbers": "data/numbers.json"}</script>
```

```js
dash.draw("rows", (el) => {                 // draws every element with data-draw="rows"
  const d = dash.data("numbers");           // {status: "loading" | "ok" | "error", data}
  if (d.status !== "ok") return;
  el.replaceChildren(...d.data.map((r) => {
    const tr = document.createElement("tr");
    for (const v of [r.month, r.value]) { const td = document.createElement("td"); td.textContent = v; tr.append(td); }
    return tr;
  }));
});
```

Also: `dash.calc(id, {inputs, fn})` for derived data, `dash.params()` / `dash.setParams()` for URL parameters,
and `dash.version` for the version being shown. The runtime adds the version dropdown by itself.

## Show data safely

**Never put values from `data/` into HTML unescaped.** Use `textContent`, or `dash.esc()` inside `innerHTML`
templates:

```js
el.innerHTML = `<b>${dash.esc(row.name)}</b>`;
```

A data key may only change data. That guarantee only holds if the page treats data as text: unescaped data could
run code in the browsers of everyone who opens the dashboard.
