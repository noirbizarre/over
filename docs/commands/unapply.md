# `over unapply`

Remove a given overlay's own entries from the target: unlink files and
directories `over apply` created there, and remove owned checkouts subject to
their disposal safeguards. The overlay source itself is never touched.
Reapply reconstructs the current configured projection, not historical user data.

When replacing a legacy symlink deployment, run `unapply` with the old
configuration at its original source path before moving or swapping the
repository or changing its layout.

```text
Usage: over unapply [OPTIONS] [OVERLAY]

Arguments:
  [OVERLAY]  Name of the overlay to unapply (otherwise infer active context or choose interactively)

Options:
  -H, --home <HOME>       Configuration and overlays root [env: OVER_HOME=]
  -r, --target <TARGET>   Set the target directory (defaults to ~) [env: OVER_TARGET=]
  -d, --debug             Toggle debug traces
  -n, --dry-run           Report what would be removed without removing anything
      --discard-checkout  Discard owned real checkouts, including local files and Git history
  -v, --verbose           Toggle verbose output
      --log-file <PATH>   Append operation diagnostics to a private file
      --color             Always use color
      --no-color          Never use color
      --no-prompt         Disable prompts; require --yes and leave unapproved risky checkouts untouched
      --yes               Approve unapply without approving real-checkout disposal
      --sudo              Use sudo to read protected targets, to infer the overlay and for --dry-run
  -h, --help              Print help
```

When `OVERLAY` is omitted, [infer active context](../usage/selection.md).
Missing context or equally strong overlay candidates can offer interactive selection
with terminal stdin and stderr, unless `--no-prompt` is set; otherwise name the
overlay explicitly. Ownership conflicts and ambiguous source mappings remain errors.
The configured `host_overlay` is not a fallback, even with `apply.default_to_host` enabled.

An explicit `OVERLAY` retains the configured host's
[data context](../configuration/overlay.md#consumer-metadata-data) for path rendering.
Only the selected overlay's own entries are removed.

After displaying the report, unapply asks for confirmation, defaulting to No.
Interactive confirmation requires terminal stdin and stderr. Use `--yes` to
approve in scripts, including with `--no-prompt`; `--no-prompt` alone refuses
before removal. Dry runs need no approval, and neither does an overlay that is
already unapplied.

This approval does not authorize real-checkout data/history loss: that still
requires its separate confirmation or `--discard-checkout`. For unattended
checkout disposal, supply both `--yes` and `--discard-checkout`.

## Example

```sh
over unapply apps/git --dry-run
over unapply apps/git
```

Without `--target` or `OVER_TARGET`, a virtual checkout is looked for under the target
root it was applied with.

Select the app itself to remove its files. Unapplying a host composition does
not recursively remove its shared app dependencies. See
[composition](../configuration/overlay.md#composition) and
[`over status`](status.md) before removing checkout entries with local changes.

## What it does

`unapply` does not use a historical apply log as removal authority.
It re-walks the overlay's current desired state and compares it,
read-only, against actual filesystem/git state using the reconciliation model
shared with `apply` and `status`. `diff` shares desired-state selection but
presents Git changes independently. Virtual checkouts also use their persisted
XDG association, verified against the current overlay, source and scope before
removal. `unapply` only
removes an entry that *still* matches exactly what the overlay would
materialize there right now:

- A file or directory symlink is removed only if it still points at the
  overlay's source. Anything else there (a real file, a symlink pointing
  elsewhere, a plain directory where a symlink was expected) is left
  untouched and reported.
- A generated artifact link is removed when it shows the current rendering, or
  when Over recorded deploying it and the generated file has not been edited
  since, including after a template or environment change. A link whose file was
  edited, or that Over has no record of, is retained and reported as requiring
  attention, and its host Git exclusions remain. Copy the edits you want to keep
  into the template, or inspect and remove the retained link manually. A link
  deployed by an earlier Over version has no record of its content, so reapply it
  first if the template has changed since.
- A managed block is removed from its file only if it still holds the content Over
  wrote, and the file is deleted when nothing else remains.
- A hard link is removed only if it still matches the overlay's source.
- A decrypted file is removed only if it still matches what the overlay's
  ciphertext decrypts to.
- A directory is removed only if it's already empty (a non-recursive
  removal) — never `rm -rf`. A directory that still holds anything else
  (unrelated user files, another overlay's content) is retained and reported
  as such.
- A real Git checkout (root or nested `git` entry) requires explicit disposal
  confirmation, default No, or `--discard-checkout`. This can discard local
  edits, ignored files, branches, stashes and Git metadata/history. Even clean
  status does not prove those are backed up. With `--yes --no-prompt` it is
  retained and reported. Foreign identities, independent checkout units and
  shared/external Git layouts cannot be overridden.
- A [virtual checkout](../adr/022-virtual-checkout-materialization.md) is
  removed only when it's fully applied: no local edits, and not behind the
  source repository. Anything else is left untouched — resolve with `over
  commit`/`over sync` first. Its recorded XDG association is dropped
  alongside it, so a virtual checkout later re-materialized at the same
  path starts fresh rather than being misread against stale history.
  For mapped layouts, only owned files and empty directories are removed;
  independently mapped destinations are protected. A dirty mapped checkout
  survives removal of a clean residual checkout around it.
  When protected contents keep the container directory in place, the report
  says the projection was removed and the directory retained. This counts as
  one successfully removed projection, not removal of the directory itself.

Removal proceeds deepest-target-first, so a directory that only ever held
overlay-managed content becomes empty (and is then removed) once its
contents are gone.

## Exit status

`unapply` exits with a failure status when it leaves an entry that needs attention,
including with `--dry-run`. Those entries are listed on `skip:` lines, or `locked:`
lines when ownership cannot be verified without unlocking.

## What it never does

- Recurse into `uses`. Only the named overlay's own entries are
  considered — unapplying a shared dependency could otherwise break
  another overlay that still `uses` it. Unapply a used overlay explicitly
  by name if that's what you want.
- Remove anything not recognizably its own: a foreign file, a changed
  symlink target, or a non-empty directory are always left alone, with no
  `--force` escape hatch (there's nothing to force through).
- Discard real-checkout data/history without separate explicit confirmation
  or `--discard-checkout`, or discard dirty virtual-checkout content at all.

After a complete removal, unapply takes the overlay off the list of applied overlays
that [`over apply`](apply.md#list-of-applied-overlays) keeps. An unapply that leaves
an entry in place, and `--dry-run`, leave the list unchanged.

There is no general backup or rollback. Symlinks and configured directories
can be recreated with apply, but discarded checkout-local data/history,
previous overwrite/absorb content, packages and hook effects are not restored.
See the [operation inventory and recovery limitations](../usage/safety.md).

See
[ADR-015](../adr/015-unapply-reuses-plan-classification-and-only-removes-safely-reversible-state.md)
for the full design rationale.
