# `over status`

Use the shared [`--log-file` option](index.md#shared-options-and-selection) to
retain selected inspection summaries.

Inspect reconciliation health and overlay-managed staged/unstaged changes, even before
the overlay has ever been applied. `over show` is a compatibility alias with
the same options, output, and exit status.

```text
Usage: over status [OPTIONS] [OVERLAY_OR_PATH]...

Arguments:
  [OVERLAY_OR_PATH]...  Check overlays or matching source/target paths (defaults to active context, host_overlay, or all applied overlays)

Options:
  -H, --home <HOME>      Configuration and overlays root [env: OVER_HOME=]
  -r, --target <TARGET>  Set the target directory (defaults to ~) [env: OVER_TARGET=]
  -d, --debug            Toggle debug traces
      --no-uses          Skip dependency operations, retaining dependency data
  -a, --all              Check every applied overlay, retaining configured host_overlay data
  -v, --verbose          Toggle verbose output
      --log-file <PATH>  Append operation diagnostics to a private file
      --color            Always use color
      --no-color         Never use color
  -s, --short            Show stable staged/unstaged file rows only
      --sudo             Use sudo to read protected targets
  -h, --help             Print help
```

When `OVERLAY_OR_PATH` is omitted, [infer from context](../usage/selection.md), then use a configured
`host_overlay`. Ambiguous cwd context (such as a home directory shared by several
overlays) also falls back to the configured host. Without a configured host,
ambiguous context requires an explicit name or `--all`; with no matching context,
report on every applied overlay. Pass `--all` to report on every applied overlay
regardless of context or default. Ambiguous source mappings within an overlay
remain errors.

## Overlays that are not applied

A listing of the whole collection (no name, or `--all`) inspects an overlay only when
it is applied, used by an applied overlay, or expected to be applied, and prints how
many overlays it left out:

```text
105 overlay(s) are not applied and were not inspected. Name one to inspect it.
```

When every overlay is left out, status prints `No applied overlays found.` An overlay
is expected when it is the configured `host_overlay` or a
[virtual checkout](../adr/022-virtual-checkout-materialization.md) record of this
collection names it. Naming an overlay or a path inspects exactly what it names,
applied or not, so use `over status NAME` to see why an overlay is not applied.

Status finds applied overlays from the list that `over apply` and `over unapply`
keep, and checks every overlay that is not on the list for signs of a deployment: a
virtual checkout record, an existing target that is not a plain directory, or a
malformed exclude block. A list
that is missing, unreadable or out of date therefore makes status slower, not
wrong. Status never writes the list; `over doctor --refresh` rebuilds it. See
[ADR-034](../adr/034-a-cached-list-of-applied-overlays-limits-what-doctor-and-status-inspect.md).

Explicit `OVERLAY_OR_PATH` and `--all` retain the configured host's
[data context](../configuration/overlay.md#consumer-metadata-data). Each target resolves
its own metadata separately. `--no-uses` skips dependency entries, not their data.

Supply multiple overlay names, source paths, or destination paths. File paths select
the matching file; directories select their managed descendants. Relative paths
are resolved from the current directory. Names and paths are combined: named
overlays are shown in full, and paths add matching files from other overlays.
Path operands show only matching changes; configuration and reconciliation are
shown only for explicitly named overlays.
An exact overlay name takes precedence over a path; use `./` or an absolute path
to choose a path with the same spelling. Unmatched operands are errors. `--all`
may be combined with paths but not with overlay names.

Without `--target` or `OVER_TARGET`, a virtual checkout is looked for under the target
root it was applied with.

## Example

```sh
over status hosts/laptop
over status hosts/laptop --verbose
over status hosts/laptop apps/editor
over status ./config/editor
over status --all
over status --short
```

Use verbose output to trace inherited values and individual entries. For actual
content changes, use [`over diff`](diff.md); to create missing entries, preview
[`over apply`](apply.md). See [Examples](../examples.md#compose-a-host) for the
host layout used here.

## Resolved configuration

Each overlay has separate **Configuration** and **Reconciliation** sections.
Default configuration shows the description, source, target, mode, composition and,
when it differs from the target, the effective root. Verbose
configuration includes the source root, resolved target and its origin,
dependencies in composition order, target rules with resolved destinations,
materialization baseline and rule count, declared Git destinations, and
lifecycle-hook counts including install. These describe intent even when targets are missing.

Composition is displayed as a dependency tree rooted at the selected overlay.
Its children are direct dependencies; deeper nodes show transitive dependencies,
in declared `uses` order:

```text
  composition:
    └─→ workstation
        ├─→ editor
        │   └─→ base
        └─→ shell
            └─→ base (already shown)
```

Shared dependencies appear under every parent, but their subtree is expanded only
on the first occurrence. Later occurrences are marked `(already shown)`. The full
tree is visible in both ordinary and verbose output, including with `--no-uses`,
which skips dependency operations while retaining their metadata.
Verbose dependency configuration blocks retain unique dependency-first evaluation
order. Git declarations show configuration and contributing scope on indented
lines. Reconciliation entries show their owner and source → target, with a
concise reason where available.

The headings are 📦 **Overlay**, 🛠️ **Configuration** and 🚦 **Reconciliation**.
Overlay names and spinners are cyan; paths and Git repository identities are blue.
Headings and keys are bold white. Other text uses the default foreground, with
dimmed scope annotations. Tree connectors and repeated-branch labels are dimmed;
overlay names retain their semantic color at every nesting level.
The reconciliation heading includes its summary on the same line. Issue groups
have a red cross for errors or a yellow warning sign for warnings, with a yellow
label; applied entries use a green check. The summary
uses a green check for applied counts, a yellow warning for warnings, and a red
cross for errors, with one icon for adjacent counts of the same severity. An
empty reconciliation summary reads `no entries`.

Unknown-key details are available through [`over lint`](lint.md);
[`over doctor`](doctor.md) summarizes static and runtime health rather than
duplicating status's detailed report.

Use `--verbose` to expand dependency configuration, policy scopes, selectors,
permissions and excludes in cascade order. Scopes name their declaring descriptor;
mapping origins name their declaration directory. Git summaries name
the latest contributing descriptor; individual merged settings can also inherit
from earlier scopes. Hooks are local to their overlay or repository, not inherited.

Reconciliation groups findings by status, such as **Missing**, **Modified**, **Locked**,
**Conflict**, **Behind**, or **Broken**. A broken entry has an observed deployment problem,
such as a dangling link or a virtual checkout with no matching association.
`Check failed` is separate: the result could not be established. Applied entries
are summarized by default and listed with `--verbose`.

Scripts, consumer data values, remote URLs and arbitrary Git
configuration values are omitted. Hooks, including install, are described by
presence/counts without executing commands or consulting external providers.
Only positive hook-event counts are shown; scopes with no hooks are omitted.

## Exit status and read-only behavior

- `0`: status was checked and displayed successfully, including when the report
  contains warnings or errors, or the repository has no overlays.
- `1`: status could not be fully checked or displayed, including unknown overlay
  names, invalid configuration, source/index/association inspection failures and
  output errors. Findings such as missing repositories, unapplied files, conflicts
  and Git configuration drift do not cause failure.
- Invalid command-line arguments use the argument parser's error exit status (`2`).

Multiple selections produce one consolidated report, including failed checks.
Equivalent entries from shared dependencies are counted once. A failure in one overlay does not
prevent checking other discoverable overlays. Within a resolved composition,
independent checks and changes are retained when one member cannot be inspected.
Host Git protection checks require a complete deployment inventory for the
composition and are skipped if an entry cannot be inspected.
Diagnostics appear once in the report, or on stderr with `--short`.
By default, inaccessible sudo-managed targets produce an incomplete check and
one warning suggesting `over status --sudo`. With `--sudo`, status uses a shared
read-only sudo helper for sudo-managed targets. It never changes permissions or
applies the overlay; authorization failures still leave the check incomplete.
If the composition or target ownership cannot be resolved, status reports the
failure without guessing which targets are safe to inspect.

Status never applies, repairs, installs, runs hooks, fetches, or writes target
files, Git objects/index/config/excludes, or XDG state/lock files. Virtual-checkout
association metadata is read as a snapshot; older state schemas migrate only in
memory.

Status follows the [color rules](index.md#colors) of every command: redirected output is
plain unless `--color`, `FORCE_COLOR` or `CLICOLOR_FORCE` enables colors. The rows of
`--short` never have colors.

Protected-content inspection shares the existing crypt operation lock without
opening it for writing. If that administrative lock is missing, inspection fails
without recreating it; run `over unlock` on a writable source to repair the
administrative state before inspecting again. `over diff` uses the same boundary.

Ordinary staged or unstaged changes in declared Git repositories are not reported.
Changes to overlay-managed files remain visible. Use [`over diff`](diff.md) for
content diffs.

## Changes

When at least one file has changed, one ✏️ **Changes** section appears last, after the reconciliation reports, Git
configuration findings and any overall summary. Without changes, the section is not shown. Files are grouped by owning overlay;
paths show their deployment destination when known. A descriptor, shared input,
or file without a reliable destination shows its source path.
Each change is labeled `(staged)` or `(unstaged)`; a source path is labeled
`(source / staged)` or `(source / unstaged)`. Editing a file
again after staging shows both states. A file successfully added with `over add`
appears here as staged, without a reconciliation warning.

Changes includes selected overlays' tracked/staged source files (including
consumed descriptors and sidecars), operational dependencies, virtual checkout
targets. Declared Git repositories, including root declarations and their
worktrees, do not add their own file changes. Overlay-managed files deployed
inside those repositories remain in scope. Metadata-only host overlays and
external link referent repositories do not add their own file changes.
Untracked, unstaged files are omitted.

### Stable short format

`over status -s` / `--short` prints only changed-file rows, sorted by worktree,
virtual target and repository-relative path. `--verbose` does not expand it.
Each row has four tab-separated columns and ends with a newline:

```text
XY<TAB>JSON(worktree)<TAB>JSON(path)<TAB>JSON(target-or-null)
```

- For ordinary paths, `X` compares the [last commit](branch.md#the-last-commit) to the index (staged); `Y` compares index to
  working content (unstaged). Working content is the materialized target for a
  virtual checkout. Generated destinations instead compare physical content to
  the recorded generated snapshot, not template text in the source index;
  their reconciliation conflicts override the normal XY comparison with `UU`.
- Each column is one character: ASCII space means unchanged; `A`, `M`, `D`, `T`
  mean added, modified, deleted, and type-changed. `UU` means an unresolved Git
  index conflict, a generated-checkout reconciliation conflict, or a checkout file
  edited in the target and in the source since the last sync (including a file that
  [`over sync --merge`](sync.md#resolving-conflicts) left for you to settle). The
  last two can occur with a clean source index and do not imply Git conflict stages
  or conflict markers in the destination. Renames are represented as deletion plus addition.
- Worktree and virtual target are absolute paths without home abbreviation.
  The worktree identity follows Git's resolved source location, including directory
  aliases. The file path is repository-relative and uses `/` separators on every
  platform. The fourth column is JSON `null` for
  native worktrees. For an ordinary virtual-checkout association, it is a JSON
  string identifying the checkout root. For an association containing recorded
  generated state, it instead identifies each file's physical destination,
  including ordinary siblings in that association. This distinguishes multiple
  targets backed by the same source path.
- Paths are JSON-quoted strings, so tabs, newlines, quotes and backslashes are
  escaped. Selected non-UTF-8 Git paths fail inspection rather than being rendered
  lossily. There are no ANSI codes, headings, summaries, or blank separator lines.
- Empty changes produce empty stdout. Diagnostics go to stderr; any independently
  collected rows are still printed on stdout if a check fails. Reconciliation
  findings succeed; inspection and output failures still fail.
  Short mode skips Git prerequisite diagnostics and verbose
  configuration preparation, so it does not certify those settings as healthy.

For example, `MM` identifies a file modified in the index and edited again in the
working content; `A` followed by a space identifies a staged addition with no
further edits.

A checkout conflict lists each file under the `Conflict` entry, with its source
path, and shows it as `UU` in `Changes`. [Resolving conflicts](sync.md#resolving-conflicts)
describes `over sync --merge`, `over sync --mergetool` and `over restore`.

For generated reconciliation conflicts, [sync](sync.md#generated-checkouts)
preserves the local file and records the conflict. To accept the recorded
generated desired version and clear it, use
[`over restore PATH`](restore.md#generated-checkout-files), previewing with
`--dry-run` first. Alternatively, edit the source template and sync a compatible
result. Resolve actual Git index conflicts in the backing source repository;
generated restore is not an index-conflict resolver.

These representative rows show all four columns (`\t` represents a tab):

```text
M \t"/home/alice/dotfiles"\t"over.toml"\tnull
 M\t"/home/alice/dotfiles"\t"apps/editor/config.toml"\t"/home/alice/.config/editor"
 M\t"/home/alice/dotfiles"\t"apps/shell/config.toml.jinja"\t"/home/alice/.config/shell/config.toml"
 M\t"/home/alice/dotfiles"\t"apps/shell/aliases"\t"/home/alice/.config/shell/aliases"
```

The first row is a native source change; the second belongs to an ordinary
checkout association. The last two share an association containing generated
state: one maps a template source to its rendered destination, and the other
is an ordinary sibling with a per-file target as well. In this display, `\t`
stands for one literal tab in actual output.

### Inspection scope

Explicit selection, Git associations and source context load only the selected
overlay and necessary dependency/default metadata. Target-only inference may
resolve other candidates to detect ambiguity; `--all` intentionally selects all.
Read-only command caches share parsed overlays, source-policy/control-file
inventories, Git indexes and equivalent checkout inspections. Selected filesystem
inputs still require discovery for ignore rules, sidecars and non-Git-managed
materialization; status does not recursively inspect opaque managed repositories
or discover unrelated untracked target files.

## Reconciliation states

Each entry is classified into one of these health statuses. `over diff` shares
desired-state selection but presents Git changes independently of health:

| Status | Meaning |
|--------|---------|
| `Applied` | Target matches desired intent — nothing to do. |
| `Missing` | Target doesn't exist yet. |
| `Modified` | Managed metadata needs repair, a rendered artifact needs refreshing, or a generated checkout has desired-content updates. Ordinary Git edits are listed under Changes. |
| `Broken` | A dangling soft symlink, or a checkout path that isn't a valid git repo. |
| `Conflict` | Target exists and doesn't match desired intent, or a declared repository's pinned revision differs. |
| `Behind` | An ordinary virtual checkout has source updates to apply; associations containing generated state use `Modified`. |
| `Diverged` | A virtual checkout has local edits and the source has updates that do not conflict with them. |
| `Locked` | Encrypted content requires unlocking before it can be verified. |

Without `--verbose`, only entries other than `Applied` are printed; pass
`--verbose` to also print unchanged entries.

## Declared `git` repositories

Every `git` entry, whether declared at the overlay's own root (`git = "<url>"`,
or a `"."` key) or a subpath, is a **declared, provisioned resource**: its status only
reflects whether it's present and its declared configuration
(`url`/`tag`/`rev`/`remotes`/`config`) is applied. Uncommitted changes,
local commits, untracked files, or an in-progress merge inside it never
make it `Modified`/`Ahead`/`Behind`/`Diverged`/`Conflict` — that content
isn't something `over` manages. This also applies to all of its Git worktrees.
Configuration drift appears as individual warnings
in **Git configuration**, separately from content conflicts. Tag/revision drift
retains its reconciliation conflict classification. `over sync` and `over apply` reconcile managed
settings such as declared remotes and Git configuration. A remote URL that differs
is replaced only when you accept it or pass `--force` to `over apply`; see
[`over apply`](apply.md#a-remote-url-that-differs) and
[`over sync`](sync.md#declared-git-repositories). To repair it yourself, inspect
the checkout and its intended repository identity first:

```sh
git -C /path/to/checkout remote set-url origin https://example.com/intended-repo.git
over status hosts/laptop
```

Replace the path and URL with the declared checkout and its intended `url`.
This changes the remote configuration, not the checkout's files or history. See
[ADR-021](../adr/021-declared-git-repositories-report-provisioning-not-content-status.md).

## Virtual checkouts (`mode = "checkout"`) {#virtual-checkouts-mode--checkout}

A subtree (or the whole overlay, via `mode = "checkout"`
or inherited policy) can be materialized as a **virtual
checkout**: ordinary, directly editable files at the target, with no
`.git` there at all, backed by the overlay's own source repository. See
[ADR-022](../adr/022-virtual-checkout-materialization.md) for how this
differs from a declared `git` repository above.

An ordinary checkout's status is computed against its recorded base revision —
not by inspecting a real git working tree, since there isn't one at the
target:

Only paths tracked in the overlay's recorded base, last commit or [checkout index](add.md#virtual-checkout-staging)
are inspected. Status does not crawl the target for additions: unrelated
target files and mounted repositories' own files are ignored. Explicitly tracked
overlay files inside a mounted repository are still checked. Use `over add` to
select target additions for the overlay. `over sync`, `over diff`, `over commit`
and `over unapply` read the same tracked paths and never list the target either.

A file added to the source repository after the checkout was made is not a
change in the target until the checkout receives it: it is not reported as a
deleted file. Unstaged changes are edits made in the target to what it held when
last synchronized, or to what you staged.

| Status | Meaning |
|--------|---------|
| `Applied` | No pending content or managed-metadata reconciliation; ordinary local/staged edits may still appear in Changes. A target already converged to the last commit also needs no content reconciliation. |
| `Behind` | Ordinary checkout source updates still need synchronization. `over sync` advances non-conflicting source paths while preserving independent local/index edits. |
| `Diverged` | The target has local edits and the source has updates, and they do not conflict. The counts are the files changed in the target ("ahead") and the source commits since the last sync ("behind"). |
| `Modified` | Managed metadata needs repair, or an association containing generated state has desired-content updates, including source, render-context, or generated permission changes. |
| `Conflict` | The *same* file changed both locally and in the source repository, to different content — resolve manually, then re-run. |
| `Missing` / `Broken` | Target or recorded association is missing. Apply can create a missing target; see lost-association guidance below for existing files. |

Associations containing generated state compare the previous generated snapshot,
physical local files, and current desired output. Their pending desired-content
updates use `Modified`, including updates to ordinary siblings in that association,
rather than ordinary checkouts' `Behind`. See
[generated checkout synchronization](sync.md#generated-checkouts).

Specific added/modified/deleted files appear in the final Changes section,
independently of checkout health. Select ordinary edits with `over add`, then run
`over commit`; generated destinations instead support
[compatible rendered-file commits](commit.md#rendered-file-edits). Mapped checkout units are inspected
independently, so changes confined to a mapped sibling do not make the
residual checkout behind.

### Initialization into an existing directory

`over apply` can initialize a virtual checkout in an existing directory. It
preserves the root and unrelated files, creates missing committed files, and
adopts identical files without prompting. For actual path collisions it offers:

- **Skip:** keep the existing content and continue with the other paths. The
  checkout stays initializing: `over status` reports it as broken, and the next
  `over apply` asks again.
- **Overwrite:** replace only the conflicting path with committed overlay content.
- **Absorb:** keep the existing content and copy it into the overlay's source
  working tree, without staging or committing it. Independent source edits must
  be resolved first.
- **Diff:** show differences against committed overlay content, then decide.

File/directory collisions are resolved as one group; keeping an obstructing file
also keeps it in place instead of creating files beneath it. Existing extra files
in the selected checkout scope can be selected as additions with `over add`;
they do not affect status until tracked in the checkout index. `--force` overwrites
eligible collisions; `--no-prompt` fails on unresolved collisions. Dry-run previews
without prompting. Mapping holes and protected checkout boundaries remain protected.

### Lost association metadata

The association is stored in `$XDG_STATE_HOME/over/virtual_checkout.toml`.
Losing it leaves target files intact, but loses the recorded base revision and
ownership scope needed to interpret those files. Reapplying can initialize the
existing directory against the last source commit, using the collision choices
above. That creates a new association; it cannot reconstruct the old base.

Preserve the target files, source repository history, and any remaining state
before recovery. If available, restore a matching association from a state backup
for the same target, source and mapping scope. Without that backup, initialization
against current source content does not recover its previous base. Keep an
independent copy of existing target content for manual comparison and recovery.

## Git configuration

When an overlay materializes symlinks or checkouts into a target that's
itself inside a git repository, `over apply` keeps that repository's
`.git/info/exclude` in sync so its own `git status` doesn't list
overlay-managed paths as untracked (see [`over apply`](apply.md)). `over
status` reports actual missing protection, not whether a particular managed block
exists. Effective global ignores, `.gitignore` and handwritten exclusions count;
Git's ignore precedence and negations still apply. Absent artifacts need no
exclusion; dangling symlinks do. Tracked paths are never removed from the index
or hidden from `git status`.

Each row begins with its severity (`warning:` or `error:`).

### Files tracked by Git and managed by over

A file that Git tracks and an overlay also manages has two owners. An exclude
entry cannot hide it, so over reports it in its own section, apart from the Git
configuration settings:

```text
⚠ Tracked by Git and managed by over:
  workspaces/oxyde
    ~/Workspaces/oxyde/press
      main
        ⚠ warning: tracked by Git and managed by over: mise.toml
          Git and over both track this file, so an exclude entry cannot hide it. Remove it from the overlay (apply and sync offer to), or untrack it with `git rm --cached mise.toml`.
```

This is a warning. It does not change the exit code of `over status`.
`over apply` and `over sync` ask, once per path and only in an interactive
terminal, whether to remove the file from the overlay. The default answer is no.
Answering yes deletes the file from the overlay's source; the file in the target
repository stays, and Git keeps tracking it. With `--no-prompt`, `--dry-run`,
`--read-only` (`over apply` only) or without a terminal, nothing is asked or deleted. A path whose
overlay file cannot be named with certainty (for example a generated file) is
reported but not offered for removal.

### Missing Git settings

Issues are grouped by owning overlay, shared repository and affected worktree:

```text
Git configuration:
  workspaces/oxyde
    ~/Workspaces/oxyde/press
      main
        ✘ warning: exclude missing: opencode.jsonc
      ✘ warning: config missing: remote.upstream.url
```

Flat worktree layouts group under the shared repository, with exclusions stored
in `press/.git/info/exclude`, not `press/main/.git/info/exclude`. Worktree indexes,
ignore rules and private settings are checked in their own context. Healthy
repositories are omitted even with `--verbose`.

For existing declared repositories (including root declarations), status checks
origin and all declared remote properties, explicit local config and applicable
`config.worktree` settings, and local/worktree `over.overlay` associations.
Matching inherited config does not replace a missing explicitly managed scoped
entry. Extra undeclared remotes/properties are allowed; explicit fetch refspecs
must match their list, while additional push refspecs are allowed. Values and
URLs are omitted because they can contain secrets. Missing deployments are
reported by reconciliation, without fabricated missing-config entries.

Missing/incorrect settings, unprotected artifacts and tracked conflicts are
warnings. Malformed managed markers are errors; use `over doctor --fix` for that
limited repair. Well-formed block drift alone is not unhealthy when Git already
ignores the artifacts. Apply retains its managed-block reconciliation policy.
The overall Git issue count deduplicates shared dependency findings; entry counts
remain per selected overlay. Doctor consumes these same runtime findings in its
concise health summary.
