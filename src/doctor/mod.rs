//! Global health aggregation (#248): lint owns static diagnostics and status
//! owns runtime inspection. Doctor summarizes their findings without a second
//! interpretation of deployment, content or Git configuration health.
//!
//! Environment diagnostics deliberately write/remove a probe and may create
//! the XDG state directory. State inspection itself creates no locks or files.
//! The explicit repair path, [`repair`]: `over doctor --fix`
//! repairs a malformed `.git/info/exclude` block (#149's literal ask) via
//! [`crate::git_exclude::repair_existing_batch`] — changing only `over`'s corrupted marker lines, never
//! user-owned git configuration or content (see ADR-024).
//!
//! Overlays that are not listed as applied, not expected to be applied and show no
//! sign of a deployment are not inspected unless an applied or expected overlay uses them
//! (ADR-034); `--refresh` inspects all of them and rewrites that list.
//!
//! Each finding is reported on the overlay that owns it. An overlay that uses a
//! broken overlay is not listed for it, because only the broken overlay can be fixed.

pub mod checks;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::desired::DesiredTree;
use crate::exec::Context;
use crate::git_exclude;
use crate::lint::{self, LintResult};
use crate::overlays::{Overlay, Repository};
use crate::status::configuration::Severity as RuntimeSeverity;
use crate::status::overlay::{InspectionCache, OverlayReport};

/// A finding's severity — distinct from [`crate::lint::Severity`] because
/// doctor also reports *healthy* checks (shown only with `--verbose`,
/// mirroring every other `over` subcommand's `needs_attention()`
/// convention).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Ok,
    Warning,
    Error,
}

impl From<lint::Severity> for Severity {
    fn from(severity: lint::Severity) -> Self {
        match severity {
            lint::Severity::Error => Severity::Error,
            lint::Severity::Warning => Severity::Warning,
        }
    }
}

/// One doctor finding. `line` is already rendered because each source of findings has its
/// own layout, which doctor shows unchanged.
#[derive(Debug, Clone)]
pub struct Finding {
    pub severity: Severity,
    pub line: String,
}

impl Finding {
    pub fn ok(line: impl Into<String>) -> Self {
        Self {
            severity: Severity::Ok,
            line: line.into(),
        }
    }

    pub fn warning(line: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            line: line.into(),
        }
    }

    pub fn error(line: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            line: line.into(),
        }
    }

    /// Whether this finding should be shown without `--verbose` — mirrors
    /// `status::Status::needs_attention`.
    pub fn needs_attention(&self) -> bool {
        !matches!(self.severity, Severity::Ok)
    }
}

impl std::fmt::Display for Finding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.line)
    }
}

/// Aggregated doctor findings, grouped by section for display, plus any
/// repairs `--fix` actually performed.
#[derive(Debug, Default)]
pub struct Report {
    /// Name and value pairs identifying this installation, shown first so the
    /// output can be pasted into an issue as it is.
    pub context: Vec<(String, String)>,
    pub environment: Vec<Finding>,
    pub config: LintResult,
    pub overlay_health: Vec<OverlayHealth>,
    /// Summary rows reference these unique issues; they are not extra findings.
    pub runtime_issues: BTreeMap<String, Severity>,
    pub xdg_state: Vec<Finding>,
    /// Human-readable description of each repair `--fix` performed —
    /// always shown, regardless of `--verbose` (it's an action taken, not
    /// a static state).
    pub fixed: Vec<String>,
    /// What `--refresh` changed in the cached list of applied overlays.
    pub refreshed: Option<crate::applied::Difference>,
}

/// Counts remain unstyled so CLI rendering can apply semantic identity/severity roles.
#[derive(Debug, Clone)]
pub struct OverlayHealth {
    pub name: String,
    pub errors: usize,
    pub warnings: usize,
}

impl OverlayHealth {
    pub fn needs_attention(&self) -> bool {
        self.errors + self.warnings > 0
    }
}

impl Report {
    fn sections(&self) -> [&Vec<Finding>; 2] {
        [&self.environment, &self.xdg_state]
    }

    pub fn error_count(&self) -> usize {
        self.sections()
            .into_iter()
            .flatten()
            .filter(|f| matches!(f.severity, Severity::Error))
            .count()
            + self.config.error_count()
            + self
                .runtime_issues
                .values()
                .filter(|severity| **severity == Severity::Error)
                .count()
    }

    pub fn warning_count(&self) -> usize {
        self.sections()
            .into_iter()
            .flatten()
            .filter(|f| matches!(f.severity, Severity::Warning))
            .count()
            + self.config.warning_count()
            + self
                .runtime_issues
                .values()
                .filter(|severity| **severity == Severity::Warning)
                .count()
    }

    pub fn has_errors(&self) -> bool {
        self.error_count() > 0
    }
}

/// What to check and, optionally, repair.
pub struct Options {
    pub root: PathBuf,
    /// Whether the user chose `root`. Otherwise each overlay is inspected under the root its
    /// checkouts were applied with.
    pub explicit_root: bool,
    pub no_uses: bool,
    /// Repair malformed `.git/info/exclude` blocks before diagnosing them
    /// (#149), and give a new base to virtual checkouts whose recorded base
    /// commit no longer exists (ADR-024). Those are the only repairs `over doctor` performs.
    pub fix: bool,
    /// With `fix`, the revision to use as the new base of every checkout whose
    /// base commit no longer exists, without asking.
    pub rebase_base: Option<String>,
    /// With `fix` and no `rebase_base`, whether a terminal is available to ask
    /// which revision to use. Without one the checkouts stay as they are.
    pub can_prompt: bool,
    /// Inspect every overlay and rewrite the cached list of applied overlays
    /// (ADR-034). The one doctor option that writes state other than `--fix`.
    pub refresh: bool,
}

impl Options {
    fn overlay_root(&self, overlay: &Overlay) -> Result<PathBuf> {
        crate::materialize::virtual_checkout::state::overlay_root(
            self.explicit_root.then_some(self.root.as_path()),
            overlay,
            &self.root,
        )
    }
}

/// Run every check and return the aggregated [`Report`].
pub async fn check(repo: &Repository, opts: &Options) -> Result<Report> {
    // Later desired-tree and state loads must not log diagnostics already reported by lint.
    let repo = repo.collecting_warnings().scoped_loading();
    let repo = &repo;
    let mut report = Report {
        context: checks::context_lines(repo, &opts.root),
        environment: checks::environment_findings(),
        ..Default::default()
    };

    // Encryption findings inspect stored Git blobs, never infer exposure from targets.
    if let Ok(git) = git2::Repository::discover(&repo.root) {
        match crate::crypt::policy::inspect(&git) {
            Ok(findings) => report
                .environment
                .extend(findings.into_iter().map(|finding| match finding {
                    crate::crypt::policy::Diagnostic::Error(message) => Finding::error(message),
                    crate::crypt::policy::Diagnostic::Warning(message) => Finding::warning(message),
                    crate::crypt::policy::Diagnostic::Healthy(message) => Finding::ok(message),
                })),
            Err(error) => report.environment.push(Finding::error(format!(
                "crypt inspection failed: {error:#}"
            ))),
        }
    }

    // A repair rewrites the checkout state, so it runs before anything caches that state.
    if opts.fix {
        use crate::materialize::virtual_checkout::rebase::{self, Mode};
        let mode = match (&opts.rebase_base, opts.can_prompt) {
            (Some(revision), _) => Mode::Revision(revision),
            (None, true) => Mode::Prompt,
            (None, false) => Mode::Report,
        };
        let outcome =
            rebase::rebase_missing(repo, None, &mode, false, &mut rebase::prompt_revision)?;
        report.fixed.extend(
            outcome
                .rebased
                .iter()
                .map(|rebased| rebase::describe_rebased(rebased, false)),
        );
    }

    // From here doctor only reads (a `--fix` rewrites exclude files, never a path that
    // overlays resolve), so share path and state lookups between lint and the overlay
    // inspections below.
    let _memo = crate::memo::enter();

    // Overlay configuration — delegates entirely to `lint`'s own tolerant,
    // pre-deserialization pass (ADR-009); doctor never re-derives it.
    let lint_context = Context::builder()
        .repository(repo.clone())
        .root(opts.root.clone())
        .build();
    report.config = lint::lint_repository_with_context(&lint_context);

    // Repair before content inspection so status's cached snapshot is collected only once.
    let overlays = repo.overlays()?;
    if opts.fix {
        let mut trees = Vec::new();
        for overlay in &overlays {
            // Lint/status below report invalid compositions; valid ones can still repair.
            if let Ok(Some(desired)) = opts
                .overlay_root(overlay)
                .and_then(|root| build_desired_tree(repo, &root, overlay, opts.no_uses))
            {
                trees.push(desired);
            }
        }
        let repair_report = git_exclude::repair_existing_batch(&trees.iter().collect::<Vec<_>>())?;
        report
            .fixed
            .extend(repair_report.repaired.iter().map(|(path, overlay)| {
                format!(
                    "repaired malformed exclude block in {} (overlay {})",
                    crate::ui::style::path(path.display()),
                    crate::ui::style::overlay(overlay)
                )
            }));
    }
    let mut cache = InspectionCache::default();

    // Overlays that nothing says should be applied are not an error just because
    // they are not applied, so only the ones that matter are summarized.
    let expected = expected_overlays(repo, &opts.root).await;
    // Reading the list and the checkout state creates nothing. A refresh ignores the
    // list, because it exists to rebuild it from a full inspection.
    let listed = if opts.refresh {
        BTreeSet::new()
    } else {
        crate::applied::listed(repo, &opts.root)
    };
    let checkouts = crate::materialize::virtual_checkout::state::state_file()
        .and_then(|file| file.inspect_blocking());

    // Indexed so that overlays inspected late still appear in discovery order.
    let mut candidates: Vec<(usize, Candidate)> = Vec::new();
    let mut deferred = Vec::new();
    for (index, overlay) in overlays.iter().enumerate() {
        // A refresh inspects everything: it is how the list is verified.
        // An unreadable root keeps the overlay inspected, so that the failure is reported.
        let skip = !opts.refresh
            && opts.overlay_root(overlay).is_ok_and(|root| {
                !crate::applied::needs_inspection(
                    repo, &root, overlay, &listed, &expected, &checkouts,
                )
            });
        if skip {
            // Not applied, so only worth inspecting if an applied overlay uses it.
            deferred.push((index, overlay));
            continue;
        }
        candidates.push((
            index,
            inspect_candidate(repo, opts, overlay, &report.config, &mut cache),
        ));
    }
    let dependencies_of = |wanted: &dyn Fn(&Candidate) -> bool| -> BTreeSet<String> {
        candidates
            .iter()
            .filter(|(_, candidate)| wanted(candidate))
            .flat_map(|(_, candidate)| candidate.dependencies.iter().cloned())
            .collect()
    };
    let needed = dependencies_of(&|candidate| candidate.deployed);
    // What an expected overlay uses is not required while that overlay is not applied, but
    // a conflict or an error in it would still stop the apply.
    let awaited = dependencies_of(&|candidate| expected.contains(&candidate.name));
    for (index, overlay) in deferred {
        if needed.contains(&overlay.name) || awaited.contains(&overlay.name) {
            candidates.push((
                index,
                inspect_candidate(repo, opts, overlay, &report.config, &mut cache),
            ));
        }
    }
    candidates.sort_by_key(|(index, _)| *index);
    let candidates: Vec<_> = candidates
        .into_iter()
        .map(|(_, candidate)| candidate)
        .collect();

    if opts.refresh {
        let mut applied = Vec::new();
        for candidate in candidates.iter().filter(|candidate| candidate.deployed) {
            // The witness only lets later runs notice a removed deployment cheaply;
            // an overlay whose tree cannot be built is still listed without one.
            let witness = overlays
                .iter()
                .find(|overlay| overlay.name == candidate.name)
                .and_then(|overlay| {
                    build_own_tree(repo, &opts.overlay_root(overlay).ok()?, overlay)
                })
                .and_then(|tree| crate::applied::witness(&tree, &candidate.name));
            applied.push((candidate.name.clone(), witness));
        }
        match crate::applied::replace(repo, &opts.root, applied).await {
            Ok(difference) => report.refreshed = Some(difference),
            Err(error) => report.xdg_state.push(Finding::error(format!(
                "failed to refresh the applied overlays list: {error:#}"
            ))),
        }
    }

    for candidate in candidates {
        let required = candidate.deployed || needed.contains(&candidate.name);
        let missing = !required && expected.contains(&candidate.name);
        // Only used by an expected overlay: its missing files are part of that one's error.
        let waiting = !required && !missing && awaited.contains(&candidate.name);
        if !required && !missing && !waiting {
            continue;
        }
        let mut errors = candidate.static_errors;
        let mut warnings = candidate.static_warnings;
        for (key, severity) in candidate.issues {
            // An overlay that should be applied is reported once as such; its
            // per-file missing warnings would only repeat that. Conflicts stay.
            if (missing || waiting) && severity == Severity::Warning {
                continue;
            }
            match severity {
                Severity::Error => errors += 1,
                _ => warnings += 1,
            }
            report.runtime_issues.insert(key, severity);
        }
        if missing {
            errors += 1;
            report
                .runtime_issues
                .insert(format!("not-applied:{}", candidate.name), Severity::Error);
        }
        if waiting && errors == 0 && warnings == 0 {
            continue;
        }
        report.overlay_health.push(OverlayHealth {
            name: candidate.name,
            errors,
            warnings,
        });
    }
    // Lint covers every overlay, including those left out above and invalid descriptors
    // that tolerant discovery omits. Each of them counts toward the totals, so each needs
    // a row naming it.
    let mut summarized: BTreeSet<String> = report
        .overlay_health
        .iter()
        .map(|health| health.name.clone())
        .collect();
    for diagnostic in &report.config.diagnostics {
        if summarized.insert(diagnostic.overlay.clone()) {
            let findings: Vec<_> = report
                .config
                .diagnostics
                .iter()
                .filter(|item| item.overlay == diagnostic.overlay)
                .collect();
            let errors = findings
                .iter()
                .filter(|item| item.severity == lint::Severity::Error)
                .count();
            report.overlay_health.push(OverlayHealth {
                name: diagnostic.overlay.clone(),
                errors,
                warnings: findings.len() - errors,
            });
        }
    }

    // Stale XDG state bookkeeping.
    report
        .xdg_state
        .extend(checks::xdg_state_findings(repo).await?);

    Ok(report)
}

/// Inspect one overlay and keep its findings back until doctor knows whether to
/// report them.
fn inspect_candidate(
    repo: &Repository,
    opts: &Options,
    overlay: &Overlay,
    config: &LintResult,
    cache: &mut InspectionCache,
) -> Candidate {
    let dependencies = crate::status::overlay::dependency_names(repo, overlay);
    let lint_explains_failure = config.diagnostics.iter().any(|diagnostic| {
        diagnostic.severity == lint::Severity::Error && dependencies.contains(&diagnostic.overlay)
    });
    let snapshot = opts.overlay_root(overlay).and_then(|root| {
        OverlayReport::inspect_mode(
            repo,
            &root,
            overlay,
            opts.no_uses,
            cache,
            crate::status::overlay::InspectionMode::Health,
        )
    });
    // An overlay whose state cannot be read is kept: hiding it would hide the failure.
    let mut deployed = true;
    let runtime = match snapshot {
        Ok(snapshot) => {
            if let Ok(health) = &snapshot.health {
                deployed = is_deployed(health, &overlay.name);
            }
            snapshot
                .health
                .map(|health| own_issues(health.health_issues(), &overlay.name))
        }
        Err(error) => Err(error),
    };
    // Only the overlay's own findings: a broken dependency is reported on its own row,
    // because there is nothing to fix in the overlay that uses it.
    let static_findings: Vec<_> = config
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.overlay == overlay.name)
        .collect();
    let static_errors = static_findings
        .iter()
        .filter(|item| item.severity == lint::Severity::Error)
        .count();
    let static_warnings = static_findings.len() - static_errors;
    let issues = match runtime {
        Ok(issues) => issues
            .into_iter()
            .map(|(key, severity)| {
                let severity = match severity {
                    RuntimeSeverity::Warning => Severity::Warning,
                    RuntimeSeverity::Error => Severity::Error,
                };
                (key, severity)
            })
            .collect(),
        Err(_) if lint_explains_failure => Vec::new(), // Preserve lint's original cause and consumer warnings.
        Err(_) => vec![(format!("inspection:{}", overlay.name), Severity::Error)],
    };
    Candidate {
        name: overlay.name.clone(),
        dependencies,
        deployed,
        static_errors,
        static_warnings,
        issues,
    }
}

/// Keep the issues that belong to `overlay`. Issues from the overlays it uses are
/// dropped so that they are reported only against their own overlay. An issue with
/// no owner cannot be placed elsewhere, so it stays with the inspected overlay.
fn own_issues(
    issues: Vec<(String, RuntimeSeverity, Option<String>)>,
    overlay: &str,
) -> Vec<(String, RuntimeSeverity)> {
    issues
        .into_iter()
        .filter(|(_, _, owner)| owner.as_deref().is_none_or(|owner| owner == overlay))
        .map(|(key, severity, _)| (key, severity))
        .collect()
}

/// The overlay's own entries, for choosing a witness. `None` when they cannot be
/// built: lint and the inspection already report that failure.
fn build_own_tree(repo: &Repository, root: &Path, overlay: &Overlay) -> Option<DesiredTree> {
    let ctx = Context::builder()
        .read_only(true)
        .root(root.to_path_buf())
        .repository(repo.clone())
        .overlay(overlay.clone())
        .no_uses(true)
        .build();
    let ctx = ctx.resolve_data().ok()?;
    let target = overlay.resolve_target(&ctx).ok()?;
    let ctx = ctx.with_resolved_overlay(overlay.name.clone(), target.to_string_lossy().to_string());
    DesiredTree::build_own_reporting(&ctx, overlay).ok()
}

/// One overlay's findings, held back until doctor knows whether to report them.
struct Candidate {
    name: String,
    /// The overlay and everything it uses, directly or not.
    dependencies: BTreeSet<String>,
    deployed: bool,
    static_errors: usize,
    static_warnings: usize,
    issues: Vec<(String, Severity)>,
}

/// Whether any entry shows the overlay was put on the target. A missing entry
/// shows nothing, and a conflict is a foreign file in the way, not a deployment.
/// Plain directory scaffolds are ignored: they are often shared, such as the home
/// directory, so they exist whether or not the overlay was applied. An overlay with
/// nothing else has nothing to be missing, so it counts as deployed.
///
/// Only the overlay's own entries are judged: the entries of overlays it uses can be
/// applied because something else applied them. An overlay that declares nothing of
/// its own is judged by the entries it brings in.
///
/// A malformed exclude block counts too, applied or not: it is over's own
/// corruption, it does not heal on apply, and `--fix` exists to repair it.
fn is_deployed(report: &crate::status::Report, overlay: &str) -> bool {
    use crate::desired::MaterializationIntent;
    use crate::status::configuration::Kind;
    use crate::status::{Reason, Status};
    if report
        .git_configuration()
        .iter()
        .any(|issue| issue.kind == Kind::Malformed)
    {
        return true;
    }
    let candidates: Vec<_> = report
        .entries()
        .iter()
        .zip(&report.reasons)
        .filter(|(entry, _)| !matches!(entry.entry.intent, MaterializationIntent::Directory))
        .collect();
    let own: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|(entry, _)| entry.entry.provenance.overlay() == overlay)
        .collect();
    let judged = if own.is_empty() { candidates } else { own };
    judged.is_empty()
        || judged.into_iter().any(|(entry, reason)| {
            // A checkout destination that exists without a record is the shared target
            // directory, reported as broken only because setup never ran.
            !matches!(reason, Some(Reason::MissingCheckoutSetup))
                && !matches!(entry.status, Status::Missing | Status::Conflict)
        })
}

/// Overlays that something says should be applied: the configured host overlay and
/// every overlay a virtual checkout record of this collection names. Doctor reports
/// a failure to read either as its own finding, so here it only means "none".
pub(crate) async fn expected_overlays(repo: &Repository, root: &Path) -> BTreeSet<String> {
    let mut names = checks::recorded_overlays(repo).await.unwrap_or_default();
    let ctx = Context::builder()
        .read_only(true)
        .repository(repo.clone())
        .root(root.to_path_buf())
        .build();
    if let Ok(Some(host)) = repo.host_overlay(&ctx) {
        names.insert(host.name);
    }
    names
}

/// Build `overlay`'s [`crate::desired::DesiredTree`] against `root`,
/// exactly like `over status` does. `None` means
/// `overlay.target` failed to resolve (e.g. a broken template) — already
/// surfaced by `lint`'s own config diagnostics, so doctor's exclude pass
/// simply skips it rather than duplicating the error.
fn build_desired_tree(
    repo: &Repository,
    root: &Path,
    overlay: &Overlay,
    no_uses: bool,
) -> Result<Option<DesiredTree>> {
    let ctx = Context::builder()
        .root(root.to_path_buf())
        .repository(repo.clone())
        .overlay(overlay.clone())
        .no_uses(no_uses)
        .build();
    let ctx = ctx.resolve_data()?;
    let Ok(target) = overlay.resolve_target(&ctx) else {
        return Ok(None);
    };
    let ctx = ctx.with_resolved_overlay(overlay.name.clone(), target.to_string_lossy().to_string());
    Ok(Some(DesiredTree::build(&ctx, overlay)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(line: &str) -> Finding {
        Finding::ok(line)
    }
    fn warn(line: &str) -> Finding {
        Finding::warning(line)
    }
    fn err(line: &str) -> Finding {
        Finding::error(line)
    }

    #[test]
    fn issues_of_used_overlays_are_not_counted_for_the_overlay_using_them() {
        let issues = vec![
            ("own".to_string(), RuntimeSeverity::Error, Some("a".into())),
            (
                "dependency".to_string(),
                RuntimeSeverity::Warning,
                Some("b".into()),
            ),
            ("unowned".to_string(), RuntimeSeverity::Error, None),
        ];
        let kept: Vec<_> = own_issues(issues, "a")
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(kept, ["own", "unowned"]);
    }

    #[test]
    fn finding_needs_attention_is_false_only_for_ok() {
        assert!(!ok("fine").needs_attention());
        assert!(warn("hmm").needs_attention());
        assert!(err("boom").needs_attention());
    }

    #[test]
    fn report_counts_errors_and_warnings_across_every_section() {
        let report = Report {
            context: vec![],
            environment: vec![ok("git found"), err("state dir not writable")],
            config: LintResult {
                diagnostics: vec![lint::Diagnostic::warning("demo", "redundant exclude")],
            },
            overlay_health: vec![OverlayHealth {
                name: "demo".into(),
                errors: 0,
                warnings: 2,
            }],
            runtime_issues: BTreeMap::from([
                ("one".into(), Severity::Warning),
                ("two".into(), Severity::Warning),
            ]),
            xdg_state: vec![err("corrupt state file")],
            fixed: vec![],
            refreshed: None,
        };
        assert_eq!(report.error_count(), 2);
        assert_eq!(report.warning_count(), 3);
        assert!(report.has_errors());
    }

    #[test]
    fn report_without_errors_has_errors_is_false() {
        let report = Report {
            environment: vec![ok("git found")],
            config: LintResult {
                diagnostics: vec![lint::Diagnostic::warning("demo", "redundant exclude")],
            },
            ..Default::default()
        };
        assert!(!report.has_errors());
    }

    #[test]
    fn lint_severity_converts_to_doctor_severity() {
        assert_eq!(Severity::from(lint::Severity::Error), Severity::Error);
        assert_eq!(Severity::from(lint::Severity::Warning), Severity::Warning);
    }
}
