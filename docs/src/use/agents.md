---
title: AI agents and scheduled tasks
nav_title: Agents and schedules
parent: Using dashpost
nav_order: 4
---

dashpost was built for this: Claude builds a dashboard or collects numbers on a schedule and publishes them, and
you look at the result in the browser, with every earlier version one click away in the dropdown.

## Connect Claude (once)

The [API keys](/use/) page shows these with your key filled in, ready to copy.

**1. The key, as environment variables**

```text
DASHPOST_URL=https://your.site/dashboard/_api/v1
DASHPOST_KEY=dpk_…
```

| Where Claude runs | Put them in |
|---|---|
| Claude Code on the web, cloud sessions and scheduled tasks | the environment's settings → **Environment variables**; also allow network access to your site's host |
| Claude Code on your machine | your shell profile, or `"env"` in `~/.claude/settings.json` |

**2. The skill**

The skill teaches Claude the whole job: get the client, check the key, create or download a dashboard, validate,
publish, report the link, and what each error means. Your server hands out the version that matches it, to anyone
with a key:

```sh
mkdir -p ~/.claude/skills/dashpost && curl -fsS -H @<(printf 'Authorization: Bearer %s\n' "$DASHPOST_KEY") \
  "$DASHPOST_URL/client/dashpost-skill" -o ~/.claude/skills/dashpost/SKILL.md
```

| Where Claude runs | Install it |
|---|---|
| your machine | run the command once in a terminal |
| a repository's sessions | save the file as `.claude/skills/dashpost/SKILL.md` in the repository and commit it |
| cloud sessions and scheduled tasks without the file in a repository | let the session run the command itself: put the sentence below first in the prompt |

```text
If the dashpost skill is not installed, install it with the command from $DASHPOST_URL/client/dashpost-skill
(curl with "Authorization: Bearer $DASHPOST_KEY", saved to ~/.claude/skills/dashpost/SKILL.md) and read the file.
```

Don't put the command in a cloud environment's **Setup script**: the setup script runs without the environment's
variables, so `$DASHPOST_KEY` is empty there and the server answers 401. With `curl -f` that failure is easy to
miss, and sessions then start without the skill.

**3. Ask**

```text
Use the dashpost skill to publish a dashboard called "sales" that shows monthly sales per region from
<source>, as a table and a bar chart.
```

Claude answers with the dashboard's address and the version.

## On a schedule

Create a scheduled task in the same environment and describe the job. A scheduled task starts a fresh session,
so let it install the skill first. For example:

```text
Every Monday: update the "sales" dashboard with the dashpost skill. If the skill is not installed, fetch it
from $DASHPOST_URL/client/dashpost-skill with the key in $DASHPOST_KEY, save it to
~/.claude/skills/dashpost/SKILL.md and read it.
1. Fetch last week's figures from <source> and write them as a JSON array of
   {"month": "YYYY-MM", "region": "...", "value": number} to /tmp/sales/data/sales.json.
2. Validate with --check, then publish with the note "Week <ISO week>".
3. Reply in three lines: what changed since last week, the new version, or the error the API gave.
```

Run it once by hand and open the dashboard. Each later run adds a version; the dropdown shows the whole history.

A scheduled task's prompt can only be changed where it was made: on its page under scheduled tasks, or in the
conversation it posts into. Another session cannot edit it, so keep the dashpost steps short and let the skill
carry the details; then a newer skill improves every task without touching the prompts.

**Which key for a schedule?** If the task only refreshes numbers, give it a *data only* key for that dashboard:
then even a task tricked by something it read can only change numbers, which a rollback undoes. Make the page
itself with a full key in a normal session first.

The simplest setup is a separate environment for scheduled tasks whose `DASHPOST_KEY` is the data key. If the
same environment also needs a full key for interactive work, store the data key in a second variable (say
`DASHPOST_DATA_KEY`) and tell the task to use it, for example: *"Use the data key: run every dashpost-push command
as `DASHPOST_KEY="$DASHPOST_DATA_KEY" /tmp/dashpost-push …`, and fetch the client and the skill with
`$DASHPOST_DATA_KEY`."* A prefix like that does not reach a `curl` on the same line, whose `$DASHPOST_KEY` is
expanded first, so name the data key variable in the curl itself. Check which key a session uses with
`/tmp/dashpost-push --whoami` (`"mode": "data"`).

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
