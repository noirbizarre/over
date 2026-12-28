//! Doctor's own two checks — everything else in [`super::Report`] is
//! aggregated from an existing pass ([`crate::lint`], [`crate::git_exclude`]).
//!
//! State inspection is read-only. The environment check deliberately creates
//! the state directory and writes/removes a probe; see [`probe_writable`].

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use anyhow::{Context as _, Result};

use crate::exec::Context;
use crate::materialize::virtual_checkout::state::{self as vc_state, VirtualCheckoutState};
use crate::overlays::Repository;
use crate::ui::style;
use crate::xdg::XdgDirs;
use crate::xdg::state::StateFile;

use super::Finding;

/// Paths under the home directory are written as `~/...`, like every other human
/// report, so a pasted block does not disclose the user name.
fn shorten(path: &Path) -> String {
    crate::utils::short_path(&path.display().to_string())
}

/// Facts that make a pasted report self-explanatory: the over version, the
/// platform, where the dotfiles live and which root settings drive selection.
///
/// Values are plain text (no styling) so the block survives copy and paste into
/// an issue. A setting that cannot be read is reported as the reason it failed
/// rather than aborting, because a broken configuration is what doctor is most
/// likely being run to diagnose.
pub fn context_lines(repo: &Repository, target: &Path) -> Vec<(String, String)> {
    let mut lines = vec![
        ("over".to_string(), env!("CARGO_PKG_VERSION").to_string()),
        (
            "platform".to_string(),
            format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        ),
        (
            "git".to_string(),
            std::process::Command::new("git")
                .arg("--version")
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
                .unwrap_or_else(|| "not found".to_string()),
        ),
        ("dotfiles".to_string(), shorten(&repo.root)),
        ("target".to_string(), shorten(target)),
    ];

    // The descriptor path is reported as resolved, since it may not be `over.toml`.
    match repo.root_source() {
        Ok((values, descriptor)) => {
            lines.push(("config".to_string(), shorten(&descriptor)));
            let setting = |key: &str| values.get(key).and_then(|v| v.clone().into_string().ok());
            for key in ["mode", "format"] {
                if let Some(value) = setting(key) {
                    lines.push((key.to_string(), value));
                }
            }
            if let Some(raw) = setting("host_overlay") {
                // Both forms matter: the template as written and the name it selects here.
                let ctx = Context::builder()
                    .read_only(true)
                    .repository(repo.clone())
                    .root(target.to_path_buf())
                    .build();
                let resolved = match repo.host_overlay(&ctx) {
                    Ok(Some(overlay)) => overlay.name,
                    Ok(None) => "none".to_string(),
                    Err(error) => format!("error: {error:#}"),
                };
                lines.push(("host_overlay".to_string(), format!("{raw} -> {resolved}")));
            }
        }
        Err(error) => lines.push(("config".to_string(), format!("error: {error:#}"))),
    }
    if let Ok(apply) = repo.apply_config() {
        lines.push((
            "apply.default_to_host".to_string(),
            apply.default_to_host.to_string(),
        ));
    }
    if let Ok(sync) = repo.sync_config() {
        lines.push((
            "sync".to_string(),
            format!(
                "default_to_host={} pull={} push={}",
                sync.default_to_host, sync.pull, sync.push
            ),
        ));
    }
    lines.push((
        "overlays".to_string(),
        repo.overlays()
            .map(|overlays| overlays.len().to_string())
            .unwrap_or_else(|error| format!("error: {error:#}")),
    ));
    lines
}

/// git on `PATH`, and the XDG state directory actually writable — the two
/// pieces of environment plumbing several `over` features (git-based
/// overlays, `over sync`/virtual checkouts) silently depend on.
pub fn environment_findings() -> Vec<Finding> {
    let mut findings = Vec::new();

    match which::which("git") {
        Ok(path) => findings.push(Finding::ok(format!(
            "git found on PATH ({})",
            style::path(path.display())
        ))),
        Err(_) => findings.push(Finding::warning(
            "git was not found on PATH — git-based overlays, checkouts, and virtual checkouts \
             will fail (install git and ensure it is on PATH)",
        )),
    }

    match XdgDirs::new() {
        Ok(xdg) => {
            let state_dir = xdg.state_dir();
            match probe_writable(&state_dir) {
                Ok(()) => findings.push(Finding::ok(format!(
                    "XDG state directory is writable ({})",
                    style::path(state_dir.display())
                ))),
                Err(e) => findings.push(Finding::error(format!(
                    "XDG state directory {} is not writable: {e} (over sync and virtual \
                     checkouts persist bookkeeping there and will fail)",
                    style::path(state_dir.display())
                ))),
            }
        }
        Err(e) => findings.push(Finding::error(format!(
            "could not resolve the XDG state directory: {e}"
        ))),
    }

    findings
}

/// Create `dir` if needed, then prove it's actually writable (not just
/// creatable — `create_dir_all` can succeed on an already-existing
/// directory that isn't writable) by writing and removing a probe file.
fn probe_writable(dir: &Path) -> Result<()> {
    XdgDirs::ensure_dir(dir)?;
    let probe = dir.join(format!(".doctor-probe-{}", std::process::id()));
    fs::write(&probe, b"").with_context(|| format!("failed to write probe {}", probe.display()))?;
    fs::remove_file(&probe)
        .with_context(|| format!("failed to remove probe {}", probe.display()))?;
    Ok(())
}

/// Stale `virtual_checkout.toml` records (turned up during
/// #149's exploration as a natural doctor check): a record whose target no
/// longer exists on disk, or whose overlay no longer resolves in `repo`.
pub async fn xdg_state_findings(repo: &Repository) -> Result<Vec<Finding>> {
    xdg_state_findings_in(repo, &vc_state::state_file()?).await
}

/// Test-support variant of [`xdg_state_findings`] taking isolated
/// `StateFile` — mirrors `virtual_checkout::state`'s own
/// `_in`-suffixed functions, so tests never touch the real
/// `$XDG_STATE_HOME`.
///
/// Virtual-checkout associations preserve
/// the historical base and ownership scope used by safety checks. Losing an
/// association leaves target files intact but requires a matching backup to
/// recover its previous base. Stale records are warnings because unavailable
/// targets or overlays may return; doctor preserves those records. A load
/// failure (corrupt file, unknown future schema) is an error because operations
/// touching that state cannot proceed.
async fn xdg_state_findings_in(
    repo: &Repository,
    vc_file: &StateFile<VirtualCheckoutState>,
) -> Result<Vec<Finding>> {
    let mut findings = Vec::new();

    // Atomic snapshot reads avoid creating lock files during diagnostics.
    match vc_file.inspect().await {
        Ok(state) => {
            for (target, record) in &state.checkouts {
                let belongs = record
                    .source_repository
                    .as_ref()
                    .map(|source| {
                        Ok::<_, anyhow::Error>(
                            crate::overlays::mapping::physical(&source.join(&record.managed_path))?
                                .starts_with(crate::overlays::mapping::physical(&repo.root)?),
                        )
                    })
                    .transpose();
                // One record that cannot be resolved, possibly of another collection,
                // must not cost the user the rest of the report.
                let belongs = match belongs {
                    Ok(belongs) => belongs,
                    Err(error) => {
                        findings.push(Finding::warning(format!(
                            "could not inspect a virtual checkout record of overlay {}: {error:#}",
                            style::overlay(&record.overlay)
                        )));
                        continue;
                    }
                };
                // Global state can describe another collection, even with the same overlay name.
                if belongs == Some(false) {
                    continue;
                }
                findings.extend(stale_record_findings(
                    "virtual checkout",
                    repo,
                    &crate::materialize::virtual_checkout::state::target_for_key(target)?
                        .to_string_lossy(),
                    &record.overlay,
                    belongs == Some(true),
                ));
            }
            // A missing base blocks `apply`, `status` and `diff` for that checkout.
            for missing in
                crate::materialize::virtual_checkout::rebase::find_missing(&state, repo, None)?
            {
                findings.push(Finding::error(format!(
                    "base commit {} of overlay {} (target {}) no longer exists in {}; run `over doctor --fix` or `over apply` to choose a new base",
                    &missing.base_oid[..missing.base_oid.len().min(7)],
                    style::overlay(&missing.overlay),
                    style::path(missing.target.display()),
                    style::path(missing.repository.display()),
                )));
            }
        }
        Err(e) => findings.push(Finding::error(format!(
            "failed to read virtual checkout state: {e}"
        ))),
    }

    Ok(findings)
}

/// Names of this collection's overlays that a virtual checkout record says were
/// applied, so doctor can tell an overlay that should be applied from one never used.
///
/// A record that cannot be tied to this collection (another source repository, or a
/// legacy record without one) is skipped: claiming it would flag an unrelated
/// overlay that merely shares a name.
pub async fn recorded_overlays(repo: &Repository) -> Result<BTreeSet<String>> {
    recorded_overlays_in(repo, &vc_state::state_file()?).await
}

async fn recorded_overlays_in(
    repo: &Repository,
    vc_file: &StateFile<VirtualCheckoutState>,
) -> Result<BTreeSet<String>> {
    // Snapshot read, like `xdg_state_findings_in`, so diagnosing creates no lock files.
    let state = vc_file.inspect().await?;
    let root = crate::overlays::mapping::physical(&repo.root)?;
    let mut names = BTreeSet::new();
    for record in state.checkouts.values() {
        let Some(source) = &record.source_repository else {
            continue;
        };
        // `xdg_state_findings_in` reports a record that cannot be resolved.
        if crate::overlays::mapping::physical(&source.join(&record.managed_path))
            .is_ok_and(|managed| managed.starts_with(&root))
        {
            names.insert(record.overlay.clone());
        }
    }
    Ok(names)
}

fn stale_record_findings(
    kind: &str,
    repo: &Repository,
    target: &str,
    overlay: &str,
    check_overlay: bool,
) -> Vec<Finding> {
    let mut findings = Vec::new();

    match Path::new(target).try_exists() {
        Ok(true) => {}
        Ok(false) => findings.push(Finding::warning(format!(
            "stale {kind} record: target {} no longer exists (overlay {})",
            style::path(target),
            style::overlay(overlay)
        ))),
        // A protected target is not a removed one.
        Err(error) => findings.push(Finding::warning(format!(
            "could not inspect {kind} target {} (overlay {}): {error}",
            style::path(target),
            style::overlay(overlay)
        ))),
    }

    // Legacy records prove a target existed, but cannot prove membership in this collection.
    if check_overlay && repo.get(overlay).is_err() {
        findings.push(Finding::warning(format!(
            "stale {kind} record: overlay {} no longer found (target {})",
            style::overlay(overlay),
            style::path(target)
        )));
    }

    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::materialize::virtual_checkout::state::VirtualCheckoutRecord;
    use tempfile::TempDir;

    #[test]
    fn environment_findings_reports_git_and_state_dir() {
        // Smoke test only: the real environment's git/XDG state may or may
        // not be present/writable in CI, so this just asserts the checks
        // run and produce exactly one finding per check.
        let findings = environment_findings();
        assert_eq!(findings.len(), 2);
    }

    #[test]
    fn probe_writable_succeeds_on_a_creatable_directory() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("nested/state");
        assert!(probe_writable(&dir).is_ok());
        assert!(dir.is_dir());
        // The probe file must not survive the check.
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn an_obstructed_probe_reports_the_failing_path() {
        let tmp = TempDir::new().unwrap();
        let probe = tmp
            .path()
            .join(format!(".doctor-probe-{}", std::process::id()));
        fs::create_dir(&probe).unwrap();
        let error = probe_writable(tmp.path()).unwrap_err().to_string();
        assert!(error.contains("failed to write probe"));
        assert!(error.contains(&probe.display().to_string()));
        assert!(probe.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn probe_writable_fails_on_a_read_only_directory() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("readonly");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();

        let result = probe_writable(&dir);

        // Always restore write permission so `TempDir`'s own drop cleanup
        // can remove the directory.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(result.is_err());
    }

    fn repo_with_overlay(tmp: &TempDir, name: &str) -> Repository {
        let ov = tmp.path().join(name);
        fs::create_dir_all(&ov).unwrap();
        fs::write(ov.join("over.toml"), "target = \"~\"").unwrap();
        Repository::new(tmp.path().to_path_buf())
    }

    fn empty_state_file(tmp: &TempDir) -> StateFile<VirtualCheckoutState> {
        StateFile::new(tmp.path().join("virtual_checkout.toml"))
    }

    #[tokio::test]
    async fn diagnosing_missing_state_leaves_no_directories_or_locks() {
        let tmp = TempDir::new().unwrap();
        let repo = repo_with_overlay(&tmp, "dotfiles");
        let state_dir = tmp.path().join("missing/state");
        let vc_file = StateFile::new(state_dir.join("virtual_checkout.toml"));
        assert!(
            xdg_state_findings_in(&repo, &vc_file)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(!state_dir.exists());
    }

    #[tokio::test]
    async fn xdg_state_findings_flags_a_target_that_no_longer_exists() {
        let tmp = TempDir::new().unwrap();
        let repo = repo_with_overlay(&tmp, "dotfiles");
        let vc_file = empty_state_file(&tmp);
        let source = tmp.path().to_path_buf();

        vc_file
            .update(move |s| {
                s.checkouts.insert(
                    "/nonexistent/target".to_string(),
                    VirtualCheckoutRecord {
                        overlay: "dotfiles".to_string(),
                        source_repository: Some(source),
                        managed_path: "dotfiles".into(),
                        ..Default::default()
                    },
                );
                Ok(())
            })
            .await
            .unwrap();

        let findings = xdg_state_findings_in(&repo, &vc_file).await.unwrap();
        assert_eq!(findings.len(), 1);
        assert!(findings[0].line.contains("no longer exists"));
    }

    #[tokio::test]
    async fn xdg_state_findings_flags_an_overlay_that_no_longer_resolves() {
        let tmp = TempDir::new().unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        let vc_file = empty_state_file(&tmp);
        // The record's target does exist, but its overlay doesn't.
        let target = tmp.path().join("target");
        fs::create_dir_all(&target).unwrap();
        let source = tmp.path().to_path_buf();

        vc_file
            .update(move |s| {
                s.checkouts.insert(
                    target.to_string_lossy().to_string(),
                    VirtualCheckoutRecord {
                        overlay: "gone".to_string(),
                        source_repository: Some(source),
                        managed_path: "gone".into(),
                        ..Default::default()
                    },
                );
                Ok(())
            })
            .await
            .unwrap();

        let findings = xdg_state_findings_in(&repo, &vc_file).await.unwrap();
        assert_eq!(findings.len(), 1);
        assert!(findings[0].line.contains("no longer found"));
    }

    #[tokio::test]
    async fn xdg_state_findings_is_empty_for_a_healthy_record() {
        let tmp = TempDir::new().unwrap();
        let repo = repo_with_overlay(&tmp, "dotfiles");
        let vc_file = empty_state_file(&tmp);
        let target = tmp.path().join("target");
        fs::create_dir_all(&target).unwrap();
        let source = tmp.path().to_path_buf();

        vc_file
            .update(move |s| {
                s.checkouts.insert(
                    target.to_string_lossy().to_string(),
                    VirtualCheckoutRecord {
                        overlay: "dotfiles".to_string(),
                        source_repository: Some(source),
                        managed_path: "dotfiles".into(),
                        ..Default::default()
                    },
                );
                Ok(())
            })
            .await
            .unwrap();

        let findings = xdg_state_findings_in(&repo, &vc_file).await.unwrap();
        assert!(findings.is_empty());
    }

    // Windows reports a path through a regular file as "not found", which resolves.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unreadable_record_is_reported_without_hiding_the_others() {
        let tmp = TempDir::new().unwrap();
        let repo = repo_with_overlay(&tmp, "dotfiles");
        let vc_file = empty_state_file(&tmp);
        // A path through a regular file cannot be resolved, only refused.
        let file = tmp.path().join("file");
        fs::write(&file, "").unwrap();
        let broken = file.join("source");
        let missing = tmp.path().join("gone");
        let root = tmp.path().to_path_buf();
        vc_file
            .update(move |state| {
                for (target, source) in [(file.join("target"), broken), (missing, root)] {
                    state.checkouts.insert(
                        target.to_string_lossy().into_owned(),
                        VirtualCheckoutRecord {
                            overlay: "dotfiles".into(),
                            source_repository: Some(source),
                            managed_path: "dotfiles".into(),
                            ..Default::default()
                        },
                    );
                }
                Ok(())
            })
            .await
            .unwrap();

        let findings = format!(
            "{:?}",
            xdg_state_findings_in(&repo, &vc_file).await.unwrap()
        );
        assert!(findings.contains("could not inspect"), "{findings}");
        assert!(findings.contains("no longer exists"), "{findings}");
        assert_eq!(
            recorded_overlays_in(&repo, &vc_file).await.unwrap(),
            BTreeSet::from(["dotfiles".to_string()])
        );
    }

    #[tokio::test]
    async fn doctor_does_not_attribute_foreign_checkout_records_to_this_collection() {
        let current = TempDir::new().unwrap();
        let foreign = TempDir::new().unwrap();
        let repo = repo_with_overlay(&current, "shared");
        let vc_file = empty_state_file(&current);
        let target = foreign.path().join("target");
        fs::create_dir(&target).unwrap();
        let foreign_root = foreign.path().to_path_buf();
        vc_file
            .update(move |state| {
                for name in ["shared", "foreign-only"] {
                    state.checkouts.insert(
                        target.join(name).to_string_lossy().into_owned(),
                        VirtualCheckoutRecord {
                            overlay: name.into(),
                            source_repository: Some(foreign_root.clone()),
                            managed_path: name.into(),
                            ..Default::default()
                        },
                    );
                }
                Ok(())
            })
            .await
            .unwrap();
        let findings = xdg_state_findings_in(&repo, &vc_file).await.unwrap();
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[tokio::test]
    async fn records_without_source_identity_still_report_missing_targets() {
        let tmp = TempDir::new().unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        let vc_file = empty_state_file(&tmp);

        vc_file
            .update(|s| {
                s.checkouts.insert(
                    "/nonexistent/vc-target".to_string(),
                    VirtualCheckoutRecord {
                        overlay: "gone".to_string(),
                        managed_path: std::path::PathBuf::new(),
                        base_oid: "deadbeef".to_string(),
                        created_at: 0,
                        last_commit_at: None,
                        ..Default::default()
                    },
                );
                Ok(())
            })
            .await
            .unwrap();

        let findings = xdg_state_findings_in(&repo, &vc_file).await.unwrap();
        // Legacy state lacks source identity, so only the missing target is certain.
        assert_eq!(findings.len(), 1);
        assert!(findings[0].line.contains("no longer exists"));
    }

    #[rstest::rstest]
    #[case(false)]
    #[case(true)]
    #[tokio::test]
    async fn missing_overlay_diagnostics_require_recorded_collection_identity(
        #[case] legacy: bool,
    ) {
        let tmp = TempDir::new().unwrap();
        let repo = Repository::new(tmp.path().into());
        let vc_file = empty_state_file(&tmp);
        let source = (!legacy).then(|| tmp.path().to_path_buf());
        let target = tmp.path().join("target");
        fs::create_dir(&target).unwrap();
        vc_file
            .update(move |state| {
                state.checkouts.insert(
                    target.to_string_lossy().into_owned(),
                    VirtualCheckoutRecord {
                        overlay: "gone".into(),
                        source_repository: source,
                        managed_path: "gone".into(),
                        ..Default::default()
                    },
                );
                Ok(())
            })
            .await
            .unwrap();
        let findings = xdg_state_findings_in(&repo, &vc_file).await.unwrap();
        assert_eq!(findings.len(), usize::from(!legacy));
        if !legacy {
            assert!(findings[0].line.contains("no longer found"));
        }
    }

    #[tokio::test]
    async fn only_records_inside_this_collection_make_an_overlay_recorded() {
        let current = TempDir::new().unwrap();
        let foreign = TempDir::new().unwrap();
        let repo = repo_with_overlay(&current, "mine");
        let vc_file = empty_state_file(&current);
        let current_root = current.path().to_path_buf();
        let foreign_root = foreign.path().to_path_buf();
        vc_file
            .update(move |state| {
                let records = [
                    ("a", "mine", Some(current_root.clone())),
                    ("b", "elsewhere", Some(foreign_root.clone())),
                    ("c", "legacy", None),
                ];
                for (key, overlay, source) in records {
                    state.checkouts.insert(
                        key.into(),
                        VirtualCheckoutRecord {
                            overlay: overlay.into(),
                            source_repository: source,
                            managed_path: overlay.into(),
                            ..Default::default()
                        },
                    );
                }
                Ok(())
            })
            .await
            .unwrap();
        let names = recorded_overlays_in(&repo, &vc_file).await.unwrap();
        assert_eq!(names, BTreeSet::from(["mine".to_string()]));
    }

    #[rstest::rstest]
    #[case("version = 999999\n[state]\n")]
    #[case("not valid TOML [")]
    #[tokio::test]
    async fn xdg_state_findings_reports_an_error_for_a_corrupt_state_file(#[case] content: &str) {
        let tmp = TempDir::new().unwrap();
        let repo = Repository::new(tmp.path().to_path_buf());
        let vc_file = empty_state_file(&tmp);

        // Both malformed data and unknown future versions must block state consumers.
        fs::write(tmp.path().join("virtual_checkout.toml"), content).unwrap();

        let findings = xdg_state_findings_in(&repo, &vc_file).await.unwrap();
        assert_eq!(findings.len(), 1);
        assert!(matches!(
            findings[0].severity,
            super::super::Severity::Error
        ));
    }
}
