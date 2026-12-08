//! Settings: a dialog over the window with a page list on the left, one page of rows on
//! the right, and Done. Every control writes `settings.json` through [`Prefs::set`], so the
//! file and the window always agree.

use beamarium_app::preferences::{
    EDITOR_FONT_SIZES, Preferences, ThemeMode, UI_FONT_SIZES, platform_family,
};
use gpui::{
    AnyElement, App, Context, Div, ElementId, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    px, relative,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme as _, Selectable as _, Sizable as _};
use serde_json::json;

use crate::Workspace;
use crate::appearance::Prefs;

/// Editor fonts offered first when installed. Any installed family whose name says it is
/// monospaced is offered too, and settings.json takes any family at all.
const MONO_FONTS: &[&str] = &[
    "Menlo",
    "Monaco",
    "SF Mono",
    "JetBrains Mono",
    "Fira Code",
    "Fira Mono",
    "Source Code Pro",
    "Cascadia Code",
    "Hack",
    "IBM Plex Mono",
    "Iosevka",
    "Inconsolata",
    "Victor Mono",
    "Courier New",
];

const UI_FONTS: &[&str] = &[
    "Helvetica Neue",
    "Avenir Next",
    "Inter",
    "IBM Plex Sans",
    "Lucida Grande",
    "Verdana",
];

/// The UI font's System choice, shown by this name.
const SYSTEM_UI_FONT: &str = "System";

/// The page Settings shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsPage {
    #[default]
    General,
    Editor,
    Vim,
    Servers,
    Shortcuts,
}

impl SettingsPage {
    pub const ALL: [Self; 5] = [
        Self::General,
        Self::Editor,
        Self::Vim,
        Self::Servers,
        Self::Shortcuts,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Editor => "Editor",
            Self::Vim => "Vim",
            Self::Servers => "Language Servers",
            Self::Shortcuts => "Keyboard Shortcuts",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Editor => "editor",
            Self::Vim => "vim",
            Self::Servers => "servers",
            Self::Shortcuts => "shortcuts",
        }
    }

    /// The automation region of the page's button in the list.
    fn region(self) -> &'static str {
        match self {
            Self::General => "settings_page_general",
            Self::Editor => "settings_page_editor",
            Self::Vim => "settings_page_vim",
            Self::Servers => "settings_page_servers",
            Self::Shortcuts => "settings_page_shortcuts",
        }
    }
}

impl Workspace {
    pub fn open_settings(&mut self, page: Option<SettingsPage>, cx: &mut Context<Self>) {
        if !self.settings_open {
            self.settings_open = true;
            self.settings_focus_pending = true;
        }
        if let Some(page) = page {
            self.settings_page = page;
        }
        cx.notify();
    }

    pub fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.settings_focus_pending = false;
        if let Some(previous) = self.settings_previous.take() {
            window.focus(&previous, cx);
        }
        cx.notify();
    }

    fn show_settings_page(
        &mut self,
        page: SettingsPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_page = page;
        match (page, self.settings_shortcuts.clone()) {
            (SettingsPage::Shortcuts, Some(list)) => list.update(cx, |l, cx| l.focus(window, cx)),
            _ => window.focus(&self.settings_focus, cx),
        }
        cx.notify();
    }
}

/// The dialog, drawn over the whole window while Settings is open.
pub fn dialog(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    if ws.settings_focus_pending {
        ws.settings_focus_pending = false;
        ws.settings_previous = window.focused(cx);
        window.focus(&ws.settings_focus, cx);
    }
    let page = ws.settings_page;
    let rows = match page {
        SettingsPage::General => general_rows(ws, cx),
        SettingsPage::Editor => editor_rows(ws, cx),
        SettingsPage::Vim => vim_rows(ws, cx),
        SettingsPage::Servers => crate::servers_view::server_rows(ws, cx),
        SettingsPage::Shortcuts => Vec::new(),
    };
    let warnings = warnings(ws, cx);
    let content = if page == SettingsPage::Shortcuts {
        div()
            .flex_1()
            .min_h_0()
            .children(ws.settings_shortcuts.clone())
            .into_any_element()
    } else {
        div()
            .id("settings-page")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .children(warnings)
            .child(div().flex().flex_col().children(rows))
            .into_any_element()
    };
    let mut nav = Vec::new();
    for page in SettingsPage::ALL {
        nav.push(nav_button(ws, page, cx));
    }
    let theme = cx.theme().clone();
    ws.region("settings")
        .id("settings-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .justify_center()
        .items_start()
        .pt(px(48.))
        .bg(theme.overlay)
        .capture_key_down(cx.listener(|ws, event: &gpui::KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                ws.close_settings(window, cx);
            }
        }))
        .on_click(cx.listener(|ws, _, window, cx| ws.close_settings(window, cx)))
        .child(
            div()
                .id("settings-dialog")
                .track_focus(&ws.settings_focus)
                .w(px(780.))
                .h(relative(0.82))
                .flex()
                .overflow_hidden()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .text_color(theme.foreground)
                .text_sm()
                .shadow_lg()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w(px(190.))
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .px_2()
                        .py_3()
                        .bg(theme.sidebar)
                        .border_r_1()
                        .border_color(theme.border)
                        .children(nav),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .px_5()
                        .pt_3()
                        .pb_4()
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(page.title()),
                                )
                                .child(
                                    ws.region("settings_done").child(
                                        Button::new("settings-done")
                                            .label("Done")
                                            .small()
                                            .primary()
                                            .on_click(cx.listener(|ws, _, window, cx| {
                                                ws.close_settings(window, cx)
                                            })),
                                    ),
                                ),
                        )
                        .child(content),
                ),
        )
        .into_any_element()
}

fn nav_button(ws: &Workspace, page: SettingsPage, cx: &mut Context<Workspace>) -> AnyElement {
    let theme = cx.theme();
    let active = ws.settings_page == page;
    let hover = theme.sidebar_accent.opacity(0.5);
    let button = ws
        .region(page.region())
        .id(page.region())
        .h_7()
        .px_2p5()
        .flex()
        .items_center()
        .rounded_md()
        .cursor_pointer();
    let button = if active {
        button
            .bg(theme.sidebar_accent)
            .text_color(theme.sidebar_accent_foreground)
            .font_weight(FontWeight::MEDIUM)
    } else {
        button
            .text_color(theme.sidebar_foreground)
            .hover(move |s| s.bg(hover))
    };
    button
        .child(page.title())
        .on_click(cx.listener(move |ws, _, window, cx| ws.show_settings_page(page, window, cx)))
        .into_any_element()
}

/// Problems reading or writing settings.json, shown on every page.
fn warnings(ws: &Workspace, cx: &App) -> Option<Div> {
    let warnings = cx.global::<Prefs>().warnings.clone();
    if warnings.is_empty() {
        return None;
    }
    let theme = cx.theme();
    Some(
        ws.region("settings_warnings")
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .bg(theme.warning.opacity(0.15))
            .border_1()
            .border_color(theme.warning)
            .children(warnings.into_iter().map(|w| div().child(w))),
    )
}

fn general_rows(ws: &Workspace, cx: &mut Context<Workspace>) -> Vec<Div> {
    Prefs::request_fonts(cx);
    let prefs = Prefs::get(cx).clone();
    let fonts = cx.global::<Prefs>().fonts.clone();
    vec![
        ws.region("settings_theme").child(row(
            "Theme",
            Some("System follows macOS between light and dark."),
            mode_buttons(&prefs),
            cx,
        )),
        row(
            "Light theme",
            None,
            theme_menu("theme-light", "theme.light", &prefs.theme.light, false, cx),
            cx,
        ),
        row(
            "Dark theme",
            None,
            theme_menu("theme-dark", "theme.dark", &prefs.theme.dark, true, cx),
            cx,
        ),
        row(
            "Interface font",
            Some("Menus, panels, tabs and messages."),
            font_menu(
                "ui-font",
                "ui.font_family",
                &ui_font_label(&prefs.ui.font_family),
                ui_font_choices(fonts.as_deref()),
            ),
            cx,
        ),
        row(
            "Interface size",
            None,
            stepper("ui-size", "ui.font_size", prefs.ui.font_size, UI_FONT_SIZES),
            cx,
        ),
        row(
            "Settings file",
            Some("Settings this window doesn't show, and your own themes, go in settings.json."),
            open_file_button(),
            cx,
        ),
    ]
}

fn editor_rows(ws: &Workspace, cx: &mut Context<Workspace>) -> Vec<Div> {
    Prefs::request_fonts(cx);
    let prefs = Prefs::get(cx).clone();
    let fonts = cx.global::<Prefs>().fonts.clone();
    vec![
        ws.region("settings_editor_font").child(row(
            "Font",
            Some("Code in the editor."),
            font_menu(
                "editor-font",
                "editor.font_family",
                &prefs.editor.font_family,
                mono_font_choices(fonts.as_deref(), &prefs.editor.font_family),
            ),
            cx,
        )),
        row(
            "Font size",
            None,
            stepper(
                "editor-size",
                "editor.font_size",
                prefs.editor.font_size,
                EDITOR_FONT_SIZES,
            ),
            cx,
        ),
        row("Tab size", None, tab_buttons(&prefs), cx),
        row(
            "Wrapping",
            None,
            switch(
                "soft-wrap",
                "editor.soft_wrap",
                "Wrap long lines",
                prefs.editor.soft_wrap,
            ),
            cx,
        ),
        row(
            "Line numbers",
            None,
            switch(
                "line-numbers",
                "editor.line_numbers",
                "Show line numbers",
                prefs.editor.line_numbers,
            ),
            cx,
        ),
        row(
            "Whitespace",
            None,
            switch(
                "show-whitespace",
                "editor.show_whitespace",
                "Show spaces and tabs",
                prefs.editor.show_whitespace,
            ),
            cx,
        ),
    ]
}

fn vim_rows(ws: &Workspace, cx: &mut Context<Workspace>) -> Vec<Div> {
    let prefs = Prefs::get(cx).clone();
    vec![
        ws.region("settings_vim").child(row(
            "Keys",
            Some("Esc goes to Normal mode. Keyboard Shortcuts lists every vim key."),
            switch(
                "vim-enabled",
                "vim.enabled",
                "Vim keys in the editor",
                prefs.vim.enabled,
            ),
            cx,
        )),
        row(
            "Clipboard",
            Some(
                "When off, yank and put keep to vim's registers, and \"+ still reaches the clipboard.",
            ),
            switch(
                "vim-clipboard",
                "vim.system_clipboard",
                "Yank and put use the macOS clipboard",
                prefs.vim.system_clipboard,
            ),
            cx,
        ),
    ]
}

/// "Open settings.json" for the keys the view does not show and for user themes.
fn open_file_button() -> Button {
    Button::new("settings-open-file")
        .label("Open settings.json")
        .xsmall()
        .outline()
        .on_click(|_, _, cx| {
            let path = cx.global::<Prefs>().path.clone();
            if !path.exists() {
                let prefs = Prefs::get(cx).clone();
                let _ = beamarium_servers::settings::write_sections(&path, prefs.sections());
            }
            cx.open_with_system(&path);
        })
}

fn set(name: &'static str, value: serde_json::Value, cx: &mut App) {
    if let Err(e) = Prefs::set(name, value, cx) {
        eprintln!("beamarium: settings: {e}");
        cx.global_mut::<Prefs>().warnings.push(e);
        cx.refresh_windows();
    }
}

/// One setting: its name on the left, the control on the right with a hint under it.
pub fn row(
    label: &'static str,
    hint: Option<&'static str>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    hint_row(label, hint.map(SharedString::from), control, cx)
}

pub fn hint_row(
    label: &'static str,
    hint: Option<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    div()
        .flex()
        .gap_4()
        .py_2p5()
        .border_t_1()
        .border_color(theme.border)
        .child(
            div()
                .w(px(130.))
                .flex_shrink_0()
                .pt_0p5()
                .text_right()
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .items_start()
                .gap_1p5()
                .child(control)
                .children(hint.map(|hint| {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(hint)
                })),
        )
}

fn mode_buttons(prefs: &Preferences) -> Div {
    let choice = |id: &'static str, label: &'static str, mode: ThemeMode| {
        Button::new(id)
            .label(label)
            .xsmall()
            .outline()
            .selected(prefs.theme.mode == mode)
            .on_click(move |_, _, cx| set("theme.mode", json!(mode), cx))
    };
    div()
        .flex()
        .gap_1()
        .child(choice("theme-system", "System", ThemeMode::System))
        .child(choice("theme-light-mode", "Light", ThemeMode::Light))
        .child(choice("theme-dark-mode", "Dark", ThemeMode::Dark))
}

fn tab_buttons(prefs: &Preferences) -> Div {
    div().flex().gap_1().children([2usize, 4, 8].map(|n| {
        Button::new(ElementId::Name(format!("tab-size-{n}").into()))
            .label(n.to_string())
            .xsmall()
            .outline()
            .selected(prefs.editor.tab_size == n)
            .on_click(move |_, _, cx| set("editor.tab_size", json!(n), cx))
    }))
}

fn theme_menu(
    id: &'static str,
    name: &'static str,
    current: &str,
    dark: bool,
    cx: &App,
) -> impl IntoElement {
    let names = Prefs::theme_names(dark, cx);
    let current = SharedString::from(current.to_owned());
    menu_button(id, current.clone(), move |menu| {
        names.iter().fold(menu, |menu, theme| {
            let value = theme.to_string();
            menu.item(
                PopupMenuItem::new(theme.clone())
                    .checked(*theme == current)
                    .on_click(move |_, _, cx| set(name, json!(value), cx)),
            )
        })
    })
}

fn font_menu(
    id: &'static str,
    name: &'static str,
    current: &str,
    choices: Vec<(String, String)>,
) -> impl IntoElement {
    let current = SharedString::from(current.to_owned());
    menu_button(id, current.clone(), move |menu| {
        choices.iter().fold(menu, |menu, (label, value)| {
            let value = value.clone();
            menu.item(
                PopupMenuItem::new(label.clone())
                    .checked(label.as_str() == current.as_ref())
                    .on_click(move |_, _, cx| set(name, json!(value), cx)),
            )
        })
    })
}

fn menu_button(
    id: &'static str,
    label: SharedString,
    items: impl Fn(gpui_component::menu::PopupMenu) -> gpui_component::menu::PopupMenu + 'static,
) -> impl IntoElement {
    Button::new(id)
        .label(label)
        .xsmall()
        .outline()
        .dropdown_menu(move |menu, _: &mut Window, _| {
            items(menu.scrollable(true).max_h(gpui::px(320.)))
        })
}

fn stepper(
    id: &'static str,
    name: &'static str,
    value: f32,
    range: std::ops::RangeInclusive<f32>,
) -> Div {
    let down = (value - 1.0).max(*range.start());
    let up = (value + 1.0).min(*range.end());
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(
            Button::new(ElementId::Name(format!("{id}-down").into()))
                .label("−")
                .xsmall()
                .outline()
                .on_click(move |_, _, cx| set(name, json!(down), cx)),
        )
        .child(div().w_10().text_center().child(format!("{value}")))
        .child(
            Button::new(ElementId::Name(format!("{id}-up").into()))
                .label("+")
                .xsmall()
                .outline()
                .on_click(move |_, _, cx| set(name, json!(up), cx)),
        )
}

fn switch(id: &'static str, name: &'static str, label: &'static str, on: bool) -> Switch {
    Switch::new(id)
        .checked(on)
        .label(label)
        .small()
        .on_click(move |checked, _, cx| set(name, json!(*checked), cx))
}

fn ui_font_label(family: &str) -> String {
    if platform_family(family) == platform_family(".SystemUIFont") {
        SYSTEM_UI_FONT.into()
    } else {
        family.into()
    }
}

/// (label, value) pairs for the interface font menu.
fn ui_font_choices(installed: Option<&Vec<String>>) -> Vec<(String, String)> {
    let mut out = vec![(SYSTEM_UI_FONT.to_owned(), ".AppleSystemUIFont".to_owned())];
    if let Some(installed) = installed {
        out.extend(
            UI_FONTS
                .iter()
                .filter(|f| installed.iter().any(|i| i == *f))
                .map(|f| (f.to_string(), f.to_string())),
        );
    }
    out
}

/// (label, value) pairs for the editor font menu: the known monospaced families that are
/// installed, then any other installed family named as monospaced, then the current one.
fn mono_font_choices(installed: Option<&Vec<String>>, current: &str) -> Vec<(String, String)> {
    let mut names: Vec<String> = match installed {
        Some(installed) => {
            let mut names: Vec<String> = MONO_FONTS
                .iter()
                .filter(|f| installed.iter().any(|i| i == *f))
                .map(|f| f.to_string())
                .collect();
            for family in installed {
                let lower = family.to_lowercase();
                let mono = lower.contains("mono") || lower.contains(" code");
                if mono && !family.starts_with('.') && !names.contains(family) {
                    names.push(family.clone());
                }
            }
            names
        }
        None => vec!["Menlo".into()],
    };
    if !names.iter().any(|n| n == current) {
        names.insert(0, current.to_owned());
    }
    names.into_iter().map(|n| (n.clone(), n)).collect()
}
