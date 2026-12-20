//! The rendered view of a Markdown file. Its rows belong to OpenTUI, while Source keeps the file's line numbers.

use super::{LoadedFile, shown};
use crate::blocks;
use crate::conversation::said_colors;
use crate::frame::Room;
use crate::theme::{self, LEFT, RIGHT};
use lithium_client::daemons::Ticket;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::syntax::filetype_for_path;

pub(super) struct Preview {
    pub scroll: ScrollBox,
    column: View,
    body: Markdown,
    built: Option<(Ticket, Theme)>,
}

impl Preview {
    pub fn for_path(app: &App, path: &str) -> Option<Self> {
        if filetype_for_path(path) != Some("markdown")
            && !path.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("mdx"))
        {
            return None;
        }
        let scroll = ScrollBox::new(app).grow(1.0).focusable(false).visible(false);
        let column = View::new(app).column().padding_edge(Edge::Left, LEFT).gap(1);
        scroll.add(&column);
        Some(Self { scroll, column, body: Markdown::new(app), built: None })
    }

    pub fn show(&mut self, app: &App, room: &Room, read: &LoadedFile, ticket: Ticket) {
        let width = room.width().saturating_sub(RIGHT);
        if self.column.rect().width != f32::from(width) && self.scroll.scroll_position().1 > 0.0 {
            self.keep_place(app);
        }
        self.column.width(width);
        let theme = theme::in_room(app.theme(), room);
        let built = (ticket, theme);
        if self.built == Some(built) {
            return;
        }
        self.column.clear();
        let (yaml, body) = split(&read.text);
        if let Some(yaml) = yaml {
            let metadata = Code::new(app)
                .focusable(false)
                .filetype("yaml")
                .syntax_theme(theme::syntax())
                .wrap(WrapMode::Word)
                .set_code(shown(yaml))
                .finish();
            self.column.add(&View::new(app).bg(theme.surface).padding_x(1).child(&metadata));
        }
        self.body.syntax_theme(theme::syntax()).colors(said_colors(&theme)).set_markdown(shown(body));
        self.column.add(&self.body);
        theme::scrollbars(&self.scroll, &theme);
        self.built = Some(built);
    }

    /// The first visible block and how far through it the view starts. Metadata precedes the first block.
    fn top_block(&self) -> Option<(usize, f64)> {
        let top = self.scroll.rect().screen_y;
        if top < self.body.rect().screen_y {
            return None;
        }
        let (block, rows) = blocks::rows(&self.body).enumerate().find(|(_, rows)| rows.end > top)?;
        Some((block, (top - rows.start).max(0.0) / (rows.end - rows.start).max(1.0)))
    }

    /// The new height of the blocks above the reader is known only after the next layout.
    fn keep_place(&self, app: &App) {
        let last = self.scroll.content_view().rect().height - self.scroll.rect().height;
        if self.scroll.scroll_position().1 >= f64::from(last) {
            self.scroll.scroll_to_bottom();
            return;
        }
        let Some((block, fraction)) = self.top_block() else { return };
        let (body, scroll, frame) = (self.body.clone(), self.scroll.clone(), app.frame_number());
        app.animate(move |cx, _| {
            if cx.app().frame_number() <= frame {
                return true;
            }
            if let Some(rows) = blocks::rows(&body).nth(block) {
                let offset = (fraction * (rows.end - rows.start)).floor();
                scroll.scroll_by(0.0, rows.start + offset - scroll.rect().screen_y);
            }
            false
        });
    }

    /// Find and the editor need a source line. Use the first visible block, or the file's start in metadata.
    pub fn line_in_sight(&self, read: &LoadedFile) -> u32 {
        let Some((block, _)) = self.top_block() else { return 1 };
        let (_, body) = split(&read.text);
        let start = read.text.len() - body.len();
        blocks::starts(body).nth(block).map_or(1, |byte| (read.line_of(start + byte) + 1) as u32)
    }
}

/// Only a closed block at the very start is front matter. Its contents are literal, including nested keys and lists.
fn split(text: &str) -> (Option<&str>, &str) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if let Some((first, rest)) = text.split_once('\n')
        && first.trim_end() == "---"
    {
        let mut end = 0;
        for line in rest.split_inclusive('\n') {
            if matches!(line.trim_end(), "---" | "...") {
                let yaml = rest[..end].trim_end_matches(['\r', '\n']);
                return ((!yaml.is_empty()).then_some(yaml), &rest[end + line.len()..]);
            }
            end += line.len();
        }
    }
    (None, text)
}
