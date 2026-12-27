//! The copy of the desktop app in the Linux download runs setup before any preferences are read or a daemon starts.
//! The same script as the terminal install owns package selection, compatibility and startup at login.

use crate::look::{self, HAIRLINE, LINE, Look, MARGIN, SMALL, TEXT, UNIT};
use crate::{Places, dialog};
use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, FocusHandle, FontWeight, KeyDownEvent, ScrollHandle, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, point, px, size,
};
use lithium_client::local::home;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A file manager may start the installer in any folder. Only run the script from the download itself.
pub fn package() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    if !program.ends_with(".install/bin/Install Lithium") {
        return None;
    }
    Some(program.parent()?.parent()?.to_owned())
}

pub fn open(package: PathBuf) {
    gpui_platform::application().with_assets(crate::parts::Icons).run(move |cx: &mut App| {
        gpui_component::init(cx);
        look::start(&Places { home: None, state: None }, cx);
        let bounds = Bounds::centered(None, size(px(488.), px(288.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(416.), px(268.))),
            titlebar: Some(TitlebarOptions { title: Some("Install Lithium".into()), ..Default::default() }),
            app_id: Some("lithium-install".to_owned()),
            ..Default::default()
        };
        cx.open_window(options, move |window, cx| cx.new(|cx| Installer::new(package, window, cx)))
            .detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}

struct Installer {
    package: PathBuf,
    focus: FocusHandle,
    scroll: ScrollHandle,
    stage: Stage,
    startup: bool,
    selected: usize,
}

enum Stage {
    Checking,
    Ready { channel: &'static str, installation: Installation, mise: bool },
    Installing,
    Failed(String),
}

#[derive(PartialEq)]
enum Installation {
    Fresh,
    AddApp,
    RestoreLauncher,
}

fn script(package: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("sh")
        .current_dir(package)
        .arg("./install.sh")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("Could not start the installer. {error}"))?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr);
        let why = why.trim();
        return Err(if why.is_empty() { format!("The installer stopped with {}.", output.status) } else { why.into() });
    }
    String::from_utf8(output.stdout).map_err(|_| "Could not read the installer's reply.".into())
}

fn preview(package: &Path) -> Result<Stage, String> {
    let reply = script(package, &["desktop-preview"])?;
    let fields = reply.split_whitespace().collect::<Vec<_>>();
    let invalid = "The download is incomplete. Extract the whole folder and try again.";
    let [channel, installation, owner @ ("script" | "mise")] = fields.as_slice() else {
        return Err(invalid.into());
    };
    let channel = match *channel {
        "stable" => "Stable",
        "dev" => "Dev",
        _ => return Err(invalid.into()),
    };
    let installation = match *installation {
        "fresh" => Installation::Fresh,
        "existing" => Installation::AddApp,
        "installed" => Installation::RestoreLauncher,
        _ => return Err(invalid.into()),
    };
    Ok(Stage::Ready { channel, installation, mise: *owner == "mise" })
}

fn install(package: &Path, startup: bool) -> Result<(), String> {
    let startup = if startup { "--service" } else { "--no-service" };
    let reply = script(package, &["desktop-install", startup])?;
    let program = reply
        .lines()
        .last()
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .ok_or("Could not find the installed app. Open Lithium from your app launcher.")?;
    Command::new(program)
        .current_dir(home().ok_or("Could not find your home folder.")?)
        .spawn()
        .map_err(|error| format!("Lithium is installed but could not open. {error}"))?;
    Ok(())
}

impl Installer {
    fn new(package: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let installer = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            installer.upgrade().is_none_or(|installer| !matches!(installer.read(cx).stage, Stage::Installing))
        });
        let mut installer =
            Self { package, focus, scroll: ScrollHandle::new(), stage: Stage::Checking, startup: true, selected: 1 };
        installer.run(false, cx);
        installer
    }

    fn run(&mut self, apply: bool, cx: &mut Context<Self>) {
        self.stage = if apply { Stage::Installing } else { Stage::Checking };
        let package = self.package.clone();
        let startup = self.startup;
        self.scroll.set_offset(point(px(0.), px(0.)));
        let work = cx.background_spawn(async move {
            if apply { install(&package, startup).map(|()| None) } else { preview(&package).map(Some) }
        });
        cx.spawn(async move |installer, cx| {
            let result = work.await;
            let _ = installer.update(cx, |installer, cx| {
                installer.stage = match result {
                    Ok(Some(stage)) => stage,
                    Ok(None) => return cx.quit(),
                    Err(why) => Stage::Failed(why),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn choose(&mut self, choice: usize, cx: &mut Context<Self>) {
        match self.stage {
            Stage::Installing => {}
            _ if choice == 0 => cx.quit(),
            Stage::Ready { .. } => self.run(true, cx),
            Stage::Failed(_) => self.run(false, cx),
            Stage::Checking => {}
        }
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if matches!(self.stage, Stage::Ready { installation: Installation::Fresh, .. }) {
            self.startup = !self.startup;
            cx.notify();
        }
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.is_held || event.keystroke.modifiers.modified() {
            return;
        }
        match event.keystroke.key.as_str() {
            "space" => self.toggle(cx),
            "escape" => self.choose(0, cx),
            "enter" => self.choose(self.selected, cx),
            "left" => self.selected = 0,
            "right" => self.selected = 1,
            "tab" => self.selected = 1 - self.selected,
            "up" | "down" => {
                let offset = self.scroll.offset();
                let step = if event.keystroke.key == "up" { LINE } else { -LINE };
                self.scroll.set_offset(point(offset.x, (offset.y + step).clamp(-self.scroll.max_offset().y, px(0.))));
            }
            _ => return,
        }
        cx.notify();
    }

    fn startup(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Look::global(cx).colors;
        let check = div()
            .size(MARGIN)
            .border(HAIRLINE)
            .border_color(colors.accent)
            .flex()
            .justify_center()
            .items_center()
            .when(self.startup, |mark| mark.bg(colors.fill).text_color(colors.on_fill).child("✓"));
        let note = if self.startup {
            "The server starts now and runs in the background at login."
        } else {
            "The server starts when you open Lithium."
        };
        div()
            .id("startup")
            .cursor_pointer()
            .flex()
            .flex_col()
            .gap(UNIT)
            .on_click(cx.listener(|installer, _, _, cx| installer.toggle(cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(UNIT * 2.)
                    .child(check)
                    .child(look::heading("Start the background server at login").flex_1())
                    .child(look::note("Space", cx).text_size(SMALL)),
            )
            .child(look::note(note, cx).pl(UNIT * 6.))
    }
}

impl Render for Installer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::global(cx);
        let (colors, sans) = (look.colors, look.sans.clone());
        let mut body = div().flex().flex_col().gap(MARGIN);
        let mut detail = "Experimental desktop app".to_owned();
        let action = match &self.stage {
            Stage::Checking => {
                body = body.child(look::note("Checking this computer…", cx));
                None
            }
            Stage::Installing => {
                body = body.child(look::note("Installing and opening Lithium…", cx));
                None
            }
            Stage::Failed(why) => {
                body = body.child(look::heading("Setup could not finish").text_color(colors.error)).child(why.clone());
                Some("Try again")
            }
            Stage::Ready { channel, installation, mise } => {
                detail = format!("{channel} · {detail}");
                let (summary, label) = match installation {
                    Installation::Fresh => {
                        ("Install the desktop app and background server on this computer.", "Install and open")
                    }
                    Installation::AddApp => (
                        "The app will use your existing background server. Your work will keep running and your startup settings will stay the same.",
                        "Install and open",
                    ),
                    Installation::RestoreLauncher => (
                        "The desktop app is already installed. Restore the launcher and open the app.",
                        "Restore and open",
                    ),
                };
                body = body
                    .child(summary)
                    .when(*installation == Installation::Fresh, |body| body.child(self.startup(cx)))
                    .when(*mise && *installation != Installation::RestoreLauncher, |body| {
                        body.child(look::note("mise will download the app from GitHub.", cx))
                    });
                Some(label)
            }
        };
        let buttons = action.map(|action| {
            dialog::buttons(
                ["Cancel", action],
                Some(self.selected),
                |installer: &mut Self, choice, _, cx| installer.choose(choice, cx),
                cx,
            )
        });
        let panel = div()
            .w(px(488.))
            .max_w_full()
            .max_h_full()
            .p(UNIT * 6.)
            .flex()
            .flex_col()
            .gap(MARGIN)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(UNIT * 2.)
                    .flex_none()
                    .child(
                        div()
                            .text_size(px(20.))
                            .line_height(px(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Install Lithium"),
                    )
                    .child(look::note(detail, cx).text_size(SMALL)),
            )
            .child(div().id("summary").overflow_y_scroll().track_scroll(&self.scroll).min_h_0().child(body))
            .children(buttons.map(|buttons| {
                div()
                    .flex_none()
                    .pt(MARGIN)
                    .border_t(HAIRLINE)
                    .border_color(colors.border)
                    .flex()
                    .justify_end()
                    .child(buttons)
            }));
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .size_full()
            .flex()
            .justify_center()
            .items_center()
            .bg(colors.surface)
            .font_family(sans)
            .text_size(TEXT)
            .line_height(LINE)
            .text_color(colors.foreground)
            .child(panel)
    }
}
