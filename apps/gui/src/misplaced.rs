//! The Mac app opened where it cannot stay, on its disk image or where macOS shows a download that Finder has not
//! moved, says that it must be moved and does nothing else: no settings are read, no daemon starts and nothing is
//! written, since whatever the app set up from there would name a place that is gone the next time it opens.

use crate::look::{self, HEADLINE, HEADLINE_LINE, LINE, Look, MARGIN, TEXT, TITLE_WEIGHT, UNIT};
use crate::{Places, frame, menu, parts};
use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, FocusHandle, KeyDownEvent, Pixels, Window, WindowBounds, WindowOptions, div, px, size,
};

/// How wide the window is and how tall.
const WIDE: Pixels = px(488.);
const TALL: Pixels = px(232.);

pub fn open() {
    gpui_platform::application().with_assets(parts::Icons).run(|cx: &mut App| {
        gpui_component::init(cx);
        menu::start(cx);
        menu::ends_by(|_, cx| cx.quit(), cx);
        look::start(&Places { home: None, state: None }, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(WIDE, TALL), cx))),
            titlebar: Some(frame::title_bar()),
            is_resizable: false,
            ..Default::default()
        };
        cx.open_window(options, |window, cx| cx.new(|cx| Misplaced::new(window, cx))).detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}

struct Misplaced {
    focus: FocusHandle,
}

impl Misplaced {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // The desktop says whether it is dark only after the window opens.
        cx.observe_window_appearance(window, |_, window, cx| look::appeared(window.appearance(), cx)).detach();
        Self { focus }
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !event.keystroke.modifiers.modified() && matches!(event.keystroke.key.as_str(), "enter" | "escape") {
            cx.quit();
        }
    }
}

impl Render for Misplaced {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::global(cx);
        let (colors, tones, sans) = (look.colors, look.tones, look.sans.clone());
        let headline = div()
            .text_size(HEADLINE)
            .line_height(HEADLINE_LINE)
            .font_weight(TITLE_WEIGHT)
            .child("Move Lithium to Applications");
        let why = "Lithium cannot run from here. Quit, drag Lithium into your Applications folder in Finder, then \
                   open it from there.";
        let quit = parts::buttons(["Quit"], Some(0), |_: &mut Self, _, _, cx| cx.quit(), cx);
        let panel = div()
            .w(WIDE)
            .max_w_full()
            .p(UNIT * 6.)
            .flex()
            .flex_col()
            .items_center()
            .gap(MARGIN)
            .child(headline)
            .child(div().text_center().text_color(tones.rest).child(why))
            .child(div().pt(UNIT).child(quit));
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
