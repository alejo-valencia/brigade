use super::{bytes, check_scope, clean, command, git};
use anyhow::{ensure, Context, Result};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, Write},
    path::Path,
    process::{Command, Output, Stdio},
};

const BASE: &str = "refs/brigade/base";
const CANDIDATE: &str = "refs/brigade/submission";
const MAX_SUBMISSION: u64 = 256 * 1024 * 1024;

// Check the opened handle, not a pathname that can be exchanged between stat
// and open. A non-regular upload must not block a host thread waiting for input.
fn regular_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a file, not a reparse point",
            ));
        }
    }
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular file",
        ));
    }
    Ok(file)
}

fn oid(s: &str) -> Result<()> {
    ensure!(
        matches!(s.len(), 40 | 64)
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "expected a full lowercase Git object ID"
    );
    Ok(())
}

fn checked(out: Output, operation: &str) -> Result<Vec<u8>> {
    ensure!(
        out.status.success(),
        "{operation}: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(out.stdout)
}
fn feed(cmd: &mut Command, input: &[u8], out: Stdio, operation: &str) -> Result<Vec<u8>> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(out)
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| operation.to_owned())?;
    let written = child
        .stdin
        .take()
        .context("missing Git input pipe")?
        .write_all(input);
    let result = checked(child.wait_with_output()?, operation)?;
    written?;
    Ok(result)
}
fn export(repo: &Path, sha: &str, since: Option<&str>, out: &File) -> Result<()> {
    oid(sha)?;
    let mut revisions = format!("{sha}\n");
    if let Some(base) = since {
        oid(base)?;
        revisions.push_str(&format!("^{base}\n"));
    }
    feed(
        command(repo).args(["pack-objects", "--stdout", "--revs"]),
        revisions.as_bytes(),
        out.try_clone()?.into(),
        "export Git objects",
    )?;
    Ok(())
}
pub(super) fn import_pack(repo: &Path, mut pack: File) -> Result<()> {
    pack.rewind()?;
    checked(
        command(repo)
            .args(["index-pack", "--strict", "--stdin"])
            .stdin(pack)
            .output()?,
        "validate and import Git objects",
    )?;
    Ok(())
}

fn init(dest: &Path, sha: &str, bare: bool) -> Result<()> {
    oid(sha)?;
    fs::create_dir_all(dest.parent().context("missing repository parent")?)?;
    fs::create_dir(dest)
        .with_context(|| format!("create new private repository {}", dest.display()))?;
    let mut args = vec!["init", "--quiet", "--template="];
    args.push(if sha.len() == 40 {
        "--object-format=sha1"
    } else {
        "--object-format=sha256"
    });
    if bare {
        args.push("--bare");
    }
    git(dest, &args)?;
    Ok(())
}

// Hash the effective repository configuration and its local attributes without
// storing or displaying config values (a remote URL can contain credentials).
fn target_stamp(repo: &Path) -> Result<String> {
    let mut config = bytes(repo, ["config", "--includes", "--null", "--list"])?;
    for entry in config.split(|b| *b == 0) {
        let key = entry.split(|b| *b == b'\n').next().unwrap_or_default();
        let key = String::from_utf8_lossy(key).to_ascii_lowercase();
        ensure!(
            !(key.starts_with("filter.")
                && [".process", ".smudge", ".clean"]
                    .iter()
                    .any(|s| key.ends_with(s))),
            "repository-local executable checkout filters are not supported by the merge gate"
        );
    }
    config.push(0);
    let attrs = git(
        repo,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/attributes",
        ],
    )?;
    match regular_file(Path::new(&attrs)) {
        Ok(f) => {
            config.push(1);
            let n = f.take(1024 * 1024 + 1).read_to_end(&mut config)?;
            ensure!(n <= 1024 * 1024, "info/attributes exceeds 1 MiB");
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => config.push(0),
        Err(e) => return Err(e.into()),
    }
    let hash = feed(
        command(repo).args(["hash-object", "--stdin", "--no-filters"]),
        &config,
        Stdio::piped(),
        "fingerprint target Git settings",
    )?;
    Ok(String::from_utf8(hash)?.trim_end().to_owned())
}
pub fn verify_target(repo: &Path, vault: &Path) -> Result<()> {
    let mut stamp = String::new();
    regular_file(&vault.join("brigade-source-stamp"))
        .context("missing isolated submission metadata; start a new task and retain the old checkout for inspection")?
        .take(65).read_to_string(&mut stamp)?;
    oid(&stamp)?;
    ensure!(target_stamp(repo)? == stamp,
        "target Git settings or local attributes changed since this task started; inspect the repository and re-plan");
    Ok(())
}

/// The worker and the review store each receive a complete copy of only the
/// assigned history: no local clone optimizations, remotes, or shared .git.
pub fn prepare_task(repo: &Path, dest: &Path, vault: &Path, task: i64, base: &str) -> Result<()> {
    let stamp = target_stamp(repo)?;
    init(vault, base, true)?;
    init(dest, base, false)?;
    let pack = tempfile::tempfile()?;
    export(repo, base, None, &pack)?;
    import_pack(vault, pack.try_clone()?)?;
    import_pack(dest, pack)?;
    git(vault, &["update-ref", BASE, base])?;
    fs::write(vault.join("brigade-source-stamp"), stamp)?;
    git(dest, &["config", "--local", "user.name", "Brigade worker"])?;
    git(
        dest,
        &["config", "--local", "user.email", "brigade@localhost"],
    )?;
    git(
        dest,
        &[
            "checkout",
            "--quiet",
            "-b",
            &format!("brigade/t-{task}"),
            base,
        ],
    )?;
    Ok(())
}

/// Called by the MCP bridge inside the worker's run, not by the daemon.
pub fn export_submission(worker: &Path, base: &str, file: &File) -> Result<String> {
    clean(worker)?;
    let sha = git(worker, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    ensure!(sha != base, "commit a change before submitting");
    export(worker, &sha, Some(base), file)?;
    ensure!(
        file.metadata()?.len() <= MAX_SUBMISSION,
        "submission exceeds 256 MiB"
    );
    Ok(sha)
}

pub fn accept_submission(
    vault: &Path,
    upload: &Path,
    base: &str,
    sha: &str,
    scope: &str,
) -> Result<()> {
    oid(base)?;
    oid(sha)?;
    ensure!(
        git(vault, &["rev-parse", "--verify", BASE])? == base,
        "review base does not match the task"
    );
    let file = regular_file(upload)?;
    let len = file.metadata()?.len();
    ensure!(
        (1..=MAX_SUBMISSION).contains(&len),
        "expected a regular submission pack of at most 256 MiB"
    );
    let mut sealed = tempfile::tempfile()?;
    let n = std::io::copy(&mut file.take(MAX_SUBMISSION + 1), &mut sealed)?;
    ensure!(n == len, "submission changed during transfer");
    import_pack(vault, sealed)?;
    ensure!(
        git(vault, &["cat-file", "-t", sha])? == "commit",
        "submission is not a commit"
    );
    check_scope(vault, base, sha, scope)?;
    git(vault, &["update-ref", CANDIDATE, sha])?;
    Ok(())
}

pub fn verify_snapshot(vault: &Path, base: &str, sha: &str, scope: &str) -> Result<()> {
    oid(sha)?;
    ensure!(
        git(vault, &["rev-parse", "--verify", CANDIDATE])? == sha,
        "reviewed submission changed"
    );
    check_scope(vault, base, sha, scope)
}
pub fn prepare_merge_pack(vault: &Path, base: &str, sha: &str) -> Result<File> {
    // Re-export only the approved history. Never import a worker-supplied pack
    // (which can contain unrelated objects) directly into the operator's repo.
    let pack = tempfile::tempfile()?;
    export(vault, sha, Some(base), &pack)?;
    Ok(pack)
}

pub fn test_commit(vault: &Path, sha: &str, check: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let checkout = tmp.path().join("gate");
    init(&checkout, sha, false)?;
    let pack = tempfile::tempfile()?;
    export(vault, sha, None, &pack)?;
    import_pack(&checkout, pack)?;
    git(&checkout, &["checkout", "--quiet", "--detach", sha])?;
    let index = tmp.path().join("verify.index");
    let verifier = || {
        let mut cmd = command(vault);
        cmd.arg("--work-tree")
            .arg(dunce::simplified(&checkout))
            .env("GIT_INDEX_FILE", &index);
        cmd
    };
    checked(
        verifier().args(["read-tree", sha]).output()?,
        "prepare independent verification index",
    )?;
    let staged = checked(
        verifier().args(["ls-files", "--stage", "-z"]).output()?,
        "read approved tree modes",
    )?;
    ensure!(
        !staged
            .split(|b| *b == 0)
            .any(|entry| entry.starts_with(b"160000 ")),
        "isolated gates do not support Git submodules; use a repository without gitlinks"
    );
    check(&checkout)?;
    // After executing test code, use only the daemon's Git configuration and
    // index. Do not invoke Git with the gate's mutable .git directory.
    let gitdir = checkout.join(".git");
    ensure!(
        fs::symlink_metadata(&gitdir)?.is_dir(),
        "gate replaced its repository metadata"
    );
    let head = gitdir.join("HEAD");
    let mut head_bytes = Vec::new();
    regular_file(&head)?.take(67).read_to_end(&mut head_bytes)?;
    ensure!(
        head_bytes.strip_suffix(b"\n") == Some(sha.as_bytes()),
        "gate moved the tested HEAD"
    );
    checked(
        verifier()
            .args([
                "diff",
                "--quiet",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=all",
                sha,
                "--",
            ])
            .output()?,
        "gate modified tracked files",
    )?;
    Ok(())
}
