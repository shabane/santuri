//! Editable text field for settings and editor popovers.

use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Div, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId,
    IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, ShapedLine, Stateful, Style, TextRun, UTF16Selection, Window, div, fill, point,
    prelude::*, px, relative, size,
};

use super::bidi;
use super::editor::{Editor, byte_to_utf16, is_rtl_line, split_at, utf16_len, utf16_to_byte};
use crate::theme::r#type::{BODY_MD_LINE, TextTokens};
use crate::theme::{color::Palette, pt, radius};

/// `Fn(&str, &mut Window, &mut App)` — owner sync, e.g. into front matter.
pub type EditCallback = Box<dyn Fn(&str, &mut Window, &mut App)>;

pub struct TextField {
    id: &'static str,
    monospace: bool,
    visible_rows: usize,
    multiline: bool,
    tag_icon: bool,
    focus: FocusHandle,
    text: String,
    // Byte offsets at UTF-8 boundaries. The anchor stays fixed while extending selection.
    cursor: usize,
    anchor: Option<usize>,
    placeholder: String,
    on_edit: Option<EditCallback>,
    marked: Option<Range<usize>>,
    geometry: Vec<FieldGeometry>,
    dragging: bool,
}

impl TextField {
    pub fn new(id: &'static str, monospace: bool, cx: &mut Context<Self>) -> Self {
        Self {
            id,
            monospace,
            visible_rows: 1,
            multiline: false,
            tag_icon: false,
            focus: cx.focus_handle(),
            text: String::new(),
            cursor: 0,
            anchor: None,
            placeholder: String::new(),
            on_edit: None,
            marked: None,
            geometry: Vec::new(),
            dragging: false,
        }
    }

    pub fn set_visible_rows(&mut self, rows: usize) {
        self.visible_rows = rows;
    }

    pub fn allow_newlines(&mut self) {
        self.multiline = true;
    }

    fn input_text(&self, text: &str) -> String {
        if self.multiline {
            text.to_owned()
        } else {
            text.replace(['\r', '\n'], "")
        }
    }

    pub fn show_tag_icon(&mut self) {
        self.tag_icon = true;
    }

    pub fn set_placeholder(&mut self, placeholder: &str) {
        self.placeholder = placeholder.to_string();
    }

    pub fn set_on_edit(&mut self, cb: EditCallback) {
        self.on_edit = Some(cb);
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// External resync (file switch). No notify — caller already rendering.
    pub fn set_text(&mut self, text: &str) {
        if self.text != text {
            let column = self.text[..self.cursor].chars().count();
            self.cursor = split_at(text, column).0.len();
            self.text = text.to_string();
            self.anchor = None;
            self.marked = None;
            self.geometry.clear();
        }
    }

    fn emit(&self, window: &mut Window, cx: &mut App) {
        if let Some(cb) = &self.on_edit {
            cb(&self.text, window, cx);
        }
    }

    fn selection(&self) -> Range<usize> {
        let anchor = self.anchor.unwrap_or(self.cursor);
        anchor.min(self.cursor)..anchor.max(self.cursor)
    }

    fn edit(
        &mut self,
        range: Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if range.is_empty() && text.is_empty() {
            return;
        }
        self.cursor = range.start + text.len();
        self.text.replace_range(range, text);
        self.anchor = None;
        self.marked = None;
        self.emit(window, cx);
        cx.notify();
    }

    fn move_caret(&mut self, cursor: usize, extend: bool, cx: &mut Context<Self>) {
        self.anchor = if extend {
            Some(self.anchor.unwrap_or(self.cursor))
        } else {
            None
        };
        self.cursor = cursor;
        self.marked = None;
        cx.notify();
    }

    fn adjacent_boundary(&self, forward: bool, word: bool) -> usize {
        if word {
            let words = self.text.unicode_word_indices();
            if forward {
                words
                    .map(|(start, word)| start + word.len())
                    .find(|&end| end > self.cursor)
                    .unwrap_or(self.text.len())
            } else {
                words
                    .take_while(|(start, _)| *start < self.cursor)
                    .last()
                    .map_or(0, |(start, _)| start)
            }
        } else {
            let graphemes = self.text.grapheme_indices(true);
            if forward {
                graphemes
                    .map(|(start, grapheme)| start + grapheme.len())
                    .find(|&end| end > self.cursor)
                    .unwrap_or(self.text.len())
            } else {
                graphemes
                    .take_while(|(start, _)| *start < self.cursor)
                    .last()
                    .map_or(0, |(start, _)| start)
            }
        }
    }

    fn handle_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let key = ks.key.as_str();
        let mods = ks.modifiers;
        let mac = cfg!(target_os = "macos");
        let primary = !mods.alt && (mods.platform || mods.control);
        let word = !mods.platform
            && if mac {
                mods.alt || mods.control
            } else {
                mods.control && !mods.alt
            };
        let selection = self.selection();

        // Printable input and IME commits go through EntityInputHandler.
        match key {
            "a" if primary => {
                self.anchor = Some(0);
                self.cursor = self.text.len();
                self.marked = None;
                cx.notify();
            }
            "c" | "x" if primary => {
                if !selection.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.text[selection.clone()].to_owned(),
                    ));
                    if key == "x" {
                        self.edit(selection, "", window, cx);
                    }
                }
            }
            "v" if primary => {
                let text = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default();
                let text = self.input_text(&text);
                if !text.is_empty() {
                    self.edit(selection, &text, window, cx);
                }
            }
            "enter" if self.multiline => {
                let ending = if self.text.contains("\r\n") {
                    "\r\n"
                } else {
                    "\n"
                };
                self.edit(selection, ending, window, cx);
            }
            "up" | "down" if self.multiline => {
                let before = &self.text[..self.cursor];
                let start = before.rfind('\n').map_or(0, |end| end + 1);
                let column = self.text[start..self.cursor].chars().count();
                let target = if key == "up" {
                    (start > 0).then(|| self.text[..start - 1].rfind('\n').map_or(0, |at| at + 1))
                } else {
                    self.text[self.cursor..]
                        .find('\n')
                        .map(|at| self.cursor + at + 1)
                };
                if let Some(start) = target {
                    let line = self.text[start..]
                        .split('\n')
                        .next()
                        .unwrap_or_default()
                        .trim_end_matches('\r');
                    self.move_caret(start + split_at(line, column).0.len(), mods.shift, cx);
                }
            }
            "left" | "right" | "home" | "end" if !mods.alt || word => {
                let cursor = match key {
                    "home" if self.multiline && !primary => {
                        self.text[..self.cursor].rfind('\n').map_or(0, |at| at + 1)
                    }
                    "end" if self.multiline && !primary => {
                        let tail = &self.text[self.cursor..];
                        self.cursor
                            + tail
                                .split('\n')
                                .next()
                                .unwrap_or_default()
                                .trim_end_matches('\r')
                                .len()
                    }
                    "home" => 0,
                    "end" => self.text.len(),
                    _ => {
                        let forward = (key == "right") != is_rtl_line(&self.text);
                        if mac && mods.platform {
                            if forward { self.text.len() } else { 0 }
                        } else if !mods.shift && !word && !selection.is_empty() {
                            if forward {
                                selection.end
                            } else {
                                selection.start
                            }
                        } else {
                            self.adjacent_boundary(forward, word)
                        }
                    }
                };
                self.move_caret(cursor, mods.shift, cx);
            }
            "backspace" | "delete" if !mods.alt || word => {
                let range = if selection.is_empty() {
                    let forward = key == "delete";
                    let other = self.adjacent_boundary(forward, word);
                    self.cursor.min(other)..self.cursor.max(other)
                } else {
                    selection
                };
                self.edit(range, "", window, cx);
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let Some(byte) = self.byte_at_point(ev.position, ev.click_count == 2) else {
            return;
        };
        if ev.click_count == 2
            && !ev.modifiers.shift
            && let Some((start, segment)) = self
                .text
                .split_word_bound_indices()
                .find(|(start, segment)| (*start..*start + segment.len()).contains(&byte))
        {
            self.anchor = Some(start);
            self.cursor = start + segment.len();
            self.marked = None;
            self.dragging = false;
            cx.notify();
            return;
        }
        self.move_caret(byte, ev.modifiers.shift, cx);
        self.dragging = true;
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.dragging
            && ev.pressed_button == Some(MouseButton::Left)
            && let Some(byte) = self.byte_at_point(ev.position, false)
        {
            self.move_caret(byte, true, cx);
        }
    }

    fn mouse_up(&mut self, _ev: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.dragging = false;
    }

    fn byte_at_point(&self, position: gpui::Point<Pixels>, inside: bool) -> Option<usize> {
        let row = self
            .geometry
            .iter()
            .find(|row| row.bounds.bottom() > position.y)
            .or_else(|| self.geometry.last())?;
        let local = position.x - row.origin_x();
        let byte = if inside {
            row.visual
                .pieces
                .iter()
                .find(|piece| local >= piece.x && local < piece.x + piece.width)
                .map(|piece| piece.byte_range.start)
        } else {
            None
        };
        let byte = byte.unwrap_or_else(|| bidi::byte_for_x(&row.visual, local, false));
        // Geometry can still refer to the previous frame after an input event.
        let mut byte = (row.start + byte).min(self.text.len());
        while !self.text.is_char_boundary(byte) {
            byte -= 1;
        }
        Some(byte)
    }

    fn replacement_range(&self, range_utf16: Option<Range<usize>>) -> Range<usize> {
        range_utf16
            .map(|range| {
                utf16_to_byte(&self.text, range.start)..utf16_to_byte(&self.text, range.end)
            })
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection())
    }

    /// Rendered by the owner as a child entity (has its own focus + keys).
    fn render_inner(&self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let focused = self.focus.is_focused(window);
        let colors = Palette::for_window(window);
        let frame = div()
            .id(self.id)
            .w_full()
            .rounded(px(radius::DEFAULT))
            .bg(colors.surface)
            .border_1()
            .border_color(if focused {
                colors.primary
            } else {
                colors.outline_variant
            })
            .px(px(pt::MD))
            .py(px(pt::SM))
            .when(self.tag_icon, |frame| {
                frame.relative().pl(px(40.0)).child(
                    div()
                        .absolute()
                        .left(px(12.0))
                        .top(px(10.0))
                        .child(super::icons::tag(colors.on_variant).size(px(18.0))),
                )
            })
            .overflow_hidden()
            .cursor(CursorStyle::IBeam)
            .key_context("DrawerField")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::handle_key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up));
        let frame = if self.monospace {
            frame.mono_sm()
        } else {
            frame.body_md()
        };
        if self.text.is_empty() && !focused {
            frame.text_color(colors.placeholder).child(
                div()
                    .when(self.visible_rows == 1, |placeholder| placeholder.truncate())
                    .when(self.visible_rows > 1, |placeholder| {
                        placeholder.min_h(px(BODY_MD_LINE) * self.visible_rows as f32)
                    })
                    .child(self.placeholder.clone()),
            )
        } else {
            frame
                .text_color(colors.on_surface)
                .child(FieldRow { field: cx.entity() })
        }
    }
}

impl Focusable for TextField {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_inner(window, cx)
    }
}

// ---------- IME ----------

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let len = utf16_len(&self.text);
        let (s, e) = (range_utf16.start.min(len), range_utf16.end.min(len));
        actual_range.replace(s..e);
        let (bs, be) = (utf16_to_byte(&self.text, s), utf16_to_byte(&self.text, e));
        Some(self.text[bs..be].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let selection = self.selection();
        Some(UTF16Selection {
            range: byte_to_utf16(&self.text, selection.start)
                ..byte_to_utf16(&self.text, selection.end),
            reversed: self.anchor.is_some_and(|anchor| anchor > self.cursor),
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = utf16_to_byte(&self.text, range_utf16.start);
        self.cursor = utf16_to_byte(&self.text, range_utf16.end);
        self.anchor = (start != self.cursor).then_some(start);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(utf16_len(&self.text))
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked.clone().map(|r| {
            let len = self.text.len();
            byte_to_utf16(&self.text, r.start.min(len))..byte_to_utf16(&self.text, r.end.min(len))
        })
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.replacement_range(range_utf16);
        let new_text = self.input_text(new_text);
        self.edit(range, &new_text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.replacement_range(range_utf16);
        let start = range.start;
        let new_text = self.input_text(new_text);
        let end = start + new_text.len();
        self.text.replace_range(range, &new_text);
        self.marked = (start != end).then_some(start..end);
        if let Some(selection) = new_selected_range_utf16 {
            self.set_selected_text_range(selection, window, cx);
        } else {
            self.cursor = end;
            self.anchor = None;
        }
        self.emit(window, cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.byte_at_point(point, false)
            .map(|byte| byte_to_utf16(&self.text, byte))
    }
}

// ---------- custom row element (paint + hit-test geometry) ----------

struct FieldRow {
    field: Entity<TextField>,
}

#[derive(Clone)]
struct FieldGeometry {
    bounds: Bounds<Pixels>,
    visual: bidi::VisualRow,
    start: usize,
    offset: Pixels,
}

impl FieldGeometry {
    fn origin_x(&self) -> Pixels {
        self.bounds.left() + self.offset
    }
}

struct FieldPaint {
    geometry: FieldGeometry,
    pieces: Vec<ShapedLine>,
    raw: Option<ShapedLine>,
    cursor_x: Option<Pixels>,
    selection: Vec<(Pixels, Pixels)>,
}

impl Element for FieldRow {
    type RequestLayoutState = ();
    type PrepaintState = Vec<FieldPaint>;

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
        style.size.height = (window.line_height() * self.field.read(cx).visible_rows as f32).into();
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
        let field = self.field.read(cx);
        let style = window.text_style();
        let line_height = window.line_height();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let single_line;
        let text = if field.multiline {
            field.text.as_str()
        } else {
            single_line = field.text.replace(['\r', '\n'], " ");
            single_line.as_str()
        };
        let rtl = !field.multiline && is_rtl_line(text);
        let system = window.text_system();
        let base_run = TextRun {
            len: text.len(),
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shape = |start: usize, end: usize| {
            let run = |len| TextRun {
                len,
                ..base_run.clone()
            };
            let runs = match field.marked.as_ref() {
                Some(mark) if mark.end > start && mark.start < end => {
                    let head = mark.start.saturating_sub(start);
                    let marked = mark.end.min(end) - start - head;
                    vec![
                        run(head),
                        TextRun {
                            underline: Some(gpui::UnderlineStyle {
                                color: Some(style.color),
                                thickness: px(1.0),
                                wavy: false,
                            }),
                            ..run(marked)
                        },
                        run(end - start - head - marked),
                    ]
                }
                _ => vec![run(end - start)],
            };
            bidi::shape_in_paragraph(
                system,
                text[start..end].to_owned().into(),
                font_size,
                &runs,
                rtl,
            )
        };
        let rows = if field.multiline {
            let mut start = 0;
            text.split('\n')
                .flat_map(|line| {
                    let end = start + line.trim_end_matches('\r').len();
                    let parts =
                        Editor::split_rows(&shape(start, end), bounds.size.width, |a, b| {
                            shape(start + a, start + b).width()
                        });
                    let line_start = start;
                    start += line.len() + 1;
                    parts
                        .into_iter()
                        .map(move |(a, b)| (line_start + a, line_start + b))
                })
                .collect()
        } else if field.visible_rows > 1 {
            Editor::split_rows(&shape(0, text.len()), bounds.size.width, |start, end| {
                shape(start, end).width()
            })
        } else {
            vec![(0, text.len())]
        };
        let byte = field.cursor;
        let selection = field.selection();
        let active = rows
            .partition_point(|(start, _)| *start <= byte)
            .saturating_sub(1);
        let first = active.saturating_sub(field.visible_rows - 1);
        rows.into_iter()
            .enumerate()
            .skip(first)
            .take(field.visible_rows)
            .map(|(index, (start, end))| {
                let shaped = shape(start, end);
                let paint = bidi::shaped_visual_pieces_in_paragraph(&shaped, Some(rtl));
                let cursor_x = (index == active)
                    .then(|| bidi::caret_x(&paint.vrow, byte.clamp(start, end) - start));
                let gap = bounds.size.width - paint.vrow.width;
                let mut offset = if rtl { gap.max(px(0.0)) } else { px(0.0) };
                if field.visible_rows == 1
                    && gap < px(0.0)
                    && let Some(x) = cursor_x
                {
                    let right = (bounds.size.width - px(2.0)).max(px(0.0));
                    let left_limit = right - paint.vrow.width;
                    let initial = if rtl { left_limit } else { px(0.0) };
                    let previous = field.geometry.first().map_or(initial, |row| row.offset);
                    offset = previous.clamp(left_limit, px(0.0)).min(right - x).max(-x);
                }
                let selection_start = selection.start.clamp(start, end) - start;
                let selection_end = selection.end.clamp(start, end) - start;
                FieldPaint {
                    cursor_x,
                    selection: bidi::selection_quads(&paint.vrow, selection_start, selection_end),
                    geometry: FieldGeometry {
                        bounds: Bounds::new(
                            point(
                                bounds.left(),
                                bounds.top() + line_height * (index - first) as f32,
                            ),
                            size(bounds.size.width, line_height),
                        ),
                        visual: paint.vrow,
                        start,
                        offset,
                    },
                    pieces: paint.pieces,
                    raw: paint.raw,
                }
            })
            .collect()
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.field.read(cx).focus.clone();
        let focused = focus.is_focused(window);
        let line_height = window.line_height();
        let colors = Palette::for_window(window);
        self.field.update(cx, |field, _| {
            field.geometry = prepaint.iter().map(|row| row.geometry.clone()).collect();
        });
        for paint in prepaint.drain(..) {
            let geometry = &paint.geometry;
            let x = geometry.origin_x();
            let y = geometry.bounds.top();
            window.with_content_mask(
                Some(ContentMask {
                    bounds: geometry.bounds,
                }),
                |window| {
                    if focused {
                        for &(left, right) in &paint.selection {
                            window.paint_quad(fill(
                                Bounds::new(point(x + left, y), size(right - left, line_height)),
                                colors.selection,
                            ));
                        }
                    }
                    let pieces = geometry
                        .visual
                        .pieces
                        .iter()
                        .zip(paint.pieces.iter())
                        .map(|(piece, shaped)| (piece.x, shaped));
                    let whole = paint.raw.iter().map(|line| (px(0.0), line));
                    for (offset, shaped) in whole.chain(pieces) {
                        let _ = shaped.paint(
                            point(x + offset, y),
                            line_height,
                            gpui::TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                    if focused
                        && let Some(cursor_x) = paint.cursor_x
                        && paint.selection.is_empty()
                    {
                        let left = geometry.bounds.left();
                        let right = (geometry.bounds.right() - px(2.0)).max(left);
                        let caret = (x + cursor_x).clamp(left, right);
                        window.paint_quad(fill(
                            Bounds::new(
                                point(caret, y + px(2.0)),
                                size(px(2.0), line_height - px(4.0)),
                            ),
                            colors.on_surface,
                        ));
                    }
                },
            );
            if focused && paint.cursor_x.is_some() {
                window.handle_input(
                    &focus,
                    ElementInputHandler::new(geometry.bounds, self.field.clone()),
                    cx,
                );
            }
        }
    }
}
