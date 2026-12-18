//! Centered writing canvas and revisioned background autosave.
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
mod attachments;
mod find;
mod outline;

use std::ops::Range;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

use futures_channel::oneshot;
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Div, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId, ImageSource, IntoElement,
    KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    Pixels, Point, Resource, ShapedLine, SharedString, Stateful, Style, Task, TextRun,
    UTF16Selection, Window, div, fill, img, point, prelude::*, px, relative, size,
};

use crate::Root;
use crate::hugo::document::{DiskConflict, DiskSnapshot};
use crate::hugo::{Frontmatter, OpenDoc};
use crate::{BoldSel, CopySel, CutSel, ItalicSel, PasteSel, RedoDoc, SaveDoc, SelectAll, ToggleMarkdown, UndoDoc};
use crate::theme::{color::Palette, font, pt, radius, r#type};

use super::italic::ItalicGlyphs;
use super::{
    bidi, floating_toolbar, inline_inserter,
    markdown::{self, Block, LineKind, LineView},
    text_field::TextField,
};

const SAVE_DEBOUNCE: Duration = Duration::from_millis(200);
const SAVE_MAX_DELAY: Duration = Duration::from_millis(750);

/// Fenced code blocks paint tighter and monospaced, like the Hugo output.
const CODE_FONT_SIZE: f32 = 16.0;
const CODE_LINE_H: f32 = 26.0;

/// Distance the floating selection chip is lifted above its row so it
/// floats without reflowing the text (chip height + a small gap).
const TOOLBAR_OFFSET: f32 = 40.0;

fn mono_font(mut base: gpui::Font) -> gpui::Font {
    base.family = font::MONO.into();
    base
}

fn prose_font(mut base: gpui::Font, block: Block) -> gpui::Font {
    base.family = font::BODY.into();
    base.weight = if matches!(block, Block::Heading(_)) {
        gpui::FontWeight::SEMIBOLD
    } else {
        gpui::FontWeight::NORMAL
    };
    base
}

fn block_metrics(block: Block) -> (Pixels, Pixels) {
    let (size, height) = match block {
        Block::Heading(1) => (r#type::HEADLINE_LG_SIZE, r#type::HEADLINE_LG_LINE),
        Block::Heading(2) => (r#type::HEADLINE_MD_SIZE, r#type::HEADLINE_MD_LINE),
        _ => (r#type::BODY_SIZE, r#type::BODY_LINE),
    };
    (px(size), px(height))
}

fn block_inset(block: Block, markers_visible: bool) -> Pixels {
    if markers_visible {
        return px(0.0);
    }
    match block {
        Block::Bullet | Block::Quote => px(pt::LG),
        Block::Ordered(number) => px(pt::LG + 12.0 * number.checked_ilog10().unwrap_or(0) as f32),
        _ => px(0.0),
    }
}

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

struct LinkPrompt {
    position: Point<Pixels>,
    selection: (Pos, Pos),
    input: Entity<TextField>,
    error: Option<&'static str>,
}

type SaveResult = Result<(), String>;

struct SaveWrite {
    revision: u64,
    worker: JoinHandle<std::io::Result<(DiskSnapshot, Instant)>>,
    _completion: Task<()>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct HeaderRevision {
    document: u64,
    header: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct DocumentRevision {
    pub(crate) document: u64,
    revision: u64,
}

pub(crate) struct MediaInsertion {
    revision: DocumentRevision,
    position: Pos,
}

pub(crate) struct EditorTabState {
    disk: DiskSnapshot,
    title_cursor: usize,
    cursor: Pos,
    anchor: Option<Pos>,
    field: Field,
    scroll_offset: Point<Pixels>,
    history: Vec<Snap>,
    h_idx: usize,
}

pub struct Editor {
    root: Option<Entity<Root>>,
    focus: FocusHandle,
    /// Scroll state of the writing canvas (`editor-scroll`). Lets tests
    /// observe the scroll offset and lets future edits keep the caret
    /// visible; rendering itself is unchanged.
    scroll: gpui::ScrollHandle,
    path: Option<std::path::PathBuf>,
    disk: DiskSnapshot,
    fm: Frontmatter,
    title: String,
    title_cursor: usize,
    lines: Vec<String>,
    cursor: Pos,
    anchor: Option<Pos>,
    field: Field,
    desired_col: usize,
    vertical_x: Option<Pixels>,
    caret_affinity: Option<(RowKey, Pixels)>,
    dirty: bool,
    document: u64,
    revision: u64,
    header_revision: u64,
    original_body: String,
    original_lines: String,
    save_error: Option<String>,
    conflict: Option<String>,
    copied_revision: Option<DocumentRevision>,
    pending_since: Option<Instant>,
    save_deadline: Option<Instant>,
    save_timer: Option<Task<()>>,
    save_write: Option<SaveWrite>,
    save_waiters: Vec<(u64, oneshot::Sender<SaveResult>)>,
    last_save_started: Option<Instant>,
    focus_needed: bool,
    reveal_after_layout: bool,
    /// Show raw markdown markers instead of hiding them.
    show_markdown: bool,
    /// Expanded (`×/img/code/…`) vs collapsed (`+`) block inserter (Phase 4).
    inserter_open: bool,
    link_prompt: Option<LinkPrompt>,
    find_bar: Option<find::FindBar>,
    image_prompt: Option<attachments::ImagePrompt>,
    media_drop: Option<Pos>,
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
    /// Undo snapshots, with the live state at `h_idx` saved on the first undo.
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
            disk: DiskSnapshot::Missing,
            fm: Frontmatter::empty_toml(),
            title: String::new(),
            title_cursor: 0,
            lines: Vec::new(),
            cursor: (0, 0),
            anchor: None,
            field: Field::Body,
            desired_col: 0,
            vertical_x: None,
            caret_affinity: None,
            dirty: false,
            document: 0,
            revision: 0,
            header_revision: 0,
            original_body: String::new(),
            original_lines: String::new(),
            save_error: None,
            conflict: None,
            copied_revision: None,
            pending_since: None,
            save_deadline: None,
            save_timer: None,
            save_write: None,
            save_waiters: Vec::new(),
            last_save_started: None,
            focus_needed: false,
            reveal_after_layout: false,
            show_markdown: false,
            inserter_open: false,
            link_prompt: None,
            find_bar: None,
            image_prompt: None,
            media_drop: None,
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
        if self.path.as_ref() != Some(&doc.path) {
            self.scroll.set_offset(Point::default());
        }
        self.link_prompt = None;
        self.find_bar = None;
        self.image_prompt = None;
        self.media_drop = None;
        let mut lines: Vec<String> = doc.body.lines().map(str::to_string).collect();
        if doc.body.ends_with('\n')
            && lines.last().is_some_and(|line| {
                markdown::is_blank_line(line)
                    || (markdown::hard_break_suffix(line) > 0
                        && markdown::block_content(line).0 == Block::Text
                        && markdown::line_kinds(&lines).last() == Some(&LineKind::Text))
            })
        {
            // Reopen the editable row after a trailing paragraph or hard break.
            lines.push(String::new());
        }
        if lines.is_empty() {
            lines.push(String::new());
        }
        self.path = Some(doc.path.clone());
        self.disk = doc.disk;
        self.fm = doc.fm;
        self.title_cursor = doc.title.chars().count();
        self.title = doc.title;
        self.original_lines = lines.join("\n");
        self.original_body = doc.body;
        self.lines = lines;
        self.cursor = (0, 0);
        self.anchor = None;
        self.field = Field::Body;
        self.desired_col = 0;
        self.vertical_x = None;
        self.caret_affinity = None;
        self.dirty = false;
        debug_assert!(self.save_write.is_none());
        self.document += 1;
        self.revision = 0;
        self.header_revision = 0;
        self.save_timer = None;
        self.pending_since = None;
        self.save_deadline = None;
        self.save_error = None;
        self.conflict = None;
        self.copied_revision = None;
        self.save_waiters.clear();
        self.last_save_started = None;
        self.focus_needed = true;
        self.reveal_after_layout = false;
        self.history.clear();
        self.h_idx = 0;
        self.last_op = None;
        self.marked = None;
        // Drop the display/wrap caches: line identity changed wholesale.
        self.view_cache = None;
        self.wrap_cache = None;
        self.content_rev = self.content_rev.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn clear_document(&mut self, cx: &mut Context<Self>) {
        let mut empty = Self::new(cx);
        empty.root = self.root.take();
        debug_assert!(self.save_write.is_none());
        empty.document = self.document + 1;
        empty.show_markdown = self.show_markdown;
        *self = empty;
        cx.notify();
    }

    pub(crate) fn take_tab_state(&mut self) -> EditorTabState {
        EditorTabState {
            disk: self.disk.clone(),
            title_cursor: self.title_cursor,
            cursor: self.cursor,
            anchor: self.anchor,
            field: self.field,
            scroll_offset: self.scroll.offset(),
            history: std::mem::take(&mut self.history),
            h_idx: self.h_idx,
        }
    }

    pub(crate) fn restore_tab_state(&mut self, state: EditorTabState) {
        // A tab may have changed on disk while inactive. Its old byte
        // offsets and undo snapshots only apply to the saved version.
        if self.disk != state.disk {
            return;
        }
        let title_len = self.title.chars().count();
        let lines = &self.lines;
        let clamp_body = |(line, col): Pos| {
            let line = line.min(lines.len() - 1);
            (line, col.min(lines[line].chars().count()))
        };
        self.title_cursor = state.title_cursor.min(title_len);
        self.cursor = clamp_body(state.cursor);
        self.desired_col = self.cursor.1;
        self.anchor = state.anchor.map(|pos| match state.field {
            Field::Title => (0, pos.1.min(title_len)),
            Field::Body => clamp_body(pos),
        });
        self.field = state.field;
        self.scroll.set_offset(state.scroll_offset);
        self.history = state.history;
        self.h_idx = state.h_idx;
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
        if self.fm.source() != snap.fm.source() || self.fm.has_header() != snap.fm.has_header() {
            self.header_revision += 1;
        }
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
        self.history.truncate(self.h_idx);
        self.history.push(self.snap());
        if self.history.len() > 100 {
            self.history.remove(0);
        }
        self.h_idx = self.history.len();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if self.h_idx == 0 || self.history.is_empty() {
            return;
        }
        if self.h_idx == self.history.len() {
            self.history.push(self.snap());
        }
        self.h_idx -= 1;
        let snap = self.history[self.h_idx].clone();
        self.restore(snap);
        self.last_op = None;
        self.after_edit(cx);
        self.restore_find_selection(cx);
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
        self.restore_find_selection(cx);
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub(crate) fn matches_disk(&self, doc: &OpenDoc) -> bool {
        self.path.as_ref() == Some(&doc.path) && self.disk == doc.disk
    }

    #[cfg(test)]
    pub(crate) fn document_body(&self) -> String {
        self.lines.join("\n")
    }

    pub fn status_text(&self) -> String {
        if self.path.is_none() {
            return "No file".to_string();
        }
        if self.conflict.is_some() || self.save_error.is_some() {
            "Save blocked".to_string()
        } else if self.dirty {
            "Saving…".to_string()
        } else {
            "Saved".to_string()
        }
    }

    // ---------- selection ----------

    /// Used by render to decide toolbar visibility.
    fn has_selection(&self) -> bool {
        self.norm_range().is_some()
    }

    fn position(&self) -> Pos {
        if self.field == Field::Title {
            (0, self.title_cursor)
        } else {
            self.cursor
        }
    }

    fn set_position(&mut self, pos: Pos) {
        self.vertical_x = None;
        self.caret_affinity = None;
        if self.field == Field::Title {
            self.title_cursor = pos.1;
        } else {
            self.cursor = pos;
            self.desired_col = pos.1;
        }
    }

    fn extend_selection(&mut self, extend: bool) {
        if extend {
            self.anchor = self.anchor.or(Some(self.position()));
        } else {
            self.anchor = None;
        }
    }

    fn norm_range(&self) -> Option<(Pos, Pos)> {
        let a = self.anchor?;
        let cursor = self.position();
        if a == cursor {
            return None;
        }
        Some((a.min(cursor), a.max(cursor)))
    }

    fn selected_text(&self) -> String {
        let Some((s, e)) = self.norm_range() else {
            return String::new();
        };
        if self.field == Field::Title {
            return self.title[byte_col(&self.title, s.1)..byte_col(&self.title, e.1)].to_string();
        }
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
            self.anchor = None;
            return false;
        };
        if self.field == Field::Title {
            let range = byte_col(&self.title, s.1)..byte_col(&self.title, e.1);
            self.title.replace_range(range, "");
        } else if s.0 == e.0 {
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
        self.set_position(s);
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
        if let Some((mut s, mut e)) = self.norm_range() {
            let selected = self.selected_text();
            let mut sel = selected.as_str();
            if s.0 == e.0 && before == after && matches!(before, "*" | "**") {
                sel = selected.trim();
                if sel.is_empty() {
                    return;
                }
                // Markdown emphasis delimiters must touch the text.
                s.1 += selected.chars().take_while(|c| c.is_whitespace()).count();
                e.1 -= selected.chars().rev().take_while(|c| c.is_whitespace()).count();
            }
            self.checkpoint(OpKind::Structural);
            self.anchor = Some(s);
            self.cursor = e;
            // Toggle off when the selection already carries the markers:
            // either the selection *is* `**text**`, or the markers hug it
            // (`**|text|**`). Without this, pressing B twice nests strong
            // (`****text****`) and leaks markers into the display.
            if !before.is_empty() && !after.is_empty() {
                if sel.len() >= before.len() + after.len()
                    && sel.starts_with(before)
                    && sel.ends_with(after)
                {
                    let inner = sel[before.len()..sel.len() - after.len()].to_string();
                    self.delete_selection();
                    self.insert_at_cursor(&inner, cx);
                    self.anchor = Some(s);
                    self.after_edit(cx);
                    return;
                }
                if s.0 == e.0 {
                    let line = self.lines[s.0].clone();
                    let sb = byte_col(&line, s.1);
                    let eb = byte_col(&line, e.1);
                    if sb >= before.len()
                        && line[..sb].ends_with(before)
                        && line[eb..].starts_with(after)
                    {
                        let mut joined = String::with_capacity(line.len());
                        joined.push_str(&line[..sb - before.len()]);
                        joined.push_str(&line[sb..eb]);
                        joined.push_str(&line[eb + after.len()..]);
                        self.lines[s.0] = joined;
                        self.cursor = (s.0, s.1 - before.chars().count());
                        self.anchor = Some((s.0, e.1 - after.chars().count()));
                        self.after_edit(cx);
                        return;
                    }
                }
            }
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
            self.checkpoint(OpKind::Structural);
            self.anchor = None;
            self.insert_at_cursor(&format!("{before}{after}"), cx);
            // Put the caret between the markers.
            let (l, c) = self.cursor;
            self.cursor = (l, c.saturating_sub(after.chars().count()));
        }
        self.after_edit(cx);
    }

    pub(super) fn prompt_for_link(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(selection) = self.norm_range() else {
            return;
        };
        let row_bottom = self.toolbar_anchor().and_then(|(line, row)| {
            let (_, _, rows) = self.wrap_cache.as_ref()?;
            let byte_start = rows.get(line)?.get(row?)?.0;
            let (bounds, _) = self.row_geoms.get(&RowKey::Body { line, byte_start })?;
            Some(bounds.bottom())
        });
        let input = cx.new(|cx| TextField::new("link-url", false, cx));
        window.focus(&input.read(cx).focus_handle(cx), cx);
        self.link_prompt = Some(LinkPrompt {
            position: point(position.x, row_bottom.unwrap_or(position.y)),
            selection,
            input,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn close_link_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.link_prompt.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    pub(super) fn confirm_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = &mut self.link_prompt else {
            return;
        };
        let address = prompt.input.read(cx).text().trim();
        let ((line, start), (last_line, end)) = prompt.selection;
        let error = if address.is_empty() || address.chars().any(char::is_control) {
            Some("Enter a link URL.")
        } else if line != last_line || markdown::line_kinds(&self.lines)[line] != LineKind::Text {
            Some("Select text on one line outside a code block.")
        } else if markdown::parse_image_block(&self.lines[line]).is_some() {
            Some("Select text to link.")
        } else {
            None
        };
        if let Some(error) = error {
            prompt.error = Some(error);
            cx.notify();
            return;
        }
        let source = &self.lines[line];
        let range = byte_col(source, start)..byte_col(source, end);
        let replacement = markdown::format_link(&source[range.clone()], address);
        self.checkpoint(OpKind::Structural);
        self.lines[line].replace_range(range, &replacement);
        self.anchor = None;
        self.set_position((line, start + replacement.chars().count()));
        self.close_link_prompt(window, cx);
        self.after_edit(cx);
    }

    // ---------- keyboard ----------

    fn handle_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.path.is_none() {
            return;
        }
        let ks = &ev.keystroke;
        let mods = &ks.modifiers;
        let key = ks.key.as_str();
        let shift = mods.shift;
        let mac = cfg!(target_os = "macos");
        let word = !mods.platform
            && if mac {
                mods.alt && !mods.control
            } else {
                mods.control && !mods.alt
            };
        if key == "enter"
            && !mods.alt
            && (mods.control || (mac && mods.platform) || (shift && !mods.platform))
        {
            self.insert_newline(true, cx);
        } else if word {
            match key {
                "left" | "right" => self.move_horizontal(key == "right", true, shift),
                "up" | "down" => self.move_paragraph(key == "down", shift),
                "home" | "end" => self.move_to_edge(key == "end", true, shift),
                "backspace" | "delete" => self.delete_word(key == "delete", cx),
                _ => return,
            }
        } else if mac && mods.platform && !mods.control && !mods.alt {
            match key {
                "left" | "right" => {
                    self.move_to_edge((key == "right") != self.active_line_is_rtl(), false, shift)
                }
                "up" | "down" => self.move_to_edge(key == "down", true, shift),
                _ => return,
            }
        } else {
            if mods.platform || mods.control || mods.alt {
                return;
            }
            // Printable text is committed by EntityInputHandler.
            match key {
                "backspace" => self.backspace(cx),
                "delete" => self.delete(cx),
                "enter" => self.insert_newline(false, cx),
                "tab" if !ev.is_held => {
                    if shift || self.field == Field::Title {
                        self.field = if shift { Field::Title } else { Field::Body };
                        self.anchor = None;
                    } else {
                        self.insert_text("  ", cx);
                    }
                }
                "escape" => self.anchor = None,
                "left" | "right" => self.move_horizontal(key == "right", false, shift),
                "up" | "down" => self.move_vertical(if key == "up" { -1 } else { 1 }, shift),
                "pageup" | "pagedown" => self.move_page(key == "pagedown", shift),
                "home" | "end" => self.move_to_edge(key == "end", false, shift),
                _ => return,
            }
        }
        self.reveal_caret();
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    fn focus_me(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    // ---------- editing ops ----------

    fn cursor_line_is_image(&self) -> bool {
        let (l, _) = self.cursor;
        !self.show_markdown && self.field == Field::Body
            && self.lines.get(l).is_some_and(|s| markdown::parse_image_block(s).is_some())
    }

    fn insert_at_cursor(&mut self, text: &str, _cx: &mut Context<Self>) {
        if self.field == Field::Title {
            let text = text.replace(['\r', '\n'], "");
            let byte = byte_col(&self.title, self.title_cursor);
            self.title.insert_str(byte, &text);
            self.title_cursor += text.chars().count();
            return;
        }
        let (l, c) = self.cursor;
        // Typing on an image-only line must not corrupt its Markdown.
        // Open a fresh paragraph below the picture instead.
        if self.cursor_line_is_image() {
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
        self.checkpoint(OpKind::Type);
        self.delete_selection();
        self.insert_at_cursor(text, cx);
        self.after_edit(cx);
    }

    fn backspace(&mut self, cx: &mut Context<Self>) {
        if self.field == Field::Title {
            if self.title_cursor == 0 && !self.has_selection() {
                return;
            }
            self.checkpoint(OpKind::Type);
            if self.delete_selection() {
                self.after_edit(cx);
                return;
            }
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
        let quote_prefix = markdown::quote_prefix(&self.lines[l]).0;
        let at_quote_start = !self.show_markdown
            && !quote_prefix.is_empty()
            && c <= quote_prefix.len();
        let previous = if c == 0 || at_quote_start {
            self.adjacent_body_line(l, false)
                .filter(|&line| c == 0 || self.hard_break_at(line) > 0)
        } else {
            None
        };
        if let Some(previous) = previous {
            self.join_lines(previous, l);
        } else if c > 0 {
            let (pre, post) = split_at(&self.lines[l], c);
            let mut chars: Vec<char> = pre.chars().collect();
            chars.pop();
            self.lines[l] = format!("{}{}", chars.into_iter().collect::<String>(), post);
            self.cursor = (l, c - 1);
        } else {
            return;
        }
        self.desired_col = self.cursor.1;
        self.after_edit(cx);
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        if self.field == Field::Title {
            if self.title_cursor >= self.title.chars().count() && !self.has_selection() {
                return;
            }
            self.checkpoint(OpKind::Type);
            if self.delete_selection() {
                self.after_edit(cx);
                return;
            }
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
        let len = self.lines[l].chars().count() - self.hidden_hard_break(l);
        if c < len {
            let (pre, post) = split_at(&self.lines[l], c);
            let mut chars = post.chars();
            chars.next();
            self.lines[l] = format!("{pre}{}", chars.collect::<String>());
        } else if let Some(next) = self.adjacent_body_line(l, true) {
            self.join_lines(l, next);
        } else {
            return;
        }
        self.after_edit(cx);
    }

    /// One blank Markdown line supplies the paragraph gap in the writing
    /// canvas. Extra blank lines remain editable, as does the separator in
    /// source mode. All source lines still participate in selection and save.
    fn paragraph_separator(&self, line: usize, kinds: Option<&[LineKind]>) -> bool {
        if line == 0 || line + 1 >= self.lines.len() || !markdown::is_blank_line(&self.lines[line]) {
            return false;
        }
        let mut preceding = line - 1;
        if preceding > 0
            && markdown::is_blank_line(&self.lines[preceding])
            && markdown::hard_break_suffix(&self.lines[preceding - 1]) > 0
        {
            // A pending empty hard-break row can precede the separator.
            preceding -= 1;
        } else if markdown::hard_break_suffix(&self.lines[preceding]) > 0
            && markdown::is_blank_line(&self.lines[line + 1])
        {
            return false;
        }
        (markdown::is_unindented_prose(&self.lines[preceding])
            || self.image_block(preceding).is_some())
            && kinds.map_or_else(
                || markdown::line_kinds(&self.lines)[preceding],
                |kinds| kinds[preceding],
            ) == LineKind::Text
    }

    fn adjacent_body_line(&self, line: usize, forward: bool) -> Option<usize> {
        let step = if forward { 1 } else { -1 };
        let adjacent = line.checked_add_signed(step)?;
        if adjacent >= self.lines.len() {
            None
        } else if !self.show_markdown && self.paragraph_separator(adjacent, None) {
            adjacent.checked_add_signed(step)
        } else {
            Some(adjacent)
        }
    }

    fn hard_break_at(&self, line: usize) -> usize {
        if let Some(view) = self.line_view(line) {
            return view.hard_break;
        }
        let suffix = markdown::hard_break_suffix(&self.lines[line]);
        if suffix > 0 && self.hard_break_can_continue(line, &markdown::line_kinds(&self.lines)) {
            suffix
        } else {
            0
        }
    }

    fn hard_break_can_continue(&self, line: usize, kinds: &[LineKind]) -> bool {
        if kinds.get(line) != Some(&LineKind::Text) || kinds.get(line + 1) != Some(&LineKind::Text)
        {
            return false;
        }
        let source = &self.lines[line];
        let next = &self.lines[line + 1];
        match (
            markdown::block_content(source).0,
            markdown::block_content(next).0,
        ) {
            (Block::Text, Block::Text) => {
                markdown::parse_image_block(next).is_none()
                    && !self.paragraph_separator(line + 1, Some(kinds))
            }
            (Block::Quote, Block::Quote) => {
                let (prefix, depth) = markdown::quote_prefix(source);
                prefix.len() < source.len() && depth == markdown::quote_prefix(next).1
            }
            _ => false,
        }
    }

    fn hidden_hard_break(&self, line: usize) -> usize {
        if self.show_markdown {
            0
        } else {
            self.hard_break_at(line)
        }
    }

    fn join_lines(&mut self, line: usize, next: usize) {
        let suffix = self.hard_break_at(line);
        let end = self.lines[line].len() - suffix;
        let tail = self.lines.remove(next);
        self.lines.drain(line + 1..next);
        self.lines[line].truncate(end);
        let col = self.lines[line].chars().count();
        let tail = if suffix > 0 && next == line + 1 {
            &tail[markdown::quote_prefix(&tail).0.len()..]
        } else {
            &tail
        };
        self.lines[line].push_str(tail);
        self.set_position((line, col));
    }

    fn insert_newline(&mut self, hard: bool, cx: &mut Context<Self>) {
        if self.field == Field::Title {
            self.field = Field::Body;
            self.cursor = (0, 0);
            self.anchor = None;
            cx.notify();
            return;
        }
        self.checkpoint(OpKind::Structural);
        self.delete_selection();
        let (l, c) = self.cursor;
        let source = &self.lines[l];
        let image = self.cursor_line_is_image();
        let outside_fence = markdown::line_kinds(&self.lines)[l] == LineKind::Text;
        let hard_break = hard
            && !image
            && outside_fence
            && matches!(markdown::block_content(source).0, Block::Text | Block::Quote);
        let quote_prefix = if hard_break {
            markdown::quote_prefix(source).0
        } else {
            ""
        };
        // Keep a picture intact and open the next row below it.
        let (pre, post) = if image {
            (source.as_str(), "")
        } else {
            split_at(source, c.max(quote_prefix.len()))
        };
        let mut pre = pre.to_string();
        if hard_break && markdown::hard_break_suffix(&pre[quote_prefix.len()..]) == 0 {
            if pre[quote_prefix.len()..].trim().is_empty() {
                // A whitespace-only row would start a new Markdown paragraph.
                pre.truncate(quote_prefix.len());
                pre.push('\\');
            } else {
                pre.push_str("  ");
            }
        }
        let mut continuation = quote_prefix.to_string();
        if continuation.ends_with('>') {
            continuation.push(' ');
        }
        let next_column = continuation.len();
        continuation.push_str(post);
        let split_content = !post.is_empty();
        let paragraph_break = !hard
            && outside_fence
            && (image || (markdown::is_unindented_prose(source) && !pre.is_empty()));
        self.lines[l] = pre;
        let mut next = l + 1;
        if paragraph_break {
            // At the end of a paragraph, reuse the existing separator if
            // there is one. Enter then opens one editable blank row.
            let existing_separator = self
                .lines
                .get(next)
                .is_some_and(|line| markdown::is_blank_line(line));
            if split_content || !existing_separator {
                self.lines.insert(next, String::new());
            }
            next += 1;
        }
        self.lines.insert(next, continuation);
        self.set_position((next, next_column));
        self.after_edit(cx);
    }

    fn active_line_is_rtl(&self) -> bool {
        if self.field == Field::Title {
            is_rtl_line(&self.title)
        } else {
            let line = self.cursor.0;
            self.line_view(line)
                .map_or_else(|| is_rtl_line(&self.lines[line]), |view| view.rtl)
        }
    }

    fn line_end(&self, line: usize) -> usize {
        if self.field == Field::Title {
            self.title.chars().count()
        } else if self.image_block(line).is_some() {
            0
        } else {
            self.lines[line].chars().count() - self.hidden_hard_break(line)
        }
    }

    /// Horizontal motion follows the direction of the displayed paragraph.
    fn horizontal_target(&self, forward: bool, word: bool) -> Pos {
        let (line, col) = self.position();
        let source = if self.field == Field::Title {
            &self.title
        } else {
            &self.lines[line]
        };
        let view = (self.field == Field::Body)
            .then(|| self.line_view(line))
            .flatten();
        let visible = view.map_or(source.as_str(), |v| v.display.as_str());
        let source_byte = byte_col(source, col);
        let byte = view.map_or(source_byte, |v| v.source_to_display(source_byte));
        let target = if self.cursor_line_is_image() {
            None
        } else if word {
            let words = visible.unicode_word_indices();
            if forward {
                words
                    .map(|(i, w)| i + w.len())
                    .find(|&i| i > byte)
                    .or((byte < visible.len()).then_some(visible.len()))
            } else {
                words
                    .take_while(|(i, _)| *i < byte)
                    .last()
                    .map(|(i, _)| i)
                    .or((byte > 0).then_some(0))
            }
        } else if forward {
            visible
                .grapheme_indices(true)
                .map(|(i, g)| i + g.len())
                .find(|&i| i > byte)
        } else {
            visible
                .grapheme_indices(true)
                .take_while(|(i, _)| *i < byte)
                .last()
                .map(|(i, _)| i)
        };
        if let Some(target) = target {
            let source_byte = view.map_or(target, |v| v.display_to_source(target));
            return (line, source[..source_byte].chars().count());
        }
        if self.field == Field::Body
            && let Some(adjacent) = self.adjacent_body_line(line, forward)
        {
            return (adjacent, if forward { 0 } else { self.line_end(adjacent) });
        }
        (line, if forward { self.line_end(line) } else { 0 })
    }

    fn move_horizontal(&mut self, right: bool, word: bool, extend: bool) {
        let forward = right != self.active_line_is_rtl();
        if (extend || !self.has_selection())
            && let Some((key, target, x, rtl)) = self.mixed_script_step(right)
        {
            if word {
                self.move_to(self.horizontal_target(right != rtl, true), extend);
            } else {
                self.move_to(target, extend);
                self.caret_affinity = Some((key, x));
            }
            return;
        }
        let target = match self.norm_range() {
            Some((start, end)) if !extend && !word => {
                if forward {
                    end
                } else {
                    start
                }
            }
            _ => self.horizontal_target(forward, word),
        };
        self.move_to(target, extend);
    }

    fn mixed_script_step(&self, right: bool) -> Option<(RowKey, Pos, Pixels, bool)> {
        let key = self.caret_row();
        let (bounds, geometry) = self.row_geoms.get(&key)?;
        if !geometry.pieces.iter().any(|piece| piece.rtl)
            || !geometry.pieces.iter().any(|piece| !piece.rtl)
        {
            return None;
        }
        let origin = self.row_x_for_key(key, bounds, geometry, self.active_line_is_rtl());
        let (byte, x, rtl) = bidi::visual_step(geometry, self.caret_window_x(key)? - origin, right)?;
        let target = match key {
            RowKey::Title => (0, self.title[..byte].chars().count()),
            RowKey::Body { line, byte_start } => {
                let source = self.line_view(line)?.display_to_source(byte_start + byte);
                (line, self.lines[line][..source].chars().count())
            }
            RowKey::Image { .. } => return None,
        };
        Some((key, target, origin + x, rtl))
    }

    fn move_to(&mut self, target: Pos, extend: bool) {
        self.extend_selection(extend);
        self.set_position(target);
        self.last_op = None;
    }

    fn move_to_edge(&mut self, end: bool, document: bool, extend: bool) {
        let line = if document && self.field == Field::Body {
            if end { self.lines.len() - 1 } else { 0 }
        } else {
            self.position().0
        };
        self.move_to((line, if end { self.line_end(line) } else { 0 }), extend);
    }

    fn move_paragraph(&mut self, forward: bool, extend: bool) {
        let (line, col) = self.position();
        let target = if self.field == Field::Title {
            (0, if forward { self.line_end(0) } else { 0 })
        } else if forward {
            self.adjacent_body_line(line, true)
                .map_or((line, self.line_end(line)), |next| (next, 0))
        } else {
            (
                if col == 0 {
                    self.adjacent_body_line(line, false).unwrap_or(line)
                } else {
                    line
                },
                0,
            )
        };
        self.move_to(target, extend);
    }

    fn move_vertical(&mut self, lines: isize, extend: bool) {
        if self.field == Field::Title {
            self.move_to_edge(lines > 0, false, extend);
            return;
        }
        let current = self.caret_row();
        if let Some((bounds, _)) = self.row_geoms.get(&current) {
            let current_y = bounds.center().y;
            let next = self.row_geoms.iter()
                .filter(|(key, (bounds, _))| {
                    **key != RowKey::Title
                        && if lines > 0 { bounds.center().y > current_y } else { bounds.center().y < current_y }
                })
                .min_by(|(_, (a, _)), (_, (b, _))| {
                    (a.center().y - current_y).abs().as_f32().total_cmp(&(b.center().y - current_y).abs().as_f32())
                })
                .map(|(key, _)| *key);
            if let Some(key) = next {
                let x = self.vertical_x.or_else(|| self.caret_window_x(current));
                if let Some(x) = x {
                    self.move_to_row(key, x, extend);
                    return;
                }
            }
        }
        let target = self
            .adjacent_body_line(self.cursor.0, lines > 0)
            .unwrap_or(self.cursor.0);
        let desired = self.desired_col;
        self.move_to((target, desired.min(self.line_end(target))), extend);
        self.desired_col = desired;
    }

    fn caret_row(&self) -> RowKey {
        if self.field == Field::Title {
            return RowKey::Title;
        }
        let (line, col) = self.cursor;
        if self.image_block(line).is_some() {
            return RowKey::Image { line };
        }
        let byte_start = self
            .line_view(line)
            .and_then(|view| {
                let byte = view.source_to_display(byte_col(&self.lines[line], col));
                let (_, _, rows) = self.wrap_cache.as_ref()?;
                let rows = rows.get(line)?;
                if let Some((RowKey::Body { line: preferred_line, byte_start }, _)) = self.caret_affinity
                    && preferred_line == line
                    && rows.iter().any(|&(start, end)| start == byte_start && (start..=end).contains(&byte))
                {
                    return Some(byte_start);
                }
                rows.iter()
                    .rev()
                    .find(|&&(start, _)| start <= byte)
                    .map(|row| row.0)
            })
            .unwrap_or(0);
        RowKey::Body { line, byte_start }
    }

    fn caret_window_x(&self, key: RowKey) -> Option<Pixels> {
        let (bounds, geometry) = self.row_geoms.get(&key)?;
        let byte = match key {
            RowKey::Body { line, byte_start } => {
                let source = byte_col(&self.lines[line], self.cursor.1);
                self.line_view(line)?.source_to_display(source).saturating_sub(byte_start)
            }
            RowKey::Title => byte_col(&self.title, self.title_cursor),
            RowKey::Image { .. } => 0,
        };
        if key == RowKey::Title {
            let (origin, caret) = self.title_layout(bounds, geometry, self.active_line_is_rtl());
            return caret.map(|x| origin + x);
        }
        let origin = Self::row_origin_x(bounds, geometry, self.active_line_is_rtl());
        let preferred = self.caret_affinity.filter(|(row, _)| *row == key).map(|(_, x)| x - origin);
        Some(origin + bidi::caret_x_near(geometry, byte, preferred))
    }

    fn move_to_row(&mut self, key: RowKey, x: Pixels, extend: bool) {
        let line = match key {
            RowKey::Body { line, .. } | RowKey::Image { line } => line,
            RowKey::Title => return,
        };
        self.move_to((line, self.x_to_col(key, x, false)), extend);
        self.caret_affinity = Some((key, x));
        self.vertical_x = Some(x);
    }

    fn reveal_caret(&self) {
        let Some((bounds, _)) = self.row_geoms.get(&self.caret_row()) else {
            return;
        };
        let viewport = self.scroll.bounds();
        let delta = if bounds.top() < viewport.top() {
            viewport.top() - bounds.top()
        } else if bounds.bottom() > viewport.bottom() {
            viewport.bottom() - bounds.bottom()
        } else {
            return;
        };
        let mut offset = self.scroll.offset();
        offset.y = (offset.y + delta).clamp(-self.scroll.max_offset().y, px(0.0));
        self.scroll.set_offset(offset);
    }

    fn move_page(&mut self, down: bool, extend: bool) {
        if self.field == Field::Title {
            self.move_to_edge(down, false, extend);
            return;
        }
        let current = self.caret_row();
        let Some((bounds, _)) = self.row_geoms.get(&current) else {
            self.move_to_edge(down, true, extend);
            return;
        };
        let height = self.scroll.bounds().size.height;
        let y = bounds.center().y + if down { height } else { -height };
        let row = self
            .row_geoms
            .iter()
            .filter(|(key, _)| **key != RowKey::Title)
            .min_by(|(_, (a, _)), (_, (b, _))| {
                (a.center().y - y)
                    .abs()
                    .as_f32()
                    .total_cmp(&(b.center().y - y).abs().as_f32())
            });
        match row {
            Some((key, _)) if *key != current => {
                let x = self.vertical_x.or_else(|| self.caret_window_x(current));
                if let Some(x) = x {
                    self.move_to_row(*key, x, extend);
                }
            }
            _ => self.move_to_edge(down, true, extend),
        }
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        if self.path.is_none() {
            return;
        }
        self.anchor = Some((0, 0));
        self.move_to_edge(true, true, true);
        // Include the source of a final image block in a document-wide selection.
        if self.field == Field::Body {
            self.cursor.1 = self.lines[self.cursor.0].chars().count();
            self.desired_col = self.cursor.1;
        }
        self.reveal_caret();
        cx.notify();
    }

    fn delete_word(&mut self, forward: bool, cx: &mut Context<Self>) {
        if !self.has_selection() {
            let target = self.horizontal_target(forward, true);
            if target == self.position() {
                return;
            }
            self.extend_selection(true);
            self.set_position(target);
        }
        self.checkpoint(OpKind::Structural);
        self.delete_selection();
        self.after_edit(cx);
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let text = self.selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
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
        if self.import_clipboard_image(cx) {
            return;
        }
        let text = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
            .replace("\r\n", "\n");
        if text.is_empty() || self.path.is_none() {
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

    pub fn toggle_show_markdown(&mut self, cx: &mut Context<Self>) {
        self.show_markdown = !self.show_markdown;
        self.view_cache = None;
        self.wrap_cache = None;
        self.content_rev = self.content_rev.wrapping_add(1);
        self.restore_find_selection(cx);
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
        let lines = &mut self.lines[s.0..=e.0];
        if matches!(prefix, "# " | "## ") {
            let heading = Block::Heading((prefix.len() - 1) as u8);
            let remove = lines
                .iter()
                .all(|line| markdown::block_content(line).0 == heading);
            for line in lines {
                let (block, content) = markdown::block_content(line);
                let text = if matches!(block, Block::Heading(_)) {
                    &line[content]
                } else {
                    line.as_str()
                };
                *line = if remove {
                    text.to_string()
                } else {
                    format!("{prefix}{text}")
                };
            }
        } else {
            let remove = lines.iter().all(|line| line.starts_with(prefix));
            for line in lines {
                if remove {
                    line.drain(..prefix.len());
                } else if !line.starts_with(prefix) {
                    line.insert_str(0, prefix);
                }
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
        let (line, col) = self.cursor;
        let needs_blank = col > 0 || line > 0 && !self.lines[line - 1].trim().is_empty();
        self.insert_at_cursor(if needs_blank { "\n---\n" } else { "---\n" }, cx);
        self.after_edit(cx);
    }

    // ---------- phase 5: front-matter access ----------

    pub fn doc_path(&self) -> Option<std::path::PathBuf> {
        self.path.clone()
    }

    pub fn fm_str(&self, key: &str) -> String {
        self.fm.get_str(key).unwrap_or_default()
    }

    pub(super) fn fm_list(&self, key: &str) -> Vec<String> {
        self.fm.get_list(key)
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

    pub(super) fn header_revision(&self) -> HeaderRevision {
        HeaderRevision {
            document: self.document,
            header: self.header_revision,
        }
    }

    pub(super) fn fm_source(&self) -> &str {
        self.fm.source()
    }

    pub(super) fn apply_fm_source(
        &mut self,
        revision: HeaderRevision,
        source: &str,
        cx: &mut Context<Self>,
    ) -> SaveResult {
        let path = self
            .path
            .as_ref()
            .ok_or("Open a post to edit its front matter.")?;
        if self.header_revision() != revision {
            return Err(
                "The front matter changed. Copy your edits before reopening the source field."
                    .into(),
            );
        }
        if self.fm.source() == source {
            return Ok(());
        }
        let updated = self
            .fm
            .with_source(source)
            .map_err(|error| error.to_string())?;
        let title = OpenDoc::display_title(path, &updated);
        self.checkpoint(OpKind::Structural);
        self.title = title;
        self.title_cursor = self.title.chars().count();
        self.commit_front_matter(updated, cx);
        Ok(())
    }

    /// Write one front-matter field from the settings drawer.
    pub(super) fn set_fm_field(
        &mut self,
        key: &str,
        value: &str,
        cx: &mut Context<Self>,
    ) -> SaveResult {
        if self.path.is_none() {
            return Ok(());
        }
        let mut updated = self.fm.clone();
        updated
            .set_str(key, value)
            .map_err(|error| error.to_string())?;
        if updated.source() != self.fm.source() {
            self.checkpoint(OpKind::Type);
            self.commit_front_matter(updated, cx);
        }
        Ok(())
    }

    pub(super) fn set_fm_list(
        &mut self,
        key: &str,
        values: &[String],
        cx: &mut Context<Self>,
    ) -> SaveResult {
        if self.path.is_none() {
            return Ok(());
        }
        let mut updated = self.fm.clone();
        updated
            .set_list(key, values)
            .map_err(|error| error.to_string())?;
        if updated.source() != self.fm.source() {
            self.checkpoint(OpKind::Structural);
            self.commit_front_matter(updated, cx);
        }
        Ok(())
    }

    pub(super) fn toggle_draft(&mut self, cx: &mut Context<Self>) -> SaveResult {
        if self.path.is_none() {
            return Ok(());
        }
        let mut updated = self.fm.clone();
        updated
            .set_bool("draft", !self.fm_draft())
            .map_err(|error| error.to_string())?;
        self.checkpoint(OpKind::Structural);
        self.commit_front_matter(updated, cx);
        Ok(())
    }

    fn commit_front_matter(&mut self, updated: Frontmatter, cx: &mut Context<Self>) {
        self.fm = updated;
        self.header_revision += 1;
        self.after_edit(cx);
    }

    // ---------- keymap actions (Phase 6) ----------

    fn do_save(&mut self, _: &SaveDoc, _: &mut Window, cx: &mut Context<Self>) {
        let result = self.save_now(cx);
        self.report_write(result, cx);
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

    fn do_toggle_markdown(&mut self, _: &ToggleMarkdown, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_show_markdown(cx);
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

    pub(crate) fn media_insertion(&self) -> Option<MediaInsertion> {
        (self.path.is_some() && self.field == Field::Body).then(|| MediaInsertion {
            revision: self.document_revision(),
            position: self.cursor,
        })
    }

    /// File-picker images share the insertion path with drops and pasted images.
    pub(crate) fn insert_image_file(&mut self, src: std::path::PathBuf, insertion: MediaInsertion, cx: &mut Context<Self>) {
        if self.document_revision() == insertion.revision {
            self.start_media_import(vec![super::media::ImportInput::File(src)], insertion.position, cx);
        } else if let Some(root) = self.root.clone() {
            cx.defer(move |cx| root.update(cx, |root, cx| {
                root.add_notice("Attachment import stopped because the insertion point changed.".into(), cx);
            }));
        }
    }

    // ---------- save ----------

    fn after_edit(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.as_ref() else {
            cx.notify();
            return;
        };
        let current_title = OpenDoc::display_title(path, &self.fm);
        if self.title != current_title {
            if let Err(error) = self.fm.set_str("title", &self.title) {
                self.title = current_title;
                self.title_cursor = self.title_cursor.min(self.title.chars().count());
                self.anchor = None;
                self.marked = None;
                let root = self.root.clone();
                cx.defer(move |cx| {
                    if let Some(root) = root {
                        root.update(cx, |root, cx| root.add_notice(error.to_string(), cx));
                    }
                });
                cx.notify();
                return;
            }
            self.header_revision += 1;
        }
        self.link_prompt = None;
        self.dirty = true;
        self.caret_affinity = None;
        self.vertical_x = None;
        self.content_rev = self.content_rev.wrapping_add(1);
        self.view_cache = None;
        self.wrap_cache = None;
        self.revision += 1;
        if self.conflict.is_none() {
            let now = Instant::now();
            let first = *self.pending_since.get_or_insert(now);
            self.save_deadline = Some((now + SAVE_DEBOUNCE).min(first + SAVE_MAX_DELAY));
            self.schedule_save(cx);
        }
        cx.notify();
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if self.save_write.is_some() || self.conflict.is_some() {
            return;
        }
        let Some(deadline) = self.save_deadline else {
            return;
        };
        let delay = deadline.saturating_duration_since(Instant::now());
        let document = self.document;
        let revision = self.revision;
        self.save_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |editor, cx| {
                if editor.document == document && editor.revision == revision {
                    if let Err(error) = editor.start_save(cx) {
                        editor.report_write(Err(error), cx);
                    }
                }
            });
        }));
    }

    pub(crate) fn document_revision(&self) -> DocumentRevision {
        DocumentRevision {
            document: self.document,
            revision: self.revision,
        }
    }

    pub(crate) fn conflict(&self) -> Option<&str> {
        self.conflict.as_deref()
    }

    pub(crate) fn current_revision_copied(&self) -> bool {
        self.copied_revision == Some(self.document_revision())
    }

    pub(crate) fn record_copy(&mut self, copied: DocumentRevision, cx: &mut Context<Self>) {
        if self.conflict.is_some() && self.document == copied.document {
            self.copied_revision = Some(copied);
            cx.notify();
        }
    }

    pub(crate) fn snapshot_document(&self) -> Option<OpenDoc> {
        let lines = self.lines.join("\n");
        let body = if lines == self.original_lines {
            self.original_body.clone()
        } else {
            lines
        };
        Some(OpenDoc {
            path: self.path.clone()?,
            body,
            title: self.title.clone(),
            fm: self.fm.clone(),
            disk: self.disk.clone(),
        })
    }

    fn start_save(&mut self, cx: &mut Context<Self>) -> SaveResult {
        if let Some(error) = &self.conflict {
            return Err(error.clone());
        }
        if !self.dirty || self.save_write.is_some() {
            return Ok(());
        }
        let Some(mut doc) = self.snapshot_document() else {
            return Ok(());
        };
        self.save_timer = None;
        self.pending_since = None;
        self.save_deadline = None;
        self.save_error = None;
        let revision = self.revision;
        let document = self.document;
        let (signal, complete) = oneshot::channel();
        // Synchronous guards may join this thread while GPUI's foreground
        // executor is occupied. No part of the write depends on that executor.
        let worker = thread::Builder::new()
            .name("santuri-save".into())
            .spawn(move || {
                let started = Instant::now();
                let result = doc.save().map(|()| (doc.disk, started));
                let _ = signal.send(());
                result
            })
            .map_err(|error| {
                let error = format!("Could not start saving: {error}");
                self.save_error = Some(error.clone());
                self.resolve_save_waiters(revision, &Err(error.clone()));
                error
            })?;
        let completion = cx.spawn(async move |this, cx| {
            let _ = complete.await;
            let _ = this.update(cx, |editor, cx| {
                if editor.document == document
                    && editor
                        .save_write
                        .as_ref()
                        .is_some_and(|write| write.revision == revision)
                {
                    let result = editor.finish_save(cx);
                    let succeeded = result.is_ok();
                    editor.report_write(result, cx);
                    if succeeded {
                        if editor.save_waiters.is_empty() {
                            editor.schedule_save(cx);
                        } else if let Err(error) = editor.start_save(cx) {
                            editor.report_write(Err(error), cx);
                        }
                    }
                }
            });
        });
        self.save_write = Some(SaveWrite {
            revision,
            worker,
            _completion: completion,
        });
        cx.notify();
        Ok(())
    }

    fn finish_save(&mut self, cx: &mut Context<Self>) -> SaveResult {
        let Some(write) = self.save_write.take() else {
            return Ok(());
        };
        let result = match write.worker.join() {
            Ok(Ok((disk, started))) => {
                self.disk = disk;
                self.last_save_started = Some(started);
                self.dirty = self.revision != write.revision;
                self.save_error = None;
                Ok(())
            }
            result => {
                let (detail, conflict) = match result {
                    Ok(Err(error)) => (
                        error.to_string(),
                        error
                            .get_ref()
                            .is_some_and(|error| error.is::<DiskConflict>()),
                    ),
                    Err(_) => ("The save worker stopped unexpectedly".into(), false),
                    Ok(Ok(_)) => unreachable!(),
                };
                let path = self
                    .path
                    .as_deref()
                    .unwrap_or_else(|| std::path::Path::new("post"));
                let error = format!("Could not save {}: {detail}", path.display());
                self.save_error = Some(error.clone());
                if conflict {
                    self.conflict = Some(error.clone());
                }
                Err(error)
            }
        };
        self.resolve_save_waiters(write.revision, &result);
        cx.notify();
        result
    }

    fn resolve_save_waiters(&mut self, through: u64, result: &SaveResult) {
        let mut pending = Vec::new();
        for (revision, sender) in self.save_waiters.drain(..) {
            if result.is_err() || revision <= through {
                let _ = sender.send(result.clone());
            } else {
                pending.push((revision, sender));
            }
        }
        self.save_waiters = pending;
    }

    fn report_write(&self, result: SaveResult, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            cx.defer(move |cx| {
                root.update(cx, |root, cx| match result {
                    Ok(()) => {
                        root.refresh_files();
                        cx.notify();
                    }
                    Err(error) => root.report_save_error(error, cx),
                });
            });
        }
    }

    pub(crate) fn last_save_started(&self) -> Option<Instant> {
        self.last_save_started
    }

    pub(crate) fn flush_async(&mut self, cx: &mut Context<Self>) -> oneshot::Receiver<SaveResult> {
        let (sender, receiver) = oneshot::channel();
        if let Some(error) = &self.conflict {
            let _ = sender.send(Err(error.clone()));
        } else if !self.dirty {
            let _ = sender.send(Ok(()));
        } else {
            self.save_waiters.push((self.revision, sender));
            // A start failure resolves the registered waiters as well.
            let _ = self.start_save(cx);
        }
        receiver
    }

    /// Synchronous guard for navigation and the platform close callback.
    pub(crate) fn save_now(&mut self, cx: &mut Context<Self>) -> SaveResult {
        self.finish_save(cx)?;
        self.start_save(cx)?;
        self.finish_save(cx)
    }

    // ---------- render helpers (mouse hit-testing) ----------

    /// Keep shaping and layout on the same canvas width.
    fn canvas_dimensions(&self, cx: &App) -> (Pixels, Pixels, Pixels, Pixels) {
        let (sidebar, drawer) = self
            .root
            .as_ref()
            .map(|root| root.read_with(cx, |root, _| (root.sidebar_visible(), root.drawer_open())))
            .unwrap_or_default();
        let sidebar_width = if sidebar { pt::SIDEBAR_W } else { 0.0 };
        let drawer_width = if drawer { pt::DRAWER_W } else { 0.0 };
        let (width, left, right) = if sidebar {
            (pt::CANVAS_W, pt::XL, pt::XL)
        } else if drawer {
            (pt::CANVAS_W, pt::LG, 0.0)
        } else {
            (pt::CANVAS_W_WIDE, pt::LG, pt::LG)
        };
        (px(width), px(left), px(right), px(sidebar_width + drawer_width))
    }

    /// True when the source line is exactly one image `![alt](src)`.
    fn image_block(&self, idx: usize) -> Option<(String, String)> {
        (!self.show_markdown)
            .then(|| self.lines.get(idx).and_then(|line| markdown::parse_image_block(line)))
            .flatten()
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
        colors: Palette,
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
            if style.code {
                font = mono_font(font);
            }
            runs.push(TextRun {
                len: range.end - range.start,
                font,
                color: base_color,
                background_color: style.code.then(|| colors.container_high.into()),
                underline: None,
                strikethrough: style.strikethrough.then_some(gpui::StrikethroughStyle {
                    color: Some(base_color),
                    thickness: px(1.0),
                }),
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

    /// Wrap in logical byte order using advances measured in visual order.
    /// Break at Unicode line-break opportunities, or at grapheme boundaries
    /// for a word that is wider than the canvas.
    pub(super) fn split_rows(
        shaped: &ShapedLine,
        wrap: Pixels,
        measure: impl Fn(usize, usize) -> Pixels,
    ) -> Vec<(usize, usize)> {
        let text = &shaped.text;
        if shaped.width() <= wrap || text.is_empty() {
            return vec![(0, text.len())];
        }
        let mut pieces = bidi::shaped_visual_pieces(shaped).vrow.pieces;
        pieces.sort_unstable_by_key(|piece| piece.byte_range.start);
        let breaks: Vec<_> = unicode_linebreak::linebreaks(text).map(|(byte, _)| byte).collect();
        let mut rows = Vec::new();
        let mut first = 0;
        while first < pieces.len() {
            let start = pieces[first].byte_range.start;
            let mut width = px(0.0);
            let mut last = first;
            let mut allowed = None;
            while last < pieces.len() {
                let piece = &pieces[last];
                width += piece.width;
                if width > wrap && last > first {
                    break;
                }
                last += 1;
                if breaks.binary_search(&piece.byte_range.end).is_ok() {
                    allowed = Some(last);
                }
            }
            if last < pieces.len() {
                last = allowed.unwrap_or(last);
            }

            // Reshaping a slice can change kerning or Arabic letter forms
            // near the break. Check the actual row before accepting it.
            while last > first + 1 && measure(start, pieces[last - 1].byte_range.end) > wrap {
                last = (first + 1..last)
                    .rev()
                    .find(|&i| breaks.binary_search(&pieces[i - 1].byte_range.end).is_ok())
                    .unwrap_or(last - 1);
            }
            rows.push((start, pieces[last - 1].byte_range.end));
            first = last;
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
        mono: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = match key {
            RowKey::Title => "row-title".to_string(),
            RowKey::Body { line, byte_start } => format!("row-{line}-{byte_start}"),
            RowKey::Image { line } => format!("img-{line}"),
        };
        let debug = id.clone();
        div()
            .id(id)
            .debug_selector(move || debug.clone().into())
            .when(key == RowKey::Title, |title| title.overflow_hidden())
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
                mono,
            })
    }

    /// Fenced code block body: one tight mono box, no fence markers. Only
    /// the lines classified `Code` paint; the fence lines are handled by the
    /// caller (hidden unless the caret is on them).
    fn render_code_block(
        &self,
        start: usize,
        kinds: &[markdown::LineKind],
        cx: &mut Context<Self>,
        colors: Palette,
    ) -> Div {
        let mut end = start;
        while end < kinds.len() && kinds[end] == markdown::LineKind::Code {
            end += 1;
        }
        let mut block = div()
            .w_full()
            .rounded(px(radius::SM))
            .bg(colors.container)
            .px(px(pt::MD))
            .py(px(pt::SM))
            .flex()
            .flex_col();
        for idx in start..end {
            let display = self
                .line_view(idx)
                .map(|v| v.display.clone())
                .unwrap_or_else(|| self.lines[idx].clone());
            let rows = self
                .wrap_cache
                .as_ref()
                .and_then(|c| c.2.get(idx))
                .cloned()
                .unwrap_or_else(|| vec![(0, display.len())]);
            for (byte_start, byte_end) in rows {
                let slice: SharedString = display[byte_start..byte_end].to_string().into();
                block = block.child(self.render_row(
                    RowKey::Body { line: idx, byte_start },
                    slice,
                    px(CODE_LINE_H),
                    px(CODE_FONT_SIZE),
                    false,
                    true,
                    cx,
                ));
            }
        }
        block
    }

    /// Picture-only line: show the image itself, never its Markdown.
    /// Click parks the caret on the line (typing opens a paragraph below,
    /// Backspace deletes the picture). Missing/remote files render a muted
    /// placeholder with the alt text so nothing silently vanishes.
    fn render_image_block(&self, line: usize, cx: &mut Context<Self>, colors: Palette) -> Stateful<Div> {
        let key = RowKey::Image { line };
        let (alt, src) = self.image_block(line).unwrap_or_default();
        let selected = self.cursor.0 == line && self.field == Field::Body;
        let mut frame = div()
            .id(format!("img-{line}"))
            .w_full()
            .rounded(px(8.0))
            .border_1()
            .border_color(if selected {
                colors.primary
            } else {
                colors.outline_variant
            })
            .bg(colors.container)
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
        let local = self.path.as_deref().and_then(|post| {
            let target = self.import_target(cx)?;
            super::media::resolve_local_image(&src, post, &target)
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
                    .text_color(colors.on_variant)
                    .child(hint),
            );
        }
        if !alt.is_empty() {
            frame = frame.child(
                div()
                    .text_size(px(r#type::LABEL_SM))
                    .text_color(colors.on_variant)
                    .child(alt),
            );
        }
        if selected {
            frame = frame.child(div().id(("edit-image-metadata", line)).role(gpui::Role::Button)
                .text_size(px(r#type::LABEL_SM)).text_color(colors.on_variant).cursor_pointer().child("Edit Image")
                .on_click(cx.listener(move |editor, _, window, cx| editor.show_image_prompt(line, window, cx))));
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

    fn row_origin_x(bounds: &Bounds<Pixels>, row: &bidi::VisualRow, rtl: bool) -> Pixels {
        bounds.left()
            + if rtl {
                (bounds.size.width - row.width).max(px(0.0))
            } else {
                px(0.0)
            }
    }

    fn title_layout(
        &self,
        bounds: &Bounds<Pixels>,
        row: &bidi::VisualRow,
        rtl: bool,
    ) -> (Pixels, Option<Pixels>) {
        let mut x = if rtl { bounds.right() - row.width } else { bounds.left() };
        let caret = (self.field == Field::Title).then(|| {
            let preferred = self.caret_affinity
                .filter(|(key, _)| *key == RowKey::Title)
                .map(|(_, preferred)| preferred - x);
            bidi::caret_x_near(row, byte_col(&self.title, self.title_cursor), preferred)
        });
        if let Some(caret) = caret {
            let right = (bounds.right() - px(2.0)).max(bounds.left());
            x = x.clamp(bounds.left() - caret, right - caret);
        }
        (x, caret)
    }

    fn row_x_for_key(
        &self,
        key: RowKey,
        bounds: &Bounds<Pixels>,
        row: &bidi::VisualRow,
        rtl: bool,
    ) -> Pixels {
        if key == RowKey::Title {
            self.title_layout(bounds, row, rtl).0
        } else {
            Self::row_origin_x(bounds, row, rtl)
        }
    }

    /// Map a click through the painted row. Word selection uses the glyph
    /// under the mouse, while caret placement uses the nearest text edge.
    fn x_to_col(&self, key: RowKey, x: Pixels, inside: bool) -> usize {
        let (source, view, start) = match key {
            RowKey::Title => (self.title.as_str(), None, 0),
            RowKey::Image { .. } => return 0,
            RowKey::Body { line, byte_start } => {
                (self.lines[line].as_str(), self.line_view(line), byte_start)
            }
        };
        let display = view.map_or(source, |v| v.display.as_str());
        let display_byte = self
            .row_geoms
            .get(&key)
            .map_or(display.len(), |(bounds, row)| {
                let rtl = view.map_or_else(|| is_rtl_line(display), |view| view.rtl);
                let local = x - self.row_x_for_key(key, bounds, row, rtl);
                let byte = if inside {
                    row.pieces
                        .iter()
                        .find(|p| local >= p.x && local < p.x + p.width)
                        .map(|p| p.byte_range.start)
                        .unwrap_or_else(|| bidi::byte_for_x(row, local, false))
                } else {
                    bidi::byte_for_x(row, local, false)
                };
                (start + byte).min(display.len())
            });
        let byte = view.map_or(display_byte, |v| {
            if inside && display_byte < display.len() {
                let end = display_byte + display[display_byte..].chars().next().unwrap().len_utf8();
                v.source_range(display_byte..end).start
            } else {
                v.display_to_source(display_byte)
            }
        });
        source[..byte].chars().count()
    }

    fn select_word(&mut self, pos: Pos) {
        let source = if self.field == Field::Title {
            &self.title
        } else {
            &self.lines[pos.0]
        };
        let view = (self.field == Field::Body)
            .then(|| self.line_view(pos.0))
            .flatten();
        let text = view.map_or(source.as_str(), |v| &v.display);
        let source_byte = byte_col(source, pos.1);
        let byte = view.map_or(source_byte, |v| v.source_to_display(source_byte));
        if let Some((start, segment)) = text
            .split_word_bound_indices()
            .find(|(i, segment)| *i <= byte && byte < i + segment.len())
        {
            let range = start..start + segment.len();
            let range = if let Some(view) = view {
                view.source_range(range)
            } else {
                range
            };
            self.anchor = Some((pos.0, source[..range.start].chars().count()));
            self.set_position((pos.0, source[..range.end].chars().count()));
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
        let field = if key == RowKey::Title {
            Field::Title
        } else {
            Field::Body
        };
        if field != self.field {
            self.field = field;
            self.anchor = None;
        }
        let line = match key {
            RowKey::Title => 0,
            RowKey::Body { line, .. } | RowKey::Image { line } => line,
        };
        let word_click = ev.click_count == 2 && !ev.modifiers.shift;
        let pos = (line, self.x_to_col(key, ev.position.x, word_click));
        self.dragging = false;
        if ev.modifiers.shift {
            self.move_to(pos, true);
        } else {
            self.move_to(pos, false);
            match ev.click_count {
                2 if !matches!(key, RowKey::Image { .. }) => self.select_word(pos),
                3.. if !matches!(key, RowKey::Image { .. }) => {
                    self.anchor = Some((line, 0));
                    self.set_position((line, self.line_end(line)));
                }
                _ => {
                    self.anchor = Some(pos);
                    self.dragging = true;
                }
            }
        }
        self.caret_affinity = Some((key, ev.position.x));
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
        let line = match (self.field, key) {
            (Field::Title, RowKey::Title) => 0,
            (Field::Body, RowKey::Body { line, .. } | RowKey::Image { line }) => line,
            _ => return,
        };
        let pos = (line, self.x_to_col(key, ev.position.x, false));
        if pos != self.position() || self.caret_affinity != Some((key, ev.position.x)) {
            self.set_position(pos);
            self.caret_affinity = Some((key, ev.position.x));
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
            if self.anchor == Some(self.position()) {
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
        let (start_b, end_b, reversed) = match self.norm_range() {
            Some((s, e)) if line.is_none() || (Some(s.0) == line && Some(e.0) == line) => (
                byte_col(&text, s.1),
                byte_col(&text, e.1),
                self.anchor.is_some_and(|a| a > self.position()),
            ),
            _ => {
                let c = byte_col(&text, self.position().1);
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
        let line = line.unwrap_or(0);
        self.anchor = (sc != ec).then_some((line, sc));
        self.set_position((line, ec));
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
        let (line, text) = self.ime_target();
        let range = range_utf16
            .map(|range| utf16_to_byte(&text, range.start)..utf16_to_byte(&text, range.end))
            .or_else(|| {
                self.marked
                    .clone()
                    .filter(|(l, _)| *l == line)
                    .map(|(_, range)| range)
            });
        if let Some(range) = range {
            self.anchor = Some((line.unwrap_or(0), text[..range.start].chars().count()));
            self.set_position((line.unwrap_or(0), text[..range.end].chars().count()));
        }
        self.insert_text(new_text, cx);
        self.reveal_caret();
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
        let marked = self.marked.clone();
        self.checkpoint(OpKind::Type);
        if range_utf16.is_none() && marked.is_none() {
            self.delete_selection();
        }
        let (line, text) = self.ime_target();
        let len_u16 = utf16_len(&text);
        let (sb, eb) = match range_utf16 {
            Some(r) => {
                let (s, e) = (r.start.min(len_u16), r.end.min(len_u16));
                (utf16_to_byte(&text, s), utf16_to_byte(&text, e))
            }
            None => match marked.filter(|(l, _)| *l == line) {
                Some((_, r)) => (r.start, r.end),
                None => {
                    let c = byte_col(&text, self.position().1);
                    (c, c)
                }
            },
        };
        self.anchor = None;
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
        let colors = Palette::for_window(window);
        let (canvas_width, left, right, panels_width) = self.canvas_dimensions(cx);
        self.row_geoms.clear();
        if self.focus_needed {
            window.focus(&self.focus, cx);
            self.focus_needed = false;
        }
        if std::mem::take(&mut self.reveal_after_layout) {
            cx.on_next_frame(window, |editor, _, cx| {
                editor.reveal_caret();
                cx.notify();
            });
        }

        if self.path.is_none() {
            let has_site = self.root.as_ref().is_some_and(|root| root.read(cx).site_ref().is_some());
            return div()
                .id("editor-empty")
                .flex_1()
                .h_full()
                .bg(colors.surface)
                .flex()
                .justify_center()
                .pl(left)
                .pr(right)
                .py(px(pt::SECTION))
                .child(
                    div()
                        .text_size(px(r#type::BODY_SIZE))
                        .text_color(colors.on_variant)
                        .child(if has_site {
                            "Select a file, or right-click a folder in the sidebar to create one."
                        } else {
                            "Open a Hugo project to start writing."
                        }),
                );
        }

        // Display views + wrap rows: reuse the caches when neither the
        // buffer nor the viewport width changed; otherwise re-shape all
        // lines once. Views strip Markdown markers (bold/italic/…) so the
        // canvas paints what the reader will see; image-only lines get no
        // text rows (they render as picture blocks below).
        let rev = self.content_rev;
        let viewport = window.viewport_size().width;
        let wrap = (viewport - panels_width - left - right).clamp(px(1.0), canvas_width);
        let body_font = px(r#type::BODY_SIZE);
        let (title_size, title_height) = if viewport < px(640.0) {
            (r#type::DISPLAY_SIZE_MOBILE, r#type::DISPLAY_LINE_MOBILE)
        } else {
            (r#type::DISPLAY_SIZE, r#type::DISPLAY_LINE)
        };
        // Fence/code classification drives both marker hiding and the mono
        // shaping below; recomputed with the caches (same rev).
        let kinds = markdown::line_kinds(&self.lines);
        let stale_views = match &self.view_cache {
            Some((r, _)) => *r != rev,
            None => true,
        };
        if stale_views {
            let mut views: Vec<LineView> = self
                .lines
                .iter()
                .enumerate()
                .map(|(idx, l)| {
                    // Inside fences Markdown is literal (`*` is not italic,
                    // `<…>` is not HTML): paint the raw text. Fence lines
                    // themselves never get inline styling either.
                    if kinds[idx] != LineKind::Text {
                        LineView::plain(l)
                    } else {
                        let continues = markdown::hard_break_suffix(l) > 0
                            && self.hard_break_can_continue(idx, &kinds);
                        markdown::document_line_view(l, self.show_markdown, continues)
                    }
                })
                .collect();
            for paragraph in views.split_inclusive_mut(|view| view.hard_break == 0) {
                let rtl = bidi::first_strong_is_rtl(
                    paragraph.iter().flat_map(|view| view.display.chars()),
                );
                for view in paragraph {
                    view.rtl = rtl;
                }
            }
            self.view_cache = Some((rev, views));
        }
        let stale_wrap = match &self.wrap_cache {
            Some((r, w, _)) => *r != rev || *w != wrap,
            None => true,
        };
        if stale_wrap {
            let style = window.text_style();
            let (_, views) = self.view_cache.as_ref().expect("display views built above");
            let mut all = Vec::with_capacity(self.lines.len());
            for (idx, line) in self.lines.iter().enumerate() {
                if !self.show_markdown && kinds[idx] == markdown::LineKind::Text
                    && markdown::parse_image_block(line).is_some()
                {
                    all.push(Vec::new());
                    continue;
                }
                let code = kinds[idx] == markdown::LineKind::Code;
                let view = &views[idx];
                let block = view.block;
                let (font, size, inset) = if code {
                    (mono_font(style.font()), px(CODE_FONT_SIZE), px(2.0 * pt::MD))
                } else {
                    (
                        prose_font(style.font(), block),
                        block_metrics(block).0,
                        block_inset(block, self.show_markdown),
                    )
                };
                let display = view.display.as_str();
                let runs = Self::display_runs(view, 0, display.len(), font.clone(), style.color, colors);
                let shaped = window.text_system().shape_line(
                    SharedString::from(display.to_string()),
                    size,
                    &runs,
                    None,
                );
                let available = (wrap - inset).max(px(1.0));
                let rtl = view.rtl;
                all.push(Self::split_rows(&shaped, available, |start, end| {
                    let runs = Self::display_runs(
                        view, start, end, font.clone(), style.color, colors,
                    );
                    bidi::layout_in_paragraph(
                        window.text_system(),
                        SharedString::from(display[start..end].to_string()),
                        size,
                        &runs,
                        rtl,
                    ).width
                }));
            }
            self.wrap_cache = Some((rev, wrap, all));
        }
        let line_count = self.lines.len();
        let this = cx.entity();

        // Toolbar anchor: first selected line (and its wrap row), so the
        // chip appears just above the selected text instead of docked at
        // the top of the page. Image lines have no wrap rows (None).
        // Computed from this frame's caches, so it never goes stale.
        let toolbar_target = (self.link_prompt.is_none() && self.find_bar.is_none() && self.image_prompt.is_none())
            .then(|| self.toolbar_anchor()).flatten();

        // Shape once per logical line for wrapping (paint re-shapes rows).
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(pt::LG))
            .w(canvas_width)
            .max_w_full()
            .child(self.render_row(
                RowKey::Title,
                SharedString::from(if self.title.is_empty() {
                    "Enter title here…"
                } else {
                    self.title.as_str()
                }),
                px(title_height),
                px(title_size),
                false,
                false,
                cx,
            ));
        for idx in 0..line_count {
            let kind = kinds
                .get(idx)
                .copied()
                .unwrap_or(markdown::LineKind::Text);
            let editing = self.field == Field::Body && self.cursor.0 == idx;
            if cx.has_active_drag() && self.media_drop.is_some_and(|(line, _)| line == idx) {
                col = col.child(div().h(px(2.0)).w_full().bg(colors.primary));
            }
            if !self.show_markdown && !editing && self.paragraph_separator(idx, Some(&kinds)) {
                continue;
            }
            // Fenced code: the block body paints as one tight mono box;
            // fence lines themselves are hidden unless the caret is on them
            // (then the raw ```` ``` ```` is shown so it stays editable).
            if kind == markdown::LineKind::Code {
                if idx == 0 || kinds.get(idx - 1) != Some(&markdown::LineKind::Code) {
                    col = col.child(self.render_code_block(idx, &kinds, cx, colors));
                }
                continue;
            }
            if matches!(
                kind,
                markdown::LineKind::FenceOpen | markdown::LineKind::FenceClose
            ) {
                if !self.show_markdown && !editing {
                    continue;
                }
            }
            // Picture-only lines render as the picture itself, never as
            // `![alt](src)` source text.
            if self.image_block(idx).is_some() {
                let mut cell = div().relative().child(self.render_image_block(idx, cx, colors));
                if toolbar_target == Some((idx, None)) {
                    cell = cell.child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(-TOOLBAR_OFFSET))
                            .child(floating_toolbar::render_toolbar(&this, cx, colors)),
                    );
                }
                col = col.child(cell);
                continue;
            }
            let view = self.line_view(idx);
            let continues_paragraph = idx > 0
                && self.line_view(idx - 1).is_some_and(|view| view.hard_break > 0);
            let block = view.map_or(Block::Text, |v| v.block);
            let display = view
                .map(|v| v.display.clone())
                .unwrap_or_else(|| self.lines[idx].clone());
            let (font_size, height) = block_metrics(block);
            let rtl = view.is_some_and(|view| view.rtl);
            let inset = block_inset(block, self.show_markdown);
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
                && !continues_paragraph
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
                            colors,
                        ))
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .child(self.render_row(
                                    RowKey::Body { line: idx, byte_start },
                                    slice,
                                    px(r#type::BODY_LINE),
                                    body_font,
                                    true,
                                    false,
                                    cx,
                                ))
                                .when(self.lines[idx].is_empty(), |row| {
                                    row.child(
                                        div().absolute().left_0().top_0()
                                            .font_family(font::BODY)
                                            .text_size(body_font)
                                            .line_height(px(r#type::BODY_LINE))
                                            .text_color(colors.placeholder)
                                            .child("Write your story..."),
                                    )
                                }),
                        ),
                );
                continue;
            }
            let mut paragraph = div().flex().flex_col();
            if continues_paragraph {
                paragraph = paragraph.mt(-px(pt::LG));
            }
            for (row_idx, (byte_start, byte_end)) in rows.iter().enumerate() {
                let (byte_start, byte_end) = (*byte_start, *byte_end);
                let slice: SharedString = display[byte_start..byte_end].to_string().into();
                let mut cell = div().relative();
                if rtl {
                    cell = cell.pr(inset);
                } else {
                    cell = cell.pl(inset);
                }
                if block == Block::Quote {
                    cell = cell.text_color(colors.on_variant);
                }
                if !self.show_markdown {
                    let marker = div().absolute();
                    let marker = if rtl {
                        marker.right_0()
                    } else {
                        marker.left_0()
                    };
                    match block {
                        Block::Quote => {
                            cell = cell
                                .child(marker.top_0().bottom_0().w(px(2.0)).bg(colors.outline));
                        }
                        Block::Bullet if row_idx == 0 => {
                            cell = cell.child(
                                marker
                                    .top((height - px(5.0)) / 2.0)
                                    .size(px(5.0))
                                    .rounded_full()
                                    .bg(colors.on_variant),
                            );
                        }
                        Block::Ordered(number) if row_idx == 0 => {
                            cell = cell.child(
                                marker
                                    .top_0()
                                    .h(height)
                                    .flex()
                                    .items_center()
                                    .text_size(body_font)
                                    .text_color(colors.on_variant)
                                    .child(format!("{number}.")),
                            );
                        }
                        Block::Rule => {
                            cell = cell.child(
                                marker
                                    .top(height / 2.0)
                                    .w_full()
                                    .h(px(1.0))
                                    .bg(colors.outline),
                            );
                        }
                        _ => {}
                    }
                }
                cell = cell.child(self.render_row(
                    RowKey::Body {
                        line: idx,
                        byte_start,
                    },
                    slice,
                    height,
                    font_size,
                    false,
                    false,
                    cx,
                ));
                // The chip floats over the column instead of taking a
                // layout slot: inserting it inline shifted every row below
                // the selection mid-drag, which moved the text out from
                // under the pointer and froze the selection.
                if toolbar_target == Some((idx, Some(row_idx))) {
                    cell = cell.child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(-TOOLBAR_OFFSET))
                            .child(floating_toolbar::render_toolbar(&this, cx, colors)),
                    );
                }
                paragraph = paragraph.child(cell);
            }
            col = col.child(paragraph);
        }

        let canvas = div()
            .flex_1()
            .min_h_0()
            .bg(colors.surface)
            .flex()
            .justify_center()
            // Keep the writing column at its natural height: the default
            // cross-axis stretch would pin it to the viewport height, making
            // the layout think there is nothing to scroll (scroll_max = 0
            // clamps every wheel delta back to zero).
            .items_start()
            .pl(left)
            .pr(right)
            .py(px(pt::SECTION))
            .id("editor-scroll")
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .track_focus(&self.focus)
            .on_drag_move(cx.listener(Self::drag_paths))
            .on_drop(cx.listener(Self::drop_paths))
            // While the URL field owns focus, keys and paste belong to it.
            .when(self.link_prompt.is_none() && self.image_prompt.is_none(), |canvas| {
                canvas
                    .key_context("Editor")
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
                    .on_action(cx.listener(Self::do_toggle_markdown))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::focus_me))
            })
            .child(col)
            .children(self.link_prompt.as_ref().map(|prompt| {
                floating_toolbar::render_link_prompt(
                    prompt.position,
                    &prompt.input,
                    prompt.error,
                    window,
                    cx,
                    colors,
                )
            }));
        div().id("editor-container").flex().flex_col().flex_1().min_h_0()
            .on_action(cx.listener(Self::find_action))
            .on_action(cx.listener(Self::replace_action))
            .children(self.render_find(cx, colors).map(|find| div().px(px(pt::LG)).child(find)))
            .children(self.render_image_prompt(cx, colors).map(|prompt| div().px(px(pt::LG)).child(prompt)))
            .child(canvas)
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
    bidi::is_rtl_paragraph(s)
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
    /// Paint in the generic monospace face (fenced code blocks).
    mono: bool,
}

struct RowPaint {
    /// Visual geometry (paint order) + one shaped piece per visual slot.
    vrow: bidi::VisualRow,
    pieces: Vec<ShapedLine>,
    /// Whole line to paint unmodified when the engine already produced
    /// visual (RTL) positions — bypasses the piece re-painting entirely.
    raw: Option<ShapedLine>,
    bold_ranges: Vec<Range<usize>>,
    italic_ranges: Vec<Range<usize>>,
    link_ranges: Vec<Range<usize>>,
    text_color: gpui::Hsla,
    link_color: gpui::Hsla,
    /// Selection x-ranges in row-local visual coords (possibly several).
    sel_quads: Vec<(Pixels, Pixels)>,
    /// Caret x in row-local visual coords, if the caret is on this row.
    cursor_x: Option<Pixels>,
    origin_x: Pixels,
}

fn link_underlines(row: &bidi::VisualRow, links: &[Range<usize>]) -> Vec<(Pixels, Pixels)> {
    let mut underlines = Vec::new();
    for link in links {
        let mut segments: Vec<(Pixels, Pixels)> = Vec::new();
        for (start, end) in bidi::selection_quads(row, link.start, link.end) {
            if start >= end {
                continue;
            }
            if let Some((_, previous_end)) = segments.last_mut()
                && start <= *previous_end + px(0.01)
            {
                *previous_end = (*previous_end).max(end);
            } else {
                segments.push((start, end));
            }
        }
        underlines.extend(segments);
    }
    underlines
}

impl RowPaint {
    fn paint_text(
        &self,
        shaped: &ShapedLine,
        byte_start: usize,
        origin: gpui::Point<Pixels>,
        height: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        let piece_end = byte_start + shaped.len();
        let overlaps = |ranges: &[Range<usize>]| {
            let first = ranges.partition_point(|range| range.end <= byte_start);
            ranges
                .get(first)
                .is_some_and(|range| range.start < piece_end)
        };
        let has_style = |glyph: &gpui::ShapedGlyph, ranges: &[Range<usize>]| {
            !glyph.is_emoji
                && ranges
                    .iter()
                    .any(|r| r.contains(&(byte_start + glyph.index)))
        };
        let italic = cx.try_global::<ItalicGlyphs>().is_some() && overlaps(&self.italic_ranges);
        let links = overlaps(&self.link_ranges);
        let is_italic = |glyph: &gpui::ShapedGlyph| italic && has_style(glyph, &self.italic_ranges);
        let is_link = |glyph: &gpui::ShapedGlyph| links && has_style(glyph, &self.link_ranges);
        if italic || links {
            // GPUI advances through decoration runs in logical byte order.
            // Paint links by glyph index so their color follows visual RTL text.
            let mut plain = shaped.clone();
            *plain = std::sync::Arc::new(gpui::LineLayout {
                font_size: shaped.font_size,
                width: shaped.width,
                ascent: shaped.ascent,
                descent: shaped.descent,
                len: shaped.len(),
                runs: shaped
                    .runs
                    .iter()
                    .map(|run| gpui::ShapedRun {
                        font_id: run.font_id,
                        glyphs: run
                            .glyphs
                            .iter()
                            .filter(|glyph| !is_italic(glyph) && !is_link(glyph))
                            .cloned()
                            .collect(),
                    })
                    .collect(),
            });
            let _ = plain.paint(origin, height, gpui::TextAlign::Left, None, window, cx);
        } else {
            let _ = shaped.paint(origin, height, gpui::TextAlign::Left, None, window, cx);
        }
        if !italic && !links && !overlaps(&self.bold_ranges) {
            return;
        }

        // Emphasis changes how glyphs are drawn, preserving their advances
        // and contextual letter forms, including Persian joins.
        let baseline = (height - shaped.ascent - shaped.descent) / 2.0 + shaped.ascent;
        let bold_offset = point(shaped.font_size * 0.035, px(0.0));
        let rasterizer = cx.try_global::<ItalicGlyphs>();
        window.paint_layer(|window| {
            for run in &shaped.runs {
                for glyph in &run.glyphs {
                    let bold = has_style(glyph, &self.bold_ranges);
                    let link = is_link(glyph);
                    let color = if link {
                        self.link_color
                    } else {
                        self.text_color
                    };
                    let glyph_origin = origin + glyph.position + point(px(0.0), baseline);
                    if let Some(italic) = rasterizer.filter(|_| is_italic(glyph)) {
                        let rtl = shaped.text[glyph.index..]
                            .chars()
                            .next()
                            .is_some_and(bidi::is_rtl_char);
                        italic.paint(
                            window,
                            glyph_origin,
                            run.font_id,
                            glyph,
                            shaped.font_size,
                            color,
                            rtl,
                        );
                        if bold {
                            italic.paint(
                                window,
                                glyph_origin + bold_offset,
                                run.font_id,
                                glyph,
                                shaped.font_size,
                                color,
                                rtl,
                            );
                        }
                    } else {
                        if link {
                            let _ = window.paint_glyph(
                                glyph_origin,
                                run.font_id,
                                glyph.id,
                                shaped.font_size,
                                color,
                            );
                        }
                        if bold {
                            let _ = window.paint_glyph(
                                glyph_origin + bold_offset,
                                run.font_id,
                                glyph.id,
                                shaped.font_size,
                                color,
                            );
                        }
                    }
                }
            }
        });
    }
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
        bounds: Bounds<Pixels>,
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
            cursor_here: bool,
            preferred_x: Option<Pixels>,
            norm: Option<((usize, usize), (usize, usize))>,
            title_is_here: bool,
            title: String,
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
                cursor_here: ed.caret_row() == self.key,
                preferred_x: ed.caret_affinity.filter(|(key, _)| *key == self.key).map(|(_, x)| x),
                norm: ed.norm_range(),
                title_is_here: ed.field == Field::Title,
                title: ed.title.clone(),
                rtl_title: is_rtl_line(&ed.title),
            }
        });
        let style = window.text_style();
        let colors = Palette::for_window(window);
        // Empty title renders the placeholder ("Enter title here…", passed
        // in as this row's text): paint it muted like the Stitch prompt.
        // Titles stay plain text (no Markdown).
        if matches!(self.key, RowKey::Title) {
            let placeholder_title = snap.title.is_empty();
            let mut font = prose_font(style.font(), Block::Text);
            font.weight = gpui::FontWeight::BOLD;
            let run = TextRun {
                len: self.text.len(),
                font,
                color: if placeholder_title {
                    colors.placeholder.into()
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
            let (origin_x, cursor_x) =
                self.editor.read(cx).title_layout(&bounds, &vp.vrow, snap.rtl_title);
            let sel_quads = snap
                .norm
                .filter(|_| snap.title_is_here)
                .map(|(s, e)| {
                    bidi::selection_quads(
                        &vp.vrow,
                        byte_col(&snap.title, s.1),
                        byte_col(&snap.title, e.1),
                    )
                })
                .unwrap_or_default();
            return Some(RowPaint {
                vrow: vp.vrow,
                pieces: vp.pieces,
                raw: vp.raw,
                bold_ranges: Vec::new(),
                italic_ranges: Vec::new(),
                link_ranges: Vec::new(),
                text_color: style.color,
                link_color: colors.primary.into(),
                sel_quads,
                cursor_x,
                origin_x,
            });
        }
        let RowKey::Body { line, byte_start: disp_start } = self.key else {
            // Image keys never reach BodyRow (pictures render as `img`).
            return None;
        };
        // Display slice for this wrap row. `self.text`
        // was built from the same view cache in `render`, so lengths agree;
        // clamp defensively against a stale frame.
        let Some(view) = snap.view else {
            return None;
        };
        let disp_end = (disp_start + self.text.len()).min(view.display.len());
        let disp_start = disp_start.min(disp_end);
        let mut bold_ranges = Vec::new();
        let mut italic_ranges = Vec::new();
        let mut link_ranges = Vec::new();
        for (range, style) in view.runs.iter().filter_map(|run| {
            let start = run.range.start.max(disp_start);
            let end = run.range.end.min(disp_end);
            (start < end).then(|| ((start - disp_start)..(end - disp_start), run.style))
        }) {
            if style.bold {
                bold_ranges.push(range.clone());
            }
            if style.italic {
                italic_ranges.push(range.clone());
            }
            if style.link {
                link_ranges.push(range);
            }
        }
        let base_font = if self.mono {
            mono_font(style.font())
        } else {
            prose_font(style.font(), view.block)
        };
        let runs = Editor::display_runs(&view, disp_start, disp_end, base_font, style.color, colors);
        let slice: SharedString = view.display[disp_start..disp_end].to_string().into();
        let rtl = view.rtl;
        let shaped = bidi::shape_in_paragraph(window.text_system(), slice, self.font_size, &runs, rtl);
        let vp = bidi::shaped_visual_pieces_in_paragraph(&shaped, Some(rtl));
        let vrow = &vp.vrow;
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
        let origin_x = Editor::row_origin_x(&bounds, vrow, rtl);
        let cursor_x = if snap.field_is_body && snap.cursor_here {
            let cb = snap
                .src_line
                .char_indices()
                .nth(snap.cursor.1)
                .map(|(i, _)| i)
                .unwrap_or(snap.src_line.len());
            let db = view.source_to_display(cb);
            if db >= disp_start && db <= row_disp_end {
                let preferred = snap.preferred_x.map(|x| x - origin_x);
                Some(bidi::caret_x_near(vrow, db - disp_start, preferred))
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
            bold_ranges,
            italic_ranges,
            link_ranges,
            text_color: style.color,
            link_color: colors.primary.into(),
            sel_quads,
            cursor_x,
            origin_x,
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
        let Some(paint) = prepaint.take() else {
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
            let is_cursor_row = ed.caret_row() == self.key;
            if is_cursor_row {
                window.handle_input(
                    &ed.focus,
                    ElementInputHandler::new(bounds, self.editor.clone()),
                    cx,
                );
            }
        }
        let colors = Palette::for_window(window);
        let x = paint.origin_x;
        let backgrounds = paint.raw.iter().map(|line| (px(0.0), line)).chain(
            paint
                .vrow
                .pieces
                .iter()
                .zip(&paint.pieces)
                .map(|(slot, line)| (slot.x, line)),
        );
        for (offset, line) in backgrounds {
            let _ = line.paint_background(
                point(x + offset, bounds.top()),
                self.height,
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            );
        }
        for (x0, x1) in &paint.sel_quads {
            window.paint_quad(fill(
                Bounds::from_corners(
                    point(x + *x0, bounds.top()),
                    point(x + *x1, bounds.bottom()),
                ),
                colors.selection,
            ));
        }
        // Paint. Real-engine RTL lines already carry visual positions: paint
        // the whole line unmodified (`raw`); the piece path only exists for
        // fake/test shapers that lay glyphs out in logical order.
        if let Some(raw) = &paint.raw {
            paint.paint_text(
                raw,
                0,
                point(x, bounds.top()),
                self.height,
                window,
                cx,
            );
        } else {
            // Paint grapheme pieces in visual (left→right) order.
            for (vp, sp) in paint.vrow.pieces.iter().zip(paint.pieces.iter()) {
                paint.paint_text(
                    sp,
                    vp.byte_range.start,
                    point(x + vp.x, bounds.top()),
                    self.height,
                    window,
                    cx,
                );
            }
        }
        if !paint.link_ranges.is_empty()
            && let Some(shaped) = paint.raw.as_ref().or_else(|| paint.pieces.first())
        {
            let y =
                bounds.top() + gpui::underline_y_offset(self.height, shaped.ascent, shaped.descent);
            let underline = gpui::UnderlineStyle {
                color: Some(paint.link_color),
                thickness: px(1.0),
                wavy: false,
            };
            for (start, end) in link_underlines(&paint.vrow, &paint.link_ranges) {
                window.paint_underline(point(x + start, y), end - start, &underline);
            }
        }
        let ed = self.editor.read(cx);
        let show_caret =
            paint.cursor_x.is_some() && paint.sel_quads.is_empty() && ed.focus.is_focused(window);
        if let (Some(caret_x), true) = (paint.cursor_x, show_caret) {
            window.paint_quad(fill(
                Bounds::new(
                    point(x + caret_x, bounds.top() + px(2.0)),
                    size(px(2.0), bounds.bottom() - bounds.top() - px(4.0)),
                ),
                colors.on_surface,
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

    #[cfg(target_os = "linux")]
    #[test]
    fn link_underlines_follow_the_painted_labels() {
        let platform = gpui_platform::current_platform(true);
        let mut cx = TestAppContext::build_with_text_system(
            gpui::TestDispatcher::new(0),
            Some("link_underlines_follow_the_painted_labels"),
            platform.text_system(),
        );
        cx.update(|cx| crate::theme::register_fonts(cx).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let path = write_doc(
            dir.path(),
            "links.md",
            "> - [مقدمه](#intro)\n\nسلام abc [DEF دنیا](#top) پایانی\n\nSee [the docs](#docs) first",
        );
        let doc = OpenDoc::load(&path).unwrap();
        let window = cx.add_window(|_, cx| {
            let mut editor = Editor::new(cx);
            editor.open(doc, cx);
            editor
        });
        let mut view = VisualTestContext::from_window(window.into(), &mut cx);
        view.run_until_parked();

        view.update(|window, cx| {
            let editor = window.root::<Editor>().flatten().unwrap();
            let editor = editor.read(cx);
            let scale = window.scale_factor();
            let strokes = window.painted_underlines();
            for (line, expected_strokes) in [(0, 1), (2, 2), (4, 1)] {
                let line_view = editor.line_view(line).unwrap();
                let label = &line_view
                    .runs
                    .iter()
                    .find(|run| run.style.link)
                    .unwrap()
                    .range;
                let (bounds, row) = &editor.row_geoms[&RowKey::Body { line, byte_start: 0 }];
                let row_strokes: Vec<_> = strokes
                    .iter()
                    .filter(|stroke| {
                        let y = stroke.bounds.origin.y.0 / scale;
                        y > f32::from(bounds.top()) && y < f32::from(bounds.bottom())
                    })
                    .collect();
                assert_eq!(row_strokes.len(), expected_strokes, "line {line}");
                let left = Editor::row_origin_x(bounds, row, is_rtl_line(&line_view.display));
                for piece in row.pieces.iter().filter(|piece| piece.width > px(2.0)) {
                    let center = f32::from(left + piece.x + piece.width / 2.0) * scale;
                    let underlined = row_strokes.iter().any(|stroke| {
                        stroke.bounds.origin.x.0 <= center && center <= stroke.bounds.right().0
                    });
                    assert_eq!(
                        underlined,
                        label.contains(&piece.byte_range.start),
                        "line {line}"
                    );
                }
                for stroke in row_strokes {
                    assert!(stroke.bounds.origin.x.0 >= f32::from(left) * scale - 1.0);
                    assert!(stroke.bounds.right().0 <= f32::from(left + row.width) * scale + 1.0);
                }
            }
        });
    }

    #[gpui::test]
    fn conflicting_draft_and_body_edits_remain_pending(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("post.md");
        let original = "+++\ntitle = \"T\"\ndraft = true\n+++\nOriginal";
        std::fs::write(&path, original).unwrap();
        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(doc, cx);
            editor
        });
        editor.update(cx, |editor, cx| {
            editor.lines[0] = "Unsaved".into();
            editor.after_edit(cx);
            editor.toggle_draft(cx).unwrap();
            std::fs::write(&path, "External edit").unwrap();
            assert!(editor.save_now(cx).is_err());
            assert!(!editor.fm_draft());
            assert!(editor.is_dirty());
            assert_eq!(editor.status_text(), "Save blocked");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "External edit");

            std::fs::write(&path, original).unwrap();
            assert!(editor.save_now(cx).is_err());
            assert!(editor.is_dirty());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
            let copy = dir.path().join("copy.md");
            editor
                .snapshot_document()
                .unwrap()
                .save_copy(&copy)
                .unwrap();
            let saved = OpenDoc::load(&copy).unwrap();
            assert_eq!(saved.body, "Unsaved");
            assert_eq!(saved.fm.get_bool("draft"), Some(false));
        });
    }

    #[gpui::test]
    fn a_completed_write_leaves_newer_edits_pending(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revision.md");
        std::fs::write(&path, "Original\n").unwrap();
        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(doc, cx);
            editor
        });
        editor.update(cx, |editor, cx| {
            editor.lines[0] = "First revision".into();
            editor.after_edit(cx);
            let mut first = editor.flush_async(cx);
            editor.lines[0] = "Latest revision".into();
            editor.after_edit(cx);
            let mut latest = editor.flush_async(cx);

            editor.finish_save(cx).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "First revision");
            assert_eq!(first.try_recv(), Ok(Some(Ok(()))));
            assert_eq!(latest.try_recv(), Ok(None));
            assert!(editor.is_dirty());
            assert_eq!(editor.status_text(), "Saving…");

            editor.save_now(cx).unwrap();
            assert_eq!(latest.try_recv(), Ok(Some(Ok(()))));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "Latest revision");
            assert_eq!(editor.status_text(), "Saved");
        });
    }

    #[gpui::test]
    fn source_apply_validates_tracks_the_header_revision_and_undoes_in_one_step(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("raw.md");
        let original = "---\r\ntitle: 'Before' # keep\r\n---\r\n\r\nBody\r\n";
        std::fs::write(&path, original).unwrap();
        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(doc, cx);
            editor
        });
        editor.update(cx, |editor, cx| {
            let start = editor.header_revision();
            assert!(editor.apply_fm_source(start, "title: [", cx).is_err());
            assert!(!editor.is_dirty());
            assert_eq!(editor.title, "Before");

            let source = "title: After\r\ncustom: [one, two]\r\n";
            editor.apply_fm_source(start, source, cx).unwrap();
            assert_eq!(editor.title, "After");
            assert_eq!(editor.fm_extra()[0].0, "custom");
            assert!(editor.apply_fm_source(start, "title: Stale", cx).is_err());
            editor.save_now(cx).unwrap();
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                format!("---\r\n{source}---\r\n\r\nBody\r\n")
            );
            editor.undo(cx);
            editor.save_now(cx).unwrap();
            assert_eq!(editor.title, "Before");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn markdown_emphasis_preserves_the_body_face_in_both_display_modes() {
        let text_system = gpui_platform::headless().text_system();
        let text_system = gpui::WindowTextSystem::new(text_system);
        for word in ["test", "فارسی"] {
            let source = format!("{word} **{word}** *{word}*");
            for show_markers in [false, true] {
                let view = if show_markers {
                    markdown::line_view_with_markers(&source)
                } else {
                    markdown::line_view(&source)
                };
                let runs = Editor::display_runs(
                    &view,
                    0,
                    view.display.len(),
                    gpui::Font::default(),
                    Palette::for_appearance(gpui::WindowAppearance::Dark).on_surface.into(),
                    Palette::for_appearance(gpui::WindowAppearance::Dark),
                );
                assert_eq!(
                    runs[0].font,
                    gpui::Font::default(),
                    "unformatted body text should keep the system font"
                );
                let shaped =
                    text_system.shape_line(view.display.clone().into(), px(20.0), &runs, None);
                let mut words = view.display.match_indices(word);
                let font_for_word = |(offset, text): (usize, &str)| {
                    let range = offset..offset + text.len();
                    shaped
                        .runs
                        .iter()
                        .find(|run| run.glyphs.iter().any(|glyph| range.contains(&glyph.index)))
                        .unwrap()
                        .font_id
                };
                let regular = font_for_word(words.next().unwrap());
                let bold = font_for_word(words.next().unwrap());
                let italic = font_for_word(words.next().unwrap());
                assert_eq!(
                    bold, regular,
                    "{word} should keep the body font when bold (markers {show_markers})"
                );
                assert_eq!(
                    italic, regular,
                    "{word} should keep the body font when italic (markers {show_markers})"
                );
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn persian_mouse_selection_uses_painted_word_edges() {
        let colors = Palette::for_appearance(gpui::WindowAppearance::Dark);
        let phrase = "سلام من محمد شبانه‌ی ارانی هستم";
        let view = markdown::line_view(phrase);
        let runs = Editor::display_runs(
            &view,
            0,
            phrase.len(),
            gpui::Font::default(),
            colors.on_surface.into(),
            colors,
        );
        let text_system = gpui::WindowTextSystem::new(gpui_platform::headless().text_system());
        let shaped = text_system.shape_line(phrase.into(), px(20.0), &runs, None);
        let visual = bidi::shaped_visual_pieces(&shaped);
        let word_start = phrase.find("شبانه‌ی").unwrap();
        let word_end = word_start + "شبانه‌ی".len();
        let glyph_x = |index| {
            shaped
                .runs
                .iter()
                .flat_map(|run| run.glyphs.iter())
                .filter(|glyph| glyph.index == index)
                .map(|glyph| glyph.position.x)
                .reduce(Pixels::min)
                .unwrap()
        };
        // The space before the word is to its visual right. The final
        // letter is at the word's visual left.
        assert_eq!(
            bidi::byte_for_x(&visual.vrow, glyph_x(word_start - 1), false),
            word_start,
        );
        assert_eq!(
            bidi::byte_for_x(&visual.vrow, glyph_x(word_end - 'ی'.len_utf8()), false),
            word_end,
        );
        assert_eq!(bidi::caret_x(&visual.vrow, 0), shaped.width());
        assert_eq!(bidi::caret_x(&visual.vrow, phrase.len()), px(0.0));
    }

    #[gpui::test]
    fn bold_keeps_selected_persian_spacing_outside_markers(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-persian-bold-spacing");
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "سلام من محمد شبانه‌ی ارانی هستم\n");
        let doc = OpenDoc::load(&path).unwrap();
        cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(doc, cx);
            editor.field = Field::Body;
            editor.anchor = Some((0, "سلام من محمد".chars().count()));
            editor.cursor = (0, "سلام من محمد شبانه‌ی ".chars().count());
            editor.wrap_selection("**", "**", cx);
            assert_eq!(editor.lines[0], "سلام من محمد **شبانه‌ی** ارانی هستم");
            editor.wrap_selection("**", "**", cx);
            assert_eq!(editor.lines[0], "سلام من محمد شبانه‌ی ارانی هستم");
            editor
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn ctrl_enter_creates_a_hard_break_instead_of_paragraph_spacing(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-hard-break");
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "سلامدنیا\n");
        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(doc, cx);
            editor
        });
        let window = cx
            .update(|cx| {
                crate::bind_shortcuts(cx);
                let editor = editor.clone();
                cx.open_window(gpui::WindowOptions::default(), move |_, _| editor)
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();

        cx.simulate_keystrokes("left left left left ctrl-enter");
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(&cx, |ed, _| ed.lines.clone()),
            ["سلام  ", "دنیا"]
        );
        assert_eq!(editor.read_with(&cx, |ed, _| ed.cursor), (1, 0));
        assert_eq!(
            editor.read_with(&cx, |ed, _| ed.line_view(0).unwrap().display.clone()),
            "سلام"
        );
        let first = cx.debug_bounds("row-0-0").unwrap();
        let second = cx.debug_bounds("row-1-0").unwrap();
        assert_eq!(first.bottom(), second.top());
        cx.simulate_keystrokes("ctrl-s");
        assert_eq!(OpenDoc::load(&path).unwrap().body, "سلام  \nدنیا");
        cx.simulate_keystrokes("ctrl-shift-m");
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(&cx, |ed, _| ed.line_view(0).unwrap().display.clone()),
            "سلام  "
        );
        cx.simulate_keystrokes("ctrl-shift-m");

        cx.simulate_keystrokes("backspace");
        assert_eq!(editor.read_with(&cx, |ed, _| ed.lines.clone()), ["سلامدنیا"]);
        cx.simulate_keystrokes("home left left left left enter");
        cx.run_until_parked();
        assert_eq!(editor.read_with(&cx, |ed, _| ed.cursor), (2, 0));
        let first = cx.debug_bounds("row-0-0").unwrap();
        let second = cx.debug_bounds("row-2-0").unwrap();
        assert_eq!(second.top() - first.bottom(), px(pt::LG));
        assert!(cx.debug_bounds("row-1-0").is_none());
        cx.simulate_keystrokes("ctrl-s");
        assert_eq!(OpenDoc::load(&path).unwrap().body, "سلام\n\nدنیا");
        cx.simulate_keystrokes("ctrl-shift-m");
        cx.run_until_parked();
        assert!(cx.debug_bounds("row-1-0").is_some());
        cx.simulate_keystrokes("ctrl-shift-m");
        cx.simulate_keystrokes("right");
        assert_eq!(editor.read_with(&cx, |ed, _| ed.cursor), (0, 4));
        cx.simulate_keystrokes("left");
        assert_eq!(editor.read_with(&cx, |ed, _| ed.cursor), (2, 0));
        cx.simulate_keystrokes("backspace");
        assert_eq!(editor.read_with(&cx, |ed, _| ed.lines.clone()), ["سلامدنیا"]);
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(editor.read_with(&cx, |ed, _| ed.lines.clone()), ["سلام", "", "دنیا"]);
        cx.simulate_keystrokes("end delete");
        assert_eq!(editor.read_with(&cx, |ed, _| ed.lines.clone()), ["سلامدنیا"]);
        cx.simulate_keystrokes("ctrl-z");

        let document_end = if cfg!(target_os = "macos") {
            "cmd-down"
        } else {
            "ctrl-end"
        };
        cx.simulate_keystrokes(&format!("{document_end} ctrl-enter ctrl-s"));
        let doc = OpenDoc::load(&path).unwrap();
        assert_eq!(doc.body, "سلام\n\nدنیا  \n");
        editor.update(&mut cx.to_async(), |ed, cx| ed.open(doc, cx));
        assert_eq!(editor.read_with(&cx, |ed, _| ed.lines.len()), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn hard_break_shortcuts_continue_a_persian_quote(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-quote-hard-break");
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "> سلامدنیا");
        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(doc, cx);
            editor.set_position((0, 6));
            editor
        });
        let window = cx
            .update(|cx| {
                crate::bind_shortcuts(cx);
                let editor = editor.clone();
                cx.open_window(gpui::WindowOptions::default(), move |_, _| editor)
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        for key in ["ctrl-enter", "shift-enter"] {
            cx.run_until_parked();
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert_eq!(
                editor.read_with(&cx, |ed, _| ed.lines.clone()),
                ["> سلام  ", "> دنیا"],
                "{key}"
            );
            assert_eq!(editor.read_with(&cx, |ed, _| ed.cursor), (1, 2));
            let first = cx.debug_bounds("row-0-0").unwrap();
            let second = cx.debug_bounds("row-1-0").unwrap();
            assert_eq!(first.bottom(), second.top());
            assert_eq!(first.right(), second.right());
            cx.simulate_keystrokes("backspace");
            assert_eq!(editor.read_with(&cx, |ed, _| ed.lines.clone()), ["> سلامدنیا"]);
        }
        cx.simulate_keystrokes("shift-enter shift-enter ctrl-s");
        assert_eq!(OpenDoc::load(&path).unwrap().body, "> سلام  \n> \\\n> دنیا");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn enter_reuses_an_existing_separator_and_reopens_a_trailing_paragraph(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-enter-paragraph");
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "First\n\nSecond");
        cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(OpenDoc::load(&path).unwrap(), cx);
            editor.set_position((0, 5));
            editor.insert_newline(true, cx);
            assert_eq!(editor.cursor, (1, 0));
            assert_eq!(editor.hard_break_at(0), 2);
            assert!(!editor.paragraph_separator(1, None));
            assert!(editor.paragraph_separator(2, None));
            editor.backspace(cx);
            assert_eq!(editor.lines, ["First", "", "Second"]);

            editor.insert_newline(false, cx);
            assert_eq!(editor.lines, ["First", "", "", "Second"]);
            assert_eq!(editor.cursor, (2, 0));

            editor.set_position((3, 6));
            editor.insert_newline(false, cx);
            editor.save_now(cx).unwrap();
            let reloaded = OpenDoc::load(&path).unwrap();
            assert_eq!(reloaded.body, "First\n\n\nSecond\n\n");
            editor.open(reloaded, cx);
            assert_eq!(editor.lines, ["First", "", "", "Second", "", ""]);
            editor
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn enter_keeps_literal_lines_in_lists_and_code(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-enter-markdown-blocks");
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "- bullet\n  continuation\n```\ncode\n```");
        let doc = OpenDoc::load(&path).unwrap();
        cx.new(|cx| {
            let mut editor = Editor::new(cx);
            for (line, column) in [(0, 8), (1, 14), (3, 4)] {
                editor.open(doc.clone(), cx);
                editor.set_position((line, column));
                editor.insert_newline(false, cx);
                assert_eq!(editor.lines.len(), 6);
                assert_eq!(editor.lines[line], doc.body.lines().nth(line).unwrap());
                assert!(editor.lines[line + 1].is_empty());
                assert_eq!(editor.cursor, (line + 1, 0));
            }
            editor
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    #[ignore = "requires Hugo on PATH"]
    fn saved_newlines_render_as_paragraphs_and_line_breaks_in_hugo(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("santuri-hugo-breaks-{}", std::process::id()));
        let content = dir.join("content");
        let layouts = dir.join("layouts/_default");
        std::fs::create_dir_all(&content).unwrap();
        std::fs::create_dir_all(&layouts).unwrap();
        std::fs::write(dir.join("hugo.toml"), "baseURL = 'https://example.org/'\n").unwrap();
        std::fs::write(layouts.join("single.html"), "{{ .Content }}").unwrap();
        cx.new(|cx| {
            let mut editor = Editor::new(cx);
            for (name, hard) in [("paragraph.md", false), ("line.md", true)] {
                let path = write_doc(&content, name, "سلامدنیا");
                editor.open(OpenDoc::load(&path).unwrap(), cx);
                editor.set_position((0, 4));
                editor.insert_newline(hard, cx);
                editor.save_now(cx).unwrap();
            }
            let quote = write_doc(&content, "quote.md", "> سلامدنیا");
            editor.open(OpenDoc::load(&quote).unwrap(), cx);
            editor.set_position((0, 6));
            editor.insert_newline(true, cx);
            editor.insert_newline(true, cx);
            editor.save_now(cx).unwrap();
            editor
        });
        let output = std::process::Command::new("hugo")
            .current_dir(&dir)
            .output()
            .expect("Hugo on PATH");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let paragraph = std::fs::read_to_string(dir.join("public/paragraph/index.html")).unwrap();
        let line = std::fs::read_to_string(dir.join("public/line/index.html")).unwrap();
        let quote = std::fs::read_to_string(dir.join("public/quote/index.html")).unwrap();
        assert_eq!(paragraph.trim(), "<p>سلام</p>\n<p>دنیا</p>");
        assert_eq!(line.trim(), "<p>سلام<br>\nدنیا</p>");
        assert_eq!(quote.trim(), "<blockquote>\n<p>سلام<br>\n<br>\nدنیا</p>\n</blockquote>");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn inserter_opens_a_quote_ready_for_typing(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-quote-inserter");
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "");
        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(doc, cx);
            editor.set_inserter_open(true, cx);
            editor
        });
        let window = cx
            .update(|cx| {
                let editor = editor.clone();
                cx.open_window(gpui::WindowOptions::default(), move |_, _| editor)
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();

        let quote = cx.debug_bounds("inserter-quote").expect("quote button");
        cx.simulate_click(quote.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(editor.read_with(&cx, |ed, _| ed.cursor), (0, 2));
        cx.simulate_input("متن نقل‌قول");
        cx.run_until_parked();
        assert_eq!(editor.read_with(&cx, |ed, _| ed.lines[0].clone()), "> متن نقل‌قول");
        assert_eq!(
            editor.read_with(&cx, |ed, _| ed.line_view(0).unwrap().block),
            Block::Quote
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn applying_a_heading_level_replaces_the_existing_marker(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-heading-level");
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "## **تیتر** ##\n");
        let doc = OpenDoc::load(&path).unwrap();
        cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(doc, cx);
            editor.toggle_prefix("# ", cx);
            assert_eq!(editor.lines[0], "# **تیتر**");
            editor.toggle_prefix("# ", cx);
            assert_eq!(editor.lines[0], "**تیتر**");
            editor
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn write_doc(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("+++\ntitle = \"T\"\n+++\n{body}")).unwrap();
        path
    }

    #[gpui::test]
    async fn editing_shortcuts_work_in_body_and_title(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-editing-shortcuts");
        std::fs::create_dir_all(&dir).unwrap();
        let body = "alpha beta\nمی‌روم خانه";
        let path = write_doc(&dir, "post.md", body);
        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(doc, cx);
            editor
        });
        let window = cx
            .update(|cx| {
                crate::bind_shortcuts(cx);
                let editor = editor.clone();
                cx.open_window(gpui::WindowOptions::default(), move |_, _| editor)
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();

        let word_key = if cfg!(target_os = "macos") {
            "alt"
        } else {
            "ctrl"
        };
        cx.simulate_keystrokes(&format!("{word_key}-shift-right"));
        assert_eq!(editor.read_with(&cx, |ed, _| ed.selected_text()), "alpha");
        cx.simulate_keystrokes("right down home");
        cx.simulate_keystrokes(&format!("{word_key}-shift-left"));
        assert_eq!(editor.read_with(&cx, |ed, _| ed.selected_text()), "می‌روم");

        let select_document_end = if cfg!(target_os = "macos") {
            "cmd-up cmd-shift-down"
        } else {
            "ctrl-home ctrl-shift-end"
        };
        cx.simulate_keystrokes(select_document_end);
        assert_eq!(editor.read_with(&cx, |ed, _| ed.selected_text()), body);
        cx.simulate_keystrokes("ctrl-a ctrl-c");
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(body)
        );
        cx.simulate_input("replacement");
        assert_eq!(
            editor.read_with(&cx, |ed, _| ed.lines.join("\n")),
            "replacement"
        );
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(editor.read_with(&cx, |ed, _| ed.lines.join("\n")), body);
        cx.simulate_keystrokes("ctrl-y");
        assert_eq!(
            editor.read_with(&cx, |ed, _| ed.lines.join("\n")),
            "replacement"
        );
        cx.simulate_keystrokes(&format!("end {word_key}-backspace"));
        assert!(editor.read_with(&cx, |ed, _| ed.lines[0].is_empty()));

        cx.simulate_keystrokes("shift-tab ctrl-a");
        assert_eq!(editor.read_with(&cx, |ed, _| ed.selected_text()), "T");
        cx.simulate_input("Title");
        assert_eq!(editor.read_with(&cx, |ed, _| ed.title.clone()), "Title");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn double_click_selects_the_visible_persian_word(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-double-click");
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "سلام **می‌روم** خانه\n");
        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(doc, cx);
            editor
        });
        let window = cx
            .update(|cx| {
                let editor = editor.clone();
                cx.open_window(gpui::WindowOptions::default(), move |_, _| editor)
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let position = editor.read_with(&cx, |ed, _| {
            let key = RowKey::Body {
                line: 0,
                byte_start: 0,
            };
            let (bounds, row) = &ed.row_geoms[&key];
            let byte = "سلام ".len();
            let glyph = row
                .pieces
                .iter()
                .find(|p| p.byte_range.start == byte)
                .unwrap();
            let right_align = (bounds.size.width - row.width).max(px(0.0));
            point(
                bounds.left() + right_align + glyph.x + glyph.width / 2.0,
                bounds.center().y,
            )
        });
        cx.simulate_event(MouseDownEvent {
            position,
            button: MouseButton::Left,
            click_count: 2,
            ..Default::default()
        });
        assert_eq!(editor.read_with(&cx, |ed, _| ed.selected_text()), "می‌روم");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn wrapped_persian_paragraph_uses_visual_rows_for_selection(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-wrapped-persian");
        std::fs::create_dir_all(&dir).unwrap();
        let body = "می‌روم به خانه و با Rust 2026 یک متن **فارسی** می‌نویسم. ".repeat(5);
        let path = write_doc(&dir, "post.md", &body);
        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(doc, cx);
            editor
        });
        let window = cx.update(|cx| {
            let editor = editor.clone();
            cx.open_window(gpui::WindowOptions::default(), move |_, _| editor)
        }).await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(px(480.0), px(600.0)));
        cx.run_until_parked();

        let (start, end, latin_click) = editor.read_with(&cx, |ed, _| {
            let rows = &ed.wrap_cache.as_ref().unwrap().2[0];
            assert!(rows.len() > 2, "the paragraph must fit across several rows");
            let display = &ed.line_view(0).unwrap().display;
            assert_eq!(rows.last().unwrap().1, display.len());
            assert!(rows.windows(2).all(|p| p[0].1 == p[1].0));
            let bounds = |row: usize| {
                let key = RowKey::Body { line: 0, byte_start: rows[row].0 };
                let (bounds, geometry) = &ed.row_geoms[&key];
                assert!(geometry.width <= bounds.size.width + px(1.0));
                (bounds, geometry)
            };
            let (first, _) = bounds(0);
            let (second, geometry) = bounds(1);
            assert_eq!(first.bottom(), second.top(), "wrapped rows share the paragraph leading");
            let x = Editor::row_origin_x(second, geometry, true);
            let piece = geometry.pieces.iter().find(|p| p.width > px(2.0)).unwrap();
            let rust = display.find("Rust").unwrap();
            let (idx, (byte_start, _)) = rows.iter().enumerate()
                .find(|(_, (start, end))| (*start..*end).contains(&rust)).unwrap();
            let (latin_row, latin_geometry) = bounds(idx);
            let r = latin_geometry.pieces.iter()
                .find(|p| p.byte_range.start == rust - byte_start).unwrap();
            let latin_x = Editor::row_origin_x(latin_row, latin_geometry, true);
            (
                first.center(),
                point(x + piece.x + piece.width / 2.0, second.center().y),
                point(latin_x + r.x + r.width * 0.25, latin_row.center().y),
            )
        });
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), gpui::Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, gpui::Modifiers::none());
        assert!(editor.read_with(&cx, |ed, _| ed.has_selection()));

        cx.simulate_keystrokes("home shift-down");
        assert!(editor.read_with(&cx, |ed, _| {
            ed.cursor.0 == 0 && ed.has_selection()
                && matches!(ed.caret_row(), RowKey::Body { byte_start, .. } if byte_start > 0)
        }));

        cx.simulate_mouse_down(latin_click, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_up(latin_click, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_keystrokes("shift-right");
        assert_eq!(editor.read_with(&cx, |ed, _| ed.selected_text()), "R");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// End/Home use the logical ends of RTL lines.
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
    async fn code_fence_is_literal_and_fences_classified(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-wysiwyg-code");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(
            &dir,
            "post.md",
            "intro\n```bash\nunzip *x*\n```\nout\n",
        );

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

        // Fences are classified, and code bodies skip inline Markdown so
        // `*x*` paints literally instead of turning italic.
        let (kinds, display, runs) = editor.read_with(&cx, |ed, _| {
            let view = ed.line_view(2).unwrap();
            (
                markdown::line_kinds(&ed.lines),
                view.display.clone(),
                view.runs.len(),
            )
        });
        assert_eq!(kinds[1], markdown::LineKind::FenceOpen);
        assert_eq!(kinds[2], markdown::LineKind::Code);
        assert_eq!(kinds[3], markdown::LineKind::FenceClose);
        assert_eq!(display, "unzip *x*");
        assert_eq!(runs, 0, "code lines must not get inline styling");

        // Every code line still has paint rows (it renders inside the box).
        let rows = editor.read_with(&cx, |ed, _| {
            ed.wrap_cache
                .as_ref()
                .and_then(|(_, _, all)| all.get(2).cloned())
        });
        assert!(rows.is_some_and(|r| !r.is_empty()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn toolbar_click_wraps_the_selection(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-toolbar-click");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "hello world\n");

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

        // Select "world" and make sure the chip is on screen.
        editor.update(&mut cx.to_async(), |ed, cx| {
            ed.field = Field::Body;
            ed.anchor = Some((0, 6));
            ed.cursor = (0, 11);
            cx.notify();
        });
        cx.run_until_parked();
        let bold = cx
            .debug_bounds("tool-0")
            .expect("Bold button should be painted for a selection");
        cx.simulate_click(bold.center(), gpui::Modifiers::none());

        let line = editor.read_with(&cx, |ed, _| ed.lines[0].clone());
        assert_eq!(line, "hello **world**");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn link_button_waits_for_a_url_and_cancel_keeps_the_selection(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = write_doc(dir.path(), "post.md", "سلام gpui دنیا");
        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(doc, cx);
            editor.anchor = Some((0, 5));
            editor.cursor = (0, 9);
            editor
        });
        let view = editor.clone();
        let window = cx.update(|cx| cx.open_window(gpui::WindowOptions::default(), move |_, _| view))
            .await.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();

        let click_link = |cx: &mut VisualTestContext| {
            let link = cx.debug_bounds("tool-2").expect("link toolbar button");
            cx.simulate_click(link.center(), gpui::Modifiers::none());
            assert!(cx.debug_bounds("link-url-popover").is_some());
        };
        click_link(&mut cx);
        assert_eq!(editor.read_with(&cx, |ed, _| ed.document_body()), "سلام gpui دنیا");
        cx.simulate_input("https://github.com/zed-indust");
        let word_backspace = if cfg!(target_os = "macos") {
            "alt-backspace"
        } else {
            "ctrl-backspace"
        };
        let field_text = |cx: &VisualTestContext| {
            editor.read_with(cx, |ed, app| {
                ed.link_prompt.as_ref().unwrap().input.read(app).text().to_string()
            })
        };
        cx.simulate_keystrokes(word_backspace);
        assert_eq!(field_text(&cx), "https://github.com/zed-");
        let select_all = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };
        let select_word = if cfg!(target_os = "macos") { "alt-shift-left" } else { "ctrl-shift-left" };
        let cut = if cfg!(target_os = "macos") { "cmd-x" } else { "ctrl-x" };
        cx.simulate_keystrokes("left");
        cx.simulate_keystrokes(select_word);
        cx.simulate_keystrokes(cut);
        assert_eq!(field_text(&cx), "https://github.com/-");
        let clipboard = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(clipboard.as_deref(), Some("zed"));
        cx.simulate_keystrokes(select_all);
        cx.simulate_input("https://unused.test");
        assert_eq!(field_text(&cx), "https://unused.test");
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("link-url-popover").is_none());
        assert_eq!(editor.read_with(&cx, |ed, _| ed.selected_text()), "gpui");
        assert!(!editor.read_with(&cx, |ed, _| ed.is_dirty()));

        click_link(&mut cx);
        cx.simulate_keystrokes("enter");
        assert!(cx.debug_bounds("link-url-popover").is_some());
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("https://www.gpui.rs".into())));
        let paste = if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" };
        cx.simulate_input("old address");
        cx.simulate_keystrokes(select_all);
        cx.simulate_keystrokes(paste);
        assert_eq!(editor.read_with(&cx, |ed, _| ed.document_body()), "سلام gpui دنیا");
        let apply = cx.debug_bounds("apply-link").expect("Apply link button");
        cx.simulate_click(apply.center(), gpui::Modifiers::none());
        assert!(cx.debug_bounds("link-url-popover").is_none());
        assert_eq!(
            editor.read_with(&cx, |ed, _| ed.document_body()),
            "سلام [gpui](https://www.gpui.rs) دنیا"
        );
        assert!(editor.read_with(&cx, |ed, _| ed.line_view(0).unwrap().runs.iter().any(|r| r.style.link)));
    }

    #[gpui::test]
    async fn toolbar_floats_above_selection_without_reflow(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-toolbar-float");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "hello world\n");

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

        let before = cx.debug_bounds("row-0-0").expect("body row");
        editor.update(&mut cx.to_async(), |ed, cx| {
            ed.field = Field::Body;
            ed.anchor = Some((0, 6));
            ed.cursor = (0, 11);
            cx.notify();
        });
        cx.run_until_parked();

        // The regression: inserting the chip inline pushed every row down
        // mid-drag, so the pointer ended up over the chip and the selection
        // froze. The chip must float above the row without moving it.
        let after = cx.debug_bounds("row-0-0").expect("body row after selection");
        assert_eq!(
            before.top(),
            after.top(),
            "showing the toolbar must not reflow the text"
        );
        let chip = cx.debug_bounds("tool-0").expect("Bold button");
        assert!(
            chip.bottom() <= after.top(),
            "chip must float above the selected row"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn bold_twice_toggles_off(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-toolbar-toggle");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "hello world\n");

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

        editor.update(&mut cx.to_async(), |ed, cx| {
            ed.field = Field::Body;
            ed.anchor = Some((0, 6));
            ed.cursor = (0, 11);
            cx.notify();
        });
        cx.run_until_parked();
        let bold = cx.debug_bounds("tool-0").expect("Bold button");
        cx.simulate_click(bold.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(&cx, |ed, _| ed.lines[0].clone()),
            "hello **world**"
        );
        // Second press removes the markers instead of nesting `****`.
        let bold = cx.debug_bounds("tool-0").expect("Bold button again");
        cx.simulate_click(bold.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(&cx, |ed, _| ed.lines[0].clone()),
            "hello world"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn bold_toggles_off_hugging_markers(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-toolbar-unhug");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "**bold** rest\n");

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

        // Select only the visible word; the `**` hug it from outside.
        editor.update(&mut cx.to_async(), |ed, cx| {
            ed.field = Field::Body;
            ed.anchor = Some((0, 2));
            ed.cursor = (0, 6);
            cx.notify();
        });
        cx.run_until_parked();
        let bold = cx.debug_bounds("tool-0").expect("Bold button");
        cx.simulate_click(bold.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(&cx, |ed, _| ed.lines[0].clone()),
            "bold rest"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn mouse_drag_selection_then_toolbar_bold(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join("santuri-toolbar-drag");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_doc(&dir, "post.md", "hello world\n");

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

        // Drag across the body line with the real mouse path.
        let row = cx.debug_bounds("row-0-0").expect("body row");
        let y = row.center().y;
        let start = gpui::point(row.left() + px(2.0), y);
        let end = gpui::point(row.right() - px(2.0), y);
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), gpui::Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();

        assert!(
            editor.read_with(&cx, |ed, _| ed.has_selection()),
            "drag must produce a selection"
        );
        let bold = cx.debug_bounds("tool-0").expect("Bold button");
        cx.simulate_click(bold.center(), gpui::Modifiers::none());
        let line = editor.read_with(&cx, |ed, _| ed.lines[0].clone());
        assert_eq!(line, "**hello world**");

        let _ = std::fs::remove_dir_all(&dir);
    }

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
        cx.simulate_keystrokes("shift-pagedown");
        cx.run_until_parked();
        assert!(editor.read_with(&cx, |ed, _| ed.cursor.0 > 0 && ed.has_selection()));
        cx.simulate_keystrokes("pageup");
        cx.run_until_parked();
        assert_eq!(editor.read_with(&cx, |ed, _| ed.cursor), (0, 0));
        assert!(!editor.read_with(&cx, |ed, _| ed.has_selection()));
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
