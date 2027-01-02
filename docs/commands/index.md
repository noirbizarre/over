# Commands

`over` is the standalone CLI. Its `git` subcommand group (`over git
mount`/`add`/`status`/`config`) integrates the same overlay model with git
workflows.

## Set up and select overlays

| Command | Description |
|---|---|
| [`over init`](init.md) | Clone or validate an Over repository and configure its canonical origin |
| [`over add`](add.md) | Add files or directories to an overlay |
| [`over new`](new.md) | Create a new overlay |
| [`over edit`](edit.md) | Edit the root or an explicit overlay descriptor |
| [`over list`](list.md) (`ls`) | List known overlays |
| [`over cd`](cd.md) | Print or navigate to the repository or an explicit overlay directory |
| [`over data`](data.md) | Export resolved overlay data as JSON |
| [`over completion`](completion.md) | Generate shell completion scripts |
| [`over setup`](completion.md#optional-shell-integration) | Print shell integration to source from the shell startup file |

## Apply and inspect

| Command | When to use it |
| --- | --- |
| [`over apply`](apply.md) | Apply a given overlay |
| [`over lint`](lint.md) | Check overlays for configuration issues |
| [`over doctor`](doctor.md) | Check the environment and overlays for issues |
| [`over status`](status.md) | Inspect reconciliation health and staged/unstaged Git changes; `--short` prints file rows |
| [`over show`](show.md) | Compatibility alias for `over status` |
| [`over diff`](diff.md) | Show Git changes for managed overlay paths, with staged and difftool views |
| [`over unapply`](unapply.md) | Remove a given overlay's own entries from the target |

## Reconcile editable checkouts

| Command | When to use it |
| --- | --- |
| [`over sync`](sync.md) | Bring applied overlays up to date, optionally pulling/pushing the Over source repository |
| [`over commit`](commit.md) | Record selected current contents or staged checkout changes in the source repository |
| [`over mv`](mv.md) | Move tracked checkout files and stage the rename, like `git mv` |
| [`over restore`](restore.md) | Discard selected changes, unstage files, or recover historical content |
| [`over log`](log.md) | Show the git history behind a checkout-materialized overlay |
| [`over branch`](branch.md) | List or create branches of the source repository |
| [`over switch`](switch.md) | Make overlays track another source branch, and synchronize them |

## `over git`

See the [Git group overview](git.md) for host-repository discovery and association.

| Command | Description |
|---|---|
| [`over git mount`](over-git-mount.md) | Mount the current git repository to an overlay |
| [`over git add`](over-git-add.md) | Add files from the current git repository to an overlay |
| [`over git status`](over-git-status.md) | Show overlay status for the current git repository |
| [`over git config`](over-git-config.md) | Round-trip repository Git settings with the overlay |

## Encryption, access, and secrets

| Command | Description |
| --- | --- |
| [`over crypt`](crypt.md) | Add/remove protection, inspect policy, and recover interrupted changes |
| [`over crypt` Git helpers](crypt-filters.md) | Git-invoked encryption filters and readable diff conversion |
| [`over crypt list`](crypt.md#list-policy-and-storage-diagnostics) | Inspect encryption policy, drivers and stored content |
| [`over crypt migrate`](crypt.md#migrate-legacy-encryption) | Migrate legacy Age files and native secrets |
| [`over lock`](lock.md) | Restore protected source ciphertext and remove the local key |
| [`over unlock`](unlock.md) | Acquire persistent repository access and configure Git drivers |
| [`over user`](user.md) | Manage users and independent access envelopes |
| [`over key rotate`](key.md) | Rotate current protected content to a new key generation |
| [`over secret`](secret.md) | Manage named native secrets; resolution uses hook templates |

## Shared options and selection

Long-running commands show a spinner on terminal stderr. Progress pauses for
prompts, hooks, and external tools; reports and warnings remain above it.
Redirected stderr contains no progress animation, and JSON reports stay on stdout.

Human-readable path labels and diagnostics abbreviate your user home directory
as `~` across commands, including when output is redirected. Paths outside your
home stay unchanged. This is only a display convention: JSON values, file and
patch contents, generated configuration, secrets, and external-tool output keep
their original values. The displayed `~` refers to your user home, independently
of the repository and target options below.

Every `over` subcommand, including the `git` group, accepts `-H`/`--home`
(or the `OVER_HOME` environment variable) to point at the overlays root, and
`-d`/`--debug`, `-v`/`--verbose` for diagnostics, and `--color` or `--no-color` to
replace the [detected color support](#colors).

Use `--log-file PATH` to append an opt-in diagnostic record, for example
`over --log-file ./over.log apply laptop`. Each run records, with timestamps:

- the command name, the version, the full command line and the working directory;
- the debug-level messages of the run, even without `--debug`, such as the
  selected overlays, the planned steps for each overlay, and each overlay
  applied or failed;
- when an `apply` stops at a failing overlay, the overlays already applied and
  the overlays left unapplied;
- on failure, the full error chain as printed on the terminal, without colors;
- the outcome of the run.

For `crypt`, `key`, `lock`, `secret`, `unlock` and `user`, which handle
credentials, only the command name is recorded, not its arguments. Prompts,
decrypted data and generated content are not copied into the file. Paths,
overlay names and error text are, so the file can contain information about your
environment. Parsing failures and privileged-helper startup are outside its scope.

Store logs securely and manage their retention yourself; runs append and no
rotation is performed. On
Unix, new files are created with owner-only permissions; existing files must not
be accessible to group or others, and symbolic links are rejected. On other
platforms, protect the destination using the filesystem's access controls.
Over fails if the requested file cannot be opened, written, or flushed; a write
failure during an operation can occur after changes have already been made.

The default repository location is `~/.dotfiles`. Resolution priority is
`--home`, then `OVER_HOME`, then this default. Existing repositories previously
stored at `~/.over` are not moved automatically: set `OVER_HOME=~/.over` or use
`--home ~/.over` to continue using them. `over init` without a source validates
the resolved location, regardless of the current working directory.

[Crypt and access commands](crypt.md) are an exception: without `--home` or
`OVER_HOME`, they discover the current Git repository, falling back to the usual
Over home for virtual destinations. [`over secret`](secret.md) instead uses the
home-based native store selection regardless of the current Git repository.

Commands that support `-r`/`--target` use it as the destination meaning of `~`.
Resolution priority is `--target`, then `OVER_TARGET`, then the root a virtual checkout was applied under,
then your home directory.
`apply`, `branch`, `crypt`, `data`, `doctor` and `lint` do not look up the recorded
root: repeat `--target` or set `OVER_TARGET` for them, otherwise they use your home
directory.
This does not select the source repository. Consult each page's syntax for supported flags.

An explicit overlay name selects that overlay. Otherwise commands first try
[contextual overlay selection](../usage/selection.md): Git associations, source context, destination ownership,
managed siblings, then target containment. Active context precedes any permitted host fallback;
single-overlay commands can offer a picker for equally strong candidates. Without active or host context,
`status` reports every applied overlay and `diff` every overlay (`--all` forces every applied or
every overlay respectively).
Commit first infers ownership from named files' recorded checkout associations,
then uses bounded inference from the current directory's Git association,
recorded checkout/source ownership, or an ancestor source descriptor within the
configured Over home, without discovering every overlay. Missing or ambiguous
context offers a picker, or requires the overlay name (`over commit NAME`) when
prompting is unavailable.
A uniquely owned file operand works from a shared destination directory. Commit
never falls back to the host.
Apply and sync can separately opt into host fallback; sync requires explicit
`--all` to operate repository-wide.
Lint and doctor retain their broader diagnostic scopes. See
[host context](../configuration/root.md#host-overlay-context).

Interactive selection requires terminal stdin and stderr and honors `--no-prompt`
where available. Type to filter, use arrow keys or PageUp/PageDown to navigate,
and Enter to choose. Escape clears a filter first; Escape with no filter or
Ctrl+C cancels. Conflicting operand ownership and ambiguous mappings within one
overlay remain errors, even with an explicit overlay.

`over cd` always selects the repository root without an operand, or exactly the
explicitly named overlay. Contextual and host/default selection do not apply.

[`over edit`](edit.md) is an exception: without an operand it always opens the
root descriptor; an explicit operand opens only that overlay's own descriptor.
It never uses contextual selection or host fallback.

For concepts and your first successful apply, start with
[Getting started](../index.md#getting-started). For supported modes and the
checkout lifecycle, see [Materialization](../configuration/materialization.md).

## Colors

By default, Over colors its output when the terminal supports it. Use `--color` to
always color the output, for example in a pager, and `--no-color` to never color it:

```sh
over --color status | less -R
over --no-color log
```

Both options work with every command and also apply to the help and to error messages.
They cannot be used together. The first matching rule decides, separately for standard
output and standard error:

1. `--color` or `--no-color`.
2. `NO_COLOR` disables colors.
3. `FORCE_COLOR` enables colors, or disables them with `0` or `false`.
4. `CLICOLOR_FORCE` enables colors, unless it is `0`.
5. `CLICOLOR=0` disables colors.
6. Output that is not a terminal has no colors.
7. Otherwise, the capabilities of the terminal decide.

An empty variable counts as unset. See the
[`console-colors` rules](https://github.com/noirbizarre/console-colors/blob/0.3.0/README.md#precedence)
for the details.

JSON reports are indented and colored on a terminal. A redirected JSON report is always
compact and without colors, even with `--color`, so that programs can read it. JSON from
[`over secret get`](secret.md) is never colored.

Git prints the output of [`over diff`](diff.md), [`over git config diff`](over-git-config.md)
and the changes of [`over add -p`](add.md). Without an option, Git's own color settings
decide for them. `--color` and `--no-color` replace these settings, except with `--difftool`.
