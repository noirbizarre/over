# ADR-041: `over commit` records on a host branch

## Status

Accepted. Amends [ADR-022](022-virtual-checkout-materialization.md), which had
`over commit` advance the source repository's `HEAD` and write the committed files.

Amended by [ADR-042](042-each-virtual-checkout-tracks-its-own-source-branch.md) on
which branch host commits build on and are brought into.

## Context

`over commit` in a virtual checkout created a commit on the source repository's
current branch and rewrote the source files. Overlays deployed as symlinks read
those files, so a commit made from a checkout changed them at once. The command
also had to merge the commit with whatever was being edited in the source
repository.

## Decision

1. `over commit` records on the local branch `host/<hostname>`, which no worktree
   checks out. Characters of the hostname other than ASCII letters, digits, `-`
   and `_` become `-`.
2. Virtual checkouts read the host branch while it holds commits that `HEAD` does
   not have, and `HEAD` otherwise.
3. Configuration is still read from the source files, and symlinked overlays still
   link to them.
4. `over sync` rebases the host branch onto `HEAD` in memory, unless
   `--push-only` is set, then fast-forwards `HEAD` to it with Git, unless
   `--pull-only` is set.
5. A rebase conflict leaves both branches unchanged and names the files. The user
   resolves it with `git rebase`.
6. Git's own rules decide whether the fast-forward can update the source files. A
   source file that already holds the committed content, or that nobody edited but
   that new protection attributes make Git report as modified, does not block it.
7. Over pulls and pushes only the branch checked out in the source repository. It
   never pushes the host branch.

## Consequences

- `HEAD` and the source files do not change until `over sync`. Symlinked overlays
  and `over log` show a checkout commit only from then on.
- `over commit` no longer asks for confirmation before updating source files, and
  succeeds while they are being edited. `over sync` reports the edit instead.
- While the host branch has commits of its own and `HEAD` has moved, `over status`,
  `over diff` and `over apply` do not show the new `HEAD` commits to checkouts until
  `over sync` rebases the host branch.
- `over commit` is refused while the host branch is checked out.
- A rebase keeps the previous host commit under `refs/over/rebased/`, because
  checkouts recorded it as their base. Over does not remove these references.
- The committed source files get the permissions Git gives them. `over commit`
  used to keep a private mode such as `0600` on a source file.
