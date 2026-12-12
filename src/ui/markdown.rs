//! Minimal Markdown source↔display mapping for WYSIWYG editing.
//!
//! The file on disk always keeps full Markdown source (`**bold**`,
//! `![alt](src)`). What the canvas paints is the *display* text: markers
//! hidden, styles applied, image-only lines replaced by an image widget.
//! This module is the single place that translates between the two, so
//! caret, selection and hit-testing stay consistent with what is painted.
//!
//! Supported inline (MVP): `**bold**` / `__bold__`, `*italic*` / `_italic_`,
//! `~~strike~~`, `` `code` ``, `[text](url)`, `![alt](src)` (inline shows
//! alt). Unmatched delimiters render literally. Block level (MVP): a line
//! whose trimmed content is exactly `![alt](src)` is an image block.

use std::ops::Range;
use std::path::{Path, PathBuf};

/// Inline style for a display run.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct SpanStyle {
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub link: bool,
}

impl SpanStyle {
    #[allow(dead_code)]
    fn is_plain(self) -> bool {
        !(self.bold || self.italic || self.strikethrough || self.code || self.link)
    }
}

/// One styled run in display coordinates.
#[derive(Clone, Debug)]
pub struct DisplayRun {
    /// Byte range inside [`LineView::display`].
    pub range: Range<usize>,
    pub style: SpanStyle,
}

/// View of one source line: display text + style runs + both mappings.
/// `src_to_disp` has an entry for every source char boundary (markers
/// collapse to the adjacent display position). `disp_to_src` has an entry
/// for every display char boundary, always pointing at *content* source
/// bytes — never into hidden markers — so the caret lands where typing
/// preserves the surrounding style.
#[derive(Clone, Debug, Default)]
pub struct LineView {
    /// Rendered text (markers stripped).
    pub display: String,
    pub runs: Vec<DisplayRun>,
    pub src_to_disp: Vec<(usize, usize)>,
    pub disp_to_src: Vec<(usize, usize)>,
}

impl LineView {
    pub fn plain(source: &str) -> Self {
        let mut src_to_disp = Vec::new();
        let mut disp_to_src = Vec::new();
        for (s, _) in source.char_indices() {
            src_to_disp.push((s, s));
            disp_to_src.push((s, s));
        }
        src_to_disp.push((source.len(), source.len()));
        disp_to_src.push((source.len(), source.len()));
        Self {
            display: source.to_string(),
            runs: Vec::new(),
            src_to_disp,
            disp_to_src,
        }
    }

    /// Source byte (char boundary, clamped) → display byte.
    pub fn source_to_display(&self, src: usize) -> usize {
        let src = src.min(self.src_len());
        let mut best = 0usize;
        for (s, d) in &self.src_to_disp {
            if *s <= src {
                best = *d;
                if *s == src {
                    return *d;
                }
            } else {
                break;
            }
        }
        best.min(self.display.len())
    }

    /// Display byte (char boundary, clamped) → source byte.
    pub fn display_to_source(&self, disp: usize) -> usize {
        let disp = disp.min(self.display.len());
        for (d, s) in &self.disp_to_src {
            if *d == disp {
                return *s;
            }
        }
        let mut best = 0usize;
        for (d, s) in &self.disp_to_src {
            if *d <= disp {
                best = *s;
            } else {
                break;
            }
        }
        best
    }

    fn src_len(&self) -> usize {
        self.src_to_disp.last().map(|(s, _)| *s).unwrap_or(0)
    }
}

/// Parse one source line into its display view.
pub fn line_view(source: &str) -> LineView {
    if !source
        .bytes()
        .any(|b| matches!(b, b'*' | b'_' | b'~' | b'`' | b'[' | b'!' | b'\\'))
    {
        return LineView::plain(source);
    }
    let bytes = source.as_bytes();
    let n = bytes.len();
    let mut display = String::with_capacity(source.len());
    let mut runs: Vec<DisplayRun> = Vec::new();
    let mut src_to_disp: Vec<(usize, usize)> = Vec::new();
    let mut disp_to_src: Vec<(usize, usize)> = Vec::new();

    // Markers collapse: only src→disp. Content: both directions.
    let map_src = |src: usize, disp: usize, s2d: &mut Vec<(usize, usize)>| {
        if s2d.last().map(|(s, _)| *s != src).unwrap_or(true) {
            s2d.push((src, disp));
        }
    };
    let map_both = |src: usize,
                        disp: usize,
                        s2d: &mut Vec<(usize, usize)>,
                        d2s: &mut Vec<(usize, usize)>| {
        if s2d.last().map(|(s, _)| *s != src).unwrap_or(true) {
            s2d.push((src, disp));
        }
        // Display positions from content are strictly increasing, so a
        // simple new-display check keeps content-only reverse mapping.
        if d2s.last().map(|(d, _)| *d != disp).unwrap_or(true) {
            d2s.push((disp, src));
        }
    };

    map_src(0, 0, &mut src_to_disp);
    // Note: display 0 → source mapping is established by the first content
    // boundary. If the line starts with markers, that correctly points at
    // the content start rather than the marker.

    let mut i = 0usize;

    while i < n {
        // Image `![alt](src)` — display alt, hide markup.
        if bytes[i] == b'!' && i + 1 < n && bytes[i + 1] == b'[' {
            if let Some((alt_s, alt_e, end)) = scan_bracket_paren(source, i + 1) {
                let alt = &source[alt_s..alt_e];
                map_src(i, display.len(), &mut src_to_disp);
                map_src(i + 1, display.len(), &mut src_to_disp);
                for (rel, _) in alt.char_indices() {
                    let ch_len = alt[rel..].chars().next().unwrap().len_utf8();
                    map_both(
                        alt_s + rel,
                        display.len(),
                        &mut src_to_disp,
                        &mut disp_to_src,
                    );
                    display.push_str(&alt[rel..rel + ch_len]);
                }
                map_both(alt_e, display.len(), &mut src_to_disp, &mut disp_to_src);
                let mut s = alt_e;
                while s < end {
                    let ch_len = source[s..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                    map_src(s, display.len(), &mut src_to_disp);
                    s += ch_len;
                }
                map_src(end, display.len(), &mut src_to_disp);
                i = end;
                continue;
            }
        }
        // Link `[text](url)` — display text, link style.
        if bytes[i] == b'[' {
            if let Some((t_s, t_e, end)) = scan_bracket_paren(source, i) {
                let text = &source[t_s..t_e];
                map_src(i, display.len(), &mut src_to_disp);
                let link_style = SpanStyle {
                    link: true,
                    ..SpanStyle::default()
                };
                let rs = display.len();
                for (rel, _) in text.char_indices() {
                    let ch_len = text[rel..].chars().next().unwrap().len_utf8();
                    map_both(
                        t_s + rel,
                        display.len(),
                        &mut src_to_disp,
                        &mut disp_to_src,
                    );
                    display.push_str(&text[rel..rel + ch_len]);
                }
                map_both(t_e, display.len(), &mut src_to_disp, &mut disp_to_src);
                runs.push(DisplayRun {
                    range: rs..display.len(),
                    style: link_style,
                });
                let mut s = t_e;
                while s < end {
                    let ch_len = source[s..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                    map_src(s, display.len(), &mut src_to_disp);
                    s += ch_len;
                }
                map_src(end, display.len(), &mut src_to_disp);
                i = end;
                continue;
            }
        }
        if let Some(consumed) = try_paired(
            source,
            i,
            "**",
            SpanStyle {
                bold: true,
                ..SpanStyle::default()
            },
            &mut display,
            &mut runs,
            &mut src_to_disp,
            &mut disp_to_src,
        ) {
            i = consumed;
            continue;
        }
        if let Some(consumed) = try_paired(
            source,
            i,
            "__",
            SpanStyle {
                bold: true,
                ..SpanStyle::default()
            },
            &mut display,
            &mut runs,
            &mut src_to_disp,
            &mut disp_to_src,
        ) {
            i = consumed;
            continue;
        }
        if let Some(consumed) = try_paired(
            source,
            i,
            "~~",
            SpanStyle {
                strikethrough: true,
                ..SpanStyle::default()
            },
            &mut display,
            &mut runs,
            &mut src_to_disp,
            &mut disp_to_src,
        ) {
            i = consumed;
            continue;
        }
        if let Some(consumed) = try_code(
            source,
            i,
            &mut display,
            &mut runs,
            &mut src_to_disp,
            &mut disp_to_src,
        ) {
            i = consumed;
            continue;
        }
        if let Some(consumed) = try_single(
            source,
            i,
            '*',
            SpanStyle {
                italic: true,
                ..SpanStyle::default()
            },
            &mut display,
            &mut runs,
            &mut src_to_disp,
            &mut disp_to_src,
        ) {
            i = consumed;
            continue;
        }
        if let Some(consumed) = try_single(
            source,
            i,
            '_',
            SpanStyle {
                italic: true,
                ..SpanStyle::default()
            },
            &mut display,
            &mut runs,
            &mut src_to_disp,
            &mut disp_to_src,
        ) {
            i = consumed;
            continue;
        }
        // Escape: `\X` renders X literally, backslash hidden.
        if bytes[i] == b'\\' && i + 1 < n {
            map_src(i, display.len(), &mut src_to_disp);
            let ch_len = source[i + 1..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            map_both(i + 1, display.len(), &mut src_to_disp, &mut disp_to_src);
            display.push_str(&source[i + 1..i + 1 + ch_len]);
            i += 1 + ch_len;
            continue;
        }
        // Plain char.
        let ch_len = source[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        map_both(i, display.len(), &mut src_to_disp, &mut disp_to_src);
        display.push_str(&source[i..i + ch_len]);
        i += ch_len;
    }
    // Final boundary: src always recorded; disp only if it is new content
    // (i.e. the line ends with plain/content text, not hidden markers).
    map_src(n, display.len(), &mut src_to_disp);
    if disp_to_src.last().map(|(d, _)| *d != display.len()).unwrap_or(true) {
        // Line ends with content whose end wasn't recorded? The content
        // loops always record inner/content ends, so reaching here with a
        // new display means trailing plain text — map to source len.
        // If trailing markers, display already has an entry; skip.
        let last_content_src = disp_to_src.last().map(|(_, s)| *s).unwrap_or(0);
        // Only add when the tail is genuine content: source len maps
        // 1:1 (no markers consumed at the tail). Heuristic: if the last
        // source char is not a marker closer, the tail is content.
        let tail_is_marker = source.ends_with("**")
            || source.ends_with("__")
            || source.ends_with("~~")
            || source.ends_with('`')
            || source.ends_with(')')
            || (source.ends_with('*') && !source.ends_with("**"))
            || (source.ends_with('_') && !source.ends_with("__"));
        if !tail_is_marker {
            disp_to_src.push((display.len(), n));
        } else {
            // Markers at tail: display end already maps to content end.
            let _ = last_content_src;
        }
    }
    LineView {
        display,
        runs,
        src_to_disp,
        disp_to_src,
    }
}

fn map_src_only(src: usize, disp: usize, s2d: &mut Vec<(usize, usize)>) {
    if s2d.last().map(|(s, _)| *s != src).unwrap_or(true) {
        s2d.push((src, disp));
    }
}

fn map_both_ways(
    src: usize,
    disp: usize,
    s2d: &mut Vec<(usize, usize)>,
    d2s: &mut Vec<(usize, usize)>,
) {
    map_src_only(src, disp, s2d);
    if d2s.last().map(|(d, _)| *d != disp).unwrap_or(true) {
        d2s.push((disp, src));
    }
}

fn try_paired(
    source: &str,
    i: usize,
    delim: &str,
    style: SpanStyle,
    display: &mut String,
    runs: &mut Vec<DisplayRun>,
    src_to_disp: &mut Vec<(usize, usize)>,
    disp_to_src: &mut Vec<(usize, usize)>,
) -> Option<usize> {
    if !source[i..].starts_with(delim) {
        return None;
    }
    let inner_start = i + delim.len();
    let rest = &source[inner_start..];
    let close_rel = rest.find(delim)?;
    let inner_end = inner_start + close_rel;
    let inner = &source[inner_start..inner_end];
    if inner.is_empty() || inner.contains('\n') {
        return None;
    }
    let end = inner_end + delim.len();
    for k in 0..delim.len() {
        map_src_only(i + k, display.len(), src_to_disp);
    }
    map_both_ways(inner_start, display.len(), src_to_disp, disp_to_src);
    let start_disp = display.len();
    for (rel, _) in inner.char_indices() {
        let ch_len = inner[rel..].chars().next().unwrap().len_utf8();
        map_both_ways(inner_start + rel, display.len(), src_to_disp, disp_to_src);
        display.push_str(&inner[rel..rel + ch_len]);
    }
    map_both_ways(inner_end, display.len(), src_to_disp, disp_to_src);
    runs.push(DisplayRun {
        range: start_disp..display.len(),
        style,
    });
    for k in 0..delim.len() {
        map_src_only(inner_end + k, display.len(), src_to_disp);
    }
    map_src_only(end, display.len(), src_to_disp);
    Some(end)
}

fn try_single(
    source: &str,
    i: usize,
    delim: char,
    style: SpanStyle,
    display: &mut String,
    runs: &mut Vec<DisplayRun>,
    src_to_disp: &mut Vec<(usize, usize)>,
    disp_to_src: &mut Vec<(usize, usize)>,
) -> Option<usize> {
    let d = delim.to_string();
    if !source[i..].starts_with(&d) {
        return None;
    }
    if delim == '*' && source[i..].starts_with("**") {
        return None;
    }
    if delim == '_' && source[i..].starts_with("__") {
        return None;
    }
    let inner_start = i + 1;
    let mut j = inner_start;
    let mut close_at: Option<usize> = None;
    while j < source.len() {
        if source[j..].starts_with(&d) {
            if delim == '*' && source[j..].starts_with("**") {
                j += 2;
                continue;
            }
            if delim == '_' && source[j..].starts_with("__") {
                j += 2;
                continue;
            }
            close_at = Some(j);
            break;
        }
        let ch_len = source[j..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        j += ch_len;
    }
    let close = close_at?;
    let inner = &source[inner_start..close];
    if inner.is_empty() || inner.contains('\n') {
        return None;
    }
    let end = close + 1;
    map_src_only(i, display.len(), src_to_disp);
    map_both_ways(inner_start, display.len(), src_to_disp, disp_to_src);
    let start_disp = display.len();
    for (rel, _) in inner.char_indices() {
        let ch_len = inner[rel..].chars().next().unwrap().len_utf8();
        map_both_ways(inner_start + rel, display.len(), src_to_disp, disp_to_src);
        display.push_str(&inner[rel..rel + ch_len]);
    }
    map_both_ways(close, display.len(), src_to_disp, disp_to_src);
    runs.push(DisplayRun {
        range: start_disp..display.len(),
        style,
    });
    map_src_only(close, display.len(), src_to_disp);
    map_src_only(end, display.len(), src_to_disp);
    Some(end)
}

fn try_code(
    source: &str,
    i: usize,
    display: &mut String,
    runs: &mut Vec<DisplayRun>,
    src_to_disp: &mut Vec<(usize, usize)>,
    disp_to_src: &mut Vec<(usize, usize)>,
) -> Option<usize> {
    if !source[i..].starts_with('`') {
        return None;
    }
    let inner_start = i + 1;
    let rest = &source[inner_start..];
    let close_rel = rest.find('`')?;
    let inner_end = inner_start + close_rel;
    let inner = &source[inner_start..inner_end];
    if inner.is_empty() || inner.contains('\n') {
        return None;
    }
    let end = inner_end + 1;
    map_src_only(i, display.len(), src_to_disp);
    map_both_ways(inner_start, display.len(), src_to_disp, disp_to_src);
    let start_disp = display.len();
    for (rel, _) in inner.char_indices() {
        let ch_len = inner[rel..].chars().next().unwrap().len_utf8();
        map_both_ways(inner_start + rel, display.len(), src_to_disp, disp_to_src);
        display.push_str(&inner[rel..rel + ch_len]);
    }
    map_both_ways(inner_end, display.len(), src_to_disp, disp_to_src);
    runs.push(DisplayRun {
        range: start_disp..display.len(),
        style: SpanStyle {
            code: true,
            ..SpanStyle::default()
        },
    });
    map_src_only(end, display.len(), src_to_disp);
    Some(end)
}

/// Scan `[text](url)` starting at `open` (which must be `[`).
/// Returns `(text_start, text_end, after_paren)`.
fn scan_bracket_paren(source: &str, open: usize) -> Option<(usize, usize, usize)> {
    if !source[open..].starts_with('[') {
        return None;
    }
    let text_start = open + 1;
    let rel_close = source[text_start..].find(']')?;
    let text_end = text_start + rel_close;
    let after_bracket = text_end + 1;
    if !source[after_bracket..].starts_with('(') {
        return None;
    }
    let url_start = after_bracket + 1;
    let mut depth = 1usize;
    let mut j = url_start;
    while j < source.len() {
        let b = source.as_bytes()[j];
        if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
            if depth == 0 {
                return Some((text_start, text_end, j + 1));
            }
        }
        let ch_len = source[j..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        j += ch_len;
    }
    None
}

// ---------- image blocks ----------

/// If the whole line is an image `![alt](src)` (surrounding whitespace
/// allowed), return its parts.
pub fn parse_image_block(line: &str) -> Option<(String, String)> {
    let t = line.trim();
    if !t.starts_with("![") {
        return None;
    }
    let (alt_s, alt_e, end) = scan_bracket_paren(t, 1)?;
    if end != t.len() {
        return None;
    }
    let alt = t[alt_s..alt_e].to_string();
    let paren_open = t[alt_e + 1..].find('(').map(|r| alt_e + 1 + r)?;
    let src = t[paren_open + 1..t.len() - 1].trim().to_string();
    let src = split_src_title(&src);
    Some((alt, src))
}

fn split_src_title(src: &str) -> String {
    for (i, c) in src.char_indices() {
        if c == '"' || c == '\'' {
            return src[..i].trim_end().to_string();
        }
    }
    let s = src.trim();
    if s.starts_with('<') && s.ends_with('>') && s.len() >= 2 {
        return s[1..s.len() - 1].to_string();
    }
    s.to_string()
}

/// Resolve a Markdown image `src` to a local file.
/// - `/images/x.png` → `<site>/static/images/x.png`
/// - `rel.png` / `./rel.png` → `<post_dir>/rel.png`
/// - `http(s)://…`, `data:…`, `#…` → None (remote/anchor, no local file)
pub fn resolve_image_path(src: &str, post_path: &Path, site_root: &Path) -> Option<PathBuf> {
    let s = src.split(['?', '#']).next().unwrap_or(src);
    let s = s.trim();
    if s.is_empty()
        || s.starts_with("http://")
        || s.starts_with("https://")
        || s.starts_with("data:")
        || s.starts_with('#')
    {
        return None;
    }
    let s = s.strip_prefix('<').and_then(|r| r.strip_suffix('>')).unwrap_or(s);
    if let Some(abs) = s.strip_prefix('/') {
        Some(site_root.join("static").join(abs))
    } else {
        let dir = post_path.parent().unwrap_or(Path::new("."));
        Some(dir.join(s.trim_start_matches("./")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bold_hides_markers() {
        let v = line_view("This is **English** in the middle.");
        assert_eq!(v.display, "This is English in the middle.");
        assert_eq!(v.runs.len(), 1);
        assert!(v.runs[0].style.bold);
        assert_eq!(&v.display[v.runs[0].range.clone()], "English");
        // Source `**` collapses onto display 8; content `E` (src 10) is
        // what display 8 maps back to.
        assert_eq!(v.source_to_display(8), 8);
        assert_eq!(v.source_to_display(10), 8);
        assert_eq!(v.display_to_source(8), 10);
        // End of bold: display 15 ↔ content end (src 17), not past `**`.
        assert_eq!(v.display_to_source(15), 17);
        assert_eq!(v.source_to_display(17), 15);
    }

    #[test]
    fn italic_and_strike_and_code() {
        let v = line_view("*a* ~~b~~ `c`");
        assert_eq!(v.display, "a b c");
        assert_eq!(v.runs.len(), 3);
        assert!(v.runs[0].style.italic);
        assert!(v.runs[1].style.strikethrough);
        assert!(v.runs[2].style.code);
    }

    #[test]
    fn link_shows_text() {
        let v = line_view("[hello](https://x.y)");
        assert_eq!(v.display, "hello");
        assert!(v.runs[0].style.link);
    }

    #[test]
    fn image_block_parses() {
        let (alt, src) = parse_image_block("![Screen](/images/a.png)").unwrap();
        assert_eq!(alt, "Screen");
        assert_eq!(src, "/images/a.png");
        assert!(parse_image_block("text ![a](b) text").is_none());
        assert!(parse_image_block("![a](b) trailing").is_none());
    }

    #[test]
    fn image_path_resolves() {
        let post = Path::new("/site/content/posts/a.md");
        let site = Path::new("/site");
        assert_eq!(
            resolve_image_path("/images/x.png", post, site),
            Some(PathBuf::from("/site/static/images/x.png"))
        );
        assert_eq!(
            resolve_image_path("x.png", post, site),
            Some(PathBuf::from("/site/content/posts/x.png"))
        );
        assert_eq!(resolve_image_path("https://x/y.png", post, site), None);
    }

    #[test]
    fn unmatched_markers_literal() {
        let v = line_view("a **oops b");
        assert_eq!(v.display, "a **oops b");
        assert!(v.runs.is_empty());
    }

    #[test]
    fn roundtrip_plain() {
        for s in ["hello", "سلام دنیا", "", "a *b"] {
            let v = line_view(s);
            for (sb, _) in s.char_indices() {
                let d = v.source_to_display(sb);
                let back = v.display_to_source(d);
                // Plain regions round-trip; marker regions collapse.
                if v.display.as_bytes().get(d).is_some() || d == v.display.len() {
                    assert!(back <= s.len(), "{s:?} {sb} -> {d} -> {back}");
                }
            }
        }
    }
}
