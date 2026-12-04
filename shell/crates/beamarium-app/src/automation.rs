//! Dev-only control socket for `beamarium-drive`. One request line in, one reply line out.

use std::io::{self, BufRead as _, BufReader, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

use beamarium_app::core_client::CoreStatus;
use beamarium_app::servers::Button;
use beamarium_servers::settings::SourceSetting;
use beamarium_servers::{Channel, ServerKind};
use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedSender;
use gpui::{
    AnyWindowHandle, App, Entity, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, Window, point, px, size,
};
use serde_json::json;

use crate::Workspace;

type Request = (String, mpsc::Sender<String>);

pub fn serve(
    path: PathBuf,
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    cx: &mut App,
) -> io::Result<()> {
    let (listener, bound) = bind(&path)?;
    cx.on_app_quit(move |_| {
        remove_if_bound(&path, bound);
        async {}
    })
    .detach();
    let (tx, mut requests) = futures::channel::mpsc::unbounded::<Request>();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if !peer_is_us(&stream) {
                continue;
            }
            let tx = tx.clone();
            thread::spawn(move || serve_client(stream, tx));
        }
    });
    cx.spawn(async move |cx| {
        while let Some((line, reply)) = requests.next().await {
            let out = window
                .update(cx, |_, window, cx| {
                    let out = execute(&line, window, &workspace, cx);
                    window.refresh();
                    out
                })
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = reply.send(out.unwrap_or_else(|e| format!("error {e}")));
        }
    })
    .detach();
    Ok(())
}

/// The device and inode of the socket file we bound.
type Bound = (u64, u64);

/// Binds a socket only this user can connect to. A stale socket at `path` is replaced. Any
/// other file there is left alone and fails the bind.
fn bind(path: &Path) -> io::Result<(UnixListener, Bound)> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket()) {
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    let meta = std::fs::symlink_metadata(path)?;
    Ok((listener, (meta.dev(), meta.ino())))
}

/// Removes `path` only if it is still the socket that `bind` made.
fn remove_if_bound(path: &Path, bound: Bound) {
    if std::fs::symlink_metadata(path).is_ok_and(|m| (m.dev(), m.ino()) == bound) {
        let _ = std::fs::remove_file(path);
    }
}

fn peer_is_us(stream: &UnixStream) -> bool {
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: the fd is a live socket and both out-pointers are valid.
    let ok = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } == 0;
    // SAFETY: geteuid(2) has no preconditions.
    ok && uid == unsafe { libc::geteuid() }
}

fn serve_client(stream: UnixStream, tx: UnboundedSender<Request>) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { return };
        let (reply_tx, reply_rx) = mpsc::channel();
        if tx.unbounded_send((line, reply_tx)).is_err() {
            return;
        }
        let Ok(reply) = reply_rx.recv() else { return };
        if writeln!(writer, "{reply}").is_err() {
            return;
        }
    }
}

fn execute(
    line: &str,
    window: &mut Window,
    workspace: &Entity<Workspace>,
    cx: &mut App,
) -> Result<String, String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    match words.as_slice() {
        ["dispatch", name] => {
            let action = cx.build_action(name, None).map_err(|e| e.to_string())?;
            window.dispatch_action(action, cx);
            Ok("ok".into())
        }
        ["key", keystroke] => {
            // `Keystroke::parse` wants a `&'static str`. Leaking a few bytes per dev command is fine.
            let source: &'static str = Box::leak(keystroke.to_string().into_boxed_str());
            let keystroke = Keystroke::parse(source).map_err(|e| e.to_string())?;
            window.dispatch_keystroke(keystroke, cx);
            Ok("ok".into())
        }
        ["click", x, y] => {
            let position = point(px(number(x)?), px(number(y)?));
            let down = MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            };
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    ..Default::default()
                }),
                cx,
            );
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }),
                cx,
            );
            Ok("ok".into())
        }
        ["resize", w, h] => {
            window.resize(size(px(number(w)?), px(number(h)?)));
            Ok("ok".into())
        }
        ["window-id"] => window_number(window).map(|n| n.to_string()),
        ["minimize"] => {
            window.minimize_window();
            Ok("ok".into())
        }
        ["activate"] => {
            window.activate_window();
            Ok("ok".into())
        }
        ["press", server, button] => {
            let kind = server_kind(server)?;
            let button = Button::parse(button).ok_or_else(|| format!("no button {button:?}"))?;
            workspace.update(cx, |ws, cx| ws.press(kind, button, cx));
            Ok("ok".into())
        }
        ["set-source", server, source] => {
            let kind = server_kind(server)?;
            let source = SourceSetting::parse(source)?;
            workspace.read(cx).servers.set_source(kind, source);
            Ok("ok".into())
        }
        ["set-channel", server, channel] => {
            let kind = server_kind(server)?;
            let channel = match *channel {
                "stable" => Channel::Stable,
                "nightly" => Channel::Nightly,
                _ => return Err(format!("no channel {channel:?}")),
            };
            workspace.read(cx).servers.set_channel(kind, channel);
            Ok("ok".into())
        }
        ["frames", "start"] => {
            workspace.update(cx, |ws, cx| ws.start_frames(cx));
            Ok("ok".into())
        }
        ["frames", "stop"] => {
            workspace.update(cx, |ws, cx| {
                ws.frames = None;
                cx.notify();
            });
            Ok("ok".into())
        }
        ["mark-paint"] => {
            // The next painted frame renders every change made before this request.
            let next = workspace.update(cx, |ws, cx| {
                cx.notify();
                ws.paints + 1
            });
            Ok(next.to_string())
        }
        ["query", what] => query(what, window, workspace.read(cx), cx),
        _ => Err(format!("unknown command {line:?}")),
    }
}

fn query(what: &str, window: &Window, ws: &Workspace, cx: &App) -> Result<String, String> {
    let regions = || {
        let regions = ws.regions.borrow();
        let map: serde_json::Map<String, serde_json::Value> = regions
            .iter()
            .map(|(name, b)| {
                let r = [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from);
                (name.to_string(), json!(r))
            })
            .collect();
        serde_json::Value::Object(map)
    };
    let core_pid = match ws.status {
        CoreStatus::Connected { os_pid } => json!(os_pid),
        _ => json!(null),
    };
    let projects = || serde_json::to_value(&ws.projects).expect("projects serialize");
    let servers = || {
        let shown = ws.shown_items();
        let items: Vec<_> = ws
            .servers
            .items()
            .iter()
            .zip(shown)
            .map(|(item, (_, text, buttons))| {
                json!({
                    "server": item.kind.key(),
                    "id": item.id.map(|id| id.to_string()),
                    "text": text,
                    "buttons": buttons.iter().map(|b| b.key()).collect::<Vec<_>>(),
                })
            })
            .collect();
        json!(items)
    };
    let lsp = || {
        let clients: Vec<_> = ws
            .clients
            .iter()
            .map(|((kind, root), client)| {
                let status = client.status();
                json!({
                    "server": kind.key(),
                    "root": root,
                    "text": status.text(kind.name()),
                    "reason": match status {
                        beamarium_lsp::Status::Failed { reason, .. } => Some(reason),
                        _ => None,
                    },
                    "pid": client.pid(),
                    "exe": client.binary().map(|b| b.exe),
                })
            })
            .collect();
        json!(clients)
    };
    let prompt = || ws.prompt().map(|(_, text)| text).unwrap_or_default();
    let settings = || {
        let rows: Vec<_> = ws
            .servers
            .settings_rows()
            .into_iter()
            .map(|row| {
                json!({
                    "server": row.kind.key(),
                    "in_use": row.in_use_text(),
                    "version": row.version().cloned().map(String::from),
                    "source": row.source.map(String::from),
                    "channel": row.channel,
                })
            })
            .collect();
        json!({ "open": ws.settings_open, "servers": rows })
    };
    let value = match what {
        "status" => return Ok(ws.status.label().into()),
        "title" => return Ok(window.window_title()),
        "notice" => return Ok(ws.notice().unwrap_or("").into()),
        "prompt" => return Ok(prompt()),
        "servers" => servers(),
        "lsp" => lsp(),
        "settings" => settings(),
        "frames" => match ws.frames {
            Some(f) => json!({
                "count": f.count,
                "fps": f.fps(std::time::Instant::now()),
                "max_ms": f.max.as_secs_f64() * 1000.0,
                "stall_ticks": f.ticks,
                "stall_max_ms": f.max_late.as_secs_f64() * 1000.0,
            }),
            None => json!(null),
        },
        "paints" => json!(ws.paints),
        "socket_dir" => return Ok(ws.core.socket_dir().display().to_string()),
        "core_pid" => core_pid,
        "regions" => regions(),
        "projects" => projects(),
        "actions" => json!(
            cx.all_action_names()
                .iter()
                .filter(|n| n.starts_with("beamarium::"))
                .collect::<Vec<_>>()
        ),
        "state" => json!({
            "status": ws.status.label(),
            "title": window.window_title(),
            "notice": ws.notice(),
            "core_pid": core_pid,
            "socket_dir": ws.core.socket_dir(),
            "projects": projects(),
            "regions": regions(),
            "servers": servers(),
            "lsp": lsp(),
            "log_open": ws.log_open.map(|k| k.key()),
            "prompt": prompt(),
            "settings": settings(),
        }),
        _ => return Err(format!("unknown query {what:?}")),
    };
    Ok(value.to_string())
}

fn server_kind(key: &str) -> Result<ServerKind, String> {
    ServerKind::parse(key).ok_or_else(|| format!("no server {key:?}; use expert or elp"))
}

fn number(s: &str) -> Result<f32, String> {
    s.parse().map_err(|_| format!("not a number: {s:?}"))
}

/// The CGWindowID that `screencapture -l` takes, which AppKit calls the window number.
fn window_number(window: &Window) -> Result<isize, String> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = HasWindowHandle::window_handle(window).map_err(|e| e.to_string())?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return Err("not an AppKit window".into());
    };
    // SAFETY: the handle borrows a live NSView owned by this window, and `window` and
    // `windowNumber` are plain AppKit getters called on the main thread.
    unsafe {
        let view: &AnyObject = appkit.ns_view.cast().as_ref();
        let ns_window: *mut AnyObject = msg_send![view, window];
        let ns_window = ns_window.as_ref().ok_or("view has no window")?;
        Ok(msg_send![ns_window, windowNumber])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("bm-auto-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn bind_refuses_to_replace_a_regular_file() {
        let path = temp_path("file");
        std::fs::write(&path, "keep me").unwrap();
        assert!(bind(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep me");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn bind_replaces_a_stale_socket_with_a_private_one_that_admits_us() {
        let path = temp_path("stale");
        drop(UnixListener::bind(&path).unwrap());
        let (listener, bound) = bind(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let _client = UnixStream::connect(&path).unwrap();
        assert!(peer_is_us(&listener.accept().unwrap().0));
        remove_if_bound(&path, bound);
        assert!(!path.exists());
    }

    #[test]
    fn quit_leaves_a_path_that_is_no_longer_our_socket() {
        let path = temp_path("replaced");
        let (_listener, bound) = bind(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "someone else").unwrap();
        remove_if_bound(&path, bound);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "someone else");
        std::fs::remove_file(&path).unwrap();
    }
}
