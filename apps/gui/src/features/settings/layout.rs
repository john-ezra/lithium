//! At desktop widths the sidebar and a page share one panel. At narrow widths only the side taking the keys shows.

use super::machine_page::{Prompt, Typed};
use super::{Act, Ask, Choice, Daemons, Line, Mark, Menus, Section, Settings, View, hosts, settings, switched};
use crate::dialog;
use crate::look::{
    self, CHOICE, EMPHASIS, HAIRLINE, HEAD, LINE, Look, MARGIN, READING, SMALL, SMALL_LINE, TEXT, UNIT, tabular,
};
use crate::parts::{self, Edge, Icon, Lit};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, Keystroke, ParentElement, Render, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use gpui_component::input::Input;

const NAMED: f32 = 0.5;

fn icon(section: Section) -> Icon {
    match section {
        Section::Local | Section::Connection => Icon::Machines,
        Section::Remote => Icon::Remote,
        Section::Group | Section::Environments => Icon::Group,
        Section::General | Section::Defaults => Icon::Interface,
        Section::Updates => Icon::Updates,
        Section::Keybindings => Icon::Keybindings,
        Section::Providers => Icon::Providers,
        Section::Accounts | Section::AllAccounts => Icon::Accounts,
        Section::Configuration | Section::Library => Icon::Library,
        Section::Threads => Icon::Threads,
        Section::ScheduledTasks => Icon::Schedules,
        Section::Projects => Icon::Folder,
        Section::SourceControl => Icon::Issue,
        Section::Archive => Icon::Archive,
    }
}

fn title(text: impl IntoElement) -> Div {
    div().min_w_0().truncate().font_weight(EMPHASIS).text_size(READING).child(text)
}

fn bar() -> Div {
    div().flex_none().h(HEAD + UNIT * 2.).px(MARGIN).flex().items_center().gap(UNIT * 2.)
}

/// A name and what is said of it, which takes no key: set in as the names of rows are, and as high as a row.
fn status(name: &str, said: &str, cx: &App) -> Div {
    let rest = Look::global(cx).tones.rest;
    div()
        .flex_none()
        .h(CHOICE)
        .pl(dialog::set_in())
        .pr(MARGIN)
        .flex()
        .items_center()
        .child(div().flex_none().max_w(relative(NAMED)).truncate().text_color(rest).child(name.to_owned()))
        .child(dialog::giving_way(dialog::beside(said.to_owned(), Lit::No, cx).pl(UNIT * 2.5)))
}

fn update_button(line: &Line) -> bool {
    matches!(line, Line::Choice { mark: Mark::Act(Act::Updates(_)), .. })
}

/// Adjacent update buttons share one row, both on screen and when scrolling to a setting.
pub(super) fn rows(lines: &[Line]) -> impl Iterator<Item = &[Line]> {
    lines.chunk_by(|left, right| update_button(left) && update_button(right))
}

impl Settings {
    fn close(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        parts::icon_button("close-settings", Icon::Remove, "Close settings", cx)
            .mr(-UNIT * 1.5)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Ask::Close)))
    }

    fn nav_row(&self, at: usize, line: Line, enabled: bool, cx: &mut Context<Self>) -> AnyElement {
        let (section, name) = match line {
            Line::Heading(text) => {
                return dialog::heading(text, cx)
                    .text_color(Look::global(cx).colors.muted)
                    .mt(UNIT * 3.)
                    .mb(UNIT)
                    .into_any_element();
            }
            Line::Choice { mark: Mark::Section(section), name, .. } => (section, name),
            _ => return div().into_any_element(),
        };
        let selected = self.section().root(self.remote) == section;
        let on = if self.page.is_none() && self.searching(cx) || !selected {
            Lit::No
        } else if self.page.is_none() {
            Lit::Marked
        } else {
            Lit::Chosen
        };
        let label = div().min_w_0().truncate().child(name);
        let local = if section == Section::Local {
            Daemons::global(cx).snapshot().machines_listed().and_then(|group| group.local_name)
        } else {
            None
        };
        let local = local.map(|name| {
            dialog::giving_way(dialog::beside(look::one_line(&name), on, cx).text_color(Look::global(cx).colors.muted))
                .ml_auto()
        });
        parts::row(on, cx)
            .id(("settings-section", at))
            .h(CHOICE + UNIT)
            .mx(UNIT * 2.)
            .flex_none()
            .child(parts::icon(icon(section), on.ink(cx)).flex_none())
            .child(label)
            .children(local)
            .when(enabled, |row| {
                row.cursor_pointer().on_click(cx.listener(move |settings, _, window, cx| {
                    settings.remote = None;
                    settings.from_accounts = false;
                    settings.search.update(cx, |field, cx| field.set_value("", window, cx));
                    settings.choose(Mark::Section(section), window, cx);
                }))
            })
            .into_any_element()
    }

    fn navigation(&self, wide: bool, cx: &mut Context<Self>) -> Div {
        let tones = Look::global(cx).tones;
        let head = bar().child(title("Settings").flex_1()).when(!wide, |head| head.child(self.close(cx)));
        let enabled = !self.editing(cx);
        let input = Input::new(&self.search).appearance(false).disabled(!enabled).px_0().text_size(TEXT);
        let search = dialog::line(Edge::Rest, cx)
            .id("settings-search")
            .flex_none()
            .mx(UNIT * 3.)
            .mb(UNIT * 2.)
            .gap(UNIT * 2.)
            .child(parts::small_icon(Icon::Search, Look::global(cx).colors.muted))
            .child(div().flex_1().min_w_0().child(input))
            .when(enabled && self.page.is_some(), |field| {
                field.on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|settings, _, window, cx| {
                        settings.sidebar(window, cx);
                    }),
                )
            });
        let rows = settings::sections()
            .into_iter()
            .enumerate()
            .map(|(at, line)| self.nav_row(at, line, enabled, cx))
            .collect::<Vec<_>>();
        let list = dialog::list("settings-sections", &self.sidebar).max_h_full().flex_1().children(rows);
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .when(wide, |nav| nav.w(px(216.)).flex_none().border_r(HAIRLINE).border_color(tones.line))
            .when(!wide && !self.searching(cx), |nav| nav.flex_1().min_w_0())
            .when(!wide && self.searching(cx), |nav| nav.flex_none())
            .child(head)
            .child(search)
            .when(wide || !self.searching(cx), |nav| nav.child(list))
    }

    fn heading(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let page = self.section();
        let name = if let Some(within) = &self.within {
            within.title().to_owned()
        } else if self.page.is_none() && self.searching(cx) {
            "Search results".to_owned()
        } else if self.logins.showing() {
            "Private sign-in".to_owned()
        } else if page == Section::Library {
            self.configuration.title()
        } else if page == Section::Projects
            && let Some(title) = self.projects.title(cx)
        {
            title
        } else {
            page.name().to_owned()
        };
        let back = self.page.is_some().then(|| {
            parts::icon_button("settings-back", Icon::Earlier, "Back", cx).ml(-UNIT * 1.5).on_click(cx.listener(
                |settings, _, window, cx| {
                    let escape = Keystroke::parse("escape").expect("escape is a key");
                    settings.key(&escape, window, cx);
                },
            ))
        });
        let mut head = bar().children(back);
        if let Some(remote) = self.remote {
            let picker = self.machine_picker(remote, !self.editing(cx), window, cx);
            head = head.child(picker);
            if page == Section::Remote && self.within.is_none() {
                let host = hosts(cx).into_iter().find(|host| host.machine == remote);
                let status = match host {
                    Some(host) if host.dormant => None,
                    Some(host) if host.up => Some("Connected"),
                    Some(_) => Some("No direct connection"),
                    None => None,
                };
                head = head.children(
                    status.map(|state| parts::aside(state, cx).text_color(Look::global(cx).colors.muted).truncate()),
                );
            } else {
                head = head.child(title(name));
            }
        } else {
            head = head.child(title(name));
        }
        head.child(div().flex_1())
            .when(!self.has_input(cx), |head| head.child(self.close(cx)))
            .border_b(HAIRLINE)
            .border_color(Look::global(cx).tones.line)
    }

    fn row(&self, at: usize, line: &Line, marked: Option<Mark>, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        match line {
            Line::Heading(text) => {
                let heading = dialog::heading(text.clone(), cx).text_color(Look::global(cx).colors.muted).mb(UNIT);
                if at == 0 { heading } else { dialog::ruled(heading, cx) }.into_any_element()
            }
            Line::Select { .. } | Line::Switch { .. } => self.control(at, line, marked, window, cx),
            Line::Status { .. } if self.section() == Section::Updates => self.control(at, line, marked, window, cx),
            Line::Status { name, said } => status(name, said, cx).into_any_element(),
            Line::Release { machine, versions, status, action } => {
                let on = dialog::lit(marked.is_some_and(|mark| line.holds(mark)));
                let title = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(UNIT * 3.)
                    .child(div().child(machine.clone()))
                    .when(!status.is_empty(), |title| title.child(dialog::beside(status.clone(), on, cx)));
                let details =
                    div().flex_1().min_w_0().line_height(LINE).child(title).when(!versions.is_empty(), |details| {
                        details.child(
                            dialog::beside(versions.clone(), on, cx).font_features(tabular()).line_height(SMALL_LINE),
                        )
                    });
                parts::row(if action.is_some() { on } else { Lit::Off }, cx)
                    .id(("setting", at))
                    .flex_none()
                    .h_auto()
                    .mx(MARGIN - parts::ROW_SIDE)
                    .py(UNIT)
                    .child(details)
                    .when_some(action.as_ref(), |row, (stop, label)| {
                        let mark = stop.at;
                        row.child(parts::button(on, cx).child(*label))
                            .cursor_pointer()
                            .on_click(cx.listener(move |settings, _, window, cx| settings.choose(mark, window, cx)))
                    })
                    .into_any_element()
            }
            Line::Said(text) if text.is_empty() => div().flex_none().h(UNIT * 2.).into_any_element(),
            Line::Said(text) => dialog::note(text.clone(), cx).into_any_element(),
            Line::Choice { mark, name, said, chosen } => {
                let mark = *mark;
                let on = dialog::lit(Some(mark) == marked);
                let valued = |in_force| dialog::valued(on, in_force, name.clone(), said.clone(), cx);
                let (name, under) = match (mark, &self.within) {
                    (Mark::Act(act @ (Act::Proxy(_) | Act::Account(_))), Some(page)) => {
                        page.row(act, name, said, on, window, cx)
                    }
                    (Mark::Section(section) | Mark::Setting(section, _), _) => {
                        let icon = parts::icon(icon(section), on.ink(cx)).mr(UNIT);
                        (dialog::led(Some(icon), on, name.clone(), said.clone(), cx), Vec::new())
                    }
                    (Mark::Act(Act::Chose(Choice::Provider(..))), _) => {
                        (switched(valued(false), *chosen, cx), Vec::new())
                    }
                    (
                        Mark::Act(Act::Chose(
                            Choice::Open(_)
                            | Choice::On(..)
                            | Choice::Writer
                            | Choice::Accounts(_)
                            | Choice::Remote(_)
                            | Choice::Proxies(_),
                        )),
                        _,
                    ) => {
                        let label = div().min_w_0().truncate().child(name.clone());
                        let detail = dialog::giving_way(
                            dialog::beside(said.clone(), on, cx).text_color(Look::global(cx).colors.muted),
                        )
                        .ml_auto();
                        let content = div()
                            .flex()
                            .items_center()
                            .gap(UNIT * 2.)
                            .child(label)
                            .child(detail)
                            .child(parts::small_icon(Icon::Folded, Look::global(cx).colors.muted).flex_none());
                        (content, Vec::new())
                    }
                    (Mark::Act(Act::Chose(Choice::ResetPreference(_))), _) => {
                        let label =
                            div().text_size(SMALL).text_color(Look::global(cx).colors.accent).child(name.clone());
                        (label, Vec::new())
                    }
                    _ => (valued(*chosen), Vec::new()),
                };
                dialog::row(("setting", at), on, name, None, cx)
                    .children(under)
                    .when(
                        matches!(mark, Mark::Act(Act::Chose(Choice::Open(_) | Choice::Remote(_) | Choice::Proxies(_)))),
                        |row| row.py(UNIT),
                    )
                    .on_click(cx.listener(move |settings, _, window, cx| {
                        settings.choose(mark, window, cx);
                    }))
                    .into_any_element()
            }
        }
    }

    fn update_buttons(&self, at: usize, lines: &[Line], marked: Option<Mark>, cx: &mut Context<Self>) -> Div {
        let mut row = div().flex_none().px(MARGIN).py(UNIT).flex().flex_wrap().items_center().gap(UNIT * 2.);
        for (index, line) in lines.iter().enumerate() {
            let Line::Choice { mark, name, said, .. } = line else { continue };
            let mark = *mark;
            let button = parts::button(marked == Some(mark), cx)
                .id(("update", at + index))
                .child(name.clone())
                .on_click(cx.listener(move |settings, _, window, cx| settings.choose(mark, window, cx)));
            row = row.child(button).when(!said.is_empty(), |row| row.child(parts::aside(said.clone(), cx)));
        }
        row
    }

    fn body(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let colors = Look::global(cx).colors;
        let preview = self.page.is_none() && !self.searching(cx);
        let section = self.section();
        let lines = if self.within.as_ref().is_some_and(|page| page.asks()) {
            Vec::new()
        } else if !preview {
            self.lines(cx)
        } else if section.apart().is_some() || section == Section::Updates {
            vec![Line::Choice {
                mark: Mark::Section(section),
                name: format!("Open {}", section.name()),
                said: section.holds().into(),
                chosen: false,
            }]
        } else {
            self.page_lines(section, cx)
        };
        let marked = match self.page {
            Some(Section::Archive) => self.mark_archive(&lines, cx),
            _ if preview || self.menu.is_some() => None,
            _ => self.marked(&lines),
        };
        let rows: Vec<AnyElement> = match lines.iter().all(|line| matches!(line, Line::Said(_))) {
            true => lines.iter().map(|line| said_alone(line, cx)).collect(),
            false => rows(&lines)
                .enumerate()
                .map(|(at, group)| {
                    if update_button(&group[0]) {
                        self.update_buttons(at, group, marked, cx).into_any_element()
                    } else {
                        self.row(at, &group[0], marked, window, cx)
                    }
                })
                .collect(),
        };
        // What a page asks, over its rows: the question, the field it is answered in, and what is asked for.
        let asked = |question: String, field: Div, about: Option<&'static str>| {
            let question = div().px(MARGIN).line_height(LINE).child(question);
            let about = about.map(|about| {
                dialog::beside(about, Lit::No, cx).text_color(colors.muted).px(MARGIN).line_height(SMALL_LINE)
            });
            div()
                .flex_none()
                .pt(UNIT)
                .pb(UNIT * 2.)
                .flex()
                .flex_col()
                .gap(UNIT * 2.)
                .child(question)
                .child(field)
                .children(about)
        };
        let prompt = self.within.as_ref().and_then(|page| page.prompt(cx));
        let prompt = prompt.map(|Prompt { question, typed, about }| {
            let field = match typed {
                Typed::Field(input) => dialog::typed(input, true, cx),
                Typed::Masked(mask) => dialog::typing(None, mask, cx),
            };
            asked(question, field, about)
        });
        let configuring = self.page.is_some_and(Section::is_configuration);
        let folder = self.configuration.field().filter(|_| configuring);
        let folder = folder.map(|input| div().flex_none().py(UNIT * 2.).child(dialog::typed(input, true, cx)));
        let body = match self.page {
            Some(Section::Projects) => self.projects.body(cx),
            _ => None,
        };
        let list = dialog::page("settings-rows", &self.scroll, window)
            .max_h_full()
            .flex_1()
            .children(body.is_none().then_some(rows).into_iter().flatten())
            .children(body);
        let error = self.configuration.error().filter(|_| configuring);
        let said = self.said.as_ref().or(error).map(|said| dialog::said(said.clone(), cx).text_color(colors.warning));
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .flex_1()
            .children(prompt)
            .child(list)
            .children(folder)
            .children(said)
    }
}

/// A line of a page that only says something: at the dialog's margin, where a page's rows would begin.
fn said_alone(line: &Line, cx: &App) -> AnyElement {
    match line {
        Line::Said(text) if !text.is_empty() => dialog::said(text.clone(), cx).into_any_element(),
        _ => div().into_any_element(),
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        let wide = size.width >= px(720.);
        let nav = (wide || self.page.is_none()).then(|| self.navigation(wide, cx));
        let show = wide || self.page.is_some();
        let header = show.then(|| self.heading(window, cx));
        let content = if show || self.searching(cx) {
            let body = self.body(window, cx);
            Some(div().min_w_0().min_h_0().flex_1().flex().flex_col().children(header).child(body))
        } else {
            None
        };
        div()
            .w(px(840.))
            .max_w_full()
            .h((size.height * 0.7).min(px(576.)))
            .min_h_0()
            .self_start()
            .flex()
            .when(!wide, |dialog| dialog.flex_col())
            .track_focus(&self.focus)
            .text_size(TEXT)
            .children(nav)
            .children(content)
    }
}
