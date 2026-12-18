//! Collapsible content tree with file and folder actions.

use std::collections::BTreeSet;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};

use gpui::{
    AnyElement, ClickEvent, Context, Div, Entity, FocusHandle, Focusable, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point, Role, Stateful, Window, anchored,
    deferred, div, prelude::*, px,
};

use crate::Root;
use crate::hugo::{ContentEntryKind, NewEntryKind};
use crate::theme::r#type::TextTokens;
use crate::theme::{color::Palette, pt, radius};
use crate::ui::{icons, text_field::TextField};

/// One node of a configured content tree, with paths relative to its root.
#[derive(Clone, Debug)]
enum Node {
    Dir {
        name: String,
        rel: PathBuf,
        children: Vec<Node>,
    },
    File(crate::hugo::FileEntry),
}

fn build_tree(files: &[crate::hugo::FileEntry], folders: &[PathBuf]) -> Vec<Node> {
    fn directory_nodes<'a>(mut nodes: &'a mut Vec<Node>, directory: &Path) -> &'a mut Vec<Node> {
        let mut path = PathBuf::new();
        for part in directory.iter() {
            path.push(part);
            let index = nodes
                .iter()
                .position(|node| matches!(node, Node::Dir { rel, .. } if rel == &path))
                .unwrap_or_else(|| {
                    nodes.push(Node::Dir {
                        name: part.to_string_lossy().into_owned(),
                        rel: path.clone(),
                        children: Vec::new(),
                    });
                    nodes.len() - 1
                });
            let Node::Dir { children, .. } = &mut nodes[index] else {
                unreachable!("directory row was created above");
            };
            nodes = children;
        }
        nodes
    }

    let mut tree = Vec::new();
    for folder in folders {
        directory_nodes(&mut tree, folder);
    }
    for file in files {
        let parent = file.rel.parent().unwrap_or_else(|| Path::new(""));
        directory_nodes(&mut tree, parent).push(Node::File(file.clone()));
    }
    tree
}

fn toggle_expanded(expanded: &mut BTreeSet<PathBuf>, rel: &Path) {
    if !expanded.remove(rel) {
        expanded.insert(rel.to_path_buf());
    }
}

struct TreeRoot {
    path: PathBuf,
    id: String,
    dir_prefix: String,
    label: String,
    nodes: Vec<Node>,
}

struct EntryPopup {
    root: PathBuf,
    relative: PathBuf,
    kind: ContentEntryKind,
    position: Point<Pixels>,
    previous_focus: Option<FocusHandle>,
    state: EntryPopupState,
}

enum EntryPopupState {
    Menu(FocusHandle),
    Name {
        kind: NewEntryKind,
        field: Entity<TextField>,
        error: Option<String>,
    },
}

pub struct Sidebar {
    root: Option<Entity<Root>>,
    expanded: BTreeSet<PathBuf>,
    popup: Option<EntryPopup>,
    outlining: bool,
    editor_observed: bool,
    outline_focus: Option<FocusHandle>,
    outline_cursor: usize,
    outline_scroll: gpui::ScrollHandle,
    tree_scroll: gpui::ScrollHandle,
    reveal_target: Option<PathBuf>,
}

impl Sidebar {
    pub fn new() -> Self {
        Self {
            root: None,
            expanded: BTreeSet::new(),
            popup: None,
            outlining: false,
            editor_observed: false,
            outline_focus: None,
            outline_cursor: 0,
            outline_scroll: gpui::ScrollHandle::new(),
            tree_scroll: gpui::ScrollHandle::new(),
            reveal_target: None,
        }
    }

    pub fn set_root(&mut self, root: Entity<Root>) {
        self.root = Some(root);
    }

    pub(crate) fn focus_outline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.outlining = true;
        self.popup = None;
        self.outline_cursor = 0;
        let focus = self.outline_focus.get_or_insert_with(|| cx.focus_handle());
        window.focus(focus, cx);
        self.outline_scroll.scroll_to_item(0);
        cx.notify();
    }

    fn view_tabs(&self, cx: &mut Context<Self>, colors: Palette) -> Div {
        let mut tabs = div().flex().gap(px(pt::XS));
        for (outline, label) in [(false, "Files"), (true, "Outline")] {
            tabs = tabs.child(div().id(label).role(Role::Button).tab_stop(true)
                .aria_selected(outline == self.outlining)
                .px(px(pt::SM)).py(px(pt::XS)).rounded(px(radius::DEFAULT))
                .label_sm().cursor_pointer().text_color(colors.on_variant)
                .when(outline == self.outlining, |tab| tab.bg(colors.container).text_color(colors.on_surface))
                .hover(|style| style.bg(colors.container))
                .on_click(cx.listener(move |sidebar, _, window, cx| {
                    if outline {
                        sidebar.focus_outline(window, cx);
                    } else {
                        sidebar.outlining = false;
                        sidebar.popup = None;
                        cx.notify();
                    }
                })).child(label));
        }
        tabs
    }

    fn outline_view(&self, editor: Entity<crate::ui::editor::Editor>, window: &Window, cx: &mut Context<Self>, colors: Palette) -> Stateful<Div> {
        let (headings, active) = editor.read(cx).outline();
        let focused = self.outline_focus.as_ref().is_some_and(|focus| focus.is_focused(window));
        let index = self.outline_cursor.min(headings.len().saturating_sub(1));
        let rows_editor = editor.clone();
        let mut list = div().id("post-outline").flex().flex_col().flex_1().min_h_0().overflow_y_scroll().gap(px(pt::XS))
            .track_scroll(&self.outline_scroll)
            .when_some(self.outline_focus.as_ref(), |list, focus| list.track_focus(focus))
            .on_key_down(cx.listener(move |sidebar, event: &KeyDownEvent, window, cx| {
                let headings = editor.read(cx).outline().0;
                let last = headings.len().saturating_sub(1);
                match event.keystroke.key.as_str() {
                    "up" => sidebar.outline_cursor = sidebar.outline_cursor.min(last).saturating_sub(1),
                    "down" => sidebar.outline_cursor = (sidebar.outline_cursor + 1).min(last),
                    "enter" | "space" => {
                        if let Some(heading) = headings.get(sidebar.outline_cursor.min(last)) {
                            editor.update(cx, |editor, cx| editor.jump_to_heading(heading.line, window, cx));
                        }
                    }
                    "escape" => window.focus(&editor.focus_handle(cx), cx),
                    _ => return,
                }
                sidebar.outline_scroll.scroll_to_item(sidebar.outline_cursor);
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }));
        if headings.is_empty() {
            return list.child(div().px(px(pt::SM)).label_sm().text_color(colors.on_variant).child("No headings in the open post."));
        }
        for (row_index, heading) in headings.into_iter().enumerate() {
            let line = heading.line;
            let selected = active == Some(line);
            let jump = rows_editor.clone();
            list = list.child(div().id(("outline-heading", line)).role(Role::Button)
                .aria_selected(selected)
                .px(px(pt::SM)).py(px(pt::XS)).rounded(px(radius::DEFAULT))
                .pl(px(pt::SM) + px(8.0) * f32::from(heading.level.saturating_sub(1)))
                .label_lg().truncate().cursor_pointer().text_color(colors.on_variant)
                .when(selected || (focused && row_index == index), |row| row.bg(colors.container).text_color(colors.on_surface))
                .hover(|style| style.bg(colors.container))
                .on_click(cx.listener(move |_, _, window, cx| {
                    jump.update(cx, |editor, cx| editor.jump_to_heading(line, window, cx));
                }))
                .child(heading.text));
        }
        list
    }

    pub(crate) fn clear_expanded_folders(&mut self) {
        self.expanded.clear();
        self.popup = None;
        self.outlining = false;
        self.reveal_target = None;
    }

    pub(crate) fn reveal_folder(&mut self, root: &Path, path: &Path, cx: &mut Context<Self>) {
        self.outlining = false;
        self.popup = None;
        self.expanded.extend(
            path.ancestors()
                .take_while(|ancestor| ancestor.starts_with(root))
                .map(Path::to_path_buf),
        );
        self.reveal_target = Some(path.to_path_buf());
        cx.notify();
    }

    pub(crate) fn remove_expanded_folders(&mut self, path: &Path) {
        self.expanded.retain(|entry| !entry.starts_with(path));
    }

    fn select_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            root.update(cx, |root, cx| root.open_file(path, window, cx));
        }
    }

    fn toggle_drafts(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.root.clone() {
            root.update(cx, |root, cx| {
                root.toggle_drafts(cx);
            });
        }
    }

    fn open_entry_menu(
        &mut self,
        root: PathBuf,
        relative: PathBuf,
        kind: ContentEntryKind,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous_focus = match self.popup.take() {
            Some(popup) => popup.previous_focus,
            None => window.focused(cx),
        };
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.popup = Some(EntryPopup {
            root,
            relative,
            kind,
            position: event.position,
            previous_focus,
            state: EntryPopupState::Menu(focus),
        });
        cx.stop_propagation();
        cx.notify();
    }

    fn close_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(popup) = self.popup.take() {
            if let Some(focus) = popup.previous_focus {
                window.focus(&focus, cx);
            }
            cx.notify();
        }
    }

    fn confirm_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = &self.popup else {
            return;
        };
        let (content_root, relative, kind) = (popup.root.clone(), popup.relative.clone(), popup.kind);
        self.close_popup(window, cx);
        if let Some(root) = self.root.clone() {
            root.update(cx, |root, cx| {
                root.confirm_trash(content_root, relative, kind, window, cx);
            });
        }
    }

    fn prompt_for_name(&mut self, kind: NewEntryKind, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = &mut self.popup else { return };
        let sidebar = cx.weak_entity();
        let field = cx.new(|cx| {
            let mut field = TextField::new("new-content-name", false, cx);
            field.set_on_edit(Box::new(move |_, _, cx| {
                let _ = sidebar.update(cx, |sidebar, cx| {
                    if let Some(EntryPopupState::Name { error, .. }) =
                        sidebar.popup.as_mut().map(|popup| &mut popup.state)
                    {
                        *error = None;
                    }
                    cx.notify();
                });
            }));
            field
        });
        window.focus(&field.read(cx).focus_handle(cx), cx);
        popup.state = EntryPopupState::Name {
            kind,
            field,
            error: None,
        };
        cx.notify();
    }

    fn submit_new_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(EntryPopup {
            root: content_root,
            relative: folder,
            state: EntryPopupState::Name { kind, field, error },
            ..
        }) = &mut self.popup
        else {
            return;
        };
        let Some(root) = self.root.clone() else {
            return;
        };
        let name = field.read(cx).text().to_owned();
        match root.update(cx, |root, cx| {
            root.create_entry(content_root, folder, &name, *kind, cx)
        }) {
            Ok(()) => {
                self.expanded.insert(content_root.join(folder));
                self.close_popup(window, cx);
            }
            Err(message) => {
                *error = Some(message);
                cx.notify();
            }
        }
    }

    fn render_entry_popup(
        &self,
        cx: &mut Context<Self>,
        colors: Palette,
    ) -> Option<impl IntoElement> {
        let popup = self.popup.as_ref()?;
        let frame = div()
            .id("content-entry-popup")
            .occlude()
            .flex()
            .flex_col()
            .gap(px(pt::XS))
            .rounded(px(radius::DEFAULT))
            .border_1()
            .border_color(colors.outline_variant)
            .bg(colors.drawer)
            .p(px(pt::SM))
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                this.close_popup(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => this.close_popup(window, cx),
                    "enter"
                        if matches!(
                            this.popup.as_ref().map(|popup| &popup.state),
                            Some(EntryPopupState::Name { .. })
                        ) =>
                    {
                        this.submit_new_entry(window, cx);
                    }
                    _ => return,
                }
                window.prevent_default();
                cx.stop_propagation();
            }));
        let panel = match &popup.state {
            EntryPopupState::Menu(focus) => {
                let action =
                    |id: &'static str, label: &'static str, kind, cx: &mut Context<Self>| {
                        div()
                            .id(id)
                            .debug_selector(move || id.into())
                            .role(Role::Button)
                            .rounded(px(radius::SM))
                            .px(px(pt::SM))
                            .py(px(pt::XS))
                            .label_lg()
                            .text_color(colors.on_surface)
                            .cursor_pointer()
                            .hover(|style| style.bg(colors.container))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                if let Some(kind) = kind {
                                    this.prompt_for_name(kind, window, cx);
                                } else {
                                    this.confirm_trash(window, cx);
                                }
                            }))
                            .child(label)
                    };
                let mut menu = frame.w(px(192.0)).track_focus(focus);
                if popup.kind == ContentEntryKind::Folder {
                    menu = menu.children([
                        action("new-file-here", "New Markdown File…", Some(NewEntryKind::File), cx),
                        action("new-bundle-here", "New Page Bundle…", Some(NewEntryKind::Bundle), cx),
                        action("new-folder-here", "New Folder…", Some(NewEntryKind::Folder), cx),
                    ]);
                }
                menu.children(
                    (!popup.relative.as_os_str().is_empty())
                        .then(|| action("trash-content-entry", "Move to Trash…", None, cx)),
                )
            }
            EntryPopupState::Name { kind, field, error } => frame
                .w(px(256.0))
                .child(div().title_md().child(match kind {
                    NewEntryKind::File => "New Markdown File",
                    NewEntryKind::Folder => "New Folder",
                    NewEntryKind::Bundle => "New Page Bundle",
                }))
                .child(field.clone())
                .child(
                    div()
                        .id("new-entry-destination")
                        .debug_selector(|| "new-entry-destination".into())
                        .mono_sm()
                        .text_color(colors.on_variant)
                        .overflow_x_scroll()
                        .child(self.popup_destination(popup, *kind, field.read(cx).text(), cx)),
                )
                .children(error.as_ref().map(|message| {
                    div()
                        .id("new-entry-error")
                        .role(Role::Alert)
                        .label_sm()
                        .text_color(colors.on_surface)
                        .child(message.clone())
                }))
                .child(
                    div()
                        .id("create-content-entry")
                        .role(Role::Button)
                        .self_end()
                        .rounded(px(radius::SM))
                        .px(px(pt::MD))
                        .py(px(pt::XS))
                        .label_lg()
                        .bg(colors.primary)
                        .text_color(colors.on_primary)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.submit_new_entry(window, cx);
                        }))
                        .child("Create"),
                ),
        };
        Some(
            deferred(
                anchored()
                    .position(popup.position)
                    .snap_to_window()
                    .child(panel),
            )
            .with_priority(2),
        )
    }

    fn popup_destination(
        &self,
        popup: &EntryPopup,
        kind: NewEntryKind,
        name: &str,
        cx: &Context<Self>,
    ) -> String {
        let directory = popup.root.join(&popup.relative);
        self.root.as_ref().map_or_else(
            || directory.display().to_string(),
            |root| {
                let root = root.read(cx);
                let path = root
                    .new_entry_path(&popup.root, &popup.relative, name, kind)
                    .unwrap_or_else(|_| directory.clone());
                let relative = root
                    .site_ref()
                    .and_then(|site| path.strip_prefix(&site.root).ok())
                    .unwrap_or(&path);
                relative.display().to_string()
            },
        )
    }

    fn toggle_dir(&mut self, rel: &Path, cx: &mut Context<Self>) {
        toggle_expanded(&mut self.expanded, rel);
        cx.notify();
    }

    /// Left padding for a row at `depth`, in px.
    fn indent(depth: usize) -> f32 {
        pt::SM + depth as f32 * pt::MD
    }

    fn dir_row(
        &self,
        root: &TreeRoot,
        name: &str,
        rel: &Path,
        open: bool,
        depth: usize,
        cx: &mut Context<Self>,
        colors: Palette,
    ) -> Stateful<Div> {
        let path = root.path.join(rel);
        let root_path = root.path.clone();
        let popup_path = rel.to_path_buf();
        let label = rel.to_string_lossy().replace(MAIN_SEPARATOR, "/");
        let id = format!("dir-{}{label}", root.dir_prefix);
        div()
            .id(id.clone())
            .debug_selector(move || id.clone().into())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event, window, cx| {
                    this.open_entry_menu(
                        root_path.clone(), popup_path.clone(), ContentEntryKind::Folder, event, window, cx,
                    );
                }),
            )
            .role(Role::Button)
            .aria_label(format!(
                "{} {label}",
                if open { "Collapse" } else { "Expand" }
            ))
            .aria_expanded(open)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(pt::XS))
            .rounded(px(radius::DEFAULT))
            .pl(px(Self::indent(depth)))
            .pr(px(pt::SM))
            .py(px(4.0))
            .cursor_pointer()
            .hover(|s| s.bg(colors.container))
            .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                this.toggle_dir(&path, cx);
            }))
            .child(
                div()
                    .w(px(10.))
                    .label_sm()
                    .text_color(colors.on_variant)
                    .child(if open { "▾" } else { "▸" }),
            )
            .child(
                icons::folder(colors.on_variant)
                    .w(px(16.0))
                    .h(px(16.0))
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .mono_sm()
                    .text_color(if open {
                        colors.on_surface
                    } else {
                        colors.on_variant
                    })
                    .child(format!("{name}/")),
            )
    }

    fn node_views(
        &self,
        root: &TreeRoot,
        nodes: &[Node],
        depth: usize,
        selected: Option<&PathBuf>,
        cx: &mut Context<Self>,
        colors: Palette,
    ) -> Vec<(Option<PathBuf>, AnyElement)> {
        let mut out = Vec::new();
        for node in nodes {
            match node {
                Node::File(entry) => out.push((
                    None,
                    self.file_row(root, entry, selected == Some(&entry.path), depth, cx, colors)
                        .into_any_element(),
                )),
                Node::Dir {
                    name,
                    rel,
                    children,
                } => {
                    let path = root.path.join(rel);
                    let open = self.expanded.contains(&path);
                    out.push((
                        Some(path),
                        self.dir_row(root, name, rel, open, depth, cx, colors)
                            .into_any_element(),
                    ));
                    if open {
                        out.extend(self.node_views(
                            root,
                            children,
                            depth + 1,
                            selected,
                            cx,
                            colors,
                        ));
                    }
                }
            }
        }
        out
    }

    fn file_row(
        &self,
        root: &TreeRoot,
        entry: &crate::hugo::FileEntry,
        active: bool,
        depth: usize,
        cx: &mut Context<Self>,
        colors: Palette,
    ) -> Stateful<Div> {
        let path = entry.path.clone();
        let root_path = root.path.clone();
        let relative = entry.rel.clone();
        let (bg, fg) = if active {
            (colors.container, colors.on_surface)
        } else {
            (colors.sidebar, colors.on_variant)
        };
        let id = format!("file-{}", entry.path.display());
        let label = entry.rel.to_string_lossy().replace(MAIN_SEPARATOR, "/");
        let debug = format!("file:{}{label}", root.dir_prefix);
        div()
            .id(id)
            .debug_selector(move || debug.clone().into())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event, window, cx| {
                    this.open_entry_menu(
                        root_path.clone(), relative.clone(), ContentEntryKind::File, event, window, cx,
                    );
                }),
            )
            .role(Role::Button)
            .aria_label(entry.title.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(pt::XS))
            .rounded(px(radius::DEFAULT))
            .bg(bg)
            .pl(px(Self::indent(depth)))
            .pr(px(pt::SM))
            .py(px(6.0))
            .cursor_pointer()
            .when(!active, |row| {
                row.hover(|style| style.bg(colors.container.alpha(0.6)))
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.select_file(path.clone(), window, cx);
            }))
            .child(
                icons::article(if active { colors.primary } else { fg })
                    .w(px(14.))
                    .h(px(14.))
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .label_sm()
                    .text_color(fg)
                    .child(entry.title.clone()),
            )
    }
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Palette::for_window(window);
        let Some(root) = self.root.clone() else {
            return div();
        };
        let editor = root.read(cx).editor.clone();
        if !self.editor_observed {
            cx.observe(&editor, |sidebar, _, cx| {
                if sidebar.outlining {
                    cx.notify();
                }
            })
            .detach();
            self.editor_observed = true;
        }
        let (trees, drafts_only, selected, draft_count, has_site) =
            root.read_with(cx, |root, _| {
                let mut trees = Vec::new();
                if let Some(site) = &root.site {
                    let multiple = site.content_roots.len() > 1;
                    for (index, content) in site.content_roots.iter().enumerate() {
                        let relative = content
                            .path
                            .strip_prefix(&site.root)
                            .unwrap_or(&content.path);
                        let shown = relative.to_string_lossy().replace(MAIN_SEPARATOR, "/");
                        let label = if multiple {
                            format!("{} · {shown}/", content.language_labels.join(", "))
                        } else {
                            format!("{shown}/")
                        };
                        let dir_prefix = if multiple {
                            format!("{shown}/")
                        } else {
                            String::new()
                        };
                        let id = if multiple {
                            format!("content-root:{shown}")
                        } else {
                            "content-root".into()
                        };
                        let files: Vec<_> = root.root_files(content).cloned().collect();
                        let folders = root
                            .folders
                            .get(index)
                            .map(Vec::as_slice)
                            .unwrap_or_default();
                        trees.push(TreeRoot {
                            path: content.path.clone(),
                            id,
                            dir_prefix,
                            label,
                            nodes: build_tree(&files, folders),
                        });
                    }
                }
                (
                    trees,
                    root.drafts_only,
                    root.selected.clone(),
                    root.files.iter().filter(|file| file.draft).count(),
                    root.site.is_some(),
                )
            });
        let mut rows = Vec::new();
        for tree in &trees {
            let path = tree.path.clone();
            let id = tree.id.clone();
            rows.push((
                Some(tree.path.clone()),
                div()
                    .id(id.clone())
                    .debug_selector(move || id.clone().into())
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event, window, cx| {
                            this.open_entry_menu(
                                path.clone(), PathBuf::new(), ContentEntryKind::Folder, event, window, cx,
                            );
                        }),
                    )
                    .px(px(pt::SM))
                    .mb(px(pt::MD - pt::XS))
                    .mono_sm()
                    .text_color(colors.on_variant)
                    .child(tree.label.clone())
                    .into_any_element(),
            ));
            rows.extend(self.node_views(tree, &tree.nodes, 0, selected.as_ref(), cx, colors));
        }
        if let Some(target) = self.reveal_target.take()
            && let Some(index) = rows.iter().position(|(path, _)| path.as_ref() == Some(&target))
        {
            self.tree_scroll.scroll_to_item(index);
        }

        div()
            .flex()
            .flex_col()
            .justify_between()
            .w(px(pt::SIDEBAR_W))
            .flex_shrink_0()
            .h_full()
            .bg(colors.sidebar)
            .border_r_1()
            .border_color(colors.outline_variant)
            .px(px(pt::MD))
            .py(px(pt::LG))
            .children(has_site.then(|| self.view_tabs(cx, colors)))
            .when(has_site && self.outlining, |sidebar| {
                sidebar.child(self.outline_view(editor, window, cx, colors))
            })
            .when(!has_site || !self.outlining, |sidebar| {
                sidebar.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .gap(px(pt::LG))
                        .child(
                            // Drafts filter row — toggles `drafts_only`.
                            div()
                                .id("drafts-toggle")
                                .role(Role::Switch)
                                .aria_label("Show drafts only")
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .rounded(px(radius::DEFAULT))
                                .px(px(pt::SM))
                                .py(px(pt::XS))
                                .bg(if drafts_only {
                                    colors.container
                                } else {
                                    colors.sidebar
                                })
                                .cursor_pointer()
                                .hover(|style| style.bg(colors.container))
                                .on_click(cx.listener(Self::toggle_drafts))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(pt::SM))
                                        .child(icons::pen(colors.on_variant).w(px(16.)).h(px(16.)))
                                        .child(
                                            div()
                                                .label_lg()
                                                .text_color(if drafts_only {
                                                    colors.on_surface
                                                } else {
                                                    colors.on_variant
                                                })
                                                .child("Drafts"),
                                        ),
                                )
                                .child(
                                    div()
                                        .label_sm()
                                        .text_color(colors.on_variant)
                                        .child(format!("{draft_count}")),
                                ),
                        )
                        .child(if !has_site {
                            div()
                                .id("sidebar-empty")
                                .px(px(pt::SM))
                                .label_sm()
                                .text_color(colors.on_variant)
                                .child("No Hugo project open.")
                        } else {
                            div()
                                .id("sidebar-tree")
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .track_scroll(&self.tree_scroll)
                                .gap(px(pt::XS))
                                .children(rows.into_iter().map(|(_, element)| element))
                        }),
                )
            })
            .children(self.render_entry_popup(cx, colors))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn quick_open_matches_the_displayed_path_and_outline_is_keyboard_accessible(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let path = project.path().canonicalize().unwrap();
        let posts = path.join("content/posts");
        std::fs::create_dir_all(&posts).unwrap();
        std::fs::write(path.join("hugo.toml"), "title = 'Navigation test'").unwrap();
        let first = posts.join("first.md");
        let second = posts.join("second.md");
        std::fs::write(&first, "First post\n").unwrap();
        std::fs::write(&second, "## First heading\n\n## دوم\n").unwrap();
        let site = crate::hugo::resolve_project(&path).unwrap().unwrap();
        let window = cx.add_window(|window, cx| {
            crate::bind_shortcuts(cx);
            let editor = cx.new(crate::ui::editor::Editor::new);
            let sidebar = cx.new(|_| Sidebar::new());
            let top = cx.new(|_| crate::ui::top_bar::TopBar::new());
            let drawer = cx.new(|_| crate::ui::settings_drawer::SettingsDrawer::new());
            let mut root = Root::new(Some(site), top, sidebar, editor, drawer);
            root.after_build(window, cx);
            root.open_file(first, window, cx);
            root
        });
        let mut view = gpui::VisualTestContext::from_window(window.into(), cx);
        view.run_until_parked();
        view.simulate_keystrokes("ctrl-p");
        view.simulate_input("content/posts/second.md");
        view.simulate_keystrokes("enter");
        view.run_until_parked();
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(root.read(cx).selected.as_ref(), Some(&second));
        });
        view.simulate_keystrokes("ctrl-shift-o down enter");
        view.run_until_parked();
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(root.read(cx).editor.read(cx).outline().1, Some(2));
        });
    }
    use crate::hugo::FileEntry;

    fn entry(rel: &str) -> FileEntry {
        let stem = rel.rsplit('/').next().unwrap_or(rel);
        FileEntry {
            path: PathBuf::from(format!("/site/content/{rel}")),
            rel: PathBuf::from(rel),
            title: stem.trim_end_matches(".md").to_string(),
            draft: false,
            tags: Vec::new(),
            categories: Vec::new(),
        }
    }

    /// Flatten the tree into indented lines for easy assertions.
    fn outline(nodes: &[Node]) -> Vec<String> {
        fn walk(nodes: &[Node], depth: usize, out: &mut Vec<String>) {
            for n in nodes {
                let pad = "  ".repeat(depth);
                match n {
                    Node::Dir { name, children, .. } => {
                        out.push(format!("{pad}{name}/"));
                        walk(children, depth + 1, out);
                    }
                    Node::File(f) => out.push(format!("{pad}{}", f.title)),
                }
            }
        }
        let mut out = Vec::new();
        walk(nodes, 0, &mut out);
        out
    }

    #[test]
    fn nested_dirs_form_a_tree() {
        let files = vec![
            entry("page/about/index.md"),
            entry("page/archives/index.md"),
            entry("post/blade-runner/index.md"),
            entry("root.md"),
        ];
        assert_eq!(
            outline(&build_tree(&files, &[])),
            vec![
                "page/",
                "  about/",
                "    index",
                "  archives/",
                "    index",
                "post/",
                "  blade-runner/",
                "    index",
                "root",
            ]
        );
    }

    #[test]
    fn deep_paths_share_dir_nodes() {
        let files = vec![
            entry("gallery/rick-and-morty/a.md"),
            entry("gallery/rick-and-morty/b.md"),
            entry("gallery/solar-opposites/c.md"),
        ];
        assert_eq!(
            outline(&build_tree(&files, &[])),
            vec![
                "gallery/",
                "  rick-and-morty/",
                "    a",
                "    b",
                "  solar-opposites/",
                "    c",
            ]
        );
    }

    #[test]
    fn flat_content_stays_flat() {
        let files = vec![entry("a.md"), entry("b.md")];
        assert_eq!(outline(&build_tree(&files, &[])), vec!["a", "b"]);
    }
}

#[cfg(test)]
mod collapse_tests {
    use super::*;

    #[test]
    fn folders_start_collapsed() {
        assert!(Sidebar::new().expanded.is_empty());
    }

    #[test]
    fn toggle_expands_then_collapses() {
        let mut expanded = BTreeSet::new();
        toggle_expanded(&mut expanded, Path::new("page"));
        assert!(expanded.contains(Path::new("page")));
        toggle_expanded(&mut expanded, Path::new("page"));
        assert!(!expanded.contains(Path::new("page")));
    }
}
