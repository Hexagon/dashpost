// dash.js – minimal runtime för dashboards på /dashboard/<namn>/.
// API (samma delmängd som Claude-dashboards använder, så de kan flyttas hit med små ändringar):
//   dash.source(id, url)            registrera JSON-källa (relativ url, t.ex. "data/bolag.json")
//   dash.calc(id, {inputs, fn})     härledd källa från andra källor
//   dash.data(id) -> {status: "loading"|"ok"|"error", data}
//   dash.draw(name, fn | {mount, update})   ritar alla element med data-draw="name"
//   dash.params() / dash.setParams(obj)     URL-parametrar (?region=...), ritar om
//   dash.version -> {name, id, current, old} när versionslistan är läst (annars null)
//   dash.esc(text) -> text säker att lägga i HTML. Data från data/ ska ALLTID visas med textContent eller esc:
//                     en datanyckel får bara ändra data, och CSP:n tillåter inline-skript.
// Versionsväljare: läser ../_versions/<namn>.json och lägger en <select> i .dash-bar (eller i ett element med
// data-dash-versions). Äldre versioner visas på /dashboard/<namn>@<version>/ med en banderoll. Stäng av med
// <meta name="dash-versions" content="off">.
// Källor kan också deklareras i HTML: <script type="application/json" id="dash-sources">{"bolag":"data/bolag.json"}</script>
(() => {
  const state = {}; // id -> {status, data}
  const calcs = {}; // id -> {inputs, fn}
  const draws = {}; // name -> {mount, update, mounted:Set}
  let scheduled = false;

  const recompute = () => {
    for (const [id, c] of Object.entries(calcs)) {
      const ins = c.inputs.map((i) => state[i] || { status: "loading" });
      if (ins.some((s) => s.status === "error")) state[id] = { status: "error", data: null };
      else if (ins.some((s) => s.status !== "ok")) state[id] = { status: "loading", data: null };
      else {
        try { state[id] = { status: "ok", data: c.fn(...ins.map((s) => s.data)) }; }
        catch (e) { console.error("dash.calc", id, e); state[id] = { status: "error", data: null }; }
      }
    }
  };

  const render = () => {
    scheduled = false;
    recompute();
    for (const [name, d] of Object.entries(draws)) {
      for (const el of document.querySelectorAll(`[data-draw="${CSS.escape(name)}"]`)) {
        try {
          if (d.mount && !d.mounted.has(el)) { d.mount(el); d.mounted.add(el); }
          d.update(el);
        } catch (e) { console.error("dash.draw", name, e); }
      }
    }
  };
  const schedule = () => { if (!scheduled) { scheduled = true; queueMicrotask(render); } };

  const dash = {
    esc(s) {
      return String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
    },
    source(id, url) {
      state[id] = { status: "loading", data: null };
      fetch(url, { credentials: "same-origin", cache: "no-cache" })
        .then((r) => { if (!r.ok) throw new Error(r.status + " " + url); return r.json(); })
        .then((data) => { state[id] = { status: "ok", data }; schedule(); })
        .catch((e) => { console.error("dash.source", id, e); state[id] = { status: "error", data: null }; schedule(); });
    },
    calc(id, def) { calcs[id] = { inputs: def.inputs || [], fn: def.fn }; schedule(); },
    data(id) { return state[id] || { status: "loading", data: null }; },
    draw(name, def) {
      draws[name] = typeof def === "function"
        ? { update: def, mounted: new Set() }
        : { mount: def.mount, update: def.update, mounted: new Set() };
      schedule();
    },
    params() { return Object.fromEntries(new URLSearchParams(location.search)); },
    setParams(obj) {
      const p = new URLSearchParams(location.search);
      for (const [k, v] of Object.entries(obj)) (v === null || v === undefined || v === "") ? p.delete(k) : p.set(k, v);
      const q = p.toString();
      history.replaceState(null, "", location.pathname + (q ? "?" + q : "") + location.hash);
      schedule();
    },
  };
  dash.version = null;
  window.dash = dash;

  const VERSION_RE = /^(.*\/dashboard)\/([a-z0-9][a-z0-9-]*)(?:@(\d{4}-\d{2}-\d{2}-\d{6}))?\//;
  const versions = () => {
    const m = location.pathname.match(VERSION_RE);
    if (!m || document.querySelector('meta[name="dash-versions"][content="off"]')) return;
    const [, base, name, shown] = m;
    fetch(`${base}/_versions/${name}.json`, { credentials: "same-origin", cache: "no-cache" })
      .then((r) => (r.ok ? r.json() : null))
      .then((ix) => {
        if (!ix || !Array.isArray(ix.versions) || !ix.versions.length) return;
        const id = shown || ix.current;
        const old = !!shown && shown !== ix.current;
        dash.version = { name, id, current: ix.current, old };
        const when = (v) => {
          const d = new Date(v.published);
          return isNaN(d) ? v.id : d.toLocaleString(undefined, { dateStyle: "short", timeStyle: "short" });
        };
        const sel = document.createElement("select");
        sel.className = "dash-select dash-versions";
        sel.setAttribute("aria-label", "Version");
        for (const v of ix.versions) {
          const label = `${when(v)}${v.id === ix.current ? " (current)" : ""}${v.note ? " – " + v.note : ""}`;
          const o = new Option(label, v.id);
          o.title = `Data ${v.updated || "?"}, publicerad av ${v.by || "?"}`;
          sel.append(o);
        }
        if (![...sel.options].some((o) => o.value === id)) sel.append(new Option(`${id} (gallrad)`, id));
        sel.value = id;
        sel.addEventListener("change", () => {
          const v = sel.value;
          location.href = `${base}/${name}${v === ix.current ? "" : "@" + v}/${location.search}${location.hash}`;
        });
        const slot = document.querySelector("[data-dash-versions]");
        const bar = document.querySelector(".dash-bar");
        if (slot) slot.append(sel);
        else if (bar) bar.insertBefore(sel, bar.lastElementChild);
        else { sel.classList.add("dash-versions-float"); document.body.append(sel); }
        if (old) {
          const b = document.createElement("div");
          b.className = "dash-old";
          const v = ix.versions.find((x) => x.id === id);
          b.append(`You are looking at an older version (${v ? when(v) : id}). `);
          const a = document.createElement("a");
          a.href = `${base}/${name}/${location.search}`;
          a.textContent = "Show the current one";
          b.append(a);
          (bar ? bar.after(b) : document.body.prepend(b));
        }
        schedule();
      })
      .catch(() => {});
  };

  const init = () => {
    const decl = document.getElementById("dash-sources");
    if (decl) for (const [id, url] of Object.entries(JSON.parse(decl.textContent))) dash.source(id, url);
    schedule();
    versions();
  };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init); else init();
  window.addEventListener("popstate", schedule);
})();
