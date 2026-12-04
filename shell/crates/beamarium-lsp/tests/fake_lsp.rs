//! A language server for tests. It appends every message it receives to `$FAKE_LSP_LOG`, one
//! JSON object per line. `FAKE_LSP_MODE` changes how it answers:
//!
//! - `fail-init` refuses `initialize`.
//! - `hang-init` never answers `initialize`.
//! - `deaf` answers `initialize`, then stops reading its input for 30 s and exits.

use std::fs::OpenOptions;
use std::io::{Read as _, Write as _};

use beamarium_lsp::wire::{Decoder, Message, ResponseError};
use serde_json::json;

fn main() {
    let log_path = std::env::var("FAKE_LSP_LOG").expect("FAKE_LSP_LOG is set");
    let mode = std::env::var("FAKE_LSP_MODE").unwrap_or_default();
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .expect("open the log");
    let mut stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut decoder = Decoder::default();
    let mut buf = [0; 8192];
    loop {
        let n = stdin.read(&mut buf).expect("read stdin");
        if n == 0 {
            return;
        }
        for msg in decoder.push(&buf[..n]) {
            let msg = msg.expect("the client sends valid frames");
            let (id, method, params) = match &msg {
                Message::Request { id, method, params } => (Some(id.clone()), method, params),
                Message::Notification { method, params } => (None, method, params),
                Message::Response { .. } => continue,
            };
            writeln!(
                log,
                "{}",
                json!({"pid": std::process::id(), "method": method, "params": params})
            )
            .unwrap();
            let result = match method.as_str() {
                "initialize" if mode == "hang-init" => continue,
                "initialize" if mode == "fail-init" => Err(ResponseError {
                    code: -32603,
                    message: "fake refuses".into(),
                }),
                "initialize" => Ok(json!({"capabilities": {"hoverProvider": true}})),
                "textDocument/hover" => Ok(json!({"contents": "fake hover"})),
                "exit" => return,
                _ => Ok(json!(null)),
            };
            if let Some(id) = id {
                let reply = Message::Response { id, result };
                stdout
                    .write_all(&beamarium_lsp::wire::encode(&reply))
                    .unwrap();
                stdout.flush().unwrap();
            }
            if method == "initialize" && mode == "deaf" {
                std::thread::sleep(std::time::Duration::from_secs(30));
                return;
            }
        }
    }
}
