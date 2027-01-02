# AGENTS.md

Notes for anyone — human or otherwise — changing this repository.

## What this project is

A git-based file overlay manager (dotfiles as overlays). `over` is the
standalone CLI; its `git` subcommand group integrates with git workflows
(`over git mount`, `over git add`, `over git status`, `over git config`).
Keep changes minimal and focused.

## Layout

```text
src/
├── lib.rs          the library surface
├── main.rs         the `over` binary
├── actions/        filesystem, symlink and git side effects
├── applied.rs      cached list of applied overlays and the probe for unlisted ones (ADR-034)
├── cli/            argument types for the CLI (cli/git/ is the `over git` group, cli/shell/ the shell integration)
├── commit/         `over commit` recording virtual-checkout changes on the host branch
├── crypt/          repository-scoped encryption shared by git filters and native secrets
├── deploy.rs       the deployment engine `over apply` and `over sync` share (ADR-044)
├── desired/        the DesiredTree/DesiredEntry desired-state model
├── diff/           Git-aware command comparisons, diagnostics and partial-block rendering
├── doctor/         `over doctor` diagnostics aggregation and limited repair
├── document_edit/  localized edits to user-maintained declarations (entry point: document_edit.rs)
├── exec/           execution context and templating
├── git_config/     `over git config`: round-tripping explicitly owned git settings
├── git_exclude/    reconciling overlay-managed paths into the host repo's `.git/info/exclude`
├── hooks/          explicit lifecycle commands (entry point: hooks.rs)
├── lint/           `over lint` diagnostics
├── materialize/    Materializer backends by intent (symlink, rendered, ephemeral, encrypted, checkout, partial, virtual checkout)
├── mount.rs        recording a Git repository in an overlay (`over git mount`)
├── overlays/       the Overlay/Repository domain model
├── plan/           the Plan/PlanStep reconciliation model
├── restore/        `over restore` of explicit owned checkout paths
├── secrets/        repository-scoped secrets and the shared Age passphrase lifecycle
├── selection/      read-only overlay selection from configured ownership and invocation paths
├── stage/          staging virtual-checkout content (moves.rs is `over mv`)
├── status/         `over status` desired-state classification
├── sync/           `over sync` checkout synchronization and which overlays take part (admission.rs)
├── target_fs/      invocation-scoped privileged effects on targets
├── ui/             logging, styling, emojis
├── test_support.rs fixtures shared by the unit tests
├── unapply/        `over unapply` reversal of an overlay's own entries
├── xdg/            XDG state/cache layout and persistence
├── editor.rs       opening descriptor files in the user's editor
├── memo.rs         results kept for the length of one read-only command
├── reporting.rs    shared operand and path selection for read-only reports
└── utils.rs        shared helpers
```

Core/domain and action modules keep dependencies inward: reusable behavior
does not depend on CLI command types or dispatch. The library also exports
`cli` for the thin binary entry point; that outer layer wires commands to the
reusable modules.

## Build/Test

- Full build: `mise run build`
- Format: `mise run format`
- Lint: `mise run lint` (denies the `clippy::all` group, not every warning)
- Test all: `mise run test`
- Single test: `mise run test <name::path>`
- Coverage: `mise run cover`

Use the mise tasks even in non-interactive shells: a direct `cargo nextest`
can pick up an older global runner that does not supply the project binary
paths to tests. For other Cargo commands, use `mise exec -- cargo ...`.

## Style

- Edition 2024; use `anyhow::Result` for fallible public fns; prefer `?` and
  propagate errors; avoid `.unwrap()` outside tests unless guaranteed.
- Imports: group std / external / crate; avoid wildcard; keep ordering
  lexical; re-export only intentional items (see `actions/mod.rs`).
- Types: use explicit `PathBuf`, `Arc<Context>`; alias errors with
  `Result<T, anyhow::Error>`; prefer enums over strings for state.
- Naming: snake_case for functions/vars, PascalCase for types/traits; modules
  concise (`fs`, `git`); constants UPPER_SNAKE; avoid abbreviations except
  well-known (`ctx`).
- Async: traits with `#[async_trait]`; pass cloned `Arc` rather than &mut;
  avoid blocking in async (wrap with `spawn_blocking`).
- Error handling: never silence errors; use context via `anyhow!(...)` or
  `.with_context(...)`; return early on invalid state.
- CLI: derive `Parser`/`Subcommand`; keep help strings imperative; prefer
  explicit flags (`--dry-run`).
- Formatting enforced by `cargo fmt`; do not hand-align; trailing spaces
  removed (prek).
- Tests: use `rstest` for parametrization; assertions via `pretty_assertions`
  when readability matters; unit tests live beside code under `#[cfg(test)]`.

**Every non-obvious line carries a comment saying why.** Not what — the code
says what. Ideally naming the failure it prevents. A comment that restates the
code is worse than none.

**Test names are sentences.** `an_unchanged_input_produces_no_output`, not
`test_run_2`. The name should say what would be broken if it failed.

## Commits

Conventional Commits, enforced by Commitizen with Emotional on `commit-msg`. The type becomes
a changelog heading, so choose it as if someone will read it in release notes
— because they will.

## Releases

Driven by gh-ship. Never bump a version or push a tag by hand: `cliff.toml`
derives the version from the commit history, `prepare-release` applies it, and
`.github/ship.yml` is the contract between them. See CONTRIBUTING.md.

## Before you push

Follow [CONTRIBUTING.md's validation guidance](CONTRIBUTING.md#before-you-push)
to choose checks relevant to the change and report any skipped checks in your
handoff or PR description.

## This repository is generated from a template

The toolchain, hooks, CI and release workflows come from
[rust.tpl](https://github.com/noirbizarre/rust.tpl). Use `git tpl update` to refresh
the rendered ref, inspect the diff, then `git tpl merge` to apply it; see the
[contributor workflow](CONTRIBUTING.md#this-repository-is-generated-from-a-template).
Files carrying template-owned content end with
project-specific section markers: add below them. Global mise tools instead go
between the begin/end project-specific tools markers inside `[tools]`.

Changing template-owned content here fixes it in one repository. Changing it
in the template fixes it in all of them — prefer that.

General: Do not add new dependencies lightly; prefer existing patterns
(progress bars via `indicatif`, styles via `ui::style`). Update docs only if
user-facing behavior changes.
