<p align="center">
  <img src="docs/images/logo.svg" alt="Over">
</p>

<p align="center"><strong>A git-based file overlay manager (dotfiles as overlays)</strong></p>

<p align="center">
  <a href="https://github.com/noirbizarre/over/actions/workflows/ci.yaml">
    <img src="https://github.com/noirbizarre/over/actions/workflows/ci.yaml/badge.svg" alt="CI">
  </a>
  <a href="https://codecov.io/gh/noirbizarre/over">
    <img src="https://codecov.io/gh/noirbizarre/over/graph/badge.svg" alt="Codecov">
  </a>
  <img src="https://img.shields.io/github/v/release/noirbizarre/over" alt="Release">
  <a href="https://noirbizarre.github.io/over/">
    <img src="https://img.shields.io/badge/docs-noirbizarre.github.io-blue" alt="Documentation">
  </a>
  <img src="https://img.shields.io/github/license/noirbizarre/over" alt="License">
</p>

---

Over manages files as overlays: directories in a Git-backed source repository
whose contents are applied to target directories. It is particularly well-suited
for dotfiles. Compose reusable app overlays into host setups, inherit policy
through descriptors, and choose file symlinks, directory symlinks, editable
checkouts, or managed blocks to fit your workflow.

<p align="center">
  <img src="docs/images/demo.gif" alt="Over composing and applying dotfile overlays, then committing a local edit">
</p>

## Installation

### Homebrew (macOS/Linux)

```sh
brew install noirbizarre/tap/over
```

The formula provides macOS amd64/arm64 and Linux amd64 binaries. For Linux
arm64, use the glibc release artifact listed below.

### Arch Linux (AUR)

```sh
yay -S over-bin   # prebuilt binary
# or, to build from source:
yay -S over
```

### Download a binary

Download a binary for your platform from the
[latest release](https://github.com/noirbizarre/over/releases/latest).

`over` is not published to crates.io. Use a package-manager channel above or a
release download rather than `cargo install over` or `cargo binstall over`.

**Release artifacts:**

| Platform | Architectures | Runtime variant |
| --- | --- | --- |
| Linux | amd64 | glibc or musl |
| Linux | arm64 | glibc |
| macOS | amd64/arm64 (Intel and Apple Silicon) | native |
| Windows | amd64 | MSVC |

### Dev Containers

Add the Over Feature to your existing development image:

```json
{
    "image": "mcr.microsoft.com/devcontainers/base:bookworm",
    "remoteUser": "vscode",
    "mounts": [
        "source=${localEnv:HOME}/.dotfiles,target=/home/vscode/.dotfiles,type=bind,readonly"
    ],
    "features": {
        "ghcr.io/noirbizarre/features/over:0": {
            "overHome": "/home/vscode/.dotfiles",
            "readOnly": true,
            "overlay": "container/base,container/rust"
        }
    }
}
```

The Feature bundles its matching Over release; no custom Dockerfile is required.
See the [Dev Containers guide](docs/devcontainer.md) for read-only consumption,
persistent writable development, remote initialization, options and release pinning.

### Optional shell integration

Enable completions and current-shell helpers such as `over cd` by sourcing
`over setup <SHELL>` from your shell startup file:

```bash
# Bash: ~/.bashrc
eval "$(over setup bash)"
```

```zsh
# Zsh: ~/.zshrc, after completion initialization
autoload -Uz compinit && compinit
source <(over setup zsh)
```

Bash, Zsh, Fish, PowerShell, and Elvish are supported. See
[shell integration](docs/commands/completion.md#optional-shell-integration)
for exact startup snippets for every shell. Integration is optional: without it,
[`over cd`](docs/commands/cd.md) prints the resolved directory. A child process
cannot change its parent shell's working directory.

For completions alone, keep using `over completion <SHELL>` independently;
see [completion-only installation](docs/commands/completion.md#completion-only-installation).

## Quickstart

Follow [Getting started](https://noirbizarre.github.io/over/#getting-started)
to create and apply a complete first overlay in an isolated directory.

Already have an Over repository? Clone it, then apply an overlay it defines
(replace the URL and name with your own):

```sh
over init https://github.com/user/dotfiles.git
over apply hosts/my-machine --dry-run
over apply hosts/my-machine
```

`--home` or `OVER_HOME` selects the source repository (default `~/.dotfiles`).
`--target` (or `OVER_TARGET`) selects the destination meaning of `~` for commands
supporting it (default your home directory). Explicit flags override environment
variables. Existing `~/.over` repositories remain usable
through source overrides; they are not moved automatically.

A root `repository` setting can switch a clone's origin to a canonical remote
without requiring that remote for bootstrap. See [`over init`](docs/commands/init.md)
for local-source, confirmation, and retry behavior. Init does not apply files.

## Layout examples

Start flat or split reusable app overlays from host composition:

```text
~/.dotfiles/
├── over.toml
├── apps/
│   ├── git/
│   │   ├── over.toml
│   │   └── .gitconfig
│   └── editor/
│       ├── over.toml
│       └── .config/editor/settings.json
└── hosts/
    └── laptop/
        └── over.toml
```

The root descriptor can set `target = "~"` and
`host_overlay = "hosts/laptop"`; the host descriptor selects
`uses = ["apps/git", "apps/editor"]`. Each app inherits configuration from its
own ancestors. Composition includes independent trees, not a file override stack.

The host supplies machine context, not an implicit deployment target. Apply it
explicitly with `over apply hosts/laptop`, or set root `apply.default_to_host = true`
to opt into that fallback when no active context exists (disabled by default).
`sync` and `branch` share an independent `sync.default_to_host` opt-in, also disabled by default.

See [Examples](docs/examples.md) for complete descriptors, content, commands,
multi-destination mappings, and checkout staging. Supported destination fields
can use templates such as `{{ machine.hostname }}` and `{{ data.theme }}`;
file content and arbitrary configuration strings are not automatically templated.
Enable [file templates](docs/configuration/overlay.md#file-templates) explicitly
with `template: true` rules; `strip_extension: true` removes a chosen source suffix.

## Why Over?

Over brings files and Git repositories together as reusable workspace overlays.
Compose shared concerns into a workstation, choose links or virtual checkouts for
its files, and keep the setup in Git. One overlay is enough to start.

The [FAQ](docs/faq.md) explains the project's origins and core concepts, with a
[comparison of alternatives](docs/faq.md#alternatives) covering scope, integrations,
current capabilities, and trade-offs.

## Usage

```sh
over --help
```

The [command reference](docs/commands/index.md) groups setting up and selecting
overlays (`init`, `add`, `new`, `edit`, `list`, `cd`, `data`, `completion`), applying
and inspecting (`apply`, `lint`, `doctor`, `status`, `show`, `diff`, `unapply`),
reconciling editable checkouts (`sync`, `commit`, `restore`, `mv`, `log`, `branch`, `switch`), the `over git`
group, and encryption, access and secrets (`crypt`, `lock`, `unlock`, `user`, `key`,
`secret`). `ls` aliases `list`; `show` aliases `status`.

For editable checkouts, `over add` stages selected target snapshots and
`over commit` records staged changes on a local `host/<hostname>` branch, which `over sync` brings
into the source repository. `over git mount`,
`over git add`, `over git status`, and `over git config` integrate overlays with a host
Git repository;
see the [Git command group](docs/commands/git.md).

## Documentation

- [Getting started](https://noirbizarre.github.io/over/#getting-started)
- [FAQ](docs/faq.md): motivation, concepts, and alternatives
- [Examples](docs/examples.md)
- [Configuration](docs/configuration.md): separate root, overlay, materialization,
  and install-hook references
- [Usage and lifecycle](docs/usage/index.md)
- [Commands](docs/commands/index.md)
- [Architecture](docs/architecture/index.md), including the [decisions](docs/adr/README.md)

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT — see [LICENSE](LICENSE).
