---
title: Keys
parent: Running a server
nav_order: 3
---

Keys let people, scripts and agents publish without logging in.

## On the web

Everyone on the allowlist can create, see and revoke **their own** keys on the **API keys** page
(`/dashboard/_shared/keys.html`, linked from the start page). The page shows the key once, with copy-paste steps to
connect Claude. Defaults: all dashboards, full, 90 days; at most 20 active keys per account and 365 days.

A full key can publish JavaScript to your site, so everyone on the allowlist is trusted with that. If that is not
the case, turn the page off with `DASHPOST_SELF_SERVICE=0` and hand out keys from the command line.

## On the server

Run these as the service user:

```sh
dashpost key new --name sales-weekly --scope sales --mode data --days 90
dashpost key list
dashpost key revoke <id>
```

| Option | |
|---|---|
| `--name` | who or what uses the key; shown in versions and the audit log |
| `--scope` | dashboards: `sales`, `sales,ops`, `team-*` or `*` |
| `--mode` | `data` (default): only `data/` and the date. `full`: everything |
| `--days` | 1–365 (default 90) |
| `--out FILE` | write the key to a new file (mode 600) instead of the screen |

The key is shown **once**. The server stores only a hash, so a lost key cannot be recovered: make a new one and
revoke the old. Revoking takes effect immediately.

## Good habits

- One key per person or task, so you can see who published what and revoke one without breaking the others.
- `data` keys for anything automated. A `full` key can publish JavaScript to your site.
- Short lives for keys that go into cloud environments.
- Look at the audit log now and then: `~/.local/state/dashpost/audit.log` has one JSON line per publish,
  rollback and rejected key (never the key itself).

## Versions on the server

The same store can be managed locally, without the API:

```sh
dashpost versions sales
dashpost rollback sales 2026-12-12-140545
dashpost pin sales 2026-12-12-140545     # never pruned; unpin to undo
dashpost prune sales
dashpost publish sales ./sales --note "…"  # publish a local directory (--dry-run to validate)
dashpost migrate                         # turn plain directories from before versioning into versions
dashpost regen                           # rebuild the start page's list
```

All take `--root DIR` (default `DASHPOST_ROOT`). To also copy the shared runtime and check that the login protects
the store first, use `dashpost-publish` ([configuration](/run/configuration/#dashpost-publish)).
