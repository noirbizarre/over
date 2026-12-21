//! Capture explicit ordinary checkout operands without publishing staging.

use std::collections::BTreeSet;
use std::path::PathBuf;

use anyhow::{Context as _, Result, ensure};

use crate::actions::git::diff::Scratch;
use crate::desired::{DesiredEntry, Provenance};
use crate::materialize::virtual_checkout::{git, snapshot, state};

use super::CommitOptions;

pub(crate) struct File {
    pub target: PathBuf,
    pub relative: PathBuf,
    pub path: PathBuf,
    pub update: git::OrdinaryUpdate,
    pub kind: git::FileChangeKind,
}

struct Check {
    entry: DesiredEntry,
    relative: PathBuf,
    content: Option<(zeroize::Zeroizing<Vec<u8>>, i32)>,
}

#[derive(Default)]
pub(crate) struct Prepared {
    pub files: Vec<File>,
    pub selected_sources: BTreeSet<PathBuf>,
    /// Source files whose worktree content matches neither HEAD nor the index, so committing
    /// the checkout would replace edits made directly in the source repository.
    pub source_edits: Vec<PathBuf>,
    checks: Vec<Check>,
}

/// Names where the edit lives: users look for it in the checkout and never find it there.
pub(crate) fn source_edit_message(path: &std::path::Path) -> String {
    format!(
        "source file '{}' has unstaged edits in the source repository checkout, not in the \
         virtual checkout; commit or discard them in the source repository, then re-run",
        path.display()
    )
}

impl Prepared {
    pub fn verify(&self) -> Result<()> {
        for check in &self.checks {
            ensure!(
                snapshot::target_content(
                    &check.entry.target,
                    &check.relative,
                    &check.entry.access
                )? == check.content,
                "checkout input '{}' changed while preparing the commit; retry",
                check.entry.target.join(&check.relative).display()
            );
        }
        Ok(())
    }
}

pub(crate) fn prepare(
    entries: &[DesiredEntry],
    opts: &CommitOptions,
    whole_overlay: bool,
) -> Result<Prepared> {
    let mut prepared = Prepared::default();
    if opts.paths.is_empty() {
        return Ok(prepared);
    }
    for entry in entries {
        let Provenance::Overlay { source, .. } = &entry.provenance else {
            continue;
        };
        let Some(record) = state::record_for_entry(entry)? else {
            continue;
        };
        state::verify(entry, &record)?;
        let (repo, managed) = git::discover_source(source)?;
        let scope = entry.intent.checkout_scope();
        let head = git::base_tree(&repo, None)?;
        let tracked = git::scoped_entries(&repo, &head, &managed, &scope)?;
        let index = repo.index()?;
        let mut candidates: BTreeSet<_> = tracked.keys().cloned().collect();
        // HEAD and index together retain deleted paths and staged acquisitions absent on disk.
        for indexed in index.iter() {
            // `--all` is limited to tracked files: an intent-to-add path is admitted but not
            // tracked yet, so it still has to be staged to be committed.
            if opts.all
                && git2::IndexEntryExtendedFlag::from_bits_truncate(indexed.flags_extended)
                    .is_intent_to_add()
            {
                continue;
            }
            let path = PathBuf::from(std::str::from_utf8(&indexed.path)?);
            if let Ok(relative) = path.strip_prefix(&managed) {
                candidates.insert(relative.to_path_buf());
            }
        }
        if !opts.all {
            // Admitted leaves are owned even before Git tracks them. Nothing else is looked
            // for: listing the target to discover files would read (and run Git filters on)
            // every file of the nested repositories it contains, and a new file is only
            // committed after `over add` admits it.
            if let Some(projection) = &scope.projection {
                candidates.extend(projection.iter().cloned());
            }
            // A file named explicitly is committed even if it is not tracked yet.
            for prefix in opts.paths_for(entry) {
                let target = prefix
                    .strip_prefix(source)
                    .map_or_else(|_| prefix.clone(), |relative| entry.target.join(relative));
                if let Ok(relative) = target.strip_prefix(&entry.target)
                    && !relative.as_os_str().is_empty()
                    && !target.is_dir()
                {
                    candidates.insert(relative.to_path_buf());
                }
            }
        }
        let scratch = Scratch::new(&repo)?;
        for relative in candidates {
            if !super::selects(entry, &relative, opts.paths_for(entry))
                || !scope.owns_source(&relative)
                || !scope.owns_target(&relative)
                || git::is_overlay_metadata(&relative)
                || record.generated.as_ref().is_some_and(|generated| {
                    generated.sources.contains_key(&relative)
                        || generated
                            .sources
                            .values()
                            .any(|path| path == &source.join(&relative))
                })
            {
                continue;
            }
            let path = managed.join(&relative);
            if whole_overlay {
                let old = head
                    .get_path(&path)
                    .ok()
                    .map(|entry| (entry.id(), entry.filemode() as u32));
                let staged = index.get_path(&path, 0).map(|entry| (entry.id, entry.mode));
                // Unsupported entries are checked separately against the checkout scope and index.
                if old
                    .into_iter()
                    .chain(staged)
                    .any(|(_, mode)| !git::is_supported_mode(mode))
                {
                    continue;
                }
            }
            let selected = source.join(&relative);
            // Even a target reverted to HEAD must suppress its obsolete staged snapshot.
            prepared.selected_sources.insert(selected);
            git::ensure_supported_path(&head, &index, &path)?;
            let old = tracked.get(&relative).copied();
            let indexed = index
                .get_path(&path, 0)
                .map(|entry| (entry.id, entry.mode as i32));
            let expected = snapshot::canonical_source_entry(&repo, &path)?;
            // Replacing staging is intentional; overwriting independent source work is not.
            let source_edited =
                !(git::entries_match(expected, old) || git::entries_match(expected, indexed));
            // `--all` hands the decision to the caller, which can ask the user before the
            // edit is replaced. Without it, nothing may overwrite the edit.
            ensure!(
                !source_edited || opts.all,
                "{}",
                source_edit_message(&source.join(&relative))
            );
            crate::desired::content::validate_selection(entry, &[entry.target.join(&relative)])?;
            let content = snapshot::target_content(&entry.target, &relative, &entry.access)?;
            let canonical = content
                .as_ref()
                .map(|(bytes, mode)| -> Result<_> {
                    let (oid, mode) = snapshot::canonical_entry(
                        &repo,
                        &scratch,
                        &path,
                        bytes,
                        *mode,
                        &[indexed, old],
                    )?;
                    Ok((oid, mode, scratch.repo.find_blob(oid)?.content().to_vec()))
                })
                .transpose()?;
            let new = canonical.as_ref().map(|(oid, mode, _)| (*oid, *mode));
            if !git::entries_match(old, new) {
                let kind = match (old, new) {
                    (None, Some(_)) => git::FileChangeKind::Added,
                    (Some(_), None) => git::FileChangeKind::Deleted,
                    _ => git::FileChangeKind::Modified,
                };
                // Only a file the commit would rewrite puts the source edit at risk; an
                // unchanged checkout file leaves it alone, so asking about it would be noise.
                if source_edited {
                    prepared.source_edits.push(source.join(&relative));
                }
                prepared.files.push(File {
                    target: entry.target.clone(),
                    relative: relative.clone(),
                    path,
                    update: git::OrdinaryUpdate {
                        content: canonical.map(|(_, mode, bytes)| (bytes, mode as u32)),
                        expected,
                    },
                    kind,
                });
            }
            prepared.checks.push(Check {
                entry: entry.clone(),
                relative,
                content,
            });
        }
    }
    prepared
        .verify()
        .context("checkout changed during commit preparation")?;
    Ok(prepared)
}
