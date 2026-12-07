//! The Appearance and Editor sections of Settings. Every control writes `settings.json`
//! through [`Prefs::set`], so the file and the window always agree.

use beamarium_app::preferences::{
    EDITOR_FONT_SIZES, Preferences, ThemeMode, UI_FONT_SIZES, platform_family,
};
use gpui::{
    App, Context, Div, ElementId, IntoElement, ParentElement as _, SharedString, Styled as _,
    Window, div,
};
use gpui_component::button::Button;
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
pub enum SettingsTab {
    #[default]
    General,
    Shortcuts,
}

pub fn sections(ws: &Workspace, cx: &mut Context<Workspace>) -> Vec<Div> {
    Prefs::request_fonts(cx);
    let prefs = Prefs::get(cx).clone();
    let warnings = cx.global::<Prefs>().warnings.clone();
    let fonts = cx.global::<Prefs>().fonts.clone();
    let mut out = Vec::new();
    if !warnings.is_empty() {
        let theme = cx.theme();
        out.push(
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
        );
    }
    out.push(heading("Appearance", cx));
    out.push(card(
        ws,
        "settings_appearance",
        vec![
            row("Theme", mode_buttons(&prefs), cx),
            row(
                "Light theme",
                theme_menu("theme-light", "theme.light", &prefs.theme.light, false, cx),
                cx,
            ),
            row(
                "Dark theme",
                theme_menu("theme-dark", "theme.dark", &prefs.theme.dark, true, cx),
                cx,
            ),
            row(
                "Interface font",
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
                stepper("ui-size", "ui.font_size", prefs.ui.font_size, UI_FONT_SIZES),
                cx,
            ),
        ],
        cx,
    ));
    out.push(heading("Editor", cx));
    out.push(card(
        ws,
        "settings_editor",
        vec![
            row(
                "Font",
                font_menu(
                    "editor-font",
                    "editor.font_family",
                    &prefs.editor.font_family,
                    mono_font_choices(fonts.as_deref(), &prefs.editor.font_family),
                ),
                cx,
            ),
            row(
                "Font size",
                stepper(
                    "editor-size",
                    "editor.font_size",
                    prefs.editor.font_size,
                    EDITOR_FONT_SIZES,
                ),
                cx,
            ),
            row("Tab size", tab_buttons(&prefs), cx),
            row(
                "Soft wrap",
                switch("soft-wrap", "editor.soft_wrap", prefs.editor.soft_wrap),
                cx,
            ),
            row(
                "Line numbers",
                switch(
                    "line-numbers",
                    "editor.line_numbers",
                    prefs.editor.line_numbers,
                ),
                cx,
            ),
            row(
                "Show whitespace",
                switch(
                    "show-whitespace",
                    "editor.show_whitespace",
                    prefs.editor.show_whitespace,
                ),
                cx,
            ),
        ],
        cx,
    ));
    out.push(heading("Vim", cx));
    out.push(card(
        ws,
        "settings_vim",
        vec![
            row(
                "Vim mode",
                switch("vim-enabled", "vim.enabled", prefs.vim.enabled),
                cx,
            ),
            row(
                "System clipboard",
                switch(
                    "vim-clipboard",
                    "vim.system_clipboard",
                    prefs.vim.system_clipboard,
                ),
                cx,
            ),
        ],
        cx,
    ));
    out
}

/// "Open settings.json" for the keys the view does not show and for user themes.
pub fn open_file_button() -> Button {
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

fn heading(text: &'static str, cx: &App) -> Div {
    div()
        .flex_shrink_0()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

fn card(ws: &Workspace, region: &'static str, rows: Vec<Div>, cx: &App) -> Div {
    ws.region(region)
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap_2()
        .p_2()
        .border_1()
        .border_color(cx.theme().border)
        .rounded_md()
        .children(rows)
}

fn row(label: &'static str, control: impl IntoElement, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .w_32()
                .flex_shrink_0()
                .text_color(cx.theme().foreground)
                .child(label),
        )
        .child(control)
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

fn switch(id: &'static str, name: &'static str, on: bool) -> Switch {
    Switch::new(id)
        .checked(on)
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
