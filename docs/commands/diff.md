# `over diff`

Show Git changes for an overlay's managed paths. The default view shows
**unstaged changes**. Over leaves source files, target files, the source index,
and the virtual checkout's recorded base unchanged.

For virtual checkouts, use [`over restore`](restore.md) after inspection to discard
selected unstaged changes, unstage files, or recover a historical version.

```text
Usage: over diff [OPTIONS] [OVERLAY_OR_PATH]...

Arguments:
  [OVERLAY_OR_PATH]...  Diff overlays or matching source/target paths (defaults to active context, host_overlay, or all overlays)

Options:
  -H, --home <HOME>      Configuration and overlays root [env: OVER_HOME=]
  -r, --target <TARGET>  Set the target directory (defaults to ~) [env: OVER_TARGET=]
  -d, --debug            Toggle debug traces
      --no-uses          Skip dependency operations, retaining dependency data
  -a, --all              Diff every overlay, retaining configured host_overlay data
  -v, --verbose          Toggle verbose output
      --log-file <PATH>  Append operation diagnostics to a private file
      --color            Always use color
      --no-color         Never use color
      --staged           Show staged changes instead of unstaged changes
      --all-changes      Show both staged and unstaged changes
      --difftool         Use Git's configured difftool
      --sudo             Use sudo to read protected targets
  -h, --help             Print help
```

When `OVERLAY_OR_PATH` is omitted, [infer from context](../usage/selection.md), then use a configured
`host_overlay`. Ambiguous cwd context (such as a home directory shared by several
overlays) also falls back to the configured host. Without a configured host,
ambiguous context requires an explicit name or `--all`; with no matching context,
report on every overlay. `--all` selects every overlay regardless of context
or default. Ambiguous source mappings within an overlay remain errors.
Explicit `OVERLAY_OR_PATH` and `--all` retain the configured host's
[data context](../configuration/overlay.md#consumer-metadata-data). Each target resolves
its own metadata separately. `--no-uses` skips dependency entries, not their data.

Supply multiple overlay names, source paths, or destination paths. File paths select
the matching file; directories select their managed descendants. Relative paths
are resolved from the current directory. Names and paths are combined: named
overlays are diffed in full, and paths add matching files from other overlays.
Selected changes are combined into one diff; compatible scopes in the same
repository are presented together.
Path operands inspect their owning overlays rather than their dependent overlays;
unrelated overlay failures do not appear in the diff.
An exact overlay name takes precedence over a path; use `./` or an absolute path
to choose a path with the same spelling. Unmatched operands are errors. `--all`
may be combined with paths but not with overlay names.

Without `--target` or `OVER_TARGET`, a virtual checkout is looked for under the target
root it was applied with.

`--all` selects overlays; `--all-changes` selects both change views. The
`--staged` and `--all-changes` options are mutually exclusive.

## Symlink materialization

For file symlinks and whole-directory symlinks, editing the deployed content
already edits the source repository. Over runs Git's diff in that repository,
scoped to the selected overlay's managed source paths:

- `over diff NAME`: source index → source working tree, like `git diff`.
- `over diff NAME --staged`: source `HEAD` → source index, like `git diff --cached`.

Deleted source paths remain in scope. Unrelated repository changes, ignored
paths, and Over's control files are excluded. Untracked source files follow
normal Git diff behavior and do not appear until staged.

Missing, broken, or misdirected deployment links are path diagnostics, rather
than patches comparing linked content with an independent target copy. Source
changes can still be shown when deployment needs repair. Sources outside Git
receive a diagnostic explaining that no Git comparison is available.

### Rendered files

For templated symlink-mode files, diff compares the deployed content with the
rendered output. This corrective comparison is **current target → desired rendered
output**: removed lines are current content, and added lines are desired output.
The comparison header names this direction, and is printed only when a single
overlay is selected and no path is given without its overlay name. When several overlays
are selected, one header names those with comparisons instead. A missing target appears as an
addition.
This differs from checkout local-edit views, which compare a baseline to local content.
Inspection follows destination-file and parent-directory
symlinks, including links into another dotfiles repository, using the caller's
read access. This lets you compare an existing configuration before replacing it.
Unlike apply/unapply ownership checks, a foreign link or conflicting scaffold
does not prevent this read-only comparison. Inspection does not make those
paths owned by Over or authorize their replacement or removal.

## Protected targets

Without elevation, `diff` cannot compare a `sudo: true` target which your account
cannot read. `over diff --sudo` reads such targets through a read-only helper.

Their content is then printed to the terminal or pager, given to the difftool with
`--difftool`, and copied to a temporary repository which only your account can
access and which is removed when the command ends. An interrupted command can leave
that directory behind.

## Virtual checkout materialization

For `mode = "checkout"`, target files are ordinary files with no `.git` directory.
Over constructs private temporary Git snapshots and asks Git to compare them:

| View | Comparison |
|---|---|
| Default (unstaged) | [Checkout index](add.md#virtual-checkout-staging) → materialized target |
| `--staged` / `--cached` | Recorded base revision → checkout index |

Both views use the staged content of the branch the overlay
[tracks](branch.md#the-branch-an-overlay-tracks). `over diff` accepts overlay names
and paths, not Git revisions.

The recorded base is the revision saved when the virtual checkout was created
or synchronized. If the tracked branch has advanced, the staged view intentionally
shows changes since that **recorded revision**, even when `git diff --cached`
in the source would be empty. The comparison header, when printed, identifies that
baseline.
Use [`over status`](status.md) to inspect source drift and checkout health.

Both views preserve staged content independently of subsequent edits. Git
renders text, binary, added/deleted files, and executable-mode changes. Only
paths the source repository tracks or that you admitted with `over add` appear:
`over diff` does not list the target to find new files, so a new file you have
not added with `over add` is not shown. Source commits the checkout has not
received yet are not shown as unstaged changes either; the unstaged view
contains only edits made in the target. Source attributes and clean filters
apply to the target's logical source paths.

Rule targets are projected back to source-repository paths. Each unit
respects its managed ownership boundaries and protected target namespaces;
unrelated index entries and foreign files are excluded. A missing recorded
association is reported without adopting the checkout or updating its base.

## Git presentation and tools

Git must be available on `PATH`. Over delegates patches and tool selection to
Git, using your existing Git configuration:

```sh
# Default terminal diff, including core.pager / pager.diff configuration
over diff workstation

# Show both views with the configured pager or external diff driver
over diff workstation --all-changes

# Explicitly request the configured diff.tool and difftool.<tool> options
over diff workstation --difftool
over diff workstation --staged --difftool
```

Configured external diff drivers, attributes, text conversion, colors, pagers,
and pager-specific settings remain Git's responsibility. Only
[`--color` and `--no-color`](index.md#colors) replace Git's color settings. A configured
`diff.tool` alone does not launch a GUI; `--difftool` explicitly requests it.
There is no separate Over tool configuration. Git's ordinary difftool prompts
and tool options apply. Temporary inputs remain available until Git exits.

For protected paths selecting `diff=over`, the installed
[encrypted textconv driver](crypt-filters.md#textconv) provides readable plaintext
while unlocked, including source and virtual-checkout staged/unstaged views.
While locked, structurally valid ciphertext passes through unchanged without
decryption or authentication. With an installed key, authentication failures and
unavailable generations fail conversion. Some protected checkout comparisons
require unlock before presentation, independently of textconv passthrough.
Over disables persistent Git textconv caches during its comparisons. Plaintext
patches can still be retained by pagers, external tools, or output redirection.
External difftools keep their own conversion behavior; they are not automatically
given decrypted files. See [encrypted diff usage](../usage/crypt.md#readable-encrypted-diffs).

Repository/scope headers and deployment diagnostics go to stderr; Git patches
go to stdout. Finding changes is successful; Git/tool failures are errors.
Ownership and permission drift on a managed destination, which `over status`
reports as modified, is shown with the current and the declared values.
Partial-file blocks retain their existing block-level diagnostics. Declared
non-root Git repositories retain their provisioning-only boundary from
[ADR-021](../adr/021-declared-git-repositories-report-provisioning-not-content-status.md).
