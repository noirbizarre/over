//! The `branch` descriptor setting: the source branch tracked until `over switch` chooses one.

use std::path::Path;

use anyhow::{Result, ensure};
use config::{Value, ValueKind};

/// Refuse a `branch` declaration before the cascade can hide or coerce it.
pub(super) fn validate(value: &Value, descriptor: &Path) -> Result<()> {
    // config would otherwise coerce numbers and booleans into branch names.
    let ValueKind::String(name) = &value.kind else {
        anyhow::bail!("{}: `branch` must be a branch name", descriptor.display());
    };
    ensure!(
        git2::Branch::name_is_valid(name)?,
        "{}: `branch` '{name}' is not a valid branch name",
        descriptor.display()
    );
    ensure!(
        !crate::materialize::virtual_checkout::source::is_host_branch(name),
        "{}: `branch` cannot be a host/ branch, which over commit records on",
        descriptor.display()
    );
    Ok(())
}
