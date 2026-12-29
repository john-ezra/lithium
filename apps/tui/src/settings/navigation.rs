use super::{Line, Mark, Section, settings};
use crate::sidebar::{Entry, Sidebar};
use opentui::prelude::{App, Widget};

impl Sidebar<Mark> {
    pub fn editor(&self, app: &App, section: Section, clickable: bool) {
        if crate::sidebar::wide(app) {
            self.draw(app, &settings::sections(), Some(Mark::Section(section)), false, clickable);
        } else {
            self.view.visible(false);
        }
    }

    pub fn draw(&self, app: &App, lines: &[Line], at: Option<Mark>, focused: bool, clickable: bool) {
        let searching = focused && !self.input.value().trim().is_empty();
        let entries: Vec<_> = lines
            .iter()
            .map(|line| match line {
                Line::Heading(name) => Entry::Heading(name),
                Line::Choice { name, mark, said, .. } => {
                    let path = match mark {
                        Mark::Section(section) if crate::sidebar::wide(app) => settings::GROUPS
                            .iter()
                            .find(|(_, pages)| pages.contains(section))
                            .map_or("", |(group, _)| *group),
                        _ => said,
                    };
                    Entry::Choice { name, mark: *mark, detail: searching.then_some(path) }
                }
                Line::Said(text) => Entry::Note(text),
                Line::Switch { .. } | Line::Status { .. } | Line::Select { .. } | Line::Release { .. } => {
                    unreachable!()
                }
            })
            .collect();
        self.show(app, &entries, at, focused, clickable);
    }
}
