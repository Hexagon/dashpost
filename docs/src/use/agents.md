---
title: Cloud environments and schedules
nav_title: Cloud and schedules
parent: Using dashpost
nav_order: 5
---

dashpost was built for this: Claude builds a dashboard or collects numbers on a schedule and publishes them, and
you look at the result in the browser, with every earlier version one click away in the dropdown.

**In the Claude apps and in Claude Code on your own machine, use the [connector](/use/claude/):** it needs no key.
This page is for places where no one can log in: Claude Code cloud environments and their scheduled tasks, CI and
cron. There Claude uses a key, the command-line client and the dashpost skill.

## Connect a cloud environment (once)

Create a key on the **API keys** page. It shows these steps with your address and key filled in.

**1. The key, as environment variables**

```text
DASHPOST_URL=https://your.site/dashboard/_api/v1
DASHPOST_KEY=dpk_…
```

| Where Claude runs | Put them in |
|---|---|
| Claude Code on the web, cloud sessions and scheduled tasks | the environment's settings → **Environment variables**; also allow network access to your site's host |
| Claude Code on your machine | your shell profile, or `"env"` in `~/.claude/settings.json` (never a project's `.claude/settings.json`: it ends up in the repository) |

**2. The skill**

The skill teaches Claude the whole job: get the client, check the key, create or download a dashboard, validate,
publish, report the link, and what each error means. Your server hands out the version that matches it, without a
key (setup scripts don't see the environment variables, and the skill holds nothing secret):

```sh
mkdir -p ~/.claude/skills/dashpost && \
  curl -fsS https://your.site/dashboard/_api/v1/client/dashpost-skill -o ~/.claude/skills/dashpost/SKILL.md
```

| Where Claude runs | Run it |
|---|---|
| cloud environment | in the environment's **Setup script**, so every new session has the skill (the host must be allowed) |
| your machine | once, in a terminal |
| a repository's sessions | save the file as `.claude/skills/dashpost/SKILL.md` in the repository and commit it |

**3. Ask**

```text
Use the dashpost skill to publish a dashboard called "sales" that shows monthly sales per region from
<source>, as a table and a bar chart.
```

Claude answers with the dashboard's address and the version.

## On a schedule

Create a scheduled task in the same environment and describe the job. For example:

```text
Every Monday: update the "sales" dashboard with the dashpost skill.
1. Fetch last week's figures from <source> and write them as a JSON array of
   {"month": "YYYY-MM", "region": "...", "value": number} to data/sales.json.
2. Publish with the note "Week <ISO week>" (validate with --check first).
3. Reply in three lines: what changed since last week, the new version, or the error the API gave.
```

Run it once by hand and open the dashboard. Each later run adds a version; the dropdown shows the whole history.

**Which key for a schedule?** If the task only refreshes numbers, give its environment a *data only* key for that
dashboard: then even a task tricked by something it read can only change numbers, which a rollback undoes. Make
the page itself with a full key in a normal session first.

## Other schedulers

Any scheduler works, since publishing is one command. A GitHub Actions workflow, with the key as a secret:

```yaml
on:
  schedule: [{ cron: "17 6 * * 1" }]
jobs:
  publish:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: ./build-sales-data.sh            # writes site/data/*.json and dashboard.json
      - env:
          DASHPOST_URL: https://example.com/dashboard/_api/v1
          DASHPOST_KEY: ${{ secrets.DASHPOST_KEY }}
        run: |
          curl -fsS -H @<(printf 'Authorization: Bearer %s\n' "$DASHPOST_KEY") \
            "$DASHPOST_URL/client/dashpost-push" -o dashpost-push && chmod +x dashpost-push
          ./dashpost-push --note "Week $(date +%V)" sales ./site
```

Or cron on any machine, with the key in a file (`chmod 600`) named by `DASHPOST_KEY_FILE`.

## Keep keys safe

- A key that can create dashboards can publish JavaScript to your site: give it only to environments you trust.
  For tasks that read web pages, e-mail or other untrusted text, use a *data only* key for the dashboards they
  update.
- Keys live in environment variables or files, never in prompts, repositories or logs.
- Revoke a key that may have leaked on the API keys page; it stops working at once. The worst a data key can do
  is publish wrong numbers, which a rollback undoes.
