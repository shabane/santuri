use std::ops::Range;

use gpui::{
    Context, Div, Entity, Focusable, KeyDownEvent, Role, Stateful, Window, div, prelude::*, px,
};

use super::{Editor, Field, OpKind};
use crate::theme::r#type::TextTokens;
use crate::theme::{color::Palette, pt, radius};
use crate::ui::{markdown, text_field::TextField};
use crate::{FindInPost, ReplaceInPost};

#[derive(Clone)]
struct Hit {
    line: Option<usize>,
    source: Range<usize>,
    safe: bool,
}

pub(super) struct FindBar {
    query: Entity<TextField>,
    replacement: Entity<TextField>,
    replace_mode: bool,
    match_case: bool,
    active: usize,
    notice: Option<String>,
}

fn literal_matches(text: &str, query: &str, match_case: bool) -> Vec<Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    if match_case {
        return text
            .match_indices(query)
            .map(|(start, hit)| start..start + hit.len())
            .collect();
    }
    let mut folded = String::new();
    let mut boundaries = Vec::new();
    for (byte, ch) in text.char_indices() {
        boundaries.push((folded.len(), byte));
        folded.extend(ch.to_lowercase());
    }
    boundaries.push((folded.len(), text.len()));
    let query: String = query.chars().flat_map(char::to_lowercase).collect();
    folded
        .match_indices(&query)
        .filter_map(|(start, value)| {
            let start = boundaries
                .binary_search_by_key(&start, |pair| pair.0)
                .ok()?;
            let end = boundaries
                .binary_search_by_key(&(boundaries[start].0 + value.len()), |pair| pair.0)
                .ok()?;
            Some(boundaries[start].1..boundaries[end].1)
        })
        .collect()
}

impl Editor {
    pub(super) fn find_action(
        &mut self,
        _: &FindInPost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_find(false, window, cx);
    }

    pub(super) fn replace_action(
        &mut self,
        _: &ReplaceInPost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_find(true, window, cx);
    }

    fn show_find(&mut self, replace_mode: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.path.is_none() {
            return;
        }
        if let Some(find) = &mut self.find_bar {
            find.replace_mode = replace_mode;
            window.focus(&find.query.focus_handle(cx), cx);
            cx.notify();
            return;
        }
        let editor = cx.weak_entity();
        let query = cx.new(|cx| {
            let mut field = TextField::new("post-search-query", false, cx);
            field.set_placeholder("Find in this post");
            field.set_on_edit(Box::new(move |_, _, cx| {
                let _ = editor.update(cx, |editor, cx| {
                    if let Some(bar) = &mut editor.find_bar {
                        bar.active = 0;
                        bar.notice = None;
                    }
                    editor.select_find_hit(0, cx);
                });
            }));
            field
        });
        let replacement = cx.new(|cx| {
            let mut field = TextField::new("post-search-replacement", false, cx);
            field.set_placeholder("Replace with");
            field
        });
        self.find_bar = Some(FindBar {
            query: query.clone(),
            replacement,
            replace_mode,
            match_case: false,
            active: 0,
            notice: None,
        });
        window.focus(&query.focus_handle(cx), cx);
        cx.notify();
    }

    fn collect_hits(&self, cx: &gpui::App) -> Vec<Hit> {
        let Some(bar) = &self.find_bar else {
            return Vec::new();
        };
        let query = bar.query.read(cx).text();
        if query.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<_> = literal_matches(&self.title, query, bar.match_case)
            .into_iter()
            .map(|source| Hit {
                line: None,
                source,
                safe: true,
            })
            .collect();
        let kinds = markdown::line_kinds(&self.lines);
        for (line, source) in self.lines.iter().enumerate() {
            let literal = self.show_markdown || kinds.get(line) != Some(&markdown::LineKind::Text);
            let display = (!literal)
                .then(|| markdown::document_line_view(source, false, line + 1 < self.lines.len()));
            let visible = display
                .as_ref()
                .map_or(source.as_str(), |view| &view.display);
            for range in literal_matches(visible, query, bar.match_case) {
                let mapped = display
                    .as_ref()
                    .map_or_else(|| range.clone(), |view| view.source_range(range.clone()));
                let safe = source.get(mapped.clone()) == visible.get(range);
                hits.push(Hit {
                    line: Some(line),
                    source: mapped,
                    safe,
                });
            }
        }
        hits
    }

    fn select_find_hit(&mut self, index: usize, cx: &mut Context<Self>) {
        let hits = self.collect_hits(cx);
        if let Some(hit) = hits.get(index) {
            let line = hit.line.unwrap_or(0);
            let source = if let Some(line) = hit.line {
                &self.lines[line]
            } else {
                &self.title
            };
            let start = source[..hit.source.start].chars().count();
            let end = source[..hit.source.end].chars().count();
            self.field = if hit.line.is_some() {
                Field::Body
            } else {
                Field::Title
            };
            self.anchor = Some((line, start));
            self.set_position((line, end));
            self.caret_affinity = None;
            self.reveal_caret();
        } else {
            self.anchor = None;
        }
        if let Some(bar) = &mut self.find_bar {
            bar.active = index.min(hits.len().saturating_sub(1));
        }
        cx.notify();
    }

    fn move_find(&mut self, previous: bool, cx: &mut Context<Self>) {
        let count = self.collect_hits(cx).len();
        if count == 0 {
            return;
        }
        let current = self
            .find_bar
            .as_ref()
            .map_or(0, |bar| bar.active.min(count - 1));
        let next = if previous {
            (current + count - 1) % count
        } else {
            (current + 1) % count
        };
        self.select_find_hit(next, cx);
    }

    fn apply_find_replace(&mut self, all: bool, cx: &mut Context<Self>) {
        let Some(bar) = &self.find_bar else { return };
        let replacement = bar.replacement.read(cx).text().to_string();
        let active = bar.active;
        let hits = self.collect_hits(cx);
        let selected = if all {
            hits.as_slice()
        } else {
            hits.get(active..=active).unwrap_or_default()
        };
        let skipped = selected.iter().filter(|hit| !hit.safe).count();
        let changed = selected.len() - skipped;
        if changed != 0 {
            self.checkpoint(OpKind::Structural);
            for hit in selected.iter().rev().filter(|hit| hit.safe) {
                let text = if let Some(line) = hit.line {
                    &mut self.lines[line]
                } else {
                    &mut self.title
                };
                text.replace_range(hit.source.clone(), &replacement);
            }
            self.anchor = None;
            self.title_cursor = self.title.chars().count();
            self.cursor.1 = self.cursor.1.min(self.lines[self.cursor.0].chars().count());
            self.after_edit(cx);
        }
        if let Some(bar) = &mut self.find_bar {
            bar.notice = if skipped != 0 {
                Some(format!(
                    "{skipped} match(es) span Markdown syntax. Edit in source mode."
                ))
            } else if all {
                Some(format!("Replaced {changed} match(es)."))
            } else {
                None
            };
        }
        if changed != 0 {
            self.select_find_hit(active, cx);
        }
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_bar = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn find_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => self.close_find(window, cx),
            "enter" => self.move_find(event.keystroke.modifiers.shift, cx),
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(super) fn render_find(
        &self,
        cx: &mut Context<Self>,
        colors: Palette,
    ) -> Option<Stateful<Div>> {
        let find = self.find_bar.as_ref()?;
        let count = self.collect_hits(cx).len();
        let index = if count == 0 {
            0
        } else {
            find.active.min(count - 1) + 1
        };
        let button = |id, label| {
            div()
                .id(id)
                .role(Role::Button)
                .cursor_pointer()
                .label_sm()
                .px(px(pt::XS))
                .py(px(pt::XS))
                .rounded(px(radius::DEFAULT))
                .hover(|style| style.bg(colors.container_high))
                .child(label)
        };
        let mut bar = div()
            .id("post-find-bar")
            .on_key_down(cx.listener(Self::find_key))
            .flex()
            .flex_col()
            .gap(px(pt::XS))
            .p(px(pt::SM))
            .bg(colors.drawer)
            .rounded(px(radius::DEFAULT))
            .border_1()
            .border_color(colors.outline_variant)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(pt::XS))
                    .child(div().flex_1().min_w_0().child(find.query.clone()))
                    .child(div().label_sm().child(format!("{index} / {count}")))
                    .child(
                        button("find-previous", "↑")
                            .aria_label("Previous result")
                            .on_click(cx.listener(|ed, _, _, cx| ed.move_find(true, cx))),
                    )
                    .child(
                        button("find-next", "↓")
                            .aria_label("Next result")
                            .on_click(cx.listener(|ed, _, _, cx| ed.move_find(false, cx))),
                    )
                    .child(
                        button("find-match-case", "Aa")
                            .aria_label("Match case")
                            .when(find.match_case, |button| button.bg(colors.container_high))
                            .on_click(cx.listener(|ed, _, _, cx| {
                                if let Some(find) = &mut ed.find_bar {
                                    find.match_case = !find.match_case;
                                }
                                ed.select_find_hit(0, cx);
                            })),
                    )
                    .child(
                        button("find-close", "×")
                            .aria_label("Close find")
                            .on_click(cx.listener(|ed, _, window, cx| ed.close_find(window, cx))),
                    ),
            );
        if find.replace_mode {
            bar = bar.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(pt::XS))
                    .child(div().flex_1().min_w_0().child(find.replacement.clone()))
                    .child(
                        button("find-replace", "Replace")
                            .on_click(cx.listener(|ed, _, _, cx| ed.apply_find_replace(false, cx))),
                    )
                    .child(
                        button("find-replace-all", "Replace All")
                            .on_click(cx.listener(|ed, _, _, cx| ed.apply_find_replace(true, cx))),
                    ),
            );
        }
        Some(
            bar.children(
                find.notice
                    .clone()
                    .map(|notice| div().label_sm().child(notice)),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_fold_keeps_original_byte_ranges() {
        let source = "رفتم Rust و rust؛ İ";
        let ranges = literal_matches(source, "rust", false);
        assert_eq!(
            ranges
                .iter()
                .map(|range| &source[range.clone()])
                .collect::<Vec<_>>(),
            ["Rust", "rust"]
        );
        assert!(literal_matches(source, "i", false).is_empty());
    }
}
