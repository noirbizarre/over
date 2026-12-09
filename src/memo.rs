//! Results that stay valid for the length of one read-only command.
//!
//! `over doctor` and `over lint` build the desired state of every overlay, and
//! overlays share dependencies. Without a memo, each overlay resolved the same
//! target paths (a `realpath`-style walk of every ancestor) and re-read the same
//! checkout state file again, once per entry and per overlay.
//!
//! A memo exists only while a [`Scope`] is alive. A command that writes to the
//! paths it resolves must not open one, because a cached answer would no longer
//! describe the file system. Outside a scope every lookup computes its value
//! and stores nothing, so commands that do not opt in behave as before.

use std::any::Any;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use anyhow::Result;

type Key = (&'static str, PathBuf);

#[derive(Default)]
struct Memo {
    /// Open scopes: a nested command shares its caller's memo instead of
    /// clearing it when it finishes.
    depth: usize,
    values: HashMap<Key, Arc<dyn Any + Send + Sync>>,
}

// `HashMap::new` is not usable in a plain `static`, so build it on first use.
static MEMO: LazyLock<Mutex<Memo>> = LazyLock::new(Default::default);

fn memo() -> MutexGuard<'static, Memo> {
    // A panic elsewhere cannot leave the map half-written, so a poisoned lock
    // is still safe to use.
    MEMO.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Keeps the memo alive; dropping the last open scope discards every value.
#[must_use = "the memo is discarded as soon as the scope is dropped"]
pub struct Scope(());

/// Start memoizing path resolutions and state reads until the scope is dropped.
pub fn enter() -> Scope {
    memo().depth += 1;
    Scope(())
}

impl Drop for Scope {
    fn drop(&mut self) {
        let mut memo = memo();
        memo.depth -= 1;
        if memo.depth == 0 {
            memo.values.clear();
        }
    }
}

/// The value remembered for `(kind, key)`, if a scope is open and holds one.
pub fn recall<T: Send + Sync + 'static>(kind: &'static str, key: &Path) -> Option<Arc<T>> {
    let memo = memo();
    if memo.depth == 0 {
        return None;
    }
    memo.values
        .get(&(kind, key.to_path_buf()))
        .and_then(|value| value.clone().downcast::<T>().ok())
}

/// Remember `value` for `(kind, key)` while a scope is open; otherwise do nothing.
pub fn remember<T: Send + Sync + 'static>(kind: &'static str, key: &Path, value: T) {
    let mut memo = memo();
    if memo.depth > 0 {
        memo.values
            .insert((kind, key.to_path_buf()), Arc::new(value));
    }
}

/// Return the value remembered for `(kind, key)`, computing it on first use.
///
/// `kind` names what is cached so that unrelated lookups of one path (for
/// example its physical path and its state key) never share an entry. Failures
/// are not remembered: they are recomputed, so the caller sees the same error.
/// The lock is not held while computing, because a computation may itself look
/// up other memoized values.
pub fn cached<T: Send + Sync + 'static>(
    kind: &'static str,
    key: &Path,
    compute: impl FnOnce() -> Result<T>,
) -> Result<Arc<T>> {
    let key = (kind, key.to_path_buf());
    {
        let memo = memo();
        if memo.depth == 0 {
            drop(memo);
            return compute().map(Arc::new);
        }
        if let Some(value) = memo.values.get(&key)
            && let Ok(value) = value.clone().downcast::<T>()
        {
            return Ok(value);
        }
    }
    let value = Arc::new(compute()?);
    let mut memo = memo();
    // A scope may have closed while computing; only remember inside one.
    if memo.depth > 0 {
        memo.values.insert(key, value.clone());
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    // Each test runs in its own process under nextest, so the shared memo cannot
    // be touched by another test; distinct kinds still keep the cases independent.
    fn count_calls(kind: &'static str, path: &str, calls: &Cell<u32>) -> u32 {
        *cached(kind, Path::new(path), || {
            calls.set(calls.get() + 1);
            Ok(calls.get())
        })
        .unwrap()
    }

    #[test]
    fn without_a_scope_every_lookup_computes_again() {
        let calls = Cell::new(0);
        assert_eq!(count_calls("no-scope", "/a", &calls), 1);
        assert_eq!(count_calls("no-scope", "/a", &calls), 2);
    }

    #[test]
    fn inside_a_scope_a_value_is_computed_once_per_kind_and_path() {
        let calls = Cell::new(0);
        let _scope = enter();
        assert_eq!(count_calls("once", "/a", &calls), 1);
        assert_eq!(count_calls("once", "/a", &calls), 1);
        // A different path or kind is a different question.
        assert_eq!(count_calls("once", "/b", &calls), 2);
        assert_eq!(count_calls("other", "/a", &calls), 3);
    }

    #[test]
    fn leaving_the_last_scope_forgets_every_value() {
        let calls = Cell::new(0);
        {
            let _outer = enter();
            {
                let _inner = enter();
                count_calls("forget", "/a", &calls);
            }
            // The inner scope closing must not clear what its caller still relies on.
            assert_eq!(count_calls("forget", "/a", &calls), 1);
        }
        assert_eq!(count_calls("forget", "/a", &calls), 2);
    }

    #[test]
    fn a_failure_is_not_remembered() {
        let _scope = enter();
        let attempts = Cell::new(0);
        for _ in 0..2 {
            let result: Result<Arc<u8>> = cached("failure", Path::new("/a"), || {
                attempts.set(attempts.get() + 1);
                anyhow::bail!("unreadable")
            });
            assert!(result.is_err());
        }
        assert_eq!(attempts.get(), 2);
    }

    #[test]
    fn recall_only_returns_what_was_remembered_inside_a_scope() {
        remember("recall", Path::new("/a"), 1_u8);
        assert!(recall::<u8>("recall", Path::new("/a")).is_none());
        let _scope = enter();
        assert!(recall::<u8>("recall", Path::new("/a")).is_none());
        remember("recall", Path::new("/a"), 7_u8);
        assert_eq!(*recall::<u8>("recall", Path::new("/a")).unwrap(), 7);
    }
}
