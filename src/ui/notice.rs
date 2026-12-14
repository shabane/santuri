//! Dismissible error notice banner — rendered directly under the top bar
//! when `Root::notices` is non-empty. Server / load failures surface here
//! via `Root::add_notice`; each row has a × button that calls
//! `Root::dismiss_notice`.

use gpui::{ClickEvent, Context, Div, Role, Stateful, div, prelude::*, px};

use crate::Root;
use crate::theme::r#type::TextTokens;
use crate::theme::{color::Palette, pt, radius};

/// Banner column for every pending notice, or `None` when empty (so the
/// caller can `.children(...)` it away). Each row is an `Alert`; each × is
/// a `Button` with a unique `.id(("notice", idx))`.
///
/// Takes `&Root` directly: callers pass their already-borrowed `self`
/// instead of going through the entity, which would panic ("cannot read
/// while already being updated") inside `Root::render`.
pub fn render_notices(
    root: &Root,
    cx: &mut Context<Root>,
    colors: Palette,
) -> Option<Stateful<Div>> {
    let texts: Vec<String> = root.notices().iter().map(|n| n.text.clone()).collect();
    if texts.is_empty() {
        return None;
    }
    let mut col = div()
        .id("notices")
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w_full()
        .max_h(px(200.0))
        .overflow_y_scroll()
        .px(px(pt::LG))
        .pt(px(pt::SM))
        .gap(px(pt::XS))
        .bg(colors.surface);
    for (idx, text) in texts.iter().enumerate() {
        col = col.child(
            div()
                .id(("notice-row", idx))
                .role(Role::Alert)
                .aria_label(text.clone())
                .flex()
                .flex_row()
                .flex_shrink_0()
                .items_start()
                .justify_between()
                .gap(px(pt::MD))
                .rounded(px(radius::DEFAULT))
                .bg(colors.container)
                .px(px(pt::MD))
                .py(px(pt::SM))
                .child(
                    div()
                        .id(("notice-text", idx))
                        .flex_1()
                        .min_w_0()
                        .overflow_x_scroll()
                        .label_lg()
                        .text_color(colors.on_surface)
                        .child(text.clone()),
                )
                .child(
                    div()
                        .id(("notice", idx))
                        .role(Role::Button)
                        .aria_label("Dismiss notice")
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .size(px(28.0))
                        .rounded(px(radius::FULL))
                        .label_lg()
                        .text_color(colors.on_variant)
                        .cursor_pointer()
                        .on_click(cx.listener(move |root, _: &ClickEvent, _, cx| {
                            root.dismiss_notice(idx, cx);
                        }))
                        .child("×"),
                ),
        );
    }
    Some(col)
}
