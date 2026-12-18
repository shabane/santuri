use std::path::Path;

use gpui::{
    Context, Div, IntoElement, Render, Role, ScrollHandle, SharedString, Stateful, Window, div,
    prelude::*, px,
};

use crate::Root;
use crate::theme::{color::Palette, pt, radius, r#type::TextTokens};
use crate::ui::icons;

pub(crate) struct Tab<'a> {
    pub path: &'a Path,
    pub tooltip_path: &'a Path,
    pub active: bool,
}

pub(crate) fn render_tabs(
    tabs: &[Tab<'_>],
    scroll: &ScrollHandle,
    cx: &mut Context<Root>,
    colors: Palette,
) -> Stateful<Div> {
    div()
        .id("file-tabs")
        .debug_selector(|| "file-tabs".into())
        .role(Role::TabList)
        .aria_label("Open files")
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .overflow_x_scroll()
        .track_scroll(scroll)
        .border_b_1()
        .border_color(colors.outline_variant)
        .gap(px(pt::XS))
        .px(px(pt::XL))
        .py(px(pt::XS))
        .children(tabs.iter().map(|tab| {
            let filename = tab
                .path
                .file_name()
                .unwrap_or(tab.path.as_os_str())
                .to_string_lossy()
                .into_owned();
            let tab_selector = format!("file-tab:{filename}");
            let close_selector = format!("close-file-tab:{filename}");
            let label = match filename.as_str() {
                "index.md" | "_index.md" => tab
                    .path
                    .parent()
                    .and_then(Path::file_name)
                    .map(|folder| format!("{}/{filename}", folder.to_string_lossy()))
                    .unwrap_or(filename),
                _ => filename,
            };
            let tooltip_path: SharedString = tab.tooltip_path.display().to_string().into();
            let close_label = format!("Close {tooltip_path}");
            let focus_path = tab.path.to_path_buf();
            let close_path = tab.path.to_path_buf();

            div()
                .id(tab.path.display().to_string())
                .flex()
                .items_center()
                .flex_shrink_0()
                .max_w(px(248.0))
                .h(px(32.0))
                .pr(px(pt::XS))
                .rounded(px(radius::SM))
                .border_1()
                .border_color(colors.surface)
                .text_color(colors.on_variant)
                .hover(|style| style.bg(colors.drawer))
                .when(tab.active, |tab| {
                    tab.bg(colors.container)
                        .border_color(colors.primary)
                        .text_color(colors.on_surface)
                })
                .child(
                    div()
                        .id("activate")
                        .debug_selector(move || tab_selector.clone().into())
                        .role(Role::Tab)
                        .aria_label(tooltip_path.clone())
                        .aria_selected(tab.active)
                        .tab_stop(true)
                        .h_full()
                        .min_w_0()
                        .px(px(pt::SM))
                        .flex()
                        .items_center()
                        .rounded(px(radius::SM))
                        .label_sm()
                        .cursor_pointer()
                        .focus_visible(|style| style.bg(colors.container_high))
                        .tooltip(move |_, cx| {
                            cx.new(|_| TabPathTooltip(tooltip_path.clone())).into()
                        })
                        .on_click(cx.listener(move |root, _, window, cx| {
                            root.activate_tab(focus_path.clone(), window, cx);
                        }))
                        .child(div().truncate().child(label)),
                )
                .child(
                    div()
                        .id("close")
                        .debug_selector(move || close_selector.clone().into())
                        .role(Role::Button)
                        .aria_label(close_label)
                        .tab_stop(true)
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .size(px(24.0))
                        .rounded(px(radius::SM))
                        .cursor_pointer()
                        .hover(|style| style.bg(colors.container_high))
                        .focus_visible(|style| style.bg(colors.container_high))
                        .on_click(cx.listener(move |root, _, window, cx| {
                            root.close_tab(close_path.clone(), window, cx);
                        }))
                        .child(icons::x(colors.on_variant).size(px(14.0))),
                )
        }))
}

struct TabPathTooltip(SharedString);

impl Render for TabPathTooltip {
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
