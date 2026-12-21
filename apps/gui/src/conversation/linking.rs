//! Choosing among the files and web addresses the replies shown name, as the terminal's Links command does: a mark
//! starts at the last in sight and moves through them, and enter follows the one marked. A web address opens in the
//! browser, and a file or a pull request in a pane beside the conversation, as T3 Code opens them.

use super::Conversation;
use crate::feature::Ask;
use crate::keys::Hint;
use crate::shown::{PaneOf, Showing};
use gpui::{App, Context, Keystroke};
use gpui_component::text::RangeHighlight;
use lithium_client::conversation::links::{self, Target};
use lithium_client::data::{ItemId, ItemKind, ItemState};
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

    /// While choosing, the keys it names: enter follows the link, and `b` opens a pull request in the browser instead.
    pub(super) fn links_hints(&self) -> Option<Vec<Hint>> {
        let links = self.links.as_ref()?;
        let (enter, browser) = match &links.found[links.at].target {
            Target::File { .. } => ("show", None),
            Target::PullRequest { .. } => ("show", Some(Hint::own("b", "browser"))),
            Target::Web(_) => ("open in browser", None),
        };
        let hints =
            [Some(Hint::own("↑↓", "link")), Some(Hint::own("enter", enter)), browser, Some(Hint::own("esc", "back"))];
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
            ("b", true) if matches!(target, Target::PullRequest { .. }) => {
                self.end_links(cx);
                self.follow(target, true, cx);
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

    /// As T3 Code opens what a reply names: a web address in the browser, a pull request in its pane or, asked, the
    /// browser, and a file in its pane.
    fn follow(&mut self, target: Target, browser: bool, cx: &mut Context<Self>) {
        match target {
            Target::PullRequest { at, .. } if !browser => {
                let id = PullRequestId::named(&at.host, &at.repository(), at.number);
                cx.emit(Ask::OpenPane(PaneOf::PullRequest(id)));
            }
            Target::Web(url) | Target::PullRequest { url, .. } => cx.open_url(&url),
            Target::File { path, .. } => {
                // Its path is whole, so on the page's machine it is the page's thread's to read, whoever names it, and
                // only another machine's is known by the thread that names it.
                let by = Some(self.at).filter(|at| at.machine != Showing::global(cx).machine());
                cx.emit(Ask::OpenPane(PaneOf::File(FileId::named_by(&path, by))));
            }
        }
    }
}
