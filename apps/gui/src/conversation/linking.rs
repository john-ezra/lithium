//! Choosing among the files and web addresses the replies shown name, as the terminal's Links command does: a mark
//! starts at the last in sight and moves through them, and enter follows the one marked. A web address opens in the
//! browser, a pull request in its pane, and a file in the file pane at the line it names; `e` opens the file in the
//! user's editor instead. `b` opens a pull request in the system browser or a web address in the thread's browser.
//! A click on what a reply names follows it as enter does.

use super::Conversation;
use crate::feature::{Ask, Word};
use crate::keys::Hint;
use crate::shown::{PaneOf, Showing};
use gpui::{App, ClickEvent, Context, Keystroke, MouseButton, SharedString, px};
use gpui_component::text::RangeHighlight;
use lithium_client::conversation::links::{self, Target};
use lithium_client::data::{ItemId, ItemKind, ItemState};
use lithium_client::machine::Machine;
use lithium_client::panes::{FileId, PullRequestId};
use std::ops::Range;

/// The links found as choosing began, and which is marked.
pub(super) struct Links {
    found: Vec<Link>,
    at: usize,
}

struct Link {
    item: ItemId,
    /// Where the reply writes it.
    written: Range<usize>,
    target: Target,
}

impl Conversation {
    /// In the order they read, of the replies that have ended and show.
    fn reply_links(&self) -> Vec<Link> {
        let Some(thread) = &self.thread else { return Vec::new() };
        let mut found = Vec::new();
        for (row, item) in thread.items.iter().enumerate() {
            let shown = self.folding.place(row).is_some_and(|place| !place.hidden);
            if item.kind == ItemKind::AssistantText && item.state != ItemState::Open && shown {
                let named = links::found(&item.text, &thread.folder).into_iter();
                found.extend(named.map(|link| Link { item: item.id, written: link.written, target: link.target }));
            }
        }
        found
    }

    /// The paths of the files the replies shown name, in the order they read.
    pub(super) fn reply_files(&self) -> Vec<String> {
        let files = self.reply_links().into_iter().filter_map(|link| match link.target {
            Target::File { path, .. } => Some(path),
            _ => None,
        });
        files.collect()
    }

    pub(super) fn chooses_links(&self) -> bool {
        self.links.is_some()
    }

    /// Begins choosing at the last link in sight, or the last of all, or ends it. Says whether it begins, which it does
    /// not where no reply shown names a file or an address.
    pub(super) fn choose_links(&mut self, cx: &mut Context<Self>) -> bool {
        if self.links.is_some() {
            self.end_links(cx);
            return false;
        }
        if self.marked.is_some() {
            self.choose_steps(cx);
        }
        let found = self.reply_links();
        let in_sight = |link: &Link| {
            let row = self.rows.row(link.item);
            row.is_some_and(|row| self.list.item_is_below_viewport(row) == Some(false))
        };
        let Some(at) = found.iter().rposition(in_sight).or(found.len().checked_sub(1)) else { return false };
        self.links = Some(Links { found, at });
        self.mark_link(at, cx);
        true
    }

    pub(super) fn links_hints(&self, cx: &App) -> Option<Vec<Hint>> {
        let links = self.links.as_ref()?;
        let (enter, elsewhere) = match &links.found[links.at].target {
            Target::File { .. } => ("show", (self.at.machine == Machine::HERE).then(|| Hint::own("e", "editor"))),
            Target::PullRequest { .. } => ("show", Some(Hint::own("b", "browser"))),
            Target::Web(_) => {
                let here = Showing::global(cx).page().thread() == Some(self.at);
                ("system browser", here.then(|| Hint::own("b", "browser pane")))
            }
        };
        let hints =
            [Some(Hint::own("↑↓", "link")), Some(Hint::own("enter", enter)), elsewhere, Some(Hint::own("esc", "back"))];
        Some(hints.into_iter().flatten().collect())
    }

    /// While choosing, its own keys; a key it does not use ends the choosing and goes on.
    pub(super) fn links_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> Option<bool> {
        let links = self.links.as_ref()?;
        let (at, count, target) = (links.at, links.found.len(), links.found[links.at].target.clone());
        let held = &keystroke.modifiers;
        let plain = !(held.control || held.alt || held.shift || held.platform);
        match (keystroke.key.as_str(), plain) {
            ("up", true) => self.mark_link(at.saturating_sub(1), cx),
            ("down", true) => self.mark_link((at + 1).min(count - 1), cx),
            ("enter", true) => {
                self.end_links(cx);
                self.follow(target, false, cx);
            }
            ("e", true) if matches!(target, Target::File { .. }) => {
                self.end_links(cx);
                self.follow(target, true, cx);
            }
            ("b", true) if matches!(target, Target::PullRequest { .. }) => {
                self.end_links(cx);
                self.follow(target, true, cx);
            }
            ("b", true)
                if let Target::Web(url) = target
                    && Showing::global(cx).page().thread() == Some(self.at) =>
            {
                self.end_links(cx);
                cx.emit(Ask::OpenPane(PaneOf::Browser));
                cx.emit(Ask::Say(Word::Browse(self.at, url)));
            }
            ("escape", true) => self.end_links(cx),
            _ => {
                self.end_links(cx);
                return None;
            }
        }
        Some(true)
    }

    fn mark_link(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(links) = &mut self.links else { return };
        let was = links.found[std::mem::replace(&mut links.at, at)].item;
        let (item, written) = (links.found[at].item, links.found[at].written.clone());
        self.mark_reply(was, cx);
        self.mark_reply(item, cx);
        if let Some(row) = self.rows.row(item) {
            self.reveal(row);
        }
        if let Some(said) = self.rows.said(item)
            && let Some(shown) = said.read(cx).rendered_text().range_for_source(written)
        {
            said.update(cx, |said, cx| _ = said.reveal_range(shown, cx));
        }
        cx.notify();
    }

    pub(super) fn end_links(&mut self, cx: &mut Context<Self>) {
        let Some(links) = self.links.take() else { return };
        self.mark_reply(links.found[links.at].item, cx);
        cx.notify();
    }

    /// The chosen link's mark in the reply, where it is in this one.
    pub(super) fn link_mark(&self, id: ItemId, cx: &App) -> Option<RangeHighlight> {
        let links = self.links.as_ref()?;
        let link = links.found.get(links.at).filter(|link| link.item == id)?;
        let shown = self.rows.said(id)?.read(cx).rendered_text().range_for_source(link.written.clone())?;
        let colors = crate::look::Look::global(cx).colors;
        Some(RangeHighlight::new(shown, colors.highlight).with_foreground(colors.foreground))
    }

    /// Opens what a reply names: a web address in the browser, a pull request in its pane or, `elsewhere`, the browser,
    /// and a file in its pane at the line it names or, `elsewhere`, in the user's editor.
    fn follow(&mut self, target: Target, elsewhere: bool, cx: &mut Context<Self>) {
        match target {
            Target::PullRequest { at, .. } if !elsewhere => {
                let id = PullRequestId::named(&at.host, &at.repository(), at.number);
                cx.emit(Ask::OpenPane(PaneOf::PullRequest(id)));
            }
            Target::Web(url) | Target::PullRequest { url, .. } => cx.open_url(&url),
            Target::File { path, line } => {
                // Its path is whole, so on the page's machine it is the page's thread's to read, whoever names it, and
                // only another machine's is known by the thread that names it.
                let by = Some(self.at).filter(|at| at.machine != Showing::global(cx).machine());
                let file = FileId::named_by(&path, by);
                if elsewhere {
                    crate::opener::edit(file, line.unwrap_or(1), cx);
                    return;
                }
                cx.emit(Ask::OpenPane(PaneOf::File(file)));
                if let Some(line) = line {
                    cx.emit(Ask::Say(Word::ShowLine(file, line)));
                }
            }
        }
    }

    /// A Markdown link clicked in a reply, followed as the library reads its destination, rather than handed to the
    /// browser as the kit would.
    pub(super) fn click_link(&mut self, url: &SharedString, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        if let Some(target) = links::target(Some(url), None, &thread.folder) {
            self.follow(target, false, cx);
        }
    }

    /// A left click without a modifier on a reply, which follows a file its code names, as the terminal's does. A
    /// Markdown link is the kit's to report, in [`Self::click_link`], and a press dragged across the text selects it.
    pub(super) fn click_reply(&mut self, id: ItemId, click: &ClickEvent, cx: &mut Context<Self>) {
        let ClickEvent::Mouse(click) = click else { return };
        let moved = click.up.position - click.down.position;
        let dragged = moved.x.abs() > px(3.) || moved.y.abs() > px(3.);
        if click.down.button != MouseButton::Left || click.down.modifiers.modified() || dragged {
            return;
        }
        let (Some(thread), Some(said)) = (&self.thread, self.rows.said(id)) else { return };
        let Some(at) = said.read(cx).source_offset_for_point(click.up.position).map(|hit| hit.offset()) else { return };
        let Some(item) = thread.items.iter().find(|item| item.id == id) else { return };
        let mut found = links::found(&item.text, &thread.folder).into_iter();
        // A code span's source opens with its backticks, and a link's never does.
        let code = found.find(|link| link.written.contains(&at) && item.text[link.written.clone()].starts_with('`'));
        if let Some(code) = code {
            self.follow(code.target, false, cx);
        }
    }
}
