//! The screen marks each part of it an event changed, and draws what is marked once, however many changes were made: as
//! the event ends, or with the next frame for what can come many times a frame.

use lithium_client::panes::Companion;
use opentui::prelude::*;
use std::mem;
use std::rc::Rc;

/// The parts of the screen drawn on their own.
#[derive(Default)]
pub struct Marked {
    /// The threads, as a column beside the page or over it.
    pub list: bool,
    pub panes: Panes,
    /// The dialog over the page, and the threads when they show beneath it.
    pub over: bool,
    /// What surrounds the page's conversation, its bar, its box and its keys, and the terminals, which say what it runs.
    pub page: bool,
}

#[derive(Default)]
pub enum Panes {
    #[default]
    None,
    /// Only these, drawn where they are.
    Some(Vec<Companion>),
    /// Every pane shown, given its room again first.
    All,
}

pub struct Marks {
    marked: Marked,
    due: bool,
    due_by_frame: bool,
    flush: Rc<dyn Fn(&App)>,
}

impl Marks {
    /// `flush` takes what is marked and draws it, and is the only drawing there is.
    pub fn new(flush: impl Fn(&App) + 'static) -> Self {
        Self { marked: Marked::default(), due: false, due_by_frame: false, flush: Rc::new(flush) }
    }

    pub fn list(&mut self, app: &App) {
        self.marked.list = true;
        self.due(app);
    }

    pub fn pane(&mut self, app: &App, companion: Companion) {
        match &mut self.marked.panes {
            Panes::All => {}
            Panes::Some(marked) if marked.contains(&companion) => {}
            Panes::Some(marked) => marked.push(companion),
            none @ Panes::None => *none = Panes::Some(vec![companion]),
        }
        self.due(app);
    }

    pub fn panes(&mut self, app: &App) {
        self.marked.panes = Panes::All;
        self.due(app);
    }

    pub fn over(&mut self, app: &App) {
        self.marked.over = true;
        self.due(app);
    }

    pub fn page(&mut self, app: &App) {
        self.marked.page = true;
        self.due(app);
    }

    /// A flush with nothing marked yet, in which each view draws again what moved of what it draws from.
    pub fn refresh(&mut self, app: &App) {
        self.due(app);
    }

    /// As [`Marks::refresh`], but with the next frame, for what the daemons say, which comes many times a frame while
    /// an agent writes.
    pub fn refresh_by_frame(&mut self, app: &App) {
        self.by_frame(app);
    }

    pub fn all(&mut self, app: &App) {
        self.mark_all();
        self.due(app);
    }

    /// As [`Marks::all`], but drawn with the next frame rather than as the event ends, for what comes several times a
    /// frame, as turns of the wheel do.
    pub fn all_by_frame(&mut self, app: &App) {
        self.mark_all();
        self.by_frame(app);
    }

    /// Whether a flush is still to come. One that ran early leaves nothing for the others asked for before it.
    pub fn pending(&self) -> bool {
        self.due || self.due_by_frame
    }

    /// What is marked, now to be drawn. Anything marked while it draws is drawn by another flush after it.
    pub fn take(&mut self) -> Marked {
        (self.due, self.due_by_frame) = (false, false);
        mem::take(&mut self.marked)
    }

    fn mark_all(&mut self) {
        self.marked = Marked { list: true, panes: Panes::All, over: true, page: true };
    }

    fn by_frame(&mut self, app: &App) {
        if !self.due && !mem::replace(&mut self.due_by_frame, true) {
            let flush = self.flush.clone();
            app.animate(move |cx, _| {
                flush(cx.app());
                false
            });
        }
    }

    fn due(&mut self, app: &App) {
        if !mem::replace(&mut self.due, true) {
            let flush = self.flush.clone();
            app.defer(move |cx| flush(cx.app()));
        }
    }
}
