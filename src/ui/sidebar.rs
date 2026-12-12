//! Collapsible Left Sidebar — Phase 2: dynamic `content/` tree.
//! Stitch: `docs/pre designed UI/hugo_editor_with_content_tree/code.html`
//! lines 130-216: `w-[220px] bg #171717 border-r #2A2A2A`, Drafts row,
//! `content/` mono label, folder groups, active row `bg #2A2A2A`,
//! `+ New Post` footer button.
//!
//! Clicks flow to `Root` (`open_file`, `toggle_drafts`, `new_post`); the
//! sidebar itself stays a thin projection of `Root` state.

use std::collections::BTreeMap;
use std::path::PathBuf;

use gpui::{
    ClickEvent, Context, Div, Entity, IntoElement, Role, Stateful, Window, div, prelude::*, px,
};

use crate::Root;
use crate::theme::{color, pt, radius, r#type};
use crate::ui::icons;

pub struct Sidebar {
    root: Option<Entity<Root>>,
}

impl Sidebar {
    pub fn new() -> Self {
        Self { root: None }
    }

    pub fn set_root(&mut self, root: Entity<Root>) {
        self.root = Some(root);
    }

    fn select_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            root.update(cx, |root, cx| root.open_file(path, window, cx));
        }
    }

    fn toggle_drafts(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            root.update(cx, |root, cx| {
                root.toggle_drafts(cx);
            });
        }
    }

    fn new_post(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            root.update(cx, |root, cx| root.new_post(window, cx));
        }
    }

    fn file_row(
        &self,
        entry: &crate::hugo::FileEntry,
        active: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let path = entry.path.clone();
        let (bg, fg) = if active {
            (color::container(), color::on_surface())
        } else {
            (color::sidebar(), color::on_variant())
        };
        div()
            .id(format!("file-{}", entry.rel))
            .role(Role::Button)
            .aria_label(entry.title.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(pt::XS))
            .rounded(px(radius::DEFAULT))
            .bg(bg)
            .px(px(pt::SM))
            .py(px(6.0))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.select_file(path.clone(), window, cx);
            }))
            .child(
                icons::article(if active {
                    color::primary()
                } else {
                    fg
                })
                .w(px(14.))
                .h(px(14.)),
            )
            .child(
                div()
                    .text_size(px(r#type::LABEL_SM))
                    .text_color(fg)
                    .child(entry.title.clone()),
            )
    }
}

impl Render for Sidebar {
    fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(root) = self.root.clone() else {
            return div();
        };
        let (files, drafts_only, selected, draft_count, has_site) = root.read_with(cx, |root, _| {
            (
                root.visible_files(),
                root.drafts_only,
                root.selected.clone(),
                root.files.iter().filter(|f| f.draft).count(),
                root.site.is_some(),
            )
        });

        // Group visible files by parent dir, e.g. `posts/`, `` (root).
        // Built with explicit loops: row elements borrow `cx` through
        // `cx.listener`, so they cannot escape an `FnMut` closure.
        let mut groups: BTreeMap<String, Vec<&crate::hugo::FileEntry>> = BTreeMap::new();
        for f in &files {
            let dir = f
                .rel
                .rsplit_once('/')
                .map(|(d, _)| format!("{d}/"))
                .unwrap_or_default();
            groups.entry(dir).or_default().push(f);
        }
        let mut group_views: Vec<Div> = Vec::new();
        for (dir, entries) in &groups {
            let label = if dir.is_empty() {
                "· /".to_string()
            } else {
                format!("▾ {dir}")
            };
            let mut rows: Vec<Stateful<Div>> = Vec::new();
            for e in entries {
                rows.push(self.file_row(e, selected.as_ref() == Some(&e.path), cx));
            }
            group_views.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(pt::XS))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(pt::XS))
                            .px(px(pt::SM))
                            .py(px(4.0))
                            .child(
                                icons::folder(color::on_variant()).w(px(14.)).h(px(14.)),
                            )
                            .child(
                                div()
                                    .text_size(px(r#type::MONO_SIZE))
                                    .text_color(color::on_variant())
                                    .child(label),
                            ),
                    )
                    .children(rows),
            );
        }

        div()
            .flex()
            .flex_col()
            .justify_between()
            .w(px(pt::SIDEBAR_W))
            .h_full()
            .bg(color::sidebar())
            .border_r_1()
            .border_color(color::outline_variant())
            .px(px(pt::MD))
            .py(px(pt::LG))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap(px(pt::LG))
                    .child(
                    // Drafts filter row — toggles `drafts_only`.
                    div()
                        .id("drafts-toggle")
                        .role(Role::Switch)
                        .aria_label("Show drafts only")
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .rounded(px(radius::DEFAULT))
                        .px(px(pt::SM))
                        .py(px(pt::XS))
                        .bg(if drafts_only {
                            color::container()
                        } else {
                            color::sidebar()
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(Self::toggle_drafts))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(pt::SM))
                                .child(
                                    icons::pen(color::on_variant()).w(px(16.)).h(px(16.)),
                                )
                                .child(
                                    div()
                                        .text_size(px(r#type::LABEL_SIZE))
                                        .text_color(if drafts_only {
                                            color::on_surface()
                                        } else {
                                            color::on_variant()
                                        })
                                        .child("Drafts"),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(r#type::LABEL_SM))
                                .text_color(color::on_variant())
                                .child(format!("{draft_count}")),
                        ),
                )
                .child(if !has_site {
                    div()
                        .id("sidebar-empty")
                        .px(px(pt::SM))
                        .text_size(px(r#type::LABEL_SM))
                        .text_color(color::on_variant())
                        .child("No Hugo site here.\nRun: santuri <site-dir>")
                } else if files.is_empty() {
                    div()
                        .id("sidebar-empty")
                        .px(px(pt::SM))
                        .text_size(px(r#type::LABEL_SM))
                        .text_color(color::on_variant())
                        .child(if drafts_only {
                            "No drafts."
                        } else {
                            "content/ has no .md files."
                        })
                } else {
                    div()
                        .id("sidebar-tree")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .gap(px(pt::MD))
                        .child(
                        div()
                            .px(px(pt::SM))
                            .text_size(px(r#type::MONO_SIZE))
                            .text_color(color::on_variant())
                            .child("content/"),
                    )
                    .children(group_views)
                }),
            )
            .child(
                // "+ New Post" — creates content/posts/<slug>.md from archetype.
                div()
                    .id("new-post")
                    .role(Role::Button)
                    .aria_label("Create new post")
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(pt::XS))
                    .rounded(px(radius::DEFAULT))
                    .border_1()
                    .border_color(color::outline_variant())
                    .px(px(pt::SM))
                    .py(px(pt::XS))
                    .text_size(px(r#type::LABEL_SIZE))
                    .text_color(color::on_variant())
                    .cursor_pointer()
                    .on_click(cx.listener(Self::new_post))
                    .child(icons::plus(color::on_variant()).w(px(14.)).h(px(14.)))
                    .child(
                        div()
                            .text_size(px(r#type::LABEL_SIZE))
                            .text_color(color::on_variant())
                            .child("New Post"),
                    ),
            )
    }
}
