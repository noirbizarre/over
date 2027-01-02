# `over branch`

List the branches of the source repository, or create one to use with
[`over switch`](switch.md). They are ordinary Git branches, so you can also create,
rename and delete them with Git.

```text
Usage: over branch [OPTIONS]

Options:
  -c, --create <BRANCH>  Create BRANCH from the branch the current overlay tracks, without switching to it
  -H, --home <HOME>      Configuration and overlays root [env: OVER_HOME=]
  -d, --debug            Toggle debug traces
  -r, --target <TARGET>  Set the target directory (defaults to ~) [env: OVER_TARGET=]
      --sudo             Use sudo to read protected targets while inferring the overlay
  -v, --verbose          Toggle verbose output
      --log-file <PATH>  Append operation diagnostics to a private file
      --color            Always use color
      --no-color         Never use color
  -h, --help             Print help
```

```sh
over branch                      # list, with * on the current overlay's branch
over branch -c feature/ssh-agent # create without switching
```

The list leaves out the `host/` branches that [`over commit`](commit.md) records
on.

`over branch -c` needs a [current overlay](../usage/selection.md), because the new
branch starts from the branch that overlay tracks. Commits still waiting on the
[host branch](sync.md#the-host-branch) are not in the new branch, and the command
says so. Run `over sync` first to include them.

With root `sync.default_to_host` enabled, `over branch` uses the host overlay when
the working directory belongs to none.

## The branch an overlay tracks

An overlay tracks the first of:

1. The branch chosen with `over switch`.
2. The nearest `branch` in the overlay's
   [descriptor cascade](../configuration/reference.md#inheritance-and-composition).
3. The remote's default branch (`origin/HEAD`), when a local branch of that name
   exists.
4. The branch checked out in the source repository.

A `branch` must exist as a local branch, and must hold the overlay's
directory. Otherwise commands that need the branch fail instead of using another
one, so that no checkout file is removed. Create a local branch from a remote one
with `git branch <name> origin/<name>`, or choose another with `over switch`.

```toml
branch = "develop"
```

Overlays can track different branches, and several can track the same one.

## The last commit

The last commit of a virtual checkout is the tip of the branch its overlay tracks.
While the [host branch](sync.md#the-host-branch) holds commits that `over sync`
has not yet brought into the tracked branch, it is the tip of the host branch
instead. `over status`, `over diff`, `over restore` and `over commit` all compare
with or build on this commit.
