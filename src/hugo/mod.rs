//! Hugo project layer: detection, content tree, front matter, documents.
//!
//! - `project` — walk-up detection of `hugo.toml|yaml|json`, `config.*`; theme
//!   extraction; `content/` scan via `walkdir` (ADR-002).
//! - `frontmatter` — `+++`/`---` splitter + loss-less parse/serialize: unknown
//!   fields are preserved because edits mutate the parsed `Table`/`Mapping`
//!   in place instead of re-rendering a fixed struct.
//! - `document` — an open `.md` file: parsed front matter + title + body.

pub mod document;
pub mod frontmatter;
pub mod project;
pub mod server;

pub use document::OpenDoc;
pub use frontmatter::Frontmatter;
#[allow(unused_imports)]
pub use frontmatter::FmFormat;
pub use project::{FileEntry, HugoProject, detect_project, new_post_path, scan_content};
pub use server::{HugoServer, open_browser};
