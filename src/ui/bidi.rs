//! Bidirectional text layout for the editor.
//!
//! GPUI 0.3's `shape_line` lays glyphs out in logical order (verified by test:
//! `x_for_index` grows monotonically with the byte index even for RTL text),
//! so Persian/Arabic/Hebrew paragraphs would read backwards. This module
//! restores visual order on top of GPUI shaping:
//!
//! 1. `unicode-bidi` splits a line into visual runs (already in paint order)
//!    and reports each run's direction.
//! 2. Every run is split into grapheme clusters; RTL runs are laid out in
//!    reverse so shaped glyph forms are preserved — splitting never
//!    re-shapes, it only redistributes already-shaped glyphs.
//! 3. Caret, selection and hit-testing all go through the same piece map,
//!    so they stay consistent with what is painted.
//!
//! Base direction (for alignment) still comes from `is_rtl_line`
//! (first-strong-character rule); this module handles order *within* lines.

use std::collections::HashMap;
use std::ops::Range;

use gpui::{Pixels, ShapedLine, px};

/// True for characters in RTL script blocks (Hebrew, Arabic and friends).
/// Single source of truth shared with the base-direction heuristic in
/// `editor::is_rtl_line` (which applies the first-strong-character rule).
pub(crate) fn is_rtl_char(ch: char) -> bool {
    let b = ch as u32;
    (0x0590..=0x08FF).contains(&b)
        || (0xFB1D..=0xFDFD).contains(&b)
        || (0xFE70..=0xFEFF).contains(&b)
        || (0x10800..=0x10FFF).contains(&b)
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
    let order = visual_order(row_text);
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
fn visual_order(row_text: &str) -> Vec<(Range<usize>, bool)> {
    if row_text.is_empty() {
        return Vec::new();
    }
    // Fast path: no RTL characters — graphemes in logical order.
    if !row_text.chars().any(is_rtl_char) {
        return grapheme_ranges(row_text, 0)
            .into_iter()
            .map(|(s, e)| (s..e, false))
            .collect();
    }

    let bidi = unicode_bidi::BidiInfo::new(row_text, None);
    if bidi.paragraphs.is_empty() {
        return grapheme_ranges(row_text, 0)
            .into_iter()
            .map(|(s, e)| (s..e, false))
            .collect();
    }
    let para = &bidi.paragraphs[0];
    let (_levels, runs) = bidi.visual_runs(para, 0..row_text.len());

    let mut order = Vec::new();
    for run in runs {
        let (mut s, mut e) = (run.start, run.end);
        s = s.min(row_text.len());
        e = e.min(row_text.len());
        if s >= e {
            continue;
        }
        // Guard against non-char-boundary run edges from bidi: snap to text.
        if !row_text.is_char_boundary(s) || !row_text.is_char_boundary(e) {
            continue;
        }
        let rtl = bidi.levels.get(s).map(|l| l.is_rtl()).unwrap_or(false);
        let mut clusters = grapheme_ranges(&row_text[s..e], s);
        if rtl {
            clusters.reverse();
        }
        for (cs, ce) in clusters {
            order.push((cs..ce, rtl));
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

/// Map a logical byte offset to its visual x within a laid-out row.
/// Pieces tile the byte range, so the first containing piece wins
/// (shared edges map to the same visual point from either side).
/// Inside a piece the offset interpolates proportionally — mirrored for
/// RTL pieces, so logical byte order always maps onto visual order.
pub fn caret_x(row: &VisualRow, byte: usize) -> Pixels {
    for p in &row.pieces {
        let (s, e) = (p.byte_range.start, p.byte_range.end);
        if s <= byte && byte <= e {
            if e == s {
                return p.x;
            }
            let f = (byte - s) as f32 / (e - s) as f32;
            let off = p.width * if p.rtl { 1.0 - f } else { f };
            return p.x + off;
        }
    }
    // Past the end (or empty row): right edge of the last piece.
    row.pieces
        .last()
        .map(|p| p.x + p.width)
        .unwrap_or_else(|| px(0.0))
}

/// Map a row-local visual x back to a logical byte offset.
/// Edges are considered in paint order; on exact ties `prefer_next`
/// picks the visually-right edge.
pub fn byte_for_x(row: &VisualRow, x: Pixels, prefer_next: bool) -> usize {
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

/// Edge-exact tiles for an already-visual line: each grapheme's left edge
/// is its glyph-start x; its right edge is the visual start of its logical
/// predecessor (the row's `width` for the logical first), so the tiles
/// cover `[0, width]` exactly and boundary carets land on true edges.
fn edge_tiled_row(
    graphemes: &[(usize, usize)],
    lefts: &[Pixels],
    width: Pixels,
    text: &str,
) -> VisualRow {
    let n = graphemes.len();
    let mut pieces = Vec::with_capacity(n);
    // Visual order: logical last (leftmost) → logical first (rightmost).
    for (i, (s, e)) in graphemes.iter().enumerate().rev() {
        let left = lefts[i];
        let right = if i == 0 {
            width
        } else {
            lefts[i - 1]
        };
        let rtl = is_rtl_char(text[*s..].chars().next().unwrap_or(' '));
        pieces.push(VisualPiece {
            byte_range: *s..*e,
            x: left,
            width: right - left,
            rtl,
        });
    }
    VisualRow { width, pieces }
}

pub fn shaped_visual_pieces(shaped: &ShapedLine) -> VisualPaint {
    let text: &str = &shaped.text;
    // Detection: does the engine place bytes in visual order already? For
    // real RTL shaping each grapheme span decreases (except one wrap-around
    // span); NoopTextSystem is strictly increasing, so tests stay uniform.
    let has_rtl = text.chars().any(is_rtl_char);
    let mut decreasing = 0u32;
    for (i, ch) in text.char_indices() {
        let e = i + ch.len_utf8();
        let (x0, x1) = (
            shaped.x_for_index(i).as_f32(),
            shaped.x_for_index(e).as_f32(),
        );
        if x1 < x0 - 0.5 {
            decreasing += 1;
        }
    }
    if has_rtl && decreasing > 0 {
        // Already visual: keep the row's own geometry for caret/hit tests
        // (grapheme tiles built from real spans) and paint the line as-is.
        //
        // Edge-exact tiling: x_for_index(boundary) reports each glyph's
        // visual *start*, so the boundary at logical 0 would sit one glyph
        // short of the row's right edge. We pin the logical first grapheme's
        // right edge to `width` and let each other grapheme's right edge be
        // its logical predecessor's visual start — the tiles then cover
        // [0, width] exactly and Home (byte 0) lands on the right edge,
        // End (byte len) on the left edge.
        let graphemes = grapheme_ranges(text, 0);
        let n = graphemes.len();
        let mut lefts = Vec::with_capacity(n);
        for (s, e) in &graphemes {
            let x0 = shaped.x_for_index(*s);
            let x1 = shaped.x_for_index(*e);
            lefts.push(if x1 < x0 { x1 } else { x0 });
        }
        let width = shaped.width();
        let vrow = edge_tiled_row(&graphemes, &lefts, width, text);
        return VisualPaint {
            vrow,
            pieces: Vec::new(),
            raw: Some(shaped.clone()),
        };
    }
    let order = visual_order(text);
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
    fn edge_tiled_rtl_caret_lands_on_true_edges() {
        // Real-engine-style visual positions for "یسراف تست" reversed:
        // graphemes (2 bytes each) with decreasing visual starts, final
        // boundary wrapping to 0; width 100.
        let graphemes: Vec<(usize, usize)> = (0..=8).step_by(2).map(|s| (s, s + 2)).collect();
        // lefts (logical order, visual starts decreasing):
        let lefts = [
            px(90.0), // byte 0..2 (rightmost grapheme)
            px(70.0),
            px(50.0),
            px(30.0),
            px(0.0), // byte 8..10 (leftmost grapheme)
        ];
        let row = edge_tiled_row(&graphemes, &lefts, px(100.0), "٠١٢٣٤٥٦٧٨٩");
        // Logical first grapheme must stretch to the right edge (width).
        assert_eq!(row.pieces[4].byte_range, 0..2);
        assert_eq!(row.pieces[4].x, px(90.0));
        assert_eq!(row.pieces[4].width, px(10.0));
        // Logical last grapheme sits leftmost at x=0.
        assert_eq!(row.pieces[0].byte_range, 8..10);
        assert_eq!(row.pieces[0].x, px(0.0));
        // Home (byte 0) → visual right edge; End (byte 10) → visual left.
        assert_eq!(caret_x(&row, 0), px(100.0));
        assert_eq!(caret_x(&row, 10), px(0.0));
        // A mid boundary (byte 4, end of grapheme 1) sits at 70.
        assert_eq!(caret_x(&row, 4), px(70.0));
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
        let mut flat: Vec<f32> = quads.iter().flat_map(|(a, b)| [a.as_f32(), b.as_f32()]).collect();
        flat.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(flat, vec![20.0, 30.0, 30.0, 40.0]);
    }
}
