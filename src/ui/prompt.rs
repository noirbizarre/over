//! Shared presentation and resource ownership for interactive widgets.

use choisir::theme::ThemeDecorator;
use choisir::{Confirm, ConfirmPosition, Input, MultiSelect, PromptLayout, PromptSession, Select};

#[derive(Clone, Default)]
pub(crate) enum CredentialContext {
    #[default]
    Unspecified,
    Unlock,
    Secrets {
        names: String,
        batch: bool,
    },
}

impl CredentialContext {
    pub(crate) fn for_secret(name: &str) -> Self {
        Self::Secrets {
            names: name.to_owned(),
            batch: false,
        }
    }

    pub(crate) fn for_secrets(names: &[String]) -> Self {
        if names.len() == 1 {
            return Self::for_secret(&names[0]);
        }
        Self::Secrets {
            names: names.join(", "),
            batch: true,
        }
    }

    pub(crate) fn label(&self, description: &str) -> String {
        match self {
            Self::Secrets { names, batch } => format!(
                "{description} ({} {})",
                if *batch { "secrets" } else { "secret" },
                super::style::yellow(super::style::label(names)).for_stderr()
            ),
            Self::Unlock => format!(
                "{description} ({})",
                super::style::yellow("unlock").for_stderr()
            ),
            Self::Unspecified => description.to_owned(),
        }
    }
}

pub(crate) struct Prompts {
    theme: ThemeDecorator<'static>,
    session: PromptSession<'static>,
}

impl Default for Prompts {
    fn default() -> Self {
        Self {
            theme: super::style::dialog_theme(),
            session: PromptSession::new(super::progress::pause),
        }
    }
}

impl Prompts {
    pub(crate) fn for_overlay_selection() -> Self {
        Self {
            theme: super::style::dialog_theme().on_select_item(|base, writer, label, active| {
                // Choisir can add its own search highlighting before the item hook.
                let label = console::style(label).cyan().for_stderr().to_string();
                base.format_select_prompt_item(writer, &label, active)
            }),
            ..Self::default()
        }
    }

    pub(crate) fn for_question(question: &str) -> Self {
        Self::with_heading(question, false)
    }

    pub(crate) fn for_input_below(question: &str) -> Self {
        Self::with_heading(question, true)
    }

    fn with_heading(question: &str, input_below: bool) -> Self {
        // Leave the logical question empty. Choisir owns the suffix (including the
        // confirmation boundary); the theme supplies the already composed heading.
        let question = question.to_owned();
        let heading = move |suffix: &str| format!("{question}{suffix}");
        let select = heading.clone();
        let select_selection = heading.clone();
        let input = heading.clone();
        let input_selection = heading.clone();
        let confirm = heading.clone();
        Self {
            theme: super::style::dialog_theme()
                .on_select_prompt(move |base, writer, prompt| {
                    base.format_select_prompt(writer, &select(prompt))
                })
                .on_select_selection(move |base, writer, prompt, selection| {
                    base.format_select_prompt_selection(
                        writer,
                        &select_selection(prompt),
                        selection,
                    )
                })
                .on_input_prompt(move |base, writer, prompt, default| {
                    let mut heading = input(prompt);
                    // An empty logical question does not trigger Choisir's line break.
                    if input_below && !heading.ends_with('\n') {
                        heading.push('\n');
                    }
                    base.format_input_prompt(writer, &heading, default)
                })
                .on_input_selection(move |base, writer, prompt, selection| {
                    base.format_input_prompt_selection(writer, &input_selection(prompt), selection)
                })
                .on_confirm_prompt(move |base, writer, prompt, default| {
                    base.format_confirm_prompt(writer, &confirm(prompt), default)
                })
                .on_confirm_selection(move |base, writer, prompt, selection| {
                    base.format_confirm_prompt_selection(writer, &heading(prompt), selection)
                }),
            ..Self::default()
        }
    }

    pub(crate) fn input<T>(&self) -> Input<'_, T> {
        Input::with_theme(&self.theme).prompt_session(&self.session)
    }

    pub(crate) fn select<T>(&self) -> Select<'_, T> {
        Select::new()
            .with_theme(&self.theme)
            .prompt_session(&self.session)
            .page_navigation(true)
            // Choisir leaves j/k as query text whenever a caller enables search.
            .vim_navigation(true)
    }

    pub(crate) fn multi_select<T>(&self) -> MultiSelect<'_, T> {
        MultiSelect::new()
            .with_theme(&self.theme)
            .prompt_session(&self.session)
            .page_navigation(true)
            .vim_navigation(true)
    }

    pub(crate) fn confirm(&self) -> Confirm<'_> {
        Confirm::with_theme(&self.theme)
            .prompt_session(&self.session)
            .layout(PromptLayout {
                confirm_position: ConfirmPosition::Below,
                ..Default::default()
            })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use choisir::testing::{Key, OutputOperation, ScriptSession, ScriptStep};
    use choisir::{DefaultDisplay, ErrorKind, InputPosition, SearchMode};
    use rstest::rstest;

    use super::*;

    #[test]
    fn themed_questions_keep_label_colors_without_replaying_label_controls() {
        let question = format!(
            "Remove {} from {}?",
            super::super::style::overlay("apps/demo\x1b[2J")
                .for_stderr()
                .force_styling(true),
            super::super::style::path("/repo")
                .for_stderr()
                .force_styling(true),
        );
        let prompts = Prompts::for_question(&question);
        let mut session = ScriptSession::new([Key::Enter]);
        assert!(
            !prompts
                .confirm()
                .default(false)
                .interact_with_session(&mut session)
                .unwrap()
        );
        let transcript = session.transcript();
        let rows = transcript[0].frames()[0].rows().join("\n");
        assert!(rows.contains("\x1b[36mapps/demo\x1b["), "{rows:?}");
        assert!(rows.contains("\x1b[34m/repo\x1b["), "{rows:?}");
        assert!(!rows.contains("\x1b[2J"));
        session.assert_finished().unwrap();
    }

    #[test]
    fn shared_confirmations_keep_buttons_below_the_question() {
        let prompts = Prompts::default();
        let mut session = ScriptSession::new([Key::Enter]);
        assert!(
            !prompts
                .confirm()
                .with_prompt("Continue?")
                .default(false)
                .interact_with_session(&mut session)
                .unwrap()
        );
        let transcript = session.transcript();
        let rows = transcript[0].frames()[0].plain_rows();
        let question = rows
            .iter()
            .position(|row| row.contains("Continue?"))
            .unwrap();
        let buttons = rows
            .iter()
            .position(|row| row.contains("Yes") && row.contains("No"))
            .unwrap();
        assert!(question < buttons, "{rows:?}");
        assert!(rows.iter().all(|row| !row.contains('\u{1e}')));
        session.assert_finished().unwrap();
    }

    #[test]
    fn shared_navigation_keeps_vim_keys_out_of_typeahead() {
        let prompts = Prompts::default();
        let mut session = ScriptSession::new([
            Key::Char('j'),
            Key::Enter,
            Key::Char('j'),
            Key::Char('k'),
            Key::Enter,
        ]);
        assert_eq!(
            prompts
                .select()
                .items([(0, "First"), (1, "Second")])
                .interact_with_session(&mut session)
                .unwrap(),
            1
        );
        assert_eq!(
            prompts
                .select()
                .search(SearchMode::Typeahead)
                .items([(0, "jk-match"), (1, "Other")])
                .interact_with_session(&mut session)
                .unwrap(),
            0
        );
        session.assert_finished().unwrap();
    }

    #[test]
    fn shared_list_builders_enable_viewport_navigation() {
        let prompts = Prompts::default();
        let mut session = ScriptSession::new([
            Key::PageDown,
            Key::Enter,
            Key::PageDown,
            Key::Char(' '),
            Key::Enter,
        ])
        .with_dimensions(8, 80)
        .unwrap();
        let selected = prompts
            .select()
            .items((0..30).map(|index| (index, format!("Item {index}"))))
            .interact_with_session(&mut session)
            .unwrap();
        assert!(selected > 0 && selected < 29);
        let checked = prompts
            .multi_select()
            .items((0..30).map(|index| (index, format!("Item {index}"))))
            .interact_with_session(&mut session)
            .unwrap();
        assert_eq!(checked.len(), 1);
        assert!(checked[0] > 0 && checked[0] < 29);
        session.assert_finished().unwrap();
    }

    #[rstest]
    #[case(DefaultDisplay::Hint)]
    #[case(DefaultDisplay::Ghost)]
    fn displayed_defaults_keep_the_original_value_and_below_editor_position(
        #[case] mode: DefaultDisplay,
    ) {
        let Some(home) = dirs::home_dir() else { return };
        let path = home.join("identity.txt").display().to_string();
        let prompts = Prompts::default();
        let mut session = ScriptSession::new([Key::Enter]);
        let returned = prompts
            .input::<String>()
            .with_prompt("Identity")
            .default(path.clone())
            .display_text(&|role, value| match role {
                choisir::theme::DisplayRole::DefaultPreview => crate::utils::short_path(value),
                _ => value.to_owned(),
            })
            .layout(PromptLayout {
                input_default_display: mode,
                input_position: InputPosition::Below,
                ..Default::default()
            })
            .interact_with_session(&mut session)
            .unwrap();
        assert_eq!(returned, path);
        let transcript = session.transcript();
        let frame = &transcript[0].frames()[0];
        let expected = format!("~{}identity.txt", std::path::MAIN_SEPARATOR);
        assert!(frame.plain_rows().join("\n").contains(&expected));
        assert!(frame.cursor().unwrap().row() > 0);
        session.assert_finished().unwrap();
    }

    #[test]
    fn abbreviated_choice_labels_retain_their_original_search_source() {
        let Some(home) = dirs::home_dir() else { return };
        let query = home.display().to_string();
        let label = home.join("over-source").display().to_string();
        let prompts = Prompts::default();
        let mut session = ScriptSession::new(query.chars().map(Key::Char).chain([Key::Enter]));
        let returned = prompts
            .select()
            .with_prompt("Pick a source")
            .search(SearchMode::Typeahead)
            .display_text(&|role, value| match role {
                choisir::theme::DisplayRole::OptionLabel => crate::utils::short_path(value),
                _ => value.to_owned(),
            })
            .items([(7, label), (9, "Unrelated".to_owned())])
            .report(false)
            .interact_with_session(&mut session)
            .unwrap();
        assert_eq!(returned, 7);
        let transcript = session.transcript();
        assert!(
            transcript[0]
                .frames()
                .last()
                .unwrap()
                .plain_rows()
                .join("\n")
                .contains('~')
        );
        assert!(!transcript[0].operations().iter().any(|record| {
            matches!(record.operation(), OutputOperation::WriteLine(text) if text.contains("Pick a source ·"))
        }));
        session.assert_finished().unwrap();
    }

    struct Released(Rc<Cell<usize>>);

    impl Drop for Released {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn every_shared_widget_acquires_and_releases_its_lifecycle_guard() {
        let acquisitions = Rc::new(Cell::new(0));
        let releases = Rc::new(Cell::new(0));
        let counts = acquisitions.clone();
        let dropped = releases.clone();
        let prompts = Prompts {
            session: PromptSession::new(move || {
                counts.set(counts.get() + 1);
                Ok::<_, std::io::Error>(Released(dropped.clone()))
            }),
            ..Prompts::default()
        };
        let mut session = ScriptSession::new([Key::Enter, Key::Enter, Key::Enter, Key::Enter]);
        prompts
            .input::<String>()
            .default("value".to_owned())
            .interact_with_session(&mut session)
            .unwrap();
        prompts
            .select()
            .item(1, "One")
            .interact_with_session(&mut session)
            .unwrap();
        prompts
            .multi_select()
            .item(1, "One")
            .interact_with_session(&mut session)
            .unwrap();
        prompts
            .confirm()
            .default(false)
            .interact_with_session(&mut session)
            .unwrap();
        assert_eq!(acquisitions.get(), 4);
        assert_eq!(releases.get(), 4);

        let mut failed = ScriptSession::from_steps([ScriptStep::ReadError(std::io::Error::other(
            "read failed",
        ))]);
        assert_eq!(
            prompts
                .select()
                .item(1, "One")
                .interact_with_session(&mut failed)
                .unwrap_err()
                .kind(),
            ErrorKind::Io
        );
        let mut cancelled = ScriptSession::new([Key::Escape]);
        assert!(
            prompts
                .input::<String>()
                .interact_with_session_opt(&mut cancelled)
                .unwrap()
                .is_none()
        );
        assert_eq!(acquisitions.get(), 6);
        assert_eq!(releases.get(), 6);

        let mut unused = ScriptSession::new([]);
        assert_eq!(
            prompts
                .select::<()>()
                .interact_with_session(&mut unused)
                .unwrap_err()
                .kind(),
            ErrorKind::Empty
        );
        assert_eq!(acquisitions.get(), 6);
        session.assert_finished().unwrap();
    }
}
