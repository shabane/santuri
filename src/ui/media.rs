use std::io::{self, Write};
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

pub enum ImportInput {
    File(PathBuf),
    Clipboard { name: String, data: Vec<u8> },
}

pub struct ImportTarget {
    pub bundle: Option<PathBuf>,
    pub static_dir: PathBuf,
    pub base_path: String,
}

pub struct StagedFile {
    temp: NamedTempFile,
    folder: PathBuf,
    name: String,
    label: String,
    url_prefix: String,
    image: bool,
}

pub struct ImportedFile {
    pub path: PathBuf,
    pub url: String,
    pub label: String,
    pub image: bool,
}

impl ImportInput {
    pub fn label(&self) -> String {
        match self {
            Self::File(path) => path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            Self::Clipboard { name, .. } => name.clone(),
        }
    }
}

impl ImportTarget {
    pub(super) fn stage_image(&self, path: PathBuf) -> io::Result<StagedFile> {
        let file = self.stage(ImportInput::File(path))?;
        if file.image {
            Ok(file)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Choose an image file",
            ))
        }
    }

    pub fn stage(&self, input: ImportInput) -> io::Result<StagedFile> {
        let label = input.label();
        let name = label.replace(['/', '\\', '\n', '\r'], "_");
        if name.is_empty() || name == "." || name == ".." {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Missing attachment filename",
            ));
        }
        let ext = Path::new(&name)
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        let image = matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "bmp" | "tif" | "tiff" | "ico"
        );
        let content_file = matches!(
            ext.as_str(),
            "md" | "markdown"
                | "mdown"
                | "html"
                | "htm"
                | "adoc"
                | "asciidoc"
                | "org"
                | "rst"
                | "pandoc"
                | "pdc"
        );
        let (folder, url_prefix) = if let Some(bundle) = &self.bundle
            && !content_file
        {
            (bundle.clone(), String::new())
        } else {
            let subdir = if image { "images" } else { "attachments" };
            (
                self.static_dir.join(subdir),
                format!("{}/{subdir}/", self.base_path.trim_end_matches('/')),
            )
        };
        std::fs::create_dir_all(&folder)?;
        let mut temp = tempfile::Builder::new()
            .prefix(".santuri-import-")
            .tempfile_in(&folder)?;
        match input {
            ImportInput::File(source) => {
                if !std::fs::metadata(&source)?.is_file() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Choose a regular file",
                    ));
                }
                io::copy(&mut std::fs::File::open(source)?, &mut temp)?;
            }
            ImportInput::Clipboard { data, .. } => temp.write_all(&data)?,
        }
        temp.as_file().sync_all()?;
        let label = if image {
            Path::new(&name)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        } else {
            label.replace(['\n', '\r'], " ")
        };
        Ok(StagedFile {
            temp,
            folder,
            name,
            label,
            url_prefix,
            image,
        })
    }
}

impl StagedFile {
    pub fn install(self) -> io::Result<ImportedFile> {
        let Self {
            mut temp,
            folder,
            name,
            label,
            url_prefix,
            image,
        } = self;
        let (stem, extension) = name
            .rsplit_once('.')
            .filter(|(stem, _)| !stem.is_empty())
            .map_or((name.as_str(), None), |(stem, ext)| (stem, Some(ext)));
        for suffix in 0..10_000 {
            let candidate = match (suffix, extension) {
                (0, _) => name.clone(),
                (n, Some(ext)) => format!("{stem}-{n}.{ext}"),
                (n, None) => format!("{stem}-{n}"),
            };
            let path = folder.join(&candidate);
            match temp.persist_noclobber(&path) {
                Ok(_) => {
                    return Ok(ImportedFile {
                        path,
                        url: format!("{url_prefix}{}", encode_name(&candidate)),
                        label,
                        image,
                    });
                }
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                    temp = error.file
                }
                Err(error) => return Err(error.error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Too many attachments share that name",
        ))
    }
}

fn encode_name(name: &str) -> String {
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

pub fn resolve_local_image(src: &str, post: &Path, target: &ImportTarget) -> Option<PathBuf> {
    let src = src.split(['?', '#']).next()?.trim();
    if src.is_empty() || src.starts_with("//") || src.contains(":") {
        return None;
    }
    let path = if let Some(absolute) = src.strip_prefix('/') {
        let base = target.base_path.trim_matches('/');
        let local = absolute
            .strip_prefix(base)
            .and_then(|path| path.strip_prefix('/'))
            .unwrap_or(absolute);
        target.static_dir.join(decode_url_path(local)?)
    } else {
        post.parent()?.join(decode_url_path(src)?)
    };
    path.is_file().then_some(path)
}

pub(super) fn resolve_cover_image(src: &str, post: &Path, target: &ImportTarget) -> Option<PathBuf> {
    let src = src.trim();
    if src.is_empty() || src.starts_with("//") || src.starts_with('\\') || src.contains(':') {
        return None;
    }
    if !src.starts_with('/') {
        if let Some(bundle) = &target.bundle {
            let resource = bundle.join(src);
            if resource.is_file() {
                return Some(resource);
            }
        }
        resolve_local_image(src, post, target)
            .or_else(|| resolve_local_image(&format!("/{src}"), post, target))
    } else {
        resolve_local_image(src, post, target)
    }
}

fn decode_url_path(path: &str) -> Option<String> {
    let mut chars = path.bytes();
    let mut decoded = Vec::new();
    while let Some(byte) = chars.next() {
        if byte == b'%' {
            let hi = char::from(chars.next()?).to_digit(16)?;
            let lo = char::from(chars.next()?).to_digit(16)?;
            decoded.push((hi * 16 + lo) as u8);
        } else {
            decoded.push(byte);
        }
    }
    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_paths_resolve_from_bundle_and_site_base() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("bundle");
        let target = ImportTarget {
            bundle: Some(bundle.clone()),
            static_dir: dir.path().join("static"),
            base_path: "/blog/".into(),
        };
        let post = bundle.join("index.md");
        let standalone = target.static_dir.join("images/one two.png");
        let bundled = bundle.join("تصویر.png");
        for file in [&standalone, &bundled] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "fixture").unwrap();
        }
        assert_eq!(
            resolve_local_image("/blog/images/one%20two.png", &post, &target),
            Some(standalone)
        );
        assert_eq!(
            resolve_local_image(&encode_name("تصویر.png"), &post, &target),
            Some(bundled)
        );
        assert_eq!(resolve_local_image("https://x/y.png", &post, &target), None);
    }

    #[test]
    fn attachments_escape_paths_and_keep_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("یادداشت.md");
        std::fs::write(&source, "download").unwrap();
        let target = ImportTarget {
            bundle: Some(dir.path().join("bundle")),
            static_dir: dir.path().join("static"),
            base_path: "/blog/".into(),
        };
        let first = target
            .stage(ImportInput::File(source.clone()))
            .unwrap()
            .install()
            .unwrap();
        let second = target
            .stage(ImportInput::File(source))
            .unwrap()
            .install()
            .unwrap();
        assert!(first.url.starts_with("/blog/attachments/%"));
        assert!(second.url.ends_with("-1.md"));
        assert_eq!(std::fs::read_to_string(first.path).unwrap(), "download");
    }
}
