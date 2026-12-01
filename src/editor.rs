//! Open descriptor files in the user's configured foreground editor.

use std::path::Path;
use std::process::{ExitStatus, Stdio};

use anyhow::{Context, Result, bail};
use tokio::process::Command;

/// Preserve the child status until the binary chooses its process exit code.
#[derive(Debug)]
pub struct EditorFailure {
    pub status: ExitStatus,
}

impl std::fmt::Display for EditorFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "editor exited with {}", self.status)
    }
}

impl std::error::Error for EditorFailure {}

fn configured_editor() -> Result<(&'static str, String)> {
    for variable in ["VISUAL", "EDITOR"] {
        match std::env::var(variable) {
            Ok(value) if !value.trim().is_empty() => return Ok((variable, value)),
            Ok(_) | Err(std::env::VarError::NotPresent) => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("set {variable} to a valid Unicode editor command"));
            }
        }
    }
    bail!("no editor configured; set VISUAL or EDITOR, for example EDITOR='vi'")
}

fn editor_arguments(variable: &str, value: &str) -> Result<Vec<String>> {
    let arguments = shell_words::split(value).with_context(|| {
        format!("invalid quoting in {variable}; set it to an editor command with balanced quotes")
    })?;
    anyhow::ensure!(
        arguments.first().is_some_and(|program| !program.is_empty()),
        "{variable} must name an editor executable"
    );
    Ok(arguments)
}

/// Run the configured editor with an unmodified path argument and terminal streams.
pub async fn open(descriptor: &Path, directory: &Path) -> Result<()> {
    let (variable, value) = configured_editor()?;
    let arguments = editor_arguments(variable, &value)?;
    let program = Path::new(&arguments[0]);
    // Explicit relative paths otherwise resolve against different directories across platforms.
    let program = if program.is_relative() && program.components().count() > 1 {
        directory.join(program)
    } else {
        program.to_path_buf()
    };
    // Separate arguments prevent descriptor names and editor options from becoming shell code.
    let status = Command::new(program)
        .args(&arguments[1..])
        .arg(descriptor)
        // A stable source cwd lets editors browse repository files from any invocation context.
        .current_dir(directory)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .await
        .with_context(|| {
            format!("could not run editor from {variable}; check its executable and arguments")
        })?;
    if !status.success() {
        return Err(EditorFailure { status }.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::editor_arguments;
    use rstest::rstest;

    #[rstest]
    #[case(r#""/an editor" --wait 'two words'"#, vec!["/an editor", "--wait", "two words"])]
    #[case(r#"'C:\Program Files\editor.exe' --wait"#, vec![r"C:\Program Files\editor.exe", "--wait"])]
    #[case("editor $HOME *.toml ;", vec!["editor", "$HOME", "*.toml", ";"])]
    fn editor_arguments_preserve_quoted_paths_without_shell_expansion(
        #[case] input: &str,
        #[case] expected: Vec<&str>,
    ) {
        assert_eq!(editor_arguments("EDITOR", input).unwrap(), expected);
    }

    #[rstest]
    #[case("editor '")]
    #[case("'' --wait")]
    #[case("# no program")]
    fn invalid_editor_commands_are_actionable(#[case] input: &str) {
        assert!(
            editor_arguments("VISUAL", input)
                .unwrap_err()
                .to_string()
                .contains("VISUAL")
        );
    }
}
