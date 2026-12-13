use std::fmt;

use console::{Term, style};

use anyhow::Result;

/// A diagnostic shared by library and terminal callers. Its plain display keeps
/// raw paths; the CLI renders known fields independently when it writes the chain.
#[derive(Debug)]
pub(crate) struct MissingOverlay {
    pub name: String,
    pub directory: std::path::PathBuf,
}

impl fmt::Display for MissingOverlay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "overlay {} not found (no such directory: {})",
            self.name,
            self.directory.display()
        )
    }
}

impl std::error::Error for MissingOverlay {}

fn error_frame(error: &(dyn std::error::Error + 'static)) -> String {
    if let Some(missing) = error.downcast_ref::<MissingOverlay>() {
        format!(
            "overlay {} not found (no such directory: {})",
            super::style::overlay(&missing.name).for_stderr(),
            super::style::path(missing.directory.display()).for_stderr(),
        )
    } else {
        super::style::paths_in_error(&error.to_string(), true)
    }
}

/// Write a progress or diagnostic line to stdout, on a best-effort basis.
///
/// A failed write (for example a closed pipe) never changes whether a command
/// succeeds: aborting a half-finished `apply` because a message could not be
/// printed would leave the target partially reconciled. The failure is traced at
/// debug level instead of being dropped. Use [`literal`] for a command's main
/// result, where a failed write must reach the caller. Format path and overlay
/// fields at the call site.
pub fn info(msg: impl AsRef<str>) {
    if let Err(error) = literal(msg) {
        tracing::debug!("could not write to stdout: {error:#}");
    }
}

/// Write a command's main result to stdout, returning the write error to the
/// caller. Home-looking strings are not interpreted as path labels.
pub fn literal(msg: impl AsRef<str>) -> Result<()> {
    let msg = msg.as_ref();
    let term = Term::stdout();
    super::progress::with_output(|| term.write_line(msg))?;
    Ok(())
}

/// Write a warning-level line to stderr on a best-effort basis, with the same
/// failure policy as [`info`]. It is the `eprintln!` equivalent for user-facing
/// warnings that aren't a full error chain (see [`display_error`] for that).
pub fn warn(msg: impl AsRef<str>) {
    let term = Term::stderr();
    if let Err(error) = super::progress::with_output(|| term.write_line(msg.as_ref())) {
        tracing::debug!("could not write to stderr: {error:#}");
    }
}

/// Initialize the tracing subscriber with the given verbosity level.
///
/// - Default (no flags): only warnings and errors
/// - `--verbose`: adds info-level messages
/// - `--debug`: adds debug-level messages
pub fn init_tracing(verbose: bool, debug: bool) {
    use tracing_subscriber::EnvFilter;

    let default_level = if debug {
        "debug"
    } else if verbose {
        "info"
    } else {
        "warn"
    };

    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));

    tracing_subscriber::fmt()
        .with_writer(super::progress::TraceWriter::default)
        .with_env_filter(filter)
        .with_target(false)
        // Tracing's built-in palette colors ordinary metadata as well as levels.
        .with_ansi(false)
        .without_time()
        .init();
}

/// Format an `anyhow::Error` for user-facing display on stderr.
///
/// Produces styled output like:
/// ```text
/// ✘ error: overlay foo not found
///   caused by: no descriptor file at path
/// ```
pub fn display_error(err: &anyhow::Error) {
    // Error display is best-effort, including clearing a failed terminal's progress.
    let _pause = super::progress::pause().ok();
    let term = Term::stderr();
    let mut chain = err.chain();

    // First error in chain is the top-level message
    if let Some(top) = chain.next() {
        let _ = term.write_line(&format!(
            "{} {} {}",
            super::emojis::crossmark().for_stderr().bold(),
            style("error:").for_stderr().red().bold(),
            error_frame(top),
        ));
    }

    // Remaining causes
    for cause in chain {
        let _ = term.write_line(&format!(
            "  {} {}",
            style("caused by:").for_stderr().dim(),
            error_frame(cause),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_error_single_message() {
        let err = anyhow::anyhow!("something went wrong");
        // Should not panic; output goes to stderr
        display_error(&err);
    }

    #[test]
    fn display_error_with_cause_chain() {
        let err = std::io::Error::new(std::io::ErrorKind::NotFound, "file not found");
        let err = anyhow::Error::new(err).context("failed to read config");
        // Exercises the `for cause in chain` loop (lines 60-62)
        display_error(&err);
    }

    #[test]
    fn display_error_deep_chain() {
        let err = anyhow::anyhow!("root cause")
            .context("middle layer")
            .context("top level");
        display_error(&err);
    }
}
