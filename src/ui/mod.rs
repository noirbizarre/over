pub mod age;
pub mod emojis;
pub mod json;
pub(crate) mod patch;
pub mod progress;
pub(crate) mod prompt;
pub mod style;

pub mod log;

pub use log::{display_error, info, init_tracing, literal, warn};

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
