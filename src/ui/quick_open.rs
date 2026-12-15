use std::path::{MAIN_SEPARATOR, Path, PathBuf};

use gpui::{Context, Entity, Focusable, KeyDownEvent, Role, Window, actions, div, prelude::*, px};

use crate::Root;
use crate::hugo::FileEntry;
use crate::theme::r#type::TextTokens;
use crate::theme::{color::Palette, pt, radius};

use super::text_field::TextField;

actions!(santuri, [OpenQuickPicker]);

pub(crate) struct QuickPicker {
    input: Entity<TextField>,
    selected: usize,
    scroll: gpui::ScrollHandle,
}

fn project_path<'a>(file: &'a FileEntry, root: Option<&Path>) -> &'a Path {
    root.and_then(|root| file.path.strip_prefix(root).ok())
        .unwrap_or(&file.rel)
}

fn path_label(path: &Path) -> String {
    path.to_string_lossy().replace(MAIN_SEPARATOR, "/")
}

fn ranked_files<'a>(
    files: &'a [FileEntry],
    root: Option<&Path>,
    query: &str,
) -> Vec<&'a FileEntry> {
    let query = query.trim().to_lowercase();
    let path_query = query.replace(MAIN_SEPARATOR, "/");
    let mut ranked = Vec::new();
    for file in files {
        let name = file.rel.file_name().unwrap_or_default().to_string_lossy();
        let relative = path_label(&file.rel);
        let displayed = path_label(project_path(file, root));
        let rank = [
            (file.title.as_str(), query.as_str()),
            (name.as_ref(), query.as_str()),
            (relative.as_str(), path_query.as_str()),
            (displayed.as_str(), path_query.as_str()),
        ]
        .into_iter()
        .filter_map(|(field, query)| {
            let field = field.to_lowercase();
            if field == query {
                Some(0)
            } else if field.starts_with(query) {
                Some(1)
            } else if field.contains(query) {
                Some(2)
            } else {
                None
            }
        })
        .min();
        if let Some(rank) = rank {
            ranked.push((rank, file));
        }
    }
    ranked.sort_by(|(left_rank, left), (right_rank, right)| {
        (left_rank, project_path(left, root), &left.path).cmp(&(
            right_rank,
            project_path(right, root),
            &right.path,
        ))
    });
    ranked.into_iter().map(|(_, file)| file).collect()
}

impl Root {
    pub(crate) fn show_quick_picker(
        &mut self,
        _: &OpenQuickPicker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.site.is_none() {
            return;
        }
        if let Some(picker) = &self.quick_picker {
            window.focus(&picker.input.focus_handle(cx), cx);
            return;
        }
        let root = cx.weak_entity();
        let input = cx.new(|cx| {
            let mut field = TextField::new("quick-open-input", false, cx);
            field.set_placeholder("Find a post by title or path…");
            field.set_on_edit(Box::new(move |_, _, cx| {
                let _ = root.update(cx, |root, cx| {
                    if let Some(picker) = &mut root.quick_picker {
                        picker.selected = 0;
                        picker.scroll.scroll_to_item(0);
                    }
                    cx.notify();
                });
            }));
            field
        });
        window.focus(&input.focus_handle(cx), cx);
        self.quick_picker = Some(QuickPicker {
            input,
            selected: 0,
            scroll: gpui::ScrollHandle::new(),
        });
        cx.notify();
    }

    fn close_quick_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_picker = None;
        window.focus(&self.editor.focus_handle(cx), cx);
        cx.notify();
    }

    fn pick_quick_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_file(path, window, cx);
        self.close_quick_picker(window, cx);
    }

    fn quick_picker_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = &mut self.quick_picker else {
            return;
        };
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            self.close_quick_picker(window, cx);
        } else if matches!(key, "up" | "down" | "enter") {
            let root = self.site.as_ref().map(|site| site.root.as_path());
            let files = ranked_files(&self.files, root, picker.input.read(cx).text());
            if key == "enter" {
                if let Some(file) = files.get(picker.selected) {
                    self.pick_quick_file(file.path.clone(), window, cx);
                }
            } else {
                picker.selected = if key == "up" {
                    picker.selected.saturating_sub(1)
                } else {
                    (picker.selected + 1).min(files.len().saturating_sub(1))
                };
                picker.scroll.scroll_to_item(picker.selected);
                cx.notify();
            }
        } else {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(crate) fn render_quick_picker(
        &self,
        cx: &mut Context<Self>,
        colors: Palette,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let picker = self.quick_picker.as_ref()?;
        let root = self.site.as_ref().map(|site| site.root.as_path());
        let files = ranked_files(&self.files, root, picker.input.read(cx).text());
        let mut results = div()
            .id("quick-open-results")
            .max_h(px(320.0))
            .overflow_y_scroll()
            .track_scroll(&picker.scroll)
            .flex()
            .flex_col();
        if files.is_empty() {
            results = results.child(
                div()
                    .px(px(pt::SM))
                    .py(px(pt::MD))
                    .child("No matching posts."),
            );
        }
        for (index, file) in files.into_iter().enumerate() {
            let path = file.path.clone();
            let shown_path = path_label(project_path(file, root));
            results = results.child(
                div()
                    .id(("quick-open-row", index))
                    .role(Role::Button)
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .px(px(pt::SM))
                    .py(px(pt::XS))
                    .rounded(px(radius::DEFAULT))
                    .when(index == picker.selected, |row| {
                        row.bg(colors.container_high)
                    })
                    .hover(|style| style.bg(colors.container_high))
                    .cursor_pointer()
                    .child(div().truncate().child(file.title.clone()))
                    .child(
                        div()
                            .truncate()
                            .mono_sm()
                            .text_color(colors.on_variant)
                            .child(shown_path),
                    )
                    .on_click(cx.listener(move |root, _, window, cx| {
                        root.pick_quick_file(path.clone(), window, cx)
                    })),
            );
        }
        Some(
            div()
                .id("quick-open-overlay")
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(64.0))
                .on_key_down(cx.listener(Self::quick_picker_key))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .w_full()
                        .max_w(px(520.0))
                        .p(px(pt::SM))
                        .gap(px(pt::XS))
                        .rounded(px(radius::DEFAULT))
                        .border_1()
                        .border_color(colors.outline_variant)
                        .bg(colors.drawer)
                        .shadow_xl()
                        .child(picker.input.clone())
                        .child(results),
                ),
        )
    }
}
