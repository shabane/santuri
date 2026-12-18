use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, KeyDownEvent, PromptButton, PromptHandle,
    PromptLevel, PromptResponse, Render, RenderablePromptHandle, Role, Window, div, prelude::*, px,
};

use crate::theme::{color::Palette, pt, radius, r#type::TextTokens};

pub(crate) fn build(
    _: PromptLevel,
    title: &str,
    detail: Option<&str>,
    actions: &[PromptButton],
    handle: PromptHandle,
    window: &mut Window,
    cx: &mut App,
) -> RenderablePromptHandle {
    let prompt = cx.new(|cx| Confirmation {
        title: title.into(),
        detail: detail.map(str::to_owned),
        actions: actions
            .iter()
            .cloned()
            .map(|action| (action, cx.focus_handle()))
            .collect(),
        focus: cx.focus_handle(),
    });
    handle.with_view(prompt, window, cx)
}

struct Confirmation {
    title: String,
    detail: Option<String>,
    actions: Vec<(PromptButton, FocusHandle)>,
    focus: FocusHandle,
}

impl EventEmitter<PromptResponse> for Confirmation {}

impl Focusable for Confirmation {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.actions
            .iter()
            .find(|(action, _)| action.is_cancel())
            .or_else(|| self.actions.first())
            .map_or_else(|| self.focus.clone(), |(_, focus)| focus.clone())
    }
}

impl Confirmation {
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let current = self
            .actions
            .iter()
            .position(|(_, focus)| focus.is_focused(window));
        match event.keystroke.key.as_str() {
            "escape" => {
                if let Some(cancel) = self
                    .actions
                    .iter()
                    .position(|(action, _)| action.is_cancel())
                {
                    cx.emit(PromptResponse(cancel));
                }
            }
            "enter" | "space" => {
                if let Some(current) = current {
                    cx.emit(PromptResponse(current));
                }
            }
            "tab" | "left" | "right" if !self.actions.is_empty() => {
                let backward = event.keystroke.key == "left"
                    || (event.keystroke.key == "tab" && event.keystroke.modifiers.shift);
                let count = self.actions.len();
                let current = current.unwrap_or(0);
                let next = if backward {
                    (current + count - 1) % count
                } else {
                    (current + 1) % count
                };
                window.focus(&self.actions[next].1, cx);
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}

impl Render for Confirmation {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Palette::for_window(window);
        div()
            .id("confirmation-overlay")
            .occlude()
            .size_full()
            .p(px(pt::MD))
            .bg(gpui::black().opacity(0.45))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id("confirmation")
                    .debug_selector(|| "confirmation".into())
                    .role(Role::Dialog)
                    .aria_label(self.title.clone())
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::key_down))
                    .flex()
                    .flex_col()
                    .gap(px(pt::SM))
                    .w_full()
                    .max_w(px(pt::DRAWER_W))
                    .max_h_full()
                    .overflow_y_scroll()
                    .rounded(px(radius::DEFAULT))
                    .border_1()
                    .border_color(colors.outline_variant)
                    .bg(colors.drawer)
                    .text_color(colors.on_surface)
                    .shadow_lg()
                    .p(px(pt::MD))
                    .child(div().title_md().child(self.title.clone()))
                    .children(self.detail.as_ref().map(|detail| {
                        div()
                            .min_w_0()
                            .body_md()
                            .whitespace_normal()
                            .text_color(colors.on_variant)
                            .child(detail.clone())
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .gap(px(pt::SM))
                            .mt(px(pt::SM))
                            .children(self.actions.iter().enumerate().map(
                                |(index, (action, focus))| {
                                    div()
                                        .id(("confirmation-action", index))
                                        .debug_selector(move || {
                                            format!("confirmation-action-{index}").into()
                                        })
                                        .role(Role::Button)
                                        .track_focus(focus)
                                        .rounded(px(radius::SM))
                                        .px(px(pt::MD))
                                        .py(px(pt::XS))
                                        .border_1()
                                        .border_color(colors.drawer)
                                        .label_lg()
                                        .cursor_pointer()
                                        .when(action.is_cancel(), |button| {
                                            button
                                                .text_color(colors.on_variant)
                                                .hover(|style| style.bg(colors.container))
                                        })
                                        .when(!action.is_cancel(), |button| {
                                            button.bg(colors.primary).text_color(colors.on_primary)
                                        })
                                        .focus_visible(|style| {
                                            style.border_color(colors.on_surface)
                                        })
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(PromptResponse(index));
                                            cx.stop_propagation();
                                        }))
                                        .child(action.label().clone())
                                },
                            )),
                    ),
            )
    }
}
