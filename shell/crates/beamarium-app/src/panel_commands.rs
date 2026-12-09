//! The Runtime panel's and the diagram's buttons as commands, so the palette can run them.
//! Each command does what its button does and is offered only while that button shows.

use beamarium_protocol::ProcSort;
use gpui::{Action, AnyWindowHandle, App, Entity, Window};

use crate::runtime::PanelButton;
use crate::runtime::diagram_tabs::{Kind, PAGE_SIZE};
use crate::shortcuts::{
    AttachNode, ClearConsole, DetachNode, DiagramFit, DiagramFlip, DiagramZoomIn, DiagramZoomOut,
    DocsBack, ExpandMacro, InterruptEvaluation, RefreshProcesses, ShowConsole, ShowDocs,
    ShowProblems, ShowSupervisionTree, SortByMailbox, SortByMemory, SortByReductions, StartNode,
    StopNode, ToggleConsoleLanguage, ToggleDocsFollow, ToggleDocsPanel, ToggleDocsWindow,
};
use crate::{BottomTab, RightPane, Workspace};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    Node(PanelButton),
    Refresh,
    Sort(ProcSort),
    Tree,
    Zoom(f32),
    Fit,
    Flip,
    ShowDocs,
    DocsPanel,
    DocsFollow,
    DocsBack,
    DocsWindow,
    Console,
    Problems,
    ConsoleClear,
    ConsoleStop,
    ConsoleLang,
    ExpandMacro,
}

macro_rules! targets {
    ($($action:ident => $target:expr,)*) => {
        /// The button an action stands for, if it is one of these commands.
        pub fn target(action: &dyn Action) -> Option<Target> {
            $(if action.as_any().is::<$action>() {
                return Some($target);
            })*
            None
        }

        /// Handles each command's action anywhere in the window.
        pub fn register(window: AnyWindowHandle, workspace: &Entity<Workspace>, cx: &mut App) {
            $({
                let ws = workspace.clone();
                cx.on_action(move |_: &$action, cx| {
                    let ws = ws.clone();
                    // The window is busy dispatching, so the command waits until that ends.
                    cx.defer(move |cx| {
                        let _ = window.update(cx, |_, window, cx| run($target, &ws, window, cx));
                    });
                });
            })*
        }
    };
}

targets! {
    StartNode => Target::Node(PanelButton::Start),
    AttachNode => Target::Node(PanelButton::Attach),
    StopNode => Target::Node(PanelButton::Stop),
    DetachNode => Target::Node(PanelButton::Detach),
    RefreshProcesses => Target::Refresh,
    SortByMemory => Target::Sort(ProcSort::Memory),
    SortByMailbox => Target::Sort(ProcSort::Mailbox),
    SortByReductions => Target::Sort(ProcSort::Reductions),
    ShowSupervisionTree => Target::Tree,
    DiagramZoomIn => Target::Zoom(beamarium_diagrams::ZOOM_STEP),
    DiagramZoomOut => Target::Zoom(1. / beamarium_diagrams::ZOOM_STEP),
    DiagramFit => Target::Fit,
    DiagramFlip => Target::Flip,
    ShowDocs => Target::ShowDocs,
    ToggleDocsPanel => Target::DocsPanel,
    ToggleDocsFollow => Target::DocsFollow,
    DocsBack => Target::DocsBack,
    ToggleDocsWindow => Target::DocsWindow,
    ShowConsole => Target::Console,
    ShowProblems => Target::Problems,
    ClearConsole => Target::ConsoleClear,
    InterruptEvaluation => Target::ConsoleStop,
    ToggleConsoleLanguage => Target::ConsoleLang,
    ExpandMacro => Target::ExpandMacro,
}

/// Whether the command's button shows right now.
pub fn available(target: Target, ws: &Workspace, cx: &App) -> bool {
    let model = &ws.runtime.read(cx).model;
    let shown = ws.diagrams.read(cx).shown_kind();
    match target {
        Target::Node(button) => model.buttons().contains(&button),
        Target::Refresh | Target::Sort(_) | Target::Tree => model.up_node().is_some(),
        Target::Zoom(_) | Target::Fit => shown.is_some(),
        Target::Flip => shown == Some(Kind::Tree),
        Target::ShowDocs | Target::ExpandMacro => ws.editor.read(cx).active_path().is_some(),
        Target::DocsPanel | Target::DocsFollow | Target::DocsWindow => true,
        Target::Console | Target::Problems | Target::ConsoleLang => true,
        Target::ConsoleClear => true,
        Target::ConsoleStop => ws.console.read(cx).model.running.is_some(),
        Target::DocsBack => ws.docs.read(cx).model.history() > 0,
    }
}

fn run(target: Target, ws: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    let (runtime, diagrams) = {
        let ws = ws.read(cx);
        if !available(target, ws, cx) {
            return;
        }
        (ws.runtime.clone(), ws.diagrams.clone())
    };
    let docs = ws.read(cx).docs.clone();
    let console = ws.read(cx).console.clone();
    match target {
        Target::Console => {
            ws.update(cx, |ws, cx| ws.show_bottom(BottomTab::Console, cx));
            return console.update(cx, |c, cx| c.focus(window, cx));
        }
        Target::Problems => {
            return ws.update(cx, |ws, cx| ws.show_bottom(BottomTab::Problems, cx));
        }
        Target::ConsoleClear => return console.update(cx, |c, cx| c.clear(window, cx)),
        Target::ConsoleStop => return console.update(cx, |c, cx| c.interrupt(cx)),
        Target::ConsoleLang => return console.update(cx, |c, cx| c.toggle_lang(window, cx)),
        Target::DocsWindow => {
            return ws.update(cx, |ws, cx| ws.toggle_docs_window(window, cx));
        }
        Target::ExpandMacro => return ws.update(cx, |ws, cx| ws.expand_macro(cx)),
        Target::ShowDocs => {
            ws.update(cx, |ws, cx| {
                if ws.docs_window.is_none() {
                    ws.show_right(RightPane::Docs, cx)
                }
            });
            return docs.update(cx, |d, cx| d.show_at_cursor(cx));
        }
        Target::DocsPanel => {
            return ws.update(cx, |ws, cx| {
                let next = match ws.right {
                    RightPane::Docs => RightPane::Runtime,
                    RightPane::Runtime => RightPane::Docs,
                };
                ws.show_right(next, cx)
            });
        }
        Target::DocsFollow => return docs.update(cx, |d, cx| d.toggle_follow(cx)),
        Target::DocsBack => return docs.update(cx, |d, cx| d.back(cx)),
        _ => {}
    }
    let view = diagrams.read(cx).shown_view();
    match (target, view) {
        (Target::Node(button), _) => runtime.update(cx, |p, cx| p.press(button, window, cx)),
        (Target::Refresh, _) => runtime.update(cx, |p, cx| p.refresh(cx)),
        (Target::Sort(sort), _) => runtime.update(cx, |p, cx| p.set_sort(sort, cx)),
        (Target::Tree, _) => diagrams.update(cx, |d, cx| d.open_tree(None, PAGE_SIZE, cx)),
        (Target::Zoom(factor), Some(view)) => view.update(cx, |v, cx| v.zoom_by(factor, cx)),
        (Target::Fit, Some(view)) => view.update(cx, |v, cx| v.fit_whole(cx)),
        (Target::Flip, Some(view)) => view.update(cx, |v, cx| v.toggle_dir(cx)),
        _ => {}
    }
}
