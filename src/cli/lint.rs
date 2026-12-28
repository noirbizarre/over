use anyhow::Result;
use clap::Args;
use serde::Serialize;

use crate::cli::CLI;
use crate::exec::Context;
use crate::lint::{
    Diagnostic, LintResult, lint_overlay_with_context, lint_repository_with_context,
};
use crate::overlays::Repository;
use crate::ui;
use crate::ui::style;

#[derive(Args, Debug)]
pub struct Params {
    #[command(flatten)]
    pub target: crate::cli::common::TargetRoot,

    /// Check only this overlay and its uses dependencies
    #[arg(value_name = "OVERLAY")]
    pub overlay: Option<String>,

    /// Skip linting the selected overlay's uses dependencies
    #[arg(long)]
    pub no_uses: bool,

    /// Output diagnostics as JSON
    #[arg(long)]
    pub json: bool,
}

pub async fn execute(cli: &CLI, args: &Params) -> Result<()> {
    let home = cli.resolve_home()?;
    let repo = Repository::new(home);
    let root = args.target.resolve()?;
    let ctx = Context::builder()
        .read_only(true)
        .repository(repo)
        .root(root)
        .build();
    let (overlay, include_uses) = (args.overlay.clone(), !args.no_uses);
    let result = tokio::task::spawn_blocking(move || {
        Ok::<_, anyhow::Error>(match &overlay {
            Some(name) => lint_overlay_with_context(&ctx, name, include_uses)?,
            None => lint_repository_with_context(&ctx),
        })
    })
    .await??;

    if args.json {
        ui::json::print_json(&JsonReport {
            diagnostics: &result.diagnostics,
            error_count: result.error_count(),
            warning_count: result.warning_count(),
        })?;
    } else {
        print_human(&result)?;
    }

    if result.has_errors() {
        return Err(super::StatusReportDisplayed.into());
    }

    Ok(())
}

fn print_human(result: &LintResult) -> Result<()> {
    if result.diagnostics.is_empty() {
        ui::literal(format!("{}", style::green("No issues found")))?;
        return Ok(());
    }

    ui::literal(format!("{}", result.grouped()))?;

    // Summary — matches `cli::doctor`'s `print_summary` (both render the
    // same `lint::Diagnostic`-derived counts; kept identical so the two
    // commands can't drift into two different formats again).
    let errors = result.error_count();
    let warnings = result.warning_count();
    let mut parts = Vec::new();
    if errors > 0 {
        parts.push(format!(
            "{}",
            style::red(format!(
                "✘ {errors} error{}",
                if errors == 1 { "" } else { "s" }
            ))
        ));
    }
    if warnings > 0 {
        parts.push(format!(
            "{}",
            style::yellow(format!(
                "⚠ {warnings} warning{}",
                if warnings == 1 { "" } else { "s" }
            ))
        ));
    }
    ui::literal(format!("{} found", parts.join(", ")))?;
    Ok(())
}

#[derive(Serialize)]
struct JsonReport<'a> {
    diagnostics: &'a [Diagnostic],
    error_count: usize,
    warning_count: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_findings_abbreviate_paths_while_json_keeps_canonical_values() {
        let home = dirs::home_dir().unwrap();
        let descriptor = home.join("source/over.toml").display().to_string();
        let message = format!("conflict at `{}`", home.join("target/file").display());
        let hint = format!("edit `{descriptor}`");
        let result = LintResult {
            diagnostics: vec![
                Diagnostic::warning("selected", &message)
                    .with_file(&descriptor)
                    .with_hint(&hint)
                    .with_human_message(format!(
                        "conflict at {}",
                        style::path(home.join("target/file").display())
                    ))
                    .with_human_hint(format!("edit {}", style::path(&descriptor))),
            ],
        };
        for rendered in [
            result.diagnostics[0].to_string(),
            result.grouped().to_string(),
        ] {
            let rendered = console::strip_ansi_codes(&rendered);
            assert!(
                rendered.contains(
                    &std::path::Path::new("~")
                        .join("source/over.toml")
                        .display()
                        .to_string()
                )
            );
            assert!(
                rendered.contains(
                    &std::path::Path::new("~")
                        .join("target/file")
                        .display()
                        .to_string()
                )
            );
            assert!(!rendered.contains("selected/~/"));
            assert!(!rendered.contains(&home.display().to_string()));
        }
        let json = serde_json::to_value(JsonReport {
            diagnostics: &result.diagnostics,
            error_count: 0,
            warning_count: 1,
        })
        .unwrap();
        assert_eq!(json["diagnostics"][0]["file"], descriptor);
        assert_eq!(json["diagnostics"][0]["message"], message);
        assert_eq!(json["diagnostics"][0]["hint"], hint);
    }

    #[test]
    fn json_report_retains_canonical_messages_and_nullable_fields() {
        let result = LintResult {
            diagnostics: vec![Diagnostic::warning(
                "desktop",
                "unknown key `targt` ignored",
            )],
        };
        let value = serde_json::to_value(JsonReport {
            diagnostics: &result.diagnostics,
            error_count: result.error_count(),
            warning_count: result.warning_count(),
        })
        .unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "diagnostics": [{
                    "severity": "warning", "overlay": "desktop",
                    "message": "unknown key `targt` ignored", "hint": null, "file": null
                }],
                "error_count": 0, "warning_count": 1
            })
        );
    }
}
