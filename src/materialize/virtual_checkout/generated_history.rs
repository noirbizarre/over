//! Auditing and retention of the generated snapshot history in a source repository.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use anyhow::{Context as _, Result, ensure};
use git2::{Oid, Repository};

use crate::crypt::{format, protection::Protection};

use super::generated_snapshot::Manifest;
use super::{git, state};

fn state_directory_obstructed() -> Result<bool> {
    let directory = crate::xdg::XdgDirs::new()?.state_dir();
    // Windows and Unix report different errors beneath a file; inspect parents before descending.
    for ancestor in directory.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match fs::metadata(ancestor) {
            Ok(metadata) if !metadata.is_dir() => return Ok(true),
            Ok(_) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(false)
}

fn associations(repo: &Repository) -> Result<BTreeMap<String, state::VirtualCheckoutRecord>> {
    if state_directory_obstructed()? {
        return Ok(BTreeMap::new());
    }
    let path = crate::xdg::XdgDirs::new()?
        .state_dir()
        .join("virtual_checkout.toml");
    match fs::symlink_metadata(path) {
        Ok(_) => (),
        // Crypto-only repositories must not require a usable XDG checkout state directory.
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(BTreeMap::new());
        }
        Err(error) => return Err(error.into()),
    }
    let administrative = fs::canonicalize(repo.commondir())?;
    state::state_file()?
        .inspect_blocking()?
        .checkouts
        .into_iter()
        .filter_map(|(key, record)| {
            record.generated.as_ref()?;
            let source = record.source_repository.as_ref()?;
            match Repository::open(source) {
                Ok(source) => Some((|| {
                    Ok((fs::canonicalize(source.commondir())? == administrative)
                        .then_some((key, record)))
                })()),
                // A missing unrelated association is not authority for any ref in this repository.
                Err(error) if error.code() == git2::ErrorCode::NotFound => None,
                Err(error) => Some(Err(error.into())),
            }
        })
        .collect::<Result<Vec<_>>>()
        .map(|records| records.into_iter().flatten().collect())
}

pub(crate) fn ownership_guard(repo: &Repository) -> Result<Option<fs::File>> {
    let has_refs = repo
        .references_glob("refs/over/generated/*")?
        .next()
        .transpose()?
        .is_some();
    let relevant = has_refs || !associations(repo)?.is_empty();
    if !relevant && state_directory_obstructed()? {
        // No association can exist here, so crypto-only worktrees need no checkout mutation lock.
        return Ok(None);
    }
    match state::mutation_guard() {
        Ok(guard) => Ok(Some(guard)),
        // Such a directory cannot hold or publish a checkout association in the first place.
        Err(error)
            if !relevant
                && error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::NotADirectory) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn pointers(record: &state::VirtualCheckoutRecord) -> Vec<&str> {
    let Some(generated) = &record.generated else {
        return Vec::new();
    };
    let mut roots = vec![generated.base.as_str()];
    roots.extend(generated.pending.as_deref());
    roots.extend(generated.conflicts.values().map(String::as_str));
    roots.extend(generated.reverse_observed.values().map(String::as_str));
    if let Some(pending) = &generated.reverse_pending {
        roots.push(&pending.generated_commit);
        roots.extend(pending.observed.values().map(String::as_str));
    }
    roots.into_iter().filter(|root| !root.is_empty()).collect()
}

fn retained_prefix(record: &state::VirtualCheckoutRecord) -> Result<String> {
    let generated = record
        .generated
        .as_ref()
        .context("missing generated association")?;
    let suffix = generated
        .reference
        .strip_prefix("refs/over/generated/")
        .context("invalid generated association ref")?;
    ensure!(!suffix.is_empty(), "invalid generated association ref");
    Ok(format!("refs/over/generated-retained/{suffix}/"))
}

fn pin_record(repo: &Repository, record: &state::VirtualCheckoutRecord) -> Result<()> {
    let prefix = retained_prefix(record)?;
    let wanted: BTreeSet<_> = pointers(record).into_iter().collect();
    // XDG-only pending/conflict roots must survive Git maintenance.
    for id in &wanted {
        repo.reference(
            &format!("{prefix}{id}"),
            Oid::from_str(id)?,
            true,
            "over retain operational generated snapshot",
        )?;
    }
    Ok(())
}

fn retain_record(repo: &Repository, record: &state::VirtualCheckoutRecord) -> Result<()> {
    pin_record(repo, record)?;
    let prefix = retained_prefix(record)?;
    let wanted: BTreeSet<_> = pointers(record).into_iter().collect();
    for reference in repo.references_glob(&format!("{prefix}*"))? {
        let mut reference = reference?;
        let name = reference.name().context("invalid retained generated ref")?;
        if !wanted.contains(
            name.strip_prefix(&prefix)
                .context("invalid retained generated ref")?,
        ) {
            reference.delete()?;
        }
    }
    Ok(())
}

pub(crate) fn release(repo: &Repository, record: &state::VirtualCheckoutRecord) -> Result<()> {
    for reference in repo.references_glob(&format!("{}*", retained_prefix(record)?))? {
        reference?.delete()?;
    }
    Ok(())
}

fn roots(
    repo: &Repository,
    records: &BTreeMap<String, state::VirtualCheckoutRecord>,
) -> Result<BTreeSet<Oid>> {
    let mut roots = BTreeSet::new();
    for reference in repo.references()? {
        let reference = reference?;
        if !reference.name_bytes().starts_with(b"refs/over/generated/")
            && !reference
                .name_bytes()
                .starts_with(b"refs/over/generated-retained/")
        {
            continue;
        }
        roots.insert(reference.target().context("generated ref must be direct")?);
    }
    for record in records.values() {
        for pointer in pointers(record) {
            roots.insert(Oid::from_str(pointer)?);
        }
    }
    Ok(roots)
}

fn history(repo: &Repository, roots: &BTreeSet<Oid>) -> Result<Vec<Oid>> {
    if roots.is_empty() {
        return Ok(Vec::new());
    }
    let mut walk = repo.revwalk()?;
    walk.set_sorting(git2::Sort::TOPOLOGICAL | git2::Sort::REVERSE)?;
    for root in roots {
        walk.push(*root)?;
    }
    walk.map(|id| id.map_err(Into::into)).collect()
}

fn audit_orphans(repo: &Repository, reachable: &BTreeSet<Oid>) -> Result<()> {
    let odb = repo.odb()?;
    let mut commits = Vec::new();
    let mut failure = None;
    // Failed publication can leave commits without refs or XDG pointers. They still expose blobs.
    odb.foreach(&mut |id: &Oid| {
        match odb.read_header(*id) {
            Ok((_, git2::ObjectType::Commit)) => commits.push(*id),
            Ok(_) => (),
            Err(error) => {
                failure = Some(error);
                return false;
            }
        }
        true
    })?;
    if let Some(error) = failure {
        return Err(error.into());
    }
    for id in commits {
        if reachable.contains(&id) {
            continue;
        }
        let commit = repo.find_commit(id)?;
        let over = commit
            .committer()
            .email()
            .is_ok_and(|email| email == "over@localhost");
        if !over {
            continue;
        }
        let title = commit.summary()?.unwrap_or_default();
        if !(title.starts_with("Generated checkout") || title.starts_with("Reverse-patch")) {
            continue;
        }
        match Manifest::read(&commit)? {
            Some(manifest) => {
                let tree = commit.tree()?;
                for (path, entry) in manifest.entries {
                    if entry.protection == Protection::Encrypted {
                        format::inspect(repo.find_blob(tree.get_path(&path)?.id())?.content())?;
                    }
                }
            }
            None => ensure!(
                git::tracked_entries(&commit.tree()?)?.is_empty(),
                "orphan generated snapshot {id} has no provenance manifest and may expose plaintext; restore its association or explicitly clean up its Git objects before retrying"
            ),
        }
    }
    Ok(())
}

pub(crate) fn inspect(repo: &Repository, key: Option<&format::RepositoryKey>) -> Result<()> {
    let records = associations(repo)?;
    let roots = roots(repo, &records)?;
    let history = history(repo, &roots)?;
    audit_orphans(repo, &history.iter().copied().collect())?;
    for id in history {
        let commit = repo.find_commit(id)?;
        let manifest = manifest(&commit)?;
        let tree = commit.tree()?;
        for (path, entry) in manifest.entries {
            if entry.protection == Protection::Encrypted {
                let blob = repo.find_blob(tree.get_path(&path)?.id())?;
                format::inspect(blob.content())?;
                if let Some(key) = key {
                    entry.protection.decode_with_key(blob.content(), key)?;
                }
            }
        }
    }
    Ok(())
}

/// Verify every snapshot against the key before a lock state change, then pin the
/// roots that only checkout state refers to.
pub(crate) fn verify_and_retain(repo: &Repository, key: &format::RepositoryKey) -> Result<()> {
    inspect(repo, Some(key))?;
    for record in associations(repo)?.values() {
        retain_record(repo, record)?;
    }
    Ok(())
}

pub(crate) fn rotation_preflight(repo: &Repository) -> Result<()> {
    let records = associations(repo)?;
    let roots = roots(repo, &records)?;
    let history = history(repo, &roots)?;
    audit_orphans(repo, &history.iter().copied().collect())?;
    for id in history {
        let commit = repo.find_commit(id)?;
        ensure!(
            !manifest(&commit)?
                .entries
                .values()
                .any(|entry| entry.protection == Protection::Encrypted),
            "key rotation would strand protected generated snapshots; resolve local edits and unapply their generated checkouts before rotating, then reapply with the new key"
        );
    }
    Ok(())
}

/// A snapshot without provenance cannot be classified, so no key operation may guess.
fn manifest(commit: &git2::Commit<'_>) -> Result<Manifest> {
    Manifest::read(commit)?.with_context(|| {
        format!(
            "generated snapshot {} has no provenance manifest",
            commit.id()
        )
    })
}
