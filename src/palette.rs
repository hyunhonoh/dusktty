//! The command palette (Cmd+Shift+P): every action by name, narrowed as you type.
//! The same list picks a theme, trying each one as the selection moves, a saved
//! layout, or a host to connect to, which can also be typed in.

use gpui::{
    div, prelude::*, px, AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, ScrollHandle, Subscription, Window,
};

use crate::config::{self, Current, ThemeColors};
use crate::input::{InputEvent, TextInput};
use crate::term::hsla;
use crate::ui::Ui;
use crate::workspace::Action;

pub struct Command {
    pub label: String,
    /// Other words it can be found by (English names, synonyms).
    pub keywords: &'static str,
    /// Its shortcut, as shown in menus (⌘⇧D).
    pub keys: &'static str,
    pub pick: Pick,
}

#[derive(Clone)]
pub enum Pick {
    Run(Action),
    Theme(String),
    /// A font family, tried like a theme.
    Font(String),
    Layout(String),
    /// As if typed (a host from the list).
    Text(String),
    /// A new tab running this command line (a WSL distribution), or the shell.
    Shell(Option<String>),
}

pub enum PaletteEvent {
    Run(Action),
    /// A theme to try (`commit` false, as the selection moves) or to keep.
    Theme { name: String, commit: bool },
    /// A font to try or to keep, the same way.
    Font { name: String, commit: bool },
    Layout(String),
    /// What was typed, when nothing in the list matches it (or there is no list).
    Text(String),
    Shell(Option<String>),
    Dismiss,
}

/// Rows shown at once; the rest scroll, with the wheel or with the selection.
const VISIBLE: usize = 10;
/// One row's height.
const ROW: f32 = 34.0;

pub struct Palette {
    input: Entity<TextInput>,
    commands: Vec<Command>,
    /// Commands that match, best first, with the label characters that matched.
    matches: Vec<(usize, Vec<usize>)>,
    selected: usize,
    scroll: ScrollHandle,
    /// Whether typed text that matches nothing can be submitted, and what to say
    /// about it while the list is empty.
    typed: Option<&'static str>,
    /// The selected theme's colors, for the sample beside the list.
    sample: Option<(String, Option<ThemeColors>)>,
    /// Picking themes or fonts: one click tries, the sample shows beside the list.
    trying: bool,
    /// Asking for a name, where an empty one is an answer too (no name).
    naming: bool,
    ui: Ui,
    _input_events: Subscription,
}

impl EventEmitter<PaletteEvent> for Palette {}

impl Palette {
    /// `placeholder` for the empty field; `current`: the row to start on, by label.
    pub fn new(
        commands: Vec<Command>,
        placeholder: &'static str,
        current: Option<&str>,
        typed: Option<&'static str>,
        ui: Ui,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextInput::new(cx, placeholder, ui.input()));
        let events = cx.subscribe(&input, |this: &mut Self, _, event, cx| match event {
            InputEvent::Changed => {
                this.refilter(cx);
                this.preview(cx);
                cx.notify();
            }
            InputEvent::Submit { .. } if this.typed.is_some() && this.matches.is_empty() => {
                let text = this.input.read(cx).text().trim().to_string();
                if !text.is_empty() || this.naming {
                    cx.emit(PaletteEvent::Text(text));
                }
            }
            InputEvent::Submit { .. } => this.run(this.selected, cx),
            InputEvent::Cancel => cx.emit(PaletteEvent::Dismiss),
            InputEvent::Up => this.step(-1, cx),
            InputEvent::Down => this.step(1, cx),
        });
        let trying = commands.iter().any(|c| matches!(c.pick, Pick::Theme(_) | Pick::Font(_)));
        let mut this =
            Palette {
            input,
            commands,
            matches: Vec::new(),
            selected: 0,
            scroll: ScrollHandle::new(),
            typed,
            sample: None,
            trying,
            naming: false,
            ui,
            _input_events: events,
        };
        this.refilter(cx);
        if let Some(current) = current {
            this.selected = this.matches.iter().position(|(i, _)| this.commands[*i].label == current).unwrap_or(0);
            // A few rows above it stay in view, so it doesn't sit at the very top.
            this.scroll_to(this.selected.saturating_sub(3));
        }
        this
    }

    /// Tell whoever opened the list about a theme or font the selection landed on.
    fn preview(&mut self, cx: &mut Context<Self>) {
        match self.matches.get(self.selected).map(|(i, _)| self.commands[*i].pick.clone()) {
            Some(Pick::Theme(name)) => cx.emit(PaletteEvent::Theme { name, commit: false }),
            Some(Pick::Font(name)) => cx.emit(PaletteEvent::Font { name, commit: false }),
            _ => {}
        }
    }

    fn refilter(&mut self, cx: &App) {
        let query = self.input.read(cx).text().to_lowercase();
        let mut found: Vec<(i32, usize, Vec<usize>)> = self
            .commands
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                if let Some((score, hits)) = fuzzy(&query, &c.label) {
                    return Some((score, i, hits));
                }
                fuzzy(&query, c.keywords).map(|(score, _)| (score - 50, i, Vec::new()))
            })
            .collect();
        // Best score first; equal scores keep the list's own order.
        found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        self.matches = found.into_iter().map(|(_, i, hits)| (i, hits)).collect();
        self.selected = 0;
        self.scroll_to(0);
    }

    /// Scroll so that `row` is the first one shown, or as near as the list allows.
    /// Rows are all one height, so this needs no layout (GPUI's `scroll_to_item` does,
    /// and does nothing before the list was first drawn).
    fn scroll_to(&self, row: usize) {
        let last_top = self.matches.len().saturating_sub(VISIBLE);
        self.scroll.set_offset(gpui::point(px(0.), px(-ROW * row.min(last_top) as f32)));
    }

    /// Scroll just enough to show the selected row.
    fn reveal(&self) {
        let top = (-f32::from(self.scroll.offset().y) / ROW).round().max(0.0) as usize;
        if self.selected < top {
            self.scroll_to(self.selected);
        } else if self.selected >= top + VISIBLE {
            self.scroll_to(self.selected + 1 - VISIBLE);
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.matches.len() as isize;
        if n > 0 {
            self.selected = (self.selected as isize + by).rem_euclid(n) as usize;
            self.reveal();
            self.preview(cx);
            cx.notify();
        }
    }

    /// Asks for a name, starting from `current`; an empty one may be given.
    pub fn naming(&mut self, current: &str, cx: &mut Context<Self>) {
        self.naming = true;
        self.input.update(cx, |input, cx| input.set_text(current, cx));
    }

    fn run(&mut self, row: usize, cx: &mut Context<Self>) {
        if let Some(&(i, _)) = self.matches.get(row) {
            cx.emit(match self.commands[i].pick.clone() {
                Pick::Run(action) => PaletteEvent::Run(action),
                Pick::Theme(name) => PaletteEvent::Theme { name, commit: true },
                Pick::Font(name) => PaletteEvent::Font { name, commit: true },
                Pick::Layout(name) => PaletteEvent::Layout(name),
                Pick::Text(text) => PaletteEvent::Text(text),
                Pick::Shell(line) => PaletteEvent::Shell(line),
            });
        }
    }

    fn row(&self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let ui = self.ui;
        let (i, hits) = &self.matches[row];
        let command = &self.commands[*i];
        let selected = row == self.selected;
        // One text with the matched characters picked out, so a name too long for the
        // row ends in an ellipsis instead of being cut through a letter.
        let accent = gpui::HighlightStyle { color: Some(ui.accent), font_weight: Some(gpui::FontWeight::SEMIBOLD), ..Default::default() };
        let highlights: Vec<_> = command
            .label
            .char_indices()
            .enumerate()
            .filter(|(n, _)| hits.contains(n))
            .map(|(_, (at, c))| (at..at + c.len_utf8(), accent))
            .collect();
        let label = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .child(gpui::StyledText::new(command.label.clone()).with_highlights(highlights));
        let keys = div().flex_none().flex().gap(px(3.)).children(keycaps(command.keys).map(|k| {
            div().min_w(px(20.)).px(px(5.)).py(px(1.)).rounded(px(5.)).bg(ui.soft).text_color(ui.dim).text_xs().flex().justify_center().child(k)
        }));
        div()
            .id(("command", row))
            .flex()
            .items_center()
            .justify_between()
            .h(px(ROW))
            .flex_none()
            .mx(px(6.))
            .px(px(10.))
            .rounded(px(7.))
            .text_color(ui.text)
            .when(selected, |d| d.bg(ui.selected))
            .when(!selected, |d| d.hover(|s| s.bg(ui.soft)))
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                // A theme is tried with one click and kept with two (or Enter, or 적용),
                // so several can be looked at with the mouse.
                if this.trying && event.click_count() < 2 {
                    this.selected = row;
                    this.preview(cx);
                    cx.notify();
                } else {
                    this.run(row, cx);
                }
            }))
            .child(label)
            .child(keys)
            .into_any_element()
    }
}

/// "⌘⇧D" as ⌘ ⇧ D; "Ctrl+Shift+T" as Ctrl Shift T.
fn keycaps(keys: &'static str) -> impl Iterator<Item = String> {
    let caps: Vec<String> =
        if keys.contains('+') { keys.split('+').map(str::to_string).collect() } else { keys.chars().map(String::from).collect() };
    caps.into_iter()
}

/// Whether every character of `query` appears in `text` in order, and how well:
/// consecutive characters and word starts count for more. Returns the positions (in
/// characters) that matched.
fn fuzzy(query: &str, text: &str) -> Option<(i32, Vec<usize>)> {
    let chars: Vec<char> = text.to_lowercase().chars().collect();
    let mut hits = Vec::new();
    let mut score = 0;
    let mut from = 0;
    for q in query.chars().filter(|c| !c.is_whitespace()) {
        let at = from + chars[from..].iter().position(|&c| c == q)?;
        let word_start = at == 0 || chars[at - 1].is_whitespace();
        score += match () {
            _ if word_start => 6,
            _ if hits.last() == Some(&(at.wrapping_sub(1))) => 5,
            _ => 1,
        };
        if at == 0 {
            score += 4;
        }
        score -= (at - from).min(3) as i32;
        hits.push(at);
        from = at + 1;
    }
    Some((score, hits))
}

impl Focusable for Palette {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

/// A small button with its key beside the label; `main` is the one Enter presses.
fn button(id: &'static str, label: &'static str, key: &'static str, main: bool, ui: Ui) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(28.))
        .px(px(12.))
        .rounded(px(7.))
        .when(main, |d| d.bg(ui.accent).text_color(ui.surface))
        .when(!main, |d| d.bg(ui.soft).text_color(ui.text))
        .hover(|s| s.opacity(0.85))
        .child(label)
        .child(div().text_xs().opacity(0.7).child(key))
}

/// What the sample shows: a shell session with the colors programs use most.
/// Each run is text and an ANSI color index (`None` for the plain foreground).
const SAMPLE: &[&[(&str, Option<usize>)]] = &[
    &[("me@mac", Some(2)), (":", None), ("~/dusk", Some(4)), (" (main)", Some(5)), ("$ ls", None)],
    &[("src", Some(4)), ("  ", None), ("target", Some(4)), ("  Cargo.toml  ", None), ("run.sh", Some(2))],
    &[("$ git diff --stat", None)],
    &[(" ssh.rs | 12 ", None), ("++++++", Some(2)), ("------", Some(1))],
    &[("$ cargo build", None)],
    &[("warning", Some(3)), (": unused variable", None)],
    &[("error", Some(1)), (": expected `;`", None)],
    &[("   Finished", Some(10)), (" in 1.2s", None)],
    &[("note", Some(6)), (": see ", None), ("docs", Some(14))],
    &[("# 한글: 다람쥐 헌 쳇바퀴에 타고파", Some(8))],
];

/// A theme's colors on its own background: sample text, a selection, the cursor,
/// and its 16 colors.
fn theme_sample(name: &str, colors: &ThemeColors, font: gpui::SharedString) -> AnyElement {
    let fg = hsla(colors.foreground);
    let line = |runs: &[(&str, Option<usize>)]| {
        div().flex().whitespace_nowrap().children(runs.iter().map(|(text, ink)| {
            div().text_color(ink.map_or(fg, |i| hsla(colors.ansi[i]))).child(text.to_string())
        }))
    };
    let (sel_bg, sel_fg) = match colors.selection {
        Some((bg, text)) => (hsla(bg), text.map_or(fg, hsla)),
        None => (fg, hsla(colors.background)),
    };
    let last = div()
        .flex()
        .child("$ ")
        .child(div().bg(sel_bg).text_color(sel_fg).child("selected"))
        .child(" ")
        .child(div().w(px(7.5)).h(px(15.)).bg(hsla(colors.cursor)));
    let swatches = |from: usize| {
        div().flex().gap(px(4.)).children((from..from + 8).map(|i| div().size(px(18.)).rounded(px(4.)).bg(hsla(colors.ansi[i]))))
    };
    div()
        .flex_none()
        .w(px(300.))
        .m(px(8.))
        .p(px(12.))
        .rounded(px(8.))
        .bg(hsla(colors.background))
        .text_color(fg)
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(div().text_xs().opacity(0.6).mb(px(6.)).child(name.to_string()))
        .child(
            div()
                .font_family(font)
                .text_size(px(12.))
                .line_height(px(18.))
                .flex()
                .flex_col()
                .children(SAMPLE.iter().map(|runs| line(runs)))
                .child(last),
        )
        .child(div().mt(px(10.)).flex().flex_col().gap(px(4.)).child(swatches(0)).child(swatches(8)))
        .into_any_element()
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = self.ui;
        // Picking a theme: its colors in a sample beside the list. Picking a font: the
        // colors in use, in that font.
        let themes = self.trying;
        let selected = self.matches.get(self.selected).map(|(i, _)| self.commands[*i].pick.clone());
        match &selected {
            Some(Pick::Theme(name)) if self.sample.as_ref().map(|(n, _)| n) != Some(name) => {
                self.sample = Some((name.clone(), config::theme_colors(name)));
            }
            Some(Pick::Font(name)) if self.sample.as_ref().map(|(n, _)| n) != Some(name) => {
                self.sample = Some((name.clone(), Some(ThemeColors::of(&cx.global::<Current>().config))));
            }
            _ => {}
        }
        let sample = self.sample.as_ref().filter(|_| themes).and_then(|(name, colors)| {
            let font = match &selected {
                Some(Pick::Font(font)) => font.clone(),
                _ => cx.global::<Current>().config.font.clone(),
            };
            Some(theme_sample(name, colors.as_ref()?, font.into()))
        });
        let rows: Vec<AnyElement> = (0..self.matches.len()).map(|row| self.row(row, cx)).collect();
        let list = if let Some(hint) = self.typed.filter(|_| rows.is_empty()) {
            div().px(px(16.)).py(px(12.)).text_color(ui.dim).child(hint).into_any_element()
        } else if rows.is_empty() {
            div().px(px(16.)).py(px(14.)).text_color(ui.dim).child(crate::lang::t!("palette.no_match")).into_any_element()
        } else {
            div()
                .id("palette-rows")
                .flex()
                .flex_col()
                .py(px(6.))
                .max_h(px(ROW * VISIBLE as f32 + 12.))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .children(rows)
                .into_any_element()
        };
        div().absolute().top_0().left_0().right_0().flex().justify_center().pt(px(56.)).child(
            div()
                .id("palette")
                .w(if themes { px(860.).min(window.viewport_size().width - px(24.)) } else { px(540.) })
                .bg(ui.surface)
                .border_1()
                .border_color(ui.border)
                .rounded(px(12.))
                .shadow_lg()
                .overflow_hidden()
                .text_sm()
                .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(PaletteEvent::Dismiss)))
                // The wheel and the pointer stop here, not at the terminal or settings behind.
                .occlude()
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .h(px(46.))
                        .px(px(16.))
                        .text_size(px(15.))
                        .child(div().text_color(ui.accent).child("›"))
                        .child(self.input.clone()),
                )
                .child(div().h(px(1.)).bg(ui.border))
                .child(div().flex().child(div().flex_1().min_w_0().child(list)).children(sample.map(|sample| {
                    let selected = self.selected;
                    div()
                        .flex()
                        .flex_col()
                        .child(sample)
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .mx(px(8.))
                                .mb(px(8.))
                                .child(button("theme-cancel", crate::lang::t!("common.cancel"), "esc", false, ui).on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(PaletteEvent::Dismiss)
                                })))
                                .child(button("theme-apply", crate::lang::t!("palette.apply"), "↵", true, ui).on_click(cx.listener(move |this, _, _, cx| {
                                    this.run(selected, cx)
                                }))),
                        )
                }))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::fuzzy;

    #[test]
    fn fuzzy_prefers_word_starts_and_runs() {
        assert!(fuzzy("spl", "오른쪽으로 분할 split right").is_some());
        assert!(fuzzy("xyz", "새 탭").is_none());
        let (word, _) = fuzzy("nt", "new tab").unwrap();
        let (middle, _) = fuzzy("nt", "content").unwrap();
        assert!(word > middle);
        assert_eq!(fuzzy("분할", "아래로 분할").unwrap().1, vec![4, 5]);
        assert_eq!(fuzzy("", "아무거나"), Some((0, vec![])));
    }
}
