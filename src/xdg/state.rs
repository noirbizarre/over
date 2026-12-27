//! Versioned, atomic, locked persistence boundary for files under
//! `$XDG_STATE_HOME/over`.
//!
//! This module provides the generic mechanics for consumers such as
//! repository/worktree associations, built on [`StateFile`]. Rules enforced here,
//! per the XDG state contract:
//!
//! - every document is versioned, so a mismatched on-disk schema is either
//!   migrated or rejected loudly, never silently misread;
//! - writes are atomic (temp file + rename), so a crash mid-write can never
//!   leave a half-written document behind;
//! - updates take an exclusive advisory lock and hold it for the whole
//!   read-modify-write, so concurrent updates are not lost;
//! - [`StateFile::inspect`] and [`StateFile::inspect_blocking`] are lock-free,
//!   read-only inspections of an atomic old-or-new snapshot. They create no
//!   lock file or state directory and migrate older schemas only in memory.

use std::fs;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::PathBuf;
// `std::fs::File::lock`/`lock_shared`/`unlock` (stable since Rust 1.89) give
// us advisory `flock`/`LockFileEx` locking natively, so no extra dependency
// (e.g. `fs4`) is needed here.

use anyhow::{Context as _, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// A document that can be persisted under `$XDG_STATE_HOME/over`.
///
/// `Default` is required because a missing state file is a normal, expected
/// condition (first run, or the user deleted it): reading it
/// returns `T::default()` rather than an error.
pub trait VersionedState: Serialize + DeserializeOwned + Default {
    /// Current on-disk schema version for this document.
    const VERSION: u32;

    /// Upgrades an older, raw on-disk document to the current shape.
    ///
    /// The default implementation refuses every version, so implementors
    /// only need to add a match arm the day they actually introduce a new
    /// schema; until then, an unreadable file fails loudly instead of the
    /// migration boundary silently doing nothing.
    fn migrate(version: u32, _raw: toml::Value) -> Result<Self> {
        anyhow::bail!("cannot migrate state from unknown schema version {version}")
    }
}

/// On-disk envelope: `{ version = N, [state] ... }`.
///
/// Kept separate from `T` so a version mismatch can be detected (and
/// migrated) *before* attempting to deserialize the body as the current
/// shape.
#[derive(serde::Deserialize)]
struct RawEnvelope {
    version: u32,
    state: toml::Value,
}

#[derive(Serialize)]
struct Envelope<'a, T> {
    version: u32,
    state: &'a T,
}

/// A single versioned, atomically-written, lock-protected state document.
pub struct StateFile<T> {
    path: PathBuf,
    _marker: std::marker::PhantomData<T>,
}

impl<T> StateFile<T>
where
    T: VersionedState + Send + 'static,
{
    /// Points at `path` (not required to exist yet).
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            _marker: std::marker::PhantomData,
        }
    }

    /// Location of the document, used to key memoized reads.
    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Advisory lock sentinel next to `path`.
    ///
    /// A dedicated file (rather than locking `path` itself) so the state
    /// file can always be replaced with `rename` without disturbing an
    /// in-progress lock on the old inode.
    fn lock_path(&self) -> PathBuf {
        let mut lock_path = self.path.clone().into_os_string();
        lock_path.push(".lock");
        lock_path.into()
    }

    /// Read an atomic old-or-new snapshot without creating a lock or state directory.
    /// Migrations run only in memory; writers still serialize atomic replacements.
    pub fn inspect_blocking(&self) -> Result<T> {
        Self::read(&self.path)
    }

    /// Async snapshot counterpart for inspection that must remain strictly read-only.
    pub async fn inspect(&self) -> Result<T> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || Self::read(&path)).await?
    }

    /// Locked read-modify-write: loads the current document (or its
    /// default), lets `mutate` update it in place, then saves it — all
    /// inside a single critical section, so concurrent callers can't
    /// interleave and lose an update.
    pub async fn update(
        &self,
        mutate: impl FnOnce(&mut T) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let file = Self::new(&self.path);
        // The lock calls block, and the lock must not be held across an `.await`.
        tokio::task::spawn_blocking(move || file.update_blocking(mutate)).await?
    }

    /// Blocking counterpart for transactional Git workers which already run off-runtime.
    pub(crate) fn update_blocking(&self, mutate: impl FnOnce(&mut T) -> Result<()>) -> Result<()> {
        let lock_path = self.lock_path();
        let lock_file = Self::open_lock_file(&lock_path)?;
        // Released when `lock_file` is dropped.
        lock_file
            .lock()
            .with_context(|| format!("failed to lock {}", lock_path.display()))?;
        let mut state = Self::read(&self.path)?;
        mutate(&mut state)?;
        Self::write_atomic(&self.path, &state)
    }

    /// Opens (creating if needed) the lock sentinel file, creating its
    /// parent directory first since XDG state dirs aren't guaranteed to
    /// pre-exist.
    fn open_lock_file(lock_path: &std::path::Path) -> Result<fs::File> {
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(lock_path)
            .with_context(|| format!("failed to open lock file {}", lock_path.display()))
    }

    /// Reads and parses the document, applying [`VersionedState::migrate`]
    /// if it was written by an older schema version. Missing file → default.
    fn read(path: &std::path::Path) -> Result<T> {
        let contents = match fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(T::default()),
            Err(err) => {
                return Err(err).with_context(|| format!("failed to read {}", path.display()));
            }
        };
        let raw: RawEnvelope = toml::from_str(&contents)
            .with_context(|| format!("failed to parse state file {}", path.display()))?;

        match raw.version.cmp(&T::VERSION) {
            std::cmp::Ordering::Equal => raw
                .state
                .try_into()
                .with_context(|| format!("failed to decode state file {}", path.display())),
            std::cmp::Ordering::Less => T::migrate(raw.version, raw.state).with_context(|| {
                format!(
                    "failed to migrate state file {} from schema v{} to v{}",
                    path.display(),
                    raw.version,
                    T::VERSION
                )
            }),
            std::cmp::Ordering::Greater => anyhow::bail!(
                "state file {} was written by a newer version of over (schema v{}, expected v{}); refusing to read it",
                path.display(),
                raw.version,
                T::VERSION
            ),
        }
    }

    /// Serializes `value` and atomically replaces `path`: write and flush a sibling
    /// temp file in the same directory (so `rename` stays on one
    /// filesystem), then rename over the target.
    fn write_atomic(path: &std::path::Path, value: &T) -> Result<()> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;

        let envelope = Envelope {
            version: T::VERSION,
            state: value,
        };
        let contents = toml::to_string_pretty(&envelope)
            .context("failed to serialize state document to TOML")?;

        // Removed on drop, so a failed write leaves no temporary file behind.
        let mut file = tempfile::Builder::new()
            .prefix(".state.tmp-")
            .tempfile_in(parent)
            .with_context(|| {
                format!("failed to create a temporary file in {}", parent.display())
            })?;
        file.write_all(contents.as_bytes())
            .and_then(|()| file.as_file().sync_all())
            .with_context(|| format!("failed to write {}", file.path().display()))?;
        file.persist(path)
            .map_err(|error| error.error)
            .with_context(|| format!("failed to atomically replace {}", path.display()))?;
        // The rename itself is lost in a power cut unless the directory is flushed too.
        #[cfg(unix)]
        fs::File::open(parent)
            .and_then(|directory| directory.sync_all())
            .with_context(|| format!("failed to flush {}", parent.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
    struct Counter {
        count: u32,
    }

    impl VersionedState for Counter {
        const VERSION: u32 = 1;
    }

    #[tokio::test]
    async fn snapshot_reads_never_create_missing_state_directories_or_locks() {
        let tmp = tempfile::tempdir().unwrap();
        let state: StateFile<Counter> = StateFile::new(tmp.path().join("absent/state.toml"));
        assert_eq!(state.inspect_blocking().unwrap(), Counter::default());
        assert_eq!(state.inspect().await.unwrap(), Counter::default());
        assert!(!tmp.path().join("absent").exists());
    }

    #[test]
    fn inspecting_legacy_state_migrates_only_in_memory_without_creating_a_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.toml");
        let contents = "version = 1\n[state]\ncount = 7\n";
        fs::write(&path, contents).unwrap();
        let state: StateFile<Migrated> = StateFile::new(&path);
        assert_eq!(state.inspect_blocking().unwrap().count, 7);
        assert_eq!(fs::read_to_string(path).unwrap(), contents);
        assert!(!state.lock_path().exists());
    }

    #[rstest::rstest]
    #[case("not valid toml")]
    #[case("version = 99\n[state]\ncount = 7\n")]
    fn inspecting_invalid_or_newer_state_fails_without_writing(#[case] contents: &str) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.toml");
        fs::write(&path, contents).unwrap();
        let state: StateFile<Counter> = StateFile::new(&path);
        assert!(state.inspect_blocking().is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), contents);
        assert!(!state.lock_path().exists());
    }

    #[test]
    fn a_missing_file_reads_as_the_default() {
        let tmp = tempfile::tempdir().unwrap();
        let state_file: StateFile<Counter> = StateFile::new(tmp.path().join("state.toml"));
        assert_eq!(state_file.inspect_blocking().unwrap(), Counter::default());
    }

    #[derive(Debug, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
    struct Migrated {
        count: u32,
        // Introduced in v2; migrated-from-v1 documents get the default.
        label: String,
    }

    impl VersionedState for Migrated {
        const VERSION: u32 = 2;

        fn migrate(version: u32, raw: toml::Value) -> Result<Self> {
            if version != 1 {
                anyhow::bail!("cannot migrate state from unknown schema version {version}");
            }
            let old: Counter = raw.try_into()?;
            Ok(Migrated {
                count: old.count,
                label: String::new(),
            })
        }
    }

    #[test]
    fn an_older_schema_version_is_migrated() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.toml");
        fs::write(&path, "version = 1\n\n[state]\ncount = 7\n").unwrap();
        let state_file: StateFile<Migrated> = StateFile::new(path);

        let value = state_file.inspect_blocking().unwrap();

        assert_eq!(
            value,
            Migrated {
                count: 7,
                label: String::new()
            }
        );
    }

    #[test]
    fn a_newer_schema_version_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.toml");
        fs::write(&path, "version = 99\n\n[state]\ncount = 1\n").unwrap();
        let state_file: StateFile<Counter> = StateFile::new(path);

        let err = state_file.inspect_blocking().unwrap_err();

        assert!(err.to_string().contains("newer version"));
    }

    #[tokio::test]
    async fn concurrent_updates_are_serialized_and_none_are_lost() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.toml");
        let a: StateFile<Counter> = StateFile::new(path.clone());
        let b: StateFile<Counter> = StateFile::new(path);

        let (r1, r2) = tokio::join!(
            a.update(|s| {
                s.count += 1;
                Ok(())
            }),
            b.update(|s| {
                s.count += 1;
                Ok(())
            })
        );
        r1.unwrap();
        r2.unwrap();

        let value = a.inspect_blocking().unwrap();
        assert_eq!(value.count, 2);
    }
}
