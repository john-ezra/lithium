use super::rows::Visible;
use super::{GUTTER, List, Presentation, TITLE_LEAST};
use crate::feature::Model;
use crate::fit::{columns, cut_end, one_line, span_columns, wrapped};
use crate::theme::toned;
use lithium_client::data::ThreadSummary;
use lithium_client::family::Activity;
use lithium_client::listing::{self, By, DRAFT, NEW_THREAD, NO_THREADS, Row, UNTITLED};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::palette::Tone;
use lithium_client::standing::ThreadStanding;
use lithium_client::thread_list::ThreadList;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;

/// How a thread's standing reads in a word, and the color that word is drawn in.
pub trait StandingWord {
    fn drawn(self, theme: &Theme) -> (&'static str, Color);
}

impl StandingWord for ThreadStanding {
    fn drawn(self, theme: &Theme) -> (&'static str, Color) {
        (self.word(), toned(theme, self.tone()))
    }
}

/// The longest word and a gap.
const STATE_COLUMNS: usize = 9;

/// A mark and a gap.
const MARK_COLUMNS: usize = 2;

const WORD_LEAST: usize = 48;

/// The most of a project's name a row keeps beside its title in a narrow list by status, where no row of the project's
/// own names it.
const PROJECT_MOST: usize = 10;

impl List {
    /// How the thread's row stands, with its reply `unseen` as the list takes it.
    pub(super) fn row_stands(
        &self,
        list: &ThreadList,
        activity: Activity,
        machine: Machine,
        thread: &ThreadSummary,
        unseen: bool,
    ) -> ThreadStanding {
        let deleting = self.removal.is_deleting(ThreadAt::new(machine, thread.id));
        ThreadStanding::listed(thread.state, unseen, &activity, list.activity_current(machine), deleting)
    }

    fn across(&self) -> usize {
        usize::from(self.room.width().saturating_sub(GUTTER + 1))
    }

    fn narrow(&self) -> bool {
        usize::from(self.room.width()).saturating_sub(2) < WORD_LEAST
    }

    /// A row's project as named at the row's right, with the gap before it, taken from the `room` its title has. A
    /// narrow list gives it up before it cuts a title short, but for one by status, where the project is named nowhere
    /// else: there its name is cut instead, and the title keeps the rest.
    fn project_beside(&self, app: &App, project: Option<&str>, title: &str, room: &mut usize) -> Option<String> {
        let (narrow, named) = (self.narrow(), one_line(app, project?));
        let (named, least) = match (narrow, self.listed_by()) {
            (true, By::Status) => (cut_end(app, &named, PROJECT_MOST), TITLE_LEAST),
            (true, By::Project) => (named, columns(app, title).max(TITLE_LEAST)),
            (false, _) => (named, TITLE_LEAST),
        };
        let project = format!("  {named}");
        let width = columns(app, &project);
        if *room < least + width {
            return None;
        }
        *room -= width;
        Some(project)
    }

    pub(super) fn draw_rows(&mut self, app: &App, model: &Model, presentation: Presentation) -> Option<usize> {
        let theme = app.theme();
        let (inside, across, narrow) = (self.inside(), self.across(), self.narrow());
        let heading = if self.column && presentation.keyboard() { theme.accent } else { theme.foreground };
        let (asks, between) = (theme.warning, theme.muted);
        let (list, family) = (self.copy.read(), self.family());
        let asking = self.asking_besides(None, &family);
        let mut down: Vec<_> =
            self.down.iter().filter(|(machine, _)| self.machines.read().permits_link(**machine)).collect();
        down.sort_unstable_by_key(|(machine, _)| **machine);
        let down = down.into_iter().map(|(machine, (down, tone))| match self.machines.paired_name(*machine) {
            Some(name) => format!("{} {down}", one_line(app, &name)).fg(toned(&theme, *tone)),
            None => (*down).to_owned().fg(toned(&theme, *tone)),
        });
        let asking = listing::asking_said(asking).map(|said| said.fg(asks));
        let mut status: Vec<Span<'static>> = Vec::new();
        for said in down.chain(asking) {
            if !status.is_empty() {
                status.push(" · ".fg(between));
            }
            status.push(said);
        }
        let title = cut_end(app, listing::SIDEBAR_HEADING, inside);
        let wide = span_columns(app, &status);
        if columns(app, &title) + 1 + wide > inside {
            status.clear();
        }
        self.status.set_text(status);
        self.title.fg(heading).set_text(title);
        let room = presentation.fits(self, app);
        self.body.clear();
        self.spinning.clear();
        let Visible { rows, open, marked: cursor } = self.visible(&list, &family, presentation.keyboard());
        let listing = self.rows.listing(&list, &family);
        let empty = match () {
            () if list.projects.is_empty() => Some(listing::empty_projects(model.machines_listed())),
            () if rows.is_empty() => Some(&[NO_THREADS][..]),
            () => None,
        };
        if let Some(empty) = empty {
            let lines = empty.iter().zip([theme.foreground, theme.muted]);
            let lines =
                lines.flat_map(|(said, color)| wrapped(app, said, inside).into_iter().map(move |line| (line, color)));
            for (line, color) in lines.take(room) {
                let line = Text::new(app, line).fg(color).padding_edge(Edge::Left, self.margin());
                self.body.add(&line.wrap(WrapMode::None));
            }
            return None;
        }
        let (rows, fixed) = rows.split_at(listing.footer(&rows, room));
        let gap = self.column && !fixed.is_empty() && room > fixed.len() + 2;
        let available = room - fixed.len() - usize::from(gap);
        let mut lines: Vec<Option<&Row>> = Vec::new();
        for row in rows {
            let heads = matches!(row, Row::Project(..) | Row::Status(_) | Row::Shelf { .. });
            if self.column && heads && !lines.is_empty() {
                lines.push(None);
            }
            lines.push(Some(row));
        }
        let kept = if presentation.keyboard() { cursor } else { open };
        let at = lines.iter().position(|line| line.is_some_and(|row| row.spot() == kept) && kept.is_some());
        let kept = kept.zip(at).map(|(kept, at)| {
            let from = match (at.checked_sub(1).and_then(|above| lines[above]), lines[at]) {
                (Some(Row::Project(..) | Row::Status(_)), Some(Row::Thread { .. } | Row::Draft { .. })) => at - 1,
                _ => at,
            };
            let end = match lines[at] {
                Some(Row::Shelf { open: true, count, .. }) => at + (count + 1).min(available),
                _ => at + 1,
            };
            (kept, from..end)
        });
        let first = self.window.show(lines.len(), available, kept).start;
        let from = first + usize::from(lines.get(first).is_some_and(Option::is_none));
        let shown = &lines[from..lines.len().min(from + available)];
        let mut spinning = Vec::new();
        let (drawn, mut shelf, mut marked) = (shown.len() + fixed.len(), None, None);
        for (at, line) in shown.iter().copied().chain(fixed.iter().map(Some)).enumerate() {
            let Some(row) = line else {
                self.body.add(&View::new(app).height(1).shrink(0.0));
                continue;
            };
            if shelf.is_none() && matches!(row, Row::Shelf { .. }) {
                self.body.add(&View::new(app).grow(1.0));
                shelf = Some(at);
            }
            let view = View::new(app).row().padding_edge(Edge::Right, 1).overflow(Overflow::Hidden);
            let spot = row.spot();
            if let Some(spot) = spot {
                self.window.row(&view, spot);
            }
            let chosen = spot.is_some() && spot == cursor;
            if chosen {
                marked = Some(at);
            }
            let is_open = spot.is_some() && spot == open;
            if chosen || is_open {
                view.bg(if chosen { theme.highlight_bg } else { theme.input_bg });
            }
            let mark = Text::new(app, if is_open { "▎" } else { " " }).fg(theme.accent).shrink(0.0);
            view.add(&mark.wrap(WrapMode::None));
            let mark = Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
            view.add(&mark);
            match row {
                Row::Draft { id, project } => {
                    let input = self.draft(*id).map_or_else(|| model.draft(), |draft| draft.input.clone());
                    let title = one_line(app, &input.text);
                    let title = if title.is_empty() { NEW_THREAD } else { &title };
                    let (state, width) = if narrow { ("✎", MARK_COLUMNS) } else { (DRAFT, STATE_COLUMNS) };
                    let mut room = across.saturating_sub(width);
                    let project = self.project_beside(app, *project, title, &mut room);
                    let title = cut_end(app, title, room);
                    view.add(&Text::new(app, state).width(width as u16).fg(theme.muted).wrap(WrapMode::None));
                    view.add(&Text::new(app, title).grow(1.0).wrap(WrapMode::None));
                    if let Some(project) = project {
                        view.add(&Text::new(app, project).fg(theme.muted).wrap(WrapMode::None));
                    }
                }
                Row::Status(status) => {
                    let title = cut_end(app, status.title(), across);
                    view.add(&Text::new(app, title).bold().grow(1.0).wrap(WrapMode::None));
                }
                Row::Project(group) => {
                    let says = listing::project_says(group, |at| model.removing(at));
                    let (says, tone) = match says {
                        Some((says, tone)) => (format!("  {says}"), tone),
                        None => (String::new(), Tone::Muted),
                    };
                    let on = Some(self.placed(group)).filter(|on| !on.is_empty());
                    let on = on.map(|on| format!("  {}", one_line(app, &on)));
                    let on = on.filter(|on| across >= TITLE_LEAST + columns(app, &says) + columns(app, on));
                    let on = on.unwrap_or_default();
                    let room = across.saturating_sub(columns(app, &says) + columns(app, &on));
                    let title = cut_end(app, &one_line(app, group.title()), room);
                    view.add(&Text::new(app, title).bold().grow(1.0).wrap(WrapMode::None));
                    view.add(&Text::new(app, on).fg(theme.muted).wrap(WrapMode::None));
                    view.add(&Text::new(app, says).fg(toned(&theme, tone)).wrap(WrapMode::None));
                }
                Row::Shelf { shelf, count, open } => {
                    let shelf = format!("{} {} {count}", if *open { "▾" } else { "▸" }, shelf.title());
                    let shelf = cut_end(app, &shelf, across);
                    view.add(&Text::new(app, shelf).fg(theme.muted).grow(1.0).wrap(WrapMode::None));
                }
                Row::Thread { machine, thread, project } => {
                    // Reading a reply reveals whatever still runs. The dot itself never joins the spinner.
                    let at = ThreadAt::new(*machine, thread.id);
                    let unseen = listing.unseen(at, thread);
                    let stands = if self.listed_by() == By::Project && narrow && unseen {
                        ThreadStanding::Done
                    } else {
                        let stands = self.row_stands(&list, family.activity(&list, at), *machine, thread, unseen);
                        // By status a row says the standing it is listed under, so that its word agrees with its
                        // heading.
                        match self.listed_by() {
                            By::Status => stands.marked(unseen),
                            By::Project => stands,
                        }
                    };
                    let (word, color) = stands.drawn(&theme);
                    let (state, state_columns) = match narrow {
                        true => (stands.mark(self.turn), MARK_COLUMNS),
                        false => (word, STATE_COLUMNS),
                    };
                    let mut room = across.saturating_sub(state_columns);
                    let title = one_line(app, &thread.title);
                    let project = self.project_beside(app, *project, &title, &mut room);
                    let title: Span<'static> = match title.as_str() {
                        "" => cut_end(app, UNTITLED, room).fg(theme.muted),
                        title => cut_end(app, title, room).into(),
                    };
                    let title = Text::new(app, vec![title]).grow(1.0).wrap(WrapMode::None);
                    if is_open {
                        title.bold();
                    }
                    let state = Text::new(app, state).fg(color).width(state_columns as u16).wrap(WrapMode::None);
                    if narrow && stands.turns() {
                        spinning.push((state.clone(), stands));
                    }
                    view.add(&state);
                    view.add(&title);
                    if let Some(project) = project {
                        view.add(&Text::new(app, project).fg(theme.muted).wrap(WrapMode::None));
                    }
                }
            }
            self.body.add(&view);
        }
        self.spinning = spinning;
        // The shelf and the rows after it are drawn at the foot of the room.
        marked.map(|at| if shelf.is_some_and(|shelf| at >= shelf) { room - (drawn - at) } else { at })
    }

    pub fn spin(&mut self, turn: usize) {
        self.turn = turn;
        for (mark, stands) in &self.spinning {
            mark.set_text(stands.mark(turn));
        }
    }
}
