# ADR-039: One overlay inference for every command, and a named file can be acquired

## Status

Accepted. Amends [ADR-029](029-virtual-checkouts-project-file-ownership.md) on who
can acquire an unowned file.

## Context

`over status` run from `~/.config/hypr` reported the overlay managing that
directory, while `over add apps/hex.lua` from the same place asked which overlay
to use. `add` looked only at the named file, and a new file beside managed files of
a virtual checkout had no neighbor evidence: a checkout is a single entry at its
target, so only that entry was compared.

## Decision

1. One function finds the obvious overlay for every command that infers one. It
   returns an overlay, a tie between candidates, or nothing.
2. Each command decides what a tie or nothing means: a picker, the host overlay,
   the whole collection, or an error.
3. The files a virtual checkout projects count as neighbors, like any managed file.
4. When the named paths end in a tie, the working directory breaks it, only in
   favor of one of the tied candidates.
5. A file named on the command line can be acquired by the overlay that was
   inferred, named, or picked. Adding a directory acquires unowned files only with
   a named or picked overlay.

`commit` keeps its own bounded inference. It selects several overlays at once and
reads only checkout records and parent directories.

## Consequences

`over add`, `over git add`, and `over mv` no longer ask for `--overlay` to take a
new file that the context attributes to one overlay. A wrong inference stages the
file in that overlay; `over restore --staged` unstages it, but the overlay keeps
ownership until it is unapplied.
