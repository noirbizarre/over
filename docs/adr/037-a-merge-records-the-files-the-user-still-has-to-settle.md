# ADR-037: A merge records the files the user still has to settle

## Status

Accepted.

## Context

A virtual checkout file is in conflict when the target and the source repository both
changed it since the checkout's base commit (`base_oid`), to different content. `over
sync` and `over status` reported that a conflict existed, but not which files were in
conflict. A user could not tell what to resolve, and had no way to merge: `over commit`
refuses a conflicting file, and `over restore` discards the user's edit.

A merge needs the base version, and the base version exists only while `base_oid` has
not moved. A merge that writes conflict markers into the target has to move
`base_oid` to the source revision, because the user's file now contains the source's
changes. Once `base_oid` moves, the comparison that found the conflict reports none,
and a file that still holds markers looks like an ordinary local edit that
`over commit` would record.

## Decision

1. Conflicting files are part of the inspection result. The three-way comparison
   already computed them; the result now keeps them, so `over status` and `over sync`
   name each file with its source path, and `over status` marks it `UU`.
2. `over sync --merge` and `over sync --mergetool` merge each conflicting text file,
   apply the source's other changes as an ordinary pull does, and move `base_oid` to
   the source revision. The merge runs inside the same step as the pull, under the same
   state lock, and writes the target files only after every other change succeeded.
3. A file that did not merge cleanly is added to `unresolved` in the checkout's
   record (`virtual_checkout.toml`). The field is optional and omitted when empty, so
   older records load unchanged and the state version does not change.
4. A file in `unresolved` is reported as a conflict by `over status` and `over sync`,
   and `over commit` refuses it, exactly as for a three-way conflict. `over add` (whole
   file) and `over restore` (worktree) remove it from `unresolved`. Over does not
   inspect the file for conflict markers, as Git does not when a user runs `git add`.
5. Files that cannot be merged as text keep the target's version and are recorded in
   `unresolved` too. These are binary files, files deleted on one side and edited on the
   other, symbolic links, and files whose executable bit changed differently on both
   sides.
6. `--mergetool` runs `git mergetool` in a scratch repository that holds the base,
   target and source versions as an unmerged path. This reuses Git's tool library and
   the user's `merge.tool` and `mergetool.*` settings without copying them. The scratch
   repository sets its own identity, disables signing and hooks, and ignores
   `GIT_DIR` and related variables, so it cannot touch the user's repositories.

## Consequences

- A user sees which files conflict and can resolve them with the tools they use for
  Git.
- The checkout record gains one optional field. A record written by a newer version
  with `unresolved` set is read by an older version without error, but the older
  version does not report those files.
- `--mergetool` needs `git` on the path and a terminal.
- `over add --patch` does not clear `unresolved`: partial staging does not say that
  the whole file is settled.
- A merge that is interrupted after it wrote files but before it saved the record can
  leave conflict markers in a file that the next `over sync --merge` merges again.
  The interval is short and no recovery step exists yet. This is not known to have
  happened.
