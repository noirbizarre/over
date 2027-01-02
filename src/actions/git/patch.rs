//! Select changes between immutable snapshots, independently of their destination.

use std::collections::{BTreeMap, BTreeSet};
use std::io::IsTerminal as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use anyhow::{Context as _, Result, ensure};
use git2::{Oid, Repository};

use crate::actions::git::diff::Scratch;
use crate::materialize::virtual_checkout::git::build_content_tree;
use crate::utils::GIT_ROUTING_VARIABLES;

pub(crate) type Snapshot = BTreeMap<PathBuf, (Oid, i32)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Hunk,
    Mode,
    Addition,
    Deletion,
    Binary,
}

pub(crate) struct Unit {
    pub kind: Kind,
    /// Position and count among the choices of one file, as `git add -p` numbers them.
    pub position: (usize, usize),
    /// Git's file header, carried only by the first choice of a file.
    pub header: Vec<u8>,
    /// The change as Git renders it, colored and filtered when the user configured that.
    pub display: Vec<u8>,
}

/// One hunk of Git's plain patch: the same text the user is shown decides what is staged.
struct Hunk {
    /// Index of the first old line the hunk covers, or follows for a pure insertion.
    start: usize,
    lines: Vec<(u8, Vec<u8>)>,
}

struct File {
    path: PathBuf,
    before: Option<(Oid, i32)>,
    after: Option<(Oid, i32)>,
    hunks: Vec<(usize, Hunk)>,
    atomic: Option<usize>,
    mode: Option<usize>,
}

pub(crate) struct Session {
    pub units: Vec<Unit>,
    files: Vec<File>,
}

/// Run Git the way `git add -p` does, against the private objects of a comparison.
struct Git<'a> {
    scratch: &'a Scratch,
    directory: &'a Path,
}

impl Git<'_> {
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command.current_dir(self.directory);
        // A parent Git command may have exported a different repository/index.
        for variable in GIT_ROUTING_VARIABLES {
            command.env_remove(variable);
        }
        command.envs(self.scratch.environment());
        command
    }

    fn output(&self, args: &[String]) -> Result<Output> {
        self.command("git")
            .args(args)
            .stderr(Stdio::inherit())
            .output()
            .context("failed to run Git")
    }

    /// libgit2 ignores `GIT_CONFIG_GLOBAL` and includes some conditions differently,
    /// so ask Git itself to read the settings it would apply.
    fn config(&self, key: &str, kind: Option<&str>) -> Result<Option<String>> {
        let mut args = vec!["config".to_owned()];
        args.extend(kind.map(str::to_owned));
        args.extend(["--get".to_owned(), key.to_owned()]);
        let output = self.output(&args)?;
        // Exit status 1 only says that the key is unset.
        if output.status.code() == Some(1) {
            return Ok(None);
        }
        ensure!(output.status.success(), "cannot read Git setting '{key}'");
        Ok(Some(
            String::from_utf8(output.stdout)?
                .trim_end_matches(['\r', '\n'])
                .to_owned(),
        ))
    }

    fn wants_color(&self) -> Result<bool> {
        if let Some(color) = crate::ui::style::color_option() {
            return Ok(color);
        }
        let output = self.output(&[
            "config".to_owned(),
            "--get-colorbool".to_owned(),
            "color.diff".to_owned(),
            std::io::stdout().is_terminal().to_string(),
        ])?;
        Ok(output.stdout.starts_with(b"true"))
    }

    fn diff(&self, left: Oid, right: Oid, color: bool) -> Result<Vec<u8>> {
        let mut args = vec![
            "diff-tree".to_owned(),
            "-r".to_owned(),
            "-p".to_owned(),
            "--no-ext-diff".to_owned(),
            "--no-textconv".to_owned(),
            if color { "--color" } else { "--no-color" }.to_owned(),
        ];
        // Plumbing ignores these settings, which `git add -p` therefore passes itself.
        if let Some(context) = self.config("diff.context", Some("--int"))? {
            args.push(format!("--unified={context}"));
        }
        if let Some(context) = self.config("diff.interHunkContext", Some("--int"))? {
            args.push(format!("--inter-hunk-context={context}"));
        }
        if let Some(algorithm) = self.config("diff.algorithm", None)? {
            args.push(format!("--diff-algorithm={algorithm}"));
        }
        args.extend([left.to_string(), right.to_string()]);
        let output = self.output(&args)?;
        ensure!(
            output.status.success(),
            "Git diff failed ({})",
            output.status
        );
        Ok(output.stdout)
    }

    fn filter(&self, filter: &str, input: Vec<u8>) -> Result<Vec<u8>> {
        // Git runs the filter through a shell, so users configure it with arguments.
        let mut child = self
            .command("sh")
            .arg("-c")
            .arg(filter)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .with_context(|| format!("failed to run '{filter}'"))?;
        let mut stdin = child.stdin.take().context("missing filter input pipe")?;
        // Feed from a thread: a filter that streams would otherwise deadlock on full pipes.
        let writer = std::thread::spawn(move || std::io::Write::write_all(&mut stdin, &input));
        let output = child.wait_with_output()?;
        ensure!(output.status.success(), "failed to run '{filter}'");
        writer
            .join()
            .map_err(|_| anyhow::anyhow!("failed to feed '{filter}'"))?
            .with_context(|| format!("failed to feed '{filter}'"))?;
        Ok(output.stdout)
    }
}

fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split_inclusive(|byte| *byte == b'\n').collect()
}

fn parse_hunk(text: &[&[u8]]) -> Result<Hunk> {
    let header = std::str::from_utf8(text[0].split(|byte| *byte == b'+').next().unwrap_or(&[]))?;
    let range = header
        .strip_prefix("@@ -")
        .context("unexpected hunk header from Git")?
        .trim_end();
    let (start, count) = range.split_once(',').unwrap_or((range, "1"));
    let start: usize = start.parse()?;
    let mut hunk = Hunk {
        // An empty old range names the line the insertion follows.
        start: if count == "0" {
            start
        } else {
            start
                .checked_sub(1)
                .context("unexpected hunk range from Git")?
        },
        lines: Vec::new(),
    };
    for line in &text[1..] {
        match line.first() {
            Some(b'\\') => {
                let previous = hunk
                    .lines
                    .last_mut()
                    .context("unexpected marker from Git")?;
                if previous.1.ends_with(b"\n") {
                    previous.1.pop();
                }
            }
            // `diff.suppressBlankEmpty` omits the marker of an empty context line.
            Some(b'\n' | b'\r') => hunk.lines.push((b' ', line.to_vec())),
            Some(marker @ (b' ' | b'+' | b'-')) => hunk.lines.push((*marker, line[1..].to_vec())),
            _ => anyhow::bail!("unexpected hunk line from Git"),
        }
    }
    Ok(hunk)
}

fn apply_hunks<'a>(content: &[u8], hunks: impl Iterator<Item = &'a Hunk>) -> Result<Vec<u8>> {
    let old = lines(content);
    let mut result = Vec::new();
    let mut position = 0;
    for hunk in hunks {
        let skipped = old
            .get(position..hunk.start)
            .context("hunk does not apply to the staged content")?;
        result.extend(skipped.concat());
        position = hunk.start;
        for (marker, line) in &hunk.lines {
            if *marker != b'+' {
                ensure!(
                    old.get(position) == Some(&line.as_slice()),
                    "hunk does not apply to the staged content"
                );
                position += 1;
            }
            if *marker != b'-' {
                result.extend_from_slice(line);
            }
        }
    }
    result.extend(old.get(position..).unwrap_or_default().concat());
    Ok(result)
}

impl Session {
    pub fn prepare(
        scratch: &Scratch,
        directory: &Path,
        before: &Snapshot,
        after: &Snapshot,
    ) -> Result<Self> {
        let mut session = Self {
            units: Vec::new(),
            files: Vec::new(),
        };
        let paths: BTreeSet<_> = before.keys().chain(after.keys()).cloned().collect();
        for path in &paths {
            ensure!(
                !path
                    .ancestors()
                    .skip(1)
                    .any(|parent| paths.contains(parent)),
                "cannot patch a file/directory replacement at '{}'",
                path.display()
            );
        }
        let git = Git { scratch, directory };
        let color = git.wants_color()?;
        let filter = if color {
            git.config("interactive.diffFilter", None)?
        } else {
            None
        };
        for path in paths {
            let old = before.get(&path).copied();
            let new = after.get(&path).copied();
            if old != new {
                session.push_file(&git, path, old, new, color, filter.as_deref())?;
            }
        }
        Ok(session)
    }

    fn push_file(
        &mut self,
        git: &Git<'_>,
        path: PathBuf,
        old: Option<(Oid, i32)>,
        new: Option<(Oid, i32)>,
        color: bool,
        filter: Option<&str>,
    ) -> Result<()> {
        let tree = |entry: Option<(Oid, i32)>| {
            build_content_tree(
                &git.scratch.repo,
                &entry
                    .map(|entry| (path.clone(), entry))
                    .into_iter()
                    .collect(),
            )
            .map(|tree| tree.id())
        };
        let (left, right) = (tree(old)?, tree(new)?);
        let plain = git.diff(left, right, false)?;
        let colored = if color {
            let colored = git.diff(left, right, true)?;
            Some(match filter {
                Some(filter) => git.filter(filter, colored)?,
                None => colored,
            })
        } else {
            None
        };
        let plain_lines = lines(&plain);
        let shown = colored
            .as_deref()
            .map_or_else(|| plain_lines.clone(), lines);
        ensure!(
            shown.len() == plain_lines.len(),
            "mismatched output from interactive.diffFilter: it must keep one output line per input line"
        );
        let text = |range: std::ops::Range<usize>| shown[range].concat();
        let starts: Vec<_> = (0..plain_lines.len())
            .filter(|line| plain_lines[*line].starts_with(b"@@ "))
            .collect();
        let head = starts.first().copied().unwrap_or(plain_lines.len());
        let mut file = File {
            path: path.clone(),
            before: old,
            after: new,
            hunks: Vec::new(),
            atomic: None,
            mode: None,
        };
        let binary = plain_lines[..head]
            .iter()
            .any(|line| line.starts_with(b"Binary files "));
        let first = self.units.len();
        let push = |units: &mut Vec<Unit>, kind, header, display| {
            units.push(Unit {
                kind,
                position: (0, 0),
                header,
                display,
            });
            units.len() - 1
        };
        if old.is_none() || new.is_none() || binary {
            let kind = if binary {
                Kind::Binary
            } else if old.is_none() {
                Kind::Addition
            } else {
                Kind::Deletion
            };
            file.atomic = Some(push(
                &mut self.units,
                kind,
                text(0..head),
                text(head..plain_lines.len()),
            ));
        } else {
            let mode =
                |line: &&[u8]| line.starts_with(b"old mode ") || line.starts_with(b"new mode ");
            let mut header = Vec::new();
            let mut change = Vec::new();
            for line in 0..head {
                if mode(&plain_lines[line]) {
                    change.extend_from_slice(shown[line]);
                } else {
                    header.extend_from_slice(shown[line]);
                }
            }
            if !change.is_empty() {
                file.mode = Some(push(
                    &mut self.units,
                    Kind::Mode,
                    std::mem::take(&mut header),
                    change,
                ));
            }
            for (number, start) in starts.iter().enumerate() {
                let end = starts.get(number + 1).copied().unwrap_or(plain_lines.len());
                let hunk = parse_hunk(&plain_lines[*start..end])?;
                let id = push(
                    &mut self.units,
                    Kind::Hunk,
                    std::mem::take(&mut header),
                    text(*start..end),
                );
                file.hunks.push((id, hunk));
            }
        }
        let count = self.units.len() - first;
        for (number, unit) in self.units[first..].iter_mut().enumerate() {
            unit.position = (number + 1, count);
        }
        self.files.push(file);
        Ok(())
    }

    /// Return only accepted updates; an absent update never removes a path.
    pub fn apply(
        &self,
        repo: &Repository,
        accepted: &BTreeSet<usize>,
    ) -> Result<BTreeMap<PathBuf, Option<(Oid, i32)>>> {
        ensure!(
            accepted.iter().all(|id| *id < self.units.len()),
            "invalid patch selection"
        );
        let mut updates = BTreeMap::new();
        for file in &self.files {
            if let Some(id) = file.atomic {
                if accepted.contains(&id) {
                    updates.insert(file.path.clone(), file.after);
                }
                continue;
            }
            let content_selected = file.hunks.iter().any(|(id, _)| accepted.contains(id));
            let mode_selected = file.mode.is_some_and(|id| accepted.contains(&id));
            if !content_selected && !mode_selected {
                continue;
            }
            let (mut oid, old_mode) = file.before.context("modified file has no destination")?;
            let (_, desired_mode) = file.after.context("modified file has no source")?;
            if content_selected {
                let content = apply_hunks(
                    repo.find_blob(oid)?.content(),
                    file.hunks
                        .iter()
                        .filter(|(id, _)| accepted.contains(id))
                        .map(|(_, hunk)| hunk),
                )?;
                oid = repo.blob(&content)?;
            }
            let entry = (
                oid,
                if mode_selected {
                    desired_mode
                } else {
                    old_mode
                },
            );
            if Some(entry) != file.before {
                updates.insert(file.path.clone(), Some(entry));
            }
        }
        Ok(updates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepare(repo: &Repository, before: &Snapshot, after: &Snapshot) -> Session {
        let scratch = Scratch::new(repo).unwrap();
        Session::prepare(&scratch, repo.path(), before, after).unwrap()
    }

    #[rstest::rstest]
    #[case::no_context("context = 0")]
    #[case::fused_hunks("interHunkContext = 20")]
    #[case::unmarked_blank_context("suppressBlankEmpty = true")]
    fn configured_diff_settings_keep_accepted_hunks_exact(#[case] setting: &str) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init_bare(dir.path()).unwrap();
        std::fs::write(
            dir.path().join("config"),
            format!("[core]\nbare = true\n[diff]\n{setting}\n"),
        )
        .unwrap();
        let before = "a\n\nb\n1\n2\n3\n4\n5\n6\n7\n8\n\nz\n";
        let after = before.replace("b\n", "b\nadded\n").replace("z\n", "");
        let snapshot = |text: &str| {
            [(
                PathBuf::from("file"),
                (repo.blob(text.as_bytes()).unwrap(), 0o100644),
            )]
            .into()
        };
        let session = prepare(&repo, &snapshot(before), &snapshot(&after));
        let expected_units = if setting.starts_with("interHunk") {
            1
        } else {
            2
        };
        assert_eq!(session.units.len(), expected_units);
        let all = (0..session.units.len()).collect();
        let updates = session.apply(&repo, &all).unwrap();
        assert_eq!(
            repo.find_blob(updates[&PathBuf::from("file")].unwrap().0)
                .unwrap()
                .content(),
            after.as_bytes()
        );
    }

    #[rstest::rstest]
    #[case(b"old\r\n", b"new\r\n")]
    #[case(b"old", b"new")]
    #[case(b"old\n", b"new")]
    #[case(b"old", b"new\n")]
    fn applying_text_hunks_preserves_exact_newline_bytes(
        #[case] before: &[u8],
        #[case] after: &[u8],
    ) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init_bare(dir.path()).unwrap();
        let snapshot =
            |bytes: &[u8]| [(PathBuf::from("file"), (repo.blob(bytes).unwrap(), 0o100644))].into();
        let session = prepare(&repo, &snapshot(before), &snapshot(after));
        let updates = session.apply(&repo, &[0].into()).unwrap();
        assert_eq!(
            repo.find_blob(updates[&PathBuf::from("file")].unwrap().0)
                .unwrap()
                .content(),
            after
        );
    }

    #[test]
    fn content_and_mode_changes_are_independently_selectable() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init_bare(dir.path()).unwrap();
        let old = repo.blob(b"old\n").unwrap();
        let new = repo.blob(b"new\n").unwrap();
        let path = PathBuf::from("file");
        let session = prepare(
            &repo,
            &[(path.clone(), (old, 0o100644))].into(),
            &[(path.clone(), (new, 0o100755))].into(),
        );
        assert_eq!(session.units.len(), 2);
        for (choices, expected) in [
            (vec![0], (old, 0o100755)),
            (vec![1], (new, 0o100644)),
            (vec![0, 1], (new, 0o100755)),
        ] {
            assert_eq!(
                session
                    .apply(&repo, &choices.into_iter().collect())
                    .unwrap()[&path],
                Some(expected)
            );
        }
        let mode_only = prepare(
            &repo,
            &[(path.clone(), (old, 0o100644))].into(),
            &[(path.clone(), (old, 0o100755))].into(),
        );
        assert_eq!(mode_only.units.len(), 1);
        assert_eq!(
            mode_only.apply(&repo, &[0].into()).unwrap()[&path],
            Some((old, 0o100755))
        );
    }

    #[test]
    fn skipped_length_changes_do_not_shift_later_selected_hunks() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init_bare(dir.path()).unwrap();
        let before = "first\n1\n2\n3\n4\n5\n6\n7\n8\n9\nlast\n";
        let after = before
            .replace("first", "first\ninserted")
            .replace("last", "changed");
        let snapshot = |text: &str| {
            [(
                PathBuf::from("file"),
                (repo.blob(text.as_bytes()).unwrap(), 0o100644),
            )]
            .into()
        };
        let session = prepare(&repo, &snapshot(before), &snapshot(&after));
        assert_eq!(session.units.len(), 2);
        let result = session.apply(&repo, &[1].into()).unwrap();
        let blob = repo
            .find_blob(result[&PathBuf::from("file")].unwrap().0)
            .unwrap();
        assert_eq!(blob.content(), before.replace("last", "changed").as_bytes());
        assert!(session.apply(&repo, &BTreeSet::new()).unwrap().is_empty());
        // The same engine can restore a selected edit toward an older snapshot.
        let reverse = prepare(&repo, &snapshot(&after), &snapshot(before));
        let result = reverse.apply(&repo, &[1].into()).unwrap();
        assert_eq!(
            repo.find_blob(result[&PathBuf::from("file")].unwrap().0)
                .unwrap()
                .content(),
            after.replace("changed", "last").as_bytes()
        );
    }

    #[test]
    fn skipped_atomic_changes_never_create_or_remove_files() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init_bare(dir.path()).unwrap();
        let snapshot = [(
            PathBuf::from("file"),
            (repo.blob(b"binary\0data").unwrap(), 0o100644),
        )]
        .into();
        for (before, after) in [(&Snapshot::new(), &snapshot), (&snapshot, &Snapshot::new())] {
            let session = prepare(&repo, before, after);
            assert!(session.apply(&repo, &BTreeSet::new()).unwrap().is_empty());
            assert_eq!(
                session
                    .apply(&repo, &[0].into())
                    .unwrap()
                    .get(&PathBuf::from("file")),
                Some(&after.get(&PathBuf::from("file")).copied())
            );
        }
    }
}
