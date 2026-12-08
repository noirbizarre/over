use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};

/// A deliberately allowlisted diagnostic stream, separate from terminal output.
#[derive(Clone, Debug)]
pub(crate) struct Diagnostic(Arc<Mutex<File>>);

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
        Ok(Self(Arc::new(Mutex::new(file))))
    }

    /// Callers must supply only fixed labels, numeric counts, and nonsecret flags.
    pub fn event(&self, message: &str) -> Result<()> {
        let mut file = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("diagnostic log lock poisoned"))?;
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        write_event(&mut *file, time, message)
    }
}

fn write_event(writer: &mut impl Write, time: u64, message: &str) -> Result<()> {
    writeln!(writer, "{time} {message}").context("could not write diagnostic log")?;
    writer.flush().context("could not flush diagnostic log")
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
