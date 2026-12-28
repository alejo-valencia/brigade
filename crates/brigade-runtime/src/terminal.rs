use anyhow::{ensure, Context, Result};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::{
    io::{Read, Write},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(serde::Serialize)]
pub struct ScreenFrame {
    pub screen: String,
    pub cursor: Option<(u16, u16)>,
}

#[cfg(any(windows, test))]
#[derive(Default)]
struct InitialCursorQuery(usize);

#[cfg(any(windows, test))]
impl InitialCursorQuery {
    fn observe(&mut self, bytes: &[u8]) -> bool {
        const QUERY: &[u8] = b"\x1b[6n";
        if self.0 == QUERY.len() {
            return false;
        }
        for &byte in bytes {
            if byte == QUERY[self.0] {
                self.0 += 1;
                if self.0 == QUERY.len() {
                    return true;
                }
            } else {
                self.0 = usize::from(byte == QUERY[0]);
            }
        }
        false
    }
}

pub struct Session {
    _mcp_config: Option<tempfile::TempPath>,
    child: Box<dyn Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    screen: Arc<Mutex<vt100::Parser>>,
    tree: os::Tree,
    pub pid: u32,
    pub key: String,
    pub since: Instant,
    holder: Option<(String, Instant)>,
    stopped: bool,
    interrupt_at: Option<Instant>,
    /// How long the program may take to end by itself.
    grace: Duration,
    /// Confirm a typed exit command a moment later, so that it is not read as pasted text.
    confirm_at: Option<Instant>,
    observed: Instant,
    #[cfg(windows)]
    _startup: tempfile::TempDir,
}
fn size(rows: u16, cols: u16) -> PtySize {
    PtySize {
        rows: rows.clamp(4, 100),
        cols: cols.clamp(10, 240),
        pixel_width: 0,
        pixel_height: 0,
    }
}
impl Session {
    pub fn spawn(
        cmd: CommandBuilder,
        key: String,
        mcp_config: Option<tempfile::TempPath>,
    ) -> Result<Self> {
        #[cfg(windows)]
        let (cmd, startup) = {
            // ConPTY spawns before we can assign the Job Object. Start a trusted
            // waiter; it cannot launch the real harness until job assignment succeeds.
            let startup = tempfile::tempdir()?;
            let mut wrapper = cmd;
            let args = wrapper.get_argv_mut();
            args.splice(
                0..0,
                [
                    std::env::current_exe()?.into_os_string(),
                    "managed-child".into(),
                    startup.path().join("go").into_os_string(),
                    "--".into(),
                ],
            );
            (wrapper, startup)
        };
        let dim = size(50, 140);
        let pty = native_pty_system().openpty(dim)?;
        let mut reader = pty.master.try_clone_reader()?;
        let writer = pty.master.take_writer()?;
        let mut child = pty
            .slave
            .spawn_command(cmd)
            .context("start interactive CLI; check its installation and login")?;
        drop(pty.slave);
        let pid = child.process_id().context("missing child PID")?;
        let tree = match os::Tree::bind(pid) {
            Ok(t) => t,
            Err(e) => {
                child.kill()?;
                child.wait()?;
                return Err(e.context("establish process containment"));
            }
        };
        #[cfg(windows)]
        std::fs::write(startup.path().join("go"), b"")?;
        let screen = Arc::new(Mutex::new(vt100::Parser::new(dim.rows, dim.cols, 256)));
        let buf = screen.clone();
        #[cfg(windows)]
        let (ready, input) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            #[cfg(windows)]
            let (mut query, mut startup_writer) = (InitialCursorQuery::default(), Some(writer));
            let mut chunk = [0; 8192];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        // portable-pty starts ConPTY with INHERIT_CURSOR. Answer its
                        // initial position request before handing the keyboard to a user.
                        #[cfg(windows)]
                        if query.observe(&chunk[..n]) {
                            if let Some(mut w) = startup_writer.take() {
                                let sent = w.write_all(b"\x1b[1;1R").and_then(|()| w.flush());
                                if ready.send(sent.map(|()| w)).is_err() {
                                    break;
                                }
                            }
                        }
                        buf.lock().expect("screen lock").process(&chunk[..n]);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e)
                        if e.raw_os_error() == Some(5)
                            || e.kind() == std::io::ErrorKind::BrokenPipe =>
                    {
                        break
                    }
                    Err(e) => {
                        eprintln!("PTY output ended: {e}");
                        break;
                    }
                }
            }
        });
        #[cfg(windows)]
        let writer = match input
            .recv_timeout(Duration::from_secs(10))
            .context("waiting for ConPTY to request its initial cursor position")
            .and_then(|result| result.context("respond to ConPTY's initial cursor request"))
        {
            Ok(writer) => writer,
            Err(e) => {
                tree.stop()?;
                child.wait()?;
                return Err(e);
            }
        };
        Ok(Self {
            _mcp_config: mcp_config,
            child,
            master: pty.master,
            writer,
            tree,
            pid,
            key,
            since: Instant::now(),
            screen,
            holder: None,
            stopped: false,
            interrupt_at: None,
            grace: Duration::from_secs(2),
            confirm_at: None,
            observed: Instant::now(),
            #[cfg(windows)]
            _startup: startup,
        })
    }

    pub fn contains(&self, pid: u32) -> Result<bool> {
        self.tree.contains(pid)
    }
    pub fn stop(&mut self) -> Result<()> {
        if !self.stopped {
            #[cfg(unix)]
            {
                let leader = self.child.try_wait()?.is_none();
                self.tree.stop(leader)?;
            }
            #[cfg(windows)]
            self.tree.stop()?;
            self.stopped = true;
        }
        Ok(())
    }
    pub(crate) fn stop_and_reaped(&mut self) -> Result<bool> {
        self.stop()?;
        let reaped = self.child.try_wait()?.is_some();
        if self.tree.empty()? {
            return Ok(reaped);
        }
        // A process can start another one while it is being stopped. Try again.
        self.stopped = false;
        Ok(false)
    }
    /// Ask an idle interactive program to end by itself, so that it can save its final usage.
    pub fn leave(&mut self, command: &[u8]) -> Result<()> {
        if self.interrupt_at.is_none() {
            let now = Instant::now();
            self.interrupt_at = Some(now);
            self.grace = Duration::from_secs(8);
            self.confirm_at = Some(now + Duration::from_millis(400));
            self.holder = None;
            self.writer.write_all(command)?;
            self.writer.flush()?;
        }
        Ok(())
    }
    pub fn request_stop(&mut self) -> Result<()> {
        if self.interrupt_at.is_none() {
            self.interrupt_at = Some(Instant::now());
            self.holder = None;
            if self
                .writer
                .write_all(&[3])
                .and_then(|_| self.writer.flush())
                .is_err()
            {
                self.stop()?;
            }
        }
        Ok(())
    }
    /// Learn about new processes of this run, so that they stay known if their parent ends.
    /// Returns true about one time each second, when it really looked.
    pub fn observe(&mut self) -> Result<bool> {
        #[cfg(unix)]
        if self.observed.elapsed() >= Duration::from_secs(1) {
            self.observed = Instant::now();
            self.tree.refresh()?;
            return Ok(true);
        }
        Ok(false)
    }
    pub fn exited(&mut self) -> Result<Option<portable_pty::ExitStatus>> {
        if self.confirm_at.is_some_and(|t| Instant::now() >= t) {
            self.confirm_at = None;
            if self
                .writer
                .write_all(b"\r")
                .and_then(|_| self.writer.flush())
                .is_err()
            {
                self.stop()?;
            }
        }
        if self.interrupt_at.is_some_and(|t| t.elapsed() >= self.grace) {
            self.stop()?;
        }
        if let Some(s) = self.child.try_wait()? {
            // Close any remaining processes in the same group/job.
            self.stop()?;
            return Ok(Some(s));
        }
        Ok(None)
    }
    pub fn attached(&self) -> bool {
        self.holder
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() < Duration::from_secs(10))
    }
    pub fn claim(&mut self, rows: u16, cols: u16) -> Result<String> {
        ensure!(!self.attached(), "another operator has the keyboard");
        self.resize(rows, cols)?;
        let key = uuid::Uuid::new_v4().to_string();
        self.holder = Some((key.clone(), Instant::now()));
        Ok(key)
    }
    fn touch(&mut self, lease: &str) -> Result<()> {
        ensure!(self.attached(), "attach expired; reconnect");
        let (key, heartbeat) = self.holder.as_mut().context("not attached")?;
        ensure!(key == lease, "not the keyboard owner");
        *heartbeat = Instant::now();
        Ok(())
    }
    fn resize(&mut self, rows: u16, cols: u16) -> Result<()> {
        let dim = size(rows, cols);
        let mut screen = self.screen.lock().expect("screen lock");
        if screen.screen().size() != (dim.rows, dim.cols) {
            self.master.resize(dim)?;
            screen.set_size(dim.rows, dim.cols);
        }
        Ok(())
    }
    pub fn frame(&mut self, lease: &str, rows: u16, cols: u16) -> Result<ScreenFrame> {
        self.touch(lease)?;
        self.resize(rows, cols)?;
        let parser = self.screen.lock().expect("screen lock");
        let screen = parser.screen();
        Ok(ScreenFrame {
            screen: screen.contents(),
            cursor: (!screen.hide_cursor()).then(|| screen.cursor_position()),
        })
    }
    pub fn input(&mut self, lease: &str, bytes: &[u8]) -> Result<()> {
        self.touch(lease)?;
        ensure!(bytes.len() <= 8192, "input too large");
        self.writer.write_all(bytes)?;
        self.writer.flush()?;
        Ok(())
    }
    /// Everything on the screen, for the reason of a failed test.
    pub fn output(&self) -> String {
        let text = self.screen.lock().expect("screen lock").screen().contents();
        text.trim().to_owned()
    }
    pub fn tail(&self) -> String {
        let s = self.screen.lock().expect("screen lock").screen().contents();
        s.lines()
            .rev()
            .take(3)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" | ")
    }
    pub fn release(&mut self, lease: &str) -> Result<()> {
        self.touch(lease)?;
        self.holder = None;
        Ok(())
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if !self.stopped {
            if let Err(e) = self.stop() {
                eprintln!("stop managed tree {}: {e}", self.pid);
            }
        }
        if let Err(e) = self.child.wait() {
            eprintln!("reap child {}: {e}", self.pid);
        }
    }
}
#[cfg(unix)]
mod os {
    use anyhow::{ensure, Context, Result};
    use std::{collections::BTreeMap, sync::Mutex};

    #[cfg(target_os = "linux")]
    fn process_ids() -> Result<Vec<libc::pid_t>> {
        let mut ids = Vec::new();
        for entry in std::fs::read_dir("/proc")? {
            let name = entry?.file_name();
            if let Some(pid) = name
                .to_str()
                .and_then(|n| n.parse::<libc::pid_t>().ok())
                .filter(|p| *p > 1)
            {
                ids.push(pid);
            }
        }
        Ok(ids)
    }
    #[cfg(target_os = "macos")]
    fn process_ids() -> Result<Vec<libc::pid_t>> {
        // PROC_UID_ONLY (sys/proc_info.h); callers with another UID cannot
        // authenticate to the local socket. Do not inspect unrelated users.
        const PROC_UID_ONLY: u32 = 4;
        let uid = unsafe { libc::geteuid() };
        let count = unsafe { libc::proc_listpids(PROC_UID_ONLY, uid, std::ptr::null_mut(), 0) };
        ensure!(
            count > 0,
            "cannot enumerate processes to drain the terminal session"
        );
        let mut ids =
            vec![0 as libc::pid_t; count as usize / std::mem::size_of::<libc::pid_t>() + 64];
        loop {
            let n = unsafe {
                libc::proc_listpids(
                    PROC_UID_ONLY,
                    uid,
                    ids.as_mut_ptr().cast(),
                    std::mem::size_of_val(ids.as_slice()).try_into()?,
                )
            };
            ensure!(
                n > 0,
                "cannot enumerate processes to drain the terminal session"
            );
            if (n as usize) < std::mem::size_of_val(ids.as_slice()) {
                ids.truncate(n as usize / std::mem::size_of::<libc::pid_t>());
                ids.retain(|p| *p > 1);
                return Ok(ids);
            }
            ids.resize(ids.len() * 2, 0);
        }
    }
    /// Identity of a process. A number alone can be reused, so the start time is part of it.
    #[derive(Clone, Copy, PartialEq, Eq)]
    struct Process {
        parent: libc::pid_t,
        start: (u64, u64),
    }
    /// The live process with this number. `None` if it has exited, including unreaped ones.
    #[cfg(target_os = "macos")]
    fn process(pid: libc::pid_t) -> Result<Option<Process>> {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = i32::try_from(std::mem::size_of_val(&info))?;
        let n = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                size,
            )
        };
        if n == size {
            return Ok((info.pbi_status != libc::SZOMB).then_some(Process {
                parent: libc::pid_t::try_from(info.pbi_ppid)?,
                start: (info.pbi_start_tvsec, info.pbi_start_tvusec),
            }));
        }
        let e = std::io::Error::last_os_error();
        // Another user's process, such as `sudo`, cannot be a member that we control.
        if matches!(e.raw_os_error(), Some(libc::ESRCH | libc::EPERM)) {
            Ok(None)
        } else {
            Err(e).context("read a process of a managed run")
        }
    }
    #[cfg(target_os = "linux")]
    fn process(pid: libc::pid_t) -> Result<Option<Process>> {
        let stat = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let end = stat.rfind(')').context("malformed process record")?;
        let fields: Vec<_> = stat[end + 1..].split_whitespace().collect();
        if matches!(fields.first(), Some(&("Z" | "X"))) {
            return Ok(None);
        }
        Ok(Some(Process {
            parent: fields.get(1).context("missing parent process")?.parse()?,
            start: (fields.get(19).context("missing start time")?.parse()?, 0),
        }))
    }

    /// Every process of one run. A harness can start shells in their own terminal sessions, so the
    /// session of the first process is not enough to recognize or to stop them.
    pub(super) struct Tree {
        leader: libc::pid_t,
        first: Process,
        members: Mutex<BTreeMap<libc::pid_t, Process>>,
    }
    impl Tree {
        pub(super) fn bind(pid: u32) -> Result<Self> {
            let leader = libc::pid_t::try_from(pid)?;
            ensure!(
                leader > 1
                    && unsafe { libc::getpgid(leader) } == leader
                    && unsafe { libc::getsid(leader) } == leader,
                "child has no dedicated terminal session and process group"
            );
            Ok(Self {
                leader,
                first: process(leader)?.context("child ended before supervision started")?,
                members: Mutex::default(),
            })
        }
        /// Follow the parents of a process until one of them belongs to this run.
        fn owns(
            &self,
            members: &BTreeMap<libc::pid_t, Process>,
            mut pid: libc::pid_t,
        ) -> Result<bool> {
            for _ in 0..64 {
                if pid <= 1 {
                    return Ok(false);
                }
                let Some(found) = process(pid)? else {
                    return Ok(false);
                };
                if pid == self.leader {
                    return Ok(found == self.first);
                }
                if members.get(&pid) == Some(&found) {
                    return Ok(true);
                }
                // A background job keeps its terminal session after its parent has ended.
                let sid = unsafe { libc::getsid(pid) };
                if sid == self.leader || (sid != pid && members.contains_key(&sid)) {
                    return Ok(true);
                }
                pid = found.parent;
            }
            Ok(false)
        }
        /// Remember new processes and forget ended ones. A process whose parent ends later is
        /// still known. Returns the number of live processes, without the first one.
        pub(super) fn refresh(&self) -> Result<usize> {
            let mut members = self.members.lock().expect("process tree lock");
            let mut live = BTreeMap::new();
            for pid in process_ids()? {
                if pid != self.leader && self.owns(&members, pid)? {
                    if let Some(found) = process(pid)? {
                        live.insert(pid, found);
                    }
                }
            }
            // Keep ended session leaders while one of their jobs is alive.
            for (pid, old) in members.iter() {
                if !live.contains_key(pid)
                    && live
                        .keys()
                        .any(|child| unsafe { libc::getsid(*child) } == *pid)
                {
                    live.insert(*pid, *old);
                }
            }
            *members = live;
            let mut count = 0;
            for (pid, known) in members.iter() {
                count += usize::from(process(*pid)?.as_ref() == Some(known));
            }
            Ok(count)
        }
        pub(super) fn contains(&self, pid: u32) -> Result<bool> {
            let pid = pid.try_into()?;
            self.owns(&self.members.lock().expect("process tree lock"), pid)
        }
        /// `leader` tells if the first process is still an unreaped child, which keeps its number
        /// and its group valid.
        pub(super) fn stop(&self, leader: bool) -> Result<()> {
            self.refresh()?;
            let kill = |rc: libc::c_int| -> Result<()> {
                if rc < 0 {
                    let e = std::io::Error::last_os_error();
                    if !matches!(e.raw_os_error(), Some(libc::ESRCH | libc::EPERM)) {
                        return Err(e).context("stop a process of a managed run");
                    }
                }
                Ok(())
            };
            if leader {
                kill(unsafe { libc::killpg(self.leader, libc::SIGKILL) })?;
            }
            for (pid, known) in self.members.lock().expect("process tree lock").iter() {
                // The start time proves that the number still names the same process.
                if process(*pid)?.as_ref() == Some(known) {
                    kill(unsafe { libc::kill(*pid, libc::SIGKILL) })?;
                }
            }
            Ok(())
        }
        pub(super) fn empty(&self) -> Result<bool> {
            Ok(self.refresh()? == 0)
        }
    }
}
#[cfg(windows)]
mod os {
    use anyhow::Result;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::HANDLE,
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
                JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
                QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
                JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            },
            Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
                PROCESS_TERMINATE,
            },
        },
    };
    fn own(raw: HANDLE) -> Result<OwnedHandle> {
        if raw.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }
    fn ok(rc: i32) -> Result<()> {
        if rc == 0 {
            Err(std::io::Error::last_os_error().into())
        } else {
            Ok(())
        }
    }
    pub(super) struct Tree(OwnedHandle);
    impl Tree {
        pub(super) fn bind(pid: u32) -> Result<Self> {
            unsafe {
                let job = own(CreateJobObjectW(std::ptr::null(), std::ptr::null()))?;
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                ok(SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of_val(&info) as u32,
                ))?;
                let proc = own(OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid))?;
                ok(AssignProcessToJobObject(
                    job.as_raw_handle(),
                    proc.as_raw_handle(),
                ))?;
                Ok(Self(job))
            }
        }
        pub(super) fn contains(&self, pid: u32) -> Result<bool> {
            unsafe {
                let proc = own(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))?;
                let mut yes = 0;
                ok(IsProcessInJob(
                    proc.as_raw_handle(),
                    self.0.as_raw_handle(),
                    &mut yes,
                ))?;
                Ok(yes != 0)
            }
        }
        pub(super) fn stop(&self) -> Result<()> {
            ok(unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) })
        }
        pub(super) fn empty(&self) -> Result<bool> {
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
            ok(unsafe {
                QueryInformationJobObject(
                    self.0.as_raw_handle(),
                    JobObjectBasicAccountingInformation,
                    (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    std::mem::size_of_val(&info) as u32,
                    std::ptr::null_mut(),
                )
            })?;
            Ok(info.ActiveProcesses == 0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Harnesses start shells in new terminal sessions. They are still part of the run.
    #[test]
    #[cfg(unix)]
    fn a_shell_in_its_own_session_belongs_to_the_run_and_stops_with_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut cmd = CommandBuilder::new("/usr/bin/perl");
        cmd.args([
            "-MPOSIX",
            "-e",
            "if (!fork) { setsid; open my $f, '>', 'pid'; print $f \"$$\\n\"; close $f; exec 'sleep', '60' } sleep 60",
        ]);
        cmd.cwd(dir.path());
        let mut run = Session::spawn(cmd, String::new(), None)?;
        let read = || {
            std::fs::read_to_string(dir.path().join("pid"))
                .ok()?
                .strip_suffix('\n')?
                .parse()
                .ok()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let shell: u32 = loop {
            if let Some(pid) = read() {
                break pid;
            }
            ensure!(Instant::now() < deadline, "shell did not start");
            std::thread::sleep(Duration::from_millis(10));
        };
        let pid = libc::pid_t::try_from(shell)?;
        assert_ne!(unsafe { libc::getsid(pid) }, run.pid as libc::pid_t);
        assert!(run.contains(shell)?);
        assert!(!run.contains(std::process::id())?);
        while !run.stop_and_reaped()? {
            ensure!(Instant::now() < deadline, "the run did not stop");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!run.contains(shell)?);
        Ok(())
    }

    #[test]
    fn claims_the_initial_cursor_query_once_even_across_reads() {
        let mut query = InitialCursorQuery::default();
        assert!(!query.observe(b"\x1b[5n\x1b["));
        assert!(!query.observe(b"6"));
        assert!(query.observe(b"n\x1b[?25h"));
        assert!(!query.observe(b"\x1b[6n"));
    }
}
