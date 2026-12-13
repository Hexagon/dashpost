# dashpost

Versioned dashboard publishing for humans and AI agents.

dashpost serves static dashboards (HTML, JS, CSS and data files) under `/dashboard/<name>/` behind nginx, and lets
people, scripts and AI agents publish them over a small HTTPS API with scoped keys. Every publish becomes an
immutable version, and every dashboard gets a version picker so you can look at, or roll back to, any earlier
version.

The intended flow: log in, add dashpost as a **connector** in Claude (claude.ai, Desktop, Cowork or Claude Code) and
approve it on your site, then ask Claude to publish or update a dashboard. Where no one can log in (Claude Code cloud
environments, CI, cron) a scoped key, a one-file client and a skill do the same job.

**Documentation: <https://dashpost.56k.guru>** – separate guides for [using](https://dashpost.56k.guru/use/) and
[running](https://dashpost.56k.guru/run/) dashpost.

> Status: early (0.x). It runs in production for one site, but the configuration surface may still change.
> Code comments are in Swedish; the design notes in [docs/DESIGN.md](docs/DESIGN.md) are in English.

## Features

- **Immutable versions** – `/dashboard/<name>@<YYYY-MM-DD-HHMMSS>/`; `/dashboard/<name>/` points to the current one.
  Atomic switch (rename), dedup with hard links, pruning (20 kept by default), pinning and rollback.
- **Version picker** – `site/_shared/dash.js` adds a dropdown to every dashboard and a banner on old versions.
- **Claude connector** – an MCP server at `/dashboard/_api/v1/mcp` with OAuth 2.1 (dynamic client registration,
  PKCE). Connecting asks you to log in and choose what Claude may do; the result is an ordinary scoped key you can
  revoke on the API keys page. Tools: list, get, publish, roll back, template.
- **Publishing API** – `POST /dashboard/_api/v1/d/<name>/versions` with a tar(.gz) body; list, fetch and roll back
  versions. A one-file client, `bin/dashpost-push`, needs only bash, curl and tar.
- **Scoped keys** – per publisher and purpose, limited to named dashboards (`sales`, `team-*`, `*`), with an
  expiry. Mode `data` may only upload `data/*.{json,csv,tsv,txt}` and `dashboard.json`; mode `full` may
  upload everything. Keys are stored as hashes only and can be revoked instantly.
- **Login** – `dashpost-auth` protects `/dashboard/` through nginx `auth_request`, with an allowlist of accounts.
  [rootcard](https://rootcard.org) is the simplest and works out of the box; GitHub and Google (OAuth with PKCE)
  are optional and only shown on the login page when configured.
- **Self-service keys** – everyone on the allowlist can create, list and revoke their own keys on the web, with
  copy-paste steps to connect Claude (the server also serves the matching skill).
- **Hardening** – loopback-only services, strict path and file-type validation (no symlinks, no traversal, no
  hidden files), size limits and quotas, gzip-bomb protection, per-IP and per-key rate limits, CSRF-proof writes,
  a strict CSP for dashboards, and a JSON audit log that never contains keys. See [docs/DESIGN.md](docs/DESIGN.md).

## Layout

```
src/bin/dashpost.rs        store + API server (`dashpost serve`) and admin CLI (publish, rollback, keys, …)
src/bin/dashpost-auth.rs   login service for nginx auth_request
src/{store,keys,core}.rs   version store, API keys, login verification
src/{oauth,setup}.rs       GitHub/Google login, `dashpost setup`
src/mcp.rs                 the Claude connector: MCP tools and OAuth helpers
web/                       login page (rootcard JS client vendored, MIT/Apache-2.0)
site/                      shared runtime (_shared/dash.js, theme.css), the API keys page and the start page
bin/dashpost-push          remote client (bash + curl + tar)
bin/dashpost-publish       local publishing from a directory on the server
deploy/                    systemd units and nginx snippets (examples)
examples/hello/            a minimal dashboard
skills/dashpost/           skill that teaches AI agents to publish (also served by the API)
docs/                      the documentation site (ombryt) and DESIGN.md
```

`web/`, `site/`, `deploy/`, `bin/`, `examples/` and `skills/` are built into the binaries, so `cargo install`
is enough for `dashpost setup`, and the server always hands out the client and skill that match it.

## A dashboard

A dashboard is a directory with `index.html`, `dashboard.json` and usually `data/`:

```json
{ "id": "hello", "title": "Hello dashpost", "description": "…", "updated": "2026-12-12" }
```

`id` must equal the name (`a-z`, `0-9`, `-`). Optional fields: `source`, `tags` (at most 10), `x-…`. Unknown fields
are rejected.
Allowed extensions: `html htm css js mjs json svg png webp jpg jpeg gif ico avif csv tsv txt md woff2`.
See [examples/hello](examples/hello).

## Install

Requires Rust (edition 2024) or a [release binary](https://github.com/Hexagon/dashpost/releases), nginx with TLS,
rsync, and an account to log in with – [rootcard](https://rootcard.org) needs no setup at all.

```sh
cargo install dashpost --locked   # or: cargo build --release in a clone
dashpost setup --origin https://example.com ./dashpost-setup
```

`dashpost setup` writes everything for your domain into a new directory and does not touch the system: systemd
units, nginx snippets, the login page, the shared runtime, the scripts, the example and an `INSTALL.md` with the
exact `sudo` commands to run (service user, store, units, nginx, allowlist, first publish, first key). Options:
`--user` (default `dashpost`), `--root-dir` (default `/var/www/dashpost/dashboard`, must end in `/dashboard`) and
`--prefix` (default `/opt/dashpost`).

`dashpost-publish` refuses to write anything unless `/dashboard/` answers with a redirect to the login page, so a
misconfigured nginx never makes dashboards public. The files in `deploy/` are the same templates, for manual setups.

To upgrade: install the new version, copy the files again as in `INSTALL.md`, restart both services and run
`dashpost-publish --shared` to update the shared runtime in the store. See
[Install](https://dashpost.56k.guru/run/install/#upgrade).

## Publishing from anywhere

Create a key on the **API keys** page (`/dashboard/_shared/keys.html`, linked from the start page), or on the
server (printed once):

```sh
dashpost key new --name sales-routine --scope sales --mode data --days 90 --out sales.key
dashpost key list
dashpost key revoke <id>
```

Then, from a laptop, CI or an agent's cloud session:

```sh
export DASHPOST_URL=https://example.com/dashboard/_api/v1
export DASHPOST_KEY=dpk_…                       # or a file: DASHPOST_KEY_FILE (default ~/.config/dashpost/push.key)
dashpost-push --init sales ./sales              # new dashboard from the template (offline)
dashpost-push --whoami
dashpost-push --check sales ./sales              # validate only
dashpost-push --note "Week 51" sales ./sales     # publish a new version
dashpost-push --versions sales
dashpost-push --get sales current ./copy
dashpost-push --rollback sales 2026-12-12-140545
dashpost-push --list                             # dashboards the key covers
```

`--url` overrides `DASHPOST_URL`, and `--help` shows everything. A data key cannot create a dashboard; the first
version needs a full key. Publishing identical content gives `"unchanged": true` and no new version. The endpoints
are listed in the [API reference](https://dashpost.56k.guru/use/api/).

With a `data` key the client sends only `dashboard.json` and `data/` (it asks the server for the key's mode), and
everything else is taken from the current version. So the same directory works with both kinds of keys. An agent can fetch the client itself (no key needed):

```sh
curl -fsS "$DASHPOST_URL/client/dashpost-push" -o dashpost-push && chmod +x dashpost-push
```

### Claude

In the Claude apps, add `https://example.com/dashboard/_api/v1/mcp` as a custom connector (Settings → Connectors →
Add custom connector), choose no login under Authentication, and add the request header
`Authorization: Bearer dpk_…` with a key from the API keys page. In Claude Code:
`claude mcp add --transport http --scope user dashpost https://example.com/dashboard/_api/v1/mcp --header "Authorization: Bearer dpk_…"`.
Logging in with OAuth instead of a key also works, if nginx passes `/.well-known/oauth-*` to `dashpost serve` (the
snippet from `dashpost setup` does). See [Connect Claude](https://dashpost.56k.guru/use/claude/).

For Claude Code cloud environments and scheduled tasks, where no one can log in:
[skills/dashpost/SKILL.md](skills/dashpost/SKILL.md) is a ready-made skill (Claude Code / Agent Skills format) that
teaches an agent the workflow: fetch the client, create or `--get` a dashboard, `--check`, publish, roll back. The
server serves it without a key (setup scripts don't see the environment's variables), so a cloud environment's
setup script can install it:

```sh
mkdir -p ~/.claude/skills/dashpost && \
  curl -fsS https://example.com/dashboard/_api/v1/client/dashpost-skill -o ~/.claude/skills/dashpost/SKILL.md
```

The key goes in the environment's variables (`DASHPOST_URL`, `DASHPOST_KEY`). See
[Cloud environments and schedules](https://dashpost.56k.guru/use/agents/).

Advice:

- A `full` key can publish JavaScript to your site: give it only to environments you trust. For scheduled tasks
  that read untrusted content, use `data` keys scoped to the dashboards they update. Never give a `full` key to an
  environment that reads untrusted content: a prompt injection could then publish JavaScript to your site's origin.
- Keep keys in environment variables or files, never in prompts, logs or commits.
- A `data` key cannot change code, but only if your dashboards render data safely: use `textContent` or
  `dash.esc()`, never raw `innerHTML` with values from `data/`.
- Check the audit log (`~/.local/state/dashpost/audit.log`) now and then.

## Configuration

| Variable | Default | |
|---|---|---|
| `DASHPOST_ROOT` | `/var/www/dashpost/dashboard` | version store, served by nginx as `/dashboard/` |
| `DASHPOST_LISTEN` | `127.0.0.1:7791` | API (loopback only) |
| `DASHPOST_KEYS` | `~/.config/dashpost/keys` | key hashes |
| `DASHPOST_AUDIT` | `~/.local/state/dashpost/audit.log` | audit log |
| `DASHPOST_KEEP` | `20` | versions kept per dashboard |
| `DASHPOST_ORIGINS` | `DASHPOST_AUTH_ORIGINS` | site origin(s); required for the API keys page (CSRF check) |
| `DASHPOST_SELF_SERVICE` | `1` | `0` turns off creating keys on the web |
| `DASHPOST_CLIENTS_DIR` | – | extra scripts served at `/client/<name>` (same auth), e.g. a wrapper with your URL preset |
| `DASHPOST_MAX_UPLOAD_MB`, `_MAX_UNPACKED_MB`, `_MAX_DASHBOARD_MB`, `_MAX_TOTAL_MB`, `_MIN_FREE_MB` | 20, 50, 200, 1024, 2048 | limits and quotas |
| `DASHPOST_AUTH_ORIGINS` | – (required) | site origin(s), comma separated |
| `DASHPOST_AUTH_LISTEN` | `127.0.0.1:7790` | login service |
| `DASHPOST_AUTH_HOST` | `https://rootcard.org` | rootcard host used to look up identities |
| `DASHPOST_AUTH_REALMS` | `global` | accepted rootcard realms |
| `DASHPOST_AUTH_DAYS` | `30` | session length |
| `DASHPOST_AUTH_ALLOW_FILE`, `DASHPOST_AUTH_SECRET_FILE` | `~/.config/dashpost-auth/{allow,secret}` | allowlist, cookie secret (created on first start) |
| `DASHPOST_AUTH_WEB` | `web` | login page directory |
| `DASHPOST_AUTH_ROOTCARD` | `1` | `0` turns rootcard login off (GitHub or Google required then) |
| `DASHPOST_AUTH_INSECURE_COOKIE` | `0` | `1` drops the cookie's `Secure` flag; only for local testing over http |
| `DASHPOST_AUTH_GITHUB_CLIENT_ID`, `DASHPOST_AUTH_GITHUB_CLIENT_SECRET_FILE` | – | GitHub OAuth app; secret read from a file |
| `DASHPOST_AUTH_GOOGLE_CLIENT_ID`, `DASHPOST_AUTH_GOOGLE_CLIENT_SECRET_FILE` | – | Google OAuth client; secret read from a file |

### Login with GitHub or Google

Register an OAuth app with the callback `https://<your site>/dashboard/_auth/oauth/github/callback` (GitHub) or
`…/oauth/google/callback` (Google), put the client secret in a file readable only by the service user, and set the
two variables above. The allowlist then takes `github:<numeric user id>` and `google:<sub>` lines next to rootcard
account ids. Denied sign-ins are logged with that id, so you can copy it from the log. Stable ids are used on
purpose: GitHub usernames and e-mail addresses can change hands. `dashpost setup` writes step-by-step instructions.

`dashpost serve` reads the same allowlist and cookie secret as `dashpost-auth` (for reads with a login and the API
keys page), so run both as the same user. `dashpost-publish` uses `DASHPOST_ROOT`, `DASHPOST_SITE_URL` (required,
for the login check), `DASHPOST_SITE` and `DASHPOST_BIN`.

The URL prefix is currently fixed to `/dashboard/`.

## Development

```sh
cargo test
cargo clippy --all-targets
bash -n bin/dashpost-push bin/dashpost-publish
```

The same checks run in CI. The docs site is in `docs/` (ombryt, `strict_links`).

The tests cover path traversal, symlinks and other special files, hidden files, file types, size limits, gzip
bombs, key scopes and modes, pruning, rollback and the rootcard login flow.

## Releasing

1. Move the `[Unreleased]` entries in [CHANGELOG.md](CHANGELOG.md) to a new `## [x.y.z] - YYYY-MM-DD` section and
   bump `version` in `Cargo.toml` (then `cargo build` to update `Cargo.lock`). Commit.
2. `git tag -a vX.Y.Z -m "dashpost X.Y.Z" && git push origin vX.Y.Z`.

The [release workflow](.github/workflows/release.yml) tests, publishes to crates.io with trusted publishing, builds
Linux binaries (x86_64, aarch64, glibc 2.35+) and creates the GitHub release: the CHANGELOG section first, then GitHub's
generated list of changes.

## License

MIT, see [LICENSE](LICENSE). The vendored rootcard client in `web/static/vendor/rootcard` is MIT or Apache-2.0.
