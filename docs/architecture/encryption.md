# Encryption and secrets

You commit sensitive files and values to your source repository as ciphertext,
and you read them on the machines where you have an authorized identity.

## Access to the repository key

```mermaid
flowchart LR
    identity["Your Age identity<br/>or passphrase"]
    envelope["Envelope in .over/users/<br/>(committed)"]
    key["Repository key<br/>.git/over-crypt/key (local)"]
    files["Protected files"]
    secrets["Secrets in .over/secrets/"]

    identity -->|"over unlock"| key
    envelope -->|"over unlock"| key
    key --> files
    key --> secrets
```

One repository key encrypts the protected files and the secrets. The key is
stored in the repository once per access method, each time wrapped with Age.
After `over unlock`, the local key remains until you run `over lock`, including
after a reboot
([ADR-028](../adr/028-repository-encryption.md)).

## Protected files

You declare which files are protected in `.gitattributes`, with
`over crypt add` or by editing the file. Git then encrypts and decrypts them
through filters that run `over`.

```mermaid
sequenceDiagram
    actor You
    participant Tree as Working files
    participant Git
    participant CLI as over filters
    participant Store as Git objects

    You->>Tree: edit a protected file
    You->>Git: git add
    Git->>CLI: clean filter
    CLI->>Store: ciphertext
    Git->>Store: request the content at checkout
    Store->>CLI: smudge filter
    CLI->>Tree: plaintext if unlocked, ciphertext if locked
```

- While the repository is locked, the clean filter refuses plaintext.
- A clone made with `git clone` that has run neither `over init` nor
  `over unlock` has no filter configured, so Git can stage plaintext there.
- `over lock` restores ciphertext in the source working files. It does not erase
  files already deployed at a target.

See [repository encryption](../usage/crypt.md) for the setup and
[`over lock`](../commands/lock.md) for the limits of locking.

## Named secrets

| Action | Behavior |
| --- | --- |
| `over secret add`, `remove`, `rename` | Requires an unlocked repository and commits the encrypted change |
| `over secret get` | Reads the committed value, and can authenticate for this command only |
| `secret("name")` in a hook template | Provides the value to a hook |

Secrets stay ciphertext in the working files, even while the repository is
unlocked. Their names are visible in Git history. See
[`over secret`](../commands/secret.md) and
[secret usage](../usage/secrets.md).
