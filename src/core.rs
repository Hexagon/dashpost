//! Det som inte rör nätet: sessionstoken, allowlist, inloggningspåståendet och bevisverifieringen.

use hmac::{Hmac, Mac};
use rootcard::encoding::{base64url_decode, base64url_encode};
use rootcard::json::{Map, Value, parse_json};
use rootcard::log::{LogState, VerifyOptions, verify_log};
use rootcard::proof::{statement_challenge, verify_proof};
use sha2::Sha256;

/// Kakans namn.
pub const COOKIE: &str = "dash_session";
/// `login` i påståendet som beviset signerar (samma i web/static/login.js).
pub const LOGIN_NAME: &str = "dashpost";

type HmacSha256 = Hmac<Sha256>;

fn mac(secret: &[u8], payload: &str) -> HmacSha256 {
    let mut m = HmacSha256::new_from_slice(secret).expect("hmac accepts keys of any length");
    m.update(payload.as_bytes());
    m
}

/// `v1.<konto>.<utgång>.<hmac>`; konto-id:n är base32 utan punkter.
pub fn make_token(secret: &[u8], account: &str, expires: i64) -> String {
    let payload = format!("v1.{account}.{expires}");
    let sig = base64url_encode(&mac(secret, &payload).finalize().into_bytes());
    format!("{payload}.{sig}")
}

/// Kontot bakom en giltig, ej utgången token.
pub fn check_token(secret: &[u8], token: &str, now: i64) -> Option<String> {
    let mut parts = token.split('.');
    let (v, account, expires, sig) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || v != "v1" || account.is_empty() {
        return None;
    }
    let sig = base64url_decode(sig).ok()?;
    mac(secret, &format!("v1.{account}.{expires}")).verify_slice(&sig).ok()?;
    let expires: i64 = expires.parse().ok()?;
    (expires > now).then(|| account.to_string())
}

/// Allowlist: ett konto-id per rad, `#` inleder kommentar.
pub fn parse_allowlist(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn login_statement(nonce: &str) -> Value {
    Map::new().with("login", LOGIN_NAME).with("nonce", nonce).into()
}

#[derive(Debug, PartialEq, Eq)]
pub enum LoginError {
    /// Fel bevis, fel mottagare, okänd nonce o.d.
    Invalid,
    /// Kunde inte hämta eller verifiera loggen hos hemmet.
    Upstream(String),
}

/// Ett inskickat bevis, tolkat men ännu inte verifierat.
pub struct Claim {
    pub proof: Value,
    pub account: String,
    pub recipient: String,
}

/// Läser beviset (kanonisk JSON) och plockar ut konto och mottagare. Kräver ett kontobevis (`by: account`):
/// rotbevis kommer från nyckelverktyget, inte från en inloggning med lösenord.
pub fn parse_claim(proof: &str) -> Result<Claim, LoginError> {
    let proof = parse_json(proof.as_bytes()).map_err(|_| LoginError::Invalid)?;
    let m = proof.as_object().ok_or(LoginError::Invalid)?;
    if m.get("by").and_then(Value::as_str) != Some("account") {
        return Err(LoginError::Invalid);
    }
    let account = m.get("account").and_then(Value::as_str).ok_or(LoginError::Invalid)?.to_string();
    let recipient = m.get("recipient").and_then(Value::as_str).ok_or(LoginError::Invalid)?.to_string();
    Ok(Claim { proof, account, recipient })
}

/// Verifierar en logg som hämtats för `account`. Kräver att den hör till kontot och har en aktuell instans.
pub fn check_log(events: &[Value], account: &str, realms: &[String], now: i64) -> Result<LogState, LoginError> {
    let st = verify_log(events, &VerifyOptions::new(realms.iter().cloned()).at(now))
        .map_err(|e| LoginError::Upstream(format!("the log does not verify: {}", e.code())))?;
    if st.account != account {
        return Err(LoginError::Upstream("the log belongs to another account".into()));
    }
    if st.retired || st.instance.is_none() {
        return Err(LoginError::Invalid);
    }
    Ok(st)
}

/// Slutkontrollen: beviset är signerat av kontots aktuella instans enligt `events` (den nyaste loggen, från hemmet),
/// för påståendet med `nonce`, till en av `origins`.
pub fn verify_login(
    claim: &Claim,
    events: &[Value],
    nonce: &str,
    origins: &[String],
    realms: &[String],
    now: i64,
) -> Result<LogState, LoginError> {
    if !origins.contains(&claim.recipient) {
        return Err(LoginError::Invalid);
    }
    let challenge = statement_challenge(&login_statement(nonce)).map_err(|_| LoginError::Invalid)?;
    let st = verify_proof(
        &claim.proof,
        events,
        &challenge,
        &claim.recipient,
        &VerifyOptions::new(realms.iter().cloned()).at(now),
    )
    .map_err(|_| LoginError::Invalid)?;
    if st.account != claim.account {
        return Err(LoginError::Invalid);
    }
    Ok(st)
}

/// `next` efter inloggning: bara sökvägar under /dashboard/, aldrig en annan värd.
pub fn safe_next(next: &str) -> &str {
    let ok = next.starts_with("/dashboard/")
        && !next.contains("//")
        && !next.contains('\\')
        && next.bytes().all(|b| (0x21..0x7f).contains(&b));
    if ok { next } else { "/dashboard/" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rootcard::account::register;
    use rootcard::keys::{KeyType, parse_key};
    use rootcard::log::Home;
    use rootcard::proof::{ProofBy, prove};
    use rootcard::testing::TestRandom;
    use rootcard::vault::{Kdf, Secret, unlock_vault};
    use rootcard_host::store::{IdentityStore, MemoryChallengeStore, MemoryIdentityStore, MemorySessionStore};
    use rootcard_host::{Host, HostConfig, RealmConfig, UsernamePolicy};
    use zeroize::Zeroizing;

    const URL: &str = "https://rootcard.example";
    const ORIGIN: &str = "https://dash.example";
    const PW: &str = "correct horse battery staple";
    type H = Host<MemoryIdentityStore, MemoryChallengeStore, MemorySessionStore>;

    fn now() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
    }
    fn get<'a>(v: &'a Value, k: &str) -> &'a Value {
        v.as_object().unwrap().get(k).unwrap()
    }
    fn realms() -> Vec<String> {
        vec!["global".into()]
    }

    fn host() -> H {
        let config = HostConfig {
            key_seed: Zeroizing::new([9; 32]),
            retired_keys: Vec::new(),
            urls: vec![URL.into()],
            realms: vec![RealmConfig { realm: "global".into(), policy: UsernamePolicy::DEFAULT }],
            peers: Vec::new(),
        };
        Host::new(config, MemoryIdentityStore::new(), MemoryChallengeStore::new(), MemorySessionStore::new())
    }

    /// Registrerar en identitet hos `h` och returnerar (konto, loggen, kontonyckelns frö).
    fn identity(h: &H, name: &str, seed: &[u8]) -> (String, Vec<Value>, [u8; 32]) {
        let desc = h.descriptor();
        let home = Home { key: parse_key(get(&desc, "key").as_str().unwrap(), KeyType::Ed25519).unwrap(), url: URL.into() };
        let mut rng = TestRandom::new(seed);
        let rk = rng.bytes::<32>();
        let mut random = |x: &mut [u8]| rng.fill(x);
        let reg = register(&rk, "global", name, PW, "Password", &home, now(), Kdf::MIN, &mut random).unwrap();
        let mut body = Map::new();
        body.insert("log", Value::Array(reg.log));
        body.insert("vault", reg.vault);
        body.insert("public", reg.public);
        h.register(&Value::Object(body), now()).unwrap();
        let events = get(&h.log(&reg.account, 0).unwrap(), "events").as_array().unwrap().clone();
        let st = verify_log(&events, &VerifyOptions::new(["global"])).unwrap();
        let stored = h.store.load(&reg.account).unwrap().unwrap();
        let lock = get(&h.locks(&reg.account).unwrap(), "locks").as_array().unwrap()[0].clone();
        let lock = get(&lock, "id").as_str().unwrap().to_string();
        let u = unlock_vault(stored.vault.as_ref().unwrap(), &st, &Secret::Password { lock: &lock, password: PW }).unwrap();
        (reg.account, events, *u.contents.account_seed)
    }

    fn proof(events: &[Value], seed: &[u8; 32], nonce: &str, recipient: &str) -> String {
        let st = verify_log(events, &VerifyOptions::new(["global"])).unwrap();
        let ch = statement_challenge(&login_statement(nonce)).unwrap();
        String::from_utf8(rootcard::canonical(&prove(&st, ProofBy::Account, seed, &ch, recipient).unwrap())).unwrap()
    }

    #[test]
    fn token_roundtrip_and_tamper() {
        let s = b"hemligt";
        let t = make_token(s, "ABC", 100);
        assert_eq!(check_token(s, &t, 99).as_deref(), Some("ABC"));
        assert_eq!(check_token(s, &t, 100), None, "expired");
        assert_eq!(check_token(b"annat", &t, 1), None, "fel nyckel");
        assert_eq!(check_token(s, &t.replace("ABC", "ABD"), 1), None, "ändrat konto");
        assert_eq!(check_token(s, &t.replace(".100.", ".999."), 1), None, "förlängd");
        assert_eq!(check_token(s, "skräp", 1), None);
    }

    #[test]
    fn allowlist_and_next() {
        assert_eq!(parse_allowlist("# x\nAAA # alice\n\n  BBB\n"), vec!["AAA", "BBB"]);
        // Konton från GitHub/Google (oauth.rs) fungerar i token och allowlist.
        assert_eq!(parse_allowlist("github:583231 # @octocat\ngoogle:1098\n"), vec!["github:583231", "google:1098"]);
        let t = make_token(b"0123456789abcdef0123456789abcdef", "github:583231", 2_000_000_000);
        assert_eq!(check_token(b"0123456789abcdef0123456789abcdef", &t, 1).as_deref(), Some("github:583231"));
        assert_eq!(safe_next("/dashboard/sales/?region=global"), "/dashboard/sales/?region=global");
        assert_eq!(safe_next("//evil.example/dashboard/"), "/dashboard/");
        assert_eq!(safe_next("https://evil.example/"), "/dashboard/");
        assert_eq!(safe_next("/dashboard//evil.example"), "/dashboard/");
        assert_eq!(safe_next("/annat/"), "/dashboard/");
    }

    #[test]
    fn proof_login() {
        let h = host();
        let (account, events, seed) = identity(&h, "Astra", b"astra");
        let (other, other_events, other_seed) = identity(&h, "Bert", b"bert");
        let origins = vec![ORIGIN.to_string()];
        let ok = |p: &str, ev: &[Value], nonce: &str| {
            let c = parse_claim(p)?;
            check_log(ev, &c.account, &realms(), now())?;
            verify_login(&c, ev, nonce, &origins, &realms(), now())
        };

        let p = proof(&events, &seed, "n1", ORIGIN);
        assert_eq!(ok(&p, &events, "n1").unwrap().account, account);
        // Annan nonce än den beviset gjordes för.
        assert_eq!(ok(&p, &events, "n2").unwrap_err(), LoginError::Invalid);
        // Annan mottagare (nätfiske via en annan sajt).
        let p2 = proof(&events, &seed, "n1", "https://evil.example");
        assert_eq!(ok(&p2, &events, "n1").unwrap_err(), LoginError::Invalid);
        // Ett bevis från en annan identitet godtas inte mot kontots logg (verifieringen sker mot loggen för det
        // konto som står i allowlistan, inte mot en logg som klienten väljer).
        let bert = proof(&other_events, &other_seed, "n1", ORIGIN);
        let c = parse_claim(&bert).unwrap();
        assert_eq!(c.account, other);
        assert!(verify_login(&c, &events, "n1", &origins, &realms(), now()).is_err());
        // En annan identitets logg duger inte för kontot.
        assert!(check_log(&other_events, &account, &realms(), now()).is_err());
    }
}

#[cfg(test)]
mod cross {
    /// Samma påstående som login.js signerar ger samma utmaning (räknat med rootcards JS-paket).
    #[test]
    fn challenge_matches_js() {
        let ch = rootcard::proof::statement_challenge(&super::login_statement("n1")).unwrap();
        assert_eq!(rootcard::encoding::base64url_encode(&ch), "GvGPlulguFtqceBol8H1rLwDMVOMrfu-Ik9lyME0Y2w");
    }
}
