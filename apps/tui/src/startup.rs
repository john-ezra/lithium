//! The service choice comes before there is a daemon to talk to. It must never reinstall a stopped service.
use crate::click::{Click, Clicks};
use crate::dialog;
use crate::keys_line::KeysLine;
use crate::{screen, theme};
use lithium_client::keys::{Hint, Keys};
use lithium_client::link::Link;
use lithium_client::local::{LoginService, private_folder, started_as};
use opentui::input::{KeyEventKind, MouseButton, MouseEventKind};
use opentui::prelude::*;
use std::cell::{Cell, RefCell};
use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};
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
    if !absent(&error)
        || !io::stdin().is_terminal()
        || !io::stdout().is_terminal()
        || state.try_exists()?
        || !unconfigured()?
    {
        return Err(error.into());
    }
    match ask()? {
        None => Ok(None),
        Some(Startup::Manual) => {
            private_folder().recursive(true).create(state)?;
            println!("Run lithiumd in a separate terminal, then run lithium here.");
            Ok(None)
        }
        Some(Startup::Automatic) => install(runtime, socket).map(Some),
    }
}

fn absent(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused)
}

fn unconfigured() -> Result<bool, String> {
    let service = LoginService::of_this_user()?;
    match service.file.symlink_metadata() {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(format!("Cannot check the login service: {error}")),
    }
}

fn install(runtime: &Runtime, socket: &Path) -> Result<Link, Box<dyn std::error::Error>> {
    // A second launch may have started the daemon while this one was asking.
    match runtime.block_on(Link::connect(socket)) {
        Err(error) if absent(&error) && unconfigured()? => {}
        result => return Ok(result?),
    }
    let daemon = started_as()?.with_file_name(format!("lithiumd{}", std::env::consts::EXE_SUFFIX));
    let output = Command::new(daemon).args(["service", "install"]).output()?;
    if !output.status.success() {
        return Err(format!(
            "Cannot start the service. {} Run lithiumd manually in another terminal to continue.",
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        match runtime.block_on(Link::connect(socket)) {
            Err(error) if absent(&error) && Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            Err(error) if absent(&error) => return Err(
                "The service was installed but did not answer. Check the service log or run lithiumd service restart."
                    .into(),
            ),
            result => return Ok(result?),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Startup {
    Automatic,
    Manual,
}

fn ask() -> Result<Option<Startup>, Box<dyn std::error::Error>> {
    let app = App::new(screen::app_options())?;
    theme::colors(&theme::Look::kept_nowhere(), &app).apply(&app);
    let clicks = Clicks::default();
    let layer = dialog::Layer::new(&app, &clicks, dialog::VIEW);
    let named = KeysLine::new(&Rc::new(RefCell::new(Keys::defaults())), &clicks);
    let title = Text::new(&app, "Welcome to Lithium");
    let keys = Text::new(&app, "");
    named.clicked_in(&keys);
    dialog::apply_theme(&app, &title, None, &keys);
    let body = View::new(&app).column();
    let content = dialog::content(&app, &title, None, &body, &keys);
    content.visible(true);
    layer.add(&content);
    app.root().add(&layer.view);
    layer.show(true);
    let choice = Rc::new(Cell::new(Startup::Automatic));
    let answer = Rc::new(Cell::new(None));
    let draw = Rc::new({
        let clicks = clicks.clone();
        let choice = choice.clone();
        move |app: &App| {
            let (width, height) = app.size();
            layer.fit(app, width, height, dialog::Placement::Top);
            let theme = app.theme();
            body.clear();
            let said = "The background service keeps agents working when you close Lithium.";
            body.add(&Text::new(app, said).padding_x(1).margin_edge(Edge::Bottom, 1));
            for (at, (value, label)) in
                [(Startup::Automatic, "Start now and at login  ·  Recommended"), (Startup::Manual, "Start manually")]
                    .into_iter()
                    .enumerate()
            {
                let marked = value == choice.get();
                let arrow = if marked { "›" } else { " " };
                let row = Text::new(app, format!("{arrow} {label}")).padding_x(1);
                if marked {
                    row.bg(theme.highlight_bg);
                }
                clicks.on(&row, Click::Row(crate::click::RowClick { among: 0, at }));
                body.add(&row);
            }
            let note = match choice.get() {
                Startup::Automatic if cfg!(target_os = "linux") => {
                    "Linux user lingering lets all your user services run after logout."
                }
                Startup::Automatic => "Lithium will run in the background each time you log in.",
                Startup::Manual => "Run lithiumd in a separate terminal before opening Lithium.",
            };
            body.add(&Text::new(app, note).padding_x(1).margin_edge(Edge::Top, 1).fg(theme.muted));
            let hints = [Hint::own("↑↓", "move"), Hint::own("enter", "choose"), Hint::own("esc", "exit")];
            keys.set_text(named.asked(app, &hints, usize::from(layer.room().width())));
        }
    });
    draw(&app);
    app.on_resize({
        let draw = draw.clone();
        move |cx, _, _| draw(cx.app())
    });
    app.on_mouse({
        let choice = choice.clone();
        let mut pressed = None;
        move |cx, event| {
            let click = clicks.under(event);
            match event.kind {
                MouseEventKind::Down(MouseButton::Left) => pressed = click,
                MouseEventKind::Up(MouseButton::Left) if pressed.take() == click => match click {
                    Some(Click::Row(row)) => {
                        choice.set(if row.at == 0 { Startup::Automatic } else { Startup::Manual });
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
            if key.matches("escape") || key.matches("ctrl+c") {
                cx.app().quit();
            } else if key.matches("enter") && key.kind != KeyEventKind::Repeat {
                answer.set(Some(choice.get()));
                cx.app().quit();
            } else if key.matches("up") || key.matches("down") {
                choice.set(if key.matches("up") { Startup::Automatic } else { Startup::Manual });
                draw(cx.app());
            }
        }
    });
    app.run()?;
    Ok(answer.get())
}
