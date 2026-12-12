# Changelog

All notable changes to dashpost. The format follows [Keep a Changelog](https://keepachangelog.com/), and versions
follow [Semantic Versioning](https://semver.org/). The release workflow copies the section for a version into its
GitHub release notes.

## [Unreleased]

### Changed

- `/client/dashpost-skill` no longer needs a key, so a cloud environment's setup script, which cannot see the
  environment's variables, can install the skill. The instructions write the address out instead of using
  `$DASHPOST_URL`, which was empty there and made the setup script fail.
- The skill triggers on any dashboard request, and reads `dashpost.env` next to itself when the variables are unset.

### Added

- The API keys page has separate steps for Claude Code on the web, on your machine, and the Claude app, and builds
  a `dashpost-skill.zip` (skill plus `dashpost.env` with the key) in the browser for upload to the Claude app.

## [0.2.0] - 2026-12-12

### Changed

- All messages, the login page, the runtime and the CLI are in English.
- Dates and sorting on the start page and in the version dropdown follow the browser's language.

### Added

- **API keys page** (`/dashboard/_shared/keys.html`, linked from the start page): logged-in users create, list
  and revoke their own keys (default: all dashboards, full, 90 days) and get copy-paste steps to connect Claude:
  environment variables, a one-line skill install, and an example request. `DASHPOST_ORIGINS` (falls back to
  `DASHPOST_AUTH_ORIGINS`); `DASHPOST_SELF_SERVICE=0` turns it off.
- The skill is served at `/client/dashpost-skill`, and covers creating new dashboards as well as updating them.
- The login page shows the account id when an account is not on the allowlist, to send to the owner.
- `dashpost-push` sends a `dashboard.json` with today's date when a data-key upload has none.
- Documentation site at <https://dashpost.56k.guru> (built with ombryt, deployed to GitHub Pages), with separate
  guides for using and running dashpost.
- Login with GitHub and Google (OAuth 2.0 authorization code with PKCE, single-use state bound to the browser) as
  alternatives to rootcard. Allowlist entries `github:<id>` and `google:<sub>`. `DASHPOST_AUTH_ROOTCARD=0` turns
  rootcard off.
- nginx template: rate limit for the login endpoints (`dashpost_auth` zone).

## [0.1.0] - 2026-12-12

First public release.

### Added

- Version store: immutable versions `<name>@YYYY-MM-DD-HHMMSS`, atomic switch, hard-link dedup, pruning, pinning,
  rollback and migration of plain directories.
- Publishing API (`dashpost serve`, loopback only) with scoped keys in `data` and `full` mode, stored as hashes,
  per-IP and per-key rate limits, quotas, gzip-bomb protection and a JSON audit log.
- `dashpost-auth`: rootcard login with an allowlist, for nginx `auth_request`.
- `dashpost-push`: client in bash + curl + tar (`--init`, `--check`, publish, `--get`, `--versions`, `--rollback`).
  With a data key it uploads only `dashboard.json` and `data/`.
- `dashpost-publish`: local publishing that refuses to write unless `/dashboard/` requires login.
- `dashpost setup`: writes systemd units, nginx snippets, web assets, scripts and an `INSTALL.md` for a domain.
- Shared runtime `dash.js` with version picker and `dash.esc()`, theme, start page and an example dashboard.
- Extra client scripts from `DASHPOST_CLIENTS_DIR` at `/client/<name>`.
- Agent skill `skills/dashpost/SKILL.md`.
