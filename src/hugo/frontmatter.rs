//! Front-matter splitter + loss-less parse/serialize.
//!
//! Hugo accepts TOML (`+++`) and YAML (`---`) front matter. We keep the
//! parsed document (`toml::Table` / `serde_yaml::Mapping`) and mutate keys
//! in place, so theme-specific fields we don't know about survive every
//! save untouched (ADR-002 "Dynamic Front Matter").

use std::io;

/// Front-matter encoding of one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FmFormat {
    Toml,
    Yaml,
}

/// Split raw file text into `(format, front-matter-inner-text, body)`.
///
/// Returns `(None, "", whole_text)` when the file has no front matter.
pub fn split_raw(text: &str) -> (Option<FmFormat>, &str, &str) {
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return (None, "", text);
    };
    let marker = first.trim_end_matches(['\n', '\r']);
    let format = match marker {
        "+++" => FmFormat::Toml,
        "---" => FmFormat::Yaml,
        _ => return (None, "", text),
    };
    let body_start = first.len();
    let mut fm_end = body_start;
    for line in lines {
        let stripped = line.trim_end_matches(['\n', '\r']);
        // The closing fence must match the opening one (`+++` ≠ `---`).
        if stripped == marker {
            let fm = &text[body_start..fm_end];
            let body = &text[fm_end + line.len()..];
            return (Some(format), fm, body.trim_start_matches('\n'));
        }
        fm_end += line.len();
    }
    // Unterminated: treat the whole file as body.
    (None, "", text)
}

/// Parsed front matter. Unknown keys are preserved: edits only touch the
/// keys they set and the rest round-trips byte-for-value.
#[derive(Clone, Debug)]
pub struct Frontmatter {
    pub format: FmFormat,
    toml: Option<toml::Table>,
    yaml: Option<serde_yaml::Mapping>,
}

impl Frontmatter {
    /// Parse inner front-matter text (without delimiters).
    pub fn parse(format: FmFormat, raw: &str) -> io::Result<Self> {
        Ok(match format {
            FmFormat::Toml => Frontmatter {
                format,
                toml: Some(raw.parse().map_err(|err| invalid_frontmatter(format, err))?),
                yaml: None,
            },
            FmFormat::Yaml => Frontmatter {
                format,
                toml: None,
                yaml: Some(
                    serde_yaml::from_str(raw).map_err(|err| invalid_frontmatter(format, err))?,
                ),
            },
        })
    }

    /// Empty front matter for new posts (TOML, Hugo default).
    pub fn empty_toml() -> Self {
        Frontmatter {
            format: FmFormat::Toml,
            toml: Some(toml::Table::new()),
            yaml: None,
        }
    }

    pub fn get_str(&self, key: &str) -> Option<String> {
        match (&self.toml, &self.yaml) {
            (Some(t), _) => t.get(key)?.as_str().map(str::to_owned),
            (_, Some(m)) => m
                .get(serde_yaml::Value::String(key.to_owned()))?
                .as_str()
                .map(str::to_owned),
            _ => None,
        }
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        match (&self.toml, &self.yaml) {
            (Some(t), _) => t.get(key)?.as_bool(),
            (_, Some(m)) => m
                .get(serde_yaml::Value::String(key.to_owned()))?
                .as_bool(),
            _ => None,
        }
    }

    /// String list (tags, categories…); single strings coerce to one item.
    /// Used by the Phase-5 settings drawer.
    #[allow(dead_code)]
    pub fn get_list(&self, key: &str) -> Vec<String> {
        match (&self.toml, &self.yaml) {
            (Some(t), _) => match t.get(key) {
                Some(toml::Value::Array(a)) => a
                    .iter()
                    .filter_map(|i| i.as_str().map(str::to_owned))
                    .collect(),
                Some(toml::Value::String(s)) => vec![s.clone()],
                _ => Vec::new(),
            },
            (_, Some(m)) => match m.get(serde_yaml::Value::String(key.to_owned())) {
                Some(serde_yaml::Value::Sequence(seq)) => seq
                    .iter()
                    .filter_map(|i| i.as_str().map(str::to_owned))
                    .collect(),
                Some(serde_yaml::Value::String(s)) => vec![s.clone()],
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    pub fn set_str(&mut self, key: &str, value: &str) {
        match (&mut self.toml, &mut self.yaml) {
            (Some(t), _) => {
                t.insert(key.to_owned(), toml::Value::String(value.to_owned()));
            }
            (_, Some(m)) => {
                m.insert(
                    serde_yaml::Value::String(key.to_owned()),
                    serde_yaml::Value::String(value.to_owned()),
                );
            }
            _ => {}
        }
    }

    pub fn set_bool(&mut self, key: &str, value: bool) {
        match (&mut self.toml, &mut self.yaml) {
            (Some(t), _) => {
                t.insert(key.to_owned(), toml::Value::Boolean(value));
            }
            (_, Some(m)) => {
                m.insert(
                    serde_yaml::Value::String(key.to_owned()),
                    serde_yaml::Value::Bool(value),
                );
            }
            _ => {}
        }
    }

    pub fn set_list(&mut self, key: &str, values: &[String]) {
        match (&mut self.toml, &mut self.yaml) {
            (Some(t), _) => {
                t.insert(
                    key.to_owned(),
                    toml::Value::Array(
                        values
                            .iter()
                            .map(|s| toml::Value::String(s.clone()))
                            .collect(),
                    ),
                );
            }
            (_, Some(m)) => {
                m.insert(
                    serde_yaml::Value::String(key.to_owned()),
                    serde_yaml::Value::Sequence(
                        values
                            .iter()
                            .map(|s| serde_yaml::Value::String(s.clone()))
                            .collect(),
                    ),
                );
            }
            _ => {}
        }
    }

    /// Theme-specific keys beyond the drawer's known set, for the
    /// "More fields" read-only section (ADR-002 dynamic front matter).
    pub fn extra_keys(&self) -> Vec<(String, String)> {
        const KNOWN: &[&str] = &[
            "title",
            "cover",
            "slug",
            "description",
            "tags",
            "categories",
            "draft",
        ];
        let mut out = Vec::new();
        if let Some(t) = &self.toml {
            for (k, v) in t.iter() {
                if !KNOWN.contains(&k.as_str()) {
                    out.push((k.clone(), toml_value_str(v)));
                }
            }
        }
        if let Some(m) = &self.yaml {
            for (k, v) in m.iter() {
                if let Some(key) = k.as_str()
                    && !KNOWN.contains(&key)
                {
                    let val = serde_yaml::to_string(v)
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    out.push((key.to_string(), val));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Serialize with delimiters, e.g. `+++\ntitle = "x"\n+++\n`.
    pub fn serialize(&self) -> io::Result<String> {
        match (&self.toml, &self.yaml) {
            (Some(t), _) => {
                let inner =
                    toml::to_string(t).map_err(|err| invalid_frontmatter(FmFormat::Toml, err))?;
                Ok(format!("+++\n{inner}+++\n"))
            }
            (_, Some(m)) => {
                let inner = serde_yaml::to_string(m)
                    .map_err(|err| invalid_frontmatter(FmFormat::Yaml, err))?;
                // serde_yaml may emit a leading `---`; we add our own.
                let inner = inner.strip_prefix("---\n").unwrap_or(&inner);
                Ok(format!("---\n{inner}---\n"))
            }
            _ => Err(invalid_frontmatter(self.format, "missing table or mapping")),
        }
    }
}

fn invalid_frontmatter(format: FmFormat, err: impl std::fmt::Display) -> io::Error {
    let format = match format {
        FmFormat::Toml => "TOML",
        FmFormat::Yaml => "YAML",
    };
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Invalid {format} front matter: {err}"),
    )
}

fn toml_value_str(v: &toml::Value) -> String {
    match v {
        toml::Value::String(s) => s.clone(),
        _ => v.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_toml_front_matter() {
        let text = "+++\ntitle = \"Hi\"\ndraft = true\n+++\nBody here\n";
        let (fmt, fm, body) = split_raw(text);
        assert_eq!(fmt, Some(FmFormat::Toml));
        assert!(fm.contains("title"));
        assert_eq!(body, "Body here\n");
    }

    #[test]
    fn splits_yaml_front_matter() {
        let text = "---\ntitle: Hi\ndraft: false\n---\nBody\n";
        let (fmt, _, body) = split_raw(text);
        assert_eq!(fmt, Some(FmFormat::Yaml));
        assert_eq!(body, "Body\n");
    }

    #[test]
    fn no_front_matter_passthrough() {
        let (fmt, fm, body) = split_raw("# Just markdown\n");
        assert_eq!(fmt, None);
        assert_eq!(fm, "");
        assert_eq!(body, "# Just markdown\n");
    }

    #[test]
    fn unknown_toml_fields_survive_edits() {
        let mut fm = Frontmatter::parse(FmFormat::Toml, "title = \"A\"\ntheme_opt = 42\n").unwrap();
        fm.set_str("title", "B");
        fm.set_bool("draft", true);
        let out = fm.serialize().unwrap();
        assert!(out.contains("title = \"B\""), "{out}");
        assert!(out.contains("theme_opt = 42"), "{out}");
        assert!(out.contains("draft = true"), "{out}");
    }

    #[test]
    fn unknown_yaml_fields_survive_edits() {
        let mut fm =
            Frontmatter::parse(FmFormat::Yaml, "title: A\npapermod:\n  showToc: true\n").unwrap();
        fm.set_list("tags", &["x".to_string()]);
        let out = fm.serialize().unwrap();
        assert!(out.contains("papermod"), "{out}");
        assert!(out.contains("showToc: true"), "{out}");
        assert!(out.contains("- x"), "{out}");
    }

    #[test]
    fn extra_keys_skips_known_ones() {
        let fm = Frontmatter::parse(
            FmFormat::Toml,
            "title = \"A\"\ndraft = false\ndate = \"2026-01-01\"\n",
        )
        .unwrap();
        let extra = fm.extra_keys();
        assert!(extra.iter().any(|(k, _)| k == "date"));
        assert!(!extra.iter().any(|(k, _)| k == "title" || k == "draft"));
    }

    #[test]
    fn toml_key_order_is_preserved() {
        // `preserve_order` (Cargo.toml): saves must not reshuffle keys.
        let raw = "title = \"A\"\ndate = \"2026-01-01\"\ndraft = false\ntags = []\n";
        let mut fm = Frontmatter::parse(FmFormat::Toml, raw).unwrap();
        fm.set_bool("draft", true);
        let out = fm.serialize().unwrap();
        let pos = |key: &str| out.find(key).unwrap();
        assert!(pos("title") < pos("date"), "{out}");
        assert!(pos("date") < pos("draft"), "{out}");
        assert!(pos("draft") < pos("tags"), "{out}");
    }

    #[test]
    fn mismatched_delimiter_is_not_front_matter() {
        // `+++` opened but `---` closed: no front matter, whole file is body.
        let text = "+++\ntitle = \"A\"\n---\nBody\n";
        let (fmt, fm, body) = split_raw(text);
        assert_eq!(fmt, None);
        assert_eq!(fm, "");
        assert!(body.contains("Body"));
    }
}

