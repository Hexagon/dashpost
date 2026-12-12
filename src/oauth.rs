//! Inloggning med GitHub eller Google (OAuth 2.0, authorization code med PKCE och state), som alternativ till
//! rootcard. Det som inte rör nätet: adresser, PKCE och tolkning av användaren. Konton heter `github:<id>` och
//! `google:<sub>` i allowlistan (stabila id:n, inte namn eller e-post som kan bytas eller återanvändas).

use rootcard::encoding::base64url_encode;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    GitHub,
    Google,
}

impl Provider {
    pub const ALL: [Provider; 2] = [Provider::GitHub, Provider::Google];

    pub fn name(self) -> &'static str {
        match self {
            Provider::GitHub => "github",
            Provider::Google => "google",
        }
    }

    pub fn from_name(s: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.name() == s)
    }

    pub fn authorize_endpoint(self) -> &'static str {
        match self {
            Provider::GitHub => "https://github.com/login/oauth/authorize",
            Provider::Google => "https://accounts.google.com/o/oauth2/v2/auth",
        }
    }

    pub fn token_endpoint(self) -> &'static str {
        match self {
            Provider::GitHub => "https://github.com/login/oauth/access_token",
            Provider::Google => "https://oauth2.googleapis.com/token",
        }
    }

    pub fn user_endpoint(self) -> &'static str {
        match self {
            Provider::GitHub => "https://api.github.com/user",
            Provider::Google => "https://openidconnect.googleapis.com/v1/userinfo",
        }
    }
}

/// Procentkodning för query-parametrar (allt utom RFC 3986 unreserved).
pub fn enc(s: &str) -> String {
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

/// PKCE S256: `base64url(SHA-256(verifier))`.
pub fn pkce_challenge(verifier: &str) -> String {
    base64url_encode(&Sha256::digest(verifier.as_bytes()))
}

/// Adressen som webbläsaren skickas till hos leverantören.
pub fn authorize_url(p: Provider, client_id: &str, redirect_uri: &str, state: &str, verifier: &str) -> String {
    let mut q = vec![
        ("client_id", client_id.to_string()),
        ("redirect_uri", redirect_uri.to_string()),
        ("state", state.to_string()),
        ("code_challenge", pkce_challenge(verifier)),
        ("code_challenge_method", "S256".to_string()),
    ];
    match p {
        // Inget scope: den publika profilen (id, login) räcker.
        Provider::GitHub => q.push(("allow_signup", "false".into())),
        Provider::Google => {
            q.push(("response_type", "code".into()));
            q.push(("scope", "openid email".into()));
            q.push(("prompt", "select_account".into()));
        }
    }
    let qs: Vec<String> = q.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect();
    format!("{}?{}", p.authorize_endpoint(), qs.join("&"))
}

/// Inloggad användare: kontot för allowlistan och ett namn för loggen.
#[derive(Debug, PartialEq, Eq)]
pub struct Identity {
    pub account: String,
    pub display: String,
}

fn printable(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(100).collect()
}

/// Tolkar svaret från användar-endpointen. Id:t måste vara ett tal (GitHub) eller ett sub av a-z/0-9 (Google),
/// så att kontot aldrig innehåller `.` (sessionstoken) eller annat oväntat.
pub fn identity(p: Provider, user: &serde_json::Value) -> Result<Identity, String> {
    match p {
        Provider::GitHub => {
            let id = user.get("id").and_then(|v| v.as_u64()).ok_or("GitHub: inget numeriskt id")?;
            let login = user.get("login").and_then(|v| v.as_str()).unwrap_or("");
            Ok(Identity { account: format!("github:{id}"), display: format!("@{}", printable(login)) })
        }
        Provider::Google => {
            let sub = user.get("sub").and_then(|v| v.as_str()).ok_or("Google: inget sub")?;
            if sub.is_empty() || sub.len() > 255 || !sub.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return Err("Google: ogiltigt sub".into());
            }
            let verified = user.get("email_verified").and_then(|v| v.as_bool()).unwrap_or(false);
            let email = user.get("email").and_then(|v| v.as_str()).filter(|_| verified).unwrap_or("(ej verifierad e-post)");
            Ok(Identity { account: format!("google:{sub}"), display: printable(email) })
        }
    }
}

/// Plockar ut access_token ur svaret från token-endpointen.
pub fn access_token(resp: &serde_json::Value) -> Result<String, String> {
    if let Some(e) = resp.get("error").and_then(|v| v.as_str()) {
        return Err(format!("token: {}", printable(e)));
    }
    let t = resp.get("access_token").and_then(|v| v.as_str()).ok_or("token: inget access_token")?;
    if t.is_empty() || t.len() > 4096 || !t.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("token: ogiltigt access_token".into());
    }
    Ok(t.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pkce_rfc7636() {
        assert_eq!(pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn urls() {
        let u = authorize_url(Provider::Google, "cid", "https://ex.org/dashboard/_auth/oauth/google/callback", "st", "v");
        assert!(u.starts_with("https://accounts.google.com/o/oauth2/v2/auth?client_id=cid&"));
        assert!(u.contains("redirect_uri=https%3A%2F%2Fex.org%2Fdashboard%2F_auth%2Foauth%2Fgoogle%2Fcallback"));
        assert!(u.contains("scope=openid%20email") && u.contains("code_challenge_method=S256") && u.contains("state=st"));
        let g = authorize_url(Provider::GitHub, "c&x=1", "https://ex.org/cb", "s", "v");
        assert!(g.contains("client_id=c%26x%3D1") && !g.contains("scope="));
        assert_eq!(Provider::from_name("github"), Some(Provider::GitHub));
        assert_eq!(Provider::from_name("x"), None);
    }

    #[test]
    fn identities() {
        let gh = identity(Provider::GitHub, &json!({"id": 583231, "login": "octocat"})).unwrap();
        assert_eq!(gh, Identity { account: "github:583231".into(), display: "@octocat".into() });
        assert!(identity(Provider::GitHub, &json!({"id": "583231"})).is_err());
        assert!(identity(Provider::GitHub, &json!({"login": "x"})).is_err());
        let g = identity(Provider::Google, &json!({"sub": "1098", "email": "a@b.c", "email_verified": true})).unwrap();
        assert_eq!(g.account, "google:1098");
        assert_eq!(g.display, "a@b.c");
        let unverified = identity(Provider::Google, &json!({"sub": "1", "email": "a@b.c"})).unwrap();
        assert!(!unverified.display.contains('@'));
        for bad in ["", "a.b", "1 2", "x\n"] {
            assert!(identity(Provider::Google, &json!({"sub": bad})).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn tokens() {
        assert_eq!(access_token(&json!({"access_token": "gho_abc", "token_type": "bearer"})).unwrap(), "gho_abc");
        assert!(access_token(&json!({"error": "bad_verification_code"})).is_err());
        assert!(access_token(&json!({"access_token": "a b"})).is_err());
    }
}
