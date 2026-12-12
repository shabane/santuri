//! An open markdown document: parsed front matter + title + body.
//!
//! Title edits flow back into front matter (`title = …`) on save; body is
//! the markdown after the front-matter block. Unknown front-matter fields
//! are preserved by [`Frontmatter`].

use std::path::{Path, PathBuf};

use super::frontmatter::{FmFormat, Frontmatter, split_raw};

/// A `.md` file loaded for editing.
#[derive(Clone, Debug)]
pub struct OpenDoc {
    pub path: PathBuf,
    pub fm: Frontmatter,
    #[allow(dead_code)]
    pub has_fm: bool,
    pub title: String,
    pub body: String,
}

impl OpenDoc {
    /// Load and split a file. Missing front matter yields TOML-format
    /// front matter that is only written on save.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let (format, raw, body) = split_raw(&text);
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "Untitled".to_string());
        match format {
            Some(format) => {
                let fm = Frontmatter::parse(format, raw);
                let title = fm.get_str("title").unwrap_or_else(|| stem.clone());
                Ok(OpenDoc {
                    path: path.to_path_buf(),
                    fm,
                    has_fm: true,
                    title,
                    body: body.to_string(),
                })
            }
            None => Ok(OpenDoc {
                path: path.to_path_buf(),
                fm: Frontmatter::empty_toml(),
                has_fm: false,
                title: stem,
                body: text,
            }),
        }
    }

    /// Blank document for "+ New Post". Prefers `archetypes/default.md`
    /// front matter when the site provides one (ADR-002).
    pub fn blank(path: &Path, site_root: &Path, title: &str) -> Self {
        let mut fm = archetype_fm(site_root).unwrap_or_else(Frontmatter::empty_toml);
        fm.set_str("title", title);
        fm.set_bool("draft", true);
        OpenDoc {
            path: path.to_path_buf(),
            fm,
            has_fm: true,
            title: title.to_string(),
            body: String::new(),
        }
    }

    /// Full file text: front matter block + body.
    pub fn serialize(&self) -> String {
        let mut fm = self.fm.clone();
        fm.set_str("title", &self.title);
        format!("{}{}", fm.serialize(), self.body)
    }

    pub fn save(&self) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&self.path, self.serialize())
    }

    #[allow(dead_code)]
    pub fn format(&self) -> FmFormat {
        self.fm.format
    }
}

/// Read `archetypes/default.md` front matter as the new-post template.
fn archetype_fm(site_root: &Path) -> Option<Frontmatter> {
    let text = std::fs::read_to_string(site_root.join("archetypes/default.md")).ok()?;
    let (format, raw, _) = split_raw(&text);
    Some(Frontmatter::parse(format?, raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simulates exactly what Publish does (minus UI dispatch):
    /// load → `draft = false` → save → reload and verify.
    #[test]
    fn publish_round_trip() {
        let dir = std::env::temp_dir().join("santuri-publish-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("post.md");
        std::fs::write(
            &path,
            "+++\ntitle = \"T\"\ndate = \"2026-01-01\"\ndraft = true\n+++\nBody\n",
        )
        .unwrap();

        let mut doc = OpenDoc::load(&path).unwrap();
        assert_eq!(doc.fm.get_bool("draft"), Some(true));
        doc.fm.set_bool("draft", false);
        doc.save().unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("draft = false"), "{text}");
        assert!(!text.contains("draft = true"), "{text}");
        // Order preserved (BTreeMap would reshuffle without preserve_order).
        assert!(text.find("title").unwrap() < text.find("date").unwrap(), "{text}");

        let reloaded = OpenDoc::load(&path).unwrap();
        assert_eq!(reloaded.fm.get_bool("draft"), Some(false));
        assert_eq!(reloaded.body, "Body\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
