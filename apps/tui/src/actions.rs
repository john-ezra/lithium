//! What the daemon sends is from outside, so each path and each reason is made one line before it shows.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::confirm::{self, Confirm};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature, Model};
use crate::fit::{columns, cut_end, cut_start, folder_as_shown, one_line, shown_reason};
use crate::frame::Room;
use crate::keys::key_named;
use crate::keys_line::KeysLine;
use crate::theme::Themed;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::{GitAct, GitAction, GitStatus, PullRequestState};
use lithium_client::keys::{Command, DialogKind, Hint};
use lithium_client::link::DROPPED;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::git::{GitFailure, GitResponse};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::HashSet;

#[derive(Debug, PartialEq, Eq)]
pub enum ActionsRequest {
    Back,
    Act(GitAct),
}

enum GitStatusRead {
    Reading,
    Known(Box<GitStatus>),
    Unavailable(String),
}

enum Stage {
    Menu,
    Commit(Form),
    Confirm(Pending),
}

struct Form {
    excluded: HashSet<String>,
    cursor: usize,
}

struct Pending {
    choice: Confirm,
    action: GitAction,
    branch: String,
    includes_commit: bool,
}

struct ActReport {
    title: String,
    description: Option<String>,
    failed: bool,
}

impl ActReport {
    fn failed(why: &str) -> Self {
        ActReport { title: "Action failed".to_owned(), description: Some(why.to_owned()), failed: true }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Quick {
    label: &'static str,
    act: Option<QuickAct>,
    hint: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuickAct {
    Run(GitAction),
    Pull,
}

const BUSY: &str = "Git action in progress.";
const UNAVAILABLE: &str = "Git status is unavailable.";
const UP_TO_DATE: &str = "Branch is up to date. No action needed.";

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
    read: GitStatusRead,
    stage: Stage,
    /// The reading of where the folder stands still heard: its answer while `reading`, then the second a fetch may give.
    asked: Option<Ticket>,
    window: Window<usize>,
    reading: bool,
    /// Its request, and the step it has begun, if it has said.
    running: Option<(Ticket, Option<String>)>,
    said: Option<ActReport>,
    /// From [`Dialog::shown`] to [`Dialog::hidden`].
    showing: bool,
}

impl Actions {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let message =
            Textarea::new(app).bind("shift+enter", EditorAction::Newline).bind("alt+enter", EditorAction::Newline);
        message.placeholder("Leave empty to auto-generate");
        let message_box = View::new(app)
            .border(BorderStyle::Rounded)
            .title("Commit message (optional)")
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
            read: GitStatusRead::Reading,
            stage: Stage::Menu,
            asked: None,
            window,
            reading: false,
            running: None,
            said: None,
            showing: false,
        }
    }

    /// Of the thread shown, whose folder's status the daemon is asked for once the dialog shows. Another thread's
    /// action, though it runs on, is no longer heard.
    fn show(&mut self, thread: ThreadAt, cx: &mut dyn Context) {
        if self.thread != Some(thread) {
            if let Some((ticket, _)) = self.running.take() {
                cx.stop_hearing(ticket);
            }
            (self.thread, self.said, self.stage) = (Some(thread), None, Stage::Menu);
            self.read = GitStatusRead::Reading;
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
        self.reading = self.asked.is_some();
        if !self.reading {
            self.read = GitStatusRead::Unavailable(DROPPED.to_owned());
        }
    }

    fn let_go_of_reading(&mut self, cx: &mut dyn Context) {
        if let Some(ticket) = self.asked.take() {
            cx.stop_hearing(ticket);
        }
        self.reading = false;
    }

    fn act(&mut self, thread: ThreadAt, act: GitAct, cx: &mut dyn Context) {
        match cx.daemons().act_on_git(thread, act) {
            Ok(ticket) => {
                cx.hear(ticket);
                self.running = Some((ticket, None));
            }
            Err(_) => self.said = Some(ActReport::failed(DROPPED)),
        }
    }

    /// Its first answer is what the folder is read to be, and a fetch that ends within seconds of it may give a second.
    fn reading_heard(&mut self, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        let first = std::mem::take(&mut self.reading);
        match answer {
            Answer::Response(Response::Git(GitResponse::Status(Ok(status)))) => {
                self.read = GitStatusRead::Known(Box::new(status));
                if first {
                    return cx.keep_hearing(ticket, machine);
                }
                cx.stop_hearing(ticket);
            }
            Answer::Response(Response::Git(GitResponse::Status(Err(reason)))) => {
                self.read = GitStatusRead::Unavailable(reason);
                cx.stop_hearing(ticket);
            }
            Answer::Dropped if first => self.read = GitStatusRead::Unavailable(DROPPED.to_owned()),
            Answer::Response(_) | Answer::Dropped => {}
        }
        self.asked = None;
    }

    /// `true` once the action has come to an end the daemon told, after which the folder is to be read again.
    fn action_heard(&mut self, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) -> bool {
        let (said, told) = match answer {
            Answer::Response(Response::Git(GitResponse::Progress(step))) => {
                if let Some((_, at)) = &mut self.running {
                    *at = Some(step);
                }
                cx.keep_hearing(ticket, machine);
                return false;
            }
            Answer::Response(Response::Git(GitResponse::Acted(Ok(done)))) => {
                (ActReport { title: done.title, description: done.description, failed: false }, true)
            }
            Answer::Response(Response::Git(GitResponse::Acted(Err(GitFailure { title, reason })))) => {
                (ActReport { title, description: Some(reason), failed: true }, true)
            }
            Answer::Dropped => (ActReport::failed(DROPPED), false),
            Answer::Response(_) => return false,
        };
        (self.running, self.said) = (None, Some(said));
        told
    }

    fn status(&self) -> Option<&GitStatus> {
        match &self.read {
            GitStatusRead::Known(status) => Some(status),
            _ => None,
        }
    }

    /// A key the view does not take goes on to the message being typed.
    pub fn key(&mut self, app: &App, key: &KeyEvent, reachable: bool, back: bool) -> (bool, Option<ActionsRequest>) {
        let asked = match &mut self.stage {
            Stage::Menu => self.menu_key(key, reachable, back),
            Stage::Commit(_) => return self.form_key(app, key, reachable),
            Stage::Confirm(_) => self.confirm_key(key, reachable),
        };
        (true, asked)
    }

    /// The latest reading must have answered, so that no action is taken on what the folder was.
    fn acts(&self, reachable: bool) -> bool {
        reachable && self.running.is_none() && !self.reading
    }

    fn menu_key(&mut self, key: &KeyEvent, reachable: bool, back: bool) -> Option<ActionsRequest> {
        if key.matches("escape") || back {
            return Some(ActionsRequest::Back);
        }
        let idle = self.acts(reachable);
        let status = self.status()?.clone();
        let menu = menu(&status);
        if key.matches("enter") && idle {
            return match quick(Some(&status), false).act? {
                QuickAct::Pull => self.run(GitAct::Pull),
                QuickAct::Run(action) => self.run_checked(&status, action),
            };
        }
        if key.matches("c") && idle && menu[0].1.is_none() {
            self.stage = Stage::Commit(Form { excluded: HashSet::new(), cursor: 0 });
            self.window.to_first();
            self.message_box.visible(true);
            self.message.focus();
        }
        if key.matches("p") && idle && menu.get(1).is_some_and(|item| item.1.is_none()) {
            return self.run_checked(&status, GitAction::Push);
        }
        if key.matches("r") && idle && menu.get(2).is_some_and(|item| item.1.is_none()) {
            return self.run_checked(&status, GitAction::CreatePr);
        }
        None
    }

    fn run_checked(&mut self, status: &GitStatus, action: GitAction) -> Option<ActionsRequest> {
        if status.default_branch
            && action != GitAction::Commit
            && let Some(branch) = &status.branch
        {
            let includes_commit = action.commits() && status.has_changes();
            let mut pending = Pending {
                choice: Confirm::new("Cancel", "Use default branch"),
                action,
                branch: branch.clone(),
                includes_commit,
            };
            if feature_branch_unavailable(&pending, Some(status)).is_none() {
                pending.choice = pending.choice.also("Create feature branch");
            }
            self.stage = Stage::Confirm(pending);
            return None;
        }
        self.run(GitAct::Run { action, message: None, feature_branch: false, files: None })
    }

    fn run(&mut self, act: GitAct) -> Option<ActionsRequest> {
        self.said = None;
        Some(ActionsRequest::Act(act))
    }

    fn confirm_key(&mut self, key: &KeyEvent, reachable: bool) -> Option<ActionsRequest> {
        let Stage::Confirm(pending) = &mut self.stage else { return None };
        let answer = pending.choice.key(key)?;
        if answer == 0 {
            self.stage = Stage::Menu;
            return None;
        }
        let Stage::Confirm(pending) = &self.stage else { return None };
        let action = pending.action;
        let feature_branch = answer == 2;
        let status = self.status()?;
        if !self.acts(reachable)
            || status.branch.as_ref() != Some(&pending.branch)
            || feature_branch && feature_branch_unavailable(pending, Some(status)).is_some()
        {
            return None;
        }
        self.stage = Stage::Menu;
        self.run(GitAct::Run { action, message: None, feature_branch, files: None })
    }

    fn form_key(&mut self, app: &App, key: &KeyEvent, reachable: bool) -> (bool, Option<ActionsRequest>) {
        let files: Vec<String> =
            self.status().map(|status| status.files.iter().map(|file| file.path.clone()).collect()).unwrap_or_default();
        let (acts, on_files) = (self.acts(reachable), self.on_files());
        let Stage::Commit(form) = &mut self.stage else { return (false, None) };
        if key.matches("escape") {
            self.stage = Stage::Menu;
            self.message_box.visible(false);
            self.message.set_text("");
            app.blur();
            return (true, None);
        }
        if key.matches("tab") {
            if on_files {
                self.message.focus()
            } else {
                app.blur()
            }
            return (true, None);
        }
        let new_branch = key.matches("alt+n");
        if key.matches("enter") || new_branch {
            let selected: Vec<String> = files.iter().filter(|file| !form.excluded.contains(*file)).cloned().collect();
            if selected.is_empty() || !acts {
                return (true, None);
            }
            let files = (!form.excluded.is_empty()).then_some(selected);
            let message = Some(self.message.text().trim().to_owned()).filter(|message| !message.is_empty());
            let act = GitAct::Run { action: GitAction::Commit, message, feature_branch: new_branch, files };
            self.stage = Stage::Menu;
            self.message_box.visible(false);
            self.message.set_text("");
            app.blur();
            return (true, self.run(act));
        }
        if !on_files {
            return (false, None);
        }
        let last = files.len().saturating_sub(1);
        match () {
            () if key.matches("up") => form.cursor = form.cursor.saturating_sub(1),
            () if key.matches("down") => form.cursor = (form.cursor + 1).min(last),
            () if key.matches("space") => {
                if let Some(file) = files.get(form.cursor)
                    && !form.excluded.remove(file)
                {
                    form.excluded.insert(file.clone());
                }
            }
            () if key.matches("a") => {
                form.excluded = if form.excluded.is_empty() { files.into_iter().collect() } else { HashSet::new() };
            }
            () => {}
        }
        (true, None)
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
        let heading = match &self.stage {
            Stage::Commit(_) => "Commit changes",
            _ => "Git",
        };
        let state = match (self.reading, &self.running) {
            (_, Some(_)) => "running",
            (true, None) => "reading",
            (false, None) => "",
        };
        let state = cut_end(app, down.unwrap_or(state), inside);
        let room = inside.saturating_sub(columns(app, &state) + usize::from(!state.is_empty()));
        self.title.set_text(cut_end(app, &format!("{heading} · {}", one_line(app, title)), room));
        self.status.set_text(state);
        self.rows.clear();
        self.keys.set_text(match &self.stage {
            Stage::Confirm(pending) => pending.choice.draw(app, &self.named, usize::from(width), usize::from(height)),
            _ => self.named.row(app, self.key_names(reachable), usize::from(width)),
        });
        let room = usize::from(height)
            .saturating_sub(1 + self.named.rows() + if self.message_box.is_visible() { 5 } else { 0 });
        let mut lines = self.place_lines(app, folder, inside);
        let said = self.said_line(app, inside);
        let left = room.saturating_sub(lines.len() + if said.is_some() { 2 } else { 0 });
        lines.extend(match &self.stage {
            Stage::Menu => self.menu_lines(app, inside, left),
            Stage::Commit(form) => self.form_lines(app, form, inside, left),
            Stage::Confirm(pending) => self.confirm_lines(app, pending, inside),
        });
        if let Some(said) = said {
            lines.extend([Line::blank(), said]);
        }
        if let Stage::Confirm(pending) = &self.stage
            && lines.len() > room
        {
            pending.choice.visible(false);
        }
        for line in lines.into_iter().take(room) {
            self.rows.add(&line.show(app, &self.window));
        }
    }

    fn place_lines(&self, app: &App, folder: &str, inside: usize) -> Vec<Line> {
        let theme = app.theme();
        let mut lines = vec![Line::pair("Folder", cut_start(app, folder, inside.saturating_sub(9)), theme.foreground)];
        match &self.read {
            GitStatusRead::Reading => {}
            GitStatusRead::Unavailable(reason) => {
                let said = format!(" {UNAVAILABLE} {}", shown_reason(app, reason));
                lines.push(Line::text(cut_end(app, &said, inside), theme.error));
            }
            GitStatusRead::Known(status) => {
                let branch = status
                    .branch
                    .as_deref()
                    .map_or_else(|| "(detached HEAD)".to_owned(), |branch| one_line(app, branch));
                let mut parts = vec![branch];
                parts.extend(status.upstream.as_deref().map(|upstream| one_line(app, upstream)));
                if status.ahead > 0 {
                    parts.push(format!("{} ahead", status.ahead));
                }
                if status.behind > 0 {
                    parts.push(format!("{} behind", status.behind));
                }
                let warning = status.default_branch.then_some("Default branch");
                let room = inside.saturating_sub(9 + warning.map_or(0, |warning| columns(app, warning) + 2));
                let branch = cut_end(app, &parts.join(" · "), room);
                lines.push(Line::pair("Branch", branch, theme.foreground).ending(warning, theme.warning));
            }
        }
        lines.push(Line::blank());
        lines
    }

    fn menu_lines(&self, app: &App, inside: usize, room: usize) -> Vec<Line> {
        let theme = app.theme();
        let status = self.status();
        let busy = self.running.is_some();
        let mut lines = Vec::new();
        let quick = quick(status, busy);
        let (color, hint) = match quick.act {
            Some(_) if !self.reading => (theme.foreground, ""),
            Some(_) => (theme.muted, ""),
            None => (theme.muted, quick.hint),
        };
        let item = |key, label, said, color| {
            let item = Line::item(app, key, label, said, color, inside);
            if color == theme.foreground { item.pressing(key) } else { item }
        };
        lines.push(item("enter", quick.label, hint, color));
        if let Some(status) = status {
            for (key, (label, reason)) in ["c", "p", "r"].into_iter().zip(menu(status)) {
                let reason = if busy { Some(BUSY) } else { reason };
                let color = if reason.is_some() || self.reading { theme.muted } else { theme.foreground };
                lines.push(item(key, label, reason.unwrap_or_default(), color));
            }
            lines.push(Line::blank());
            let room = room.saturating_sub(lines.len());
            lines.extend(files_lines(app, status, None, inside, room, &theme, &self.window));
        }
        lines
    }

    fn form_lines(&self, app: &App, form: &Form, inside: usize, room: usize) -> Vec<Line> {
        let theme = app.theme();
        let said = "Review and confirm your commit. Leave the message blank to auto-generate one.";
        let mut lines = vec![Line::text(cut_end(app, &format!(" {said}"), inside), theme.muted), Line::blank()];
        if let Some(status) = self.status() {
            let (form, room) = (Some((form, self.on_files())), room.saturating_sub(lines.len()));
            lines.extend(files_lines(app, status, form, inside, room, &theme, &self.window));
        }
        lines
    }

    fn confirm_lines(&self, app: &App, pending: &Pending, inside: usize) -> Vec<Line> {
        let theme = app.theme();
        let (title, description, continues) = default_branch_copy(pending);
        let mut lines = vec![Line::text(cut_end(app, &format!(" {title}"), inside), theme.warning)];
        for line in crate::fit::wrapped(app, &description, inside.saturating_sub(1)) {
            lines.push(Line::text(format!(" {line}"), theme.foreground));
        }
        let unavailable = feature_branch_unavailable(pending, self.status());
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
        if let Some((_, step)) = &self.running {
            let step = one_line(app, step.as_deref()?);
            return Some(Line::text(cut_end(app, &format!(" {step}"), inside), theme.muted));
        }
        let said = self.said.as_ref()?;
        let text = match &said.description {
            Some(description) => format!(" {} · {}", one_line(app, &said.title), shown_reason(app, description)),
            None => format!(" {}", one_line(app, &said.title)),
        };
        Some(Line::text(cut_end(app, &text, inside), if said.failed { theme.error } else { theme.success }))
    }

    fn key_names(&self, reachable: bool) -> Vec<Hint> {
        let idle = self.acts(reachable);
        match &self.stage {
            Stage::Menu => {
                let status = self.status();
                let quick = quick(status, !idle);
                let enabled =
                    |at: usize| status.is_some_and(|status| menu(status).get(at).is_some_and(|item| item.1.is_none()));
                [
                    (idle && quick.act.is_some()).then_some(quick_key(&quick)),
                    (idle && enabled(0)).then_some(Hint::own("c", "review commit")),
                    (idle && enabled(1)).then_some(Hint::own("p", "push")),
                    (idle && enabled(2)).then_some(Hint::own("r", "create pr")),
                    Some(Hint::own("esc", "back")),
                ]
                .into_iter()
                .flatten()
                .collect()
            }
            Stage::Commit(_) => [
                idle.then_some(Hint::own("enter", "commit")),
                idle.then_some(Hint::own("alt+n", "commit on new branch")),
                Some(if self.on_files() { Hint::own("tab", "message") } else { Hint::own("tab", "files") }),
                self.on_files().then_some(Hint::own("space", "include")),
                self.on_files().then_some(Hint::own("a", "all")),
                Some(Hint::own("esc", "cancel")),
                (!self.on_files()).then_some(Hint::own("shift+enter", "new line")),
            ]
            .into_iter()
            .flatten()
            .collect(),
            Stage::Confirm(_) => confirm::KEYS.to_vec(),
        }
    }
}

fn quick_key(quick: &Quick) -> Hint {
    match quick.label {
        "Commit" => Hint::own("enter", "commit"),
        "Commit & push" => Hint::own("enter", "commit & push"),
        "Commit, push & PR" => Hint::own("enter", "commit, push & pr"),
        "Push" => Hint::own("enter", "push"),
        "Push & create PR" => Hint::own("enter", "push & create pr"),
        "Pull" => Hint::own("enter", "pull"),
        _ => Hint::own("enter", "create pr"),
    }
}

fn files_lines(
    app: &App,
    status: &GitStatus,
    form: Option<(&Form, bool)>,
    inside: usize,
    room: usize,
    theme: &Theme,
    window: &Window<usize>,
) -> Vec<Line> {
    let excluded = |path: &str| form.is_some_and(|(form, _)| form.excluded.contains(path));
    let included: Vec<_> = status.files.iter().filter(|file| !excluded(&file.path)).collect();
    let (gained, lost) =
        included.iter().fold((0, 0), |(gained, lost), file| (gained + file.insertions, lost + file.deletions));
    let counted = match (form, included.len() == status.files.len()) {
        (Some(_), false) => format!("Files ({} of {})", included.len(), status.files.len()),
        _ => "Files".to_owned(),
    };
    let sums = if status.files.is_empty() { String::new() } else { format!("+{gained} / -{lost}") };
    let mut lines = vec![Line::text(format!(" {counted}"), theme.muted).ending(Some(&sums), theme.muted)];
    if status.files.is_empty() {
        lines.push(Line::text("   none", theme.foreground));
        return lines;
    }
    let cursor = form.filter(|(_, on_files)| *on_files).map(|(form, _)| form.cursor);
    let rows = room.saturating_sub(1).max(1);
    let shown = window.show(status.files.len(), rows, cursor.map(|cursor| (cursor, cursor..cursor + 1)));
    for (at, file) in status.files.iter().enumerate().skip(shown.start).take(shown.len()) {
        let mark = if cursor == Some(at) { "›" } else { " " };
        let check = match form {
            Some(_) if excluded(&file.path) => "[ ] ",
            Some(_) => "[x] ",
            None => "",
        };
        let counts = if excluded(&file.path) {
            "Excluded".to_owned()
        } else {
            format!("+{} / -{}", file.insertions, file.deletions)
        };
        let lead = format!(" {mark} {check}");
        let path_room = inside.saturating_sub(columns(app, &lead) + columns(app, &counts) + 2);
        let path = cut_start(app, &one_line(app, &file.path), path_room);
        let color = if excluded(&file.path) { theme.muted } else { theme.foreground };
        let line = Line::text(format!("{lead}{path}"), color).ending(Some(&counts), theme.muted);
        lines.push(if form.is_some() { line.marked(at).chosen(cursor == Some(at)) } else { line });
    }
    lines
}

fn quick(status: Option<&GitStatus>, busy: bool) -> Quick {
    let hint = |label, hint| Quick { label, act: None, hint };
    let run = |label, action| Quick { label, act: Some(QuickAct::Run(action)), hint: "" };
    if busy {
        return hint("Commit", BUSY);
    }
    let Some(status) = status else { return hint("Commit", UNAVAILABLE) };
    if status.branch.is_none() {
        return hint("Commit", "Create and checkout a ref before pushing or opening a pull request.");
    }
    let (ahead, behind) = (status.ahead > 0, status.behind > 0);
    let ahead_of_default = status.ahead_of_default.unwrap_or(status.ahead) > 0;
    // A branch whose pull request is open goes no further than a push, as the push reaches the pull request.
    let pushes_only = open_pull_request(status) || status.default_branch;
    if status.has_changes() {
        return match () {
            () if behind || (status.upstream.is_none() && !status.primary_remote) => run("Commit", GitAction::Commit),
            () if pushes_only => run("Commit & push", GitAction::CommitPush),
            () => run("Commit, push & PR", GitAction::CommitPushPr),
        };
    }
    if status.upstream.is_none() {
        return match () {
            // T3 Code publishes from here through a dialog, which Lithium does not have.
            () if !status.primary_remote => {
                hint("Publish repository", "Add an \"origin\" remote with Git before pushing.")
            }
            () if !ahead && open_pull_request(status) => hint("Commit", UP_TO_DATE),
            () if !ahead => hint("Push", "No local commits to push."),
            () if pushes_only => run("Push", GitAction::Push),
            () => run("Push & create PR", GitAction::CreatePr),
        };
    }
    match () {
        () if ahead && behind => hint("Sync ref", "Branch has diverged from upstream. Rebase/merge first."),
        () if behind => Quick { label: "Pull", act: Some(QuickAct::Pull), hint: "" },
        () if ahead && pushes_only => run("Push", GitAction::Push),
        () if ahead => run("Push & create PR", GitAction::CreatePr),
        () if open_pull_request(status) => hint("Commit", UP_TO_DATE),
        () if ahead_of_default && !status.default_branch => run("Create PR", GitAction::CreatePr),
        () => hint("Commit", UP_TO_DATE),
    }
}

fn open_pull_request(status: &GitStatus) -> bool {
    status.pull_request == Some(PullRequestState::Open)
}

fn menu(status: &GitStatus) -> Vec<(&'static str, Option<&'static str>)> {
    let (branch, behind) = (status.branch.is_some(), status.behind > 0);
    let pushes_somewhere = status.upstream.is_some() || status.primary_remote;
    let commit =
        ("Review commit…", (!status.has_changes()).then_some("Worktree is clean. Make changes before committing."));
    if !status.primary_remote {
        return vec![commit];
    }
    let push = match () {
        () if !branch => Some("Detached HEAD: check out a branch before pushing."),
        () if behind => Some("Branch is behind upstream. Pull/rebase before pushing."),
        () if !pushes_somewhere => Some("Add an \"origin\" remote before pushing."),
        () if status.ahead == 0 => Some("No local commits to push."),
        () => None,
    };
    if open_pull_request(status) {
        return vec![commit, ("Push", push)];
    }
    let pull_request = match () {
        () if !branch => Some("Detached HEAD: check out a branch before creating a pull request."),
        () if !pushes_somewhere => Some("Add an \"origin\" remote before creating a pull request."),
        // On the default branch no commits count as ahead of it, so "no local commits" would be false beside those it
        // is ahead of its upstream by: no reason is given.
        () if status.default_branch && status.ahead > 0 => Some(""),
        () if status.ahead_of_default.unwrap_or(status.ahead) == 0 => {
            Some("No local commits to include in a pull request.")
        }
        () if behind => Some("Branch is behind upstream. Pull/rebase before creating a pull request."),
        () => None,
    };
    vec![commit, ("Push", push), ("Create PR", pull_request)]
}

fn default_branch_copy(pending: &Pending) -> (&'static str, String, String) {
    let branch = &pending.branch;
    let ends = "You can continue on this ref or create a feature ref and run the same action there.";
    match (pending.action, pending.includes_commit) {
        (GitAction::Push | GitAction::CommitPush, true) => (
            "Commit & push to default ref?",
            format!("This action will commit and push changes on \"{branch}\". {ends}"),
            format!("Commit & push to {branch}"),
        ),
        (GitAction::Push | GitAction::CommitPush, false) => (
            "Push to default ref?",
            format!("This action will push local commits on \"{branch}\". {ends}"),
            format!("Push to {branch}"),
        ),
        (_, true) => (
            "Commit, push & create PR from default ref?",
            format!("This action will commit, push, and create a pull request on \"{branch}\". {ends}"),
            "Commit, push & create PR".to_owned(),
        ),
        (_, false) => (
            "Push & create PR from default ref?",
            format!("This action will push local commits and create a pull request on \"{branch}\". {ends}"),
            "Push & create PR".to_owned(),
        ),
    }
}

/// The new branch is named from the commit the action makes, so one that makes none cannot go on a new branch.
fn feature_branch_unavailable(pending: &Pending, status: Option<&GitStatus>) -> Option<String> {
    let branch = &pending.branch;
    if !status.is_none_or(GitStatus::has_changes) {
        return Some(format!(
            "There are no changes to commit, so a feature branch can't be named. Create a branch yourself or continue \
             on {branch}."
        ));
    }
    matches!(pending.action, GitAction::Push | GitAction::CreatePr).then(|| {
        format!(
            "This action doesn't commit your changes, so a feature branch can't be named. Create a branch yourself or \
             continue on {branch}."
        )
    })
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
        if let Stage::Confirm(pending) = &mut self.stage {
            pending.choice.reset();
        }
    }

    fn has_input(&self) -> bool {
        matches!(self.stage, Stage::Commit(_)) && !self.message.text().is_empty()
    }

    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in the Git actions", self.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Git)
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
        self.stage = Stage::Menu;
        if self.running.is_none() {
            self.said = None;
        }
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
        let Stage::Commit(form) = &mut self.stage else { return None };
        form.cursor = at;
        app.blur();
        key_named("space").map(PointerAction::Press)
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let Some(thread) = around.thread() else { return };
        let folder = one_line(app, &folder_as_shown(&thread.folder, around.home()));
        let (down, reachable) = (around.down(), around.reachable());
        Actions::draw(self, app, &thread.title(), &folder, down, reachable);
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
        } else if self.running.as_ref().is_some_and(|(running, _)| *running == ticket) {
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
    use lithium_protocol::request;
    use lithium_protocol::{ChangedFile, ClientMessage};
    use opentui::testing::TestApp;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn status() -> GitStatus {
        GitStatus { branch: Some("work".to_owned()), primary_remote: true, ..GitStatus::default() }
    }

    #[test]
    fn enter_runs_the_action_t3_code_picks() {
        let file = lithium_protocol::ChangedFile { path: "a".to_owned(), insertions: 1, deletions: 0 };
        let changed = GitStatus { files: vec![file], ..status() };
        let act = |status: GitStatus| quick(Some(&status), false).act;
        let run = |action| Some(QuickAct::Run(action));
        assert_eq!(act(changed.clone()), run(GitAction::CommitPushPr));
        assert_eq!(act(GitStatus { default_branch: true, ..changed.clone() }), run(GitAction::CommitPush));
        assert_eq!(
            act(GitStatus { behind: 1, upstream: Some("origin/work".to_owned()), ..changed }),
            run(GitAction::Commit)
        );
        assert_eq!(act(GitStatus { ahead: 2, ..status() }), run(GitAction::CreatePr));
        assert_eq!(act(status()), None);
        let tracked = GitStatus { upstream: Some("origin/work".to_owned()), ..status() };
        assert_eq!(act(GitStatus { behind: 1, ..tracked.clone() }), Some(QuickAct::Pull));
        assert_eq!(act(GitStatus { ahead: 1, behind: 1, ..tracked.clone() }), None);
        assert_eq!(act(GitStatus { ahead: 1, default_branch: true, ..tracked.clone() }), run(GitAction::Push));
        assert_eq!(act(GitStatus { ahead_of_default: Some(3), ..tracked.clone() }), run(GitAction::CreatePr));
        assert_eq!(act(GitStatus { ahead_of_default: Some(0), ..tracked }), None);
    }

    fn last(sent: &RefCell<Vec<ClientMessage>>) -> ClientMessage {
        sent.borrow().last().cloned().expect("the screen asked")
    }

    fn on_default_branch(width: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = showing(width, 24, earlier());
        app.press("alt+g");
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
        app.press("alt+g");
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
        app.press("alt+g");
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
