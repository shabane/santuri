//! Inline `+` block inserter — Phase 4.
//! Stitch: `docs/pre designed UI/hugo_writing_editor/code.html` lines 263-294:
//! collapsed `w-8 h-8 rounded-full border-dark-outline (+)`; expanded row:
//! close (×) / insert image (photo_camera) / code block (`<>`) /
//! divider-or-more (`…`), then the `Write your story…` prompt.
//!
//! Fidelity note: Stitch shows the row inline on the empty line. We render
//! it exactly there (after the empty caret line). Glyphs stand in for the
//! Material Symbols until Phase 6 swaps in `svg()` assets.

use gpui::{App, Context, Div, Entity, PathPromptOptions, Role, div, prelude::*, px};

use crate::theme::{color, pt};
use crate::ui::editor::Editor;
use crate::ui::icons;

/// Render the inserter for the empty caret line. `expanded` toggles between
/// the lone `+` and the `× / img / <> / …` row.
/// TODO(stitch): svg icons for photo_camera / code / more_horiz.
pub fn render_inserter(
    editor: &Entity<Editor>,
    expanded: bool,
    _cx: &mut Context<Editor>,
) -> Div {
    let circle = || {
        div()
            .flex()
            .items_center()
            .justify_center()
            .size(px(32.0))
            .rounded(px(9999.0))
            .border_1()
            .border_color(color::outline())
            .text_color(color::on_variant())
            .cursor_pointer()
    };

    if !expanded {
        let editor = editor.clone();
        return div().flex().flex_row().items_center().gap(px(pt::MD)).child(
            circle()
                .id("inserter-open")
                .role(Role::Button)
                .aria_label("Insert block")
                .on_click(move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                    editor.update(cx, |editor, cx| editor.set_inserter_open(true, cx));
                })
                .child(icons::plus(color::on_variant()).w(px(18.)).h(px(18.))),
        );
    }

    let editor_c = editor.clone();
    let close = circle()
        .id("inserter-close")
        .role(Role::Button)
        .aria_label("Close inserter")
        .child(icons::x(color::on_variant()).w(px(18.)).h(px(18.)))
        .on_click(
            move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                editor_c.update(cx, |editor, cx| editor.set_inserter_open(false, cx));
            },
        );
    let editor_c = editor.clone();
    let image = circle()
        .id("inserter-image")
        .role(Role::Button)
        .aria_label("Insert image")
        .child(icons::image(color::on_variant()).w(px(18.)).h(px(18.)))
        .on_click(
            move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                pick_image(&editor_c, cx);
            },
        );
    let editor_c = editor.clone();
    let code = circle()
        .id("inserter-code")
        .role(Role::Button)
        .aria_label("Insert code block")
        .child(icons::code(color::on_variant()).w(px(18.)).h(px(18.)))
        .on_click(
            move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                editor_c.update(cx, |editor, cx| editor.insert_code_block(cx));
            },
        );
    let editor_c = editor.clone();
    let more = circle()
        .id("inserter-divider")
        .role(Role::Button)
        .aria_label("Insert divider")
        .child(icons::more(color::on_variant()).w(px(18.)).h(px(18.)))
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
        .child(more)
}

/// Native file picker → bundle/`static` copy → `![alt](rel)` (ADR-002).
fn pick_image(editor: &Entity<Editor>, cx: &mut App) {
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
                editor.insert_image_file(picked, cx);
            });
        }
        Ok::<(), std::convert::Infallible>(())
    })
    .detach_and_log_err(cx);
}
