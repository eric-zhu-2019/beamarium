//! Editor tabs over one [`BufferStore`].
//!
//! The pane owns the store and one gpui-component `EditorState` per open file. Typing goes
//! from the editor to the store through `InputEditsEvent`. Every other edit is accepted by
//! the store first and then carried into the editor by `lsp_edits::apply`. Reading, writing,
//! and diffing files run on the background executor, never on the UI thread.

pub mod languages;
pub mod watch;

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use beamarium_buffers::disk::{self, LoadError};
use beamarium_buffers::save::{self, FORMAT_LIMIT};
use beamarium_buffers::{Applied, BufferStore, Change, DiskOutcome, Edit, Origin, Rope, lsp_edits};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window, canvas, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Editor, EditorState, InputEditsEvent};
use gpui_component::{ActiveTheme as _, Sizable as _};

/// Formats a buffer's text and returns the edits, or `None` when it cannot. E4 plugs the
/// language server in here; a save waits for it at most [`FORMAT_LIMIT`].
pub type Formatter = Rc<dyn Fn(&Path, Rope, &mut App) -> Task<Option<Vec<Edit>>>>;

/// How many keystroke latencies the pane keeps for `query editor`.
const KEY_SAMPLES: usize = 10_000;

struct Tab {
    path: PathBuf,
    title: SharedString,
    state: Entity<EditorState>,
    _edits: Subscription,
}

/// Timings for the perf probe: file click to first paint, and keystroke to painted frame.
#[derive(Default)]
pub struct Perf {
    open_started: Option<(PathBuf, Instant)>,
    pub open_ms: Option<f64>,
    /// When a keystroke was queued for AppKit to deliver, until gpui starts handling it.
    pub key_posted: Option<Instant>,
    /// When the keystroke being timed was queued, and when gpui started handling it.
    pub key_sent: Option<(Instant, Instant)>,
    /// Keystroke queued to painted frame.
    pub key_ms: VecDeque<f64>,
    /// gpui starting to handle the keystroke to the painted frame: the main thread's own
    /// work, plus any wait for the display's next refresh when gpui does not draw at once.
    pub key_cpu_ms: VecDeque<f64>,
}

impl Perf {
    fn record_key(&mut self, ms: f64, cpu_ms: f64) {
        for (samples, value) in [(&mut self.key_ms, ms), (&mut self.key_cpu_ms, cpu_ms)] {
            if samples.len() == KEY_SAMPLES {
                samples.pop_front();
            }
            samples.push_back(value);
        }
    }

    pub fn clear_keys(&mut self) {
        self.key_ms.clear();
        self.key_cpu_ms.clear();
    }
}

pub struct EditorPane {
    pub store: BufferStore,
    tabs: Vec<Tab>,
    active: Option<usize>,
    /// Files being read for a first open, so a second click does not open a second buffer.
    opening: Vec<PathBuf>,
    /// Paths with a disk check running, and whether another was asked for meanwhile.
    checking: BTreeMap<PathBuf, bool>,
    pub formatter: Option<Formatter>,
    /// Why the last open failed. It has no buffer to belong to, so it shows until the next
    /// tab change. Save and reload errors belong to their buffer.
    open_error: Option<SharedString>,
    /// Watches the folders of open files that live outside the workspace folder.
    pub watch: Option<Rc<watch::Watch>>,
    pub perf: Perf,
    /// Painted bounds of the conflict banner's buttons, for automation.
    regions: Rc<RefCell<BTreeMap<&'static str, Bounds<Pixels>>>>,
}

impl EditorPane {
    pub fn new(regions: Rc<RefCell<BTreeMap<&'static str, Bounds<Pixels>>>>) -> EditorPane {
        EditorPane {
            store: BufferStore::new(),
            tabs: Vec::new(),
            active: None,
            opening: Vec::new(),
            checking: BTreeMap::new(),
            formatter: None,
            open_error: None,
            watch: None,
            perf: Perf::default(),
            regions,
        }
    }

    pub fn active_path(&self) -> Option<&Path> {
        self.active.map(|i| self.tabs[i].path.as_path())
    }

    pub fn tab_paths(&self) -> impl Iterator<Item = &Path> {
        self.tabs.iter().map(|t| t.path.as_path())
    }

    pub fn active_state(&self) -> Option<&Entity<EditorState>> {
        self.active.map(|i| &self.tabs[i].state)
    }

    /// The error shown above the editor: the active file's own, or a failed open.
    pub fn message(&self) -> Option<SharedString> {
        let buffer = self.active_path().and_then(|p| self.store.get(p));
        buffer
            .and_then(|b| b.error())
            .map(|e| SharedString::from(e.to_string()))
            .or_else(|| self.open_error.clone())
    }

    /// Opens `path` in a tab, or focuses its tab when it is open or opening. Tabs and buffers
    /// are keyed by the file a symlink points at, so a link to an open file focuses its tab.
    pub fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.perf.open_started = Some((path.clone(), Instant::now()));
        self.perf.open_ms = None;
        if let Some(ix) = self.tabs.iter().position(|t| t.path == path) {
            self.activate(ix, window, cx);
            return;
        }
        if self.opening.contains(&path) {
            return;
        }
        self.opening.push(path.clone());
        let read = cx.background_executor().spawn({
            let path = path.clone();
            async move {
                let key = disk::key(&path).map_err(LoadError::Io)?;
                disk::read(&key).map(|loaded| (key, loaded))
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let loaded = read.await;
            let _ = this.update_in(cx, |pane, window, cx| pane.opened(path, loaded, window, cx));
        })
        .detach();
    }

    fn opened(
        &mut self,
        asked: PathBuf,
        loaded: Result<(PathBuf, disk::Loaded), LoadError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.opening.retain(|p| *p != asked);
        let title = asked
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (path, loaded) = match loaded {
            Ok(loaded) => loaded,
            Err(e) => {
                self.open_error = Some(format!("Cannot open {title}: {e}").into());
                cx.notify();
                return;
            }
        };
        self.open_error = None;
        if let Some((asked_perf, _)) = &mut self.perf.open_started
            && *asked_perf == asked
        {
            *asked_perf = path.clone();
        }
        if let Some(ix) = self.tabs.iter().position(|t| t.path == path) {
            self.activate(ix, window, cx);
            return;
        }
        if let Some(watch) = &self.watch {
            watch.cover(&path);
        }
        let language = languages::for_path(&path);
        let text = loaded.text.clone();
        self.store.open(&path, loaded);
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(language)
                .default_value(text)
        });
        let edits = cx.subscribe(&state, {
            let path = path.clone();
            move |pane: &mut EditorPane, _, event: &InputEditsEvent, cx| {
                for (edit, after) in event.edits() {
                    let change = Change {
                        start: edit.start_byte,
                        old_end: edit.old_end_byte,
                        new_end: edit.new_end_byte,
                    };
                    pane.store.observe(&path, change, after);
                }
                cx.notify();
            }
        });
        self.tabs.push(Tab {
            path: path.clone(),
            title: title.into(),
            state,
            _edits: edits,
        });
        self.activate(self.tabs.len() - 1, window, cx);
        // The file may have changed after the read and before the buffer existed to notice.
        self.check_disk(path, window, cx);
    }

    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.active != Some(ix) {
            self.open_error = None;
        }
        self.active = Some(ix);
        self.tabs[ix]
            .state
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// Applies edits the store accepted to the editor showing `path`.
    fn apply(
        &mut self,
        path: &Path,
        applied: &Applied,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.tabs.iter().find(|t| t.path == path) {
            tab.state.update(cx, |state, cx| {
                lsp_edits::apply(state, &applied.edits, window, cx)
            });
        }
        cx.notify();
    }

    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.active_path().map(Path::to_path_buf) {
            self.save_path(path, window, cx);
        }
    }

    /// Formats within [`FORMAT_LIMIT`], then writes the buffer off the UI thread. A format
    /// that comes back after the user typed is stale, and the save goes ahead without it.
    fn save_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(buffer) = self.store.get(&path) else {
            return;
        };
        let Some(formatter) = self.formatter.clone().filter(|_| !buffer.is_saving()) else {
            self.write(path, window, cx);
            return;
        };
        let version = buffer.version();
        let format = formatter(&path, buffer.text().clone(), cx);
        let limit = cx.background_executor().timer(FORMAT_LIMIT);
        cx.spawn_in(window, async move |this, cx| {
            let edits = save::within(format, limit).await.flatten();
            let _ = this.update_in(cx, |pane, window, cx| {
                if let Some(edits) = edits
                    && let Ok(applied) = pane.store.edit(&path, version, edits, Origin::Format)
                {
                    pane.apply(&path, &applied, window, cx);
                }
                pane.write(path, window, cx);
            });
        })
        .detach();
    }

    fn write(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(job) = self.store.begin_save(&path) else {
            return;
        };
        let write = cx
            .background_executor()
            .spawn(async move { job.write().map_err(|e| e.to_string()) });
        cx.spawn_in(window, async move |this, cx| {
            let result = write.await.map_err(|e| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                format!("Cannot save {name}: {e}")
            });
            let _ = this.update_in(cx, |pane, window, cx| {
                if pane.store.finish_save(&path, result) {
                    pane.save_path(path.clone(), window, cx);
                }
                pane.check_disk(path, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads `path` off the UI thread and applies what the store decides: reload a clean
    /// buffer, raise the banner for a dirty one, or ignore the shell's own write.
    pub fn check_disk(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(buffer) = self.store.get(&path) else {
            return;
        };
        if let Some(again) = self.checking.get_mut(&path) {
            *again = true;
            return;
        }
        self.checking.insert(path.clone(), false);
        let (version, generation, snapshot) =
            (buffer.version(), buffer.generation(), buffer.text().clone());
        let read = cx.background_executor().spawn({
            let path = path.clone();
            async move { disk::read_against(&path, version, generation, &snapshot) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            let _ = this.update_in(cx, |pane, window, cx| {
                let mut again = pane.checking.remove(&path).unwrap_or(false);
                match read {
                    Ok(Some(read)) => match pane.store.disk_changed(&path, read) {
                        DiskOutcome::Reloaded(applied) => pane.apply(&path, &applied, window, cx),
                        DiskOutcome::Stale => again = true,
                        DiskOutcome::Conflict => cx.notify(),
                        DiskOutcome::Unchanged | DiskOutcome::Deferred | DiskOutcome::NotOpen => {}
                    },
                    // A deleted file keeps its buffer; the next save writes it again.
                    Ok(None) => {}
                    // A file that grew past the limit or stopped being UTF-8 keeps its buffer,
                    // and the next save refuses to write over it.
                    Err(e) => {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        pane.store
                            .reload_failed(&path, format!("Cannot reload {name}: {e}"));
                        cx.notify();
                    }
                }
                if again {
                    pane.check_disk(path, window, cx);
                }
            });
        })
        .detach();
    }

    pub fn keep_mine(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.active_path().map(Path::to_path_buf) {
            self.store.keep_mine(&path);
            cx.notify();
        }
    }

    pub fn take_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.active_path().map(Path::to_path_buf)
            && let Some(applied) = self.store.take_disk(&path)
        {
            self.apply(&path, &applied, window, cx);
        }
    }

    fn region(&self, name: &'static str) -> gpui::Canvas<()> {
        let regions = self.regions.clone();
        canvas(
            move |bounds, _, _| {
                regions.borrow_mut().insert(name, bounds);
            },
            |_, _, _, _| {},
        )
    }

    fn tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .h(px(30.))
            .flex_shrink_0()
            .bg(theme.tab_bar)
            .border_b_1()
            .border_color(theme.border)
            .children(self.tabs.iter().enumerate().map(|(ix, tab)| {
                let active = self.active == Some(ix);
                let buffer = self.store.get(&tab.path);
                let dirty = buffer.is_some_and(|b| b.is_dirty());
                let read_only = buffer.is_some_and(|b| b.is_read_only());
                div()
                    .id(("tab", ix))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .text_sm()
                    .border_r_1()
                    .border_color(theme.border)
                    .when(active, |d| {
                        d.bg(theme.tab_active)
                            .text_color(theme.tab_active_foreground)
                    })
                    .when(!active, |d| d.text_color(theme.tab_foreground))
                    .child(tab.title.clone())
                    .when(read_only, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("read-only"),
                        )
                    })
                    .child(
                        div()
                            .w(px(10.))
                            .text_color(theme.muted_foreground)
                            .child(if dirty { "●" } else { "" }),
                    )
                    .on_click(cx.listener(move |pane, _, window, cx| pane.activate(ix, window, cx)))
            }))
    }

    fn banner(&self, path: &Path, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.store.get(path)?.conflict()?;
        let theme = cx.theme();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .flex_shrink_0()
                .bg(theme.warning)
                .text_color(theme.warning_foreground)
                .text_sm()
                .child(format!(
                    "{name} changed on disk, and you have unsaved edits."
                ))
                .child(
                    div()
                        .relative()
                        .child(self.region("keep_mine").absolute().size_full())
                        .child(
                            Button::new("keep-mine")
                                .label("Keep mine")
                                .xsmall()
                                .on_click(cx.listener(|pane, _, _, cx| pane.keep_mine(cx))),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .child(self.region("take_disk").absolute().size_full())
                        .child(
                            Button::new("take-disk")
                                .label("Take disk")
                                .xsmall()
                                .primary()
                                .on_click(
                                    cx.listener(|pane, _, window, cx| pane.take_disk(window, cx)),
                                ),
                        ),
                ),
        )
    }
}

impl Render for EditorPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let active = self
            .active
            .map(|ix| (self.tabs[ix].path.clone(), self.tabs[ix].state.clone()));
        let banner = active.as_ref().and_then(|(path, _)| self.banner(path, cx));
        let message = self.message().map(|m| {
            div()
                .px_3()
                .py_1()
                .text_sm()
                .bg(cx.theme().danger)
                .text_color(cx.theme().danger_foreground)
                .child(m)
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(!self.tabs.is_empty(), |d| d.child(self.tab_bar(cx)))
            .children(message)
            .children(banner)
            .children(
                active
                    .map(|(_, state)| div().flex_1().min_h_0().child(Editor::new(&state).h_full())),
            )
            .child(
                // Painted after the editor in the same frame, so it times what the user sees.
                canvas(
                    |_, _, _| {},
                    move |_, _, _, cx| {
                        entity.update(cx, |pane, _| {
                            let now = Instant::now();
                            if let Some((posted, began)) = pane.perf.key_sent.take() {
                                let ms = |from: Instant| (now - from).as_secs_f64() * 1000.0;
                                pane.perf.record_key(ms(posted), ms(began));
                            }
                            if let Some((path, started)) = &pane.perf.open_started
                                && pane.active_path() == Some(path.as_path())
                            {
                                pane.perf.open_ms = Some((now - *started).as_secs_f64() * 1000.0);
                                pane.perf.open_started = None;
                            }
                        })
                    },
                )
                .absolute()
                .size_0(),
            )
    }
}
