//! The Runtime panel's and the diagram's buttons as commands, so the palette can run them.
//! Each command does what its button does and is offered only while that button shows.

use beamarium_protocol::ProcSort;
use gpui::{Action, AnyWindowHandle, App, Entity, Window};

use crate::Workspace;
use crate::runtime::PanelButton;
use crate::runtime::diagram_tabs::{Kind, PAGE_SIZE};
use crate::shortcuts::{
    AttachNode, DetachNode, DiagramFit, DiagramFlip, DiagramZoomIn, DiagramZoomOut,
    RefreshProcesses, ShowSupervisionTree, SortByMailbox, SortByMemory, SortByReductions,
    StartNode, StopNode,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    Node(PanelButton),
    Refresh,
    Sort(ProcSort),
    Tree,
    Zoom(f32),
    Fit,
    Flip,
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
    let view = diagrams.read(cx).shown_view();
    match (target, view) {
        (Target::Node(button), _) => runtime.update(cx, |p, cx| p.press(button, window, cx)),
        (Target::Refresh, _) => runtime.update(cx, |p, cx| p.refresh(cx)),
        (Target::Sort(sort), _) => runtime.update(cx, |p, cx| p.set_sort(sort, cx)),
        (Target::Tree, _) => diagrams.update(cx, |d, cx| d.open_tree(None, PAGE_SIZE, cx)),
        (Target::Zoom(factor), Some(view)) => view.update(cx, |v, cx| v.zoom_by(factor, cx)),
        (Target::Fit, Some(view)) => view.update(cx, |v, cx| v.fit_whole(cx)),
        (Target::Flip, Some(view)) => view.update(cx, |v, cx| v.toggle_dir(cx)),
        (Target::Zoom(_) | Target::Fit | Target::Flip, None) => {}
    }
}
