# `over git`

Use this command group while working inside a Git repository that should be
associated with an overlay. It discovers the Git repository from the current
directory, including when invoked in a subdirectory or worktree. This host
repository is distinct from the source overlay repository selected by `--home`.

| Command | When to use it |
| --- | --- |
| [`over git mount`](over-git-mount.md) | Associate the current repository with an overlay and export selected Git properties |
| [`over git add`](over-git-add.md) | Add host-repository files to that overlay |
| [`over git status`](over-git-status.md) | Inspect the associated overlay from the host repository |
| [`over git config`](over-git-config.md) | Import, compare, set, or remove repository Git settings |

Mount records the selected overlay in the host's Git config as `over.overlay`.
Mount, add, and config accept `--overlay` to override this association, then use
[contextual inference](../usage/selection.md) when omitted. Mount, add, status, and
config can offer an interactive picker for missing selection or equally strong overlay candidates;
otherwise select an explicit overlay. Conflicting operand ownership and ambiguous
mappings within one overlay remain errors. The picker requires terminal stdin and
stderr: type to filter, use arrows or PageUp/PageDown to navigate, and Enter to
choose. Escape clears a filter first; Escape with no filter or Ctrl+C cancels.
Status uses the existing association when there is one,
and otherwise infers the overlay without recording it. These commands do not use `host_overlay` as
their association-selection fallback. Only repository-local or enabled worktree
associations count; worktree values override shared local values.

From an existing host repository, with a matching overlay already defined:

```sh
over git mount --overlay workspaces/demo
over git status
```

The host repository must lie within the overlay's base target or a mapped
destination so Over can reverse-route its path. Mount offers an interactive
choice of Git properties to export. See the individual references for add
selection and worktree behavior. [`over apply`](apply.md) remains the command
for materializing an overlay; mounting records the host association.
