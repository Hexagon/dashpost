---
title: Running a server
nav_order: 2
---

This part is for whoever **runs** dashpost: installs it, decides who may log in, and hands out keys.

A server is two small services behind your nginx, on a Linux machine with a domain and TLS:

| Service | Does | Listens |
|---|---|---|
| `dashpost serve` | stores versions, serves the publishing API | `127.0.0.1:7791` |
| `dashpost-auth` | the login page, and checks every request to `/dashboard/` for nginx | `127.0.0.1:7790` |

nginx serves the dashboards themselves as static files. Neither service is ever reachable from outside except
through nginx.

- [Install](/run/install/) with `dashpost setup`
- [Login](/run/login/): rootcard, GitHub, Google and the allowlist
- [Keys](/run/keys/): hand out, list and revoke
- [Configuration](/run/configuration/) reference
- [Security](/run/security/): what dashpost protects against, and what it does not
