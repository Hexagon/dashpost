//! API-nycklar för dash-publish. Nyckeln visas en gång när den skapas; på disk finns bara en SHA-256-hash.
//!
//! Format: `dpk_<id>_<hemlighet>`, där id är 10 hextecken (inte hemligt, syns i loggar och listor) och hemligheten
//! 32 slumpbyte i base64url (43 tecken). Hemligheten har 256 bitars entropi, så en snabb hash räcker (ingen
//! lösenordshash behövs). Jämförelsen görs i konstant tid.
//!
//! Nyckelfilen har en JSON-post per rad och läses om vid varje anrop: en återkallad nyckel slutar gälla direkt.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

pub const PREFIX: &str = "dpk_";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Får publicera hela dashboarden (HTML, JS, CSS …).
    Full,
    /// Får bara ändra `data/` (json, csv, tsv, txt) och `updated` i dashboard.json; resten tas från aktuell version.
    Data,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Key {
    pub id: String,
    /// Vem/vad som använder nyckeln, t.ex. `sales-routine`.
    pub name: String,
    /// Dashboard-namn, `prefix-*` eller `*`.
    pub scopes: Vec<String>,
    pub mode: Mode,
    /// Hex(SHA-256) av id och hemlighet.
    pub hash: String,
    pub created: String,
    /// Unix-tid då nyckeln slutar gälla.
    pub expires: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked: Option<String>,
    /// Kontot som skapade nyckeln på webben (None för nycklar från kommandoraden).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AuthError {
    /// Fel format, okänt id eller fel hemlighet (skiljs inte åt utåt).
    Invalid,
    Expired,
    Revoked,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn hash(id: &str, secret: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"dash-publish-key-v1\0");
    h.update(id.as_bytes());
    h.update(b"\0");
    h.update(secret.as_bytes());
    hex(&h.finalize())
}

/// Jämför två strängar utan att tiden beror på var de skiljer sig.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut d = 0u8;
    for (x, y) in a.iter().zip(b) {
        d |= x ^ y;
    }
    std::hint::black_box(d) == 0
}

/// (id, hemlighet) ur en nyckel med rätt format, annars None.
pub fn parse_token(t: &str) -> Option<(&str, &str)> {
    let rest = t.strip_prefix(PREFIX)?;
    let (id, secret) = rest.split_once('_')?;
    let id_ok = id.len() == 10 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    let secret_ok = secret.len() == 43 && secret.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    (id_ok && secret_ok).then_some((id, secret))
}

pub fn valid_key_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 40
        && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !n.starts_with('-')
}

pub fn valid_scope(s: &str) -> bool {
    s == "*" || crate::store::valid_name(s) || s.strip_suffix("-*").is_some_and(crate::store::valid_name)
}

impl Key {
    pub fn allows(&self, dashboard: &str) -> bool {
        self.scopes.iter().any(|s| {
            s == "*" || s == dashboard || s.strip_suffix('*').is_some_and(|p| p.ends_with('-') && dashboard.starts_with(p))
        })
    }
}

/// Skapar en ny nyckel. Returnerar posten (för nyckelfilen) och nyckeln i klartext (visas en gång).
pub fn new_key(
    name: &str,
    scopes: Vec<String>,
    mode: Mode,
    days: i64,
    now: i64,
    random: &mut dyn FnMut(&mut [u8]),
) -> Result<(Key, String), String> {
    if !valid_key_name(name) {
        return Err("the name may only contain a-z, 0-9 and - (at most 40 characters)".into());
    }
    if scopes.is_empty() || !scopes.iter().all(|s| valid_scope(s)) {
        return Err("scope: dashboard names, prefix-* or *".into());
    }
    if !(1..=365).contains(&days) {
        return Err("the lifetime must be 1–365 days".into());
    }
    let mut idb = [0u8; 5];
    let mut sb = [0u8; 32];
    random(&mut idb);
    random(&mut sb);
    let id = hex(&idb);
    let secret = rootcard::encoding::base64url_encode(&sb);
    let token = format!("{PREFIX}{id}_{secret}");
    debug_assert!(parse_token(&token).is_some());
    let key = Key {
        hash: hash(&id, &secret),
        id,
        name: name.into(),
        scopes,
        mode,
        created: crate::iso(now),
        expires: now + days * 86_400,
        revoked: None,
        owner: None,
    };
    Ok((key, token))
}

/// Kontrollerar en nyckel mot listan. Okänt id räknas en hash ändå, så att tiden inte avslöjar vilka id som finns.
pub fn verify<'a>(keys: &'a [Key], token: &str, now: i64) -> Result<&'a Key, AuthError> {
    let (id, secret) = parse_token(token).ok_or(AuthError::Invalid)?;
    let computed = hash(id, secret);
    let Some(k) = keys.iter().find(|k| k.id == id) else {
        let _ = ct_eq(computed.as_bytes(), &[b'0'; 64]);
        return Err(AuthError::Invalid);
    };
    if !ct_eq(computed.as_bytes(), k.hash.as_bytes()) {
        return Err(AuthError::Invalid);
    }
    if k.revoked.is_some() {
        return Err(AuthError::Revoked);
    }
    if k.expires <= now {
        return Err(AuthError::Expired);
    }
    Ok(k)
}

pub fn load(path: &Path) -> Result<Vec<Key>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| serde_json::from_str(l).map_err(|e| format!("{} rad {}: {e}", path.display(), i + 1)))
        .collect()
}

/// Skriver nyckelfilen atomiskt med rättigheterna 600.
pub fn save(path: &Path, keys: &[Key]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path.parent().ok_or("the key file has no directory")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = dir.join(".keys.tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    for k in keys {
        let line = serde_json::to_string(k).map_err(|e| e.to_string())?;
        writeln!(f, "{line}").map_err(|e| e.to_string())?;
    }
    f.sync_all().map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rng() -> impl FnMut(&mut [u8]) {
        let mut n = 0u8;
        move |b: &mut [u8]| {
            for x in b {
                n = n.wrapping_mul(31).wrapping_add(7);
                *x = n;
            }
        }
    }

    #[test]
    fn create_and_verify() {
        let mut r = rng();
        let (k, t) = new_key("sales-routine", vec!["sales".into()], Mode::Data, 30, 1000, &mut r).unwrap();
        assert!(parse_token(&t).is_some());
        assert!(!serde_json::to_string(&k).unwrap().contains(&t[15..]), "hemligheten hamnar inte i posten");
        let keys = vec![k.clone()];
        assert_eq!(verify(&keys, &t, 2000).unwrap().id, k.id);
        // Utgången, återkallad, ändrad, okänd, skräp.
        assert_eq!(verify(&keys, &t, 1000 + 30 * 86_400).unwrap_err(), AuthError::Expired);
        let mut rk = k.clone();
        rk.revoked = Some("x".into());
        assert_eq!(verify(&[rk], &t, 2000).unwrap_err(), AuthError::Revoked);
        let mut bad = t.clone().into_bytes();
        let last = bad.len() - 1;
        bad[last] = if bad[last] == b'A' { b'B' } else { b'A' };
        assert_eq!(verify(&keys, std::str::from_utf8(&bad).unwrap(), 2000).unwrap_err(), AuthError::Invalid);
        assert_eq!(verify(&[], &t, 2000).unwrap_err(), AuthError::Invalid);
        assert_eq!(verify(&keys, "Bearer x", 2000).unwrap_err(), AuthError::Invalid);
        assert_eq!(verify(&keys, &t[..t.len() - 1], 2000).unwrap_err(), AuthError::Invalid);
    }

    #[test]
    fn scopes() {
        let mut r = rng();
        let (k, _) =
            new_key("x", vec!["sales".into(), "test-*".into()], Mode::Full, 1, 0, &mut r).unwrap();
        assert!(k.allows("sales"));
        assert!(k.allows("test-a"));
        assert!(!k.allows("test"));
        assert!(!k.allows("sales2"));
        assert!(!k.allows("ops"));
        let (all, _) = new_key("y", vec!["*".into()], Mode::Full, 1, 0, &mut r).unwrap();
        assert!(all.allows("ops"));
        assert!(new_key("y", vec!["../x".into()], Mode::Full, 1, 0, &mut r).is_err());
        assert!(new_key("y", vec!["a*".into()], Mode::Full, 1, 0, &mut r).is_err());
        assert!(new_key("y", vec![], Mode::Full, 1, 0, &mut r).is_err());
        assert!(new_key("Y", vec!["a".into()], Mode::Full, 1, 0, &mut r).is_err());
        assert!(new_key("y", vec!["a".into()], Mode::Full, 400, 0, &mut r).is_err());
    }

    #[test]
    fn constant_time_eq() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
    }
}
