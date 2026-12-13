//! dashpost: versionslagret och publicerings-API:t (se ../../docs/DESIGN.md).
//!
//! `dashpost serve` är tjänsten (bara loopback, nginx framför). Övriga underkommandon körs lokalt av ägaren till lagret:
//! publicering från en katalog (bin/dashpost-publish), migrering, rollback, `setup` och nyckelhantering.

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Form;
use axum::{Json, Router};
use dashpost::keys::{self, AuthError, Key, Mode};
use dashpost::store::{self, Error, Kind, Limits, Publish, Store};
use dashpost::{core, iso, mcp, now};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

const BASE: &str = "/dashboard/_api/v1";
const CLIENT: &str = include_str!("../../bin/dashpost-push");
/// Misslyckade nyckelförsök per IP inom fönstret innan 429.
const MAX_FAILS: usize = 10;
const FAIL_WINDOW: i64 = 15 * 60;
/// Publiceringar per nyckel och timme.
const MAX_PUBLISH_PER_HOUR: usize = 30;

fn env(name: &str, default: &str) -> String {
    std::env::var(name).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string())
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
}

fn mb(name: &str, default: u64) -> u64 {
    env(name, &default.to_string()).parse::<u64>().unwrap_or(default) * 1024 * 1024
}

struct Config {
    root: PathBuf,
    keys: PathBuf,
    audit: PathBuf,
    allow_file: PathBuf,
    secret_file: PathBuf,
    /// Sajtens origin(s), för nyckelsidan (skrivning med webbsession kräver att Origin stämmer).
    origins: Vec<String>,
    /// Inloggade får skapa egna nycklar på webben.
    self_service: bool,
    /// Egna klientskript som delas ut på `/client/<namn>` (t.ex. omslag med sajtens adress), eller inga.
    clients: Option<PathBuf>,
    lim: Limits,
}

fn config() -> Config {
    let d = Limits::default();
    let conf = home().join(".config");
    Config {
        root: PathBuf::from(env("DASHPOST_ROOT", "/var/www/dashpost/dashboard")),
        keys: PathBuf::from(env("DASHPOST_KEYS", &conf.join("dashpost/keys").to_string_lossy())),
        audit: PathBuf::from(env("DASHPOST_AUDIT", &home().join(".local/state/dashpost/audit.log").to_string_lossy())),
        allow_file: PathBuf::from(env("DASHPOST_AUTH_ALLOW_FILE", &conf.join("dashpost-auth/allow").to_string_lossy())),
        secret_file: PathBuf::from(env("DASHPOST_AUTH_SECRET_FILE", &conf.join("dashpost-auth/secret").to_string_lossy())),
        clients: Some(env("DASHPOST_CLIENTS_DIR", "")).filter(|d| !d.is_empty()).map(PathBuf::from),
        origins: env("DASHPOST_ORIGINS", &env("DASHPOST_AUTH_ORIGINS", ""))
            .split(',')
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        self_service: env("DASHPOST_SELF_SERVICE", "1") != "0",
        lim: Limits {
            keep: env("DASHPOST_KEEP", &d.keep.to_string()).parse().unwrap_or(d.keep),
            max_upload: mb("DASHPOST_MAX_UPLOAD_MB", 20),
            max_unpacked: mb("DASHPOST_MAX_UNPACKED_MB", 50),
            max_dashboard_bytes: mb("DASHPOST_MAX_DASHBOARD_MB", 200),
            max_total_bytes: mb("DASHPOST_MAX_TOTAL_MB", 1024),
            min_free_bytes: mb("DASHPOST_MIN_FREE_MB", 2048),
            ..d
        },
    }
}

/// Granskningslogg: en JSON-rad per händelse (600). Nycklar skrivs aldrig hit, bara deras id och namn.
fn audit(path: &Path, mut v: Value) {
    use std::os::unix::fs::OpenOptionsExt;
    v["ts"] = Value::from(iso(now()));
    eprintln!("dashpost: {v}");
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    match std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path) {
        Ok(mut f) => {
            let _ = writeln!(f, "{v}");
        }
        Err(e) => eprintln!("dashpost: granskningsloggen {}: {e}", path.display()),
    }
}

// ---------------------------------------------------------------- HTTP

struct App {
    cfg: Config,
    store: Store,
    session_secret: Option<Vec<u8>>,
    limiter: Mutex<HashMap<String, Vec<i64>>>,
    heavy: Arc<Semaphore>,
    /// Skrivningar till nyckelfilen från tjänsten görs en i taget.
    keys_lock: Mutex<()>,
    /// Nyckel för OAuth-klient-id (härledd ur inloggningens hemlighet); None = connectorn kan inte loggas in med OAuth.
    oauth: Option<Vec<u8>>,
    /// Påbörjade godkännanden (id → begäran) och utfärdade koder (kod → beslut). Bara i minnet, korta tider.
    pending: Mutex<HashMap<String, AuthReq>>,
    codes: Mutex<HashMap<String, Grant>>,
}

/// En giltig auktoriseringsbegäran som väntar på inloggning och godkännande.
#[derive(Clone)]
struct AuthReq {
    client_id: String,
    client: mcp::Client,
    redirect_uri: String,
    challenge: String,
    state: Option<String>,
    expires: i64,
}

/// Ett godkännande som väntar på att koden byts mot en nyckel.
struct Grant {
    req: AuthReq,
    account: String,
    mode: Mode,
    scopes: Vec<String>,
    days: i64,
    expires: i64,
}

enum Who {
    Key(Key),
    /// Inloggad i webbläsaren (dash_session); bara läsning.
    Session,
}

impl Who {
    fn may_read(&self, name: &str) -> bool {
        match self {
            Who::Key(k) => k.allows(name),
            Who::Session => true,
        }
    }
}

fn err(status: StatusCode, code: &str, msg: &str) -> Response {
    let mut r = (status, Json(json!({ "error": code, "message": msg }))).into_response();
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn store_err(e: &Error) -> Response {
    match e {
        Error::Invalid(m) => err(StatusCode::BAD_REQUEST, "invalid", m),
        Error::NotFound(m) => err(StatusCode::NOT_FOUND, "not_found", m),
        Error::Quota(m) => err(StatusCode::INSUFFICIENT_STORAGE, "quota", m),
        Error::Io(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "server error (see the log)"),
    }
}

/// Klientens IP enligt nginx (tjänsten lyssnar bara på loopback, så bara nginx eller lokala processer når den).
fn ip(h: &HeaderMap) -> String {
    h.get("x-real-ip").and_then(|v| v.to_str().ok()).unwrap_or("local").chars().take(45).collect()
}

impl App {
    /// Räknar en händelse i ett glidande fönster; false om gränsen redan är nådd.
    fn rate(&self, bucket: String, max: usize, window: i64, record: bool) -> bool {
        let t = now();
        let mut m = self.limiter.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() > 10_000 {
            m.retain(|_, v| v.last().is_some_and(|x| *x > t - 3600));
        }
        let v = m.entry(bucket).or_default();
        v.retain(|x| *x > t - window);
        if v.len() >= max {
            return false;
        }
        if record {
            v.push(t);
        }
        true
    }

    fn session_ok(&self, h: &HeaderMap) -> bool {
        self.session_account(h).is_some()
    }

    /// Kontot bakom en giltig webbsession som finns i allowlistan.
    fn session_account(&self, h: &HeaderMap) -> Option<String> {
        let secret = self.session_secret.as_ref()?;
        let token = h.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).find_map(|v| {
            v.split(';').find_map(|kv| {
                let (k, val) = kv.trim().split_once('=')?;
                (k == core::COOKIE).then(|| val.to_string())
            })
        });
        let account = token.and_then(|t| core::check_token(secret, &t, now()))?;
        std::fs::read_to_string(&self.cfg.allow_file)
            .is_ok_and(|t| core::parse_allowlist(&t).contains(&account))
            .then_some(account)
    }

    /// För nyckelsidan: inloggad, och vid skrivning en begäran från sajten själv (Origin) med JSON. En annan sajt
    /// kan inte skicka JSON med rätt Origin, så kakan räcker inte för CSRF.
    fn web_user(&self, h: &HeaderMap, write: bool) -> Result<String, Response> {
        if !self.cfg.self_service || self.cfg.origins.is_empty() {
            return Err(err(StatusCode::NOT_FOUND, "disabled", "creating keys on the web is turned off on this server"));
        }
        if write {
            let origin = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()).unwrap_or("");
            let json = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|c| c.starts_with("application/json"));
            if !json || !self.cfg.origins.iter().any(|o| o == origin) {
                return Err(err(StatusCode::FORBIDDEN, "bad_origin", "request must come from this site"));
            }
        }
        self.session_account(h).ok_or_else(|| err(StatusCode::UNAUTHORIZED, "login_required", "log in first"))
    }

    /// Nyckel i `Authorization: Bearer …`, eller (bara för läsning) en giltig dash-session.
    fn auth(&self, h: &HeaderMap, write: bool, action: &str) -> Result<Who, Response> {
        let ip = ip(h);
        if write && h.contains_key(header::ORIGIN) {
            // Webbläsare skickar alltid Origin på POST; API:t är bara till för skript (skydd mot CSRF).
            return Err(err(StatusCode::FORBIDDEN, "browser", "writing only works with a key, from a script"));
        }
        let Some(authz) = h.get(header::AUTHORIZATION) else {
            if !write && self.session_ok(h) {
                return Ok(Who::Session);
            }
            return Err(err(StatusCode::UNAUTHORIZED, "key_required", "key missing (Authorization: Bearer …)"));
        };
        if !self.rate(format!("fail:{ip}"), MAX_FAILS, FAIL_WINDOW, false) {
            return Err(err(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "too many wrong keys, wait a while"));
        }
        let token = authz.to_str().ok().and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("").trim();
        let keys = match keys::load(&self.cfg.keys) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("dashpost: {e}");
                return Err(err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "server error"));
            }
        };
        match keys::verify(&keys, token, now()) {
            Ok(k) => Ok(Who::Key(k.clone())),
            Err(e) => {
                self.rate(format!("fail:{ip}"), MAX_FAILS, FAIL_WINDOW, true);
                // Bara id-delen loggas (den är inte hemlig), aldrig hemligheten.
                let id = keys::parse_token(token).map(|(id, _)| id.to_string());
                audit(&self.cfg.audit, json!({"ip": ip, "action": action, "status": 401, "key": id, "error": format!("{e:?}")}));
                let msg = match e {
                    AuthError::Expired => "the key has expired",
                    AuthError::Revoked => "the key has been revoked",
                    AuthError::Invalid => "invalid key",
                };
                Err(err(StatusCode::UNAUTHORIZED, "bad_key", msg))
            }
        }
    }
}

type St = State<Arc<App>>;

async fn health() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn whoami(State(app): St, h: HeaderMap) -> Response {
    match app.auth(&h, false, "whoami") {
        Ok(Who::Key(k)) => Json(json!({
            "id": k.id, "name": k.name, "scopes": k.scopes, "mode": k.mode, "expires": iso(k.expires),
        }))
        .into_response(),
        Ok(Who::Session) => Json(json!({ "session": true })).into_response(),
        Err(r) => r,
    }
}

/// Största egna klientskript som delas ut.
const MAX_CLIENT_BYTES: u64 = 1024 * 1024;

/// Andra namn läses från DASHPOST_CLIENTS_DIR: bara vanliga filer (inga symlänkar) med ett giltigt namn, högst 1 MB.
/// `dashpost-push` och `dashpost-skill` är inbyggda och offentliga (de innehåller inget hemligt, och en
/// installationsskript i en molnmiljö har ingen nyckel). Andra namn kräver nyckel eller inloggning.
async fn client(State(app): St, UrlPath(name): UrlPath<String>, h: HeaderMap) -> Response {
    let sh = |body: Vec<u8>| ([(header::CONTENT_TYPE, "text/x-shellscript; charset=utf-8")], body).into_response();
    if name == "dashpost-push" {
        return sh(CLIENT.as_bytes().to_vec());
    }
    if name == "dashpost-skill" {
        let skill = dashpost::assets::get("skills/dashpost/SKILL.md").unwrap_or_default();
        return ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], skill.to_vec()).into_response();
    }
    if let Err(r) = app.auth(&h, false, "client") {
        return r;
    }
    let missing = || err(StatusCode::NOT_FOUND, "not_found", "no such client");
    let Some(dir) = app.cfg.clients.as_ref().filter(|_| store::valid_name(&name)) else {
        return missing();
    };
    let path = dir.join(&name);
    match std::fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() && m.len() <= MAX_CLIENT_BYTES => match std::fs::read(&path) {
            Ok(b) => sh(b),
            Err(_) => missing(),
        },
        _ => missing(),
    }
}

// ---------------------------------------------------------------- egna nycklar (webben)

/// Högst så många giltiga nycklar per konto från webben.
const MAX_WEB_KEYS: usize = 20;

fn key_json(k: &Key, t: i64) -> Value {
    let state = if k.revoked.is_some() { "revoked" } else if k.expires <= t { "expired" } else { "active" };
    json!({"id": k.id, "name": k.name, "scopes": k.scopes, "mode": k.mode, "created": k.created,
        "expires": iso(k.expires), "state": state})
}

async fn my_keys(State(app): St, h: HeaderMap) -> Response {
    let account = match app.web_user(&h, false) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let t = now();
    match keys::load(&app.cfg.keys) {
        Ok(all) => Json(json!({
            "account": account,
            "keys": all.iter().filter(|k| k.owner.as_deref() == Some(account.as_str())).rev().map(|k| key_json(k, t)).collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(e) => {
            eprintln!("dashpost: {e}");
            err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "server error")
        }
    }
}

#[derive(Deserialize)]
struct NewKey {
    name: Option<String>,
    scopes: Option<Vec<String>>,
    mode: Option<Mode>,
    days: Option<i64>,
}

async fn create_key(State(app): St, h: HeaderMap, body: Bytes) -> Response {
    let account = match app.web_user(&h, true) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Ok(req) = serde_json::from_slice::<NewKey>(&body) else {
        return err(StatusCode::BAD_REQUEST, "invalid", "expected JSON {name, scopes, mode, days}");
    };
    let name = req.name.unwrap_or_else(|| "claude".into());
    let scopes = req.scopes.filter(|s| !s.is_empty()).unwrap_or_else(|| vec!["*".into()]);
    let mode = req.mode.unwrap_or(Mode::Full);
    let days = req.days.unwrap_or(90);
    let _guard = app.keys_lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = match keys::load(&app.cfg.keys) {
        Ok(k) => k,
        Err(e) => {
            eprintln!("dashpost: {e}");
            return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "server error");
        }
    };
    let t = now();
    let active = all.iter().filter(|k| k.owner.as_deref() == Some(account.as_str()) && k.revoked.is_none() && k.expires > t).count();
    if active >= MAX_WEB_KEYS {
        return err(StatusCode::TOO_MANY_REQUESTS, "too_many_keys", "you have too many active keys; revoke one first");
    }
    let mut rnd = |b: &mut [u8]| getrandom::getrandom(b).expect("random");
    let (mut k, token) = match keys::new_key(&name, scopes, mode, days, t, &mut rnd) {
        Ok(x) => x,
        Err(e) => return err(StatusCode::BAD_REQUEST, "invalid", &e),
    };
    if all.iter().any(|x| x.id == k.id) {
        return err(StatusCode::SERVICE_UNAVAILABLE, "busy", "try again");
    }
    k.owner = Some(account.clone());
    all.push(k.clone());
    if let Err(e) = keys::save(&app.cfg.keys, &all) {
        eprintln!("dashpost: {e}");
        return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "server error");
    }
    audit(&app.cfg.audit, json!({"ip": ip(&h), "action": "key_new", "via": "web", "owner": account, "key": k.id,
        "by": k.name, "scopes": k.scopes, "mode": k.mode, "expires": iso(k.expires), "status": 200}));
    let mut v = key_json(&k, t);
    v["key"] = Value::from(token);
    let mut r = Json(v).into_response();
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

async fn revoke_key(State(app): St, UrlPath(id): UrlPath<String>, h: HeaderMap) -> Response {
    let account = match app.web_user(&h, true) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let _guard = app.keys_lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = match keys::load(&app.cfg.keys) {
        Ok(k) => k,
        Err(e) => {
            eprintln!("dashpost: {e}");
            return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "server error");
        }
    };
    let Some(k) = all.iter_mut().find(|k| k.id == id && k.owner.as_deref() == Some(account.as_str())) else {
        return err(StatusCode::NOT_FOUND, "not_found", "no such key of yours");
    };
    if k.revoked.is_none() {
        k.revoked = Some(iso(now()));
    }
    let name = k.name.clone();
    if let Err(e) = keys::save(&app.cfg.keys, &all) {
        eprintln!("dashpost: {e}");
        return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "server error");
    }
    audit(&app.cfg.audit, json!({"ip": ip(&h), "action": "key_revoke", "via": "web", "owner": account, "key": id, "by": name, "status": 200}));
    Json(json!({"ok": true})).into_response()
}

async fn list(State(app): St, h: HeaderMap) -> Response {
    let who = match app.auth(&h, false, "list") {
        Ok(w) => w,
        Err(r) => return r,
    };
    match app.store.names() {
        Ok(n) => Json(n.into_iter().filter(|n| who.may_read(n)).collect::<Vec<_>>()).into_response(),
        Err(e) => store_err(&e),
    }
}

fn readable(app: &App, h: &HeaderMap, name: &str, action: &str) -> Result<(), Response> {
    let who = app.auth(h, false, action)?;
    if !store::valid_name(name) || !who.may_read(name) {
        return Err(err(StatusCode::FORBIDDEN, "out_of_scope", "the key does not cover this dashboard"));
    }
    Ok(())
}

async fn versions(State(app): St, h: HeaderMap, UrlPath(name): UrlPath<String>) -> Response {
    if let Err(r) = readable(&app, &h, &name, "versions") {
        return r;
    }
    match app.store.index(&name) {
        Ok(ix) if ix.versions.is_empty() => err(StatusCode::NOT_FOUND, "not_found", "no such dashboard"),
        Ok(ix) => Json(ix).into_response(),
        Err(e) => store_err(&e),
    }
}

async fn manifest(State(app): St, h: HeaderMap, UrlPath((name, id)): UrlPath<(String, String)>) -> Response {
    if let Err(r) = readable(&app, &h, &name, "manifest") {
        return r;
    }
    let dir = match app.store.resolve(&name, &id) {
        Ok(d) => d,
        Err(e) => return store_err(&e),
    };
    match std::fs::read(dir.join("dashboard.json")) {
        Ok(b) => ([(header::CONTENT_TYPE, "application/json")], b).into_response(),
        Err(_) => err(StatusCode::NOT_FOUND, "not_found", "dashboard.json is missing"),
    }
}

async fn archive(State(app): St, h: HeaderMap, UrlPath((name, id)): UrlPath<(String, String)>) -> Response {
    if let Err(r) = readable(&app, &h, &name, "archive") {
        return r;
    }
    let Ok(_permit) = app.heavy.clone().try_acquire_owned() else {
        return err(StatusCode::SERVICE_UNAVAILABLE, "busy", "busy, try again");
    };
    let app2 = app.clone();
    match tokio::task::spawn_blocking(move || app2.store.archive(&name, &id)).await {
        Ok(Ok(b)) => ([(header::CONTENT_TYPE, "application/gzip")], b).into_response(),
        Ok(Err(e)) => store_err(&e),
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "server error"),
    }
}

#[derive(Deserialize, Default)]
struct PublishQuery {
    #[serde(default)]
    dry_run: Option<String>,
    #[serde(default)]
    overlay: Option<String>,
}

fn writable(app: &App, h: &HeaderMap, name: &str, action: &str) -> Result<Key, Response> {
    let Who::Key(k) = app.auth(h, true, action)? else {
        return Err(err(StatusCode::UNAUTHORIZED, "key_required", "writing requires a key"));
    };
    if !store::valid_name(name) {
        return Err(err(StatusCode::BAD_REQUEST, "invalid", "the name may only contain a-z, 0-9 and -"));
    }
    if !k.allows(name) {
        audit(&app.cfg.audit, json!({"ip": ip(h), "action": action, "dashboard": name, "key": k.id, "by": k.name, "status": 403}));
        return Err(err(StatusCode::FORBIDDEN, "out_of_scope", "the key does not cover this dashboard"));
    }
    Ok(k)
}

async fn publish(
    State(app): St,
    h: HeaderMap,
    UrlPath(name): UrlPath<String>,
    Query(q): Query<PublishQuery>,
    body: Bytes,
) -> Response {
    let k = match writable(&app, &h, &name, "publish") {
        Ok(k) => k,
        Err(r) => return r,
    };
    let flag = |v: &Option<String>| v.as_deref().is_some_and(|v| v == "1" || v == "true");
    let dry_run = flag(&q.dry_run);
    if !dry_run && !app.rate(format!("pub:{}", k.id), MAX_PUBLISH_PER_HOUR, 3600, true) {
        return err(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "too many publishes in the last hour");
    }
    let note = match h.get("x-dash-note").map(|v| String::from_utf8(v.as_bytes().to_vec())) {
        None => None,
        Some(Ok(n)) if store::valid_note(&n) => Some(n),
        Some(_) => return err(StatusCode::BAD_REQUEST, "invalid", "X-Dash-Note: at most 200 characters of UTF-8, without control characters"),
    };
    let kind = match (k.mode, flag(&q.overlay)) {
        (Mode::Data, _) => Kind::Data,
        (Mode::Full, true) => Kind::Overlay,
        (Mode::Full, false) => Kind::Full,
    };
    let Ok(_permit) = app.heavy.clone().try_acquire_owned() else {
        return err(StatusCode::SERVICE_UNAVAILABLE, "busy", "busy, try again");
    };
    let how = Publish { kind, dry_run, by: k.name.clone(), key: Some(k.id.clone()), note };
    let size = body.len();
    let (app2, name2) = (app.clone(), name.clone());
    let r = tokio::task::spawn_blocking(move || app2.store.publish_upload(&name2, &body, &how, now())).await;
    let mut log = json!({"ip": ip(&h), "action": "publish", "dashboard": name, "key": k.id, "by": k.name,
                         "mode": k.mode, "kind": format!("{kind:?}"), "upload_bytes": size});
    let resp = match r {
        Ok(Ok(o)) => {
            log["status"] = 200.into();
            log["version"] = o.version.clone().into();
            log["files"] = o.files.into();
            log["bytes"] = o.bytes.into();
            log["unchanged"] = o.unchanged.into();
            log["dry_run"] = o.dry_run.into();
            log["pruned"] = o.pruned.len().into();
            let url = format!("/dashboard/{name}@{}/", o.version);
            Json(json!({ "ok": true, "url": url, "current": format!("/dashboard/{name}/"), "result": o })).into_response()
        }
        Ok(Err(e)) => {
            log["status"] = store_err(&e).status().as_u16().into();
            log["error"] = e.to_string().chars().take(300).collect::<String>().into();
            store_err(&e)
        }
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "server error"),
    };
    if !dry_run {
        audit(&app.cfg.audit, log);
    }
    resp
}

#[derive(Deserialize)]
struct SetCurrent {
    version: String,
}

/// Kroppen tolkas här och inte med `Json`-extraktorn, så att nyckeln kontrolleras först och fel blir vanliga
/// JSON-fel (`invalid`) i stället för axums textsvar (Content-Type krävs inte).
async fn set_current(State(app): St, h: HeaderMap, UrlPath(name): UrlPath<String>, body: Bytes) -> Response {
    let k = match writable(&app, &h, &name, "rollback") {
        Ok(k) => k,
        Err(r) => return r,
    };
    let Ok(b) = serde_json::from_slice::<SetCurrent>(&body) else {
        return err(StatusCode::BAD_REQUEST, "invalid", "expected JSON {\"version\": \"YYYY-MM-DD-HHMMSS\"}");
    };
    let (app2, n2, v2) = (app.clone(), name.clone(), b.version.clone());
    let r = tokio::task::spawn_blocking(move || app2.store.set_current(&n2, &v2)).await;
    let status = match &r {
        Ok(Ok(())) => 200,
        Ok(Err(e)) => store_err(e).status().as_u16(),
        Err(_) => 500,
    };
    audit(&app.cfg.audit, json!({"ip": ip(&h), "action": "rollback", "dashboard": name, "version": b.version,
                                 "key": k.id, "by": k.name, "status": status}));
    match r {
        Ok(Ok(())) => Json(json!({ "ok": true, "current": b.version })).into_response(),
        Ok(Err(e)) => store_err(&e),
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "server error"),
    }
}

// ---------------------------------------------------------------- Claude-connectorn: OAuth och MCP

/// Hur länge en påbörjad inloggning och en kod gäller.
const AUTH_REQ_TTL: i64 = 15 * 60;
const CODE_TTL: i64 = 5 * 60;
const MAX_PENDING: usize = 2000;
/// Klientregistreringar per IP och timme.
const MAX_REGISTER_PER_HOUR: usize = 30;

fn rand_token() -> String {
    let mut b = [0u8; 32];
    getrandom::getrandom(&mut b).expect("random");
    rootcard::encoding::base64url_encode(&b)
}

fn cors(mut r: Response) -> Response {
    r.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    r.headers_mut().insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, HeaderValue::from_static("WWW-Authenticate, Mcp-Session-Id"));
    r
}

/// Svar på CORS-förfrågningar (för webbläsarbaserade MCP-klienter; inga kakor används på de här vägarna).
async fn preflight() -> Response {
    let mut r = cors(StatusCode::NO_CONTENT.into_response());
    let hd = r.headers_mut();
    hd.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET, POST, DELETE, OPTIONS"));
    hd.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Authorization, Content-Type, Accept, Mcp-Protocol-Version, Mcp-Session-Id, Last-Event-ID"),
    );
    hd.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("86400"));
    r
}

fn html_page(status: StatusCode, body: String) -> Response {
    let mut r = (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response();
    let hd = r.headers_mut();
    hd.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    hd.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    hd.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    // Ingen form-action: webbläsare tillämpar den även på redirecten tillbaka till klienten.
    hd.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'"),
    );
    r
}

fn see_other(url: &str) -> Response {
    let mut r = StatusCode::SEE_OTHER.into_response();
    if let Ok(v) = HeaderValue::from_str(url) {
        r.headers_mut().insert(header::LOCATION, v);
    }
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn oauth_err(status: StatusCode, code: &str, msg: &str) -> Response {
    let mut r = cors((status, Json(json!({"error": code, "error_description": msg}))).into_response());
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

impl App {
    /// Sajtens origin för den här begäran: den i DASHPOST_ORIGINS som har begärans Host, annars den första.
    fn site(&self, h: &HeaderMap) -> Option<String> {
        let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
        let o = &self.cfg.origins;
        o.iter().find(|o| o.split_once("://").map(|(_, rest)| rest) == Some(host)).or(o.first()).cloned()
    }

    fn resource_metadata_url(&self, h: &HeaderMap) -> Option<String> {
        self.oauth.as_ref()?;
        Some(format!("{}/.well-known/oauth-protected-resource{BASE}/mcp", self.site(h)?))
    }
}

async fn as_meta(State(app): St, h: HeaderMap) -> Response {
    match (&app.oauth, app.site(&h)) {
        (Some(_), Some(o)) => cors(Json(mcp::as_metadata(&o, BASE)).into_response()),
        _ => cors(err(StatusCode::NOT_FOUND, "not_found", "OAuth is not set up on this server")),
    }
}

async fn pr_meta(State(app): St, h: HeaderMap) -> Response {
    match (&app.oauth, app.site(&h)) {
        (Some(_), Some(o)) => cors(Json(mcp::resource_metadata(&o, BASE)).into_response()),
        _ => cors(err(StatusCode::NOT_FOUND, "not_found", "OAuth is not set up on this server")),
    }
}

async fn oauth_register(State(app): St, h: HeaderMap, body: Bytes) -> Response {
    let Some(okey) = &app.oauth else {
        return oauth_err(StatusCode::NOT_FOUND, "not_supported", "OAuth is not set up on this server");
    };
    if !app.rate(format!("reg:{}", ip(&h)), MAX_REGISTER_PER_HOUR, 3600, true) {
        return oauth_err(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "too many registrations, wait a while");
    }
    let Ok(req) = serde_json::from_slice::<Value>(&body) else {
        return oauth_err(StatusCode::BAD_REQUEST, "invalid_client_metadata", "expected a JSON object");
    };
    match mcp::register(okey, &req, now()) {
        Ok((resp, c)) => {
            audit(&app.cfg.audit, json!({"ip": ip(&h), "action": "oauth_register", "client": c.name,
                "redirect_uris": c.redirect_uris, "status": 201}));
            let mut r = cors((StatusCode::CREATED, Json(resp)).into_response());
            r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        Err(e) => {
            let code = if e.starts_with("redirect_uri") { "invalid_redirect_uri" } else { "invalid_client_metadata" };
            oauth_err(StatusCode::BAD_REQUEST, code, &e)
        }
    }
}

fn login_redirect(req_id: &str) -> Response {
    let next = format!("{BASE}/oauth/authorize?req={req_id}");
    see_other(&format!("/dashboard/_auth/login?next={}", mcp::pct(&next)))
}

/// Början av inloggningen: kontrollera begäran, spara den, och visa godkännandet (eller logga in först).
async fn oauth_authorize(State(app): St, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(okey) = &app.oauth else {
        return html_page(StatusCode::NOT_FOUND, mcp::error_page("Connecting Claude is not set up on this server."));
    };
    let Some(site) = app.site(&h) else {
        return html_page(StatusCode::NOT_FOUND, mcp::error_page("Connecting Claude is not set up on this server."));
    };
    let t = now();
    let req_id = if let Some(id) = q.get("req") {
        let mut p = app.pending.lock().unwrap_or_else(|e| e.into_inner());
        p.retain(|_, r| r.expires > t);
        if !p.contains_key(id) {
            return html_page(StatusCode::BAD_REQUEST, mcp::error_page("This request has expired. Start connecting again from Claude."));
        }
        id.clone()
    } else {
        let client_id = q.get("client_id").map(String::as_str).unwrap_or("");
        let Some(client) = mcp::parse_client(okey, client_id) else {
            return html_page(StatusCode::BAD_REQUEST, mcp::error_page("Unknown client. Remove the connector in Claude and add it again."));
        };
        let redirect_uri = match q.get("redirect_uri") {
            Some(u) => u.clone(),
            None if client.redirect_uris.len() == 1 => client.redirect_uris[0].clone(),
            None => return html_page(StatusCode::BAD_REQUEST, mcp::error_page("redirect_uri is missing.")),
        };
        if !client.redirect_uris.contains(&redirect_uri) {
            return html_page(StatusCode::BAD_REQUEST, mcp::error_page("redirect_uri does not match the registered client."));
        }
        let state = q.get("state").cloned();
        let back = |code: &str, desc: &str| {
            let mut p = vec![("error", code), ("error_description", desc)];
            if let Some(s) = &state {
                p.push(("state", s));
            }
            see_other(&mcp::with_query(&redirect_uri, &p))
        };
        if q.get("response_type").map(String::as_str) != Some("code") {
            return back("unsupported_response_type", "only response_type=code");
        }
        let challenge = q.get("code_challenge").cloned().unwrap_or_default();
        if q.get("code_challenge_method").map(String::as_str) != Some("S256") || !mcp::valid_challenge(&challenge) {
            return back("invalid_request", "PKCE with code_challenge_method=S256 is required");
        }
        let id = rand_token();
        let mut p = app.pending.lock().unwrap_or_else(|e| e.into_inner());
        p.retain(|_, r| r.expires > t);
        if p.len() >= MAX_PENDING {
            return html_page(StatusCode::SERVICE_UNAVAILABLE, mcp::error_page("Too many sign-ins at once. Try again in a few minutes."));
        }
        p.insert(id.clone(), AuthReq { client_id: client_id.into(), client, redirect_uri, challenge, state, expires: t + AUTH_REQ_TTL });
        id
    };
    let Some(account) = app.session_account(&h) else {
        return login_redirect(&req_id);
    };
    let req = app.pending.lock().unwrap_or_else(|e| e.into_inner()).get(&req_id).cloned();
    match req {
        Some(r) => html_page(StatusCode::OK, mcp::consent_page(&r.client, &r.redirect_uri, &account, &req_id, &site, None)),
        None => html_page(StatusCode::BAD_REQUEST, mcp::error_page("This request has expired. Start connecting again from Claude.")),
    }
}

/// Svaret från godkännandesidan.
async fn oauth_decide(State(app): St, h: HeaderMap, Form(f): Form<HashMap<String, String>>) -> Response {
    if app.oauth.is_none() {
        return html_page(StatusCode::NOT_FOUND, mcp::error_page("Connecting Claude is not set up on this server."));
    }
    // Formuläret måste komma från sajten själv (skydd mot CSRF; webbläsare skickar alltid Origin på POST).
    let origin = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()).unwrap_or("");
    if !app.cfg.origins.iter().any(|o| o == origin) {
        return html_page(StatusCode::FORBIDDEN, mcp::error_page("The form must be sent from this site."));
    }
    let req_id = f.get("req").cloned().unwrap_or_default();
    let Some(account) = app.session_account(&h) else {
        return login_redirect(&req_id);
    };
    let t = now();
    let req = {
        let mut p = app.pending.lock().unwrap_or_else(|e| e.into_inner());
        p.retain(|_, r| r.expires > t);
        p.remove(&req_id)
    };
    let Some(req) = req else {
        return html_page(StatusCode::BAD_REQUEST, mcp::error_page("This request has expired. Start connecting again from Claude."));
    };
    let back = |params: Vec<(&str, String)>| {
        let mut p: Vec<(&str, &str)> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
        if let Some(s) = &req.state {
            p.push(("state", s));
        }
        see_other(&mcp::with_query(&req.redirect_uri, &p))
    };
    if f.get("decision").map(String::as_str) != Some("allow") {
        audit(&app.cfg.audit, json!({"ip": ip(&h), "action": "oauth_deny", "owner": account, "client": req.client.name, "status": 200}));
        return back(vec![("error", "access_denied".into()), ("error_description", "the user declined".into())]);
    }
    let mode = match f.get("mode").map(String::as_str) {
        Some("data") => Mode::Data,
        _ => Mode::Full,
    };
    let scopes: Vec<String> =
        f.get("scopes").map(String::as_str).unwrap_or("*").split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    let days: i64 = f.get("days").and_then(|d| d.parse().ok()).unwrap_or(90);
    let site = app.site(&h).unwrap_or_default();
    let problem = if scopes.is_empty() || !scopes.iter().all(|s| keys::valid_scope(s)) {
        Some("Dashboards: names, prefix-* or *, separated by commas.")
    } else if !(1..=365).contains(&days) {
        Some("Valid for: 1–365 days.")
    } else {
        None
    };
    if let Some(msg) = problem {
        let page = mcp::consent_page(&req.client, &req.redirect_uri, &account, &req_id, &site, Some(msg));
        app.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(req_id, req);
        return html_page(StatusCode::BAD_REQUEST, page);
    }
    let code = rand_token();
    {
        let mut c = app.codes.lock().unwrap_or_else(|e| e.into_inner());
        c.retain(|_, g| g.expires > t);
        if c.len() >= MAX_PENDING {
            return html_page(StatusCode::SERVICE_UNAVAILABLE, mcp::error_page("Too many sign-ins at once. Try again in a few minutes."));
        }
        c.insert(code.clone(), Grant { req: req.clone(), account, mode, scopes, days, expires: t + CODE_TTL });
    }
    back(vec![("code", code), ("iss", site)])
}

/// Koden byts mot en vanlig dashpost-nyckel (ägd av kontot som godkände).
async fn oauth_token(State(app): St, h: HeaderMap, Form(f): Form<HashMap<String, String>>) -> Response {
    let Some(okey) = &app.oauth else {
        return oauth_err(StatusCode::NOT_FOUND, "not_supported", "OAuth is not set up on this server");
    };
    let ipa = ip(&h);
    if !app.rate(format!("fail:{ipa}"), MAX_FAILS, FAIL_WINDOW, false) {
        return oauth_err(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "too many failed attempts, wait a while");
    }
    let fail = |status: StatusCode, code: &str, msg: &str| {
        app.rate(format!("fail:{ipa}"), MAX_FAILS, FAIL_WINDOW, true);
        oauth_err(status, code, msg)
    };
    if f.get("grant_type").map(String::as_str) != Some("authorization_code") {
        return oauth_err(StatusCode::BAD_REQUEST, "unsupported_grant_type", "only authorization_code");
    }
    // Klienten: client_id i formuläret, eventuellt med hemlighet, eller HTTP Basic.
    let basic = h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
        .and_then(|b| {
            let url: String = b.trim().chars().filter(|c| *c != '=').map(|c| match c { '+' => '-', '/' => '_', c => c }).collect();
            rootcard::encoding::base64url_decode(&url).ok()
        })
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|s| s.split_once(':').map(|(a, b)| (pct_decode(a), pct_decode(b))));
    let client_id = f.get("client_id").cloned().or_else(|| basic.as_ref().map(|b| b.0.clone())).unwrap_or_default();
    let secret = f.get("client_secret").cloned().or_else(|| basic.as_ref().map(|b| b.1.clone()));
    let code = f.get("code").cloned().unwrap_or_default();
    let grant = {
        let t = now();
        let mut c = app.codes.lock().unwrap_or_else(|e| e.into_inner());
        c.retain(|_, g| g.expires > t);
        c.remove(&code)
    };
    let Some(g) = grant else {
        return fail(StatusCode::BAD_REQUEST, "invalid_grant", "unknown or expired code");
    };
    if g.req.client_id != client_id || mcp::parse_client(okey, &client_id).is_none() {
        return fail(StatusCode::UNAUTHORIZED, "invalid_client", "the code was issued to another client");
    }
    if g.req.client.confidential {
        let want = mcp::client_secret(okey, &client_id);
        if !secret.is_some_and(|s| keys::ct_eq(s.as_bytes(), want.as_bytes())) {
            return fail(StatusCode::UNAUTHORIZED, "invalid_client", "wrong client secret");
        }
    }
    if f.get("redirect_uri").is_some_and(|u| *u != g.req.redirect_uri) {
        return fail(StatusCode::BAD_REQUEST, "invalid_grant", "redirect_uri does not match");
    }
    if !mcp::pkce_ok(f.get("code_verifier").map(String::as_str).unwrap_or(""), &g.req.challenge) {
        return fail(StatusCode::BAD_REQUEST, "invalid_grant", "PKCE verification failed");
    }
    let _guard = app.keys_lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = match keys::load(&app.cfg.keys) {
        Ok(k) => k,
        Err(e) => {
            eprintln!("dashpost: {e}");
            return oauth_err(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "server error");
        }
    };
    let t = now();
    let active = all.iter().filter(|k| k.owner.as_deref() == Some(g.account.as_str()) && k.revoked.is_none() && k.expires > t).count();
    if active >= MAX_WEB_KEYS {
        return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "too many active keys; revoke one on the API keys page");
    }
    let mut rnd = |b: &mut [u8]| getrandom::getrandom(b).expect("random");
    let (mut k, token) = match keys::new_key(&mcp::key_name(&g.req.client.name), g.scopes.clone(), g.mode, g.days, t, &mut rnd) {
        Ok(x) => x,
        Err(e) => return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", &e),
    };
    if all.iter().any(|x| x.id == k.id) {
        return oauth_err(StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable", "try again");
    }
    k.owner = Some(g.account.clone());
    all.push(k.clone());
    if let Err(e) = keys::save(&app.cfg.keys, &all) {
        eprintln!("dashpost: {e}");
        return oauth_err(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "server error");
    }
    audit(&app.cfg.audit, json!({"ip": ipa, "action": "key_new", "via": "oauth", "client": g.req.client.name, "owner": g.account,
        "key": k.id, "by": k.name, "scopes": k.scopes, "mode": k.mode, "expires": iso(k.expires), "status": 200}));
    let mut r = cors(Json(json!({"access_token": token, "token_type": "Bearer", "expires_in": k.expires - t, "scope": "dashpost"})).into_response());
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r.headers_mut().insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    r
}

/// Procentavkodning för HTTP Basic (RFC 6749 2.3.1).
fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = s.get(i + 1..i + 3).and_then(|x| u8::from_str_radix(x, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 401 som talar om var klienten loggar in (RFC 9728).
fn mcp_unauthorized(app: &App, h: &HeaderMap, invalid: bool, msg: &str) -> Response {
    let mut r = cors(err(StatusCode::UNAUTHORIZED, if invalid { "bad_key" } else { "key_required" }, msg));
    let mut v = String::from("Bearer realm=\"dashpost\"");
    if invalid {
        v.push_str(", error=\"invalid_token\"");
    }
    if let Some(u) = app.resource_metadata_url(h) {
        v.push_str(&format!(", resource_metadata=\"{u}\""));
    }
    if let Ok(hv) = HeaderValue::from_str(&v) {
        r.headers_mut().insert(header::WWW_AUTHENTICATE, hv);
    }
    r
}

/// Bara POST används (inga SSE-strömmar, inga sessioner).
async fn mcp_other() -> Response {
    let mut r = cors(err(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed", "use POST"));
    r.headers_mut().insert(header::ALLOW, HeaderValue::from_static("POST"));
    r
}

async fn mcp_post(State(app): St, h: HeaderMap, body: Bytes) -> Response {
    if !h.contains_key(header::AUTHORIZATION) {
        return mcp_unauthorized(&app, &h, false, "connect with OAuth or send a key (Authorization: Bearer …)");
    }
    let key = match app.auth(&h, false, "mcp") {
        Ok(Who::Key(k)) => k,
        Ok(Who::Session) => return mcp_unauthorized(&app, &h, false, "a key is required"),
        Err(r) if r.status() == StatusCode::UNAUTHORIZED => return mcp_unauthorized(&app, &h, true, "the key is invalid, expired or revoked"),
        Err(r) => return cors(r),
    };
    let site = app.site(&h).unwrap_or_default();
    let rpc_err = |id: Value, code: i64, msg: &str| json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": msg}});
    let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
        return cors((StatusCode::BAD_REQUEST, Json(rpc_err(Value::Null, -32700, "parse error"))).into_response());
    };
    let (batch, msgs) = match msg {
        Value::Array(a) => (true, a),
        m => (false, vec![m]),
    };
    let mut out = Vec::new();
    for m in msgs {
        let Some(method) = m.get("method").and_then(Value::as_str) else { continue };
        let Some(id) = m.get("id").cloned() else { continue }; // notis
        let params = m.get("params").cloned().unwrap_or(Value::Null);
        out.push(match mcp_dispatch(&app, &key, &site, &h, method, &params).await {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, msg)) => rpc_err(id, code, &msg),
        });
    }
    if out.is_empty() {
        return cors(StatusCode::ACCEPTED.into_response());
    }
    let v = if batch { Value::Array(out) } else { out.pop().unwrap_or(Value::Null) };
    cors(Json(v).into_response())
}

async fn mcp_dispatch(app: &Arc<App>, key: &Key, site: &str, h: &HeaderMap, method: &str, params: &Value) -> Result<Value, (i64, String)> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": mcp::protocol_version(params.get("protocolVersion").and_then(Value::as_str)),
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "dashpost", "title": "dashpost", "version": env!("CARGO_PKG_VERSION")},
            "instructions": mcp::INSTRUCTIONS,
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": mcp::tools()})),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).ok_or((-32602, "name is missing".to_string()))?;
            let empty = serde_json::Map::new();
            let args = params.get("arguments").and_then(Value::as_object).unwrap_or(&empty).clone();
            let r = match name {
                "whoami" | "list_dashboards" | "get_dashboard" | "list_versions" | "dashboard_template" | "publish_dashboard"
                | "rollback_dashboard" => run_tool(app.clone(), key.clone(), site.to_string(), ip(h), name.to_string(), args).await,
                _ => return Err((-32602, format!("unknown tool {name:?}"))),
            };
            Ok(match r {
                Ok(v) => json!({"content": [{"type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default()}]}),
                Err(mcp::ToolError(e)) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
            })
        }
        _ => Err((-32601, format!("method not found: {method}"))),
    }
}

async fn run_tool(app: Arc<App>, key: Key, site: String, ipa: String, name: String, args: serde_json::Map<String, Value>) -> Result<Value, mcp::ToolError> {
    use mcp::ToolError;
    let heavy = matches!(name.as_str(), "get_dashboard" | "publish_dashboard");
    let _permit = if heavy {
        Some(app.heavy.clone().try_acquire_owned().map_err(|_| ToolError("busy, try again in a moment".into()))?)
    } else {
        None
    };
    if name == "publish_dashboard" && !mcp::arg_bool(&args, "dry_run")?
        && !app.rate(format!("pub:{}", key.id), MAX_PUBLISH_PER_HOUR, 3600, true) {
            return Err(ToolError("too many publishes in the last hour; try again later".into()));
        }
    let app2 = app.clone();
    let r = tokio::task::spawn_blocking(move || -> Result<Value, ToolError> {
        let st = &app2.store;
        match name.as_str() {
            "whoami" => Ok(mcp::whoami(&key, &site)),
            "list_dashboards" => mcp::list_dashboards(st, &key, &site),
            "get_dashboard" => {
                let n = mcp::req_str(&args, "name")?;
                mcp::get_dashboard(st, &key, n, mcp::opt_str(&args, "version")?.unwrap_or("current"), &site)
            }
            "list_versions" => mcp::list_versions(st, &key, mcp::req_str(&args, "name")?),
            "dashboard_template" => mcp::template(mcp::req_str(&args, "name")?, mcp::opt_str(&args, "title")?, &dashpost::date(now())),
            "publish_dashboard" => {
                let n = mcp::scoped(&key, mcp::req_str(&args, "name")?)?.to_string();
                let files = mcp::decode_files(&args)?;
                let dry_run = mcp::arg_bool(&args, "dry_run")?;
                let kind = mcp::publish_kind(&key, mcp::arg_bool(&args, "keep_other_files")?);
                let how = mcp::publish_how(&key, kind, dry_run, mcp::opt_str(&args, "note")?)?;
                let size: usize = files.iter().map(|f| f.1.len()).sum();
                let r = st.publish_files(&n, &files, &how, now());
                let mut log = json!({"ip": ipa, "action": "publish", "via": "mcp", "dashboard": n, "key": key.id, "by": key.name,
                    "mode": key.mode, "kind": format!("{kind:?}"), "upload_bytes": size});
                match &r {
                    Ok(o) => {
                        log["status"] = 200.into();
                        log["version"] = o.version.clone().into();
                        log["unchanged"] = o.unchanged.into();
                    }
                    Err(e) => {
                        log["status"] = store_err(e).status().as_u16().into();
                        log["error"] = e.to_string().chars().take(300).collect::<String>().into();
                    }
                }
                if !dry_run {
                    audit(&app2.cfg.audit, log);
                }
                let o = r?;
                Ok(json!({"ok": true, "dashboard": n, "version": o.version, "unchanged": o.unchanged, "dry_run": o.dry_run,
                    "files": o.files, "bytes": o.bytes,
                    "url": format!("{site}/dashboard/{n}/"), "version_url": format!("{site}/dashboard/{n}@{}/", o.version)}))
            }
            "rollback_dashboard" => {
                let n = mcp::scoped(&key, mcp::req_str(&args, "name")?)?.to_string();
                let v = mcp::req_str(&args, "version")?.to_string();
                let r = st.set_current(&n, &v);
                let status = match &r { Ok(()) => 200, Err(e) => store_err(e).status().as_u16() };
                audit(&app2.cfg.audit, json!({"ip": ipa, "action": "rollback", "via": "mcp", "dashboard": n, "version": v,
                    "key": key.id, "by": key.name, "status": status}));
                r?;
                Ok(json!({"ok": true, "dashboard": n, "current": v, "url": format!("{site}/dashboard/{n}/")}))
            }
            _ => Err(ToolError("unknown tool".into())),
        }
    })
    .await;
    r.unwrap_or_else(|_| Err(ToolError("server error".into())))
}

async fn serve(cfg: Config) -> Result<(), String> {
    let listen = env("DASHPOST_LISTEN", "127.0.0.1:7791");
    let addr: SocketAddr = listen.parse().map_err(|_| format!("DASHPOST_LISTEN: {listen}"))?;
    if !addr.ip().is_loopback() {
        return Err(format!("{listen}: the service may only listen on loopback (nginx is in front)"));
    }
    if !cfg.root.is_dir() {
        return Err(format!("{}: does not exist", cfg.root.display()));
    }
    let session_secret = std::fs::read(&cfg.secret_file).ok().filter(|s| s.len() >= 32);
    if session_secret.is_none() {
        eprintln!("dashpost: no dashpost-auth secret ({}), reading with a browser session is off", cfg.secret_file.display());
    }
    let max_upload = cfg.lim.max_upload as usize;
    // OAuth för Claude-connectorn kräver inloggningen (hemligheten), sajtens origin och att nycklar får skapas på webben.
    let oauth = session_secret.as_deref().filter(|_| cfg.self_service && !cfg.origins.is_empty()).map(mcp::oauth_key);
    if oauth.is_none() {
        eprintln!("dashpost: OAuth for the Claude connector is off (needs the dashpost-auth secret, DASHPOST_ORIGINS and self-service)");
    }
    eprintln!("dashpost: listening on {listen}, store {}, keys {}", cfg.root.display(), cfg.keys.display());
    let app = Arc::new(App {
        store: Store::new(cfg.root.clone(), cfg.lim.clone()),
        cfg,
        session_secret,
        limiter: Mutex::new(HashMap::new()),
        heavy: Arc::new(Semaphore::new(2)),
        keys_lock: Mutex::new(()),
        oauth,
        pending: Mutex::new(HashMap::new()),
        codes: Mutex::new(HashMap::new()),
    });
    let router = Router::new()
        .route(&format!("{BASE}/health"), get(health))
        .route(&format!("{BASE}/whoami"), get(whoami))
        .route(&format!("{BASE}/client/{{name}}"), get(client))
        .route(&format!("{BASE}/keys"), get(my_keys).post(create_key))
        .route(&format!("{BASE}/keys/{{id}}/revoke"), post(revoke_key))
        .route(&format!("{BASE}/d"), get(list))
        .route(&format!("{BASE}/d/{{name}}/versions"), get(versions).post(publish))
        .route(&format!("{BASE}/d/{{name}}/versions/{{id}}/manifest"), get(manifest))
        .route(&format!("{BASE}/d/{{name}}/versions/{{id}}/archive"), get(archive))
        .route(&format!("{BASE}/d/{{name}}/current"), post(set_current))
        .route(&format!("{BASE}/mcp"), post(mcp_post).get(mcp_other).delete(mcp_other).options(preflight))
        .route(&format!("{BASE}/oauth/register"), post(oauth_register).options(preflight))
        .route(&format!("{BASE}/oauth/authorize"), get(oauth_authorize).post(oauth_decide))
        .route(&format!("{BASE}/oauth/token"), post(oauth_token).options(preflight))
        .route("/.well-known/oauth-authorization-server", get(as_meta).options(preflight))
        .route("/.well-known/oauth-authorization-server/{*rest}", get(as_meta).options(preflight))
        .route("/.well-known/oauth-protected-resource", get(pr_meta).options(preflight))
        .route("/.well-known/oauth-protected-resource/{*rest}", get(pr_meta).options(preflight))
        .layer(DefaultBodyLimit::max(max_upload))
        .with_state(app);
    let listener = tokio::net::TcpListener::bind(addr).await.map_err(|e| format!("{listen}: {e}"))?;
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- CLI

const USAGE: &str = "\
dashpost – versioned store and publishing API for dashboards

The store:
  serve                                the service (127.0.0.1:7791, DASHPOST_LISTEN)
  publish <name> <dir> [--note T] [--dry-run]
                                       publish a local directory as a new version
  migrate                              turn plain directories from before versioning into versions
  versions <name>                      list versions
  rollback <name> <version>            change the current version
  pin|unpin <name> <version>           keep a version from being pruned
  prune <name>                         prune now
  regen                                rebuild dashboards.json
  All take --root DIR (default /var/www/dashpost/dashboard, DASHPOST_ROOT).

Installation:
  setup --origin https://example.com [--user dashpost] [--root-dir /var/www/dashpost/dashboard]
        [--prefix /opt/dashpost] <out-dir>
                                       write systemd, nginx and web files plus INSTALL.md (changes nothing)

Keys (~/.config/dashpost/keys, hashes only):
  key new --name N --scope a[,b,prefix-*] [--mode data|full] [--days 1-365] [--out FILE]
                                       the key is printed ONCE (or written to FILE, mode 600)
  key list
  key revoke <id>

Docs: https://dashpost.56k.guru
Exit: 0 ok, 1 error, 2 wrong usage.";

fn take_opt(args: &mut Vec<String>, flag: &str) -> Result<Option<String>, String> {
    match args.iter().position(|a| a == flag) {
        None => Ok(None),
        Some(i) if i + 1 < args.len() => {
            let v = args.remove(i + 1);
            args.remove(i);
            Ok(Some(v))
        }
        Some(_) => Err(format!("{flag} needs a value")),
    }
}

fn take_flag(args: &mut Vec<String>, flag: &str) -> bool {
    let had = args.iter().any(|a| a == flag);
    args.retain(|a| a != flag);
    had
}

fn print_json(v: &impl serde::Serialize) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn cli(mut args: Vec<String>) -> Result<(), (i32, String)> {
    let use_err = |m: &str| (2, format!("{m}\n\n{USAGE}"));
    let e1 = |e: String| (1, e);
    let mut cfg = config();
    if let Some(r) = take_opt(&mut args, "--root").map_err(|e| use_err(&e))? {
        cfg.root = PathBuf::from(r);
    }
    let st = Store::new(cfg.root.clone(), cfg.lim.clone());
    let s = |e: Error| (1, e.to_string());
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        [] | ["-h"] | ["--help"] | ["help"] => {
            println!("{USAGE}");
            Ok(())
        }
        ["setup", ..] => {
            let mut rest: Vec<String> = args[1..].to_vec();
            let opt = |r: &mut Vec<String>, f: &str| take_opt(r, f).map_err(|e| use_err(&e));
            let origin = opt(&mut rest, "--origin")?.ok_or_else(|| use_err("setup needs --origin https://…"))?;
            let o = dashpost::setup::Opts {
                origin,
                user: opt(&mut rest, "--user")?.unwrap_or_else(|| "dashpost".into()),
                root: opt(&mut rest, "--root-dir")?.unwrap_or_else(|| "/var/www/dashpost/dashboard".into()),
                prefix: opt(&mut rest, "--prefix")?.unwrap_or_else(|| "/opt/dashpost".into()),
            };
            let [out] = rest.as_slice() else { return Err(use_err("setup --origin URL [--user U] [--root-dir DIR] [--prefix DIR] <out-dir>")) };
            let files = dashpost::setup::write(&o, Path::new(out)).map_err(e1)?;
            println!("Wrote {} files to {out}. Read {out}/INSTALL.md and run the steps there (needs sudo).", files.len());
            Ok(())
        }
        ["serve"] => {
            let rt = tokio::runtime::Runtime::new().map_err(|e| (1, e.to_string()))?;
            rt.block_on(serve(cfg)).map_err(e1)
        }
        ["publish", ..] => {
            let mut rest: Vec<String> = args[1..].to_vec();
            let note = take_opt(&mut rest, "--note").map_err(|e| use_err(&e))?;
            let dry_run = take_flag(&mut rest, "--dry-run");
            let by = take_opt(&mut rest, "--by").map_err(|e| use_err(&e))?.unwrap_or_else(|| "local".into());
            let [name, src] = rest.as_slice() else { return Err(use_err("publish <name> <dir>")) };
            if !cfg.root.is_dir() {
                return Err((1, format!("{}: does not exist", cfg.root.display())));
            }
            let how = Publish { kind: Kind::Full, dry_run, by: by.clone(), key: None, note };
            let (o, skipped) = st.publish_dir(name, Path::new(src), &how, now()).map_err(s)?;
            for f in skipped {
                eprintln!("dashpost: skipped hidden file {f}");
            }
            if !dry_run {
                audit(&cfg.audit, json!({"ip": "local", "action": "publish", "dashboard": name, "by": by, "kind": "Full",
                    "version": o.version, "files": o.files, "bytes": o.bytes, "unchanged": o.unchanged, "status": 200}));
            }
            let what = if o.dry_run { "Dry run ok" } else if o.unchanged { "Unchanged" } else { "Published" };
            println!("{what}: {name}@{} ({} files, {} bytes){}", o.version, o.files, o.bytes,
                if o.pruned.is_empty() { String::new() } else { format!(", pruned {}", o.pruned.join(" ")) });
            Ok(())
        }
        ["migrate"] => {
            for (n, v) in st.migrate_all(now()).map_err(s)? {
                println!("Migrated: {n} → {n}@{v}");
                audit(&cfg.audit, json!({"ip": "local", "action": "migrate", "dashboard": n, "version": v, "status": 200}));
            }
            Ok(())
        }
        ["versions", name] => {
            print_json(&st.index(name).map_err(s)?);
            Ok(())
        }
        ["rollback", name, id] => {
            st.set_current(name, id).map_err(s)?;
            audit(&cfg.audit, json!({"ip": "local", "action": "rollback", "dashboard": name, "version": id, "status": 200}));
            println!("Current: {name}@{id}");
            Ok(())
        }
        [p @ ("pin" | "unpin"), name, id] => st.set_pinned(name, id, *p == "pin").map_err(s),
        ["prune", name] => {
            let r = st.prune(name).map_err(s)?;
            println!("Pruned: {}", if r.is_empty() { "none".into() } else { r.join(" ") });
            Ok(())
        }
        ["regen"] => st.regen_list().map_err(s),
        ["key", "new", ..] => {
            let mut rest: Vec<String> = args[2..].to_vec();
            let name = take_opt(&mut rest, "--name").map_err(|e| use_err(&e))?.ok_or_else(|| use_err("--name is missing"))?;
            let scope = take_opt(&mut rest, "--scope").map_err(|e| use_err(&e))?.ok_or_else(|| use_err("--scope is missing"))?;
            let mode = match take_opt(&mut rest, "--mode").map_err(|e| use_err(&e))?.as_deref() {
                None | Some("data") => Mode::Data,
                Some("full") => Mode::Full,
                Some(_) => return Err(use_err("--mode data|full")),
            };
            let days: i64 = take_opt(&mut rest, "--days").map_err(|e| use_err(&e))?.unwrap_or_else(|| "90".into())
                .parse().map_err(|_| use_err("--days: a whole number"))?;
            let out = take_opt(&mut rest, "--out").map_err(|e| use_err(&e))?;
            if !rest.is_empty() {
                return Err(use_err(&format!("unknown: {}", rest.join(" "))));
            }
            let scopes = scope.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
            let mut keys = keys::load(&cfg.keys).map_err(e1)?;
            let mut rnd = |b: &mut [u8]| getrandom::getrandom(b).expect("random");
            let (k, token) = keys::new_key(&name, scopes, mode, days, now(), &mut rnd).map_err(|e| use_err(&e))?;
            if keys.iter().any(|x| x.id == k.id) {
                return Err((1, "id collision, try again".into()));
            }
            if let Some(out) = &out {
                use std::os::unix::fs::OpenOptionsExt;
                let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(out)
                    .map_err(|e| (1, format!("{out}: {e}")))?;
                writeln!(f, "{token}").map_err(|e| (1, e.to_string()))?;
            }
            keys.push(k.clone());
            keys::save(&cfg.keys, &keys).map_err(e1)?;
            audit(&cfg.audit, json!({"ip": "local", "action": "key_new", "key": k.id, "by": k.name, "scopes": k.scopes,
                "mode": k.mode, "expires": iso(k.expires), "status": 200}));
            eprintln!("New key {} ({}), scope {}, mode {:?}, valid until {}.", k.id, k.name, k.scopes.join(","), k.mode, iso(k.expires));
            match out {
                Some(o) => eprintln!("The key was written to {o} (600). It will not be shown again."),
                None => {
                    eprintln!("The key is shown only now. Store it right away where it will be used:");
                    println!("{token}");
                }
            }
            Ok(())
        }
        ["key", "list"] => {
            let t = now();
            for k in keys::load(&cfg.keys).map_err(e1)? {
                let state = if k.revoked.is_some() { "revoked" } else if k.expires <= t { "expired" } else { "active" };
                println!("{}  {:<10}  {:<24}  {:<5}  {:<30}  until {}", k.id, state, k.name,
                    format!("{:?}", k.mode).to_lowercase(), k.scopes.join(","), &iso(k.expires)[..10]);
            }
            Ok(())
        }
        ["key", "revoke", id] => {
            let mut keys = keys::load(&cfg.keys).map_err(e1)?;
            let k = keys.iter_mut().find(|k| k.id == *id).ok_or_else(|| (1, format!("{id}: no such key")))?;
            k.revoked = Some(iso(now()));
            let name = k.name.clone();
            keys::save(&cfg.keys, &keys).map_err(e1)?;
            audit(&cfg.audit, json!({"ip": "local", "action": "key_revoke", "key": id, "by": name, "status": 200}));
            println!("Revoked: {id} ({name}). Effective immediately.");
            Ok(())
        }
        _ => Err(use_err("unknown command")),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err((code, msg)) = cli(args) {
        eprintln!("dashpost: {msg}");
        std::process::exit(code);
    }
}
