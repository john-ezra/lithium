//! Preview: a Markdown file rendered as a reply is, at the size one is read at, its metadata apart above it as code
//! in a well, at full width or within the same centered column as the conversation.

use super::Viewer;
use super::source::{colored, parsed};
use crate::look::{CODE, LANE, LINE, Look, MARGIN, READING, READING_LINE, UNIT, round};
use gpui::{
    App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, ScrollHandle,
    StatefulInteractiveElement, Styled, div, point, px,
};
use gpui_component::highlighter::SyntaxHighlighter;
use gpui_component::text::{TextView, TextViewState};
use lithium_client::viewer::{FileText, Scroll, front_matter};

pub(super) struct Preview {
    scroll: ScrollHandle,
    body: Entity<TextViewState>,
    /// The file's metadata, parsed as YAML.
    metadata: Option<(String, SyntaxHighlighter)>,
    /// Where the body starts in the file.
    start: usize,
}

impl Preview {
    pub fn new(file: &FileText, cx: &mut Context<Viewer>) -> Self {
        let (metadata, body) = front_matter(file.text());
        let start = file.text().len() - body.len();
        let body = body.to_owned();
        let body = cx.new(|cx| TextViewState::markdown(&body, cx).selectable(true).hit_testable(true));
        let metadata = metadata.map(|yaml| (yaml.to_owned(), parsed(yaml, "yaml")));
        Self { scroll: ScrollHandle::new(), body, metadata, start }
    }

    /// The file read again.
    pub fn read(&mut self, file: &FileText, cx: &mut Context<Viewer>) {
        let (metadata, body) = front_matter(file.text());
        self.start = file.text().len() - body.len();
        self.body.update(cx, |state, cx| state.set_text(body, cx));
        self.metadata = metadata.map(|yaml| (yaml.to_owned(), parsed(yaml, "yaml")));
    }

    pub fn scroll(&self, scroll: Scroll) {
        let (offset, most) = (self.scroll.offset(), self.scroll.max_offset().y);
        let page = self.scroll.bounds().size.height.max(LINE);
        let y = match scroll {
            Scroll::Row(down) => offset.y - if down { LINE } else { -LINE },
            Scroll::Page(down) => offset.y - if down { page } else { -page },
            Scroll::Start => px(0.),
            Scroll::End => -most,
        };
        self.scroll.set_offset(point(offset.x, y.clamp(-most, px(0.))));
    }

    /// Find and the editor need a line of the file: the one the text at the top of the view is on, or the file's
    /// start where its metadata is in sight.
    pub fn line_in_sight(&self, file: &FileText, cx: &App) -> u32 {
        let sight = self.scroll.bounds();
        let top = point(sight.center().x, sight.top() + LINE / 2.);
        let Some(hit) = self.body.read(cx).source_offset_for_point(top) else { return 1 };
        (file.line_of(self.start + hit.offset()) + 1) as u32
    }

    pub fn render(&self, readable: bool, cx: &App) -> impl IntoElement + use<> {
        let look = Look::global(cx);
        // Rounded, it clips nothing, and its lines keep inside its padding.
        let metadata = self.metadata.as_ref().map(|(yaml, parsed)| {
            div()
                .rounded(round::BLOCK)
                .bg(look.tones.well)
                .px(UNIT * 3.)
                .py(UNIT * 2.)
                .font_family(look.mono.clone())
                .text_size(CODE)
                .line_height(LINE)
                .text_color(look.tones.rest)
                .child(colored(yaml, parsed, cx))
        });
        let column =
            div().w_full().flex().flex_col().gap(LINE).py(MARGIN).children(metadata).child(TextView::new(&self.body));
        let column = if readable { column.max_w(LANE) } else { column };
        div()
            .id("preview")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .text_size(READING)
            .line_height(READING_LINE)
            .child(div().w_full().flex().justify_center().px(MARGIN * 2.).child(column))
    }
}
