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
    App, Context, Div, Entity, FontWeight, PathBuilder, Role, canvas, div, point, prelude::*, px,
};

use crate::theme::r#type::TextTokens;
use crate::theme::{color::Palette, font, pt, radius};
use crate::ui::editor::Editor;
use crate::ui::icons;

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
pub fn apply(editor: &Entity<Editor>, tool: Tool, cx: &mut App) {
    editor.update(cx, |editor, cx| match tool {
        Tool::Bold => editor.wrap_selection("**", "**", cx),
        Tool::Italic => editor.wrap_selection("*", "*", cx),
        Tool::Link => editor.wrap_selection("[", "]()", cx),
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
        row = row.child(btn.on_mouse_down(
            gpui::MouseButton::Left,
            move |_: &gpui::MouseDownEvent, _: &mut gpui::Window, cx: &mut App| {
                apply(&editor_c, tool, cx);
            },
        ));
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
