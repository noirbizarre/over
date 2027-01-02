use std::fmt;
use std::sync::LazyLock;

use choisir::theme::{MinimalTheme, ThemeDecorator};
use clap::builder::styling;
use console::{StyledObject, style};
use console_colors::{ColorLevel, Source, Stream};

pub static TICK_CHARS_BRAILLE_4_6_DOWN: LazyLock<String> = LazyLock::new(|| String::from("⠶⢲⣰⣤⣆⡖"));
// Same bar as the `choisir` command, whose library does not export it. The remainder differs by
// shape as well as color, so the position stays readable without colors.
pub static THIN_PROGRESS: LazyLock<String> = LazyLock::new(|| String::from("━╸┅"));

pub fn white<D>(value: D) -> StyledObject<D> {
    style(value)
}
pub fn white_b<D>(value: D) -> StyledObject<D> {
    white(value).bold()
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

/// Plain base style for text drawn on stderr. Building it for stderr makes the
/// colors follow stderr's own capability, so a redirected stdout cannot switch
/// colors on or off for an interactive frame (and the reverse).
pub fn stderr() -> console::Style {
    console::Style::new().for_stderr()
}

/// Apply the detected color support to every value styled with `console`.
///
/// `console` reads fewer environment variables than `console-colors` and gives them another
/// precedence, so its own detection must not decide. Call it after recording the
/// `--color` or `--no-color` choice, and before the first output.
pub(crate) fn apply_color_support() {
    let stdout = console_colors::detect_stream(Stream::Stdout);
    let stderr = console_colors::detect_stream(Stream::Stderr);
    console::set_colors_enabled(stdout.has_color());
    console::set_colors_enabled_stderr(stderr.has_color());
    console::set_true_colors_enabled(stdout.level() == ColorLevel::TrueColor);
    console::set_true_colors_enabled_stderr(stderr.level() == ColorLevel::TrueColor);
}

/// Whether output written to `stream` is colored.
pub(crate) fn colors_enabled(stream: Stream) -> bool {
    match stream {
        Stream::Stdout => console::colors_enabled(),
        Stream::Stderr => console::colors_enabled_stderr(),
    }
}

/// The choice made with `--color` or `--no-color`, for Git commands that print directly.
///
/// `None` without an option: Git then follows its own `color.*` settings.
pub(crate) fn color_option() -> Option<bool> {
    let support = console_colors::detect_stream(Stream::Stdout);
    (support.source() == Source::Choice).then(|| support.has_color())
}

// Semantic roles reserve foreground colors for identities and diagnostic severity.
pub fn heading<D>(value: D) -> StyledObject<D> {
    style(value).white().bold()
}
pub fn key<D>(value: D) -> StyledObject<D> {
    style(value).white().bold()
}
/// A git setting as `<key> = <value>`: the key keeps the identity style of
/// [`key`], the value is magenta so the two stay distinguishable in a long list.
pub fn config<K: fmt::Display, V: fmt::Display>(name: K, value: V) -> String {
    format!(
        "{} = {}",
        key(label(&name.to_string())),
        style(label(&value.to_string())).magenta()
    )
}
pub fn command<D>(value: D) -> StyledObject<D> {
    style(value).magenta().italic()
}
/// A commit identifier in a history listing. History lines are mostly commit
/// content rather than reports, so identifiers get a color of their own
/// instead of the semantic roles above.
pub fn commit_id<D>(value: D) -> StyledObject<D> {
    style(value).magenta()
}
/// The type of a Conventional Commit subject (`fix` in `fix(log): ...`).
pub fn commit_type<D>(value: D) -> StyledObject<D> {
    style(value).blue().bold()
}
/// The scope of a Conventional Commit subject (`log` in `fix(log): ...`).
pub fn commit_scope<D>(value: D) -> StyledObject<D> {
    style(value).cyan()
}
/// A branch or `HEAD` label next to a commit in a history listing.
pub fn branch_ref<D>(value: D) -> StyledObject<D> {
    style(value).green()
}
/// A tag label next to a commit in a history listing.
pub fn tag_ref<D>(value: D) -> StyledObject<D> {
    style(value).yellow()
}
pub fn path<D: fmt::Display>(value: D) -> StyledObject<String> {
    style(label(&crate::utils::short_path(&value.to_string()))).blue()
}
pub fn overlay<D: fmt::Display>(value: D) -> StyledObject<String> {
    let value = value.to_string();
    cyan(if value.is_empty() {
        ".".into()
    } else {
        label(&value)
    })
}
pub fn repository<D: fmt::Display>(value: D) -> StyledObject<String> {
    path(value)
}

// Error contexts often quote filesystem paths before they reach the UI.
// Only recognize absolute paths delimited by quotes, leaving other text intact.
pub(crate) fn paths_in_error(text: &str, stderr: bool) -> String {
    let mut result = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('\'') {
        result.push_str(&rest[..start]);
        rest = &rest[start + 1..];
        let Some(end) = rest.find('\'') else {
            result.push('\'');
            result.push_str(rest);
            return result;
        };
        let value = &rest[..end];
        if std::path::Path::new(value).is_absolute() {
            let styled = path(value);
            if stderr {
                result.push_str(&styled.for_stderr().to_string());
            } else {
                result.push_str(&styled.to_string());
            }
        } else {
            result.push('\'');
            result.push_str(value);
            result.push('\'');
        }
        rest = &rest[end + 1..];
    }
    result.push_str(rest);
    result
}

#[cfg(test)]
mod config_tests {
    #[test]
    fn a_config_setting_is_rendered_as_key_equals_value() {
        assert_eq!(
            console::strip_ansi_codes(&super::config("core.bare", "false")),
            "core.bare = false"
        );
    }

    #[test]
    fn terminal_control_sequences_in_a_config_value_are_neutralized() {
        let rendered = super::config("user.name", "a\u{1b}[31mb\nc");
        assert!(!console::strip_ansi_codes(&rendered).contains('\u{1b}'));
        assert!(!rendered.contains('\n'));
    }
}

#[cfg(test)]
mod path_error_tests {
    #[test]
    fn quoted_absolute_paths_are_abbreviated_without_changing_other_quoted_text() {
        let home = dirs::home_dir().unwrap();
        let input = format!("failed '{}' for 'value'", home.join("a file").display());
        let output = super::paths_in_error(&input, false);
        assert_eq!(
            console::strip_ansi_codes(&output),
            format!(
                "failed {} for 'value'",
                std::path::Path::new("~").join("a file").display()
            )
        );
    }
}

/// Treat a terminal label as data before adding any trusted styling.
pub(crate) fn label(value: &str) -> String {
    console::strip_ansi_codes(value)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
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

pub fn dialog_theme() -> ThemeDecorator<'static> {
    ThemeDecorator::new(&*DIALOG_BASE)
}

/// The colors of `--help`, shared with the other projects rendered from the template.
///
/// ANSI palette colors rather than RGB, so they follow the terminal's theme.
/// Errors keep clap's own colors.
pub fn clap_styles() -> styling::Styles {
    styling::Styles::styled()
        .header(styling::AnsiColor::Yellow.on_default().bold())
        .usage(styling::AnsiColor::Yellow.on_default().bold())
        .literal(styling::AnsiColor::Cyan.on_default().bold())
        .placeholder(styling::AnsiColor::Magenta.on_default())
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
        assert_eq!(console::strip_ansi_codes(&rendered), "Passphrase · •••");
    }
}
