//! One window per workspace. The first launch on a folder holds a lock and listens on a
//! socket next to it; a later launch on the same folder asks that process to bring its window
//! forward and exits, so the folder's language servers run once.
//!
//! The lock is `flock(2)`, which the kernel releases when its holder dies, so a killed shell
//! never leaves the folder locked. A stale socket file is replaced by the next holder.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

/// How long a later launch waits for the holder to answer, since the holder binds its socket
/// just after it takes the lock.
const ANSWER_WAIT: Duration = Duration::from_secs(5);

pub enum Claim {
    /// This process holds the folder. Call `Holder::serve` to answer later launches.
    Holder(Holder),
    /// Another process holds the folder and brought its window forward.
    Forwarded,
}

pub struct Holder {
    lock: File,
    listener: UnixListener,
}

impl Holder {
    /// Calls `activate` on a background thread for each later launch on the folder.
    pub fn serve(self, activate: impl Fn() + Send + 'static) {
        thread::spawn(move || {
            let _lock = self.lock;
            for stream in self.listener.incoming().flatten() {
                let mut line = String::new();
                let mut reader = BufReader::new(&stream);
                if reader.read_line(&mut line).is_ok() && line.trim() == "activate" {
                    activate();
                    let _ = (&stream).write_all(b"ok\n");
                }
            }
        });
    }
}

/// Takes `folder` for this process, or asks the process that holds it to bring its window
/// forward. `dir` keeps one lock and one socket per folder.
pub fn claim(dir: &Path, folder: &Path) -> io::Result<Claim> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let key = key(folder);
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!("{key}.lock")))?;
    let socket = dir.join(format!("{key}.sock"));
    // SAFETY: flock(2) on a descriptor this function owns.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket)?;
        return Ok(Claim::Holder(Holder { lock, listener }));
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() != Some(libc::EWOULDBLOCK) {
        return Err(err);
    }
    forward(&socket).map(|()| Claim::Forwarded)
}

fn forward(socket: &Path) -> io::Result<()> {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        match ask(socket) {
            Ok(()) => return Ok(()),
            Err(e) if Instant::now() >= deadline => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("the process that has this folder open does not answer: {e}"),
                ));
            }
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn ask(socket: &Path) -> io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(ANSWER_WAIT))?;
    stream.write_all(b"activate\n")?;
    let mut answer = String::new();
    BufReader::new(&stream).read_line(&mut answer)?;
    match answer.trim() {
        "ok" => Ok(()),
        other => Err(io::Error::other(format!("answered {other:?}"))),
    }
}

/// FNV-1a of the folder's path, stable across builds, so any two shells agree.
fn key(folder: &Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in folder.as_os_str().as_encoded_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}
