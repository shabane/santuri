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
//! alt). Block formatting covers ATX headings, list markers, quotes,
//! thematic breaks, fenced code, and standalone images.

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Block {
    #[default]
    Text,
    Heading(u8),
    Quote,
    Bullet,
    Ordered(u32),
    Rule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heading {
    pub line: usize,
    pub column: usize,
    pub level: u8,
    pub text: String,
}

/// In-memory headings in document order, with logical editor coordinates.
pub fn headings(lines: &[String]) -> Vec<Heading> {
    let mut headings = Vec::new();
    let mut paragraph_start = None;
    for (line, kind) in line_kinds(lines).into_iter().enumerate() {
        let source = &lines[line];
        if kind != LineKind::Text
            || source.trim().is_empty()
            || source.starts_with("    ")
            || source.starts_with('\t')
        {
            paragraph_start = None;
            continue;
        }
        let (block, content) = block_content(source);
        if let Block::Heading(level) = block {
            let view = line_view(source);
            let text_byte = view.display_to_source(0).max(content.start);
            headings.push(Heading {
                line,
                column: source[..text_byte].chars().count(),
                level,
                text: view.display,
            });
            paragraph_start = None;
            continue;
        }
        let trimmed = source.trim_matches([' ', '\t']);
        let underline = match trimmed.as_bytes().first() {
            Some(b'=') if trimmed.bytes().all(|byte| byte == b'=') => Some(1),
            Some(b'-') if trimmed.bytes().all(|byte| byte == b'-') => Some(2),
            _ => None,
        };
        if let Some(level) = underline
            && let Some(start) = paragraph_start.take()
        {
            let text = lines[start..line]
                .iter()
                .map(|part| inline_view(part.trim()).display)
                .collect::<Vec<_>>()
                .join(" ");
            headings.push(Heading {
                line: start,
                column: lines[start].chars().take_while(|ch| *ch == ' ').count(),
                level,
                text,
            });
        } else if block == Block::Text && !source.trim_start().starts_with('<') {
            paragraph_start.get_or_insert(line);
        } else {
            paragraph_start = None;
        }
    }
    headings
}

/// View of one source line: display text + style runs + both mappings.
/// `src_to_disp` has an entry for every source char boundary (markers
/// collapse to the adjacent display position). `disp_to_src` has an entry
/// for every display char boundary, always pointing at *content* source
/// bytes — never into hidden markers — so the caret lands where typing
/// preserves the surrounding style.
#[derive(Clone, Debug, Default)]
pub struct LineView {
    /// Rendered text, with markers visible or hidden according to the view.
    pub display: String,
    pub runs: Vec<DisplayRun>,
    pub block: Block,
    /// Bytes of Markdown hard-break syntax at the end of this line.
    pub hard_break: usize,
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
            block: Block::Text,
            hard_break: 0,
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

    /// Map visible content back to source, leaving surrounding delimiters out.
    pub fn source_range(&self, range: Range<usize>) -> Range<usize> {
        let start = self.src_to_disp.partition_point(|&(_, d)| d <= range.start) - 1;
        let end = self.src_to_disp.partition_point(|&(_, d)| d < range.end);
        self.src_to_disp[start].0..self.src_to_disp[end].0
    }
}

/// Keep the source text visible while styling the same content as the hidden view.
pub fn line_view_with_markers(source: &str) -> LineView {
    let hidden = line_view(source);
    let mut visible = LineView::plain(source);
    visible.block = hidden.block;
    visible.runs = hidden
        .runs
        .iter()
        .filter(|run| !run.range.is_empty())
        .map(|run| DisplayRun {
            range: hidden.source_range(run.range.clone()),
            style: run.style,
        })
        .collect();
    visible
}

pub fn hard_break_suffix(source: &str) -> usize {
    let spaces = source.bytes().rev().take_while(|&b| b == b' ').count();
    if spaces >= 2 {
        spaces
    } else if source.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1 {
        1
    } else {
        0
    }
}

pub fn is_blank_line(source: &str) -> bool {
    source.bytes().all(|byte| matches!(byte, b' ' | b'\t'))
}

/// Normal Enter splits top-level prose. Keep indented lines literal because
/// their indentation may belong to a list item or an indented code block.
pub fn is_unindented_prose(source: &str) -> bool {
    !source.is_empty()
        && !source.starts_with([' ', '\t'])
        && block_content(source).0 == Block::Text
}

/// Render a text line and retain the source offsets for a hidden hard break.
pub fn document_line_view(source: &str, show_markers: bool, has_next: bool) -> LineView {
    let hard_break = if has_next && block_content(source).0 == Block::Text {
        hard_break_suffix(source)
    } else {
        0
    };
    let end = source.len() - hard_break;
    let mut view = if show_markers {
        line_view_with_markers(source)
    } else {
        let mut view = line_view(&source[..end]);
        view.src_to_disp
            .extend((end + 1..=source.len()).map(|i| (i, view.display.len())));
        view
    };
    view.hard_break = hard_break;
    view
}

/// Parse one source line into its display view.
pub fn line_view(source: &str) -> LineView {
    let (block, content) = block_content(source);
    let mut view = inline_view(&source[content.clone()]);
    view.block = block;
    if block == Block::Text {
        return view;
    }

    // Keep source edit positions for the stripped prefix and suffix.
    for (s, _) in &mut view.src_to_disp {
        *s += content.start;
    }
    for (_, s) in &mut view.disp_to_src {
        *s += content.start;
    }
    view.src_to_disp.splice(
        ..0,
        source[..content.start].char_indices().map(|(i, _)| (i, 0)),
    );
    view.src_to_disp.extend(
        source[content.end..]
            .char_indices()
            .skip(1)
            .map(|(i, _)| (content.end + i, view.display.len())),
    );
    if content.end < source.len() {
        view.src_to_disp.push((source.len(), view.display.len()));
    }
    view
}

/// Identify a block and the byte range of its Markdown content.
pub fn block_content(source: &str) -> (Block, Range<usize>) {
    let line = source.trim_start_matches(' ');
    let indent = source.len() - line.len();
    let end = source.len();
    if indent > 3 || line.is_empty() {
        return (Block::Text, 0..end);
    }
    let first = line.as_bytes()[0];
    if matches!(first, b'-' | b'*' | b'_') {
        let marks = line.bytes().filter(|b| !matches!(b, b' ' | b'\t'));
        if marks.clone().count() >= 3 && marks.into_iter().all(|b| b == first) {
            return (Block::Rule, end..end);
        }
    }

    let has_gap = |offset| matches!(line.as_bytes().get(offset), None | Some(b' ' | b'\t'));
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let (block, marker_len) = if (1..=6).contains(&hashes) && has_gap(hashes) {
        (Block::Heading(hashes as u8), hashes)
    } else if first == b'>' {
        (Block::Quote, 1)
    } else if matches!(first, b'-' | b'+' | b'*') && has_gap(1) {
        (Block::Bullet, 1)
    } else if (1..=9).contains(&digits)
        && matches!(line.as_bytes().get(digits), Some(b'.' | b')'))
        && has_gap(digits + 1)
    {
        (Block::Ordered(line[..digits].parse().unwrap()), digits + 1)
    } else {
        return (Block::Text, 0..end);
    };

    let after_marker = &line[marker_len..];
    let content = after_marker.trim_start_matches([' ', '\t']);
    let start = end - content.len();
    if matches!(block, Block::Heading(_)) {
        let trimmed = content.trim_end_matches([' ', '\t']);
        let before_hashes = trimmed.trim_end_matches('#');
        if before_hashes.len() < trimmed.len()
            && (before_hashes.is_empty() || before_hashes.ends_with([' ', '\t']))
        {
            return (
                block,
                start..start + before_hashes.trim_end_matches([' ', '\t']).len(),
            );
        }
        return (block, start..start + trimmed.len());
    }
    (block, start..end)
}

fn inline_view(source: &str) -> LineView {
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
        // Images, including clickable images, display their alt text inline.
        if source[i..].starts_with("![") || source[i..].starts_with("[![") {
            if let Some((alt_s, alt_e, _, end)) = image_range(source, i) {
                let alt = &source[alt_s..alt_e];
                for (offset, _) in source[i..alt_s].char_indices() {
                    map_src(i + offset, display.len(), &mut src_to_disp);
                }
                let mut chars = alt.char_indices().peekable();
                while let Some((mut rel, mut ch)) = chars.next() {
                    if ch == '\\' && chars.peek().is_some_and(|(_, next)| next.is_ascii_punctuation()) {
                        map_src(alt_s + rel, display.len(), &mut src_to_disp);
                        (rel, ch) = chars.next().unwrap();
                    }
                    map_both(
                        alt_s + rel,
                        display.len(),
                        &mut src_to_disp,
                        &mut disp_to_src,
                    );
                    display.push(ch);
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
                let mut chars = text.char_indices().peekable();
                while let Some((mut rel, mut ch)) = chars.next() {
                    if ch == '\\' && chars.peek().is_some_and(|(_, next)| next.is_ascii_punctuation()) {
                        map_src(t_s + rel, display.len(), &mut src_to_disp);
                        (rel, ch) = chars.next().unwrap();
                    }
                    map_both(
                        t_s + rel,
                        display.len(),
                        &mut src_to_disp,
                        &mut disp_to_src,
                    );
                    display.push(ch);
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
        block: Block::Text,
        hard_break: 0,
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

/// Build an inline Markdown link while keeping brackets in the text and
/// parentheses in the URL from ending the link early.
pub fn format_link(label: &str, address: &str) -> String {
    let mut link = String::from("[");
    let mut label = label.chars().peekable();
    while let Some(ch) = label.next() {
        if ch == '\\' && let Some(literal) = label.next_if(char::is_ascii_punctuation) {
            link.push(ch);
            link.push(literal);
            continue;
        }
        if matches!(ch, '[' | ']' | '\\') {
            link.push('\\');
        }
        link.push(ch);
    }
    link.push_str("](");
    for ch in address.chars() {
        match ch {
            ' ' => link.push_str("%20"),
            '(' | ')' | '\\' | '<' | '>' => {
                link.push('\\');
                link.push(ch);
            }
            _ => link.push(ch),
        }
    }
    link.push(')');
    link
}

/// Scan `[text](url)` starting at `open` (which must be `[`).
/// Returns `(text_start, text_end, after_paren)`.
fn scan_bracket_paren(source: &str, open: usize) -> Option<(usize, usize, usize)> {
    if !source[open..].starts_with('[') {
        return None;
    }
    let text_start = open + 1;
    let mut label = source[text_start..].char_indices().peekable();
    let text_end = loop {
        let (offset, ch) = label.next()?;
        if ch == '\\' && label.peek().is_some_and(|(_, next)| next.is_ascii_punctuation()) {
            label.next();
        } else if ch == ']' {
            break text_start + offset;
        }
    };
    let after_bracket = text_end + 1;
    if !source[after_bracket..].starts_with('(') {
        return None;
    }
    let end = scan_link_destination(source, after_bracket)?;
    Some((text_start, text_end, end))
}

fn scan_link_destination(source: &str, open: usize) -> Option<usize> {
    if source.as_bytes().get(open) != Some(&b'(') {
        return None;
    }
    let url_start = open + 1;
    let mut depth = 1usize;
    let mut j = url_start;
    let mut quoted = None;
    while j < source.len() {
        let b = source.as_bytes()[j];
        if b == b'\\' && source.as_bytes().get(j + 1).is_some_and(u8::is_ascii_punctuation) {
            j += 2;
            continue;
        } else if let Some(quote) = quoted {
            if b == quote {
                quoted = None;
            }
        } else if (b == b'\'' || b == b'"')
            && j > url_start
            && source.as_bytes()[j - 1].is_ascii_whitespace()
            && depth == 1
        {
            quoted = Some(b);
        } else if b == b'<' && j == url_start {
            quoted = Some(b'>');
        } else if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
            if depth == 0 {
                return Some(j + 1);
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
    let detail = image_details(line)?;
    Some((detail.alt, detail.src))
}

/// Alt-text range, end of the image, and end of its optional link wrapper.
fn image_range(source: &str, start: usize) -> Option<(usize, usize, usize, usize)> {
    let wrapped = source[start..].starts_with("[![");
    let image = start + usize::from(wrapped);
    if !source[image..].starts_with("![") {
        return None;
    }
    let (alt_s, alt_e, inner) = scan_bracket_paren(source, image + 1)?;
    let end = if wrapped {
        if source.as_bytes().get(inner) != Some(&b']') {
            return None;
        }
        scan_link_destination(source, inner + 1)?
    } else {
        inner
    };
    Some((alt_s, alt_e, inner, end))
}

pub struct ImageDetails {
    pub alt: String,
    pub src: String,
    pub title: Option<String>,
    pub link: Option<String>,
}

pub fn image_details(line: &str) -> Option<ImageDetails> {
    let t = line.trim();
    let (alt_s, alt_e, inner, end) = image_range(t, 0)?;
    if end != t.len() {
        return None;
    }
    let (src, title) = split_image_target(&t[alt_e + 2..inner - 1]);
    let link = (inner < end).then(|| split_image_target(&t[inner + 2..end - 1]).0);
    Some(ImageDetails {
        alt: unescape_punctuation(&t[alt_s..alt_e]),
        src,
        title,
        link,
    })
}

pub fn image_markdown(alt: &str, src: &str, title: Option<&str>, href: Option<&str>) -> String {
    let mut escaped_alt = String::new();
    for ch in alt.chars() {
        if matches!(ch, '\\' | '[' | ']' | '*' | '_' | '`' | '~' | '!' | '&' | '<' | '>') {
            escaped_alt.push('\\');
        }
        escaped_alt.push(ch);
    }
    let mut body = format_link(&escaped_alt, src);
    if let Some(title) = title.filter(|title| !title.is_empty()) {
        body.pop();
        body.push_str(" \"");
        for ch in title.chars() {
            if matches!(ch, '\\' | '"') {
                body.push('\\');
            }
            body.push(ch);
        }
        body.push_str("\")");
    }
    match href {
        Some(href) => {
            // Build the href using the same escaping as ordinary links.
            let link = format_link("", href);
            format!("[!{body}{}", &link[1..])
        }
        None => format!("!{body}"),
    }
}

/// Fenced-code-block role of one source line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    /// Everything outside fenced code (normal Markdown text).
    Text,
    /// Opening fence line, e.g. ```` ```bash ````.
    FenceOpen,
    /// A line inside a fenced code block.
    Code,
    /// Closing fence line, e.g. ```` ``` ````.
    FenceClose,
}

/// Fence marker details: the marker char, its run length and the info
/// string (language), which is empty on closing fences.
#[derive(Clone, Debug, PartialEq)]
pub struct Fence {
    pub marker: char,
    pub len: usize,
    pub lang: String,
}

/// Parse a fence line (trimmed): 3+ backticks or tildes, optional info.
pub fn parse_fence(line: &str) -> Option<Fence> {
    let t = line.trim();
    let marker = t.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let len = t.chars().take_while(|c| *c == marker).count();
    if len < 3 {
        return None;
    }
    let lang = t[len..].trim().to_string();
    Some(Fence { marker, len, lang })
}

/// Classify every line as fence / code / text. Unclosed fences run to EOF
/// (CommonMark behaviour), so a half-typed block never flips back to text.
pub fn line_kinds(lines: &[String]) -> Vec<LineKind> {
    let mut out = vec![LineKind::Text; lines.len()];
    let mut i = 0;
    while i < lines.len() {
        let Some(open) = parse_fence(&lines[i]) else {
            i += 1;
            continue;
        };
        out[i] = LineKind::FenceOpen;
        let mut j = i + 1;
        while j < lines.len() {
            if let Some(close) = parse_fence(&lines[j])
                && close.marker == open.marker
                && close.len >= open.len
                && close.lang.is_empty()
            {
                break;
            }
            out[j] = LineKind::Code;
            j += 1;
        }
        if j < lines.len() {
            out[j] = LineKind::FenceClose;
            i = j + 1;
        } else {
            i = j;
        }
    }
    out
}

fn unescape_punctuation(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek().is_some_and(char::is_ascii_punctuation) {
            out.push(chars.next().unwrap());
        } else {
            out.push(ch);
        }
    }
    out
}

fn split_image_target(text: &str) -> (String, Option<String>) {
    let text = text.trim();
    if let Some(angle) = text.strip_prefix('<')
        && let Some((src, rest)) = angle.split_once('>')
    {
        return (unescape_punctuation(src), image_title(rest));
    }
    for (byte, ch) in text.char_indices() {
        if ch.is_ascii_whitespace() {
            if let Some(title) = image_title(&text[byte..]) {
                return (unescape_punctuation(&text[..byte]), Some(title));
            }
        }
    }
    (unescape_punctuation(text), None)
}

fn image_title(text: &str) -> Option<String> {
    let text = text.trim();
    let quote = text.chars().next()?;
    if !matches!(quote, '\'' | '"' | '(') {
        return None;
    }
    let end = if quote == '(' { ')' } else { quote };
    text[1..].strip_suffix(end).map(unescape_punctuation)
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
    fn link_preserves_brackets_in_text_and_parentheses_in_the_address() {
        let link = format_link("راهنما [پیوست]", "https://example.com/a (b)");
        assert_eq!(link, r"[راهنما \[پیوست\]](https://example.com/a%20\(b\))");
        let view = line_view(&link);
        assert_eq!(view.display, "راهنما [پیوست]");
        assert_eq!(view.runs.len(), 1);
        assert!(view.runs[0].style.link);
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
    fn fences_classify_code_inside_only() {
        let lines: Vec<String> = ["intro", "```bash", "unzip <file>", "```", "outro"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            line_kinds(&lines),
            vec![
                LineKind::Text,
                LineKind::FenceOpen,
                LineKind::Code,
                LineKind::FenceClose,
                LineKind::Text,
            ]
        );
    }

    #[test]
    fn unclosed_fence_runs_to_eof() {
        let lines: Vec<String> = ["```", "still code", "  ```not a close"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            line_kinds(&lines),
            vec![
                LineKind::FenceOpen,
                LineKind::Code,
                LineKind::Code,
            ]
        );
    }

    #[test]
    fn fence_needs_three_markers() {
        assert!(parse_fence("``code``").is_none());
        assert!(parse_fence("text ```").is_none());
        let f = parse_fence("```bash").unwrap();
        assert_eq!((f.marker, f.len, f.lang.as_str()), ('`', 3, "bash"));
        assert_eq!(parse_fence("~~~~").unwrap().lang, "");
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
    fn linked_image_preserves_image_metadata_and_original_file() {
        let line = image_markdown("طلوع [دماوند]", "a%20b.png", Some("نما \"۱\")"), Some("a%20b.png"));
        let details = image_details(&line).unwrap();
        assert_eq!(details.alt, "طلوع [دماوند]");
        assert_eq!(details.src, "a%20b.png");
        assert_eq!(details.title.as_deref(), Some("نما \"۱\")"));
        assert_eq!(details.link.as_deref(), Some("a%20b.png"));
        assert_eq!(line_view(&line).display, "طلوع [دماوند]");
    }

    #[test]
    fn outline_uses_logical_heading_positions_and_skips_code() {
        let lines = ["## **تیتر**", "", "```md", "## Code", "```", "", "تیتر", "دوم", "---", "", "---", "    # sample", "# تیتر"]
            .map(str::to_string);
        let entries = headings(&lines);
        let list: Vec<_> = entries.iter().map(|h| (h.line, h.level, h.text.as_str())).collect();
        assert_eq!(list, [(0, 2, "تیتر"), (6, 2, "تیتر دوم"), (12, 1, "تیتر")]);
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

    #[test]
    fn visible_markers_preserve_inline_styles_and_source_offsets() {
        let source = r"**پررنگ**_کج_ ~~خط~~ `*literal*` [link](https://example.com) \*plain\*";
        let view = line_view_with_markers(source);
        assert_eq!(view.display, source);
        let styled: Vec<_> = view
            .runs
            .iter()
            .map(|run| (&view.display[run.range.clone()], run.style))
            .collect();
        assert_eq!(
            styled.iter().map(|(text, _)| *text).collect::<Vec<_>>(),
            ["پررنگ", "کج", "خط", "*literal*", "link"],
        );
        assert!(styled[0].1.bold);
        assert!(styled[1].1.italic);
        assert!(styled[2].1.strikethrough);
        assert!(styled[3].1.code);
        assert!(styled[4].1.link);
        for (byte, _) in source.char_indices() {
            assert_eq!(view.display_to_source(byte), byte);
            assert_eq!(view.source_to_display(byte), byte);
        }
    }
    #[test]
    fn block_views_hide_markers_without_moving_source_offsets() {
        for (source, content, block) in [
            ("## **تیتر** ##", "تیتر", Block::Heading(2)),
            ("# Heading", "Heading", Block::Heading(1)),
            ("-  Item", "Item", Block::Bullet),
            ("> نقل‌قول", "نقل‌قول", Block::Quote),
            ("1. First", "First", Block::Ordered(1)),
            ("---", "", Block::Rule),
        ] {
            let hidden = line_view(source);
            assert_eq!(hidden.display, content, "{source}");
            assert_eq!(hidden.block, block);
            let visible = line_view_with_markers(source);
            assert_eq!(visible.display, source);
            assert_eq!(visible.block, block);
            let start = source.find(content).unwrap();
            assert_eq!(hidden.source_to_display(start), 0);
            if !content.is_empty() {
                assert_eq!(
                    hidden.source_range(0..content.len()),
                    start..start + content.len()
                );
            }
        }
        assert_eq!(line_view("#tag").display, "#tag");
        assert_eq!(line_view(r"\> literal").display, "> literal");
    }
}
