//! Hover docs from the file's language server.

use std::path::PathBuf;

use beamarium_lsp::lsp_types::request::HoverRequest;
use beamarium_lsp::lsp_types::{self, HoverParams};
use gpui::{App, Task, WeakEntity, Window};
use gpui_component::input::{HoverProvider, Rope};

use super::{EditorPane, to_editor};

pub struct Hover {
    pub pane: WeakEntity<EditorPane>,
    pub path: PathBuf,
}

impl HoverProvider for Hover {
    /// Nothing while the server restarts or the text moved on, so the popover stays shut.
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<lsp_types::Hover>>> {
        let (pane, path, text) = (self.pane.clone(), self.path.clone(), text.clone());
        cx.spawn(async move |cx| {
            let Some(ask) = EditorPane::ask(&pane, &path, &text, cx) else {
                return Ok(None);
            };
            let params = HoverParams {
                text_document_position_params: ask.position(&text, offset),
                work_done_progress_params: Default::default(),
            };
            let version = ask.version;
            let Ok(Ok(Some(mut hover))) = ask.request::<HoverRequest>(params).await else {
                return Ok(None);
            };
            if !EditorPane::still_at(&pane, &path, version, cx) {
                return Ok(None);
            }
            hover.range = hover.range.map(|range| to_editor(&text, range));
            Ok(Some(hover))
        })
    }
}
