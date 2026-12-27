use super::*;
use crate::confirm;
use crate::fit::{columns, wrapped_within};
use controls::Control;

impl Settings {
    pub(super) fn control(&self, act: Act) -> Option<&Control> {
        self.controls.iter().find(|control| control.first == act)
    }

    fn active_control(&self) -> Option<&Control> {
        self.editing.or(self.cursor).and_then(|act| self.control(act))
    }

    fn focus_row(&mut self, lines: &[Line], held: &SettingsValues) {
        self.stops = Line::stops(lines);
        if self.mark().is_some_and(|mark| self.stops(mark)) {
            return;
        }
        // A preferred checkout change keeps focus on that project.
        if let Some(Act::Home(was)) = self.cursor {
            let project = held.projects.iter().find(|p| p.homes.iter().any(|offered| offered.at == was));
            if let Some(now) = project.and_then(ProjectHeld::chosen_by) {
                self.cursor = Some(Act::Home(now));
                return;
            }
        }
        let found = self.at.and_then(|mark| match mark {
            Mark::Setting(_, act) if self.stops(Mark::Act(act)) => Some(Mark::Act(act)),
            _ => None,
        });
        let chosen = lines.iter().find_map(|line| match line {
            Line::Buttons { buttons, .. } => buttons.first().map(|(mark, _)| *mark),
            Line::Choice {
                mark:
                    mark @ Mark::Act(
                        Act::Chose(Choice::Provider(..))
                        | Act::Manage(Manage::Check(Some(_)) | Manage::Install(Some(_)))
                        | Act::Configure(ConfigAction::Group(_)),
                    ),
                ..
            } => Some(*mark),
            Line::Choice { mark, chosen: true, .. } => Some(*mark),
            _ => None,
        });
        if let Some(mark) = found.or(chosen).or_else(|| settings::first(&self.stops)) {
            self.put(mark);
        }
    }

    fn header(&self, app: &App, held: &SettingsValues, page: Section, inside: usize) {
        let fit = TerminalFit { app, inside };
        let detail = match page {
            Section::Updates if self.page.is_some() => self.updates.detail_title().map(|name| one_line(app, &name)),
            _ => self.visible_detail(held).and_then(|item| item.title(held)),
        };
        let title = match () {
            _ if self.logins.showing() => "Private sign-in".into(),
            _ if let Some(editor) = &self.environment => environment::title(editor, app, held),
            _ if let Some(page) = self.adding.page() => page.title(),
            _ if let Some(homing) = self.homing.and_then(|of| projects::homing(&held.projects, of)) => {
                projects::homes_title(homing)
            }
            _ if page == Section::Configuration && self.page.is_some() => self.configuration.title(&fit),
            _ if let Some(control) = self.editing.and_then(|act| self.control(act)) => {
                format!("{} / {}", page.name(), control.name)
            }
            _ if let Some(detail) = detail => format!("{} / {detail}", page.name()),
            _ => page.name().to_owned(),
        };
        let scope = match page {
            Section::General if self.group_defaults => "Group defaults",
            Section::General => held.local.as_deref().unwrap_or("This machine"),
            _ if page.of_the_machine() && held.on == Machine::HERE => held.local.as_deref().unwrap_or("This machine"),
            _ if page.of_the_machine() => held.machine.as_deref().unwrap_or("This machine"),
            _ => "",
        };
        let scope = cut_end(app, scope, inside / 2);
        let gap = if scope.is_empty() { 0 } else { 2 + columns(app, &scope) };
        self.scope.set_text(scope);
        self.title.set_text(cut_end(app, &title, inside.saturating_sub(gap)));
    }

    fn question(&self, app: &App, list: &List, inside: usize) -> Option<Vec<String>> {
        let fit = TerminalFit { app, inside };
        match self.asking.as_ref()?.act {
            Act::Remove(project) if list.has_listed(project.machine) => list.removal_asked(app, project, inside),
            Act::Configure(action) => self.configuration.question(action, &fit).map(|asked| {
                let mut rows = wrapped(app, &asked.question, inside);
                rows.extend(wrapped(app, &asked.says, inside));
                rows
            }),
            Act::MakeHome { of, to } => list.home_asked(app, of, to, inside),
            _ => None,
        }
    }

    fn footer(&self, app: &App, width: usize, height: usize) {
        let values = settings::values(&self.stops, self.mark()).is_some();
        let enter = match self.mark().filter(|_| !self.stops.is_empty() && !values) {
            Some(Mark::Act(act)) => {
                let does = if self.editing.is_some() {
                    act.does()
                } else {
                    self.control(act).map_or_else(|| act.does(), Control::verb)
                };
                Some(Hint::own("enter", does))
            }
            Some(Mark::Section(_) | Mark::Setting(..)) => Some(Hint::own("enter", "open")),
            None => None,
        };
        let escape = match self.page {
            Some(_) => Hint::own("esc", "back"),
            None if !self.navigation.input.value().is_empty() => Hint::own("esc", "clear"),
            None => Hint::own("esc", "close"),
        };
        let reading = self.page == Some(Section::Configuration) && self.configuration.reading();
        let movement = match () {
            () if reading => Hint::own("↑↓", "scroll"),
            () => Hint::own(settings::arrows(&self.stops, self.mark()), "move"),
        };
        let choose = values.then(|| Hint::own("←→", "choose"));
        let hints = enter.into_iter().chain(choose).chain([escape, movement]);
        let footer = if self.page.is_none() && !navigation::wide(app) { self.navigation.footer() } else { &self.keys };
        footer.set_text(match &self.asking {
            Some(asking) => asking.choice.draw(app, &self.named, width, height),
            None if let Some(hints) = self.logins.hints() => self.named.row(app, hints, width),
            None if let Some(editor) = &self.environment => {
                self.named.row(app, environment::hints(editor, self.cursor), width)
            }
            None if let Some(page) = self.adding.page() => {
                self.named.row(app, page.hints(adding::add_of(self.cursor)), width)
            }
            None if self.configuration.input.is_some() => self.named.row(
                app,
                vec![Hint::own("enter", "confirm"), Hint::own("esc", "cancel"), Hint::own("ctrl+u", "clear")],
                width,
            ),
            None => self.named.row(app, hints.collect(), width),
        });
    }

    pub(super) fn draw(&mut self, app: &App, held: &SettingsValues, list: &List) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, Some(&self.scope), &self.keys);
        let (width, height) = self.room.size();
        let (width, height) = (usize::from(width), usize::from(height));
        let inside = width.saturating_sub(2);
        let preview = self.page.is_none();
        let wide = navigation::wide(app);
        let input = &self.navigation.input;
        if !preview && input.is_focused() {
            app.blur();
        }
        let nav = if preview {
            settings::search(&input.value(), |section| self.page_lines(app, held, inside, section, true))
        } else {
            settings::sections()
        };
        if preview {
            self.stops = Line::stops(&nav);
            if self.at.is_none_or(|at| !self.stops(at)) {
                self.at = settings::first(&self.stops);
            }
        }
        let at = self.page.map(Mark::Section).or(self.at);
        self.view.visible(wide || !preview);
        if wide || preview {
            let clickable = !self.logins.showing()
                && self.asking.is_none()
                && self.environment.is_none()
                && self.adding.page().is_none()
                && self.configuration.input.is_none()
                && (self.page != Some(Section::Configuration) || self.positions.is_empty());
            self.navigation.draw(app, &nav, at, preview, clickable);
            if preview && !input.is_focused() {
                input.focus();
            }
        } else {
            self.navigation.view.visible(false);
        }
        if preview && !wide {
            self.footer(app, width, height);
            return;
        }

        self.follow_detail(held);
        if self.homing.and_then(|of| projects::homing(&held.projects, of)).is_none() {
            self.homing = None;
        }
        let page = match at {
            Some(Mark::Section(section) | Mark::Setting(section, _)) => Some(section),
            _ => None,
        };
        if let Some(Act::Manage(Manage::Install(only))) = self.asking.as_ref().map(|a| a.act)
            && let Some(review) = self.updates.install_asked(only)
        {
            self.footer(app, width, height.saturating_sub(2));
            let room = height.saturating_sub(1 + self.named.rows());
            self.draw_review(&TerminalFit { app, inside }, review, room);
            return;
        }
        let asked = self.question(app, list, inside);
        if asked.is_none() {
            self.asking = None;
        }
        let standalone = self.asking.as_ref().is_some_and(|a| a.act == Act::Configure(configuration::STOP_SHARING));
        let mut lines = match page {
            _ if standalone => vec![],
            _ if let Some(editor) = &self.environment => environment::lines(editor, app, held, inside, self.cursor),
            _ if let Some(page) = self.adding.page() => adding::lines(page, app, inside),
            Some(section) if preview && !section.read_before_opening() => {
                wrapped(app, section.holds(), inside).into_iter().map(Line::Said).collect()
            }
            Some(section) => self.page_lines(app, held, inside, section, false),
            None => Vec::new(),
        };
        self.controls.clear();
        if matches!(page, Some(Section::General | Section::Threads)) {
            let expanded = lines;
            (lines, self.controls) = controls::compact(&expanded, self.editing);
            if self.editing.is_some() && lines.is_empty() {
                self.editing = None;
                (lines, self.controls) = controls::compact(&expanded, None);
            }
        }
        if !preview {
            self.refused =
                projects::refused(&held.projects).into_iter().map(|(row, why)| (Act::from(row), why)).collect();
            self.focus_row(&lines, held);
        }
        if let Some(section) = page {
            self.header(app, held, section, inside);
        } else {
            self.scope.set_text("");
            self.title.set_text("Search settings");
        }
        let warning = self
            .said
            .as_ref()
            .or_else(|| self.page.filter(|p| *p == Section::Configuration).and(self.configuration.error.as_ref()));
        let columns = Columns::measure(app, &lines, inside, &self.controls, self.editing.is_some());
        let (notice, color) = if let Some(question) = asked {
            (question, theme.foreground)
        } else if let Some(why) = warning {
            (wrapped(app, why, inside), theme.warning)
        } else if let Some(control) = self.active_control() {
            let mut help = Vec::new();
            if let Some(source) = &control.source
                && columns.source == 0
            {
                help.push(cut_end(app, source, inside));
            }
            if !control.help.is_empty() {
                help.extend(wrapped_within(app, &control.help, inside, 2));
            }
            (help, theme.muted)
        } else {
            (Vec::new(), theme.muted)
        };
        self.notice.fg(color).set_text(notice.join("\n")).visible(!notice.is_empty());
        self.footer(app, width, height.saturating_sub(1 + notice.len()));
        let room = height.saturating_sub(1 + self.named.rows() + notice.len() + usize::from(!notice.is_empty()));
        let marked = match self.mark() {
            Some(Mark::Setting(_, act)) if preview => Some(Mark::Act(act)),
            Some(mark @ Mark::Act(_)) if !preview => Some(mark),
            _ => None,
        };
        self.draw_rows(app, &lines, room, columns, marked, !preview);
    }

    fn draw_rows(&self, app: &App, lines: &[Line], room: usize, layout: Columns, marked: Option<Mark>, focused: bool) {
        let theme = app.theme();
        let mut drawn = Vec::new();
        let mut selected = None;
        let mut start = 0;
        for line in lines {
            match line {
                Line::Heading(title) => {
                    if !drawn.is_empty() {
                        drawn.push(Row::Gap);
                    }
                    drawn.push(Row::Heading(title));
                }
                Line::Said(text) => drawn.push(Row::Note(text)),
                Line::Choice { mark, name, said, chosen } => {
                    let source = match mark {
                        Mark::Act(act) if layout.source > 0 => self.control(*act).and_then(|c| c.source.as_deref()),
                        _ => None,
                    };
                    let item = Item { mark: Some(*mark), name, chosen: *chosen, source };
                    layout.push(app, &mut drawn, item, said);
                    if Some(*mark) == marked {
                        selected = Some((*mark, start..drawn.len()));
                    }
                    start = drawn.len();
                }
                Line::Status { name, said } => {
                    let item = Item { mark: None, name, chosen: false, source: None };
                    layout.push(app, &mut drawn, item, said);
                }
                Line::Buttons { buttons, said } => {
                    let wide = layout.indent + confirm::row_wide(app, buttons.iter().map(|(_, label)| label.as_str()));
                    let beside = wide + BESIDE + columns(app, said) <= layout.inside;
                    drawn.push(Row::Buttons(buttons, if beside { said } else { "" }));
                    if let Some((mark, _)) = buttons.iter().find(|(mark, _)| Some(*mark) == marked) {
                        selected = Some((*mark, start..drawn.len()));
                    }
                    if !beside {
                        drawn.push(Row::Under(said));
                    }
                    start = drawn.len();
                }
                Line::Values { name, values, chosen } => {
                    // A clear row keeps the fills of two rows of buttons apart.
                    if matches!(drawn.last(), Some(Row::Values { .. })) {
                        drawn.push(Row::Gap);
                        start = drawn.len();
                    }
                    let on = values.iter().find(|(mark, _)| Some(*mark) == marked).map(|(mark, _)| *mark);
                    drawn.push(Row::Values { name, values, chosen: *chosen, on: on.is_some() });
                    if let Some(mark) = on {
                        selected = Some((mark, start..drawn.len()));
                    }
                    start = drawn.len();
                }
                Line::Chart { columns, rows } => layout.chart(app, &mut drawn, columns, rows),
                Line::Setting { .. } => unreachable!(),
            }
        }
        // Read-only pages can have a Back row. It must not pin the window to the bottom.
        if self.logins.showing() || self.page == Some(Section::Configuration) && self.configuration.reading() {
            selected = None;
        }
        let shown = self.window.show(drawn.len(), room, selected);
        self.rows.clear();
        for line in &drawn[shown] {
            let row = View::new(app).row().padding_x(1).height(1);
            match line {
                Row::Gap => {}
                Row::Heading(title) => {
                    row.add(&Text::new(app, cut_end(app, title, layout.inside)).fg(theme.muted).bold());
                }
                Row::Note(text) => {
                    row.add(&Text::new(app, cut_end(app, text, layout.inside)).fg(theme.muted).wrap(WrapMode::None));
                }
                Row::Under(text) => {
                    let room = layout.inside.saturating_sub(layout.indent);
                    row.add(&Text::new(app, " ".repeat(layout.indent)));
                    row.add(&Text::new(app, cut_end(app, text, room)).fg(theme.muted).wrap(WrapMode::None));
                }
                Row::Buttons(buttons, said) => {
                    // The mark is on the row, as on any row, and the fill is the button Enter takes there.
                    let fills = confirm::Fills::of(&theme);
                    let on = focused && buttons.iter().any(|(mark, _)| Some(*mark) == marked);
                    if on {
                        row.bg(theme.highlight_bg);
                    }
                    let arrow = if on { "›" } else { "" };
                    row.add(&Text::new(app, arrow).width(layout.indent as u16).fg(theme.accent).shrink(0.0));
                    for (at, (mark, label)) in buttons.iter().enumerate() {
                        let fill = if on && Some(*mark) == marked { fills.marked } else { fills.other };
                        let button = confirm::button(app, label, fill);
                        if at > 0 {
                            row.add(&Text::new(app, " ".repeat(confirm::GAP)).shrink(0.0));
                        }
                        row.add(&button);
                        if focused || matches!(self.at, Some(Mark::Section(_))) {
                            self.window.row(&button, *mark);
                        }
                    }
                    if !said.is_empty() {
                        let said = format!("{}{said}", " ".repeat(BESIDE));
                        row.add(&Text::new(app, said).fg(theme.muted).wrap(WrapMode::None));
                    }
                }
                Row::Values { name, values, chosen, on } => {
                    // The mark is on the row, as on any row, and the fill is the value in force.
                    let fills = confirm::Fills::of(&theme);
                    let on = *on && focused;
                    if on {
                        row.bg(theme.highlight_bg);
                    }
                    let arrow = if on { "›" } else { "" };
                    row.add(&Text::new(app, arrow).width(layout.indent as u16).fg(theme.accent).shrink(0.0));
                    if !name.is_empty() {
                        let wide = layout.name + BESIDE;
                        row.add(&Text::new(app, cut_end(app, name, layout.name)).width(wide as u16).shrink(0.0));
                    }
                    for (at, (mark, label)) in values.iter().enumerate() {
                        let fill = if *chosen == Some(at) { fills.marked } else { fills.other };
                        let button = confirm::button(app, label, fill);
                        if at > 0 {
                            row.add(&Text::new(app, " ".repeat(confirm::GAP)).shrink(0.0));
                        }
                        row.add(&button);
                        if focused || matches!(self.at, Some(Mark::Section(_))) {
                            self.window.row(&button, *mark);
                        }
                    }
                }
                Row::Charted { cells, said, head } => {
                    let color = if *head { theme.muted } else { theme.foreground };
                    let left = layout.inside.saturating_sub(columns(app, cells));
                    row.add(&Text::new(app, cut_end(app, cells, layout.inside)).fg(color).wrap(WrapMode::None));
                    if !said.is_empty() {
                        row.add(&Text::new(app, cut_end(app, said, left)).fg(theme.muted).wrap(WrapMode::None));
                    }
                }
                Row::Value(item, value) => {
                    let on = item.mark.is_some() && item.mark == marked;
                    if on && focused {
                        row.bg(theme.highlight_bg);
                    }
                    layout.value(app, &row, item, value, on, focused);
                    if let Some(mark) = item.mark
                        && (focused || matches!(self.at, Some(Mark::Section(_))))
                    {
                        self.window.row(&row, mark);
                    }
                }
            }
            self.rows.add(&row);
        }
    }
}

/// Between what a row holds and what is said beside it.
const BESIDE: usize = 3;

enum Row<'a> {
    Gap,
    Heading(&'a str),
    Note(&'a str),
    /// What a row of buttons says where it has no room beside them, under them and set in as they are.
    Under(&'a str),
    /// Buttons side by side, set in as the names of the rows around them are, and what is said beside them.
    Buttons(&'a [(Mark, String)], &'a str),
    /// The values of a setting side by side after what the row is named, the one in force filled, and whether the
    /// mark is at the row.
    Values {
        name: &'a str,
        values: &'a [(Mark, String)],
        chosen: Option<usize>,
        on: bool,
    },
    /// A row of a chart: its cells, set in and aligned, with what is said after them, or its headings.
    Charted {
        cells: String,
        said: String,
        head: bool,
    },
    Value(Item<'a>, String),
}

struct Item<'a> {
    mark: Option<Mark>,
    name: &'a str,
    chosen: bool,
    source: Option<&'a str>,
}

struct Columns {
    inside: usize,
    indent: usize,
    name: usize,
    value: usize,
    source: usize,
    compact: bool,
}

impl Columns {
    fn measure(app: &App, lines: &[Line], inside: usize, controls: &[Control], editing: bool) -> Self {
        let compact = !controls.is_empty() && !editing;
        let labels = lines.iter().filter_map(|line| match line {
            Line::Choice { name, said, .. } | Line::Status { name, said } if !said.is_empty() => {
                Some(columns(app, name))
            }
            Line::Values { name, .. } if !name.is_empty() => Some(columns(app, name)),
            _ => None,
        });
        let indent = if lines.iter().any(|line| matches!(line, Line::Choice { chosen: true, .. })) { 4 } else { 2 };
        let name = labels.max().unwrap_or(0).min(inside.saturating_sub(indent) * 3 / 5);
        let beside = inside.saturating_sub(indent + name + 3);
        let source = controls.iter().filter_map(|c| c.source.as_ref()).map(|s| columns(app, s)).max().unwrap_or(0);
        let source = if compact && beside >= 24 + source { source } else { 0 };
        let value = if source > 0 { beside - source - 3 } else { beside };
        Self { inside, indent, name, value, source, compact }
    }

    fn push<'a>(&self, app: &App, rows: &mut Vec<Row<'a>>, item: Item<'a>, said: &str) {
        if self.compact || self.value == 0 || columns(app, said) <= self.value {
            rows.push(Row::Value(item, cut_end(app, said, self.value)));
            return;
        }
        let mut parts = pre_wrapped(app, said, self.value).into_iter();
        let mark = item.mark;
        rows.push(Row::Value(item, parts.next().unwrap_or_default()));
        for part in parts {
            let rest = Item { mark, name: "", chosen: false, source: None };
            rows.push(Row::Value(rest, part));
        }
    }

    /// The chart under the names of the rows around it: its cells under their headings, with what a row says after
    /// them beside them where there is room, and else under them. Where the columns do not fit beside each other,
    /// each row's cells come under its name, every one after its heading.
    fn chart(&self, app: &App, drawn: &mut Vec<Row<'_>>, heads: &[String], rows: &[ChartRow]) {
        const GAP: usize = 3;
        let room = self.inside.saturating_sub(self.indent);
        let width = |at: usize| {
            let cells = rows.iter().filter_map(|row| row.cells.get(at)).chain(heads.get(at));
            cells.map(|cell| columns(app, cell)).max().unwrap_or(0)
        };
        let widths: Vec<usize> = (0..heads.len()).map(width).collect();
        let indent = |by: usize| " ".repeat(self.indent + by);
        if widths.iter().sum::<usize>() + GAP * widths.len().saturating_sub(1) > room {
            for row in rows {
                let Some((name, cells)) = row.cells.split_first() else { continue };
                drawn.push(Row::Charted { cells: format!("{}{name}", indent(0)), said: String::new(), head: false });
                let headed = cells.iter().zip(&heads[1..]).filter(|(cell, _)| *cell != "-");
                let headed = headed.map(|(cell, head)| format!("{head} {cell}"));
                let said = headed.chain((!row.said.is_empty()).then(|| row.said.clone())).collect::<Vec<_>>();
                let parts = wrapped(app, &said.join(" · "), room.saturating_sub(2));
                drawn.extend(parts.into_iter().map(|said| Row::Charted { cells: indent(2), said, head: false }));
            }
            return;
        }
        let gap = " ".repeat(GAP);
        let aligned = |cells: &[String]| {
            let padded = cells
                .iter()
                .zip(&widths)
                .map(|(cell, width)| format!("{cell}{}", " ".repeat(width.saturating_sub(columns(app, cell)))));
            padded.collect::<Vec<_>>().join(&gap)
        };
        let heads = format!("{}{}", indent(0), aligned(heads).trim_end());
        drawn.push(Row::Charted { cells: heads, said: String::new(), head: true });
        for row in rows {
            let cells = aligned(&row.cells);
            let beside = columns(app, &cells) + GAP + columns(app, &row.said) <= room;
            let said = |by: String| format!("{by}{}", row.said);
            let (beside, under) = match () {
                () if row.said.is_empty() => (String::new(), None),
                () if beside => (said(gap.clone()), None),
                () => (String::new(), Some(said(indent(widths[0] + GAP)))),
            };
            drawn.push(Row::Charted { cells: format!("{}{cells}", indent(0)), said: beside, head: false });
            drawn.extend(under.map(|said| Row::Charted { cells: String::new(), said, head: false }));
        }
    }

    fn value(&self, app: &App, row: &View, item: &Item, value: &str, on: bool, focused: bool) {
        let theme = app.theme();
        let arrow = if on && focused && !item.name.is_empty() { "› " } else { "  " };
        let dot = if item.chosen {
            "● "
        } else if self.indent == 4 {
            "  "
        } else {
            ""
        };
        row.add(&Text::new(app, format!("{arrow}{dot}")).fg(theme.accent).shrink(0.0));
        let width = if value.is_empty() { self.inside.saturating_sub(self.indent) } else { self.name };
        let name = Text::new(app, cut_end(app, item.name, width)).width(width as u16).wrap(WrapMode::None);
        if on && !focused {
            name.fg(theme.accent).bold();
        } else if item.mark.is_none() {
            name.fg(theme.muted);
        }
        row.add(&name);
        if !value.is_empty() {
            let color = if self.compact { theme.foreground } else { theme.muted };
            row.add(
                &Text::new(app, format!("   {value}")).width((self.value + 3) as u16).fg(color).wrap(WrapMode::None),
            );
            if let Some(source) = item.source {
                row.add(&Text::new(app, format!("   {source}")).fg(theme.muted).wrap(WrapMode::None));
            }
        }
    }
}
