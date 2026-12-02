//! Capture committed secret inputs before asking for credentials, without filesystem locks.

use std::path::Path;

use anyhow::{Context as _, Result, ensure};

use crate::crypt::access::{self, Registry};
use crate::crypt::format::RepositoryKey;

use super::{CryptoService, SecretBytes, SecretName, entry, layout, store::SecretMap};

enum Encoding {
    Entry,
    Aggregate,
    Age,
}

struct Snapshot {
    registry: Registry,
    ciphertexts: Vec<Vec<u8>>,
    encoding: Encoding,
}

impl Snapshot {
    fn capture(repo: &git2::Repository, name: &SecretName) -> Result<Option<Self>> {
        Self::capture_many(repo, std::slice::from_ref(name))
    }

    fn capture_many(repo: &git2::Repository, requested: &[SecretName]) -> Result<Option<Self>> {
        let commit = match repo.head() {
            Ok(head) => head
                .peel_to_commit()
                .context("could not resolve HEAD to a commit")?,
            Err(error)
                if matches!(
                    error.code(),
                    git2::ErrorCode::UnbornBranch | git2::ErrorCode::NotFound
                ) =>
            {
                // Bare administration files must never masquerade as an uncommitted legacy store.
                ensure!(
                    !repo.is_bare() && !access::configured(repo)?,
                    "native secret reads require a committed HEAD snapshot; commit the repository first"
                );
                return Ok(None);
            }
            Err(error) => return Err(error).context("could not resolve committed HEAD"),
        };
        // Never resolve HEAD again: a prompt may outlive a checkout or key rotation.
        let tree = commit.tree().context("could not read the HEAD tree")?;
        let Some(registry) = access::registry_from_tree(repo, &tree)? else {
            // Only working trees can opt into the historical filesystem fallback.
            ensure!(
                !repo.is_bare() && !access::configured(repo)?,
                "native secret reads require access metadata in the HEAD commit"
            );
            return Ok(None);
        };
        let administration = subtree(repo, &tree, ".over")?;
        let current = administration.get_name("secrets");
        let old = administration.get_name("secrets.yaml");
        ensure!(
            current.is_none() || old.is_none(),
            "conflicting secret stores in HEAD"
        );
        let selected = current
            .or(old)
            .ok_or(super::ProviderError::Missing)
            .context("secret does not exist in HEAD")?;
        let aggregate = selected.kind() != Some(git2::ObjectType::Tree);
        let mut encoding = Encoding::Aggregate;
        let ciphertexts = if aggregate {
            vec![blob(repo, &selected)?]
        } else {
            ensure!(
                selected.name()? == "secrets",
                "historical aggregate must be a regular blob"
            );
            let entries = repo.find_tree(selected.id())?;
            let mut names = Vec::new();
            for item in &entries {
                ensure!(
                    matches!(item.filemode(), 0o100644 | 0o100755),
                    "secret entries must be regular blobs"
                );
                names.push(item.name().context("non-UTF-8 secret filename")?.to_owned());
            }
            let legacy = names.iter().any(|name| name.ends_with(".age"));
            ensure!(
                !legacy || names.iter().all(|name| name.ends_with(".age")),
                "mixed Age and native secret files in HEAD"
            );
            layout::validate_names(
                names
                    .iter()
                    .map(|name| name.strip_suffix(".age").unwrap_or(name)),
            )?;
            encoding = if legacy {
                Encoding::Age
            } else {
                Encoding::Entry
            };
            requested
                .iter()
                .map(|name| {
                    let filename = if legacy {
                        format!("{}.age", name.as_str())
                    } else {
                        name.as_str().to_owned()
                    };
                    let selected = entries
                        .get_name(&filename)
                        .ok_or(super::ProviderError::Missing)
                        .with_context(|| {
                            format!("secret {} does not exist in HEAD", name.as_str())
                        })?;
                    blob(repo, &selected)
                })
                .collect::<Result<Vec<_>>>()?
        };
        Ok(Some(Self {
            registry,
            ciphertexts,
            encoding,
        }))
    }

    fn decrypt(
        &self,
        key: &RepositoryKey,
        name: &SecretName,
        crypto: &CryptoService,
    ) -> Result<SecretBytes> {
        Ok(self
            .decrypt_many(key, std::slice::from_ref(name), crypto)?
            .remove(0))
    }

    fn decrypt_many(
        &self,
        key: &RepositoryKey,
        names: &[SecretName],
        crypto: &CryptoService,
    ) -> Result<Vec<SecretBytes>> {
        ensure!(
            key.repository == self.registry.repository
                && key.generation == self.registry.generation,
            "key does not match the committed secret snapshot"
        );
        match self.encoding {
            Encoding::Entry => {
                return names
                    .iter()
                    .zip(&self.ciphertexts)
                    .map(|(name, ciphertext)| entry::decode(key, name, ciphertext))
                    .collect();
            }
            Encoding::Age => {
                return self
                    .ciphertexts
                    .iter()
                    .map(|ciphertext| crypto.decrypt(ciphertext, true))
                    .collect();
            }
            Encoding::Aggregate => (),
        }
        let plaintext = key.decrypt(&self.ciphertexts[0], 1)?;
        let mut map: SecretMap = serde_json::from_slice(&plaintext)
            .map_err(|_| anyhow::anyhow!("invalid native secret store"))?;
        ensure!(map.1 == 1, "unsupported native secret store version");
        // Historical aggregates can contain case variants; only migration needs a portable namespace.
        for name in map.0.keys() {
            SecretName::parse(name)?;
        }
        names
            .iter()
            .map(|name| {
                Ok(SecretBytes::new(
                    map.0
                        .remove(name.as_str())
                        .ok_or(super::ProviderError::Missing)
                        .context("secret does not exist in HEAD")?,
                ))
            })
            .collect()
    }
}

fn subtree<'repo>(
    repo: &'repo git2::Repository,
    tree: &git2::Tree<'_>,
    name: &str,
) -> Result<git2::Tree<'repo>> {
    let entry = tree
        .get_name(name)
        .context("missing committed administration")?;
    ensure!(
        entry.filemode() == 0o040000,
        "secret administration must be a Git tree"
    );
    Ok(repo.find_tree(entry.id())?)
}

fn blob(repo: &git2::Repository, entry: &git2::TreeEntry<'_>) -> Result<Vec<u8>> {
    ensure!(
        matches!(entry.filemode(), 0o100644 | 0o100755),
        "secret must be a regular blob"
    );
    let (size, kind) = repo.odb()?.read_header(entry.id())?;
    ensure!(
        kind == git2::ObjectType::Blob
            && size <= crate::crypt::format::MAX_BYTES + crate::crypt::format::HEADER_LEN + 16,
        "secret entry must be a bounded regular blob"
    );
    Ok(repo.find_blob(entry.id())?.content().to_vec())
}

#[cfg(test)]
pub(super) fn read(
    root: &Path,
    name: &SecretName,
    crypto: &CryptoService,
    acquire: impl FnOnce(&git2::Repository, &Registry) -> Result<RepositoryKey>,
) -> Result<Option<SecretBytes>> {
    Ok(
        read_many(root, std::slice::from_ref(name), crypto, acquire)?
            .map(|mut values| values.remove(0)),
    )
}

pub(super) fn read_many(
    root: &Path,
    names: &[SecretName],
    crypto: &CryptoService,
    acquire: impl FnOnce(&git2::Repository, &Registry) -> Result<RepositoryKey>,
) -> Result<Option<Vec<SecretBytes>>> {
    let repo = match git2::Repository::discover(root) {
        Ok(repo) => repo,
        Err(error) if error.code() == git2::ErrorCode::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let Some(snapshot) = Snapshot::capture_many(&repo, names)? else {
        return Ok(None);
    };
    // A bare Git directory is the source itself, never a filesystem-store fallback.
    let source = if repo.is_bare() {
        repo.path()
    } else {
        access::root(&repo)?
    };
    ensure!(
        root.canonicalize()? == source.canonicalize()?,
        "select the source Git repository root with --home for repository-key secrets"
    );
    let key = match access::snapshot_key(&repo, &snapshot.registry)? {
        Some(key) => key,
        None => acquire(&repo, &snapshot.registry)?,
    };
    Ok(Some(snapshot.decrypt_many(&key, names, crypto)?))
}

pub(super) fn read_existing(
    root: &Path,
    name: &SecretName,
    crypto: &CryptoService,
) -> Result<Option<SecretBytes>, super::ProviderError> {
    use super::ProviderError;
    let repo = git2::Repository::discover(root).map_err(|_| ProviderError::StoreFailure)?;
    let Some(snapshot) = Snapshot::capture(&repo, name).map_err(|error| {
        error
            .downcast_ref::<ProviderError>()
            .copied()
            .unwrap_or(ProviderError::StoreFailure)
    })?
    else {
        return Ok(None);
    };
    let source = access::root(&repo).map_err(|_| ProviderError::StoreFailure)?;
    if root
        .canonicalize()
        .map_err(|_| ProviderError::StoreFailure)?
        != source
            .canonicalize()
            .map_err(|_| ProviderError::StoreFailure)?
    {
        return Err(ProviderError::StoreFailure);
    }
    // Missing/stale installed state is recoverable by a declared fallback, never by unlocking.
    let key = access::snapshot_key(&repo, &snapshot.registry)
        .map_err(|_| ProviderError::StoreFailure)?
        .ok_or(ProviderError::SessionUnavailable)?;
    snapshot
        .decrypt(&key, name, crypto)
        .map(Some)
        .map_err(|error| {
            error
                .downcast_ref::<ProviderError>()
                .copied()
                .unwrap_or(ProviderError::DecryptionFailed)
        })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{CryptoService, Registry, RepositoryKey, SecretName, access, entry, read};

    fn publish(repo: &git2::Repository, key: &RepositoryKey, value: &[u8]) {
        let registry = Registry {
            version: 1,
            repository: key.repository,
            generation: key.generation,
            users: BTreeMap::from([(
                "alice".into(),
                BTreeMap::from([(
                    "recovery".into(),
                    access::AccessKey {
                        recipient: None,
                        envelope: vec![1],
                    },
                )]),
            )]),
        };
        let metadata = repo.blob(&serde_json::to_vec(&registry).unwrap()).unwrap();
        let ciphertext = repo
            .blob(&entry::encode(key, &SecretName::parse("token").unwrap(), value).unwrap())
            .unwrap();
        let build = |entries: &[(&str, git2::Oid, i32)]| {
            let mut builder = repo.treebuilder(None).unwrap();
            for (name, oid, mode) in entries {
                builder.insert(*name, *oid, *mode).unwrap();
            }
            builder.write().unwrap()
        };
        let crypt = build(&[("access.json", metadata, 0o100644)]);
        let secrets = build(&[("token", ciphertext, 0o100644)]);
        let administration = build(&[("crypt", crypt, 0o040000), ("secrets", secrets, 0o040000)]);
        let tree = repo
            .find_tree(build(&[(".over", administration, 0o040000)]))
            .unwrap();
        let signature = git2::Signature::now("Snapshot test", "snapshot@example.invalid").unwrap();
        let parent = repo.head().ok().map(|head| head.peel_to_commit().unwrap());
        repo.commit(
            Some("HEAD"),
            &signature,
            &signature,
            "snapshot",
            &tree,
            &parent.iter().collect::<Vec<_>>(),
        )
        .unwrap();
    }

    #[rstest::rstest]
    #[case(false)]
    #[case(true)]
    fn moving_head_during_acquisition_does_not_mix_key_generations_or_values(#[case] bare: bool) {
        let temp = tempfile::tempdir().unwrap();
        let repo = initialize(temp.path(), bare);
        let original = RepositoryKey::generate().unwrap();
        publish(&repo, &original, b"original\0\xff");
        let name = SecretName::parse("token").unwrap();
        let value = read(
            temp.path(),
            &name,
            &CryptoService::default(),
            |repo, registry| {
                assert_eq!(registry.generation, original.generation);
                publish(repo, &RepositoryKey::generate().unwrap(), b"replacement");
                Ok(original)
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(value.expose(), b"original\0\xff");
        assert!(!repo.commondir().join("over-crypt").exists());
    }

    #[rstest::rstest]
    #[case(false)]
    #[case(true)]
    fn a_batch_captures_every_value_before_one_acquisition(
        #[case] bare: bool,
        #[values(false, true)] aggregate: bool,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let repo = initialize(temp.path(), bare);
        let original = RepositoryKey::generate().unwrap();
        publish(&repo, &original, b"original");
        let map = BTreeMap::from([("first", b"one".to_vec()), ("second", b"two".to_vec())]);
        let (oid, mode) = if aggregate {
            let ciphertext = original
                .encrypt(&serde_json::to_vec(&(&map, 1u32)).unwrap(), 1)
                .unwrap();
            (repo.blob(&ciphertext).unwrap(), 0o100644)
        } else {
            let mut entries = repo.treebuilder(None).unwrap();
            for (name, value) in &map {
                let ciphertext =
                    entry::encode(&original, &SecretName::parse(name).unwrap(), value).unwrap();
                entries
                    .insert(*name, repo.blob(&ciphertext).unwrap(), 0o100644)
                    .unwrap();
            }
            (entries.write().unwrap(), 0o040000)
        };
        let parent = repo.head().unwrap().peel_to_commit().unwrap();
        let tree = parent.tree().unwrap();
        let administration = super::subtree(&repo, &tree, ".over").unwrap();
        let mut builder = repo.treebuilder(Some(&administration)).unwrap();
        builder.insert("secrets", oid, mode).unwrap();
        let mut root = repo.treebuilder(Some(&tree)).unwrap();
        root.insert(".over", builder.write().unwrap(), 0o040000)
            .unwrap();
        let signature = git2::Signature::now("Snapshot", "snapshot@example.invalid").unwrap();
        repo.commit(
            Some("HEAD"),
            &signature,
            &signature,
            "aggregate",
            &repo.find_tree(root.write().unwrap()).unwrap(),
            &[&parent],
        )
        .unwrap();
        let names = [
            SecretName::parse("first").unwrap(),
            SecretName::parse("second").unwrap(),
        ];
        let mut acquisitions = 0;
        let values = super::read_many(
            temp.path(),
            &names,
            &CryptoService::default(),
            |repo, registry| {
                acquisitions += 1;
                assert_eq!(registry.generation, original.generation);
                publish(repo, &RepositoryKey::generate().unwrap(), b"replacement");
                Ok(original)
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(acquisitions, 1);
        assert_eq!(values[0].expose(), b"one");
        assert_eq!(values[1].expose(), b"two");
        assert!(!repo.commondir().join("over-crypt").exists());
    }

    #[rstest::rstest]
    #[case(false)]
    #[case(true)]
    fn an_acquired_key_must_match_the_captured_registry(#[case] bare: bool) {
        let temp = tempfile::tempdir().unwrap();
        let repo = initialize(temp.path(), bare);
        publish(&repo, &RepositoryKey::generate().unwrap(), b"private");
        let error = read(
            temp.path(),
            &SecretName::parse("token").unwrap(),
            &CryptoService::default(),
            |_, _| RepositoryKey::generate(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("key does not match"));
        assert!(!repo.commondir().join("over-crypt").exists());
    }

    #[rstest::rstest]
    #[case(true)]
    #[case(false)]
    fn a_matching_local_key_skips_acquisition_and_another_generation_is_preserved(
        #[case] matching: bool,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(temp.path()).unwrap();
        let original = RepositoryKey::generate().unwrap();
        publish(&repo, &original, b"");
        if matching {
            access::install(&repo, &original).unwrap();
        } else {
            access::install(&repo, &RepositoryKey::generate().unwrap()).unwrap();
        }
        let path = repo.commondir().join("over-crypt/key");
        let before = std::fs::read(&path).unwrap();
        let mut acquired = false;
        let value = read(
            temp.path(),
            &SecretName::parse("token").unwrap(),
            &CryptoService::default(),
            |_, _| {
                acquired = true;
                Ok(original)
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(acquired, !matching);
        assert!(value.expose().is_empty());
        assert_eq!(std::fs::read(path).unwrap(), before);
    }

    #[rstest::rstest]
    #[case(false)]
    #[case(true)]
    fn a_missing_committed_secret_never_attempts_credential_acquisition(#[case] bare: bool) {
        let temp = tempfile::tempdir().unwrap();
        let repo = initialize(temp.path(), bare);
        publish(&repo, &RepositoryKey::generate().unwrap(), b"private");
        let result = read(
            temp.path(),
            &SecretName::parse("missing").unwrap(),
            &CryptoService::default(),
            |_, _| panic!("must not prompt for a missing secret"),
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("does not exist in HEAD")
        );
        assert!(!repo.commondir().join("over-crypt").exists());
    }

    fn initialize(path: &std::path::Path, bare: bool) -> git2::Repository {
        if bare {
            git2::Repository::init_bare(path).unwrap()
        } else {
            git2::Repository::init(path).unwrap()
        }
    }

    #[rstest::rstest]
    #[case("missing-secret", crate::secrets::ProviderError::Missing)]
    #[case("missing-key", crate::secrets::ProviderError::SessionUnavailable)]
    #[case("stale-key", crate::secrets::ProviderError::SessionUnavailable)]
    #[case("wrong-key", crate::secrets::ProviderError::DecryptionFailed)]
    #[case("corrupt-key", crate::secrets::ProviderError::StoreFailure)]
    #[case("pending-transaction", crate::secrets::ProviderError::StoreFailure)]
    #[case("subdirectory", crate::secrets::ProviderError::StoreFailure)]
    fn immutable_secret_reads_preserve_failure_categories_without_creating_locks(
        #[case] failure: &str,
        #[case] expected: crate::secrets::ProviderError,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let repo = initialize(temp.path(), false);
        let key = RepositoryKey::generate().unwrap();
        publish(&repo, &key, b"private");
        let private = repo.commondir().join("over-crypt");
        let mut root = temp.path().to_path_buf();
        let name = SecretName::parse(if failure == "missing-secret" {
            "missing"
        } else {
            "token"
        })
        .unwrap();
        match failure {
            "stale-key" => access::install(&repo, &RepositoryKey::generate().unwrap()).unwrap(),
            "wrong-key" => {
                let mut impostor = RepositoryKey::generate().unwrap();
                // Public generation labels alone must never authenticate different secret bytes.
                impostor.repository = key.repository;
                impostor.generation = key.generation;
                access::install(&repo, &impostor).unwrap();
            }
            "corrupt-key" => {
                access::install(&repo, &key).unwrap();
                std::fs::write(private.join("key"), b"invalid").unwrap();
            }
            "pending-transaction" => {
                access::install(&repo, &key).unwrap();
                std::fs::write(private.join("transaction.json"), b"{}").unwrap();
            }
            "subdirectory" => {
                root.push("nested");
                std::fs::create_dir(&root).unwrap();
            }
            _ => (),
        }
        let before = std::fs::read(private.join("key")).ok();
        assert_eq!(
            super::read_existing(&root, &name, &CryptoService::default()).unwrap_err(),
            expected
        );
        assert_eq!(std::fs::read(private.join("key")).ok(), before);
        assert!(!private.join("operation.lock").exists());
    }

    #[test]
    fn immutable_secret_reads_distinguish_legacy_stores_from_invalid_git_sources() {
        let temp = tempfile::tempdir().unwrap();
        let name = SecretName::parse("token").unwrap();
        let crypto = CryptoService::default();
        assert_eq!(
            super::read_existing(temp.path(), &name, &crypto).unwrap_err(),
            crate::secrets::ProviderError::StoreFailure
        );
        let repo = initialize(temp.path(), false);
        assert!(
            super::read_existing(temp.path(), &name, &crypto)
                .unwrap()
                .is_none()
        );
        assert!(!repo.commondir().join("over-crypt").exists());
    }

    #[rstest::rstest]
    #[case("commit", false)]
    #[case("tree", false)]
    #[case("blob", false)]
    #[case("tree", true)]
    #[case("blob", true)]
    fn missing_or_corrupt_snapshot_objects_fail_before_acquisition(
        #[case] object: &str,
        #[case] corrupt: bool,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let repo = initialize(temp.path(), true);
        publish(&repo, &RepositoryKey::generate().unwrap(), b"private");
        let commit = repo.head().unwrap().peel_to_commit().unwrap();
        let oid = match object {
            "commit" => commit.id(),
            "tree" => commit.tree_id(),
            "blob" => commit
                .tree()
                .unwrap()
                .get_path(std::path::Path::new(".over/secrets/token"))
                .unwrap()
                .id(),
            _ => unreachable!(),
        };
        let hex = oid.to_string();
        let path = repo.path().join("objects").join(&hex[..2]).join(&hex[2..]);
        drop(commit);
        drop(repo);
        // Reopen after damaging loose storage so libgit2 cannot satisfy reads from its cache.
        std::fs::remove_file(&path).unwrap();
        if corrupt {
            std::fs::write(path, b"not a compressed Git object").unwrap();
        }
        let result = read(
            temp.path(),
            &SecretName::parse("token").unwrap(),
            &CryptoService::default(),
            |_, _| panic!("must not acquire credentials for an unreadable snapshot"),
        );
        assert!(result.is_err());
        assert!(!temp.path().join("over-crypt").exists());
    }

    #[rstest::rstest]
    #[case("symlink")]
    #[case("wrong-type")]
    #[case("malformed-tree")]
    fn invalid_git_tree_entries_fail_before_acquisition(#[case] invalid: &str) {
        let temp = tempfile::tempdir().unwrap();
        let repo = initialize(temp.path(), true);
        publish(&repo, &RepositoryKey::generate().unwrap(), b"private");
        let parent = repo.head().unwrap().peel_to_commit().unwrap();
        let root = parent.tree().unwrap();
        let administration = root.get_path(std::path::Path::new(".over")).unwrap();
        let administration = repo.find_tree(administration.id()).unwrap();
        let secrets = administration.get_name("secrets").unwrap();
        let entry = repo.find_tree(secrets.id()).unwrap();
        let token = entry.get_name("token").unwrap();
        let oid = if invalid == "wrong-type" {
            secrets.id()
        } else {
            token.id()
        };
        let mode = if invalid == "symlink" {
            "120000"
        } else {
            "100644"
        };
        let mut bytes = format!("{mode} token\0").into_bytes();
        bytes.extend_from_slice(oid.as_bytes());
        if invalid == "malformed-tree" {
            bytes.truncate(5);
        }
        // Raw ODB writes bypass treebuilder's type checks to model hostile committed data.
        let secrets = repo
            .odb()
            .unwrap()
            .write(git2::ObjectType::Tree, &bytes)
            .unwrap();
        let mut builder = repo.treebuilder(Some(&administration)).unwrap();
        builder.insert("secrets", secrets, 0o040000).unwrap();
        let mut root_builder = repo.treebuilder(Some(&root)).unwrap();
        root_builder
            .insert(".over", builder.write().unwrap(), 0o040000)
            .unwrap();
        let tree = repo.find_tree(root_builder.write().unwrap()).unwrap();
        let signature = git2::Signature::now("Snapshot test", "snapshot@example.invalid").unwrap();
        repo.commit(
            Some("HEAD"),
            &signature,
            &signature,
            "invalid tree",
            &tree,
            &[&parent],
        )
        .unwrap();
        let result = read(
            temp.path(),
            &SecretName::parse("token").unwrap(),
            &CryptoService::default(),
            |_, _| panic!("must not acquire credentials for an invalid Git tree"),
        );
        assert!(result.is_err());
    }
}
