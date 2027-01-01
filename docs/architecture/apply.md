# Applying an overlay

You preview a deployment, apply it, check its state and, when you no longer need
it, remove it. All these commands start from the same description of the files
you asked for.

## From descriptors to target files

```mermaid
flowchart TD
    descriptors["Root and overlay descriptors"] --> desired
    sources["Source files and templates"] --> desired
    desired["DesiredTree<br/>what the target should contain"] --> plan
    actual["Current target files"] --> plan
    plan["Plan<br/>one operation per entry"]
    plan -->|"over apply"| materializer["Materializer"]
    materializer --> result["Updated target"]
    plan -->|"over apply --dry-run"| preview["Printed preview"]
```

1. Over reads your descriptors and source files into a
   [`DesiredTree`](https://github.com/noirbizarre/over/blob/main/src/desired/mod.rs).
2. Over compares each entry with the target and builds a
   [`Plan`](https://github.com/noirbizarre/over/blob/main/src/plan/mod.rs).
   Building the plan changes nothing on disk
   ([ADR-011](../adr/011-plan-then-execute-reconciliation.md)).
3. A [materializer](https://github.com/noirbizarre/over/blob/main/src/materialize/mod.rs)
   carries out each operation that requires a change
   ([ADR-012](../adr/012-materializer-backend-registry.md)).

## What you read in a plan

| Operation | What it means for your target |
| --- | --- |
| Create | The entry is missing and will be created |
| No-op | The entry already matches |
| Conflict | Something else is at the destination |
| Migrate | Your rules changed how the entry is materialized, for example from link to checkout |
| Repair | The content matches but the permissions or metadata differ |
| Needs unlock | The content cannot be compared until you run `over unlock` |
| Deferred | The entry is examined again after a parent directory has been replaced |

For a conflict on an ordinary link, you choose between skip, overwrite, absorb
and diff. See [`over apply`](../commands/apply.md) for the conflict rules.

## How each file appears at the target

You choose with `mode` and `rules` in your descriptors. See
[materialization](../configuration/materialization.md).

```mermaid
flowchart LR
    entry["Desired entry"]
    entry -->|"symlink, symlink-directory"| link["SymlinkMaterializer<br/>file or directory link"]
    entry -->|"checkout"| vc["VirtualCheckoutMaterializer<br/>ordinary editable files"]
    entry -->|"partial file"| partial["PartialFileMaterializer<br/>block inside an existing file"]
    entry -->|"file template"| rendered["RenderedMaterializer<br/>generated file"]
    entry -->|"encrypted file"| encrypted["EncryptedFileMaterializer<br/>decrypted file"]
    entry -->|"git declaration"| checkout["CheckoutMaterializer<br/>cloned repository"]
```

With `over apply --read-only`, templates are written as direct files by an
additional `EphemeralMaterializer`, so that the source repository and the Over
state are not written
([`over apply`](../commands/apply.md#consume-a-read-only-source)).

## Order of operations during `over apply`

```mermaid
sequenceDiagram
    actor You
    participant CLI as over apply
    participant Source as Source repository
    participant Target

    You->>CLI: over apply hosts/laptop
    CLI->>Source: read descriptors, resolve dependencies listed in uses
    opt with --install
        CLI->>Target: run root install hooks
    end
    CLI->>CLI: build the DesiredTree and reject two claims on one destination
    loop each overlay, dependencies first
        CLI->>Target: compare and build the Plan
        CLI->>Target: clone declared Git repositories
        CLI->>Target: materialize the entries
        CLI->>Target: update .git/info/exclude
    end
    CLI->>Target: write shared partial files and directory metadata
    CLI-->>You: report each applied overlay
    CLI->>Target: run overlay install hooks (with --install) and post-apply hooks
    opt with --install
        CLI->>Target: run root post-install hooks
    end
```

There is no rollback: if a step fails, the files already written stay in place
([`over apply`](../commands/apply.md#lifecycle-hooks)).

## The same engine in `over sync`

On an overlay you already applied, [`over sync`](checkouts.md#what-over-sync-does) uses
the same plan and materializers to add what is missing. `over apply` stops at the first
obstacle. `over sync` reports the obstacle as blocked and continues with the other entries
([ADR-044](../adr/044-sync-completes-an-applied-overlay.md)).

## Inspecting and removing a deployment

- [`over status`](../commands/status.md) reports the state of each entry without
  changing the target or any Git repository.
- [`over diff`](../commands/diff.md) shows the content differences through Git
  ([ADR-026](../adr/026-git-aware-diff-delegates-presentation-to-git.md)).
- [`over unapply`](../commands/unapply.md) removes only the entries that still
  match what the overlay would create. It keeps your local changes and the
  overlays listed in `uses`
  ([ADR-015](../adr/015-unapply-reuses-plan-classification-and-only-removes-safely-reversible-state.md)).

`over apply` keeps a list of the overlays you applied, so that `over status` and
`over doctor` can skip the others
([ADR-034](../adr/034-a-cached-list-of-applied-overlays-limits-what-doctor-and-status-inspect.md)).
