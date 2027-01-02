# `over add`

Add files or directories to an overlay.

```text
Usage: over add [OPTIONS] [PATH]...

Arguments:
  [PATH]...  Files, directories, or glob patterns to add (optional with --patch)

Options:
      --crypt              Declare crypt policy and stage encrypted content
  -H, --home <HOME>        Configuration and overlays root [env: OVER_HOME=]
  -d, --debug              Toggle debug traces
  -o, --overlay <OVERLAY>  Select the target overlay (otherwise infer from file context or choose interactively)
  -r, --target <TARGET>    Set the target directory (defaults to ~) [env: OVER_TARGET=]
  -v, --verbose            Toggle verbose output
      --log-file <PATH>    Append operation diagnostics to a private file
      --color              Always use color
      --no-color           Never use color
  -n, --dry-run            Run without applying changes
  -f, --force              Replace different overlay content, and keep a symlink's destination without asking
  -p, --patch              Interactively stage virtual-checkout changes by hunk
      --sudo               Use sudo to read protected targets, to infer the overlay and for --dry-run
  -h, --help               Print help
```

Without `--overlay`, [infer from the input paths](../usage/selection.md), then from the
current directory when the paths leave a tie. Managed siblings
can identify an overlay for a new file. Missing context or equally
strong overlay candidates can offer interactive selection with terminal stdin and
stderr; otherwise select an overlay explicitly. Conflicting operand ownership and
ambiguous mappings within an overlay remain errors. `host_overlay` does not select
an ingestion destination.

An operand that names an existing file is used as written, even when it contains
`[`, `*` or `?`. Other operands containing those characters are glob patterns.

For symlink materialization, files are moved into the overlay and replaced
in place by a symlink pointing back at the overlay copy — the same
mechanism `over apply` uses in reverse.

If the overlay already holds that file with different content, `over add` refuses
before it moves anything. Run it again with `--force` to replace the overlay copy.
An identical copy needs no `--force`.

Adding a path that is already a symlink records its destination in a
`.link.toml` sidecar. Over asks for the destination to record, and keeps the
link's current one with `--force` or without a terminal.

## Mapped directories

Inputs are reverse-routed through the overlay's
[rule targets](../configuration/overlay.md#overlay-rules).
For example, with a rule `{path: etc, target: /etc/client}`:

```sh
over add --overlay workspace/client /etc/client/other.yaml
```

This adds `etc/other.yaml` to that overlay. Inputs outside the base target
and mapped destinations are rejected, as are base-target paths that would
reapply somewhere else because their source prefix was mapped away.

## Virtual checkout staging

Use `over add --crypt <file>...` to declare source `.gitattributes` protection
and add content through the repository encryption filter in one workflow. It
shares the implementation of [`over crypt add`](crypt.md), requires unlock, and
supports individual regular files, including mapped virtual destinations. It writes to
the source files, so it is refused while the overlay tracks a branch that is not checked
out in the source repository. Policy
and ciphertext are staged together; subsequent `over commit` includes the
required source policy. `--crypt` cannot be combined with `--patch`.

The crypt workflow preflights checkout/source/index state before publishing and
keeps rollback ownership through ordinary file ingestion. Independent existing
source files require explicit resolution, including equal-byte copies with
different metadata; `--force` does not discard them. Use `over crypt add` on the
canonical source instead. Unrelated staged entries are preserved.

Inside a virtual checkout, `over add` acts like `git add`: selected new,
modified, or deleted files are staged at their reverse-mapped source paths. Target files remain ordinary
files. A directory selection includes tracked deletions beneath it; a
missing literal path can select a deleted tracked file.

Over keeps this staging in a checkout index of its own, not in the source repository's
Git index, so `git status` in the source repository stays clean. `git diff --cached`
and `git commit` there do not see it: use [`over diff --staged`](diff.md) and
[`over commit`](commit.md). The checkout index is stored under
`refs/worktree/over/staged` in the source repository, or
`refs/worktree/over/staged-on/<branch>` for a tracked branch with its own
[host branch](sync.md#the-host-branch). While the overlay tracks the checked-out
branch, entries you stage with `git add` in the source repository are also part of it.
See
[ADR-040](../adr/040-virtual-checkout-staging-stays-out-of-the-source-index.md).
`over add --crypt` is the exception: it stages in the source repository's index.

Fresh virtual checkouts share directories and own individual projected files.
Naming a new destination file acquires it for the selected overlay, whether that
overlay was inferred, named, or picked. Recursive selections stage known owned files
and, only with a named or picked overlay, acquire eligible unowned files. They skip files owned by
other overlays; directly naming another owner's file fails. New files remain ordinary
files and are staged at their canonical source paths, including with `--crypt`.
Unstaging or resetting an acquired file does not release its ownership. Unapply
the association when removing its ownership.

`over add` is the only command that lists files in a checkout to find new ones, and
only below the paths you name. Every other command reads tracked paths. When it lists
a directory, `over add` skips files that the overlay's `.overignore` rules or the
source repository's own ignore rules (`.gitignore` files and `.git/info/exclude`)
exclude, unless you name the file itself. The user-level global ignore file is not
applied, because it usually hides personal files such as `mise.toml` that an overlay
exists to manage.

### Repositories inside a checkout

A directory that contains `.git` (a clone, a linked worktree, or a workspace that
holds a bare repository and its worktrees) is another repository. Its own files
belong to its history, so `over add` never adds them. The overlay can still own the
files that repository does not track, such as `project/.config/mise.toml`, provided
the repository is tracked by the overlay (a `git:` entry, see
[`over git mount`](over-git-mount.md)).

In a terminal, `over add` asks about the repositories it finds:

1. One list shows every repository below the paths you named. Repositories the
   overlay already tracks, and repositories that contain a file you named, are
   checked. Unchecked repositories and everything in them are skipped.
2. A checked repository the overlay does not track yet is mounted with the
   properties `over git mount` pre-selects (URL, branch, worktree settings), and a
   summary is printed. Run `over git mount` inside the repository to choose the
   properties yourself.
3. For each checked repository, a second list offers its untracked files: files the
   repository does not track, that its own ignore rules do not hide, and that the
   overlay does not already own. Nothing is pre-selected. For a workspace with a bare
   repository, the files beside its worktrees are listed. The files you select are
   added, and the repository's `.git/info/exclude` is updated so they no longer
   appear in its `git status`.

A file you name inside a repository is added without a file list, after the repository
is tracked. Without a terminal, or with `--dry-run`, nothing is asked: repositories
the overlay does not track are reported and skipped, and `over add` exits normally.
Naming a file inside an untracked repository without a terminal fails and tells you
to run `over git mount`.

This also applies to existing exclusive checkout deployments, which no longer
discover target additions anywhere else.

```sh
over add --overlay workspace/client /etc/client/config.toml
over commit --message "Update client configuration"
```

Staging records a snapshot. Further edits stay unstaged, and `over commit`
without an explicit overlay or paths commits only staged ordinary changes, when
the overlay can be inferred from the current context (or selected in the picker).
Naming an overlay without paths commits all its current owned changes instead.
Naming files directly with
`over commit PATH...` instead commits their current target contents, including
later unstaged edits. Status and diff distinguish staged and unstaged
content. Unrelated index entries are preserved. Sync a checkout that is
behind its source before staging, and resolve conflicting source edits
first. `--dry-run` leaves both the index and target files unchanged.

Staging a whole file also marks it resolved when
[`over sync --merge`](sync.md#resolving-conflicts) or `--mergetool` left it
unresolved, as `git add` does for an unmerged path. Edit out the conflict markers
first: Over does not check for them. Partial staging with `--patch` does not mark
a file resolved.

Use [`over restore --staged PATH`](restore.md) to unstage a file while preserving
target edits, or `over restore PATH` to discard its unstaged target changes. Use
[`over mv`](mv.md) to rename a tracked file and stage the rename in one step.

### Interactive partial staging

Use `--patch` (`-p`) to stage selected changes instead of entire files:

```sh
over add -p --overlay workspace/client /etc/client/config.toml
over add --patch --overlay workspace/client /etc/client/
over add -p
```

Without files, patch mode offers every modified or deleted tracked file of the
overlay, wherever you are in it. The overlay is inferred from the current
directory, or chosen interactively. As with `git add -p`, new files are not
offered: name them to stage them.

Changes are shown as `git add -p` shows them, on standard output and without a
pager. Over applies these Git settings:

- `color.diff` and `color.ui`, including the `color.diff.*` colors, unless
  [`--color` or `--no-color`](index.md#colors) is used
- `interactive.diffFilter`, such as `delta --color-only`, when colors are on
- `diff.context`, `diff.interHunkContext` and `diff.algorithm`

As with `git add -p`, pagers, external diff drivers and text conversion tools are
not used. A filter must print one line for each line it reads.

Choose **Accept** to stage a change or **Skip** to leave it unstaged. **Finish**
applies the accepted choices and skips all remaining changes. **Cancel**
(including Escape) discards every choice in the session. Finishing the last
choice applies accepted changes. An interrupted or failed prompt does not stage
any choices.

Press **A**, **S**, **F**, or **C** to accept, skip, finish, or cancel immediately;
these shortcuts do not need Enter. You can also navigate with arrow keys or
lowercase **j/k** and confirm with Enter; the default is **Skip**. Each choice is
on its own line, and the position of the change in its file precedes the question.

Hunks show canonical Git content after clean filters.

Already-staged changes and unrelated index entries are preserved. All target
and source working-tree files remain unchanged. If another process changes
the index while you select hunks, the operation fails: rerun it against the
new index. Index updates are atomic per repository; selections spanning
multiple repositories are not a single transaction.

Added and deleted text files, binary files, and empty-file changes are offered
as whole-file choices. Executable-mode changes are separate whole-change
choices. Manual hunk splitting/editing and file/directory replacements are
not supported in patch mode.

Patch mode only stages virtual-checkout paths owned by the selected overlay.
Directory selections skip other materializations; explicitly selecting an
unmanaged file acquires it. No files are moved
or replaced with symlinks. Explicit acquisition reserves ownership even if a later
patch session is cancelled; cancelling changes no staged snapshots.
`--force` does not accept choices automatically. Interactive selection needs
a terminal; `--patch --dry-run` displays candidate changes without prompting
or updating the index.
