# Install hooks

Describe installation steps as lifecycle hooks, in the repository-root
descriptor or an overlay's own descriptor:

```yaml
hooks:
  install:
    - builtin: paru
      packages: [neovim]
      when: machine.os == "linux" and machine.distro == "arch"
    - builtin: homebrew
      packages: [neovim]
      when: machine.os == "macos"
    - command: mise install
      cwd: "{{ paths.home }}"
      env:
        EDITOR_HOST: "{{ machine.hostname }}"
```

Run them explicitly:

```sh
over apply hosts/laptop --install
```

On an overlay you already applied, `over sync --install` runs them too, for example after
you added a package.

Without `--install`, `over apply` and `over sync` never run or prepare install commands. `-i` is an alias
for `--install`; dry runs execute no hooks, even with the flag.

## Package-manager builtins

Use `builtin` instead of `command` to let Over construct package-manager commands.
Custom shell commands remain available in the same ordered list. Managers must
already be installed and available on PATH; Over does not bootstrap them.

| Builtin | Executable and operation | Compatible OS | Default sudo | Named options |
| --- | --- | --- | --- | --- |
| `apt` | `apt-get install` | Linux | true | `assume_yes`, `no_install_recommends` |
| `homebrew` | `brew tap`, `brew install` | Linux, macOS | false | `force` |
| `flatpak` | `flatpak remote-add`, `flatpak install` | Linux | false | None |
| `pacman` | `pacman -S` | Linux | true | `needed`, `no_confirm` |
| `paru` | `paru -S` | Linux | false | `needed`, `skip_review`, `pgp_fetch`, `no_confirm` |
| `yay` | `yay -S` | Linux | false | `needed`, `no_confirm` |
| `dnf` | `dnf install` | Linux | true | `assume_yes` |
| `apk` | `apk add` | Linux | true | `no_cache` |
| `winget` | `winget install --id ID --exact`, once per ID | Windows | false | `silent`, `accept_package_agreements`, `accept_source_agreements` |

Options are literal booleans under `options`. `needed` defaults to true; all
other options default to false. Enabled options add the corresponding native
flag: for example, Paru's `skip_review` and `pgp_fetch` add `--skipreview` and
`--pgpfetch`. False omits the flag and leaves the package manager's own
configuration in effect. Homebrew's `force` applies to installs, not taps.
Over's `--no-prompt` and force flags do not enable confirmation suppression,
silent installers, or agreement acceptance.

All builtins accept `packages`, `when`, `cwd`, `env`, and `sudo`. Explicit
`sudo: false` or `sudo: true` overrides the manager default. Elevation uses the
same invocation-scoped sudo session as protected-target operations. It requires
Unix; `sudo: true` does not request Windows administrator elevation.

Compatibility is a broad OS constraint, **not package-manager selection**.
After evaluating `when`, Over skips incompatible builtins without resolving
their lists or execution fields. Linux builtins are not restricted by distro;
use `when` to select the distributions you intend. APT and Homebrew can both run
on Linux in declaration order:

```yaml
hooks:
  install:
    - builtin: apt
      packages: [wl-clipboard]
      options:
        assume_yes: true
      when: machine.distro in ["debian", "ubuntu"]
    - builtin: homebrew
      packages: [neovim]
      when: machine.os == "linux"
```

Most builtin lists accept either literal string arrays or complete typed expressions such as
`packages: "{{ data.debian }}"`. An expression must produce a list of strings;
individual strings inside literal arrays are not templated. Over preserves
ordering and duplicates, passes each string as one argument, and never interprets
package names as shell code. Empty/whitespace-only operands, NUL bytes, and
leading-hyphen operands are invalid. Omitted lists default to empty; explicit
null is invalid. An empty hook plan starts no process, renders no `env`/`cwd`,
and requests no sudo authorization.

Homebrew also accepts `taps` and `casks` with the same list/expression forms:

```yaml
hooks:
  install:
    - builtin: homebrew
      taps: [sst/tap]
      packages: [sst/tap/opencode, jq]
      casks: [cursor]
      when: machine.os == "macos"
```

Each tap runs first, followed by one formula installation and one cask
installation, omitting empty phases. Tap-only and cask-only hooks are valid.
Qualified package identifiers are preserved without inferring additional tap
commands. An explicitly requested cask list on Linux is passed to Homebrew;
Over does not silently discard it.

Builtins are accepted in **every lifecycle event** and follow that event's
dispatch rules. For example, a builtin in `post-apply` runs on ordinary apply
without `--install`. Use `install` for opt-in installation.

## Flatpak

Use a single `flatpak` builtin for user and system installations. Store declarations
in `data.flatpak` and bind the hook fields explicitly, just as with Homebrew:

```yaml
data:
  flatpak:
    scope: user
    remotes:
      - name: flathub
        url: https://dl.flathub.org/repo/flathub.flatpakrepo
    packages:
      - org.mozilla.firefox
      - ref: org.gimp.GIMP
        remote: flathub
        scope: system
      - https://dl.flathub.org/repo/appstream/org.gnome.Calculator.flatpakref

hooks:
  install:
    - builtin: flatpak
      scope: "{{ data.flatpak.scope }}"
      remotes: "{{ data.flatpak.remotes }}"
      packages: "{{ data.flatpak.packages }}"
```

The equivalent TOML supports the same mixed string/object array:

```toml
[data.flatpak]
scope = "user"
remotes = [
  { name = "flathub", url = "https://dl.flathub.org/repo/flathub.flatpakrepo" },
]
packages = [
  "org.mozilla.firefox",
  { ref = "org.gimp.GIMP", remote = "flathub", scope = "system" },
  "https://dl.flathub.org/repo/appstream/org.gnome.Calculator.flatpakref",
]

[[hooks.install]]
builtin = "flatpak"
scope = "{{ data.flatpak.scope }}"
remotes = "{{ data.flatpak.remotes }}"
packages = "{{ data.flatpak.packages }}"
```

Metadata alone does not execute installation. Hook fields also accept literal
values; omit unused fields instead of binding a missing metadata key. Omitted
`remotes` and `packages` are empty lists; omitted `scope` is `user`. Whole-field
typed expressions must return the same native shapes as literals. Nested strings
inside entries are literal, not additional templates.

Each remote requires `name` and an HTTP(S) repository `url`. Flatpak recognizes
`.flatpakrepo` descriptors, including URLs with query strings; ordinary repository
URLs work too. Each package is either a string shorthand for `ref`, or an object
with required `ref` and optional `remote` and `scope`. Package refs accept IDs,
Flatpak refs such as `app/org.mozilla.firefox//stable`, and HTTP(S) reference-source
URLs. A URL ref cannot also specify `remote`: its descriptor supplies the source.
Unknown entry fields and invalid scope values are errors.

The hook's scope defaults to `user`; a package can override it with `user` or
`system`. Over configures declared remotes in the default scope and every scope
used by packages, before installing any packages. Identical remote declarations
are collapsed; conflicting URLs for the same remote name are rejected. An explicit
package remote can also name an already-configured remote in the effective scope.
Use separate declarations only when you want independent lifecycle conditions.

Remote setup uses `--if-not-exists`; an existing remote name keeps its configured
URL. Over does not replace existing origins, migrate packages between scopes,
update installed packages, or reinstall them. Flatpak may still fetch remote
descriptors on later runs. For URL packages, Over downloads the reference, checks
its exact kind/name/architecture/branch and repository in the effective scope,
then installs the downloaded descriptor only if missing. Descriptor downloads
have a 30-second timeout and a 1 MiB limit. Already-installed refs from another
repository are errors. An omitted descriptor branch uses Flatpak's `master`
default. Ambiguous descriptors and escaped identity fields are rejected.

Every remote/package operation explicitly selects `--user` or `--system`.
System scope uses Flatpak's normal authorization and does not elevate the whole
hook. As with other hooks, explicit `sudo: true` elevates all its operations;
user scope then refers to the elevated account's user installation. Flatpak's
normal confirmation prompts remain enabled, and a missing executable or failed
authorization stops the hook through the usual execution errors.

## Lifecycle and context

With `--install`, root `hooks.install` runs once after dependency/data/target
resolution and before any overlay deployment. After all participating overlays
finish reconciliation, including Git provisioning and Git-exclude updates,
overlays' own install hooks run in dependency-first `uses` order. Then root and
overlay post-apply hooks run in their existing order. Finally, root-only
`hooks.post-install` runs once, after every earlier phase succeeds.

Overlay install commands can use configuration deployed by the same invocation,
and post-apply hooks can use installed applications. Root install commands run
before that configuration exists; use root post-install for invocation-wide
finalization. Neither root install phase runs without `--install`.

Install hooks use the same [structured-hook features](configuration/root.md#lifecycle-hooks)
as other events: shorthand or templated `command`, `when`, `cwd`, and `env`.
Conditions run before execution fields render; a skipped hook neither resolves
execution-only secrets nor spawns a process. `machine.os` is `linux`, `macos`,
or `windows`; select Linux distributions with `machine.distro`. See
[Template context](configuration/template-context.md) for all objects, filters,
functions, and example attribute values.

`paths.home` is the actual user's home, `paths.over` the source repository root,
and `paths.target` the current overlay's effective destination. Use
`cwd: "{{ paths.target }}"` for work in deployed configuration. Root hooks see
the selected overlay only when one distinct root is selected. With multiple
distinct roots, `overlay` is null and root hooks have no `paths.target` or `OVER_OVERLAY_*`
variables; `OVER_TARGET_ROOT` remains available. Guard optional target access
with `paths.target is defined`. Each overlay hook sees its own target and the
local `data`, effective `host`, and explicit dependency `overlays`. Default cwd is the declaring overlay's source directory,
or the repository root for root hooks. Explicit relative cwd is repository-root-relative.

Hooks do not inherit through ancestor descriptors. Put shared steps in root
`hooks.install`, or compose an overlay that owns them through `uses`.
`--no-uses` includes only root and selected-overlay hooks. A diamond dependency
participates once; identical commands in different overlays still both run.
Initialization and inspection commands never run install hooks.
`over apply --read-only --install` still runs the requested hooks.

## Explicit package aggregation

An overlay's `data` contains its own complete package list, without automatic
aggregation. Hooks may explicitly read dependency lists through `overlays`.
For example, a hook consuming its own list:

```yaml
# apps/ssh/over.yaml
data:
  archlinux:
    packages: [openssh]
hooks:
  install:
    - command: "pacman -S --needed -- {{ _.shell.args(data.archlinux.packages) }}"
      sudo: true
      when: machine.distro == "arch"
```

Root hooks can inspect all actual participants through `allowOverlays`, an ordered
sequence of overlay objects ready before root install. It includes selected roots
and transitive dependencies once each in deterministic application order. Each
object exposes its own local `data`; no lists are automatically merged. With
`--no-uses`, only selected overlays appear. For example, users can pass overlay
metadata to their own script in one invocation:

```yaml
# Repository-root over.yaml
hooks:
  install:
    - command: ./scripts/prepare-overlays
      env:
        OVERLAY_ROLES: "{% for item in allowOverlays %}{{ item.data.role | default(item.name) }} {% endfor %}"
  post-install:
    - ./scripts/finalize-install
```

For a package list shared across actual participants, store a list directly in
each overlay's `data.archlinux` and collect it explicitly in a root hook:

```yaml
# apps/ssh/over.yaml
data:
  archlinux: [openssh]
```

```yaml
# Repository-root over.yaml
hooks:
  install:
    - builtin: paru
      packages: "{{ _.data.collect('archlinux') | unique(case_sensitive=true) | list }}"
      options:
        skip_review: true
        pgp_fetch: true
      when: machine.distro == "arch"
```

Collection preserves application order and duplicates; `unique` explicitly
deduplicates. Missing/null contributions are skipped, and other non-list values
are errors. Builtins preserve argument boundaries directly; custom commands can
use shell helpers for the same purpose. See
[template utilities](configuration/overlay.md#template-utilities) for details.

For host provisioning, select the host overlay whose `uses` lists all desired
overlays. A provisioning script can collect local packages from that host and
every dependency, add the effective host-specific list, and deduplicate explicitly:

```sh
over data | jq -r '
  def overlay_packages:
    if (.name? | type) == "string" then
      (.data.archlinux.packages // []),
      (del(.name, .root, .target, .data, .host)[] | overlay_packages)
    else .[] | overlay_packages end;
  [(.data.archlinux.packages // [])[],
   (.host.archlinux.packages // [])[],
   (.overlays | overlay_packages)[]]
  | unique | .[]
'
```

This prints a deduplicated package list for the provisioning layer to install.
Neither `data` nor the host deep merge aggregates package lists automatically.
See [data scopes and migration](configuration/overlay.md#resolution-and-precedence).

## Failures, retries, and trust

The first failing hook stops later hooks and fails apply. Root install failure
prevents overlay deployment. Deployment or overlay hook failure prevents root
post-install; post-install failure fails the overall command.
Diagnostics identify the event, scope, and command index without printing command
or rendered values. Completed file changes and command effects remain. Numeric
child exit status is preserved where representable; other failures return `1`.
Nested Over commands suppress further lifecycle dispatch.

Repeated `over apply --install`, including no-change applies and retries, may
execute every install command again. Over maintains no package identities,
implicit package deduplication, or persistent installation state. Builtins use
their documented options; package managers, commands, and scripts own actual
installation state and idempotency. Over's force/no-prompt
flags do not control child prompts, and child output is not redacted.

**Install hooks are arbitrary executable commands. Applying an untrusted
repository with `--install` executes repository-provided code.** Review commands
and scripts before running them. See [Safety and recovery](usage/safety.md).

## Migrate legacy installation configuration

The top-level `install` key and its package-manager/platform tables are removed.
Over ignores those declarations with an unknown-key warning, including in
inherited ancestor descriptors. Replace them with explicit
`hooks.install` builtins, commands, or scripts:

```yaml
# Replace an old install.apt package list with an explicit builtin.
hooks:
  install:
    - builtin: apt
      packages: [neovim]
      options:
        assume_yes: true
      when: machine.os == "linux" and machine.distro == "ubuntu"
```

Move per-overlay pre/post-install steps into the same ordered command list, or
use root install/post-install hooks for invocation-wide setup/finalization. Choose manager
flags, platform conditions, and cwd explicitly; Over no longer chooses a package
manager or merges package lists. Move formerly inherited steps to root hooks or
an explicitly composed overlay, since hook lists do not inherit.

Overlay installation follows deployment; root installation precedes it. Review
scripts that relied on the old order. See [ADR-027](adr/027-installation-is-an-opt-in-hook-event.md)
for the architecture decision replacing the dedicated engine.
