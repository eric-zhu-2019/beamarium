//! Vim mode: keys reach the [`beamarium_vim`] engine before the editor, and its edits go
//! through the buffer store like any other, so servers and saves see them.

use std::ops::Range;

use beamarium_buffers::{Edit, Origin};
use beamarium_vim::{Effect, Ex, Key, Mode, Options, View, Vim};
use gpui::Focusable as _;
use gpui::{
    App, Bounds, ClipboardItem, Context, Hsla, Keystroke, SharedString, Window, fill, size,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{EditorState, Redo, Undo};

use super::EditorPane;
use crate::appearance::Prefs;

/// The engine and what the pane last showed of it.
pub struct VimLayer {
    engine: Vim,
}

impl VimLayer {
    pub fn new(cx: &App) -> VimLayer {
        VimLayer {
            engine: Vim::new(options(cx)),
        }
    }

    pub fn mode(&self) -> Mode {
        self.engine.mode()
    }

    pub fn status(&self) -> String {
        self.engine.status()
    }

    /// Normal and visual modes show a block over the character under the cursor.
    pub fn block_cursor(&self) -> bool {
        matches!(self.mode(), Mode::Normal | Mode::Visual | Mode::VisualLine)
    }
}

fn options(cx: &App) -> Options {
    Options {
        system_clipboard: Prefs::get(cx).vim.system_clipboard,
        shift_width: Prefs::get(cx).editor.tab_size,
    }
}

/// The engine's key for a keystroke, or `None` for one the editor and the app's own
/// bindings keep: anything with Cmd or Option.
pub fn key(ks: &Keystroke) -> Option<Key> {
    let m = &ks.modifiers;
    if m.platform || m.alt || m.function {
        return None;
    }
    if m.control {
        return match ks.key.as_str() {
            "[" => Some(Key::Esc),
            k if k.chars().count() == 1 => k.chars().next().map(Key::Ctrl),
            _ => None,
        };
    }
    match ks.key.as_str() {
        "escape" => Some(Key::Esc),
        "enter" => Some(Key::Enter),
        "backspace" => Some(Key::Backspace),
        "tab" if !m.shift => Some(Key::Tab),
        "up" => Some(Key::Up),
        "down" => Some(Key::Down),
        "left" => Some(Key::Left),
        "right" => Some(Key::Right),
        "space" => Some(Key::Char(' ')),
        _ => {
            let text = ks.key_char.as_deref().unwrap_or(ks.key.as_str());
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if !c.is_control() => Some(Key::Char(c)),
                _ => None,
            }
        }
    }
}

fn view(state: &EditorState) -> (beamarium_buffers::Rope, usize, Range<usize>, Range<usize>) {
    (
        state.text().clone(),
        state.cursor(),
        state.selected_range(),
        state.visible_row_range().unwrap_or(0..1),
    )
}

impl EditorPane {
    /// Turns vim mode on or off to match the preferences.
    pub fn vim_prefs_changed(&mut self, cx: &App) {
        let enabled = Prefs::get(cx).vim.enabled;
        match (&mut self.vim, enabled) {
            (None, true) => self.vim = Some(VimLayer::new(cx)),
            (Some(_), false) => self.vim = None,
            (Some(layer), true) => {
                if layer.engine.mode() == Mode::Normal {
                    layer.engine = Vim::new(options(cx));
                }
            }
            (None, false) => {}
        }
    }

    /// Runs before key bindings and the editor see a keystroke, so vim gets Enter and
    /// Escape too. Returns whether vim took it. Keys typed anywhere but the focused editor
    /// pass by.
    pub fn vim_keystroke(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(key) = key(keystroke) else {
            return false;
        };
        let Some(state) = self.active_state().cloned() else {
            return false;
        };
        if !state.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        let Some(layer) = self.vim.as_mut() else {
            return false;
        };
        // An open completion menu keeps its own keys; Esc closes it and a second Esc
        // leaves insert mode.
        let menu_open = state.read(cx).completion_menu_state().open;
        if menu_open
            && matches!(layer.engine.mode(), Mode::Insert)
            && matches!(key, Key::Esc | Key::Enter | Key::Up | Key::Down | Key::Tab)
        {
            return false;
        }
        if Prefs::get(cx).vim.system_clipboard {
            let clip = cx.read_from_clipboard().and_then(|c| c.text());
            layer.engine.set_clipboard(clip);
        }
        let (text, cursor, selection, visible_rows) = view(state.read(cx));
        let outcome = layer.engine.handle(
            key,
            &View {
                text: &text,
                cursor,
                selection,
                visible_rows,
            },
        );
        if cfg!(debug_assertions) && std::env::var_os("BEAMARIUM_VIM_TRACE").is_some() {
            eprintln!(
                "vim: {key:?} cursor={cursor} -> consumed={} mode={:?} {:?}",
                outcome.consumed,
                layer.engine.mode(),
                outcome.effects
            );
        }
        self.vim_effects(outcome.effects, &state, window, cx);
        cx.notify();
        outcome.consumed
    }

    /// After a click moved the cursor, keeps it on a character in normal mode.
    pub fn vim_cursor_moved(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.active_state().cloned() else {
            return;
        };
        let Some(layer) = self.vim.as_mut() else {
            return;
        };
        let (text, cursor, selection, visible_rows) = view(state.read(cx));
        let effect = layer.engine.cursor_moved(&View {
            text: &text,
            cursor,
            selection,
            visible_rows,
        });
        if let Some(Effect::Cursor(at)) = effect {
            state.update(cx, |s, cx| s.set_selected_range(at..at, cx));
        }
        cx.notify();
    }

    fn vim_effects(
        &mut self,
        effects: Vec<Effect>,
        state: &gpui::Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for effect in effects {
            match effect {
                Effect::Edit { range, text } => {
                    if let Err(e) = self.vim_edit(range, text, window, cx) {
                        self.set_notice(format!("Vim: {e}"));
                        break;
                    }
                }
                Effect::Cursor(at) => state.update(cx, |s, cx| s.set_selected_range(at..at, cx)),
                Effect::Select { anchor, head } => state.update(cx, |s, cx| {
                    let reversed = head < anchor;
                    let range = anchor.min(head)..anchor.max(head);
                    s.set_selected_range_with_direction(range, reversed, cx)
                }),
                Effect::Undo => window.dispatch_action(Box::new(Undo), cx),
                Effect::Redo => window.dispatch_action(Box::new(Redo), cx),
                Effect::Yank { text, system, .. } => {
                    if system {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                }
                Effect::Ex(ex) => self.vim_ex(ex, window, cx),
                Effect::Reveal { .. } | Effect::Bell => {}
            }
        }
    }

    fn vim_edit(
        &mut self,
        range: Range<usize>,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let path = self.active_path().ok_or("no file is open")?.to_path_buf();
        if self.locked.contains(&path) {
            return Err("this file is read-only".into());
        }
        let buffer = self.store.get(&path).ok_or("no buffer")?;
        let applied = self
            .store
            .edit(
                &path,
                buffer.version(),
                vec![Edit { range, text }],
                Origin::Typing,
            )
            .map_err(|e| format!("{e:?}"))?;
        self.apply(&path, &applied, window, cx);
        Ok(())
    }

    fn vim_ex(&mut self, ex: Ex, window: &mut Window, cx: &mut Context<Self>) {
        match ex {
            Ex::Write | Ex::WriteQuit => self.save(window, cx),
            Ex::Quit | Ex::ForceQuit => {
                self.set_notice("Vim: closing a tab is not available yet".into())
            }
            Ex::NoHighlight => {}
            Ex::Unknown(cmd) => self.set_notice(format!("Vim: not an editor command: {cmd}")),
        }
    }

    /// Paints the normal-mode block over the character under the cursor.
    pub fn paint_vim_cursor(&self, window: &mut Window, cx: &App) {
        let Some(layer) = self.vim.as_ref().filter(|l| l.block_cursor()) else {
            return;
        };
        let Some(state) = self.active_state() else {
            return;
        };
        let state = state.read(cx);
        let text = state.text();
        let at = if layer.mode() == Mode::Normal {
            state.cursor()
        } else {
            // In visual modes the editor's head sits one past vim's cursor character.
            let r = state.selected_range();
            if state.is_selection_reversed() {
                r.start
            } else {
                prev_char(text, r.end)
            }
        };
        let next = next_char(text, at);
        let on_char = next > at && text.byte(at) != b'\n';
        let bounds = if on_char {
            state.range_to_bounds(&(at..next))
        } else {
            state
                .range_to_bounds(&(at..at))
                .map(|b| Bounds::new(b.origin, size(b.size.height * 0.55, b.size.height)))
        };
        if let Some(bounds) = bounds {
            let color: Hsla = cx.theme().caret.opacity(0.45);
            window.paint_quad(fill(bounds, color));
        }
    }

    fn set_notice(&mut self, text: String) {
        self.notice = Some((SharedString::from(text), std::time::Instant::now()));
    }
}

fn next_char(text: &beamarium_buffers::Rope, at: usize) -> usize {
    if at >= text.len() {
        return text.len();
    }
    let ch = text.slice(at..).chars().next();
    at + ch.map_or(0, char::len_utf8)
}

fn prev_char(text: &beamarium_buffers::Rope, at: usize) -> usize {
    if at == 0 {
        return 0;
    }
    let mut i = at - 1;
    while i > 0 && text.byte(i) & 0xC0 == 0x80 {
        i -= 1;
    }
    i
}
