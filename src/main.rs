//! Santuri — minimalist Hugo writing editor (GPUI 0.3.0).
//!
//! Phase 2: `Root` owns shared site state (project, file list, selection,
//! sidebar/drawer visibility). Children (`TopBar`, `Sidebar`, `Editor`,
//! `SettingsDrawer`) are thin projections that call back into `Root` via
//! `Entity<Root>::update`. Verified API: `gpui_platform::application().run`
//! + `cx.open_window` (see `zed-industries/gpui@main:hello_world.rs`).

mod hugo;
mod tabs;
mod theme;
mod ui;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ClickEvent, Context, Div, Entity, IntoElement, KeyBinding, PathPromptOptions,
    PromptLevel, QuitMode, Role, ScrollHandle, Task, Window, WindowBounds, WindowOptions, actions, div,
    prelude::*, px, size,
};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use hugo::{
    ContentEntryKind, ContentRoot, FileEntry, HugoServer, NewEntryKind, OpenDoc, PreviewCheckpoint,
    ResolvedProject, open_browser, resolve_project, scan_content_root,
};
use tabs::{OpenTab, TabView};
use theme::{color::Palette, pt, radius, r#type::TextTokens};
use ui::{
    editor::{DocumentRevision, Editor},
    settings_drawer::SettingsDrawer,
    sidebar::Sidebar,
    top_bar::TopBar,
};

actions!(
    santuri,
    [
        SaveDoc,
        BoldSel,
        ItalicSel,
        SelectAll,
        CopySel,
        CutSel,
        PasteSel,
        UndoDoc,
        RedoDoc,
        ToggleSidebar,
        ToggleMarkdown,
        OpenProject,
        FindInPost,
        ReplaceInPost,
        OpenOutline,
        CloseFileTab,
        NextFileTab,
        PreviousFileTab,
        CloseEditor,
    ]
);

/// Shared application state (ADR-002). Children read via `read_with`,
/// mutate via `update`.
pub struct Root {
    site: Option<ResolvedProject>,
    files: Vec<FileEntry>,
    pub(crate) files_revision: u64,
    folders: Vec<Vec<PathBuf>>,
    drafts_only: bool,
    quick_picker: Option<ui::quick_open::QuickPicker>,
    tabs: Vec<OpenTab>,
    tab_scroll: ScrollHandle,
    active_tab: Option<PathBuf>,
    source_view: Option<Entity<ui::source_view::SourceView>>,
    selected: Option<PathBuf>,
    sidebar_visible: bool,
    drawer_open: bool,
    notices: Vec<Notice>,
    top_bar: Entity<TopBar>,
    sidebar: Entity<Sidebar>,
    editor: Entity<Editor>,
    drawer: Entity<SettingsDrawer>,
    preview: Option<Preview>,
    preview_request: Option<PreviewRequest>,
    preview_task: Option<Task<()>>,
    preview_error: Option<String>,
    #[cfg(test)]
    preview_launches: Option<Vec<String>>,
    source_writes: HashMap<PathBuf, Instant>,
    recovery_copy: Option<Task<()>>,
    recovery_reload: Option<Task<()>>,
    pending_leave: Option<LeaveRequest>,
    pending_preview_cleanup: Vec<mpsc::Receiver<()>>,
    project_picker: Option<Task<()>>,
    project_load: Option<Task<()>>,
    create_task: Option<Task<()>>,
    trash_prompt: Option<Task<()>>,
    trash_task: Option<TrashTask>,
    content_watch: Option<(RecommendedWatcher, Task<()>)>,
}

struct ProjectContent {
    files: Vec<FileEntry>,
    folders: Vec<Vec<PathBuf>>,
}

impl ProjectContent {
    fn scan(site: &ResolvedProject) -> Self {
        let mut files = Vec::new();
        let mut folders = Vec::new();
        for root in &site.content_roots {
            let (mut entries, mut directories) = scan_content_root(root);
            // A nested configured root belongs to its own tree.
            entries.retain(|file| {
                site.content_root_for(&file.path)
                    .is_some_and(|owner| owner.path == root.path)
            });
            directories.retain(|folder| {
                site.content_root_for(&root.path.join(folder))
                    .is_some_and(|owner| owner.path == root.path)
            });
            files.extend(entries);
            folders.push(directories);
        }
        Self { files, folders }
    }
}

struct LoadedProject {
    site: ResolvedProject,
    content: ProjectContent,
    preferred: Option<PathBuf>,
}

struct CreateRequest {
    root: PathBuf,
    folder: PathBuf,
    name: String,
    kind: NewEntryKind,
}

struct TrashTask {
    path: PathBuf,
    _task: Task<()>,
}

enum LeaveAction {
    Open(PathBuf),
    SearchMatch { path: PathBuf, line: usize, query: String },
    OpenSource { path: PathBuf, line: Option<usize> },
    CloseTab(PathBuf),
    Project(LoadedProject),
    Create(CreateRequest),
    Close,
}

struct LeaveRequest {
    action: LeaveAction,
    revision: DocumentRevision,
}

struct Preview {
    cancelled: Arc<AtomicBool>,
    started: Instant,
    static_dir_present: bool,
    server: Option<HugoServer>,
    _task: Task<()>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct PreviewRequest {
    cancelled: Arc<AtomicBool>,
    page: Option<PreviewPage>,
}

impl Drop for PreviewRequest {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct PreviewPage {
    source: Option<PathBuf>,
    written: Option<Instant>,
}

/// A user-facing notice (error toast). Rendered as a dismissible banner
/// under the top bar; see the polish track in `docs/todo.md`.
#[derive(Clone)]
pub struct Notice {
    pub text: String,
}

impl Root {
    fn new(
        site: Option<ResolvedProject>,
        top_bar: Entity<TopBar>,
        sidebar: Entity<Sidebar>,
        editor: Entity<Editor>,
        drawer: Entity<SettingsDrawer>,
    ) -> Self {
        let content = site.as_ref().map(ProjectContent::scan);
        let (files, folders) = content
            .map(|content| (content.files, content.folders))
            .unwrap_or_default();
        Self {
            site,
            files,
            files_revision: 0,
            folders,
            drafts_only: false,
            quick_picker: None,
            tabs: Vec::new(),
            tab_scroll: ScrollHandle::new(),
            active_tab: None,
            source_view: None,
            selected: None,
            sidebar_visible: true,
            drawer_open: false,
            notices: Vec::new(),
            top_bar,
            sidebar,
            editor,
            drawer,
            preview: None,
            preview_request: None,
            preview_task: None,
            preview_error: None,
            #[cfg(test)]
            preview_launches: None,
            source_writes: HashMap::new(),
            recovery_copy: None,
            recovery_reload: None,
            pending_leave: None,
            pending_preview_cleanup: Vec::new(),
            project_picker: None,
            project_load: None,
            create_task: None,
            trash_prompt: None,
            trash_task: None,
            content_watch: None,
        }
    }

    /// Wire child → root handles and window lifecycle after all entities exist.
    fn after_build(&mut self, window: &Window, cx: &mut Context<Self>) {
        cx.set_prompt_builder(ui::prompt::build);
        window
            .observe_window_appearance(|window, _| window.refresh())
            .detach();
        let this = cx.entity();
        let close_root = this.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            close_root.update(cx, Root::prepare_close).unwrap_or(true)
        });
        cx.on_app_quit(|root, cx| {
            root.stop_project_tasks();
            let pending = std::mem::take(&mut root.pending_preview_cleanup);
            let executor = cx.background_executor().clone();
            async move {
                for worker in pending {
                    while worker.try_recv() == Err(TryRecvError::Empty) {
                        executor.timer(Duration::from_millis(10)).await;
                    }
                }
            }
        })
        .detach();
        self.top_bar.update(cx, |c, _| c.set_root(this.clone()));
        self.sidebar.update(cx, |c, _| c.set_root(this.clone()));
        self.editor.update(cx, |c, _| c.set_root(this.clone()));
        cx.observe(&self.editor, |_, _, cx| cx.notify()).detach();
        let editor = self.editor.clone();
        self.drawer
            .update(cx, |c, cx| c.set_wiring(this, editor, cx));
        self.watch_content(cx);
    }

    fn prepare_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.trash_task.is_some() {
            self.add_notice("Wait for the move to Trash to finish.".into(), cx);
            return false;
        }
        if !self.can_leave(LeaveAction::Close, cx) {
            return false;
        }
        self.stop_project_tasks();
        true
    }

    fn stop_project_tasks(&mut self) {
        self.project_picker = None;
        self.project_load = None;
        self.create_task = None;
        self.trash_prompt = None;
        self.content_watch = None;
        self.cancel_page_preview();
        self.preview = None;
    }

    fn cancel_page_preview(&mut self) {
        self.preview_request = None;
        self.preview_task = None;
        self.preview_error = None;
    }

    fn watch_content(&mut self, cx: &mut Context<Self>) {
        let Some(site) = &self.site else {
            return;
        };
        let directories: Vec<_> = site
            .content_roots
            .iter()
            .map(|root| root.path.clone())
            .collect();
        let (tx, rx) = mpsc::sync_channel(1);
        let mut watcher =
            match notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                if result.is_ok_and(|event| !event.kind.is_access()) {
                    let _ = tx.try_send(());
                }
            }) {
                Ok(watcher) => watcher,
                Err(error) => {
                    self.add_notice(
                        format!("Could not watch the Hugo content directories: {error}"),
                        cx,
                    );
                    return;
                }
            };
        for directory in directories {
            if !directory.is_dir() {
                self.add_notice(
                    format!(
                        "Hugo content directory not found at {}.",
                        directory.display()
                    ),
                    cx,
                );
            } else if let Err(error) = watcher.watch(&directory, RecursiveMode::Recursive) {
                self.add_notice(
                    format!("Could not watch {}: {error}", directory.display()),
                    cx,
                );
            }
        }
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                if rx.try_recv().is_ok() && this.update(cx, Root::reload_if_changed).is_err() {
                    break;
                }
            }
        });
        self.content_watch = Some((watcher, task));
    }

    // ----- state accessors (used by children) -----

    fn project_name(&self) -> String {
        self.site
            .as_ref()
            .and_then(|s| s.root.file_name().map(|n| n.to_string_lossy().to_string()))
            .unwrap_or_else(|| "No site".to_string())
    }

    fn theme_name(&self) -> String {
        self.site
            .as_ref()
            .map(|s| s.theme.clone())
            .unwrap_or_default()
    }

    fn doc_dir_label(&self) -> String {
        let Some(site) = &self.site else {
            return String::new();
        };
        let directory = self
            .selected
            .as_deref()
            .and_then(Path::parent)
            .or_else(|| site.content_roots.first().map(|root| root.path.as_path()));
        directory.map_or_else(String::new, |path| {
            let relative = path.strip_prefix(&site.root).unwrap_or(path);
            format!("{}/", relative.display())
        })
    }

    pub fn site_ref(&self) -> Option<&ResolvedProject> {
        self.site.as_ref()
    }

    fn root_files<'a>(&'a self, root: &'a ContentRoot) -> impl Iterator<Item = &'a FileEntry> {
        self.files.iter().filter(|file| {
            (!self.drafts_only || file.draft) && root.path.join(&file.rel) == file.path
        })
    }

    pub fn sidebar_visible(&self) -> bool {
        self.sidebar_visible
    }

    pub fn drawer_open(&self) -> bool {
        self.drawer_open
    }

    fn has_active_post(&self) -> bool {
        self.active_tab.is_some()
            && self.active_tab == self.selected
            && self.source_view.is_none()
            && !self.trashing_selected()
    }

    fn status_text(&self, cx: &App) -> String {
        if self.site.is_none() {
            return "No site".to_string();
        }
        self.editor.read(cx).status_text()
    }

    // ----- mutations (called from child event handlers) -----

    fn choose_project(&mut self, cx: &mut Context<Self>) {
        if self.project_picker.is_some() {
            return;
        }
        let response = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Hugo Project".into()),
        });
        self.project_picker = Some(cx.spawn(async move |this, cx| {
            let response = response.await;
            let _ = this.update(cx, |root, cx| {
                root.project_picker = None;
                match response {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.first() {
                            root.open_project(path, cx);
                        }
                    }
                    Ok(Err(error)) => {
                        root.add_notice(format!("Could not open the project picker: {error}"), cx);
                    }
                    Ok(Ok(None)) => {}
                    Err(_) => {
                        root.add_notice("The project picker did not return a result.".into(), cx)
                    }
                }
            });
        }));
    }

    fn open_project(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.lookup_project(path, true, cx);
    }

    fn lookup_project(&mut self, path: &Path, report_missing: bool, cx: &mut Context<Self>) {
        self.cancel_page_preview();
        let path = path.to_path_buf();
        let worker_path = path.clone();
        let worker = cx.background_executor().spawn(async move {
            resolve_project(&worker_path).map(|site| {
                site.map(|site| {
                    let content = ProjectContent::scan(&site);
                    let preferred = worker_path
                        .canonicalize()
                        .ok()
                        .filter(|path| content.files.iter().any(|file| &file.path == path));
                    LoadedProject {
                        site,
                        content,
                        preferred,
                    }
                })
            })
        });
        self.project_load = Some(cx.spawn(async move |this, cx| {
            let result = worker.await;
            let _ = this.update(cx, |root, cx| {
                root.project_load = None;
                match result {
                    Ok(Some(project)) => {
                        if root
                            .site
                            .as_ref()
                            .is_some_and(|site| site.root == project.site.root)
                        {
                            return;
                        }
                        if let Some(LeaveAction::Project(project)) =
                            root.guard_leave(LeaveAction::Project(project), cx)
                        {
                            root.activate_project(project, cx);
                        }
                    }
                    Ok(None) if report_missing => {
                        root.add_notice(
                            format!("No Hugo project found in {}.", path.display()),
                            cx,
                        );
                    }
                    Ok(None) => {}
                    Err(error) => root.add_notice(error, cx),
                }
            });
        }));
    }

    fn activate_project(&mut self, project: LoadedProject, cx: &mut Context<Self>) {
        self.stop_project_tasks();
        self.source_writes.clear();
        let LoadedProject {
            site,
            content,
            preferred,
        } = project;
        self.site = Some(site);
        self.selected = None;
        self.drafts_only = false;
        self.quick_picker = None;
        self.tabs.clear();
        self.tab_scroll = ScrollHandle::new();
        self.active_tab = None;
        self.source_view = None;
        self.drawer_open = false;
        self.sidebar_visible = true;
        self.notices.clear();
        self.sidebar
            .update(cx, |sidebar, _| sidebar.clear_expanded_folders());
        self.set_files(content);
        self.editor.update(cx, Editor::clear_document);
        if let Some(path) = preferred {
            self.load_document(path, cx);
        }
        self.watch_content(cx);
        cx.notify();
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_visible = !self.sidebar_visible;
        cx.notify();
    }

    fn toggle_drawer(&mut self, cx: &mut Context<Self>) {
        if !self.has_active_post() {
            return;
        }
        self.drawer_open = !self.drawer_open;
        cx.notify();
    }

    fn find_in_post(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_none() || self.source_view.is_some() {
            self.add_notice("Open a post to find or replace text.".into(), cx);
            return;
        }
        if self.trashing_selected() {
            return;
        }
        self.quick_picker = None;
        self.editor.update(cx, |editor, cx| editor.show_find(replace, window, cx));
        cx.notify();
    }

    fn toggle_drafts(&mut self, cx: &mut Context<Self>) {
        self.drafts_only = !self.drafts_only;
        cx.notify();
    }

    /// Push a user-facing error notice (contract for editor/server error
    /// paths; banner rendering lives with the polish track).
    pub fn add_notice(&mut self, text: String, cx: &mut Context<Self>) {
        if !self.notices.iter().any(|n| n.text == text) {
            self.notices.push(Notice { text });
            cx.notify();
        }
    }

    pub fn dismiss_notice(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx < self.notices.len() {
            self.notices.remove(idx);
            cx.notify();
        }
    }

    pub fn notices(&self) -> &[Notice] {
        &self.notices
    }

    fn server_running(&self) -> bool {
        self.preview
            .as_ref()
            .is_some_and(|preview| preview.server.is_some())
    }

    fn preview_starting(&self) -> bool {
        self.preview
            .as_ref()
            .is_some_and(|preview| preview.server.is_none())
    }

    fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        if self.trashing_selected() {
            self.add_notice("Wait for the move to Trash to finish.".into(), cx);
            return;
        }
        if !self.has_active_post() {
            return;
        }
        self.cancel_page_preview();
        let Some(site) = &self.site else {
            self.add_notice("Open a Hugo project to start Live Preview.".into(), cx);
            return;
        };
        if let Err(error) = self
            .editor
            .update(cx, |editor, cx| editor.apply_legacy_cover(site, cx))
        {
            self.report_save_error(error, cx);
            return;
        }
        let document = self.editor.read(cx).document_revision().document;
        let cancelled = Arc::new(AtomicBool::new(false));
        let request_token = cancelled.clone();
        let save = self.editor.update(cx, Editor::flush_async);
        self.preview_request = Some(PreviewRequest {
            cancelled,
            page: None,
        });
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |root, cx| {
                if request_token.load(Ordering::Relaxed)
                    || root.editor.read(cx).document_revision().document != document
                {
                    return;
                }
                root.preview_task = None;
                match result {
                    Ok(Ok(())) => root.preview_after_save(cx),
                    Ok(Err(error)) => root.report_save_error(error, cx),
                    Err(_) => {}
                }
            });
        }));
        cx.notify();
    }

    fn preview_after_save(&mut self, cx: &mut Context<Self>) {
        let written = self.editor.read(cx).last_save_started().or_else(|| {
            self.selected
                .as_ref()
                .and_then(|path| self.source_writes.get(path).copied())
        });
        let Some(request) = self.preview_request.as_mut() else {
            return;
        };
        request.page = Some(PreviewPage {
            source: self.selected.clone(),
            written,
        });
        if self
            .preview
            .as_ref()
            .is_some_and(|preview| !preview.static_dir_present)
            && self
                .site
                .as_ref()
                .is_some_and(|site| site.static_dir.is_dir())
        {
            // Hugo only watches the static directories that existed at startup.
            self.preview = None;
        }
        if self.check_preview(cx) {
            self.open_pending_preview(cx);
        } else if !self.preview_starting()
            || self
                .preview
                .as_ref()
                .is_some_and(|preview| written.is_some_and(|write| write >= preview.started))
        {
            // A new save requested during startup needs a build that starts after the write.
            self.preview = None;
            self.start_preview_server(cx);
        }
    }

    fn start_preview_server(&mut self, cx: &mut Context<Self>) {
        let Some(site) = self.site.as_ref() else {
            return;
        };
        let site_root = site.root.clone();
        let static_dir_present = site.static_dir.is_dir();
        let started = Instant::now();
        let cancelled = Arc::new(AtomicBool::new(false));
        let task_token = cancelled.clone();
        self.pending_preview_cleanup
            .retain(|worker| worker.try_recv() == Err(TryRecvError::Empty));
        // Keep cleanup pending until the UI owns the server or the startup
        // result has been dropped and any child reaped.
        let (cleanup, worker) = mpsc::channel();
        self.pending_preview_cleanup.push(worker);
        let task = cx.spawn(async move |this, cx| {
            let worker_token = task_token.clone();
            let startup = cx.background_executor().spawn(async move {
                let result = HugoServer::start(&site_root, &worker_token);
                (result, cleanup)
            });
            let (result, cleanup) = startup.await;
            let ready = this.update(cx, |root, cx| {
                if task_token.load(Ordering::Relaxed) {
                    return false;
                }
                match result {
                    Ok(server) => {
                        let Some(preview) = root.preview.as_mut() else {
                            return false;
                        };
                        preview.server = Some(server);
                        cx.notify();
                        root.open_pending_preview(cx);
                        true
                    }
                    Err(error) => {
                        root.preview = None;
                        root.add_notice(error, cx);
                        cx.notify();
                        false
                    }
                }
            });
            drop(cleanup);
            if !matches!(ready, Ok(true)) {
                return;
            }
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if task_token.load(Ordering::Relaxed)
                    || !this.update(cx, Root::check_preview).unwrap_or(false)
                {
                    break;
                }
            }
        });
        self.preview = Some(Preview {
            cancelled,
            started,
            static_dir_present,
            server: None,
            _task: task,
        });
        cx.notify();
    }

    fn open_pending_preview(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self.preview.as_ref() else {
            return;
        };
        let Some(server) = preview.server.as_ref() else {
            return;
        };
        let Some(request) = &mut self.preview_request else {
            return;
        };
        let Some(page) = request.page.take() else {
            return;
        };
        let cancelled = request.cancelled.clone();
        let Some(source) = page.source else {
            self.open_preview_url(server.url.clone(), cancelled, cx);
            return;
        };
        let checkpoint = page
            .written
            .filter(|written| *written >= preview.started)
            .map(PreviewCheckpoint::before_write);
        let locator = server.page_preview();
        let worker_token = cancelled.clone();
        let worker = cx
            .background_executor()
            .spawn(async move { locator.resolve_page(&source, checkpoint, &worker_token) });
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let result = worker.await;
            let _ = this.update(cx, |root, cx| {
                if cancelled.load(Ordering::Relaxed) {
                    return;
                }
                root.preview_task = None;
                match result {
                    Ok(url) => root.open_preview_url(url, cancelled, cx),
                    Err(error) => {
                        root.preview_error = Some(error);
                        cx.notify();
                    }
                }
            });
        }));
    }

    fn open_site_preview(&mut self, cx: &mut Context<Self>) {
        self.cancel_page_preview();
        if self.check_preview(cx)
            && let Some(preview) = &self.preview
            && let Some(server) = &preview.server
        {
            self.open_preview_url(server.url.clone(), preview.cancelled.clone(), cx);
        }
        cx.notify();
    }

    fn render_preview_error(
        &self,
        cx: &mut Context<Self>,
        colors: Palette,
    ) -> Option<gpui::Stateful<Div>> {
        let message = self.preview_error.as_ref()?;
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::Button)
                .flex_shrink_0()
                .rounded(px(radius::SM))
                .px(px(pt::SM))
                .py(px(pt::XS))
                .label_sm()
                .text_color(colors.on_variant)
                .cursor_pointer()
                .hover(|style| style.bg(colors.surface))
                .child(label)
        };
        Some(
            div()
                .id("preview-error")
                .role(Role::Alert)
                .mx(px(pt::LG))
                .mt(px(pt::SM))
                .rounded(px(radius::DEFAULT))
                .bg(colors.container)
                .px(px(pt::MD))
                .py(px(pt::SM))
                .flex()
                .items_start()
                .gap(px(pt::SM))
                .child(div().flex_1().min_w_0().label_lg().child(message.clone()))
                .children(self.server_running().then(|| {
                    button("open-site-preview", "Open Site Preview")
                        .on_click(cx.listener(|root, _, _, cx| root.open_site_preview(cx)))
                }))
                .child(
                    button("dismiss-preview-error", "Dismiss").on_click(cx.listener(
                        |root, _, _, cx| {
                            root.preview_error = None;
                            cx.notify();
                        },
                    )),
                ),
        )
    }

    fn check_preview(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(server) = self
            .preview
            .as_mut()
            .and_then(|preview| preview.server.as_mut())
        else {
            return false;
        };
        match server.check_running() {
            Ok(()) => true,
            Err(error) => {
                self.preview = None;
                self.add_notice(error, cx);
                cx.notify();
                false
            }
        }
    }

    fn open_preview_url(
        &mut self,
        url: String,
        cancelled: Arc<AtomicBool>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(test)]
        if let Some(launches) = &mut self.preview_launches {
            if !cancelled.load(Ordering::Relaxed) {
                launches.push(url);
            }
            return;
        }
        let worker_token = cancelled.clone();
        let opening = cx.background_executor().spawn(async move {
            if worker_token.load(Ordering::Relaxed) {
                return Ok(());
            }
            open_browser(&url)
        });
        cx.spawn(async move |this, cx| {
            if let Err(error) = opening.await
                && !cancelled.load(Ordering::Relaxed)
            {
                let _ = this.update(cx, |root, cx| root.add_notice(error, cx));
            }
        })
        .detach();
    }

    fn set_files(&mut self, content: ProjectContent) {
        self.files = content.files;
        self.folders = content.folders;
        self.files_revision = self.files_revision.wrapping_add(1);
    }

    fn refresh_files(&mut self) {
        if let Some(site) = &self.site {
            self.set_files(ProjectContent::scan(site));
        }
    }

    fn save_pending(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if self.editor.read(cx).is_dirty() {
            self.editor.update(cx, Editor::save_now)?;
            self.refresh_files();
            cx.notify();
        }
        Ok(())
    }

    fn report_save_error(&mut self, message: String, cx: &mut Context<Self>) {
        if self.editor.read(cx).conflict().is_none() {
            self.add_notice(message, cx);
        }
        cx.notify();
    }

    fn guard_leave(&mut self, action: LeaveAction, cx: &mut Context<Self>) -> Option<LeaveAction> {
        if let Err(message) = self.save_pending(cx) {
            let editor = self.editor.read(cx);
            if editor.conflict().is_some() {
                self.pending_leave = Some(LeaveRequest {
                    action,
                    revision: editor.document_revision(),
                });
                cx.notify();
            } else {
                self.report_save_error(message, cx);
            }
            return None;
        }
        Some(action)
    }

    fn can_leave(&mut self, action: LeaveAction, cx: &mut Context<Self>) -> bool {
        self.guard_leave(action, cx).is_some()
    }

    /// Open a file through the same save guard as project switching and close.
    pub fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.as_ref() == Some(&path)
            || self.can_leave(LeaveAction::Open(path.clone()), cx)
        {
            self.load_document(path, cx);
            self.focus_active_file(window, cx);
        }
    }

    fn load_document(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.path_being_trashed(&path) {
            return;
        }
        if self.selected.as_ref() == Some(&path) {
            if self.source_view.take().is_some() || self.active_tab.as_ref() != Some(&path) {
                self.show_tab(path, TabView::Post, cx);
            }
            return;
        }
        match OpenDoc::load(&path) {
            Ok(doc) => self.set_document(doc, cx),
            Err(err) => {
                self.add_notice(format!("Could not open {}: {err}", path.display()), cx);
            }
        }
    }

    fn set_document(&mut self, doc: OpenDoc, cx: &mut Context<Self>) {
        let path = doc.path.clone();
        self.source_view = None;
        if let Some(tab) = self.tabs.iter_mut()
            .find(|tab| Some(&tab.path) == self.selected.as_ref())
        {
            self.editor.update(cx, |editor, _| {
                tab.editor_state = (!editor.is_dirty()).then(|| editor.take_tab_state());
            });
        }
        self.replace_document(doc, cx);
        if let Some(state) = self.show_tab(path, TabView::Post, cx).editor_state.take() {
            self.editor.update(cx, |editor, _| editor.restore_tab_state(state));
        }
    }

    fn replace_document(&mut self, doc: OpenDoc, cx: &mut Context<Self>) {
        if let (Some(path), Some(written)) =
            (&self.selected, self.editor.read(cx).last_save_started())
        {
            self.source_writes.insert(path.clone(), written);
        }
        self.selected = Some(doc.path.clone());
        self.pending_leave = None;
        self.cancel_page_preview();
        self.editor.update(cx, |editor, cx| editor.open(doc, cx));
        cx.notify();
    }

    /// Silent reload when the open file changed on disk and the buffer is
    /// clean. Dirty buffers are never clobbered.
    pub fn reload_if_changed(&mut self, cx: &mut Context<Self>) {
        self.refresh_files();
        cx.notify();
        let Some(sel) = self.selected.clone() else {
            return;
        };
        if self.trashing_selected() || self.editor.read(cx).is_dirty() {
            return;
        }
        match OpenDoc::load(&sel) {
            Ok(doc) if !self.editor.read(cx).matches_disk(&doc) => self.replace_document(doc, cx),
            Ok(_) => {}
            Err(error) => {
                self.add_notice(format!("Could not reload {}: {error}", sel.display()), cx);
            }
        }
    }

    fn new_entry_path(
        &self,
        root: &Path,
        folder: &Path,
        name: &str,
        kind: NewEntryKind,
    ) -> Result<PathBuf, String> {
        self.site
            .as_ref()
            .ok_or("Open a Hugo project first.")?
            .new_entry_path(root, folder, name, kind)
            .map_err(|error| error.to_string())
    }

    fn create_entry(
        &mut self,
        root: &Path,
        folder: &Path,
        name: &str,
        kind: NewEntryKind,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.create_task.is_some() {
            return Err("Wait for the current creation to finish.".into());
        }
        let path = self.new_entry_path(root, folder, name, kind)?;
        if self.path_being_trashed(&path) {
            return Err("That folder is being moved to Trash.".into());
        }
        let request = CreateRequest {
            root: root.into(),
            folder: folder.into(),
            name: name.into(),
            kind,
        };
        if kind != NewEntryKind::Folder {
            if let Err(message) = self.save_pending(cx) {
                let editor = self.editor.read(cx);
                if editor.conflict().is_some() {
                    self.pending_leave = Some(LeaveRequest {
                        action: LeaveAction::Create(request),
                        revision: editor.document_revision(),
                    });
                    cx.notify();
                    return Ok(());
                }
                return Err(message);
            }
        }
        self.create_in_project(request, false, cx);
        Ok(())
    }

    fn create_in_project(
        &mut self,
        request: CreateRequest,
        discard_confirmed: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(site) = self.site.clone() else {
            return;
        };
        let revision = self.editor.read(cx).document_revision();
        let worker = cx.background_executor().spawn(async move {
            let written = Instant::now();
            let result =
                site.create_entry(&request.root, &request.folder, &request.name, request.kind);
            (result, written)
        });
        self.create_task = Some(cx.spawn(async move |this, cx| {
            let (result, written) = worker.await;
            let _ = this.update(cx, |root, cx| {
                root.create_task = None;
                root.refresh_files();
                match result {
                    Ok(Some(doc)) => {
                        root.source_writes.insert(doc.path.clone(), written);
                        let current = root.editor.read(cx).document_revision();
                        if revision.document == current.document
                            && ((discard_confirmed && current == revision)
                                || root.can_leave(LeaveAction::Open(doc.path.clone()), cx))
                        {
                            root.set_document(doc, cx);
                        }
                    }
                    Ok(None) => {}
                    Err(error) => root.add_notice(error, cx),
                }
                cx.notify();
            });
        }));
    }

    fn path_being_trashed(&self, path: &Path) -> bool {
        self.trash_task
            .as_ref()
            .is_some_and(|operation| path.starts_with(&operation.path))
    }

    fn trashing_selected(&self) -> bool {
        self.selected
            .as_deref()
            .is_some_and(|path| self.path_being_trashed(path))
    }

    fn confirm_trash(
        &mut self,
        content_root: PathBuf,
        relative: PathBuf,
        kind: ContentEntryKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.trash_prompt.is_some() {
            return;
        }
        if self.trash_task.is_some() || self.create_task.is_some() {
            self.add_notice("Wait for the current file operation to finish.".into(), cx);
            return;
        }
        let Some(site) = &self.site else {
            return;
        };
        let project = site.root.clone();
        let target = content_root.join(&relative);
        let path = target.strip_prefix(&project).unwrap_or(&target).display();
        let (title, message) = match kind {
            ContentEntryKind::File => ("Move file to Trash?", path.to_string()),
            ContentEntryKind::Folder => (
                "Move folder to Trash?",
                format!("{path}\nThe folder and all its contents will be moved."),
            ),
        };
        let response = window.prompt(
            PromptLevel::Warning,
            title,
            Some(&message),
            &["Cancel", "Move to Trash"],
            cx,
        );
        self.trash_prompt = Some(cx.spawn_in(window, async move |this, cx| {
            let answer = response.await;
            let _ = this.update_in(cx, |root, window, cx| {
                root.trash_prompt = None;
                if answer == Ok(1) && root.site.as_ref().is_some_and(|site| site.root == project) {
                    root.trash_entry(content_root, relative, kind, window, cx);
                }
            });
        }));
    }

    fn trash_entry(
        &mut self,
        content_root: PathBuf,
        relative: PathBuf,
        kind: ContentEntryKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.trash_task.is_some() || self.create_task.is_some() {
            self.add_notice("Wait for the current file operation to finish.".into(), cx);
            return;
        }
        let Some(site) = self.site.clone() else {
            return;
        };
        let path = content_root.join(&relative);
        if self
            .selected
            .as_ref()
            .is_some_and(|selected| selected.starts_with(&path))
        {
            if let Err(error) = self.save_pending(cx) {
                self.report_save_error(error, cx);
                return;
            }
            self.cancel_page_preview();
        }
        let operation_path = path.clone();
        let worker = cx.background_executor().spawn(async move {
            site.trash_entry(&content_root, &relative, kind)
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = worker.await;
            let _ = this.update_in(cx, |root, window, cx| {
                let removed_selection = root.trashing_selected() && result.is_ok();
                root.trash_task = None;
                match result {
                    Ok(()) => {
                        // Preserve any input queued before the editor was hidden.
                        let save = if removed_selection {
                            root.save_pending(cx)
                        } else {
                            Ok(())
                        };
                        if let Err(error) = save {
                            root.report_save_error(error, cx);
                        } else {
                            root.remove_tabs(|path| path.starts_with(&operation_path), window, cx);
                        }
                        root.source_writes
                            .retain(|path, _| !path.starts_with(&operation_path));
                        root.sidebar.update(cx, |sidebar, _| {
                            sidebar.remove_expanded_folders(&operation_path);
                        });
                    }
                    Err(error) => root.add_notice(
                        format!("Could not move {} to Trash. {error}", operation_path.display()),
                        cx,
                    ),
                }
                root.refresh_files();
                cx.notify();
            });
        });
        self.trash_task = Some(TrashTask { path, _task: task });
        cx.notify();
    }

    fn save_recovery_copy(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.recovery_copy.is_some() {
            return;
        }
        let editor = self.editor.read(cx);
        let Some(path) = editor.doc_path() else {
            return;
        };
        let revision = editor.document_revision();
        let directory = path.parent().unwrap_or(Path::new("."));
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let response = cx.prompt_for_new_path(directory, Some(&format!("{stem}-copy.md")));
        self.recovery_copy = Some(cx.spawn(async move |this, cx| {
            let selected = response.await;
            let result = match selected {
                Ok(Ok(Some(path))) => {
                    let snapshot = this
                        .update(cx, |root, cx| {
                            let editor = root.editor.read(cx);
                            let current = editor.document_revision();
                            (editor.conflict().is_some() && current.document == revision.document)
                                .then(|| editor.snapshot_document().map(|doc| (current, doc)))
                                .flatten()
                        })
                        .ok()
                        .flatten();
                    if let Some((revision, doc)) = snapshot {
                        cx.background_executor()
                            .spawn(async move {
                                doc.save_copy(&path)
                                    .map(|()| Some((revision, path.clone())))
                                    .map_err(|error| {
                                        format!(
                                            "Could not save a copy to {}: {error}",
                                            path.display()
                                        )
                                    })
                            })
                            .await
                    } else {
                        Ok(None)
                    }
                }
                Ok(Ok(None)) => Ok(None),
                Ok(Err(error)) => Err(format!("Could not open the save picker: {error}")),
                Err(_) => Err("The save picker did not return a result.".into()),
            };
            let _ = this.update(cx, |root, cx| {
                root.recovery_copy = None;
                match result {
                    Ok(Some((revision, path))) => {
                        root.editor
                            .update(cx, |editor, cx| editor.record_copy(revision, cx));
                        root.add_notice(format!("Copy saved to {}", path.display()), cx);
                    }
                    Ok(None) => {}
                    Err(error) => root.add_notice(error, cx),
                }
            });
        }));
    }

    fn reload_recovery(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.recovery_reload.is_some() {
            return;
        }
        let editor = self.editor.read(cx);
        let revision = editor.document_revision();
        if editor.current_revision_copied() {
            self.load_document_from_disk(cx);
            return;
        }
        let response = window.prompt(
            PromptLevel::Warning,
            "Reload from disk?",
            Some("The open post has edits that have not been saved to a copy."),
            &["Cancel", "Discard Edits and Reload"],
            cx,
        );
        self.recovery_reload = Some(cx.spawn(async move |this, cx| {
            let answer = response.await;
            let _ = this.update(cx, |root, cx| {
                root.recovery_reload = None;
                if answer == Ok(1) {
                    if root.editor.read(cx).document_revision() == revision {
                        root.load_document_from_disk(cx);
                    } else {
                        root.add_notice("The post changed during confirmation. Select Reload from Disk to try again.".into(), cx);
                    }
                }
            });
        }));
    }

    fn load_document_from_disk(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.selected.clone() {
            match OpenDoc::load(&path) {
                Ok(doc) => {
                    self.replace_document(doc, cx);
                    self.refresh_files();
                }
                Err(error) => {
                    self.add_notice(format!("Could not reload {}: {error}", path.display()), cx)
                }
            }
        }
    }

    fn leave_conflict(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.trash_task.is_some()
            && self
                .pending_leave
                .as_ref()
                .is_some_and(|request| matches!(request.action, LeaveAction::Close))
        {
            self.add_notice("Wait for the move to Trash to finish.".into(), cx);
            return;
        }
        let Some(request) = self.pending_leave.take() else {
            return;
        };
        let revision = self.editor.read(cx).document_revision();
        if request.revision != revision {
            if request.revision.document == revision.document {
                self.pending_leave = Some(LeaveRequest {
                    revision,
                    ..request
                });
            }
            cx.notify();
            return;
        }
        match request.action {
            LeaveAction::Open(path) => {
                self.load_document(path, cx);
                self.focus_active_file(window, cx);
            }
            LeaveAction::SearchMatch { path, line, query } => {
                self.load_search_match(path, line, &query, cx);
                self.focus_active_file(window, cx);
            }
            LeaveAction::OpenSource { path, line } => {
                // Discard the confirmed conflict before making the source tab active.
                if !self.path_being_trashed(&path) {
                    self.clear_loaded_post(cx);
                    self.show_source_document(path, line, window, cx);
                }
            }
            LeaveAction::CloseTab(path) => self.remove_tabs(|open| open == path, window, cx),
            LeaveAction::Project(project) => self.activate_project(project, cx),
            LeaveAction::Create(request) => self.create_in_project(request, true, cx),
            LeaveAction::Close => {
                self.stop_project_tasks();
                window.remove_window();
            }
        }
        cx.notify();
    }

    fn render_conflict(&self, cx: &mut Context<Self>, colors: Palette) -> Option<Div> {
        let editor = self.editor.read(cx);
        let conflict = editor.conflict()?.to_owned();
        let copied = editor.current_revision_copied();
        let revision = editor.document_revision();
        let leaving = self.pending_leave.is_some();
        let button = |id: &'static str, label| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::Button)
                .label_lg()
                .rounded(px(radius::DEFAULT))
                .bg(colors.surface)
                .text_color(colors.on_surface)
                .px(px(pt::SM))
                .py(px(pt::XS))
                .cursor_pointer()
                .child(label)
        };
        let mut row = div()
            .flex()
            .flex_wrap()
            .gap(px(pt::XS))
            .child(
                button("recovery-copy", "Save a Copy")
                    .on_click(cx.listener(Self::save_recovery_copy)),
            )
            .child(
                button("recovery-reload", "Reload from Disk")
                    .on_click(cx.listener(Self::reload_recovery)),
            );
        if leaving {
            let label = if copied {
                "Leave with Copy"
            } else {
                "Discard Edits and Leave"
            };
            row = row
                .child(button("recovery-leave", label).on_click(cx.listener(
                    move |root, event, window, cx| {
                        if let Some(request) = root.pending_leave.as_mut() {
                            request.revision = revision;
                        }
                        root.leave_conflict(event, window, cx);
                    },
                )))
                .child(
                    button("recovery-cancel-leave", "Stay Here").on_click(cx.listener(
                        |root, _, _, cx| {
                            root.pending_leave = None;
                            cx.notify();
                        },
                    )),
                );
        }
        Some(
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(pt::XS))
                .mx(px(pt::LG))
                .mt(px(pt::SM))
                .p(px(pt::MD))
                .rounded(px(radius::DEFAULT))
                .bg(colors.container)
                .child(
                    div()
                        .id("save-conflict")
                        .role(Role::Alert)
                        .label_lg()
                        .text_color(colors.on_surface)
                        .child(conflict),
                )
                .child(row),
        )
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::color::Palette::for_window(window);
        let moving_open_post = self.trashing_selected();
        let viewing_source = self.source_view.is_some();
        let project_root = self.site.as_ref().map(|site| site.root.as_path());
        let tabs: Vec<_> = self.tabs.iter().map(|tab| ui::tabs::Tab {
            path: &tab.path,
            tooltip_path: project_root.and_then(|root| tab.path.strip_prefix(root).ok())
                .unwrap_or(&tab.path),
            active: self.active_tab.as_ref() == Some(&tab.path),
        }).collect();
        div()
            .relative()
            .flex()
            .size_full()
            .bg(colors.surface)
            .text_color(colors.on_surface)
            .on_action(cx.listener(|root, _: &OpenProject, _, cx| root.choose_project(cx)))
            .on_action(cx.listener(Self::show_quick_picker))
            .on_action(cx.listener(Self::show_content_picker))
            .on_action(cx.listener(Self::show_project_search))
            .on_action(cx.listener(|root, _: &FindInPost, window, cx| {
                root.find_in_post(false, window, cx);
            }))
            .on_action(cx.listener(|root, _: &ReplaceInPost, window, cx| {
                root.find_in_post(true, window, cx);
            }))
            .on_action(cx.listener(|root, _: &OpenOutline, window, cx| {
                if root.selected.is_some() && root.source_view.is_none() {
                    root.sidebar_visible = true;
                    root.sidebar.update(cx, |sidebar, cx| sidebar.focus_outline(window, cx));
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|root, _: &CloseFileTab, window, cx| {
                if root.quick_picker.is_none() {
                    if let Some(path) = root.active_tab.clone() {
                        root.close_tab(path, window, cx);
                    }
                }
            }))
            .on_action(cx.listener(|root, _: &NextFileTab, window, cx| {
                root.cycle_tabs(false, window, cx);
            }))
            .on_action(cx.listener(|root, _: &PreviousFileTab, window, cx| {
                root.cycle_tabs(true, window, cx);
            }))
            .on_action(cx.listener(|root, _: &CloseEditor, window, cx| {
                if root.prepare_close(cx) {
                    window.remove_window();
                }
            }))
            .children(self.sidebar_visible.then(|| self.sidebar.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(self.top_bar.clone())
                    .children((!tabs.is_empty()).then(|| {
                        ui::tabs::render_tabs(&tabs, &self.tab_scroll, cx, colors)
                    }))
                    .children(crate::ui::notice::render_notices(self, cx, colors))
                    .children(self.render_preview_error(cx, colors))
                    .children(self.render_conflict(cx, colors))
                    .children(self.selected.as_deref().filter(|_| !viewing_source).and_then(|path| {
                        ui::top_bar::file_breadcrumb(path, project_root, colors)
                    }))
                    .children((!moving_open_post && !viewing_source).then(|| self.editor.clone()))
                    .children(self.source_view.clone())
                    .children((moving_open_post && !viewing_source).then(|| {
                        div()
                            .p(px(pt::LG))
                            .text_color(colors.on_variant)
                            .child("Moving to Trash…")
                    })),
            )
            .children((self.drawer_open && self.has_active_post()).then(|| self.drawer.clone()))
            .children(self.render_quick_picker(cx, colors))
    }
}

fn site_dir_arg() -> PathBuf {
    std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

fn bind_shortcuts(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-o", OpenProject, None),
        KeyBinding::new("ctrl-o", OpenProject, None),
        KeyBinding::new("cmd-p", ui::quick_open::OpenQuickPicker, None),
        KeyBinding::new("ctrl-p", ui::quick_open::OpenQuickPicker, None),
        KeyBinding::new("cmd-shift-f", ui::quick_open::OpenContentPicker, None),
        KeyBinding::new("ctrl-shift-f", ui::quick_open::OpenContentPicker, None),
        KeyBinding::new("cmd-k", ui::quick_open::OpenProjectSearch, None),
        KeyBinding::new("ctrl-k", ui::quick_open::OpenProjectSearch, None),
        KeyBinding::new("cmd-shift-o", OpenOutline, None),
        KeyBinding::new("ctrl-shift-o", OpenOutline, None),
        KeyBinding::new("cmd-f", FindInPost, None),
        KeyBinding::new("ctrl-f", FindInPost, None),
        KeyBinding::new("cmd-alt-f", ReplaceInPost, None),
        KeyBinding::new("ctrl-h", ReplaceInPost, None),
        KeyBinding::new("cmd-w", CloseFileTab, None),
        KeyBinding::new("ctrl-w", CloseFileTab, None),
        KeyBinding::new("ctrl-tab", NextFileTab, None),
        KeyBinding::new("ctrl-shift-tab", PreviousFileTab, None),
        KeyBinding::new("cmd-q", CloseEditor, None),
        KeyBinding::new("ctrl-q", CloseEditor, None),
        KeyBinding::new("cmd-s", SaveDoc, Some("Editor")),
        KeyBinding::new("ctrl-s", SaveDoc, Some("Editor")),
        KeyBinding::new("cmd-s", SaveDoc, Some("DrawerField")),
        KeyBinding::new("ctrl-s", SaveDoc, Some("DrawerField")),
        KeyBinding::new("cmd-b", BoldSel, Some("Editor")),
        KeyBinding::new("ctrl-b", BoldSel, Some("Editor")),
        KeyBinding::new("cmd-i", ItalicSel, Some("Editor")),
        KeyBinding::new("ctrl-i", ItalicSel, Some("Editor")),
        KeyBinding::new("cmd-a", SelectAll, Some("Editor")),
        KeyBinding::new("ctrl-a", SelectAll, Some("Editor")),
        KeyBinding::new("cmd-c", CopySel, Some("Editor")),
        KeyBinding::new("ctrl-c", CopySel, Some("Editor")),
        KeyBinding::new("cmd-x", CutSel, Some("Editor")),
        KeyBinding::new("ctrl-x", CutSel, Some("Editor")),
        KeyBinding::new("cmd-v", PasteSel, Some("Editor")),
        KeyBinding::new("ctrl-v", PasteSel, Some("Editor")),
        KeyBinding::new("cmd-z", UndoDoc, Some("Editor")),
        KeyBinding::new("ctrl-z", UndoDoc, Some("Editor")),
        KeyBinding::new("cmd-shift-z", RedoDoc, Some("Editor")),
        KeyBinding::new("ctrl-shift-z", RedoDoc, Some("Editor")),
        KeyBinding::new("ctrl-y", RedoDoc, Some("Editor")),
        KeyBinding::new("ctrl-insert", CopySel, Some("Editor")),
        KeyBinding::new("shift-insert", PasteSel, Some("Editor")),
        KeyBinding::new("shift-delete", CutSel, Some("Editor")),
        KeyBinding::new("cmd-\\", ToggleSidebar, None),
        KeyBinding::new("ctrl-\\", ToggleSidebar, None),
        KeyBinding::new("cmd-shift-m", ToggleMarkdown, Some("Editor")),
        KeyBinding::new("ctrl-shift-m", ToggleMarkdown, Some("Editor")),
    ]);
}

fn main() {
    let start = site_dir_arg();
    let start = if start.is_relative() {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(start)
    } else {
        start
    };

    let platform = gpui_platform::current_platform(false);
    let italic = ui::italic::ItalicGlyphs::new(platform.text_system());
    gpui::Application::with_platform(platform)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            cx.set_global(italic);
            if let Err(err) = theme::register_fonts(cx) {
                eprintln!("Could not register editor fonts: {err}");
            }
            bind_shortcuts(cx);
            let start = start.clone();
            cx.open_window(
                WindowOptions {
                    app_id: Some("santuri".into()),
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(1280.0), px(800.0)),
                        cx,
                    ))),
                    ..Default::default()
                },
                move |window, cx| {
                    let editor = cx.new(Editor::new);
                    let sidebar = cx.new(|_| Sidebar::new());
                    let top_bar = cx.new(|_| TopBar::new());
                    let drawer = cx.new(|_| SettingsDrawer::new());
                    let root = cx.new(|_| {
                        Root::new(
                            None,
                            top_bar.clone(),
                            sidebar.clone(),
                            editor.clone(),
                            drawer,
                        )
                    });
                    root.update(cx, |root, cx| {
                        root.after_build(window, cx);
                        root.lookup_project(&start, false, cx);
                    });
                    let sidebar_keys = root.clone();
                    cx.on_action(move |_: &ToggleSidebar, cx: &mut App| {
                        sidebar_keys.update(cx, |root, cx| root.toggle_sidebar(cx));
                    });
                    root
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext, WindowHandle};
    use std::{fs, path::Path};

    struct PostFixture {
        dir: PathBuf,
        first: PathBuf,
        second: PathBuf,
    }

    impl PostFixture {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("santuri-{name}-{}", std::process::id()));
            fs::create_dir_all(dir.join("content/posts")).unwrap();
            let dir = dir.canonicalize().unwrap();
            let posts = dir.join("content/posts");
            fs::write(dir.join("hugo.toml"), "title = \"Test site\"\n").unwrap();
            let first = posts.join("first.md");
            let second = posts.join("second.md");
            fs::write(&first, "First post").unwrap();
            fs::write(&second, "Second post").unwrap();
            Self { dir, first, second }
        }

        fn open(&self, cx: &mut TestAppContext) -> WindowHandle<Root> {
            let first = self.first.clone();
            cx.add_window(move |window, cx| {
                let editor = cx.new(Editor::new);
                let sidebar = cx.new(|_| Sidebar::new());
                let top_bar = cx.new(|_| TopBar::new());
                let drawer = cx.new(|_| SettingsDrawer::new());
                let mut root = Root::new(None, top_bar, sidebar, editor, drawer);
                root.after_build(window, cx);
                root.open_file(first, window, cx);
                root
            })
        }

        fn site(&self) -> ResolvedProject {
            resolve_project(&self.dir).unwrap().unwrap()
        }

        fn block_save(&self) {
            fs::rename(&self.first, self.first.with_extension("backup")).unwrap();
            fs::create_dir(&self.first).unwrap();
        }

        fn restore_original_file(&self) {
            fs::remove_dir(&self.first).unwrap();
            fs::rename(self.first.with_extension("backup"), &self.first).unwrap();
        }
    }

    impl Drop for PostFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn type_pending_edit(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.simulate_input("Pending ");
        cx.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert!(root.read(cx).editor.read(cx).is_dirty());
        });
    }

    fn assert_pending_post_is_open(cx: &mut VisualTestContext, first: &Path) {
        cx.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            let root = root.read(cx);
            let editor = root.editor.read(cx);
            assert_eq!(root.selected.as_deref(), Some(first));
            assert!(editor.is_dirty());
            assert_eq!(editor.document_body(), "Pending First post");
            assert!(
                root.notices()
                    .iter()
                    .any(|notice| notice.text.starts_with("Could not save"))
                    || root.editor.read(cx).conflict().is_some()
            );
        });
    }

    #[gpui::test]
    fn breadcrumb_tracks_the_open_filename_with_the_sidebar_hidden(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("open-file-breadcrumb");
        let nested = fixture.dir.join("content/posts/2026/note.md");
        fs::create_dir_all(nested.parent().unwrap()).unwrap();
        fs::write(
            &nested,
            "+++\ntitle = \"A different display title\"\n+++\nBody",
        )
        .unwrap();
        let window = fixture.open(cx);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.open_project(&fixture.dir, cx);
            });
        });
        view.run_until_parked();
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.open_file(fixture.first.clone(), window, cx)
            });
        });
        view.run_until_parked();

        assert!(
            view.debug_bounds("breadcrumb:content/posts/first.md")
                .is_some()
        );

        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.toggle_sidebar(cx);
                root.open_file(nested, window, cx);
            });
        });
        view.run_until_parked();

        assert!(
            view.debug_bounds("breadcrumb:content/posts/2026/note.md")
                .is_some()
        );
        assert!(
            view.debug_bounds("breadcrumb:content/posts/first.md")
                .is_none()
        );
    }

    #[gpui::test]
    fn switching_posts_saves_pending_edits(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("switch-pending-post");
        let window = fixture.open(cx);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        type_pending_edit(&mut cx);

        cx.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.open_file(fixture.second.clone(), window, cx);
            });
            assert_eq!(root.read(cx).selected.as_ref(), Some(&fixture.second));
        });

        assert_eq!(
            OpenDoc::load(&fixture.first).unwrap().body,
            "Pending First post"
        );
        assert_eq!(OpenDoc::load(&fixture.second).unwrap().body, "Second post");
    }

    #[gpui::test]
    fn file_tabs_switch_and_close_without_losing_edits(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("file-tabs");
        let window = fixture.open(cx);
        cx.update(bind_shortcuts);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        type_pending_edit(&mut view);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.open_file(fixture.second.clone(), window, cx);
                root.open_file(fixture.second.clone(), window, cx);
                assert_eq!(root.tabs.len(), 2);
            });
        });
        view.run_until_parked();
        assert_eq!(OpenDoc::load(&fixture.first).unwrap().body, "Pending First post");
        view.simulate_input("Another ");

        let first = view.debug_bounds("file-tab:first.md").unwrap();
        view.simulate_click(first.center(), gpui::Modifiers::none());
        view.simulate_input("edit ");
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(root.read(cx).editor.read(cx).document_body(), "Pending edit First post");
        });
        view.simulate_keystrokes("ctrl-z ctrl-z");
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(root.read(cx).editor.read(cx).document_body(), "First post");
        });
        view.simulate_keystrokes("ctrl-tab");
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(root.read(cx).active_tab.as_ref(), Some(&fixture.second));
        });
        view.simulate_keystrokes("ctrl-shift-tab");

        let close_second = view.debug_bounds("close-file-tab:second.md").unwrap();
        view.simulate_click(close_second.center(), gpui::Modifiers::none());
        view.run_until_parked();
        assert!(view.debug_bounds("file-tab:second.md").is_none());
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(root.read(cx).active_tab.as_ref(), Some(&fixture.first));
        });
        assert_eq!(OpenDoc::load(&fixture.second).unwrap().body, "Another Second post");

        view.simulate_input("Final ");
        view.simulate_keystrokes("ctrl-w");
        view.run_until_parked();
        assert!(view.debug_bounds("file-tabs").is_none());
        assert!(view.debug_bounds("preview-toggle").is_none());
        assert!(view.debug_bounds("settings-toggle").is_none());
        assert_eq!(OpenDoc::load(&fixture.first).unwrap().body, "Final First post");
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert!(root.read(cx).selected.is_none());
        });
    }

    #[gpui::test]
    fn closing_a_file_tab_keeps_conflicting_edits_until_the_user_decides(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("file-tab-conflict");
        let window = fixture.open(cx);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        type_pending_edit(&mut view);
        fs::write(&fixture.first, "Written by another editor").unwrap();
        let close = view.debug_bounds("close-file-tab:first.md").unwrap();
        view.simulate_click(close.center(), gpui::Modifiers::none());
        view.run_until_parked();
        assert_pending_post_is_open(&mut view, &fixture.first);
        let leave = view.debug_bounds("recovery-leave").unwrap();
        view.simulate_click(leave.center(), gpui::Modifiers::none());
        view.run_until_parked();
        assert!(view.debug_bounds("file-tabs").is_none());
        assert_eq!(fs::read_to_string(&fixture.first).unwrap(), "Written by another editor");
    }

    #[gpui::test]
    fn opening_a_draft_from_the_writing_header_saves_the_current_post(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("switch-via-draft-menu");
        let window = fixture.open(cx);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.files.push(FileEntry {
                    path: fixture.second.clone(),
                    rel: "posts/second.md".into(),
                    title: "Second post".into(),
                    draft: true,
                    tags: Vec::new(),
                    categories: Vec::new(),
                });
                root.toggle_sidebar(cx);
            });
        });
        type_pending_edit(&mut cx);

        for id in ["drafts-trigger", "draft-0"] {
            let bounds = cx.debug_bounds(id).unwrap();
            cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        }

        cx.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(
                root.read(cx).selected.as_deref(),
                Some(fixture.second.as_path())
            );
        });
        let saved = fs::read_to_string(&fixture.first).unwrap();
        assert!(saved.contains("Pending First post"));
    }

    #[gpui::test]
    fn project_picker_saves_the_previous_post_and_opens_the_chosen_site(cx: &mut TestAppContext) {
        let current = PostFixture::new("choose-project-current");
        let next = PostFixture::new("choose-project-next");
        let window = current.open(cx);
        cx.update(bind_shortcuts);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        type_pending_edit(&mut view);

        let button = view
            .debug_bounds("open-project")
            .expect("Open Hugo Project button");
        view.simulate_click(button.center(), gpui::Modifiers::none());
        cx.simulate_path_prompt_response(|options| {
            assert!(options.directories && !options.files && !options.multiple);
            Some(vec![next.dir.clone()])
        });
        view.run_until_parked();

        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            let root = root.read(cx);
            assert_eq!(root.site_ref().unwrap().root, next.dir);
            assert!(root.selected.is_none());
            assert!(root.tabs.is_empty());
            assert_eq!(root.files.len(), 2);
        });
        assert_eq!(
            OpenDoc::load(&current.first).unwrap().body,
            "Pending First post"
        );
        assert!(view.debug_bounds("file-tabs").is_none());
        assert!(view.debug_bounds("preview-toggle").is_none());
        assert!(view.debug_bounds("settings-toggle").is_none());
        view.simulate_keystrokes("ctrl-p");
        assert!(view.debug_bounds("quick-open-overlay").is_some());
        view.simulate_input("second.md");
        view.simulate_keystrokes("enter");
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(root.read(cx).selected.as_ref(), Some(&next.second));
        });
        view.run_until_parked();
        assert!(view.debug_bounds("preview-toggle").is_some());
        assert!(view.debug_bounds("settings-toggle").is_some());
    }

    #[gpui::test]
    fn project_picker_cancellation_preserves_pending_edits(cx: &mut TestAppContext) {
        let current = PostFixture::new("cancel-project-dialog");
        let window = current.open(cx);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        type_pending_edit(&mut view);

        let button = view
            .debug_bounds("open-project")
            .expect("Open Hugo Project button");
        view.simulate_click(button.center(), gpui::Modifiers::none());
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|_| None);
        view.run_until_parked();

        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            let root = root.read(cx);
            assert_eq!(root.selected.as_ref(), Some(&current.first));
            assert!(root.editor.read(cx).is_dirty());
        });
        assert_eq!(fs::read_to_string(&current.first).unwrap(), "First post");
    }

    #[gpui::test]
    fn project_picker_keeps_both_edits_when_the_open_file_changed_on_disk(cx: &mut TestAppContext) {
        let current = PostFixture::new("conflicting-project-current");
        let next = PostFixture::new("conflicting-project-next");
        let window = current.open(cx);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        type_pending_edit(&mut view);
        fs::write(&current.first, "Written by another editor").unwrap();

        let button = view.debug_bounds("open-project").unwrap();
        view.simulate_click(button.center(), gpui::Modifiers::none());
        cx.simulate_path_prompt_response(|_| Some(vec![next.dir.clone()]));
        view.run_until_parked();

        assert_pending_post_is_open(&mut view, &current.first);
        assert_eq!(
            fs::read_to_string(&current.first).unwrap(),
            "Written by another editor"
        );
    }

    #[gpui::test]
    fn copy_and_reload_recover_a_conflict_through_the_notice(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("recover-conflict");
        let window = fixture.open(cx);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        type_pending_edit(&mut view);
        fs::write(&fixture.first, "Disk revision").unwrap();
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.open_file(fixture.second.clone(), window, cx)
            });
        });
        view.run_until_parked();
        assert_pending_post_is_open(&mut view, &fixture.first);

        let copy = fixture.dir.join("recovered.md");
        let button = view.debug_bounds("recovery-copy").unwrap();
        view.simulate_click(button.center(), gpui::Modifiers::none());
        cx.simulate_new_path_selection(|_| Some(copy.clone()));
        view.run_until_parked();
        assert_eq!(fs::read_to_string(&copy).unwrap(), "Pending First post");
        assert_eq!(fs::read_to_string(&fixture.first).unwrap(), "Disk revision");
        assert_pending_post_is_open(&mut view, &fixture.first);

        view.simulate_input("Newer ");
        let reload = view.debug_bounds("recovery-reload").unwrap();
        view.simulate_click(reload.center(), gpui::Modifiers::none());
        view.simulate_keystrokes("escape");
        view.run_until_parked();
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            let editor = root.read(cx).editor.read(cx);
            assert_eq!(editor.document_body(), "Pending Newer First post");
            assert!(!editor.current_revision_copied());
        });

        view.simulate_click(reload.center(), gpui::Modifiers::none());
        click_confirmation_action(&mut view, "confirmation-action-1");
        view.run_until_parked();
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            let editor = root.read(cx).editor.read(cx);
            assert_eq!(editor.document_body(), "Disk revision");
            assert!(editor.conflict().is_none());
        });
    }

    #[gpui::test]
    fn switching_posts_keeps_the_current_edit_when_saving_fails(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("switch-unsavable-post");
        let window = fixture.open(cx);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        type_pending_edit(&mut cx);
        fixture.block_save();

        cx.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.open_file(fixture.second.clone(), window, cx);
            });
        });

        assert_pending_post_is_open(&mut cx, &fixture.first);
    }

    #[gpui::test]
    fn folder_context_menu_creates_a_directory_then_opens_a_file_inside_it(
        cx: &mut TestAppContext,
    ) {
        let fixture = PostFixture::new("sidebar-folder-create");
        fs::create_dir(fixture.dir.join("content/gallery")).unwrap();
        let window = fixture.open(cx);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| root.open_project(&fixture.dir, cx));
        });
        view.run_until_parked();

        for (row, command, name) in [
            ("dir-gallery", "new-folder-here", "reviews"),
            ("dir-gallery/reviews", "new-file-here", "a-review"),
        ] {
            click_tree_command(&mut view, row, command);
            view.simulate_input(name);
            view.simulate_keystrokes("enter");
            view.run_until_parked();
        }

        let path = fixture.dir.join("content/gallery/reviews/a-review.md");
        let doc = OpenDoc::load(&path).unwrap();
        assert_eq!(doc.fm.get_bool("draft"), Some(true));
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(root.read(cx).selected.as_ref(), Some(&path));
        });
    }

    fn click_tree_command(
        view: &mut VisualTestContext,
        row: &'static str,
        command: &'static str,
    ) {
        let row = view
            .debug_bounds(row)
            .expect("entry in the content tree");
        let center = row.center();
        let right = gpui::MouseButton::Right;
        let modifiers = gpui::Modifiers::none();
        view.simulate_mouse_down(center, right, modifiers);
        view.simulate_mouse_up(center, right, modifiers);
        let item = view
            .debug_bounds(command)
            .expect("folder context menu command");
        view.simulate_click(item.center(), gpui::Modifiers::none());
    }

    fn click_confirmation_action(view: &mut VisualTestContext, action: &'static str) {
        let button = view.debug_bounds(action).expect("confirmation button");
        view.simulate_click(button.center(), gpui::Modifiers::none());
    }

    #[gpui::test]
    fn search_shortcuts_find_text_and_reveal_content_folders(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("search-content-tree");
        let folder = fixture.dir.join("content/reference/راهنما");
        fs::create_dir_all(&folder).unwrap();
        let window = fixture.open(cx);
        cx.update(bind_shortcuts);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| root.open_project(&fixture.first, cx));
        });
        view.run_until_parked();

        view.simulate_keystrokes("ctrl-p");
        assert!(view.debug_bounds("quick-open-overlay").is_some());
        view.simulate_keystrokes("ctrl-f");
        assert!(view.debug_bounds("quick-open-overlay").is_none());
        assert!(view.debug_bounds("post-find-bar").is_some());
        view.simulate_input("post");
        let replace = view.debug_bounds("find-show-replace").unwrap();
        view.simulate_click(replace.center(), gpui::Modifiers::none());
        view.simulate_input("Updated");
        let replace_all = view.debug_bounds("find-replace-all").unwrap();
        view.simulate_click(replace_all.center(), gpui::Modifiers::none());
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(root.read(cx).editor.read(cx).document_body(), "First Updated");
        });

        view.simulate_keystrokes("ctrl-shift-f");
        view.simulate_input("content/reference/راهنما");
        view.simulate_keystrokes("enter");
        assert!(view.debug_bounds("quick-open-overlay").is_none());
        assert!(view.debug_bounds("dir-reference/راهنما").is_some());

        view.simulate_keystrokes("ctrl-shift-f");
        view.simulate_input("second.md");
        view.simulate_keystrokes("enter");
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(root.read(cx).selected.as_ref(), Some(&fixture.second));
        });
        assert_eq!(fs::read_to_string(&fixture.first).unwrap(), "First Updated");
    }

    #[gpui::test]
    fn project_search_shortcut_reads_unsaved_text_and_jumps_to_other_posts(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let fixture = PostFixture::new("universal-search");
        fs::write(&fixture.second, "+++\ntitle = 'Second'\n+++\nIntro\n\nA unique match here").unwrap();
        let window = fixture.open(cx);
        cx.update(bind_shortcuts);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| root.open_project(&fixture.first, cx));
        });
        view.run_until_parked();

        view.simulate_input("جستجوی زنده ");
        view.simulate_keystrokes("ctrl-k");
        view.simulate_input("جستجوی زنده");
        view.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(110));
        view.run_until_parked();
        assert!(view.debug_bounds("quick-open-result-0").is_some());
        assert_eq!(fs::read_to_string(&fixture.first).unwrap(), "First post");
        view.simulate_keystrokes("escape ctrl-k");
        view.simulate_input("unique match");
        view.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(110));
        view.run_until_parked();
        assert!(view.debug_bounds("quick-open-result-0").is_some());
        view.simulate_keystrokes("enter ctrl-c");
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(root.read(cx).selected.as_ref(), Some(&fixture.second));
        });
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
            Some("unique match")
        );
    }

    #[gpui::test]
    fn project_search_opens_a_source_file_at_the_match(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("source-search");
        let config = fixture.dir.join("config");
        fs::create_dir(&config).unwrap();
        fs::write(
            config.join("custom.toml"),
            format!("{}\nbrand = 'offscreen-match'\n", "# comment\n".repeat(120)),
        ).unwrap();
        let window = fixture.open(cx);
        cx.update(bind_shortcuts);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| root.open_project(&fixture.first, cx));
        });
        view.run_until_parked();

        view.simulate_keystrokes("ctrl-k");
        view.simulate_input("offscreen-match");
        view.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(110));
        view.run_until_parked();
        assert!(view.debug_bounds("quick-open-result-0").is_some());
        view.simulate_keystrokes("enter");
        view.run_until_parked();
        assert!(view.debug_bounds("source-view").is_some());
        assert!(view.debug_bounds("source-line-122").is_some());
        assert!(view.debug_bounds("preview-toggle").is_none());
        assert!(view.debug_bounds("settings-toggle").is_none());
        let first = view.debug_bounds("file-tab:first.md").unwrap();
        let source = view.debug_bounds("file-tab:custom.toml").unwrap();
        view.simulate_click(first.center(), gpui::Modifiers::none());
        view.run_until_parked();
        assert!(view.debug_bounds("source-view").is_none());
        view.simulate_click(source.center(), gpui::Modifiers::none());
        view.run_until_parked();
        assert!(view.debug_bounds("source-line-122").is_some());
        view.simulate_keystrokes("escape");
        view.run_until_parked();
        assert!(view.debug_bounds("source-view").is_none());
        assert!(view.debug_bounds("file-tab:custom.toml").is_none());
        assert!(view.debug_bounds("preview-toggle").is_some());
        assert!(view.debug_bounds("settings-toggle").is_some());
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(root.read(cx).selected.as_ref(), Some(&fixture.first));
            assert_eq!(root.read(cx).active_tab.as_ref(), Some(&fixture.first));
        });
    }

    #[gpui::test]
    fn post_settings_previews_the_existing_and_replaced_cover(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("drawer-cover-preview");
        fs::write(
            fixture.dir.join("hugo.toml"),
            "baseURL = 'https://example.test/blog/'\nstaticDir = 'site-static'\n[params]\nfeaturedImageField = 'image'\n",
        )
        .unwrap();
        fs::write(&fixture.first, "---\nimage: images/old.png\n---\nFirst post").unwrap();
        let images = fixture.dir.join("site-static/images");
        fs::create_dir_all(&images).unwrap();
        let image = image::RgbaImage::from_pixel(16, 9, image::Rgba([31, 129, 193, 255]));
        image.save(images.join("old.png")).unwrap();
        let replacement = fixture.dir.join("new cover.png");
        image.save(&replacement).unwrap();
        let bundle = fixture.dir.join("content/posts/bundle");
        fs::create_dir(&bundle).unwrap();
        let bundle_post = bundle.join("index.md");
        fs::write(&bundle_post, "Bundled post").unwrap();

        let window = fixture.open(cx);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| root.open_project(&fixture.first, cx));
        });
        view.run_until_parked();
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, Root::toggle_drawer);
        });
        view.run_until_parked();
        let preview = view.debug_bounds("drawer-cover-preview").expect("existing cover");
        assert!(preview.size.height > px(0.0));

        let picker = view.debug_bounds("drawer-cover-pick").unwrap();
        view.simulate_click(picker.center(), gpui::Modifiers::none());
        cx.simulate_path_prompt_response(|_| Some(vec![replacement.clone()]));
        view.run_until_parked();
        assert!(view.debug_bounds("drawer-cover-preview").is_some());
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                assert_eq!(
                    root.editor.read(cx).fm_str("image"),
                    "/blog/images/new%20cover.png"
                );
                root.open_file(fixture.second.clone(), window, cx);
            });
        });
        view.run_until_parked();
        assert!(view.debug_bounds("drawer-cover-preview").is_none());
        let saved = OpenDoc::load(&fixture.first).unwrap();
        assert_eq!(saved.fm.get_str("image").unwrap(), "/blog/images/new%20cover.png");
        assert!(saved.fm.get_str("cover").is_none());
        assert!(images.join("new cover.png").is_file());

        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| root.open_file(bundle_post.clone(), window, cx));
        });
        view.run_until_parked();
        let picker = view.debug_bounds("drawer-cover-pick").unwrap();
        view.simulate_click(picker.center(), gpui::Modifiers::none());
        cx.simulate_path_prompt_response(|_| Some(vec![replacement.clone()]));
        view.run_until_parked();
        assert!(view.debug_bounds("drawer-cover-preview").is_some());
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| root.save_pending(cx).unwrap());
        });
        let saved = OpenDoc::load(&bundle_post).unwrap();
        assert_eq!(saved.fm.get_str("image").unwrap(), "new cover.png");
        assert!(bundle.join("new cover.png").is_file());
    }

    #[gpui::test]
    fn trash_confirmation_uses_the_editor_palette_and_defaults_to_cancel(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("sidebar-trash-theme");
        let window = fixture.open(cx);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| root.open_project(&fixture.dir, cx));
        });
        view.run_until_parked();

        click_tree_command(&mut view, "dir-posts", "trash-content-entry");
        let dialog = view.debug_bounds("confirmation").unwrap();
        view.update(|window, _| {
            assert!(window.has_active_prompt());
            let expected = Palette::for_window(window).drawer.into();
            let width = f32::from(dialog.size.width) * window.scale_factor();
            assert!(window.painted_quads().iter().any(|quad| {
                quad.background.as_solid() == Some(expected)
                    && (quad.bounds.size.width.0 - width).abs() <= 1.0
            }));
        });
        view.simulate_keystrokes("enter");
        view.run_until_parked();
        assert!(view.debug_bounds("confirmation").is_none());
        assert!(fixture.first.is_file());
    }

    #[gpui::test]
    #[ignore = "moves disposable files to the operating system Trash"]
    fn file_tree_trashes_files_and_folders_after_confirmation(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("sidebar-trash");
        let posts = fixture.dir.join("content/posts");
        fs::write(posts.join("cover.png"), "bundle resource").unwrap();
        let window = fixture.open(cx);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| root.open_project(&fixture.first, cx));
        });
        view.run_until_parked();

        let folder = view.debug_bounds("dir-posts").unwrap();
        view.simulate_click(folder.center(), gpui::Modifiers::none());
        let file = "file:posts/first.md";
        let second = view.debug_bounds("file:posts/second.md").unwrap();
        view.simulate_click(second.center(), gpui::Modifiers::none());
        let first = view.debug_bounds("file-tab:first.md").unwrap();
        view.simulate_click(first.center(), gpui::Modifiers::none());
        click_tree_command(&mut view, file, "trash-content-entry");
        click_confirmation_action(&mut view, "confirmation-action-0");
        view.run_until_parked();
        assert!(fixture.first.is_file());

        click_tree_command(&mut view, file, "trash-content-entry");
        click_confirmation_action(&mut view, "confirmation-action-1");
        view.run_until_parked();
        assert!(!fixture.first.exists());
        assert!(fixture.second.is_file());
        assert!(view.debug_bounds(file).is_none());
        assert!(view.debug_bounds("file-tab:first.md").is_none());
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(root.read(cx).selected.as_ref(), Some(&fixture.second));
            assert_eq!(root.read(cx).active_tab.as_ref(), Some(&fixture.second));
        });

        let row = view.debug_bounds("file:posts/second.md").unwrap();
        view.simulate_click(row.center(), gpui::Modifiers::none());
        type_pending_edit(&mut view);
        click_tree_command(&mut view, "dir-posts", "trash-content-entry");
        view.simulate_keystrokes("tab enter");
        view.run_until_parked();
        assert!(!posts.exists());
        assert!(view.debug_bounds("dir-posts").is_none());
        assert!(view.debug_bounds("file-tabs").is_none());
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert!(root.read(cx).selected.is_none());
        });
    }

    #[gpui::test]
    fn empty_project_can_create_a_file_from_the_content_root(cx: &mut TestAppContext) {
        let current = PostFixture::new("before-empty-content");
        let empty = PostFixture::new("empty-content");
        fs::remove_dir_all(empty.dir.join("content/posts")).unwrap();
        let window = current.open(cx);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| root.open_project(&empty.dir, cx));
        });
        view.run_until_parked();

        click_tree_command(&mut view, "content-root", "new-file-here");
        view.simulate_input("discarded");
        view.simulate_keystrokes("escape");
        assert!(!empty.dir.join("content/discarded.md").exists());
        click_tree_command(&mut view, "content-root", "new-file-here");
        view.simulate_input("welcome");
        view.simulate_keystrokes("enter");
        view.run_until_parked();
        assert!(empty.dir.join("content/welcome.md").is_file());
        assert!(!empty.dir.join("content/posts").exists());
    }

    #[gpui::test]
    fn new_file_waits_until_the_current_edit_can_be_saved(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("new-after-unsavable-post");
        let window = fixture.open(cx);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        type_pending_edit(&mut cx);
        fixture.block_save();

        cx.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.site = Some(fixture.site());
                let error = root
                    .create_entry(
                        &fixture.dir.join("content"),
                        Path::new("posts"),
                        "new-draft",
                        NewEntryKind::File,
                        cx,
                    )
                    .unwrap_err();
                assert!(error.starts_with("Could not save"));
            });
            let root = root.read(cx);
            assert_eq!(root.selected.as_ref(), Some(&fixture.first));
            assert!(root.editor.read(cx).is_dirty());
        });

        let draft_path = fixture.dir.join("content/posts/new-draft.md");
        assert!(!draft_path.exists());

        fixture.restore_original_file();
        cx.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.create_entry(
                    &fixture.dir.join("content"),
                    Path::new("posts"),
                    "new-draft",
                    NewEntryKind::File,
                    cx,
                )
                .unwrap();
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            assert_eq!(root.read(cx).selected.as_ref(), Some(&draft_path));
        });
        assert_eq!(
            OpenDoc::load(&fixture.first).unwrap().body,
            "Pending First post"
        );
        assert_eq!(
            OpenDoc::load(&draft_path).unwrap().fm.get_bool("draft"),
            Some(true)
        );
    }

    fn require_hugo() -> bool {
        let available = std::process::Command::new("hugo")
            .arg("version")
            .output()
            .is_ok_and(|output| output.status.success());
        if !available {
            assert_ne!(std::env::var("SANTURI_REQUIRE_HUGO").as_deref(), Ok("1"));
        }
        available
    }

    fn wait_for_hugo_ui(
        view: &mut VisualTestContext,
        operation: &str,
        ready: impl Fn(&Root) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(35);
        loop {
            view.run_until_parked();
            if view.update(|window, cx| {
                let root = window.root::<Root>().flatten().unwrap();
                let root = root.read(cx);
                let complete = ready(root);
                assert!(
                    complete || Instant::now() < deadline,
                    "Timed out waiting for {operation}. Preview error: {:?}. Notices: {:?}",
                    root.preview_error,
                    root.notices
                        .iter()
                        .map(|notice| notice.text.as_str())
                        .collect::<Vec<_>>(),
                );
                complete
            }) {
                return;
            }
            // GPUI can park before the editor's filesystem thread wakes the save task.
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[gpui::test]
    fn hugo_integration_sidebar_creates_a_bundle_in_the_selected_language(cx: &mut TestAppContext) {
        if !require_hugo() {
            return;
        }
        let fixture = PostFixture::new("sidebar-multilingual-bundle");
        fs::remove_dir_all(fixture.dir.join("content")).unwrap();
        fs::remove_file(fixture.dir.join("hugo.toml")).unwrap();
        for path in [
            "config/_default",
            "config/development",
            "articles-dev/posts",
            "persian/posts",
        ] {
            fs::create_dir_all(fixture.dir.join(path)).unwrap();
        }
        fs::write(fixture.dir.join("config/_default/hugo.toml"),
            "contentDir = 'articles'\n[languages.en]\nlabel = 'English'\n[languages.fa]\nlabel = 'فارسی'\ncontentDir = 'persian'\n").unwrap();
        fs::write(
            fixture.dir.join("config/development/hugo.toml"),
            "contentDir = 'articles-dev'",
        )
        .unwrap();
        fs::write(fixture.dir.join("articles-dev/posts/open.md"), "English").unwrap();
        let persian = fixture.dir.join("persian/posts/persian.md");
        fs::write(&persian, "فارسی").unwrap();
        let window = fixture.open(cx);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| root.open_project(&persian, cx));
        });
        wait_for_hugo_ui(&mut view, "the multilingual project to open", |root| {
            root.selected.as_ref() == Some(&persian)
        });

        assert!(view.debug_bounds("content-root:articles-dev").is_some());
        assert!(view.debug_bounds("content-root:persian").is_some());
        assert!(
            view.debug_bounds("breadcrumb:persian/posts/persian.md")
                .is_some()
        );
        click_tree_command(&mut view, "dir-persian/posts", "new-bundle-here");
        view.simulate_input("spring");
        assert!(view.debug_bounds("new-entry-destination").is_some());
        view.simulate_keystrokes("enter");
        let bundle = fixture.dir.join("persian/posts/spring/index.md");
        wait_for_hugo_ui(&mut view, "the new bundle to open", |root| {
            root.selected.as_ref() == Some(&bundle)
        });

        let doc = OpenDoc::load(&bundle).unwrap();
        assert_eq!(doc.fm.get_bool("draft"), Some(true));
        assert!(!fixture.dir.join("articles-dev/posts/spring").exists());
        assert!(
            view.debug_bounds("breadcrumb:persian/posts/spring/index.md")
                .is_some()
        );
    }

    #[gpui::test]
    fn hugo_integration_preview_flushes_then_reopens_the_saved_page_on_the_same_server(
        cx: &mut TestAppContext,
    ) {
        if !require_hugo() {
            return;
        }
        // The real save worker wakes the test executor from a filesystem thread.
        cx.executor().allow_parking();
        let _server_lock = hugo::server::HUGO_INTEGRATION_SERVER
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let fixture = PostFixture::new("ui-preview-request");
        fs::write(
            fixture.dir.join("hugo.toml"),
            "baseURL = 'https://example.test/blog/'",
        )
        .unwrap();
        fs::create_dir_all(fixture.dir.join("layouts/_default")).unwrap();
        fs::write(
            fixture.dir.join("layouts/_default/single.html"),
            "{{ .Content }}",
        )
        .unwrap();
        let window = fixture.open(cx);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.preview_launches = Some(Vec::new());
                root.open_project(&fixture.first, cx);
            });
        });
        wait_for_hugo_ui(&mut view, "the preview project to open", |root| {
            root.site
                .as_ref()
                .is_some_and(|site| site.root == fixture.dir)
                && root.selected.as_ref() == Some(&fixture.first)
        });
        type_pending_edit(&mut view);
        let click_preview = |view: &mut VisualTestContext| {
            view.update(|window, cx| {
                let root = window.root::<Root>().flatten().unwrap();
                root.update(cx, Root::toggle_preview);
            });
        };
        let open_page = |view: &mut VisualTestContext, launch_count| {
            click_preview(view);
            wait_for_hugo_ui(view, "the requested preview page to open", |root| {
                root.preview_error.is_some()
                    || root.preview_launches.as_ref().unwrap().len() >= launch_count
            });
        };
        open_page(&mut view, 1);
        let (first, started) = view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            let root = root.read(cx);
            assert!(root.preview_error.is_none(), "{:?}", root.preview_error);
            assert_eq!(root.preview_launches.as_ref().unwrap().len(), 1);
            (
                root.preview_launches.as_ref().unwrap()[0].clone(),
                root.preview.as_ref().unwrap().started,
            )
        });
        assert!(first.ends_with("/blog/posts/first/"), "{first}");
        assert_eq!(
            OpenDoc::load(&fixture.first).unwrap().body,
            "Pending First post"
        );

        view.simulate_input("Fresh ");
        // Model a completed auto-save before the next eye click. The clean editor
        // still needs to associate that write with Hugo's next rebuild.
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            let editor = root.read(cx).editor.clone();
            editor.update(cx, |editor, cx| editor.save_now(cx).unwrap());
            assert!(editor.read(cx).last_save_started().is_some());
            assert!(!editor.read(cx).is_dirty());
        });
        open_page(&mut view, 2);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            let root = root.read(cx);
            assert!(root.preview_error.is_none(), "{:?}", root.preview_error);
            assert_eq!(
                root.preview_launches.as_ref().unwrap(),
                &[first.clone(), first.clone()]
            );
        });
        let static_dir = fixture.dir.join("static");
        fs::create_dir(&static_dir).unwrap();
        fs::write(
            static_dir.join("attached.txt"),
            "A newly imported attachment",
        )
        .unwrap();
        open_page(&mut view, 3);
        let home = view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            let root = root.read(cx);
            let preview = root.preview.as_ref().unwrap();
            assert!(preview.started > started);
            assert!(preview.static_dir_present);
            assert!(root.preview_error.is_none(), "{:?}", root.preview_error);
            assert_eq!(root.preview_launches.as_ref().unwrap().len(), 3);
            preview.server.as_ref().unwrap().url.clone()
        });
        let home_url = url::Url::parse(&home).unwrap();
        let authority = (home_url.host_str().unwrap(), home_url.port().unwrap());
        let mut connection = std::net::TcpStream::connect(authority).unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        use std::io::{Read, Write};
        write!(
            connection,
            "GET {}attached.txt HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n",
            home_url.path(),
            authority.0,
            authority.1
        )
        .unwrap();
        let mut response = String::new();
        connection.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(
            response.ends_with("A newly imported attachment"),
            "{response}"
        );

        fs::remove_file(&fixture.first).unwrap();
        click_preview(&mut view);
        wait_for_hugo_ui(&mut view, "the missing-page preview notice", |root| {
            root.preview_error.is_some()
        });
        let action = view
            .debug_bounds("open-site-preview")
            .expect("explicit site fallback after the page lookup failed");
        view.simulate_click(action.center(), gpui::Modifiers::none());
        wait_for_hugo_ui(&mut view, "the site preview to open", |root| {
            root.preview_launches.as_ref().unwrap().len() >= 4
        });
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            let root = root.read(cx);
            assert_eq!(root.preview_launches.as_ref().unwrap().len(), 4);
            assert_eq!(root.preview_launches.as_ref().unwrap().last(), Some(&home));
        });
        assert!(view.simulate_close());
        assert!(std::net::TcpStream::connect(authority).is_err());
    }

    #[gpui::test]
    fn hugo_integration_preview_uses_a_legacy_cover_in_the_configured_field(cx: &mut TestAppContext) {
        if !require_hugo() {
            return;
        }
        cx.executor().allow_parking();
        let _server_lock = hugo::server::HUGO_INTEGRATION_SERVER
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let fixture = PostFixture::new("legacy-cover-preview");
        fs::write(
            fixture.dir.join("hugo.toml"),
            "[params]\nfeaturedImageField = 'image'\n",
        )
        .unwrap();
        let bundle = fixture.dir.join("content/posts/legacy");
        fs::create_dir(&bundle).unwrap();
        let path = bundle.join("index.md");
        fs::write(
            &path,
            "+++\ntitle = 'Legacy'\ndraft = false\ncover = 'old%20cover.png'\n+++\nOriginal body\n",
        )
        .unwrap();
        image::RgbaImage::from_pixel(16, 9, image::Rgba([31, 129, 193, 255]))
            .save(bundle.join("old cover.png"))
            .unwrap();
        fs::create_dir_all(fixture.dir.join("layouts/_default")).unwrap();
        fs::write(
            fixture.dir.join("layouts/_default/single.html"),
            r#"{{ with .Resources.GetMatch .Params.image }}<img src="{{ .RelPermalink }}">{{ else }}no cover{{ end }}"#,
        )
        .unwrap();
        let window = fixture.open(cx);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.preview_launches = Some(Vec::new());
                root.open_project(&path, cx);
            });
        });
        wait_for_hugo_ui(&mut view, "the post with the legacy cover to open", |root| {
            root.selected.as_ref() == Some(&path)
        });
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, Root::toggle_preview);
        });
        wait_for_hugo_ui(&mut view, "the legacy cover preview to open", |root| {
            root.preview_error.is_some() || !root.preview_launches.as_ref().unwrap().is_empty()
        });
        let launched = view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            let root = root.read(cx);
            assert!(root.preview_error.is_none(), "{:?}", root.preview_error);
            root.preview_launches.as_ref().unwrap()[0].clone()
        });
        let url = url::Url::parse(&launched).unwrap();
        let mut connection =
            std::net::TcpStream::connect((url.host_str().unwrap(), url.port().unwrap())).unwrap();
        connection.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        use std::io::{Read, Write};
        write!(
            connection,
            "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            url.path(),
            url.host_str().unwrap(),
        )
        .unwrap();
        let mut response = String::new();
        connection.read_to_string(&mut response).unwrap();
        assert!(response.contains("<img src=\"/posts/legacy/old%20cover.png\">"), "{response}");
        let saved = OpenDoc::load(&path).unwrap();
        assert_eq!(saved.fm.get_str("image").as_deref(), Some("old cover.png"));
        assert_eq!(saved.fm.get_str("cover").as_deref(), Some("old%20cover.png"));
        assert_eq!(saved.fm.get_bool("draft"), Some(false));
        assert_eq!(saved.body, "Original body\n");
        assert!(view.simulate_close());
    }

    #[gpui::test]
    fn closing_window_requires_pending_edits_to_be_saved(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("close-pending-post");
        let window = fixture.open(cx);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        type_pending_edit(&mut cx);
        fixture.block_save();

        assert!(!cx.simulate_close());
        assert_pending_post_is_open(&mut cx, &fixture.first);

        fixture.restore_original_file();
        assert!(cx.simulate_close());
        assert_eq!(
            OpenDoc::load(&fixture.first).unwrap().body,
            "Pending First post"
        );
    }
}
