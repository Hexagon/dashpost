---
title: Versions and rollback
nav_title: Versions
parent: Using dashpost
nav_order: 3
---

Every publish becomes a new, **immutable** version, named after the time in UTC:

| URL | Shows |
|---|---|
| `/dashboard/sales/` | the current version |
| `/dashboard/sales@2026-12-12-140545/` | exactly that version, forever (until it is pruned) |

Each dashboard has a dropdown with its versions, their dates and notes. Old versions show a banner with a link to
the current one. The server keeps the 20 latest versions per dashboard by default; the owner can pin versions to
keep them longer.

```sh
dashpost-push --versions sales                       # list, newest first
dashpost-push --get sales 2026-12-12-140545 ./old    # download a version
dashpost-push --rollback sales 2026-12-12-140545     # make it current again
```

Rolling back only moves the pointer, so you can roll forward again the same way. A mistake is never fixed by
editing a version: publish a new one, or roll back.
