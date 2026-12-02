//! The settings window (Cmd+,). Every change is written to dusktty's config file at
//! once and every window takes it up; the file stays the one source, and Ghostty's own
//! config is only read. Things not here are one click away in the file itself.

use gpui::{
    div, point, prelude::*, px, size, AnyElement, App, Bounds, Context, Entity, FocusHandle, Focusable, Global, Hsla, SharedString,
    Subscription, TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions,
};

use crate::config::{self, ConfirmClose, Config, Current, CursorShape};
use crate::lang::t;
use crate::palette::{Command, Palette, PaletteEvent, Pick};
use crate::term::hsla;
use crate::ui::Ui;
use crate::workspace::Workspace;

/// The one settings window, brought to the front when asked for again.
struct Open(WindowHandle<SettingsView>);

impl Global for Open {}

/// Run after the key or menu event that asked for it: from the settings window's own
/// `Cmd+,`, that window can't be brought forward while it is still handling the key.
pub fn open(cx: &mut App) {
    cx.defer(open_now);
}

fn open_now(cx: &mut App) {
    if let Some(handle) = cx.try_global::<Open>().map(|open| open.0) {
        if handle.update(cx, |_, window, _| window.activate_window()).is_ok() {
            return;
        }
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(560.), px(700.)), cx))),
        titlebar: Some(TitlebarOptions {
            title: Some(t!("settings.title").into()),
            // Elsewhere the system's title bar stays, with its window buttons: dusktty
            // doesn't draw its own.
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: Some(point(px(14.), px(11.))),
        }),
        window_background: crate::config::window_background(&cx.global::<crate::Current>().config),
        ..Default::default()
    };
    if let Ok(handle) = cx.open_window(options, |window, cx| cx.new(|cx| SettingsView::new(window, cx))) {
        cx.set_global(Open(handle));
    }
}

/// The terminal window in front, if any.
fn front_workspace(cx: &App) -> Option<WindowHandle<Workspace>> {
    let windows = cx.window_stack().unwrap_or_else(|| cx.windows());
    windows.into_iter().find_map(|w| w.downcast::<Workspace>())
}

pub struct SettingsView {
    /// Holds the keyboard when no field does, so Esc reaches the window.
    focus: FocusHandle,
    /// The theme list, while open.
    themes: Option<(Entity<Palette>, Subscription)>,
    /// The last thing that went wrong, shown at the top.
    notice: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::keyboard::watch_window(window);
        let subscriptions = vec![
            cx.observe_global::<Current>(|_, cx| cx.notify()),
            // Back from editing the file by hand: read it again.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() && this.themes.is_none() {
                    Current::reload(cx, None);
                }
            }),
        ];
        let focus = cx.focus_handle();
        window.focus(&focus);
        SettingsView { focus, themes: None, notice: None, _subscriptions: subscriptions }
    }

    /// Writes one setting and has every window take it up.
    fn set(&mut self, key: &str, value: String, cx: &mut Context<Self>) {
        match config::save_setting(key, &value) {
            Ok(_) => {
                self.notice = None;
                Current::reload(cx, None);
            }
            Err(e) => self.notice = Some(t!("settings.save_failed", error = e)),
        }
        cx.notify();
    }

    /// The theme list of the terminal window in front, which is as wide as it needs
    /// and shows each theme on the real terminal; in here only if there is none.
    fn change_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(handle) = front_workspace(cx) else { return self.open_list(false, window, cx) };
        cx.defer(move |cx| {
            let _ = handle.update(cx, |workspace, window, cx| {
                window.activate_window();
                workspace.choose_theme(window, cx);
            });
        });
    }

    /// The same for fonts.
    fn change_font(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(handle) = front_workspace(cx) else { return self.open_list(true, window, cx) };
        cx.defer(move |cx| {
            let _ = handle.update(cx, |workspace, window, cx| {
                window.activate_window();
                workspace.choose_font(window, cx);
            });
        });
    }

    /// The theme list (or with `fonts`, the font list) in this window.
    fn open_list(&mut self, fonts: bool, window: &mut Window, cx: &mut Context<Self>) {
        let current = cx.global::<Current>().config.clone();
        let (items, in_use, placeholder) = if fonts {
            let items = crate::fonts::monospace(window)
                .into_iter()
                .map(|name| Command { label: name.clone(), keywords: "", keys: "", pick: Pick::Font(name) })
                .collect();
            (items, Some(current.font.clone()), t!("palette.fonts"))
        } else {
            let items = config::theme_names()
                .into_iter()
                .map(|name| Command { label: name.clone(), keywords: "", keys: "", pick: Pick::Theme(name) })
                .collect();
            // The theme in use, also when the setting is a light/dark pair.
            let dark = cx.global::<Current>().dark;
            (items, current.theme.as_deref().map(|name| config::theme_name(name, dark).to_string()), t!("palette.themes"))
        };
        let ui = Ui::new(&current);
        let palette = cx.new(|cx| Palette::new(items, placeholder, in_use.as_deref(), None, ui, cx));
        // The `theme` line as it was before the list started trying themes out.
        let setting = current.theme_setting.clone();
        let events = cx.subscribe_in(&palette, window, move |this, _, event, window, cx| match event {
            PaletteEvent::Theme { name, commit: false } => Current::preview(cx, &format!("theme = {name}")),
            PaletteEvent::Theme { name, commit: true } => {
                this.themes = None;
                window.focus(&this.focus);
                let value = config::with_theme(setting.as_deref(), name, cx.global::<Current>().dark);
                this.set("theme", value, cx);
            }
            PaletteEvent::Font { name, commit: false } => Current::preview(cx, &format!("font-family = \"{name}\"")),
            PaletteEvent::Font { name, commit: true } => {
                this.themes = None;
                window.focus(&this.focus);
                this.set("font-family", format!("\"{name}\""), cx);
            }
            PaletteEvent::Dismiss | PaletteEvent::Run(_) | PaletteEvent::Layout(_) | PaletteEvent::Text(_) | PaletteEvent::Shell(_) => {
                this.themes = None;
                window.focus(&this.focus);
                Current::reload(cx, None);
                cx.notify();
            }
        });
        window.focus(&palette.focus_handle(cx));
        self.themes = Some((palette, events));
        cx.notify();
    }

    fn open_file(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = config::open_in_editor() {
            self.notice = Some(e);
        }
        cx.notify();
    }
}

/// Small controls, drawn in the theme's colors.
struct Controls {
    ui: Ui,
}

impl Controls {
    fn row(&self, label: &'static str, control: impl IntoElement) -> AnyElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .min_h(px(44.))
            .px(px(16.))
            .gap(px(12.))
            .child(div().text_color(self.ui.text).child(label))
            .child(control)
            .into_any_element()
    }

    fn button(&self, id: impl Into<SharedString>, label: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
        let ui = self.ui;
        div()
            .id(id.into())
            .px(px(10.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(ui.soft)
            .text_color(ui.text)
            .hover(move |s| s.bg(ui.raised))
            .child(label.into())
    }

    fn toggle(&self, id: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
        let ui = self.ui;
        div()
            .id(id)
            .w(px(38.))
            .h(px(22.))
            .p(px(2.))
            .rounded(px(11.))
            .flex()
            .when(on, |d| d.bg(ui.accent).justify_end())
            .when(!on, |d| d.bg(ui.raised).justify_start())
            .child(div().size(px(18.)).rounded(px(9.)).bg(gpui::white()))
    }

    fn segment(&self, id: impl Into<SharedString>, label: impl Into<SharedString>, on: bool) -> gpui::Stateful<gpui::Div> {
        let ui = self.ui;
        div()
            .id(id.into())
            .px(px(10.))
            .py(px(4.))
            .rounded(px(6.))
            .when(on, |d| d.bg(ui.selected).text_color(ui.text))
            .when(!on, move |d| d.text_color(ui.dim).hover(move |s| s.bg(ui.soft)))
            .child(label.into())
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = cx.global::<Current>();
        let config: Config = current.config.clone();
        let problems = current.problems.clone();
        let ui = Ui::new(&config);
        let c = Controls { ui };
        let card = || div().mx(px(20.)).mb(px(14.)).rounded(px(10.)).bg(ui.surface).border_1().border_color(ui.border).overflow_hidden();
        let heading = |text: &'static str| div().mx(px(24.)).mt(px(10.)).mb(px(6.)).text_xs().text_color(ui.dim).child(text);
        let line = || div().h(px(1.)).mx(px(16.)).bg(ui.border);

        // Steppers write a number back; the closures take the current config.
        let stepper = |id: &'static str, text: String, minus: Option<(String, String)>, plus: Option<(String, String)>, cx: &mut Context<Self>| {
            let mut row = div().flex().items_center().gap(px(8.));
            let arrow = |side: &'static str, label: &'static str, target: Option<(String, String)>, cx: &mut Context<Self>| {
                let ok = target.is_some();
                c.button(SharedString::from(format!("{id}-{side}")), label).when(!ok, |d| d.opacity(0.4)).when_some(target, |d, (key, value)| {
                    d.on_click(cx.listener(move |this, _, _, cx| this.set(&key, value.clone(), cx)))
                })
            };
            row = row.child(arrow("minus", "−", minus, cx));
            row = row.child(div().min_w(px(56.)).flex().justify_center().text_color(ui.text).child(text));
            row.child(arrow("plus", "+", plus, cx))
        };
        let size_step = |delta: f32| {
            let v = config.font_size + delta;
            (6.0..=72.0).contains(&v).then(|| ("font-size".to_string(), format!("{v}")))
        };
        let pad_x = config.padding.left.max(config.padding.right);
        let pad_y = config.padding.top.max(config.padding.bottom);
        let pad_step = |key: &'static str, now: f32, delta: f32| {
            let v = now + delta;
            (0.0..=40.0).contains(&v).then(|| (key.to_string(), format!("{v}")))
        };
        let opacity_step = |delta: f32| {
            let v = ((config.background_opacity + delta) * 100.0).round() / 100.0;
            (0.3..=1.0).contains(&v).then(|| ("background-opacity".to_string(), format!("{v}")))
        };

        let flag = |key: &'static str, on: bool, cx: &mut Context<Self>| {
            c.toggle(key, on).on_click(cx.listener(move |this, _, _, cx| this.set(key, (!on).to_string(), cx)))
        };
        let shapes = [(t!("settings.block"), CursorShape::Block, "block"), (t!("settings.bar"), CursorShape::Bar, "bar"), (t!("settings.underline"), CursorShape::Underline, "underline")];
        let cursor_choice = div().flex().gap(px(4.)).children(shapes.map(|(label, shape, value)| {
            c.segment(SharedString::from(format!("cursor-{value}")), label, config.cursor_style == shape)
                .on_click(cx.listener(move |this, _, _, cx| this.set("cursor-style", value.into(), cx)))
        }));
        let closes = [(t!("settings.never"), ConfirmClose::Never, "false"), (t!("settings.running"), ConfirmClose::Several, "true"), (t!("settings.always"), ConfirmClose::Always, "always")];
        let close_choice = div().flex().gap(px(4.)).children(closes.map(|(label, choice, value)| {
            c.segment(SharedString::from(format!("close-{value}")), label, config.confirm_close == choice)
                .on_click(cx.listener(move |this, _, _, cx| this.set("confirm-close-surface", value.into(), cx)))
        }));

        // Each language named in itself, so the way back is readable from any of them.
        let languages = [("", t!("settings.system"))].into_iter().chain(crate::lang::BUILT_IN.iter().copied());
        let language_choice = div().flex().gap(px(4.)).children(languages.map(|(code, label)| {
            c.segment(SharedString::from(format!("language-{code}")), label, config.language == code)
                .on_click(cx.listener(move |this, _, _, cx| this.set("language", code.into(), cx)))
        }));

        let theme_name = config.theme.clone().unwrap_or_else(|| t!("settings.default_theme").into());
        let swatches = div().flex().gap(px(3.)).children((1u8..7).map(|i| {
            let color = config.palette.iter().find(|(n, _)| *n == i).map(|(_, c)| hsla(*c)).unwrap_or(ui.dim);
            div().size(px(10.)).rounded(px(3.)).bg(color)
        }));
        let our_path = config::our_config_path().map(|p| p.display().to_string()).unwrap_or_default();
        let ghostty = config::ghostty_config_path().filter(|_| config.ghostty_config);

        let body = div()
            .id("settings-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pt(px(8.))
            .pb(px(20.))
            .children(self.notice.clone().map(|n| card().p(px(12.)).text_color(ui.accent).child(n)))
            .when(!problems.is_empty(), |d| {
                d.child(
                    card()
                        .p(px(12.))
                        .text_sm()
                        .text_color(ui.dim)
                        .child(div().text_color(ui.text).mb(px(4.)).child(t!("settings.problems")))
                        .children(problems.into_iter().map(|p| div().child(p))),
                )
            })
            .child(heading(t!("settings.general")))
            .child(
                card()
                    .child(c.row(t!("settings.language"), language_choice))
                    .child(line())
                    .child(c.row(t!("settings.start_in_english"), flag("start-in-english", config.start_in_english, cx)))
                    // Windows with WSL: whose `~/.ssh` dusktty's SSH reads (`wsl.rs`).
                    .children({
                        let distros = crate::wsl::distros();
                        // The distribution it reads: the one named, else WSL's default.
                        let distro = match &config.ssh_config {
                            crate::wsl::SshConfig::Wsl(Some(name)) => Some(name.clone()),
                            _ => distros.iter().find(|d| d.default).or(distros.first()).map(|d| d.name.clone()),
                        };
                        distro.map(|distro| {
                            let (auto, here) = (crate::wsl::SshConfig::Auto, crate::wsl::SshConfig::Here);
                            let options = [
                                (t!("settings.ssh_config_auto").to_string(), "auto", config.ssh_config == auto),
                                ("Windows".to_string(), "windows", config.ssh_config == here),
                                (format!("WSL ({distro})"), "wsl", !matches!(config.ssh_config, crate::wsl::SshConfig::Auto | crate::wsl::SshConfig::Here)),
                            ];
                            let choice = div().flex().gap(px(4.)).children(options.map(|(label, value, on)| {
                                // Picking the one already on keeps a distribution named in the file.
                                c.segment(SharedString::from(format!("ssh-config-{value}")), label, on)
                                    .when(!on, |d| d.on_click(cx.listener(move |this, _, _, cx| this.set("ssh-config", value.into(), cx))))
                            }));
                            div()
                                .child(line())
                                .child(c.row(t!("settings.wsl_relay"), flag("wsl-relay", config.wsl_relay, cx)))
                                .child(line())
                                .child(c.row(t!("settings.ssh_config"), choice))
                        })
                    })
                    // Only the Mac has these: Notification Center, and secure input.
                    .children(cfg!(target_os = "macos").then(|| {
                        div()
                            .child(line())
                            .child(c.row(t!("settings.notifications"), flag("desktop-notifications", config.desktop_notifications, cx)))
                            .child(line())
                            .child(c.row(t!("settings.auto_secure"), flag("macos-auto-secure-input", config.auto_secure_input, cx)))
                    })),
            )
            .child(heading(t!("settings.look")))
            .child(
                card()
                    .child(c.row(
                        t!("settings.theme"),
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(swatches)
                            .child(div().text_color(ui.dim).child(theme_name))
                            .child(c.button("theme", t!("settings.change")).on_click(cx.listener(|this, _, window, cx| this.change_theme(window, cx)))),
                    ))
                    .child(line())
                    .child(c.row(
                        t!("settings.font"),
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(div().max_w(px(260.)).truncate().text_color(ui.dim).font_family(config.font.clone()).child(config.font.clone()))
                            .child(c.button("font", t!("settings.change")).on_click(cx.listener(|this, _, window, cx| this.change_font(window, cx)))),
                    ))
                    .child(line())
                    .child(c.row(t!("settings.font_size"), stepper("size", format!("{}", config.font_size), size_step(-1.0), size_step(1.0), cx)))
                    .child(line())
                    .child(c.row(
                        t!("settings.opacity"),
                        stepper("opacity", format!("{}%", (config.background_opacity * 100.0).round()), opacity_step(-0.05), opacity_step(0.05), cx),
                    )),
            )
            .child(heading(t!("settings.cursor_mouse")))
            .child(
                card()
                    .child(c.row(t!("settings.cursor_shape"), cursor_choice))
                    .child(line())
                    .child(c.row(t!("settings.cursor_blink"), flag("cursor-style-blink", config.cursor_blink, cx)))
                    .child(line())
                    .child(c.row(t!("settings.copy_on_select"), flag("copy-on-select", config.copy_on_select, cx)))
                    .child(line())
                    .child(c.row(t!("settings.hide_mouse"), flag("mouse-hide-while-typing", config.mouse_hide_while_typing, cx))),
            )
            .child(heading(t!("settings.padding")))
            .child(
                card()
                    .child(c.row(t!("settings.horizontal"), stepper("pad-x", format!("{pad_x}"), pad_step("window-padding-x", pad_x, -2.0), pad_step("window-padding-x", pad_x, 2.0), cx)))
                    .child(line())
                    .child(c.row(t!("settings.vertical"), stepper("pad-y", format!("{pad_y}"), pad_step("window-padding-y", pad_y, -2.0), pad_step("window-padding-y", pad_y, 2.0), cx)))
                    .child(line())
                    .child(c.row(t!("settings.balance"), flag("window-padding-balance", config.padding_balance, cx))),
            )
            .child(heading(t!("settings.window")))
            .child(
                card()
                    .child(c.row(t!("settings.confirm_close"), close_choice))
                    .child(line())
                    .child(c.row(t!("settings.hint"), flag("shortcut-hint", config.shortcut_hint, cx)))
                    .child(line())
                    .child(c.row(t!("settings.restore"), {
                        let on = config.restore_windows;
                        c.toggle("window-save-state", on).on_click(cx.listener(move |this, _, _, cx| {
                            this.set("window-save-state", if on { "never" } else { "default" }.into(), cx)
                        }))
                    }))
                    .child(line())
                    .child(c.row(t!("settings.paste_protection"), flag("clipboard-paste-protection", config.paste_protection, cx))),
            )
            .child(heading(t!("settings.file")))
            .child(
                card()
                    .p(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().text_sm().text_color(ui.dim).child(match &ghostty {
                        Some(path) => t!("settings.reads_ghostty", path = path.display()),
                        None => t!("settings.reads_ours").into(),
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
                            .child(div().min_w_0().truncate().text_sm().text_color(ui.text).child(our_path))
                            .child(c.button("open-file", t!("settings.open_file")).on_click(cx.listener(|this, _, _, cx| this.open_file(cx)))),
                    ),
            )
            // Windows has no About panel; this is where to find which version is running.
            .child(div().mt(px(6.)).flex().justify_center().text_xs().text_color(ui.dim).child(concat!("dusktty ", env!("CARGO_PKG_VERSION"))));

        let mist = Hsla { a: 0.84, ..hsla(config.background) };
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .text_sm()
            .track_focus(&self.focus)
            // Esc closes the window, unless the theme list is open: then it closes the list.
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let ks = &event.keystroke;
                let plain = !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform && !ks.modifiers.shift;
                if ks.key == "escape" && plain && this.themes.is_none() {
                    cx.stop_propagation();
                    window.remove_window();
                }
            }))
            .on_action(|_: &crate::actions::ClosePane, window, _| window.remove_window())
            .on_action(|_: &crate::actions::Minimize, window, _| window.minimize_window())
            .children(cfg!(target_os = "macos").then(|| {
                div()
                    .flex_none()
                    .h(px(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(mist)
                    .text_size(px(12.5))
                    .text_color(ui.dim)
                    .child(t!("settings.heading"))
            }))
            .child(div().flex().flex_col().flex_1().min_h_0().bg(hsla(config.background)).child(body))
            .children(self.themes.as_ref().map(|(palette, _)| palette.clone()))
    }
}
