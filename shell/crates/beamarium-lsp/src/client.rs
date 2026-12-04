//! `LspClient` runs one language server for one project and keeps it running.
//!
//! ```text
//! Starting → Initializing → Ready → Restarting(n) → Ready
//!                                 ↘ Failed { reason, log_tail }
//! ```
//!
//! One supervisor thread owns the process and every open document. On `Ready` it clears its
//! diagnostics and sends `didOpen` with the current text of every document, which is safe to
//! repeat, so a restart converges however many edits it missed.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lsp_types::{
    ClientCapabilities, ClientInfo, DidChangeTextDocumentParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, InitializeParams, InitializeResult, PublishDiagnosticsParams,
    ServerCapabilities, TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem,
    Uri, VersionedTextDocumentIdentifier, WindowClientCapabilities, WorkspaceFolder,
};
use serde_json::Value;

use crate::servers::{Binary, Server};
use crate::wire::{self, Decoder, Id, Message, ResponseError};

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Starting,
    Initializing,
    Ready,
    /// The server exited `n` times in the window and restarts after a backoff.
    Restarting(u32),
    Failed {
        reason: String,
        log_tail: Vec<String>,
    },
}

impl Status {
    /// The status bar text, such as `Expert ready`.
    pub fn text(&self, name: &str) -> String {
        match self {
            Status::Starting | Status::Initializing => format!("{name} starting"),
            Status::Ready => format!("{name} ready"),
            Status::Restarting(n) => format!("{name} restarting ({n})"),
            Status::Failed { .. } => format!("{name} stopped"),
        }
    }

    fn key(&self) -> &'static str {
        match self {
            Status::Starting => "starting",
            Status::Initializing => "initializing",
            Status::Ready => "ready",
            Status::Restarting(_) => "restarting",
            Status::Failed { .. } => "failed",
        }
    }
}

/// What the client needs from its owner. Every call comes from the supervisor thread.
pub trait Host: Send + 'static {
    /// The binary to run, asked before every start so a rollback takes effect.
    fn binary(&self) -> Result<Binary, String>;
    fn status(&self, _status: &Status) {}
    fn diagnostics(&self, _params: PublishDiagnosticsParams) {}
    /// `binary` could not start, failed `initialize` twice, or exited too often.
    fn report_failed(&self, _binary: &Binary) {}
}

#[derive(Debug, Clone)]
pub struct Config {
    /// For logs, such as `expert`.
    pub name: String,
    pub args: Vec<String>,
    pub root: PathBuf,
    /// Set on top of the shell's own environment, from the core's `toolchain_env`.
    pub env: BTreeMap<String, String>,
    /// The first restart waits this long, and each later one twice the one before.
    pub backoff: Duration,
    pub window: Duration,
    /// More exits than this within `window` is `Failed`.
    pub max_exits: usize,
    pub init_timeout: Duration,
}

impl Config {
    pub fn new(server: &Server, root: PathBuf, env: BTreeMap<String, String>) -> Config {
        Config {
            name: server.kind.key().into(),
            args: server.args.iter().map(|a| a.to_string()).collect(),
            root,
            env,
            backoff: Duration::from_millis(500),
            window: Duration::from_secs(180),
            max_exits: 5,
            init_timeout: Duration::from_secs(120),
        }
    }
}

/// `file://` URI for an absolute path.
pub fn file_uri(path: &Path) -> Uri {
    let mut uri = String::from("file://");
    for byte in path.to_string_lossy().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                uri.push(byte as char)
            }
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    Uri::from_str(&uri).expect("a percent-encoded path is a valid URI")
}

const LOG_LINES: usize = 500;
/// Bytes waiting for a server that stopped reading its input. Past this the server is killed
/// and restarts, so a stuck server costs bounded memory.
pub const MAX_QUEUED: usize = 16 * 1024 * 1024;
const TAIL_LINES: usize = 20;

#[derive(Default)]
struct Shared {
    status: Mutex<Option<Status>>,
    pid: Mutex<Option<u32>>,
    binary: Mutex<Option<Binary>>,
    capabilities: Mutex<Option<ServerCapabilities>>,
    log: Mutex<VecDeque<String>>,
}

impl Shared {
    fn log(&self, line: String) {
        let mut log = self.log.lock().unwrap();
        if log.len() == LOG_LINES {
            log.pop_front();
        }
        log.push_back(line);
    }

    fn tail(&self) -> Vec<String> {
        let log = self.log.lock().unwrap();
        log.iter()
            .skip(log.len().saturating_sub(TAIL_LINES))
            .cloned()
            .collect()
    }
}

type Reply = Box<dyn FnOnce(Result<Value, ResponseError>) + Send>;

enum Event {
    Open {
        uri: Uri,
        language_id: String,
        text: String,
    },
    Change {
        uri: Uri,
        text: String,
    },
    Close {
        uri: Uri,
    },
    Request {
        method: &'static str,
        params: Value,
        reply: Reply,
    },
    Restart,
    Shutdown,
    Incoming {
        generation: u64,
        msg: Message,
    },
    Exited {
        generation: u64,
    },
}

pub struct LspClient {
    tx: Sender<Event>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl LspClient {
    pub fn start(config: Config, host: impl Host) -> LspClient {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        let supervisor = Supervisor {
            config,
            host: Box::new(host),
            shared: shared.clone(),
            rx,
            tx: tx.clone(),
            docs: BTreeMap::new(),
            diagnosed: BTreeSet::new(),
            exits: VecDeque::new(),
            failed_inits: 0,
            generation: 0,
        };
        let thread = thread::spawn(move || supervisor.run());
        LspClient {
            tx,
            shared,
            thread: Some(thread),
        }
    }

    pub fn status(&self) -> Status {
        self.shared
            .status
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(Status::Starting)
    }

    /// The running server's OS pid.
    pub fn pid(&self) -> Option<u32> {
        *self.shared.pid.lock().unwrap()
    }

    /// The binary the latest start ran.
    pub fn binary(&self) -> Option<Binary> {
        self.shared.binary.lock().unwrap().clone()
    }

    pub fn capabilities(&self) -> Option<ServerCapabilities> {
        self.shared.capabilities.lock().unwrap().clone()
    }

    /// The server's recent stderr and log messages.
    pub fn log(&self) -> Vec<String> {
        self.shared.log.lock().unwrap().iter().cloned().collect()
    }

    pub fn open(&self, uri: Uri, language_id: &str, text: String) {
        self.send(Event::Open {
            uri,
            language_id: language_id.into(),
            text,
        });
    }

    /// The document's whole new text.
    pub fn change(&self, uri: Uri, text: String) {
        self.send(Event::Change { uri, text });
    }

    pub fn close(&self, uri: Uri) {
        self.send(Event::Close { uri });
    }

    /// Stops the server and starts it again, with a fresh exit count. Restart leaves `Failed`.
    pub fn restart(&self) {
        self.send(Event::Restart);
    }

    /// Sends a request once the server is `Ready`; before that it fails at once.
    pub fn request<R: lsp_types::request::Request>(
        &self,
        params: R::Params,
    ) -> Receiver<Result<R::Result, ResponseError>> {
        let (tx, rx) = mpsc::channel();
        let reply: Reply = Box::new(move |result| {
            let typed = result.and_then(|value| {
                wire::parse(value).map_err(|e| ResponseError {
                    code: -32700,
                    message: e.to_string(),
                })
            });
            let _ = tx.send(typed);
        });
        self.send(Event::Request {
            method: R::METHOD,
            params: serde_json::to_value(params).expect("LSP params always serialize"),
            reply,
        });
        rx
    }

    fn send(&self, event: Event) {
        let _ = self.tx.send(event);
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        self.send(Event::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Doc {
    language_id: String,
    version: i32,
    text: String,
}

struct Running {
    child: Child,
    /// Frames for the thread that owns stdin, so a server that stops reading never blocks
    /// the supervisor.
    out: Sender<Vec<u8>>,
    queued: Arc<AtomicUsize>,
    generation: u64,
    next_id: i64,
    init_id: i64,
    ready: bool,
    pending: HashMap<i64, Reply>,
}

impl Running {
    fn send(&mut self, msg: &Message) {
        let frame = wire::encode(msg);
        let queued = self.queued.fetch_add(frame.len(), Ordering::Relaxed) + frame.len();
        if queued > MAX_QUEUED {
            // The reader sees the exit and the supervisor restarts the server.
            self.signal_group();
            return;
        }
        let _ = self.out.send(frame);
    }

    fn request(&mut self, method: &str, params: Value) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&Message::request(id, method, params));
        id
    }

    /// SIGKILLs the server's process group. Only called before `wait` reaps the leader, so
    /// the group id cannot belong to anyone else yet.
    fn signal_group(&self) {
        // SAFETY: kill(2) with a negative pid signals the process group; no memory is shared.
        unsafe { libc::kill(-(self.child.id() as i32), libc::SIGKILL) };
    }

    /// Kills the server's whole process group, so helpers it started go with it, and reaps it.
    fn kill(&mut self) {
        self.signal_group();
        let _ = self.child.wait();
    }

    /// Whether the server exited, without reaping it.
    fn exited(&self) -> bool {
        // SAFETY: an all-zero siginfo_t is valid for waitid to overwrite.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: waitid(2) writes only into `info`. WNOWAIT leaves the child unreaped.
        let found = unsafe {
            libc::waitid(
                libc::P_PID,
                self.child.id(),
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        // SAFETY: waitid filled `info`, or left it zeroed.
        found != 0 || unsafe { info.si_pid() } != 0
    }

    /// Asks the server to shut down and exit, then kills whatever is left after a second.
    fn stop(mut self) {
        self.request("shutdown", Value::Null);
        self.send(&Message::notification("exit", Value::Null));
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline && !self.exited() {
            thread::sleep(Duration::from_millis(20));
        }
        for (_, reply) in self.pending.drain() {
            reply(Err(stopped()));
        }
        self.kill();
    }
}

fn stopped() -> ResponseError {
    ResponseError {
        code: -32002,
        message: "the server is not ready".into(),
    }
}

enum End {
    /// `init_failed` when `initialize` answered with an error or not at all. An exit before
    /// `Ready`, such as a kill, counts only as an exit.
    Exited {
        init_failed: bool,
        reason: String,
    },
    Restart,
    Shutdown,
}

enum Wake {
    Timeout,
    Restart,
    Shutdown,
}

struct Supervisor {
    config: Config,
    host: Box<dyn Host>,
    shared: Arc<Shared>,
    rx: Receiver<Event>,
    tx: Sender<Event>,
    docs: BTreeMap<Uri, Doc>,
    /// Documents this server has published diagnostics for, cleared on the next `Ready`.
    diagnosed: BTreeSet<Uri>,
    /// When the server exited, within the last `window`.
    exits: VecDeque<Instant>,
    failed_inits: u32,
    generation: u64,
}

impl Supervisor {
    fn run(mut self) {
        loop {
            let end = self.run_once();
            *self.shared.pid.lock().unwrap() = None;
            match end {
                End::Shutdown => return,
                End::Restart => self.reset(),
                End::Exited {
                    init_failed,
                    reason,
                } => {
                    self.shared.log(format!("{} {reason}", self.config.name));
                    let now = Instant::now();
                    self.exits.push_back(now);
                    while self
                        .exits
                        .front()
                        .is_some_and(|t| now.duration_since(*t) > self.config.window)
                    {
                        self.exits.pop_front();
                    }
                    if init_failed {
                        self.failed_inits += 1;
                    }
                    let failed = if self.failed_inits >= 2 {
                        Some(format!("initialize failed twice: {reason}"))
                    } else if self.exits.len() > self.config.max_exits {
                        Some(format!(
                            "exited {} times in {} s: {reason}",
                            self.exits.len(),
                            self.config.window.as_secs()
                        ))
                    } else {
                        None
                    };
                    if let Some(reason) = failed {
                        if let Some(binary) = self.shared.binary.lock().unwrap().clone() {
                            self.host.report_failed(&binary);
                        }
                        if !self.fail(reason) {
                            return;
                        }
                        self.reset();
                        continue;
                    }
                    let n = self.exits.len() as u32;
                    self.set(Status::Restarting(n));
                    let delay = self.config.backoff * 2u32.saturating_pow(n - 1);
                    match self.idle(Some(Instant::now() + delay)) {
                        Wake::Timeout => {}
                        Wake::Restart => self.reset(),
                        Wake::Shutdown => return,
                    }
                }
            }
        }
    }

    fn reset(&mut self) {
        self.exits.clear();
        self.failed_inits = 0;
    }

    fn set(&self, status: Status) {
        let pid = self.shared.pid.lock().unwrap().unwrap_or(0);
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        eprintln!(
            "beamarium: lsp {} {} pid={pid} unix_ms={ms}",
            self.config.name,
            status.key()
        );
        *self.shared.status.lock().unwrap() = Some(status.clone());
        self.host.status(&status);
    }

    /// Shows `Failed` and waits for Restart. False on shutdown.
    fn fail(&mut self, reason: String) -> bool {
        eprintln!("beamarium: {} stopped: {reason}", self.config.name);
        self.set(Status::Failed {
            reason,
            log_tail: self.shared.tail(),
        });
        matches!(self.idle(None), Wake::Restart)
    }

    /// Keeps documents current while no server runs, until `deadline` or a Restart.
    fn idle(&mut self, deadline: Option<Instant>) -> Wake {
        loop {
            let event = match deadline {
                None => self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(at) => self
                    .rx
                    .recv_timeout(at.saturating_duration_since(Instant::now())),
            };
            match event {
                Err(RecvTimeoutError::Timeout) => return Wake::Timeout,
                Err(RecvTimeoutError::Disconnected) | Ok(Event::Shutdown) => return Wake::Shutdown,
                Ok(Event::Restart) => return Wake::Restart,
                Ok(event) => self.document(event, None),
            }
        }
    }

    fn run_once(&mut self) -> End {
        self.set(Status::Starting);
        let binary = match self.host.binary() {
            Ok(binary) => binary,
            Err(reason) => {
                return if self.fail(reason) {
                    End::Restart
                } else {
                    End::Shutdown
                };
            }
        };
        *self.shared.binary.lock().unwrap() = Some(binary.clone());
        let mut running = match self.spawn(&binary) {
            Ok(running) => running,
            Err(e) => {
                let reason = format!("cannot start {}: {e}", binary.exe.display());
                self.host.report_failed(&binary);
                return if self.fail(reason) {
                    End::Restart
                } else {
                    End::Shutdown
                };
            }
        };
        self.set(Status::Initializing);
        running.init_id = running.request("initialize", self.initialize_params());
        let deadline = Instant::now() + self.config.init_timeout;
        loop {
            let event = if running.ready {
                self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                self.rx
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            };
            let event = match event {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => {
                    running.kill();
                    return End::Exited {
                        init_failed: true,
                        reason: "did not answer initialize".into(),
                    };
                }
                Err(RecvTimeoutError::Disconnected) => {
                    running.stop();
                    return End::Shutdown;
                }
            };
            match event {
                Event::Shutdown => {
                    running.stop();
                    return End::Shutdown;
                }
                Event::Restart => {
                    running.stop();
                    return End::Restart;
                }
                Event::Exited { generation } if generation == running.generation => {
                    running.kill();
                    let status = running.child.wait().ok();
                    for (_, reply) in running.pending.drain() {
                        reply(Err(stopped()));
                    }
                    return End::Exited {
                        init_failed: false,
                        reason: match status {
                            Some(status) => format!("exited ({status})"),
                            None => "exited".into(),
                        },
                    };
                }
                Event::Incoming { generation, msg } if generation == running.generation => {
                    if let Err(reason) = self.incoming(&mut running, msg) {
                        running.kill();
                        return End::Exited {
                            init_failed: true,
                            reason,
                        };
                    }
                }
                Event::Incoming { .. } | Event::Exited { .. } => {}
                event => self.document(event, Some(&mut running)),
            }
        }
    }

    fn spawn(&mut self, binary: &Binary) -> std::io::Result<Running> {
        let mut child = Command::new(&binary.exe)
            .args(&self.config.args)
            .current_dir(&self.config.root)
            .envs(&self.config.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()?;
        self.generation += 1;
        let generation = self.generation;
        *self.shared.pid.lock().unwrap() = Some(child.id());
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let mut stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let tx = self.tx.clone();
        let name = self.config.name.clone();
        let shared = self.shared.clone();
        thread::spawn(move || {
            let mut decoder = Decoder::default();
            let mut buf = vec![0; 64 * 1024];
            while let Ok(n) = stdout.read(&mut buf) {
                if n == 0 {
                    break;
                }
                for msg in decoder.push(&buf[..n]) {
                    match msg {
                        Ok(msg) => {
                            let _ = tx.send(Event::Incoming { generation, msg });
                        }
                        Err(e) => shared.log(format!("{name}: {e}")),
                    }
                }
            }
            let _ = tx.send(Event::Exited { generation });
        });
        let shared = self.shared.clone();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                shared.log(line);
            }
        });
        let (out, frames) = mpsc::channel::<Vec<u8>>();
        let queued = Arc::new(AtomicUsize::new(0));
        let written = queued.clone();
        // A broken pipe means the server is exiting; the reader reports the exit.
        thread::spawn(move || {
            for frame in frames {
                let sent = stdin.write_all(&frame).and_then(|()| stdin.flush());
                written.fetch_sub(frame.len(), Ordering::Relaxed);
                if sent.is_err() {
                    return;
                }
            }
        });
        Ok(Running {
            child,
            out,
            queued,
            generation,
            next_id: 1,
            init_id: 0,
            ready: false,
            pending: HashMap::new(),
        })
    }

    fn initialize_params(&self) -> Value {
        let root = file_uri(&self.config.root);
        let name = self
            .config
            .root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        #[allow(deprecated)]
        let params = InitializeParams {
            process_id: Some(std::process::id()),
            root_uri: Some(root.clone()),
            workspace_folders: Some(vec![WorkspaceFolder { uri: root, name }]),
            capabilities: ClientCapabilities {
                window: Some(WindowClientCapabilities {
                    work_done_progress: Some(true),
                    ..Default::default()
                }),
                text_document: Some(Default::default()),
                ..Default::default()
            },
            client_info: Some(ClientInfo {
                name: "Beamarium".into(),
                version: Some(env!("CARGO_PKG_VERSION").into()),
            }),
            ..Default::default()
        };
        serde_json::to_value(params).expect("initialize params serialize")
    }

    /// Handles one message from the server. An `Err` is a failed `initialize`.
    fn incoming(&mut self, running: &mut Running, msg: Message) -> Result<(), String> {
        match msg {
            Message::Response {
                id: Id::Number(id),
                result,
            } if id == running.init_id && !running.ready => {
                let result = result.map_err(|e| format!("initialize failed: {e}"))?;
                let init: InitializeResult =
                    wire::parse(result).map_err(|e| format!("initialize answered badly: {e}"))?;
                *self.shared.capabilities.lock().unwrap() = Some(init.capabilities);
                running.send(&Message::notification("initialized", serde_json::json!({})));
                running.ready = true;
                self.failed_inits = 0;
                for uri in std::mem::take(&mut self.diagnosed) {
                    self.host.diagnostics(PublishDiagnosticsParams {
                        uri,
                        diagnostics: vec![],
                        version: None,
                    });
                }
                for (uri, doc) in &self.docs {
                    running.send(&did_open(uri, doc));
                }
                self.set(Status::Ready);
            }
            Message::Response {
                id: Id::Number(id),
                result,
            } => {
                if let Some(reply) = running.pending.remove(&id) {
                    reply(result);
                }
            }
            Message::Response { .. } => {}
            Message::Request { id, method, params } => {
                let result = match method.as_str() {
                    "workspace/configuration" => {
                        let items = params["items"].as_array().map_or(0, Vec::len);
                        Value::Array(vec![Value::Null; items])
                    }
                    _ => Value::Null,
                };
                running.send(&Message::Response {
                    id,
                    result: Ok(result),
                });
            }
            Message::Notification { method, params } => match method.as_str() {
                "textDocument/publishDiagnostics" => {
                    match wire::parse::<PublishDiagnosticsParams>(params) {
                        Ok(params) => {
                            self.diagnosed.insert(params.uri.clone());
                            self.host.diagnostics(params);
                        }
                        Err(e) => self.shared.log(format!("{}: {e}", self.config.name)),
                    }
                }
                "window/logMessage" | "window/showMessage" => {
                    if let Some(text) = params["message"].as_str() {
                        self.shared.log(text.into());
                    }
                }
                _ => {}
            },
        }
        Ok(())
    }

    /// Applies a document event, and forwards it when a server is ready for it.
    fn document(&mut self, event: Event, running: Option<&mut Running>) {
        let running = running.filter(|r| r.ready);
        match event {
            Event::Open { uri, text, .. } if self.docs.contains_key(&uri) => {
                self.document(Event::Change { uri, text }, running);
            }
            Event::Open {
                uri,
                language_id,
                text,
            } => {
                let doc = Doc {
                    language_id,
                    version: 1,
                    text,
                };
                if let Some(running) = running {
                    running.send(&did_open(&uri, &doc));
                }
                self.docs.insert(uri, doc);
            }
            Event::Change { uri, text } => {
                let Some(doc) = self.docs.get_mut(&uri) else {
                    return;
                };
                doc.version += 1;
                doc.text = text;
                if let Some(running) = running {
                    let params = DidChangeTextDocumentParams {
                        text_document: VersionedTextDocumentIdentifier {
                            uri,
                            version: doc.version,
                        },
                        content_changes: vec![TextDocumentContentChangeEvent {
                            range: None,
                            range_length: None,
                            text: doc.text.clone(),
                        }],
                    };
                    running.send(&Message::notification("textDocument/didChange", params));
                }
            }
            Event::Close { uri } => {
                if self.docs.remove(&uri).is_some()
                    && let Some(running) = running
                {
                    let params = DidCloseTextDocumentParams {
                        text_document: TextDocumentIdentifier { uri },
                    };
                    running.send(&Message::notification("textDocument/didClose", params));
                }
            }
            Event::Request {
                method,
                params,
                reply,
            } => match running {
                Some(running) => {
                    let id = running.request(method, params);
                    running.pending.insert(id, reply);
                }
                None => reply(Err(stopped())),
            },
            Event::Restart | Event::Shutdown | Event::Incoming { .. } | Event::Exited { .. } => {}
        }
    }
}

fn did_open(uri: &Uri, doc: &Doc) -> Message {
    Message::notification(
        "textDocument/didOpen",
        DidOpenTextDocumentParams {
            text_document: TextDocumentItem {
                uri: uri.clone(),
                language_id: doc.language_id.clone(),
                version: doc.version,
                text: doc.text.clone(),
            },
        },
    )
}
