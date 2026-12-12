//! Slim Top Navigation Bar — Phase 2: live site data + working toggles.
//! Stitch: `docs/pre designed UI/hugo_editor_with_content_tree/code.html`
//! lines 222-257. Sidebar toggle and settings collapse now mutate `Root`;
//! Live Preview (eye) and Publish stay visual until Phase 6 (ADR-003).

use gpui::{ClickEvent, Context, Entity, IntoElement, Role, Window, div, prelude::*, px};

use crate::Root;
use crate::theme::{color, pt, radius, r#type};
use crate::ui::icons;

pub struct TopBar {
    root: Option<Entity<Root>>,
}

impl TopBar {
    pub fn new() -> Self {
        Self { root: None }
    }

    pub fn set_root(&mut self, root: Entity<Root>) {
        self.root = Some(root);
    }

    fn toggle_sidebar(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            root.update(cx, |root, cx| root.toggle_sidebar(cx));
        }
    }

    fn toggle_drawer(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            root.update(cx, |root, cx| root.toggle_drawer(cx));
        }
    }

    fn toggle_preview(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            root.update(cx, |root, cx| root.toggle_preview(cx));
        }
    }

    fn publish(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            root.update(cx, |root, cx| root.publish(cx));
        }
    }
}

impl Render for TopBar {
    fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (project, theme, status, live) = match self.root.clone() {
            Some(root) => root.read_with(cx, |root, cx| {
                (
                    root.project_name(),
                    root.theme_name(),
                    root.status_text(cx),
                    root.server_running(),
                )
            }),
            None => (
                "No site".to_string(),
                String::new(),
                "—".to_string(),
                false,
            ),
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .px(px(pt::XL))
            .py(px(pt::LG))
            .bg(color::surface())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(pt::MD))
                    .child(
                        div()
                            .id("sidebar-toggle")
                            .role(Role::Button)
                            .aria_label("Toggle sidebar")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(36.0))
                            .rounded(px(radius::FULL))
                            .text_color(color::on_variant())
                            .cursor_pointer()
                            .on_click(cx.listener(Self::toggle_sidebar))
                            .child(icons::panel(color::on_variant()).w(px(20.)).h(px(20.))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(pt::SM))
                            .rounded(px(radius::FULL))
                            .bg(color::drawer())
                            .border_1()
                            .border_color(color::outline_variant())
                            .px(px(pt::MD))
                            .py(px(pt::XS))
                            .child(
                                div().size(px(8.0)).rounded(px(radius::FULL)).bg(if live {
                                    color::live()
                                } else {
                                    color::on_variant()
                                }),
                            )
                            .child(
                                div()
                                    .text_size(px(r#type::LABEL_SM))
                                    .text_color(color::on_surface())
                                    .child(project),
                            )
                            .child(
                                div()
                                    .text_size(px(r#type::LABEL_SM))
                                    .text_color(color::on_variant())
                                    .child("•"),
                            )
                            .child(
                                div()
                                    .text_size(px(r#type::LABEL_SM))
                                    .text_color(color::on_variant())
                                    .child(theme),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(r#type::LABEL_SM))
                            .text_color(color::on_variant())
                            .child(status),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(pt::SM))
                    .child(
                        div()
                            .id("preview-toggle")
                            .role(Role::Button)
                            .aria_label("Toggle Live Preview")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(36.0))
                            .rounded(px(radius::FULL))
                            .bg(if live {
                                color::container()
                            } else {
                                color::surface()
                            })
                            .text_color(if live {
                                color::on_surface()
                            } else {
                                color::on_variant()
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(Self::toggle_preview))
                            .child(icons::eye(if live {
                                color::on_surface()
                            } else {
                                color::on_variant()
                            }).w(px(20.)).h(px(20.))),
                    )
                    .child(
                        div()
                            .id("settings-toggle")
                            .role(Role::Button)
                            .aria_label("Open post settings")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(36.0))
                            .rounded(px(radius::FULL))
                            .text_color(color::on_variant())
                            .cursor_pointer()
                            .on_click(cx.listener(Self::toggle_drawer))
                            .child(icons::sliders(color::on_variant()).w(px(20.)).h(px(20.))),
                    )
                    .child(
                        div()
                            .id("publish-btn")
                            .role(Role::Button)
                            .aria_label("Publish post")
                            .rounded(px(radius::FULL))
                            .bg(color::primary())
                            .px(px(pt::LG))
                            .py(px(pt::SM))
                            .text_size(px(r#type::LABEL_SIZE))
                            .text_color(color::on_primary())
                            .cursor_pointer()
                            .on_click(cx.listener(Self::publish))
                            .child("Publish"),
                    ),
            )
    }
}
