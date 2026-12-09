//! The Docs panel: the language server's documentation for a name, kept on screen. With
//! Follow on, it shows the name the cursor rests on, so reading docs takes no key.

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, WeakEntity, Window, div,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::text::TextView;
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _};

use crate::editor::{EditorPane, Place, hover};
use crate::shortcuts::ToggleDocsWindow;

/// How long the cursor rests on a name before Follow shows it.
const REST: Duration = Duration::from_millis(350);
/// The most topics Back remembers.
const HISTORY: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topic {
    /// The name the documentation is about.
    pub title: SharedString,
    pub markdown: SharedString,
    /// A page on the web with more about it.
    pub online: SharedString,
}

/// What the panel shows and where Back goes.
pub struct Model {
    pub topic: Option<Topic>,
    back: Vec<Topic>,
    pub follow: bool,
}

impl Default for Model {
    fn default() -> Self {
        Model {
            topic: None,
            back: vec![],
            follow: true,
        }
    }
}

impl Model {
    /// Shows `topic`, remembering the one it replaces. The same topic again changes nothing.
    pub fn show(&mut self, topic: Topic) {
        if self.topic.as_ref() == Some(&topic) {
            return;
        }
        if let Some(was) = self.topic.replace(topic) {
            self.back.push(was);
            if self.back.len() > HISTORY {
                self.back.remove(0);
            }
        }
    }

    pub fn back(&mut self) {
        if let Some(topic) = self.back.pop() {
            self.topic = Some(topic);
        }
    }

    pub fn history(&self) -> usize {
        self.back.len()
    }
}

/// A cursor position: the file, its version and the offset.
type Spot = (std::path::PathBuf, i32, usize);

pub struct DocsPanel {
    pub model: Model,
    editor: WeakEntity<EditorPane>,
    /// Whether the panel is on screen. Follow asks the server only while it is.
    pub visible: bool,
    /// Whether the panel is in a window of its own.
    pub in_window: bool,
    /// Where the cursor was at the last tick, and where the last lookup was made.
    seen: Option<Spot>,
    asked: Option<Spot>,
    /// Why the last lookup the user asked for shows nothing.
    pub notice: Option<SharedString>,
    lookup: Option<Task<()>>,
    _follow: Task<()>,
}

impl DocsPanel {
    pub fn new(editor: WeakEntity<EditorPane>, cx: &mut Context<Self>) -> Self {
        let _follow = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REST).await;
                if this.update(cx, |panel, cx| panel.tick(cx)).is_err() {
                    return;
                }
            }
        });
        DocsPanel {
            model: Model::default(),
            editor,
            visible: false,
            in_window: false,
            seen: None,
            asked: None,
            notice: None,
            lookup: None,
            _follow,
        }
    }

    fn place(&self, cx: &Context<Self>) -> Option<Place> {
        self.editor.upgrade()?.read(cx).cursor_place(cx)
    }

    /// Looks up the name under the cursor once the cursor has rested there for a tick.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if !(self.visible && self.model.follow) {
            self.seen = None;
            return;
        }
        let Some(place) = self.place(cx) else {
            return;
        };
        let spot = Some(place.spot());
        let rested = spot == self.seen;
        self.seen = spot;
        if rested && self.seen != self.asked {
            self.look_up(place, false, cx);
        }
    }

    /// Shows the documentation for the name under the cursor, saying so when there is none.
    pub fn show_at_cursor(&mut self, cx: &mut Context<Self>) {
        match self.place(cx) {
            Some(place) => self.look_up(place, true, cx),
            None => self.notice = Some("Open a file to look a name up.".into()),
        }
        cx.notify();
    }

    /// `asked` is whether the user asked for this lookup. A lookup Follow made that finds
    /// nothing leaves the panel as it is.
    fn look_up(&mut self, place: Place, asked: bool, cx: &mut Context<Self>) {
        self.asked = Some(place.spot());
        let editor = self.editor.clone();
        self.lookup = Some(cx.spawn(async move |this, cx| {
            let text = place.text.to_string();
            let found = hover::at(&editor, &place.path, &place.text, place.offset, cx).await;
            let title = found
                .as_ref()
                .and_then(|h| hover::ranged(h, &text))
                .unwrap_or_else(|| hover::word_at(&text, place.offset));
            let markdown = found.map(|h| hover::markdown(&h)).unwrap_or_default();
            let _ = this.update(cx, |panel, cx| {
                if !markdown.trim().is_empty() {
                    panel.notice = None;
                    panel.model.show(Topic {
                        online: hover::online(&title, &place.path).into(),
                        title: title.into(),
                        markdown: markdown.into(),
                    });
                } else if asked {
                    panel.notice = Some(match title.is_empty() {
                        true => "The cursor is not on a name.".into(),
                        false => format!("No documentation for {title}.").into(),
                    });
                }
                cx.notify();
            });
        }));
    }

    pub fn toggle_follow(&mut self, cx: &mut Context<Self>) {
        self.model.follow = !self.model.follow;
        cx.notify();
    }

    pub fn back(&mut self, cx: &mut Context<Self>) {
        self.model.back();
        self.notice = None;
        cx.notify();
    }
}

impl Render for DocsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let follow = self.model.follow;
        let bar = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                Button::new("docs-back")
                    .label("Back")
                    .xsmall()
                    .ghost()
                    .disabled(self.model.history() == 0)
                    .on_click(cx.listener(|panel, _, _, cx| panel.back(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .font_family(theme.mono_font_family.clone())
                    .children(self.model.topic.as_ref().map(|t| t.title.clone())),
            )
            .children(self.model.topic.as_ref().map(|topic| {
                let url = topic.online.clone();
                Button::new("docs-online")
                    .label("Online")
                    .xsmall()
                    .ghost()
                    .tooltip("Search the online docs for this name")
                    .on_click(move |_, _, cx| cx.open_url(&url))
            }))
            .child(
                Button::new("docs-window")
                    .label(if self.in_window { "Dock" } else { "Window" })
                    .xsmall()
                    .ghost()
                    .tooltip(match self.in_window {
                        true => "Move the panel back into the main window",
                        false => "Move the panel to its own window",
                    })
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(ToggleDocsWindow), cx)
                    }),
            )
            .child(
                Button::new("docs-follow")
                    .label("Follow")
                    .xsmall()
                    .when(follow, |b| b.primary())
                    .when(!follow, |b| b.outline())
                    .tooltip("Show the name the cursor rests on")
                    .on_click(cx.listener(|panel, _, _, cx| panel.toggle_follow(cx))),
            );
        let notice = self.notice.clone().map(|text| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        });
        let body = match &self.model.topic {
            Some(topic) => div()
                .child(TextView::markdown("docs-text", topic.markdown.clone()).selectable(true)),
            None => div()
                .text_color(theme.muted_foreground)
                .child(match follow {
                    true => "Rest the cursor on a name to see its documentation.",
                    false => "Press ⇧⌘D on a name to see its documentation.",
                }),
        };
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .px_2()
            .pb_2()
            .text_sm()
            .child(bar)
            .children(notice)
            .child(
                div()
                    .id("docs-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topic(n: usize) -> Topic {
        Topic {
            title: format!("f{n}").into(),
            markdown: format!("doc {n}").into(),
            online: "".into(),
        }
    }

    #[test]
    fn back_returns_to_the_topic_before_and_the_same_topic_twice_is_one_entry() {
        let mut m = Model::default();
        m.show(topic(1));
        m.show(topic(2));
        m.show(topic(2));
        assert_eq!(m.history(), 1);
        m.back();
        assert_eq!(m.topic, Some(topic(1)));
        assert_eq!(m.history(), 0);
        m.back();
        assert_eq!(m.topic, Some(topic(1)));
    }

    #[test]
    fn history_keeps_the_newest_topics() {
        let mut m = Model::default();
        for n in 0..HISTORY + 10 {
            m.show(topic(n));
        }
        assert_eq!(m.history(), HISTORY);
        m.back();
        assert_eq!(m.topic, Some(topic(HISTORY + 8)));
    }
}
