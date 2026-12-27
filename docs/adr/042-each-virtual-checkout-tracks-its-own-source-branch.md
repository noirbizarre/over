# ADR-042: Each virtual checkout tracks its own source branch

## Status

Accepted. Amends [ADR-040](040-virtual-checkout-staging-stays-out-of-the-source-index.md)
and [ADR-041](041-over-commit-records-on-a-host-branch.md), which assumed that
every virtual checkout follows the branch checked out in the source repository.
Amended by [ADR-043](043-the-default-source-branch-is-configurable.md), which adds
the `branch` setting.

## Context

To try a change to one overlay on a branch, users had to check that branch out in
the source repository. Every other checkout and every symlinked overlay then
followed it. See [issue #531](https://github.com/noirbizarre/over/issues/531).

## Decision

1. Branches are ordinary Git branches of the source repository. Over records only
   which one each overlay tracks, in `virtual_checkout.toml`, so the choice stays
   on one machine.
2. An overlay without a choice tracks `origin/HEAD` when a local branch of that
   name exists, and the checked-out branch otherwise.
3. `host/<hostname>` collects the commits of one branch, recorded in the symbolic
   reference `refs/over/host-owner`. Any other branch uses
   `host/<hostname>@<branch>`, because Git does not allow
   `host/<hostname>/<branch>` next to `host/<hostname>`.
4. Staging is kept per tracked branch, under `refs/worktree/over/staged` and
   `refs/worktree/over/staged-on/<branch>`. For a branch that is not checked out,
   the staged view is built on the branch's commit instead of the source index.
5. `over sync` fast-forwards a branch that is not checked out by moving its
   reference. When another worktree has it checked out, Git merges there.
6. `over sync --pull` and `--push` keep covering only the checked-out branch.

## Consequences

- A repository with a remote and another branch checked out now synchronizes
  unconfigured overlays with the remote's default branch.
- Descriptors and settings are still read from the checked-out source files.
- `over switch` is refused when encryption rules differ between the branch and the
  checked-out one, because rules can be read from the checked-out files.
- Older versions of Over refuse to read the state file, which has a new schema
  version.
