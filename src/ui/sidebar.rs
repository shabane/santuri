//! Collapsible Left Sidebar — Phase 2: dynamic `content/` tree.
//! Stitch: `docs/pre designed UI/hugo_editor_with_content_tree/code.html`
//! lines 130-216: `w-[220px] bg #171717 border-r #2A2A2A`, Drafts row,
//! `content/` mono label, folder groups, active row `bg #2A2A2A`,
//! `+ New Post` footer button.
//!
//! Clicks flow to `Root` (`open_file`, `toggle_drafts`, `new_post`); the
//! sidebar itself stays a thin projection of `Root` state.

use std::collections::BTreeSet;
use std::path::PathBuf;

use gpui::{
    AnyElement, ClickEvent, Context, Div, Entity, IntoElement, Role, Stateful, Window, div,
    prelude::*, px,
};

use crate::Root;
use crate::theme::{color, pt, radius, r#type};
use crate::ui::icons;

/// One node of the `content/` tree. Dirs keep the path relative to
/// `content/` so collapsing state can be keyed by path.
#[derive(Clone, Debug)]
enum Node {
    Dir {
        name: String,
        rel: String,
        children: Vec<Node>,
    },
    File(crate::hugo::FileEntry),
}

/// Fold the flat, sorted file list into nested directory nodes. A file at
/// `post/blade-runner/index.md` becomes `post/ → blade-runner/ → index.md`.
fn build_tree(files: &[crate::hugo::FileEntry]) -> Vec<Node> {
    fn insert(nodes: &mut Vec<Node>, parts: &[&str], rel: &str, entry: &crate::hugo::FileEntry) {
        let Some((name, rest)) = parts.split_first() else {
            return;
        };
        if rest.is_empty() {
            nodes.push(Node::File(entry.clone()));
            return;
        }
        let child_rel = if rel.is_empty() {
            (*name).to_string()
        } else {
            format!("{rel}/{name}")
        };
        let idx = match nodes
            .iter()
            .position(|n| matches!(n, Node::Dir { rel: r, .. } if *r == child_rel))
        {
            Some(i) => i,
            None => {
                nodes.push(Node::Dir {
                    name: (*name).to_string(),
                    rel: child_rel.clone(),
                    children: Vec::new(),
                });
                nodes.len() - 1
            }
        };
        if let Node::Dir { children, .. } = &mut nodes[idx] {
            insert(children, rest, &child_rel, entry);
        }
    }
    let mut tree = Vec::new();
    for f in files {
        let parts: Vec<&str> = f.rel.split('/').filter(|s| !s.is_empty()).collect();
        insert(&mut tree, &parts, "", f);
    }
    tree
}

pub struct Sidebar {
    root: Option<Entity<Root>>,
    /// Dirs (relative to `content/`) the user collapsed. Everything is
    /// expanded by default.
    collapsed: BTreeSet<String>,
}

impl Sidebar {
    pub fn new() -> Self {
        Self {
            root: None,
            collapsed: BTreeSet::new(),
        }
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

    fn toggle_dir(&mut self, rel: &str, cx: &mut Context<Self>) {
        if !self.collapsed.remove(rel) {
            self.collapsed.insert(rel.to_string());
        }
        cx.notify();
    }

    /// Left padding for a row at `depth`, in px.
    fn indent(depth: usize) -> f32 {
        pt::SM + depth as f32 * 14.0
    }

    fn dir_row(
        &self,
        name: &str,
        rel: &str,
        open: bool,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let path = rel.to_string();
        div()
            .id(format!("dir-{rel}"))
            .role(Role::Button)
            .aria_label(format!(
                "{} {rel}",
                if open { "Collapse" } else { "Expand" }
            ))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(pt::XS))
            .rounded(px(radius::DEFAULT))
            .pl(px(Self::indent(depth)))
            .pr(px(pt::SM))
            .py(px(4.0))
            .cursor_pointer()
            .hover(|s| s.bg(color::container()))
            .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                this.toggle_dir(&path, cx);
            }))
            .child(
                div()
                    .w(px(10.))
                    .text_size(px(r#type::LABEL_SM))
                    .text_color(color::on_variant())
                    .child(if open { "▾" } else { "▸" }),
            )
            .child(
                icons::folder(color::on_variant())
                    .w(px(13.))
                    .h(px(13.)),
            )
            .child(
                div()
                    .text_size(px(r#type::MONO_SIZE))
                    .text_color(color::on_variant())
                    .child(name.to_string()),
            )
    }

    fn node_views(
        &self,
        nodes: &[Node],
        depth: usize,
        selected: Option<&PathBuf>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = Vec::new();
        for node in nodes {
            match node {
                Node::File(entry) => out.push(
                    self.file_row(entry, selected == Some(&entry.path), depth, cx)
                        .into_any_element(),
                ),
                Node::Dir {
                    name,
                    rel,
                    children,
                } => {
                    let open = !self.collapsed.contains(rel);
                    out.push(
                        self.dir_row(name, rel, open, depth, cx)
                            .into_any_element(),
                    );
                    if open {
                        out.extend(self.node_views(children, depth + 1, selected, cx));
                    }
                }
            }
        }
        out
    }

    fn file_row(
        &self,
        entry: &crate::hugo::FileEntry,
        active: bool,
        depth: usize,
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
            .pl(px(Self::indent(depth)))
            .pr(px(pt::SM))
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

        // Nested `content/` tree — dirs are collapsible, state kept in
        // `self.collapsed`. Rows are built depth-first with explicit
        // recursion so `cx` stays callable from each listener.
        let tree = build_tree(&files);
        let rows = self.node_views(&tree, 0, selected.as_ref(), cx);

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
                        .gap(px(pt::XS))
                        .child(
                        div()
                            .px(px(pt::SM))
                            .text_size(px(r#type::MONO_SIZE))
                            .text_color(color::on_variant())
                            .child("content/"),
                    )
                    .children(rows)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hugo::FileEntry;

    fn entry(rel: &str) -> FileEntry {
        let stem = rel.rsplit('/').next().unwrap_or(rel);
        FileEntry {
            path: PathBuf::from(format!("/site/content/{rel}")),
            rel: rel.to_string(),
            title: stem.trim_end_matches(".md").to_string(),
            draft: false,
        }
    }

    /// Flatten the tree into indented lines for easy assertions.
    fn outline(nodes: &[Node]) -> Vec<String> {
        fn walk(nodes: &[Node], depth: usize, out: &mut Vec<String>) {
            for n in nodes {
                let pad = "  ".repeat(depth);
                match n {
                    Node::Dir { name, children, .. } => {
                        out.push(format!("{pad}{name}/"));
                        walk(children, depth + 1, out);
                    }
                    Node::File(f) => out.push(format!("{pad}{}", f.title)),
                }
            }
        }
        let mut out = Vec::new();
        walk(nodes, 0, &mut out);
        out
    }

    #[test]
    fn nested_dirs_form_a_tree() {
        let files = vec![
            entry("page/about/index.md"),
            entry("page/archives/index.md"),
            entry("post/blade-runner/index.md"),
            entry("root.md"),
        ];
        assert_eq!(
            outline(&build_tree(&files)),
            vec![
                "page/",
                "  about/",
                "    index",
                "  archives/",
                "    index",
                "post/",
                "  blade-runner/",
                "    index",
                "root",
            ]
        );
    }

    #[test]
    fn deep_paths_share_dir_nodes() {
        let files = vec![
            entry("gallery/rick-and-morty/a.md"),
            entry("gallery/rick-and-morty/b.md"),
            entry("gallery/solar-opposites/c.md"),
        ];
        assert_eq!(
            outline(&build_tree(&files)),
            vec![
                "gallery/",
                "  rick-and-morty/",
                "    a",
                "    b",
                "  solar-opposites/",
                "    c",
            ]
        );
    }

    #[test]
    fn flat_content_stays_flat() {
        let files = vec![entry("a.md"), entry("b.md")];
        assert_eq!(outline(&build_tree(&files)), vec!["a", "b"]);
    }
}
