# Architecture Decisions

Records of the decisions that shape this project, and — more usefully — the
reasons behind them. An ADR is written when a choice is hard to reverse or
likely to be re-proposed.

The point is not the decision; it is the alternatives that were rejected and
why. A record that only states the outcome saves nobody the argument.

A decision is changed by writing a new ADR that supersedes the old one, never
by editing the old one. The history is the value.

These records include historical and superseded behavior. For current user-facing
semantics, use the [configuration reference](../configuration.md) and
[command reference](../commands/index.md).

## Format

`NNN-kebab-case-title.md`, numbered in the order written, with the sections:

- **Status** — Proposed, Accepted, or Superseded by ADR-NNN. When only part of
  a decision is replaced, name the replaced part and link the ADR that replaces
  it, for example "naming superseded by ADR-NNN". Write it either as a
  `**Status:**` line or under a `## Status` heading
- **Context** — the forces in play, before any decision
- **Decision** — what was decided
- **Consequences** — what this costs, including what it makes harder

## Index

| # | Decision |
|---|---|
| [001](001-two-binaries-one-crate.md) | Original binary layout (two binaries, one crate); superseded by ADR-023 |
| [002](002-overlay-is-a-directory-not-a-repository.md) | An overlay is a directory and a cascading descriptor chain, not a git repository |
| [003](003-overlay-descriptors-tolerate-any-format-on-read.md) | Overlay descriptors tolerate any format on read; `format` only governs what `over new` writes |
| [004](004-install-config-is-declarative-with-a-shell-escape-hatch.md) | Declarative install configuration; superseded by ADR-027 |
| [005](005-async-is-scoped-to-io-concurrency.md) | Async is scoped to I/O concurrency, not a scheduled execution plan |
| [006](006-symlink-first-apply-with-escape-hatches.md) | Symlink-first apply, with two explicit widening escape hatches |
| [007](007-git2-is-not-confined-to-actions-git.md) | `git2` is a direct dependency of the CLI layer, not confined to `actions::git` |
| [008](008-uses-composition-is-a-flat-union.md) | `uses` composition is a flat union of independent trees, not a layered override (package union superseded by ADR-027; duplicate files rejected, see ADR-029) |
| [009](009-lint-is-a-separate-tolerant-pass.md) | `over lint` is a separate, tolerant, pre-deserialization static-analysis pass |
| [010](010-templating-is-scoped-to-path-strings.md) | Historical path-only templating scope; superseded by ADR-030 |
| [011](011-plan-then-execute-reconciliation.md) | Plan-then-execute reconciliation, amending ADR-005 and ADR-006 |
| [012](012-materializer-backend-registry.md) | Materializer backend registry, amending ADR-011 (registry replaced by an exhaustive match) |
| [013](013-diff-has-its-own-taxonomy-and-uses-similar-for-content-diffs.md) | Diff taxonomy and `similar` rendering; command presentation superseded by ADR-026 |
| [014](014-bidirectional-checkout-synchronization.md) | Bidirectional checkout synchronization is `over sync`, scoped to an overlay's root git entry (synchronization scope superseded by #231, see ADR-022) |
| [015](015-unapply-reuses-plan-classification-and-only-removes-safely-reversible-state.md) | `unapply` reuses `Plan`'s classification and only ever removes safely reversible state |
| [016](016-partial-file-managed-blocks.md) | Partial files are managed blocks injected via a sidecar, not a stem-plus-sidecar pair |
| [017](017-materialization-rules-generalize-link-dirs.md) | Materialization rules generalize `link_dirs` into path/subtree overrides, amending ADR-006 |
| [018](018-root-declared-overlays-extend-descriptor-discovery.md) | Root-declared `overlays:` paths extend descriptor-glob discovery, amending ADR-002 |
| [019](019-default-overlay-selection-extends-templating-to-overlay-choice.md) | Historical default selection; naming and command policy superseded by ADR-032 |
| [020](020-file-permissions-are-hierarchical-rules-scoped-to-partial-files.md) | File permissions are hierarchical rules scoped to `PartialFile` entries (extended to decrypted files, and to owner and group by ADR-033) |
| [021](021-declared-git-repositories-report-provisioning-not-content-status.md) | Declared (non-root) `git` repositories report provisioning status, not content status, amending ADR-014 (extended to root entries in `over status`) |
| [022](022-virtual-checkout-materialization.md) | Virtual checkout materialization, distinct from `overlay.git`'s `Checkout`, amending ADR-017 |
| [023](023-merge-git-over-into-over.md) | Merge `git-over` into `over` as a nested `git` subcommand, superseding ADR-001 |
| [024](024-doctor-aggregates-diagnostics-and-repairs-only-its-own-corruption.md) | `over doctor` aggregates existing diagnostics and repairs only its own corruption |
| [025](025-directory-mappings-and-checkout-staging.md) | Directory mappings partition ownership; virtual-checkout adds stage snapshots |
| [026](026-git-aware-diff-delegates-presentation-to-git.md) | Git-aware diff delegates presentation to Git |
| [027](027-installation-is-an-opt-in-hook-event.md) | Installation is an opt-in lifecycle hook event, superseding ADR-004 |
| [028](028-repository-encryption.md) | Deterministic authenticated repository encryption and persistent local unlock state (native-entry format amended by ADR-031) |
| [029](029-virtual-checkouts-project-file-ownership.md) | Fresh virtual checkouts project individual files into shared destination directories |
| [030](030-file-templates-produce-desired-content.md) | File templates produce desired content and generated Git snapshots, superseding ADR-010's path-only scope |
| [031](031-encrypted-git-diffs-use-textconv.md) | Authenticated encrypted Git diffs use textconv without persistent plaintext caching |
| [032](032-host-context-is-distinct-from-deployment-selection.md) | Host context is distinct from deployment selection, superseding ADR-019 (status scope amended by ADR-034) |
| [033](033-share-invocation-scoped-sudo-between-target-effects-and-explicit-hooks.md) | Invocation-scoped sudo for target effects and explicitly elevated command hooks |
| [034](034-a-cached-list-of-applied-overlays-limits-what-doctor-and-status-inspect.md) | A cached list of applied overlays limits what doctor and status inspect, with a probe for everything else |
| [035](035-checkout-commands-read-tracked-paths-and-only-add-lists-new-files.md) | Checkout commands read tracked paths, and only `over add` lists new files |
| [036](036-a-checkout-follows-an-overlay-renamed-in-its-source-repository.md) | A checkout follows an overlay renamed in its source repository |
| [037](037-a-merge-records-the-files-the-user-still-has-to-settle.md) | A merge records the files the user still has to settle |
| [038](038-sync-runs-pre-sync-and-post-sync-hooks-around-the-source-remote-steps.md) | Sync runs pre-sync and post-sync hooks around the source remote steps |
| [039](039-one-overlay-inference-and-a-named-file-can-be-acquired.md) | One overlay inference for every command, and a named file can be acquired |
| [040](040-virtual-checkout-staging-stays-out-of-the-source-index.md) | Virtual checkout staging stays out of the source index |
| [041](041-over-commit-records-on-a-host-branch.md) | `over commit` records on a host branch |
| [042](042-each-virtual-checkout-tracks-its-own-source-branch.md) | Each virtual checkout tracks its own source branch |
| [043](043-the-default-source-branch-is-configurable.md) | The default source branch is configurable |
| [044](044-sync-completes-an-applied-overlay.md) | `over sync` completes an applied overlay |
