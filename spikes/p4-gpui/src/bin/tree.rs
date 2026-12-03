use std::{
    collections::HashMap,
    io::BufRead,
    sync::mpsc,
    time::{Duration, Instant},
};

use gpui::{
    App, AppContext as _, Bounds, Context, FocusHandle, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, PathBuilder, Pixels, Point, Render, ScrollEvent,
    StatefulInteractiveElement as _, Styled as _, Window, WindowBounds, WindowOptions, actions,
    canvas, div, hsla, point, px, size,
};
use serde::Deserialize;

actions!(tree, [ToggleLayout, Quit]);

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
fn ms() -> f64 {
    START.get().unwrap().elapsed().as_secs_f64() * 1000.0
}

#[derive(Deserialize, Clone)]
struct Node {
    id: String,
    kind: String,
    pid: String,
    #[serde(default)]
    mailbox: u64,
    #[serde(default)]
    hidden: u64,
    #[serde(default)]
    children: Vec<Node>,
}

#[derive(Deserialize)]
struct Snapshot {
    seq: u64,
    root: Node,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Dir {
    TopDown,
    LeftRight,
}

struct Card {
    key: String,
    label: String,
    pid: String,
    mailbox: u64,
    supervisor: bool,
    more: Option<u64>,
    x: f32,
    y: f32,
}

struct Layout {
    cards: Vec<Card>,
    edges: Vec<(usize, usize)>,
    w: f32,
    h: f32,
}

const CW: f32 = 170.;
const CH: f32 = 58.;
const GAP_BREADTH: f32 = 14.;
const GAP_DEPTH: f32 = 46.;

/// Tidy layout: every subtree gets a breadth band equal to the sum of its
/// children's bands; a parent sits centered over its children's span.
/// Pure: depends only on the tree, the card size and the direction.
fn layout(root: &Node, dir: Dir) -> Layout {
    let (breadth, depth) = match dir {
        Dir::TopDown => (CW, CH),
        Dir::LeftRight => (CH, CW),
    };
    let mut out = Layout { cards: vec![], edges: vec![], w: 0., h: 0. };
    // Returns (card index, center along breadth axis, extent end).
    fn place(
        n: &Node,
        key: String,
        level: usize,
        start: f32,
        breadth: f32,
        depth: f32,
        dir: Dir,
        out: &mut Layout,
    ) -> (usize, f32) {
        let mut kids: Vec<(usize, f32)> = vec![];
        let mut cursor = start;
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for c in &n.children {
            let ord = seen.entry(c.id.as_str()).or_insert(0);
            let ckey = format!("{key}/{}#{}", c.id, ord);
            *ord += 1;
            let (idx, end) = place(c, ckey, level + 1, cursor, breadth, depth, dir, out);
            kids.push((idx, end));
            cursor = end + GAP_BREADTH;
        }
        if n.hidden > 0 {
            let idx = out.cards.len();
            let d = (level + 1) as f32 * (depth + GAP_DEPTH);
            out.cards.push(card_at(
                Card {
                    key: format!("{key}/+more"),
                    label: format!("+{} more", n.hidden),
                    pid: String::new(),
                    mailbox: 0,
                    supervisor: false,
                    more: Some(n.hidden),
                    x: 0.,
                    y: 0.,
                },
                cursor,
                d,
                dir,
            ));
            kids.push((idx, cursor + breadth));
            cursor += breadth + GAP_BREADTH;
        }
        let (center, end) = if kids.is_empty() {
            (start + breadth / 2., start + breadth)
        } else {
            let first = coord(&out.cards[kids[0].0], dir) + breadth / 2.;
            let last = coord(&out.cards[kids[kids.len() - 1].0], dir) + breadth / 2.;
            ((first + last) / 2., (cursor - GAP_BREADTH).max(start + breadth))
        };
        let idx = out.cards.len();
        let d = level as f32 * (depth + GAP_DEPTH);
        out.cards.push(card_at(
            Card {
                key,
                label: n.id.trim_start_matches("'Elixir.").trim_end_matches('\'').to_string(),
                pid: n.pid.clone(),
                mailbox: n.mailbox,
                supervisor: n.kind == "supervisor",
                more: None,
                x: 0.,
                y: 0.,
            },
            center - breadth / 2.,
            d,
            dir,
        ));
        for (k, _) in kids {
            out.edges.push((idx, k));
        }
        (idx, end)
    }
    fn coord(c: &Card, dir: Dir) -> f32 {
        match dir {
            Dir::TopDown => c.x,
            Dir::LeftRight => c.y,
        }
    }
    fn card_at(mut c: Card, b: f32, d: f32, dir: Dir) -> Card {
        match dir {
            Dir::TopDown => (c.x, c.y) = (b, d),
            Dir::LeftRight => (c.x, c.y) = (d, b),
        }
        c
    }
    place(root, root.id.clone(), 0, 0., breadth, depth, dir, &mut out);
    out.w = out.cards.iter().map(|c| c.x + CW).fold(0., f32::max);
    out.h = out.cards.iter().map(|c| c.y + CH).fold(0., f32::max);
    out
}

fn count(n: &Node) -> usize {
    1 + n.children.iter().map(count).sum::<usize>()
}

struct TreeView {
    focus: FocusHandle,
    root: Option<Node>,
    seq: u64,
    dir: Dir,
    layout: Option<Layout>,
    pan: Point<Pixels>,
    zoom: f32,
    drag_from: Option<(Point<Pixels>, Point<Pixels>)>,
    dragged: bool,
    prev_pids: HashMap<String, String>,
    flash_until: HashMap<String, Instant>,
    pan_bench: Option<Instant>,
    st: std::rc::Rc<std::cell::RefCell<Stats>>,
}

#[derive(Default)]
struct Stats {
    render_start: Option<Instant>,
    last_paint: Option<Instant>,
    frame_cpu: Vec<f64>,
    frame_dt: Vec<f64>,
    edge_paint: Vec<f64>,
    bench: bool,
    report_next_paint: Option<String>,
}

fn pct(v: &[f64], p: f64) -> f64 {
    let mut v = v.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if v.is_empty() {
        return f64::NAN;
    }
    v[((v.len() - 1) as f64 * p).round() as usize]
}

impl TreeView {
    fn ingest(&mut self, snap: Snapshot) {
        let t = Instant::now();
        let l = layout(&snap.root, self.dir);
        let lay_ms = t.elapsed().as_secs_f64() * 1000.0;
        let mut flashed = vec![];
        for c in &l.cards {
            if c.more.is_some() {
                continue;
            }
            if let Some(old) = self.prev_pids.get(&c.key)
                && *old != c.pid
            {
                flashed.push(format!("{} {} -> {}", c.key, old, c.pid));
                self.flash_until.insert(c.key.clone(), Instant::now() + Duration::from_secs(1));
            }
        }
        self.prev_pids = l.cards.iter().map(|c| (c.key.clone(), c.pid.clone())).collect();
        println!(
            "[{:.0}ms] snapshot seq={} vertices={} cards={} layout={:.3}ms flashes={}",
            ms(),
            snap.seq,
            count(&snap.root),
            l.cards.len(),
            lay_ms,
            flashed.len()
        );
        for f in flashed.iter().take(5) {
            println!("    FLASH {f}");
        }
        if !flashed.is_empty() && std::env::var("SHOT_ON_FLASH").is_ok() {
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(250));
                shot("tree-flash");
            });
        }
        self.seq = snap.seq;
        self.root = Some(snap.root);
        self.layout = Some(l);
        self.st.borrow_mut().report_next_paint = Some(format!("seq {}", self.seq));
    }

    fn relayout(&mut self) {
        if let Some(r) = &self.root {
            let t = Instant::now();
            self.layout = Some(layout(r, self.dir));
            println!(
                "[{:.0}ms] relayout dir={:?} layout={:.3}ms",
                ms(),
                self.dir,
                t.elapsed().as_secs_f64() * 1000.0
            );
            self.st.borrow_mut().report_next_paint = Some(format!("toggle {:?}", self.dir));
        }
    }
}

fn mailbox_color(mb: u64) -> Option<Hsla> {
    if mb >= 1000 {
        Some(hsla(0.0, 0.75, 0.5, 1.0))
    } else if mb >= 100 {
        Some(hsla(0.11, 0.9, 0.5, 1.0))
    } else {
        None
    }
}

impl Render for TreeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.st.borrow_mut().render_start = Some(Instant::now());
        let now = Instant::now();
        self.flash_until.retain(|_, t| *t > now);
        if !self.flash_until.is_empty() || self.pan_bench.is_some() {
            window.request_animation_frame();
        }
        if let Some(t0) = self.pan_bench {
            let el = t0.elapsed().as_secs_f32();
            if el < 5.0 {
                // Circular pan with a 600px radius, one lap per 2.5 s.
                let a = el * std::f32::consts::TAU / 2.5;
                self.pan = point(px(80. - 600. * (1. - a.cos())), px(60. + 300. * a.sin()));
            } else {
                self.pan_bench = None;
                let mut st = self.st.borrow_mut();
                st.bench = false;
                println!(
                    "[{:.0}ms] PAN BENCH 5s: frames={} frame interval p50 {:.2}ms p95 {:.2}ms max {:.2}ms; frame CPU (render..last paint) p50 {:.2}ms p95 {:.2}ms max {:.2}ms; connector paint p50 {:.3}ms",
                    ms(),
                    st.frame_dt.len(),
                    pct(&st.frame_dt, 0.5),
                    pct(&st.frame_dt, 0.95),
                    pct(&st.frame_dt, 1.0),
                    pct(&st.frame_cpu, 0.5),
                    pct(&st.frame_cpu, 0.95),
                    pct(&st.frame_cpu, 1.0),
                    pct(&st.edge_paint, 0.5),
                );
            }
        }
        let z = self.zoom;
        let pan = self.pan;
        let this = cx.entity();
        let st = self.st.clone();
        let mut root = div()
            .id("tree-root")
            .track_focus(&self.focus)
            .key_context("Tree")
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(hsla(0.62, 0.15, 0.1, 1.0))
            .text_color(hsla(0., 0., 0.9, 1.0))
            .on_action(cx.listener(|this, _: &ToggleLayout, _, cx| {
                this.dir = match this.dir {
                    Dir::TopDown => Dir::LeftRight,
                    Dir::LeftRight => Dir::TopDown,
                };
                this.relayout();
                cx.notify();
            }))
            .on_scroll_wheel(cx.listener(|this, e: &ScrollEvent, _, cx| {
                let dy: f32 = e.delta.pixel_delta(px(20.)).y.into();
                let old = this.zoom;
                let new = (old * (1.0 + dy * 0.003)).clamp(0.1, 4.0);
                // Zoom about the cursor: keep the world point under it fixed.
                let p = e.position;
                this.pan = point(
                    p.x - (p.x - this.pan.x) * (new / old),
                    p.y - (p.y - this.pan.y) * (new / old),
                );
                this.zoom = new;
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &gpui::MouseDownEvent, _, _| {
                    this.drag_from = Some((e.position, this.pan));
                    this.dragged = false;
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, _, cx| {
                if let (Some((start, pan0)), true) = (this.drag_from, e.dragging()) {
                    let d = e.position - start;
                    if f32::from(d.x).abs() + f32::from(d.y).abs() > 3. {
                        this.dragged = true;
                    }
                    this.pan = pan0 + d;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.drag_from = None;
                }),
            );

        if let Some(l) = &self.layout {
            let edges: Vec<(Point<f32>, Point<f32>)> = l
                .edges
                .iter()
                .map(|&(p, c)| {
                    let (p, c) = (&l.cards[p], &l.cards[c]);
                    match self.dir {
                        Dir::TopDown => (point(p.x + CW / 2., p.y + CH), point(c.x + CW / 2., c.y)),
                        Dir::LeftRight => (point(p.x + CW, p.y + CH / 2.), point(c.x, c.y + CH / 2.)),
                    }
                })
                .collect();
            let dir = self.dir;
            let st2 = self.st.clone();
            root = root.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let t = Instant::now();
                        let o = bounds.origin + pan;
                        let tp = |p: Point<f32>| point(o.x + px(p.x * z), o.y + px(p.y * z));
                        let mut b = PathBuilder::stroke(px((1.5 * z).max(1.0)));
                        for (a, c) in &edges {
                            b.move_to(tp(*a));
                            match dir {
                                Dir::TopDown => {
                                    let my = (a.y + c.y) / 2.;
                                    b.line_to(tp(point(a.x, my)));
                                    b.line_to(tp(point(c.x, my)));
                                }
                                Dir::LeftRight => {
                                    let mx = (a.x + c.x) / 2.;
                                    b.line_to(tp(point(mx, a.y)));
                                    b.line_to(tp(point(mx, c.y)));
                                }
                            }
                            b.line_to(tp(*c));
                        }
                        if let Ok(path) = b.build() {
                            window.paint_path(path, hsla(0.6, 0.1, 0.55, 1.0));
                        }
                        let d = t.elapsed().as_secs_f64() * 1000.0;
                        let _ = cx;
                        st2.borrow_mut().edge_paint.push(d);
                    },
                )
                .absolute()
                .size_full(),
            );
            for c in &l.cards {
                let flashing = self.flash_until.contains_key(&c.key);
                let mb = mailbox_color(c.mailbox);
                let pid = c.pid.clone();
                let mut card = div()
                    .id(gpui::SharedString::from(c.key.clone()))
                    .absolute()
                    .left(pan.x + px(c.x * z))
                    .top(pan.y + px(c.y * z))
                    .w(px(CW * z))
                    .h(px(CH * z))
                    .px(px(8. * z))
                    .py(px(4. * z))
                    .rounded(px(6. * z))
                    .border(px(1.))
                    .text_size(px(12. * z))
                    .line_height(px(16. * z))
                    .overflow_hidden()
                    .border_color(if c.supervisor {
                        hsla(0.58, 0.6, 0.6, 1.0)
                    } else {
                        hsla(0., 0., 0.4, 1.0)
                    })
                    .bg(if flashing {
                        hsla(0.33, 0.8, 0.35, 1.0)
                    } else if c.more.is_some() {
                        hsla(0.62, 0.1, 0.16, 1.0)
                    } else {
                        hsla(0.62, 0.15, 0.2, 1.0)
                    });
                if c.more.is_some() {
                    card = card
                        .border_dashed()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(c.label.clone());
                } else {
                    card = card
                        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(c.label.clone()))
                        .child(div().text_color(hsla(0., 0., 0.65, 1.0)).child(c.pid.clone()))
                        .child(
                            div()
                                .text_color(mb.unwrap_or(hsla(0., 0., 0.65, 1.0)))
                                .child(format!("mailbox {}", c.mailbox)),
                        );
                    let this3 = this.clone();
                    card = card.on_click(move |_, _, cx| {
                        if !this3.read(cx).dragged {
                            println!("CLICK pid {pid}");
                        }
                    });
                }
                root = root.child(card);
            }
        }
        root.child(
            div()
                .absolute()
                .bottom_2()
                .left_2()
                .text_size(px(12.))
                .text_color(hsla(0., 0., 0.7, 1.0))
                .child(format!(
                    "seq {}  {:?}  zoom {:.2}  cards {}  (L toggles layout, wheel zooms, drag pans)",
                    self.seq,
                    self.dir,
                    self.zoom,
                    self.layout.as_ref().map(|l| l.cards.len()).unwrap_or(0)
                )),
        )
        .child(
            canvas(|_, _, _| (), move |_, _, _, _| {
                let mut v = st.borrow_mut();
                let now = Instant::now();
                if let Some(t) = v.render_start.take() {
                    let cpu = now.duration_since(t).as_secs_f64() * 1000.0;
                    if let Some(what) = v.report_next_paint.take() {
                        println!("[{:.0}ms] paint after {what}: render..painted {cpu:.2}ms", ms());
                    }
                    if v.bench {
                        v.frame_cpu.push(cpu);
                        if let Some(lp) = v.last_paint {
                            let dt = now.duration_since(lp).as_secs_f64() * 1000.0;
                            v.frame_dt.push(dt);
                        }
                    }
                }
                v.last_paint = Some(now);
            })
            .absolute()
            .size(px(1.)),
        )
    }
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
    let script = std::env::var("ELIDE_SCRIPT").unwrap_or_default();
    let (tx, rx) = mpsc::channel::<Snapshot>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if !line.starts_with('{') {
                continue;
            }
            let t = Instant::now();
            match serde_json::from_str::<Snapshot>(&line) {
                Ok(s) => {
                    println!(
                        "[{:.0}ms] parsed {} bytes in {:.2}ms",
                        ms(),
                        line.len(),
                        t.elapsed().as_secs_f64() * 1000.0
                    );
                    if tx.send(s).is_err() {
                        break;
                    }
                }
                Err(e) => println!("bad json: {e}"),
            }
        }
    });
    gpui_platform::application().run(move |cx: &mut App| {
        cx.bind_keys([
            gpui::KeyBinding::new("l", ToggleLayout, None),
            gpui::KeyBinding::new("cmd-q", Quit, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
        let mut handle = None;
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |window, cx| {
                    let v = cx.new(|cx| TreeView {
                        focus: cx.focus_handle(),
                        root: None,
                        seq: 0,
                        dir: Dir::TopDown,
                        layout: None,
                        pan: point(px(20.), px(20.)),
                        zoom: 1.0,
                        drag_from: None,
                        dragged: false,
                        prev_pids: HashMap::new(),
                        flash_until: HashMap::new(),
                        pan_bench: None,
                        st: Default::default(),
                    });
                    v.read(cx).focus.clone().focus(window, cx);
                    handle = Some(v.clone());
                    v
                },
            )
            .unwrap();
        cx.activate(true);
        let view = handle.unwrap();
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(20)).await;
                let mut last = None;
                while let Ok(s) = rx.try_recv() {
                    last = Some(s);
                }
                if let Some(s) = last {
                    let ok = window.update(cx, |v, w, cx| {
                        v.ingest(s);
                        cx.notify();
                        w.refresh();
                    });
                    if ok.is_err() {
                        break;
                    }
                }
            }
        })
        .detach();
        if script.is_empty() {
            return;
        }
        cx.spawn(async move |cx| {
            let exec = cx.background_executor().clone();
            for step in script.split(',') {
                if let Some(ms) = step.strip_prefix("wait") {
                    exec.timer(Duration::from_millis(ms.parse().unwrap())).await;
                } else if let Some(slug) = step.strip_prefix("shot:") {
                    let slug = slug.to_string();
                    exec.spawn(async move { shot(&slug) }).await;
                } else if step == "toggle" {
                    let any: gpui::AnyWindowHandle = window.into();
                    any
                        .update(cx, |_, w, cx| {
                            w.dispatch_keystroke(gpui::Keystroke::parse("l").unwrap(), cx)
                        })
                        .unwrap();
                } else if let Some(z) = step.strip_prefix("zoom") {
                    let z: f32 = z.parse().unwrap();
                    window
                        .update(cx, |v, _, cx| {
                            v.zoom = z;
                            cx.notify()
                        })
                        .unwrap();
                } else if step == "fit" || step.starts_with("center:") {
                    let step = step.to_string();
                    window
                        .update(cx, |v, w, cx| {
                            let vp = w.viewport_size();
                            let (vw, vh): (f32, f32) = (vp.width.into(), vp.height.into());
                            if let Some(l) = &v.layout {
                                if step == "fit" {
                                    v.zoom = ((vw - 40.) / l.w).min((vh - 60.) / l.h).min(1.0);
                                    v.pan = point(px((vw - l.w * v.zoom) / 2.), px(20.));
                                } else if let Some(c) = l.cards.iter().find(|c| c.key.ends_with(&step[7..])) {
                                    v.zoom = 1.0;
                                    v.pan = point(px(vw / 2. - c.x - CW / 2.), px(vh / 3. - c.y - CH / 2.));
                                }
                                println!("[{:.0}ms] view {step}: zoom {:.3} layout extent {:.0}x{:.0}", ms(), v.zoom, l.w, l.h);
                            }
                            w.refresh();
                        })
                        .unwrap();
                } else if step.starts_with("wheel:") || step.starts_with("drag:") || step.starts_with("click:") {
                    let any: gpui::AnyWindowHandle = window.into();
                    let (kind, arg) = step.split_once(':').unwrap();
                    let nums: Vec<f32> = arg.split(';').filter_map(|x| x.parse().ok()).collect();
                    let target = if kind == "click" {
                        window
                            .update(cx, |v, _, _| {
                                v.layout.as_ref().and_then(|l| l.cards.iter().find(|c| c.key.ends_with(arg))).map(|c| {
                                    point(v.pan.x + px((c.x + CW / 2.) * v.zoom), v.pan.y + px((c.y + CH / 2.) * v.zoom))
                                })
                            })
                            .unwrap()
                    } else {
                        None
                    };
                    let before = window.update(cx, |v, _, _| (v.zoom, v.pan)).unwrap();
                    any.update(cx, |_, w, cx| {
                        use gpui::{MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta};
                        match kind {
                            "wheel" => {
                                w.dispatch_event(
                                    PlatformInput::Scroll(ScrollEvent {
                                        position: point(px(nums[0]), px(nums[1])),
                                        delta: ScrollDelta::Pixels(point(px(0.), px(nums[2]))),
                                        ..Default::default()
                                    }),
                                    cx,
                                );
                            }
                            "drag" => {
                                let (a, b) = (point(px(nums[0]), px(nums[1])), point(px(nums[2]), px(nums[3])));
                                w.dispatch_event(PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position: a, click_count: 1, ..Default::default() }), cx);
                                for i in 1..=10 {
                                    let t = i as f32 / 10.;
                                    let p = point(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
                                    w.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position: p, pressed_button: Some(MouseButton::Left), ..Default::default() }), cx);
                                }
                                w.dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position: b, click_count: 1, ..Default::default() }), cx);
                            }
                            _ => {
                                if let Some(p) = target {
                                    println!("[{:.0}ms] synthetic click at {:?}", ms(), p);
                                    w.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position: p, ..Default::default() }), cx);
                                    w.dispatch_event(PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position: p, click_count: 1, ..Default::default() }), cx);
                                    w.dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position: p, click_count: 1, ..Default::default() }), cx);
                                }
                            }
                        }
                        w.refresh();
                    })
                    .unwrap();
                    let after = window.update(cx, |v, _, _| (v.zoom, v.pan)).unwrap();
                    println!("[{:.0}ms] {step}: zoom {:.3} -> {:.3}, pan {:?} -> {:?}", ms(), before.0, after.0, before.1, after.1);
                } else if step == "panbench" {
                    window
                        .update(cx, |v, _, cx| {
                            *v.st.borrow_mut() = Stats { bench: true, ..Default::default() };
                            v.pan_bench = Some(Instant::now());
                            cx.notify()
                        })
                        .unwrap();
                    exec.timer(Duration::from_millis(5600)).await;
                } else if step == "quit" {
                    cx.update(|cx| cx.quit());
                }
            }
        })
        .detach();
    });
}
