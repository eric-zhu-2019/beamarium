//! The Console: a REPL for the project's node. A line typed here is evaluated on the node
//! that is up, in Elixir or in Erlang, and what it printed and returned is listed under
//! it. The node keeps the bindings, so they last while the node does.

use std::path::PathBuf;
use std::sync::Arc;

use beamarium_app::core_client::CoreClient;
use beamarium_protocol::{Lang, ToCore};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    Window, div, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{InputEvent, MoveDown, MoveUp, Textarea, TextareaState};
use gpui_component::text::{TextView, TextViewStyle};
use gpui_component::tooltip::Tooltip;

use crate::runtime::RuntimePanel;

/// The most evaluations the Console lists. Older ones drop off the top.
const KEPT: usize = 200;
/// The most inputs Up goes back through.
const HISTORY: usize = 500;

/// What became of an evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Sent as request `id`, not answered yet.
    Running {
        id: u64,
    },
    Value(SharedString),
    Error(SharedString),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evaluation {
    pub lang: Lang,
    pub code: SharedString,
    /// What the code printed.
    pub output: SharedString,
    pub outcome: Outcome,
}

/// The Console without its window: the evaluations listed, and the inputs to go back to.
#[derive(Debug, Default)]
pub struct Model {
    pub evaluations: Vec<Evaluation>,
    history: Vec<String>,
    /// How far back Up has gone: 0 is the draft, 1 the last input.
    back: usize,
    /// What was typed before Up left it.
    draft: String,
}

impl Model {
    /// Whether an evaluation is still running. The node runs one at a time.
    pub fn running(&self) -> Option<u64> {
        self.evaluations.iter().find_map(|e| match e.outcome {
            Outcome::Running { id } => Some(id),
            _ => None,
        })
    }

    /// Lists `code`, with what became of it, and remembers it as an input.
    pub fn submit(&mut self, lang: Lang, code: &str, outcome: Outcome) {
        if self.history.last().map(String::as_str) != Some(code) {
            self.history.push(code.to_string());
        }
        let extra = self.history.len().saturating_sub(HISTORY);
        self.history.drain(..extra);
        (self.back, self.draft) = (0, String::new());
        self.evaluations.push(Evaluation {
            lang,
            code: code.to_string().into(),
            output: "".into(),
            outcome,
        });
        let extra = self.evaluations.len().saturating_sub(KEPT);
        self.evaluations.drain(..extra);
    }

    /// The node answered request `id`. False if nothing was waiting for it.
    pub fn answer(
        &mut self,
        id: u64,
        output: String,
        value: Option<String>,
        error: Option<String>,
    ) -> bool {
        let waiting = |e: &&mut Evaluation| e.outcome == Outcome::Running { id };
        let Some(evaluation) = self.evaluations.iter_mut().find(waiting) else {
            return false;
        };
        evaluation.output = output.into();
        evaluation.outcome = match (value, error) {
            (_, Some(error)) => Outcome::Error(error.into()),
            (Some(value), None) => Outcome::Value(value.into()),
            (None, None) => Outcome::Value("".into()),
        };
        true
    }

    /// Ends the evaluation that waits, with `why`, because its answer will not come.
    pub fn give_up(&mut self, why: &str) {
        for evaluation in &mut self.evaluations {
            if matches!(evaluation.outcome, Outcome::Running { .. }) {
                evaluation.outcome = Outcome::Error(why.to_string().into());
            }
        }
    }

    /// The input one step back from `typed`, or `None` at the oldest.
    pub fn older(&mut self, typed: &str) -> Option<&str> {
        if self.back >= self.history.len() {
            return None;
        }
        if self.back == 0 {
            self.draft = typed.to_string();
        }
        self.back += 1;
        Some(&self.history[self.history.len() - self.back])
    }

    /// The input one step forward, which at the end is what was typed before Up.
    pub fn newer(&mut self) -> Option<&str> {
        match self.back {
            0 => None,
            1 => {
                self.back = 0;
                Some(&self.draft)
            }
            _ => {
                self.back -= 1;
                Some(&self.history[self.history.len() - self.back])
            }
        }
    }

    pub fn clear(&mut self) {
        self.evaluations
            .retain(|e| matches!(e.outcome, Outcome::Running { .. }));
    }
}

pub struct Console {
    pub model: Model,
    pub lang: Lang,
    /// Whether the user chose the language. Until then it follows the project's kind.
    chose_lang: bool,
    pub input: Entity<TextareaState>,
    core: Arc<CoreClient>,
    runtime: Entity<RuntimePanel>,
    scroll: ScrollHandle,
    _input: Subscription,
}

impl Console {
    pub fn new(
        core: Arc<CoreClient>,
        runtime: Entity<RuntimePanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
                .placeholder("Evaluate on the node. Shift-Enter for a new line.")
        });
        let _input = cx.subscribe_in(
            &input,
            window,
            |console, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    console.submit(window, cx);
                }
            },
        );
        Console {
            model: Model::default(),
            lang: Lang::Elixir,
            chose_lang: false,
            input,
            core,
            runtime,
            scroll: ScrollHandle::new(),
            _input,
        }
    }

    /// The project's language, used until the user picks one.
    pub fn project_lang(&mut self, lang: Lang, cx: &mut Context<Self>) {
        if !self.chose_lang {
            self.lang = lang;
            cx.notify();
        }
    }

    pub fn toggle_lang(&mut self, cx: &mut Context<Self>) {
        self.chose_lang = true;
        self.lang = match self.lang {
            Lang::Elixir => Lang::Erlang,
            Lang::Erlang => Lang::Elixir,
        };
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// The project and its node that is up, where an evaluation goes.
    fn target(&self, cx: &Context<Self>) -> Option<(PathBuf, String)> {
        let model = &self.runtime.read(cx).model;
        Some((model.project.clone()?, model.up_node()?.to_string()))
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let code = self.input.read(cx).value().trim().to_string();
        if code.is_empty() {
            return;
        }
        self.evaluate(&code, cx);
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    /// Sends `code` to the node and lists it.
    pub fn evaluate(&mut self, code: &str, cx: &mut Context<Self>) {
        let lang = self.lang;
        let outcome = if self.model.running().is_some() {
            Outcome::Error("An evaluation is still running. Interrupt it first.".into())
        } else if let Some((project, node)) = self.target(cx) {
            let code = code.to_string();
            let id = self.core.request(|id| ToCore::Eval {
                id,
                project,
                node,
                lang,
                code,
            });
            Outcome::Running { id }
        } else {
            Outcome::Error("No node is up. Start or attach one in the Runtime panel.".into())
        };
        self.model.submit(lang, code, outcome);
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// Ends the evaluation that is running on the node.
    pub fn interrupt(&mut self, cx: &mut Context<Self>) {
        if let (Some(_), Some((project, node))) = (self.model.running(), self.target(cx)) {
            self.core.send(ToCore::EvalStop { project, node });
        }
    }

    pub fn answer(
        &mut self,
        id: u64,
        output: String,
        value: Option<String>,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.model.answer(id, output, value, error) {
            self.scroll.scroll_to_bottom();
            cx.notify();
        }
    }

    /// The core went away or the node went down: an answer that was due will not come.
    pub fn lost(&mut self, why: &str, cx: &mut Context<Self>) {
        self.model.give_up(why);
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.model.clear();
        cx.notify();
    }

    /// Puts an earlier or a later input in the box, when the box holds one line.
    fn recall(&mut self, older: bool, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.input.read(cx).value().to_string();
        if typed.contains('\n') {
            return;
        }
        let found = match older {
            true => self.model.older(&typed),
            false => self.model.newer(),
        }
        .map(str::to_string);
        if let Some(text) = found {
            self.input
                .update(cx, |input, cx| input.set_value(text, window, cx));
        }
        cx.stop_propagation();
    }
}

fn prompt(lang: Lang) -> &'static str {
    match lang {
        Lang::Elixir => "iex>",
        Lang::Erlang => "erl>",
    }
}

/// `text` as a Markdown code block in `lang`, with a fence no run of backticks in the text
/// can close.
pub fn fenced(lang: &str, text: &str) -> String {
    let longest = text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{lang}\n{text}\n{fence}")
}

impl Render for Console {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let running = self.model.running().is_some();
        let mono = theme.mono_font_family.clone();
        // A result is a line or two, so its block is tight and has no frame.
        let compact = TextViewStyle::default().code_block(
            div()
                .px_2()
                .py_1()
                .border_0()
                .rounded(px(4.))
                .text_size(px(12.))
                .style()
                .clone(),
        );
        let rows = self.model.evaluations.iter().enumerate().map(|(i, e)| {
            let block = |part: &'static str, lang: &str, text: &str| {
                TextView::markdown((part, i), fenced(lang, text))
                    .style(compact.clone())
                    .selectable(true)
            };
            let code_lang = match e.lang {
                Lang::Elixir => "elixir",
                Lang::Erlang => "erlang",
            };
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .font_family(mono.clone())
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground)
                                .child(prompt(e.lang)),
                        )
                        .child(div().min_w_0().child(e.code.clone())),
                )
                .when(!e.output.is_empty(), |d| {
                    d.child(block("console-output", "", e.output.trim_end()))
                })
                .map(|d| match &e.outcome {
                    Outcome::Running { .. } => {
                        d.child(div().text_color(theme.muted_foreground).child("Running…"))
                    }
                    Outcome::Value(value) => d.child(block("console-value", code_lang, value)),
                    Outcome::Error(error) => d.child(
                        div()
                            .pl_2()
                            .border_l_2()
                            .border_color(theme.danger)
                            .child(block("console-error", "", error)),
                    ),
                })
        });
        let empty = self.model.evaluations.is_empty().then(|| {
            div()
                .text_color(theme.muted_foreground)
                .child("Nothing evaluated yet. The node keeps what you bind here until it stops.")
        });
        let chip = |id: &'static str, label: &'static str, tip: &'static str| {
            div()
                .id(id)
                .flex_shrink_0()
                .px_2()
                .py(px(2.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|s| s.bg(theme.secondary))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(label)
        };
        let lang = match self.lang {
            Lang::Elixir => "Elixir",
            Lang::Erlang => "Erlang",
        };
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .pb_1()
            .text_xs()
            .child(
                div()
                    .id("console-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(empty)
                    .children(rows),
            )
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_1()
                    // The input takes the arrow keys as actions, before any key listener.
                    // On one line they walk the inputs. On several they move the cursor.
                    .capture_action(cx.listener(|console, _: &MoveUp, window, cx| {
                        console.recall(true, window, cx)
                    }))
                    .capture_action(cx.listener(|console, _: &MoveDown, window, cx| {
                        console.recall(false, window, cx)
                    }))
                    .capture_key_down(cx.listener(|console, event: &gpui::KeyDownEvent, _, cx| {
                        let key = &event.keystroke;
                        match key.key.as_str() {
                            "c" if key.modifiers.control => console.interrupt(cx),
                            "l" if key.modifiers.control => console.clear(cx),
                            _ => return,
                        }
                        cx.stop_propagation();
                    }))
                    .child(
                        chip("console-lang", lang, "Switch between Elixir and Erlang")
                            .on_click(cx.listener(|console, _, _, cx| console.toggle_lang(cx))),
                    )
                    .child(div().flex_1().min_w_0().child(Textarea::new(&self.input)))
                    .when(running, |d| {
                        d.child(
                            chip(
                                "console-stop",
                                "Interrupt",
                                "End the running evaluation (⌃C)",
                            )
                            .on_click(cx.listener(|console, _, _, cx| console.interrupt(cx))),
                        )
                    })
                    .child(
                        chip("console-clear", "Clear", "Clear the list (⌃L)")
                            .on_click(cx.listener(|console, _, _, cx| console.clear(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(text: &str) -> Outcome {
        Outcome::Value(text.to_string().into())
    }

    #[test]
    fn an_answer_fills_the_evaluation_that_waits_for_it() {
        let mut model = Model::default();
        model.submit(Lang::Elixir, "1 + 1", Outcome::Running { id: 7 });
        assert_eq!(model.running(), Some(7));
        assert!(!model.answer(8, "".into(), Some("3".into()), None));
        assert!(model.answer(7, "hi\n".into(), Some("2".into()), None));
        assert_eq!(model.running(), None);
        assert_eq!(model.evaluations[0].outcome, value("2"));
        assert_eq!(model.evaluations[0].output, "hi\n");

        model.submit(Lang::Erlang, "1 / 0", Outcome::Running { id: 9 });
        assert!(model.answer(9, "".into(), None, Some("badarith".into())));
        assert_eq!(
            model.evaluations[1].outcome,
            Outcome::Error("badarith".into())
        );
    }

    #[test]
    fn up_and_down_walk_the_inputs_and_come_back_to_what_was_typed() {
        let mut model = Model::default();
        for code in ["a", "b", "b", "c"] {
            model.submit(Lang::Elixir, code, value(""));
        }
        assert_eq!(model.older("dra"), Some("c"));
        assert_eq!(model.older("c"), Some("b"));
        assert_eq!(model.older("b"), Some("a"));
        assert_eq!(model.older("a"), None);
        assert_eq!(model.newer(), Some("b"));
        assert_eq!(model.newer(), Some("c"));
        assert_eq!(model.newer(), Some("dra"));
        assert_eq!(model.newer(), None);
    }

    #[test]
    fn a_lost_node_ends_the_wait_and_clear_keeps_what_runs() {
        let mut model = Model::default();
        model.submit(Lang::Elixir, "1", value("1"));
        model.submit(Lang::Elixir, "receive do end", Outcome::Running { id: 3 });
        model.clear();
        assert_eq!(model.evaluations.len(), 1);
        model.give_up("The node went down");
        assert_eq!(model.running(), None);
        assert_eq!(
            model.evaluations[0].outcome,
            Outcome::Error("The node went down".into())
        );
    }

    #[test]
    fn a_fence_outlasts_the_backticks_in_its_text() {
        assert_eq!(fenced("", "a"), "```\na\n```");
        assert_eq!(fenced("text", "a"), "```text\na\n```");
        assert_eq!(fenced("text", "a ``` b"), "````text\na ``` b\n````");
    }
}
