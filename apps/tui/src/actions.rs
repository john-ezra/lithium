//! What the daemon sends is from outside, so each path and each reason is made one line before it shows.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::confirm::Confirm;
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature, Model};
use crate::fit::{columns, cut_end, cut_start, folder_as_shown, one_line, shown_reason};
use crate::frame::Room;
use crate::keys::{key_named, press};
use crate::keys_line::KeysLine;
use crate::theme::Themed;
use crate::window::Window;
use lithium_client::agents::thread_title;
use lithium_client::daemons::Ticket;
use lithium_client::data::GitAct;
use lithium_client::git_actions::{self, GitActions, Outcome, Pending, Read, Said};
use lithium_client::keys::{Command, DialogKind, Hint};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::git::GitResponse;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

#[derive(Debug, PartialEq, Eq)]
pub enum ActionsRequest {
    Back,
    Act(GitAct),
}

pub struct Actions {
    pub view: View,
    title: Text,
    status: Text,
    rows: View,
    message_box: View,
    message: Textarea,
    keys: Text,
    pub named: KeysLine,
    room: Room,
    thread: Option<ThreadAt>,
    actions: GitActions,
    /// An action on the default branch, with the buttons that ask whether it runs there.
    confirming: Option<(Pending, Confirm)>,
    /// The reading of where the folder stands still heard: its answer while reading, then the second a fetch may give.
    asked: Option<Ticket>,
    window: Window<usize>,
    running: Option<Ticket>,
    /// From [`Dialog::shown`] to [`Dialog::hidden`].
    showing: bool,
}

impl Actions {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let message = crate::keys::multiline(app).bind("alt+enter", EditorAction::Newline);
        message.placeholder(git_actions::MESSAGE_ASKS);
        let message_box = View::new(app)
            .border(BorderStyle::Rounded)
            .title(git_actions::MESSAGE)
            .padding_x(1)
            .height(5)
            .child(&message);
        message_box.visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&rows).child(&message_box);
        let view = dialog::content(app, &title, Some(&status), &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            status,
            rows,
            message_box,
            message,
            keys,
            named,
            room: room.clone(),
            thread: None,
            actions: GitActions::default(),
            confirming: None,
            asked: None,
            window,
            running: None,
            showing: false,
        }
    }

    /// Of the thread shown, whose folder's status the daemon is asked for once the dialog shows. Another thread's
    /// action, though it runs on, is no longer heard.
    fn show(&mut self, thread: ThreadAt, cx: &mut dyn Context) {
        if self.thread != Some(thread) {
            if let Some(ticket) = self.running.take() {
                cx.stop_hearing(ticket);
            }
            (self.thread, self.actions, self.confirming) = (Some(thread), GitActions::default(), None);
            self.message.set_text("");
        }
        self.view.visible(true);
    }

    fn read_status(&mut self, thread: ThreadAt, cx: &mut dyn Context) {
        self.let_go_of_reading(cx);
        self.asked = cx.daemons().git_status(thread).ok();
        if let Some(ticket) = self.asked {
            cx.hear(ticket);
        }
        self.actions.read_asked(self.asked.is_some());
    }

    fn let_go_of_reading(&mut self, cx: &mut dyn Context) {
        if let Some(ticket) = self.asked.take() {
            cx.stop_hearing(ticket);
        }
        self.actions.read_let_go();
    }

    fn act(&mut self, thread: ThreadAt, act: GitAct, cx: &mut dyn Context) {
        self.running = cx.daemons().act_on_git(thread, act).ok();
        if let Some(ticket) = self.running {
            cx.hear(ticket);
        }
        self.actions.act_asked(self.running.is_some());
    }

    /// Its first answer is what the folder is read to be, and a fetch that ends within seconds of it may give a second.
    fn reading_heard(&mut self, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        let first = self.actions.reading();
        match answer {
            Answer::Response(Response::Git(GitResponse::Status(read))) => {
                let known = read.is_ok();
                self.actions.read_answered(read);
                if first && known {
                    return cx.keep_hearing(ticket, machine);
                }
                cx.stop_hearing(ticket);
            }
            Answer::Dropped => self.actions.read_dropped(),
            Answer::Response(_) => {}
        }
        self.asked = None;
    }

    /// `true` once the action has come to an end the daemon told, after which the folder is to be read again.
    fn action_heard(&mut self, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) -> bool {
        match answer {
            Answer::Response(Response::Git(GitResponse::Progress(step))) => {
                self.actions.progressed(step);
                cx.keep_hearing(ticket, machine);
                return false;
            }
            Answer::Response(Response::Git(GitResponse::Acted(ended))) => self.actions.acted(ended),
            Answer::Dropped => {
                self.actions.act_dropped();
                self.running = None;
                return false;
            }
            Answer::Response(_) => return false,
        }
        self.running = None;
        true
    }

    /// A key the view does not take goes on to the message being typed.
    pub fn key(&mut self, app: &App, key: &KeyEvent, reachable: bool, back: bool) -> (bool, Option<ActionsRequest>) {
        if let Some((pending, choice)) = &mut self.confirming {
            let Some(answer) = choice.key(key) else { return (true, None) };
            let act = self.actions.confirmed(pending, answer, reachable);
            if answer == 0 || act.is_some() {
                self.confirming = None;
            }
            return (true, act.map(ActionsRequest::Act));
        }
        let reviewing = self.actions.reviewing();
        if !reviewing && back {
            return (true, Some(ActionsRequest::Back));
        }
        let message = self.message.text();
        let outcome = self.actions.key(&press(key), reachable, self.on_files(), &message);
        match (reviewing, self.actions.reviewing()) {
            (false, true) => {
                self.window.to_first();
                self.message_box.visible(true);
                self.message.focus();
            }
            (true, false) => {
                self.message_box.visible(false);
                self.message.set_text("");
                app.blur();
            }
            _ => {}
        }
        match outcome {
            Outcome::Took => (true, None),
            Outcome::Passed => (false, None),
            Outcome::Back => (true, Some(ActionsRequest::Back)),
            Outcome::Tab => {
                if self.on_files() {
                    self.message.focus()
                } else {
                    app.blur()
                }
                (true, None)
            }
            Outcome::Confirm(pending) => {
                let mut choice = Confirm::new("Cancel", "Use default branch");
                if pending.unavailable(self.actions.status()).is_none() {
                    choice = choice.also("Create feature branch");
                }
                self.confirming = Some((pending, choice));
                (true, None)
            }
            Outcome::Act(act) => (true, Some(ActionsRequest::Act(act))),
        }
    }

    fn on_files(&self) -> bool {
        !self.message.is_focused()
    }

    pub fn draw(&mut self, app: &App, title: &str, folder: &str, down: Option<&str>, reachable: bool) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, Some(&self.status), &self.keys);
        self.message_box.border_color(theme.border);
        self.message.in_theme(&theme);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let state = cut_end(app, down.unwrap_or(self.actions.state()), inside);
        let room = inside.saturating_sub(columns(app, &state) + usize::from(!state.is_empty()));
        let heading = self.actions.heading();
        self.title.set_text(cut_end(app, &format!("{heading} · {}", one_line(app, title)), room));
        self.status.set_text(state);
        self.rows.clear();
        self.keys.set_text(match &self.confirming {
            Some((_, choice)) => choice.draw(app, &self.named, usize::from(width), usize::from(height)),
            None => self.named.row(app, self.actions.hints(reachable, self.on_files()), usize::from(width)),
        });
        let room = usize::from(height)
            .saturating_sub(1 + self.named.rows() + if self.message_box.is_visible() { 5 } else { 0 });
        let mut lines = self.place_lines(app, folder, inside);
        let said = self.said_line(app, inside);
        let left = room.saturating_sub(lines.len() + if said.is_some() { 2 } else { 0 });
        lines.extend(match &self.confirming {
            Some((pending, _)) => self.confirm_lines(app, pending, inside),
            None if self.actions.reviewing() => self.form_lines(app, inside, left),
            None => self.menu_lines(app, inside, left),
        });
        if let Some(said) = said {
            lines.extend([Line::blank(), said]);
        }
        if let Some((_, choice)) = &self.confirming
            && lines.len() > room
        {
            choice.visible(false);
        }
        for line in lines.into_iter().take(room) {
            self.rows.add(&line.show(app, &self.window));
        }
    }

    fn place_lines(&self, app: &App, folder: &str, inside: usize) -> Vec<Line> {
        let theme = app.theme();
        let mut lines = vec![Line::pair("Folder", cut_start(app, folder, inside.saturating_sub(9)), theme.foreground)];
        match self.actions.read() {
            Read::Reading => {}
            Read::Unavailable(reason) => {
                let said = format!(" {} {}", git_actions::UNAVAILABLE, shown_reason(app, reason));
                lines.push(Line::text(cut_end(app, &said, inside), theme.error));
            }
            Read::Known(status) => {
                let warning = status.default_branch.then_some(git_actions::DEFAULT_BRANCH);
                let room = inside.saturating_sub(9 + warning.map_or(0, |warning| columns(app, warning) + 2));
                let branch = cut_end(app, &one_line(app, &git_actions::standing(status)), room);
                lines.push(Line::pair("Branch", branch, theme.foreground).ending(warning, theme.warning));
            }
        }
        lines.push(Line::blank());
        lines
    }

    fn menu_lines(&self, app: &App, inside: usize, room: usize) -> Vec<Line> {
        let theme = app.theme();
        let mut lines: Vec<Line> = (self.actions.menu().into_iter())
            .map(|row| {
                let color = if row.enabled { theme.foreground } else { theme.muted };
                let item = Line::item(app, row.key, row.label, row.said, color, inside);
                if row.enabled { item.pressing(row.key) } else { item }
            })
            .collect();
        if self.actions.status().is_some() {
            lines.push(Line::blank());
            let room = room.saturating_sub(lines.len());
            lines.extend(self.files_lines(app, inside, room));
        }
        lines
    }

    fn form_lines(&self, app: &App, inside: usize, room: usize) -> Vec<Line> {
        let theme = app.theme();
        let said = format!(" {}", git_actions::REVIEW);
        let mut lines = vec![Line::text(cut_end(app, &said, inside), theme.muted), Line::blank()];
        let room = room.saturating_sub(lines.len());
        lines.extend(self.files_lines(app, inside, room));
        lines
    }

    fn files_lines(&self, app: &App, inside: usize, room: usize) -> Vec<Line> {
        let theme = app.theme();
        let Some(files) = self.actions.files(self.on_files()) else { return Vec::new() };
        let mut lines =
            vec![Line::text(format!(" {}", files.heading), theme.muted).ending(Some(&files.sums), theme.muted)];
        if files.rows.is_empty() {
            lines.push(Line::text("   none", theme.foreground));
            return lines;
        }
        let cursor = self.actions.cursor(self.on_files());
        let rows = room.saturating_sub(1).max(1);
        let shown = self.window.show(files.rows.len(), rows, cursor.map(|cursor| (cursor, cursor..cursor + 1)));
        for (at, file) in files.rows.iter().enumerate().skip(shown.start).take(shown.len()) {
            let mark = if file.on_cursor { "›" } else { " " };
            let check = match file.included {
                Some(false) => "[ ] ",
                Some(true) => "[x] ",
                None => "",
            };
            let lead = format!(" {mark} {check}");
            let path_room = inside.saturating_sub(columns(app, &lead) + columns(app, &file.counts) + 2);
            let path = cut_start(app, &one_line(app, &file.path), path_room);
            let color = if file.included == Some(false) { theme.muted } else { theme.foreground };
            let line = Line::text(format!("{lead}{path}"), color).ending(Some(&file.counts), theme.muted);
            lines.push(if file.included.is_some() { line.marked(at).chosen(file.on_cursor) } else { line });
        }
        lines
    }

    fn confirm_lines(&self, app: &App, pending: &Pending, inside: usize) -> Vec<Line> {
        let theme = app.theme();
        let (title, description, continues) = pending.words();
        let mut lines = vec![Line::text(cut_end(app, &format!(" {title}"), inside), theme.warning)];
        for line in crate::fit::wrapped(app, &description, inside.saturating_sub(1)) {
            lines.push(Line::text(format!(" {line}"), theme.foreground));
        }
        let unavailable = pending.unavailable(self.actions.status());
        for line in
            unavailable.iter().flat_map(|unavailable| crate::fit::wrapped(app, unavailable, inside.saturating_sub(1)))
        {
            lines.push(Line::text(format!(" {line}"), theme.muted));
        }
        lines.push(Line::text(cut_end(app, &format!(" {continues}"), inside), theme.foreground));
        lines
    }

    fn said_line(&self, app: &App, inside: usize) -> Option<Line> {
        let theme = app.theme();
        let (text, color) = match self.actions.said()? {
            Said::Step(step) => (format!(" {}", one_line(app, step)), theme.muted),
            Said::Ended(said) => {
                let text = match &said.description {
                    Some(description) => {
                        format!(" {} · {}", one_line(app, &said.title), shown_reason(app, description))
                    }
                    None => format!(" {}", one_line(app, &said.title)),
                };
                (text, if said.failed { theme.error } else { theme.success })
            }
        };
        Some(Line::text(cut_end(app, &text, inside), color))
    }
}

pub(crate) struct Line {
    text: String,
    color: Color,
    end: Option<(String, Color)>,
    does: Option<Does>,
    chosen: bool,
}

enum Does {
    Press(KeyEvent),
    /// Its index among the lines that take the mark.
    Mark(usize),
}

impl Line {
    pub(crate) fn text(text: impl Into<String>, color: Color) -> Self {
        Self { text: text.into(), color, end: None, does: None, chosen: false }
    }

    pub(crate) fn blank() -> Self {
        Self::text("", Color::TRANSPARENT)
    }

    fn pair(name: &str, value: String, color: Color) -> Self {
        Self::text(format!(" {name:<8}{value}"), color)
    }

    fn item(app: &App, key: &str, label: &str, said: &str, color: Color, inside: usize) -> Self {
        let text = format!(" {key:<7}{label}");
        let room = inside.saturating_sub(columns(app, &text) + 2);
        let said = (!said.is_empty()).then(|| cut_end(app, said, room));
        Self { text, color, end: said.map(|said| (said, color)), does: None, chosen: false }
    }

    pub(crate) fn ending(mut self, end: Option<&str>, color: Color) -> Self {
        self.end = end.filter(|end| !end.is_empty()).map(|end| (end.to_owned(), color));
        self
    }

    pub(crate) fn pressing(mut self, key: &str) -> Self {
        self.does = key_named(key).map(Does::Press);
        self
    }

    pub(crate) fn marked(mut self, at: usize) -> Self {
        self.does = Some(Does::Mark(at));
        self
    }

    pub(crate) fn chosen(mut self, chosen: bool) -> Self {
        self.chosen = chosen;
        self
    }

    pub(crate) fn show(self, app: &App, window: &Window<usize>) -> View {
        let view = View::new(app).row().justify(Justify::SpaceBetween).overflow(Overflow::Hidden);
        if self.chosen {
            view.bg(app.theme().highlight_bg);
        }
        view.add(&Text::new(app, self.text).fg(self.color).wrap(WrapMode::None));
        if let Some((end, color)) = self.end {
            view.add(&Text::new(app, format!("{end} ")).fg(color).shrink(0.0).wrap(WrapMode::None));
        }
        match self.does {
            Some(Does::Press(key)) => window.key(&view, key),
            Some(Does::Mark(at)) => window.row(&view, at),
            None => {}
        }
        view
    }
}

impl Dialog for Actions {
    fn shown_again(&mut self, _: &App) {
        if let Some((_, choice)) = &mut self.confirming {
            choice.reset();
        }
    }

    fn has_input(&self) -> bool {
        self.actions.reviewing() && !self.message.text().is_empty()
    }

    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        (git_actions::HERE, self.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        (self.confirming.is_none() && !self.actions.reviewing()).then_some(Command::Git)
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.showing = true;
        if let Some(thread) = self.thread {
            self.read_status(thread, around);
        }
        Dialog::draw(self, app, around);
    }

    fn hide(&mut self) {
        self.view.visible(false);
        self.message_box.visible(false);
        self.confirming = None;
        self.actions.put_away();
    }

    /// An action keeps being heard, so that it is told of once the dialog shows again.
    fn hidden(&mut self, _: &App, around: &mut dyn DialogSurroundings) {
        self.showing = false;
        self.let_go_of_reading(around);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let (took, asked) = Actions::key(self, app, key, around.reachable(), back);
        match asked {
            Some(ActionsRequest::Back) => return DialogOutcome::Close,
            Some(ActionsRequest::Act(act)) => {
                if let Some(thread) = self.thread {
                    self.act(thread, act, around);
                }
            }
            None => {}
        }
        if took {
            return DialogOutcome::Took;
        }
        Dialog::draw(self, app, around);
        DialogOutcome::Passed
    }

    fn point(&mut self, app: &App, row: RowClick) -> Option<PointerAction> {
        let at = self.window.pointed(row)?;
        if !self.actions.point(at) {
            return None;
        }
        app.blur();
        key_named("space").map(PointerAction::Press)
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let Some(thread) = around.thread() else { return };
        let folder = one_line(app, &folder_as_shown(&thread.folder, around.home()));
        let (down, reachable) = (around.down(), around.reachable());
        Actions::draw(self, app, &thread_title(&thread), &folder, down, reachable);
    }
}

impl Feature for Actions {
    fn available(&self, _: &App, _: Command, model: &Model) -> bool {
        model.shown().is_some() && !model.alone()
    }

    fn run(&mut self, _: &App, _: Command, cx: &mut dyn Context) {
        let model = cx.model();
        let Some(thread) = model.shown().filter(|_| model.reachable()) else { return };
        self.show(thread, cx);
        cx.cover(DialogKind::Actions);
    }

    /// Only the reading and the action it waits on are heard. Once an action ends, the folder is read again while the
    /// dialog shows.
    fn heard(&mut self, _: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        if Some(ticket) == self.asked {
            self.reading_heard(ticket, machine, answer, cx);
        } else if self.running == Some(ticket) {
            let ended = self.action_heard(ticket, machine, answer, cx);
            if ended
                && self.showing
                && cx.model().reachable()
                && let Some(thread) = self.thread
            {
                self.read_status(thread, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_client::data::{GitAction, GitStatus};
    use lithium_protocol::request;
    use lithium_protocol::{ChangedFile, ClientMessage};
    use opentui::testing::TestApp;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn status() -> GitStatus {
        GitStatus { branch: Some("work".to_owned()), primary_remote: true, ..GitStatus::default() }
    }

    fn last(sent: &RefCell<Vec<ClientMessage>>) -> ClientMessage {
        sent.borrow().last().cloned().expect("the screen asked")
    }

    fn on_default_branch(width: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = showing(width, 24, earlier());
        crate::testing::shortcut(&app, "g g");
        let ClientMessage::GitStatus(request::GitStatus { .. }) = last(&sent) else {
            panic!("not asked: {:?}", last(&sent))
        };
        let request = request_of(|asked| matches!(asked, ClientMessage::GitStatus(request::GitStatus { .. })));
        let files = vec![
            ChangedFile { path: "crates/daemon/src/lib.rs".to_owned(), insertions: 12, deletions: 3 },
            ChangedFile { path: "README.md".to_owned(), insertions: 2, deletions: 0 },
        ];
        let status = GitStatus {
            branch: Some("main".to_owned()),
            default_branch: true,
            upstream: Some("origin/main".to_owned()),
            primary_remote: true,
            ahead_of_default: Some(0),
            files,
            ..GitStatus::default()
        };
        app.proxy().send(streamed(request, &status)).unwrap();
        settled(&app);
        (app, sent)
    }

    #[test]
    fn the_file_left_out_of_a_commit_is_the_one_marked_on_screen() {
        let (app, sent) = showing(100, 24, earlier());
        crate::testing::shortcut(&app, "g g");
        let ClientMessage::GitStatus(request::GitStatus { .. }) = last(&sent) else {
            panic!("not asked: {:?}", last(&sent))
        };
        let request = request_of(|asked| matches!(asked, ClientMessage::GitStatus(request::GitStatus { .. })));
        let path = |at: usize| format!("src/file_{at:02}.rs");
        let files = (0..16).map(|at| ChangedFile { path: path(at), insertions: 1, deletions: 0 }).collect();
        let status = GitStatus { files, ..status() };
        app.proxy().send(streamed(request, &status)).unwrap();
        settled(&app);
        app.press("c");
        app.press("tab");
        for _ in 0..13 {
            app.press("down");
        }
        app.press("space");
        let frame = settled(&app);
        app.press("tab");
        app.press("enter");
        settled(&app);

        let marked = frame.lines().find(|line| line.contains('›')).unwrap_or_else(|| panic!("no mark:\n{frame}"));
        assert!(marked.contains(&path(13)), "{frame}");
        let ClientMessage::GitAct(request::GitAct { act: GitAct::Run { files: Some(files), .. }, .. }) = last(&sent)
        else {
            panic!("not committed: {:?}", last(&sent))
        };
        assert_eq!(files, (0..16).filter(|at| *at != 13).map(path).collect::<Vec<_>>());
    }

    #[test]
    fn the_default_branch_is_pushed_only_once_the_user_says_so() {
        for (key, feature_branch) in [("right", false), ("end", true)] {
            let (app, sent) = on_default_branch(100);
            app.press("enter");
            settled(&app);
            assert!(
                matches!(last(&sent), ClientMessage::GitStatus(request::GitStatus { .. })),
                "ran without asking: {:?}",
                last(&sent)
            );
            app.press(key);
            app.press("enter");
            settled(&app);
            let act = GitAct::Run { action: GitAction::CommitPush, message: None, feature_branch, files: None };
            assert!(
                matches!(last(&sent), ClientMessage::GitAct(request::GitAct { act: sent, .. }) if sent == act),
                "{:?}",
                last(&sent)
            );
        }
    }

    #[test]
    fn a_reading_answered_again_after_a_fetch_is_the_one_acted_on() {
        let (app, sent) = showing(100, 24, earlier());
        crate::testing::shortcut(&app, "g g");
        let ClientMessage::GitStatus(request::GitStatus { .. }) = last(&sent) else {
            panic!("not asked: {:?}", last(&sent))
        };
        let read = request_of(|asked| matches!(asked, ClientMessage::GitStatus(request::GitStatus { .. })));
        let tracked = |ahead| GitStatus { upstream: Some("origin/work".to_owned()), ahead, ..status() };
        for status in [tracked(0), tracked(2)] {
            app.proxy().send(streamed(read, &status)).unwrap();
        }
        settled(&app);
        app.press("p");
        settled(&app);
        assert!(
            matches!(last(&sent), ClientMessage::GitAct(request::GitAct { .. })),
            "the second reading went unheard"
        );
    }
}
