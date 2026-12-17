# ADR-036: A checkout follows an overlay renamed in its source repository

## Status

Accepted.

## Context

A virtual checkout record stores the overlay name, the overlay's directory in the
source repository (`managed_path`) and a base commit (`base_oid`) whose tree holds
the files under that directory. Renaming `overlay-x` to `overlay-y` in the source
changes the first two values and leaves the base commit with the files at the old
path.

After a rename, `over sync` reported "virtual checkout association is broken" or
"checkout association differs from its source or mapping scope; unapply with the old
configuration before changing mappings". Unapplying removes the editable checkout
files, so a user who only renamed a directory risked their local edits.

Most commands read the base commit and `HEAD` with the same `managed_path`, so a
record that held two paths would have changed more than fifteen readers.

## Decision

`over apply` and `over sync` run one step before they build a plan or a desired tree:
`virtual_checkout::renamed::follow_renames`.

1. It lists records whose overlay directory no longer exists on disk. It ignores
   records that are being initialized, records of generated checkouts, records
   without a source repository, and records of other overlay collections.
2. For each, it looks at the overlay directories of the collection that belong to
   the same source repository. A directory matches when it did not exist in the
   base commit and at least half of the old directory's files (descriptors
   excluded) exist at the same relative paths in `HEAD`. A rename that also edits
   files still matches.
3. Exactly one match rewrites the record. Several matches stop the command with an
   error that lists them. No match changes nothing.
4. The rewrite changes `overlay`, `managed_path`, `base_oid` and the record's state
   key, and nothing else. `base_oid` becomes a new commit whose tree is the old base
   with the overlay directory moved to its new path. The old base is its parent.
   A reference `refs/over/renamed/<commit>` keeps the commit from `git gc`.
5. The command prints one line per record. With `--dry-run` it prints the line and
   writes nothing. With `--read-only` it does not run.

The state file keeps schema version 4: no field was added.

## Consequences

- A user renames an overlay in Git and runs `over sync`. Local edits, staged changes
  and source changes made in the same commit behave as before the rename.
- The step reads one file status per record on every run. Only a record whose
  directory is gone costs more.
- The source repository gains a commit and a reference under `refs/over/renamed/`
  for each followed rename. They are not on any branch.
- `over sync --dry-run` after a rename prints what would follow and can then report
  the old record as broken, because the tree is built from records not yet rewritten.
- A rename that is not committed, a rename of a generated checkout, and a record
  without a source repository are not followed. The user unapplies and applies again.
- Overlays that list the renamed overlay in `uses` are not changed. They fail to
  resolve it, as they did before.

## Alternatives rejected

- **A `base_managed_path` field in the record.** It needs a new schema version and a
  change in every reader of `base_oid`; a missed reader would report every file as
  added.
- **An explicit command such as `over rename`.** The user renames with Git, so the
  command could be forgotten, and the failing commands could only tell the user to
  run it.
- **Matching by file content hash only.** A rename together with an edit would not
  match.
- **Asking before rewriting.** The match is checked against the file lists and the
  rewrite keeps every file, so the question would not protect anything.
