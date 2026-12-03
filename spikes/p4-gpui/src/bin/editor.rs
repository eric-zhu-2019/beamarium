use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, InteractiveElement as _, IntoElement, Keystroke,
    ParentElement as _, Render, Styled as _, Window, WindowBounds, WindowOptions, actions, canvas,
    div, px, size,
};
use gpui_component::{
    Root, Theme, ThemeMode,
    highlighter::{Diagnostic, DiagnosticSeverity, GrammarConfig, LanguageRegistry},
    input::{Editor, EditorState, InputEditsEvent, InputEvent, Position, RopeExt as _},
};

actions!(elide, [FormatLine1, Reload, AddDiagnostic, Quit]);

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
fn ms() -> f64 {
    START.get().unwrap().elapsed().as_secs_f64() * 1000.0
}

fn register_grammars() {
    let reg = LanguageRegistry::singleton();
    let erl = GrammarConfig::new(
        "erlang",
        tree_sitter::Language::new(tree_sitter_erlang::LANGUAGE),
        vec![],
        tree_sitter_erlang::HIGHLIGHTS_QUERY,
        "",
        "",
    );
    reg.register("erlang", &erl);
    let heex = GrammarConfig::new(
        "heex",
        tree_sitter::Language::new(tree_sitter_heex::LANGUAGE),
        vec![],
        tree_sitter_heex::HIGHLIGHTS_QUERY,
        tree_sitter_heex::INJECTIONS_QUERY,
        "",
    );
    if std::env::var("NO_HEEX").is_err() {
        reg.register("heex", &heex);
    }
    println!("[{:.0}ms] registry languages: {:?}", ms(), {
        let mut l = reg.languages();
        l.sort();
        l
    });
}

fn lang_for(path: &PathBuf) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "ex" | "exs" => "elixir",
        "erl" | "hrl" => "erlang",
        "heex" => "heex",
        _ => "text",
    }
}

struct Ed {
    state: Entity<EditorState>,
    path: PathBuf,
    first_paint: bool,
    fmt_count: usize,
    pending_key: Option<Instant>,
    key_lat: Vec<f64>,
    render_start: Option<Instant>,
    frame_cpu: Vec<f64>,
    dispatch: Vec<f64>,
    _subs: Vec<gpui::Subscription>,
}

impl Ed {
    fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let t = Instant::now();
        let text = std::fs::read_to_string(&path).expect("read file");
        let read_ms = t.elapsed().as_secs_f64() * 1000.0;
        let lang = lang_for(&path);
        let t = Instant::now();
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(lang)
                .default_value(text)
        });
        println!(
            "[{:.0}ms] read {:.1}ms, EditorState::new+default_value {:.1}ms, lang={lang}, lines={}",
            ms(),
            read_ms,
            t.elapsed().as_secs_f64() * 1000.0,
            state.read(cx).text().lines_len()
        );
        let s1 = cx.subscribe(&state, |_, _, ev: &InputEditsEvent, _| {
            for (edit, rope) in ev.edits() {
                let ins = rope.slice(edit.start_byte..edit.new_end_byte).to_string();
                println!(
                    "[{:.0}ms] InputEditsEvent: bytes {}..{} -> {}..{} pos {:?}->{:?} inserted {:?}",
                    ms(),
                    edit.start_byte,
                    edit.old_end_byte,
                    edit.start_byte,
                    edit.new_end_byte,
                    (edit.start_position.row, edit.start_position.column),
                    (edit.old_end_position.row, edit.old_end_position.column),
                    ins
                );
            }
        });
        let s2 = cx.subscribe(&state, |_, _, ev: &InputEvent, _| {
            if let InputEvent::Change = ev {
                println!("[{:.0}ms] InputEvent::Change", ms());
            }
        });
        Self {
            state,
            path,
            first_paint: false,
            fmt_count: 0,
            pending_key: None,
            key_lat: vec![],
            render_start: None,
            frame_cpu: vec![],
            dispatch: vec![],
            _subs: vec![s1, s2],
        }
    }

    fn dump(&self, label: &str, cx: &App) {
        let s = self.state.read(cx);
        let text = s.text();
        let head: Vec<String> = (0..4.min(text.lines_len()))
            .map(|i| text.slice_line(i).to_string().trim_end().to_string())
            .collect();
        println!(
            "[{:.0}ms] {label}: diagnostics={} cursor={} sel={:?} lines={} head={:?}",
            ms(),
            s.diagnostics().map(|d| d.len()).unwrap_or(0),
            s.cursor(),
            s.selected_range(),
            text.lines_len(),
            head
        );
    }

    fn format_line1(&mut self, _: &FormatLine1, window: &mut Window, cx: &mut Context<Self>) {
        self.fmt_count += 1;
        let n = self.fmt_count;
        self.dump("before FormatLine1", cx);
        self.state.update(cx, |s, cx| {
            let line0 = s.text().slice_line(0).to_string();
            let end = line0.trim_end_matches('\n').chars().count() as u32;
            let edit = lsp_types::TextEdit {
                range: lsp_types::Range {
                    start: Position::new(0, 0),
                    end: Position::new(0, end),
                },
                new_text: format!("# formatted #{n} {}", line0.trim_end()),
            };
            let keep = std::env::var("KEEP_CURSOR").is_ok();
            let sel = s.selected_range();
            let old_len = s.text().line_end_offset(0);
            let new_len = edit.new_text.len();
            s.apply_lsp_edits(&vec![edit], window, cx);
            if keep {
                let shift = |o: usize| if o >= old_len { o + new_len - old_len } else { o };
                s.set_selected_range(shift(sel.start)..shift(sel.end), cx);
            }
        });
        self.dump("after FormatLine1 (apply_lsp_edits)", cx);
    }

    fn reload(&mut self, _: &Reload, window: &mut Window, cx: &mut Context<Self>) {
        let text = std::fs::read_to_string(&self.path).unwrap();
        let text = format!("# reloaded from disk\n{text}");
        self.state.update(cx, |s, cx| s.set_value(text, window, cx));
        self.dump("after Reload (set_value)", cx);
    }

    fn add_diag(&mut self, _: &AddDiagnostic, _: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            let line = 4u32;
            let len = s.text().slice_line(line as usize).to_string().trim_end().chars().count() as u32;
            if let Some(d) = s.diagnostics_mut() {
                d.push(
                    Diagnostic::new(Position::new(line, 2)..Position::new(line, len), "prototype: undefined function foo/1")
                        .with_severity(DiagnosticSeverity::Error)
                        .with_source("elide-proto"),
                );
                println!("[{:.0}ms] diagnostics_mut().push ok, count={}", ms(), d.len());
            } else {
                println!("diagnostics_mut() returned None");
            }
            cx.notify();
        });
    }

    fn type_str(&mut self, s: &str, window: &mut Window, cx: &mut Context<Self>) {
        for ch in s.chars() {
            let st: &'static str = ch.to_string().leak();
            let ks = Keystroke::parse(st).unwrap();
            self.pending_key = Some(Instant::now());
            window.dispatch_keystroke(ks, cx);
        }
    }
}

impl Render for Ed {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_start = Some(Instant::now());
        let this = cx.entity();
        div()
            .size_full()
            .key_context("Elide")
            .on_action(cx.listener(Self::format_line1))
            .on_action(cx.listener(Self::reload))
            .on_action(cx.listener(Self::add_diag))
            .child(Editor::new(&self.state).h_full())
            .child(
                // Trailing canvas: its paint runs after the editor painted this frame.
                canvas(|_, _, _| (), move |_, _, _, cx| {
                    this.update(cx, |ed, _| {
                        if !ed.first_paint {
                            ed.first_paint = true;
                            println!("[{:.0}ms] FIRST PAINT (editor painted)", ms());
                        }
                        if let Some(t) = ed.render_start.take() {
                            ed.frame_cpu.push(t.elapsed().as_secs_f64() * 1000.0);
                        }
                        if let Some(t) = ed.pending_key.take() {
                            ed.key_lat.push(t.elapsed().as_secs_f64() * 1000.0);
                        }
                    });
                })
                .absolute()
                .size(px(1.)),
            )
    }
}

fn pct(v: &mut Vec<f64>, p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if v.is_empty() {
        return f64::NAN;
    }
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn shot(slug: &str) {
    let dir = env!("CARGO_MANIFEST_DIR");
    let out = std::process::Command::new(format!("{dir}/tools/shot"))
        .arg(std::process::id().to_string())
        .arg(format!("{dir}/shots/{slug}.png"))
        .output();
    match out {
        Ok(o) => print!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)),
        Err(e) => println!("shot failed: {e}"),
    }
}

fn main() {
    START.set(Instant::now()).unwrap();
    let path = PathBuf::from(std::env::args().nth(1).expect("usage: editor FILE"));
    let script = std::env::var("ELIDE_SCRIPT").unwrap_or_default();
    let slug = std::env::var("ELIDE_SLUG").unwrap_or_else(|_| "editor".into());
    gpui_platform::application().run(move |cx: &mut App| {
        gpui_component::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        register_grammars();
        cx.bind_keys([
            gpui::KeyBinding::new("cmd-shift-f", FormatLine1, None),
            gpui::KeyBinding::new("cmd-shift-r", Reload, None),
            gpui::KeyBinding::new("cmd-shift-d", AddDiagnostic, None),
            gpui::KeyBinding::new("cmd-q", Quit, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        let bounds = Bounds::centered(None, size(px(1000.), px(700.)), cx);
        let mut ed_handle = None;
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| {
                let ed = cx.new(|cx| Ed::new(path.clone(), window, cx));
                ed_handle = Some(ed.clone());
                ed.update(cx, |ed, cx| ed.state.update(cx, |s, cx| s.focus(window, cx)));
                cx.new(|cx| Root::new(ed, window, cx))
            },
        )
        .unwrap();
        cx.activate(true);
        let ed = ed_handle.unwrap();
        if script.is_empty() {
            return;
        }
        let window = cx.windows()[0];
        cx.spawn(async move |cx| {
            let exec = cx.background_executor().clone();
            let wait = |ms: u64| exec.timer(Duration::from_millis(ms));
            wait(std::env::var("ELIDE_DELAY").ok().and_then(|v| v.parse().ok()).unwrap_or(1500)).await;
            let upd = |cx: &mut gpui::AsyncApp, f: &dyn Fn(&mut Ed, &mut Window, &mut Context<Ed>)| {
                window
                    .update(cx, |_, window, cx| ed.update(cx, |e, cx| f(e, window, cx)))
                    .unwrap()
            };
            let key = |cx: &mut gpui::AsyncApp, k: &'static str| {
                window
                    .update(cx, |_, w, cx| {
                        ed.update(cx, |e, _| e.pending_key = Some(Instant::now()));
                        let t = Instant::now();
                        w.dispatch_keystroke(Keystroke::parse(k).unwrap(), cx);
                        let d = t.elapsed().as_secs_f64() * 1000.0;
                        ed.update(cx, |e, _| e.dispatch.push(d));
                    })
                    .unwrap()
            };
            for step in script.split(',') {
                match step {
                    "shot" => {
                        shot(&slug);
                    }
                    "type" => {
                        upd(cx, &|e, w, cx| {
                            e.state.update(cx, |s, cx| s.set_cursor_position(Position::new(2, 0), w, cx));
                        });
                        for k in ["x", "y", "z"] {
                            key(cx, k);
                        }
                        upd(cx, &|e, _, cx| e.dump("after typing xyz at line 3", cx));
                    }
                    "fmt" => upd(cx, &|e, w, cx| e.format_line1(&FormatLine1, w, cx)),
                    "fmtkey" => {
                        key(cx, "cmd-shift-f");
                        upd(cx, &|e, _, cx| e.dump("after cmd-shift-f keystroke", cx));
                    }
                    "type2" => {
                        key(cx, "Q");
                        key(cx, "Q");
                        upd(cx, &|e, _, cx| e.dump("after typing QQ", cx));
                    }
                    "diag" => upd(cx, &|e, w, cx| e.add_diag(&AddDiagnostic, w, cx)),
                    "reload" => upd(cx, &|e, w, cx| e.reload(&Reload, w, cx)),
                    "bench" => {
                        // Typing benchmark: 200 keystrokes deep in the file, one per 16ms.
                        upd(cx, &|e, w, cx| {
                            let mid = (e.state.read(cx).text().lines_len() / 2) as u32;
                            e.state.update(cx, |s, cx| s.set_cursor_position(Position::new(mid, 4), w, cx));
                            e.key_lat.clear();
                            e.frame_cpu.clear();
                            e.dispatch.clear();
                        });
                        wait(500).await;
                        let t = Instant::now();
                        for i in 0..200 {
                            let c = if i % 20 == 19 { "\n" } else { "a" };
                            key(cx, if c == "\n" { "enter" } else { "a" });
                            wait(16).await;
                        }
                        wait(300).await;
                        upd(cx, &|e, _, _| {
                            let n = e.key_lat.len();
                            let mut v = e.key_lat.clone();
                            let mut f = e.frame_cpu.clone();
                            let mut d = e.dispatch.clone();
                            println!(
                                "[{:.0}ms] TYPING BENCH: dispatch_keystroke (edit+reparse on main thread) p50 {:.2}ms p95 {:.2}ms max {:.2}ms; frame CPU (render..editor painted) over {} frames p50 {:.2}ms p95 {:.2}ms max {:.2}ms",
                                ms(), pct(&mut d, 0.5), pct(&mut d, 0.95), pct(&mut d, 1.0), f.len(), pct(&mut f, 0.5), pct(&mut f, 0.95), pct(&mut f, 1.0)
                            );
                            println!(
                                "[{:.0}ms] TYPING BENCH: {} keys in {:.0}ms, keystroke->editor-painted latency over {n} frames: p50 {:.2}ms p95 {:.2}ms max {:.2}ms",
                                ms(),
                                200,
                                t.elapsed().as_secs_f64() * 1000.0,
                                pct(&mut v, 0.5),
                                pct(&mut v, 0.95),
                                pct(&mut v, 1.0)
                            );
                        });
                    }
                    "quit" => {
                        cx.update(|cx| cx.quit());
                    }
                    s if s.starts_with("wait") => {
                        wait(s[4..].parse().unwrap()).await;
                    }
                    s if s.starts_with("slug=") => {}
                    other => println!("unknown step {other}"),
                }
                wait(400).await;
            }
        })
        .detach();
    });
}
