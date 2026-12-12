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

use std::path::PathBuf;

use gpui::{
    App, Bounds, Context, Entity, IntoElement, KeyBinding, QuitMode, Window, WindowBounds,
    WindowOptions, actions, div, prelude::*, px, size,
};
use gpui_platform::application;

use hugo::{FileEntry, HugoProject, HugoServer, OpenDoc, detect_project, open_browser, scan_content};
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
    ]
);

/// Shared application state (ADR-002). Children read via `read_with`,
/// mutate via `update`.
pub struct Root {
    site: Option<HugoProject>,
    files: Vec<FileEntry>,
    drafts_only: bool,
    selected: Option<PathBuf>,
    sidebar_visible: bool,
    drawer_open: bool,
    notices: Vec<Notice>,
    top_bar: Entity<TopBar>,
    sidebar: Entity<Sidebar>,
    editor: Entity<Editor>,
    drawer: Entity<SettingsDrawer>,
    server: Option<HugoServer>,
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
        files: Vec<FileEntry>,
        top_bar: Entity<TopBar>,
        sidebar: Entity<Sidebar>,
        editor: Entity<Editor>,
        drawer: Entity<SettingsDrawer>,
    ) -> Self {
        Self {
            site,
            files,
            drafts_only: false,
            selected: None,
            sidebar_visible: true,
            drawer_open: false,
            notices: Vec::new(),
            top_bar,
            sidebar,
            editor,
            drawer,
            server: None,
        }
    }

    /// Wire child → root handles after all entities exist.
    fn after_build(&mut self, cx: &mut Context<Self>) {
        let this = cx.entity();
        self.top_bar.update(cx, |c, _| c.set_root(this.clone()));
        self.sidebar.update(cx, |c, _| c.set_root(this.clone()));
        self.editor.update(cx, |c, _| c.set_root(this.clone()));
        let editor = self.editor.clone();
        self.drawer
            .update(cx, |c, cx| c.set_wiring(this, editor, cx));
        // Live `content/` watcher: external edits (another editor, `hugo
        // new`, git pull) rescan the sidebar and silently reload the open
        // file when its buffer is clean. Dirty buffers are never clobbered.
        if let Some(site) = &self.site {
            let dir = site.content_dir.clone();
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            std::thread::Builder::new()
                .name("santuri-watch".to_string())
                .spawn(move || watch_loop(&dir, tx))
                .ok();
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(2))
                        .await;
                    let mut bumped = false;
                    while rx.try_recv().is_ok() {
                        bumped = true;
                    }
                    if bumped {
                        let _ = this.update(cx, |root, cx| root.reload_if_changed(cx));
                    }
                }
                #[allow(unreachable_code)]
                Ok::<(), std::convert::Infallible>(())
            })
            .detach_and_log_err(cx);
        }
    }

    // ----- state accessors (used by children) -----

    fn project_name(&self) -> String {
        self.site
            .as_ref()
            .and_then(|s| {
                s.root
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
            })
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
        self.server.is_some()
    }

    /// Eye icon: start `hugo server -D` on first click, then open the
    /// live URL in the system browser (ADR-003). Start failures surface
    /// as a dismissible notice instead of failing silently.
    fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        if self.server.is_none() {
            let site = self.site.clone();
            match site {
                Some(site) => match HugoServer::start(&site.root) {
                    Ok(server) => {
                        self.server = Some(server);
                    }
                    Err(err) => {
                        self.add_notice(err, cx);
                        return;
                    }
                },
                None => {
                    self.add_notice(
                        "No Hugo site open — cannot start Live Preview.".to_string(),
                        cx,
                    );
                    return;
                }
            }
        }
        if let Some(server) = &self.server {
            open_browser(&server.url);
        }
        cx.notify();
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
            let selected = self.selected.clone();
            self.files = scan_content(site);
            // Drop selection if the file vanished.
            if let Some(sel) = selected
                && !self.files.iter().any(|f| f.path == sel)
            {
                self.selected = None;
            }
        }
    }

    /// Open a file: load front matter + body into the editor.
    pub fn open_file(
        &mut self,
        path: PathBuf,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match OpenDoc::load(&path) {
            Ok(doc) => {
                self.selected = Some(path);
                self.editor.update(cx, |editor, cx| {
                    editor.open(doc, cx);
                });
                cx.notify();
            }
            Err(err) => {
                self.add_notice(
                    format!("Could not open {}: {err}", path.display()),
                    cx,
                );
            }
        }
    }

    /// Silent reload when the open file changed on disk and the buffer is
    /// clean. Dirty buffers are never clobbered.
    pub fn reload_if_changed(&mut self, cx: &mut Context<Self>) {
        let Some(sel) = self.selected.clone() else {
            return;
        };
        let reloaded = self.editor.update(cx, |ed, cx| {
            if ed.is_dirty() {
                return false;
            }
            let Ok(doc) = OpenDoc::load(&sel) else {
                return false;
            };
            let same = ed
                .doc_signature()
                .is_some_and(|(t, b, f)| t == doc.title && b == doc.body && f == doc.fm.serialize());
            if same {
                return false;
            }
            ed.open(doc, cx);
            true
        });
        if reloaded {
            self.refresh_files();
            cx.notify();
        }
    }

    /// "+ New Post": scaffold `content/posts/untitled.md` from the
    /// archetype template and open it.
    pub fn new_post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(site) = self.site.clone() else {
            return;
        };
        let path = hugo::new_post_path(&site, "untitled");
        let title = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "Untitled".to_string());
        let doc = OpenDoc::blank(&path, &site.root, &title);
        if doc.save().is_ok() {
            self.refresh_files();
            self.open_file(path, window, cx);
        }
    }
}

/// Parked file-watcher thread: any `content/` change bumps the channel and
/// the UI poll loop (see `after_build`) rescans + reloads.
fn watch_loop(dir: &std::path::Path, tx: std::sync::mpsc::Sender<()>) {
    use notify::{RecursiveMode, Watcher};
    let mut watcher = match notify::RecommendedWatcher::new(
        move |res: Result<notify::Event, notify::Error>| {
            if res.is_ok() {
                let _ = tx.send(());
            }
        },
        notify::Config::default(),
    ) {
        Ok(w) => w,
        Err(_) => return,
    };
    if watcher.watch(dir, RecursiveMode::Recursive).is_err() {
        return;
    }
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

impl Render for Root {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::color::surface())
            .text_color(theme::color::on_surface())
            .child(self.top_bar.clone())
            .children(crate::ui::notice::render_notices(self, cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .children(self.sidebar_visible.then(|| self.sidebar.clone()))
                    .child(self.editor.clone())
                    .children(self.drawer_open.then(|| self.drawer.clone())),
            )
    }
}

fn site_dir_arg() -> PathBuf {
    std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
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
    let files = site
        .as_ref()
        .map(scan_content)
        .unwrap_or_default();
    let first = files.first().map(|f| f.path.clone());

    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
        let files = files.clone();
        let site = site.clone();
        let first = first.clone();
        // Phase 6 shortcuts: editor-scoped save/format/clipboard/undo +
        // global sidebar toggle. Both Cmd (macOS) and Ctrl (Linux/Windows).
        cx.bind_keys([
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
            KeyBinding::new("cmd-\\", ToggleSidebar, None),
            KeyBinding::new("ctrl-\\", ToggleSidebar, None),
        ]);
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
                        files,
                        top_bar.clone(),
                        sidebar.clone(),
                        editor.clone(),
                        drawer,
                    )
                });
                root.update(cx, |root, cx| root.after_build(cx));
                if let Some(path) = first {
                    root.update(cx, |root, cx| root.open_file(path, window, cx));
                }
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
