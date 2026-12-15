//! Hugo project discovery, documents, draft creation, and live preview.

use std::path::Path;
use std::process::{Command, Output, Stdio};

pub mod creation;
pub mod document;
pub mod frontmatter;
pub mod project;
pub mod server;

#[allow(unused_imports)]
pub use creation::NewEntryKind;
pub use document::OpenDoc;
#[allow(unused_imports)]
pub use frontmatter::FmFormat;
pub use frontmatter::Frontmatter;
#[allow(unused_imports)]
pub use project::{ContentRoot, ResolvedProject, resolve_project, scan_content_root};
pub use project::{FileEntry, HugoProject, detect_project, scan_content};
#[allow(unused_imports)]
pub use server::{HugoPagePreview, PreviewCheckpoint};
pub use server::{HugoServer, open_browser};

fn development_command(root: &Path) -> Command {
    let mut command = Command::new("hugo");
    command
        .args(["--environment", "development"])
        .env("HUGO_ENVIRONMENT", "development")
        .env("NO_COLOR", "1")
        .current_dir(root)
        .stdin(Stdio::null());
    command
}

fn command_diagnostic(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let errors: Vec<_> = stderr
        .lines()
        .chain(stdout.lines())
        .map(str::trim)
        .filter(|line| line.starts_with("ERROR ") || line.starts_with("Error:"))
        .collect();
    if errors.is_empty() {
        return [stderr.trim(), stdout.trim()]
            .into_iter()
            .find(|stream| !stream.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| output.status.to_string());
    }
    errors.join("\n")
}
