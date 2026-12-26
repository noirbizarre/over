//! CLI contracts for independently versioned access methods and native secrets.
#![allow(deprecated)] // Exercise compatibility with existing X25519 identities.

mod common;

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use assert_cmd::cargo::cargo_bin;

struct Fixture {
    temp: tempfile::TempDir,
    root: PathBuf,
}

#[rstest::rstest]
#[case("token", "renamed", false)]
#[case("token", "Token", false)]
#[case("Token", "token", false)]
#[case("token", "Token", true)]
#[case("Token", "token", true)]
fn renaming_a_secret_preserves_its_value_in_one_isolated_commit(
    #[case] old: &str,
    #[case] new: &str,
    #[case] ignore_case: bool,
) {
    let fixture = Fixture::new();
    fixture.git(&[
        "config",
        "core.ignorecase",
        if ignore_case { "true" } else { "false" },
    ]);
    let value = b"rename-value\0\xff\n";
    common::checked(fixture.secret(old, value, false));
    common::checked(fixture.secret("unrelated", b"untouched", false));
    let unrelated = fs::read(fixture.root.join(".over/secrets/unrelated")).unwrap();
    fs::write(fixture.root.join("staged"), b"unrelated staged work").unwrap();
    fixture.git(&["add", "staged"]);
    let before_count = fixture.git(&["rev-list", "--count", "HEAD"]);
    let output = common::checked(fixture.over(&["secret", "rename", old, new]));
    assert!(output.stdout.is_empty());
    assert_eq!(fixture.value(new), value);
    assert!(!fixture.over(&["secret", "get", old]).status.success());
    assert_eq!(
        fs::read(fixture.root.join(".over/secrets/unrelated")).unwrap(),
        unrelated
    );
    let names = fs::read_dir(fixture.root.join(".over/secrets"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert!(names.iter().any(|name| name == new));
    assert!(!names.iter().any(|name| name == old));
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        b"staged\n"
    );
    assert_eq!(fixture.git(&["rev-list", "--count", "HEAD^"]), before_count);
    let repo = git2::Repository::open(&fixture.root).unwrap();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    let old_path = format!(".over/secrets/{old}");
    let new_path = format!(".over/secrets/{new}");
    assert!(tree.get_path(Path::new(&old_path)).is_err());
    assert!(tree.get_path(Path::new(&new_path)).is_ok());
    assert!(
        !repo
            .index()
            .unwrap()
            .iter()
            .any(|entry| entry.path == old_path.as_bytes())
    );
    assert!(
        repo.index()
            .unwrap()
            .iter()
            .any(|entry| entry.path == new_path.as_bytes())
    );
    assert_eq!(
        fixture.git(&["log", "-1", "--format=%s"]),
        format!("chore(secrets): renamed {old} to {new}\n").as_bytes()
    );
}

#[test]
fn rename_no_ops_authenticate_and_collisions_leave_the_store_unchanged() {
    let fixture = Fixture::new();
    common::checked(fixture.secret("token", b"original", false));
    common::checked(fixture.secret("occupied", b"destination", false));
    let head = fixture.git(&["rev-parse", "HEAD"]);
    let index = fs::read(fixture.root.join(".git/index")).unwrap();
    let path = fixture.root.join(".over/secrets/token");
    let original = fs::read(&path).unwrap();
    common::checked(fixture.over(&["secret", "rename", "token", "token"]));
    for (old, new) in [
        ("token", "occupied"),
        ("token", "Occupied"),
        ("missing", "other"),
        ("TOKEN", "other"),
        ("token", "../invalid"),
    ] {
        assert!(
            !fixture
                .over(&["secret", "rename", old, new])
                .status
                .success()
        );
    }
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(fixture.root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(&path).unwrap(), original);
    fs::write(&path, b"corrupt").unwrap();
    assert!(
        !fixture
            .over(&["secret", "rename", "token", "token"])
            .status
            .success()
    );
    fs::write(&path, original).unwrap();
    common::checked(fixture.over(&["lock"]));
    assert!(
        !fixture
            .over(&["secret", "rename", "token", "token"])
            .status
            .success()
    );
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
}

#[cfg(unix)]
#[rstest::rstest]
#[case("token", "Token")]
#[case("Token", "token")]
#[case("token", "renamed")]
fn rejected_rename_publication_restores_the_original_spelling_and_index(
    #[case] old: &str,
    #[case] new: &str,
) {
    let fixture = Fixture::new();
    common::checked(fixture.secret(old, b"original", false));
    let head = fixture.git(&["rev-parse", "HEAD"]);
    let index = fs::read(fixture.root.join(".git/index")).unwrap();
    let original = fs::read(fixture.root.join(".over/secrets").join(old)).unwrap();
    hook(
        &fixture,
        "reference-transaction",
        "if [ \"$1\" = prepared ]; then exit 1; fi",
    );
    assert!(
        !fixture
            .over(&["secret", "rename", old, new])
            .status
            .success()
    );
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(fixture.root.join(".git/index")).unwrap(), index);
    assert_eq!(
        fs::read(fixture.root.join(".over/secrets").join(old)).unwrap(),
        original
    );
    assert_eq!(
        fs::read_dir(fixture.root.join(".over/secrets"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>(),
        vec![std::ffi::OsString::from(old)]
    );
    assert!(!fixture.root.join(".git/over-crypt/mutation.json").exists());
    assert_eq!(fixture.value(old), b"original");
}

#[rstest::rstest]
#[case(".over/secrets")]
#[case(".over/secrets.yaml")]
fn renaming_an_aggregate_entry_migrates_in_the_same_commit(
    #[case] path: &str,
    #[values(b"legacy".as_slice(), b"".as_slice())] value: &[u8],
) {
    let fixture = Fixture::new();
    let repo = git2::Repository::open(&fixture.root).unwrap();
    let key = over::crypt::access::local_key(&repo).unwrap();
    let values = std::collections::BTreeMap::from([("token", value.to_vec())]);
    let original = key
        .encrypt(&serde_json::to_vec(&(values, 1u32)).unwrap(), 1)
        .unwrap();
    fs::write(fixture.root.join(path), &original).unwrap();
    fixture.git(&["add", path]);
    fixture.git(&["commit", "-qm", "historical aggregate"]);
    let head = fixture.git(&["rev-parse", "HEAD"]);
    common::checked(fixture.over(&["secret", "rename", "token", "token"]));
    assert_eq!(fs::read(fixture.root.join(path)).unwrap(), original);
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    common::checked(fixture.over(&["secret", "rename", "token", "Token"]));
    assert_eq!(fixture.git(&["rev-parse", "HEAD^"]), head);
    assert_eq!(fixture.value("Token"), value);
    assert!(!fixture.over(&["secret", "get", "token"]).status.success());
    common::checked(fixture.over(&["secret", "rename", "Token", "renamed"]));
    assert_eq!(fixture.value("renamed"), value);
}

#[test]
fn rename_messages_are_configurable_without_rewriting_secret_references() {
    let fixture = Fixture::new();
    let descriptor = "[data]\nreference = \"{{ secret('token') }}\"\n[secrets.commit_messages]\nrename = 'chore: {{ old_name }} -> {{ new_name }}'\n";
    fs::write(fixture.root.join("over.toml"), descriptor).unwrap();
    fixture.git(&["add", "over.toml"]);
    fixture.git(&["commit", "-qm", "configure rename"]);
    common::checked(fixture.secret("token", b"original", false));
    common::checked(fixture.over(&["secret", "rename", "token", "renamed"]));
    assert_eq!(
        fixture.git(&["log", "-1", "--format=%s"]),
        b"chore: token -> renamed\n"
    );
    assert_eq!(
        fs::read_to_string(fixture.root.join("over.toml")).unwrap(),
        descriptor
    );
    assert_eq!(
        fixture.changed(),
        b".over/secrets/renamed\n.over/secrets/token\n"
    );
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn dirty_secret_sources_cannot_be_folded_into_a_rename(#[case] staged: bool) {
    let fixture = Fixture::new();
    common::checked(fixture.secret("token", b"original", false));
    let path = fixture.root.join(".over/secrets/token");
    let original = fs::read(&path).unwrap();
    // A separately created valid ciphertext keeps authentication from being the
    // reason this fails: the publisher must reject the pending source edit.
    common::checked(fixture.secret("token", b"pending", true));
    let pending = fs::read(&path).unwrap();
    fixture.git(&["reset", "--hard", "HEAD^"]);
    fs::write(&path, &pending).unwrap();
    if staged {
        fixture.git(&["add", ".over/secrets/token"]);
    }
    let head = fixture.git(&["rev-parse", "HEAD"]);
    let index = fs::read(fixture.root.join(".git/index")).unwrap();
    assert!(
        !fixture
            .over(&["secret", "rename", "token", "Token"])
            .status
            .success()
    );
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(fixture.root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(path).unwrap(), pending);
    assert_ne!(pending, original);
}

impl Fixture {
    fn new() -> Self {
        let fixture = Self::empty();
        fixture.enroll("alice");
        fixture
    }

    fn empty() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        fs::create_dir(&root).unwrap();
        let fixture = Self { temp, root };
        fixture.git(&["init", "-q"]);
        fixture.git(&["config", "user.name", "Split test"]);
        fixture.git(&["config", "user.email", "split@example.invalid"]);
        fixture.git(&["config", "commit.gpgSign", "false"]);
        fixture
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command.env("PATH", common::path_with_over());
        command
            .current_dir(&self.root)
            .env_remove("OVER_HOME")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("XDG_STATE_HOME", self.temp.path().join("state"))
            .env("XDG_CACHE_HOME", self.temp.path().join("cache"));
        command
    }

    fn git(&self, arguments: &[&str]) -> Vec<u8> {
        common::checked(
            self.command(Path::new("git"))
                .args(arguments)
                .output()
                .unwrap(),
        )
        .stdout
    }

    fn over(&self, arguments: &[&str]) -> Output {
        self.command(&cargo_bin("over"))
            .args(["--home", self.root.to_str().unwrap()])
            .args(arguments)
            .output()
            .unwrap()
    }

    fn enroll(&self, name: &str) {
        let identity = self.temp.path().join(format!("{name}.age"));
        common::checked(self.over(&[
            "user",
            "add",
            name,
            "--identity-output",
            identity.to_str().unwrap(),
            "--x25519",
        ]));
    }

    fn secret(&self, name: &str, value: &[u8], replace: bool) -> Output {
        let mut command = self.command(&cargo_bin("over"));
        command.args(["--home", self.root.to_str().unwrap(), "secret", "add", name]);
        if replace {
            command.arg("--replace");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(value).unwrap();
        child.wait_with_output().unwrap()
    }

    fn value(&self, name: &str) -> Vec<u8> {
        common::checked(self.over(&["secret", "get", name])).stdout
    }

    fn changed(&self) -> Vec<u8> {
        self.git(&["diff", "--no-renames", "HEAD^", "HEAD", "--name-only"])
    }

    fn bare_clone(&self) -> PathBuf {
        let destination = self.temp.path().join("bare.git");
        self.git(&[
            "clone",
            "-q",
            "--bare",
            "--no-local",
            self.root.to_str().unwrap(),
            destination.to_str().unwrap(),
        ]);
        destination
    }

    fn bare_read(&self, root: &Path, name: &str, identity: &Path) -> Output {
        self.command(&cargo_bin("over"))
            .current_dir(self.temp.path())
            .args(["--home", root.to_str().unwrap(), "secret", "get", name])
            .arg("--identity")
            .arg(identity)
            .output()
            .unwrap()
    }

    #[cfg(unix)]
    fn terminal(&self, root: &Path, args: &[&str], steps: &[(&str, &str)]) -> Output {
        let output = self
            .command(Path::new("python3"))
            .env("OVER_TEST_PTY_SPLIT_STDOUT", "1")
            .args(["-c", include_str!("fixtures/age-pty.py")])
            .arg(serde_json::to_string(steps).unwrap())
            .arg(cargo_bin("over"))
            .arg("--home")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            !matches!(output.status.code(), Some(124 | 125)),
            "PTY failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    #[cfg(unix)]
    fn passphrase(&self, user: &str, name: &str, password: &str, new_user: bool) {
        let args = if new_user {
            vec!["user", "add", user, name, "--passphrase"]
        } else {
            vec!["user", "key", "add", user, name, "--passphrase"]
        };
        let answer = format!("{password}\n");
        common::checked(self.terminal(
            &self.root,
            &args,
            &[
                ("New Age key passphrase", &answer),
                ("Confirm new Age key passphrase", &answer),
            ],
        ));
    }

    fn commit_raw_blob(&self, path: &str, bytes: &[u8]) {
        let repo = git2::Repository::open(&self.root).unwrap();
        let mut index = repo.index().unwrap();
        // Corrupt/name-swapped fixtures must bypass filters that correctly reject these bytes.
        let mut entry = index.iter().next().unwrap();
        entry.path = path.as_bytes().to_vec();
        entry.id = repo.blob(bytes).unwrap();
        entry.mode = 0o100644;
        entry.flags = 0;
        entry.flags_extended = 0;
        index.add(&entry).unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        index.write().unwrap();
        let signature = repo.signature().unwrap();
        let parent = repo.head().unwrap().peel_to_commit().unwrap();
        repo.commit(
            Some("HEAD"),
            &signature,
            &signature,
            "raw fixture",
            &tree,
            &[&parent],
        )
        .unwrap();
    }
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn json_batches_are_exact_atomic_and_read_only(#[case] bare: bool) {
    let fixture = Fixture::new();
    let text = "héllo 🌍\n\0\"\\\n";
    common::checked(fixture.secret("first", text.as_bytes(), false));
    common::checked(fixture.secret("second", b"another\n", false));
    common::checked(fixture.secret("binary", b"\xff", false));
    if !bare {
        common::checked(fixture.over(&["lock"]));
    }
    fixture.commit_raw_blob(".over/secrets/corrupt", b"invalid ciphertext");
    let root = if bare {
        fixture.bare_clone()
    } else {
        fixture.root.clone()
    };
    // Neither staged values nor working-tree access metadata may replace committed inputs.
    if !bare {
        fs::write(root.join(".over/secrets/first"), b"corrupt staged value").unwrap();
        // Stage through libgit2 to bypass the filter that correctly rejects locked writes.
        let repo = git2::Repository::open(&root).unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new(".over/secrets/first")).unwrap();
        index.write().unwrap();
        fs::write(root.join(".over/crypt.json"), b"corrupt unstaged metadata").unwrap();
    }
    let before = inventory(fixture.temp.path());
    let read = |names: &[&str], json: bool| {
        let mut command = fixture.command(&cargo_bin("over"));
        command
            .arg("--home")
            .arg(&root)
            .args(["secret", "get"])
            .args(names);
        if json {
            command.arg("--json");
        }
        command
            .arg("--identity")
            .arg(fixture.temp.path().join("alice.age"))
            .args(["--user", "alice", "--key", "default"])
            .output()
            .unwrap()
    };
    let output = common::checked(read(&["second", "first", "second"], true));
    let mapping: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        mapping,
        serde_json::json!({"first": text, "second": "another\n"})
    );
    assert_eq!(
        common::checked(read(&["first"], true)).stdout,
        serde_json::to_vec(&serde_json::json!({"first": text})).unwrap()
    );
    assert_eq!(common::checked(read(&["binary"], false)).stdout, b"\xff");
    let missing_names = read(&[], true);
    assert!(!missing_names.status.success());
    assert!(missing_names.stdout.is_empty());
    for names in [
        vec!["first", "missing"],
        vec!["missing", "first"],
        vec!["first", "binary"],
        vec!["binary", "first"],
        vec!["first", "corrupt"],
        vec!["corrupt", "first"],
    ] {
        let output = read(&names, true);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains(text));
    }
    for names in [vec!["first", "second"], vec!["first", "first"]] {
        let output = read(&names, false);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("require --json"));
    }
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

#[cfg(unix)]
#[rstest::rstest]
#[case(false)]
#[case(true)]
fn a_json_batch_uses_one_hidden_acquisition_and_never_falls_back(#[case] bare: bool) {
    let fixture = Fixture::new();
    fixture.passphrase("alice", "install", "batch-password", false);
    common::checked(fixture.secret("first", b"one", false));
    common::checked(fixture.secret("second", b"two", false));
    let root = if bare {
        fixture.bare_clone()
    } else {
        common::checked(fixture.over(&["lock"]));
        fixture.root.clone()
    };
    let before = inventory(fixture.temp.path());
    let args = [
        "secret", "get", "first", "second", "--json", "--user", "alice",
    ];
    let output = common::checked(fixture.terminal(
        &root,
        &args,
        &[
            ("alice/install (Age passphrase)", "\u{1b}[B\n"),
            ("Age key passphrase", "batch-password\n"),
        ],
    ));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        serde_json::json!({"first": "one", "second": "two"})
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("batch-password"));
    for answer in ["wrong-password\n", "\u{3}"] {
        let output = fixture.terminal(
            &root,
            &args,
            &[
                ("alice/install (Age passphrase)", "\u{1b}[B\n"),
                ("Age key passphrase", answer),
            ],
        );
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

#[test]
fn aggregate_json_batches_preserve_empty_values_without_migrating() {
    let fixture = Fixture::new();
    let repo = git2::Repository::open(&fixture.root).unwrap();
    let key = over::crypt::access::local_key(&repo).unwrap();
    let values = std::collections::BTreeMap::from([
        ("empty", Vec::<u8>::new()),
        ("text", b"value\n".to_vec()),
    ]);
    let ciphertext = key
        .encrypt(&serde_json::to_vec(&(values, 1u32)).unwrap(), 1)
        .unwrap();
    fixture.commit_raw_blob(".over/secrets.yaml", &ciphertext);
    let before = inventory(fixture.temp.path());
    let output =
        common::checked(fixture.over(&["secret", "get", "empty", "text", "empty", "--json"]));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        serde_json::json!({"empty": "", "text": "value\n"})
    );
    let failure = fixture.over(&["secret", "get", "text", "missing", "--json"]);
    assert!(!failure.status.success());
    assert!(failure.stdout.is_empty());
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

fn inventory(root: &Path) -> std::collections::BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut files = std::collections::BTreeMap::new();
    for item in fs::read_dir(root).unwrap() {
        let path = item.unwrap().path();
        if path.is_dir() {
            files.insert(path.clone(), None);
            files.extend(inventory(&path));
        } else {
            files.insert(path.clone(), Some(fs::read(path).unwrap()));
        }
    }
    files
}

fn assert_inventory_unchanged(
    root: &Path,
    before: &std::collections::BTreeMap<PathBuf, Option<Vec<u8>>>,
) {
    let after = inventory(root);
    // Report only paths: dumping inventories would expose fixture key and plaintext buffers.
    let changed: std::collections::BTreeSet<_> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .collect();
    assert!(changed.is_empty(), "changed filesystem paths: {changed:?}");
}

#[test]
fn a_fresh_locked_clone_reads_binary_secrets_without_creating_any_artifacts() {
    let fixture = Fixture::new();
    let value: Vec<u8> = (0..=255).collect();
    common::checked(fixture.secret("token", &value, false));
    let clone = fixture.temp.path().join("clone");
    fixture.git(&[
        "clone",
        "-q",
        "--no-local",
        fixture.root.to_str().unwrap(),
        clone.to_str().unwrap(),
    ]);
    let identity = fixture.temp.path().join("alice.age");
    let before = inventory(fixture.temp.path());
    for _ in 0..2 {
        let output = common::checked(
            fixture
                .command(&cargo_bin("over"))
                .args([
                    "--home",
                    clone.to_str().unwrap(),
                    "secret",
                    "get",
                    "token",
                    "--identity",
                    identity.to_str().unwrap(),
                    "--user",
                    "alice",
                ])
                .output()
                .unwrap(),
        );
        assert_eq!(output.stdout, value);
    }
    assert_inventory_unchanged(fixture.temp.path(), &before);
    assert!(!clone.join(".git/over-crypt").exists());
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn bare_reads_use_the_selected_head_without_creating_any_artifacts(#[case] detached: bool) {
    let fixture = Fixture::new();
    let value: Vec<u8> = (0..=255).collect();
    common::checked(fixture.secret("token", &value, false));
    let bare = fixture.bare_clone();
    let repo = git2::Repository::open_bare(&bare).unwrap();
    if detached {
        repo.set_head_detached(repo.head().unwrap().target().unwrap())
            .unwrap();
    }
    // The invoking working tree has a different HEAD, so accidental CWD selection is observable.
    common::checked(fixture.secret("token", b"different working repository", true));
    let identity = fixture.temp.path().join("alice.age");
    let before = inventory(fixture.temp.path());
    let listing = |args: &[&str]| {
        fixture
            .command(&cargo_bin("over"))
            .arg("--home")
            .arg(&bare)
            .args(args)
            .output()
            .unwrap()
    };
    assert_eq!(
        common::checked(listing(&["user", "list"])).stdout,
        b"alice\n"
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&common::checked(listing(&["user", "list", "--json"])).stdout)
            .unwrap();
    assert_eq!(metadata["users"][0]["name"], "alice");
    assert_eq!(metadata["users"][0]["keys"][0]["name"], "default");
    assert_eq!(metadata["users"][0]["keys"][0]["kind"], "recipient");
    assert_eq!(
        metadata["users"][0]["keys"][0].as_object().unwrap().len(),
        3
    );
    for args in [
        vec!["user", "show", "alice", "--json"],
        vec!["user", "key", "list", "alice", "--json"],
    ] {
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&common::checked(listing(&args)).stdout)
                .unwrap(),
            metadata
        );
    }
    let unknown = listing(&["user", "show", "missing", "--json"]);
    assert!(!unknown.status.success());
    assert!(unknown.stdout.is_empty());
    for _ in 0..2 {
        assert_eq!(
            common::checked(listing(&[
                "secret",
                "get",
                "token",
                "--identity",
                identity.to_str().unwrap(),
                "--user",
                metadata["users"][0]["name"].as_str().unwrap(),
                "--key",
                metadata["users"][0]["keys"][0]["name"].as_str().unwrap(),
            ]))
            .stdout,
            value
        );
    }
    let output = fixture
        .command(&cargo_bin("over"))
        .env("OVER_HOME", &bare)
        .args(["secret", "get", "token", "--identity"])
        .arg(&identity)
        .output()
        .unwrap();
    assert_eq!(common::checked(output).stdout, value);
    assert!(repo.workdir().is_none());
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn public_json_filters_users_and_preserves_users_without_keys(#[case] bare: bool) {
    let fixture = Fixture::new();
    fixture.enroll("bob");
    common::checked(fixture.over(&["user", "key", "detach", "bob", "default", "--yes"]));
    let root = if bare {
        fixture.bare_clone()
    } else {
        fixture.root.clone()
    };
    let before = inventory(fixture.temp.path());
    let listing = |args: &[&str]| {
        let output = common::checked(
            fixture
                .command(&cargo_bin("over"))
                .arg("--home")
                .arg(&root)
                .args(args)
                .output()
                .unwrap(),
        );
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let all = listing(&["user", "list", "--json"]);
    let alice = &all["users"][0];
    assert!(
        alice["keys"][0]["recipient"]
            .as_str()
            .unwrap()
            .starts_with("age1")
    );
    assert_eq!(
        all,
        serde_json::json!({"users": [
            {"name": "alice", "keys": [{"name": "default", "kind": "recipient", "recipient": alice["keys"][0]["recipient"]}]},
            {"name": "bob", "keys": []},
        ]})
    );
    for args in [
        vec!["user", "show", "bob", "--json"],
        vec!["user", "key", "list", "bob", "--json"],
    ] {
        assert_eq!(
            listing(&args),
            serde_json::json!({"users": [{"name": "bob", "keys": []}]})
        );
    }
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

#[rstest::rstest]
#[case("missing-secret")]
#[case("missing-identity")]
#[case("wrong-identity")]
#[case("invalid-metadata")]
#[case("unsupported-format")]
#[case("tampered")]
#[case("truncated")]
#[case("renamed")]
fn invalid_bare_reads_fail_without_plaintext_or_artifacts(#[case] failure: &str) {
    let fixture = Fixture::new();
    common::checked(fixture.secret("token", b"never-print-this", false));
    let mut name = "token";
    let mut identity = fixture.temp.path().join("alice.age");
    match failure {
        "missing-secret" => name = "missing",
        "missing-identity" => identity = fixture.temp.path().join("missing.age"),
        "wrong-identity" => {
            let wrong = age::x25519::Identity::generate();
            use age::secrecy::ExposeSecret as _;
            identity = fixture.temp.path().join("wrong.age");
            fs::write(&identity, wrong.to_string().expose_secret()).unwrap();
        }
        "invalid-metadata" => fixture.commit_raw_blob(".over/crypt.json", b"invalid"),
        _ => {
            let mut bytes = fs::read(fixture.root.join(".over/secrets/token")).unwrap();
            match failure {
                // Leave the magic intact so this exercises version rejection, not format detection.
                "unsupported-format" => bytes[8] = 255,
                "tampered" => *bytes.last_mut().unwrap() ^= 1,
                "truncated" => bytes.truncate(bytes.len() - 1),
                "renamed" => name = "other",
                _ => unreachable!(),
            }
            fixture.commit_raw_blob(&format!(".over/secrets/{name}"), &bytes);
        }
    }
    let bare = fixture.bare_clone();
    let before = inventory(fixture.temp.path());
    let output = fixture.bare_read(&bare, name, &identity);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("never-print-this"));
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

#[rstest::rstest]
#[case("unborn")]
#[case("dangling")]
#[case("no-metadata")]
#[case("no-store")]
fn incomplete_bare_snapshots_never_fall_back_to_filesystem_secrets(#[case] failure: &str) {
    let fixture = Fixture::new();
    common::checked(fixture.secret("token", b"private", false));
    if matches!(failure, "no-metadata" | "no-store") {
        let path = if failure == "no-metadata" {
            ".over/crypt.json"
        } else {
            ".over/secrets"
        };
        fixture.git(&["rm", "-r", "--cached", path]);
        if failure == "no-metadata" {
            fixture.git(&["rm", "-r", "--cached", ".over/users"]);
        }
        fixture.git(&[
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-qm",
            "remove committed input",
        ]);
    }
    let bare = fixture.bare_clone();
    let repo = git2::Repository::open_bare(&bare).unwrap();
    match failure {
        "unborn" => repo.set_head("refs/heads/unborn").unwrap(),
        "dangling" => {
            // Reference APIs reject missing objects, so model a damaged detached HEAD directly.
            fs::write(bare.join("HEAD"), format!("{}\n", "1".repeat(40))).unwrap();
        }
        _ => (),
    }
    // Files beneath a bare administration directory must never supply missing committed state.
    fs::create_dir_all(bare.join(".over/secrets")).unwrap();
    fs::write(bare.join(".over/secrets/token.age"), b"not committed").unwrap();
    let before = inventory(fixture.temp.path());
    let output = fixture.bare_read(&bare, "token", &fixture.temp.path().join("alice.age"));
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    if failure == "no-metadata" {
        assert!(
            error.contains("require access metadata in the HEAD commit"),
            "{error}"
        );
    }
    assert!(!error.contains("requires a working tree"), "{error}");
    assert!(!error.contains("decrypt"), "{error}");
    if failure != "no-store" {
        let listing = fixture
            .command(&cargo_bin("over"))
            .arg("--home")
            .arg(&bare)
            .args(["user", "list", "--json"])
            .output()
            .unwrap();
        assert!(!listing.status.success());
        assert!(listing.stdout.is_empty());
    }
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

#[cfg(unix)]
#[rstest::rstest]
#[case(&[], "\x1b[B\x1b[B\n", true, "bob/recovery")]
#[case(&["--user", "alice"], "\x1b[B\n", true, "alice/recovery")]
#[case(&["--key", "recovery"], "\x1b[B\n", true, "bob/recovery")]
#[case(&["--user", "bob"], "", false, "bob/recovery")]
#[case(&["--user", "alice", "--key", "recovery"], "", false, "alice/recovery")]
#[case(&["--key", "default"], "", false, "alice/default")]
fn interactive_filters_choose_only_the_intended_bare_key(
    #[case] selectors: &[&str],
    #[case] choice: &str,
    #[case] menu: bool,
    #[case] selected: &str,
) {
    let fixture = Fixture::new();
    fixture.passphrase("alice", "recovery", "alice-password", false);
    fixture.passphrase("bob", "recovery", "bob-password", true);
    common::checked(fixture.secret("token", b"binary\0\xff\n\n", false));
    let bare = fixture.bare_clone();
    let mut steps = Vec::new();
    if menu {
        // Wait for the last visible row so navigation cannot race menu rendering.
        let last = if selectors == ["--user", "alice"] {
            "alice/recovery (Age passphrase)"
        } else {
            "bob/recovery (Age passphrase)"
        };
        steps.push((last, choice));
    }
    let identity_answer = format!("{}\n", fixture.temp.path().join("alice.age").display());
    if selected == "alice/default" {
        steps.push(("Age identity file", identity_answer.as_str()));
    } else {
        steps.push((
            "Age key passphrase for ",
            if selected.starts_with("bob/") {
                "bob-password\n"
            } else {
                "alice-password\n"
            },
        ));
    }
    let mut args = vec!["secret", "get", "token"];
    args.extend_from_slice(selectors);
    let before = inventory(fixture.temp.path());
    let public = common::checked(
        fixture
            .command(&cargo_bin("over"))
            .arg("--home")
            .arg(&bare)
            .args(["user", "key", "list", "bob", "--json"])
            .output()
            .unwrap(),
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&public.stdout).unwrap(),
        serde_json::json!({"users": [{"name": "bob", "keys": [{"name": "recovery", "kind": "passphrase", "recipient": null}]}]})
    );
    let output = common::checked(fixture.terminal(&bare, &args, &steps));
    assert_eq!(output.stdout, b"binary\0\xff\n\n");
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    let diagnostics = console::strip_ansi_codes(&diagnostics);
    assert_eq!(diagnostics.contains("Choose a repository key"), menu);
    if menu {
        assert!(diagnostics.contains("Choose a repository key (secret token)"));
    }
    if selected == "alice/default" {
        assert!(diagnostics.contains("Age identity file (secret token)"));
    } else {
        assert!(diagnostics.contains(&format!("Age key passphrase for {selected} (secret token)")));
    }
    if selected != "alice/default" {
        assert!(!diagnostics.contains("Age identity file"));
    }
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

#[cfg(unix)]
#[test]
fn committed_historical_reads_identify_the_secret_in_both_password_prompts() {
    let fixture = Fixture::empty();
    fixture.passphrase("alice", "recovery", "repository-password", true);
    let mut recipient = age::scrypt::Recipient::new("historical-password".into());
    recipient.set_work_factor(1);
    let mut ciphertext = Vec::new();
    let mut writer =
        age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            .unwrap()
            .wrap_output(&mut ciphertext)
            .unwrap();
    writer.write_all(b"historical\0\xff\n").unwrap();
    writer.finish().unwrap();
    fs::create_dir_all(fixture.root.join(".over/secrets")).unwrap();
    fs::write(fixture.root.join(".over/secrets/token.age"), ciphertext).unwrap();
    fixture.git(&["add", ".over/secrets/token.age"]);
    fixture.git(&["commit", "-qm", "historical secret"]);
    let bare = fixture.bare_clone();
    let before = inventory(fixture.temp.path());
    let output = common::checked(fixture.terminal(
        &bare,
        &["secret", "get", "token"],
        &[
            (
                "Age key passphrase for alice/recovery",
                "repository-password\n",
            ),
            ("Age passphrase", "historical-password\n"),
        ],
    ));
    assert_eq!(output.stdout, b"historical\0\xff\n");
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    let diagnostics = console::strip_ansi_codes(&diagnostics);
    assert!(diagnostics.contains("Age key passphrase for alice/recovery (secret token)"));
    assert!(diagnostics.contains("Age passphrase (secret token)"));
    assert!(!diagnostics.contains("repository-password"));
    assert!(!diagnostics.contains("historical-password"));
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

#[cfg(unix)]
#[rstest::rstest]
#[case("menu-cancel")]
#[case("credential-cancel")]
#[case("wrong-password")]
#[case("no-match")]
fn failed_interactive_selection_never_tries_another_bare_key(#[case] failure: &str) {
    let fixture = Fixture::empty();
    fixture.passphrase("alice", "recovery", "alice-password", true);
    fixture.passphrase("bob", "recovery", "bob-password", true);
    common::checked(fixture.secret("token", b"never-print-this", false));
    let bare = fixture.bare_clone();
    let mut args = vec!["secret", "get", "token"];
    let steps = match failure {
        "no-match" => {
            args.extend(["--user", "missing"]);
            vec![]
        }
        "menu-cancel" => vec![("bob/recovery (Age passphrase)", "\x1b")],
        _ => vec![
            ("bob/recovery (Age passphrase)", "\n"),
            (
                "Age key passphrase for ",
                if failure == "credential-cancel" {
                    "\x03"
                } else {
                    "bob-password\n"
                },
            ),
        ],
    };
    let before = inventory(fixture.temp.path());
    let output = fixture.terminal(&bare, &args, &steps);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(!diagnostics.contains("Trying passphrase key bob/recovery"));
    assert!(!diagnostics.contains("never-print-this"));
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

#[test]
fn a_locked_noninteractive_read_fails_closed_without_an_available_identity() {
    let fixture = Fixture::new();
    common::checked(fixture.secret("token", b"never-print-this", false));
    common::checked(fixture.over(&["lock"]));
    fs::remove_dir_all(fixture.root.join(".git/over-crypt")).unwrap();
    let before = inventory(fixture.temp.path());
    let failed = fixture.over(&["secret", "get", "token"]);
    assert!(!failed.status.success());
    assert!(failed.stdout.is_empty());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("identity"));
    let failed = fixture.over(&["secret", "get", "token", "--identity", "/missing/identity"]);
    assert!(!failed.status.success());
    assert!(failed.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&failed.stderr).contains("never-print-this"));
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

#[test]
fn native_reads_ignore_staged_and_unstaged_changes_and_use_the_local_key_first() {
    let fixture = Fixture::new();
    common::checked(fixture.secret("token", b"committed", false));
    common::checked(fixture.secret("second", b"also committed", false));
    fs::write(
        fixture.root.join(".over/secrets/token"),
        b"staged corruption",
    )
    .unwrap();
    fixture.git(&["add", ".over/secrets/token"]);
    fs::write(
        fixture.root.join(".over/secrets/token"),
        b"unstaged corruption",
    )
    .unwrap();
    fs::write(
        fixture.root.join(".over/crypt.json"),
        b"broken working-tree metadata",
    )
    .unwrap();
    let before = inventory(fixture.temp.path());
    let output = common::checked(fixture.over(&[
        "secret",
        "get",
        "token",
        "--identity",
        "/missing/identity",
    ]));
    assert_eq!(output.stdout, b"committed");
    let output = common::checked(fixture.over(&[
        "secret",
        "get",
        "token",
        "second",
        "--json",
        "--identity",
        "/missing/identity",
        "--user",
        "nonexistent",
        "--key",
        "nonexistent",
    ]));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        serde_json::json!({"token": "committed", "second": "also committed"})
    );
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

#[test]
fn invalid_committed_access_metadata_is_rejected_without_artifacts_or_plaintext() {
    let fixture = Fixture::new();
    common::checked(fixture.secret("token", b"never-print-this", false));
    common::checked(fixture.over(&["lock"]));
    fs::write(fixture.root.join(".over/crypt.json"), b"invalid").unwrap();
    fixture.commit_raw_blob(".over/crypt.json", b"invalid");
    let before = inventory(fixture.temp.path());
    let output = fixture.over(&["--debug", "secret", "get", "token"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("never-print-this"));
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

#[cfg(unix)]
#[test]
fn unsafe_local_keys_are_not_hidden_by_one_shot_acquisition() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    common::checked(fixture.secret("token", b"private", false));
    fs::set_permissions(
        fixture.root.join(".git/over-crypt/key"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let output = fixture.over(&[
        "secret",
        "get",
        "token",
        "--identity",
        fixture.temp.path().join("alice.age").to_str().unwrap(),
    ]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

#[cfg(unix)]
#[test]
fn interactive_identity_selection_keeps_prompts_off_binary_stdout() {
    let fixture = Fixture::new();
    common::checked(fixture.secret("token", b"binary\0\xff\n\n", false));
    common::checked(fixture.over(&["lock"]));
    fs::remove_dir_all(fixture.root.join(".git/over-crypt")).unwrap();
    // Tool-manager shims may initialize Python state; measure the command, not harness setup.
    common::checked(
        fixture
            .command(Path::new("python3"))
            .args(["-c", "pass"])
            .output()
            .unwrap(),
    );
    let before = inventory(fixture.temp.path());
    let steps = serde_json::json!([[
        "Age identity file",
        format!("{}\n", fixture.temp.path().join("alice.age").display())
    ]]);
    let output = common::checked(
        fixture
            .command(Path::new("python3"))
            .env("OVER_TEST_PTY_SPLIT_STDOUT", "1")
            .env_remove("NO_COLOR")
            .env("CLICOLOR_FORCE", "1")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/age-pty.py"
            ))
            .arg(steps.to_string())
            .arg(cargo_bin("over"))
            .args([
                "--home",
                fixture.root.to_str().unwrap(),
                "secret",
                "get",
                "token",
            ])
            .output()
            .unwrap(),
    );
    assert_eq!(output.stdout, b"binary\0\xff\n\n");
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(console::strip_ansi_codes(&diagnostics).contains("Age identity file (secret token)"));
    assert!(
        diagnostics.contains("\x1b[33mtoken\x1b["),
        "{diagnostics:?}"
    );
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

#[cfg(unix)]
#[test]
fn one_shot_reads_work_with_nonwritable_repository_identity_and_temporary_storage() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let fixture = Fixture::new();
    if fs::metadata(fixture.temp.path()).unwrap().uid() == 0 {
        eprintln!("permission enforcement requires an unprivileged runner");
        return;
    }
    common::checked(fixture.secret("token", b"read-only\0\xff", false));
    common::checked(fixture.over(&["lock"]));
    fs::remove_dir_all(fixture.root.join(".git/over-crypt")).unwrap();
    let before = inventory(fixture.temp.path());
    let permissions: Vec<_> = std::iter::once(fixture.temp.path().to_path_buf())
        .chain(before.keys().cloned())
        .map(|path| {
            let mode = fs::metadata(&path).unwrap().permissions();
            (path, mode)
        })
        .collect();
    for (path, mode) in &permissions {
        fs::set_permissions(path, fs::Permissions::from_mode(mode.mode() & !0o222)).unwrap();
    }
    let output = fixture
        .command(&cargo_bin("over"))
        .env("TMPDIR", fixture.temp.path())
        .args([
            "--home",
            fixture.root.to_str().unwrap(),
            "secret",
            "get",
            "token",
            "--identity",
            fixture.temp.path().join("alice.age").to_str().unwrap(),
        ])
        .output();
    // Restore permissions before asserting so failures do not prevent fixture cleanup.
    for (path, mode) in permissions {
        fs::set_permissions(path, mode).unwrap();
    }
    assert_eq!(common::checked(output.unwrap()).stdout, b"read-only\0\xff");
    assert_inventory_unchanged(fixture.temp.path(), &before);
}

#[test]
fn legacy_native_entries_migrate_only_when_rewritten_and_diff_as_values() {
    let fixture = Fixture::new();
    common::checked(fixture.secret("token", b"initial\n", false));
    let repo = git2::Repository::open(&fixture.root).unwrap();
    let key = over::crypt::access::local_key(&repo).unwrap();
    let json = br#"{"version":1,"name":"token","value":[111,108,100,10]}"#;
    let legacy = key.encrypt(json, 1).unwrap();
    fs::write(fixture.root.join(".over/secrets/token"), &legacy).unwrap();
    fixture.git(&["add", ".over/secrets/token"]);
    fixture.git(&["commit", "-qm", "legacy entry"]);
    let head = fixture.git(&["rev-parse", "HEAD"]);
    assert_eq!(fixture.value("token"), b"old\n");
    common::checked(fixture.secret("token", b"old\n", true));
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(
        fs::read(fixture.root.join(".over/secrets/token")).unwrap(),
        legacy
    );
    common::checked(fixture.secret("other", b"independent", false));
    assert_eq!(fixture.value("token"), b"old\n");
    assert_eq!(
        fs::read(fixture.root.join(".over/secrets/token")).unwrap(),
        legacy
    );
    common::checked(fixture.secret("token", b"new\n", true));
    let patch = fixture.git(&[
        "diff",
        "--ext-diff",
        "--no-relative",
        "HEAD^",
        "HEAD",
        "--",
        ".over/secrets/token",
    ]);
    assert!(String::from_utf8_lossy(&patch).contains("-old\n+new\n"));
    assert_eq!(
        fs::read(fixture.root.join(".over/secrets/token")).unwrap()[9],
        2
    );
    fs::write(fixture.root.join(".over/secrets/token"), legacy).unwrap();
    let attributes = fixture.root.join(".over/.gitattributes");
    let old_attributes = fs::read_to_string(&attributes)
        .unwrap()
        .replace("diff=over-secret", "diff=over");
    fs::write(attributes, old_attributes).unwrap();
    fixture.git(&["add", ".over/secrets/token", ".over/.gitattributes"]);
    fixture.git(&["commit", "-qm", "legacy format and driver"]);
    common::checked(fixture.over(&["key", "rotate"]));
    assert_eq!(fixture.value("token"), b"old\n");
    assert_eq!(
        fs::read(fixture.root.join(".over/secrets/token")).unwrap()[9],
        2
    );
    assert!(
        String::from_utf8_lossy(&fixture.git(&["check-attr", "diff", "--", ".over/secrets/token"]))
            .contains("over-secret")
    );
}

#[test]
fn binary_native_entries_round_trip_without_wrappers_and_reject_swapped_names() {
    let fixture = Fixture::new();
    fixture.git(&["config", "--unset", "diff.over-secret.command"]);
    let value: Vec<u8> = (0..=255).collect();
    common::checked(fixture.secret("token", &value, false));
    assert!(
        !fixture
            .git(&["config", "--get", "diff.over-secret.command"])
            .is_empty()
    );
    let bytes = fs::read(fixture.root.join(".over/secrets/token")).unwrap();
    assert_eq!(bytes[9], 2);
    assert_eq!(bytes.len(), value.len() + 42);
    assert_eq!(fixture.value("token"), value);
    fixture.git(&["add", ".over/secrets/token"]);
    assert!(fixture.git(&["status", "--porcelain"]).is_empty());
    fixture.git(&["config", "--unset", "filter.over.process"]);
    fixture.git(&["add", ".over/secrets/token"]);
    fixture.git(&["checkout-index", "--force", "--", ".over/secrets/token"]);
    assert_eq!(
        fs::read(fixture.root.join(".over/secrets/token")).unwrap(),
        bytes
    );
    common::checked(fixture.over(&["lock"]));
    common::checked(fixture.over(&["unlock"]));
    assert_eq!(fixture.value("token"), value);
    fixture.commit_raw_blob(".over/secrets/other", &bytes);
    let failed = fixture.over(&["secret", "get", "other"]);
    assert!(!failed.status.success());
    assert!(failed.stdout.is_empty());
}

#[test]
fn native_secret_diff_renames_authenticate_each_side_under_its_own_name() {
    let fixture = Fixture::new();
    common::checked(fixture.secret("old", b"same-value\n", false));
    common::checked(fixture.secret("new", b"same-value\n", false));
    let invoke = |new_file| {
        fixture.over(&[
            "crypt",
            "diff",
            "--",
            ".over/secrets/old",
            ".over/secrets/old",
            "unused",
            "100644",
            new_file,
            "unused",
            "100644",
            ".over/secrets/new",
            "rename",
        ])
    };
    let valid = common::checked(invoke(".over/secrets/new"));
    assert!(String::from_utf8_lossy(&valid.stdout).contains("rename to .over/secrets/new"));
    let swapped = invoke(".over/secrets/old");
    assert!(!swapped.status.success());
    assert!(swapped.stdout.is_empty());
    let relative = fixture.over(&[
        "crypt",
        "diff",
        "--",
        "secrets/old",
        ".over/secrets/old",
        "unused",
        "100644",
        ".over/secrets/new",
        "unused",
        "100644",
    ]);
    assert!(!relative.status.success());
    assert!(relative.stdout.is_empty());
    assert!(String::from_utf8_lossy(&relative.stderr).contains("--no-relative"));
}

#[test]
fn native_secret_git_diffs_authenticate_both_sides_before_displaying_values() {
    let fixture = Fixture::new();
    common::checked(fixture.secret("token", b"first-value\n", false));
    common::checked(fixture.secret("token", b"second-value\n", true));
    let patch = fixture.git(&[
        "diff",
        "--ext-diff",
        "--no-relative",
        "HEAD^",
        "HEAD",
        "--",
        ".over/secrets/token",
    ]);
    let patch = String::from_utf8(patch).unwrap();
    assert!(patch.contains("-first-value\n"), "{patch}");
    assert!(patch.contains("+second-value\n"), "{patch}");
    let staged = fixture.git(&[
        "diff",
        "--cached",
        "--ext-diff",
        "--no-relative",
        "HEAD^",
        "--",
        ".over/secrets/token",
    ]);
    assert!(String::from_utf8_lossy(&staged).contains("+second-value\n"));
    fixture.git(&["read-tree", "HEAD^"]);
    let working = fixture.git(&[
        "diff",
        "--ext-diff",
        "--no-relative",
        "--",
        ".over/secrets/token",
    ]);
    assert!(String::from_utf8_lossy(&working).contains("+second-value\n"));
    fixture.git(&["read-tree", "HEAD"]);
    assert!(
        !patch.contains("index "),
        "plaintext-derived object IDs must not be displayed"
    );
    let from_subdirectory = common::checked(
        fixture
            .command(Path::new("git"))
            .current_dir(fixture.root.join(".over"))
            .args([
                "diff",
                "--ext-diff",
                "--no-relative",
                "HEAD^",
                "HEAD",
                "--",
                "secrets/token",
            ])
            .output()
            .unwrap(),
    );
    assert!(String::from_utf8_lossy(&from_subdirectory.stdout).contains("+second-value\n"));
    common::checked(fixture.over(&["lock"]));
    let locked = fixture.git(&[
        "diff",
        "--ext-diff",
        "--no-relative",
        "HEAD^",
        "HEAD",
        "--",
        ".over/secrets/token",
    ]);
    assert!(String::from_utf8_lossy(&locked).contains("Binary files"));
    assert!(!String::from_utf8_lossy(&locked).contains("second-value"));
    common::checked(fixture.over(&["unlock"]));
    let mut corrupt = fs::read(fixture.root.join(".over/secrets/token")).unwrap();
    *corrupt.last_mut().unwrap() ^= 1;
    fs::write(fixture.root.join(".over/secrets/token"), corrupt).unwrap();
    // Use the plumbing helper directly: Git may reject the worktree through clean first.
    let old = fixture.temp.path().join("old");
    fs::write(&old, fixture.git(&["show", "HEAD:.over/secrets/token"])).unwrap();
    let failed = fixture.over(&[
        "crypt",
        "diff",
        "--",
        ".over/secrets/token",
        old.to_str().unwrap(),
        "unused",
        "100644",
        ".over/secrets/token",
        "unused",
        "100644",
    ]);
    assert!(!failed.status.success());
    assert!(failed.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&failed.stderr).contains("second-value"));
}

#[test]
fn access_and_secret_mutations_commit_only_their_independent_files() {
    let fixture = Fixture::new();
    assert!(!fixture.root.join(".over/crypt/access.json").exists());
    assert!(fixture.root.join(".over/users/alice/default").is_file());
    assert!(!fixture.root.join(".over/crypt").exists());
    assert_eq!(
        fs::read(fixture.root.join(".over/users/alice/user.json")).unwrap(),
        b"{\"version\":2}\n"
    );
    let header = fs::read(fixture.root.join(".over/crypt.json")).unwrap();
    let alice = fs::read(fixture.root.join(".over/users/alice/default")).unwrap();
    fs::write(fixture.root.join("unrelated"), b"staged work").unwrap();
    fixture.git(&["add", "unrelated"]);
    fixture.enroll("bob");
    assert_eq!(
        fixture.changed(),
        b".over/users/bob/default\n.over/users/bob/user.json\n"
    );
    assert_eq!(
        fs::read(fixture.root.join(".over/crypt.json")).unwrap(),
        header
    );
    assert_eq!(
        fs::read(fixture.root.join(".over/users/alice/default")).unwrap(),
        alice
    );
    common::checked(fixture.secret("A", b"first\0\xff", false));
    common::checked(fixture.secret("B", b"second", false));
    let other = fs::read(fixture.root.join(".over/secrets/B")).unwrap();
    common::checked(fixture.secret("A", b"updated\0\xff", true));
    assert_eq!(fixture.changed(), b".over/secrets/A\n");
    assert_eq!(fixture.value("A"), b"updated\0\xff");
    assert_eq!(
        fs::read(fixture.root.join(".over/secrets/B")).unwrap(),
        other
    );
    over::crypt::format::inspect(&other).unwrap();
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        b"unrelated\n"
    );
    common::checked(fixture.over(&["user", "key", "detach", "bob", "default", "--yes"]));
    assert!(fixture.root.join(".over/users/bob/user.json").is_file());
    common::checked(fixture.over(&["user", "delete", "bob", "--yes"]));
    assert_eq!(fixture.changed(), b".over/users/bob/user.json\n");
}

#[test]
fn independent_secret_changes_merge_without_rewriting_other_paths() {
    let fixture = Fixture::new();
    common::checked(fixture.secret("A", b"base A", false));
    common::checked(fixture.secret("B", b"base B", false));
    fixture.git(&["branch", "right"]);
    fixture.git(&["checkout", "-qb", "left"]);
    common::checked(fixture.secret("A", b"left A", true));
    fixture.git(&["checkout", "-q", "right"]);
    common::checked(fixture.secret("B", b"right B", true));
    fixture.git(&["merge", "--no-edit", "left"]);
    assert_eq!(fixture.value("A"), b"left A");
    assert_eq!(fixture.value("B"), b"right B");
}

#[test]
fn independent_user_enrollments_merge_without_changing_the_header() {
    let fixture = Fixture::new();
    let header = fs::read(fixture.root.join(".over/crypt.json")).unwrap();
    fixture.git(&["branch", "right"]);
    fixture.git(&["checkout", "-qb", "left"]);
    fixture.enroll("bob");
    fixture.git(&["checkout", "-q", "right"]);
    fixture.enroll("carol");
    fixture.git(&["merge", "--no-edit", "left"]);
    assert_eq!(
        fs::read(fixture.root.join(".over/crypt.json")).unwrap(),
        header
    );
    let registry =
        over::crypt::access::load(&git2::Repository::open(&fixture.root).unwrap()).unwrap();
    assert_eq!(registry.users.len(), 3);
}

#[test]
fn native_filter_errors_identify_the_operation_and_logical_path_without_diff_advice() {
    let fixture = Fixture::new();
    common::checked(fixture.secret("TOKEN", b"do-not-display-this-value", false));
    // Supply ciphertext directly: a malformed logical path must never bypass name binding.
    let mut child = fixture
        .command(&cargo_bin("over"))
        .args(["crypt", "filter", "clean", "--", "TOKEN"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&fs::read(fixture.root.join(".over/secrets/TOKEN")).unwrap())
        .unwrap();
    let failed = child.wait_with_output().unwrap();
    assert!(!failed.status.success());
    assert!(failed.stdout.is_empty());
    let error = String::from_utf8_lossy(&failed.stderr);
    assert!(
        error.contains("Git clean filter failed for TOKEN"),
        "{error}"
    );
    assert!(error.contains(".over/secrets/NAME"), "{error}");
    assert!(!error.contains("--no-relative"));
    assert!(!error.contains("do-not-display-this-value"));
}

#[rstest::rstest]
#[case(true, true)]
#[case(false, true)]
#[case(true, false)]
#[case(false, false)]
fn native_git_filters_accept_absolute_worktree_paths(
    #[case] process: bool,
    #[case] clean: bool,
    #[values(false, true)] linked: bool,
) {
    let mut fixture = Fixture::new();
    common::checked(fixture.secret("TOKEN", b"synthetic secret\0\xff", false));
    if linked {
        let root = fixture.temp.path().join("linked");
        fixture.git(&["worktree", "add", "-qb", "linked", root.to_str().unwrap()]);
        fixture.root = root;
    }
    if !process {
        fixture.git(&["config", "--unset", "filter.over.process"]);
    }
    let path = fixture.root.join(".over/secrets/TOKEN");
    let ciphertext = fs::read(&path).unwrap();
    let mut command = fixture.command(Path::new("git"));
    if clean {
        command
            .args(["hash-object", "--stdin", "--path"])
            .arg(&path);
    } else {
        command
            .args(["cat-file", "--filters", "--path"])
            .arg(&path)
            .arg("HEAD:.over/secrets/TOKEN");
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if clean {
        child.stdin.take().unwrap().write_all(&ciphertext).unwrap();
    }
    drop(child.stdin.take());
    let output = common::checked(child.wait_with_output().unwrap());
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = if clean {
        fixture.git(&["rev-parse", "HEAD:.over/secrets/TOKEN"])
    } else {
        ciphertext
    };
    assert_eq!(output.stdout, expected);
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn adding_a_secret_with_an_absolute_home_emits_no_filter_errors(#[case] outside: bool) {
    let fixture = Fixture::new();
    let mut command = fixture.command(&cargo_bin("over"));
    if outside {
        command.current_dir(fixture.temp.path());
    }
    let mut child = command
        .arg("--home")
        .arg(&fixture.root)
        .args(["secret", "add", "provisioning-key"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"synthetic secret")
        .unwrap();
    let output = common::checked(child.wait_with_output().unwrap());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!error.contains("filter failed"), "{error}");
    assert_eq!(fixture.value("provisioning-key"), b"synthetic secret");
    assert_eq!(
        fixture.git(&[
            "ls-tree",
            "--name-only",
            "HEAD",
            "--",
            ".over/secrets/provisioning-key"
        ]),
        b".over/secrets/provisioning-key\n"
    );
    let status = common::checked(
        fixture
            .command(Path::new("git"))
            .args(["status", "--porcelain"])
            .output()
            .unwrap(),
    );
    assert!(status.stdout.is_empty());
    assert!(
        status.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
}

#[test]
fn revocation_authenticates_native_paths_from_any_invocation_directory() {
    let fixture = Fixture::new();
    for name in ["ONE", "TWO", "THREE", "FOUR"] {
        common::checked(fixture.secret(name, name.as_bytes(), false));
    }
    fixture.git(&["config", "diff.relative", "true"]);
    for cwd in [
        fixture.root.clone(),
        fixture.root.join(".over"),
        fixture.temp.path().to_path_buf(),
    ] {
        fixture.enroll("bob");
        let output = common::checked(
            fixture
                .command(&cargo_bin("over"))
                .current_dir(cwd)
                .arg("--home")
                .arg(&fixture.root)
                .args(["user", "key", "revoke", "bob", "default", "--yes"])
                .output()
                .unwrap(),
        );
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("native secret"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        for name in ["ONE", "TWO", "THREE", "FOUR"] {
            assert_eq!(fixture.value(name), name.as_bytes());
        }
        common::checked(fixture.over(&["user", "delete", "bob", "--yes"]));
        fs::remove_file(fixture.temp.path().join("bob.age")).unwrap();
    }
}

#[test]
fn rotation_commits_ciphertext_and_preserves_unrelated_staging() {
    let fixture = Fixture::new();
    common::checked(fixture.secret("TOKEN", b"value\0\xff", false));
    let before = fs::read(fixture.root.join(".over/secrets/TOKEN")).unwrap();
    fs::write(fixture.root.join("unrelated"), b"pending").unwrap();
    fixture.git(&["add", "unrelated"]);
    common::checked(fixture.over(&["key", "rotate"]));
    let after = fs::read(fixture.root.join(".over/secrets/TOKEN")).unwrap();
    assert_ne!(before, after);
    assert_eq!(fixture.value("TOKEN"), b"value\0\xff");
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        b"unrelated\n"
    );
    common::checked(fixture.over(&["lock"]));
    assert_eq!(fixture.value("TOKEN"), b"value\0\xff");
    assert!(!fixture.over(&["secret", "list"]).status.success());
    common::checked(fixture.over(&[
        "unlock",
        "--identity",
        fixture.temp.path().join("alice.age").to_str().unwrap(),
    ]));
    assert_eq!(fixture.value("TOKEN"), b"value\0\xff");
    assert_eq!(
        fs::read(fixture.root.join(".over/secrets/TOKEN")).unwrap(),
        after
    );
}

#[test]
fn corrupting_another_entry_does_not_prevent_reading_a_valid_secret() {
    let fixture = Fixture::new();
    common::checked(fixture.secret("A", b"valid", false));
    common::checked(fixture.secret("B", b"other", false));
    fs::write(fixture.root.join(".over/secrets/B"), b"corrupt").unwrap();
    assert_eq!(fixture.value("B"), b"other");
    fixture.commit_raw_blob(".over/secrets/B", b"corrupt");
    assert_eq!(fixture.value("A"), b"valid");
    assert!(!fixture.over(&["secret", "get", "B"]).status.success());
}

#[test]
fn access_and_secret_migrations_are_triggered_independently() {
    let fixture = Fixture::new();
    let repo = git2::Repository::open(&fixture.root).unwrap();
    let registry = over::crypt::access::load(&repo).unwrap();
    let key = over::crypt::access::local_key(&repo).unwrap();
    fs::remove_dir_all(fixture.root.join(".over/users")).unwrap();
    fs::remove_file(fixture.root.join(".over/crypt.json")).unwrap();
    fs::create_dir_all(fixture.root.join(".over/crypt")).unwrap();
    fs::write(
        fixture.root.join(".over/crypt/access.json"),
        serde_json::to_vec_pretty(&registry).unwrap(),
    )
    .unwrap();
    let values = std::collections::BTreeMap::from([("TOKEN", b"legacy\0\xff".to_vec())]);
    fs::write(
        fixture.root.join(".over/secrets"),
        key.encrypt(&serde_json::to_vec(&(values, 1u32)).unwrap(), 1)
            .unwrap(),
    )
    .unwrap();
    fixture.git(&["add", "-A"]);
    fixture.git(&["commit", "-qm", "historical layouts"]);
    let before = fixture.git(&["rev-parse", "HEAD"]);
    assert_eq!(fixture.value("TOKEN"), b"legacy\0\xff");
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), before);
    common::checked(fixture.secret("OTHER", b"new", false));
    assert!(fixture.root.join(".over/crypt/access.json").is_file());
    assert!(fixture.root.join(".over/secrets/TOKEN").is_file());
    let secret = fs::read(fixture.root.join(".over/secrets/TOKEN")).unwrap();
    fixture.enroll("bob");
    assert!(!fixture.root.join(".over/crypt/access.json").exists());
    assert!(fixture.root.join(".over/users/bob/default").is_file());
    assert_eq!(
        fs::read(fixture.root.join(".over/secrets/TOKEN")).unwrap(),
        secret
    );
    assert_eq!(
        over::crypt::access::load(&repo).unwrap().users["alice"],
        registry.users["alice"]
    );
}

#[test]
fn failed_initial_signing_publishes_neither_access_nor_an_active_key() {
    let fixture = Fixture::empty();
    fixture.git(&["config", "commit.gpgSign", "true"]);
    fixture.git(&["config", "gpg.format", "openpgp"]);
    fixture.git(&["config", "gpg.program", "false"]);
    let output = fixture.over(&[
        "user",
        "add",
        "alice",
        "--identity-output",
        fixture.temp.path().join("alice.age").to_str().unwrap(),
        "--x25519",
    ]);
    assert!(!output.status.success());
    assert!(!fixture.root.join(".over/crypt.json").exists());
    assert!(!fixture.root.join(".git/over-crypt/key").exists());
    assert!(!fixture.root.join(".git/over-crypt/mutation.json").exists());
    assert!(
        git2::Repository::open(&fixture.root)
            .unwrap()
            .head()
            .is_err()
    );
    fixture.git(&["config", "commit.gpgSign", "false"]);
    fixture.enroll("bob");
}

#[cfg(unix)]
fn hook(fixture: &Fixture, name: &str, body: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    let path = fixture.root.join(".git/hooks").join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn first_enrollment_ref_failure_rolls_back_every_public_file_and_index() {
    let fixture = Fixture::empty();
    hook(
        &fixture,
        "reference-transaction",
        "if [ \"$1\" = prepared ]; then exit 1; fi",
    );
    let output = fixture.over(&[
        "user",
        "add",
        "alice",
        "--identity-output",
        fixture.temp.path().join("alice.age").to_str().unwrap(),
        "--x25519",
    ]);
    assert!(!output.status.success());
    assert!(!fixture.root.join(".over").exists());
    assert!(!fixture.root.join(".git/index").exists());
    assert!(!fixture.root.join(".git/over-crypt/key").exists());
    assert!(!fixture.root.join(".git/over-crypt/mutation.json").exists());
    assert!(!fixture.root.join(".git/over-crypt/mutation-key").exists());
}

#[cfg(unix)]
#[test]
fn a_git_failure_after_ref_publication_finalizes_the_key_without_a_duplicate_commit() {
    let fixture = Fixture::empty();
    hook(
        &fixture,
        "reference-transaction",
        "if [ \"$1\" = committed ]; then kill -KILL \"$PPID\"; fi",
    );
    fixture.enroll("alice");
    assert_eq!(fixture.git(&["rev-list", "--count", "HEAD"]), b"1\n");
    assert!(fixture.root.join(".git/over-crypt/key").is_file());
    assert!(!fixture.root.join(".git/over-crypt/mutation.json").exists());
}

#[cfg(unix)]
#[test]
fn rejected_aggregate_migration_restores_the_original_file_shape() {
    let fixture = Fixture::new();
    let repo = git2::Repository::open(&fixture.root).unwrap();
    let key = over::crypt::access::local_key(&repo).unwrap();
    let values = std::collections::BTreeMap::from([("TOKEN", b"legacy".to_vec())]);
    let original = key
        .encrypt(&serde_json::to_vec(&(values, 1u32)).unwrap(), 1)
        .unwrap();
    fs::write(fixture.root.join(".over/secrets"), &original).unwrap();
    fixture.git(&["add", ".over/secrets"]);
    fixture.git(&["commit", "-qm", "historical aggregate"]);
    let index = fs::read(fixture.root.join(".git/index")).unwrap();
    let head = fixture.git(&["rev-parse", "HEAD"]);
    hook(
        &fixture,
        "reference-transaction",
        "if [ \"$1\" = prepared ]; then exit 1; fi",
    );
    assert!(!fixture.secret("OTHER", b"new", false).status.success());
    assert_eq!(
        fs::read(fixture.root.join(".over/secrets")).unwrap(),
        original
    );
    assert_eq!(fs::read(fixture.root.join(".git/index")).unwrap(), index);
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert!(!fixture.root.join(".git/over-crypt/mutation.json").exists());
}

#[test]
fn rotation_commits_only_the_initiating_branch_and_stages_linked_transitions() {
    let fixture = Fixture::new();
    common::checked(fixture.secret("TOKEN", b"shared value", false));
    let sibling = fixture.temp.path().join("linked");
    fixture.git(&[
        "worktree",
        "add",
        "-qb",
        "linked",
        sibling.to_str().unwrap(),
    ]);
    let old = fixture.git(&["rev-parse", "linked"]);
    common::checked(fixture.over(&["key", "rotate"]));
    assert_eq!(fixture.git(&["rev-parse", "linked"]), old);
    let staged = common::checked(
        fixture
            .command(Path::new("git"))
            .arg("-C")
            .arg(&sibling)
            .args(["diff", "--cached", "--name-only"])
            .output()
            .unwrap(),
    )
    .stdout;
    assert!(String::from_utf8_lossy(&staged).contains(".over/secrets/TOKEN"));
    let output = fixture
        .command(&cargo_bin("over"))
        .args([
            "--home",
            sibling.to_str().unwrap(),
            "secret",
            "get",
            "TOKEN",
        ])
        .output()
        .unwrap();
    assert_eq!(common::checked(output).stdout, b"shared value");
}

#[test]
fn staged_protected_edits_block_rotation_without_committing_them() {
    let fixture = Fixture::new();
    fs::write(fixture.root.join("protected"), b"original").unwrap();
    common::checked(fixture.over(&["crypt", "add", "protected"]));
    fixture.git(&["commit", "-qm", "protected file"]);
    fs::write(fixture.root.join("protected"), b"pending edit").unwrap();
    fixture.git(&["add", "protected"]);
    let head = fixture.git(&["rev-parse", "HEAD"]);
    let staged = fs::read(fixture.root.join(".git/index")).unwrap();
    assert!(!fixture.over(&["key", "rotate"]).status.success());
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(fixture.root.join(".git/index")).unwrap(), staged);
    assert_eq!(
        fs::read(fixture.root.join("protected")).unwrap(),
        b"pending edit"
    );
}

#[cfg(target_os = "linux")]
#[rstest::rstest]
#[case(false)]
#[case(true)]
fn interrupted_published_enrollment_or_rotation_finalizes_the_pending_key(#[case] rotating: bool) {
    let fixture = Fixture::empty();
    if rotating {
        fixture.enroll("alice");
        common::checked(fixture.secret("TOKEN", b"retained", false));
    }
    // Kill only this fixture's Over parent after Git has made HEAD authoritative.
    hook(
        &fixture,
        "reference-transaction",
        "if [ \"$1\" = committed ]; then set -- $(ps -o ppid= -p \"$PPID\"); kill -KILL \"$1\"; fi",
    );
    let output = if rotating {
        fixture.over(&["key", "rotate"])
    } else {
        fixture.over(&[
            "user",
            "add",
            "alice",
            "--identity-output",
            fixture.temp.path().join("alice.age").to_str().unwrap(),
            "--x25519",
        ])
    };
    assert!(!output.status.success());
    assert!(fixture.root.join(".git/over-crypt/mutation.json").is_file());
    fs::remove_file(fixture.root.join(".git/hooks/reference-transaction")).unwrap();
    common::checked(fixture.over(&["crypt", "recover"]));
    over::crypt::access::local_key(&git2::Repository::open(&fixture.root).unwrap()).unwrap();
    assert!(!fixture.root.join(".git/over-crypt/mutation.json").exists());
    assert!(!fixture.root.join(".git/over-crypt/mutation-key").exists());
    if rotating {
        assert_eq!(fixture.value("TOKEN"), b"retained");
    } else {
        assert_eq!(fixture.git(&["rev-list", "--count", "HEAD"]), b"1\n");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn recovery_preserves_unknown_children_added_after_an_interrupted_split() {
    let fixture = Fixture::new();
    let repo = git2::Repository::open(&fixture.root).unwrap();
    let key = over::crypt::access::local_key(&repo).unwrap();
    let map = std::collections::BTreeMap::from([("TOKEN", b"old".to_vec())]);
    let original = key
        .encrypt(&serde_json::to_vec(&(map, 1u32)).unwrap(), 1)
        .unwrap();
    fs::write(fixture.root.join(".over/secrets"), &original).unwrap();
    fixture.git(&["add", ".over/secrets"]);
    fixture.git(&["commit", "-qm", "aggregate"]);
    hook(
        &fixture,
        "reference-transaction",
        "if [ \"$1\" = prepared ]; then set -- $(ps -o ppid= -p \"$PPID\"); kill -KILL \"$1\"; exit 1; fi",
    );
    assert!(!fixture.secret("OTHER", b"new", false).status.success());
    fs::remove_file(fixture.root.join(".git/hooks/reference-transaction")).unwrap();
    fs::write(
        fixture.root.join(".over/secrets/independent"),
        b"preserve this edit",
    )
    .unwrap();
    assert!(!fixture.over(&["crypt", "recover"]).status.success());
    assert_eq!(
        fs::read(fixture.root.join(".over/secrets/independent")).unwrap(),
        b"preserve this edit"
    );
    fs::remove_file(fixture.root.join(".over/secrets/independent")).unwrap();
    common::checked(fixture.over(&["crypt", "recover"]));
    assert_eq!(
        fs::read(fixture.root.join(".over/secrets")).unwrap(),
        original
    );
}

#[test]
fn access_templates_change_messages_without_committing_the_descriptor() {
    let fixture = Fixture::new();
    fs::write(
        fixture.root.join("over.toml"),
        "[crypt.commit_messages]\nuser_add = 'chore: granted {{ user }} {{ count }} key'\n",
    )
    .unwrap();
    fixture.enroll("bob");
    assert_eq!(
        fixture.git(&["log", "-1", "--format=%s"]),
        b"chore: granted bob 1 key\n"
    );
    assert!(!String::from_utf8_lossy(&fixture.changed()).contains("over.toml"));
    let head = fixture.git(&["rev-parse", "HEAD"]);
    fs::write(
        fixture.root.join("over.toml"),
        "crypt.commit_messages.user_add = '{{ unavailable }}'\n",
    )
    .unwrap();
    let output = fixture.over(&[
        "user",
        "add",
        "carol",
        "--identity-output",
        fixture.temp.path().join("carol.age").to_str().unwrap(),
        "--x25519",
    ]);
    assert!(!output.status.success());
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert!(!fixture.root.join(".over/users/carol/user.json").exists());
}

#[test]
fn independent_keys_for_one_user_merge_and_preserve_existing_record_bytes() {
    let fixture = Fixture::new();
    let marker = b"\n{\"version\":2,\"note\":\"preserve formatting\"}\n";
    fs::write(fixture.root.join(".over/users/alice/user.json"), marker).unwrap();
    let header_path = fixture.root.join(".over/crypt.json");
    let mut header: serde_json::Value =
        serde_json::from_slice(&fs::read(&header_path).unwrap()).unwrap();
    header["note"] = serde_json::json!("preserve additive fields");
    let header = serde_json::to_vec(&header).unwrap();
    fs::write(header_path, &header).unwrap();
    fixture.git(&["add", ".over/crypt.json", ".over/users"]);
    fixture.git(&["commit", "-qm", "custom metadata formatting"]);
    fixture.git(&["branch", "right"]);
    fixture.git(&["checkout", "-qb", "left"]);
    let left = age::x25519::Identity::generate().to_public().to_string();
    common::checked(fixture.over(&[
        "user",
        "key",
        "add",
        "alice",
        "laptop",
        "--recipient",
        &left,
    ]));
    assert_eq!(fixture.changed(), b".over/users/alice/laptop\n");
    fixture.git(&["checkout", "-q", "right"]);
    let right = age::x25519::Identity::generate().to_public().to_string();
    common::checked(fixture.over(&[
        "user",
        "key",
        "add",
        "alice",
        "--name",
        "recovery",
        "--recipient",
        &right,
    ]));
    fixture.git(&["merge", "--no-edit", "left"]);
    assert_eq!(
        fs::read(fixture.root.join(".over/users/alice/user.json")).unwrap(),
        marker
    );
    assert_eq!(
        fs::read(fixture.root.join(".over/crypt.json")).unwrap(),
        header
    );
    assert_eq!(
        over::crypt::access::load(&git2::Repository::open(&fixture.root).unwrap())
            .unwrap()
            .users["alice"]
            .len(),
        3
    );
}

#[test]
fn rotating_an_unlocked_ordinary_file_keeps_plaintext_out_of_git_objects() {
    let fixture = Fixture::new();
    let plaintext = b"ordinary plaintext rotation sentinel";
    fs::write(fixture.root.join("protected"), plaintext).unwrap();
    common::checked(fixture.over(&["crypt", "add", "protected"]));
    fixture.git(&["commit", "-qm", "protected file"]);
    let before = fixture.git(&["show", "HEAD:protected"]);
    common::checked(fixture.over(&["key", "rotate"]));
    assert_eq!(fs::read(fixture.root.join("protected")).unwrap(), plaintext);
    assert_ne!(fixture.git(&["show", "HEAD:protected"]), before);
    let status = fixture.git(&["status", "--porcelain"]);
    assert!(status.is_empty(), "{}", String::from_utf8_lossy(&status));
    let repo = git2::Repository::open(&fixture.root).unwrap();
    assert!(
        repo.find_blob(git2::Oid::hash_object(git2::ObjectType::Blob, plaintext).unwrap())
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn initial_enrollment_honors_real_ssh_commit_signing() {
    let fixture = Fixture::empty();
    enable_ssh_signing(&fixture);
    fixture.enroll("alice");
    fixture.git(&["verify-commit", "HEAD"]);
    over::crypt::access::local_key(&git2::Repository::open(&fixture.root).unwrap()).unwrap();
}

#[cfg(unix)]
fn enable_ssh_signing(fixture: &Fixture) {
    let key = fixture.temp.path().join("signing-key");
    common::checked(
        Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&key)
            .output()
            .unwrap(),
    );
    let allowed = fixture.temp.path().join("allowed-signers");
    fs::write(
        &allowed,
        format!(
            "split@example.invalid {}",
            fs::read_to_string(key.with_extension("pub")).unwrap()
        ),
    )
    .unwrap();
    fixture.git(&["config", "commit.gpgSign", "true"]);
    fixture.git(&["config", "gpg.format", "ssh"]);
    fixture.git(&["config", "user.signingKey", key.to_str().unwrap()]);
    fixture.git(&[
        "config",
        "gpg.ssh.allowedSignersFile",
        allowed.to_str().unwrap(),
    ]);
}

#[cfg(unix)]
#[rstest::rstest]
#[case(false)]
#[case(true)]
fn secret_add_tolerates_refreshes_but_preserves_concurrent_staging(#[case] stage_change: bool) {
    use std::os::unix::fs::PermissionsExt as _;

    let fixture = Fixture::new();
    enable_ssh_signing(&fixture);
    fs::write(fixture.root.join("unrelated"), b"staged work").unwrap();
    fixture.git(&["add", "unrelated"]);
    let head = fixture.git(&["rev-parse", "HEAD"]);
    let before = fs::read(fixture.root.join(".git/index")).unwrap();
    let hook = fixture.root.join(".git/hooks/pre-commit");
    let body = if stage_change {
        "printf concurrent > unrelated\nunset GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES\nGIT_INDEX_FILE=\"$real/index\" git add unrelated"
    } else {
        // An old mtime guarantees Git rewrites the stat cache on its next refresh.
        "touch -m -t 200001010000 unrelated\nGIT_INDEX_FILE=\"$real/index\" git update-index --refresh"
    };
    fs::write(
        &hook,
        format!("#!/bin/sh\nset -eu\nreal=$(git rev-parse --absolute-git-dir)\nprintf 'run\\n' >> \"$real/hook-runs\"\n{body}\n"),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let output = fixture.secret("install-password", b"dummy password", false);
    assert_eq!(
        fs::read(fixture.root.join(".git/hook-runs")).unwrap(),
        b"run\n"
    );
    assert_ne!(fs::read(fixture.root.join(".git/index")).unwrap(), before);
    if stage_change {
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("index changed"));
        assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
        assert!(!fixture.root.join(".over/secrets/install-password").exists());
        assert_eq!(fixture.git(&["show", ":unrelated"]), b"concurrent");
        assert!(!fixture.root.join(".git/index.lock").exists());
        fs::remove_file(hook).unwrap();
        common::checked(fixture.secret("install-password", b"dummy password", false));
    } else {
        common::checked(output);
        assert_eq!(fixture.git(&["show", ":unrelated"]), b"staged work");
    }
    assert_eq!(fixture.git(&["rev-parse", "HEAD^"]), head);
    assert_eq!(fixture.value("install-password"), b"dummy password");
    fixture.git(&["verify-commit", "HEAD"]);
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        b"unrelated\n"
    );
}

fn use_nested_layout(fixture: &Fixture) {
    fs::create_dir_all(fixture.root.join(".over/crypt")).unwrap();
    fs::rename(
        fixture.root.join(".over/crypt.json"),
        fixture.root.join(".over/crypt/repository.json"),
    )
    .unwrap();
    fs::rename(
        fixture.root.join(".over/users"),
        fixture.root.join(".over/crypt/users"),
    )
    .unwrap();
    for user in fs::read_dir(fixture.root.join(".over/crypt/users")).unwrap() {
        let user = user.unwrap().path();
        fs::rename(user.join("user.json"), user.join(".user")).unwrap();
    }
    let attributes = fixture.root.join(".over/.gitattributes");
    let previous = fs::read_to_string(&attributes)
        .unwrap()
        .replace("crypt.json -filter !diff -text\n", "")
        .replace("users/** -filter !diff -text\n", "");
    fs::write(
        attributes,
        format!("{previous}# preserve this policy comment\n"),
    )
    .unwrap();
    fixture.git(&["add", "-A", ".over"]);
    fixture.git(&["commit", "-qm", "previous split layout"]);
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn nested_split_metadata_is_read_without_migration_then_moved_in_one_commit(
    #[case] explicit: bool,
) {
    let fixture = Fixture::new();
    fixture.enroll("empty");
    common::checked(fixture.over(&["user", "key", "detach", "empty", "default", "--yes"]));
    common::checked(fixture.secret("TOKEN", b"preserve ciphertext", false));
    use_nested_layout(&fixture);
    let header = fs::read(fixture.root.join(".over/crypt/repository.json")).unwrap();
    let marker = fs::read(fixture.root.join(".over/crypt/users/alice/.user")).unwrap();
    let key = fs::read(fixture.root.join(".over/crypt/users/alice/default")).unwrap();
    let secret = fs::read(fixture.root.join(".over/secrets/TOKEN")).unwrap();
    let attributes = fs::read(fixture.root.join(".over/.gitattributes")).unwrap();
    let head = fixture.git(&["rev-parse", "HEAD"]);
    common::checked(fixture.over(&["user", "list"]));
    common::checked(fixture.over(&["lock"]));
    common::checked(fixture.over(&[
        "unlock",
        "--identity",
        fixture.temp.path().join("alice.age").to_str().unwrap(),
    ]));
    assert_eq!(fixture.value("TOKEN"), b"preserve ciphertext");
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert!(!fixture.root.join(".over/crypt.json").exists());
    over::crypt::detect::inspect(&git2::Repository::open(&fixture.root).unwrap())
        .unwrap()
        .validate_checkout()
        .unwrap();
    fs::write(fixture.root.join("unrelated"), b"pending work").unwrap();
    fixture.git(&["add", "unrelated"]);
    let count = fixture.git(&["rev-list", "--count", "HEAD"]);
    if explicit {
        common::checked(fixture.over(&["crypt", "migrate"]));
    } else {
        fixture.enroll("bob");
    }
    let after_count = fixture.git(&["rev-list", "--count", "HEAD"]);
    assert_eq!(
        String::from_utf8(after_count)
            .unwrap()
            .trim()
            .parse::<usize>()
            .unwrap(),
        String::from_utf8(count)
            .unwrap()
            .trim()
            .parse::<usize>()
            .unwrap()
            + 1
    );
    assert_eq!(
        fs::read(fixture.root.join(".over/crypt.json")).unwrap(),
        header
    );
    assert_eq!(
        fs::read(fixture.root.join(".over/users/alice/user.json")).unwrap(),
        marker
    );
    assert_eq!(
        fs::read(fixture.root.join(".over/users/alice/default")).unwrap(),
        key
    );
    assert!(fixture.root.join(".over/users/empty/user.json").is_file());
    assert!(!fixture.root.join(".over/crypt/repository.json").exists());
    assert!(!fixture.root.join(".over/crypt/users/alice/.user").exists());
    assert_eq!(
        fs::read(fixture.root.join(".over/secrets/TOKEN")).unwrap(),
        secret
    );
    assert!(
        fs::read(fixture.root.join(".over/.gitattributes"))
            .unwrap()
            .starts_with(&attributes)
    );
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        b"unrelated\n"
    );
    let registry =
        over::crypt::access::load(&git2::Repository::open(&fixture.root).unwrap()).unwrap();
    assert!(registry.users["empty"].is_empty());
}

#[rstest::rstest]
#[case(false)]
#[case(true)]
fn initial_linked_checkout_reads_all_access_records_before_users_are_materialized(
    #[case] process: bool,
) {
    let fixture = Fixture::new();
    fs::write(fixture.root.join(".env"), b"early protected checkout").unwrap();
    common::checked(fixture.over(&["crypt", "add", ".env"]));
    fixture.git(&["commit", "-qm", "protected before bootstrap paths"]);
    common::checked(fixture.secret("TOKEN", b"late native entry", false));
    if !process {
        fixture.git(&["config", "--unset", "filter.over.process"]);
    }
    let sibling = fixture.temp.path().join("first-checkout");
    fixture.git(&[
        "worktree",
        "add",
        "-qb",
        "first-checkout",
        sibling.to_str().unwrap(),
    ]);
    assert_eq!(
        fs::read(sibling.join(".env")).unwrap(),
        b"early protected checkout"
    );
    assert!(sibling.join(".over/users/alice/user.json").is_file());
    over::crypt::format::inspect(&fs::read(sibling.join(".over/secrets/TOKEN")).unwrap()).unwrap();
}

#[test]
fn mixed_flat_and_nested_headers_cannot_hide_access_records() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.root.join(".over/crypt")).unwrap();
    fs::copy(
        fixture.root.join(".over/crypt.json"),
        fixture.root.join(".over/crypt/repository.json"),
    )
    .unwrap();
    let head = fixture.git(&["rev-parse", "HEAD"]);
    assert!(!fixture.over(&["user", "list"]).status.success());
    let output = fixture.over(&["user", "delete", "alice", "--yes"]);
    assert!(!output.status.success());
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    fixture.git(&["add", ".over/crypt/repository.json"]);
    fixture.git(&["commit", "-qm", "conflicting layouts"]);
    let detection =
        over::crypt::detect::inspect(&git2::Repository::open(&fixture.root).unwrap()).unwrap();
    assert_eq!(detection.metadata, over::crypt::detect::Metadata::Malformed);
    assert!(detection.validate_checkout().is_err());
}

#[cfg(unix)]
#[test]
fn rejected_layout_migration_restores_nested_metadata_and_attributes() {
    let fixture = Fixture::new();
    use_nested_layout(&fixture);
    let header = fs::read(fixture.root.join(".over/crypt/repository.json")).unwrap();
    let key = fs::read(fixture.root.join(".over/crypt/users/alice/default")).unwrap();
    let attributes = fs::read(fixture.root.join(".over/.gitattributes")).unwrap();
    let index = fs::read(fixture.root.join(".git/index")).unwrap();
    let head = fixture.git(&["rev-parse", "HEAD"]);
    hook(
        &fixture,
        "reference-transaction",
        "if [ \"$1\" = prepared ]; then exit 1; fi",
    );
    assert!(!fixture.over(&["crypt", "migrate"]).status.success());
    assert_eq!(
        fs::read(fixture.root.join(".over/crypt/repository.json")).unwrap(),
        header
    );
    assert_eq!(
        fs::read(fixture.root.join(".over/crypt/users/alice/default")).unwrap(),
        key
    );
    assert_eq!(
        fs::read(fixture.root.join(".over/.gitattributes")).unwrap(),
        attributes
    );
    assert_eq!(fs::read(fixture.root.join(".git/index")).unwrap(), index);
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert!(!fixture.root.join(".over/crypt.json").exists());
    assert!(!fixture.root.join(".over/users/alice/user.json").exists());
}

#[test]
fn rotation_compares_logical_access_across_flat_and_nested_worktrees() {
    let fixture = Fixture::new();
    common::checked(fixture.secret("TOKEN", b"same logical access", false));
    let sibling = fixture.temp.path().join("flat-sibling");
    fixture.git(&[
        "worktree",
        "add",
        "-qb",
        "flat-sibling",
        sibling.to_str().unwrap(),
    ]);
    let sibling_head = fixture.git(&["rev-parse", "flat-sibling"]);
    use_nested_layout(&fixture);
    common::checked(fixture.over(&["key", "rotate"]));
    assert!(fixture.root.join(".over/crypt.json").is_file());
    assert!(!fixture.root.join(".over/crypt/repository.json").exists());
    assert_eq!(fixture.value("TOKEN"), b"same logical access");
    assert_eq!(fixture.git(&["rev-parse", "flat-sibling"]), sibling_head);
    let sibling_registry =
        over::crypt::access::load(&git2::Repository::open(&sibling).unwrap()).unwrap();
    assert_eq!(
        sibling_registry,
        over::crypt::access::load(&git2::Repository::open(&fixture.root).unwrap()).unwrap()
    );
}

#[test]
fn migration_upgrades_bootstrap_exclusions_under_a_broad_encryption_rule() {
    let fixture = Fixture::new();
    use_nested_layout(&fixture);
    fs::write(
        fixture.root.join(".gitattributes"),
        "** filter=over diff=over -text\n.gitattributes -filter !diff\n",
    )
    .unwrap();
    fixture.git(&["add", ".gitattributes"]);
    fixture.git(&["commit", "-qm", "broad encryption policy"]);
    common::checked(fixture.over(&["crypt", "migrate"]));
    for path in [
        ".over/crypt.json",
        ".over/users/alice/user.json",
        ".over/users/alice/default",
    ] {
        assert_eq!(
            fixture.git(&["check-attr", "filter", "--", path]),
            format!("{path}: filter: unset\n").as_bytes()
        );
    }
    over::crypt::detect::inspect(&git2::Repository::open(&fixture.root).unwrap())
        .unwrap()
        .validate_checkout()
        .unwrap();
}

#[test]
fn flattened_bootstrap_files_cannot_be_selected_for_encryption() {
    let fixture = Fixture::new();
    let index = fs::read(fixture.root.join(".git/index")).unwrap();
    for path in [
        ".over/crypt.json",
        ".over/users/alice/user.json",
        ".over/users/alice/default",
    ] {
        assert!(!fixture.over(&["crypt", "add", path]).status.success());
        assert_eq!(fs::read(fixture.root.join(".git/index")).unwrap(), index);
    }
    fs::write(
        fixture.root.join(".git/info/attributes"),
        ".over/crypt.json filter=over diff=over\n.over/users/** filter=over diff=over\n",
    )
    .unwrap();
    let findings = common::checked(fixture.over(&["crypt", "list"]));
    assert!(String::from_utf8_lossy(&findings.stdout).contains("bootstrap metadata"));
}

#[test]
fn clean_crlf_attributes_allow_secret_creation_and_rotation() {
    let fixture = Fixture::new();
    fixture.git(&["config", "core.autocrlf", "true"]);
    let path = fixture.root.join(".over/.gitattributes");
    let attributes = fs::read_to_string(&path).unwrap().replace('\n', "\r\n");
    fs::write(&path, attributes).unwrap();
    assert!(fixture.git(&["status", "--porcelain"]).is_empty());
    common::checked(fixture.secret("TOKEN", b"line endings are not edits", false));
    assert!(fixture.git(&["status", "--porcelain"]).is_empty());
    common::checked(fixture.over(&["key", "rotate"]));
    assert_eq!(fixture.value("TOKEN"), b"line endings are not edits");
    assert!(fixture.git(&["status", "--porcelain"]).is_empty());
    let attributes = fs::read(&path).unwrap();
    assert!(attributes.windows(2).any(|bytes| bytes == b"\r\n"));
    assert!(
        !fixture
            .git(&["show", "HEAD:.over/.gitattributes"])
            .contains(&b'\r')
    );
}

#[cfg(target_os = "linux")]
#[test]
fn unlock_cannot_install_a_key_for_an_unpublished_enrollment() {
    let fixture = Fixture::empty();
    hook(
        &fixture,
        "reference-transaction",
        "if [ \"$1\" = prepared ]; then set -- $(ps -o ppid= -p \"$PPID\"); kill -KILL \"$1\"; exit 1; fi",
    );
    let identity = fixture.temp.path().join("alice.age");
    assert!(
        !fixture
            .over(&[
                "user",
                "add",
                "alice",
                "--identity-output",
                identity.to_str().unwrap(),
                "--x25519"
            ])
            .status
            .success()
    );
    assert!(fixture.root.join(".git/over-crypt/mutation.json").is_file());
    assert!(!fixture.root.join(".git/over-crypt/key").exists());
    fs::remove_file(fixture.root.join(".git/hooks/reference-transaction")).unwrap();
    let unlock = fixture.over(&["unlock", "--identity", identity.to_str().unwrap()]);
    assert!(!unlock.status.success());
    assert!(String::from_utf8_lossy(&unlock.stderr).contains("recover"));
    assert!(!fixture.root.join(".git/over-crypt/key").exists());
    common::checked(fixture.over(&["crypt", "recover"]));
    assert!(!fixture.root.join(".over/crypt.json").exists());
    assert!(!fixture.root.join(".git/over-crypt/key").exists());
    fixture.enroll("bob");
}

#[rstest::rstest]
#[case(".over/secrets", false)]
#[case(".over/secrets", true)]
#[case(".over/secrets.yaml", false)]
#[case(".over/secrets.yaml", true)]
fn aggregate_case_collisions_fail_before_changing_the_store_index_or_head(
    #[case] path: &str,
    #[case] incoming_collision: bool,
) {
    let fixture = Fixture::new();
    let repo = git2::Repository::open(&fixture.root).unwrap();
    let key = over::crypt::access::local_key(&repo).unwrap();
    let mut values = std::collections::BTreeMap::from([("TOKEN", b"original".to_vec())]);
    if !incoming_collision {
        values.insert("token", b"another original".to_vec());
    }
    let original = key
        .encrypt(&serde_json::to_vec(&(values, 1u32)).unwrap(), 1)
        .unwrap();
    fs::write(fixture.root.join(path), &original).unwrap();
    fixture.git(&["add", path]);
    fixture.git(&["commit", "-qm", "historical aggregate"]);
    let head = fixture.git(&["rev-parse", "HEAD"]);
    let index = fs::read(fixture.root.join(".git/index")).unwrap();
    let output = if incoming_collision {
        fixture.secret("token", b"new value", false)
    } else {
        fixture.over(&["crypt", "migrate"])
    };
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("case-colliding secret names"));
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(fixture.root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(fixture.root.join(path)).unwrap(), original);
    assert_eq!(fixture.value("TOKEN"), b"original");
    if !incoming_collision {
        assert_eq!(fixture.value("token"), b"another original");
    }
}

#[cfg(unix)]
#[test]
fn access_mutations_preserve_unrelated_non_utf8_git_names_and_staging() {
    use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
    let fixture = Fixture::new();
    let names = [
        PathBuf::from(std::ffi::OsString::from_vec(b"notes-\xff".to_vec())),
        PathBuf::from(std::ffi::OsString::from_vec(b"archive-\xfe".to_vec())).join("readme"),
        PathBuf::from(".over").join(std::ffi::OsString::from_vec(b"cache-\xfd".to_vec())),
    ];
    let repo = git2::Repository::open(&fixture.root).unwrap();
    let mut index = repo.index().unwrap();
    let blob = repo.blob(b"unrelated original bytes").unwrap();
    for path in &names {
        #[cfg(target_os = "linux")]
        {
            fs::create_dir_all(fixture.root.join(path).parent().unwrap()).unwrap();
            fs::write(fixture.root.join(path), b"unrelated original bytes").unwrap();
        }
        // APFS cannot materialize invalid UTF-8 filenames, but Git objects and
        // index entries can contain them and must survive unrelated mutations.
        let mut entry = index.get_path(Path::new(".over/crypt.json"), 0).unwrap();
        entry.path = path.as_os_str().as_bytes().to_vec();
        entry.id = blob;
        entry.file_size = 0;
        index.add(&entry).unwrap();
    }
    index.write().unwrap();
    drop(index);
    fixture.git(&["commit", "-qm", "unrelated raw filenames"]);
    let before = repo.head().unwrap().peel_to_tree().unwrap();
    let blobs: Vec<_> = names
        .iter()
        .map(|path| before.get_path(path).unwrap().id())
        .collect();
    fs::write(fixture.root.join("pending"), b"leave staged").unwrap();
    fixture.git(&["add", "pending"]);
    fixture.enroll("bob");
    common::checked(fixture.over(&["user", "key", "detach", "bob", "default", "--yes"]));
    common::checked(fixture.secret("TOKEN", b"independent secret", false));
    let after = repo.head().unwrap().peel_to_tree().unwrap();
    for (path, blob) in names.iter().zip(blobs) {
        assert_eq!(after.get_path(path).unwrap().id(), blob);
        assert_eq!(repo.index().unwrap().get_path(path, 0).unwrap().id, blob);
        #[cfg(target_os = "linux")]
        assert_eq!(
            fs::read(fixture.root.join(path)).unwrap(),
            b"unrelated original bytes"
        );
    }
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        b"pending\n"
    );
}
