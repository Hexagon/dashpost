---
title: Connect Claude
nav_title: Connect Claude
parent: Using dashpost
nav_order: 4
---

dashpost is a **connector** for Claude (an MCP server with OAuth login). Add it once, and Claude can create,
update and roll back dashboards from any chat, in the Claude apps as well as in Claude Code. You need no key, no
environment variables and no skill: you log in to dashpost when you connect, and choose what Claude may do.

The address of the connector is your site plus `/dashboard/_api/v1/mcp`, for example
`https://your.site/dashboard/_api/v1/mcp`. The **API keys** page shows it, ready to copy.

## Claude apps (claude.ai, Desktop, mobile, Cowork)

1. **Settings → Connectors → Add custom connector.** Name: `dashpost`. URL: the address above. Leave the advanced
   settings empty.
2. Click **Connect**. Your dashpost site opens: log in, choose what Claude may do and for how long, and click
   **Allow**.
   - *Create and change dashboards* (HTML, JavaScript and data) or *Only update data*.
   - Which dashboards: `*` for all, or names like `sales, team-*`.
3. In a chat, turn the connector on (the tools menu) and ask:

   ```text
   Publish a dashpost dashboard called "sales" that shows monthly sales per region from <source>,
   as a table and a bar chart.
   ```

   Claude answers with the dashboard's address and the version.

In Team and Enterprise plans, an owner adds the connector under **Organization settings → Connectors** first;
then everyone connects with their own dashpost login.

The connection is an ordinary dashpost key named after the app (`claude`). It is listed on the API keys page,
where you can revoke it; Claude then asks you to connect again. When it expires, the same happens.

## Claude Code

```sh
claude mcp add --transport http --scope user dashpost https://your.site/dashboard/_api/v1/mcp
```

Then run `/mcp` in Claude Code and choose **dashpost → Authenticate**: the login opens in your browser.

Where no browser is available (cloud sessions, CI), give the connector a key instead, from an environment
variable, in `.mcp.json`:

```json
{
  "mcpServers": {
    "dashpost": {
      "type": "http",
      "url": "https://your.site/dashboard/_api/v1/mcp",
      "headers": { "Authorization": "Bearer ${DASHPOST_KEY}" }
    }
  }
}
```

Or use the command-line client and skill: see [Cloud environments and schedules](/use/agents/).

## What Claude can do

| Tool | Does |
|---|---|
| `whoami` | what the connection may do: mode, dashboards, expiry |
| `list_dashboards` | the dashboards it covers, with address and current version |
| `get_dashboard` | the files of a version (text with content) |
| `list_versions` | the version history |
| `dashboard_template` | the rules for writing a dashboard, and starter files |
| `publish_dashboard` | publish files as a new version (`dry_run` validates only; `keep_other_files` changes only the files sent) |
| `rollback_dashboard` | make another kept version current |

The server checks everything, exactly as for a script: the key's mode and dashboards, file types and sizes,
`dashboard.json`, and the rate limits.

## Schedules

Scheduled tasks can use the connector too, where the app lets them use connectors. If a task only refreshes
numbers, and especially if it reads web pages, e-mail or other untrusted text, add a second connector (for example
`dashpost-data`) and choose **Only update data** for just that dashboard when you connect it. Then even a task
tricked by something it read can only change numbers, which a rollback undoes.

## For the server owner

The connector is on when the API keys page is: `dashpost serve` needs `DASHPOST_ORIGINS`, the dashpost-auth secret
and `DASHPOST_SELF_SERVICE` not set to `0`. nginx must pass `/.well-known/oauth-authorization-server` and
`/.well-known/oauth-protected-resource` to `dashpost serve`: the snippet from `dashpost setup` does (since 0.3.0).
Check with `curl -s https://your.site/.well-known/oauth-authorization-server`. The Claude apps connect from
Anthropic's servers, so the site must be reachable from the internet (the dashboards stay behind the login).
