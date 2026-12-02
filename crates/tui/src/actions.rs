//! The Git actions of a thread's folder, which ctrl+g shows as a dialog, as T3 Code's Git control has them: where the
//! folder stands, the one action that fits it best, on enter, and the commit, the push, and the pull request each on a
//! key of its own, with why it cannot be run where it cannot. A commit is reviewed first, in a form of its own: the
//! files it is to hold, any of which can be left out, and its message, which the user's provider writes where it is
//! left empty. An action that would push the repository's default branch asks first whether to go on there or on a new
//! branch.
//!
//! The daemon runs each action, and tells the view each step as it begins and what the action came to, which the view
//! shows until another is run or the view is closed. What the daemon sends is from outside, so each path and each
//! reason is made one line before it shows.

use crate::click::{Clicked, Clicks, Pointed};
use crate::dialog;
use crate::fit::{columns, cut_end, cut_start, one_line, shown_reason};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys::key_named;
use crate::keys_line::KeysLine;
use crate::machine::ThreadAt;
use crate::theme::Themed;
use crate::window::Window;
use lithium_protocol::{GitAct, GitAction, GitDone, GitStatus, PullRequestState};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::HashSet;

/// What the screen is to do for a key in the view.
#[derive(Debug, PartialEq, Eq)]
pub enum Asked {
    Back,
    /// Have the daemon run `act`, as the request numbered `request`.
    Act {
        request: u64,
        act: GitAct,
    },
}

/// What the view knows of where the folder stands.
enum Read {
    Reading,
    Known(Box<GitStatus>),
    Unavailable(String),
}

/// What the view shows, below where the folder stands.
enum Stage {
    Menu,
    Commit(Form),
    Confirm(Pending),
}

/// A commit being reviewed: the files left out of it, and which of the files is chosen. The keyboard is on the
/// message while its box has it, and else on the files.
struct Form {
    excluded: HashSet<String>,
    cursor: usize,
}

/// An action on the default branch, waiting for the user to say whether to go on there, on a new branch, or not.
struct Pending {
    action: GitAction,
    branch: String,
    includes_commit: bool,
}

/// What came of the last action, for the user.
struct Said {
    title: String,
    description: Option<String>,
    failed: bool,
}

/// The one action that fits where the folder stands, as T3 Code picks it.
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
    /// What the keys line names, which the keys view lists whole.
    pub named: KeysLine,
    /// Where it draws.
    room: Room,
    thread: Option<ThreadAt>,
    read: Read,
    stage: Stage,
    /// The latest request for where the folder stands, the only one whose answer is taken, and the last request of any
    /// kind.
    asked: u64,
    requests: u64,
    /// Which of the folder's files show.
    window: Window<usize>,
    /// Whether the latest request for where the folder stands is yet to be answered.
    reading: bool,
    /// The action running, by its request, and the step it has begun, if it has said.
    running: Option<(u64, Option<String>)>,
    said: Option<Said>,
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
            read: Read::Reading,
            stage: Stage::Menu,
            asked: 0,
            requests: 0,
            window,
            reading: false,
            running: None,
            said: None,
        }
    }

    /// Shows the actions of `thread`, which forgets what it knew of another's, and gives the number of the request
    /// that asks where its folder stands.
    pub fn show(&mut self, thread: ThreadAt) -> u64 {
        if self.thread != Some(thread) {
            (self.thread, self.running, self.said, self.stage) = (Some(thread), None, None, Stage::Menu);
            self.read = Read::Reading;
            self.message.set_text("");
        }
        self.view.visible(true);
        self.reading()
    }

    /// Hides the view, which forgets what the last action came to, as T3 Code's notice of it goes, unless an action
    /// runs, whose end then shows when the view is next opened.
    pub fn hide(&mut self) {
        self.view.visible(false);
        self.message_box.visible(false);
        self.stage = Stage::Menu;
        if self.running.is_none() {
            self.said = None;
        }
    }

    pub fn thread(&self) -> Option<ThreadAt> {
        self.thread
    }

    /// Asks again where the folder stands, and gives the number of the request. What was read before shows until the
    /// answer comes.
    pub fn reading(&mut self) -> u64 {
        self.requests += 1;
        (self.asked, self.reading) = (self.requests, true);
        self.asked
    }

    /// Takes where the daemon `said` the folder stands for the request numbered `request`, if it is the latest.
    pub fn status_read(&mut self, request: u64, said: Result<&GitStatus, &str>) {
        if request == self.asked {
            self.reading = false;
            self.read = match said {
                Ok(status) => Read::Known(Box::new(status.clone())),
                Err(reason) => Read::Unavailable(reason.to_owned()),
            };
        }
    }

    /// Takes the step the action numbered `request` has begun, if it is the one running.
    pub fn progressed(&mut self, request: u64, step: &str) {
        if let Some((running, at)) = &mut self.running
            && *running == request
        {
            *at = Some(step.to_owned());
        }
    }

    /// Takes what the action numbered `request` came to, and says whether it was the one running, after which the
    /// folder is to be read again.
    pub fn ended(&mut self, request: u64, came_to: Result<&GitDone, (&str, &str)>) -> bool {
        if self.running.as_ref().is_none_or(|(running, _)| *running != request) {
            return false;
        }
        self.running = None;
        self.said = Some(match came_to {
            Ok(done) => Said { title: done.title.clone(), description: done.description.clone(), failed: false },
            Err((title, reason)) => {
                Said { title: title.to_owned(), description: Some(reason.to_owned()), failed: true }
            }
        });
        true
    }

    /// That the action run, or the reading asked for, will not be answered, as the link has dropped.
    pub fn unanswered(&mut self, why: &str) {
        if self.running.take().is_some() {
            let description = Some(why.to_owned());
            self.said = Some(Said { title: "Action failed".to_owned(), description, failed: true });
        }
        if std::mem::take(&mut self.reading) {
            self.read = Read::Unavailable(why.to_owned());
        }
    }

    fn status(&self) -> Option<&GitStatus> {
        match &self.read {
            Read::Known(status) => Some(status),
            _ => None,
        }
    }

    /// Acts on `key`, given whether the daemon can be reached, and says whether the view took it and what the screen is
    /// to do, if anything. A key the view does not take goes on to the message being typed.
    pub fn key(&mut self, app: &App, key: &KeyEvent, reachable: bool, back: bool) -> (bool, Option<Asked>) {
        let asked = match &mut self.stage {
            Stage::Menu => self.menu_key(key, reachable, back),
            Stage::Commit(_) => return self.form_key(app, key, reachable),
            Stage::Confirm(_) => self.confirm_key(key, reachable),
        };
        (true, asked)
    }

    /// Whether an action may start now: the daemon can be reached, none runs, and the latest reading of where the
    /// folder stands has answered, so that no action is taken on what the folder was.
    fn acts(&self, reachable: bool) -> bool {
        reachable && self.running.is_none() && !self.reading
    }

    fn menu_key(&mut self, key: &KeyEvent, reachable: bool, back: bool) -> Option<Asked> {
        if key.matches("escape") || back {
            return Some(Asked::Back);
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

    /// Runs `action`, unless it would push the default branch, when the user is asked first.
    fn run_checked(&mut self, status: &GitStatus, action: GitAction) -> Option<Asked> {
        if status.default_branch
            && action != GitAction::Commit
            && let Some(branch) = &status.branch
        {
            let includes_commit = action.commits() && status.has_changes();
            self.stage = Stage::Confirm(Pending { action, branch: branch.clone(), includes_commit });
            return None;
        }
        self.run(GitAct::Run { action, message: None, feature_branch: false, files: None })
    }

    fn run(&mut self, act: GitAct) -> Option<Asked> {
        self.requests += 1;
        self.running = Some((self.requests, None));
        self.said = None;
        Some(Asked::Act { request: self.requests, act })
    }

    fn confirm_key(&mut self, key: &KeyEvent, reachable: bool) -> Option<Asked> {
        let Stage::Confirm(pending) = &self.stage else { return None };
        let (action, unavailable) = (pending.action, feature_branch_unavailable(pending, self.status()));
        if key.matches("escape") {
            self.stage = Stage::Menu;
            return None;
        }
        let feature_branch = match () {
            () if key.matches("enter") => false,
            () if key.matches("f") && unavailable.is_none() => true,
            () => return None,
        };
        if !self.acts(reachable) {
            return None;
        }
        self.stage = Stage::Menu;
        self.run(GitAct::Run { action, message: None, feature_branch, files: None })
    }

    fn form_key(&mut self, app: &App, key: &KeyEvent, reachable: bool) -> (bool, Option<Asked>) {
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
        let new_branch = key.matches("ctrl+n");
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

    /// Whether the keyboard is on the files of a commit being reviewed, rather than in its message.
    fn on_files(&self) -> bool {
        !self.message.is_focused()
    }

    /// Puts the mark on `row`, if it is one of the files of a commit being reviewed, and the keyboard on the files, as
    /// a click on it does, which then does what space does there.
    pub fn point(&mut self, app: &App, row: Clicked) -> Option<Pointed> {
        let at = self.window.pointed(row)?;
        let Stage::Commit(form) = &mut self.stage else { return None };
        form.cursor = at;
        app.blur();
        key_named("space").map(Pointed::Press)
    }

    /// Draws the view as it stands, for the thread `title`, whose folder shows as `folder`, saying `down` of the link
    /// while it is down.
    pub fn draw(&mut self, app: &App, title: &str, folder: &str, down: Option<&str>, reachable: bool) {
        let theme = app.theme();
        dialog::dress(app, &self.title, Some(&self.status), &self.keys);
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
        self.keys.set_text(self.named.row(app, self.key_names(reachable), usize::from(width)));
        let room = usize::from(height)
            .saturating_sub(1 + self.named.rows() + if self.message_box.is_visible() { 5 } else { 0 });
        let mut lines = self.place_lines(app, folder, inside);
        // What an action came to keeps its rows under the rest, and the files give way to it.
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
        for line in lines.into_iter().take(room) {
            self.rows.add(&line.show(app, &self.window));
        }
    }

    /// Where the folder stands: the folder, and the branch with its upstream and how far it is from it.
    fn place_lines(&self, app: &App, folder: &str, inside: usize) -> Vec<Line> {
        let theme = app.theme();
        let mut lines = vec![Line::pair("Folder", cut_start(app, folder, inside.saturating_sub(9)), theme.foreground)];
        match &self.read {
            Read::Reading => {}
            Read::Unavailable(reason) => {
                let said = format!(" {UNAVAILABLE} {}", shown_reason(app, reason));
                lines.push(Line::text(cut_end(app, &said, inside), theme.error));
            }
            Read::Known(status) => {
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

    /// The menu's lines, in at most `room` rows, which the files take what is left of. An action that can run now
    /// takes a click, which presses its key.
    fn menu_lines(&self, app: &App, inside: usize, room: usize) -> Vec<Line> {
        let theme = app.theme();
        let status = self.status();
        let busy = self.running.is_some();
        let mut lines = Vec::new();
        let quick = quick(status, busy);
        // Nothing is offered while the folder is read again, as the bar says.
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

    /// The commit form's lines, in at most `room` rows, which the files take what is left of.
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
        // As T3 Code says it, under what the action does and above the choices, which then offer no feature branch.
        let unavailable = feature_branch_unavailable(pending, self.status());
        for line in
            unavailable.iter().flat_map(|unavailable| crate::fit::wrapped(app, unavailable, inside.saturating_sub(1)))
        {
            lines.push(Line::text(format!(" {line}"), theme.muted));
        }
        lines.push(Line::blank());
        let item = |key, label| Line::item(app, key, label, "", theme.foreground, inside).pressing(key);
        lines.push(item("enter", &continues));
        if unavailable.is_none() {
            lines.push(item("f", "Check out feature branch & continue"));
        }
        lines.push(item("esc", "Abort"));
        lines
    }

    /// What came of the last action, or the step the one running has begun.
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
                    (idle && enabled(0)).then_some(Hint::own("c", "commit")),
                    (idle && enabled(1)).then_some(Hint::own("p", "push")),
                    (idle && enabled(2)).then_some(Hint::own("r", "create pr")),
                    Some(Hint::own("esc", "back")),
                    Some(Hint::own("ctrl+c", "quit")),
                ]
                .into_iter()
                .flatten()
                .collect()
            }
            Stage::Commit(_) => [
                idle.then_some(Hint::own("enter", "commit")),
                idle.then_some(Hint::own("ctrl+n", "commit on new branch")),
                Some(if self.on_files() { Hint::own("tab", "message") } else { Hint::own("tab", "files") }),
                self.on_files().then_some(Hint::own("space", "include")),
                self.on_files().then_some(Hint::own("a", "all")),
                Some(Hint::own("esc", "cancel")),
                Some(Hint::own("ctrl+c", "quit")),
                (!self.on_files()).then_some(Hint::own("shift+enter", "new line")),
            ]
            .into_iter()
            .flatten()
            .collect(),
            Stage::Confirm(pending) => {
                let feature = feature_branch_unavailable(pending, self.status()).is_none();
                [
                    idle.then_some(Hint::own("enter", "continue")),
                    (idle && feature).then_some(Hint::own("f", "feature branch")),
                    Some(Hint::own("esc", "abort")),
                ]
                .into_iter()
                .flatten()
                .collect()
            }
        }
    }
}

/// The key line's name for the quick action.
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

/// The files a commit of everything would hold, each with its lines gained and lost, and the sums of those included,
/// as many as `window` shows of them in `room` rows; for a commit being reviewed, `form`, with whether the keyboard is
/// on its files, those left out marked so, the one chosen marked and kept in view, and each taking a click.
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

/// The one action that fits where the folder stands, `status`, while an action runs if `busy`, as T3 Code picks it.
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

/// Whether the branch's pull request is open.
fn open_pull_request(status: &GitStatus) -> bool {
    status.pull_request == Some(PullRequestState::Open)
}

/// The commit, the push, and the pull request, each with why it cannot be run now, if it cannot, as T3 Code has them;
/// no pull request where the branch's is open, and the commit alone for a repository with no remote.
fn menu(status: &GitStatus) -> Vec<(&'static str, Option<&'static str>)> {
    let (branch, behind) = (status.branch.is_some(), status.behind > 0);
    let pushes_somewhere = status.upstream.is_some() || status.primary_remote;
    let commit = ("Commit", (!status.has_changes()).then_some("Worktree is clean. Make changes before committing."));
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
        // T3 Code counts no commits ahead of the default branch on the default branch itself, so that its reason, of
        // no local commits, would be false beside the commits it is ahead of its upstream by; it then says none.
        () if status.default_branch && status.ahead > 0 => Some(""),
        () if status.ahead_of_default.unwrap_or(status.ahead) == 0 => {
            Some("No local commits to include in a pull request.")
        }
        () if behind => Some("Branch is behind upstream. Pull/rebase before creating a pull request."),
        () => None,
    };
    vec![commit, ("Push", push), ("Create PR", pull_request)]
}

/// What the question before an action on the default branch says: its title, what it does, and what going on there
/// is called.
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

/// Why the action waiting cannot go on a new branch instead, if it cannot: the new branch is named from the commit the
/// action makes, so one that makes none cannot.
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

/// A row of the view: text on its left, in a color, and on its right something quieter, if anything; what a click
/// on it does, if anything; and whether it is the row chosen.
pub(crate) struct Line {
    text: String,
    color: Color,
    end: Option<(String, Color)>,
    does: Option<Does>,
    chosen: bool,
}

/// What a click on a line does.
enum Does {
    /// What pressing the key the line names does.
    Press(KeyEvent),
    /// What the key that chooses does with the mark on it, the line being this one of those that take the mark.
    Mark(usize),
}

impl Line {
    pub(crate) fn text(text: impl Into<String>, color: Color) -> Self {
        Self { text: text.into(), color, end: None, does: None, chosen: false }
    }

    pub(crate) fn blank() -> Self {
        Self::text("", Color::TRANSPARENT)
    }

    /// A named part of where the folder stands, as `Folder` and its path.
    fn pair(name: &str, value: String, color: Color) -> Self {
        Self::text(format!(" {name:<8}{value}"), color)
    }

    /// An action on `key`, `label`, with `said` after it, as why it cannot be run.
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

    /// The line, a click on which presses the key `key` names, which is the key that acts on it.
    pub(crate) fn pressing(mut self, key: &str) -> Self {
        self.does = key_named(key).map(Does::Press);
        self
    }

    /// The line, a click on which acts with the view's mark on it, as the `at`th of the lines that take the mark.
    pub(crate) fn marked(mut self, at: usize) -> Self {
        self.does = Some(Does::Mark(at));
        self
    }

    /// The line, the row chosen if `chosen`.
    pub(crate) fn chosen(mut self, chosen: bool) -> Self {
        self.chosen = chosen;
        self
    }

    /// The widget that shows the line, a click on which does what the line says, as `window` is told.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_protocol::{ChangedFile, ClientMessage, DaemonMessage};
    use opentui::testing::TestApp;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn status() -> GitStatus {
        GitStatus { branch: Some("work".to_owned()), primary_remote: true, ..GitStatus::default() }
    }

    /// The one action enter runs is the one T3 Code would, for each way a folder can stand.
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

    /// The screen's latest request, and what it asked.
    fn last(sent: &RefCell<Vec<ClientMessage>>) -> ClientMessage {
        sent.borrow().last().cloned().expect("the screen asked")
    }

    /// The Git actions of a thread on the default branch with a change, shown at `width` columns, as the daemon read
    /// them.
    fn on_default_branch(width: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = showing(width, 24, earlier());
        app.press("ctrl+g");
        let ClientMessage::GitStatus { thread, request } = last(&sent) else { panic!("not asked: {:?}", last(&sent)) };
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
        app.proxy().send(DaemonMessage::GitStatus { thread, request, status }).unwrap();
        settled(&app);
        (app, sent)
    }

    /// In a commit's review with more files than its rows hold, the file Space leaves out is the one marked on screen,
    /// and the commit holds every file but that one.
    #[test]
    fn the_file_left_out_of_a_commit_is_the_one_marked_on_screen() {
        let (app, sent) = showing(100, 24, earlier());
        app.press("ctrl+g");
        let ClientMessage::GitStatus { thread, request } = last(&sent) else { panic!("not asked: {:?}", last(&sent)) };
        let path = |at: usize| format!("src/file_{at:02}.rs");
        let files = (0..16).map(|at| ChangedFile { path: path(at), insertions: 1, deletions: 0 }).collect();
        let status = GitStatus { files, ..status() };
        app.proxy().send(DaemonMessage::GitStatus { thread, request, status }).unwrap();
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
        let ClientMessage::GitAct { act: GitAct::Run { files: Some(files), .. }, .. } = last(&sent) else {
            panic!("not committed: {:?}", last(&sent))
        };
        assert_eq!(files, (0..16).filter(|at| *at != 13).map(path).collect::<Vec<_>>());
    }

    /// Enter on the default branch pushes nothing until the user has said to go on there, or on a new branch, which
    /// the commit then goes on.
    #[test]
    fn the_default_branch_is_pushed_only_once_the_user_says_so() {
        for (key, feature_branch) in [("enter", false), ("f", true)] {
            let (app, sent) = on_default_branch(100);
            app.press("enter");
            settled(&app);
            assert!(matches!(last(&sent), ClientMessage::GitStatus { .. }), "ran without asking: {:?}", last(&sent));
            app.press(key);
            settled(&app);
            let act = GitAct::Run { action: GitAction::CommitPush, message: None, feature_branch, files: None };
            assert!(matches!(last(&sent), ClientMessage::GitAct { act: sent, .. } if sent == act), "{:?}", last(&sent));
        }
    }
}
