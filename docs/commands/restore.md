# `over restore`

Discard selected virtual-checkout changes, unstage files, or recover content from
an earlier Git revision. **Restoring overwrites or removes selected content
after confirmation, defaulting to No.** Inspect changes with [`over diff`](diff.md) or
preview the destinations with `--dry-run` first.

Name files to restore those files, or name an overlay alone to restore **every
owned tracked file of that overlay**.

Confirmation requires terminal stdin and stderr; use `--yes` for explicit
approval in scripts. `--dry-run` never asks for this approval. When you name
files, you confirm the operation even if it finds no changes to make. When a
whole overlay has nothing to restore, the command says so and does not ask.
Approval does not bypass ownership or concurrent-change checks.

```text
Usage: over restore [OPTIONS] [PATH]...

Arguments:
  [PATH]...  Select an overlay name or file paths to restore (destructive; an overlay name alone restores all of its files)

Options:
  -H, --home <HOME>        Configuration and overlays root [env: OVER_HOME=]
  -o, --overlay <OVERLAY>  Select an overlay (otherwise infer from paths or choose interactively)
  -d, --debug              Toggle debug traces
  -r, --target <TARGET>    Set the target directory (defaults to ~) [env: OVER_TARGET=]
      --source <REV>       Restore from a Git revision instead of the default source
  -v, --verbose            Toggle verbose output
      --log-file <PATH>    Append operation diagnostics to a private file
      --color              Always use color
      --no-color           Never use color
      --staged             Restore what is staged (default source: the last commit)
      --worktree           Restore materialized working-tree files
  -n, --dry-run            Show destructive effects without applying changes
      --yes                Approve discarding selected changes without prompting
      --sudo               Use sudo to read protected targets, to infer the overlay and for --dry-run
  -h, --help               Print help

Discard selected changes permanently. By default, restore the worktree from the index.
With --staged, unstage the selected files; the default source is then the last commit:
the tip of the tracked branch, or of its host branch while that has commits that are not synced. With --source REV, default to worktree only;
historical recovery remains unstaged unless --staged is requested.
Paths are literal files, including deleted tracked files; directories and globs are not expanded.
Naming only an overlay restores every owned tracked file of that overlay; prefix a path with ./ if it shares an overlay's name.
```

## Sources and destinations

The following source table describes ordinary checkout files. Generated
destinations use the [recorded generated snapshot](#generated-checkout-files).

The index is the [checkout index](add.md#virtual-checkout-staging), shared with
[`over add`](add.md) and [`over commit`](commit.md). Each linked source worktree
has its own. When the overlay tracks the checked-out branch, `--staged` also unstages
the selected paths in the source repository's Git index. The worktree destination is the materialized target, not the
source repository's working-tree files.

| Options | Read from | Restore to |
| --- | --- | --- |
| None, or `--worktree` | Index | Target worktree |
| `--staged` | Last commit | Index |
| `--staged --worktree` | Last commit | Index and target worktree |
| `--source REV` | Revision tree | Target worktree |
| `--source REV --staged` | Revision tree | Index |
| `--source REV --worktree` | Revision tree | Target worktree |
| `--source REV --staged --worktree` | Revision tree | Both |

`REV` accepts Git revision syntax, such as a commit ID, tag, or `HEAD~2`, resolved
against the selected checkout's source repository. Invalid or ambiguous revisions
fail before any changes are applied.

Historical recovery without `--staged` changes only the target file. Its content
remains unstaged: explicitly run `over add` and `over commit` to record it.
Restore never creates a commit, moves a ref, writes source working-tree files, or
advances the checkout's recorded base. Unrelated staged entries and target edits
are preserved. Source working-tree edits do not prevent restore.

For [natively protected paths](../usage/crypt.md), direct restoration into the index accepts
only ciphertext from the current encryption generation. Historical plaintext and
old-generation ciphertext are rejected, even when `REV` is otherwise valid.
Restore historical plaintext into the worktree, then use `over add` to stage it
under the current protection policy. Recovering old-generation ciphertext first
requires that generation's trusted key; the current key alone cannot decrypt it.

## Generated checkout files

For a generated destination, plain `over restore PATH` or explicit `--worktree`
accepts the **recorded generated desired snapshot**. This is the checkout's
recorded generated base, not the source index or a fresh render of the current
template. Use the deployed destination path, relative to the current directory
or absolute, including its stripped extension if configured.

Restore writes the snapshot bytes, or removes the destination if it is absent
from that snapshot, and clears that path's generated conflict bookkeeping.
`--dry-run` validates the request without writing. `--staged` and every
`--source REV` combination are rejected for generated destinations; edit the
source template to change generated source content. Interrupted sync or reverse
commit publication must finish before generated restore can proceed.

Ordinary siblings in the same checkout retain the index/revision semantics
above. Generated restore writes using recorded permissions, or private defaults
with recorded executability. Existing single-link files retain their inode,
ownership, ACLs, and xattrs through in-place writes on all platforms; requested
mode changes still apply. These writes are not atomic, and an I/O failure after
writing starts can leave partial content. On Linux, shared hard links are detached
through a metadata-preserving replacement. Generated restore refuses shared-file
updates on other platforms. Metadata that cannot be preserved causes refusal.

The default source of `--staged` is the [last commit](branch.md#the-last-commit) of the overlay.

## Select files and an overlay

Supply one or more literal file paths, relative to the current directory or
absolute, or an overlay name alone. Missing paths can select deleted tracked files. Directories and globs
are not expanded; quote names containing shell metacharacters.

An operand that names an overlay directory selects that overlay, even when a file
has the same name. Prefix the file with `./` to restore only that file. With
`--overlay NAME` and no paths, every owned tracked file of `NAME` is restored.

Without `--target`, the command uses the target root the checkout was applied
with, and names it in the confirmation.

`--overlay NAME` takes priority, followed by [contextual inference](../usage/selection.md)
from all selected paths, including mapped destinations outside the base target.
Missing context or equally strong overlay candidates can offer an interactive
chooser when stdin and stderr are terminals; otherwise supply `--overlay NAME`.
`host_overlay` is not a fallback. Conflicting operand ownership and ambiguous
mappings within one overlay remain errors. Choosing an overlay does not approve
discarding changes: the separate confirmation above still applies (`--yes`
approves the operation, not overlay selection). `--target` sets
the destination meaning of `~`; it does not change how relative file arguments
are resolved.

Only the selected overlay's own virtual-checkout files are eligible. Ignored and
control files, other materializations, nested declared repositories, and paths
outside the managed scope are rejected. Symlinks, gitlinks, directories, special
files, and conflicted index entries are not supported restore targets. Resolve
selected conflicts or intent-to-add entries before restoring them.

Restoring a file to the worktree also settles a file that
[`over sync --merge`](sync.md#resolving-conflicts) left unresolved: the restored
content is the version you chose, so `over status` stops listing it as a conflict.

## Deletions and untracked files

Restore recreates deleted tracked files when the chosen source contains them.
When a tracked path is absent from a selected revision, it is removed only from
the requested destinations. For example, unstaging a newly added file removes
its index entry but leaves its target content; adding `--worktree` removes both.

Default index-source restore requires a path still present in the index. After a
staged deletion, use `--staged --worktree` to recover the file from the last commit.

Untracked files are not clean targets. Restore rejects untracked selections and
refuses historical recovery over an unrelated untracked replacement. All paths
are validated before writing. A changed index or target during preparation causes
failure rather than silently discarding another writer's changes. Index
publication is atomic per repository; operations spanning multiple source
repositories are not a single crash-atomic transaction.

## Examples

From inside a virtual checkout:

```sh
# Discard unstaged edits, restoring from the index
over restore file.txt

# Unstage the file, preserving target edits
over restore --staged file.txt

# Recover historical content as an unstaged change
over restore --source abc123 file.txt

# Discard staged and unstaged changes, restoring from the last commit
over restore --staged --worktree file.txt

# Restore historical content into both destinations
over restore --source abc123 --staged --worktree file.txt other.txt

# Preview an explicit mapped selection
over restore --overlay workspace/client --dry-run /etc/client/config.toml
```

## Current limitations

Restore operates on whole files. Interactive `-p`/`--patch` restoration is deferred
to a follow-up sharing the existing partial-staging engine.

Ordinary worktree writes use stored blob content; restore does not introduce Git
checkout smudge-filter or line-ending conversion. Over's native encryption is an
exception: protected blobs undergo its materialization transform, producing
decrypted worktree content with the matching local repository key.

Existing ordinary files retain private access permissions and native metadata.
For ordinary restore on Linux, shared hard links are detached using a
metadata-preserving replacement. On macOS,
shared hard links require filesystem support for native cloning (for example,
APFS); the replacement retains extended attributes, resource forks, and the exact
ACL, and unexpected ownership/mode changes are rejected. A cloning or metadata failure leaves
the live file and its other links unchanged. Other platforms without native
metadata cloning refuse shared-file updates. Existing single-link files use
in-place writes on non-Linux platforms, preserving their native metadata.
