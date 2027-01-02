//! Shared terminal-aware JSON output for CLI reports.
//!
//! Only terminals receive colors: a redirected report is read by a program.

use std::io::{self, IsTerminal, Write};

use anyhow::{Context as _, Result};
use console_colors::Stream;
use console_json::{ColorMode, JsonOptions};
use serde::Serialize;

/// Print JSON, pretty and colored on terminals, compact and plain in pipes.
pub fn print_json<T: Serialize>(value: &T) -> Result<()> {
    print_json_with_context(value, DEFAULT_CONTEXT)
}

/// Keep command-specific diagnostics while sharing serialization and output behavior.
pub(crate) struct JsonErrorContext {
    pub serialize: &'static str,
    pub write: &'static str,
    pub flush: &'static str,
}

const DEFAULT_CONTEXT: JsonErrorContext = JsonErrorContext {
    serialize: "failed to serialize JSON output",
    write: "failed to write JSON to stdout",
    flush: "failed to flush JSON output",
};

pub(crate) fn print_json_with_context<T: Serialize>(
    value: &T,
    context: JsonErrorContext,
) -> Result<()> {
    let _pause = super::progress::pause()?;
    let layout = if io::stdout().is_terminal() {
        Layout::Pretty {
            colors: super::style::colors_enabled(Stream::Stdout),
        }
    } else {
        Layout::Compact
    };
    write_json(&mut io::stdout().lock(), value, layout, context)
}

#[derive(Clone, Copy)]
enum Layout {
    Pretty { colors: bool },
    // Without a color setting, so that forced colors cannot reach a redirected report.
    Compact,
}

fn write_json<T: Serialize>(
    writer: &mut impl Write,
    value: &T,
    layout: Layout,
    context: JsonErrorContext,
) -> Result<()> {
    // Finish serialization before writing so failures cannot leave a partial document.
    let json = format_json(value, layout).context(context.serialize)?;
    writer.write_all(&json).context(context.write)?;
    writer.write_all(b"\n").context(context.write)?;
    writer.flush().context(context.flush)
}

fn format_json<T: Serialize>(value: &T, layout: Layout) -> Result<Vec<u8>> {
    let Layout::Pretty { colors } = layout else {
        return Ok(serde_json::to_vec(value)?);
    };
    // A buffer is not a terminal, so the result of the detection is given explicitly.
    let color = if colors {
        ColorMode::Always
    } else {
        ColorMode::Never
    };
    let mut json = Vec::new();
    console_json::write_json_with_options(&mut json, value, JsonOptions::default().color(color))?;
    Ok(json)
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};

    use rstest::rstest;
    use serde::ser::{Serialize, SerializeSeq, Serializer};

    use super::{DEFAULT_CONTEXT, JsonErrorContext, Layout, format_json, write_json};

    #[derive(Default)]
    struct RecordingWriter {
        bytes: Vec<u8>,
        flushed: bool,
        fail_write: bool,
        fail_flush: bool,
    }

    impl Write for RecordingWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.fail_write {
                return Err(io::Error::other("write failed"));
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushed = true;
            if self.fail_flush {
                return Err(io::Error::other("flush failed"));
            }
            Ok(())
        }
    }

    struct LateSerializationFailure;

    impl Serialize for LateSerializationFailure {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            // Emit a valid prefix to catch accidental streaming to the destination.
            let mut sequence = serializer.serialize_seq(Some(2))?;
            sequence.serialize_element("already serialized")?;
            Err(serde::ser::Error::custom("late serialization failure"))
        }
    }

    #[rstest]
    #[case(Layout::Compact)]
    #[case(Layout::Pretty { colors: false })]
    #[case(Layout::Pretty { colors: true })]
    fn late_serialization_errors_leave_the_destination_untouched(#[case] layout: Layout) {
        let mut writer = RecordingWriter::default();
        let error = write_json(
            &mut writer,
            &LateSerializationFailure,
            layout,
            DEFAULT_CONTEXT,
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "failed to serialize JSON output");
        assert!(format!("{error:#}").contains("late serialization failure"));
        assert!(writer.bytes.is_empty());
        assert!(!writer.flushed);
    }

    #[rstest]
    #[case(Layout::Compact)]
    #[case(Layout::Pretty { colors: false })]
    #[case(Layout::Pretty { colors: true })]
    fn successful_output_adds_one_newline_and_flushes(#[case] layout: Layout) {
        let value = serde_json::json!({"key": "value"});
        let mut writer = RecordingWriter::default();
        write_json(&mut writer, &value, layout, DEFAULT_CONTEXT).unwrap();
        let mut expected = format_json(&value, layout).unwrap();
        expected.push(b'\n');
        assert_eq!(writer.bytes, expected);
        assert!(writer.flushed);
    }

    #[rstest]
    #[case(true, "write context", "write failed")]
    #[case(false, "flush context", "flush failed")]
    fn output_failures_preserve_the_stage_context_and_io_cause(
        #[case] fail_write: bool,
        #[case] context: &str,
        #[case] cause: &str,
    ) {
        let mut writer = RecordingWriter {
            fail_write,
            fail_flush: !fail_write,
            ..Default::default()
        };
        let error = write_json(
            &mut writer,
            &serde_json::json!({}),
            Layout::Compact,
            JsonErrorContext {
                serialize: "serialize context",
                write: "write context",
                flush: "flush context",
            },
        )
        .unwrap_err();
        assert_eq!(error.to_string(), context);
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().to_string(),
            cause
        );
        assert_eq!(writer.flushed, !fail_write);
    }

    fn formatted(value: &impl serde::Serialize, layout: Layout) -> String {
        String::from_utf8(format_json(value, layout).unwrap()).unwrap()
    }

    #[test]
    fn only_terminal_json_is_indented_and_colored() {
        let value = serde_json::json!({"key": "value", "count": 1});
        let compact = formatted(&value, Layout::Compact);
        assert_eq!(compact, serde_json::to_string(&value).unwrap());

        let pretty = serde_json::to_string_pretty(&value).unwrap();
        assert_eq!(formatted(&value, Layout::Pretty { colors: false }), pretty);

        let colored = formatted(&value, Layout::Pretty { colors: true });
        assert!(colored.contains('\x1b'), "{colored:?}");
        assert_eq!(console::strip_ansi_codes(&colored), pretty);
    }

    #[test]
    fn terminal_output_preserves_json_escapes_and_unicode_exactly() {
        let value = serde_json::json!({
            "escaped\"key": "Unicode: é 🦀; quotes: \"; slash: \\; pair: \\\"; newline:\n; `over lint`",
            "punctuation": "{\"key\":null}",
            "values": [true, false, null, -2, 1.25e30]
        });
        let pretty = serde_json::to_string_pretty(&value).unwrap();
        let rendered = formatted(&value, Layout::Pretty { colors: false });
        assert_eq!(rendered, pretty);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&rendered).unwrap(),
            value
        );
    }
}
