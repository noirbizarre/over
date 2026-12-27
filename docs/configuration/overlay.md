# Overlay configuration

An overlay is a directory of source files plus configuration inherited from
repository-root, intermediate, and local descriptors. It need not be a separate
Git repository. Use a local `over.toml`, `over.yaml`, or `over.yml` to override
inherited policy. Root-declared overlays may omit a local descriptor entirely.

See the unified [Configuration reference](reference.md) for all attributes,
their types and defaults, and their availability in root and overlay descriptors.

```yaml
# ~/.dotfiles/hosts/laptop/over.yaml
description: Laptop configuration
target: "~"
uses:
  - apps/git
  - apps/editor
data:
  theme: dark
```

## Editor support

Use the [overlay schema](https://noirbizarre.github.io/over/schemas/overlay.json) for intermediate and local
descriptors. For YAML (`over.yaml` or `over.yml`), add a schema modeline at the top:

```yaml
# $schema: https://noirbizarre.github.io/over/schemas/overlay.json
description: Laptop configuration
```

For TOML, use a schema directive at the top of `over.toml`:

```toml
#:schema https://noirbizarre.github.io/over/schemas/overlay.json
description = "Laptop configuration"
```

YAML also accepts `$schema: https://noirbizarre.github.io/over/schemas/overlay.json`
as an inline property. Schema associations are editor metadata, ignored by Over
and never inherited. Both comment forms accept a schema URL or local path.

Policy fields may be omitted to inherit their values; `data`, `host`, and hooks are local. Use the
[root schema](root.md#editor-support) for repository-only preferences instead.
See [Editor support](../configuration.md#editor-support) for validation scope.

## Fields and inheritance

Configuration cascades from the repository root down the selected directory's
ancestor chain. `uses` is different: it includes independently configured
overlays, not another configuration layer. Dependencies do not override each
other's files; overlapping ownership is a conflict.

| Field | Purpose | Inheritance |
| --- | --- | --- |
| `description` | Human-readable summary | Nearest value wins |
| `target` | Base destination; defaults to `~` | Nearest value wins, retaining its declaring root |
| `uses` | List of repository-relative overlay names | Nearest list replaces the inherited list; `[]` clears it |
| `exclude` | Source exclusion glob or list of globs | Nearest declaration wins with its original base; `[]` clears it |
| `mode` | Directory materialization baseline | Ordered policy cascade |
| `permissions` | Octal mode or mode/owner/group object | Ordered cascade, independent per component |
| `sudo` | Elevated target-filesystem access | Ordered cascade; explicit false disables inheritance |
| `rules` | Ordered path-specific target, mode, permission, `sudo`, `template` and `strip_extension` assignments | All scopes contribute; `[]` does not clear ancestor rules |
| `data` | Consumer-owned metadata mapping | Local only; never inherited |
| `host` | Local host defaults | Never inherited; configured host overrides local defaults |
| `git` | Repositories/worktrees to provision | Tables merge by key; nearer conflicting values replace |
| `git_config.ignore` | Unmanaged Git settings excluded from import/diff | All ancestor scopes contribute |
| `hooks` | Overlay-local install, post-apply, pre-sync and post-sync commands | Never inherited |

Root-only preferences are documented in [Root configuration](root.md). Runtime
fields such as the overlay's name and source root are not descriptor settings. For
compatibility, top-level `name` and `root` keys are ignored without a warning.

Unknown keys are ignored with a warning identifying the declaring descriptor.
This includes extra fields in rules, Git repository/worktree objects,
and hooks. Removed settings such as `install`, `default`, `defaults`,
`materialization`, and `link_dirs` also warn and are ignored, with migration hints.
Warnings do not prevent application. Invalid values for recognized settings,
missing required fields, and malformed descriptors remain errors. Arbitrary
consumer keys inside `data`, `host`, and supported Git configuration namespaces are allowed.

Some objects are exceptions to unknown-key warnings: an unknown field in them
prevents descriptor loading. These are:

- structured `permissions` and `rules[].permissions` objects, which accept only
  `mode`, `owner`, and `group`;
- the `git_config` object;
- Flatpak package and remote entries in builtin hooks.

A root-only setting declared below the root is ignored with a warning.

## Targets and templates

`target` is the base destination for ordinary entries. An overlay with
`target: "~"` and `.config/editor/config.toml` manages
`~/.config/editor/config.toml`. `~` means `--target` when supplied, then
`OVER_TARGET` when set, otherwise the user's home directory; `--home` selects the
source repository instead.

Destination templates can use `machine` facts (`os`, `arch`, `hostname`,
`username`, `distro`, `distro_name`), shared `paths`, the current `overlay`, and
local `data`, resolved `host`, and explicit dependency `overlays`:

```toml
# ~/.dotfiles/workspaces/over.toml — inherited by workspaces/*
target = "~/Workspaces/{{ overlay.name | split('/') | last }}"
```

See [Template context](template-context.md) for all objects, attributes with
example data, filters, functions, and scope availability. `machine.distro` is
the distribution ID, such as `ubuntu`; `machine.distro_name` is the readable
name, such as `Ubuntu`.

Shared `paths.home`, `paths.over`, and `paths.target` identify the detected home,
source repository, and current overlay's resolved base destination. Unavailable
path attributes are undefined, including `paths.target` while evaluating the
base target itself. Guard optional inputs with `paths.target is defined` or
an explicit `default`; unguarded undefined values fail template evaluation.
See [Template paths](template-context.md#paths) for normalization and scope rules.

For example, a sidecar can refer to `{{ paths.target }}/shared`, while a target
definition can use `{{ paths.home }}/Workspaces`. Unlike `~`, `paths.home` does
not follow an execution-root override.

Templates apply to supported path fields, lifecycle hook execution fields, and
explicitly selected [file templates](#file-templates). Other file bodies,
partial content, and metadata strings remain literal. See
[Path resolution](../configuration.md#path-resolution) for relative paths and
[Host overlay context](root.md#host-overlay-context) for bootstrap
template limitations.

### Typed template values

Textual templates render strings, including when the entire template is a single
`{{ expression }}`. They keep that behavior. Typed templating is a separate,
opt-in API for configuration fields whose schema expects native values.
Package-manager builtin hooks currently use it for `packages`, Homebrew also
uses it for `taps` and `casks`, and Flatpak uses it for `remotes` and `scope`.
The list fields accept literal string lists or complete typed expressions; see the
[builtin list-expression rules](../install-config.md#package-manager-builtins)
and the [Flatpak reference](reference.md) for field-specific constraints.

For an opted-in field, a single complete `{{ expression }}` yields a native
MiniJinja value, validated against the destination type. Surrounding whitespace
is allowed; mixed text, multiple output expressions, and statement blocks are
not typed expressions. For example, an opted-in `Vec<String>` destination can
evaluate `{{ ['git', 'a package'] }}` without losing package boundaries.

| Destination | Accepted result |
| --- | --- |
| List (`Vec<T>`) | Native sequence or iterable; each element must match `T`. Empty and nested lists are supported; order and duplicates are preserved. |
| Integer | Native integer within the destination's range; strings, booleans, and floats are rejected. |
| Boolean | Native `true` or `false`; strings and numeric truth values are rejected. |
| Optional (`Option<T>`) | Native `none` becomes `None`; other values must match `T`. Undefined is an error, not null. |
| Mapping (`BTreeMap<String, T>`) | Native mapping with string keys and values matching `T`, including nested containers. |
| String | Literal data, including inside lists and mappings; never evaluated recursively. Use the textual renderer for text templates. |

Strings are never split into lists or parsed as JSON, numbers, or booleans.
Literal lists and mappings use the same strict type checks. Arbitrary structured
Rust objects are not supported destinations. Hook `when` expressions retain
their existing direct-expression semantics and truth rules.

Library consumers deserialize a `TypedValue<T>` and resolve it once their
rendering context is ready:

```rust
use over::exec::templates::typed::TypedValue;

let packages: TypedValue<Vec<String>> =
    serde_json::from_str(r#""{{ ['git', 'a package'] }}""#)?;
let packages = packages.resolve(&context, "hooks.install[0].packages")?;
```

The public `over::exec::templates::typed` module documents the API, including
caller-supplied environments. Resolution errors identify the field, expected
type, and actual result kind without exposing expression source or values.
The opt-in wrapper also supplies an authored JSON Schema when the library's
`schema` feature is enabled.

### Template filters

The [filter reference](template-context.md#over-filters) documents Over's
`yesno` and `flatten` filters, including input types, truthiness, and errors:

```jinja
{{ data.enabled | default(false) | yesno }}
{{ [[1, [2]], [], [3]] | flatten }} {# [1, [2], 3] #}
```

See also the available
[built-in filters, globals, and tests](template-context.md#built-in-filters-globals-and-tests).

### Template utilities

The global `_` namespace provides `_.data.collect(key)` for ordered participant
data aggregation, and `_.shell.quote(value)` / `_.shell.args(values)` for POSIX
shell argument quoting. For example, an apply hook can aggregate package lists:

```jinja
paru -S --needed -- {{ _.shell.args(_.data.collect("archlinux") | unique) }}
```

See [Functions and utility objects](template-context.md#functions-and-utility-objects)
for signatures, example results, participant availability, and quoting rules.
Hook environments additionally expose `secret()`; ordinary file and path
templates do not.

### File templates

Enable MiniJinja rendering through the existing ordered rules:

```yaml
rules:
  - path: "**/*.jinja"
    template: true
    strip_extension: true
  - path: "**/*.dotfile"
    template: true
    strip_extension: true
  - path: "config/extensionless"
    template: true
```

`template` renders both the selected source's destination path and UTF-8 file
content. For example, `config.toml.jinja` containing
`hostname = "{{ data.hostname }}"` produces `config.toml` with the resolved
hostname. `machine.os`, `machine.arch`, and `machine.hostname` provide detected
machine facts; `data` contains only the owning overlay's own declarations.

`strip_extension` independently removes the final filename extension. It does
not enable rendering. Extensionless names and dotfiles without another suffix
are unchanged. Rules match original source paths, and later matching assignments
win independently for each property; explicit `false` disables an inherited
assignment. Neither a conventional suffix nor Jinja-looking text enables
rendering automatically. Rendered destinations must remain safe relative paths
and cannot collide with another managed entry.

Data and dependencies are resolved before rendering. Every file consumes that
immutable snapshot, with its owning overlay's path bindings. Templates cannot
produce data for another template. Rendering never modifies the source template.

In symlink mode, destinations link to atomic, reconstructible artifacts under
`$XDG_STATE_HOME/over/rendered` (normally `~/.local/state/over/rendered`). A
whole-directory symlink containing templates is expanded into leaf links.
Over records destination-to-artifact associations under
`$XDG_STATE_HOME/over/rendered-associations` to recognize older artifacts when
templates change. If an older deployment lacks that association, a changed
artifact link is a conflict; verify the destination and use `--force` to replace
it and establish the association.
In checkout mode, generated output is an ordinary physical file, rendered from
the last source commit (see [the host branch](../commands/sync.md#the-host-branch)); commit template-file edits with Git in the source
repository before syncing them, or use
[`over commit`](../commands/commit.md#rendered-file-edits) to propagate compatible
literal edits from the rendered file. Context
changes can rerender without a source commit. See
[generated checkout synchronization](../commands/sync.md#generated-checkouts).

## Composition

Use `uses` to assemble an overlay from reusable pieces:

```yaml
# ~/.dotfiles/hosts/laptop/over.yaml
uses: [apps/git, apps/editor]
```

Names are literal repository-relative identifiers, not globs. Dependencies are
processed transitively, dependency-first, without repeating shared dependencies.
Each keeps its own target and configuration. `--no-uses` skips dependency
operations but retains dependency metadata. Missing dependencies and cycles are
errors. See [Examples](../examples.md#compose-a-host) for a complete layout.

## Excludes and ignore files

`exclude` selects source paths using globs relative to the declaring descriptor.
A pattern without `/`, such as `notes.txt`, also matches at every depth below it:

```yaml
# ~/.dotfiles/apps/editor/over.yaml
exclude: ["cache/**", "notes.txt"]
```

### Ignoring files with `.overignore`

Place `.overignore` at the repository root for shared exclusions, or inside an
overlay/nested directory for subtree-local rules. Patterns use Git's ignore
syntax, relative to the containing ignore file:

```gitignore
target/
dist/
.env
.env.*
*.pem
!.env.example
```

- `/secrets` anchors to that ignore file's directory. Basenames such as `*.pem`
  match at any depth below it.
- `*` and `?` match within a component; `**` spans directories. Trailing `/`
  matches directories, not regular files or symlinks.
- Blank lines and `#` comments are ignored. Escape initial `#` or `!` and
  significant trailing spaces with `\`.
- Last matching rule wins within a file; deeper ignore files take precedence.
  `!` re-includes a path only if its parents are not excluded. Reopen `cache/`
  before trying to re-include `cache/keep`.

Selection uses source paths before sidecar parsing and destination mapping.
Ignoring a sidecar suppresses its declaration; negation cannot deploy control
metadata as ordinary files. Ignores do not unregister overlays or disable their
configuration. There is no `ignore` descriptor field.

Source-tree selection always excludes Git administration paths (`.git`
directories, their contents, and worktree pointer files) from deployment and
reverse add. Ignore negations cannot re-include them, and Over does not parse
sidecars or ignore rules inside them. Whole-directory links to content inside
the overlay source tree are rejected if they would expose Git administration
data.

This selection policy does not constrain explicit `.link.*` referents outside
the overlay source tree. Such a declaration can link an external repository
directory, including its `.git`, or an individual Git administration file.

`exclude` applies independently and cannot be undone by `.overignore` negation.
Over does not read `.gitignore`, `.ignore`, global Git excludes, ignore files
above its repository root, or symlinked `.overignore` files.

Current source working-tree rules govern apply, status, diff, add, commit, sync,
and unapply, including tracked checkout content. Newly ignored deployed files
become unmanaged and stay in place; Over stops reporting, staging, committing,
syncing, or removing them. Already staged ignored changes stay in the checkout
index. Removing the ignore brings paths back under normal conflict checks.

A whole-directory link cannot hide ignored children or metadata and is rejected
if it would expose them. Reverse add performs the same check; recursive
file-level add skips ignored children, and explicitly adding an ignored file
fails.

## Overlay Rules

Use one ordered `rules` list for source-path configuration. Each rule has a
`path` selector and at least one non-null assignment among `target`, `mode`,
`permissions`, `sudo`, `template`, and `strip_extension`. Explicit boolean `false`
counts as an assignment, including `sudo: false`, so elevation-only and
rendering-only rules need no extra mode or target:

```yaml
# ~/.dotfiles/workspace/client/over.yaml
target: ~/Workspace/Client
rules:
  - path: config
    target: ~/.config/client
  - path: state
    target: ~/.local/share/client
  - path: config/private
    permissions: "0600"
```

`config/settings.json` lands at `~/.config/client/settings.json`, not below
`~/Workspace/Client/config`. Unmapped `main/app` stays at
`~/Workspace/Client/main/app`. [`over add`](../commands/add.md) routes the other way:
`~/.config/client/other.yaml` belongs to `workspace/client/config/other.yaml`.

### Matching and cascade

Literal `path` selectors match source prefixes by component: `config` matches
`config/editor/file`, never `config-old`. A literal `.` selector is forbidden;
set overlay-wide defaults directly with `target`, `mode`, or `permissions`.
Paths retain their [declaring scope](../configuration.md#path-resolution)
when inherited. Globs such as `dotfiles/ssh/*.pub` match files or directories;
`*` does not cross a path separator. **Rules defining `target` require literal
selectors**, even when they also set other attributes.

Every matching rule participates in declaration order against the **original
source path**. A redirected destination never becomes another rule's input.
The last matching assignment wins **independently for each attribute**:

- An absent attribute leaves the earlier value intact.
- A later broad rule can override an earlier specific rule.
- A permissions-only rule preserves target and mode, and a target-only rule
  preserves permissions and mode.

Descriptors cascade from the repository root through intermediate directories
to the selected overlay. At each scope, explicit mode/permission baselines apply
before its rules; omitted baselines preserve earlier decisions. Rule lists append
to this cascade; `rules: []` does not clear ancestor rules. Implicit mode is
`symlink`, with permissions unmanaged. `uses` composes independent overlays;
it does not extend another overlay's inheritance chain.

### Target redirection and defaults

A matching target rule replaces its source prefix with `target`, preserving
the remaining relative suffix. A later matching target rule replaces that
mapping using its own source prefix:

```yaml
rules:
  - path: dotfiles/ssh
    target: ~/.ssh
  - path: dotfiles/ssh/*.pub
    permissions: "0666"
  - path: dotfiles/ssh/id_rsa
    permissions: "0600"
  - path: dotfiles/ssh/hosts
    target: ~/.config/ssh-hosts
```

`dotfiles/ssh/id_rsa` resolves to `~/.ssh/id_rsa` with permission policy `0600`.
`dotfiles/ssh/hosts/work` resolves to `~/.config/ssh-hosts/work`. Public keys
retain the SSH destination and receive permission policy `0666`. Permission
enforcement depends on the materialization mechanism described below.

Without a matching target assignment, the overlay-level target applies, then
the inherited root configuration target, then home (`~`). Top-level target
settings supply this fallback; they do not reset inherited target rules.
Targets use existing templates, home expansion, and lexical normalization.
Relative destinations are **descriptor-relative**; use `~/.config/env` for a
home-relative destination. `paths.target` in templates remains the resolved
base target, independent of rule redirection.

Directory targets preserve descendant layout; file targets can rename individual
files. Literal directory sources may be absent until reverse add populates them.
Link placement and declared Git placement follow target rules. Link referents
and partial-file explicit destinations keep their own semantics.

Redirection is resolved before desired-state construction. Effective directory
redirects partition checkout ownership; shadowed or layout-equivalent rules do
not create redundant units. A redirect cannot split a whole-directory symlink
or declared Git checkout. Independently redirected files inheriting
`mode: checkout` are rejected: redirect their containing directory or select
`mode: symlink` for the file. Source overlap and conflicting destination ownership
are rejected before changes. Before changing a live checkout's layout, resolve
its changes and unapply with the old configuration, then edit and apply again.
See [Materialization](materialization.md#atomic-boundaries-and-mappings).

### Target-based inference

When no overlay is specified, a uniquely identifying rule target also identifies
its overlay and corresponding source directory. Inside `~/.ssh/subdir`, the SSH
rule above resolves the source directory `dotfiles/ssh/subdir`. Relative suffixes
are preserved, including for missing source paths. Shadowed destinations cannot
identify their former source paths.

Multiple overlays or multiple valid rule/source explanations are ambiguous;
Over does not choose by specificity. For overlay-identity ties, `status`, `show`,
and `diff` can fall back to the configured host. Neither that fallback nor naming
an overlay resolves a source-path ambiguity inside it. See
[contextual selection](../usage/selection.md) for evidence priorities.

### Materialization mode

`mode` accepts `symlink`, `symlink-directory`, or `checkout`. See
[Materialization](materialization.md) for directory boundaries and lifecycle
guidance. Mode and permissions use the same rule cascade as target routing.

### File permissions

Use an octal **string** for a mode baseline or path-specific assignment:

```toml
# ~/.dotfiles/apps/shell/over.toml
permissions = "644"

[[rules]]
path = "ssh/agent"
permissions = "600"
```

Permissions manage **partial-file and generated-file outputs**,
including templates and extension-stripped files. Ordinary source symlinks share
their source inode, so applying permissions there would mutate source files.
Generated symlink-mode files instead link to an artifact whose permissions are
managed independently. Generated physical checkout files also enforce explicit
permission assignments, including permission-only drift during sync. Ordinary
virtual-checkout files retain Git executability and existing access permissions;
this policy does not independently chmod them.

For partials, the selector matches the sidecar's own stem (`ssh/agent` for
`ssh/agent.partial.toml`), not its rendered destination. Without an assignment,
partial permissions remain unmanaged. New generated outputs
default to `0600` with the source executable bits retained; existing generated
checkout files preserve access permissions unless explicitly assigned. Generated
selectors use the source path before extension stripping. Permission drift is a
pending change fixed by apply or generated-checkout sync, not a blocking content
conflict.

To assign ownership, use a permissions object. Each component inherits
independently, and mode strings remain supported:

```yaml
sudo: true
permissions:
  owner: root
  group: root
rules:
  - path: daemon
    permissions:
      mode: "0644"
  - path: user-files
    sudo: false
```

Use the sidecar stem as the selector (for `daemon.partial.yaml`, use `daemon`).
Owner/group accept local names or numeric IDs and apply to managed destinations,
including directories and ordinary checkout files. Destination symlink ownership
is independent of its source; Over never chowns the referent. Hardlinks are
detached when required to protect other aliases. Declared hard links use a soft
link fallback when owner/group must differ from the source, preserving ownership
without treating an unmarked regular copy as a managed link.

Apply finalizes scaffold directory ownership after all selected overlays publish
their children, including shared partial files, and before success hooks run.
This keeps a parent ownership change from blocking a later unprivileged child.
If later publication fails, Over still attempts to finalize already-published
directory metadata and reports any finalization failure alongside the original error.

When no directory mode is set, the creating process's effective umask limits the
permissions of new scaffold directories. Sudo policy can affect that mask. For
example, `umask 077` can leave a root-owned scaffold at `0700`. A rendered file
with mode `0644` is still inaccessible if your account cannot traverse a parent
directory, so ordinary `over status` and `over lint` may fail to inspect it.

For a deployment whose new scaffold directories are intended to be public, scope
the mask to apply, for example `(umask 022; over apply my-overlay)`, and make sure
sudo policy allows that effective mask. Keep restrictive modes explicit for
private files and directories. Changing the umask does not repair directories
that already exist; review and adjust permissions on the affected paths separately.

### Sudo mode

Set `sudo: true` for the entire overlay or individual rules. The normal sudo
authentication mechanism is used once per invocation, reusing an existing valid
credential cache when sudo policy permits. One helper stays available for all
selected overlays and explicitly elevated hooks. `--no-prompt` permits only
noninteractive sudo authorization. Read-only commands and dry runs read targets
as your account and report inspection failures for inaccessible targets. Use
`--sudo` to explicitly allow read-only elevated inspection of sudo-managed targets
by `status`, `diff` and dry runs. [Inferring an overlay](../usage/selection.md#protected-targets)
also never elevates without `--sudo`.

Git, source files, templates, and user state remain under your account. Hook
commands opt in separately with `command: ...` and `sudo: true`; they do not
inherit overlay elevation. See [Elevated access](reference.md#elevated-access-sudo)
for ownership, platform, and directory-boundary behavior. Privileged layout
migrations that cannot preserve these boundaries require unapplying the old
layout first.

## Link sidecars

Use `<name>.link.toml`, `.link.yaml`, or `.link.yml` to link a target entry to a
different referent. For an overlay targeting `~`, this example places a link at
`~/.config/editor`:

```toml
# ~/.dotfiles/apps/editor/.config/editor.link.toml
target = "~/shared/editor"
type = "soft"
```

Here `target` is the **referent**, while the sidecar's relative path without its
suffix determines link placement. Mapping rules can relocate that placement.
Relative referents use the owning overlay root, even for nested sidecars;
destination templates are supported.

`type` is `soft` (default) or `hard`. Directories fall back to soft links with a
warning; failed file hard links also fall back to soft links. The sidecar itself
is not deployed.

## Partial files

Use a `<name>.partial.toml`, `.partial.yaml`, or `.partial.yml` sidecar when a
managed block must coexist with content Over does not own:

```toml
# ~/.dotfiles/apps/shell/aliases.partial.toml
target = "~/.zshrc"
content = "alias ll='ls -la'\n"
# marker = "aliases" # Optional; defaults to the sidecar's stem.
```

`target` is a templated destination path; relative paths use the owning overlay
root. `content` is literal. Markers cannot contain CR, LF, or NUL, and content
cannot contain its own exact end-delimiter line; these declarations are rejected
before deployment because they cannot round-trip. Begin-delimiter lines and
other markers' delimiters are allowed inside content unless they overlap another
partial claim in the selected composition. Independently claimed blocks must not
nest or cross, including in an existing destination. This check covers selected
claims only: Over does not persist partial ownership across separate selections,
so unselected markers remain indistinguishable from literal content.

`marker` distinguishes blocks in the same file:

```text
# >>> over: aliases >>>
alias ll='ls -la'
# <<< over: aliases <<<
```

One optional trailing newline in `content` is the separator before the end
marker: `"alias x=y"` and `"alias x=y\n"` describe the same block. Additional
trailing newlines preserve blank lines and are significant. Existing marker
layouts remain readable; applying an unchanged block does not rewrite it.
Empty `content` sidecars are skipped. Block operations also support empty blocks.

LF and CRLF marker lines are recognized. New marker lines and separators follow
the existing block or destination's line-ending convention; the literal payload
keeps its declared line endings. Bytes outside the managed block are preserved,
including comments, blank lines, and mixed line endings. The same preservation
applies to Over's managed Git exclude blocks.

Hand-edited managed content is a conflict, never silently overwritten. Unapply
removes only the block, preserving unrelated content. Use
[permissions](#file-permissions) to manage the destination's mode.

## Git declarations

Use `git` to provision real repositories, such as a plugin checkout. This is
different from `mode: checkout`, which exposes the overlay source's own files.
Fresh virtual checkouts project individual owned files, so applications can share
home and fragment directories without claiming every descendant. See
[flat application composition](materialization.md#compose-flat-application-overlays).

```yaml
# ~/.dotfiles/apps/tmux/over.yaml
target: "~"
git:
  .tmux/plugins/tpm: https://github.com/tmux-plugins/tpm.git
```

A string or detailed repository object supplied directly as `git` is shorthand
for the `"."` entry at the overlay's target root. Other map keys name placement
paths; relative paths use the declaring descriptor's source scope before target
routing. A detailed entry requires `url` and supports:

| Field | Purpose / default |
| --- | --- |
| `branch`, `tag`, `rev` | Select a branch, tag, or commit; choose the intended revision form |
| `recurse_submodules` | Clone submodules; default `false` |
| `worktree` | Enable bare/worktree provisioning and an automatic default worktree; defaults to `true` when `worktrees` is present |
| `per_worktree_config` | Enable worktree config; defaults to the effective worktree setting |
| `worktrees` | Map names to branch strings or `{branch, config}` objects |
| `remotes` | Extra named remotes, each either a URL string or an object with required `url`, optional `fetch`, `push`, `tagopt`, and extra string settings |
| `config` | Repository Git configuration; dotted keys or nested sections |
| `config_ignore` | Key globs excluded from unmanaged config import/diff candidates |
| `worktree_config` | Bare repository's worktree-level configuration |

In worktree mode, the default branch worktree is created automatically when
`worktree` is enabled. A `worktrees` map still enables bare/worktree provisioning
when `worktree: false`, but suppresses that automatic worktree and changes the
default for `per_worktree_config`. See the [Git reference](reference.md#git-repositories-git).
Per-worktree config manages `core.bare = false` and `extensions.worktreeConfig`
in `.git/config`, and `core.bare = true` in `.git/config.worktree`.

```yaml
# ~/.dotfiles/workspaces/project/over.yaml — replace URL before applying
target: ~/Workspaces/project
git:
  url: https://github.com/your-org/project.git
  worktree: true
  worktrees:
    review: main
  config:
    fetch.prune: "true"
```

Apply provisions repositories and their configuration. Manage all declared
repositories, including root `"."` entries and worktrees, with ordinary Git.
[`over sync`](../commands/sync.md) reconciles virtual checkouts and optionally
synchronizes the Over source repository instead.

Git configuration leaves accept strings or nonempty ordered lists of strings.
Lists preserve repeated values (including duplicates) and are applied as the
complete value sequence:

```yaml
git_config:
  ignore: ["worktrunk.*"]
git:
  url: https://example.org/project.git
  config_ignore: ["marker.*"]
  config:
    wipe.command: ["first command", "second command"]
```

Overlay-wide `git_config.ignore` and per-repository `config_ignore` accumulate
through ancestor descriptors. They affect unmanaged import/diff candidates only,
not application or already-managed settings. Use
[`over git config`](../commands/over-git-config.md) to import live settings,
compare them, or edit both sides together.

## Install configuration

Declare installation commands under `hooks.install`, executed only with
`over apply --install`, after reconciliation and before post-apply hooks.
The former top-level `install` field is ignored with a migration warning; see
[Install hooks](../install-config.md) for examples and migration guidance.

## Overlay hooks

Declare local commands under `hooks.install`, `hooks.post-apply`, `hooks.pre-sync` and `hooks.post-sync`:

```yaml
# ~/.dotfiles/apps/editor/over.yaml
hooks:
  install:
    - command: brew install neovim
      when: machine.os == "macos"
  post-apply:
    - './scripts/refresh-cache "$OVER_OVERLAY_TARGET"'
    - command: ./scripts/report
      when: machine.os == "linux"
      env:
        REPORT_HOST: "{{ machine.hostname }}"
```

By default the script must exist in this overlay's source directory. Commands
run there after successful materialization and do not inherit through descriptors.
Structured entries can override `cwd`; relative overrides resolve against the
repository root. Both entry forms support command templates. See
[Lifecycle hooks](root.md#lifecycle-hooks) for ordering, environment, and retries.

## Consumer metadata (`data`)

`data` is a mapping for templates and external consumers, not Over settings:

```yaml
# ~/.dotfiles/hosts/laptop/over.yaml
data:
  hostname: laptop
  hardware:
    gpu: integrated
  packages: [one, two]
  optional: null
```

Top-level `data: null` is invalid. Nested mappings, lists, scalars, and nulls are
allowed. Over validates the top-level mapping; consumers validate their own
namespaces. `target`, `uses`, and other Over settings remain outside `data`.

### Resolution and precedence

Ordinary overlay-bound templates and hooks receive three namespaces, also
exported by `over data`:

- **`data`**: only the current overlay's own mapping. Directory ancestors,
  dependencies, and unrelated host-enabled overlays never contribute values.
- **`host`**: the current overlay's own defaults, recursively merged with the
  configured `host_overlay`'s own `host` mapping. Host values win. No dependency
  graph is traversed to obtain host overrides, and ancestor defaults do not inherit.
- **`overlays`**: the current overlay's transitive `uses` dependencies, each
  retaining its own data. The current overlay itself is excluded.

In these contexts, all three namespaces exist. Other rendering scopes have
exceptions; see [template context](template-context.md) for bootstrap,
multi-root, and operation-specific behavior. A descriptor-less overlay has empty local
`data` and `host`. Without a configured host, `host` contains only current defaults;
if neither declares values it is empty. Lists are complete values, never implicitly
concatenated. `--no-uses` skips operations but retains dependency metadata and targets.

### Host defaults and overrides (`host`)

```yaml
# apps/ssh/over.yaml
host:
  ssh:
    agent: ssh-agent
    socket: /run/user/1000/ssh-agent
```

```yaml
# hosts/laptop/over.yaml (identified by host_overlay)
host:
  ssh:
    agent: 1password
```

For `apps/ssh`, `host.ssh.agent` is `1password` and `host.ssh.socket` retains its
default. Mappings merge recursively; lists, scalars, and nested nulls replace
corresponding defaults. Unspecified keys retain their defaults. Top-level `host`
must be a mapping, just like `data`. An overlay needing a default must declare it
itself; a dependency's `host` does not supply it.

### Explicit dependency namespaces

If the current overlay uses `apps/ssh`, access its declared packages as
`overlays.apps.ssh.data.archlinux.packages`. Each canonical path segment becomes
a mapping key. Directory prefixes need not be overlays themselves. Terminal nodes
expose `name` (canonical identity), `root` (source directory), `target` (resolved
destination), and their own declared `data` and `host` mappings. Node `host` is the
declaration; top-level `host` is the effective current defaults/overrides.

An exposed overlay at `apps` can coexist with `apps/ssh`, retaining both its own
attributes and the `ssh` child. A child that would overwrite an attribute, such as
`apps/data` when `apps` is also exposed, fails with a namespace collision error.
The reserved attributes are `name`, `root`, `target`, `data`, and `host`, only on
actual overlay nodes. Namespace-only containers do not reserve those names.

Names are preserved literally. Use bracket indexing for segments that are not
dot-notation identifiers: `overlays.apps['ssh-agent'].data`, or
`overlays['a.b']['123'].data`. An explicitly used repository-root overlay has
canonical identity `""` and is accessed with `overlays['']`.

Dependency targets resolve before consumers, so a target can reference
`overlays.apps.ssh.target`. Self, consumer, and unrelated sibling targets are not
in scope. Missing dependencies and cycles fail resolution.

### Templates and external tools

Supported destination templates can read `{{ data.hostname }}` or nested values
such as `{{ data.hardware.gpu }}`. Metadata is read-only and strings inside it
are not recursively templated. Explicitly selected file templates can consume
the same data; partial content remains literal.
Each dependency's templates and hooks receive its own local data, defaults, and
dependency namespace, from the same immutable invocation snapshot.
`host_overlay` is resolved before these scopes and cannot depend on them.

[`over data`](../commands/data.md) exports JSON, preserving types and nulls, with
diagnostics on stderr. Terminal output is pretty-printed; piped or redirected
output is compact and uncolored:

```sh
over data                # Active context, then the configured host
over data apps/editor    # Editor-local data, its dependencies, and host overrides
over data | jq -r '.data.hostname'
```

External Rust consumers can use the same resolver:

```rust
use over::exec::Context;
use over::overlays::Repository;

fn example() -> anyhow::Result<()> {
    let repository = Repository::new("/path/to/overlays".into());
    let context = Context::builder().repository(repository.clone()).build();
    let selected = repository.get("base")?;
    let data = repository.resolve_data(&context, Some(&selected))?;
    // None selects the configured host's local data.
    let prepared = context.with_overlay(selected).resolve_data()?;
    assert_eq!(prepared.data, data);
    let scope = prepared.data_context()?;
    assert_eq!(scope.data, data);
    Ok(())
}
```

`DataMap` and `DataValue` are exported from `over::overlays`. Resolve context data
before rendering targets or performing library operations. Context copies retain
the loaded snapshot but rebind to each overlay's own scope.

### Migration from merged data

- Move machine-specific overrides to the configured host overlay's `host` mapping.
  Put sensible `host` defaults directly in every overlay that consumes them.
- Move inherited local values into each consuming overlay's `data`, or explicitly
  reference declared dependency values with `overlays.<path>.data`.
- Declare complete local lists or compose them explicitly in templates; no list
  inheritance, concatenation, or package aggregation happens automatically.
- Replace target strings such as `overlays['apps/ssh']` with
  `overlays.apps.ssh.target`. The selected overlay uses `paths.target` after binding.
- Update JSON consumers for the stable `data`/`overlays`/`host` envelope; for example,
  an old `.hostname` query becomes `.data.hostname` or `.host.hostname` by scope.
