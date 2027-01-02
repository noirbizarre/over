# Configuration reference

This page lists every supported attribute in `over.toml`, `over.yaml`, and
`over.yml`, including nested objects. Keep one descriptor per directory.
The repository defaults to `~/.dotfiles`; select another with `--home` or
`OVER_HOME`.

| Scope | Available in |
| --- | --- |
| Root | The repository-root descriptor only; ignored with a warning elsewhere |
| Overlay | Intermediate and overlay-local descriptors only |
| Both | Root, intermediate, and overlay-local descriptors |

There are no overlay-only top-level attributes. Root declarations of shared
attributes supply inherited policy, except for document-local `$schema` and
non-inherited `hooks`, `data`, and `host`. Root-only preferences cannot be overridden by children.

Examples below use YAML unless labeled TOML; the same attributes are available
in both formats. See [Editor support](../configuration.md#editor-support) for
schema associations and completion.

## Top-level attributes

Defaults below apply when no inherited value or matching rule supplies a value.

| Attribute | Scope | Type | Default | Purpose |
| --- | --- | --- | --- | --- |
| `$schema` | Both | String | None | Document-local editor schema URL; ignored by Over and never inherited. YAML also supports a `# $schema: <schema-url-or-path>` modeline; use a `#:schema` comment directive for TOML. |
| `format` | Root | `toml` or `yaml` | `toml` | Format for newly written descriptors; does not restrict reading. `--format` takes precedence. |
| `repository` | Root | String | Preserve cloned origin | Canonical literal Git remote used by `over init`. |
| `sync` | Root | [Sync object](#source-synchronization-sync) | Host fallback and remote operations disabled | Sync target selection and remote policy for the Over source repository. |
| `secrets.commit_messages` | Root | Mapping of `add`, `replace`, `remove`, `rename` strings | Operation-specific `chore(secrets): ...` messages | [Secret commit templates](root.md#secret-commit-messages); `name` for single-name operations, `old_name` and `new_name` for rename. |
| `crypt.commit_messages` | Root | Mapping of operation-specific strings | Conventional `chore(crypt)` subjects | [Access commit templates](root.md#access-commit-messages) for enrollment, detach, deletion, revocation, rotation, and access migration. |
| `host_overlay` | Root | String | None | Repository-relative machine context; bootstrap templates are supported. |
| `apply` | Root | Mapping | `{}` | Apply-specific settings; see `apply.default_to_host`. |
| `apply.default_to_host` | Root | Boolean | `false` | Allow apply to select the host when no explicit or active overlay exists. |
| `overlays` | Root | List of strings | No additional declarations | Repository-relative directories or globs added to descriptor-based discovery. |
| `description` | Both | String | None | Human-readable overlay description. |
| `branch` | Both | String | None | [Source branch](../commands/branch.md#the-branch-an-overlay-tracks) a virtual checkout tracks until `over switch` chooses one. A literal local branch name; `host/` branches are refused. |
| `target` | Both | String | `~` | Base destination path; supports destination templates. |
| `uses` | Both | List of strings | No dependencies | Literal repository-relative overlay identifiers, composed in order. |
| `exclude` | Both | String or list of strings | No exclusions | Source exclusion globs relative to the declaring descriptor; a pattern without `/` matches at every depth. |
| `mode` | Both | [Materialization mode](#materialization-mode) | `symlink` | Materialization baseline for this scope. |
| `permissions` | Both | [Octal string or object](#permissions) | No explicit assignment | Mode and ownership policy for managed destinations. |
| `sudo` | Both | Boolean | `false` | Use elevated target-filesystem access; rules can override it. |
| `rules` | Both | List of [rule objects](#rules) | No local rules | Ordered source-path assignments of target, mode, permissions, `sudo`, `template`, and `strip_extension`. |
| `data` | Both | Mapping | Empty mapping | Local-only consumer metadata for templates and external tools. |
| `host` | Both | Mapping | Empty mapping | Local host defaults, overridden by the configured host overlay's own mapping. |
| `git` | Both | URL string, repository object, or placement mapping | No repositories | [Git repositories and worktrees](#git-repositories-git) to provision. |
| `git_config` | Both | Object | Empty ignore list | [Git configuration selection policy](#git-configuration-selection-policy); ignore patterns accumulate through inheritance. |
| `hooks` | Both | [Hooks object](#lifecycle-hooks-hooks) | No hooks | Local lifecycle commands and package-manager builtins; never inherited. |

### Root preferences

- **`repository`** accepts SSH URLs, SCP-style SSH, HTTPS, `file://`, and local
  paths. Relative local paths are repository-root-relative. It must be a
  nonempty literal string without surrounding whitespace, control characters,
  or template expressions. See [Canonical Git repository](root.md#canonical-git-repository).
- **`host_overlay`** is resolved before metadata composition and cannot
  depend on the `data` it selects or on `paths.target`. An invalid template or
  missing host overlay is an error during data resolution even with an explicit selection. Command
  fallback behavior is described in [Host overlay context](root.md#host-overlay-context).
- **`overlays`** adds existing directories to discovery; it does not replace
  descriptor discovery. Missing literal paths and malformed globs are lint
  errors; unmatched globs are warnings. `.over` administration paths are not
  overlays. See [Overlay discovery](root.md#overlay-discovery).

```yaml
format: yaml
repository: git@github.com:your-user/dotfiles.git
host_overlay: hosts/laptop
apply:
  default_to_host: false
overlays:
  - 'apps/*'
  - hosts/laptop
```

### Source synchronization (`sync`)

| Attribute | Scope | Type | Default | Purpose |
| --- | --- | --- | --- | --- |
| `sync.default_to_host` | Root | Boolean | `false` | Allow `sync` and `branch` to select the host when no explicit or active overlay exists; independent of apply. |
| `sync.pull` | Root | Boolean | `false` | Fetch and rebase the source branch onto its upstream before fresh selection and local reconciliation. |
| `sync.push` | Root | Boolean | `false` | Push existing source commits after successful reconciliation. |

```toml
[sync]
default_to_host = false
pull = true
push = false
```

`sync.default_to_host` controls the fallback target of [`over sync`](../commands/sync.md)
and [`over branch`](../commands/branch.md).
The pull/push settings affect the repository containing `OVER_HOME`, not
repositories declared under `git`. Neither remote operation stages
nor commits changes. CLI pull/push flags override each remote setting independently;
dry runs perform no remote operations. See [Source synchronization](root.md#source-synchronization).

## Shared policy

### Inheritance and composition

Descriptors cascade from repository root through intermediate directories to the
selected overlay:

| Attributes | Resolution |
| --- | --- |
| `description`, `target`, `branch` | Nearest declaration wins. |
| `uses`, `exclude` | Nearest declaration replaces the inherited value; `[]` clears it. |
| `mode`, `permissions`, `sudo`, `rules` | At each scope, explicit baselines apply before that scope's rules. Permission components inherit independently. Rules accumulate; `rules: []` does not clear inherited rules. |
| `data`, `host` | Local declarations only; never inherited. Both must be mappings. Effective `host` merges local defaults with configured-host overrides; lists, scalars, and nested nulls replace. |
| `git` | Tables merge by key; nearer conflicting values replace earlier values. |
| `git_config.ignore` | Lists accumulate through inheritance. |
| `hooks` | Never inherited. Root hooks remain repository-scoped; child hooks belong to their own overlay. |
| `$schema` | Document-local; never inherited. |

`uses` composes independent overlays, each with its own target and policy. It
does not extend descriptor inheritance. Missing dependencies, cycles, and
conflicting file ownership are errors. `--no-uses` skips dependency operations,
but retains dependency metadata. See [Composition](overlay.md#composition) and
[Consumer metadata](overlay.md#consumer-metadata-data) for local data, explicit
dependency namespaces, and host defaults/overrides.

### Paths and templates

Configured paths retain their declaring descriptor's directory as their
relative-path base, even when inherited. Root declarations are repository-root-relative;
local declarations are overlay-root-relative. Absolute paths remain absolute.
Destination templates render before path resolution. `~` means `--target`, then
`OVER_TARGET`, otherwise the user's home directory.

Explicit hook `cwd` is an exception: relative values always use the repository
root. Sidecar paths use their owning overlay root, even in nested directories.

Templates apply to supported destination paths, hook execution fields, and files
explicitly selected by `rules[].template`. Other file bodies, partial content,
and metadata strings remain literal. Overlay
identifiers, source selectors, Git refs, and transport URLs have their own
literal semantics. See [Path resolution](../configuration.md#path-resolution)
and [Targets and templates](overlay.md#targets-and-templates) for template context
and the availability of `paths.home`, `paths.over`, and `paths.target`.

### Materialization mode

These values are accepted by both `mode` and `rules[].mode`:

| Value | Scope | Meaning |
| --- | --- | --- |
| `symlink` | Both | Recurse into directories and link individual files; the implicit default. |
| `symlink-directory` | Both | Link child directories as whole units; the overlay root remains scaffolding. |
| `checkout` | Both | Expose tracked source content in editable virtual checkouts, initially from the [last commit](../commands/branch.md#the-last-commit). |

Whole-directory links and checkouts are atomic reconciliation boundaries;
descendant mode assignments cannot split them. Fresh checkout projections own
individual destination files, not necessarily their shared destination directories.
See [Materialization](materialization.md) for ownership, target-mapping constraints,
and lifecycle guidance.

### Permissions

`permissions` and `rules[].permissions` accept quoted octal strings, such as
`"600"`, `"0644"`, or `"0o644"`, or an object with the following fields:

| Field | Type | Meaning |
| --- | --- | --- |
| `mode` | Octal string | Desired access mode, with the same coverage as the shorthand. |
| `owner` | Account name or numeric UID | Desired destination owner. |
| `group` | Group name or numeric GID | Desired destination group. |

At least one component is required. Components inherit independently: assigning
an owner does not clear an inherited mode or group. Unspecified ownership is
preserved. Names are resolved using the local account database; decimal strings
also accept numeric IDs. Ownership assignments do not implicitly enable sudo.

Modes manage partial-file and generated outputs (including
extension-stripped files and generated checkout leaves), without
chmod of tracked symlink sources or independent chmod of ordinary virtual
checkout content. Without an assignment, partial permissions are unmanaged;
new generated files use `0600` with the source executable bits retained.
Existing generated checkout files preserve
access permissions unless explicitly assigned; sync repairs explicit permission
drift even when content matches.
See [File permissions](overlay.md#file-permissions).

Owner/group also apply to ordinary checkout files, managed directories, and
destination symlinks. Symlink ownership changes affect the link itself, never its
referent. Hardlinked regular outputs detach before metadata changes, subject to
the existing platform metadata-preservation limits. A declared hard link needing
an owner/group different from its source uses the existing soft-link fallback;
this preserves independent ownership and verifiable link provenance.

### Elevated access (`sudo`)

Set `sudo: true` on an overlay or a rule to use elevated access to its managed
targets during mutating operations. Explicit `sudo: false` overrides inherited
elevation. Target reads and writes in those operations share one lazily started
sudo helper per invocation, including
elevated hooks (explicit command-hook sudo or package-manager builtin defaults).
Valid cached sudo credentials are reused according to
system sudo policy; Over does not collect passwords. `--no-prompt` uses sudo's
noninteractive mode, allowing cached/passwordless authorization and failing if
interaction is required. Read-only commands and dry runs inspect targets as the
invoking account and report failures for inaccessible targets. The explicit
`--sudo` option of `status`, `diff` and commands with `--dry-run` permits elevated
reads of sudo-managed targets through a read-only helper. Previews cannot mutate targets or execute hooks.
[Inferring an overlay](../usage/selection.md#protected-targets) reads targets as
the invoking account unless the command is given `--sudo`.

Git, rendering, secrets resolution, source updates, and XDG state/artifacts retain
the invoking account. Declared Git provisioning cannot use sudo. Newly created
implicit parents are subject to the creating process's effective umask, which sudo
policy can affect. A leaf's permissions do not determine whether its parents are
traversable, and existing implicit parents are not assigned the leaf's ownership.
See [File permissions](overlay.md#file-permissions) for how this affects read-only
inspection. Whole-directory symlinks reject child policies they cannot represent.
Elevation and owner/group policy require Unix.

## Rules

Each `rules` entry requires `path` and at least one non-null assignment among
`target`, `mode`, `permissions`, `sudo`, `template`, and `strip_extension`.

| Attribute | Scope | Type | Default / requirement | Purpose |
| --- | --- | --- | --- | --- |
| `rules[].path` | Both | String | Required | Literal source prefix or glob, relative to the declaring descriptor. |
| `rules[].template` | Both | Boolean | `false` | Render selected file paths and contents using MiniJinja. |
| `rules[].strip_extension` | Both | Boolean | `false` | Remove the final source filename extension independently of rendering. |
| `rules[].target` | Both | String | No assignment | Templated destination prefix replacing the matched literal source prefix. |
| `rules[].mode` | Both | Materialization mode | No assignment | Assign `symlink`, `symlink-directory`, or `checkout`. |
| `rules[].permissions` | Both | Octal string or permissions object | No assignment | Assign mode, owner, and group independently. |
| `rules[].sudo` | Both | Boolean | Inherit | Explicitly enable or disable elevated target access. |

Selectors and targets must not be empty or whitespace-only. `.` selectors are
forbidden; set overlay-wide baselines directly. Globs may assign mode and
permissions, but **target assignments require literal selectors**. `*` does not
cross path separators. Literal selectors match whole path components: `config`
matches `config/editor`, not `config-old`.

```yaml
target: "~"
mode: symlink
rules:
  - path: config
    target: ~/.config/editor
  - path: config/private
    permissions: "0600"
  - path: scripts
    mode: checkout
```

All matching rules apply in declaration order against the original source path.
The last assignment wins independently for each attribute; a later broad rule
can override an earlier specific one. Redirected destinations do not feed into
later selectors. Top-level `target` supplies fallback routing without resetting
inherited target rules. See [Overlay Rules](overlay.md#overlay-rules).

## Git repositories (`git`)

`git` accepts three forms in **Both** descriptor scopes:

```yaml
# One repository at placement ".":
git: https://github.com/tmux-plugins/tpm.git
```

```yaml
# A detailed repository at placement ".":
git:
  url: https://github.com/tmux-plugins/tpm.git
  branch: master
```

```yaml
# Placement paths mapped to URL strings or detailed objects:
git:
  .tmux/plugins/tpm: https://github.com/tmux-plugins/tpm.git
  projects/example:
    url: https://github.com/your-org/project.git
    branch: main
```

Placement paths and relative local clone sources retain their declaring scope.
Placement paths participate in target routing. Inherited root declarations are
not replicated relative to every overlay; declarations outside the selected
overlay's source subtree may be filtered out. A top-level `url` key selects the
detailed-repository form, so do not use `url` as a placement-map key.

### Repository attributes

These fields belong to a detailed repository object, either directly under
`git` or under a placement key such as `git.projects/example`.

| Attribute | Scope | Type | Default / requirement | Purpose |
| --- | --- | --- | --- | --- |
| `url` | Both | String | Required | Repository clone source. |
| `branch` | Both | String | None | Branch selected at clone time. |
| `tag` | Both | String | None | Tag checked out for a non-bare repository. |
| `rev` | Both | String | None | Revision checked out detached for a non-bare repository. |
| `recurse_submodules` | Both | Boolean | `false` | Recursively initialize submodules in a fresh non-bare clone. |
| `worktree` | Both | Boolean | `true` if `worktrees` is present; otherwise `false` | Enable bare/worktree provisioning and automatic default-branch worktree creation. |
| `per_worktree_config` | Both | Boolean | Effective `worktree` value | Enable Git worktree configuration. |
| `worktrees` | Both | Mapping | None | Worktree names mapped to branch strings or [worktree objects](#named-worktrees). |
| `remotes` | Both | Mapping | No extra remotes | Remote names mapped to [remote objects](#remotes). |
| `config` | Both | Git configuration mapping | No entries | Shared repository configuration. |
| `config_ignore` | Both | List of Git key globs | `[]` | [Unmanaged settings](#git-configuration-selection-policy) omitted from import and diff. |
| `worktree_config` | Both | Git configuration mapping | No entries | Repository's own worktree-level configuration when `per_worktree_config` is enabled. |

Choose only one of `branch`, `tag`, and `rev`; lint rejects combinations. Bare/
worktree provisioning ignores `tag` and `rev`, with lint warnings. A present
`worktrees` map, even an empty one, enables bare/worktree provisioning:
`worktree: false` then suppresses the automatic default worktree rather than
disabling provisioning. It also changes the default of `per_worktree_config`.

Apply reapplies remotes, configuration, and worktree provisioning to existing
repositories. A remote URL that differs from the declared one is replaced only
when you accept it or pass `--force` (see
[a remote URL that differs](../commands/apply.md#a-remote-url-that-differs)).
A worktree destination must match a valid registration in the
declared repository; an unrelated existing path or stale registration is reported
as broken and must be resolved before apply can provision it. `branch` is a
clone-time choice, not a branch-switching policy for existing clones.
`recurse_submodules` applies only when creating a fresh non-bare
clone; it does not update existing repositories or initialize submodules in
bare/worktree mode. Manage existing repositories with ordinary Git;
[`over sync`](../commands/sync.md#declared-git-repositories) clones the missing ones and
applies declared settings, but never fetches, merges or pushes.
See [Git declarations](overlay.md#git-declarations) for worktree layout.

Apply makes each declared worktree branch, including the automatic default one,
track `origin/<branch>` when that remote-tracking branch exists. A branch that
already has `branch.<name>.remote` or `branch.<name>.merge` set, by you or by
`config`, is left unchanged.

### Named worktrees

Worktree names must be single directory names, without separators, traversal,
or reserved `.git` names. Branch names are independent and may contain `/`.
Automatic worktrees use the default branch as their directory name; for a
default branch containing `/`, disable automatic creation with `worktree: false`
and declare a named worktree instead. Existing aliases must stay inside the
repository's managed directories.

Each repository's `worktrees` maps a worktree name to a branch string or an
object with these attributes:

| Attribute | Scope | Type | Default / requirement | Purpose |
| --- | --- | --- | --- | --- |
| `worktrees.<name>.branch` | Both | String | Required | Branch for the named worktree. |
| `worktrees.<name>.config` | Both | Git configuration mapping | No entries | Configuration written to that worktree's `config.worktree`. |

```yaml
git:
  url: https://github.com/your-org/project.git
  worktrees:
    review: main
    development:
      branch: develop
      config:
        user.email: dev@example.com
```

### Remotes

Each repository's `remotes` maps a remote name to an object, or to a URL string
when the URL is the only setting. `other: git@github.com:other/repo.git` is
equivalent to `other: {url: git@github.com:other/repo.git}`.

| Attribute | Scope | Type | Default / requirement | Purpose |
| --- | --- | --- | --- | --- |
| `remotes.<name>.url` | Both | String | Required | Remote URL. |
| `remotes.<name>.fetch` | Both | String | No custom value | Fetch refspec. |
| `remotes.<name>.push` | Both | String | No custom value | Push refspec. |
| `remotes.<name>.tagopt` | Both | String | No custom value | Git tag option, for example `--tags` or `--no-tags`. |
| `remotes.<name>.<option>` | Both | String | No custom value | Additional remote options; this namespace is open. |

Additional options are written directly in the remote object; there is no
`extras` wrapper.

### Git configuration mappings

Repository `config`, repository `worktree_config`, and named-worktree `config`
all accept arbitrary Git option names in **Both** descriptor scopes. Mix dotted
keys with nested sections, up to three key levels deep. Leaf values must be
strings or nonempty ordered lists of strings; quote booleans and numbers.
Lists replace all occurrences of the key and preserve duplicate values and order.
Scalar expectations retain Git's last-value semantics. There is no `entries` wrapper.

```yaml
git:
  url: https://github.com/your-org/project.git
  config:
    fetch.prune: "true"
    user:
      email: dev@example.com
    remote:
      origin:
        prune: "true"
```

### Git configuration selection policy

`git_config.ignore` is an overlay-wide list of Git key globs. Each detailed
repository entry also accepts `config_ignore`, a list scoped to that repository.
Both are valid in root and overlay descriptors, default to empty lists, and
accumulate through inheritance. These rules omit unmanaged settings from
[`over git config add` and `diff`](../commands/over-git-config.md); they do not
affect `apply` or hide managed settings. CLI `--no-ignore` bypasses persistent
exclusions, while repeatable `--exclude PATTERN` adds invocation-local exclusions.

## Lifecycle hooks (`hooks`)

Every event contains a **list** of command strings, command objects, or builtin
objects. Builtins are accepted in every event, following the same dispatch rules. Omitted
events and empty lists do nothing. Availability below describes execution:
child `post-clone`, `post-init`, and `post-install` declarations are accepted but ignored.

| Attribute | Scope | Type | Default | Execution |
| --- | --- | --- | --- | --- |
| `hooks.post-clone` | Root | List of hooks | `[]` | After a fresh unlocked init clone, before child discovery. |
| `hooks.post-init` | Root | List of hooks | `[]` | After successful unlocked init, following any post-clone hooks. |
| `hooks.install` | Both | List of hooks | `[]` | Root: once before deployment. Overlay: after all overlays reconcile, including Git provisioning and Git-exclude reconciliation. Only with `--install` or `-i`, in `over apply` and `over sync`. |
| `hooks.post-apply` | Both | List of hooks | `[]` | After successful reconciliation and any overlay install hooks; root first, then overlays dependency-first. In `over sync`, only for overlays it applies for the first time, without the root hooks. |
| `hooks.post-install` | Root | List of hooks | `[]` | Once after all overlays and post-apply hooks succeed, only with `--install` or `-i`. |
| `hooks.pre-sync` | Both | List of hooks | `[]` | In `over sync`, after overlay selection and before any source pull; root first, then overlays dependency-first. |
| `hooks.post-sync` | Both | List of hooks | `[]` | In `over sync`, after local reconciliation succeeds and before any source push; root first, then overlays dependency-first. |

During apply and sync, `allowOverlays` exposes the deduplicated operational overlay objects
and their local `data` in dependency-first application order, including transitive
dependencies unless `--no-uses` is set. Both root install phases share this snapshot.

An encrypted checkout can initialize successfully while locked, skipping both
bootstrap events. Unlock and rerun init to execute post-init hooks; skipped
post-clone hooks need explicit recovery on an existing checkout. See
[`over init`](../commands/init.md).

### Hook attributes

String entries are shorthand for an object with only `command`. Each object must
select exactly one variant: `command` or `builtin`; combining them is an error.
Object fields are available in both descriptor scopes, subject to their event's scope.

| Attribute | Scope | Type | Default / requirement | Purpose |
| --- | --- | --- | --- | --- |
| `command` | Both | String | Required for command hooks; forbidden with `builtin` | Nonempty shell command; templated before execution through `sh -c`. |
| `builtin` | Both | Builtin name below | Required for builtin hooks; forbidden with `command` | Explicitly select a package manager; no automatic manager selection. |
| `packages` | Both | List or complete typed expression | `[]`; builtins only | String operands; Flatpak also accepts objects with `ref`, optional `remote` and `scope`. |
| `taps`, `casks` | Both | String list or complete typed expression | `[]`; Homebrew only | Additional tap and cask operands. |
| `remotes` | Both | Object list or complete typed expression | `[]`; Flatpak only | Remote declarations with required `name` and HTTP(S) `url`. |
| `scope` | Both | `user`, `system`, or complete typed expression | `user`; Flatpak only | Default installation scope; a package object's `scope` overrides it. |
| `options` | Both | Manager-specific boolean object | Manager defaults below; builtins except Flatpak | Named native flags; not free-form arguments. |
| `sudo` | Both | Boolean | Command hooks: `false`; builtins: manager default below | Override hook elevation through the invocation's shared sudo helper. |
| `env` | Both | Mapping of names to strings | No overrides | Additional process environment; values are templated, names are literal. |
| `cwd` | Both | String | Repository source root for root hooks; owning overlay source root for child hooks | Templated working directory; explicit relative paths are repository-root-relative. |
| `when` | Both | String | Always run | Bare MiniJinja condition expression, without `{{ }}`. |

```yaml
hooks:
  install:
    - builtin: apt
      packages: "{{ data.debian }}"
      options:
        assume_yes: true
      when: machine.distro in ["debian", "ubuntu"]
    - command: ./scripts/install-tools
      when: machine.os == "linux"
  post-apply:
    - command: ./scripts/report
      cwd: "{{ paths.over }}"
      env:
        DEPLOYMENT_HOST: "{{ machine.hostname }}"
```

See [Template context](template-context.md) for all objects, attributes, filters,
and functions available to these expressions.

Most builtin lists accept literal string arrays or a single complete typed expression
that produces a string list. Flatpak's package list also accepts structured entries,
and its remote list contains objects. Strings within literal arrays are not templated.
Order and duplicates are preserved; strings are never split or interpreted as shell
code. Omitted lists are empty; null is invalid. Empty/whitespace-only operands,
NUL bytes, and leading hyphens are rejected. An empty plan starts no process,
renders no `env`/`cwd`, and requests no sudo authorization. See
[typed templates](overlay.md#typed-template-values) and
[builtin list rules and Homebrew phases](../install-config.md#package-manager-builtins).

| Builtin | Compatible OS | Default sudo | Boolean `options` |
| --- | --- | --- | --- |
| `apt` | Linux | `true` | `assume_yes`, `no_install_recommends` |
| `homebrew` | Linux, macOS | `false` | `force` |
| `flatpak` | Linux | `false` | None |
| `pacman` | Linux | `true` | `needed`, `no_confirm` |
| `paru` | Linux | `false` | `needed`, `skip_review`, `pgp_fetch`, `no_confirm` |
| `yay` | Linux | `false` | `needed`, `no_confirm` |
| `dnf` | Linux | `true` | `assume_yes` |
| `apk` | Linux | `true` | `no_cache` |
| `winget` | Windows | `false` | `silent`, `accept_package_agreements`, `accept_source_agreements` |

`needed` defaults to true; every other option defaults to false. False omits the
native flag, leaving manager configuration in effect. Homebrew `force` affects
installs, not taps. Managers must already be on PATH. After `when`, incompatible
builtins are skipped before resolving lists or execution fields. Linux compatibility
does not select a distribution; use `when` for distro policy. Over's force and
`--no-prompt` flags do not enable manager confirmation suppression or agreement acceptance.

Flatpak configures declared remotes in its default scope and every effective package
scope before installing packages. String packages are shorthand for `{ref: ...}`;
objects may additionally specify `remote` and `scope`. HTTP(S) ref URLs use their
descriptor's source and cannot also select a remote. Existing installations are
preserved without implicit updates or scope changes. System scope alone does not
enable hook-wide sudo. See [Flatpak configuration and YAML/TOML examples](../install-config.md#flatpak)
for explicit `data.flatpak` bindings, URL idempotence, and authorization behavior.

Command-hook commands must not be whitespace-only. Commands, environment values, `cwd`, and
`when` must contain no NUL bytes. Optional `cwd` and `when` must be strings when
present, not nulls. Rendered `cwd` must name an enterable directory; no shell or
tilde expansion occurs. Environment names must be nonempty and contain neither
`=` nor NUL. The following names are reserved, case-insensitively:

- `OVER_HOOK_ACTIVE`
- `OVER_HOOK_EVENT`
- `OVER_REPOSITORY_ROOT`
- `OVER_TARGET_ROOT`
- `OVER_OVERLAY_NAME`
- `OVER_OVERLAY_ROOT`
- `OVER_OVERLAY_TARGET`

Conditions run first. Boolean true or a nonempty string runs the hook; false,
none, or an empty string skips it. The string `"false"` runs it. Numbers,
collections, undefined results, and expression errors fail. Skipped hooks do
not render execution fields.

Hooks never inherit. During sync, `pre-sync` hooks run after selection and before the
source pull, and `post-sync` hooks run after local reconciliation and before the push;
see [`over sync`](../commands/sync.md#hooks). During apply, root install hooks precede deployment; overlay
install hooks follow reconciliation. Root post-apply hooks then run before overlay
post-apply hooks, and root post-install hooks run last. Participating overlays run
dependency-first in `uses` order; shared dependencies run once. Metadata-only
participation, dry runs, and read-only commands do not execute hooks. Each
command hook runs in a separate shell; template substitution is not shell escaping.
Builtins construct native argument lists, preserving package boundaries.
Failures stop later hooks without undoing completed effects.
Overlay/rule `sudo` does not affect hooks. Command hooks default to unprivileged;
builtins use their manager defaults above. Explicit hook `sudo` overrides either
default. Elevation requires Unix and does not request Windows administrator access.
Elevated commands use sudo's environment, HOME, and PATH, plus explicit hook
`env` and authoritative lifecycle variables. Rendering and condition evaluation
remain unprivileged. Working directories and interactive standard streams are
preserved; `--no-prompt` governs authentication, not the hook program's own input.
See [Lifecycle hooks](root.md#lifecycle-hooks) for context, secrets, environment,
ordering, and retry behavior, and [Install hooks](../install-config.md) for examples.

## Sidecar configuration

Sidecars are separate files, **not attributes in root or overlay descriptors**.
Their fields do not inherit through descriptor tables, and sidecars themselves
are not deployed.

### Link sidecars

`<name>.link.toml`, `<name>.link.yaml`, or `<name>.link.yml`:

| Attribute | Scope | Type | Default / requirement | Purpose |
| --- | --- | --- | --- | --- |
| `target` | Link sidecar only | String | Required | Templated link referent, not link placement. Relative paths use the owning overlay root. |
| `type` | Link sidecar only | `soft` or `hard` | `soft` | Link type; directory hard links and failed file hard links fall back to soft links. |

The sidecar stem determines placement, subject to target rules.
See [Link sidecars](overlay.md#link-sidecars).

### Partial-file sidecars

`<name>.partial.toml`, `<name>.partial.yaml`, or `<name>.partial.yml`:

| Attribute | Scope | Type | Default / requirement | Purpose |
| --- | --- | --- | --- | --- |
| `target` | Partial sidecar only | String | Required | Templated destination path; relative paths use the owning overlay root. |
| `content` | Partial sidecar only | String | Required | Literal managed block content; never templated. |
| `marker` | Partial sidecar only | String | Sidecar stem | Identifier distinguishing managed blocks in one destination file. |

Empty targets or content are skipped with warnings. Markers use fixed `#`
comments, so destinations must support that syntax. See
[Partial files](overlay.md#partial-files) for newline and conflict handling.

For Git-ignore-style exclusions, use a separate
[`.overignore` file](overlay.md#ignoring-files-with-overignore); there is no
`ignore` descriptor attribute.

## Validation and unsupported attributes

Editor schemas reject unknown attributes in closed configuration objects.
At runtime, Over warns and ignores unknown attributes; invalid recognized
values and missing required fields remain errors. `data`, `host`, Git option names,
additional remote options, and hook environment names are intentionally open
namespaces with the value types described above. Schemas do not replace
[`over lint`](../commands/lint.md) or runtime validation.

Structured `permissions` and `rules[].permissions` objects are strict at runtime:
only `mode`, `owner`, and `group` are accepted. Unknown fields in these objects
are errors rather than ignored warnings. The `git_config` object is also strict:
only `ignore` is accepted. So are Flatpak package and remote entries in builtin hooks.

Runtime fields such as overlay name, source root, scopes, and assignment origins
are not descriptor attributes.
