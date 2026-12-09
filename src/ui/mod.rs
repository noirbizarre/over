pub mod age;
pub(crate) mod diagnostic;
pub mod emojis;
pub mod json;
pub(crate) mod patch;
pub mod progress;
pub(crate) mod prompt;
pub(crate) mod rich;
pub mod style;

pub mod log;

pub use log::{display_error, info, init_tracing, literal, warn};

pub(crate) fn commit_summary(overlay: &str, changes: &[crate::commit::PendingChange]) -> String {
    use crate::materialize::virtual_checkout::git::FileChangeKind;

    let mut lines = vec![
        format!(
            "{} {}",
            emojis::PENCIL,
            style::heading("Changes to be committed:").for_stderr()
        ),
        format!("  {}:", style::overlay(overlay).for_stderr()),
    ];
    for change in changes {
        let symbol = match change.kind {
            FileChangeKind::Added => "A",
            FileChangeKind::Modified => "M",
            FileChangeKind::Deleted => "D",
        };
        let path = crate::utils::short_path(&change.path.to_string_lossy());
        let state = if change.staged { "staged" } else { "unstaged" };
        lines.push(format!(
            "    {symbol} {} ({state})",
            style::path(path).for_stderr()
        ));
    }
    lines.push("Commit message".into());
    lines.join("\n")
}

/// Give longer commit questions their own line without manually managing editor redraws.
pub(crate) fn message_input(question: &str) -> anyhow::Result<String> {
    let prompts = prompt::Prompts::for_input_below(question);
    Ok(prompts
        .input::<String>()
        .layout(choisir::PromptLayout {
            input_position: choisir::InputPosition::Below,
            keybindings_position: choisir::ContextPosition::Hidden,
            ..Default::default()
        })
        .allow_empty(true)
        .interact_text()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commit::PendingChange;
    use crate::materialize::virtual_checkout::git::FileChangeKind;

    #[test]
    fn commit_summary_identifies_change_kinds_and_selected_versions() {
        let changes = [
            PendingChange {
                path: "/tmp/added".into(),
                kind: FileChangeKind::Added,
                staged: true,
            },
            PendingChange {
                path: "/tmp/modified".into(),
                kind: FileChangeKind::Modified,
                staged: false,
            },
            PendingChange {
                path: "/tmp/deleted".into(),
                kind: FileChangeKind::Deleted,
                staged: true,
            },
        ];
        let summary = commit_summary("apps/kitty", &changes);
        let rendered = console::strip_ansi_codes(&summary);
        assert!(rendered.contains("apps/kitty:\n    A /tmp/added (staged)\n    M /tmp/modified (unstaged)\n    D /tmp/deleted (staged)\nCommit message"), "{rendered}");
    }
}
