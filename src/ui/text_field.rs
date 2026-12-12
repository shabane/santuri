//! Single-line text field used by the Phase-5 settings drawer.
//!
//! Printable characters, backspace/delete, arrows, home/end, mouse
//! click/drag positioning, plus IME composition via `EntityInputHandler`.
//! Every mutation fires an `on_edit` callback carrying the new full text;
//! the owner (drawer) writes it into front matter.

use std::ops::Range;

use gpui::{
    App, Bounds, Context, CursorStyle, Div, Element, ElementId, Entity, EntityInputHandler,
    ElementInputHandler, FocusHandle, Focusable, GlobalElementId, IntoElement, KeyDownEvent,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    ShapedLine, Stateful, Style, TextRun, UTF16Selection, Window, div, fill, point,
    prelude::*, px, relative, size,
};

use super::bidi;
use super::editor::{byte_to_utf16, split_at, utf16_len, utf16_to_byte};
use crate::theme::{color, pt, r#type, radius};

/// `Fn(&str, &mut Window, &mut App)` — owner sync, e.g. into front matter.
pub type EditCallback = Box<dyn Fn(&str, &mut Window, &mut App)>;

pub struct TextField {
    id: &'static str,
    focus: FocusHandle,
    text: String,
    cursor: usize,
    placeholder: String,
    on_edit: Option<EditCallback>,
    marked: Option<Range<usize>>,
    geom: Option<(Bounds<Pixels>, bidi::VisualRow)>,
    dragging: bool,
}

impl TextField {
    pub fn new(id: &'static str, cx: &mut Context<Self>) -> Self {
        Self {
            id,
            focus: cx.focus_handle(),
            text: String::new(),
            cursor: 0,
            placeholder: String::new(),
            on_edit: None,
            marked: None,
            geom: None,
            dragging: false,
        }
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
            self.text = text.to_string();
            self.cursor = self.cursor.min(self.text.chars().count());
            self.marked = None;
        }
    }

    fn emit(&self, window: &mut Window, cx: &mut App) {
        if let Some(cb) = &self.on_edit {
            cb(&self.text, window, cx);
        }
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        self.emit(window, cx);
        cx.notify();
    }

    fn handle_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if ev.is_held {
            return;
        }
        let ks = &ev.keystroke;
        // Text itself arrives ONLY through `EntityInputHandler` (see below):
        // inserting `key_char` here too would type every character twice.
        // This handler covers clipboard paste, navigation and deletion.
        if ks.modifiers.platform || ks.modifiers.control {
            // Clipboard paste (newline-stripped, like IME text).
            if ks.key.as_str() == "v" {
                let text = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default()
                    .replace(['\r', '\n'], "");
                if !text.is_empty() {
                    let (pre, post) = split_at(&self.text, self.cursor);
                    self.text = format!("{pre}{text}{post}");
                    self.cursor += text.chars().count();
                    self.edit(window, cx);
                }
            }
            return;
        }
        if ks.modifiers.alt {
            return;
        }
        match ks.key.as_str() {
            "backspace" => {
                if self.cursor > 0 {
                    let (pre, post) = split_at(&self.text, self.cursor);
                    let mut chars: Vec<char> = pre.chars().collect();
                    chars.pop();
                    self.text = format!("{}{}", chars.into_iter().collect::<String>(), post);
                    self.cursor -= 1;
                    self.edit(window, cx);
                }
            }
            "delete" => {
                let (pre, post) = split_at(&self.text, self.cursor);
                let mut chars = post.chars();
                if chars.next().is_some() {
                    self.text = format!("{pre}{}", chars.collect::<String>());
                    self.edit(window, cx);
                }
            }
            // Mirrored on RTL text so the caret follows visual direction.
            "left" => {
                if super::editor::is_rtl_line(&self.text) {
                    self.cursor = (self.cursor + 1).min(self.text.chars().count());
                } else {
                    self.cursor = self.cursor.saturating_sub(1);
                }
                self.marked = None;
                cx.notify();
            }
            "right" => {
                if super::editor::is_rtl_line(&self.text) {
                    self.cursor = self.cursor.saturating_sub(1);
                } else {
                    self.cursor = (self.cursor + 1).min(self.text.chars().count());
                }
                self.marked = None;
                cx.notify();
            }
            // Home/End are logical (line start/end); visual side follows
            // automatically from RTL alignment. Only ←/→ mirror.
            "home" => {
                self.cursor = 0;
                self.marked = None;
                cx.notify();
            }
            "end" => {
                self.cursor = self.text.chars().count();
                self.marked = None;
                cx.notify();
            }
            // Intentionally no catch-all: unhandled keys (incl. printable
            // characters) are left for the input method.
            _ => {}
        }
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.dragging = true;
        self.move_to(ev.position.x, cx);
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.dragging {
            self.move_to(ev.position.x, cx);
        }
    }

    fn mouse_up(&mut self, _ev: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.dragging {
            self.dragging = false;
            cx.notify();
        }
    }

    fn move_to(&mut self, x_win: Pixels, cx: &mut Context<Self>) {
        if let Some((bounds, vrow)) = &self.geom {
            let over = bounds.size.width - vrow.width;
            let rtl = super::editor::is_rtl_line(&self.text);
            let dx = if rtl && over > px(0.0) {
                over
            } else {
                px(0.0)
            };
            let local = (x_win - bounds.left() - dx).max(px(0.0));
            let byte = bidi::byte_for_x(vrow, local, false).min(self.text.len());
            self.cursor = self.text[..byte].chars().count();
            self.marked = None;
            cx.notify();
        }
    }

    /// Rendered by the owner as a child entity (has its own focus + keys).
    fn render_inner(&self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let focused = self.focus.is_focused(window);
        div()
            .id(self.id)
            .w_full()
            .rounded(px(radius::DEFAULT))
            .bg(color::surface())
            .border_1()
            .border_color(if focused {
                color::primary()
            } else {
                color::outline_variant()
            })
            .px(px(pt::MD))
            .py(px(pt::SM))
            .cursor(CursorStyle::IBeam)
            .key_context("DrawerField")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::handle_key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .child(FieldRow {
                field: cx.entity(),
            })
    }
}

impl Focusable for TextField {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.text.is_empty() && !self.focus.is_focused(window) {
            // Placeholder without a custom element (no interaction needed).
            return div()
                .id(self.id)
                .w_full()
                .rounded(px(radius::DEFAULT))
                .bg(color::surface())
                .border_1()
                .border_color(color::outline_variant())
                .px(px(pt::MD))
                .py(px(pt::SM))
                .key_context("DrawerField")
                .track_focus(&self.focus)
                .on_key_down(cx.listener(Self::handle_key))
                .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                .text_size(px(r#type::MONO_SIZE))
                .text_color(color::placeholder())
                .child(self.placeholder.clone());
        }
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
        let (s, e) = (
            range_utf16.start.min(len),
            range_utf16.end.min(len),
        );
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
        // Cursor-only model (no selection): report the caret.
        let b = super::editor::split_at(&self.text, self.cursor).0.len();
        let u = byte_to_utf16(&self.text, b);
        Some(UTF16Selection {
            range: u..u,
            reversed: false,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = utf16_len(&self.text);
        let e = range_utf16.end.min(len);
        let b = utf16_to_byte(&self.text, e);
        self.cursor = self.text[..b].chars().count();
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
            byte_to_utf16(&self.text, r.start.min(len))
                ..byte_to_utf16(&self.text, r.end.min(len))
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
        let len = utf16_len(&self.text);
        let (sb, eb) = match range_utf16 {
            Some(r) => (
                utf16_to_byte(&self.text, r.start.min(len)),
                utf16_to_byte(&self.text, r.end.min(len)),
            ),
            None => self
                .marked
                .clone()
                .map(|r| (r.start, r.end))
                .unwrap_or_else(|| {
                    let b = super::editor::split_at(&self.text, self.cursor).0.len();
                    (b, b)
                }),
        };
        // IME text is single-line: strip newlines like typed text does.
        let new_text: String = new_text.chars().filter(|c| *c != '\n').collect();
        self.text = format!("{}{}{}", &self.text[..sb], new_text, &self.text[eb..]);
        self.cursor = self.text[..sb + new_text.len()].chars().count();
        self.marked = None;
        self.emit(window, cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = utf16_len(&self.text);
        let (sb, eb) = match range_utf16 {
            Some(r) => (
                utf16_to_byte(&self.text, r.start.min(len)),
                utf16_to_byte(&self.text, r.end.min(len)),
            ),
            None => self
                .marked
                .clone()
                .map(|r| (r.start, r.end))
                .unwrap_or_else(|| {
                    let b = super::editor::split_at(&self.text, self.cursor).0.len();
                    (b, b)
                }),
        };
        let new_text: String = new_text.chars().filter(|c| *c != '\n').collect();
        self.text = format!("{}{}{}", &self.text[..sb], new_text, &self.text[eb..]);
        if !new_text.is_empty() {
            self.marked = Some(sb..sb + new_text.len());
        } else {
            self.marked = None;
        }
        let inserted_u16 = new_text.encode_utf16().count();
        let base = byte_to_utf16(&self.text, sb);
        let new_len = utf16_len(&self.text);
        let sel = new_selected_range_utf16
            .map(|r| r.start)
            .unwrap_or(base + inserted_u16)
            .min(new_len);
        let sc_b = utf16_to_byte(&self.text, sel);
        self.cursor = self.text[..sc_b].chars().count();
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
        _point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

// ---------- custom row element (paint + hit-test geometry) ----------

struct FieldRow {
    field: Entity<TextField>,
}

struct FieldPaint {
    vrow: bidi::VisualRow,
    pieces: Vec<ShapedLine>,
    /// Whole line to paint unmodified when the engine already produced
    /// visual (RTL) positions.
    raw: Option<ShapedLine>,
    cursor_x: Option<Pixels>,
    rtl: bool,
}

impl Element for FieldRow {
    type RequestLayoutState = ();
    type PrepaintState = Option<FieldPaint>;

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
        style.size.height = window.line_height().into();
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
        let field = self.field.read(cx);
        let style = window.text_style();
        // Field text and placeholder both render at MONO_SIZE (13px):
        // keep the shaped size identical so the caret never drifts.
        let font_size = px(r#type::MONO_SIZE);
        let base_run = TextRun {
            len: field.text.len(),
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        // Underline the marked (composing) range, like the input example.
        // Three runs so the tail after the mark still renders.
        let marked = field.marked.clone().filter(|r| r.start < field.text.len());
        let runs = match marked {
            Some(m) => {
                let m_end = m.end.min(field.text.len());
                [
                    TextRun {
                        len: m.start,
                        ..base_run.clone()
                    },
                    TextRun {
                        len: m_end.saturating_sub(m.start),
                        underline: Some(gpui::UnderlineStyle {
                            color: Some(style.color),
                            thickness: px(1.0),
                            wavy: false,
                        }),
                        ..base_run.clone()
                    },
                    TextRun {
                        len: field.text.len().saturating_sub(m_end),
                        ..base_run.clone()
                    },
                ]
                .into_iter()
                .filter(|r| r.len > 0)
                .collect::<Vec<_>>()
            }
            None => vec![base_run],
        };
        let shaped = window.text_system().shape_line(
            field.text.clone().into(),
            font_size,
            &runs,
            None,
        );
        let vp = bidi::shaped_visual_pieces(&shaped);
        let cursor_x = Some(bidi::caret_x(
            &vp.vrow,
            super::editor::split_at(&field.text, field.cursor).0.len(),
        ));
        let rtl = super::editor::is_rtl_line(&field.text);
        Some(FieldPaint {
            vrow: vp.vrow,
            pieces: vp.pieces,
            raw: vp.raw,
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
        let field = self.field.read(cx);
        let focused = field.focus.is_focused(window);
        let show_cursor = paint.cursor_x.is_some() && focused;
        self.field.update(cx, |f, _| {
            f.geom = Some((bounds, paint.vrow.clone()));
        });
        // RTL fields hug the right edge, mirroring the editor rows.
        let over = bounds.size.width - paint.vrow.width;
        let dx = if paint.rtl && over > px(0.0) {
            over
        } else {
            px(0.0)
        };
        if let Some(raw) = paint.raw.take() {
            raw.paint(
                point(bounds.left() + dx, bounds.top()),
                window.line_height(),
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            )
            .unwrap_or(());
        } else {
            for (vp, sp) in paint.vrow.pieces.iter().zip(paint.pieces.iter()) {
                sp.paint(
                    point(bounds.left() + dx + vp.x, bounds.top()),
                    window.line_height(),
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .unwrap_or(());
            }
        }
        if let (Some(x), true) = (paint.cursor_x, show_cursor) {
            window.paint_quad(fill(
                Bounds::new(
                    point(bounds.left() + dx + x, bounds.top() + px(2.0)),
                    size(px(2.0), bounds.bottom() - bounds.top() - px(4.0)),
                ),
                color::on_surface(),
            ));
        }
        // Single row: always the IME target while focused.
        if focused {
            let focus = self.field.read(cx).focus.clone();
            window.handle_input(
                &focus,
                ElementInputHandler::new(bounds, self.field.clone()),
                cx,
            );
        }
    }
}
