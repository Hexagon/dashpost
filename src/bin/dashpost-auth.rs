//! dashpost-auth: rootcard-inloggning för dashboards under /dashboard/. nginx frågar `check` (auth_request) före varje
//! skyddad fil; resten av tjänsten är inloggningssidan och dess API. Se ../../README.md.

use dashpost::core;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use core::{COOKIE, LoginError};
use rootcard::json::{Value, parse_json};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tower_http::services::ServeDir;

const BASE: &str = "/dashboard/_auth";
const NONCE_TTL: i64 = 300;
const MAX_NONCES: usize = 256;
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

struct Config {
    listen: String,
    /// Sajtens origin(s): bevisets mottagare och tillåtna Origin-huvuden.
    origins: Vec<String>,
    /// Värden där identiteter slås upp (och loggen hämtas först).
    host: String,
    realms: Vec<String>,
    allow_file: PathBuf,
    secret: Vec<u8>,
    web: PathBuf,
    session_secs: i64,
    /// `Secure` på kakan (av bara vid lokal test över http).
    secure: bool,
}

struct App {
    cfg: Config,
    nonces: Mutex<HashMap<String, i64>>,
    http: ureq::Agent,
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn env(name: &str, default: &str) -> String {
    std::env::var(name).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string())
}

fn list(v: &str) -> Vec<String> {
    v.split(',').map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| !s.is_empty()).collect()
}

fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
}

/// Läser hemligheten för kakorna, eller skapar en (32 slumpbyte, läsbar bara för ägaren). Byt filen för att logga
/// ut alla sessioner.
fn load_secret(path: &PathBuf) -> Result<Vec<u8>, String> {
    if let Ok(s) = std::fs::read(path) {
        if s.len() < 32 {
            return Err(format!("{}: för kort (minst 32 byte)", path.display()));
        }
        return Ok(s);
    }
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let mut s = vec![0u8; 32];
    getrandom::getrandom(&mut s).map_err(|e| e.to_string())?;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(&s).map_err(|e| e.to_string())?;
    eprintln!("dashpost-auth: ny hemlighet i {}", path.display());
    Ok(s)
}

fn config() -> Result<Config, String> {
    let conf = home_dir().join(".config/dashpost-auth");
    let days: i64 = env("DASHPOST_AUTH_DAYS", "30").parse().map_err(|_| "DASHPOST_AUTH_DAYS: inget heltal")?;
    let secret_file = PathBuf::from(env("DASHPOST_AUTH_SECRET_FILE", &conf.join("secret").to_string_lossy()));
    Ok(Config {
        listen: env("DASHPOST_AUTH_LISTEN", "127.0.0.1:7790"),
        origins: {
            let o = list(&env("DASHPOST_AUTH_ORIGINS", ""));
            if o.is_empty() {
                return Err("DASHPOST_AUTH_ORIGINS saknas (sajtens origin, t.ex. https://example.com)".into());
            }
            o
        },
        host: env("DASHPOST_AUTH_HOST", "https://rootcard.org").trim_end_matches('/').to_string(),
        realms: list(&env("DASHPOST_AUTH_REALMS", "global")),
        allow_file: PathBuf::from(env("DASHPOST_AUTH_ALLOW_FILE", &conf.join("allow").to_string_lossy())),
        secret: load_secret(&secret_file)?,
        web: PathBuf::from(env("DASHPOST_AUTH_WEB", "web")),
        session_secs: days * 86400,
        secure: env("DASHPOST_AUTH_INSECURE_COOKIE", "0") != "1",
    })
}

impl App {
    /// Läses vid varje anrop, så en ändring gäller direkt. Saknas filen släpps ingen in.
    fn allowed(&self, account: &str) -> bool {
        match std::fs::read_to_string(&self.cfg.allow_file) {
            Ok(t) => core::parse_allowlist(&t).iter().any(|a| a == account),
            Err(e) => {
                eprintln!("dashpost-auth: {}: {e}", self.cfg.allow_file.display());
                false
            }
        }
    }

    fn session(&self, headers: &HeaderMap) -> Option<String> {
        let account = cookie(headers, COOKIE).and_then(|t| core::check_token(&self.cfg.secret, &t, now()))?;
        self.allowed(&account).then_some(account)
    }

    fn fetch_log(&self, base: &str, account: &str) -> Result<Vec<Value>, LoginError> {
        if !base.starts_with("https://") {
            return Err(LoginError::Upstream(format!("{base}: bara https")));
        }
        let url = format!("{base}/v0/id/{account}/log");
        let up = |e: String| LoginError::Upstream(format!("{url}: {e}"));
        let mut res = self.http.get(&url).call().map_err(|e| up(e.to_string()))?;
        if res.status().as_u16() != 200 {
            return Err(up(format!("HTTP {}", res.status().as_u16())));
        }
        let bytes = res
            .body_mut()
            .with_config()
            .limit(MAX_LOG_BYTES)
            .read_to_vec()
            .map_err(|e| up(e.to_string()))?;
        let v = parse_json(&bytes).map_err(|e| up(e.code().to_string()))?;
        v.as_object()
            .and_then(|m| m.get("events"))
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| up("svar utan events".into()))
    }

    /// Den nyaste loggen för kontot: först från uppslagsvärden, sedan från hemmet som loggen anger, om det är ett
    /// annat. Båda verifieras här; inget svar litas på som det är.
    fn newest_log(&self, account: &str) -> Result<Vec<Value>, LoginError> {
        let t = now();
        let events = self.fetch_log(&self.cfg.host, account)?;
        let st = core::check_log(&events, account, &self.cfg.realms, t)?;
        let home = st.instance.as_ref().map(|i| i.home.url.trim_end_matches('/').to_string()).unwrap_or_default();
        if home == self.cfg.host {
            return Ok(events);
        }
        let events = self.fetch_log(&home, account)?;
        core::check_log(&events, account, &self.cfg.realms, t)?;
        Ok(events)
    }
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).find_map(|v| {
        v.split(';').find_map(|kv| {
            let (k, val) = kv.trim().split_once('=')?;
            (k == name).then(|| val.to_string())
        })
    })
}

fn session_cookie(app: &App, value: &str, max_age: i64) -> HeaderValue {
    let secure = if app.cfg.secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{COOKIE}={value}; Path=/dashboard; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}"
    ))
    .expect("kakan är ASCII")
}

fn no_store(mut r: Response) -> Response {
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn err(status: StatusCode, code: &str) -> Response {
    no_store((status, Json(json!({ "error": code }))).into_response())
}

/// För nginx auth_request: 204 med giltig session, annars 401.
async fn check(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let status = if app.session(&headers).is_some() { StatusCode::NO_CONTENT } else { StatusCode::UNAUTHORIZED };
    no_store(status.into_response())
}

async fn challenge(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    if !origin_ok(&app, &headers) {
        return err(StatusCode::FORBIDDEN, "bad_origin");
    }
    let mut b = [0u8; 32];
    if getrandom::getrandom(&mut b).is_err() {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "random");
    }
    let nonce = rootcard::encoding::base64url_encode(&b);
    let expires = now() + NONCE_TTL;
    {
        let mut open = app.nonces.lock().unwrap_or_else(|e| e.into_inner());
        let t = now();
        open.retain(|_, e| *e > t);
        if open.len() >= MAX_NONCES {
            return err(StatusCode::SERVICE_UNAVAILABLE, "busy");
        }
        open.insert(nonce.clone(), expires);
    }
    no_store(
        Json(json!({
            "nonce": nonce,
            "expires": expires,
            "host": app.cfg.host,
            "realms": app.cfg.realms,
            "login": core::LOGIN_NAME,
        }))
        .into_response(),
    )
}

/// POST från en webbläsare har alltid Origin; den måste vara sajtens egen.
fn origin_ok(app: &App, headers: &HeaderMap) -> bool {
    match headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        Some(o) => app.cfg.origins.iter().any(|x| x == o),
        None => false,
    }
}

#[derive(Deserialize)]
struct LoginBody {
    nonce: String,
    proof: String,
}

async fn login(State(app): State<Arc<App>>, headers: HeaderMap, Json(body): Json<LoginBody>) -> Response {
    if !origin_ok(&app, &headers) {
        return err(StatusCode::FORBIDDEN, "bad_origin");
    }
    // Noncen förbrukas oavsett utfall.
    let open = app.nonces.lock().unwrap_or_else(|e| e.into_inner()).remove(&body.nonce);
    if !open.is_some_and(|e| e > now()) {
        return err(StatusCode::UNAUTHORIZED, "bad_nonce");
    }
    let claim = match core::parse_claim(&body.proof) {
        Ok(c) => c,
        Err(_) => return err(StatusCode::UNAUTHORIZED, "invalid"),
    };
    // Allowlistan kontrolleras före alla nätanrop: okända konton får inte styra vad tjänsten hämtar.
    if !app.allowed(&claim.account) {
        eprintln!("dashpost-auth: nekad, kontot finns inte i allowlistan: {}", claim.account);
        return err(StatusCode::FORBIDDEN, "not_allowed");
    }
    let app2 = app.clone();
    let result = tokio::task::spawn_blocking(move || {
        let events = app2.newest_log(&claim.account)?;
        core::verify_login(&claim, &events, &body.nonce, &app2.cfg.origins, &app2.cfg.realms, now())
    })
    .await;
    match result {
        Ok(Ok(st)) => {
            eprintln!("dashpost-auth: inloggad: {} ({})", st.handle, st.account);
            let token = core::make_token(&app.cfg.secret, &st.account, now() + app.cfg.session_secs);
            let mut r = Json(json!({ "ok": true, "handle": st.handle })).into_response();
            r.headers_mut().insert(header::SET_COOKIE, session_cookie(&app, &token, app.cfg.session_secs));
            no_store(r)
        }
        Ok(Err(LoginError::Upstream(e))) => {
            eprintln!("dashpost-auth: {e}");
            err(StatusCode::BAD_GATEWAY, "upstream")
        }
        Ok(Err(LoginError::Invalid)) => err(StatusCode::UNAUTHORIZED, "invalid"),
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    }
}

async fn logout(State(app): State<Arc<App>>) -> Response {
    let mut r = (StatusCode::SEE_OTHER, [(header::LOCATION, format!("{BASE}/login?out=1"))]).into_response();
    r.headers_mut().insert(header::SET_COOKIE, session_cookie(&app, "", 0));
    no_store(r)
}

/// Inloggningssidan. Är man redan inloggad skickas man vidare direkt.
async fn login_page(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if app.session(&headers).is_some() && !q.contains_key("out") {
        let next = core::safe_next(q.get("next").map(String::as_str).unwrap_or("/dashboard/")).to_string();
        return no_store((StatusCode::SEE_OTHER, [(header::LOCATION, next)]).into_response());
    }
    let html = match tokio::fs::read(app.cfg.web.join("login.html")).await {
        Ok(h) => h,
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "no_page"),
    };
    let mut r = html.into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    // Lösenordet skrivs in här: bara egna skript, anrop bara till egen origin och https-värdar (rootcard-hemmet).
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self' https:; \
             worker-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
        ),
    );
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert("x-robots-tag", HeaderValue::from_static("noindex, nofollow"));
    no_store(r)
}

#[tokio::main]
async fn main() {
    let cfg = match config() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("dashpost-auth: {e}");
            std::process::exit(2);
        }
    };
    let http: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let static_dir = ServeDir::new(cfg.web.join("static"));
    let listen = cfg.listen.clone();
    eprintln!(
        "dashpost-auth: lyssnar på {listen}, origins {:?}, värd {}, allowlist {}",
        cfg.origins,
        cfg.host,
        cfg.allow_file.display()
    );
    let app = Arc::new(App { cfg, nonces: Mutex::new(HashMap::new()), http });
    let router = Router::new()
        .route(&format!("{BASE}/check"), get(check))
        .route(&format!("{BASE}/login"), get(login_page).post(login))
        .route(&format!("{BASE}/challenge"), post(challenge))
        .route(&format!("{BASE}/logout"), get(logout))
        .nest_service(&format!("{BASE}/static"), static_dir)
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
        .with_state(app);
    let listener = tokio::net::TcpListener::bind(&listen).await.unwrap_or_else(|e| {
        eprintln!("dashpost-auth: {listen}: {e}");
        std::process::exit(1);
    });
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .expect("servern");
}
