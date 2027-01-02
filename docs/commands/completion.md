# `over completion`

Generate standalone shell completion scripts. For completions together with
current-shell helpers, use the optional integration below.

```text
Usage: over completion [OPTIONS] <SHELL>

Arguments:
  <SHELL>  Shell to generate completions for [possible values: bash, elvish, fish, powershell, zsh]

Options:
  -H, --home <HOME>      Configuration and overlays root [env: OVER_HOME=]
  -d, --debug            Toggle debug traces
  -v, --verbose          Toggle verbose output
      --log-file <PATH>  Append operation diagnostics to a private file
      --color            Always use color
      --no-color         Never use color
  -h, --help             Print help
```

## Optional shell integration

The `over setup <SHELL>` command combines the existing completion
generator with shell helpers. It enables [`over cd`](cd.md) to change the current
shell's directory; ordinary `over` commands continue to invoke the executable.
Sourcing the output does not navigate anywhere, and sourcing it repeatedly is
safe. Integration is optional and does not require an existing Over repository.

Add the appropriate snippet to your startup file. Choose either combined setup
or completion-only installation when managing Over's completions.

### Bash

In `~/.bashrc`:

```bash
eval "$(over setup bash)"
```

### Zsh

In `~/.zshrc`, after initializing Zsh's completion system (omit `compinit` here
if your shell framework already initializes it):

```zsh
autoload -Uz compinit && compinit
source <(over setup zsh)
```

### Fish

In `~/.config/fish/config.fish`:

```fish
over setup fish | source
```

### PowerShell

In your PowerShell profile (`$PROFILE`):

```powershell
over setup powershell | Out-String | Invoke-Expression
```

### Elvish

In `~/.config/elvish/rc.elv`:

```elvish
var over~ = $nil
eval (e:over setup elvish | slurp) &on-end={|ns| set over~ = $ns[over~] }
```

Elvish evaluates generated code in a separate namespace. The callback retains
the wrapper function in the current shell; `e:over` always invokes the executable.
Elvish's completion registry is available in interactive sessions.

## Completion-only installation

`over completion <SHELL>` remains independently usable by package managers,
shell plugin managers, and users managing completions separately. It generates
only completion definitions, without wrapping `over` or changing `over cd`.

Run the relevant installation command once:

```bash
# Bash (add to ~/.bashrc)
over completion bash >> ~/.bashrc

# Zsh (add to ~/.zshrc)
over completion zsh >> ~/.zshrc

# Fish
over completion fish > ~/.config/fish/completions/over.fish

# PowerShell (add to profile)
over completion powershell >> $PROFILE
```

Initialize Zsh's completion system with `autoload -Uz compinit && compinit`
before loading the generated definitions. For Elvish, add
`eval (e:over completion elvish | slurp)` to `~/.config/elvish/rc.elv`.
