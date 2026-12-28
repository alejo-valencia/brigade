use anyhow::{ensure, Context, Result};
use brigade_core::config::{Profile, Settings, Workspace};
use brigade_core::selection::Policy;
pub use brigade_core::store::Usage;
use brigade_core::store::{Feedback, QaOutcome};
use brigade_core::team::TeamChange;
use interprocess::local_socket::{prelude::*, Listener, ListenerOptions, Name, Stream};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
};

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Status,
    Config,
    Apply {
        settings: Box<Settings>,
    },
    ModelCatalog {
        driver: String,
        policy: Policy,
    },
    Gate {
        repo: String,
        command: Vec<String>,
    },
    Reindex,
    Knowledge {
        query: String,
    },
    Proposals,
    Accept {
        id: String,
    },
    Add {
        agent: String,
        title: String,
        scope: String,
        profile: Option<Profile>,
        #[serde(default)]
        after: Vec<i64>,
        #[serde(default)]
        verifies: Option<i64>,
    },
    /// Ask QA to judge a submission again.
    Retest {
        task: i64,
    },
    /// Continue a failed task in a new session.
    Retry {
        task: i64,
    },
    /// Build a change that takes a merged task back.
    Undo {
        task: i64,
    },
    /// Replay a submission on the current head of its target branch.
    Move {
        task: i64,
    },
    /// Stop or continue automatic tests, QA and corrections.
    Pause {
        paused: bool,
    },
    Ask {
        goal: String,
    },
    Start {
        task: i64,
    },
    Events {
        task: i64,
    },
    Route {
        task: i64,
    },
    Feedback {
        task: i64,
        outcome: Feedback,
    },
    ReleaseCheck {
        repo: String,
        commit: String,
    },
    Cancel {
        task: i64,
        reason: String,
    },
    Review {
        task: i64,
        #[serde(default)]
        diff: bool,
    },
    Merge {
        task: i64,
        commit: String,
        review: String,
    },
    SubmitPack {
        commit: String,
        upload: uuid::Uuid,
    },
    Attach {
        task: i64,
        cols: u16,
        rows: u16,
    },
    Screen {
        task: i64,
        lease: String,
        cols: u16,
        rows: u16,
    },
    Input {
        task: i64,
        lease: String,
        bytes: Vec<u8>,
    },
    Detach {
        task: i64,
        lease: String,
    },
    Down,
    /// Suggestions of the master for the team, and changes by the operator.
    TeamProposals,
    TeamAccept {
        id: i64,
    },
    TeamChange {
        change: TeamChange,
    },
    /// Show or replace an instruction file.
    Instructions {
        name: String,
        text: Option<String>,
    },
    /// An event of a live run, reported by `brigade hook`.
    Hook {
        call: HookCall,
    },
    Tool {
        call: Tool,
    },
}
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HookCall {
    pub event: String,
    pub tool: Option<String>,
    /// Files that an edit tool would change.
    pub paths: Vec<String>,
    pub message: Option<String>,
    /// A finished shell command and the end of its result.
    pub command: Option<String>,
    pub result: Option<String>,
    pub usage: Option<Usage>,
}
pub(crate) fn upload_name(id: uuid::Uuid) -> String {
    format!("submission-{id}.pack")
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "name",
    content = "arguments",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Tool {
    TaskBrief {},
    TaskSubmit {},
    QaVerdict {
        /// Both are known for a QA task that names the work it verifies.
        #[serde(default)]
        source_task: Option<i64>,
        #[serde(default)]
        commit: Option<String>,
        outcome: QaOutcome,
        evidence: String,
    },
    TaskCreate {
        agent: String,
        title: String,
        scope: String,
        /// The planner's own estimate of the difficulty, and why.
        profile: Profile,
        reason: String,
        #[serde(default)]
        after: Vec<i64>,
        #[serde(default)]
        verifies: Option<i64>,
    },
    TaskCancel {
        task: i64,
        reason: String,
    },
    KnowledgePropose {
        title: String,
        body: String,
        /// Path of an accepted note that this text replaces.
        #[serde(default)]
        replaces: Option<String>,
    },
    KnowledgeRead {
        path: String,
        #[serde(default)]
        from: usize,
    },
    StepDone {
        step: String,
        note: String,
    },
    TeamPropose {
        change: TeamChange,
        reason: String,
    },
    MessageSend {
        to: String,
        body: String,
    },
    InboxRead {
        #[serde(default)]
        after: Option<i64>,
    },
    KnowledgeSearch {
        query: String,
    },
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Envelope {
    pub key: String,
    pub request: Request,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reply {
    Ok(Value),
    Error(String),
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Endpoint {
    pub pid: u32,
    pub nonce: uuid::Uuid,
}

pub(crate) fn write_frame(w: &mut impl Write, v: &impl Serialize) -> Result<()> {
    // Serialize before touching the socket; a serializer emits many tiny writes.
    let mut frame = serde_json::to_vec(v)?;
    frame.push(b'\n');
    w.write_all(&frame)?;
    w.flush()?;
    Ok(())
}
pub(crate) fn read_frame(r: &mut impl BufRead, max: u64) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    r.take(max + 1).read_until(b'\n', &mut line)?;
    ensure!(line.len() as u64 <= max, "frame exceeds size limit");
    if line.last() != Some(&b'\n') {
        return Err(
            std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "incomplete frame").into(),
        );
    }
    Ok(line)
}
pub fn workspace_from_env() -> Result<Workspace> {
    if let Some(p) = std::env::var_os("BRIGADE_WORKSPACE") {
        if std::env::var_os("BRIGADE_RUN_TOKEN").is_some() {
            // The host named this folder. A sandboxed run cannot read the configuration in it.
            return Workspace::at(&PathBuf::from(p));
        }
        Workspace::find(&PathBuf::from(p))
    } else {
        Workspace::find(&std::env::current_dir()?)
    }
}
fn endpoint(ws: &Workspace, _nonce: &uuid::Uuid) -> Result<Name<'static>> {
    let mut hash = DefaultHasher::new();
    ws.dir.hash(&mut hash);
    #[cfg(unix)]
    {
        use interprocess::local_socket::GenericFilePath;
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        // sockaddr_un has a small fixed path limit; workspaces may be arbitrarily deep.
        let uid = unsafe { libc::geteuid() };
        let dir = PathBuf::from(format!("/tmp/brigade-{uid}"));
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
        let m = fs::symlink_metadata(&dir)?;
        ensure!(
            m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0,
            "unsafe IPC directory {}",
            dir.display()
        );
        Ok(dir
            .join(format!("{:016x}.sock", hash.finish()))
            .to_fs_name::<GenericFilePath>()?
            .into_owned())
    }
    #[cfg(windows)]
    {
        use interprocess::local_socket::GenericNamespaced;
        Ok(
            format!("brigade-{:016x}-{}", hash.finish(), _nonce.simple())
                .to_ns_name::<GenericNamespaced>()?
                .into_owned(),
        )
    }
}
pub(crate) fn listen(ws: &Workspace, ep: &Endpoint) -> Result<Listener> {
    let options = ListenerOptions::new().name(endpoint(ws, &ep.nonce)?);
    #[cfg(unix)]
    let options = options.try_overwrite(true);
    #[cfg(windows)]
    let options = {
        use interprocess::os::windows::{
            local_socket::ListenerOptionsExt, security_descriptor::SecurityDescriptor,
        };
        options.security_descriptor(SecurityDescriptor::deserialize(widestring::u16cstr!(
            "D:P(D;;GA;;;NU)(A;;GA;;;OW)"
        ))?)
    };
    options
        .create_sync()
        .context("create workspace IPC endpoint")
}
pub fn call(ws: &Workspace, request: Request) -> Result<Value> {
    let key = match std::env::var("BRIGADE_RUN_TOKEN") {
        Ok(key) => key,
        Err(std::env::VarError::NotPresent) => fs::read_to_string(ws.dir.join("run/operator.key"))
            .context("workspace host is not running; start `brigade serve` in another terminal")?,
        Err(e) => return Err(e.into()),
    };
    let ep: Endpoint = serde_json::from_slice(
        &fs::read(ws.dir.join("run/endpoint.json")).context("read workspace host endpoint")?,
    )?;
    let mut stream = Stream::connect(endpoint(ws, &ep.nonce)?)
        .context("connect to workspace host; run `brigade serve` first")?;
    ensure!(
        peer(&stream)? == ep.pid,
        "server identity mismatch; refusing to send credentials"
    );
    write_frame(&mut stream, &Envelope { key, request })?;
    let frame = read_frame(&mut BufReader::new(stream), 8 * 1024 * 1024)?;
    match serde_json::from_slice(&frame)? {
        Reply::Ok(v) => Ok(v),
        Reply::Error(e) => anyhow::bail!("{e}"),
    }
}

/// Resolve the peer at connection time. Do not trust a PID in a request.
pub(crate) fn peer(stream: &Stream) -> Result<u32> {
    let creds = stream.peer_creds()?;
    #[cfg(unix)]
    ensure!(
        creds.euid() == Some(unsafe { libc::geteuid() }),
        "peer is not the workspace user"
    );
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::{AsFd, AsRawFd};
        let Stream::UdSocket(s) = stream;
        let mut pid: libc::pid_t = 0;
        let mut len = std::mem::size_of_val(&pid) as libc::socklen_t;
        // LOCAL_PEERPID takes a pid_t output buffer on Darwin.
        let rc = unsafe {
            libc::getsockopt(
                s.as_fd().as_raw_fd(),
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                (&mut pid as *mut libc::pid_t).cast(),
                &mut len,
            )
        };
        if rc < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(pid.try_into()?)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let pid = creds
            .pid()
            .context("OS did not identify the client process")?;
        Ok(pid.try_into()?)
    }
    #[cfg(windows)]
    {
        creds
            .pid()
            .context("OS did not identify the client process")
    }
}
