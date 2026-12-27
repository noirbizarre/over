//! Each virtual checkout tracks its own source branch: `over branch` and `over switch`.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use rstest::rstest;
use tempfile::TempDir;

struct Fixture {
    temp: TempDir,
    source: PathBuf,
    home: PathBuf,
}

impl Fixture {
    /// Two applied checkout overlays, `a` and `b`, on `main`.
    fn applied() -> Self {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source");
        let home = temp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        for name in ["a", "b"] {
            fs::create_dir_all(source.join(name)).unwrap();
            fs::write(
                source.join(name).join("over.toml"),
                format!(
                    "mode = 'checkout'\ntarget = {:?}\n",
                    home.join(name).to_string_lossy()
                ),
            )
            .unwrap();
            fs::write(source.join(name).join("file"), "main\n").unwrap();
        }
        let fixture = Self { temp, source, home };
        fixture.git(&["init", "-q", "-b", "main"]);
        fixture.git(&["config", "core.autocrlf", "false"]);
        fixture.git(&["add", "."]);
        fixture.git(&["commit", "-qm", "initial"]);
        fixture.ok(&["apply", "a", "--no-prompt"]);
        fixture.ok(&["apply", "b", "--no-prompt"]);
        fixture
    }

    /// Adds `feature`, where both overlays' files differ from `main`.
    fn with_feature() -> Self {
        let fixture = Self::applied();
        fixture.git(&["switch", "-qc", "feature"]);
        fs::write(fixture.source.join("a/file"), "feature\n").unwrap();
        fs::write(fixture.source.join("b/file"), "feature\n").unwrap();
        fixture.git(&["commit", "-qam", "feature change"]);
        fixture.git(&["switch", "-q", "main"]);
        fixture
    }

    fn environment(&self, command: &mut std::process::Command) {
        command
            .env("XDG_STATE_HOME", self.temp.path().join("state"))
            .env("HOME", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Branch")
            .env("GIT_AUTHOR_EMAIL", "branch@example.invalid")
            .env("GIT_COMMITTER_NAME", "Branch")
            .env("GIT_COMMITTER_EMAIL", "branch@example.invalid")
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("GIT_INDEX_FILE");
    }

    fn git(&self, args: &[&str]) -> String {
        let mut command = common::git_command();
        self.environment(&mut command);
        let output = command
            .current_dir(&self.source)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn over_in(&self, directory: &Path, args: &[&str]) -> (bool, String) {
        let mut command = common::over_command();
        self.environment(&mut command);
        let output = command
            .current_dir(directory)
            .arg("--home")
            .arg(&self.source)
            .args(args)
            .output()
            .unwrap();
        let printed = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (output.status.success(), printed)
    }

    fn over(&self, args: &[&str]) -> (bool, String) {
        self.over_in(self.temp.path(), args)
    }

    fn ok(&self, args: &[&str]) -> String {
        let (success, printed) = self.over(args);
        assert!(success, "over {args:?}: {printed}");
        printed
    }

    /// Stages `a/file` from inside its checkout.
    fn stage(&self) {
        let (success, printed) = self.over_in(&self.home.join("a"), &["add", "file"]);
        assert!(success, "over add: {printed}");
    }

    fn target(&self, overlay: &str) -> String {
        fs::read_to_string(self.home.join(overlay).join("file")).unwrap()
    }

    fn on(&self, branch: &str, path: &str) -> String {
        self.git(&["show", &format!("{branch}:{path}")])
    }

    fn commit_in(&self, overlay: &str, content: &str) {
        fs::write(self.home.join(overlay).join("file"), content).unwrap();
        self.ok(&["commit", overlay, "-m", content.trim(), "--no-prompt"]);
    }
}

#[test]
fn branches_are_listed_without_host_branches_and_created_without_switching() {
    let fixture = Fixture::applied();
    fixture.commit_in("a", "pending\n");

    let (success, printed) = fixture.over_in(&fixture.home.join("a"), &["branch", "-c", "feature"]);
    assert!(success, "{printed}");
    assert!(printed.contains("run over sync first"), "{printed}");

    let (success, listed) = fixture.over_in(&fixture.home.join("a"), &["branch"]);
    assert!(success, "{listed}");
    assert_eq!(listed, "  feature\n* main\n");
    assert_eq!(fixture.target("a"), "pending\n");
}

#[test]
fn switching_without_a_name_moves_only_the_current_overlay() {
    let fixture = Fixture::with_feature();

    let (success, printed) = fixture.over_in(&fixture.home.join("a"), &["switch", "feature"]);

    assert!(success, "{printed}");
    assert_eq!(fixture.target("a"), "feature\n");
    assert_eq!(fixture.target("b"), "main\n");
    // The source repository keeps its own branch and files.
    assert_eq!(fixture.git(&["branch", "--show-current"]), "main\n");
    assert_eq!(
        fs::read_to_string(fixture.source.join("a/file")).unwrap(),
        "main\n"
    );
}

#[test]
fn naming_overlays_does_not_add_the_current_one() {
    let fixture = Fixture::with_feature();

    let (success, printed) = fixture.over_in(&fixture.home.join("a"), &["switch", "feature", "b"]);

    assert!(success, "{printed}");
    assert_eq!(fixture.target("a"), "main\n");
    assert_eq!(fixture.target("b"), "feature\n");
}

#[test]
fn overlays_on_different_branches_are_synchronized_each_against_its_own() {
    let fixture = Fixture::with_feature();
    fixture.ok(&["switch", "feature", "b"]);

    fixture.commit_in("a", "from a\n");
    fixture.commit_in("b", "from b\n");
    fixture.ok(&["sync", "--all", "--no-prompt"]);

    assert_eq!(fixture.on("main", "a/file"), "from a\n");
    assert_eq!(fixture.on("main", "b/file"), "main\n");
    assert_eq!(fixture.on("feature", "b/file"), "from b\n");
    assert_eq!(fixture.on("feature", "a/file"), "feature\n");
    assert_eq!(fixture.target("a"), "from a\n");
    assert_eq!(fixture.target("b"), "from b\n");
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
}

#[test]
fn commits_waiting_on_the_old_branch_are_brought_into_it_before_switching() {
    let fixture = Fixture::with_feature();
    fixture.commit_in("a", "pending\n");

    fixture.ok(&["switch", "feature", "a"]);

    assert_eq!(fixture.on("main", "a/file"), "pending\n");
    assert_eq!(fixture.on("feature", "a/file"), "feature\n");
    assert_eq!(fixture.target("a"), "feature\n");
}

#[test]
fn creating_while_switching_starts_from_the_tracked_branch() {
    let fixture = Fixture::with_feature();
    fixture.ok(&["switch", "feature", "a"]);

    fixture.ok(&["switch", "-c", "next", "a"]);

    assert_eq!(fixture.on("next", "a/file"), "feature\n");
    let (success, listed) = fixture.over_in(&fixture.home.join("a"), &["branch"]);
    assert!(success, "{listed}");
    assert!(listed.contains("* next"), "{listed}");
}

#[test]
fn creating_for_overlays_on_different_branches_is_refused_as_ambiguous() {
    let fixture = Fixture::with_feature();
    fixture.ok(&["switch", "feature", "a"]);

    let (success, printed) = fixture.over(&["switch", "-c", "next", "a", "b"]);

    assert!(!success);
    assert!(printed.contains("feature (a), main (b)"), "{printed}");
    assert!(!fixture.git(&["branch", "--list", "next"]).contains("next"));
}

#[rstest]
#[case::missing_branch(&["switch", "absent", "a", "b"], "does not exist")]
#[case::host_branch(&["switch", "host/elsewhere", "a"], "is a host branch")]
#[case::unknown_overlay(&["switch", "feature", "a", "absent"], "absent")]
#[case::no_directory_on_the_branch(&["switch", "bare", "a"], "would remove its files")]
fn an_invalid_switch_changes_nothing(#[case] args: &[&str], #[case] reason: &str) {
    let fixture = Fixture::with_feature();
    fixture.git(&["switch", "-q", "--orphan", "bare"]);
    fixture.git(&["commit", "-qm", "empty", "--allow-empty"]);
    fixture.git(&["switch", "-qf", "main"]);

    let (success, printed) = fixture.over(args);

    assert!(!success);
    assert!(printed.contains(reason), "{printed}");
    assert_eq!(fixture.target("a"), "main\n");
    assert_eq!(fixture.target("b"), "main\n");
}

#[test]
fn staged_changes_refuse_the_switch() {
    let fixture = Fixture::with_feature();
    fs::write(fixture.home.join("a/file"), "staged\n").unwrap();
    fixture.stage();

    let (success, printed) = fixture.over(&["switch", "feature", "a"]);

    assert!(!success);
    assert!(printed.contains("staged changes"), "{printed}");
    assert_eq!(fixture.target("a"), "staged\n");
}

#[test]
fn a_conflict_keeps_the_switch_so_that_sync_can_finish_it() {
    let fixture = Fixture::with_feature();
    fs::write(fixture.home.join("a/file"), "local\n").unwrap();

    let (success, printed) = fixture.over(&["switch", "feature", "a", "b"]);

    assert!(!success, "{printed}");
    assert_eq!(fixture.target("a"), "local\n");
    // The other overlay is not held back.
    assert_eq!(fixture.target("b"), "feature\n");

    let file = fixture.home.join("a/file");
    fixture.ok(&["restore", "--yes", file.to_str().unwrap()]);
    fixture.ok(&["sync", "a", "--no-prompt"]);
    assert_eq!(fixture.target("a"), "feature\n");
}

#[test]
fn a_tracked_branch_accepts_staging_and_commits() {
    let fixture = Fixture::with_feature();
    fixture.ok(&["switch", "feature", "a"]);
    let file = fixture.home.join("a/file");
    fs::write(&file, "edited\n").unwrap();

    let shown = fixture.ok(&["diff", "a"]);
    assert!(shown.contains("-feature"), "{shown}");
    assert!(shown.contains("+edited"), "{shown}");
    fixture.stage();
    fixture.ok(&["commit", "a", "-m", "on feature", "--no-prompt"]);
    fixture.ok(&["sync", "a", "--no-prompt"]);

    assert_eq!(fixture.on("feature", "a/file"), "edited\n");
    assert_eq!(fixture.on("main", "a/file"), "main\n");
}

#[test]
fn log_starts_at_the_tracked_branch_and_keeps_explicit_ranges() {
    let fixture = Fixture::with_feature();
    let before = fixture.ok(&["log", "--overlay", "a"]);
    assert!(!before.contains("feature change"), "{before}");

    fixture.ok(&["switch", "feature", "a"]);

    let after = fixture.ok(&["log", "--overlay", "a"]);
    assert!(after.contains("feature change"), "{after}");
    let range = fixture.ok(&["log", "--overlay", "a", "main..feature"]);
    assert!(range.contains("feature change"), "{range}");
    assert!(!range.contains("initial"), "{range}");
    // `HEAD` stays the source repository's own, as in Git.
    let head = fixture.ok(&["log", "--overlay", "a", "main.."]);
    assert!(!head.contains("feature change"), "{head}");
}

#[test]
fn a_deleted_tracked_branch_is_reported_and_can_be_replaced() {
    let fixture = Fixture::with_feature();
    fixture.ok(&["switch", "feature", "a"]);
    fixture.git(&["branch", "-qD", "feature"]);

    let (success, printed) = fixture.over(&["sync", "a", "--no-prompt"]);
    assert!(!success);
    assert!(printed.contains("over switch"), "{printed}");

    fixture.ok(&["switch", "main", "a"]);
    assert_eq!(fixture.target("a"), "main\n");
}

#[test]
fn the_remote_default_branch_is_tracked_over_the_checked_out_one() {
    let fixture = Fixture::with_feature();
    fixture.git(&["update-ref", "refs/remotes/origin/main", "main"]);
    fixture.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    fixture.git(&["switch", "-q", "feature"]);

    fixture.ok(&["sync", "a", "--no-prompt"]);

    assert_eq!(fixture.target("a"), "main\n");
}

#[test]
fn staging_on_a_tracked_branch_survives_a_git_switch_and_can_be_undone() {
    let fixture = Fixture::with_feature();
    fixture.ok(&["switch", "feature", "a"]);
    let file = fixture.home.join("a/file");
    fs::write(&file, "staged\n").unwrap();
    fixture.stage();

    fixture.git(&["switch", "-q", "feature"]);
    let shown = fixture.ok(&["diff", "a", "--staged"]);
    assert!(shown.contains("+staged"), "{shown}");

    fixture.ok(&["restore", "--yes", "--staged", file.to_str().unwrap()]);
    assert_eq!(fixture.ok(&["diff", "a", "--staged"]).trim(), "");
    assert_eq!(fs::read_to_string(&file).unwrap(), "staged\n");
}

#[test]
fn moving_a_file_stages_the_rename_on_the_tracked_branch() {
    let fixture = Fixture::with_feature();
    fixture.ok(&["switch", "feature", "a"]);

    let (success, printed) = fixture.over_in(&fixture.home.join("a"), &["mv", "file", "moved"]);
    assert!(success, "{printed}");
    fixture.ok(&["commit", "a", "-m", "rename", "--no-prompt"]);
    fixture.ok(&["sync", "a", "--no-prompt"]);

    assert_eq!(fixture.on("feature", "a/moved"), "feature\n");
    assert_eq!(fixture.on("main", "a/file"), "main\n");
}

#[test]
fn status_compares_a_checkout_with_its_tracked_branch() {
    let fixture = Fixture::with_feature();
    fixture.ok(&["switch", "feature", "a"]);

    let shown = fixture.ok(&["status", "a"]);

    assert!(!shown.contains("behind"), "{shown}");
}

#[test]
fn a_tracked_branch_checked_out_in_another_worktree_is_updated_there() {
    let fixture = Fixture::with_feature();
    let worktree = fixture.temp.path().join("worktree");
    fixture.git(&[
        "worktree",
        "add",
        "-q",
        worktree.to_str().unwrap(),
        "feature",
    ]);
    fixture.ok(&["switch", "feature", "a"]);

    fixture.commit_in("a", "edited\n");
    fixture.ok(&["sync", "a", "--no-prompt"]);

    assert_eq!(
        fs::read_to_string(worktree.join("a/file")).unwrap(),
        "edited\n"
    );
}

#[test]
fn a_renamed_overlay_keeps_its_branch() {
    let fixture = Fixture::with_feature();
    fixture.ok(&["switch", "feature", "a"]);
    // The rename has to exist on both branches: in the source files and on the tracked one.
    for branch in ["feature", "main"] {
        fixture.git(&["switch", "-q", branch]);
        fixture.git(&["mv", "a", "renamed"]);
        fixture.git(&["commit", "-qm", "rename"]);
    }

    fixture.ok(&["sync", "renamed", "--no-prompt"]);

    assert_eq!(fixture.target("a"), "feature\n");
}

#[test]
fn a_branch_with_other_encryption_rules_is_refused() {
    let fixture = Fixture::with_feature();
    fixture.git(&["switch", "-q", "feature"]);
    fs::create_dir_all(fixture.source.join(".over")).unwrap();
    fs::write(fixture.source.join(".over/users"), "someone\n").unwrap();
    fs::write(
        fixture.source.join(".gitattributes"),
        "a/file filter=over\n",
    )
    .unwrap();
    fixture.git(&["add", ".over", ".gitattributes"]);
    fixture.git(&["commit", "-qm", "protect"]);
    fixture.git(&["switch", "-q", "main"]);

    let (success, printed) = fixture.over(&["switch", "feature", "a"]);

    assert!(!success);
    assert!(printed.contains("encryption rules differ"), "{printed}");
    assert_eq!(fixture.target("a"), "main\n");
}

#[rstest]
#[case::add(&["add", "file"])]
#[case::mv(&["mv", "file", "moved"])]
#[case::commit(&["commit", "a", "file", "-m", "leak", "--no-prompt"])]
fn content_is_not_recorded_when_the_tracked_branch_protects_more(#[case] args: &[&str]) {
    let fixture = Fixture::with_feature();
    fixture.ok(&["switch", "feature", "a"]);
    // The rules change after the switch, so `over switch` never compared them.
    fixture.git(&["switch", "-q", "feature"]);
    fs::create_dir_all(fixture.source.join(".over")).unwrap();
    fs::write(fixture.source.join(".over/users"), "someone\n").unwrap();
    fs::write(
        fixture.source.join(".gitattributes"),
        "a/file filter=over\n",
    )
    .unwrap();
    fixture.git(&["add", ".over", ".gitattributes"]);
    fixture.git(&["commit", "-qm", "protect"]);
    fixture.git(&["switch", "-q", "main"]);
    fs::write(fixture.home.join("a/file"), "secret\n").unwrap();

    let (success, printed) = fixture.over_in(&fixture.home.join("a"), args);

    assert!(!success, "{printed}");
    assert!(printed.contains("encryption rules differ"), "{printed}");
    let plaintext = git2::Oid::hash_object(git2::ObjectType::Blob, b"secret\n").unwrap();
    let source = git2::Repository::open(&fixture.source).unwrap();
    assert!(!source.odb().unwrap().exists(plaintext));
}

#[test]
fn switching_outside_any_overlay_never_switches_the_host_overlay() {
    let fixture = Fixture::with_feature();
    fs::write(
        fixture.source.join("over.toml"),
        "host_overlay = 'a'\n[sync]\ndefault_to_host = true\n",
    )
    .unwrap();

    let (success, printed) = fixture.over(&["switch", "feature"]);

    assert!(!success, "{printed}");
    assert!(
        printed.contains("cannot infer the current overlay"),
        "{printed}"
    );
    assert_eq!(fixture.target("a"), "main\n");
}

#[test]
fn a_change_staged_in_the_source_does_not_hold_back_a_switch() {
    let fixture = Fixture::with_feature();
    fs::write(fixture.source.join("a/file"), "staged in the source\n").unwrap();
    fixture.git(&["add", "a/file"]);

    fixture.ok(&["switch", "feature", "a"]);

    assert_eq!(fixture.target("a"), "feature\n");
    // It stays in the index of the branch it was made on.
    assert_eq!(fixture.git(&["show", ":a/file"]), "staged in the source\n");
}

#[rstest]
#[case::sync(&["sync", "a", "--no-prompt"])]
#[case::switch(&["switch", "feature", "a"])]
fn the_host_branch_is_not_rebased_while_a_worktree_has_it_checked_out(#[case] args: &[&str]) {
    let fixture = Fixture::with_feature();
    fixture.commit_in("a", "pending\n");
    // Both branches now have a commit of their own, so the host branch needs a rebase.
    fs::write(fixture.source.join("b/file"), "moved on\n").unwrap();
    fixture.git(&["commit", "-qam", "move main"]);
    let host = fixture.git(&[
        "for-each-ref",
        "--format=%(refname:short)",
        "refs/heads/host/",
    ]);
    let worktree = fixture.temp.path().join("worktree");
    fixture.git(&[
        "worktree",
        "add",
        "-q",
        worktree.to_str().unwrap(),
        host.trim(),
    ]);
    let before = fixture.git(&["rev-parse", host.trim()]);

    let (success, printed) = fixture.over(args);

    assert!(!success, "{printed}");
    assert!(printed.contains("is checked out in"), "{printed}");
    assert_eq!(fixture.git(&["rev-parse", host.trim()]), before);
}

/// Declares `branch` in `overlay`'s descriptor, or the root's when empty.
fn configure(fixture: &Fixture, overlay: &str, branch: &str) {
    let path = fixture.source.join(overlay).join("over.toml");
    let existing = fs::read_to_string(&path).unwrap_or_default();
    fs::write(path, format!("{existing}\nbranch = '{branch}'\n")).unwrap();
}

#[test]
fn a_configured_branch_is_tracked_instead_of_the_automatic_one() {
    let fixture = Fixture::with_feature();
    configure(&fixture, "", "feature");

    fixture.ok(&["sync", "a", "--no-prompt"]);

    assert_eq!(fixture.target("a"), "feature\n");
    // The source repository keeps its own branch.
    assert_eq!(fixture.git(&["branch", "--show-current"]), "main\n");
}

#[test]
fn the_nearest_configured_branch_wins() {
    let fixture = Fixture::with_feature();
    configure(&fixture, "", "feature");
    configure(&fixture, "a", "main");

    fixture.ok(&["sync", "--all", "--no-prompt"]);

    assert_eq!(fixture.target("a"), "main\n");
    assert_eq!(fixture.target("b"), "feature\n");
}

#[test]
fn an_explicit_switch_overrides_the_configured_branch() {
    let fixture = Fixture::with_feature();
    configure(&fixture, "", "feature");

    fixture.ok(&["switch", "main", "a"]);
    fixture.ok(&["sync", "a", "--no-prompt"]);

    assert_eq!(fixture.target("a"), "main\n");
}

#[test]
fn commits_are_recorded_for_the_configured_branch() {
    let fixture = Fixture::with_feature();
    configure(&fixture, "a", "feature");
    fixture.ok(&["sync", "a", "--no-prompt"]);

    fixture.commit_in("a", "edited\n");
    fixture.ok(&["sync", "a", "--no-prompt"]);

    assert_eq!(fixture.on("feature", "a/file"), "edited\n");
    assert_eq!(fixture.on("main", "a/file"), "main\n");
}

#[test]
fn a_yaml_descriptor_configures_the_branch_too() {
    let fixture = Fixture::with_feature();
    fs::write(fixture.source.join("over.yaml"), "branch: feature\n").unwrap();

    fixture.ok(&["sync", "a", "--no-prompt"]);

    assert_eq!(fixture.target("a"), "feature\n");
}

#[test]
fn branches_outside_any_overlay_mark_the_root_default() {
    let fixture = Fixture::with_feature();
    configure(&fixture, "", "feature");

    let listed = fixture.ok(&["branch"]);

    assert!(listed.contains("* feature"), "{listed}");
}

#[rstest]
#[case::missing("absent", "`branch`")]
#[case::without_the_directory("bare", "has no directory 'a'")]
fn an_unusable_configured_branch_changes_nothing(#[case] branch: &str, #[case] reason: &str) {
    let fixture = Fixture::with_feature();
    fixture.git(&["switch", "-q", "--orphan", "bare"]);
    fixture.git(&["commit", "-qm", "empty", "--allow-empty"]);
    fixture.git(&["switch", "-qf", "main"]);
    configure(&fixture, "a", branch);

    let (success, printed) = fixture.over(&["sync", "a", "--no-prompt"]);
    assert!(!success, "{printed}");
    assert!(printed.contains(reason), "{printed}");
    let (success, printed) = fixture.over(&["apply", "a", "--no-prompt"]);
    assert!(!success, "{printed}");
    assert_eq!(fixture.target("a"), "main\n");

    // Choosing a branch explicitly is the way out.
    fixture.ok(&["switch", "main", "a"]);
}

#[rstest]
#[case::number("7", "must be a branch name")]
#[case::invalid("'a..b'", "not a valid branch name")]
#[case::host("'host/laptop'", "cannot be a host/ branch")]
fn an_invalid_configured_branch_is_rejected(#[case] value: &str, #[case] reason: &str) {
    let fixture = Fixture::applied();
    fs::write(
        fixture.source.join("over.toml"),
        format!("branch = {value}\n"),
    )
    .unwrap();

    let (success, printed) = fixture.over(&["sync", "a", "--no-prompt"]);

    assert!(!success);
    assert!(printed.contains(reason), "{printed}");
}

#[test]
fn a_first_apply_materializes_the_configured_branch() {
    let fixture = Fixture::with_feature();
    fixture.git(&["switch", "-q", "feature"]);
    fs::write(fixture.source.join("a/extra"), "only on feature\n").unwrap();
    fixture.git(&["add", "a/extra"]);
    fixture.git(&["commit", "-qm", "extra"]);
    fixture.git(&["switch", "-q", "main"]);
    fs::remove_dir_all(fixture.home.join("a")).unwrap();
    fs::remove_dir_all(fixture.temp.path().join("state")).unwrap();
    configure(&fixture, "a", "feature");

    fixture.ok(&["apply", "a", "--no-prompt"]);

    assert_eq!(fixture.target("a"), "feature\n");
    assert_eq!(
        fs::read_to_string(fixture.home.join("a/extra")).unwrap(),
        "only on feature\n"
    );
}

#[rstest]
// The Over home is a directory of a larger Git repository.
#[case::home_below_the_git_root("dotfiles", "dotfiles", "a")]
// The Git repository is a directory of the Over home.
#[case::home_above_the_git_root("", "..", "source/a")]
fn the_configured_branch_is_found_wherever_the_git_root_is(
    #[case] inside: &str,
    #[case] home: &str,
    #[case] name: &str,
) {
    let fixture = Fixture::with_feature();
    if !inside.is_empty() {
        for branch in ["feature", "main"] {
            fixture.git(&["switch", "-q", branch]);
            fs::create_dir_all(fixture.source.join(inside)).unwrap();
            fixture.git(&["mv", "a", "dotfiles/a"]);
            fixture.git(&["commit", "-qm", "nest"]);
        }
    }
    let home = fixture.source.join(home);
    fs::remove_dir_all(fixture.home.join("a")).unwrap();
    fs::remove_dir_all(fixture.temp.path().join("state")).unwrap();
    fs::write(home.join("over.toml"), "branch = 'feature'\n").unwrap();

    let mut command = common::over_command();
    fixture.environment(&mut command);
    let output = command
        .current_dir(fixture.temp.path())
        .arg("--home")
        .arg(&home)
        .args(["apply", name, "--no-prompt"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fixture.target("a"), "feature\n");
}
