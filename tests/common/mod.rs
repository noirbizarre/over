//! Helpers shared by integration tests that run Git filters.

// Each test crate includes this module and uses only part of it.
#![allow(dead_code)]

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

/// `PATH` with the directory of the binary under test first.
///
/// Git runs the `over` command recorded in the filter configuration through
/// `PATH`. Without this, the tests would run whichever `over` is installed on
/// the machine, or fail on a machine that has none.
pub fn path_with_over() -> OsString {
    let binary = assert_cmd::cargo::cargo_bin!("over");
    // The binary always has a parent directory; an empty `PATH` entry would mean the
    // current directory instead.
    let directory = binary
        .parent()
        .expect("the over binary has a parent directory");
    let mut paths = vec![directory.to_path_buf()];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    std::env::join_paths(paths).expect("PATH entries contain no separator")
}

/// A command that runs the binary under test with that binary resolvable as `over`.
pub fn over_command() -> Command {
    let mut command = Command::new(Path::new(assert_cmd::cargo::cargo_bin!("over")));
    command.env("PATH", path_with_over());
    command
}

/// A `git` command whose filters can run the binary under test as `over`.
pub fn git_command() -> Command {
    let mut command = Command::new("git");
    command.env("PATH", path_with_over());
    command
}

/// The index as virtual checkout commands see it: what Over staged is kept apart from the
/// source repository's own index, so assertions about staging cannot read that one.
pub fn staged_index(repo: &git2::Repository) -> git2::Index {
    let Ok(staged) = repo.refname_to_id("refs/worktree/over/staged") else {
        let mut index = repo.index().unwrap();
        index.read(true).unwrap();
        return index;
    };
    let tree = repo.find_commit(staged).unwrap().tree().unwrap();
    let mut index = git2::Index::new().unwrap();
    index.read_tree(&tree).unwrap();
    index
}

/// Point a `git` command that reads the index at what Over staged, when it staged anything.
/// Commands that write are left on the source index: tests use them to set up their state.
pub fn read_staged(command: &mut Command, source: &Path, args: &[&str]) {
    if !matches!(args.first(), Some(&("show" | "ls-files" | "diff"))) {
        return;
    }
    if let Ok(repo) = git2::Repository::discover(source) {
        let staged = repo.path().join("over").join("index");
        if staged.exists() {
            command.env("GIT_INDEX_FILE", staged);
        }
    }
}

/// Make every reference update fail, standing in for another process holding the lock.
pub fn refuse_reference_updates(source: &Path) -> std::path::PathBuf {
    let repo = git2::Repository::open(source).unwrap();
    let hook = repo.path().join("hooks/reference-transaction");
    write_hook(&hook, "#!/bin/sh\n[ \"$1\" != prepared ]\n");
    hook
}

fn write_hook(hook: &Path, script: &str) {
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(hook, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Where `over commit` records this machine's commits.
pub fn host_tip(repo: &git2::Repository) -> git2::Commit<'_> {
    let mut branches = repo.references_glob("refs/heads/host/*").unwrap();
    branches.next().unwrap().unwrap().peel_to_commit().unwrap()
}

/// Fast-forward `HEAD` after every `over commit`, as `over sync` would, for tests about
/// what a commit records rather than about when it reaches the source files.
pub fn integrate_on_commit(source: &Path) {
    let repo = git2::Repository::open(source).unwrap();
    write_hook(
        &repo.path().join("hooks/post-commit"),
        // Over's private index must not leak into the merge.
        "#!/bin/sh\nunset GIT_INDEX_FILE\n\
         branch=$(git for-each-ref --format='%(refname)' refs/heads/host/)\n\
         [ -z \"$branch\" ] || git merge --quiet --ff-only --no-autostash \"$branch\"\n",
    );
}

/// Stage every file and commit on top of `HEAD`, if it exists yet.
#[allow(dead_code)]
pub fn commit_all(repo: &git2::Repository, message: &str) {
    let signature = git2::Signature::now("Test", "test@example.com").unwrap();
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

/// Fail with everything the command printed unless it succeeded.
#[allow(dead_code)]
pub fn checked(output: std::process::Output) -> std::process::Output {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// Write a secret in the historical passphrase format, which `over secret add` no longer
/// creates but existing stores still hold.
pub fn legacy_secret(home: &Path, name: &str, value: &[u8], passphrase: &str) {
    use std::io::Write;

    let store = home.join(".over/secrets");
    std::fs::create_dir_all(&store).unwrap();
    let encryptor = age::Encryptor::with_user_passphrase(passphrase.to_owned().into());
    let mut ciphertext = Vec::new();
    let mut writer = encryptor.wrap_output(&mut ciphertext).unwrap();
    writer.write_all(value).unwrap();
    writer.finish().unwrap();
    std::fs::write(store.join(format!("{name}.age")), ciphertext).unwrap();
}
