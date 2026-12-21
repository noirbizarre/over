use std::error::Error;
use std::fs;
use std::path::Path;

use assert_cmd::Command;
use predicates::str::contains;
use rstest::rstest;
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn Error>>;

fn descriptor(repo: &Path, name: &str, content: &str) -> std::io::Result<()> {
    let dir = repo.join(name);
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("over.yaml"), content)
}

#[rstest]
#[case(false)]
#[case(true)]
fn explicit_dependency_target_references_work_even_when_dependency_operations_are_disabled(
    #[case] no_uses: bool,
) -> TestResult {
    let repo = TempDir::new()?;
    let target = TempDir::new()?;
    descriptor(
        repo.path(),
        "apps/ssh",
        "target: ~/agent\ndata: {label: dependency}",
    )?;
    descriptor(
        repo.path(),
        "selected",
        "uses: ['./apps/ssh/']\ntarget: '{{ overlays.apps.ssh.target }}/consumer'\ndata: {label: local}\nrules:\n  - {path: config.jinja, template: true, strip_extension: true}",
    )?;
    fs::write(
        repo.path().join("selected/config.jinja"),
        "{{ data.label }}:{{ overlays.apps.ssh.data.label }}",
    )?;
    fs::write(repo.path().join("apps/ssh/dependency-only"), "dependency")?;
    let mut command = Command::cargo_bin("over")?;
    command
        .arg("--home")
        .arg(repo.path())
        .args(["apply", "selected", "--no-prompt", "--target"])
        .arg(target.path());
    if no_uses {
        command.arg("--no-uses");
    }
    command.assert().success();
    assert_eq!(
        fs::read_to_string(target.path().join("agent/consumer/config"))?,
        "local:dependency"
    );
    assert_eq!(
        target.path().join("agent/dependency-only").exists(),
        !no_uses
    );
    // Target routing must use the same prepared namespaces in reporting commands.
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["status", "selected", "--target"])
        .arg(target.path())
        .args(if no_uses { vec!["--no-uses"] } else { vec![] })
        .assert()
        .success();
    Ok(())
}

#[rstest]
#[case(false)]
#[case(true)]
fn explicit_apply_renders_all_path_surfaces_with_host_data_without_applying_host_files(
    #[case] no_uses: bool,
) -> TestResult {
    let repo = TempDir::new()?;
    let target = TempDir::new()?;
    descriptor(repo.path(), "", "host_overlay: host")?;
    descriptor(
        repo.path(),
        "host",
        &format!(
            "uses: [shared]\ntarget: ~/host-files\nhost:\n  destination: host\n  path: '{}'\n",
            target.path().display().to_string().replace('\'', "''")
        ),
    )?;
    descriptor(
        repo.path(),
        "shared",
        "target: ~/dependency-files\ndata: {mapped: mapped-files}",
    )?;
    descriptor(
        repo.path(),
        "selected",
        "uses: [shared]\ntarget: '~/{{ data.destination }}'\ndata: {destination: selected-files}\nrules:\n  - path: config\n    target: '~/{{ overlays.shared.data.mapped }}'",
    )?;
    fs::write(repo.path().join("host/host-only"), "host")?;
    fs::write(repo.path().join("shared/dependency-only"), "dependency")?;
    fs::write(repo.path().join("selected/selected-only"), "selected")?;
    fs::create_dir_all(repo.path().join("selected/config"))?;
    fs::write(repo.path().join("selected/config/settings"), "mapped")?;
    fs::write(target.path().join("external"), "external")?;
    fs::write(
        repo.path().join("selected/external.link.yaml"),
        "target: '{{ host.path }}/external'",
    )?;
    fs::write(
        repo.path().join("selected/block.partial.yaml"),
        "target: '{{ host.path }}/managed'\ncontent: literal content",
    )?;

    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["lint", "--target"])
        .arg(target.path())
        .assert()
        .success();
    let mut command = Command::cargo_bin("over")?;
    command
        .arg("--home")
        .arg(repo.path())
        .args(["apply", "selected", "--no-prompt", "--target"])
        .arg(target.path());
    if no_uses {
        command.arg("--no-uses");
    }
    command.assert().success();

    assert_eq!(
        fs::read_to_string(target.path().join("selected-files/selected-only"))?,
        "selected"
    );
    assert_eq!(
        fs::read_to_string(target.path().join("mapped-files/settings"))?,
        "mapped"
    );
    assert_eq!(
        fs::read_to_string(target.path().join("selected-files/external"))?,
        "external"
    );
    assert!(fs::read_to_string(target.path().join("managed"))?.contains("literal content"));
    assert!(!target.path().join("host-files").exists());
    assert_eq!(
        target
            .path()
            .join("dependency-files/dependency-only")
            .exists(),
        !no_uses
    );

    for verb in ["status", "diff", "sync"] {
        Command::cargo_bin("over")?
            .arg("--home")
            .arg(repo.path())
            .args([verb, "selected", "--no-uses", "--target"])
            .arg(target.path())
            .assert()
            .success();
    }
    Command::cargo_bin("over")?
        .arg("--home")
        .arg(repo.path())
        .args(["unapply", "--yes", "selected", "--target"])
        .arg(target.path())
        .assert()
        .success();
    assert!(!target.path().join("selected-files/selected-only").exists());
    Ok(())
}

#[test]
fn all_targets_keep_host_data_without_leaking_other_targets_metadata() -> TestResult {
    let repo = TempDir::new()?;
    let target = TempDir::new()?;
    descriptor(repo.path(), "", "host_overlay: host")?;
    descriptor(
        repo.path(),
        "host",
        "target: ~/host\nhost: {name: workstation}",
    )?;
    descriptor(
        repo.path(),
        "alpha",
        "target: '~/alpha-{{ host.name }}'\ndata: {only_alpha: dirty}",
    )?;
    descriptor(
        repo.path(),
        "beta",
        "target: '~/beta-{{ host.name }}-{{ data.only_alpha | default(\"clean\") }}'",
    )?;
    for name in ["host", "alpha", "beta"] {
        fs::write(repo.path().join(name).join("file"), name)?;
    }
    Command::cargo_bin("over")?
        .current_dir(repo.path())
        .arg("--home")
        .arg(repo.path())
        .args(["status", "alpha", "beta", "--target"])
        .arg(target.path())
        .assert()
        .success()
        .stdout(contains("alpha-workstation"))
        .stdout(contains("beta-workstation-clean"));
    // `--all` leaves out overlays that are not applied, but still resolves their data.
    Command::cargo_bin("over")?
        .current_dir(repo.path())
        .arg("--home")
        .arg(repo.path())
        .args(["status", "--all", "--target"])
        .arg(target.path())
        .assert()
        .success()
        .stdout(contains("not applied"));
    // Host context remains explicitly applicable without enabling automatic deployment.
    Command::cargo_bin("over")?
        .current_dir(repo.path())
        .arg("--home")
        .arg(repo.path())
        .args(["apply", "host", "--no-prompt", "--target"])
        .arg(target.path())
        .assert()
        .success();
    assert!(target.path().join("host/file").exists());
    assert!(!target.path().join("alpha-workstation").exists());
    Ok(())
}

#[rstest]
#[case("apply", "selected")]
#[case("status", "selected")]
#[case("diff", "selected")]
#[case("sync", "selected")]
#[case("unapply", "selected")]
#[case("commit", "selected")]
#[case("status", "--all")]
fn broken_host_configuration_fails_data_resolution_with_explicit_targets(
    #[case] verb: &str,
    #[case] selection: &str,
) -> TestResult {
    let repo = TempDir::new()?;
    let target = TempDir::new()?;
    descriptor(repo.path(), "", "host_overlay: nonexistent")?;
    descriptor(repo.path(), "selected", "data: {}")?;
    let mut command = Command::cargo_bin("over")?;
    command.arg("--home").arg(repo.path()).arg(verb);
    // `commit` consults the recorded checkout state, so keep it away from any shared state.
    let state = TempDir::new()?;
    command.env("XDG_STATE_HOME", state.path());
    command.arg(selection);
    // `commit` reads the target root from the recorded checkout and accepts no flag for it.
    if verb != "commit" {
        command.arg("--target").arg(target.path());
    }
    command.assert().failure().stderr(contains("host_overlay"));
    Ok(())
}
