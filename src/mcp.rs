//! Claude-connectorn: en MCP-server (Streamable HTTP, tillståndslös, bara JSON-svar) och den OAuth som Claude
//! använder för att få en nyckel. Här finns det som inte rör nätet: verktygen, klient-id, PKCE och sidorna.
//! HTTP-delen finns i `bin/dashpost.rs`. Se docs/DESIGN.md.
//!
//! OAuth-flödet ger en vanlig dashpost-nyckel som åtkomsttoken: den syns och återkallas på API keys-sidan, och
//! samma regler (omfång, läge, utgång) gäller som för andra nycklar.

use crate::keys::{Key, Mode};
use crate::store::{self, Error, Kind, Publish, Store};
use hmac::{Hmac, Mac};
use rootcard::encoding::{base64url_decode, base64url_encode};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// Protokollversioner vi kan svara på (nyast först). Vi använder bara sådant som finns i alla.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub fn protocol_version(requested: Option<&str>) -> &'static str {
    PROTOCOL_VERSIONS.iter().find(|v| Some(**v) == requested).copied().unwrap_or(PROTOCOL_VERSIONS[0])
}

// ---------------------------------------------------------------- små hjälpfunktioner

type HmacSha256 = Hmac<Sha256>;

fn mac(key: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let mut m = HmacSha256::new_from_slice(key).expect("hmac accepts keys of any length");
    for p in parts {
        m.update(p);
        m.update(b"\0");
    }
    m.finalize().into_bytes().to_vec()
}

/// Nyckeln för klient-id och klienthemligheter, härledd ur inloggningens hemlighet.
pub fn oauth_key(session_secret: &[u8]) -> Vec<u8> {
    mac(session_secret, &[b"dashpost-oauth-v1"])
}

/// Procentkodning för en query-parameter (allt utom RFC 3986 unreserved).
pub fn pct(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

pub fn html_esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

/// Lägger till query-parametrar på en redirect-adress.
pub fn with_query(url: &str, params: &[(&str, &str)]) -> String {
    let mut u = url.to_string();
    for (i, (k, v)) in params.iter().enumerate() {
        u.push(if i == 0 && !url.contains('?') { '?' } else { '&' });
        u.push_str(k);
        u.push('=');
        u.push_str(&pct(v));
    }
    u
}

/// Värden i en redirect_uri som får registreras: https, eller http bara mot den egna datorn (Claude Code, Desktop).
pub fn valid_redirect(u: &str) -> bool {
    if u.len() > 500 || u.contains('#') || !u.bytes().all(|b| (0x21..0x7f).contains(&b)) {
        return false;
    }
    if let Some(rest) = u.strip_prefix("https://") {
        let host = rest.split(['/', '?']).next().unwrap_or("");
        return !host.is_empty() && !host.contains('@');
    }
    ["http://localhost", "http://127.0.0.1", "http://[::1]"].iter().any(|p| {
        u.strip_prefix(p).is_some_and(|r| r.is_empty() || r.starts_with(':') || r.starts_with('/') || r.starts_with('?'))
    })
}

/// Värden för visning: värden i redirect_uri (t.ex. `claude.ai`).
pub fn redirect_host(u: &str) -> &str {
    let rest = u.split_once("://").map(|(_, r)| r).unwrap_or(u);
    rest.split(['/', '?']).next().unwrap_or(rest)
}

/// Ett nyckelnamn (a-z, 0-9, -) av klientens namn, t.ex. `Claude` → `claude`.
pub fn key_name(client: &str) -> String {
    let mut s = String::new();
    for c in client.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            s.push(c);
        } else if !s.is_empty() && !s.ends_with('-') {
            s.push('-');
        }
    }
    let s: String = s.trim_end_matches('-').chars().take(40).collect();
    let s = s.trim_end_matches('-').to_string();
    if s.is_empty() { "mcp-client".into() } else { s }
}

// ---------------------------------------------------------------- klienter (dynamisk registrering, RFC 7591)

/// En registrerad klient. Inget sparas på servern: allt står i klient-id:t, som är signerat.
#[derive(Debug, Clone, PartialEq)]
pub struct Client {
    pub name: String,
    pub redirect_uris: Vec<String>,
    /// Klienten registrerades med en hemlighet (client_secret_post/basic).
    pub confidential: bool,
}

pub const CLIENT_PREFIX: &str = "dpc_";

/// Registrerar en klient ur en RFC 7591-begäran. Returnerar svaret (JSON) och klienten.
pub fn register(key: &[u8], req: &Value, now: i64) -> Result<(Value, Client), String> {
    let uris: Vec<String> = req
        .get("redirect_uris")
        .and_then(Value::as_array)
        .ok_or("redirect_uris is required")?
        .iter()
        .map(|v| v.as_str().map(str::to_string).ok_or("redirect_uris must be strings"))
        .collect::<Result<_, _>>()?;
    if uris.is_empty() || uris.len() > 5 {
        return Err("redirect_uris: 1–5 addresses".into());
    }
    if let Some(bad) = uris.iter().find(|u| !valid_redirect(u)) {
        return Err(format!("redirect_uri not allowed (https, or http to localhost): {bad}"));
    }
    let name: String = req.get("client_name").and_then(Value::as_str).unwrap_or("MCP client").chars()
        .filter(|c| !c.is_control()).take(60).collect();
    let name = if name.trim().is_empty() { "MCP client".to_string() } else { name.trim().to_string() };
    let method = req.get("token_endpoint_auth_method").and_then(Value::as_str).unwrap_or("none");
    let confidential = match method {
        "none" => false,
        "client_secret_post" | "client_secret_basic" => true,
        _ => return Err("token_endpoint_auth_method: none, client_secret_post or client_secret_basic".into()),
    };
    if let Some(gt) = req.get("grant_types").and_then(Value::as_array)
        && !gt.iter().any(|g| g == "authorization_code") {
            return Err("grant_types must include authorization_code".into());
        }
    let c = Client { name, redirect_uris: uris, confidential };
    let payload = json!({"n": c.name, "r": c.redirect_uris, "s": c.confidential, "t": now});
    let payload = base64url_encode(payload.to_string().as_bytes());
    let sig = base64url_encode(&mac(key, &[b"client", payload.as_bytes()])[..16]);
    let id = format!("{CLIENT_PREFIX}{payload}.{sig}");
    let mut resp = json!({
        "client_id": id,
        "client_id_issued_at": now,
        "client_name": c.name,
        "redirect_uris": c.redirect_uris,
        "grant_types": ["authorization_code"],
        "response_types": ["code"],
        "token_endpoint_auth_method": method,
    });
    if confidential {
        resp["client_secret"] = Value::from(client_secret(key, &id));
        resp["client_secret_expires_at"] = Value::from(0);
    }
    Ok((resp, c))
}

pub fn client_secret(key: &[u8], client_id: &str) -> String {
    base64url_encode(&mac(key, &[b"secret", client_id.as_bytes()]))
}

/// Klienten bakom ett klient-id, om signaturen stämmer.
pub fn parse_client(key: &[u8], id: &str) -> Option<Client> {
    let (payload, sig) = id.strip_prefix(CLIENT_PREFIX)?.split_once('.')?;
    let want = base64url_encode(&mac(key, &[b"client", payload.as_bytes()])[..16]);
    if !crate::keys::ct_eq(want.as_bytes(), sig.as_bytes()) {
        return None;
    }
    let v: Value = serde_json::from_slice(&base64url_decode(payload).ok()?).ok()?;
    Some(Client {
        name: v.get("n")?.as_str()?.to_string(),
        redirect_uris: v.get("r")?.as_array()?.iter().filter_map(|u| u.as_str().map(str::to_string)).collect(),
        confidential: v.get("s")?.as_bool()?,
    })
}

/// PKCE med S256: base64url(sha256(verifier)) == challenge.
pub fn pkce_ok(verifier: &str, challenge: &str) -> bool {
    let ok_len = (43..=128).contains(&verifier.len());
    let ok_chars = verifier.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b));
    ok_len && ok_chars && crate::keys::ct_eq(base64url_encode(&Sha256::digest(verifier.as_bytes())).as_bytes(), challenge.as_bytes())
}

pub fn valid_challenge(c: &str) -> bool {
    c.len() == 43 && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

// ---------------------------------------------------------------- metadata

pub fn as_metadata(origin: &str, base: &str) -> Value {
    json!({
        "issuer": origin,
        "authorization_endpoint": format!("{origin}{base}/oauth/authorize"),
        "token_endpoint": format!("{origin}{base}/oauth/token"),
        "registration_endpoint": format!("{origin}{base}/oauth/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none", "client_secret_post", "client_secret_basic"],
        "scopes_supported": ["dashpost"],
        "service_documentation": "https://dashpost.56k.guru/use/claude/",
    })
}

pub fn resource_metadata(origin: &str, base: &str) -> Value {
    json!({
        "resource": format!("{origin}{base}/mcp"),
        "authorization_servers": [origin],
        "scopes_supported": ["dashpost"],
        "bearer_methods_supported": ["header"],
        "resource_name": "dashpost",
        "resource_documentation": "https://dashpost.56k.guru/use/claude/",
    })
}

// ---------------------------------------------------------------- sidor

const PAGE_CSS: &str = "body{font:16px/1.5 system-ui,sans-serif;max-width:34rem;margin:3rem auto;padding:0 1rem;color:#1d2433}\
h1{font-size:1.4rem}fieldset{border:1px solid #ccd;border-radius:6px;margin:1rem 0}label{display:block;margin:.4rem 0}\
small{color:#667}input[type=text],select{font:inherit;padding:.2rem .4rem}.who{background:#f3f5f9;padding:.6rem .8rem;border-radius:6px}\
.err{color:#a40000}button{font:inherit;padding:.4rem 1rem;margin-right:.5rem}\
@media (prefers-color-scheme:dark){body{background:#161a22;color:#e3e7ef}.who{background:#222836}small{color:#9aa}}";

fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>{t}</title><style>{PAGE_CSS}</style></head><body>{body}</body></html>",
        t = html_esc(title)
    )
}

pub fn error_page(msg: &str) -> String {
    page("dashpost", &format!("<h1>Cannot connect</h1><p class=\"err\">{}</p>", html_esc(msg)))
}

/// Sidan där den inloggade godkänner klienten och väljer vad nyckeln får göra.
pub fn consent_page(client: &Client, redirect_uri: &str, account: &str, req: &str, site: &str, error: Option<&str>) -> String {
    let err = error.map(|e| format!("<p class=\"err\">{}</p>", html_esc(e))).unwrap_or_default();
    page(
        "Connect to dashpost",
        &format!(
            "<h1>Connect {name} to dashpost</h1>\
<p class=\"who\"><b>{name}</b> (returns to <b>{host}</b>) asks to publish dashboards on <b>{site}</b> as <b>{account}</b>.</p>{err}\
<form method=\"post\">\
<input type=\"hidden\" name=\"req\" value=\"{req}\">\
<fieldset><legend>What it may do</legend>\
<label><input type=\"radio\" name=\"mode\" value=\"full\" checked> Create and change dashboards <small>HTML, JavaScript and data</small></label>\
<label><input type=\"radio\" name=\"mode\" value=\"data\"> Only update data <small>for dashboards that exist; the page stays as it is</small></label>\
</fieldset>\
<label>Dashboards <input type=\"text\" name=\"scopes\" value=\"*\" required> <small><code>*</code> = all; or names like <code>sales, team-*</code></small></label>\
<label>Valid for <select name=\"days\"><option value=\"30\">30 days</option><option value=\"90\" selected>90 days</option><option value=\"365\">1 year</option></select></label>\
<p><small>This creates an API key for {name}. You can revoke it at any time on the API keys page.</small></p>\
<button type=\"submit\" name=\"decision\" value=\"allow\">Allow</button><button type=\"submit\" name=\"decision\" value=\"deny\">Cancel</button>\
</form>",
            name = html_esc(&client.name),
            host = html_esc(redirect_host(redirect_uri)),
            site = html_esc(site),
            account = html_esc(account),
            req = html_esc(req),
        ),
    )
}

// ---------------------------------------------------------------- verktyg

pub const INSTRUCTIONS: &str = "dashpost hosts versioned static dashboards (HTML, JS, CSS and data files) behind a login. \
Every publish is a new immutable version, so mistakes are fixed by publishing again or rolling back. \
Start with whoami to see what the key may do. To make a new dashboard call dashboard_template, edit the files, then \
publish_dashboard with dry_run first. To change one, get_dashboard, edit, publish_dashboard. Always give the user the \
dashboard's url from the result.";

pub const GUIDE: &str = r#"How to write a dashpost dashboard

A dashboard is a set of files: index.html, dashboard.json, and usually data/*.json. It is served at
<site>/dashboard/<name>/ behind a login, with a version picker added by the shared runtime.

dashboard.json: {"id": "<name>", "title": "…", "description": "…", "updated": "YYYY-MM-DD"}
  id must equal the dashboard name (a-z, 0-9, -). Optional: "source" (text), "tags" (at most 10), "x-…" fields.
  Unknown fields are rejected. Set "updated" to the date of the data.

The page:
- Load the shared theme and runtime, and declare data sources:
    <link rel="stylesheet" href="../_shared/theme.css">
    <script src="../_shared/dash.js"></script>
    <script type="application/json" id="dash-sources">{"sales": "data/sales.json"}</script>
  dash.data("sales") gives {status: "loading"|"ok"|"error", data}; dash.draw("x", (el) => …) draws every element with
  data-draw="x" whenever data arrives. Plain JavaScript that fetches data/… also works.
- Keep the navigation bar: <nav class="dash-bar"><a href="../">← Dashboards</a><a href="../_auth/logout">Log out</a></nav>
  and put the content in <main class="dash-main">.
- Show data safely: textContent, or dash.esc() inside innerHTML templates. Never put raw values from data in HTML.
- No external resources (CDN scripts, fonts, APIs, images): the page's Content Security Policy blocks them. Include a
  library as a file next to index.html, or draw with plain SVG/canvas (preferred: small and dependency free).
- Put the numbers in data/*.json and keep index.html generic, so a data-only key can update the numbers later.
- Allowed files: html htm css js mjs json svg png webp jpg jpeg gif ico avif csv tsv txt md woff2. No hidden files.
  All JSON must parse. At most 1000 files and 20 MB per file.
"#;

fn obj(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required, "additionalProperties": false})
}

pub fn tools() -> Value {
    let name = json!({"type": "string", "description": "Dashboard name: a-z, 0-9 and -, e.g. \"sales\"."});
    let ro = json!({"readOnlyHint": true, "openWorldHint": false});
    json!([
        {"name": "whoami", "title": "Who am I",
         "description": "What this connection may do: key name, mode (full = create and change dashboards, data = only update data files of existing dashboards), which dashboards (* = all), expiry, and the site address.",
         "inputSchema": obj(json!({}), &[]), "annotations": ro},
        {"name": "list_dashboards", "title": "List dashboards",
         "description": "Dashboards this connection covers, with title, date of the data, current version and address.",
         "inputSchema": obj(json!({}), &[]), "annotations": ro},
        {"name": "get_dashboard", "title": "Get a dashboard",
         "description": "The files of a dashboard version (default: the current one). Text files come with their content; binary or very large files are listed without it. Use this before changing an existing dashboard.",
         "inputSchema": obj(json!({"name": name, "version": {"type": "string", "description": "A version id (YYYY-MM-DD-HHMMSS) or \"current\" (default)."}}), &["name"]),
         "annotations": ro},
        {"name": "list_versions", "title": "List versions",
         "description": "All kept versions of a dashboard, newest first, with who published them and the note.",
         "inputSchema": obj(json!({"name": name}), &["name"]), "annotations": ro},
        {"name": "dashboard_template", "title": "Dashboard template and guide",
         "description": "How to write a dashpost dashboard (rules, shared runtime, security) and starter files for a new one. Call this before creating a dashboard.",
         "inputSchema": obj(json!({"name": name, "title": {"type": "string", "description": "Title for the new dashboard."}}), &["name"]),
         "annotations": ro},
        {"name": "publish_dashboard", "title": "Publish a dashboard",
         "description": "Publish files as a new version of a dashboard (creates it if it does not exist; needs mode full). Send index.html, dashboard.json and data files. With keep_other_files the files you send replace or add to the current version and everything else is kept; otherwise the files you send are the whole dashboard. A data-mode connection may only send data/*.{json,csv,tsv,txt} and dashboard.json (only its \"updated\" is used); the rest always comes from the current version. Identical content gives unchanged: true and no new version. Use dry_run to validate without publishing. Rules: no external resources (CSP), render data with textContent or dash.esc(), see dashboard_template.",
         "inputSchema": obj(json!({
             "name": name,
             "files": {"type": "array", "minItems": 1, "description": "The files, with paths relative to the dashboard (e.g. index.html, data/sales.json).",
                 "items": {"type": "object", "additionalProperties": false, "required": ["path", "content"], "properties": {
                     "path": {"type": "string"},
                     "content": {"type": "string", "description": "The file content (UTF-8 text, or base64 if encoding is base64)."},
                     "encoding": {"type": "string", "enum": ["utf-8", "base64"], "description": "Default utf-8. Use base64 for images and fonts."}}}},
             "note": {"type": "string", "description": "A short note for the version history, e.g. \"Week 51\" (at most 200 characters)."},
             "keep_other_files": {"type": "boolean", "description": "Keep files of the current version that are not sent. Default false (ignored for data mode, which always keeps them)."},
             "dry_run": {"type": "boolean", "description": "Only validate; publish nothing."}
         }), &["name", "files"]),
         "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}},
        {"name": "rollback_dashboard", "title": "Roll back a dashboard",
         "description": "Make an earlier (or later) kept version the current one. Nothing is deleted, so this can be undone the same way.",
         "inputSchema": obj(json!({"name": name, "version": {"type": "string", "description": "Version id from list_versions (YYYY-MM-DD-HHMMSS)."}}), &["name", "version"]),
         "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}},
    ])
}

/// Ett verktygsfel som visas för modellen (isError), inte ett protokollfel.
pub struct ToolError(pub String);

impl From<Error> for ToolError {
    fn from(e: Error) -> Self {
        ToolError(match e {
            Error::Io(_) => "server error, try again later".into(),
            other => other.to_string(),
        })
    }
}

fn arg_str<'a>(args: &'a Map<String, Value>, k: &str) -> Result<Option<&'a str>, ToolError> {
    match args.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(ToolError(format!("{k} must be a string"))),
    }
}

pub fn req_str<'a>(args: &'a Map<String, Value>, k: &str) -> Result<&'a str, ToolError> {
    arg_str(args, k)?.ok_or_else(|| ToolError(format!("{k} is required")))
}

pub fn arg_bool(args: &Map<String, Value>, k: &str) -> Result<bool, ToolError> {
    match args.get(k) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(ToolError(format!("{k} must be true or false"))),
    }
}

pub fn opt_str<'a>(args: &'a Map<String, Value>, k: &str) -> Result<Option<&'a str>, ToolError> {
    arg_str(args, k)
}

/// Namnet, om nyckeln täcker det.
pub fn scoped<'a>(key: &Key, name: &'a str) -> Result<&'a str, ToolError> {
    if !store::valid_name(name) {
        return Err(ToolError("the name may only contain a-z, 0-9 and - (at most 63 characters)".into()));
    }
    if !key.allows(name) {
        return Err(ToolError(format!("this connection does not cover the dashboard {name:?} (see whoami)")));
    }
    Ok(name)
}

pub fn whoami(key: &Key, site: &str) -> Value {
    json!({"name": key.name, "mode": key.mode, "scopes": key.scopes, "expires": crate::iso(key.expires),
           "site": format!("{site}/dashboard/"),
           "may": match key.mode {
               Mode::Full => "create dashboards and publish everything (HTML, JS, CSS, data)",
               Mode::Data => "only update data/*.{json,csv,tsv,txt} and the date of existing dashboards",
           }})
}

pub fn list_dashboards(st: &Store, key: &Key, site: &str) -> Result<Value, ToolError> {
    let mut out = Vec::new();
    for n in st.names()?.into_iter().filter(|n| key.allows(n)) {
        let m: Value = st.resolve(&n, "current").ok()
            .and_then(|d| std::fs::read(d.join("dashboard.json")).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(Value::Null);
        out.push(json!({"name": n, "title": m.get("title"), "updated": m.get("updated"),
                        "current_version": st.current(&n), "url": format!("{site}/dashboard/{n}/")}));
    }
    Ok(json!({"dashboards": out}))
}

const TEXT_EXT: &[&str] = &["html", "htm", "css", "js", "mjs", "json", "svg", "csv", "tsv", "txt", "md"];
/// Högst så mycket text per svar (tecken), och per fil.
const MAX_TEXT_TOTAL: usize = 600_000;
const MAX_TEXT_FILE: usize = 300_000;

pub fn get_dashboard(st: &Store, key: &Key, name: &str, version: &str, site: &str) -> Result<Value, ToolError> {
    let name = scoped(key, name)?;
    let dir = st.resolve(name, version)?;
    let id = dir.file_name().and_then(|f| f.to_str()).and_then(|f| f.split_once('@')).map(|(_, v)| v.to_string()).unwrap_or_default();
    let mut budget = MAX_TEXT_TOTAL;
    let mut files = Vec::new();
    for (rel, p) in store::walk_files(&dir)? {
        let data = std::fs::read(&p).map_err(|_| ToolError("server error, try again later".into()))?;
        let ext = rel.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        let mut f = json!({"path": rel, "bytes": data.len()});
        match String::from_utf8(data) {
            Ok(text) if TEXT_EXT.contains(&ext.as_str()) && text.len() <= MAX_TEXT_FILE && text.len() <= budget => {
                budget -= text.len();
                f["content"] = Value::from(text);
            }
            Ok(_) if TEXT_EXT.contains(&ext.as_str()) => {
                f["omitted"] = Value::from("too large for one answer; send it again only if you change it");
            }
            _ => f["omitted"] = Value::from("binary file"),
        }
        files.push(f);
    }
    Ok(json!({"name": name, "version": id, "url": format!("{site}/dashboard/{name}@{id}/"), "files": files}))
}

pub fn list_versions(st: &Store, key: &Key, name: &str) -> Result<Value, ToolError> {
    let name = scoped(key, name)?;
    let ix = st.index(name)?;
    if ix.versions.is_empty() {
        return Err(ToolError(format!("{name} does not exist")));
    }
    let v: Vec<Value> = ix.versions.iter().map(|v| json!({"id": v.id, "published": v.published, "updated": v.updated,
        "title": v.title, "by": v.by, "files": v.files, "bytes": v.bytes, "note": v.note, "pinned": v.pinned,
        "current": Some(&v.id) == ix.current.as_ref()})).collect();
    Ok(json!({"name": name, "current": ix.current, "versions": v}))
}

pub fn template(name: &str, title: Option<&str>, today: &str) -> Result<Value, ToolError> {
    if !store::valid_name(name) {
        return Err(ToolError("the name may only contain a-z, 0-9 and - (at most 63 characters)".into()));
    }
    let title = title.filter(|t| !t.trim().is_empty()).unwrap_or(name);
    let manifest = serde_json::to_string_pretty(&json!({"id": name, "title": title, "description": "", "updated": today}))
        .unwrap_or_default();
    let t = html_esc(title);
    let index = format!(r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{t}</title>
<link rel="stylesheet" href="../_shared/theme.css">
<script src="../_shared/dash.js"></script>
<script type="application/json" id="dash-sources">{{"data": "data/data.json"}}</script>
</head>
<body>
<nav class="dash-bar"><a href="../">← Dashboards</a><a href="../_auth/logout">Log out</a></nav>
<main class="dash-main">
  <h1>{t}</h1>
  <table><thead><tr><th>Label</th><th>Value</th></tr></thead><tbody data-draw="rows"></tbody></table>
</main>
<script>
dash.draw("rows", (el) => {{
  const d = dash.data("data");
  if (d.status !== "ok") {{ el.textContent = d.status === "error" ? "Could not load data." : "Loading…"; return; }}
  el.replaceChildren(...d.data.map((r) => {{
    const tr = document.createElement("tr");
    for (const v of [r.label, r.value]) {{ const td = document.createElement("td"); td.textContent = v; tr.append(td); }}
    return tr;
  }}));
}});
</script>
</body>
</html>
"#);
    let data = "[\n  {\"label\": \"a\", \"value\": 1},\n  {\"label\": \"b\", \"value\": 2}\n]\n";
    Ok(json!({"guide": GUIDE, "files": [
        {"path": "dashboard.json", "content": format!("{manifest}\n")},
        {"path": "index.html", "content": index},
        {"path": "data/data.json", "content": data},
    ]}))
}

/// Filerna ur publish_dashboard, avkodade.
pub fn decode_files(args: &Map<String, Value>) -> Result<Vec<(String, Vec<u8>)>, ToolError> {
    let arr = args.get("files").and_then(Value::as_array).ok_or_else(|| ToolError("files is required (an array)".into()))?;
    if arr.is_empty() {
        return Err(ToolError("files is empty".into()));
    }
    let mut out = Vec::with_capacity(arr.len());
    for f in arr {
        let path = f.get("path").and_then(Value::as_str).ok_or_else(|| ToolError("every file needs a path".into()))?;
        let content = f.get("content").and_then(Value::as_str).ok_or_else(|| ToolError(format!("{path}: content is missing")))?;
        let bytes = match f.get("encoding").and_then(Value::as_str).unwrap_or("utf-8") {
            "utf-8" | "utf8" | "text" => content.as_bytes().to_vec(),
            "base64" => {
                let url: String = content.chars().filter(|c| !c.is_whitespace() && *c != '=')
                    .map(|c| match c { '+' => '-', '/' => '_', c => c }).collect();
                base64url_decode(&url).map_err(|_| ToolError(format!("{path}: content is not valid base64")))?
            }
            e => return Err(ToolError(format!("{path}: unknown encoding {e:?} (utf-8 or base64)"))),
        };
        out.push((path.trim_start_matches("./").to_string(), bytes));
    }
    Ok(out)
}

/// Hur en publicering ska tolkas för nyckeln.
pub fn publish_kind(key: &Key, keep_other_files: bool) -> Kind {
    match (key.mode, keep_other_files) {
        (Mode::Data, _) => Kind::Data,
        (Mode::Full, true) => Kind::Overlay,
        (Mode::Full, false) => Kind::Full,
    }
}

pub fn publish_how(key: &Key, kind: Kind, dry_run: bool, note: Option<&str>) -> Result<Publish, ToolError> {
    if let Some(n) = note
        && !store::valid_note(n) {
            return Err(ToolError("note: at most 200 characters, without control characters".into()));
        }
    Ok(Publish { kind, dry_run, by: key.name.clone(), key: Some(key.id.clone()), note: note.map(str::to_string).filter(|n| !n.is_empty()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_roundtrip() {
        let k = oauth_key(b"0123456789abcdef0123456789abcdef");
        let req = json!({"client_name": "Claude", "redirect_uris": ["https://claude.ai/api/mcp/auth_callback"]});
        let (resp, c) = register(&k, &req, 1000).unwrap();
        let id = resp["client_id"].as_str().unwrap();
        assert!(resp.get("client_secret").is_none());
        assert_eq!(parse_client(&k, id), Some(c.clone()));
        assert!(!c.confidential);
        // Ändrat id eller annan nyckel godtas inte.
        let mut bad = id.to_string();
        bad.insert(8, 'x');
        assert_eq!(parse_client(&k, &bad), None);
        assert_eq!(parse_client(&oauth_key(b"another secret, 32 bytes long..."), id), None);
        // Med hemlighet.
        let (resp, c) = register(&k, &json!({"redirect_uris": ["http://localhost:3334/cb"], "token_endpoint_auth_method": "client_secret_post"}), 1).unwrap();
        assert!(c.confidential);
        assert_eq!(resp["client_secret"].as_str().unwrap(), client_secret(&k, resp["client_id"].as_str().unwrap()));
    }

    #[test]
    fn redirects() {
        assert!(valid_redirect("https://claude.ai/api/mcp/auth_callback"));
        assert!(valid_redirect("http://localhost:4567/callback"));
        assert!(valid_redirect("http://127.0.0.1/cb"));
        assert!(!valid_redirect("http://evil.example/cb"));
        assert!(!valid_redirect("http://localhost.evil.example/cb"));
        assert!(!valid_redirect("https:///x"));
        assert!(!valid_redirect("https://a.example/cb#frag"));
        assert!(!valid_redirect("javascript:alert(1)"));
        assert!(!valid_redirect("https://user@evil.example/"));
        let k = oauth_key(b"0123456789abcdef0123456789abcdef");
        assert!(register(&k, &json!({"redirect_uris": ["http://evil.example/"]}), 0).is_err());
        assert!(register(&k, &json!({"redirect_uris": []}), 0).is_err());
        assert_eq!(redirect_host("https://claude.ai/api/mcp/auth_callback"), "claude.ai");
    }

    #[test]
    fn pkce() {
        // RFC 7636, bilaga B.
        assert!(pkce_ok("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk", "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"));
        assert!(!pkce_ok("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXl", "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"));
        assert!(!pkce_ok("short", "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"));
        assert!(valid_challenge("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"));
    }

    #[test]
    fn helpers() {
        assert_eq!(key_name("Claude"), "claude");
        assert_eq!(key_name("Claude Code (my laptop)"), "claude-code-my-laptop");
        assert_eq!(key_name("!!!"), "mcp-client");
        assert!(crate::keys::valid_key_name(&key_name(&"x".repeat(100))));
        assert_eq!(with_query("https://a/cb", &[("code", "x y"), ("state", "s&t")]), "https://a/cb?code=x%20y&state=s%26t");
        assert_eq!(with_query("https://a/cb?k=1", &[("code", "c")]), "https://a/cb?k=1&code=c");
        assert_eq!(protocol_version(Some("2025-06-18")), "2025-06-18");
        assert_eq!(protocol_version(Some("1999-01-01")), PROTOCOL_VERSIONS[0]);
        assert!(html_esc("<a href=\"x\">").starts_with("&lt;a href=&quot;"));
    }

    #[test]
    fn files() {
        let args = json!({"files": [{"path": "./index.html", "content": "<p>"}, {"path": "a.png", "content": "iVBORw0KGgo=", "encoding": "base64"}]});
        let f = decode_files(args.as_object().unwrap()).ok().unwrap();
        assert_eq!(f[0], ("index.html".to_string(), b"<p>".to_vec()));
        assert_eq!(f[1].1, vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        let t = template("sales", Some("Sales <2026>"), "2026-12-12").ok().unwrap();
        assert!(t["files"][1]["content"].as_str().unwrap().contains("Sales &lt;2026&gt;"));
        assert!(template("../x", None, "2026-12-12").is_err());
    }
}
