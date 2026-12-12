//! dashpost: versionslagret och publicerings-API:t (se ../../docs/DESIGN.md).
//!
//! `dash-publish serve` är tjänsten (bara 127.0.0.1, nginx framför). Övriga underkommandon körs lokalt av ägaren till lagret:
//! publicering från en katalog (bin/publish), migrering, rollback och nyckelhantering.

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use dashpost::keys::{self, AuthError, Key, Mode};
use dashpost::store::{self, Error, Kind, Limits, Publish, Store};
use dashpost::{core, iso, now};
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
        Error::Io(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "serverfel (se loggen)"),
    }
}

/// Klientens IP enligt nginx (tjänsten lyssnar bara på loopback, så bara nginx eller lokala processer når den).
fn ip(h: &HeaderMap) -> String {
    h.get("x-real-ip").and_then(|v| v.to_str().ok()).unwrap_or("lokal").chars().take(45).collect()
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
        let Some(secret) = &self.session_secret else { return false };
        let token = h.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).find_map(|v| {
            v.split(';').find_map(|kv| {
                let (k, val) = kv.trim().split_once('=')?;
                (k == core::COOKIE).then(|| val.to_string())
            })
        });
        let Some(account) = token.and_then(|t| core::check_token(secret, &t, now())) else { return false };
        std::fs::read_to_string(&self.cfg.allow_file).is_ok_and(|t| core::parse_allowlist(&t).contains(&account))
    }

    /// Nyckel i `Authorization: Bearer …`, eller (bara för läsning) en giltig dash-session.
    fn auth(&self, h: &HeaderMap, write: bool, action: &str) -> Result<Who, Response> {
        let ip = ip(h);
        if write && h.contains_key(header::ORIGIN) {
            // Webbläsare skickar alltid Origin på POST; API:t är bara till för skript (skydd mot CSRF).
            return Err(err(StatusCode::FORBIDDEN, "browser", "skrivning går bara med nyckel från ett skript"));
        }
        let Some(authz) = h.get(header::AUTHORIZATION) else {
            if !write && self.session_ok(h) {
                return Ok(Who::Session);
            }
            return Err(err(StatusCode::UNAUTHORIZED, "key_required", "nyckel saknas (Authorization: Bearer …)"));
        };
        if !self.rate(format!("fail:{ip}"), MAX_FAILS, FAIL_WINDOW, false) {
            return Err(err(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "för många felaktiga nycklar, vänta"));
        }
        let token = authz.to_str().ok().and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("").trim();
        let keys = match keys::load(&self.cfg.keys) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("dashpost: {e}");
                return Err(err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "serverfel"));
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
                    AuthError::Expired => "nyckeln har gått ut",
                    AuthError::Revoked => "nyckeln är återkallad",
                    AuthError::Invalid => "ogiltig nyckel",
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

/// `dashpost-push` är inbyggd. Andra namn läses från DASHPOST_CLIENTS_DIR: bara vanliga filer (inga symlänkar)
/// med ett giltigt namn, högst 1 MB.
async fn client(State(app): St, UrlPath(name): UrlPath<String>, h: HeaderMap) -> Response {
    if let Err(r) = app.auth(&h, false, "client") {
        return r;
    }
    let sh = |body: Vec<u8>| ([(header::CONTENT_TYPE, "text/x-shellscript; charset=utf-8")], body).into_response();
    if name == "dashpost-push" {
        return sh(CLIENT.as_bytes().to_vec());
    }
    let missing = || err(StatusCode::NOT_FOUND, "not_found", "ingen sådan klient");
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
        return Err(err(StatusCode::FORBIDDEN, "out_of_scope", "nyckeln gäller inte den här dashboarden"));
    }
    Ok(())
}

async fn versions(State(app): St, h: HeaderMap, UrlPath(name): UrlPath<String>) -> Response {
    if let Err(r) = readable(&app, &h, &name, "versions") {
        return r;
    }
    match app.store.index(&name) {
        Ok(ix) if ix.versions.is_empty() => err(StatusCode::NOT_FOUND, "not_found", "inga versioner"),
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
        Err(_) => err(StatusCode::NOT_FOUND, "not_found", "dashboard.json saknas"),
    }
}

async fn archive(State(app): St, h: HeaderMap, UrlPath((name, id)): UrlPath<(String, String)>) -> Response {
    if let Err(r) = readable(&app, &h, &name, "archive") {
        return r;
    }
    let Ok(_permit) = app.heavy.clone().try_acquire_owned() else {
        return err(StatusCode::SERVICE_UNAVAILABLE, "busy", "upptagen, försök igen");
    };
    let app2 = app.clone();
    match tokio::task::spawn_blocking(move || app2.store.archive(&name, &id)).await {
        Ok(Ok(b)) => ([(header::CONTENT_TYPE, "application/gzip")], b).into_response(),
        Ok(Err(e)) => store_err(&e),
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "serverfel"),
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
        return Err(err(StatusCode::UNAUTHORIZED, "key_required", "skrivning kräver nyckel"));
    };
    if !store::valid_name(name) {
        return Err(err(StatusCode::BAD_REQUEST, "invalid", "namnet får bara ha a-z, 0-9 och -"));
    }
    if !k.allows(name) {
        audit(&app.cfg.audit, json!({"ip": ip(h), "action": action, "dashboard": name, "key": k.id, "by": k.name, "status": 403}));
        return Err(err(StatusCode::FORBIDDEN, "out_of_scope", "nyckeln gäller inte den här dashboarden"));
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
        return err(StatusCode::TOO_MANY_REQUESTS, "rate_limited", "för många publiceringar den senaste timmen");
    }
    let note = match h.get("x-dash-note").map(|v| String::from_utf8(v.as_bytes().to_vec())) {
        None => None,
        Some(Ok(n)) if store::valid_note(&n) => Some(n),
        Some(_) => return err(StatusCode::BAD_REQUEST, "invalid", "X-Dash-Note: högst 200 tecken UTF-8 utan styrtecken"),
    };
    let kind = match (k.mode, flag(&q.overlay)) {
        (Mode::Data, _) => Kind::Data,
        (Mode::Full, true) => Kind::Overlay,
        (Mode::Full, false) => Kind::Full,
    };
    let Ok(_permit) = app.heavy.clone().try_acquire_owned() else {
        return err(StatusCode::SERVICE_UNAVAILABLE, "busy", "upptagen, försök igen");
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
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "serverfel"),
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

async fn set_current(State(app): St, h: HeaderMap, UrlPath(name): UrlPath<String>, Json(b): Json<SetCurrent>) -> Response {
    let k = match writable(&app, &h, &name, "rollback") {
        Ok(k) => k,
        Err(r) => return r,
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
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "serverfel"),
    }
}

async fn serve(cfg: Config) -> Result<(), String> {
    let listen = env("DASHPOST_LISTEN", "127.0.0.1:7791");
    let addr: SocketAddr = listen.parse().map_err(|_| format!("DASHPOST_LISTEN: {listen}"))?;
    if !addr.ip().is_loopback() {
        return Err(format!("{listen}: tjänsten får bara lyssna på loopback (nginx står framför)"));
    }
    if !cfg.root.is_dir() {
        return Err(format!("{}: finns inte", cfg.root.display()));
    }
    let session_secret = std::fs::read(&cfg.secret_file).ok().filter(|s| s.len() >= 32);
    if session_secret.is_none() {
        eprintln!("dashpost: ingen dash-auth-hemlighet ({}), läsning med webbsession avstängd", cfg.secret_file.display());
    }
    let max_upload = cfg.lim.max_upload as usize;
    eprintln!("dashpost: lyssnar på {listen}, lager {}, nycklar {}", cfg.root.display(), cfg.keys.display());
    let app = Arc::new(App {
        store: Store::new(cfg.root.clone(), cfg.lim.clone()),
        cfg,
        session_secret,
        limiter: Mutex::new(HashMap::new()),
        heavy: Arc::new(Semaphore::new(2)),
    });
    let router = Router::new()
        .route(&format!("{BASE}/health"), get(health))
        .route(&format!("{BASE}/whoami"), get(whoami))
        .route(&format!("{BASE}/client/{{name}}"), get(client))
        .route(&format!("{BASE}/d"), get(list))
        .route(&format!("{BASE}/d/{{name}}/versions"), get(versions).post(publish))
        .route(&format!("{BASE}/d/{{name}}/versions/{{id}}/manifest"), get(manifest))
        .route(&format!("{BASE}/d/{{name}}/versions/{{id}}/archive"), get(archive))
        .route(&format!("{BASE}/d/{{name}}/current"), post(set_current))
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
dashpost – versionslager och publicerings-API för dashboards

Lagret:
  serve                                tjänsten (127.0.0.1:7791, DASHPOST_LISTEN)
  publish <namn> <katalog> [--note T] [--dry-run]
                                       publicera en lokal katalog som ny version
  migrate                              gör om äldre publiceringar (vanliga kataloger) till versioner
  versions <namn>                      lista versioner
  rollback <namn> <version>            byt aktuell version
  pin|unpin <namn> <version>           skydda en version från gallring
  prune <namn>                         gallra nu
  regen                                bygg om dashboards.json
  Alla tar --root DIR (standard /var/www/dashpost/dashboard, DASHPOST_ROOT).

Installation:
  setup --origin https://example.com [--user dashpost] [--root-dir /var/www/dashpost/dashboard]
        [--prefix /opt/dashpost] <utkatalog>
                                       skriv systemd-, nginx- och webbfiler plus INSTALL.md (rör inte systemet)

Nycklar (~/.config/dashpost/keys, bara hashar):
  key new --name N --scope a[,b,prefix-*] [--mode data|full] [--days 1-365] [--out FIL]
                                       nyckeln skrivs EN gång till stdout (eller FIL, 600)
  key list
  key revoke <id>

Exit: 0 ok, 1 fel, 2 fel användning.";

fn take_opt(args: &mut Vec<String>, flag: &str) -> Result<Option<String>, String> {
    match args.iter().position(|a| a == flag) {
        None => Ok(None),
        Some(i) if i + 1 < args.len() => {
            let v = args.remove(i + 1);
            args.remove(i);
            Ok(Some(v))
        }
        Some(_) => Err(format!("{flag} kräver ett värde")),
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
            let origin = opt(&mut rest, "--origin")?.ok_or_else(|| use_err("setup kräver --origin https://…"))?;
            let o = dashpost::setup::Opts {
                origin,
                user: opt(&mut rest, "--user")?.unwrap_or_else(|| "dashpost".into()),
                root: opt(&mut rest, "--root-dir")?.unwrap_or_else(|| "/var/www/dashpost/dashboard".into()),
                prefix: opt(&mut rest, "--prefix")?.unwrap_or_else(|| "/opt/dashpost".into()),
            };
            let [out] = rest.as_slice() else { return Err(use_err("setup --origin URL [--user U] [--root-dir DIR] [--prefix DIR] <utkatalog>")) };
            let files = dashpost::setup::write(&o, Path::new(out)).map_err(e1)?;
            println!("Skrev {} filer till {out}. Läs {out}/INSTALL.md och kör stegen där (kräver sudo).", files.len());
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
            let by = take_opt(&mut rest, "--by").map_err(|e| use_err(&e))?.unwrap_or_else(|| "lokal".into());
            let [name, src] = rest.as_slice() else { return Err(use_err("publish <namn> <katalog>")) };
            if !cfg.root.is_dir() {
                return Err((1, format!("{}: finns inte", cfg.root.display())));
            }
            let how = Publish { kind: Kind::Full, dry_run, by: by.clone(), key: None, note };
            let (o, skipped) = st.publish_dir(name, Path::new(src), &how, now()).map_err(s)?;
            for f in skipped {
                eprintln!("dashpost: hoppade över dold fil {f}");
            }
            if !dry_run {
                audit(&cfg.audit, json!({"ip": "lokal", "action": "publish", "dashboard": name, "by": by, "kind": "Full",
                    "version": o.version, "files": o.files, "bytes": o.bytes, "unchanged": o.unchanged, "status": 200}));
            }
            let what = if o.dry_run { "Torrkörning ok" } else if o.unchanged { "Oförändrad" } else { "Publicerad" };
            println!("{what}: {name}@{} ({} filer, {} byte){}", o.version, o.files, o.bytes,
                if o.pruned.is_empty() { String::new() } else { format!(", gallrade {}", o.pruned.join(" ")) });
            Ok(())
        }
        ["migrate"] => {
            for (n, v) in st.migrate_all(now()).map_err(s)? {
                println!("Migrerad: {n} → {n}@{v}");
                audit(&cfg.audit, json!({"ip": "lokal", "action": "migrate", "dashboard": n, "version": v, "status": 200}));
            }
            Ok(())
        }
        ["versions", name] => {
            print_json(&st.index(name).map_err(s)?);
            Ok(())
        }
        ["rollback", name, id] => {
            st.set_current(name, id).map_err(s)?;
            audit(&cfg.audit, json!({"ip": "lokal", "action": "rollback", "dashboard": name, "version": id, "status": 200}));
            println!("Aktuell: {name}@{id}");
            Ok(())
        }
        [p @ ("pin" | "unpin"), name, id] => st.set_pinned(name, id, *p == "pin").map_err(s),
        ["prune", name] => {
            let r = st.prune(name).map_err(s)?;
            println!("Gallrade: {}", if r.is_empty() { "inga".into() } else { r.join(" ") });
            Ok(())
        }
        ["regen"] => st.regen_list().map_err(s),
        ["key", "new", ..] => {
            let mut rest: Vec<String> = args[2..].to_vec();
            let name = take_opt(&mut rest, "--name").map_err(|e| use_err(&e))?.ok_or_else(|| use_err("--name saknas"))?;
            let scope = take_opt(&mut rest, "--scope").map_err(|e| use_err(&e))?.ok_or_else(|| use_err("--scope saknas"))?;
            let mode = match take_opt(&mut rest, "--mode").map_err(|e| use_err(&e))?.as_deref() {
                None | Some("data") => Mode::Data,
                Some("full") => Mode::Full,
                Some(_) => return Err(use_err("--mode data|full")),
            };
            let days: i64 = take_opt(&mut rest, "--days").map_err(|e| use_err(&e))?.unwrap_or_else(|| "90".into())
                .parse().map_err(|_| use_err("--days: heltal"))?;
            let out = take_opt(&mut rest, "--out").map_err(|e| use_err(&e))?;
            if !rest.is_empty() {
                return Err(use_err(&format!("okänt: {}", rest.join(" "))));
            }
            let scopes = scope.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
            let mut keys = keys::load(&cfg.keys).map_err(e1)?;
            let mut rnd = |b: &mut [u8]| getrandom::getrandom(b).expect("slump");
            let (k, token) = keys::new_key(&name, scopes, mode, days, now(), &mut rnd).map_err(|e| use_err(&e))?;
            if keys.iter().any(|x| x.id == k.id) {
                return Err((1, "id-krock, försök igen".into()));
            }
            if let Some(out) = &out {
                use std::os::unix::fs::OpenOptionsExt;
                let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(out)
                    .map_err(|e| (1, format!("{out}: {e}")))?;
                writeln!(f, "{token}").map_err(|e| (1, e.to_string()))?;
            }
            keys.push(k.clone());
            keys::save(&cfg.keys, &keys).map_err(e1)?;
            audit(&cfg.audit, json!({"ip": "lokal", "action": "key_new", "key": k.id, "by": k.name, "scopes": k.scopes,
                "mode": k.mode, "expires": iso(k.expires), "status": 200}));
            eprintln!("Ny nyckel {} ({}), scope {}, läge {:?}, gäller till {}.", k.id, k.name, k.scopes.join(","), k.mode, iso(k.expires));
            match out {
                Some(o) => eprintln!("Nyckeln är skriven till {o} (600). Den visas inte igen."),
                None => {
                    eprintln!("Nyckeln visas bara nu. Spara den direkt där den ska användas:");
                    println!("{token}");
                }
            }
            Ok(())
        }
        ["key", "list"] => {
            let t = now();
            for k in keys::load(&cfg.keys).map_err(e1)? {
                let state = if k.revoked.is_some() { "återkallad" } else if k.expires <= t { "utgången" } else { "aktiv" };
                println!("{}  {:<10}  {:<24}  {:<5}  {:<30}  till {}", k.id, state, k.name,
                    format!("{:?}", k.mode).to_lowercase(), k.scopes.join(","), &iso(k.expires)[..10]);
            }
            Ok(())
        }
        ["key", "revoke", id] => {
            let mut keys = keys::load(&cfg.keys).map_err(e1)?;
            let k = keys.iter_mut().find(|k| k.id == *id).ok_or_else(|| (1, format!("{id}: ingen sådan nyckel")))?;
            k.revoked = Some(iso(now()));
            let name = k.name.clone();
            keys::save(&cfg.keys, &keys).map_err(e1)?;
            audit(&cfg.audit, json!({"ip": "lokal", "action": "key_revoke", "key": id, "by": name, "status": 200}));
            println!("Återkallad: {id} ({name}). Gäller direkt.");
            Ok(())
        }
        _ => Err(use_err("okänt kommando")),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err((code, msg)) = cli(args) {
        eprintln!("dashpost: {msg}");
        std::process::exit(code);
    }
}
