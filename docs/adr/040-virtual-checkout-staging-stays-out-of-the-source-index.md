# ADR-040: Virtual checkout staging stays out of the source index

## Status

Accepted. Amends [ADR-025](025-directory-mappings-and-checkout-staging.md), which had
`over add` stage snapshots in the source repository's Git index.

Amended by [ADR-042](042-each-virtual-checkout-tracks-its-own-source-branch.md) on
which branch staging is kept for.

## Context

`over add` in a virtual checkout wrote the staged content to the source repository's
index and left that repository's files unchanged. `git status` there listed each file
as staged, and also as modified in the opposite direction, although nobody had edited
the source repository. A plain `git commit` recorded the staged content and left the
source files out of date, and `over sync --pull` refused to run on the dirty index.

## Decision

1. Over records what it staged under `refs/worktree/over/staged`. The ref points to a
   commit whose tree is the staged view and whose parent holds the source index that
   view was built on. Each linked worktree of the source repository has its own ref.
2. The staged view that virtual checkout commands read is the current source index
   with the difference between those two trees applied on top. Entries staged by Git,
   by `over add --crypt`, or by an earlier version of Over therefore stay visible.
3. Commands that change staging build that view in `<git-dir>/over/index`, and record
   it only if the source index still holds what the view was built on.
4. `over commit` brings the committed paths of the source index up to the new commit
   and drops what was staged for them.
5. `over restore --staged` also unstages the selected paths in the source index.
6. `over add --crypt` keeps staging in the source index, because encryption writes the
   policy and the ciphertext to the source files too.

## Consequences

- `git status` in the source repository stays clean after `over add` and `over mv`.
- `git diff --cached` and `git commit` in the source repository no longer see what Over
  staged. Use `over diff --staged` and `over commit`.
- The ref keeps staged content from being removed by `git gc`.
- An older version of Over does not read the ref. Commit staged content before going
  back to one.
- A source commit that changes a staged file leaves the staging in place. `over commit`
  and `over sync` refuse until the file is unstaged or the two agree.
