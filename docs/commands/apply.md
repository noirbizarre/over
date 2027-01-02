# `over apply`

Apply overlays and their dependencies to their configured targets. Optionally
run install hooks (`--install`), provision declared Git repositories, and
materialize files as links, editable checkouts, or managed blocks according to
the [configuration](../configuration/materialization.md).

Use `over apply` to apply an overlay for the first time. Afterward,
[`over sync`](sync.md#adding-what-is-missing) also adds what is missing, so you do not need
to apply the overlay again when it gains files, repositories or dependencies.

Use the shared [`--log-file` option](index.md#shared-options-and-selection) to
retain selected diagnostic milestones without recording interactive input.

```text
Usage: over apply [OPTIONS] [OVERLAY]...

Arguments:
  [OVERLAY]...  Names of overlays to compose (infer active context; host_overlay requires apply.default_to_host)

Options:
  -H, --home <HOME>          Configuration and overlays root [env: OVER_HOME=]
      --skip <NAME_OR_GLOB>  Skip overlay deployment by canonical name or glob (repeatable; quote 'workspace/*')
  -d, --debug                Toggle debug traces
  -r, --target <TARGET>      Set the target directory (defaults to ~) [env: OVER_TARGET=]
  -n, --dry-run              Run without applying changes
  -v, --verbose              Toggle verbose output
      --log-file <PATH>      Append operation diagnostics to a private file
      --color                Always use color
      --no-color             Never use color
      --read-only            Apply without source writes or persistent Over state (hooks and Git dependencies still run)
  -f, --force                Overwrite ordinary filesystem conflicts without prompting
      --discard-checkout     Discard owned real checkouts, including local files and Git history
      --no-prompt            Fail on conflict instead of prompting
      --no-uses              Skip dependency operations, retaining dependency data
  -i, --install              Run root and overlay install lifecycle hooks
      --rebase-base <REV>    Use this branch, tag or commit as the new base of virtual checkouts whose base commit no longer exists
      --sudo                 Use sudo to read protected targets, to infer the overlay and for --dry-run
  -h, --help                 Print help
```

- When `OVERLAY` is omitted, [infer active context](../usage/selection.md), then use
  `host_overlay` only if root `apply.default_to_host` is true. The option defaults
  to false: configuring a host alone does not select it for deployment. Missing context
  or equally strong overlay candidates can offer interactive selection with terminal
  stdin and stderr, unless `--no-prompt` is set; otherwise name the overlay explicitly.
  Conflicting ownership and ambiguous source mappings remain errors. An explicit name always wins,
  including `over apply hosts/laptop` with the option disabled.
- Multiple explicit names compose as an ordered `uses` list, with dependencies
  before parents and shared participants included once. Each retains its target;
  overlapping ownership fails before any participant writes, regardless of order.
  For example, `over apply --no-prompt -- container/base container/rust`.
- `--no-uses` applies only the named overlays, skipping every overlay each
  `uses` operationally. Metadata still includes all transitive dependencies.
- The configured host's own `host` overrides remain available with an explicit
  `OVERLAY`; this does not apply the host's files or include its unrelated dependencies.
  Each participant receives local `data`, resolved `host`, and its explicit dependency
  namespace from one loaded snapshot. See [data scopes](../configuration/overlay.md#consumer-metadata-data).
- `--install` additionally runs `hooks.install` (see
  [Install hooks](../install-config.md)). File materialization, declared
  Git provisioning, and post-apply hooks do not require `--install`.
- An ordinary source-link conflict at the target triggers an interactive prompt
  (skip, overwrite, absorb, diff) unless `--force` or `--no-prompt` is given.
  Press **S**, **O**, **A**, or **D** to choose immediately, or navigate with arrows
  or lowercase **j/k** and confirm with Enter. Enter defaults to **Skip**. **Diff** previews changes
  before asking again; **Absorb** adopts the destination into the source and is
  unavailable for read-only sources. Short menus appear inline when space permits.
  Partial-file conflicts use the same **S**/**O**/**D** keys for their available
  actions; overwriting a block replaces only that managed block.
- The same conflict policy applies to `.link.*` sidecars. No-prompt alone
  refuses conflicts; force explicitly authorizes replacing them, including
  conflicting directories. Checkout disposal requires separate confirmation
  or `--discard-checkout`; force alone is insufficient. Ownership and mapping
  boundaries cannot be overridden. See [Safety and recovery](../usage/safety.md).
- When initializing a projected checkout over existing file symlinks, choose
  **Skip**, **Overwrite**, **Absorb**, or **Diff** for each conflict. Overwrite
  replaces the link with the committed file without changing its referent. Absorb
  and Diff read the referent; they require a regular file. A skipped file is
  offered again on the next apply; its checkout remains initializing until all
  skipped conflicts are resolved. `--force` overwrites
  without prompting, while `--no-prompt` refuses unresolved conflicts. Replacement
  works in shared targets on Unix without sudo and is unavailable with `--read-only`.
- When initializing a checkout whose overlay files belong inside a Git repository
  that the overlay does not declare (for example a clone you made yourself), the
  prompt asks once per repository and shows how many files it covers. Choose
  **Add the repository to the overlay** (**A**), which records its origin URL in the
  overlay descriptor and then applies the files; **Skip these files** (**S**), the
  default; or **Apply these files anyway** (**Y**), which writes them into the
  repository's working tree. A skipped file does not stop the other files from
  being applied. The checkout stays initializing, so the next apply asks again.
  With `--no-prompt` or `--force`, these files are skipped and a warning names the
  repository, because `--force` never writes into a protected checkout. A
  repository without an `origin` remote cannot be added; its files are skipped with
  a warning. A directory that another overlay's whole-directory checkout owns
  remains an error.
- Generated symlink-mode files (templates or extension-stripped outputs) have no
  interactive conflict menu or Absorb/write-back choice. An unmanaged destination
  fails unless `--force` authorizes a non-directory replacement. Directory
  obstructions must be moved aside manually, even with force.
- `--dry-run`/`--verbose` print the structured reconciliation plan (one line
  per entry: create/no-op/conflict) before executing it, rather than just
  reporting success or failure. See
  [ADR-011](../adr/011-plan-then-execute-reconciliation.md).
- Symlinked files/directories and checkouts that land inside a git-tracked
  target are added to that repository's `.git/info/exclude`, in a block
  scoped to the applied overlay, so its own `git status` stops listing them
  as untracked. Skipped on `--dry-run`; a path already tracked by that
  repository is never excluded. In an interactive terminal, apply asks for each
  such path whether to remove the file from the overlay; see
  [files tracked by Git and managed by over](status.md#files-tracked-by-git-and-managed-by-over).
  See [`over status`](status.md#git-configuration)
  for missing effective protection and malformed markers.
  Linked worktrees share this file but maintain separate overlay contributions,
  so applying or unapplying one worktree preserves the others. Older unscoped
  overlay blocks are retained when migrating because their worktree ownership
  cannot be determined; remove obsolete patterns from those blocks manually.

## A remote URL that differs {#a-remote-url-that-differs}

When an existing repository stores another URL than the declared `url` or
`remotes` entry, apply asks whether to replace it, defaulting to No. `--force`
replaces it without asking. Without a terminal, or with `--no-prompt`, apply keeps
the repository's URL and warns. A missing remote is created without asking.

## A renamed overlay {#a-renamed-overlay}

If an overlay was renamed in its source repository and the rename is committed,
`apply` makes the overlay's existing virtual checkouts follow the new name before
planning, and prints one line for each. It never asks a question. See
[`over sync`](sync.md#a-renamed-overlay) for how a rename is recognized and what is
not followed. `--dry-run` reports what would change; `--read-only` skips the step.

## A virtual checkout whose base commit was removed

A virtual checkout records the commit of its source repository that its files were
last synchronized with (its base). A rebase, an amend, a squash merge followed by
branch deletion, or `git gc` can remove that commit. Without it, over cannot compare
the checkout with its base, and planning stops with an error such as:

```text
base commit '843f0f2…' no longer exists in the source repository /home/me/.dotfiles
```

Before planning, `apply` finds the selected overlays' checkouts in this state and
lets you choose a new base. Over cannot tell which commit the files correspond to,
so it never picks one. Only the recorded base changes; target files, the source
repository and every other part of the record stay as they are.

- **In a terminal**, `apply` asks, for each affected checkout, to choose `HEAD`, a
  local branch, a tag, or to type a commit hash or any other revision. The revision
  must name a commit that contains the overlay's directory. It shows the chosen
  commit and asks for confirmation. When several checkouts are affected, you can
  use the same revision for all remaining ones. Cancelling a question stops `apply`
  with an error and changes nothing.
- **`--rebase-base <REV>`** uses `REV` for every affected checkout without asking,
  so scripts and CI can repair them. An unknown revision, or one that does not
  contain the overlay, is an error. Checkouts whose base commit exists are not
  changed. It cannot be combined with `--read-only`.
- **With `--no-prompt`, no terminal or `--read-only`**, `apply` changes nothing and
  fails with the error above, which lists the recovery steps.
- **`--dry-run`** prints which checkouts `--rebase-base` would change and writes
  nothing. Without `--rebase-base`, it reports that a new base would be requested.

A different base changes what over reports as local edits or as source updates.
Review `over diff` before running `over commit` or `over sync`. To recover the
original commit instead, search `git reflog --all` or `git fsck --lost-found` in the
source repository; once it exists again, no repair is needed.
[`over doctor`](doctor.md#fix) reports the same condition and can repair it with
`--fix`.

## Consume a read-only source

```sh
over --home /mounted/dotfiles apply --read-only --no-prompt -- container/base
```

`--read-only` consumes an existing complete Git checkout, including any required
already-unlocked private Git state. It never unlocks, repairs, or installs native
keys; prepare those on the host before mounting. Missing or unsuitable state
fails with a diagnostic. Ordinary apply remains the writable, persistent mode.

Targets are writable: ordinary links retain their behavior, while templates and
virtual checkouts publish direct files without generated Git objects/refs, XDG
artifacts, or deployment associations. Source hard links and Absorb are refused.
Existing managed-checkout ownership cannot be overwritten in this mode, even
with force. Identical reapplication is a no-op; changed files require explicit
overwrite permission. There is no historical base for three-way sync/commit,
stale-output pruning, or managed reversal of direct files. Ordinary links need
the source mount to remain available.

Hooks and configured Git dependencies **run normally**, with their own side
effects and network/filter requirements. This policy governs Over-managed
source and operational-state writes, not arbitrary child commands. Target
files, metadata, and target Git exclusions remain normal deployment effects.
Use an actual read-only bind mount to enforce source protection for child
commands too. `--dry-run --read-only` still performs no deployment or hooks.

Use disposable targets, or preserve the operational state required by regular
managed deployments. See [Dev Containers and Docker](../devcontainer.md) for
read-only consumption and persistent writable development examples.

## List of applied overlays

After a successful apply, over adds every overlay it deployed, including the ones
reached through `uses`, to a list of applied overlays for the collection and target.
The list is a cache in `$XDG_CACHE_HOME/over/applied_overlays.toml`: it lets
[`over status`](status.md) and [`over doctor`](doctor.md) skip overlays that are not
applied. `--dry-run` and `--read-only` leave it unchanged, and a failure to write it
is a warning, not a failed apply. See
[ADR-034](../adr/034-a-cached-list-of-applied-overlays-limits-what-doctor-and-status-inspect.md).

## Example

On a terminal, `Applying overlay …` appears in the live progress display alongside
provisioning and reconciliation details. Each completed overlay leaves an
`Applied overlay …` line above progress, in dependency-first order. These lines
remain in redirected stdout too. They describe that overlay's file application;
later overlays or install/post-apply hooks can still fail.

```sh
over apply hosts/laptop --dry-run
over apply hosts/laptop
over status hosts/laptop
```

Use the preview to inspect conflicts and planned changes before applying.
The `Plan:` summary includes only positive-count categories and is omitted for an
empty plan. Unchanged entries are green, conflicts and blocked migrations red,
and repairs, deferred entries and locked entries yellow; pending creates and
migrations use the default foreground.
See [Examples](../examples.md#compose-a-host) for the corresponding composition
and [`over unapply`](unapply.md) for reversing a selected overlay's own entries.

Apply has no whole-command rollback or permanent overwrite/absorb backup.
Absorb changes source content as well as the target. Reapply/unapply cannot
recover previously overwritten user data.

With `--install`, root install hooks run before deployment; overlay install
hooks run after reconciliation, before post-apply. Root post-install runs last.
Later failure does not undo file or command changes.
External commands retain their own
prompt policies; Over's force/no-prompt flags do not control child prompts.

## Skip overlays during staged provisioning

Repeat `--skip` to exclude overlay deployments from the normal explicit,
active-context, or opt-in host selection:

```sh
over apply --skip neovim --skip 'workspace/*'
over apply base desktop --skip 'workspace/**' --dry-run
```

This does not select every overlay in the repository. Quote patterns so your
shell passes them unchanged to Over.

Patterns match whole, case-sensitive canonical overlay names relative to the
collection root, with `/` separators (for example, `workspace/private`). Explicit
selection aliases such as `./workspace/private/` are normalized before matching.
An exact name excludes only that overlay, not its descendants. Glob syntax is:

- `*` matches zero or more characters within a path component; `?` matches one.
  Thus `'workspace/*'` matches `workspace/private`, but not `workspace/team/private`.
- `**` in a recursive component matches nested paths; use `'workspace/**'` for
  descendants at any depth.
- `[abc]`, `[a-z]`, and `[!abc]` select or negate character classes;
  `{base,desktop}` matches alternatives. Backslashes escape metacharacters,
  including on Windows; use `/` for path separators.

Invalid patterns fail before application. Each unmatched name or pattern emits
a warning and application continues. Matching diagnostics cover names encountered
in this invocation's selection (including inference candidates) and dependency
graph, rather than scanning every unrelated overlay. Overlapping patterns each
count as matched; skipped overlay lines are deduplicated and appear in dry-run
and redirected output too.

Skipped overlays do not deploy files, clone or check out Git repositories,
prepare their own content/secrets, or run their overlay hooks. Their metadata
can still be loaded: configured host overrides and dependency data/target values
remain available to retained overlays.

Normally, if a retained overlay requires a skipped overlay through `uses`, apply
fails before content preparation or mutation, identifying the dependency chain
and matching exclusion. Remove the exclusion or select different roots to resolve
the conflict. With `--no-uses`, dependencies supply metadata only, so a skipped
dependency does not cause a deployment conflict:

```sh
over apply base --no-uses --skip private
```

During target inference, a candidate with a skipped deployment dependency cannot
be discarded merely because its content was not prepared. If its routing matches
your current directory, Over reports the conflict and asks for an explicit name
rather than potentially applying a different overlay.

If all selected roots are excluded, apply succeeds without changes or repository
hooks. An excluded explicit, source-context, Git-associated, or default-host
selection never falls through to a replacement host. Repository hooks still run
normally when retained overlays are applied.

## Lifecycle hooks

For multiple distinct selected roots, repository hooks run once per event with
no selected `overlay` or `OVER_OVERLAY_*` environment variables. Participant hooks
retain their own overlay context. The shared `allowOverlays` sequence contains
every actual participant and its local data, in dependency-first application order.

Apply can execute repository-provided commands: **only apply repositories you
trust**. With `--install`, applying an untrusted repository executes its arbitrary
installation commands. The lifecycle is:

1. Resolve selected overlays, transitive dependencies, data, and targets.
2. With `--install`, run root `hooks.install` once, before deploying any overlay.
3. Reconcile all participating overlays, including shared partials and metadata.
4. With `--install`, run each overlay's own `hooks.install`, dependency-first.
5. Run root `hooks.post-apply`, then each overlay's own post-apply hooks,
   dependency-first and without duplicate participants.
6. With `--install`, run root-only `hooks.post-install` once, after all prior
   phases succeed.

These hooks also run on a successful no-change apply. `--no-uses` includes only
selected overlays in `allowOverlays` and skips dependency deployment/hooks;
`--dry-run` executes no hooks.

Ordinary apply does not prepare or execute either root install phase or overlay
install hooks. Root install failure prevents deployment. If materialization
fails, deferred overlay hooks, post-apply, and root post-install do not run.
A hook failure stops later
hooks and fails the command, preserving completed filesystem changes. Retrying
apply reruns hooks, so commands must tolerate repeated execution. See
[Lifecycle hooks](../configuration/root.md#lifecycle-hooks) for configuration, working
directories, environment variables, and exit-status behavior.
