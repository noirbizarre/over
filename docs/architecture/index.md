# Architecture

You keep your files in a Git repository, group them into **overlays**, and run
`over` to make them appear where your tools expect them. These pages explain what
happens between a command and the files it reads and writes.

## How your files move between the source repository and the target

```mermaid
flowchart LR
    remote[("Git remote")]

    subgraph source["Source repository (OVER_HOME)"]
        files["Descriptors and<br/>overlay files"]
        history[("Git history")]
    end

    subgraph target["Target (~ by default)"]
        deployed["Links, checkout files,<br/>managed blocks"]
        repos["Declared Git<br/>repositories"]
    end

    remote <-->|"over sync --pull, --push"| history
    files -->|"over apply"| deployed
    files -->|"over apply"| repos
    deployed -->|"over add, over commit<br/>(checkout files)"| history
    history -->|"over sync"| files
```

## Terms used in these pages

| Term | Meaning |
| --- | --- |
| Source repository | The Git repository that holds your overlays, `~/.dotfiles` by default |
| Overlay | A directory of the source repository whose files are applied together |
| Descriptor | An `over.toml`, `over.yaml` or `over.yml` file that configures a repository or an overlay |
| Target | The directory an overlay's files are applied to, your home directory by default |
| Materialization | How a source file appears at the target: link, checkout file or managed block |

The [configuration reference](../configuration.md) describes every descriptor
field. An overlay is a directory, not a repository of its own
([ADR-002](../adr/002-overlay-is-a-directory-not-a-repository.md)).

## What you want to do, and where it is explained

| You want to | Commands | Page |
| --- | --- | --- |
| Deploy overlays, inspect them or remove them | `apply`, `status`, `diff`, `unapply` | [Applying an overlay](apply.md) |
| Edit deployed files and record the changes | `add`, `commit`, `sync`, `restore` | [Editable checkouts](checkouts.md) |
| Keep files and values encrypted in Git | `crypt`, `unlock`, `lock`, `secret` | [Encryption and secrets](encryption.md) |
| Change the code of `over` | | [Components](components.md) |
| Know why `over` behaves this way | | [Decisions](../adr/README.md) |
