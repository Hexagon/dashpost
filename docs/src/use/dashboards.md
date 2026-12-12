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
| `id` | the dashboard's name: `a-z`, `0-9` and `-` |
| `title` | 1–120 characters, shown on the start page |
| `description` | up to 500 characters (may be empty) |
| `updated` | `YYYY-MM-DD`, the date of the data |
| `source`, `tags`, `x-…` | optional |

Unknown fields are rejected, so typos don't go unnoticed.

## Rules

- Only regular files: no symlinks, no hidden files.
- Allowed file types: `html htm css js mjs json svg png webp jpg jpeg gif ico avif csv tsv txt md woff2`.
- Every `.json` file must parse.
- Pages run under a strict Content Security Policy: **no external scripts, styles, fonts or requests**. Put
  libraries such as d3 or Chart.js next to `index.html`.
- Limits (defaults): 20 MB per upload, 50 MB unpacked, 1000 files.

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
