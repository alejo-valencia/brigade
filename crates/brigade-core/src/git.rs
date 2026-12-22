use anyhow::{bail, ensure, Context, Result};
use std::{
    ffi::{OsStr, OsString},
    path::Path,
    process::{Command, Stdio},
};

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

fn command(dir: &Path) -> Command {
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
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgSign=false",
        ]);
    cmd.env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null());
    cmd
}

fn bytes(dir: &Path, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<Vec<u8>> {
    let out = command(dir).args(args).output().context("launch git")?;
    ensure!(
        out.status.success(),
        "git in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(out.stdout)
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

pub fn worktree(repo: &Path, dest: &Path, task: i64, sha: &str) -> Result<()> {
    std::fs::create_dir_all(dest.parent().context("worktree parent")?)?;
    bytes(
        repo,
        [
            OsString::from("worktree"),
            "add".into(),
            "-b".into(),
            format!("brigade/t-{task}").into(),
            // Canonical Windows paths can start with \\?\, which Git for Windows
            // misinterprets as a UNC server when creating a linked worktree.
            dunce::simplified(dest).as_os_str().into(),
            sha.into(),
        ],
    )?;
    Ok(())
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

/// Compare path components, not string prefixes. A rename checks both names.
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
                valid_scope(name)
                    && (scope == "."
                        || name == scope
                        || name.strip_prefix(scope).is_some_and(|s| s.starts_with('/'))),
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

/// Test an independent checkout of the submitted object, never the developer's checkout.
pub fn test_commit(repo: &Path, sha: &str, check: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dest = temp.path().join("gate");
    bytes(
        repo,
        [
            OsStr::new("worktree"),
            "add".as_ref(),
            "--detach".as_ref(),
            dunce::simplified(&dest).as_os_str(),
            sha.as_ref(),
        ],
    )?;
    let checked = check(&dest);
    let head = git(&dest, &["rev-parse", "HEAD"]);
    let tracked = git(&dest, &["diff", "--quiet", "HEAD", "--"]);
    bytes(
        repo,
        [
            OsStr::new("worktree"),
            "remove".as_ref(),
            "--force".as_ref(),
            dunce::simplified(&dest).as_os_str(),
        ],
    )?;
    checked?;
    ensure!(
        head? == sha && tracked.is_ok(),
        "gate modified the commit or tracked files"
    );
    Ok(())
}

pub fn fast_forward(repo: &Path, target: &str, start: &str, sha: &str) -> Result<()> {
    ensure!(
        branch(repo)? == target,
        "check out the target branch {target} first"
    );
    ensure!(
        base(repo, target)? == start,
        "target moved; create a new task against the new base"
    );
    clean(repo)?;
    git(repo, &["merge", "--ff-only", "--no-edit", sha])?;
    if git(repo, &["rev-parse", "HEAD"])? != sha {
        bail!("target changed concurrently; inspect the repository before retrying");
    }
    Ok(())
}
