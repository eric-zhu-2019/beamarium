//! The file tree: the workspace folder, grouped by project and app.
//!
//! The folder is walked off the UI thread into a [`Node`] tree. Once the core reports the
//! projects, [`group`] labels each project folder and lifts an umbrella's or a rebar3
//! repository's apps directly under their project. [`rows`] flattens what is expanded into
//! the rows a virtual list draws.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use beamarium_protocol::{Project, ProjectKind};
use gpui::{
    App, Bounds, Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window, canvas, div, px,
    uniform_list,
};
use gpui_component::ActiveTheme as _;

use crate::editor::watch;

/// The walk stops after this many entries, so a huge folder costs bounded time and memory.
pub const MAX_ENTRIES: usize = 20_000;
pub const ROW_HEIGHT: f32 = 22.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Project(ProjectKind),
    App,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub path: PathBuf,
    pub name: SharedString,
    pub kind: Kind,
    pub children: Vec<Node>,
}

/// Walks `root`, folders first and then files, each sorted by name. Build output and tool
/// folders are skipped, and symlinked folders are listed but not followed. Blocks on the file
/// system. The bool is whether the walk stopped at `limit`.
pub fn walk(root: &Path, limit: usize) -> (Node, bool) {
    let mut budget = limit;
    let mut node = Node {
        path: root.to_path_buf(),
        name: name_of(root),
        kind: Kind::Dir,
        children: Vec::new(),
    };
    fill(root, &mut node, &mut budget);
    (node, budget == 0)
}

fn fill(root: &Path, node: &mut Node, budget: &mut usize) {
    let Ok(entries) = std::fs::read_dir(&node.path) else {
        return;
    };
    let mut entries: Vec<(bool, PathBuf)> = entries
        .flatten()
        .filter(|e| !watch::ignored(root, &e.path()))
        .map(|e| {
            let path = e.path();
            // A symlinked folder shows as a folder; `fill` does not follow it.
            let is_dir = match e.file_type() {
                Ok(t) if t.is_symlink() => std::fs::metadata(&path).is_ok_and(|m| m.is_dir()),
                Ok(t) => t.is_dir(),
                Err(_) => false,
            };
            (is_dir, path)
        })
        .collect();
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (is_dir, path) in entries {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let mut child = Node {
            name: name_of(&path),
            path,
            kind: if is_dir { Kind::Dir } else { Kind::File },
            children: Vec::new(),
        };
        if is_dir && !std::fs::symlink_metadata(&child.path).is_ok_and(|m| m.is_symlink()) {
            fill(root, &mut child, budget);
        }
        node.children.push(child);
    }
}

fn name_of(path: &Path) -> SharedString {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
        .into()
}

/// Labels project and app folders and lifts each project's apps to sit directly under it,
/// so the tree reads project, then app, then the app's files.
pub fn group(mut root: Node, projects: &[Project]) -> Node {
    for project in projects {
        let mut apps = Vec::new();
        for app in &project.apps {
            if let Some(mut node) = take(&mut root, app) {
                node.kind = Kind::App;
                apps.push(node);
                drop_emptied(&mut root, app, &project.path);
            }
        }
        if let Some(node) = find_mut(&mut root, &project.path) {
            node.kind = Kind::Project(project.kind);
            let rest = std::mem::take(&mut node.children);
            node.children = apps;
            node.children.extend(rest);
        }
    }
    root
}

fn find_mut<'a>(node: &'a mut Node, path: &Path) -> Option<&'a mut Node> {
    if node.path == path {
        return Some(node);
    }
    if !path.starts_with(&node.path) {
        return None;
    }
    node.children.iter_mut().find_map(|c| find_mut(c, path))
}

fn take(node: &mut Node, path: &Path) -> Option<Node> {
    if let Some(i) = node.children.iter().position(|c| c.path == path) {
        return Some(node.children.remove(i));
    }
    node.children
        .iter_mut()
        .filter(|c| path.starts_with(&c.path))
        .find_map(|c| take(c, path))
}

/// Drops the folders between `project` and a moved `app` that held nothing else, such as
/// an umbrella's `apps/`.
fn drop_emptied(root: &mut Node, app: &Path, project: &Path) {
    let mut dir = app.parent();
    while let Some(path) = dir.filter(|d| d.starts_with(project) && *d != project) {
        let emptied = find_mut(root, path).is_some_and(|n| n.children.is_empty());
        if !emptied {
            return;
        }
        take(root, path);
        dir = path.parent();
    }
}

/// Whether a node starts expanded: the root, projects, apps, and their `lib` and `src`.
fn open_by_default(node: &Node, parent: Option<&Node>) -> bool {
    match node.kind {
        Kind::Project(_) | Kind::App => true,
        Kind::File => false,
        Kind::Dir => match parent {
            None => true,
            Some(parent) => {
                matches!(parent.kind, Kind::Project(_) | Kind::App)
                    && matches!(node.name.as_ref(), "lib" | "src")
            }
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub path: PathBuf,
    pub name: SharedString,
    pub kind: Kind,
    pub depth: usize,
    pub expanded: bool,
}

/// The user's expand and collapse choices, over the defaults.
#[derive(Debug, Default)]
pub struct Expansion {
    opened: BTreeSet<PathBuf>,
    closed: BTreeSet<PathBuf>,
}

impl Expansion {
    fn is_open(&self, node: &Node, parent: Option<&Node>) -> bool {
        self.opened.contains(&node.path)
            || (open_by_default(node, parent) && !self.closed.contains(&node.path))
    }

    /// Acts on a click on `row` as it was painted, and returns the file to open. The rows may
    /// have been rebuilt since the paint, when the core's project list arrives say, so the
    /// row's index or its current expanded state could name something the user never saw.
    pub fn click(&mut self, row: &Row) -> Option<PathBuf> {
        if row.kind == Kind::File {
            return Some(row.path.clone());
        }
        self.toggle(&row.path, !row.expanded);
        None
    }

    pub fn toggle(&mut self, path: &Path, open: bool) {
        if open {
            self.closed.remove(path);
            self.opened.insert(path.to_path_buf());
        } else {
            self.opened.remove(path);
            self.closed.insert(path.to_path_buf());
        }
    }
}

pub fn rows(root: &Node, expansion: &Expansion) -> Vec<Row> {
    fn push(node: &Node, parent: Option<&Node>, depth: usize, ex: &Expansion, out: &mut Vec<Row>) {
        let expanded = node.kind != Kind::File && ex.is_open(node, parent);
        out.push(Row {
            path: node.path.clone(),
            name: node.name.clone(),
            kind: node.kind,
            depth,
            expanded,
        });
        if expanded {
            for child in &node.children {
                push(child, Some(node), depth + 1, ex, out);
            }
        }
    }
    let mut out = Vec::new();
    push(root, None, 0, expansion, &mut out);
    out
}

pub type OpenFile = Rc<dyn Fn(PathBuf, &mut Window, &mut App)>;

pub struct FileTree {
    root: PathBuf,
    walked: Option<Node>,
    grouped: Option<Node>,
    projects: Vec<Project>,
    expansion: Expansion,
    pub rows: Vec<Row>,
    pub truncated: bool,
    on_open: OpenFile,
    /// The file last opened from the tree, drawn highlighted.
    selected: Option<PathBuf>,
    walking: Option<Task<()>>,
    walk_again: bool,
    /// Painted bounds of each visible row, for automation to click.
    pub row_bounds: Rc<RefCell<BTreeMap<PathBuf, Bounds<Pixels>>>>,
}

impl FileTree {
    pub fn new(root: PathBuf, on_open: OpenFile, cx: &mut Context<Self>) -> FileTree {
        let mut tree = FileTree {
            root,
            walked: None,
            grouped: None,
            projects: Vec::new(),
            expansion: Expansion::default(),
            rows: Vec::new(),
            truncated: false,
            on_open,
            selected: None,
            walking: None,
            walk_again: false,
            row_bounds: Rc::default(),
        };
        tree.rewalk(cx);
        tree
    }

    pub fn set_projects(&mut self, projects: Vec<Project>, cx: &mut Context<Self>) {
        self.projects = projects;
        self.regroup(cx);
    }

    /// Walks the folder again off the UI thread. A call during a walk runs one more after.
    pub fn rewalk(&mut self, cx: &mut Context<Self>) {
        if self.walking.is_some() {
            self.walk_again = true;
            return;
        }
        let root = self.root.clone();
        let walk = cx
            .background_executor()
            .spawn(async move { walk(&root, MAX_ENTRIES) });
        self.walking = Some(cx.spawn(async move |this, cx| {
            let walked = walk.await;
            let _ = this.update(cx, |tree, cx| {
                tree.walking = None;
                (tree.walked, tree.truncated) = (Some(walked.0), walked.1);
                tree.regroup(cx);
                if std::mem::take(&mut tree.walk_again) {
                    tree.rewalk(cx);
                }
            });
        }));
    }

    fn regroup(&mut self, cx: &mut Context<Self>) {
        self.grouped = self.walked.clone().map(|w| group(w, &self.projects));
        self.rebuild(cx);
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        if let Some(grouped) = &self.grouped {
            self.rows = rows(grouped, &self.expansion);
        }
        cx.notify();
    }

    fn click(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        match self.expansion.click(row) {
            Some(file) => {
                self.selected = Some(file.clone());
                cx.notify();
                (self.on_open)(file, window, cx);
            }
            None => self.rebuild(cx),
        }
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let theme = cx.theme();
        range
            .filter_map(|ix| self.rows.get(ix).map(|row| (ix, row)))
            .map(|(ix, row)| {
                let marker = match row.kind {
                    Kind::File => " ",
                    _ if row.expanded => "▾",
                    _ => "▸",
                };
                let label = match row.kind {
                    Kind::Project(ProjectKind::Mix) => Some("mix"),
                    Kind::Project(ProjectKind::Umbrella) => Some("umbrella"),
                    Kind::Project(ProjectKind::Rebar3) => Some("rebar3"),
                    Kind::App => Some("app"),
                    _ => None,
                };
                let selected = self.selected.as_ref() == Some(&row.path);
                let bounds = self.row_bounds.clone();
                let path = row.path.clone();
                let painted = row.clone();
                div()
                    .id(ix)
                    .relative()
                    .h(px(ROW_HEIGHT))
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl(px(8. + 12. * row.depth as f32))
                    .pr_2()
                    .text_sm()
                    .whitespace_nowrap()
                    .when(selected, |d| d.bg(theme.list_active))
                    .when(!selected, |d| d.hover(|s| s.bg(theme.list_hover)))
                    .when(matches!(row.kind, Kind::Project(_) | Kind::App), |d| {
                        d.font_weight(gpui::FontWeight::SEMIBOLD)
                    })
                    .child(
                        div()
                            .w(px(10.))
                            .text_color(theme.muted_foreground)
                            .child(marker),
                    )
                    .child(row.name.clone())
                    .children(
                        label.map(|l| div().text_xs().text_color(theme.muted_foreground).child(l)),
                    )
                    .child(
                        canvas(
                            move |b, _, _| {
                                bounds.borrow_mut().insert(path.clone(), b);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .on_click(
                        cx.listener(move |tree, _, window, cx| tree.click(&painted, window, cx)),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

use gpui::prelude::FluentBuilder as _;

impl Render for FileTree {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.row_bounds.borrow_mut().clear();
        let truncated = self.truncated.then(|| {
            div()
                .px_2()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(format!("Showing the first {MAX_ENTRIES} files"))
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                uniform_list(
                    "file-tree",
                    self.rows.len(),
                    cx.processor(Self::render_rows),
                )
                .flex_1(),
            )
            .children(truncated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(path: &str, children: Vec<Node>) -> Node {
        Node {
            path: path.into(),
            name: name_of(Path::new(path)),
            kind: Kind::Dir,
            children,
        }
    }

    fn file(path: &str) -> Node {
        Node {
            path: path.into(),
            name: name_of(Path::new(path)),
            kind: Kind::File,
            children: vec![],
        }
    }

    fn umbrella() -> Node {
        dir(
            "/u",
            vec![
                dir(
                    "/u/apps",
                    vec![
                        dir(
                            "/u/apps/a",
                            vec![
                                dir("/u/apps/a/lib", vec![file("/u/apps/a/lib/a.ex")]),
                                file("/u/apps/a/mix.exs"),
                            ],
                        ),
                        dir("/u/apps/b", vec![file("/u/apps/b/mix.exs")]),
                    ],
                ),
                dir("/u/config", vec![file("/u/config/config.exs")]),
                file("/u/mix.exs"),
            ],
        )
    }

    #[test]
    fn an_umbrella_groups_files_by_app_with_lib_open() {
        let project = Project {
            kind: ProjectKind::Umbrella,
            path: "/u".into(),
            apps: vec!["/u/apps/a".into(), "/u/apps/b".into()],
        };
        let rows = rows(&group(umbrella(), &[project]), &Expansion::default());
        let shown: Vec<_> = rows
            .iter()
            .map(|r| (r.depth, r.name.to_string(), r.kind))
            .collect();
        assert_eq!(
            shown,
            [
                (0, "u".into(), Kind::Project(ProjectKind::Umbrella)),
                (1, "a".into(), Kind::App),
                (2, "lib".into(), Kind::Dir),
                (3, "a.ex".into(), Kind::File),
                (2, "mix.exs".into(), Kind::File),
                (1, "b".into(), Kind::App),
                (2, "mix.exs".into(), Kind::File),
                (1, "config".into(), Kind::Dir),
                (1, "mix.exs".into(), Kind::File),
            ]
        );
    }

    #[test]
    fn before_the_core_answers_the_tree_is_the_plain_folder() {
        let rows = rows(&group(umbrella(), &[]), &Expansion::default());
        let names: Vec<_> = rows.iter().map(|r| r.name.to_string()).collect();
        assert_eq!(names, ["u", "apps", "config", "mix.exs"]);
    }

    #[test]
    fn a_toggle_overrides_the_default() {
        let project = Project {
            kind: ProjectKind::Umbrella,
            path: "/u".into(),
            apps: vec!["/u/apps/a".into()],
        };
        let tree = group(umbrella(), &[project]);
        let mut expansion = Expansion::default();
        expansion.toggle(Path::new("/u/apps/a"), false);
        expansion.toggle(Path::new("/u/config"), true);
        let names: Vec<_> = rows(&tree, &expansion)
            .iter()
            .map(|r| r.name.to_string())
            .collect();
        assert_eq!(names, ["u", "a", "apps", "config", "config.exs", "mix.exs"]);
    }

    #[test]
    fn a_click_acts_on_the_row_as_painted_even_after_the_projects_regroup_the_tree() {
        let mix = || {
            dir(
                "/m",
                vec![dir("/m/lib", vec![file("/m/lib/a.ex")]), file("/m/mix.exs")],
            )
        };
        let mut expansion = Expansion::default();
        let painted = rows(&group(mix(), &[]), &expansion);
        let lib = painted.iter().find(|r| r.name.as_ref() == "lib").unwrap();
        assert!(!lib.expanded);
        // The project kind arrives between the paint and the click, which opens `lib` by
        // default. The click the user aimed at a closed `lib` still opens it.
        let project = Project {
            kind: ProjectKind::Mix,
            path: "/m".into(),
            apps: vec![],
        };
        let grouped = group(mix(), &[project]);
        assert_eq!(expansion.click(lib), None);
        let names: Vec<_> = rows(&grouped, &expansion)
            .iter()
            .map(|r| r.name.to_string())
            .collect();
        assert_eq!(names, ["m", "lib", "a.ex", "mix.exs"]);
    }

    #[test]
    fn the_walk_skips_build_output_and_stops_at_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for path in ["lib/a.ex", "_build/dev/x.beam", "deps/d/mix.exs", "mix.exs"] {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let (tree, truncated) = walk(&root, 100);
        assert!(!truncated);
        let names: Vec<_> = rows(&tree, &Expansion::default())
            .iter()
            .map(|r| r.name.to_string())
            .collect();
        assert_eq!(names[1..], ["lib", "mix.exs"]);
        let (tree, truncated) = walk(&root, 1);
        assert!(truncated);
        assert_eq!(tree.children.len(), 1);
    }

    #[test]
    fn a_symlinked_folder_shows_as_a_folder_and_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("real")).unwrap();
        std::fs::write(root.join("real/a.ex"), "").unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        let (tree, _) = walk(&root, 100);
        let link = &tree.children[0];
        assert_eq!(link.name.as_ref(), "link");
        assert_eq!(link.kind, Kind::Dir);
        assert!(link.children.is_empty());
    }
}
