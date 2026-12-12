---
title: Login and the allowlist
nav_title: Login
parent: Running a server
nav_order: 2
---

Everything under `/dashboard/` requires login. **The allowlist decides who gets in**; the login methods only
prove who someone is.

The allowlist is a text file, `~/.config/dashpost-auth/allow` of the service user, one account per line, with
comments after `#`. It is read on every request, so changes apply at once, and removing a line locks that person
out right away.

```text
AB12CD34EF56GH78     # rootcard: Alice
github:583231        # GitHub: @octocat
google:1098765432    # Google: bob@example.com
```

## Login methods

**rootcard is the simplest and works out of the box**: nothing to register, no secrets to manage. Anyone with a
[rootcard](https://rootcard.org) logs in with it, and you add their account id to the allowlist.

GitHub and Google are optional. Each needs an OAuth app (below), and **only appears on the login page once it is
configured**.

| Method | Account in the allowlist | Set up |
|---|---|---|
| [rootcard](https://rootcard.org) | the rootcard account id | nothing; on by default (`DASHPOST_AUTH_ROOTCARD=0` turns it off) |
| GitHub | `github:<numeric user id>` | an OAuth app |
| Google | `google:<sub>` | an OAuth client |

GitHub and Google use stable ids on purpose: usernames and e-mail addresses can change hands.

**Finding the id:** let the person try to log in. The login page then shows their account id, to send to you;
it is also logged (`journalctl -u dashpost-auth`). Add the line to the allowlist.

Everyone on the allowlist can also create their own [keys](/run/keys/).

## GitHub

1. GitHub → Settings → Developer settings → OAuth Apps → New. Callback URL:
   `https://example.com/dashboard/_auth/oauth/github/callback`.
2. Save the client secret in a file only the service user can read, for example
   `/var/lib/dashpost/.config/dashpost-auth/github-secret` (mode 600).
3. In `dashpost-auth.service`: `DASHPOST_AUTH_GITHUB_CLIENT_ID=…` and
   `DASHPOST_AUTH_GITHUB_CLIENT_SECRET_FILE=…`, then restart.

## Google

1. Google Cloud Console → APIs & Services → Credentials → OAuth client ID → Web application. Authorized redirect
   URI: `https://example.com/dashboard/_auth/oauth/google/callback`.
2. Secret in a file as above, then `DASHPOST_AUTH_GOOGLE_CLIENT_ID` and `DASHPOST_AUTH_GOOGLE_CLIENT_SECRET_FILE`.

## Sessions

A login lasts 30 days (`DASHPOST_AUTH_DAYS`). To log everyone out, delete the cookie secret
(`~/.config/dashpost-auth/secret`) and restart `dashpost-auth`.
