//! Drives a dev build of the shell through its `--automation` socket, and the server store
//! and a fake release server for live checks.

mod fake_releases;
mod perf_servers;
mod servers;

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::thread;
use std::time::{Duration, Instant};

const USAGE: &str = "usage: beamarium-drive <command> --socket <path>

commands:
  wait-ready [--timeout <secs>]   wait for `Core connected`, then print `ready core=up`
  dispatch <action>               e.g. beamarium::RestartCore, beamarium::Quit
  key <keystroke>                 e.g. cmd-q
  click <x> <y>                   window coordinates, as `query regions` reports them
  resize <width> <height>
  query <what>                    status, title, notice, regions, projects, core_pid,
                                  socket_dir, actions, servers, prompt, settings, frames,
                                  or state
  press <server> <button>         server expert or elp; button download, use-my-own,
                                  check-now, retry, restart-to-update, choose-binary
  set-source <server> <source>    managed, pinned:<version>, path:<file>, or path:
  set-channel <server> <channel>  stable or nightly
  frames start|stop               time every frame; read with `query frames`
  state                           same as `query state`
  window-id                       the CGWindowID for screencapture -l
  shot <out.png>                  capture the window
  sleep <ms>
  run <scenario>                  run a file of these commands, one per line, # for comments
  run perf-servers [...]          the E2a perf probe; needs no --socket

without --socket:
  servers <install|check|report-failed|state> ...
  fake-releases [serve|publish|mode|log] ...";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let socketless = match words.as_slice() {
        ["servers", rest @ ..] => Some(servers::main(rest)),
        ["fake-releases", rest @ ..] => Some(fake_releases::main(rest)),
        ["run", "perf-servers", rest @ ..] => Some(perf_servers::main(rest)),
        _ => None,
    };
    if let Some(result) = socketless {
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("beamarium-drive: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let socket = match args.iter().position(|a| a == "--socket") {
        Some(i) if i + 1 < args.len() => PathBuf::from(args.drain(i..i + 2).nth(1).unwrap()),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&socket, &words) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("beamarium-drive: {e}");
            ExitCode::FAILURE
        }
    }
}

/// How long a one-shot command waits for the shell's reply.
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

fn run(socket: &Path, words: &[&str]) -> Result<(), String> {
    match words {
        ["wait-ready"] => wait_ready(socket, Duration::from_secs(60)),
        ["wait-ready", "--timeout", secs] => {
            let secs = secs.parse().map_err(|_| format!("bad timeout {secs:?}"))?;
            wait_ready(socket, Duration::from_secs(secs))
        }
        ["state"] => print(request(socket, "query state", REPLY_TIMEOUT)?),
        ["shot", out] => {
            let id = request(socket, "window-id", REPLY_TIMEOUT)?;
            let status = Command::new("screencapture")
                .args(["-x", "-o", "-l", &id, out])
                .status()
                .map_err(|e| format!("screencapture: {e}"))?;
            if !status.success() {
                return Err(format!("screencapture exited with {status}"));
            }
            print(format!("shot window {id} -> {out}"))
        }
        ["sleep", ms] => {
            let ms = ms.parse().map_err(|_| format!("bad sleep {ms:?}"))?;
            thread::sleep(Duration::from_millis(ms));
            Ok(())
        }
        ["run", scenario] => {
            let text = std::fs::read_to_string(scenario).map_err(|e| format!("{scenario}: {e}"))?;
            for line in text.lines().map(str::trim) {
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                println!("> {line}");
                let words: Vec<&str> = line.split_whitespace().collect();
                run(socket, &words)?;
            }
            Ok(())
        }
        [
            "dispatch" | "key" | "click" | "resize" | "query" | "window-id" | "press"
            | "set-source" | "set-channel" | "frames",
            ..,
        ] => print(request(socket, &words.join(" "), REPLY_TIMEOUT)?),
        _ => Err(USAGE.into()),
    }
}

fn print(line: String) -> Result<(), String> {
    println!("{line}");
    Ok(())
}

/// Sends one command line and returns the shell's reply. A shell that quits on the command
/// closes the socket instead of replying, which counts as `ok`. No reply within `timeout` is an
/// error.
fn request(socket: &Path, line: &str, timeout: Duration) -> Result<String, String> {
    let mut stream =
        UnixStream::connect(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    stream
        .set_read_timeout(Some(timeout.max(Duration::from_millis(1))))
        .map_err(|e| e.to_string())?;
    writeln!(stream, "{line}").map_err(|e| e.to_string())?;
    let mut reply = String::new();
    let read = BufReader::new(stream)
        .read_line(&mut reply)
        .map_err(|e| e.to_string())?;
    match reply.trim_end_matches('\n') {
        _ if read == 0 => Ok("ok (shell closed the socket)".into()),
        r if r.starts_with("error ") => Err(r.to_string()),
        r => Ok(r.to_string()),
    }
}

fn wait_ready(socket: &Path, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let mut last = String::from("no reply");
    while Instant::now() < deadline {
        match request(
            socket,
            "query status",
            deadline.saturating_duration_since(Instant::now()),
        ) {
            Ok(status) if status == "Core connected" => return print("ready core=up".into()),
            Ok(status) => last = status,
            Err(e) => last = e,
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(format!("not ready after {timeout:?}: {last}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_gives_up_on_a_shell_that_never_replies() {
        let socket = std::env::temp_dir().join(format!("bm-drive-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&socket);
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let started = Instant::now();
        let result = request(&socket, "query status", Duration::from_millis(200));
        drop(listener);
        let _ = std::fs::remove_file(&socket);
        assert!(result.is_err(), "got {result:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
