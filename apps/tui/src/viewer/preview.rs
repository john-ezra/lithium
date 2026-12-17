//! The rendered view of a Markdown file. Its rows belong to OpenTUI, while Source keeps the file's line numbers.

use super::{LoadedFile, shown};
use crate::conversation::said_colors;
use crate::theme;
use lithium_client::daemons::Ticket;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::syntax::filetype_for_path;

pub(super) struct Preview {
    pub scroll: ScrollBox,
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
        Some(Self { scroll, body: Markdown::new(app), built: None })
    }

    pub fn show(&mut self, app: &App, theme: &Theme, read: &LoadedFile, ticket: Ticket) {
        let built = (ticket, *theme);
        if self.built == Some(built) {
            return;
        }
        let column = View::new(app).column().padding_x(1).gap(1);
        let (yaml, body) = split(&read.text);
        if let Some(yaml) = yaml {
            let metadata = Code::new(app)
                .focusable(false)
                .filetype("yaml")
                .syntax_theme(theme::syntax())
                .wrap(WrapMode::Word)
                .set_code(shown(yaml))
                .finish();
            column.add(&View::new(app).bg(theme.surface).padding_x(1).child(&metadata));
        }
        self.body.syntax_theme(theme::syntax()).colors(said_colors(theme)).set_markdown(shown(body));
        column.add(&self.body);
        theme::scrollbars(&self.scroll, theme);
        self.scroll.clear().add(&column);
        self.built = Some(built);
    }

    /// Find and the editor need a source line. Use the first visible block, or the file's start in metadata.
    /// OpenTUI clips each block's reported top at the screen edge but keeps its height and a row between blocks.
    pub fn line_in_sight(&self, read: &LoadedFile) -> u32 {
        let mut above = self.scroll.rect().screen_y - self.body.rect().screen_y;
        if above < 0.0 {
            return 1;
        }
        let (_, body) = split(&read.text);
        let start = read.text.len() - body.len();
        for (rows, byte) in self.body.block_rows().iter().zip(crate::blocks::starts(body)) {
            let height = f64::from(rows.end - rows.start);
            if above < height {
                return (read.line_of(start + byte) + 1) as u32;
            }
            above -= height + 1.0;
        }
        1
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
