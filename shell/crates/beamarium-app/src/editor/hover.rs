//! Hover docs from the file's language server.

use std::path::{Path, PathBuf};

use beamarium_lsp::lsp_types::request::HoverRequest;
use beamarium_lsp::lsp_types::{self, HoverParams};
use beamarium_lsp::lsp_types::{HoverContents, MarkedString};
use gpui::{App, AsyncApp, Task, WeakEntity, Window};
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
        cx.spawn(async move |cx| Ok(at(&pane, &path, &text, offset, cx).await))
    }
}

/// The server's hover for `offset` in `path`, its range in the editor's columns. Nothing
/// while the server restarts or once the text has moved on from `text`.
pub async fn at(
    pane: &WeakEntity<EditorPane>,
    path: &Path,
    text: &Rope,
    offset: usize,
    cx: &mut AsyncApp,
) -> Option<lsp_types::Hover> {
    let ask = EditorPane::ask(pane, path, text, cx)?;
    let params = HoverParams {
        text_document_position_params: ask.position(text, offset),
        work_done_progress_params: Default::default(),
    };
    let version = ask.version;
    let mut hover = ask.request::<HoverRequest>(params).await.ok()?.ok()??;
    if !EditorPane::still_at(pane, path, version, cx) {
        return None;
    }
    hover.range = hover.range.map(|range| to_editor(text, range));
    Some(hover)
}

/// A hover's text as one Markdown document.
pub fn markdown(hover: &lsp_types::Hover) -> String {
    let marked = |m: &MarkedString| match m {
        MarkedString::String(text) => text.clone(),
        MarkedString::LanguageString(code) => {
            format!("```{}\n{}\n```", code.language, code.value)
        }
    };
    match &hover.contents {
        HoverContents::Scalar(m) => marked(m),
        HoverContents::Array(all) => all.iter().map(marked).collect::<Vec<_>>().join("\n\n"),
        HoverContents::Markup(markup) => markup.value.clone(),
    }
}

/// The text a hover's range covers, when the server gave a range on one line: the name it
/// documented, which can be less than the dotted name around the cursor.
pub fn ranged(hover: &lsp_types::Hover, text: &str) -> Option<String> {
    let range = hover.range?;
    if range.start.line != range.end.line {
        return None;
    }
    let (from, to) = (range.start.character as usize, range.end.character as usize);
    let line = text.lines().nth(range.start.line as usize)?;
    let name: String = line
        .chars()
        .skip(from)
        .take(to.saturating_sub(from))
        .collect();
    (!name.trim().is_empty()).then_some(name)
}

/// Where the web has more on `name`: a search of the Elixir docs, or of the Erlang docs for
/// a name in an Erlang file.
pub fn online(name: &str, path: &Path) -> String {
    let erlang = matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("erl" | "hrl" | "escript")
    );
    let site = match erlang {
        true => "https://www.erlang.org/doc/search.html?q=",
        false => "https://hexdocs.pm/elixir/search.html?q=",
    };
    let query: String = name
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("{site}{query}")
}

/// The name around byte `offset` of `text`: letters, digits, `_`, `.`, `?`, `!`, `:` and
/// `@`, as an Elixir or Erlang name is written. Empty when the offset is on none.
pub fn word_at(text: &str, offset: usize) -> String {
    let part = |c: char| c.is_alphanumeric() || "_.?!:@".contains(c);
    let mut at = offset.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let before: usize = text[..at]
        .chars()
        .rev()
        .take_while(|c| part(*c))
        .map(char::len_utf8)
        .sum();
    let after: usize = text[at..]
        .chars()
        .take_while(|c| part(*c))
        .map(char::len_utf8)
        .sum();
    text[at - before..at + after]
        .trim_matches(|c| ".:".contains(c))
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_word_at_an_offset_is_the_whole_dotted_name() {
        let text = "  GenServer.start_link(__MODULE__, n)\n  empty?(x)";
        assert_eq!(word_at(text, 4), "GenServer.start_link");
        assert_eq!(word_at(text, 22), "GenServer.start_link");
        assert_eq!(word_at(text, 25), "__MODULE__");
        assert_eq!(word_at(text, 43), "empty?");
        assert_eq!(word_at(text, 0), "");
        assert_eq!(word_at("x = :ok.", 6), "ok");
        assert_eq!(word_at("é", 1), "é");
    }

    #[test]
    fn the_online_link_searches_the_docs_of_the_files_language() {
        assert_eq!(
            online("Enum.empty?", Path::new("lib/a.ex")),
            "https://hexdocs.pm/elixir/search.html?q=Enum.empty%3F"
        );
        assert_eq!(
            online("lists:map", Path::new("src/a.erl")),
            "https://www.erlang.org/doc/search.html?q=lists%3Amap"
        );
    }

    #[test]
    fn a_hovers_range_names_what_the_server_documented() {
        use lsp_types::{Position, Range};
        let hover = |range| lsp_types::Hover {
            contents: HoverContents::Scalar(MarkedString::String("doc".into())),
            range,
        };
        let text = "x\n  GenServer.start_link(a)";
        let range = Range::new(Position::new(1, 2), Position::new(1, 11));
        assert_eq!(
            ranged(&hover(Some(range)), text).as_deref(),
            Some("GenServer")
        );
        assert_eq!(ranged(&hover(None), text), None);
    }
}
