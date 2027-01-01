//! A git-based file overlay manager (dotfiles as overlays)
//!
//! The engine lives here; `src/main.rs` (the `over` binary) is a thin CLI
//! over it.

pub mod actions;
pub mod applied;
pub mod cli;
pub mod commit;
pub mod crypt;
pub(crate) mod deploy;
pub mod desired;
pub(crate) mod diff;
pub mod doctor;
mod document_edit;
pub mod editor;
pub mod exec;
pub mod git_config;
pub mod git_exclude;
pub mod hooks;
pub mod lint;
pub mod materialize;
pub mod memo;
mod mount;
pub mod overlays;
pub mod plan;
pub(crate) mod reporting;
pub mod restore;
pub mod secrets;
pub mod selection;
pub mod stage;
pub mod status;
pub mod sync;
pub mod target_fs;
#[cfg(test)]
pub(crate) mod test_support;
pub mod ui;
pub mod unapply;
pub mod xdg;

pub mod utils;
