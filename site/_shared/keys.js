// The API keys page: how to connect Claude (connector or key), and create, list and revoke your own keys.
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
  $("connector").hidden = false;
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
        $("mcp-url").textContent = `${API}/mcp`;
$("mcp-cli").textContent = `claude mcp add --transport http --scope user dashpost ${API}/mcp`;

load();
      });
      td.append(b);
    }
    list.append(tr);
  }
}

function showNew(k) {
  const host = location.origin;
  $("header").textContent = `Bearer ${k.key}`;
  $("env").textContent = `DASHPOST_URL=${API}\nDASHPOST_KEY=${k.key}`;
  $("host").textContent = location.host;
  $("skill").textContent =
    `mkdir -p ~/.claude/skills/dashpost && \\\n` +
    `  curl -fsS ${API}/client/dashpost-skill -o ~/.claude/skills/dashpost/SKILL.md`;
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
    $("mcp-url").textContent = `${API}/mcp`;
$("mcp-cli").textContent = `claude mcp add --transport http --scope user dashpost ${API}/mcp`;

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

$("mcp-url").textContent = `${API}/mcp`;
$("mcp-cli").textContent = `claude mcp add --transport http --scope user dashpost ${API}/mcp`;

load();
