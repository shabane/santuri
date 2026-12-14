//! Slim Top Navigation Bar — Phase 2: live site data + working toggles.
//! Stitch: `docs/pre designed UI/hugo_editor_with_content_tree/code.html`
//! lines 222-257. Sidebar toggle and settings collapse now mutate `Root`;
//! Live Preview (eye) and Publish stay visual until Phase 6 (ADR-003).

use std::path::{MAIN_SEPARATOR, Path};

use gpui::{
    ClickEvent, Context, Div, Entity, FontWeight, IntoElement, Role, SharedString, Window,
    deferred, div, prelude::*, px,
};

use crate::Root;
use crate::theme::r#type::TextTokens;
use crate::theme::{color::Palette, pt, radius};
use crate::ui::icons;

pub fn file_breadcrumb(
    path: &Path,
    project_root: Option<&Path>,
    colors: Palette,
) -> Option<impl IntoElement> {
    let relative = project_root
        .and_then(|root| path.strip_prefix(root).ok())
        .unwrap_or(path);
    let filename = relative.file_name()?.to_string_lossy().into_owned();
    let display_path = relative.to_string_lossy().replace(MAIN_SEPARATOR, "/");
    let folders = relative
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(|parent| {
            let names = parent
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>();
            format!("{} ›", names.join(" › "))
        });
    let absolute_path: SharedString = path.display().to_string().into();
    let description = format!("Open file: {display_path}");

    Some(
        div()
            .id(absolute_path.clone())
            .debug_selector(move || format!("breadcrumb:{display_path}").into())
            .role(Role::Group)
            .aria_label(description)
            .tooltip(move |_, cx| cx.new(|_| FilePathTooltip(absolute_path.clone())).into())
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(28.0))
            .px(px(pt::XL))
            .gap(px(pt::SM))
            .label_sm()
            .text_color(colors.on_variant)
            .child(
                icons::article(colors.on_variant)
                    .size(px(14.0))
                    .flex_shrink_0(),
            )
            .children(folders.map(|folders| div().min_w_0().truncate().child(folders)))
            .child(
                div()
                    .min_w_0()
                    .flex_shrink(0.1)
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colors.on_surface)
                    .child(filename),
            ),
    )
}

struct FilePathTooltip(SharedString);

impl Render for FilePathTooltip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let colors = Palette::for_window(window);
        div()
            .max_w(px(520.0))
            .rounded(px(radius::SM))
            .border_1()
            .border_color(colors.outline_variant)
            .bg(colors.drawer)
            .text_color(colors.on_surface)
            .label_sm()
            .px(px(pt::SM))
            .py(px(pt::XS))
            .child(self.0.clone())
    }
}

pub struct TopBar {
    root: Option<Entity<Root>>,
    drafts_open: bool,
}

impl TopBar {
    pub fn new() -> Self {
        Self {
            root: None,
            drafts_open: false,
        }
    }

    pub fn set_root(&mut self, root: Entity<Root>) {
        self.root = Some(root);
    }

    fn toggle_sidebar(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.drafts_open = false;
        if let Some(root) = self.root.clone() {
            root.update(cx, |root, cx| root.toggle_sidebar(cx));
        }
    }

    fn open_project(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.drafts_open = false;
        if let Some(root) = self.root.clone() {
            root.update(cx, Root::choose_project);
        }
        cx.notify();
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

    fn drafts_switcher(&self, cx: &mut Context<Self>, colors: Palette) -> Div {
        let trigger = div()
            .id("drafts-trigger")
            .debug_selector(|| "drafts-trigger".into())
            .role(Role::Button)
            .aria_expanded(self.drafts_open)
            .flex()
            .items_center()
            .gap(px(pt::XS))
            .px(px(pt::SM))
            .py(px(pt::XS))
            .rounded(px(radius::DEFAULT))
            .label_lg()
            .text_color(colors.on_variant)
            .cursor_pointer()
            .hover(|style| style.bg(colors.container))
            .on_click(cx.listener(|this, _, _, cx| {
                this.drafts_open = !this.drafts_open;
                cx.notify();
            }))
            .child(icons::article(colors.on_variant).size(px(18.0)))
            .child("Drafts")
            .child(icons::chevron_down(colors.on_variant).size(px(16.0)));
        let mut switcher = div().relative().child(trigger);
        if self.drafts_open
            && let Some(root) = self.root.clone()
        {
            let (mut drafts, selected) = root.read_with(cx, |root, _| {
                (
                    root.files
                        .iter()
                        .filter(|file| file.draft)
                        .cloned()
                        .collect::<Vec<_>>(),
                    root.selected.clone(),
                )
            });
            drafts.sort_by_cached_key(|draft| {
                std::cmp::Reverse(
                    std::fs::metadata(&draft.path)
                        .and_then(|m| m.modified())
                        .ok(),
                )
            });
            let mut menu = div()
                .absolute()
                .left_0()
                .top_full()
                .mt(px(pt::SM))
                .w(px(288.0))
                .rounded(px(radius::DEFAULT))
                .bg(colors.drawer)
                .border_1()
                .border_color(colors.outline_variant)
                .p(px(pt::SM))
                .occlude()
                .flex()
                .flex_col()
                .gap(px(pt::XS))
                .child(
                    div()
                        .px(px(pt::SM))
                        .py(px(pt::XS))
                        .label_sm()
                        .text_color(colors.on_variant)
                        .child(if drafts.is_empty() {
                            "No drafts"
                        } else {
                            "Recent Drafts"
                        }),
                );
            for (index, draft) in drafts.into_iter().take(3).enumerate() {
                let active = Some(&draft.path) == selected.as_ref();
                let path = draft.path;
                let root = root.clone();
                menu = menu.child(
                    div()
                        .id(("draft", index))
                        .debug_selector(move || format!("draft-{index}").into())
                        .role(Role::Button)
                        .flex()
                        .flex_col()
                        .p(px(pt::SM))
                        .rounded(px(radius::DEFAULT))
                        .when(active, |row| row.bg(colors.container))
                        .hover(|style| style.bg(colors.container))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            root.update(cx, |root, cx| root.open_file(path.clone(), window, cx));
                            this.drafts_open = false;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .label_lg()
                                .text_color(colors.on_surface)
                                .truncate()
                                .child(draft.title),
                        )
                        .child(
                            div()
                                .label_sm()
                                .text_color(colors.on_variant)
                                .truncate()
                                .child(draft.rel.display().to_string()),
                        ),
                );
            }
            switcher = switcher.child(deferred(menu).with_priority(1));
        }
        switcher
    }
}

impl Render for TopBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Palette::for_window(window);
        let (
            project,
            theme,
            status,
            has_site,
            live,
            starting_preview,
            sidebar_visible,
            drawer_open,
        ) = match self.root.clone() {
            Some(root) => root.read_with(cx, |root, cx| {
                (
                    root.project_name(),
                    root.theme_name(),
                    root.status_text(cx),
                    root.site_ref().is_some(),
                    root.server_running(),
                    root.preview_starting(),
                    root.sidebar_visible(),
                    root.drawer_open(),
                )
            }),
            None => (
                "No site".to_string(),
                String::new(),
                "—".to_string(),
                false,
                false,
                false,
                false,
                false,
            ),
        };

        let preview_color = if live {
            colors.on_surface
        } else {
            colors.on_variant
        };
        let settings_color = if drawer_open {
            colors.on_surface
        } else {
            colors.on_variant
        };

        let minimal = !sidebar_visible && !live;
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .flex_shrink_0()
            .px(px(pt::XL))
            .py(px(pt::LG))
            .bg(colors.surface)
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
                            .aria_expanded(sidebar_visible)
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(if minimal { 24.0 } else { 36.0 }))
                            .rounded(px(radius::FULL))
                            .cursor_pointer()
                            .hover(|style| style.bg(colors.container))
                            .on_click(cx.listener(Self::toggle_sidebar))
                            .child(if minimal {
                                icons::logo(colors.on_surface).size(px(24.0))
                            } else {
                                icons::panel(colors.on_variant).size(px(20.0))
                            }),
                    )
                    .when(minimal, |bar| bar.child(self.drafts_switcher(cx, colors)))
                    .child(
                        div()
                            .id("open-project")
                            .debug_selector(|| "open-project".into())
                            .role(Role::Button)
                            .aria_label("Open Hugo Project")
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(pt::SM))
                            .h(px(36.0))
                            .rounded(px(radius::FULL))
                            .text_color(colors.on_variant)
                            .cursor_pointer()
                            .hover(|style| style.bg(colors.container))
                            .on_click(cx.listener(Self::open_project))
                            .child(icons::folder(colors.on_variant).size(px(20.0)))
                            .when(has_site, |button| button.w(px(36.0)))
                            .when(!has_site, |button| {
                                button.px(px(pt::SM)).label_lg().child("Open Hugo Project")
                            }),
                    )
                    .when(!minimal, |bar| {
                        bar.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(pt::SM))
                                .rounded(px(radius::FULL))
                                .bg(colors.drawer)
                                .border_1()
                                .border_color(colors.outline_variant)
                                .px(px(pt::MD))
                                .py(px(pt::XS))
                                .child(div().size(px(8.0)).rounded(px(radius::FULL)).bg(if live {
                                    colors.live
                                } else {
                                    colors.on_variant
                                }))
                                .child(
                                    div()
                                        .label_sm()
                                        .text_color(colors.on_surface)
                                        .child(project),
                                )
                                .child(div().label_sm().text_color(colors.on_variant).child("•"))
                                .child(div().label_sm().text_color(colors.on_variant).child(theme)),
                        )
                    })
                    .child(div().label_sm().text_color(colors.on_variant).child(
                        if starting_preview {
                            "Starting preview…".to_string()
                        } else {
                            status
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(if minimal { pt::MD } else { pt::SM }))
                    .child(
                        div()
                            .id("preview-toggle")
                            .role(Role::Button)
                            .aria_label(if starting_preview {
                                "Starting Live Preview"
                            } else {
                                "Open Live Preview"
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(36.0))
                            .rounded(px(radius::FULL))
                            .when(live, |button| button.bg(colors.container))
                            .when(starting_preview, |button| button.opacity(0.5))
                            .cursor_pointer()
                            .hover(|style| style.bg(colors.container))
                            .on_click(cx.listener(Self::toggle_preview))
                            .child(icons::eye(preview_color).w(px(20.)).h(px(20.))),
                    )
                    .child(
                        div()
                            .id("settings-toggle")
                            .role(Role::Button)
                            .aria_label("Toggle post settings")
                            .aria_expanded(drawer_open)
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(36.0))
                            .rounded(px(radius::FULL))
                            .when(drawer_open, |button| button.bg(colors.container))
                            .cursor_pointer()
                            .hover(|style| style.bg(colors.container))
                            .on_click(cx.listener(Self::toggle_drawer))
                            .child(icons::sliders(settings_color).w(px(20.)).h(px(20.))),
                    )
                    .child(
                        div()
                            .id("publish-btn")
                            .role(Role::Button)
                            .aria_label("Publish post")
                            .ml(px(pt::XS))
                            .rounded(px(radius::FULL))
                            .bg(colors.primary)
                            .px(px(pt::LG))
                            .py(px(pt::SM))
                            .label_lg()
                            .text_color(colors.on_primary)
                            .cursor_pointer()
                            .hover(|style| style.opacity(0.9))
                            .on_click(cx.listener(Self::publish))
                            .child("Publish"),
                    ),
            )
    }
}
