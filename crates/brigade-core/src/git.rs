use anyhow::{bail, ensure, Context, Result};
use std::{
    ffi::OsStr,
    fs::File,
    io::{Read, Seek},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

mod transfer;
pub use transfer::{
    accept_submission, check_supported, copy_files, export_submission, offer_previous,
    prepare_correction, prepare_review, prepare_task, published_patch, restack, revert,
    settings_stamp, submission_files, test_commit, verify_snapshot, verify_target,
    verify_unchanged, Change, GateCheckout, Moved, Promotion, Tested,
};

pub const NULL_CONFIG: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };
pub const HOST_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "TMP",
    "TEMP",
    "TMPDIR",
    "USERPROFILE",
    "SystemRoot",
    "WINDIR",
    "ComSpec",
    "SystemDrive",
    "PATHEXT",
    "LOCALAPPDATA",
    "APPDATA",
    "HOMEDRIVE",
    "HOMEPATH",
    "SHELL",
];

fn base_command(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.env_clear();
    for name in HOST_ENV {
        if let Some(v) = std::env::var_os(name) {
            cmd.env(name, v);
        }
    }
    cmd.arg("--no-replace-objects")
        .arg("-C")
        .arg(dunce::simplified(dir))
        .args([
            "--no-pager",
            "--config-env=core.hooksPath=BRIGADE_EMPTY_HOOKS",
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    cmd
}

fn command(dir: &Path) -> Command {
    let mut cmd = base_command(dir);
    cmd.args(["-c", "core.fsmonitor=false"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", NULL_CONFIG)
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .arg("-c")
        .arg(format!("core.attributesFile={NULL_CONFIG}"))
        .args([
            "-c",
            "submodule.recurse=false",
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
        ]);
    cmd
}

fn run_git(cmd: &mut Command, out: &File, operation: &str, limit: Option<u64>) -> Result<()> {
    run_git_status(cmd, out, operation, limit, &[0]).map(|_| ())
}
/// Some Git commands report an expected result, such as a conflict, with an exit code.
fn run_git_status(
    cmd: &mut Command,
    out: &File,
    operation: &str,
    limit: Option<u64>,
    expected: &[i32],
) -> Result<i32> {
    let hooks = tempfile::tempdir()?;
    let mut err = tempfile::tempfile()?;
    let mut child = cmd
        .env("BRIGADE_EMPTY_HOOKS", dunce::simplified(hooks.path()))
        .stdout(out.try_clone()?)
        .stderr(err.try_clone()?)
        .spawn()
        .with_context(|| format!("launch Git: {operation}"))?;
    let deadline = Instant::now() + Duration::from_secs(120);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if let Some(max) = limit {
            if out.metadata()?.len() > max {
                child.kill()?;
                child.wait()?;
                bail!("{operation}: output exceeds {max} bytes");
            }
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            bail!("{operation}: Git timed out after 120 seconds")
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    if let Some(max) = limit {
        ensure!(
            out.metadata()?.len() <= max,
            "{operation}: output exceeds {max} bytes"
        );
    }
    let code = status.code().unwrap_or(-1);
    if !expected.contains(&code) {
        err.rewind()?;
        let mut msg = Vec::new();
        err.take(8192).read_to_end(&mut msg)?;
        bail!(
            "{operation} ({status}): {}",
            String::from_utf8_lossy(&msg).trim()
        )
    }
    Ok(code)
}

fn capture(cmd: &mut Command, operation: &str, limit: u64) -> Result<Vec<u8>> {
    let mut file = tempfile::tempfile()?;
    run_git(cmd, &file, operation, Some(limit))?;
    file.rewind()?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    Ok(data)
}
fn bytes(dir: &Path, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<Vec<u8>> {
    capture(
        command(dir).args(args),
        &format!("git in {}", dir.display()),
        64 * 1024 * 1024,
    )
}

pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(bytes(dir, args)?)?.trim_end().to_owned())
}

pub fn config_commit(dir: &Path, paths: &[&str], message: &str) -> Result<()> {
    bytes(dir, ["add", "--"].into_iter().chain(paths.iter().copied()))?;
    bytes(
        dir,
        [
            "-c",
            "user.name=Brigade",
            "-c",
            "user.email=brigade@localhost",
            "commit",
            "--only",
            "-m",
            message,
            "--",
        ]
        .into_iter()
        .chain(paths.iter().copied()),
    )?;
    Ok(())
}

pub fn branch(dir: &Path) -> Result<String> {
    git(dir, &["symbolic-ref", "--short", "HEAD"])
        .context("select a local branch for this repository")
}

pub fn base(dir: &Path, target: &str) -> Result<String> {
    git(
        dir,
        &[
            "rev-parse",
            "--verify",
            &format!("refs/heads/{target}^{{commit}}"),
        ],
    )
}

pub fn valid_scope(scope: &str) -> bool {
    scope == "."
        || (!scope.is_empty()
            && !scope.contains(['\\', ':', '\0'])
            && scope
                .split('/')
                .all(|p| !p.is_empty() && p != "." && p != ".." && !protected(p)))
}

fn protected(part: &str) -> bool {
    matches!(
        part.trim_end_matches([' ', '.'])
            .to_ascii_lowercase()
            .as_str(),
        ".git" | ".brigade" | ".claude" | ".github" | ".gitmodules" | ".gitattributes"
    )
}

/// Compare path components, not string prefixes.
pub fn in_scope(scope: &str, path: &str) -> bool {
    valid_scope(path)
        && (scope == "."
            || path == scope
            || path.strip_prefix(scope).is_some_and(|s| s.starts_with('/')))
}

/// A rename checks both names.
pub fn check_scope(repo: &Path, start: &str, sha: &str, scope: &str) -> Result<()> {
    ensure!(valid_scope(scope), "invalid scope: {scope}");
    git(repo, &["merge-base", "--is-ancestor", start, sha])
        .context("candidate does not descend from its assigned base")?;
    ensure!(start != sha, "no commit to submit");
    let changes = bytes(
        repo,
        [
            "diff",
            "--no-ext-diff",
            "--name-only",
            "-z",
            "--no-renames",
            start,
            sha,
            "--",
        ],
    )?;
    ensure!(!changes.is_empty(), "candidate has no file changes");
    // A fast-forward publishes history, not just the final diff. A later revert
    // must not conceal an out-of-scope change in an intermediate commit.
    let commits = git(
        repo,
        &[
            "rev-list",
            "--parents",
            "--max-count=129",
            &format!("{start}..{sha}"),
        ],
    )?;
    ensure!(
        commits.lines().count() <= 128,
        "more than 128 commits; squash the task before submitting"
    );
    for entry in commits.lines() {
        let ids: Vec<_> = entry.split_whitespace().collect();
        ensure!(ids.len() == 2, "only linear task history can merge");
        let files = bytes(
            repo,
            [
                "diff",
                "--no-ext-diff",
                "--name-only",
                "-z",
                "--no-renames",
                ids[1],
                ids[0],
                "--",
            ],
        )?;
        for name in files.split(|b| *b == 0).filter(|n| !n.is_empty()) {
            let name = std::str::from_utf8(name).context("cannot verify a non-UTF-8 path")?;
            ensure!(
                in_scope(scope, name),
                "outside task scope or protected: {name:?}"
            );
        }
    }
    Ok(())
}

pub fn clean(dir: &Path) -> Result<()> {
    ensure!(
        bytes(
            dir,
            ["status", "--porcelain=v1", "-z", "--untracked-files=all"]
        )?
        .is_empty(),
        "uncommitted files in {}; commit or preserve them before continuing",
        dir.display()
    );
    Ok(())
}

pub fn check_target_head(repo: &Path, target: &str, start: &str) -> Result<()> {
    ensure!(
        branch(repo)? == target,
        "check out the target branch {target} first"
    );
    ensure!(
        base(repo, target)? == start,
        "target moved; create a new task against the new base"
    );
    Ok(())
}

pub fn fast_forward(
    repo: &Path,
    target: &str,
    start: &str,
    sha: &str,
    stamp: &str,
    promotion: Promotion,
    begin_publication: impl FnOnce() -> Result<()>,
) -> Result<()> {
    check_target_head(repo, target, start)?;
    verify_target(repo, target, stamp)?;
    clean(repo)?;
    promotion.check_untracked_collisions(repo)?;
    promotion.verify_for_publication(repo, start, sha)?;
    check_target_head(repo, target, start)?;
    verify_target(repo, target, stamp)?;
    clean(repo)?;
    // Everything above is preflight: objects can be imported, but neither the
    // operator's branch nor its working files have been changed.
    begin_publication()?;
    git(
        repo,
        &[
            "merge",
            "--ff-only",
            "--no-edit",
            "--no-overwrite-ignore",
            sha,
        ],
    )?;
    if git(repo, &["rev-parse", "HEAD"])? != sha {
        bail!("target changed concurrently; inspect the repository before retrying");
    }
    Ok(())
}
