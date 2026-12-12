---
title: Using dashpost
nav_order: 1
---

This part is for people who **publish**, by hand or through Claude. You need an account on the server's
allowlist; ask whoever runs it.

## Connect Claude

In the Claude apps (claude.ai, Desktop, Cowork) and Claude Code, add dashpost as a connector with a key in
the request header `Authorization: Bearer <key>` (or log in with OAuth): see [Connect Claude](/use/claude/).

## Get a key

For the connector, scripts, CI and Claude Code cloud environments:

1. Open `https://your.site/dashboard/` and log in (rootcard, or GitHub/Google if the server offers them).
   If the login page says your account has no access yet, it shows your **account id**: send it to the owner.
2. Click **API keys** in the top bar.
3. Create a key. The defaults suit Claude: **all dashboards**, **create and change dashboards**, 90 days.
   Choose *only update data* for routines that read untrusted text (web pages, e-mail): such a key can change the
   numbers but never the page itself.
4. The key is shown **once**, together with the lines to connect Claude. Copy them right away.

You can see and revoke your keys on the same page at any time; a revoked key stops working at once.

Then:

- [Connect Claude as a connector](/use/claude/)
- [Cloud environments and schedules](/use/agents/)
- [Publish from the command line](/use/publishing/)
- [Write a dashboard by hand](/use/dashboards/)
- [Versions and rollback](/use/versions/)
- [API reference](/use/api/), for your own client
