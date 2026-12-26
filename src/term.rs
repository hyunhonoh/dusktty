//! The terminal view: libghostty-vt holds the screen state, GPUI draws it.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    fill, outline, point, px, relative, size, App, Bounds, BorderStyle, ClipboardItem, Context,
    AnyElement, ElementId, ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, Font,
    FontStyle, FontWeight, GlobalElementId, Hsla, InspectorElementId, IntoElement, KeyDownEvent,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render,
    ScrollDelta, ScrollWheelEvent, ShapedLine, Style, Subscription, TextRun, UTF16Selection, UnderlineStyle,
    StrikethroughStyle, Window, div, prelude::*, PromptButton, PromptLevel,
};
use libghostty_vt::color::{Palette, PaletteIndex, Rgb};
use libghostty_vt::effect::ClipboardMime;
use libghostty_vt::fmt::{Format, Formatter};
use libghostty_vt::focus;
use libghostty_vt::grid_ref::GridRef;
use libghostty_vt::key::{self, Key};
use libghostty_vt::mode::Mode as TermMode;
use libghostty_vt::mouse;
use libghostty_vt::paste;
use libghostty_vt::point::{Coordinate, Point as GridPoint, Space};
use libghostty_vt::render::{CellIterator, ImageLayer, RenderState, RowIterator};
use libghostty_vt::screen::{CellWide, Screen};
use libghostty_vt::search::{MatchBuffer, Search, Status as SearchStatus};
use libghostty_vt::selection::Selection;
use libghostty_vt::style::Underline;
use libghostty_vt::terminal::{CursorStyle, ScrollViewport};
use libghostty_vt::Terminal;
use tokio::sync::{mpsc, oneshot};

use crate::echo::MouseEcho;
use crate::actions;
use crate::config::{Config, CursorShape, Padding};
use crate::images::{Images, Placement};
use crate::input::{InputEvent, TextInput};
use crate::lang::t;
use crate::links;
use crate::ui::{self, Ui};
use crate::backend::{Cmd, Event, Size};

/// How long the cursor stays on, and off, when it blinks.
const BLINK: Duration = Duration::from_millis(600);
/// Output taken from the shell at a time, and the longest it may be fed to the terminal
/// before the window gets a turn to draw and take keys. A flood of output fed all at
/// once would hold the frame, and Cmd+W with it.
const FRAME_BYTES: usize = 256 * 1024;
const FRAME_TIME: Duration = Duration::from_millis(8);
const FRAME_PAUSE: Duration = Duration::from_millis(4);
/// Fed in pieces this big, so the time limit is checked often enough.
const SLICE: usize = 16 * 1024;
/// How often a busy pane says in the log where its time went.
const LOAD_EVERY: Duration = Duration::from_secs(5);

/// Where a pane's time went: taking output, and drawing it. Logged while the pane is
/// busy (counts and times only, never what is on screen).
#[derive(Default)]
struct Load {
    since: Option<Instant>,
    bytes: usize,
    feeding: Duration,
    frames: u32,
    reading: Duration,
    shaping: Duration,
    worst: Duration,
    pieces: usize,
}

impl Load {
    fn fed(&mut self, bytes: usize, took: Duration) {
        self.since.get_or_insert_with(Instant::now);
        self.bytes += bytes;
        self.feeding += took;
    }

    /// One frame drawn: `reading` the screen, `shaping` its `pieces` of text.
    fn frame(&mut self, reading: Duration, shaping: Duration, pieces: usize) {
        let since = *self.since.get_or_insert_with(Instant::now);
        self.frames += 1;
        self.reading += reading;
        self.shaping += shaping;
        self.worst = self.worst.max(reading + shaping);
        self.pieces = self.pieces.max(pieces);
        if since.elapsed() < LOAD_EVERY {
            return;
        }
        let ms = |d: Duration| d.as_millis();
        if self.frames >= 60 || self.feeding + self.reading + self.shaping >= Duration::from_millis(500) {
            crate::log::log!(
                "busy pane, last {} s: {} KB in, taking it {} ms; {} frames, reading the screen {} ms, text {} ms, worst frame {} ms, up to {} pieces of text",
                since.elapsed().as_secs(),
                self.bytes / 1024,
                ms(self.feeding),
                self.frames,
                ms(self.reading),
                ms(self.shaping),
                ms(self.worst),
                self.pieces,
            );
        }
        *self = Load::default();
    }
}

/// What a full-screen program turns on and must turn off again: mouse reports, focus
/// reports, synchronized output, a hidden cursor, application cursor keys and keypad,
/// Kitty keyboard flags (the alternate screen is handled where this is sent). Left on by a program that died, the
/// shell gets mouse reports as text (`49M35;50M`) and keys it can't read.
/// Bracketed paste is left alone: the shell turns that on for itself.
const PROGRAM_LEFTOVERS_OFF: &str = "\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?1016l\
    \x1b[?1004l\x1b[?2026l\x1b[?25h\x1b[?1l\x1b>\x1b[=0;1u\x1b[>4;0m";

/// What a full-screen program that died also leaves, once it is known that one did:
/// a scroll region that keeps the shell in part of the screen (tmux), origin mode,
/// margins, insert mode, no line wrap, line-drawing characters. Not at every
/// program's end: `tput rmam` is meant to last. The cursor stays where it is, though
/// resetting the region sends it to the top.
fn screen_leftovers_off(term: &Terminal) -> String {
    let (x, y) = (term.cursor_x().unwrap_or(0) + 1, term.cursor_y().unwrap_or(0) + 1);
    format!("\x1b[?6l\x1b[?69l\x1b[r\x1b[4l\x1b[?7h\x1b(B\x0f\x1b[{y};{x}H")
}

/// Resets the terminal by hand. Off the alternate screen, the line the shell was on
/// (its prompt and what is typed) comes along, on a line of its own: the shell goes on
/// editing it there.
fn reset_by_hand(term: &mut Terminal) {
    let line = (term.active_screen().ok() == Some(Screen::Alternate)).then(|| text_before_cursor(term, usize::MAX));
    if line.is_some() {
        term.vt_write(b"\x1b[?1049l");
    }
    term.vt_write(PROGRAM_LEFTOVERS_OFF.as_bytes());
    let screen = screen_leftovers_off(term);
    term.vt_write(screen.as_bytes());
    if let Some(line) = line {
        term.vt_write(format!("\x1b[0m\r\n{line}").as_bytes());
    }
}

fn output_len(event: &Event) -> usize {
    match event {
        Event::Output(bytes) => bytes.len(),
        _ => 0,
    }
}

enum Mode {
    Session,
    /// dusktty is reading a line (login name, password, host key answer) itself.
    Prompt { echo: bool, line: String, reply: oneshot::Sender<Option<String>> },
    /// The shell is gone. `reconnect`: it was a connection that dropped, and Enter
    /// connects again rather than closing the pane.
    Closed { reconnect: bool },
}

/// What a pane tells the workspace around it.
pub enum PaneEvent {
    TitleChanged,
    /// The program rang the bell.
    Bell,
    /// The program asked for a desktop notification (OSC 9 or OSC 777).
    Notify { title: String, body: String },
    /// Output came while the pane was out of sight (its tab not shown); said once
    /// until it is shown again.
    Activity,
    /// The session is over: remove this pane.
    Close,
    /// Enter after a dropped connection: connect again in this pane.
    Reconnect,
    /// Something was typed here while input goes to every pane of the tab.
    Typed(Typed),
    /// A selection made with the mouse went to the clipboard (`copy-on-select`).
    Copied,
}

/// What was typed in one pane, for the others of its tab while input goes to all of
/// them. Each pane encodes a key for its own program (vim's arrows aren't the
/// shell's), and pastes in its own way.
#[derive(Clone)]
pub enum Typed {
    Key(gpui::Keystroke),
    Bytes(Vec<u8>),
    Paste(String),
}

pub struct TermView {
    focus: FocusHandle,
    /// Set by the program with OSC 0/2; shown on the tab and the window.
    title: Option<String>,
    term: Terminal<'static, 'static>,
    render_state: RenderState<'static>,
    rows: RowIterator<'static>,
    cells: CellIterator<'static>,
    key_encoder: key::Encoder<'static>,
    key_event: key::Event<'static>,
    mouse_encoder: mouse::Encoder<'static>,
    mouse_event: mouse::Event<'static>,
    /// A button press went to the program, so its release must follow it there.
    mouse_forwarded: bool,
    /// Whether a shell is typing the mouse reports out instead.
    mouse_echo: MouseEcho,
    // Filled by terminal callbacks during `vt_write`, drained right after.
    replies: Rc<RefCell<Vec<u8>>>,
    clipboard: Rc<RefCell<Option<String>>>,
    title_changed: Rc<Cell<bool>>,
    bell: Rc<Cell<bool>>,
    notifications: Rc<RefCell<Vec<(String, String)>>>,
    /// Whether the pane's tab is the one shown, and whether output since it was
    /// hidden has been reported.
    shown: bool,
    activity_reported: bool,
    /// The link under the pointer while Cmd is held: drawn underlined, opened on click.
    hover_link: Option<Link>,
    cmds: mpsc::UnboundedSender<Cmd>,
    mode: Mode,
    closed_at: Option<Instant>,
    font: Font,
    font_size: Pixels,
    background: Rgb,
    cursor_text: Option<Rgb>,
    selection: Option<(Rgb, Option<Rgb>)>,
    /// Search matches other than the selected one: background and text.
    match_colors: (Rgb, Rgb),
    /// `minimum-contrast`: text never closer to its background than this (1 = off).
    minimum_contrast: f32,
    ui: Ui,
    find: Option<FindBar>,
    /// The terminal's own 256 colors, under the theme's.
    base_palette: Palette,
    padding: Padding,
    padding_balance: bool,
    copy_on_select: bool,
    paste_protection: bool,
    /// The default cursor and the font last applied, so a settings change that
    /// leaves them alone doesn't write into the screen of a running program.
    applied_cursor: Option<(CursorShape, bool)>,
    applied_font: Option<String>,
    hide_mouse_while_typing: bool,
    opacity: f32,
    /// The cursor asks to blink (the default, or the program said so) ...
    cursor_blinks: bool,
    /// ... and this is its phase.
    blink_on: bool,
    size: Option<Size>,
    /// IME composition text, drawn at the cursor until committed.
    preedit: Option<String>,
    /// Where the cursor cell was last drawn, for placing the IME candidate window.
    cursor_bounds: Option<Bounds<Pixels>>,
    grid: Option<Grid>,
    selecting: Option<Coordinate>,
    scroll_remainder: f32,
    /// Whether the program was last told typing goes here (focus reports, mode 1004).
    focus_reported: bool,
    /// The shell runs in Windows' pseudo console (`Event::Conpty`). It turns the keys
    /// it reads into Windows key presses and drops those it can't read, so they go to
    /// it as plain xterm keys even when a program asks for the kitty keyboard protocol
    /// or modifyOtherKeys (Claude Code in herdr over ssh: Backspace and Enter did
    /// nothing). WSL shells go around it through the relay when they can.
    conpty: bool,
    /// What is typed here goes to the other panes of the tab too.
    broadcast: bool,
    /// Pictures from the program (Kitty graphics), as textures.
    images: Images,
    /// When a playing animation's next frame is due, and the wait for it.
    image_frame_due: Option<u64>,
    image_timer: Option<gpui::Task<()>>,
    load: Load,
    _subscriptions: Vec<Subscription>,
}

/// Scrollback search (Cmd+F). The selected match is the terminal's selection, so it
/// is drawn and copied like one; the other matches on screen are highlighted.
struct FindBar {
    input: Entity<TextInput>,
    search: Search<'static>,
    buffer: MatchBuffer,
    /// Which match is selected, 0 being the newest.
    selected: Option<usize>,
    total: usize,
    _events: Subscription,
}

#[derive(Clone, Copy)]
struct Grid {
    origin: Point<Pixels>,
    cell: gpui::Size<Pixels>,
    cols: u16,
    rows: u16,
}

impl TermView {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        events: mpsc::Receiver<Event>,
        cmds: mpsc::UnboundedSender<Cmd>,
        config: &Config,
    ) -> Self {
        let replies = Rc::new(RefCell::new(Vec::new()));
        let clipboard = Rc::new(RefCell::new(None));
        let title_changed = Rc::new(Cell::new(false));
        let bell = Rc::new(Cell::new(false));
        let notifications = Rc::new(RefCell::new(Vec::new()));

        let mut term = Terminal::new(80, 24).expect("terminal");
        let base_palette = term.default_color_palette().expect("palette");
        term.on_pty_write({
            let replies = replies.clone();
            move |_, data| replies.borrow_mut().extend_from_slice(data)
        })
        .and_then(|t| {
            t.on_title_changed({
                let title_changed = title_changed.clone();
                move |_| title_changed.set(true)
            })
        })
        .and_then(|t| {
            t.on_bell({
                let bell = bell.clone();
                move |_| bell.set(true)
            })
        })
        .and_then(|t| {
            t.on_desktop_notification({
                let notifications = notifications.clone();
                move |_, n| {
                    let text = |b: &[u8]| String::from_utf8_lossy(b).chars().filter(|c| !c.is_control()).take(200).collect();
                    notifications.borrow_mut().push((text(n.title()), text(n.body())));
                }
            })
        })
        .and_then(|t| {
            // OSC 52: the server asks us to put text on the local clipboard.
            t.on_clipboard_write({
                let clipboard = clipboard.clone();
                move |_, write| {
                    let text = write
                        .contents()
                        .find(|c| c.mime.starts_with(b"text/plain"))
                        .map(|c| String::from_utf8_lossy(c.data).into_owned());
                    if let Some(text) = text {
                        *clipboard.borrow_mut() = Some(text);
                    }
                    write.reply(Ok(())).finish();
                }
            })
        })
        .expect("callbacks");

        let focus = cx.focus_handle();
        let subscriptions = vec![
            cx.on_focus(&focus, window, |view, window, _| view.report_focus(window)),
            cx.on_blur(&focus, window, |view, window, _| view.report_focus(window)),
            cx.observe_window_activation(window, |view, window, _| view.report_focus(window)),
        ];

        Self::listen(events, window, cx);

        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(BLINK).await;
            let alive = this.update(cx, |view, cx| {
                if view.cursor_blinks && view.focus_reported {
                    view.blink_on = !view.blink_on;
                    cx.notify();
                } else if !view.blink_on {
                    view.blink_on = true;
                    cx.notify();
                }
            });
            if alive.is_err() {
                break;
            }
        })
        .detach();

        let mut view = TermView {
            focus,
            title: None,
            term,
            render_state: RenderState::new().expect("render state"),
            rows: RowIterator::new().expect("rows"),
            cells: CellIterator::new().expect("cells"),
            key_encoder: key::Encoder::new().expect("key encoder"),
            key_event: key::Event::new().expect("key event"),
            mouse_encoder: mouse::Encoder::new().expect("mouse encoder"),
            mouse_event: mouse::Event::new().expect("mouse event"),
            mouse_forwarded: false,
            mouse_echo: MouseEcho::default(),
            replies,
            clipboard,
            title_changed,
            bell,
            notifications,
            shown: true,
            activity_reported: false,
            hover_link: None,
            cmds,
            mode: Mode::Session,
            closed_at: None,
            font: gpui::font(""),
            font_size: px(config.font_size),
            background: config.background,
            cursor_text: config.cursor_text,
            selection: config.selection_background.map(|bg| (bg, config.selection_foreground)),
            match_colors: (ui::palette(config, 3).unwrap_or(Rgb { r: 0xe0, g: 0xaf, b: 0x68 }), config.background),
            minimum_contrast: config.minimum_contrast,
            ui: Ui::new(config),
            find: None,
            base_palette,
            padding: config.padding,
            padding_balance: config.padding_balance,
            copy_on_select: config.copy_on_select,
            paste_protection: config.paste_protection,
            applied_cursor: None,
            applied_font: None,
            hide_mouse_while_typing: config.mouse_hide_while_typing,
            opacity: config.background_opacity,
            cursor_blinks: false,
            blink_on: true,
            size: None,
            preedit: None,
            cursor_bounds: None,
            grid: None,
            selecting: None,
            scroll_remainder: 0.0,
            focus_reported: false,
            conpty: false,
            broadcast: false,
            images: Images::new(),
            image_frame_due: None,
            image_timer: None,
            load: Load::default(),
            _subscriptions: subscriptions,
        };
        view.apply_config(window, config, cx);
        view
    }

    /// Takes what the shell sends, a frame's worth at a time, until it stops.
    fn listen(mut events: mpsc::Receiver<Event>, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let mut queue = VecDeque::new();

            loop {
                if queue.is_empty() {
                    match events.recv().await {
                        Some(event) => queue.push_back(event),
                        None => break,
                    }
                }
                let mut waiting: usize = queue.iter().map(output_len).sum();
                while waiting < FRAME_BYTES {
                    match events.try_recv() {
                        Ok(event) => {
                            waiting += output_len(&event);
                            queue.push_back(event);
                        }
                        Err(_) => break,
                    }
                }
                let alive = this.update(cx, |view, cx| {
                    view.drain(&mut queue, cx);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
                if crate::gpu::software() {
                    // Drawn on the CPU: what comes meanwhile waits for the next frame.
                    cx.background_executor().timer(crate::gpu::FRAME).await;
                } else if !queue.is_empty() || waiting >= FRAME_BYTES {
                    // More is coming: let the window draw and take keys first.
                    cx.background_executor().timer(FRAME_PAUSE).await;
                }
            }
        })
        .detach();


    }

    /// A new shell for this pane after the old one's connection dropped. The screen
    /// and scrollback stay; the new shell is sized to the pane right away.
    pub fn reattach(&mut self, events: mpsc::Receiver<Event>, cmds: mpsc::UnboundedSender<Cmd>, window: &mut Window, cx: &mut Context<Self>) {
        self.cmds = cmds;
        self.mode = Mode::Session;
        self.closed_at = None;
        if let Some(size) = self.size {
            let _ = self.cmds.send(Cmd::Resize(size));
        }
        Self::listen(events, window, cx);
        cx.notify();
    }

    /// Everything the settings decide, again: when the pane is made, and whenever
    /// they change (the settings window, a theme tried in the palette, light/dark).
    pub fn apply_config(&mut self, window: &Window, config: &Config, cx: &mut Context<Self>) {
        let term = &mut self.term;
        let _ = term.set_scrollback_max_lines(Some(config.scrollback_lines));
        let _ = term.set_kitty_image_storage_limit(Some(config.image_storage_limit));
        if let Some(bytes) = config.scrollback_bytes {
            let _ = term.set_scrollback_max_bytes(Some(bytes));
        }
        let _ = term
            .set_default_fg_color(Some(config.foreground))
            .and_then(|t| t.set_default_bg_color(Some(config.background)))
            .and_then(|t| t.set_default_cursor_color(Some(config.cursor)));
        let mut palette = self.base_palette;
        for &(index, color) in &config.palette {
            palette.set(PaletteIndex(index), color);
        }
        let _ = term.set_default_color_palette(Some(palette));
        let shape = match config.cursor_style {
            CursorShape::Block => CursorStyle::Block,
            CursorShape::Bar => CursorStyle::Bar,
            CursorShape::Underline => CursorStyle::Underline,
            CursorShape::BlockHollow => CursorStyle::BlockHollow,
        };
        let _ = term.set_default_cursor_style(Some(shape)).and_then(|t| t.set_default_cursor_blink(Some(config.cursor_blink)));
        // Back to the default shape, only when that default changed: a running
        // program (vim's bar in insert mode) keeps its own through other changes.
        let cursor = (config.cursor_style, config.cursor_blink);
        if self.applied_cursor != Some(cursor) {
            self.applied_cursor = Some(cursor);
            self.show("\x1b[0 q");
        }
        // Looked up (and a missing font said, in the terminal) only when it changed.
        if self.applied_font.as_deref() != Some(config.font.as_str()) {
            self.applied_font = Some(config.font.clone());
            let family = font_family(window, &config.font, &mut self.term);
            self.font = Font { family: family.into(), ..gpui::font("") };
        }
        self.font_size = px(config.font_size);
        self.background = config.background;
        self.cursor_text = config.cursor_text;
        self.selection = config.selection_background.map(|bg| (bg, config.selection_foreground));
        self.match_colors = (ui::palette(config, 3).unwrap_or(Rgb { r: 0xe0, g: 0xaf, b: 0x68 }), config.background);
        self.minimum_contrast = config.minimum_contrast;
        self.ui = Ui::new(config);
        self.padding = config.padding;
        self.padding_balance = config.padding_balance;
        self.copy_on_select = config.copy_on_select;
        self.paste_protection = config.paste_protection;
        self.hide_mouse_while_typing = config.mouse_hide_while_typing;
        self.opacity = config.background_opacity;
        cx.notify();
    }

    /// The folder the shell last reported (OSC 7), if it is on this machine.
    pub fn reported_cwd(&self) -> Option<PathBuf> {
        let reported = std::str::from_utf8(self.term.pwd().ok()?).ok()?;
        let path = match reported.strip_prefix("file://") {
            Some(rest) => {
                let (host, path) = rest.split_at(rest.find('/')?);
                if !is_this_host(host) {
                    return None;
                }
                let path = percent_decode(path);
                // `/C:/Users/me` on Windows.
                match path.strip_prefix('/') {
                    Some(rest) if cfg!(windows) && rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
                    _ => path,
                }
            }
            None => reported.to_string(),
        };
        Some(PathBuf::from(path)).filter(|p| p.is_absolute() && p.is_dir())
    }

    /// The folder the shell last reported (OSC 7) on whatever machine it is: for a
    /// remote pane, where dropped files go.
    pub fn reported_path(&self) -> Option<String> {
        let reported = std::str::from_utf8(self.term.pwd().ok()?).ok()?;
        let path = match reported.strip_prefix("file://") {
            Some(rest) => percent_decode(&rest[rest.find('/')?..]),
            None => reported.to_string(),
        };
        path.starts_with('/').then_some(path)
    }

    /// Whether the shell reported a Linux folder on this machine (OSC 7): WSL, as
    /// Git Bash's `/c/Users` and folders of other machines don't count.
    pub fn reports_wsl_folder(&self) -> bool {
        let Some(reported) = self.term.pwd().ok().and_then(|p| std::str::from_utf8(p).ok()) else { return false };
        let Some(rest) = reported.strip_prefix("file://") else { return false };
        let Some(at) = rest.find('/') else { return false };
        let (host, path) = rest.split_at(at);
        let first = path[1..].split('/').next().unwrap_or_default();
        let drive = first.len() == 1 || first.ends_with(':');
        is_this_host(host) && !drive
    }

    /// Tells a program that asked (mode 1004) when typing starts or stops going to it:
    /// this pane focused in the active window, or not.
    fn report_focus(&mut self, window: &Window) {
        let focused = self.focus.is_focused(window) && window.is_window_active();
        if focused == self.focus_reported {
            return;
        }
        self.focus_reported = focused;
        if !matches!(self.mode, Mode::Session) || !self.term.mode(TermMode::FOCUS_EVENT).unwrap_or(false) {
            return;
        }
        let event = if focused { focus::Event::Gained } else { focus::Event::Lost };
        let mut buf = [0; 8];
        if let Ok(n) = event.encode(&mut buf) {
            let _ = self.cmds.send(Cmd::Input(buf[..n].to_vec()));
        }
    }

    /// Opens the find bar, or puts typing back in it.
    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let Ok(search) = Search::new(&self.term) else { return };
            let ui = self.ui;
            let input = cx.new(|cx| TextInput::new(cx, t!("find.placeholder"), ui.input()));
            let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| this.find_event(event, window, cx));
            self.find = Some(FindBar { input, search, buffer: MatchBuffer::new(), selected: None, total: 0, _events: events });
        }
        if let Some(find) = &self.find {
            window.focus(&find.input.focus_handle(cx));
        }
        cx.notify();
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        let _ = self.term.set_selection(None);
        window.focus(&self.focus);
        cx.notify();
    }

    fn find_event(&mut self, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            InputEvent::Changed => {
                let Some(find) = &mut self.find else { return };
                let needle = find.input.read(cx).text().to_string();
                let _ = find.search.set_needle(&mut self.term, needle.as_bytes());
                let _ = find.search.run(&self.term);
                find.total = find.search.total_matches().unwrap_or(0);
                find.selected = None;
                let _ = self.term.set_selection(None);
                // Jump to the newest match while typing, as find bars do.
                if !needle.is_empty() {
                    self.find_step(true);
                }
            }
            InputEvent::Submit { shift } => self.find_step(!shift),
            // Up goes up the screen, to older matches.
            InputEvent::Up => self.find_step(true),
            InputEvent::Down => self.find_step(false),
            InputEvent::Cancel => return self.close_search(window, cx),
        }
        cx.notify();
    }

    /// The next match toward older output, or toward newer; both wrap around.
    fn find_step(&mut self, older: bool) {
        let Some(find) = &mut self.find else { return };
        let found = if older { find.search.select_next(&self.term) } else { find.search.select_prev(&self.term) };
        if let Ok(Some(m)) = found {
            find.selected = m.index().ok();
            if let Ok(selection) = m.selection() {
                let _ = self.term.set_selection(Some(selection));
            }
        }
    }

    /// Search matches in view as (row, first column, last column), one per row they cover.
    fn search_hits(&mut self) -> Vec<(u16, u16, u16)> {
        let mut hits = Vec::new();
        let cols = self.grid.map_or(0, |g| g.cols);
        let Some(find) = &mut self.find else { return hits };
        // Catch up with new output a bounded amount per frame.
        let _ = find.search.feed(&self.term);
        for _ in 0..64 {
            match find.search.tick() {
                Ok(SearchStatus::Running) => {}
                Ok(SearchStatus::FeedRequired) => {
                    let _ = find.search.feed(&self.term);
                }
                _ => break,
            }
        }
        find.total = find.search.total_matches().unwrap_or(find.total);
        let Ok(matches) = find.search.viewport_matches(&self.term, &mut find.buffer) else { return hits };
        for m in matches {
            let point = |r| self.term.point_from_grid_ref(r, Space::Viewport).ok().flatten();
            let (Some(start), Some(end)) = (point(m.start()), point(m.end())) else { continue };
            for row in start.y..=end.y {
                let first = if row == start.y { start.x } else { 0 };
                let last = if row == end.y { end.x } else { cols.saturating_sub(1) };
                hits.push((row as u16, first, last));
            }
        }
        hits
    }

    fn find_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let ui = self.ui;
        let count = match (find.input.read(cx).text().is_empty(), find.total, find.selected) {
            (true, _, _) => String::new(),
            (false, 0, _) => t!("find.none").into(),
            (false, total, Some(i)) => format!("{} / {total}", i + 1),
            (false, total, None) => total.to_string(),
        };
        let button = |id: &'static str, label: &'static str| {
            div().id(id).px(px(5.)).rounded(px(5.)).text_color(ui.dim).hover(|s| s.bg(ui.soft).text_color(ui.text)).child(label)
        };
        Some(
            div()
                .absolute()
                .top(px(8.))
                .right(px(12.))
                .w(px(320.))
                .h(px(36.))
                .flex()
                .items_center()
                .gap(px(6.))
                .pl(px(12.))
                .pr(px(6.))
                .bg(ui.surface)
                .border_1()
                .border_color(ui.border)
                .rounded(px(9.))
                .shadow_md()
                .text_sm()
                // Clicks here are for the bar, not a selection in the terminal under it.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(find.input.clone())
                .child(div().flex_none().text_xs().text_color(ui.dim).child(count))
                .child(button("find-older", "↑").on_click(cx.listener(|this, _, _, cx| {
                    this.find_step(true);
                    cx.notify();
                })))
                .child(button("find-newer", "↓").on_click(cx.listener(|this, _, _, cx| {
                    this.find_step(false);
                    cx.notify();
                })))
                .child(button("find-close", "✕").on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx))))
                .into_any_element(),
        )
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref().filter(|t| !t.is_empty())
    }

    /// The area the terminal grid was last laid out in, for moving between panes.
    pub fn grid_bounds(&self) -> Option<Bounds<Pixels>> {
        let g = self.grid?;
        Some(Bounds::new(g.origin, size(g.cell.width * g.cols as f32, g.cell.height * g.rows as f32)))
    }

    fn handle_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Output(bytes) => self.feed(&bytes, cx),
            Event::Notice(text) => self.notice(&text),
            Event::Prompt { text, echo, reply } => {
                self.show(&text);
                self.mode = Mode::Prompt { echo, line: String::new(), reply };
            }
            Event::Closed(reason) => self.close(&reason, t!("pane.enter_close"), false),
            Event::Disconnected(reason) => self.close(&reason, t!("pane.enter_reconnect"), true),
            Event::Exited => cx.emit(PaneEvent::Close),
            Event::ProgramEnded => self.leftovers_off(),
            Event::Conpty => self.conpty = true,
        }
    }

    /// What a program left on that nobody is there to turn off: mouse reports, a
    /// hidden cursor, the alternate screen.
    fn leftovers_off(&mut self) {
        // Leaving the alternate screen also restores the saved cursor, so on the
        // normal screen it would throw the cursor to the top (between the commands
        // of `a; b`, the shell is in front for a moment).
        let alternate = self.term.active_screen().ok() == Some(Screen::Alternate);
        let died = alternate || self.term.is_mouse_tracking().unwrap_or(false);
        if died {
            crate::log::log!("a program ended leaving the alternate screen or mouse reports on: turned off");
        }
        if alternate {
            self.show("\x1b[?1049l");
        }
        self.show(PROGRAM_LEFTOVERS_OFF);
        if died {
            let screen = screen_leftovers_off(&self.term);
            self.show(&screen);
        }
    }

    /// Turns the mouse off when what comes back shows a shell is getting it: a program
    /// died behind another one (an ssh inside an ssh), so no `ProgramEnded` came. The
    /// screen stays as it is: the shell has drawn its prompt on it by now.
    fn watch_mouse_echo(&mut self, bytes: &[u8]) {
        if !self.term.is_mouse_tracking().unwrap_or(false) {
            self.mouse_echo.reset();
            return;
        }
        let term = &self.term;
        let before_cursor = |n: usize| text_before_cursor(term, n);
        let Some(echoed) = self.mouse_echo.output(bytes, Instant::now(), before_cursor) else { return };
        crate::log::log!("mouse reports came back as text: mouse reports turned off");
        self.show(PROGRAM_LEFTOVERS_OFF);
        let screen = screen_leftovers_off(&self.term);
        self.show(&screen);
        if echoed.erase > 0 {
            let _ = self.cmds.send(Cmd::Input(vec![0x7f; echoed.erase]));
        }
    }

    /// The shell is gone; the pane stays to say why.
    fn close(&mut self, reason: &str, keys: &str, reconnect: bool) {
        // Whatever ran there can't turn its modes off any more.
        self.leftovers_off();
        // Enter, not any key: someone in the middle of typing gets to read this.
        self.notice(reason);
        self.notice(keys);
        let _ = self.term.scroll_viewport(ScrollViewport::Bottom);
        self.mode = Mode::Closed { reconnect };
        self.closed_at = Some(Instant::now());
    }

    /// Queued events, for at most a frame's time; the rest waits for the next turn.
    fn drain(&mut self, queue: &mut VecDeque<Event>, cx: &mut Context<Self>) {
        let started = Instant::now();
        while let Some(event) = queue.pop_front() {
            let Event::Output(mut bytes) = event else {
                self.handle_event(event, cx);
                continue;
            };
            let mut at = 0;
            while at < bytes.len() {
                let end = (at + SLICE).min(bytes.len());
                let fed = Instant::now();
                self.feed(&bytes[at..end], cx);
                self.load.fed(end - at, fed.elapsed());
                at = end;
                if started.elapsed() >= FRAME_TIME && at < bytes.len() {
                    bytes.drain(..at);
                    queue.push_front(Event::Output(bytes));
                    return;
                }
            }
            if started.elapsed() >= FRAME_TIME {
                return;
            }
        }
    }

    /// Shell output into the terminal, then whatever the terminal wants sent back.
    fn feed(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        FIRST_OUTPUT.call_once(|| crate::log::log!("first output from a shell"));
        self.term.vt_write(bytes);
        self.flush_replies();
        self.watch_mouse_echo(bytes);
        if let Some(text) = self.clipboard.borrow_mut().take() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        if self.title_changed.replace(false) {
            if let Ok(title) = self.term.title() {
                self.title = Some(String::from_utf8_lossy(title).into_owned());
                cx.emit(PaneEvent::TitleChanged);
            }
        }
        if self.bell.replace(false) {
            cx.emit(PaneEvent::Bell);
        }
        for (title, body) in std::mem::take(&mut *self.notifications.borrow_mut()) {
            cx.emit(PaneEvent::Notify { title, body });
        }
        if !self.shown && !self.activity_reported {
            self.activity_reported = true;
            cx.emit(PaneEvent::Activity);
        }
        // What is under the pointer may have moved.
        self.hover_link = None;
    }

    /// Whether the pane's tab is shown; output while it isn't is reported once.
    pub fn set_shown(&mut self, shown: bool) {
        self.shown = shown;
        if shown {
            self.activity_reported = false;
        }
    }

    /// Whether dusktty itself is reading a password here (an SSH login).
    pub fn reading_password(&self) -> bool {
        matches!(self.mode, Mode::Prompt { echo: false, .. })
    }

    fn flush_replies(&mut self) {
        let bytes = std::mem::take(&mut *self.replies.borrow_mut());
        if !bytes.is_empty() {
            let _ = self.cmds.send(Cmd::Input(bytes));
        }
    }

    /// Local text (not from the server) written straight into the screen.
    fn show(&mut self, text: &str) {
        self.term.vt_write(text.replace("\r\n", "\n").replace('\n', "\r\n").as_bytes());
        // Callbacks may have queued replies (e.g. to a query in the text); they are
        // meant for a server, and none is listening for dusktty's own text.
        self.replies.borrow_mut().clear();
    }

    pub fn notice(&mut self, text: &str) {
        // On a line of its own, without a blank one before it when already at a line's start.
        let new_line = if self.term.cursor_x().unwrap_or(1) == 0 { "" } else { "\r\n" };
        self.show(&format!("{new_line}\x1b[2m[dusktty] {text}\x1b[0m\r\n"));
    }

    /// Cmd+K: the screen and the scrollback cleared, and the shell asked to draw its
    /// prompt again (Ctrl+L), as Ghostty's clear_screen. Not over a full-screen
    /// program, which owns the screen: `false` then, and the key goes to it.
    pub fn clear_screen(&mut self, cx: &mut Context<Self>) -> bool {
        if !matches!(self.mode, Mode::Session) || self.term.active_screen().ok() != Some(Screen::Primary) {
            return false;
        }
        self.show("\x1b[H\x1b[2J\x1b[3J");
        let _ = self.cmds.send(Cmd::Input(vec![0x0c]));
        cx.notify();
        true
    }

    /// Turns off by hand what a dead program left on, for when nothing noticed it die.
    /// Nothing is sent to the shell and the scrollback stays. `false` when no shell is
    /// running here.
    pub fn reset_modes(&mut self, cx: &mut Context<Self>) -> bool {
        if !matches!(self.mode, Mode::Session) {
            return false;
        }
        crate::log::log!("terminal modes reset by hand");
        reset_by_hand(&mut self.term);
        self.replies.borrow_mut().clear();
        self.mouse_echo.reset();
        self.mouse_forwarded = false;
        cx.notify();
        true
    }

    /// Bytes from a `keybind` text action, sent as if typed.
    /// Whether what is typed goes to the program (not a login prompt, not closed).
    pub fn in_session(&self) -> bool {
        matches!(self.mode, Mode::Session)
    }

    pub fn send_input(&mut self, bytes: Vec<u8>) {
        if matches!(self.mode, Mode::Session) {
            self.send(bytes);
        }
    }

    /// Lets the window forget this pane's pictures, as the pane is closed.
    pub fn drop_images(&mut self, window: &mut Window) {
        for texture in self.images.take_all() {
            let _ = window.drop_image(texture);
        }
    }

    /// Input goes to every pane of the tab, or stops doing so; the panes show it.
    pub fn set_broadcast(&mut self, on: bool, cx: &mut Context<Self>) {
        self.broadcast = on;
        cx.notify();
    }

    /// What was typed in another pane of the tab. Not into a password asked for
    /// here before the shell started (the built-in SSH login): that is this pane's.
    /// A paste comes already allowed: the pane it was typed in asked if it had to.
    pub fn typed_elsewhere(&mut self, typed: &Typed, cx: &mut Context<Self>) {
        if !matches!(self.mode, Mode::Session) {
            return;
        }
        match typed {
            Typed::Key(ks) => {
                if let Some(bytes) = self.encode_key(ks) {
                    self.send(bytes);
                }
            }
            Typed::Bytes(bytes) => self.send(bytes.clone()),
            Typed::Paste(text) => {
                self.paste_text(text, true);
            }
        }
        cx.notify();
    }

    /// The scrollback moves to the shell's prompt `delta` commands up (or down),
    /// where the shell marks its prompts (OSC 133, the shell integration). With no
    /// prompt that way it moves a page, as Ctrl+Shift+PgUp does in Windows Terminal.
    /// False on a full-screen program's screen, which has no scrollback.
    pub fn jump_to_prompt(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        if self.term.active_screen().ok() != Some(Screen::Primary) {
            return false;
        }
        let top = |term: &Terminal| term.scrollbar().map(|s| s.offset).ok();
        let before = top(&self.term);
        let _ = self.term.scroll_viewport(ScrollViewport::DeltaPrompt(delta));
        if top(&self.term) == before {
            let page = self.grid.map_or(1, |g| (g.rows as isize - 1).max(1));
            let _ = self.term.scroll_viewport(ScrollViewport::Delta(delta.signum() * page));
        }
        cx.notify();
        true
    }

    fn send(&mut self, bytes: Vec<u8>) {
        // Typing shows the cursor, and hides the mouse pointer if asked to.
        self.blink_on = true;
        if self.hide_mouse_while_typing {
            hide_pointer_until_moved();
        }
        let _ = self.term.scroll_viewport(ScrollViewport::Bottom);
        let _ = self.term.set_selection(None);
        let _ = self.cmds.send(Cmd::Input(bytes));
    }

    /// Committed text from the keyboard or IME.
    fn type_text(&mut self, text: &str) {
        match &mut self.mode {
            Mode::Session => self.send(text.as_bytes().to_vec()),
            Mode::Prompt { echo, line, .. } => {
                line.push_str(text);
                if *echo {
                    let text = text.to_string();
                    self.show(&text);
                }
            }
            Mode::Closed { .. } => {}
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Keys left over by the find bar's field bubble up to here; they aren't the shell's.
        if !self.focus.is_focused(window) {
            return;
        }
        let ks = &event.keystroke;
        if is_paste(ks) {
            self.paste(window, cx);
            cx.stop_propagation();
            return;
        }
        if is_copy(ks) {
            let _ = self.copy_selection(cx);
            cx.stop_propagation();
            return;
        }
        match &mut self.mode {
            Mode::Closed { reconnect } => {
                if matches!(ks.key.as_str(), "enter" | "escape") {
                    // An Enter already on its way when the session ended doesn't count.
                    if self.closed_at.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
                        cx.emit(if *reconnect && ks.key == "enter" { PaneEvent::Reconnect } else { PaneEvent::Close });
                    }
                } else if !self.scroll_key(ks) {
                    return;
                }
                cx.stop_propagation();
                cx.notify();
            }
            Mode::Prompt { echo, line, .. } => {
                let echo = *echo;
                match ks.key.as_str() {
                    "enter" => self.finish_prompt(true),
                    "escape" => self.finish_prompt(false),
                    "c" if ks.modifiers.control => self.finish_prompt(false),
                    "backspace" => {
                        if line.pop().is_some() && echo {
                            self.show("\x08 \x08");
                        }
                    }
                    _ => return, // printable keys arrive through the IME path
                }
                cx.stop_propagation();
                cx.notify();
            }
            Mode::Session => {
                if self.scroll_key(ks) {
                    cx.stop_propagation();
                    cx.notify();
                } else if let Some(bytes) = self.encode_key(ks) {
                    self.send(bytes);
                    if self.broadcast {
                        cx.emit(PaneEvent::Typed(Typed::Key(ks.clone())));
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }
        }
    }

    /// Shift+PageUp/PageDown page through the scrollback, as in PuTTY.
    /// Full-screen programs have none, so there the keys go to the program.
    fn scroll_key(&mut self, ks: &gpui::Keystroke) -> bool {
        let m = &ks.modifiers;
        if !m.shift || m.control || m.alt || m.platform || self.term.active_screen().ok() != Some(Screen::Primary) {
            return false;
        }
        let page = self.grid.map_or(1, |g| (g.rows as isize - 1).max(1));
        let delta = match ks.key.as_str() {
            "pageup" => -page,
            "pagedown" => page,
            _ => return false,
        };
        let _ = self.term.scroll_viewport(ScrollViewport::Delta(delta));
        true
    }

    /// Whether a shell is still running here (or logging in).
    pub fn is_live(&self) -> bool {
        !matches!(self.mode, Mode::Closed { .. })
    }

    /// Whether the screen of a ConPTY pane, where a program in WSL can't be seen from
    /// here, shows a full screen program rather than the shell's prompt.
    pub fn program_in_front(&self) -> bool {
        self.conpty && (self.term.is_mouse_tracking().unwrap_or(false) || self.term.active_screen().ok() == Some(Screen::Alternate))
    }

    pub fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        self.font_size = px(size);
        cx.notify();
    }

    fn finish_prompt(&mut self, accept: bool) {
        if let Mode::Prompt { line, reply, .. } = std::mem::replace(&mut self.mode, Mode::Session) {
            self.show("\r\n");
            let _ = reply.send(accept.then_some(line));
        }
    }

    /// Keys that don't produce text by themselves (Enter, arrows, Ctrl-C, ...),
    /// encoded the way the running program expects. Plain text goes through the IME.
    fn encode_key(&mut self, ks: &gpui::Keystroke) -> Option<Vec<u8>> {
        key_bytes(&self.term, &mut self.key_encoder, &mut self.key_event, ks, self.conpty)
    }


    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
        match &mut self.mode {
            Mode::Session => {
                // Windows clipboards end lines with CR LF; sent as is, each line
                // would be followed by an empty one.
                let text = text.replace("\r\n", "\n");
                // Lines a program doesn't take as one paste run as soon as they arrive
                // (`curl ... | sh` put on the clipboard by a web page or a server):
                // ask first, as Ghostty does (`clipboard-paste-protection`). Going to
                // every pane, it is asked here if it would be unsafe in any of them:
                // another may run a program without bracketed paste.
                let ask_for_all = self.broadcast && self.paste_protection && !paste::is_safe(&text);
                if !ask_for_all && self.paste_text(&text, !self.paste_protection) {
                    if self.broadcast {
                        cx.emit(PaneEvent::Typed(Typed::Paste(text)));
                    }
                    return cx.notify();
                }
                let preview: String = text.lines().take(3).collect::<Vec<_>>().join("\n");
                let lines = text.lines().count();
                let detail = if lines > 3 { format!("{preview}\n{}", t!("paste.more", count = lines)) } else { preview };
                let buttons = [PromptButton::Cancel(t!("common.cancel").into()), PromptButton::Other(t!("paste.paste").into())];
                let answer =
                    window.prompt(PromptLevel::Warning, t!("paste.question"), Some(&detail), &buttons, cx);
                cx.spawn(async move |this, cx| {
                    if answer.await == Ok(1) {
                        let _ = this.update(cx, |this, cx| {
                            this.paste_text(&text, true);
                            if this.broadcast {
                                cx.emit(PaneEvent::Typed(Typed::Paste(text)));
                            }
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Mode::Prompt { line, echo, .. } => {
                let text = text.lines().next().unwrap_or_default().to_string();
                line.push_str(&text);
                if *echo {
                    self.show(&text);
                }
            }
            Mode::Closed { .. } => {}
        }
        cx.notify();
    }

    /// Text into the program as a paste. `false` when it was held back for being
    /// unsafe to paste unasked (and `allow_unsafe` was not given).
    fn paste_text(&mut self, text: &str, allow_unsafe: bool) -> bool {
        let _ = self.term.scroll_viewport(ScrollViewport::Bottom);
        let mimes = [ClipboardMime::new(b"text/plain")];
        let options = paste::Options::new().with_allow_unsafe(allow_unsafe);
        let result = self.term.paste(options, &mimes, |_, out| out.write_all(text.as_bytes()));
        self.flush_replies();
        !matches!(result, Err(libghostty_vt::Error::Rejected))
    }

    /// The selection to the clipboard; whether there was one to copy.
    pub fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Ok(Some(selection)) = self.term.selection() else { return false };
        let bytes = Formatter::new(&self.term).and_then(|mut f| {
            f.set_format(Format::Plain)?.set_unwrap(true)?.set_trim(true)?.set_selection(Some(selection))?;
            f.format_alloc(None).map(|b| b.to_vec())
        });
        let Ok(bytes) = bytes else { return false };
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if text.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    /// Cmd+A: the screen and the scrollback, for Cmd+C.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        if let Ok(Some(selection)) = self.term.select_all() {
            let _ = self.term.set_selection(Some(selection));
        }
        cx.notify();
    }

    /// The link at a cell: one the program marked (OSC 8), else a web address in the
    /// text of the line, which may wrap over several rows.
    fn link_at(&self, at: Coordinate) -> Option<Link> {
        let grid = self.grid?;
        let cell_ref = |x: u16, y: u32| self.term.grid_ref(GridPoint::Viewport(Coordinate { x, y })).ok();
        if let Some(url) = cell_ref(at.x, at.y).and_then(|r| hyperlink(&r)) {
            // The cells of this row carrying the same link.
            let same = |x: u16| cell_ref(x, at.y).and_then(|r| hyperlink(&r)).as_deref() == Some(url.as_str());
            let mut first = at.x;
            while first > 0 && same(first - 1) {
                first -= 1;
            }
            let mut last = at.x;
            while last + 1 < grid.cols && same(last + 1) {
                last += 1;
            }
            return Some(Link { url, cells: vec![(at.y as u16, first, last)] });
        }
        let wrapped = |y: u32| cell_ref(0, y).and_then(|r| r.row().ok()).and_then(|row| row.is_wrapped().ok()).unwrap_or(false);
        let mut top = at.y;
        while top > 0 && wrapped(top - 1) {
            top -= 1;
        }
        let mut bottom = at.y;
        while bottom + 1 < grid.rows as u32 && wrapped(bottom) {
            bottom += 1;
        }
        // The line's characters, and the cells each one covers.
        let mut chars = Vec::new();
        let mut places: Vec<(u16, u16, u16)> = Vec::new();
        let mut clicked = 0;
        for y in top..=bottom {
            for x in 0..grid.cols {
                let Some(r) = cell_ref(x, y) else { continue };
                let wide = r.cell().and_then(|c| c.wide()).unwrap_or(CellWide::Narrow);
                if (y, x) == (at.y, at.x) {
                    clicked = chars.len().saturating_sub(usize::from(matches!(wide, CellWide::SpacerTail)));
                }
                if matches!(wide, CellWide::SpacerTail | CellWide::SpacerHead) {
                    continue;
                }
                let last = if wide == CellWide::Wide { x + 1 } else { x };
                let mut buf = ['\0'; 16];
                let n = r.graphemes(&mut buf).unwrap_or(0);
                let text: &[char] = if n == 0 { &[' '] } else { &buf[..n.min(buf.len())] };
                for &c in text {
                    chars.push(c);
                    places.push((y as u16, x, last));
                }
            }
        }
        let range = links::url_at(&chars, clicked)?;
        let url: String = chars[range.clone()].iter().collect();
        let mut cells: Vec<(u16, u16, u16)> = Vec::new();
        for &(row, first, last) in &places[range] {
            match cells.last_mut() {
                Some(c) if c.0 == row => c.2 = last,
                _ => cells.push((row, first, last)),
            }
        }
        Some(Link { url, cells })
    }

    /// The link under the pointer, while Cmd is held.
    fn hover(&mut self, position: Point<Pixels>, cmd: bool, cx: &mut Context<Self>) {
        let link = cmd.then(|| self.grid_point_inside(position).and_then(|at| self.link_at(at))).flatten();
        if link.as_ref().map(|l| &l.cells) != self.hover_link.as_ref().map(|l| &l.cells) {
            self.hover_link = link;
            cx.notify();
        }
    }

    fn grid_point_inside(&self, position: Point<Pixels>) -> Option<Coordinate> {
        self.grid_bounds().filter(|b| b.contains(&position)).and_then(|_| self.grid_point(position))
    }

    fn grid_point(&self, position: Point<Pixels>) -> Option<Coordinate> {
        let g = self.grid?;
        let col = ((position.x - g.origin.x) / g.cell.width).floor().clamp(0.0, (g.cols - 1) as f32);
        let row = ((position.y - g.origin.y) / g.cell.height).floor().clamp(0.0, (g.rows - 1) as f32);
        Some(Coordinate { x: col as u16, y: row as u32 })
    }

    fn select_to(&mut self, end: Coordinate) {
        let Some(start) = self.selecting else { return };
        let refs = (
            self.term.grid_ref(GridPoint::Viewport(start)),
            self.term.grid_ref(GridPoint::Viewport(end)),
        );
        if let (Ok(a), Ok(b)) = refs {
            let _ = self.term.set_selection(Some(Selection::new(&self.term, a, b, false)));
        }
    }

    fn select_unit(&mut self, at: Coordinate, word: bool) {
        let Ok(at) = self.term.grid_ref(GridPoint::Viewport(at)) else { return };
        let found = if word {
            self.term.select_word(at).finish()
        } else {
            self.term.select_line(at).finish()
        };
        if let Ok(Some(selection)) = found {
            let _ = self.term.set_selection(Some(selection));
        }
    }

    /// Whether mouse events belong to the program (tmux, vim with mouse on) rather than
    /// to dusktty's own selection. Shift always gives them back to dusktty.
    fn mouse_to_program(&self, modifiers: &gpui::Modifiers) -> bool {
        matches!(self.mode, Mode::Session) && !modifiers.shift && self.term.is_mouse_tracking().unwrap_or(false)
    }

    fn send_mouse(
        &mut self,
        action: mouse::Action,
        button: Option<mouse::Button>,
        position: Point<Pixels>,
        modifiers: &gpui::Modifiers,
        any_pressed: bool,
    ) {
        let (Some(grid), Some(cell)) = (self.grid, self.grid_point(position)) else { return };
        let now = Instant::now();
        let motion = matches!(action, mouse::Action::Motion) && !any_pressed;
        if !self.mouse_echo.allowed(motion, now) {
            return;
        }
        self.mouse_event.set_action(action).set_button(button).set_mods(mods_of(modifiers));
        let out = encode_mouse(&self.term, &mut self.mouse_encoder, &mut self.mouse_event, cell, &grid, any_pressed);
        if !out.is_empty() {
            self.mouse_echo.sent(&out, motion, now);
            let _ = self.cmds.send(Cmd::Input(out));
        }
    }

    // PuTTY habits when the program doesn't take the mouse: drag selects and
    // copies on release, right click pastes.
    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        // Cmd+click opens a link, as in Ghostty and the Mac's Terminal.
        if event.button == MouseButton::Left && link_key(&event.modifiers) {
            if let Some(link) = self.grid_point_inside(event.position).and_then(|at| self.link_at(at)) {
                // Only the kind of address: the rest may hold a token.
                let scheme = link.url.split(':').next().unwrap_or_default().to_ascii_lowercase();
                if links::openable(&link.url, is_this_host) {
                    crate::log::log!("opening a {scheme} link");
                    match local_file(&link.url).filter(|_| cfg!(windows)) {
                        // Opening a file there runs it when it is a program (.exe, .bat,
                        // .lnk); show it in Explorer instead.
                        Some(path) => cx.reveal_path(&path),
                        None => cx.open_url(&link.url),
                    }
                } else {
                    crate::log::log!("not opening a {scheme} link");
                }
                return;
            }
        }
        if self.mouse_to_program(&event.modifiers) {
            self.send_mouse(mouse::Action::Press, Some(mouse_button(event.button)), event.position, &event.modifiers, true);
            self.mouse_forwarded = true;
            return;
        }
        match event.button {
            MouseButton::Left => {
                let _ = self.term.set_selection(None);
                self.selecting = self.grid_point(event.position);
                // Double click takes the word, triple click the line, as in PuTTY.
                if event.click_count >= 2 {
                    if let Some(at) = self.selecting.take() {
                        self.select_unit(at, event.click_count == 2);
                        if self.copy_on_select && self.copy_selection(cx) {
                            cx.emit(PaneEvent::Copied);
                        }
                    }
                }
            }
            MouseButton::Right => self.paste(window, cx),
            _ => {}
        }
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.hover(event.position, link_key(&event.modifiers) && event.pressed_button.is_none(), cx);
        if self.selecting.is_none() && self.mouse_to_program(&event.modifiers) {
            let button = event.pressed_button.map(mouse_button);
            self.send_mouse(mouse::Action::Motion, button, event.position, &event.modifiers, button.is_some());
            return;
        }
        if self.selecting.is_some() && event.dragging() {
            if let Some(end) = self.grid_point(event.position) {
                self.select_to(end);
                cx.notify();
            }
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.mouse_forwarded) {
            self.send_mouse(mouse::Action::Release, Some(mouse_button(event.button)), event.position, &event.modifiers, false);
            return;
        }
        if let (Some(start), Some(end)) = (self.selecting.take(), self.grid_point(event.position)) {
            if start != end {
                self.selecting = Some(start);
                self.select_to(end);
                self.selecting = None;
                if self.copy_on_select && self.copy_selection(cx) {
                    cx.emit(PaneEvent::Copied);
                }
            }
        }
        cx.notify();
    }

    fn scroll(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(grid) = self.grid else { return };
        // Shift turns the wheel sideways (Windows and macOS both do this); still a scroll.
        let sideways = event.modifiers.shift;
        let lines = match event.delta {
            // Windows already applies the system "lines per notch" setting.
            ScrollDelta::Lines(p) => {
                (if sideways && p.y == 0.0 { p.x } else { p.y }) * if cfg!(windows) { 1.0 } else { 3.0 }
            }
            ScrollDelta::Pixels(p) => (if sideways && p.y == px(0.) { p.x } else { p.y }) / grid.cell.height,
        } + self.scroll_remainder;
        let whole = lines.trunc();
        self.scroll_remainder = lines - whole;
        if whole == 0.0 {
            return;
        }
        if self.mouse_to_program(&event.modifiers) {
            // Wheel up/down are buttons 4/5 to the program, one press per line.
            let button = if whole > 0.0 { mouse::Button::Four } else { mouse::Button::Five };
            for _ in 0..(whole.abs() as usize).min(10) {
                self.send_mouse(mouse::Action::Press, Some(button), event.position, &event.modifiers, false);
                self.send_mouse(mouse::Action::Release, Some(button), event.position, &event.modifiers, false);
            }
            return;
        }
        // Full-screen programs (vim, less, screen) own the screen; only the
        // normal screen has scrollback.
        if self.term.active_screen().ok() == Some(Screen::Primary) {
            let _ = self.term.scroll_viewport(ScrollViewport::Delta(-(whole as isize)));
            self.hover_link = None;
            cx.notify();
        } else if self.term.mode(TermMode::ALT_SCROLL).unwrap_or(true) && matches!(self.mode, Mode::Session) {
            // A program without mouse reporting (less, man, git log): the wheel is the
            // arrow keys, as in Ghostty and Windows Terminal (mode 1007).
            let key = if whole > 0.0 { "up" } else { "down" };
            let ks = gpui::Keystroke { modifiers: gpui::Modifiers::default(), key: key.into(), key_char: None };
            if let Some(bytes) = self.encode_key(&ks) {
                self.send(bytes.repeat((whole.abs() as usize).min(10)));
            }
        }
    }

    /// Fit the terminal to the space it was given, and tell the server.
    fn fit(&mut self, bounds: Bounds<Pixels>, cell: gpui::Size<Pixels>) -> Grid {
        let p = self.padding;
        let room_w = bounds.size.width - px(p.left + p.right);
        let room_h = bounds.size.height - px(p.top + p.bottom);
        let cols = ((room_w / cell.width).floor() as u16).max(2);
        let rows = ((room_h / cell.height).floor() as u16).max(1);
        // What whole cells leave over goes to the right and bottom, or around evenly.
        let (extra_x, extra_y) = if self.padding_balance {
            ((room_w - cell.width * cols as f32).max(px(0.)) / 2.0, (room_h - cell.height * rows as f32).max(px(0.)) / 2.0)
        } else {
            (px(0.), px(0.))
        };
        let origin = point(bounds.origin.x + px(p.left) + extra_x, bounds.origin.y + px(p.top) + extra_y);
        let new = Size {
            cols,
            rows,
            width_px: (f32::from(cell.width) * cols as f32) as u32,
            height_px: (f32::from(cell.height) * rows as f32) as u32,
        };
        if self.size != Some(new) {
            let _ = self.term.resize(cols, rows, f32::from(cell.width) as u32, f32::from(cell.height) as u32);
            let _ = self.cmds.send(Cmd::Resize(new));
            // A program that asked for in-band size reports (mode 2048) gets one now.
            self.flush_replies();
            self.size = Some(new);
        }
        let grid = Grid { origin, cell, cols, rows };
        self.grid = Some(grid);
        grid
    }

    /// Read the visible screen into plain drawing instructions.
    fn snapshot(&mut self) -> Option<Frame> {
        let hits = self.search_hits();
        // Before the screen is read: a new animation frame is a new picture.
        self.image_frame_due = Images::animate(&self.term, image_clock());
        let snapshot = self.render_state.update(&self.term).ok()?;
        let colors = snapshot.colors().ok()?;
        let cursor_style = snapshot.cursor_visual_style().ok()?;
        self.cursor_blinks = snapshot.cursor_blinking().unwrap_or(false);
        let blinked_off = self.cursor_blinks && self.focus_reported && !self.blink_on;
        let cursor = snapshot
            .cursor_visible()
            .ok()
            .filter(|v| *v && !blinked_off)
            .and_then(|_| snapshot.cursor_viewport().ok().flatten());
        let mut frame = Frame {
            background: colors.background,
            backgrounds: Vec::new(),
            texts: Vec::new(),
            boxes: Vec::new(),
            cursor: cursor.map(|c| (c.x, c.y)),
            cursor_style,
            cursor_color: colors.cursor.unwrap_or(colors.foreground),
            cursor_cell: None,
            images: Vec::new(),
        };

        let mut rows = self.rows.update(&snapshot).ok()?;
        let mut text = String::new();
        let mut y: u16 = 0;
        while let Some(row) = rows.next() {
            let mut cells = self.cells.update(row).ok()?;
            let mut x: u16 = 0;
            let mut run: Option<TextSeg> = None;
            // A wide character's second cell isn't selected or matched by itself; it
            // takes the background of the first so the highlight covers the whole glyph.
            let mut wide_bg: Option<Option<Rgb>> = None;
            while let Some(cell) = cells.next() {
                let wide = cell.raw_cell().and_then(|c| c.wide()).unwrap_or(CellWide::Narrow);
                let mut fg = cell.fg_color().ok().flatten().unwrap_or(colors.foreground);
                let mut bg = cell.bg_color().ok().flatten();
                let mut look = Look { fg, ..Look::default() };
                if cell.has_styling().unwrap_or(false) {
                    if let Ok(style) = cell.style() {
                        if style.inverse {
                            let back = bg.unwrap_or(colors.background);
                            bg = Some(fg);
                            fg = back;
                        }
                        look = Look {
                            fg,
                            bold: style.bold,
                            italic: style.italic,
                            faint: style.faint,
                            underline: style.underline != Underline::None,
                            strike: style.strikethrough,
                            invisible: style.invisible,
                        };
                    }
                }
                let hit = hits.iter().any(|&(row, first, last)| row == y && (first..=last).contains(&x));
                if hit && !cell.is_selected().unwrap_or(false) {
                    bg = Some(self.match_colors.0);
                    look.fg = self.match_colors.1;
                } else if cell.is_selected().unwrap_or(false) {
                    match self.selection {
                        Some((sel_bg, sel_fg)) => {
                            bg = Some(sel_bg);
                            look.fg = sel_fg.unwrap_or(look.fg);
                        }
                        None => {
                            let back = bg.unwrap_or(colors.background);
                            bg = Some(look.fg);
                            look.fg = back;
                        }
                    }
                }
                if self.minimum_contrast > 1.0 {
                    look.fg = ui::with_contrast(look.fg, bg.unwrap_or(colors.background), self.minimum_contrast);
                }
                match wide {
                    CellWide::Wide => wide_bg = Some(bg),
                    CellWide::SpacerTail => bg = wide_bg.take().unwrap_or(bg),
                    _ => wide_bg = None,
                }
                if let Some(bg) = bg {
                    match frame.backgrounds.last_mut() {
                        Some(last) if last.row == y && last.col + last.cols == x && last.color == bg => last.cols += 1,
                        _ => frame.backgrounds.push(BgSeg { row: y, col: x, cols: 1, color: bg }),
                    }
                }

                text.clear();
                let has_text = matches!(wide, CellWide::Narrow | CellWide::Wide)
                    && cell.graphemes_len().unwrap_or(0) > 0
                    && cell.graphemes_utf8(&mut text).is_ok()
                    && !look.invisible;
                let cells_wide = if wide == CellWide::Wide { 2 } else { 1 };
                if frame.cursor == Some((x, y)) {
                    let back = self.cursor_text.unwrap_or(bg.unwrap_or(colors.background));
                    frame.cursor_cell = Some(CursorCell { text: has_text.then(|| text.clone()), cols: cells_wide, look, back });
                }
                let lone = text.chars().next().filter(|_| has_text && cells_wide == 1 && text.chars().count() == 1);
                if !has_text {
                    flush(&mut run, &mut frame.texts);
                } else if let Some(ch) = lone.filter(|&c| crate::boxes::drawn(c) && !look.underline && !look.strike) {
                    flush(&mut run, &mut frame.texts);
                    match frame.boxes.last_mut() {
                        Some(b) if b.row == y && b.col + b.cols == x && b.ch == ch && b.look == look && crate::boxes::stretches(ch) => {
                            b.cols += 1
                        }
                        _ => frame.boxes.push(BoxSeg { row: y, col: x, cols: 1, ch, look }),
                    }
                } else if cells_wide == 1 && text.len() == 1 && text.is_ascii() {
                    // Plain ASCII in the same style is shaped as one run; a monospace
                    // font keeps it on the grid.
                    match &mut run {
                        Some(r) if r.look == look && r.col + r.cols == x => {
                            r.text.push_str(&text);
                            r.cols += 1;
                        }
                        _ => {
                            flush(&mut run, &mut frame.texts);
                            run = Some(TextSeg { row: y, col: x, cols: 1, text: text.clone(), look });
                        }
                    }
                } else {
                    // Anything else (Hangul, symbols, emoji) is placed cell by cell, so a
                    // fallback font with different metrics can't push later text off the grid.
                    flush(&mut run, &mut frame.texts);
                    frame.texts.push(TextSeg { row: y, col: x, cols: cells_wide, text: text.clone(), look });
                }
                x += 1;
            }
            flush(&mut run, &mut frame.texts);
            y += 1;
        }
        frame.images = self.images.update(&snapshot, &self.term).to_vec();
        Some(frame)
    }
}

/// A link on screen: where it goes, and the cells it covers as (row, first column,
/// last column), one per row.
struct Link {
    url: String,
    cells: Vec<(u16, u16, u16)>,
}

/// Up to `n` characters just left of the cursor on its row, one per cell (blank cells
/// as spaces), for telling a shell's echo from text a program put elsewhere.
fn text_before_cursor(term: &Terminal, n: usize) -> String {
    let (Ok(mut x), Ok(y)) = (term.cursor_x(), term.cursor_y()) else { return String::new() };
    let mut chars = Vec::new();
    while x > 0 && chars.len() < n {
        x -= 1;
        let Ok(r) = term.grid_ref(GridPoint::Active(Coordinate { x, y: u32::from(y) })) else { break };
        if matches!(r.cell().and_then(|c| c.wide()), Ok(CellWide::SpacerTail | CellWide::SpacerHead)) {
            continue;
        }
        let mut buf = ['\0'; 4];
        let k = r.graphemes(&mut buf).unwrap_or(0);
        chars.push(if k == 0 { ' ' } else { buf[0] });
    }
    chars.iter().rev().collect()
}

/// The address a program attached to a cell with OSC 8, if any.
fn hyperlink(r: &GridRef) -> Option<String> {
    if !r.cell().and_then(|c| c.has_hyperlink()).unwrap_or(false) {
        return None;
    }
    let mut buf = vec![0u8; 2048];
    let n = match r.hyperlink_uri(&mut buf) {
        Ok(n) => n,
        Err(libghostty_vt::Error::OutOfSpace { required }) if required <= 64 * 1024 => {
            buf.resize(required, 0);
            r.hyperlink_uri(&mut buf).ok()?
        }
        Err(_) => return None,
    };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n]).into_owned())
}

/// The file a `file://` address names (`file:///C:/Users/me/a.txt` is `C:/Users/me/a.txt`).
fn local_file(url: &str) -> Option<PathBuf> {
    let rest = url.get(..7).filter(|s| s.eq_ignore_ascii_case("file://")).map(|_| &url[7..])?;
    let path = percent_decode(&rest[rest.find('/')?..]);
    let path = match path.strip_prefix('/') {
        Some(drive) if drive.as_bytes().get(1) == Some(&b':') => drive.to_string(),
        _ => path,
    };
    Some(PathBuf::from(path))
}

/// The configured font if it is installed; otherwise say so and use the default.
fn font_family(window: &Window, wanted: &str, term: &mut Terminal<'static, 'static>) -> String {
    let asked = Instant::now();
    let installed = window.text_system().all_font_names();
    crate::log::log!("font list: {} fonts in {} ms", installed.len(), asked.elapsed().as_millis());
    let has = |name: &str| {
        if installed.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            return true;
        }
        // Windows lists fonts by their names in the system's language (맑은 고딕), so an
        // English name can be missing from the list yet installed. A missing font
        // resolves to the same fallback as a name nothing has.
        let text = window.text_system();
        cfg!(windows) && text.resolve_font(&gpui::font(name.to_string())) != text.resolve_font(&gpui::font("dusktty: no such font"))
    };
    if has(wanted) {
        return wanted.to_string();
    }
    let default = crate::config::default_font();
    // Windows 10 has no Cascadia Mono; Consolas is everywhere.
    let fallback = if cfg!(windows) && !has(default) { "Consolas" } else { default };
    if wanted != default {
        let notice = format!("\x1b[2m[dusktty] {}\x1b[0m\r\n", t!("font.missing", wanted = wanted, fallback = fallback));
        term.vt_write(notice.as_bytes());
    }
    fallback.to_string()
}

fn flush(run: &mut Option<TextSeg>, out: &mut Vec<TextSeg>) {
    if let Some(r) = run.take() {
        out.push(r);
    }
}

#[derive(Clone, Copy, PartialEq, Default)]
struct Look {
    fg: Rgb,
    bold: bool,
    italic: bool,
    faint: bool,
    underline: bool,
    strike: bool,
    invisible: bool,
}

struct TextSeg {
    row: u16,
    col: u16,
    cols: u16,
    text: String,
    look: Look,
}

/// A box-drawing or block character over `cols` cells: one, or a run of the same
/// one that looks the same drawn once across them all.
struct BoxSeg {
    row: u16,
    col: u16,
    cols: u16,
    ch: char,
    look: Look,
}

struct BgSeg {
    row: u16,
    col: u16,
    cols: u16,
    color: Rgb,
}

struct CursorCell {
    text: Option<String>,
    cols: u16,
    look: Look,
    back: Rgb,
}

struct Frame {
    background: Rgb,
    backgrounds: Vec<BgSeg>,
    texts: Vec<TextSeg>,
    /// Box-drawing lines and blocks, drawn as rectangles (`boxes.rs`).
    boxes: Vec<BoxSeg>,
    cursor: Option<(u16, u16)>,
    cursor_style: CursorStyle,
    cursor_color: Rgb,
    cursor_cell: Option<CursorCell>,
    images: Vec<Placement>,
}

/// Encode a mouse event at a known cell. The encoder works in whole pixels, which
/// would drift with a fractional cell width, so it gets a fixed 10x20 grid instead.
fn encode_mouse(
    term: &Terminal<'static, 'static>,
    encoder: &mut mouse::Encoder<'static>,
    event: &mut mouse::Event<'static>,
    cell: Coordinate,
    grid: &Grid,
    any_pressed: bool,
) -> Vec<u8> {
    const W: u32 = 10;
    const H: u32 = 20;
    event.set_position(mouse::Position { x: (cell.x as u32 * W + W / 2) as f32, y: (cell.y * H + H / 2) as f32 });
    encoder.set_options_from_terminal(term).set_any_button_pressed(any_pressed).set_track_last_cell(true);
    let _ = encoder.set_size(mouse::EncoderSize {
        screen_width: grid.cols as u32 * W,
        screen_height: grid.rows as u32 * H,
        cell_width: W,
        cell_height: H,
        padding_top: 0,
        padding_bottom: 0,
        padding_right: 0,
        padding_left: 0,
    });
    let mut out = Vec::new();
    let _ = encoder.encode_to_vec(event, &mut out);
    out
}

fn mods_of(m: &gpui::Modifiers) -> key::Mods {
    let mut mods = key::Mods::empty();
    mods.set(key::Mods::SHIFT, m.shift);
    mods.set(key::Mods::CTRL, m.control);
    mods.set(key::Mods::ALT, m.alt);
    mods
}

fn mouse_button(b: MouseButton) -> mouse::Button {
    match b {
        MouseButton::Left => mouse::Button::Left,
        MouseButton::Right => mouse::Button::Right,
        MouseButton::Middle => mouse::Button::Middle,
        _ => mouse::Button::Unknown,
    }
}

/// Hides the mouse pointer until it moves, as the Mac does in text editors.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // objc 0.2's msg_send! checks a cfg that no longer exists
fn hide_pointer_until_moved() {
    use objc::runtime::YES;
    use objc::{class, msg_send, sel, sel_impl};
    // SAFETY: a class method of NSCursor taking a BOOL, called on the main thread.
    unsafe {
        let () = msg_send![class!(NSCursor), setHiddenUntilMouseMoves: YES];
    }
}

#[cfg(not(target_os = "macos"))]
fn hide_pointer_until_moved() {}

/// The key held to open a link with a click: Cmd on the Mac, Ctrl elsewhere (as in
/// Windows Terminal).
fn link_key(m: &gpui::Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        m.platform
    } else {
        m.control && !m.platform
    }
}

/// OSC 7 names the host the folder is on; a folder on another machine (a shell over
/// ssh) is no place to start a local shell.
fn is_this_host(host: &str) -> bool {
    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let Some(ours) = host_name() else { return false };
    let label = |h: &str| h.split('.').next().unwrap_or_default().to_ascii_lowercase();
    label(host) == label(&ours)
}

#[cfg(unix)]
fn host_name() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer and its length match; gethostname NUL-terminates within it.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return None;
    }
    std::ffi::CStr::from_bytes_until_nul(&buf).ok()?.to_str().ok().map(str::to_string)
}

#[cfg(windows)]
fn host_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

/// `%20` and the like back to bytes; OSC 7 sends the path as part of a URL.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn hsla(c: Rgb) -> Hsla {
    gpui::rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32).into()
}

fn key_bytes(
    term: &Terminal<'static, 'static>,
    encoder: &mut key::Encoder<'static>,
    event: &mut key::Event<'static>,
    ks: &gpui::Keystroke,
    legacy: bool,
) -> Option<Vec<u8>> {
    let m = &ks.modifiers;
    if m.platform {
        return None;
    }
    // Alt+F4 closes the window, as in PuTTY.
    if cfg!(windows) && m.alt && !m.control && ks.key == "f4" {
        return None;
    }
    let mut encode = |key: Key, unshifted: char, text: Option<String>| {
        event
            .set_action(key::Action::Press)
            .set_key(key)
            .set_mods(mods_of(m))
            .set_consumed_mods(key::Mods::empty())
            .set_unshifted_codepoint(unshifted)
            .set_utf8(text);
        let mut out = Vec::new();
        encoder
            .set_options_from_terminal(term)
            // Alt is Meta (ESC prefix), as in PuTTY, on macOS too.
            .set_macos_option_as_alt(key::OptionAsAlt::True);
        if legacy {
            encoder.set_kitty_flags(key::KittyKeyFlags::empty()).set_modify_other_keys_state_2(false);
        }
        encoder.encode_to_vec(event, &mut out).ok()?;
        (!out.is_empty()).then_some(out)
    };
    if let Some(key) = named_key(&ks.key) {
        return encode(key, '\0', None);
    }
    // Ctrl/Alt chords. On Windows, Ctrl+Alt that produces a character is AltGr:
    // leave that to the text path.
    if !(m.control || m.alt) || is_altgr(ks) {
        return None;
    }
    // The character the chord was typed on, with Shift applied ("A", "_", ">").
    let typed = match ks.key.as_str() {
        "space" => ' ',
        k if k.chars().count() == 1 => {
            let c = k.chars().next()?;
            if m.shift { c.to_ascii_uppercase() } else { c }
        }
        _ => return None,
    };
    let unshifted = typed.to_ascii_lowercase();
    // Ctrl+Shift+letter: the encoder answers with a CSI u sequence that shells on
    // older servers don't know. xterm sends the plain control byte; do the same
    // unless the program turned on the kitty keyboard protocol.
    let kitty = !legacy && term.kitty_keyboard_flags().is_ok_and(|f| !f.is_empty());
    if m.control && m.shift && typed.is_ascii_alphabetic() && !kitty {
        return legacy_chord(typed, true, m.alt);
    }
    char_key(unshifted)
        .and_then(|key| encode(key, unshifted, Some(typed.to_string())))
        .or_else(|| legacy_chord(typed, m.control, m.alt))
}

/// What xterm sends for chords the encoder leaves empty (Ctrl+_, Ctrl+Shift+letter, Alt+>).
fn legacy_chord(c: char, ctrl: bool, alt: bool) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if alt {
        out.push(0x1b);
    }
    if ctrl {
        out.push(match c {
            '@' | ' ' | '2' => 0,
            'a'..='z' => c as u8 - b'a' + 1,
            'A'..='Z' => c as u8 - b'A' + 1,
            '[' | '3' => 0x1b,
            '\\' | '4' => 0x1c,
            ']' | '5' => 0x1d,
            '^' | '6' => 0x1e,
            '_' | '/' | '7' => 0x1f,
            '?' | '8' => 0x7f,
            _ => return None,
        });
    } else {
        out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
    }
    Some(out)
}

fn named_key(name: &str) -> Option<Key> {
    Some(match name {
        "enter" => Key::Enter,
        "space" => return None, // a chord with Space is handled with the other characters
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "escape" => Key::Escape,
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "insert" => Key::Insert,
        "delete" => Key::Delete,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        _ => return None,
    })
}

fn char_key(c: char) -> Option<Key> {
    const LETTERS: [Key; 26] = [
        Key::A, Key::B, Key::C, Key::D, Key::E, Key::F, Key::G, Key::H, Key::I, Key::J, Key::K, Key::L, Key::M,
        Key::N, Key::O, Key::P, Key::Q, Key::R, Key::S, Key::T, Key::U, Key::V, Key::W, Key::X, Key::Y, Key::Z,
    ];
    const DIGITS: [Key; 10] = [
        Key::Digit0, Key::Digit1, Key::Digit2, Key::Digit3, Key::Digit4,
        Key::Digit5, Key::Digit6, Key::Digit7, Key::Digit8, Key::Digit9,
    ];
    Some(match c {
        'a'..='z' => LETTERS[(c as u8 - b'a') as usize],
        '0'..='9' => DIGITS[(c as u8 - b'0') as usize],
        ' ' => Key::Space,
        '-' => Key::Minus,
        '=' => Key::Equal,
        '[' => Key::BracketLeft,
        ']' => Key::BracketRight,
        '\\' => Key::Backslash,
        ';' => Key::Semicolon,
        '\'' => Key::Quote,
        ',' => Key::Comma,
        '.' => Key::Period,
        '/' => Key::Slash,
        '`' => Key::Backquote,
        _ => return None,
    })
}

fn is_altgr(ks: &gpui::Keystroke) -> bool {
    cfg!(windows) && ks.modifiers.control && ks.modifiers.alt && ks.key_char.is_some()
}

fn is_paste(ks: &gpui::Keystroke) -> bool {
    let m = &ks.modifiers;
    if cfg!(target_os = "macos") {
        m.platform && ks.key == "v"
    } else {
        (m.control && m.shift && ks.key == "v") || (m.shift && !m.control && ks.key == "insert")
    }
}

fn is_copy(ks: &gpui::Keystroke) -> bool {
    let m = &ks.modifiers;
    if cfg!(target_os = "macos") {
        m.platform && ks.key == "c"
    } else {
        (m.control && m.shift && ks.key == "c") || (m.control && !m.shift && ks.key == "insert")
    }
}

impl EventEmitter<PaneEvent> for TermView {}

impl Focusable for TermView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Milliseconds on one clock for every pane, as libghostty's animations want.
fn image_clock() -> u64 {
    crate::log::started().elapsed().as_millis() as u64
}

/// Logged once each, for how long starting up takes.
static FIRST_FRAME: std::sync::Once = std::sync::Once::new();
static FIRST_OUTPUT: std::sync::Once = std::sync::Once::new();

impl Render for TermView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        FIRST_FRAME.call_once(|| crate::log::log!("first pane drawn"));
        div()
            .size_full()
            .bg(Hsla { a: self.opacity, ..hsla(self.background) })
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|this, _: &actions::Copy, _, cx| {
                this.copy_selection(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::Paste, window, cx| this.paste(window, cx)))
            .on_action(cx.listener(|this, _: &actions::SelectAll, _, cx| this.select_all(cx)))
            .on_modifiers_changed(cx.listener(|this, event: &gpui::ModifiersChangedEvent, window, cx| {
                this.hover(window.mouse_position(), link_key(&event.modifiers), cx)
            }))
            .when(self.hover_link.is_some(), |d| d.cursor_pointer())
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::mouse_up))
            // A drag released outside the window still ends the selection.
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Right, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::mouse_up))
            .on_scroll_wheel(cx.listener(Self::scroll))
            .relative()
            .child(TermElement { view: cx.entity() })
            // Over the padding, so the grid keeps its size and the program isn't resized.
            .children(self.broadcast.then(|| div().absolute().inset_0().border_2().border_color(self.ui.accent)))
            .children(self.find_bar(cx))
    }
}

// The terminal has no editable text of its own, so the IME only ever sees the
// composition in progress. Committed text goes straight to the server.
impl EntityInputHandler for TermView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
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
        if !text.is_empty() {
            self.type_text(text);
            if self.broadcast && matches!(self.mode, Mode::Session) {
                cx.emit(PaneEvent::Typed(Typed::Bytes(text.as_bytes().to_vec())));
            }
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
        self.cursor_bounds
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

struct TermElement {
    view: Entity<TermView>,
}

struct Painted {
    background: Hsla,
    quads: Vec<(Bounds<Pixels>, Hsla)>,
    lines: Vec<(Point<Pixels>, ShapedLine)>,
    cursor: Vec<gpui::PaintQuad>,
    over_cursor: Vec<(Point<Pixels>, ShapedLine)>,
    line_height: Pixels,
    /// Pictures below the cell backgrounds, below the text and above it: where each
    /// image goes whole, the part of that to show (inside the grid), and the image.
    images: [Vec<Picture>; 3],
}

/// Where an image goes whole, the part of that to show, and the image.
type Picture = (Bounds<Pixels>, Bounds<Pixels>, std::sync::Arc<gpui::RenderImage>);

impl IntoElement for TermElement {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for TermElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<Painted>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Painted> {
        let focused = self.view.read(cx).focus.is_focused(window);
        self.view.update(cx, |view, view_cx| {
            let text_system = window.text_system().clone();
            let font_id = text_system.resolve_font(&view.font);
            let font_size = view.font_size;
            let cell_width = text_system.advance(font_id, font_size, 'm').map(|s| s.width).unwrap_or(font_size * 0.6);
            let cell = size(cell_width, (font_size * 1.3).round());
            let grid = view.fit(bounds, cell);
            let reading = Instant::now();
            let frame = view.snapshot()?;
            let reading = reading.elapsed();
            for texture in view.images.take_stale() {
                let _ = window.drop_image(texture);
            }
            // An animation scrolled out of sight is left until it is seen again.
            if let (Some(due), None, true) = (view.image_frame_due, &view.image_timer, view.images.showing()) {
                let wait = Duration::from_millis(due.saturating_sub(image_clock()).max(8));
                view.image_timer = Some(view_cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |view, cx| {
                        view.image_timer = None;
                        cx.notify();
                    });
                }));
            }
            let opacity = view.opacity;

            let at = |col: u16, row: u16| point(grid.origin.x + cell.width * col as f32, grid.origin.y + cell.height * row as f32);
            let shape = |text: &str, look: &Look, underline_preedit: bool| {
                let mut color = hsla(look.fg);
                if look.faint {
                    color.a *= 0.6;
                }
                let font = Font {
                    weight: if look.bold { FontWeight::BOLD } else { FontWeight::NORMAL },
                    style: if look.italic { FontStyle::Italic } else { FontStyle::Normal },
                    ..view.font.clone()
                };
                let run = TextRun {
                    len: text.len(),
                    font,
                    color,
                    background_color: None,
                    underline: (look.underline || underline_preedit).then_some(UnderlineStyle {
                        color: Some(color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    strikethrough: look.strike.then_some(StrikethroughStyle { color: Some(color), thickness: px(1.0) }),
                };
                text_system.shape_line(text.to_string().into(), font_size, &[run], None)
            };

            let quads = frame
                .backgrounds
                .iter()
                .map(|b| (Bounds::new(at(b.col, b.row), size(cell.width * b.cols as f32, cell.height)), hsla(b.color)))
                .collect();
            // The link under the pointer, underlined.
            let mut quads: Vec<_> = quads;
            // Lines and blocks, in whole device pixels so they are sharp and meet.
            let scale = window.scale_factor();
            let light = (f32::from(cell.width) * scale / 8.0).round().max(1.0);
            let box_rects = |ch: char, col: u16, row: u16, cols: u16| {
                let (start, end) = (at(col, row), at(col + cols, row + 1));
                let device = |p: Pixels| (f32::from(p) * scale).round();
                crate::boxes::rects(ch, device(start.x), device(start.y), device(end.x), device(end.y), light)
                    .into_iter()
                    .map(move |r| (Bounds::from_corners(point(px(r.x0 / scale), px(r.y0 / scale)), point(px(r.x1 / scale), px(r.y1 / scale))), r.alpha))
            };
            for b in &frame.boxes {
                let mut color = hsla(b.look.fg);
                if b.look.faint {
                    color.a *= 0.6;
                }
                for (bounds, alpha) in box_rects(b.ch, b.col, b.row, b.cols) {
                    quads.push((bounds, Hsla { a: color.a * alpha, ..color }));
                }
            }
            if let Some(link) = &view.hover_link {
                let color = view.ui.accent;
                for &(row, first, last) in &link.cells {
                    let start = at(first, row);
                    let width = cell.width * (last + 1 - first) as f32;
                    quads.push((Bounds::new(point(start.x, start.y + cell.height - px(2.0)), size(width, px(1.0))), color));
                }
            }
            let shaping = Instant::now();
            let lines: Vec<_> = frame
                .texts
                .iter()
                .map(|t| {
                    let line = shape(&t.text, &t.look, false);
                    let mut origin = at(t.col, t.row);
                    // A lone glyph (Hangul, symbols) sits centered in its cells.
                    if !t.text.is_ascii() {
                        origin.x += ((cell.width * t.cols as f32 - line.width) / 2.0).max(px(0.0));
                    }
                    (origin, line)
                })
                .collect();
            view.load.frame(reading, shaping.elapsed(), lines.len());

            // Placed in the whole pixels the terminal was told a cell has, and drawn
            // over the cells as they are.
            let unit = |cell: Pixels| cell / (f32::from(cell) as u32).max(1) as f32;
            let (unit_x, unit_y) = (unit(cell.width), unit(cell.height));
            let grid_bounds = Bounds::new(grid.origin, size(cell.width * grid.cols as f32, cell.height * grid.rows as f32));
            let mut images: [Vec<_>; 3] = Default::default();
            for p in &frame.images {
                let origin = point(
                    grid.origin.x + cell.width * p.col as f32 + unit_x * p.offset.0 as f32,
                    grid.origin.y + cell.height * p.row as f32 + unit_y * p.offset.1 as f32,
                );
                let shown = Bounds::new(origin, size(unit_x * p.size.0 as f32, unit_y * p.size.1 as f32));
                // The whole image, scaled so the part shown fills `shown`, cut to it.
                let [x, y, w, h] = p.source;
                let (scale_x, scale_y) = (shown.size.width / w as f32, shown.size.height / h as f32);
                let whole = Bounds::new(
                    point(origin.x - scale_x * x as f32, origin.y - scale_y * y as f32),
                    size(scale_x * p.image.0 as f32, scale_y * p.image.1 as f32),
                );
                let layer = match p.layer {
                    ImageLayer::BelowBackground => 0,
                    ImageLayer::BelowText => 1,
                    ImageLayer::AboveText => 2,
                };
                images[layer].push((whole, shown.intersect(&grid_bounds), p.texture.clone()));
            }

            let mut cursor = Vec::new();
            let mut over_cursor = Vec::new();
            view.cursor_bounds = None;
            if let Some((cx_, cy)) = frame.cursor {
                let cc = frame.cursor_cell.as_ref();
                let cols = cc.map_or(1, |c| c.cols);
                let origin = at(cx_, cy);
                let block = Bounds::new(origin, size(cell.width * cols as f32, cell.height));
                view.cursor_bounds = Some(block);
                let color = hsla(frame.cursor_color);
                // Not while a password is typed: what is typed there stays unseen.
                let hidden = matches!(view.mode, Mode::Prompt { echo: false, .. });
                if let Some(preedit) = view.preedit.clone().filter(|_| !hidden) {
                    // Composition in progress: draw it over the cursor, underlined.
                    let look = Look { fg: frame.cursor_color, ..Look::default() };
                    let line = shape(&preedit, &look, true);
                    cursor.push(fill(Bounds::new(origin, size(line.width.max(cell.width), cell.height)), hsla(frame.background)));
                    over_cursor.push((origin, line));
                } else if !focused {
                    cursor.push(outline(block, color, BorderStyle::Solid));
                } else {
                    match frame.cursor_style {
                        CursorStyle::Bar => cursor.push(fill(Bounds::new(origin, size(px(2.0), cell.height)), color)),
                        CursorStyle::Underline => cursor.push(fill(
                            Bounds::new(point(origin.x, origin.y + cell.height - px(2.0)), size(block.size.width, px(2.0))),
                            color,
                        )),
                        CursorStyle::BlockHollow => cursor.push(outline(block, color, BorderStyle::Solid)),
                        _ => {
                            cursor.push(fill(block, color));
                            // Redraw the character under a block cursor in the cell's own background color.
                            if let Some(CursorCell { text: Some(text), look, back, .. }) = cc {
                                let drawn = frame.boxes.iter().find(|b| b.row == cy && (b.col..b.col + b.cols).contains(&cx_));
                                if let Some(b) = drawn {
                                    for (bounds, alpha) in box_rects(b.ch, cx_, cy, 1) {
                                        cursor.push(fill(bounds, Hsla { a: alpha, ..hsla(*back) }));
                                    }
                                } else {
                                    let look = Look { fg: *back, ..*look };
                                    over_cursor.push((origin, shape(text, &look, false)));
                                }
                            }
                        }
                    }
                }
            }

            Some(Painted {
                background: Hsla { a: opacity, ..hsla(frame.background) },
                quads,
                lines,
                cursor,
                over_cursor,
                line_height: cell.height,
                images,
            })
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        painted: &mut Option<Painted>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.view.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.view.clone()), cx);
        let Some(p) = painted.take() else { return };
        let pictures = |window: &mut Window, list: &[Picture]| {
            for (whole, shown, texture) in list {
                window.with_content_mask(Some(gpui::ContentMask { bounds: *shown }), |window| {
                    let _ = window.paint_image(*whole, Default::default(), texture.clone(), 0, false);
                });
            }
        };
        window.paint_quad(fill(bounds, p.background));
        pictures(window, &p.images[0]);
        for (b, color) in p.quads {
            window.paint_quad(fill(b, color));
        }
        pictures(window, &p.images[1]);
        for (origin, line) in &p.lines {
            let _ = line.paint(*origin, p.line_height, window, cx);
        }
        pictures(window, &p.images[2]);
        for quad in p.cursor {
            window.paint_quad(quad);
        }
        for (origin, line) in &p.over_cursor {
            let _ = line.paint(*origin, p.line_height, window, cx);
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_addresses_as_paths() {
        assert_eq!(local_file("file:///C:/Users/me/a%20b.txt"), Some(PathBuf::from("C:/Users/me/a b.txt")));
        assert_eq!(local_file("FILE://host/home/me/x"), Some(PathBuf::from("/home/me/x")));
        assert_eq!(local_file("https://example.com/a"), None);
    }

    #[test]
    fn osc7_paths() {
        assert_eq!(percent_decode("/a%20b/%ED%95%9C%EA%B8%80"), "/a b/한글");
        assert_eq!(percent_decode("/100%"), "/100%");
        assert!(is_this_host(""));
        assert!(is_this_host("localhost"));
        assert!(!is_this_host("some-server.example.com"));
    }

    fn grid(cols: u16, rows: u16) -> Grid {
        Grid { origin: point(px(0.0), px(0.0)), cell: size(px(8.4), px(18.0)), cols, rows }
    }

    fn keystroke(key: &str, ctrl: bool, alt: bool, shift: bool) -> gpui::Keystroke {
        gpui::Keystroke {
            modifiers: gpui::Modifiers { control: ctrl, alt, shift, ..Default::default() },
            key: key.into(),
            key_char: None,
        }
    }

    #[test]
    fn chords_send_what_xterm_sends() {
        let term = Terminal::new(80, 24).unwrap();
        let mut encoder = key::Encoder::new().unwrap();
        let mut event = key::Event::new().unwrap();
        let mut k = |key: &str, ctrl, alt, shift| key_bytes(&term, &mut encoder, &mut event, &keystroke(key, ctrl, alt, shift), false);
        assert_eq!(k("a", true, false, false), Some(vec![1]));
        assert_eq!(k("space", true, false, false), Some(vec![0]));
        assert_eq!(k("_", true, false, false), Some(vec![0x1f]));
        assert_eq!(k("a", true, false, true), Some(vec![1]));
        assert_eq!(k("a", false, true, false), Some(b"\x1ba".to_vec()));
        assert_eq!(k("a", false, true, true), Some(b"\x1bA".to_vec()));
        assert_eq!(k(">", false, true, false), Some(b"\x1b>".to_vec()));
        assert_eq!(k("enter", false, false, false), Some(b"\r".to_vec()));
        assert_eq!(k("up", false, false, false), Some(b"\x1b[A".to_vec()));
        // Plain text is left to the IME path.
        assert_eq!(k("a", false, false, false), None);
        assert_eq!(k("space", false, false, false), None);
    }

    #[test]
    fn resetting_by_hand_turns_leftovers_off() {
        let mut term = Terminal::new(40, 5).unwrap();
        term.vt_write(b"% ssh node1");
        // A full-screen program that died, and the prompt drawn over it.
        term.vt_write(b"\x1b[?1049h\x1b[?1003h\x1b[?1006h\x1b[>1u\x1b[>4;2m\x1b[?25l\x1b[1;2r\x1b[3;1H~ \xed\x95\x9c ssh ");
        reset_by_hand(&mut term);
        assert_eq!(term.active_screen().unwrap(), Screen::Primary);
        assert!(!term.is_mouse_tracking().unwrap());
        assert!(term.is_cursor_visible().unwrap());
        assert!(term.kitty_keyboard_flags().unwrap().is_empty());
        assert_eq!(text_before_cursor(&term, 40), "~ 한 ssh ");
        assert_eq!(term.cursor_y().unwrap(), 1);
        // Ctrl+C is Ctrl+C again, and the shell has the whole screen.
        let (mut encoder, mut event) = (key::Encoder::new().unwrap(), key::Event::new().unwrap());
        assert_eq!(key_bytes(&term, &mut encoder, &mut event, &keystroke("c", true, false, false), false), Some(vec![3]));
        let mut whole = Terminal::new(40, 5).unwrap();
        whole.vt_write(b"\x1b[1;2r\x1b[?6h\x1b[?7l\x1b(0\x1b[4h\x1b[2;3H");
        reset_by_hand(&mut whole);
        assert_eq!((whole.cursor_x().unwrap(), whole.cursor_y().unwrap()), (2, 1));
        whole.vt_write(b"\r\n\r\n\r\nabcq");
        assert_eq!((whole.cursor_y().unwrap(), text_before_cursor(&whole, 40)), (4, "abcq".into()));
        // On the normal screen the cursor stays where it is.
        term.vt_write(b"\x1b[?1000h");
        reset_by_hand(&mut term);
        assert!(!term.is_mouse_tracking().unwrap());
        assert_eq!(text_before_cursor(&term, 40), "~ 한 ssh ");
    }

    #[test]
    fn pseudo_console_keys_stay_plain() {
        let mut term = Terminal::new(80, 24).unwrap();
        // A program asks for every key as an escape sequence.
        term.vt_write(b"\x1b[>15u");
        let mut encoder = key::Encoder::new().unwrap();
        let mut event = key::Event::new().unwrap();
        let mut k = |key: &str, legacy| key_bytes(&term, &mut encoder, &mut event, &keystroke(key, false, false, false), legacy);
        assert_eq!(k("backspace", false), Some(b"\x1b[127u".to_vec()));
        assert_eq!(k("backspace", true), Some(vec![0x7f]));
        assert_eq!(k("enter", true), Some(b"\r".to_vec()));
    }

    #[test]
    fn mouse_reports_follow_the_program_mode() {
        let mut term = Terminal::new(120, 40).unwrap();
        let mut encoder = mouse::Encoder::new().unwrap();
        let mut event = mouse::Event::new().unwrap();
        let g = grid(120, 40);
        let far = Coordinate { x: 99, y: 29 };

        event.set_action(mouse::Action::Press).set_button(Some(mouse::Button::Left)).set_mods(key::Mods::empty());
        // Nothing until the program asks for the mouse.
        assert!(encode_mouse(&term, &mut encoder, &mut event, far, &g, true).is_empty());

        term.vt_write(b"\x1b[?1000h\x1b[?1006h");
        assert_eq!(encode_mouse(&term, &mut encoder, &mut event, far, &g, true), b"\x1b[<0;100;30M");

        event.set_action(mouse::Action::Release);
        assert_eq!(encode_mouse(&term, &mut encoder, &mut event, far, &g, false), b"\x1b[<0;100;30m");

        event.set_action(mouse::Action::Press).set_button(Some(mouse::Button::Four));
        assert_eq!(encode_mouse(&term, &mut encoder, &mut event, Coordinate { x: 0, y: 0 }, &g, false), b"\x1b[<64;1;1M");
    }

    #[test]
    fn a_shell_echo_is_told_from_text_elsewhere() {
        use crate::echo::{Echoed, MouseEcho};
        let now = Instant::now();
        let mut term = Terminal::new(40, 5).unwrap();
        term.vt_write(b"\x1b[?1003h\x1b[?1006h% ");
        let mut echo = MouseEcho::default();
        echo.sent(b"\x1b[<35;10;3M", true, now);
        let mut feed = |term: &mut Terminal, bytes: &[u8]| {
            term.vt_write(bytes);
            echo.output(bytes, now, |n| text_before_cursor(term, n))
        };
        // A program draws it away from the cursor (and the cursor goes back): left alone.
        assert_eq!(feed(&mut term, b"\x1b7\x1b[4;1H35;10;3M\x1b8"), None);
        assert_eq!(text_before_cursor(&term, 80), "% ");
        // The shell types it out where the cursor is.
        assert_eq!(feed(&mut term, b"35;10;3M"), Some(Echoed { erase: 0 }));
        // Wide characters take one place each.
        term.vt_write("\r\n한글 ab".as_bytes());
        assert_eq!(text_before_cursor(&term, 80), "한글 ab");
        assert_eq!(text_before_cursor(&term, 2), "ab");
    }
}
