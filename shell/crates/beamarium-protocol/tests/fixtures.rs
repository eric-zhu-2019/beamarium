use std::collections::BTreeSet;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use beamarium_protocol::{
    Project, ProjectKind, ToCore, ToShell, decode, encode, read_frame, write_frame,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

fn to_core_name(m: &ToCore) -> &'static str {
    match m {
        ToCore::OpenWorkspace { .. } => "open_workspace",
        ToCore::ToolchainEnv { .. } => "toolchain_env",
    }
}

fn to_shell_name(m: &ToShell) -> &'static str {
    match m {
        ToShell::Hello { .. } => "hello",
        ToShell::Workspace { .. } => "workspace",
        ToShell::Toolchain { .. } => "toolchain",
        ToShell::Unknown => unreachable!("Unknown is never encoded"),
    }
}

fn to_core_examples() -> Vec<ToCore> {
    vec![
        ToCore::OpenWorkspace {
            id: 1,
            root: "/work/toy_umbrella".into(),
        },
        ToCore::ToolchainEnv {
            id: 2,
            project: "/work/toy_rebar3".into(),
        },
    ]
}

fn to_shell_examples() -> Vec<ToShell> {
    vec![
        ToShell::Hello { os_pid: 4242 },
        ToShell::Workspace {
            id: 1,
            root: "/work/toy_umbrella".into(),
            projects: vec![
                Project {
                    kind: ProjectKind::Umbrella,
                    path: "/work/toy_umbrella".into(),
                    apps: vec!["/work/toy_umbrella/apps/toy_app".into()],
                },
                Project {
                    kind: ProjectKind::Rebar3,
                    path: "/work/toy_umbrella".into(),
                    apps: vec![],
                },
            ],
        },
        ToShell::Toolchain {
            id: 2,
            project: "/work/toy_rebar3".into(),
            env: [
                ("PATH", "/opt/erlang/29.1.3/bin:/usr/bin:/bin"),
                ("MIX_HOME", "/opt/elixir/.mix"),
            ]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .into(),
            otp_major: Some(29),
        },
    ]
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../protocol/fixtures")
}

fn round_trip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(msg: &T) -> Vec<u8> {
    let bytes = encode(msg);
    assert_eq!(&decode::<T>(&bytes).unwrap(), msg, "JSON round trip");

    let mut wire = Vec::new();
    write_frame(&mut wire, msg).unwrap();
    assert_eq!(&wire[..4], &(bytes.len() as u32).to_be_bytes());
    let mut r = Cursor::new(wire);
    assert_eq!(read_frame(&mut r).unwrap().as_deref(), Some(&bytes[..]));
    assert_eq!(
        read_frame(&mut r).unwrap(),
        None,
        "clean EOF after the frame"
    );
    bytes
}

#[test]
fn every_message_round_trips_and_is_written_as_a_fixture() {
    let mut written = BTreeSet::new();
    let mut out: Vec<(&str, Vec<u8>)> = Vec::new();
    for m in to_core_examples() {
        out.push((to_core_name(&m), round_trip(&m)));
    }
    for m in to_shell_examples() {
        out.push((to_shell_name(&m), round_trip(&m)));
    }

    let dir = fixtures_dir();
    fs::create_dir_all(&dir).unwrap();
    for (name, bytes) in out {
        assert!(
            written.insert(name),
            "one example per message, {name} twice"
        );
        fs::write(dir.join(format!("{name}.json")), bytes).unwrap();
    }

    let on_disk: BTreeSet<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    let expected: BTreeSet<String> = written.iter().map(|n| format!("{n}.json")).collect();
    assert_eq!(
        on_disk, expected,
        "protocol/fixtures holds exactly one file per message"
    );
}

#[test]
fn encoding_sorts_keys_at_every_level() {
    let bytes = encode(&to_shell_examples()[1]);
    assert_eq!(
        String::from_utf8(bytes).unwrap(),
        r#"{"id":1,"projects":[{"apps":["/work/toy_umbrella/apps/toy_app"],"kind":"umbrella","path":"/work/toy_umbrella"},{"apps":[],"kind":"rebar3","path":"/work/toy_umbrella"}],"root":"/work/toy_umbrella","type":"workspace"}"#
    );
}

#[test]
fn oversized_frame_is_rejected() {
    let mut r = Cursor::new(u32::MAX.to_be_bytes().to_vec());
    assert_eq!(
        read_frame(&mut r).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
}

#[test]
fn a_stream_cut_inside_a_frame_header_is_an_error() {
    for cut in 1..4 {
        let mut r = Cursor::new(vec![0u8; cut]);
        assert_eq!(
            read_frame(&mut r).unwrap_err().kind(),
            std::io::ErrorKind::UnexpectedEof,
            "{cut} header bytes"
        );
    }
}

#[test]
fn an_unknown_message_type_decodes_but_a_malformed_known_one_does_not() {
    let unknown = decode::<ToShell>(br#"{"type":"from_a_newer_core","x":1}"#).unwrap();
    assert_eq!(unknown, ToShell::Unknown);
    assert!(decode::<ToShell>(br#"{"type":"hello"}"#).is_err());
    assert!(decode::<ToShell>(br#"{"os_pid":1}"#).is_err());
}
