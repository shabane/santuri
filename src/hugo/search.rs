//! Search names and UTF-8 text across a Hugo project's source files.

use std::fs::File;
use std::io::{self, Read};
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use walkdir::WalkDir;

use super::{ContentEntryKind, Frontmatter, ResolvedProject};

const RESULT_LIMIT: usize = 150;
const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct TextMatch {
    pub file_line: usize,
    pub body_line: Option<usize>,
    pub excerpt: String,
}

pub(crate) struct SearchHit {
    pub path: PathBuf,
    pub kind: ContentEntryKind,
    pub text: Option<TextMatch>,
}

#[derive(Default)]
pub(crate) struct SearchResults {
    pub hits: Vec<SearchHit>,
    pub limited: bool,
}

impl ResolvedProject {
    pub(crate) fn search(
        &self,
        query: &str,
        open: Option<(&Path, &str)>,
        cancelled: &AtomicBool,
    ) -> SearchResults {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return SearchResults::default();
        }
        let path_query = query.replace(MAIN_SEPARATOR, "/");
        let mut names: [Vec<SearchHit>; 3] = Default::default();
        let mut matches = Vec::new();
        let mut limited = false;
        // A language can place its content outside the site directory.
        let mut roots = vec![self.root.as_path()];
        let mut external: Vec<_> = self
            .content_roots
            .iter()
            .map(|root| root.path.as_path())
            .collect();
        external.sort_unstable_by_key(|path| path.components().count());
        for root in external {
            if !roots.iter().any(|parent| root.starts_with(parent)) {
                roots.push(root);
            }
        }
        for root in roots {
            let entries = WalkDir::new(root)
                .sort_by_file_name()
                .into_iter()
                .filter_entry(|entry| {
                    let path = entry.path();
                    if path == root || !entry.file_type().is_dir() {
                        return true;
                    }
                    let ignored = [".git", "node_modules"]
                        .iter()
                        .any(|name| entry.file_name() == *name);
                    !ignored
                        && !self.generated_dirs.iter().any(|directory| {
                            path == directory
                                && !self
                                    .content_roots
                                    .iter()
                                    .any(|root| root.path.starts_with(path))
                        })
                });
            for entry in entries {
                if cancelled.load(Ordering::Relaxed) {
                    return SearchResults::default();
                }
                let Ok(entry) = entry else { continue };
                let path = entry.path();
                if path == self.root {
                    continue;
                }
                let kind = if entry.file_type().is_dir() {
                    ContentEntryKind::Folder
                } else if entry.file_type().is_file() {
                    ContentEntryKind::File
                } else {
                    continue;
                };
                let name = entry.file_name().to_string_lossy().to_lowercase();
                let shown = path
                    .strip_prefix(&self.root)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .replace(MAIN_SEPARATOR, "/")
                    .to_lowercase();
                let rank = if name == query || shown == path_query {
                    Some(0)
                } else if name.starts_with(&query) || shown.starts_with(&path_query) {
                    Some(1)
                } else if shown.contains(&path_query) {
                    Some(2)
                } else {
                    None
                };
                if let Some(rank) = rank {
                    if names[rank].len() < RESULT_LIMIT {
                        names[rank].push(SearchHit {
                            path: path.into(),
                            kind,
                            text: None,
                        });
                    } else {
                        limited = true;
                    }
                }
                if kind != ContentEntryKind::File {
                    continue;
                }
                if matches.len() >= RESULT_LIMIT {
                    limited = true;
                    continue;
                }
                let disk_text;
                let text = if let Some((_, text)) = open.filter(|(active, _)| *active == path) {
                    text
                } else {
                    let Ok(Some(text)) = read_text(path) else {
                        continue;
                    };
                    disk_text = text;
                    &disk_text
                };
                let mut body_start = None;
                for (line, value) in text.lines().enumerate() {
                    if cancelled.load(Ordering::Relaxed) {
                        return SearchResults::default();
                    }
                    let folded = value.to_lowercase();
                    let Some(start) = folded.find(&query) else {
                        continue;
                    };
                    if matches.len() == RESULT_LIMIT {
                        limited = true;
                        break;
                    }
                    let body_start = body_start.get_or_insert_with(|| {
                        if self.content_root_for(path).is_none()
                            || !path
                                .extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
                        {
                            return None;
                        }
                        let (_, body) = Frontmatter::from_file(text).ok()?;
                        Some(
                            text[..text.len() - body.len()]
                                .bytes()
                                .filter(|&ch| ch == b'\n')
                                .count(),
                        )
                    });
                    matches.push(SearchHit {
                        path: path.into(),
                        kind,
                        text: Some(TextMatch {
                            file_line: line,
                            body_line: body_start.and_then(|start| line.checked_sub(start)),
                            excerpt: excerpt(value, folded[..start].chars().count()),
                        }),
                    });
                }
            }
        }
        let mut names: Vec<_> = names.into_iter().flatten().collect();
        let name_limit = RESULT_LIMIT - matches.len().min(RESULT_LIMIT / 2);
        limited |= names.len() > name_limit;
        names.truncate(name_limit);
        let remaining = RESULT_LIMIT - names.len();
        limited |= matches.len() > remaining;
        names.extend(matches.into_iter().take(remaining));
        SearchResults {
            hits: names,
            limited,
        }
    }
}

pub(crate) fn read_text(path: &Path) -> io::Result<Option<String>> {
    if !path.symlink_metadata()?.is_file() {
        return Err(io::Error::other("The path is no longer a regular file"));
    }
    let file = File::open(path)?;
    if file.metadata()?.len() > MAX_FILE_BYTES as u64 {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FILE_BYTES || bytes.contains(&0) {
        return Ok(None);
    }
    Ok(String::from_utf8(bytes).ok())
}

fn excerpt(line: &str, position: usize) -> String {
    let start = position.saturating_sub(45);
    let mut characters = line.chars().skip(start);
    let snippet = characters.by_ref().take(160).collect::<String>();
    let before = if start > 0 { "…" } else { "" };
    let after = if characters.next().is_some() {
        "…"
    } else {
        ""
    };
    format!("{before}{}{after}", snippet.trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hugo::resolve_project;
    use std::fs;

    #[test]
    fn searches_config_paths_and_post_lines_but_skips_generated_output() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        for folder in [
            "content/راهنما",
            "layouts",
            "docs",
            "static",
            "node_modules",
        ] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        fs::write(
            root.join("hugo.toml"),
            "publishDir = 'docs'\ntitle = 'Santuri'",
        )
        .unwrap();
        fs::write(root.join("layouts/post.html"), "<main>Santuri</main>").unwrap();
        fs::write(root.join("docs/index.html"), "Santuri generated").unwrap();
        fs::write(root.join("node_modules/index.js"), "Santuri dependency").unwrap();
        fs::write(root.join("static/banner.bin"), b"Santuri\0").unwrap();
        let post = root.join("content/راهنما/post.md");
        fs::write(&post, "---\ntitle: Santuri\n---\nخط اول\nSanturi برای Hugo").unwrap();
        let site = resolve_project(&root).unwrap().unwrap();
        let cancelled = AtomicBool::new(false);
        let results = site.search("sANTUri", None, &cancelled);
        assert_eq!(results.hits.len(), 4);
        for path in ["hugo.toml", "layouts/post.html"] {
            assert!(
                results
                    .hits
                    .iter()
                    .any(|hit| { hit.path == root.join(path) && hit.text.is_some() })
            );
        }
        let location = results
            .hits
            .iter()
            .filter(|hit| hit.path == post)
            .filter_map(|hit| hit.text.as_ref())
            .find(|hit| hit.body_line.is_some())
            .unwrap();
        assert_eq!((location.file_line, location.body_line), (4, Some(1)));
        assert_eq!(site.search("راهنما", None, &cancelled).hits.len(), 2);
        let attachment = site.search("banner", None, &cancelled);
        assert_eq!(attachment.hits[0].path, root.join("static/banner.bin"));
    }
}
