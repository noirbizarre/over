use assert_cmd::Command;
use predicates::str::contains;
use rstest::rstest;
use std::fs;
use tempfile::TempDir;

fn command(root: &std::path::Path) -> Command {
    let mut command = Command::cargo_bin("over").unwrap();
    command
        .args(["--home"])
        .arg(root)
        .arg("edit")
        .env_remove("VISUAL")
        .env_remove("EDITOR")
        .env("NO_COLOR", "1");
    command
}

#[rstest]
#[case("bash")]
#[case("zsh")]
#[case("fish")]
#[case("powershell")]
#[case("elvish")]
fn generated_completions_include_edit(#[case] shell: &str) {
    Command::cargo_bin("over")
        .unwrap()
        .args(["completion", shell])
        .assert()
        .success()
        .stdout(contains("edit"));
}

#[test]
fn help_explains_root_selection_and_extra_operands_are_rejected() {
    Command::cargo_bin("over")
        .unwrap()
        .arg("--help")
        .assert()
        .success()
        .stdout(contains("edit"));
    Command::cargo_bin("over")
        .unwrap()
        .args(["edit", "--help"])
        .assert()
        .success()
        .stdout(contains("root descriptor"))
        .stdout(contains("VISUAL"))
        .stdout(contains("[OVERLAY]"));
    Command::cargo_bin("over")
        .unwrap()
        .args(["edit", "one", "two"])
        .assert()
        .code(2);
}

#[rstest]
#[case::missing_root(None, None, "no root descriptor")]
#[case::unknown_overlay(Some("unknown"), None, "not found")]
#[case::multiple(None, Some("multiple"), "expected exactly one root")]
#[case::directory(None, Some("invalid"), "must be a file")]
#[case::outside(Some("../outside"), None, "outside repository")]
#[case::administration(Some(".over"), None, "reserved repository administration")]
fn invalid_descriptor_targets_fail_before_launching_an_editor(
    #[case] overlay: Option<&str>,
    #[case] setup: Option<&str>,
    #[case] diagnostic: &str,
) {
    let temp = TempDir::new().unwrap();
    match setup {
        Some("multiple") => {
            fs::write(temp.path().join("over.yaml"), "").unwrap();
            fs::write(temp.path().join("over.toml"), "").unwrap();
        }
        Some("invalid") => fs::create_dir(temp.path().join("over.yaml")).unwrap(),
        _ => {}
    }
    let mut cmd = command(temp.path());
    if let Some(overlay) = overlay {
        cmd.arg(overlay);
    }
    cmd.assert().failure().stderr(contains(diagnostic));
}

#[rstest]
#[case(None, None, "set VISUAL or EDITOR")]
#[case(Some("  "), Some("\t"), "set VISUAL or EDITOR")]
#[case(Some("editor '"), Some("ignored"), "invalid quoting in VISUAL")]
#[case(Some("''"), None, "must name an editor executable")]
#[case(
    Some("over-nonexistent-editor-389"),
    Some("ignored"),
    "could not run editor from VISUAL"
)]
fn editor_configuration_errors_are_actionable(
    #[case] visual: Option<&str>,
    #[case] editor: Option<&str>,
    #[case] diagnostic: &str,
) {
    let temp = TempDir::new().unwrap();
    fs::write(temp.path().join("over.toml"), "malformed [").unwrap();
    let mut cmd = command(temp.path());
    if let Some(value) = visual {
        cmd.env("VISUAL", value);
    }
    if let Some(value) = editor {
        cmd.env("EDITOR", value);
    }
    cmd.assert().failure().stderr(contains(diagnostic));
}

#[rstest]
#[case(None, "no root descriptor")]
#[case(Some("unknown"), "not found")]
#[case(Some("../outside"), "outside repository")]
#[case(Some(".over"), "reserved repository administration")]
#[case(Some("not-a-directory"), "must be a directory")]
#[case(Some("ambiguous"), "expected exactly one overlay")]
#[case(Some("invalid"), "must be a file")]
fn invalid_targets_fail_before_starting_an_editor(
    #[case] overlay: Option<&str>,
    #[case] diagnostic: &str,
) {
    let temp = TempDir::new().unwrap();
    for directory in ["empty", "ambiguous", "invalid/over.toml"] {
        fs::create_dir_all(temp.path().join(directory)).unwrap();
    }
    for file in [
        "not-a-directory",
        "ambiguous/over.toml",
        "ambiguous/over.yaml",
    ] {
        fs::write(temp.path().join(file), "").unwrap();
    }
    let mut cmd = command(temp.path());
    if let Some(name) = overlay {
        cmd.arg(name);
    }
    // No editor is configured, so the diagnostic also proves target validation ran first.
    cmd.assert().failure().stderr(contains(diagnostic));
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    struct Fixture {
        _temp: TempDir,
        source: PathBuf,
        trace: PathBuf,
        state: PathBuf,
        editor: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = TempDir::new().unwrap();
            let source = temp.path().join("source with spaces");
            fs::create_dir(&source).unwrap();
            let editor = temp.path().join("recording editor");
            // NUL separators let assertions distinguish quoted arguments from accidental splitting.
            fs::write(
                &editor,
                "#!/bin/sh\nprintf '%s\\0' \"$@\" > \"$EDIT_TRACE\"\nprintf '%s' \"$PWD\" > \"$EDIT_CWD\"\nif [ \"${EDIT_SAVE:-0}\" = 1 ]; then\n  for path do :; done\n  [ ! -e \"$path\" ] || exit 98\n  printf '# saved by editor\\n' > \"$path\"\nfi\nexit \"${EDIT_EXIT:-0}\"\n",
            )
            .unwrap();
            fs::set_permissions(&editor, fs::Permissions::from_mode(0o755)).unwrap();
            Self {
                source,
                trace: temp.path().join("trace"),
                state: temp.path().join("state"),
                editor,
                _temp: temp,
            }
        }

        fn editor_command(&self) -> String {
            format!("'{}' --wait 'two words' '$HOME;*'", self.editor.display())
        }

        fn command(&self) -> Command {
            let mut cmd = command(&self.source);
            cmd.env("VISUAL", self.editor_command())
                .env("EDITOR", "over-this-editor-must-not-run")
                .env("EDIT_TRACE", &self.trace)
                .env("EDIT_CWD", self.trace.with_extension("cwd"))
                .env("XDG_STATE_HOME", &self.state)
                .env("XDG_CACHE_HOME", &self.state)
                .env("XDG_CONFIG_HOME", &self.state);
            cmd
        }

        fn assert_target(&self, relative: &str) {
            let bytes = fs::read(&self.trace).unwrap();
            let arguments: Vec<_> = bytes.split(|byte| *byte == 0).collect();
            assert_eq!(
                arguments,
                vec![
                    b"--wait".as_slice(),
                    b"two words",
                    b"$HOME;*",
                    self.source.join(relative).as_os_str().as_encoded_bytes(),
                    b""
                ]
            );
            assert!(!self.source.join(".over").exists());
            assert!(!self.state.exists());
            let editor_directory = fs::read_to_string(self.trace.with_extension("cwd")).unwrap();
            // macOS resolves /var through /private/var when the shell reports its cwd.
            assert_eq!(
                fs::canonicalize(editor_directory).unwrap(),
                fs::canonicalize(&self.source).unwrap()
            );
        }
    }

    #[rstest]
    #[case("toml")]
    #[case("yaml")]
    #[case("yml")]
    fn no_operand_always_edits_root_despite_host_defaults_and_overlay_cwd(#[case] extension: &str) {
        let fixture = Fixture::new();
        let contents = if extension == "toml" {
            "host_overlay = 'host'\n[apply]\ndefault_to_host = true\n"
        } else {
            "host_overlay: host\napply:\n  default_to_host: true\n"
        };
        let descriptor = format!("over.{extension}");
        fs::write(fixture.source.join(&descriptor), contents).unwrap();
        fs::create_dir(fixture.source.join("host")).unwrap();
        fs::write(fixture.source.join("host/over.toml"), "broken [").unwrap();
        fixture
            .command()
            .current_dir(fixture.source.join("host"))
            .assert()
            .success();
        fixture.assert_target(&descriptor);
        assert_eq!(
            fs::read_to_string(fixture.source.join(descriptor)).unwrap(),
            contents
        );
    }

    #[rstest]
    #[case("toml")]
    #[case("yaml")]
    #[case("yml")]
    fn literal_overlays_remain_editable_with_malformed_local_and_ancestor_configuration(
        #[case] extension: &str,
    ) {
        let fixture = Fixture::new();
        let name = "nested/literal [*]; overlay";
        fs::create_dir_all(fixture.source.join(name)).unwrap();
        fs::write(fixture.source.join("over.toml"), "broken [").unwrap();
        let descriptor = format!("{name}/over.{extension}");
        fs::write(
            fixture.source.join(&descriptor),
            "invalid: [\nuses: [missing]\n",
        )
        .unwrap();
        fixture.command().arg(name).assert().success();
        fixture.assert_target(&descriptor);
    }

    #[rstest]
    #[case(false)]
    #[case(true)]
    fn editor_is_used_when_visual_is_absent_or_blank(#[case] blank: bool) {
        let fixture = Fixture::new();
        fs::write(fixture.source.join("over.toml"), "").unwrap();
        let mut cmd = fixture.command();
        cmd.env_remove("VISUAL")
            .env("EDITOR", fixture.editor_command());
        if blank {
            cmd.env("VISUAL", "  ");
        }
        cmd.assert().success();
        fixture.assert_target("over.toml");
    }

    #[test]
    fn editor_exit_status_is_preserved() {
        let fixture = Fixture::new();
        fs::write(fixture.source.join("over.toml"), "").unwrap();
        fixture
            .command()
            .env("EDIT_EXIT", "23")
            .assert()
            .code(23)
            .stderr(contains("editor exited"));
        fixture.assert_target("over.toml");
    }

    #[test]
    fn relative_editor_paths_resolve_from_the_repository_root() {
        let fixture = Fixture::new();
        fs::write(fixture.source.join("over.toml"), "").unwrap();
        fs::copy(&fixture.editor, fixture.source.join("recording editor")).unwrap();
        fixture
            .command()
            .current_dir(fixture._temp.path())
            .env(
                "VISUAL",
                "'./recording editor' --wait 'two words' '$HOME;*'",
            )
            .assert()
            .success();
        fixture.assert_target("over.toml");
    }

    #[rstest]
    #[case::default("", "toml")]
    #[case::toml("format = 'toml'", "toml")]
    #[case::yaml("format = 'yaml'", "yaml")]
    #[case::malformed("broken [", "toml")]
    fn descriptorless_overlays_open_a_new_path_and_only_the_editor_can_create_it(
        #[case] root_config: &str,
        #[case] extension: &str,
        #[values(false, true)] save: bool,
    ) {
        let fixture = Fixture::new();
        fs::write(fixture.source.join("over.toml"), root_config).unwrap();
        fs::create_dir_all(fixture.source.join("nested/selected")).unwrap();
        let descriptor = format!("nested/selected/over.{extension}");
        fixture
            .command()
            .arg("nested/selected")
            .current_dir(fixture._temp.path())
            .env("EDIT_SAVE", if save { "1" } else { "0" })
            .assert()
            .success();
        fixture.assert_target(&descriptor);
        assert_eq!(fixture.source.join(&descriptor).exists(), save);
        if save {
            assert_eq!(
                fs::read_to_string(fixture.source.join(descriptor)).unwrap(),
                "# saved by editor\n"
            );
        }
        assert_eq!(
            fs::read_to_string(fixture.source.join("over.toml")).unwrap(),
            root_config
        );
    }

    #[test]
    fn editing_an_explicit_overlay_does_not_resolve_dependencies_or_apply_files_or_hooks() {
        let fixture = Fixture::new();
        let target = fixture._temp.path().join("deployment");
        fs::write(
            fixture.source.join("over.yaml"),
            format!("host_overlay: '{{{{ missing.host }}}}'\ntarget: '{}'\nhooks:\n  post-apply:\n    - 'exit 99'\n", target.display()),
        ).unwrap();
        fs::create_dir(fixture.source.join("selected")).unwrap();
        let contents = "uses: [nonexistent-dependency]\n";
        fs::write(fixture.source.join("selected/over.yaml"), contents).unwrap();
        fs::write(fixture.source.join("selected/file"), "must not deploy").unwrap();
        fixture.command().arg("selected").assert().success();
        fixture.assert_target("selected/over.yaml");
        assert!(!target.exists());
        assert_eq!(
            fs::read_to_string(fixture.source.join("selected/over.yaml")).unwrap(),
            contents
        );
    }

    #[test]
    fn descriptor_symlinks_are_followed_but_dangling_links_are_errors() {
        let fixture = Fixture::new();
        let descriptor = fixture.source.join("over.toml");
        let target = fixture.source.join("descriptor");
        fs::write(&target, "malformed [").unwrap();
        std::os::unix::fs::symlink(&target, &descriptor).unwrap();
        fixture.command().assert().success();
        fixture.assert_target("over.toml");
        fs::remove_file(target).unwrap();
        fixture
            .command()
            .assert()
            .failure()
            .stderr(contains("failed to inspect"));
    }
}
