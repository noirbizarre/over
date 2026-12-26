//! Localized edits to user-maintained declarations, separate from file publication.

use std::fs;
use std::ops::Range;
use std::path::Path;

use anyhow::{Context, Result, anyhow, ensure};
use noyalib::compat::serde_yaml as serde_yml;
use serde_json::Value;

use crate::actions::git::index::IndexLock;

pub(crate) mod git;

pub(crate) fn newline(text: &str) -> &'static str {
    if text
        .find('\n')
        .is_some_and(|index| index > 0 && text.as_bytes()[index - 1] == b'\r')
    {
        "\r\n"
    } else {
        "\n"
    }
}

/// Publish an edited declaration without ever leaving a truncated or half-written file.
///
/// `expected` is what the edit was computed from, `None` for a new file, so that a change
/// made in the meantime is not overwritten.
pub(crate) fn publish(path: &Path, expected: Option<&[u8]>, output: &[u8]) -> Result<()> {
    ensure!(
        !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink()),
        "refusing to replace symlink configuration {}",
        path.display()
    );
    let mut lock = IndexLock::acquire(path)
        .with_context(|| format!("cannot lock {} for writing", path.display()))?;
    let current = crate::utils::found(fs::read(path))
        .with_context(|| format!("cannot read {}", path.display()))?;
    ensure!(
        current.as_deref() == expected,
        "configuration changed while it was edited: {}; retry",
        path.display()
    );
    let written = match expected {
        Some(_) => lock.replace_while_locked(path, output),
        // A temporary file is private to its owner; a new declaration follows the umask.
        None => fs::write(path, output).map_err(Into::into),
    };
    written.with_context(|| format!("cannot write {}", path.display()))
}

/// Keep semantic planning independent of syntax, but never regenerate untouched source.
pub(crate) fn reconcile(
    path: &Path,
    original: &str,
    before: &Value,
    after: &Value,
) -> Result<String> {
    let mut source = original.to_owned();
    reconcile_at(&mut source, path, &mut Vec::new(), before, after)?;
    if !original.is_empty() && !original.ends_with('\n') && source.ends_with('\n') {
        let candidate = source
            .strip_suffix("\r\n")
            .or_else(|| source.strip_suffix('\n'))
            .context("missing inserted newline")?;
        // A final terminator is presentation unless it belongs to a YAML block scalar.
        if parse_value(path, candidate).is_ok_and(|value| value == *after) {
            source.truncate(candidate.len());
        }
    }
    ensure!(
        parse_value(path, &source)? == *after,
        "edited declaration does not match the requested changes"
    );
    Ok(source)
}

fn parse_value(path: &Path, source: &str) -> Result<Value> {
    if path
        .extension()
        .is_some_and(|extension| extension == "toml")
    {
        toml::from_str(source).map_err(|_| anyhow!("edited TOML declaration is invalid"))
    } else {
        serde_yml::from_str(source).map_err(|_| anyhow!("edited YAML declaration is invalid"))
    }
}

fn reconcile_at(
    source: &mut String,
    file: &Path,
    path: &mut Vec<String>,
    before: &Value,
    after: &Value,
) -> Result<()> {
    if before == after {
        return Ok(());
    }
    if let (Some(before), Some(after)) = (before.as_object(), after.as_object()) {
        for (key, old) in before {
            path.push(key.clone());
            if let Some(new) = after.get(key) {
                reconcile_at(source, file, path, old, new)?;
            } else {
                edit(source, file, path, None)?;
            }
            path.pop();
        }
        for (key, new) in after {
            if !before.contains_key(key) {
                path.push(key.clone());
                edit(source, file, path, Some(new))?;
                path.pop();
            }
        }
        if after.is_empty() && !before.is_empty() {
            let actual: Value = if file
                .extension()
                .is_some_and(|extension| extension == "toml")
            {
                toml::from_str(source).map_err(|_| anyhow!("invalid edited TOML"))?
            } else {
                serde_yml::from_str(source).map_err(|_| anyhow!("invalid edited YAML"))?
            };
            let existing = path.iter().try_fold(&actual, |value, key| value.get(key));
            if existing.is_none_or(|value| !value.is_object()) {
                // Removing the final dotted assignment must not lose its empty parent mapping.
                edit(source, file, path, Some(&Value::Object(Default::default())))?;
            }
        }
        Ok(())
    } else {
        edit(source, file, path, Some(after))
    }
}

fn edit(source: &mut String, file: &Path, path: &[String], value: Option<&Value>) -> Result<()> {
    if file
        .extension()
        .is_some_and(|extension| extension == "toml")
    {
        edit_toml(source, path, value)
    } else {
        edit_yaml(source, path, value)
    }
    .with_context(|| {
        format!(
            "cannot preserve declaration formatting in {}",
            file.display()
        )
    })
}

fn yaml_path(path: &[String]) -> Result<String> {
    // Bracket-quoted segments distinguish literal dots and brackets from query syntax.
    Ok(path
        .iter()
        .map(|key| serde_json::to_string(key).map(|key| format!("[{key}]")))
        .collect::<std::result::Result<Vec<_>, _>>()?
        .concat())
}

fn edit_yaml(source: &mut String, path: &[String], value: Option<&Value>) -> Result<()> {
    let mut document = noyalib::cst::parse_document(source.as_str())
        .map_err(|_| anyhow!("invalid YAML declaration"))?;
    let query = yaml_path(path)?;
    let result = if let Some(value) = value {
        let fragment = serde_yml::to_string(value)?;
        let typed: noyalib::Value =
            noyalib::from_str(&fragment).map_err(|_| anyhow!("cannot encode YAML value"))?;
        if document.span_at(&query).is_some() {
            if let Some(values) = value.as_array() {
                let old: Value = serde_yml::from_str(source.as_str())?;
                if let Some(old) = path
                    .iter()
                    .try_fold(&old, |value, key| value.get(key))
                    .and_then(Value::as_array)
                {
                    for (index, value) in values.iter().take(old.len()).enumerate() {
                        if old.get(index) != Some(value) {
                            let typed: noyalib::Value =
                                noyalib::from_str(&serde_json::to_string(value)?)?;
                            document
                                .set_value(&format!("{query}[{index}]"), &typed)
                                .map_err(|_| anyhow!("cannot edit YAML sequence item locally"))?;
                        }
                    }
                    for index in (values.len()..old.len()).rev() {
                        document
                            .remove(&format!("{query}[{index}]"))
                            .map_err(|_| anyhow!("cannot remove YAML sequence item locally"))?;
                    }
                    for value in values.iter().skip(old.len()) {
                        let typed: noyalib::Value =
                            noyalib::from_str(&serde_json::to_string(value)?)?;
                        document
                            .push_back_value(&query, &typed)
                            .map_err(|_| anyhow!("cannot append YAML sequence item locally"))?;
                    }
                    *source = document.source().to_owned();
                    return Ok(());
                }
            }
            // Typed setters retain scalar style; collection growth needs a local fragment.
            if value.is_object() || value.is_array() {
                // JSON collections are also YAML flow collections. A local flow fragment
                // can expand shorthand without moving its trailing inline comment.
                document.set(&query, &serde_json::to_string(value)?)
            } else {
                document.set_value(&query, &typed)
            }
        } else {
            // The CST's block inserter deliberately refuses flow mappings; insert locally
            // rather than expanding the whole mapping and disturbing its siblings.
            for depth in (0..path.len()).rev() {
                let parent = yaml_path(&path[..depth])?;
                if let Some((start, end)) = document.span_at(&parent)
                    && source[start..end].starts_with('{')
                {
                    let mut nested = value.clone();
                    for key in path[depth + 1..].iter().rev() {
                        nested = serde_json::json!({key: nested});
                    }
                    let typed: noyalib::Value =
                        noyalib::from_str(&serde_json::to_string(&nested)?)?;
                    document
                        .insert_entry_value(&parent, &path[depth], &typed)
                        .map_err(|_| anyhow!("cannot insert YAML flow entry locally"))?;
                    *source = document.source().to_owned();
                    return Ok(());
                }
            }
            document.set_path(&query, &typed)
        }
    } else {
        document.remove(&query)
    };
    // CST diagnostics may contain credentials from the declaration.
    result.map_err(|_| anyhow!("YAML structure cannot be edited locally; expand aliases or shared mappings before editing"))?;
    let mut edited = document.source().to_owned();
    if value.is_none() {
        let mut common = source
            .bytes()
            .zip(edited.bytes())
            .take_while(|(left, right)| left == right)
            .count();
        // Distinct Unicode keys can share a leading UTF-8 byte at the edit boundary.
        while !source.is_char_boundary(common) {
            common -= 1;
        }
        let suffix = source[common..]
            .bytes()
            .rev()
            .zip(edited[common..].bytes().rev())
            .take_while(|(left, right)| left == right)
            .count();
        let removed_end = source.len() - suffix;
        let mut retained = String::new();
        let mut previous_end = None;
        // The CST owns attached comments when removing entries. Keep their source
        // trivia instead; lexer spans exclude '#' characters inside scalar payloads.
        for comment in
            noyalib::load_comments(source).map_err(|_| anyhow!("cannot inspect YAML comments"))?
        {
            if comment.end <= common || comment.start >= removed_end {
                continue;
            }
            let start = source[..comment.start]
                .rfind('\n')
                .map_or(0, |index| index + 1);
            let end = line_end(source, comment.end.saturating_sub(1));
            if let Some(previous) = previous_end
                && source[previous..start].trim().is_empty()
            {
                retained.push_str(&source[previous..start]);
            }
            let indent: String = source[start..comment.start]
                .chars()
                .take_while(|character| matches!(character, ' ' | '\t'))
                .collect();
            retained.push_str(&indent);
            retained.push_str(&source[comment.start..end]);
            if !retained.ends_with('\n') {
                retained.push_str(newline(source));
            }
            previous_end = Some(end);
        }
        let offset = source[..common].rfind('\n').map_or(0, |index| index + 1);
        edited.insert_str(offset, &retained);
    }
    *source = edited;
    Ok(())
}

fn toml_value(value: &Value) -> Result<String> {
    Ok(match value {
        Value::String(text) => toml_edit::Value::from(text.as_str()).to_string(),
        Value::Array(values) => format!(
            "[{}]",
            values
                .iter()
                .map(toml_value)
                .collect::<Result<Vec<_>>>()?
                .join(", ")
        ),
        Value::Object(values) => format!(
            "{{ {} }}",
            values
                .iter()
                .map(|(key, value)| Ok(format!(
                    "{} = {}",
                    toml_edit::Key::new(key).display_repr(),
                    toml_value(value)?
                )))
                .collect::<Result<Vec<_>>>()?
                .join(", ")
        ),
        Value::Null => return Err(anyhow!("TOML cannot represent null")),
        _ => value.to_string(),
    })
}

fn line_end(source: &str, offset: usize) -> usize {
    source[offset..]
        .find('\n')
        .map_or(source.len(), |index| offset + index + 1)
}

fn toml_comma(source: &str, range: Range<usize>) -> Option<usize> {
    let mut comment = false;
    for (offset, byte) in source.as_bytes()[range.clone()].iter().enumerate() {
        match byte {
            b'\n' => comment = false,
            b'#' => comment = true,
            b',' if !comment => return Some(range.start + offset),
            _ => {}
        }
    }
    None
}

fn toml_header_end(source: &str, start: usize) -> Result<usize> {
    let mut quote = None;
    let mut escaped = false;
    for (offset, character) in source[start..].char_indices() {
        if escaped {
            escaped = false;
        } else if character == '\\' && quote == Some('"') {
            escaped = true;
        } else if quote == Some(character) {
            quote = None;
        } else if quote.is_none() {
            match character {
                '\'' | '"' => quote = Some(character),
                ']' => return Ok(start + offset + 1),
                _ => {}
            }
        }
    }
    Err(anyhow!("missing TOML header delimiter"))
}

fn edit_toml(source: &mut String, path: &[String], value: Option<&Value>) -> Result<()> {
    let document = toml_edit::Document::parse(source.clone())
        .map_err(|_| anyhow!("invalid TOML declaration"))?;
    let mut current = document.as_item();
    let mut depth = 0;
    while depth < path.len() {
        let Some(next) = current.get(&path[depth]) else {
            break;
        };
        current = next;
        depth += 1;
    }
    if depth == path.len() {
        if let Some(value) = value {
            if let (Some(array), Some(values)) = (current.as_array(), value.as_array()) {
                let old: Value =
                    toml::from_str(source).map_err(|_| anyhow!("invalid TOML declaration"))?;
                let old = path
                    .iter()
                    .try_fold(&old, |value, key| value.get(key))
                    .and_then(Value::as_array)
                    .context("missing TOML array")?;
                let mut patches = Vec::new();
                for (index, item) in array.iter().enumerate() {
                    let span = item.span().context("missing array value span")?;
                    if let Some(value) = values.get(index) {
                        if old.get(index) != Some(value) {
                            patches.push((span, toml_value(value)?));
                        }
                    } else {
                        let end = array
                            .get(index + 1)
                            .and_then(toml_edit::Value::span)
                            .map(|span| span.start)
                            .unwrap_or(array.span().context("missing array span")?.end - 1);
                        let comma = toml_comma(source, span.end..end);
                        if let Some(comma) = comma {
                            patches.push((comma..comma + 1, String::new()));
                        } else if index > 0 {
                            let previous = array
                                .get(index - 1)
                                .and_then(toml_edit::Value::span)
                                .context("missing previous value span")?;
                            let comma = toml_comma(source, previous.end..span.start)
                                .context("missing array separator")?;
                            patches.push((comma..comma + 1, String::new()));
                        }
                        patches.push((span, String::new()));
                    }
                }
                if values.len() > array.len() {
                    let offset = array.span().context("missing array span")?.end - 1;
                    let comma = if let Some(last) = array.iter().last() {
                        let end = last.span().context("missing final array value")?.end;
                        if toml_comma(source, end..offset).is_some() {
                            ""
                        } else {
                            ","
                        }
                    } else {
                        ""
                    };
                    let fragments = values[array.len()..]
                        .iter()
                        .map(toml_value)
                        .collect::<Result<Vec<_>>>()?
                        .join(", ");
                    patches.push((offset..offset, format!("{comma} {fragments}")));
                }
                patches.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
                patches.dedup_by(|(left, _), (right, _)| left == right);
                for (span, fragment) in patches {
                    source.replace_range(span, &fragment);
                }
                return Ok(());
            }
            if current.is_table() {
                // A section cannot be replaced by a bare scalar token; move only its
                // owned syntax into an assignment in the surviving parent scope.
                edit_toml(source, path, None)?;
                return edit_toml(source, path, Some(value));
            }
            let span = current.span().context("missing TOML source span")?;
            let mut fragment = toml_value(value)?;
            // A literal string remains literal when its new value fits that representation.
            if let Some(text) = value.as_str()
                && source[span.clone()].starts_with('\'')
                && !source[span.clone()].starts_with("'''")
                && !text.contains(['\'', '\n', '\r'])
            {
                fragment = format!("'{text}'");
            }
            source.replace_range(span, &fragment);
        } else {
            if let Some(table) = current.as_table() {
                let keys: Vec<_> = table.iter().map(|(key, _)| key.to_owned()).collect();
                let has_header = !table.is_implicit() && !table.is_dotted();
                // Remove owned entries individually so comments between them remain intact.
                for key in keys.into_iter().rev() {
                    let mut child = path.to_vec();
                    child.push(key);
                    edit_toml(source, &child, None)?;
                }
                if has_header {
                    // A parent may follow its subtables, so child removal can move
                    // this header. Resolve its coordinates from the edited source.
                    let document = toml_edit::Document::parse(source.as_str())
                        .map_err(|_| anyhow!("invalid edited TOML"))?;
                    let table = path
                        .iter()
                        .try_fold(document.as_item(), |item, key| item.get(key))
                        .context("missing edited table")?;
                    let span = table.span().context("missing edited table span")?;
                    let end = line_end(source, span.start);
                    let header_end = toml_header_end(source, span.start)?;
                    let end = if source[header_end..end].trim().is_empty() {
                        end
                    } else {
                        header_end
                    };
                    source.replace_range(span.start..end, "");
                }
                return Ok(());
            }
            remove_toml(source, &document, path)?;
        }
        return Ok(());
    }
    let value = value.context("cannot remove a missing TOML entry")?;
    // Dotted assignments define their parent tables and prohibit later redeclaring
    // those tables with headers. Insert another dotted assignment in their scope.
    while depth > 0 && current.as_table().is_some_and(toml_edit::Table::is_dotted) {
        depth -= 1;
        current = document.as_item();
        for component in &path[..depth] {
            current = current
                .get(component)
                .context("missing dotted TOML parent")?;
        }
    }
    let key = path[depth..]
        .iter()
        .map(|part| toml_edit::Key::new(part).display_repr().into_owned())
        .collect::<Vec<_>>()
        .join(".");
    let fragment = format!("{key} = {}", toml_value(value)?);
    let ending = newline(source);
    if let Some(table) = current.as_inline_table() {
        let span = table.span().context("missing inline table source span")?;
        let offset = span.end - 1;
        let separator = if table.is_empty() { " " } else { ", " };
        source.insert_str(offset, &format!("{separator}{fragment} "));
    } else {
        let table = current.as_table().context("TOML parent is not a mapping")?;
        if depth == 0 {
            // Root assignments must precede section headers to remain root assignments.
            let offset = source
                .split_inclusive('\n')
                .take_while(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
                .map(str::len)
                .sum();
            let separator = if offset > 0 && !source[..offset].ends_with('\n') {
                ending
            } else {
                ""
            };
            source.insert_str(offset, &format!("{separator}{fragment}{ending}"));
        } else if table.is_implicit() || table.is_dotted() {
            let header = path[..depth]
                .iter()
                .map(|part| toml_edit::Key::new(part).display_repr().into_owned())
                .collect::<Vec<_>>()
                .join(".");
            let separator = if source.is_empty() || source.ends_with('\n') {
                ""
            } else {
                ending
            };
            source.push_str(&format!("{separator}[{header}]{ending}{fragment}{ending}"));
        } else {
            let span = table.span().context("missing table source span")?;
            let offset = line_end(source, span.start);
            let separator = if offset == source.len() && !source.ends_with('\n') {
                ending
            } else {
                ""
            };
            source.insert_str(offset, &format!("{separator}{fragment}{ending}"));
        }
    }
    Ok(())
}

fn remove_toml(
    source: &mut String,
    document: &toml_edit::Document<String>,
    path: &[String],
) -> Result<()> {
    let mut parent = document.as_item();
    for part in &path[..path.len() - 1] {
        parent = parent.get(part).context("missing TOML parent")?;
    }
    let key = path.last().context("cannot remove document root")?;
    let table = parent
        .as_table_like()
        .context("TOML parent is not a table")?;
    let (key, item) = table.get_key_value(key).context("missing TOML entry")?;
    let start = key.span().context("missing key span")?.start;
    let end = item.span().context("missing value span")?.end;
    let mut range: Range<usize> = start..end;
    if parent.is_inline_table() {
        let next_start = table
            .iter()
            .filter_map(|(name, _)| table.key(name).and_then(toml_edit::Key::span))
            .filter(|span| span.start > end)
            .map(|span| span.start)
            .min()
            .unwrap_or(parent.span().context("missing inline table span")?.end - 1);
        if let Some(comma) = toml_comma(source, end..next_start) {
            // Delimiters can be separated by comment trivia, which remains untouched.
            source.replace_range(comma..comma + 1, "");
        } else if table.len() > 1 {
            let previous_end = table
                .iter()
                .filter_map(|(_, value)| value.span())
                .filter(|span| span.end < start)
                .map(|span| span.end)
                .max()
                .context("missing preceding inline entry")?;
            let comma = toml_comma(source, previous_end..start)
                .context("missing inline table separator")?;
            // Remove the later span first so its original coordinates stay valid.
            source.replace_range(start..end, "");
            source.replace_range(comma..comma + 1, "");
            return Ok(());
        }
    } else {
        let line_start = source[..start].rfind('\n').map_or(0, |index| index + 1);
        if !source[line_start..start].contains('=') {
            range.start = line_start;
        }
        let next_line = line_end(source, end);
        if source[end..next_line].trim().is_empty() {
            range.end = next_line;
        }
    }
    source.replace_range(range, "");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishing_over_a_declaration_changed_since_it_was_read_keeps_the_change() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("over.toml");
        fs::write(&path, "new").unwrap();

        assert!(publish(&path, Some(b"old"), b"edited").is_err());

        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert!(!directory.path().join("over.toml.lock").exists());
    }

    #[cfg(unix)]
    #[test]
    fn publishing_refuses_to_write_through_a_symlinked_declaration() {
        let directory = tempfile::tempdir().unwrap();
        let shared = directory.path().join("shared.toml");
        let path = directory.path().join("over.toml");
        fs::write(&shared, "shared").unwrap();
        std::os::unix::fs::symlink(&shared, &path).unwrap();

        assert!(publish(&path, Some(b"shared"), b"edited").is_err());

        assert_eq!(fs::read_to_string(&shared).unwrap(), "shared");
    }
    use rstest::rstest;
    use serde_json::json;

    #[rstest]
    #[case("[a.b]\nx = 'a sufficiently long value before the parent header'\n[a]\ny = 1\n")]
    #[case("[\"a]b\"]\nx = 1\n")]
    #[case("['a]b'] # retain header comment\nx = 1\n")]
    fn removing_tables_handles_reordered_parents_and_quoted_delimiters(#[case] original: &str) {
        let before: Value = toml::from_str(original).unwrap();
        let edited = reconcile(Path::new("overlay.toml"), original, &before, &json!({})).unwrap();
        assert_eq!(toml::from_str::<Value>(&edited).unwrap(), json!({}));
        if original.contains("# retain") {
            assert!(edited.contains("# retain header comment"));
        }
    }

    #[rstest]
    #[case("\n")]
    #[case("\r\n")]
    fn removing_yaml_entries_retains_leading_comments_and_their_blank_lines(#[case] newline: &str) {
        let original = "git:\n  config:\n    # Keep this explanation.\n\n    # Another note.\n    user.name: Old # identity\n    user.email: person@example.org\n".replace('\n', newline);
        let before: Value = serde_yml::from_str(&original).unwrap();
        let after = json!({"git":{"config":{"user.email":"person@example.org"}}});
        let edited = reconcile(Path::new("overlay.yaml"), &original, &before, &after).unwrap();
        let expected = "git:\n  config:\n    # Keep this explanation.\n\n    # Another note.\n    # identity\n    user.email: person@example.org\n".replace('\n', newline);
        assert_eq!(edited, expected);
    }

    #[test]
    fn shrinking_toml_arrays_does_not_consume_commas_inside_comments() {
        let original = "values = [\n  'one' # explanation, keep this punctuation\n  , 'two'\n]\n";
        let edited = reconcile(
            Path::new("overlay.toml"),
            original,
            &json!({"values":["one","two"]}),
            &json!({"values":["one"]}),
        )
        .unwrap();
        assert_eq!(edited, original.replace(", 'two'", " "));
    }

    #[rstest]
    #[case(
        "toml",
        "# schema\r\n[z]\r\nkeep = 'untouched' # note\r\n[a]\r\nvalue  = 'old' # inline",
        "# schema\r\n[z]\r\nkeep = 'untouched' # note\r\n[a]\r\nvalue  = 'new' # inline"
    )]
    #[case(
        "yaml",
        "# schema\r\nz:\r\n  keep: 'untouched' # note\r\na:\r\n  value: 'old' # inline",
        "# schema\r\nz:\r\n  keep: 'untouched' # note\r\na:\r\n  value: 'new' # inline"
    )]
    fn changing_a_value_preserves_every_unrelated_byte(
        #[case] extension: &str,
        #[case] original: &str,
        #[case] expected: &str,
    ) {
        let before = json!({"z": {"keep": "untouched"}, "a": {"value": "old"}});
        let after = json!({"z": {"keep": "untouched"}, "a": {"value": "new"}});
        assert_eq!(
            reconcile(
                Path::new(&format!("overlay.{extension}")),
                original,
                &before,
                &after
            )
            .unwrap(),
            expected
        );
    }

    #[rstest]
    #[case("toml", "# schema\n[git.repo.config]\n'core.editor' = 'vim' # keep\n", json!({"git":{"repo":{"config":{"core.editor":"vim"}}}}))]
    #[case("yaml", "# schema\ngit:\n  repo:\n    config:\n      'core.editor': vim # keep\n", json!({"git":{"repo":{"config":{"core.editor":"vim"}}}}))]
    fn inserting_and_removing_a_key_preserves_existing_comments(
        #[case] extension: &str,
        #[case] original: &str,
        #[case] before: Value,
    ) {
        let mut after = before.clone();
        after["git"]["repo"]["config"]["user.name"] = json!("Someone");
        let path = format!("overlay.{extension}");
        let edited = reconcile(Path::new(&path), original, &before, &after).unwrap();
        assert!(edited.contains("# schema\n"));
        assert!(edited.contains("# keep\n"));
        assert_eq!(
            reconcile(Path::new(&path), &edited, &after, &before).unwrap(),
            original
        );
    }

    #[rstest]
    #[case("toml", "# heading\ngit.repo = 'url' # repository\nkeep = 1\n", serde_json::json!({"git":{"repo":"url"},"keep":1}), serde_json::json!({"git":{"repo":{"url":"url","config":{"user.name":"Name"}}},"keep":1}))]
    #[case("yaml", "# heading\ngit:\n  repo: 'url' # repository\nkeep: 1\n", serde_json::json!({"git":{"repo":"url"},"keep":1}), serde_json::json!({"git":{"repo":{"url":"url","config":{"user.name":"Name"}}},"keep":1}))]
    #[case("toml", "git = { repo = { url = 'url', config = { keep = 'x' } } } # tail\n", serde_json::json!({"git":{"repo":{"url":"url","config":{"keep":"x"}}}}), serde_json::json!({"git":{"repo":{"url":"url","config":{"keep":"x","user.name":"Name"}}}}))]
    #[case("yaml", "git: { repo: { url: 'url', config: { keep: 'x' } } } # tail\n", serde_json::json!({"git":{"repo":{"url":"url","config":{"keep":"x"}}}}), serde_json::json!({"git":{"repo":{"url":"url","config":{"keep":"x","user.name":"Name"}}}}))]
    #[case("toml", "git.repo.config.keep = 'x' # keep\n", serde_json::json!({"git":{"repo":{"config":{"keep":"x"}}}}), serde_json::json!({"git":{"repo":{"config":{"keep":"x","user.name":"Name"}}}}))]
    #[case("toml", "# schema", serde_json::json!({}), serde_json::json!({"git":{"repo":{"url":"url"}}}))]
    #[case("yaml", "# schema", serde_json::json!({}), serde_json::json!({"git":{"repo":{"url":"url"}}}))]
    fn structural_edits_keep_neighboring_comments_and_values(
        #[case] extension: &str,
        #[case] original: &str,
        #[case] before: Value,
        #[case] after: Value,
    ) {
        let output = reconcile(
            Path::new(&format!("overlay.{extension}")),
            original,
            &before,
            &after,
        )
        .unwrap();
        for line in original.lines().filter(|line| line.contains('#')) {
            let comment = &line[line.find('#').unwrap()..];
            assert!(output.contains(comment), "lost {comment:?} in {output:?}");
        }
    }

    #[rstest]
    #[case("toml", "# heading\n[git.repo]\nurl = 'url'\n[git.repo.config]\n'user.name' = 'Name' # explanation\n[other]\nvalue = 1\n", serde_json::json!({"git":{"repo":{"url":"url","config":{"user.name":"Name"}}},"other":{"value":1}}), serde_json::json!({"git":{"repo":{"url":"url"}},"other":{"value":1}}))]
    #[case("toml", "git.repo.config.'user.name' = 'Name' # explanation\nother = 1\n", serde_json::json!({"git":{"repo":{"config":{"user.name":"Name"}}},"other":1}), serde_json::json!({"git":{"repo":{"config":{}}},"other":1}))]
    #[case("yaml", "# heading\ngit:\n  repo:\n    url: 'url'\n    config:\n      'user.name': 'Name' # explanation\nother:\n  value: 1\n", serde_json::json!({"git":{"repo":{"url":"url","config":{"user.name":"Name"}}},"other":{"value":1}}), serde_json::json!({"git":{"repo":{"url":"url","config":{}}},"other":{"value":1}}))]
    #[case("toml", "prefix = ['a', 'b']\ngit = { repo = { config = {'user.name' = 'Name'} } } # explanation\n", serde_json::json!({"prefix":["a","b"],"git":{"repo":{"config":{"user.name":"Name"}}}}), serde_json::json!({"prefix":["a","b"],"git":{"repo":{"config":{}}}}))]
    fn removal_preserves_unrelated_sections_and_comments(
        #[case] extension: &str,
        #[case] original: &str,
        #[case] before: Value,
        #[case] after: Value,
    ) {
        let output = reconcile(
            Path::new(&format!("overlay.{extension}")),
            original,
            &before,
            &after,
        )
        .unwrap();
        assert!(output.contains("# explanation"));
    }

    #[rstest]
    #[case("toml", "values = [\r\n  'one', # first\r\n  'two', # second\r\n]\r\nkeep = 'untouched'", vec!["one", "two", "three"])]
    #[case("toml", "values = [\r\n  'one', # first\r\n  'two', # second\r\n]\r\nkeep = 'untouched'", vec!["one"])]
    #[case("yaml", "values:\r\n  - 'one' # first\r\n  - 'two' # second\r\nkeep: 'untouched'", vec!["one", "two", "three"])]
    fn editing_sequences_preserves_unchanged_elements_and_their_comments(
        #[case] extension: &str,
        #[case] original: &str,
        #[case] values: Vec<&str>,
    ) {
        let before = json!({"values": ["one", "two"], "keep": "untouched"});
        let after = json!({"values": values, "keep": "untouched"});
        let output = reconcile(
            Path::new(&format!("overlay.{extension}")),
            original,
            &before,
            &after,
        )
        .unwrap();
        assert!(output.contains("'one'"));
        assert!(output.contains("# first\r\n"));
        assert!(output.ends_with("'untouched'"));
    }

    #[test]
    fn shared_yaml_anchors_are_not_changed_through_an_alias() {
        let original = "defaults: &defaults\n  name: old\nselected: *defaults\n";
        let before: Value = serde_yml::from_str(original).unwrap();
        let mut after = before.clone();
        after["selected"]["name"] = json!("new");
        assert!(reconcile(Path::new("overlay.yaml"), original, &before, &after).is_err());
    }

    #[rstest]
    #[case(
        "toml",
        "[git.'repo.with[dots]'.config]\n'user.name' = 'old' # identity\n"
    )]
    #[case(
        "yaml",
        "git:\n  'repo.with[dots]':\n    config:\n      'user.name': 'old' # identity\n"
    )]
    fn literal_key_segments_are_not_interpreted_as_query_syntax(
        #[case] extension: &str,
        #[case] original: &str,
    ) {
        let before = json!({"git":{"repo.with[dots]":{"config":{"user.name":"old"}}}});
        let after = json!({"git":{"repo.with[dots]":{"config":{"user.name":"new"}}}});
        assert_eq!(
            reconcile(
                Path::new(&format!("overlay.{extension}")),
                original,
                &before,
                &after
            )
            .unwrap(),
            original.replace("'old'", "'new'")
        );
    }
}
