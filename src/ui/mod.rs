pub mod age;
pub mod emojis;
pub mod json;
pub(crate) mod patch;
pub mod progress;
pub mod style;

pub mod log;

pub use log::{display_error, info, init_tracing, literal, warn};

/// Give longer commit questions their own line without manually managing editor redraws.
pub(crate) fn message_input(question: &str) -> anyhow::Result<String> {
    Ok(
        choisir::Input::<String>::with_theme(&style::DialogTheme::default())
            .with_prompt(question)
            .layout(choisir::PromptLayout {
                input_position: choisir::InputPosition::Below,
                ..Default::default()
            })
            .allow_empty(true)
            .interact_text()?,
    )
}
