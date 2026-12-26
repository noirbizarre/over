//! Materialization backends (#108).
//!
//! [`crate::plan::Plan`] classifies and executes each
//! [`DesiredEntry`](crate::desired::DesiredEntry) by asking exactly one
//! [`Materializer`] backend, chosen by [`materializer`] from the entry's
//! [`MaterializationIntent`](crate::desired::MaterializationIntent). `Plan`
//! itself never knows about concrete `actions::fs`/`actions::symlink` types,
//! nor (eventually) about Git — that lives entirely in the backends here.
//!
//! ```text
//! DesiredEntry (intent)
//!       ↓
//! materializer()              — routes by intent to one backend
//!       ↓
//! Materializer::classify      — read-only actual-state inspection
//!       ↓
//! Materializer::materialize   — concrete filesystem/Git changes
//! ```
//!
//! There is an encrypted whole-file backend (#62), whose intent holds only a
//! ciphertext recipe. Other backends are [`PartialFileMaterializer`]
//! (#66, [`MaterializationIntent::PartialFile`](crate::desired::MaterializationIntent::PartialFile)),
//! [`SymlinkMaterializer`] (directory scaffolds and ordinary file/directory links),
//! the specialized rendered and ephemeral file backends, and
//! [`CheckoutMaterializer`] (#110), which owns
//! [`MaterializationIntent::Checkout`](crate::desired::MaterializationIntent::Checkout) —
//! ensuring a git checkout/worktree is present and configured, exactly like
//! `actions::git::clone_repositories` already does — and
//! [`VirtualCheckoutMaterializer`] (#141), which owns
//! [`MaterializationIntent::VirtualCheckout`](crate::desired::MaterializationIntent::VirtualCheckout):
//! an overlay's own tracked files materialized with no `.git` at the
//! target, backed by the overlay's own source repository (see
//! [`virtual_checkout`]'s module doc and ADR-022 for how this differs from
//! `Checkout`). Neither `Checkout` nor `VirtualCheckout` implements
//! content-level bidirectional sync (fetch/merge/push, or local commit)
//! here: `Checkout` repositories are managed with ordinary Git, and virtual
//! checkouts with `over sync`/`over commit` (`crate::sync`, `crate::commit`),
//! separate, explicit operations — see
//! [ADR-014](https://github.com/noirbizarre/over/blob/main/docs/adr/014-bidirectional-checkout-synchronization.md).

mod checkout;
pub(crate) mod disposal;
pub(crate) mod encrypted;
pub(crate) mod ephemeral;
pub(crate) mod partial;
pub(crate) mod rendered;
pub(crate) mod symlink;
pub mod virtual_checkout;

use anyhow::Result;
use async_trait::async_trait;

use crate::desired::{DesiredEntry, MaterializationIntent};
use crate::exec::Ctx;
use crate::plan::{Operation, PlanStep};

pub use checkout::CheckoutMaterializer;
pub use partial::PartialFileMaterializer;
pub use symlink::SymlinkMaterializer;
pub use virtual_checkout::VirtualCheckoutMaterializer;

/// A materialization backend: owns both read-only actual-state inspection
/// and execution for the [`MaterializationIntent`] variants it
/// [`handles`](Materializer::handles).
///
/// `?Send`: `materialize` dispatches to `Box<dyn Action>` internally
/// ([`crate::exec::Action`] itself isn't `Send`-bound), and — like
/// `Plan::execute` before this issue — is only ever awaited inline, never
/// spawned onto another task.
#[async_trait(?Send)]
pub trait Materializer: Send + Sync {
    /// Inspect actual state and classify a single entry. Read-only — never
    /// mutates the filesystem (or any other backing store).
    fn classify(&self, entry: &DesiredEntry) -> Result<Operation>;

    /// Turn `Create`, `Conflict`, `Repair`, `NeedsUnlock`, or an unblocked
    /// `Migrate` step into concrete changes after plan validation.
    ///
    /// The plan handles `RepairMetadata` centrally, except that hard-link
    /// metadata repair also dispatches here to avoid mutating the source inode.
    /// Never called for `Noop`, `Deferred`, or blocked `Migrate` steps.
    async fn materialize(&self, ctx: Ctx, step: &PlanStep) -> Result<()>;
}

/// The backend that owns `intent`.
///
/// The match is exhaustive, so a new intent cannot compile without a backend.
pub fn materializer(intent: &MaterializationIntent) -> &'static dyn Materializer {
    use MaterializationIntent as Intent;
    match intent {
        Intent::Directory | Intent::SymlinkFile { .. } | Intent::SymlinkDirectory { .. } => {
            &SymlinkMaterializer
        }
        Intent::PartialFile { .. } => &PartialFileMaterializer,
        Intent::EphemeralFile(_) => &ephemeral::EphemeralMaterializer,
        Intent::RenderedFile(_) => &rendered::RenderedMaterializer,
        Intent::EncryptedFile(_) => &encrypted::EncryptedFileMaterializer,
        Intent::Checkout => &CheckoutMaterializer,
        Intent::VirtualCheckout | Intent::ScopedVirtualCheckout(_) => &VirtualCheckoutMaterializer,
    }
}
