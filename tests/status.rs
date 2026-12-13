use std::fs;
use std::path::Path;

use assert_cmd::Command;
use predicates::prelude::*;
use predicates::str::contains;
use tempfile::TempDir;

fn command(source: &Path, root: &Path, verb: &str) -> Command {
    let mut command = Command::cargo_bin("over").unwrap();
    command
        .env("NO_COLOR", "1")
        .arg("--home")
        .arg(source)
        .arg(verb)
        .arg("--target")
        .arg(root);
    command
}

fn worktree_identity(repo: &git2::Repository) -> std::path::PathBuf {
    // libgit2 resolves macOS temporary-directory aliases and omits a Windows verbatim prefix.
    repo.workdir().unwrap().components().collect()
}

#[test]
fn status_show_and_doctor_report_obstructed_scaffolds_without_panicking() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    fs::create_dir_all(source.join("selected/nested")).unwrap();
    fs::create_dir_all(&root).unwrap();
    fs::write(
        source.join("selected/over.toml"),
        "target='~/blocked'\n[[rules]]\npath='nested'\nmode='checkout'\n",
    )
    .unwrap();
    fs::write(source.join("selected/nested/file"), "managed").unwrap();
    fs::write(root.join("blocked"), "preserve").unwrap();
    for verb in ["status", "show", "doctor"] {
        let mut run = command(&source, &root, verb);
        // Doctor checks every overlay and accepts no overlay name.
        if verb != "doctor" {
            run.arg("selected");
        }
        run.env("XDG_STATE_HOME", temp.path().join("state"))
            .assert()
            .code(if verb == "doctor" { 1 } else { 0 })
            .stderr(contains("panicked").not());
    }
    assert_eq!(fs::read(root.join("blocked")).unwrap(), b"preserve");
}

#[test]
fn globally_ignored_overlay_files_need_no_managed_exclusion_in_status_or_doctor() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    let state = temp.path().join("state");
    fs::create_dir_all(source.join("selected")).unwrap();
    fs::write(source.join("selected/over.toml"), "target = '~'\n").unwrap();
    fs::write(source.join("selected/mise.toml"), "# managed").unwrap();
    let repo = git2::Repository::init(&root).unwrap();
    symlink::symlink_file(source.join("selected/mise.toml"), root.join("mise.toml")).unwrap();
    let global = temp.path().join(".gitconfig");
    let ignore = temp.path().join("global-ignore");
    fs::write(&ignore, "mise.toml\n").unwrap();
    fs::write(&global, "").unwrap();
    // Git quotes native Windows backslashes rather than interpreting them as escapes.
    git2::Config::open(&global)
        .unwrap()
        .set_str("core.excludesFile", ignore.to_str().unwrap())
        .unwrap();
    let before = fs::read(repo.path().join("info/exclude")).unwrap();
    for verb in ["status", "doctor"] {
        let mut run = command(&source, &root, verb);
        // Doctor checks every overlay and accepts no overlay name.
        if verb == "status" {
            run.arg("selected");
        }
        run.env("GIT_CONFIG_GLOBAL", &global)
            .env("HOME", temp.path())
            .env("XDG_CONFIG_HOME", temp.path().join("config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("XDG_STATE_HOME", &state)
            .assert()
            .success()
            .stdout(contains("exclude missing").not());
    }
    assert_eq!(fs::read(repo.path().join("info/exclude")).unwrap(), before);
    fs::write(&ignore, "").unwrap();
    command(&source, &root, "status")
        .arg("selected")
        .env("GIT_CONFIG_GLOBAL", &global)
        .env("HOME", temp.path())
        .env("XDG_CONFIG_HOME", temp.path().join("config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("XDG_STATE_HOME", &state)
        .assert()
        .success()
        .stdout(contains("Git configuration:"))
        .stdout(contains("exclude missing: mise.toml"));
    command(&source, &root, "doctor")
        .env("GIT_CONFIG_GLOBAL", &global)
        .env("HOME", temp.path())
        .env("XDG_CONFIG_HOME", temp.path().join("config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("XDG_STATE_HOME", &state)
        .assert()
        .success()
        .stdout(contains("1 warning found"))
        .stdout(contains("selected: ⚠ 1 warning(s)"))
        .stdout(contains("exclude missing").not());
}

#[test]
fn doctor_reports_a_shared_problem_only_on_the_overlay_that_owns_it() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    fs::create_dir_all(&root).unwrap();
    for name in ["shared", "alpha", "beta"] {
        fs::create_dir_all(source.join(name)).unwrap();
        fs::write(
            source.join(name).join("over.toml"),
            if name == "shared" {
                "target = '~'\n"
            } else {
                "target = '~'\nuses = ['shared']\n"
            },
        )
        .unwrap();
    }
    fs::write(source.join("shared/file"), "content").unwrap();
    // Each consumer is applied through its own file, so the shared dependency is
    // needed by both even though it is not applied itself.
    for name in ["alpha", "beta"] {
        let own = source.join(name).join(format!("{name}-file"));
        fs::write(&own, "content").unwrap();
        symlink::symlink_file(&own, root.join(format!("{name}-file"))).unwrap();
    }
    command(&source, &root, "doctor")
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .assert()
        .success()
        // Nothing can be fixed in the overlays that use it, so they are not listed.
        .stdout(contains("alpha: ").not())
        .stdout(contains("beta: ").not())
        .stdout(contains("shared: ⚠ 1 warning(s)"))
        .stdout(contains("1 warning found"));
}

#[test]
fn doctor_omits_overlays_that_are_not_applied_and_that_nothing_requires() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    fs::create_dir_all(&root).unwrap();
    for name in ["unapplied", "colliding"] {
        fs::create_dir_all(source.join(name)).unwrap();
        fs::write(source.join(name).join("over.toml"), "target = '~'\n").unwrap();
        fs::write(source.join(name).join("file"), name).unwrap();
    }
    // A foreign file in the way is a conflict, which does not show the overlay was applied.
    fs::write(root.join("file"), "user content").unwrap();
    command(&source, &root, "doctor")
        .arg("--verbose")
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .assert()
        .success()
        .stdout(contains("unapplied").not())
        .stdout(contains("colliding").not());
}

#[test]
fn doctor_judges_a_checkout_overlay_by_its_own_setup_not_by_its_applied_dependencies() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    let state = temp.path().join("state");
    fs::create_dir_all(&root).unwrap();
    for name in ["base", "consumer", "idle"] {
        fs::create_dir_all(source.join(name)).unwrap();
        let descriptor = if name == "consumer" {
            "target: '~/consumer'\nmode: checkout\nuses: [base]\n".to_owned()
        } else {
            format!("target: '~/{name}'\nmode: checkout\n")
        };
        fs::write(source.join(name).join("over.yaml"), descriptor).unwrap();
        fs::write(source.join(name).join("file.txt"), name).unwrap();
    }
    let repo = git2::Repository::init(&source).unwrap();
    commit_all(&repo);
    command(&source, &root, "apply")
        .args(["base", "--no-prompt"])
        .env("XDG_STATE_HOME", &state)
        .assert()
        .success();
    // The target of an overlay that was never set up can exist, because it is shared.
    fs::create_dir_all(root.join("consumer")).unwrap();
    fs::create_dir_all(root.join("idle")).unwrap();
    command(&source, &root, "doctor")
        .arg("--verbose")
        .env("XDG_STATE_HOME", &state)
        .assert()
        .success()
        .stdout(contains("base: ✔"))
        .stdout(contains("consumer: ").not())
        .stdout(contains("idle: ").not());
}

#[test]
fn doctor_reports_a_host_overlay_that_is_not_applied() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    fs::create_dir_all(&root).unwrap();
    for name in ["laptop", "other"] {
        fs::create_dir_all(source.join(name)).unwrap();
        fs::write(source.join(name).join("over.toml"), "target = '~'\n").unwrap();
        fs::write(source.join(name).join("file"), name).unwrap();
    }
    fs::write(source.join("over.toml"), "host_overlay = 'laptop'\n").unwrap();
    command(&source, &root, "doctor")
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .assert()
        .code(1)
        .stdout(contains("laptop: ✘ 1 error(s)"))
        .stdout(contains("other").not());
}

#[rstest::rstest]
#[case("base")]
#[case("./base")]
fn invalid_shared_dependencies_keep_lints_original_error_and_consumer_warnings(
    #[case] dependency: &str,
) {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    fs::create_dir_all(&root).unwrap();
    for name in ["base", "alpha", "beta"] {
        fs::create_dir_all(source.join(name)).unwrap();
        fs::write(
            source.join(name).join("over.toml"),
            if name == "base" {
                "broken [[[".into()
            } else {
                format!("target = '~'\nuses = ['{dependency}']\n")
            },
        )
        .unwrap();
    }
    command(&source, &root, "doctor")
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .assert()
        .code(1)
        .stdout(contains("base: ✘ 1 error(s)"))
        .stdout(contains("alpha: ⚠ 1 warning(s)"))
        .stdout(contains("beta: ⚠ 1 warning(s)"))
        .stdout(contains("✘ 1 error, ⚠ 2 warnings found"));
}

#[test]
fn doctor_inspects_a_shared_checkout_once_across_consumers() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    let state = temp.path().join("state");
    for name in ["base", "alpha", "beta"] {
        fs::create_dir_all(source.join(name)).unwrap();
        let descriptor = if name == "base" {
            "target: '~/shared'\nmode: checkout\n".to_owned()
        } else {
            format!("target: '~/{name}'\nuses: [base]\n")
        };
        fs::write(source.join(name).join("over.yaml"), descriptor).unwrap();
    }
    fs::write(source.join("base/file.txt"), "original\n").unwrap();
    fs::write(source.join(".gitattributes"), "*.txt filter=probe text\n").unwrap();
    let repo = git2::Repository::init(&source).unwrap();
    commit_all(&repo);
    for name in ["alpha", "beta"] {
        command(&source, &root, "apply")
            .args([name, "--no-prompt"])
            .env("XDG_STATE_HOME", &state)
            .assert()
            .success();
    }
    let calls = temp.path().join("calls");
    repo.config()
        .unwrap()
        .set_str(
            "filter.probe.clean",
            &format!("printf x >> '{}'; cat", calls.display()),
        )
        .unwrap();
    fs::write(root.join("shared/file.txt"), "edited\n").unwrap();
    command(&source, &root, "doctor")
        .env("XDG_STATE_HOME", &state)
        .assert()
        .success()
        .stdout(contains("No issues found"))
        .stdout(contains("warning(s)").not());
    assert_eq!(fs::read_to_string(calls).unwrap(), "x");
}

#[test]
fn doctor_summarizes_mixed_deployment_and_static_health_while_status_keeps_details() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    fs::create_dir_all(&root).unwrap();
    for name in ["healthy", "missing", "conflict", "invalid"] {
        fs::create_dir_all(source.join(name)).unwrap();
        fs::write(
            source.join(name).join("over.toml"),
            if name == "invalid" {
                "broken [[["
            } else {
                "target = '~'\n"
            },
        )
        .unwrap();
    }
    fs::write(source.join("missing/not-deployed"), "content").unwrap();
    fs::write(source.join("conflict/collision"), "overlay").unwrap();
    fs::write(root.join("collision"), "user content").unwrap();
    // The host overlay should be applied, so its conflict and its absence are both errors.
    // `missing` is neither applied nor expected, so doctor leaves it out.
    fs::write(source.join("over.toml"), "host_overlay = 'conflict'\n").unwrap();
    command(&source, &root, "doctor")
        .arg("--verbose")
        .env("XDG_STATE_HOME", temp.path().join("state"))
        .assert()
        .code(1)
        .stdout(contains("healthy: ✔"))
        .stdout(contains("missing:").not())
        .stdout(contains("conflict: ✘ 2 error(s)"))
        .stdout(contains("invalid: ✘ 1 error(s)"))
        .stdout(contains("collision").not())
        .stdout(contains("not-deployed").not());
    command(&source, &root, "status")
        .arg("conflict")
        .assert()
        .success()
        .stdout(contains("✘ Conflict\n"))
        .stdout(contains("collision"));
}

#[test]
fn unapplied_status_resolves_inheritance_composition_mappings_and_rule_provenance() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    fs::create_dir_all(source.join("selected/config")).unwrap();
    fs::create_dir_all(source.join("base")).unwrap();
    fs::write(source.join("over.yaml"), "target: '~/{{ data.destination }}'\nmode: symlink\ndata: {destination: resolved}\nrules:\n  - {path: selected/config, mode: symlink-directory}\n").unwrap();
    fs::write(
        source.join("selected/over.yaml"),
        "uses: [base]\ndata: {destination: resolved}\nrules:\n  - {path: config, target: '~/mapped'}\n",
    )
    .unwrap();
    fs::write(source.join("selected/config/file"), "managed").unwrap();
    fs::write(source.join("base/over.yaml"), "target: '~/base'\n").unwrap();
    fs::write(source.join("base/file"), "dependency").unwrap();
    let status = command(&source, &root, "status")
        .args(["selected", "--verbose"])
        .assert()
        .success()
        .stdout(contains("Configuration:"))
        .stdout(contains(root.join("resolved").to_string_lossy().as_ref()))
        .stdout(contains(root.join("mapped").to_string_lossy().as_ref()))
        .stdout(contains("composition:\n    └─→ selected\n        └─→ base"))
        .stdout(contains("Dependency base:"))
        .stdout(contains("mode: symlink-directory"))
        .stdout(contains("rule 1: selected/config"))
        .stdout(contains("✘ Missing\n    base ("))
        .stdout(contains("\x1b[").not())
        .get_output()
        .clone();
    let show = command(&source, &root, "show")
        .args(["selected", "--verbose"])
        .output()
        .unwrap();
    assert_eq!(status.stdout, show.stdout);
    assert_eq!(status.stderr, show.stderr);
    assert_eq!(status.status.code(), show.status.code());
    assert!(!root.exists());
}

#[rstest::rstest]
fn composition_preserves_nested_edges_and_marks_shared_subtrees_without_reexpanding_them(
    #[values("status", "show")] verb: &str,
    #[values(false, true)] verbose: bool,
    #[values(false, true)] no_uses: bool,
) {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    for (name, uses) in [
        ("selected", "['zeta', 'alpha', 'shared', './shared/']"),
        ("zeta", "['shared']"),
        ("alpha", "['./shared/']"),
        ("shared", "['leaf']"),
        ("leaf", "[]"),
    ] {
        fs::create_dir_all(source.join(name)).unwrap();
        fs::write(
            source.join(name).join("over.toml"),
            format!("target = '~'\nuses = {uses}\n"),
        )
        .unwrap();
    }
    let mut cmd = command(&source, &root, verb);
    cmd.arg("selected");
    if verbose {
        cmd.arg("--verbose");
    }
    if no_uses {
        cmd.arg("--no-uses");
    }
    let heading = if no_uses {
        "composition (dependency operations skipped; data retained):\n"
    } else {
        "composition:\n"
    };
    let tree = concat!(
        "    └─→ selected\n",
        "        ├─→ zeta\n",
        "        │   └─→ shared\n",
        "        │       └─→ leaf\n",
        "        ├─→ alpha\n",
        "        │   └─→ shared (already shown)\n",
        "        ├─→ shared (already shown)\n",
        "        └─→ shared (already shown)\n",
    );
    cmd.assert()
        .success()
        .stdout(contains(format!("{heading}{tree}")))
        .stdout(contains("│       └─→ leaf").count(1))
        .stdout(contains("(already shown)").count(3))
        .stdout(contains("\x1b[").not());
    assert!(!root.exists());
}

#[test]
fn all_overlays_combines_health_and_configuration_failures_in_one_report() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    fs::create_dir_all(&root).unwrap();
    for name in ["applied", "missing", "invalid"] {
        fs::create_dir_all(source.join(name)).unwrap();
    }
    fs::write(source.join("applied/over.yaml"), "target: '~'").unwrap();
    fs::write(source.join("missing/over.yaml"), "target: '~/missing'").unwrap();
    fs::write(source.join("invalid/over.yaml"), "hooks: [invalid]").unwrap();
    command(&source, &root, "status")
        .arg("--all")
        .assert()
        .code(1)
        .stdout(contains("Overlay applied"))
        .stdout(contains("Overlay missing"))
        .stdout(contains("failed to load overlay"))
        .stdout(contains("Reconciliation: Incomplete:").count(1));
}

#[test]
fn healthy_entries_are_summarized_until_verbose_is_requested() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    fs::create_dir_all(source.join("selected")).unwrap();
    fs::write(source.join("selected/over.yaml"), "target: '~'").unwrap();
    fs::write(source.join("selected/file"), "managed").unwrap();
    command(&source, &root, "apply")
        .args(["selected", "--no-prompt"])
        .assert()
        .success();
    command(&source, &root, "status")
        .arg("selected")
        .env_remove("NO_COLOR")
        .env("CLICOLOR_FORCE", "1")
        .assert()
        .success()
        .stdout(contains("Reconciliation: Fully applied: ✔ 2 applied"))
        .stdout(contains("composition:\n    └─→ selected\n"))
        .stdout(contains("source:").count(1))
        .stdout(contains("\x1b[").not());
    command(&source, &root, "status")
        .args(["selected", "--verbose"])
        .assert()
        .success()
        .stdout(contains("✔ Applied\n    selected ("))
        .stdout(contains("overlay: selected").not())
        .stdout(contains("\x1b[").not());
}

#[rstest::rstest]
#[case("bash")]
#[case("zsh")]
#[case("fish")]
#[case("powershell")]
#[case("elvish")]
fn generated_completions_include_canonical_status_and_its_compatibility_alias(#[case] shell: &str) {
    Command::cargo_bin("over")
        .unwrap()
        .args(["completion", shell])
        .assert()
        .success()
        .stdout(contains("status"))
        .stdout(contains("show"))
        .stdout(contains("no-uses"))
        .stdout(contains("target"))
        .stdout(contains("--root").not());
}

#[rstest::rstest]
#[case("status")]
#[case("show")]
fn both_command_names_explain_the_same_inspection_options(#[case] verb: &str) {
    Command::cargo_bin("over")
        .unwrap()
        .args([verb, "--help"])
        .assert()
        .success()
        .stdout(contains("resolved overlay configuration"))
        .stdout(contains("--all"))
        .stdout(contains("--no-uses"))
        .stdout(contains("--target"));
}

fn commit_all(repo: &git2::Repository) {
    let mut index = repo.index().unwrap();
    index
        .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let signature = git2::Signature::now("Test", "test@example.com").unwrap();
    repo.commit(Some("HEAD"), &signature, &signature, "fixture", &tree, &[])
        .unwrap();
}

#[rstest::rstest]
#[case::checkout(false)]
#[case::linked_worktree(true)]
fn status_checks_overlay_files_and_mount_configuration_without_reading_mount_content(
    #[case] linked_worktree: bool,
) {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    let state = temp.path().join("state");
    let upstream = temp.path().join("upstream");
    fs::create_dir_all(source.join("selected/project")).unwrap();
    fs::create_dir_all(&root).unwrap();
    let upstream_repo = git2::Repository::init(&upstream).unwrap();
    fs::write(upstream.join("repository.txt"), "repository content\n").unwrap();
    commit_all(&upstream_repo);
    fs::write(
        source.join("selected/over.yaml"),
        "target: '~'\nmode: checkout\n",
    )
    .unwrap();
    fs::write(source.join("selected/overlay.txt"), "overlay\n").unwrap();
    fs::write(source.join("selected/project/managed.txt"), "managed\n").unwrap();
    fs::write(source.join(".gitattributes"), "*.txt filter=probe text\n").unwrap();
    let source_repo = git2::Repository::init(&source).unwrap();
    commit_all(&source_repo);
    command(&source, &root, "apply")
        .env("XDG_STATE_HOME", &state)
        .args(["selected", "--no-prompt"])
        .assert()
        .success();

    // Mount after applying: initialization intentionally protects existing Git
    // boundaries, while read-only status must still inspect overlay-tracked paths.
    let mounted = root.join("project");
    fs::remove_file(mounted.join("managed.txt")).unwrap();
    fs::remove_dir(&mounted).unwrap();
    let mounted_repo = if linked_worktree {
        upstream_repo.worktree("mounted", &mounted, None).unwrap();
        let repo = git2::Repository::open(&mounted).unwrap();
        repo.remote("origin", upstream.to_str().unwrap()).unwrap();
        repo
    } else {
        git2::Repository::clone(upstream.to_str().unwrap(), &mounted).unwrap()
    };
    mounted_repo
        .config()
        .unwrap()
        .set_str("over.overlay", "selected")
        .unwrap();
    fs::write(mounted.join("managed.txt"), "managed\n").unwrap();
    fs::write(
        source.join("selected/over.yaml"),
        format!(
            "target: '~'\nmode: checkout\ngit:\n  project:\n    url: '{}'\n",
            upstream.display(),
        ),
    )
    .unwrap();
    let repository = over::overlays::Repository::new(source.clone());
    let overlay = repository.get("selected").unwrap();
    let ctx = over::exec::Context::builder()
        .root(root.clone())
        .repository(repository)
        .overlay(overlay.clone())
        .build();
    let desired = over::desired::DesiredTree::build(&ctx, &overlay).unwrap();
    over::git_exclude::reconcile_desired(&desired).unwrap();

    // If status touches repository-owned content, Git's required filter fails.
    // Raw unchanged overlay blobs bypass it, so this detects scanning deterministically.
    source_repo
        .config()
        .unwrap()
        .set_str("filter.probe.clean", "exit 42")
        .unwrap();
    source_repo
        .config()
        .unwrap()
        .set_bool("filter.probe.required", true)
        .unwrap();
    fs::write(mounted.join("repository.txt"), "dirty\r\n").unwrap();
    fs::write(mounted.join("untracked.txt"), "untracked\r\n").unwrap();
    fs::write(root.join("unrelated.txt"), "unrelated\r\n").unwrap();
    for verb in ["status", "show"] {
        command(&source, &root, verb)
            .env("XDG_STATE_HOME", &state)
            .args(["selected", "--verbose"])
            .assert()
            .success()
            .stdout(contains("Fully applied"))
            .stdout(contains("repository.txt").not())
            .stdout(contains("untracked.txt").not())
            .stdout(contains("unrelated.txt").not())
            .stdout(contains(
                "    configuration: present\n    latest contributing scope:",
            ))
            .stderr("");
    }

    let calls = temp.path().join("filter-calls");
    source_repo
        .config()
        .unwrap()
        .set_str(
            "filter.probe.clean",
            &format!("printf x >> '{}'; cat", calls.display()),
        )
        .unwrap();
    fs::write(mounted.join("managed.txt"), "overlay edit\n").unwrap();
    command(&source, &root, "status")
        .env("XDG_STATE_HOME", &state)
        .arg("selected")
        .assert()
        .success()
        .stdout(contains(format!(
            "M {} (unstaged)",
            mounted.join("managed.txt").display()
        )))
        .stdout(contains("repository.txt").not());
    assert_eq!(fs::read_to_string(&calls).unwrap(), "x");
    fs::write(&calls, "").unwrap();
    command(&source, &root, "doctor")
        .env("XDG_STATE_HOME", &state)
        .assert()
        .success()
        .stdout(contains("warning(s)").not())
        .stdout(contains("project/managed.txt").not());
    assert_eq!(fs::read_to_string(&calls).unwrap(), "x");
    fs::write(mounted.join("managed.txt"), "managed\n").unwrap();
    fs::remove_file(root.join("overlay.txt")).unwrap();
    command(&source, &root, "status")
        .env("XDG_STATE_HOME", &state)
        .arg("selected")
        .assert()
        .success()
        .stdout(contains(format!(
            "D {} (unstaged)",
            root.join("overlay.txt").display()
        )));
    fs::write(root.join("overlay.txt"), "overlay\n").unwrap();

    mounted_repo
        .remote_set_url("origin", "https://example.com/drift.git")
        .unwrap();
    command(&source, &root, "status")
        .env("XDG_STATE_HOME", &state)
        .arg("selected")
        .assert()
        .success()
        .stdout(contains("config incorrect: remote.origin.url"))
        .stdout(contains("repository.txt").not());
    fs::rename(&mounted, temp.path().join("removed-mount")).unwrap();
    command(&source, &root, "status")
        .env("XDG_STATE_HOME", &state)
        .arg("selected")
        .assert()
        .success()
        .stdout(contains("✘ Missing\n"))
        .stdout(contains(format!(
            "selected (git[project] → {})",
            mounted.display()
        )));
}

#[test]
fn status_defers_unknown_key_warnings_to_configuration_diagnostics() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    fs::create_dir_all(source.join("selected")).unwrap();
    fs::create_dir_all(&root).unwrap();
    fs::write(
        source.join("selected/over.yaml"),
        "target: '~'\nunknown_option: true\n",
    )
    .unwrap();
    for verb in ["status", "show"] {
        command(&source, &root, verb)
            .arg("selected")
            .assert()
            .success()
            .stdout(contains("unknown key").not())
            .stderr("");
    }
    command(&source, &root, "lint")
        .arg("selected")
        .assert()
        .stdout(contains("unknown_option"));
}

#[test]
fn index_only_overlay_additions_remain_visible_after_target_discovery_is_disabled() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    let state = temp.path().join("state");
    fs::create_dir_all(source.join("selected")).unwrap();
    fs::write(
        source.join("selected/over.yaml"),
        "target: '~'\nmode: checkout\n",
    )
    .unwrap();
    fs::write(source.join("selected/file"), "original\n").unwrap();
    let repo = git2::Repository::init(&source).unwrap();
    commit_all(&repo);
    command(&source, &root, "apply")
        .env("XDG_STATE_HOME", &state)
        .args(["selected", "--no-prompt"])
        .assert()
        .success();
    fs::write(root.join("new"), "added\n").unwrap();
    command(&source, &root, "status")
        .env("XDG_STATE_HOME", &state)
        .arg("selected")
        .assert()
        .success();

    // The new file has no base/HEAD entry: only the index can select it for inspection.
    fs::write(source.join("selected/new"), "added\n").unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("selected/new")).unwrap();
    index.write().unwrap();
    command(&source, &root, "status")
        .env("XDG_STATE_HOME", &state)
        .arg("selected")
        .assert()
        .success()
        .stdout(contains(format!(
            "A {} (staged)",
            root.join("new").display()
        )))
        .stdout(contains("new (unstaged)").not());
    fs::write(root.join("new"), "edited after staging\n").unwrap();
    command(&source, &root, "status")
        .env("XDG_STATE_HOME", &state)
        .arg("selected")
        .assert()
        .success()
        .stdout(contains(format!(
            "A {} (staged)",
            root.join("new").display()
        )))
        .stdout(contains(format!(
            "M {} (unstaged)",
            root.join("new").display()
        )));
}

struct CheckoutFixture {
    temp: TempDir,
    source: std::path::PathBuf,
    root: std::path::PathBuf,
    repo: git2::Repository,
}

#[rstest::rstest]
#[case::checkout(false, false)]
#[case::conflicted_checkout(false, true)]
#[case::worktrees(true, false)]
#[case::conflicted_worktrees(true, true)]
fn root_declared_repositories_report_provisioning_without_repository_content(
    #[case] worktrees: bool,
    #[case] conflicted: bool,
) {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    let upstream = temp.path().join("upstream");
    let target = root.join("project");
    let upstream_repo = git2::Repository::init(&upstream).unwrap();
    upstream_repo.set_head("refs/heads/main").unwrap();
    fs::write(upstream.join("repository.txt"), "original\n").unwrap();
    commit_all(&upstream_repo);
    fs::create_dir_all(source.join("selected")).unwrap();
    fs::write(
        source.join("selected/over.yaml"),
        format!(
            "target: '~/project'\ngit:\n  url: '{}'\n  worktree: {worktrees}\n",
            upstream.display()
        ),
    )
    .unwrap();
    let run = |verb: &str| {
        let mut cmd = command(&source, &root, verb);
        cmd.env("XDG_STATE_HOME", temp.path().join("state"));
        cmd
    };
    run("apply")
        .args(["selected", "--no-prompt"])
        .assert()
        .success();
    let paths = if worktrees {
        let repo = git2::Repository::open_bare(target.join(".git")).unwrap();
        repo.worktree("extra", &target.join("extra"), None).unwrap();
        vec![target.join("main"), target.join("extra")]
    } else {
        vec![target.clone()]
    };
    for path in &paths {
        let repo = git2::Repository::open(path).unwrap();
        fs::write(path.join("repository.txt"), "local commit\n").unwrap();
        let parent = repo.head().unwrap().peel_to_commit().unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("repository.txt")).unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let signature = git2::Signature::now("Test", "test@example.com").unwrap();
        repo.commit(
            Some("HEAD"),
            &signature,
            &signature,
            "local",
            &tree,
            &[&parent],
        )
        .unwrap();
        fs::write(path.join("repository.txt"), "staged\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("repository.txt")).unwrap();
        index.write().unwrap();
        fs::write(path.join("repository.txt"), "unstaged\n").unwrap();
        fs::write(path.join("untracked.txt"), "untracked\n").unwrap();
        if conflicted {
            // Repository operations and unresolved indexes are not overlay-owned conflicts.
            let head = repo.head().unwrap().target().unwrap();
            fs::write(repo.path().join("MERGE_HEAD"), head.to_string()).unwrap();
            let mut entry = index.get_path(Path::new("repository.txt"), 0).unwrap();
            index.remove_path(Path::new("repository.txt")).unwrap();
            for stage in 1..=3 {
                entry.flags = (entry.flags & !0x3000) | (stage << 12);
                index.add(&entry).unwrap();
            }
            index.write().unwrap();
        }
    }
    for verb in ["status", "show"] {
        run(verb)
            .arg("selected")
            .assert()
            .success()
            .stdout(contains("Fully applied"))
            .stdout(contains("Changes:\n  none"))
            .stdout(contains("repository.txt").not())
            .stdout(contains("untracked.txt").not())
            .stderr("");
        run(verb)
            .args(["selected", "--short"])
            .assert()
            .success()
            .stdout("")
            .stderr("");
    }
    let repo = if worktrees {
        git2::Repository::open_bare(target.join(".git")).unwrap()
    } else {
        git2::Repository::open(&target).unwrap()
    };
    repo.remote_set_url("origin", "https://example.com/drift.git")
        .unwrap();
    run("status")
        .arg("selected")
        .assert()
        .success()
        .stdout(contains("config incorrect: remote.origin.url"))
        .stdout(contains("repository.txt").not())
        .stderr("");
    // A stale worktree registration is broken; an absent ordinary clone is missing.
    fs::rename(&paths[0], temp.path().join("removed")).unwrap();
    run("status")
        .arg("selected")
        .assert()
        .success()
        .stdout(contains(if worktrees {
            "✘ Broken\n"
        } else {
            "✘ Missing\n"
        }))
        .stdout(if worktrees {
            contains("worktree registration or destination is inconsistent")
        } else {
            contains("git[")
        })
        .stderr("");
}

#[rstest::rstest]
#[case::full(false)]
#[case::short(true)]
fn failed_entry_inspections_fail_status_with_sanitized_diagnostics(#[case] short: bool) {
    let fixture = CheckoutFixture::new();
    let state = fixture.temp.path().join("state/over/virtual_checkout.toml");
    let original = fs::read_to_string(&state).unwrap();
    let head = fixture.repo.head().unwrap().target().unwrap().to_string();
    // A valid association with an unavailable base reaches the per-entry inspector.
    let missing_base = "0000000000000000000000000000000000000000";
    let corrupted = original.replace(&head, missing_base);
    assert_ne!(original, corrupted);
    fs::write(state, corrupted).unwrap();
    let mut cmd = fixture.command("status");
    cmd.arg("selected");
    if short {
        cmd.arg("--short");
    }
    let output = cmd
        .assert()
        .code(1)
        .stderr(contains(missing_base).not())
        .get_output()
        .clone();
    if short {
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("✘ Check failed selected"));
    } else {
        assert!(output.stderr.is_empty());
        let output = String::from_utf8_lossy(&output.stdout);
        assert!(output.contains("Reconciliation: Incomplete:"));
        assert!(output.contains("✘ Check failed\n"));
        assert!(!output.contains("✘ Broken"));
        assert!(!output.contains("host Git protection"));
    }
}

#[test]
fn missing_checkout_setup_does_not_imply_a_legacy_symlink() {
    let fixture = CheckoutFixture::new();
    fs::remove_file(fixture.temp.path().join("state/over/virtual_checkout.toml")).unwrap();
    assert!(
        fs::symlink_metadata(fixture.root.join("file"))
            .unwrap()
            .is_file()
    );

    fixture
        .command("status")
        .arg("selected")
        .env("NO_COLOR", "1")
        .assert()
        .success()
        .stdout(contains("✘ Broken\n"))
        .stdout(contains(
            "Checkout setup is missing. Run over apply for this overlay.",
        ))
        .stdout(contains("links into protected source storage").not());
}

#[test]
fn unclassified_checkout_health_errors_remain_generic_in_debug_status() {
    let fixture = CheckoutFixture::new();
    let state = fixture.temp.path().join("state/over/virtual_checkout.toml");
    let sentinel = "PRIVATE_CHECKOUT_STATE_SENTINEL";
    fs::write(&state, format!("checkouts = [{sentinel}\n")).unwrap();
    let generic = "Could not inspect source files, Git configuration/index, or checkout state";

    fixture
        .command("status")
        .args(["--debug", "selected"])
        .assert()
        .code(1)
        .stdout(contains(format!("✘ Check failed\n    {generic}")))
        .stdout(contains(sentinel).not())
        .stderr(contains(generic).not())
        .stderr(contains(sentinel).not());
}

#[test]
fn findings_only_status_succeeds_for_all_selected_overlays_and_short_output() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    fs::create_dir_all(&root).unwrap();
    for name in ["missing", "conflicting"] {
        fs::create_dir_all(source.join(name)).unwrap();
        fs::write(source.join(name).join("over.yaml"), "target: '~'\n").unwrap();
        // Two files each: `status --all` only reports applied overlays, so each overlay
        // keeps one deployed file and loses the other.
        for file in ["kept", "changed"] {
            fs::write(
                source.join(name).join(format!("{name}-{file}")),
                "overlay\n",
            )
            .unwrap();
        }
    }
    command(&source, &root, "apply")
        .args(["missing", "conflicting", "--no-prompt"])
        .env("XDG_CACHE_HOME", temp.path().join("cache"))
        .assert()
        .success();
    fs::remove_file(root.join("missing-changed")).unwrap();
    fs::remove_file(root.join("conflicting-changed")).unwrap();
    fs::write(root.join("conflicting-changed"), "user content\n").unwrap();
    command(&source, &root, "status")
        .env("XDG_CACHE_HOME", temp.path().join("cache"))
        .arg("--all")
        .assert()
        .success()
        .stdout(contains("✘ Missing\n"))
        .stdout(contains("✘ Conflict\n"))
        .stdout(contains("Reconciliation: Needs attention:").count(1))
        .stderr("");
    command(&source, &root, "status")
        .env("XDG_CACHE_HOME", temp.path().join("cache"))
        .args(["--all", "--short"])
        .assert()
        .success()
        .stdout("")
        .stderr("");
}

impl CheckoutFixture {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("source");
        let root = temp.path().join("home");
        fs::create_dir_all(source.join("selected")).unwrap();
        fs::write(
            source.join("selected/over.yaml"),
            "target: '~'\nmode: checkout\n",
        )
        .unwrap();
        fs::write(source.join("selected/file"), "original\n").unwrap();
        let repo = git2::Repository::init(&source).unwrap();
        commit_all(&repo);
        let fixture = Self {
            temp,
            source,
            root,
            repo,
        };
        fixture
            .command("apply")
            .args(["selected", "--no-prompt"])
            .assert()
            .success();
        fixture
    }

    fn command(&self, verb: &str) -> Command {
        let mut cmd = command(&self.source, &self.root, verb);
        cmd.env("XDG_STATE_HOME", self.temp.path().join("state"));
        cmd
    }

    fn stage(&self, name: &str) {
        self.command("add")
            .args(["--overlay", "selected"])
            .arg(self.root.join(name))
            .assert()
            .success();
    }

    fn row(&self, xy: &str, path: &str) -> String {
        format!(
            "{xy}\t{}\t{}\t{}\n",
            serde_json::to_string(&worktree_identity(&self.repo)).unwrap(),
            serde_json::to_string(&format!("selected/{path}")).unwrap(),
            serde_json::to_string(&self.root).unwrap()
        )
    }
}

#[test]
fn adding_a_file_reports_staging_only_in_the_final_changes_section() {
    let fixture = CheckoutFixture::new();
    fs::write(fixture.root.join("new file"), "added\n").unwrap();
    fixture.stage("new file");
    let output = fixture
        .command("status")
        .arg("selected")
        .assert()
        .success()
        .stdout(contains("Fully applied"))
        .stdout(contains("Needs attention").not())
        .stdout(contains(format!(
            "A {} (staged)",
            fixture.root.join("new file").display()
        )))
        .get_output()
        .stdout
        .clone();
    let output = String::from_utf8(output).unwrap();
    let (health, changes) = output.split_once("Changes:").unwrap();
    assert!(!health.contains("(staged)"));
    assert!(!changes.contains("Reconciliation:"));
    for verb in ["status", "show"] {
        fixture
            .command(verb)
            .args(["selected", "--short", "--verbose"])
            .env("CLICOLOR_FORCE", "1")
            .assert()
            .success()
            .stdout(fixture.row("A ", "new file"))
            .stderr("");
    }
    fixture
        .command("doctor")
        .assert()
        .success()
        .stdout(contains("warning(s)").not());
}

#[test]
fn short_status_preserves_staged_and_further_unstaged_snapshots() {
    let fixture = CheckoutFixture::new();
    fixture
        .command("status")
        .args(["selected", "-s"])
        .assert()
        .success()
        .stdout("");
    fs::write(fixture.root.join("file"), "staged\n").unwrap();
    fixture.stage("file");
    fixture
        .command("status")
        .args(["selected", "-s"])
        .assert()
        .success()
        .stdout(fixture.row("M ", "file"));
    fs::write(fixture.root.join("file"), "edited again\n").unwrap();
    fixture
        .command("status")
        .args(["selected", "-s"])
        .assert()
        .success()
        .stdout(fixture.row("MM", "file"));
    fs::remove_file(fixture.root.join("file")).unwrap();
    fixture
        .command("status")
        .args(["selected", "-s"])
        .assert()
        .success()
        .stdout(fixture.row("MD", "file"));
    fixture.stage("file");
    fixture
        .command("status")
        .args(["selected", "-s"])
        .assert()
        .success()
        .stdout(fixture.row("D ", "file"));
}

#[test]
fn intent_to_add_is_only_an_unstaged_addition() {
    let fixture = CheckoutFixture::new();
    fs::write(fixture.root.join("reserved"), "new\n").unwrap();
    fs::write(fixture.source.join("selected/reserved"), "new\n").unwrap();
    assert!(
        std::process::Command::new("git")
            .arg("-C")
            .arg(&fixture.source)
            .args(["add", "--intent-to-add", "selected/reserved"])
            .output()
            .unwrap()
            .status
            .success()
    );
    fixture
        .command("status")
        .args(["selected", "-s"])
        .assert()
        .success()
        .stdout(fixture.row(" A", "reserved"));
}

#[test]
fn short_status_keeps_distinct_targets_for_the_same_source_path() {
    let fixture = CheckoutFixture::new();
    // Independent invocations may materialize the same source into different target roots.
    // Use separate state homes so the live-target guard does not reinterpret an existing association.
    let other = fixture.temp.path().join("other");
    command(&fixture.source, &other, "apply")
        .args(["selected", "--no-prompt"])
        .env("XDG_STATE_HOME", fixture.temp.path().join("other-state"))
        .assert()
        .success();
    fs::write(fixture.root.join("file"), "first\n").unwrap();
    fs::write(other.join("file"), "second\n").unwrap();
    fixture
        .command("status")
        .args(["selected", "-s"])
        .assert()
        .success()
        .stdout(fixture.row(" M", "file"));
    command(&fixture.source, &other, "status")
        .args(["selected", "-s"])
        .env("XDG_STATE_HOME", fixture.temp.path().join("other-state"))
        .assert()
        .success()
        .stdout(format!(
            " M\t{}\t\"selected/file\"\t{}\n",
            serde_json::to_string(&worktree_identity(&fixture.repo)).unwrap(),
            serde_json::to_string(&other).unwrap()
        ));
}

#[test]
fn source_updates_remain_actionable_independently_of_staging() {
    let fixture = CheckoutFixture::new();
    fs::write(fixture.source.join("selected/file"), "upstream\n").unwrap();
    let mut index = fixture.repo.index().unwrap();
    index.add_path(Path::new("selected/file")).unwrap();
    let tree = fixture.repo.find_tree(index.write_tree().unwrap()).unwrap();
    let parent = fixture.repo.head().unwrap().peel_to_commit().unwrap();
    let signature = git2::Signature::now("Test", "test@example.com").unwrap();
    fixture
        .repo
        .commit(
            Some("HEAD"),
            &signature,
            &signature,
            "advance",
            &tree,
            &[&parent],
        )
        .unwrap();
    index.write().unwrap();
    fixture
        .command("status")
        .arg("selected")
        .assert()
        .success()
        .stdout(contains("✘ Behind\n"))
        .stdout(contains("Changes:"));
    fs::write(fixture.root.join("file"), "independent\n").unwrap();
    fixture
        .command("status")
        .arg("selected")
        .assert()
        .success()
        .stdout(contains("✘ Conflict\n"));
    // Converged bytes need no content reconciliation even while the recorded base is older.
    fs::write(fixture.root.join("file"), "upstream\n").unwrap();
    fixture
        .command("status")
        .args(["selected", "-s"])
        .assert()
        .success()
        .stdout("");
}

#[test]
fn all_overlay_changes_follow_one_reconciliation_without_duplicating_dependencies() {
    let fixture = CheckoutFixture::new();
    for name in ["alpha", "beta"] {
        fs::create_dir_all(fixture.source.join(name)).unwrap();
        fs::write(
            fixture.source.join(name).join("over.yaml"),
            format!("target: '~/{name}'\nuses: [selected]\n"),
        )
        .unwrap();
        fixture
            .command("apply")
            .args([name, "--no-prompt"])
            .assert()
            .success();
    }
    fs::write(fixture.root.join("file"), "edited\n").unwrap();
    let output = fixture
        .command("status")
        .arg("--all")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let output = String::from_utf8(output).unwrap();
    assert!(output.find("Reconciliation:").unwrap() < output.find("Changes:").unwrap());
    assert_eq!(output.matches("Reconciliation:").count(), 1);
    assert_eq!(
        output
            .matches(&format!(
                "M {} (unstaged)",
                fixture.root.join("file").display()
            ))
            .count(),
        1
    );
    let verbose = fixture
        .command("status")
        .args(["--all", "--verbose"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let verbose = String::from_utf8(verbose).unwrap();
    let shared_claim = format!(
        "selected ({} → {})",
        fixture.source.join("selected").display(),
        fixture.root.display()
    );
    assert_eq!(verbose.matches(&shared_claim).count(), 1, "{verbose}");
    fixture
        .command("status")
        .args(["--all", "-s"])
        .assert()
        .success()
        .stdout(fixture.row(" M", "file"));
}

#[cfg(unix)]
#[test]
fn short_status_escapes_control_characters_in_git_paths() {
    let fixture = CheckoutFixture::new();
    let name = "space tab\tquote\"line\n";
    fs::write(fixture.root.join(name), "added\n").unwrap();
    fixture.stage(name);
    fixture
        .command("status")
        .args(["selected", "-s"])
        .assert()
        .success()
        .stdout(fixture.row("A ", name));
}

#[test]
fn source_context_avoids_unrelated_overlay_resolution_and_administration_discovery() {
    let fixture = CheckoutFixture::new();
    for number in 0..100 {
        let dir = fixture.source.join(format!("unrelated-{number}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("over.yaml"),
            "target: '{{ env.OVER_STATUS_MISSING }}'\nunknown_key: true\n",
        )
        .unwrap();
    }
    fs::create_dir_all(fixture.source.join(".git/unrelated")).unwrap();
    fs::write(fixture.source.join(".git/unrelated/over.yaml"), "[broken").unwrap();
    for number in 0..100 {
        let dir = fixture.root.join(format!("untracked-{number}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("file"), "unrelated\n").unwrap();
    }
    fixture
        .command("status")
        .current_dir(fixture.source.join("selected"))
        .arg("-s")
        .assert()
        .success()
        .stdout("")
        .stderr("");
}

#[cfg(unix)]
#[test]
fn non_utf8_index_paths_only_fail_the_overlay_that_owns_them() {
    let fixture = CheckoutFixture::new();
    let mut index = fixture.repo.index().unwrap();
    let mut entry = index.get_path(Path::new("selected/file"), 0).unwrap();
    entry.path = b"unrelated-\xff".to_vec();
    index.add(&entry).unwrap();
    index.write().unwrap();
    for short in [false, true] {
        let mut command = fixture.command("status");
        command.arg("selected");
        if short {
            command.arg("--short");
        }
        command.assert().success();
    }
    entry.path = b"selected/invalid-\xff".to_vec();
    index.add(&entry).unwrap();
    index.write().unwrap();
    fixture
        .command("status")
        .args(["selected", "--short"])
        .assert()
        .failure()
        .stdout("");
}

#[cfg(unix)]
#[test]
fn source_aliases_preserve_git_changes_and_ignore_unrelated_non_utf8_paths() {
    let fixture = CheckoutFixture::new();
    let alias = fixture.temp.path().join("source-alias");
    std::os::unix::fs::symlink(&fixture.source, &alias).unwrap();
    let mut index = fixture.repo.index().unwrap();
    let mut entry = index.get_path(Path::new("selected/file"), 0).unwrap();
    entry.path = b"unrelated-\xff".to_vec();
    index.add(&entry).unwrap();
    index.write().unwrap();
    fs::write(fixture.root.join("file"), "target edit\n").unwrap();
    command(&alias, &fixture.root, "status")
        .args(["selected", "--short"])
        .env("XDG_STATE_HOME", fixture.temp.path().join("state"))
        .assert()
        .success()
        .stdout(fixture.row(" M", "file"));
}

#[cfg(unix)]
#[test]
fn native_source_changes_remain_selected_through_directory_aliases() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let alias = temp.path().join("source-alias");
    let root = temp.path().join("home");
    fs::create_dir_all(source.join("selected")).unwrap();
    fs::write(source.join("selected/over.yaml"), "target: '~'\n").unwrap();
    fs::write(source.join("selected/file"), "original\n").unwrap();
    let repo = git2::Repository::init(&source).unwrap();
    commit_all(&repo);
    std::os::unix::fs::symlink(&source, &alias).unwrap();
    command(&alias, &root, "apply")
        .args(["selected", "--no-prompt"])
        .assert()
        .success();
    fs::write(source.join("selected/file"), "source edit\n").unwrap();
    command(&alias, &root, "status")
        .args(["selected", "--short"])
        .assert()
        .success()
        .stdout(format!(
            " M\t{}\t\"selected/file\"\tnull\n",
            serde_json::to_string(&worktree_identity(&repo)).unwrap()
        ));
}

#[test]
fn short_source_status_distinguishes_index_and_worktree_changes_without_unrelated_paths() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    fs::create_dir_all(source.join("selected")).unwrap();
    fs::write(source.join("selected/over.yaml"), "target: '~'\n").unwrap();
    fs::write(source.join("selected/file"), "original\n").unwrap();
    fs::write(source.join("unrelated"), "original\n").unwrap();
    let repo = git2::Repository::init(&source).unwrap();
    commit_all(&repo);
    command(&source, &root, "apply")
        .args(["selected", "--no-prompt"])
        .assert()
        .success();
    fs::write(source.join("selected/file"), "staged\n").unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("selected/file")).unwrap();
    index.write().unwrap();
    fs::write(source.join("selected/file"), "edited again\n").unwrap();
    fs::write(source.join("unrelated"), "unrelated\n").unwrap();
    command(&source, &root, "status")
        .args(["selected", "-s"])
        .assert()
        .success()
        .stdout(format!(
            "MM\t{}\t\"selected/file\"\tnull\n",
            serde_json::to_string(&worktree_identity(&repo)).unwrap()
        ));
    // Structural findings still succeed without putting prose on short stdout.
    fs::remove_file(root.join("file")).unwrap();
    command(&source, &root, "status")
        .args(["selected", "-s"])
        .assert()
        .success()
        .stdout(format!(
            "MM\t{}\t\"selected/file\"\tnull\n",
            serde_json::to_string(&worktree_identity(&repo)).unwrap()
        ));
}

#[test]
fn native_changes_use_resolved_destinations_and_label_source_only_rows() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    let selected = source.join("selected");
    fs::create_dir_all(selected.join("config")).unwrap();
    fs::create_dir_all(selected.join("mapped")).unwrap();
    let descriptor = selected.join("over.yaml");
    let rules = "mode: symlink\nrules: [{path: config, target: '~/mapped'}]\n";
    fs::write(&descriptor, rules).unwrap();
    fs::write(selected.join("config/deleted"), "tracked\n").unwrap();
    fs::write(selected.join("config/deleted.age"), "encrypted fixture\n").unwrap();
    fs::write(selected.join("mapped/shadowed"), "tracked\n").unwrap();
    let repo = git2::Repository::init(&source).unwrap();
    commit_all(&repo);

    fs::write(&descriptor, format!("{rules}# changed\n")).unwrap();
    fs::write(selected.join("config/added"), "new\n").unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("selected/config/added")).unwrap();
    for path in ["config/deleted", "config/deleted.age", "mapped/shadowed"] {
        fs::remove_file(selected.join(path)).unwrap();
        index
            .remove_path(&Path::new("selected").join(path))
            .unwrap();
    }
    fs::remove_dir(selected.join("mapped")).unwrap();
    fs::remove_file(selected.join("config/added")).unwrap();
    index.write().unwrap();

    command(&source, &root, "status")
        .arg("selected")
        .assert()
        .success()
        .stdout(contains("Changes:\n  selected:"))
        .stdout(contains(format!(
            "A {} (staged)",
            root.join("mapped").join("added").display()
        )))
        .stdout(contains(format!(
            "D {} (staged)",
            root.join("mapped").join("deleted").display()
        )))
        .stdout(contains(format!(
            "D {} (source) (staged)",
            worktree_identity(&repo)
                .join("selected")
                .join("config")
                .join("deleted.age")
                .display()
        )))
        .stdout(contains(format!(
            "D {} (source) (staged)",
            worktree_identity(&repo)
                .join("selected")
                .join("mapped")
                .join("shadowed")
                .display()
        )))
        .stdout(contains(format!(
            "M {} (source) (unstaged)",
            worktree_identity(&repo)
                .join("selected")
                .join("over.yaml")
                .display()
        )));
}

#[cfg(unix)]
#[test]
fn native_git_failure_keeps_rows_from_other_members_of_the_same_worktree() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("home");
    for name in ["bad", "good", "selected"] {
        fs::create_dir_all(source.join(name)).unwrap();
    }
    fs::write(source.join("selected/over.yaml"), "uses: [bad, good]\n").unwrap();
    fs::write(source.join("bad/file"), "original\n").unwrap();
    fs::write(source.join("good/file"), "original\n").unwrap();
    let repo = git2::Repository::init(&source).unwrap();
    commit_all(&repo);
    let mut index = repo.index().unwrap();
    let mut entry = index.get_path(Path::new("bad/file"), 0).unwrap();
    entry.path = b"bad/invalid-\xff".to_vec();
    index.add(&entry).unwrap();
    index.write().unwrap();
    fs::write(source.join("good/file"), "local edit\n").unwrap();

    command(&source, &root, "status")
        .args(["selected", "--short"])
        .assert()
        .code(1)
        .stderr(contains("Could not inspect source Git changes for bad"))
        .stdout(format!(
            " M\t{}\t\"good/file\"\tnull\n",
            serde_json::to_string(&worktree_identity(&repo)).unwrap()
        ));
}
