# ADR-034: A cached list of applied overlays limits what doctor and status inspect

## Status

Accepted. Builds on the "not applied" rules of `over doctor` described in
[ADR-024](024-doctor-aggregates-diagnostics-and-repairs-only-its-own-corruption.md).

## Context

`over doctor` reports an overlay only when it is applied, used by an applied
overlay, or expected to be applied (the configured `host_overlay`, or an overlay
named by a virtual checkout record of the same collection). To find out which
overlays are applied, doctor ran the full health inspection on every overlay.
`over status` with no name and `over status --all` did the same. On a collection
of 126 overlays in `checkout` mode this took about 17 seconds.

Whether an overlay is applied is cheap to know for most overlays, and rarely
changes between two runs. Three constraints shape where that knowledge is kept:

- Read-only commands (`status`, `doctor`, `diff`) must not create or change state
  or lock files. `docs/commands/doctor.md` states this under "Diagnostic writes".
- A stored answer can be wrong: after a manual edit, a restored backup, a
  deployment made from another machine, or a command that does not update it.
  Wrongly answering "applied" only costs time. Wrongly answering "not applied"
  hides an overlay and its problems.
- Overlays in `symlink` mode have no virtual checkout record, so nothing other
  than their targets proves they are applied.

## Decision

### The list is a cache, in its own file

The list is stored in `applied_overlays.toml` under `$XDG_CACHE_HOME/over`, as a
versioned `StateFile` like the other state documents. It holds, for each pair of
collection root and target directory, the names of the applied overlays. Each name
carries the time it was recorded and one witness path: the first target the overlay
deploys that is neither a plain directory nor a virtual checkout.

The list is not added to `virtual_checkout.toml` because:

- That file lives in `state_dir`, where losing a file can permanently lose a
  checkout's comparison base. The list can always be rebuilt, so it belongs in
  `cache_dir`, whose contents "nothing may depend on".
- A new schema version of that file would make older binaries refuse to read the
  only copy of the checkout bases.
- It only covers checkout mode.

Scope is the physical path of the collection root and the physical path of the
target directory. The same overlay applied to two targets has two entries, and a
list written for one collection is ignored by another. This is the same
physical-path ownership test that doctor already uses for checkout records.

### Who writes it

- `over apply` adds every overlay it deployed, including overlays reached through
  `uses`, after the deployment succeeded. It creates the file when it is absent.
  It writes nothing for `--dry-run` or `--read-only`.
- `over unapply` removes the overlay, only when no entry was left in place. It
  never creates the file.
- `over doctor --refresh` inspects every overlay and rewrites the entries for the
  current collection and target, and prints the overlays it added and removed.
- A failure to write the list is a warning. It never fails an apply or an unapply.
- `over status`, `over doctor` without `--refresh`, and `over diff` only read. They
  create no file, directory or lock.

### The list is a shortcut, never proof of absence

An overlay is inspected when any of these is true:

1. It is in the list and its witness path still exists. A witness that cannot be
   read for a reason other than "not found" keeps the overlay in.

2. It is expected: the configured `host_overlay`, or one named by a checkout
   record of this collection. An expected overlay that is not applied stays an error.

3. A probe finds evidence that it is deployed. The probe builds the overlay's own
   entries as reporting does and looks for:
    - for a checkout entry, a virtual checkout record (an existing destination
      may be a shared directory),
    - for any other entry that is not a plain directory, an existing target, and
    - a malformed `.git/info/exclude` block, which doctor reports whether or not
      the overlay is applied.

    An overlay with no entries of its own, and any overlay whose entries cannot be
    built or read, counts as having evidence, so that its failure is reported.

4. An applied overlay uses it, directly or not.

The probe is what makes a missing, unreadable, stale or incomplete list safe: an
overlay deployed by hand, by another machine, or by a command that does not update
the list (`over add`, `over sync`, `over git mount`) is still found. It costs a
build of the entries and a few file system calls per overlay, instead of the
content and Git comparison of a health inspection. It builds entries without the
per-entry Git validation of the deployment build, because that validation spawns
Git once per checkout entry.

When the file is missing, unreadable, from a newer version or for another scope,
the list is treated as empty and the probe decides. It never means that nothing is
applied.

### Selecting overlays in `over status`

Only `over status` with no name and `over status --all` use the list. They leave
out overlays that none of the rules above selects and print how many they left out.
A name or a path selects exactly what it names, whether or not it is applied. When
every overlay is left out the command prints "No applied overlays found."

This changes `over status --all`: it no longer prints a report for an overlay
that is not applied. Its help text said "every overlay".

## Consequences

- On a collection where most overlays are not applied, `status --all` inspects the
  applied overlays and probes the others. The probe is cheaper than the inspection,
  but it is not free: it still builds each overlay's entries.
- Doctor spends the same time on lint, encryption checks and the overlays that are
  applied. The list reduces only the inspection of overlays that are not applied.
- A deployment made without `apply` is found by the probe on every run until
  `over doctor --refresh` (or an apply of that overlay) lists it. It is correct but
  not accelerated.
- The list can be deleted at any time. `over doctor --refresh` or the next apply
  rebuilds it.
- An entry whose witness path was removed is ignored on the next read. An overlay
  that only deploys checkouts has no witness, so its entry stays until an unapply
  or a refresh; the only cost is that the overlay is still inspected. Entries of
  a collection that no longer exists are pruned on the next write.
- Tests that run `over apply` without setting `XDG_CACHE_HOME` write to the real
  cache directory. Entries for deleted collections are pruned on the next write.

## Alternatives rejected

- **Extend `virtual_checkout.toml`.** Mixes rebuildable data with irreplaceable
  data, raises its schema version for older binaries, and leaves symlink mode
  without an answer.
- **Treat the list as complete and skip everything else.** Faster, but an overlay
  applied by a path that does not update the list would be hidden, including its
  conflicts and broken links.
- **Let read-only commands populate the list.** Breaks the guarantee that status
  and doctor create no state.
- **A separate command to build the list.** `over doctor --refresh` is the
  existing place for verification, and apply and unapply keep the list current
  without it.
