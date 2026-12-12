//! dashpost-auth: rootcard-inloggning för dashboards under /dashboard/. nginx frågar `check` (auth_request) före varje
//! skyddad fil; resten av tjänsten är inloggningssidan och dess API. Se ../../README.md.

use dashpost::core;
use dashpost::oauth::{self, Provider};

use axum::extract::{Path, Query, State};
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
/// Hur länge en påbörjad GitHub-/Google-inloggning gäller.
const OAUTH_TTL: i64 = 600;
const OAUTH_COOKIE: &str = "dash_oauth";
const MAX_OAUTH_BODY: u64 = 256 * 1024;

/// En OAuth-app hos GitHub eller Google.
struct OAuthClient {
    id: String,
    secret: String,
}

/// En påbörjad inloggning (nyckeln är `state`).
struct Pending {
    provider: Provider,
    verifier: String,
    next: String,
    expires: i64,
}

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
    /// Rootcard-inloggning på (standard) eller av.
    rootcard: bool,
    github: Option<OAuthClient>,
    google: Option<OAuthClient>,
}

struct App {
    cfg: Config,
    nonces: Mutex<HashMap<String, i64>>,
    oauth: Mutex<HashMap<String, Pending>>,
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
            return Err(format!("{}: too short (at least 32 bytes)", path.display()));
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
    eprintln!("dashpost-auth: new secret in {}", path.display());
    Ok(s)
}

/// `DASHPOST_AUTH_<P>_CLIENT_ID` och hemligheten i filen `DASHPOST_AUTH_<P>_CLIENT_SECRET_FILE` (aldrig i miljön,
/// så att den inte syns i `systemctl show`). Båda eller ingen.
fn oauth_client(p: &str) -> Result<Option<OAuthClient>, String> {
    let id = env(&format!("DASHPOST_AUTH_{p}_CLIENT_ID"), "");
    let file = env(&format!("DASHPOST_AUTH_{p}_CLIENT_SECRET_FILE"), "");
    match (id.is_empty(), file.is_empty()) {
        (true, true) => Ok(None),
        (false, false) => {
            let secret = std::fs::read_to_string(&file).map_err(|e| format!("{file}: {e}"))?.trim().to_string();
            if secret.is_empty() {
                return Err(format!("{file}: empty"));
            }
            Ok(Some(OAuthClient { id, secret }))
        }
        _ => Err(format!("DASHPOST_AUTH_{p}_CLIENT_ID and DASHPOST_AUTH_{p}_CLIENT_SECRET_FILE must be set together")),
    }
}

fn config() -> Result<Config, String> {
    let conf = home_dir().join(".config/dashpost-auth");
    let days: i64 = env("DASHPOST_AUTH_DAYS", "30").parse().map_err(|_| "DASHPOST_AUTH_DAYS: not an integer")?;
    let secret_file = PathBuf::from(env("DASHPOST_AUTH_SECRET_FILE", &conf.join("secret").to_string_lossy()));
    Ok(Config {
        listen: env("DASHPOST_AUTH_LISTEN", "127.0.0.1:7790"),
        origins: {
            let o = list(&env("DASHPOST_AUTH_ORIGINS", ""));
            if o.is_empty() {
                return Err("DASHPOST_AUTH_ORIGINS is missing (the site's origin, e.g. https://example.com)".into());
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
        rootcard: env("DASHPOST_AUTH_ROOTCARD", "1") != "0",
        github: oauth_client("GITHUB")?,
        google: oauth_client("GOOGLE")?,
    })
    .and_then(|c: Config| {
        if !c.rootcard && c.github.is_none() && c.google.is_none() {
            return Err("no login method: rootcard is off and neither GitHub nor Google is configured".into());
        }
        Ok(c)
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
            return Err(LoginError::Upstream(format!("{base}: https only")));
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
            .ok_or_else(|| up("response without events".into()))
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
    .expect("the cookie is ASCII")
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
    if !app.cfg.rootcard {
        return err(StatusCode::NOT_FOUND, "disabled");
    }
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
    if !app.cfg.rootcard {
        return err(StatusCode::NOT_FOUND, "disabled");
    }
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
        eprintln!("dashpost-auth: denied, account not in the allowlist: {}", claim.account);
        // Kontot skickas med, så att personen kan ge det till den som sköter allowlistan.
        return no_store((StatusCode::FORBIDDEN, Json(json!({ "error": "not_allowed", "account": claim.account }))).into_response());
    }
    let app2 = app.clone();
    let result = tokio::task::spawn_blocking(move || {
        let events = app2.newest_log(&claim.account)?;
        core::verify_login(&claim, &events, &body.nonce, &app2.cfg.origins, &app2.cfg.realms, now())
    })
    .await;
    match result {
        Ok(Ok(st)) => {
            eprintln!("dashpost-auth: logged in: {} ({})", st.handle, st.account);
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
    let html = match tokio::fs::read_to_string(app.cfg.web.join("login.html")).await {
        Ok(h) => h,
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "no_page"),
    };
    // Vilka inloggningssätt som visas (login.js läser metataggen).
    let mut ways: Vec<&str> = Vec::new();
    if app.cfg.github.is_some() {
        ways.push("github");
    }
    if app.cfg.google.is_some() {
        ways.push("google");
    }
    if app.cfg.rootcard {
        ways.push("rootcard");
    }
    let html = html.replace(
        r#"<meta name="dash-login" content="rootcard">"#,
        &format!(r#"<meta name="dash-login" content="{}">"#, ways.join(",")),
    );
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

impl App {
    fn client(&self, p: Provider) -> Option<&OAuthClient> {
        match p {
            Provider::GitHub => self.cfg.github.as_ref(),
            Provider::Google => self.cfg.google.as_ref(),
        }
    }

    /// Callback-adressen som registreras hos leverantören: `<första origin>/dashboard/_auth/oauth/<p>/callback`.
    fn redirect_uri(&self, p: Provider) -> String {
        format!("{}{BASE}/oauth/{}/callback", self.cfg.origins[0], p.name())
    }

    fn oauth_cookie(&self, value: &str, max_age: i64) -> HeaderValue {
        let secure = if self.cfg.secure { "; Secure" } else { "" };
        HeaderValue::from_str(&format!(
            "{OAUTH_COOKIE}={value}; Path={BASE}/oauth; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}"
        ))
        .expect("the cookie is ASCII")
    }

    /// Byter koden mot en token och hämtar användaren (blockerande, körs i spawn_blocking).
    fn oauth_identity(&self, p: Provider, code: &str, verifier: &str) -> Result<oauth::Identity, String> {
        let c = self.client(p).ok_or("not configured")?;
        let redirect = self.redirect_uri(p);
        let read = |mut res: ureq::http::Response<ureq::Body>, what: &str| -> Result<serde_json::Value, String> {
            let status = res.status().as_u16();
            let body = res
                .body_mut()
                .with_config()
                .limit(MAX_OAUTH_BODY)
                .read_to_vec()
                .map_err(|e| format!("{what}: {e}"))?;
            if status != 200 {
                return Err(format!("{what}: HTTP {status}"));
            }
            serde_json::from_slice(&body).map_err(|e| format!("{what}: {e}"))
        };
        let res = self
            .http
            .post(p.token_endpoint())
            .header("Accept", "application/json")
            .send_form([
                ("client_id", c.id.as_str()),
                ("client_secret", c.secret.as_str()),
                ("code", code),
                ("redirect_uri", redirect.as_str()),
                ("grant_type", "authorization_code"),
                ("code_verifier", verifier),
            ])
            .map_err(|e| format!("token: {e}"))?;
        let token = oauth::access_token(&read(res, "token")?)?;
        let res = self
            .http
            .get(p.user_endpoint())
            .header("Authorization", &format!("Bearer {token}"))
            .header("Accept", "application/json")
            .header("User-Agent", "dashpost-auth")
            .call()
            .map_err(|e| format!("user: {e}"))?;
        oauth::identity(p, &read(res, "user")?)
    }
}

fn random_b64(n: usize) -> Option<String> {
    let mut b = vec![0u8; n];
    getrandom::getrandom(&mut b).ok()?;
    Some(rootcard::encoding::base64url_encode(&b))
}

/// Tillbaka till inloggningssidan med en felkod (och kontot vid not_allowed). `next` sist, som nginx gör.
fn back_to_login(error: &str, account: Option<&str>, next: &str) -> Response {
    let account = account.map(|a| format!("&account={}", oauth::enc(a))).unwrap_or_default();
    no_store(
        (StatusCode::SEE_OTHER, [(header::LOCATION, format!("{BASE}/login?error={error}{account}&next={next}"))]).into_response(),
    )
}

/// Startar inloggning hos GitHub/Google: state och PKCE sparas här, state binds till webbläsaren med en kaka.
async fn oauth_start(
    State(app): State<Arc<App>>,
    Path(provider): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some(p) = Provider::from_name(&provider).filter(|p| app.client(*p).is_some()) else {
        return err(StatusCode::NOT_FOUND, "unknown_provider");
    };
    let next = core::safe_next(q.get("next").map(String::as_str).unwrap_or("/dashboard/")).to_string();
    let (Some(state), Some(verifier)) = (random_b64(32), random_b64(32)) else {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "random");
    };
    {
        let mut open = app.oauth.lock().unwrap_or_else(|e| e.into_inner());
        let t = now();
        open.retain(|_, e| e.expires > t);
        if open.len() >= MAX_NONCES {
            return err(StatusCode::SERVICE_UNAVAILABLE, "busy");
        }
        open.insert(state.clone(), Pending { provider: p, verifier: verifier.clone(), next, expires: t + OAUTH_TTL });
    }
    let c = app.client(p).expect("checked above");
    let url = oauth::authorize_url(p, &c.id, &app.redirect_uri(p), &state, &verifier);
    let mut r = (StatusCode::SEE_OTHER, [(header::LOCATION, url)]).into_response();
    r.headers_mut().insert(header::SET_COOKIE, app.oauth_cookie(&state, OAUTH_TTL));
    no_store(r)
}

/// Tillbaka från GitHub/Google. state måste finnas här (används en gång) och stämma med kakan.
async fn oauth_callback(
    State(app): State<Arc<App>>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some(p) = Provider::from_name(&provider).filter(|p| app.client(*p).is_some()) else {
        return err(StatusCode::NOT_FOUND, "unknown_provider");
    };
    let state = q.get("state").cloned().unwrap_or_default();
    let pending = app.oauth.lock().unwrap_or_else(|e| e.into_inner()).remove(&state);
    let bound = cookie(&headers, OAUTH_COOKIE).is_some_and(|c| !state.is_empty() && c == state);
    let Some(pend) = pending.filter(|e| bound && e.provider == p && e.expires > now()) else {
        return back_to_login("state", None, "/dashboard/");
    };
    let clear = app.oauth_cookie("", 0);
    let fail_for = |code: &str, account: Option<&str>| {
        let mut r = back_to_login(code, account, &pend.next);
        r.headers_mut().insert(header::SET_COOKIE, clear.clone());
        r
    };
    let fail = |code: &str| fail_for(code, None);
    if q.contains_key("error") {
        return fail("cancelled");
    }
    let Some(code) = q.get("code").filter(|c| !c.is_empty() && c.len() <= 2048).cloned() else {
        return fail("state");
    };
    let app2 = app.clone();
    let verifier = pend.verifier.clone();
    let who = match tokio::task::spawn_blocking(move || app2.oauth_identity(p, &code, &verifier)).await {
        Ok(Ok(w)) => w,
        Ok(Err(e)) => {
            eprintln!("dashpost-auth: {}: {e}", p.name());
            return fail("upstream");
        }
        Err(_) => return fail("upstream"),
    };
    if !app.allowed(&who.account) {
        eprintln!("dashpost-auth: denied, account not in the allowlist: {} ({})", who.account, who.display);
        return fail_for("not_allowed", Some(&who.account));
    }
    eprintln!("dashpost-auth: logged in: {} ({})", who.display, who.account);
    let token = core::make_token(&app.cfg.secret, &who.account, now() + app.cfg.session_secs);
    let mut r = no_store((StatusCode::SEE_OTHER, [(header::LOCATION, pend.next.clone())]).into_response());
    r.headers_mut().append(header::SET_COOKIE, session_cookie(&app, &token, app.cfg.session_secs));
    r.headers_mut().append(header::SET_COOKIE, clear);
    r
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
        "dashpost-auth: listening on {listen}, origins {:?}, host {}, allowlist {}",
        cfg.origins,
        cfg.host,
        cfg.allow_file.display()
    );
    let ways: Vec<&str> = [("rootcard", cfg.rootcard), ("github", cfg.github.is_some()), ("google", cfg.google.is_some())]
        .into_iter()
        .filter_map(|(n, on)| on.then_some(n))
        .collect();
    eprintln!("dashpost-auth: login with {}", ways.join(", "));
    let app = Arc::new(App { cfg, nonces: Mutex::new(HashMap::new()), oauth: Mutex::new(HashMap::new()), http });
    let router = Router::new()
        .route(&format!("{BASE}/check"), get(check))
        .route(&format!("{BASE}/login"), get(login_page).post(login))
        .route(&format!("{BASE}/challenge"), post(challenge))
        .route(&format!("{BASE}/logout"), get(logout))
        .route(&format!("{BASE}/oauth/{{provider}}/start"), get(oauth_start))
        .route(&format!("{BASE}/oauth/{{provider}}/callback"), get(oauth_callback))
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
