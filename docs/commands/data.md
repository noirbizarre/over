# `over data`

Export the same stable data context used by templates and hooks as JSON.

```text
Usage: over data [OPTIONS] [OVERLAY]

Arguments:
  [OVERLAY]  Select an overlay (infer active context, then host_overlay); emit local data, dependency overlays, and resolved host values

Options:
  -H, --home <HOME>      Configuration and overlays root [env: OVER_HOME=]
  -r, --target <TARGET>  Set the target directory (defaults to ~) [env: OVER_TARGET=]
  -d, --debug            Toggle debug traces
      --sudo             Use sudo to read protected targets while inferring the overlay
  -v, --verbose          Toggle verbose output
      --log-file <PATH>  Append operation diagnostics to a private file
      --color            Always use color
      --no-color         Never use color
  -h, --help             Print help
```

## Selection and Composition

Without `OVERLAY`, use [active contextual selection](../usage/selection.md), then the
configured `host_overlay`, including machine-based selection such as
`hosts/{{ machine.hostname }}`. Fail if neither supplies an overlay. An explicit
name selects that overlay. This active-before-host order matches status; unlike
status, data errors rather than inspecting all applied overlays when neither exists. The command never prompts or
implicitly selects all overlays.

The selected overlay determines `data` and the transitive `uses` namespace.
The configured host supplies only its own host overrides; its unrelated dependencies
are not traversed or included. A missing or malformed configured host remains an error
even with an explicit selection.

## Output and Scripting

Every successful invocation emits the same three-part envelope:

```json
{
  "data": {},
  "overlays": {},
  "host": {}
}
```

- `data`: the selected overlay's own declarations, with no inheritance or merging.
- `overlays`: only its transitive `uses` dependencies, with canonical paths presented
  as nested mappings: `apps/ssh` becomes `overlays.apps.ssh`. Terminal nodes expose
  `name`, `root`, `target`, and their own declared `data` and `host` mappings.
- `host`: a recursive merge of selected-local host defaults and the configured
  host's own overrides, with host values winning. Without a host, only local defaults
  apply. Maps merge; lists, scalars, and nested nulls replace, never concatenate.

See [data resolution](../configuration/overlay.md#resolution-and-precedence) for
examples, namespace collisions, bracket indexing, and migration guidance. Dependency
target attributes are resolved just as for templates; invalid target templates fail.
`--target`, or else `OVER_TARGET`, overrides the execution root used for `~` in those targets and for
contextual selection, matching deployment. Without it, the root is your home
directory. This does not expand or rewrite strings stored in `data`.

Stdout contains only JSON followed by a newline. Terminals receive indented
JSON that follows the [color rules](index.md#colors); pipes receive compact, uncolored JSON. Values retain their JSON types.
Diagnostics go to stderr. Selection, resolution, or serialization errors return a
nonzero exit status without a JSON payload.

```sh
# Inspect the contextual overlay, falling back to the configured host
over data

# Inspect one overlay's stable scope
over --home ~/.dotfiles data apps/ssh

# Query each namespace explicitly
over data apps/ssh | jq '.data.archlinux.packages'
over data | jq '.overlays.apps.ssh.data.archlinux.packages'
over data apps/ssh | jq -r '.host.ssh.agent'
```

Data strings remain literal. Only target/path definitions are rendered; metadata
values are not recursively templated. Filtering and package aggregation belong to
the consuming tools, not the generic data resolver.
