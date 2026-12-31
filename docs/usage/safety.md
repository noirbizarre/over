# Destructive operations and recovery

Over checks ownership before changing deployed content. Use `apply --dry-run`,
`unapply --dry-run`, and `sync --dry-run` to inspect affected paths. A preview
never asks for conflict, disposal, or commit confirmation, executes hooks,
updates checkpoints, or writes Git objects, indexes, or refs. Read-only commands
and dry runs inspect targets as the invoking account and report failures for
inaccessible paths. The explicit `over status --sudo` option permits read-only
elevated inspection of sudo-managed targets, as does `--sudo` on `diff` and on
commands with `--dry-run` (`over new` has no `--sudo`).
A preview is a snapshot, not a reservation of those paths.

## Authorization contract

- **Removal and discard commands** (`user revoke`, `user delete`, `user key
  revoke`, `user key detach`, `secret remove`, `crypt remove`, `restore`, and
  `unapply`) require confirmation defaulting to No. Terminal stdin and stderr
  are required unless the command's `--yes` flag explicitly grants approval.
  Restore/unapply previews need no approval. Restoring named files asks even when
  no changes result; restoring a whole overlay with no changes, and unapplying an
  overlay that is already unapplied, do not ask. `unapply --no-prompt` requires `--yes`.
  Approval never bypasses domain safeguards or separate checkout-disposal consent.
- **Ordinary apply conflicts**, including `.link.*` sidecars, require a choice:
  skip, overwrite, absorb, or inspect a diff where applicable. Scaffold
  replacement uses a yes/no confirmation. Declining a scaffold replacement
  stops apply before children can traverse it.
- **`--no-prompt` alone fails on unresolved apply conflicts.** It never means
  overwrite. **`--force` explicitly authorizes ordinary conflict replacement**,
  including recursive removal of conflicting directories. Force takes precedence
  when combined with no-prompt.
- **Real checkout disposal has separate authorization.** Interactive apply
  migrations and unapply disclose the path and local-data/history risks, with
  confirmation defaulting to No. `--discard-checkout` explicitly authorizes
  that loss without a prompt, including with `--no-prompt`. `--force` alone
  cannot authorize checkout disposal.
- **Generated symlink-mode files** have no interactive conflict menu or Absorb.
  Unmanaged destinations require explicit `--force` for non-directory replacement;
  directory obstructions must be moved aside manually, even with force.
- **Repository crypt protection** uses required local Git filters and one
  persistent local key. `over lock` refuses unsafe edits before restoring clean
  protected Git-worktree files to ciphertext and removing the key. Policy removal
  requires confirmation because it stages plaintext. Revocation rotates current
  state, never erases old history or copied data. Recovery journals are encrypted
  and refuse intervening edits. See [repository encryption](crypt.md).
- A clean Git working tree does **not** prove a repository is backed up.
  Ignored files, other branches, tags, stashes, reflogs, hooks and local
  configuration may be its only copy. Consequently, real checkout disposal
  currently always requires confirmation or `--discard-checkout`, even when
  status says applied. Over does not contact remotes to prove recovery.
- Ownership mismatches, independent mapped/checkout units, source overlap, and
  shared/external Git layouts cannot be overridden. Ambiguous legacy layouts
  require restoring their old configuration or moving them aside manually.
  The discard flag does not apply to dirty virtual checkouts.

Changing a mode authorizes automatic replacement only for reconstructible owned
state: matching source links, exact source-link mirrors, or clean virtual
checkouts without independent destinations. When a projected checkout would
install an owned committed file over a destination symlink, Over asks how to
resolve each conflict. Overwrite replaces the link without modifying its referent;
Diff and Absorb read the referent. `--force` authorizes overwriting without a prompt.
Genuine source overlap,
symlink ancestors within the checkout, and independent ownership claims still
refuse replacement. Preview with `--dry-run` before applying changes.
To remove the old deployment, run `unapply` with the old configuration at its
original source path before swapping repositories or changing the layout.
To change a checkout to recursive per-file links, unapply its old layout first.
Blocked migrations fail apply and suppress overlay install, post-apply, and root
post-install hooks. Opted-in root install hooks have already run before deployment.

## Operation inventory

| Operation | Affected data and authorization | Safeguards and preview |
| --- | --- | --- |
| Apply ordinary/sidecar links | Conflicting target file, link, or whole directory; interactive overwrite/absorb or `--force` | No-prompt refuses; checkout-specific checks precede generic recursive replacement; preview names target and replacement policy. |
| Apply generated artifact links | Existing unmanaged non-directory target; explicit `--force` | No interactive menu or Absorb; directories refuse even with force. |
| Apply scaffold replacement | Conflicting node at a required directory; confirmation or `--force` | Unlinks a conflicting directory link rather than changing its referent; refusal stops descendants. |
| Absorb | Copies target content over overlay/sidecar source, then replaces target with a link; explicit Absorb choice | Rejects overlapping trees, prepares copies before replacing the source, and copies links without traversing their referents. Diff/Skip do not modify either input. |
| Managed partial files/permissions | Managed block or declared mode; applying the configured block/mode is opt-in; structural/block conflicts follow their conflict policy | Unapply removes only an unchanged block, preserving surrounding bytes; changed types are rejected. Preview names the physical file and marker or mode. |
| Link/layout migration | Old target node/tree, replaced with the configured mode | Validates source-link ownership and rechecks transition predicates before removal. Unknown links/content are preserved. Replacing a checkout directory with a directory link also refuses when it holds any file the checkout does not track: move the file aside or `over add` it first. Preview identifies old/new shapes and target removal. |
| Real checkout migration/unapply | Entire repository directory, including ignored files and Git metadata/history | Separate consent/discard flag; exact repository and ownership checks; nested independent units and shared/external Git layouts refuse. |
| Virtual checkout initialization/refresh | Owned projected files and executable bits; explicit mode configuration or sync | Checks association/scope, selected paths and source/index/target compatibility; preserves unrelated mapped files, staging and existing private access permissions. Sync preview lists changed physical paths. |
| Virtual checkout unapply | Only unchanged owned files and empty directories | Dirty content/executable-mode edits are retained; independent mappings and ignored files survive; association removed after successful teardown. |
| Ordinary unapply | Matching links (including verified hard links), unchanged blocks, empty scaffolds; confirmation or `--yes` | Rechecks before removal, never recursively clears ordinary directories; reports retained directories and changed entries. No dependency recursion. |
| Restore | Selected index/worktree changes, including file deletions; confirmation or `--yes` | Explicit literal paths, or every owned file when only an overlay is named; ownership and concurrent-change checks; `--dry-run` previews without approval. |
| Access/secret removal | User records, access envelopes, or encrypted secret entries; confirmation or `--yes` | Unlock and last-recovery-key safeguards remain; revocation rotates current state, while historical access/data remain. |
| Declared Git provisioning | Clone destination, configured revisions, remotes, worktrees and repository config; explicit apply/configuration | Legacy deletion requires expected source-link ownership; existing revisions use safe Git checkout. Preview identifies the destination. Git configuration is not an index reset. A remote URL that differs from the declaration is replaced only when you accept it or pass `--force`. An existing repository whose layout differs from the declaration (for example a regular clone where `worktree` is declared) is never changed silently: in a terminal you choose to reorganize it (keeping untracked, ignored and staged files), skip it (a warning) or replace it (after a confirmation); without a terminal the apply fails, and `--force` only reorganizes when that is safe. |
| Source sync pull/rebase | Source worktree/index and current branch; root `sync.pull` or `--pull` | Dirty source refuses before fetch; no auto-stash. Conflicts retain native rebase state and block target reconciliation. Resolve with Git, then rerun. Dry-run performs no network or Git writes. |
| Checkout merge (`sync --merge`, `--mergetool`) | Files edited in the target and in the source since the last sync; explicit flag | Only conflicting text files change, and only after every other refresh succeeded. Files that cannot merge, and files still holding overlapping edits, are recorded as unresolved: `status` and `sync` report them and `commit` refuses them until `add` or `restore`. The source repository is never written. Dry-run reports how many files it would merge and changes nothing. |
| Host branch integration (`over sync`) | The host branch, the tracked branch and, when a worktree has it checked out, the source files; every `over sync` (`--pull-only` skips the fast-forward, `--push-only` the rebase) | Rebases the host branch onto the tracked branch and fast-forwards the tracked branch. A conflict leaves both branches unchanged. |
| Source sync push | Configured source upstream branch; root `sync.push` or `--push` | Non-force push only after successful local reconciliation; never stages or commits. Failure does not roll back completed local work. Dry-run performs no network I/O. |
| Virtual checkout commit | The `host/<hostname>` branch, checkout records and staged snapshots; explicit commit, or confirmed sync commit | The tracked branch and source files do not change, and target edits survive. Inspect current contents with `diff`, or staged snapshots with `diff --staged`; commit has no dry-run flag. |
| Reverse add/staging | Selected deployment/source paths or selected checkout-index entries (source-index entries with `--crypt`); explicit `add`/`git add` | Source selection, checkout association and mapping checks apply. Virtual staging preserves source working files and unrelated staging. Ordinary reverse-add moves content into the source: inspect paths before running. |
| Host Git excludes | Only the overlay's marker block in `.git/info/exclude` | Does not alter the host index or tracked files; malformed blocks remain intact. Unapply retains its block when unverifiable generated links remain. Dry-run leaves excludes untouched. |
| Lifecycle hooks/external diff tools | Arbitrary effects of trusted repository commands | Lifecycle hooks run only at their documented events, stop on failure and are suppressed under dry-run; their effects are outside Over's filesystem ownership model. External inspection tools can have their own side effects. |
| Install hooks | Arbitrary repository-provided commands, including package-manager/system changes; explicit `apply --install` or `sync --install` | Root install runs before deployment; overlay install after successful reconciliation, before post-apply; root post-install last. Dry-run skips execution. Child commands have their own prompt/privilege policies and must be safe to repeat. |

## Recovery limitations

There is **no general backup, whole-command rollback, or whole-command
crash-recovery journal**. Encryption operations and generated-checkpoint
publication use narrowly scoped journals; see [repository encryption](crypt.md)
and [rendered-file commit recovery](../commands/commit.md#rendered-file-edits).
Keep your own backups and commit/push important content before destructive
choices. Overwrite and absorb do not preserve a permanent previous version.
If creating a link fails after removing its target, that removal is not undone.
Completed earlier overlay steps remain when a later step fails.

Unapply does not restore content previously overwritten/absorbed by apply, original
metadata, repository-local history/configuration, packages, or hook effects.
Reapply reconstructs the current configured projection, not historical user data.

A commit is recorded on the `host/<hostname>` branch and does not write the source
files. After a commit succeeds, saving the checkout record can still fail: the
error identifies the commit and the affected checkpoint. Inspect the host branch
(`git log host/<hostname>`) and the checkout status before retrying; an error does
not imply the commit was undone.

Plans recheck ownership/transition conditions and detect changed physical parents.
Established ancestor aliases are supported. These checks do not make concurrent
filesystem edits atomic; avoid changing deployment paths while a command runs.
Managed-block writes and virtual refreshes on existing single-link files retain their inode, preserving current
ownership, ACLs, extended attributes and native metadata. These writes are
in-place: I/O failure after writing begins may leave partial content.
On Linux, shared files are detached through a prepared replacement that preserves
owner/group, mode, ACLs and extended attributes visible to the process; failed
metadata copying or verification refuses replacement. Invisible privileged
attributes are outside that supported metadata scope. Platforms without supported
metadata cloning refuse shared-file updates rather than changing unrelated hard
links or silently losing metadata. This is per-file handling, not multi-file
rollback.

Virtual-checkout commit and ordinary-file restore transactions also detach shared files on macOS
when native filesystem cloning is supported (for example, APFS). They retain
xattrs/resource forks and install the exact original ACL rather than merging
inherited access; unexpected ownership or mode changes and cloning failures refuse the
replacement. Existing single-link files retain the in-place behavior.
Generated-file restore supports shared-file detachment only on Linux; see
[generated checkout restore](../commands/restore.md#generated-checkout-files).

## Regression coverage

`tests/safeguards.rs` exercises actual CLI flag combinations, sidecar/scaffold
conflicts, ignored/staged/detached/branch/stash disposal, identity refusal,
checkout mode changes, private permissions, object/index/state-preserving sync
previews, and merge-abort boundaries. Unit tests beside actions/materializers,
plan, unapply, sync and commit cover interactive decisions and stale execution.
`tests/mappings.rs`, `tests/ignore.rs`, `tests/mapping_validation.rs`,
`tests/checkout_commit.rs` and `tests/hooks.rs` cover independent ownership,
staging, failure preservation and external-command lifecycle behavior.
