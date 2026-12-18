use std::{cell::RefCell, collections::BTreeMap, ops::Range, rc::Rc};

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
    display: Option<Range<usize>>,
    safe: bool,
}

pub(super) struct FindBar {
    query: Entity<TextField>,
    query_value: String,
    replacement: Entity<TextField>,
    replace_mode: bool,
    match_case: bool,
    active: usize,
    notice: Option<String>,
    cache: RefCell<Option<FindCache>>,
}

struct FindCache {
    revision: u64,
    query: String,
    match_case: bool,
    hits: Rc<Vec<Hit>>,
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

fn replace_visible_at(line: &str, hit: &Hit, replacement: &str, has_next: bool) -> Option<String> {
    let update = |value: &str| {
        let mut candidate = line.to_owned();
        candidate.replace_range(hit.source.clone(), value);
        candidate
    };
    let Some(display) = &hit.display else {
        return Some(update(replacement));
    };
    let original = markdown::document_line_view(line, false, has_next);
    let mut expected = original.display;
    expected.get(display.clone())?;
    expected.replace_range(display.clone(), replacement);
    let renders_as_expected = |candidate: &str| {
        let view = markdown::document_line_view(candidate, false, has_next);
        view.block == original.block && view.display == expected
    };
    let candidate = update(replacement);
    if renders_as_expected(&candidate) {
        return Some(candidate);
    }
    let mut escaped = String::new();
    for ch in replacement.chars() {
        if ch.is_ascii_punctuation() {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    let candidate = update(&escaped);
    renders_as_expected(&candidate).then_some(candidate)
}

impl Editor {
    pub(crate) fn select_project_match(
        &mut self,
        line: usize,
        query: &str,
        cx: &mut Context<Self>,
    ) {
        let closest = self.lines.iter().enumerate()
            .filter_map(|(index, text)| {
                literal_matches(text, query, false).into_iter().next()
                    .map(|range| (index, range))
            })
            .min_by_key(|(index, _)| index.abs_diff(line));
        self.field = Field::Body;
        self.caret_affinity = None;
        if let Some((line, range)) = closest {
            let text = &self.lines[line];
            let start = text[..range.start].chars().count();
            let end = text[..range.end].chars().count();
            self.anchor = Some((line, start));
            self.set_position((line, end));
        } else {
            self.anchor = None;
            self.set_position((line.min(self.lines.len().saturating_sub(1)), 0));
        }
        self.reveal_after_layout = true;
        cx.notify();
    }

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

    pub(crate) fn show_find(
        &mut self,
        replace_mode: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.path.is_none() {
            return;
        }
        self.focus_needed = false;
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
            field.set_on_edit(Box::new(move |text, _, cx| {
                let _ = editor.update(cx, |editor, cx| {
                    if let Some(bar) = &mut editor.find_bar {
                        bar.query_value = text.to_owned();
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
            query_value: String::new(),
            replacement,
            replace_mode,
            match_case: false,
            active: 0,
            notice: None,
            cache: RefCell::new(None),
        });
        window.focus(&query.focus_handle(cx), cx);
        cx.notify();
    }

    fn collect_hits(&self) -> Rc<Vec<Hit>> {
        let Some(bar) = &self.find_bar else {
            return Rc::new(Vec::new());
        };
        let query = bar.query_value.as_str();
        if query.is_empty() {
            return Rc::new(Vec::new());
        }
        if let Some(cache) = bar.cache.borrow().as_ref()
            && cache.revision == self.content_rev
            && cache.query == query
            && cache.match_case == bar.match_case
        {
            return Rc::clone(&cache.hits);
        }
        let mut hits: Vec<_> = literal_matches(&self.title, query, bar.match_case)
            .into_iter()
            .map(|source| Hit {
                line: None,
                source,
                display: None,
                safe: true,
            })
            .collect();
        let kinds = markdown::line_kinds(&self.lines);
        for (line, source) in self.lines.iter().enumerate() {
            let literal = self.show_markdown || kinds.get(line) != Some(&markdown::LineKind::Text);
            let display = (!literal).then(|| {
                markdown::document_line_view(
                    source,
                    false,
                    self.hard_break_can_continue(line, &kinds),
                )
            });
            let visible = display
                .as_ref()
                .map_or(source.as_str(), |view| &view.display);
            for range in literal_matches(visible, query, bar.match_case) {
                let mapped = display
                    .as_ref()
                    .map_or_else(|| range.clone(), |view| view.source_range(range.clone()));
                let safe = source.get(mapped.clone()) == visible.get(range.clone());
                hits.push(Hit {
                    line: Some(line),
                    source: mapped,
                    display: (!literal).then_some(range),
                    safe,
                });
            }
        }
        let hits = Rc::new(hits);
        *bar.cache.borrow_mut() = Some(FindCache {
            revision: self.content_rev,
            query: query.to_string(),
            match_case: bar.match_case,
            hits: Rc::clone(&hits),
        });
        hits
    }

    fn select_find_hit(&mut self, index: usize, cx: &mut Context<Self>) {
        let hits = self.collect_hits();
        let index = index.min(hits.len().saturating_sub(1));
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
            bar.active = index;
        }
        cx.notify();
    }

    pub(super) fn restore_find_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(active) = self.find_bar.as_ref().map(|bar| bar.active) {
            self.select_find_hit(active, cx);
        }
    }

    fn move_find(&mut self, previous: bool, cx: &mut Context<Self>) {
        let count = self.collect_hits().len();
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
        let hits = self.collect_hits();
        let active = bar.active.min(hits.len().saturating_sub(1));
        let selected = if all {
            hits.as_slice()
        } else {
            hits.get(active..=active).unwrap_or_default()
        };
        let mut next_title = self.title.clone();
        for hit in selected.iter().rev().filter(|hit| hit.line.is_none()) {
            next_title.replace_range(hit.source.clone(), &replacement);
        }
        let title_allowed =
            next_title == self.title || self.fm.clone().set_str("title", &next_title).is_ok();
        let mut skipped = 0;
        let mut changed = 0;
        let mut next_lines = BTreeMap::new();
        let kinds = markdown::line_kinds(&self.lines);
        for hit in selected.iter().rev() {
            if !hit.safe || (hit.line.is_none() && !title_allowed) {
                skipped += 1;
                continue;
            }
            if let Some(line) = hit.line {
                let source = next_lines
                    .entry(line)
                    .or_insert_with(|| self.lines[line].clone());
                if source[hit.source.clone()] != replacement {
                    let continues = self.hard_break_can_continue(line, &kinds);
                    if let Some(updated) = replace_visible_at(source, hit, &replacement, continues) {
                        *source = updated;
                        changed += 1;
                    } else {
                        skipped += 1;
                    }
                }
            } else if self.title[hit.source.clone()] != replacement {
                changed += 1;
            }
        }
        if changed != 0 {
            self.checkpoint(OpKind::Structural);
            if title_allowed {
                self.title = next_title;
            }
            for (line, updated) in next_lines {
                self.lines[line] = updated;
            }
            self.anchor = None;
            self.title_cursor = self.title.chars().count();
            self.cursor.1 = self.cursor.1.min(self.lines[self.cursor.0].chars().count());
            self.after_edit(cx);
        }
        if let Some(bar) = &mut self.find_bar {
            bar.notice = if !title_allowed {
                Some("Edit the title in Edit Front Matter to preserve the header.".into())
            } else if skipped != 0 {
                Some(format!(
                    "{skipped} match(es) overlap Markdown syntax. Edit in source mode."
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
            "tab" => {
                let Some(find) = self.find_bar.as_ref().filter(|find| find.replace_mode) else {
                    return;
                };
                let query = find.query.focus_handle(cx);
                let replacement = find.replacement.focus_handle(cx);
                if query.is_focused(window) {
                    window.focus(&replacement, cx);
                } else {
                    window.focus(&query, cx);
                }
            }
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
        let count = self.collect_hits().len();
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
            .debug_selector(|| "post-find-bar".into())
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
                    .children((!find.replace_mode).then(|| {
                        button("find-show-replace", "Replace…")
                            .debug_selector(|| "find-show-replace".into())
                            .on_click(cx.listener(|ed, _, window, cx| {
                                ed.show_find(true, window, cx);
                                if let Some(find) = &ed.find_bar {
                                    window.focus(&find.replacement.focus_handle(cx), cx);
                                }
                            }))
                    }))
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
                            .debug_selector(|| "find-replace-all".into())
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

    #[gpui::test]
    async fn persian_find_and_replace_preserve_markup_and_undo(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let path = project.path().join("post.md");
        std::fs::write(
            &path,
            "+++\ntitle = 'سلام'\n+++\n**سلام** و [سلام](https://example.test/)\n",
        )
        .unwrap();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(crate::hugo::OpenDoc::load(&path).unwrap(), cx);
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
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-h");
        cx.simulate_input("سلام");
        cx.run_until_parked();
        editor.update(&mut cx, |editor, cx| {
            assert_eq!(editor.collect_hits().len(), 3);
            assert_eq!(editor.selected_text(), "سلام");
            let field = editor.find_bar.as_ref().unwrap().replacement.clone();
            field.update(cx, |field, _| field.set_text("درود"));
            editor.apply_find_replace(true, cx);
            assert_eq!(editor.title, "درود");
            assert_eq!(editor.lines[0], "**درود** و [درود](https://example.test/)");
            editor.undo(cx);
            assert_eq!(editor.title, "سلام");
            assert_eq!(editor.lines[0], "**سلام** و [سلام](https://example.test/)");
        });
    }

    #[test]
    fn formatted_replacement_escapes_a_bracket_in_a_link_label() {
        let hit = Hit {
            line: Some(0),
            source: 1..6,
            display: Some(0..5),
            safe: true,
        };
        let actual = replace_visible_at("[label](target)", &hit, "a]b", false);
        assert_eq!(actual.as_deref(), Some(r"[a\]b](target)"));
    }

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
