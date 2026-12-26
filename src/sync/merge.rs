//! Merging a checkout file that was edited in the target and in its source
//! (`over sync --merge` and `over sync --mergetool`).
//!
//! The three inputs are the version recorded at the last sync (base), the
//! target's current content, and the source repository's current content. Text
//! files merge as Git merges them; anything else is left alone, because writing
//! conflict markers into a binary file would corrupt it.

use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context as _, Result, bail, ensure};

use crate::target_fs::Access;

/// How `over sync` treats a file edited on both sides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum MergeMode {
    /// Report the conflict and leave every file untouched.
    #[default]
    Off,
    /// Write the merge into the target, with Git conflict markers where both sides differ.
    Markers,
    /// Open Git's merge tool (the named one, or the configured `merge.tool`).
    Tool(Option<String>),
}

/// One side of a merge: the file's bytes in target form, and its Git file mode.
pub(super) type Side = Option<(Vec<u8>, i32)>;

/// What merging one file produced.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Merged {
    /// Both sides' edits combined without overlap.
    Clean { content: Vec<u8>, mode: i32 },
    /// Overlapping edits remain, marked in `content` for the user to settle.
    Conflicted { content: Vec<u8>, mode: i32 },
    /// Not mergeable as text, or the merge tool did not settle it: the target keeps
    /// the user's version.
    Kept,
}

/// A file Git can merge line by line: present on every side and text.
fn mergeable(side: &Side) -> bool {
    side.as_ref().is_some_and(|(bytes, mode)| {
        // A symlink's content is a path, and a NUL byte means binary data.
        *mode != 0o120000 && !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok()
    })
}

/// The mode the merged file takes: whichever side changed it, or `None` when both
/// changed it differently.
fn merged_mode(base: i32, local: i32, source: i32) -> Option<i32> {
    if local == source || source == base {
        Some(local)
    } else if local == base {
        Some(source)
    } else {
        None
    }
}

/// Merge `path`'s three versions according to `mode`.
pub(super) fn merge(
    path: &Path,
    base: &Side,
    local: &Side,
    source: &Side,
    mode: &MergeMode,
) -> Result<Merged> {
    if !(mergeable(base) && mergeable(local) && mergeable(source)) {
        return Ok(Merged::Kept);
    }
    let (Some((base, base_mode)), Some((local, local_mode)), Some((source, source_mode))) =
        (base, local, source)
    else {
        unreachable!("mergeable sides are all present");
    };
    let Some(file_mode) = merged_mode(*base_mode, *local_mode, *source_mode) else {
        // Both sides changed the executable bit differently; neither can win silently.
        return Ok(Merged::Kept);
    };

    // `git2::merge_file` does not initialize libgit2 itself and then fails with an empty
    // error. Callers normally opened a repository first; hashing is the cheapest call that
    // initializes it, so the merge also works as the first libgit2 call of a process.
    git2::Oid::hash_object(git2::ObjectType::Blob, b"")?;
    // Each input carries the path libgit2 reports in its results.
    let mut ancestor = git2::MergeFileInput::new();
    ancestor.content(base).path(path);
    let mut ours = git2::MergeFileInput::new();
    ours.content(local).path(path);
    let mut theirs = git2::MergeFileInput::new();
    theirs.content(source).path(path);
    let mut options = git2::MergeFileOptions::new();
    // Labels say which side each block came from; Git's own default would name
    // scratch files the user has never seen.
    options
        .ancestor_label("base")
        .our_label("target")
        .their_label("source");
    let result = git2::merge_file(&ancestor, &ours, &theirs, Some(&mut options))?;
    if result.is_automergeable() {
        return Ok(Merged::Clean {
            content: result.content().to_vec(),
            mode: file_mode,
        });
    }
    match mode {
        MergeMode::Off => Ok(Merged::Kept),
        MergeMode::Markers => Ok(Merged::Conflicted {
            content: result.content().to_vec(),
            mode: file_mode,
        }),
        MergeMode::Tool(tool) => Ok(
            match run_tool(path, base, local, source, tool.as_deref())? {
                Some(content) => Merged::Clean {
                    content,
                    mode: file_mode,
                },
                None => Merged::Kept,
            },
        ),
    }
}

/// Run `git` in `dir` with settings that keep the scratch repository independent
/// of the user's: no signing, no hooks, and a fixed identity.
fn git(dir: &Path) -> Command {
    let mut command = Command::new("git");
    // An inherited repository location would send these commands to the user's repository.
    for name in crate::utils::GIT_ROUTING_VARIABLES {
        command.env_remove(name);
    }
    command.current_dir(dir).args([
        "-c",
        "commit.gpgSign=false",
        "-c",
        "user.name=over",
        "-c",
        "user.email=over@localhost",
        "-c",
        "core.autocrlf=false",
        "-c",
        if cfg!(windows) {
            "core.hooksPath=NUL"
        } else {
            "core.hooksPath=/dev/null"
        },
    ]);
    command
}

/// Run a scratch-repository command quietly, failing with its error output.
fn quiet(dir: &Path, args: &[&str]) -> Result<()> {
    let output = git(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("failed to run git; the merge tool needs it")?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

/// Let `git mergetool` settle one file.
///
/// Git's tool library (and the user's `merge.tool` and `mergetool.*` settings) is
/// reachable only through a repository holding an unmerged path, so the three
/// versions are committed to a scratch repository and merged there. The file keeps
/// its real relative path, so editors pick the right syntax. Returns the settled
/// content, or `None` when the tool left the file unmerged.
fn run_tool(
    path: &Path,
    base: &[u8],
    local: &[u8],
    source: &[u8],
    tool: Option<&str>,
) -> Result<Option<Vec<u8>>> {
    let scratch = tempfile::tempdir().context("failed to create a merge scratch directory")?;
    let dir = scratch.path();
    let file = dir.join(path);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let name = path
        .to_str()
        .context("the merge tool needs a UTF-8 file name")?;
    let write = |content: &[u8]| std::fs::write(&file, content);

    quiet(dir, &["init", "-q", "--initial-branch=base"])?;
    write(base)?;
    quiet(dir, &["add", "--", name])?;
    quiet(dir, &["commit", "-q", "-m", "base"])?;
    quiet(dir, &["checkout", "-q", "-b", "source"])?;
    write(source)?;
    quiet(dir, &["commit", "-q", "-a", "-m", "source"])?;
    quiet(dir, &["checkout", "-q", "-b", "target", "base"])?;
    write(local)?;
    quiet(dir, &["commit", "-q", "-a", "-m", "target"])?;

    // A conflicting merge exits nonzero by design; what matters is the unmerged path it leaves.
    let merged = git(dir)
        .args(["merge", "-q", "--no-commit", "--no-ff", "source"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("failed to run git; the merge tool needs it")?;
    if !merged.success() {
        let mut mergetool = git(dir);
        mergetool.args(["mergetool", "--no-prompt"]);
        if let Some(tool) = tool {
            mergetool.arg(format!("--tool={tool}"));
        }
        // The tool is interactive: it needs the user's terminal.
        let status = mergetool
            .args(["--", name])
            .status()
            .context("failed to run git mergetool")?;
        if !status.success() {
            return Ok(None);
        }
        let unmerged = git(dir)
            .args(["ls-files", "-u", "--", name])
            .stdin(Stdio::null())
            .output()?;
        if !unmerged.status.success() {
            bail!("git ls-files failed while checking the merge result");
        }
        if !unmerged.stdout.is_empty() {
            return Ok(None);
        }
    }
    Ok(Some(std::fs::read(&file)?))
}

/// Replace a target file with its merged content, keeping its other attributes.
pub(super) fn write_merged(
    target: &Path,
    relative: &Path,
    access: &Access,
    content: &[u8],
    mode: i32,
) -> Result<()> {
    let on_disk = target.join(relative);
    crate::materialize::disposal::validate_relative_ancestors_with(target, &on_disk, access)?;
    ensure!(
        !on_disk.is_symlink(),
        "refusing to write through symlink '{}'",
        on_disk.display()
    );
    let access = access.child(relative);
    #[cfg(unix)]
    let file_mode = {
        use std::os::unix::fs::PermissionsExt;
        let permissions = access.fs.metadata(&on_disk, false)?.permissions();
        Some(crate::overlays::FileMode::from_bits(
            crate::materialize::virtual_checkout::git::executable_permissions(permissions, mode)
                .mode(),
        ))
    };
    #[cfg(not(unix))]
    let file_mode = {
        let _ = mode;
        None
    };
    access
        .fs
        .write(&on_disk, content, file_mode)
        .with_context(|| format!("failed to write '{}'", on_disk.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    fn side(text: &str) -> Side {
        Some((text.as_bytes().to_vec(), 0o100644))
    }

    #[test]
    fn edits_to_different_lines_merge_without_markers() {
        let merged = merge(
            Path::new("a.txt"),
            &side("one\ntwo\nthree\n"),
            &side("ONE\ntwo\nthree\n"),
            &side("one\ntwo\nTHREE\n"),
            &MergeMode::Markers,
        )
        .unwrap();
        assert_eq!(
            merged,
            Merged::Clean {
                content: b"ONE\ntwo\nTHREE\n".to_vec(),
                mode: 0o100644
            }
        );
    }

    #[test]
    fn edits_to_the_same_line_leave_labelled_markers_in_the_content() {
        let merged = merge(
            Path::new("a.txt"),
            &side("one\n"),
            &side("target\n"),
            &side("source\n"),
            &MergeMode::Markers,
        )
        .unwrap();
        let Merged::Conflicted { content, .. } = merged else {
            panic!("expected a conflict, got {merged:?}");
        };
        let text = String::from_utf8(content).unwrap();
        assert!(text.contains("<<<<<<< target"), "{text}");
        assert!(text.contains(">>>>>>> source"), "{text}");
        assert!(
            text.contains("target\n") && text.contains("source\n"),
            "{text}"
        );
    }

    #[test]
    fn overlapping_edits_are_kept_when_markers_were_not_requested() {
        let merged = merge(
            Path::new("a.txt"),
            &side("one\n"),
            &side("target\n"),
            &side("source\n"),
            &MergeMode::Off,
        )
        .unwrap();
        assert_eq!(merged, Merged::Kept);
    }

    #[rstest]
    #[case::binary_target(Some((vec![0, 1, 2], 0o100644)), side("a\n"), side("b\n"))]
    #[case::deleted_in_target(None, side("a\n"), side("b\n"))]
    #[case::deleted_in_source(side("c\n"), side("a\n"), None)]
    #[case::new_on_both_sides(side("a\n"), None, side("b\n"))]
    #[test]
    fn files_that_cannot_merge_as_text_keep_the_targets_version(
        #[case] local: Side,
        #[case] base: Side,
        #[case] source: Side,
    ) {
        let merged = merge(
            Path::new("a.txt"),
            &base,
            &local,
            &source,
            &MergeMode::Markers,
        )
        .unwrap();
        assert_eq!(merged, Merged::Kept);
    }

    /// Point Git at a configuration that defines a merge tool named `stub`, running
    /// `command`, without touching the user's own configuration.
    #[cfg(unix)]
    fn stub_tool(directory: &Path, command: &str) {
        let config = directory.join("gitconfig");
        std::fs::write(
            &config,
            format!("[mergetool \"stub\"]\n\tcmd = {command}\n\ttrustExitCode = true\n"),
        )
        .unwrap();
        // SAFETY: nextest runs each test in its own process, so no other thread reads the environment.
        unsafe {
            std::env::set_var("GIT_CONFIG_GLOBAL", &config);
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_merge_tool_that_settles_the_file_supplies_the_merged_content() {
        let directory = tempfile::tempdir().unwrap();
        // The tool resolves the file by taking the target's side.
        stub_tool(directory.path(), "cp \\\"$LOCAL\\\" \\\"$MERGED\\\"");
        let merged = merge(
            Path::new("conf/a.txt"),
            &side("one\n"),
            &side("target\n"),
            &side("source\n"),
            &MergeMode::Tool(Some("stub".into())),
        )
        .unwrap();
        assert_eq!(
            merged,
            Merged::Clean {
                content: b"target\n".to_vec(),
                mode: 0o100644
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_merge_tool_that_fails_keeps_the_targets_version() {
        let directory = tempfile::tempdir().unwrap();
        stub_tool(directory.path(), "false");
        let merged = merge(
            Path::new("a.txt"),
            &side("one\n"),
            &side("target\n"),
            &side("source\n"),
            &MergeMode::Tool(Some("stub".into())),
        )
        .unwrap();
        assert_eq!(merged, Merged::Kept);
    }

    #[rstest]
    #[case(0o100644, 0o100755, 0o100644, Some(0o100755))]
    #[case(0o100644, 0o100644, 0o100755, Some(0o100755))]
    #[case(0o100644, 0o100755, 0o100755, Some(0o100755))]
    #[case(0o100755, 0o100644, 0o100644, Some(0o100644))]
    #[test]
    fn the_merged_mode_follows_the_side_that_changed_it(
        #[case] base: i32,
        #[case] local: i32,
        #[case] source: i32,
        #[case] expected: Option<i32>,
    ) {
        // Three-way: both unchanged, or one changed, or both changed alike.
        assert_eq!(merged_mode(base, local, source), expected);
    }

    #[test]
    fn different_mode_changes_on_both_sides_have_no_merged_mode() {
        assert_eq!(merged_mode(0o100644, 0o100755, 0o120000), None);
    }

    #[test]
    fn scratch_git_commands_ignore_every_inherited_repository_location() {
        let command = git(Path::new("."));
        let removed: Vec<_> = command
            .get_envs()
            .filter_map(|(name, value)| value.is_none().then_some(name))
            .collect();
        for name in crate::utils::GIT_ROUTING_VARIABLES {
            assert!(removed.contains(&std::ffi::OsStr::new(name)), "{name}");
        }
    }
}
