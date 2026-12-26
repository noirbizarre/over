//! Git protocol plumbing never prints presentation output or prompts.
//! Owned packet/input/output buffers are wiped, including retired growth allocations.
//! Age envelope internals are library-owned and outside this buffer guarantee.

use std::io::{Read, Write};
use std::path::{Component, Path};

use anyhow::{Context as _, Result, bail, ensure};
use zeroize::Zeroizing;

use super::buffer::reserve_secret;
use super::{access, format};

pub fn transform_path(
    repo: &git2::Repository,
    clean: bool,
    input: &[u8],
    path: Option<&std::path::Path>,
) -> Result<Zeroizing<Vec<u8>>> {
    transform_with_registry(repo, clean, input, None, path)
}

fn transform_for_git(
    repo: &git2::Repository,
    clean: bool,
    input: &[u8],
    path: Option<&std::path::Path>,
) -> Result<Zeroizing<Vec<u8>>> {
    // Clean must never acquire the bootstrap exception to worktree metadata validation.
    let registry = if clean {
        None
    } else {
        match super::bootstrap::environment_registry(repo)? {
            Some(registry) => Some(registry),
            None => super::bootstrap::initial_checkout_registry(repo)?,
        }
    };
    let result = (|| {
        let logical = path.map(|path| git_logical_path(repo, path)).transpose()?;
        transform_with_registry(repo, clean, input, registry.as_ref(), logical)
    })();
    result.with_context(|| {
        let operation = if clean { "clean" } else { "smudge" };
        match path {
            Some(path) => format!("Git {operation} filter failed for {}", path.display()),
            None => format!("Git {operation} filter failed without a logical pathname"),
        }
    })
}

fn git_logical_path<'a>(repo: &git2::Repository, path: &'a Path) -> Result<&'a Path> {
    ensure!(
        !path.components().any(|part| part == Component::ParentDir),
        "Git filter pathname must not contain parent traversal"
    );
    if !path.is_absolute() {
        return Ok(path);
    }
    // Git can pass absolute --path values; native authentication binds to the worktree-relative name.
    // Strip lexically so filtering deleted/unmaterialized files does not require filesystem access.
    let root = repo
        .workdir()
        .context("Git filter requires a worktree for an absolute pathname")?;
    if let Ok(relative) = path.strip_prefix(root) {
        return Ok(relative);
    }
    // macOS /var and /private/var (and symlinked checkout parents) can name the same worktree.
    let canonical_root = root.canonicalize().context("resolve Git filter worktree")?;
    // Resolve only through the worktree root: the logical suffix may not exist and must retain its spelling.
    for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let resolved = match ancestor.canonicalize() {
            Ok(resolved) => resolved,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(error).context("resolve Git filter pathname ancestor"),
        };
        if resolved == canonical_root {
            return Ok(path.strip_prefix(ancestor)?);
        }
    }
    bail!("Git filter pathname is outside the repository worktree")
}

fn transform_with_registry(
    repo: &git2::Repository,
    clean: bool,
    input: &[u8],
    registry: Option<&access::Registry>,
    path: Option<&std::path::Path>,
) -> Result<Zeroizing<Vec<u8>>> {
    let _guard = access::guard(repo, false)?;
    if format::recognized(input) {
        format::inspect(input)?;
        // A locked checkout may visit blobs before checking out their access metadata.
        if !clean && access::local_key_missing(repo)? {
            return Ok(Zeroizing::new(input.to_vec()));
        }
        let loaded;
        let registry = match registry {
            Some(registry) => registry,
            None => {
                loaded = access::load(repo)?;
                &loaded
            }
        };
        ensure!(
            input[10..format::HEADER_LEN] == registry.generation,
            "ciphertext has a stale key generation"
        );
        match access::local_key_for_registry(repo, registry) {
            Ok(key) => {
                let domain = format::file_domain(input)?;
                let plaintext = match path {
                    Some(path) => super::context::decrypt(&key, input, path)?,
                    None => key.decrypt(input, domain)?,
                };
                // The native store remains ciphertext on disk even while unlocked.
                if clean || domain != 0 {
                    Ok(Zeroizing::new(input.to_vec()))
                } else {
                    Ok(plaintext)
                }
            }
            Err(error) => {
                if access::local_key_missing(repo)? {
                    Ok(Zeroizing::new(input.to_vec()))
                } else {
                    Err(error)
                }
            }
        }
    } else if clean {
        access::local_key(repo)?
            .encrypt(input, 0)
            .map(Zeroizing::new)
    } else {
        // Historical plaintext is preserved for recovery; doctor identifies exposure.
        eprintln!(
            "over: protected Git blob is plaintext; run over doctor to inspect stored exposure"
        );
        Ok(Zeroizing::new(input.to_vec()))
    }
}

pub fn once_path(clean: bool, path: Option<&std::path::Path>) -> Result<()> {
    let repo = git2::Repository::open_from_env().or_else(|_| git2::Repository::discover("."))?;
    let input = read_input(
        &mut std::io::stdin().lock(),
        format::MAX_BYTES + format::HEADER_LEN + 16,
    )?;
    let output = transform_for_git(&repo, clean, &input, path)?;
    std::io::stdout().write_all(&output)?;
    Ok(())
}

fn append_secret(bytes: &mut Zeroizing<Vec<u8>>, extra: &[u8], limit: usize) -> Result<()> {
    let required = bytes
        .len()
        .checked_add(extra.len())
        .context("filter input size overflow")?;
    ensure!(required <= limit, "Git filter section exceeds size limit");
    drop(reserve_secret(bytes, required));
    bytes.extend_from_slice(extra);
    Ok(())
}

fn read_input(input: &mut impl Read, limit: usize) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    let mut chunk = Zeroizing::new([0; 8192]);
    loop {
        // Read just one byte beyond the bound to reject oversize input without consuming it all.
        let available = chunk.len().min(limit - bytes.len() + 1);
        let length = match input.read(&mut chunk[..available]) {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if length == 0 {
            return Ok(bytes);
        }
        append_secret(&mut bytes, &chunk[..length], limit)?;
    }
}

enum Packet {
    Eof,
    Flush,
    Data(Zeroizing<Vec<u8>>),
}

fn packet(input: &mut impl Read) -> Result<Packet> {
    let mut length = [0; 4];
    // Only EOF before the first header byte is a clean end of the request stream.
    loop {
        match input.read(&mut length[..1]) {
            Ok(0) => return Ok(Packet::Eof),
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
    }
    input.read_exact(&mut length[1..])?;
    ensure!(
        length.iter().all(u8::is_ascii_hexdigit),
        "invalid Git packet length"
    );
    let length = usize::from_str_radix(std::str::from_utf8(&length)?, 16)?;
    if length == 0 {
        return Ok(Packet::Flush);
    }
    ensure!((4..=65520).contains(&length), "invalid Git packet length");
    let mut bytes = Zeroizing::new(vec![0; length - 4]);
    input.read_exact(&mut bytes)?;
    Ok(Packet::Data(bytes))
}

fn section(input: &mut impl Read, limit: usize) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    loop {
        match packet(input)? {
            Packet::Data(packet) => append_secret(&mut bytes, &packet, limit)?,
            Packet::Flush => return Ok(bytes),
            Packet::Eof => bail!("truncated Git filter section"),
        }
    }
}

fn control_section(
    input: &mut impl Read,
    mut first: Option<Zeroizing<Vec<u8>>>,
    limit: usize,
) -> Result<Vec<Zeroizing<Vec<u8>>>> {
    let mut records = Vec::new();
    let mut remaining = limit;
    loop {
        let next = match first.take() {
            Some(bytes) => Packet::Data(bytes),
            None => packet(input)?,
        };
        match next {
            Packet::Data(mut bytes) => {
                // Empty packets must consume budget too, or record allocations are unbounded.
                remaining = remaining
                    .checked_sub(bytes.len().max(1))
                    .context("Git filter section exceeds size limit")?;
                // Text packet boundaries delimit records; Git permits omitting the trailing LF.
                if bytes.last() == Some(&b'\n') {
                    bytes.pop();
                }
                records.push(bytes);
            }
            Packet::Flush => return Ok(records),
            Packet::Eof => bail!("truncated Git filter section"),
        }
    }
}

fn write_packet(output: &mut impl Write, bytes: &[u8]) -> Result<()> {
    for chunk in bytes.chunks(65516) {
        write!(output, "{:04x}", chunk.len() + 4)?;
        output.write_all(chunk)?;
    }
    Ok(())
}

pub fn process() -> Result<()> {
    let repo = git2::Repository::open_from_env().or_else(|_| git2::Repository::discover("."))?;
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    process_io(&repo, &mut input, &mut output)
}

fn process_io(
    repo: &git2::Repository,
    mut input: &mut impl Read,
    mut output: &mut impl Write,
) -> Result<()> {
    let hello = control_section(&mut input, None, 4096)?;
    ensure!(
        hello.first().map(|record| record.as_slice()) == Some(b"git-filter-client".as_slice())
            && hello
                .iter()
                .skip(1)
                .any(|record| record.as_slice() == b"version=2"),
        "unsupported Git filter handshake"
    );
    write_packet(&mut output, b"git-filter-server\n")?;
    write_packet(&mut output, b"version=2\n")?;
    output.write_all(b"0000")?;
    output.flush()?;
    let capabilities = control_section(&mut input, None, 4096)?;
    for capability in [
        b"capability=clean\n".as_slice(),
        b"capability=smudge\n".as_slice(),
    ] {
        if capabilities
            .iter()
            .any(|record| record.as_slice() == &capability[..capability.len() - 1])
        {
            write_packet(&mut output, capability)?;
        }
    }
    output.write_all(b"0000")?;
    output.flush()?;
    loop {
        let first = match packet(&mut input)? {
            Packet::Data(first) => first,
            Packet::Eof => return Ok(()),
            Packet::Flush => bail!("missing filter request"),
        };
        let headers = control_section(&mut input, Some(first), 64 * 1024)?;
        let bytes = section(&mut input, format::MAX_BYTES + format::HEADER_LEN + 16)?;
        let command = headers
            .iter()
            .find_map(|line| line.strip_prefix(b"command="))
            .context("missing filter command")?;
        let path = headers
            .iter()
            .find_map(|line| line.strip_prefix(b"pathname="))
            .map(std::str::from_utf8)
            .transpose()?
            .map(std::path::Path::new);
        let result = match command {
            b"clean" => transform_for_git(repo, true, &bytes, path),
            b"smudge" => transform_for_git(repo, false, &bytes, path),
            _ => bail!("unsupported Git filter command"),
        };
        match result {
            Ok(bytes) => {
                write_packet(&mut output, b"status=success\n")?;
                output.write_all(b"0000")?;
                write_packet(&mut output, &bytes)?;
                output.write_all(b"00000000")?;
            }
            Err(error) => {
                crate::ui::warn(format!("over: {error:#}"));
                write_packet(&mut output, b"status=error\n")?;
                output.write_all(b"0000")?;
            }
        }
        output.flush()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn growing_secret_buffers_wipes_the_retired_allocation_before_releasing_it() {
        let mut bytes = Zeroizing::new(Vec::with_capacity(4));
        bytes.extend_from_slice(b"\xffkey");
        let original = bytes.as_ptr();
        let retired = reserve_secret(&mut bytes, 9).unwrap();
        assert_eq!(retired.as_ptr(), original);
        assert_eq!(retired.as_slice(), &[0; 4]);
        assert_eq!(bytes.as_slice(), b"\xffkey");
        assert!(bytes.capacity() >= 9);
        assert_ne!(bytes.as_ptr(), original);
        let replacement = bytes.as_ptr();
        assert!(reserve_secret(&mut bytes, 8).is_none());
        assert_eq!(bytes.as_ptr(), replacement);
        append_secret(&mut bytes, b"\0more", 9).unwrap();
        assert_eq!(bytes.as_slice(), b"\xffkey\0more");
        assert!(append_secret(&mut bytes, b"!", 9).is_err());
        assert_eq!(bytes.as_slice(), b"\xffkey\0more");
    }

    #[test]
    fn bounded_single_shot_and_packet_reads_preserve_binary_bytes_across_growth() {
        let expected: Vec<u8> = (0..200_000).map(|index| index as u8).collect();
        assert_eq!(
            read_input(&mut expected.as_slice(), expected.len())
                .unwrap()
                .as_slice(),
            expected
        );
        assert!(read_input(&mut expected.as_slice(), expected.len() - 1).is_err());
        assert!(read_input(&mut b"x".as_slice(), 0).is_err());
        assert!(read_input(&mut b"".as_slice(), 0).unwrap().is_empty());
        let mut packets = Vec::new();
        write_packet(&mut packets, &expected).unwrap();
        packets.extend_from_slice(b"0000");
        assert_eq!(
            section(&mut packets.as_slice(), expected.len())
                .unwrap()
                .as_slice(),
            expected
        );
        assert!(section(&mut packets.as_slice(), expected.len() - 1).is_err());
        let mut packet_input = packets.as_slice();
        let Packet::Data(first) = packet(&mut packet_input).unwrap() else {
            panic!("expected data")
        };
        // The type assertion prevents regressing packet-owned plaintext to an ordinary Vec.
        let first: Zeroizing<Vec<u8>> = first;
        assert_eq!(first.len(), 65516);
    }

    fn repository(unlocked: bool) -> (tempfile::TempDir, git2::Repository, format::RepositoryKey) {
        let directory = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(directory.path()).unwrap();
        let key = format::RepositoryKey::decode(&[42; 96]).unwrap();
        if unlocked {
            let registry = access::Registry {
                version: 1,
                repository: key.repository,
                generation: key.generation,
                users: [(
                    "user".into(),
                    [(
                        "key".into(),
                        access::AccessKey {
                            recipient: None,
                            envelope: vec![],
                        },
                    )]
                    .into(),
                )]
                .into(),
            };
            access::save(&repo, &registry).unwrap();
            access::install(&repo, &key).unwrap();
        }
        (directory, repo, key)
    }

    fn handshake() -> Vec<u8> {
        let mut bytes = Vec::new();
        for section in [
            [b"git-filter-client\n".as_slice(), b"version=2\n"],
            [b"capability=clean\n".as_slice(), b"capability=smudge\n"],
        ] {
            for record in section {
                write_packet(&mut bytes, record).unwrap();
            }
            bytes.extend_from_slice(b"0000");
        }
        bytes
    }

    #[rstest::rstest]
    fn native_git_filters_preserve_name_binding_for_absolute_paths(
        #[values(false, true)] clean: bool,
        #[values(false, true)] process: bool,
    ) {
        let (_directory, repo, key) = repository(true);
        let ciphertext = key
            .encrypt_secret(b"never expose this value", "Token")
            .unwrap();
        let root = repo.workdir().unwrap();
        for (path, accepted) in [
            (root.join(".over/secrets/Token"), true),
            (Path::new(".over/secrets/Token").to_path_buf(), true),
            (root.parent().unwrap().join(".over/secrets/Token"), false),
            (root.join("../.over/secrets/Token"), false),
            (root.join(".over/secrets/../secrets/Token"), false),
            (root.join(".over/secrets/token"), false),
            (root.join(".over/secrets/Other"), false),
            (root.join(".over/secrets/Token/child"), false),
        ] {
            if !process {
                let result = transform_for_git(&repo, clean, &ciphertext, Some(&path));
                assert_eq!(result.is_ok(), accepted, "{}", path.display());
                if let Ok(output) = result {
                    assert_eq!(*output, ciphertext);
                }
                continue;
            }
            let mut input = handshake();
            let command = if clean {
                b"command=clean".as_slice()
            } else {
                b"command=smudge"
            };
            write_packet(&mut input, command).unwrap();
            write_packet(
                &mut input,
                format!("pathname={}", path.display()).as_bytes(),
            )
            .unwrap();
            input.extend_from_slice(b"0000");
            write_packet(&mut input, &ciphertext).unwrap();
            input.extend_from_slice(b"0000");
            let mut output = Vec::new();
            process_io(&repo, &mut input.as_slice(), &mut output).unwrap();
            let mut output = output.as_slice();
            // Discard the greeting and capabilities before checking the request response.
            section(&mut output, 4096).unwrap();
            section(&mut output, 4096).unwrap();
            let status = section(&mut output, 4096).unwrap();
            if accepted {
                assert_eq!(&*status, b"status=success\n");
                assert_eq!(*section(&mut output, 4096).unwrap(), ciphertext);
                assert!(section(&mut output, 4096).unwrap().is_empty());
            } else {
                assert_eq!(&*status, b"status=error\n");
            }
            // Failed requests must not emit plaintext (or any content) after their status.
            assert!(output.is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn worktree_aliases_preserve_logical_names_without_requiring_the_secret_to_exist() {
        let (_directory, repo, key) = repository(true);
        let aliases = tempfile::tempdir().unwrap();
        let alias = aliases.path().join("alias");
        std::os::unix::fs::symlink(repo.workdir().unwrap(), &alias).unwrap();
        let ciphertext = key.encrypt_secret(b"synthetic value", "Token").unwrap();
        for clean in [false, true] {
            let output = transform_for_git(
                &repo,
                clean,
                &ciphertext,
                Some(&alias.join(".over/secrets/Token")),
            )
            .unwrap();
            assert_eq!(*output, ciphertext);
            assert!(
                transform_for_git(
                    &repo,
                    clean,
                    &ciphertext,
                    Some(&alias.join(".over/secrets/Other")),
                )
                .is_err()
            );
        }
    }

    #[rstest::rstest]
    #[case(true, true)]
    #[case(false, false)]
    #[case(true, false)]
    #[case(false, true)]
    fn control_packets_accept_optional_newlines_without_changing_binary_content(
        #[case] first_lf: bool,
        #[case] second_lf: bool,
    ) {
        let (_directory, repo, key) = repository(true);
        let plaintext = b"binary\0\xff\n\n";
        let ciphertext = key.encrypt(plaintext, 0).unwrap();
        let mut input = Vec::new();
        for records in [
            [b"git-filter-client".as_slice(), b"version=2"],
            [b"capability=clean".as_slice(), b"capability=smudge"],
            [b"command=smudge".as_slice(), b"pathname=token"],
        ] {
            for (record, lf) in records.into_iter().zip([first_lf, second_lf]) {
                let mut record = record.to_vec();
                if lf {
                    record.push(b'\n');
                }
                write_packet(&mut input, &record).unwrap();
            }
            input.extend_from_slice(b"0000");
        }
        write_packet(&mut input, &ciphertext).unwrap();
        input.extend_from_slice(b"0000");
        // An embedded newline in a pathname must not manufacture a command header.
        write_packet(&mut input, b"pathname=token\ncommand=invalid\n").unwrap();
        write_packet(&mut input, b"command=clean").unwrap();
        input.extend_from_slice(b"0000");
        write_packet(&mut input, &ciphertext).unwrap();
        input.extend_from_slice(b"0000");
        let mut output = Vec::new();
        process_io(&repo, &mut input.as_slice(), &mut output).unwrap();
        let mut output = output.as_slice();
        assert_eq!(
            section(&mut output, 4096).unwrap().as_slice(),
            b"git-filter-server\nversion=2\n"
        );
        assert_eq!(
            section(&mut output, 4096).unwrap().as_slice(),
            b"capability=clean\ncapability=smudge\n"
        );
        for expected in [plaintext.as_slice(), ciphertext.as_slice()] {
            assert_eq!(
                section(&mut output, 4096).unwrap().as_slice(),
                b"status=success\n"
            );
            assert_eq!(section(&mut output, 4096).unwrap().as_slice(), expected);
            assert!(section(&mut output, 4096).unwrap().is_empty());
        }
        assert!(output.is_empty());
    }

    #[test]
    fn control_records_are_bounded_and_only_exact_capabilities_are_negotiated() {
        let mut input = Vec::new();
        write_packet(&mut input, b"abcd").unwrap();
        input.extend_from_slice(b"0000");
        assert!(control_section(&mut input.as_slice(), None, 3).is_err());
        assert!(control_section(&mut input.as_slice(), None, 4).is_ok());
        assert!(control_section(&mut b"000400040000".as_slice(), None, 1).is_err());
        let (_directory, repo, _) = repository(false);
        for (greeting, version) in [
            (
                b"git-filter-client-invalid".as_slice(),
                b"version=2".as_slice(),
            ),
            (b"git-filter-client", b"version=20"),
        ] {
            let mut input = Vec::new();
            write_packet(&mut input, greeting).unwrap();
            write_packet(&mut input, version).unwrap();
            input.extend_from_slice(b"0000");
            assert!(process_io(&repo, &mut input.as_slice(), &mut Vec::new()).is_err());
        }
        let mut input = Vec::new();
        for records in [
            [b"git-filter-client".as_slice(), b"version=2"],
            [
                b"prefix-capability=clean".as_slice(),
                b"capability=smudge-extra",
            ],
        ] {
            for record in records {
                write_packet(&mut input, record).unwrap();
            }
            input.extend_from_slice(b"0000");
        }
        let mut output = Vec::new();
        process_io(&repo, &mut input.as_slice(), &mut output).unwrap();
        let mut output = output.as_slice();
        section(&mut output, 4096).unwrap();
        assert!(section(&mut output, 4096).unwrap().is_empty());
    }

    #[test]
    fn bootstrap_smudge_uses_only_bound_committed_metadata_and_retains_key_safety_checks() {
        let (_directory, repo, key) = repository(true);
        let mut index = repo.index().unwrap();
        index
            .add_path(std::path::Path::new(".over/crypt/access.json"))
            .unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let signature = git2::Signature::now("Test", "test@example.invalid").unwrap();
        repo.commit(Some("HEAD"), &signature, &signature, "registry", &tree, &[])
            .unwrap();
        let context = crate::crypt::bootstrap::Context::new(&repo, tree.id()).unwrap();
        std::fs::remove_dir_all(repo.workdir().unwrap().join(".over")).unwrap();
        let registry = context.registry(&repo).unwrap();
        let encrypted = key.encrypt(b"secret", 0).unwrap();
        assert_eq!(
            transform_with_registry(&repo, false, &encrypted, Some(&registry), None)
                .unwrap()
                .as_slice(),
            b"secret"
        );
        assert!(transform_path(&repo, false, &encrypted, None).is_err());
        assert!(transform_path(&repo, true, b"plaintext", None).is_err());
        let native = key.encrypt(b"native secret", 1).unwrap();
        assert_eq!(
            transform_with_registry(&repo, false, &native, Some(&registry), None)
                .unwrap()
                .as_slice(),
            native
        );
        let (_other_directory, other, _) = repository(false);
        assert!(context.registry(&other).is_err());
        let wrong_tree = repo.treebuilder(None).unwrap().write().unwrap();
        assert!(
            crate::crypt::bootstrap::Context::new(&repo, wrong_tree)
                .unwrap()
                .registry(&repo)
                .is_err()
        );
        std::fs::write(
            access::private_dir(&repo).join("transaction.json"),
            b"pending",
        )
        .unwrap();
        assert!(transform_with_registry(&repo, false, &encrypted, Some(&registry), None).is_err());
        std::fs::remove_file(access::private_dir(&repo).join("transaction.json")).unwrap();
        let stale = format::RepositoryKey::decode(&[43; 96]).unwrap();
        access::install(&repo, &stale).unwrap();
        assert!(transform_with_registry(&repo, false, &encrypted, Some(&registry), None).is_err());
    }

    fn request(bytes: &mut Vec<u8>, command: &[u8], content: &[u8]) {
        write_packet(bytes, command).unwrap();
        bytes.extend_from_slice(b"0000");
        write_packet(bytes, content).unwrap();
        bytes.extend_from_slice(b"0000");
    }

    #[test]
    fn only_eof_between_complete_requests_is_a_clean_shutdown() {
        let (_directory, repo, _key) = repository(false);
        let hello = handshake();
        assert!(process_io(&repo, &mut hello.as_slice(), &mut Vec::new()).is_ok());
        for partial in [
            b"0".as_slice(),
            b"00",
            b"000",
            b"0010",
            b"0010command=",
            b"0000",
            b"zzzz",
            b"0003",
            b"fff1",
        ] {
            let mut input = hello.clone();
            input.extend_from_slice(partial);
            assert!(
                process_io(&repo, &mut input.as_slice(), &mut Vec::new()).is_err(),
                "{partial:?}"
            );
        }
        let mut input = hello.clone();
        request(&mut input, b"command=smudge\n", b"binary\0\xff");
        for length in hello.len() + 1..input.len() {
            assert!(
                process_io(&repo, &mut &input[..length], &mut Vec::new()).is_err(),
                "length {length}"
            );
        }
        assert!(process_io(&repo, &mut input.as_slice(), &mut Vec::new()).is_ok());
        // EOF is never a substitute for either handshake section's flush packet.
        for length in 0..hello.len() {
            assert!(
                process_io(&repo, &mut &hello[..length], &mut Vec::new()).is_err(),
                "hello length {length}"
            );
        }
    }

    #[rstest::rstest]
    #[case(0)]
    #[case(1)]
    fn locked_smudge_passes_structural_ciphertext_without_metadata_but_unlocked_authenticates(
        #[case] domain: u8,
    ) {
        let (_locked_directory, locked, key) = repository(false);
        let (_unlocked_directory, unlocked, _) = repository(true);
        let encrypted = key.encrypt(b"secret\0\xff\n", domain).unwrap();
        assert_eq!(
            transform_path(&locked, false, &encrypted, None)
                .unwrap()
                .as_slice(),
            encrypted
        );
        assert_eq!(
            transform_path(&unlocked, true, &encrypted, None)
                .unwrap()
                .as_slice(),
            encrypted
        );
        let smudged = transform_path(&unlocked, false, &encrypted, None).unwrap();
        assert_eq!(
            smudged.as_slice(),
            if domain == 0 {
                b"secret\0\xff\n"
            } else {
                encrypted.as_slice()
            }
        );
        for offset in [format::HEADER_LEN, encrypted.len() - 1] {
            let mut tampered = encrypted.clone();
            tampered[offset] ^= 1;
            assert_eq!(
                transform_path(&locked, false, &tampered, None)
                    .unwrap()
                    .as_slice(),
                tampered
            );
            for clean in [false, true] {
                assert!(transform_path(&unlocked, clean, &tampered, None).is_err());
            }
            assert!(transform_path(&locked, true, &tampered, None).is_err());
        }
        for length in 1..format::HEADER_LEN + 16 {
            assert!(transform_path(&locked, false, &encrypted[..length], None).is_err());
        }
    }

    #[test]
    fn historical_binary_plaintext_is_preserved_but_locked_clean_rejects_it() {
        let (_directory, repo, _) = repository(false);
        let plaintext = b"historical\0\xff\n";
        assert_eq!(
            transform_path(&repo, false, plaintext, None)
                .unwrap()
                .as_slice(),
            plaintext
        );
        assert!(transform_path(&repo, true, plaintext, None).is_err());
    }

    #[test]
    fn failed_authentication_emits_only_error_status_and_the_session_can_continue() {
        let (_directory, repo, key) = repository(true);
        let plaintext = b"never emit this secret\0\xff\n";
        let encrypted = key.encrypt(plaintext, 0).unwrap();
        let mut expected_handshake = Vec::new();
        process_io(&repo, &mut handshake().as_slice(), &mut expected_handshake).unwrap();
        for offset in format::HEADER_LEN..encrypted.len() {
            let mut tampered = encrypted.clone();
            tampered[offset] ^= 1;
            let mut input = handshake();
            request(&mut input, b"command=smudge\n", &tampered);
            request(&mut input, b"command=smudge\n", b"historical\0\xff");
            let mut output = Vec::new();
            process_io(&repo, &mut input.as_slice(), &mut output).unwrap();
            let mut expected = expected_handshake.clone();
            write_packet(&mut expected, b"status=error\n").unwrap();
            expected.extend_from_slice(b"0000");
            write_packet(&mut expected, b"status=success\n").unwrap();
            expected.extend_from_slice(b"0000");
            write_packet(&mut expected, b"historical\0\xff").unwrap();
            expected.extend_from_slice(b"00000000");
            assert_eq!(output, expected, "offset {offset}");
        }
    }
}
