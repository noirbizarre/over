# Template context

Over uses MiniJinja templates for destination paths, enabled file templates, and
hook execution fields. This page catalogs the available objects, attributes,
filters, and functions. Examples use a fictitious Ubuntu machine belonging to
`alice`, a source repository at `/home/alice/.dotfiles`, and an overlay named
`apps/editor`.

```jinja
{{ machine.distro }}                 {# ubuntu #}
{{ machine.distro_name }}            {# Ubuntu #}
{{ paths.over }}/scripts/install     {# /home/alice/.dotfiles/scripts/install #}
{{ data.theme | default('dark') }}   {# dark when theme is absent #}
```

## Rendering scopes

| Surface | Available context and evaluation |
| --- | --- |
| Overlay targets, rule targets, sidecar destination paths | Shared objects below; `paths.target` is undefined while evaluating the base target itself. No `secret()`. |
| [Enabled file templates](overlay.md#file-templates) | Shared objects, bound to the owning overlay, for destination paths and UTF-8 content. No `secret()`. |
| Overlay hook `command`, `env` values, `cwd` | Shared objects bound to that participant, plus `secret()`. Textual templates render strings. |
| Hook `when` | Hook context, evaluated as a bare expression without `{{ }}`. |
| [Builtin hook inputs](../install-config.md#package-manager-builtins) accepting typed expressions | Hook context, producing native values rather than strings. For example, `packages: "{{ data.packages }}"`. Supported fields and types depend on the builtin. |
| Root apply and sync hooks, one distinct selected root | Selected overlay's context and resolved target. |
| Root apply and sync hooks, multiple distinct roots | `overlay` is null, `paths.target` is undefined, `data` is empty, `host` contains configured-host overrides, and `overlays` contains a union of roots and dependencies. |
| Init hooks | Machine, captured environment, repository, and available paths; no selected overlay, target, or child discovery. `data`, `host`, and `overlays` are empty. |
| [`host_overlay` selection](root.md#host-overlay-context) | Bootstrap context before selected metadata: `overlay` is null, `paths.target` is undefined, and `data`, `host`, and `overlays` are empty. |
| Secret/access commit messages | Only the [operation-specific inputs](#commit-message-contexts), with shared filters and globals; no shared objects or `secret()`. |

Other file bodies, partial content, and metadata strings remain literal.
Template-looking strings inside lists or mappings are not recursively rendered.
Library callers of `render_string` or `TypedValue::resolve` supply their own
context; these APIs do not automatically inject the objects below.

## Shared objects

### `machine`

Detected facts about the machine running Over. Distribution information comes
from `/etc/os-release`; unavailable values are **null**, not undefined.

| Attribute | Type | Example | Meaning |
| --- | --- | --- | --- |
| `os` | String | `"linux"` | Operating system identifier, such as `linux`, `macos`, or `windows` |
| `arch` | String | `"x86_64"` | Architecture identifier, such as `x86_64` or `aarch64` |
| `hostname` | String | `"laptop"` | Current hostname |
| `username` | String | `"alice"` | `USER`, then `USERNAME`, falling back to `"unknown"` |
| `distro` | String or null | `"ubuntu"` | Distribution ID (`ID`), suitable for conditions |
| `distro_name` | String or null | `"Ubuntu"` | Human-readable distribution name (`NAME`) |
| `distro_id` | String or null | `"ubuntu"` | **Deprecated** alias of `distro`; will be removed in a future release |

Use the canonical ID in new conditions:

```yaml
when: machine.os == "linux" and machine.distro in ["debian", "ubuntu"]
```

**Migration:** `machine.distro` previously contained the human-readable name.
Use `machine.distro_name` for that value. Existing `machine.distro_id`
expressions continue working, but should migrate to `machine.distro`.

### `env`

A mapping of Unicode process environment names to string values, captured when
the execution context is created. For example, `env.HOME` might be
`"/home/alice"`, and `env["XDG_CONFIG_HOME"]` might be
`"/home/alice/.config"`. Missing names are undefined. Hook `env` overrides do
not mutate this captured snapshot.

```jinja
{{ env.XDG_CONFIG_HOME | default(paths.home ~ '/.config') }}
```

### `paths`

| Attribute | Example | Availability and meaning |
| --- | --- | --- |
| `home` | `"/home/alice"` | Detected user home, independent of `--target`, `OVER_TARGET`, and `--home`; undefined if detection fails |
| `over` | `"/home/alice/.dotfiles"` | Source repository root; undefined for library contexts without a repository |
| `target` | `"/home/alice"` | Current overlay's resolved base destination; undefined before target binding, during init, host selection, and multi-root repository hooks |

All available values are absolute native path strings, normalized without
following symlinks or requiring existence. Non-UTF-8 paths fail rendering rather
than being converted lossily. Each overlay and its hooks see its own base target,
independent of rule targets. These paths use captured invocation inputs; a hook
working-directory change cannot reinterpret them.

Unlike `paths.home`, `~` in configured destinations follows the execution target
root (`--target`, then `OVER_TARGET`, otherwise home). See
[Path resolution](../configuration.md#path-resolution).

### `repository`

| Attribute | Type | Example |
| --- | --- | --- |
| `root` | Path string | `"/home/alice/.dotfiles"` |

Only `root` is exposed. Prefer `paths.over` when an absolute, normalized source
repository path is required.

### `data` and `host`

Both are mappings with user-defined attributes. For example:

```yaml
data:
  theme: dark
  packages: [git, neovim]
host:
  ssh:
    agent: 1password
```

- `data.theme` is `"dark"`; `data.packages` is `["git", "neovim"]`.
  `data` contains only the current overlay's local metadata, without ancestor or
  dependency merging.
- `host.ssh.agent` is `"1password"` unless overridden by the configured host
  overlay. Effective `host` recursively merges current local defaults with that
  host's own overrides. Scalars, lists, and nulls replace earlier values.

Missing keys are undefined; explicitly authored nulls remain null. Values are
not recursively templated. Use bracket access for keys that contain punctuation:
`data["editor.theme"]`.

### `overlays`

A namespace of explicit transitive dependencies, excluding the current overlay.
Slash-separated names become nested attributes: dependency `apps/ssh` is
`overlays.apps.ssh`. Prefix-only nodes contain children, without overlay facts.
Use brackets for names that are not identifiers, for example
`overlays.apps["ssh-agent"]`. The root overlay, if included, is `overlays[""]`.

Each actual dependency node exposes:

| Attribute | Type | Example | Meaning |
| --- | --- | --- | --- |
| `name` | String | `"apps/ssh"` | Canonical repository-relative identity |
| `root` | Path string | `"/home/alice/.dotfiles/apps/ssh"` | Source directory |
| `data` | Mapping | `{"packages": ["openssh-client"]}` | Dependency's local data |
| `host` | Mapping | `{"ssh": {"agent": "1password"}}` | Dependency's local host defaults |
| `target` | Path string, when bound | `"/home/alice"` | Resolved dependency destination; omitted before binding |

Nodes may also contain child dependency nodes. `name`, `root`, `data`, `host`,
and `target` are reserved attributes on actual overlay nodes; conflicting child
names fail validation. Dependencies are resolved before normal rendering; they
remain available as metadata with `--no-uses`.

### `overlay` and `allowOverlays`

`overlay` is the current full overlay object, or null when no overlay is bound.
It differs from a dependency node in `overlays`.

`allowOverlays` is a list of full overlay objects participating in the command. It is
dependency-first, follows selected-root and authored `uses` order, and includes
each participant once. With `--no-uses`, it contains selected overlays only.
It is populated after initial rendering preparation, before any file template or
hook runs. `apply`, `status`, `diff`, `sync` and `commit` fill it in the same way.
They derive it from the overlays selected for that rendering, so a template that
reads it renders differently when unrelated overlays are applied together and
later inspected one at a time. Contexts that do not populate participants expose
an empty list: it is not a discovery API.

Both full objects expose these attributes:

| Attribute | Type | Example |
| --- | --- | --- |
| `name` | String | `"apps/editor"` |
| `root` | Path string | `"/home/alice/.dotfiles/apps/editor"` |
| `description` | String or null | `"Editor configuration"` |
| `data` | Mapping | `{"theme": "dark", "packages": ["neovim"]}` |
| `host` | Mapping | `{"ssh": {"agent": "1password"}}` |
| `target` | String | `"~"` (configured target, not resolved destination) |
| `uses` | String list or null | `["apps/ssh"]` |
| `exclude` | String list or null | `["README.md"]` |
| `git` | Mapping or null | Path to [Git repository object](#git-repository-objects) |
| `mode` | String or null | `"symlink"`, `"symlink-directory"`, or `"checkout"` |
| `permissions` | Object or null | `{"mode": "644", "owner": "alice"}` |
| `sudo` | Boolean or null | `false` |
| `rules` | Object list or null | `[{"path": "*.jinja", "template": true, …}]` |

`data` and `host` are local declarations; use top-level `host` for effective
host defaults/overrides. Hooks and internal
policy/origin metadata are not serialized. Use `paths.target` for the current
resolved base destination or `overlays.apps.ssh.target` for a dependency's
resolved destination, rather than the configured `overlay.target` string.

#### Rule and permissions objects

Each `rules` entry exposes `path` (string) and nullable assignments:

| Attribute | Type | Example |
| --- | --- | --- |
| `path` | String | `"**/*.jinja"` |
| `mode` | String or null | `"checkout"` |
| `permissions` | Object or null | `{"mode": "600"}` |
| `sudo` | Boolean or null | `false` |
| `target` | String or null | `"~/.config/editor/config"` |
| `template` | Boolean or null | `true` |
| `strip_extension` | Boolean or null | `true` |

Permissions objects expose optional `mode` (an octal string such as `"644"`),
`owner`, and `group` (each a numeric ID or string name). Absent
components are omitted. See [File permissions](overlay.md#file-permissions)
for authored configuration syntax.

#### Git repository objects

`overlay.git["src/project"]` exposes the normalized repository object, even when
the descriptor used shorthand syntax:

| Attribute | Type | Example |
| --- | --- | --- |
| `url` | String | `"https://example.com/alice/project.git"` |
| `branch` | String or null | `"main"` |
| `tag` | String or null | `"v1.0"` |
| `rev` | String or null | A commit hash |
| `recurse_submodules` | Boolean | `false` |
| `worktree` | Boolean | `true` |
| `per_worktree_config` | Boolean | `true` |
| `worktrees` | Mapping or null | `{"dev": {"branch": "develop", "config": null}}` |
| `remotes` | Mapping or null | `{"upstream": {"url": "https://example.com/upstream/project.git", …}}` |
| `config` | Object or null | `{"entries": {"user.email": "alice@example.com"}}` |
| `worktree_config` | Object or null | `{"entries": {"core.sparseCheckout": "true"}}` |

Each `worktrees` entry has `branch` (string) and `config` (object or null).
Each `remotes` entry has `url` (string), nullable string attributes `fetch`,
`push`, and `tagopt`, and arbitrary extra string attributes flattened onto the
same object. Git configuration objects expose an `entries` mapping whose dotted
keys map to strings or string lists, regardless of authored nested syntax:
`overlay.git["src/project"].config.entries["user.email"]`.

### Execution attributes

The shared context also exposes these top-level execution values. These are
invocation state, rather than descriptor metadata.

| Attribute | Type | Example | Meaning |
| --- | --- | --- | --- |
| `dry_run` | Boolean | `false` | Preview changes |
| `debug` | Boolean | `false` | Debug tracing enabled |
| `verbose` | Boolean | `true` | Verbose output enabled |
| `force` | Boolean | `false` | Allow ordinary filesystem conflict replacement |
| `discard_checkout` | Boolean | `false` | Explicitly allow discarding protected checkout state |
| `no_prompt` | Boolean | `true` | Disable interactive prompts |
| `no_uses` | Boolean | `false` | Skip operational dependency application |
| `install` | Boolean | `true` | Run root and overlay install lifecycle hooks |
| `root` | Path string | `"/home/alice"` | Execution target root, not necessarily detected user home |
| `acquire_checkout_paths` | Boolean | `false` | A named or picked overlay permits added directories to acquire unowned shared-checkout files |

## Over filters

### `yesno`

`value | yesno` produces the string `"yes"` or `"no"` using Jinja truthiness:

```jinja
{{ true | yesno }}                         {# yes #}
{{ [] | yesno }}                           {# no #}
{{ 'false' | yesno }}                      {# yes: a nonempty string #}
{{ data.enabled | default(false) | yesno }}
```

False, none, numeric zero, empty strings, and empty collections produce `no`.
Undefined values fail unless explicitly defaulted.

### `flatten`

`sequence | flatten` removes exactly one sequence level, preserving order and
duplicates. Empty inner sequences contribute no items; strings, mappings, and
null items remain intact.

```jinja
{{ [[1, [2]], [], [3]] | flatten }} {# [1, [2], 3] #}
```

The outer input must be a sequence, including a range or sequence iterator, not
a string, mapping, or null. Undefined input/items fail. Apply the filter again
explicitly to flatten another level.

## Functions and utility objects

### `_.data.collect(key)`

Concatenates list-valued `data` contributions from `allowOverlays` in participant
order. It includes each actual participant once, respects `--no-uses`, and does
not include unrelated overlays or host defaults. With no participants it returns
an empty list.

```jinja
{{ _.data.collect('packages') | unique | list }}
```

For contributions `["git"]` and `["git", "neovim"]`, collection produces
`["git", "git", "neovim"]`; the explicit `unique | list` yields
`["git", "neovim"]`. Missing or null contributions are skipped; nonlists fail.
Only one list level is concatenated, preserving nested lists and null items.
The string key is literal: `"a.b"` selects a top-level key named `a.b`.

### `_.shell.quote(value)` and `_.shell.args(values)`

Quote one string as a POSIX `sh` argument, or quote each string in a sequence
and join with spaces. Use the result directly, without wrapping it in quotes:

```jinja
{{ _.shell.quote("a b") }}                  {# 'a b' #}
{{ _.shell.args(["git", "a package"]) }}    {# 'git' 'a package' #}
paru -S --needed -- {{ _.shell.args(_.data.collect('archlinux') | unique) }}
```

Empty strings remain empty arguments; an empty sequence produces an empty
string. Quotes, spaces, newlines, Unicode, and shell-special characters are
preserved literally. Arguments must be strings; nulls, nested collections,
undefined values, and strings containing NUL fail. The outer `args` input must
be a sequence, not a string or mapping. These helpers target POSIX shells, not
PowerShell or Windows command prompts. Use `--` where supported to prevent
arguments from being interpreted as options.

### `secret(expression)` — hooks only

Resolves a UTF-8 secret through the active repository's secret resolver:

```yaml
hooks:
  post-apply:
    - command: ./deploy --token "$TOKEN"
      env:
        TOKEN: "{{ secret('github-token') }}"
```

An ordered fallback, `secret("op://dev/github/token | github-token")`, tries
candidates in order. The pipe is inside the string, not a filter. Native names
use the repository's existing unlock session; lookup does not prompt to unlock.
Legacy Age stores can ask for the Age passphrase unless `--no-prompt` is set.
See [hook secret resolution](root.md#templates-and-conditions) for provider,
fallback, and error semantics. `secret()` is absent from ordinary path, file,
and commit-message environments. Hook programs control their own output;
injecting a secret into a hook does not redact that program's stdout/stderr.

## Built-in filters, globals, and tests

Over enables MiniJinja's default builtins. The following inventory reflects the
enabled features in the current dependency; optional `tojson` and `urlencode`
filters are not enabled. Full signatures and details are in the
[MiniJinja filter reference](https://docs.rs/minijinja/3.1.0/minijinja/filters/index.html).

| Category | Filters | Example |
| --- | --- | --- |
| Text | `lower`, `upper`, `title`, `capitalize`, `replace`, `trim`, `split`, `lines`, `indent`, `format` | `{{ 'Ubuntu' | lower }}` → `ubuntu` |
| Escaping | `safe`, `escape` (alias `e`) | `{{ '<' | escape }}` → `&lt;` |
| Defaults and conversion | `default` (alias `d`), `int`, `float`, `string`, `bool`, `list` | `{{ missing | default('fallback') }}` → `fallback` |
| Numbers | `round`, `abs`, `sum` | `{{ [-2, 3] | sum }}` → `1` |
| Sequence inspection | `length` (alias `count`), `first`, `last`, `min`, `max` | `{{ [1, 2] | last }}` → `2` |
| Sequence transformation | `reverse`, `sort`, `unique`, `join`, `batch`, `slice`, `chain`, `zip` | `{{ ['a', 'b'] | join(',') }}` → `a,b` |
| Selection and grouping | `select`, `reject`, `selectattr`, `rejectattr`, `map`, `groupby` | `{{ ['a', 'b'] | map('upper') | join(',') }}` → `A,B` |
| Objects and debugging | `attr`, `items`, `dictsort`, `pprint` | `{{ {'a': 1} | items | list }}` → key/value pairs |

Escaping filters perform HTML escaping, not shell quoting. Autoescaping is not
enabled for Over's string templates; use the explicit POSIX helpers for shell
arguments. Iterator-producing filters can be materialized with `list`.

Built-in global functions/objects:

| Name | Purpose | Example |
| --- | --- | --- |
| `range` | Integer sequence | `range(3)` → `0, 1, 2` when iterated |
| `dict` | Construct a mapping | `dict(theme='dark')` |
| `namespace` | Mutable namespace for values carried across loop scopes | `namespace(found=false)` |
| `debug` | Describe a template context without a shadowing `debug` variable | `debug()` in operation-specific commit messages; context may contain private values |

Over's shared context shadows the built-in `debug()` function with its boolean
execution flag `debug`. Calling `debug()` there fails; the function is available
in operation-specific commit messages or caller-supplied contexts without that
variable. See the [global reference](https://docs.rs/minijinja/3.1.0/minijinja/functions/index.html).

Tests are predicates used with `is`, for example `paths.target is defined` or
`machine.distro is none`. Available tests and aliases:

| Category | Tests |
| --- | --- |
| Availability/safety | `undefined`, `defined`, `none`, `safe`, `escaped` |
| Types | `boolean`, `number`, `integer` (alias `int`), `float`, `string`, `sequence`, `iterable`, `mapping` |
| Numbers | `odd`, `even`, `divisibleby` |
| Text | `startingwith`, `endingwith`, `lower`, `upper` |
| Identity and truth | `sameas`, `true`, `false` |
| Comparison | `eq` (aliases `equalto`, `==`), `ne` (`!=`), `lt` (`lessthan`, `<`), `le` (`<=`), `gt` (`greaterthan`, `>`), `ge` (`>=`), `in` |
| Engine capabilities | `filter`, `test` |

See the [test reference](https://docs.rs/minijinja/3.1.0/minijinja/tests/index.html)
and [language reference](https://docs.rs/minijinja/3.1.0/minijinja/syntax/index.html)
for operators, control flow, and built-in objects. Inside loops, `loop` exposes
`index`, `index0`, `revindex`, `revindex0`, `first`, `last`, `length`, `depth`,
`depth0`, `previtem`, `nextitem`, `cycle()`, and `changed()`.

## Undefined values and expression types

Over uses strict undefined behavior: unguarded unavailable inputs fail
evaluation rather than silently becoming empty paths or strings. Use
`paths.target is defined` or an explicit fallback:

```jinja
{{ paths.target | default(paths.home) }}
```

Null (`none` in expressions) is a defined value. For example, a missing
distribution is null, while an unavailable `paths.target` is undefined.
`default('fallback')` handles undefined values; its second argument, `true`,
also replaces false-like values such as null or an empty string.

Textual `{{ expression }}` templates produce strings, including for a single
expression. [Typed values](overlay.md#typed-template-values) are explicitly
opted-in fields that preserve native lists, booleans, and other supported types;
strings are never split into lists or parsed as JSON. Hook `when` instead takes
a bare expression: true or a nonempty string runs the hook, while false, none,
or an empty string skips it. The string `'false'` runs the hook. Numbers,
collections, undefined results, and errors fail condition evaluation.

## Commit-message contexts

Commit-message templates use operation-specific inputs instead of the shared
objects above. The shared filters and globals remain available, but `machine`,
`env`, `paths`, `overlay`, and `secret()` are not injected.

| Operation | Inputs | Example data |
| --- | --- | --- |
| Secret add/replace/remove | `name` | `"github-token"` |
| Secret rename | `old_name`, `new_name` | `"github-token"`, `"github-work-token"` |
| User enrollment / key addition | `user`, `keys`, `count`; also `key` when exactly one key is added | `"alice"`, `["laptop"]` (key names), `1`, `"laptop"` |
| User deletion / revocation | `user` | `"alice"` |
| Key detach / revocation | `user`, `key` | `"alice"`, `"laptop"` (key name) |
| Rotation / standalone migration | No named inputs | — |

For example, `"Add secret {{ name }}"` renders `"Add secret github-token"` for
a secret addition. Configure these messages in the
[root configuration](root.md) for [native secrets](../usage/secrets.md) and
[repository encryption/access management](../usage/crypt.md).
