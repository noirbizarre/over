use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use anyhow::Result;
use dirs::home_dir;

/// Lock a mutex that guards a cache or a set of flags, ignoring poisoning.
///
/// Every mutex in this project guards state that is only inserted into or
/// replaced as a whole, so a panic in another thread cannot leave it half
/// written. Failing every later read of a cache because one thread panicked
/// would turn a single failure into many unrelated ones.
pub fn lock_ignoring_poison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Resolve the over home directory.
///
/// Uses `explicit` if provided, otherwise falls back to `~/.dotfiles`.
pub fn resolve_home(explicit: Option<&PathBuf>) -> Result<PathBuf> {
    if let Some(home) = explicit {
        // Invocation-relative CLI paths must become stable roots before configuration is resolved.
        crate::overlays::mapping::absolute(home)
    } else {
        let default = home_dir()
            .ok_or_else(|| anyhow::anyhow!("could not determine home directory"))?
            .join(".dotfiles");
        Ok(default)
    }
}

// Shorten a path by replacing the home directory with ~
pub fn short_path(path: &str) -> String {
    short_path_in(path, home_dir().as_deref())
}

fn short_path_in(path: &str, home: Option<&Path>) -> String {
    let Some(home_path) = home else {
        return path.to_string();
    };
    let p = Path::new(path);
    if let Ok(suffix) = p.strip_prefix(home_path) {
        if suffix.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~{}{}", std::path::MAIN_SEPARATOR, suffix.display())
        }
    } else {
        path.to_string()
    }
}

/// Parse a single `KEY=value` line from `/etc/os-release`-formatted content,
/// stripping surrounding quotes (values are often quoted, e.g. `NAME="Ubuntu"`).
fn parse_os_release_field(content: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    content
        .lines()
        .find_map(|line| line.strip_prefix(prefix.as_str()))
        .map(|value| value.trim_matches('"').to_string())
}

/// Distro ID (e.g. `"ubuntu"`, `"arch"`) for `machine.distro` templates.
/// Memoized because machine facts must remain consistent within an invocation.
pub fn detect_linux_distro_id() -> Option<String> {
    static DISTRO_ID: OnceLock<Option<String>> = OnceLock::new();
    DISTRO_ID
        .get_or_init(|| {
            let content = fs::read_to_string("/etc/os-release").ok()?;
            parse_os_release_field(&content, "ID")
        })
        .clone()
}

/// Human-readable distro name (e.g. `"Ubuntu"`, `"Arch Linux"`) from
/// `/etc/os-release`, exposed to templates as `machine.distro_name`.
pub fn detect_linux_distro_name() -> Option<String> {
    static DISTRO_NAME: OnceLock<Option<String>> = OnceLock::new();
    DISTRO_NAME
        .get_or_init(|| {
            let content = fs::read_to_string("/etc/os-release").ok()?;
            parse_os_release_field(&content, "NAME")
        })
        .clone()
}

/// Variables with which a parent Git process (a hook, an alias) points commands
/// at its own repository, index or objects. Every Git subprocess that names its
/// repository itself removes them.
pub(crate) const GIT_ROUTING_VARIABLES: [&str; 7] = [
    "GIT_DIR",
    "GIT_COMMON_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
];

/// `None` when the path does not exist; every other failure stays an error.
pub(crate) fn found<T>(result: std::io::Result<T>) -> std::io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The permission bits of a file, where the platform has them.
pub(crate) fn permission_bits(metadata: &std::fs::Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        Some(metadata.permissions().mode() & 0o7777)
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

/// An index entry carrying no filesystem stat data, so Git re-reads the file to compare it.
pub(crate) fn index_entry(path: Vec<u8>, id: git2::Oid, mode: u32) -> git2::IndexEntry {
    git2::IndexEntry {
        ctime: git2::IndexTime::new(0, 0),
        mtime: git2::IndexTime::new(0, 0),
        dev: 0,
        ino: 0,
        mode,
        uid: 0,
        gid: 0,
        file_size: 0,
        id,
        flags: 0,
        flags_extended: 0,
        path,
    }
}

/// Expand a tilde prefix in a path string to the home directory.
pub fn expand_tilde(s: &str) -> PathBuf {
    if let Some(rest) = s.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    } else if s == "~"
        && let Some(home) = dirs::home_dir()
    {
        return home;
    }
    PathBuf::from(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::*;

    fn home() -> String {
        let h = home_dir().unwrap();
        h.to_str().unwrap().to_string()
    }

    #[rstest]
    #[case("/home/alice", "~")]
    #[case("/home/alice/.config", &format!("~{}.config", std::path::MAIN_SEPARATOR))]
    #[case("/home/alice-other/file", "/home/alice-other/file")]
    #[case("/backup/home/alice/file", "/backup/home/alice/file")]
    #[case("/tmp/file", "/tmp/file")]
    #[case("relative/file", "relative/file")]
    #[case("~/file", "~/file")]
    #[case("", "")]
    fn only_paths_with_the_home_component_prefix_are_abbreviated(
        #[case] input: &str,
        #[case] expected: &str,
    ) {
        assert_eq!(
            short_path_in(input, Some(Path::new("/home/alice"))),
            expected
        );
    }

    #[test]
    fn an_unknown_home_preserves_paths() {
        assert_eq!(short_path_in("/home/alice/a", None), "/home/alice/a");
    }

    #[test]
    fn home_names_with_spaces_and_unicode_are_matched_as_a_whole() {
        assert_eq!(
            short_path_in("/home/文 件/a", Some(Path::new("/home/文 件"))),
            format!("~{}a", std::path::MAIN_SEPARATOR)
        );
    }

    #[cfg(windows)]
    #[test]
    fn native_windows_paths_are_abbreviated() {
        let home = Path::new(r"C:\Users\alice");
        assert_eq!(short_path_in(r"C:\Users\alice\a", Some(home)), r"~\a");
    }

    #[test]
    fn a_home_with_a_trailing_separator_keeps_the_child_separator() {
        assert_eq!(
            short_path_in("/home/alice/a", Some(Path::new("/home/alice/"))),
            format!("~{}a", std::path::MAIN_SEPARATOR)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_backslash_in_a_unix_sibling_name_is_not_a_separator() {
        assert_eq!(
            short_path_in(r"/home/alice\other/a", Some(Path::new("/home/alice"))),
            r"/home/alice\other/a"
        );
    }

    #[rstest]
    #[case::home_dir(&home(), "~")]
    #[case::home_dir_with_path(&format!("{}/.config", home()), &format!("~{}.config", std::path::MAIN_SEPARATOR))]
    #[case::outside_home("/tmp", "/tmp")]
    fn short_path_replaces_home_directory_with_tilde(#[case] path: &str, #[case] expected: &str) {
        assert_eq!(short_path(path), expected.to_string());
    }

    #[test]
    fn short_path_shortens_deeply_nested_home_paths() {
        let h = home();
        let path = format!("{}/a/b/c/d/e/f.txt", h);
        let result = short_path(&path);
        assert_eq!(
            result,
            format!("~{}a/b/c/d/e/f.txt", std::path::MAIN_SEPARATOR)
        );
    }

    #[test]
    fn short_path_of_empty_string_returns_empty_string() {
        let result = short_path("");
        assert_eq!(result, "");
    }

    #[test]
    fn resolve_home_with_explicit_path() {
        let explicit = std::env::temp_dir().join("custom-over");
        let result = resolve_home(Some(&explicit)).unwrap();
        assert_eq!(result, explicit);
    }

    #[test]
    fn resolve_home_defaults_to_dotfiles() {
        let result = resolve_home(None).unwrap();
        let expected = home_dir().unwrap().join(".dotfiles");
        assert_eq!(result, expected);
    }

    #[test]
    fn parse_os_release_field_extracts_quoted_and_unquoted_values() {
        let content = "ID=ubuntu\nNAME=\"Ubuntu\"\nVERSION_ID=\"22.04\"\n";
        assert_eq!(
            parse_os_release_field(content, "ID"),
            Some("ubuntu".to_string())
        );
        assert_eq!(
            parse_os_release_field(content, "NAME"),
            Some("Ubuntu".to_string())
        );
    }

    #[test]
    fn parse_os_release_field_missing_key_returns_none() {
        let content = "ID=arch\n";
        assert_eq!(parse_os_release_field(content, "NAME"), None);
    }
}
