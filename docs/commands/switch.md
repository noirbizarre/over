# `over switch`

Try a change to some overlays on a Git branch while your other
[virtual checkouts](../adr/022-virtual-checkout-materialization.md) stay where they
are. `over switch` sets the source branch an overlay tracks, then synchronizes it
as [`over sync`](sync.md) does.

```text
Usage: over switch [OPTIONS] [BRANCH_OR_OVERLAY]...

Arguments:
  [BRANCH_OR_OVERLAY]...  The branch to track, then the overlays to switch (defaults to the current one); with --create, overlays only

Options:
  -c, --create <BRANCH>  Create BRANCH from the branch the current overlay tracks, then switch to it
  -H, --home <HOME>      Configuration and overlays root [env: OVER_HOME=]
  -d, --debug            Toggle debug traces
  -r, --target <TARGET>  Set the target directory (defaults to ~) [env: OVER_TARGET=]
      --no-uses          Skip dependency operations, retaining dependency data
  -v, --verbose          Toggle verbose output
      --log-file <PATH>  Append operation diagnostics to a private file
      --color            Always use color
      --no-color         Never use color
      --no-prompt        Never prompt to commit local changes
      --sudo             Use sudo to read protected targets while inferring the overlay
  -h, --help             Print help
```

## Switching overlays

```sh
over switch feature/ssh-agent                     # the current overlay
over switch feature/config apps/ssh apps/git      # these two overlays only
over switch -c feature/experiment apps/ssh        # create the branch, then switch to it
over switch main apps/ssh                         # go back
```

- Without overlay names, `over switch` changes the
  [current overlay](../usage/selection.md). The host overlay is never used as a
  fallback, so name it to switch it.
- With overlay names, it changes exactly those overlays. The current overlay is
  not added.
- The source repository keeps its checked-out branch and its files.
- The choice takes precedence over `branch`. See
  [The branch an overlay tracks](branch.md#the-branch-an-overlay-tracks).
- The choice stays on this machine. To share the work, push the Git branch, then
  run `over switch` on the other machine.
- An overlay pulled in with `uses` keeps its own branch. Name it to switch it.

Before changing the branch of an overlay, `over switch` brings the commits waiting
on its [host branch](sync.md#the-host-branch) into the branch it is leaving. An
overlay whose commits cannot be brought in keeps its branch, and the other
overlays are switched.

Unstaged edits in the checkout are kept. A file that you edited and that also
differs on the new branch is reported as a
[conflict](sync.md#resolving-conflicts). The overlay already tracks the new branch,
so resolve the conflict and run `over sync`.

## Creating a branch while switching

With `-c`, the new branch starts from the branch the current overlay tracks, or
from the branch of the selected overlays when there is no current overlay in the
same source repository. The command is refused when the selected overlays track
different branches, because the start point would be ambiguous. Create the branch
with [`over branch -c`](branch.md), then run `over switch`.

## Refused switches

All names are checked first, so one refusal changes no overlay. An overlay whose
waiting commits cannot be brought in is the exception described above: the others
switch, and the command then exits with a failure.

- The branch does not exist in the source repository. Create a local branch from a
  remote one with `git branch <name> origin/<name>`.
- With `-c`, the branch already exists, or the overlays belong to different source
  repositories.
- The branch is a `host/` branch.
- An overlay is not checkout-materialized.
- An overlay's directory does not exist on the branch, because synchronizing would
  remove its files.
- An overlay has staged changes or unresolved conflicts.
- The repository uses [encryption](../usage/crypt.md), and the branch's Git
  attributes or encryption metadata differ from those of the checked-out branch.

## Working on a branch that is not checked out

These actions write the source files, which belong to the checked-out branch, so
they are refused for an overlay that tracks another branch:

- `over add --crypt`
- Absorbing a file during `over apply`

The overlay's descriptor and settings are read from the checked-out source files.
A change to `mode` or to mappings on another branch applies once that branch is
checked out.

The rules can also start to differ after the switch, for example when you commit a
new protection rule on the tracked branch. `over add`, `over mv` and `over commit`
then refuse to record changes until you check that branch out in the source
repository.
