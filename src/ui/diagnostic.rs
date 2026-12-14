use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::FormatTime;

/// The private diagnostic file: run lifecycle lines, the command line, the error
/// chain and every `tracing` event down to debug level, kept apart from terminal
/// output. Values that are known to be secret never reach it (see
/// [`command_line`] and the redaction at each source).
#[derive(Clone, Debug)]
pub(crate) struct Diagnostic {
    file: Arc<Mutex<File>>,
    // Tracing events cannot return an error to their emitter, so a failed write is
    // remembered and reported by the next explicit `event`: a silently truncated log
    // would be worse than a loud failure.
    failed: Arc<AtomicBool>,
}

impl Diagnostic {
    pub fn open(path: &Path) -> Result<Self> {
        let mut options = OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // Refuse links and special files before writing any diagnostic content.
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options
            .open(path)
            .context("could not open diagnostic log")?;
        let metadata = file
            .metadata()
            .context("could not inspect diagnostic log")?;
        ensure!(metadata.is_file(), "diagnostic log must be a regular file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                metadata.permissions().mode() & 0o077 == 0,
                "diagnostic log must not be accessible to group or others"
            );
        }
        Ok(Self {
            file: Arc::new(Mutex::new(file)),
            failed: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Write one timestamped line. Callers must not pass secret values.
    pub fn event(&self, message: &str) -> Result<()> {
        let mut file = self
            .file
            .lock()
            .map_err(|_| anyhow::anyhow!("diagnostic log lock poisoned"))?;
        write_event(&mut *file, unix_seconds(), message)?;
        // An earlier tracing write may have failed without anyone to tell.
        ensure!(
            !self.failed.load(Ordering::Relaxed),
            "could not write diagnostic log"
        );
        Ok(())
    }

    /// A writer factory that sends formatted tracing events to this file.
    pub fn trace_writer(&self) -> TraceFile {
        TraceFile(self.clone())
    }
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn write_event(writer: &mut impl Write, time: u64, message: &str) -> Result<()> {
    writeln!(writer, "{time} {message}").context("could not write diagnostic log")?;
    writer.flush().context("could not flush diagnostic log")
}

/// Timestamps tracing lines like [`Diagnostic::event`] does, so both kinds of
/// line sort together and need no date library.
pub(crate) struct UnixSeconds;

impl FormatTime for UnixSeconds {
    fn format_time(&self, writer: &mut Writer<'_>) -> fmt::Result {
        write!(writer, "{}", unix_seconds())
    }
}

/// Factory for [`TraceLine`], one per tracing event.
#[derive(Clone)]
pub(crate) struct TraceFile(Diagnostic);

impl<'a> MakeWriter<'a> for TraceFile {
    type Writer = TraceLine;

    fn make_writer(&'a self) -> TraceLine {
        TraceLine {
            diagnostic: self.0.clone(),
            buffer: Vec::new(),
        }
    }
}

/// Buffers one event so a multi-line message (a plan, say) is written under one
/// lock and never interleaves with lines from another thread.
pub(crate) struct TraceLine {
    diagnostic: Diagnostic,
    buffer: Vec<u8>,
}

impl Write for TraceLine {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for TraceLine {
    fn drop(&mut self) {
        if self.buffer.is_empty() {
            return;
        }
        // Styled values are formatted for a terminal; a file wants plain text.
        let text = String::from_utf8_lossy(&self.buffer);
        let text = console::strip_ansi_codes(&text);
        let written = self.diagnostic.file.lock().ok().is_some_and(|mut file| {
            file.write_all(text.as_bytes())
                .and_then(|()| file.flush())
                .is_ok()
        });
        if !written {
            self.diagnostic.failed.store(true, Ordering::Relaxed);
        }
    }
}

/// Commands whose arguments can name or carry credentials. Only the command
/// words are recorded for them.
const CREDENTIAL_COMMANDS: &[&str] = &["crypt", "key", "lock", "secret", "unlock", "user"];

/// The command line to record: every argument, except for commands that handle
/// credentials, where it is cut after the command name.
pub(crate) fn command_line(command_path: &[String], arguments: &[String]) -> String {
    if command_path
        .first()
        .is_some_and(|name| CREDENTIAL_COMMANDS.contains(&name.as_str()))
    {
        return format!("{} (arguments omitted)", command_path.join(" "));
    }
    arguments.join(" ")
}

/// The error chain as plain lines, in the shape `display_error` prints it.
pub(crate) fn error_lines(error: &anyhow::Error) -> Vec<String> {
    error
        .chain()
        .enumerate()
        .map(|(index, cause)| {
            let text = console::strip_ansi_codes(&super::log::error_frame(cause)).into_owned();
            if index == 0 {
                format!("error: {text}")
            } else {
                format!("  caused by: {text}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailingWriter(bool);

    impl Write for FailingWriter {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            if self.0 {
                Ok(data.len())
            } else {
                Err(std::io::Error::other("write failed"))
            }
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::Error::other("flush failed"))
        }
    }

    #[test]
    fn write_and_flush_failures_are_reported() {
        assert!(
            write_event(&mut FailingWriter(false), 0, "event")
                .unwrap_err()
                .to_string()
                .contains("write")
        );
        assert!(
            write_event(&mut FailingWriter(true), 0, "event")
                .unwrap_err()
                .to_string()
                .contains("flush")
        );
    }
}
