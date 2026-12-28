//! A usage limit's window, as the details column and the usage dialog both draw it: in a row, or over a meter of its
//! own.

use crate::look::{self, LINE, UNIT, tabular};
use crate::measure::Shaped;
use crate::parts;
use gpui::{App, Div, FontWeight, ParentElement, Pixels, Styled, Window, div, px};
use lithium_client::limits::Gauge;
use lithium_client::measure::Measure;
use lithium_client::palette::Tone;

/// The columns that windows drawn under one another share, so that their names, how much of each is used, their meters
/// and when they reset line up.
pub struct Columns {
    named: Pixels,
    figure: Pixels,
    reset: Pixels,
}

impl Columns {
    /// For `rows` and for `heads`, which share the first columns alone.
    pub fn new<'a>(
        rows: impl IntoIterator<Item = &'a Gauge>,
        heads: impl IntoIterator<Item = &'a Gauge>,
        window: &Window,
        cx: &App,
    ) -> Self {
        let measure = Shaped::new(FontWeight::NORMAL, window, cx);
        let (mut named, mut reset) = (0, 0);
        for gauge in rows {
            named = named.max(measure.width(&gauge.name));
            reset = reset.max(gauge.reset.as_deref().map_or(0, |reset| measure.width(reset)));
        }
        for gauge in heads {
            named = named.max(measure.width(&gauge.name));
        }
        // Figures that line up are each as wide as the widest, which a nought is.
        let figure = measure.width("000%");
        Self { named: px(named as f32), figure: px(figure as f32), reset: px(reset as f32) }
    }

    /// The window's name and how much of it is used, with when it resets at the right, over a meter as wide as they.
    pub fn head(&self, gauge: Gauge, cx: &App) -> Div {
        let meter =
            gauge.used.map(|(used, tone)| div().pt(UNIT / 2.).pb(UNIT * 1.5).child(parts::meter(used, tone, cx)));
        let reset = gauge.reset.clone().map(|reset| look::note(reset, cx).flex_none().whitespace_nowrap());
        div().child(self.figure(&gauge, cx).child(div().flex_1()).children(reset)).children(meter)
    }

    /// In one row: the window's name, how much of it is used, a meter of that, and when it resets.
    pub fn row(&self, gauge: Gauge, cx: &App) -> Div {
        let meter = gauge.used.map(|(used, tone)| parts::meter(used, tone, cx));
        let reset = look::note(gauge.reset.clone().unwrap_or_default(), cx);
        self.figure(&gauge, cx)
            .items_center()
            .child(div().flex_1().min_w(px(0.)).px(UNIT * 3.).children(meter))
            .child(reset.w(self.reset).flex_none().text_right().whitespace_nowrap())
    }

    /// The first columns: the name, and how much is used where that is known.
    fn figure(&self, gauge: &Gauge, cx: &App) -> Div {
        let (figure, tone) = gauge.figure().unwrap_or((String::new(), Tone::Muted));
        let figure = div().text_right().text_color(look::tone(tone, cx)).font_features(tabular()).child(figure);
        div()
            .flex()
            .line_height(LINE)
            .child(look::note(gauge.name.clone(), cx).w(self.named).flex_none().whitespace_nowrap())
            .child(figure.w(self.figure).flex_none().ml(UNIT * 2.))
    }
}
