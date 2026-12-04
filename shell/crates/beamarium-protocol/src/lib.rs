//! Every message between the shell and the core. Frames are a 4-byte big-endian length
//! followed by one JSON object whose `type` names the message.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub const MAX_FRAME: usize = 64 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToCore {
    OpenWorkspace {
        id: u64,
        root: PathBuf,
    },
    /// Asks for the environment to start a language server in for `project`.
    ToolchainEnv {
        id: u64,
        project: PathBuf,
    },
    /// Starts `project`'s managed node with extra emulator `flags`. Status arrives as `node`.
    NodeStart {
        id: u64,
        project: PathBuf,
        flags: Vec<String>,
    },
    /// Attaches `project` to a node someone else started. A `name` without `@` is on this host.
    NodeAttach {
        id: u64,
        project: PathBuf,
        name: String,
        cookie: String,
    },
    /// Stops a managed node, or detaches from an attached one.
    NodeStop {
        id: u64,
        project: PathBuf,
    },
    /// Asks for the top `limit` processes of `node`, which must still be `project`'s node.
    Procs {
        id: u64,
        project: PathBuf,
        node: String,
        sort: ProcSort,
        limit: u32,
    },
    ProcDetail {
        id: u64,
        project: PathBuf,
        node: String,
        pid: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToShell {
    Hello {
        os_pid: u32,
    },
    Workspace {
        id: u64,
        root: PathBuf,
        projects: Vec<Project>,
    },
    /// The reply to `toolchain_env`. `otp_major` is `None` when no `erl` was found.
    Toolchain {
        id: u64,
        project: PathBuf,
        env: BTreeMap<String, String>,
        otp_major: Option<u8>,
    },
    /// `project`'s node changed state. Sent on every change and once per project after
    /// `open_workspace`.
    Node {
        project: PathBuf,
        state: NodeState,
    },
    /// The reply to `procs`. `error` is set, and `rows` empty, when the node could not answer.
    ProcList {
        id: u64,
        project: PathBuf,
        node: String,
        sort: ProcSort,
        total: u64,
        rows: Vec<ProcRow>,
        error: Option<String>,
    },
    /// The reply to `proc_detail`. `detail` is `None` when the process is gone or the node
    /// could not answer, and `error` says which.
    ProcView {
        id: u64,
        project: PathBuf,
        node: String,
        pid: String,
        detail: Option<Box<ProcInfo>>,
        error: Option<String>,
    },
    /// A message type this shell does not know, from a newer core. The shell skips it.
    #[serde(other, skip_serializing)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub kind: ProjectKind,
    pub path: PathBuf,
    /// The app folders of an umbrella or a multi-app rebar3 project. Empty for a single app.
    pub apps: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKind {
    Mix,
    Umbrella,
    Rebar3,
}

/// A project node's lifecycle. `managed` nodes were started by Beamarium; the others were
/// attached by name and never get hot-loaded code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum NodeState {
    Stopped,
    /// A managed node asked to stop, until its OS process is gone.
    Stopping {
        node: String,
    },
    /// Starting or attaching. A managed node stays here until its applications have started.
    Booting {
        node: String,
        managed: bool,
    },
    /// `boot_ms` is how long the project took to boot, for a node this core started.
    Up {
        node: String,
        managed: bool,
        otp_release: String,
        boot_ms: Option<u64>,
    },
    /// The connection dropped while the node's OS process still runs. `since_ms` is Unix time.
    Lost {
        node: String,
        managed: bool,
        since_ms: u64,
    },
    /// The node's OS process ended. `status` is its exit status when the core saw it.
    Exited {
        node: String,
        status: Option<i32>,
        log_tail: Vec<String>,
    },
    /// Attaching failed, for example on a wrong cookie.
    Refused {
        node: String,
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcSort {
    Memory,
    Mailbox,
    Reductions,
}

/// One process, rendered on the node. `name` is the registered name, else the initial call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcRow {
    pub pid: String,
    pub name: String,
    pub current: String,
    pub memory: u64,
    pub mailbox: u64,
    pub reductions: u64,
}

/// One process in detail. `state` is the rendered OTP state, cut to a size limit on the node.
/// `state_note` says why there is no state, or that it was cut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcInfo {
    pub pid: String,
    pub name: String,
    pub status: String,
    pub memory: u64,
    pub mailbox: u64,
    pub reductions: u64,
    pub current: String,
    pub initial_call: String,
    pub links: Vec<String>,
    pub monitors: Vec<String>,
    pub state: Option<String>,
    pub state_note: Option<String>,
}

/// Compact JSON with object keys sorted, the same bytes Elixir's `JSON.encode!/1` gives
/// for the core's maps, so fixtures compare byte for byte on both sides.
pub fn encode<T: Serialize>(msg: &T) -> Vec<u8> {
    let mut value = serde_json::to_value(msg).expect("protocol messages always serialize");
    value.sort_all_objects();
    serde_json::to_vec(&value).expect("a JSON value always serializes")
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> serde_json::Result<T> {
    serde_json::from_slice(bytes)
}

pub fn write_frame<T: Serialize>(w: &mut impl Write, msg: &T) -> io::Result<()> {
    let body = encode(msg);
    w.write_all(&(body.len() as u32).to_be_bytes())?;
    w.write_all(&body)?;
    w.flush()
}

/// Reads one frame. `Ok(None)` means the peer closed the stream between frames. A stream
/// that ends anywhere inside a frame is an `UnexpectedEof` error.
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    loop {
        match r.read(&mut len[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    r.read_exact(&mut len[1..])?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame of {len} bytes exceeds {MAX_FRAME}"),
        ));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    Ok(Some(body))
}
