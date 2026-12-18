//! Interactive fallback belongs to the CLI, not read-only ownership inference.

use std::io::IsTerminal;
use std::path::PathBuf;

use anyhow::{Context as _, Result, ensure};
use choisir::SearchMode;

use crate::exec::Context;
use crate::overlays::Overlay;
use crate::overlays::exclusions::Exclusions;
use crate::selection::SelectionRequired;

pub(super) fn resolve<T>(
    ctx: &Context,
    result: Result<T>,
    mut allowed: impl FnMut(&str) -> bool,
    selected: impl FnOnce(&str, bool) -> Result<T>,
) -> Result<T> {
    let error = match result {
        Ok(value) => return Ok(value),
        Err(error) => error,
    };
    let Some(required) = error.downcast_ref::<SelectionRequired>() else {
        return Err(error);
    };
    if ctx.no_prompt || !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Err(error);
    }
    if !required.skipped.is_empty() {
        // Without this the picker looks complete while a broken overlay (often the host's) is absent.
        crate::ui::warn(format!(
            "{} overlay(s) failed to resolve and were left out of the automatic match: {} (run `over doctor`)",
            required.skipped.len(),
            required.skipped.join(", ")
        ));
    }
    let mut names = if required.from_context {
        // The directory only suggests candidates; the user must be able to pick any overlay.
        Vec::new()
    } else {
        required.candidates.clone()
    };
    if names.is_empty() {
        names = ctx
            .repository
            .overlay_dirs(true)?
            .iter()
            .map(|directory| {
                ctx.repository.canonical_name(
                    &directory
                        .strip_prefix(&ctx.repository.root)?
                        .to_string_lossy(),
                )
            })
            .collect::<Result<_>>()?;
    }
    names.retain(|name| allowed(name));
    names.sort();
    names.dedup();
    ensure!(!names.is_empty(), "{error}; no selectable overlays found");
    let prompts = crate::ui::prompt::Prompts::for_overlay_selection();
    let name = prompts
        .select()
        .with_prompt("Choose an overlay")
        .search(SearchMode::Typeahead)
        // The widget's plain accepted summary would repeat the label without its role.
        .report(false)
        .items(names.into_iter().map(|name| {
            let label = if name.is_empty() {
                ".".to_owned()
            } else {
                name.clone()
            };
            (name, label)
        }))
        .interact()
        .context("overlay selection cancelled or unavailable")?;
    selected(&name, required.absolute_paths)
}

pub(super) fn select(
    ctx: &Context,
    name: Option<&str>,
    paths: &[PathBuf],
    use_host: bool,
) -> Result<Overlay> {
    resolve(
        ctx,
        crate::selection::select(ctx, name, paths, use_host),
        |_| true,
        |name, _| chosen(ctx, name, paths),
    )
}

/// Like [`select`], also reporting whether the user named or picked the overlay
/// rather than having it inferred from the paths.
pub(super) fn select_with_choice(
    ctx: &Context,
    name: Option<&str>,
    paths: &[PathBuf],
) -> Result<(Overlay, bool)> {
    // An explicit name counts as a choice; an interactive pick is recorded below.
    let picked = std::cell::Cell::new(name.is_some());
    let overlay = resolve(
        ctx,
        crate::selection::select(ctx, name, paths, false),
        |_| true,
        |name, _| {
            picked.set(true);
            chosen(ctx, name, paths)
        },
    )?;
    Ok((overlay, picked.get()))
}

pub(super) fn chosen(ctx: &Context, name: &str, paths: &[PathBuf]) -> Result<Overlay> {
    let overlay = ctx.repository.get(name)?;
    let own_ctx = ctx.with_overlay(overlay.clone()).resolve_data()?;
    let mappings = overlay.resolve_mappings(&own_ctx)?;
    // Inference substitutes cwd for absent operands; choosing an identity must not bypass its mapping checks.
    let effective_paths = if paths.is_empty() {
        vec![ctx.absolute_path(std::path::Path::new("."))?]
    } else {
        paths
            .iter()
            .map(|path| ctx.absolute_path(path))
            .collect::<Result<_>>()?
    };
    for path in effective_paths {
        if matches!(
            mappings.reverse(&path)?,
            crate::overlays::mapping::ReverseResolution::Ambiguous(_)
        ) {
            mappings.logical_path_for(&path)?;
        }
    }
    Ok(overlay)
}

pub(super) fn apply(selection_ctx: &Context, execution_ctx: &Context) -> Result<Overlay> {
    resolve(
        selection_ctx,
        crate::selection::select_apply(selection_ctx, None),
        |_| true,
        // Only a confirmed choice may elevate to validate its destination mappings.
        |name, _| chosen(execution_ctx, name, &[]),
    )
}

pub(super) fn apply_with_exclusions(
    selection_ctx: &Context,
    execution_ctx: &Context,
    exclusions: &mut Exclusions,
) -> Result<Option<Overlay>> {
    let result = crate::selection::select_apply_with_exclusions(selection_ctx, exclusions);
    resolve(
        selection_ctx,
        result,
        |name| !exclusions.excludes(name),
        |name, _| chosen(execution_ctx, name, &[]).map(Some),
    )
}

pub(super) fn commit(
    ctx: &Context,
    name: Option<&str>,
    paths: &[PathBuf],
) -> Result<crate::selection::CommitSelection> {
    resolve(
        ctx,
        crate::selection::select_commit(ctx, name, paths),
        |_| true,
        |name, absolute| {
            // Recorded target ownership must not be re-anchored onto a source-relative collision.
            let paths = if absolute {
                paths
                    .iter()
                    .map(|path| ctx.absolute_path(path))
                    .collect::<Result<Vec<_>>>()?
            } else {
                paths.to_vec()
            };
            crate::selection::select_commit(ctx, Some(name), &paths)
        },
    )
}
