//! UI components — Phase 1 shell.
//! Stitch source: `docs/pre designed UI/hugo_editor_with_content_tree/code.html`
//! (header) + `hugo_writing_editor/code.html` (canvas).

pub mod bidi;
pub mod editor;
pub mod floating_toolbar;
pub mod icons;
pub mod inline_inserter;
pub(crate) mod italic;
pub mod markdown;
mod media;
pub mod notice;
pub(crate) mod prompt;
pub(crate) mod quick_open;
pub mod settings_drawer;
pub mod sidebar;
pub(crate) mod source_view;
pub(crate) mod tabs;
pub mod text_field;
pub mod top_bar;
