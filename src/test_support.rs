//! Fixtures shared by the unit tests.

use std::path::Path;

use git2::{Repository, Signature};
use tempfile::TempDir;

/// Point XDG state at a fresh directory for as long as the returned guard lives.
///
/// nextest runs every test in its own process, so the variable cannot leak into
/// another test.
pub(crate) fn isolate_xdg_state() -> TempDir {
    let tmp = TempDir::new().unwrap();
    // SAFETY: the test process is single-threaded when its fixtures are built.
    unsafe { std::env::set_var("XDG_STATE_HOME", tmp.path()) };
    tmp
}

/// Initialize a repository at `path` and commit whatever is already there.
pub(crate) fn init_committed_repo(path: &Path) -> Repository {
    let repo = Repository::init(path).unwrap();
    let mut config = repo.config().unwrap();
    config.set_str("user.name", "Test").unwrap();
    config.set_str("user.email", "test@test.com").unwrap();
    drop(config);
    commit_all(&repo, "initial");
    repo
}

/// Stage every file and commit on top of `HEAD`, if it exists yet.
pub(crate) fn commit_all(repo: &Repository, message: &str) {
    let signature = Signature::now("Test", "test@test.com").unwrap();
    let mut index = repo.index().unwrap();
    index
        .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let parent = repo.head().ok().map(|head| head.peel_to_commit().unwrap());
    let parents: Vec<_> = parent.iter().collect();
    repo.commit(
        Some("HEAD"),
        &signature,
        &signature,
        message,
        &tree,
        &parents,
    )
    .unwrap();
}

/// Re-run a cwd-sensitive test alone, including when libtest runs tests in parallel.
pub(crate) fn run_in_isolated_process() -> bool {
    const CHILD: &str = "OVER_CLI_ISOLATED_TEST";
    let thread = std::thread::current();
    let name = thread.name().expect("test thread has a name");
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return false;
    }
    let temp = assert_fs::TempDir::new().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env(CHILD, name)
        // Set process-global inputs before any child runtime threads start.
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .current_dir(temp.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{name}:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    true
}
