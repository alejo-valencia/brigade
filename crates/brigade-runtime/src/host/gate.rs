use super::{Host, MergePlan, Review};
use crate::{drivers, terminal::Session};
use anyhow::{bail, ensure, Context, Result};
use brigade_core::{git, store::State};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

fn executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(windows)]
    {
        path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
            ["exe", "com", "cmd", "bat"]
                .iter()
                .any(|ext| e.eq_ignore_ascii_case(ext))
        })
    }
}

#[derive(Clone, PartialEq, Eq, serde::Serialize)]
pub(super) struct Executable {
    path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    resolved: Option<PathBuf>,
}
fn resolve(program: &str, workspace: &Path) -> Result<Executable> {
    let path = Path::new(program);
    let outside = |p: &Path| -> Result<Executable> {
        ensure!(executable(p), "gate executable is unavailable: {p:?}");
        let resolved = p.canonicalize()?;
        ensure!(
            !p.starts_with(workspace) && !resolved.starts_with(workspace),
            "use a checkout-relative command (./path) to approve code from the submitted commit"
        );
        // Preserve argv[0] for symlinked dispatchers such as rustup's cargo.
        Ok(Executable {
            path: p.to_owned(),
            resolved: Some(resolved),
        })
    };
    if path.is_absolute() {
        return outside(path);
    }
    if path.components().count() > 1 {
        ensure!(
            path.components()
                .all(|c| matches!(c, Component::CurDir | Component::Normal(_)))
                && !path
                    .components()
                    .any(|c| matches!(c,Component::Normal(p) if p.eq_ignore_ascii_case(".git"))),
            "gate executable must stay in its checkout"
        );
        return Ok(Executable {
            path: path.to_owned(),
            resolved: None,
        });
    }
    ensure!(
        matches!(path.components().next(), Some(Component::Normal(_))),
        "invalid gate executable"
    );
    let search = std::env::var_os("PATH").context("no PATH for gate executable")?;
    for dir in std::env::split_paths(&search).filter(|dir| dir.is_absolute()) {
        let p = dir.join(program);
        if executable(&p) {
            return outside(&p);
        }
        #[cfg(windows)]
        if p.extension().is_none() {
            for ext in ["exe", "com", "cmd", "bat"] {
                let p = p.with_extension(ext);
                if executable(&p) {
                    return outside(&p);
                }
            }
        }
    }
    bail!("gate executable {program:?} not found in an absolute PATH entry")
}

impl MergePlan {
    fn check_target(&self) -> Result<()> {
        git::verify_target(&self.target, &self.branch, &self.target_stamp)?;
        ensure!(
            git::base(&self.target, &self.branch)? == self.base,
            "target moved; re-plan the task"
        );
        Ok(())
    }
}

pub(super) fn inspect(
    shared: &Arc<Mutex<Host>>,
    mut h: MutexGuard<Host>,
    task: i64,
    diff: bool,
    pid: u32,
) -> Result<Value> {
    let (plan, _) = h.candidate(task)?;
    ensure!(
        h.checking.insert(task),
        "another gate or review is in progress"
    );
    let workspace = h.ws.root.clone();
    drop(h);
    let checked = (|| -> Result<_> {
        plan.check_target()?;
        let exe = resolve(&plan.gate[0], &workspace)?;
        let patch =
            git::verify_snapshot(&plan.snapshot, &plan.base, &plan.commit, &plan.scope, diff)?;
        Ok((exe, patch))
    })();
    let mut h = shared.lock().expect("host lock");
    h.checking.remove(&task);
    let (executable, patch) = checked.inspect_err(|e| {
        if let Err(log) = h.db.event(task, "review.rejected", &format!("{e:#}")) {
            eprintln!("record review rejection: {log:#}")
        }
    })?;
    ensure!(
        !h.closing && h.candidate(task)?.0 == plan,
        "submission changed during review"
    );
    let review = Review {
        review: uuid::Uuid::new_v4().to_string(),
        executable,
        plan,
    };
    h.db.event(
        task,
        "review.issued",
        &json!({"operator_pid":pid,"review":review}).to_string(),
    )?;
    let mut response = serde_json::to_value(&review)?;
    if let Some(patch) = patch {
        response["diff"] = Value::String(patch);
    }
    h.reviews.insert(task, review);
    Ok(response)
}

fn run(
    shared: &Arc<Mutex<Host>>,
    plan: &MergePlan,
    program: &Executable,
    checkout: &Path,
) -> Result<()> {
    let exe = if let Some(expected) = &program.resolved {
        ensure!(
            program.path.canonicalize()? == *expected,
            "gate executable changed after review"
        );
        program.path.clone()
    } else {
        let path = checkout.join(&program.path);
        let p = path
            .canonicalize()
            .context("locate reviewed in-tree gate executable")?;
        let root = checkout.canonicalize()?;
        ensure!(
            p.starts_with(&root) && !p.starts_with(root.join(".git")) && executable(&p),
            "gate program is not an executable inside the checked commit"
        );
        path
    };
    let mut cmd = portable_pty::CommandBuilder::new(exe);
    drivers::minimal_env(&mut cmd);
    for (key, value) in [
        ("CI", "true"),
        ("TERM", "dumb"),
        ("PAGER", "cat"),
        ("GIT_PAGER", "cat"),
    ] {
        cmd.env(key, value);
    }
    cmd.args(&plan.gate[1..]);
    cmd.cwd(checkout);
    let limit = {
        let mut h = shared.lock().expect("host lock");
        ensure!(
            !h.closing && h.db.task(plan.task)?.state == State::Submitted,
            "submission withdrawn or host stopping"
        );
        h.gates
            .insert(plan.task, Session::spawn(cmd, String::new(), None)?);
        Duration::from_secs(u64::from(h.cfg.max_minutes) * 60)
    };
    let result = (|| {
        loop {
            let mut h = shared.lock().expect("host lock");
            let gate = h
                .gates
                .get_mut(&plan.task)
                .context("gate no longer running")?;
            if let Some(status) = gate.exited()? {
                ensure!(
                    status.success(),
                    "test gate {:?} failed ({}): {}",
                    program.path,
                    status.exit_code(),
                    gate.tail()
                );
                break;
            }
            ensure!(gate.since.elapsed() < limit, "test gate timed out");
            drop(h);
            std::thread::sleep(Duration::from_millis(40));
        }
        Ok(())
    })();
    let session = shared.lock().expect("host lock").gates.remove(&plan.task);
    drop(session);
    result
}

pub(super) fn publish(
    shared: &Arc<Mutex<Host>>,
    plan: &MergePlan,
    approved: &Executable,
    pid: u32,
) -> Result<()> {
    plan.check_target()?;
    let workspace = shared.lock().expect("host lock").ws.root.clone();
    ensure!(
        resolve(&plan.gate[0], &workspace)? == *approved,
        "gate executable changed; obtain a fresh review"
    );
    let promotion = git::test_commit(
        &plan.snapshot,
        &plan.base,
        &plan.commit,
        &plan.scope,
        |checkout| run(shared, plan, approved, checkout),
    )?;
    let repo_key = plan.target.canonicalize()?;
    let lock = shared
        .lock()
        .expect("host lock")
        .publish_locks
        .entry(repo_key)
        .or_default()
        .clone();
    let _repo = lock.lock().expect("repository publication lock");
    plan.check_target()?;
    git::clean(&plan.target)?;
    {
        // Only the state transition is global. Cancel can win until this point;
        // after it wins, no thread can approve the fast-forward.
        let mut h = shared.lock().expect("host lock");
        ensure!(
            !h.closing && h.candidate(plan.task)?.0 == *plan,
            "reviewed plan changed before publication"
        );
        h.db.change(
            plan.task,
            &[State::Submitted],
            State::Publishing,
            &format!("gate passed; operator PID {pid} authorized publication"),
            None,
        )?;
    }
    git::fast_forward(
        &plan.target,
        &plan.branch,
        &plan.base,
        &plan.commit,
        &plan.target_stamp,
        promotion,
    )
}
