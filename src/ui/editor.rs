//! Centered writing canvas — Phase 3: typing + 500ms debounced auto-save.
//! Stitch: `docs/pre designed UI/hugo_editor_with_content_tree/code.html`
//! lines 260-352: `max-w-[720px]`, title `display-lg (42px)`,
//! body `body-lg (20px/32px)`, placeholder `#6E6E6E`.
//!
//! Model: title is a single-line field, body is `Vec<String>` lines with a
//! `(line, char-col)` cursor and an optional selection anchor. Columns count
//! Unicode scalar values (TODO: grapheme clusters). Title edits flow into
//! front matter `title` on save (Hugo convention); unknown front-matter
//! fields are preserved by [`Frontmatter`].
//!
//! Field switching: `Tab` in the title jumps to the body, `Shift+Tab`
//! anywhere jumps back to the title, `Tab` in the body inserts two spaces.

use std::collections::HashMap;
use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Div, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId, ImageSource, IntoElement,
    KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    SharedString, ShapedLine, Stateful, Style, TextRun, UTF16Selection, Window, div, fill, img,
    point, prelude::*, px, relative, size, ObjectFit, Resource,
};

use crate::Root;
use crate::hugo::{Frontmatter, OpenDoc};
use crate::{BoldSel, CopySel, CutSel, ItalicSel, PasteSel, RedoDoc, SaveDoc, SelectAll, UndoDoc};
use crate::theme::{color, pt, r#type};

use super::{bidi, floating_toolbar, inline_inserter, markdown::{self, LineView}};

/// Debounce from ADR-004.
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

/// Body position: (line index, char column).
type Pos = (usize, usize);

/// Identity of one rendered visual row (title, a slice of a body line,
/// or a whole image block line).
/// Carried by mouse closures so hit-testing resolves without layout queries.
/// For `Body`, `byte_start` is a *display* byte offset inside the line's
/// `LineView::display` (markers stripped); source mapping goes through the
/// `LineView` so the caret lands where typing preserves surrounding style.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum RowKey {
    Title,
    Body { line: usize, byte_start: usize },
    Image { line: usize },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Title,
    Body,
}

/// Undo granularity: keystrokes coalesce, structural ops checkpoint alone.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OpKind {
    Type,
    Structural,
}

/// Restorable snapshot (title + body + front matter).
#[derive(Clone)]
struct Snap {
    title: String,
    lines: Vec<String>,
    fm: Frontmatter,
}

pub struct Editor {
    root: Option<Entity<Root>>,
    focus: FocusHandle,
    /// Scroll state of the writing canvas (`editor-scroll`). Lets tests
    /// observe the scroll offset and lets future edits keep the caret
    /// visible; rendering itself is unchanged.
    scroll: gpui::ScrollHandle,
    path: Option<std::path::PathBuf>,
    fm: Frontmatter,
    title: String,
    title_cursor: usize,
    lines: Vec<String>,
    cursor: Pos,
    anchor: Option<Pos>,
    field: Field,
    desired_col: usize,
    dirty: bool,
    save_seq: u64,
    focus_needed: bool,
    /// Expanded (`×/img/code/…`) vs collapsed (`+`) block inserter (Phase 4).
    inserter_open: bool,
    /// Per-row hit-test geometry, stored by `BodyRow::paint` and read by
    /// the row mouse handlers (pattern from GPUI's `input` example).
    /// The `VisualRow` tiles the row left→right in paint order, so clicks
    /// map through the same layout the user sees.
    row_geoms: HashMap<RowKey, (Bounds<Pixels>, bidi::VisualRow)>,
    /// True between mouse-down and mouse-up on a row (drag selection).
    dragging: bool,
    /// Render cache revision; bumped on every text mutation in `after_edit`.
    content_rev: u64,
    /// Display views per body line (markers stripped, style runs, and the
    /// source↔display maps). Recomputed with `wrap_cache`; indices align
    /// with `lines`. Image-only lines still get a view (unused for paint).
    view_cache: Option<(u64, Vec<LineView>)>,
    /// Wrap rows per body line, in *display* bytes (`LineView::display`):
    /// `(rev, wrap-width, rows-per-line)`.
    /// Recomputed only when the buffer or the viewport width changes, so
    /// long documents don't re-shape on every frame.
    wrap_cache: Option<(u64, Pixels, Vec<Vec<(usize, usize)>>)>,
    /// Active IME composition: (line or None for title, byte range).
    /// Cleared by any direct edit (see `checkpoint`).
    marked: Option<(Option<usize>, Range<usize>)>,
    /// Bounded undo stack; `h_idx` is the current position.
    history: Vec<Snap>,
    h_idx: usize,
    last_op: Option<(OpKind, Instant)>,
}

impl Editor {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            root: None,
            focus: cx.focus_handle(),
            scroll: gpui::ScrollHandle::new(),
            path: None,
            fm: Frontmatter::empty_toml(),
            title: String::new(),
            title_cursor: 0,
            lines: Vec::new(),
            cursor: (0, 0),
            anchor: None,
            field: Field::Body,
            desired_col: 0,
            dirty: false,
            save_seq: 0,
            focus_needed: false,
            inserter_open: false,
            row_geoms: HashMap::new(),
            dragging: false,
            content_rev: 0,
            view_cache: None,
            wrap_cache: None,
            marked: None,
            history: Vec::new(),
            h_idx: 0,
            last_op: None,
        }
    }

    pub fn set_root(&mut self, root: Entity<Root>) {
        self.root = Some(root);
    }

    /// Load a document (called by `Root::open_file`).
    pub fn open(&mut self, doc: OpenDoc, cx: &mut Context<Self>) {
        let mut lines: Vec<String> = doc.body.lines().map(str::to_string).collect();
        if lines.is_empty() {
            lines.push(String::new());
        }
        self.path = Some(doc.path.clone());
        self.fm = doc.fm;
        self.title_cursor = doc.title.chars().count();
        self.title = doc.title;
        self.lines = lines;
        self.cursor = (0, 0);
        self.anchor = None;
        self.field = Field::Body;
        self.desired_col = 0;
        self.dirty = false;
        self.focus_needed = true;
        // Fresh undo stack anchored at the just-opened state.
        self.history = vec![self.snap()];
        self.h_idx = 0;
        self.last_op = None;
        self.marked = None;
        // Drop the display/wrap caches: line identity changed wholesale.
        self.view_cache = None;
        self.wrap_cache = None;
        self.content_rev = self.content_rev.wrapping_add(1);
        cx.notify();
    }

    fn snap(&self) -> Snap {
        Snap {
            title: self.title.clone(),
            lines: self.lines.clone(),
            fm: self.fm.clone(),
        }
    }

    fn restore(&mut self, snap: Snap) {
        self.title = snap.title;
        self.title_cursor = self.title.chars().count();
        self.lines = if snap.lines.is_empty() {
            vec![String::new()]
        } else {
            snap.lines
        };
        self.fm = snap.fm;
        self.cursor = (0, 0);
        self.anchor = None;
        self.desired_col = 0;
        self.marked = None;
    }

    /// Checkpoint before a mutation. Keystroke runs coalesce within 2s;
    /// structural ops (newline, paste, toolbar, drawer) always checkpoint.
    fn checkpoint(&mut self, kind: OpKind) {
        if self.path.is_none() {
            return;
        }
        // Any direct edit cancels an in-flight IME composition.
        self.marked = None;
        let now = Instant::now();
        let coalesce = matches!(self.last_op, Some((OpKind::Type, t))
            if kind == OpKind::Type && now.duration_since(t) < Duration::from_secs(2));
        self.last_op = Some((kind, now));
        if coalesce {
            return;
        }
        self.history.truncate(self.h_idx + 1);
        self.history.push(self.snap());
        if self.history.len() > 100 {
            self.history.remove(0);
        }
        self.h_idx = self.history.len() - 1;
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if self.h_idx == 0 || self.history.is_empty() {
            return;
        }
        self.h_idx -= 1;
        let snap = self.history[self.h_idx].clone();
        self.restore(snap);
        self.last_op = None;
        self.after_edit(cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if self.h_idx + 1 >= self.history.len() {
            return;
        }
        self.h_idx += 1;
        let snap = self.history[self.h_idx].clone();
        self.restore(snap);
        self.last_op = None;
        self.after_edit(cx);
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// (title, body, serialized front matter) for external-change detection.
    pub fn doc_signature(&self) -> Option<(String, String, String)> {
        if self.path.is_none() {
            return None;
        }
        Some((
            self.title.clone(),
            self.lines.join("\n"),
            self.fm.serialize(),
        ))
    }

    pub fn status_text(&self) -> String {
        if self.path.is_none() {
            return "No file".to_string();
        }
        if self.dirty { "Saving…".to_string() } else { "Saved".to_string() }
    }

    // ---------- selection ----------

    /// Used by render to decide toolbar visibility.
    fn has_selection(&self) -> bool {
        self.anchor.is_some_and(|a| a != self.cursor)
    }

    fn norm_range(&self) -> Option<(Pos, Pos)> {
        let a = self.anchor?;
        if a == self.cursor {
            return None;
        }
        Some(if a < self.cursor { (a, self.cursor) } else { (self.cursor, a) })
    }

    fn selected_text(&self) -> String {
        let Some((s, e)) = self.norm_range() else {
            return String::new();
        };
        if s.0 == e.0 {
            let (_, after_s) = split_at(&self.lines[s.0], s.1);
            let (mid, _) = split_at(after_s, e.1 - s.1);
            return mid.to_string();
        }
        let mut out = String::new();
        let (_, tail) = split_at(&self.lines[s.0], s.1);
        out.push_str(tail);
        for line in &self.lines[s.0 + 1..e.0] {
            out.push('\n');
            out.push_str(line);
        }
        out.push('\n');
        let (head, _) = split_at(&self.lines[e.0], e.1);
        out.push_str(head);
        out
    }

    /// Delete the selection; returns true when something was deleted.
    fn delete_selection(&mut self) -> bool {
        let Some((s, e)) = self.norm_range() else {
            return false;
        };
        if s.0 == e.0 {
            let line = &mut self.lines[s.0];
            let (pre, _) = split_at(line, s.1);
            let (_, post) = split_at(line, e.1);
            *line = format!("{pre}{post}");
        } else {
            let (pre, _) = split_at(&self.lines[s.0], s.1);
            let (_, post) = split_at(&self.lines[e.0], e.1);
            let joined = format!("{pre}{post}");
            self.lines.splice(s.0..=e.0, [joined]);
        }
        self.cursor = s;
        self.anchor = None;
        true
    }

    /// Wrap the selection (or caret) in `before`/`after`, Markdown style.
    /// Used by the Phase-4 toolbar and Cmd+B / Cmd+I.
    pub fn wrap_selection(
        &mut self,
        before: &str,
        after: &str,
        cx: &mut Context<Self>,
    ) {
        if self.path.is_none() || self.field != Field::Body {
            return;
        }
        self.checkpoint(OpKind::Structural);
        if self.norm_range().is_some() {
            let sel = self.selected_text();
            let (s, _) = self.norm_range().unwrap();
            self.delete_selection();
            let replacement = format!("{before}{sel}{after}");
            self.insert_at_cursor(&replacement, cx);
            // Reselect the wrapped text (markers included): anchor at the
            // original start, cursor where the insertion actually ended
            // (insert_at_cursor handles multi-line replacements).
            let end_pos = self.cursor;
            self.anchor = Some(s);
            self.cursor = end_pos;
        } else {
            self.insert_at_cursor(&format!("{before}{after}"), cx);
            // Put the caret between the markers.
            let (l, c) = self.cursor;
            self.cursor = (l, c.saturating_sub(after.chars().count()));
        }
        self.after_edit(cx);
    }

    // ---------- keyboard ----------

    fn handle_key(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.path.is_none() {
            return;
        }
        if ev.is_held {
            return;
        }
        let ks = &ev.keystroke;
        // All modified shortcuts live in the keymap (`actions!` + `bind_keys`
        // in `main.rs`) so each fires exactly once. This handler deals only
        // with unmodified navigation / editing keys — never text: committed
        // characters arrive through `EntityInputHandler`, and inserting
        // `key_char` here as well would type every character twice.
        if ks.modifiers.platform || ks.modifiers.control || ks.modifiers.alt {
            return;
        }
        // NOTE: printable text is deliberately NOT inserted here. Committed
        // text (plain typing and IME compositions alike) arrives through
        // `EntityInputHandler::replace_text_in_range`, which is fed by
        // `window.handle_input` in `BodyRow::paint`. Inserting `key_char`
        // here as well would type every character twice.
        let shift = ks.modifiers.shift;
        match ks.key.as_str() {
            "backspace" => self.backspace(cx),
            "delete" => self.delete(cx),
            "enter" => self.insert_newline(cx),
            "tab" => {
                if shift {
                    self.field = Field::Title;
                    self.anchor = None;
                    cx.notify();
                } else if self.field == Field::Title {
                    self.field = Field::Body;
                    self.anchor = None;
                    cx.notify();
                } else {
                    // Programmatic insert (Tab never arrives as IME text).
                    self.insert_text("  ", cx);
                }
            }
            "escape" => {
                self.anchor = None;
                cx.notify();
            }
            "left" => self.move_by(0, -1, shift, cx),
            "right" => self.move_by(0, 1, shift, cx),
            "up" => self.move_by(-1, 0, shift, cx),
            "down" => self.move_by(1, 0, shift, cx),
            "home" => self.move_home(shift, cx),
            "end" => self.move_end(shift, cx),
            // Intentionally no catch-all: unhandled keys (incl. printable
            // characters) are left for the input method / keymap.
            _ => {}
        }
    }

    fn focus_me(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    // ---------- editing ops ----------

    fn cursor_line_is_image(&self) -> bool {
        let (l, _) = self.cursor;
        self.field == Field::Body
            && self.lines.get(l).is_some_and(|s| markdown::parse_image_block(s).is_some())
    }

    fn insert_at_cursor(&mut self, text: &str, _cx: &mut Context<Self>) {
        let (l, c) = self.cursor;
        // Typing on an image-only line must not corrupt its Markdown.
        // Open a fresh paragraph below the picture instead.
        if self.field == Field::Body
            && self.lines.get(l).is_some_and(|s| markdown::parse_image_block(s).is_some())
        {
            let mut parts: Vec<&str> = text.split('\n').collect();
            if parts.len() == 1 {
                self.lines.insert(l + 1, text.to_string());
                self.cursor = (l + 1, text.chars().count());
            } else {
                let last = parts.pop().unwrap_or("");
                let first = parts.remove(0);
                let mut idx = l + 1;
                self.lines.insert(idx, first.to_string());
                idx += 1;
                for p in parts {
                    self.lines.insert(idx, p.to_string());
                    idx += 1;
                }
                self.lines.insert(idx, last.to_string());
                self.cursor = (idx, last.chars().count());
            }
            self.desired_col = self.cursor.1;
            return;
        }
        let (pre, post) = split_at(&self.lines[l], c);
        let (pre, post) = (pre.to_string(), post.to_string());
        let mut parts: Vec<&str> = text.split('\n').collect();
        if parts.len() == 1 {
            self.lines[l] = format!("{pre}{text}{post}");
            self.cursor = (l, c + text.chars().count());
        } else {
            let first = parts.remove(0);
            let last = parts.pop().unwrap_or("");
            self.lines[l] = format!("{pre}{first}");
            let mut idx = l + 1;
            for p in parts {
                self.lines.insert(idx, p.to_string());
                idx += 1;
            }
            self.lines.insert(idx, format!("{last}{post}"));
            self.cursor = (idx, last.chars().count());
        }
        self.desired_col = self.cursor.1;
    }

    fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.field == Field::Title {
            self.checkpoint(OpKind::Type);
            let (pre, post) = split_at(&self.title, self.title_cursor);
            self.title = format!("{pre}{text}{post}");
            self.title_cursor += text.chars().count();
            self.after_edit(cx);
            return;
        }
        self.checkpoint(OpKind::Type);
        self.delete_selection();
        self.insert_at_cursor(text, cx);
        self.after_edit(cx);
    }

    fn backspace(&mut self, cx: &mut Context<Self>) {
        if self.field == Field::Title {
            if self.title_cursor == 0 {
                return;
            }
            self.checkpoint(OpKind::Type);
            let (pre, post) = split_at(&self.title, self.title_cursor);
            let mut chars: Vec<char> = pre.chars().collect();
            chars.pop();
            self.title = format!("{}{}", chars.into_iter().collect::<String>(), post);
            self.title_cursor -= 1;
            self.after_edit(cx);
            return;
        }
        // Checkpoint only when something will actually be removed.
        if self.norm_range().is_none() && self.cursor == (0, 0) {
            return;
        }
        self.checkpoint(OpKind::Type);
        if self.delete_selection() {
            self.after_edit(cx);
            return;
        }
        let (l, c) = self.cursor;
        if c > 0 {
            let (pre, post) = split_at(&self.lines[l], c);
            let mut chars: Vec<char> = pre.chars().collect();
            chars.pop();
            self.lines[l] = format!("{}{}", chars.into_iter().collect::<String>(), post);
            self.cursor = (l, c - 1);
        } else if l > 0 {
            let cur = self.lines.remove(l);
            let prev_len = self.lines[l - 1].chars().count();
            self.lines[l - 1].push_str(&cur);
            self.cursor = (l - 1, prev_len);
        } else {
            return;
        }
        self.desired_col = self.cursor.1;
        self.after_edit(cx);
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        if self.field == Field::Title {
            if self.title_cursor >= self.title.chars().count() {
                return;
            }
            self.checkpoint(OpKind::Type);
            let (pre, post) = split_at(&self.title, self.title_cursor);
            let mut chars = post.chars();
            chars.next();
            self.title = format!("{pre}{}", chars.collect::<String>());
            self.after_edit(cx);
            return;
        }
        // Checkpoint only when something will actually be removed.
        let at_end = {
            let (l, c) = self.cursor;
            c >= self.lines[l].chars().count() && l + 1 >= self.lines.len()
        };
        if self.norm_range().is_none() && at_end {
            return;
        }
        self.checkpoint(OpKind::Type);
        if self.delete_selection() {
            self.after_edit(cx);
            return;
        }
        let (l, c) = self.cursor;
        let len = self.lines[l].chars().count();
        if c < len {
            let (pre, post) = split_at(&self.lines[l], c);
            let mut chars = post.chars();
            chars.next();
            self.lines[l] = format!("{pre}{}", chars.collect::<String>());
        } else if l + 1 < self.lines.len() {
            let next = self.lines.remove(l + 1);
            self.lines[l].push_str(&next);
        } else {
            return;
        }
        self.after_edit(cx);
    }

    fn insert_newline(&mut self, cx: &mut Context<Self>) {
        if self.field == Field::Title {
            self.field = Field::Body;
            self.cursor = (0, 0);
            self.anchor = None;
            cx.notify();
            return;
        }
        self.checkpoint(OpKind::Structural);
        self.delete_selection();
        // Enter on a picture opens a fresh paragraph below it.
        if self.cursor_line_is_image() {
            let l = self.cursor.0;
            self.lines.insert(l + 1, String::new());
            self.cursor = (l + 1, 0);
            self.desired_col = 0;
            self.after_edit(cx);
            return;
        }
        let (l, c) = self.cursor;
        let (pre, post) = split_at(&self.lines[l], c);
        let (pre, post) = (pre.to_string(), post.to_string());
        self.lines[l] = pre;
        self.lines.insert(l + 1, post.to_string());
        self.cursor = (l + 1, 0);
        self.desired_col = 0;
        self.after_edit(cx);
    }

    /// Arrow-key motion. On RTL lines left/right (and home/end) are
    /// mirrored so the caret follows *visual* direction, matching the
    /// right-aligned painting. Selection anchor logic is unchanged.
    fn move_by(&mut self, dl: isize, dc: isize, extend: bool, cx: &mut Context<Self>) {
        if self.field == Field::Title {
            let dc = if is_rtl_line(&self.title) && dl == 0 {
                -dc
            } else {
                dc
            };
            let len = self.title.chars().count() as isize;
            let mut c = self.title_cursor as isize + dc + dl;
            c = c.clamp(0, len);
            self.title_cursor = c as usize;
            cx.notify();
            return;
        }
        if !extend {
            self.anchor = None;
        } else if self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        // Picture lines have no editable columns: ←/→ stays at 0, ↑/↓
        // jumps lines. This keeps the caret out of `![alt](src)` source.
        if self.lines.get(self.cursor.0).is_some_and(|s| markdown::parse_image_block(s).is_some()) {
            if dl != 0 {
                let nl = (self.cursor.0 as isize + dl)
                    .clamp(0, self.lines.len() as isize - 1) as usize;
                self.cursor = (nl, 0);
                self.desired_col = 0;
                cx.notify();
            } else {
                cx.notify();
            }
            return;
        }
        // Base direction follows the painted display text (markers stripped).
        let rtl_here = self
            .view_cache
            .as_ref()
            .and_then(|(_, v)| v.get(self.cursor.0))
            .map(|view| is_rtl_line(&view.display))
            .unwrap_or_else(|| {
                self.lines
                    .get(self.cursor.0)
                    .map(|l| is_rtl_line(l))
                    .unwrap_or(false)
            });
        let dc = if rtl_here && dl == 0 { -dc } else { dc };
        let (l, c) = self.cursor;
        if dl != 0 {
            let nl = (l as isize + dl).clamp(0, self.lines.len() as isize - 1) as usize;
            if self.lines.get(nl).is_some_and(|s| markdown::parse_image_block(s).is_some()) {
                self.cursor = (nl, 0);
            } else {
                let len = self.lines[nl].chars().count();
                self.cursor = (nl, self.desired_col.min(len));
            }
        } else {
            let len = self.lines[l].chars().count() as isize;
            let nc = (c as isize + dc).clamp(0, len) as usize;
            self.cursor = (l, nc);
            self.desired_col = nc;
        }
        cx.notify();
    }

    fn move_home(&mut self, extend: bool, cx: &mut Context<Self>) {
        // Home/End are logical: start/end of the line's text. Their visual
        // side follows automatically from RTL right-alignment (unlike
        // left/right arrows, which move visually and are mirrored below).
        // Picture lines stay at col 0 (no editable text).
        if self.field == Field::Title {
            self.title_cursor = 0;
        } else {
            if !extend {
                self.anchor = None;
            } else if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
            self.cursor.1 = 0;
            self.desired_col = 0;
        }
        cx.notify();
    }

    fn move_end(&mut self, extend: bool, cx: &mut Context<Self>) {
        if self.field == Field::Title {
            self.title_cursor = self.title.chars().count();
        } else {
            if !extend {
                self.anchor = None;
            } else if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
            // Picture lines have no end column to jump to.
            if self.lines.get(self.cursor.0).is_some_and(|s| markdown::parse_image_block(s).is_some()) {
                self.cursor.1 = 0;
                self.desired_col = 0;
            } else {
                let len = self.lines[self.cursor.0].chars().count();
                self.cursor.1 = len;
                self.desired_col = len;
            }
        }
        cx.notify();
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        if self.field == Field::Title {
            return;
        }
        let last = self.lines.len() - 1;
        self.anchor = Some((0, 0));
        self.cursor = (last, self.lines[last].chars().count());
        cx.notify();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let text = self.selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.field != Field::Body {
            return;
        }
        let text = self.selected_text();
        if text.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.checkpoint(OpKind::Structural);
        self.delete_selection();
        self.after_edit(cx);
    }

    fn paste(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let text = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
            .replace("\r\n", "\n");
        if text.is_empty() || self.field != Field::Body {
            return;
        }
        self.checkpoint(OpKind::Structural);
        self.delete_selection();
        self.insert_at_cursor(&text, cx);
        self.after_edit(cx);
    }

    // ---------- phase 4: toolbar + inserter ops ----------

    pub fn set_inserter_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.inserter_open = open;
        cx.notify();
    }

    /// Toggle a line prefix (`# `, `## `, `- `, `> `) on every line touched
    /// by the selection (or the caret line). Used by the floating toolbar.
    pub fn toggle_prefix(&mut self, prefix: &str, cx: &mut Context<Self>) {
        if self.path.is_none() || self.field != Field::Body {
            return;
        }
        self.checkpoint(OpKind::Structural);
        let (s, e) = self.norm_range().unwrap_or((self.cursor, self.cursor));
        let all_have = (s.0..=e.0).all(|l| self.lines[l].starts_with(prefix));
        for l in s.0..=e.0 {
            if all_have {
                self.lines[l] = self.lines[l][prefix.len()..].to_string();
            } else if !self.lines[l].starts_with(prefix) {
                self.lines[l] = format!("{prefix}{}", self.lines[l]);
            }
        }
        self.anchor = None;
        let last = e.0;
        self.cursor = (last, self.lines[last].chars().count());
        self.desired_col = self.cursor.1;
        self.after_edit(cx);
    }

    /// Insert a fenced code block and park the caret on the empty middle line.
    pub fn insert_code_block(&mut self, cx: &mut Context<Self>) {
        if self.path.is_none() || self.field != Field::Body {
            return;
        }
        self.checkpoint(OpKind::Structural);
        self.delete_selection();
        self.insert_at_cursor("```\n\n```", cx);
        if self.cursor.0 > 0 {
            self.cursor.0 -= 1;
            self.cursor.1 = 0;
            self.desired_col = 0;
        }
        self.after_edit(cx);
    }

    /// Insert a thematic break (`---`) and move to the fresh line below.
    pub fn insert_divider(&mut self, cx: &mut Context<Self>) {
        if self.path.is_none() || self.field != Field::Body {
            return;
        }
        self.checkpoint(OpKind::Structural);
        self.delete_selection();
        self.insert_at_cursor("---\n", cx);
        self.after_edit(cx);
    }

    // ---------- phase 5: front-matter access ----------

    pub fn doc_path(&self) -> Option<std::path::PathBuf> {
        self.path.clone()
    }

    pub fn fm_str(&self, key: &str) -> String {
        self.fm.get_str(key).unwrap_or_default()
    }

    pub fn fm_tags(&self) -> Vec<String> {
        let tags = self.fm.get_list("tags");
        if tags.is_empty() {
            self.fm.get_list("categories")
        } else {
            tags
        }
    }

    pub fn fm_draft(&self) -> bool {
        self.fm.get_bool("draft").unwrap_or(false)
    }

    pub fn fm_format_label(&self) -> &'static str {
        match self.fm.format {
            crate::hugo::FmFormat::Toml => "TOML",
            crate::hugo::FmFormat::Yaml => "YAML",
        }
    }

    /// Extra theme-specific keys beyond the known set (ADR-002 dynamic).
    pub fn fm_extra(&self) -> Vec<(String, String)> {
        self.fm.extra_keys()
    }

    /// Write one front-matter field from the settings drawer.
    /// `tags` is comma-separated; everything else is a plain string.
    pub fn set_fm_field(&mut self, key: &str, value: &str, cx: &mut Context<Self>) {
        if self.path.is_none() {
            return;
        }
        self.checkpoint(OpKind::Type);
        if key == "tags" {
            let tags: Vec<String> = value
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            self.fm.set_list("tags", &tags);
        } else {
            self.fm.set_str(key, value);
        }
        self.after_edit(cx);
    }

    pub fn toggle_draft(&mut self, cx: &mut Context<Self>) {
        if self.path.is_none() {
            return;
        }
        self.checkpoint(OpKind::Structural);
        let cur = self.fm.get_bool("draft").unwrap_or(false);
        self.fm.set_bool("draft", !cur);
        self.after_edit(cx);
    }

    /// Publish: `draft = false` + immediate save. Returns the save result;
    /// the caller (always `Root::publish`, which already holds Root)
    /// refreshes and surfaces errors itself to avoid nested `root.update`.
    pub fn publish(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if self.path.is_none() {
            return Ok(());
        }
        self.checkpoint(OpKind::Structural);
        self.fm.set_bool("draft", false);
        self.save_now(cx)
    }

    /// Shared post-save step for contexts that do NOT already hold Root
    /// (autosave tick, manual save action): refresh the tree / show errors.
    fn after_saved(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        match result {
            Ok(()) => {
                if let Some(root) = self.root.clone() {
                    root.update(cx, |root, cx| {
                        root.refresh_files();
                        cx.notify();
                    });
                }
            }
            Err(msg) => {
                if let Some(root) = self.root.clone() {
                    root.update(cx, |root, cx| root.add_notice(msg, cx));
                }
            }
        }
    }

    // ---------- keymap actions (Phase 6) ----------

    fn do_save(&mut self, _: &SaveDoc, _: &mut Window, cx: &mut Context<Self>) {
        let result = self.save_now(cx);
        self.after_saved(result, cx);
    }

    fn do_bold(&mut self, _: &BoldSel, _: &mut Window, cx: &mut Context<Self>) {
        self.wrap_selection("**", "**", cx);
    }

    fn do_italic(&mut self, _: &ItalicSel, _: &mut Window, cx: &mut Context<Self>) {
        self.wrap_selection("*", "*", cx);
    }

    fn do_select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_all(cx);
    }

    fn do_copy(&mut self, _: &CopySel, _: &mut Window, cx: &mut Context<Self>) {
        self.copy(cx);
    }

    fn do_cut(&mut self, _: &CutSel, window: &mut Window, cx: &mut Context<Self>) {
        self.cut(window, cx);
    }

    fn do_paste(&mut self, _: &PasteSel, window: &mut Window, cx: &mut Context<Self>) {
        self.paste(window, cx);
    }

    fn do_undo(&mut self, _: &UndoDoc, _: &mut Window, cx: &mut Context<Self>) {
        self.undo(cx);
    }

    fn do_redo(&mut self, _: &RedoDoc, _: &mut Window, cx: &mut Context<Self>) {
        self.redo(cx);
    }

    /// Shared asset pipeline (ADR-002): copy `src` next to the post for
    /// Page Bundles (`index.md`) or into `static/images/` otherwise.
    /// Returns `(alt-stem, markdown-relative-path)` on success.
    pub fn copy_image_asset(
        &mut self,
        src: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) -> Option<(String, String)> {
        let post_path = self.path.clone()?;
        let site_root = self.root.clone().and_then(|root| {
            root.update(cx, |root, _| root.site_ref().map(|s| s.root.clone()))
        });
        let stem = src
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "image".to_string());
        let ext = src
            .extension()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();

        let (dest_dir, rel): (std::path::PathBuf, String) =
            match (post_path.file_name(), site_root) {
                (Some(name), _) if name == "index.md" => {
                    let dir = post_path
                        .parent()
                        .map(|p| p.to_path_buf())
                        .unwrap_or_else(|| std::path::PathBuf::from("."));
                    let unique = unique_file_name(&dir, &stem, &ext);
                    (dir, unique)
                }
                (_, Some(site)) => {
                    let dir = site.join("static/images");
                    let _ = std::fs::create_dir_all(&dir);
                    let unique = unique_file_name(&dir, &stem, &ext);
                    (dir, format!("/images/{unique}"))
                }
                _ => return None,
            };
        let file_name = rel.rsplit('/').next().unwrap_or(&rel).to_string();
        std::fs::copy(&src, dest_dir.join(&file_name)).ok()?;
        Some((stem, rel))
    }

    /// Copy `src` into the post (Page Bundle dir, else `static/images/`) and
    /// insert `![alt](rel)` as its own paragraph. The caret lands on a fresh
    /// empty line below the picture so typing continues in text, not inside
    /// the image Markdown (which is always rendered as the picture itself).
    pub fn insert_image_file(&mut self, src: std::path::PathBuf, cx: &mut Context<Self>) {
        if self.field != Field::Body {
            return;
        }
        self.checkpoint(OpKind::Structural);
        let markdown = match self.copy_image_asset(src.clone(), cx) {
            Some((stem, rel)) => format!("![{stem}]({rel})"),
            None => {
                let stem = src
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "image".to_string());
                // Path we cannot copy (permissions, …) — still insert it
                // absolute so nothing is silently lost.
                format!("![{stem}]({})", src.to_string_lossy())
            }
        };
        self.delete_selection();
        // Insert as its own paragraph: split current line, put the picture
        // on its own line, then a fresh empty line below with the caret.
        let (l, c) = self.cursor;
        if self.lines.get(l).is_some_and(|s| markdown::parse_image_block(s).is_some()) {
            self.lines.insert(l + 1, markdown);
            self.lines.insert(l + 2, String::new());
            self.cursor = (l + 2, 0);
        } else {
            let (pre, post) = split_at(&self.lines[l], c);
            let (pre, post) = (pre.to_string(), post.to_string());
            if pre.trim().is_empty() && post.trim().is_empty() {
                self.lines[l] = markdown;
                self.lines.insert(l + 1, String::new());
                self.cursor = (l + 1, 0);
            } else {
                self.lines[l] = pre;
                self.lines.insert(l + 1, markdown);
                self.lines.insert(l + 2, post.clone());
                if post.trim().is_empty() {
                    self.lines[l + 2] = String::new();
                }
                self.cursor = (l + 2, 0);
            }
        }
        self.desired_col = 0;
        self.anchor = None;
        self.after_edit(cx);
    }

    // ---------- save ----------

    fn after_edit(&mut self, cx: &mut Context<Self>) {
        if self.path.is_none() {
            cx.notify();
            return;
        }
        self.dirty = true;
        self.content_rev = self.content_rev.wrapping_add(1);
        self.save_seq = self.save_seq.wrapping_add(1);
        let seq = self.save_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            let _ = this.update(cx, |editor, cx| editor.autosave_tick(seq, cx));
            Ok::<(), std::convert::Infallible>(())
        })
        .detach_and_log_err(cx);
        cx.notify();
    }

    fn autosave_tick(&mut self, seq: u64, cx: &mut Context<Self>) {
        if seq == self.save_seq && self.dirty {
            let result = self.save_now(cx);
            self.after_saved(result, cx);
        }
    }

    /// Write the file now. Returns `Ok` on success, `Err(message)` on
    /// failure (caller surfaces it; never touches `Root` here — nested
    /// `root.update` inside an outer `root.update`, e.g. via Publish,
    /// panics in GPUI's entity map).
    fn save_now(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(path) = self.path.clone() else {
            return Ok(());
        };
        // `OpenDoc::serialize` writes `self.title` back into front matter,
        // so theme fields we never touched round-trip untouched.
        let doc = OpenDoc {
            path: path.clone(),
            fm: self.fm.clone(),
            has_fm: true,
            title: self.title.clone(),
            body: self.lines.join("\n"),
        };
        match doc.save() {
            Ok(()) => {
                self.dirty = false;
                cx.notify();
                Ok(())
            }
            Err(err) => {
                // Keep `dirty` so the next tick retries. The message goes
                // to the caller (banner) — we must not re-enter `Root` here.
                cx.notify();
                Err(format!("Could not save {}: {err}", path.display()))
            }
        }
    }

    /// Bump the render cache revision (all mutations funnel through here).

    // ---------- render helpers (mouse hit-testing) ----------

    /// Wrap width for manual row splitting: the centered column is
    /// `min(720, viewport - sidebar - drawer - padding)`.
    fn wrap_width(&self, window: &Window, cx: &App) -> Pixels {
        let (sidebar_w, drawer_w) = self
            .root
            .clone()
            .map(|r| {
                r.read_with(cx, |root, _| {
                    (
                        if root.sidebar_visible() {
                            pt::SIDEBAR_W
                        } else {
                            0.0
                        },
                        if root.drawer_open() {
                            pt::DRAWER_W
                        } else {
                            0.0
                        },
                    )
                })
            })
            .unwrap_or((pt::SIDEBAR_W, 0.0));
        let chrome = px(sidebar_w + drawer_w + 2.0 * pt::XL);
        (window.viewport_size().width - chrome)
            .min(px(pt::CANVAS_W))
            .max(px(200.0))
    }

    fn body_font_size(&self, window: &Window) -> Pixels {
        let _ = window;
        px(r#type::BODY_SIZE)
    }

    /// True when the source line is exactly one image `![alt](src)`.
    fn image_block(&self, idx: usize) -> Option<(String, String)> {
        self.lines.get(idx).and_then(|l| markdown::parse_image_block(l))
    }

    fn line_view(&self, idx: usize) -> Option<&LineView> {
        self.view_cache
            .as_ref()
            .and_then(|(_, v)| v.get(idx))
    }

    /// Where the floating toolbar belongs: the first selected line and,
    /// for text lines, the wrap row holding the selection start — so the
    /// chip renders just above the selected text. Image lines have no wrap
    /// rows (`None`). `None` means no selection, no toolbar.
    fn toolbar_anchor(&self) -> Option<(usize, Option<usize>)> {
        if !(self.has_selection() && self.field == Field::Body) {
            return None;
        }
        let ((sl, sc), _) = self.norm_range()?;
        if sl >= self.lines.len() {
            return None;
        }
        if self.image_block(sl).is_some() {
            return Some((sl, None));
        }
        let src_byte = byte_col(&self.lines[sl], sc);
        let disp_byte = self
            .line_view(sl)
            .map(|v| v.source_to_display(src_byte))
            .unwrap_or(src_byte);
        let row_idx = self
            .wrap_cache
            .as_ref()
            .and_then(|(_, _, all)| all.get(sl))
            .and_then(|rows| {
                rows.iter()
                    .position(|(a, b)| disp_byte >= *a && disp_byte <= (*b).max(*a))
            })
            .unwrap_or(0);
        Some((sl, Some(row_idx)))
    }

    /// TextRuns for a display slice `[d0, d1)` of `view` (row-local lens).
    /// Style runs are clipped to the slice; gaps get the plain base run.
    fn display_runs(
        view: &LineView,
        d0: usize,
        d1: usize,
        base_font: gpui::Font,
        base_color: gpui::Hsla,
    ) -> Vec<TextRun> {
        let d0 = d0.min(view.display.len());
        let d1 = d1.min(view.display.len()).max(d0);
        if d0 == d1 {
            return vec![TextRun {
                len: 0,
                font: base_font,
                color: base_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }];
        }
        let mut runs = Vec::new();
        let mut cursor = d0;
        // Runs are sorted by construction; clip each to [d0, d1).
        let mut styled: Vec<(Range<usize>, markdown::SpanStyle)> = view
            .runs
            .iter()
            .filter_map(|r| {
                let s = r.range.start.max(d0);
                let e = r.range.end.min(d1);
                if s < e { Some((s..e, r.style)) } else { None }
            })
            .collect();
        styled.sort_by_key(|(r, _)| r.start);
        for (range, style) in styled {
            if range.start > cursor {
                runs.push(TextRun {
                    len: range.start - cursor,
                    font: base_font.clone(),
                    color: base_color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
            }
            let mut font = base_font.clone();
            if style.bold {
                font = font.bold();
            }
            if style.italic {
                font = font.italic();
            }
            let (color, underline, background_color, strikethrough) = if style.code {
                (
                    base_color,
                    None,
                    Some(color::container_high().into()),
                    None,
                )
            } else if style.link {
                (
                    color::primary().into(),
                    Some(gpui::UnderlineStyle {
                        color: Some(color::primary().into()),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    None,
                    None,
                )
            } else {
                (base_color, None, None, None)
            };
            let strikethrough = if style.strikethrough {
                Some(gpui::StrikethroughStyle {
                    color: Some(base_color),
                    thickness: px(1.0),
                })
            } else {
                strikethrough
            };
            runs.push(TextRun {
                len: range.end - range.start,
                font,
                color,
                background_color,
                underline,
                strikethrough,
            });
            cursor = range.end;
        }
        if cursor < d1 {
            runs.push(TextRun {
                len: d1 - cursor,
                font: base_font,
                color: base_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
        // GPUI skips zero-length runs for shaping; keep at least one.
        runs.into_iter().filter(|r| r.len > 0).collect::<Vec<_>>()
    }

    /// Split one logical line into visual-row byte ranges at `wrap` width.
    /// Pure geometry over a shaped line: break at the last space, or
    /// mid-word when a single word overflows.
    /// Split one logical line into visual-row byte ranges at `wrap` width.
    /// Width is measured as the painted extent (`max(x) - min(x)`), which
    /// works for both LTR runs (x grows) and RTL runs (x shrinks).
    fn split_rows(shaped: &ShapedLine, text: &str, wrap: Pixels) -> Vec<(usize, usize)> {
        if text.is_empty() {
            return vec![(0, 0)];
        }
        let mut rows = Vec::new();
        let mut start = 0usize;
        let bytes = text.len();
        while start < bytes {
            let mut end = bytes;
            let mut last_space: Option<usize> = None;
            let mut x_min = Pixels::from(f32::INFINITY);
            let mut x_max = Pixels::from(f32::NEG_INFINITY);
            for (i, ch) in text[start..].char_indices() {
                let abs = start + i;
                if ch == ' ' {
                    last_space = Some(abs);
                }
                for edge in [abs, abs + ch.len_utf8()] {
                    let x = shaped.x_for_index(edge.min(bytes));
                    x_min = x_min.min(x);
                    x_max = x_max.max(x);
                }
                if x_max - x_min > wrap {
                    end = match last_space {
                        Some(sp) if sp > start => sp + 1, // keep the space at row end
                        _ => {
                            // No space to break at: cut before this char,
                            // or after it when the row is still empty.
                            if abs == start {
                                abs + ch.len_utf8()
                            } else {
                                abs
                            }
                        }
                    };
                    break;
                }
            }
            // Safety: never emit an empty row, never stall.
            if end <= start {
                end = text[start..]
                    .char_indices()
                    .nth(1)
                    .map(|(i, _)| start + i)
                    .unwrap_or(bytes);
            }
            rows.push((start, end));
            start = end;
        }
        rows
    }

    /// One visual row: id'd div (mouse) wrapping the custom paint element.
    /// `text` is the *display* slice (markers stripped) for `Body` rows.
    fn render_row(
        &self,
        key: RowKey,
        text: SharedString,
        height: Pixels,
        font_size: Pixels,
        grow: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = match key {
            RowKey::Title => "row-title".to_string(),
            RowKey::Body { line, byte_start } => format!("row-{line}-{byte_start}"),
            RowKey::Image { line } => format!("img-{line}"),
        };
        div()
            .id(id)
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    this.row_down(key, ev, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, window, cx| {
                this.row_move(key, ev, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseUpEvent, window, cx| {
                    this.row_up(key, ev, window, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseUpEvent, window, cx| {
                    this.row_up(key, ev, window, cx);
                }),
            )
            .child(BodyRow {
                editor: cx.entity(),
                key,
                text,
                height,
                font_size,
                grow,
            })
    }

    /// Picture-only line: show the image itself, never its Markdown.
    /// Click parks the caret on the line (typing opens a paragraph below,
    /// Backspace deletes the picture). Missing/remote files render a muted
    /// placeholder with the alt text so nothing silently vanishes.
    fn render_image_block(&self, line: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let key = RowKey::Image { line };
        let (alt, src) = self.image_block(line).unwrap_or_default();
        let selected = self.cursor.0 == line && self.field == Field::Body;
        let mut frame = div()
            .id(format!("img-{line}"))
            .w_full()
            .rounded(px(8.0))
            .border_1()
            .border_color(if selected {
                color::primary()
            } else {
                color::outline_variant()
            })
            .bg(color::container())
            .p(px(pt::SM))
            .flex()
            .flex_col()
            .gap(px(pt::SM))
            .cursor(CursorStyle::PointingHand)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    this.row_down(key, ev, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, window, cx| {
                this.row_move(key, ev, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseUpEvent, window, cx| {
                    this.row_up(key, ev, window, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseUpEvent, window, cx| {
                    this.row_up(key, ev, window, cx);
                }),
            );
        // Resolve with the render App context (no Window needed).
        let local = self
            .path
            .clone()
            .and_then(|post| {
                let site = self
                    .root
                    .clone()
                    .and_then(|r| {
                        r.read_with(cx, |root, _| root.site_ref().map(|s| s.root.clone()))
                    })
                    .unwrap_or_else(|| std::path::PathBuf::from("."));
                let p = markdown::resolve_image_path(&src, &post, &site)?;
                p.is_file().then_some(p)
            });
        if let Some(path) = local {
            let resource = Resource::Path(std::sync::Arc::from(path.as_path()));
            frame = frame.child(
                img(ImageSource::Resource(resource))
                    .w_full()
                    .h(px(280.0))
                    .object_fit(ObjectFit::Contain),
            );
        } else {
            let hint = if src.starts_with("http") || src.starts_with("data:") {
                format!("Remote image (preview on Hugo server): {src}")
            } else {
                format!("Missing image: {src}")
            };
            frame = frame.child(
                div()
                    .w_full()
                    .h(px(96.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(r#type::LABEL_SIZE))
                    .text_color(color::on_variant())
                    .child(hint),
            );
        }
        if !alt.is_empty() {
            frame = frame.child(
                div()
                    .text_size(px(r#type::LABEL_SM))
                    .text_color(color::on_variant())
                    .child(alt),
            );
        }
        // Invisible input sink so typing/IME while the picture is selected
        // reaches the editor (which opens a paragraph below the picture).
        let input_sink = ImageInput {
            editor: cx.entity(),
            line,
        };
        frame = frame.child(input_sink);
        frame
    }

    // ---------- mouse selection ----------

    /// Window-x → source char column inside the logical line behind `key`.
    /// Paint shows display text (markers stripped), so the hit-test maps
    /// visual x → row-display byte → line-display byte → source byte.
    /// Mirrors the paint-time right alignment for RTL rows.
    fn x_to_col(&self, key: RowKey, x_win: Pixels) -> usize {
        match key {
            RowKey::Title => {
                let line_text = self.title.clone();
                let byte = self
                    .row_geoms
                    .get(&key)
                    .map(|(bounds, vrow)| {
                        let rtl = is_rtl_line(&line_text);
                        let over = bounds.size.width - vrow.width;
                        let dx = if rtl && over > px(0.0) { over } else { px(0.0) };
                        let local = (x_win - bounds.left() - dx).max(px(0.0));
                        bidi::byte_for_x(vrow, local, false).min(line_text.len())
                    })
                    .unwrap_or_else(|| line_text.len());
                return line_text[..byte].chars().count();
            }
            RowKey::Image { .. } => return 0,
            RowKey::Body { line, byte_start: disp_start } => {
                let src_line = self.lines.get(line).cloned().unwrap_or_default();
                let Some(view) = self.line_view(line) else {
                    return src_line.chars().count();
                };
                let disp_text = view.display.clone();
                let rtl = is_rtl_line(&disp_text);
                let disp_byte = self
                    .row_geoms
                    .get(&key)
                    .map(|(bounds, vrow)| {
                        let over = bounds.size.width - vrow.width;
                        let dx = if rtl && over > px(0.0) { over } else { px(0.0) };
                        let local = (x_win - bounds.left() - dx).max(px(0.0));
                        (bidi::byte_for_x(vrow, local, false) + disp_start)
                            .min(disp_text.len())
                    })
                    .unwrap_or_else(|| disp_text.len());
                let src_byte = view.display_to_source(disp_byte).min(src_line.len());
                return src_line[..src_byte].chars().count();
            }
        }
    }

    fn row_down(
        &mut self,
        key: RowKey,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.path.is_none() {
            return;
        }
        window.focus(&self.focus, cx);
        match key {
            RowKey::Title => {
                self.field = Field::Title;
                self.anchor = None;
                self.title_cursor = self.x_to_col(key, ev.position.x).min(self.title.chars().count());
            }
            RowKey::Body { line, .. } => {
                self.field = Field::Body;
                let col = self.x_to_col(key, ev.position.x);
                let pos = (line.min(self.lines.len().saturating_sub(1)), col);
                if ev.modifiers.shift {
                    if self.anchor.is_none() {
                        self.anchor = Some(self.cursor);
                    }
                } else {
                    self.anchor = Some(pos);
                    self.dragging = true;
                }
                self.cursor = pos;
                self.desired_col = col;
            }
            RowKey::Image { line } => {
                // Clicking the picture parks the caret at that line (col 0).
                // Typing there opens a new paragraph below (image preserved);
                // Backspace deletes the image line.
                self.field = Field::Body;
                let pos = (line.min(self.lines.len().saturating_sub(1)), 0);
                if ev.modifiers.shift {
                    if self.anchor.is_none() {
                        self.anchor = Some(self.cursor);
                    }
                    self.cursor = pos;
                    self.desired_col = 0;
                } else {
                    self.anchor = Some(pos);
                    self.dragging = true;
                    self.cursor = pos;
                    self.desired_col = 0;
                }
            }
        }
        cx.notify();
    }

    fn row_move(
        &mut self,
        key: RowKey,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dragging || self.path.is_none() {
            return;
        }
        let line = match key {
            RowKey::Body { line, .. } | RowKey::Image { line } => line,
            RowKey::Title => return,
        };
        let col = self.x_to_col(key, ev.position.x);
        let pos = (line.min(self.lines.len().saturating_sub(1)), col);
        if pos != self.cursor {
            self.cursor = pos;
            self.desired_col = col;
            cx.notify();
        }
    }

    fn row_up(
        &mut self,
        _key: RowKey,
        _ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dragging {
            self.dragging = false;
            // Click without a drag leaves anchor == cursor → no selection.
            if self.anchor == Some(self.cursor) {
                self.anchor = None;
            }
            cx.notify();
        }
    }
}

impl Focusable for Editor {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

// ---------- IME / compose input ----------
//
// The input method speaks UTF-16 offsets over one text: the title, or the
// body line holding the caret. Direct keyboard input keeps flowing through
// `handle_key`; composed text (CJK, Windows/macOS IME) arrives here and is
// routed through the same mutation pipeline (checkpoint + auto-save).
impl Editor {
    /// Current IME text: title, or the body line under the caret.
    fn ime_target(&self) -> (Option<usize>, String) {
        if self.field == Field::Title {
            (None, self.title.clone())
        } else {
            let line = self.cursor.0.min(self.lines.len().saturating_sub(1));
            (Some(line), self.lines.get(line).cloned().unwrap_or_default())
        }
    }

    /// caret byte offset inside `text` for the current field/cursor.
    fn ime_caret_byte(text: &str, field: Field, title_cursor: usize, cursor: Pos) -> usize {
        match field {
            Field::Title => byte_col(text, title_cursor),
            Field::Body => byte_col(text, cursor.1),
        }
    }
}

impl EntityInputHandler for Editor {

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let (_, text) = self.ime_target();
        let len = utf16_len(&text);
        let s = range_utf16.start.min(len);
        let e = range_utf16.end.min(len);
        actual_range.replace(s..e);
        let (bs, be) = (utf16_to_byte(&text, s), utf16_to_byte(&text, e));
        Some(text[bs..be].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (line, text) = self.ime_target();
        let (start_b, end_b, reversed) = match (self.field, self.norm_range()) {
            (Field::Body, Some((s, e))) if Some(s.0) == line && Some(e.0) == line => {
                let sb = byte_col(&text, s.1.min(text.chars().count()));
                let eb = byte_col(&text, e.1.min(text.chars().count()));
                (sb, eb, self.anchor.is_some_and(|a| a > self.cursor))
            }
            _ => {
                let c = Self::ime_caret_byte(&text, self.field, self.title_cursor, self.cursor);
                (c, c, false)
            }
        };
        Some(UTF16Selection {
            range: byte_to_utf16(&text, start_b)..byte_to_utf16(&text, end_b),
            reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (line, text) = self.ime_target();
        let len = utf16_len(&text);
        let s = range_utf16.start.min(len);
        let e = range_utf16.end.min(len);
        let (sb, eb) = (utf16_to_byte(&text, s), utf16_to_byte(&text, e));
        let (sc, ec) = (text[..sb].chars().count(), text[..eb].chars().count());
        match (self.field, line) {
            (Field::Title, None) => {
                self.title_cursor = ec;
                if s == e {
                    // Collapsed: plain caret, no selection.
                }
            }
            (Field::Body, Some(l)) => {
                if s == e {
                    self.anchor = None;
                    self.cursor = (l, ec);
                    self.desired_col = ec;
                } else {
                    self.anchor = Some((l, sc));
                    self.cursor = (l, ec);
                    self.desired_col = ec;
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(utf16_len(&self.ime_target().1))
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let (line, text) = self.ime_target();
        let (mline, range) = self.marked.clone()?;
        if mline != line {
            return None;
        }
        let len = text.len();
        let (s, e) = (range.start.min(len), range.end.min(len));
        Some(byte_to_utf16(&text, s)..byte_to_utf16(&text, e))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.path.is_none() {
            return;
        }
        // Resolve the target range: explicit → marked → selection/caret.
        let (line, text) = self.ime_target();
        let len_u16 = utf16_len(&text);
        let (sb, eb) = match range_utf16 {
            Some(r) => {
                let (s, e) = (r.start.min(len_u16), r.end.min(len_u16));
                (utf16_to_byte(&text, s), utf16_to_byte(&text, e))
            }
            None => match self.marked.clone().filter(|(l, _)| *l == line) {
                Some((_, r)) => (r.start, r.end),
                None => match (self.field, self.norm_range()) {
                    (Field::Body, Some((s, e))) if Some(s.0) == line => {
                        let sb = byte_col(&text, s.1);
                        let eb = byte_col(&text, e.1);
                        (sb.min(eb), sb.max(eb))
                    }
                    _ => {
                        let c = Self::ime_caret_byte(&text, self.field, self.title_cursor, self.cursor);
                        (c, c)
                    }
                },
            },
        };
        self.checkpoint(OpKind::Type);
        match (self.field, line) {
            (Field::Title, None) => {
                self.title = format!("{}{}{}", &text[..sb], new_text, &text[eb..]);
                self.title_cursor = text[..sb].chars().count() + new_text.chars().count();
            }
            (Field::Body, Some(l)) => {
                // IME text is single-line: newlines split like typed text.
                self.anchor = None;
                self.cursor = (l, text[..sb].chars().count());
                self.desired_col = self.cursor.1;
                let owned = text;
                self.lines[l] = format!("{}{}{}", &owned[..sb], "", &owned[eb..]);
                drop(owned);
                self.insert_at_cursor(new_text, cx);
                self.cursor.0 = self.cursor.0.min(self.lines.len().saturating_sub(1));
            }
            _ => return,
        }
        self.marked = None;
        self.after_edit(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.path.is_none() {
            return;
        }
        let (line, text) = self.ime_target();
        let len_u16 = utf16_len(&text);
        let (sb, eb) = match range_utf16 {
            Some(r) => {
                let (s, e) = (r.start.min(len_u16), r.end.min(len_u16));
                (utf16_to_byte(&text, s), utf16_to_byte(&text, e))
            }
            None => match self.marked.clone().filter(|(l, _)| *l == line) {
                Some((_, r)) => (r.start, r.end),
                None => {
                    let c = Self::ime_caret_byte(&text, self.field, self.title_cursor, self.cursor);
                    (c, c)
                }
            },
        };
        self.checkpoint(OpKind::Type);
        let inserted_u16 = new_text.encode_utf16().count();
        match (self.field, line) {
            (Field::Title, None) => {
                self.title = format!("{}{}{}", &text[..sb], new_text, &text[eb..]);
                if !new_text.is_empty() {
                    self.marked = Some((None, sb..sb + new_text.len()));
                } else {
                    self.marked = None;
                }
                // Absolute UTF-16 selection in the new text (callers usually
                // pass None → caret at the end of the insertion).
                let new_len = utf16_len(&self.title);
                let sel = new_selected_range_utf16
                    .unwrap_or_else(|| {
                        let b = byte_to_utf16(&self.title, sb);
                        b..b + inserted_u16
                    })
                    .start
                    .min(new_len);
                let sc_b = utf16_to_byte(&self.title, sel);
                self.title_cursor = self.title[..sc_b].chars().count();
            }
            (Field::Body, Some(l)) => {
                self.lines[l] = format!("{}{}{}", &text[..sb], new_text, &text[eb..]);
                if !new_text.is_empty() {
                    self.marked = Some((Some(l), sb..sb + new_text.len()));
                } else {
                    self.marked = None;
                }
                let new_len = utf16_len(&self.lines[l]);
                let base = byte_to_utf16(&self.lines[l], sb);
                let sel = new_selected_range_utf16
                    .unwrap_or(base..base + inserted_u16)
                    .start
                    .min(new_len);
                let sc_b = utf16_to_byte(&self.lines[l], sel);
                let col = self.lines[l][..sc_b].chars().count();
                self.anchor = None;
                self.cursor = (l, col);
                self.desired_col = col;
            }
            _ => return,
        }
        self.after_edit(cx);
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // IME windows anchor to the row bounds (precise caret quads would
        // need the shaped layout; row granularity is enough for placement).
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        // Mouse positioning is handled by the row hit-testing; the input
        // method does not need it.
        None
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus_needed {
            window.focus(&self.focus, cx);
            self.focus_needed = false;
        }

        if self.path.is_none() {
            return div()
                .id("editor-empty")
                .flex_1()
                .h_full()
                .bg(color::surface())
                .flex()
                .justify_center()
                .px(px(pt::XL))
                .py(px(pt::SECTION))
                .child(
                    div()
                        .text_size(px(r#type::BODY_SIZE))
                        .text_color(color::on_variant())
                        .child("Select a post from the sidebar — or press + New Post."),
                );
        }

        // Display views + wrap rows: reuse the caches when neither the
        // buffer nor the viewport width changed; otherwise re-shape all
        // lines once. Views strip Markdown markers (bold/italic/…) so the
        // canvas paints what the reader will see; image-only lines get no
        // text rows (they render as picture blocks below).
        let rev = self.content_rev;
        let wrap = self.wrap_width(window, cx);
        let body_font = self.body_font_size(window);
        let stale_views = match &self.view_cache {
            Some((r, _)) => *r != rev,
            None => true,
        };
        if stale_views {
            let views: Vec<LineView> = self.lines.iter().map(|l| markdown::line_view(l)).collect();
            self.view_cache = Some((rev, views));
        }
        let stale_wrap = match &self.wrap_cache {
            Some((r, w, _)) => *r != rev || *w != wrap,
            None => true,
        };
        if stale_wrap {
            let style = window.text_style();
            let views = self.view_cache.as_ref().map(|(_, v)| v).cloned().unwrap_or_default();
            let mut all = Vec::with_capacity(self.lines.len());
            for (idx, line) in self.lines.iter().enumerate() {
                if markdown::parse_image_block(line).is_some() {
                    all.push(Vec::new());
                    continue;
                }
                let view = views.get(idx).map(|v| v as &LineView);
                let display = view.map(|v| v.display.as_str()).unwrap_or(line.as_str());
                let runs = match view {
                    Some(v) => Self::display_runs(v, 0, v.display.len(), style.font(), style.color),
                    None => vec![TextRun {
                        len: display.len(),
                        font: style.font(),
                        color: style.color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                };
                let runs = if runs.is_empty() {
                    vec![TextRun {
                        len: display.len(),
                        font: style.font(),
                        color: style.color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }]
                } else {
                    runs
                };
                let shaped = window.text_system().shape_line(
                    SharedString::from(display.to_string()),
                    body_font,
                    &runs,
                    None,
                );
                // RTL lines: the visual x positions of a real shaper run
                // right-to-left, so byte-scan row splitting would slice
                // mid-word and corrupt the text (seen live). The whole RTL
                // line renders as one row; the shaped line itself carries
                // visual positions, so per-glyph order stays correct.
                if display.chars().any(bidi::is_rtl_char) {
                    all.push(vec![(0, display.len())]);
                } else {
                    all.push(Self::split_rows(&shaped, display, wrap));
                }
            }
            self.wrap_cache = Some((rev, wrap, all));
        }
        let line_count = self.lines.len();
        let this = cx.entity();

        // Toolbar anchor: first selected line (and its wrap row), so the
        // chip appears just above the selected text instead of docked at
        // the top of the page. Image lines have no wrap rows (None).
        // Computed from this frame's caches, so it never goes stale.
        let toolbar_target = self.toolbar_anchor();

        // Shape once per logical line for wrapping (paint re-shapes rows).
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(pt::LG))
            .w(px(pt::CANVAS_W))
            .max_w_full()
            .child(self.render_row(
                RowKey::Title,
                SharedString::from(if self.title.is_empty() {
                    "Enter title here…"
                } else {
                    self.title.as_str()
                }),
                px(52.0),
                px(r#type::DISPLAY_SIZE),
                false,
                cx,
            ));
        for idx in 0..line_count {
            // Picture-only lines render as the picture itself, never as
            // `![alt](src)` source text.
            if self.image_block(idx).is_some() {
                if toolbar_target == Some((idx, None)) {
                    col = col.child(floating_toolbar::render_toolbar(&this, cx));
                }
                col = col.child(self.render_image_block(idx, cx));
                continue;
            }
            let display = self
                .line_view(idx)
                .map(|v| v.display.clone())
                .unwrap_or_else(|| self.lines[idx].clone());
            // Clone the cached row ranges (small vec); the wrap cache itself
            // stays borrowed-free for the rest of the frame. Ranges are in
            // *display* bytes.
            let rows = self
                .wrap_cache
                .as_ref()
                .and_then(|c| c.2.get(idx))
                .cloned()
                .unwrap_or_else(|| vec![(0, display.len())]);
            // Stitch's empty-line `+` lives INLINE with the caret line:
            // [+][caret row] share one flex row instead of two stacked rows
            // with a gap between them.
            let empty_here = self.field == Field::Body
                && !self.has_selection()
                && self.cursor.0 == idx
                && self.lines[idx].trim().is_empty();
            if empty_here && rows.len() == 1 {
                let (byte_start, byte_end) = rows[0];
                let slice: SharedString = display[byte_start..byte_end].to_string().into();
                col = col.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(pt::MD))
                        .child(inline_inserter::render_inserter(
                            &this,
                            self.inserter_open,
                            cx,
                        ))
                        .child(self.render_row(
                            RowKey::Body { line: idx, byte_start },
                            slice,
                            px(r#type::BODY_LINE),
                            body_font,
                            true,
                            cx,
                        )),
                );
                continue;
            }
            for (row_idx, (byte_start, byte_end)) in rows.iter().enumerate() {
                let (byte_start, byte_end) = (*byte_start, *byte_end);
                if toolbar_target == Some((idx, Some(row_idx))) {
                    col = col.child(floating_toolbar::render_toolbar(&this, cx));
                }
                let slice: SharedString = display[byte_start..byte_end].to_string().into();
                col = col.child(self.render_row(
                    RowKey::Body { line: idx, byte_start },
                    slice,
                    px(r#type::BODY_LINE),
                    body_font,
                    false,
                    cx,
                ));
            }
        }

        div()
            .flex_1()
            .h_full()
            .bg(color::surface())
            .flex()
            .justify_center()
            // Keep the writing column at its natural height: the default
            // cross-axis stretch would pin it to the viewport height, making
            // the layout think there is nothing to scroll (scroll_max = 0
            // clamps every wheel delta back to zero).
            .items_start()
            .px(px(pt::XL))
            .py(px(pt::SECTION))
            .id("editor-scroll")
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .key_context("Editor")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::handle_key))
            .on_action(cx.listener(Self::do_save))
            .on_action(cx.listener(Self::do_bold))
            .on_action(cx.listener(Self::do_italic))
            .on_action(cx.listener(Self::do_select_all))
            .on_action(cx.listener(Self::do_copy))
            .on_action(cx.listener(Self::do_cut))
            .on_action(cx.listener(Self::do_paste))
            .on_action(cx.listener(Self::do_undo))
            .on_action(cx.listener(Self::do_redo))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::focus_me))
            .child(col)
    }
}

/// Split `s` at char column `col` (clamped).
pub(crate) fn split_at(s: &str, col: usize) -> (&str, &str) {
    match s.char_indices().nth(col) {
        Some((i, _)) => s.split_at(i),
        None => (s, ""),
    }
}

/// Base direction of a line, from its first strong directional character
/// (simplified UAX#9 P2/P3: neutrals and digits are skipped).
/// Returns true for RTL scripts (Hebrew, Arabic incl. Persian/Urdu,
/// presentation forms, and friends); everything else defaults to LTR.
pub(crate) fn is_rtl_line(s: &str) -> bool {
    for ch in s.chars() {
        if super::bidi::is_rtl_char(ch) {
            return true;
        }
        // Strong LTR: ASCII letters end the search (digits/neutrals and
        // other scripts fall through to the LTR default below).
        if ch.is_ascii_alphabetic() {
            return false;
        }
    }
    false
}

/// UTF-16 length (for `EntityInputHandler`, which speaks UTF-16 offsets).
pub(crate) fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Clamped UTF-16 offset → byte offset.
pub(crate) fn utf16_to_byte(s: &str, offset: usize) -> usize {
    let mut count = 0;
    for (i, ch) in s.char_indices() {
        if count >= offset {
            return i;
        }
        count += ch.len_utf16();
    }
    s.len()
}

/// Byte offset (on a char boundary) → UTF-16 offset.
pub(crate) fn byte_to_utf16(s: &str, byte: usize) -> usize {
    let byte = byte.min(s.len());
    let mut out = 0;
    for (i, ch) in s.char_indices() {
        if i >= byte {
            break;
        }
        out += ch.len_utf16();
    }
    out
}

/// De-duplicated file name inside `dir`: `photo.png`, `photo-2.png`, …
fn unique_file_name(dir: &std::path::Path, stem: &str, ext: &str) -> String {
    let base = if ext.is_empty() {
        stem.to_string()
    } else {
        format!("{stem}.{ext}")
    };
    if !dir.join(&base).exists() {
        return base;
    }
    let mut n = 2;
    loop {
        let candidate = if ext.is_empty() {
            format!("{stem}-{n}")
        } else {
            format!("{stem}-{n}.{ext}")
        };
        if !dir.join(&candidate).exists() {
            return candidate;
        }
        n += 1;
    }
}

// ---------- custom row element (paint + hit-test geometry) ----------

/// One visual text row. Paints its own selection/caret quads and records
/// `(bounds, shaped-line)` into the editor so the row mouse handlers can
/// map window-x back to a char column (pattern from GPUI's `input` example).
/// When `grow` is set, the row fills the remaining width of a flex row
/// (used for the inline `+` inserter row on the empty caret line).
struct BodyRow {
    editor: Entity<Editor>,
    key: RowKey,
    text: SharedString,
    height: Pixels,
    font_size: Pixels,
    grow: bool,
}

struct RowPaint {
    /// Visual geometry (paint order) + one shaped piece per visual slot.
    vrow: bidi::VisualRow,
    pieces: Vec<ShapedLine>,
    /// Whole line to paint unmodified when the engine already produced
    /// visual (RTL) positions — bypasses the piece re-painting entirely.
    raw: Option<ShapedLine>,
    /// Selection x-ranges in row-local visual coords (possibly several).
    sel_quads: Vec<(Pixels, Pixels)>,
    /// Caret x in row-local visual coords, if the caret is on this row.
    cursor_x: Option<Pixels>,
    /// Base direction of the logical line (auto-detected). RTL rows are
    /// painted right-aligned: every row-local x gains
    /// `max(0, bounds.size.width - vrow.width)` at paint time.
    rtl: bool,
}

impl Element for BodyRow {
    type RequestLayoutState = ();
    type PrepaintState = Option<RowPaint>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        if self.grow {
            style.size.width = gpui::Length::Auto;
            style.flex_grow = 1.0;
        } else {
            style.size.width = relative(1.).into();
        }
        style.size.height = self.height.into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // Snapshot what paint needs without holding the editor borrow across
        // shaping (which only needs `window`).
        struct BodySnap {
            view: Option<LineView>,
            src_line: String,
            field_is_body: bool,
            cursor: (usize, usize),
            norm: Option<((usize, usize), (usize, usize))>,
            title_is_here: bool,
            title: String,
            title_cursor: usize,
            rtl_title: bool,
        }
        let snap = self.editor.read_with(cx, |ed, _| {
            let (view, src_line) = match self.key {
                RowKey::Body { line, .. } => (
                    ed.line_view(line).cloned(),
                    ed.lines.get(line).cloned().unwrap_or_default(),
                ),
                _ => (None, String::new()),
            };
            BodySnap {
                view,
                src_line,
                field_is_body: ed.field == Field::Body,
                cursor: ed.cursor,
                norm: ed.norm_range(),
                title_is_here: ed.field == Field::Title,
                title: ed.title.clone(),
                title_cursor: ed.title_cursor,
                rtl_title: is_rtl_line(&ed.title),
            }
        });
        let style = window.text_style();
        // Empty title renders the placeholder ("Enter title here…", passed
        // in as this row's text): paint it muted like the Stitch prompt.
        // Titles stay plain text (no Markdown).
        if matches!(self.key, RowKey::Title) {
            let placeholder_title = snap.title.is_empty();
            let run = TextRun {
                len: self.text.len(),
                font: style.font(),
                color: if placeholder_title {
                    color::placeholder().into()
                } else {
                    style.color
                },
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window.text_system().shape_line(
                self.text.clone(),
                self.font_size,
                &[run],
                None,
            );
            let vp = bidi::shaped_visual_pieces(&shaped);
            let cx_ = if snap.title_is_here {
                Some(bidi::caret_x(
                    &vp.vrow,
                    byte_col(&snap.title, snap.title_cursor),
                ))
            } else {
                None
            };
            return Some(RowPaint {
                vrow: vp.vrow,
                pieces: vp.pieces,
                raw: vp.raw,
                sel_quads: Vec::new(),
                cursor_x: cx_,
                rtl: snap.rtl_title,
            });
        }
        let RowKey::Body { line, byte_start: disp_start } = self.key else {
            // Image keys never reach BodyRow (pictures render as `img`).
            return None;
        };
        // Display slice for this wrap row (markers stripped). `self.text`
        // was built from the same view cache in `render`, so lengths agree;
        // clamp defensively against a stale frame.
        let Some(view) = snap.view else {
            return None;
        };
        let disp_end = (disp_start + self.text.len()).min(view.display.len());
        let disp_start = disp_start.min(disp_end);
        let runs = Editor::display_runs(
            &view,
            disp_start,
            disp_end,
            style.font(),
            style.color,
        );
        let runs = if runs.is_empty() {
            vec![TextRun {
                len: disp_end.saturating_sub(disp_start),
                font: style.font(),
                color: style.color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }]
        } else {
            runs
        };
        let slice: SharedString = view.display[disp_start..disp_end].to_string().into();
        let shaped = window
            .text_system()
            .shape_line(slice, self.font_size, &runs, None);
        let vp = bidi::shaped_visual_pieces(&shaped);
        let vrow = &vp.vrow;

        // Base direction follows what is painted (display text).
        let rtl = is_rtl_line(&view.display);
        let row_disp_end = disp_end;
        let sel_quads = snap
            .norm
            .and_then(|(s, e)| {
                if !snap.field_is_body || line < s.0 || line > e.0 {
                    return None;
                }
                let to_src_byte = |c: usize| {
                    snap.src_line
                        .char_indices()
                        .nth(c)
                        .map(|(i, _)| i)
                        .unwrap_or(snap.src_line.len())
                };
                let src_start = if line == s.0 { to_src_byte(s.1) } else { 0 };
                let src_end = if line == e.0 {
                    to_src_byte(e.1)
                } else {
                    snap.src_line.len()
                };
                // Source → display (markers collapse), then clip to row.
                let d0 = view.source_to_display(src_start).max(disp_start);
                let d1 = view.source_to_display(src_end).min(row_disp_end);
                // Selection endpoints inside hidden markers collapse to the
                // same display point; empty display range = no quad.
                // But a selection that *covers* markers must still highlight
                // the visible text between them: if source range is non-empty
                // yet display collapses, expand to the row intersection.
                // (e.g. selecting just `**` shows nothing — correct.)
                if d0 >= d1 {
                    // Check whether any visible content lies strictly inside
                    // (src_start, src_end): scan content mappings.
                    let mut lo = row_disp_end;
                    let mut hi = disp_start;
                    for (sb, db) in &view.src_to_disp {
                        if *sb > src_start && *sb < src_end {
                            lo = lo.min(*db);
                            hi = hi.max(*db);
                        }
                    }
                    lo = lo.max(disp_start).min(row_disp_end);
                    hi = hi.max(disp_start).min(row_disp_end);
                    if lo >= hi {
                        return None;
                    }
                    return Some(bidi::selection_quads(&vrow, lo - disp_start, hi - disp_start));
                }
                Some(bidi::selection_quads(&vrow, d0 - disp_start, d1 - disp_start))
            })
            .unwrap_or_default();
        let cursor_x = if snap.field_is_body && snap.cursor.0 == line {
            let cb = snap
                .src_line
                .char_indices()
                .nth(snap.cursor.1)
                .map(|(i, _)| i)
                .unwrap_or(snap.src_line.len());
            let db = view.source_to_display(cb);
            if db >= disp_start && db <= row_disp_end {
                Some(bidi::caret_x(&vrow, db - disp_start))
            } else {
                None
            }
        } else {
            None
        };
        Some(RowPaint {
            vrow: vp.vrow,
            pieces: vp.pieces,
            raw: vp.raw,
            sel_quads,
            cursor_x,
            rtl,
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(mut paint) = prepaint.take() else {
            return;
        };
        // Record geometry for the row mouse handlers.
        self.editor.update(cx, |ed, _| {
            ed.row_geoms.insert(self.key, (bounds, paint.vrow.clone()));
        });
        // IME: this row accepts composed text when it holds the caret.
        // (Other rows keep direct key events via the editor key handler.)
        {
            let ed = self.editor.read(cx);
            let is_cursor_row = match self.key {
                RowKey::Title => ed.field == Field::Title,
                RowKey::Body { line, .. } => {
                    ed.field == Field::Body && ed.cursor.0 == line
                }
                RowKey::Image { .. } => false,
            };
            if is_cursor_row {
                window.handle_input(
                    &ed.focus,
                    ElementInputHandler::new(bounds, self.editor.clone()),
                    cx,
                );
            }
        }
        // Right-align RTL rows: shift every row-local x by the leftover.
        let over = bounds.size.width - paint.vrow.width;
        let dx = if paint.rtl && over > px(0.0) {
            over
        } else {
            px(0.0)
        };
        for (x0, x1) in &paint.sel_quads {
            window.paint_quad(fill(
                Bounds::from_corners(
                    point(bounds.left() + dx + *x0, bounds.top()),
                    point(bounds.left() + dx + *x1, bounds.bottom()),
                ),
                color::selection(),
            ));
        }
        // Paint. Real-engine RTL lines already carry visual positions: paint
        // the whole line unmodified (`raw`); the piece path only exists for
        // fake/test shapers that lay glyphs out in logical order.
        if let Some(raw) = paint.raw.take() {
            raw.paint(
                point(bounds.left() + dx, bounds.top()),
                self.height,
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            )
            .unwrap_or(());
        } else {
            // Paint grapheme pieces in visual (left→right) order.
            for (vp, sp) in paint.vrow.pieces.iter().zip(paint.pieces.iter()) {
                sp.paint(
                    point(bounds.left() + dx + vp.x, bounds.top()),
                    self.height,
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .unwrap_or(());
            }
        }
        let ed = self.editor.read(cx);
        let show_caret =
            paint.cursor_x.is_some() && paint.sel_quads.is_empty() && ed.focus.is_focused(window);
        if let (Some(x), true) = (paint.cursor_x, show_caret) {
            window.paint_quad(fill(
                Bounds::new(
                    point(bounds.left() + dx + x, bounds.top() + px(2.0)),
                    size(px(2.0), bounds.bottom() - bounds.top() - px(4.0)),
                ),
                color::on_surface(),
            ));
        }
    }
}

/// Zero-height input sink for picture-only lines. `BodyRow` registers the
/// IME/input handler for text rows in its paint; picture blocks are plain
/// divs with no paint hook, so without this typing while a picture is
/// selected would go nowhere. This element paints nothing and only calls
/// `window.handle_input` when the caret sits on its image line — the edit
/// itself opens a paragraph below the picture (image preserved).
struct ImageInput {
    editor: Entity<Editor>,
    line: usize,
}

impl Element for ImageInput {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = px(0.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let ed = self.editor.read(cx);
        if ed.field == Field::Body && ed.cursor.0 == self.line {
            window.handle_input(
                &ed.focus,
                ElementInputHandler::new(bounds, self.editor.clone()),
                cx,
            );
        }
    }
}

/// Char column → byte offset (clamped).
fn byte_col(s: &str, col: usize) -> usize {
    s.char_indices()
        .nth(col)
        .map(|(i, _)| i)
        .unwrap_or(s.len())
}

#[cfg(test)]
mod ui_key_tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn write_doc(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("+++\ntitle = \"T\"\n+++\n{body}")).unwrap();
        path
    }

    /// Regression test for the End/Home bug: on RTL lines End must go to
    /// the logical line end (not the visual start), Home to logical start.
    #[gpui::test]
    async fn home_end_use_logical_line_ends(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-key-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "سلام دنیا\nhello world\n");

        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut ed = Editor::new(cx);
            ed.open(doc, cx);
            ed
        });

        let window = cx
            .update(|cx| {
                cx.open_window(
                    gpui::WindowOptions::default(),
                    {
                        let editor = editor.clone();
                        move |_, _| editor.clone()
                    },
                )
            })
            .await
            .unwrap();

        let mut cx = VisualTestContext::from_window(window.into(), cx);
        // Nothing is focused, so key dispatch starts at the root view —
        // our editor, which carries key_context("Editor").
        cx.run_until_parked();

        // RTL line 0: End → logical end, Home → logical start.
        cx.simulate_keystrokes("end");
        let cursor = editor.read_with(&cx, |ed, _| ed.cursor);
        assert_eq!(cursor, (0, 9), "End on RTL line must go to logical end");

        cx.simulate_keystrokes("home");
        let cursor = editor.read_with(&cx, |ed, _| ed.cursor);
        assert_eq!(cursor, (0, 0), "Home on RTL line must go to logical start");

        // LTR line 1 ("hello world"): same expectations.
        cx.simulate_keystrokes("down end");
        let cursor = editor.read_with(&cx, |ed, _| ed.cursor);
        assert_eq!(cursor, (1, 11), "End on LTR line must go to logical end");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Visual-order regression: GPUI shapes RTL in logical order, so the
    /// editor reorders graphemes into visual (left→right) order for paint,
    /// caret, selection and hit-testing. Cosmic-text is the ground truth
    /// (its glyph x positions already run right→left for pure RTL).
    #[gpui::test]
    async fn debug_rtl_glyph_order(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-rtl-debug");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "سلام\n");

        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut ed = Editor::new(cx);
            ed.open(doc, cx);
            ed
        });

        let window = cx
            .update(|cx| {
                cx.open_window(
                    gpui::WindowOptions::default(),
                    {
                        let editor = editor.clone();
                        move |_, _| editor.clone()
                    },
                )
            })
            .await
            .unwrap();

        let cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();

        // 1. Visual mapping: byte index reported while sweeping x left→right.
        // With the bidi fix this must read last-to-first for pure RTL.
        let report = editor.read_with(&cx, |ed, _| {
            ed.row_geoms
                .iter()
                .map(|(k, (bounds, vrow))| {
                    let w = vrow.width;
                    let mut seq = Vec::new();
                    let mut x = px(0.0);
                    while x < w {
                        seq.push(super::bidi::byte_for_x(vrow, x, false));
                        x = x + px(6.0);
                    }
                    let text: String = vrow
                        .pieces
                        .iter()
                        .map(|p| format!("{:?}", p.byte_range))
                        .collect::<Vec<_>>()
                        .join(",");
                    (format!("{k:?}"), format!("{bounds:?}"), text, seq)
                })
                .collect::<Vec<_>>()
        });
        for (key, bounds, text, seq) in &report {
            eprintln!("GPUI ROW {key} bounds={bounds} text={text:?}");
            eprintln!("  byte index by visual x (left→right): {seq:?}");
        }
        // The body row for "سلام" (8 bytes, 4 graphemes) must paint in
        // reverse logical order: last grapheme leftmost.
        let body_seq = report
            .iter()
            .find(|(k, _, _, _)| k.contains("Body"))
            .map(|(_, _, _, s)| s.clone())
            .unwrap_or_default();
        assert!(!body_seq.is_empty(), "body row must be painted");
        // Left edge reports the logical end, and the sweep never increases
        // (visual left→right == logical last→first for pure RTL).
        assert_eq!(*body_seq.first().unwrap(), 8);
        for w in body_seq.windows(2) {
            assert!(w[0] >= w[1], "RTL visual sweep must be non-increasing: {body_seq:?}");
        }

        // 2. Cosmic ground truth: shape the same word directly.
        let mut font_system = cosmic_text::FontSystem::new();
        font_system.db_mut().load_system_fonts();
        let mut buffer = cosmic_text::Buffer::new(
            &mut font_system,
            cosmic_text::Metrics::new(20.0, 24.0),
        );
        buffer.set_size(None, None);
        let attrs = cosmic_text::Attrs::new();
        buffer.set_text("سلام", &attrs, cosmic_text::Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut font_system, false);
        for line in buffer.lines.iter() {
            for layout in line.layout_opt().into_iter().flatten() {
                for glyph in &layout.glyphs {
                    eprintln!(
                        "COSMIC glyph byte={} x={:.1} w={:.1}",
                        glyph.start, glyph.x, glyph.w
                    );
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// WYSIWYG: `**English**` paints as `English` (markers hidden, bold run
    /// present) while the file keeps full Markdown source.
    #[gpui::test]
    async fn bold_renders_without_markers(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-wysiwyg-bold");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "This is **English** in the middle.\n");

        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut ed = Editor::new(cx);
            ed.open(doc, cx);
            ed
        });
        let window = cx
            .update(|cx| {
                cx.open_window(
                    gpui::WindowOptions::default(),
                    {
                        let editor = editor.clone();
                        move |_, _| editor.clone()
                    },
                )
            })
            .await
            .unwrap();
        let cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();

        // Source keeps markers; display strips them with a bold run.
        let (src, display, runs) = editor.read_with(&cx, |ed, _| {
            let src = ed.lines.first().cloned().unwrap_or_default();
            let view = ed.line_view(0).cloned().unwrap_or_default();
            (src, view.display.clone(), view.runs.clone())
        });
        assert_eq!(src, "This is **English** in the middle.");
        assert_eq!(display, "This is English in the middle.");
        assert_eq!(runs.len(), 1);
        assert!(runs[0].style.bold);
        assert_eq!(&display[runs[0].range.clone()], "English");
        // Caret inside bold (source `E` at byte 10) maps into the bold run.
        let disp = editor.read_with(&cx, |ed, _| {
            ed.line_view(0).map(|v| v.source_to_display(10)).unwrap_or(0)
        });
        assert_eq!(disp, 8);
        let back = editor.read_with(&cx, |ed, _| {
            ed.line_view(0).map(|v| v.display_to_source(8)).unwrap_or(0)
        });
        assert_eq!(back, 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// WYSIWYG: a picture-only line is an image block (no text rows).
    #[gpui::test]
    async fn image_block_has_no_text_rows(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-wysiwyg-img");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "hello\n![alt](/images/x.png)\nworld\n");

        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut ed = Editor::new(cx);
            ed.open(doc, cx);
            ed
        });
        let window = cx
            .update(|cx| {
                cx.open_window(
                    gpui::WindowOptions::default(),
                    {
                        let editor = editor.clone();
                        move |_, _| editor.clone()
                    },
                )
            })
            .await
            .unwrap();
        let cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();

        let is_img = editor.read_with(&cx, |ed, _| ed.image_block(1).is_some());
        assert!(is_img, "line 1 must parse as an image block");
        // Wrap cache: image lines carry no text rows.
        let rows = editor.read_with(&cx, |ed, _| {
            ed.wrap_cache
                .as_ref()
                .and_then(|(_, _, all)| all.get(1).cloned())
        });
        assert_eq!(rows, Some(Vec::new()));
        // Typing while the picture is selected opens a paragraph below,
        // preserving the picture source.
        editor.update(&mut cx.to_async(), |ed, cx| {
            ed.cursor = (1, 0);
            ed.field = Field::Body;
            ed.insert_text("hi", cx);
        });
        let lines = editor.read_with(&cx, |ed, _| ed.lines.clone());
        assert_eq!(lines[1], "![alt](/images/x.png)");
        assert_eq!(lines[2], "hi");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Toolbar anchor: with a selection on line 1 the chip belongs to
    /// line 1 (not the top of the page); with no selection there is no
    /// anchor at all.
    #[gpui::test]
    async fn toolbar_anchors_to_selection_line(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-toolbar-anchor");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "first\nsecond\nthird\n");

        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut ed = Editor::new(cx);
            ed.open(doc, cx);
            ed
        });
        let window = cx
            .update(|cx| {
                cx.open_window(
                    gpui::WindowOptions::default(),
                    {
                        let editor = editor.clone();
                        move |_, _| editor.clone()
                    },
                )
            })
            .await
            .unwrap();
        let cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();

        // No selection → no toolbar.
        let anchor = editor.read_with(&cx, |ed, _| ed.toolbar_anchor());
        assert_eq!(anchor, None);

        // Select "eco" on line 1 ("second"): anchor must be line 1.
        editor.update(&mut cx.to_async(), |ed, cx| {
            ed.field = Field::Body;
            ed.anchor = Some((1, 1));
            ed.cursor = (1, 4);
            ed.desired_col = 4;
            cx.notify();
        });
        cx.run_until_parked();
        let anchor = editor.read_with(&cx, |ed, _| ed.toolbar_anchor());
        assert!(
            matches!(anchor, Some((1, Some(_)))),
            "toolbar must anchor to line 1, got {anchor:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression: mouse-wheel over a long document must move the content
    /// (the canvas keeps `overflow_y_scroll` no matter what blocks render).
    #[gpui::test]
    async fn wheel_scroll_moves_content(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-scroll");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let body = (0..200).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n") + "\n";
        let path = write_doc(&dir, "post.md", &body);

        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut ed = Editor::new(cx);
            ed.open(doc, cx);
            ed
        });
        let window = cx
            .update(|cx| {
                cx.open_window(
                    gpui::WindowOptions::default(),
                    {
                        let editor = editor.clone();
                        move |_, _| editor.clone()
                    },
                )
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();

        // Scroll offset before/after: the handle updates synchronously in
        // the scroll listener, independent of repaint timing.
        let off_before = editor.read_with(&cx, |ed, _| ed.scroll.offset());
        // Wheel over visible content (row 5 is above the fold).
        let center = editor.read_with(&cx, |ed, _| {
            ed.row_geoms
                .iter()
                .find_map(|(k, (b, _))| matches!(k, RowKey::Body { line: 5, .. }).then_some(*b))
                .map(|b| b.center())
                .unwrap_or_default()
        });
        for dy in [-240.0] {
            cx.update(|window, cx| {
                use gpui::{Modifiers, PlatformInput, ScrollDelta, ScrollEvent};
                window.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position: center,
                        delta: ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(dy))),
                        modifiers: Modifiers::default(),
                        touch_phase: Default::default(),
                        source: Default::default(),
                    }),
                    cx,
                );
            });
            cx.run_until_parked();
        }
        let off_after = editor.read_with(&cx, |ed, _| ed.scroll.offset());
        eprintln!("scroll offsets: before={off_before:?} after={off_after:?}");
        assert!(
            off_after.y < off_before.y,
            "wheel down must move the canvas scroll offset up, before={off_before:?} after={off_after:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Diagnostic: does a mouse click on a body row move the caret?
    /// (Isolates hit-testing from wheel handling.)
    #[gpui::test]
    async fn click_moves_caret(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-click");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let body = (0..200).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n") + "\n";
        let path = write_doc(&dir, "post.md", &body);

        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut ed = Editor::new(cx);
            ed.open(doc, cx);
            ed
        });
        let window = cx
            .update(|cx| {
                cx.open_window(
                    gpui::WindowOptions::default(),
                    {
                        let editor = editor.clone();
                        move |_, _| editor.clone()
                    },
                )
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();

        let center = editor.read_with(&cx, |ed, _| {
            ed.row_geoms
                .iter()
                .find_map(|(k, (b, _))| matches!(k, RowKey::Body { line: 2, .. }).then_some(*b))
                .map(|b| b.center())
                .unwrap_or_default()
        });
        eprintln!("click at {center:?}");
        cx.simulate_mouse_down(center, gpui::MouseButton::Left, Default::default());
        cx.simulate_mouse_up(center, gpui::MouseButton::Left, Default::default());
        cx.run_until_parked();
        let cursor = editor.read_with(&cx, |ed, _| ed.cursor);
        eprintln!("cursor after click: {cursor:?}");
        assert_eq!(cursor.0, 2, "click on line 2 must move caret there");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Harness sanity: a trivial scrollable div with plain text children.
    /// If THIS doesn't scroll either, wheel dispatch itself doesn't work
    /// headless (not an editor bug).
    #[gpui::test]
    async fn wheel_scroll_plain_div(cx: &mut TestAppContext) {
        use gpui::{ScrollHandle, div, px};
        struct Probe {
            handle: ScrollHandle,
        }
        impl gpui::Render for Probe {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                div()
                    .id("probe-scroll")
                    .overflow_y_scroll()
                    .track_scroll(&self.handle)
                    .children((0..200).map(|i| div().h(px(32.0)).child(format!("line {i}"))))
            }
        }
        let probe = cx.new(|_| Probe { handle: ScrollHandle::new() });
        let window = cx
            .update(|cx| {
                cx.open_window(
                    gpui::WindowOptions::default(),
                    {
                        let probe = probe.clone();
                        move |_, _| probe.clone()
                    },
                )
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let before = probe.read_with(&cx, |p, _| p.handle.offset());
        cx.update(|window, cx| {
            use gpui::{Modifiers, PlatformInput, ScrollDelta, ScrollEvent};
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: gpui::point(gpui::px(100.0), gpui::px(100.0)),
                    delta: ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-240.0))),
                    modifiers: Modifiers::default(),
                    touch_phase: Default::default(),
                    source: Default::default(),
                }),
                cx,
            );
        });
        cx.run_until_parked();
        let after = probe.read_with(&cx, |p, _| p.handle.offset());
        eprintln!("probe scroll offsets: before={before:?} after={after:?}");
        assert_ne!(before, after, "plain scroll div must move on wheel");
    }
}

#[cfg(test)]
mod tests {
    use super::is_rtl_line;

    #[test]
    fn detects_persian_and_arabic_as_rtl() {
        assert!(is_rtl_line("سلام دنیا"));
        assert!(is_rtl_line("مرحبا بالعالم"));
        assert!(is_rtl_line("שלום עולם"));
    }

    #[test]
    fn defaults_to_ltr() {
        assert!(!is_rtl_line("Hello world"));
        assert!(!is_rtl_line(""));
        assert!(!is_rtl_line("123 !?"));
        assert!(!is_rtl_line("rust."));
    }

    #[test]
    fn first_strong_char_wins() {
        // Leading neutrals/digits are skipped (UAX#9 P2/P3 simplification).
        assert!(is_rtl_line("123 سلام"));
        assert!(!is_rtl_line("123 abc"));
        assert!(is_rtl_line("=>) برای همین کار"));
        assert!(!is_rtl_line("(see) notes"));
    }
}
