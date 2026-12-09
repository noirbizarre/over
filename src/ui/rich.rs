//! Terminal text whose emphasized parts are declared where the text is built.
//!
//! Callers name each part's role (configuration key, command) up front, so
//! nothing has to search finished text for markers before printing it.

use std::fmt;

use super::style;

/// One part of a [`Rich`] text, with the role that decides how it is styled.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Span {
    Text(String),
    Key(String),
    Command(String),
}

/// A configuration key, such as `uses` or `hooks.install`.
pub(crate) fn config_key(value: impl fmt::Display) -> Span {
    Span::Key(value.to_string())
}

/// A command a user can run, such as `over apply`.
pub(crate) fn command(value: impl fmt::Display) -> Span {
    Span::Command(value.to_string())
}

impl From<&str> for Span {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl From<&String> for Span {
    fn from(value: &String) -> Self {
        Self::Text(value.clone())
    }
}

impl From<String> for Span {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

/// A sequence of [`Span`]s.
#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Rich(Vec<Span>);

impl Rich {
    pub(crate) fn from_parts(parts: impl IntoIterator<Item = Span>) -> Self {
        Self(parts.into_iter().collect())
    }

    /// Place `self` after `prefix`, keeping every span's role.
    pub(crate) fn prefixed(self, prefix: Rich) -> Self {
        Self(prefix.0.into_iter().chain(self.0).collect())
    }

    /// The text with every key and command wrapped in backticks.
    ///
    /// JSON output and tests rely on this form, so it never carries styling.
    pub(crate) fn plain(&self) -> String {
        self.0
            .iter()
            .map(|span| match span {
                Span::Text(text) => text.clone(),
                Span::Key(text) | Span::Command(text) => format!("`{text}`"),
            })
            .collect()
    }
}

impl From<&str> for Rich {
    fn from(value: &str) -> Self {
        Self(vec![value.into()])
    }
}

impl From<&String> for Rich {
    fn from(value: &String) -> Self {
        Self(vec![value.into()])
    }
}

impl From<String> for Rich {
    fn from(value: String) -> Self {
        Self(vec![value.into()])
    }
}

impl fmt::Display for Rich {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for span in &self.0 {
            match span {
                Span::Text(text) => f.write_str(text)?,
                Span::Key(text) => write!(f, "{}", style::key(text))?,
                Span::Command(text) => write!(f, "{}", style::command(text))?,
            }
        }
        Ok(())
    }
}

/// Something [`rich!`] can append: text, one [`Span`], or another [`Rich`].
pub(crate) trait Part {
    fn push_into(self, spans: &mut Vec<Span>);
}

impl Part for Span {
    fn push_into(self, spans: &mut Vec<Span>) {
        spans.push(self);
    }
}

impl Part for &str {
    fn push_into(self, spans: &mut Vec<Span>) {
        spans.push(self.into());
    }
}

impl Part for String {
    fn push_into(self, spans: &mut Vec<Span>) {
        spans.push(self.into());
    }
}

impl Part for Rich {
    fn push_into(self, spans: &mut Vec<Span>) {
        spans.extend(self.0);
    }
}

impl Part for &Rich {
    fn push_into(self, spans: &mut Vec<Span>) {
        spans.extend(self.0.iter().cloned());
    }
}

/// Build a [`Rich`] from text, [`config_key`], [`command`] and other [`Rich`] parts.
macro_rules! rich {
    ($($part:expr),* $(,)?) => {{
        #[allow(unused_mut)]
        let mut spans = Vec::new();
        $($crate::ui::rich::Part::push_into($part, &mut spans);)*
        $crate::ui::rich::Rich::from_parts(spans)
    }};
}
pub(crate) use rich;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_style_their_parts_while_the_plain_form_keeps_backticks() {
        let text = rich![
            "run ",
            command("over apply"),
            " to set ",
            config_key("uses")
        ];
        assert_eq!(text.plain(), "run `over apply` to set `uses`");
        assert_eq!(
            text.to_string(),
            format!(
                "run {} to set {}",
                style::command("over apply"),
                style::key("uses")
            )
        );
    }

    #[test]
    fn a_plain_string_with_backticks_is_shown_as_written() {
        let text = Rich::from("upstream said `x`");
        assert_eq!(text.to_string(), "upstream said `x`");
    }
}
