//! The service choice comes before there is a daemon to talk to. It must never reinstall a stopped service.
use crate::click::{Click, Clicks};
use crate::dialog;
use crate::keys_line::KeysLine;
use crate::{screen, theme};
use lithium_client::keys::Keys;
use lithium_client::link::Link;
use lithium_client::startup::{self, Key, Offer, Startup, Step};
use opentui::input::{KeyEventKind, MouseButton, MouseEventKind};
use opentui::prelude::*;
use std::cell::{Cell, RefCell};
use std::io::{self, IsTerminal};
use std::path::Path;
use std::rc::Rc;
use tokio::runtime::Runtime;

pub fn connect(
    runtime: &Runtime,
    socket: &Path,
    state: Option<&Path>,
) -> Result<Option<Link>, Box<dyn std::error::Error>> {
    let error = match runtime.block_on(Link::connect(socket)) {
        Ok(link) => return Ok(Some(link)),
        Err(error) => error,
    };
    let Some(state) = state else { return Err(error.into()) };
    if !startup::absent(&error)
        || !io::stdin().is_terminal()
        || !io::stdout().is_terminal()
        || !startup::offered(state)?
    {
        return Err(error.into());
    }
    match ask()? {
        None => Ok(None),
        Some(Startup::Manual) => {
            startup::decline(state)?;
            println!("{}", startup::BY_HAND);
            Ok(None)
        }
        Some(Startup::Automatic) => Ok(Some(startup::install(|| runtime.block_on(Link::connect(socket)))?)),
    }
}

fn ask() -> Result<Option<Startup>, Box<dyn std::error::Error>> {
    let app = App::new(screen::app_options())?;
    theme::colors(&theme::Look::kept_nowhere(), &app).apply(&app);
    let clicks = Clicks::default();
    let layer = dialog::Layer::new(&app, &clicks, dialog::VIEW);
    let named = KeysLine::new(&Rc::new(RefCell::new(Keys::defaults())), &clicks);
    let title = Text::new(&app, startup::TITLE);
    let keys = Text::new(&app, "");
    named.clicked_in(&keys);
    dialog::apply_theme(&app, &title, None, &keys);
    let body = View::new(&app).column();
    let content = dialog::content(&app, &title, None, &body, &keys);
    content.visible(true);
    layer.add(&content);
    app.root().add(&layer.view);
    layer.show(true);
    let offer = Rc::new(Cell::new(Offer::default()));
    let answer = Rc::new(Cell::new(None));
    let draw = Rc::new({
        let clicks = clicks.clone();
        let offer = offer.clone();
        move |app: &App| {
            let (width, height) = app.size();
            layer.fit(app, width, height, dialog::Placement::Top);
            let theme = app.theme();
            body.clear();
            body.add(&Text::new(app, startup::SAID).padding_x(1).margin_edge(Edge::Bottom, 1));
            let cursor = offer.get().cursor();
            for (at, value) in Startup::EVERY.into_iter().enumerate() {
                let marked = value == cursor;
                let arrow = if marked { "›" } else { " " };
                let row = Text::new(app, format!("{arrow} {}", value.label())).padding_x(1);
                if marked {
                    row.bg(theme.highlight_bg);
                }
                clicks.on(&row, Click::Row(crate::click::RowClick { among: 0, at }));
                body.add(&row);
            }
            body.add(&Text::new(app, cursor.note()).padding_x(1).margin_edge(Edge::Top, 1).fg(theme.muted));
            let hints = Offer::hints("exit");
            keys.set_text(named.asked(app, &hints, usize::from(layer.room().width())));
        }
    });
    draw(&app);
    app.on_resize({
        let draw = draw.clone();
        move |cx, _, _| draw(cx.app())
    });
    app.on_mouse({
        let offer = offer.clone();
        let mut pressed = None;
        move |cx, event| {
            let click = clicks.under(event);
            match event.kind {
                MouseEventKind::Down(MouseButton::Left) => pressed = click,
                MouseEventKind::Up(MouseButton::Left) if pressed.take() == click => match click {
                    Some(Click::Row(row)) => {
                        let mut moved = offer.get();
                        moved.point(row.at);
                        offer.set(moved);
                        cx.app().defer(|cx| cx.app().dispatch(Event::Key(crate::keys::key_named("enter").unwrap())));
                    }
                    Some(Click::Key(key)) => cx.app().defer(move |cx| cx.app().dispatch(Event::Key(key))),
                    _ => {}
                },
                _ => {}
            }
        }
    });
    app.on_key_capture({
        let answer = answer.clone();
        move |cx, key| {
            if key.kind == KeyEventKind::Release {
                return;
            }
            let key = match () {
                _ if key.matches("ctrl+c") || key.matches("escape") => Key::Escape,
                _ if key.matches("enter") && key.kind != KeyEventKind::Repeat => Key::Enter,
                _ if key.matches("up") => Key::Up,
                _ if key.matches("down") => Key::Down,
                _ => return,
            };
            let mut moved = offer.get();
            let step = moved.key(key);
            offer.set(moved);
            match step {
                Step::Took => draw(cx.app()),
                Step::Chose(chosen) => {
                    answer.set(Some(chosen));
                    cx.app().quit();
                }
                Step::Closed => cx.app().quit(),
            }
        }
    });
    app.run()?;
    Ok(answer.get())
}
