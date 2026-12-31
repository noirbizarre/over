//! Shell execution fixtures are Unix-only; schema tests also run on Windows.
#![cfg(unix)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use git2::{Repository, Signature};
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use rstest::rstest;
use serde_json::json;
use tempfile::TempDir;

struct Fixture {
    _temp: TempDir,
    source: PathBuf,
    target: PathBuf,
    trace: PathBuf,
}

// Only the Linux-only Flatpak tests use it; unused on macOS (-D warnings).
// Serve descriptors locally so URL tests exercise fetching without external repositories.
#[cfg(target_os = "linux")]
struct ReferenceServer {
    url: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "linux")]
impl ReferenceServer {
    fn new(body: impl Into<String>) -> Self {
        let body = body.into();
        Self::serve(move |_| Some(body.as_bytes().to_vec()))
    }

    fn serve(handler: impl Fn(&str) -> Option<Vec<u8>> + Send + 'static) -> Self {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!(
            "http://{}/opaque?not-an-app-id=true",
            listener.local_addr().unwrap()
        );
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let worker = std::thread::spawn(move || {
            while !stopping.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                            .unwrap();
                        let mut request = [0; 8192];
                        let count = stream.read(&mut request).unwrap_or_default();
                        let request = String::from_utf8_lossy(&request[..count]);
                        let path = request.split_whitespace().nth(1).unwrap_or("/");
                        let body = handler(path);
                        let status = if body.is_some() {
                            "200 OK"
                        } else {
                            "404 Not Found"
                        };
                        let body = body.unwrap_or_default();
                        let response = format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.write_all(&body);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5))
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        });
        Self {
            url,
            stop,
            worker: Some(worker),
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for ReferenceServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        self.worker.take().unwrap().join().unwrap();
    }
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires real Flatpak with build/export support; uses an isolated local installation"]
fn real_flatpak_url_and_id_installs_converge_on_repeated_application() {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({}));
    let build = fixture.target.join("build");
    let repo = fixture.target.join("repo");
    fs::create_dir_all(build.join("usr/lib")).unwrap();
    fs::create_dir_all(build.join("files")).unwrap();
    fs::create_dir_all(build.join("var")).unwrap();
    fs::write(build.join("usr/lib/marker"), "isolated smoke test").unwrap();
    fs::write(
        build.join("metadata"),
        "[Runtime]\nname=org.example.OverTest\n",
    )
    .unwrap();
    let installation = fixture.target.join("installation");
    let real_flatpak = |args: &[&str]| {
        let output = std::process::Command::new("flatpak")
            .args(args)
            .env("FLATPAK_USER_DIR", &installation)
            .env("XDG_DATA_HOME", fixture.target.join("data"))
            .env("XDG_CACHE_HOME", fixture.target.join("cache"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    real_flatpak(&[
        "build-export",
        "--runtime",
        "--disable-fsync",
        repo.to_str().unwrap(),
        build.to_str().unwrap(),
        "master",
    ]);
    let repository = ReferenceServer::serve(move |path| {
        let path = path.split('?').next().unwrap().trim_start_matches('/');
        if path.split('/').any(|part| part == "..") {
            return None;
        }
        fs::read(repo.join(path)).ok()
    });
    let repository_url = repository.url.split("/opaque").next().unwrap();
    // Preconfigure signature policy only in this test's isolated installation.
    real_flatpak(&[
        "remote-add",
        "--user",
        "--no-gpg-verify",
        "custom",
        repository_url,
    ]);
    let descriptor = ReferenceServer::new(format!(
        "[Flatpak Ref]\nName=org.example.OverTest\nIsRuntime=true\nUrl={repository_url}\n"
    ));
    let executable = which::which("flatpak").unwrap();
    let executable = executable.to_str().unwrap().replace('\'', "'\\''");
    // Flatpak rejects interactive confirmations without a TTY. This test-only shim
    // accepts this isolated fixture's transaction; every operation still uses real Flatpak.
    fixture.manager("flatpak", &format!("if [ \"$1\" = install ]; then shift; exec '{executable}' install --assumeyes \"$@\"; fi\nexec '{executable}' \"$@\""));
    fixture.config("selected/over.yaml", json!({"hooks":{"install":[{"builtin":"flatpak","packages":[descriptor.url,{"ref":"runtime/org.example.OverTest//master","remote":"custom"}]}]}}));
    for _ in 0..2 {
        fixture
            .apply("selected")
            .arg("--install")
            .env("PATH", fixture.manager_path())
            .env("FLATPAK_USER_DIR", &installation)
            .env("XDG_DATA_HOME", fixture.target.join("data"))
            .env("XDG_CACHE_HOME", fixture.target.join("cache"))
            .assert()
            .success();
    }
    let refs = real_flatpak(&["list", "--user", "--runtime", "--columns=ref"]);
    assert_eq!(String::from_utf8(refs).unwrap().lines().count(), 1);
}

#[test]
#[cfg(target_os = "linux")]
fn flatpak_data_bindings_converge_across_scopes_and_url_refs_on_repeated_application() {
    let server = ReferenceServer::new(
        "[Flatpak Ref]\nName=org.example.App\nBranch=stable\nUrl=https://repo.example/\n",
    );
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({}));
    fixture.manager("flatpak", r#"
operation=$1
shift
scope=$1
case "$operation" in
  --default-arch) printf 'x86_64\n'; exit 0 ;;
  list)
    if test -f "$FLATPAK_STATE/package$scope"; then printf 'org.example.App/x86_64/stable\tcustom\n'; fi
    exit 0 ;;
  remotes) printf 'custom\thttps://repo.example/\n'; exit 0 ;;
  remote-add)
    if ! test -f "$FLATPAK_STATE/remote$scope"; then
      touch "$FLATPAK_STATE/remote$scope"
      printf 'remote %s\n' "$scope" >> "$HOOK_TRACE"
    fi ;;
  install)
    test -f "$FLATPAK_STATE/remote$scope" || exit 31
    if ! test -f "$FLATPAK_STATE/package$scope"; then
      if test "$2" = --from; then
        test "$3" = -- || exit 32
        grep -q '^Name=org.example.App$' "$4" || exit 33
      fi
      touch "$FLATPAK_STATE/package$scope"
      printf 'install %s\n' "$scope" >> "$HOOK_TRACE"
    elif test "$2" = --from; then
      # Real Flatpak fails a repeated --from; Over must skip before invoking it.
      exit 34
    fi ;;
  *) exit 35 ;;
esac
"#);
    fixture.config("selected/over.yaml", json!({
        "data":{"flatpak":{"scope":"user","remotes":[{"name":"custom","url":"https://repo.example/repo.flatpakrepo"}],
            "packages":["org.example.App",{"ref":server.url,"scope":"system"}]}},
        "hooks":{"install":[{"builtin":"flatpak","scope":"{{ data.flatpak.scope }}","remotes":"{{ data.flatpak.remotes }}","packages":"{{ data.flatpak.packages }}"}]}
    }));
    for _ in 0..2 {
        fixture
            .apply("selected")
            .arg("--install")
            .env("PATH", fixture.manager_path())
            .env("FLATPAK_STATE", &fixture.target)
            .assert()
            .success();
    }
    assert_eq!(
        fixture.trace(),
        "remote --user\nremote --system\ninstall --user\ninstall --system\n"
    );
}

#[rstest]
#[case("yaml")]
#[case("toml")]
#[cfg(target_os = "linux")]
fn flatpak_descriptor_formats_preserve_structured_entries_and_explicit_remote_selection(
    #[case] format: &str,
) {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({}));
    fixture.manager(
        "flatpak",
        "printf '%s ' \"$@\" >> \"$HOOK_TRACE\"; printf '\\n' >> \"$HOOK_TRACE\"",
    );
    let contents = if format == "yaml" {
        "hooks:\n  install:\n    - builtin: flatpak\n      scope: system\n      packages:\n        - org.example.One\n        - ref: org.example.Two\n          remote: custom\n          scope: user\n"
    } else {
        "[[hooks.install]]\nbuiltin = 'flatpak'\nscope = 'system'\npackages = ['org.example.One', { ref = 'org.example.Two', remote = 'custom', scope = 'user' }]\n"
    };
    fixture.write(&format!("selected/over.{format}"), contents);
    fixture
        .apply("selected")
        .arg("--install")
        .env("PATH", fixture.manager_path())
        .assert()
        .success();
    assert_eq!(
        fixture.trace(),
        "install --system -- org.example.One \ninstall --user -- custom org.example.Two \n"
    );
}

#[rstest]
#[case("malformed", "[Wrong]\nName=SECRET\n", false)]
#[case(
    "origin",
    "[Flatpak Ref]\nName=org.example.App\nUrl=https://different.example/\n",
    false
)]
#[case(
    "query",
    "[Flatpak Ref]\nName=org.example.App\nUrl=https://repo.example/\n",
    true
)]
#[cfg(target_os = "linux")]
fn flatpak_reference_failures_do_not_become_successful_skips(
    #[case] _name: &str,
    #[case] body: &'static str,
    #[case] query_fails: bool,
) {
    let server = ReferenceServer::new(body);
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({}));
    fixture.manager(
        "flatpak",
        r#"
case "$1" in
  --default-arch) printf 'x86_64\n' ;;
  list) test "$QUERY_FAILS" = true && exit 17; printf 'org.example.App/x86_64/master\tcustom\n' ;;
  remotes) printf 'custom\thttps://repo.example/\n' ;;
  *) printf 'unexpected mutation\n' >> "$HOOK_TRACE"; exit 18 ;;
esac
"#,
    );
    fixture.config(
        "selected/over.yaml",
        json!({"hooks":{"install":[{"builtin":"flatpak","packages":[server.url]}]}}),
    );
    fixture
        .apply("selected")
        .arg("--install")
        .env("PATH", fixture.manager_path())
        .env("QUERY_FAILS", query_fails.to_string())
        .assert()
        .failure()
        .stderr(contains("SECRET").not());
    assert_eq!(fixture.trace(), "");
}

#[test]
#[cfg(target_os = "linux")]
fn invalid_flatpak_packages_are_rejected_before_declared_remotes_run() {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({}));
    fixture.manager("flatpak", "echo unexpected >> \"$HOOK_TRACE\"");
    fixture.config(
        "selected/over.yaml",
        json!({"hooks":{"install":[{"builtin":"flatpak",
        "remotes":[{"name":"custom","url":"https://repo.example/"}],
        "packages":"{{ [{'ref':'org.example.App','scope':'SECRET'}] }}"}]}}),
    );
    fixture
        .apply("selected")
        .arg("--install")
        .env("PATH", fixture.manager_path())
        .assert()
        .failure()
        .stderr(contains("packages[0].scope").and(contains("SECRET").not()));
    assert_eq!(fixture.trace(), "");
}

#[test]
#[cfg(target_os = "linux")]
fn elevated_flatpak_reference_queries_and_installs_share_the_same_account_and_session() {
    let server =
        ReferenceServer::new("[Flatpak Ref]\nName=org.example.App\nUrl=https://repo.example/\n");
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({}));
    fixture.manager(
        "sudo",
        r#"
printf 'authorize\n' >> "$HOOK_TRACE"
while [ "$1" = -n ] || [ "$1" = -b ] || [ "$1" = -- ]; do shift; done
env -i HOME=/sudo-home PATH=/usr/bin:/bin "$@" &
exit 0
"#,
    );
    fixture.manager("flatpak", r#"
printf '%s %s\n' "$HOME" "$1" >> "$EXEC_TRACE"
case "$1" in
  --default-arch) printf 'x86_64\n' ;;
  list)
    if test -f "$FLATPAK_STATE/installed"; then printf 'org.example.App/x86_64/master\tcustom\n'; fi
    exit 0 ;;
  remotes) printf 'custom\thttps://repo.example/\n' ;;
  install) test "$3" = --from || exit 21; test -f "$5" || exit 22; touch "$FLATPAK_STATE/installed" ;;
  *) exit 23 ;;
esac
"#);
    let executed = fixture.target.join("executed");
    fixture.config("selected/over.yaml", json!({"hooks":{"install":[{
        "builtin":"flatpak","sudo":true,"packages":[server.url,server.url],
        "env":{"PATH":fixture.manager_path().to_str().unwrap(),"EXEC_TRACE":executed,"FLATPAK_STATE":fixture.target}
    }]}}));
    fixture
        .apply("selected")
        .arg("--install")
        .env("PATH", fixture.manager_path())
        .assert()
        .success();
    assert_eq!(fixture.trace(), "authorize\n");
    assert_eq!(
        fs::read_to_string(executed).unwrap(),
        "/sudo-home --default-arch\n/sudo-home list\n/sudo-home install\n/sudo-home --default-arch\n/sudo-home list\n/sudo-home remotes\n"
    );
}

impl Fixture {
    fn manager(&self, name: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = self.source.join("fake-bin");
        fs::create_dir_all(&bin).unwrap();
        let path = bin.join(name);
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    fn manager_path(&self) -> std::ffi::OsString {
        std::env::join_paths(std::iter::once(self.source.join("fake-bin")).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap()
    }

    fn add_secret(&self, name: &str, value: &[u8]) {
        common::legacy_secret(&self.source, name, value, "hook-passphrase-sentinel");
    }

    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let source = temp.path().join("repository with spaces");
        let target = temp.path().join("target with spaces");
        let trace = temp.path().join("trace");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&target).unwrap();
        Self {
            _temp: temp,
            source,
            target,
            trace,
        }
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.source.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn config(&self, path: &str, value: serde_json::Value) {
        // JSON is a YAML subset and avoids manual quoting of shell commands.
        self.write(path, &serde_json::to_string(&value).unwrap());
    }

    fn command(&self) -> Command {
        self.command_at(&self.source)
    }

    fn command_at(&self, home: &Path) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin!("over"));
        command
            .env_remove("OVER_HOME")
            .env_remove("OVER_HOOK_ACTIVE")
            .env("HOOK_TRACE", &self.trace)
            .env("TEST_TARGET", &self.target)
            .arg("--home")
            .arg(home);
        command
    }

    fn apply(&self, overlay: &str) -> Command {
        let mut command = self.command();
        command
            .arg("apply")
            .arg(overlay)
            .arg("--target")
            .arg(&self.target)
            .arg("--no-prompt");
        command
    }

    fn trace(&self) -> String {
        fs::read_to_string(&self.trace).unwrap_or_default()
    }

    fn commit(&self) -> Repository {
        let repository = Repository::init(&self.source).unwrap();
        let mut index = repository.index().unwrap();
        index
            .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree = repository.find_tree(index.write_tree().unwrap()).unwrap();
        let signature = Signature::now("Hook tests", "hooks@example.invalid").unwrap();
        repository
            .commit(Some("HEAD"), &signature, &signature, "fixture", &tree, &[])
            .unwrap();
        drop(tree);
        repository
    }
}

#[test]
#[cfg(target_os = "linux")]
fn explicit_managers_share_linux_and_preserve_custom_hook_and_homebrew_phase_order() {
    let fixture = Fixture::new();
    for name in ["apt-get", "brew", "paru"] {
        fixture.manager(name, "printf '%s' \"${0##*/}\" >> \"$HOOK_TRACE\"; printf ' <%s>' \"$@\" >> \"$HOOK_TRACE\"; printf '\\n' >> \"$HOOK_TRACE\"");
    }
    fixture.config("over.yaml", json!({"hooks":{"install":[
        "echo before >> \"$HOOK_TRACE\"",
        {"builtin":"paru","packages":"{{ _.data.collect('archlinux') | unique(case_sensitive=true) | list }}","options":{"skip_review":true,"pgp_fetch":true}},
        {"builtin":"apt","sudo":false,"packages":["wl-clipboard"],"options":{"assume_yes":true}},
        {"builtin":"homebrew","taps":["sst/tap"],"packages":["sst/tap/opencode"],"casks":["cursor-cli"]},
        "echo after >> \"$HOOK_TRACE\""
    ]}}));
    fixture.config(
        "selected/over.yaml",
        json!({"uses":["dependency"],"data":{"archlinux":["git","neovim"]}}),
    );
    fixture.config(
        "dependency/over.yaml",
        json!({"data":{"archlinux":["git"]}}),
    );
    let expected = "before\nparu <-S> <--needed> <--skipreview> <--pgpfetch> <--> <git> <neovim>\napt-get <install> <--assume-yes> <--> <wl-clipboard>\nbrew <tap> <--> <sst/tap>\nbrew <install> <--formula> <--> <sst/tap/opencode>\nbrew <install> <--cask> <--> <cursor-cli>\nafter\n";
    for _ in 0..2 {
        fixture
            .apply("selected")
            .arg("--install")
            .env("PATH", fixture.manager_path())
            .assert()
            .success();
    }
    assert_eq!(fixture.trace(), expected.repeat(2));
}

#[test]
fn skipped_or_empty_builtins_never_resolve_execution_only_fields() {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"hooks":{"post-apply":[
        {"builtin":"homebrew","when":"false","packages":"{{ missing }}","env":{"TOKEN":"{{ missing }}"}},
        {"builtin":"flatpak","when":"false","packages":"{{ missing }}","remotes":"{{ missing }}","scope":"{{ missing }}"},
        {"builtin":"flatpak","packages":[],"cwd":"{{ missing }}","env":{"TOKEN":"{{ missing }}"},"sudo":true},
        {"builtin":"homebrew","packages":"{{ [] }}","cwd":"{{ missing }}","env":{"TOKEN":"{{ missing }}"},"sudo":true},
        {"builtin":"winget","when":"machine.os != 'windows'","packages":"{{ missing }}","cwd":"{{ missing }}"},
        "echo finished >> \"$HOOK_TRACE\""
    ]}}));
    fixture.config("selected/over.yaml", json!({}));
    fixture.apply("selected").assert().success();
    assert_eq!(fixture.trace(), "finished\n");
}

#[test]
fn builtin_commands_receive_literal_arguments_cwd_and_lifecycle_environment_without_install() {
    let fixture = Fixture::new();
    // macOS exposes temporary paths through /var while the shell may report their /private/var identity.
    fixture.manager("brew", "test \"$OVER_HOOK_ACTIVE:$OVER_HOOK_EVENT:$TOKEN\" = '1:post-apply:rendered' || exit 41; test \"$(pwd -P)\" = \"$(cd \"$TEST_TARGET\" && pwd -P)\" || exit 42; printf '%s\\n' \"$@\" >> \"$HOOK_TRACE\"");
    let operands = [
        "a b",
        "a'b",
        "$(touch sentinel)",
        "semi;colon",
        "`command`",
        "{{ missing }}",
    ];
    fixture.config("over.yaml", json!({"hooks":{"post-apply":[{"builtin":"homebrew","packages":operands,"cwd":fixture.target,"env":{"TOKEN":"{{ 'rendered' }}"}}]}}));
    fixture.config("selected/over.yaml", json!({}));
    fixture
        .apply("selected")
        .env("PATH", fixture.manager_path())
        .assert()
        .success();
    assert_eq!(
        fixture.trace(),
        format!("install\n--formula\n--\n{}\n", operands.join("\n"))
    );
    assert!(!fixture.target.join("sentinel").exists());
}

#[test]
fn failure_inside_a_builtin_stops_later_commands_and_preserves_its_hook_index() {
    let fixture = Fixture::new();
    fixture.manager(
        "brew",
        "printf '%s\\n' \"$1\" >> \"$HOOK_TRACE\"; if [ \"$1\" = install ]; then exit 23; fi",
    );
    fixture.config("over.yaml", json!({"hooks":{"install":[
        "echo first >> \"$HOOK_TRACE\"",
        {"builtin":"homebrew","taps":["sst/tap"],"packages":["sst/tap/opencode"],"casks":["cursor"]},
        "echo unreachable >> \"$HOOK_TRACE\""
    ]}}));
    fixture.config("selected/over.yaml", json!({}));
    fixture.write("selected/file", "not deployed");
    fixture
        .apply("selected")
        .arg("--install")
        .env("PATH", fixture.manager_path())
        .assert()
        .code(23)
        .stderr(contains("install hook #2"));
    assert_eq!(fixture.trace(), "first\ntap\ninstall\n");
    assert!(!fixture.target.join("file").exists());
}

#[rstest]
#[case(false)]
#[case(true)]
fn builtins_do_not_execute_when_install_is_inactive_or_dry_run(#[case] dry_run: bool) {
    let fixture = Fixture::new();
    fixture.manager("brew", "echo unexpected >> \"$HOOK_TRACE\"; exit 1");
    fixture.config(
        "over.yaml",
        json!({"hooks":{"install":[{"builtin":"homebrew","packages":["git"]}]}}),
    );
    fixture.config("selected/over.yaml", json!({}));
    let mut command = fixture.apply("selected");
    command.env("PATH", fixture.manager_path());
    if dry_run {
        command.args(["--install", "--dry-run"]);
    }
    command.assert().success();
    assert_eq!(fixture.trace(), "");
}

#[rstest]
#[case(
    "yaml",
    "hooks:\n  post-apply:\n    - builtin: homebrew\n      packages: [git]\n"
)]
#[case(
    "yml",
    "hooks:\n  post-apply:\n    - builtin: homebrew\n      packages: [git]\n"
)]
#[case(
    "toml",
    "[[hooks.post-apply]]\nbuiltin = 'homebrew'\npackages = ['git']\n"
)]
fn builtin_fields_survive_descriptor_inspection_in_every_format(
    #[case] extension: &str,
    #[case] content: &str,
) {
    let fixture = Fixture::new();
    fixture.manager("brew", "echo builtin >> \"$HOOK_TRACE\"");
    fixture.write(&format!("over.{extension}"), content);
    fixture.config("selected/over.yaml", json!({}));
    fixture
        .apply("selected")
        .env("PATH", fixture.manager_path())
        .assert()
        .success();
    assert_eq!(fixture.trace(), "builtin\n");
}

#[test]
fn builtin_option_warnings_are_redacted_and_conflicting_discriminators_cannot_execute() {
    let fixture = Fixture::new();
    fixture.manager("brew", "echo builtin >> \"$HOOK_TRACE\"");
    fixture.config("selected/over.yaml", json!({}));
    fixture.config("over.yaml", json!({"hooks":{"post-apply":[{"builtin":"homebrew","packages":["git"],"options":{"private-sentinel":true}}]}}));
    fixture
        .apply("selected")
        .env("PATH", fixture.manager_path())
        .assert()
        .success()
        .stderr(contains("hooks.post-apply[1].options").and(contains("private-sentinel").not()));
    assert_eq!(fixture.trace(), "builtin\n");
    fixture.config("over.yaml", json!({"hooks":{"post-apply":[{"builtin":"homebrew","command":"private-sentinel","packages":["git"]}]}}));
    fixture
        .apply("selected")
        .env("PATH", fixture.manager_path())
        .assert()
        .failure()
        .stderr(
            contains("must not combine command and builtin")
                .and(contains("private-sentinel").not()),
        );
    assert_eq!(fixture.trace(), "builtin\n");
}

#[test]
fn a_missing_builtin_executable_reports_its_scope_without_disclosing_operands() {
    let fixture = Fixture::new();
    let empty = fixture.source.join("empty-bin");
    fs::create_dir_all(&empty).unwrap();
    fixture.config(
        "over.yaml",
        json!({"hooks":{"post-apply":[{"builtin":"homebrew","packages":["private-sentinel"]}]}}),
    );
    fixture.config("selected/over.yaml", json!({}));
    fixture
        .apply("selected")
        .env("PATH", empty)
        .assert()
        .failure()
        .stderr(
            contains("post-apply hook #1")
                .and(contains("package manager"))
                .and(contains("private-sentinel").not()),
        );
}

#[test]
fn skipped_roots_never_prepare_hook_secrets_or_run_hooks_and_all_skipped_skips_root_hooks() {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"hooks": {
            "install": ["exit 91"], "post-install": ["exit 92"],
            "post-apply": ["echo root >> \"$HOOK_TRACE\""]
        }}),
    );
    fixture.config("private/over.yaml", json!({"hooks": {
        "install": [{"command": "echo private >> \"$HOOK_TRACE\"", "env": {"TOKEN": "{{ secret('missing') }}"}}],
        "post-apply": ["echo private >> \"$HOOK_TRACE\""]
    }}));
    fixture
        .apply("private")
        .args(["--skip", "private", "--install"])
        .assert()
        .success();
    assert_eq!(fixture.trace(), "");

    fixture.config(
        "over.yaml",
        json!({"hooks": {
            "post-apply": ["echo root >> \"$HOOK_TRACE\""]
        }}),
    );

    fixture.config(
        "base/over.yaml",
        json!({"uses": ["private"], "hooks": {
            "post-apply": ["echo base >> \"$HOOK_TRACE\""]
        }}),
    );
    fixture
        .apply("base")
        .args(["--skip", "private", "--no-uses", "--install"])
        .assert()
        .success();
    assert_eq!(fixture.trace(), "root\nbase\n");
}

#[test]
fn root_install_precedes_files_and_root_post_install_finishes_the_overlay_lifecycle() {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"target": "~", "hooks": {
        "install": ["test ! -e \"$TEST_TARGET/deployed/file\" && echo install-root >> \"$HOOK_TRACE\""],
        "post-install": ["test -f \"$TEST_TARGET/deployed/file\" && echo finalized >> \"$HOOK_TRACE\""],
        "post-apply": ["echo post-root >> \"$HOOK_TRACE\""]
    }}));
    for (name, uses) in [("dependency", vec![]), ("selected", vec!["dependency"])] {
        fixture.config(&format!("{name}/over.yaml"), json!({"uses": uses, "hooks": {
            "install": [{"command": "test -f file && test \"$HOME_VALUE\" = '{{ paths.home }}' && echo install >> \"$HOOK_TRACE\"",
                "cwd": "{{ paths.target }}/deployed", "env": {"HOME_VALUE": "{{ paths.home }}"},
                "when": "machine.os != 'windows' and paths.over is defined"}],
            "post-apply": [format!("echo post-{name} >> \"$HOOK_TRACE\"")]
        }}));
    }
    fixture.write("selected/deployed/file", "deployed");
    fixture.apply("selected").assert().success();
    let post = "post-root\npost-dependency\npost-selected\n";
    assert_eq!(fixture.trace(), post);
    for flag in ["--install", "-i"] {
        fs::remove_file(fixture.target.join("deployed/file")).unwrap();
        fixture.apply("selected").arg(flag).assert().success();
    }
    // Identical commands in different overlays must both run on every invocation.
    assert_eq!(
        fixture.trace(),
        format!(
            "{post}{}",
            format!("install-root\ninstall\ninstall\n{post}finalized\n").repeat(2)
        )
    );
}

#[rstest]
#[case(false)]
#[case(true)]
fn inactive_install_hooks_never_prepare_execution_fields(
    #[case] dry_run: bool,
    #[values("install", "post-install")] event: &str,
) {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"hooks": {(event): [{
        "command": "{{ secret('unavailable') }}", "cwd": "{{ broken", "env": {"TOKEN": "{{ missing }}"}
    }]}}));
    fixture.config("selected/over.yaml", json!({}));
    let mut command = fixture.apply("selected");
    if dry_run {
        command.args(["--install", "--dry-run"]);
    }
    command.assert().success();
    assert_eq!(fixture.trace(), "");
}

#[test]
fn failed_root_install_prevents_files_and_retry_restarts_install() {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"hooks": {
        "install": ["echo attempt >> \"$HOOK_TRACE\"; test -f \"$TEST_TARGET/ready\" || exit 23", "echo installed >> \"$HOOK_TRACE\""],
        "post-install": ["echo finalized >> \"$HOOK_TRACE\""],
        "post-apply": ["echo post >> \"$HOOK_TRACE\""]
    }}));
    fixture.config("selected/over.yaml", json!({"target": "~"}));
    fixture.write("selected/file", "applied");
    fixture
        .apply("selected")
        .arg("--install")
        .assert()
        .code(23)
        .stderr(contains("install hook #1"));
    assert_eq!(fixture.trace(), "attempt\n");
    assert!(!fixture.target.join("file").exists());
    fs::write(fixture.target.join("ready"), "ready").unwrap();
    fixture
        .apply("selected")
        .arg("--install")
        .assert()
        .success();
    assert_eq!(
        fixture.trace(),
        "attempt\nattempt\ninstalled\npost\nfinalized\n"
    );
    assert_eq!(
        fs::read_to_string(fixture.target.join("file")).unwrap(),
        "applied"
    );
}

#[test]
fn hooks_resolve_native_secrets_in_every_field_from_the_source_repository() {
    let fixture = Fixture::new();
    fixture.add_secret("token", b"secret-directory");
    fs::create_dir(fixture.source.join("secret-directory")).unwrap();
    let hook = json!({
        "command": "test '{{ secret('token') }}' = \"$TOKEN\" && test \"$PWD\" -ef \"$OVER_REPOSITORY_ROOT/$TOKEN\" && echo resolved >> \"$HOOK_TRACE\"",
        "env": {"TOKEN": "{{ secret('op://vault/item/token | missing | token') }}"},
        "cwd": "{{ paths.over }}/{{ secret('token') }}",
        "when": "secret('token') == 'secret-directory' and paths.target is defined"
    });
    fixture.config(
        "over.yaml",
        json!({"hooks": {"post-apply": [hook.clone()]}}),
    );
    fixture.config(
        "selected/over.yaml",
        json!({"hooks": {"post-apply": [hook]}}),
    );
    fixture
        .apply("selected")
        .env("OVER_SECRET", "hook-passphrase-sentinel")
        .current_dir(&fixture.target)
        .assert()
        .success();
    assert_eq!(fixture.trace(), "resolved\nresolved\n");
}

#[rstest]
#[case(false, false, "leaf,shared,left,right,")]
#[case(true, false, "leaf,shared,right,left,")]
#[case(false, true, "left,right,")]
fn root_install_phases_share_the_ordered_operational_overlay_objects(
    #[case] reverse: bool,
    #[case] no_uses: bool,
    #[case] expected: &str,
) {
    let fixture = Fixture::new();
    let summarize = "printf '%s:' \"$OVER_HOOK_EVENT\" >> \"$HOOK_TRACE\"; printf '%s\\n' '{% for item in allowOverlays %}{{ item.name }},{% endfor %}' >> \"$HOOK_TRACE\"; test '{{ _.data.collect('names') | join(',') }},' = '{% for item in allowOverlays %}{{ item.name }},{% endfor %}'; test '{% for item in allowOverlays %}{{ item.data.nested.value }},{% endfor %}' = '{% for item in allowOverlays %}{{ item.name }},{% endfor %}'";
    fixture.config(
        "over.yaml",
        json!({"target": "~", "host_overlay": "host", "hooks": {
            "install": [summarize], "post-install": [summarize]
        }}),
    );
    fixture.config(
        "host/over.yaml",
        json!({"data": {"unrelated": true, "names": ["unrelated"]}}),
    );
    for (name, uses) in [
        ("leaf", vec![]),
        ("shared", vec!["leaf"]),
        ("left", vec!["./shared/", "shared"]),
        ("right", vec!["shared"]),
    ] {
        fixture.config(&format!("{name}/over.yaml"), json!({
            "uses": uses, "data": {"nested": {"value": name}, "names": [name]},
            "hooks": {"install": [format!("test -f \"$TEST_TARGET/left\" && test -f \"$TEST_TARGET/right\" && echo {name} >> \"$HOOK_TRACE\"")]}
        }));
        fixture.write(&format!("{name}/{name}"), name);
    }
    let mut command = fixture.apply(if reverse { "right" } else { "left" });
    command
        .arg(if reverse { "left" } else { "right" })
        .arg("left")
        .arg("--install");
    if no_uses {
        command.arg("--no-uses");
    }
    command.assert().success();
    let participants = expected.replace(',', "\n");
    assert_eq!(
        fixture.trace(),
        format!("install:{expected}\n{participants}post-install:{expected}\n")
    );
    assert_eq!(fixture.target.join("shared").exists(), !no_uses);
}

#[test]
fn collected_shell_arguments_reach_hooks_without_shell_interpretation() {
    let fixture = Fixture::new();
    let arguments = [
        "",
        "two words",
        "it's quoted",
        "$(exit 31)",
        "`exit 32`",
        "; exit 33",
        "*",
        "line\nbreak",
        "é",
    ];
    fixture.config("over.yaml", json!({"hooks": {"install": [{
        "command": "printf '%s\\0' {{ _.shell.args(_.data.collect('arguments')) }} > \"$HOOK_TRACE\""
    }]}}));
    fixture.config(
        "selected/over.yaml",
        json!({"data": {"arguments": arguments}}),
    );
    fixture
        .apply("selected")
        .arg("--install")
        .assert()
        .success();
    let expected: Vec<u8> = arguments
        .iter()
        .flat_map(|argument| argument.bytes().chain([0]))
        .collect();
    assert_eq!(fs::read(&fixture.trace).unwrap(), expected);
}

#[rstest]
#[case("install")]
#[case("post-apply")]
fn an_overlay_lifecycle_failure_suppresses_root_post_install(#[case] event: &str) {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"target": "~", "hooks": {
            "install": ["echo root >> \"$HOOK_TRACE\""],
            "post-install": ["echo unexpected >> \"$HOOK_TRACE\""]
        }}),
    );
    fixture.config(
        "selected/over.yaml",
        json!({"hooks": {(event): ["exit 27"]}}),
    );
    fixture.write("selected/file", "published");
    fixture.apply("selected").arg("--install").assert().code(27);
    assert_eq!(fixture.trace(), "root\n");
    assert!(fixture.target.join("file").exists());
}

#[test]
fn root_post_install_failure_preserves_files_and_retry_restarts_root_phases() {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"target": "~", "hooks": {
        "install": ["echo install >> \"$HOOK_TRACE\""],
        "post-install": ["echo finalize >> \"$HOOK_TRACE\"; test -f \"$TEST_TARGET/ready\" || exit 29", "echo done >> \"$HOOK_TRACE\""]
    }}));
    fixture.config("selected/over.yaml", json!({}));
    fixture.write("selected/file", "published");
    fixture
        .apply("selected")
        .arg("--install")
        .assert()
        .code(29)
        .stderr(contains("post-install hook #1 in repository root"));
    assert!(fixture.target.join("file").exists());
    assert_eq!(fixture.trace(), "install\nfinalize\n");
    fs::write(fixture.target.join("ready"), "ready").unwrap();
    fixture
        .apply("selected")
        .arg("--install")
        .assert()
        .success();
    assert_eq!(
        fixture.trace(),
        "install\nfinalize\ninstall\nfinalize\ndone\n"
    );
}

#[test]
fn root_install_can_reenter_virtual_checkout_apply_without_holding_its_mutation_guard() {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"target": "~", "hooks": {
        "install": ["echo install >> \"$HOOK_TRACE\"; \"$OVER_TEST_BINARY\" --home \"$OVER_REPOSITORY_ROOT\" apply selected --install --target \"$OVER_TARGET_ROOT\" --no-prompt"],
        "post-install": ["echo finalize >> \"$HOOK_TRACE\""]
    }}));
    fixture.config("selected/over.yaml", json!({"mode": "checkout"}));
    fixture.write("selected/file", "published");
    fixture.commit();
    fixture
        .apply("selected")
        .arg("--install")
        .env("OVER_TEST_BINARY", assert_cmd::cargo::cargo_bin!("over"))
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .success();
    assert_eq!(fixture.trace(), "install\nfinalize\n");
    assert_eq!(
        fs::read_to_string(fixture.target.join("file")).unwrap(),
        "published"
    );
}

#[test]
fn a_secret_created_by_an_earlier_hook_is_resolved_only_when_needed() {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"hooks": {"post-apply": [
        {"command": "exit 99", "when": "false and secret('missing')"},
        "mkdir -p .over/secrets && cp prepared.age .over/secrets/later.age",
        {"command": "test \"$TOKEN\" = secret-value && echo later >> \"$HOOK_TRACE\"", "env": {"TOKEN": "{{ secret('later') }}"}}
    ]}}));
    fixture.config("selected/over.yaml", json!({}));
    fixture.add_secret("prepared", b"secret-value");
    fs::rename(
        fixture.source.join(".over/secrets/prepared.age"),
        fixture.source.join("prepared.age"),
    )
    .unwrap();
    fixture
        .apply("selected")
        .env("OVER_SECRET", "hook-passphrase-sentinel")
        .assert()
        .success();
    assert_eq!(fixture.trace(), "later\n");
}

#[rstest]
#[case("locked")]
#[case("wrong-passphrase")]
#[case("corrupt")]
#[case("invalid-utf8")]
#[case("malformed-chain")]
#[case("resolved-template-error")]
fn secret_preparation_failures_never_disclose_values_or_fall_back_after_fatal_errors(
    #[case] failure: &str,
) {
    let fixture = Fixture::new();
    fixture.add_secret(
        "token",
        if failure == "invalid-utf8" {
            b"secret-value-sentinel\xff"
        } else {
            b"secret-value-sentinel"
        },
    );
    // A valid fallback makes accidental recovery from corruption observable as success.
    fs::copy(
        fixture.source.join(".over/secrets/token.age"),
        fixture.source.join(".over/secrets/fallback.age"),
    )
    .unwrap();
    if failure == "corrupt" {
        fs::write(
            fixture.source.join(".over/secrets/token.age"),
            b"secret-value-sentinel corrupt",
        )
        .unwrap();
    }
    let expression = if failure == "malformed-chain" {
        "token | invalid://"
    } else {
        "token | fallback"
    };
    let template = if failure == "resolved-template-error" {
        // Exercise CLI error handling after native plaintext enters template locals.
        "{% set token = secret('token') %}{{ missing }}".to_owned()
    } else {
        format!("{{{{ secret('{expression}') }}}}")
    };
    fixture.config(
        "over.yaml",
        json!({"hooks": {"post-apply": [{
            "command": "echo never >> \"$HOOK_TRACE\"",
            "env": {"TOKEN": template}
        }]}}),
    );
    fixture.config("selected/over.yaml", json!({}));
    let mut command = fixture.apply("selected");
    if failure == "locked" {
        command.env_remove("OVER_SECRET");
    } else {
        command.env(
            "OVER_SECRET",
            if failure == "wrong-passphrase" {
                "wrong-passphrase-sentinel"
            } else {
                "hook-passphrase-sentinel"
            },
        );
    }
    let output = command
        .args(["--debug", "--verbose"])
        .assert()
        .failure()
        .stderr(contains("env:"))
        .get_output()
        .clone();
    if matches!(failure, "locked" | "wrong-passphrase" | "corrupt") {
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("secret candidate 1: could not decrypt native secret")
        );
    }
    for bytes in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(bytes);
        for sentinel in [
            "secret-value-sentinel",
            "hook-passphrase-sentinel",
            "wrong-passphrase-sentinel",
        ] {
            assert!(!text.contains(sentinel), "{text}");
        }
    }
    assert!(!fixture.trace.exists());
}

#[test]
fn bootstrap_hooks_resolve_secrets_without_discovering_children() {
    let fixture = Fixture::new();
    fixture.add_secret("token", b"bootstrap-value");
    fixture.config(
        "over.yaml",
        json!({"hooks": {"post-init": [{
            "command": "test \"$TOKEN\" = bootstrap-value && echo bootstrap >> \"$HOOK_TRACE\"",
            "env": {"TOKEN": "{{ secret('token') }}"}, "when": "paths.target is not defined"
        }]}}),
    );
    fixture.write("locked/over.yaml", "unreadable: [");
    fixture.commit();
    fixture
        .command()
        .env("OVER_SECRET", "hook-passphrase-sentinel")
        .arg("init")
        .assert()
        .success();
    assert_eq!(fixture.trace(), "bootstrap\n");
}

#[rstest]
fn hooks_run_once_in_dependency_order_with_overlay_hooks_after_all_files_exist(
    #[values("post-apply", "install")] event: &str,
) {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"target": "~", "hooks": {(event): [
            "echo root >> \"$HOOK_TRACE\"",
            "echo root-second >> \"$HOOK_TRACE\""
        ]}}),
    );
    for (name, uses) in [
        ("shared", vec![]),
        ("left", vec!["shared"]),
        ("right", vec!["shared"]),
        ("selected", vec!["left", "right", "shared", "left"]),
    ] {
        fixture.config(
            &format!("{name}/over.yaml"),
            json!({"uses": uses, "hooks": {(event): [
                format!("test -f \"$TEST_TARGET/selected\" && test -f \"$TEST_TARGET/shared\" && echo {name} >> \"$HOOK_TRACE\"")
            ]}}),
        );
        fixture.write(&format!("{name}/{name}"), name);
    }
    fixture
        .apply("selected")
        .arg("--install")
        .assert()
        .success();
    let expected = "root\nroot-second\nshared\nleft\nright\nselected\n";
    assert_eq!(fixture.trace(), expected);
    // Lifecycle events still run when reconciliation has no changes to make.
    fixture
        .apply("selected")
        .arg("--install")
        .assert()
        .success();
    assert_eq!(fixture.trace(), expected.repeat(2));
}

#[rstest]
fn no_uses_and_metadata_only_dependencies_do_not_participate_in_hooks(
    #[values("post-apply", "install")] event: &str,
) {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"target": "~", "host_overlay": "host", "hooks": {(event): [
            "echo root >> \"$HOOK_TRACE\""
        ]}}),
    );
    for (name, uses) in [
        ("host", vec!["metadata"]),
        ("metadata", vec![]),
        ("selected", vec!["dependency"]),
        ("dependency", vec![]),
    ] {
        fixture.config(
            &format!("{name}/over.yaml"),
            json!({"uses": uses, "hooks": {(event): [
                format!("echo {name} >> \"$HOOK_TRACE\"")
            ]}}),
        );
    }
    fixture
        .apply("selected")
        .arg("--no-uses")
        .arg("--install")
        .assert()
        .success();
    assert_eq!(fixture.trace(), "root\nselected\n");
    fixture
        .apply("selected")
        .arg("--install")
        .assert()
        .success();
    assert_eq!(
        fixture.trace(),
        "root\nselected\nroot\ndependency\nselected\n"
    );
}

#[rstest]
#[case(false, false, "root\nshared\nleft\nright\n")]
#[case(true, false, "root\nshared\nright\nleft\n")]
#[case(false, true, "root\nleft\nright\n")]
fn multiple_roots_share_validation_but_hooks_receive_local_data(
    #[case] reverse: bool,
    #[case] no_uses: bool,
    #[case] expected: &str,
) {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"target": "~", "hooks": {"post-apply": [{
        "command": "test -f \"$TEST_TARGET/left/file\" && test -f \"$TEST_TARGET/right/file\" && test -z \"${OVER_OVERLAY_NAME+x}\" && test -z \"${OVER_OVERLAY_ROOT+x}\" && test -z \"${OVER_OVERLAY_TARGET+x}\" && echo root >> \"$HOOK_TRACE\"",
        "when": "overlay is none and data == {} and host == {} and overlays.left.data.winner == 'left' and overlays.right.data.winner == 'right' and overlays.shared.data.winner == 'shared'"
    }]}}));
    for (name, uses) in [
        ("shared", vec![]),
        ("left", vec!["shared"]),
        ("right", vec!["shared"]),
    ] {
        fixture.config(&format!("{name}/over.yaml"), json!({
            "target": format!("~/{name}"), "uses": uses,
            "data": {"winner": name},
            "hooks": {"post-apply": [{
                "command": format!("test \"$OVER_OVERLAY_NAME\" = {name} && test \"$WINNER\" = {name} && echo {name} >> \"$HOOK_TRACE\""),
                "env": {"WINNER": "{{ data.winner }}"}
            }]}
        }));
        fixture.write(&format!("{name}/file"), name);
    }
    let names = if reverse {
        ["right", "left", "right"]
    } else {
        ["left", "right", "left"]
    };
    let mut command = fixture.apply(names[0]);
    command.args(&names[1..]);
    if no_uses {
        command.arg("--no-uses");
    }
    command.assert().success();
    assert_eq!(fixture.trace(), expected);
    assert_eq!(
        fs::read_to_string(fixture.target.join("left/file")).unwrap(),
        "left"
    );
    assert_eq!(
        fs::read_to_string(fixture.target.join("right/file")).unwrap(),
        "right"
    );
    assert_eq!(fixture.target.join("shared/file").exists(), !no_uses);
}

#[rstest]
#[case(false)]
#[case(true)]
fn package_hooks_and_files_receive_only_their_own_data_and_host_defaults(#[case] no_uses: bool) {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"host_overlay": "machine"}));
    fixture.config(
        "machine/over.yaml",
        json!({
            "uses": ["missing"], "data": {"packages": ["unrelated"]}, "host": {"agent": "override"}
        }),
    );
    for (name, package) in [("apps/ssh", "openssh"), ("selected", "local")] {
        fixture.config(&format!("{name}/over.yaml"), json!({
            "target": format!("~/{name}"),
            "uses": if name == "selected" { vec!["./apps/ssh/"] } else { vec![] },
            "data": {"packages": [package]},
            "host": {"agent": "default", "owner": package},
            "rules": [{"path": "config.jinja", "template": true, "strip_extension": true}],
            "hooks": {"install": [{
                "command": "printf '%s\\n' '{{ data.packages | join(\",\") }}:{{ host.owner }}:{{ host.agent }}' >> \"$HOOK_TRACE\"",
            }]},
        }));
        fixture.write(
            &format!("{name}/config.jinja"),
            "{{ data.packages | join(',') }}:{{ host.owner }}:{{ host.agent }}",
        );
    }
    let mut command = fixture.apply("selected");
    command.arg("--install");
    if no_uses {
        command.arg("--no-uses");
    }
    command.assert().success();
    assert_eq!(
        fixture.trace(),
        if no_uses {
            "local:local:override\n"
        } else {
            "openssh:openssh:override\nlocal:local:override\n"
        }
    );
    assert_eq!(
        fs::read_to_string(fixture.target.join("selected/config")).unwrap(),
        "local:local:override"
    );
    if !no_uses {
        assert_eq!(
            fs::read_to_string(fixture.target.join("apps/ssh/config")).unwrap(),
            "openssh:openssh:override"
        );
    }
}

#[rstest]
#[case("missing")]
#[case("ownership")]
#[case("dependency")]
#[case("cycle")]
fn invalid_later_roots_prevent_all_materialization_and_hooks(#[case] failure: &str) {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"target": "~", "hooks": {"post-apply": ["echo root >> \"$HOOK_TRACE\""]}}),
    );
    fixture.config("first/over.yaml", json!({}));
    fixture.write("first/file", "first");
    match failure {
        "ownership" => {
            fixture.config("second/over.yaml", json!({}));
            fixture.write("second/file", "second");
        }
        "dependency" => fixture.config("second/over.yaml", json!({"uses": ["absent"]})),
        "cycle" => fixture.config("second/over.yaml", json!({"uses": ["second"]})),
        _ => {}
    }
    fixture.apply("first").arg("second").assert().failure();
    assert!(!fixture.target.join("file").exists());
    assert_eq!(fixture.trace(), "");
    if failure == "ownership" {
        fixture.apply("second").arg("first").assert().failure();
        assert!(!fixture.target.join("file").exists());
    }
}

#[test]
fn a_later_root_runtime_conflict_suppresses_all_hooks() {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"target": "~", "hooks": {"post-apply": ["echo root >> \"$HOOK_TRACE\""]}}),
    );
    fixture.config("first/over.yaml", json!({}));
    fixture.config("second/over.yaml", json!({}));
    fixture.write("first/first", "deployed");
    fixture.write("second/conflict", "desired");
    fs::write(fixture.target.join("conflict"), "existing").unwrap();
    fixture.apply("first").arg("second").assert().failure();
    assert!(fixture.target.join("first").exists());
    assert_eq!(fixture.trace(), "");
    assert_eq!(
        fs::read_to_string(fixture.target.join("conflict")).unwrap(),
        "existing"
    );
}

#[rstest]
fn ancestor_hooks_are_not_inherited_and_root_overlay_hooks_are_not_duplicated(
    #[values("post-apply", "install", "post-install")] event: &str,
) {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"target": "~", "hooks": {(event): ["echo root >> \"$HOOK_TRACE\""]}}),
    );
    fixture.config(
        "parent/over.yaml",
        json!({"hooks": {(event): ["echo parent >> \"$HOOK_TRACE\""]}}),
    );
    fixture.config("parent/child/over.yaml", json!({}));
    fixture
        .apply("parent/child")
        .arg("--install")
        .assert()
        .success();
    assert_eq!(fixture.trace(), "root\n");
    // Isolate the root-as-overlay case from child descriptors and content.
    fs::remove_dir_all(fixture.source.join("parent")).unwrap();
    fixture.apply("").arg("--install").assert().success();
    assert_eq!(fixture.trace(), "root\nroot\n");
}

#[rstest]
#[case(false)]
#[case(true)]
fn hook_context_has_absolute_paths_correct_cwd_and_inherited_environment(#[case] aliased: bool) {
    let mut fixture = Fixture::new();
    if aliased {
        // Reproduce macOS's /var -> /private/var alias without requiring a Mac.
        let alias = fixture._temp.path().join("alias");
        std::os::unix::fs::symlink(fixture._temp.path(), &alias).unwrap();
        fixture.source = alias.join(fixture.source.file_name().unwrap());
        fixture.target = alias.join(fixture.target.file_name().unwrap());
    }
    // A shell may canonicalize PWD even when Over receives a lexical absolute path.
    let root_hook = r#"test "$PWD" -ef "$OVER_REPOSITORY_ROOT" && test "$OVER_HOOK_EVENT" = post-apply && test "$OVER_HOOK_ACTIVE" = 1 && test "$OVER_OVERLAY_NAME" = selected && test "$OVER_TARGET_ROOT" = "$TEST_TARGET" && echo root >> "$HOOK_TRACE""#;
    let overlay_hook = r#"test "$PWD" -ef "$OVER_OVERLAY_ROOT" && test "$OVER_OVERLAY_ROOT" = "$OVER_REPOSITORY_ROOT/selected" && test "$OVER_OVERLAY_TARGET" = "$TEST_TARGET/config" && test "$INHERITED_VALUE" = available && echo overlay >> "$HOOK_TRACE""#;
    fixture.config("over.yaml", json!({"hooks": {"post-apply": [root_hook]}}));
    fixture.config(
        "selected/over.yaml",
        json!({"target": "~/config", "hooks": {"post-apply": [overlay_hook]}}),
    );
    fixture
        .apply("selected")
        .env("INHERITED_VALUE", "available")
        .assert()
        .success();
    assert_eq!(fixture.trace(), "root\noverlay\n");
}

#[test]
fn a_later_materialization_failure_suppresses_deferred_hooks_after_root_install() {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"target": "~", "hooks": {"install": ["echo install >> \"$HOOK_TRACE\""], "post-install": ["echo finalized >> \"$HOOK_TRACE\""], "post-apply": ["echo root >> \"$HOOK_TRACE\""]}}),
    );
    fixture.config(
        "dependency/over.yaml",
        json!({"hooks": {"post-apply": ["echo dependency >> \"$HOOK_TRACE\""]}}),
    );
    fixture.write("dependency/first", "applied");
    fixture.config("selected/over.yaml", json!({"uses": ["dependency"]}));
    fixture.write("selected/conflict", "desired");
    fs::write(fixture.target.join("conflict"), "existing").unwrap();
    let output = fixture
        .apply("selected")
        .arg("--install")
        .assert()
        .failure()
        .get_output()
        .clone();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains("Applied overlay dependency"));
    assert!(!stdout.contains("Applied overlay selected"));
    assert!(!stdout.contains("Applying overlay"));
    assert_eq!(
        fs::read_to_string(fixture.target.join("first")).unwrap(),
        "applied"
    );
    assert_eq!(fixture.trace(), "install\n");
}

#[rstest]
fn grouped_partial_failure_withholds_completions_and_hooks_but_retains_published_files(
    #[values(false, true)] conflict: bool,
) {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"target": "~", "hooks": {"post-apply": ["echo root >> \"$HOOK_TRACE\""]}}),
    );
    fixture.config("dependency/over.yaml", json!({}));
    fixture.write("dependency/config/file", "published");
    fixture.config("selected/over.yaml", json!({"uses": ["dependency"]}));
    for (overlay, marker) in [("dependency", "first"), ("selected", "second")] {
        fixture.config(
            &format!("{overlay}/{marker}.partial.yaml"),
            json!({"target": "~/shellrc", "content": marker, "marker": marker}),
        );
    }
    let original = "# >>> over: second >>>\nexisting\n# <<< over: second <<<\n";
    if conflict {
        fs::write(fixture.target.join("shellrc"), original).unwrap();
    }
    let mut command = fixture.apply("selected");
    command.env("NO_COLOR", "1");
    let assertion = command.assert();
    let assertion = if conflict {
        assertion.failure()
    } else {
        assertion.success()
    };
    let output = assertion.get_output();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        fs::read_to_string(fixture.target.join("config/file")).unwrap(),
        "published"
    );
    if conflict {
        assert!(String::from_utf8_lossy(&output.stderr).contains("partial-file conflict"));
        assert!(!stdout.contains("Applied overlay"), "{stdout}");
        assert_eq!(fixture.trace(), "");
        assert_eq!(
            fs::read_to_string(fixture.target.join("shellrc")).unwrap(),
            original
        );
    } else {
        let dependency = stdout.find("Applied overlay dependency to").unwrap();
        let selected = stdout.find("Applied overlay selected to").unwrap();
        assert!(dependency < selected);
        assert_eq!(fixture.trace(), "root\n");
        let shellrc = fs::read_to_string(fixture.target.join("shellrc")).unwrap();
        assert!(shellrc.contains("\nfirst\n"));
        assert!(shellrc.contains("\nsecond\n"));
    }
}

#[test]
fn deferred_directory_metadata_failure_withholds_completions_and_hooks() {
    use std::os::unix::fs::MetadataExt;

    let fixture = Fixture::new();
    // Root can chown successfully; this regression needs an actual unprivileged metadata failure.
    if fs::metadata(&fixture.target).unwrap().uid() == 0 {
        return;
    }
    fixture.config(
        "over.yaml",
        json!({"target": "~", "hooks": {"post-apply": ["echo root >> \"$HOOK_TRACE\""]}}),
    );
    fixture.config(
        "dependency/over.yaml",
        json!({"rules": [{"path": "private", "permissions": {"owner": 0}}]}),
    );
    fs::create_dir_all(fixture.source.join("dependency/private")).unwrap();
    fixture.config("selected/over.yaml", json!({"uses": ["dependency"]}));
    fixture.write("selected/file", "published before finalization");
    let output = fixture
        .apply("selected")
        .env("NO_COLOR", "1")
        .assert()
        .failure()
        .get_output()
        .clone();
    assert!(fixture.target.join("private").is_dir());
    assert_eq!(
        fs::read_to_string(fixture.target.join("file")).unwrap(),
        "published before finalization"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Operation not permitted"), "{stderr}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("Applied overlay"), "{stdout}");
    assert_eq!(fixture.trace(), "");
}

#[rstest]
#[case(true)]
#[case(false)]
fn hook_failure_preserves_exit_status_and_files_and_stops_later_hooks(#[case] root_fails: bool) {
    let fixture = Fixture::new();
    let failing = "secret_sentinel=never_log_this_hook_secret; exit 23";
    fixture.config(
        "over.yaml",
        json!({"target": "~", "hooks": {"post-apply": [if root_fails { failing } else { ":" }]}}),
    );
    fixture.config("dependency/over.yaml", json!({"hooks": {"post-apply": [if root_fails { "echo unexpected >> \"$HOOK_TRACE\"" } else { failing }]}}));
    fixture.config("selected/over.yaml", json!({"uses": ["dependency"], "hooks": {"post-apply": ["echo unexpected >> \"$HOOK_TRACE\""]}}));
    fixture.write("selected/file", "applied");
    let output = fixture
        .apply("selected")
        .arg("--debug")
        .arg("--verbose")
        .assert()
        .code(23)
        .stderr(contains("post-apply hook #1"))
        .get_output()
        .clone();
    for bytes in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(bytes).contains("never_log_this_hook_secret"));
    }
    assert_eq!(fixture.trace(), "");
    assert_eq!(
        fs::read_to_string(fixture.target.join("file")).unwrap(),
        "applied"
    );
}

#[test]
fn dry_run_and_read_only_commands_never_execute_hooks() {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"target": "~", "hooks": {"post-apply": ["echo root >> \"$HOOK_TRACE\""]}}),
    );
    fixture.config(
        "selected/over.yaml",
        json!({"hooks": {"post-apply": ["echo overlay >> \"$HOOK_TRACE\""]}}),
    );
    fixture
        .apply("selected")
        .arg("--dry-run")
        .assert()
        .success();
    for operation in ["status", "show", "diff"] {
        fixture
            .command()
            .arg(operation)
            .arg("selected")
            .arg("--target")
            .arg(&fixture.target)
            .assert()
            .success();
    }
    fixture.command().arg("lint").assert().success();
    assert_eq!(fixture.trace(), "");
}

#[test]
fn status_and_show_report_sections_without_exposing_or_executing_secret_values() {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"target": "~", "hooks": {"post-install": ["echo ROOT_SECRET >> \"$HOOK_TRACE\""]}}),
    );
    fixture.config("selected/over.yaml", json!({
        "data": {"token": "DATA_SECRET"},
        "hooks": {"post-apply": ["echo HOOK_SECRET >> \"$HOOK_TRACE\""], "install": ["echo INSTALL_SECRET >> \"$HOOK_TRACE\""]},
        "git": {"plugin": {"url": "https://user:REMOTE_SECRET@example.invalid/plugin.git", "config": {"custom.token": "CONFIG_SECRET"}}}
    }));
    for verb in ["status", "show"] {
        let output = fixture
            .command()
            .args(["--debug", verb, "selected", "--verbose", "--target"])
            .arg(&fixture.target)
            .assert()
            .success()
            .stdout(contains("install: 1"))
            .stdout(contains("post-apply: 1"))
            .stdout(contains("post-install: 1"))
            .stdout(contains("post-clone: 0").not())
            .stdout(contains("post-init: 0").not())
            .stdout(contains("post-apply: 0").not())
            .stdout(contains("install: 0").not())
            .stdout(contains("git: plugin"))
            .get_output()
            .clone();
        for bytes in [&output.stdout, &output.stderr] {
            let text = String::from_utf8_lossy(bytes);
            for secret in [
                "ROOT_SECRET",
                "DATA_SECRET",
                "HOOK_SECRET",
                "INSTALL_SECRET",
                "PACKAGE_SECRET",
                "REMOTE_SECRET",
                "CONFIG_SECRET",
            ] {
                assert!(!text.contains(secret), "leaked {secret}: {text}");
            }
        }
    }
    assert_eq!(fixture.trace(), "");
    fixture.config(
        "selected/over.yaml",
        json!({"hooks": {"install": [{"command": ["INVALID_SECRET"]}]}}),
    );
    let output = fixture
        .command()
        .args(["--debug", "status", "selected", "--target"])
        .arg(&fixture.target)
        .assert()
        .code(1)
        .get_output()
        .clone();
    assert!(!String::from_utf8_lossy(&output.stdout).contains("INVALID_SECRET"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("INVALID_SECRET"));
}

#[rstest]
#[case(false, false)]
#[case(true, false)]
#[case(false, true)]
#[case(true, true)]
fn status_and_show_omit_empty_hook_scopes_and_zero_event_counts(
    #[case] root_hooks: bool,
    #[case] local_hooks: bool,
) {
    let fixture = Fixture::new();
    // A false condition is still a configured hook; reporting must not evaluate it.
    let hooks =
        json!({"post-apply": [{"command": "echo unexpected >> \"$HOOK_TRACE\"", "when": "false"}]});
    fixture.config(
        "over.yaml",
        json!({"target": "~", "hooks": if root_hooks { hooks.clone() } else { json!({}) }}),
    );
    fixture.config(
        "selected/over.yaml",
        json!({"hooks": if local_hooks { hooks } else { json!({}) }}),
    );
    for verb in ["status", "show"] {
        let output = fixture
            .command()
            .args([verb, "selected", "--verbose", "--target"])
            .arg(&fixture.target)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let text = String::from_utf8(output).unwrap();
        assert_eq!(
            text.contains("hooks (overlay local:"),
            local_hooks,
            "{text}"
        );
        assert_eq!(text.contains("hooks (repository:"), root_hooks, "{text}");
        assert_eq!(
            text.matches("post-apply: 1").count(),
            usize::from(root_hooks) + usize::from(local_hooks),
            "{text}"
        );
        for event in ["post-clone", "post-init", "install"] {
            assert!(!text.contains(&format!("{event}: 0")), "{text}");
        }
        assert!(!text.contains("hooks: none"), "{text}");
    }
    assert_eq!(fixture.trace(), "");
}

#[test]
fn nested_over_operations_do_not_recursively_trigger_hooks() {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"target": "~", "hooks": {"install": ["echo install >> \"$HOOK_TRACE\""], "post-apply": [
        "echo root >> \"$HOOK_TRACE\"; \"$OVER_TEST_BINARY\" --home \"$OVER_REPOSITORY_ROOT\" apply selected --install --target \"$OVER_TARGET_ROOT\" --no-prompt"
    ]}}));
    fixture.config(
        "selected/over.yaml",
        json!({"hooks": {"post-apply": ["echo overlay >> \"$HOOK_TRACE\""]}}),
    );
    fixture
        .apply("selected")
        .env("OVER_TEST_BINARY", assert_cmd::cargo::cargo_bin!("over"))
        .assert()
        .success();
    assert_eq!(fixture.trace(), "root\noverlay\n");
}

#[test]
fn hook_enabled_apply_requires_a_valid_root_before_materialization() {
    let fixture = Fixture::new();
    fixture.config(
        "selected/over.yaml",
        json!({"target": "~", "hooks": {"post-apply": ["echo unexpected >> \"$HOOK_TRACE\""]}}),
    );
    fixture.write("selected/file", "must not apply");
    fixture
        .apply("selected")
        .assert()
        .failure()
        .stderr(contains("exactly one root"));
    assert!(!fixture.target.join("file").exists());
    assert_eq!(fixture.trace(), "");
}

#[rstest]
#[case(
    "over.toml",
    "[hooks]\npost-apply = ['echo toml >> \"$HOOK_TRACE\"']\n"
)]
#[case(
    "over.yaml",
    "hooks:\n  post-apply: ['echo yaml >> \"$HOOK_TRACE\"']\n"
)]
#[case("over.yml", "hooks:\n  post-apply: ['echo yml >> \"$HOOK_TRACE\"']\n")]
fn root_and_overlay_hooks_work_in_every_descriptor_format(
    #[case] descriptor: &str,
    #[case] config: &str,
    #[values("post-apply", "install", "post-install")] event: &str,
) {
    let fixture = Fixture::new();
    let config = config.replace("post-apply", event);
    fixture.write(descriptor, &config);
    fixture.write(&format!("selected/{descriptor}"), &config);
    fixture
        .apply("selected")
        .arg("--install")
        .assert()
        .success();
    assert_eq!(
        fixture.trace().lines().count(),
        if event == "post-install" { 1 } else { 2 }
    );
}

#[test]
fn clone_then_init_hooks_see_canonical_origin_without_reading_encrypted_child_descriptors() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"repository": "git@example.invalid:user/dotfiles.git", "hooks": {
        "post-clone": ["test \"$(git remote get-url origin)\" = git@example.invalid:user/dotfiles.git && git-crypt unlock && echo clone >> \"$HOOK_TRACE\""],
        "post-init": ["test \"$PWD\" -ef \"$OVER_REPOSITORY_ROOT\" && test \"$OVER_HOOK_EVENT\" = post-init && test -z \"${OVER_OVERLAY_ROOT+x}\" && echo init >> \"$HOOK_TRACE\""]
    }}));
    fixture.write(
        "selected/over.yaml",
        "\0GITCRYPT unreadable encrypted descriptor",
    );
    fixture.write("selected/file", "unlocked");
    fixture.commit();
    let tools = fixture._temp.path().join("tools");
    fs::create_dir(&tools).unwrap();
    let unlock = tools.join("git-crypt");
    fs::write(&unlock, "#!/bin/sh\ntest \"$1\" = unlock || exit 9\nprintf 'target: \"~\"\\nhooks:\\n  post-clone: [exit 99]\\n  post-init: [exit 98]\\n' > selected/over.yaml\n").unwrap();
    fs::set_permissions(&unlock, fs::Permissions::from_mode(0o755)).unwrap();
    let destination = fixture._temp.path().join("clone");
    let path = std::env::join_paths(
        std::iter::once(tools).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let init = || {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin!("over"));
        command
            .env_remove("OVER_HOOK_ACTIVE")
            .env("PATH", &path)
            .env("HOOK_TRACE", &fixture.trace)
            .env("OVER_OVERLAY_ROOT", "stale")
            .arg("--home")
            .arg(&destination)
            .arg("init");
        command
    };
    init().arg(&fixture.source).assert().success();
    assert_eq!(fixture.trace(), "clone\ninit\n");
    init().assert().success();
    assert_eq!(fixture.trace(), "clone\ninit\ninit\n");
    let mut apply = Command::new(assert_cmd::cargo::cargo_bin!("over"));
    apply
        .env_remove("OVER_HOOK_ACTIVE")
        .arg("--home")
        .arg(&destination)
        .arg("apply")
        .arg("selected")
        .arg("--target")
        .arg(&fixture.target)
        .arg("--no-prompt")
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(fixture.target.join("file")).unwrap(),
        "unlocked"
    );
}

#[rstest]
#[case("post-clone")]
#[case("post-init")]
fn failed_init_hooks_preserve_the_checkout_and_retries_only_run_post_init(
    #[case] failing_event: &str,
) {
    let fixture = Fixture::new();
    let failure = "echo failure >> \"$HOOK_TRACE\"; exit 23";
    fixture.config("over.yaml", json!({"hooks": {
        "post-clone": [if failing_event == "post-clone" { failure } else { "echo clone >> \"$HOOK_TRACE\"" }],
        "post-init": [if failing_event == "post-init" { failure } else { "echo init >> \"$HOOK_TRACE\"" }]
    }}));
    fixture.commit();
    let destination = fixture._temp.path().join("clone");
    fixture
        .command_at(&destination)
        .arg("init")
        .arg(&fixture.source)
        .assert()
        .code(23);
    assert!(destination.join(".git").is_dir());
    let first = if failing_event == "post-clone" {
        "failure\n"
    } else {
        "clone\nfailure\n"
    };
    assert_eq!(fixture.trace(), first);
    fs::write(
        destination.join("over.yaml"),
        serde_json::to_string(&json!({"hooks": {
            "post-clone": ["exit 99"], "post-init": ["echo retry >> \"$HOOK_TRACE\""]
        }}))
        .unwrap(),
    )
    .unwrap();
    fixture
        .command_at(&destination)
        .arg("init")
        .assert()
        .success();
    assert_eq!(fixture.trace(), format!("{first}retry\n"));
}

#[test]
fn invalid_repositories_and_unapproved_origin_changes_never_run_init_hooks() {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"repository": "git@example.invalid:canonical.git", "hooks": {
        "post-clone": ["echo clone >> \"$HOOK_TRACE\""], "post-init": ["echo init >> \"$HOOK_TRACE\""]
    }}));
    let repository = fixture.commit();
    repository
        .remote("origin", "https://example.invalid/old.git")
        .unwrap();
    fixture
        .command()
        .arg("init")
        .assert()
        .failure()
        .stderr(contains("--set-origin"));
    assert_eq!(fixture.trace(), "");
    fixture
        .command()
        .arg("init")
        .arg("--set-origin")
        .assert()
        .success();
    assert_eq!(fixture.trace(), "init\n");
    fixture.config("over.yml", json!({}));
    fixture
        .command()
        .arg("init")
        .assert()
        .failure()
        .stderr(contains("exactly one root"));
    assert_eq!(fixture.trace(), "init\n");
}

#[rstest]
#[case("hooks: {post-apply: never_log_this_hook_secret}")]
#[case("hooks: {post-apply: [{never_log_this_hook_secret: value}]}")]
#[case("hooks: {post-apply: [\"never_log_this_hook_secret}")]
fn invalid_hook_diagnostics_do_not_expose_command_values(#[case] descriptor: &str) {
    let fixture = Fixture::new();
    fixture.write("over.yaml", descriptor);
    fixture.config("selected/over.yaml", json!({}));
    let output = fixture
        .apply("selected")
        .arg("--debug")
        .assert()
        .failure()
        .get_output()
        .clone();
    for bytes in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(bytes).contains("never_log_this_hook_secret"));
    }
}

#[test]
fn unknown_hook_keys_warn_without_leaking_secrets_or_preventing_known_hooks() {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"hooks": {
        "never_log_this_hook_secret": {"invalid": "never_log_this_hook_secret"},
        "post-apply": [{"command": "echo known >> \"$HOOK_TRACE\"", "never_log_this_hook_secret": "never_log_this_hook_secret"}]
    }}));
    fixture.config("selected/over.yaml", json!({}));
    let output = fixture
        .apply("selected")
        .arg("--debug")
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(fixture.trace(), "known\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr.matches("unknown key ignored").count(), 2, "{stderr}");
    for bytes in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(bytes).contains("never_log_this_hook_secret"));
    }
}

#[test]
fn a_missing_shell_reports_the_hook_scope_without_exposing_commands() {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"hooks": {"post-apply": ["never_log_this_hook_secret"]}}),
    );
    fixture.config("selected/over.yaml", json!({}));
    let output = fixture
        .apply("selected")
        .env("PATH", "")
        .assert()
        .code(1)
        .stderr(contains("post-apply hook #1 in repository root"))
        .stderr(contains("ensure sh is available on PATH"))
        .get_output()
        .clone();
    assert!(!String::from_utf8_lossy(&output.stderr).contains("never_log_this_hook_secret"));
}

#[test]
fn signal_termination_of_a_hook_returns_a_nonzero_fallback() {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"hooks": {"post-apply": ["kill -TERM $$"]}}),
    );
    fixture.config("selected/over.yaml", json!({}));
    fixture
        .apply("selected")
        .assert()
        .code(1)
        .stderr(contains("post-apply hook #1"));
}

#[rstest]
fn structured_hooks_share_data_and_machine_context_and_isolate_environment_overrides(
    #[values("post-apply", "install")] event: &str,
) {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"data": {"inherited": "parent"}}));
    fixture.config("parent/over.yaml", json!({"data": {"inherited": "parent"}}));
    fixture.config("selected/over.yaml", json!({
        "uses": ["parent"],
        "data": {"value": "consumer"},
        "hooks": {(event): [
            {"command": "printf '%s\\n' '{{ overlays.parent.data.inherited }}' '{{ machine.os }}' \"$VALUE\" \"$EMPTY\" >> \"$HOOK_TRACE\"; test \"$PWD\" -ef \"$OVER_REPOSITORY_ROOT\"",
             "env": {"VALUE": "{{ data.value }}", "EMPTY": ""}, "cwd": ".", "when": "machine.os != 'windows'"},
            "printf '%s\\n' \"$VALUE\" '{{ overlay.name }}' >> \"$HOOK_TRACE\"",
            {"command": "test \"$PWD\" -ef \"$OVER_REPOSITORY_ROOT\"", "cwd": "{{ paths.over }}"}
        ]}
    }));
    fixture
        .apply("selected")
        .env("VALUE", "inherited")
        .arg("--install")
        .assert()
        .success();
    assert_eq!(
        fixture.trace(),
        format!(
            "parent\n{}\nconsumer\n\ninherited\nselected\n",
            std::env::consts::OS
        )
    );
}

#[rstest]
#[case("true", true)]
#[case("false", false)]
#[case("none", false)]
#[case("''", false)]
#[case("'false'", true)]
#[case("'nonempty'", true)]
fn hook_conditions_accept_only_the_documented_boolean_none_and_string_semantics(
    #[case] condition: &str,
    #[case] runs: bool,
) {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"hooks": {"post-apply": [{
            "command": "echo ran >> \"$HOOK_TRACE\"", "when": condition
        }]}}),
    );
    fixture.config("selected/over.yaml", json!({}));
    fixture.apply("selected").assert().success();
    assert_eq!(fixture.trace(), if runs { "ran\n" } else { "" });
}

#[rstest]
fn skipped_hooks_never_render_execution_fields_or_spawn_commands(
    #[values("post-apply", "install", "post-install")] event: &str,
) {
    let fixture = Fixture::new();
    fixture.config("over.yaml", json!({"hooks": {(event): [
        {"command": "{{ secret('unavailable') }}", "env": {"TOKEN": "{{ broken"}, "cwd": "missing", "when": "false"},
        {"command": "echo never >> \"$HOOK_TRACE\"", "cwd": "{{ secret('unavailable') }}", "when": "none"},
        {"command": "echo never >> \"$HOOK_TRACE\"", "env": {"TOKEN": "{{ secret('unavailable') }}"}, "when": "''"}
    ]}}));
    fixture.config("selected/over.yaml", json!({}));
    fixture
        .apply("selected")
        .arg("--install")
        .assert()
        .success();
    assert!(!fixture.trace.exists());
}

#[rstest]
#[case(json!({"when": "42"}), "when")]
#[case(json!({"when": "[]"}), "when")]
#[case(json!({"when": "{}"}), "when")]
#[case(json!({"when": "undefined_secret_sentinel"}), "when")]
#[case(json!({"when": "secret_sentinel("}), "when")]
#[case(json!({"command": "{{ secret('secret_sentinel') }}"}), "command")]
#[case(json!({"command": "{{ 'secret_sentinel' | unknown_filter }}"}), "command")]
#[case(json!({"env": {"TOKEN": "{{ secret('secret_sentinel') }}"}}), "env")]
#[case(json!({"cwd": "{{ env.SENSITIVE }}"}), "cwd")]
#[case(json!({"cwd": ""}), "cwd")]
#[case(json!({"cwd": "over.yaml"}), "cwd")]
#[case(json!({"command": "{{ '' }}"}), "command")]
fn hook_preparation_failures_propagate_without_disclosing_sensitive_values(
    #[case] fields: serde_json::Value,
    #[case] field: &str,
    #[values("post-apply", "install", "post-install")] event: &str,
) {
    let fixture = Fixture::new();
    let mut hook = json!({"command": "echo secret_sentinel >> \"$HOOK_TRACE\""});
    hook.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    fixture.config(
        "over.yaml",
        json!({"hooks": {(event): [hook, "echo later >> \"$HOOK_TRACE\""]}}),
    );
    fixture.config("selected/over.yaml", json!({}));
    let output = fixture
        .apply("selected")
        .env("SENSITIVE", "secret_sentinel")
        .arg("--install")
        .arg("--debug")
        .arg("--verbose")
        .assert()
        .code(1)
        .stderr(contains(format!("{field}:")))
        .get_output()
        .clone();
    for bytes in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(bytes).contains("secret_sentinel"));
    }
    assert!(!fixture.trace.exists());
}

#[rstest]
fn rendered_values_stay_out_of_failure_diagnostics_and_environment_is_not_shell_interpolated(
    #[values("post-apply", "install", "post-install")] event: &str,
) {
    let fixture = Fixture::new();
    fs::create_dir(fixture.source.join("secret_sentinel")).unwrap();
    fixture.config("over.yaml", json!({"hooks": {(event): [{
        "command": "test \"$TOKEN\" = '$(exit 99); secret_sentinel' && : '{{ env.SENSITIVE }}' && exit 19",
        "env": {"TOKEN": "$(exit 99); {{ env.SENSITIVE }}"},
        "cwd": "{{ paths.over }}/{{ env.SENSITIVE }}"
    }]}}));
    fixture.config("selected/over.yaml", json!({}));
    let output = fixture
        .apply("selected")
        .env("SENSITIVE", "secret_sentinel")
        .arg("--install")
        .arg("--debug")
        .arg("--verbose")
        .assert()
        .code(19)
        .get_output()
        .clone();
    for bytes in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(bytes).contains("secret_sentinel"));
    }
}

#[test]
fn init_hooks_template_machine_and_repository_paths_without_child_discovery() {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"hooks": {"post-init": [{
            "command": "printf '%s' '{{ machine.os }}' >> \"$HOOK_TRACE\"",
            "when": "paths.target is not defined and paths.home is defined and data == {} and host == {} and overlays == {}",
            "cwd": "{{ paths.over }}", "env": {"BOOTSTRAP": "{{ machine.hostname }}"}
        }]}}),
    );
    fixture.write("locked/over.yaml", "unreadable: [");
    fixture.commit();
    fixture.command().arg("init").assert().success();
    assert_eq!(fixture.trace(), std::env::consts::OS);
}

#[test]
fn every_hook_field_and_sidecar_uses_the_current_overlays_shared_paths() {
    let fixture = Fixture::new();
    let home = fixture._temp.path().join("actual home ü");
    fs::create_dir(&home).unwrap();
    // Shell cwd may use /private/var on macOS while template paths retain /var.
    fixture.config("over.yaml", json!({
        "target": "~/{{ overlay.name }}",
        "hooks": {"post-apply": [{
            "command": "test '{{ paths.target }}' = \"$OVER_OVERLAY_TARGET\" && test \"$PWD\" -ef \"$DEST\" && test \"$USER_HOME\" = \"$HOME\" && test '{{ paths.over }}' = \"$OVER_REPOSITORY_ROOT\" && echo root >> \"$HOOK_TRACE\"",
            "when": "paths.target == env.TEST_TARGET + '/selected' and paths.home == env.HOME",
            "env": {"DEST": "{{ paths.target }}", "USER_HOME": "{{ paths.home }}"},
            "cwd": "{{ paths.target }}"
        }]}
    }));
    let hook = json!({
        "command": "test '{{ paths.target }}' = \"$OVER_OVERLAY_TARGET\" && test \"$PWD\" -ef \"$DEST\" && test \"$USER_HOME\" = \"$HOME\" && test '{{ paths.over }}' = \"$OVER_REPOSITORY_ROOT\" && printf '%s\\n' '{{ overlay.name }}' >> \"$HOOK_TRACE\"",
        "when": "paths.target == env.TEST_TARGET + '/' + overlay.name and paths.home == env.HOME",
        "env": {"DEST": "{{ paths.target }}", "USER_HOME": "{{ paths.home }}"},
        "cwd": "{{ paths.target }}"
    });
    fixture.config(
        "selected/over.yaml",
        json!({"uses": ["dependency"], "hooks": {"post-apply": [hook.clone()]}}),
    );
    fixture.config(
        "dependency/over.yaml",
        json!({"hooks": {"post-apply": [hook]}}),
    );
    for name in ["selected", "dependency"] {
        fixture.write(&format!("{name}/file"), name);
        fixture.config(
            &format!("{name}/link.link.yaml"),
            json!({"target": "{{ paths.target }}/file"}),
        );
        fixture.config(
            &format!("{name}/block.partial.yaml"),
            json!({"target": "{{ paths.target }}/partial", "content": "shared context"}),
        );
    }
    // Absolute inputs must produce identical paths from an unrelated caller cwd.
    fixture
        .apply("selected")
        .env("HOME", &home)
        .current_dir(&home)
        .assert()
        .success();
    assert_eq!(fixture.trace(), "root\ndependency\nselected\n");
    for name in ["selected", "dependency"] {
        assert_eq!(
            fs::read_link(fixture.target.join(name).join("link")).unwrap(),
            fixture.target.join(name).join("file")
        );
        assert!(
            fs::read_to_string(fixture.target.join(name).join("partial"))
                .unwrap()
                .contains("shared context")
        );
    }
}

#[test]
fn init_rejects_unguarded_target_access_without_running_the_hook() {
    let fixture = Fixture::new();
    fixture.config(
        "over.yaml",
        json!({"hooks": {"post-init": ["echo '{{ paths.target }}' >> \"$HOOK_TRACE\""]}}),
    );
    fixture.commit();
    fixture
        .command()
        .arg("init")
        .assert()
        .code(1)
        .stderr(contains("command:"));
    assert!(!fixture.trace.exists());
}

impl Fixture {
    fn sync(&self, overlay: &str) -> Command {
        let mut command = self.command();
        command
            .arg("sync")
            .arg(overlay)
            .arg("--target")
            .arg(&self.target)
            .arg("--no-prompt");
        command
    }

    /// Declare one overlay and a root, each recording the event it ran for.
    fn sync_tracing_fixture() -> Self {
        let fixture = Self::new();
        let record = |name: &str| format!("echo \"{name}:$OVER_HOOK_EVENT\" >> \"$HOOK_TRACE\"");
        fixture.config(
            "over.yaml",
            json!({"hooks": {"pre-sync": [record("root")], "post-sync": [record("root")]}}),
        );
        fixture.config(
            "base/over.yaml",
            json!({"hooks": {"pre-sync": [record("base")], "post-sync": [record("base")]}}),
        );
        fixture.config(
            "selected/over.yaml",
            json!({"uses": ["base"], "hooks": {"pre-sync": [record("selected")], "post-sync": [record("selected")]}}),
        );
        fixture.applied("selected")
    }

    /// Sync only handles overlays that are applied.
    fn applied(self, overlay: &str) -> Self {
        self.apply_quietly(overlay);
        self
    }

    fn apply_quietly(&self, overlay: &str) {
        self.command()
            .arg("apply")
            .arg(overlay)
            .arg("--target")
            .arg(&self.target)
            .arg("--no-prompt")
            .assert()
            .success();
    }
}

#[test]
fn sync_runs_root_then_overlay_hooks_around_reconciliation_with_their_event_names() {
    let fixture = Fixture::sync_tracing_fixture();
    fixture.sync("selected").assert().success();
    assert_eq!(
        fixture.trace(),
        "root:pre-sync\nbase:pre-sync\nselected:pre-sync\n\
         root:post-sync\nbase:post-sync\nselected:post-sync\n"
    );
}

#[test]
fn a_sync_preview_runs_no_hooks() {
    let fixture = Fixture::sync_tracing_fixture();
    fixture.sync("selected").arg("--dry-run").assert().success();
    assert!(!fixture.trace.exists());
}

#[test]
fn a_sync_started_by_a_hook_runs_no_hooks() {
    let fixture = Fixture::sync_tracing_fixture();
    fixture
        .sync("selected")
        .env("OVER_HOOK_ACTIVE", "1")
        .assert()
        .success();
    assert!(!fixture.trace.exists());
}

#[test]
fn a_failing_pre_sync_hook_stops_sync_before_post_sync_and_says_what_was_skipped() {
    let fixture = Fixture::sync_tracing_fixture();
    fixture.config(
        "over.yaml",
        json!({"hooks": {"pre-sync": ["exit 7"], "post-sync": ["echo post >> \"$HOOK_TRACE\""]}}),
    );
    fixture
        .sync("selected")
        .assert()
        .failure()
        .stderr(contains("pre-sync hook #1 in repository root failed").and(contains("skipped")));
    assert!(!fixture.trace.exists());
}

/// The source repository: one pushed commit, a bare upstream, and one local commit left to push.
fn source_with_an_unpushed_commit(fixture: &Fixture, post_sync: &str) -> (PathBuf, String) {
    let git = |directory: &Path, args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(directory)
            .args([
                "-c",
                "user.name=Hook tests",
                "-c",
                "user.email=hooks@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let remote = fixture._temp.path().join("remote.git");
    git(
        fixture._temp.path(),
        &["init", "--bare", "-b", "main", remote.to_str().unwrap()],
    );
    fixture.config("plain/over.yaml", json!({"target": "~"}));
    fixture.config(
        "over.yaml",
        json!({"sync": {"push": true}, "hooks": {"post-sync": [post_sync]}}),
    );
    git(&fixture.source, &["init", "-b", "main"]);
    git(&fixture.source, &["add", "."]);
    git(&fixture.source, &["commit", "-m", "first"]);
    git(
        &fixture.source,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git(&fixture.source, &["push", "-u", "origin", "main"]);
    let published = git(&remote, &["rev-parse", "main"]);
    fixture.write("plain/note", "local\n");
    git(&fixture.source, &["add", "."]);
    git(&fixture.source, &["commit", "-m", "second"]);
    fixture.apply_quietly("plain");
    (remote, published)
}

#[test]
fn a_failing_post_sync_hook_keeps_the_local_commits_unpushed() {
    let fixture = Fixture::new();
    let (remote, published) = source_with_an_unpushed_commit(&fixture, "exit 9");
    fixture
        .sync("plain")
        .assert()
        .failure()
        .stderr(contains("post-sync hook #1 in repository root failed"));
    let head = std::process::Command::new("git")
        .current_dir(&remote)
        .args(["rev-parse", "main"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(head.stdout).unwrap().trim(), published);
}

#[test]
fn a_passing_post_sync_hook_runs_before_the_push_publishes_local_commits() {
    let fixture = Fixture::new();
    // The hook reads the upstream, so it proves the push had not happened yet.
    let (remote, published) = source_with_an_unpushed_commit(
        &fixture,
        "git --git-dir \"$REMOTE\" rev-parse main >> \"$HOOK_TRACE\"",
    );
    fixture
        .sync("plain")
        .env("REMOTE", &remote)
        .assert()
        .success();
    assert_eq!(fixture.trace().trim(), published);
    let head = std::process::Command::new("git")
        .current_dir(&remote)
        .args(["rev-parse", "main"])
        .output()
        .unwrap();
    assert_ne!(String::from_utf8(head.stdout).unwrap().trim(), published);
}
