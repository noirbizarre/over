# `over git mount`

Mount the current git repository to an overlay: record the association in
the repository's `.git/config` (`over.overlay`), so later `over git add`/
`over git status` calls in this repository know which overlay to use.

```text
Usage: over git mount [OPTIONS]

Options:
  -H, --home <HOME>        Configuration and overlays root [env: OVER_HOME=]
  -o, --overlay <OVERLAY>  Select the target overlay (otherwise infer from repository context)
  -d, --debug              Toggle debug traces
  -r, --target <TARGET>    Set the target directory (defaults to ~) [env: OVER_TARGET=]
      --sudo               Use sudo to read protected targets while inferring the overlay
  -v, --verbose            Toggle verbose output
      --log-file <PATH>    Append operation diagnostics to a private file
      --color              Always use color
      --no-color           Never use color
  -h, --help               Print help
```

Without `--overlay`, [infer from repository context](../usage/selection.md), preferring
its existing explicit `over.overlay` association. Missing context or equally strong
overlay candidates can offer interactive selection with terminal stdin and stderr;
otherwise select an overlay explicitly. Conflicting associations and ambiguous
source mappings still require correction or an explicit override where applicable.
Mount does not fall back to `host_overlay`.

## Example

Run from an existing repository within this overlay's target or mapped destination:

```sh
over git mount --overlay workspaces/demo
over git status
```

Without terminal stdin and stderr, mount exports the pre-selected properties
without asking. They are the `origin` URL, the branch, `worktree`,
`per_worktree_config` and named worktrees.

Exporting properties needs a URL: mount fails when the repository has no `origin`
remote, unless the overlay already declares a URL for it or you deselect every
property.

The repository path is reverse-routed through configured rule targets
before being recorded in the overlay's logical namespace. Its destination can
be outside the base target. Mount offers to export selected Git properties and
stores `over.overlay` for later commands. See the [Git group overview](git.md)
and [`over git add`](over-git-add.md). [`over add`](add.md) mounts the
repositories you choose with the properties this command pre-selects, without
asking about each property. After mounting, use
[`over git config add`](over-git-config.md) to import additional Git settings,
or `over git config diff` to compare declared and live settings.

When exporting Git properties creates a descriptor, it includes the overlay
schema association: a `#:schema` directive for TOML or a `# $schema:` modeline
for YAML. See [Editor support](../configuration/overlay.md#editor-support).
The new descriptor uses the repository's `format` setting, TOML when unset.

Exporting into an existing descriptor preserves comments, spacing, section
order, line endings, and unrelated declarations, including `config_ignore`.
Only exported properties that differ are edited. The repository's live Git
configuration also retains its existing layout when recording the association.
