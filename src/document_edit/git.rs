//! Git config token edits. Git remains the semantic parser and validates the result.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::ops::Range;
use std::path::Path;

use anyhow::{Context, Result, ensure};

use crate::actions::git::config::ConfigValue;
use crate::actions::git::index::IndexLock;
use crate::status::configuration::normalized_key;

struct Entry {
    key: String,
    record: Range<usize>,
    removal: Range<usize>,
    value: Range<usize>,
    has_equals: bool,
}

/// Tokenize complete logical records, retaining comments, continuations and line endings.
fn entries(source: &str) -> Result<(Vec<Entry>, BTreeMap<String, usize>)> {
    let mut entries = Vec::new();
    let mut sections = BTreeMap::new();
    let mut section = String::new();
    // Keep offsets relative to the original bytes so patches never consume the BOM.
    let mut offset = source
        .strip_prefix('\u{feff}')
        .map_or(0, |_| '\u{feff}'.len_utf8());
    while offset < source.len() {
        let mut start = offset;
        let mut quoted = false;
        let mut escaped = false;
        let mut comment = None;
        for (index, character) in source[start..].char_indices() {
            let position = start + index;
            offset = position + character.len_utf8();
            if escaped {
                // CRLF continuations consume both bytes of the physical line ending.
                escaped = character == '\r';
                continue;
            }
            if character == '\n' {
                break;
            }
            if comment.is_some() {
                continue;
            }
            match character {
                '\\' => escaped = true,
                '"' => quoted = !quoted,
                '#' | ';' if !quoted => comment = Some(position),
                _ => {}
            }
        }
        let end = comment.unwrap_or(offset);
        let mut raw = &source[start..end];
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let inline_section = trimmed.starts_with('[');
        if inline_section {
            let mut quoted = false;
            let mut escaped = false;
            // Brackets inside quoted subsection names or assignment values are not delimiters.
            let close = trimmed
                .char_indices()
                .find_map(|(index, character)| {
                    if escaped {
                        escaped = false;
                    } else {
                        match character {
                            '\\' => escaped = true,
                            '"' => quoted = !quoted,
                            ']' if !quoted => return Some(index),
                            _ => {}
                        }
                    }
                    None
                })
                .context("invalid Git section")?;
            let header = trimmed[1..close].trim();
            section = if let Some(quote) = header.find('"') {
                let name = header[..quote].trim().to_ascii_lowercase();
                let mut subsection = String::new();
                let mut escaped = false;
                for character in header[quote + 1..].chars() {
                    if escaped {
                        subsection.push(character);
                        escaped = false;
                    } else if character == '\\' {
                        escaped = true;
                    } else if character == '"' {
                        break;
                    } else {
                        subsection.push(character);
                    }
                }
                format!("{name}.{subsection}")
            } else {
                // Deprecated dotted section syntax lowercases its subsection as Git does.
                header.to_ascii_lowercase()
            };
            sections.insert(section.clone(), offset);
            // The assignment shares the header's record, but edits must leave the header intact.
            start += raw.len() - raw.trim_start().len() + close + 1;
            raw = &source[start..end];
            if raw.trim().is_empty() {
                continue;
            }
        }
        ensure!(!section.is_empty(), "Git value outside a section");
        let indent = raw.len() - raw.trim_start().len();
        let name_end = raw[indent..]
            .find(|character: char| !character.is_ascii_alphanumeric() && character != '-')
            .map_or(raw.len(), |index| indent + index);
        let name = &raw[indent..name_end];
        ensure!(!name.is_empty(), "invalid Git variable name");
        let equals = raw[name_end..]
            .find('=')
            .map(|index| start + name_end + index);
        let value_start = equals.map_or(start + name_end, |position| {
            let rest = &source[position + 1..end];
            position + 1 + rest.len() - rest.trim_start_matches([' ', '\t']).len()
        });
        let value_end = start + raw.trim_end_matches([' ', '\t', '\r', '\n']).len();
        entries.push(Entry {
            key: normalized_key(&format!("{section}.{name}")),
            record: start..offset,
            // Keep the header's line ending and comment when removing a same-line assignment.
            removal: start..if inline_section {
                value_end.max(value_start)
            } else {
                offset
            },
            value: value_start..value_end.max(value_start),
            has_equals: equals.is_some(),
        });
    }
    Ok((entries, sections))
}

fn quoted(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
        .replace('\u{8}', "\\b");
    format!("\"{escaped}\"")
}

pub(crate) fn edit(source: &str, edits: &BTreeMap<String, Option<ConfigValue>>) -> Result<String> {
    let before = values(source)?;
    let (entries, sections) = entries(source)?;
    let ending = super::newline(source);
    let mut patches = Vec::new();
    for (key, value) in edits {
        let key = normalized_key(key);
        if before.get(&key).map(Vec::as_slice).unwrap_or_default()
            == value.as_ref().map(ConfigValue::values).unwrap_or_default()
        {
            continue;
        }
        let matching: Vec<_> = entries.iter().filter(|entry| entry.key == key).collect();
        let values = value.as_ref().map(ConfigValue::values).unwrap_or_default();
        for (index, entry) in matching.iter().enumerate() {
            if let Some(value) = values.get(index) {
                if before.get(&key).and_then(|values| values.get(index)) == Some(value) {
                    continue;
                }
                let old = &source[entry.value.clone()];
                let plain = !value.is_empty()
                    && value.trim() == *value
                    && !value.contains(['#', ';', '"', '\\', '\n', '\r', '\t', '\u{8}']);
                let token = if !old.starts_with('"') && plain {
                    value.to_string()
                } else {
                    quoted(value)
                };
                let token = if entry.has_equals {
                    token
                } else {
                    format!(" = {token}")
                };
                patches.push((entry.value.clone(), token));
            } else {
                // Preserve an inline comment as a standalone comment when its key is removed.
                let suffix = &source[entry.value.end..entry.removal.end];
                let comment = suffix.find(['#', ';']).map(|index| &suffix[index..]);
                patches.push((
                    entry.removal.clone(),
                    comment.unwrap_or_default().to_owned(),
                ));
            }
        }
        if values.len() > matching.len() {
            let (section, name) = key
                .rsplit_once('.')
                .context("invalid Git configuration key")?;
            let (offset, mut inserted) = if let Some(last) = matching.last() {
                (last.record.end, String::new())
            } else if let Some(offset) = sections.get(section) {
                (*offset, String::new())
            } else {
                let header = if let Some((section, subsection)) = section.split_once('.') {
                    format!("[{section} {}]", quoted(subsection))
                } else {
                    format!("[{section}]")
                };
                (source.len(), format!("{header}{ending}"))
            };
            if offset > 0 && !source[..offset].ends_with('\n') {
                inserted.insert_str(0, ending);
            }
            for value in &values[matching.len()..] {
                inserted.push_str(&format!("\t{name} = {}{ending}", quoted(value)));
            }
            patches.push((offset..offset, inserted));
        }
    }
    let appended = patches
        .iter()
        .any(|(range, _)| range.is_empty() && range.start == source.len());
    // At a shared boundary insertions precede removal/replacement in final source.
    patches.sort_by(|(left, _), (right, _)| {
        right
            .start
            .cmp(&left.start)
            .then_with(|| right.end.cmp(&left.end))
    });
    let mut result = source.to_owned();
    for (range, value) in patches {
        result.replace_range(range, &value);
    }
    if appended && !source.is_empty() && !source.ends_with('\n') && result.ends_with(ending) {
        result.truncate(result.len() - ending.len());
    }
    let mut expected = before;
    for (key, value) in edits {
        if let Some(value) = value {
            ensure!(
                !value.values().is_empty(),
                "Git config value lists must not be empty"
            );
            expected.insert(normalized_key(key), value.values().to_vec());
        } else {
            expected.remove(&normalized_key(key));
        }
    }
    ensure!(
        values(&result)? == expected,
        "edited Git configuration does not match the requested changes"
    );
    Ok(result)
}

fn values(source: &str) -> Result<BTreeMap<String, Vec<String>>> {
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(source.as_bytes())?;
    let config = git2::Config::open(file.path()).context("edited Git configuration is invalid")?;
    let mut actual: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut entries = config.entries(None)?;
    while let Some(entry) = entries.next() {
        let entry = entry?;
        if entry.include_depth() == 0 {
            actual
                .entry(normalized_key(entry.name()?))
                .or_default()
                .push(
                    if entry.has_value() {
                        entry.value().context("Git value is not UTF-8")?
                    } else {
                        "true"
                    }
                    .to_owned(),
                );
        }
    }
    Ok(actual)
}

pub(crate) fn write(path: &Path, edits: BTreeMap<String, Option<ConfigValue>>) -> Result<()> {
    let mut lock = IndexLock::acquire(path)?;
    let original = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    let result = edit(&original, &edits)?;
    if result != original {
        lock.publish(path, result.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case("\u{feff}[user]\n name = Old\n", "Old")]
    #[case("\u{feff}[user]\n name = Old\n", "New")]
    #[case("\u{feff}# identity\r\n[user]\r\n name = Old", "Old")]
    #[case("\u{feff}# identity\r\n[user]\r\n name = Old", "New")]
    fn updating_or_retaining_a_bom_prefixed_value_preserves_original_bytes(
        #[case] original: &str,
        #[case] value: &str,
    ) {
        assert_eq!(
            edit(
                original,
                &BTreeMap::from([("user.name".into(), Some(value.to_owned().into()))]),
            )
            .unwrap(),
            original.replace("Old", value)
        );
    }

    #[rstest]
    #[case(
        "[user] name = Old # identity\n email = kept\n",
        "user.name",
        Some(&["New"][..]),
        "[user] name = New # identity\n email = kept\n"
    )]
    #[case(
        "[user] name = Old # identity\n email = kept\n",
        "user.name",
        None,
        "[user] # identity\n email = kept\n"
    )]
    #[case(
        "[user] name = Old\r\n email = kept\r\n",
        "user.name",
        None,
        "[user]\r\n email = kept\r\n"
    )]
    #[case("[user] name = Old", "user.name", None, "[user]")]
    #[case(
        "[user] name = Old",
        "user.name",
        Some(&["Old", "New"][..]),
        "[user] name = Old\n\tname = \"New\""
    )]
    #[case(
        "[user] name = Old # identity\n[other]\n value = kept\n",
        "user.name",
        Some(&["Old", "New"][..]),
        "[user] name = Old # identity\n\tname = \"New\"\n[other]\n value = kept\n"
    )]
    #[case(
        "[user] name = Old\n[other]\n value = kept\n",
        "user.email",
        Some(&["new@example.org"][..]),
        "[user] name = Old\n\temail = \"new@example.org\"\n[other]\n value = kept\n"
    )]
    #[case(
        "[remote \"case]name\"] url = \"Old]value\" # identity\n",
        "remote.case]name.url",
        Some(&["New]value"][..]),
        "[remote \"case]name\"] url = \"New]value\" # identity\n"
    )]
    #[case(
        "[remote \"case\\\"]name\"] url = \"Old]value\" # identity\n",
        "remote.case\"]name.url",
        None,
        "[remote \"case\\\"]name\"] # identity\n"
    )]
    #[case(
        "[user] name = \"Old]value\"\n",
        "user.name",
        Some(&["New]value"][..]),
        "[user] name = \"New]value\"\n"
    )]
    fn editing_same_line_assignments_preserves_headers_comments_and_section_semantics(
        #[case] original: &str,
        #[case] key: &str,
        #[case] requested: Option<&[&str]>,
        #[case] expected: &str,
    ) {
        let value = requested.map(|values| {
            ConfigValue::Multiple(values.iter().map(|value| (*value).to_owned()).collect())
        });
        assert_eq!(
            edit(original, &BTreeMap::from([(key.into(), value)])).unwrap(),
            expected
        );
    }

    #[rstest]
    #[case(
        "[user]\n name = \"old\" # identity\n[keep]\n value = last",
        "user.name"
    )]
    #[case(
        "[remote \"case.sensitive\"]\r\n url = old # identity\r\n[keep]\r\n value = last",
        "remote.case.sensitive.url"
    )]
    #[case(
        "[user]\n name = o\\\nld # identity\n[keep]\n value = last",
        "user.name"
    )]
    #[case(
        "[user]\r\n name = o\\\r\nld # identity\r\n[keep]\r\n value = last",
        "user.name"
    )]
    fn changing_values_keeps_inline_comments_and_unrelated_final_lines(
        #[case] original: &str,
        #[case] key: &str,
    ) {
        let output = edit(
            original,
            &BTreeMap::from([(key.into(), Some("new".to_owned().into()))]),
        )
        .unwrap();
        assert!(output.contains("# identity"));
        assert!(output.ends_with(" value = last"));
        assert_eq!(
            edit(
                &output,
                &BTreeMap::from([(key.into(), Some("new".to_owned().into()))])
            )
            .unwrap(),
            output
        );
    }

    #[test]
    fn unchanged_selected_entries_keep_their_verbatim_boolean_and_escape_syntax() {
        let original = "[section]\n enabled # boolean\n name = \"o\\tld\" # escaped\n";
        let edits = BTreeMap::from([
            ("section.enabled".into(), Some("true".to_owned().into())),
            ("section.name".into(), Some("new".to_owned().into())),
        ]);
        let output = edit(original, &edits).unwrap();
        assert!(output.contains(" enabled # boolean\n"));
        assert!(output.contains(" name = \"new\" # escaped\n"));
    }

    #[test]
    fn replacing_multivars_keeps_comments_spacing_and_section_order() {
        let original = "# heading\r\n[user]\r\n  name  = old # keep\r\n  email = x\r\n[user]\r\n\tname = other\r\n[z]\r\nvalue = final";
        let edits = BTreeMap::from([(
            "user.name".into(),
            Some(ConfigValue::Multiple(vec!["new".into(), "last".into()])),
        )]);
        assert_eq!(
            edit(original, &edits).unwrap(),
            original
                .replace("= old", "= new")
                .replace("= other", "= last")
        );
    }

    #[test]
    fn removing_values_retains_their_inline_comments() {
        let original = "[user]\nname = old # explanation\nemail = x\n";
        assert_eq!(
            edit(original, &BTreeMap::from([("user.name".into(), None)])).unwrap(),
            "[user]\n# explanation\nemail = x\n"
        );
    }
}
