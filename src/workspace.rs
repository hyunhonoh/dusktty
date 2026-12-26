//! The window's contents: tabs, each split into panes, every pane a shell of its own,
//! here or on another machine.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    div, point, prelude::*, px, relative, size, AnyElement, App, Axis, Bounds, Context, DragMoveEvent, Entity,
    EntityId, ExternalPaths, FocusHandle, Focusable, Hsla, KeyDownEvent, Keystroke, MouseButton, Pixels, PromptButton, PromptLevel,
    Render, Subscription, TitlebarOptions, Window, WindowBounds, WindowOptions,
};

use crate::actions;
use crate::lang::t;

use crate::config::{ConfirmClose, Config, Current};
use crate::keys::KeyAction;
use crate::backend::{self, Cmd, Event};
use crate::palette::{Command, Palette, PaletteEvent, Pick};
use crate::layout;
use crate::pty;
use crate::ssh;
use crate::term::{hsla, PaneEvent, TermView, Typed};
use crate::transfer::{self, Update};
use crate::ui::Ui;

pub struct Workspace {
    config: Config,
    /// Points added to the configured font size with Cmd+= / Cmd+-, kept when the
    /// settings change (a theme tried, the appearance flipped).
    zoom: f32,
    tabs: Vec<Tab>,
    active: usize,
    subscriptions: HashMap<EntityId, [Subscription; 2]>,
    /// The shell behind each pane: for the folder a new pane starts in, or the
    /// connection a split of a remote pane goes on.
    backends: HashMap<EntityId, Backend>,
    next_split: usize,
    /// The palette while it is open, and what it is choosing.
    palette: Option<(Entity<Palette>, Subscription, Purpose)>,
    /// The `theme` line as it was before the palette started trying themes out.
    theme_before: Option<String>,
    /// The host list is being read for the palette (from WSL, that can take seconds).
    reading_hosts: bool,
    ui: Ui,
    /// A short message about something the app did, shown over the panes for a moment
    /// rather than written into a terminal a program is drawing.
    toast: Option<Toast>,
    toasts_shown: u64,
    /// File transfers report here.
    transfers: tokio::sync::mpsc::UnboundedSender<Update>,
    /// A pane of the tab being named, so the name goes to that tab even if another
    /// comes to the front meanwhile.
    renaming: Option<EntityId>,
}

enum Backend {
    /// With what it was opened with, kept for a layout while its shell hasn't
    /// started (a tab never shown since it was restored).
    Local(pty::Shell, pty::Spec),
    /// Held so the connection stays open while this pane is; files go over it too.
    Remote { spec: ssh::Spec, connection: ssh::Connection },
}

impl Backend {
    fn local(&self) -> Option<&pty::Shell> {
        match self {
            Backend::Local(shell, _) => Some(shell),
            Backend::Remote { .. } => None,
        }
    }
}

/// What the palette is open for.
#[derive(Clone, Copy, PartialEq)]
enum Purpose {
    Commands,
    /// Trying themes; leaving without one puts the saved theme back.
    Themes,
    /// Trying fonts, the same way.
    Fonts,
    Layouts,
    /// A name to save the window's layout under.
    LayoutName,
    Hosts,
    /// A remote path to download.
    Download,
    /// A name for the tab in front.
    TabName,
    /// A port to forward over the focused pane's connection.
    ForwardPort,
    /// The ports forwarded there, to pick one to stop.
    Forwards,
}

struct Tab {
    root: Node,
    /// The pane that had focus last; it gets it back when the tab is shown again.
    focused: Entity<TermView>,
    /// The focused pane fills the tab, the others hidden (Cmd+Shift+Enter).
    zoomed: bool,
    /// Something happened here while nobody was looking.
    mark: Option<Mark>,
    /// The name given by hand, in place of the program's title.
    name: Option<String>,
    /// What is typed goes to every pane (Cmd+Opt+I).
    broadcast: bool,
}

impl Tab {
    fn new(root: Node, focused: Entity<TermView>) -> Tab {
        Tab { root, focused, zoomed: false, mark: None, name: None, broadcast: false }
    }

    /// What was typed in `from`, into the tab's other panes. None while one pane
    /// fills the tab: what can't be seen isn't typed into. A password a program here
    /// asks for (echo off, as sudo reads it) goes only to panes asking for one too,
    /// not onto a shell's command line in plain sight. Remote programs don't say.
    fn mirror(&self, from: EntityId, typed: &Typed, backends: &HashMap<EntityId, Backend>, cx: &mut App) {
        if self.zoomed {
            return;
        }
        let password = |id: EntityId| backends.get(&id).and_then(Backend::local).is_some_and(pty::Shell::reading_password);
        let secret = password(from);
        let mut panes = Vec::new();
        self.root.panes(&mut panes);
        for view in panes.into_iter().filter(|v| v.entity_id() != from && (!secret || password(v.entity_id()))) {
            view.update(cx, |view, cx| view.typed_elsewhere(typed, cx));
        }
    }
}

/// What a tab out of sight shows on its label.
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    /// New output.
    Activity,
    /// The bell, or a notification.
    Bell,
}

enum Node {
    Pane(Entity<TermView>),
    /// `Horizontal` puts `first` left of `second`; `Vertical` puts it above.
    /// `ratio` is `first`'s share of the space; the divider between them can be dragged.
    Split { id: usize, axis: Axis, ratio: f32, first: Box<Node>, second: Box<Node> },
}

/// What is being dragged while a divider moves: the split it belongs to.
struct DividerDrag(usize);

impl Render for DividerDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A tab being dragged to a new place: where it was, and how it looks under the pointer.
#[derive(Clone)]
struct TabDrag {
    index: usize,
    label: String,
    ui: Ui,
}

impl Render for TabDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let ui = self.ui;
        div()
            .px(px(12.))
            .py(px(4.))
            .max_w(px(220.))
            .rounded(px(7.))
            .bg(ui.raised)
            .border_1()
            .border_color(ui.soft)
            .text_size(px(12.5))
            .text_color(ui.text)
            .truncate()
            .child(self.label.clone())
    }
}

/// Room to grab a divider, though only a 1px line is drawn.
const DIVIDER_GRIP: f32 = 5.0;
/// A pane dragged smaller than this stops shrinking.
const MIN_PANE: f32 = 40.0;

/// The first pane's share when the divider is `offset` into a split `length` long;
/// None when the split is too small to leave both panes their minimum.
fn drag_ratio(offset: f32, length: f32) -> Option<f32> {
    (length > 2.0 * MIN_PANE).then(|| (offset / length).clamp(MIN_PANE / length, 1.0 - MIN_PANE / length))
}

impl Node {
    fn panes(&self, out: &mut Vec<Entity<TermView>>) {
        match self {
            Node::Pane(view) => out.push(view.clone()),
            Node::Split { first, second, .. } => {
                first.panes(out);
                second.panes(out);
            }
        }
    }

    fn contains(&self, id: EntityId) -> bool {
        match self {
            Node::Pane(view) => view.entity_id() == id,
            Node::Split { first, second, .. } => first.contains(id) || second.contains(id),
        }
    }

    /// Put `new` next to the pane `id`, sharing its space evenly.
    fn split(&mut self, id: EntityId, new: Entity<TermView>, axis: Axis, split_id: usize) {
        match self {
            Node::Pane(view) if view.entity_id() == id => {
                let old = Node::Pane(view.clone());
                *self =
                    Node::Split { id: split_id, axis, ratio: 0.5, first: Box::new(old), second: Box::new(Node::Pane(new)) };
            }
            Node::Pane(_) => {}
            Node::Split { first, second, .. } => {
                if first.contains(id) {
                    first.split(id, new, axis, split_id);
                } else {
                    second.split(id, new, axis, split_id);
                }
            }
        }
    }

    fn set_ratio(&mut self, split_id: usize, value: f32) {
        if let Node::Split { id, ratio, first, second, .. } = self {
            if *id == split_id {
                *ratio = value;
            } else {
                first.set_ratio(split_id, value);
                second.set_ratio(split_id, value);
            }
        }
    }

    /// The tree without the pane `id`; its sibling takes the space. None if nothing is left.
    fn remove(self, id: EntityId) -> Option<Node> {
        match self {
            Node::Pane(view) if view.entity_id() == id => None,
            Node::Pane(view) => Some(Node::Pane(view)),
            Node::Split { id: split_id, axis, ratio, first, second } => match (first.remove(id), second.remove(id)) {
                (Some(first), Some(second)) => {
                    Some(Node::Split { id: split_id, axis, ratio, first: Box::new(first), second: Box::new(second) })
                }
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            },
        }
    }

    /// `shade` covers every pane but `focused`, so it is plain where typing goes.
    fn render(&self, divider: Hsla, focused: EntityId, shade: Option<Hsla>, cx: &mut Context<Workspace>) -> AnyElement {
        match self {
            Node::Pane(view) => div()
                .id(("pane", view.entity_id()))
                .relative()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(view.clone())
                .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_2().border_color(divider.opacity(1.0)))
                .on_drop(cx.listener({
                    let view = view.clone();
                    move |this, paths: &ExternalPaths, window, cx| this.dropped(&view, paths.paths().to_vec(), window, cx)
                }))
                .children(shade.filter(|_| view.entity_id() != focused).map(|c| div().absolute().inset_0().bg(c)))
                .into_any_element(),
            &Node::Split { id, axis, ratio, ref first, ref second } => {
                let (outer, grip, line) = match axis {
                    Axis::Horizontal => {
                        (div().flex_row(), div().w(px(DIVIDER_GRIP)).cursor_col_resize(), div().w(px(1.0)).h_full())
                    }
                    Axis::Vertical => {
                        (div().flex_col(), div().h(px(DIVIDER_GRIP)).cursor_row_resize(), div().h(px(1.0)).w_full())
                    }
                };
                let first_box = match axis {
                    Axis::Horizontal => div().w(relative(ratio)),
                    Axis::Vertical => div().h(relative(ratio)),
                };
                outer
                    .id(("split", id))
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(first_box.flex().flex_none().min_w_0().min_h_0().child(first.render(divider, focused, shade, cx)))
                    .child(
                        grip.id(("divider", id))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .child(line.bg(divider))
                            .on_drag(DividerDrag(id), |drag, _, _, cx| cx.new(|_| DividerDrag(drag.0))),
                    )
                    .child(div().flex().flex_1().min_w_0().min_h_0().child(second.render(divider, focused, shade, cx)))
                    .on_drag_move(cx.listener(move |this, event: &DragMoveEvent<DividerDrag>, _, cx| {
                        if event.drag(cx).0 != id {
                            return;
                        }
                        let (at, start, length) = match axis {
                            Axis::Horizontal => (event.event.position.x, event.bounds.left(), event.bounds.size.width),
                            Axis::Vertical => (event.event.position.y, event.bounds.top(), event.bounds.size.height),
                        };
                        if let Some(ratio) = drag_ratio(f32::from(at - start), f32::from(length)) {
                            this.tabs[this.active].root.set_ratio(id, ratio);
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    NewTab,
    Split(Axis),
    NewWindow,
    ClosePane,
    NextTab,
    PrevTab,
    GoToTab(usize),
    Focus(Direction),
    /// Font size up or down a point; 0 puts it back.
    Zoom(i8),
    CommandPalette,
    Find,
    Copy,
    Paste,
    ChooseTheme,
    ChooseFont,
    Settings,
    ShowLogs,
    RenameTab,
    ForwardPort,
    Forwards,
    ReloadSettings,
    OpenConfigFile,
    ClearScreen,
    /// Mouse reports, key modes and the alternate screen a dead program left on, off.
    ResetTerminal,
    /// The next pane in the tab (`true`) or the one before, Cmd+] / Cmd+[.
    CyclePane(bool),
    SaveLayout,
    OpenLayout,
    Connect,
    Download,
    SelectAll,
    ToggleFullScreen,
    /// The focused pane fills the tab, or the splits come back.
    ToggleSplitZoom,
    /// What is typed goes to every pane of the tab, or only to the focused one again.
    ToggleBroadcast,
    /// The scrollback to the shell's prompt this many commands down (up if negative).
    JumpToPrompt(isize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Workspace {
    /// `notices` (problems in the config file) are shown in the pane that gets the focus.
    pub fn new(window: &mut Window, cx: &mut Context<Self>, config: Config, notices: Vec<String>, start: Start) -> Self {
        crate::keyboard::watch_window(window);
        if config.start_in_english {
            crate::keyboard::english_at_start(window);
        }
        let config_ui = config.clone();
        let (transfers, mut transfer_updates) = tokio::sync::mpsc::unbounded_channel();
        cx.spawn_in(window, async move |this, cx| {
            while let Some(update) = transfer_updates.recv().await {
                if this.update_in(cx, |this, window, cx| this.transfer_update(update, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut this = Workspace {
            zoom: 0.0,
            config,
            tabs: Vec::new(),
            active: 0,
            subscriptions: HashMap::new(),
            backends: HashMap::new(),
            next_split: 0,
            palette: None,
            theme_before: None,
            reading_hosts: false,
            ui: Ui::new(&config_ui),
            toast: None,
            toasts_shown: 0,
            transfers,
            renaming: None,
        };
        cx.observe_global_in::<Current>(window, |this, window, cx| {
            let config = cx.global::<Current>().config.clone();
            this.apply_config(config, window, cx);
        })
        .detach();
        cx.observe_window_appearance(window, |this, window, cx| {
            let dark = crate::is_dark(window.appearance());
            if this.config.follows_appearance && dark != cx.global::<Current>().dark {
                Current::reload(cx, Some(dark));
            }
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                // Back to the window: what happened in the tab in front has been seen.
                if let Some(tab) = this.tabs.get_mut(this.active) {
                    tab.mark = None;
                }
                this.check_secure(window, cx);
                this.sync_title(window, cx);
                cx.notify();
            } else {
                // Never left on for the keyboard of the app now in front.
                crate::secure::set(false);
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(SECURE_CHECK).await;
            if this.update_in(cx, |this, window, cx| this.check_secure(window, cx)).is_err() {
                break;
            }
        })
        .detach();
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.should_close(window, cx)).unwrap_or(true)
        });
        match start {
            Start::Pane(launch) => {
                let view = this.open_pane(launch, window, cx);
                this.tabs.push(Tab::new(Node::Pane(view.clone()), view));
            }
            Start::Layout(layout) => {
                for (i, node) in layout.tabs.iter().enumerate() {
                    let (root, focused) = this.build(node, window, cx);
                    let mut tab = Tab::new(root, focused);
                    tab.name = layout.names.get(i).filter(|n| !n.is_empty()).cloned();
                    this.tabs.push(tab);
                }
                this.active = layout.active.min(this.tabs.len().saturating_sub(1));
            }
        }
        this.update_shown(cx);
        let first = this.tabs[this.active].focused.clone();
        let hint = this.config.shortcut_hint.then(|| hint().to_string());
        first.update(cx, |view, _| {
            for text in notices.into_iter().chain(hint) {
                view.notice(&text);
            }
        });
        window.focus(&first.focus_handle(cx));
        this.sync_title(window, cx);
        this
    }

    /// Panes for a layout node; the first pane is the one to focus.
    fn build(&mut self, node: &layout::Node, window: &mut Window, cx: &mut Context<Self>) -> (Node, Entity<TermView>) {
        match node {
            layout::Node::Pane { cwd, input, command, ssh, ssh_config } => {
                let remote = ssh.as_deref().map(|dest| (dest, ssh::Spec::parse(dest)));
                if let Some((_, Some(mut spec))) = remote.clone() {
                    spec.home = ssh_config.as_deref().and_then(crate::wsl::SshConfig::parse);
                    let view = self.open_pane(Launch::Remote(spec), window, cx);
                    return (Node::Pane(view.clone()), view);
                }
                let cwd = cwd.as_deref().map(|p| match crate::config::after_tilde(p).zip(crate::config::home()) {
                    Some((rest, home)) => home.join(rest),
                    None => PathBuf::from(p),
                });
                let spec = pty::Spec { command: command.clone(), input: input.clone(), cwd };
                let view = self.open_pane(Launch::Local(spec), window, cx);
                if let Some((dest, None)) = remote {
                    view.update(cx, |view, _| view.notice(&t!("layout.bad_ssh", dest = dest)));
                }
                (Node::Pane(view.clone()), view)
            }
            layout::Node::Split { direction, ratio, first, second } => {
                let (first, focused) = self.build(first, window, cx);
                let (second, _) = self.build(second, window, cx);
                self.next_split += 1;
                let axis = match direction {
                    layout::Direction::Right => Axis::Horizontal,
                    layout::Direction::Down => Axis::Vertical,
                };
                let split =
                    Node::Split { id: self.next_split, axis, ratio: ratio.clamp(0.05, 0.95), first: Box::new(first), second: Box::new(second) };
                (split, focused)
            }
        }
    }

    /// This window as a layout: tabs, splits, and each pane's folder, plus the
    /// program in front of it when that is one that reconnects (ssh, herdr, ...).
    pub fn snapshot(&self, window: &Window, cx: &App) -> layout::Layout {
        // The size it would go back to: right for a maximized or minimized window too
        // (whose own bounds are the screen, or off it at -32000 on Windows).
        let b = window.window_bounds().get_bounds();
        layout::Layout {
            tabs: self.tabs.iter().map(|tab| self.save_node(&tab.root, cx)).collect(),
            names: if self.tabs.iter().any(|t| t.name.is_some()) {
                self.tabs.iter().map(|t| t.name.clone().unwrap_or_default()).collect()
            } else {
                Vec::new()
            },
            active: self.active,
            bounds: Some(layout::WindowBounds {
                x: f32::from(b.origin.x),
                y: f32::from(b.origin.y),
                width: f32::from(b.size.width),
                height: f32::from(b.size.height),
            }),
        }
    }

    fn save_node(&self, node: &Node, cx: &App) -> layout::Node {
        match node {
            Node::Pane(view) => {
                let backend = self.backends.get(&view.entity_id());
                if let Some(Backend::Remote { spec, .. }) = backend {
                    return layout::Node::Pane {
                        cwd: None,
                        input: None,
                        command: None,
                        ssh: Some(spec.destination()),
                        ssh_config: spec.home.as_ref().map(crate::wsl::SshConfig::name),
                    };
                }
                let Some(Backend::Local(shell, spec)) = backend else {
                    return layout::Node::Pane { cwd: None, input: None, command: None, ssh: None, ssh_config: None };
                };
                // Never started: keep what it was to start with.
                let (cwd, input) = if shell.started() {
                    (shell.cwd().or_else(|| view.read(cx).reported_cwd()), shell.reconnecting_command())
                } else {
                    (spec.cwd.clone(), spec.input.clone())
                };
                // Never a password given on the command line (`-e plink -pw ...`).
                let mut command = shell.command.as_deref().map(crate::cli::line_without_password);
                // A WSL shell comes back in the folder it was in there.
                if let Some(distro) = shell.command.as_deref().filter(|_| cfg!(windows)).and_then(crate::wsl::distro_of) {
                    let view = view.read(cx);
                    let folder = shell.wsl_cwd().or_else(|| view.reported_path().filter(|_| view.reports_wsl_folder()));
                    if let Some(folder) = folder {
                        command = Some(crate::wsl::command(distro.as_deref(), Some(&folder)));
                    }
                }
                layout::Node::Pane { cwd: cwd.map(|p| p.display().to_string()), input, command, ssh: None, ssh_config: None }
            }
            Node::Split { axis, ratio, first, second, .. } => layout::Node::Split {
                direction: match axis {
                    Axis::Horizontal => layout::Direction::Right,
                    Axis::Vertical => layout::Direction::Down,
                },
                ratio: *ratio,
                first: Box::new(self.save_node(first, cx)),
                second: Box::new(self.save_node(second, cx)),
            },
        }
    }

    /// Files dropped on a pane: to the server for a remote one (into the folder its
    /// shell last reported, else the home folder); typed as paths into a local one.
    fn dropped(&mut self, view: &Entity<TermView>, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&view.focus_handle(cx));
        match self.backends.get(&view.entity_id()) {
            Some(Backend::Remote { connection, .. }) => {
                let dir = view.read(cx).reported_path();
                // Say where: a shell that doesn't report its folder sends files home.
                let place = match &dir {
                    Some(dir) => dir.clone(),
                    None => t!("upload.home").to_string(),
                };
                let text = match paths.as_slice() {
                    [one] => t!("upload.one", name = one.file_name().map(|n| n.to_string_lossy()).unwrap_or_default(), place = place),
                    many => t!("upload.many", count = many.len(), place = place),
                };
                transfer::upload(connection.clone(), paths, dir, self.transfers.clone());
                self.notice(&text, cx);
            }
            backend => {
                // In WSL (started as the pane's command, or a shell there that reports
                // its folder) the paths are written as WSL sees them.
                let local = backend.and_then(Backend::local);
                let wsl = cfg!(windows)
                    && (local.is_some_and(pty::Shell::runs_wsl) || view.read(cx).reports_wsl_folder());
                let powershell = local.is_some_and(pty::Shell::runs_powershell);
                let typed: Vec<String> = paths
                    .iter()
                    .map(|p| {
                        let path = p.to_string_lossy();
                        match crate::cli::wsl_path(&path).filter(|_| wsl) {
                            Some(unix) => crate::cli::shell_quote(&unix),
                            None if cfg!(windows) && !wsl => crate::cli::typed_windows_path(&path, powershell),
                            None => crate::cli::shell_quote(&path),
                        }
                    })
                    .collect();
                let text = typed.join(" ") + " ";
                view.update(cx, |view, _| view.send_input(text.into_bytes()));
            }
        }
    }

    fn transfer_update(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        if let Update::Done { text, .. } | Update::Failed(text) = &update {
            crate::log::log!("transfer: {text}");
        }
        match update {
            Update::Progress(text) | Update::Done { text, reveal: None } => self.notice(&text, cx),
            Update::Failed(text) => self.show_toast(&text, None, TOAST_LONG, cx),
            // Not opened by itself: that would take the keyboard away from the terminal.
            Update::Done { text, reveal: Some(path) } => self.show_toast(&text, Some(path), TOAST_LONG, cx),
            Update::Replace { name, folder, reply } => {
                let (question, yes) = if folder {
                    (t!("replace.folder", name = name), t!("replace.merge"))
                } else {
                    (t!("replace.file", name = name), t!("replace.replace"))
                };
                let buttons = [PromptButton::Cancel(t!("replace.skip").into()), PromptButton::Other(yes.into())];
                let answer = window.prompt(PromptLevel::Warning, &question, None, &buttons, cx);
                cx.spawn(async move |_, _| {
                    let _ = reply.send(answer.await == Ok(1));
                })
                .detach();
            }
        }
    }

    /// A message over the panes that goes away by itself.
    /// The SSH connection of the pane in front, when it is a remote one.
    fn focused_connection(&self) -> Option<ssh::Connection> {
        match self.backends.get(&self.tabs[self.active].focused.entity_id()) {
            Some(Backend::Remote { connection, .. }) => Some(connection.clone()),
            _ => None,
        }
    }

    fn notice(&mut self, text: &str, cx: &mut Context<Self>) {
        self.show_toast(text, None, TOAST_TIME, cx);
    }

    /// A message that goes away by itself after `time`, or when clicked; `reveal` is
    /// a file the click shows in the Finder.
    fn show_toast(&mut self, text: &str, reveal: Option<PathBuf>, time: std::time::Duration, cx: &mut Context<Self>) {
        self.toasts_shown += 1;
        let id = self.toasts_shown;
        self.toast = Some(Toast { text: text.to_string(), id, reveal, brief: false });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(time).await;
            let _ = this.update(cx, |this, cx| {
                if this.toast.as_ref().is_some_and(|t| t.id == id) {
                    this.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn add_pane(
        &mut self,
        events: tokio::sync::mpsc::Receiver<Event>,
        cmds: tokio::sync::mpsc::UnboundedSender<Cmd>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TermView> {
        let config = self.config.clone();
        let size = self.font_size();
        let view = cx.new(|cx| {
            let mut view = TermView::new(window, cx, events, cmds, &config);
            view.set_font_size(size, cx);
            view
        });
        let on_event = cx.subscribe_in(&view, window, |this, view, event, window, cx| match event {
            PaneEvent::TitleChanged => {
                this.sync_title(window, cx);
                cx.notify();
            }
            PaneEvent::Close => this.close_pane(view.entity_id(), window, cx),
            PaneEvent::Reconnect => this.reconnect(view, window, cx),
            PaneEvent::Bell => this.attention(view, window, cx),
            PaneEvent::Notify { title, body } => {
                if this.config.desktop_notifications && !this.looking_at(view, window) {
                    let title = match title.is_empty() {
                        true => this.tabs.iter().find(|t| t.root.contains(view.entity_id())).map(|t| this.tab_title(t, cx)),
                        false => Some(title.clone()),
                    };
                    crate::alert::notify(title.as_deref().unwrap_or(NAME), body);
                    crate::log::log!("desktop notification posted");
                }
                this.attention(view, window, cx);
            }
            PaneEvent::Typed(typed) => {
                if let Some(tab) = this.tabs.iter().find(|t| t.broadcast && t.root.contains(view.entity_id())) {
                    tab.mirror(view.entity_id(), typed, &this.backends, cx);
                }
            }
            // Briefly: a selection is made often, and this only says it took. Not over
            // another message (a download to show, a failure), which matters more.
            PaneEvent::Copied => {
                if this.config.copy_notice && this.toast.as_ref().is_none_or(|t| t.brief) {
                    this.show_toast(t!("toast.copied"), None, COPIED_TIME, cx);
                    if let Some(toast) = &mut this.toast {
                        toast.brief = true;
                    }
                }
            }
            PaneEvent::Activity => {
                let active = this.active;
                if let Some((i, tab)) = this.tabs.iter_mut().enumerate().find(|(_, t)| t.root.contains(view.entity_id())) {
                    if i != active && tab.mark.is_none() {
                        tab.mark = Some(Mark::Activity);
                        cx.notify();
                    }
                }
            }
        });
        let weak = view.downgrade();
        let on_focus = cx.on_focus(&view.focus_handle(cx), window, move |this, window, cx| {
            if let Some(view) = weak.upgrade() {
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.root.contains(view.entity_id())) {
                    tab.focused = view;
                }
                this.sync_title(window, cx);
                cx.notify();
            }
        });
        self.subscriptions.insert(view.entity_id(), [on_event, on_focus]);
        view
    }

    /// A pane with a new shell, local or remote.
    fn open_pane(&mut self, launch: Launch, window: &mut Window, cx: &mut Context<Self>) -> Entity<TermView> {
        let c = backend::channels();
        let backend = match launch {
            Launch::Local(spec) => {
                Backend::Local(pty::spawn(spec.clone(), self.config.term.clone(), c.shell_events, c.shell_cmds), spec)
            }
            Launch::Remote(mut spec) => {
                spec.home.get_or_insert_with(|| self.ssh_context());
                let pane = ssh::Pane { events: c.shell_events, cmds: c.shell_cmds };
                let connection = ssh::open(spec.clone(), self.config.term.clone(), pane);
                Backend::Remote { spec, connection }
            }
        };
        let view = self.add_pane(c.events, c.cmds, window, cx);
        self.backends.insert(view.entity_id(), backend);
        view
    }

    /// The same destination again in a pane whose connection dropped.
    fn reconnect(&mut self, view: &Entity<TermView>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Backend::Remote { spec, .. }) = self.backends.get(&view.entity_id()) else { return };
        let spec = spec.clone();
        let c = backend::channels();
        let pane = ssh::Pane { events: c.shell_events, cmds: c.shell_cmds };
        let connection = ssh::open(spec.clone(), self.config.term.clone(), pane);
        self.backends.insert(view.entity_id(), Backend::Remote { spec, connection });
        view.update(cx, |view, cx| view.reattach(c.events, c.cmds, window, cx));
    }

    /// What a new tab or split runs: another shell on the focused pane's connection if
    /// it is remote, in its WSL distribution if it is a WSL shell, else a local one in
    /// its folder.
    fn new_pane_spec(&self, cx: &App) -> Launch {
        let focused = self.tabs.get(self.active).map(|t| t.focused.entity_id());
        let backend = focused.and_then(|id| self.backends.get(&id));
        if let Some(Backend::Remote { spec, .. }) = backend {
            return Launch::Remote(spec.clone());
        }
        let wsl = backend.and_then(Backend::local).and_then(|s| s.command.as_deref()).filter(|_| cfg!(windows));
        if let Some(distro) = wsl.and_then(crate::wsl::distro_of) {
            let view = self.tabs[self.active].focused.read(cx);
            // The relay knows the shell's folder; through ConPTY only the shell can say.
            let relayed = backend.and_then(Backend::local).and_then(pty::Shell::wsl_cwd);
            let cwd = relayed.or_else(|| view.reported_path().filter(|_| view.reports_wsl_folder()));
            return Launch::Local(pty::Spec { command: Some(crate::wsl::command(distro.as_deref(), cwd.as_deref())), ..Default::default() });
        }
        // Ghostty's `command` is what every new pane runs (`wsl.exe` on Windows).
        Launch::Local(pty::Spec { command: self.config.command.clone(), cwd: self.focused_cwd(cx), ..Default::default() })
    }

    /// Where a connection opened now is from, for `ssh-config = auto`: the focused
    /// pane's WSL distribution, the `~/.ssh` of the connection it shows, or this machine.
    fn ssh_context(&self) -> crate::wsl::SshConfig {
        let focused = self.tabs.get(self.active).map(|t| t.focused.entity_id());
        match focused.and_then(|id| self.backends.get(&id)) {
            Some(Backend::Remote { spec, .. }) => spec.home.clone().unwrap_or(crate::wsl::SshConfig::Here),
            Some(backend) => {
                let command = backend.local().and_then(|s| s.command.as_deref()).filter(|_| cfg!(windows));
                match command.and_then(crate::wsl::distro_of) {
                    Some(distro) => crate::wsl::SshConfig::Wsl(distro),
                    None => crate::wsl::SshConfig::Here,
                }
            }
            None => crate::wsl::SshConfig::Here,
        }
    }

    /// The folder the focused pane is in, for a new pane to start in: where its shell
    /// process is, else what the shell last reported (OSC 7). The report comes only
    /// with a prompt, so after `cd dir; long-command` it still names the old folder.
    fn focused_cwd(&self, cx: &App) -> Option<PathBuf> {
        let view = &self.tabs.get(self.active)?.focused;
        let shell = self.backends.get(&view.entity_id()).and_then(Backend::local);
        shell.and_then(pty::Shell::cwd).or_else(|| view.read(cx).reported_cwd())
    }

    fn run(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match action {
            Action::NewTab => {
                let view = self.open_pane(self.new_pane_spec(cx), window, cx);
                self.tabs.push(Tab::new(Node::Pane(view.clone()), view));
                self.select_tab(self.tabs.len() - 1, window, cx);
            }
            Action::Split(axis) => {
                let view = self.open_pane(self.new_pane_spec(cx), window, cx);
                self.next_split += 1;
                let tab = &mut self.tabs[self.active];
                tab.zoomed = false;
                tab.root.split(tab.focused.entity_id(), view.clone(), axis, self.next_split);
                if tab.broadcast {
                    view.update(cx, |view, cx| view.set_broadcast(true, cx));
                }
                tab.focused = view.clone();
                window.focus(&view.focus_handle(cx));
            }
            Action::NewWindow => {
                // A shell on this machine even from a remote pane: a new tab or split is
                // for more of the same, a new window for something else. From a local
                // pane it keeps the folder (and the WSL distribution), as Ghostty does.
                let spec = match self.new_pane_spec(cx) {
                    Launch::Remote(_) => {
                        Launch::Local(pty::Spec { command: self.config.command.clone(), cwd: self.config.first_cwd(), ..Default::default() })
                    }
                    local => local,
                };
                let (config, near) = (self.config.clone(), window.bounds());
                cx.defer(move |cx| open_window(cx, config, Vec::new(), Start::Pane(spec), Some(near)));
            }
            Action::CommandPalette => self.toggle_palette(window, cx),
            Action::ChooseTheme => self.choose_theme(window, cx),
            Action::ChooseFont => self.choose_font(window, cx),
            Action::SaveLayout => {
                if self.palette.is_some() {
                    self.close_palette(window, cx);
                }
                // The names there are, so one can be picked to save over.
                let items = layout::names()
                    .into_iter()
                    .map(|n| Command { label: n.clone(), keywords: "", keys: "", pick: Pick::Text(n) })
                    .collect();
                self.open_palette(items, t!("palette.layout_name"), None, Purpose::LayoutName, window, cx);
            }
            Action::Connect => {
                if self.palette.is_some() {
                    self.close_palette(window, cx);
                }
                // Off this thread: a WSL distribution's `~/.ssh` may take starting it.
                if self.reading_hosts {
                    return true;
                }
                self.reading_hosts = true;
                let from = self.ssh_context();
                if !crate::wsl::ssh_home_ready(&from) {
                    self.notice(t!("host.reading_wsl"), cx);
                }
                cx.spawn_in(window, async move |this, cx| {
                    let names = {
                        let from = from.clone();
                        cx.background_executor().spawn(async move { crate::hosts::names(&crate::wsl::ssh_home(&from)) }).await
                    };
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.reading_hosts = false;
                        // Something else opened meanwhile: the list isn't wanted any more.
                        if this.palette.is_some() {
                            return;
                        }
                        let problem = crate::wsl::ssh_home_problem(&from);
                        if let Some(why) = &problem {
                            this.notice(&t!("ssh.wsl_unreadable", why = why), cx);
                        }
                        let names = if problem.is_some() { Vec::new() } else { names };
                        let items =
                            names.into_iter().map(|n| Command { label: n.clone(), keywords: "", keys: "", pick: Pick::Text(n) }).collect();
                        this.open_palette(items, t!("palette.host"), None, Purpose::Hosts, window, cx);
                    });
                })
                .detach();
            }
            Action::OpenLayout => {
                if self.palette.is_some() {
                    self.close_palette(window, cx);
                }
                let names = layout::names();
                if names.is_empty() {
                    self.notice(t!("layout.none_saved"), cx);
                } else {
                    let items = names.into_iter().map(|n| Command { label: n.clone(), keywords: "", keys: "", pick: Pick::Layout(n) }).collect();
                    self.open_palette(items, t!("palette.layouts"), None, Purpose::Layouts, window, cx);
                }
            }
            Action::Settings => cx.defer(crate::settings::open),
            Action::ShowLogs => crate::log::show(),
            Action::RenameTab => self.rename_tab(window, cx),
            Action::ForwardPort => {
                if self.palette.is_some() {
                    self.close_palette(window, cx);
                }
                if self.focused_connection().is_some() {
                    self.open_palette(Vec::new(), t!("palette.forward"), None, Purpose::ForwardPort, window, cx);
                } else {
                    self.notice(t!("forward.remote_only"), cx);
                }
            }
            Action::Forwards => {
                if self.palette.is_some() {
                    self.close_palette(window, cx);
                }
                let Some(connection) = self.focused_connection() else {
                    self.notice(t!("forward.remote_only"), cx);
                    return true;
                };
                cx.spawn_in(window, async move |this, cx| {
                    let forwards = connection.forwards().await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        if forwards.is_empty() {
                            return this.notice(t!("forward.none"), cx);
                        }
                        let items = forwards
                            .iter()
                            .map(|f| Command {
                                label: f.describe(),
                                keywords: "",
                                keys: "",
                                pick: Pick::Text(format!("{}:{}", f.bind, f.port)),
                            })
                            .collect();
                        this.open_palette(items, t!("palette.forwards"), None, Purpose::Forwards, window, cx);
                    });
                })
                .detach();
            }
            Action::Download => {
                if self.palette.is_some() {
                    self.close_palette(window, cx);
                }
                let focused = self.tabs[self.active].focused.entity_id();
                if matches!(self.backends.get(&focused), Some(Backend::Remote { .. })) {
                    self.open_palette(Vec::new(), t!("palette.download"), None, Purpose::Download, window, cx);
                } else {
                    self.notice(t!("download.remote_only"), cx);
                }
            }
            Action::Copy => {
                let view = self.tabs[self.active].focused.clone();
                view.update(cx, |view, cx| {
                    view.copy_selection(cx);
                });
            }
            Action::SelectAll => {
                let view = self.tabs[self.active].focused.clone();
                view.update(cx, |view, cx| view.select_all(cx));
            }
            Action::ToggleFullScreen => window.toggle_fullscreen(),
            Action::ToggleSplitZoom => {
                let tab = &mut self.tabs[self.active];
                if matches!(tab.root, Node::Split { .. }) {
                    tab.zoomed = !tab.zoomed;
                    let view = tab.focused.clone();
                    window.focus(&view.focus_handle(cx));
                }
            }
            Action::Paste => {
                let view = self.tabs[self.active].focused.clone();
                view.update(cx, |view, cx| view.paste(window, cx));
            }
            Action::ToggleBroadcast => {
                let tab = &mut self.tabs[self.active];
                tab.broadcast = !tab.broadcast;
                let on = tab.broadcast;
                let mut panes = Vec::new();
                tab.root.panes(&mut panes);
                for view in panes {
                    view.update(cx, |view, cx| view.set_broadcast(on, cx));
                }
                let keys = if cfg!(target_os = "macos") { "⌘⌥I" } else { "Ctrl+Shift+I" };
                let text = if on { t!("broadcast.on", keys = keys) } else { t!("broadcast.off").to_string() };
                self.notice(&text, cx);
                self.sync_title(window, cx);
            }
            Action::JumpToPrompt(delta) => {
                let view = self.tabs[self.active].focused.clone();
                return view.update(cx, |view, cx| view.jump_to_prompt(delta, cx));
            }
            Action::Find => {
                let view = self.tabs[self.active].focused.clone();
                view.update(cx, |view, cx| view.open_search(window, cx));
            }
            Action::ClosePane => {
                let view = self.tabs[self.active].focused.clone();
                match self.close_question(&view, cx) {
                    Some(question) => {
                        let id = view.entity_id();
                        self.confirm(question, window, cx, move |this, window, cx| this.close_pane(id, window, cx));
                    }
                    None => self.close_pane(view.entity_id(), window, cx),
                }
            }
            Action::NextTab | Action::PrevTab | Action::GoToTab(_) => {
                let n = self.tabs.len();
                let to = match action {
                    Action::NextTab => (self.active + 1) % n,
                    Action::PrevTab => (self.active + n - 1) % n,
                    Action::GoToTab(i) if i < n => i,
                    // No such tab: the key belongs to the program.
                    _ => return false,
                };
                self.select_tab(to, window, cx);
            }
            // With no pane that way, Alt+arrow belongs to the program.
            Action::Focus(dir) => return self.move_focus(dir, window, cx),
            Action::Zoom(steps) => {
                self.zoom = if steps == 0 { 0.0 } else { self.zoom + steps as f32 };
                // Not past the limits, so the way back is as many steps as the way there.
                self.zoom = self.font_size() - self.config.font_size;
                let size = self.font_size();
                for view in self.panes() {
                    view.update(cx, |view, cx| view.set_font_size(size, cx));
                }
            }
            Action::ReloadSettings => {
                Current::reload(cx, None);
                // The message below in the language just read.
                crate::apply_language(cx);
                let problems = cx.global::<Current>().problems.len();
                if problems == 0 {
                    self.notice(t!("settings.reloaded"), cx);
                } else {
                    self.notice(&t!("settings.reloaded_problems", count = problems), cx);
                }
            }
            Action::OpenConfigFile => {
                if let Err(e) = crate::config::open_in_editor() {
                    self.notice(&e, cx);
                }
            }
            Action::ClearScreen => {
                let view = self.tabs[self.active].focused.clone();
                return view.update(cx, |view, cx| view.clear_screen(cx));
            }
            Action::ResetTerminal => {
                let view = self.tabs[self.active].focused.clone();
                return view.update(cx, |view, cx| view.reset_modes(cx));
            }
            Action::CyclePane(forward) => {
                let tab = &mut self.tabs[self.active];
                let mut panes = Vec::new();
                tab.root.panes(&mut panes);
                if panes.len() < 2 {
                    return false;
                }
                tab.zoomed = false;
                let at = panes.iter().position(|v| v.entity_id() == tab.focused.entity_id()).unwrap_or(0);
                let to = if forward { (at + 1) % panes.len() } else { (at + panes.len() - 1) % panes.len() };
                window.focus(&panes[to].focus_handle(cx));
            }
        }
        cx.notify();
        true
    }

    /// New settings for every pane, the title bar and the palette. A font zoomed with
    /// Cmd+= starts over at the configured size.
    fn apply_config(&mut self, config: Config, window: &mut Window, cx: &mut Context<Self>) {
        window.set_background_appearance(crate::config::window_background(&config));
        self.ui = Ui::new(&config);
        self.config = config;
        let (config, size) = (self.config.clone(), self.font_size());
        for view in self.panes() {
            view.update(cx, |view, cx| {
                view.apply_config(window, &config, cx);
                view.set_font_size(size, cx);
            });
        }
        cx.notify();
    }

    fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            return self.close_palette(window, cx);
        }
        let mut items = commands();
        let distros = crate::wsl::distros();
        // With WSL there, the way back to a Windows shell from a WSL tab too.
        if !distros.is_empty() {
            items.push(Command { label: t!("cmd.cmd_tab").into(), keywords: "cmd windows command prompt new tab 명령 프롬프트 새 탭", keys: "", pick: Pick::Shell(None) });
        }
        items.extend(distros.into_iter().map(|d| Command {
            label: t!("cmd.wsl_tab", name = d.name),
            keywords: "wsl linux new tab 리눅스 새 탭",
            keys: "",
            pick: Pick::Shell(Some(crate::wsl::command(Some(&d.name), None))),
        }));
        self.open_palette(items, t!("palette.commands"), None, Purpose::Commands, window, cx);
    }

    /// Every theme in the list; moving through it tries each, Enter keeps one.
    pub fn choose_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(window, cx);
        }
        let themes = crate::config::theme_names()
            .into_iter()
            .map(|name| Command { label: name.clone(), keywords: "", keys: "", pick: Pick::Theme(name) })
            .collect();
        // The theme in use, also when the setting is a light/dark pair.
        let dark = cx.global::<Current>().dark;
        let current = self.config.theme.as_deref().map(|t| crate::config::theme_name(t, dark).to_string());
        self.theme_before = self.config.theme_setting.clone();
        self.open_palette(themes, t!("palette.themes"), current.as_deref(), Purpose::Themes, window, cx);
    }

    /// The monospaced fonts; moving through the list tries each, Enter keeps one.
    pub fn choose_font(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(window, cx);
        }
        let fonts = crate::fonts::monospace(window)
            .into_iter()
            .map(|name| Command { label: name.clone(), keywords: "", keys: "", pick: Pick::Font(name) })
            .collect();
        let current = self.config.font.clone();
        self.open_palette(fonts, t!("palette.fonts"), Some(&current), Purpose::Fonts, window, cx);
    }

    fn open_palette(
        &mut self,
        items: Vec<Command>,
        placeholder: &'static str,
        current: Option<&str>,
        purpose: Purpose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ui = self.ui;
        let typed = match purpose {
            Purpose::LayoutName => Some(t!("palette.typed_layout")),
            Purpose::Hosts => Some(t!("palette.typed_host")),
            Purpose::Download => Some(t!("palette.typed_download")),
            Purpose::TabName => Some(t!("palette.typed_tab_name")),
            Purpose::ForwardPort => Some(t!("palette.typed_forward")),
            _ => None,
        };
        let palette = cx.new(|cx| Palette::new(items, placeholder, current, typed, ui, cx));
        let events = cx.subscribe_in(&palette, window, |this, _, event, window, cx| match event {
            PaletteEvent::Run(action) => {
                let action = *action;
                this.close_palette(window, cx);
                this.run(action, window, cx);
            }
            PaletteEvent::Theme { name, commit: false } => Current::preview(cx, &format!("theme = {name}")),
            PaletteEvent::Theme { name, commit: true } => {
                let value = crate::config::with_theme(this.theme_before.as_deref(), name, cx.global::<Current>().dark);
                let saved = crate::config::save_setting("theme", &value);
                this.close_palette(window, cx);
                Current::reload(cx, None);
                if let Err(e) = saved {
                    this.notice(&t!("theme.save_failed", error = e), cx);
                }
            }
            PaletteEvent::Font { name, commit: false } => Current::preview(cx, &format!("font-family = \"{name}\"")),
            PaletteEvent::Font { name, commit: true } => {
                let saved = crate::config::save_setting("font-family", &format!("\"{name}\""));
                this.close_palette(window, cx);
                Current::reload(cx, None);
                if let Err(e) = saved {
                    this.notice(&t!("font.save_failed", error = e), cx);
                }
            }
            PaletteEvent::Text(text) if this.palette.as_ref().is_some_and(|(_, _, p)| *p == Purpose::ForwardPort) => {
                this.close_palette(window, cx);
                let Some(forward) = crate::hosts::parse_forward_request(text) else {
                    return this.notice(&t!("forward.bad", text = text), cx);
                };
                let Some(connection) = this.focused_connection() else { return };
                let described = forward.describe();
                cx.spawn(async move |this, cx| {
                    let text = match connection.forward(forward).await {
                        Ok(()) => t!("tunnel.open", forward = described),
                        Err(e) => t!("tunnel.failed", forward = described, error = e),
                    };
                    let _ = this.update(cx, |this, cx| this.notice(&text, cx));
                })
                .detach();
            }
            PaletteEvent::Text(address) if this.palette.as_ref().is_some_and(|(_, _, p)| *p == Purpose::Forwards) => {
                this.close_palette(window, cx);
                let Some((bind, port)) = address.rsplit_once(':').and_then(|(b, p)| Some((b.to_string(), p.parse::<u16>().ok()?))) else {
                    return;
                };
                let Some(connection) = this.focused_connection() else { return };
                cx.spawn(async move |this, cx| {
                    if connection.unforward(bind, port).await {
                        let _ = this.update(cx, |this, cx| this.notice(&t!("forward.closed", port = port), cx));
                    }
                })
                .detach();
            }
            PaletteEvent::Text(path) if this.palette.as_ref().is_some_and(|(_, _, p)| *p == Purpose::Download) => {
                this.close_palette(window, cx);
                let view = this.tabs[this.active].focused.clone();
                if let Some(Backend::Remote { connection, .. }) = this.backends.get(&view.entity_id()) {
                    let dir = view.read(cx).reported_path();
                    transfer::download(connection.clone(), path.clone(), dir, this.transfers.clone());
                    this.notice(&t!("download.started", path = path), cx);
                }
            }
            PaletteEvent::Text(name) if this.palette.as_ref().is_some_and(|(_, _, p)| *p == Purpose::TabName) => {
                this.close_palette(window, cx);
                let name = name.trim();
                let pane = this.renaming.take();
                if let Some(tab) = this.tabs.iter_mut().find(|t| pane.is_some_and(|id| t.root.contains(id))) {
                    tab.name = (!name.is_empty()).then(|| name.to_string());
                }
                this.sync_title(window, cx);
                cx.notify();
            }
            PaletteEvent::Text(text) if this.palette.as_ref().is_some_and(|(_, _, p)| *p == Purpose::Hosts) => {
                this.close_palette(window, cx);
                match ssh::Spec::parse(text) {
                    Some(spec) => {
                        let view = this.open_pane(Launch::Remote(spec), window, cx);
                        this.tabs.push(Tab::new(Node::Pane(view.clone()), view));
                        this.select_tab(this.tabs.len() - 1, window, cx);
                    }
                    None => this.notice(&t!("host.bad", text = text), cx),
                }
            }
            PaletteEvent::Text(name) => {
                this.close_palette(window, cx);
                let snapshot = this.snapshot(window, cx);
                let replacing = layout::names().iter().any(|n| n == name);
                match layout::save(name, &snapshot) {
                    Ok(path) if replacing => this.notice(&t!("layout.replaced", name = name, path = tilde(&path)), cx),
                    Ok(path) => this.notice(&t!("layout.saved", name = name, path = tilde(&path)), cx),
                    Err(e) => this.notice(&t!("layout.save_failed", error = e), cx),
                }
            }
            PaletteEvent::Shell(line) => {
                this.close_palette(window, cx);
                let spec = pty::Spec { command: line.clone(), ..Default::default() };
                let view = this.open_pane(Launch::Local(spec), window, cx);
                this.tabs.push(Tab::new(Node::Pane(view.clone()), view));
                this.select_tab(this.tabs.len() - 1, window, cx);
            }
            PaletteEvent::Layout(name) => {
                this.close_palette(window, cx);
                match layout::load(name) {
                    Ok(layout) => {
                        let (config, near) = (this.config.clone(), window.bounds());
                        cx.defer(move |cx| open_window(cx, config, Vec::new(), Start::Layout(layout), Some(near)));
                    }
                    Err(e) => this.notice(&e, cx),
                }
            }
            PaletteEvent::Dismiss => {
                // A theme only tried goes back to the saved one.
                let trying = this.palette.as_ref().is_some_and(|(_, _, p)| matches!(p, Purpose::Themes | Purpose::Fonts));
                this.close_palette(window, cx);
                if trying {
                    Current::reload(cx, None);
                }
            }
        });
        window.focus(&palette.focus_handle(cx));
        self.palette = Some((palette, events, purpose));
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        window.focus(&self.tabs[self.active].focused.focus_handle(cx));
        cx.notify();
    }

    /// The configured font size with the zoom on top.
    fn font_size(&self) -> f32 {
        (self.config.font_size + self.zoom).clamp(6.0, 72.0)
    }

    fn select_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = index;
        self.tabs[index].mark = None;
        self.update_shown(cx);
        // The palette keeps the keys while it is open (a pane closing elsewhere
        // mustn't send the rest of a typed path into a shell).
        if self.palette.is_none() {
            window.focus(&self.tabs[index].focused.focus_handle(cx));
        }
        self.sync_title(window, cx);
        cx.notify();
    }

    /// Asks for a name for the tab in front, the one it has filled in; an empty name
    /// gives back the program's title.
    fn rename_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(window, cx);
        }
        let Some(tab) = self.tabs.get(self.active) else { return };
        let current = tab.name.clone().unwrap_or_default();
        self.renaming = Some(tab.focused.entity_id());
        self.open_palette(Vec::new(), t!("palette.tab_name"), None, Purpose::TabName, window, cx);
        if let Some((palette, _, _)) = &self.palette {
            palette.update(cx, |palette, cx| palette.naming(&current, cx));
        }
    }

    /// Moves a tab to where another one is, the tab in front staying in front.
    fn move_tab(&mut self, from: usize, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let front = self.tabs[self.active].focused.entity_id();
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = self.tabs.iter().position(|t| t.focused.entity_id() == front).unwrap_or(to);
        self.update_shown(cx);
        self.sync_title(window, cx);
        cx.notify();
    }

    /// Tells each pane whether its tab is the one shown.
    fn update_shown(&self, cx: &mut Context<Self>) {
        for (i, tab) in self.tabs.iter().enumerate() {
            let mut panes = Vec::new();
            tab.root.panes(&mut panes);
            for view in panes {
                view.update(cx, |view, _| view.set_shown(i == self.active));
            }
        }
    }

    /// Whether `view` is in front of someone: its tab shown in the window in front.
    fn looking_at(&self, view: &Entity<TermView>, window: &Window) -> bool {
        window.is_window_active() && self.tabs.get(self.active).is_some_and(|t| t.root.contains(view.entity_id()))
    }

    /// The bell, or a notification: marked on the tab, and the Dock icon bounces,
    /// unless the pane is in front of someone.
    fn attention(&mut self, view: &Entity<TermView>, window: &mut Window, cx: &mut Context<Self>) {
        if self.looking_at(view, window) {
            return;
        }
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.root.contains(view.entity_id())) {
            tab.mark = Some(Mark::Bell);
        }
        crate::alert::request_attention(window);
        self.sync_title(window, cx);
        cx.notify();
    }

    /// Secure keyboard entry on while asked for by hand, or (`macos-auto-secure-input`)
    /// while the focused pane asks for a password. Only the window in front decides.
    fn check_secure(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else { return };
        let view = &tab.focused;
        let password = self.config.auto_secure_input
            && (view.read(cx).reading_password()
                || self.backends.get(&view.entity_id()).and_then(Backend::local).is_some_and(pty::Shell::reading_password));
        let on = crate::secure::manual() || password;
        if on != crate::secure::is_on() {
            crate::secure::set(on);
            cx.notify();
        }
    }

    fn close_pane(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|t| t.root.contains(id)) else { return };
        // Its pictures leave the window's memory with it.
        let mut panes = Vec::new();
        self.tabs[index].root.panes(&mut panes);
        if let Some(view) = panes.iter().find(|v| v.entity_id() == id) {
            view.update(cx, |view, _| view.drop_images(window));
        }
        // Dropping the view drops its command channel, which closes that shell.
        self.subscriptions.remove(&id);
        self.backends.remove(&id);
        let tab = self.tabs.remove(index);
        let mut before = Vec::new();
        tab.root.panes(&mut before);
        let at = before.iter().position(|v| v.entity_id() == id).unwrap_or(0);
        if let Some(root) = tab.root.remove(id) {
            let focused = if tab.focused.entity_id() == id {
                // The neighbor it was split from, not the far corner of the tab.
                before.swap_remove(if at > 0 { at - 1 } else { 1 })
            } else {
                tab.focused
            };
            self.tabs.insert(index, Tab { name: tab.name, broadcast: tab.broadcast, ..Tab::new(root, focused) });
        } else if self.active > index || self.active == self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        if self.tabs.is_empty() {
            window.remove_window();
            return;
        }
        self.select_tab(self.active, window, cx);
    }

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let mut panes = Vec::new();
        self.tabs[index].root.panes(&mut panes);
        let live = panes.iter().filter(|v| v.read(cx).is_live()).count();
        let close = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            for view in panes {
                this.close_pane(view.entity_id(), window, cx);
            }
        };
        if self.asks_before_closing(live) {
            self.confirm(&t!("close.tab", count = live), window, cx, close);
        } else {
            close(self, window, cx);
        }
    }

    fn panes(&self) -> Vec<Entity<TermView>> {
        let mut panes = Vec::new();
        for tab in &self.tabs {
            tab.root.panes(&mut panes);
        }
        panes
    }

    /// The window's close button, Alt+F4: one stray click shouldn't end several shells.
    fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let live = self.panes().iter().filter(|v| v.read(cx).is_live()).count();
        if !self.asks_before_closing(live) {
            self.keep_if_last(window, cx);
            return true;
        }
        self.confirm(&t!("close.window", count = live), window, cx, |this, window, cx| {
            this.keep_if_last(window, cx);
            window.remove_window()
        });
        false
    }

    /// Off the Mac, closing the last window is how the app is quit: it is kept for the
    /// next start as Cmd+Q keeps the Mac's windows.
    fn keep_if_last(&self, window: &Window, cx: &App) {
        let workspaces = cx.windows().iter().filter(|w| w.downcast::<Workspace>().is_some()).count();
        if !cfg!(target_os = "macos") && workspaces == 1 {
            crate::keep_session(vec![self.snapshot(window, cx)], cx);
        }
    }

    /// What to ask before Cmd+W closes `view`, if anything (`confirm-close-surface`):
    /// by default, when a program is running there or it is a remote shell.
    fn close_question(&self, view: &Entity<TermView>, cx: &App) -> Option<&'static str> {
        if !view.read(cx).is_live() {
            return None;
        }
        let backend = self.backends.get(&view.entity_id());
        match self.config.confirm_close {
            ConfirmClose::Never => None,
            ConfirmClose::Always => Some(t!("close.pane")),
            ConfirmClose::Several => match backend {
                Some(Backend::Remote { .. }) => Some(t!("close.remote")),
                Some(Backend::Local(shell, _)) if shell.busy() => Some(t!("close.busy")),
                // ConPTY can't say what runs in a pane (ssh from PowerShell); the screen can.
                Some(Backend::Local(..)) if view.read(cx).program_in_front() => Some(t!("close.busy")),
                _ => None,
            },
        }
    }

    /// `confirm-close-surface`: never, with several shells, or always.
    fn asks_before_closing(&self, live: usize) -> bool {
        match self.config.confirm_close {
            ConfirmClose::Never => false,
            ConfirmClose::Several => live > 1,
            ConfirmClose::Always => live > 0,
        }
    }

    fn confirm(
        &mut self,
        question: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        // Cancel comes first: it is what Enter and Esc choose.
        let buttons = [PromptButton::Cancel(t!("common.cancel").into()), PromptButton::Other(t!("common.close").into())];
        let answer = window.prompt(PromptLevel::Warning, question, None, &buttons, cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(1) {
                let _ = this.update_in(cx, then);
            }
        })
        .detach();
    }

    /// Focus the nearest pane in that direction, judged from where the panes were drawn.
    fn move_focus(&mut self, dir: Direction, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let tab = &mut self.tabs[self.active];
        let mut panes = Vec::new();
        tab.root.panes(&mut panes);
        if panes.len() < 2 {
            return false;
        }
        // From a zoomed pane, first the splits come back; where the others are is
        // known again once they are drawn.
        if std::mem::take(&mut tab.zoomed) {
            return true;
        }
        let tab = &self.tabs[self.active];
        let Some(from) = tab.focused.read(cx).grid_bounds() else { return true };
        let here = from.center();
        let target = panes
            .iter()
            .filter_map(|view| Some((view, view.read(cx).grid_bounds()?)))
            .filter(|(_, b)| match dir {
                Direction::Left => b.right() <= from.left(),
                Direction::Right => b.left() >= from.right(),
                Direction::Up => b.bottom() <= from.top(),
                Direction::Down => b.top() >= from.bottom(),
            })
            .min_by(|(_, a), (_, b)| {
                let dist = |r: &gpui::Bounds<gpui::Pixels>| {
                    let c = r.center();
                    f32::from((c.x - here.x).abs()) + f32::from((c.y - here.y).abs())
                };
                dist(a).total_cmp(&dist(b))
            })
            .map(|(view, _)| view.clone());
        let Some(view) = target else { return false };
        window.focus(&view.focus_handle(cx));
        true
    }

    fn sync_title(&self, window: &mut Window, cx: &mut Context<Self>) {
        let title = match self.tabs.get(self.active) {
            // Off the Mac the tab bar hides with one tab: the window's title says it.
            Some(t) if t.broadcast => format!("⇉ {}", self.tab_title(t, cx)),
            Some(t) => self.tab_title(t, cx),
            None => NAME.into(),
        };
        let bell = self.tabs.iter().any(|t| t.mark == Some(Mark::Bell));
        window.set_window_title(&if bell { format!("🔔 {title}") } else { title });
    }

    /// What the program set, else where a remote pane is connected to.
    fn tab_title(&self, tab: &Tab, cx: &Context<Self>) -> String {
        if let Some(name) = &tab.name {
            return name.clone();
        }
        if let Some(title) = tab.focused.read(cx).title() {
            return title.to_string();
        }
        match self.backends.get(&tab.focused.entity_id()) {
            Some(Backend::Remote { spec, .. }) => spec.destination(),
            _ => NAME.into(),
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The user's `keybind` lines come first, but not while the palette has the keys.
        if self.palette.is_none() {
            if let Some(action) = self.config.keybind(&event.keystroke).cloned() {
                match action {
                    KeyAction::Text(bytes) => {
                        let tab = &self.tabs[self.active];
                        let view = tab.focused.clone();
                        // As typed: only from a pane taking input.
                        if tab.broadcast && view.read(cx).in_session() {
                            tab.mirror(view.entity_id(), &Typed::Bytes(bytes.clone()), &self.backends, cx);
                        }
                        view.update(cx, |view, _| view.send_input(bytes));
                        cx.stop_propagation();
                    }
                    KeyAction::Run(action) => {
                        if self.run(action, window, cx) {
                            cx.stop_propagation();
                        }
                    }
                    // Not a shortcut any more: the program gets the key.
                    KeyAction::Unbind => {}
                    KeyAction::Ignore => cx.stop_propagation(),
                }
                return;
            }
        }
        if let Some(action) = shortcut(&event.keystroke) {
            if self.run(action, window, cx) {
                cx.stop_propagation();
            }
        }
    }

    /// The window's top edge, drawn in place of the system title bar: the theme's
    /// background let through like mist (the window behind is blurred), the title in
    /// the middle, or the tabs when there are two or more. The traffic lights sit on it.
    fn title_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui = self.ui;
        // In full screen, and off the Mac, there are no traffic lights to leave room for.
        let left = if window.is_fullscreen() || !cfg!(target_os = "macos") { 12. } else { 78. };
        // Only the Mac has secure input; elsewhere the badge would promise what isn't so.
        let lock = (cfg!(target_os = "macos") && crate::secure::is_on() && window.is_window_active()).then(|| {
            div()
                .id("secure-input")
                .flex_none()
                .ml_auto()
                .px(px(6.))
                .text_color(ui.accent)
                .text_size(px(11.5))
                .child(t!("secure.badge"))
        });
        let mist = Hsla { a: 0.84, ..hsla(self.config.background) };
        let bar = div()
            .id("title-bar")
            .relative()
            .flex_none()
            .h(px(TITLE_BAR))
            .flex()
            .items_center()
            .pl(px(left))
            .pr(px(10.))
            .gap(px(4.))
            .bg(mist)
            .text_size(px(12.5))
            // Double-click does what it does on any Mac title bar (zoom or minimize).
            .on_click(|event, window, _| {
                if event.click_count() == 2 {
                    window.titlebar_double_click();
                }
            });
        if self.tabs.len() < 2 {
            let title = self.tabs.get(self.active).map(|t| self.label(t, cx)).unwrap_or_else(|| NAME.into());
            return bar.child(div().flex_1()).children(lock).child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(90.))
                    .text_color(ui.dim)
                    .child(div().truncate().child(title)),
            );
        }
        let tabs = self.tabs.iter().enumerate().map(|(i, tab)| {
            let active = i == self.active;
            div()
                .id(("tab", i))
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(26.))
                .pl(px(12.))
                .pr(px(6.))
                .min_w_0()
                .flex_1()
                .max_w(px(220.))
                .rounded(px(7.))
                .when(active, |d| d.bg(ui.raised).text_color(ui.text))
                .when(!active, |d| d.text_color(ui.dim).hover(|s| s.bg(ui.soft)))
                .children(tab.mark.filter(|_| !active).map(|mark| {
                    let color = if mark == Mark::Bell { ui.accent } else { ui.dim };
                    div().flex_none().size(px(6.)).rounded_full().bg(color)
                }))
                .child(div().flex_1().min_w_0().truncate().child(self.label(tab, cx)))
                .child(
                    div()
                        .id(("close", i))
                        .flex_none()
                        .px(px(4.))
                        .rounded(px(4.))
                        .text_color(ui.dim)
                        .hover(|s| s.bg(ui.soft).text_color(ui.text))
                        .child("×")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(i, window, cx);
                        })),
                )
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    // Not the title bar's double-click (zoom) under it.
                    cx.stop_propagation();
                    this.select_tab(i, window, cx);
                    if event.click_count() == 2 {
                        this.rename_tab(window, cx);
                    }
                }))
                .on_drag(TabDrag { index: i, label: self.label(tab, cx), ui }, |drag, _, _, cx| cx.new(|_| drag.clone()))
                .drag_over::<TabDrag>(move |style, _, _, _| style.bg(ui.soft))
                .on_drop(cx.listener(move |this, drag: &TabDrag, window, cx| this.move_tab(drag.index, i, window, cx)))
        });
        bar.children(tabs).child(
            div()
                .id("new-tab")
                .flex_none()
                .px(px(8.))
                .h(px(26.))
                .flex()
                .items_center()
                .rounded(px(7.))
                .text_color(ui.dim)
                .hover(|s| s.bg(ui.soft).text_color(ui.text))
                .child("+")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.run(Action::NewTab, window, cx);
                })),
        )
        .children(lock)
    }

    /// A tab's title as its label shows it: marked while one pane fills it.
    fn label(&self, tab: &Tab, cx: &Context<Self>) -> String {
        let title = self.tab_title(tab, cx);
        let title = if tab.zoomed { format!("⤢ {title}") } else { title };
        if tab.broadcast { format!("⇉ {title}") } else { title }
    }

    /// A menu item or its shortcut; a key that did nothing here goes on to the program.
    fn run_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if !self.run(action, window, cx) {
            cx.propagate();
        }
    }
}

/// Everything the palette offers, with the shortcut shown next to each.
fn commands() -> Vec<Command> {
    let mac = cfg!(target_os = "macos");
    let keys = |mac_keys: &'static str, other: &'static str| if mac { mac_keys } else { other };
    let c = |label: &str, keywords, keys, action| Command { label: label.to_string(), keywords, keys, pick: Pick::Run(action) };
    vec![
        c(t!("cmd.new_tab"), "new tab", keys("⌘T", "Ctrl+Shift+T"), Action::NewTab),
        c(t!("cmd.new_window"), "new window", keys("⌘N", "Ctrl+Shift+N"), Action::NewWindow),
        c(t!("cmd.split_right"), "split right vertical", keys("⌘D", "Alt+Shift+="), Action::Split(Axis::Horizontal)),
        c(t!("cmd.split_down"), "split down horizontal", keys("⌘⇧D", "Alt+Shift+-"), Action::Split(Axis::Vertical)),
        c(t!("cmd.close_pane"), "close pane", keys("⌘W", "Ctrl+Shift+W"), Action::ClosePane),
        c(t!("cmd.find"), "find search", keys("⌘F", "Ctrl+Shift+F"), Action::Find),
        c(t!("cmd.next_tab"), "next tab", keys("⌘⇧]", "Ctrl+Tab"), Action::NextTab),
        c(t!("cmd.prev_tab"), "previous tab", keys("⌘⇧[", "Ctrl+Shift+Tab"), Action::PrevTab),
        c(t!("cmd.focus_left"), "focus left pane", keys("⌘⌥←", "Alt+←"), Action::Focus(Direction::Left)),
        c(t!("cmd.focus_right"), "focus right pane", keys("⌘⌥→", "Alt+→"), Action::Focus(Direction::Right)),
        c(t!("cmd.focus_up"), "focus up pane", keys("⌘⌥↑", "Alt+↑"), Action::Focus(Direction::Up)),
        c(t!("cmd.focus_down"), "focus down pane", keys("⌘⌥↓", "Alt+↓"), Action::Focus(Direction::Down)),
        // Before the font size's reset: equal matches keep this order, and "reset" means this.
        c(t!("cmd.reset"), "reset terminal modes mouse 리셋 초기화 마우스", "", Action::ResetTerminal),
        c(t!("cmd.zoom_in"), "zoom in font bigger increase", keys("⌘=", "Ctrl+="), Action::Zoom(1)),
        c(t!("cmd.zoom_out"), "zoom out font smaller decrease", keys("⌘-", "Ctrl+-"), Action::Zoom(-1)),
        c(t!("cmd.zoom_reset"), "reset font size zoom", keys("⌘0", "Ctrl+0"), Action::Zoom(0)),
        c(t!("cmd.theme"), "theme color scheme 색", "", Action::ChooseTheme),
        c(t!("cmd.font"), "font family typeface 폰트", "", Action::ChooseFont),
        c(t!("cmd.clear"), "clear screen scrollback", keys("⌘K", "Ctrl+Shift+K"), Action::ClearScreen),
        c(t!("cmd.select_all"), "select all", keys("⌘A", "Ctrl+Shift+A"), Action::SelectAll),
        c(t!("cmd.zoom_split"), "zoom split pane maximize 확대", keys("⌘⇧↩", "Ctrl+Shift+Enter"), Action::ToggleSplitZoom),
        c(t!("cmd.full_screen"), "full screen fullscreen", keys("⌃⌘F", "F11"), Action::ToggleFullScreen),
        c(t!("cmd.prev_pane"), "previous pane", keys("⌘[", "Ctrl+Shift+["), Action::CyclePane(false)),
        c(t!("cmd.next_pane"), "next pane", keys("⌘]", "Ctrl+Shift+]"), Action::CyclePane(true)),
        c(t!("cmd.broadcast"), "broadcast input all panes sync 동시 입력 모든 칸", keys("⌘⌥I", "Ctrl+Shift+I"), Action::ToggleBroadcast),
        c(t!("cmd.prev_prompt"), "jump previous prompt command mark 이전 명령", keys("⌘↑", "Ctrl+Shift+PgUp"), Action::JumpToPrompt(-1)),
        c(t!("cmd.next_prompt"), "jump next prompt command mark 다음 명령", keys("⌘↓", "Ctrl+Shift+PgDn"), Action::JumpToPrompt(1)),
        c(t!("cmd.reload"), "reload settings config", "", Action::ReloadSettings),
        c(t!("cmd.open_config"), "open config file edit", "", Action::OpenConfigFile),
        c(t!("cmd.settings"), "settings preferences config", keys("⌘,", "Ctrl+,"), Action::Settings),
        c(t!("cmd.save_layout"), "layout save 레이아웃 지금 창", "", Action::SaveLayout),
        c(t!("cmd.open_layout"), "layout open load 레이아웃", keys("⌘⇧L", "Ctrl+Shift+L"), Action::OpenLayout),
        c(t!("cmd.connect"), "ssh remote connect host 호스트", keys("⌘⇧O", "Ctrl+Shift+O"), Action::Connect),
        c(t!("cmd.download"), "download sftp get file 다운로드", "", Action::Download),
        c(t!("cmd.show_logs"), "logs log 로그", "", Action::ShowLogs),
        c(t!("cmd.rename_tab"), "rename tab name title 탭 이름", "", Action::RenameTab),
        c(t!("cmd.forward_port"), "forward port tunnel ssh -L 포트 터널", "", Action::ForwardPort),
        c(t!("cmd.forwards"), "forwarded ports tunnels list close 포트 터널 목록", "", Action::Forwards),
    ]
}

/// A path with the home folder written as `~`, for messages.
fn tilde(path: &std::path::Path) -> String {
    match crate::config::home().and_then(|home| path.strip_prefix(home).ok().map(|rest| rest.display().to_string())) {
        Some(rest) => format!("~/{rest}"),
        None => path.display().to_string(),
    }
}

/// What a new window opens with.
pub enum Start {
    Pane(Launch),
    Layout(layout::Layout),
}

/// What a new pane runs.
pub enum Launch {
    Local(pty::Spec),
    Remote(ssh::Spec),
}

/// How long a message over the panes stays; one about something that went wrong, or
/// a finished download to look at, longer.
const TOAST_TIME: std::time::Duration = std::time::Duration::from_secs(4);
/// "Copied", after a selection with the mouse.
const COPIED_TIME: std::time::Duration = std::time::Duration::from_millis(1200);
const TOAST_LONG: std::time::Duration = std::time::Duration::from_secs(10);

/// A message over the panes.
struct Toast {
    text: String,
    id: u64,
    /// A downloaded file to show in the Finder when the message is clicked.
    reveal: Option<PathBuf>,
    /// "Copied": not to be clicked (the click goes to the terminal under it).
    brief: bool,
}

/// How often the window in front checks whether a password is being asked for.
const SECURE_CHECK: std::time::Duration = std::time::Duration::from_millis(250);

/// Height of the title bar dusktty draws itself.
const TITLE_BAR: f32 = 36.0;

/// A new window. `near`: the window it was opened from, to sit just below and right of it.
pub fn open_window(cx: &mut App, config: Config, notices: Vec<String>, start: Start, near: Option<Bounds<Pixels>>) {
    let saved = match &start {
        Start::Layout(layout) => layout.bounds,
        Start::Pane(_) => None,
    };
    let bounds = match (saved, near) {
        (Some(b), _) => Bounds::new(point(px(b.x), px(b.y)), size(px(b.width), px(b.height))),
        (None, Some(b)) => Bounds::new(b.origin + point(px(28.0), px(28.0)), b.size),
        (None, None) => Bounds::centered(None, size(px(900.0), px(560.0)), cx),
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(NAME.into()),
            // Elsewhere the system's title bar stays, with its window buttons: dusktty
            // doesn't draw its own.
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: Some(point(px(14.), px(11.))),
        }),
        window_background: crate::config::window_background(&config),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| cx.new(|cx| Workspace::new(window, cx, config, notices, start)))
        .expect("open window");
    crate::log::log!("window opened");
}

/// For tabs and the window while the program hasn't set a title.
const NAME: &str = "dusktty";

/// The keys nobody would guess, for the first line of a new window.
fn hint() -> &'static str {
    if cfg!(target_os = "macos") {
        t!("hint.mac")
    } else {
        t!("hint.other")
    }
}

/// Window Terminal's keys on Windows, Ghostty's on macOS.
fn shortcut(ks: &Keystroke) -> Option<Action> {
    let m = &ks.modifiers;
    let key = ks.key.as_str();
    if m.control && !m.alt && !m.platform && key == "tab" {
        return Some(if m.shift { Action::PrevTab } else { Action::NextTab });
    }
    let zoom = || match key {
        "=" | "+" => Some(Action::Zoom(1)),
        "-" => Some(Action::Zoom(-1)),
        "0" => Some(Action::Zoom(0)),
        _ => None,
    };
    let digit = || key.parse::<usize>().ok().filter(|d| (1..=9).contains(d)).map(|d| Action::GoToTab(d - 1));
    let arrow = || {
        Some(Action::Focus(match key {
            "left" => Direction::Left,
            "right" => Direction::Right,
            "up" => Direction::Up,
            "down" => Direction::Down,
            _ => return None,
        }))
    };
    if cfg!(target_os = "macos") {
        if m.platform && m.control && !m.shift && !m.alt && key == "f" {
            return Some(Action::ToggleFullScreen);
        }
        if !m.platform || m.control {
            return None;
        }
        match (m.shift, m.alt) {
            (false, false) => match key {
                "t" => Some(Action::NewTab),
                "n" => Some(Action::NewWindow),
                "f" => Some(Action::Find),
                "d" => Some(Action::Split(Axis::Horizontal)),
                "w" => Some(Action::ClosePane),
                "k" => Some(Action::ClearScreen),
                "[" => Some(Action::CyclePane(false)),
                "]" => Some(Action::CyclePane(true)),
                "a" => Some(Action::SelectAll),
                "up" => Some(Action::JumpToPrompt(-1)),
                "down" => Some(Action::JumpToPrompt(1)),
                _ => zoom().or_else(digit),
            },
            (true, false) => match key {
                "d" => Some(Action::Split(Axis::Vertical)),
                "p" => Some(Action::CommandPalette),
                "o" => Some(Action::Connect),
                "l" => Some(Action::OpenLayout),
                "enter" => Some(Action::ToggleSplitZoom),
                "[" | "{" => Some(Action::PrevTab),
                "]" | "}" => Some(Action::NextTab),
                _ => None,
            },
            (false, true) if key == "i" => Some(Action::ToggleBroadcast),
            (false, true) => arrow(),
            _ => None,
        }
    } else {
        if m.platform {
            return None;
        }
        match (m.control, m.shift, m.alt) {
            (true, true, false) => match key {
                "t" => Some(Action::NewTab),
                "n" => Some(Action::NewWindow),
                "p" => Some(Action::CommandPalette),
                "o" => Some(Action::Connect),
                "l" => Some(Action::OpenLayout),
                "k" => Some(Action::ClearScreen),
                "[" | "{" => Some(Action::CyclePane(false)),
                "]" | "}" => Some(Action::CyclePane(true)),
                "f" => Some(Action::Find),
                "w" => Some(Action::ClosePane),
                "a" => Some(Action::SelectAll),
                "enter" => Some(Action::ToggleSplitZoom),
                "i" => Some(Action::ToggleBroadcast),
                "pageup" => Some(Action::JumpToPrompt(-1)),
                "pagedown" => Some(Action::JumpToPrompt(1)),
                _ => None,
            },
            (false, false, false) if key == "f11" => Some(Action::ToggleFullScreen),
            (false, true, true) => match key {
                "=" | "+" => Some(Action::Split(Axis::Horizontal)),
                "-" | "_" => Some(Action::Split(Axis::Vertical)),
                _ => None,
            },
            (false, false, true) => arrow(),
            (true, false, true) => digit(),
            (true, false, false) if key == "," => Some(Action::Settings),
            (true, false, false) => zoom(),
            _ => None,
        }
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.tabs[self.active].focused.focus_handle(cx)
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let divider = Hsla { a: 0.12, ..hsla(self.config.foreground) };
        let tab = &self.tabs[self.active];
        let focused = tab.focused.entity_id();
        // Only a split tab needs telling which pane is typed into.
        let shade = (!tab.zoomed && matches!(tab.root, Node::Split { .. })).then(|| Hsla { a: 0.25, ..hsla(self.config.background) });
        let panes = match tab.zoomed {
            true => Node::Pane(tab.focused.clone()).render(divider, focused, None, cx),
            false => tab.root.render(divider, focused, shade, cx),
        };
        // No background of its own: the title bar lets the blurred window show through.
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .capture_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|this, _: &actions::NewWindow, window, cx| this.run_action(Action::NewWindow, window, cx)))
            .on_action(cx.listener(|this, _: &actions::NewTab, window, cx| this.run_action(Action::NewTab, window, cx)))
            .on_action(cx.listener(|this, _: &actions::SplitRight, window, cx| {
                this.run_action(Action::Split(Axis::Horizontal), window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::SplitDown, window, cx| {
                this.run_action(Action::Split(Axis::Vertical), window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::ClosePane, window, cx| this.run_action(Action::ClosePane, window, cx)))
            .on_action(cx.listener(|this, _: &actions::Find, window, cx| this.run_action(Action::Find, window, cx)))
            .on_action(cx.listener(|this, _: &actions::CommandPalette, window, cx| {
                this.run_action(Action::CommandPalette, window, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::ZoomIn, window, cx| this.run_action(Action::Zoom(1), window, cx)))
            .on_action(cx.listener(|this, _: &actions::ZoomOut, window, cx| this.run_action(Action::Zoom(-1), window, cx)))
            .on_action(cx.listener(|this, _: &actions::ZoomReset, window, cx| this.run_action(Action::Zoom(0), window, cx)))
            .on_action(cx.listener(|this, _: &actions::PrevTab, window, cx| this.run_action(Action::PrevTab, window, cx)))
            .on_action(cx.listener(|this, _: &actions::NextTab, window, cx| this.run_action(Action::NextTab, window, cx)))
            .on_action(cx.listener(|this, _: &actions::Connect, window, cx| this.run_action(Action::Connect, window, cx)))
            .on_action(|_: &actions::Minimize, window, _| window.minimize_window())
            .on_action(|_: &actions::Zoom, window, _| window.zoom_window())
            .on_action(cx.listener(|this, _: &actions::OpenLayout, window, cx| this.run_action(Action::OpenLayout, window, cx)))
            .on_action(cx.listener(|this, _: &actions::SaveLayout, window, cx| this.run_action(Action::SaveLayout, window, cx)))
            .on_action(cx.listener(|this, _: &actions::Download, window, cx| this.run_action(Action::Download, window, cx)))
            .on_action(cx.listener(|this, _: &actions::ChooseTheme, window, cx| this.run_action(Action::ChooseTheme, window, cx)))
            .on_action(cx.listener(|this, _: &actions::ChooseFont, window, cx| this.run_action(Action::ChooseFont, window, cx)))
            .on_action(cx.listener(|this, _: &actions::ReloadSettings, window, cx| this.run_action(Action::ReloadSettings, window, cx)))
            .on_action(cx.listener(|this, _: &actions::OpenConfigFile, window, cx| this.run_action(Action::OpenConfigFile, window, cx)))
            .on_action(cx.listener(|this, _: &actions::ClearScreen, window, cx| this.run_action(Action::ClearScreen, window, cx)))
            .on_action(cx.listener(|this, _: &actions::PrevPane, window, cx| this.run_action(Action::CyclePane(false), window, cx)))
            .on_action(cx.listener(|this, _: &actions::NextPane, window, cx| this.run_action(Action::CyclePane(true), window, cx)))
            .on_action(cx.listener(|this, _: &actions::SelectAll, window, cx| this.run_action(Action::SelectAll, window, cx)))
            .on_action(cx.listener(|this, _: &actions::ToggleFullScreen, window, cx| this.run_action(Action::ToggleFullScreen, window, cx)))
            .on_action(cx.listener(|this, _: &actions::ToggleSplitZoom, window, cx| this.run_action(Action::ToggleSplitZoom, window, cx)))
            .on_action(cx.listener(|this, _: &actions::ResetTerminal, window, cx| this.run_action(Action::ResetTerminal, window, cx)))
            .on_action(cx.listener(|this, _: &actions::ToggleBroadcast, window, cx| this.run_action(Action::ToggleBroadcast, window, cx)))
            .on_action(cx.listener(|this, _: &actions::PrevPrompt, window, cx| this.run_action(Action::JumpToPrompt(-1), window, cx)))
            .on_action(cx.listener(|this, _: &actions::NextPrompt, window, cx| this.run_action(Action::JumpToPrompt(1), window, cx)))
            // Off the Mac the system's title bar names the window; the row is for tabs.
            .children((cfg!(target_os = "macos") || self.tabs.len() > 1).then(|| self.title_bar(window, cx)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .bg(hsla(self.config.background))
                    .child(panes),
            )
            .children(self.palette.as_ref().map(|(palette, _, _)| palette.clone()))
            .children(self.toast.as_ref().map(|toast| {
                let reveal = toast.reveal.clone();
                let text = match &reveal {
                    Some(_) => t!("toast.reveal", text = toast.text),
                    None => toast.text.clone(),
                };
                let brief = toast.brief;
                let message = div().id("toast");
                let message = match brief {
                    true => message,
                    false => message.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(path) = &reveal {
                            cx.reveal_path(path);
                        }
                        this.toast = None;
                        cx.notify();
                    })),
                };
                div().absolute().bottom(px(16.)).left_0().right_0().flex().justify_center().child(
                    message
                        .max_w(px(560.))
                        .px(px(14.))
                        .py(px(9.))
                        .rounded(px(9.))
                        .bg(self.ui.surface)
                        .border_1()
                        .border_color(self.ui.border)
                        .shadow_md()
                        .text_sm()
                        .text_color(self.ui.text)
                        .child(text),
                )
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keystroke(key: &str, ctrl: bool, alt: bool, shift: bool, cmd: bool) -> Keystroke {
        Keystroke {
            modifiers: gpui::Modifiers { control: ctrl, alt, shift, platform: cmd, ..Default::default() },
            key: key.into(),
            key_char: None,
        }
    }

    #[test]
    fn divider_drag_keeps_both_panes() {
        assert_eq!(drag_ratio(300.0, 900.0), Some(300.0 / 900.0));
        assert_eq!(drag_ratio(-50.0, 900.0), Some(40.0 / 900.0));
        assert_eq!(drag_ratio(2000.0, 900.0), Some(860.0 / 900.0));
        assert_eq!(drag_ratio(30.0, 70.0), None);
    }

    #[test]
    fn shortcuts_leave_terminal_keys_alone() {
        assert_eq!(shortcut(&keystroke("tab", true, false, false, false)), Some(Action::NextTab));
        assert_eq!(shortcut(&keystroke("tab", true, false, true, false)), Some(Action::PrevTab));
        // Keys shells and screen use must still reach the server.
        for (key, ctrl, alt, shift) in [("t", true, false, false), ("w", true, false, false), ("a", true, false, false), ("d", false, true, false)] {
            assert_eq!(shortcut(&keystroke(key, ctrl, alt, shift, false)), None, "{key}");
        }
        if cfg!(target_os = "macos") {
            assert_eq!(shortcut(&keystroke("=", false, false, false, true)), Some(Action::Zoom(1)));
            assert_eq!(shortcut(&keystroke("0", false, false, false, true)), Some(Action::Zoom(0)));
            assert_eq!(shortcut(&keystroke("t", false, false, false, true)), Some(Action::NewTab));
            assert_eq!(shortcut(&keystroke("n", false, false, false, true)), Some(Action::NewWindow));
            assert_eq!(shortcut(&keystroke("p", false, false, true, true)), Some(Action::CommandPalette));
            assert_eq!(shortcut(&keystroke("f", false, false, false, true)), Some(Action::Find));
            assert_eq!(shortcut(&keystroke("d", false, false, true, true)), Some(Action::Split(Axis::Vertical)));
            assert_eq!(shortcut(&keystroke("2", false, false, false, true)), Some(Action::GoToTab(1)));
            assert_eq!(shortcut(&keystroke("left", false, true, false, true)), Some(Action::Focus(Direction::Left)));
        } else {
            assert_eq!(shortcut(&keystroke("-", true, false, false, false)), Some(Action::Zoom(-1)));
            // Ctrl+_ (undo in readline) is Ctrl+Shift+-.
            assert_eq!(shortcut(&keystroke("_", true, false, true, false)), None);
            assert_eq!(shortcut(&keystroke("t", true, false, true, false)), Some(Action::NewTab));
            assert_eq!(shortcut(&keystroke("-", false, true, true, false)), Some(Action::Split(Axis::Vertical)));
            assert_eq!(shortcut(&keystroke("left", false, true, false, false)), Some(Action::Focus(Direction::Left)));
        }
    }
}
