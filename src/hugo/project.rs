//! Hugo project detection + `content/` tree scan (ADR-002).
//!
//! Detection walks up from the start dir looking for
//! `hugo.toml|yaml|yml|json` or `config.toml|yaml|yml|json` next to a
//! `content/` directory. The theme name is read from the config (`theme`
//! key); when it cannot be determined we report `"Default"`.

use std::io;
use std::path::{Component, Path, PathBuf};

/// A detected Hugo site.
#[derive(Clone, Debug)]
pub struct HugoProject {
    pub root: PathBuf,
    pub theme: String,
    pub content_dir: PathBuf,
}

const CONFIG_FILES: &[&str] = &[
    "hugo.toml",
    "hugo.yaml",
    "hugo.yml",
    "hugo.json",
    "config.toml",
    "config.yaml",
    "config.yml",
    "config.json",
];

/// Walk up from `start` (file or dir) and return the first Hugo project.
pub fn detect_project(start: &Path) -> Option<HugoProject> {
    let mut dir = if start.is_file() {
        start.parent()?.to_path_buf()
    } else {
        start.to_path_buf()
    };
    loop {
        for name in CONFIG_FILES {
            let cfg = dir.join(name);
            if cfg.is_file() && dir.join("content").is_dir() {
                let text = std::fs::read_to_string(&cfg).unwrap_or_default();
                let theme = extract_theme(&cfg, &text);
                return Some(HugoProject {
                    root: dir.clone(),
                    theme,
                    content_dir: dir.join("content"),
                });
            }
        }
        if !dir.pop() {
            return None;
        }
    }
}

fn extract_theme(config_path: &Path, text: &str) -> String {
    let ext = config_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let structured = match ext {
        "toml" => text
            .parse::<toml::Table>()
            .ok()
            .and_then(|t| t.get("theme").and_then(|v| v.as_str()).map(str::to_owned)),
        "yaml" | "yml" | "json" => serde_yaml::from_str::<serde_yaml::Value>(text)
            .ok()
            .and_then(|v| v.get("theme").and_then(|t| t.as_str()).map(str::to_owned)),
        _ => None,
    };
    structured
        .or_else(|| scan_theme_line(text))
        .unwrap_or_else(|| "Default".to_string())
}

/// Last-resort line scan for `theme = "x"` / `theme: x`.
fn scan_theme_line(text: &str) -> Option<String> {
    for line in text.lines() {
        let t = line.trim();
        for prefix in ["theme =", "theme:"] {
            if let Some(rest) = t.strip_prefix(prefix) {
                let v = rest
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'')
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim_matches(|c| c == '"' || c == '\'');
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

/// One markdown file under `content/`.
#[derive(Clone, Debug)]
pub struct FileEntry {
    pub path: PathBuf,
    /// Path relative to `content/`, e.g. `posts/my-post.md`.
    pub rel: PathBuf,
    /// Display title: front-matter `title` or the file stem.
    pub title: String,
    pub draft: bool,
}

/// List Markdown files and directories under the project's content root.
/// Draft status comes from front matter (`draft = true`); files that fail
/// to parse are listed as non-draft with the file stem as title.
pub fn scan_content(project: &HugoProject) -> (Vec<FileEntry>, Vec<PathBuf>) {
    let mut files = Vec::new();
    let mut folders = Vec::new();
    for entry in walkdir::WalkDir::new(&project.content_dir)
        .min_depth(1)
        .sort_by_file_name()
        .into_iter()
        .filter_map(Result::ok)
    {
        let kind = entry.file_type();
        let path = entry.into_path();
        let Ok(rel) = path.strip_prefix(&project.content_dir) else {
            continue;
        };
        let rel = rel.to_path_buf();
        if kind.is_dir() {
            folders.push(rel);
        } else if kind.is_file() && path.extension().and_then(|s| s.to_str()) == Some("md") {
            let (title, draft) = read_title_and_draft(&path);
            files.push(FileEntry {
                path,
                rel,
                title,
                draft,
            });
        }
    }
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    (files, folders)
}

fn read_title_and_draft(path: &Path) -> (String, bool) {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Untitled".to_string());
    let Ok(text) = std::fs::read_to_string(path) else {
        return (stem, false);
    };
    let (format, raw, _) = super::frontmatter::split_raw(&text);
    let Some(format) = format else {
        return (stem, false);
    };
    let Ok(fm) = super::frontmatter::Frontmatter::parse(format, raw) else {
        return (stem, false);
    };
    let title = fm.get_str("title").unwrap_or_else(|| stem.clone());
    let draft = fm.get_bool("draft").unwrap_or(false);
    (title, draft)
}

impl HugoProject {
    pub fn path_for_new_entry(&self, folder: &Path, name: &str) -> io::Result<PathBuf> {
        let mut parts = Path::new(name).components();
        if !matches!(parts.next(), Some(Component::Normal(_)))
            || parts.next().is_some()
            || name.contains(['/', '\\'])
            || name.chars().any(char::is_control)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Enter a single file or folder name.",
            ));
        }
        let directory = self.content_dir.join(folder);
        let destination = directory.canonicalize()?;
        if !destination.starts_with(self.content_dir.canonicalize()?) || !destination.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Choose a folder inside the content directory.",
            ));
        }
        Ok(directory.join(name))
    }
}
