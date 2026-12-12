// Inloggning till /dashboard/ med ett rootcard vars hem är en annan värd (t.ex. rootcard.org).
// Flödet för "rootcard från en annan värd":
//   1. POST challenge hos dashpost-auth → nonce
//   2. slå upp id:t hos värden, hämta och verifiera loggen här, hitta hemmet
//   3. lås upp valvet hos hemmet med lösenordet (lösenordet lämnar aldrig webbläsaren)
//   4. signera ett kontobevis för {"login":"dashpost","nonce":…} till sidans origin
//   5. POST login hos dashpost-auth, som själv hämtar den nyaste loggen från hemmet och kontrollerar beviset.
import {
  API_VERSION,
  base64urlDecode,
  base64urlEncode,
  canonicalString,
  ed25519Sign,
  fetchMessage,
  handleMatches,
  parseChallenge,
  parseHandle,
  prove,
  statementChallenge,
  verifyLog,
} from "./vendor/rootcard/src/index.js";
import { deriveLockSecrets, unlockVault } from "./vendor/rootcard/src/vault-index.js";

const BASE = "/dashboard/_auth";
const now = () => Math.floor(Date.now() / 1000);

class LoginError extends Error {
  constructor(code, status) {
    super(code);
    this.code = code;
    this.status = status;
  }
}

const MESSAGES = {
  bad_handle: "Enter the whole id, like Name#TAG.",
  unknown_account: "No rootcard with that id.",
  wrong_password: "Wrong password.",
  account_retired: "This rootcard has been retired.",
  realm_not_accepted: "This rootcard belongs to a realm that is not accepted here.",
  not_allowed: "This account does not have access yet.",
  unreachable: "Could not reach the server. Try again.",
  rate_limited: "Too many attempts. Wait a little.",
  upstream: "Could not fetch the rootcard from its home. Try again.",
  bad_nonce: "The login took too long. Try again.",
};

async function call(url, method = "GET", body) {
  let res;
  try {
    res = await fetch(url, {
      method,
      headers: body ? { "Content-Type": "application/json" } : {},
      body: body ? JSON.stringify(body) : undefined,
      credentials: url.startsWith("/") ? "same-origin" : "omit",
      cache: "no-store",
    });
  } catch {
    throw new LoginError("unreachable");
  }
  let data = null;
  try {
    data = await res.json();
  } catch {
    data = null;
  }
  if (!res.ok) throw Object.assign(new LoginError(data?.error ?? data?.code ?? `http_${res.status}`, res.status), { data });
  return data;
}

const api = (base, method, path, body) => call(`${base}/${API_VERSION}${path}`, method, body);

/** Lås upp valvet hos hemmet (`home`) med lösenordet ([FET-1]). Anroparen nollar resultatet med forget. */
async function unlock(home, account, state, password) {
  const hints = await api(home, "GET", `/id/${account}/locks`);
  const lock = hints.locks?.[0];
  if (!lock) throw new LoginError("bad_locks");
  const kdf = { m: lock.kdf.m, t: lock.kdf.t, p: lock.kdf.p };
  const secrets = await deriveLockSecrets(account, lock.id, password, kdf, base64urlDecode(lock.kdf.salt));
  let vault;
  try {
    const ch = parseChallenge(await api(home, "POST", `/id/${account}/challenge`, { purpose: "fetch" }));
    const sig = await ed25519Sign(secrets.authSeed, fetchMessage(account, ch.host, lock.id, ch.nonce, home));
    vault = (await api(home, "POST", `/id/${account}/fetch`, { lock: lock.id, nonce: ch.nonce, url: home, sig: base64urlEncode(sig) })).vault;
  } catch (e) {
    if (e.code === "bad_signature") throw new LoginError("wrong_password", e.status);
    throw e;
  } finally {
    secrets.authSeed.fill(0);
    secrets.boxSecret.fill(0);
  }
  return unlockVault(vault, state, { lock: lock.id, password });
}

function forget(unlocked) {
  unlocked.contents.accountSeed.fill(0);
  unlocked.lockSeed.fill(0);
  unlocked.vaultKey.fill(0);
}

async function signIn(typed, password, step) {
  let parsed;
  try {
    parsed = parseHandle(typed);
  } catch {
    throw new LoginError("bad_handle");
  }
  step("Fetching the rootcard…");
  const offer = await call(`${BASE}/challenge`, "POST");
  const host = offer.host;
  const desc = await api(host, "GET", "/host");
  const realms = (desc.realms ?? []).map((r) => r.realm).filter((r) => offer.realms.includes(r));
  if (!realms.length) throw new LoginError("realm_not_accepted");
  let found = null;
  for (const realm of realms) {
    try {
      found = await api(host, "GET", `/id/lookup?realm=${encodeURIComponent(realm)}&handle=${encodeURIComponent(typed)}`);
      break;
    } catch (e) {
      if (e.code !== "unknown_account") throw e;
    }
  }
  if (!found) throw new LoginError("unknown_account");
  const account = found.account;
  // Uppslaget litas inte på i sig ([SIN-5]): loggen verifieras här och måste stämma med id:t.
  let log = await api(host, "GET", `/id/${account}/log`);
  let state = await verifyLog(log.events, { realms, now: now() });
  if (state.account !== account || !handleMatches(parsed, state.username, account)) throw new LoginError("unknown_account");
  if (state.retired || !state.instance) throw new LoginError("account_retired");
  const home = state.instance.home.url;
  if (home !== host) {
    log = await api(home, "GET", `/id/${account}/log`);
    state = await verifyLog(log.events, { realms, now: now() });
    if (state.account !== account || state.retired || !state.instance) throw new LoginError("account_retired");
  }
  step("Unlocking (this can take a few seconds)…");
  const unlocked = await unlock(home, account, state, password);
  try {
    const challenge = await statementChallenge({ login: offer.login, nonce: offer.nonce });
    const proof = await prove(state, "account", unlocked.contents.accountSeed, challenge, location.origin);
    step("Logging in…");
    return await call(`${BASE}/login`, "POST", { nonce: offer.nonce, proof: canonicalString(proof) });
  } finally {
    forget(unlocked);
  }
}

/** Vart man skickas efter inloggning. nginx lägger `next=<$request_uri>` sist, oescapat. */
function nextUrl() {
  const q = location.search;
  const i = q.indexOf("next=");
  const next = i >= 0 ? q.slice(i + 5) : "";
  const ok = next.startsWith("/dashboard/") && !next.includes("//") && !next.includes("\\") && /^[\x21-\x7e]*$/.test(next);
  return ok ? next : "/dashboard/";
}

// Inloggningssätt som servern har slagit på (github, google, rootcard).
const ways = (document.querySelector('meta[name="dash-login"]')?.content ?? "rootcard").split(",").filter(Boolean);
const OAUTH_ERRORS = {
  not_allowed: "This account does not have access yet.",
  cancelled: "The login was cancelled.",
  state: "The login expired or was started in another tab. Try again.",
  upstream: "Could not talk to the login service. Try again in a moment.",
};
const oauth = ["github", "google"].filter((w) => ways.includes(w));
for (const w of oauth) {
  const a = document.getElementById(`login-${w}`);
  a.href = `${BASE}/oauth/${w}/start?next=${encodeURIComponent(nextUrl())}`;
  a.hidden = false;
}
document.getElementById("providers").hidden = oauth.length === 0;
document.getElementById("rootcard").hidden = !ways.includes("rootcard");
document.getElementById("or").hidden = !(oauth.length && ways.includes("rootcard"));
/** The text shown when an account is not on the allowlist: the id to send to the site's owner. */
const accountHint = (account) =>
  account ? ` Send this account id to whoever runs this site so they can add it: ${account}` : "";
const params = new URLSearchParams(location.search);
const oauthError = params.get("error");
if (oauthError) {
  document.getElementById("provider-status").textContent =
    (OAUTH_ERRORS[oauthError] ?? `The login failed (${oauthError}).`) + (oauthError === "not_allowed" ? accountHint(params.get("account")) : "");
}

const form = document.getElementById("form");
const status = document.getElementById("status");
const handle = document.getElementById("handle");
const button = document.getElementById("submit");
const show = (text, error = false) => {
  status.textContent = text;
  status.className = error ? "error" : "";
};

try {
  handle.value = localStorage.getItem("dash-handle") || "";
} catch {}
if (new URLSearchParams(location.search).has("out")) show("You are logged out.");
if (ways.includes("rootcard")) (handle.value ? document.getElementById("password") : handle).focus();

form.addEventListener("submit", async (e) => {
  e.preventDefault();
  const pw = document.getElementById("password");
  button.disabled = true;
  try {
    const r = await signIn(handle.value.trim(), pw.value, show);
    try {
      localStorage.setItem("dash-handle", handle.value.trim());
    } catch {}
    show(`Logged in as ${r.handle}.`);
    location.replace(nextUrl());
  } catch (err) {
    console.error(err);
    show((MESSAGES[err.code] ?? `The login failed (${err.code ?? err.message}).`) +
      (err.code === "not_allowed" ? accountHint(err.data?.account) : ""), true);
    pw.value = "";
    pw.focus();
  } finally {
    button.disabled = false;
  }
});
