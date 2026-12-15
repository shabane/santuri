//! Inline `+` block inserter — Phase 4.
//! Stitch: `docs/pre designed UI/hugo_writing_editor/code.html` lines 263-294:
//! collapsed `w-8 h-8 rounded-full border-dark-outline (+)`; expanded row:
//! close (×) / image / code block / blockquote / divider.

use gpui::{App, Context, Div, Entity, PathPromptOptions, Role, div, prelude::*, px};

use crate::theme::{color::Palette, pt, radius};
use crate::ui::editor::Editor;
use crate::ui::icons;

/// Render the `+` button or the expanded block controls beside the caret.
pub fn render_inserter(
    editor: &Entity<Editor>,
    expanded: bool,
    _cx: &mut Context<Editor>,
    colors: Palette,
) -> Div {
    let circle = |hover_border| {
        div()
            .flex()
            .items_center()
            .justify_center()
            .size(px(32.0))
            .flex_shrink_0()
            .rounded(px(radius::FULL))
            .border_1()
            .border_color(colors.outline)
            .text_color(colors.on_variant)
            .cursor_pointer()
            .hover(|style| style.border_color(hover_border))
    };

    if !expanded {
        let editor = editor.clone();
        return div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(pt::MD))
            .child(
                circle(colors.on_variant)
                    .id("inserter-open")
                    .role(Role::Button)
                    .aria_label("Insert block")
                    .on_click(
                        move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                            editor.update(cx, |editor, cx| editor.set_inserter_open(true, cx));
                        },
                    )
                    .child(icons::plus(colors.on_variant).w(px(18.)).h(px(18.))),
            );
    }

    let editor_c = editor.clone();
    let close = circle(colors.on_variant)
        .id("inserter-close")
        .role(Role::Button)
        .aria_label("Close inserter")
        .child(icons::x(colors.on_variant).w(px(18.)).h(px(18.)))
        .on_click(
            move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                editor_c.update(cx, |editor, cx| editor.set_inserter_open(false, cx));
            },
        );
    let editor_c = editor.clone();
    let image = circle(colors.primary)
        .id("inserter-image")
        .role(Role::Button)
        .aria_label("Insert image")
        .child(icons::image(colors.on_variant).w(px(17.0)).h(px(17.0)))
        .on_click(
            move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                pick_image(&editor_c, cx);
            },
        );
    let editor_c = editor.clone();
    let code = circle(colors.primary)
        .id("inserter-code")
        .role(Role::Button)
        .aria_label("Insert code block")
        .child(icons::code(colors.on_variant).w(px(18.)).h(px(18.)))
        .on_click(
            move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                editor_c.update(cx, |editor, cx| editor.insert_code_block(cx));
            },
        );
    let editor_c = editor.clone();
    let quote = circle(colors.primary)
        .id("inserter-quote")
        .debug_selector(|| "inserter-quote".into())
        .role(Role::Button)
        .aria_label("Insert blockquote")
        .child(icons::quote(colors.on_variant).w(px(18.)).h(px(18.)))
        .on_click(
            move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                editor_c.update(cx, |editor, cx| editor.toggle_prefix("> ", cx));
            },
        );
    let editor_c = editor.clone();
    let more = circle(colors.primary)
        .id("inserter-divider")
        .role(Role::Button)
        .aria_label("Insert divider")
        .child(icons::more(colors.on_variant).w(px(18.)).h(px(18.)))
        .on_click(
            move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                editor_c.update(cx, |editor, cx| editor.insert_divider(cx));
            },
        );
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(pt::SM))
        .child(close)
        .child(image)
        .child(code)
        .child(quote)
        .child(more)
}

/// Bind the picker to the document and insertion position that opened it.
fn pick_image(editor: &Entity<Editor>, cx: &mut App) {
    let Some(insertion) = editor.read(cx).media_insertion() else { return };
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: None,
    });
    let editor = editor.clone();
    cx.spawn(async move |cx| {
        // `prompt_for_paths` resolves to `Result<Option<Vec<PathBuf>>>`
        // inside the oneshot channel; `Err` = dialog unavailable/cancelled.
        if let Ok(Ok(Some(mut paths))) = rx.await
            && let Some(picked) = paths.pop()
        {
            let _ = editor.update(cx, |editor, cx| {
                editor.insert_image_file(picked, insertion, cx);
            });
        }
        Ok::<(), std::convert::Infallible>(())
    })
    .detach_and_log_err(cx);
}
