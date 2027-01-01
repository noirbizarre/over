//! Which overlays one `over sync` may deploy.
//!
//! Sync completes overlays that are already applied. Applying an overlay for the first time is a
//! decision: the user takes it with `over apply`, or by answering a question when an applied
//! overlay starts to use a new one.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use super::{OverlayOutcome, SyncOutcome, blocked};
use crate::exec::Context;
use crate::materialize::virtual_checkout::state::{self as vc_state, VirtualCheckoutState};
use crate::overlays::{Overlay, Repository};
use crate::ui::rich::{command, rich};
use crate::ui::style;

/// What to do with an overlay in `uses` that is not applied yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NewOverlays {
    /// Ask the user.
    Ask,
    /// Say that the overlay would be applied, for a preview.
    Preview,
    /// Report the overlay as blocked: nobody can answer.
    Report,
    /// Leave the overlay out without a word: this run adds nothing to targets.
    Ignore,
}

/// Knows which overlays are applied, and remembers what the user answered, for one run.
pub(crate) struct Admissions {
    repository: Repository,
    checkouts: VirtualCheckoutState,
    /// Overlays whose checkouts follow a new name: their records may still carry the old one.
    renamed: BTreeSet<String>,
    applied: BTreeMap<(PathBuf, String), bool>,
    /// Several selected overlays can use the same new one; it is asked about once.
    accepted: BTreeMap<(PathBuf, String), bool>,
}

/// The overlays of one selection that take part in the run.
#[derive(Debug, Default)]
pub(crate) struct Admitted {
    pub names: BTreeSet<String>,
    /// Those of `names` that this run applies for the first time.
    pub new: BTreeSet<String>,
    pub outcomes: Vec<OverlayOutcome>,
}

impl Admissions {
    pub(crate) fn new(
        repository: Repository,
        renamed: impl IntoIterator<Item = String>,
    ) -> Result<Self> {
        Ok(Self {
            repository,
            checkouts: vc_state::state_file()?.inspect_blocking()?,
            renamed: renamed.into_iter().collect(),
            applied: BTreeMap::new(),
            accepted: BTreeMap::new(),
        })
    }

    pub(crate) fn is_applied(&mut self, root: &Path, overlay: &Overlay) -> Result<bool> {
        let key = (root.to_path_buf(), overlay.name.clone());
        if let Some(applied) = self.applied.get(&key) {
            return Ok(*applied);
        }
        let applied = self.renamed.contains(&overlay.name)
            || crate::applied::is_applied(&self.repository, root, overlay, &self.checkouts)?;
        self.applied.insert(key, applied);
        Ok(applied)
    }

    /// Decide for `selected`, which is applied, and everything it uses. `ctx` must be prepared
    /// for it. `ask` receives the new overlay and the one that uses it.
    pub(crate) fn admit(
        &mut self,
        ctx: &Context,
        selected: &Overlay,
        new: NewOverlays,
        ask: &mut dyn FnMut(&Overlay, &Overlay) -> Result<bool>,
    ) -> Result<Admitted> {
        let mut admitted = Admitted::default();
        let mut left_out = BTreeSet::new();
        self.visit(ctx, selected, None, new, ask, &mut admitted, &mut left_out)?;
        Ok(admitted)
    }

    #[allow(clippy::too_many_arguments)] // One recursive walk; a struct would only rename them.
    fn visit(
        &mut self,
        ctx: &Context,
        overlay: &Overlay,
        // The overlay that uses this one, and whether it takes part itself.
        user: Option<(&Overlay, bool)>,
        new: NewOverlays,
        ask: &mut dyn FnMut(&Overlay, &Overlay) -> Result<bool>,
        admitted: &mut Admitted,
        left_out: &mut BTreeSet<String>,
    ) -> Result<()> {
        if admitted.names.contains(&overlay.name) {
            return Ok(());
        }
        let takes_part = match user {
            None => true,
            _ if self.is_applied(&ctx.root, overlay)? => true,
            // Only a left-out overlay uses it on this path, so there is nothing to ask.
            Some((_, false)) => false,
            Some((user, true)) => {
                let accepted = self.accept(ctx, overlay, user, new, ask, admitted)?;
                if accepted {
                    admitted.new.insert(overlay.name.clone());
                }
                accepted
            }
        };
        if takes_part {
            admitted.names.insert(overlay.name.clone());
        } else if !left_out.insert(overlay.name.clone()) {
            return Ok(());
        }
        if ctx.no_uses {
            return Ok(());
        }
        // Below a left-out overlay too: what it uses can already be applied for another one.
        for name in overlay.uses.iter().flatten() {
            let used = ctx.resolved_overlay(name)?;
            self.visit(
                ctx,
                &used,
                Some((overlay, takes_part)),
                new,
                ask,
                admitted,
                left_out,
            )?;
        }
        Ok(())
    }

    fn accept(
        &mut self,
        ctx: &Context,
        overlay: &Overlay,
        user: &Overlay,
        new: NewOverlays,
        ask: &mut dyn FnMut(&Overlay, &Overlay) -> Result<bool>,
        admitted: &mut Admitted,
    ) -> Result<bool> {
        let key = (ctx.root.clone(), overlay.name.clone());
        if let Some(accepted) = self.accepted.get(&key) {
            return Ok(*accepted);
        }
        let mut report = |outcome| {
            admitted.outcomes.push(OverlayOutcome {
                overlay: overlay.name.clone(),
                outcome,
            });
        };
        let accepted = match new {
            NewOverlays::Ask => ask(overlay, user)?,
            NewOverlays::Preview => {
                report(SyncOutcome::Preview {
                    path: ctx.root.clone(),
                    action: "ask to apply the new overlay".into(),
                });
                true
            }
            NewOverlays::Report => {
                report(blocked(
                    ctx.root.clone(),
                    format!("used by {} but not applied yet", user.name),
                    Some(rich![
                        "run ",
                        command(format!("over apply {}", overlay.name)),
                        ", or rerun in a terminal to choose"
                    ]),
                ));
                false
            }
            NewOverlays::Ignore => false,
        };
        self.accepted.insert(key, accepted);
        Ok(accepted)
    }
}

/// The outcome of selecting an overlay that was never applied.
pub(crate) fn not_applied(root: &Path, overlay: &Overlay) -> OverlayOutcome {
    OverlayOutcome {
        overlay: overlay.name.clone(),
        outcome: blocked(
            root.to_path_buf(),
            "not applied yet",
            Some(rich![
                "run ",
                command(format!("over apply {}", overlay.name)),
                " first"
            ]),
        ),
    }
}

/// Ask whether to apply an overlay that an applied one now uses.
pub(crate) fn ask(overlay: &Overlay, user: &Overlay) -> Result<bool> {
    crate::ui::prompt::Prompts::default()
        .confirm()
        .with_prompt(format!(
            "{} uses {}, which is not applied yet. Apply it?",
            style::overlay(&user.name).for_stderr(),
            style::overlay(&overlay.name).for_stderr(),
        ))
        // The descriptor already asks for it; the question only makes the addition visible.
        .default(true)
        .interact()
        .context("could not ask whether to apply the new overlay")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// `host` uses `old` and `new`, and `new` uses `nested` and `old`. Only `host` and `old`
    /// are applied.
    struct Fixture {
        _temp: tempfile::TempDir,
        ctx: crate::exec::Ctx,
        host: Overlay,
        admissions: Admissions,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::TempDir::new().unwrap();
            let source = temp.path().join("source");
            let root = temp.path().join("home");
            fs::create_dir_all(&root).unwrap();
            for (name, uses) in [
                ("host", "uses = ['old', 'new']\n"),
                ("old", ""),
                ("new", "uses = ['nested', 'old']\n"),
                ("nested", ""),
            ] {
                fs::create_dir_all(source.join(name)).unwrap();
                fs::write(
                    source.join(name).join("over.toml"),
                    format!("target = '~'\n{uses}"),
                )
                .unwrap();
            }
            let repository = Repository::new(source);
            let host = repository.get("host").unwrap();
            let ctx = Context::builder()
                .root(root.clone())
                .repository(repository.clone())
                .build()
                .prepare_rendering_many(std::slice::from_ref(&host))
                .unwrap();
            let admissions = Admissions {
                repository,
                checkouts: VirtualCheckoutState::default(),
                renamed: BTreeSet::new(),
                applied: ["host", "old", "new", "nested"]
                    .map(|name| {
                        (
                            (root.clone(), name.to_owned()),
                            matches!(name, "host" | "old"),
                        )
                    })
                    .into(),
                accepted: BTreeMap::new(),
            };
            Self {
                _temp: temp,
                ctx,
                host,
                admissions,
            }
        }

        fn admit(&mut self, new: NewOverlays, answers: &[(&str, bool)]) -> Admitted {
            self.admissions
                .admit(&self.ctx, &self.host, new, &mut |overlay, _| {
                    Ok(answers
                        .iter()
                        .find(|(name, _)| *name == overlay.name)
                        .unwrap_or_else(|| panic!("asked about {}", overlay.name))
                        .1)
                })
                .unwrap()
        }
    }

    fn names(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn accepting_a_new_overlay_then_asks_about_the_new_ones_it_uses() {
        let admitted = Fixture::new().admit(NewOverlays::Ask, &[("new", true), ("nested", false)]);
        assert_eq!(admitted.names, names(&["host", "old", "new"]));
        assert_eq!(admitted.new, names(&["new"]));
        assert!(admitted.outcomes.is_empty());
    }

    #[test]
    fn declining_a_new_overlay_leaves_out_what_only_it_uses() {
        // `nested` has no answer here, so asking about it would panic.
        let admitted = Fixture::new().admit(NewOverlays::Ask, &[("new", false)]);
        assert_eq!(admitted.names, names(&["host", "old"]));
        assert!(admitted.outcomes.is_empty());
    }

    #[test]
    fn a_new_overlay_is_asked_about_once_in_a_run() {
        let mut fixture = Fixture::new();
        fixture.admit(NewOverlays::Ask, &[("new", false)]);
        let again = fixture.admit(NewOverlays::Ask, &[]);
        assert_eq!(again.names, names(&["host", "old"]));
    }

    #[test]
    fn a_new_overlay_is_reported_when_nobody_can_answer() {
        let admitted = Fixture::new().admit(NewOverlays::Report, &[]);
        assert_eq!(admitted.names, names(&["host", "old"]));
        assert_eq!(admitted.outcomes.len(), 1);
        assert_eq!(admitted.outcomes[0].overlay, "new");
        assert!(admitted.outcomes[0].outcome.needs_attention());
    }
}
