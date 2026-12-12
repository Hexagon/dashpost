---
title: Connect Claude
nav_title: Connect Claude
parent: Using dashpost
nav_order: 4
---

dashpost is a **connector** for Claude (an MCP server). Add it once, and Claude can create, update and roll back
dashboards from any chat, in the Claude apps as well as in Claude Code. You need no environment variables and no
skill.

The address of the connector is your site plus `/dashboard/_api/v1/mcp`, for example
`https://your.site/dashboard/_api/v1/mcp`. The **API keys** page shows it, ready to copy.

## Claude apps (claude.ai, Desktop, mobile, Cowork)

1. On your site's **API keys** page, create a key. Choose what Claude may do (*Create and change dashboards*, or
   *Only update data* for dashboards that exist), which dashboards (`*` for all, or names like `sales, team-*`)
   and for how long. Copy the key (`dpk_…`); it is shown once.
2. In Claude: **Settings → Connectors → Add custom connector.** Name: `dashpost`. URL: the address above.
3. Under **Authentication**, choose **no login** (the last option). Claude warns that the server asked for a login
   when it checked it; that is expected, since the key comes next.
4. Under **Request headers**, add one header:

   | Header name | Value |
   |---|---|
   | `Authorization` | `Bearer dpk_…` (the word `Bearer`, a space, then your key) |

   Keep it marked as required, and save.
5. In a chat, turn the connector on (the tools menu) and ask:

   ```text
   Publish a dashpost dashboard called "sales" that shows monthly sales per region from <source>,
   as a table and a bar chart.
   ```

   Claude answers with the dashboard's address and the version.

Claude stores the header value and never shows it again. To change what Claude may do, or when the key expires,
create a new key and edit the connector's header. Revoking the key on the API keys page cuts Claude off at once.

In Team and Enterprise plans, an owner adds the connector under **Organization settings → Connectors** first.

**Alternative: log in instead of a key.** Choose **Log in now** under Authentication and leave the headers empty.
Claude then opens your site: log in, choose what Claude may do, and click **Allow**. This creates a key named after
the app (`claude`), listed on the API keys page. It needs the OAuth locations in nginx (see the end of this page).

## Claude Code

```sh
claude mcp add --transport http --scope user dashpost https://your.site/dashboard/_api/v1/mcp
```

Then run `/mcp` in Claude Code and choose **dashpost → Authenticate**: the login opens in your browser. Or give it a
key directly: add `--header "Authorization: Bearer dpk_…"` to the command.

Where no browser is available (cloud sessions, CI), take the key from an environment variable in `.mcp.json`:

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
