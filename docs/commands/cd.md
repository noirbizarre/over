# `over cd`

Print the absolute directory of the local Over repository or an explicitly named
overlay. With optional [shell integration](completion.md#optional-shell-integration),
change the current shell's directory instead.

```text
over cd
over cd <OVERLAY>
over --home <HOME> cd [OVERLAY]
```

Without an operand, select the repository root from `--home`, `OVER_HOME`, or
the default `~/.dotfiles`. With an operand, resolve exactly that overlay's source
directory inside the repository. Nested paths and descriptorless overlays work
the same way as other explicit overlay lookups. Host/default overlays, active
context, target directories, and the shell's current directory never select an
overlay implicitly.

Paths are resolved through symlinks. Missing paths, non-directories, unknown
overlays, paths outside the repository, and the reserved `.over` administration
directory produce an error. Paths containing newlines or invalid UTF-8 cannot
be represented by the shell protocol and also produce an error.

## With shell integration

Once the integration is enabled in your startup file:

```sh
over cd                  # repository root
over cd apps/editor      # exactly this overlay
over --home ~/work/dots cd apps/editor
```

The shell wrapper invokes Over to resolve the path, then changes directory in
the current session. Ordinary commands still invoke the executable, and a
resolution failure leaves the current directory unchanged.

## Without shell integration

Over prints one literal absolute path followed by a newline, suitable for scripts
and provisioning. A child process cannot change its parent shell's working
directory. To navigate manually in Bash or Zsh, check resolution before using
the shell's own `cd`:

```sh
if directory=$(over cd apps/editor); then
    cd -- "$directory"
fi
```

This command never applies overlays or changes managed files.
