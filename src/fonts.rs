//! The installed fonts that suit a terminal: every character the same width.

use std::sync::OnceLock;

use gpui::{px, Window};

/// Monospaced font families, sorted; worked out once (each font is opened to measure it).
pub fn monospace(window: &Window) -> Vec<String> {
    static FONTS: OnceLock<Vec<String>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let text = window.text_system();
            text.all_font_names()
                .into_iter()
                // System UI and private fonts start with a dot.
                .filter(|name| !name.starts_with('.'))
                .filter(|name| {
                    let id = text.resolve_font(&gpui::font(name.clone()));
                    let width = |c| text.advance(id, px(16.), c).ok().map(|s| f32::from(s.width));
                    match (width('i'), width('M'), width('W'), width('.')) {
                        (Some(i), Some(m), Some(w), Some(dot)) => i > 0.0 && [m, w, dot].iter().all(|x| (x - i).abs() < 0.01),
                        _ => false,
                    }
                })
                .collect()
        })
        .clone()
}
