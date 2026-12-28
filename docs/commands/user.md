# `over user`

Manage logical users and their independent Age envelopes for the repository key.

```text
over user list [--json]
over user show <USER> [--json]
over user add <USER> [NAME] [KEY-OPTIONS]
over user revoke <USER> [--yes]
over user delete <USER> [--yes]
over user key list <USER> [--json]
over user key add <USER> [NAME] [KEY-OPTIONS]
over user key detach <USER> <KEY> [--yes]
over user key detach <USER>/<KEY> [--yes]
over user key revoke <USER> <KEY> [--yes]
over user key revoke <USER>/<KEY> [--yes]
```

Accepts [global options](index.md#shared-options-and-selection). Repository
selection follows [`over crypt`](crypt.md#repository-selection-and-options).
Names identify logical access records, not operating-system accounts.

## Add a user or key

`KEY-OPTIONS` are the same for `user add` and `user key add`:

| Option | Meaning |
| --- | --- |
| `--name <NAME>` | Alternative to the positional key name |
| `--name-prefix <PREFIX>` | Name imported recipients `PREFIX-1`, `PREFIX-2`, etc. |
| `-r`, `--recipient <RECIPIENT>` | Wrap for an existing public Age recipient; repeatable |
| `-R`, `--recipients-file <PATH>` | Import recipients from a standard Age list; repeatable |
| `--identity-output <PATH>` | Generate a post-quantum software identity at a new private local path |
| `--x25519` | Generate a classical X25519 identity instead; requires `--identity-output` |
| `--passphrase` | Wrap with a passphrase entered twice through hidden input |

The positional `NAME` and `--name` are alternatives; both conflict with
`--name-prefix`. Recipient imports conflict with identity
generation and passphrase wrapping; generation and passphrase are alternatives.
Multiple recipients require a prefix, with inline recipients preceding file
recipients. Without a method, an interactive chooser is required. The first key
for a user defaults to `default`; an additional key without a name prompts, so
name it explicitly in noninteractive invocations.

New passphrases require matching confirmation. If the entries differ, both
hidden prompts repeat before the user or key is added.

The first `user add` initializes repository encryption, installs Git drivers, and
persists an unlocked key. Subsequent access changes need the unlocked repository
key; adding a user or key first tries to unlock the repository.
Generated identities require an existing parent and nonexistent output path;
ordinary Git-working-tree storage is rejected. Keep private identities outside
the working tree and back them up.
Post-quantum generation and use require standard `age-keygen` and `age` version
1.3 or later on `PATH`. Use `--x25519` only when a classical identity is needed.
Existing identity and passphrase access methods are unaffected.

```sh
over user add alice --identity-output ~/.config/age/over-alice.txt
over user key add alice recovery --recipient age1...
over user key list alice
```

Each enrollment, detach, deletion, or revocation creates an isolated commit,
honoring Git identity, hooks, signing, and message cleanup. Batch enrollment
commits all imported keys together. Unrelated staged work is preserved; pending
access-metadata edits must be committed or restored first. Configure
[access commit messages](../configuration/root.md#access-commit-messages) at the root.

New access methods live in `.over/users/<user>/<key>`, with a stable `user.json`
record preserving empty users. `.over/crypt.json` holds only the version,
repository ID, and active generation. Adding another key leaves the header and
existing key files unchanged. User/key names must be portable filesystem names;
case-colliding and platform-reserved names are rejected.
These naming requirements apply to access records, not unrelated Git paths;
Unix repositories may retain unrelated non-UTF-8 tracked filenames during access
mutations without renaming or committing their pending changes.

Each `user.json` contains `{"version":2}`: public existence metadata, not a
credential or profile. Git cannot represent an empty directory, so the record
retains the user after their last key is detached/revoked. `user delete` removes it.

Existing aggregate and nested split access metadata migrate automatically in the
next user/key mutation's commit. List/show/unlock remain compatible without migration.

## Inspect and remove access

`key detach` and `key revoke` accept either `USER KEY` or `USER/KEY`.
Do not supply a separate key after a combined `USER/KEY` reference.

Revocation, deletion, and detachment require confirmation, defaulting to No.
Interactive confirmation requires terminal stdin and stderr; pass `--yes` to
approve the selected operation in scripts. Approval precedes credential prompts
and mutations, and does not bypass unlock or recovery-key safeguards.

`user list` prints usernames only, one per line, on stdout. `user show` and
`user key list` print the username followed by indented `KEY: RECIPIENT` lines;
passphrase entries display `Age passphrase`. They never print private key bytes.

All three listing commands also accept bare repositories through `--home` or
`OVER_HOME`. Bare listings read committed access metadata from the current HEAD
(including detached HEAD); ordinary repositories retain working-tree listing
behavior. Missing or invalid committed metadata fails without falling back to
administrative files. Listing needs no credentials and creates no repository
state, identity hints, or working tree.

Use `--json` for public metadata suitable for automation. All three commands emit
the same shape; `show` and `key list` restrict `users` to the requested user:

```json
{"users":[{"name":"alice","keys":[{"name":"recovery","kind":"passphrase","recipient":null}]}]}
```

Users and keys are sorted by name, and empty users have `keys: []`. `kind` is
`passphrase` or `recipient`; recipient-backed keys include their public Age
recipient string instead of `null`. Envelopes and private identity paths are
excluded. Unknown users fail with stderr diagnostics and no JSON output.

Provisioning callers can list once, select public names in their own UI, and pass
them explicitly for repeated reads without persisting a repository key:

```sh
over --home /run/dotfiles.git user list --json
# Reuse the chosen public names; each read still acquires its credential.
over --home /run/dotfiles.git secret get wifi-password --user alice --key recovery
over --home /run/dotfiles.git secret get disk-password --user alice --key recovery
```

Each command observes its own HEAD snapshot. Reusing names does not pin a commit
or generation across repository updates. Secret bytes alone go to stdout; menus
and credential prompts go to stderr.

`key detach` removes an envelope without revoking a repository key already learned
through it. The only recovery key cannot be detached. `user delete` requires an
existing user with no remaining keys.

`user revoke` and `user key revoke` rotate current protected content for remaining
trusted access. Revoking the only remaining recovery key is refused: add a trusted
recovery key first. Retained passphrase keys require credential reacquisition.
Protected files and policy must be clean. The initiating branch is committed;
generation updates in linked worktrees remain staged and are reported.
Mutations have no machine-readable success
payload; errors are stderr/nonzero.

See [users, hardware compatibility and access recovery](../usage/crypt.md#users-and-keys)
and [`over key rotate`](key.md) for rotation and history limits.
