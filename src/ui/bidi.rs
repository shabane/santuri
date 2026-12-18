//! Bidirectional text layout for the editor.
//!
//! Native shapers position RTL glyphs visually. Use their glyph positions
//! for hit testing and paint the shaped line intact. For the test shaper,
//! which lays glyphs out in logical order, reorder the shaped graphemes.
//! Caret, selection, and hit testing share the resulting visual geometry.
//!
//! Base direction (for alignment) still comes from `is_rtl_line`
//! (first-strong-character rule); this module handles order *within* lines.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use gpui::{LineLayout, Pixels, ShapedLine, SharedString, TextRun, WindowTextSystem, px};
use std::sync::Arc;
use unicode_bidi::{BidiClass, Level, bidi_class};

/// True for characters in RTL script blocks (Hebrew, Arabic and friends).
/// Single source of truth shared with the base-direction heuristic in
/// `editor::is_rtl_line` (which applies the first-strong-character rule).
pub(crate) fn is_rtl_char(ch: char) -> bool {
    matches!(bidi_class(ch), BidiClass::R | BidiClass::AL)
}

pub(crate) fn is_rtl_paragraph(text: &str) -> bool {
    first_strong_is_rtl(text.chars())
}

pub(crate) fn first_strong_is_rtl(mut chars: impl Iterator<Item = char>) -> bool {
    chars
        .find_map(|ch| match bidi_class(ch) {
            BidiClass::R | BidiClass::AL => Some(true),
            BidiClass::L => Some(false),
            _ => None,
        })
        .unwrap_or(false)
}

/// One paintable piece of a visual row, in visual (left→right) order.
#[derive(Clone, Debug)]
pub struct VisualPiece {
    /// Logical byte range inside the row text this piece covers.
    pub byte_range: Range<usize>,
    /// Visual x of the piece start, relative to the row's left edge.
    pub x: Pixels,
    /// Advance width of the piece.
    pub width: Pixels,
    /// True when the piece reads right-to-left on screen (a grapheme of
    /// an RTL run). Determines which visual edge a logical boundary maps to.
    pub rtl: bool,
}

#[derive(Clone, Debug, Default)]
pub struct VisualRow {
    pub pieces: Vec<VisualPiece>,
    pub width: Pixels,
}

/// Split `row_text` (one wrap row, no newlines) into visual-order pieces.
///
/// `x_for_index` maps a row-local byte offset to its logical x (monotonic,
/// as produced by GPUI shaping). Pieces tile the row left→right in paint
/// order; RTL runs contribute grapheme clusters in reverse logical order.
/// Every piece is exactly one grapheme cluster, so hit-testing and caret
/// placement stay byte-exact for both directions.
///
/// Widths come from `x_for_index` diffs; for production painting prefer
/// [`shaped_visual_pieces`], which uses the real shaped advances instead
/// of assuming monotonic glyph positions.
#[allow(dead_code)]
pub fn layout_visual_row<F>(row_text: &str, x_for_index: &F) -> VisualRow
where
    F: Fn(usize) -> Pixels,
{
    let order = visual_order(row_text, None);
    if order.is_empty() {
        return VisualRow {
            pieces: Vec::new(),
            width: px(0.0),
        };
    }
    layout_with_widths(&order, &|s, e| width_between(x_for_index, s, e))
}

/// Visual slots of `row_text` in paint (left→right) order: grapheme
/// clusters of each UAX#9 visual run, reversed inside RTL runs.
/// Pure-LTR text (or bidi with no usable runs) yields logical order.
fn visual_order(row_text: &str, paragraph_rtl: Option<bool>) -> Vec<(Range<usize>, bool)> {
    if row_text.is_empty() {
        return Vec::new();
    }
    // Fast path: no RTL characters — graphemes in logical order.
    if paragraph_rtl != Some(true) && !row_text.chars().any(is_rtl_char) {
        return grapheme_ranges(row_text, 0)
            .into_iter()
            .map(|(s, e)| (s..e, false))
            .collect();
    }

    let level = paragraph_rtl.map(|rtl| if rtl { Level::rtl() } else { Level::ltr() });
    let bidi = unicode_bidi::BidiInfo::new(row_text, level);
    if bidi.paragraphs.is_empty() {
        return grapheme_ranges(row_text, 0)
            .into_iter()
            .map(|(s, e)| (s..e, false))
            .collect();
    }
    let para = &bidi.paragraphs[0];
    let (levels, runs) = bidi.visual_runs(para, 0..row_text.len());

    let graphemes = grapheme_ranges(row_text, 0);
    let mut order = Vec::with_capacity(graphemes.len());
    for run in runs {
        let start = graphemes.partition_point(|(start, _)| *start < run.start);
        let end = graphemes.partition_point(|(start, _)| *start < run.end);
        let clusters = &graphemes[start..end];
        let rtl = levels.get(run.start).is_some_and(|level| level.is_rtl());
        let piece = |&(start, end)| (start..end, rtl);
        if rtl {
            order.extend(clusters.iter().rev().map(piece));
        } else {
            order.extend(clusters.iter().map(piece));
        }
    }
    // If bidi produced nothing usable (e.g. all-neutrals edge case),
    // fall back to plain LTR graphemes so rendering stays total.
    if order.is_empty() {
        return grapheme_ranges(row_text, 0)
            .into_iter()
            .map(|(s, e)| (s..e, false))
            .collect();
    }
    order
}

/// Lay visual `order` slots left→right, measuring each with `width_fn`.
fn layout_with_widths(
    order: &[(Range<usize>, bool)],
    width_fn: &dyn Fn(usize, usize) -> Pixels,
) -> VisualRow {
    let mut pieces = Vec::with_capacity(order.len());
    let mut x = px(0.0);
    for (range, rtl) in order {
        let w = width_fn(range.start, range.end);
        pieces.push(VisualPiece {
            byte_range: range.clone(),
            x,
            width: w,
            rtl: *rtl,
        });
        x = x + w;
    }
    VisualRow { pieces, width: x }
}

#[allow(dead_code)]
fn width_between<F>(x_for_index: &F, start: usize, end: usize) -> Pixels
where
    F: Fn(usize) -> Pixels,
{
    if end <= start {
        return px(0.0);
    }
    let a = x_for_index(start);
    let b = x_for_index(end);
    if b > a { b - a } else { a - b }
}

/// Grapheme-cluster byte ranges of `s` (already offset by `base`).
fn grapheme_ranges(s: &str, base: usize) -> Vec<(usize, usize)> {
    use unicode_segmentation::UnicodeSegmentation;
    s.grapheme_indices(true)
        .map(|(i, g)| (base + i, base + i + g.len()))
        .collect()
}

pub fn caret_x(row: &VisualRow, byte: usize) -> Pixels {
    caret_x_near(row, byte, None)
}

/// A boundary between RTL and LTR runs can have two visual positions.
/// Keep the edge closest to the pointer or the previous keyboard step.
pub fn caret_x_near(row: &VisualRow, byte: usize, preferred: Option<Pixels>) -> Pixels {
    let mut edges = row
        .pieces
        .iter()
        .filter(|piece| (piece.byte_range.start..=piece.byte_range.end).contains(&byte))
        .map(|piece| piece_x(piece, byte));
    match preferred {
        Some(x) => edges.min_by(|a, b| (*a - x).abs().as_f32().total_cmp(&(*b - x).abs().as_f32())),
        None => edges.next(),
    }
    .unwrap_or(row.width)
}

pub fn visual_step(row: &VisualRow, x: Pixels, right: bool) -> Option<(usize, Pixels, bool)> {
    let tolerance = px(0.01);
    let piece = if right {
        row.pieces
            .iter()
            .find(|p| p.width > tolerance && p.x + p.width > x + tolerance)
    } else {
        row.pieces
            .iter()
            .rev()
            .find(|p| p.width > tolerance && p.x < x - tolerance)
    }?;
    let edge = if right {
        piece.x + piece.width
    } else {
        piece.x
    };
    let byte = if right != piece.rtl {
        piece.byte_range.end
    } else {
        piece.byte_range.start
    };
    Some((byte, edge, piece.rtl))
}

/// Map a row-local visual x back to a logical byte offset.
/// Edges are considered in paint order; on exact ties `prefer_next`
/// picks the visually-right edge.
pub fn byte_for_x(row: &VisualRow, x: Pixels, prefer_next: bool) -> usize {
    if let Some(piece) = row.pieces.iter().find(|p| p.x < x && x < p.x + p.width) {
        let midpoint = piece.x + piece.width / 2.0;
        let right = x > midpoint || (x == midpoint && prefer_next);
        return if right != piece.rtl {
            piece.byte_range.end
        } else {
            piece.byte_range.start
        };
    }
    let mut best_byte = 0usize;
    let mut best_dist: Option<Pixels> = None;
    let mut consider = |byte: usize, edge: Pixels| {
        let dist = if x > edge { x - edge } else { edge - x };
        let better = match best_dist {
            None => true,
            Some(d) => dist < d || (prefer_next && dist == d),
        };
        if better {
            best_dist = Some(dist);
            best_byte = byte;
        }
    };
    for p in &row.pieces {
        if p.rtl {
            // Logical start is the right edge, logical end the left edge.
            consider(p.byte_range.end, p.x);
            consider(p.byte_range.start, p.x + p.width);
        } else {
            consider(p.byte_range.start, p.x);
            consider(p.byte_range.end, p.x + p.width);
        }
    }
    best_byte
}

/// Visual x-ranges (row-local) covered by the logical selection
/// `[sel_start, sel_end)` in row-local bytes. One quad per intersecting
/// piece; partial grapheme overlap interpolates like [`caret_x`].
pub fn selection_quads(row: &VisualRow, sel_start: usize, sel_end: usize) -> Vec<(Pixels, Pixels)> {
    let (mut lo, mut hi) = (sel_start.min(sel_end), sel_start.max(sel_end));
    lo = lo.min(row_len(row));
    hi = hi.min(row_len(row));
    if lo >= hi {
        return Vec::new();
    }
    let mut out = Vec::new();
    for p in &row.pieces {
        let (s, e) = (p.byte_range.start, p.byte_range.end);
        if e <= lo || s >= hi {
            continue;
        }
        let a = lo.max(s);
        let b = hi.min(e);
        let xa = piece_x(p, a);
        let xb = piece_x(p, b);
        out.push((xa.min(xb), xa.max(xb)));
    }
    out
}

fn row_len(row: &VisualRow) -> usize {
    row.pieces
        .iter()
        .map(|p| p.byte_range.end)
        .max()
        .unwrap_or(0)
}

fn piece_x(p: &VisualPiece, byte: usize) -> Pixels {
    let (s, e) = (p.byte_range.start, p.byte_range.end);
    if e == s {
        return p.x;
    }
    let b = byte.clamp(s, e);
    let f = (b - s) as f32 / (e - s) as f32;
    p.x + p.width * if p.rtl { 1.0 - f } else { f }
}

/// Split an already-shaped row into paintable pieces in visual order.
///
/// Returns the [`VisualRow`] geometry plus one [`ShapedLine`] per visual
/// piece, aligned with `row.pieces` (same order, same byte ranges).
/// Pieces preserve already-shaped glyphs — splitting only redistributes
/// them via [`ShapedLine::cursor`], never re-shapes.
///
/// Geometry uses the real shaped advances (from the cursor pieces), not
/// `x_for_index` diffs, so paint positions always match the glyphs even
/// if a multi-run shaping ever lays glyphs out non-monotonically.
/// Paint-ready visual layout of one shaped row.
///
/// Two engines exist in practice:
/// - the real (production) cosmic shaping lays RTL glyphs in *logical* run
///   order but with *visual* x positions (`x_for_index` decreases over RTL
/// runs, verified against the real renderer),
/// - the test `NoopTextSystem` fakes uniform increasing positions.
///
/// Reordering pieces is only needed for the fake engine. When the shaped
/// line already carries visual positions (any decreasing byte→x span), the
/// whole line paints unmodified via [`VisualPaint::raw`]; caret/selection
/// geometry still flows through the per-grapheme `vrow` tiles below.
#[derive(Debug)]
pub struct VisualPaint {
    /// Grapheme tiles in visual order (caret/hit-test/selection geometry).
    pub vrow: VisualRow,
    /// Paint pieces matching `vrow.pieces`, unless `raw` paints instead.
    pub pieces: Vec<ShapedLine>,
    /// When the engine already produced visual positions, this is the whole
    /// unmodified line — paint it exactly once instead of the pieces.
    pub raw: Option<ShapedLine>,
}

/// Use shaped glyph positions for hit testing on a line already in visual
/// order. A glyph cluster can span multiple graphemes (e.g. a ligature);
/// share that cluster's advance between those graphemes.
fn shaped_visual_row(shaped: &ShapedLine, paragraph_rtl: Option<bool>) -> VisualRow {
    let order = visual_order(&shaped.text, paragraph_rtl);
    let graphemes = grapheme_ranges(&shaped.text, 0);
    let mut cluster_lefts = BTreeMap::<usize, Pixels>::new();
    for glyph in shaped.runs.iter().flat_map(|run| run.glyphs.iter()) {
        let i = graphemes.partition_point(|(start, _)| *start <= glyph.index);
        let start = graphemes[i - 1].0;
        cluster_lefts
            .entry(start)
            .and_modify(|left| *left = (*left).min(glyph.position.x))
            .or_insert(glyph.position.x);
    }

    let mut slots = Vec::with_capacity(order.len());
    for (range, rtl) in order {
        let cluster = cluster_lefts
            .range(..=range.start)
            .next_back()
            .or_else(|| cluster_lefts.first_key_value())
            .map(|(&start, &x)| (start, x));
        slots.push((range, rtl, cluster));
    }

    let width = shaped.width();
    let mut pieces = Vec::with_capacity(slots.len());
    let mut clusters = slots.chunk_by(|a, b| a.2 == b.2).peekable();
    let mut left = px(0.0);
    while let Some(cluster) = clusters.next() {
        let right = clusters
            .peek()
            .and_then(|next| next[0].2.map(|(_, x)| x))
            .unwrap_or(width)
            .clamp(left, width);
        let advance = (right - left) / cluster.len() as f32;
        for (i, (range, rtl, _)) in cluster.iter().enumerate() {
            pieces.push(VisualPiece {
                byte_range: range.clone(),
                x: left + advance * i as f32,
                width: advance,
                rtl: *rtl,
            });
        }
        left = right;
    }
    VisualRow { width, pieces }
}

/// Keep the paragraph direction on a wrapped row that starts with a
/// different script. The direction mark is only an input to shaping.
pub fn layout_in_paragraph(
    system: &WindowTextSystem,
    text: SharedString,
    size: Pixels,
    runs: &[TextRun],
    rtl: bool,
) -> Arc<LineLayout> {
    if text.is_empty() || is_rtl_paragraph(&text) == rtl {
        return system.layout_line(text, size, runs, None);
    }

    let mark = if rtl { '\u{200f}' } else { '\u{200e}' };
    let len = mark.len_utf8();
    let mut marked_runs = Vec::with_capacity(runs.len() + 1);
    marked_runs.push(TextRun {
        len,
        ..runs[0].clone()
    });
    marked_runs.extend_from_slice(runs);
    let marked = SharedString::from(format!("{mark}{text}"));
    let layout = system.layout_line(marked, size, &marked_runs, None);
    Arc::new(LineLayout {
        font_size: layout.font_size,
        width: layout.width,
        ascent: layout.ascent,
        descent: layout.descent,
        len: text.len(),
        runs: layout
            .runs
            .iter()
            .filter_map(|run| {
                let glyphs: gpui::ShapedGlyphs = run
                    .glyphs
                    .iter()
                    .filter(|glyph| glyph.index >= len)
                    .cloned()
                    .map(|mut glyph| {
                        glyph.index -= len;
                        glyph
                    })
                    .collect();
                (!glyphs.is_empty()).then_some(gpui::ShapedRun {
                    font_id: run.font_id,
                    glyphs,
                })
            })
            .collect(),
    })
}

pub fn shape_in_paragraph(
    system: &WindowTextSystem,
    text: SharedString,
    size: Pixels,
    runs: &[TextRun],
    rtl: bool,
) -> ShapedLine {
    let mut shaped = system.shape_line(text.clone(), size, runs, None);
    if !text.is_empty() && rtl != is_rtl_paragraph(&text) {
        *shaped = layout_in_paragraph(system, text, size, runs, rtl);
    }
    shaped
}

pub fn shaped_visual_pieces(shaped: &ShapedLine) -> VisualPaint {
    shaped_visual_pieces_in_paragraph(shaped, None)
}

pub fn shaped_visual_pieces_in_paragraph(
    shaped: &ShapedLine,
    paragraph_rtl: Option<bool>,
) -> VisualPaint {
    let text: &str = &shaped.text;
    // The test shaper emits glyphs in logical order with increasing x.
    // Native shapers already position RTL glyphs visually. Look at the
    // glyphs directly: `x_for_index` assumes ascending source byte indices.
    let mut previous = None;
    let already_visual = (paragraph_rtl == Some(true) || text.chars().any(is_rtl_char))
        && shaped
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter())
            .any(|glyph| {
                let current = (glyph.index, glyph.position.x);
                previous.replace(current).is_some_and(|(index, x)| {
                    glyph.index < index || (glyph.index > index && glyph.position.x < x - px(0.5))
                })
            });
    if already_visual {
        return VisualPaint {
            vrow: shaped_visual_row(shaped, paragraph_rtl),
            pieces: Vec::new(),
            raw: Some(shaped.clone()),
        };
    }
    let order = visual_order(text, paragraph_rtl);
    if order.is_empty() {
        return VisualPaint {
            vrow: VisualRow {
                pieces: Vec::new(),
                width: px(0.0),
            },
            pieces: Vec::new(),
            raw: None,
        };
    }
    // Logical tiling: every visual slot boundary in sorted order.
    let mut cuts: Vec<usize> = Vec::with_capacity(order.len() * 2 + 1);
    for (range, _) in &order {
        cuts.push(range.start);
        cuts.push(range.end);
    }
    cuts.sort_unstable();
    cuts.dedup();
    // Take logical sub-pieces in increasing order with one cursor pass.
    // Each piece carries its real shaped advance (`.width()`).
    let mut cursor = shaped.cursor();
    let mut logical: Vec<ShapedLine> = Vec::with_capacity(cuts.len());
    for &cut in cuts.iter().skip(1) {
        logical.push(cursor.take_until(cut));
    }
    // Index by start byte for visual reordering.
    let mut by_start: HashMap<usize, ShapedLine> = HashMap::with_capacity(logical.len());
    let mut cursor_start = 0usize;
    for piece in logical {
        // `take_until` pieces tile `cuts` in order; recover each start.
        let len = piece.len();
        by_start.insert(cursor_start, piece);
        cursor_start += len;
    }
    // Reorder shaped pieces into visual order, measuring with real widths.
    let mut widths: HashMap<usize, Pixels> = HashMap::with_capacity(order.len());
    let mut out = Vec::with_capacity(order.len());
    for (range, _) in &order {
        let sp = by_start.remove(&range.start).unwrap_or_else(|| {
            // Slots tile 0..len by construction, so this is unreachable in
            // practice; falling back to an empty prefix keeps paint aligned
            // instead of panicking on hand-written futures.
            shaped.split_at(0).0
        });
        widths.insert(range.start, sp.width());
        out.push(sp);
    }
    let row = layout_with_widths(&order, &|s, _| {
        widths.get(&s).copied().unwrap_or_else(|| px(0.0))
    });
    VisualPaint {
        vrow: row,
        pieces: out,
        raw: None,
    }
}

/// SharedString helper — reserved for future paintable slices.
#[allow(dead_code)]
pub fn slice_text(text: &str, range: Range<usize>) -> gpui::SharedString {
    text.get(range).unwrap_or("").to_string().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xs(s: &str, byte: usize) -> Pixels {
        // Stand-in monotonic mapping: char n starts at n*10px.
        let n = s[..byte.min(s.len())].chars().count();
        px((n * 10) as f32)
    }

    #[test]
    fn pure_rtl_row_reverses_graphemes() {
        // "سلام" = 4 graphemes, 2 bytes each; visual order is the reverse.
        let row = layout_visual_row("سلام", &|i| xs("سلام", i));
        let order: Vec<&str> = row
            .pieces
            .iter()
            .map(|p| &"سلام"[p.byte_range.clone()])
            .collect();
        assert_eq!(order, vec!["م", "ا", "ل", "س"]);
        // Caret at logical start (byte 0) is at the visual right edge.
        assert_eq!(caret_x(&row, 0), px(40.0));
        // Caret at logical end is at the visual left edge.
        assert_eq!(caret_x(&row, 8), px(0.0));
    }

    #[test]
    fn pure_ltr_row_is_graphemes() {
        let row = layout_visual_row("hello", &|i| xs("hello", i));
        assert_eq!(row.pieces.len(), 5);
        assert_eq!(caret_x(&row, 0), px(0.0));
        assert_eq!(caret_x(&row, 5), px(50.0));
        // Hit-testing is byte-exact per grapheme.
        assert_eq!(byte_for_x(&row, px(2.0), false), 0);
        assert_eq!(byte_for_x(&row, px(33.0), false), 3);
    }

    #[test]
    fn mixed_runs_follow_visual_order() {
        // "aب": LTR run "a", then RTL run "ب".
        let row = layout_visual_row("aب", &|i| xs("aب", i));
        let order: Vec<&str> = row
            .pieces
            .iter()
            .map(|p| &"aب"[p.byte_range.clone()])
            .collect();
        // Paragraph base is LTR ("a" is the first strong char).
        assert_eq!(order, vec!["a", "ب"]);
    }

    #[test]
    fn hit_testing_follows_visual_order() {
        let row = layout_visual_row("سلام", &|i| xs("سلام", i));
        // Leftmost pixels belong to the last logical grapheme (bytes 6..8).
        assert_eq!(byte_for_x(&row, px(2.0), false), 8);
        // Just left of the visual right edge → first grapheme's start.
        assert_eq!(byte_for_x(&row, px(38.0), false), 0);
        // Middle of the rightmost grapheme visual span [30,40):
        // closer to the left edge (byte 2) than the right (byte 0).
        assert_eq!(byte_for_x(&row, px(32.0), false), 2);
    }

    #[test]
    fn selection_quads_cover_rtl_range() {
        let row = layout_visual_row("سلام", &|i| xs("سلام", i));
        // Select logical bytes 0..4 (first two graphemes): visually the two
        // rightmost 10px quads → x in [20,40].
        let quads = selection_quads(&row, 0, 4);
        assert_eq!(quads.len(), 2);
        let mut flat: Vec<f32> = quads
            .iter()
            .flat_map(|(a, b)| [a.as_f32(), b.as_f32()])
            .collect();
        flat.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(flat, vec![20.0, 30.0, 30.0, 40.0]);
    }
}
