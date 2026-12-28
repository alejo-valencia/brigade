use crate::{
    host::{dispatch, work, Host},
    ipc::{self, Envelope, Reply},
};
use anyhow::{Context, Result};
use brigade_core::config::Workspace;
use fs2::FileExt;
use interprocess::local_socket::{prelude::*, ListenerNonblockingMode, Stream};
use std::{
    fs,
    io::{BufReader, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

fn connection(mut stream: Stream, shared: Arc<Mutex<Host>>) -> Result<()> {
    #[cfg(unix)]
    {
        // BSD sockets may inherit O_NONBLOCK from the accept loop. Each worker
        // uses blocking framed I/O with finite read/write timeouts.
        let limit = Some(Duration::from_secs(5));
        let ready = stream
            .set_nonblocking(false)
            .and_then(|()| stream.set_recv_timeout(limit))
            .and_then(|()| stream.set_send_timeout(limit));
        if let Err(e) = ready {
            // macOS reports EINVAL here if the client has already closed the connection.
            return if e.raw_os_error() == Some(libc::EINVAL) {
                Ok(())
            } else {
                Err(e.into())
            };
        }
    }
    let outcome = (|| {
        let pid = ipc::peer(&stream)?;
        let frame = ipc::read_frame(&mut BufReader::new(&mut stream), 256 * 1024)?;
        let msg: Envelope = serde_json::from_slice(&frame)?;
        dispatch(&shared, msg, pid)
    })();
    let reply = match outcome {
        Ok(v) => Reply::Ok(v),
        Err(e) => Reply::Error(format!("{e:#}")),
    };
    ipc::write_frame(&mut stream, &reply)
}
pub fn serve(ws: Workspace) -> Result<()> {
    let run = ws.dir.join("run");
    fs::create_dir_all(&run)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(run.join("host.lock"))?;
    lock.try_lock_exclusive()
        .context("another Brigade host owns this workspace")?;
    let key = uuid::Uuid::new_v4().to_string();
    let ep = ipc::Endpoint {
        pid: std::process::id(),
        nonce: uuid::Uuid::new_v4(),
    };
    let listener = ipc::listen(&ws, &ep)?;
    listener.set_nonblocking(ListenerNonblockingMode::Accept)?;
    let mut secret = tempfile::NamedTempFile::new_in(&run)?;
    secret.write_all(key.as_bytes())?;
    let host = Arc::new(Mutex::new(Host::new(ws, key)?));
    let stopping = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGINT, stopping.clone())?;
    #[cfg(unix)]
    signal_hook::flag::register(signal_hook::consts::SIGTERM, stopping.clone())?;
    let mut info = tempfile::NamedTempFile::new_in(&run)?;
    serde_json::to_writer(info.as_file_mut(), &ep)?;
    info.persist(run.join("endpoint.json"))?;
    secret.persist(run.join("operator.key"))?;
    eprintln!("Brigade host ready. Use `brigade ui` in another terminal.");
    let mut next_tick = Instant::now();
    let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();
    loop {
        workers.retain(|w| !w.is_finished());
        if Instant::now() >= next_tick {
            let mut h = host.lock().expect("host lock");
            if stopping.swap(false, Ordering::SeqCst) {
                h.shutdown()?;
            }
            h.tick()?;
            if h.finished() {
                break;
            }
            for job in h.jobs()? {
                let shared = host.clone();
                thread::spawn(move || work(&shared, job));
            }
            next_tick = Instant::now() + Duration::from_millis(100);
        }
        match listener.accept() {
            Ok(c) if workers.len() < 48 => {
                let h = host.clone();
                workers.push(thread::spawn(move || {
                    if let Err(e) = connection(c, h) {
                        eprintln!("local connection: {e}");
                    }
                }));
            }
            Ok(_) => eprintln!("too many local clients"),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.into()),
        }
    }
    // Stale credentials are never valid for the next host instance.
    fs::remove_file(run.join("operator.key"))?;
    fs::remove_file(run.join("endpoint.json"))?;
    Ok(())
}
