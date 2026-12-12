//! Dismissible error notice banner — rendered directly under the top bar
//! when `Root::notices` is non-empty. Server / load failures surface here
//! via `Root::add_notice`; each row has a × button that calls
//! `Root::dismiss_notice`.

use gpui::{ClickEvent, Context, Div, Role, Stateful, div, prelude::*, px};

use crate::Root;
use crate::theme::{color, pt, r#type, radius};

/// Banner column for every pending notice, or `None` when empty (so the
/// caller can `.children(...)` it away). Each row is an `Alert`; each × is
/// a `Button` with a unique `.id(("notice", idx))`.
///
/// Takes `&Root` directly: callers pass their already-borrowed `self`
/// instead of going through the entity, which would panic ("cannot read
/// while already being updated") inside `Root::render`.
pub fn render_notices(root: &Root, cx: &mut Context<Root>) -> Option<Stateful<Div>> {
    let texts: Vec<String> = root.notices().iter().map(|n| n.text.clone()).collect();
    if texts.is_empty() {
        return None;
    }
    let mut col = div()
        .id("notices")
        .flex()
        .flex_col()
        .w_full()
        .px(px(pt::LG))
        .pt(px(pt::SM))
        .gap(px(pt::XS))
        .bg(color::surface());
    for (idx, text) in texts.iter().enumerate() {
        col = col.child(
            div()
                .id(("notice-row", idx))
                .role(Role::Alert)
                .aria_label(text.clone())
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(pt::MD))
                .rounded(px(radius::DEFAULT))
                .bg(color::container())
                .px(px(pt::MD))
                .py(px(pt::SM))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(r#type::LABEL_SIZE))
                        .text_color(color::on_surface())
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
                        .size(px(28.0))
                        .rounded(px(radius::FULL))
                        .text_size(px(r#type::LABEL_SIZE))
                        .text_color(color::on_variant())
                        .cursor_pointer()
                        .on_click(cx.listener(
                            move |root, _: &ClickEvent, _, cx| {
                                root.dismiss_notice(idx, cx);
                            },
                        ))
                        .child("×"),
                ),
        );
    }
    Some(col)
}
