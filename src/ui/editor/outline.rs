use gpui::{Context, Window};

use super::{Editor, Field};
use crate::ui::markdown::{self, Heading};

impl Editor {
    pub(crate) fn outline(&self) -> (Vec<Heading>, Option<usize>) {
        if self.path.is_none() {
            return (Vec::new(), None);
        }
        let headings = markdown::headings(&self.lines);
        let current = if self.field == Field::Body {
            headings
                .iter()
                .rev()
                .find(|heading| heading.line <= self.cursor.0)
                .map(|heading| heading.line)
        } else {
            None
        };
        (headings, current)
    }

    pub(crate) fn jump_to_heading(
        &mut self,
        heading_line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(heading) = markdown::headings(&self.lines)
            .into_iter()
            .find(|heading| heading.line == heading_line)
        else {
            return;
        };
        self.field = Field::Body;
        self.anchor = None;
        self.caret_affinity = None;
        self.vertical_x = None;
        self.set_position((heading.line, heading.column));
        self.reveal_caret();
        window.focus(&self.focus, cx);
        cx.notify();
    }
}
