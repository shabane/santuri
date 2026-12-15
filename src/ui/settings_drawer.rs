//! Post Settings slide-over drawer — Phase 5.
//! Stitch: `docs/pre designed UI/hugo_post_settings_drawer/code.html`
//! lines 187-264: `fixed right w-[380px] bg #242424 border-l #2A2A2A`,
//! header + cover upload + slug + meta description + tags pills +
//! Draft switch + footer `content/posts/ · TOML/YAML`.
//!
//! Fields read the open document's front matter and write straight back
//! through `Editor::set_fm_field` (unknown keys untouched). Triggered by
//! the sliders icon; rendered by `Root` when `drawer_open`.

use gpui::{
    ClickEvent, Context, Div, Entity, Focusable, IntoElement, PathPromptOptions, Role, Window, div,
    prelude::*, px,
};

use crate::{Root, SaveDoc};
use crate::theme::r#type::TextTokens;
use crate::theme::{color::Palette, pt, radius};
use crate::ui::editor::{Editor, HeaderRevision};
use crate::ui::icons;
use crate::ui::text_field::TextField;

pub struct SettingsDrawer {
    root: Option<Entity<Root>>,
    editor: Option<Entity<Editor>>,
    loaded: Option<HeaderRevision>,
    raw_field: Option<Entity<TextField>>,
    raw_revision: Option<HeaderRevision>,
    raw_error: Option<String>,
    form_error: Option<String>,
    cover: Option<Entity<TextField>>,
    slug: Option<Entity<TextField>>,
    desc: Option<Entity<TextField>>,
    tags: Option<Entity<TextField>>,
}

impl SettingsDrawer {
    pub fn new() -> Self {
        Self {
            root: None,
            editor: None,
            loaded: None,
            raw_field: None,
            raw_revision: None,
            raw_error: None,
            form_error: None,
            cover: None,
            slug: None,
            desc: None,
            tags: None,
        }
    }

    pub fn set_wiring(
        &mut self,
        root: Entity<Root>,
        editor: Entity<Editor>,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity();
        self.root = Some(root);
        self.editor = Some(editor.clone());
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        self.raw_field = Some(cx.new(|cx| {
            let mut field = TextField::new("drawer-front-matter", true, cx);
            field.set_visible_rows(8);
            field.allow_newlines();
            field
        }));
        let mut make = |id: &'static str, placeholder: &str, key: &'static str| {
            let field = cx.new(|cx| {
                let mut f = TextField::new(id, key == "slug", cx);
                f.set_placeholder(placeholder);
                if key == "description" {
                    f.set_visible_rows(3);
                }
                if key == "tags" {
                    f.show_tag_icon();
                }
                f
            });
            let drawer = this.clone();
            let editor = editor.clone();
            field.update(cx, |f, _| {
                f.set_on_edit(Box::new(move |text, _window, cx| {
                    let result = editor.update(cx, |ed, cx| ed.set_fm_field(key, text, cx));
                    drawer.update(cx, |drawer, cx| drawer.form_result(result, cx));
                }));
            });
            field
        };
        self.cover = Some(make("drawer-cover", "cover.jpg", "cover"));
        self.slug = Some(make("drawer-slug", "post-url-slug", "slug"));
        self.desc = Some(make(
            "drawer-desc",
            "Concise summary for search engines and Open Graph cards...",
            "description",
        ));
        self.tags = Some(make(
            "drawer-tags",
            "Add tag (e.g. hugo, editorial)",
            "tags",
        ));
    }

    fn editor_clone(&self) -> Option<Entity<Editor>> {
        self.editor.clone()
    }

    fn resync(&mut self, cx: &mut Context<Self>) {
        let doc = self.editor_clone().and_then(|ed| {
            ed.read_with(cx, |ed, _| {
                ed.doc_path()?;
                Some((
                    ed.header_revision(),
                    ed.fm_str("cover"),
                    ed.fm_str("slug"),
                    ed.fm_str("description"),
                    ed.fm_tags().join(", "),
                ))
            })
        });
        if let Some((revision, cover, slug, desc, tags)) = doc
            && Some(revision) != self.loaded
        {
            self.loaded = Some(revision);
            for (field, text) in [
                (&self.cover, cover),
                (&self.slug, slug),
                (&self.desc, desc),
                (&self.tags, tags),
            ] {
                if let Some(f) = field {
                    f.update(cx, |f, _| f.set_text(&text));
                }
            }
        }
    }

    fn form_result(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        self.form_error = result.err();
        if self.form_error.is_some() {
            self.loaded = None;
        }
        cx.notify();
    }

    fn open_raw(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let (Some(editor), Some(field)) = (self.editor_clone(), self.raw_field.clone()) {
            let (revision, source) = editor.read_with(cx, |editor, _| {
                (editor.header_revision(), editor.fm_source().to_owned())
            });
            field.update(cx, |field, cx| {
                field.set_text(&source);
                field.focus_handle(cx).focus(window, cx);
            });
            self.raw_revision = Some(revision);
            self.raw_error = None;
            cx.notify();
        }
    }

    fn apply_raw(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let (Some(editor), Some(field), Some(revision)) = (
            self.editor_clone(),
            self.raw_field.as_ref(),
            self.raw_revision,
        ) {
            let source = field.read(cx).text().to_owned();
            match editor.update(cx, |editor, cx| {
                editor.apply_fm_source(revision, &source, cx)
            }) {
                Ok(()) => {
                    self.raw_revision = None;
                    self.raw_error = None;
                    self.form_error = None;
                }
                Err(error) => self.raw_error = Some(error),
            }
            cx.notify();
        }
    }

    fn cancel_raw(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.raw_revision = None;
        self.raw_error = None;
        cx.notify();
    }

    fn raw_editor(&self, cx: &mut Context<Self>, colors: Palette) -> Div {
        let button = |id: &'static str, label| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::Button)
                .label_lg()
                .rounded(px(radius::DEFAULT))
                .bg(colors.surface)
                .text_color(colors.on_surface)
                .px(px(pt::SM))
                .py(px(pt::XS))
                .cursor_pointer()
                .child(label)
        };
        let section =
            div()
                .flex()
                .flex_col()
                .gap(px(pt::XS))
                .children(self.form_error.as_ref().map(|message| {
                    div()
                        .id("front-matter-form-error")
                        .role(Role::Alert)
                        .label_sm()
                        .text_color(colors.on_surface)
                        .child(message.clone())
                }));
        if self.raw_revision.is_some() {
            section
                .child(Self::label("Front Matter Source", colors))
                .children(self.raw_field.clone())
                .children(self.raw_error.as_ref().map(|message| {
                    div()
                        .id("front-matter-source-error")
                        .role(Role::Alert)
                        .label_sm()
                        .text_color(colors.on_surface)
                        .child(message.clone())
                }))
                .child(
                    div()
                        .flex()
                        .gap(px(pt::XS))
                        .child(
                            button("front-matter-apply", "Apply")
                                .on_click(cx.listener(Self::apply_raw)),
                        )
                        .child(
                            button("front-matter-cancel", "Cancel")
                                .on_click(cx.listener(Self::cancel_raw)),
                        ),
                )
        } else {
            section.child(
                button("front-matter-edit", "Edit Front Matter")
                    .on_click(cx.listener(Self::open_raw)),
            )
        }
    }

    fn close(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            root.update(cx, |root, cx| root.toggle_drawer(cx));
        }
    }

    fn save(&mut self, _: &SaveDoc, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            root.update(cx, |root, cx| {
                if let Err(error) = root.save_pending(cx) {
                    root.report_save_error(error, cx);
                }
            });
        }
    }

    fn toggle_draft(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor_clone() {
            let result = editor.update(cx, |ed, cx| ed.toggle_draft(cx));
            self.form_result(result, cx);
        }
    }

    fn pick_cover(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        let editor = self.editor_clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = rx.await
                && let Some(picked) = paths.pop()
            {
                let rel = editor
                    .clone()
                    .and_then(|ed| ed.update(cx, |ed, cx| ed.copy_image_asset(picked, cx)))
                    .map(|(_, rel)| rel);
                if let (Some(rel), Some(editor)) = (rel, editor) {
                    let result =
                        editor.update(cx, |editor, cx| editor.set_fm_field("cover", &rel, cx));
                    let _ = this.update(cx, |drawer, cx| drawer.form_result(result, cx));
                }
            }
            Ok::<(), std::convert::Infallible>(())
        })
        .detach_and_log_err(cx);
    }

    fn label(text: &str, colors: Palette) -> Div {
        div()
            .label_sm()
            .text_color(colors.on_variant)
            .child(text.to_string())
    }
}

impl Render for SettingsDrawer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Palette::for_window(window);
        self.resync(cx);

        let (theme, live, has_doc, draft, tags, dir_label, fmt_label, extra) =
            match (self.root.clone(), self.editor_clone()) {
                (Some(root), Some(editor)) => root.read_with(cx, |root, _| {
                    editor.read_with(cx, |ed, _| {
                        (
                            root.theme_name(),
                            root.server_running(),
                            ed.doc_path().is_some(),
                            ed.fm_draft(),
                            ed.fm_tags(),
                            root.doc_dir_label(),
                            ed.fm_format_label().to_string(),
                            ed.fm_extra(),
                        )
                    })
                }),
                _ => (
                    String::new(),
                    false,
                    false,
                    false,
                    Vec::new(),
                    "content/".to_string(),
                    "TOML".to_string(),
                    Vec::new(),
                ),
            };

        // Cover upload box (Stitch: dashed border, ▦-ish glyph + hints).
        let cover_text = self
            .cover
            .clone()
            .map(|f| f.read_with(cx, |f, _| f.text().to_string()))
            .unwrap_or_default();
        let mut rows = div().flex().flex_col().gap(px(pt::LG)).child(
            div()
                .flex()
                .flex_col()
                .gap(px(pt::XS))
                .child(Self::label(
                    if live {
                        "Cover Image"
                    } else {
                        "Featured Image"
                    },
                    colors,
                ))
                .child(
                    div()
                        .id("drawer-cover-pick")
                        .role(Role::Button)
                        .aria_label("Upload cover image")
                        .w_full()
                        .rounded(px(radius::DEFAULT))
                        .border_1()
                        .border_color(colors.outline)
                        .border_dashed()
                        .bg(colors.surface)
                        .px(px(pt::MD))
                        .py(px(if live { pt::MD } else { pt::LG }))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(pt::XS))
                        .cursor_pointer()
                        .hover(|style| style.border_color(colors.on_variant))
                        .on_click(cx.listener(Self::pick_cover))
                        .child(icons::image(colors.on_variant).w(px(24.0)).h(px(24.0)))
                        .child(div().label_lg().text_color(colors.on_surface).child(
                            if cover_text.is_empty() {
                                "Upload cover image".to_string()
                            } else {
                                cover_text
                            },
                        ))
                        .child(
                            div()
                                .label_sm()
                                .text_color(colors.on_variant)
                                .child("16:9 recommended · PNG, JPG, WebP"),
                        ),
                ),
        );

        // Slug + meta description + tags fields (child entities).
        let slug_hint = self
            .slug
            .clone()
            .map(|f| f.read_with(cx, |f, _| f.text().to_string()))
            .unwrap_or_default();
        let mut field_rows = Vec::new();
        for (label_text, field, extra_row) in [
            (
                "Slug / URL",
                self.slug.clone(),
                Some(format!("/posts/{slug_hint}/")),
            ),
            ("Meta Description", self.desc.clone(), None),
            ("Categories & Tags", self.tags.clone(), None),
        ] {
            let description_count = (label_text == "Meta Description").then(|| {
                field
                    .as_ref()
                    .map_or(0, |field| field.read(cx).text().chars().count())
            });
            let mut col = div().flex().flex_col().gap(px(pt::XS)).child(
                div()
                    .flex()
                    .justify_between()
                    .child(Self::label(label_text, colors))
                    .children(
                        description_count
                            .map(|count| Self::label(&format!("{count} / 160"), colors)),
                    ),
            );
            if let Some(f) = field {
                col = col.child(f);
            }
            if let Some(hint) = extra_row {
                col = col.child(div().label_sm().text_color(colors.on_variant).child(hint));
            }
            if label_text == "Categories & Tags" && !tags.is_empty() {
                let mut pills = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(pt::XS))
                    .pt(px(pt::XS));
                for tag in &tags {
                    pills = pills.child(
                        div()
                            .rounded(px(radius::FULL))
                            .bg(colors.container)
                            .px(px(pt::SM))
                            .py(px(4.0))
                            .label_sm()
                            .text_color(colors.on_surface)
                            .child(tag.clone()),
                    );
                }
                col = col.child(pills);
            }
            field_rows.push(col);
        }
        for row in field_rows {
            rows = rows.child(row);
        }

        // Draft toggle (Stitch: label + description left, switch right).
        rows = rows.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(pt::MD))
                .pt(px(pt::SM))
                .border_t_1()
                .border_color(colors.outline_variant)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(pt::XS))
                        .child(
                            div()
                                .label_lg()
                                .text_color(colors.on_surface)
                                .child("Draft"),
                        )
                        .child(
                            div()
                                .label_sm()
                                .text_color(colors.on_variant)
                                .child("Exclude from Hugo production build"),
                        ),
                )
                .child({
                    let switch = div()
                        .id("draft-toggle")
                        .debug_selector(|| "draft-toggle".into())
                        .role(Role::Switch)
                        .aria_label("Draft")
                        .flex()
                        .flex_row()
                        .items_center()
                        .w(px(44.0))
                        .h(px(24.0))
                        .flex_shrink_0()
                        .rounded(px(radius::FULL))
                        .p(px(2.0))
                        .cursor_pointer()
                        .on_click(cx.listener(Self::toggle_draft));
                    let switch = if draft {
                        switch.justify_end().bg(colors.primary)
                    } else {
                        switch.justify_start().bg(colors.container_high)
                    };
                    switch.child(div().size(px(20.0)).rounded(px(radius::FULL)).bg(if draft {
                        colors.on_primary
                    } else {
                        colors.on_surface
                    }))
                }),
        );

        // Extra theme-specific keys, read-only (ADR-002 dynamic).
        if !extra.is_empty() {
            let mut extra_col = div()
                .flex()
                .flex_col()
                .gap(px(pt::XS))
                .child(Self::label("More fields (theme)", colors));
            for (k, v) in extra {
                extra_col = extra_col.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(pt::MD))
                        .child(div().mono_sm().text_color(colors.on_variant).child(k))
                        .child(div().mono_sm().text_color(colors.on_surface).child(v)),
                );
            }
            rows = rows.child(extra_col);
        }

        if has_doc {
            rows = rows.child(self.raw_editor(cx, colors));
        } else {
            rows = rows.child(
                div()
                    .label_sm()
                    .text_color(colors.on_variant)
                    .child("Open a post to edit its settings."),
            );
        }

        // Slide-over panel (Stitch: fixed right w-[380px] bg #242424).
        div()
            .on_action(cx.listener(Self::save))
            .w(px(pt::DRAWER_W))
            .flex_shrink_0()
            .h_full()
            .bg(colors.drawer)
            .border_l_1()
            .border_color(colors.outline_variant)
            .when(live, |drawer| drawer.shadow_2xl())
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div().flex().flex_col().child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .px(px(pt::LG))
                        .py(px(pt::MD))
                        .border_b_1()
                        .border_color(colors.outline_variant)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(pt::SM))
                                .child(
                                    div()
                                        .title_md()
                                        .text_color(colors.on_surface)
                                        .child("Post Settings"),
                                )
                                .children((live && !theme.is_empty()).then(|| {
                                    div()
                                        .rounded(px(radius::FULL))
                                        .bg(colors.primary_container)
                                        .px(px(pt::SM))
                                        .py(px(2.0))
                                        .label_sm()
                                        .text_color(colors.on_primary_container)
                                        .child(format!("Detected: {theme}"))
                                })),
                        )
                        .child(
                            div()
                                .id("drawer-close")
                                .role(Role::Button)
                                .aria_label("Close post settings")
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(32.0))
                                .rounded(px(radius::FULL))
                                .cursor_pointer()
                                .hover(|style| style.bg(colors.container))
                                .on_click(cx.listener(Self::close))
                                .child(icons::x(colors.on_variant).w(px(18.0)).h(px(18.0))),
                        ),
                ),
            )
            .child(
                div()
                    .id("drawer-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(pt::LG))
                    .py(px(pt::LG))
                    .child(rows),
            )
            .child(
                div()
                    .px(px(pt::LG))
                    .py(px(pt::MD))
                    .border_t_1()
                    .border_color(colors.outline_variant)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .mono_sm()
                            .text_color(colors.on_variant)
                            .child(dir_label),
                    )
                    .child(
                        div()
                            .label_sm()
                            .text_color(colors.on_variant)
                            .child(fmt_label),
                    ),
            )
    }
}
