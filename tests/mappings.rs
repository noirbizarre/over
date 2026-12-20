use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use tempfile::TempDir;

struct Fixture {
    temp: TempDir,
    source: PathBuf,
    home: PathBuf,
    base: PathBuf,
    etc: PathBuf,
    config: PathBuf,
}

#[cfg(unix)]
#[rstest::rstest]
#[case("source_directory", true, true, true)]
#[case("target_directory", true, false, true)]
#[case("mapped_context", false, true, false)]
#[case("mapped_alias", false, true, false)]
fn commit_path_prefixes_respect_mapped_source_and_target_namespaces(
    #[case] selection: &str,
    #[case] main: bool,
    #[case] etc: bool,
    #[case] config: bool,
) {
    let fixture = Fixture::new(true);
    fixture.apply();
    for directory in [
        fixture.base.join("main"),
        fixture.etc.clone(),
        fixture.config.clone(),
    ] {
        fs::write(directory.join("file"), "selected").unwrap();
    }
    fixture.add(&[&fixture.base, &fixture.etc], false);
    let mut command = fixture.command("commit");
    command
        .args(["--target"])
        .arg(&fixture.home)
        .args(["-m", "focused"]);
    match selection {
        "source_directory" => {
            command
                .args(["--overlay", "workspace/client"])
                .arg(fixture.source.join("workspace/client"));
        }
        "target_directory" => {
            command
                .args(["--overlay", "workspace/client"])
                .arg(&fixture.base);
        }
        "mapped_context" => {
            command.current_dir(&fixture.etc).arg("file");
        }
        _ => {
            let alias = fixture.temp.path().join("alias");
            std::os::unix::fs::symlink(fixture.etc.parent().unwrap(), &alias).unwrap();
            command
                .args(["--overlay", "workspace/client"])
                .arg(alias.join("client/file"));
        }
    }
    command.assert().success();
    let repo = fixture.repo();
    let head = repo.head().unwrap().peel_to_tree().unwrap();
    for (name, changed) in [("main", main), ("etc", etc), ("config", config)] {
        let path = PathBuf::from("workspace/client").join(name).join("file");
        let committed = repo.find_blob(head.get_path(&path).unwrap().id()).unwrap();
        assert_eq!(
            committed.content(),
            if changed {
                b"selected".to_vec()
            } else {
                format!("{name}\n").into_bytes()
            }
        );
        let indexed = repo.index().unwrap().get_path(&path, 0).unwrap();
        assert_eq!(repo.find_blob(indexed.id).unwrap().content(), b"selected");
    }
}

#[test]
fn patch_preview_reverse_routes_mapped_paths_without_changing_either_worktree() {
    let fixture = Fixture::new(true);
    fixture.apply();
    let repo = git2::Repository::open(&fixture.source).unwrap();
    let index_path = repo.index().unwrap().path().unwrap().to_path_buf();
    let original = fs::read(&index_path).unwrap();
    // CLI paths use the host's separators, unlike Git's serialized paths.
    let displayed_source: PathBuf = ["workspace", "client", "etc", "file"].iter().collect();
    fs::write(fixture.etc.join("file"), "mapped candidate\n").unwrap();
    fixture
        .command("add")
        .args([
            "--patch",
            "--dry-run",
            "--overlay",
            "workspace/client",
            "--target",
        ])
        .arg(&fixture.home)
        .arg(&fixture.etc)
        .assert()
        .success()
        .stderr(contains(displayed_source.to_string_lossy().as_ref()))
        .stderr(contains("+mapped candidate"));
    assert_eq!(fs::read(index_path).unwrap(), original);
    assert_eq!(
        fs::read(fixture.etc.join("file")).unwrap(),
        b"mapped candidate\n"
    );
    assert_eq!(
        fs::read(fixture.source.join("workspace/client/etc/file")).unwrap(),
        b"etc\n"
    );
}

#[test]
fn patch_mode_never_falls_back_to_ingesting_non_checkout_files() {
    let fixture = Fixture::new(false);
    fixture.apply();
    let fresh = fixture.base.join("fresh");
    fs::write(&fresh, "keep this file\n").unwrap();
    fixture
        .command("add")
        .args([
            "--patch",
            "--dry-run",
            "--overlay",
            "workspace/client",
            "--target",
        ])
        .arg(&fixture.home)
        .arg(&fresh)
        .assert()
        .failure()
        .stderr(contains("not owned by a virtual checkout"));
    assert!(!fresh.is_symlink());
    assert_eq!(fs::read(fresh).unwrap(), b"keep this file\n");
    assert!(!fixture.source.join("workspace/client/fresh").exists());
}

#[test]
fn restore_reverse_routes_missing_mapped_files_and_preserves_sibling_changes() {
    let fixture = Fixture::new(true);
    fixture.apply();
    fs::remove_file(fixture.etc.join("file")).unwrap();
    fs::write(fixture.config.join("file"), "sibling edits").unwrap();
    let index = fs::read(fixture.repo().index().unwrap().path().unwrap()).unwrap();
    // Omitted overlay exercises inference outside the overlay's base target.
    fixture
        .command("restore")
        .arg("--target")
        .arg(&fixture.home)
        .arg(fixture.etc.join("file"))
        .assert()
        .success();
    assert_eq!(fs::read(fixture.etc.join("file")).unwrap(), b"etc\n");
    assert_eq!(
        fs::read(fixture.config.join("file")).unwrap(),
        b"sibling edits"
    );
    assert_eq!(
        fs::read(fixture.repo().index().unwrap().path().unwrap()).unwrap(),
        index
    );
    fixture
        .command("restore")
        .args(["--overlay", "workspace/client", "--target"])
        .arg(&fixture.home)
        .arg(fixture.base.join("etc/file"))
        .assert()
        .failure();
}

#[cfg(unix)]
#[test]
fn restore_routes_mapped_ancestor_aliases_without_following_the_selected_leaf() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new(true);
    fixture.apply();
    let alias = fixture.temp.path().join("alias");
    symlink(fixture.etc.parent().unwrap(), &alias).unwrap();
    fs::write(fixture.etc.join("file"), "edited").unwrap();
    fixture
        .command("restore")
        .args(["--overlay", "workspace/client", "--target"])
        .arg(&fixture.home)
        .arg(alias.join("client/file"))
        .assert()
        .success();
    assert_eq!(fs::read(fixture.etc.join("file")).unwrap(), b"etc\n");
}

impl Fixture {
    fn new(checkout: bool) -> Self {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source");
        let home = temp.path().join("home");
        let base = home.join("Workspace/Client");
        let etc = temp.path().join("system/client");
        let config = base.join(".config/client");
        for dir in ["main", "etc", "config"] {
            fs::create_dir_all(source.join("workspace/client").join(dir)).unwrap();
            fs::write(
                source.join("workspace/client").join(dir).join("file"),
                format!("{dir}\n"),
            )
            .unwrap();
        }
        fs::write(source.join("workspace/client/over.yaml"), format!(
            "target: ~/Workspace/Client\n{}rules:\n  - path: etc\n    target: {:?}\n  - path: config\n    target: ~/Workspace/Client/.config/client\n",
            if checkout { "mode: checkout\n" } else { "" }, etc.to_string_lossy()
        )).unwrap();
        let repo = git2::Repository::init(&source).unwrap();
        repo.config().unwrap().set_str("user.name", "Test").unwrap();
        repo.config()
            .unwrap()
            .set_str("user.email", "test@example.com")
            .unwrap();
        commit_all(&repo, "initial");
        Self {
            temp,
            source,
            home,
            base,
            etc,
            config,
        }
    }

    fn command(&self, command: &str) -> Command {
        let mut cmd = Command::cargo_bin("over").unwrap();
        cmd.env("XDG_STATE_HOME", self.temp.path().join("state"))
            // Patch assertions must not invoke a contributor's configured tool.
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                self.temp.path().join("isolated-gitconfig"),
            )
            .env_remove("GIT_EXTERNAL_DIFF")
            .env_remove("GIT_DIFF_OPTS")
            .args(["--home"])
            .arg(&self.source)
            .arg(command);
        if matches!(command, "restore" | "unapply") {
            cmd.arg("--yes");
        }
        cmd
    }

    fn apply(&self) {
        self.command("apply")
            .args(["workspace/client", "--no-prompt", "--target"])
            .arg(&self.home)
            .assert()
            .success();
    }

    fn add(&self, paths: &[&Path], dry_run: bool) {
        let mut cmd = self.command("add");
        cmd.args(["--overlay", "workspace/client", "--target"])
            .arg(&self.home);
        if dry_run {
            cmd.arg("--dry-run");
        }
        cmd.args(paths).assert().success();
    }

    fn commit(&self) {
        self.command("commit")
            .args([
                "--overlay",
                "workspace/client",
                "--no-prompt",
                "--message",
                "selected",
                "--target",
            ])
            .arg(&self.home)
            .assert()
            .success();
    }

    fn repo(&self) -> git2::Repository {
        git2::Repository::open(&self.source).unwrap()
    }
}

fn commit_all(repo: &git2::Repository, message: &str) {
    let mut index = repo.index().unwrap();
    index
        .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let parents: Vec<_> = repo
        .head()
        .ok()
        .map(|head| head.peel_to_commit().unwrap())
        .into_iter()
        .collect();
    let parents: Vec<_> = parents.iter().collect();
    let signature = repo.signature().unwrap();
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

fn filesystem_snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .map(|entry| {
            let entry = entry.unwrap();
            let contents = if entry.file_type().is_symlink() {
                fs::read_link(entry.path())
                    .unwrap()
                    .to_string_lossy()
                    .as_bytes()
                    .to_vec()
            } else if entry.file_type().is_file() {
                fs::read(entry.path()).unwrap()
            } else {
                Vec::new()
            };
            (
                entry.path().strip_prefix(root).unwrap().to_owned(),
                contents,
            )
        })
        .collect()
}

#[rstest::rstest]
#[case(false, false)]
#[case(false, true)]
#[case(true, false)]
#[case(true, true)]
fn ownership_lint_never_writes_sources_git_objects_targets_or_state(
    #[case] applied: bool,
    #[case] conflicting: bool,
) {
    let fixture = Fixture::new(true);
    if applied {
        fixture.apply();
        // Removing existing locks detects accidental state-reader lock creation.
        for entry in walkdir::WalkDir::new(fixture.temp.path().join("state")) {
            let entry = entry.unwrap();
            if entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "lock")
            {
                fs::remove_file(entry.path()).unwrap();
            }
        }
    }
    if conflicting {
        fs::create_dir_all(fixture.source.join("dependency")).unwrap();
        fs::write(
            fixture.source.join("dependency/over.yaml"),
            "target: ~/Workspace/Client",
        )
        .unwrap();
        fs::create_dir_all(fixture.source.join("dependency/main")).unwrap();
        fs::write(
            fixture.source.join("dependency/main/file"),
            "competing owner",
        )
        .unwrap();
        let descriptor = fixture.source.join("workspace/client/over.yaml");
        let configuration = fs::read_to_string(&descriptor).unwrap();
        fs::write(descriptor, format!("uses: [dependency]\n{configuration}")).unwrap();
    }
    let before = filesystem_snapshot(fixture.temp.path());
    let mut command = fixture.command("lint");
    command
        .args(["workspace/client", "--target"])
        .arg(&fixture.home);
    if conflicting {
        command
            .assert()
            .code(1)
            .stdout(contains("conflicting target ownership"))
            .stdout(contains("dependency"));
    } else {
        command
            .assert()
            .success()
            .stdout(contains("No issues found"));
    }
    assert_eq!(filesystem_snapshot(fixture.temp.path()), before);
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn status_and_show_do_not_write_filtered_git_objects_targets_or_state(#[case] applied: bool) {
    let fixture = Fixture::new(true);
    if applied {
        fixture.apply();
        // Remove sentinels so a reader that quietly recreates them is observable.
        for entry in walkdir::WalkDir::new(fixture.temp.path().join("state")) {
            let entry = entry.unwrap();
            if entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "lock")
            {
                fs::remove_file(entry.path()).unwrap();
            }
        }
        fs::write(fixture.config.join("file"), "local edit\n").unwrap();
        // Apply has not built the filtered residual tree for this new revision;
        // inspection must not persist it merely to compare source drift.
        fs::write(
            fixture.source.join("workspace/client/main/file"),
            "source advance\n",
        )
        .unwrap();
        commit_all(&fixture.repo(), "advance residual source after apply");
    }
    let before = filesystem_snapshot(fixture.temp.path());
    for command in ["status", "show"] {
        fixture
            .command(command)
            .args(["workspace/client", "--verbose", "--target"])
            .arg(&fixture.home)
            .assert()
            .success()
            .stdout(contains("Configuration:"))
            .stdout(contains("target rule: config"));
        assert_eq!(filesystem_snapshot(fixture.temp.path()), before);
    }
}

#[test]
#[cfg(unix)]
fn a_source_executable_bit_change_remains_behind_in_read_only_checkout_status() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new(true);
    fixture.apply();
    fs::set_permissions(
        fixture.source.join("workspace/client/etc/file"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    commit_all(&fixture.repo(), "make source executable");
    let before = filesystem_snapshot(fixture.temp.path());
    fixture
        .command("status")
        .args(["workspace/client", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("1 behind"));
    assert_eq!(filesystem_snapshot(fixture.temp.path()), before);
}

#[test]
fn mapped_symlinks_apply_and_reverse_add_without_base_prefix_copies() {
    let fixture = Fixture::new(false);
    fixture.apply();
    for target in [&fixture.etc, &fixture.config, &fixture.base.join("main")] {
        assert!(target.join("file").is_symlink());
    }
    assert!(!fixture.base.join("etc").exists());
    assert!(!fixture.base.join("config").exists());
    let new = fixture.etc.join("other.yaml");
    fs::write(&new, "key: value\n").unwrap();
    fixture.add(&[&new], true);
    assert!(!new.is_symlink());
    fixture.add(&[&new], false);
    assert!(new.is_symlink());
    assert_eq!(
        fs::read_to_string(fixture.source.join("workspace/client/etc/other.yaml")).unwrap(),
        "key: value\n"
    );
    fixture
        .command("lint")
        .arg("--target")
        .arg(&fixture.home)
        .assert()
        .success();
}

#[test]
fn mapped_checkout_defaults_preserve_index_and_exclude_both_routing_namespaces() {
    let fixture = Fixture::new(true);
    let before = fs::read(fixture.source.join(".git/index")).unwrap();
    fixture.apply();
    assert_eq!(before, fs::read(fixture.source.join(".git/index")).unwrap());
    for target in [&fixture.etc, &fixture.config, &fixture.base.join("main")] {
        assert!(target.join("file").is_file());
        assert!(!target.join("file").is_symlink());
    }
    assert!(!fixture.base.join("etc").exists());
    assert!(!fixture.base.join("config").exists());
    fixture
        .command("status")
        .args(["workspace/client", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("3 applied"));
}

#[test]
fn named_overlay_commit_records_current_mapped_checkout_contents() {
    let fixture = Fixture::new(true);
    fixture.apply();
    let file = fixture.config.join("file");
    fs::write(&file, "staged\n").unwrap();
    let index_before = fs::read(fixture.source.join(".git/index")).unwrap();
    fixture.add(&[&file], true);
    assert_eq!(
        index_before,
        fs::read(fixture.source.join(".git/index")).unwrap()
    );
    fixture.add(&[&file], false);
    assert!(!file.is_symlink());
    let repo = fixture.repo();
    let entry = repo
        .index()
        .unwrap()
        .get_path(Path::new("workspace/client/config/file"), 0)
        .unwrap();
    assert_eq!(repo.find_blob(entry.id).unwrap().content(), b"staged\n");
    fs::write(&file, "unstaged\n").unwrap();
    fixture
        .command("status")
        .args(["workspace/client", "--verbose", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("file (staged)"))
        .stdout(contains("file (unstaged)"));
    fixture
        .command("diff")
        .args(["workspace/client", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("staged"))
        .stdout(contains("unstaged"));
    fixture.commit();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    let committed = tree
        .get_path(Path::new("workspace/client/config/file"))
        .unwrap();
    assert_eq!(
        repo.find_blob(committed.id()).unwrap().content(),
        b"unstaged\n"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "unstaged\n");
    assert_eq!(
        fs::read_to_string(fixture.source.join("workspace/client/config/file")).unwrap(),
        "unstaged\n"
    );
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn mapped_diff_projects_each_target_back_to_its_owned_source_namespace(#[case] checkout: bool) {
    let fixture = Fixture::new(checkout);
    fixture.apply();
    fs::write(fixture.base.join("main/file"), "main edit\n").unwrap();
    fs::write(fixture.etc.join("file"), "etc edit\n").unwrap();
    fs::write(fixture.config.join("file"), "config edit\n").unwrap();
    fs::write(fixture.source.join("unrelated"), "unrelated staged\n").unwrap();
    let repo = fixture.repo();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("unrelated")).unwrap();
    index.write().unwrap();
    let before = fs::read(fixture.source.join(".git/index")).unwrap();
    let output = fixture
        .command("diff")
        .args(["workspace/client", "--all-changes", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(output).unwrap();
    for (directory, target) in [
        ("main", fixture.base.join("main")),
        ("etc", fixture.etc.clone()),
        ("config", fixture.config.clone()),
    ] {
        // A checkout is compared where the user edits it; a symlinked file is
        // compared inside the source repository.
        let header = if checkout {
            let file = target.join("file");
            // Outside the home directory Git keeps its `a/` and `b/` prefixes.
            let file = format!(
                "/{}",
                file.display()
                    .to_string()
                    .replace('\\', "/")
                    .trim_start_matches('/')
            );
            format!("diff --git a{file} b{file}")
        } else {
            format!(
                "diff --git a/workspace/client/{directory}/file b/workspace/client/{directory}/file"
            )
        };
        assert_eq!(text.matches(&header).count(), 1, "{header} in {text}");
    }
    assert!(!text.contains("unrelated"));
    // Symlinked files are compared in the source repository, so only a checkout names target paths.
    assert_eq!(text.contains(".config/client"), checkout);
    assert_eq!(before, fs::read(fixture.source.join(".git/index")).unwrap());
}

#[cfg(unix)]
#[test]
fn a_diff_header_names_the_target_path_not_the_source_path() {
    let fixture = Fixture::new(true);
    fixture.apply();
    fs::write(fixture.base.join("main/file"), "main edit\n").unwrap();
    let output = fixture
        .command("diff")
        .args(["workspace/client", "--target"])
        .arg(&fixture.home)
        // The home directory is what lets a target under it be written as `~/…`.
        .env("HOME", &fixture.home)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(output).unwrap();
    assert!(
        text.contains("diff --git ~/Workspace/Client/main/file ~/Workspace/Client/main/file"),
        "{text}"
    );
    assert!(!text.contains("workspace/client/main"), "{text}");
}

#[test]
fn mapped_checkout_staging_handles_deletions_and_preserves_unrelated_index_entries() {
    let fixture = Fixture::new(true);
    fixture.apply();
    let repo = fixture.repo();
    fs::write(fixture.source.join("unrelated"), "keep staged").unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("unrelated")).unwrap();
    index.write().unwrap();
    fs::remove_file(fixture.etc.join("file")).unwrap();
    fixture.add(&[&fixture.etc.join("file")], false);
    fixture.commit();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    assert!(
        tree.get_path(Path::new("workspace/client/etc/file"))
            .is_err()
    );
    assert!(tree.get_path(Path::new("unrelated")).is_err());
    assert!(
        repo.index()
            .unwrap()
            .get_path(Path::new("unrelated"), 0)
            .is_some()
    );
    assert!(!fixture.source.join("workspace/client/etc/file").exists());
}

#[test]
fn clean_residual_unapply_preserves_a_dirty_nested_mapped_checkout() {
    let fixture = Fixture::new(true);
    fixture.apply();
    fs::write(fixture.config.join("file"), "keep local").unwrap();
    fixture
        .command("unapply")
        .args(["workspace/client", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure();
    assert_eq!(
        fs::read_to_string(fixture.config.join("file")).unwrap(),
        "keep local"
    );
    assert!(!fixture.base.join("main/file").exists());
    assert!(!fixture.etc.join("file").exists());
}

#[test]
fn mapped_source_drift_syncs_only_its_own_checkout() {
    let fixture = Fixture::new(true);
    fixture.apply();
    fs::write(
        fixture.source.join("workspace/client/etc/file"),
        "source advance\n",
    )
    .unwrap();
    commit_all(&fixture.repo(), "advance etc");
    fixture
        .command("status")
        .args(["workspace/client", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("2 applied"))
        .stdout(contains("1 behind"));
    fixture
        .command("sync")
        .args(["workspace/client", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(fixture.etc.join("file")).unwrap(),
        "source advance\n"
    );
    assert_eq!(
        fs::read_to_string(fixture.config.join("file")).unwrap(),
        "config\n"
    );
}

#[test]
fn nested_target_rules_preserve_separate_descendant_layouts() {
    let fixture = Fixture::new(false);
    fs::create_dir_all(fixture.source.join("workspace/client/config/editor")).unwrap();
    fs::write(
        fixture.source.join("workspace/client/config/editor/init"),
        "editor",
    )
    .unwrap();
    fs::write(fixture.source.join("workspace/client/over.yaml"), "target: ~/Workspace/Client\nrules:\n  - path: config\n    target: ~/.config/client\n  - path: config/editor\n    target: ~/.config/editor\n").unwrap();
    fixture
        .command("apply")
        .args(["workspace/client", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(fixture.home.join(".config/editor/init")).unwrap(),
        "editor"
    );
    assert!(!fixture.home.join(".config/client/editor").exists());
}

#[test]
fn a_file_target_rule_renames_a_link_without_mutating_source_permissions() {
    let fixture = Fixture::new(false);
    fs::write(fixture.source.join("workspace/client/over.yaml"), "target: ~/Workspace/Client\nrules:\n  - {path: config, target: '~/settings'}\n  - {path: config/file, target: '~/renamed/file', permissions: '0600'}\n").unwrap();
    let source = fixture.source.join("workspace/client/config/file");
    let permissions = fs::metadata(&source).unwrap().permissions();
    fixture.apply();
    let target = fixture.home.join("renamed/file");
    assert!(target.is_symlink());
    assert_eq!(fs::read_link(target).unwrap(), source);
    assert_eq!(fs::metadata(source).unwrap().permissions(), permissions);
    assert!(!fixture.home.join("settings/file").exists());
}

#[test]
fn a_redirected_file_inheriting_checkout_fails_before_any_writes() {
    let fixture = Fixture::new(true);
    fs::write(fixture.source.join("workspace/client/over.yaml"), "target: ~/Workspace/Client\nmode: checkout\nrules:\n  - {path: config/file, target: '~/renamed/file'}\n").unwrap();
    fixture
        .command("apply")
        .args(["workspace/client", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains("inherits mode: checkout"));
    assert!(!fixture.home.exists());
}

#[test]
fn an_inherited_target_rule_routes_the_residual_checkout_and_nested_units() {
    let fixture = Fixture::new(true);
    fs::write(
        fixture.source.join("over.yaml"),
        "rules: [{path: workspace/client, target: '~/redirected'}]\n",
    )
    .unwrap();
    fs::write(
        fixture.source.join("workspace/client/over.yaml"),
        "target: ~/unused\nmode: checkout\nrules:\n  - {path: config, target: '~/settings'}\n",
    )
    .unwrap();
    commit_all(&fixture.repo(), "redirect root");
    fixture.apply();
    assert_eq!(
        fs::read_to_string(fixture.home.join("redirected/main/file")).unwrap(),
        "main\n"
    );
    assert_eq!(
        fs::read_to_string(fixture.home.join("settings/file")).unwrap(),
        "config\n"
    );
    assert!(!fixture.home.join("unused").exists());
    assert!(!fixture.home.join("redirected/config").exists());
    fixture
        .command("show")
        .args(["workspace/client", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("effective root:"))
        .stdout(contains("redirected"));
}

#[test]
fn inherited_root_redirection_never_provisions_the_fallback_git_repository() {
    let fixture = Fixture::new(false);
    let remote = fixture.temp.path().join("remote");
    let remote_repo = git2::Repository::init(&remote).unwrap();
    remote_repo
        .config()
        .unwrap()
        .set_str("user.name", "Test")
        .unwrap();
    remote_repo
        .config()
        .unwrap()
        .set_str("user.email", "test@example.com")
        .unwrap();
    fs::write(remote.join("remote-file"), "remote content\n").unwrap();
    // A clone must produce the same fixture bytes under Windows' global autocrlf setting.
    fs::write(remote.join(".gitattributes"), "* -text\n").unwrap();
    commit_all(&remote_repo, "remote fixture");
    fs::write(
        fixture.source.join("over.yaml"),
        "rules: [{path: workspace/client, target: '~/redirected'}]\n",
    )
    .unwrap();
    fs::write(
        fixture.source.join("workspace/client/over.yaml"),
        format!(
            "target: ~/unused\ngit:\n  url: {:?}\n  config: {{test.routing: redirected}}\n",
            remote.to_string_lossy()
        ),
    )
    .unwrap();
    let fallback = fixture.home.join("unused");
    let fallback_repo = git2::Repository::init(&fallback).unwrap();
    fallback_repo
        .config()
        .unwrap()
        .set_str("test.routing", "untouched")
        .unwrap();
    let config_path = fallback_repo.path().join("config");
    let before = fs::read(&config_path).unwrap();
    fs::write(fallback.join("keep"), "fallback content").unwrap();
    fixture.apply();
    assert_eq!(fs::read(config_path).unwrap(), before);
    assert_eq!(
        fs::read_to_string(fallback.join("keep")).unwrap(),
        "fallback content"
    );
    assert!(!fallback.join("remote-file").exists());
    let redirected = fixture.home.join("redirected");
    assert_eq!(
        fs::read_to_string(redirected.join("remote-file")).unwrap(),
        "remote content\n"
    );
    assert_eq!(
        git2::Repository::open(redirected)
            .unwrap()
            .config()
            .unwrap()
            .get_string("test.routing")
            .unwrap(),
        "redirected"
    );
}

#[test]
fn a_target_rule_can_redirect_a_file_link_sidecars_own_logical_name() {
    let fixture = Fixture::new(false);
    let referent = fixture.temp.path().join("referent");
    fs::write(&referent, "external content").unwrap();
    fs::write(
        fixture.source.join("workspace/client/shortcut.link.yaml"),
        format!("target: {:?}\n", referent.to_string_lossy()),
    )
    .unwrap();
    fs::write(
        fixture.source.join("workspace/client/over.yaml"),
        "target: ~/Workspace/Client\nrules: [{path: shortcut, target: '~/renamed/link'}]\n",
    )
    .unwrap();
    fixture.apply();
    let target = fixture.home.join("renamed/link");
    assert!(target.is_symlink());
    assert_eq!(fs::read_link(target).unwrap(), referent);
    assert!(!fixture.base.join("shortcut").exists());
    assert!(!fixture.source.join("workspace/client/shortcut").exists());
}

#[test]
fn recursive_add_does_not_ingest_any_files_when_a_descendant_route_is_ambiguous() {
    let fixture = Fixture::new(false);
    fs::write(fixture.source.join("workspace/client/over.yaml"), "target: ~/Workspace/Client\nrules:\n  - {path: config, target: '~/Workspace/Client/nested'}\n  - {path: etc, target: '~/Workspace/Client/nested'}\n").unwrap();
    fs::create_dir_all(fixture.base.join("nested")).unwrap();
    fs::write(fixture.base.join("ordinary"), "ordinary target").unwrap();
    fs::write(fixture.base.join("nested/ambiguous"), "ambiguous target").unwrap();
    let index_path = fixture
        .repo()
        .index()
        .unwrap()
        .path()
        .unwrap()
        .to_path_buf();
    let before = fs::read(&index_path).unwrap();
    fixture
        .command("add")
        .args(["--overlay", "workspace/client", "--target"])
        .arg(&fixture.home)
        .arg(&fixture.base)
        .assert()
        .failure()
        .stderr(contains("ambiguous source path"));
    assert_eq!(fs::read(index_path).unwrap(), before);
    for (path, content) in [
        ("ordinary", "ordinary target"),
        ("nested/ambiguous", "ambiguous target"),
    ] {
        let target = fixture.base.join(path);
        assert!(!target.is_symlink());
        assert_eq!(fs::read_to_string(target).unwrap(), content);
    }
    assert!(!fixture.source.join("workspace/client/ordinary").exists());
    for path in ["etc", "config"] {
        assert_eq!(
            fs::read_to_string(
                fixture
                    .source
                    .join("workspace/client")
                    .join(path)
                    .join("file")
            )
            .unwrap(),
            format!("{path}\n")
        );
        assert!(
            !fixture
                .source
                .join("workspace/client")
                .join(path)
                .join("ambiguous")
                .exists()
        );
    }
}

#[test]
fn nested_target_rules_partition_checkout_staging_and_commit() {
    let fixture = Fixture::new(true);
    fs::create_dir_all(fixture.source.join("workspace/client/config/editor")).unwrap();
    fs::write(
        fixture.source.join("workspace/client/config/editor/init"),
        "original\n",
    )
    .unwrap();
    fs::write(fixture.source.join("workspace/client/over.yaml"), "target: ~/Workspace/Client\nmode: checkout\nrules:\n  - {path: config, target: '~/settings'}\n  - {path: config/editor, target: '~/editor'}\n").unwrap();
    commit_all(&fixture.repo(), "nested targets");
    fixture.apply();
    assert!(!fixture.home.join("settings/editor").exists());
    assert!(!fixture.base.join("config").exists());
    let target = fixture.home.join("editor/init");
    fs::write(&target, "staged\n").unwrap();
    fs::write(fixture.home.join("settings/file"), "unstaged config\n").unwrap();
    fixture.add(&[&target], false);
    fs::write(&target, "later edit\n").unwrap();
    fixture.commit();
    assert_eq!(
        fs::read_to_string(fixture.source.join("workspace/client/config/editor/init")).unwrap(),
        "later edit\n"
    );
    assert_eq!(fs::read_to_string(target).unwrap(), "later edit\n");
    assert_eq!(
        fs::read_to_string(fixture.source.join("workspace/client/config/file")).unwrap(),
        "unstaged config\n"
    );
}

#[test]
fn mapped_whole_directory_symlinks_create_their_external_parents() {
    let fixture = Fixture::new(false);
    let descriptor = fixture.source.join("workspace/client/over.yaml");
    let mut config = fs::read_to_string(&descriptor).unwrap();
    config.push_str("mode: symlink-directory\n");
    fs::write(&descriptor, config).unwrap();
    fixture.apply();
    assert!(fixture.etc.is_symlink());
    assert!(fixture.config.is_symlink());
    assert_eq!(
        fs::read_link(&fixture.etc).unwrap(),
        fixture.source.join("workspace/client/etc")
    );
}

#[test]
fn mappings_inside_whole_directory_symlinks_are_rejected() {
    let fixture = Fixture::new(false);
    fs::create_dir_all(fixture.source.join("workspace/client/config/editor")).unwrap();
    fs::write(fixture.source.join("workspace/client/over.yaml"), "target: ~/workspace\nrules:\n  - path: config\n    mode: symlink-directory\n  - path: config/editor\n    target: ~/editor\n").unwrap();
    fixture
        .command("apply")
        .args(["workspace/client", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains("inside whole-directory symlink"));
    fixture
        .command("lint")
        .assert()
        .failure()
        .stdout(contains("inside whole-directory symlink"));
    assert!(!fixture.home.exists());
}

#[test]
fn absent_mapped_checkout_directories_can_be_populated_and_staged() {
    let fixture = Fixture::new(true);
    fs::remove_dir_all(fixture.source.join("workspace/client/etc")).unwrap();
    let repo = fixture.repo();
    let mut index = repo.index().unwrap();
    index
        .remove_path(Path::new("workspace/client/etc/file"))
        .unwrap();
    index.write().unwrap();
    commit_all(&repo, "remove etc");
    fixture.apply();
    fs::write(fixture.etc.join("new"), "new configuration").unwrap();
    fixture.add(&[&fixture.etc], false);
    fixture.commit();
    assert_eq!(
        fs::read_to_string(fixture.source.join("workspace/client/etc/new")).unwrap(),
        "new configuration"
    );
    assert!(!fixture.etc.join("new").is_symlink());
}

#[test]
fn mappings_partition_an_enclosing_subtree_checkout() {
    let fixture = Fixture::new(false);
    fs::create_dir_all(fixture.source.join("workspace/client/main/external")).unwrap();
    fs::write(
        fixture.source.join("workspace/client/main/external/new"),
        "mapped",
    )
    .unwrap();
    fs::write(fixture.source.join("workspace/client/over.yaml"), "target: ~/Workspace/Client\nrules:\n  - path: main\n    mode: checkout\n  - path: main/external\n    mode: checkout\n    target: ~/external\n").unwrap();
    commit_all(&fixture.repo(), "subtree mapping");
    fixture.apply();
    assert_eq!(
        fs::read_to_string(fixture.home.join("external/new")).unwrap(),
        "mapped"
    );
    assert!(!fixture.base.join("main/external").exists());
    fixture
        .command("status")
        .args(["workspace/client", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("applied"))
        .stdout(contains(" modified").not());
}

#[test]
fn source_collisions_with_protected_checkout_destinations_fail_before_writes() {
    let fixture = Fixture::new(true);
    fs::create_dir_all(fixture.source.join("workspace/client/.config/client")).unwrap();
    fs::write(
        fixture
            .source
            .join("workspace/client/.config/client/collision"),
        "residual",
    )
    .unwrap();
    commit_all(&fixture.repo(), "collision");
    fixture
        .command("apply")
        .args(["workspace/client", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains(
            "collides with an independently mapped destination",
        ));
    assert!(!fixture.base.exists());
    assert!(!fixture.etc.exists());
}

#[test]
fn deployed_checkout_scopes_cannot_be_silently_changed() {
    let fixture = Fixture::new(true);
    fixture.apply();
    let descriptor = fixture.source.join("workspace/client/over.yaml");
    let config = fs::read_to_string(&descriptor)
        .unwrap()
        .replace(".config/client", ".settings/client");
    fs::write(descriptor, config).unwrap();
    fixture
        .command("apply")
        .args(["workspace/client", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains("differs from its source or mapping scope"));
    assert!(fixture.config.join("file").exists());
    assert!(!fixture.base.join(".settings/client").exists());
}

#[test]
fn named_overlay_commit_records_changes_across_multiple_units() {
    let fixture = Fixture::new(true);
    fixture.apply();
    fs::write(fixture.base.join("main/file"), "main staged").unwrap();
    fs::write(fixture.config.join("file"), "config staged").unwrap();
    fs::write(fixture.etc.join("file"), "not selected").unwrap();
    let old_head = fixture
        .repo()
        .head()
        .unwrap()
        .peel_to_commit()
        .unwrap()
        .id();
    fixture.add(&[&fixture.base], false);
    fixture.commit();
    let repo = fixture.repo();
    let head = repo.head().unwrap().peel_to_commit().unwrap();
    assert_eq!(head.parent_id(0).unwrap(), old_head);
    let tree = head.tree().unwrap();
    for (path, expected) in [
        ("main/file", "main staged"),
        ("config/file", "config staged"),
        ("etc/file", "not selected"),
    ] {
        let entry = tree
            .get_path(&Path::new("workspace/client").join(path))
            .unwrap();
        assert_eq!(
            repo.find_blob(entry.id()).unwrap().content(),
            expected.as_bytes()
        );
    }
}

#[test]
fn directory_staging_records_tracked_deletions_and_refuses_unknown_missing_paths() {
    let fixture = Fixture::new(true);
    fixture.apply();
    fs::remove_file(fixture.config.join("file")).unwrap();
    fixture.add(&[&fixture.config], false);
    assert!(
        fixture
            .repo()
            .index()
            .unwrap()
            .get_path(Path::new("workspace/client/config/file"), 0)
            .is_none()
    );
    fixture
        .command("add")
        .args(["--overlay", "workspace/client", "--target"])
        .arg(&fixture.home)
        .arg(fixture.config.join("unknown"))
        .assert()
        .failure()
        .stderr(contains("does not match any tracked"));
}

#[test]
fn staging_refuses_to_overwrite_unstaged_source_edits() {
    let fixture = Fixture::new(true);
    fixture.apply();
    fs::write(fixture.config.join("file"), "target edit").unwrap();
    fs::write(
        fixture.source.join("workspace/client/config/file"),
        "source edit",
    )
    .unwrap();
    let before = fs::read(fixture.source.join(".git/index")).unwrap();
    fixture
        .command("add")
        .args(["--overlay", "workspace/client", "--target"])
        .arg(&fixture.home)
        .arg(fixture.config.join("file"))
        .assert()
        .failure()
        .stderr(contains("has unstaged edits"));
    assert_eq!(before, fs::read(fixture.source.join(".git/index")).unwrap());
    assert_eq!(
        fs::read_to_string(fixture.config.join("file")).unwrap(),
        "target edit"
    );
}

#[test]
fn log_infers_a_mapped_checkout_outside_the_base_target() {
    let fixture = Fixture::new(true);
    fixture.apply();
    let base = fixture.repo().head().unwrap().target().unwrap();
    fs::write(
        fixture.source.join("workspace/client/etc/file"),
        "etc history",
    )
    .unwrap();
    commit_all(&fixture.repo(), "etc history");
    fs::write(
        fixture.source.join("workspace/client/main/file"),
        "main history",
    )
    .unwrap();
    commit_all(&fixture.repo(), "main history");
    fixture
        .command("log")
        .arg("--target")
        .arg(&fixture.home)
        .current_dir(&fixture.etc)
        .assert()
        .success()
        .stdout(contains("etc history"))
        .stdout(predicates::prelude::PredicateBooleanExt::not(contains(
            "main history",
        )));
    fixture
        .command("log")
        .args(["workspace/client", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("etc history"))
        .stdout(contains("main history"));

    let range = format!("{base}..HEAD");
    fixture
        .command("log")
        .args([range.as_str(), "--target"])
        .arg(&fixture.home)
        .current_dir(&fixture.etc)
        .assert()
        .success()
        .stdout(contains("etc history"))
        .stdout(predicates::prelude::PredicateBooleanExt::not(contains(
            "main history",
        )));
    let output = fixture
        .command("log")
        .args(["--overlay", "workspace/client", &range, "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let output = String::from_utf8(output).unwrap();
    assert_eq!(output.matches("etc history").count(), 1);
    assert_eq!(output.matches("main history").count(), 1);
}

#[test]
fn scoped_checkout_excludes_do_not_hide_foreign_files_in_the_host_repository() {
    let fixture = Fixture::new(true);
    fs::create_dir_all(&fixture.home).unwrap();
    let host = git2::Repository::init(&fixture.home).unwrap();
    fixture.apply();
    fs::write(fixture.base.join("foreign"), "not managed").unwrap();
    assert!(
        host.status_file(Path::new("Workspace/Client/foreign"))
            .unwrap()
            .is_wt_new()
    );
    assert!(
        host.status_file(Path::new("Workspace/Client/main/file"))
            .unwrap()
            .is_ignored()
    );
}

#[test]
fn mapped_sidecars_are_independent_of_their_enclosing_checkout() {
    let fixture = Fixture::new(true);
    let external = fixture.temp.path().join("external");
    fs::write(&external, "linked").unwrap();
    fs::write(
        fixture
            .source
            .join("workspace/client/config/link.link.toml"),
        format!("target = {:?}\n", external.to_string_lossy()),
    )
    .unwrap();
    commit_all(&fixture.repo(), "sidecar");
    fixture.apply();
    assert!(fixture.config.join("link").is_symlink());
    fixture
        .command("status")
        .args(["workspace/client", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("applied"))
        .stdout(contains(" modified").not());
}

#[test]
fn git_add_and_status_reverse_route_an_external_repository() {
    let fixture = Fixture::new(false);
    fixture.apply();
    let host = git2::Repository::init(&fixture.etc).unwrap();
    host.config()
        .unwrap()
        .set_str("over.overlay", "workspace/client")
        .unwrap();
    fs::write(fixture.etc.join("new"), "git integration").unwrap();
    fixture
        .command("git")
        .args(["add", "new"])
        .current_dir(&fixture.etc)
        .assert()
        .success();
    assert!(fixture.etc.join("new").is_symlink());
    assert_eq!(
        fs::read_to_string(fixture.source.join("workspace/client/etc/new")).unwrap(),
        "git integration"
    );
    fixture
        .command("git")
        .arg("status")
        .current_dir(&fixture.etc)
        .assert()
        .success()
        .stdout(contains("Managed files"));
}

#[test]
fn staging_never_follows_source_symlinks_into_unrelated_files() {
    let fixture = Fixture::new(true);
    fixture.apply();
    let external = fixture.temp.path().join("external");
    fs::write(&external, "preserve").unwrap();
    let source = fixture.source.join("workspace/client/config/new");
    symlink::symlink_file(&external, &source).unwrap();
    fs::write(fixture.config.join("new"), "target edit").unwrap();
    fixture
        .command("add")
        .args(["--overlay", "workspace/client", "--target"])
        .arg(&fixture.home)
        .arg(fixture.config.join("new"))
        .assert()
        .failure()
        .stderr(contains("is a symlink"));
    assert_eq!(fs::read_to_string(external).unwrap(), "preserve");
}

#[test]
fn sync_advances_source_changes_but_reports_pending_local_edits_as_blocked() {
    let fixture = Fixture::new(true);
    let second = fixture.source.join("workspace/client/main/second");
    fs::write(&second, "original").unwrap();
    commit_all(&fixture.repo(), "second file");
    fixture.apply();
    let first_target = fixture.base.join("main/file");
    fs::write(&first_target, "staged snapshot").unwrap();
    fixture.add(&[&first_target], false);
    fs::write(&first_target, "later unstaged edit").unwrap();
    fs::write(&second, "source advance").unwrap();
    let repo = fixture.repo();
    let path = Path::new("workspace/client/main/second");
    let mut index = repo.index().unwrap();
    index.add_path(path).unwrap();
    index.write().unwrap();
    let parent = repo.head().unwrap().peel_to_commit().unwrap();
    let mut builder = git2::build::TreeUpdateBuilder::new();
    builder.upsert(
        path,
        repo.blob(b"source advance").unwrap(),
        git2::FileMode::Blob,
    );
    let tree = repo
        .find_tree(
            builder
                .create_updated(&repo, &parent.tree().unwrap())
                .unwrap(),
        )
        .unwrap();
    let signature = repo.signature().unwrap();
    repo.commit(
        Some("HEAD"),
        &signature,
        &signature,
        "advance second only",
        &tree,
        &[&parent],
    )
    .unwrap();
    fixture
        .command("sync")
        .args(["workspace/client", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stdout(contains("blocked:"))
        .stdout(contains("unstaged edits are preserved"));
    assert_eq!(
        fs::read_to_string(&first_target).unwrap(),
        "later unstaged edit"
    );
    assert_eq!(
        fs::read_to_string(fixture.base.join("main/second")).unwrap(),
        "source advance"
    );
    fixture.commit();
    let head = repo.head().unwrap().peel_to_tree().unwrap();
    let committed = head
        .get_path(Path::new("workspace/client/main/file"))
        .unwrap();
    assert_eq!(
        repo.find_blob(committed.id()).unwrap().content(),
        b"later unstaged edit"
    );
    assert_eq!(
        fs::read_to_string(first_target).unwrap(),
        "later unstaged edit"
    );
}

#[test]
fn sync_recovers_the_checkpoint_after_a_plain_git_commit_of_staged_target_content() {
    let fixture = Fixture::new(true);
    fixture.apply();
    fs::write(fixture.etc.join("file"), "staged externally").unwrap();
    fixture.add(&[&fixture.etc.join("file")], false);
    let repo = fixture.repo();
    let tree = repo
        .find_tree(repo.index().unwrap().write_tree().unwrap())
        .unwrap();
    let parent = repo.head().unwrap().peel_to_commit().unwrap();
    let signature = repo.signature().unwrap();
    repo.commit(
        Some("HEAD"),
        &signature,
        &signature,
        "plain git commit",
        &tree,
        &[&parent],
    )
    .unwrap();
    fixture
        .command("sync")
        .args(["workspace/client", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    fixture
        .command("status")
        .args(["workspace/client", "--target"])
        .arg(&fixture.home)
        .assert()
        .success()
        .stdout(contains("3 applied"));
    assert_eq!(
        fs::read_to_string(fixture.etc.join("file")).unwrap(),
        "staged externally"
    );
}

#[test]
fn source_deletions_conflict_with_local_edits_instead_of_erasing_them() {
    let fixture = Fixture::new(true);
    fixture.apply();
    fs::write(fixture.etc.join("file"), "preserve local").unwrap();
    fs::remove_file(fixture.source.join("workspace/client/etc/file")).unwrap();
    let repo = fixture.repo();
    let mut index = repo.index().unwrap();
    index
        .remove_path(Path::new("workspace/client/etc/file"))
        .unwrap();
    index.write().unwrap();
    commit_all(&repo, "source deletion");
    fixture
        .command("sync")
        .args(["workspace/client", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure();
    assert_eq!(
        fs::read_to_string(fixture.etc.join("file")).unwrap(),
        "preserve local"
    );
}

#[test]
fn ancestor_aliases_preserve_mapped_checkout_staging_and_history_inference() {
    let fixture = Fixture::new(true);
    fs::create_dir_all(fixture.etc.parent().unwrap()).unwrap();
    let alias = fixture.temp.path().join("system-alias");
    symlink::symlink_dir(fixture.etc.parent().unwrap(), &alias).unwrap();
    let descriptor = fixture.source.join("workspace/client/over.yaml");
    let config = fs::read_to_string(&descriptor).unwrap().replace(
        &format!("{:?}", fixture.etc.to_string_lossy()),
        &format!("{:?}", alias.join("client").to_string_lossy()),
    );
    fs::write(descriptor, config).unwrap();
    fixture.apply();
    let new = fixture.etc.join("new");
    fs::write(&new, "alias snapshot").unwrap();
    fixture.add(&[&new], false);
    assert!(!new.is_symlink());
    let repo = fixture.repo();
    let staged = repo
        .index()
        .unwrap()
        .get_path(Path::new("workspace/client/etc/new"), 0)
        .unwrap();
    assert_eq!(
        repo.find_blob(staged.id).unwrap().content(),
        b"alias snapshot"
    );
    fixture
        .command("log")
        .arg("--target")
        .arg(&fixture.home)
        .current_dir(&fixture.etc)
        .assert()
        .success()
        .stdout(contains("History for workspace/client"));
}
