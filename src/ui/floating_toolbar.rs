//! Floating selection toolbar — Phase 4.
//! Stitch: `docs/pre designed UI/hugo_writing_editor/code.html` lines 216-255:
//! `rounded bg-toolbar-surface (#F3F3F3) text-on-toolbar-surface (#1E1E1E)
//!  px-gutter-sm py-gutter-xs shadow-lg`, buttons
//! B / I / link / T(H1) / T(H2) / list / code / quote + caret.
//!
//! The chip renders just above the first selected row (the editor inserts
//! it into the writing column before that row), so it always sits near the
//! selected text instead of docked at the top of the page. It disappears
//! the moment the selection collapses.

use gpui::{
    App, ClickEvent, Context, Div, Entity, FontWeight, KeyDownEvent, MouseDownEvent, PathBuilder,
    Pixels, Point, Role, Window, anchored, canvas, deferred, div, point, prelude::*, px,
};

use crate::theme::r#type::TextTokens;
use crate::theme::{color::Palette, font, pt, radius};
use crate::ui::editor::Editor;
use crate::ui::icons;
use crate::ui::text_field::TextField;

#[derive(Clone, Copy)]
pub enum Tool {
    Bold,
    Italic,
    Link,
    H1,
    H2,
    List,
    Code,
    Quote,
}

/// (tool, text-glyph or None for svg-icon, accessible label)
const TOOLS: &[(Tool, Option<&str>, &str)] = &[
    (Tool::Bold, Some("B"), "Bold"),
    (Tool::Italic, Some("I"), "Italic"),
    (Tool::Link, None, "Add link"),
    (Tool::H1, Some("T"), "Heading 1"),
    (Tool::H2, Some("T"), "Heading 2"),
    (Tool::List, None, "Bullet list"),
    (Tool::Code, None, "Inline code"),
    (Tool::Quote, None, "Blockquote"),
];

fn tool_icon(tool: Tool, colors: Palette) -> gpui::Svg {
    match tool {
        Tool::Link => icons::link(colors.on_toolbar),
        Tool::List => icons::list(colors.on_toolbar),
        Tool::Code => icons::code(colors.on_toolbar),
        Tool::Quote => icons::quote(colors.on_toolbar),
        _ => icons::more(colors.on_toolbar),
    }
}

/// Apply a toolbar action to the editor's selection (or caret).
fn apply(
    editor: &Entity<Editor>,
    tool: Tool,
    event: &MouseDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    editor.update(cx, |editor, cx| match tool {
        Tool::Bold => editor.wrap_selection("**", "**", cx),
        Tool::Italic => editor.wrap_selection("*", "*", cx),
        Tool::Link => {
            editor.prompt_for_link(event.position, window, cx);
            cx.stop_propagation();
        }
        Tool::Code => editor.wrap_selection("`", "`", cx),
        Tool::H1 => editor.toggle_prefix("# ", cx),
        Tool::H2 => editor.toggle_prefix("## ", cx),
        Tool::List => editor.toggle_prefix("- ", cx),
        Tool::Quote => editor.toggle_prefix("> ", cx),
    });
}

/// The chip. Caller (Editor) decides visibility via `has_selection()`.
pub fn render_toolbar(editor: &Entity<Editor>, _cx: &mut Context<Editor>, colors: Palette) -> Div {
    let mut row = div()
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .self_start()
        .gap(px(pt::XS))
        .rounded(px(radius::DEFAULT))
        .bg(colors.toolbar)
        .shadow_lg()
        .px(px(pt::SM))
        .py(px(pt::XS));
    for (i, (tool, glyph, label)) in TOOLS.iter().enumerate() {
        let editor = editor.clone();
        let tool = *tool;
        // Divider between link and H1, mirroring Stitch's `w-px` rule.
        if matches!(tool, Tool::H1) {
            row = row.child(
                div()
                    .w(px(1.0))
                    .h(px(16.0))
                    .mx(px(2.0))
                    .bg(colors.on_toolbar)
                    .opacity(0.2),
            );
        }
        let mut btn = div()
            .id(("tool", i))
            .debug_selector(move || format!("tool-{i}").into())
            .role(Role::Button)
            .aria_label(*label)
            .flex()
            .items_center()
            .justify_center()
            .size(px(28.0))
            .rounded(px(radius::SM))
            .text_color(colors.on_toolbar)
            .cursor_pointer()
            .hover(|s| s.bg(colors.toolbar_hover));
        btn = match tool {
            Tool::Bold => btn.label_lg(),
            Tool::Italic => btn
                .font_family(font::BODY)
                .text_size(px(16.0))
                .line_height(px(24.0))
                .font_weight(FontWeight::NORMAL)
                .italic(),
            Tool::H1 => btn.title_md(),
            Tool::H2 => btn.label_sm(),
            _ => btn,
        };
        btn = match glyph {
            Some(glyph) => btn.child(*glyph),
            None => btn.child(tool_icon(tool, colors).w(px(18.0)).h(px(18.0))),
        };
        let editor_c = editor.clone();
        // Mouse *down*, not click: the chip is removed as soon as the edit
        // applies (selection collapses/format changes), and a re-render
        // between down and up would swallow an `on_click`.
        row = row.child(
            btn.on_mouse_down(gpui::MouseButton::Left, move |event, window, cx| {
                apply(&editor_c, tool, event, window, cx);
            }),
        );
    }
    row.child(
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(-4.0))
            .flex()
            .justify_center()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let mut caret = PathBuilder::fill();
                        caret.move_to(bounds.origin);
                        caret.line_to(point(bounds.right(), bounds.top()));
                        caret.line_to(point(bounds.center().x, bounds.bottom()));
                        caret.close();
                        if let Ok(path) = caret.build() {
                            window.paint_path(path, colors.toolbar);
                        }
                    },
                )
                .w(px(8.0))
                .h(px(4.0)),
            ),
    )
}

pub(super) fn render_link_prompt(
    position: Point<Pixels>,
    input: &Entity<TextField>,
    error: Option<&'static str>,
    window: &Window,
    cx: &mut Context<Editor>,
    colors: Palette,
) -> impl IntoElement {
    let button = |id: &'static str, text: &'static str| {
        div()
            .id(id)
            .role(Role::Button)
            .rounded(px(radius::SM))
            .px(px(pt::MD))
            .py(px(pt::XS))
            .label_lg()
            .cursor_pointer()
            .child(text)
    };
    let width = (window.viewport_size().width - px(16.0)).clamp(px(1.0), px(340.0));
    let panel = div()
        .id("link-url-popover")
        .debug_selector(|| "link-url-popover".into())
        .occlude()
        .w(width)
        .flex()
        .flex_col()
        .gap(px(pt::SM))
        .rounded(px(radius::DEFAULT))
        .border_1()
        .border_color(colors.outline_variant)
        .bg(colors.drawer)
        .shadow_lg()
        .p(px(pt::MD))
        .text_color(colors.on_surface)
        .on_mouse_down_out(cx.listener(|editor, _: &MouseDownEvent, window, cx| {
            editor.close_link_prompt(window, cx);
        }))
        .on_key_down(cx.listener(|editor, event: &KeyDownEvent, window, cx| {
            match event.keystroke.key.as_str() {
                "enter" => editor.confirm_link(window, cx),
                "escape" => editor.close_link_prompt(window, cx),
                _ => return,
            }
            window.prevent_default();
            cx.stop_propagation();
        }))
        .child(div().title_md().child("Link URL"))
        .child(input.clone())
        .children(error.map(|message| {
            div()
                .id("link-error")
                .role(Role::Alert)
                .label_sm()
                .child(message)
        }))
        .child(
            div()
                .flex()
                .justify_end()
                .gap(px(pt::SM))
                .child(
                    button("cancel-link", "Cancel")
                        .text_color(colors.on_variant)
                        .hover(|style| style.bg(colors.container))
                        .on_click(cx.listener(|editor, _: &ClickEvent, window, cx| {
                            editor.close_link_prompt(window, cx);
                        })),
                )
                .child(
                    button("apply-link", "Apply")
                        .debug_selector(|| "apply-link".into())
                        .bg(colors.primary)
                        .text_color(colors.on_primary)
                        .on_click(cx.listener(|editor, _: &ClickEvent, window, cx| {
                            editor.confirm_link(window, cx);
                        })),
                ),
        );
    deferred(
        anchored()
            .position(point(position.x, position.y + px(pt::SM)))
            .snap_to_window_with_margin(px(pt::SM))
            .child(panel),
    )
    .with_priority(2)
}
