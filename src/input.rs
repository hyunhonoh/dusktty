//! A one-line text field for the palette and the search bar. Korean comes through the
//! IME like in a pane: the composition is drawn underlined at the caret and only
//! committed text becomes part of the value.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    canvas, div, prelude::*, px, App, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, Hsla, KeyDownEvent, Pixels, Point, SharedString, UTF16Selection, Window,
};

use crate::actions;

pub enum InputEvent {
    Changed,
    /// Enter; `shift` held with it.
    Submit { shift: bool },
    Cancel,
    Up,
    Down,
}

#[derive(Clone, Copy)]
pub struct InputColors {
    pub text: Hsla,
    pub placeholder: Hsla,
    pub caret: Hsla,
}

pub struct TextInput {
    focus: FocusHandle,
    text: String,
    /// Byte offset of the caret in `text`.
    caret: usize,
    preedit: Option<String>,
    placeholder: SharedString,
    colors: InputColors,
    /// Where the field was last drawn, for placing the IME candidate window.
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl EventEmitter<InputEvent> for TextInput {}

impl TextInput {
    pub fn new(cx: &mut Context<Self>, placeholder: impl Into<SharedString>, colors: InputColors) -> Self {
        TextInput {
            focus: cx.focus_handle(),
            text: String::new(),
            caret: 0,
            preedit: None,
            placeholder: placeholder.into(),
            colors,
            bounds: Rc::new(Cell::new(None)),
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Replaces what is in the field, the caret at the end.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let all = 0..self.text.len();
        self.edit(all, text, cx);
    }

    fn edit(&mut self, range: Range<usize>, with: &str, cx: &mut Context<Self>) {
        self.text.replace_range(range.clone(), with);
        self.caret = range.start + with.len();
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    /// The clipboard's first line at the caret.
    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
        let line = text.lines().next().unwrap_or_default().to_string();
        let at = self.caret;
        self.edit(at..at, &line, cx);
    }

    fn prev_char(&self, at: usize) -> usize {
        self.text[..at].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn next_char(&self, at: usize) -> usize {
        self.text[at..].chars().next().map_or(at, |c| at + c.len_utf8())
    }

    fn prev_word(&self, at: usize) -> usize {
        prev_word(&self.text, at)
    }

    fn next_word(&self, at: usize) -> usize {
        next_word(&self.text, at)
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let m = &ks.modifiers;
        // While a composition is in progress the IME owns these keys.
        if self.preedit.is_some() {
            return;
        }
        let at = self.caret;
        // The Mac's keys: Cmd for the whole line and the clipboard, Option for words.
        // Elsewhere: Ctrl for the clipboard and for words.
        let mac = cfg!(target_os = "macos");
        let (line, word, clip) = if mac { (m.platform, m.alt, m.platform) } else { (false, m.control, m.control) };
        match ks.key.as_str() {
            "enter" => cx.emit(InputEvent::Submit { shift: m.shift }),
            "escape" => cx.emit(InputEvent::Cancel),
            "up" => cx.emit(InputEvent::Up),
            "down" => cx.emit(InputEvent::Down),
            "backspace" if line => self.edit(0..at, "", cx),
            "backspace" if word => self.edit(self.prev_word(at)..at, "", cx),
            "backspace" => self.edit(self.prev_char(at)..at, "", cx),
            "delete" => self.edit(at..self.next_char(at), "", cx),
            "left" if line => self.caret = 0,
            "left" if word => self.caret = self.prev_word(at),
            "left" => self.caret = self.prev_char(at),
            "right" if line => self.caret = self.text.len(),
            "right" if word => self.caret = self.next_word(at),
            "right" => self.caret = self.next_char(at),
            "home" => self.caret = 0,
            "end" => self.caret = self.text.len(),
            // The readline keys terminal users reach for without thinking.
            "a" if m.control => self.caret = 0,
            "e" if m.control => self.caret = self.text.len(),
            "u" if m.control => self.edit(0..at, "", cx),
            "k" if m.control => self.edit(at..self.text.len(), "", cx),
            "w" if m.control => self.edit(self.prev_word(at)..at, "", cx),
            "v" if clip => self.paste(cx),
            "insert" if m.shift && !mac => self.paste(cx),
            "c" if clip => cx.write_to_clipboard(ClipboardItem::new_string(self.text.clone())),
            // Printable keys arrive through the IME.
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

/// Start of the word before `at`, skipping spaces first, as Alt+Left does.
fn prev_word(text: &str, at: usize) -> usize {
    let before = text[..at].trim_end();
    before.rfind(char::is_whitespace).map_or(0, |i| i + 1)
}

/// End of the word after `at`, skipping spaces first, as Alt+Right does.
fn next_word(text: &str, at: usize) -> usize {
    let rest = &text[at..];
    let skipped = rest.len() - rest.trim_start().len();
    rest[skipped..].find(char::is_whitespace).map_or(text.len(), |i| at + skipped + i)
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = self.colors;
        let focused = self.focus.is_focused(window);
        let caret = || div().flex_none().w(px(1.5)).h(px(18.0)).when(focused, |d| d.bg(colors.caret));
        let (before, after) = self.text.split_at(self.caret);
        let empty = self.text.is_empty() && self.preedit.is_none();

        let focus = self.focus.clone();
        let entity = cx.entity();
        let bounds = self.bounds.clone();
        let input_handler = canvas(
            move |b, _, _| b,
            move |b, _, window, cx| {
                bounds.set(Some(b));
                window.handle_input(&focus, ElementInputHandler::new(b, entity), cx);
            },
        )
        .absolute()
        .size_full();

        div()
            .id("text-input")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|this, _: &actions::Copy, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(this.text.clone()))))
            .on_action(cx.listener(|this, _: &actions::Paste, _, cx| this.paste(cx)))
            .relative()
            .flex()
            .flex_1()
            .items_center()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_color(colors.text)
            .when(empty, |d| d.child(caret()).child(div().text_color(colors.placeholder).child(self.placeholder.clone())))
            .when(!empty, |d| {
                d.child(before.to_string())
                    .children(self.preedit.clone().map(|p| div().underline().child(p)))
                    .child(caret())
                    .child(after.to_string())
            })
            .child(input_handler)
    }
}

// Like a pane, the IME is only told about the composition; the value itself is
// edited by the keys above and by committed text.
impl EntityInputHandler for TextInput {
    fn text_for_range(&mut self, _: Range<usize>, _: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let len = self.preedit.as_ref().map_or(0, |t| t.encode_utf16().count());
        Some(UTF16Selection { range: len..len, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.preedit.as_ref().map(|t| 0..t.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.preedit = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.preedit = None;
        // Control characters arrive here too (Enter as "\r" on some layouts); the keys
        // above handle those.
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if !text.is_empty() {
            let at = self.caret;
            self.edit(at..at, &text, cx);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preedit = (!text.is_empty()).then(|| text.to_string());
        cx.notify();
    }

    fn bounds_for_range(&mut self, _: Range<usize>, _: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        self.bounds.get()
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_motion() {
        let t = "새 탭  열기";
        assert_eq!(prev_word(t, t.len()), "새 탭  ".len());
        assert_eq!(prev_word(t, "새 탭  ".len()), "새 ".len());
        assert_eq!(next_word(t, "새".len()), "새 탭".len());
        assert_eq!(next_word(t, "새 탭".len()), t.len());
    }
}
