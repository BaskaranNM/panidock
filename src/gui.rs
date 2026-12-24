//! The Panidock window, drawn with rust-glass (Liquid Glass). All state and behaviour live in
//! `Core`; this file only draws it and turns clicks into `Act`s and `Action`s.

use crate::ansi;
use crate::core::{Act, Core, Effect, EnvScope, GroupAct, status_label};
use crate::ctl;
use crate::look::{ACCENTS, Look, THEMES, on_color, theme_label};
use crate::menu::{self, Action, Item};
use crate::model::{self, MAX_TEXT, MIN_SOLID, MIN_TEXT};
use crate::runner::{Proc, Status, Stream};
use rust_glass::accessibility::Role;
use rust_glass::context::{Cursor, HostCommand};
use rust_glass::geometry::smoothstep;
use rust_glass::input::Key;
use rust_glass::prelude::*;
use rust_glass::text::TextLayout;
use rust_glass::widgets::popup::popup;
use rust_glass::widgets::scroll::{scroll_offset, set_scroll_offset};
use rust_glass::{Color, Corner, Glass, Order, Painter, Rect, Sense, Waker};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const LOG_FONT: f32 = 13.0;
const LOG_ROW_H: f32 = 19.0;
const TAG_W: f32 = 38.0;
/// Longest stretch of one log line that is laid out; the rest is cut so a megabyte of base64
/// cannot stall a frame.
const MAX_SHOWN: usize = 4096;
const ROW_H: f32 = 72.0;
const HEAD_H: f32 = 40.0;
const GAP: f32 = 8.0;
const MARGIN: f32 = 14.0;
const BAR_H: f32 = 54.0;
const MENU_H: f32 = 40.0;

static WAKER: OnceLock<Waker> = OnceLock::new();

/// Ask the window for a frame from any thread (control channel, native menu, quit hook).
pub fn wake() {
    if let Some(w) = WAKER.get() {
        w.wake();
    }
}

/// Icons the glass set does not have are drawn here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Glyph {
    Play,
    Stop,
    Restart,
    More,
    Clear,
    Plus,
    Gear,
}

fn draw_glyph(p: &mut Painter, c: Vec2, size: f32, glyph: Glyph, color: Color) {
    match glyph {
        Glyph::Play => p.icon(c, size, Icon::Play, color),
        Glyph::More => p.icon(c, size, Icon::Ellipsis, color),
        Glyph::Plus => p.icon(c, size, Icon::Plus, color),
        Glyph::Gear => p.icon(c, size, Icon::Gear, color),
        Glyph::Stop => {
            let s = size * 0.46;
            p.fill(Rect::from_center_size(c, Vec2::splat(s)), s * 0.22, color);
        }
        Glyph::Restart => {
            let r = size * 0.32;
            let w = size * 0.1;
            let start = -std::f32::consts::FRAC_PI_4;
            let sweep = std::f32::consts::PI * 1.5;
            p.arc(c, r, w, start, sweep, color, color);
            // Arrow head at the end of the arc, pointing along it.
            let end = start + sweep;
            let tip = c + vec2(end.cos(), end.sin()) * r;
            let along = vec2(-end.sin(), end.cos());
            let across = vec2(end.cos(), end.sin());
            let head = size * 0.17;
            let front = tip + along * head * 0.55;
            p.line(front, front - along * head + across * head, w, color);
            p.line(front, front - along * head - across * head, w, color);
        }
        Glyph::Clear => {
            // An eraser: a slanted block above a baseline.
            let u = size * 0.1;
            p.line(c + vec2(-2.4, 2.0) * u, c + vec2(1.6, -2.0) * u, u * 3.6, color);
            p.line(c + vec2(-3.4, 4.2) * u, c + vec2(3.4, 4.2) * u, u * 0.9, color);
        }
    }
}

#[derive(Clone, Copy)]
enum Tone {
    Fill(Color),
    Plain,
}

fn lay(ui: &mut Ui, text: &str, size: f32, weight: Weight, mono: bool) -> Rc<TextLayout> {
    // All text scales with the setting, which lives in the theme's body size (14 is 100%).
    let size = size * ui.ctx.theme.body_size / 14.0;
    let mut style = TextStyle::new(size).weight(weight);
    if mono {
        style = style.mono();
    }
    ui.layout_text(text, &style)
}

/// `text` shortened with an ellipsis until it fits `max` points.
fn fit(ui: &mut Ui, text: &str, size: f32, weight: Weight, mono: bool, max: f32) -> Rc<TextLayout> {
    let full = lay(ui, text, size, weight, mono);
    if full.size.x <= max {
        return full;
    }
    let chars: Vec<char> = text.chars().take(400).collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let cut: String = chars[..mid].iter().collect::<String>() + "…";
        if lay(ui, &cut, size, weight, mono).size.x <= max {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let cut: String = chars[..lo].iter().collect::<String>() + "…";
    lay(ui, &cut, size, weight, mono)
}

fn put(ui: &mut Ui, at: Vec2, layout: &Rc<TextLayout>, color: Color) {
    ui.painter().text(at, layout, color);
}

/// Text with its left edge at `x` and its middle on `cy`; returns the width.
fn put_mid(ui: &mut Ui, x: f32, cy: f32, text: &str, size: f32, weight: Weight, color: Color) -> f32 {
    let l = lay(ui, text, size, weight, false);
    put(ui, vec2(x, cy - l.size.y * 0.5), &l, color);
    l.size.x
}

/// A small rounded label: `fill` tinted at 18%, `ink` the text. Returns its width.
fn pill(ui: &mut Ui, x: f32, cy: f32, text: &str, fill: Color, ink: Color) -> f32 {
    let l = lay(ui, text, 12.0, Weight::Semibold, false);
    let (w, h) = (l.size.x + 20.0, l.size.y + 6.0);
    let r = Rect::from_min_size(vec2(x, cy - h * 0.5), vec2(w, h));
    ui.painter().fill(r, Corner::Capsule, fill.alpha(0.20));
    put(ui, vec2(x + 10.0, cy - l.size.y * 0.5), &l, ink);
    w
}

#[cfg(test)]
thread_local! {
    /// Every clickable thing drawn this frame, by its tooltip or label, for the tests.
    pub(crate) static HITS: std::cell::RefCell<Vec<(String, Rect)>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn record(name: &str, rect: Rect) {
    HITS.with(|h| h.borrow_mut().push((name.to_string(), rect)));
}

#[cfg(not(test))]
fn record(_: &str, _: Rect) {}

/// Like `record`, for names that are built with `format!`: nothing is built in release builds.
#[cfg(test)]
fn record_with(name: impl FnOnce() -> String, rect: Rect) {
    record(&name(), rect);
}

#[cfg(not(test))]
fn record_with(_: impl FnOnce() -> String, _: Rect) {}

/// A clickable area that works from the keyboard and for screen readers too.
fn press_area(ui: &mut Ui, id: Id, rect: Rect, label: &str) -> Response {
    let r = ui.interact(id, rect, Sense::Click);
    // Behind a dialog nothing may take focus, or Enter would press it.
    if ui.enabled {
        ui.ctx.focusable(r.id);
    }
    if r.hovered {
        ui.ctx.cursor = Cursor::Pointer;
    }
    if let Some(n) = ui.access(r.id, Role::Button, rect) {
        n.label(label);
    }
    r
}

fn paint_button(ui: &mut Ui, look: &Look, r: &Response, tone: Tone) -> Color {
    let (bg, fg) = match tone {
        Tone::Fill(c) => (c, on_color(c)),
        Tone::Plain => (look.button, look.text),
    };
    let bg = if r.held {
        bg.lerp(Color::BLACK, 0.18)
    } else if r.hovered {
        bg.lerp(Color::WHITE, 0.14)
    } else {
        bg
    };
    ui.painter().fill(r.rect, Corner::Capsule, bg);
    fg
}

/// A round-ended button with one icon. The tooltip says what it does.
fn icon_button(
    ui: &mut Ui,
    look: &Look,
    id: impl std::hash::Hash,
    rect: Rect,
    glyph: Glyph,
    tip: &str,
    tone: Tone,
) -> bool {
    let id = ui.make_id(id);
    let r = press_area(ui, id, rect, tip);
    record(tip, rect);
    let fg = paint_button(ui, look, &r, tone);
    let size = rect.height() * 0.6;
    draw_glyph(&mut ui.painter(), rect.center(), size, glyph, fg);
    ui.focus_ring(r.id, rect, Corner::Capsule);
    let clicked = r.clicked;
    r.on_hover_text(ui, tip);
    clicked
}

/// A round-ended button with a label, and an optional icon before it.
#[allow(clippy::too_many_arguments)]
fn text_button(
    ui: &mut Ui,
    look: &Look,
    id: impl std::hash::Hash,
    rect: Rect,
    glyph: Option<Glyph>,
    label: &str,
    tip: &str,
    tone: Tone,
) -> bool {
    let id = ui.make_id(id);
    let r = press_area(ui, id, rect, label);
    record(label, rect);
    let fg = paint_button(ui, look, &r, tone);
    let l = lay(ui, label, 13.5, Weight::Semibold, false);
    let icon = if glyph.is_some() { 16.0 + 6.0 } else { 0.0 };
    let mut x = rect.center().x - (l.size.x + icon) * 0.5;
    if let Some(g) = glyph {
        draw_glyph(&mut ui.painter(), vec2(x + 8.0, rect.center().y), 16.0, g, fg);
        x += icon;
    }
    put(ui, vec2(x, rect.center().y - l.size.y * 0.5), &l, fg);
    ui.focus_ring(r.id, rect, Corner::Capsule);
    let clicked = r.clicked;
    r.on_hover_text(ui, tip);
    clicked
}

/// A command on one line, for the card: line breaks and runs of spaces become single spaces.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One theme to pick, drawn as its own background; true when it was clicked.
fn theme_chip(ui: &mut Ui, look: &Look, name: &str, dark: bool, app: &mut model::Appearance) -> bool {
    let size = vec2(76.0, 56.0);
    let r = ui.allocate_response(size, Sense::Click);
    record_with(|| format!("theme {name}"), r.rect);
    ui.ctx.focusable(r.id);
    if r.hovered {
        ui.ctx.cursor = Cursor::Pointer;
    }
    let preview = model::Appearance { theme: name.to_string(), ..app.clone() };
    let b = crate::look::Backdrop::new(dark, &preview);
    let selected = app.theme == name;
    {
        let mut p = ui.painter();
        p.gradient(r.rect, Corner::Radius(12.0), b.from, b.to, vec2(0.9, 1.0));
        if selected {
            p.stroke(r.rect.expand(2.0), Corner::Radius(14.0), 2.5, look.accent);
        } else {
            p.stroke(r.rect, Corner::Radius(12.0), 1.0, look.line);
        }
    }
    let label = lay(ui, theme_label(name), 11.5, Weight::Semibold, false);
    let at = vec2(r.rect.center().x - label.size.x * 0.5, r.rect.max.y - label.size.y - 5.0);
    let ink = on_color(b.to.lerp(b.from, 0.5));
    put(ui, at, &label, ink);
    ui.focus_ring(r.id, r.rect, Corner::Radius(12.0));
    if let Some(n) = ui.access(r.id, Role::Button, r.rect) {
        n.label(theme_label(name));
    }
    let clicked = r.clicked && !selected;
    if clicked {
        app.theme = name.to_string();
    }
    clicked
}

/// A row of accent colours; the first (a ring) means the theme's own accent.
fn accent_row(ui: &mut Ui, look: &Look, app: &mut model::Appearance) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        for (i, choice) in std::iter::once(None).chain(ACCENTS.iter().copied().map(Some)).enumerate() {
            let r = ui.allocate_response(vec2(30.0, 30.0), Sense::Click);
            record_with(|| format!("accent {i}"), r.rect);
            ui.ctx.focusable(r.id);
            if r.hovered {
                ui.ctx.cursor = Cursor::Pointer;
            }
            let selected = app.accent == choice;
            let mut p = ui.painter();
            match choice {
                Some(c) => p.fill(r.rect.shrink(3.0), Corner::Capsule, Color::hex(c)),
                None => {
                    p.stroke(r.rect.shrink(4.0), Corner::Capsule, 2.0, look.sub);
                    p.fill(r.rect.shrink(11.0), Corner::Capsule, look.accent);
                }
            }
            if selected {
                p.stroke(r.rect, Corner::Capsule, 2.5, look.text);
            }
            if let Some(n) = ui.access(r.id, Role::Button, r.rect) {
                n.label(if choice.is_none() { "Theme accent" } else { "Accent colour" });
            }
            if r.clicked && !selected {
                app.accent = choice;
                changed = true;
            }
        }
    });
    changed
}

/// A library button for dialogs; recorded for the tests.
fn dialog_button(ui: &mut Ui, label: &str, prominent: bool) -> bool {
    let mut b = Button::new(label).width(96.0);
    if prominent {
        b = b.prominent();
    }
    let r = ui.add(b);
    record(label, r.rect);
    r.clicked
}

/// A question with Cancel and a confirming button. Returns true when confirmed; `open` is
/// cleared on either answer and on Escape.
/// A centered glass dialog that scales and fades in and out. It follows rust-glass's `modal`, with a
/// different way out: there the panel grows to 1.16 times its size while its content has already
/// faded, which leaves an empty blurred rectangle on screen that then vanishes. Here the panel shrinks
/// a little and dissolves together with its content.
fn dialog(ctx: &mut Context, name: &'static str, open: &mut bool, width: f32, f: impl FnOnce(&mut Ui)) {
    #[derive(Clone, Copy, Default)]
    struct State {
        t: Spring,
        height: f32,
        init: bool,
    }
    let id = Id::new(("dialog", name));
    let mut s: State = ctx.get(id);
    if !s.init {
        s.t = Spring::new(0.0);
        s.init = true;
    }
    let tune = if *open { Tuning::new(0.42, 0.72) } else { Tuning::new(0.28, 1.0) };
    if s.t.step(f32::from(u8::from(*open)), ctx.tuning(tune), ctx.dt) {
        ctx.request_repaint();
    }
    let t = s.t.value;
    if t < 0.004 && !*open {
        ctx.set(id, s);
        return;
    }
    let k = t.clamp(0.0, 1.0);
    let layer = ctx.layer(id, Order::Modal);
    let screen = ctx.screen;
    ctx.interact(id.with("dim"), screen, Rect::EVERYTHING, layer, Sense::Click);
    let height = s.height.max(80.0);
    let scale = if *open { 1.16 + (1.0 - 1.16) * t } else { 0.96 + (1.0 - 0.96) * t };
    let r = Rect::from_center_size(screen.center(), vec2(width, height) * scale);
    let (panel, content) =
        if *open { (k, smoothstep(0.35, 1.0, k)) } else { (smoothstep(0.1, 0.6, k), smoothstep(0.25, 0.8, k)) };
    let mut glass = Glass::new(r, Corner::Radius(30.0), ctx.theme.thick).presence(panel);
    glass.material.blur *= 1.4;
    let backdrop = ctx.prepare_glass(id, &mut glass, false);
    let mut painter = ctx.painter(layer, screen.expand(64.0));
    painter.fill(screen.expand(64.0), 0.0, Color::black(0.28 * k));
    painter.glass(&glass);
    let inner = Rect::from_center_size(screen.center(), vec2(width, height)).shrink(20.0);
    let mut ui = Ui::new(ctx, layer, id, inner);
    ui.max_rect.max.y = 1.0e5;
    ui.opacity = content;
    ui.surface = backdrop.surface();
    ui.enabled = *open;
    f(&mut ui);
    let used = ui.used().height() + 40.0;
    if (used - s.height).abs() > 0.5 {
        s.height = used;
        ctx.request_relayout();
    }
    ctx.set(id, s);
    if *open && ctx.input.take_key(Key::Escape) {
        *open = false;
    }
}

fn confirm_dialog(
    ctx: &mut Context,
    id: &'static str,
    open: &mut bool,
    title: &str,
    text: &str,
    confirm: &str,
) -> bool {
    let (mut ok, mut cancel) = (false, false);
    dialog(ctx, id, open, 400.0, |ui| {
        ui.subheading(title);
        let color = ui.surface.secondary_color();
        let style = TextStyle::new(ui.ctx.theme.body_size).wrap(ui.available_width());
        ui.styled_text(text, style, color);
        ui.space(10.0);
        ui.horizontal_right(|ui| {
            if dialog_button(ui, "Cancel", false) {
                cancel = true;
            }
            if dialog_button(ui, confirm, true) {
                ok = true;
            }
        });
    });
    if ok || cancel {
        *open = false;
    }
    ok
}

/// One entry of a "more" menu.
struct MenuRow {
    icon: Option<Icon>,
    label: &'static str,
    destructive: bool,
}

const fn mrow(icon: Option<Icon>, label: &'static str) -> MenuRow {
    MenuRow { icon, label, destructive: false }
}

/// A "⋯" button and the menu it opens; returns the chosen row.
fn more_menu(
    ui: &mut Ui,
    look: &Look,
    id: impl std::hash::Hash,
    rect: Rect,
    width: f32,
    rows: &[MenuRow],
) -> Option<usize> {
    let key = ui.make_id(id);
    let r = press_area(ui, key, rect, "More");
    record("More", rect);
    if r.clicked {
        ui.ctx.toggle_popup(key);
    }
    let fg = paint_button(ui, look, &r, Tone::Plain);
    draw_glyph(&mut ui.painter(), rect.center(), rect.height() * 0.6, Glyph::More, fg);
    ui.focus_ring(r.id, rect, Corner::Capsule);
    r.on_hover_text(ui, "More");

    let mut chosen = None;
    popup(ui.ctx, key, rect, width, |pui| {
        for (i, row) in rows.iter().enumerate() {
            let mut item = MenuItem::new(row.label);
            if let Some(icon) = row.icon {
                item = item.icon(icon);
            }
            if row.destructive {
                item = item.destructive();
            }
            let r = pui.add(item);
            record(row.label, r.rect);
            if r.clicked {
                chosen = Some(i);
            }
        }
    });
    if chosen.is_some() {
        ui.ctx.set_popup(key, false);
    }
    chosen
}

/// What `draw_list` hands back: the clicks, in order.
type Acts = Vec<Act>;

fn status_text(status: &Status, look: &Look) -> (Color, Color, String) {
    let (kind, label) = status_label(status);
    (look.status(kind), look.status_text(kind), label)
}

pub struct Gui {
    core: Core,
    sys_dark: bool,
    /// Whether to ask the OS for light or dark each frame (off in tests, which set `sys_dark`).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    poll_system: bool,
    /// The log pane follows new output until the user scrolls up.
    follow: bool,
    /// The command whose log the pane showed last frame.
    shown: Option<usize>,
    /// How many log lines the scroll area has been laid out for.
    log_seen: usize,
    /// The notice a toast was already shown for.
    toasted: Option<Instant>,
    /// Text of the alert dialogs, kept so they can fade out after their state is gone.
    delete_text: String,
    quit_text: String,
    /// The in-window menu bar, for platforms without a global one.
    show_menu: bool,
    /// The appearance changed and still has to be written once the pointer is released.
    appearance_dirty: bool,
}

impl Gui {
    pub fn new() -> Self {
        Gui::with_core(Core::new(wake))
    }

    fn with_core(core: Core) -> Self {
        Gui {
            core,
            sys_dark: true,
            poll_system: !cfg!(test),
            follow: true,
            shown: None,
            log_seen: 0,
            toasted: None,
            delete_text: String::new(),
            quit_text: String::new(),
            show_menu: !cfg!(target_os = "macos"),
            appearance_dirty: false,
        }
    }

    /// A `Gui` with no disk, network or control-channel access.
    #[cfg(test)]
    pub(crate) fn for_test(config: crate::model::Config) -> Self {
        Gui::with_core(Core::for_test(config))
    }

    /// A dialog is up, so the window behind it must not react to mouse or keyboard.
    fn modal_open(&self) -> bool {
        let c = &self.core;
        c.editing.is_some()
            || c.env_edit.is_some()
            || c.renaming.is_some()
            || c.confirm_delete.is_some()
            || c.confirm_quit
            || c.show_about
            || c.show_cli
            || c.show_settings
    }

    fn dark(&self) -> bool {
        match self.core.config.theme {
            1 => false,
            2 => true,
            _ => self.sys_dark,
        }
    }

    fn apply(&self, ctx: &mut Context, effect: Effect) {
        match effect {
            Effect::Close => ctx.host_commands.push(HostCommand::Close),
            Effect::Focus => ctx.show_window(),
            Effect::ApplyTheme(_) => ctx.request_repaint(),
        }
    }

    pub(crate) fn dispatch(&mut self, ctx: &mut Context, action: Action) {
        for effect in self.core.dispatch(action) {
            self.apply(ctx, effect);
        }
    }

    /// One frame.
    pub(crate) fn frame(&mut self, ctx: &mut Context) {
        // Status, uptime and logs change on background threads, so poll while anything runs.
        if self.core.any_active() {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
        if self.core.config.theme == 0 {
            ctx.request_repaint_after(Duration::from_secs(2));
            #[cfg(target_os = "macos")]
            if self.poll_system {
                self.sys_dark = crate::macmenu::system_dark();
            }
        }
        self.core.sync_control();
        self.core.poll_cli();
        if self.core.cli_busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        for action in menu::drain() {
            self.dispatch(ctx, action);
        }
        #[cfg(target_os = "macos")]
        {
            crate::macmenu::sync_theme(self.core.config.theme);
            crate::macmenu::sync_login(self.core.login_enabled);
            crate::macmenu::sync_toggles(self.core.cli_installed, self.core.skill_installed);
            // The macOS menu, Cmd+Q and the Dock quit without a window close; macquit blocks those.
            if crate::macquit::REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst) {
                let effect = self.core.quit_blocked();
                self.apply(ctx, effect);
            }
        }

        if self.appearance_dirty && !ctx.input.down {
            self.appearance_dirty = false;
            self.core.appearance_changed();
        }
        let look = Look::new(self.dark(), &self.core.config.appearance);
        ctx.theme.dark = look.dark;
        ctx.theme.accent = look.accent;
        ctx.theme.reduce_transparency = self.core.config.appearance.reduce_transparency;
        // The library's own widgets and every `lay` call follow the text size.
        ctx.theme.body_size = 14.0 * look.k;
        ctx.theme.caption_size = 12.0 * look.k;
        ctx.theme.title_size = 24.0 * look.k;
        self.core.expire_notice();
        self.toast_notice(ctx);

        paint_background(ctx, &look);
        clear_hits();

        let screen = ctx.screen;
        let width = screen.width() - 2.0 * MARGIN;
        let modal = self.modal_open();
        let mut y = MARGIN;
        if self.show_menu {
            let h = MENU_H * look.k;
            self.menu_bar(ctx, rect(MARGIN, y, width, h), modal);
            y += h + GAP;
        }
        let bar_h = BAR_H * look.k;
        self.top_bar(ctx, &look, rect(MARGIN, y, width, bar_h), modal);
        y += bar_h + GAP + 4.0;

        let log_h = (screen.height() * 0.32).clamp(150.0, 300.0);
        let log_top = (screen.height() - MARGIN - log_h).max(y + 80.0);
        let list = rect(MARGIN, y, width, (log_top - GAP - y).max(60.0));
        let logs = rect(MARGIN, log_top, width, (screen.height() - MARGIN - log_top).max(80.0));

        let acts = region(ctx, "list", list, |ui| {
            ui.enabled = !modal;
            draw_list(ui, &look, &self.core)
        });
        for act in acts {
            self.core.act(act);
        }
        self.log_pane(ctx, &look, logs, modal);

        self.dialogs(ctx, &look);
    }

    fn toast_notice(&mut self, ctx: &mut Context) {
        let Some((msg, at)) = self.core.notice.clone() else { return };
        if self.toasted != Some(at) {
            self.toasted = Some(at);
            ctx.toast(Some(Icon::Info), msg);
        }
    }

    /// In-window menu bar for platforms without a global one.
    fn menu_bar(&self, ctx: &mut Context, area: Rect, modal: bool) {
        Panel::new("menubar", area).corner(Corner::Capsule).padding(0.0).show(ctx, |ui| {
            ui.enabled = !modal;
            let mut x = area.min.x + 12.0;
            for (title, items) in menu::MENUS {
                let mut close = false;
                let slot = rect(x, area.min.y + (area.height() - 36.0) * 0.5, 220.0, 36.0);
                let m = ui.in_rect(("menu", *title), slot, |ui| {
                    MenuButton::new(title).menu_width(230.0).show(ui, |ui| {
                        for item in *items {
                            match item {
                                Item::Sep => ui.separator(),
                                Item::Act(a, label) => {
                                    let checked = match (a.theme(), *a) {
                                        (Some(t), _) => self.core.config.theme == t,
                                        (None, Action::ToggleLogin) => self.core.login_enabled,
                                        _ => false,
                                    };
                                    let on = match a {
                                        Action::ToggleCli => self.core.cli_installed,
                                        Action::ToggleSkill => self.core.skill_installed,
                                        _ => false,
                                    };
                                    let label = menu::label(*a, label, on);
                                    let r = ui.add(MenuItem::new(label).checked(checked));
                                    record(label, r.rect);
                                    if r.clicked {
                                        menu::push(*a);
                                        close = true;
                                    }
                                }
                            }
                        }
                    })
                });
                record_with(|| format!("menu {title}"), m.rect);
                if close {
                    ui.ctx.set_popup(m.id, false);
                }
                x += m.rect.width() + 4.0;
            }
        });
    }

    fn top_bar(&mut self, ctx: &mut Context, look: &Look, area: Rect, modal: bool) {
        let procs = &self.core.procs;
        let running = procs.iter().filter(|p| matches!(p.status(), Status::Running { .. })).count();
        let total = procs.len();
        let all_active = total > 0 && procs.iter().all(Proc::is_active);
        let mut acts: Vec<Action> = Vec::new();
        Panel::new("top", area).corner(Corner::Radius(24.0)).padding(0.0).show(ctx, |ui| {
            ui.enabled = !modal;
            let cy = area.center().y;
            let w = put_mid(ui, area.min.x + 22.0, cy, "Panidock", 21.0, Weight::Bold, look.title);
            let (fill, ink) = if running > 0 { (look.green, look.text_green) } else { (look.faint, look.sub) };
            pill(ui, area.min.x + 22.0 + w + 14.0, cy, &format!("{running}/{total} running"), fill, ink);

            let right = area.max.x - 14.0;
            let toggle = rect(right - 40.0, cy - 15.0, 40.0, 30.0);
            let add = rect(toggle.min.x - 8.0 - 96.0, cy - 15.0, 96.0, 30.0);
            let gear = rect(add.min.x - 8.0 - 40.0, cy - 15.0, 40.0, 30.0);
            if icon_button(ui, look, "settings", gear, Glyph::Gear, "Settings", Tone::Plain) {
                acts.push(Action::Settings);
            }
            if text_button(ui, look, "add", add, Some(Glyph::Plus), "Add", "Add a command", Tone::Fill(look.accent)) {
                acts.push(Action::NewCommand);
            }
            if all_active {
                if icon_button(ui, look, "all", toggle, Glyph::Stop, "Stop all commands", Tone::Fill(look.red)) {
                    acts.push(Action::StopAll);
                }
            } else if icon_button(ui, look, "all", toggle, Glyph::Play, "Start all commands", Tone::Fill(look.green)) {
                acts.push(Action::StartAll);
            }
        });
        for a in acts {
            menu::push(a);
        }
    }

    fn log_pane(&mut self, ctx: &mut Context, look: &Look, area: Rect, modal: bool) {
        let selected = self.core.selected.filter(|&i| i < self.core.procs.len());
        if selected != self.shown {
            self.shown = selected;
            self.follow = true;
        }
        let core = &self.core;
        let follow = &mut self.follow;
        let seen = &mut self.log_seen;
        region(ctx, "logs", area, |ui| {
            ui.enabled = !modal;
            ui.painter().fill(area, Corner::Radius(22.0), look.log_bg);
            ui.painter().stroke(area, Corner::Radius(22.0), 1.0, look.line);
            let Some(idx) = selected else {
                put_mid(
                    ui,
                    area.min.x + 22.0,
                    area.min.y + 28.0,
                    "Select a command to see its output.",
                    13.5,
                    Weight::Regular,
                    look.log_faint,
                );
                return;
            };
            let proc = core.procs[idx].clone();
            let cy = area.min.y + 26.0;
            let mut x = area.min.x + 22.0;
            let title = format!("Output  ·  {}", core.config.entries[idx].name);
            let title = fit(ui, &title, 14.0, Weight::Semibold, false, (area.width() - 330.0).max(80.0));
            put(ui, vec2(x, cy - title.size.y * 0.5), &title, look.log_text);
            x += title.size.x + 12.0;
            if proc.is_active() {
                x += pill(ui, x, cy, "live", look.green, look.log_green) + 6.0;
            }
            x += pill(ui, x, cy, "stdout", look.green, look.log_green) + 6.0;
            pill(ui, x, cy, "stderr", look.red, look.log_red);
            let clear = rect(area.max.x - 22.0 - 36.0, cy - 14.0, 36.0, 28.0);
            if icon_button(ui, look, "clear", clear, Glyph::Clear, "Clear output", Tone::Plain) {
                proc.clear_logs();
            }
            let body = rect(area.min.x + 12.0, area.min.y + 50.0, area.width() - 24.0, area.height() - 62.0);
            draw_log(ui, look, &proc, body, follow, seen);
        });
    }

    fn dialogs(&mut self, ctx: &mut Context, look: &Look) {
        // The quit question outranks the rest: while it is up the others are not drawn, so Escape
        // and typing reach it alone and a half-typed draft is kept for afterwards.
        self.quit_dialog(ctx);
        if self.core.confirm_quit {
            return;
        }
        self.edit_dialog(ctx, look);
        self.env_dialog(ctx, look);
        self.rename_dialog(ctx);
        self.delete_dialog(ctx);
        self.settings_dialog(ctx, look);
        self.about_dialog(ctx);
        self.cli_dialog(ctx);
    }

    fn edit_dialog(&mut self, ctx: &mut Context, look: &Look) {
        let groups: Vec<String> = self.core.config.group_names().into_iter().filter(|g| !g.is_empty()).collect();
        let mut open = self.core.editing.is_some();
        let (mut save, mut ok) = (false, false);
        let core = &mut self.core;
        dialog(ctx, "edit", &mut open, 520.0, |ui| {
            let Some(ed) = core.editing.as_mut() else { return };
            let title = if ed.is_new { "Add command" } else { "Edit command" };
            ui.subheading(title);
            ui.secondary("Runs through your login shell. Output appears when you select it.");
            ui.space(6.0);
            ui.caption("Name");
            ui.add(TextEdit::new(&mut ed.entry.name).hint("db tunnel").width(480.0));
            ui.caption("Command");
            ui.add(
                TextEdit::new(&mut ed.entry.command)
                    .hint("ssh -N -L 5432:db.internal:5432 bastion")
                    .rows(2)
                    .width(480.0),
            );
            ui.caption("Group");
            ui.horizontal(|ui| {
                let w = if groups.is_empty() { 480.0 } else { 350.0 };
                ui.add(TextEdit::new(&mut ed.entry.group).hint("optional, e.g. staging").width(w));
                if !groups.is_empty() {
                    let mut close = false;
                    let m = MenuButton::new("Existing").chevron().menu_width(200.0).show(ui, |ui| {
                        for g in &groups {
                            let r = ui.add(MenuItem::new(g).checked(ed.entry.group == *g));
                            record_with(|| format!("group {g}"), r.rect);
                            if r.clicked {
                                ed.entry.group = g.clone();
                                close = true;
                            }
                        }
                    });
                    record("Existing", m.rect);
                    if close {
                        ui.ctx.set_popup(m.id, false);
                    }
                }
            });
            ui.caption("Working dir");
            ui.add(TextEdit::new(&mut ed.entry.cwd).hint("optional, ~ allowed").width(480.0));
            ui.caption("Environment (KEY=value, one per line; overrides group and global values)");
            ui.add(TextEdit::new(&mut ed.env_text).hint("API_URL=https://example.test").rows(3).width(480.0));
            if let Some(err) = &ed.error {
                ui.styled_text(err, TextStyle::new(12.5), look.red);
            }
            ui.space(4.0);
            ui.checkbox(&mut ed.entry.autostart, "Start automatically when Panidock opens");
            ui.checkbox(&mut ed.entry.auto_restart, "Restart automatically if it exits unexpectedly");
            ui.space(10.0);
            let can_save = !ed.entry.command.trim().is_empty();
            ui.horizontal_right(|ui| {
                if dialog_button(ui, "Cancel", false) {
                    ok = true;
                }
                if ui.add_enabled(can_save, |ui| dialog_button(ui, "Save", true)) {
                    save = true;
                }
            });
        });
        if save {
            core.commit_edit();
        } else if ok || (!open && core.editing.is_some()) {
            core.editing = None;
        }
    }

    fn env_dialog(&mut self, ctx: &mut Context, look: &Look) {
        let mut open = self.core.env_edit.is_some();
        let (mut save, mut cancel) = (false, false);
        let core = &mut self.core;
        dialog(ctx, "env", &mut open, 520.0, |ui| {
            let Some(draft) = core.env_edit.as_mut() else { return };
            let (title, who) = match &draft.scope {
                EnvScope::All => ("Environment for all commands".to_string(), "every command".to_string()),
                EnvScope::Group(g) if g.is_empty() => {
                    ("Environment for ungrouped commands".to_string(), "the ungrouped commands".to_string())
                }
                EnvScope::Group(g) => (format!("Environment for “{g}”"), format!("every command in “{g}”")),
            };
            ui.subheading(&title);
            ui.secondary(&format!("Set for {who}. A group overrides the global values and a command overrides both. Applies the next time a command starts."));
            ui.space(6.0);
            ui.add(TextEdit::new(&mut draft.text).hint("KEY=value, one per line").rows(7).width(480.0));
            if let Some(err) = &draft.error {
                ui.styled_text(err, TextStyle::new(12.5), look.red);
            }
            ui.space(10.0);
            ui.horizontal_right(|ui| {
                if dialog_button(ui, "Cancel", false) {
                    cancel = true;
                }
                if dialog_button(ui, "Save", true) {
                    save = true;
                }
            });
        });
        if save {
            core.save_env();
        } else if cancel || (!open && core.env_edit.is_some()) {
            core.cancel_env();
        }
    }

    fn rename_dialog(&mut self, ctx: &mut Context) {
        let mut open = self.core.renaming.is_some();
        let (mut ok, mut cancel) = (false, false);
        let core = &mut self.core;
        dialog(ctx, "rename", &mut open, 420.0, |ui| {
            let Some((old, new)) = core.renaming.as_mut() else { return };
            ui.subheading("Rename group");
            ui.secondary(&format!("New name for “{old}”"));
            ui.space(6.0);
            ui.add(TextEdit::new(new).width(380.0));
            ui.space(10.0);
            ui.horizontal_right(|ui| {
                if dialog_button(ui, "Cancel", false) {
                    cancel = true;
                }
                if dialog_button(ui, "Rename", true) {
                    ok = true;
                }
            });
        });
        if ok {
            if let Some((old, new)) = core.renaming.take() {
                core.rename_group(&old, &new);
            }
        } else if cancel || (!open && core.renaming.is_some()) {
            core.renaming = None;
        }
    }

    fn delete_dialog(&mut self, ctx: &mut Context) {
        let target = self.core.confirm_delete;
        let name = target.and_then(|i| self.core.config.entries.get(i)).map(|e| e.name.clone());
        if target.is_some() && name.is_none() {
            self.core.confirm_delete = None;
        }
        if let Some(n) = &name {
            self.delete_text = format!("Stop and delete “{n}”? This can't be undone.");
        }
        let mut open = name.is_some();
        let confirmed = confirm_dialog(ctx, "delete", &mut open, "Delete command", &self.delete_text, "Delete");
        if confirmed && let Some(i) = target {
            self.core.delete(i);
        }
        if !open {
            self.core.confirm_delete = None;
        }
    }

    fn quit_dialog(&mut self, ctx: &mut Context) {
        let mut open = false;
        if self.core.confirm_quit {
            match self.core.quit_check() {
                Ok(names) => {
                    let plural = if names.len() == 1 { "" } else { "s" };
                    let mut text = format!("{} running command{plural} will be stopped.", names.len());
                    for n in names.iter().take(6) {
                        text.push_str(&format!("\n•  {n}"));
                    }
                    if names.len() > 6 {
                        text.push_str(&format!("\n…and {} more", names.len() - 6));
                    }
                    self.quit_text = text;
                    open = true;
                }
                Err(effect) => self.apply(ctx, effect),
            }
        }
        let confirmed = confirm_dialog(ctx, "quit", &mut open, "Quit Panidock?", &self.quit_text, "Quit");
        if confirmed {
            let effect = self.core.confirm_quit_now();
            self.apply(ctx, effect);
        } else if !open && self.core.confirm_quit {
            self.core.cancel_quit();
        }
    }

    fn settings_dialog(&mut self, ctx: &mut Context, look: &Look) {
        let mut open = self.core.show_settings;
        let mut close = false;
        let mut queue: Vec<Action> = Vec::new();
        let mut reset = false;
        let mut changed = false;
        let mut login = self.core.login_enabled;
        let mut cli = self.core.cli_installed;
        let mut skill = self.core.skill_installed;
        let mut mode = self.core.config.theme as usize;
        let dark = self.dark();
        let height = (ctx.screen.height() - 170.0).clamp(240.0, 560.0);
        let app = &mut self.core.config.appearance;
        dialog(ctx, "settings", &mut open, 580.0, |ui| {
            ui.subheading("Settings");
            ScrollArea::new().id("settings").height(height).show(ui, |ui| {
                section(ui, "General", |ui| {
                    let r = ui.toggle(&mut login, "Start Panidock when I log in");
                    record("Start at login", r.rect);
                    if r.changed {
                        queue.push(Action::ToggleLogin);
                    }
                    let where_ = if cfg!(target_os = "macos") {
                        "a login item (a LaunchAgent in ~/Library/LaunchAgents)"
                    } else {
                        "an autostart entry (in ~/.config/autostart)"
                    };
                    ui.secondary(&format!(
                        "Adds {where_}. It starts once you sign in after a restart, then any command marked \"Start automatically\" starts with it."
                    ));
                });
                section(ui, "Appearance", |ui| {
                    ui.caption("Mode");
                    if ui.segmented(&mut mode, &["Match system", "Light", "Dark"]).changed {
                        queue.push([Action::ThemeSystem, Action::ThemeLight, Action::ThemeDark][mode.min(2)]);
                    }
                    ui.space(4.0);
                    ui.caption("Theme");
                    ui.horizontal(|ui| {
                        for name in THEMES.iter().map(|t| t.name).chain(["custom"]) {
                            if theme_chip(ui, look, name, dark, app) {
                                changed = true;
                            }
                        }
                    });
                    if app.theme == "custom" {
                        ui.caption("Background, top left to bottom right");
                        ui.horizontal(|ui| {
                            let fallback = look.backdrop;
                            let mut from = app.bg_from.map_or(fallback.from, Color::hex);
                            let mut to = app.bg_to.map_or(fallback.to, Color::hex);
                            if ui.color_picker(&mut from).changed {
                                app.bg_from = Some(from.to_hex());
                                changed = true;
                            }
                            if ui.color_picker(&mut to).changed {
                                app.bg_to = Some(to.to_hex());
                                changed = true;
                            }
                        });
                    }
                    ui.space(4.0);
                    ui.caption("Accent");
                    if accent_row(ui, look, app) {
                        changed = true;
                    }
                    ui.space(4.0);
                    ui.caption(&format!("Card solidity {:.0}%  (higher is easier to read)", app.solid * 100.0));
                    let r = ui.slider(&mut app.solid, MIN_SOLID..=1.0);
                    record("Card solidity", r.rect);
                    changed |= r.changed;
                    ui.caption(&format!("Text size {:.0}%", app.text * 100.0));
                    let r = ui.slider(&mut app.text, MIN_TEXT..=MAX_TEXT);
                    record("Text size", r.rect);
                    changed |= r.changed;
                    ui.space(4.0);
                    let r = ui.toggle(&mut app.glow, "Soft glow in the background");
                    record("Background glow", r.rect);
                    changed |= r.changed;
                    let r = ui.toggle(&mut app.reduce_transparency, "Reduce transparency");
                    record("Reduce transparency", r.rect);
                    changed |= r.changed;
                    ui.space(4.0);
                    if dialog_button(ui, "Reset", false) {
                        reset = true;
                    }
                });
                section(ui, "Terminal", |ui| {
                    let r = ui.toggle(&mut cli, "Use the panidock command in Terminal");
                    record("Command line tool", r.rect);
                    if r.changed {
                        queue.push(Action::ToggleCli);
                    }
                    ui.secondary(
                        "Links ~/.local/bin/panidock to this app, so you can run panidock status, start, stop and logs from any shell (and let agents do the same).",
                    );
                });
                section(ui, "Agents", |ui| {
                    let r = ui.toggle(&mut skill, "Claude Code skill");
                    record("Claude Code skill", r.rect);
                    if r.changed {
                        queue.push(Action::ToggleSkill);
                    }
                    ui.secondary(
                        "Writes a skill to ~/.claude/skills/panidock so Claude Code can start, stop and read your commands through the panidock command (turn that on above). Nothing is written until you switch this on.",
                    );
                });
            });
            ui.space(8.0);
            ui.horizontal_right(|ui| {
                if dialog_button(ui, "Done", true) {
                    close = true;
                }
            });
        });
        for action in queue {
            menu::push(action);
        }
        if reset {
            self.core.reset_appearance();
        } else if changed {
            self.appearance_dirty = true;
        }
        self.core.show_settings = open && !close;
        if !self.core.show_settings && self.appearance_dirty {
            self.appearance_dirty = false;
            self.core.appearance_changed();
        }
    }

    fn about_dialog(&mut self, ctx: &mut Context) {
        let mut open = self.core.show_about;
        let mut close = false;
        dialog(ctx, "about", &mut open, 420.0, |ui| {
            ui.subheading("Panidock");
            ui.secondary(&format!("Version {}", env!("CARGO_PKG_VERSION")));
            ui.space(6.0);
            ui.label("Run, group and watch long-lived commands such as SSH tunnels.");
            ui.secondary("Commands die with the app, and agents can drive it through the panidock CLI.");
            ui.space(10.0);
            ui.horizontal_right(|ui| {
                if dialog_button(ui, "Close", true) {
                    close = true;
                }
            });
        });
        self.core.show_about = open && !close;
    }

    fn cli_dialog(&mut self, ctx: &mut Context) {
        let mut open = self.core.show_cli;
        let mut close = false;
        dialog(ctx, "cli", &mut open, 620.0, |ui| {
            ui.subheading("Command-line usage");
            ui.secondary("Agents and scripts control this app through the same binary.");
            ui.space(6.0);
            let style = TextStyle::new(12.0).mono();
            let color = ui.surface.secondary_color();
            ui.styled_text(ctl::USAGE, style, color);
            ui.space(10.0);
            ui.horizontal_right(|ui| {
                if dialog_button(ui, "Close", true) {
                    close = true;
                }
            });
        });
        self.core.show_cli = open && !close;
    }
}

fn clear_hits() {
    #[cfg(test)]
    HITS.with(|h| h.borrow_mut().clear());
}

impl App for Gui {
    fn setup(&mut self, ctx: &mut Context) {
        if let Some(w) = ctx.waker() {
            let _ = WAKER.set(w);
        }
    }

    fn update(&mut self, ctx: &mut Context, _info: &FrameInfo) {
        self.frame(ctx);
    }

    /// Closing the window stops every command, so ask first when any is running.
    fn close_requested(&mut self, ctx: &mut Context) -> bool {
        let cancel = self.core.close_requested();
        if cancel {
            ctx.request_repaint();
        }
        !cancel
    }

    fn window_created(&mut self, window: &rust_glass::winit::window::Window) {
        self.sys_dark = window.theme().is_none_or(|t| t == rust_glass::winit::window::Theme::Dark);
        #[cfg(target_os = "macos")]
        {
            crate::macicon::set_dock_icon();
            crate::macquit::install(wake);
            crate::macmenu::install(wake);
        }
    }
}

fn paint_background(ctx: &mut Context, look: &Look) {
    let screen = ctx.screen.expand(64.0);
    let b = look.backdrop;
    let (a, to, blob1, blob2) = (b.from, b.to, b.blob1, b.blob2);
    let mut p = ctx.background();
    p.gradient(screen, 0.0, a, to, vec2(0.9, 1.0));
    if !b.glow {
        return p.blur(screen, 0.0, 90.0);
    }
    let big = screen.width().max(screen.height()) * 0.5;
    p.fill(
        Rect::from_center_size(
            vec2(screen.min.x + screen.width() * 0.2, screen.min.y + screen.height() * 0.25),
            Vec2::splat(big),
        ),
        big * 0.5,
        blob1,
    );
    p.fill(
        Rect::from_center_size(
            vec2(screen.min.x + screen.width() * 0.85, screen.min.y + screen.height() * 0.8),
            Vec2::splat(big * 0.9),
        ),
        big * 0.45,
        blob2,
    );
    p.blur(screen, 0.0, 90.0);
}

/// The command list: groups with their headers, and one card per command.
fn draw_list(ui: &mut Ui, look: &Look, core: &Core) -> Acts {
    let mut acts: Acts = Vec::new();
    if core.config.entries.is_empty() {
        let c = ui.available().center();
        let l = lay(ui, "No commands yet", 19.0, Weight::Semibold, false);
        put(ui, vec2(c.x - l.size.x * 0.5, c.y - 50.0), &l, look.text);
        for (n, line) in [
            "Add one to run an SSH tunnel, dev server, or any long-running process,",
            "or use File > Import to load a shared set.",
        ]
        .iter()
        .enumerate()
        {
            let l = lay(ui, line, 13.5, Weight::Regular, false);
            put(ui, vec2(c.x - l.size.x * 0.5, c.y - 18.0 + n as f32 * 22.0), &l, look.faint);
        }
        return acts;
    }
    let groups = core.config.group_names();
    let show_headers = groups.len() > 1 || groups.first().is_some_and(|g| !g.is_empty());
    ui.spacing = GAP;
    ScrollArea::new().id("cmds").show(ui, |ui| {
        for g in &groups {
            let idxs = core.group_indices(g);
            let collapsed = show_headers && core.collapsed.contains(g);
            if show_headers {
                let r = ui.allocate(vec2(ui.available_width(), HEAD_H * look.k));
                group_header(ui, look, core, g, &idxs, collapsed, r, &mut acts);
            }
            if collapsed {
                continue;
            }
            for &i in &idxs {
                let r = ui.allocate(vec2(ui.available_width(), ROW_H * look.k));
                command_row(ui, look, core, i, r, &mut acts);
            }
            ui.space(8.0);
        }
    });
    acts
}

#[allow(clippy::too_many_arguments)]
fn group_header(
    ui: &mut Ui,
    look: &Look,
    core: &Core,
    g: &str,
    idxs: &[usize],
    collapsed: bool,
    r: Rect,
    acts: &mut Acts,
) {
    let running = idxs.iter().filter(|&&i| matches!(core.procs[i].status(), Status::Running { .. })).count();
    let all_active = !idxs.is_empty() && idxs.iter().all(|&i| core.procs[i].is_active());
    let cy = r.center().y;
    let key = ("group", g.to_string());

    let toggle = rect(r.max.x - 14.0 - 40.0, cy - 14.0, 40.0, 28.0);
    let more = rect(toggle.min.x - 6.0 - 36.0, cy - 14.0, 36.0, 28.0);
    let owned = g.to_string();
    let mut rows = vec![
        mrow(None, "Restart all"),
        mrow(Some(Icon::Plus), "Add command here"),
        mrow(Some(Icon::Sliders), "Environment…"),
    ];
    let rename_at = if g.is_empty() {
        None
    } else {
        rows.push(mrow(Some(Icon::Pencil), "Rename group"));
        Some(rows.len() - 1)
    };
    rows.push(mrow(Some(Icon::Share), "Export group…"));
    let export_at = rows.len() - 1;
    match more_menu(ui, look, (&key, "more"), more, 210.0, &rows) {
        Some(0) => acts.push(Act::Group(GroupAct::Restart, owned.clone())),
        Some(1) => acts.push(Act::AddTo(owned.clone())),
        Some(2) => acts.push(Act::GroupEnv(owned.clone())),
        Some(n) if Some(n) == rename_at => acts.push(Act::RenameGroup(owned.clone())),
        Some(n) if n == export_at => acts.push(Act::ExportGroup(owned.clone())),
        _ => {}
    }
    if all_active {
        if icon_button(ui, look, (&key, "toggle"), toggle, Glyph::Stop, "Stop all in this group", Tone::Fill(look.red))
        {
            acts.push(Act::Group(GroupAct::Stop, owned.clone()));
        }
    } else if icon_button(
        ui,
        look,
        (&key, "toggle"),
        toggle,
        Glyph::Play,
        "Start all in this group",
        Tone::Fill(look.green),
    ) {
        acts.push(Act::Group(GroupAct::Start, owned.clone()));
    }

    // The title area folds and unfolds the group.
    let title_area = rect(r.min.x, r.min.y, (more.min.x - r.min.x - 8.0).max(40.0), r.height());
    let id = ui.make_id((&key, "fold"));
    let resp = press_area(ui, id, title_area, if collapsed { "Expand group" } else { "Collapse group" });
    record("fold", title_area);
    let icon = if collapsed { Icon::ChevronRight } else { Icon::ChevronDown };
    ui.painter().icon(vec2(r.min.x + 14.0, cy), 15.0, icon, look.faint);
    let title = if g.is_empty() { "Ungrouped" } else { g };
    let title = fit(ui, title, 15.0, Weight::Semibold, false, (title_area.width() - 150.0).max(40.0));
    put(ui, vec2(r.min.x + 30.0, cy - title.size.y * 0.5), &title, look.sub);
    put_mid(
        ui,
        r.min.x + 30.0 + title.size.x + 10.0,
        cy,
        &format!("{running}/{} running", idxs.len()),
        12.0,
        Weight::Regular,
        look.faint,
    );
    if resp.clicked {
        acts.push(Act::Toggle(owned));
    }
}

fn command_row(ui: &mut Ui, look: &Look, core: &Core, i: usize, r: Rect, acts: &mut Acts) {
    let e = &core.config.entries[i];
    let proc = &core.procs[i];
    let (color, ink, label) = status_text(&proc.status(), look);
    let active = proc.is_active();
    let selected = core.selected == Some(i);
    let cy = r.center().y;
    let key = ("row", e.id);

    // The card goes first so its buttons, added after, win the clicks over it.
    let card_id = ui.make_id((key, "card"));
    let card = press_area(ui, card_id, r, &format!("{}, {}", e.name, label));
    record_with(|| format!("row {i}"), r);
    ui.focus_ring(card.id, r, Corner::Radius(18.0));
    let fill = if selected || card.hovered { look.card_sel } else { look.card };
    {
        let mut p = ui.painter();
        p.fill(r, Corner::Radius(18.0), fill);
        p.stroke(
            r,
            Corner::Radius(18.0),
            if selected { 1.5 } else { 1.0 },
            if selected { look.accent } else { look.line },
        );
        p.fill(rect(r.min.x + 8.0, r.min.y + 14.0, 4.0, r.height() - 28.0), Corner::Capsule, color);
    }

    let more = rect(r.max.x - 16.0 - 30.0, cy - 14.0, 30.0, 28.0);
    let main = rect(more.min.x - 6.0 - 34.0, cy - 14.0, 34.0, 28.0);
    let mut buttons_left = main.min.x;
    let mut hit = false;
    let rows = [
        mrow(None, "Restart"),
        mrow(Some(Icon::Pencil), "Edit"),
        MenuRow { icon: Some(Icon::Trash), label: "Delete", destructive: true },
    ];
    match more_menu(ui, look, (key, "more"), more, 170.0, &rows) {
        Some(0) => acts.push(Act::Restart(i)),
        Some(1) => acts.push(Act::Edit(i)),
        Some(2) => acts.push(Act::Delete(i)),
        _ => {}
    }
    // Only what makes sense right now: Start when stopped, Restart and Stop when running.
    if active {
        let restart = rect(main.min.x - 6.0 - 34.0, cy - 14.0, 34.0, 28.0);
        buttons_left = restart.min.x;
        if icon_button(ui, look, (key, "stop"), main, Glyph::Stop, "Stop", Tone::Fill(look.red)) {
            acts.push(Act::Stop(i));
            hit = true;
        }
        if icon_button(ui, look, (key, "restart"), restart, Glyph::Restart, "Restart", Tone::Plain) {
            acts.push(Act::Restart(i));
            hit = true;
        }
    } else if icon_button(ui, look, (key, "start"), main, Glyph::Play, "Start", Tone::Fill(look.green)) {
        acts.push(Act::Start(i));
        hit = true;
    }
    let busy = ui.ctx.popup_open(ui.make_id((key, "more")));
    if card.clicked && !hit && !busy {
        acts.push(Act::Select(i));
    }

    let text_w = (buttons_left - r.min.x - 40.0).max(60.0);
    let name = fit(ui, &e.name, 17.0, Weight::Semibold, false, (text_w - 150.0).max(80.0));
    put(ui, vec2(r.min.x + 26.0, r.min.y + 12.0), &name, look.text);
    let label = fit(ui, &label, 12.0, Weight::Semibold, false, (text_w - name.size.x - 30.0).max(40.0));
    let pill_x = r.min.x + 26.0 + name.size.x + 10.0;
    let pill_w = label.size.x + 20.0;
    let pill_h = label.size.y + 6.0;
    ui.painter().fill(
        rect(pill_x, r.min.y + 12.0 + name.size.y * 0.5 - pill_h * 0.5, pill_w, pill_h),
        Corner::Capsule,
        color.alpha(0.20),
    );
    put(ui, vec2(pill_x + 10.0, r.min.y + 12.0 + name.size.y * 0.5 - label.size.y * 0.5), &label, ink);
    let vars = core.config.effective_env(i).len();
    if vars > 0 {
        let x = pill_x + pill_w + 6.0;
        let badge = format!("env {vars}");
        let l = lay(ui, &badge, 11.5, Weight::Medium, false);
        if x + l.size.x + 16.0 < buttons_left - 8.0 {
            let cy = r.min.y + 12.0 + name.size.y * 0.5;
            let badge_rect = rect(x, cy - l.size.y * 0.5 - 2.0, l.size.x + 14.0, l.size.y + 4.0);
            record("env badge", badge_rect);
            ui.painter().stroke(badge_rect, Corner::Capsule, 1.0, look.sub.alpha(0.55));
            put(ui, vec2(x + 7.0, cy - l.size.y * 0.5), &l, look.sub);
        }
    }
    let command = fit(ui, &one_line(&e.command), 12.5, Weight::Regular, true, text_w);
    put(ui, vec2(r.min.x + 26.0, r.max.y - 13.0 - command.size.y), &command, look.sub);
}

/// The log of one command, one row per line, newest at the bottom.
fn draw_log(ui: &mut Ui, look: &Look, proc: &Proc, body: Rect, follow: &mut bool, seen: &mut usize) {
    let (row_h, tag_w) = (LOG_ROW_H * look.k, TAG_W * look.k);
    let total = proc.with_logs(|l| l.len());
    let longest = proc.with_logs(|l| l.iter().map(|x| x.text.len().min(MAX_SHOWN)).max().unwrap_or(0));
    let advance = lay(ui, "MMMMMMMMMM", LOG_FONT, Weight::Regular, true).size.x / 10.0;
    let content_w = (tag_w + longest as f32 * advance + 24.0).clamp(body.width(), 60_000.0);
    let max_y = (total as f32 * row_h - body.height()).max(0.0);
    // The scroll area clamps to the content size of the previous frame. When lines were added,
    // lay the frame out again so it knows the new end before we move to it.
    let grew = total != *seen;
    *seen = total;
    if grew && *follow {
        ui.ctx.request_relayout();
    }

    ui.in_rect("logbody", body, |ui| {
        ui.spacing = 0.0;
        // Scrolling up leaves the end at once, even in a frame that is laid out twice.
        let wheel = ui.ctx.input.scroll;
        if wheel.y > 0.0 && ui.ctx.input.pointer.is_some_and(|p| body.contains(p)) {
            *follow = false;
        }
        if *follow {
            let off = scroll_offset(ui, "logs");
            set_scroll_offset(ui, "logs", vec2(off.x, max_y));
        }
        ScrollArea::both().id("logs").height(body.height()).content_width(content_w).show_rows(
            ui,
            row_h,
            total,
            |ui, range| {
                ui.spacing = 0.0;
                // Copy the visible rows out so the output threads are not blocked during layout.
                let rows: Vec<(Stream, String)> = proc.with_logs(|logs| {
                    logs.iter().skip(range.start).take(range.len()).map(|l| (l.stream, l.text.clone())).collect()
                });
                for (stream, text) in &rows {
                    let row = ui.allocate(vec2(content_w, row_h));
                    let (tag, tag_color, text_color) = match stream {
                        Stream::Out => ("OUT", look.log_green.alpha(0.75), look.log_green),
                        Stream::Err => ("ERR", look.log_red, look.log_red),
                        Stream::Sys => ("SYS", look.log_faint, look.log_sub),
                    };
                    if *stream == Stream::Err {
                        ui.painter().fill(row, 0.0, look.red.alpha(0.10));
                    }
                    let tag = lay(ui, tag, 10.5, Weight::Semibold, true);
                    put(ui, vec2(row.min.x + 4.0, row.center().y - tag.size.y * 0.5), &tag, tag_color);
                    let mut x = row.min.x + tag_w;
                    let shown: String = text.chars().take(MAX_SHOWN).collect();
                    for seg in ansi::parse(&shown, look.dark) {
                        let color = seg.color.map_or(text_color, |c| {
                            Color::rgb(c.0 as f32 / 255.0, c.1 as f32 / 255.0, c.2 as f32 / 255.0)
                        });
                        let l = lay(ui, &seg.text, LOG_FONT, Weight::Regular, true);
                        put(ui, vec2(x, row.center().y - l.size.y * 0.5), &l, color);
                        x += l.size.x;
                    }
                }
            },
        );
        // Scrolled up: stop following. Back at the bottom: follow again.
        if !(grew && *follow) {
            *follow = scroll_offset(ui, "logs").y >= max_y - 2.0 * row_h;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Config, Entry};
    use crate::runner;
    use crate::testutil::lock;
    use rust_glass::input::{Event, Key};

    pub(crate) fn ent(name: &str, command: &str, group: &str) -> Entry {
        Entry { name: name.into(), command: command.into(), group: group.into(), ..Default::default() }
    }

    pub(crate) fn cfg(mut entries: Vec<Entry>) -> Config {
        for (i, e) in entries.iter_mut().enumerate() {
            e.id = i as u64 + 1;
        }
        let mut c = Config::default();
        c.next_id = entries.len() as u64;
        c.entries = entries;
        c
    }

    /// Drives the window with scripted input and no GPU.
    struct Rig {
        ctx: Context,
        gui: Gui,
        t: f64,
    }

    impl Rig {
        fn new(entries: Vec<Entry>) -> Self {
            // Another test's menu clicks must not leak into this one.
            let _ = menu::drain();
            let mut r = Rig { ctx: Context::new(), gui: Gui::for_test(cfg(entries)), t: 0.0 };
            r.gui.setup(&mut r.ctx);
            r.idle(3);
            r
        }

        fn frame(&mut self, ev: &[Event]) {
            self.t += 1.0 / 60.0;
            for round in 0..4 {
                let events = if round == 0 { ev } else { &[] };
                self.ctx.begin_frame(vec2(980.0, 680.0), 1.0, self.t, events);
                self.gui.update(&mut self.ctx, &FrameInfo::default());
                self.ctx.end_frame();
                if !self.ctx.wants_relayout() {
                    break;
                }
            }
        }

        fn idle(&mut self, n: usize) {
            for _ in 0..n {
                self.frame(&[]);
            }
        }

        fn click(&mut self, p: Vec2) {
            self.frame(&[Event::PointerMoved(p)]);
            self.frame(&[Event::PointerDown]);
            self.frame(&[Event::PointerUp]);
            self.idle(4);
        }

        fn rects(&self, name: &str) -> Vec<Rect> {
            HITS.with(|h| h.borrow().iter().filter(|(n, _)| n == name).map(|(_, r)| *r).collect())
        }

        fn has(&self, name: &str) -> bool {
            !self.rects(name).is_empty()
        }

        fn click_nth(&mut self, name: &str, n: usize) {
            let r = *self.rects(name).get(n).unwrap_or_else(|| panic!("no {name} #{n}; have {:?}", self.names()));
            self.click(r.center());
        }

        fn click_on(&mut self, name: &str) {
            self.click_nth(name, 0);
        }

        /// Click something that opens a popup and let it finish opening.
        fn open(&mut self, name: &str, n: usize) {
            self.click_nth(name, n);
            self.idle(30);
        }

        fn names(&self) -> Vec<String> {
            HITS.with(|h| h.borrow().iter().map(|(n, _)| n.clone()).collect())
        }

        fn key(&mut self, k: Key) {
            self.frame(&[Event::Key(k)]);
            self.idle(4);
        }

        fn stop_all(&mut self) {
            runner::shutdown(&self.gui.core.procs);
        }
    }

    fn sleeper(name: &str, group: &str) -> Entry {
        ent(name, "sleep 30", group)
    }

    #[track_caller]
    fn wait_for(rig: &mut Rig, ok: impl Fn(&Gui) -> bool) {
        for _ in 0..200 {
            rig.idle(1);
            if ok(&rig.gui) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("timed out");
    }

    fn running(g: &Gui, i: usize) -> bool {
        matches!(g.core.procs[i].status(), Status::Running { .. })
    }

    #[test]
    fn empty_list_shows_the_hint_and_the_add_button_opens_the_editor() {
        let _g = lock();
        let mut r = Rig::new(vec![]);
        assert!(r.has("Add") && r.has("Start all commands"));
        assert!(r.gui.core.editing.is_none());
        r.click_on("Add");
        let ed = r.gui.core.editing.as_ref().expect("editor opens");
        assert!(ed.is_new);
        assert!(r.has("Save") && r.has("Cancel"));
    }

    #[test]
    fn start_button_runs_the_command_selects_it_and_turns_into_stop_and_restart() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", ""), sleeper("b", "")]);
        assert!(r.has("Start") && !r.has("Stop"));
        r.click_nth("Start", 1);
        wait_for(&mut r, |g| running(g, 1));
        assert_eq!(r.gui.core.selected, Some(1));
        assert!(!r.gui.core.procs[0].is_active());
        assert!(r.has("Stop") && r.has("Restart"));
        r.click_on("Stop");
        wait_for(&mut r, |g| !g.core.procs[1].is_active());
        r.idle(3);
        assert!(!r.has("Stop"));
        r.stop_all();
    }

    #[test]
    fn restart_button_restarts_a_running_command() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        r.click_on("Start");
        wait_for(&mut r, |g| running(g, 0));
        let pid = match r.gui.core.procs[0].status() {
            Status::Running { pid, .. } => pid,
            s => panic!("{s:?}"),
        };
        r.click_on("Restart");
        wait_for(&mut r, |g| matches!(g.core.procs[0].status(), Status::Running { pid: p, .. } if p != pid));
        r.stop_all();
    }

    #[test]
    fn clicking_a_card_selects_it_but_clicking_its_buttons_does_not_select_another() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", ""), sleeper("b", "")]);
        assert_eq!(r.gui.core.selected, Some(0));
        let row = r.rects("row 1")[0];
        r.click(vec2(row.min.x + 200.0, row.center().y));
        assert_eq!(r.gui.core.selected, Some(1));

        // The "more" button of row 0 opens its menu and leaves the selection alone.
        r.open("More", 0);
        assert_eq!(r.gui.core.selected, Some(1));
        assert!(r.has("Edit") && r.has("Delete"));
    }

    #[test]
    fn row_menu_edit_restart_and_delete() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", ""), sleeper("b", "")]);
        r.open("More", 1);
        r.click_on("Edit");
        let ed = r.gui.core.editing.take().expect("edit");
        assert!(!ed.is_new);
        assert_eq!(ed.entry.name, "b");

        r.idle(30);
        r.open("More", 0);
        r.click_on("Delete");
        assert_eq!(r.gui.core.confirm_delete, Some(0));
        r.gui.core.confirm_delete = None;

        r.idle(30);
        r.open("More", 0);
        r.click_on("Restart");
        wait_for(&mut r, |g| running(g, 0));
        r.stop_all();
    }

    #[test]
    fn group_headers_fold_start_stop_and_offer_a_menu() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "web"), sleeper("b", "web"), sleeper("c", "db")]);
        assert_eq!(r.rects("fold").len(), 2);
        assert!(r.has("row 0") && r.has("row 2"));

        r.click_nth("fold", 0);
        assert!(r.gui.core.collapsed.contains("web"));
        assert!(!r.has("row 0") && r.has("row 2"));
        r.click_nth("fold", 0);
        assert!(r.gui.core.collapsed.is_empty());

        r.click_nth("Start all in this group", 0);
        wait_for(&mut r, |g| running(g, 0) && running(g, 1));
        assert!(!r.gui.core.procs[2].is_active());
        assert!(r.has("Stop all in this group"));
        r.click_on("Stop all in this group");
        wait_for(&mut r, |g| !g.core.procs[0].is_active() && !g.core.procs[1].is_active());

        r.open("More", 0);
        assert!(r.has("Restart all") && r.has("Add command here") && r.has("Rename group") && r.has("Export group…"));
        r.click_on("Restart all");
        wait_for(&mut r, |g| running(g, 0) && running(g, 1));

        r.idle(30);
        r.open("More", 0);
        r.click_on("Add command here");
        let ed = r.gui.core.editing.take().unwrap();
        assert!(ed.is_new);
        assert_eq!(ed.entry.group, "web");

        r.idle(30);
        r.open("More", 0);
        r.click_on("Rename group");
        assert_eq!(r.gui.core.renaming, Some(("web".to_string(), "web".to_string())));
        r.stop_all();
    }

    #[test]
    fn ungrouped_commands_next_to_groups_get_an_ungrouped_header_without_rename() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "web"), sleeper("b", "")]);
        assert_eq!(r.rects("fold").len(), 2);
        // Header, row, header, row: the third "More" belongs to the ungrouped header.
        r.open("More", 2);
        assert!(r.has("Restart all") && !r.has("Rename group"));
    }

    #[test]
    fn start_all_and_stop_all_in_the_top_bar() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", ""), sleeper("b", "")]);
        r.click_on("Start all commands");
        wait_for(&mut r, |g| running(g, 0) && running(g, 1));
        assert!(r.has("Stop all commands") && !r.has("Start all commands"));
        r.click_on("Stop all commands");
        wait_for(&mut r, |g| !g.core.any_active());
        assert!(r.has("Start all commands"));
    }

    #[test]
    fn menu_actions_reach_the_core_and_apply_effects() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        menu::push(Action::ThemeLight);
        r.idle(2);
        assert_eq!(r.gui.core.config.theme, 1);
        assert!(!r.ctx.theme.dark);
        menu::push(Action::ThemeDark);
        r.idle(2);
        assert!(r.ctx.theme.dark);
        menu::push(Action::ThemeSystem);
        r.gui.sys_dark = false;
        r.idle(2);
        assert!(!r.ctx.theme.dark);
        r.gui.sys_dark = true;
        r.idle(2);
        assert!(r.ctx.theme.dark);

        menu::push(Action::About);
        r.idle(10);
        assert!(r.gui.core.show_about);
        r.click_on("Close");
        assert!(!r.gui.core.show_about);

        menu::push(Action::CliHelp);
        r.idle(10);
        assert!(r.gui.core.show_cli);
        r.key(Key::Escape);
        r.idle(10);
        assert!(!r.gui.core.show_cli);
    }

    #[test]
    fn delete_dialog_confirms_cancels_and_drops_stale_targets() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", ""), sleeper("b", "")]);
        r.gui.core.confirm_delete = Some(1);
        r.idle(20);
        assert!(r.has("Cancel") && r.has("Delete"));
        r.click_on("Cancel");
        assert_eq!(r.gui.core.confirm_delete, None);
        assert_eq!(r.gui.core.config.entries.len(), 2);

        r.idle(30);
        r.gui.core.confirm_delete = Some(1);
        r.idle(20);
        r.click_on("Delete");
        assert_eq!(r.gui.core.config.entries.len(), 1);
        assert_eq!(r.gui.core.config.entries[0].name, "a");
        assert_eq!(r.gui.core.confirm_delete, None);

        r.gui.core.confirm_delete = Some(9);
        r.idle(2);
        assert_eq!(r.gui.core.confirm_delete, None);
    }

    #[test]
    fn quit_dialog_asks_only_while_commands_run() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", ""), sleeper("b", "")]);
        // Nothing running: the quit goes straight through.
        menu::push(Action::Quit);
        r.idle(3);
        assert!(r.gui.core.quit_ok && !r.gui.core.confirm_quit);
        assert!(r.ctx.host_commands.iter().any(|c| matches!(c, HostCommand::Close)));
        r.ctx.host_commands.clear();
        r.gui.core.quit_ok = false;

        r.gui.core.act(Act::Start(0));
        r.gui.core.act(Act::Start(1));
        wait_for(&mut r, |g| running(g, 0) && running(g, 1));
        menu::push(Action::Quit);
        r.idle(20);
        assert!(r.gui.core.confirm_quit);
        assert!(r.gui.quit_text.contains("2 running commands") && r.gui.quit_text.contains("•  a"));
        r.click_on("Cancel");
        assert!(!r.gui.core.confirm_quit && !r.gui.core.quit_ok);
        assert!(r.ctx.host_commands.iter().all(|c| !matches!(c, HostCommand::Close)));

        r.idle(30);
        menu::push(Action::Quit);
        r.idle(20);
        r.click_on("Quit");
        assert!(r.gui.core.quit_ok);
        assert!(r.ctx.host_commands.iter().any(|c| matches!(c, HostCommand::Close)));
        r.stop_all();
    }

    #[test]
    fn quit_dialog_lists_at_most_six_commands() {
        let _g = lock();
        let entries: Vec<Entry> = (0..8).map(|i| sleeper(&format!("c{i}"), "")).collect();
        let mut r = Rig::new(entries);
        for i in 0..8 {
            r.gui.core.act(Act::Start(i));
        }
        wait_for(&mut r, |g| (0..8).all(|i| running(g, i)));
        menu::push(Action::Quit);
        r.idle(5);
        assert!(r.gui.quit_text.contains("8 running commands") && r.gui.quit_text.contains("…and 2 more"));
        r.stop_all();
    }

    #[test]
    fn quit_dialog_closes_when_only_vanished_commands_were_holding_it_back() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        r.gui.core.confirm_quit = true;
        r.idle(3);
        assert!(r.gui.core.quit_ok);
        assert!(r.ctx.host_commands.iter().any(|c| matches!(c, HostCommand::Close)));
    }

    #[test]
    fn closing_the_window_is_refused_while_a_command_runs() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        assert!(r.gui.close_requested(&mut r.ctx));
        r.gui.core.act(Act::Start(0));
        wait_for(&mut r, |g| running(g, 0));
        assert!(!r.gui.close_requested(&mut r.ctx));
        assert!(r.gui.core.confirm_quit);
        r.stop_all();
    }

    #[test]
    fn editor_saves_a_new_command_and_ignores_save_without_one() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "web")]);
        menu::push(Action::NewCommand);
        r.idle(20);
        r.click_on("Save");
        assert!(r.gui.core.editing.is_some(), "an empty command cannot be saved");
        {
            let ed = r.gui.core.editing.as_mut().unwrap();
            ed.entry.command = "echo hi".into();
            ed.entry.group = "web".into();
        }
        r.idle(5);
        r.click_on("Save");
        assert!(r.gui.core.editing.is_none());
        assert_eq!(r.gui.core.config.entries.len(), 2);
        assert_eq!(r.gui.core.config.entries[1].command, "echo hi");
        assert_eq!(r.gui.core.selected, Some(1));
    }

    #[test]
    fn editor_cancel_and_escape_discard_and_a_second_new_keeps_the_draft() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "web")]);
        menu::push(Action::NewCommand);
        r.idle(20);
        r.gui.core.editing.as_mut().unwrap().entry.name = "draft".into();
        menu::push(Action::NewCommand);
        r.idle(5);
        assert_eq!(r.gui.core.editing.as_ref().unwrap().entry.name, "draft");
        r.click_on("Cancel");
        assert!(r.gui.core.editing.is_none());
        assert_eq!(r.gui.core.config.entries.len(), 1);

        r.idle(30);
        menu::push(Action::NewCommand);
        r.idle(20);
        r.key(Key::Escape);
        r.idle(20);
        assert!(r.gui.core.editing.is_none());
    }

    #[test]
    fn editor_picks_an_existing_group() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "web"), sleeper("b", "db")]);
        menu::push(Action::NewCommand);
        r.idle(20);
        assert_eq!(r.gui.core.editing.as_ref().unwrap().entry.group, "");
        r.open("Existing", 0);
        r.click_on("group db");
        assert_eq!(r.gui.core.editing.as_ref().unwrap().entry.group, "db");
    }

    #[test]
    fn editor_without_groups_has_no_picker() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        menu::push(Action::NewCommand);
        r.idle(20);
        assert!(!r.has("Existing"));
    }

    #[test]
    fn in_window_view_menu_marks_the_theme_and_switches_it() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        r.gui.show_menu = true;
        r.idle(5);
        r.open("menu View", 0);
        r.click_on("Theme: Light");
        assert_eq!(r.gui.core.config.theme, 1);
        r.idle(30);
        r.open("menu View", 0);
        assert!(r.has("Theme: Dark"));
        r.click_on("Theme: Dark");
        assert_eq!(r.gui.core.config.theme, 2);
    }

    #[test]
    fn buttons_describe_themselves_to_screen_readers_and_take_keyboard_focus() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "web")]);
        r.ctx.set_accessibility(true);
        r.idle(3);
        let nodes = r.ctx.access_nodes();
        assert!(!nodes.is_empty());
        // Tab moves focus onto a button and Enter presses it.
        r.key(Key::Tab);
        r.key(Key::Enter);
        r.idle(3);
    }

    #[test]
    fn keyboard_cannot_press_widgets_behind_a_dialog() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", ""), sleeper("b", "")]);
        r.gui.core.act(Act::Start(0));
        wait_for(&mut r, |g| running(g, 0));
        menu::push(Action::Quit);
        r.idle(20);
        assert!(r.gui.core.confirm_quit);
        for _ in 0..3 {
            r.key(Key::Tab);
        }
        r.key(Key::Enter);
        r.key(Key::Space);
        // Nothing behind the dialog ran: still one running command, no editor, no delete question.
        assert!(running(&r.gui, 0) && !r.gui.core.procs[1].is_active());
        assert!(r.gui.core.editing.is_none() && r.gui.core.confirm_delete.is_none());
        r.stop_all();
    }

    #[test]
    fn mouse_clicks_behind_a_dialog_do_nothing() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        r.gui.core.confirm_delete = Some(0);
        r.idle(20);
        // The dialog is up; the row's Start button lies behind its dim layer.
        let start = r.rects("Start");
        if let Some(rect) = start.first() {
            r.click(rect.center());
        }
        assert!(!r.gui.core.procs[0].is_active());
    }

    #[test]
    fn escape_closes_the_quit_question_and_keeps_a_half_typed_draft() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        r.gui.core.act(Act::Start(0));
        wait_for(&mut r, |g| running(g, 0));
        menu::push(Action::NewCommand);
        r.idle(20);
        r.gui.core.editing.as_mut().unwrap().entry.name = "draft".into();
        menu::push(Action::Quit);
        r.idle(20);
        assert!(r.gui.core.confirm_quit);
        r.key(Key::Escape);
        r.idle(10);
        assert!(!r.gui.core.confirm_quit, "Escape answers the topmost question");
        assert_eq!(r.gui.core.editing.as_ref().map(|e| e.entry.name.as_str()), Some("draft"));
        r.stop_all();
    }

    #[test]
    fn a_multi_line_command_is_shown_on_one_line() {
        assert_eq!(one_line("echo a\n   echo  b\t&& c"), "echo a echo b && c");
        assert_eq!(one_line(""), "");
        let _g = lock();
        let mut r = Rig::new(vec![ent("multi", "line one\nline two\nline three", "")]);
        assert!(r.has("row 0"));
        r.idle(2);
    }

    #[test]
    fn scrolling_up_in_a_log_that_keeps_growing_stays_put() {
        let _g = lock();
        let mut r = Rig::new(vec![ent("chatty", "while :; do echo line; sleep 0.01; done", "")]);
        r.click_on("Start");
        wait_for(&mut r, |g| g.core.procs[0].with_logs(|l| l.len()) > 150);
        r.idle(5);
        assert!(r.gui.follow);
        let over_logs = vec2(400.0, 600.0);
        r.frame(&[Event::PointerMoved(over_logs)]);
        // Lines arrive between frames, so the frame that carries the wheel also grows the log.
        std::thread::sleep(Duration::from_millis(40));
        r.frame(&[Event::Scroll(vec2(0.0, 400.0))]);
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(15));
            r.idle(1);
        }
        assert!(!r.gui.follow, "new lines must not drag the view back to the end");
        r.stop_all();
    }

    #[test]
    fn the_more_button_closes_its_own_menu_when_clicked_again() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        r.open("More", 0);
        assert!(r.has("Edit"));
        r.click_on("More");
        r.idle(40);
        assert!(!r.has("Edit"));
    }

    #[test]
    fn the_group_menu_opens_the_environment_dialog_and_saves_it() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "web"), sleeper("b", "db")]);
        r.open("More", 0);
        r.click_on("Environment…");
        r.idle(20);
        let draft = r.gui.core.env_edit.as_mut().expect("dialog opens");
        assert_eq!(draft.scope, EnvScope::Group("web".into()));
        draft.text = "REGION=eu".into();
        r.click_on("Save");
        assert!(r.gui.core.env_edit.is_none());
        assert_eq!(r.gui.core.config.group_env["web"]["REGION"], "eu");
        // Both commands of the other group are untouched; this row now shows the badge.
        r.idle(5);
        assert_eq!(r.rects("env badge").len(), 1);
    }

    #[test]
    fn the_commands_menu_edits_the_global_environment_and_cancel_discards() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", ""), sleeper("b", "")]);
        menu::push(Action::EditEnv);
        r.idle(20);
        assert_eq!(r.gui.core.env_edit.as_ref().unwrap().scope, EnvScope::All);
        r.gui.core.env_edit.as_mut().unwrap().text = "X=1".into();
        r.click_on("Save");
        assert_eq!(r.gui.core.config.env["X"], "1");
        r.idle(5);
        assert_eq!(r.rects("env badge").len(), 2, "every command inherits it");

        r.idle(30);
        menu::push(Action::EditEnv);
        r.idle(20);
        r.gui.core.env_edit.as_mut().unwrap().text = "Y=2".into();
        r.click_on("Cancel");
        assert!(r.gui.core.env_edit.is_none());
        assert!(!r.gui.core.config.env.contains_key("Y"));

        r.idle(30);
        menu::push(Action::EditEnv);
        r.idle(20);
        r.key(Key::Escape);
        r.idle(20);
        assert!(r.gui.core.env_edit.is_none());
    }

    #[test]
    fn the_environment_dialog_shows_a_mistake_and_stays_open() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        menu::push(Action::EditEnv);
        r.idle(20);
        r.gui.core.env_edit.as_mut().unwrap().text = "LD_PRELOAD=/tmp/x.so".into();
        r.click_on("Save");
        let kept = r.gui.core.env_edit.as_ref().expect("still open");
        assert!(kept.error.as_deref().unwrap().contains("LD_PRELOAD is not allowed"));
        r.idle(5);
    }

    #[test]
    fn ungrouped_and_named_environment_dialogs_have_their_own_titles() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", ""), sleeper("b", "web")]);
        r.gui.core.act(Act::GroupEnv(String::new()));
        r.idle(20);
        assert_eq!(r.gui.core.env_edit.as_ref().unwrap().scope, EnvScope::Group(String::new()));
        r.click_on("Cancel");
        r.idle(30);
        r.gui.core.act(Act::GroupEnv("web".into()));
        r.idle(20);
        assert!(r.has("Save"));
    }

    #[test]
    fn the_command_editor_saves_its_environment_and_reports_a_mistake() {
        let _g = lock();
        let mut r = Rig::new(vec![]);
        menu::push(Action::NewCommand);
        r.idle(20);
        {
            let ed = r.gui.core.editing.as_mut().unwrap();
            ed.entry.command = "env".into();
            ed.env_text = "NOT A LINE".into();
        }
        r.idle(3);
        r.click_on("Save");
        let ed = r.gui.core.editing.as_ref().expect("the editor stays open");
        assert!(ed.error.as_deref().unwrap().contains("expected KEY=value"));
        r.idle(5);

        r.gui.core.editing.as_mut().unwrap().env_text = "A=1".into();
        r.click_on("Save");
        assert!(r.gui.core.editing.is_none());
        assert_eq!(r.gui.core.config.entries[0].env["A"], "1");
        r.idle(5);
        assert_eq!(r.rects("env badge").len(), 1);
    }

    #[test]
    fn a_dialog_for_environment_blocks_the_window_behind_it() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        r.gui.core.act(Act::GroupEnv(String::new()));
        r.idle(20);
        assert!(r.gui.modal_open());
    }

    /// Turns the (sandboxed) login entry off when created and when dropped, even on a panic.
    struct LoginGuard;

    impl LoginGuard {
        fn new() -> Self {
            let _ = crate::login::disable();
            LoginGuard
        }
    }

    impl Drop for LoginGuard {
        fn drop(&mut self) {
            let _ = crate::login::disable();
        }
    }

    fn settings(r: &mut Rig) {
        menu::push(Action::Settings);
        r.idle(25);
        assert!(r.gui.core.show_settings);
    }

    /// The dialog scrolls; bring its lower controls into view.
    fn scroll_settings_down(r: &mut Rig) {
        r.frame(&[Event::PointerMoved(vec2(490.0, 300.0))]);
        r.frame(&[Event::Scroll(vec2(0.0, -3000.0))]);
        r.idle(40);
    }

    #[test]
    fn a_dialog_fades_out_and_is_gone_afterwards_and_opens_again() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        r.click_on("Settings");
        r.idle(25);
        assert!(r.has("Done"), "drawn while open");
        r.click_on("Done");
        assert!(!r.gui.core.show_settings && !r.gui.modal_open());
        r.idle(2);
        assert!(r.has("Done"), "still on screen, fading, a moment after the click");
        r.idle(60);
        assert!(!r.has("Done"), "nothing of it is left once the fade is over");

        r.click_on("Settings");
        r.idle(25);
        assert!(r.has("Done"), "and it opens again");
        r.key(Key::Escape);
        r.idle(60);
        assert!(!r.gui.core.show_settings && !r.has("Done"));
    }

    #[test]
    fn the_gear_button_and_the_menu_open_settings_and_done_closes_them() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        r.click_on("Settings");
        r.idle(25);
        assert!(r.gui.core.show_settings && r.gui.modal_open());
        r.click_on("Done");
        assert!(!r.gui.core.show_settings);

        r.idle(30);
        settings(&mut r);
        r.key(Key::Escape);
        r.idle(20);
        assert!(!r.gui.core.show_settings);
    }

    #[test]
    fn picking_a_theme_and_an_accent_changes_the_look_and_is_saved_after_release() {
        let _g = lock();
        let dir = crate::testutil::temp_dir("settings-save");
        let store = dir.join("c.json");
        let mut r = Rig::new(vec![sleeper("a", "")]);
        r.gui.core.config = r.gui.core.config.with_store(store.clone());
        settings(&mut r);
        assert_eq!(r.gui.core.config.appearance.theme, "aurora");

        r.click_on("theme ocean");
        assert_eq!(r.gui.core.config.appearance.theme, "ocean");
        assert!(!r.gui.appearance_dirty, "written once the button went up");
        assert_eq!(crate::model::Config::load_from([store.clone()]).appearance.theme, "ocean");

        r.click_on("accent 3");
        assert_eq!(r.gui.core.config.appearance.accent, Some(crate::look::ACCENTS[2]));
        r.click_on("accent 0");
        assert_eq!(r.gui.core.config.appearance.accent, None);
        // Clicking the theme that is already chosen changes nothing.
        r.click_on("theme ocean");
        assert_eq!(r.gui.core.config.appearance.theme, "ocean");

        r.click_on("theme custom");
        assert_eq!(r.gui.core.config.appearance.theme, "custom");
        r.idle(10);
    }

    #[test]
    fn the_switches_and_sliders_change_the_appearance() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        settings(&mut r);
        assert!(r.gui.core.config.appearance.glow && !r.gui.core.config.appearance.reduce_transparency);
        scroll_settings_down(&mut r);
        r.click_on("Reduce transparency");
        assert!(r.gui.core.config.appearance.reduce_transparency);
        r.click_on("Background glow");
        assert!(!r.gui.core.config.appearance.glow);

        // A click at the right end of a slider takes its maximum.
        let slider = r.rects("Text size")[0];
        let before = r.gui.core.config.appearance.text;
        r.click(vec2(slider.max.x - 2.0, slider.center().y));
        assert!(r.gui.core.config.appearance.text > before, "{}", r.gui.core.config.appearance.text);
        let solid = r.rects("Card solidity")[0];
        r.click(vec2(solid.max.x - 2.0, solid.center().y));
        assert!(r.gui.core.config.appearance.solid > 0.95);
    }

    #[test]
    fn reset_brings_back_the_default_look_but_keeps_the_mode() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        r.gui.core.config.theme = 2;
        r.gui.core.config.appearance.theme = "sunset".into();
        r.gui.core.config.appearance.text = 1.3;
        settings(&mut r);
        scroll_settings_down(&mut r);
        r.click_on("Reset");
        assert_eq!(r.gui.core.config.appearance, crate::model::Appearance::default());
        assert_eq!(r.gui.core.config.theme, 2);
    }

    #[test]
    fn the_start_at_login_switch_follows_and_changes_the_login_entry() {
        let _g = lock();
        let _login = LoginGuard::new();
        let mut r = Rig::new(vec![]);
        settings(&mut r);
        assert!(!r.gui.core.login_enabled);
        r.click_on("Start at login");
        r.idle(3);
        assert!(r.gui.core.login_enabled && crate::login::is_enabled());
        r.click_on("Start at login");
        r.idle(3);
        assert!(!r.gui.core.login_enabled && !crate::login::is_enabled());
    }

    #[test]
    fn the_command_line_switch_installs_and_removes_the_command() {
        let _g = lock();
        let _ = crate::clilink::remove();
        let mut r = Rig::new(vec![]);
        settings(&mut r);
        scroll_settings_down(&mut r);
        assert!(!r.gui.core.cli_installed);
        r.click_on("Command line tool");
        r.idle(3);
        assert!(r.gui.core.cli_installed, "the switch is on as soon as it is clicked");
        for _ in 0..400 {
            if !r.gui.core.cli_busy() {
                break;
            }
            r.idle(2);
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(r.gui.core.cli_installed && crate::clilink::is_installed());
        r.click_on("Command line tool");
        r.idle(3);
        assert!(!r.gui.core.cli_installed && !crate::clilink::is_installed());
    }

    #[test]
    fn the_claude_skill_switch_installs_and_removes_the_skill() {
        let _g = lock();
        let claude = crate::agent::claude_dir().unwrap();
        let _ = crate::agent::remove(&claude, true);
        let mut r = Rig::new(vec![]);
        settings(&mut r);
        scroll_settings_down(&mut r);
        assert!(!r.gui.core.skill_installed);
        r.click_on("Claude Code skill");
        r.idle(3);
        assert!(r.gui.core.skill_installed && crate::agent::is_installed());
        r.click_on("Claude Code skill");
        r.idle(3);
        assert!(!r.gui.core.skill_installed && !crate::agent::is_installed());
        let _ = std::fs::remove_dir_all(&claude);
    }

    #[test]
    fn larger_text_makes_the_rows_taller_and_extremes_still_draw() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "web"), sleeper("b", "")]);
        let normal = r.rects("row 0")[0].height();
        r.gui.core.config.appearance.text = 1.4;
        r.idle(3);
        let big = r.rects("row 0")[0].height();
        assert!(big > normal * 1.3, "{normal} -> {big}");
        r.gui.core.config.appearance.text = 0.85;
        r.idle(3);
        assert!(r.rects("row 0")[0].height() < normal);

        for theme in ["graphite", "sunset", "forest", "custom"] {
            for dark in [1u8, 2] {
                r.gui.core.config.theme = dark;
                r.gui.core.config.appearance = crate::model::Appearance {
                    theme: theme.into(),
                    reduce_transparency: dark == 1,
                    ..Default::default()
                };
                r.idle(2);
            }
        }
    }

    #[test]
    fn the_mode_buttons_in_settings_use_the_existing_theme_actions() {
        let _g = lock();
        let mut r = Rig::new(vec![]);
        settings(&mut r);
        menu::push(Action::ThemeLight);
        r.idle(3);
        assert_eq!(r.gui.core.config.theme, 1);
        assert!(!r.ctx.theme.dark);
    }

    #[test]
    fn cli_dialog_closes_with_its_button() {
        let _g = lock();
        let mut r = Rig::new(vec![]);
        menu::push(Action::CliHelp);
        r.idle(20);
        r.click_on("Close");
        assert!(!r.gui.core.show_cli);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_blocked_native_quit_opens_the_confirmation() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        r.gui.core.act(Act::Start(0));
        wait_for(&mut r, |g| running(g, 0));
        crate::macquit::REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
        r.idle(3);
        assert!(r.gui.core.confirm_quit);
        assert!(!crate::macquit::REQUESTED.load(std::sync::atomic::Ordering::SeqCst));
        r.stop_all();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_appearance_is_read_when_following_the_system() {
        let _g = lock();
        let mut r = Rig::new(vec![]);
        r.gui.poll_system = true;
        r.idle(3);
        assert_eq!(r.gui.sys_dark, crate::macmenu::system_dark());
    }

    #[test]
    fn rename_dialog_renames_or_cancels() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "web"), sleeper("b", "db")]);
        r.gui.core.renaming = Some(("web".into(), "site".into()));
        r.idle(20);
        r.click_on("Rename");
        assert_eq!(r.gui.core.config.entries[0].group, "site");
        assert!(r.gui.core.renaming.is_none());

        r.idle(30);
        r.gui.core.renaming = Some(("db".into(), "x".into()));
        r.idle(20);
        r.click_on("Cancel");
        assert_eq!(r.gui.core.config.entries[1].group, "db");
        assert!(r.gui.core.renaming.is_none());

        r.idle(30);
        r.gui.core.renaming = Some(("db".into(), "x".into()));
        r.idle(20);
        r.key(Key::Escape);
        r.idle(20);
        assert!(r.gui.core.renaming.is_none());
    }

    #[test]
    fn notices_toast_once() {
        let _g = lock();
        let mut r = Rig::new(vec![]);
        r.gui.core.say("hello");
        r.idle(2);
        let first = r.gui.toasted;
        assert!(first.is_some());
        r.idle(5);
        assert_eq!(r.gui.toasted, first);
    }

    #[test]
    fn log_pane_shows_output_follows_the_end_and_clears() {
        let _g = lock();
        let mut r =
            Rig::new(vec![ent("a", "seq 1 400; echo oops >&2; printf '\\033[32mgreen\\033[0m\\n'; sleep 30", "")]);
        r.click_on("Start");
        wait_for(&mut r, |g| g.core.procs[0].with_logs(|l| l.len()) > 400);
        r.idle(10);
        assert!(r.has("Clear output"));
        assert!(r.gui.follow);

        // Scrolling up leaves the end; scrolling back down follows again.
        let body = r.rects("Clear output")[0];
        r.frame(&[Event::PointerMoved(vec2(body.min.x - 300.0, body.max.y + 120.0))]);
        r.frame(&[Event::Scroll(vec2(0.0, 600.0))]);
        r.idle(40);
        assert!(!r.gui.follow);
        r.frame(&[Event::Scroll(vec2(0.0, -100000.0))]);
        r.idle(60);
        assert!(r.gui.follow);

        r.click_on("Clear output");
        assert_eq!(r.gui.core.procs[0].with_logs(|l| l.len()), 0);
        r.stop_all();
    }

    #[test]
    fn log_pane_handles_a_huge_line_and_every_stream() {
        let _g = lock();
        let mut r = Rig::new(vec![ent("a", "head -c 20000 /dev/zero | tr '\\0' x; echo; echo e >&2; sleep 30", "")]);
        r.click_on("Start");
        wait_for(&mut r, |g| g.core.procs[0].with_logs(|l| l.len()) >= 3);
        r.idle(5);
        r.stop_all();
    }

    #[test]
    fn selecting_a_different_command_resumes_following() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", ""), sleeper("b", "")]);
        r.gui.follow = false;
        r.gui.core.selected = Some(1);
        r.idle(2);
        assert!(r.gui.follow);
        r.gui.core.selected = None;
        r.idle(2);
        assert_eq!(r.gui.shown, None);
    }

    #[test]
    fn in_window_menu_lists_every_menu_and_clicking_an_item_queues_it() {
        let _g = lock();
        let mut r = Rig::new(vec![sleeper("a", "")]);
        r.gui.show_menu = true;
        r.idle(5);
        // First menu title sits at the left of the bar.
        r.open("menu File", 0);
        assert!(r.has("Import Commands…") && r.has("New Command…"), "{:?}", r.names());
        // Not "Import Commands…": that opens a native file dialog.
        r.click_on("New Command…");
        assert!(r.gui.core.editing.is_some());
    }

    #[test]
    fn fit_shortens_with_an_ellipsis_only_when_needed() {
        let _g = lock();
        let mut ctx = Context::new();
        ctx.begin_frame(vec2(400.0, 300.0), 1.0, 0.0, &[]);
        region(&mut ctx, "t", rect(0.0, 0.0, 400.0, 300.0), |ui| {
            let short = fit(ui, "abc", 14.0, Weight::Regular, false, 300.0);
            assert_eq!(short.size.x, lay(ui, "abc", 14.0, Weight::Regular, false).size.x);
            let long = fit(ui, &"w".repeat(200), 14.0, Weight::Regular, false, 100.0);
            assert!(long.size.x <= 100.0, "{}", long.size.x);
            let none = fit(ui, "wwww", 14.0, Weight::Regular, false, 1.0);
            assert!(none.size.x <= 20.0);
        });
        ctx.end_frame();
    }

    #[test]
    fn every_glyph_and_both_looks_draw() {
        let _g = lock();
        let mut ctx = Context::new();
        for dark in [true, false] {
            let look = Look::new(dark, &crate::model::Appearance::default());
            ctx.begin_frame(vec2(400.0, 300.0), 1.0, 0.0, &[]);
            region(&mut ctx, "t", rect(0.0, 0.0, 400.0, 300.0), |ui| {
                for g in [Glyph::Play, Glyph::Stop, Glyph::Restart, Glyph::More, Glyph::Clear, Glyph::Plus] {
                    draw_glyph(&mut ui.painter(), vec2(20.0, 20.0), 20.0, g, look.text);
                }
                for kind in [
                    crate::core::StatusKind::Idle,
                    crate::core::StatusKind::Good,
                    crate::core::StatusKind::Busy,
                    crate::core::StatusKind::Bad,
                ] {
                    assert_ne!(look.status(kind).a, 0.0);
                }
            });
            ctx.end_frame();
        }
    }

    #[test]
    fn a_failed_start_is_shown_on_the_row() {
        let _g = lock();
        let mut r = Rig::new(vec![ent("bad", "exit 3", "")]);
        r.click_on("Start");
        wait_for(&mut r, |g| matches!(g.core.procs[0].status(), Status::Exited(Some(3))));
        r.idle(5);
        assert!(r.has("Start"));
    }

    /// Renders the window to a PNG for a look at it: `cargo test shot -- --ignored`.
    /// Not a check: prints how long a frame takes with a realistic window (GPU included).
    #[test]
    #[ignore = "timing only; needs a GPU"]
    fn perf() {
        use rust_glass::headless::Headless;
        let _g = lock();
        let n = std::env::var("PERF_ROWS").ok().and_then(|v| v.parse().ok()).unwrap_or(12usize);
        let mut gui = Gui::for_test(cfg((0..n)
            .map(|i| ent(&format!("tunnel {i}"), "yes line | head -n 4000; sleep 60", "g"))
            .collect()));
        gui.core.act(Act::Start(0));
        std::thread::sleep(Duration::from_millis(800));
        gui.core.selected = Some(0);
        let mut h = Headless::new(980, 680, 2.0).expect("gpu");
        gui.setup(&mut h.ctx);
        h.settle(&mut gui, 1.0);
        let t = std::time::Instant::now();
        let frames = 120;
        for i in 0..frames {
            h.step(&mut gui, 1.0 / 60.0, &[Event::PointerMoved(vec2(100.0 + i as f32, 200.0))]);
        }
        let ms = t.elapsed().as_secs_f64() * 1000.0 / frames as f64;
        eprintln!("PERF rows={n} {ms:.2} ms/frame");
        let time = |what: &str, n: u32, mut f: Box<dyn FnMut() + '_>| {
            let t = std::time::Instant::now();
            for _ in 0..n {
                f();
            }
            eprintln!("PERF {what}: {:.3} ms", t.elapsed().as_secs_f64() * 1000.0 / n as f64);
        };
        time("sync_control", 200, Box::new(|| gui.core.sync_control()));
        time("select", 50, Box::new(|| gui.core.act(Act::Select(1))));
        let t = std::time::Instant::now();
        gui.core.act(Act::Start(1));
        eprintln!("PERF start: {:.3} ms", t.elapsed().as_secs_f64() * 1000.0);
        let t = std::time::Instant::now();
        gui.core.act(Act::Stop(1));
        eprintln!("PERF stop: {:.3} ms", t.elapsed().as_secs_f64() * 1000.0);
    }

    #[test]
    #[ignore]
    fn shot() {
        use rust_glass::headless::Headless;
        let _g = lock();
        let dark = std::env::var("SHOT_DARK").map(|v| v != "0").unwrap_or(true);
        let mut gui = Gui::for_test(cfg(vec![
            ent("db tunnel", "ssh -N -L 5432:db.internal:5432 bastion", "staging"),
            ent("redis tunnel", "ssh -N -L 6379:cache.internal:6379 bastion", "staging"),
            ent(
                "api dev server",
                "printf '\\033[32mready\\033[0m on :8080\\n'; printf '\\033[31mwarn\\033[0m slow query\\n' >&2; sleep 60",
                "",
            ),
            ent(
                "a very long command name that has to be truncated somewhere around here",
                "echo hello && sleep 5",
                "prod",
            ),
        ]));
        gui.core.config.theme = if dark { 2 } else { 1 };
        gui.show_menu = std::env::var("SHOT_MENU").is_ok();
        gui.core.config.env = [("TZ".to_string(), "UTC".to_string())].into();
        gui.core.config.group_env.insert("staging".into(), [("DB_HOST".to_string(), "db.staging".to_string())].into());
        gui.core.config.entries[0].env = [("PGPASSWORD".to_string(), "secret".to_string())].into();
        gui.core.act(Act::Start(2));
        gui.core.act(Act::Start(0));
        std::thread::sleep(Duration::from_millis(700));
        gui.core.selected = Some(2);
        if let Ok(which) = std::env::var("SHOT_DIALOG") {
            match which.as_str() {
                "edit" => gui.core.act(Act::Edit(0)),
                "env" => gui.core.act(Act::GroupEnv("staging".into())),
                "quit" => gui.core.confirm_quit = true,
                "delete" => gui.core.confirm_delete = Some(1),
                "cli" => gui.core.show_cli = true,
                "settings" => gui.core.show_settings = true,
                _ => gui.core.show_about = true,
            }
        }
        let mut h = Headless::new(980, 680, 1.0).expect("gpu");
        gui.setup(&mut h.ctx);
        h.settle(&mut gui, 2.0);
        h.step(&mut gui, 1.0 / 60.0, &[Event::PointerMoved(vec2(0.0, 0.0))]);
        let px = h.pixels();
        let name = std::env::var("SHOT_NAME").unwrap_or_else(|_| if dark { "dark".into() } else { "light".into() });
        let file = std::fs::File::create(format!("/tmp/panidock-{name}.png")).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), 980, 680);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&px).unwrap();
        crate::runner::shutdown(&gui.core.procs);
    }
}
