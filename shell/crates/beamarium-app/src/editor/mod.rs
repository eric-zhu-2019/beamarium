//! Editor tabs over one [`BufferStore`].
//!
//! The pane owns the store and one gpui-component `EditorState` per open file. Typing goes
//! from the editor to the store through `InputEditsEvent`. Every other edit is accepted by
//! the store first and then carried into the editor by `lsp_edits::apply`. Reading, writing,
//! and diffing files run on the background executor, never on the UI thread.
//!
//! Each file's language server sees every edit the editor reports, as one `didChange` at the
//! store's version. Requests ask at the version whose text the editor showed, and the
//! diagnostic store maps what servers publish forward to the text on screen.

pub mod completion;
pub mod goto;
pub mod hover;
pub mod languages;
pub mod watch;

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use beamarium_app::diagnostics::{DiagnosticStore, Item};
use beamarium_app::outbox::{Outbox, Reported};
use beamarium_buffers::disk::{self, LoadError};
use beamarium_buffers::save::{self, FORMAT_LIMIT};
use beamarium_buffers::{
    Applied, BufferStore, Change, DiskOutcome, Edit, Observed, Origin, Rope, Version, lsp_edits,
};
use beamarium_lsp::lsp_types::request::{Formatting, Request as _};
use beamarium_lsp::lsp_types::{
    self, DocumentFormattingParams, FormattingOptions, OneOf, TextDocumentIdentifier,
    TextDocumentPositionParams, Uri,
};
use beamarium_lsp::{Handle, Published, RequestError, file_path, file_uri, position};
use beamarium_servers::ServerKind;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, AsyncApp, Bounds, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, WeakEntity, Window, canvas, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Editor, EditorState, InputEditsEvent, RopeExt as _};
use gpui_component::{ActiveTheme as _, Sizable as _};

/// A language server and the files it serves: those under `root` in one of `languages`.
pub struct Route {
    pub kind: ServerKind,
    pub root: PathBuf,
    pub languages: &'static [&'static str],
    pub handle: Handle,
}

/// A request about one file, at the version whose text the editor showed.
pub struct Ask {
    pub handle: Handle,
    pub uri: Uri,
    pub version: i32,
}

impl Ask {
    pub fn position(&self, text: &Rope, offset: usize) -> TextDocumentPositionParams {
        TextDocumentPositionParams {
            text_document: TextDocumentIdentifier {
                uri: self.uri.clone(),
            },
            position: position::to_lsp(text, offset),
        }
    }

    pub fn request<R: lsp_types::request::Request>(
        self,
        params: R::Params,
    ) -> futures::channel::oneshot::Receiver<Result<R::Result, RequestError>> {
        self.handle
            .request::<R>(Some((self.uri, self.version)), params)
    }
}

/// The server's version for a buffer version.
fn lsp_version(version: Version) -> i32 {
    i32::try_from(version).unwrap_or(i32::MAX)
}

/// A server's range in the editor's columns, which count characters, not UTF-16 units.
pub fn to_editor(text: &Rope, range: lsp_types::Range) -> lsp_types::Range {
    let start = position::from_lsp(text, range.start);
    let end = position::from_lsp(text, range.end);
    lsp_types::Range {
        start: text.offset_to_position(start),
        end: text.offset_to_position(end),
    }
}

/// One row of the Problems tab.
#[derive(Debug, Clone)]
pub struct Problem {
    pub path: PathBuf,
    /// Where it starts, in the server's line and column.
    pub at: lsp_types::Position,
    /// The line and character column, from 1, as shown.
    pub line: usize,
    pub column: usize,
    pub severity: Option<lsp_types::DiagnosticSeverity>,
    pub message: String,
}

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
    /// When the latest diagnostics arrived from a server, until they are painted.
    pub diagnostics_received: Option<Instant>,
    /// Diagnostics arriving from the server to painted, and the last typed edit to arriving.
    pub diagnostics_ms: VecDeque<f64>,
    pub diagnostics_server_ms: VecDeque<f64>,
    /// The last typed edit, to time the server's diagnostics.
    pub typed: Option<Instant>,
    /// When the editor asked for completions, and the server's own share, until the menu shows.
    pub completion: Option<(Instant, Option<std::time::Duration>)>,
    /// Completion asked to menu painted, the server's share of it, and the rest.
    pub completion_ms: VecDeque<f64>,
    pub completion_server_ms: VecDeque<f64>,
    pub completion_added_ms: VecDeque<f64>,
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

    fn sample(samples: &mut VecDeque<f64>, value: f64) {
        if samples.len() == KEY_SAMPLES {
            samples.pop_front();
        }
        samples.push_back(value);
    }

    pub fn clear_language(&mut self) {
        self.diagnostics_ms.clear();
        self.diagnostics_server_ms.clear();
        self.completion_ms.clear();
        self.completion_server_ms.clear();
        self.completion_added_ms.clear();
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
    /// The running language servers.
    routes: Vec<Route>,
    /// Edits the editor reported that the file's server has yet to get.
    outbox: Outbox,
    pub diagnostics: DiagnosticStore,
    /// Where to put the cursor once a file being opened for a definition shows.
    reveal: Option<(PathBuf, lsp_types::Position)>,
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
            routes: Vec::new(),
            outbox: Outbox::default(),
            diagnostics: DiagnosticStore::default(),
            reveal: None,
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

    /// The server that serves `path`: the one with the deepest root above it that takes its
    /// language.
    fn route(&self, path: &Path) -> Option<&Route> {
        let language = languages::for_path(path);
        self.routes
            .iter()
            .filter(|r| path.starts_with(&r.root) && r.languages.contains(&language))
            .max_by_key(|r| r.root.components().count())
    }

    /// Adds a running server and opens to it every open file it serves.
    pub fn attach(&mut self, route: Route) {
        let (kind, root) = (route.kind, route.root.clone());
        self.routes.retain(|r| !(r.kind == kind && r.root == root));
        self.routes.push(route);
        let paths: Vec<PathBuf> = self.store.paths().cloned().collect();
        for path in paths {
            if self
                .route(&path)
                .is_some_and(|r| r.kind == kind && r.root == root)
            {
                self.open_to_server(&path);
            }
        }
    }

    fn open_to_server(&self, path: &Path) {
        if let (Some(route), Some(buffer)) = (self.route(path), self.store.get(path)) {
            route.handle.open(
                file_uri(path),
                languages::for_path(path),
                lsp_version(buffer.version()),
                buffer.text().clone(),
            );
        }
    }

    /// Who to ask about `path` while the editor shows `text`. `None` when no server serves
    /// the file or the buffer has moved on from `text`. Run from a task, after the edit that
    /// made `text` reached the store.
    pub fn ask(
        pane: &WeakEntity<EditorPane>,
        path: &Path,
        text: &Rope,
        cx: &mut AsyncApp,
    ) -> Option<Ask> {
        let ask = |pane: &EditorPane| {
            let buffer = pane.store.get(path)?;
            let current = !buffer.awaiting_echo()
                && buffer.text().len() == text.len()
                && buffer.text() == text;
            if !current {
                return None;
            }
            Some(Ask {
                handle: pane.route(path)?.handle.clone(),
                uri: file_uri(path),
                version: lsp_version(buffer.version()),
            })
        };
        pane.read_with(cx, |pane, _| ask(pane)).ok().flatten()
    }

    /// Whether the buffer for `path` is still at `version`, so an answer asked there still
    /// describes the text on screen.
    pub fn still_at(
        pane: &WeakEntity<EditorPane>,
        path: &Path,
        version: i32,
        cx: &mut AsyncApp,
    ) -> bool {
        pane.read_with(cx, |pane, _| {
            pane.store
                .get(path)
                .is_some_and(|b| lsp_version(b.version()) == version && !b.awaiting_echo())
        })
        .unwrap_or(false)
    }

    /// Sends the file's queued edits as one change, once the editor caught up with the store.
    fn flush(&mut self, path: &Path) {
        let Some(ready) = self.outbox.take(path, self.store.get(path)) else {
            return;
        };
        if let Some(route) = self.route(path) {
            route.handle.change(
                file_uri(path),
                lsp_version(ready.version),
                ready.changes,
                ready.text,
            );
        }
    }

    /// Takes a server's diagnostics for one file.
    pub fn published(&mut self, source: &str, published: Published, cx: &mut Context<Self>) {
        let Some(path) = file_path(&published.uri) else {
            return;
        };
        let items = published
            .diagnostics
            .into_iter()
            .map(|(range, diagnostic)| Item { range, diagnostic })
            .collect();
        let version = published.version.and_then(|v| u64::try_from(v).ok());
        self.diagnostics.publish(&path, source, version, items);
        if self.tabs.iter().any(|t| t.path == path) {
            if let Some(typed) = self.perf.typed.take() {
                let ms = published.received.saturating_duration_since(typed);
                Perf::sample(
                    &mut self.perf.diagnostics_server_ms,
                    ms.as_secs_f64() * 1000.0,
                );
            }
            self.perf.diagnostics_received = Some(published.received);
        }
        self.show_diagnostics(&path, cx);
        cx.notify();
    }

    /// Puts the file's diagnostics, at the current version, into its editor. The editor
    /// clears its own on every edit.
    fn show_diagnostics(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.path == path) else {
            return;
        };
        let buffer = self.store.get(path);
        if buffer.is_some_and(|b| b.awaiting_echo()) {
            return;
        }
        let items: Vec<(std::ops::Range<usize>, lsp_types::Diagnostic)> = self
            .diagnostics
            .current(path, buffer)
            .into_iter()
            .filter_map(|item| Some((item.range.clone()?, item.diagnostic.clone())))
            .collect();
        tab.state.update(cx, |state, cx| {
            let text = state.text().clone();
            if let Some(set) = state.diagnostics_mut() {
                set.reset(&text);
                for (range, diagnostic) in items {
                    let mut diagnostic = gpui_component::highlighter::Diagnostic::from(diagnostic);
                    diagnostic.range =
                        text.offset_to_position(range.start)..text.offset_to_position(range.end);
                    set.push(diagnostic);
                }
            }
            cx.notify();
        });
    }

    /// Every diagnostic, by file and line.
    pub fn problems(&mut self) -> Vec<Problem> {
        let paths: Vec<PathBuf> = self.diagnostics.paths().cloned().collect();
        let mut problems = Vec::new();
        for path in paths {
            let buffer = self.store.get(&path);
            for item in self.diagnostics.current(&path, buffer) {
                let d = &item.diagnostic;
                let (at, line, column) = match (&item.range, buffer) {
                    (Some(range), Some(buffer)) => {
                        let shown = buffer.text().offset_to_position(range.start);
                        (
                            position::to_lsp(buffer.text(), range.start),
                            shown.line as usize + 1,
                            shown.character as usize + 1,
                        )
                    }
                    _ => (
                        d.range.start,
                        d.range.start.line as usize + 1,
                        d.range.start.character as usize + 1,
                    ),
                };
                problems.push(Problem {
                    path: path.clone(),
                    at,
                    line,
                    column,
                    severity: d.severity,
                    message: d.message.clone(),
                });
            }
        }
        problems.sort_by(|a, b| (&a.path, a.line, a.column).cmp(&(&b.path, b.line, b.column)));
        problems
    }

    /// Opens `path` with the cursor at the server's position `at`.
    pub fn reveal(
        &mut self,
        path: PathBuf,
        at: lsp_types::Position,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.tabs.iter().position(|t| t.path == path) {
            Some(ix) => {
                self.activate(ix, window, cx);
                self.place_cursor(ix, at, window, cx);
            }
            None => {
                self.reveal = Some((path.clone(), at));
                self.open(path, window, cx);
            }
        }
    }

    fn place_cursor(
        &self,
        ix: usize,
        at: lsp_types::Position,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tabs[ix].state.update(cx, |state, cx| {
            let offset = position::from_lsp(state.text(), at);
            let shown = state.text().offset_to_position(offset);
            state.set_cursor_position(shown, window, cx);
        });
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
        let pane = cx.entity().downgrade();
        state.update(cx, |state, _| {
            let lsp = state.lsp_mut();
            lsp.hover_provider = Some(Rc::new(hover::Hover {
                pane: pane.clone(),
                path: path.clone(),
            }));
            lsp.completion_provider = Some(Rc::new(completion::Completion {
                pane: pane.clone(),
                path: path.clone(),
            }));
            lsp.definition_provider = Some(Rc::new(goto::Definition {
                pane: pane.clone(),
                path: path.clone(),
            }));
            lsp.show_document = Some(goto::show_document(pane));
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
                    let observed = pane.store.observe(&path, change, after);
                    if matches!(observed, Some(Observed::Typed(_) | Observed::Resynced(_))) {
                        pane.perf.typed = Some(Instant::now());
                    }
                    let reported = Reported {
                        start: edit.start_byte,
                        old_end: edit.old_end_byte,
                        new_end: edit.new_end_byte,
                    };
                    pane.outbox.queue(&path, observed, reported, after);
                }
                pane.flush(&path);
                pane.show_diagnostics(&path, cx);
                cx.notify();
            }
        });
        self.tabs.push(Tab {
            path: path.clone(),
            title: title.into(),
            state,
            _edits: edits,
        });
        self.open_to_server(&path);
        self.show_diagnostics(&path, cx);
        self.activate(self.tabs.len() - 1, window, cx);
        if let Some((_, at)) = self
            .reveal
            .take_if(|(wanted, _)| *wanted == asked || *wanted == path)
        {
            self.place_cursor(self.tabs.len() - 1, at, window, cx);
        }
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
        let version = buffer.version();
        let format = (!buffer.is_saving())
            .then(|| self.format(&path, version, buffer.text().clone(), cx))
            .flatten();
        let Some(format) = format else {
            self.write(path, window, cx);
            return;
        };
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

    /// Asks the file's server to format the text at `version`, when it formats at all.
    fn format(
        &self,
        path: &Path,
        version: Version,
        text: Rope,
        cx: &mut Context<Self>,
    ) -> Option<Task<Option<Vec<Edit>>>> {
        let route = self.route(path)?;
        let formats = route
            .handle
            .capabilities()?
            .document_formatting_provider
            .is_some_and(|p| !matches!(p, OneOf::Left(false)));
        if !formats {
            return None;
        }
        let uri = file_uri(path);
        let params = DocumentFormattingParams {
            text_document: TextDocumentIdentifier { uri: uri.clone() },
            options: FormattingOptions {
                tab_size: 2,
                insert_spaces: true,
                ..Default::default()
            },
            work_done_progress_params: Default::default(),
        };
        let answer = route
            .handle
            .request::<Formatting>(Some((uri, lsp_version(version))), params);
        debug_assert_eq!(Formatting::METHOD, "textDocument/formatting");
        Some(cx.background_executor().spawn(async move {
            let edits = answer.await.ok()?.ok()??;
            Some(lsp_edits::from_lsp(&text, &edits))
        }))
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
                        entity.update(cx, |pane, cx| {
                            let now = Instant::now();
                            let ms = |from: Instant| (now - from).as_secs_f64() * 1000.0;
                            if let Some((posted, began)) = pane.perf.key_sent.take() {
                                pane.perf.record_key(ms(posted), ms(began));
                            }
                            if let Some(received) = pane.perf.diagnostics_received.take() {
                                Perf::sample(&mut pane.perf.diagnostics_ms, ms(received));
                            }
                            let menu_open = pane
                                .active_state()
                                .is_some_and(|state| state.read(cx).completion_menu_state().open);
                            if menu_open && let Some((asked, server)) = pane.perf.completion.take()
                            {
                                let total = ms(asked);
                                Perf::sample(&mut pane.perf.completion_ms, total);
                                if let Some(server) = server {
                                    let server = server.as_secs_f64() * 1000.0;
                                    Perf::sample(&mut pane.perf.completion_server_ms, server);
                                    Perf::sample(
                                        &mut pane.perf.completion_added_ms,
                                        total - server,
                                    );
                                }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_ranges_become_editor_character_columns() {
        let text = Rope::from_str("a😀bc\nx");
        let range = lsp_types::Range::new(
            lsp_types::Position::new(0, 3),
            lsp_types::Position::new(0, 4),
        );
        assert_eq!(
            to_editor(&text, range),
            lsp_types::Range::new(
                lsp_types::Position::new(0, 2),
                lsp_types::Position::new(0, 3)
            )
        );
    }
}
