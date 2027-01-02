# `over log`

Show the git history behind a
[virtual checkout](../adr/022-virtual-checkout-materialization.md)-materialized
overlay — including commits made via [`over commit`](commit.md) — without
needing to `cd` into the overlay's source repository and run `git log`
yourself. A commit made by `over commit` appears after
[`over sync`](sync.md#the-host-branch) has brought it into the branch the overlay
[tracks](branch.md#the-branch-an-overlay-tracks).

```text
Usage: over log [OPTIONS] [NAME_OR_REVISION]

Arguments:
  [NAME_OR_REVISION]  Select an overlay or Git revision/range (overlay names take precedence)

Options:
  -H, --home <HOME>        Configuration and overlays root [env: OVER_HOME=]
  -o, --overlay <OVERLAY>  Select an overlay explicitly, interpreting the positional argument as a revision
  -d, --debug              Toggle debug traces
  -r, --target <TARGET>    Set the target directory (defaults to ~) [env: OVER_TARGET=]
  -n, --limit <LIMIT>      Maximum number of commits to show [default: 20]
  -v, --verbose            Toggle verbose output
      --log-file <PATH>    Append operation diagnostics to a private file
      --color              Always use color
      --no-color           Never use color
  -h, --help               Print help
```

## Scope

An explicitly named overlay includes all its virtual checkout units,
including mapped directories. Current-directory inference selects the actual
owning unit, including destinations outside the base target. A residual
checkout's history excludes its independently mapped source directories.

- With an overlay name or `--overlay NAME`: shows commits touching that
  overlay's managed paths. Errors if the named overlay isn't
  checkout-materialized.
- Without an overlay name: [infer the overlay from context](../usage/selection.md), then
  select its containing virtual-checkout unit or all its units when outside a
  checkout. With ambiguous context, no contextual candidate, or an inferred overlay
  without checkout units, fall back to the whole repository containing the
  configured Over home. The host overlay is never selected implicitly; name it
  explicitly to scope history to it. Invalid authoritative configuration still
  reports an error.

History resolves source ownership without validating deployment permissions or
reading privileged destination contents, so it does not request sudo access.
Generated checkouts are filtered by source names, including templates, rather
than their rendered output names; reading history does not render their contents.

Path filtering compares each commit's tree with its first parent (or an empty
tree for the initial commit). Commits changing only unrelated paths are skipped,
and the limit applies after filtering. This does not reproduce Git's path-history
simplification. Empty commits are omitted, including in whole-repository history.

## Revisions and ranges

```sh
over log                         # Tracked branch history, inferred scope or repository fallback
over log main                    # main..HEAD (branch shorthand)
over log main..HEAD               # Commits reachable from HEAD but not main
over log v1.0..HEAD               # Changes since a tag
over log HEAD~5..HEAD             # The last five commits on a linear history
over log main...feature           # Commits unique to either side
over log --overlay dotfiles main..HEAD
over log dotfiles                # All tracked-branch history touching this overlay
```

Without a revision, history starts at the branch the overlay
[tracks](branch.md#the-branch-an-overlay-tracks), and at `HEAD` for the
whole-repository fallback. An explicit revision is read as Git reads it, so `HEAD`
and an omitted range endpoint mean the source repository's checked-out branch.

Existing overlay names take precedence over positional revisions. Use an explicit
range such as `main..HEAD` when a branch shares an overlay's name, or use
`--overlay NAME` to select a scope and interpret the positional argument strictly
as a revision. Existing but invalid overlay configurations report an overlay error.

Only standalone branch references (local or remote) are shorthand for
`BRANCH..HEAD`. `HEAD`, commit IDs, standalone tags, and expressions such as
`HEAD~5` show history reachable from the specified commit, following Git semantics.
Git's reference resolution precedence applies when branch and tag names collide.
Annotated and lightweight tags are both supported.

Two-dot ranges exclude everything reachable from the left side; three-dot ranges
show both sides with all shared merge-base history excluded. Omitted range
endpoints default to `HEAD`, as in Git. Revisions are resolved in the repository
backing the selected or inferred checkout scope, even when the checkout target
has no `.git` directory. Path filtering and `--limit` still apply to ranges.

The command accepts one commit-ish expression or two-/three-dot range supported
by libgit2, including ancestry expressions. Multiple revision arguments,
exclusion lists, and set-expanding suffixes (`^@`, `^!`, `^-`) are not supported.
Invalid revisions, unsupported expressions, and objects that cannot be peeled to
commits report an error.

## Presentation

The history heading uses cyan for an overlay or blue for a Git repository.
Each compact commit line includes a magenta short SHA, emphasized subject,
branch/tag decorations when present, and quieter author and absolute date
metadata. `HEAD -> branch`, detached `HEAD`, and `tag: NAME` labels remain readable
without color. Dates use the commit's recorded timestamp and UTC offset.

The history follows the [color rules](index.md#colors) of every command: redirected
output is plain unless `--color`, `FORCE_COLOR` or `CLICOLOR_FORCE` enables colors.

Every commit is read directly via `git2` — no shelling out to `git`.

See [ADR-022](../adr/022-virtual-checkout-materialization.md) for the full
design rationale.
