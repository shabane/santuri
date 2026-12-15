//! Discover Hugo projects and resolve their development content layout.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use super::development_command;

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

/// A distinct local content root. Several languages may share its tree.
#[derive(Clone, Debug)]
pub struct ContentRoot {
    pub path: PathBuf,
    pub languages: Vec<String>,
    pub language_labels: Vec<String>,
}

/// Configuration shared by project browsing, content creation, and preview.
#[derive(Clone, Debug)]
pub struct ResolvedProject {
    pub root: PathBuf,
    pub theme: String,
    pub content_roots: Vec<ContentRoot>,
    pub base_path: String,
    pub static_dir: PathBuf,
    pub(super) archetype_dir: PathBuf,
}

impl ResolvedProject {
    /// Select the deepest applicable root if configured roots are nested.
    pub fn content_root_for(&self, path: &Path) -> Option<&ContentRoot> {
        self.content_roots
            .iter()
            .filter(|root| path.starts_with(&root.path))
            .max_by_key(|root| root.path.components().count())
    }
}

/// Find the nearest candidate and load its development layout. Run off the UI thread.
pub fn resolve_project(start: &Path) -> Result<Option<ResolvedProject>, String> {
    let Some(root) = discover_project(start).map_err(|error| error.to_string())? else {
        return Ok(None);
    };
    resolve_layout(root, effective_config).map(Some)
}

fn discover_project(start: &Path) -> io::Result<Option<PathBuf>> {
    let dir = if start.is_file() {
        start.parent().unwrap_or_else(|| Path::new("."))
    } else {
        start
    };
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".").to_path_buf()
    } else {
        dir.to_path_buf()
    };
    let dir = std::path::absolute(dir)?;
    for directory in dir.ancestors() {
        if root_config(directory).is_some() || split_config(directory) {
            return directory.canonicalize().map(Some);
        }
    }
    Ok(None)
}

fn root_config(root: &Path) -> Option<PathBuf> {
    CONFIG_FILES
        .iter()
        .map(|name| root.join(name))
        .find(|path| path.is_file())
}

fn split_config(root: &Path) -> bool {
    ["config/_default", "config/development"]
        .iter()
        .filter_map(|directory| fs::read_dir(root.join(directory)).ok())
        .flatten()
        .filter_map(Result::ok)
        .any(|entry| {
            entry.path().is_file()
                && matches!(
                    entry.path().extension().and_then(|ext| ext.to_str()),
                    Some("toml" | "yml" | "yaml" | "json")
                )
        })
}

fn resolve_layout(
    root: PathBuf,
    config: impl Fn(&Path, Option<&str>) -> Result<Option<Value>, String>,
) -> Result<ResolvedProject, String> {
    let Some(default) = config(&root, None)? else {
        return resolve_local_layout(root);
    };
    let mut roots = Vec::new();
    let default_language = config_string(&default, "defaultcontentlanguage").unwrap_or("en");
    for (language, settings) in enabled_languages(&default, default_language) {
        let lang_config = if language == default_language {
            None
        } else {
            Some(config(&root, Some(language))?.ok_or("Hugo is no longer available on PATH.")?)
        };
        let effective = lang_config.as_ref().unwrap_or(&default);
        let path = configured_path(&root, config_string(effective, "contentdir"), "content");
        add_language_root(&mut roots, path, language, settings);
    }
    Ok(project_layout(root, &default, roots))
}

fn effective_config(root: &Path, language: Option<&str>) -> Result<Option<Value>, String> {
    let mut command = development_command(root);
    command.args(["config", "--format", "json"]);
    if let Some(language) = language {
        command.args(["--lang", language]);
    }
    let output = match command.output() {
        Ok(output) => output,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "Could not run Hugo for {}: {error}",
                root.display()
            ));
        }
    };
    if !output.status.success() {
        return Err(format!(
            "Could not resolve the Hugo configuration in {}.\n{}",
            root.display(),
            super::command_diagnostic(&output)
        ));
    }
    let configuration: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("Could not read Hugo's effective configuration: {error}"))?;
    if !configuration.is_object() {
        return Err("Hugo returned an invalid effective configuration.".into());
    }
    Ok(Some(configuration))
}

fn resolve_local_layout(root: PathBuf) -> Result<ResolvedProject, String> {
    let needs_hugo = || {
        format!(
            "Install Hugo to resolve the project layout in {}.",
            root.display()
        )
    };
    if split_config(&root) {
        return Err(needs_hugo());
    }
    let path = root_config(&root).ok_or_else(needs_hugo)?;
    let config = read_local_config(&path)
        .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
    let mut roots = Vec::new();
    let default_language = config_string(&config, "defaultcontentlanguage").unwrap_or("en");
    for (language, settings) in enabled_languages(&config, default_language) {
        let path = configured_path(
            &root,
            settings
                .and_then(|settings| config_string(settings, "contentdir"))
                .or_else(|| config_string(&config, "contentdir")),
            "content",
        );
        add_language_root(&mut roots, path, language, settings);
    }
    if roots.len() != 1 {
        return Err(needs_hugo());
    }
    Ok(project_layout(root, &config, roots))
}

fn read_local_config(path: &Path) -> Result<Value, Box<dyn std::error::Error>> {
    let source = fs::read_to_string(path)?;
    let config: Value = match path.extension().and_then(|ext| ext.to_str()) {
        Some("toml") => serde_json::to_value(source.parse::<toml::Table>()?)?,
        Some("json") => serde_json::from_str(&source)?,
        _ => serde_yaml::from_str(&source)?,
    };
    match config {
        Value::Null => Ok(Value::Object(Default::default())),
        Value::Object(_) => Ok(config),
        _ => Err("expected a configuration map".into()),
    }
}

fn enabled_languages<'a>(config: &'a Value, default: &'a str) -> Vec<(&'a str, Option<&'a Value>)> {
    let disabled = config_strings(config, "disablelanguages");
    let languages = config_value(config, "languages").and_then(Value::as_object);
    let mut result: Vec<_> = languages
        .into_iter()
        .flatten()
        .filter(|(language, settings)| {
            !disabled.contains(&language.as_str())
                && config_value(settings, "disabled").and_then(Value::as_bool) != Some(true)
        })
        .map(|(language, settings)| (language.as_str(), Some(settings)))
        .collect();
    if languages.is_none_or(|languages| !languages.contains_key(default))
        && !disabled.contains(&default)
    {
        result.push((default, None));
    }
    result.sort_by_key(|(language, settings)| {
        let weight = settings
            .and_then(|settings| config_value(settings, "weight"))
            .and_then(Value::as_i64)
            .unwrap_or_default();
        (*language != default, weight, *language)
    });
    result
}

fn add_language_root(
    roots: &mut Vec<ContentRoot>,
    path: PathBuf,
    language: &str,
    settings: Option<&Value>,
) {
    let label = settings
        .and_then(|settings| {
            config_string(settings, "label").or_else(|| config_string(settings, "languagename"))
        })
        .unwrap_or(language);
    let canonical = path.canonicalize().ok();
    if let Some(root) = roots.iter_mut().find(|root| {
        root.path == path
            || canonical.as_ref().is_some_and(|path| {
                root.path
                    .canonicalize()
                    .as_ref()
                    .is_ok_and(|root| root == path)
            })
    }) {
        root.languages.push(language.to_owned());
        root.language_labels.push(label.to_owned());
    } else {
        roots.push(ContentRoot {
            path,
            languages: vec![language.to_owned()],
            language_labels: vec![label.to_owned()],
        });
    }
}

fn project_layout(
    root: PathBuf,
    config: &Value,
    content_roots: Vec<ContentRoot>,
) -> ResolvedProject {
    let theme = config_strings(config, "theme").join(", ");
    let theme = if theme.is_empty() {
        "Default".into()
    } else {
        theme
    };
    let base_path = config_string(config, "baseurl")
        .and_then(|base| url::Url::parse("http://localhost/").ok()?.join(base).ok())
        .map_or_else(|| "/".into(), |base| base.path().to_owned());
    let static_dir = configured_path(
        &root,
        config_strings(config, "staticdir").first().copied(),
        "static",
    );
    let archetype_dir = configured_path(&root, config_string(config, "archetypedir"), "archetypes");
    ResolvedProject {
        root,
        theme,
        content_roots,
        base_path,
        static_dir,
        archetype_dir,
    }
}

fn config_value<'a>(config: &'a Value, key: &str) -> Option<&'a Value> {
    config
        .as_object()?
        .iter()
        .find_map(|(name, value)| name.eq_ignore_ascii_case(key).then_some(value))
}

fn config_string<'a>(config: &'a Value, key: &str) -> Option<&'a str> {
    config_value(config, key)?
        .as_str()
        .filter(|value| !value.is_empty())
}

fn config_strings<'a>(config: &'a Value, key: &str) -> Vec<&'a str> {
    match config_value(config, key) {
        Some(Value::String(value)) if !value.is_empty() => vec![value],
        Some(Value::Array(values)) => values.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn configured_path(root: &Path, path: Option<&str>, default: &str) -> PathBuf {
    let path = root.join(path.unwrap_or(default));
    // Keep an absolute path for diagnostics, even if the directory does not exist.
    let mut normalized = PathBuf::new();
    for component in path.components() {
        if component == Component::ParentDir && normalized.file_name().is_some() {
            normalized.pop();
        } else {
            normalized.push(component);
        }
    }
    normalized
}

/// One Markdown document under a content root.
#[derive(Clone, Debug)]
pub struct FileEntry {
    pub path: PathBuf,
    /// Path relative to this tree's content root, e.g. `posts/my-post.md`.
    pub rel: PathBuf,
    pub title: String,
    pub draft: bool,
}

impl FileEntry {
    /// Read the existing tags and categories independently.
    pub fn taxonomy_terms(&self) -> (Vec<String>, Vec<String>) {
        read_frontmatter(&self.path)
            .map(|fm| (fm.get_list("tags"), fm.get_list("categories")))
            .unwrap_or_default()
    }
}

/// List Markdown files and directories under one configured content root.
pub fn scan_content_root(root: &ContentRoot) -> (Vec<FileEntry>, Vec<PathBuf>) {
    scan_directory(&root.path)
}

fn scan_directory(root: &Path) -> (Vec<FileEntry>, Vec<PathBuf>) {
    let mut files = Vec::new();
    let mut folders = Vec::new();
    for entry in walkdir::WalkDir::new(root)
        .min_depth(1)
        .sort_by_file_name()
        .into_iter()
        .filter_map(Result::ok)
    {
        let kind = entry.file_type();
        let path = entry.into_path();
        let Ok(rel) = path.strip_prefix(root).map(Path::to_path_buf) else {
            continue;
        };
        if kind.is_dir() {
            folders.push(rel);
        } else if kind.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        {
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
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let fallback = if stem == "index" || stem.starts_with("index.") {
        path.parent()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy())
            .unwrap_or(stem)
    } else {
        stem
    };
    let Some(fm) = read_frontmatter(path) else {
        return (fallback.into_owned(), false);
    };
    let title = fm
        .get_str("title")
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| fallback.into_owned());
    (title, fm.get_bool("draft").unwrap_or(false))
}

fn read_frontmatter(path: &Path) -> Option<super::frontmatter::Frontmatter> {
    let text = fs::read_to_string(path).ok()?;
    let (format, raw, _) = super::frontmatter::split_raw(&text);
    super::frontmatter::Frontmatter::parse(format?, raw).ok()
}

pub(super) fn path_for_entry(root: &Path, folder: &Path, name: &str) -> io::Result<PathBuf> {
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
    if folder
        .components()
        .any(|component| !matches!(component, Component::Normal(_) | Component::CurDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose a folder inside the content directory.",
        ));
    }
    let directory = root.join(folder);
    let destination = directory.canonicalize()?;
    if !destination.starts_with(root.canonicalize()?) || !destination.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose a folder inside the content directory.",
        ));
    }
    Ok(directory.join(name))
}

/// Compatibility for callers that still use a single content tree.
#[derive(Clone, Debug)]
pub struct HugoProject {
    pub root: PathBuf,
    pub theme: String,
    pub content_dir: PathBuf,
}

pub fn detect_project(start: &Path) -> Option<HugoProject> {
    let project = resolve_project(start).ok()??;
    let content_dir = project.content_roots.first()?.path.clone();
    Some(HugoProject {
        root: project.root,
        theme: project.theme,
        content_dir,
    })
}

pub fn scan_content(project: &HugoProject) -> (Vec<FileEntry>, Vec<PathBuf>) {
    scan_directory(&project.content_dir)
}

impl HugoProject {
    pub fn path_for_new_entry(&self, folder: &Path, name: &str) -> io::Result<PathBuf> {
        path_for_entry(&self.content_dir, folder, name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_config_opens_a_custom_shared_root_without_hugo() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let content = root.join("articles");
        fs::create_dir_all(content.join("story")).unwrap();
        fs::write(
            root.join("hugo.yaml"),
            "contentDir: articles\nbaseURL: https://example.test/blog/\nstaticDir: [media, extras]\ntheme: [local, extra]\nlanguages:\n  en:\n    label: English\n  fa:\n    languageName: فارسی\n",
        )
        .unwrap();
        fs::write(content.join("about.fa.md"), "Translation").unwrap();
        fs::write(
            content.join("story/index.md"),
            "+++\ncategories = ['Travel']\ntags = ['notes']\n+++\nBody",
        )
        .unwrap();

        assert_eq!(
            discover_project(&content.join("about.fa.md")).unwrap(),
            Some(root.clone())
        );
        let project = resolve_layout(root.clone(), |_, _| Ok(None)).unwrap();
        assert_eq!(project.theme, "local, extra");
        assert_eq!(project.base_path, "/blog/");
        assert_eq!(project.static_dir, root.join("media"));
        assert_eq!(project.content_roots.len(), 1);
        let shared = &project.content_roots[0];
        assert_eq!(shared.path, content);
        assert_eq!(shared.languages, ["en", "fa"]);
        assert_eq!(shared.language_labels, ["English", "فارسی"]);
        let (files, folders) = scan_content_root(shared);
        assert_eq!(folders, [PathBuf::from("story")]);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].rel, Path::new("about.fa.md"));
        assert_eq!(files[1].title, "story");
        assert_eq!(
            files[1].taxonomy_terms(),
            (vec!["notes".to_owned()], vec!["Travel".to_owned()])
        );
    }

    #[test]
    fn reports_split_and_malformed_configuration_instead_of_guessing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("hugo.toml"), "contentDir = [").unwrap();
        let error = resolve_layout(root.clone(), |_, _| Ok(None)).unwrap_err();
        assert!(error.contains("hugo.toml"), "{error}");

        fs::create_dir_all(root.join("config/development")).unwrap();
        fs::write(
            root.join("config/development/hugo.toml"),
            "contentDir = 'articles-dev'",
        )
        .unwrap();
        assert_eq!(discover_project(&root).unwrap(), Some(root.clone()));
        let error = resolve_layout(root.clone(), |_, _| Ok(None)).unwrap_err();
        assert!(error.contains("Install Hugo"), "{error}");
        let error =
            resolve_layout(root, |_, _| Err("Hugo's configuration error".into())).unwrap_err();
        assert_eq!(error, "Hugo's configuration error");
    }
}
