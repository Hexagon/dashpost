---
title: Configuration
parent: Running a server
nav_order: 4
---

Both services are configured with environment variables, set in their systemd units.

## dashpost serve

| Variable | Default | |
|---|---|---|
| `DASHPOST_ROOT` | `/var/www/dashpost/dashboard` | the version store; nginx serves it as `/dashboard/` |
| `DASHPOST_LISTEN` | `127.0.0.1:7791` | loopback only |
| `DASHPOST_KEYS` | `~/.config/dashpost/keys` | key hashes |
| `DASHPOST_AUDIT` | `~/.local/state/dashpost/audit.log` | audit log |
| `DASHPOST_KEEP` | `20` | versions kept per dashboard |
| `DASHPOST_MAX_UPLOAD_MB` | `20` | per upload, compressed |
| `DASHPOST_MAX_UNPACKED_MB` | `50` | per upload, unpacked |
| `DASHPOST_MAX_DASHBOARD_MB` | `200` | all versions of one dashboard |
| `DASHPOST_MAX_TOTAL_MB` | `1024` | the whole store |
| `DASHPOST_MIN_FREE_MB` | `2048` | free disk required after a publish |
| `DASHPOST_ORIGINS` | `DASHPOST_AUTH_ORIGINS` | your site's origin; needed for the API keys page |
| `DASHPOST_SELF_SERVICE` | `1` | `0` turns off creating keys on the web |
| `DASHPOST_CLIENTS_DIR` | – | extra scripts served at `/client/<name>`, e.g. a wrapper with your URL preset |

## dashpost-auth

| Variable | Default | |
|---|---|---|
| `DASHPOST_AUTH_ORIGINS` | – (required) | your site's origin(s), comma separated |
| `DASHPOST_AUTH_LISTEN` | `127.0.0.1:7790` | |
| `DASHPOST_AUTH_ROOTCARD` | `1` | `0` turns rootcard off |
| `DASHPOST_AUTH_HOST` | `https://rootcard.org` | where rootcard identities are looked up |
| `DASHPOST_AUTH_REALMS` | `global` | accepted rootcard realms |
| `DASHPOST_AUTH_GITHUB_CLIENT_ID`, `…_CLIENT_SECRET_FILE` | – | GitHub login |
| `DASHPOST_AUTH_GOOGLE_CLIENT_ID`, `…_CLIENT_SECRET_FILE` | – | Google login |
| `DASHPOST_AUTH_DAYS` | `30` | session length |
| `DASHPOST_AUTH_ALLOW_FILE` | `~/.config/dashpost-auth/allow` | the allowlist |
| `DASHPOST_AUTH_SECRET_FILE` | `~/.config/dashpost-auth/secret` | cookie secret, created on first start |
| `DASHPOST_AUTH_WEB` | `web` | the login page files |

The URL prefix `/dashboard/` is fixed in this version.
