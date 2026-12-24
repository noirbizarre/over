use std::collections::HashMap;
use std::env::consts::{ARCH, OS};
use std::{path::PathBuf, sync::Arc};

use gethostname::gethostname;
use indicatif::{MultiProgress, ProgressBar};
use serde::{Serialize, ser::SerializeStruct};

use crate::overlays::{DataMap, Overlay, Repository};
use crate::utils;

/// Machine facts exposed to templates as `{{ machine.* }}` (OS, arch,
/// hostname, username, Linux distro), enabling conditional overlay behavior
/// per machine.
#[derive(Debug, Clone)]
pub struct MachineInfo {
    pub os: String,
    pub arch: String,
    pub hostname: String,
    pub username: String,
    /// Distribution ID, suitable for conditional configuration (for example, `ubuntu`).
    pub distro: Option<String>,
    /// Human-readable distribution name (for example, `Ubuntu`).
    pub distro_name: Option<String>,
}

impl Serialize for MachineInfo {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut machine = serializer.serialize_struct("MachineInfo", 7)?;
        machine.serialize_field("os", &self.os)?;
        machine.serialize_field("arch", &self.arch)?;
        machine.serialize_field("hostname", &self.hostname)?;
        machine.serialize_field("username", &self.username)?;
        machine.serialize_field("distro", &self.distro)?;
        machine.serialize_field("distro_name", &self.distro_name)?;
        // Synthesize the deprecated alias so injected machine facts cannot make it disagree.
        machine.serialize_field("distro_id", &self.distro)?;
        machine.end()
    }
}

impl MachineInfo {
    /// Detect facts about the machine `over` is currently running on.
    pub fn detect() -> Self {
        Self {
            os: OS.to_string(),
            arch: ARCH.to_string(),
            hostname: gethostname().to_string_lossy().to_string(),
            username: detect_username(),
            distro: utils::detect_linux_distro_id(),
            distro_name: utils::detect_linux_distro_name(),
        }
    }
}

impl Default for MachineInfo {
    // `Context`/`ContextBuilder` derive `Default`, which requires every field
    // to implement it; there's no meaningful "empty" machine, so default
    // means "the real, detected machine".
    fn default() -> Self {
        Self::detect()
    }
}

/// Resolve current username from `USER` (Unix) / `USERNAME` (Windows),
/// falling back to "unknown" in sandboxes/containers where neither is set.
fn detect_username() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "unknown".to_string())
}

#[derive(Clone)]
pub(crate) struct PathInputs {
    // Keep capture errors so a later render cannot silently adopt a different cwd.
    cwd: Result<PathBuf, String>,
    pub home: Option<PathBuf>,
    // Shared: every derived context copies its path inputs, and the environment is the
    // largest part of them.
    pub environment: Arc<std::collections::BTreeMap<String, String>>,
}

impl std::fmt::Debug for PathInputs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Environment variables can include credentials, even before content rendering.
        f.debug_struct("PathInputs")
            .field("cwd", &self.cwd)
            .field("home", &self.home)
            .finish_non_exhaustive()
    }
}

impl Default for PathInputs {
    fn default() -> Self {
        Self {
            cwd: std::env::current_dir().map_err(|error| error.to_string()),
            home: dirs::home_dir(),
            environment: Arc::new(std::env::vars().collect()),
        }
    }
}

#[derive(Clone, Default, Serialize)]
pub struct Context {
    #[serde(skip)]
    pub(crate) data_prepared: bool,
    #[serde(skip)]
    pub(crate) rendering_prepared: bool,
    #[serde(skip)]
    pub(crate) resolved_dependencies: Arc<Vec<Overlay>>,
    /// Operational participants differ from metadata dependencies with --no-uses.
    #[serde(skip)]
    pub(crate) application_overlays: Arc<Vec<Overlay>>,
    #[serde(skip)]
    pub crypto: Arc<crate::secrets::CryptoService>,
    #[serde(skip)]
    pub target_fs: Arc<crate::target_fs::Session>,
    #[serde(skip)]
    pub read_only: bool,
    #[serde(skip)]
    pub(crate) privileged_inspection: bool,
    /// A read-only inspection belonging to a command which writes afterwards: the single
    /// privileged helper it may start must be able to serve those writes.
    #[serde(skip)]
    pub(crate) writes_follow: bool,
    /// Consume source inputs without repository writes or persistent deployment state.
    #[serde(skip)]
    pub source_read_only: bool,
    #[serde(skip)]
    pub(crate) defer_partials: bool,
    #[serde(skip)]
    pub(crate) path_inputs: PathInputs,

    #[serde(skip)]
    pub(crate) current_target: Option<PathBuf>,

    /// Run without applying changes
    pub dry_run: bool,

    /// Toggle debug traces,
    pub debug: bool,

    /// Toggle verbose output
    pub verbose: bool,

    /// Overwrite ordinary filesystem conflicts, not protected checkouts.
    pub force: bool,

    /// Explicitly authorize loss of an owned real checkout's local data/history.
    pub discard_checkout: bool,

    /// Disable interactive prompts (fail on conflict)
    pub no_prompt: bool,

    /// Skip operational overlay composition, retaining dependency metadata.
    pub no_uses: bool,

    /// Run root install phases around deployment and the existing overlay lifecycle.
    pub install: bool,

    /// Target root (~)
    pub root: PathBuf,

    pub repository: Repository,

    pub overlay: Option<Overlay>,

    /// Whether adding a directory may acquire unowned files in a shared checkout target: only
    /// a named or picked overlay may. A file named on the command line is always acquirable.
    pub acquire_checkout_paths: bool,

    /// Facts about the current machine, available to all templates.
    pub machine: MachineInfo,

    /// The current overlay's local metadata, never inherited or graph-merged.
    #[serde(skip)]
    pub data: DataMap,

    /// Current local host defaults with configured-host overrides applied.
    #[serde(skip)]
    pub host: DataMap,

    #[serde(skip)]
    pub(crate) host_overrides: Arc<DataMap>,

    #[serde(skip)]
    pub progress: Option<Progress>,

    /// Shared terminal UI survives context copies alongside legacy bar handles.
    #[serde(skip)]
    pub ui_progress: crate::ui::progress::Progress,

    #[serde(skip)]
    pub resolved_overlays: Arc<HashMap<String, String>>,
}

impl std::fmt::Debug for Context {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Overlay descriptors and effective data may carry locally resolved private values.
        f.debug_struct("Context")
            .field("root", &self.root)
            .field("dry_run", &self.dry_run)
            .finish_non_exhaustive()
    }
}

// Store the current progress bar
#[derive(Debug, Clone)]
pub enum Progress {
    Progress(ProgressBar),
    MultiProgress(MultiProgress),
}

impl Progress {
    pub fn try_progress(&self) -> Option<&ProgressBar> {
        match self {
            Progress::Progress(p) => Some(p),
            _ => None,
        }
    }

    pub fn try_multiprogress(&self) -> Option<&MultiProgress> {
        match self {
            Progress::MultiProgress(p) => Some(p),
            _ => None,
        }
    }
}

/// Builder for [`Context`], avoiding long positional argument lists.
///
/// All boolean flags default to `false`, other fields to their `Default`.
/// Use the setter methods to configure, then call [`build()`](ContextBuilder::build)
/// to get an `Arc<Context>`.
#[derive(Default)]
pub struct ContextBuilder {
    source_read_only: bool,
    read_only: bool,
    privileged_inspection: bool,
    target_fs: Option<Arc<crate::target_fs::Session>>,
    acquire_checkout_paths: bool,
    path_inputs: PathInputs,
    dry_run: bool,
    debug: bool,
    verbose: bool,
    force: bool,
    discard_checkout: bool,
    no_prompt: bool,
    no_uses: bool,
    install: bool,
    root: PathBuf,
    repository: Repository,
    overlay: Option<Overlay>,
    machine: MachineInfo,
    data: DataMap,
    progress: Option<Progress>,
    ui_progress: Option<crate::ui::progress::Progress>,
    resolved_overlays: Arc<HashMap<String, String>>,
}

impl ContextBuilder {
    pub fn source_read_only(mut self, enabled: bool) -> Self {
        self.source_read_only = enabled;
        self
    }
    pub fn read_only(mut self, enabled: bool) -> Self {
        self.read_only = enabled;
        self
    }
    pub(crate) fn privileged_inspection(mut self, enabled: bool) -> Self {
        self.privileged_inspection = enabled;
        self
    }
    pub fn target_fs(mut self, session: Arc<crate::target_fs::Session>) -> Self {
        self.target_fs = Some(session);
        self
    }
    pub fn acquire_checkout_paths(mut self, enabled: bool) -> Self {
        self.acquire_checkout_paths = enabled;
        self
    }
    pub fn install(mut self, install: bool) -> Self {
        self.install = install;
        self
    }

    pub fn data(mut self, data: DataMap) -> Self {
        self.data = data;
        self
    }

    pub fn dry_run(mut self, v: bool) -> Self {
        self.dry_run = v;
        self
    }

    pub fn debug(mut self, v: bool) -> Self {
        self.debug = v;
        self
    }

    pub fn verbose(mut self, v: bool) -> Self {
        self.verbose = v;
        self
    }

    pub fn force(mut self, v: bool) -> Self {
        self.force = v;
        self
    }

    pub fn no_prompt(mut self, v: bool) -> Self {
        self.no_prompt = v;
        self
    }

    pub fn discard_checkout(mut self, v: bool) -> Self {
        self.discard_checkout = v;
        self
    }

    pub fn no_uses(mut self, v: bool) -> Self {
        self.no_uses = v;
        self
    }

    pub fn root(mut self, root: PathBuf) -> Self {
        self.root = root;
        self
    }

    pub fn repository(mut self, repository: Repository) -> Self {
        self.repository = repository;
        self
    }

    pub fn overlay(mut self, overlay: Overlay) -> Self {
        self.overlay = Some(overlay);
        self
    }

    pub fn machine(mut self, machine: MachineInfo) -> Self {
        self.machine = machine;
        self
    }

    pub fn progress(mut self, progress: Progress) -> Self {
        self.progress = Some(progress);
        self
    }

    /// Explicit sharing also works outside the CLI's process-scoped registration.
    pub fn ui_progress(mut self, progress: crate::ui::progress::Progress) -> Self {
        self.ui_progress = Some(progress);
        self
    }

    pub fn resolved_overlays(mut self, v: Arc<HashMap<String, String>>) -> Self {
        self.resolved_overlays = v;
        self
    }

    pub fn build(self) -> Arc<Context> {
        Arc::new(Context {
            data_prepared: false,
            rendering_prepared: false,
            resolved_dependencies: Arc::default(),
            application_overlays: Arc::default(),
            acquire_checkout_paths: self.acquire_checkout_paths,
            crypto: Arc::new(crate::secrets::CryptoService::default()),
            target_fs: self
                .target_fs
                .unwrap_or_else(crate::target_fs::Session::shared),
            read_only: self.read_only,
            privileged_inspection: self.privileged_inspection,
            writes_follow: false,
            source_read_only: self.source_read_only,
            defer_partials: false,
            path_inputs: self.path_inputs,
            current_target: None,
            dry_run: self.dry_run,
            debug: self.debug,
            verbose: self.verbose,
            force: self.force,
            discard_checkout: self.discard_checkout,
            no_prompt: self.no_prompt,
            no_uses: self.no_uses,
            install: self.install,
            root: self.root,
            repository: self.repository,
            overlay: self.overlay,
            machine: self.machine,
            data: self.data,
            host: DataMap::new(),
            host_overrides: Arc::default(),
            progress: self.progress,
            ui_progress: self
                .ui_progress
                .unwrap_or_else(crate::ui::progress::current),
            resolved_overlays: self.resolved_overlays,
        })
    }
}

impl Context {
    /// Anchor once to invocation cwd, never the cwd of a later template or hook.
    pub(crate) fn absolute_path(&self, path: &std::path::Path) -> anyhow::Result<PathBuf> {
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.path_inputs
                .cwd
                .as_ref()
                .map_err(|error| {
                    anyhow::anyhow!("could not capture invocation directory: {error}")
                })?
                .join(path)
        };
        crate::overlays::mapping::absolute(&absolute)
    }

    pub(crate) fn without_target(&self) -> Arc<Self> {
        Arc::new(Self {
            current_target: None,
            ..self.clone()
        })
    }

    pub(crate) fn with_target(&self, target: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            current_target: Some(target),
            ..self.clone()
        })
    }

    pub(crate) fn prepare_overlay(&self, overlay: &Overlay) -> anyhow::Result<Ctx> {
        let ctx = self.with_overlay(overlay.clone());
        let target = overlay.resolve_target(&ctx)?;
        Ok(ctx.with_target(target))
    }

    pub(crate) fn with_path_inputs(&self, original: &Self) -> Arc<Self> {
        Arc::new(Self {
            path_inputs: original.path_inputs.clone(),
            ..self.clone()
        })
    }

    /// Capture definitions once; each participant binds its own local scope.
    pub fn resolve_data(&self) -> anyhow::Result<Ctx> {
        if self.data_prepared {
            self.data_context()?;
            return Ok(Arc::new(self.clone()));
        }
        let selected = if let Some(overlay) = &self.overlay {
            Some(overlay.clone())
        } else {
            self.repository.host_overlay(self)?
        };
        self.resolve_data_many(selected.as_slice())
    }

    pub(crate) fn prepare_rendering(&self, selected: &Overlay) -> anyhow::Result<Ctx> {
        if self.rendering_prepared {
            let bound = self.with_overlay(selected.clone());
            bound.data_context()?;
            return Ok(bound);
        }
        self.prepare_rendering_many(std::slice::from_ref(selected))
    }

    pub(crate) fn prepare_rendering_many(&self, selected: &[Overlay]) -> anyhow::Result<Ctx> {
        if self.rendering_prepared {
            return Ok(Arc::new(self.clone()));
        }
        let mut prepared = Arc::new(Self {
            current_target: None,
            overlay: selected
                .first()
                .filter(|first| selected.iter().all(|overlay| overlay.name == first.name))
                .cloned(),
            ..self.clone()
        });
        if self.data_prepared {
            // Reusing a captured composition changes the view, never the loaded definitions.
            if let Some(selected) = &prepared.overlay {
                prepared = prepared.with_overlay(selected.clone());
            } else {
                prepared = Arc::new(Self {
                    data: DataMap::new(),
                    host: self.host_overrides.as_ref().clone(),
                    ..prepared.as_ref().clone()
                });
            }
        }
        if !self.repository.root.as_os_str().is_empty() {
            prepared = prepared.resolve_data_many(selected)?;
        }
        let overlays = if prepared.resolved_dependencies.is_empty() {
            Arc::new(selected.to_vec())
        } else {
            prepared.resolved_dependencies.clone()
        };
        {
            // Dependency-first order makes explicit .target references available to consumers.
            for overlay in overlays.iter() {
                let target = crate::overlays::mapping::resolve_path(
                    &overlay.target,
                    &overlay.target_origin,
                    &prepared.with_overlay(overlay.clone()),
                )?;
                prepared = prepared.with_resolved_overlay(
                    overlay.name.clone(),
                    target.to_string_lossy().into_owned(),
                );
            }
        }
        Ok(Arc::new(Self {
            rendering_prepared: true,
            ..prepared.as_ref().clone()
        }))
    }

    pub(crate) fn resolved_overlay(&self, name: &str) -> anyhow::Result<Overlay> {
        let name = crate::overlays::mapping::lexical(std::path::Path::new(name));
        let name = name
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("overlay path is not valid UTF-8"))?
            .replace('\\', "/");
        if let Some(overlay) = self
            .resolved_dependencies
            .iter()
            .find(|overlay| overlay.name == name)
        {
            return Ok(overlay.clone());
        }
        anyhow::ensure!(
            !self.data_prepared,
            "overlay '{name}' is not in the prepared dependency snapshot"
        );
        self.repository.get(&name)
    }

    /// Prepare a shared snapshot without inventing an identity for a composition.
    pub fn resolve_data_many(&self, overlays: &[Overlay]) -> anyhow::Result<Ctx> {
        if self.data_prepared {
            self.data_context()?;
            return Ok(Arc::new(self.clone()));
        }
        // Host overrides require only the host descriptor, never its dependency closure.
        let overrides = self
            .repository
            .host_overlay(self)?
            .map(|overlay| overlay.host)
            .unwrap_or_default();
        let (data, dependencies) = self.repository.resolve_inputs_many(self, overlays)?;
        let prepared = Arc::new(Self {
            data_prepared: true,
            resolved_dependencies: Arc::new(dependencies),
            current_target: None,
            overlay: overlays
                .first()
                .filter(|first| overlays.iter().all(|overlay| overlay.name == first.name))
                .cloned(),
            data,
            host: crate::overlays::data::merge_host(
                &overlays
                    .first()
                    .filter(|first| overlays.iter().all(|overlay| overlay.name == first.name))
                    .map(|overlay| overlay.host.clone())
                    .unwrap_or_default(),
                &overrides,
            ),
            host_overrides: Arc::new(overrides),
            ..self.clone()
        });
        // Validate all participant namespaces before any filesystem effects or deferred hooks.
        prepared.data_context()?;
        for overlay in prepared.resolved_dependencies.iter() {
            prepared.with_overlay(overlay.clone()).data_context()?;
        }
        Ok(prepared)
    }

    /// Create a new [`ContextBuilder`] with default values.
    pub fn builder() -> ContextBuilder {
        ContextBuilder::default()
    }

    pub fn with_overlay(&self, overlay: Overlay) -> Arc<Self> {
        // Captured definitions win over rereads; unknown identities fail at a fallible scope boundary.
        let overlay = self
            .resolved_dependencies
            .iter()
            .find(|loaded| loaded.name == overlay.name)
            .cloned()
            .unwrap_or(overlay);
        Arc::new(Self {
            // Dependencies must not inherit their consumer's destination.
            current_target: None,
            data: overlay.data.clone(),
            host: crate::overlays::data::merge_host(&overlay.host, &self.host_overrides),
            overlay: Some(overlay),
            ..self.clone()
        })
    }

    /// The same scope is serialized by the CLI and all template consumers.
    pub fn data_context(&self) -> anyhow::Result<crate::overlays::data::DataContext> {
        let overlays = if self.data_prepared {
            crate::overlays::data::namespace(
                self.overlay.as_ref(),
                &self.resolved_dependencies,
                &self.resolved_overlays,
            )?
        } else {
            DataMap::new()
        };
        Ok(crate::overlays::data::DataContext {
            data: self.data.clone(),
            host: self.host.clone(),
            overlays,
        })
    }

    pub fn with_progress(&self, progress: ProgressBar) -> Arc<Self> {
        Arc::new(Self {
            progress: Some(Progress::Progress(progress)),
            ..self.clone()
        })
    }

    pub fn with_multiprogress(&self, progress: MultiProgress) -> Arc<Self> {
        Arc::new(Self {
            progress: Some(Progress::MultiProgress(progress)),
            ..self.clone()
        })
    }

    pub fn try_progress(&self) -> Option<&ProgressBar> {
        self.progress.as_ref().and_then(|p| p.try_progress())
    }

    pub fn try_multiprogress(&self) -> Option<&MultiProgress> {
        self.progress.as_ref().and_then(|p| p.try_multiprogress())
    }

    pub fn with_resolved_overlay(&self, name: String, target: String) -> Arc<Self> {
        let mut map = (*self.resolved_overlays).clone();
        map.insert(name, target);
        Arc::new(Self {
            resolved_overlays: Arc::new(map),
            ..self.clone()
        })
    }
}

/// Shared handle to a [`Context`], cheap to clone (an `Arc` bump) and safe to
/// pass across `.await` points.
///
/// Parameter-shape convention across the codebase (all three are
/// intentional, not interchangeable by accident):
/// - `ctx: Ctx` (owned) — trait methods (`Action::execute`,
///   `Materializer::materialize`) and anything that must move the context
///   into a spawned/boxed future or store it past the call. Cheap to
///   produce at the call site via `ctx.clone()`.
/// - `ctx: &Ctx` — thin, non-owning wrappers that may need to clone once to
///   delegate into an owning callee (e.g. `Overlay::add_file` borrowing here
///   and cloning once before calling `actions::fs::add_file`).
/// - `ctx: &Context` — pure readers that only inspect fields (flags, `root`,
///   …) and never need `Arc` semantics; `&Ctx` derefs to `&Context` at call
///   sites, so this is the most permissive signature for such helpers.
pub type Ctx = Arc<Context>;

#[cfg(test)]
mod tests {
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use indicatif::{MultiProgress, ProgressBar};
    use rstest::rstest;

    use super::*;
    use crate::exec::templates::{TemplateContext, render_string};

    #[test]
    fn shared_paths_serialize_as_strings_and_home_is_independent_of_the_execution_root() {
        let td = assert_fs::TempDir::new().unwrap();
        let mut ctx = Context::builder()
            .repository(Repository::new(td.path().join("repository")))
            .root(td.path().join("deployment"))
            .build()
            .as_ref()
            .clone();
        ctx.path_inputs.home = Some(td.path().join("actual home ü"));
        let ctx = ctx.with_target(td.path().join("effective target"));
        let state = TemplateContext::new(&ctx).unwrap();
        let json = serde_json::to_value(&state).unwrap();
        for (field, expected) in [
            ("home", td.path().join("actual home ü")),
            ("over", td.path().join("repository")),
            ("target", td.path().join("effective target")),
        ] {
            assert_eq!(json["paths"][field], expected.to_str().unwrap());
            assert_eq!(
                render_string(&format!("{{{{ paths.{field} }}}}"), &state).unwrap(),
                expected.to_str().unwrap()
            );
        }
        for alias in ["home", "over_home", "target"] {
            assert!(json.get(alias).is_none());
        }
        assert_eq!(json["machine"]["os"], ctx.machine.os);
        assert_eq!(json["machine"]["arch"], ctx.machine.arch);
        assert_eq!(json["machine"]["hostname"], ctx.machine.hostname);
    }

    #[rstest]
    #[case("home")]
    #[case("over")]
    #[case("target")]
    fn unavailable_paths_are_undefined_and_unguarded_rendering_fails(#[case] field: &str) {
        let mut ctx = Context::default();
        ctx.path_inputs.home = None;
        let state = TemplateContext::new(&ctx).unwrap();
        assert_eq!(
            render_string(&format!("{{{{ paths.{field} is defined }}}}"), &state).unwrap(),
            "False"
        );
        assert!(render_string(&format!("{{{{ paths.{field} }}}}"), &state).is_err());
        assert_eq!(
            render_string(
                &format!("{{{{ paths.{field} | default('unavailable') }}}}"),
                &state
            )
            .unwrap(),
            "unavailable"
        );
    }

    #[test]
    fn bound_targets_survive_progress_copies_but_never_follow_an_overlay_switch() {
        let (td, overlay) = make_overlay();
        let ctx = Context::builder()
            .root(td.path().join("deployment"))
            .overlay(overlay.clone())
            .build();
        let prepared = ctx.prepare_overlay(&overlay).unwrap();
        let target = prepared.current_target.clone();
        assert_eq!(
            prepared.with_progress(ProgressBar::hidden()).current_target,
            target
        );
        assert_eq!(
            prepared
                .with_multiprogress(MultiProgress::new())
                .current_target,
            target
        );
        assert_eq!(
            prepared
                .with_resolved_overlay("other".into(), "/other".into())
                .current_target,
            target
        );
        assert!(prepared.with_overlay(overlay).current_target.is_none());
        assert!(prepared.without_target().current_target.is_none());
    }

    #[test]
    fn a_target_cannot_reference_itself_or_inherit_another_overlays_target() {
        let (td, mut overlay) = make_overlay();
        let ctx = Context::builder()
            .root(td.path().join("deployment"))
            .build()
            .with_target(td.path().join("stale"));
        overlay.target = "{{ paths.target }}".into();
        assert!(overlay.resolve_target(&ctx).is_err());
        overlay.target =
            "{{ paths.target if paths.target is defined else paths.over }}/destination".into();
        let ctx = Context {
            repository: Repository::new(td.path().to_path_buf()),
            ..ctx.as_ref().clone()
        };
        assert_eq!(
            overlay.resolve_target(&ctx).unwrap(),
            td.path().join("destination")
        );
    }

    #[test]
    fn captured_directory_failures_are_reported_instead_of_retried() {
        let mut ctx = Context::default();
        ctx.path_inputs.cwd = Err("injected capture failure".into());
        ctx.repository = Repository::new(PathBuf::from("relative"));
        assert!(
            TemplateContext::new(&ctx)
                .err()
                .unwrap()
                .to_string()
                .contains("injected capture failure")
        );
    }

    #[test]
    fn default_selection_shares_base_paths_without_resolving_a_target_or_recursing_into_data() {
        let (td, overlay) = make_overlay();
        td.child("over.toml").write_str(
            "host_overlay = \"{{ 'test-overlay' if paths.over is defined and paths.home is defined and paths.target is not defined else 'missing' }}\"\n"
        ).unwrap();
        let repo = Repository::new(td.path().to_path_buf());
        let ctx = Context::builder()
            .repository(repo.clone())
            .root(td.path().join("deployment"))
            .build()
            .with_target(td.path().join("stale"));
        assert_eq!(repo.host_overlay(&ctx).unwrap().unwrap().name, overlay.name);
        assert!(ctx.resolve_data().is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_fail_instead_of_identifying_a_different_destination() {
        use std::os::unix::ffi::OsStringExt;
        let mut ctx = Context::default();
        ctx.path_inputs.home = Some(PathBuf::from(std::ffi::OsString::from_vec(
            b"/home/\xff".to_vec(),
        )));
        assert!(TemplateContext::new(&ctx).is_err());
    }

    #[test]
    fn prepared_paths_remain_stable_after_the_process_changes_directory() {
        const CHILD: &str = "OVER_PATH_CONTEXT_CWD_TEST";
        if std::env::var_os(CHILD).is_some() {
            let invocation = std::env::current_dir().unwrap();
            std::fs::create_dir_all("repository/overlay").unwrap();
            std::fs::create_dir("elsewhere").unwrap();
            std::fs::write("repository/overlay/over.toml", "target = '~/dest'").unwrap();
            let repo = Repository::new(PathBuf::from("repository"));
            let overlay = Overlay::new(&repo, std::path::Path::new("repository/overlay")).unwrap();
            let ctx = Context::builder()
                .repository(repo)
                .root(PathBuf::from("deployment"))
                .overlay(overlay.clone())
                .build();
            // This branch runs alone in a child process, avoiding parallel-test cwd races.
            std::env::set_current_dir("elsewhere").unwrap();
            let rendered = crate::actions::symlink::render_symlink_target(
                "{{ paths.over }}|{{ paths.target }}",
                &ctx,
            )
            .unwrap();
            assert_eq!(
                rendered,
                format!(
                    "{}|{}",
                    invocation.join("repository").display(),
                    invocation.join("deployment").join("dest").display()
                )
            );
            let routing = overlay.resolve_mappings(&ctx).unwrap();
            assert_eq!(routing.base, invocation.join("deployment").join("dest"));
            return;
        }
        let td = assert_fs::TempDir::new().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "exec::context::tests::prepared_paths_remain_stable_after_the_process_changes_directory", "--nocapture"])
            .env(CHILD, "1").current_dir(td.path()).output().unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn checkout_disposal_authorization_survives_context_copies() {
        let ctx = super::Context::builder().discard_checkout(true).build();
        assert!(
            ctx.with_progress(indicatif::ProgressBar::hidden())
                .discard_checkout
        );
        assert!(
            ctx.with_multiprogress(indicatif::MultiProgress::new())
                .discard_checkout
        );
        assert!(
            ctx.with_resolved_overlay("ov".into(), "/target".into())
                .discard_checkout
        );
    }
    fn dummy_repo() -> Repository {
        #[cfg(unix)]
        let repo_path = PathBuf::from("/tmp/over-test-repo");
        #[cfg(windows)]
        let repo_path = PathBuf::from("C:\\over-test-repo");

        Repository::new(repo_path)
    }

    fn make_overlay() -> (TempDir, Overlay) {
        let td = TempDir::new().unwrap();
        let ov_dir = td.child("test-overlay");
        ov_dir.create_dir_all().unwrap();
        ov_dir
            .child("over.toml")
            .write_str("target = \"~\"")
            .unwrap();
        let repo = Repository::new(td.path().to_path_buf());
        let overlay = Overlay::new(&repo, ov_dir.path()).unwrap();
        (td, overlay)
    }

    #[test]
    fn builder_defaults_all_false() {
        let ctx = Context::builder().build();
        assert!(!ctx.dry_run);
        assert!(!ctx.debug);
        assert!(!ctx.verbose);
        assert!(!ctx.force);
        assert!(!ctx.no_prompt);
        assert_eq!(ctx.root, PathBuf::default());
        assert!(ctx.overlay.is_none());
        assert!(ctx.progress.is_none());
        // Default `machine` is the real detected machine, not an empty value.
        assert_eq!(ctx.machine.os, std::env::consts::OS);
        assert_eq!(ctx.machine.arch, std::env::consts::ARCH);
    }

    /// Every flag `Context::builder()` sets ends up exactly as requested,
    /// independent of which other flags are also set — whether all five are
    /// requested (mirrors the former `builder_sets_flags`) or only some
    /// (mirrors the former `builder_partial_flags`); unset flags must stay
    /// `false` rather than leaking a previous case's value.
    #[rstest]
    #[case(true, true, true, true, true)]
    #[case(true, false, true, false, false)]
    fn builder_sets_requested_flags(
        #[case] dry_run: bool,
        #[case] debug: bool,
        #[case] verbose: bool,
        #[case] force: bool,
        #[case] no_prompt: bool,
    ) {
        let ctx = Context::builder()
            .dry_run(dry_run)
            .debug(debug)
            .verbose(verbose)
            .force(force)
            .no_prompt(no_prompt)
            .build();

        assert_eq!(ctx.dry_run, dry_run);
        assert_eq!(ctx.debug, debug);
        assert_eq!(ctx.verbose, verbose);
        assert_eq!(ctx.force, force);
        assert_eq!(ctx.no_prompt, no_prompt);
    }

    #[test]
    fn builder_sets_root_and_repository() {
        #[cfg(unix)]
        let root_path = PathBuf::from("/home/test");
        #[cfg(windows)]
        let root_path = PathBuf::from("C:\\home\\test");

        let ctx = Context::builder()
            .root(root_path.clone())
            .repository(dummy_repo())
            .build();

        assert_eq!(ctx.root, root_path);
        assert_eq!(ctx.repository.root, dummy_repo().root);
    }

    #[test]
    fn with_overlay_preserves_other_fields() {
        #[cfg(unix)]
        let root_path = PathBuf::from("/home/test");
        #[cfg(windows)]
        let root_path = PathBuf::from("C:\\home\\test");

        let ctx = Context::builder()
            .dry_run(true)
            .verbose(true)
            .root(root_path.clone())
            .repository(dummy_repo())
            .build();

        let (_td, overlay) = make_overlay();
        let new_ctx = ctx.with_overlay(overlay);

        assert!(new_ctx.dry_run);
        assert!(new_ctx.verbose);
        assert_eq!(new_ctx.root, root_path);
        assert!(new_ctx.overlay.is_some());
        assert_eq!(new_ctx.machine.os, ctx.machine.os);
        // Original should be unchanged
        assert!(ctx.overlay.is_none());
    }

    #[test]
    fn with_progress_sets_progress_bar() {
        #[cfg(unix)]
        let root_path = PathBuf::from("/tmp");
        #[cfg(windows)]
        let root_path = PathBuf::from("C:\\tmp");

        let ctx = Context::builder()
            .root(root_path)
            .repository(dummy_repo())
            .build();
        let pb = ProgressBar::hidden();
        let new_ctx = ctx.with_progress(pb.clone());
        // Original context should remain without progress
        assert!(ctx.try_progress().is_none());
        // New context should have the progress bar
        let stored = new_ctx.try_progress().expect("progress bar present");
        assert_eq!(stored.position(), pb.position());
    }

    #[test]
    fn with_multiprogress_sets_multi() {
        #[cfg(unix)]
        let root_path = PathBuf::from("/tmp");
        #[cfg(windows)]
        let root_path = PathBuf::from("C:\\tmp");

        let ctx = Context::builder()
            .root(root_path)
            .repository(dummy_repo())
            .build();
        let mp = MultiProgress::new();
        let new_ctx = ctx.with_multiprogress(mp.clone());
        assert!(ctx.try_multiprogress().is_none());
        assert!(new_ctx.try_multiprogress().is_some());
    }

    #[test]
    fn with_resolved_overlay_adds_entry() {
        #[cfg(unix)]
        let root_path = PathBuf::from("/tmp");
        #[cfg(windows)]
        let root_path = PathBuf::from("C:\\tmp");

        let ctx = Context::builder()
            .root(root_path)
            .repository(dummy_repo())
            .build();

        let new_ctx = ctx.with_resolved_overlay("myoverlay".to_string(), "/target".to_string());
        assert_eq!(
            new_ctx.resolved_overlays.get("myoverlay"),
            Some(&"/target".to_string())
        );
        assert!(ctx.resolved_overlays.is_empty());
    }

    #[test]
    fn with_resolved_overlay_preserves_other_fields() {
        #[cfg(unix)]
        let root_path = PathBuf::from("/tmp");
        #[cfg(windows)]
        let root_path = PathBuf::from("C:\\tmp");

        let ctx = Context::builder()
            .dry_run(true)
            .debug(true)
            .verbose(true)
            .force(true)
            .no_prompt(true)
            .root(root_path.clone())
            .repository(dummy_repo())
            .build();

        let new_ctx = ctx.with_resolved_overlay("ov".to_string(), "/t".to_string());
        assert!(new_ctx.dry_run);
        assert!(new_ctx.debug);
        assert!(new_ctx.verbose);
        assert!(new_ctx.force);
        assert!(new_ctx.no_prompt);
        assert_eq!(new_ctx.root, root_path);
    }

    #[test]
    fn progress_try_progress_returns_some() {
        let pb = ProgressBar::hidden();
        let progress = Progress::Progress(pb.clone());
        assert!(progress.try_progress().is_some());
        assert!(progress.try_multiprogress().is_none());
    }

    #[test]
    fn progress_try_multiprogress_returns_some() {
        let mp = MultiProgress::new();
        let progress = Progress::MultiProgress(mp.clone());
        assert!(progress.try_multiprogress().is_some());
        assert!(progress.try_progress().is_none());
    }

    #[test]
    fn try_progress_without_progress_returns_none() {
        let ctx = Context::builder().build();
        assert!(ctx.try_progress().is_none());
        assert!(ctx.try_multiprogress().is_none());
    }

    #[test]
    fn builder_with_overlay() {
        let (_td, overlay) = make_overlay();
        let ctx = Context::builder()
            .repository(dummy_repo())
            .overlay(overlay.clone())
            .build();
        assert!(ctx.overlay.is_some());
        assert_eq!(ctx.overlay.as_ref().unwrap().name, overlay.name);
    }

    #[test]
    fn builder_with_progress() {
        let pb = ProgressBar::hidden();
        let ctx = Context::builder()
            .repository(dummy_repo())
            .progress(Progress::Progress(pb))
            .build();
        assert!(ctx.progress.is_some());
    }

    #[test]
    fn builder_with_resolved_overlays() {
        let mut map = HashMap::new();
        map.insert("ov".to_string(), "/target".to_string());
        let map = Arc::new(map);
        let ctx = Context::builder()
            .repository(dummy_repo())
            .resolved_overlays(map.clone())
            .build();
        assert_eq!(
            ctx.resolved_overlays.get("ov"),
            Some(&"/target".to_string())
        );
    }

    #[test]
    fn cloning_a_context_preserves_its_execution_root() {
        #[cfg(unix)]
        let root_path = PathBuf::from("/tmp");
        #[cfg(windows)]
        let root_path = PathBuf::from("C:\\tmp");

        let ctx = Context::builder()
            .dry_run(true)
            .root(root_path.clone())
            .repository(dummy_repo())
            .build();

        let cloned = ctx.as_ref().clone();
        assert!(cloned.dry_run);
        assert_eq!(cloned.root, root_path);
    }

    #[test]
    fn machine_info_detect_populates_os_and_arch() {
        let machine = MachineInfo::detect();
        assert_eq!(machine.os, std::env::consts::OS);
        assert_eq!(machine.arch, std::env::consts::ARCH);
        assert_eq!(machine.distro, utils::detect_linux_distro_id());
        assert_eq!(machine.distro_name, utils::detect_linux_distro_name());
    }

    #[test]
    fn builder_with_machine_override() {
        let machine = MachineInfo {
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
            hostname: "test-host".to_string(),
            username: "tester".to_string(),
            distro: None,
            distro_name: None,
        };
        let ctx = Context::builder()
            .repository(dummy_repo())
            .machine(machine)
            .build();
        assert_eq!(ctx.machine.os, "macos");
        assert_eq!(ctx.machine.hostname, "test-host");
    }
}
