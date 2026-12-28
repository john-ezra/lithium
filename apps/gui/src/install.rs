//! The copy of the desktop app in the Linux download runs setup before any preferences are read or a daemon starts.
//! The same script as the terminal install owns package selection, compatibility and startup at login.

use crate::look::{self, EMPHASIS, HEADLINE, HEADLINE_LINE, LINE, Look, MARGIN, TEXT, UNIT};
use crate::{Places, parts};
use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, FocusHandle, KeyDownEvent, Pixels, ScrollHandle, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, point, px, size,
};
use lithium_client::local::home;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// How wide the installer's window opens and how tall, and the least it is drawn at.
const WIDE: Pixels = px(488.);
const TALL: Pixels = px(288.);
const LEAST_WIDE: Pixels = px(416.);
const LEAST_TALL: Pixels = px(268.);

/// A file manager may start the installer in any folder. Only run the script from the download itself.
pub fn package() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    if !program.ends_with(".install/bin/Install Lithium") {
        return None;
    }
    Some(program.parent()?.parent()?.to_owned())
}

pub fn open(package: PathBuf) {
    gpui_platform::application().with_assets(parts::Icons).run(move |cx: &mut App| {
        gpui_component::init(cx);
        look::start(&Places { home: None, state: None }, cx);
        let bounds = Bounds::centered(None, size(WIDE, TALL), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(LEAST_WIDE, LEAST_TALL)),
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
        // The desktop says whether it is dark only after the window opens, so the look follows it as the main
        // window's does.
        cx.observe_window_appearance(window, |_, window, cx| look::appeared(window.appearance(), cx)).detach();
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

    /// Whether the server starts at login, as a switch the row turns, with the key that turns it and what each way
    /// means under it.
    fn startup(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let note = if self.startup {
            "The server starts now and runs in the background at login."
        } else {
            "The server starts when you open Lithium."
        };
        let named = div()
            .flex()
            .items_center()
            .gap(UNIT * 2.5)
            .child(look::heading("Start the background server at login").flex_1().min_w_0())
            .child(parts::keys("space", cx))
            .child(parts::switch(self.startup, cx));
        div()
            .id("startup")
            .cursor_pointer()
            .flex()
            .flex_col()
            .on_click(cx.listener(|installer, _, _, cx| installer.toggle(cx)))
            .child(named)
            .child(parts::aside(note, cx))
    }
}

impl Render for Installer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::global(cx);
        let (colors, tones, sans) = (look.colors, look.tones, look.sans.clone());
        let said = |said: &'static str| div().text_center().text_color(tones.note).child(said);
        let mut body = div().flex().flex_col().gap(MARGIN);
        let mut detail = "Experimental desktop app".to_owned();
        let action = match &self.stage {
            Stage::Checking => {
                body = body.child(said("Checking this computer…"));
                None
            }
            Stage::Installing => {
                body = body.child(said("Installing and opening Lithium…"));
                None
            }
            // Why is the script's own words, behind the mark of what failed.
            Stage::Failed(why) => {
                body = body
                    .child(look::heading("Setup could not finish").text_center())
                    .child(div().flex().justify_center().child(parts::instead(why.clone(), true, cx).p_0().min_w_0()));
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
                    .child(div().text_center().text_color(tones.rest).child(summary))
                    .when(*installation == Installation::Fresh, |body| body.child(self.startup(cx)))
                    .when(*mise && *installation != Installation::RestoreLauncher, |body| {
                        body.child(said("mise will download the app from GitHub."))
                    });
                Some(label)
            }
        };
        let buttons = action.map(|action| {
            parts::buttons(
                ["Cancel", action],
                Some(self.selected),
                |installer: &mut Self, choice, _, cx| installer.choose(choice, cx),
                cx,
            )
        });
        // One thing is asked, in the middle of the window: what is installed, what it is asked of it, and the two
        // answers, the one Enter takes filled.
        let head = div()
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .child(div().text_size(HEADLINE).line_height(HEADLINE_LINE).font_weight(EMPHASIS).child("Install Lithium"))
            .child(parts::aside(detail, cx));
        let panel = div()
            .w(WIDE)
            .max_w_full()
            .max_h_full()
            .p(UNIT * 6.)
            .flex()
            .flex_col()
            .gap(MARGIN)
            .child(head)
            .child(div().id("summary").overflow_y_scroll().track_scroll(&self.scroll).min_h_0().child(body))
            .children(buttons.map(|buttons| div().flex_none().pt(UNIT).flex().justify_center().child(buttons)));
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .size_full()
            .flex()
            .justify_center()
            .items_center()
            .bg(tones.base)
            .font_family(sans)
            .text_size(TEXT)
            .line_height(LINE)
            .text_color(colors.foreground)
            .child(panel)
    }
}
