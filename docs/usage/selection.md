# Select an overlay from context

Commands accepting an existing overlay can usually omit its name when the
current context identifies exactly one candidate. An explicit `NAME` or
`--overlay NAME` always takes precedence.

Most commands check evidence in this order, stopping at the first matching tier
(`commit` uses the bounded inference described below):

1. **Git association:** the containing repository's explicit `over.overlay`
   setting. Repository-local settings apply; an enabled worktree configuration
   overrides shared settings. Global Git settings, repository names, branches,
   and remote URLs do not establish ownership.
2. **Source context:** the path lies within exactly one discovered overlay source
   directory. This wins even when another overlay targets the same directory,
   allowing commands to load the source overlay without resolving unrelated targets.
3. **Destination ownership:** the path belongs to one of its managed destinations.
   Checkout ownership respects exclusions;
   directory scaffolding and dependency consumers are not additional owners.
4. **Immediate siblings:** a file's parent contains managed entries or
   checked-out files from an overlay. For a directory or the current working directory, Over examines
   immediate managed children. Configured entries count even before application
   or after deletion. Over does not search recursively or climb parent directories.
5. **Target containment:** the path lies inside an overlay's resolved target or
   [rule target](../configuration/overlay.md#overlay-rules). Paths routed away
   by rules are excluded. A unique match preserves the target rule and source
   directory correspondence, including the remaining relative suffix.

Targets never match inside the source repository (the configured Over home), so
tiers 3 to 5 are skipped there. Only Git association and source context select an
overlay; anywhere else in the source repository counts as no matching context. An
overlay whose target or rule target is inside the source repository is ignored
there with a warning, and [`lint`](../commands/lint.md) and
[`doctor`](../commands/doctor.md) report it too.

The first matching tier must identify one overlay. Single-overlay commands can
ask you to choose among equally strong candidates in an interactive terminal;
a deeper target never breaks a tie automatically. When the paths you named end in
a tie, the current directory breaks it, only in favor of one of the tied
candidates. `status` / `show` and `diff`
use the configured host on an overlay-identity tie, as described below. Otherwise,
without prompting, the error lists the candidates and asks for an explicit overlay.
Conflicting Git association values and stale associations require correction
or an explicit override.

Multiple valid source explanations within one overlay are also ambiguous.
Neither an explicit overlay nor a configured host chooses between its rules.

`add`, `git add`, `mv`, and `restore` infer from their operands, including missing literal paths
that represent tracked deletions. Inferred operands must agree on one overlay;
an ambiguous operand is not resolved by another operand. Selection does not
bypass the operation's path, materialization, or ownership validation. Commands
without file operands use the invocation directory.

[`commit`](../commands/commit.md) takes overlay names and checked-out files as
operands. A name selects its overlay, and a path selects the overlay that recorded its
checkout; different owners are all selected, and a path owned by several overlays is an
error. Without operands, current-directory context selects the overlay. Its bounded current-directory inference
checks the containing Git repository's association first,
then recorded checkout ownership (source context takes precedence over target
context), then ancestor source descriptors within the configured Over home.
It does not discover every overlay or use the sibling and target-containment tiers
above. Missing or ambiguous context offers a picker, or requires the overlay name
(`over commit NAME`, which commits all its owned changes) when prompting is
unavailable; a uniquely owned
file operand works even from a shared destination directory. The configured host is never a
fallback for commit.

## Protected targets

Inferring an overlay never uses `sudo` on its own, even for a command which later
writes protected targets. Once the overlay is selected, `apply`, `sync` and the other
commands use `sudo` for its `sudo: true` targets as usual.

When a protected target cannot be read, inference can miss the overlay which manages
it, or select another one. Over then warns you. Rerun with `--sudo` to allow read-only
elevated inspection while inferring, or name the overlay:

```sh
over sync --sudo
```

`add`, `apply`, `branch`, `data`, `diff`, `mv`, `restore`, `status`, `switch`, `sync`,
`unapply`, `git add`, `git config`, `git mount`, `git status`, `crypt add` and `crypt remove` accept `--sudo`.
`commit` and `log` infer without reading targets.

`--sudo` also covers what a command only reads: the whole preview of a `--dry-run`,
and the comparisons of [`diff`](../commands/diff.md#protected-targets). The helper is
then read-only, so it refuses any write.

## Fallbacks when no context matches

| Commands | Fallback |
| --- | --- |
| `apply` | Configured `host_overlay` only with root `apply.default_to_host` enabled (false by default), otherwise interactive selection or an explicit overlay |
| `sync` | Configured host only with root `sync.default_to_host` enabled (false by default), otherwise interactive selection, an explicit overlay or `--all` |
| `data` | Configured host, otherwise require an explicit overlay |
| `add`, `git add`, `git config`, `git mount`, `git status`, `mv`, `unapply`, `commit`, `restore` | Interactive selection or an explicit overlay |
| `branch` | Configured host only with root `sync.default_to_host` enabled, otherwise the repository containing the configured Over home; `-c` then needs a current overlay |
| `switch` | Name the overlays; the host is never selected |
| `status` / `show` | Configured host, otherwise all applied overlays |
| `diff` | Configured host, otherwise all overlays |
| `log` | Whole history of the repository containing the configured Over home; also used for ambiguous context or an inferred non-checkout overlay |

Interactive selection requires terminal stdin and stderr and honors `--no-prompt`
where available. Type part of an overlay name to filter the list, use arrow keys
to move, and Enter to choose. Escape clears a filter first; Escape with no filter
or Ctrl+C cancels the command. Even an unrelated sole overlay requires a deliberate
choice. Conflicting operand ownership and ambiguous mappings within one overlay
remain errors. Apply exclusions also filter picker candidates; an excluded active
context remains a no-op. Sync retains a deliberate choice across a source pull.

Long lists also support **PageUp/PageDown** to move by the visible option area.
In searchable lists, lowercase **j/k** remain ordinary filter text. In menus
without search, **j/k** move down/up, alongside arrow navigation and the displayed
action shortcuts. Short action menus remain inline when space permits.

Boolean confirmations put the **Yes/No** buttons below the question. Arrow keys
move focus and Enter accepts it; **Y/N** answer directly. Each prompt retains its
own default and consent requirements.

Unique active context precedes the host. For `status` / `show` and `diff`, ambiguous
cwd overlay identity also falls back to the configured host; without a host, the
ambiguity remains an error. Ambiguous source mappings within one overlay remain
errors. Other commands do not use the host to resolve ambiguity.
Reporting commands retain their existing fallbacks rather than opening a picker.
`log` never selects the host implicitly;
name the host overlay explicitly to scope its history. `--all` on status/diff/sync explicitly bypasses inference and
host selection. The configured host's own `host` overrides still apply
when another overlay is selected; its data and unrelated dependencies do not.
Invalid configured hosts remain errors during data resolution.

`lint` and `doctor` retain their repository-wide diagnostic policies.
`git status` uses the repository association when there is one. Otherwise it infers
the overlay as `git add` does, with a picker in a terminal, and records nothing.

For example, if only `workspaces/client` manages files in `/etc/client`:

```sh
cd /etc/client
over status
over add new-config.toml
```

Both commands can select `workspaces/client` without spelling its name.
