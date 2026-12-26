# ADR-024: `over doctor` aggregates existing diagnostics and repairs only its own corruption

**Status:** accepted

## Amendment: remove obsolete sync history inspection

Declared-checkout synchronization and its informational `sync.toml` history
support have been removed. Doctor ignores existing history files without
migrating or deleting them, even when malformed or stale. The history checks
described below are historical. Current XDG diagnostics inspect
`virtual_checkout.toml`: stale associations remain warnings, and malformed or
unsupported state remains an error. These associations preserve the recorded base
and ownership scope; losing them is not equivalent to losing informational sync
history. Doctor does not prune or repair them.

## Context

\#142's own "Status and diagnostics" section floats an `over doctor` as a
possible follow-up, with one explicit constraint: "it must not silently
rewrite user-owned Git configuration". #149 narrows that into a concrete,
backlog-scoped ask: a `doctor`/repair command specifically for malformed
`.git/info/exclude` blocks — `over status` (#148) already detects and
reports a malformed block (a stray, unmatched begin/end marker line for
`over`'s own `exclude:<overlay>` marker), but never touches it; every write
path (`reconcile`/`unreconcile`, #146/#147) also leaves it strictly alone,
by design (see those issues' own acceptance criteria).

Two designs were on the table:

1. **Minimal**: `doctor` does nothing but repair malformed exclude blocks —
   the literal #149 ask, no environment or config checks.
2. **Aggregator**: `doctor` also surfaces overlay configuration issues
   (`over lint`'s domain) and environment/plumbing sanity (git on `PATH`,
   XDG state directory writable) alongside the exclude repair, in one
   report — closer to chezmoi's `doctor`, which is explicitly the shape a
   prior internal comparison against chezmoi/stow flagged as missing.

The minimal design is easy to reason about but produces a command whose
only job most users will never need (malformed blocks are rare — they
require external interference with `.git/info/exclude`, not normal `over`
usage). The aggregator design risks scope creep: reinventing diagnostic
taxonomies `lint`/`status` already own well.

## Decision

`over doctor` aggregates rather than reinvents. Each source keeps owning
its own diagnostic shape and severity:

- **Overlay configuration** — delegates entirely to
  `lint::lint_repository`; doctor never re-derives overlay validation.
- **Git-exclude drift** — delegates to `over status`, which calls
  `git_exclude::diagnose_protection` per overlay.
- **Environment** and **XDG state** are the two checks doctor actually
  owns: `git` on `PATH` and the XDG state directory's writability (nothing
  else currently checked this), and stale `sync.toml`/`virtual_checkout.toml`
  records (a target that no longer exists, or an overlay that no longer
  resolves) — both non-authoritative bookkeeping per their own module docs,
  so a stale record is only ever a `Warning`.

`doctor::Finding` stores each source's *already rendered* display line
rather than a new structured format — each source already has an
established, tested human-facing shape; doctor's job is aggregation, severity-based exit-code counting, and
`--verbose` gating, not reformatting.

Repair stays exactly as narrow as #149 asked: `--fix` calls
`git_exclude::repair_existing_batch`, which touches a (repository, overlay) group's
`.git/info/exclude` block **only** when it is currently
`BlockState::Malformed` for that overlay's own marker. Every other status
(up to date, missing, edited or no longer needed) is left completely untouched — repair
fixes corruption of `over`'s own marker lines, it never reconciles drift or
fills in a missing block (that stays `reconcile_desired`'s job, run by `over
apply`). This is how #142's "must not silently rewrite user-owned Git
configuration" constraint is honored: the only bytes `--fix` ever writes
are `over`'s own stray marker lines and a freshly generated block using the
same `compute_expectation` the write path already uses — never a
user-authored line, and only on explicit `--fix`, never by default.

A malformed exclude block is promoted to `Error` severity (every other
exclude finding is a `Warning`): `Missing`/`Modified`/`Orphaned` all
self-heal on the very next `over apply` (`reconcile_desired` recomputes the block
from scratch every run), but `Malformed` never does — it stays stuck until
someone runs `over doctor --fix`. That asymmetry is why plain `over doctor`
(no `--fix`) is the one case where exclude drift alone can fail the
process, matching `over lint`'s existing "errors fail, warnings don't"
exit-code contract.

## Consequences

`doctor` adds no new diagnostic vocabulary to learn — every finding traces
back to `over lint` or `over status`'s own already-documented output,
except the two checks doctor owns outright (environment, XDG state), which
follow the same `Ok`/`Warning`/`Error` shape.

The XDG-state check is detection-only in this first version: no `--fix`
support for pruning a stale record. That's an intentional, low-risk
omission (these records are explicitly non-authoritative — losing one only
loses "last synced N days ago"-style bookkeeping) rather than a limitation
that blocks anything; it can be added later without revisiting this
decision.

Because `doctor` calls into `lint`/`git_exclude` rather than owning their
logic, any future change to either module's diagnostics automatically
flows into `doctor`'s report — but it also means `doctor` inherits their
scope limits. It cannot detect anything `lint`/`status` themselves can't
(e.g. it does not walk `Plan`/`DesiredTree` reconciliation status the way
`over status`'s own entries do — only the git-exclude drift layered on top
of that).

## Amendment: grouped configuration and existing artifacts

Doctor retains the structured `LintResult` from
`lint::lint_repository_with_context` and renders it with lint's grouped
overlay/file display. Other findings retain their already rendered display.
Configuration loading collects warnings throughout the diagnostic pass, so
configuration diagnostics appear once in their section rather than also being
logged before the report.

The **Git exclusions** section uses `git_exclude::diagnose_protection`, and
`--fix` uses `git_exclude::repair_existing_batch`. Both reuse the group-level
expectation logic, but require exclusions only for desired
artifact paths currently on disk, including dangling symlinks. This existence
check does not establish ownership. Repository discovery anchors remain even
when no artifacts exist, allowing stale or malformed blocks to be diagnosed.
Status and apply retain their full desired-state exclusion expectations.

Repair remains limited to malformed blocks. Its regenerated content covers
currently existing artifacts; with an empty expectation it strips corrupted
markers without appending a block. All other repair restrictions and severity
rules above remain in effect.

## Amendment: status ownership and complete health aggregation (#248)

This supersedes the presentation and runtime-scope decisions above. Lint owns
static diagnostics; status owns detailed runtime deployment, managed-file and Git
prerequisite diagnostics. Doctor consumes status's canonical inspection snapshot,
including its tracked-only virtual-checkout policy and cached change details
(#249), and reports concise per-overlay health with semantically colored identities
and nonzero severity counts. Healthy rows use a green check; repeated command hints
are omitted. Status/lint help and documentation direct users to detailed reports.
It retains environment and global stale/corrupt XDG checks. Invalid overlays do
not prevent checking valid ones. Summary rows do not inflate unique finding counts.

Status's **Git configuration** section groups individual issues by owning overlay,
shared repository and worktree. Effective ignore rules count as protection;
missing managed blocks alone are not health failures. Explicit repository/private
configuration is checked in its applied scope, alongside associations and all
declared remote properties. Extra remotes are allowed. New config checks inspect
existing deployments only; status's existing presence checks report missing ones.
Configuration values and remote URLs remain omitted from rendered diagnostics.

Doctor reports an overlay's deployment health only when the overlay is applied, is
used by an applied overlay, or should be applied: it is the configured
`host_overlay` or a virtual checkout record of this collection names it. An overlay
that should be applied but is not is one error. This deliberately differs from
ADR-032 for doctor only: the host there does not select what to apply, but here it
states what is expected to be present.

Status and doctor share runtime severity: missing/modified/locked entries and Git
configuration/protection drift are warnings; broken entries, content conflicts,
inspection failures and malformed exclusion markers are errors. Status fails for
any attention condition; doctor fails only for errors. Lint's severity, exit policy
and JSON format are unchanged.

Apply retains its independent managed-block ownership expectations, preventing
effective self-ignore from causing rule removal/recreation. Repair remains
malformed-only and covers existing artifacts; contributions to shared blocks are
aggregated across worktrees before any rewrite. The final runtime snapshot is
collected after repair rather than inspecting checkout content twice.

## Amendment: a removed base commit of a virtual checkout

A virtual checkout whose recorded base commit was removed from its source
repository (rebase, amend, squash merge, `git gc`) cannot be inspected, compared
or synchronized. Over cannot infer which commit the files correspond to, and the
record is the only place that says. Doctor reports each such record as an error,
because it blocks `apply`, `status` and `diff`, and `--fix` can now repair it.

The repair is an explicit choice, never an inference. It runs only with `--fix` and
only when the user chooses the new base: interactively, or with `--rebase-base
<REV>`. Without a terminal and without `--rebase-base`, nothing is written. The
repair rewrites the record's `base_oid` and no other field, requires the revision
to resolve to a commit that contains the overlay's directory, and refuses to write
when the record changed since it was read. `over apply` offers the same choice,
because planning fails on the record otherwise. Records that do not name a
repository of this collection are never touched.

This is a narrow exception to "repairs only its own corruption": the record is
state that over owns and writes, and the removed commit is the corruption. Stale
records (a missing target or overlay) are still never pruned.

## Amendment (2026-12-26): status exit status

Status no longer fails for attention conditions. It exits nonzero only when
inspection or output fails.
