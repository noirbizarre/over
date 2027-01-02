# `over git config`

Round-trip repository-local Git settings between a mounted host repository and
its overlay declaration. Run inside the host repository, including a subdirectory
or linked worktree. Select an overlay with `-o/--overlay`, or use the existing
association and [contextual selection](../usage/selection.md). Every subcommand
accepts `-r/--target` (or `OVER_TARGET`) for the root that `~` means.

```sh
over git config add
over git config add 'wipe.*' 'user.email'
over git config add -p 'user.*'
over git config diff
over git config diff 'wipe.*'
over git config diff --difftool
over git config set user.email work@example.com
over git config set wipe.command 'another command' --append
over git config rm 'wipe.*'
over git config rm user.email --keep-local
```

## Add and select settings

`add` copies existing live settings into the overlay. With no arguments it opens
a searchable multiselect. Use `-p/--patch` to select interactively within supplied
patterns. Select a section row for all its keys, or select individual keys.
Section checkboxes reflect their keys: toggling a partial section selects all its
keys, and toggling a fully selected section clears them. Section toggles include
eligible keys hidden by search. You can uncheck individual keys after selecting
a section. This also applies to `rm -p`.

Only names change selection color. Key counts and management status stay dimmed;
values retain their neutral color. After Enter, the selector is replaced by a
compact summary of section names and selected keys, without values or annotations.
Cancelling writes nothing. Outside a terminal, supply patterns or `--all`.

Patterns are Git key globs, not file paths: quote `wipe.*` so your shell leaves it
intact. Multiple patterns are alternatives. Section and variable names are
case-insensitive; subsection names retain Git's case sensitivity. Use
`--exclude PATTERN` repeatedly to omit particular keys.

The repository must already have a matching `git` declaration in the overlay;
[`over git mount`](over-git-mount.md) can create one. Adding settings does not
change live values or create an association.

## Diff, set, and remove

`diff` delegates to `git diff` to show a patch from **overlay to live configuration**: `-` lines
are declared values, `+` lines are live values. It includes unmanaged live
settings and missing declared settings. Identical settings produce no output.
Patterns restrict the comparison. Output includes values and preserves repeated
value order.
Control characters and literal backslashes are escaped so distinct values remain
distinguishable in the generated text snapshots.

Git controls colors, paging (`pager.diff`, `core.pager`, and `GIT_PAGER`), and
configured external diff commands using the host repository's presentation
settings. Normal Git terminal and piped-output behavior applies, unless
[`--color` or `--no-color`](index.md#colors) is used. Use `--difftool`
to invoke `git difftool` with your configured tool and prompt preferences;
setting `diff.tool` alone does not launch it. Tools receive temporary text
snapshots labelled `overlay` and `local`, containing only selected differing settings.

`set KEY VALUE` always updates both the overlay and live config. The key is
literal, not a pattern. By default it replaces all existing values; `--append`
appends to the live sequence and records the resulting sequence on both sides.

`rm` removes selected managed keys and all their values from both sides.
Use `--keep-local` to stop managing them while retaining their live values.
`--all` cannot be combined with patterns. Without patterns, explicitly use `-p` for
selection or `--all` for all eligible
managed settings.

All three mutating commands accept `-n/--dry-run`, reporting source paths and
planned settings without publishing changes. These commands do not apply the
whole overlay, stage changes, or commit them.

When `--overlay` is omitted, pass `--sudo` to let
[inference](../usage/selection.md#protected-targets) read protected targets.

## Ignore settings

Declare overlay-wide exclusions under `git_config.ignore`, and repository-specific
exclusions under `config_ignore`:

```toml
[git_config]
ignore = ["worktrunk.*"]

[git]
url = "https://example.org/project.git"
config_ignore = ["marker.*"]
```

Both lists accumulate through ancestor descriptors. They filter unmanaged
settings offered by `add` and `diff`; they do not hide already-managed drift or
change application behavior. `--no-ignore` bypasses persistent exclusions;
`--exclude` still applies. `set` and `rm` remain explicit editing operations, and `set`
refuses `--exclude` and `--no-ignore`.

## Scope and source files

By default, commands read only the shared repository config, including when run
from a linked worktree. Global/system settings and settings from included files
are excluded. `set` and `rm` reject selected keys also supplied by includes;
edit those source files explicitly.
Global, system, and included settings can still control Git's diff presentation;
they do not become comparison inputs.

Use `--worktree` to target the current worktree's private configuration instead.
Git's worktree configuration extension must already be enabled, and the worktree
must have a corresponding overlay declaration. Shared settings are unaffected.

Repository-administration keys such as `over.overlay`, include directives, and
repository layout settings are not editable here. Keys controlled by structured
provisioning fields, such as the clone `url` and declared remotes, appear in diffs
but must be edited in those fields rather than imported a second time.

Existing inherited keys are edited in their declaring descriptor. New keys go
beside the repository declaration. Removing an inherited key removes contributing
declarations in the selected overlay's ancestor chain so an older value cannot
reappear. These edits can affect other overlays sharing that source; modified
paths are reported. Edits preserve comments, spacing, quoting, section order,
and line endings in existing TOML/YAML descriptors and live Git configuration.
Existing nested or dotted key declarations retain their representation, and
unchanged values do not trigger a rewrite. Only selected entries and necessary
structural delimiters change. YAML edits that require changing shared anchors
or traversing aliases are rejected; expand those declarations before editing.

Concurrent edits and existing locks abort publication. Multi-file edits attempt
to restore earlier writes if publication fails and report any remaining partial
changes.
