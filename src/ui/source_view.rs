use std::{ops::Range, path::PathBuf};

use gpui::{
    App, Context, FocusHandle, Focusable, ListHorizontalSizingBehavior, Render, Role,
    ScrollStrategy, Task, UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px,
    uniform_list,
};

use crate::Root;
use crate::hugo::search::read_text;
use crate::theme::{color::Palette, pt, radius, r#type::TextTokens};

enum Source {
    Loading,
    Text(Vec<String>),
    Error(String),
}

pub(crate) struct SourceView {
    root: WeakEntity<Root>,
    label: String,
    line: Option<usize>,
    source: Source,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _load: Task<()>,
}

impl SourceView {
    pub(crate) fn new(
        root: WeakEntity<Root>,
        path: PathBuf,
        label: String,
        line: Option<usize>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let worker_path = path.clone();
        let worker = cx.background_executor().spawn(async move {
            read_text(&worker_path)
                .map(|text| text.map(|text| text.lines().map(str::to_owned).collect::<Vec<_>>()))
        });
        let load = cx.spawn_in(window, async move |this, cx| {
            let result = worker.await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.source = match result {
                    Ok(Some(lines)) => {
                        if let Some(line) = view.line.filter(|&line| line < lines.len()) {
                            view.scroll.scroll_to_item(line, ScrollStrategy::Center);
                        }
                        Source::Text(lines)
                    }
                    Ok(None) => match url::Url::from_file_path(&path) {
                        Ok(uri) => {
                            cx.open_url(uri.as_str());
                            view.close(window, cx);
                            return;
                        }
                        Err(()) => {
                            Source::Error("The system could not open this file path.".into())
                        }
                    },
                    Err(error) => Source::Error(format!("Could not open {}. {error}", view.label)),
                };
                cx.notify();
            });
        });
        Self {
            root,
            label,
            line,
            source: Source::Loading,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _load: load,
        }
    }

    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let panel = cx.entity_id();
        cx.defer_in(window, move |_, window, cx| {
            let _ = root.update(cx, |root, cx| {
                if root
                    .source_view
                    .as_ref()
                    .is_some_and(|view| view.entity_id() == panel)
                {
                    root.close_source_file(window, cx);
                }
            });
        });
    }
}

impl Focusable for SourceView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SourceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Palette::for_window(window);
        let view = div()
            .id("source-view")
            .debug_selector(|| "source-view".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(pt::MD))
                    .px(px(pt::LG))
                    .py(px(pt::SM))
                    .border_b_1()
                    .border_color(colors.outline_variant)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .mono_sm()
                            .child(self.label.clone()),
                    )
                    .child(
                        div()
                            .label_sm()
                            .text_color(colors.on_variant)
                            .child("Read only"),
                    )
                    .child(
                        div()
                            .id("close-source-view")
                            .debug_selector(|| "close-source-view".into())
                            .role(Role::Button)
                            .rounded(px(radius::SM))
                            .px(px(pt::SM))
                            .py(px(pt::XS))
                            .label_sm()
                            .cursor_pointer()
                            .hover(|style| style.bg(colors.container))
                            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx)))
                            .child("Close"),
                    ),
            );
        match &self.source {
            Source::Loading => view.child(div().p(px(pt::LG)).body_md().child("Opening file…")),
            Source::Error(error) => view.child(div().p(px(pt::LG)).body_md().child(error.clone())),
            Source::Text(lines) => view.child(
                uniform_list(
                    "source-lines",
                    lines.len(),
                    cx.processor(move |this, range: Range<usize>, _, _| {
                        let Source::Text(lines) = &this.source else {
                            return Vec::new();
                        };
                        range
                            .map(|index| {
                                div()
                                    .id(("source-line", index))
                                    .debug_selector(move || {
                                        format!("source-line-{}", index + 1).into()
                                    })
                                    .h(px(24.0))
                                    .px(px(pt::LG))
                                    .flex()
                                    .items_center()
                                    .gap(px(pt::MD))
                                    .mono_sm()
                                    .when(this.line == Some(index), |line| {
                                        line.bg(colors.selection)
                                    })
                                    .child(
                                        div()
                                            .w(px(52.0))
                                            .flex_shrink_0()
                                            .text_right()
                                            .text_color(colors.on_variant)
                                            .child((index + 1).to_string()),
                                    )
                                    .child(div().whitespace_nowrap().child(lines[index].clone()))
                            })
                            .collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                .flex_1()
                .min_h_0()
                .w_full(),
            ),
        }
    }
}
