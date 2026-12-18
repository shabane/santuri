//! Lossless front matter source and its validated YAML or TOML values.

use std::{io, mem::MaybeUninit, ops::Range, slice};

use unsafe_libyaml as yaml;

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
            return (Some(format), fm, body);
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
    source: String,
    delimiters: Option<(String, String)>,
    toml: Option<toml::Table>,
    yaml: Option<serde_yaml::Mapping>,
}

impl Frontmatter {
    pub fn from_file(text: &str) -> io::Result<(Self, &str)> {
        let (format, source, body) = split_raw(text);
        let Some(format) = format else {
            return Ok((Self::empty_toml(), body));
        };
        let opening_end = text.find('\n').unwrap() + 1;
        let closing_start = opening_end + source.len();
        let body_start = text.len() - body.len();
        let mut fm = Self::parse(format, source)?;
        fm.delimiters = Some((
            text[..opening_end].into(),
            text[closing_start..body_start].into(),
        ));
        Ok((fm, body))
    }

    /// Parse inner front matter text (without delimiters).
    pub fn parse(format: FmFormat, raw: &str) -> io::Result<Self> {
        let marker = format.marker();
        if raw.lines().any(|line| line == marker) {
            return Err(invalid_frontmatter(
                format,
                "remove the enclosing delimiters",
            ));
        }
        let delimiters = Some((format!("{marker}\n"), format!("{marker}\n")));
        let (toml, yaml) = match format {
            FmFormat::Toml => (
                Some(
                    raw.parse()
                        .map_err(|err| invalid_frontmatter(format, err))?,
                ),
                None,
            ),
            FmFormat::Yaml => {
                let value: serde_yaml::Value =
                    serde_yaml::from_str(raw).map_err(|err| invalid_frontmatter(format, err))?;
                match value {
                    serde_yaml::Value::Mapping(mapping) => (None, Some(mapping)),
                    serde_yaml::Value::Null
                        if raw
                            .lines()
                            .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#')) =>
                    {
                        (None, Some(serde_yaml::Mapping::new()))
                    }
                    _ => return Err(invalid_frontmatter(format, "expected a mapping")),
                }
            }
        };
        Ok(Self {
            format,
            source: raw.into(),
            delimiters,
            toml,
            yaml,
        })
    }

    pub fn empty_toml() -> Self {
        Self {
            format: FmFormat::Toml,
            source: String::new(),
            delimiters: None,
            toml: Some(toml::Table::new()),
            yaml: None,
        }
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn has_header(&self) -> bool {
        self.delimiters.is_some()
    }

    fn line_ending(&self) -> &'static str {
        if self
            .delimiters
            .as_ref()
            .is_some_and(|(opening, _)| opening.ends_with("\r\n"))
        {
            "\r\n"
        } else {
            "\n"
        }
    }

    pub fn with_source(&self, source: &str) -> io::Result<Self> {
        let mut raw = source.to_string();
        if !raw.is_empty() && !raw.ends_with('\n') {
            raw.push_str(self.line_ending());
        }
        let mut updated = Self::parse(self.format, &raw)?;
        if self.has_header() {
            updated.delimiters = self.delimiters.clone();
        }
        Ok(updated)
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

    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.toml.as_ref().is_some_and(|table| table.contains_key(key))
            || self.yaml.as_ref().is_some_and(|map| {
                map.contains_key(serde_yaml::Value::String(key.to_owned()))
            })
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        match (&self.toml, &self.yaml) {
            (Some(t), _) => t.get(key)?.as_bool(),
            (_, Some(m)) => m.get(serde_yaml::Value::String(key.to_owned()))?.as_bool(),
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

    pub fn set_str(&mut self, key: &str, value: &str) -> io::Result<()> {
        self.patch(key, toml::Value::String(value.into()), &value)
    }

    pub fn set_bool(&mut self, key: &str, value: bool) -> io::Result<()> {
        self.patch(key, toml::Value::Boolean(value), &value)
    }

    pub fn set_list(&mut self, key: &str, values: &[String]) -> io::Result<()> {
        let array = values.iter().cloned().map(toml::Value::String).collect();
        self.patch(key, toml::Value::Array(array), &values)
    }

    fn patch(
        &mut self,
        key: &str,
        toml_value: toml::Value,
        value: &impl serde::Serialize,
    ) -> io::Result<()> {
        let unsafe_change = || {
            io::Error::other(format!(
                "Cannot edit {key} safely. Use Edit Front Matter to change it."
            ))
        };
        let mut raw = self.source.clone();
        match (&self.toml, &self.yaml) {
            (Some(current), _) => {
                if current.get(key) == Some(&toml_value) {
                    return Ok(());
                }
                let rendered = toml_value.to_string();
                let document = toml_edit::ImDocument::parse(&raw).map_err(|_| unsafe_change())?;
                if let Some(item) = document.get(key) {
                    let span = item
                        .as_value()
                        .and_then(toml_edit::Value::span)
                        .ok_or_else(unsafe_change)?;
                    if raw[span.clone()].contains('\n') && raw[span.clone()].contains('#') {
                        return Err(unsafe_change());
                    }
                    raw.replace_range(span, &rendered);
                } else {
                    // A key after a table declaration would be scoped to that table.
                    raw.insert_str(0, &format!("{key} = {rendered}{}", self.line_ending()));
                }
                let updated = self.with_source(&raw).map_err(|_| unsafe_change())?;
                let mut expected = current.clone();
                expected.insert(key.into(), toml_value);
                let actual = updated.toml.as_ref().ok_or_else(unsafe_change)?;
                if expected.len() != actual.len()
                    || !expected.iter().all(|(k, v)| {
                        actual
                            .get(k)
                            .is_some_and(|a| a.to_string() == v.to_string())
                    })
                {
                    return Err(unsafe_change());
                }
                *self = updated;
            }
            (_, Some(current)) => {
                let yaml_key = serde_yaml::Value::String(key.into());
                let yaml_value = serde_yaml::to_value(value).map_err(|_| unsafe_change())?;
                if current.get(&yaml_key) == Some(&yaml_value) {
                    return Ok(());
                }
                let replacement = serde_json::to_string(value).map_err(|_| unsafe_change())?;
                if current.contains_key(&yaml_key) {
                    let span = yaml_value_span(&raw, key).ok_or_else(unsafe_change)?;
                    if raw[span.clone()].contains('\n') && raw[span.clone()].contains('#') {
                        return Err(unsafe_change());
                    }
                    let replacement = if raw[..span.start].ends_with(':') {
                        format!(" {replacement}")
                    } else {
                        replacement
                    };
                    raw.replace_range(span, &replacement);
                } else {
                    raw.push_str(&format!("{key}: {replacement}{}", self.line_ending()));
                }
                let updated = self.with_source(&raw).map_err(|_| unsafe_change())?;
                let mut expected = current.clone();
                expected.insert(yaml_key, yaml_value);
                if updated.yaml.as_ref() != Some(&expected) {
                    return Err(unsafe_change());
                }
                *self = updated;
            }
            _ => return Err(unsafe_change()),
        }
        Ok(())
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

    pub fn serialize(&self) -> String {
        match &self.delimiters {
            Some((opening, closing)) => format!("{opening}{}{closing}", self.source),
            None => String::new(),
        }
    }
}

impl FmFormat {
    fn marker(self) -> &'static str {
        match self {
            Self::Toml => "+++",
            Self::Yaml => "---",
        }
    }
}

fn yaml_value_span(source: &str, field: &str) -> Option<Range<usize>> {
    // libyaml supplies byte ranges for the same YAML grammar serde_yaml uses.
    // The parser borrows `source` only until deletion. The loaded document owns
    // its nodes and their storage until `yaml_document_delete`.
    unsafe {
        let mut parser = MaybeUninit::<yaml::yaml_parser_t>::uninit();
        let parser = parser.as_mut_ptr();
        if yaml::yaml_parser_initialize(parser).fail {
            return None;
        }
        yaml::yaml_parser_set_input_string(parser, source.as_ptr(), source.len() as u64);
        let mut document = MaybeUninit::<yaml::yaml_document_t>::uninit();
        let document = document.as_mut_ptr();
        let loaded = yaml::yaml_parser_load(parser, document);
        yaml::yaml_parser_delete(parser);
        if loaded.fail {
            return None;
        }
        let span = (|| {
            let root = yaml::yaml_document_get_root_node(document).as_ref()?;
            if root.type_ != yaml::YAML_MAPPING_NODE {
                return None;
            }
            let pairs = root.data.mapping.pairs;
            let pairs =
                slice::from_raw_parts(pairs.start, pairs.top.offset_from(pairs.start) as usize);
            for pair in pairs {
                let key = yaml::yaml_document_get_node(document, pair.key).as_ref()?;
                if key.type_ != yaml::YAML_SCALAR_NODE {
                    continue;
                }
                let scalar = key.data.scalar;
                if slice::from_raw_parts(scalar.value, scalar.length as usize) != field.as_bytes() {
                    continue;
                }
                let value = yaml::yaml_document_get_node(document, pair.value).as_ref()?;
                let start = value.start_mark.index as usize;
                let mut end = value.end_mark.index as usize;
                // Block collection end marks include the whitespace before the
                // following property. The last scalar's end delimits simple lists.
                match value.type_ {
                    yaml::YAML_SCALAR_NODE => {
                        if matches!(
                            value.data.scalar.style,
                            yaml::YAML_LITERAL_SCALAR_STYLE | yaml::YAML_FOLDED_SCALAR_STYLE
                        ) {
                            return None;
                        }
                    }
                    yaml::YAML_SEQUENCE_NODE => {
                        let sequence = value.data.sequence;
                        if sequence.style == yaml::YAML_BLOCK_SEQUENCE_STYLE {
                            let items = sequence.items;
                            if items.top == items.start {
                                return None;
                            }
                            let last = yaml::yaml_document_get_node(document, *items.top.sub(1))
                                .as_ref()?;
                            if last.type_ != yaml::YAML_SCALAR_NODE
                                || matches!(
                                    last.data.scalar.style,
                                    yaml::YAML_LITERAL_SCALAR_STYLE
                                        | yaml::YAML_FOLDED_SCALAR_STYLE
                                )
                            {
                                return None;
                            }
                            end = last.end_mark.index as usize;
                        }
                    }
                    _ => return None,
                }
                // An alias points to a different source range. Decline to patch
                // that other token, and also validate the entire parsed result.
                let separator = source.get(key.end_mark.index as usize..start)?;
                if !separator.trim_start().starts_with(':') || source.get(start..end).is_none() {
                    return None;
                }
                return Some(start..end);
            }
            None
        })();
        yaml::yaml_document_delete(document);
        span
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
        fm.set_str("title", "B").unwrap();
        fm.set_bool("draft", true).unwrap();
        let out = fm.serialize();
        assert!(out.contains("title = \"B\""), "{out}");
        assert!(out.contains("theme_opt = 42"), "{out}");
        assert!(out.contains("draft = true"), "{out}");
    }

    #[test]
    fn unknown_yaml_fields_survive_edits() {
        let mut fm =
            Frontmatter::parse(FmFormat::Yaml, "title: A\npapermod:\n  showToc: true\n").unwrap();
        fm.set_list("tags", &["x".to_string()]).unwrap();
        let out = fm.serialize();
        assert!(out.contains("papermod"), "{out}");
        assert!(out.contains("showToc: true"), "{out}");
        assert!(out.contains("tags: [\"x\"]"), "{out}");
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
        fm.set_bool("draft", true).unwrap();
        let out = fm.serialize();
        let pos = |key: &str| out.find(key).unwrap();
        assert!(pos("title") < pos("date"), "{out}");
        assert!(pos("date") < pos("draft"), "{out}");
        assert!(pos("draft") < pos("tags"), "{out}");
    }

    #[test]
    fn updates_yaml_values_around_comments_and_unicode() {
        let raw = "# فارسی\r\nslug : 'original' # keep this\r\ntags: [old] # and this\r\nparams: {custom: 'value'}\r\n";
        let text = format!("---\r\n{raw}---\r\n\r\nBody");
        let (mut fm, body) = Frontmatter::from_file(&text).unwrap();
        assert_eq!(body, "\r\nBody");
        fm.set_str("slug", "new").unwrap();
        fm.set_list("tags", &["new".into(), "another".into()])
            .unwrap();
        assert_eq!(
            fm.serialize(),
            "---\r\n# فارسی\r\nslug : \"new\" # keep this\r\ntags: [\"new\",\"another\"] # and this\r\nparams: {custom: 'value'}\r\n---\r\n"
        );
    }

    #[test]
    fn replaces_a_block_list_without_removing_a_trailing_comment() {
        let raw = "tags:\n  - first\n  - last # keep\ndraft: true\n";
        let mut fm = Frontmatter::parse(FmFormat::Yaml, raw).unwrap();
        fm.set_list("tags", &["new".into()]).unwrap();
        assert_eq!(fm.source(), "tags:\n  [\"new\"] # keep\ndraft: true\n");
    }

    #[test]
    fn rejects_a_title_patch_when_another_yaml_field_uses_its_anchor() {
        let raw = "title: &name 'Old name' # comment\nparams: {heading: *name}\n";
        let mut fm = Frontmatter::parse(FmFormat::Yaml, raw).unwrap();
        assert!(fm.set_str("title", "New name").is_err());
        assert_eq!(fm.source(), raw);
        assert_eq!(fm.get_str("title").as_deref(), Some("Old name"));
    }

    #[test]
    fn preserves_toml_comments_and_keeps_new_fields_outside_nested_tables() {
        let raw = "# heading\r\ntitle   = 'Old' # trailing\r\n[params]\r\ncustom = 'keep'\r\n";
        let text = format!("+++\r\n{raw}+++\r\nBody");
        let (mut fm, _) = Frontmatter::from_file(&text).unwrap();
        fm.set_str("title", "New").unwrap();
        fm.set_bool("draft", false).unwrap();
        assert_eq!(fm.get_bool("draft"), Some(false));
        assert_eq!(
            fm.serialize(),
            "+++\r\ndraft = false\r\n# heading\r\ntitle   = \"New\" # trailing\r\n[params]\r\ncustom = 'keep'\r\n+++\r\n"
        );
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
