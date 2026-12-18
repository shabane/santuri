use std::path::PathBuf;

use gpui::{
    ClipboardEntry, Context, Div, DragMoveEvent, Entity, ExternalPaths, Focusable, Pixels, Point,
    Role, Stateful, Window, div, prelude::*, px,
};

use super::{Editor, Field, OpKind, Pos, RowKey};
use crate::hugo::ResolvedProject;
use crate::theme::r#type::TextTokens;
use crate::theme::{color::Palette, pt, radius};
use crate::ui::{
    markdown,
    media::{ImportInput, ImportTarget},
    text_field::TextField,
};

pub(super) struct ImagePrompt {
    line: usize,
    revision: u64,
    alt: Entity<TextField>,
    title: Entity<TextField>,
}

impl Editor {
    pub(in crate::ui) fn import_target(&self, cx: &gpui::App) -> Option<ImportTarget> {
        let site = self.root.as_ref()?.read(cx).site_ref()?;
        self.import_target_for_site(site)
    }

    pub(super) fn import_target_for_site(&self, site: &ResolvedProject) -> Option<ImportTarget> {
        let post = self.path.as_deref()?;
        let name = post.file_name()?.to_str()?;
        let is_bundle = name == "index.md"
            || name
                .strip_prefix("index.")
                .and_then(|tail| tail.strip_suffix(".md"))
                .is_some();
        Some(ImportTarget {
            bundle: is_bundle
                .then(|| post.parent().map(PathBuf::from))
                .flatten(),
            static_dir: site.static_dir.clone(),
            base_path: site.base_path.clone(),
        })
    }

    pub(super) fn import_clipboard_image(&mut self, cx: &mut Context<Self>) -> bool {
        if self.field != Field::Body {
            return false;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        if item
            .entries()
            .iter()
            .any(|entry| matches!(entry, ClipboardEntry::String(_)))
        {
            return false;
        }
        let mut inputs = Vec::new();
        for entry in item.into_entries() {
            match entry {
                ClipboardEntry::Image(image) => inputs.push(ImportInput::Clipboard {
                    name: format!("pasted-image.{}", image.format().extension()),
                    data: image.bytes().to_vec(),
                }),
                ClipboardEntry::ExternalPaths(paths) => {
                    inputs.extend(paths.paths().iter().cloned().map(ImportInput::File))
                }
                ClipboardEntry::String(_) => {}
            }
        }
        let has_inputs = !inputs.is_empty();
        if has_inputs {
            self.start_media_import(inputs, self.cursor, cx);
        }
        has_inputs
    }

    fn body_drop_position(&self, position: Point<Pixels>) -> Pos {
        let row = self
            .row_geoms
            .iter()
            .filter(|(key, _)| matches!(key, RowKey::Body { .. }))
            .min_by(|(_, (left, _)), (_, (right, _))| {
                (left.center().y - position.y)
                    .abs()
                    .partial_cmp(&(right.center().y - position.y).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        match row {
            Some((key @ RowKey::Body { line, .. }, _)) => {
                (*line, self.x_to_col(*key, position.x, false))
            }
            _ => self.cursor,
        }
    }

    pub(super) fn drop_paths(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let point = self.body_drop_position(window.mouse_position());
        let inputs = paths
            .paths()
            .iter()
            .cloned()
            .map(ImportInput::File)
            .collect();
        self.media_drop = None;
        self.start_media_import(inputs, point, cx);
    }

    pub(super) fn drag_paths(
        &mut self,
        move_event: &DragMoveEvent<ExternalPaths>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let point = move_event.event.position;
        let target = move_event
            .bounds
            .contains(&point)
            .then(|| self.body_drop_position(point));
        if target != self.media_drop {
            self.media_drop = target;
            cx.notify();
        }
    }

    pub(super) fn start_media_import(
        &mut self,
        inputs: Vec<ImportInput>,
        position: Pos,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let Some(target) = self.import_target(cx) else {
            return;
        };
        if inputs.is_empty() {
            return;
        }
        let revision = self.document_revision();
        let task = cx.background_executor().spawn(async move {
            inputs
                .into_iter()
                .map(|input| (input.label(), target.stage(input)))
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |editor, cx| {
            let staged = task.await;
            let outcome = editor.update(cx, |editor, cx| {
                if editor.path.as_ref() != Some(&path) || editor.document_revision() != revision {
                    return (
                        editor.root.clone(),
                        vec![
                            "Attachment import stopped because the insertion point changed."
                                .to_string(),
                        ],
                    );
                }
                let mut refs = Vec::new();
                let mut errors = Vec::new();
                for (name, file) in staged {
                    match file.and_then(|file| file.install()) {
                        Ok(file) => {
                            debug_assert!(file.path.is_file());
                            refs.push(if file.image {
                                markdown::image_markdown(
                                    &file.label,
                                    &file.url,
                                    None,
                                    Some(&file.url),
                                )
                            } else {
                                markdown::format_link(&file.label, &file.url)
                            });
                        }
                        Err(error) => errors.push(format!("Could not import {name}: {error}")),
                    }
                }
                if !refs.is_empty() {
                    editor.checkpoint(OpKind::Structural);
                    editor.anchor = None;
                    editor.field = Field::Body;
                    editor.set_position(position);
                    let prefix = if position.1 > 0 && !editor.cursor_line_is_image() {
                        "\n\n"
                    } else {
                        ""
                    };
                    editor.insert_at_cursor(&format!("{prefix}{}\n\n", refs.join("\n\n")), cx);
                    editor.after_edit(cx);
                }
                (editor.root.clone(), errors)
            });
            if let Ok((Some(root), errors)) = outcome {
                let _ = root.update(cx, |root, cx| {
                    for error in errors {
                        root.add_notice(error, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn show_image_prompt(
        &mut self,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(image) = self
            .lines
            .get(line)
            .and_then(|source| markdown::image_details(source))
        else {
            return;
        };
        let alt = cx.new(|cx| {
            let mut field = TextField::new("image-alt-text", false, cx);
            field.set_text(&image.alt);
            field
        });
        let title = cx.new(|cx| {
            let mut field = TextField::new("image-title", false, cx);
            field.set_text(image.title.as_deref().unwrap_or_default());
            field
        });
        window.focus(&alt.focus_handle(cx), cx);
        self.image_prompt = Some(ImagePrompt {
            line,
            revision: self.content_rev,
            alt,
            title,
        });
        cx.notify();
    }

    fn apply_image_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = &self.image_prompt else {
            return;
        };
        if prompt.revision == self.content_rev {
            if let Some(image) = self
                .lines
                .get(prompt.line)
                .and_then(|line| markdown::image_details(line))
            {
                let line = prompt.line;
                let alt = prompt.alt.read(cx).text();
                let title = prompt.title.read(cx).text();
                let updated =
                    markdown::image_markdown(alt, &image.src, Some(title), image.link.as_deref());
                if updated != self.lines[line] {
                    self.checkpoint(OpKind::Structural);
                    self.lines[line] = updated;
                    self.after_edit(cx);
                }
            }
        }
        self.close_image_prompt(window, cx);
    }

    fn close_image_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.image_prompt = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn render_image_prompt(
        &self,
        cx: &mut Context<Self>,
        colors: Palette,
    ) -> Option<Stateful<Div>> {
        let prompt = self.image_prompt.as_ref()?;
        let action = |id, label| {
            div()
                .id(id)
                .role(Role::Button)
                .cursor_pointer()
                .label_sm()
                .px(px(pt::SM))
                .py(px(pt::XS))
                .rounded(px(radius::DEFAULT))
                .hover(|style| style.bg(colors.container_high))
                .child(label)
        };
        Some(
            div()
                .id("edit-image-prompt")
                .flex()
                .flex_col()
                .gap(px(pt::SM))
                .p(px(pt::SM))
                .border_1()
                .border_color(colors.outline_variant)
                .bg(colors.drawer)
                .rounded(px(radius::DEFAULT))
                .on_key_down(cx.listener(|ed, event: &gpui::KeyDownEvent, window, cx| {
                    match event.keystroke.key.as_str() {
                        "escape" => ed.close_image_prompt(window, cx),
                        "enter" => ed.apply_image_prompt(window, cx),
                        _ => return,
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                }))
                .child(div().label_sm().child("Alt text"))
                .child(prompt.alt.clone())
                .child(div().label_sm().child("Image title (optional)"))
                .child(prompt.title.clone())
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(pt::XS))
                        .child(action("image-metadata-cancel", "Cancel").on_click(
                            cx.listener(|ed, _, window, cx| ed.close_image_prompt(window, cx)),
                        ))
                        .child(action("image-metadata-apply", "Apply").on_click(
                            cx.listener(|ed, _, window, cx| ed.apply_image_prompt(window, cx)),
                        )),
                ),
        )
    }
}
