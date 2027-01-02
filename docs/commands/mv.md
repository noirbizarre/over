# `over mv`

Move tracked files of a [virtual checkout](../adr/022-virtual-checkout-materialization.md)
and stage the rename in the [checkout index](add.md#virtual-checkout-staging). It does for a
checkout what `git mv` does for a Git working tree.

```text
Usage: over mv [OPTIONS] <PATH> <PATH>...

Arguments:
  <PATH> <PATH>...  Files or directories to move, followed by the destination

Options:
  -H, --home <HOME>        Configuration and overlays root [env: OVER_HOME=]
  -o, --overlay <OVERLAY>  Select the overlay (otherwise infer from the files or choose interactively)
  -d, --debug              Toggle debug traces
  -r, --target <TARGET>    Set the target directory (defaults to ~) [env: OVER_TARGET=]
  -n, --dry-run            Show the moves without applying them
  -v, --verbose            Toggle verbose output
  -f, --force              Overwrite an existing destination
      --log-file <PATH>    Append operation diagnostics to a private file
      --color              Always use color
      --no-color           Never use color
      --sudo               Use sudo to read protected targets, to infer the overlay and for --dry-run
  -h, --help               Print help

Move tracked files of a virtual checkout and stage the rename for the next `over commit`, as `git mv` does for `git commit`.
With several sources, or with a directory as destination, each source is moved into that directory.
Only tracked files move: untracked files stay where they are. Commit the rename with `over commit`.
```

The last path is the destination. Every other path is a source.

```sh
over mv --overlay workspace/client ~/.config/client/old.toml ~/.config/client/new.toml
over commit --message "Rename the client configuration"
```

## What a move does

For each file, `over mv` does two things:

1. It renames the file in the target.
2. It stages the rename in the checkout index. The old source path is
   removed, and the new source path takes the index entry the old path had.

The index entry keeps the content it had before the move, as in `git mv`:

- Edits that were staged before the move stay staged, under the new path.
- Edits to the target file that were not staged stay unstaged, under the new path.
- The source working tree is not changed. [`over commit`](commit.md) records the move and
  [`over sync`](sync.md#the-host-branch) updates the source files, as for any other change.

[`over status`](status.md) and [`over diff`](diff.md) then show the old path as a staged
deletion and the new path as a staged addition, and Git detects the rename in the
staged diff.

## Sources and destination

- With one source and a destination that is not an existing directory, the destination
  is the new path. Its directory must exist.
- With several sources, or when the destination is an existing directory, each source is
  moved into that directory under its own name.
- A directory source moves every tracked file the checkout owns below it, creating the
  destination directories as needed. The destination directory must not exist. The
  directories that become empty are removed.
- Untracked files stay where they are, including those below a directory source. The
  overlay does not own them, and a checkout often shares a directory with other
  content, such as a cloned repository.

## Requirements

`over mv` refuses to start, and changes nothing, in these cases:

- A source is not tracked by the checkout. Run [`over add`](add.md) on it first.
- A source does not exist in the target.
- The destination is outside the checkout, or outside the paths the overlay can own.
- The destination exists, or is tracked in the checkout index. Use `--force` to
  overwrite it. A destination that is a directory is never overwritten.
- The sources belong to more than one checkout.
- The checkout is behind its source. Run [`over sync`](sync.md) first.
- The checkout index has conflicts, or the source working tree has edits to either path that
  are neither in `HEAD` nor in the index.
- More than one file would be moved to the same destination.

As with `over add`, a destination that the overlay does not own yet, in a directory
shared with other overlays, is acquired by the move. Moving onto a directory only
acquires unowned files with `--overlay NAME` or a picked overlay.
The old path keeps its ownership until the rename is committed. See
[Virtual checkout staging](add.md#virtual-checkout-staging).

## Failures during the move

If the [checkout index](add.md#virtual-checkout-staging) cannot be updated, for example because another Git process holds
its lock, `over mv` moves the files back and removes the directories it created. An
overwritten destination (with `--force`) cannot be restored.

For a target that needs `sudo`, a file is moved by linking the new name and removing
the old one. A directory in such a target is moved file by file, so the directories it
leaves behind are removed only when they are empty.

`--dry-run` lists the moves and changes neither the target nor the index.
