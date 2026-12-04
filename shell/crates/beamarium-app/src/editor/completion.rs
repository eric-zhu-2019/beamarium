//! Completion from the file's language server.

use std::path::PathBuf;
use std::time::Instant;

use beamarium_lsp::lsp_types::request::Completion as CompletionRequest;
use beamarium_lsp::lsp_types::{
    CompletionContext, CompletionItem, CompletionParams, CompletionResponse, CompletionTextEdit,
    CompletionTriggerKind, InsertTextFormat,
};
use gpui::{App, Task, WeakEntity, Window};
use gpui_component::input::{CompletionProvider, Rope};

use super::{EditorPane, to_editor};

pub struct Completion {
    pub pane: WeakEntity<EditorPane>,
    pub path: PathBuf,
}

impl CompletionProvider for Completion {
    /// An empty list while the server restarts or the text moved on.
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        let asked = Instant::now();
        let (pane, path, text) = (self.pane.clone(), self.path.clone(), text.clone());
        cx.spawn(async move |cx| {
            let none = CompletionResponse::Array(vec![]);
            let Some(ask) = EditorPane::ask(&pane, &path, &text, cx) else {
                return Ok(none);
            };
            // The editor names the typed word as the trigger character, which is not what LSP
            // means by one, so every request is an invoked one.
            let params = CompletionParams {
                text_document_position: ask.position(&text, offset),
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
                context: Some(CompletionContext {
                    trigger_kind: CompletionTriggerKind::INVOKED,
                    trigger_character: None,
                }),
            };
            let handle = ask.handle.clone();
            let Ok(Ok(Some(mut response))) = ask.request::<CompletionRequest>(params).await else {
                return Ok(none);
            };
            let server = handle.answered_in("textDocument/completion");
            let _ = pane.update(cx, |pane, _| pane.perf.completion = Some((asked, server)));
            let items = match &mut response {
                CompletionResponse::Array(items) => items,
                CompletionResponse::List(list) => &mut list.items,
            };
            for item in items {
                as_plain_text(item);
                match &mut item.text_edit {
                    Some(CompletionTextEdit::Edit(edit)) => {
                        edit.range = to_editor(&text, edit.range)
                    }
                    Some(CompletionTextEdit::InsertAndReplace(edit)) => {
                        edit.insert = to_editor(&text, edit.insert);
                        edit.replace = to_editor(&text, edit.replace);
                    }
                    None => {}
                }
            }
            Ok(response)
        })
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        new_text
            .chars()
            .last()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '@'))
    }
}

/// The editor inserts text as is, so a snippet becomes its default text: each placeholder
/// keeps its default, each choice its first option, and tab stops go. Servers such as Expert
/// send snippets even to a client that does not ask for them.
fn as_plain_text(item: &mut CompletionItem) {
    if item.insert_text_format != Some(InsertTextFormat::SNIPPET) {
        return;
    }
    item.insert_text_format = Some(InsertTextFormat::PLAIN_TEXT);
    if let Some(text) = &mut item.insert_text {
        *text = plain(text);
    }
    match &mut item.text_edit {
        Some(CompletionTextEdit::Edit(edit)) => edit.new_text = plain(&edit.new_text),
        Some(CompletionTextEdit::InsertAndReplace(edit)) => edit.new_text = plain(&edit.new_text),
        None => {}
    }
}

/// The text a snippet inserts before the user fills any of it in.
fn plain(snippet: &str) -> String {
    let mut out = String::with_capacity(snippet.len());
    let mut chars = snippet.chars().peekable();
    expand(&mut chars, &mut out, false);
    out
}

/// Copies text until the end, or until the `}` that closes the placeholder being read.
fn expand(chars: &mut std::iter::Peekable<std::str::Chars>, out: &mut String, nested: bool) {
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            '}' if nested => return,
            '$' => match chars.peek() {
                Some('{') => {
                    chars.next();
                    while chars
                        .next_if(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .is_some()
                    {}
                    match chars.next() {
                        Some(':') => expand(chars, out, true),
                        Some('|') => {
                            let mut first = true;
                            for c in chars.by_ref() {
                                match c {
                                    '|' => break,
                                    ',' => first = false,
                                    c if first => out.push(c),
                                    _ => {}
                                }
                            }
                            chars.next_if_eq(&'}');
                        }
                        _ => {}
                    }
                }
                Some(c) if c.is_ascii_alphanumeric() || *c == '_' => {
                    while chars
                        .next_if(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .is_some()
                    {}
                }
                _ => out.push('$'),
            },
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn a_snippet_inserts_its_default_text() {
        assert_eq!(
            plain("map(${1:enumerable}, ${2:fun})$0"),
            "map(enumerable, fun)"
        );
        assert_eq!(plain("${1:outer ${2:inner}} $1 ${3}"), "outer inner  ");
        assert_eq!(plain("${1|a,b|} \\$x \\} $TM_FILENAME."), "a $x } .");
        assert_eq!(plain("no snippet"), "no snippet");
        assert_eq!(plain("cost $"), "cost $");
    }
}
