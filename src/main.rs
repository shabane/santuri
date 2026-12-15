//! Santuri — minimalist Hugo writing editor (GPUI 0.3.0).
//!
//! Phase 2: `Root` owns shared site state (project, file list, selection,
//! sidebar/drawer visibility). Children (`TopBar`, `Sidebar`, `Editor`,
//! `SettingsDrawer`) are thin projections that call back into `Root` via
//! `Entity<Root>::update`. Verified API: `gpui_platform::application().run`
//! + `cx.open_window` (see `zed-industries/gpui@main:hello_world.rs`).

mod hugo;
mod theme;
mod ui;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::time::Duration;

use gpui::{
    App, Bounds, Context, Entity, IntoElement, KeyBinding, PathPromptOptions, QuitMode, Task,
    Window, WindowBounds, WindowOptions, actions, div, prelude::*, px, size,
};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use hugo::{
    FileEntry, HugoProject, HugoServer, OpenDoc, detect_project, open_browser, scan_content,
};
use ui::{editor::Editor, settings_drawer::SettingsDrawer, sidebar::Sidebar, top_bar::TopBar};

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
    ]
);

/// Shared application state (ADR-002). Children read via `read_with`,
/// mutate via `update`.
pub struct Root {
    site: Option<HugoProject>,
    files: Vec<FileEntry>,
    folders: Vec<PathBuf>,
    drafts_only: bool,
    quick_picker: Option<ui::quick_open::QuickPicker>,
    selected: Option<PathBuf>,
    sidebar_visible: bool,
    drawer_open: bool,
    notices: Vec<Notice>,
    top_bar: Entity<TopBar>,
    sidebar: Entity<Sidebar>,
    editor: Entity<Editor>,
    drawer: Entity<SettingsDrawer>,
    preview: Option<Preview>,
    pending_preview_cleanup: Vec<mpsc::Receiver<()>>,
    project_picker: Option<Task<()>>,
    content_watch: Option<(RecommendedWatcher, Task<()>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NewEntryKind {
    File,
    Folder,
}

struct Preview {
    cancelled: Arc<AtomicBool>,
    server: Option<HugoServer>,
    _task: Task<()>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// A user-facing notice (error toast). Rendered as a dismissible banner
/// under the top bar; see the polish track in `docs/todo.md`.
#[derive(Clone)]
pub struct Notice {
    pub text: String,
}

impl Root {
    fn new(
        site: Option<HugoProject>,
        top_bar: Entity<TopBar>,
        sidebar: Entity<Sidebar>,
        editor: Entity<Editor>,
        drawer: Entity<SettingsDrawer>,
    ) -> Self {
        let (files, folders) = site.as_ref().map(scan_content).unwrap_or_default();
        Self {
            site,
            files,
            folders,
            drafts_only: false,
            quick_picker: None,
            selected: None,
            sidebar_visible: true,
            drawer_open: false,
            notices: Vec::new(),
            top_bar,
            sidebar,
            editor,
            drawer,
            preview: None,
            pending_preview_cleanup: Vec::new(),
            project_picker: None,
            content_watch: None,
        }
    }

    /// Wire child → root handles and window lifecycle after all entities exist.
    fn after_build(&mut self, window: &Window, cx: &mut Context<Self>) {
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
        let editor = self.editor.clone();
        self.drawer
            .update(cx, |c, cx| c.set_wiring(this, editor, cx));
        self.watch_content(cx);
    }

    fn prepare_close(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.flush_pending_save(cx) {
            return false;
        }
        self.stop_project_tasks();
        true
    }

    fn stop_project_tasks(&mut self) {
        self.project_picker = None;
        self.content_watch = None;
        self.preview = None;
    }

    fn watch_content(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.site.as_ref().map(|site| site.content_dir.clone()) else {
            return;
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
            if result.is_ok_and(|event| !event.kind.is_access()) {
                let _ = tx.try_send(());
            }
        })
        .and_then(|mut watcher| {
            watcher.watch(&dir, RecursiveMode::Recursive)?;
            Ok(watcher)
        });
        let watcher = match watcher {
            Ok(watcher) => watcher,
            Err(error) => {
                self.add_notice(format!("Could not watch {}: {error}", dir.display()), cx);
                return;
            }
        };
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

    /// `content/posts/` style label for the selected file.
    fn doc_dir_label(&self) -> String {
        match (&self.site, &self.selected) {
            (Some(site), Some(sel)) => sel
                .strip_prefix(&site.content_dir)
                .ok()
                .and_then(|rel| rel.parent())
                .map(|p| {
                    let s = p.to_string_lossy().replace('\\', "/");
                    if s.is_empty() {
                        "content/".to_string()
                    } else {
                        format!("content/{s}/")
                    }
                })
                .unwrap_or_else(|| "content/".to_string()),
            _ => "content/".to_string(),
        }
    }

    pub fn site_ref(&self) -> Option<&HugoProject> {
        self.site.as_ref()
    }

    pub fn sidebar_visible(&self) -> bool {
        self.sidebar_visible
    }

    pub fn drawer_open(&self) -> bool {
        self.drawer_open
    }

    fn status_text(&self, cx: &App) -> String {
        if self.site.is_none() {
            return "No site".to_string();
        }
        self.editor.read(cx).status_text()
    }

    fn visible_files(&self) -> Vec<FileEntry> {
        self.files
            .iter()
            .filter(|f| !self.drafts_only || f.draft)
            .cloned()
            .collect()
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
        let Some(site) = detect_project(path) else {
            self.add_notice(format!("No Hugo project found in {}.", path.display()), cx);
            return;
        };
        if self
            .site
            .as_ref()
            .is_some_and(|current| current.root == site.root)
            || !self.flush_pending_save(cx)
        {
            return;
        }
        self.stop_project_tasks();
        self.site = Some(site);
        self.selected = None;
        self.drafts_only = false;
        self.drawer_open = false;
        self.sidebar_visible = true;
        self.notices.clear();
        self.sidebar
            .update(cx, |sidebar, _| sidebar.clear_expanded_folders());
        self.refresh_files();
        self.editor.update(cx, Editor::clear_document);
        if let Some(first) = self.files.first() {
            self.load_document(first.path.clone(), cx);
        }
        self.watch_content(cx);
        cx.notify();
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_visible = !self.sidebar_visible;
        cx.notify();
    }

    fn toggle_drawer(&mut self, cx: &mut Context<Self>) {
        self.drawer_open = !self.drawer_open;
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

    /// Eye icon: start `hugo server -D` on first click, then open the
    /// live URL in the system browser (ADR-003). Start failures surface
    /// as a dismissible notice instead of failing silently.
    fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview_starting() {
            return;
        }
        if self.check_preview(cx)
            && let Some(preview) = &self.preview
            && let Some(server) = &preview.server
        {
            Self::open_preview_url(server.url.clone(), preview.cancelled.clone(), cx);
            return;
        }
        let Some(site_root) = self.site.as_ref().map(|site| site.root.clone()) else {
            self.add_notice("Open a Hugo project to start Live Preview.".into(), cx);
            return;
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let task_token = cancelled.clone();
        self.pending_preview_cleanup
            .retain(|worker| worker.try_recv() == Err(TryRecvError::Empty));
        // The channel closes when the background worker has finished startup
        // or reaped its cancelled child, including when its task is dropped.
        let (cleanup, worker) = mpsc::channel();
        self.pending_preview_cleanup.push(worker);
        let task = cx.spawn(async move |this, cx| {
            let worker_token = task_token.clone();
            let startup = cx.background_executor().spawn(async move {
                let _cleanup = cleanup;
                let result = HugoServer::start(&site_root, &worker_token);
                if worker_token.load(Ordering::Relaxed) {
                    return Err("Hugo Live Preview startup was cancelled.".into());
                }
                result
            });
            let result = startup.await;
            let ready = this.update(cx, |root, cx| {
                if task_token.load(Ordering::Relaxed) {
                    return false;
                }
                match result {
                    Ok(server) => {
                        let url = server.url.clone();
                        let Some(preview) = root.preview.as_mut() else {
                            return false;
                        };
                        preview.server = Some(server);
                        cx.notify();
                        Self::open_preview_url(url, task_token.clone(), cx);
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
            server: None,
            _task: task,
        });
        cx.notify();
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

    fn open_preview_url(url: String, cancelled: Arc<AtomicBool>, cx: &mut Context<Self>) {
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

    /// Publish button: `draft = false` + immediate save. Refreshes and
    /// surfaces errors inline (already inside `root.update`, so no nested
    /// entity updates — those panic in GPUI's entity map).
    fn publish(&mut self, cx: &mut Context<Self>) {
        let result = self.editor.update(cx, |ed, cx| ed.publish(cx));
        match result {
            Ok(()) => self.refresh_files(),
            Err(msg) => self.add_notice(msg, cx),
        }
        cx.notify();
    }

    fn refresh_files(&mut self) {
        if let Some(site) = &self.site {
            (self.files, self.folders) = scan_content(site);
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

    fn flush_pending_save(&mut self, cx: &mut Context<Self>) -> bool {
        if let Err(message) = self.save_pending(cx) {
            self.add_notice(message, cx);
            return false;
        }
        true
    }

    /// Open a file: load front matter + body into the editor.
    pub fn open_file(&mut self, path: PathBuf, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.flush_pending_save(cx) {
            return;
        }
        self.load_document(path, cx);
    }

    fn load_document(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        match OpenDoc::load(&path) {
            Ok(doc) => self.set_document(doc, cx),
            Err(err) => {
                self.add_notice(format!("Could not open {}: {err}", path.display()), cx);
            }
        }
    }

    fn set_document(&mut self, doc: OpenDoc, cx: &mut Context<Self>) {
        self.selected = Some(doc.path.clone());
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
        if self.editor.read(cx).is_dirty() {
            return;
        }
        match OpenDoc::load(&sel) {
            Ok(doc) if !self.editor.read(cx).matches_disk(&doc) => self.set_document(doc, cx),
            Ok(_) => {}
            Err(error) => {
                self.add_notice(format!("Could not reload {}: {error}", sel.display()), cx);
            }
        }
    }

    fn create_entry(
        &mut self,
        folder: &Path,
        name: &str,
        kind: NewEntryKind,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let site = self.site.as_ref().ok_or("Open a Hugo project first.")?;
        let site_root = site.root.clone();
        let name = name.trim();
        let mut path = site
            .path_for_new_entry(folder, name)
            .map_err(|error| error.to_string())?;
        let create_error = |error| format!("Could not create {name}: {error}");
        match kind {
            NewEntryKind::Folder => std::fs::create_dir(&path).map_err(create_error)?,
            NewEntryKind::File => {
                if path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
                {
                    path.set_extension("md");
                } else {
                    path.set_file_name(format!("{name}.md"));
                }
                self.save_pending(cx)?;
                let title = path.file_stem().unwrap_or_default().to_string_lossy();
                let mut doc = OpenDoc::blank(&path, &site_root, &title);
                doc.save().map_err(create_error)?;
                self.set_document(doc, cx);
            }
        }
        self.refresh_files();
        cx.notify();
        Ok(())
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::color::Palette::for_window(window);
        div()
            .relative()
            .flex()
            .size_full()
            .bg(colors.surface)
            .text_color(colors.on_surface)
            .on_action(cx.listener(|root, _: &OpenProject, _, cx| root.choose_project(cx)))
            .on_action(cx.listener(Self::show_quick_picker))
            .children(self.sidebar_visible.then(|| self.sidebar.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(self.top_bar.clone())
                    .children(crate::ui::notice::render_notices(self, cx, colors))
                    .children(self.selected.as_deref().and_then(|path| {
                        let project_root = self.site.as_ref().map(|site| site.root.as_path());
                        ui::top_bar::file_breadcrumb(path, project_root, colors)
                    }))
                    .child(self.editor.clone()),
            )
            .children(self.drawer_open.then(|| self.drawer.clone()))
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
        KeyBinding::new("cmd-f", FindInPost, None),
        KeyBinding::new("ctrl-f", FindInPost, None),
        KeyBinding::new("cmd-alt-f", ReplaceInPost, None),
        KeyBinding::new("ctrl-h", ReplaceInPost, None),
        KeyBinding::new("cmd-s", SaveDoc, Some("Editor")),
        KeyBinding::new("ctrl-s", SaveDoc, Some("Editor")),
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
    let site = detect_project(&start);

    let platform = gpui_platform::current_platform(false);
    let italic = ui::italic::ItalicGlyphs::new(platform.text_system());
    gpui::Application::with_platform(platform)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
        cx.set_global(italic);
        if let Err(err) = theme::register_fonts(cx) {
            eprintln!("Could not register editor fonts: {err}");
        }
        let site = site.clone();
        bind_shortcuts(cx);
        cx.open_window(
            WindowOptions {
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
                        site,
                        top_bar.clone(),
                        sidebar.clone(),
                        editor.clone(),
                        drawer,
                    )
                });
                root.update(cx, |root, cx| {
                    root.after_build(window, cx);
                    if let Some(file) = root.files.first() {
                        root.load_document(file.path.clone(), cx);
                    }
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
            let posts = dir.join("content/posts");
            fs::create_dir_all(&posts).unwrap();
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

        fn site(&self) -> HugoProject {
            HugoProject {
                root: self.dir.clone(),
                theme: "Default".to_string(),
                content_dir: self.dir.join("content"),
            }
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
            );
        });
    }

    #[gpui::test]
    fn breadcrumb_tracks_the_open_filename_with_the_sidebar_hidden(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("open-file-breadcrumb");
        let nested = fixture.dir.join("content/posts/2026/note.md");
        fs::create_dir_all(nested.parent().unwrap()).unwrap();
        fs::write(&nested, "+++\ntitle = \"A different display title\"\n+++\nBody").unwrap();
        let window = fixture.open(cx);
        let mut view = VisualTestContext::from_window(window.into(), cx);
        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.open_project(&fixture.dir, cx);
                root.open_file(fixture.first.clone(), window, cx);
            });
        });
        view.run_until_parked();

        assert!(view.debug_bounds("breadcrumb:content/posts/first.md").is_some());

        view.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.toggle_sidebar(cx);
                root.open_file(nested, window, cx);
            });
        });
        view.run_until_parked();

        assert!(view.debug_bounds("breadcrumb:content/posts/2026/note.md").is_some());
        assert!(view.debug_bounds("breadcrumb:content/posts/first.md").is_none());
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
            assert_eq!(root.selected.as_ref(), Some(&next.first));
            assert_eq!(root.files.len(), 2);
        });
        assert_eq!(
            OpenDoc::load(&current.first).unwrap().body,
            "Pending First post"
        );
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
    fn folder_context_menu_creates_a_directory_then_opens_a_file_inside_it(cx: &mut TestAppContext) {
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
            click_folder_command(&mut view, row, command);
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

    fn click_folder_command(
        view: &mut VisualTestContext,
        folder: &'static str,
        command: &'static str,
    ) {
        let row = view.debug_bounds(folder).expect("folder in the content tree");
        let center = row.center();
        let right = gpui::MouseButton::Right;
        let modifiers = gpui::Modifiers::none();
        view.simulate_mouse_down(center, right, modifiers);
        view.simulate_mouse_up(center, right, modifiers);
        let item = view.debug_bounds(command).expect("folder context menu command");
        view.simulate_click(item.center(), gpui::Modifiers::none());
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

        click_folder_command(&mut view, "content-root", "new-file-here");
        view.simulate_input("discarded");
        view.simulate_keystrokes("escape");
        assert!(!empty.dir.join("content/discarded.md").exists());
        click_folder_command(&mut view, "content-root", "new-file-here");
        view.simulate_input("welcome");
        view.simulate_keystrokes("enter");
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
                    .create_entry(Path::new("posts"), "new-draft", NewEntryKind::File, cx)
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
                root.create_entry(Path::new("posts"), "new-draft", NewEntryKind::File, cx)
                    .unwrap();
            });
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
