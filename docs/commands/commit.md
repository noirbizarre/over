# `over commit`

For [protected virtual files](../usage/crypt.md), selected commits also include necessary
staged canonical `.gitattributes` and access metadata. The candidate tree is
checked against its own policy so plaintext cannot be committed beneath a
protected attribute. Resolve unstaged policy edits before committing; unrelated
ordinary staged paths remain outside the selected commit.

Record selected current contents, staged changes, and compatible rendered-file edits made in a
[virtual checkout](../adr/022-virtual-checkout-materialization.md) back
into the overlay's own source repository, as a normal git commit.

```text
Usage: over commit [OPTIONS] [PATH]...

Arguments:
  [PATH]...  Select an overlay name or paths to commit

Options:
      --overlay <NAME>     Select the overlay (otherwise infer from paths or active context, then choose interactively)
  -H, --home <HOME>        Configuration and overlays root [env: OVER_HOME=]
  -r, --target <TARGET>    Set the target directory (defaults to ~) [env: OVER_TARGET=]
  -d, --debug              Toggle debug traces
  -m, --message <MESSAGE>  Commit message
      --no-prompt          Never prompt; use --message or an auto-generated message
  -a, --all                Commit every modified or deleted tracked file, not only staged ones (not `over status --all`, which selects every overlay)
  -v, --verbose            Toggle verbose output
      --log-file <PATH>    Append operation diagnostics to a private file
  -h, --help               Print help
```

The first positional operand can name an overlay, as in `over commit work`.
An overlay name takes precedence over a matching path; use `./work` to select
the path instead. Further operands restrict the commit to those paths.

When no overlay is named, infer the overlay from the named paths' recorded
checkout ownership, or from the current source descriptor, Git association, or
recorded checkout context.

Operands can belong to different overlays, as in
`over commit ~/.gitconfig ~/.config/mise/conf.d/worktrees.toml`. All selected
overlays must share one source repository, and their files are recorded together in
a single commit, so a change that spans overlays stays one change. Each overlay
contributes only the files its own operands name, even when overlays deploy into the
same directory. `--message` is the message of that commit. Without it, one prompt
asks for it, and the auto-generated message counts the files of every overlay.
Over checks every overlay before committing, so a conflict, an unstaged source edit
or a path outside the overlay stops the command with nothing committed. Overlays in
different source repositories cannot be committed together and are refused.

An operand that several overlays own, such as a directory they all populate, is
not assigned to an overlay chosen by other operands. Choose its overlay
interactively, or use `--overlay NAME`. When other operands belong to several
overlays, a path that no overlay records is an error; with only one overlay, such
a path is checked against that overlay as before.
The configured `host_overlay` is not a
fallback, even with `apply.default_to_host` enabled. Missing or ambiguous
selection offers a picker with terminal stdin and stderr, unless `--no-prompt`
is set; otherwise use `--overlay NAME`. Selection does not resolve ambiguous
source mappings or bypass ownership validation. See [selection](../usage/selection.md).
Commit does not discover every overlay to infer ownership.

An explicit `--overlay NAME` retains the configured host's
[data context](../configuration/overlay.md#consumer-metadata-data) for path rendering.
Only the selected overlay's own checkout entries are committed. `--overlay NAME` selects
one overlay for every operand.
This also applies when multiple applications project files into the same home:
their source snapshots and checkout checkpoints remain independent. A uniquely
owned file operand selects its overlay even from a shared destination directory.

For ordinary files, path operands commit **current target contents**, including
unstaged edits and owned additions or deletions. No `over add` is needed.
If a selected file has both staged and unstaged edits, its current target contents
replace the earlier staged snapshot in this commit. New files without recorded
checkout ownership must first be acquired with `over add --overlay NAME`.
For generated files, operands select current rendered edits for conservative
[reverse patching](#rendered-file-edits). Naming an overlay without paths selects
all its current owned changes and compatible rendered edits. Without an explicit
overlay or paths, all owned staged changes and compatible rendered edits are selected.
With `--all` (`-a`), as with `git commit -a`, the commit includes every modified or
deleted tracked file in the overlay's checkouts, plus what is already staged, without
staging them first. The overlay is inferred as usual, so it does not need a name. A file
that Git does not track yet is not included, even one that `over add` admitted without
staging its content: stage it with `over add` first. Path operands limit `--all` to those
paths. Rendered files with compatible edits are included, as when an overlay is named.
Directory operands select descendants;
shell-expanded glob matches are accepted as multiple paths. Quoted wildcard
expressions are not expanded by `over commit`.

Relative paths used to infer ownership retain their invocation-directory meaning.
Otherwise, relative paths resolve from the current directory when it is inside the selected
overlay's source or checkout target. Outside those contexts, including when selecting another
overlay with `--overlay`, they resolve from that overlay's source root. Absolute
source and target paths are also accepted. Unrelated untracked directories and
other overlays are not scanned.

## Example

After editing a file in an applied [virtual checkout](../configuration/materialization.md):

```sh
over commit --message "Update client settings" \
  ~/.config/client/settings.json
```

See the [complete checkout example](../examples.md#edit-ordinary-files-with-checkout)
for source initialization and the mapped layout. Commit does not push a remote.

Without `--message` or `--no-prompt`, enter a single-line message below the
question. Arrow keys, Home/End, Backspace and Delete edit the draft. An empty or
whitespace-only answer uses an auto-generated message; Escape or Ctrl+C cancels
the prompt without committing. Sync-time commit prompts use the same editor.

## What it does

For ordinary files in the named overlay's own virtual checkout entries (never a `uses`
dependency's — that content belongs to a different overlay):

1. With an explicit overlay and no paths, with `--all`, or with path operands, captures current
   target contents for the selected owned files. Only tracked paths, admitted paths and
   named files are read: the checkout is never listed to look for other files, so
   repositories nested in it are not read. Otherwise, selects files staged with
   [`over add`](add.md) in the source repository's Git index.
2. If a selected file changed both locally and in the source repository, to
   different content, refuses to commit at all. It does the same for a file that
   `over sync --merge` or `--mergetool` left unresolved, until `over add` or
   `over restore` settles it. Resolve the conflicting files first (`over status`
   names them; see [resolving conflicts](sync.md#resolving-conflicts)).
3. Otherwise, with something to commit, asks for a commit message
   (`--message` skips the prompt; `--no-prompt` with no `--message` falls
   back to an auto-generated one).
4. Uses the selected snapshots, updates just those paths in the
   source repository's current tree (everything else in that repository —
   sibling overlays, unrelated files — is carried over untouched), and
   creates a normal, single-parent commit on top of the source
   repository's current `HEAD`.
5. Advances participating checkout checkpoints to the new commit.
   Unselected target edits remain visible and unchanged. Without an explicit overlay or path operands,
   later unstaged edits to staged files also remain outside the commit. Selected source
   working-tree files are brought into agreement with the commit after
   checking that doing so preserves existing source edits.

Mapped and residual checkout units are committed together. Unrelated
staged files are preserved in the index and excluded from this commit.
A checkout whose ordinary source content has advanced must be synced first.

Commits use Git's configured identity and signing settings, including
`commit.gpgSign`, `user.signingKey`, `gpg.format`, and `commit.cleanup`. Git runs the configured
`pre-commit`, `prepare-commit-msg`, and `commit-msg` hooks against an isolated
index containing the selected snapshot. Message edits are accepted; hooks that
change that snapshot are rejected so generated-file provenance stays accurate.
Inspect hook-created working-file changes and retry. Hook or signing failures
do not publish the commit. `post-commit` runs after HEAD advances; a failure in
that hook does not undo the successful commit.

Preparation remains bound to the original source parent and index. Source checks
include file type and Git-relevant executable bits, so mode-only hook edits are
preserved and require a retry. If Git exits unsuccessfully after publishing the
prepared commit, Over recognizes that commit and finalizes it instead of restoring
old source files. Staged deletion of root `.gitattributes` requires an explicit Git
commit; it is not included implicitly with a selected checkout change.

Sync preserves independent staged and unstaged edits while reconciling
non-conflicting source advancement. Source updates are prepared before HEAD
advances; failures applying them or creating the commit attempt to restore
source backups. Failed restoration retains backups and reports their paths.
Existing source access permissions are retained; ordinary unstaged source content or
executable-bit edits are rejected rather than overwritten.

This is limited source-update recovery, not whole-command/crash rollback.
Checkpoint persistence happens after the commit: it can fail after HEAD has
advanced, and participating checkpoints may be only partly updated. That error
identifies the successful commit; inspect HEAD and checkout status before
retrying. Use `over diff NAME` to inspect current target edits or
`over diff NAME --staged` to inspect staged snapshots;
commit has no dry-run flag. See [Safety and recovery](../usage/safety.md).

Without an explicit overlay or path operands, `over commit` does not include ordinary
unstaged target changes. Use `over add` to stage a snapshot first, or name the files
directly in `over commit PATH...` to commit their current contents. Naming an overlay
without paths selects all its current owned changes instead, and `--all` selects all
modified or deleted tracked files without naming the overlay.

The resulting commit is entirely ordinary: inspect it with `git log`/`git
show`/`git diff` directly in the overlay's source repository, and push it
to a remote like any other commit.

## Rendered-file edits

For generated physical files in a virtual checkout, `over commit` compares the
recorded rendered snapshot with the current file and attempts to translate its
textual hunks into changes to the tracked source template. No `over add` is
needed for these files. Source-template and rendered-destination operands both
select them, including destinations whose template extension was stripped.

```sh
# After editing a literal setting in the rendered checkout file:
over commit --overlay workspace/client --message "Update literal setting" \
  ~/.config/client/settings.json
```

Only uniquely matching whole literal lines and uniquely anchored insertions are
supported. Changes to expression output, ambiguous repeated content, template
control structures, comments, multiline expressions, whitespace trimming, binary
files, and rendered mode changes are rejected conservatively. The recorded
rendering must be reproducible with the current context and rules. This is
best-effort textual patching, not reverse Jinja evaluation. Files generated only
by extension stripping can use direct textual patches.

Independent source changes are allowed only when provably disjoint. Existing
selected staged template edits are included, while unstaged source edits remain
unstaged. Overlapping source changes are never overwritten. The resulting normal
Git commit contains source templates, never rendered artifacts.

Protected templates support the same literal reverse patches while the matching
repository key is unlocked. Source layers and previous renderings are decoded
for translation; source commits and generated/consumed-render snapshots retain
their [encryption policy](../usage/crypt.md#protected-generated-snapshots) at rest.

Each template succeeds or fails as a whole. Successful files and selected ordinary
changes selected by operands (or staged changes without operands) are committed
together even if another reverse patch fails. The
command reports the successful commit and conflicting destination/source paths
and hunk ranges, then exits unsuccessfully while conflicts remain. Diagnostics
omit rendered values. Edit the source template manually to resolve unsupported
or conflicting changes.

Physical rendered files are preserved on both success and failure. If independent
source changes were committed too, run `over sync` to apply them before making
further rendered edits. Repeating commit without more edits does not replay the
successful patch. Interrupted generated-checkpoint publication is journaled;
rerun `over commit` to finish it after a successful source commit.

## What it never does

- Commit anything in a *declared* `overlay.git` repository nested inside
  the overlay (a plugin manager's clone, etc.) — `over commit` only ever
  acts on virtual checkout entries, and refuses outright
  (`overlay is not checkout-materialized`) if the named overlay has none.
- Silently pick a side for overlapping local and source changes. Ordinary
  selected conflicts block the commit; reverse-patch conflicts leave that
  template untouched while independent successful files can still be committed.
- Include unrelated changes outside the managed paths in the source repository.
  Necessary staged canonical encryption policy (`.gitattributes`) and access
  metadata are included with selected checkout changes, even outside those paths.

See [ADR-022](../adr/022-virtual-checkout-materialization.md) for the full
design rationale.
