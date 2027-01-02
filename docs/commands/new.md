# `over new`

Create a new overlay.

```text
Usage: over new [OPTIONS] [PATH] [TARGET]

Arguments:
  [PATH]    Overlay path within the repository (e.g. apps/myapp)
  [TARGET]  Target directory for the overlay

Options:
  -H, --home <HOME>      Configuration and overlays root [env: OVER_HOME=]
  -r, --target <TARGET>  Set the target directory (defaults to ~) [env: OVER_TARGET=]
  -d, --debug            Toggle debug traces
  -f, --format <FORMAT>  Overlay descriptor format [possible values: toml, yaml]
  -n, --dry-run          Run without applying changes
  -v, --verbose          Toggle verbose output
      --force            Overwrite an existing descriptor, without offering to absorb files
      --log-file <PATH>  Append operation diagnostics to a private file
      --color            Always use color
      --no-color         Never use color
  -h, --help             Print help
```

`--format` picks the descriptor's extension for this one overlay. Absent a
flag, the root config's `format` field decides, and absent that, `toml` —
see [Format preference](../configuration/root.md#format-preference).

New descriptors include the overlay schema association at the top: a
`#:schema` directive for TOML or a `# $schema:` modeline for YAML, even when
all configuration settings are inherited. See [Editor support](../configuration/overlay.md#editor-support).

`PATH` must stay within the overlay repository. Absolute paths, traversal, and
administration directories (`.git` and `.over`) are rejected. Existing directory
or descriptor symlinks must not redirect creation outside the repository, even
with `--force`.

Omitted `PATH` and `TARGET` values are requested interactively. Enter accepts the
displayed target default; typing supplies a replacement. Escape or Ctrl+C cancels
the text prompt before the descriptor or selected files are published.
Without a terminal, `PATH` is required, `TARGET` takes its default, and no files
are absorbed.

Relative `TARGET` paths resolve from the new overlay's descriptor directory,
just as they do during apply, rather than from the invocation's working
directory. Destination inspection and absorption use that same resolved path.

## Example

```sh
over new workspaces/demo '~/Workspaces/demo'
```

Use an empty or nonexistent destination to start with a new overlay. If the
destination already contains files or repositories, new offers to absorb selected
entries.
`--force` overwrites an existing descriptor and skips that offer. It replaces only a
descriptor of the selected format: when the overlay has one in another format, `new`
refuses, because Over reads only one descriptor and `over edit` refuses an overlay
with several.

To preview descriptor creation and ingestion, add `--dry-run`.
Creating a descriptor is distinct from applying its future contents; see
[`over apply`](apply.md) and [Examples](../examples.md).
