# Changelog

All notable changes to dashpost. The format follows [Keep a Changelog](https://keepachangelog.com/), and versions
follow [Semantic Versioning](https://semver.org/). The release workflow copies the section for a version into its
GitHub release notes.

## [Unreleased]

## [0.3.1] - 2026-12-13

### Fixed

- Error messages that were still in Swedish (`not_found` for an unknown dashboard's versions, some manifest and
  archive errors, and the `migrate`, `rollback` and `prune` commands) are now in English. Error codes are
  unchanged.
- `POST /d/<name>/current` checks the key before the body, and a body that is not `{"version": "…"}` gives the
  usual JSON error (`400 invalid`) instead of a plain-text answer. `Content-Type` is no longer required.
- `dashpost-push --overlay` with a data key now sends only `dashboard.json` and `data/`, as without `--overlay`,
  instead of an upload the server refuses. `http://localhost` and `http://127.0.0.1` work without a port.
- The version dropdown and the start page had a few Swedish words left.
- The start page and the nginx template no longer load or allow a third-party analytics script; it was meant for
  the documentation site only, not for every installation.
- API keys page: revoking a key no longer re-runs the page's setup code; the login redirect encodes `next`.

### Documentation

- `docs/DESIGN.md` is now in English.
- The documentation site loads webpulse analytics (`docs/src/_includes/head.html`).
- API reference: the MCP and OAuth rows were cut off from the endpoint table; added the version list format,
  `curl` examples for publishing and rollback, the `/keys` endpoints, `whoami` with a login, and the limit of two
  concurrent heavy jobs.
- The client is fetched without a key everywhere (Publishing, Cloud environments, DESIGN.md), as since 0.3.0.
- Writing a dashboard: a full reference for `dash.js` (`source`, `draw` with `mount`, `data-dash-versions`,
  turning the version picker off).

- Connecting the Claude apps: choose no login under Authentication and add the request header
  `Authorization: Bearer <key>`. The API keys page shows the header value with a new key. OAuth login is described
  as the alternative.

## [0.3.0] - 2026-12-12

### Added

- **Claude connector**: an MCP server at `/dashboard/_api/v1/mcp` (Streamable HTTP, JSON responses) with OAuth 2.1
  (dynamic client registration, PKCE S256). Add it as a custom connector in claude.ai, Claude Desktop, Cowork or
  Claude Code; connecting asks you to log in and choose mode, dashboards and lifetime, and creates an ordinary key
  that you can revoke on the API keys page. Tools: `whoami`, `list_dashboards`, `get_dashboard`, `list_versions`,
  `dashboard_template`, `publish_dashboard`, `rollback_dashboard`. The endpoint also accepts any key, for
  `.mcp.json` with a header.
- The API keys page shows the connector address first, then keys for scripts and cloud environments.

### Changed

- `/client/dashpost-skill` and `/client/dashpost-push` no longer need a key: a cloud environment's setup script
  doesn't see the environment's variables, so the documented skill install could not work. The install line now
  uses the site's address directly.
- The skill defers to the connector's tools when they are available, and no longer only applies when the
  environment variables are set.
- The API keys page and docs point to `~/.claude/settings.json` for the variables, not a project's
  `.claude/settings.json` (which gets committed).

### Upgrade notes

- nginx: add the two new `location ^~ /.well-known/oauth-…` blocks from `deploy/nginx-dashpost.conf` (or the
  snippet from `dashpost setup`) for the connector's login. Everything else works without them.

### Documentation

- New page "Connect Claude"; "Agents and schedules" is now "Cloud environments and schedules".

- New API reference page. Documented the full error list, rate limits, `--url`, the manifest limits, the upload
  rules, `DASHPOST_AUTH_INSECURE_COOKIE`, the `dashpost-publish` variables, all local `dashpost` commands, and how
  to upgrade (including `dashpost-publish --shared`).
- The skill mentions `not_found` and that a data key cannot create a dashboard.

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
