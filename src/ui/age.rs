//! Terminal interaction for standard Age plugins and encrypted identity files.

use std::io::IsTerminal;

use age::secrecy::SecretString;
use zeroize::Zeroizing;

use crate::crypt::age::InteractionError;
use crate::ui::prompt::{CredentialContext, Prompts};

#[derive(Clone, Default)]
pub struct Callbacks {
    context: CredentialContext,
}

impl Callbacks {
    pub(crate) fn with_context(context: CredentialContext) -> Self {
        Self { context }
    }

    fn label(&self, description: &str) -> String {
        // Sanitize plugin text before adding our trusted terminal styling.
        self.context.label(&safe(description))
    }
}

fn safe(text: &str) -> String {
    // Plugin messages are untrusted terminal data, not terminal escape sequences.
    text.chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(4096)
        .collect()
}

fn available() -> bool {
    let available = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    if !available {
        diagnostic(InteractionError::Unavailable);
    }
    available
}

fn diagnostic(error: InteractionError) {
    let message = error.to_string();
    // Choisir has released its lifecycle guard before caller diagnostics run.
    super::progress::with_output(|| eprintln!("{message}"));
}

fn terminal_result<T, E>(result: Result<T, E>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(_) => {
            // Raw UI errors can contain terminal input; report availability without echoing it.
            diagnostic(InteractionError::Failed);
            None
        }
    }
}

fn prompt_result<T>(result: dialoguer::Result<T>) -> Option<T> {
    result.map_err(|error| diagnostic(prompt_error(error))).ok()
}

pub(crate) fn prompt_error(error: dialoguer::Error) -> InteractionError {
    let dialoguer::Error::IO(error) = error;
    // Only a structured interruption establishes cancellation; never inspect error text.
    if error.kind() == std::io::ErrorKind::Interrupted {
        InteractionError::Cancelled
    } else {
        InteractionError::Failed
    }
}

pub(crate) fn choisir_error(error: choisir::Error) -> InteractionError {
    // Classify cancellation without echoing terminal input or plugin-provided text.
    match error.kind() {
        choisir::ErrorKind::Cancelled => InteractionError::Cancelled,
        _ => InteractionError::Failed,
    }
}

impl age::Callbacks for Callbacks {
    fn display_message(&self, message: &str) {
        let pause = super::progress::pause();
        if pause.is_err() {
            eprintln!("Could not suspend progress output for the Age plugin message");
        }
        // Device insertion/touch instructions remain essential even if progress suspension fails.
        eprintln!("{}", self.label(message));
    }

    fn confirm(&self, message: &str, yes: &str, no: Option<&str>) -> Option<bool> {
        if !available() {
            return None;
        }
        let question = self.label(message);
        let prompts = Prompts::for_question(&question);
        let labels = [safe(yes), safe(no.unwrap_or("Cancel"))];
        let selection = {
            prompts
                .select()
                .with_prompt(&question)
                .items(labels.iter().enumerate())
                .default(1)
                .interact_opt()
                .map_err(|error| diagnostic(choisir_error(error)))
                .ok()?
        };
        if selection != Some(0) {
            diagnostic(InteractionError::Cancelled);
        }
        selection.map(|selection| selection == 0)
    }

    fn request_public_string(&self, description: &str) -> Option<String> {
        if !available() {
            return None;
        }
        let question = self.label(description);
        let prompts = Prompts::for_question(&question);
        prompts
            .input()
            .with_prompt(&question)
            .interact_text()
            .map_err(|error| diagnostic(choisir_error(error)))
            .ok()
    }

    fn request_passphrase(&self, description: &str) -> Option<SecretString> {
        if !available() {
            return None;
        }
        let _pause = terminal_result(super::progress::pause())?;
        let input = Zeroizing::new(prompt_result(
            dialoguer::Password::with_theme(&super::style::dialog_theme())
                .with_prompt(self.label(description))
                .interact(),
        )?);
        Some(SecretString::new(input.as_str().into()))
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::{choisir_error, prompt_error};
    use crate::crypt::age::{InteractionError, interaction_error};

    #[test]
    fn plugin_escape_sequences_cannot_override_the_secret_context() {
        let callbacks = super::Callbacks::with_context(
            crate::ui::prompt::CredentialContext::for_secret("token"),
        );
        let label = callbacks.label("Device PIN\x1b[2J");
        assert!(!label.contains("\x1b[2J"));
        assert_eq!(
            console::strip_ansi_codes(&label),
            "Device PIN[2J (secret token)"
        );
        assert_eq!(
            super::Callbacks::default().label("Device PIN"),
            "Device PIN"
        );
    }

    #[test]
    fn plugin_prompts_identify_repository_unlocking() {
        let callbacks =
            super::Callbacks::with_context(crate::ui::prompt::CredentialContext::Unlock);
        assert_eq!(
            console::strip_ansi_codes(&callbacks.label("Device PIN")),
            "Device PIN (unlock)"
        );
    }

    #[rstest]
    #[case(std::io::ErrorKind::Interrupted, "cancelled or denied")]
    #[case(std::io::ErrorKind::Other, "unavailable or cancelled")]
    fn terminal_errors_preserve_only_structured_safe_outcomes(
        #[case] kind: std::io::ErrorKind,
        #[case] category: &str,
    ) {
        let error = prompt_error(dialoguer::Error::from(std::io::Error::new(
            kind,
            "private-input-sentinel",
        )));
        let message = interaction_error(&anyhow::Error::new(error)).to_string();
        assert!(message.contains(category));
        assert!(!message.contains("sentinel"));
        let unknown = anyhow::anyhow!("private-input-sentinel");
        assert_eq!(
            interaction_error(&unknown).to_string(),
            InteractionError::Failed.to_string()
        );
    }

    #[test]
    fn choisir_errors_preserve_cancellation_without_disclosing_terminal_input() {
        assert!(matches!(
            choisir_error(choisir::Error::Cancelled),
            InteractionError::Cancelled
        ));
        let error = choisir::Error::Io(std::io::Error::other("private-input-sentinel"));
        let message = choisir_error(error).to_string();
        assert_eq!(message, InteractionError::Failed.to_string());
        assert!(!message.contains("sentinel"));
    }

    #[rstest]
    #[case(choisir::Error::NotTerminal)]
    #[case(choisir::Error::Configuration("private-input-sentinel".to_owned()))]
    #[case(choisir::Error::InputConfiguration("private-input-sentinel".to_owned()))]
    #[case(choisir::Error::LifecycleAcquisition("private-input-sentinel".to_owned()))]
    fn choisir_input_failures_only_report_a_safe_category(#[case] error: choisir::Error) {
        assert_eq!(
            choisir_error(error).to_string(),
            InteractionError::Failed.to_string()
        );
    }
}
