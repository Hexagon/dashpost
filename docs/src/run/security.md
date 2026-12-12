---
title: Security
parent: Running a server
nav_order: 5
---

## What dashpost protects

- **Nothing is public by accident.** Every dashboard file goes through the login check, and the local publish
  script refuses to write until `/dashboard/` redirects to the login.
- **Keys are scoped and stored as hashes**, compared in constant time, revocable at once. Wrong keys are
  rate limited per IP.
- **Uploads cannot escape.** No path traversal, symlinks, hard links, devices or hidden files; an allowlist of file
  types; size limits, quotas and gzip-bomb protection. New versions appear atomically.
- **No cross-site writes.** Writing requires a key in a header; the login cookie only allows reading. The
  publishing API refuses browser requests (with an `Origin` header); the connector accepts them, since it takes
  only a key.
- **The Claude connector** (MCP with OAuth) creates an ordinary scoped key only after the logged-in user approves
  it on your site, with PKCE, exact redirect addresses and single-use codes; it never accepts the login cookie.
- **Logins:** rootcard proofs are verified against the account's own log; GitHub and Google use OAuth with PKCE and
  single-use state bound to the browser.
- **Strict headers** for dashboards: a Content Security Policy without external sources, `nosniff`,
  `frame-ancestors 'self'`.

## What you must know

- **Uploaded pages share your site's origin with the login page.** Whoever holds a `full` key can publish
  JavaScript that runs for every logged-in viewer and could imitate the login page. Treat full keys like
  deployment credentials. Data keys cannot do this – as long as dashboards
  [show data safely](/use/dashboards/#show-data-safely).
- **Keys in cloud environments** are visible to everything running there. Use data keys with short lives.
- **Protect the server account.** Whoever can write to the store, the key file or the allowlist controls
  dashpost.

The [design notes](https://github.com/Hexagon/dashpost/blob/main/docs/DESIGN.md) (Swedish) describe the version
model, the API and the security review in detail. Report vulnerabilities privately to the maintainer through
GitHub's security advisories.
