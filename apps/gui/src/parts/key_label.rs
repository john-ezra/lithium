//! Center a key by what is visible inside its outline. A centered line leaves room below even an `s` for the
//! tail of a `p`, and the same baseline puts the `p` lower still.

use crate::look::KEY;
use gpui::{
    App, Bounds, Global, IntoElement, ParentElement, Pixels, PlatformTextSystem, RenderGlyphParams, RenderOnce,
    ShapedLine, SharedString, Styled, Window, div, point,
};
use std::collections::HashMap;
use std::sync::Arc;

// On Linux GPUI's typographic bounds give the advance. Its platform text system gives the ink bounds, but can
// rasterize a glyph to do so. Measure it once per face, size and display scale.
struct KeyGlyphs {
    text: Arc<dyn PlatformTextSystem>,
    bounds: HashMap<RenderGlyphParams, Option<Bounds<Pixels>>>,
}

impl Global for KeyGlyphs {}

pub fn start_key_labels(text: Arc<dyn PlatformTextSystem>, cx: &mut App) {
    cx.set_global(KeyGlyphs { text, bounds: HashMap::new() });
}

impl KeyGlyphs {
    fn ink(&mut self, line: &ShapedLine, scale: f32) -> Option<Bounds<Pixels>> {
        let mut ink: Option<Bounds<Pixels>> = None;
        for run in &line.runs {
            for glyph in &run.glyphs {
                let params = RenderGlyphParams {
                    font_id: run.font_id,
                    glyph_id: glyph.id,
                    font_size: line.font_size,
                    scale_factor: scale,
                    subpixel_variant: point(0, 0),
                    subpixel_rendering: false,
                    is_emoji: glyph.is_emoji,
                    dilation: 0,
                };
                let measured = self.bounds.entry(params).or_insert_with_key(|params| {
                    self.text.glyph_raster_bounds(params).ok().map(|bounds| bounds.to_pixels(scale))
                });
                let mut bounds = (*measured)?;
                bounds.origin += glyph.position;
                ink = Some(ink.map_or(bounds, |ink| ink.union(&bounds)));
            }
        }
        ink
    }
}

#[derive(IntoElement)]
pub(super) struct KeyLabel(pub SharedString);

impl RenderOnce for KeyLabel {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let run = window.text_style().to_run(self.0.len());
        let line = window.text_system().shape_line(self.0.clone(), KEY, &[run], None);
        let label = div().text_center().child(self.0);
        let Some(ink) = cx.global_mut::<KeyGlyphs>().ink(&line, window.scale_factor()) else { return label };
        // Both centers are measured down from the baseline. Keep the face's horizontal spacing.
        let line_center = (line.descent - line.ascent) / 2.;
        label.top(line_center - ink.center().y)
    }
}
