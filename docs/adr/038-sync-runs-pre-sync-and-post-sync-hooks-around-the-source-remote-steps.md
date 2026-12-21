# ADR-038: Sync runs pre-sync and post-sync hooks around the source remote steps

## Status

Accepted. Extends [ADR-027](027-installation-is-an-opt-in-hook-event.md) with two
events dispatched by `over sync`.

## Context

Users who keep a source repository on a remote run commands before and after
`over sync`: checking that a tool is installed before the pull, or validating
deployed files before the push publishes them. Lifecycle hooks only existed for
`init` and `apply`, so these steps lived in shell wrappers around the command.

## Decision

Add `hooks.pre-sync` and `hooks.post-sync`, valid in the root descriptor and in
overlay descriptors, with the same entries as `post-apply`.

1. `pre-sync` runs after overlay selection and before the source pull. A failure
   stops sync while the source repository is unchanged.
2. `post-sync` runs after local reconciliation succeeds and before the source push.
   It does not run when an overlay needs attention. A failure stops sync before the push.
3. For each event, root hooks run once, then every selected overlay and its
   dependencies run dependency-first, as in apply. `--no-uses` skips dependencies.
4. `--dry-run` and nested execution run no hooks. `--pull-only` and `--push-only`
   do not change dispatch.
5. Hooks receive the existing lifecycle variables, with `OVER_HOOK_EVENT` set to the
   event name. Sync adds no variables about its results.

`pre-sync` reads descriptors before the pull, because the pull is what it guards.
A pull can change those descriptors, so `post-sync` hooks come from the updated ones.

## Consequences

A failing `post-sync` hook keeps commits unpublished, so a check can block a push.
A failing hook does not undo local reconciliation. A hook that edits the source
repository during `pre-sync` can make a following pull refuse a dirty worktree.
