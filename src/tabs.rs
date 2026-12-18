use std::path::{Path, PathBuf};

use gpui::{Context, Focusable, Window};

use crate::{
    LeaveAction, Root,
    ui::editor::{Editor, EditorTabState},
};

#[derive(Clone, Copy)]
pub(super) enum TabView {
    Post,
    Source(Option<usize>),
}

pub(super) struct OpenTab {
    pub path: PathBuf,
    view: TabView,
    pub editor_state: Option<EditorTabState>,
}

impl Root {
    pub(super) fn show_tab(
        &mut self,
        path: PathBuf,
        view: TabView,
        cx: &mut Context<Self>,
    ) -> &mut OpenTab {
        let index = if let Some(index) = self.tabs.iter().position(|tab| tab.path == path) {
            self.tabs[index].view = view;
            index
        } else {
            self.tabs.push(OpenTab {
                path: path.clone(),
                view,
                editor_state: None,
            });
            self.tabs.len() - 1
        };
        self.tab_scroll.scroll_to_item(index);
        self.active_tab = Some(path);
        self.pending_leave = None;
        cx.notify();
        &mut self.tabs[index]
    }

    pub(crate) fn activate_tab(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.iter().position(|tab| tab.path == path) else {
            return;
        };
        if self.active_tab.as_ref() == Some(&path) {
            self.tab_scroll.scroll_to_item(index);
            self.focus_active_file(window, cx);
            cx.notify();
        } else {
            match self.tabs[index].view {
                TabView::Post => self.open_file(path, window, cx),
                TabView::Source(line) => self.open_source_file(path, line, window, cx),
            }
        }
    }

    pub(crate) fn close_tab(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.as_ref() == Some(&path)
            && !self.can_leave(LeaveAction::CloseTab(path.clone()), cx)
        {
            return;
        }
        self.remove_tabs(|open| open == path, window, cx);
    }

    pub(super) fn remove_tabs(
        &mut self,
        remove: impl Fn(&Path) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next_index = self
            .active_tab
            .as_deref()
            .filter(|path| remove(path))
            .map(|active| {
                self.tabs
                    .iter()
                    .take_while(|tab| tab.path != active)
                    .filter(|tab| !remove(&tab.path))
                    .count()
            });
        self.tabs.retain(|tab| !remove(&tab.path));
        if self.selected.as_deref().is_some_and(&remove) {
            self.clear_loaded_post(cx);
        }
        if let Some(index) = next_index {
            self.active_tab = None;
            self.source_view = None;
            if let Some(tab) = self.tabs.get(index.min(self.tabs.len().saturating_sub(1))) {
                self.activate_tab(tab.path.clone(), window, cx);
            }
            if self.active_tab.is_none() {
                if let Some(path) = self.selected.clone() {
                    self.load_document(path, cx);
                }
            }
            self.focus_active_file(window, cx);
        }
        cx.notify();
    }

    pub(super) fn clear_loaded_post(&mut self, cx: &mut Context<Self>) {
        if let (Some(path), Some(written)) = (
            self.selected.take(),
            self.editor.read(cx).last_save_started(),
        ) {
            self.source_writes.insert(path, written);
        }
        self.drawer_open = false;
        self.pending_leave = None;
        self.cancel_page_preview();
        self.editor.update(cx, Editor::clear_document);
    }

    pub(super) fn cycle_tabs(
        &mut self,
        backward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = self.tabs.len();
        if len < 2 || self.quick_picker.is_some() {
            return;
        }
        let current = self
            .tabs
            .iter()
            .position(|tab| Some(&tab.path) == self.active_tab.as_ref());
        let next = match current {
            Some(index) if backward => (index + len - 1) % len,
            Some(index) => (index + 1) % len,
            None if backward => len - 1,
            None => 0,
        };
        self.activate_tab(self.tabs[next].path.clone(), window, cx);
    }

    pub(crate) fn focus_active_file(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = &self.source_view {
            window.focus(&view.focus_handle(cx), cx);
        } else if self.active_tab.is_some() && self.selected.is_some() && !self.trashing_selected()
        {
            window.focus(&self.editor.focus_handle(cx), cx);
        } else {
            window.blur(cx);
        }
    }
}
