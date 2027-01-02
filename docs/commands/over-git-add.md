# `over git add`

Add files from the current git repository to an overlay — the `over git`
equivalent of [`over add`](add.md), resolved from inside the repository
mounted with [`over git mount`](over-git-mount.md).

```text
Usage: over git add [OPTIONS] <PATH>...

Arguments:
  <PATH>...  Files, directories, or glob patterns to add

Options:
  -H, --home <HOME>        Configuration and overlays root [env: OVER_HOME=]
  -o, --overlay <OVERLAY>  Select the target overlay (otherwise infer from file context or choose interactively)
  -d, --debug              Toggle debug traces
  -r, --target <TARGET>    Set the target directory (defaults to ~) [env: OVER_TARGET=]
  -n, --dry-run            Run without applying changes
  -v, --verbose            Toggle verbose output
  -f, --force              Replace different overlay content, and keep a symlink's destination without asking
      --log-file <PATH>    Append operation diagnostics to a private file
      --color              Always use color
      --no-color           Never use color
      --sudo               Use sudo to read protected targets, to infer the overlay and for --dry-run
  -h, --help               Print help
```

An operand that names an existing file is used as written, even when it contains
`[`, `*` or `?`. Other operands containing those characters are glob patterns.

Without `--overlay`, [infer from the input paths](../usage/selection.md), preferring an
explicit repository `over.overlay` association. All inferred operands must agree;
equally strong overlay candidates or missing selection can offer an interactive
picker. Without terminal stdin and stderr, select an explicit overlay. Type to
filter, use arrows or PageUp/PageDown to navigate, and Enter to choose. Escape
clears a filter first; Escape with no filter or Ctrl+C cancels. Conflicting
operand ownership and ambiguous mappings within one overlay remain errors.
The configured `host_overlay` does not choose an ingestion destination.

A successful add without `--overlay` records the selected overlay as
`over.overlay` when the repository has no association yet. Nested repositories
are handled [as `over add` handles them](add.md): in a terminal you are asked
about them, otherwise undeclared ones are skipped with a warning.

Added files are also excluded from this repository's `git status` via the
same per-overlay `.git/info/exclude` block that `over apply` maintains.

## Example

From a mounted repository with an existing `.editorconfig`:

```sh
over git add .editorconfig --dry-run
over git add .editorconfig
```

Rule targets are reversed just as for [`over add`](add.md), including
repositories outside the overlay's base target. Virtual-checkout inputs stage
selected snapshots in the [checkout index](add.md#virtual-checkout-staging); symlink inputs retain
move-and-link ingestion. Use [`over git status`](over-git-status.md) to inspect
the host association and [`over diff NAME --staged`](diff.md) for staged checkout changes.
