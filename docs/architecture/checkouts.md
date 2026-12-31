# Editable checkouts

With the `checkout` mode, you edit ordinary files at the target and then record
the changes you choose in your source repository. The target has no `.git`
directory
([ADR-022](../adr/022-virtual-checkout-materialization.md)).

## Where your change is at each step

```mermaid
stateDiagram-v2
    state "Matches the source" as clean
    state "Edited at the target" as edited
    state "Staged by over" as staged
    state "Committed on the host branch" as committed
    state "Present in your source branch" as synced

    [*] --> clean: over apply
    clean --> edited: you edit the file
    edited --> staged: over add
    staged --> committed: over commit
    edited --> committed: over commit PATH
    edited --> clean: over restore
    staged --> edited: over restore --staged
    committed --> synced: over sync
    synced --> [*]
```

| Step | Where the content is stored | Source |
| --- | --- | --- |
| `over add` | `refs/worktree/over/staged` (`staged-on/<branch>` for other tracked branches), so `git status` in the source repository stays clean | [ADR-040](../adr/040-virtual-checkout-staging-stays-out-of-the-source-index.md) |
| `over commit` | The local branch `host/<hostname>`, which is not checked out | [ADR-041](../adr/041-over-commit-records-on-a-host-branch.md) |
| `over sync` | The branch the overlay [tracks](../commands/branch.md#the-branch-an-overlay-tracks) | [`over sync`](../commands/sync.md#the-host-branch) |

`over add --crypt` is an exception: it stages in the Git index of the source
repository.

## What `over sync` does

```mermaid
sequenceDiagram
    actor You
    participant CLI as over sync
    participant Target
    participant Host as host/hostname
    participant Branch as Tracked branch
    participant Remote

    You->>CLI: over sync --pull --push
    CLI->>CLI: select overlays and run pre-sync hooks
    CLI->>Remote: fetch
    CLI->>Branch: rebase local commits on the fetched commits
    CLI->>Host: rebase on the tracked branch
    CLI->>Target: add what is missing (links, files, repositories)
    CLI->>Target: refresh files that changed only in the source
    opt you staged edits and accept to commit them
        Target->>Host: commit the edits
    end
    CLI->>Branch: fast-forward to the host branch
    CLI->>CLI: run post-sync hooks
    CLI->>Remote: push the checked-out branch
```

- Without `--pull` and `--push`, or the matching `sync` settings, `over sync`
  does not contact the source repository's remote. It still clones declared
  repositories that are missing.
- With `--install`, root install hooks run before files are added, and overlay install
  hooks after the checkouts are refreshed.
- `--pull-only` and `--push-only` limit the direction of the local step.
- Over never pushes the host branch.
- An overlay can [track another branch](../commands/switch.md), which has its own
  host branch and staging ([ADR-042](../adr/042-each-virtual-checkout-tracks-its-own-source-branch.md)).

See [`over sync`](../commands/sync.md) for every option.

## When a file changed on both sides

| Situation | What `over sync` does |
| --- | --- |
| Changed only in the source | Updates the target file |
| Staged at the target, no unstaged edits | Asks whether to commit them; with `--no-prompt`, reports the overlay as blocked |
| Unstaged edits at the target | Reports the overlay as blocked until you `over add` and `over commit` them |
| Changed on both sides, incompatibly | Reports a conflict and keeps your file |
| Same, with `--merge` or `--mergetool` | Merges the file, and records the files you still have to settle ([ADR-037](../adr/037-a-merge-records-the-files-the-user-still-has-to-settle.md)) |

If a file is blocked or in conflict, the commits already recorded are still
brought into the tracked branch, but post-sync hooks and the push do not
run.

## Related behavior

- [`over restore`](../commands/restore.md) discards selected changes or recovers
  content from an earlier revision, after you confirm.
- [`over mv`](../commands/mv.md) moves checkout files and stages the rename.
- When an overlay is renamed in the source repository, its checkouts follow the
  new name
  ([ADR-036](../adr/036-a-checkout-follows-an-overlay-renamed-in-its-source-repository.md)).
