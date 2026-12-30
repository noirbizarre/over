# `over secret`

Manage named binary-safe secrets in the repository's encrypted native store.

```text
over secret add <NAME> [--replace]
over secret list
over secret get <NAME>... [--json] [--identity <PATH>]... [--user <USER>] [--key <KEY>]
over secret remove <NAME> [--yes]
over secret rename <OLD_NAME> <NEW_NAME>
```

Accepts [global options](index.md#shared-options-and-selection). Unlike crypt/access
commands, these always select the existing Over home through `--home`, then
`OVER_HOME`, then `~/.dotfiles`, independently of the current Git repository.
Storage requires the source Git repository root. There are no overlay or
target options. Credential and JSON options apply only to `get`.

Adding, listing, removing, and renaming require an existing [`over unlock`](unlock.md).
A source repository without repository encryption refuses every addition and
replacement; set it up with [`over user add`](user.md) first. Standalone
historical Age stores can still be listed, read, renamed and removed without it.
Getting a native secret uses a matching local key when available; otherwise it
acquires a key for this invocation only. Each value is ciphertext in `.over/secrets/<name>` even
while unlocked. Names are public filenames in Git history. Each add, replacement, removal, or rename
automatically commits the encrypted update, preserving unrelated staged changes.
Replacing a value with identical bytes creates no commit. Reads create no commit.
Commits honor Git identity, hooks, and signing configuration; failures prevent
publication. Recursive secret mutations from Git commit hooks are rejected.
Customize the default operation-specific `chore(secrets): ...` messages in
[root configuration](../configuration/root.md#secret-commit-messages).

Existing `.over/secrets` / `.over/secrets.yaml` aggregate files and legacy Age
directories migrate automatically on the next mutation, in that same commit.
Reads retain compatibility without migrating. Legacy Age entries additionally
require their original passphrase. Conflicting stores are rejected for explicit
reconciliation. Directory migrations retain an encrypted backup under Git's
private `over-crypt/legacy-state-backup-*` path. Getting an entry reads only that
value (or requested batch); listing reads names while retaining the unlock requirement.

## One-shot reads

Native `get` reads the **HEAD commit captured at invocation**, whether locked or
unlocked. Staged and unstaged changes are ignored. Access metadata, credential
envelopes, and ciphertext come from that same snapshot, even if HEAD changes
during a prompt. Commit changes before reading them. Historical standalone Age
stores retain their filesystem-based behavior.

`get` also accepts a bare Git repository selected with `--home` or `OVER_HOME`.
Its current HEAD (including detached HEAD) selects the commit; there is no
separate revision option. Both access metadata and the requested secret must
exist in that commit. An unborn or missing HEAD, missing entry/object, corrupt
Git data, unsupported format, or unavailable credential fails with a nonzero
status and no plaintext. Bare reads never fall back to files in the repository
directory. See the [provisioning example](../usage/secrets.md#read-from-a-bare-repository).

On a locked repository, provide a repeatable `--identity` (`-i`) file, reuse an
existing identity hint, or answer the identity/passphrase prompts. `--user` and
`--key` restrict the credentials tried. A matching local repository key takes
precedence over these options and avoids all credential prompts.

Without explicit `--identity` files, multiple matching keys offer a `USER/KEY`
chooser before any credential or device interaction. Partial selectors limit the
menu; one matching key skips it. Cancelling or failing the chosen credential does
not try another key. Explicit identities retain automatic matching without a menu.
Initialization and `over unlock` use the same acquisition behavior.
The chooser disappears after selection; the passphrase prompt identifies the
selected `USER/KEY`. Hidden inputs show a fixed `•••` marker after entry.
Every credential prompt and device request during `get` also identifies the
requested secret or batch of secrets, with names highlighted in yellow when color is enabled.
This includes encrypted identity-file passwords and historical Age passphrases.

With `--verbose`, a successful `get` prints `✔ Secret NAME read` on stderr,
with the name highlighted in yellow when color is enabled. Stdout still contains
only the exact secret bytes, or the complete JSON object with `--json`.

### Structured batch reads

Use `--json` to retrieve several explicitly named secrets in one invocation:

```sh
over secret get install-password root-password user-password --json --user axel --key install
```

JSON mode always returns an object mapping names to string values, even for one
name. Repeated names are read/decrypted once and emitted once; object keys are
sorted. Multiple positional names require `--json`, including repeated names.
Every value must be valid UTF-8. Unicode, trailing newlines, empty strings and
embedded NUL are preserved through JSON string escaping. Invalid UTF-8 fails;
use single-name raw mode for binary secrets.

All requested native ciphertexts, access metadata and credential envelopes come
from one captured HEAD snapshot. A matching local key avoids prompts; otherwise
the batch selects a credential and unwraps the repository key once. Hardware
and plugin providers retain their existing interaction behavior; this does not
guarantee one physical touch. Historical standalone Age stores also support JSON
batches using their existing filesystem reads and invocation-local credential
cache, rather than a committed native snapshot.

Over decrypts and validates every requested value and prepares the complete JSON
response in memory before writing stdout. Missing, corrupt, inaccessible or
invalid-UTF-8 values, authentication failure and cancellation fail the entire
batch with nonzero status and empty stdout. Prompts and diagnostics remain on
stderr. Batch reads retain the same invocation-only lifecycle: they create no
persistent unlock state, checkout, or temporary secret file. A later normal
unlock is a separate credential acquisition.

Prompts require terminal stdin and stderr and never appear on stdout, so piping
the value remains supported. Without a terminal, a usable identity must already
be available, for example an explicit unencrypted software identity:

```sh
over secret get github-token --identity /run/credentials/identity | consuming-program
```

Missing identities, cancelled prompts, or invalid credentials fail without
printing plaintext. `OVER_SECRET` is not a repository-key passphrase source; it only supplies the
[legacy Age passphrase](../usage/secrets.md#passphrase-for-legacy-age-data).
Encrypted identities and hardware plugins may require terminal interaction.

Over creates no lock files, temporary files, keys, identity hints, or other
filesystem artifacts during native reads, and does not configure Git filters.
Bare reads create no working tree and do not update the index, refs, Git
configuration, or object database. Within `secret`, bare support is limited to `get`.
Public [`user` listing](user.md#inspect-and-remove-access) also supports bare
repositories, including JSON metadata for reusing selectors across one-shot reads.
External identity plugins may manage their own state. The native-PQ adapter
requires a temporary ciphertext file and is unavailable for one-shot acquisition;
use another credential or normal `over unlock` for that identity. Temporary
repository keys and plaintext use zeroizing buffers. A successful one-shot read
does not unlock mutations, hooks, or Git filters.

New native entries encrypt raw value bytes and authenticate the exact filename.
Existing JSON-backed native entries remain readable and convert only on actual
rewrite, including key rotation. Reads and identical-value replacements do not
convert them. New writes require an Over version supporting the binary-entry
ciphertext domain. Secret mutations install the path-aware `diff=over-secret`
attribute for [readable Git value diffs](../usage/secrets.md#named-secrets).

| Subcommand | Input and output |
| --- | --- |
| `add NAME` | Read nonterminal stdin to EOF, preserving exact bytes/newlines; otherwise use hidden input |
| `add NAME --replace` | Explicitly authorize replacing an existing name without a second confirmation |
| `list` | Print sorted names, one per line, on stdout |
| `get NAME` | Write exact decrypted bytes on stdout, without adding a newline |
| `get NAME... --json` | Write a complete name-to-string object; require valid UTF-8 and deduplicate names |
| `remove NAME` | Confirm removal of an existing entry; prior Git history is retained |
| `rename OLD_NAME NEW_NAME` | Preserve the value under a new name without printing it or updating references |

Removal confirmation defaults to No and requires terminal stdin and stderr.
Use `secret remove NAME --yes` for explicit approval in scripts. Refusal leaves
the store unchanged, including pending legacy migrations; approval does not
bypass unlock or authentication requirements.

Renaming requires the exact stored source spelling and rejects an existing
destination, including case-colliding entries. Case-only changes such as
`token` to `TOKEN` are supported. The value is authenticated and re-encrypted
under the new name in one commit. An identical-name request still authenticates
the source, but creates no commit and performs no migration. No confirmation is
required because renaming never replaces a destination value.
After an interrupted native mutation, use `over crypt recover` to complete
recovery before attempting another mutation.

Update references such as `secret("OLD_NAME")` yourself; the old name stops
resolving after a rename. Old names and encrypted values remain in Git history.
Standalone historical Age stores preserve their existing ciphertext and access
recipients, require their original credential, and do not automatically commit
or migrate. Their rename restores the source on publication failure but does
not use native journal-based crash recovery.

Empty/no supplied input falls back to hidden input and requires a terminal.
Missing names, invalid input, lock state, and authentication/storage errors fail
with stderr diagnostics and nonzero status. Authentication failure emits no
partial value. Missing-store reads do not create it.

Names are 1–128 ASCII letters/digits/underscores/hyphens, start alphanumeric, and
cannot be platform-reserved device aliases such as `CON`.

```sh
credential-provider | over --home ~/.dotfiles secret add github-token
over --home ~/.dotfiles secret list
over --home ~/.dotfiles secret get github-token | consuming-program
over --home ~/.dotfiles secret rename github-token forge-token
over --home ~/.dotfiles secret remove forge-token
```

## Resolution

Resolution uses the hook-template function `secret("name")`, not a CLI
`resolve` subcommand. See [native secret usage](../usage/secrets.md) and
[hook templates](../configuration/root.md#templates-and-conditions) for fallback
chains and provider availability.
