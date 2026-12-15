//! The independent Tags and Categories controls in Post Settings.

use std::collections::{BTreeMap, HashSet};

use gpui::{
    Context, Div, Entity, Focusable, IntoElement, KeyDownEvent, Role, Window, div, prelude::*, px,
};

use crate::hugo::FileEntry;
use crate::theme::{color::Palette, pt, radius, r#type::TextTokens};
use crate::ui::{editor::Editor, text_field::TextField};

const MAX_SUGGESTIONS: usize = 8;

#[derive(Clone, Copy)]
pub(super) enum Taxonomy {
    Tags,
    Categories,
}

impl Taxonomy {
    fn key(self) -> &'static str {
        match self {
            Self::Tags => "tags",
            Self::Categories => "categories",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Tags => "Tags",
            Self::Categories => "Categories",
        }
    }

    fn input_id(self) -> &'static str {
        match self {
            Self::Tags => "drawer-tags",
            Self::Categories => "drawer-categories",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Term {
    key: String,
    spelling: String,
}

fn match_key(term: &str) -> String {
    term.trim().to_lowercase()
}

pub(super) fn project_terms(files: &[FileEntry]) -> (Vec<Term>, Vec<Term>) {
    fn collect(target: &mut BTreeMap<String, String>, terms: &[String]) {
        for term in terms {
            let key = match_key(term);
            if !key.is_empty() {
                target.entry(key).or_insert_with(|| term.clone());
            }
        }
    }

    fn to_terms(terms: BTreeMap<String, String>) -> Vec<Term> {
        terms
            .into_iter()
            .map(|(key, spelling)| Term { key, spelling })
            .collect()
    }

    let mut tags = BTreeMap::new();
    let mut categories = BTreeMap::new();
    for file in files {
        let (file_tags, file_categories) = file.taxonomy_terms();
        collect(&mut tags, file_tags.as_ref());
        collect(&mut categories, file_categories.as_ref());
    }
    (to_terms(tags), to_terms(categories))
}

#[derive(Debug, PartialEq, Eq)]
struct Choice<'a> {
    spelling: &'a str,
    new: bool,
}

fn choices<'a>(terms: &'a [Term], query: &'a str, selected: &[String]) -> Vec<Choice<'a>> {
    let key = match_key(query);
    if key.is_empty() {
        return Vec::new();
    }
    let selected: HashSet<_> = selected.iter().map(|term| match_key(term)).collect();
    let matching = |term: &&Term| !selected.contains(&term.key) && term.key.contains(&key);
    let mut choices: Vec<_> = terms
        .iter()
        .filter(matching)
        .filter(|term| term.key.starts_with(&key))
        .chain(
            terms
                .iter()
                .filter(matching)
                .filter(|term| !term.key.starts_with(&key)),
        )
        .take(MAX_SUGGESTIONS)
        .map(|term| Choice {
            spelling: &term.spelling,
            new: false,
        })
        .collect();
    if !selected.contains(&key) && !terms.iter().any(|term| term.key == key) {
        choices.push(Choice {
            spelling: query.trim(),
            new: true,
        });
    }
    choices
}

pub(super) struct TaxonomyField {
    kind: Taxonomy,
    editor: Entity<Editor>,
    input: Entity<TextField>,
    document: u64,
    terms: Vec<Term>,
    highlight: Option<usize>,
    error: Option<String>,
}

impl TaxonomyField {
    pub(super) fn new(kind: Taxonomy, editor: Entity<Editor>, cx: &mut Context<Self>) -> Self {
        let this = cx.weak_entity();
        let input = cx.new(|cx| {
            let mut field = TextField::new(kind.input_id(), false, cx);
            let placeholder = match kind {
                Taxonomy::Tags => "Find or add a tag",
                Taxonomy::Categories => "Find or add a category",
            };
            field.set_placeholder(placeholder);
            field.show_tag_icon();
            field.set_on_edit(Box::new(move |_, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.highlight = None;
                    cx.notify();
                });
            }));
            field
        });
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        Self {
            kind,
            editor,
            input,
            document: 0,
            terms: Vec::new(),
            highlight: None,
            error: None,
        }
    }

    pub(super) fn set_terms(&mut self, terms: Vec<Term>, cx: &mut Context<Self>) {
        if self.terms != terms {
            self.terms = terms;
            self.highlight = None;
            cx.notify();
        }
    }

    fn clear_query(&mut self, cx: &mut Context<Self>) {
        self.highlight = None;
        self.input.update(cx, |field, cx| {
            field.set_text("");
            cx.notify();
        });
        cx.notify();
    }

    fn selected(&self, cx: &Context<Self>) -> Vec<String> {
        self.editor.read(cx).fm_list(self.kind.key())
    }

    fn commit(&mut self, terms: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let result = self.editor.update(cx, |editor, cx| {
            editor.set_fm_list(self.kind.key(), &terms, cx)
        });
        self.error = result.err();
        if self.error.is_none() {
            self.clear_query(cx);
        }
        self.input.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn add(&mut self, term: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut selected = self.selected(cx);
        let key = match_key(term);
        if !key.is_empty() && !selected.iter().any(|item| match_key(item) == key) {
            selected.push(term.to_owned());
            self.commit(selected, window, cx);
        }
    }

    fn remove(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let mut selected = self.selected(cx);
        if index < selected.len() {
            selected.remove(index);
            self.commit(selected, window, cx);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.platform || modifiers.alt || modifiers.shift {
            return;
        }
        let query = self.input.read(cx).text();
        let selected = self.selected(cx);
        let choices = choices(&self.terms, query, &selected);
        match event.keystroke.key.as_str() {
            "escape" if !query.is_empty() => self.clear_query(cx),
            "up" | "down" if !choices.is_empty() => {
                let last = choices.len() - 1;
                self.highlight = Some(if event.keystroke.key == "up" {
                    self.highlight
                        .map_or(last, |active| active.saturating_sub(1))
                } else {
                    self.highlight.map_or(0, |active| (active + 1).min(last))
                });
                cx.notify();
            }
            "enter" if !choices.is_empty() => {
                let choice = self.highlight.unwrap_or(0).min(choices.len() - 1);
                let term = choices[choice].spelling.to_owned();
                self.add(&term, window, cx);
            }
            "backspace" | "delete" if query.is_empty() && !selected.is_empty() => {
                self.remove(selected.len() - 1, window, cx);
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    fn chips(&self, terms: Vec<String>, colors: Palette, cx: &mut Context<Self>) -> Div {
        let mut chips = div().flex().flex_wrap().gap(px(pt::XS));
        for (index, term) in terms.into_iter().enumerate() {
            let key = self.kind.key();
            chips = chips.child(
                div()
                    .id(("selected-term", index))
                    .debug_selector(move || format!("remove-{key}-{index}").into())
                    .role(Role::Button)
                    .aria_label(format!("Remove {term}"))
                    .flex()
                    .items_center()
                    .gap(px(pt::XS))
                    .rounded(px(radius::FULL))
                    .bg(colors.container)
                    .hover(|style| style.bg(colors.container_high))
                    .px(px(pt::SM))
                    .py(px(4.0))
                    .label_sm()
                    .text_color(colors.on_surface)
                    .cursor_pointer()
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.remove(index, window, cx)),
                    )
                    .child(term)
                    .child("×"),
            );
        }
        chips
    }

    fn suggestions(
        &self,
        choices: Vec<Choice<'_>>,
        colors: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut list = div()
            .flex()
            .flex_col()
            .rounded(px(radius::DEFAULT))
            .bg(colors.surface);
        let key = self.kind.key();
        for (index, choice) in choices.into_iter().enumerate() {
            let term = choice.spelling.to_owned();
            let label = if choice.new {
                format!("Add “{term}”")
            } else {
                term.clone()
            };
            let active = Some(index) == self.highlight;
            list = list.child(
                div()
                    .id(("suggested-term", index))
                    .debug_selector(move || format!("suggest-{key}-{index}").into())
                    .role(Role::ListBoxOption)
                    .aria_selected(active)
                    .rounded(px(radius::DEFAULT))
                    .px(px(pt::SM))
                    .py(px(pt::XS))
                    .label_lg()
                    .text_color(colors.on_surface)
                    .when(active, |row| row.bg(colors.container_high))
                    .hover(|row| row.bg(colors.container_high))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| this.add(&term, window, cx)))
                    .child(label),
            );
        }
        list
    }
}

impl Render for TaxonomyField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let document = self.editor.read(cx).document_revision().document;
        if document != self.document {
            self.document = document;
            self.error = None;
            self.clear_query(cx);
        }
        let colors = Palette::for_window(window);
        let selected = self.selected(cx);
        let query = self.input.read(cx).text().to_owned();
        let choices = choices(&self.terms, &query, &selected);
        div()
            .id(self.kind.key())
            .role(Role::Group)
            .aria_label(self.kind.label())
            .flex()
            .flex_col()
            .gap(px(pt::XS))
            .capture_key_down(cx.listener(Self::key_down))
            .child(
                div()
                    .label_sm()
                    .text_color(colors.on_variant)
                    .child(self.kind.label()),
            )
            .children((!selected.is_empty()).then(|| self.chips(selected, colors, cx)))
            .child(self.input.clone())
            .children((!choices.is_empty()).then(|| self.suggestions(choices, colors, cx)))
            .children(self.error.as_ref().map(|message| {
                div()
                    .id("taxonomy-error")
                    .role(Role::Alert)
                    .label_sm()
                    .child(message.clone())
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    use crate::hugo::{
        OpenDoc,
        project::{ContentRoot, scan_content_root},
    };

    #[test]
    fn taxonomy_scan_keeps_fields_separate_and_refreshes_removed_draft_terms() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("a.md");
        let draft = dir.path().join("b.md");
        fs::write(
            &first,
            "---\ntags: [Hugo, فارسی]\ncategories: [Writing]\n---\n",
        )
        .unwrap();
        fs::write(
            &draft,
            "+++\ntags = ['hugo', 'Draft-only']\ncategories = ['Hugo']\ndraft = true\n+++\n",
        )
        .unwrap();
        let root = ContentRoot {
            path: dir.path().into(),
            languages: vec![],
            language_labels: vec![],
        };
        let (files, _) = scan_content_root(&root);
        let (tags, categories) = project_terms(&files);
        let spellings = |terms: Vec<Term>| {
            terms
                .into_iter()
                .map(|term| term.spelling)
                .collect::<Vec<_>>()
        };
        assert_eq!(spellings(tags), ["Draft-only", "Hugo", "فارسی"]);
        assert_eq!(spellings(categories), ["Hugo", "Writing"]);
        fs::remove_file(draft).unwrap();
        let (files, _) = scan_content_root(&root);
        let (tags, categories) = project_terms(&files);
        assert_eq!(spellings(tags), ["Hugo", "فارسی"]);
        assert_eq!(spellings(categories), ["Writing"]);
    }

    #[gpui::test]
    async fn taxonomy_query_reuses_spelling_and_edits_only_on_explicit_actions(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("post.md");
        let original = "---\ncategories: [Notes] # keep\nother: 'theme'\n---\nBody";
        fs::write(&path, original).unwrap();
        let doc = OpenDoc::load(&path).unwrap();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(cx);
            editor.open(doc, cx);
            editor
        });
        let field = cx.new(|cx| {
            let mut field = TaxonomyField::new(Taxonomy::Tags, editor.clone(), cx);
            field.set_terms(
                ["Hugo", "فارسی"]
                    .into_iter()
                    .map(|spelling| Term {
                        key: match_key(spelling),
                        spelling: spelling.into(),
                    })
                    .collect(),
                cx,
            );
            field
        });
        let shown = field.clone();
        let window = cx
            .update(|cx| cx.open_window(gpui::WindowOptions::default(), move |_, _| shown))
            .await
            .unwrap();
        let mut view = VisualTestContext::from_window(window.into(), cx);
        view.run_until_parked();
        view.update(|window, cx| {
            field
                .read(cx)
                .input
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx)
        });
        view.run_until_parked();

        view.simulate_input("hu");
        assert!(!editor.read_with(&view, |editor, _| editor.is_dirty()));
        view.simulate_keystrokes("escape");
        assert!(field.read_with(&view, |field, cx| field.input.read(cx).text().is_empty()));
        assert!(!editor.read_with(&view, |editor, _| editor.is_dirty()));

        view.simulate_input("HUGO");
        view.simulate_keystrokes("down enter");
        assert_eq!(
            editor.read_with(&view, |editor, _| editor.fm_list("tags")),
            ["Hugo"]
        );
        view.simulate_input("فار");
        view.run_until_parked();
        let suggestion = view.debug_bounds("suggest-tags-0").unwrap();
        view.simulate_click(suggestion.center(), Modifiers::none());
        assert_eq!(
            editor.read_with(&view, |editor, _| editor.fm_list("tags")),
            ["Hugo", "فارسی"]
        );

        view.simulate_input("New, original term");
        view.simulate_keystrokes("enter");
        assert_eq!(
            editor.read_with(&view, |editor, _| editor.fm_list("tags")),
            ["Hugo", "فارسی", "New, original term"]
        );
        view.simulate_keystrokes("backspace");
        assert_eq!(
            editor.read_with(&view, |editor, _| editor.fm_list("tags")),
            ["Hugo", "فارسی"]
        );
        view.update(|_, cx| editor.update(cx, Editor::save_now).unwrap());
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("categories: [Notes] # keep\nother: 'theme'\n"));
        assert!(saved.contains("tags: [\"Hugo\",\"فارسی\"]"));
    }
}
