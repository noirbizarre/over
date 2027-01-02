# `over git status`

Show overlay status for the current git repository.

Repository paths honor the overlay's target rules. Source directories
mapped elsewhere are not listed as unapplied in the current repository.

```text
Usage: over git status [OPTIONS]

Options:
  -H, --home <HOME>      Configuration and overlays root [env: OVER_HOME=]
  -r, --target <TARGET>  Set the target directory (defaults to ~) [env: OVER_TARGET=]
  -d, --debug            Toggle debug traces
      --sudo             Use sudo to read protected targets while inferring the overlay
  -v, --verbose          Toggle verbose output
      --log-file <PATH>  Append operation diagnostics to a private file
      --color            Always use color
      --no-color         Never use color
  -h, --help             Print help
```

## Example

```sh
over git status
```

Run inside a repository previously associated with an overlay through
[`over git mount`](over-git-mount.md). Without the `over.overlay` Git setting, the
command [infers the overlay](../usage/selection.md) and does not record it. For full overlay
configuration and reconciliation health, use [`over status NAME`](status.md).
