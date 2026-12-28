use super::{Host, MergePlan, Review};
use crate::{drivers, terminal::Session};
use anyhow::{bail, ensure, Context, Result};
use brigade_core::{git, store::State};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

pub(super) struct GateSession {
    pub(super) process: Session,
    _checkout: git::GateCheckout,
}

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
        git::check_target_head(&self.target, &self.branch, &self.base)?;
        git::verify_target(&self.target, &self.branch, &self.target_stamp)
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
    checkout: &git::GateCheckout,
) -> Result<()> {
    let cwd = checkout.path();
    let exe = if let Some(expected) = &program.resolved {
        ensure!(
            program.path.canonicalize()? == *expected,
            "gate executable changed after review"
        );
        program.path.clone()
    } else {
        let path = cwd.join(&program.path);
        let p = path
            .canonicalize()
            .context("locate reviewed in-tree gate executable")?;
        let root = cwd.canonicalize()?;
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
    cmd.cwd(cwd);
    let limit = {
        let mut h = shared.lock().expect("host lock");
        ensure!(
            !h.closing && h.db.task(plan.task)?.state == State::Submitted,
            "submission withdrawn or host stopping"
        );
        ensure!(
            !h.gates.contains_key(&plan.task),
            "previous gate still registered"
        );
        h.gates.insert(
            plan.task,
            GateSession {
                process: Session::spawn(cmd, String::new(), None)?,
                _checkout: checkout.clone(),
            },
        );
        Duration::from_secs(u64::from(h.cfg.max_minutes) * 60)
    };
    wait_for_gate(shared, plan.task, &program.path, limit)
}

fn wait_for_gate(
    shared: &Arc<Mutex<Host>>,
    task: i64,
    program: &Path,
    limit: Duration,
) -> Result<()> {
    let result = (|| {
        loop {
            let mut h = shared.lock().expect("host lock");
            let gate = h.gates.get_mut(&task).context("gate no longer running")?;
            if let Some(status) = gate.process.exited()? {
                let tail = if status.success() {
                    String::new()
                } else {
                    gate.process.tail()
                };
                if !h.closing && h.db.task(task)?.state == State::Submitted {
                    h.db.event(
                        task,
                        "gate.exit",
                        &json!({"code":status.exit_code()}).to_string(),
                    )?;
                }
                ensure!(
                    status.success(),
                    "test gate {:?} failed ({}): {}",
                    program,
                    status.exit_code(),
                    tail
                );
                break;
            }
            ensure!(gate.process.since.elapsed() < limit, "test gate timed out");
            drop(h);
            std::thread::sleep(Duration::from_millis(40));
        }
        Ok(())
    })();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !shared.lock().expect("host lock").reap_gate(task)? {
        ensure!(
            Instant::now() < deadline,
            "gate {task} did not terminate; retaining its containment and checkout"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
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
    git::fast_forward(
        &plan.target,
        &plan.branch,
        &plan.base,
        &plan.commit,
        &plan.target_stamp,
        promotion,
        || {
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
            )
        },
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use brigade_core::config::{Driver, Settings, Workspace};

    #[test]
    fn timeout_reaps_containment_before_releasing_the_checkout() -> Result<()> {
        assert_timeout_drains(false)
    }
    #[test]
    fn timeout_keeps_the_gate_until_a_secondary_job_control_group_exits() -> Result<()> {
        assert_timeout_drains(true)
    }
    fn assert_timeout_drains(job_control: bool) -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let repo = tmp.path().join("project");
        fs::create_dir(&repo)?;
        git::git(&repo, &["init", "-b", "main"])?;
        let ws = Workspace::at(tmp.path())?;
        ws.init(&Settings::propose(&ws, Driver::Demo)?)?;
        let mut h = Host::new(ws, "test operator".into())?;
        let checkout = git::GateCheckout::temporary()?;
        let path = checkout.path().to_owned();
        fs::create_dir(&path)?;
        let mut cmd = if job_control {
            let mut c = portable_pty::CommandBuilder::new("/bin/bash");
            // Normal shell job control: the background job has its own process
            // group, but remains part of the gate's terminal session.
            c.args([
                "--noprofile",
                "--norc",
                "-c",
                "set -m; (trap '' HUP; exec /bin/sleep 2) & p=$!; printf '%s\\n' \"$p\" > job.pid; wait \"$p\"",
            ]);
            c
        } else {
            let mut c = portable_pty::CommandBuilder::new("/bin/sleep");
            c.arg("30");
            c
        };
        cmd.cwd(&path);
        let process = Session::spawn(cmd, String::new(), None)?;
        let pid = process.pid;
        if job_control {
            let deadline = Instant::now() + Duration::from_secs(5);
            let job = loop {
                if let Some(id) = fs::read_to_string(path.join("job.pid"))
                    .ok()
                    .and_then(|s| s.trim().parse::<i32>().ok())
                {
                    break id;
                }
                ensure!(
                    Instant::now() < deadline,
                    "gate fixture did not start its background job"
                );
                std::thread::sleep(Duration::from_millis(10));
            };
            assert_eq!(unsafe { libc::getsid(job) }, pid as i32);
            assert_eq!(unsafe { libc::getpgid(job) }, job);
            assert_ne!(job, pid as i32);
        }
        h.gates.insert(
            1,
            GateSession {
                process,
                _checkout: checkout,
            },
        );
        let shared = Arc::new(Mutex::new(h));
        let started = Instant::now();
        let error = wait_for_gate(&shared, 1, Path::new("/bin/sleep"), Duration::ZERO).unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error:#}");
        assert!(shared.lock().expect("host lock").gates.is_empty());
        assert!(!path.exists());
        assert_eq!(unsafe { libc::killpg(pid.try_into()?, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        if job_control {
            assert!(
                started.elapsed() >= Duration::from_millis(500),
                "released the checkout while the independent foreground job was still live"
            );
        }
        Ok(())
    }
}
