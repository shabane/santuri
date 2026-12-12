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

use gpui::{App, Context, Div, Entity, Role, div, prelude::*, px};

use crate::theme::{color, pt, r#type, radius};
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
    (Tool::H2, Some("t"), "Heading 2"),
    (Tool::List, None, "Bullet list"),
    (Tool::Code, None, "Inline code"),
    (Tool::Quote, None, "Blockquote"),
];

fn tool_icon(tool: Tool) -> gpui::Svg {
    match tool {
        Tool::Link => icons::link(color::on_toolbar()),
        Tool::List => icons::list(color::on_toolbar()),
        Tool::Code => icons::code(color::on_toolbar()),
        Tool::Quote => icons::quote(color::on_toolbar()),
        _ => icons::more(color::on_toolbar()),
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
/// TODO(stitch): replace text glyphs with `svg()` icons + restore the caret.
pub fn render_toolbar(editor: &Entity<Editor>, _cx: &mut Context<Editor>) -> Div {
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .self_start()
        .gap(px(pt::XS))
        .rounded(px(radius::DEFAULT))
        .bg(color::toolbar())
        .px(px(pt::SM))
        .py(px(pt::XS));
    for (i, (tool, glyph, label)) in TOOLS.iter().enumerate() {
        let editor = editor.clone();
        let tool = *tool;
        let big = matches!(tool, Tool::Bold | Tool::H1);
        // Divider between link and H1, mirroring Stitch's `w-px` rule.
        if matches!(tool, Tool::H1) {
            row = row.child(
                div()
                    .w(px(1.0))
                    .h(px(16.0))
                    .bg(color::on_toolbar())
                    .opacity(0.2),
            );
        }
        let mut btn = div()
            .id(("tool", i))
            .role(Role::Button)
            .aria_label(*label)
            .flex()
            .items_center()
            .justify_center()
            .size(px(28.0))
            .rounded(px(radius::SM))
            .text_color(color::on_toolbar())
            .cursor_pointer()
            .hover(|s| s.bg(color::container()));
        // Stitch mixes letters (B / I / T / t) with glyph icons.
        btn = match glyph {
            Some(g) => btn
                .text_size(px(if big {
                    r#type::LABEL_SIZE
                } else {
                    r#type::LABEL_SM
                }))
                .child(g.to_string()),
            None => btn.child(tool_icon(tool).w(px(16.)).h(px(16.))),
        };
        let editor_c = editor.clone();
        row = row.child(btn.on_click(
            move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut App| {
                apply(&editor_c, tool, cx);
            },
        ));
    }
    row
}
