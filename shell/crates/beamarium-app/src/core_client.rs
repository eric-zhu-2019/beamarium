//! Starts the core, keeps it connected, and restarts it with backoff when it dies.
//!
//! One supervisor thread owns all state. Every other thread only sends it `Event`s.

use std::ffi::OsString;
use std::io::{self, BufReader};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use beamarium_protocol::{Project, ToCore, ToShell, decode, read_frame, write_frame};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreStatus {
    Starting,
    Connected { os_pid: u32 },
    Restarting,
    Stopped,
}

impl CoreStatus {
    pub fn label(self) -> &'static str {
        match self {
            CoreStatus::Starting => "Core starting",
            CoreStatus::Connected { .. } => "Core connected",
            CoreStatus::Restarting => "Core restarting",
            CoreStatus::Stopped => "Core stopped",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreUpdate {
    Status(CoreStatus),
    Workspace(Vec<Project>),
}

#[derive(Debug, Clone)]
pub struct Backoff {
    /// One delay per restart. A death after the last one stops the core for good.
    pub delays: Vec<Duration>,
    /// A core connected this long has its restart count reset when it dies.
    pub stable_after: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Backoff {
            delays: vec![
                Duration::from_millis(500),
                Duration::from_secs(2),
                Duration::from_secs(8),
            ],
            stable_after: Duration::from_secs(30),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CoreCommand {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub dir: PathBuf,
    pub env: Vec<(OsString, OsString)>,
}

impl CoreCommand {
    /// Runs the core from its Mix project. `-beamarium_core` is an inert emulator flag that
    /// makes the core's BEAM findable with `pgrep -f beamarium_core`.
    pub fn dev(dir: PathBuf) -> Self {
        CoreCommand {
            program: "elixir".into(),
            args: ["--erl", "-beamarium_core", "-S", "mix", "run", "--no-halt"]
                .map(OsString::from)
                .to_vec(),
            dir,
            env: vec![
                ("MIX_ENV".into(), "dev".into()),
                ("ERL_CRASH_DUMP_SECONDS".into(), "0".into()),
            ],
        }
    }
}

pub struct CoreClient {
    events: Sender<Event>,
    socket_dir: PathBuf,
    supervisor: Mutex<Option<JoinHandle<()>>>,
}

impl CoreClient {
    pub fn start(
        command: CoreCommand,
        root: PathBuf,
        backoff: Backoff,
        on_update: impl FnMut(CoreUpdate) + Send + 'static,
    ) -> io::Result<CoreClient> {
        let socket_dir = private_dir()?;
        let socket = socket_dir.join("core.sock");
        let listener = UnixListener::bind(&socket)?;
        let (events, rx) = mpsc::channel();

        let accept_events = events.clone();
        thread::spawn(move || accept(listener, accept_events));

        let supervisor = Supervisor {
            command,
            socket,
            socket_dir: socket_dir.clone(),
            root,
            events: events.clone(),
            machine: Machine::new(backoff),
            generation: 0,
            child_pid: None,
            conn: None,
            next_request: 1,
            on_update: Box::new(on_update),
        };
        let handle = thread::spawn(move || supervisor.run(rx));
        Ok(CoreClient {
            events,
            socket_dir,
            supervisor: Mutex::new(Some(handle)),
        })
    }

    pub fn socket_dir(&self) -> &Path {
        &self.socket_dir
    }

    pub fn restart(&self) {
        let _ = self.events.send(Event::Restart);
    }

    /// Kills the core and removes the socket directory. Safe to call more than once.
    pub fn shutdown(&self) {
        let _ = self.events.send(Event::Shutdown);
        if let Some(handle) = self.supervisor.lock().unwrap().take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CoreClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// A fresh directory only this user can enter. `create` refuses an existing path, so a stale
/// directory left by a killed shell with a recycled pid is skipped, never reused.
fn private_dir() -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("beamarium-{}-{n}", std::process::id()));
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            result => return result.map(|()| dir),
        }
    }
}

enum Event {
    Exited {
        generation: u64,
    },
    Hello {
        conn: u64,
        os_pid: u32,
        stream: UnixStream,
    },
    Message {
        conn: u64,
        msg: ToShell,
    },
    Closed {
        conn: u64,
    },
    Restart,
    Shutdown,
}

fn accept(listener: UnixListener, events: Sender<Event>) {
    for (conn, stream) in (1..).zip(listener.incoming()) {
        let Ok(stream) = stream else { continue };
        let events = events.clone();
        thread::spawn(move || read_conn(conn, stream, events));
    }
}

fn read_conn(conn: u64, stream: UnixStream, events: Sender<Event>) {
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_half);
    let mut hello = Some(stream);
    while let Ok(Some(frame)) = read_frame(&mut reader) {
        let msg = match decode::<ToShell>(&frame) {
            Ok(msg) => msg,
            Err(e) => {
                eprintln!("beamarium: bad frame from core: {e}");
                break;
            }
        };
        let event = match (msg, hello.take()) {
            (ToShell::Hello { os_pid }, Some(stream)) => Event::Hello {
                conn,
                os_pid,
                stream,
            },
            (msg, None) => Event::Message { conn, msg },
            (msg, Some(_)) => {
                eprintln!("beamarium: core spoke before hello: {msg:?}");
                break;
            }
        };
        if events.send(event).is_err() {
            return;
        }
    }
    let _ = events.send(Event::Closed { conn });
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Starting,
    Connected { os_pid: u32, since: Instant },
    Restarting { at: Instant },
    Stopped,
}

#[derive(Debug, Clone, Copy)]
enum Input {
    Hello { os_pid: u32 },
    Exited,
    RestartPressed,
    Elapsed,
}

struct Machine {
    phase: Phase,
    failures: usize,
    backoff: Backoff,
}

impl Machine {
    fn new(backoff: Backoff) -> Self {
        Machine {
            phase: Phase::Starting,
            failures: 0,
            backoff,
        }
    }

    /// Advances the lifecycle. Returns true when a new core process must be spawned.
    fn step(&mut self, input: Input, now: Instant) -> bool {
        match (self.phase, input) {
            (Phase::Starting, Input::Hello { os_pid }) => {
                self.phase = Phase::Connected { os_pid, since: now };
                false
            }
            (Phase::Starting | Phase::Connected { .. }, Input::Exited) => {
                if let Phase::Connected { since, .. } = self.phase
                    && now.duration_since(since) >= self.backoff.stable_after
                {
                    self.failures = 0;
                }
                self.phase = match self.backoff.delays.get(self.failures) {
                    Some(delay) => Phase::Restarting { at: now + *delay },
                    None => Phase::Stopped,
                };
                self.failures += 1;
                false
            }
            (Phase::Restarting { at }, Input::Elapsed) if now >= at => {
                self.phase = Phase::Starting;
                true
            }
            (Phase::Stopped, Input::RestartPressed) => {
                self.failures = 0;
                self.phase = Phase::Starting;
                true
            }
            _ => false,
        }
    }

    fn awaits_hello(&self) -> bool {
        matches!(self.phase, Phase::Starting)
    }

    fn deadline(&self) -> Option<Instant> {
        match self.phase {
            Phase::Restarting { at } => Some(at),
            _ => None,
        }
    }

    fn status(&self) -> CoreStatus {
        match self.phase {
            Phase::Starting if self.failures > 0 => CoreStatus::Restarting,
            Phase::Starting => CoreStatus::Starting,
            Phase::Connected { os_pid, .. } => CoreStatus::Connected { os_pid },
            Phase::Restarting { .. } => CoreStatus::Restarting,
            Phase::Stopped => CoreStatus::Stopped,
        }
    }
}

struct Supervisor {
    command: CoreCommand,
    socket: PathBuf,
    socket_dir: PathBuf,
    root: PathBuf,
    events: Sender<Event>,
    machine: Machine,
    generation: u64,
    child_pid: Option<u32>,
    conn: Option<(u64, UnixStream)>,
    next_request: u64,
    on_update: Box<dyn FnMut(CoreUpdate) + Send>,
}

impl Supervisor {
    fn run(mut self, rx: Receiver<Event>) {
        (self.on_update)(CoreUpdate::Status(self.machine.status()));
        self.spawn();
        loop {
            let event = match self.machine.deadline() {
                Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(event) => Some(event),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => Some(Event::Shutdown),
                },
                None => Some(rx.recv().unwrap_or(Event::Shutdown)),
            };
            let input = match event {
                None => Input::Elapsed,
                Some(Event::Shutdown) => break,
                Some(event) => match self.handle(event) {
                    Some(input) => input,
                    None => continue,
                },
            };
            let before = self.machine.status();
            if self.machine.step(input, Instant::now()) {
                self.spawn();
            }
            let after = self.machine.status();
            if after != before {
                (self.on_update)(CoreUpdate::Status(after));
            }
            if matches!(after, CoreStatus::Connected { .. })
                && !matches!(before, CoreStatus::Connected { .. })
            {
                self.open_workspace();
            }
        }
        self.kill();
        if self.child_pid.is_some() {
            let deadline = Instant::now() + Duration::from_secs(2);
            while let Ok(event) =
                rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                if matches!(event, Event::Exited { generation } if generation == self.generation) {
                    break;
                }
            }
        }
        let _ = std::fs::remove_dir_all(&self.socket_dir);
    }

    /// Turns an event into a lifecycle input, or handles it here when it is not one.
    fn handle(&mut self, event: Event) -> Option<Input> {
        match event {
            Event::Hello {
                conn,
                os_pid,
                stream,
            } if self.machine.awaits_hello() => {
                self.conn = Some((conn, stream));
                Some(Input::Hello { os_pid })
            }
            Event::Hello { .. } => None,
            Event::Message {
                conn,
                msg: ToShell::Workspace { projects, .. },
            } if self.is_current(conn) => {
                (self.on_update)(CoreUpdate::Workspace(projects));
                None
            }
            Event::Message { .. } => None,
            Event::Closed { conn } if self.is_current(conn) => {
                self.conn = None;
                self.kill();
                None
            }
            Event::Closed { .. } => None,
            Event::Exited { generation } if generation == self.generation => {
                self.child_pid = None;
                self.conn = None;
                Some(Input::Exited)
            }
            Event::Exited { .. } => None,
            Event::Restart => Some(Input::RestartPressed),
            Event::Shutdown => unreachable!("run handles shutdown"),
        }
    }

    fn is_current(&self, conn: u64) -> bool {
        self.conn.as_ref().is_some_and(|(c, _)| *c == conn)
    }

    fn spawn(&mut self) {
        self.generation += 1;
        let generation = self.generation;
        let events = self.events.clone();
        let spawned = Command::new(&self.command.program)
            .args(&self.command.args)
            .current_dir(&self.command.dir)
            .envs(self.command.env.iter().map(|(k, v)| (k, v)))
            .env("BEAMARIUM_SOCKET", &self.socket)
            .stdin(Stdio::null())
            .spawn();
        match spawned {
            Ok(mut child) => {
                self.child_pid = Some(child.id());
                thread::spawn(move || {
                    let _ = child.wait();
                    let _ = events.send(Event::Exited { generation });
                });
            }
            Err(e) => {
                eprintln!("beamarium: cannot start core: {e}");
                let _ = events.send(Event::Exited { generation });
            }
        }
    }

    fn kill(&mut self) {
        if let Some(pid) = self.child_pid {
            // SAFETY: kill(2) has no memory-safety preconditions. The pid is our unreaped child.
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        }
    }

    fn open_workspace(&mut self) {
        let Some((_, stream)) = self.conn.as_mut() else {
            return;
        };
        let request = ToCore::OpenWorkspace {
            id: self.next_request,
            root: self.root.clone(),
        };
        self.next_request += 1;
        if let Err(e) = write_frame(stream, &request) {
            eprintln!("beamarium: cannot send open_workspace: {e}");
        }
    }
}
