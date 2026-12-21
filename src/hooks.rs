//! Explicit lifecycle commands, dispatched only by mutating operations.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use anyhow::{Result, bail};
use serde::{Deserialize, Deserializer, Serialize};
use tokio::process::Command;

pub mod builtin;
use builtin::{Builtin, BuiltinHookDefinition, NativeCommand};

/// Preserve the shorthand on serialization without exposing executable values in Debug.
#[derive(Clone, Serialize)]
#[serde(untagged)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Hook {
    #[cfg_attr(
        feature = "schema",
        schemars(with = "crate::overlays::json_schema::HookCommand")
    )]
    Command(String),
    Structured(HookDefinition),
    Builtin(BuiltinHookDefinition),
}

#[derive(Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(deny_unknown_fields))]
pub struct HookDefinition {
    #[cfg_attr(feature = "schema", schemars(default))]
    pub sudo: bool,
    #[cfg_attr(
        feature = "schema",
        schemars(with = "crate::overlays::json_schema::HookCommand")
    )]
    pub command: String,
    #[cfg_attr(
        feature = "schema",
        schemars(default, schema_with = "crate::overlays::json_schema::hook_env")
    )]
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(default, with = "String", extend("pattern" = r"^[^\u0000]*$")))]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(default, with = "String", extend("pattern" = r"^[^\u0000]*$")))]
    pub when: Option<String>,
}

impl fmt::Debug for Hook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Hook { .. }")
    }
}

// These names describe authoritative lifecycle state, not user-provided environment.
pub(crate) const RESERVED_ENV: &[&str] = &[
    "OVER_HOOK_ACTIVE",
    "OVER_HOOK_EVENT",
    "OVER_REPOSITORY_ROOT",
    "OVER_TARGET_ROOT",
    "OVER_OVERLAY_NAME",
    "OVER_OVERLAY_ROOT",
    "OVER_OVERLAY_TARGET",
];

fn valid_command(command: &str) -> Result<()> {
    if command.trim().is_empty() || command.contains('\0') {
        bail!("hook command must be nonempty and contain no NUL bytes");
    }
    Ok(())
}

impl Hook {
    fn from_value(value: serde_json::Value) -> Result<Self> {
        if let serde_json::Value::String(command) = value {
            valid_command(&command)?;
            return Ok(Self::Command(command));
        }
        let serde_json::Value::Object(mut fields) = value else {
            bail!("hook entry must be a string or an object");
        };
        if fields.contains_key("command") && fields.contains_key("builtin") {
            bail!("hook object must not combine command and builtin");
        }
        let is_builtin = fields.contains_key("builtin");
        let command = if is_builtin {
            None
        } else {
            let Some(serde_json::Value::String(command)) = fields.remove("command") else {
                bail!("hook object requires a command string or builtin");
            };
            valid_command(&command)?;
            Some(command)
        };
        let mut optional_string = |key| -> Result<Option<String>> {
            match fields.remove(key) {
                None => Ok(None),
                Some(serde_json::Value::String(value)) if !value.contains('\0') => Ok(Some(value)),
                _ => bail!("hook {key} must be a string without NUL bytes"),
            }
        };
        let cwd = optional_string("cwd")?;
        let when = optional_string("when")?;
        let sudo = match fields.remove("sudo") {
            None => None,
            Some(serde_json::Value::Bool(value)) => Some(value),
            _ => bail!("hook sudo must be a boolean"),
        };
        let mut env = BTreeMap::new();
        if let Some(value) = fields.remove("env") {
            let serde_json::Value::Object(values) = value else {
                bail!("hook env must be a mapping of names to strings");
            };
            for (key, value) in values {
                if key.is_empty()
                    || key.contains(['=', '\0'])
                    // Windows environment names are case-insensitive, including recursion guards.
                    || RESERVED_ENV.iter().any(|reserved| key.eq_ignore_ascii_case(reserved))
                {
                    bail!("hook env name is invalid or reserved for lifecycle context");
                }
                let serde_json::Value::String(value) = value else {
                    bail!("hook env values must be strings");
                };
                if value.contains('\0') {
                    bail!("hook env values must not contain NUL bytes");
                }
                env.insert(key, value);
            }
        }
        if is_builtin {
            // Serde errors can quote authored values, including secrets in malformed lists.
            let backend =
                if fields.get("builtin").and_then(serde_json::Value::as_str) == Some("flatpak") {
                    builtin::flatpak::parse(&fields)?
                } else {
                    serde_json::from_value::<Builtin>(fields.into()).map_err(|_| {
                        anyhow::anyhow!("invalid builtin name, package lists or options")
                    })?
                };
            return Ok(Self::Builtin(BuiltinHookDefinition {
                backend,
                sudo,
                env,
                cwd,
                when,
            }));
        }
        // Descriptor inspection reports extras with source context before deserialization.
        Ok(Self::Structured(HookDefinition {
            sudo: sudo.unwrap_or(false),
            command: command.expect("custom hook command was validated"),
            env,
            cwd,
            when,
        }))
    }
}

/// Commands are deliberately hidden from Debug: overlays appear in debug traces.
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(default, deny_unknown_fields))]
pub struct Hooks {
    pub install: Vec<Hook>,
    pub post_install: Vec<Hook>,
    pub post_clone: Vec<Hook>,
    pub post_init: Vec<Hook>,
    pub post_apply: Vec<Hook>,
    pub pre_sync: Vec<Hook>,
    pub post_sync: Vec<Hook>,
}

impl fmt::Debug for Hooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hooks")
            .field("install", &self.install.len())
            .field("post_install", &self.post_install.len())
            .field("post_clone", &self.post_clone.len())
            .field("post_init", &self.post_init.len())
            .field("post_apply", &self.post_apply.len())
            .field("pre_sync", &self.pre_sync.len())
            .field("post_sync", &self.post_sync.len())
            .finish()
    }
}

impl<'de> Deserialize<'de> for Hooks {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Value-based validation avoids serde errors quoting secret-bearing values.
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(serde::de::Error::custom)
    }
}

impl Hooks {
    fn from_value(value: serde_json::Value) -> Result<Self> {
        let serde_json::Value::Object(events) = value else {
            bail!("hooks must be a mapping of lifecycle names to command lists");
        };
        let mut hooks = Self::default();
        for (event, commands) in events {
            let destination = match event.as_str() {
                "install" => &mut hooks.install,
                "post-install" => &mut hooks.post_install,
                "post-clone" => &mut hooks.post_clone,
                "post-init" => &mut hooks.post_init,
                "post-apply" => &mut hooks.post_apply,
                "pre-sync" => &mut hooks.pre_sync,
                "post-sync" => &mut hooks.post_sync,
                // Unknown events are ignored wholesale, including unrecognized payload shapes.
                _ => continue,
            };
            let serde_json::Value::Array(commands) = commands else {
                bail!("hook commands must be a list of strings or objects");
            };
            for (index, command) in commands.into_iter().enumerate() {
                // Serde only displays the outer error, so retain our value-free validation reason.
                destination.push(Hook::from_value(command).map_err(|error| {
                    anyhow::anyhow!("invalid {event} hook #{}: {error}", index + 1)
                })?);
            }
        }
        Ok(hooks)
    }

    pub fn is_empty(&self) -> bool {
        self.install.is_empty()
            && self.post_install.is_empty()
            && self.post_clone.is_empty()
            && self.post_init.is_empty()
            && self.post_apply.is_empty()
            && self.pre_sync.is_empty()
            && self.post_sync.is_empty()
    }

    fn commands(&self, event: Event) -> &[Hook] {
        match event {
            Event::Install => &self.install,
            Event::PostInstall => &self.post_install,
            Event::PostClone => &self.post_clone,
            Event::PostInit => &self.post_init,
            Event::PostApply => &self.post_apply,
            Event::PreSync => &self.pre_sync,
            Event::PostSync => &self.post_sync,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Event {
    Install,
    PostInstall,
    PostClone,
    PostInit,
    PostApply,
    PreSync,
    PostSync,
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Install => "install",
            Self::PostInstall => "post-install",
            Self::PostClone => "post-clone",
            Self::PostInit => "post-init",
            Self::PostApply => "post-apply",
            Self::PreSync => "pre-sync",
            Self::PostSync => "post-sync",
        })
    }
}

/// Child context is explicit so init never needs to discover an overlay.
pub struct HookContext<'a> {
    pub templates: crate::exec::Ctx,
    pub repository: &'a Path,
    pub cwd: &'a Path,
    pub scope: &'a str,
    pub overlay: Option<(&'a str, &'a Path, &'a Path)>,
    pub target_root: Option<&'a Path>,
}

#[derive(Debug)]
pub struct HookFailure {
    event: Event,
    scope: String,
    index: usize,
    pub status: ExitStatus,
}

impl fmt::Display for HookFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} hook #{} in {} failed ({}); completed filesystem changes are preserved; ",
            self.event, self.index, self.scope, self.status
        )?;
        f.write_str(recovery(self.event))
    }
}

impl std::error::Error for HookFailure {}

/// One recovery text per event, so a hook failure and a hook preparation failure never disagree.
fn recovery(event: Event) -> &'static str {
    match event {
        // A retry sees an existing checkout and cannot dispatch post-clone again.
        Event::PostClone => {
            "recover this hook manually in the preserved repository, then rerun init (post-init only)"
        }
        // Sync stops at the failure, so a user must know the remote steps did not happen.
        Event::PreSync | Event::PostSync => {
            "fix the hook and rerun sync; the source pull and push steps after this hook were skipped"
        }
        _ => "fix the hook and retry the operation",
    }
}

pub fn nested() -> bool {
    std::env::var_os("OVER_HOOK_ACTIVE").is_some()
}

// Rendered fields may contain secrets and must never acquire a value-bearing Debug.
struct PreparedHook {
    sudo: bool,
    commands: Vec<PreparedCommand>,
    cwd: PathBuf,
    overrides: BTreeMap<String, String>,
}

enum PreparedCommand {
    Shell(String),
    Native(NativeCommand),
}

fn template_failure_reason(error: &minijinja::Error) -> String {
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        // Only our closed, value-free taxonomy is safe to preserve from this chain.
        if let Some(reason) = cause.downcast_ref::<crate::secrets::ResolutionError>() {
            return reason.to_string();
        }
        source = cause.source();
    }
    format!(
        "template failed ({:?}); check syntax, variables, functions and secret UTF-8 encoding",
        error.kind()
    )
}

fn hook_failure(
    event: Event,
    index: usize,
    scope: &str,
    field: &str,
    reason: &str,
) -> anyhow::Error {
    let recovery = recovery(event);
    anyhow::anyhow!(
        "{event} hook #{} in {scope}: {field}: {reason}; completed filesystem changes are preserved; {recovery}",
        index + 1
    )
}

fn prepare(
    hook: &Hook,
    event: Event,
    index: usize,
    context: &HookContext<'_>,
) -> Result<Option<PreparedHook>> {
    // Subprocess locations and template paths share the same invocation anchor.
    let absolute = |path: &Path| context.templates.absolute_path(path);
    // Drop underlying errors: the UI prints entire chains, including template source.
    let failure =
        |field: &str, reason: &str| hook_failure(event, index, context.scope, field, reason);
    let state = crate::exec::templates::TemplateContext::new(&context.templates)
        .map_err(|_| failure("context", "could not resolve shared filesystem paths"))?;
    let mut environment = crate::exec::templates::create_env();
    use crate::secrets::{NativeProvider, SecretResolver};
    // Construction must not inspect the store or unlock a skipped hook's secrets.
    let repository = if context.templates.repository.root.as_os_str().is_empty() {
        PathBuf::new()
    } else {
        absolute(&context.templates.repository.root)
            .map_err(|_| failure("context", "could not resolve secret repository"))?
    };
    let resolver = SecretResolver::new(std::sync::Arc::new(
        NativeProvider::new(
            repository,
            context.templates.crypto.clone(),
            !context.templates.no_prompt,
        )
        .read_only(context.templates.source_read_only),
    ));
    crate::exec::templates::register_secrets(&mut environment, resolver);
    let (when, env, directory, sudo) = match hook {
        Hook::Command(_) => (None, None, None, false),
        Hook::Structured(definition) => (
            definition.when.as_deref(),
            Some(&definition.env),
            definition.cwd.as_deref(),
            definition.sudo,
        ),
        Hook::Builtin(definition) => (
            definition.when.as_deref(),
            Some(&definition.env),
            definition.cwd.as_deref(),
            definition.sudo.unwrap_or_else(|| definition.backend.sudo()),
        ),
    };
    if let Some(expression) = when {
        let value = environment
            .compile_expression(expression)
            .and_then(|expression| expression.eval(minijinja::value::Serde(&state)))
            .map_err(|error| failure("when", &template_failure_reason(&error)))?;
        let run = match value.kind() {
            minijinja::value::ValueKind::Bool => value.is_true(),
            minijinja::value::ValueKind::None => false,
            minijinja::value::ValueKind::String => !value.as_str().unwrap_or_default().is_empty(),
            _ => return Err(failure("when", "expected a boolean, none or string result")),
        };
        if !run {
            return Ok(None);
        }
    }
    let render = |source: &str, field: &str| -> Result<String> {
        let value = environment
            .render_str(source, minijinja::value::Serde(&state))
            .map_err(|error| failure(field, &template_failure_reason(&error)))?;
        if value.contains('\0') {
            return Err(failure(field, "rendered value contains a NUL byte"));
        }
        Ok(value)
    };
    let commands = match hook {
        Hook::Builtin(definition) => {
            if !definition.backend.supports(std::env::consts::OS) {
                return Ok(None);
            }
            let commands = definition
                .backend
                .plan(&environment, &state)
                // The planner and typed resolver expose only trusted field labels and value-free reasons.
                .map_err(|error| failure("builtin", &error.to_string()))?;
            if commands.is_empty() {
                return Ok(None);
            }
            if sudo && !cfg!(unix) {
                return Err(failure("sudo", "elevated hooks require Unix"));
            }
            commands.into_iter().map(PreparedCommand::Native).collect()
        }
        Hook::Command(command) | Hook::Structured(HookDefinition { command, .. }) => {
            let script = render(command, "command")?;
            valid_command(&script)
                .map_err(|_| failure("command", "rendered command must be nonempty"))?;
            vec![PreparedCommand::Shell(script)]
        }
    };
    let mut cwd = absolute(context.cwd)?;
    let mut overrides = BTreeMap::new();
    if let Some(env) = env {
        for (key, value) in env {
            overrides.insert(key.clone(), render(value, "env")?);
        }
        if let Some(source) = directory {
            let rendered = render(source, "cwd")?;
            if rendered.is_empty() {
                return Err(failure("cwd", "rendered directory must be nonempty"));
            }
            cwd = absolute(context.repository)?.join(rendered);
            if !sudo {
                let metadata = fs::metadata(&cwd).map_err(|error| {
                    failure(
                        "cwd",
                        &format!("cannot inspect directory ({:?})", error.kind()),
                    )
                })?;
                if !metadata.is_dir() {
                    return Err(failure("cwd", "resolved path is not a directory"));
                }
            }
        }
    }
    Ok(Some(PreparedHook {
        sudo,
        commands,
        cwd,
        overrides,
    }))
}

pub async fn run(hooks: &Hooks, event: Event, context: HookContext<'_>) -> Result<()> {
    if nested() || hooks.commands(event).is_empty() {
        return Ok(());
    }
    // Preparation can unlock secrets, and children intentionally inherit the terminal.
    let _pause = crate::ui::progress::pause()?;
    for (index, hook) in hooks.commands(event).iter().enumerate() {
        let hook = hook.clone();
        let templates = context.templates.clone();
        let repository = context.repository.to_owned();
        let cwd = context.cwd.to_owned();
        let scope = context.scope.to_owned();
        // One task per hook preserves visibility of changes made by earlier children.
        let prepared = tokio::task::spawn_blocking(move || {
            prepare(
                &hook,
                event,
                index,
                &HookContext {
                    templates,
                    repository: &repository,
                    cwd: &cwd,
                    scope: &scope,
                    overlay: None,
                    target_root: None,
                },
            )
        })
        .await
        .map_err(|_| hook_failure(event, index, context.scope, "preparation", "task failed"))??;
        let Some(PreparedHook {
            sudo,
            commands,
            cwd,
            overrides,
        }) = prepared
        else {
            continue;
        };
        let execution = HookExecution {
            sudo,
            cwd: &cwd,
            overrides: &overrides,
            event,
            index,
            context: &context,
        };
        for prepared in commands {
            let prepared = if let PreparedCommand::Native(mut specification) = prepared {
                if let Some(request) = specification.reference.take() {
                    execution.run_reference(request).await?;
                    continue;
                }
                PreparedCommand::Native(specification)
            } else {
                prepared
            };
            execution.execute(prepared, false).await?;
        }
    }
    Ok(())
}

// Every query and effect must retain the same lifecycle environment and execution identity.
#[derive(Clone, Copy)]
struct HookExecution<'a, 'context> {
    sudo: bool,
    cwd: &'a Path,
    overrides: &'a BTreeMap<String, String>,
    event: Event,
    index: usize,
    context: &'a HookContext<'context>,
}

impl HookExecution<'_, '_> {
    async fn execute(&self, prepared: PreparedCommand, capture: bool) -> Result<Vec<u8>> {
        let Self {
            sudo,
            cwd,
            overrides,
            event,
            index,
            context,
        } = *self;
        let absolute = |path: &Path| context.templates.absolute_path(path);
        let failure =
            |field: &str, reason: &str| hook_failure(event, index, context.scope, field, reason);
        let (mut command, script, native) = match prepared {
            PreparedCommand::Shell(script) => {
                let mut command = Command::new("sh");
                command.arg("-c").arg(&script);
                (command, script, false)
            }
            PreparedCommand::Native(specification) => {
                let script = if sudo {
                    specification.script()
                } else {
                    String::new()
                };
                let mut command = Command::new(specification.program);
                command.args(specification.args);
                (command, script, true)
            }
        };
        // Initial-checkout metadata is scoped to Git smudge, never bootstrap shell commands.
        command.env_remove(crate::crypt::bootstrap::ENV);
        command
            .current_dir(cwd)
            .envs(overrides)
            .env("OVER_HOOK_ACTIVE", "1")
            .env("OVER_HOOK_EVENT", event.to_string())
            .env("OVER_REPOSITORY_ROOT", absolute(context.repository)?);
        // Remove inherited context before supplying this lifecycle's own values.
        for key in [
            "OVER_TARGET_ROOT",
            "OVER_OVERLAY_NAME",
            "OVER_OVERLAY_ROOT",
            "OVER_OVERLAY_TARGET",
        ] {
            command.env_remove(key);
        }
        if let Some(root) = context.target_root {
            command.env("OVER_TARGET_ROOT", absolute(root)?);
        }
        if let Some((name, root, target)) = context.overlay {
            command
                .env("OVER_OVERLAY_NAME", name)
                .env("OVER_OVERLAY_ROOT", absolute(root)?)
                .env("OVER_OVERLAY_TARGET", absolute(target)?);
        }
        // Query output is machine-readable state, never child diagnostics or an error chain.
        let mut captured = if capture && !sudo {
            Some(
                tokio::task::spawn_blocking(tempfile::tempfile)
                    .await
                    .map_err(|_| failure("query", "query output task failed"))?
                    .map_err(|_| failure("query", "could not create query output file"))?,
            )
        } else {
            None
        };
        if let Some(file) = &captured {
            command.stdout(
                file.try_clone()
                    .map_err(|_| failure("query", "could not capture query output"))?,
            );
        }
        // Inherit stdio for interactive tools; never reproduce their output in errors.
        let status = if sudo {
            let mut env = Vec::new();
            let mut remove_env = Vec::new();
            for (name, value) in command.as_std().get_envs() {
                if let Some(value) = value {
                    env.push((name.to_owned(), value.to_owned()));
                } else {
                    remove_env.push(name.to_owned());
                }
            }
            let target = context.templates.target_fs.target(
                true,
                context.templates.no_prompt,
                context.templates.dry_run || context.templates.read_only,
            );
            let cwd = cwd.to_owned();
            let output = tokio::task::spawn_blocking(move || {
                if capture {
                    target.run_hook_output(script, cwd, env, remove_env)
                } else {
                    target.run_hook(script, cwd, env, remove_env).map(|status| {
                        std::process::Output {
                            status,
                            stdout: Vec::new(),
                            stderr: Vec::new(),
                        }
                    })
                }
            })
            .await
            .map_err(|_| failure("process", "elevated hook task failed"))?
            // Preserve sanitized hook errors: transport context must not expose prepared values.
            .map_err(|_| {
                failure(
                    "process",
                    "could not execute elevated hook; check sudo authorization, shell and cwd",
                )
            })?;
            if capture {
                if !output.status.success() {
                    return Err(failure("query", "Flatpak state query failed"));
                }
                return Ok(output.stdout);
            }
            output.status
        } else {
            command.status().await.map_err(|error| {
                let executable = if native { "the package manager" } else { "sh" };
                failure("process", &format!("could not start hook ({:?}); ensure {executable} is available on PATH and cwd can be entered", error.kind()))
            })?
        };
        if !status.success() {
            return Err(HookFailure {
                event,
                scope: context.scope.to_owned(),
                index: index + 1,
                status,
            }
            .into());
        }
        if let Some(mut file) = captured.take() {
            let bytes = tokio::task::spawn_blocking(move || {
                use std::io::{Read, Seek};
                file.rewind()?;
                let mut bytes = Vec::new();
                file.take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
                Ok::<_, std::io::Error>(bytes)
            })
            .await
            .map_err(|_| failure("query", "query output task failed"))?
            .map_err(|_| failure("query", "could not read query output"))?;
            if bytes.len() > 4 * 1024 * 1024 {
                return Err(failure("query", "query output exceeds limit"));
            }
            return Ok(bytes);
        }
        Ok(Vec::new())
    }

    async fn run_reference(&self, request: builtin::flatpak::ReferenceRequest) -> Result<()> {
        let Self {
            event,
            index,
            context,
            ..
        } = *self;
        use builtin::flatpak::{Reference, command};
        let failure = |reason: &str| hook_failure(event, index, context.scope, "reference", reason);
        let reference = tokio::task::spawn_blocking(move || Reference::download(&request.url))
            .await
            .map_err(|_| failure("descriptor task failed"))?
            .map_err(|error| failure(&error.to_string()))?;
        let query = |args| self.execute(PreparedCommand::Native(command(args)), true);
        let arch = query(vec!["--default-arch".into()]).await?;
        let arch = std::str::from_utf8(&arch)
            .map_err(|_| failure("invalid architecture response"))?
            .trim();
        if arch.is_empty() || arch.contains(['/', '\n', '\t']) {
            return Err(failure("invalid architecture response"));
        }
        let kind = if reference.kind == "app" {
            "--app"
        } else {
            "--runtime"
        };
        let installed = query(vec![
            "list".into(),
            request.scope.flag().into(),
            kind.into(),
            "--columns=ref,origin".into(),
        ])
        .await?;
        let installed = std::str::from_utf8(&installed)
            .map_err(|_| failure("invalid installed-state response"))?;
        if let Some(origin) = reference.installed_origin(installed, arch) {
            let remotes = query(vec![
                "remotes".into(),
                request.scope.flag().into(),
                "--columns=name,url".into(),
            ])
            .await?;
            let remotes = std::str::from_utf8(&remotes)
                .map_err(|_| failure("invalid remote-state response"))?;
            reference
                .check_origin(remotes, origin)
                .map_err(|error| failure(&error.to_string()))?;
            return Ok(());
        }
        let path = reference
            .file
            .path()
            .to_str()
            .ok_or_else(|| failure("temporary descriptor path is not UTF-8"))?;
        self.execute(
            PreparedCommand::Native(command(vec![
                "install".into(),
                request.scope.flag().into(),
                "--from".into(),
                "--".into(),
                path.into(),
            ])),
            false,
        )
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use serde_json::json;

    #[rstest]
    #[case(json!({"builtin":"private-sentinel"}))]
    #[case(json!({"builtin":"apt","command":"private-sentinel"}))]
    #[case(json!({"builtin":"apt","packages":null}))]
    #[case(json!({"builtin":"apt","packages":["git",42]}))]
    #[case(json!({"builtin":"apt","options":{"assume_yes":"private-sentinel"}}))]
    #[case(json!({"builtin":"apt","sudo":null}))]
    fn malformed_builtins_fail_without_disclosing_values(#[case] entry: serde_json::Value) {
        let error = Hooks::from_value(json!({"install":[entry]}))
            .unwrap_err()
            .to_string();
        assert!(error.contains("install hook #1"));
        assert!(!error.contains("private-sentinel"));
    }

    #[test]
    fn builtin_forms_round_trip_in_every_lifecycle_event() {
        for event in [
            "install",
            "post-install",
            "post-clone",
            "post-init",
            "post-apply",
            "pre-sync",
            "post-sync",
        ] {
            let hooks = Hooks::from_value(json!({event:[{"builtin":"paru","packages":"{{ data.packages }}","sudo":false,"env":{"TOKEN":"private-sentinel"}}]})).unwrap();
            let value = serde_json::to_value(&hooks).unwrap();
            assert_eq!(value[event][0]["builtin"], "paru");
            assert_eq!(value[event][0]["sudo"], false);
            assert!(!format!("{hooks:?}").contains("private-sentinel"));
            Hooks::from_value(value).unwrap();
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn secret_conditions_leave_the_runtime_responsive_and_share_one_unlock() {
        use crate::secrets::{CryptoService, SecretBytes, SecretName, SecretStore};
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        };

        let directory = tempfile::TempDir::new().unwrap();
        let writer = Arc::new(CryptoService::for_test(|_| Ok(Some("passphrase".into()))));
        let store = SecretStore::new(directory.path(), writer).unwrap();
        for name in ["first", "second"] {
            store
                .add(
                    &SecretName::parse(name).unwrap(),
                    &SecretBytes::new(Vec::new()),
                    false,
                    false,
                )
                .unwrap();
        }
        let (started, observed) = tokio::sync::oneshot::channel();
        let started = Mutex::new(Some(started));
        let (release, wait) = std::sync::mpsc::channel();
        let wait = Mutex::new(wait);
        let count = Arc::new(AtomicUsize::new(0));
        let acquired = count.clone();
        let crypto = Arc::new(CryptoService::for_test(move |_| {
            acquired.fetch_add(1, Ordering::SeqCst);
            started.lock().unwrap().take().unwrap().send(()).unwrap();
            // A blocked executor cannot release this credential acquisition in time.
            wait.lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(5))?;
            Ok(Some("passphrase".into()))
        }));
        let observer = tokio::spawn(async move {
            observed.await.unwrap();
            release.send(()).unwrap();
        });
        let mut templates = crate::exec::Context::builder()
            .repository(crate::overlays::Repository::new(
                directory.path().to_owned(),
            ))
            .no_prompt(true)
            .build();
        Arc::get_mut(&mut templates).unwrap().crypto = crypto;
        let hooks = serde_json::from_value(json!({"post-apply": [{
            "command": "must never execute", "when": "secret('first') == '' and secret('second') == '' and false"
        }]})).unwrap();
        run(
            &hooks,
            Event::PostApply,
            HookContext {
                templates,
                repository: directory.path(),
                cwd: directory.path(),
                scope: "test",
                overlay: None,
                target_root: None,
            },
        )
        .await
        .unwrap();
        observer.await.unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[rstest]
    #[case(json!(null))]
    #[case(json!({"post-apply": "secret-sentinel"}))]
    #[case(json!({"post-apply": [42]}))]
    #[case(json!({"post-apply": [{"secret-sentinel": true}]}))]
    #[case(json!({"post-apply": [""]}))]
    #[case(json!({"post-apply": ["\0secret-sentinel"]}))]
    #[case(json!({"post-apply": [{"command": "ok", "env": {"OVER_HOOK_ACTIVE": "secret-sentinel"}}]}))]
    #[case(json!({"post-apply": [{"command": "ok", "env": {"secret-sentinel=": "value"}}]}))]
    #[case(json!({"post-apply": [{"command": "ok", "env": {"TOKEN": 42}}]}))]
    #[case(json!({"post-apply": [{"command": "ok", "cwd": 42}]}))]
    #[case(json!({"post-apply": [{"command": "ok", "when": true}]}))]
    fn invalid_hooks_fail_without_disclosing_values(#[case] value: serde_json::Value) {
        let error = serde_json::from_value::<Hooks>(value).unwrap_err();
        assert!(!error.to_string().contains("secret-sentinel"));
    }

    #[test]
    fn unknown_events_are_empty_and_extra_hook_fields_preserve_known_commands() {
        let hooks: Hooks = serde_json::from_value(json!({"unknown": {"arbitrary": 42}})).unwrap();
        assert!(hooks.is_empty());
        let hooks: Hooks =
            serde_json::from_value(json!({"post-apply": [{"command": "ok", "extra": true}]}))
                .unwrap();
        assert_eq!(hooks.post_apply.len(), 1);
        assert!(
            matches!(&hooks.post_apply[0], Hook::Structured(definition) if definition.command == "ok")
        );
    }

    #[rstest]
    #[case(Event::Install)]
    #[case(Event::PostInstall)]
    fn install_only_hooks_are_nonempty_and_hide_commands_in_debug_output(#[case] event: Event) {
        let hooks: Hooks =
            serde_json::from_value(json!({(event.to_string()): ["install-secret"]})).unwrap();
        assert!(!hooks.is_empty());
        assert_eq!(
            serde_json::to_value(hooks.commands(event)).unwrap(),
            json!(["install-secret"])
        );
        assert!(!format!("{hooks:?}").contains("install-secret"));
    }

    #[test]
    fn command_order_is_preserved_but_debug_output_never_contains_commands() {
        let hooks: Hooks = serde_json::from_value(json!({
            "post-clone": ["first-secret", "second-secret"],
            "post-init": ["init-secret"],
            "post-apply": ["apply-secret"]
        }))
        .unwrap();
        assert_eq!(
            serde_json::to_value(hooks.commands(Event::PostClone)).unwrap(),
            json!(["first-secret", "second-secret"])
        );
        assert_eq!(
            serde_json::to_value(hooks.commands(Event::PostInit)).unwrap(),
            json!(["init-secret"])
        );
        assert_eq!(
            serde_json::to_value(hooks.commands(Event::PostApply)).unwrap(),
            json!(["apply-secret"])
        );
        assert!(!format!("{hooks:?}").contains("secret"));
    }

    #[rstest]
    #[case(
        "toml",
        "[hooks]\npost-clone = ['clone']\npost-init = ['init']\npost-apply = ['apply']\n"
    )]
    #[case(
        "yaml",
        "hooks:\n  post-clone: [clone]\n  post-init: [init]\n  post-apply: [apply]\n"
    )]
    #[case(
        "yml",
        "hooks:\n  post-clone: [clone]\n  post-init: [init]\n  post-apply: [apply]\n"
    )]
    fn descriptors_keep_root_hooks_separate_from_overlay_hooks(
        #[case] extension: &str,
        #[case] content: &str,
    ) {
        let directory = tempfile::TempDir::new().unwrap();
        fs::write(directory.path().join(format!("over.{extension}")), content).unwrap();
        let child = directory.path().join("child");
        fs::create_dir(&child).unwrap();
        let repository = crate::overlays::Repository::new(directory.path().to_owned());
        let root_hooks = repository.hooks().unwrap();
        assert_eq!(
            serde_json::to_value(root_hooks.post_clone).unwrap(),
            json!(["clone"])
        );
        assert_eq!(
            serde_json::to_value(root_hooks.post_init).unwrap(),
            json!(["init"])
        );
        assert_eq!(
            serde_json::to_value(root_hooks.post_apply).unwrap(),
            json!(["apply"])
        );
        assert!(repository.get("").unwrap().hooks.is_empty());
        assert!(repository.get("child").unwrap().hooks.is_empty());
        fs::write(child.join(format!("over.{extension}")), content).unwrap();
        assert_eq!(
            serde_json::to_value(repository.get("child").unwrap().hooks.post_apply).unwrap(),
            json!(["apply"])
        );
    }

    #[rstest]
    #[case(
        "toml",
        "[hooks]\npost-apply = ['plain', {command = 'secret-sentinel', env = {TOKEN = 'secret-sentinel'}, cwd = '.', when = 'true'}]\n"
    )]
    #[case(
        "yaml",
        "hooks:\n  post-apply:\n    - plain\n    - command: secret-sentinel\n      env: {TOKEN: secret-sentinel}\n      cwd: .\n      when: 'true'\n"
    )]
    #[case("yml", "hooks:\n  post-apply: [plain, {command: secret-sentinel}]\n")]
    fn mixed_hook_forms_parse_across_descriptor_formats_and_round_trip_safely(
        #[case] extension: &str,
        #[case] content: &str,
    ) {
        let directory = tempfile::TempDir::new().unwrap();
        fs::write(directory.path().join(format!("over.{extension}")), content).unwrap();
        let repository = crate::overlays::Repository::new(directory.path().to_owned());
        let hooks = repository.hooks().unwrap();
        assert_eq!(hooks.post_apply.len(), 2);
        assert!(!format!("{hooks:?} {:?}", hooks.post_apply).contains("secret-sentinel"));
        let serialized = serde_json::to_value(&hooks).unwrap();
        let restored: Hooks = serde_json::from_value(serialized.clone()).unwrap();
        assert_eq!(serde_json::to_value(restored).unwrap(), serialized);
    }
}
