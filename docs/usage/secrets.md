# Native secrets

Over's native key-value store shares the repository key and persistent unlock
state used by [Git encryption](crypt.md). Standard [Age](https://age-encryption.org/)
identities or passphrases protect that repository key through per-key envelopes.

## Unlock once

Create an initial user/key with `over user add`, then use `over unlock` after
cloning or explicitly locking. Unlock persists a private repository key under
Git's common administrative directory; it survives terminal closure and reboot.
`over lock` restores clean protected Git-worktree files to ciphertext and removes
the local key, refusing unsafe local edits. Filters and secret commands do not
prompt for a second credential. See [key management](crypt.md#users-and-keys).

Without that local key, mutations and listing fail with unlock guidance. Native
`secret get` can instead acquire an invocation-only key without persisting an
unlock; see [one-shot reads](../commands/secret.md#one-shot-reads). Provider
resolution treats a locked native store as a session-unavailable candidate;
corrupt ciphertext remains a fatal error. Plaintext values are never cached.

## Named secrets

Use [`over secret`](../commands/secret.md) for command syntax and output contracts.
The examples below explain how to use the native store in workflows.

The store belongs to the repository selected by `--home` / `OVER_HOME`, with
`~/.dotfiles` as the default. It does not depend on the selected overlay, the
current Git repository, or the target `--target`. The repository directory must
already exist.

Each binary-safe value has its own versionable ciphertext file:

```text
.over/
  secrets/
    github-token
    database-password
```

Repository-root `.over` is reserved administration: overlay discovery and
materialization always exclude it, even if `.overignore` negations select it.
Each mutation automatically commits only its entry and required initial encryption
metadata, preserving unrelated staged work. Entries remain encrypted in unlocked
working trees. New entries encrypt the value bytes directly, without a JSON or
Base64 wrapper. The ciphertext header carries the format version; separate
authenticated context binds the exact secret name to the value. Moving or
swapping raw ciphertext between names fails authentication; `over secret rename`
authenticates and re-encrypts the value under its new name. Secret commands and the
path-aware Git diff driver decrypt in memory. Independent secret
changes touch independent Git paths and can merge without an aggregate-file conflict.
Writers serialize locally and publish through a recoverable isolated commit.

Automatic commits honor Git identity, hooks, and signing configuration, using
the same isolated commit behavior as [`over commit`](../commands/commit.md).
Secret names are public in filenames and Git history, even while locked.
The default messages include names too; configure
[message templates](../configuration/root.md#secret-commit-messages) to customize
them or omit names from messages. Secret values are never available to secret
commit-message templates. [Hook templates](../configuration/root.md#lifecycle-hooks)
can explicitly resolve secrets instead.
Commit pending changes to the selected entry or encryption metadata before
mutating secrets. Reads do not stage or commit anything, and identical-value
replacements create no empty commit. Git commit hooks may read secrets but
cannot recursively mutate them.

Older aggregate files at `.over/secrets` or `.over/secrets.yaml` are split
automatically on the next mutation. Legacy `.over/secrets/<name>.age` directories
also migrate in that same commit, after decrypting all entries with their original
Age passphrase. The original encrypted file/directory is retained under Git's
private `over-crypt/legacy-state-backup-*` path. Access metadata migrates separately
on a user/key mutation; secret changes do not force an access-format migration.
Read-only commands do not migrate or commit. Resolve competing stores before
continuing; Over does not silently merge them.
Secret mutations validate all migration destination names before publication.
Aggregates with case-colliding destination names (or mutations introducing a collision)
are rejected; the failed secret mutation leaves the original store, index, and
HEAD unchanged.

### Passphrase for legacy Age data

Legacy encrypted data uses a single Age passphrase instead of the repository
key. Set the `OVER_SECRET` environment variable to that passphrase to read legacy
data, to migrate it, or to let `over status` verify it. Over reads the variable
only for legacy data; it does not unlock the repository key or Git encryption.

- The value must be valid Unicode. Over fails with an error otherwise.
- An empty value counts as unset.
- When the variable is unset or empty, Over prompts for the passphrase if the
  terminal is interactive. Without a terminal, the data stays locked and
  `over status` reports it as locked.
- Status and plan output show "set OVER_SECRET to verify" for entries that are
  locked.

Existing JSON-backed native entries remain readable alongside binary entries.
They convert to the binary representation only when actually rewritten, including
key rotation. Reads and identical-value replacements leave their bytes unchanged;
rewriting one entry does not migrate unrelated entries. Older Over versions that
do not recognize the new ciphertext domain cannot read newly written entries.

For readable value diffs, secret mutations register `diff=over-secret`:

```sh
git diff --ext-diff --no-relative
git diff --cached --ext-diff --no-relative
git show --ext-diff --no-relative HEAD
```

Both sides authenticate under their own logical names before any value patch is
printed. Legacy entries display their decoded values too. Text values use unified
patches; binary values and locked ciphertext use opaque summaries. The helper
keeps plaintext out of temporary files, Git objects, and persistent caches.
Use `--no-ext-diff --no-textconv` for ciphertext-only review, including history
whose key generation is unavailable. See the [helper reference](../commands/crypt-filters.md#native-secret-diffs)
for presentation limitations.

Names contain 1–128 ASCII letters, digits, underscores, or hyphens, and start
with a letter or digit. Platform-reserved device names such as `CON` and `LPT1`
are rejected. Store directories and entries cannot be symlinks.

### Add or replace a value

`add` reads a single-line value without echoing when used interactively. Piped
stdin is detected automatically and read to EOF, preserving exact bytes,
including trailing newlines and binary data. When no value is supplied, Over
falls back to the hidden value prompt; without a terminal it fails. Values are
never accepted as command arguments.

For example, pipe the output of an existing credential provider:

```sh
credential-provider | over secret add github-token
```

Unlock before using noninteractive mutations or listing. Avoid typing literal secret
values in shell commands; unencrypted software Age identity files support
noninteractive unlock. Encrypted identity files and hardware plugins may require
terminal interaction during unlock. One-shot reads can use
`secret get NAME --identity PATH` without installing a repository key; identities that require
interaction still need terminal stdin and stderr.

An existing secret requires explicit `--replace`; the flag is the replacement
authorization and does not cause another confirmation prompt. Failed encryption
leaves the previous ciphertext intact. Only ciphertext enters the atomic store
publication files.

### Rename a secret

```sh
over secret rename github-token forge-token
```

Rename requires the shared unlock state and exact source spelling. It preserves
all value bytes and commits the old-path deletion and new encrypted entry together,
leaving unrelated staging intact. An existing destination is an error, including
a case-colliding name belonging to another entry. Case-only changes such as
`github-token` to `GITHUB-TOKEN` are supported on case-insensitive filesystems too.
Using the identical name authenticates the source without rewriting, migrating,
or committing. Renaming prints no value and needs no confirmation.

References are not rewritten: update hook templates such as `secret('github-token')`
to use the new name. The old name no longer resolves. After an ordinary rename,
a fallback chain can proceed to its next candidate; after a case-only rename,
filesystem-backed resolution rejects the former spelling instead of falling back.
Previous names and encrypted values remain in Git history.
Renaming is not credential rotation.

Configured legacy stores migrate during a real rename in the same commit.
Standalone historical Age stores instead retain their ciphertext and recipients,
require the original credential, and do not automatically commit. They restore
the source on publication failure but do not provide native journal-based crash
recovery.

### List, retrieve, or remove

`list` prints sorted names only. Adding, listing, removing, and renaming require the shared
unlock state. Listing validates filenames without reading every
value. Getting one native entry does not authenticate unrelated entries, so a
corrupt value does not prevent retrieving another secret. Reading a missing
store does not create one.

Native `get` always captures HEAD once and reads the committed access metadata,
credential envelopes, and ciphertext from that snapshot. This applies while
unlocked too: staged and unstaged edits are ignored. A matching installed key is
used without prompting; otherwise Over unwraps an ephemeral key using identities
or interactive recovery credentials. It creates no filesystem artifacts and
does not enable other operations. External plugins may maintain their own state;
the temporary-file native-PQ adapter requires normal unlock instead. Standalone
historical Age stores keep their existing filesystem-based reads.

`get` intentionally writes the fully decrypted value to stdout, without adding
a newline. This is the explicit plaintext-output command; redirect or pipe it
only where that value is intended. Authentication failure emits no partial
plaintext. Other diagnostics and Debug output redact values and passphrases.

`remove` asks for confirmation, defaulting to No, before deleting the selected
entry. Interactive approval requires terminal stdin and stderr; use
`over secret remove NAME --yes` for explicit approval in scripts.
As with any versioned data, removing
a value does not erase prior Git history.

### Read from a bare repository

A provisioning environment can fetch the repository without checking out any
files, then read a committed secret with an invocation-only key:

```sh
git clone --bare https://example.org/dotfiles.git /run/dotfiles.git
over --home /run/dotfiles.git secret get provisioning-token \
  --identity /run/credentials/identity | consuming-program
```

`OVER_HOME=/run/dotfiles.git` can also select the repository, independently of the
current directory. Lookup uses the bare repository's current HEAD commit, captured
once, including when HEAD is detached. Commit the secret and its access metadata
before cloning; missing or invalid committed state fails without filesystem
fallback or partial plaintext output.

For several installation passwords, acquire the repository key once and return
one structured mapping:

```sh
over --home /run/dotfiles.git secret get \
  install-password root-password user-password \
  --json --user axel --key install
```

`--json` is required for multiple names and always returns an object, including
for one name. Values must be valid UTF-8; JSON escaping preserves exact string
content, including trailing newlines and embedded NUL. The caller still performs
its own password validation. Duplicate names are decrypted once. Every value is
read from the same captured commit, and any missing, corrupt or invalid-UTF-8
entry fails the whole batch before stdout receives plaintext. Single-name raw
reads remain available for arbitrary binary values. See
[structured batch reads](../commands/secret.md#structured-batch-reads).

Cloning writes the repository; the subsequent `secret get` does not modify it.
Retrieval creates no checkout, index, persistent key, or unlock state, and leaves
refs, configuration, and Git objects unchanged. The identity must be usable in
the provisioning environment; an unencrypted software identity supports
noninteractive reads. The existing one-shot credential and plugin restrictions
apply. Within the `secret` command group, bare repository support is limited to
`secret get`. Public access-metadata inspection through `over user list`,
`over user show`, and `over user key list` also supports bare repositories;
see [user and key listings](../commands/user.md#inspect-and-remove-access).

## Use secrets in hooks

Lifecycle hooks support native secret interpolation
through `secret("name")` in commands, environment values, working directories
and conditions. See [hook templates](../configuration/root.md#templates-and-conditions).

Pass values through the hook environment rather than embedding them in shell
command text:

```yaml
hooks:
  post-apply:
    - command: ./deploy --token "$TOKEN"
      env:
        TOKEN: "{{ secret('github-token') }}"
```

Fallback chains use a pipe inside the argument, for example
`secret("op://dev/github/token | github-token")`. Bare names address the active
repository's native store; provider-qualified references use `scheme://payload`.
External providers are not implemented yet and count as unavailable. Missing
secrets, unavailable providers, and a missing local repository key allow
fallback. Malformed expressions, corrupt ciphertext and store failures stop
resolution. Hook interpolation requires valid UTF-8 and preserves whitespace
without caching plaintext values. Native stores require a prior
`over unlock`; hook lookup does not prompt to acquire their local repository key.
Path templates cannot access secrets.
