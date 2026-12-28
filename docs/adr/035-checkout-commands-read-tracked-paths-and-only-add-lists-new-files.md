# ADR-035: Checkout commands read tracked paths, and only `over add` lists new files

## Status

Accepted. Amended by [ADR-040](040-virtual-checkout-staging-stays-out-of-the-source-index.md),
[ADR-041](041-over-commit-records-on-a-host-branch.md) and
[ADR-042](042-each-virtual-checkout-tracks-its-own-source-branch.md): staging lives in
a checkout index of its own, and each checkout reads its own tracked and host
branches, wherever the text below says `HEAD` or the source index.

## Context

A checkout is a directory that holds the overlay's files, and it can contain much
more. `~/Workspaces/opsmill` contains clones of other repositories, linked
worktrees and their `.venv` directories, while the overlay owns a few files
inside them (for example `infrahub/.config/mise.toml`).

`over status` read only tracked paths. `over sync`, `over diff`, `over commit` and
`over unapply` also listed every file in the checkout to find files the user had
added, then ran the source repository's Git clean filters on each file. A user
running `over sync workspaces/opsmill` observed:

- the command did not finish, because it read every file of every nested clone;
- Git printed line-ending warnings (`CRLF will be replaced by LF`) for files such
  as `infrahub/ai-pr-stirring/.venv/bin/activate.bat`, because the filters of the
  overlay's repository were applied to files of unrelated repositories;
- the overlay's own pending files were not checked out, because the command was
  stopped first.

`over status` also showed files that a later source commit had added as unstaged
deletions. It compared the target with the source index. The index already holds
the newer source content, while the target still holds the recorded base.

## Decision

### The tracked set

A checkout's tracked paths are the union of the paths in its recorded base commit,
the source repository's `HEAD` and the source index. Paths that `over add` admitted
without staging content (intent-to-add entries, and the leaves of a projected
checkout) are also tracked. Declared Git repositories stay separate configuration.

`status`, `sync`, `diff`, `commit` and `unapply` read only these paths. They never
list the checkout to look for other files.

### `over add` is the only command that lists files

`over add <directory>` lists untracked files below the paths the user names, because
the user asked it to. While listing it applies the overlay's `.overignore` rules and
the source repository's own ignore rules (`.gitignore` files and `.git/info/exclude`).
It does not apply the user-level global ignore file: that file hides personal files
such as `mise.toml`, which is what an overlay manages. A file named explicitly is
added even when an ignore rule matches it.

### A repository inside a checkout is the user's decision

A directory that contains `.git` is another repository. Its tracked files belong to
its history. The overlay can own the files that repository does not track (for
example `infrahub/.config/mise.toml`), and tracking those files is the main use of
the tool. This needs the repository to be a `git:` entry of the overlay, so that the
overlay's files inside it are a separate operation from the repository's own files.

`over add` never decides this for the user. In a terminal it asks:

1. which of the repositories it found to track, in one list, with repositories the
   overlay already tracks pre-checked;
2. for each tracked repository, which of its untracked files to add, with nothing
   pre-selected. The list is built from the repository's own ignore rules and
   excludes files the overlay already owns.

Unchecked repositories and their files are skipped. A repository that is not tracked
yet is mounted with the properties `over git mount` pre-selects, without a prompt per
repository. Without a terminal, or with `--dry-run`, nothing is asked and untracked
repositories are skipped with a message.

A repository the overlay declares is no longer a hole in that overlay's own checkout,
so files inside it can be owned, staged, committed and synchronized like any other.

### What the target is compared with for unstaged changes

For each tracked path the expected content is the recorded base entry, except where
the user staged a change (the index differs from `HEAD`) or where the target already
holds the source's newer content. A source commit the target has not received is
therefore not an unstaged change.

### Disposal checks keep a raw listing

Checks that decide whether a directory can be removed or replaced (`apply` migrating
a legacy directory, and the preflight of a tree change) still list the directory,
including ignored and unowned content. They do not enter a nested repository: the
directory counts as content that blocks removal, and its files are not read.

## Consequences

- `over sync` and `over status` read a number of files proportional to the tracked
  paths, not to the size of the checkout. No filter runs on files of other
  repositories.
- A new file is not reported by `status`, `diff` or `sync` until the user adds it
  with `over add`. A user who expected the old behavior will see nothing for that
  file. This is intended.
- `over diff` and `over status` no longer show source updates as local edits. Users
  who relied on that to see pending source changes use the `Behind` status and
  `over diff --staged`.
- Deployments recorded before projected checkouts (exclusive ownership of the whole
  target) lose automatic discovery too.
- A file inside a directory that an ignore rule hides is not offered by
  `over add <directory>`. The user names it explicitly to add it.
- Mounting from `over add` takes default properties. A user who wants others runs
  `over git mount` in the repository.

## Alternatives rejected

- **Skip only nested repositories and keep listing the rest.** It still reads
  every untracked file that is not inside a repository, and it keeps two
  definitions of what belongs to the overlay.
- **Honor `.gitignore` while listing in every command.** It reduces the cost but
  keeps the listing, and ignore rules do not describe which files an overlay owns.
- **Skip nested repositories and print a message.** This was the first version. It
  prevents a user from adding the files the tool exists to manage, so the decision
  moved to a question.
- **Mount every nested repository found.** It would turn every clone below a
  directory into overlay configuration, which is hard to undo, so the user picks.
- **Apply Git's status, including the user's global ignore file, to list files.**
  It hides the personal files (such as `mise.toml`) that the overlay is for.
