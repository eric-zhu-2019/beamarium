//! Dev-only control socket for `beamarium-drive`. One request line in, one reply line out.

use std::io::{self, BufRead as _, BufReader, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;

use beamarium_app::core_client::CoreStatus;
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
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    cx.on_app_quit(move |_| {
        let _ = std::fs::remove_file(&path);
        async {}
    })
    .detach();
    let (tx, mut requests) = futures::channel::mpsc::unbounded::<Request>();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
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
    let value = match what {
        "status" => return Ok(ws.status.label().into()),
        "title" => return Ok(window.window_title()),
        "notice" => return Ok(ws.notice().unwrap_or("").into()),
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
        }),
        _ => return Err(format!("unknown query {what:?}")),
    };
    Ok(value.to_string())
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
