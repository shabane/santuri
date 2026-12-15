//! Open Markdown documents and atomic saves with external-change detection.

use std::fs::{self, Metadata};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::frontmatter::{FmFormat, Frontmatter};

/// A `.md` file loaded for editing.
#[derive(Clone, Debug)]
pub struct OpenDoc {
    pub path: PathBuf,
    pub fm: Frontmatter,
    pub title: String,
    pub body: String,
    pub(crate) disk: DiskSnapshot,
}

/// Bytes and destination from the last successful load or save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DiskSnapshot {
    Missing,
    Present {
        destination: PathBuf,
        text: Arc<str>,
    },
}

#[derive(Debug)]
pub(crate) struct DiskConflict(&'static str);

impl std::fmt::Display for DiskConflict {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for DiskConflict {}

fn conflict(message: &'static str) -> io::Error {
    io::Error::other(DiskConflict(message))
}

impl OpenDoc {
    pub fn load(path: &Path) -> io::Result<Self> {
        let destination = resolve_destination(path)?;
        regular_file(&destination)?;
        let text = fs::read_to_string(&destination)?;
        let (fm, body) = Frontmatter::from_file(&text)?;
        let title = Self::display_title(path, &fm);
        Ok(OpenDoc {
            path: path.to_path_buf(),
            fm,
            title,
            body: body.to_string(),
            disk: DiskSnapshot::Present {
                destination,
                text: text.into(),
            },
        })
    }

    pub(crate) fn display_title(path: &Path, fm: &Frontmatter) -> String {
        fm.get_str("title").unwrap_or_else(|| {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Untitled".to_string())
        })
    }

    /// Draft for a newly created Markdown file. Prefers `archetypes/default.md`
    /// front matter when the site provides one (ADR-002).
    pub fn blank(path: &Path, site_root: &Path, title: &str) -> io::Result<Self> {
        let mut fm = archetype_fm(site_root).unwrap_or_else(Frontmatter::empty_toml);
        fm.set_str("title", title)?;
        fm.set_bool("draft", true)?;
        Ok(OpenDoc {
            path: path.to_path_buf(),
            fm,
            title: title.to_string(),
            body: String::new(),
            disk: DiskSnapshot::Missing,
        })
    }

    pub fn serialize(&self) -> io::Result<String> {
        let mut fm = self.fm.clone();
        // A filename fallback shown in the title field is not a metadata edit.
        if self.title != Self::display_title(&self.path, &fm) {
            fm.set_str("title", &self.title)?;
        }
        let mut text = fm.serialize();
        if !self.body.is_empty() && !text.is_empty() && !text.ends_with('\n') {
            if text.contains("\r\n") {
                text.push('\r');
            }
            text.push('\n');
        }
        text.push_str(&self.body);
        Ok(text)
    }

    pub fn save_copy(&self, path: &Path) -> io::Result<()> {
        Self::write(path, &DiskSnapshot::Missing, self.serialize()?).map(|_| ())
    }

    pub fn save(&mut self) -> io::Result<()> {
        if self.disk == DiskSnapshot::Missing {
            fs::create_dir_all(parent_directory(&self.path))?;
        }
        self.disk = Self::write(&self.path, &self.disk, self.serialize()?)?;
        Ok(())
    }

    fn write(path: &Path, disk: &DiskSnapshot, text: String) -> io::Result<DiskSnapshot> {
        let destination = resolve_destination(path).map_err(|error| existing_error(disk, error))?;
        let mut builder = tempfile::Builder::new();
        builder.prefix(".santuri-");
        let permissions = match disk {
            DiskSnapshot::Missing => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    builder.permissions(fs::Permissions::from_mode(0o666));
                }
                None
            }
            DiskSnapshot::Present {
                destination: original,
                ..
            } => {
                if original != &destination {
                    return Err(conflict("The file's directory changed on disk"));
                }
                Some(
                    regular_file(&destination)
                        .map_err(|error| existing_error(disk, error))?
                        .permissions(),
                )
            }
        };

        let mut pending = builder.tempfile_in(parent_directory(&destination))?;
        pending.write_all(text.as_bytes())?;
        if let Some(permissions) = &permissions {
            pending.as_file().set_permissions(permissions.clone())?;
        }
        pending.as_file().sync_all()?;

        if resolve_destination(path).map_err(|error| existing_error(disk, error))? != destination {
            return Err(conflict("The file's directory changed on disk"));
        }
        match disk {
            DiskSnapshot::Missing => {
                pending
                    .persist_noclobber(&destination)
                    .map_err(|err| err.error)?;
            }
            DiskSnapshot::Present { text: expected, .. } => {
                // Check as close to replacement as possible. An unrelated writer can
                // still race between this check and the filesystem's atomic rename.
                let check_error = |error| existing_error(disk, error);
                regular_file(&destination).map_err(check_error)?;
                let current = fs::read(&destination).map_err(check_error)?;
                let current_permissions = regular_file(&destination)
                    .map_err(check_error)?
                    .permissions();
                if current != expected.as_bytes() || Some(current_permissions) != permissions {
                    return Err(conflict(
                        "The file changed on disk since it was opened or last saved",
                    ));
                }
                pending.persist(&destination).map_err(|err| err.error)?;
            }
        }
        Ok(DiskSnapshot::Present {
            destination,
            text: text.into(),
        })
    }

    #[allow(dead_code)]
    pub fn format(&self) -> FmFormat {
        self.fm.format
    }
}

fn existing_error(disk: &DiskSnapshot, error: io::Error) -> io::Error {
    if matches!(disk, DiskSnapshot::Present { .. }) && error.kind() == io::ErrorKind::NotFound {
        conflict("The file was removed or moved on disk")
    } else {
        error
    }
}

fn parent_directory(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn resolve_destination(path: &Path) -> io::Result<PathBuf> {
    let file_name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "The document path needs a file name",
        )
    })?;
    Ok(fs::canonicalize(parent_directory(path))?.join(file_name))
}

fn regular_file(path: &Path) -> io::Result<Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_file() {
        Ok(metadata)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The document must be a regular file",
        ))
    }
}

/// Read `archetypes/default.md` front matter as the new-post template.
fn archetype_fm(site_root: &Path) -> Option<Frontmatter> {
    let text = std::fs::read_to_string(site_root.join("archetypes/default.md")).ok()?;
    let (fm, _) = Frontmatter::from_file(&text).ok()?;
    fm.has_header().then_some(fm)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_invalid_delimited_front_matter() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("post.md");
        for text in [
            "+++\ntitle = [\n+++\nBody\n",
            "---\ntitle: [\n---\nBody\n",
            "---\n- title\n---\nBody\n",
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(OpenDoc::load(&path).is_err(), "opened {text:?}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn refuses_to_overwrite_an_external_edit_after_saving() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("post.md");
        std::fs::write(&path, "Original").unwrap();
        let mut doc = OpenDoc::load(&path).unwrap();
        doc.body = "First save".into();
        doc.save().unwrap();
        doc.body = "Second save".into();
        doc.save().unwrap();

        let external = b"External edit\xff";
        std::fs::write(&path, external).unwrap();
        doc.body = "Unsaved".into();
        assert!(doc.save().is_err());
        assert_eq!(std::fs::read(&path).unwrap(), external);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn refuses_to_recreate_a_deleted_post() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("post.md");
        std::fs::write(&path, "Original").unwrap();
        let mut doc = OpenDoc::load(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        doc.body = "Unsaved".into();
        assert!(doc.save().is_err());
        assert!(!path.exists());
    }

    #[test]
    fn new_post_does_not_replace_a_file_created_after_choosing_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("post.md");
        let mut doc = OpenDoc::blank(&path, dir.path(), "Untitled").unwrap();
        std::fs::write(&path, "Already here").unwrap();
        assert!(doc.save().is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Already here");
    }

    #[cfg(unix)]
    #[test]
    fn replacement_preserves_permissions_and_open_handles_see_old_bytes() {
        use std::io::Read;
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("post.md");
        std::fs::write(&path, "Original").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let mut original = std::fs::File::open(&path).unwrap();
        let mut doc = OpenDoc::load(&path).unwrap();
        doc.body = "Edited".into();
        doc.save().unwrap();

        let mut original_text = String::new();
        original.read_to_string(&mut original_text).unwrap();
        assert_eq!(original_text, "Original");
        assert_eq!(OpenDoc::load(&path).unwrap().body, "Edited");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640,
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_to_follow_or_replace_a_symbolic_link() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("post.md");
        let target = dir.path().join("other.md");
        std::fs::write(&path, "Original").unwrap();
        std::fs::write(&target, "Original").unwrap();
        let mut doc = OpenDoc::load(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(OpenDoc::load(&path).is_err());
        doc.body = "Unsaved".into();
        assert!(doc.save().is_err());
        assert!(std::fs::symlink_metadata(&path).unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "Original");
    }

    #[test]
    fn body_saves_preserve_exact_headers_and_headerless_documents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("post.md");
        for header in [
            "---\r\n# heading\r\ncustom: 'a' # comment\r\n---\r\n",
            "+++\ncustom = 'b' # comment\n+++\n",
            "",
        ] {
            fs::write(&path, format!("{header}Before")).unwrap();
            let mut doc = OpenDoc::load(&path).unwrap();
            assert_eq!(doc.title, "post");
            doc.body = "After".into();
            doc.save().unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), format!("{header}After"));
        }
        let mut doc = OpenDoc::load(&path).unwrap();
        doc.title = "A title".into();
        doc.save().unwrap();
        assert_eq!(
            OpenDoc::load(&path).unwrap().fm.get_str("title").as_deref(),
            Some("A title")
        );
    }

    #[test]
    fn recovery_copy_refuses_an_existing_destination_and_keeps_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("post.md");
        let copy = dir.path().join("copy.md");
        fs::write(&original, "---\ntitle: 'Original' # keep\n---\nBody").unwrap();
        fs::write(&copy, "Already here").unwrap();
        let mut doc = OpenDoc::load(&original).unwrap();
        doc.body = "Edited".into();
        fs::write(&original, "External edit").unwrap();
        assert_eq!(
            doc.save_copy(&copy).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read_to_string(&copy).unwrap(), "Already here");
        fs::remove_file(&copy).unwrap();
        doc.save_copy(&copy).unwrap();
        assert_eq!(
            fs::read_to_string(&copy).unwrap(),
            "---\ntitle: 'Original' # keep\n---\nEdited"
        );
        assert_eq!(fs::read_to_string(&original).unwrap(), "External edit");
    }

    #[test]
    fn draft_status_round_trip() {
        let dir = std::env::temp_dir().join("santuri-draft-test");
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
        doc.fm.set_bool("draft", false).unwrap();
        doc.save().unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("draft = false"), "{text}");
        assert!(!text.contains("draft = true"), "{text}");
        // Order preserved (BTreeMap would reshuffle without preserve_order).
        assert!(
            text.find("title").unwrap() < text.find("date").unwrap(),
            "{text}"
        );

        let reloaded = OpenDoc::load(&path).unwrap();
        assert_eq!(reloaded.fm.get_bool("draft"), Some(false));
        assert_eq!(reloaded.body, "Body\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
