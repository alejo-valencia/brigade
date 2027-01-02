//! The Git worktree of a ticket: how it starts, how its work gets into the target branch, and how
//! it goes away.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    /// The folder of the repository of the user.
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    /// The branch that gets the work.
    pub target: String,
    base: String,
}

pub fn git(folder: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .output()
        .context("start git")?;
    let said = String::from_utf8_lossy(&out.stderr);
    ensure!(out.status.success(), "git {}: {}", args[0], said.trim());
    Ok(String::from_utf8_lossy(&out.stdout).trim().into())
}
fn commit(folder: &Path, name: &str) -> Result<String> {
    let name = format!("{name}^{{commit}}");
    git(folder, &["rev-parse", "--verify", "--quiet", &name])
}
pub fn is_repository(folder: &Path) -> bool {
    git(folder, &["rev-parse", "--is-inside-work-tree"]).is_ok_and(|said| said == "true")
}
/// What stopped a merge.
pub enum Stop {
    /// Both sides changed the same lines. These are the files.
    Conflict(String),
    Other(anyhow::Error),
}
impl<E: Into<anyhow::Error>> From<E> for Stop {
    fn from(error: E) -> Self {
        Self::Other(error.into())
    }
}

impl Checkout {
    /// A new branch from the branch that is open in the repository, in a folder of its own.
    pub fn create(repo: &Path, folder: &Path, name: &str) -> Result<Self> {
        let repo: PathBuf = git(repo, &["rev-parse", "--show-toplevel"])?.into();
        let target = git(&repo, &["symbolic-ref", "--short", "--quiet", "HEAD"])
            .context("the repository must be on a branch, because this branch gets the work")?;
        let base = commit(&repo, "HEAD").context("the repository needs a first commit")?;
        let more = (2..).map(|n| format!("{name}-{n}"));
        let mut names = std::iter::once(name.to_owned()).chain(more);
        let free = |name: &String| {
            let known = commit(&repo, &format!("brigade/{name}")).is_ok();
            !known && !folder.join(name).exists()
        };
        let name = names.find(free).context("name the branch")?;
        let (branch, path) = (format!("brigade/{name}"), folder.join(&name));
        let checkout = Self {
            repo,
            path,
            branch,
            target,
            base,
        };
        checkout.open()?;
        Ok(checkout)
    }
    /// Create the folder, unless it is still there.
    pub fn open(&self) -> Result<()> {
        if self.path.is_dir() {
            return Ok(());
        }
        let path = self.path.to_string_lossy();
        // A deleted folder stays registered until this command.
        git(&self.repo, &["worktree", "prune"])?;
        let mut args = vec!["worktree", "add", "--quiet"];
        if commit(&self.repo, &self.branch).is_ok() {
            args.extend([&*path, &self.branch]);
        } else {
            args.extend(["-b", &self.branch, &*path, &self.base]);
        }
        git(&self.repo, &args)?;
        Ok(())
    }
    /// The commits that are not in the target branch yet.
    pub fn commits(&self) -> Result<usize> {
        let range = format!("{}..{}", self.target, self.branch);
        Ok(git(&self.repo, &["rev-list", "--count", &range])?.parse()?)
    }
    /// A merge takes only commits, so nothing else may stay.
    pub fn ensure_clean(&self) -> Result<()> {
        let open = git(&self.path, &["branch", "--show-current"])?;
        ensure!(
            open == self.branch,
            "your checkout must be on its branch {}",
            self.branch
        );
        let files = git(&self.path, &["status", "--porcelain"])?;
        ensure!(
            files.is_empty(),
            "commit these files, or remove them, and then try again:\n{files}"
        );
        Ok(())
    }
    /// Put the commits on top of the newest state of the target branch. Returns false if nothing
    /// was new there.
    pub fn rebase(&self) -> Result<bool, Stop> {
        let args = ["merge-base", "--is-ancestor", &self.target, &self.branch];
        if git(&self.path, &args).is_ok() {
            return Ok(false);
        }
        if let Err(error) = git(&self.path, &["rebase", "--quiet", &self.target]) {
            let files = git(&self.path, &["diff", "--name-only", "--diff-filter=U"])?;
            git(&self.path, &["rebase", "--abort"])?;
            return Err(if files.is_empty() {
                Stop::Other(error)
            } else {
                Stop::Conflict(files)
            });
        }
        Ok(true)
    }
    /// The folder in which the target branch is open.
    pub fn place_of_target(&self) -> Result<Option<PathBuf>> {
        let list = git(&self.repo, &["worktree", "list", "--porcelain"])?;
        let wanted = format!("branch refs/heads/{}", self.target);
        let found = list.split("\n\n").find(|w| w.lines().any(|l| l == wanted));
        let path = found.and_then(|w| w.lines().next()?.strip_prefix("worktree "));
        Ok(path.map(PathBuf::from))
    }
    /// Move the target branch to the end of this branch. The files of the user stay as they are,
    /// and Git refuses this if they are in the way.
    pub fn merge(&self) -> Result<()> {
        if let Some(place) = self.place_of_target()? {
            if let Err(error) = git(&place, &["merge", "--ff-only", "--quiet", &self.branch]) {
                bail!(
                    "{error:#}\n\nThe files of the user in {} are in the way. They belong to the user, so do not change them. Ask with `brigade ask`.",
                    place.display()
                );
            }
            return Ok(());
        }
        let way = format!("{}:{}", self.branch, self.target);
        git(&self.repo, &["fetch", "--quiet", ".", &way])?;
        Ok(())
    }
    /// Remove what nobody needs any more. Git refuses to remove work that would be lost, and then
    /// this says where it is.
    pub fn close(&self) -> Result<Option<String>> {
        if self.path.is_dir() {
            let path = self.path.to_string_lossy();
            if git(&self.repo, &["worktree", "remove", &path]).is_err() {
                return Ok(Some(format!(
                    "The folder {path} stays: it has files without a commit."
                )));
            }
        }
        if commit(&self.repo, &self.branch).is_err() {
            return Ok(None);
        }
        if self.commits()? > 0 {
            return Ok(Some(format!(
                "The branch {} stays: it is not merged.",
                self.branch
            )));
        }
        git(&self.repo, &["branch", "-D", "--quiet", &self.branch])?;
        Ok(None)
    }
}
