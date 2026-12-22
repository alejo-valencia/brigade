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
        let dim = size(24, 90);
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
            #[cfg(windows)]
            _startup: startup,
        })
    }

    pub fn contains(&self, pid: u32) -> Result<bool> {
        self.tree.contains(pid)
    }
    pub fn stop(&mut self) -> Result<()> {
        if !self.stopped {
            self.tree.stop()?;
            self.stopped = true;
        }
        Ok(())
    }
    pub(crate) fn stop_and_reaped(&mut self) -> Result<bool> {
        // A shell may move a child to another process group in the same PTY
        // session. Retry the session drain until that entire authority is gone.
        if !self.stopped {
            self.stop()?
        } else {
            self.tree.drain_remaining()?;
        }
        Ok(self.child.try_wait()?.is_some() && self.tree.empty()?)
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
    pub fn exited(&mut self) -> Result<Option<portable_pty::ExitStatus>> {
        if self
            .interrupt_at
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(2))
        {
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
    pub(super) struct Tree(libc::pid_t);

    #[cfg(target_os = "macos")]
    fn exited_process(pid: libc::pid_t) -> Result<bool> {
        let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
        let size = i32::try_from(std::mem::size_of_val(&info))?;
        let n = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDT_SHORTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdshortinfo).cast(),
                size,
            )
        };
        if n == size {
            return Ok(info.pbsi_status == libc::SZOMB);
        }
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() == Some(libc::ESRCH) {
            Ok(true)
        } else {
            Err(e).context("read process lifecycle during session teardown")
        }
    }
    #[cfg(target_os = "linux")]
    fn exited_process(pid: libc::pid_t) -> Result<bool> {
        let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(e) => return Err(e.into()),
        };
        let end = stat
            .iter()
            .rposition(|b| *b == b')')
            .context("malformed process lifecycle record")?;
        Ok(matches!(stat.get(end + 2), Some(b'Z' | b'X')))
    }
    impl Tree {
        pub(super) fn bind(pid: u32) -> Result<Self> {
            let pid = libc::pid_t::try_from(pid)?;
            ensure!(
                pid > 1
                    && unsafe { libc::getpgid(pid) } == pid
                    && unsafe { libc::getsid(pid) } == pid,
                "child has no dedicated terminal session and process group"
            );
            Ok(Self(pid))
        }
        pub(super) fn contains(&self, pid: u32) -> Result<bool> {
            let sid = unsafe { libc::getsid(pid.try_into()?) };
            if sid < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(sid == self.0)
        }
        pub(super) fn stop(&self) -> Result<()> {
            if self.member(self.0)? && unsafe { libc::killpg(self.0, libc::SIGKILL) } < 0 {
                let e = std::io::Error::last_os_error();
                if e.raw_os_error() != Some(libc::ESRCH)
                    && !(e.raw_os_error() == Some(libc::EPERM) && !self.member(self.0)?)
                {
                    return Err(e).context("stop terminal process group");
                }
            }
            self.drain_remaining()
        }
        pub(super) fn drain_remaining(&self) -> Result<()> {
            for pid in process_ids()? {
                if self.member(pid)? && unsafe { libc::kill(pid, libc::SIGKILL) } < 0 {
                    let e = std::io::Error::last_os_error();
                    if e.raw_os_error() != Some(libc::ESRCH)
                        && !(e.raw_os_error() == Some(libc::EPERM) && !self.member(pid)?)
                    {
                        return Err(e).context("stop live member of terminal session");
                    }
                }
            }
            Ok(())
        }
        pub(super) fn empty(&self) -> Result<bool> {
            for pid in process_ids()? {
                if self.member(pid)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        fn member(&self, pid: libc::pid_t) -> Result<bool> {
            let sid = unsafe { libc::getsid(pid) };
            if sid >= 0 {
                return if sid == self.0 {
                    Ok(!exited_process(pid)?)
                } else {
                    Ok(false)
                };
            }
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::ESRCH)
                || (e.raw_os_error() == Some(libc::EPERM) && exited_process(pid)?)
            {
                Ok(false)
            } else {
                Err(e).context("determine live session membership")
            }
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
        pub(super) fn drain_remaining(&self) -> Result<()> {
            Ok(())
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
    use super::InitialCursorQuery;

    #[test]
    fn claims_the_initial_cursor_query_once_even_across_reads() {
        let mut query = InitialCursorQuery::default();
        assert!(!query.observe(b"\x1b[5n\x1b["));
        assert!(!query.observe(b"6"));
        assert!(query.observe(b"n\x1b[?25h"));
        assert!(!query.observe(b"\x1b[6n"));
    }
}
