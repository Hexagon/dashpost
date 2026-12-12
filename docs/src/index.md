---
title: dashpost
nav_title: Overview
nav_order: 0
---

dashpost hosts small dashboards (HTML, JavaScript and data) at `https://your.site/dashboard/<name>/`, behind a
login, and lets **Claude** – or any script – publish them.

## From zero to a dashboard Claude keeps up to date

1. **Log in** at `https://your.site/dashboard/`.
2. Click **API keys** and **create a key**.
3. **Connect Claude** once: the page gives you two lines for the environment variables and one command that
   installs the dashpost skill.
4. **Ask** any Claude session or scheduled task: *"Publish a dashboard called sales that shows last month's
   sales per region"* – or *"every Monday, update the sales dashboard with last week's numbers"*.

Every publish is kept as a version with its own address, and every dashboard has a dropdown to go back in time.
Only accounts on the server's allowlist can log in or create keys.

## Read on

| You want to… | Read |
|---|---|
| publish dashboards, or have Claude do it | **[Using dashpost](/use/)** |
| run a dashpost server for yourself or your team | **[Running a server](/run/)** |

Someone has to set up the server once (about fifteen minutes with `dashpost setup`). After that, everyone on the
allowlist only needs a browser.
