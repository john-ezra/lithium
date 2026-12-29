use super::*;
use crate::fit::columns;

impl Settings {
    /// A search preview can name a machine without selecting or connecting it.
    pub(super) fn displayed_remote(&self) -> Option<Machine> {
        match (self.page, self.at) {
            (
                None,
                Some(Mark::Setting(Section::Remote, Act::Chose(Choice::On(machine, _) | Choice::Proxies(machine)))),
            ) => Some(machine),
            _ => self.remote(),
        }
    }

    fn focus_row(&mut self, lines: &mut Vec<Line>, held: &SettingsValues) {
        let waiting =
            self.stops.len() == 1 && self.open.is_none() && matches!(self.cursor, Some(Act::Chose(Choice::Remote(_))));
        let before = std::mem::take(&mut self.stops);
        self.stops = match self.open.and_then(|mark| settings::expand(lines, mark)) {
            Some(menu) => menu,
            None => {
                self.open = None;
                self.switching = None;
                Line::stops(lines)
            }
        };
        if !(waiting && self.stops.len() > 1)
            && let Some(current) = self.mark().and_then(|mark| settings::landing(&self.stops, mark))
        {
            self.put(current);
            return;
        }
        if self.in_archive() {
            let nearby = self.mark().and_then(|mark| settings::neighbor(&before, &self.stops, mark));
            self.cursor = None;
            if let Some(mark) = nearby.or_else(|| settings::first(&self.stops)) {
                self.put(mark);
            }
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
        // A setting found by a search opens at its value in force.
        let found = self.at.and_then(|found| settings::opens_at(found, lines)).map(Mark::Act);
        let found = found.filter(|mark| self.stops(*mark));
        let chosen = lines.iter().find_map(|line| match line {
            Line::Choice { mark, chosen: true, .. } if self.stops(*mark) => Some(*mark),
            _ => None,
        });
        // Start at the first action in the page. The machine picker stays one Up away.
        let first = self.stops.iter().find_map(|stop| {
            settings::first(std::slice::from_ref(stop))
                .filter(|mark| !matches!(mark, Mark::Act(Act::Chose(Choice::Remote(_)))) || self.remote.is_none())
        });
        if let Some(mark) = found.or(chosen).or(first).or_else(|| settings::first(&self.stops)) {
            self.put(mark);
        }
    }

    fn header(&self, app: &App, held: &SettingsValues, page: Section, inside: usize) {
        let fit = TerminalFit { app, inside };
        let detail = self.project_title(held);
        let title = match () {
            _ if let Some((choice, _)) = self.switching => match choice {
                Choice::Proxies(_) => "Proxies".to_owned(),
                Choice::Accounts(_) => "Launch options".to_owned(),
                Choice::Writer => "Writer".to_owned(),
                _ => Section::Connection.name().to_owned(),
            },
            _ if self.logins.showing() => "Private sign-in".into(),
            _ if let Some(editor) = &self.environment => environment::title(editor, app, held),
            _ if let Some(page) = self.adding.page() => page.title(),
            _ if let Some(homing) = self.homing.and_then(|of| projects::homing(&held.projects, of)) => {
                projects::homes_title(homing)
            }
            _ if page == Section::Library && self.page.is_some() => self.configuration.title(&fit),
            _ if let Some(detail) = detail => format!("{} / {detail}", page.name()),
            _ => page.name().to_owned(),
        };
        let scope = match (&self.remote, page.root(None)) {
            (Some((_, name)), _) => one_line(app, name),
            (_, Section::Remote) if let Some(on) = self.displayed_remote() => held
                .providers
                .iter()
                .find(|host| host.machine == on)
                .map_or_else(String::new, |host| one_line(app, &host.name)),
            (_, Section::Local) if page == Section::Local => held.local.clone().unwrap_or_default(),
            (_, Section::Local) => held.local.as_deref().unwrap_or("This machine").to_owned(),
            (_, Section::Group) if page != Section::Group => "Group".to_owned(),
            _ => String::new(),
        };
        let scope = if self.switchable() && self.open.is_none() {
            let on = matches!(self.cursor, Some(Act::Chose(Choice::Remote(_))));
            if on {
                self.scope.label.fg(app.theme().accent);
            }
            let prefix = if on { "› " } else { "" };
            format!("{prefix}{} ▾", cut_end(app, &scope, (inside / 2).saturating_sub(4)))
        } else {
            cut_end(app, &scope, inside / 2)
        };
        let gap = if scope.is_empty() { 0 } else { 2 + columns(app, &scope) };
        self.scope.set(scope, self.switchable() && self.open.is_none());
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
        let enter = match self.mark().filter(|_| !self.stops.is_empty()) {
            Some(_) if self.open.is_some() => Some(Hint::own("enter", "choose")),
            Some(mark) if settings::dropdown(&self.stops, mark).is_some() => Some(Hint::own("enter", "open")),
            Some(Mark::Act(act)) => Some(Hint::own("enter", act.does())),
            Some(Mark::Section(_) | Mark::Setting(..)) => Some(Hint::own("enter", "open")),
            None => None,
        };
        let escape = match self.page {
            Some(_) if self.open.is_some() => Hint::own("esc", "cancel"),
            Some(_) => Hint::own("esc", "back"),
            None if !self.navigation.input.value().is_empty() => Hint::own("esc", "clear"),
            None => Hint::own("esc", "close"),
        };
        let reading = self.page.is_some_and(Section::is_configuration) && self.configuration.reading();
        let movement = match () {
            () if reading => Hint::own("↑↓", "scroll"),
            () => Hint::own("↑↓", "move"),
        };
        let switcher = (self.switchable() && self.open.is_none()).then(|| Hint::own("m", "switch machine"));
        let hints = enter.into_iter().chain([escape, movement]).chain(switcher);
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
                vec![
                    Hint::control("enter", "confirm"),
                    Hint::control("esc", "cancel"),
                    Hint::control("ctrl+u", "clear"),
                ],
                width,
            ),
            None => self.named.row(app, hints.collect(), width),
        });
    }

    pub(super) fn draw(&mut self, app: &App, held: &SettingsValues, list: &List) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, Some(&self.scope.label), &self.keys);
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
            settings::search_on(&input.value(), &held.providers, |section| {
                self.page_lines(app, held, inside, section, true)
            })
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
                && (!self.page.is_some_and(Section::is_configuration) || self.positions.is_empty());
            let side = self.page.map(|page| Mark::Section(page.root(self.remote()))).or(self.at);
            self.navigation.draw(app, &nav, side, preview, clickable);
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
            _ if self.switching.is_some() => {
                vec![settings::switcher(self.target(), &held.providers, &TerminalFit { app, inside })]
            }
            _ if standalone => vec![],
            _ if let Some(editor) = &self.environment => environment::lines(editor, app, held, inside, self.cursor),
            _ if let Some(page) = self.adding.page() => adding::lines(page, app, inside),
            Some(section)
                if preview
                    && !section.read_before_opening()
                    && !matches!(section, Section::Local | Section::Remote | Section::Group) =>
            {
                wrapped(app, section.holds(), inside).into_iter().map(Line::Said).collect()
            }
            Some(Section::Archive) => list.archive(&TerminalFit { app, inside }),
            Some(section) => self.page_lines(app, held, inside, section, false),
            None => Vec::new(),
        };
        if preview {
            self.preview_stops = Line::stops(&lines);
        } else {
            self.refused =
                projects::refused(&held.projects).into_iter().map(|(row, why)| (Act::from(row), why)).collect();
            self.focus_row(&mut lines, held);
        }
        if let Some(section) = page {
            self.header(app, held, section, inside);
        } else {
            self.scope.set("", false);
            self.title.set_text("Search settings");
        }
        // The remote picker is the first keyboard stop and is pinned in the header when closed.
        let picker = self.displayed_remote().map(|machine| Mark::Act(Act::Chose(Choice::Remote(machine))));
        let in_header = picker
            .filter(|mark| lines.first().is_some_and(|line| line.holds(*mark) && matches!(line, Line::Select { .. })));
        if in_header.is_some() {
            lines.remove(0);
        }
        let warning = self
            .said
            .as_ref()
            .or_else(|| self.page.filter(|p| p.is_configuration()).and(self.configuration.error.as_ref()));
        let columns = Columns::measure(app, &lines, inside);
        let (notice, color) = if let Some(question) = asked {
            (question, theme.foreground)
        } else if let Some(why) = warning {
            (wrapped(app, why, inside), theme.warning)
        } else {
            (Vec::new(), theme.muted)
        };
        self.notice.fg(color).set_text(notice.join("\n")).visible(!notice.is_empty());
        self.footer(app, width, height.saturating_sub(1 + notice.len()));
        // An empty footer still occupies one terminal row.
        let room = height.saturating_sub(1 + self.named.rows().max(1) + notice.len() + usize::from(!notice.is_empty()));
        let marked = match self.mark() {
            Some(Mark::Setting(_, Act::Chose(Choice::On(_, section)))) if preview => {
                Some(Mark::Act(Act::Chose(Choice::Open(section))))
            }
            Some(found @ Mark::Setting(_, act)) if preview => {
                Some(Mark::Act(settings::opens_at(found, &lines).unwrap_or(act)))
            }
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
                    let item = Item { mark: Some(*mark), name, chosen: *chosen, source: None };
                    layout.push(app, &mut drawn, item, said);
                    if Some(*mark) == marked {
                        selected = Some((*mark, start..drawn.len()));
                    }
                    start = drawn.len();
                }
                Line::Status { name, .. } | Line::Select { name, .. } if self.in_archive() => {
                    let mark = line.stop().and_then(|stop| settings::first(&[stop]));
                    let room = layout.inside.saturating_sub(2);
                    let label = match line {
                        Line::Status { said, .. } => Some(said.as_str()),
                        _ => line.selected(),
                    };
                    let label = label.filter(|label| columns(app, label) + 18 <= room);
                    let width = room.saturating_sub(label.map_or(0, |label| columns(app, label) + 4));
                    let titles =
                        if columns(app, name) <= width { vec![name.clone()] } else { pre_wrapped(app, name, width) };
                    for (i, title) in titles.into_iter().enumerate() {
                        drawn.push(Row::Thread { mark, title, first: i == 0, label });
                    }
                    if let Some(mark) = mark {
                        if Some(mark) == marked {
                            selected = Some((mark, start..drawn.len()));
                        }
                        start = drawn.len();
                    }
                }
                Line::Status { name, said } => {
                    let item = Item { mark: None, name, chosen: false, source: None };
                    layout.push(app, &mut drawn, item, said);
                }
                Line::Select { name, source, .. } | Line::Switch { name, source, .. } => {
                    let mark = line.stop().and_then(|stop| settings::first(&[stop]));
                    let value = match line {
                        Line::Select { .. } => {
                            let label = line.selected().unwrap_or_default();
                            format!("{} ▾", cut_end(app, label, layout.value.saturating_sub(2)))
                        }
                        Line::Switch { on, .. } => {
                            if *on {
                                "On".into()
                            } else {
                                "Off".into()
                            }
                        }
                        _ => unreachable!(),
                    };
                    let source = source.as_deref().unwrap_or("");
                    let fits = columns(app, &value) + 3 + columns(app, source) <= layout.value;
                    let item = Item { mark, name, chosen: false, source: Some(if fits { source } else { "" }) };
                    layout.push(app, &mut drawn, item, &value);
                    if !source.is_empty() && !fits {
                        drawn.push(Row::Under(source));
                    }
                    if let Some(mark) = mark
                        && marked.is_some_and(|at| line.holds(at))
                    {
                        selected = Some((mark, start..drawn.len()));
                    }
                    start = drawn.len();
                }
                Line::Chart { columns, rows } => layout.chart(app, &mut drawn, columns, rows),
            }
        }
        // Read-only pages can have a Back row. It must not pin the window to the bottom.
        if self.logins.showing() || self.page.is_some_and(Section::is_configuration) && self.configuration.reading() {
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
                Row::Charted { cells, said, head } => {
                    let color = if *head { theme.muted } else { theme.foreground };
                    let left = layout.inside.saturating_sub(columns(app, cells));
                    row.add(&Text::new(app, cut_end(app, cells, layout.inside)).fg(color).wrap(WrapMode::None));
                    if !said.is_empty() {
                        row.add(&Text::new(app, cut_end(app, said, left)).fg(theme.muted).wrap(WrapMode::None));
                    }
                }
                Row::Thread { mark, title, first, label } => {
                    let on = mark.is_some() && *mark == marked && focused;
                    if on {
                        row.bg(theme.highlight_bg);
                    }
                    let arrow = if on && *first { "› " } else { "  " };
                    row.add(&Text::new(app, arrow).fg(theme.accent).shrink(0.0));
                    row.add(&Text::new(app, title.clone()).grow(1.0).wrap(WrapMode::None));
                    if *first && let Some(label) = label {
                        let arrow = if mark.is_none() { "▴" } else { "▾" };
                        row.add(&Text::new(app, format!("{label} {arrow}")).fg(theme.muted).wrap(WrapMode::None));
                    }
                    if let Some(mark) = mark {
                        self.window.row(&row, *mark);
                    }
                }
                Row::Value(item, value) => {
                    let on = item.mark.is_some() && item.mark == marked;
                    if on && focused {
                        row.bg(theme.highlight_bg);
                    }
                    layout.value(app, &row, item, value, on, focused);
                    if let Some(mark) = item.mark {
                        self.window.row(&row, mark);
                    }
                }
            }
            self.rows.add(&row);
        }
    }
}

enum Row<'a> {
    Gap,
    Heading(&'a str),
    Note(&'a str),
    Under(&'a str),
    /// A row of a chart: its cells, set in and aligned, with what is said after them, or its headings.
    Charted {
        cells: String,
        said: String,
        head: bool,
    },
    Thread {
        mark: Option<Mark>,
        title: String,
        first: bool,
        label: Option<&'a str>,
    },
    Value(Item<'a>, String),
}

struct Item<'a> {
    mark: Option<Mark>,
    name: &'a str,
    chosen: bool,
    /// Present for a control. An empty origin leaves its value on its own.
    source: Option<&'a str>,
}

struct Columns {
    inside: usize,
    indent: usize,
    name: usize,
    value: usize,
}

impl Columns {
    fn measure(app: &App, lines: &[Line], inside: usize) -> Self {
        let labels = lines.iter().filter_map(|line| match line {
            Line::Choice { name, said, .. } | Line::Status { name, said } if !said.is_empty() => {
                Some(columns(app, name))
            }
            Line::Select { name, .. } | Line::Switch { name, .. } => Some(columns(app, name)),
            _ => None,
        });
        let indent = if lines.iter().any(|line| matches!(line, Line::Choice { chosen: true, .. })) { 4 } else { 2 };
        let widest_control =
            lines.iter().filter_map(|line| Some(columns(app, line.selected()?) + 2)).max().unwrap_or_default();
        let room = inside.saturating_sub(indent + 3);
        let available = room.saturating_sub(widest_control).clamp(room / 2, room * 3 / 5);
        let name = labels.max().unwrap_or(0).min(available);
        let value = inside.saturating_sub(indent + name + 3);
        Self { inside, indent, name, value }
    }

    fn push<'a>(&self, app: &App, rows: &mut Vec<Row<'a>>, item: Item<'a>, said: &str) {
        if self.value == 0 || columns(app, said) <= self.value {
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
            "✓ "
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
            let source = item.source.unwrap_or("");
            let width = self.value.saturating_sub(columns(app, source));
            let value = Text::new(app, format!("   {value}")).width((width + 3) as u16);
            let color = if item.source.is_some() { theme.foreground } else { theme.muted };
            row.add(&value.fg(color).wrap(WrapMode::None));
            if !source.is_empty() {
                row.add(&Text::new(app, source).fg(theme.muted).wrap(WrapMode::None));
            }
        }
    }
}
