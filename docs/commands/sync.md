# `over sync`

Bring applied overlays up to date with the local Over source repository: add what is
missing from the target, refresh virtual checkouts, and bring your recorded changes into
the source. Optionally pull the source repository first and push its commits afterward.
Use [`over apply`](apply.md) once to apply an overlay, then `over sync` every day.

Without `--pull` or `--push`, sync does not contact the source repository's remote. It
still uses the network to clone a [declared repository](#declared-git-repositories) that
is missing.

```text
Usage: over sync [OPTIONS] [OVERLAY]...

Arguments:
  [OVERLAY]...  Names of the overlays to sync (infer active context; host_overlay requires sync.default_to_host)

Options:
  -H, --home <HOME>         Configuration and overlays root [env: OVER_HOME=]
  -r, --target <TARGET>     Set the target directory (defaults to ~) [env: OVER_TARGET=]
  -d, --debug               Toggle debug traces
      --no-uses             Skip dependency operations, retaining dependency data
  -a, --all                 Sync every overlay, retaining configured host_overlay data
  -v, --verbose             Toggle verbose output
      --log-file <PATH>     Append operation diagnostics to a private file
      --color               Always use color
      --no-color            Never use color
      --pull                Fetch and rebase the Over source repository before local sync
      --no-pull             Disable source-repository pull for this invocation
      --push                Push existing source-repository commits after successful local sync
      --no-push             Disable source-repository push for this invocation
      --pull-only           Only bring targets up to date with the local source
      --push-only           Only record checkout changes and fast-forward the source to them
      --merge               Merge files edited in the target and in the source, writing conflict markers where both sides differ
      --mergetool[=<TOOL>]  Merge files edited in the target and in the source with Git's merge tool (default: merge.tool)
  -n, --dry-run             Report what would happen without syncing
  -i, --install             Run root and overlay install lifecycle hooks
      --no-prompt           Never prompt; report what needs an answer (new overlays, conflicts, local changes) as blocked instead
      --sudo                Use sudo to read protected targets, to infer the overlay and for --dry-run
  -h, --help                Print help
```

When `OVERLAY` is omitted, [infer active context](../usage/selection.md), then use
the configured `host_overlay` only if root `sync.default_to_host` is true.
This option defaults to false and is independent of `apply.default_to_host`.
Missing context without an enabled host fallback, or equally strong overlay
candidates, can offer an interactive chooser before any remote operations.
The chooser requires terminal stdin and stderr and is disabled by `--no-prompt`;
otherwise supply an explicit name or `--all`. Conflicting ownership and ambiguous
mappings within one overlay remain errors. Ambiguity never selects the host
automatically. Explicit names always win, and `--all` explicitly syncs every
overlay regardless of context. Several names sync each listed overlay in one run,
reported in the order given, with one source pull and one push for the whole run.
A repeated name is synced once, an unknown name fails the command before any
pull or change, and names cannot be combined with `--all`.
Explicit `OVERLAY` and `--all` retain the configured host's
[data context](../configuration/overlay.md#consumer-metadata-data).
`--no-uses` skips dependency operations, not their data.

For single-host repositories, opt into bare sync independently of bare apply:

```toml
host_overlay = "hosts/laptop"

[sync]
default_to_host = true
```

## Adding what is missing {#adding-what-is-missing}

For each selected overlay, and each overlay it `uses`, sync adds what `over apply` would
add: links, generated and decrypted files, managed blocks, virtual checkouts, declared
repositories, and permissions. A link you deleted by hand is created again. Sync does not
remove the link of a file that was deleted from the overlay. `--push-only` adds nothing.

- **Something else is at the destination.** In a terminal, sync asks the same question as
  [`over apply`](apply.md). Without a terminal or with `--no-prompt`, it keeps your
  file, reports it as blocked, and adds the rest.
- **The overlay was never applied.** Sync reports it as blocked and names the
  `over apply` command to run. `--all` leaves out overlays that are not applied and prints
  how many.
- **An applied overlay `uses` a new one.** Sync asks whether to apply it (default: yes).
  If you decline, the rest is synced and the next sync asks again. Without a terminal or
  with `--no-prompt`, the new overlay is reported as blocked.

Sync considers an overlay applied when it is in the
[list of applied overlays](apply.md#list-of-applied-overlays), or when the target contains
something only that overlay can have created. A file of yours at a destination is not
enough. See [ADR-044](../adr/044-sync-completes-an-applied-overlay.md).

## The host branch

[`over commit`](commit.md) records on `host/<hostname>`, a local branch that is not
checked out. `over sync` brings those commits into the branch the overlay
[tracks](branch.md#the-branch-an-overlay-tracks), which is usually the one checked
out in the source repository.

Overlays can track [different branches](switch.md), and one `over sync` run
synchronizes each against its own. Each other branch has its own host branch,
`host/<hostname>@<branch>`. A branch that cannot be rebased is reported for its
overlays, and the other overlays are synchronized. Source files change only for a
branch that is checked out in a worktree. `--pull` and `--push` cover only the
branch checked out in the source repository.

For each tracked branch:

1. When that branch has moved, for example after a pull, sync rebases the host
   branch onto it. Your files and both branches stay as they were if the two
   changed the same lines; the message names the files. Resolve with
   the `git rebase` command that the message prints, which names the tracked branch
   and its host branch, switch back to your branch, and rerun
   `over sync`. `--push-only` skips the rebase.
2. After reconciling the checkouts, sync fast-forwards your branch to the host
   branch, which updates the source files. `--pull-only` skips this step.

The fast-forward follows Git's rules: it is refused when you edited or staged a
file that the commits change. Commit or discard that change, then sync again.
Commits are brought in even when another file of a checkout is blocked or in
conflict.

Until then, checkouts read the host branch, so they do not see commits made on your
branch since the host branch started. Meanwhile symlinked overlays, `over log`
and `git log` show your branch without these commits. Over never pushes the host
branch; you can push it with Git. See
[ADR-041](../adr/041-over-commit-records-on-a-host-branch.md).

## Source-repository remote synchronization

Enable operations per invocation or through root [`sync` settings](../configuration/root.md#source-synchronization):

```sh
over sync workspace/client --dry-run
over sync workspace/client --pull --push
over sync workspace/client --no-pull --no-push
over sync workspace/client apps/kitty
```

`--pull` / `--no-pull` override only configured pull; `--push` / `--no-push`
override only push. These are independent of local `--pull-only` / `--push-only`.
There is no fetch-only flag: run ordinary `git fetch` in the source repository.

The order is:

1. Resolve and validate selection, including any eligible interactive choice,
   before remote changes. Explicit `--all` bypasses single-overlay selection.
2. Pull once for the Git worktree containing `--home` / `OVER_HOME`: fetch its
   current branch's configured upstream and rebase local commits onto it.
3. Reload root configuration and overlay discovery. Resolve selection, metadata,
   contexts and desired state from the updated source. A removed explicit overlay
   or changed inferred/host identity requires correction and a rerun. A deliberate
   chooser selection survives the pull and is reloaded by name.
4. Rebase the [host branch](#the-host-branch), reconcile all selected virtual
   checkouts locally, then fast-forward to the host branch.
5. Push existing source commits to the configured upstream, without force, only
   after every local operation succeeds. An empty selection is also successful.

Both remote settings default to false. Invocation policy is resolved before pull;
changes to remote defaults fetched during this invocation apply next time. Pull
and push require an attached branch with a configured upstream; they do not assume
`origin` or matching local/remote branch names. They never stage or commit source
changes. The separate local virtual-checkout phase can explicitly ask to commit
target edits, as described below.

A dirty source worktree or index blocks pull before fetch. Over never auto-stashes
or discards source edits. An existing rebase stops sync before descriptor parsing.
A new rebase conflict leaves Git's native state and markers intact and prevents
target reconciliation and push. Resolve in the source worktree with ordinary Git:

```sh
git rebase --continue  # after resolving and staging conflicts
git rebase --abort    # to abandon the rebase instead
```

Then rerun `over sync`. The removed `over sync --continue` and `over sync --abort`
flags are rejected; use native Git recovery commands instead. Invalid descriptors in an
all-overlay selection also fail the command and prevent push, rather than being skipped.

Push failure is reported even though local reconciliation has completed. It does
not roll back local success; resolve non-fast-forward rejections with Git.
Dry-run never fetches, rebases, pushes, writes Git objects/refs, or contacts remotes.
It reports configured operations; remote state may have changed since the last fetch.

## Hooks

`over sync` runs these [lifecycle hooks](../configuration/root.md#lifecycle-hooks),
declared in the root descriptor and in overlay descriptors:

| Event | Runs | A failure |
| --- | --- | --- |
| `pre-sync` | After overlay selection, before the source pull. | Stops sync before the source repository changes. |
| Root `install` | With `--install`, before anything is added to the target. | Stops sync before the target changes. |
| Overlay `install` | With `--install`, after local reconciliation. | Stops sync; local reconciliation stays done. |
| `post-apply` | Only for an overlay this sync applied for the first time, and only its own hooks. | Stops sync; local reconciliation stays done. |
| `post-install` | Root only, with `--install`, after the hooks above. | Stops sync; local reconciliation stays done. |
| `post-sync` | At the end of every sync, after local reconciliation succeeds and before the source push. | Stops sync before the push; local reconciliation stays done. |

For `pre-sync` and `post-sync`, root hooks run once, then the hooks of every selected
overlay and of the overlays it `uses`, dependency-first, as in `over apply`. `--no-uses` skips
dependency hooks. Hook entries, `when`, `env`, `cwd`, `sudo` and builtins work as in
`post-apply`. Hooks receive the existing lifecycle variables, with `OVER_HOOK_EVENT`
set to the event name; sync adds no variables about its results.

- Files added to an applied overlay do not run `post-apply`. Put a command to repeat
  when files change, such as `fc-cache`, in `post-sync`, and also in `post-apply` if it is
  needed at the first application.
- The hooks of an overlay that is not applied never run. If part of a new overlay is
  blocked, its `post-apply` hooks do not run, and a warning names the `over apply`
  command to run afterward.
- `post-sync` does not run when an overlay needs attention, because sync then ends
  with an error before the push.
- `--dry-run` runs no hooks, and a sync started from inside a hook runs none.
- `--pull-only` and `--push-only` do not change hook dispatch. Hooks run whether or not
  a pull or push is enabled.
- `pre-sync` hooks come from the descriptors as they were before the pull. A pull
  can change descriptors, and `post-sync` hooks come from the updated ones.

## Declared Git repositories

All repositories declared by an overlay's `git` map, including root entries and
worktrees, have independent Git lifecycles. Manage their fetch, merge, rebase, push, and
conflict recovery with ordinary Git: `over sync` does none of these.

Sync clones a declared repository that is missing. If the clone fails, the repository
is reported as blocked and the rest is synced. In an existing repository, sync applies the
declared settings, such as `config` values, missing remotes and missing worktrees. When the
declared `tag` or `rev` changed, sync checks it out only if the repository has no uncommitted
changes and no commit would be lost; otherwise it reports the repository as blocked.

Sync also settles a remote URL that differs from the declaration. In a terminal you
choose to overwrite the repository's URL (not with `--push-only`), record the
repository's URL in the overlay (not with `--pull-only`), or skip. Without a
terminal, with `--no-prompt`, or when skipped, the repository is reported as
blocked.
The obsolete declared-checkout synchronization library API and its `sync.toml`
history support have been removed. Existing history files are ignored, including
by `over doctor`; they are neither migrated nor deleted. Current virtual-checkout
associations in `virtual_checkout.toml` remain operational state.

## Virtual checkouts (`mode = "checkout"`) {#virtual-checkouts-mode-checkout}

A [virtual checkout](../adr/022-virtual-checkout-materialization.md) has no `.git`
at its target and uses the overlay's source repository. Its reconciliation phase
is entirely local, after any optional source pull.

When targets are inside a host Git worktree, sync establishes managed
`.git/info/exclude` protection before publishing new leaves. It retains prior
protection if reconciliation fails, then reconciles the inventory after success.
Malformed managed blocks must be repaired before syncing. Dry-run does not change
exclusions, and unrelated neighboring files remain visible to host Git.
When the host Git repository already tracks a managed file, an interactive sync
asks, once per path, whether to remove the file from the overlay (default: no);
see [files tracked by Git and managed by over](status.md#files-tracked-by-git-and-managed-by-over).
`--no-prompt` or a non-interactive run only warns.
Known generated conflicts require attention and a nonzero exit status in both
dry-run and real sync; preview still preserves files, Git objects/refs, and state.

Reconciliation outcomes:

- Nothing changed anywhere → up to date.
- Only source content changed → refresh the target automatically. Local
  `--pull-only` / `--push-only` still gate this pull direction.
- Only the target has staged changes, with no unstaged edits → ask for
  confirmation and a commit message before committing into the source, as with
  `over commit`. Declining or `--no-prompt` reports blocked without changes.
- Unstaged target edits → report blocked. Select changes with `over add` and
  commit with `over commit` first.
- Independent source and local changes → refresh only source-changed paths after
  checking target/index snapshots. Preserve local edits and staged snapshots,
  then handle remaining local changes in the same invocation: offer to commit
  staged-only changes, or report blocked for unstaged edits, `--no-prompt`, or
  `--pull-only`. A completed refresh does not make pending local changes successful.
- Different changes to the same file → report a conflict, naming each file,
  without changing anything. Merge it with `--merge` or `--mergetool`, or choose
  a side, as described in [Resolving conflicts](#resolving-conflicts).

### Resolving conflicts

A file is in conflict when it was edited in the target and, to different content,
in the source repository since the last sync. The conflict line lists each file
with its source path:

```text
✘ conflict: apps/mise: 1 file edited in the target and in the source since the last sync
      ~/.config/mise/conf.d/worktrees.toml (source: ~/.dotfiles/apps/mise/.config/mise/conf.d/worktrees.toml)
    merge with over sync --mergetool or over sync --merge (conflict markers); over diff shows both sides; over restore FILE takes the source version
```

[`over status`](status.md) lists the same files under the conflict, and marks them
`UU` in its changes. Three ways to resolve a file:

- **`over sync --merge`** merges the base, the target and the source version of
  each file the way `git merge` does. Edits that do not overlap combine. Where both
  sides changed the same lines, the target file receives Git conflict markers
  labelled `target` and `source`. Edit the file, then run `over add FILE` to mark
  it resolved, and `over commit` to record it in the source repository.
- **`over sync --mergetool[=TOOL]`** opens Git's merge tool on each conflicting
  file, with the target as `LOCAL` and the source as `REMOTE`. It uses
  `merge.tool` and the `mergetool.*` settings from your Git configuration, or the
  tool named on the command line. A file the tool settles is written to the target
  without markers. The command needs a terminal, so it is refused with
  `--no-prompt`. Over runs the tool through `git mergetool` in a scratch
  repository, so `git` must be installed.
- **`over restore FILE`** discards the target's edit and takes the source version.

After a merge, the checkout moves to the source revision. Your merged file shows as
an ordinary local edit; files still holding overlapping edits stay listed as
conflicts in `over status` and `over sync`, and `over commit` refuses them, until
you run `over add FILE` or `over restore FILE`. A file that cannot be merged as
text (binary files, a file deleted on one side and edited on the other, a symbolic
link, or an executable bit changed differently on both sides) keeps the target's
version and is listed the same way.

Merging is part of the pull direction, so `--merge` and `--mergetool` cannot be
combined with `--push-only`. With `--dry-run`, sync reports how many files it
would merge and changes nothing.

### A renamed overlay

If you rename an overlay's directory in the source repository (for example
`overlay-x` to `overlay-y`) and commit the rename, the next `sync` makes the
existing checkout follow the new name. It prints one line:

```text
✔ overlay overlay-x was renamed to overlay-y; the checkout at ~ now follows it
```

The checkout's files, local edits and staged changes are not touched. Source
changes committed together with the rename reach the target in the same run.

`sync` treats a directory as the renamed overlay when it is in the same source
repository and holds at least half of the old overlay's files at the same relative
paths. If several directories qualify, `sync` stops and lists them. If none
qualify, the checkout is reported as before. A rename that is not committed yet is
not followed.

`--dry-run` prints the line with "would follow" and changes nothing. The
[`apply` command](apply.md#a-renamed-overlay) does the same. Checkouts of generated
files (templates that rename their output) and records from older versions that do
not store their source repository are not followed; unapply and apply them again.
See [ADR-036](../adr/036-a-checkout-follows-an-overlay-renamed-in-its-source-repository.md).

### Reading the output

Each selected overlay with a checkout, an addition or a remote URL to report prints a summary
line, then the checkouts that need attention (with `--verbose`, every selected overlay
prints a line). A checkout declared by an overlay that the selected overlay pulls in
with `uses` is listed under that overlay's name, because most checkouts share the
same target (such as `~`).

- `✔` (green): something was added or updated, the checkout was refreshed, or the
  summary counts such outcomes. The name in parentheses is the overlay that declares it.
- `✨`: staged changes of the checkout were committed.
- `⚠`: the summary counts previews. Each preview line starts with `would`.
- `●` (dimmed): nothing changed. These lines appear only with `--verbose`.
- `✘` (red): the checkout is blocked or in conflict. The command exits with a
  failure status and prints no closing error, because the lines above already
  say what needs attention.

A blocked line names the overlay, the issue, and, in parentheses, what to do:

```text
✘ blocked: apps/kitty: uncommitted changes, unstaged edits are preserved (stage selected paths with over add, then run over commit)
```

With `--verbose`, the lines grouped under an overlay name show the target
instead (for example `● up to date: ~`).

With `--verbose`, every checkout is listed, grouped by the overlay that declares
it: the selected overlay first, then the overlays it uses.

Dry-run never prompts or mutates virtual checkouts. Refresh preserves private
access restrictions such as `0600`, while applying Git's executable bit.
See [Safety and recovery](../usage/safety.md) and
[Materialization](../configuration/materialization.md#editing-and-lifecycle).

### Generated checkouts

Checkouts containing [file templates](../configuration/overlay.md#file-templates)
use a generated desired snapshot rather than raw template text as their base.
Source template contents come from the [last commit](branch.md#the-last-commit); newly resolved context data
can change the desired render without a source commit.

Sync compares three versions: the previous generated snapshot, the physical local
file, and the new desired render. Local-only edits are preserved and reported
with both destination and source-template paths. Non-overlapping textual edits
are merged automatically. Overlapping, binary, and delete/modify conflicts retain
the exact local file; sync reports the affected paths without printing values or
writing conflict markers. Conflicts stay visible on later sync/status runs.

The desired snapshot advances after reconciliation, including when local files
conflict. Merged/local content remains outside that desired snapshot. To accept
the generated desired version and clear a conflict, use `over restore PATH`.
Alternatively, edit the source template and sync a compatible result. Generated
destinations cannot be ingested through add, patch-add, or Absorb.
[`over commit`](commit.md#rendered-file-edits) can reverse-patch unambiguous
literal edits into source templates. Sync's offer to commit ordinary staged
files does not select rendered edits. After a reverse commit preserves independent
source changes, sync applies their committed rendering without replaying the
consumed local patch.
Ordinary non-template siblings retain their source staging workflow. A recursive
add containing generated destinations fails before staging anything.

Generated snapshots are complete Git trees/commits under local
`refs/over/generated/<checkout-id>` refs, chained to preserve internal history.
They do not move the user's `HEAD`, branches, or index. XDG state retains only
checkout/provenance/ref/conflict metadata, not duplicate snapshot contents.
Status and explicitly requested diffs compare generated output; diffs can display
the rendered values. Reporting and dry-run do not publish objects or refs.

Snapshots preserve their source entries' [encryption policy](../usage/crypt.md#protected-generated-snapshots).
Protected templates and ordinary protected siblings are encrypted in Git objects;
reconciliation decodes them transiently with the unlocked key. Unprotected
templates can still place locally rendered secrets in plaintext Git objects.
The refs themselves do not encrypt anything. Over never configures a push refspec for the generated
namespace. It is private by convention, not an access-control boundary: explicit
refspecs and `git push --mirror` can publish it. Removing a checkout/ref is not
secure erasure of Git objects or their history.
