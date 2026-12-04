//! Language server clients. Each `LspClient` runs one server for one project and restarts
//! it when it exits. Only this crate sees the servers' JSON.

pub mod client;
pub mod servers;
pub mod wire;

pub use client::{Config, Host, LspClient, Status, file_uri};
pub use lsp_types;
pub use servers::{Binary, SERVERS, Server};
