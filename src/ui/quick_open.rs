use std::borrow::Cow;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use gpui::{
    Context, Entity, Focusable, KeyDownEvent, Role, Task, Window, actions, div, prelude::*, px,
};

use crate::hugo::ContentEntryKind;
use crate::hugo::search::TextMatch;
use crate::theme::r#type::TextTokens;
use crate::theme::{color::Palette, pt, radius};
use crate::{LeaveAction, Root};

use super::{icons, source_view::SourceView, text_field::TextField};

actions!(
    santuri,
    [OpenQuickPicker, OpenContentPicker, OpenProjectSearch]
);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Posts,
    ContentTree,
    Project,
}

pub(crate) struct QuickPicker {
    scope: Scope,
    input: Entity<TextField>,
    selected: usize,
    scroll: gpui::ScrollHandle,
    project_task: Option<SearchTask>,
    project_entries: Vec<PickerEntry>,
    limited: bool,
}

struct SearchTask {
    cancelled: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for SearchTask {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

fn path_label(path: &Path) -> String {
    path.to_string_lossy().replace(MAIN_SEPARATOR, "/")
}

#[derive(Clone)]
struct PickerEntry {
    path: PathBuf,
    title: String,
    shown_path: String,
    kind: ContentEntryKind,
    text: Option<TextMatch>,
}

fn rank_field(field: &str, query: &str) -> Option<usize> {
    let field = field.to_lowercase();
    if field == query {
        Some(0)
    } else if field.starts_with(query) {
        Some(1)
    } else if field.contains(query) {
        Some(2)
    } else {
        None
    }
}

impl Root {
    fn picker_entries(&self, scope: Scope, query: &str) -> Vec<PickerEntry> {
        let Some(site) = &self.site else {
            return Vec::new();
        };
        let query = query.trim().to_lowercase();
        let path_query = query.replace(MAIN_SEPARATOR, "/");
        let rank = |title: &str, name: &str, relative: &str, shown: &str| {
            [
                rank_field(title, &query),
                rank_field(name, &query),
                rank_field(relative, &path_query),
                rank_field(shown, &path_query),
            ]
            .into_iter()
            .flatten()
            .min()
        };
        let mut entries = Vec::new();
        for file in &self.files {
            let name = file.rel.file_name().unwrap_or_default().to_string_lossy();
            let shown_path = path_label(file.path.strip_prefix(&site.root).unwrap_or(&file.rel));
            if let Some(rank) = rank(&file.title, &name, &path_label(&file.rel), &shown_path) {
                entries.push((
                    rank,
                    PickerEntry {
                        path: file.path.clone(),
                        title: file.title.clone(),
                        shown_path,
                        kind: ContentEntryKind::File,
                        text: None,
                    },
                ));
            }
        }
        if scope == Scope::ContentTree {
            for (root, folders) in site.content_roots.iter().zip(&self.folders) {
                for relative in
                    std::iter::once(Path::new("")).chain(folders.iter().map(PathBuf::as_path))
                {
                    let path = root.path.join(relative);
                    let name = path
                        .file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy();
                    let shown_path = path_label(path.strip_prefix(&site.root).unwrap_or(&path));
                    if let Some(rank) = rank(&name, &name, &path_label(relative), &shown_path) {
                        entries.push((
                            rank,
                            PickerEntry {
                                title: format!("{name}/"),
                                shown_path,
                                path,
                                kind: ContentEntryKind::Folder,
                                text: None,
                            },
                        ));
                    }
                }
            }
        }
        entries.sort_by(|(left_rank, left), (right_rank, right)| {
            (left_rank, &left.shown_path, &left.path).cmp(&(
                right_rank,
                &right.shown_path,
                &right.path,
            ))
        });
        entries.into_iter().map(|(_, entry)| entry).collect()
    }

    pub(crate) fn show_quick_picker(
        &mut self,
        _: &OpenQuickPicker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_picker(Scope::Posts, window, cx);
    }

    pub(crate) fn show_content_picker(
        &mut self,
        _: &OpenContentPicker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_picker(Scope::ContentTree, window, cx);
    }

    pub(crate) fn show_project_search(
        &mut self,
        _: &OpenProjectSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_picker(Scope::Project, window, cx);
    }

    fn open_picker(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        if self.site.is_none() {
            self.add_notice("Open a Hugo project to search its content.".into(), cx);
            return;
        }
        if let Some(picker) = self
            .quick_picker
            .as_ref()
            .filter(|picker| picker.scope == scope)
        {
            window.focus(&picker.input.focus_handle(cx), cx);
            return;
        }
        let root = cx.weak_entity();
        let input = cx.new(|cx| {
            let mut field = TextField::new("quick-open-input", false, cx);
            field.set_placeholder(match scope {
                Scope::Posts => "Find a post by title or path…",
                Scope::ContentTree => "Find files or folders by name or path…",
                Scope::Project => "Search names, paths, and text in the project…",
            });
            field.set_on_edit(Box::new(move |text, _, cx| {
                let _ = root.update(cx, |root, cx| {
                    if let Some(picker) = &mut root.quick_picker {
                        picker.selected = 0;
                        picker.scroll.scroll_to_item(0);
                    }
                    root.queue_project_search(text.trim().to_owned(), cx);
                    cx.notify();
                });
            }));
            field
        });
        window.focus(&input.focus_handle(cx), cx);
        self.quick_picker = Some(QuickPicker {
            scope,
            input,
            selected: 0,
            scroll: gpui::ScrollHandle::new(),
            project_task: None,
            project_entries: Vec::new(),
            limited: false,
        });
        cx.notify();
    }

    fn close_quick_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_picker = None;
        self.focus_active_file(window, cx);
        cx.notify();
    }

    fn queue_project_search(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(picker) = self
            .quick_picker
            .as_mut()
            .filter(|picker| picker.scope == Scope::Project)
        else {
            return;
        };
        picker.project_task = None;
        picker.project_entries.clear();
        picker.limited = false;
        let Some(site) = self.site.clone() else {
            return;
        };
        if query.is_empty() {
            return;
        }
        let snapshot = self
            .editor
            .read(cx)
            .snapshot_document()
            .and_then(|doc| doc.serialize().ok().map(|text| (doc.path, text)));
        let cancelled = Arc::new(AtomicBool::new(false));
        let token = cancelled.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let worker_token = token.clone();
            let root = site.root.clone();
            let results = cx
                .background_executor()
                .spawn(async move {
                    let open = snapshot
                        .as_ref()
                        .map(|(path, text)| (path.as_path(), text.as_str()));
                    site.search(&query, open, &worker_token)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if token.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(picker) = this.quick_picker.as_mut() {
                    picker.project_entries = results
                        .hits
                        .into_iter()
                        .map(|hit| {
                            let name = hit
                                .path
                                .file_name()
                                .unwrap_or(hit.path.as_os_str())
                                .to_string_lossy();
                            let title = match hit.kind {
                                ContentEntryKind::Folder => format!("{name}/"),
                                ContentEntryKind::File => name.into_owned(),
                            };
                            let shown_path =
                                path_label(hit.path.strip_prefix(&root).unwrap_or(&hit.path));
                            PickerEntry {
                                path: hit.path,
                                title,
                                shown_path,
                                kind: hit.kind,
                                text: hit.text,
                            }
                        })
                        .collect();
                    picker.limited = results.limited;
                    picker.project_task = None;
                    cx.notify();
                }
            });
        });
        picker.project_task = Some(SearchTask {
            cancelled,
            _task: task,
        });
    }

    fn current_picker_entries(&self, cx: &Context<Self>) -> Cow<'_, [PickerEntry]> {
        let Some(picker) = &self.quick_picker else {
            return Cow::Borrowed(&[]);
        };
        if picker.scope == Scope::Project {
            Cow::Borrowed(&picker.project_entries)
        } else {
            Cow::Owned(self.picker_entries(picker.scope, picker.input.read(cx).text()))
        }
    }

    fn pick_entry(&mut self, entry: PickerEntry, window: &mut Window, cx: &mut Context<Self>) {
        let PickerEntry {
            path, kind, text, ..
        } = entry;
        let query = self
            .quick_picker
            .as_ref()
            .map(|picker| picker.input.read(cx).text().trim().to_owned());
        match kind {
            ContentEntryKind::File => {
                let post = self
                    .site
                    .as_ref()
                    .and_then(|site| site.content_root_for(&path))
                    .is_some()
                    && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"));
                match (post, text, query) {
                    (
                        true,
                        Some(TextMatch {
                            body_line: Some(line),
                            ..
                        }),
                        Some(query),
                    ) => {
                        if self.selected.as_ref() == Some(&path)
                            || self.can_leave(
                                LeaveAction::SearchMatch {
                                    path: path.clone(),
                                    line,
                                    query: query.clone(),
                                },
                                cx,
                            )
                        {
                            self.load_search_match(path, line, &query, cx);
                        }
                    }
                    (true, None, _) => self.open_file(path, window, cx),
                    (_, text, _) => {
                        self.open_source_file(path, text.map(|hit| hit.file_line), window, cx);
                    }
                }
            }
            ContentEntryKind::Folder => {
                if let Some(root) = self
                    .site
                    .as_ref()
                    .and_then(|site| site.content_root_for(&path))
                {
                    self.sidebar_visible = true;
                    self.drafts_only = false;
                    self.sidebar.update(cx, |sidebar, cx| {
                        sidebar.reveal_folder(&root.path, &path, cx)
                    });
                } else {
                    cx.reveal_path(&path);
                }
            }
        }
        self.close_quick_picker(window, cx);
    }

    pub(crate) fn open_source_file(
        &mut self,
        path: PathBuf,
        line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.path_being_trashed(&path)
            || !self.can_leave(
                LeaveAction::OpenSource { path: path.clone(), line },
                cx,
            )
        {
            return;
        }
        self.show_source_document(path, line, window, cx);
    }

    pub(crate) fn show_source_document(
        &mut self,
        path: PathBuf,
        line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.path_being_trashed(&path) {
            return;
        }
        let root = cx.weak_entity();
        let label = path_label(
            self.site
                .as_ref()
                .and_then(|site| path.strip_prefix(&site.root).ok())
                .unwrap_or(&path),
        );
        self.source_view = Some(
            cx.new(|cx| SourceView::new(root, path.clone(), label, line, window, cx)),
        );
        self.cancel_page_preview();
        self.show_tab(path, crate::tabs::TabView::Source(line), cx);
        self.focus_active_file(window, cx);
    }

    pub(crate) fn close_source_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.active_tab.clone().filter(|_| self.source_view.is_some()) {
            self.close_tab(path, window, cx);
        }
    }

    pub(crate) fn load_search_match(
        &mut self,
        path: PathBuf,
        line: usize,
        query: &str,
        cx: &mut Context<Self>,
    ) {
        if self.path_being_trashed(&path) {
            return;
        }
        self.load_document(path.clone(), cx);
        if self.selected.as_ref() == Some(&path) {
            self.editor.update(cx, |editor, cx| {
                editor.select_project_match(line, query, cx)
            });
        }
    }

    fn quick_picker_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = &self.quick_picker else {
            return;
        };
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            self.close_quick_picker(window, cx);
        } else if matches!(key, "up" | "down" | "enter") {
            let entries = self.current_picker_entries(cx);
            if key == "enter" {
                if let Some(entry) = entries.get(picker.selected).cloned() {
                    self.pick_entry(entry, window, cx);
                }
            } else {
                let count = entries.len();
                let picker = self.quick_picker.as_mut().unwrap();
                picker.selected = if key == "up" {
                    picker.selected.saturating_sub(1)
                } else {
                    (picker.selected + 1).min(count.saturating_sub(1))
                };
                picker.scroll.scroll_to_item(picker.selected);
                cx.notify();
            }
        } else {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(crate) fn render_quick_picker(
        &self,
        cx: &mut Context<Self>,
        colors: Palette,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let picker = self.quick_picker.as_ref()?;
        let entries = self.current_picker_entries(cx);
        let mut results = div()
            .id("quick-open-results")
            .max_h(px(320.0))
            .overflow_y_scroll()
            .track_scroll(&picker.scroll)
            .flex()
            .flex_col();
        if entries.is_empty() {
            results = results.child(div().px(px(pt::SM)).py(px(pt::MD)).child(
                match picker.scope {
                    Scope::Posts => "No matching posts.",
                    Scope::ContentTree => "No matching files or folders.",
                    Scope::Project if picker.input.read(cx).text().trim().is_empty() => {
                        "Search the project by name, path, or text."
                    }
                    Scope::Project if picker.project_task.is_some() => "Searching…",
                    Scope::Project => "No matching names or text.",
                },
            ));
        }
        for (index, entry) in entries.iter().cloned().enumerate() {
            let shown_path = entry.text.as_ref().map_or_else(
                || entry.shown_path.clone(),
                |hit| format!("{}:{}", entry.shown_path, hit.file_line + 1),
            );
            results = results.child(
                div()
                    .id(("quick-open-row", index))
                    .debug_selector(move || format!("quick-open-result-{index}").into())
                    .role(Role::Button)
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .px(px(pt::SM))
                    .py(px(pt::XS))
                    .rounded(px(radius::DEFAULT))
                    .when(index == picker.selected, |row| {
                        row.bg(colors.container_high)
                    })
                    .hover(|style| style.bg(colors.container_high))
                    .cursor_pointer()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(pt::SM))
                            .children((picker.scope != Scope::Posts).then(|| {
                                match entry.kind {
                                    ContentEntryKind::Folder => icons::folder(colors.on_variant),
                                    ContentEntryKind::File => icons::article(colors.on_variant),
                                }
                                .size(px(14.0))
                                .flex_shrink_0()
                            }))
                            .child(div().min_w_0().truncate().child(entry.title.clone())),
                    )
                    .child(
                        div()
                            .truncate()
                            .mono_sm()
                            .text_color(colors.on_variant)
                            .child(shown_path),
                    )
                    .children(
                        entry
                            .text
                            .as_ref()
                            .map(|hit| div().truncate().body_md().child(hit.excerpt.clone())),
                    )
                    .on_click(cx.listener(move |root, _, window, cx| {
                        root.pick_entry(entry.clone(), window, cx)
                    })),
            );
        }
        Some(
            div()
                .id("quick-open-overlay")
                .debug_selector(|| "quick-open-overlay".into())
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(64.0))
                .on_key_down(cx.listener(Self::quick_picker_key))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .w_full()
                        .max_w(px(520.0))
                        .p(px(pt::SM))
                        .gap(px(pt::XS))
                        .rounded(px(radius::DEFAULT))
                        .border_1()
                        .border_color(colors.outline_variant)
                        .bg(colors.drawer)
                        .shadow_xl()
                        .child(picker.input.clone())
                        .child(results)
                        .children(picker.limited.then(|| {
                            div()
                                .label_sm()
                                .text_color(colors.on_variant)
                                .child("More results are available. Refine your search.")
                        })),
                ),
        )
    }
}
