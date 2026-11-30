//! Colors for dusktty's own UI (palette, search bar), taken from the terminal theme so
//! they always look like part of the same window, light theme or dark.

use gpui::{rgb, Hsla};
use libghostty_vt::color::Rgb;

use crate::config::Config;
use crate::input::InputColors;
use crate::term::hsla;

#[derive(Clone, Copy)]
pub struct Ui {
    /// Floating panels: the background, a step toward the foreground.
    pub surface: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub dim: Hsla,
    pub accent: Hsla,
    /// Behind the selected row.
    pub selected: Hsla,
    /// Behind a keycap, and a hovered row.
    pub soft: Hsla,
    /// Behind the active tab.
    pub raised: Hsla,
}

impl Ui {
    pub fn new(config: &Config) -> Ui {
        let fg = hsla(config.foreground);
        let accent = palette(config, 4).map(hsla).unwrap_or_else(|| rgb(0x7aa2f7).into());
        Ui {
            surface: hsla(mix(config.background, config.foreground, 0.07)),
            border: Hsla { a: 0.14, ..fg },
            text: fg,
            dim: Hsla { a: 0.55, ..fg },
            accent,
            selected: Hsla { a: 0.22, ..accent },
            soft: Hsla { a: 0.08, ..fg },
            raised: Hsla { a: 0.13, ..fg },
        }
    }

    pub fn input(&self) -> InputColors {
        InputColors { text: self.text, placeholder: self.dim, caret: self.accent }
    }
}

/// A color from the theme's 16, if the theme sets it.
pub fn palette(config: &Config, index: u8) -> Option<Rgb> {
    config.palette.iter().find(|(i, _)| *i == index).map(|(_, c)| *c)
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Rgb { r: m(a.r, b.r), g: m(a.g, b.g), b: m(a.b, b.b) }
}

/// `minimum-contrast`, as Ghostty does it: text too close to its background
/// (white text a dark-only program draws on a light theme) becomes black or white,
/// whichever stands out more.
pub fn with_contrast(fg: Rgb, bg: Rgb, minimum: f32) -> Rgb {
    if contrast(fg, bg) >= minimum {
        return fg;
    }
    let (black, white) = (Rgb { r: 0, g: 0, b: 0 }, Rgb { r: 255, g: 255, b: 255 });
    if contrast(white, bg) > contrast(black, bg) { white } else { black }
}

/// WCAG contrast ratio, 1 to 21.
fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn luminance(c: Rgb) -> f32 {
    let channel = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faint_text_is_made_readable() {
        let light = Rgb { r: 0xe4, g: 0xe2, b: 0xe0 };
        let white = Rgb { r: 255, g: 255, b: 255 };
        let dark = Rgb { r: 0x20, g: 0x20, b: 0x20 };
        assert_eq!(with_contrast(white, light, 3.0), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(with_contrast(dark, light, 3.0), dark);
        assert_eq!(with_contrast(dark, dark, 1.0), dark);
    }
}
