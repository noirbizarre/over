use std::fmt;
use std::sync::LazyLock;

use choisir::theme::{DisplayRole, MinimalTheme, ThemeDecorator};
use clap::builder::styling;
use console::{StyledObject, style};

pub static TICK_CHARS_BRAILLE_4_6_DOWN: LazyLock<String> = LazyLock::new(|| String::from("⠶⢲⣰⣤⣆⡖"));
pub static TICK_CHARS_BRAILLE_4_6_UP: LazyLock<String> = LazyLock::new(|| String::from("⠛⠹⠼⠶⠧⠏"));
pub static BRAILLE_6: LazyLock<String> = LazyLock::new(|| String::from("⠿"));
pub static THIN_PROGRESS: LazyLock<String> = LazyLock::new(|| String::from("━>-"));
pub static THIN_DUAL_PROGRESS: LazyLock<String> = LazyLock::new(|| String::from("=>-"));
pub static DOTS_4: LazyLock<String> = LazyLock::new(|| String::from("::"));

pub fn white<D>(value: D) -> StyledObject<D> {
    style(value)
}
pub fn white_b<D>(value: D) -> StyledObject<D> {
    white(value).bold()
}
pub fn white_bi<D>(value: D) -> StyledObject<D> {
    white_b(value).italic()
}
pub fn cyan<D>(value: D) -> StyledObject<D> {
    style(value).cyan()
}
pub fn bold<D>(value: D) -> StyledObject<D> {
    style(value).bold()
}
pub fn dim<D>(value: D) -> StyledObject<D> {
    style(value).dim()
}
pub fn yellow<D>(value: D) -> StyledObject<D> {
    style(value).yellow()
}
pub fn green<D>(value: D) -> StyledObject<D> {
    style(value).green()
}
pub fn red<D>(value: D) -> StyledObject<D> {
    style(value).red()
}

// Semantic roles reserve foreground colors for identities and diagnostic severity.
pub fn heading<D>(value: D) -> StyledObject<D> {
    style(value).white().bold()
}
pub fn key<D>(value: D) -> StyledObject<D> {
    style(value).white().bold()
}
pub fn path<D: fmt::Display>(value: D) -> StyledObject<String> {
    style(crate::utils::short_path(&value.to_string())).blue()
}
pub fn overlay<D>(value: D) -> StyledObject<D> {
    cyan(value)
}
pub fn repository<D: fmt::Display>(value: D) -> StyledObject<String> {
    style(crate::utils::short_path(&value.to_string())).blue()
}
pub fn mode<D>(value: D) -> StyledObject<D> {
    style(value)
}
pub fn annotation<D>(value: D) -> StyledObject<D> {
    dim(value)
}

#[derive(Debug, Clone, Copy)]
pub enum Severity {
    Success,
    Warning,
    Error,
}

pub fn severity<D>(value: D, severity: Severity) -> StyledObject<D> {
    match severity {
        Severity::Success => green(value),
        Severity::Warning => yellow(value),
        Severity::Error => red(value),
    }
}

static DIALOG_BASE: LazyLock<MinimalTheme> = LazyLock::new(MinimalTheme::default);

/// Direct Dialoguer passwords need their own display hooks; choisir transforms logical text separately.
pub fn dialog_theme() -> ThemeDecorator<'static> {
    ThemeDecorator::new(&*DIALOG_BASE)
        .on_password_prompt(|base, writer, prompt| {
            base.format_password_prompt(writer, &crate::utils::short_paths(prompt))
        })
        .on_password_selection(|base, writer, prompt| {
            // A fixed marker confirms input without disclosing the credential's length.
            base.format_input_prompt_selection(writer, &crate::utils::short_paths(prompt), "***")
        })
}

pub(crate) fn display_text(role: DisplayRole, text: &str) -> String {
    match role {
        DisplayRole::Question
        | DisplayRole::OptionLabel
        | DisplayRole::DefaultPreview
        | DisplayRole::AcceptedAnswer => crate::utils::short_paths(text),
        _ => text.to_owned(),
    }
}

pub fn clap_styles() -> styling::Styles {
    styling::Styles::plain()
        .header(styling::AnsiColor::Cyan.on_default().bold())
        .usage(styling::AnsiColor::Cyan.on_default().bold())
        .literal(styling::AnsiColor::Green.on_default().bold())
        .error(styling::AnsiColor::Red.on_default().bold())
}

#[cfg(test)]
mod tests {
    use dialoguer::theme::Theme;

    use super::dialog_theme;

    #[test]
    fn password_completion_uses_a_fixed_mask() {
        let mut rendered = String::new();
        dialog_theme()
            .format_password_prompt_selection(&mut rendered, "Passphrase")
            .unwrap();
        assert_eq!(console::strip_ansi_codes(&rendered), "Passphrase · ***");
    }
}
