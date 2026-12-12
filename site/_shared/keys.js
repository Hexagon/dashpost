// The API keys page: create, list and revoke your own keys, and show how to connect Claude.
const API = new URL("../_api/v1", location.href).href.replace(/\/$/, "");
const $ = (id) => document.getElementById(id);

async function call(path, method = "GET", body) {
  const res = await fetch(API + path, {
    method,
    credentials: "same-origin",
    cache: "no-store",
    headers: body ? { "Content-Type": "application/json" } : {},
    body: body ? JSON.stringify(body) : undefined,
  });
  let data = null;
  try { data = await res.json(); } catch { /* empty */ }
  if (!res.ok) throw Object.assign(new Error(data?.message ?? `HTTP ${res.status}`), { code: data?.error, status: res.status });
  return data;
}

function cell(tr, text) {
  const td = document.createElement("td");
  td.textContent = text;
  tr.append(td);
  return td;
}

async function load() {
  let data;
  try {
    data = await call("/keys");
  } catch (e) {
    if (e.code === "disabled") { $("off").hidden = false; return; }
    if (e.status === 401) { location.href = "../_auth/login?next=" + location.pathname; return; }
    $("off").hidden = false;
    $("off").textContent = `Could not load your keys: ${e.message}`;
    return;
  }
  $("create").hidden = false;
  $("mine").hidden = data.keys.length === 0;
  $("who").textContent = `Keys created by ${data.account}.`;
  const list = $("list");
  list.replaceChildren();
  for (const k of data.keys) {
    const tr = document.createElement("tr");
    if (k.state !== "active") tr.className = "inactive";
    cell(tr, k.name);
    cell(tr, k.id);
    cell(tr, k.mode === "full" ? "everything" : "data only");
    cell(tr, k.scopes.join(", "));
    cell(tr, k.state === "active" ? k.expires.slice(0, 10) : k.state);
    const td = cell(tr, "");
    if (k.state === "active") {
      const b = document.createElement("button");
      b.textContent = "Revoke";
      b.addEventListener("click", async () => {
        if (!confirm(`Revoke the key "${k.name}" (${k.id})? Anything using it stops working at once.`)) return;
        try { await call(`/keys/${k.id}/revoke`, "POST", {}); } catch (e) { alert(e.message); }
        load();
      });
      td.append(b);
    }
    list.append(tr);
  }
}

// A zip with stored (uncompressed) entries: enough for a skill upload, no library needed.
const CRC = Array.from({ length: 256 }, (_, n) => {
  for (let i = 0; i < 8; i++) n = n & 1 ? 0xedb88320 ^ (n >>> 1) : n >>> 1;
  return n >>> 0;
});
function crc32(b) {
  let c = 0xffffffff;
  for (const x of b) c = CRC[(c ^ x) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function zip(files) {
  const enc = new TextEncoder();
  const parts = [], central = [];
  let off = 0;
  for (const [name, text] of files) {
    const n = enc.encode(name), d = enc.encode(text), crc = crc32(d);
    const head = (sig, extra) => {
      const h = new DataView(new ArrayBuffer(extra ? 46 : 30));
      let i = 0;
      const u32 = (v) => { h.setUint32(i, v, true); i += 4; };
      const u16 = (v) => { h.setUint16(i, v, true); i += 2; };
      u32(sig);
      if (extra) u16(20);
      u16(20); u16(0x0800); u16(0); u16(0); u16(0x21); u32(crc); u32(d.length); u32(d.length); u16(n.length); u16(0);
      if (extra) { u16(0); u16(0); u16(0); u32(0); u32(off); }
      return new Uint8Array(h.buffer);
    };
    const local = head(0x04034b50, false);
    parts.push(local, n, d);
    central.push(head(0x02014b50, true), n);
    off += local.length + n.length + d.length;
  }
  const size = central.reduce((a, b) => a + b.length, 0);
  const end = new DataView(new ArrayBuffer(22));
  end.setUint32(0, 0x06054b50, true);
  end.setUint16(8, files.length, true); end.setUint16(10, files.length, true);
  end.setUint32(12, size, true); end.setUint32(16, off, true);
  return new Blob([...parts, ...central, end.buffer], { type: "application/zip" });
}

function showNew(k) {
  const host = location.origin;
  const install = `mkdir -p ~/.claude/skills/dashpost && curl -fsS \\\n` +
    `  "${API}/client/dashpost-skill" -o ~/.claude/skills/dashpost/SKILL.md`;
  $("env").textContent = `DASHPOST_URL=${API}\nDASHPOST_KEY=${k.key}`;
  $("skill").textContent = install;
  $("skill-local").textContent = install;
  $("host1").textContent = location.host;
  $("host2").textContent = location.host;
  $("zip").onclick = async () => {
    try {
      const res = await fetch(`${API}/client/dashpost-skill`, { cache: "no-store" });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const blob = zip([
        ["dashpost/SKILL.md", await res.text()],
        ["dashpost/dashpost.env", `DASHPOST_URL=${API}\nDASHPOST_KEY=${k.key}\n`],
      ]);
      const a = Object.assign(document.createElement("a"), { href: URL.createObjectURL(blob), download: "dashpost-skill.zip" });
      a.click();
      setTimeout(() => URL.revokeObjectURL(a.href), 10000);
    } catch (e) {
      alert(`Could not build the zip: ${e.message}`);
    }
  };
  $("ask").textContent = k.mode === "full"
    ? `Use the dashpost skill to publish a dashboard called "sales" on ${host} that shows <what you want>.`
    : `Use the dashpost skill to update the data of the "sales" dashboard on ${host} with <the new numbers>.`;
  $("new").hidden = false;
  $("new").scrollIntoView({ behavior: "smooth" });
}

$("form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const status = $("status");
  status.className = "";
  status.textContent = "Creating…";
  try {
    const k = await call("/keys", "POST", {
      name: $("name").value.trim(),
      mode: document.querySelector('input[name="mode"]:checked').value,
      scopes: $("scopes").value.split(",").map((s) => s.trim()).filter(Boolean),
      days: Number($("days").value),
    });
    status.textContent = "";
    showNew(k);
    load();
  } catch (err) {
    status.className = "error";
    status.textContent = err.message;
  }
});

document.addEventListener("click", async (e) => {
  const id = e.target?.dataset?.copy;
  if (!id) return;
  try {
    await navigator.clipboard.writeText($(id).textContent);
    e.target.textContent = "Copied";
    setTimeout(() => (e.target.textContent = "Copy"), 1500);
  } catch { /* select manually */ }
});

load();
