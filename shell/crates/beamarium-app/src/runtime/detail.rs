//! One process in detail: its counters, links, and rendered state.

use gpui::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};
use gpui_component::ActiveTheme as _;

use super::{Detail, RuntimePanel, bytes};

pub fn view(detail: &Detail, cx: &mut Context<RuntimePanel>) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let line = |label: &str, value: String| {
        div()
            .flex()
            .gap_2()
            .child(
                div()
                    .w_20()
                    .flex_shrink_0()
                    .text_color(muted)
                    .child(label.to_string()),
            )
            .child(div().min_w_0().truncate().child(value))
    };
    let body = match &detail.info {
        None => div().text_color(theme.danger).child(
            detail
                .error
                .clone()
                .unwrap_or_else(|| "No detail for this process".into()),
        ),
        Some(info) => div()
            .flex()
            .flex_col()
            .child(div().text_sm().child(format!("{} {}", info.name, info.pid)))
            .child(line("Status", info.status.clone()))
            .child(line("Mailbox", info.mailbox.to_string()))
            .child(line("Memory", bytes(info.memory)))
            .child(line("Reductions", info.reductions.to_string()))
            .child(line("Current", info.current.clone()))
            .child(line("Started as", info.initial_call.clone()))
            .child(line("Links", info.links.join(" ")))
            .child(div().pt_1().text_color(muted).child("State"))
            .child(
                div()
                    .p_1()
                    .rounded_sm()
                    .bg(theme.muted)
                    .font_family(theme.mono_font_family.clone())
                    .children(info.state.clone().map(|s| div().child(s)))
                    .children(
                        info.state_note
                            .clone()
                            .map(|n| div().text_color(muted).child(n)),
                    ),
            ),
    };
    div()
        .id("runtime-detail")
        .max_h_1_2()
        .flex_shrink_0()
        .overflow_y_scroll()
        .border_t_1()
        .border_color(theme.border)
        .pt_1()
        .text_xs()
        .child(body)
}
