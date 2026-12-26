# Components

This page is for contributors. It shows which part of the code handles each step
of a command.

`over` is one Rust crate with a library and a thin binary
([ADR-023](../adr/023-merge-git-over-into-over.md)).

## Layers of the code

```mermaid
flowchart TD
    binary["main.rs"] --> cli["cli/<br/>arguments, prompts, dispatch"]

    subgraph commands["Command behavior"]
        direction LR
        reconcile["plan/, unapply/"]
        inspect["status/, diff/, doctor/, lint/"]
        changes["stage/, commit/, sync/, restore/"]
    end

    subgraph model["Model"]
        direction LR
        overlays["overlays/<br/>descriptors, rules, mappings"]
        selection["selection/"]
        desired["desired/<br/>DesiredTree"]
    end

    subgraph effects["Effects on files and Git"]
        direction LR
        materialize["materialize/"]
        actions["actions/"]
        targetfs["target_fs/<br/>privileged targets"]
    end

    subgraph protection["Encryption"]
        direction LR
        crypt["crypt/"]
        secrets["secrets/"]
    end

    cli --> commands
    commands --> model
    commands --> effects
    effects --> protection
```

The arrows show the main direction of calls. Some modules below the command line
also call each other. The library does not depend on the command types of `cli/`.

## Modules

| Module | Role |
| --- | --- |
| [`cli/`][cli] | Command arguments, prompts and dispatch |
| [`overlays/`][overlays] | Overlay and repository model: discovery, rules, mappings, permissions |
| [`selection/`][selection] | Finds the overlay you mean from the current directory and paths |
| [`desired/`][desired] | Describes what the target should contain |
| [`plan/`][plan] | Compares the desired entries with the target |
| [`materialize/`][materialize] | Creates each kind of target entry |
| [`actions/`][actions] | Filesystem, link and Git operations |
| [`status/`][status] | Classifies the state of each entry |
| [`stage/`][stage], [`commit/`][commit], [`sync/`][sync] | Record and reconcile checkout changes |
| [`crypt/`][crypt], [`secrets/`][secrets] | Encryption filters, access and named secrets |
| [`git_config/`][git_config], [`git_exclude/`][git_exclude] | Git settings and exclusions that `over` maintains |
| [`hooks.rs`][hooks] | Lifecycle commands declared in descriptors |
| [`exec/`][exec] | Execution context and templating |
| [`xdg/`][xdg] | Local state and cache |

[actions]: https://github.com/noirbizarre/over/tree/main/src/actions
[cli]: https://github.com/noirbizarre/over/tree/main/src/cli
[commit]: https://github.com/noirbizarre/over/tree/main/src/commit
[crypt]: https://github.com/noirbizarre/over/tree/main/src/crypt
[desired]: https://github.com/noirbizarre/over/tree/main/src/desired
[exec]: https://github.com/noirbizarre/over/tree/main/src/exec
[git_config]: https://github.com/noirbizarre/over/tree/main/src/git_config
[git_exclude]: https://github.com/noirbizarre/over/tree/main/src/git_exclude
[hooks]: https://github.com/noirbizarre/over/blob/main/src/hooks.rs
[materialize]: https://github.com/noirbizarre/over/tree/main/src/materialize
[overlays]: https://github.com/noirbizarre/over/tree/main/src/overlays
[plan]: https://github.com/noirbizarre/over/tree/main/src/plan
[secrets]: https://github.com/noirbizarre/over/tree/main/src/secrets
[selection]: https://github.com/noirbizarre/over/tree/main/src/selection
[stage]: https://github.com/noirbizarre/over/tree/main/src/stage
[status]: https://github.com/noirbizarre/over/tree/main/src/status
[sync]: https://github.com/noirbizarre/over/tree/main/src/sync
[xdg]: https://github.com/noirbizarre/over/tree/main/src/xdg
