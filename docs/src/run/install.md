---
title: Install
parent: Running a server
nav_order: 1
---

You need a Linux server with nginx, a domain with TLS, `rsync`, and Rust (or a [release binary](https://github.com/Hexagon/dashpost/releases)).

```sh
cargo install dashpost --locked
dashpost setup --origin https://example.com ./dashpost-setup
```

Release binaries for Linux (x86_64 and aarch64) are on the
[releases page](https://github.com/Hexagon/dashpost/releases).

`dashpost setup` **does not change your system**. It writes a directory with everything for your domain:

```text
dashpost-setup/
├── INSTALL.md            the exact commands to run, in order
├── systemd/              dashpost.service, dashpost-auth.service
├── nginx/                rate-limit zones and the /dashboard/ locations
├── web/                  the login page
├── site/                 the shared runtime and the start page
├── bin/                  dashpost-push, dashpost-publish
└── examples/hello/       a first dashboard
```

Read `INSTALL.md` and run its steps with `sudo`. In short:

1. a system user (`dashpost`) that owns the version store (`/var/www/dashpost/dashboard`)
2. the binaries and files under `/opt/dashpost`
3. the allowlist: who may log in
4. the two systemd services
5. the nginx snippets in your site's `server` block
6. the first publish, which refuses to run unless `/dashboard/` already requires login

Then log in at `https://example.com/dashboard/` and create a key under **API keys**.

You need an account to log in with. **rootcard works out of the box**; GitHub and Google are optional and need
an OAuth app each ([Login](/run/login/)).

Options: `--user`, `--root-dir` (must end in `/dashboard`) and `--prefix`.

## Check

```sh
curl -s -o /dev/null -w '%{http_code}\n' https://example.com/dashboard/_api/v1/health   # 204
curl -s -o /dev/null -w '%{http_code}\n' https://example.com/dashboard/                 # 302 to the login
```

## Upgrade

1. Install the new version (`cargo install dashpost --locked`, or a release binary).
2. Run `dashpost setup` again into a new directory, and from there copy the binaries, `bin/`, `web/`, `site/` and
   `examples/` to `/opt/dashpost` as in step 2 of `INSTALL.md`.
3. Restart both services: `sudo systemctl restart dashpost dashpost-auth`.
4. Update the shared runtime (`dash.js`, the theme, the start page and the API keys page) in the store:

   ```sh
   sudo -u dashpost env DASHPOST_ROOT=/var/www/dashpost/dashboard DASHPOST_SITE_URL=https://example.com/dashboard \
     DASHPOST_SITE=/opt/dashpost/site DASHPOST_BIN=/opt/dashpost/bin/dashpost /opt/dashpost/bin/dashpost-publish --shared
   ```

The client and the skill that the server hands out are built into the binary, so they update with step 3. Read
the [changelog](https://github.com/Hexagon/dashpost/blob/main/CHANGELOG.md) for changes to the configuration.
