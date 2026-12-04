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
