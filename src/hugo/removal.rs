use std::path::{Component, Path, PathBuf};

use super::ResolvedProject;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContentEntryKind {
    File,
    Folder,
}

impl ResolvedProject {
    fn trash_path(
        &self,
        root: &Path,
        relative: &Path,
        kind: ContentEntryKind,
    ) -> Result<PathBuf, String> {
        let invalid = "Choose a file or folder inside the content directory.";
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err(invalid.into());
        }
        let path = root.join(relative);
        if !self
            .content_root_for(&path)
            .is_some_and(|entry| entry.path == root)
        {
            return Err(invalid.into());
        }
        let canonical_root = root.canonicalize().map_err(|error| error.to_string())?;
        let target = path.canonicalize().map_err(|error| error.to_string())?;
        if target != canonical_root.join(relative) {
            return Err("The selected entry now points to a different location.".into());
        }
        if self.root.starts_with(&target)
            || self.content_roots.iter().any(|entry| {
                entry.path.starts_with(&path)
                    || entry
                        .path
                        .canonicalize()
                        .is_ok_and(|root| root.starts_with(&target))
            })
        {
            return Err("This folder contains a project or a configured content directory.".into());
        }
        let metadata = target
            .symlink_metadata()
            .map_err(|error| error.to_string())?;
        if match kind {
            ContentEntryKind::File => !metadata.is_file(),
            ContentEntryKind::Folder => !metadata.is_dir(),
        } {
            return Err(
                "The selected entry has changed. Choose it again from the file tree.".into(),
            );
        }
        Ok(target)
    }

    pub(crate) fn trash_entry(
        &self,
        root: &Path,
        relative: &Path,
        kind: ContentEntryKind,
    ) -> Result<(), String> {
        let target = self.trash_path(root, relative, kind)?;
        let trash = trash::TrashContext::new();
        #[cfg(target_os = "macos")]
        let trash = {
            use trash::macos::{DeleteMethod, TrashContextExtMacos};
            let mut trash = trash;
            trash.set_delete_method(DeleteMethod::NsFileManager);
            trash
        };
        trash.delete(target).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hugo::ContentRoot;
    use std::fs;

    #[test]
    fn trash_keeps_configured_roots_and_refuses_paths_outside_the_tree() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        let content = root.join("content");
        let nested = content.join("posts/site");
        fs::create_dir_all(&nested).unwrap();
        let file = content.join("posts/one.md");
        fs::write(&file, "sample").unwrap();
        let site = ResolvedProject {
            root: root.clone(),
            content_roots: [&content, &nested]
                .into_iter()
                .map(|path| ContentRoot {
                    path: path.clone(),
                    languages: vec![],
                    language_labels: vec![],
                })
                .collect(),
            theme: String::new(),
            base_path: "/".into(),
            static_dir: root.join("static"),
            featured_image_field: None,
            archetype_dir: root.join("archetypes"),
            generated_dirs: [root.join("public"), root.join("resources/_gen")],
        };
        assert_eq!(
            site.trash_path(&content, Path::new("posts/one.md"), ContentEntryKind::File),
            Ok(file)
        );
        for path in ["", "posts", "posts/site", "../archetypes"] {
            assert!(
                site.trash_path(&content, Path::new(path), ContentEntryKind::Folder)
                    .is_err(),
                "{path}"
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&nested, content.join("alias")).unwrap();
            assert!(
                site.trash_path(&content, Path::new("alias"), ContentEntryKind::Folder)
                    .is_err()
            );
        }
    }
}
