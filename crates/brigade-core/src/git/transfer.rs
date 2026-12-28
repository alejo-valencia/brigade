use super::{
    base_command, bytes, capture, check_scope, clean, command, git, run_git, run_git_status,
};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

const MAX_SUBMISSION: u64 = 256 * 1024 * 1024;
const MAX_DIFF: u64 = 512 * 1024;

fn oid(s: &str) -> Result<()> {
    ensure!(
        matches!(s.len(), 40 | 64)
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "expected a full lowercase Git object ID"
    );
    Ok(())
}

// Inspect the open handle. An upload must not become a symlink or block a
// receive thread on a FIFO between checking the path and reading its contents.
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
    if !meta.is_file() || reparse_point(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular file",
        ));
    }
    Ok(file)
}
#[cfg(windows)]
fn reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
        != 0
}
#[cfg(not(windows))]
fn reparse_point(_: &fs::Metadata) -> bool {
    false
}

fn export(repo: &Path, sha: &str, since: Option<&str>, out: &File) -> Result<()> {
    oid(sha)?;
    let mut revisions = tempfile::tempfile()?;
    writeln!(revisions, "{sha}")?;
    if let Some(base) = since {
        oid(base)?;
        writeln!(revisions, "^{base}")?;
    }
    revisions.rewind()?;
    run_git(
        command(repo)
            .args(["pack-objects", "--stdout", "--revs"])
            .stdin(revisions),
        out,
        "export Git objects",
        since.map(|_| MAX_SUBMISSION),
    )
}
fn unpack(repo: &Path, mut pack: File, limit: Option<u64>) -> Result<()> {
    pack.rewind()?;
    let mut cmd = command(repo);
    cmd.args(["index-pack", "--strict", "--stdin"]);
    if let Some(limit) = limit {
        ensure!(
            (1..=limit).contains(&pack.metadata()?.len()),
            "expected a nonempty submission pack no larger than 256 MiB"
        );
        cmd.arg(format!("--max-input-size={limit}"));
    }
    capture(cmd.stdin(pack), "validate and import Git objects", 1024)?;
    Ok(())
}
pub(super) fn import_pack(repo: &Path, pack: File) -> Result<()> {
    unpack(repo, pack, None)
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

fn require_supported_merge_policy(repo: &Path, branch: &str) -> Result<()> {
    // Inspect policy in the operator's *effective* Git context. Only read
    // these two settings; never forward personal configuration to the worker.
    let get = |key: &str, default: &str, boolean: bool| -> Result<Vec<u8>> {
        let mut cmd = base_command(repo);
        for (name, value) in std::env::vars_os() {
            let Some(n) = name.to_str() else { continue };
            let n = n.to_ascii_uppercase();
            if matches!(
                n.as_str(),
                "XDG_CONFIG_HOME"
                    | "GIT_CONFIG_GLOBAL"
                    | "GIT_CONFIG_SYSTEM"
                    | "GIT_CONFIG_NOSYSTEM"
                    | "GIT_CONFIG_PARAMETERS"
                    | "GIT_CONFIG_COUNT"
                    | "PROGRAMDATA"
                    | "ALLUSERSPROFILE"
            ) || n.starts_with("GIT_CONFIG_KEY_")
                || n.starts_with("GIT_CONFIG_VALUE_")
            {
                cmd.env(name, value);
            }
        }
        cmd.args(["config", "--includes", "--null", "--default", default]);
        if boolean {
            cmd.arg("--type=bool");
        }
        capture(
            cmd.args(["--get", key]),
            "inspect operator merge policy",
            64 * 1024,
        )
    };
    ensure!(
        get("merge.verifySignatures", "false", true)? == b"false\0",
        "target requires signed-merge verification; publish with a tool that enforces that policy"
    );
    ensure!(
        get(&format!("branch.{branch}.mergeOptions"), "", false)? == b"\0",
        "target has branch-specific merge options that Brigade cannot enforce"
    );
    ensure!(
        get("core.sparseCheckout", "false", true)? == b"false\0",
        "sparse-checkout targets are not supported; use a fully materialized checkout"
    );
    let entries = bytes(repo, ["ls-files", "--cached", "-t", "-z"])?;
    ensure!(
        !records(&entries).any(|entry| entry.starts_with(b"S ")),
        "target index has skip-worktree entries; use a fully materialized checkout"
    );
    Ok(())
}

fn target_stamp(repo: &Path, branch: &str) -> Result<String> {
    // Do not load include targets, even to compute their fingerprint. Do not
    // persist configuration values: a remote URL may contain credentials.
    let listing = bytes(
        repo,
        [
            "config",
            "--show-scope",
            "--no-includes",
            "--null",
            "--list",
        ],
    )?;
    let mut hash = Sha256::new();
    hash.update(serde_json::to_vec(&(repo.canonicalize()?, branch))?);
    let mut fields = records(&listing);
    while let Some(scope) = fields.next() {
        let entry = fields
            .next()
            .context("malformed scoped Git configuration")?;
        if !matches!(scope, b"local" | b"worktree") {
            continue;
        }
        let mut parts = entry.splitn(2, |b| *b == b'\n');
        let key = String::from_utf8_lossy(parts.next().unwrap_or_default()).to_ascii_lowercase();
        let value = parts.next().unwrap_or_default();
        let external = key == "include.path"
            || key.starts_with("includeif.")
            || key == "core.worktree"
            || (key.starts_with("gpg.") && key.ends_with("program"))
            || (key.starts_with("filter.")
                && [".process", ".smudge", ".clean"]
                    .iter()
                    .any(|s| key.ends_with(s)))
            || (key.starts_with("merge.") && key.ends_with(".driver"))
            || (key == "merge.verifysignatures"
                && ![b"false".as_slice(), b"off", b"no", b"0"]
                    .iter()
                    .any(|v| value.eq_ignore_ascii_case(v)));
        ensure!(!external,"target uses an unsupported Git include, checkout/merge driver, signature program, or worktree override; use a standard independent checkout");
        hash.update(scope);
        hash.update([0]);
        hash.update(entry);
        hash.update([0]);
    }
    require_supported_merge_policy(repo, branch)?;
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
            hash.update([1]);
            let n = io::copy(&mut f.take(1024 * 1024 + 1), &mut hash)?;
            ensure!(n <= 1024 * 1024, "info/attributes exceeds 1 MiB");
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => hash.update([0]),
        Err(e) => return Err(e.into()),
    }
    Ok(format!("{:x}", hash.finalize()))
}
/// Check that Brigade can work with the Git settings and files of a repository.
pub fn check_supported(repo: &Path, branch: &str) -> Result<()> {
    target_stamp(repo, branch)?;
    check_materializable(repo)
}
/// A fingerprint of the target settings that must not change until a merge.
pub fn settings_stamp(repo: &Path, branch: &str) -> Result<String> {
    target_stamp(repo, branch)
}
pub fn verify_target(repo: &Path, branch: &str, expected: &str) -> Result<()> {
    ensure!(target_stamp(repo,branch)?==expected,"target Git settings, path, branch or local attributes changed since this task started; inspect and re-plan");
    Ok(())
}

fn check_materializable(repo: &Path) -> Result<()> {
    let entries = bytes(repo, ["ls-files", "--stage", "-z"])?;
    let mut paths = tempfile::tempfile()?;
    for entry in records(&entries) {
        ensure!(
            !entry.starts_with(b"160000 "),
            "isolated checkouts do not support Git submodules"
        );
        let tab = entry
            .iter()
            .position(|b| *b == b'\t')
            .context("invalid Git index entry")?;
        paths.write_all(&entry[tab + 1..])?;
        paths.write_all(&[0])?;
    }
    paths.rewind()?;
    let attrs = capture(
        command(repo)
            .args(["check-attr", "--cached", "--stdin", "-z", "filter"])
            .stdin(paths),
        "inspect committed checkout attributes",
        64 * 1024 * 1024,
    )?;
    let mut fields = records(&attrs);
    while fields.next().is_some() {
        ensure!(
            fields.next() == Some(b"filter".as_slice()),
            "invalid Git attribute response"
        );
        ensure!(
            matches!(fields.next(), Some(b"unspecified" | b"unset")),
            "tracked files require a Git checkout filter; external content is not supported"
        );
    }
    Ok(())
}

pub fn prepare_task(
    repo: &Path,
    dest: &Path,
    store: &Path,
    task: i64,
    branch: &str,
    base: &str,
) -> Result<String> {
    let stamp = target_stamp(repo, branch)?;
    init(dest, base, false)?;
    fs::create_dir_all(store.parent().context("missing snapshot parent")?)?;
    fs::create_dir(store).context("create a new object snapshot")?;
    let seed = tempfile::NamedTempFile::new_in(store)?;
    export(repo, base, None, seed.as_file())?;
    import_pack(dest, seed.reopen()?)?;
    seed.persist_noclobber(store.join("base.pack"))?;
    worker_checkout(dest, task, base)?;
    Ok(stamp)
}

/// Only the MCP bridge, running with agent authority, invokes Git in the
/// mutable worker checkout. The daemon accepts objects, never that repo's refs or config.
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

// Only pack files survive between operations. Never open the persisted
// snapshot as a Git repo: data on disk cannot contribute Git configuration.
struct Scratch {
    _temp: tempfile::TempDir,
    repo: PathBuf,
}
impl Scratch {
    fn new(store: &Path, base: &str) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let repo = temp.path().join("objects.git");
        init(&repo, base, true)?;
        import_pack(
            &repo,
            regular_file(&store.join("base.pack"))
                .context("missing isolated base pack; create a new task for legacy submissions")?,
        )?;
        ensure!(
            git(&repo, &["cat-file", "-t", base])? == "commit",
            "invalid base snapshot"
        );
        Ok(Self { _temp: temp, repo })
    }
    fn add(&self, pack: File, base: &str, sha: &str, scope: &str) -> Result<()> {
        oid(sha)?;
        unpack(&self.repo, pack, Some(MAX_SUBMISSION))?;
        ensure!(
            git(&self.repo, &["cat-file", "-t", sha])? == "commit",
            "submission is not a commit"
        );
        check_scope(&self.repo, base, sha, scope)
    }
    fn submitted(store: &Path, base: &str, sha: &str, scope: &str) -> Result<Self> {
        let scratch = Self::new(store, base)?;
        scratch.add(
            regular_file(&store.join("submitted.pack"))?,
            base,
            sha,
            scope,
        )?;
        Ok(scratch)
    }
}
pub fn accept_submission(
    store: &Path,
    upload: &Path,
    base: &str,
    sha: &str,
    scope: &str,
) -> Result<()> {
    let scratch = Scratch::new(store, base)?;
    scratch.add(regular_file(upload)?, base, sha, scope)?;
    // Strip unrelated objects before sealing the submitted delta.
    let sealed = tempfile::NamedTempFile::new_in(store)?;
    export(&scratch.repo, sha, Some(base), sealed.as_file())?;
    ensure!(
        sealed.as_file().metadata()?.len() <= MAX_SUBMISSION,
        "canonical submission exceeds 256 MiB"
    );
    sealed.persist(store.join("submitted.pack"))?;
    Ok(())
}

pub fn verify_snapshot(
    store: &Path,
    base: &str,
    sha: &str,
    scope: &str,
    diff: bool,
) -> Result<Option<String>> {
    let scratch = Scratch::submitted(store, base, sha, scope)?;
    if !diff {
        return Ok(None);
    }
    let raw = capture(
        command(&scratch.repo).args([
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--text",
            base,
            sha,
            "--",
        ]),
        "render reviewed diff (split larger changes)",
        MAX_DIFF,
    )?;
    let mut safe = String::new();
    for chunk in raw.utf8_chunks() {
        for c in chunk.valid().chars() {
            if c == '\\' {
                safe.push_str("\\\\");
            } else if c != '\n'
                && (c.is_control()
                    || matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
            {
                safe.extend(c.escape_default());
            } else {
                safe.push(c);
            }
        }
        for b in chunk.invalid() {
            safe.push_str(&format!("\\x{b:02x}"));
        }
    }
    Ok(Some(safe))
}

fn records(buf: &[u8]) -> impl Iterator<Item = &[u8]> {
    buf.split(|b| *b == 0).filter(|part| !part.is_empty())
}

#[derive(Debug, PartialEq)]
enum FileEvidence {
    Link(PathBuf),
    File { digest: [u8; 32], executable: bool },
}

#[derive(Debug)]
pub struct Promotion {
    commit: String,
    pack: File,
    files: Vec<(PathBuf, FileEvidence)>,
}
impl Promotion {
    pub(super) fn check_untracked_collisions(&self, repo: &Path) -> Result<()> {
        // No exclusion patterns: this intentionally includes ignored files.
        // The directory pass also sees empty directories without misclassifying
        // a directory containing only tracked files as untracked.
        let leaves = bytes(repo, ["ls-files", "--others", "-z"])?;
        let dirs = bytes(repo, ["ls-files", "--others", "--directory", "-z"])?;
        if leaves.is_empty() && dirs.is_empty() {
            return Ok(());
        }
        let cfg = git(
            repo,
            &[
                "config",
                "--type=bool",
                "--default",
                "false",
                "--get",
                "core.ignoreCase",
            ],
        )?;
        let key = |s: &str| -> PathBuf {
            if cfg == "true" {
                s.to_ascii_lowercase().into()
            } else {
                s.into()
            }
        };
        let paths = |raw: &[u8], directories: bool| -> Result<BTreeSet<PathBuf>> {
            records(raw)
                .filter(|p| !directories || p.ends_with(b"/"))
                .map(|p| {
                    Ok(key(std::str::from_utf8(p)
                        .context("cannot verify a non-UTF-8 untracked operator path")?
                        .trim_end_matches('/')))
                })
                .collect()
        };
        let occupied = paths(&leaves, false)?;
        let directories = paths(&dirs, true)?;
        let parents: BTreeSet<_> = occupied
            .iter()
            .flat_map(|p| p.ancestors().skip(1))
            .collect();
        for (path, _) in &self.files {
            let candidate = key(path.to_str().context("non-UTF-8 submitted path")?);
            ensure!(
                !parents.contains(candidate.as_path())
                    && !directories.contains(&candidate)
                    && !candidate.ancestors().any(|p| occupied.contains(p)),
                "untracked operator path at {path:?} would be overwritten; move it before retrying"
            );
        }
        Ok(())
    }
    pub(super) fn verify_for_publication(self, repo: &Path, base: &str, sha: &str) -> Result<()> {
        ensure!(
            self.commit == sha,
            "promotion does not match the tested commit"
        );
        import_pack(repo, self.pack)?;
        let changed = bytes(
            repo,
            [
                "diff",
                "--name-only",
                "--no-ext-diff",
                "--no-renames",
                "-z",
                base,
                sha,
                "--",
            ],
        )?;
        let changed = records(&changed)
            .map(|p| std::str::from_utf8(p).map(Path::new))
            .collect::<std::result::Result<BTreeSet<_>, _>>()?;
        // Use the target's checkout rules and filesystem, but never its real
        // index or working files. Git's export prefix must end in a slash.
        let preview = tempfile::Builder::new()
            .prefix(".brigade-publish-")
            .tempdir_in(repo)?;
        let tree = preview.path().join("tree");
        fs::create_dir(&tree)?;
        let name = preview
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .context("invalid checkout preview path")?;
        let prefix = format!("--prefix={name}/tree/");
        let index = format!("{name}/index");
        let cmd = || {
            let mut c = command(repo);
            c.env("GIT_INDEX_FILE", &index);
            c
        };
        capture(
            cmd().args(["read-tree", sha]),
            "prepare target checkout preview",
            1024,
        )?;
        capture(
            cmd().args(["checkout-index", "--all", &prefix]),
            "materialize target checkout preview",
            1024,
        )?;
        for (path, expected) in &self.files {
            // A fast-forward does not necessarily rewrite unchanged files.
            let actual = if changed.contains(path.as_path()) {
                &tree
            } else {
                repo
            };
            ensure!(&evidence(actual,path).with_context(||format!("verify target checkout at {path:?}"))?==expected,
                "target materializes {path:?} differently from the tested checkout; refusing publication");
        }
        // Surface cleanup errors before fast-forwarding.
        preview.close()?;
        Ok(())
    }
}
fn evidence(root: &Path, path: &Path) -> Result<FileEvidence> {
    for parent in path.ancestors().skip(1) {
        let m = fs::symlink_metadata(root.join(parent))?;
        ensure!(
            m.is_dir() && !reparse_point(&m),
            "gate replaced a tracked directory"
        );
    }
    let path = root.join(path);
    if fs::symlink_metadata(&path)?.is_symlink() {
        return Ok(FileEvidence::Link(fs::read_link(path)?));
    }
    let mut file = regular_file(&path)?;
    #[cfg(unix)]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        file.metadata()?.permissions().mode() & 0o100 != 0
    };
    #[cfg(not(unix))]
    let executable = false;
    let mut h = Sha256::new();
    io::copy(&mut file, &mut h)?;
    Ok(FileEvidence::File {
        digest: h.finalize().into(),
        executable,
    })
}
fn tracked_files(repo: &Path, sha: &str, checkout: &Path) -> Result<Vec<(PathBuf, FileEvidence)>> {
    let tree = bytes(repo, ["ls-tree", "-r", "-z", sha])?;
    records(&tree)
        .map(|entry| {
            let tab = entry
                .iter()
                .position(|b| *b == b'\t')
                .context("invalid Git tree entry")?;
            ensure!(
                !entry.starts_with(b"160000 "),
                "isolated gates do not support Git submodules"
            );
            let name = std::str::from_utf8(&entry[tab + 1..]).context("non-UTF-8 tracked path")?;
            let path = PathBuf::from(name);
            ensure!(
                !name.contains('\\')
                    && path.components().all(|c| matches!(c, Component::Normal(_))),
                "nonportable tracked path"
            );
            let state = evidence(checkout, &path)?;
            Ok((path, state))
        })
        .collect()
}

/// Where the files that QA tested come from. Both are repositories that agents cannot change.
pub enum Tested<'a> {
    Published(&'a Path),
    Submitted(Change<'a>),
}
/// One submitted change: its snapshot folder, the commit it started from, and its result.
#[derive(Clone, Copy)]
pub struct Change<'a> {
    pub store: &'a Path,
    pub base: &'a str,
    pub sha: &'a str,
    pub scope: &'a str,
}
/// Create a checkout of one commit from a trusted repository.
fn materialize(source: &Path, sha: &str, dest: &Path) -> Result<()> {
    init(dest, sha, false)?;
    let full = tempfile::tempfile()?;
    export(source, sha, None, &full)?;
    import_pack(dest, full)?;
    Ok(())
}
/// Check that a worker still has the exact files of `sha`. No Git process reads the worker
/// checkout, whose configuration is not trusted.
pub fn verify_unchanged(source: Tested<'_>, sha: &str, checkout: &Path) -> Result<()> {
    let lease = GateCheckout::temporary()?;
    let clean = lease.path();
    match source {
        Tested::Published(repo) => materialize(repo, sha, clean)?,
        Tested::Submitted(c) => {
            let scratch = Scratch::submitted(c.store, c.base, c.sha, c.scope)?;
            materialize(&scratch.repo, sha, clean)?;
        }
    }
    git(clean, &["checkout", "--quiet", "--detach", sha])?;
    check_materializable(clean)?;
    for (path, expected) in tracked_files(clean, sha, clean)? {
        ensure!(
            evidence(checkout, &path).is_ok_and(|actual| actual == expected),
            "{path:?} differs from commit {sha}; restore it and repeat the test"
        );
    }
    Ok(())
}

fn worker_checkout(dest: &Path, task: i64, sha: &str) -> Result<()> {
    git(dest, &["config", "--local", "user.name", "Brigade worker"])?;
    git(
        dest,
        &["config", "--local", "user.email", "brigade@localhost"],
    )?;
    let branch = format!("brigade/t-{task}");
    git(dest, &["checkout", "--quiet", "-b", &branch, sha])?;
    check_materializable(dest)
}
/// Give QA the submitted commit before it is merged.
pub fn prepare_review(change: Change<'_>, dest: &Path, task: i64) -> Result<()> {
    let scratch = Scratch::submitted(change.store, change.base, change.sha, change.scope)?;
    materialize(&scratch.repo, change.sha, dest)?;
    worker_checkout(dest, task, change.sha)
}
/// Let a developer continue from a rejected commit. The next submission still starts at the
/// original base, so its scope and tests cover the whole change.
pub fn prepare_correction(
    previous: Change<'_>,
    dest: &Path,
    store: &Path,
    task: i64,
) -> Result<()> {
    prepare_review(previous, dest, task)?;
    fs::create_dir(store).context("create a new object snapshot")?;
    let mut base = regular_file(&previous.store.join("base.pack"))?;
    let mut copy = tempfile::NamedTempFile::new_in(store)?;
    io::copy(&mut base, copy.as_file_mut())?;
    copy.persist_noclobber(store.join("base.pack"))?;
    Ok(())
}

/// Make the commits of a conflicting change available in a checkout of the new target head.
pub fn offer_previous(previous: Change<'_>, dest: &Path) -> Result<()> {
    unpack(
        dest,
        regular_file(&previous.store.join("submitted.pack"))?,
        Some(MAX_SUBMISSION),
    )?;
    git(dest, &["update-ref", "refs/brigade/previous", previous.sha])?;
    Ok(())
}

/// A change that was replayed on a newer commit of its target branch.
#[derive(Debug)]
pub enum Moved {
    Clean {
        base: String,
        sha: String,
        stamp: String,
        /// Both sides changed one of these files, so an earlier QA result may not apply.
        shared: Vec<String>,
    },
    Conflict {
        base: String,
        files: Vec<String>,
    },
}
fn changed_files(repo: &Path, from: &str, to: &str) -> Result<BTreeSet<String>> {
    let names = bytes(
        repo,
        [
            "diff",
            "--no-ext-diff",
            "--name-only",
            "--no-renames",
            "-z",
            from,
            to,
            "--",
        ],
    )?;
    records(&names)
        .map(|n| Ok(std::str::from_utf8(n).context("non-UTF-8 path")?.to_owned()))
        .collect()
}
/// The files that a submission changes.
pub fn submission_files(change: Change<'_>) -> Result<Vec<String>> {
    let scratch = Scratch::submitted(change.store, change.base, change.sha, change.scope)?;
    let files = changed_files(&scratch.repo, change.base, change.sha)?;
    Ok(files.into_iter().collect())
}
/// The patch of a published change, limited in size.
pub fn published_patch(repo: &Path, base: &str, sha: &str, limit: usize) -> Result<String> {
    let args = [
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        base,
        sha,
        "--",
    ];
    let patch = String::from_utf8_lossy(&bytes(repo, args)?).into_owned();
    let cut = patch
        .char_indices()
        .map(|c| c.0)
        .take_while(|i| *i <= limit)
        .last();
    Ok(match cut {
        Some(cut) if patch.len() > limit => format!(
            "{}\n[The patch is longer. Read the files for the rest.]",
            &patch[..cut]
        ),
        _ => patch,
    })
}
/// Copy the files of one commit, without history, for agents that only read. Returns false if the
/// files are larger than `limit` bytes.
pub fn copy_files(repo: &Path, sha: &str, dest: &Path, limit: u64) -> Result<bool> {
    let sizes = bytes(repo, ["ls-tree", "-r", "-l", "-z", sha])?;
    let total: u64 = records(&sizes)
        .filter_map(|r| {
            let head = r.split(|b| *b == b'\t').next()?;
            let size = head.rsplit(|b| *b == b' ').next()?;
            std::str::from_utf8(size).ok()?.parse::<u64>().ok()
        })
        .sum();
    if total > limit {
        return Ok(false);
    }
    fs::create_dir_all(dest)?;
    let temp = tempfile::tempdir()?;
    let mut prefix = dest.canonicalize()?.into_os_string();
    prefix.push("/");
    let mut option = std::ffi::OsString::from("--prefix=");
    option.push(&prefix);
    let git = || {
        let mut c = command(repo);
        c.env("GIT_INDEX_FILE", temp.path().join("index"));
        c
    };
    capture(
        git().args(["read-tree", sha]),
        "read files for a planner",
        1024,
    )?;
    capture(
        git().args(["checkout-index", "--all"]).arg(option),
        "copy files for a planner",
        1024,
    )?;
    Ok(true)
}
/// Apply `from..to` to the head of a target branch in a private repository, and save the result
/// as a new submission in `store`. The target repository does not change.
fn replay(
    scratch: &Scratch,
    target: &Path,
    branch: &str,
    (from, to): (&str, &str),
    message: &str,
    store: &Path,
) -> Result<Moved> {
    let stamp = target_stamp(target, branch)?;
    let head = super::base(target, branch)?;
    let seed = tempfile::tempfile()?;
    export(target, &head, None, &seed)?;
    import_pack(&scratch.repo, seed.try_clone()?)?;
    let mut out = tempfile::tempfile()?;
    let code = run_git_status(
        command(&scratch.repo).args([
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
            &format!("--merge-base={from}"),
            &head,
            to,
        ]),
        &out,
        "replay a change on the target branch",
        Some(1024 * 1024),
        &[0, 1],
    )?;
    out.rewind()?;
    let mut result = Vec::new();
    out.read_to_end(&mut result)?;
    let mut fields = records(&result).map(|f| String::from_utf8_lossy(f).into_owned());
    let tree = fields.next().context("missing replayed tree")?;
    if code == 1 {
        return Ok(Moved::Conflict {
            base: head,
            files: fields.collect(),
        });
    }
    ensure!(
        tree != git(&scratch.repo, &["rev-parse", &format!("{head}^{{tree}}")])?,
        "the target branch already contains this change"
    );
    let sha = git(
        &scratch.repo,
        &[
            "-c",
            "user.name=Brigade worker",
            "-c",
            "user.email=brigade@localhost",
            "commit-tree",
            &tree,
            "-p",
            &head,
            "-m",
            message,
        ],
    )?;
    let ours = changed_files(&scratch.repo, from, to)?;
    let theirs = changed_files(&scratch.repo, from, &head)?;
    fs::create_dir_all(store.parent().context("missing snapshot parent")?)?;
    fs::create_dir(store).context("create a new object snapshot")?;
    let base = tempfile::NamedTempFile::new_in(store)?;
    export(&scratch.repo, &head, None, base.as_file())?;
    base.persist_noclobber(store.join("base.pack"))?;
    let delta = tempfile::NamedTempFile::new_in(store)?;
    export(&scratch.repo, &sha, Some(&head), delta.as_file())?;
    delta.persist_noclobber(store.join("submitted.pack"))?;
    Ok(Moved::Clean {
        base: head,
        sha,
        stamp,
        shared: ours.intersection(&theirs).cloned().collect(),
    })
}
/// Move a submission to the current head of its target branch.
pub fn restack(change: Change<'_>, target: &Path, branch: &str, store: &Path) -> Result<Moved> {
    let scratch = Scratch::submitted(change.store, change.base, change.sha, change.scope)?;
    let range = format!("{}..{}", change.base, change.sha);
    // The replay is one commit. Keep every message, newest first.
    let message = git(&scratch.repo, &["log", "--format=%B", &range])?;
    let span = (change.base, change.sha);
    replay(&scratch, target, branch, span, message.trim(), store)
}
/// Build a submission that takes a merged change back.
pub fn revert(
    target: &Path,
    branch: &str,
    (base, sha): (&str, &str),
    message: &str,
    store: &Path,
) -> Result<Moved> {
    let temp = tempfile::tempdir()?;
    let repo = temp.path().join("objects.git");
    init(&repo, sha, true)?;
    let scratch = Scratch { _temp: temp, repo };
    let seed = tempfile::tempfile()?;
    export(target, sha, None, &seed)?;
    import_pack(&scratch.repo, seed.try_clone()?)?;
    replay(&scratch, target, branch, (sha, base), message, store)
}

/// Prepare the promotion pack and manifest before handing control to the gate.
/// After executing test code, no Git process reads the gate's metadata or attributes.
#[derive(Clone)]
pub struct GateCheckout {
    _directory: Arc<tempfile::TempDir>,
    path: PathBuf,
}
impl GateCheckout {
    pub fn temporary() -> Result<Self> {
        let directory = Arc::new(tempfile::tempdir()?);
        Ok(Self {
            path: directory.path().join("gate"),
            _directory: directory,
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}

pub fn test_commit(
    store: &Path,
    base: &str,
    sha: &str,
    scope: &str,
    check: impl FnOnce(&GateCheckout) -> Result<()>,
) -> Result<Promotion> {
    let lease = GateCheckout::temporary()?;
    let checkout = lease.path();
    init(checkout, sha, false)?;
    let promotion = tempfile::tempfile()?;
    let files = {
        let scratch = Scratch::submitted(store, base, sha, scope)?;
        let full = tempfile::tempfile()?;
        export(&scratch.repo, sha, None, &full)?;
        import_pack(checkout, full)?;
        git(checkout, &["checkout", "--quiet", "--detach", sha])?;
        check_materializable(checkout)?;
        export(&scratch.repo, sha, Some(base), &promotion)?;
        tracked_files(&scratch.repo, sha, checkout)?
    };
    check(&lease)?;
    let gitdir = checkout.join(".git");
    let m = fs::symlink_metadata(&gitdir)?;
    ensure!(
        m.is_dir() && !reparse_point(&m),
        "gate replaced its repository metadata"
    );
    let mut head = Vec::new();
    regular_file(&gitdir.join("HEAD"))?
        .take(67)
        .read_to_end(&mut head)?;
    ensure!(
        head.strip_suffix(b"\n") == Some(sha.as_bytes()),
        "gate moved the tested HEAD"
    );
    for (path, expected) in &files {
        ensure!(
            &evidence(checkout, path).with_context(|| format!("verify tracked file {path:?}"))?
                == expected,
            "gate modified tracked files: {path:?}"
        );
    }
    Ok(Promotion {
        commit: sha.into(),
        pack: promotion,
        files,
    })
}
