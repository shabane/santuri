//! Create Hugo drafts from archetypes or a local static template.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Output;

use super::frontmatter::{Frontmatter, split_raw};
use super::project::{ResolvedProject, path_for_entry};
use super::{OpenDoc, command_diagnostic, development_command};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewEntryKind {
    File,
    Folder,
    Bundle,
}

impl ResolvedProject {
    /// Resolve the path displayed before creating a file, folder, or bundle entry.
    pub fn new_entry_path(
        &self,
        root: &Path,
        folder: &Path,
        name: &str,
        kind: NewEntryKind,
    ) -> io::Result<PathBuf> {
        if !self.content_roots.iter().any(|entry| entry.path == root) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Choose one of this project's content directories.",
            ));
        }
        let name = name.trim();
        let mut path = path_for_entry(root, folder, name)?;
        match kind {
            NewEntryKind::Folder => {}
            NewEntryKind::File => {
                if path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
                {
                    path.set_extension("md");
                } else {
                    path.set_file_name(format!("{name}.md"));
                }
            }
            NewEntryKind::Bundle => path.push("index.md"),
        }
        Ok(path)
    }

    /// Create an entry after the caller has flushed the current editor. Run off-thread.
    pub fn create_entry(
        &self,
        root: &Path,
        folder: &Path,
        name: &str,
        kind: NewEntryKind,
    ) -> Result<Option<OpenDoc>, String> {
        self.create_entry_with(root, folder, name, kind, generate_hugo)
    }

    fn create_entry_with(
        &self,
        root: &Path,
        folder: &Path,
        name: &str,
        kind: NewEntryKind,
        generate: impl Fn(&Path, &Path) -> io::Result<Option<Output>>,
    ) -> Result<Option<OpenDoc>, String> {
        let path = self
            .new_entry_path(root, folder, name, kind)
            .map_err(|error| error.to_string())?;
        let directory = path.parent().expect("new entry has a parent");
        let target = if kind == NewEntryKind::Bundle {
            directory
        } else {
            &path
        };
        let create_error = |error| format!("Could not create {}: {error}", target.display());
        match kind {
            NewEntryKind::Folder => {
                fs::create_dir(target).map_err(create_error)?;
                return Ok(None);
            }
            NewEntryKind::Bundle => fs::create_dir(target).map_err(create_error)?,
            NewEntryKind::File => require_missing(target).map_err(create_error)?,
        }

        let result = (|| {
            let mut hugo_target = target.as_os_str().to_os_string();
            if kind == NewEntryKind::Bundle {
                // A trailing separator selects a directory archetype even for names with dots.
                hugo_target.push(std::path::MAIN_SEPARATOR_STR);
            }
            let output =
                generate(&self.root, Path::new(&hugo_target)).map_err(|error| error.to_string())?;
            let output = match output {
                Some(output)
                    if kind == NewEntryKind::Bundle
                        && missing_directory_archetype(&output)
                        && empty_directory(target) =>
                {
                    generate(&self.root, &path).map_err(|error| error.to_string())?
                }
                output => output,
            };
            match output {
                Some(output) if !output.status.success() => {
                    return Err(command_diagnostic(&output));
                }
                Some(_) => {}
                None => self
                    .write_local_draft(&path, name.trim())
                    .map_err(|error| error.to_string())?,
            }
            let mut doc = OpenDoc::load(&path)
                .map_err(|error| format!("Could not open {}: {error}", path.display()))?;
            if doc.fm.get_bool("draft") != Some(true) {
                doc.fm.set_bool("draft", true);
                doc.save()
                    .map_err(|error| format!("Could not set the draft flag: {error}"))?;
            }
            Ok(Some(doc))
        })();

        result.map_err(|error: String| {
            if kind == NewEntryKind::Bundle && empty_directory(target) {
                // Remove only the empty directory reserved by this attempt.
                let _ = fs::remove_dir(target);
            }
            let mut diagnostic = format!("Could not create {}.\n{error}", target.display());
            describe_created_files(&mut diagnostic, target, kind);
            diagnostic
        })
    }

    fn write_local_draft(&self, path: &Path, fallback_title: &str) -> io::Result<()> {
        let template = fs::read_to_string(self.archetype_dir.join("default.md")).ok();
        let static_template = template.as_deref().filter(|text| !text.contains("{{"));
        let (mut frontmatter, body) = static_template
            .and_then(|text| {
                let (format, source, body) = split_raw(text);
                match format {
                    Some(format) => Some((Frontmatter::parse(format, source).ok()?, body)),
                    None => Some((Frontmatter::empty_toml(), body)),
                }
            })
            .unwrap_or_else(|| (Frontmatter::empty_toml(), ""));
        if frontmatter.get_str("title").is_none() {
            let title = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .filter(|_| path.file_name().is_some_and(|name| name != "index.md"))
                .unwrap_or(fallback_title);
            frontmatter.set_str("title", title);
        }
        frontmatter.set_bool("draft", true);

        let directory = path.parent().expect("new draft has a parent");
        let mut builder = tempfile::Builder::new();
        builder.prefix(".santuri-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o666));
        }
        let mut draft = builder.tempfile_in(directory)?;
        draft.write_all(frontmatter.serialize()?.as_bytes())?;
        draft.write_all(body.as_bytes())?;
        draft.as_file().sync_all()?;
        draft.persist_noclobber(path).map_err(|error| error.error)?;
        Ok(())
    }
}

fn generate_hugo(site: &Path, target: &Path) -> io::Result<Option<Output>> {
    match development_command(site)
        .args(["new", "content", "--editor="])
        .arg(target)
        .output()
    {
        Ok(output) => Ok(Some(output)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn require_missing(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Destination already exists.",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn empty_directory(path: &Path) -> bool {
    fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}

fn missing_directory_archetype(output: &Output) -> bool {
    !output.status.success()
        && command_diagnostic(output).lines().any(|line| {
            line.contains("failed to resolve") && line.ends_with("to an archetype template")
        })
}

fn describe_created_files(message: &mut String, target: &Path, kind: NewEntryKind) {
    use std::fmt::Write as _;

    if fs::symlink_metadata(target).is_err() {
        return;
    }
    let _ = write!(
        message,
        "\nFiles may have been created at {}.",
        target.display()
    );
    if kind == NewEntryKind::Bundle {
        for entry in walkdir::WalkDir::new(target)
            .min_depth(1)
            .sort_by_file_name()
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| !entry.file_type().is_dir())
            .take(10)
        {
            let _ = write!(message, "\n{}", entry.path().display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_drafts_keep_static_archetype_content_and_reject_existing_destinations() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let content = root.join("content");
        let archetypes = root.join("archetypes");
        fs::create_dir(&content).unwrap();
        fs::create_dir(&archetypes).unwrap();
        fs::write(
            archetypes.join("default.md"),
            "---\ntitle: Template title\ndraft: false\ncustom: keep\n---\nTemplate body\n",
        )
        .unwrap();
        let project = ResolvedProject {
            root: root.into(),
            theme: "Default".into(),
            content_roots: vec![super::super::ContentRoot {
                path: content.clone(),
                languages: vec!["en".into()],
                language_labels: vec!["en".into()],
            }],
            base_path: "/".into(),
            static_dir: root.join("static"),
            archetype_dir: archetypes.clone(),
        };
        let create = |name, kind| {
            project.create_entry_with(&content, Path::new(""), name, kind, |_, _| Ok(None))
        };

        let doc = create("spring.MD", NewEntryKind::File).unwrap().unwrap();
        assert_eq!(doc.path, content.join("spring.md"));
        assert_eq!(doc.title, "Template title");
        assert_eq!(doc.body, "Template body\n");
        assert_eq!(doc.fm.get_bool("draft"), Some(true));
        assert_eq!(doc.fm.get_str("custom").as_deref(), Some("keep"));
        let original = fs::read(&doc.path).unwrap();
        assert!(create("spring", NewEntryKind::File).is_err());
        assert_eq!(fs::read(&doc.path).unwrap(), original);

        fs::write(
            archetypes.join("default.md"),
            "---\ntitle: {{ .Name }}\n---\n",
        )
        .unwrap();
        let bundle = create("spring", NewEntryKind::Bundle).unwrap().unwrap();
        assert_eq!(bundle.path, content.join("spring/index.md"));
        assert_eq!(bundle.title, "spring");
        assert_eq!(bundle.fm.get_bool("draft"), Some(true));
        assert!(create("spring", NewEntryKind::Bundle).is_err());
        assert!(create("../out", NewEntryKind::Folder).is_err());
        assert!(create("unused", NewEntryKind::Folder).unwrap().is_none());
    }
}
