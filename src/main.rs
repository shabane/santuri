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
        ToggleMarkdown,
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

    /// Wire child → root handles and window lifecycle after all entities exist.
    fn after_build(&mut self, window: &Window, cx: &mut Context<Self>) {
        window
            .observe_window_appearance(|window, _| window.refresh())
            .detach();
        let this = cx.entity();
        let close_root = this.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            close_root
                .update(cx, Root::flush_pending_save)
                .unwrap_or(true)
        });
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

    fn flush_pending_save(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.editor.read(cx).is_dirty() {
            return true;
        }
        match self.editor.update(cx, Editor::save_now) {
            Ok(()) => {
                self.refresh_files();
                cx.notify();
                true
            }
            Err(message) => {
                self.add_notice(message, cx);
                false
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
        if !self.flush_pending_save(cx) {
            return;
        }
        match OpenDoc::load(&path) {
            Ok(doc) => self.set_document(doc, cx),
            Err(err) => {
                self.add_notice(
                    format!("Could not open {}: {err}", path.display()),
                    cx,
                );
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
    pub fn new_post(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(site) = self.site.clone() else {
            return;
        };
        if !self.flush_pending_save(cx) {
            return;
        }
        let path = hugo::new_post_path(&site, "untitled");
        let title = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "Untitled".to_string());
        let doc = OpenDoc::blank(&path, &site.root, &title);
        if let Err(err) = doc.save() {
            self.add_notice(format!("Could not create {}: {err}", path.display()), cx);
            return;
        }
        self.refresh_files();
        self.set_document(doc, cx);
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::color::Palette::for_window(window);
        div()
            .flex()
            .size_full()
            .bg(colors.surface)
            .text_color(colors.on_surface)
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
                    .child(self.editor.clone()),
            )
            .children(self.drawer_open.then(|| self.drawer.clone()))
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
    let files = site
        .as_ref()
        .map(scan_content)
        .unwrap_or_default();
    let first = files.first().map(|f| f.path.clone());

    let platform = gpui_platform::current_platform(false);
    let italic = ui::italic::ItalicGlyphs::new(platform.text_system());
    gpui::Application::with_platform(platform)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
        cx.set_global(italic);
        if let Err(err) = theme::register_fonts(cx) {
            eprintln!("Could not register editor fonts: {err}");
        }
        let files = files.clone();
        let site = site.clone();
        let first = first.clone();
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
                        files,
                        top_bar.clone(),
                        sidebar.clone(),
                        editor.clone(),
                        drawer,
                    )
                });
                root.update(cx, |root, cx| root.after_build(window, cx));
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
                let mut root = Root::new(None, vec![], top_bar, sidebar, editor, drawer);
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
            assert_eq!(editor.doc_signature().unwrap().1, "Pending First post");
            assert!(
                root.notices()
                    .iter()
                    .any(|notice| notice.text.starts_with("Could not save"))
            );
        });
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
            assert_eq!(root.read(cx).selected.as_deref(), Some(fixture.second.as_path()));
        });
        let saved = fs::read_to_string(&fixture.first).unwrap();
        assert!(saved.contains("Pending First post"));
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
    fn new_post_waits_until_the_current_edit_can_be_saved(cx: &mut TestAppContext) {
        let fixture = PostFixture::new("new-after-unsavable-post");
        let window = fixture.open(cx);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        type_pending_edit(&mut cx);
        fixture.block_save();

        cx.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| {
                root.site = Some(fixture.site());
                root.new_post(window, cx);
            });
        });

        let draft_path = fixture.dir.join("content/posts/untitled.md");
        assert!(!draft_path.exists());
        assert_pending_post_is_open(&mut cx, &fixture.first);

        fs::remove_dir(&fixture.first).unwrap();
        cx.update(|window, cx| {
            let root = window.root::<Root>().flatten().unwrap();
            root.update(cx, |root, cx| root.new_post(window, cx));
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

        fs::remove_dir(&fixture.first).unwrap();
        assert!(cx.simulate_close());
        assert_eq!(
            OpenDoc::load(&fixture.first).unwrap().body,
            "Pending First post"
        );
    }
}
