# `over edit`

Open the root descriptor or an explicitly named overlay's own descriptor in your editor.

```sh
over edit
over edit <OVERLAY>
over --home ~/dotfiles edit shells/zsh
```

Without an operand, `over edit` always opens the root descriptor in the configured
[Over home](index.md#shared-options-and-selection). Your current directory,
configured host overlay, and contextual overlay selection do not change this target.
An explicit overlay name/path is resolved literally within that repository;
dependencies and host overlays are never included.

Existing descriptors can be named `over.toml`, `over.yaml`, or `over.yml`.
Unknown overlay directories, a missing root descriptor, and multiple descriptor
formats in the selected directory produce errors.

If an existing overlay directory has no descriptor, the editor opens a new file
path there: `over.toml` by default, or `over.yaml` when the repository's preferred
`format` is `yaml`. Save in the editor to create the file; closing without saving
leaves the overlay unchanged. The command never falls back to an ancestor's
descriptor or creates the file before launching the editor.

Existing descriptors are not parsed, so you can open a malformed descriptor to repair it.
Only choosing a new file's extension reads the root's preferred format; an absent
or unreadable preference falls back to TOML.
Over does not resolve templates, execute hooks, or apply configuration during this
command. Save your changes in the editor, then run `over apply` separately when ready.

## Choose an editor

Over uses the first nonblank `VISUAL`, then `EDITOR`. If neither is configured,
set one before running the command:

```sh
EDITOR=vi over edit
VISUAL='code --wait' over edit shells/zsh
VISUAL='"/path with spaces/editor" --wait' over edit
```

Editor commands accept shell-style quotes and arguments, but are executed directly
without a shell. Variables, wildcards, pipelines, and command substitutions are
not expanded. Quote paths and arguments containing spaces. On Windows, use forward
slashes or single-quote paths containing backslashes, such as
`'C:\Program Files\Editor\editor.exe' --wait`.

A nonblank but invalid `VISUAL` reports an error instead of falling back to `EDITOR`.
Terminal input and output are inherited. For GUI editors, include their wait option
(such as `code --wait`) so Over waits until editing finishes.

The editor's working directory is always the Over repository root, even when you
invoke the command from an overlay or another directory. This makes repository
files easy to browse. Relative editor executable paths and editor arguments are
also resolved from that root.

The descriptor path is passed as one argument, preserving spaces and literal shell
characters. A successful editor returns exit code 0; a failing editor's numeric
exit code is preserved when representable as a process exit byte. Signal termination
or an unrepresentable status returns 1, as do target-selection and editor-launch errors.
