# ADR-044: `over sync` completes an applied overlay

## Status

Accepted. Amends [ADR-011](011-plan-then-execute-reconciliation.md) and
[ADR-034](034-a-cached-list-of-applied-overlays-limits-what-doctor-and-status-inspect.md).

## Context

`over sync` only refreshed virtual checkouts. After pulling a source repository that
had gained a link, a template, a managed block, a declared repository or an overlay
in `uses`, users had to run `over apply` too, and had to know when.

## Decision

1. `over apply` is for the first application. On an applied overlay, `over sync`
   also adds everything missing from the target.
2. Both commands deploy with one engine, `src/deploy.rs`. `over apply` stops at the first
   obstacle. `over sync` reports each obstacle as blocked and continues with the rest.
3. `over sync` never applies an overlay without consent. A selected overlay that was
   never applied is blocked, and `--all` leaves it out. For a new overlay in `uses`, sync
   asks; without a terminal it is blocked.
4. An overlay counts as applied only with proof: the cached list, a checkout record, a
   matching link or content, or the Git association of a declared repository. `over status`
   and `over doctor` treat doubt as applied, because they only read. Sync writes, so it
   treats doubt as not applied.
5. `post-apply` hooks run in sync only for overlays it applies for the first time.
   `post-sync` hooks run at the end of every successful sync. `over sync --install` runs
   the install hooks.
6. An existing declared repository receives its declared settings, without fetch, merge
   or push. A changed `tag` or `rev` moves it only if it has no uncommitted changes and no
   commit would be lost.
7. `--push-only` adds nothing to targets.

## Consequences

- A sync can contact the network without `--pull`, to clone a missing repository.
- A link deleted by hand is created again by the next sync.
- Commands to repeat when files change, such as `fc-cache`, belong in `post-sync`, and
  also in `post-apply` when they are needed at the first application.
- Links whose source file was deleted from the overlay are still not removed.
