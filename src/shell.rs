//! Shell commands from the settings and from agents, and the locks between agents.
use crate::project::Project;
use anyhow::{ensure, Context, Result};
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{Read, Seek, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

/// The result of a command: nothing, or a text that says why it failed.
pub type Outcome = std::result::Result<(), String>;

/// A shell command that runs without a person. All of its output goes to a file.
pub struct Job {
    child: Child,
    log: PathBuf,
    end: Instant,
}
impl Job {
    pub fn start(command: &str, folder: &Path, log: PathBuf, minutes: u64) -> Result<Self> {
        if let Some(parent) = log.parent() {
            fs::create_dir_all(parent)?;
        }
        let output = File::create(&log)?;
        // A command can use `brigade`, for example to look at another ticket.
        let program = std::env::current_exe()?;
        let folder_of_brigade = program.parent().unwrap_or(Path::new("."));
        let path = std::env::var("PATH").unwrap_or_default();
        let child = Command::new("sh")
            .args(["-c", command])
            .current_dir(folder)
            // Many test programs wait for changes without this.
            .env("CI", "true")
            .env("PATH", format!("{path}:{}", folder_of_brigade.display()))
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output)
            // At the end of the time, all of its programs must stop.
            .process_group(0)
            .spawn()
            .with_context(|| format!("run `{command}` in {}", folder.display()))?;
        Ok(Self {
            child,
            log,
            end: Instant::now() + Duration::from_secs(minutes * 60),
        })
    }
    /// The result, or nothing if the command still runs.
    pub fn result(&mut self) -> Result<Option<Outcome>> {
        let (why, after) = match self.child.try_wait()? {
            Some(status) if status.success() => return Ok(Some(Ok(()))),
            Some(status) => (format!("It ended with {}.", code(status)), true),
            None if Instant::now() < self.end => return Ok(None),
            None => ("It took too long, so Brigade stopped it.".into(), false),
        };
        if !after {
            self.stop();
        }
        let text = fs::read(&self.log).unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        let lines: Vec<_> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let end = lines[lines.len().saturating_sub(60)..].join("\n");
        let all = self.log.display();
        Ok(Some(Err(format!(
            "{why} All of its output is in {all}. The end:\n\n{end}"
        ))))
    }
    pub fn wait(mut self) -> Result<Outcome> {
        loop {
            if let Some(outcome) = self.result()? {
                return Ok(outcome);
            }
            sleep(Duration::from_millis(100));
        }
    }
    pub fn stop(&mut self) {
        // SAFETY: the process group was created for this child, and nobody waited for it yet.
        unsafe { libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL) };
        let _ = self.child.wait();
    }
}
fn code(status: ExitStatus) -> String {
    status
        .code()
        .map_or_else(|| status.to_string(), |c| format!("code {c}"))
}

fn open(path: &Path) -> Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut options = OpenOptions::new();
    let options = options.create(true).truncate(false).read(true).write(true);
    options
        .open(path)
        .with_context(|| format!("open {}", path.display()))
}
/// A name for a file, from any text.
fn plain(name: &str) -> String {
    let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
    let name: Vec<char> = name.chars().map(plain).collect();
    // The end of a long path says more than its start.
    name[name.len().saturating_sub(150)..].iter().collect()
}

impl Project {
    /// Wait for a lock that only one ticket can have. It ends with the file, also if the program
    /// crashes.
    pub fn lock(&self, name: &str, who: &str) -> Result<File> {
        let mut file = open(&self.dir.join("run/locks").join(plain(name)))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let mut holder = String::new();
                file.read_to_string(&mut holder)?;
                eprintln!("{holder} uses {name} now. This command continues after it.");
                file.lock()?;
            }
            Err(TryLockError::Error(e)) => return Err(e).context("lock a file"),
        }
        file.set_len(0)?;
        file.rewind()?;
        file.write_all(who.as_bytes())?;
        Ok(file)
    }
    /// While a command of Brigade runs for a ticket, its quiet terminal is not a problem.
    pub fn busy(&self, number: &str) -> Result<File> {
        let file = open(&self.run_dir(number).join("busy"))?;
        file.lock_shared()?;
        Ok(file)
    }
    pub fn is_busy(&self, number: &str) -> bool {
        let file = File::open(self.run_dir(number).join("busy"));
        file.is_ok_and(|f| matches!(f.try_lock(), Err(TryLockError::WouldBlock)))
    }
    /// Run a command while this ticket has the lock. Returns the exit code of the command.
    pub fn with_lock(&self, name: &str, who: &str, command: &[String]) -> Result<i32> {
        ensure!(!name.trim().is_empty(), "the lock needs a name");
        let _lock = self.lock(name, who)?;
        let mut program = match command {
            // One argument can be a whole shell command.
            [line] => {
                let mut shell = Command::new("sh");
                shell.args(["-c", line]);
                shell
            }
            [name, args @ ..] => {
                let mut program = Command::new(name);
                program.args(args);
                program
            }
            [] => anyhow::bail!("write the command after --"),
        };
        let status = program
            .status()
            .with_context(|| format!("start {}", command[0]))?;
        Ok(status.code().unwrap_or(1))
    }
}

/// `45s`, `30m`, `2h` or `1d` in seconds.
pub fn seconds(text: &str) -> std::result::Result<i64, String> {
    let wrong = || format!("{text:?} is not a time such as 45s, 30m, 2h or 1d");
    let split = text.len().saturating_sub(1);
    let (number, unit) = text.split_at_checked(split).ok_or_else(wrong)?;
    let unit = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return Err(wrong()),
    };
    let number: u32 = number.parse().map_err(|_| wrong())?;
    Ok(i64::from(number) * unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_has_a_unit() {
        assert_eq!(seconds("30m"), Ok(1800));
        assert_eq!(seconds("1d"), Ok(86400));
        for wrong in ["", "30", "m", "-5m", "5 minutes", "día"] {
            assert!(seconds(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_job_that_takes_too_long_stops_with_all_of_its_programs() {
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("job.log");
        let run = |command: &str, minutes| {
            let job = Job::start(command, temp.path(), log.clone(), minutes);
            job.unwrap().wait().unwrap()
        };
        assert_eq!(run("echo fine", 1), Ok(()));
        let failed = run("echo first; echo bad >&2; exit 3", 1).unwrap_err();
        assert!(
            failed.contains("code 3") && failed.contains("first\nbad"),
            "{failed}"
        );
        let late = run("(sleep 2; echo late > late.txt) & sleep 60", 0).unwrap_err();
        assert!(late.contains("too long"), "{late}");
        sleep(Duration::from_millis(2500));
        assert!(!temp.path().join("late.txt").exists());
    }
}
