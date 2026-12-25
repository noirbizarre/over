mod common;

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
}

impl Fixture {
    fn new() -> Self {
        Self::with_nested_source(false)
    }

    fn with_nested_source(nested: bool) -> Self {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home");
        let source = if nested {
            home.join(".dotfiles")
        } else {
            temp.path().join("source")
        };
        fs::create_dir_all(source.join("hosts/laptop")).unwrap();
        fs::write(
            source.join("over.yaml"),
            "mode: checkout\nhost_overlay: hosts/laptop\noverlays: [apps/*, hosts/*]\n",
        )
        .unwrap();
        fs::write(
            source.join("hosts/laptop/over.yaml"),
            "uses: [apps/git, apps/ssh]\n",
        )
        .unwrap();
        for app in ["git", "ssh"] {
            for directory in [".env.d", ".alias.d", ".config/systemd/user", ".local/bin"] {
                let path = source.join("apps").join(app).join(directory).join(app);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, format!("{app}\n")).unwrap();
            }
            fs::write(
                source.join("apps").join(app).join(format!(".{app}rc")),
                format!("{app}\n"),
            )
            .unwrap();
        }
        let repo = git2::Repository::init(&source).unwrap();
        common::integrate_on_commit(&source);
        repo.config().unwrap().set_str("user.name", "Test").unwrap();
        repo.config()
            .unwrap()
            .set_str("user.email", "test@example.com")
            .unwrap();
        commit_all(&repo);
        Self { temp, source, home }
    }

    fn command(&self, command: &str) -> Command {
        let mut cmd = Command::cargo_bin("over").unwrap();
        cmd.env("XDG_STATE_HOME", self.temp.path().join("state"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.temp.path().join("gitconfig"))
            .args(["--home"])
            .arg(&self.source)
            .arg(command);
        if command == "unapply" {
            cmd.arg("--yes");
        }
        cmd
    }

    fn apply(&self) {
        self.command("apply")
            .args(["hosts/laptop", "--no-prompt", "--target"])
            .arg(&self.home)
            .assert()
            .success();
    }

    fn add(&self, app: &str, path: &Path) {
        self.command("add")
            .args(["--overlay", app, "--target"])
            .arg(&self.home)
            .arg(path)
            .assert()
            .success();
    }

    fn repo(&self) -> git2::Repository {
        git2::Repository::open(&self.source).unwrap()
    }
}

fn commit_all(repo: &git2::Repository) {
    let mut index = repo.index().unwrap();
    index
        .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let parent = repo.head().ok().map(|head| head.peel_to_commit().unwrap());
    let signature = repo.signature().unwrap();
    repo.commit(
        Some("HEAD"),
        &signature,
        &signature,
        "source",
        &tree,
        &parent.iter().collect::<Vec<_>>(),
    )
    .unwrap();
}

// A fresh install clones the declared repository before the overlay's own files
// are first applied, so those files must be accepted at the clone's root.
#[rstest::rstest]
fn a_fresh_apply_places_overlay_files_at_the_root_of_a_declared_repository(
    #[values(false, true)] worktree: bool,
) {
    let fixture = Fixture::new();
    let upstream = fixture.temp.path().join("upstream");
    fs::create_dir_all(&upstream).unwrap();
    let repo = git2::Repository::init(&upstream).unwrap();
    repo.set_head("refs/heads/main").unwrap();
    repo.config().unwrap().set_str("user.name", "Test").unwrap();
    repo.config()
        .unwrap()
        .set_str("user.email", "test@example.com")
        .unwrap();
    fs::write(upstream.join("upstream.txt"), "upstream").unwrap();
    commit_all(&repo);

    let overlay = fixture.source.join("apps/git");
    fs::write(
        overlay.join("over.yaml"),
        format!(
            "git:\n  project:\n    url: {}\n    worktree: {worktree}\n",
            upstream.display()
        ),
    )
    .unwrap();
    fs::create_dir_all(overlay.join("project/.config")).unwrap();
    fs::write(overlay.join("project/.config/tool.toml"), "owned").unwrap();
    commit_all(&fixture.repo());

    fixture
        .command("apply")
        .args(["apps/git", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(fixture.home.join("project/.config/tool.toml")).unwrap(),
        "owned"
    );
}

#[rstest::rstest]
fn virtual_checkout_composes_with_a_declared_root_repository(
    #[values(false, true)] worktree: bool,
) {
    let fixture = Fixture::new();
    let upstream = fixture.temp.path().join("upstream");
    fs::create_dir_all(&upstream).unwrap();
    let repo = git2::Repository::init(&upstream).unwrap();
    repo.set_head("refs/heads/main").unwrap();
    repo.config().unwrap().set_str("user.name", "Test").unwrap();
    repo.config()
        .unwrap()
        .set_str("user.email", "test@example.com")
        .unwrap();
    fs::write(upstream.join("upstream.txt"), "upstream").unwrap();
    commit_all(&repo);

    let overlay = fixture.source.join("apps/git");
    fs::write(
        overlay.join("over.yaml"),
        format!(
            "git:\n  url: {}\n  worktree: {worktree}\n",
            upstream.display()
        ),
    )
    .unwrap();
    let relative = if worktree { "main" } else { "nested" };
    fs::create_dir_all(overlay.join(relative)).unwrap();
    fs::write(overlay.join(relative).join("owned.txt"), "owned").unwrap();
    commit_all(&fixture.repo());

    fixture
        .command("apply")
        .args(["apps/git", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    let checkout = if worktree {
        fixture.home.join("main")
    } else {
        fixture.home.clone()
    };
    assert_eq!(
        fs::read_to_string(checkout.join("upstream.txt")).unwrap(),
        "upstream"
    );
    assert_eq!(
        fs::read_to_string(fixture.home.join(relative).join("owned.txt")).unwrap(),
        "owned"
    );
    let head = git2::Repository::open(&checkout)
        .unwrap()
        .head()
        .unwrap()
        .target();
    fs::write(checkout.join("local.txt"), "local").unwrap();
    fixture
        .command("apply")
        .args(["apps/git", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    assert_eq!(
        git2::Repository::open(&checkout)
            .unwrap()
            .head()
            .unwrap()
            .target(),
        head
    );
    assert_eq!(
        fs::read_to_string(checkout.join("local.txt")).unwrap(),
        "local"
    );
    fs::write(overlay.join(relative).join("owned.txt"), "updated").unwrap();
    commit_all(&fixture.repo());
    fixture
        .command("sync")
        .args(["apps/git", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(fixture.home.join(relative).join("owned.txt")).unwrap(),
        "updated"
    );
    assert_eq!(
        fs::read_to_string(checkout.join("local.txt")).unwrap(),
        "local"
    );
    assert_eq!(
        git2::Repository::open(&checkout)
            .unwrap()
            .head()
            .unwrap()
            .target(),
        head
    );
    // Removing the projection must not implicitly approve disposal of the real repository.
    fixture
        .command("unapply")
        .args(["apps/git", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stdout(contains("checkout disposal"));
    assert!(!fixture.home.join(relative).join("owned.txt").exists());
    assert_eq!(
        fs::read_to_string(checkout.join("upstream.txt")).unwrap(),
        "upstream"
    );
    assert_eq!(
        fs::read_to_string(checkout.join("local.txt")).unwrap(),
        "local"
    );
    assert_eq!(
        git2::Repository::open(&checkout)
            .unwrap()
            .head()
            .unwrap()
            .target(),
        head
    );
}

#[test]
fn declared_worktree_leaf_collision_preserves_the_git_checkout() {
    let fixture = Fixture::new();
    let upstream = fixture.temp.path().join("upstream");
    fs::create_dir_all(&upstream).unwrap();
    let repo = git2::Repository::init(&upstream).unwrap();
    repo.set_head("refs/heads/main").unwrap();
    repo.config().unwrap().set_str("user.name", "Test").unwrap();
    repo.config()
        .unwrap()
        .set_str("user.email", "test@example.com")
        .unwrap();
    fs::write(upstream.join("owned.txt"), "upstream content").unwrap();
    commit_all(&repo);
    let overlay = fixture.source.join("apps/git");
    fs::write(
        overlay.join("over.yaml"),
        format!("git:\n  url: {}\n  worktree: true\n", upstream.display()),
    )
    .unwrap();
    fs::create_dir_all(overlay.join("main")).unwrap();
    fs::write(overlay.join("main/owned.txt"), "overlay content").unwrap();
    commit_all(&fixture.repo());
    fixture
        .command("apply")
        .args(["apps/git", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure();
    let checkout = fixture.home.join("main");
    assert_eq!(
        fs::read_to_string(checkout.join("owned.txt")).unwrap(),
        "upstream content"
    );
    assert!(checkout.join(".git").is_file());
    assert_eq!(
        git2::Repository::open(&checkout)
            .unwrap()
            .head()
            .unwrap()
            .target(),
        repo.head().unwrap().target()
    );
}

#[cfg(unix)]
#[rstest::rstest]
fn sync_finalizes_shared_directories_after_every_participant_publishes(
    #[values("ordinary", "generated", "mixed")] backend: &str,
    #[values(false, true)] reversed: bool,
    #[values(false, true)] all: bool,
) {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    for app in ["git", "ssh"] {
        if backend == "generated" || (backend == "mixed" && app == "git") {
            fs::write(
                fixture.source.join(format!("apps/{app}/over.yaml")),
                "rules:\n  - {path: '**/*.jinja', template: true, strip_extension: true}\n",
            )
            .unwrap();
            fs::write(
                fixture
                    .source
                    .join(format!("apps/{app}/.config/systemd/user/{app}.jinja")),
                format!("rendered {app}"),
            )
            .unwrap();
            fs::remove_file(
                fixture
                    .source
                    .join(format!("apps/{app}/.config/systemd/user/{app}")),
            )
            .unwrap();
        }
    }
    if reversed {
        fs::write(
            fixture.source.join("hosts/laptop/over.yaml"),
            "uses: [apps/ssh, apps/git]\n",
        )
        .unwrap();
    }
    commit_all(&fixture.repo());
    fixture.apply();
    let directory = fixture.home.join(".config/systemd/user");
    assert_ne!(
        fs::metadata(&directory).unwrap().permissions().mode() & 0o200,
        0
    );
    for app in ["git", "ssh"] {
        let policy = fixture.source.join(format!("apps/{app}/over.yaml"));
        let mut descriptor = fs::read_to_string(&policy).unwrap_or_else(|_| "rules:\n".into());
        descriptor.push_str("  - {path: .config/systemd/user, permissions: '0500'}\n");
        fs::write(policy, descriptor).unwrap();
        let extension = if backend == "generated" || (backend == "mixed" && app == "git") {
            ".jinja"
        } else {
            ""
        };
        fs::write(
            fixture.source.join(format!(
                "apps/{app}/.config/systemd/user/new-{app}{extension}"
            )),
            format!("new {app}"),
        )
        .unwrap();
    }
    commit_all(&fixture.repo());
    let state_path = fixture.temp.path().join("state/over/virtual_checkout.toml");
    let state = fs::read(&state_path).unwrap();
    let index = fs::read(fixture.repo().path().join("index")).unwrap();
    fixture
        .command("sync")
        .arg(if all { "--all" } else { "hosts/laptop" })
        .args(["--dry-run", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    assert_eq!(fs::read(&state_path).unwrap(), state);
    assert_eq!(
        fs::read(fixture.repo().path().join("index")).unwrap(),
        index
    );
    assert_ne!(
        fs::metadata(&directory).unwrap().permissions().mode() & 0o200,
        0
    );
    for app in ["git", "ssh"] {
        assert!(!directory.join(format!("new-{app}")).exists());
    }
    let mut command = fixture.command("sync");
    command
        .arg(if all { "--all" } else { "hosts/laptop" })
        .args(["--no-prompt", "--target"])
        .arg(&fixture.home);
    let output = command.output().unwrap();
    let mode = fs::metadata(&directory).unwrap().permissions().mode() & 0o777;
    // Reopen before asserting so a failing regression can still clean up its fixture.
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(mode, 0o500);
    for app in ["git", "ssh"] {
        assert_eq!(
            fs::read_to_string(directory.join(format!("new-{app}"))).unwrap(),
            format!("new {app}")
        );
    }
}

#[cfg(unix)]
#[rstest::rstest]
fn failed_sync_still_finalizes_directories_of_published_participants(
    #[values(false, true)] all: bool,
) {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    fixture.apply();
    if all {
        // Separate selected roots must share failure finalization even without a common uses graph.
        fs::write(fixture.source.join("hosts/laptop/over.yaml"), "{}").unwrap();
    }
    for app in ["git", "ssh"] {
        fs::write(
            fixture.source.join(format!("apps/{app}/over.yaml")),
            "rules:\n  - {path: .config/systemd/user, permissions: '0500'}\n",
        )
        .unwrap();
    }
    fs::write(
        fixture.source.join("apps/git/.config/systemd/user/new-git"),
        "published",
    )
    .unwrap();
    fs::write(
        fixture.source.join("apps/ssh/.config/systemd/user/ssh"),
        "source update",
    )
    .unwrap();
    commit_all(&fixture.repo());
    let directory = fixture.home.join(".config/systemd/user");
    let readonly = directory.join("ssh");
    // The later participant fails preflight after the first has already published.
    fs::set_permissions(&readonly, fs::Permissions::from_mode(0o444)).unwrap();
    let output = fixture
        .command("sync")
        .arg(if all { "--all" } else { "hosts/laptop" })
        .args(["--no-prompt", "--target"])
        .arg(&fixture.home)
        .output()
        .unwrap();
    let mode = fs::metadata(&directory).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&readonly, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("read-only"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(mode, 0o500);
    assert_eq!(fs::read(directory.join("new-git")).unwrap(), b"published");
    assert_eq!(fs::read(readonly).unwrap(), b"ssh\n");
}

#[cfg(unix)]
#[test]
fn sync_all_preflights_directory_policies_across_independent_roots() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.source.join("hosts/laptop/over.yaml"), "{}").unwrap();
    for (app, mode) in [("git", "0500"), ("ssh", "0700")] {
        fs::write(
            fixture.source.join(format!("apps/{app}/over.yaml")),
            format!("rules:\n  - {{path: .config/systemd/user, permissions: '{mode}'}}\n"),
        )
        .unwrap();
        fs::write(
            fixture
                .source
                .join(format!("apps/{app}/.config/systemd/user/new-{app}")),
            "never publish",
        )
        .unwrap();
    }
    commit_all(&fixture.repo());
    let state_path = fixture.temp.path().join("state/over/virtual_checkout.toml");
    let state = fs::read(&state_path).unwrap();
    let index = fs::read(fixture.repo().path().join("index")).unwrap();
    fixture
        .command("sync")
        .args(["--all", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains("conflicting directory metadata"));
    assert_eq!(fs::read(state_path).unwrap(), state);
    assert_eq!(
        fs::read(fixture.repo().path().join("index")).unwrap(),
        index
    );
    for app in ["git", "ssh"] {
        assert!(
            !fixture
                .home
                .join(format!(".config/systemd/user/new-{app}"))
                .exists()
        );
    }
}

#[test]
fn sync_all_preserves_independent_root_rendering_contexts() {
    let fixture = Fixture::new();
    fs::write(
        fixture.source.join("hosts/laptop/over.yaml"),
        "mode: symlink\n",
    )
    .unwrap();
    for app in ["git", "ssh"] {
        fs::write(fixture.source.join(format!("apps/{app}/over.yaml")),
            format!("data: {{value: {app}}}\nrules:\n  - {{path: '**/*.jinja', template: true, strip_extension: true}}\n")).unwrap();
        fs::write(
            fixture
                .source
                .join(format!("apps/{app}/.env.d/{app}.jinja")),
            "{{ data.value }} base",
        )
        .unwrap();
        fs::remove_file(fixture.source.join(format!("apps/{app}/.env.d/{app}"))).unwrap();
    }
    commit_all(&fixture.repo());
    for app in ["git", "ssh"] {
        fixture
            .command("apply")
            .arg(format!("apps/{app}"))
            .args(["--no-prompt", "--target"])
            .arg(&fixture.home)
            .assert()
            .success();
        fs::write(
            fixture
                .source
                .join(format!("apps/{app}/.env.d/{app}.jinja")),
            "{{ data.value }} updated",
        )
        .unwrap();
    }
    commit_all(&fixture.repo());
    fixture
        .command("sync")
        .args(["--all", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    for app in ["git", "ssh"] {
        assert_eq!(
            fs::read_to_string(fixture.home.join(format!(".env.d/{app}"))).unwrap(),
            format!("{app} updated")
        );
    }
}

#[cfg(unix)]
#[rstest::rstest]
#[case("mode", false, false)]
#[case("mode", true, false)]
#[case("mode", false, true)]
#[case("mode", true, true)]
#[case("owner", false, false)]
#[case("group", true, false)]
fn disjoint_projections_reject_conflicting_directory_metadata_before_any_publication(
    #[case] field: &str,
    #[case] reversed: bool,
    #[case] alias: bool,
) {
    use serde_json::json;
    use std::os::unix::fs::MetadataExt;

    let fixture = Fixture::new();
    let actual = fs::metadata(&fixture.source).unwrap();
    let id = if field == "owner" {
        actual.uid()
    } else {
        actual.gid()
    };
    let other = if id == 0 { 1 } else { 0 };
    for (app, value) in [("git", id), ("ssh", other)] {
        let permissions = if field == "mode" {
            json!(if app == "git" { "0700" } else { "0750" })
        } else {
            json!({(field): value})
        };
        let mut policy =
            json!({"rules": [{"path": ".config/systemd", "permissions": permissions}]});
        if alias {
            // Different root spellings still reach the same prospective nested directory.
            policy["target"] = json!(if app == "git" {
                "~/real/nested"
            } else {
                "~/alias/nested"
            });
        }
        fs::write(
            fixture.source.join(format!("apps/{app}/over.yaml")),
            policy.to_string(),
        )
        .unwrap();
    }
    if reversed {
        fs::write(
            fixture.source.join("hosts/laptop/over.yaml"),
            "uses: [apps/ssh, apps/git]\n",
        )
        .unwrap();
    }
    if alias {
        fs::create_dir_all(fixture.home.join("real")).unwrap();
        std::os::unix::fs::symlink(fixture.home.join("real"), fixture.home.join("alias")).unwrap();
    }
    commit_all(&fixture.repo());
    let index = fs::read(fixture.repo().path().join("index")).unwrap();
    fixture
        .command("apply")
        .args(["hosts/laptop", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains("conflicting directory metadata"))
        .stderr(contains("apps/git"))
        .stderr(contains("apps/ssh"))
        .stderr(contains(".config/systemd"));
    assert!(!fixture.home.join(".gitrc").exists());
    assert!(!fixture.home.join(".sshrc").exists());
    assert!(!fixture.home.join("real/nested").exists());
    assert!(
        !fixture
            .temp
            .path()
            .join("state/over/virtual_checkout.toml")
            .exists()
    );
    assert_eq!(
        fs::read(fixture.repo().path().join("index")).unwrap(),
        index
    );
}

#[cfg(unix)]
#[rstest::rstest]
#[case(false, false)]
#[case(true, false)]
#[case(false, true)]
#[case(true, true)]
fn complementary_directory_requirements_merge_independently_of_participant_order(
    #[case] reversed: bool,
    #[case] alias: bool,
) {
    use serde_json::json;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let fixture = Fixture::new();
    let actual = fs::metadata(&fixture.source).unwrap();
    for (app, permissions) in [
        ("git", json!({"mode": "2500", "owner": actual.uid()})),
        // A numeric string exercises identity normalization without needing sudo.
        (
            "ssh",
            json!({"owner": actual.uid().to_string(), "group": actual.gid()}),
        ),
    ] {
        let mut policy = json!({"rules": [
            {"path": ".config/systemd", "permissions": permissions},
            {"path": ".config/systemd/user", "permissions": "0550"}
        ]});
        if alias {
            policy["target"] = json!(if app == "git" {
                "~/real/nested"
            } else {
                "~/alias/nested"
            });
        }
        fs::write(
            fixture.source.join(format!("apps/{app}/over.yaml")),
            policy.to_string(),
        )
        .unwrap();
    }
    if reversed {
        fs::write(
            fixture.source.join("hosts/laptop/over.yaml"),
            "uses: [apps/ssh, apps/git]\n",
        )
        .unwrap();
    }
    if alias {
        fs::create_dir_all(fixture.home.join("real")).unwrap();
        std::os::unix::fs::symlink(fixture.home.join("real"), fixture.home.join("alias")).unwrap();
    }
    commit_all(&fixture.repo());
    fixture.apply();
    let root = if alias {
        fixture.home.join("real/nested")
    } else {
        fixture.home.clone()
    };
    let parent = root.join(".config/systemd");
    let metadata = fs::metadata(&parent).unwrap();
    // Reopen parents before assertions so a failure cannot strand fixture contents.
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    let child = fs::metadata(parent.join("user")).unwrap();
    fs::set_permissions(parent.join("user"), fs::Permissions::from_mode(0o700)).unwrap();
    // Applying ownership separately after this mode would trip the set-id guard;
    // a single fieldwise-merged finalization applies ownership before the mode.
    assert_eq!(metadata.permissions().mode() & 0o7777, 0o2500);
    assert_eq!(metadata.uid(), actual.uid());
    assert_eq!(metadata.gid(), actual.gid());
    assert_eq!(child.permissions().mode() & 0o777, 0o550);
    for app in ["git", "ssh"] {
        assert_eq!(
            fs::read_to_string(parent.join("user").join(app)).unwrap(),
            format!("{app}\n")
        );
    }
}

#[rstest::rstest]
#[case(".dotfiles")]
#[case(".dotfiles/untracked")]
#[case(".dotfiles/apps/git/.gitrc")]
fn nested_sources_are_protected_before_any_checkout_is_published(#[case] destination: &str) {
    let fixture = Fixture::with_nested_source(true);
    let malicious = fixture.source.join("apps/git").join(destination);
    fs::create_dir_all(malicious.parent().unwrap()).unwrap();
    // The final case deliberately matches an existing file: adoption must not
    // grant ownership inside the source any more than overwriting would.
    fs::write(malicious, "git\n").unwrap();
    commit_all(&fixture.repo());
    let repo = fixture.repo();
    let head = repo.head().unwrap().target();
    let index = fs::read(repo.path().join("index")).unwrap();
    let config = fs::read(repo.path().join("config")).unwrap();
    fixture
        .command("apply")
        .args(["hosts/laptop", "--force", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains("protected source storage"));
    assert!(!fixture.home.join(".env.d").exists());
    assert!(
        !fixture
            .temp
            .path()
            .join("state/over/virtual_checkout.toml")
            .exists()
    );
    assert_eq!(fixture.repo().head().unwrap().target(), head);
    assert_eq!(fs::read(repo.path().join("index")).unwrap(), index);
    assert_eq!(fs::read(repo.path().join("config")).unwrap(), config);
    assert_eq!(
        fs::read(fixture.source.join("apps/git/.gitrc")).unwrap(),
        b"git\n"
    );
}

#[cfg(unix)]
#[rstest::rstest]
#[case(false)]
#[case(true)]
fn aliases_cannot_grant_deployment_authority_inside_the_source(#[case] leaf: bool) {
    let fixture = Fixture::with_nested_source(true);
    let alias = fixture.home.join(".env.d");
    if leaf {
        fs::create_dir_all(&alias).unwrap();
        std::os::unix::fs::symlink(fixture.source.join("apps/git/.gitrc"), alias.join("git"))
            .unwrap();
    } else {
        std::os::unix::fs::symlink(&fixture.source, &alias).unwrap();
    }
    let result = fixture
        .command("apply")
        .args(["apps/git", "--force", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert();
    if leaf {
        result.success();
    } else {
        result
            .failure()
            .stderr(contains("protected source storage"));
        assert!(!fixture.home.join(".alias.d").exists());
    }
    assert_eq!(
        fs::read(fixture.source.join("apps/git/.gitrc")).unwrap(),
        b"git\n"
    );
}

#[test]
fn excluded_source_paths_do_not_block_disjoint_home_checkouts() {
    let fixture = Fixture::with_nested_source(true);
    fs::create_dir_all(fixture.source.join("apps/git/.dotfiles")).unwrap();
    fs::write(
        fixture.source.join("apps/git/.dotfiles/private"),
        "never deploy",
    )
    .unwrap();
    fs::write(
        fixture.source.join("apps/git/over.yaml"),
        "exclude: [.dotfiles]\n",
    )
    .unwrap();
    commit_all(&fixture.repo());
    fixture.apply();
    assert!(!fixture.source.join("private").exists());
    assert_eq!(fs::read(fixture.home.join(".gitrc")).unwrap(), b"git\n");
}

#[test]
fn a_separate_git_directory_is_protected_from_checkout_outputs() {
    let fixture = Fixture::with_nested_source(true);
    let admin = fixture.home.join("admin");
    fs::rename(fixture.source.join(".git"), &admin).unwrap();
    fs::write(
        fixture.source.join(".git"),
        format!("gitdir: {}\n", admin.display()),
    )
    .unwrap();
    fs::create_dir_all(fixture.source.join("apps/git/admin")).unwrap();
    fs::write(
        fixture.source.join("apps/git/admin/config"),
        "overwrite config",
    )
    .unwrap();
    commit_all(&fixture.repo());
    let config = fs::read(admin.join("config")).unwrap();
    fixture
        .command("apply")
        .args(["apps/git", "--force", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains("protected source storage"));
    assert_eq!(fs::read(admin.join("config")).unwrap(), config);
    assert!(!fixture.home.join(".env.d").exists());
}

#[cfg(unix)]
#[rstest::rstest]
#[case(false)]
#[case(true)]
fn linked_worktrees_protect_both_private_and_common_git_storage(#[case] private: bool) {
    let mut fixture = Fixture::with_nested_source(true);
    let linked = fixture.home.join("linked");
    fixture.repo().worktree("linked", &linked, None).unwrap();
    fixture.source = linked;
    let repo = fixture.repo();
    let storage = if private {
        repo.path()
    } else {
        repo.commondir()
    };
    std::os::unix::fs::symlink(storage, fixture.home.join("admin")).unwrap();
    fs::create_dir_all(fixture.source.join("apps/git/admin")).unwrap();
    fs::write(fixture.source.join("apps/git/admin/new"), "unsafe output").unwrap();
    commit_all(&fixture.repo());
    let repo = fixture.repo();
    let config = fs::read(repo.commondir().join("config")).unwrap();
    let index = fs::read(repo.path().join("index")).unwrap();
    fixture
        .command("apply")
        .args(["apps/git", "--force", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains("protected source storage"));
    assert_eq!(fs::read(repo.commondir().join("config")).unwrap(), config);
    assert_eq!(fs::read(repo.path().join("index")).unwrap(), index);
    assert!(!fixture.home.join(".env.d").exists());
}

#[test]
fn source_updates_cannot_acquire_the_source_repository_as_a_destination() {
    let fixture = Fixture::with_nested_source(true);
    fixture.apply();
    fs::create_dir_all(fixture.source.join("apps/git/.dotfiles")).unwrap();
    fs::write(fixture.source.join("apps/git/.dotfiles/new"), "unsafe").unwrap();
    fs::write(
        fixture.source.join("apps/git/.env.d/git"),
        "safe sibling update",
    )
    .unwrap();
    commit_all(&fixture.repo());
    let index = fs::read(fixture.repo().path().join("index")).unwrap();
    let state_path = fixture.temp.path().join("state/over/virtual_checkout.toml");
    let state = fs::read(&state_path).unwrap();
    fixture
        .command("sync")
        .args(["apps/git", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains("protected source storage"));
    assert!(!fixture.source.join("new").exists());
    assert_eq!(fs::read(fixture.home.join(".env.d/git")).unwrap(), b"git\n");
    assert_eq!(
        fs::read(fixture.repo().path().join("index")).unwrap(),
        index
    );
    assert_eq!(fs::read(state_path).unwrap(), state);
}

#[test]
fn explicit_acquisition_cannot_claim_files_inside_the_source() {
    let fixture = Fixture::with_nested_source(true);
    fixture.apply();
    let private = fixture.source.join("private");
    fs::write(&private, "keep source content").unwrap();
    let index = fs::read(fixture.repo().path().join("index")).unwrap();
    fixture
        .command("add")
        .args(["--overlay", "apps/git", "--target"])
        .arg(&fixture.home)
        .arg(&private)
        .assert()
        .failure()
        .stderr(contains("protected source storage"));
    assert_eq!(fs::read(private).unwrap(), b"keep source content");
    assert_eq!(
        fs::read(fixture.repo().path().join("index")).unwrap(),
        index
    );
}

#[test]
fn an_explicit_checkout_target_can_be_a_source_containing_home() {
    let fixture = Fixture::with_nested_source(true);
    fs::write(
        fixture.source.join("apps/git/over.yaml"),
        format!("target: {:?}\n", fixture.home.to_string_lossy()),
    )
    .unwrap();
    commit_all(&fixture.repo());
    fixture
        .command("apply")
        .args(["apps/git", "--no-prompt"])
        .assert()
        .success();
    assert_eq!(fs::read(fixture.home.join(".env.d/git")).unwrap(), b"git\n");
}

#[test]
fn ordinary_siblings_of_generated_files_cannot_write_inside_the_source() {
    let fixture = Fixture::with_nested_source(true);
    fs::write(
        fixture.source.join("apps/git/over.yaml"),
        "rules:\n  - {path: '*.jinja', template: true, strip_extension: true}\n",
    )
    .unwrap();
    fs::write(fixture.source.join("apps/git/safe.jinja"), "safe output").unwrap();
    fs::create_dir_all(fixture.source.join("apps/git/.dotfiles")).unwrap();
    fs::write(
        fixture.source.join("apps/git/.dotfiles/unsafe"),
        "unsafe sibling",
    )
    .unwrap();
    commit_all(&fixture.repo());
    fixture
        .command("apply")
        .args(["apps/git", "--force", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains("protected source storage"));
    assert!(!fixture.home.join("safe").exists());
    assert!(!fixture.source.join("unsafe").exists());
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn generated_checkout_destinations_cannot_enter_the_source(#[case] unsafe_destination: bool) {
    let fixture = Fixture::with_nested_source(true);
    fs::write(fixture.source.join("apps/git/over.yaml"), "data: {directory: .dotfiles}\nrules:\n  - {path: '**/*.jinja', template: true, strip_extension: true}\n").unwrap();
    let directory = if unsafe_destination {
        "{{ data.directory }}"
    } else {
        "rendered"
    };
    let template = fixture
        .source
        .join("apps/git")
        .join(directory)
        .join("new.jinja");
    fs::create_dir_all(template.parent().unwrap()).unwrap();
    fs::write(template, "rendered content\n").unwrap();
    commit_all(&fixture.repo());
    if unsafe_destination {
        fixture
            .command("apply")
            .args(["apps/git", "--force", "--no-prompt", "--target"])
            .arg(&fixture.home)
            .assert()
            .failure()
            .stderr(contains("protected source storage"));
        assert!(!fixture.home.join(".env.d").exists());
        assert!(!fixture.source.join("new").exists());
    } else {
        fixture.apply();
        fixture.apply();
        assert_eq!(
            fs::read(fixture.home.join("rendered/new")).unwrap(),
            b"rendered content"
        );
        assert_eq!(fs::read(fixture.home.join(".env.d/git")).unwrap(), b"git\n");
    }
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn flat_checkout_overlays_share_fragments_and_root_files_without_owning_foreign_content(
    #[case] nested: bool,
) {
    let fixture = Fixture::with_nested_source(nested);
    fs::create_dir_all(&fixture.home).unwrap();
    fs::write(fixture.home.join("foreign"), "keep").unwrap();
    fixture.apply();
    fixture.apply();
    for command in ["status", "diff"] {
        fixture
            .command(command)
            .args(["hosts/laptop", "--target"])
            .arg(&fixture.home)
            .assert()
            .success();
    }
    for app in ["git", "ssh"] {
        for directory in [
            ".env.d",
            ".alias.d",
            ".config/systemd/user",
            ".local/bin",
            "",
        ] {
            let path = fixture.home.join(directory).join(if directory.is_empty() {
                format!(".{app}rc")
            } else {
                app.into()
            });
            assert!(path.is_file() && !path.is_symlink(), "{}", path.display());
            assert_eq!(fs::read_to_string(path).unwrap(), format!("{app}\n"));
        }
    }
    assert!(!fixture.home.join(".git").exists());
    assert_eq!(fs::read(fixture.home.join("foreign")).unwrap(), b"keep");
    let repo = fixture.repo();
    assert!(
        repo.index()
            .unwrap()
            .get_path(Path::new("apps/git/foreign"), 0)
            .is_none()
    );
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn reverse_add_and_commit_isolate_siblings_sharing_a_target(#[case] nested: bool) {
    let fixture = Fixture::with_nested_source(nested);
    fixture.apply();
    fs::write(fixture.home.join(".env.d/git"), "staged git").unwrap();
    fs::write(fixture.home.join(".env.d/ssh"), "staged ssh").unwrap();
    fixture.add("apps/git", &fixture.home.join(".env.d"));
    let repo = fixture.repo();
    let index = repo.index().unwrap();
    let ssh = index.get_path(Path::new("apps/ssh/.env.d/ssh"), 0).unwrap();
    assert_eq!(repo.find_blob(ssh.id).unwrap().content(), b"ssh\n");
    fixture.add("apps/ssh", &fixture.home.join(".env.d/ssh"));
    fs::write(fixture.home.join(".env.d/git"), "later git").unwrap();
    fixture
        .command("commit")
        .args(["apps/git", "--no-prompt", "-m", "git only"])
        .assert()
        .success();
    let head = repo.head().unwrap().peel_to_tree().unwrap();
    let git = head.get_path(Path::new("apps/git/.env.d/git")).unwrap();
    let ssh = head.get_path(Path::new("apps/ssh/.env.d/ssh")).unwrap();
    assert_eq!(repo.find_blob(git.id()).unwrap().content(), b"later git");
    assert_eq!(repo.find_blob(ssh.id()).unwrap().content(), b"ssh\n");
    assert_eq!(
        fs::read(fixture.home.join(".env.d/git")).unwrap(),
        b"later git"
    );
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn a_named_file_selects_its_owner_inside_a_shared_home(#[case] nested: bool) {
    let fixture = Fixture::with_nested_source(nested);
    fixture.apply();
    fs::write(fixture.home.join(".env.d/git"), "current git").unwrap();
    fs::write(fixture.home.join(".env.d/ssh"), "staged ssh").unwrap();
    fixture.add("apps/ssh", &fixture.home.join(".env.d/ssh"));
    fixture
        .command("commit")
        .current_dir(&fixture.home)
        .args(["--no-prompt"])
        .arg(".env.d/git")
        .assert()
        .success();
    let repo = fixture.repo();
    let head = repo.head().unwrap().peel_to_tree().unwrap();
    let git = head.get_path(Path::new("apps/git/.env.d/git")).unwrap();
    let ssh = head.get_path(Path::new("apps/ssh/.env.d/ssh")).unwrap();
    assert_eq!(repo.find_blob(git.id()).unwrap().content(), b"current git");
    assert_eq!(repo.find_blob(ssh.id()).unwrap().content(), b"ssh\n");
    let indexed = common::staged_index(&repo)
        .get_path(Path::new("apps/ssh/.env.d/ssh"), 0)
        .unwrap();
    assert_eq!(repo.find_blob(indexed.id).unwrap().content(), b"staged ssh");
    fixture
        .command("sync")
        .args(["apps/git", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
}

#[test]
fn files_owned_by_different_overlays_are_committed_together() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.home.join(".env.d/git"), "current git").unwrap();
    fs::write(fixture.home.join(".env.d/ssh"), "current ssh").unwrap();
    let repo = fixture.repo();
    let head = repo.head().unwrap().peel_to_commit().unwrap().id();
    fixture
        .command("commit")
        .current_dir(&fixture.home)
        .args(["--no-prompt"])
        .args([".env.d/git", ".env.d/ssh"])
        .assert()
        .success();
    // One commit carries both overlays' files.
    let tip = repo.head().unwrap().peel_to_commit().unwrap();
    assert_eq!(tip.parent_id(0).unwrap(), head);
    let tree = tip.tree().unwrap();
    for (path, content) in [
        ("apps/git/.env.d/git", "current git"),
        ("apps/ssh/.env.d/ssh", "current ssh"),
    ] {
        let entry = tree.get_path(Path::new(path)).unwrap();
        assert_eq!(
            repo.find_blob(entry.id()).unwrap().content(),
            content.as_bytes()
        );
    }
}

#[test]
fn a_shared_directory_operand_requires_naming_an_owner_and_preserves_all_changes() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.home.join(".env.d/git"), "current git").unwrap();
    fs::write(fixture.home.join(".env.d/ssh"), "current ssh").unwrap();
    let repo = fixture.repo();
    let head = repo.head().unwrap().target();
    let index = fs::read(repo.path().join("index")).unwrap();
    let mut command = fixture.command("commit");
    command
        .current_dir(&fixture.home)
        .args(["--no-prompt"])
        .args([".env.d", ".env.d/git"]);
    // The refusal lists both owners so the user knows which overlay names are valid.
    command.assert().failure().stderr(
        contains("is owned by several overlays")
            .and(contains("apps/git"))
            .and(contains("apps/ssh"))
            .and(contains("name the overlay")),
    );
    assert_eq!(repo.head().unwrap().target(), head);
    assert_eq!(fs::read(repo.path().join("index")).unwrap(), index);
    assert_eq!(
        fs::read(fixture.home.join(".env.d/git")).unwrap(),
        b"current git"
    );
    assert_eq!(
        fs::read(fixture.home.join(".env.d/ssh")).unwrap(),
        b"current ssh"
    );
}

#[test]
fn naming_one_owner_covers_a_shared_directory_operand() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.home.join(".env.d/git"), "current git").unwrap();
    fs::write(fixture.home.join(".env.d/ssh"), "current ssh").unwrap();
    let repo = fixture.repo();
    fixture
        .command("commit")
        .current_dir(&fixture.home)
        .args(["apps/git", "--no-prompt", "--message", "git only"])
        .arg(".env.d")
        .assert()
        .success();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    let blob = |path: &str| {
        repo.find_blob(tree.get_path(Path::new(path)).unwrap().id())
            .unwrap()
            .content()
            .to_vec()
    };
    // The named overlay records its own file below the shared directory...
    assert_eq!(blob("apps/git/.env.d/git"), b"current git");
    // ...and the sibling's edit is left uncommitted in the checkout.
    assert_eq!(blob("apps/ssh/.env.d/ssh"), b"ssh\n");
    assert_eq!(
        fs::read(fixture.home.join(".env.d/ssh")).unwrap(),
        b"current ssh"
    );
}

#[test]
fn a_sibling_overlays_file_is_not_committed_by_naming_another_overlay_alone() {
    let fixture = Fixture::new();
    fixture.apply();
    fs::write(fixture.home.join(".env.d/ssh"), "current ssh").unwrap();
    let repo = fixture.repo();
    let head = repo.head().unwrap().target();
    // Naming only apps/git commits apps/git's changes; apps/ssh's edit is not among them.
    fixture
        .command("commit")
        .args(["apps/git", "--no-prompt", "--message", "nothing of git"])
        .assert()
        .success();
    assert_eq!(repo.head().unwrap().target(), head);
    assert_eq!(
        fs::read(fixture.home.join(".env.d/ssh")).unwrap(),
        b"current ssh"
    );
}

#[test]
fn explicitly_acquired_files_remain_regular_and_cannot_be_stolen_by_a_sibling() {
    let fixture = Fixture::new();
    fixture.apply();
    let fresh = fixture.home.join(".env.d/fresh");
    fs::write(&fresh, "new").unwrap();
    fixture
        .command("add")
        .arg("--target")
        .arg(&fixture.home)
        .arg(&fresh)
        .assert()
        .failure();
    fixture.add("apps/git", &fresh);
    assert!(!fresh.is_symlink());
    fixture
        .command("add")
        .args(["--overlay", "apps/ssh", "--target"])
        .arg(&fixture.home)
        .arg(&fresh)
        .assert()
        .failure()
        .stderr(contains("conflicting target ownership"));
    assert_eq!(fs::read(&fresh).unwrap(), b"new");
    assert!(
        fixture
            .repo()
            .index()
            .unwrap()
            .get_path(Path::new("apps/ssh/.env.d/fresh"), 0)
            .is_none()
    );
}

#[rstest::rstest]
#[case("collision")]
#[case("git\n")]
fn duplicate_projected_files_fail_before_any_destination_is_created(#[case] content: &str) {
    let fixture = Fixture::new();
    fs::write(fixture.source.join("apps/ssh/.env.d/git"), content).unwrap();
    fixture
        .command("apply")
        .args(["hosts/laptop", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains("conflicting target ownership"));
    assert!(!fixture.home.exists());
}

#[test]
fn composition_lint_works_without_git_or_deployment_state() {
    let fixture = Fixture::new();
    fs::remove_dir_all(fixture.source.join(".git")).unwrap();
    fixture
        .command("lint")
        .args(["hosts/laptop", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    assert!(!fixture.home.exists());
    assert!(!fixture.temp.path().join("state").exists());
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn source_sync_and_unapply_preserve_sibling_fragments_and_associations(#[case] nested: bool) {
    let fixture = Fixture::with_nested_source(nested);
    fixture.apply();
    fs::write(fixture.home.join(".env.d/ssh"), "ssh target edit").unwrap();
    fs::write(
        fixture.source.join("apps/git/.env.d/git"),
        "git source edit",
    )
    .unwrap();
    fs::write(
        fixture.source.join("apps/git/.env.d/added"),
        "source addition",
    )
    .unwrap();
    fs::remove_file(fixture.source.join("apps/git/.alias.d/git")).unwrap();
    commit_all(&fixture.repo());
    fixture
        .command("sync")
        .args(["apps/git", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    assert_eq!(
        fs::read(fixture.home.join(".env.d/git")).unwrap(),
        b"git source edit"
    );
    assert_eq!(
        fs::read(fixture.home.join(".env.d/added")).unwrap(),
        b"source addition"
    );
    assert!(!fixture.home.join(".alias.d/git").exists());
    fixture
        .command("unapply")
        .args(["apps/git", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    assert!(!fixture.home.join(".env.d/git").exists());
    assert!(!fixture.home.join(".env.d/added").exists());
    assert_eq!(
        fs::read(fixture.home.join(".env.d/ssh")).unwrap(),
        b"ssh target edit"
    );
    fixture.add("apps/ssh", &fixture.home.join(".env.d/ssh"));
}

#[test]
fn resetting_an_acquisition_does_not_release_its_ownership() {
    let fixture = Fixture::new();
    fixture.apply();
    let fresh = fixture.home.join(".env.d/fresh");
    fs::write(&fresh, "reserved").unwrap();
    fixture.add("apps/git", &fresh);
    let repo = fixture.repo();
    let mut index = repo.index().unwrap();
    index
        .remove_path(Path::new("apps/git/.env.d/fresh"))
        .unwrap();
    index.write().unwrap();
    fixture
        .command("add")
        .args(["--overlay", "apps/ssh", "--target"])
        .arg(&fixture.home)
        .arg(&fresh)
        .assert()
        .failure()
        .stderr(contains("conflicting target ownership"));
    fixture
        .command("add")
        .arg("--target")
        .arg(&fixture.home)
        .arg(&fresh)
        .assert()
        .success();
}

#[cfg(unix)]
#[test]
fn aliases_inside_shared_containers_cannot_hide_file_conflicts() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.home.join(".env.d")).unwrap();
    std::os::unix::fs::symlink(fixture.home.join(".env.d"), fixture.home.join(".alias.d")).unwrap();
    fs::write(
        fixture.source.join("apps/ssh/.alias.d/git"),
        "aliased conflict",
    )
    .unwrap();
    fixture
        .command("apply")
        .args(["hosts/laptop", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains("conflicting target ownership"));
    assert!(!fixture.home.join(".env.d/git").exists());
}

#[test]
fn simultaneous_acquisitions_of_a_shared_leaf_have_only_one_owner() {
    let fixture = Fixture::new();
    fixture.apply();
    let fresh = fixture.home.join(".env.d/fresh");
    fs::write(&fresh, "one owner").unwrap();
    let mut commands = Vec::new();
    for overlay in ["apps/git", "apps/ssh"] {
        let mut command = fixture.command("add");
        command
            .args(["--overlay", overlay, "--target"])
            .arg(&fixture.home)
            .arg(&fresh);
        commands.push(command);
    }
    let results = std::thread::scope(|scope| {
        let workers: Vec<_> = commands
            .iter_mut()
            .map(|command| scope.spawn(move || command.output().unwrap()))
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        results
            .iter()
            .filter(|output| output.status.success())
            .count(),
        1
    );
    let index = common::staged_index(&fixture.repo());
    assert_eq!(
        ["apps/git/.env.d/fresh", "apps/ssh/.env.d/fresh"]
            .iter()
            .filter(|path| index.get_path(Path::new(path), 0).is_some())
            .count(),
        1
    );
    assert!(!fresh.is_symlink());
}

#[test]
fn an_interrupted_initialization_keeps_ownership_and_completes_on_reapply() {
    let fixture = Fixture::new();
    fixture.apply();
    let path = fixture.temp.path().join("state/over/virtual_checkout.toml");
    let mut document: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    for (_, record) in document["state"]["checkouts"]
        .as_table_mut()
        .unwrap()
        .iter_mut()
    {
        if record["overlay"].as_str() == Some("apps/git") {
            record["initializing"] = true.into();
        }
    }
    fs::write(&path, toml::to_string(&document).unwrap()).unwrap();
    fs::remove_file(fixture.home.join(".gitrc")).unwrap();
    fixture
        .command("apply")
        .args(["apps/git", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    assert_eq!(fs::read(fixture.home.join(".gitrc")).unwrap(), b"git\n");
    fixture.add("apps/git", &fixture.home.join(".gitrc"));
    fixture.add("apps/ssh", &fixture.home.join(".sshrc"));
    let document: toml::Value = toml::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    assert!(
        document["state"]["checkouts"]
            .as_table()
            .unwrap()
            .values()
            .all(|record| record["initializing"].as_bool() == Some(false))
    );
}

#[test]
fn legacy_exclusive_associations_are_not_silently_narrowed_by_fresh_composition() {
    let fixture = Fixture::new();
    fixture.apply();
    let path = fixture.temp.path().join("state/over/virtual_checkout.toml");
    let mut document: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    document["version"] = 2.into();
    let records = document["state"]["checkouts"].as_table_mut().unwrap();
    let mut record = records
        .values()
        .find(|record| record["overlay"].as_str() == Some("apps/git"))
        .unwrap()
        .clone();
    record["scope"].as_table_mut().unwrap().remove("projection");
    record.as_table_mut().unwrap().remove("initializing");
    records.clear();
    records.insert(
        fixture
            .home
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        record,
    );
    fs::write(&path, toml::to_string(&document).unwrap()).unwrap();
    let before = fs::read(&path).unwrap();
    fixture
        .command("lint")
        .args(["hosts/laptop", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stdout(contains("conflicting target ownership"));
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(fs::read(fixture.home.join(".env.d/ssh")).unwrap(), b"ssh\n");
}

#[cfg(unix)]
#[test]
fn force_replaces_a_destination_symlink_without_touching_its_referent() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.home.join(".env.d")).unwrap();
    let source = fixture.source.join("apps/git/.env.d/git");
    let target = fixture.home.join(".env.d/git");
    std::os::unix::fs::symlink(&source, &target).unwrap();
    fixture
        .command("apply")
        .args(["apps/git", "--force", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    assert_eq!(fs::read_to_string(target).unwrap(), "git\n");
    assert_eq!(fs::read_to_string(source).unwrap(), "git\n");
}

#[cfg(unix)]
#[test]
fn status_reports_missing_checkout_setup_for_a_deployed_symlink() {
    let fixture = Fixture::new();
    let main = fixture.source.join("apps/main");
    let dep = fixture.source.join("apps/dep");
    fs::create_dir_all(&main).unwrap();
    fs::create_dir_all(&dep).unwrap();
    fs::write(main.join("over.yaml"), "uses: [apps/dep]\n").unwrap();
    fs::write(main.join("main.conf"), "main\n").unwrap();
    let source = dep.join("tool.conf");
    fs::write(&source, "dependency\n").unwrap();
    let repo = fixture.repo();
    commit_all(&repo);

    fs::create_dir_all(&fixture.home).unwrap();
    let target = fixture.home.join("tool.conf");
    std::os::unix::fs::symlink(&source, &target).unwrap();
    let state = fixture.temp.path().join("state/over/virtual_checkout.toml");
    let index = repo.path().join("index");
    let config = repo.path().join("config");
    let before_index = fs::read(&index).unwrap();
    let before_config = fs::read(&config).unwrap();
    assert!(!state.exists());
    fixture
        .command("status")
        .args(["--debug", "--target"])
        .arg(&fixture.home)
        .args(["--", "apps/main"])
        .assert()
        .success()
        .stdout(contains("apps/dep ("))
        .stdout(contains("Checkout setup is missing"))
        .stdout(contains("unapply the old symlink layout first").not());
    fixture
        .command("status")
        .args(["--short", "--target"])
        .arg(&fixture.home)
        .args(["--", "apps/main"])
        .assert()
        .success()
        .stdout("")
        .stderr("");

    assert_eq!(fs::read_link(&target).unwrap(), source);
    assert_eq!(fs::read_to_string(&source).unwrap(), "dependency\n");
    assert_eq!(fs::read(index).unwrap(), before_index);
    assert_eq!(fs::read(config).unwrap(), before_config);
    assert!(!state.exists());
    assert!(
        !state
            .with_file_name("virtual_checkout.mutation.lock")
            .exists()
    );

    fixture
        .command("apply")
        .args(["--dry-run", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .args(["--", "apps/main"])
        .assert()
        .success()
        .stdout(contains("conflict"));
    assert_eq!(fs::read_link(target).unwrap(), source);
    assert!(!state.exists());
}

#[cfg(unix)]
#[rstest::rstest]
fn status_preserves_changes_from_siblings_of_an_uninitialized_checkout(
    #[values(false, true)] overlapping: bool,
) {
    let fixture = Fixture::new();
    let source = &fixture.source;
    let home = &fixture.home;
    let host = source.join("hosts/laptop/over.yaml");
    for (name, spec, file) in [
        (
            "blocked",
            "rules: [{path: legacy, target: '~/mapped'}]\n",
            "legacy/file",
        ),
        ("native", "mode: symlink\n", "native.conf"),
    ] {
        let app = source.join("apps").join(name);
        fs::create_dir_all(app.join(file).parent().unwrap()).unwrap();
        fs::write(app.join("over.yaml"), spec).unwrap();
        fs::write(app.join(file), "original\n").unwrap();
    }
    fs::write(&host, "uses: [apps/git, apps/native, apps/blocked]\n").unwrap();
    let repo = fixture.repo();
    commit_all(&repo);
    fixture
        .command("apply")
        .args(["apps/git", "--no-prompt", "--target"])
        .arg(home)
        .assert()
        .success();
    fs::create_dir_all(home.join("mapped")).unwrap();
    let blocked = source.join("apps/blocked/legacy/file");
    let blocked_target = home.join("mapped/file");
    std::os::unix::fs::symlink(&blocked, &blocked_target).unwrap();
    fs::write(&blocked, "not a native edit\n").unwrap();
    let native = source.join("apps/native/native.conf");
    fs::write(&native, "native edit\n").unwrap();
    let virtual_target = home.join(".gitrc");
    fs::write(&virtual_target, "target edit\n").unwrap();
    if overlapping {
        let colliding = source.join("apps/native/mapped/file");
        fs::create_dir_all(colliding.parent().unwrap()).unwrap();
        fs::write(colliding, "competing owner\n").unwrap();
    }
    let paths = [
        fixture.temp.path().join("state/over/virtual_checkout.toml"),
        repo.path().join("index"),
        repo.path().join("config"),
    ];
    let before = paths.each_ref().map(|path| fs::read(path).unwrap());
    let full = fixture
        .command("status")
        .arg("hosts/laptop")
        .arg("--target")
        .arg(home)
        .assert()
        .success()
        .stdout(contains("Checkout setup is missing"))
        .stderr("")
        .get_output()
        .clone();
    let output = String::from_utf8(full.stdout).unwrap();
    let (_, changes) = output.split_once("Changes:\n").unwrap();
    let expected_short = {
        assert!(
            changes.contains(&format!(
                "  apps/git:\n    M {} (unstaged)",
                virtual_target.display()
            )),
            "{output}\n{}",
            String::from_utf8_lossy(&full.stderr)
        );
        assert!(
            changes.contains(&format!(
                "  apps/native:\n    M {} (unstaged)",
                home.join("native.conf").display()
            )),
            "{output}"
        );
        assert!(!changes.contains("apps/blocked"), "{output}");
        let worktree = serde_json::to_string(&source.canonicalize().unwrap()).unwrap();
        let target = serde_json::to_string(home).unwrap();
        format!(
            " M\t{worktree}\t\"apps/native/native.conf\"\tnull\n M\t{worktree}\t\"apps/git/.gitrc\"\t{target}\n"
        )
    };
    fixture
        .command("status")
        .args(["hosts/laptop", "--short", "--target"])
        .arg(home)
        .assert()
        .success()
        .stdout(expected_short);
    assert_eq!(paths.each_ref().map(|path| fs::read(path).unwrap()), before);
    assert_eq!(fs::read_link(blocked_target).unwrap(), blocked);
    assert_eq!(fs::read_to_string(blocked).unwrap(), "not a native edit\n");
    assert_eq!(fs::read_to_string(native).unwrap(), "native edit\n");
    assert_eq!(fs::read_to_string(virtual_target).unwrap(), "target edit\n");
}

#[cfg(unix)]
fn legacy_deployment() -> Fixture {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let config = fixture.source.join("over.yaml");
    fs::write(&config, "mode: symlink\noverlays: [apps/*, hosts/*]\n").unwrap();
    fs::set_permissions(
        fixture.source.join("apps/ssh/.env.d/ssh"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    commit_all(&fixture.repo());
    fixture
        .command("apply")
        .args(["apps/git", "apps/ssh", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .success();
    fs::write(config, "mode: checkout\noverlays: [apps/*, hosts/*]\n").unwrap();
    commit_all(&fixture.repo());
    fixture
}

#[cfg(unix)]
fn migrate(fixture: &Fixture) -> Command {
    let mut command = fixture.command("apply");
    command
        .args(["apps/git", "apps/ssh", "--force", "--no-prompt", "--target"])
        .arg(&fixture.home);
    command
}

#[cfg(unix)]
const REPLACE_PROMPT: &str = "Destination symlink";

#[cfg(unix)]
fn interactive_apply(fixture: &Fixture, args: &[&str], steps: serde_json::Value) -> (bool, String) {
    let (ok, transcript) = interactive_apply_transcript(fixture, args, steps, false);
    (ok, console::strip_ansi_codes(&transcript).into_owned())
}

#[cfg(unix)]
fn interactive_apply_transcript(
    fixture: &Fixture,
    args: &[&str],
    steps: serde_json::Value,
    colored: bool,
) -> (bool, String) {
    let mut command = std::process::Command::new("python3");
    if colored {
        command.env_remove("NO_COLOR").env("CLICOLOR_FORCE", "1");
    } else {
        command.env("NO_COLOR", "1").env_remove("CLICOLOR_FORCE");
    }
    let output = command
        .current_dir(fixture.temp.path())
        .args(["-c", include_str!("fixtures/age-pty.py")])
        .arg(steps.to_string())
        .arg(assert_cmd::cargo::cargo_bin!("over"))
        .arg("--home")
        .arg(&fixture.source)
        .arg("apply")
        .args(args)
        .arg("--target")
        .arg(&fixture.home)
        .env("HOME", &fixture.home)
        .env("XDG_STATE_HOME", fixture.temp.path().join("state"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", fixture.temp.path().join("gitconfig"))
        .env("OVER_TEST_PTY_RAW_INPUT", "1")
        .env("OVER_TEST_PTY_SPLIT_STDOUT", "1")
        .env("TERM", "xterm")
        .output()
        .unwrap();
    let transcript = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !matches!(output.status.code(), Some(124 | 125)),
        "{transcript}"
    );
    (output.status.success(), transcript)
}

#[cfg(unix)]
#[rstest::rstest]
#[case(false)]
#[case(true)]
fn checkout_prompts_for_each_symlink_with_its_payload(#[case] colored: bool) {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.home.join(".env.d")).unwrap();
    let target = fixture.home.join(".env.d/git");
    std::os::unix::fs::symlink("other file", &target).unwrap();
    let (ok, transcript) = interactive_apply_transcript(
        &fixture,
        &["apps/git"],
        serde_json::json!([[REPLACE_PROMPT, "\r"]]),
        colored,
    );
    assert!(ok, "{transcript}");
    let plain = console::strip_ansi_codes(&transcript);
    assert!(
        plain.contains("Destination symlink ~/.env.d/git exists (link to other file)"),
        "{plain}"
    );
    assert!(plain.lines().any(|line| line.trim() == "> Skip"), "{plain}");
    assert!(
        plain.lines().any(|line| line.trim() == "Overwrite"),
        "{plain}"
    );
    assert!(!plain.contains("Enter confirm"), "{plain}");
    assert!(!plain.contains("Esc clear/cancel"), "{plain}");
    assert_eq!(fs::read_link(target).unwrap(), Path::new("other file"));
}

#[cfg(unix)]
#[test]
fn normal_apply_prompts_for_each_link_and_installs_committed_content() {
    let fixture = Fixture::new();
    let source = fixture.source.join("apps/git/.env.d/git");
    let target = fixture.home.join(".env.d/git");
    let sibling = fixture.home.join(".alias.d/git");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::create_dir_all(sibling.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&source, &target).unwrap();
    std::os::unix::fs::symlink(&source, &sibling).unwrap();
    fs::write(&source, "worktree edit").unwrap();
    let (ok, transcript) = interactive_apply(
        &fixture,
        &["apps/git"],
        serde_json::json!([[REPLACE_PROMPT, "s"], [REPLACE_PROMPT, "o"]]),
    );
    assert!(ok, "{transcript}");
    assert!(!transcript.contains("legacy"), "{transcript}");
    assert!(sibling.is_symlink());
    assert!(target.symlink_metadata().unwrap().is_file());
    assert_eq!(fs::read_to_string(target).unwrap(), "git\n");
    assert_eq!(fs::read_to_string(source).unwrap(), "worktree edit");
}

#[cfg(unix)]
#[test]
fn absorbing_a_symlink_adopts_its_referent_and_installs_a_regular_file() {
    let fixture = Fixture::new();
    let target = fixture.home.join(".env.d/git");
    let referent = fixture.temp.path().join("local");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&referent, "local content").unwrap();
    std::os::unix::fs::symlink(&referent, &target).unwrap();
    let (ok, transcript) = interactive_apply(
        &fixture,
        &["apps/git"],
        serde_json::json!([[REPLACE_PROMPT, "a"]]),
    );
    assert!(ok, "{transcript}");
    assert!(target.symlink_metadata().unwrap().is_file());
    assert_eq!(fs::read_to_string(&target).unwrap(), "local content");
    assert_eq!(fs::read_to_string(&referent).unwrap(), "local content");
    assert_eq!(
        fs::read_to_string(fixture.source.join("apps/git/.env.d/git")).unwrap(),
        "local content"
    );
}

#[cfg(unix)]
#[rstest::rstest]
#[case(false)]
#[case(true)]
fn a_symlink_can_be_skipped_independently_of_other_files(#[case] dangling: bool) {
    let fixture = Fixture::new();
    let dir = fixture.home.join(".env.d");
    let target = dir.join("ssh");
    let referent = dir.join("other");
    let sibling = fixture.home.join(".alias.d/ssh");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(sibling.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("sibling", &sibling).unwrap();
    if !dangling {
        fs::write(&referent, "foreign content").unwrap();
    }
    std::os::unix::fs::symlink("other", &target).unwrap();
    let args = ["apps/ssh"];

    let (ok, transcript) = interactive_apply(
        &fixture,
        &args,
        serde_json::json!([[REPLACE_PROMPT, "o"], [REPLACE_PROMPT, "s"]]),
    );
    assert!(ok, "{transcript}");
    assert_eq!(fs::read_link(&target).unwrap(), Path::new("other"));
    assert!(sibling.symlink_metadata().unwrap().is_file());
    let (ok, transcript) =
        interactive_apply(&fixture, &args, serde_json::json!([[REPLACE_PROMPT, "o"]]));
    assert!(ok, "{transcript}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "ssh\n");
    if dangling {
        assert!(!referent.exists());
    } else {
        assert_eq!(fs::read_to_string(referent).unwrap(), "foreign content");
    }
}

#[cfg(unix)]
#[rstest::rstest]
#[case("ancestor", "symlink")]
#[case("ownership", "conflicting target ownership")]
fn interactive_apply_refuses_structural_and_ownership_conflicts_before_prompting(
    #[case] conflict: &str,
    #[case] diagnostic: &str,
) {
    let fixture = legacy_deployment();
    let target = fixture.home.join(".env.d/git");
    let payload = fs::read_link(&target).unwrap();
    if conflict == "ancestor" {
        let directory = fixture.home.join(".config/systemd/user");
        let moved = fixture.temp.path().join("moved");
        fs::rename(&directory, &moved).unwrap();
        std::os::unix::fs::symlink(moved, directory).unwrap();
    } else {
        fs::write(
            fixture.source.join("apps/ssh/.env.d/git"),
            "conflicting claim",
        )
        .unwrap();
        commit_all(&fixture.repo());
    }
    let (ok, transcript) = interactive_apply(
        &fixture,
        &["hosts/laptop", "--force"],
        serde_json::json!([]),
    );
    assert!(!ok, "{transcript}");
    assert!(transcript.contains(diagnostic), "{transcript}");
    assert!(!transcript.contains(REPLACE_PROMPT), "{transcript}");
    assert_eq!(fs::read_link(target).unwrap(), payload);
}

#[cfg(unix)]
#[test]
fn replacing_a_link_while_the_prompt_is_open_invalidates_consent() {
    let fixture = Fixture::new();
    let target = fixture.home.join(".env.d/ssh");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("other", &target).unwrap();
    let payload = fs::read_link(&target).unwrap();
    let (ok, transcript) = interactive_apply(
        &fixture,
        &["apps/ssh"],
        serde_json::json!([[REPLACE_PROMPT, "o", target]]),
    );
    assert!(!ok, "{transcript}");
    assert!(transcript.contains("changed"), "{transcript}");
    assert_eq!(fs::read_link(target).unwrap(), payload);
    assert!(
        !fixture
            .temp
            .path()
            .join("state/over/virtual_checkout.toml")
            .exists()
    );
}

#[cfg(unix)]
#[test]
fn dry_run_previews_an_unresolved_symlink_conflict_without_asking() {
    let fixture = legacy_deployment();
    let target = fixture.home.join(".env.d/ssh");
    fs::remove_file(&target).unwrap();
    std::os::unix::fs::symlink("other", &target).unwrap();
    let (ok, transcript) =
        interactive_apply(&fixture, &["apps/ssh", "--dry-run"], serde_json::json!([]));
    assert!(ok, "{transcript}");
    assert!(
        transcript.contains("conflict") || transcript.contains("Conflict"),
        "{transcript}"
    );
    assert!(!transcript.contains(REPLACE_PROMPT), "{transcript}");
    assert_eq!(fs::read_link(target).unwrap(), Path::new("other"));
    assert!(
        !fixture
            .temp
            .path()
            .join("state/over/virtual_checkout.toml")
            .exists()
    );
}

#[cfg(unix)]
#[test]
fn opt_in_converts_exact_links_in_shared_target_from_committed_content() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let fixture = legacy_deployment();
    let git = fixture.source.join("apps/git/.env.d/git");
    let ssh = fixture.source.join("apps/ssh/.env.d/ssh");
    let git_target = fixture.home.join(".env.d/git");
    let ssh_target = fixture.home.join(".env.d/ssh");
    assert_eq!(fs::read_link(&git_target).unwrap(), git);
    assert_eq!(fs::read_link(&ssh_target).unwrap(), ssh);
    fs::write(&git, "worktree edit").unwrap();
    fs::remove_file(&ssh).unwrap();
    let unrelated = fixture.home.join(".env.d/unrelated");
    let foreign = fixture.home.join(".env.d/foreign");
    fs::write(&unrelated, "keep me").unwrap();
    symlink("unrelated", &foreign).unwrap();
    let state = fixture.temp.path().join("state/over/virtual_checkout.toml");
    assert!(!state.exists());
    migrate(&fixture)
        .arg("--dry-run")
        .assert()
        .success()
        .stdout(contains("conflict").or(contains("Conflict")));
    assert_eq!(fs::read_link(&git_target).unwrap(), git);
    assert_eq!(fs::read_link(&ssh_target).unwrap(), ssh);
    assert!(!state.exists());

    migrate(&fixture).assert().success();
    for (path, contents) in [(&git_target, "git\n"), (&ssh_target, "ssh\n")] {
        assert!(path.symlink_metadata().unwrap().is_file());
        assert_eq!(fs::read_to_string(path).unwrap(), contents);
    }
    assert_ne!(
        ssh_target.metadata().unwrap().permissions().mode() & 0o111,
        0
    );
    assert_eq!(fs::read_to_string(git).unwrap(), "worktree edit");
    assert!(!ssh.exists());
    assert_eq!(fs::read_to_string(unrelated).unwrap(), "keep me");
    assert_eq!(fs::read_link(foreign).unwrap(), Path::new("unrelated"));
    migrate(&fixture).assert().success();
}

#[cfg(unix)]
#[rstest::rstest]
#[case("ancestor", "symlink")]
#[case("overlap", "conflicting target ownership")]
#[case("uncommitted", "no owned committed file")]
fn migration_blockers_leave_earlier_overlay_links_intact(
    #[case] obstruction: &str,
    #[case] message: &str,
) {
    use std::os::unix::fs::symlink;

    let fixture = legacy_deployment();
    let git_target = fixture.home.join(".env.d/git");
    let git_payload = fs::read_link(&git_target).unwrap();
    let ssh_target = fixture.home.join(".env.d/ssh");
    let ssh_payload = fs::read_link(&ssh_target).unwrap();
    match obstruction {
        "foreign" | "stale" | "alias" => {
            let link = fixture.temp.path().join("other-source");
            if obstruction == "foreign" {
                fs::write(&link, "foreign").unwrap();
            } else if obstruction == "alias" {
                symlink(&ssh_payload, &link).unwrap();
            }
            fs::remove_file(&ssh_target).unwrap();
            symlink(link, &ssh_target).unwrap();
        }
        "ancestor" => {
            let directory = fixture.home.join(".config/systemd/user");
            let moved = fixture.temp.path().join("moved");
            fs::rename(&directory, &moved).unwrap();
            symlink(moved, directory).unwrap();
        }
        "overlap" => {
            fs::write(
                fixture.source.join("apps/ssh/.env.d/git"),
                "conflicting claim",
            )
            .unwrap();
            // This claimant has no exact link at the destination, so remove
            // the link and let ownership validation detect the overlap.
            fs::remove_file(&git_target).unwrap();
            commit_all(&fixture.repo());
        }
        "uncommitted" => {
            let source = fixture.source.join("apps/ssh/.env.d/uncommitted");
            fs::write(&source, "worktree only").unwrap();
            symlink(source, fixture.home.join(".env.d/uncommitted")).unwrap();
        }
        _ => unreachable!(),
    }
    let before = fs::read_link(&ssh_target).unwrap();
    migrate(&fixture)
        .assert()
        .failure()
        .stderr(contains(message));
    assert_eq!(fs::read_link(ssh_target).unwrap(), before);
    if obstruction != "overlap" {
        assert_eq!(fs::read_link(git_target).unwrap(), git_payload);
    }
}

#[test]
fn projected_leaves_cannot_enter_another_overlays_atomic_git_repository() {
    let fixture = Fixture::new();
    fs::write(
        fixture.source.join("apps/git/over.yaml"),
        "target: ~/.local/bin\ngit: https://example.invalid/tool.git\n",
    )
    .unwrap();
    fixture
        .command("apply")
        .args(["hosts/laptop", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains("conflicting target ownership"));
    assert!(!fixture.home.exists());
}

#[test]
fn a_projected_file_cannot_replace_a_siblings_required_directory() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.source.join("apps/ssh/.env.d/git")).unwrap();
    fs::write(fixture.source.join("apps/ssh/.env.d/git/child"), "child").unwrap();
    fixture
        .command("apply")
        .args(["hosts/laptop", "--no-prompt", "--target"])
        .arg(&fixture.home)
        .assert()
        .failure()
        .stderr(contains("conflicting target ownership"));
    assert!(!fixture.home.exists());
}
