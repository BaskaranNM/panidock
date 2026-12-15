use crate::ansi;
use crate::agent;
use crate::ctl;
use crate::menu::{self, Action, Item};
use egui_phosphor::regular as ic;
use crate::model::{Config, Entry};
use crate::runner::{self, Proc, Status, Stream};
use eframe::egui::{
    self, Color32, CornerRadius, FontId, Margin, RichText, Shape, Stroke, TextStyle, Vec2,
};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const LOG_FONT: f32 = 12.5;
const LOG_ROW_H: f32 = 17.0;

#[derive(Clone, Copy)]
struct Pal {
    dark: bool,
    crust: Color32,
    mantle: Color32,
    base: Color32,
    card: Color32,
    surface0: Color32,
    surface1: Color32,
    text: Color32,
    subtext: Color32,
    overlay: Color32,
    blue: Color32,
    green: Color32,
    red: Color32,
    amber: Color32,
    /// Text drawn on top of a blue/green/red filled button.
    on_accent: Color32,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

// Catppuccin Mocha
const DARK: Pal = Pal {
    dark: true,
    crust: rgb(0x11, 0x11, 0x1b),
    mantle: rgb(0x18, 0x18, 0x25),
    base: rgb(0x1e, 0x1e, 0x2e),
    card: rgb(0x18, 0x18, 0x25),
    surface0: rgb(0x31, 0x32, 0x44),
    surface1: rgb(0x45, 0x47, 0x5a),
    text: rgb(0xcd, 0xd6, 0xf4),
    subtext: rgb(0xa6, 0xad, 0xc8),
    overlay: rgb(0x6c, 0x70, 0x86),
    blue: rgb(0x89, 0xb4, 0xfa),
    green: rgb(0xa6, 0xe3, 0xa1),
    red: rgb(0xf3, 0x8b, 0xa8),
    amber: rgb(0xf9, 0xe2, 0xaf),
    on_accent: rgb(0x11, 0x11, 0x1b),
};

// Catppuccin Latte
const LIGHT: Pal = Pal {
    dark: false,
    crust: rgb(0xe6, 0xe9, 0xef),
    mantle: rgb(0xe6, 0xe9, 0xef),
    base: rgb(0xef, 0xf1, 0xf5),
    card: rgb(0xff, 0xff, 0xff),
    surface0: rgb(0xcc, 0xd0, 0xda),
    surface1: rgb(0xbc, 0xc0, 0xcc),
    text: rgb(0x4c, 0x4f, 0x69),
    subtext: rgb(0x5c, 0x5f, 0x77),
    overlay: rgb(0x7c, 0x7f, 0x93),
    blue: rgb(0x1e, 0x66, 0xf5),
    green: rgb(0x40, 0xa0, 0x2b),
    red: rgb(0xd2, 0x0f, 0x39),
    amber: rgb(0xdf, 0x8e, 0x1d),
    on_accent: rgb(0xff, 0xff, 0xff),
};

fn pal(ctx: &egui::Context) -> Pal {
    if ctx.theme() == egui::Theme::Dark { DARK } else { LIGHT }
}

fn visuals(p: &Pal) -> egui::Visuals {
    let mut v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = p.mantle;
    v.window_fill = p.base;
    v.extreme_bg_color = if p.dark { p.crust } else { p.card };
    v.faint_bg_color = p.surface0;
    v.window_corner_radius = CornerRadius::same(14);
    v.window_stroke = Stroke::new(1.0, p.surface1);
    v.selection.bg_fill = p.blue.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, p.blue);
    v.hyperlink_color = p.blue;
    let r = CornerRadius::same(8);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = r;
    }
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.hovered.fg_stroke = Stroke::new(1.5, p.text);
    v.widgets.active.fg_stroke = Stroke::new(1.5, p.text);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.surface0);
    v.widgets.inactive.weak_bg_fill = p.surface0;
    v.widgets.inactive.bg_fill = p.surface0;
    v.widgets.hovered.weak_bg_fill = p.surface1;
    v.widgets.hovered.bg_fill = p.surface1;
    v.widgets.active.weak_bg_fill = p.surface1;
    v
}

fn apply_theme(ctx: &egui::Context, pref: u8) {
    ctx.set_visuals_of(egui::Theme::Dark, visuals(&DARK));
    ctx.set_visuals_of(egui::Theme::Light, visuals(&LIGHT));
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.interact_size.y = 30.0;
        s.text_styles.insert(TextStyle::Heading, FontId::proportional(20.0));
    });
    ctx.set_theme(match pref {
        1 => egui::ThemePreference::Light,
        2 => egui::ThemePreference::Dark,
        _ => egui::ThemePreference::System,
    });
}

const TOP_BTN: Vec2 = Vec2::new(34.0, 30.0);
const ROW_BTN: Vec2 = Vec2::new(28.0, 24.0);
const HDR_BTN: Vec2 = Vec2::new(36.0, 30.0);
const DLG_BTN: Vec2 = Vec2::new(88.0, 30.0);

#[derive(Clone, Copy)]
enum Kind {
    /// Solid color, for the main action.
    Fill(Color32),
    /// Neutral background.
    Plain,
}

/// Every button goes through here so they share size, text size and shape within a row.
fn btn(ui: &mut egui::Ui, p: &Pal, text: &str, kind: Kind, size: Vec2) -> egui::Response {
    let font = if size.y < 26.0 { 12.0 } else { 13.5 };
    btn_font(ui, p, text, font, kind, size)
}

fn btn_font(ui: &mut egui::Ui, p: &Pal, text: &str, font: f32, kind: Kind, size: Vec2) -> egui::Response {
    let (fill, fg) = match kind {
        Kind::Fill(c) => (c, p.on_accent),
        Kind::Plain => (p.surface0, p.text),
    };
    // `small` drops egui's minimum interact height, so the drawn size equals the allocated one.
    let button = egui::Button::new(RichText::new(text).size(font).strong().color(fg)).fill(fill).small().min_size(size);
    ui.add_sized(size, button)
}

/// Icon-only button; the tooltip carries the meaning the label used to.
fn ibtn(ui: &mut egui::Ui, p: &Pal, icon: &str, tip: &str, kind: Kind, size: Vec2) -> egui::Response {
    btn_font(ui, p, icon, (size.y * 0.48).round(), kind, size).on_hover_text(tip)
}

struct Editing {
    entry: Entry,
    is_new: bool,
}

pub struct App {
    config: Config,
    procs: Vec<Proc>,
    selected: Option<usize>,
    editing: Option<Editing>,
    confirm_delete: Option<usize>,
    collapsed: HashSet<String>,
    renaming: Option<(String, String)>,
    notice: Option<(String, Instant)>,
    shared: Arc<ctl::Shared>,
    confirm_quit: bool,
    show_about: bool,
    show_cli: bool,
    /// Set once the user confirmed, so the follow-up close request goes through.
    quit_ok: bool,
    /// Whether the OS login entry exists (cached; checked at start and on every toggle).
    login_enabled: bool,
}

#[derive(Clone, Copy)]
enum GroupAct {
    Start,
    Stop,
    Restart,
}

impl App {
    pub fn new(ctx: &egui::Context) -> Self {
        let mut config = Config::load();
        let mut fonts = egui::FontDefinitions::default();
        egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
        ctx.set_fonts(fonts);
        apply_theme(ctx, config.theme);
        let procs: Vec<Proc> = config.entries.iter().map(|_| Proc::new()).collect();
        for (e, p) in config.entries.iter().zip(&procs) {
            if e.autostart {
                p.start(e);
            }
        }
        let selected = if config.entries.is_empty() { None } else { Some(0) };
        let shared = Arc::new(ctl::Shared::default());
        let repaint = ctx.clone();
        if let Err(e) = ctl::serve(shared.clone(), ctl::info_path(), move || repaint.request_repaint()) {
            eprintln!("panidock: control channel unavailable: {e}");
        }
        // A config that had to be set aside matters more than the skill notice.
        let notice = config
            .take_warning()
            .or_else(|| crate::agent::auto_install().map(|_| "Installed the Claude Code skill for panidock".to_string()))
            .map(|m| (m, Instant::now()));
        App {
            login_enabled: crate::login::is_enabled(),
            notice,
            shared,
            confirm_quit: false,
            show_about: false,
            show_cli: false,
            quit_ok: false,
            config,
            procs,
            selected,
            editing: None,
            confirm_delete: None,
            collapsed: HashSet::new(),
            renaming: None,
        }
    }

    /// An `App` with the same state as `new` but no disk, network or control-channel access.
    #[cfg(test)]
    pub(crate) fn for_test(config: Config) -> Self {
        let procs: Vec<Proc> = config.entries.iter().map(|_| Proc::new()).collect();
        let selected = if config.entries.is_empty() { None } else { Some(0) };
        App {
            login_enabled: false,
            notice: None,
            shared: Arc::new(ctl::Shared::default()),
            confirm_quit: false,
            show_about: false,
            show_cli: false,
            quit_ok: false,
            config,
            procs,
            selected,
            editing: None,
            confirm_delete: None,
            collapsed: HashSet::new(),
            renaming: None,
        }
    }

    fn commit_edit(&mut self) {
        let Some(Editing { mut entry, is_new }) = self.editing.take() else { return };
        entry.name = crate::model::clean_label(&entry.name);
        entry.group = crate::model::clean_label(&entry.group);
        // An entry moved into a collapsed group would otherwise vanish from the list.
        self.collapsed.remove(&entry.group);
        if entry.name.is_empty() {
            entry.name = entry.command.split_whitespace().next().unwrap_or("command").to_string();
        }
        if is_new {
            entry.id = self.config.new_id();
            self.config.entries.push(entry);
            self.procs.push(Proc::new());
            self.selected = Some(self.config.entries.len() - 1);
        } else if let Some(slot) = self.config.entries.iter_mut().find(|e| e.id == entry.id) {
            *slot = entry;
        }
        self.config.save();
        self.publish_entries();
    }

    /// Mirror entries to the control channel and surface what agents did.
    fn sync_control(&mut self) {
        self.publish_entries();
        let notices: Vec<String> = std::mem::take(&mut *self.shared.notices.lock().unwrap_or_else(|e| e.into_inner()));
        if let Some(last) = notices.into_iter().last() {
            self.say(last);
        }
    }

    /// Make the control channel see the current entries right away; a CLI `start` between an
    /// edit and the next frame must not run the old command or a deleted entry.
    fn publish_entries(&self) {
        *self.shared.entries.lock().unwrap_or_else(|e| e.into_inner()) =
            self.config.entries.iter().cloned().zip(self.procs.iter().cloned()).collect();
    }

    fn say(&mut self, msg: impl Into<String>) {
        self.notice = Some((msg.into(), Instant::now()));
    }

    fn group_indices(&self, group: &str) -> Vec<usize> {
        (0..self.config.entries.len()).filter(|&i| self.config.entries[i].group.trim() == group).collect()
    }

    fn group_apply(&mut self, group: &str, act: GroupAct) {
        for i in self.group_indices(group) {
            let e = &self.config.entries[i];
            match act {
                GroupAct::Start => self.procs[i].start(e),
                GroupAct::Stop => self.procs[i].stop(),
                GroupAct::Restart => self.procs[i].restart(e),
            }
        }
    }

    fn rename_group(&mut self, old: &str, new: &str) {
        let new = crate::model::clean_label(new);
        for e in self.config.entries.iter_mut().filter(|e| e.group.trim() == old) {
            e.group = new.clone();
        }
        if self.collapsed.remove(old) {
            self.collapsed.insert(new);
        }
        self.config.save();
        self.publish_entries();
    }

    /// Default file name offered by the export dialog.
    fn export_file_name(group: Option<&str>) -> String {
        match group {
            Some(g) if !g.is_empty() => {
                // A group name is free text; keep the suggested file name portable.
                let safe: String = g
                    .chars()
                    .map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ') { c } else { '-' })
                    .collect();
                format!("panidock-{}.json", safe.trim())
            }
            _ => "panidock-commands.json".to_string(),
        }
    }

    /// Ask where to save, then export every command, or only one group (`Some("")` is the
    /// ungrouped bucket).
    fn export(&mut self, group: Option<&str>) {
        let Some(path) = rfd::FileDialog::new()
            .set_file_name(Self::export_file_name(group))
            .add_filter("JSON", &["json"])
            .save_file()
        else {
            return;
        };
        self.export_to(&path, group);
    }

    fn export_to(&mut self, path: &Path, group: Option<&str>) {
        let entries: Vec<&Entry> = self
            .config
            .entries
            .iter()
            .filter(|e| group.is_none_or(|g| e.group.trim() == g))
            .collect();
        let count = entries.len();
        let json = crate::model::export_json(entries);
        match std::fs::write(path, json) {
            Ok(()) => self.say(format!("Exported {count} to {}", path.display())),
            Err(e) => self.say(format!("Export failed: {e}")),
        }
    }

    /// Ask which file to load, then import it.
    fn import(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file() else { return };
        self.import_from(&path);
    }

    fn import_from(&mut self, path: &Path) {
        let parsed = std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|t| crate::model::import_json_counted(&t));
        let (incoming, cleared) = match parsed {
            Ok(v) => v,
            Err(e) => return self.say(format!("Import failed: {e}")),
        };
        let (mut added, mut skipped) = (0, 0);
        for mut e in incoming {
            let dup = self.config.entries.iter().any(|x| {
                x.name == e.name && x.command == e.command && x.cwd == e.cwd && x.group.trim() == e.group
            });
            if dup {
                skipped += 1;
                continue;
            }
            e.id = self.config.new_id();
            self.config.entries.push(e);
            self.procs.push(Proc::new());
            added += 1;
        }
        if self.selected.is_none() && !self.config.entries.is_empty() {
            self.selected = Some(0);
        }
        self.config.save();
        self.publish_entries();
        let mut msg = format!("Imported {added}, skipped {skipped} duplicate{}", if skipped == 1 { "" } else { "s" });
        if cleared > 0 {
            // Imported commands never start by themselves; say so, so it is not a surprise.
            msg.push_str(&format!("; start-on-open and auto-restart are off for {cleared}"));
        }
        self.say(msg);
    }

    fn delete(&mut self, idx: usize) {
        self.procs[idx].stop();
        self.config.entries.remove(idx);
        self.procs.remove(idx);
        self.selected = match self.selected {
            _ if self.config.entries.is_empty() => None,
            Some(s) if s >= idx => Some(s.saturating_sub(1).min(self.config.entries.len() - 1)),
            other => other,
        };
        self.config.save();
        self.publish_entries();
    }
}

fn status_view(p: &Pal, status: &Status) -> (Color32, String) {
    match status {
        Status::Stopped => (p.overlay, "Stopped".into()),
        Status::Running { pid, since } => {
            (p.green, format!("Running · pid {pid} · {}", fmt_duration(since.elapsed())))
        }
        Status::Stopping => (p.amber, "Stopping".into()),
        Status::Restarting => (p.amber, "Restarting".into()),
        Status::Exited(Some(0)) => (p.overlay, "Exited · code 0".into()),
        Status::Exited(Some(c)) => (p.red, format!("Exited · code {c}")),
        Status::Exited(None) => (p.red, "Exited · signal".into()),
        Status::Failed(e) => {
            let short: String = e.chars().take(48).collect();
            (p.red, format!("Failed · {short}"))
        }
    }
}

fn fmt_duration(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m {}s", s / 60, s % 60),
        _ => format!("{}h {}m", s / 3600, (s % 3600) / 60),
    }
}

/// A row in a ⋯ popup: icon, label, returns true when clicked.
fn menu_item(ui: &mut egui::Ui, icon: &str, label: &str, color: Color32) -> bool {
    ui.button(RichText::new(format!("{icon}  {label}")).color(color)).clicked()
}

fn pill(ui: &mut egui::Ui, text: impl Into<String>, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.16))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text.into()).color(color).size(12.0).strong());
        });
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.draw(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        ctl::cleanup();
        // Everything that exists, including commands whose row was deleted while they stopped.
        runner::shutdown_all();
    }
}

impl App {
    /// One frame. Separate from `update` so tests can run it on a headless egui context.
    pub(crate) fn draw(&mut self, ctx: &egui::Context) {
        // Status, uptime and logs change on background threads, so poll.
        ctx.request_repaint_after(Duration::from_millis(250));
        let p = pal(ctx);
        self.sync_control();
        for action in menu::drain() {
            self.dispatch(ctx, action);
        }
        #[cfg(target_os = "macos")]
        {
            crate::macmenu::sync_theme(self.config.theme);
            crate::macmenu::sync_login(self.login_enabled);
        }

        // The macOS menu, Cmd+Q and the Dock quit without a window close; macquit blocks those.
        #[cfg(target_os = "macos")]
        if crate::macquit::REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.confirm_quit = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        // Closing the window stops every command, so ask first when any is running.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quit_ok && self.procs.iter().any(Proc::is_active) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_quit = true;
        }

        if !cfg!(target_os = "macos") {
            egui::TopBottomPanel::top("menubar")
                .frame(egui::Frame::new().fill(p.mantle).inner_margin(Margin::symmetric(10, 2)))
                .show(ctx, |ui| self.menu_bar(ui));
        }

        egui::TopBottomPanel::top("top")
            .frame(egui::Frame::new().fill(p.mantle).inner_margin(Margin::symmetric(16, 12)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Panidock").heading().color(p.blue).strong());
                    let running = self.procs.iter().filter(|pr| matches!(pr.status(), Status::Running { .. })).count();
                    pill(ui, format!("{running}/{} running", self.procs.len()), if running > 0 { p.green } else { p.overlay });

                    end_row(ui, TOP_BTN.y, |ui| {
                        if btn_font(ui, &p, &format!("{}  Add", ic::PLUS), 14.0, Kind::Fill(p.blue), Vec2::new(84.0, TOP_BTN.y))
                            .on_hover_text("Add a command")
                            .clicked()
                        {
                            menu::push(Action::NewCommand);
                        }
                        // One toggle like the rows and groups: Stop once everything runs, else Start the rest.
                        let all_active = !self.procs.is_empty() && self.procs.iter().all(Proc::is_active);
                        if all_active {
                            if ibtn(ui, &p, ic::STOP, "Stop all commands", Kind::Fill(p.red), TOP_BTN).clicked() {
                                menu::push(Action::StopAll);
                            }
                        } else if ibtn(ui, &p, ic::PLAY, "Start all commands", Kind::Fill(p.green), TOP_BTN).clicked() {
                            menu::push(Action::StartAll);
                        }
                    });
                });
            });

        egui::TopBottomPanel::bottom("logs")
            .resizable(true)
            .default_height(260.0)
            .min_height(120.0)
            .frame(egui::Frame::new().fill(p.crust).inner_margin(Margin::symmetric(16, 10)))
            .show(ctx, |ui| self.log_view(ui, &p));

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.base).inner_margin(Margin::same(16)))
            .show(ctx, |ui| self.command_list(ui, &p));

        self.edit_window(ctx, &p);
        self.delete_window(ctx, &p);
        self.rename_window(ctx, &p);
        self.quit_window(ctx, &p);
        self.about_window(ctx, &p);
        self.cli_window(ctx, &p);
    }

    fn log_view(&mut self, ui: &mut egui::Ui, p: &Pal) {
        if self.notice.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(8)) {
            self.notice = None;
        }
        if let Some((msg, _)) = &self.notice {
            pill(ui, msg.clone(), p.blue);
        }
        let Some(idx) = self.selected.filter(|&i| i < self.procs.len()) else {
            ui.label(RichText::new("Select a command to see its output.").color(p.overlay));
            return;
        };
        let proc = self.procs[idx].clone();
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(RichText::new(format!("Output  ·  {}", self.config.entries[idx].name)).strong().color(p.text)).truncate());
            if proc.is_active() {
                pill(ui, "live", p.green);
            }
            pill(ui, "stdout", p.green);
            pill(ui, "stderr", p.red);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ibtn(ui, p, ic::ERASER, "Clear output", Kind::Plain, HDR_BTN).clicked() {
                    proc.clear_logs();
                }
            });
        });

        let font = FontId::monospace(LOG_FONT);
        let total = proc.with_logs(|l| l.len());
        egui::ScrollArea::both()
            .auto_shrink([false; 2])
            .stick_to_bottom(true)
            .show_rows(ui, LOG_ROW_H, total, |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let width = ui.clip_rect().width();
                // Copy the visible rows out so the output threads are not blocked during layout.
                let rows: Vec<(Stream, String)> = proc.with_logs(|logs| {
                    logs.iter().skip(range.start).take(range.len()).map(|l| (l.stream, l.text.clone())).collect()
                });
                {
                    for (stream, text) in &rows {
                        let (tag, tag_color, text_color) = match stream {
                            Stream::Out => ("OUT", p.green.gamma_multiply(0.6), p.green),
                            Stream::Err => ("ERR", p.red, p.red),
                            Stream::Sys => ("SYS", p.overlay, p.subtext),
                        };
                        let bg = ui.painter().add(Shape::Noop);
                        let row = ui.horizontal(|ui| {
                            ui.set_height(LOG_ROW_H);
                            ui.spacing_mut().item_spacing.x = 10.0;
                            ui.label(RichText::new(tag).font(FontId::monospace(10.5)).color(tag_color));
                            let job = ansi::layout(text, font.clone(), text_color, p.dark);
                            ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Extend));
                        });
                        if *stream == Stream::Err {
                            let rect = egui::Rect::from_min_size(row.response.rect.min, Vec2::new(width, LOG_ROW_H));
                            ui.painter().set(bg, Shape::rect_filled(rect, 0.0, p.red.gamma_multiply(0.09)));
                        }
                    }
                }
            });
    }

    fn command_list(&mut self, ui: &mut egui::Ui, p: &Pal) {
        if self.config.entries.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(80.0);
                ui.label(RichText::new("No commands yet").size(18.0).strong().color(p.text));
                ui.label(RichText::new("Add one to run an SSH tunnel, dev server, or any long-running process,").color(p.overlay));
                ui.label(RichText::new("or use File > Import to load a shared set.").color(p.overlay));
            });
            return;
        }

        let mut start = None;
        let mut stop = None;
        let mut restart = None;
        let mut edit = None;
        let mut select = None;
        let mut delete = None;
        let mut group_act: Option<(GroupAct, String)> = None;
        let mut toggle: Option<String> = None;
        let mut rename: Option<String> = None;
        let mut add_to: Option<String> = None;
        let mut export_group: Option<String> = None;

        let groups = self.config.group_names();
        let show_headers = groups.len() > 1 || groups.first().is_some_and(|g| !g.is_empty());

        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            for g in &groups {
                let idxs = self.group_indices(g);
                let collapsed = show_headers && self.collapsed.contains(g);

                if show_headers {
                    let running = idxs.iter().filter(|&&i| matches!(self.procs[i].status(), Status::Running { .. })).count();
                    let all_active = !idxs.is_empty() && idxs.iter().all(|&i| self.procs[i].is_active());
                    ui.horizontal(|ui| {
                        end_row(ui, 30.0, |ui| {
                            let more = ibtn(ui, p, ic::DOTS_THREE, "More", Kind::Plain, HDR_BTN);
                            egui::Popup::menu(&more).show(|ui| {
                                ui.set_min_width(180.0);
                                if menu_item(ui, ic::ARROW_CLOCKWISE, "Restart all", p.text) {
                                    group_act = Some((GroupAct::Restart, g.clone()));
                                }
                                if menu_item(ui, ic::PLUS, "Add command here", p.text) {
                                    add_to = Some(g.clone());
                                }
                                if !g.is_empty() && menu_item(ui, ic::PENCIL_SIMPLE, "Rename group", p.text) {
                                    rename = Some(g.clone());
                                }
                                if menu_item(ui, ic::UPLOAD_SIMPLE, "Export group…", p.text) {
                                    export_group = Some(g.clone());
                                }
                            });
                            // One toggle like the rows: Stop once everything runs, otherwise Start the rest.
                            if all_active {
                                if ibtn(ui, p, ic::STOP, "Stop all in this group", Kind::Fill(p.red), HDR_BTN).clicked() {
                                    group_act = Some((GroupAct::Stop, g.clone()));
                                }
                            } else if ibtn(ui, p, ic::PLAY, "Start all in this group", Kind::Fill(p.green), HDR_BTN).clicked() {
                                group_act = Some((GroupAct::Start, g.clone()));
                            }
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                let (rect, resp) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::click());
                                egui::collapsing_header::paint_default_icon(ui, if collapsed { 0.0 } else { 1.0 }, &resp.clone().with_new_rect(rect));
                                let title = if g.is_empty() { "Ungrouped" } else { g.as_str() };
                                let name = ui.add(egui::Label::new(RichText::new(title).strong().size(14.0).color(p.subtext)).truncate().sense(egui::Sense::click()));
                                ui.label(RichText::new(format!("{running}/{} running", idxs.len())).size(12.0).color(p.overlay));
                                if resp.clicked() || name.clicked() {
                                    toggle = Some(g.clone());
                                }
                            });
                        });
                    });
                }
                if collapsed {
                    ui.add_space(4.0);
                    continue;
                }

                for &i in &idxs {
                    let e = &self.config.entries[i];
                    let proc = &self.procs[i];
                    let (color, label) = status_view(p, &proc.status());
                    let active = proc.is_active();
                    let is_selected = self.selected == Some(i);

                    let mut more_clicked = false;
                    let row = egui::Frame::new()
                        .fill(if is_selected { p.surface0.gamma_multiply(if p.dark { 0.7 } else { 0.35 }) } else { p.card })
                        .stroke(Stroke::new(1.0, if is_selected { p.blue } else { p.surface0 }))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin { left: 20, right: 14, top: 12, bottom: 12 })
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                // Buttons claim the right edge first; name and status fit in what is left.
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let more = ibtn(ui, p, ic::DOTS_THREE, "More", Kind::Plain, ROW_BTN);
                                    more_clicked |= more.clicked();
                                    egui::Popup::menu(&more).show(|ui| {
                                        ui.set_min_width(150.0);
                                        if menu_item(ui, ic::ARROW_CLOCKWISE, "Restart", p.text) {
                                            restart = Some(i);
                                        }
                                        if menu_item(ui, ic::PENCIL_SIMPLE, "Edit", p.text) {
                                            edit = Some(i);
                                        }
                                        if menu_item(ui, ic::TRASH, "Delete", p.red) {
                                            delete = Some(i);
                                        }
                                    });
                                    // Only what makes sense right now: Start when stopped, Restart and Stop when running.
                                    if active {
                                        if ibtn(ui, p, ic::STOP, "Stop", Kind::Fill(p.red), ROW_BTN).clicked() {
                                            stop = Some(i);
                                        }
                                        if ibtn(ui, p, ic::ARROW_CLOCKWISE, "Restart", Kind::Plain, ROW_BTN).clicked() {
                                            restart = Some(i);
                                        }
                                    } else if ibtn(ui, p, ic::PLAY, "Start", Kind::Fill(p.green), ROW_BTN).clicked() {
                                        start = Some(i);
                                    }
                                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                        let room = ui.available_width();
                                        ui.scope(|ui| {
                                            ui.set_max_width((room - 150.0).max(80.0));
                                            ui.add(egui::Label::new(RichText::new(&e.name).strong().size(16.0).color(p.text)).truncate());
                                        });
                                        pill(ui, label, color);
                                    });
                                });
                            });
                            ui.add(egui::Label::new(RichText::new(&e.command).monospace().size(12.0).color(p.overlay)).truncate())
                                .on_hover_text(&e.command);
                        });

                    let rect = row.response.rect;
                    let bar = egui::Rect::from_min_max(
                        rect.min + Vec2::new(7.0, 12.0),
                        egui::pos2(rect.min.x + 11.0, rect.max.y - 12.0),
                    );
                    ui.painter().rect_filled(bar, CornerRadius::same(2), color);

                    // A click on one of the row's own buttons acts on the row; only a click on the
                    // card itself selects it.
                    let on_button = more_clicked || start == Some(i) || stop == Some(i) || restart == Some(i);
                    if !on_button && ui.input(|inp| inp.pointer.primary_clicked()) && ui.rect_contains_pointer(rect) {
                        select = Some(i);
                    }
                    ui.add_space(2.0);
                }
                ui.add_space(10.0);
            }
        });

        if let Some(i) = select {
            self.selected = Some(i);
        }
        if let Some(i) = start {
            self.selected = Some(i);
            self.procs[i].start(&self.config.entries[i]);
        }
        if let Some(i) = stop {
            self.procs[i].stop();
        }
        if let Some(i) = restart {
            self.selected = Some(i);
            self.procs[i].restart(&self.config.entries[i]);
        }
        if let Some(i) = edit {
            self.editing = Some(Editing { entry: self.config.entries[i].clone(), is_new: false });
        }
        if let Some(i) = delete {
            self.confirm_delete = Some(i);
        }
        if let Some((act, g)) = group_act {
            self.group_apply(&g, act);
        }
        if let Some(g) = toggle && !self.collapsed.remove(&g) {
            self.collapsed.insert(g);
        }
        if let Some(g) = rename {
            self.renaming = Some((g.clone(), g));
        }
        if let Some(g) = add_to {
            self.editing = Some(Editing { entry: Entry { group: g, ..Default::default() }, is_new: true });
        }
        if let Some(g) = export_group {
            self.export(Some(&g));
        }
    }

    fn edit_window(&mut self, ctx: &egui::Context, p: &Pal) {
        let groups: Vec<String> = self.config.group_names().into_iter().filter(|g| !g.is_empty()).collect();
        let Some(ed) = self.editing.as_mut() else { return };
        let (mut save, mut cancel) = (false, false);
        let title = if ed.is_new { "Add command" } else { "Edit command" };
        dialog(p, title).show(ctx, |ui| {
            ui.set_width(FORM_W + 110.0);
            dialog_title(ui, p, title, "Runs through your login shell. Output appears when you select it.");
            egui::Grid::new("edit").num_columns(2).spacing([16.0, 12.0]).show(ui, |ui| {
                ui.label(RichText::new("Name").color(p.subtext));
                ui.add(field(&mut ed.entry.name, "db tunnel", FORM_W));
                ui.end_row();

                ui.label(RichText::new("Command").color(p.subtext));
                ui.add(
                    egui::TextEdit::multiline(&mut ed.entry.command)
                        .hint_text("ssh -N -L 5432:db.internal:5432 bastion")
                        .font(egui::TextStyle::Monospace)
                        .margin(Margin::symmetric(10, 8))
                        .desired_rows(3)
                        .desired_width(FORM_W),
                );
                ui.end_row();

                ui.label(RichText::new("Group").color(p.subtext));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let combo_w = if groups.is_empty() { 0.0 } else { 118.0 };
                    ui.add(field(&mut ed.entry.group, "optional, e.g. staging", FORM_W - combo_w - 8.0 * (!groups.is_empty()) as u8 as f32));
                    if !groups.is_empty() {
                        egui::ComboBox::from_id_salt("pick_group").width(combo_w - 28.0).selected_text("Existing").show_ui(ui, |ui| {
                            for g in &groups {
                                if ui.selectable_label(ed.entry.group == *g, g).clicked() {
                                    ed.entry.group = g.clone();
                                }
                            }
                        });
                    }
                });
                ui.end_row();

                ui.label(RichText::new("Working dir").color(p.subtext));
                ui.add(field(&mut ed.entry.cwd, "optional, ~ allowed", FORM_W));
                ui.end_row();
            });
            ui.add_space(4.0);
            ui.checkbox(&mut ed.entry.autostart, "Start automatically when Panidock opens");
            ui.checkbox(&mut ed.entry.auto_restart, "Restart automatically if it exits unexpectedly");
            ui.add_space(10.0);
            end_row(ui, DLG_BTN.y, |ui| {
                let ok = !ed.entry.command.trim().is_empty();
                if ui.add_enabled_ui(ok, |ui| btn(ui, p, "Save", Kind::Fill(p.blue), DLG_BTN)).inner.clicked() {
                    save = true;
                }
                if btn(ui, p, "Cancel", Kind::Plain, DLG_BTN).clicked() {
                    cancel = true;
                }
            });
        });
        if save {
            self.commit_edit();
        } else if cancel {
            self.editing = None;
        }
    }

    fn delete_window(&mut self, ctx: &egui::Context, p: &Pal) {
        let Some(idx) = self.confirm_delete else { return };
        let Some(entry) = self.config.entries.get(idx) else {
            self.confirm_delete = None;
            return;
        };
        let name = entry.name.clone();
        let mut done = false;
        dialog(p, "Delete command").show(ctx, |ui| {
            ui.set_width(380.0);
            dialog_title(ui, p, "Delete command", &format!("Stop and delete “{name}”? This can't be undone."));
            ui.add_space(6.0);
            end_row(ui, DLG_BTN.y, |ui| {
                if btn(ui, p, "Delete", Kind::Fill(p.red), DLG_BTN).clicked() {
                    self.delete(idx);
                    done = true;
                }
                if btn(ui, p, "Cancel", Kind::Plain, DLG_BTN).clicked() {
                    done = true;
                }
            });
        });
        if done {
            self.confirm_delete = None;
        }
    }

    pub(crate) fn dispatch(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            // One editor at a time: a second "new" must not throw away what is being typed.
            Action::NewCommand if self.editing.is_none() => {
                self.editing = Some(Editing { entry: Entry::default(), is_new: true })
            }
            Action::NewCommand => {}
            Action::ToggleLogin => {
                let (enabled, msg) = crate::login::toggle();
                self.login_enabled = enabled;
                self.say(msg);
            }
            Action::Import => self.import(),
            Action::ExportAll => self.export(None),
            Action::StartAll => self.all_apply(GroupAct::Start),
            Action::StopAll => self.all_apply(GroupAct::Stop),
            Action::RestartAll => self.all_apply(GroupAct::Restart),
            Action::ThemeSystem | Action::ThemeLight | Action::ThemeDark => {
                self.config.theme = action.theme().unwrap_or(0);
                apply_theme(ctx, self.config.theme);
                self.config.save();
            }
            Action::InstallSkill | Action::RemoveSkill => {
                let msg = match agent::claude_dir() {
                    Some(dir) => agent::setup_message(&dir, action == Action::RemoveSkill),
                    None => "Cannot find your home folder".to_string(),
                };
                self.say(msg);
            }
            Action::CliHelp => self.show_cli = true,
            Action::About => self.show_about = true,
            Action::Quit => self.request_quit(ctx),
        }
    }

    fn all_apply(&mut self, act: GroupAct) {
        for (e, pr) in self.config.entries.iter().zip(&self.procs) {
            match act {
                GroupAct::Start => pr.start(e),
                GroupAct::Stop => pr.stop(),
                GroupAct::Restart => pr.restart(e),
            }
        }
    }

    /// Quit now, or ask first when commands are still running.
    fn request_quit(&mut self, ctx: &egui::Context) {
        if !self.quit_ok && self.procs.iter().any(Proc::is_active) {
            self.confirm_quit = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        } else {
            self.quit_ok = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// In-window menu bar for platforms without a global one.
    fn menu_bar(&self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            for (title, items) in menu::MENUS {
                ui.menu_button(*title, |ui| {
                    ui.set_min_width(210.0);
                    for item in *items {
                        match item {
                            Item::Sep => {
                                ui.separator();
                            }
                            Item::Act(a, label) => {
                                let clicked = match (a.theme(), *a) {
                                    (Some(t), _) => ui.selectable_label(self.config.theme == t, *label).clicked(),
                                    (None, Action::ToggleLogin) => ui.selectable_label(self.login_enabled, *label).clicked(),
                                    (None, _) => ui.button(*label).clicked(),
                                };
                                if clicked {
                                    menu::push(*a);
                                    ui.close();
                                }
                            }
                        }
                    }
                });
            }
        });
    }

    fn about_window(&mut self, ctx: &egui::Context, p: &Pal) {
        if !self.show_about {
            return;
        }
        let mut close = false;
        dialog(p, "About Panidock").show(ctx, |ui| {
            ui.set_width(380.0);
            dialog_title(ui, p, "Panidock", &format!("Version {}", env!("CARGO_PKG_VERSION")));
            ui.label(RichText::new("Run, group and watch long-lived commands such as SSH tunnels.").color(p.subtext));
            ui.label(RichText::new("Commands die with the app, and agents can drive it through the panidock CLI.").color(p.overlay));
            ui.add_space(10.0);
            end_row(ui, DLG_BTN.y, |ui| {
                if btn(ui, p, "Close", Kind::Plain, DLG_BTN).clicked() {
                    close = true;
                }
            });
        });
        if close || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.show_about = false;
        }
    }

    fn cli_window(&mut self, ctx: &egui::Context, p: &Pal) {
        if !self.show_cli {
            return;
        }
        let mut close = false;
        dialog(p, "Command-line usage").show(ctx, |ui| {
            ui.set_width(560.0);
            dialog_title(ui, p, "Command-line usage", "Agents and scripts control this app through the same binary.");
            ui.label(RichText::new(ctl::USAGE).monospace().size(12.0).color(p.subtext));
            ui.add_space(10.0);
            end_row(ui, DLG_BTN.y, |ui| {
                if btn(ui, p, "Close", Kind::Plain, DLG_BTN).clicked() {
                    close = true;
                }
            });
        });
        if close || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.show_cli = false;
        }
    }

    fn quit_window(&mut self, ctx: &egui::Context, p: &Pal) {
        if !self.confirm_quit {
            return;
        }
        let names: Vec<String> = self
            .config
            .entries
            .iter()
            .zip(&self.procs)
            .filter(|(_, pr)| pr.is_active())
            .map(|(e, _)| e.name.clone())
            .collect();
        if names.is_empty() {
            // Only commands that are already gone from the list (still dying) held the quit back;
            // there is nothing left to ask about.
            self.confirm_quit = false;
            self.quit_ok = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let (mut quit, mut cancel) = (false, false);
        let count = names.len();
        dialog(p, "Quit Panidock").show(ctx, |ui| {
            ui.set_width(380.0);
            let plural = if count == 1 { "" } else { "s" };
            dialog_title(ui, p, "Quit Panidock?", &format!("{count} running command{plural} will be stopped."));
            for n in names.iter().take(6) {
                ui.label(RichText::new(format!("•  {n}")).color(p.subtext));
            }
            if count > 6 {
                ui.label(RichText::new(format!("…and {} more", count - 6)).color(p.overlay));
            }
            ui.add_space(8.0);
            end_row(ui, DLG_BTN.y, |ui| {
                if btn(ui, p, "Quit", Kind::Fill(p.red), DLG_BTN).clicked() {
                    quit = true;
                }
                if btn(ui, p, "Cancel", Kind::Plain, DLG_BTN).clicked() {
                    cancel = true;
                }
            });
        });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            cancel = true;
        }
        if quit {
            self.quit_ok = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if cancel {
            self.confirm_quit = false;
        }
    }

    fn rename_window(&mut self, ctx: &egui::Context, p: &Pal) {
        let Some((old, new)) = self.renaming.as_mut() else { return };
        let (mut ok, mut cancel) = (false, false);
        dialog(p, "Rename group").show(ctx, |ui| {
            ui.set_width(380.0);
            dialog_title(ui, p, "Rename group", &format!("New name for “{old}”"));
            ui.add(egui::TextEdit::singleline(new).margin(Margin::symmetric(10, 6)).desired_width(f32::INFINITY));
            ui.add_space(10.0);
            end_row(ui, DLG_BTN.y, |ui| {
                if btn(ui, p, "Rename", Kind::Fill(p.blue), DLG_BTN).clicked() {
                    ok = true;
                }
                if btn(ui, p, "Cancel", Kind::Plain, DLG_BTN).clicked() {
                    cancel = true;
                }
            });
        });
        if ok {
            if let Some((old, new)) = self.renaming.take() {
                self.rename_group(&old, &new);
            }
        } else if cancel {
            self.renaming = None;
        }
    }
}

const FORM_W: f32 = 380.0;

/// Right-aligned row with a fixed height. A bare right-to-left layout stretches to the parent's
/// full height and centers items on a moving line, which misaligns buttons and bloats dialogs.
fn end_row(ui: &mut egui::Ui, height: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), height),
        egui::Layout::right_to_left(egui::Align::Center),
        add,
    );
}

fn field<'a>(text: &'a mut String, hint: &'a str, width: f32) -> egui::TextEdit<'a> {
    egui::TextEdit::singleline(text).hint_text(hint).margin(Margin::symmetric(10, 6)).desired_width(width)
}

/// A modal card without egui's stock title bar: the window behind is dimmed and inert, so a
/// dialog never acts on state that changed underneath it.
fn dialog(p: &Pal, id: &str) -> egui::Modal {
    egui::Modal::new(egui::Id::new(id)).frame(
        egui::Frame::new()
            .fill(p.base)
            .stroke(Stroke::new(1.0, p.surface1))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::same(24))
            .shadow(egui::Shadow {
                offset: [0, 12],
                blur: 32,
                spread: 0,
                color: Color32::from_black_alpha(if p.dark { 140 } else { 60 }),
            }),
    )
}

fn dialog_title(ui: &mut egui::Ui, p: &Pal, title: &str, subtitle: &str) {
    ui.label(RichText::new(title).size(19.0).strong().color(p.text));
    ui.label(RichText::new(subtitle).size(12.5).color(p.overlay));
    ui.add_space(8.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{lock, temp_dir};
    use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, ViewportCommand, ViewportEvent, ViewportId};

    // ---------- builders ----------

    fn ent(name: &str, command: &str, group: &str) -> Entry {
        Entry { name: name.into(), command: command.into(), group: group.into(), ..Default::default() }
    }

    fn cfg(mut entries: Vec<Entry>) -> Config {
        for (i, e) in entries.iter_mut().enumerate() {
            e.id = i as u64 + 1;
        }
        let mut c = Config::default();
        c.next_id = entries.len() as u64;
        c.entries = entries;
        c
    }

    fn app_of(entries: Vec<Entry>) -> App {
        App::for_test(cfg(entries))
    }

    fn names(app: &App) -> Vec<&str> {
        app.config.entries.iter().map(|e| e.name.as_str()).collect()
    }

    fn wait_for(p: &Proc, ok: impl Fn(&Status) -> bool) {
        for _ in 0..200 {
            if ok(&p.status()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("timed out waiting for status, last: {:?}", p.status());
    }

    fn running(s: &Status) -> bool {
        matches!(s, Status::Running { .. })
    }

    fn pid_of(p: &Proc) -> u32 {
        match p.status() {
            Status::Running { pid, .. } => pid,
            other => panic!("not running: {other:?}"),
        }
    }

    // ---------- headless frame harness ----------

    /// Owns an app and an egui context; stops every command it started when dropped.
    struct H {
        ctx: egui::Context,
        app: App,
        t: f64,
        out: egui::FullOutput,
        cmds: Vec<ViewportCommand>,
    }

    impl Drop for H {
        fn drop(&mut self) {
            runner::shutdown(&self.app.procs);
        }
    }

    impl H {
        fn new(app: App) -> H {
            let ctx = egui::Context::default();
            apply_theme(&ctx, 2);
            H { ctx, app, t: 1.0, out: Default::default(), cmds: Vec::new() }
        }

        fn of(entries: Vec<Entry>) -> H {
            H::new(app_of(entries))
        }

        fn raw(&mut self, events: Vec<Event>) -> RawInput {
            self.t += 0.1;
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 1500.0))),
                time: Some(self.t),
                events,
                ..Default::default()
            }
        }

        fn run_raw(&mut self, raw: RawInput, mut f: impl FnMut(&mut App, &egui::Context)) {
            let ctx = self.ctx.clone();
            let app = &mut self.app;
            self.out = ctx.run(raw, |c| f(app, c));
            if let Some(v) = self.out.viewport_output.get(&ViewportId::ROOT) {
                self.cmds.extend(v.commands.iter().cloned());
            }
        }

        fn run(&mut self, events: Vec<Event>, f: impl FnMut(&mut App, &egui::Context)) {
            let raw = self.raw(events);
            self.run_raw(raw, f);
        }

        fn frame(&mut self) {
            self.run(vec![], |a, c| a.draw(c));
        }

        fn frames(&mut self, n: usize) {
            for _ in 0..n {
                self.frame();
            }
        }

        fn settle(&mut self) {
            self.frames(3);
        }

        fn has_cmd(&self, pred: impl Fn(&ViewportCommand) -> bool) -> bool {
            self.cmds.iter().any(pred)
        }

        /// Every text drawn in the last frame with its on-screen rectangle, top to bottom.
        fn texts(&self) -> Vec<(String, Rect)> {
            fn walk(s: &Shape, out: &mut Vec<(String, Rect)>) {
                match s {
                    Shape::Text(t) => out.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))),
                    Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                    _ => {}
                }
            }
            let mut v = Vec::new();
            self.out.shapes.iter().for_each(|c| walk(&c.shape, &mut v));
            v.sort_by(|a, b| {
                let ka = (a.1.center().y.round() as i64, a.1.center().x.round() as i64);
                let kb = (b.1.center().y.round() as i64, b.1.center().x.round() as i64);
                ka.cmp(&kb)
            });
            v
        }

        fn has_text(&self, needle: &str) -> bool {
            self.texts().iter().any(|(t, _)| t == needle)
        }

        fn has_text_containing(&self, needle: &str) -> bool {
            self.texts().iter().any(|(t, _)| t.contains(needle))
        }

        fn rects(&self, pred: impl Fn(&str) -> bool) -> Vec<Rect> {
            self.texts().into_iter().filter(|(t, _)| pred(t)).map(|(_, r)| r).collect()
        }

        fn pos(&self, text: &str, nth: usize) -> Pos2 {
            let r = self.rects(|t| t == text);
            r.get(nth).unwrap_or_else(|| panic!("no #{nth} text {text:?}; have {:?}", self.texts().iter().map(|t| &t.0).collect::<Vec<_>>())).center()
        }

        fn pos_ending(&self, suffix: &str) -> Pos2 {
            let r = self.rects(|t| t.ends_with(suffix));
            r.first().unwrap_or_else(|| panic!("no text ending {suffix:?}; have {:?}", self.texts().iter().map(|t| &t.0).collect::<Vec<_>>())).center()
        }

        fn click_at(&mut self, pos: Pos2) {
            let btn = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            self.run(vec![Event::PointerMoved(pos)], |a, c| a.draw(c));
            self.run(vec![btn(true)], |a, c| a.draw(c));
            self.run(vec![btn(false)], |a, c| a.draw(c));
            self.settle();
        }

        /// Click the nth text equal to `text` (icon-only buttons are found by their glyph).
        fn click(&mut self, text: &str, nth: usize) {
            let p = self.pos(text, nth);
            self.click_at(p);
        }

        fn click_ending(&mut self, suffix: &str) {
            let p = self.pos_ending(suffix);
            self.click_at(p);
        }

        fn key(&mut self, key: Key) {
            let ev = Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
            self.run(vec![ev], |a, c| a.draw(c));
            self.settle();
        }

        fn type_text(&mut self, s: &str) {
            self.run(vec![Event::Text(s.to_string())], |a, c| a.draw(c));
            self.settle();
        }
    }

    // ---------- pure helpers ----------

    #[test]
    fn status_view_labels_and_colours_for_every_status() {
        let p = DARK;
        assert_eq!(status_view(&p, &Status::Stopped), (p.overlay, "Stopped".to_string()));
        assert_eq!(status_view(&p, &Status::Stopping), (p.amber, "Stopping".to_string()));
        assert_eq!(status_view(&p, &Status::Restarting), (p.amber, "Restarting".to_string()));
        assert_eq!(status_view(&p, &Status::Exited(Some(0))), (p.overlay, "Exited · code 0".to_string()));
        assert_eq!(status_view(&p, &Status::Exited(Some(137))), (p.red, "Exited · code 137".to_string()));
        assert_eq!(status_view(&p, &Status::Exited(None)), (p.red, "Exited · signal".to_string()));
        assert_eq!(status_view(&p, &Status::Failed("boom".into())), (p.red, "Failed · boom".to_string()));

        let since = Instant::now().checked_sub(Duration::from_secs(65)).unwrap();
        let (c, label) = status_view(&p, &Status::Running { pid: 42, since });
        assert_eq!(c, p.green);
        assert_eq!(label, "Running · pid 42 · 1m 5s");

        // the light palette is used verbatim
        assert_eq!(status_view(&LIGHT, &Status::Stopped).0, LIGHT.overlay);
    }

    #[test]
    fn failed_message_is_cut_to_48_characters_not_bytes() {
        let long: String = "x".repeat(60);
        let (_, label) = status_view(&DARK, &Status::Failed(long));
        assert_eq!(label, format!("Failed · {}", "x".repeat(48)));
        // multi-byte characters must not be split in the middle
        let (_, label) = status_view(&DARK, &Status::Failed("é".repeat(60)));
        assert_eq!(label.chars().count(), "Failed · ".chars().count() + 48);
        // exactly 48 is kept whole
        let (_, label) = status_view(&DARK, &Status::Failed("y".repeat(48)));
        assert_eq!(label, format!("Failed · {}", "y".repeat(48)));
    }

    #[test]
    fn fmt_duration_boundaries() {
        let f = |s| fmt_duration(Duration::from_secs(s));
        assert_eq!(f(0), "0s");
        assert_eq!(f(59), "59s");
        assert_eq!(f(60), "1m 0s");
        assert_eq!(f(125), "2m 5s");
        assert_eq!(f(3599), "59m 59s");
        assert_eq!(f(3600), "1h 0m");
        assert_eq!(f(3661), "1h 1m");
        assert_eq!(f(90_000), "25h 0m");
        // sub-second precision is dropped
        assert_eq!(fmt_duration(Duration::from_millis(59_999)), "59s");
    }

    #[test]
    fn visuals_follow_the_palette() {
        let d = visuals(&DARK);
        assert!(d.dark_mode);
        assert_eq!(d.panel_fill, DARK.mantle);
        assert_eq!(d.window_fill, DARK.base);
        assert_eq!(d.extreme_bg_color, DARK.crust);
        assert_eq!(d.faint_bg_color, DARK.surface0);
        assert_eq!(d.hyperlink_color, DARK.blue);
        assert_eq!(d.widgets.inactive.bg_fill, DARK.surface0);
        assert_eq!(d.widgets.hovered.weak_bg_fill, DARK.surface1);
        assert_eq!(d.widgets.noninteractive.fg_stroke.color, DARK.text);
        assert_eq!(d.widgets.hovered.fg_stroke.width, 1.5);
        assert_eq!(d.widgets.open.corner_radius, CornerRadius::same(8));
        assert_eq!(d.window_corner_radius, CornerRadius::same(14));

        let l = visuals(&LIGHT);
        assert!(!l.dark_mode);
        assert_eq!(l.panel_fill, LIGHT.mantle);
        assert_eq!(l.window_fill, LIGHT.base);
        // light mode uses the white card, not the crust, for text fields
        assert_eq!(l.extreme_bg_color, LIGHT.card);
        assert_eq!(l.selection.stroke.color, LIGHT.blue);
    }

    #[test]
    fn apply_theme_preferences_and_pal() {
        let _g = lock();
        let ctx = egui::Context::default();

        apply_theme(&ctx, 1);
        assert!(!pal(&ctx).dark);
        assert_eq!(pal(&ctx).base, LIGHT.base);
        apply_theme(&ctx, 2);
        assert!(pal(&ctx).dark);
        assert_eq!(pal(&ctx).base, DARK.base);

        // preference 0 follows the system theme reported on the input
        apply_theme(&ctx, 0);
        for (sys, dark) in [(egui::Theme::Light, false), (egui::Theme::Dark, true)] {
            let raw = RawInput { system_theme: Some(sys), ..Default::default() };
            let _ = ctx.run(raw, |_| {});
            assert_eq!(pal(&ctx).dark, dark);
        }
        // any unknown preference value also means "system"
        apply_theme(&ctx, 9);
        assert_eq!(ctx.options(|o| o.theme_preference), egui::ThemePreference::System);

        // both styles got the app visuals and spacing
        assert_eq!(ctx.style_of(egui::Theme::Dark).visuals.panel_fill, DARK.mantle);
        assert_eq!(ctx.style_of(egui::Theme::Light).visuals.panel_fill, LIGHT.mantle);
        let st = ctx.style_of(egui::Theme::Dark);
        assert_eq!(st.spacing.item_spacing, Vec2::new(8.0, 8.0));
        assert_eq!(st.spacing.button_padding, Vec2::new(12.0, 6.0));
        assert_eq!(st.text_styles[&TextStyle::Heading].size, 20.0);
    }

    // ---------- state methods ----------

    #[test]
    fn sync_control_publishes_entries_and_shows_the_latest_notice() {
        let mut app = app_of(vec![ent("a", "x", ""), ent("b", "y", "g")]);
        app.shared.notices.lock().unwrap().extend(["first".to_string(), "second".to_string()]);
        app.sync_control();
        {
            let shared = app.shared.entries.lock().unwrap();
            assert_eq!(shared.len(), 2);
            assert_eq!(shared[1].0.name, "b");
        }
        assert_eq!(app.notice.as_ref().map(|n| n.0.as_str()), Some("second"));
        assert!(app.shared.notices.lock().unwrap().is_empty(), "notices are drained");

        // nothing new: the visible notice is left alone and the entry mirror follows edits
        app.config.entries.pop();
        app.procs.pop();
        app.sync_control();
        assert_eq!(app.shared.entries.lock().unwrap().len(), 1);
        assert_eq!(app.notice.as_ref().map(|n| n.0.as_str()), Some("second"));
    }

    #[test]
    fn group_indices_match_trimmed_group_names() {
        let app = app_of(vec![ent("a", "x", "web"), ent("b", "x", "  web "), ent("c", "x", "db"), ent("d", "x", "")]);
        assert_eq!(app.group_indices("web"), vec![0, 1]);
        assert_eq!(app.group_indices("db"), vec![2]);
        assert_eq!(app.group_indices(""), vec![3]);
        assert!(app.group_indices("nope").is_empty());
    }

    #[test]
    fn group_apply_starts_restarts_and_stops_only_that_group() {
        let mut h = H::of(vec![
            ent("a", "sleep 30", "web"),
            ent("b", "sleep 30", " web "),
            ent("c", "sleep 30", "db"),
            ent("d", "sleep 30", ""),
        ]);
        h.app.group_apply("web", GroupAct::Start);
        assert!(running(&h.app.procs[0].status()) && running(&h.app.procs[1].status()));
        assert_eq!(h.app.procs[2].status(), Status::Stopped);
        assert_eq!(h.app.procs[3].status(), Status::Stopped);

        let (p0, p1) = (pid_of(&h.app.procs[0]), pid_of(&h.app.procs[1]));
        h.app.group_apply("web", GroupAct::Restart);
        wait_for(&h.app.procs[0], |s| matches!(s, Status::Running { pid, .. } if *pid != p0));
        wait_for(&h.app.procs[1], |s| matches!(s, Status::Running { pid, .. } if *pid != p1));
        assert_eq!(h.app.procs[2].status(), Status::Stopped);

        h.app.group_apply("web", GroupAct::Stop);
        wait_for(&h.app.procs[0], |s| *s == Status::Stopped);
        wait_for(&h.app.procs[1], |s| *s == Status::Stopped);

        // the ungrouped bucket is addressed with ""
        h.app.group_apply("", GroupAct::Start);
        assert!(running(&h.app.procs[3].status()));
        assert_eq!(h.app.procs[0].status(), Status::Stopped);
    }

    #[test]
    fn rename_group_renames_entries_and_moves_collapsed_state() {
        let dir = temp_dir("rename");
        let store = dir.join("c.json");
        let mut app = App::for_test(cfg(vec![ent("a", "x", "old"), ent("b", "x", " old "), ent("c", "x", "other"), ent("d", "x", "")]).with_store(store.clone()));
        app.collapsed.insert("old".into());
        app.collapsed.insert("other".into());

        app.rename_group("old", "  fresh ");
        let groups: Vec<&str> = app.config.entries.iter().map(|e| e.group.as_str()).collect();
        assert_eq!(groups, vec!["fresh", "fresh", "other", ""]);
        assert!(app.collapsed.contains("fresh") && !app.collapsed.contains("old"));
        assert!(app.collapsed.contains("other"));

        // persisted
        let saved = Config::load_from([store.clone()]);
        assert_eq!(saved.entries[0].group, "fresh");

        // "other" was collapsed too, so its collapsed state follows it
        app.rename_group("other", "renamed");
        assert!(app.collapsed.contains("renamed") && !app.collapsed.contains("other"));

        // a group that was not collapsed does not become collapsed
        app.rename_group("renamed", "plain");
        app.collapsed.clear();
        app.rename_group("plain", "calm");
        assert!(app.collapsed.is_empty());
        app.collapsed.insert("fresh".into());

        // renaming to blank moves the entries to the ungrouped bucket
        app.rename_group("fresh", "   ");
        assert_eq!(app.config.group_names(), vec!["calm".to_string(), String::new()]);
        assert!(app.collapsed.contains("") && !app.collapsed.contains("fresh"), "collapsed state follows the rename");
    }

    #[test]
    fn commit_edit_adds_a_new_entry_and_selects_it() {
        let dir = temp_dir("commit-new");
        let store = dir.join("c.json");
        let mut app = App::for_test(cfg(vec![ent("a", "x", "")]).with_store(store.clone()));
        app.editing = Some(Editing {
            entry: Entry { name: "  tunnel  ".into(), command: "ssh -N host".into(), group: "  db ".into(), ..Default::default() },
            is_new: true,
        });
        app.commit_edit();
        assert!(app.editing.is_none());
        assert_eq!(app.config.entries.len(), 2);
        assert_eq!(app.procs.len(), 2, "a Proc is created alongside the entry");
        let e = &app.config.entries[1];
        assert_eq!((e.name.as_str(), e.group.as_str(), e.id), ("tunnel", "db", 2));
        assert_eq!(app.selected, Some(1));
        // saved to disk
        let saved = Config::load_from([store]);
        assert_eq!(saved.entries.len(), 2);
        assert_eq!(saved.next_id, 2);
    }

    #[test]
    fn commit_edit_derives_a_blank_name_from_the_command() {
        let mut app = app_of(vec![]);
        app.editing = Some(Editing { entry: ent("   ", "  npm run dev --port 3000", ""), is_new: true });
        app.commit_edit();
        assert_eq!(names(&app), vec!["npm"]);
        assert_eq!(app.selected, Some(0));

        // a command with nothing to take a word from falls back to a literal
        app.editing = Some(Editing { entry: ent("", "   ", ""), is_new: true });
        app.commit_edit();
        assert_eq!(names(&app), vec!["npm", "command"]);
    }

    #[test]
    fn commit_edit_replaces_an_existing_entry_by_id() {
        let mut app = app_of(vec![ent("a", "one", ""), ent("b", "two", ""), ent("c", "three", "")]);
        app.selected = Some(2);
        let mut changed = app.config.entries[1].clone();
        changed.name = " renamed ".into();
        changed.command = "two --flag".into();
        changed.group = " g ".into();
        app.editing = Some(Editing { entry: changed, is_new: false });
        app.commit_edit();
        assert_eq!(app.config.entries.len(), 3);
        assert_eq!(app.procs.len(), 3);
        let e = &app.config.entries[1];
        assert_eq!((e.name.as_str(), e.command.as_str(), e.group.as_str(), e.id), ("renamed", "two --flag", "g", 2));
        assert_eq!(app.selected, Some(2), "editing does not move the selection");
        assert_eq!(app.config.next_id, 3, "no id is consumed by an edit");
    }

    #[test]
    fn commit_edit_ignores_a_stale_edit_and_a_missing_editor() {
        let mut app = app_of(vec![ent("a", "one", "")]);
        app.commit_edit(); // nothing being edited
        assert_eq!(app.config.entries.len(), 1);
        // the entry vanished while the dialog was open (id no longer present)
        app.editing = Some(Editing { entry: Entry { id: 99, ..ent("ghost", "boo", "") }, is_new: false });
        app.commit_edit();
        assert_eq!(names(&app), vec!["a"]);
        assert!(app.editing.is_none());
    }

    #[test]
    fn delete_adjusts_the_selection() {
        // (entries, selected before, index deleted, selected after)
        let cases: [(usize, Option<usize>, usize, Option<usize>); 9] = [
            (4, Some(2), 2, Some(1)), // selected middle entry deleted -> the one above
            (4, Some(0), 0, Some(0)), // selected first deleted -> the new first
            (4, Some(3), 3, Some(2)), // selected last deleted -> the new last
            (4, Some(3), 1, Some(2)), // an earlier row deleted -> still the same entry
            (4, Some(1), 3, Some(1)), // a later row deleted -> unchanged
            (4, Some(0), 2, Some(0)),
            (4, None, 1, None),       // nothing selected stays so
            (1, Some(0), 0, None),    // the only entry
            (1, None, 0, None),
        ];
        for (n, before, del, after) in cases {
            let entries: Vec<Entry> = (0..n).map(|i| ent(&format!("e{i}"), "x", "")).collect();
            let mut app = app_of(entries);
            app.selected = before;
            let removed = format!("e{del}");
            app.delete(del);
            assert_eq!(app.selected, after, "n={n} selected={before:?} delete={del}");
            assert_eq!(app.config.entries.len(), n - 1);
            assert_eq!(app.procs.len(), n - 1);
            assert!(!names(&app).contains(&removed.as_str()));
            if let Some(s) = app.selected {
                assert!(s < app.config.entries.len(), "selection must stay in range");
            }
        }
    }

    #[test]
    fn delete_stops_the_command_and_persists() {
        let dir = temp_dir("delete");
        let store = dir.join("c.json");
        let mut h = H::new(App::for_test(cfg(vec![ent("a", "sleep 30", ""), ent("b", "x", "")]).with_store(store.clone())));
        h.app.procs[0].start(&h.app.config.entries[0]);
        let doomed = h.app.procs[0].clone();
        assert!(running(&doomed.status()));
        h.app.delete(0);
        wait_for(&doomed, |s| *s == Status::Stopped);
        assert_eq!(Config::load_from([store]).entries.len(), 1);
        assert_eq!(names(&h.app), vec!["b"]);
    }

    // ---------- export / import ----------

    #[test]
    fn export_file_name_depends_on_the_group() {
        assert_eq!(App::export_file_name(None), "panidock-commands.json");
        assert_eq!(App::export_file_name(Some("")), "panidock-commands.json");
        assert_eq!(App::export_file_name(Some("db")), "panidock-db.json");
    }

    fn sample() -> App {
        app_of(vec![ent("a", "cmd a", "web"), ent("b", "cmd b", " web "), ent("c", "cmd c", "db"), ent("d", "cmd d", "")])
    }

    fn read_export(path: &Path) -> Vec<Entry> {
        crate::model::import_json(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn export_all_writes_every_entry_without_ids() {
        let dir = temp_dir("export-all");
        let path = dir.join("all.json");
        let mut app = sample();
        app.export_to(&path, None);
        let got = read_export(&path);
        assert_eq!(got.len(), 4);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("\"id\""));
        assert_eq!(app.notice.as_ref().unwrap().0, format!("Exported 4 to {}", path.display()));
    }

    #[test]
    fn export_one_group_and_the_ungrouped_bucket() {
        let dir = temp_dir("export-group");
        let mut app = sample();

        let web = dir.join("web.json");
        app.export_to(&web, Some("web"));
        let got = read_export(&web);
        assert_eq!(got.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
        assert!(app.notice.as_ref().unwrap().0.starts_with("Exported 2 to "));

        let none = dir.join("none.json");
        app.export_to(&none, Some(""));
        let got = read_export(&none);
        assert_eq!(got.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), vec!["d"]);
        assert!(app.notice.as_ref().unwrap().0.starts_with("Exported 1 to "));

        // a group nobody is in exports an empty list rather than failing
        let empty = dir.join("empty.json");
        app.export_to(&empty, Some("ghost"));
        assert!(read_export(&empty).is_empty());
        assert!(app.notice.as_ref().unwrap().0.starts_with("Exported 0 to "));
    }

    #[test]
    fn export_failure_becomes_a_notice() {
        let dir = temp_dir("export-fail");
        let mut app = sample();
        // a directory cannot be written as a file
        app.export_to(&dir, None);
        assert!(app.notice.as_ref().unwrap().0.starts_with("Export failed: "), "{:?}", app.notice);
    }

    #[test]
    fn import_adds_new_entries_and_skips_duplicates() {
        let dir = temp_dir("import");
        let store = dir.join("c.json");
        let mut app = App::for_test(cfg(vec![ent("a", "cmd a", "web")]).with_store(store.clone()));
        let file = dir.join("in.json");
        std::fs::write(
            &file,
            r#"{"version":1,"entries":[
                {"name":"a","command":"cmd a","group":"web"},
                {"name":"n1","command":"cmd n1","group":" grp "},
                {"name":"n2","command":"cmd n2"},
                {"name":"n2","command":"cmd n2"}
            ]}"#,
        )
        .unwrap();
        app.import_from(&file);
        assert_eq!(names(&app), vec!["a", "n1", "n2"]);
        assert_eq!(app.procs.len(), 3);
        assert_eq!(app.config.entries[1].group, "grp");
        let ids: Vec<u64> = app.config.entries.iter().map(|e| e.id).collect();
        assert_eq!(ids, vec![1, 2, 3], "imported entries get fresh ids");
        assert_eq!(app.notice.as_ref().unwrap().0, "Imported 2, skipped 2 duplicates");
        assert_eq!(Config::load_from([store]).entries.len(), 3, "import is saved");

        // importing the same file again skips everything; singular wording for exactly one
        app.import_from(&file);
        assert_eq!(app.notice.as_ref().unwrap().0, "Imported 0, skipped 4 duplicates");
        let one = dir.join("one.json");
        std::fs::write(&one, r#"[{"name":"a","command":"cmd a","group":"web"}]"#).unwrap();
        app.import_from(&one);
        assert_eq!(app.notice.as_ref().unwrap().0, "Imported 0, skipped 1 duplicate");
        assert_eq!(app.config.entries.len(), 3);
    }

    #[test]
    fn import_treats_a_different_cwd_or_group_as_a_new_entry() {
        let dir = temp_dir("import-dup");
        let mut app = app_of(vec![Entry { cwd: "/tmp".into(), ..ent("a", "cmd a", "g") }]);
        let file = dir.join("in.json");
        std::fs::write(
            &file,
            r#"[{"name":"a","command":"cmd a","group":"g","cwd":"/var"},{"name":"a","command":"cmd a","group":"h","cwd":"/tmp"}]"#,
        )
        .unwrap();
        app.import_from(&file);
        assert_eq!(app.config.entries.len(), 3);
        assert_eq!(app.notice.as_ref().unwrap().0, "Imported 2, skipped 0 duplicates");
    }

    #[test]
    fn import_selects_the_first_row_only_when_nothing_was_selected() {
        let dir = temp_dir("import-sel");
        let file = dir.join("in.json");
        std::fs::write(&file, r#"[{"command":"ssh host"}]"#).unwrap();

        let mut empty = app_of(vec![]);
        assert_eq!(empty.selected, None);
        empty.import_from(&file);
        assert_eq!(empty.selected, Some(0));
        assert_eq!(names(&empty), vec!["ssh"]);

        let mut picked = app_of(vec![ent("a", "x", ""), ent("b", "y", "")]);
        picked.selected = Some(1);
        picked.import_from(&file);
        assert_eq!(picked.selected, Some(1), "an existing selection is kept");

        // importing nothing into an empty list leaves nothing selected
        let none = dir.join("none.json");
        std::fs::write(&none, "[]").unwrap();
        let mut still_empty = app_of(vec![]);
        still_empty.import_from(&none);
        assert_eq!(still_empty.selected, None);
        assert_eq!(still_empty.notice.as_ref().unwrap().0, "Imported 0, skipped 0 duplicates");
    }

    #[test]
    fn import_failures_become_notices_and_change_nothing() {
        let dir = temp_dir("import-fail");
        let mut app = app_of(vec![ent("a", "x", "")]);

        let bad = dir.join("bad.json");
        std::fs::write(&bad, "this is not json").unwrap();
        app.import_from(&bad);
        assert!(app.notice.as_ref().unwrap().0.starts_with("Import failed: not valid JSON"), "{:?}", app.notice);

        let wrong_shape = dir.join("shape.json");
        std::fs::write(&wrong_shape, r#"{"nope":1}"#).unwrap();
        app.import_from(&wrong_shape);
        assert_eq!(app.notice.as_ref().unwrap().0, "Import failed: expected an \"entries\" list");

        // unreadable: the path does not exist
        app.import_from(&dir.join("missing.json"));
        assert!(app.notice.as_ref().unwrap().0.starts_with("Import failed: "));
        assert_eq!(app.config.entries.len(), 1);
        assert_eq!(app.procs.len(), 1);
    }

    // ---------- dispatch ----------

    #[test]
    fn theme_actions_update_and_persist_the_preference() {
        let _g = lock();
        let dir = temp_dir("theme");
        let store = dir.join("c.json");
        let mut h = H::new(App::for_test(Config::default().with_store(store.clone())));
        for (action, want, dark) in [
            (Action::ThemeLight, 1u8, Some(false)),
            (Action::ThemeDark, 2, Some(true)),
            (Action::ThemeSystem, 0, None),
        ] {
            h.run(vec![], |a, c| a.dispatch(c, action));
            assert_eq!(h.app.config.theme, want);
            assert_eq!(Config::load_from([store.clone()]).theme, want, "persisted");
            if let Some(d) = dark {
                assert_eq!(pal(&h.ctx).dark, d);
            } else {
                assert_eq!(h.ctx.options(|o| o.theme_preference), egui::ThemePreference::System);
            }
        }
    }

    #[test]
    fn new_command_and_help_actions_open_their_windows() {
        let _g = lock();
        let mut h = H::of(vec![]);
        h.run(vec![], |a, c| a.dispatch(c, Action::NewCommand));
        let ed = h.app.editing.as_ref().expect("editor opened");
        assert!(ed.is_new);
        assert!(ed.entry.command.is_empty() && ed.entry.name.is_empty());
        assert!(!h.app.show_cli && !h.app.show_about);
        h.run(vec![], |a, c| a.dispatch(c, Action::CliHelp));
        assert!(h.app.show_cli && !h.app.show_about);
        h.run(vec![], |a, c| a.dispatch(c, Action::About));
        assert!(h.app.show_about);
    }

    #[test]
    fn start_restart_and_stop_all_actions() {
        let _g = lock();
        let mut h = H::of(vec![ent("a", "sleep 30", ""), ent("b", "sleep 30", "g")]);
        // restarting a stopped command starts it
        h.run(vec![], |a, c| a.dispatch(c, Action::RestartAll));
        assert!(h.app.procs.iter().all(|p| running(&p.status())));

        let before: Vec<u32> = h.app.procs.iter().map(pid_of).collect();
        h.run(vec![], |a, c| a.dispatch(c, Action::RestartAll));
        for (p, old) in h.app.procs.iter().zip(&before) {
            wait_for(p, |s| matches!(s, Status::Running { pid, .. } if pid != old));
        }

        h.run(vec![], |a, c| a.dispatch(c, Action::StopAll));
        for p in &h.app.procs {
            wait_for(p, |s| *s == Status::Stopped);
        }
        h.run(vec![], |a, c| a.dispatch(c, Action::StartAll));
        assert!(h.app.procs.iter().all(|p| running(&p.status())));
        // starting what already runs is a no-op
        let pids: Vec<u32> = h.app.procs.iter().map(pid_of).collect();
        h.run(vec![], |a, c| a.dispatch(c, Action::StartAll));
        assert_eq!(h.app.procs.iter().map(pid_of).collect::<Vec<_>>(), pids);
    }

    #[test]
    fn skill_actions_report_what_happened() {
        let _g = lock();
        let mut h = H::of(vec![]);
        let say = |h: &mut H, a: Action| {
            h.run(vec![], |app, c| app.dispatch(c, a));
            h.app.notice.as_ref().unwrap().0.clone()
        };
        let _ = say(&mut h, Action::RemoveSkill); // start from a known state
        assert_eq!(say(&mut h, Action::RemoveSkill), "No panidock skill to remove");
        assert_eq!(say(&mut h, Action::InstallSkill), "Claude Code skill installed");
        assert_eq!(say(&mut h, Action::InstallSkill), "Claude Code skill is already up to date");
        assert_eq!(say(&mut h, Action::RemoveSkill), "Claude Code skill removed");
    }

    #[test]
    fn quit_without_running_commands_closes_immediately() {
        let _g = lock();
        let mut h = H::of(vec![ent("idle", "sleep 30", "")]);
        h.run(vec![], |a, c| a.dispatch(c, Action::Quit));
        assert!(h.app.quit_ok);
        assert!(!h.app.confirm_quit);
        assert!(h.has_cmd(|c| matches!(c, ViewportCommand::Close)));
    }

    #[test]
    fn quit_with_running_commands_asks_first() {
        let _g = lock();
        let mut h = H::of(vec![ent("busy", "sleep 30", "")]);
        h.app.procs[0].start(&h.app.config.entries[0]);
        h.run(vec![], |a, c| a.dispatch(c, Action::Quit));
        assert!(h.app.confirm_quit);
        assert!(!h.app.quit_ok);
        assert!(h.has_cmd(|c| matches!(c, ViewportCommand::Focus)));
        assert!(!h.has_cmd(|c| matches!(c, ViewportCommand::Close)));

        // once confirmed, a second quit request goes straight through
        h.app.quit_ok = true;
        h.run(vec![], |a, c| a.dispatch(c, Action::Quit));
        assert!(h.has_cmd(|c| matches!(c, ViewportCommand::Close)));
    }

    // ---------- frames: window close, notices ----------

    fn close_request() -> impl Fn(&mut RawInput) {
        |raw| {
            raw.viewports.entry(ViewportId::ROOT).or_default().events.push(ViewportEvent::Close);
        }
    }

    #[test]
    fn closing_the_window_with_running_commands_is_cancelled_and_confirmed() {
        let _g = lock();
        let mut h = H::of(vec![ent("busy", "sleep 30", "")]);
        h.app.procs[0].start(&h.app.config.entries[0]);
        let mut raw = h.raw(vec![]);
        close_request()(&mut raw);
        h.run_raw(raw, |a, c| a.draw(c));
        assert!(h.has_cmd(|c| matches!(c, ViewportCommand::CancelClose)));
        assert!(h.app.confirm_quit);
        h.settle();
        assert!(h.has_text("Quit Panidock?"));
        assert!(h.has_text("1 running command will be stopped."));
        assert!(h.has_text("•  busy"));
    }

    #[test]
    fn closing_the_window_is_allowed_when_nothing_runs_or_already_confirmed() {
        let _g = lock();
        let mut idle = H::of(vec![ent("idle", "sleep 30", "")]);
        let mut raw = idle.raw(vec![]);
        close_request()(&mut raw);
        idle.run_raw(raw, |a, c| a.draw(c));
        assert!(!idle.has_cmd(|c| matches!(c, ViewportCommand::CancelClose)));
        assert!(!idle.app.confirm_quit);

        let mut done = H::of(vec![ent("busy", "sleep 30", "")]);
        done.app.procs[0].start(&done.app.config.entries[0]);
        done.app.quit_ok = true;
        let mut raw = done.raw(vec![]);
        close_request()(&mut raw);
        done.run_raw(raw, |a, c| a.draw(c));
        assert!(!done.has_cmd(|c| matches!(c, ViewportCommand::CancelClose)));
        assert!(!done.app.confirm_quit);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_native_quit_request_opens_the_confirmation() {
        use std::sync::atomic::Ordering;
        let _g = lock();
        let mut h = H::of(vec![ent("busy", "sleep 30", "")]);
        h.app.procs[0].start(&h.app.config.entries[0]);
        crate::macquit::REQUESTED.store(true, Ordering::SeqCst);
        h.frame();
        assert!(!crate::macquit::REQUESTED.load(Ordering::SeqCst), "the request flag is consumed");
        assert!(h.app.confirm_quit);
        assert!(h.has_cmd(|c| matches!(c, ViewportCommand::Focus)));
    }

    #[test]
    fn notices_show_then_expire_after_eight_seconds() {
        let _g = lock();
        let mut h = H::of(vec![]);
        h.app.say("hello there");
        h.settle();
        assert!(h.has_text("hello there"));

        // just under the limit is still shown
        h.app.notice = Some(("still here".into(), Instant::now().checked_sub(Duration::from_secs(7)).unwrap()));
        h.frame();
        assert!(h.has_text("still here"));

        h.app.notice = Some(("stale".into(), Instant::now().checked_sub(Duration::from_secs(9)).unwrap()));
        h.frame();
        assert!(h.app.notice.is_none());
        assert!(!h.has_text("stale"));
    }

    // ---------- frames: rendering ----------

    #[test]
    fn empty_state_in_dark_and_light() {
        let _g = lock();
        let mut h = H::of(vec![]);
        h.settle();
        assert!(h.has_text("No commands yet"));
        assert!(h.has_text("or use File > Import to load a shared set."));
        assert!(h.has_text("0/0 running"));
        assert!(h.has_text("Select a command to see its output."));
        assert!(h.has_text(ic::PLAY), "with nothing running the toggle offers Start");
        apply_theme(&h.ctx, 1);
        h.settle();
        assert!(h.has_text("No commands yet"));
    }

    #[test]
    fn menu_bar_is_drawn_outside_macos() {
        let _g = lock();
        let mut h = H::of(vec![]);
        h.settle();
        // the in-window bar is hidden on macOS where the native one is used
        assert_eq!(h.has_text("File"), !cfg!(target_os = "macos"));
    }

    #[test]
    fn rows_render_every_status_in_both_themes() {
        let _g = lock();
        let mut h = H::of(vec![
            ent("runner", "sleep 30", ""),
            ent("zero", "true", ""),
            ent("three", "exit 3", ""),
            Entry { cwd: "/definitely/not/a/dir".into(), ..ent("broken", "true", "") },
            ent("idle", "sleep 30", ""),
            ent("killed", "kill -9 $$", ""),
        ]);
        for i in [0, 1, 2, 3, 5] {
            h.app.procs[i].start(&h.app.config.entries[i]);
        }
        wait_for(&h.app.procs[1], |s| *s == Status::Exited(Some(0)));
        wait_for(&h.app.procs[2], |s| *s == Status::Exited(Some(3)));
        wait_for(&h.app.procs[5], |s| *s == Status::Exited(None));
        assert!(matches!(h.app.procs[3].status(), Status::Failed(_)));
        h.app.selected = Some(0);

        for pref in [2u8, 1] {
            apply_theme(&h.ctx, pref);
            h.settle();
            assert!(h.has_text_containing("Running · pid"));
            assert!(h.has_text("Exited · code 0"));
            assert!(h.has_text("Exited · code 3"));
            assert!(h.has_text("Exited · signal"));
            assert!(h.has_text("Stopped"));
            assert!(h.has_text_containing("Failed · "));
            assert!(h.has_text("1/6 running"));
            assert!(h.has_text("sleep 30"));
            assert!(h.has_text("Output  ·  runner"));
            assert!(h.has_text("live"));
        }
    }

    #[test]
    fn log_view_renders_each_stream_and_clears() {
        let _g = lock();
        let mut h = H::of(vec![ent("chatty", "echo hello-out; echo hello-err >&2; sleep 30", "")]);
        h.app.procs[0].start(&h.app.config.entries[0]);
        let p = h.app.procs[0].clone();
        for _ in 0..200 {
            if p.with_logs(|l| l.len()) >= 3 {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        h.settle();
        assert!(h.has_text("OUT") && h.has_text("ERR") && h.has_text("SYS"));
        assert!(h.has_text("hello-out") && h.has_text("hello-err"));
        assert!(h.has_text("stdout") && h.has_text("stderr"));

        h.click(ic::ERASER, 0);
        assert_eq!(p.with_logs(|l| l.len()), 0);
        assert!(!h.has_text("hello-out"));
    }

    #[test]
    fn log_view_without_a_usable_selection_prompts() {
        let _g = lock();
        let mut h = H::of(vec![ent("a", "x", "")]);
        h.app.selected = None;
        h.settle();
        assert!(h.has_text("Select a command to see its output."));
        assert!(!h.has_text("Output  ·  a"));
        h.app.selected = Some(7); // out of range is treated like no selection
        h.frame();
        assert!(h.has_text("Select a command to see its output."));
        h.app.selected = Some(0);
        h.frame();
        assert!(h.has_text("Output  ·  a"));
        assert!(!h.has_text("live"), "no live pill for a stopped command");
    }

    #[test]
    fn grouped_list_shows_headers_and_collapses() {
        let _g = lock();
        let mut h = H::of(vec![ent("web1", "x", "web"), ent("web2", "x", "web"), ent("loose", "x", "")]);
        h.settle();
        assert!(h.has_text("web") && h.has_text("Ungrouped"));
        assert!(h.has_text("0/2 running") && h.has_text("0/1 running"));
        assert!(h.has_text("web1") && h.has_text("loose"));

        // clicking the title collapses the group, again expands it
        h.click("web", 0);
        assert!(h.app.collapsed.contains("web"));
        assert!(!h.has_text("web1") && h.has_text("loose"));
        h.click("web", 0);
        assert!(h.app.collapsed.is_empty());
        assert!(h.has_text("web1"));

        // a single ungrouped bucket has no header at all
        let mut flat = H::of(vec![ent("only", "x", "")]);
        flat.settle();
        assert!(!flat.has_text("Ungrouped"));
        // ...and a lone named group does have one, even when collapse state is stale
        let mut one = H::of(vec![ent("w", "x", "solo")]);
        one.app.collapsed.insert("solo".into());
        one.settle();
        assert!(one.has_text("solo") && !one.has_text("w"));
    }

    // ---------- frames: clicking ----------

    fn fill_editor(h: &mut H, name: &str, command: &str) {
        let ed = h.app.editing.as_mut().expect("editor open");
        ed.entry.name = name.into();
        ed.entry.command = command.into();
    }

    #[test]
    fn add_button_opens_the_editor_and_save_creates_an_entry() {
        let _g = lock();
        let mut h = H::of(vec![]);
        h.settle();
        h.click(&format!("{}  Add", ic::PLUS), 0);
        let ed = h.app.editing.as_ref().expect("Add opens the editor");
        assert!(ed.is_new);
        assert!(h.has_text("Add command"));
        assert!(h.has_text("Runs through your login shell. Output appears when you select it."));

        // type into the real fields: click the hint, then send text
        h.click("db tunnel", 0);
        h.type_text("web");
        h.click("ssh -N -L 5432:db.internal:5432 bastion", 0);
        h.type_text("echo hi");
        h.click("Start automatically when Panidock opens", 0);
        h.click("Restart automatically if it exits unexpectedly", 0);
        {
            let e = &h.app.editing.as_ref().unwrap().entry;
            assert_eq!((e.name.as_str(), e.command.as_str()), ("web", "echo hi"));
            assert!(e.autostart && e.auto_restart);
        }
        h.click("Save", 0);
        assert!(h.app.editing.is_none());
        assert_eq!(names(&h.app), vec!["web"]);
        assert!(h.app.config.entries[0].autostart && h.app.config.entries[0].auto_restart);
        assert_eq!(h.app.selected, Some(0));
        assert!(h.has_text("web") && h.has_text("echo hi"));
    }

    #[test]
    fn save_is_disabled_without_a_command_and_cancel_discards() {
        let _g = lock();
        let mut h = H::of(vec![]);
        menu::push(Action::NewCommand);
        h.settle();
        assert!(h.app.editing.is_some());
        // blank command: Save does nothing
        h.click("Save", 0);
        assert!(h.app.editing.is_some());
        assert!(h.app.config.entries.is_empty());
        fill_editor(&mut h, "x", "ls");
        h.click("Cancel", 0);
        assert!(h.app.editing.is_none());
        assert!(h.app.config.entries.is_empty());
    }

    #[test]
    fn editor_group_picker_fills_the_group_field() {
        let _g = lock();
        let mut h = H::of(vec![ent("first", "x", "alpha"), ent("second", "x", "beta")]);
        menu::push(Action::NewCommand);
        h.settle();
        assert!(h.has_text("Existing"));
        let combo = h.pos("Existing", 0);
        h.click_at(combo);
        let below = |h: &H, label: &str| {
            h.rects(|t| t == label).into_iter().find(|r| r.center().y > combo.y).unwrap_or_else(|| panic!("no {label} below combo")).center()
        };
        let p = below(&h, "beta");
        h.click_at(p);
        assert_eq!(h.app.editing.as_ref().unwrap().entry.group, "beta");
        // re-open: the chosen group is the selected one and another can replace it
        h.click_at(combo);
        let p = below(&h, "alpha");
        h.click_at(p);
        assert_eq!(h.app.editing.as_ref().unwrap().entry.group, "alpha");
    }

    #[test]
    fn top_toggle_starts_everything_then_stops_everything() {
        let _g = lock();
        let mut h = H::of(vec![ent("a", "sleep 30", ""), ent("b", "sleep 30", "")]);
        h.settle();
        h.click(ic::PLAY, 0); // top bar comes first, top to bottom
        assert!(h.app.procs.iter().all(|p| running(&p.status())));
        assert!(h.has_text("2/2 running"));
        assert!(!h.rects(|t| t == ic::PLAY).iter().any(|r| r.center().y < 70.0), "all active: the top toggle is Stop");
        h.click(ic::STOP, 0);
        for p in &h.app.procs {
            wait_for(p, |s| *s == Status::Stopped);
        }
    }

    #[test]
    fn row_buttons_start_restart_and_stop_one_command() {
        let _g = lock();
        let mut h = H::of(vec![ent("a", "sleep 30", ""), ent("b", "sleep 30", "")]);
        h.settle();
        // PLAY order: top bar, row a, row b
        h.click(ic::PLAY, 2);
        assert!(running(&h.app.procs[1].status()));
        assert_eq!(h.app.procs[0].status(), Status::Stopped);
        assert_eq!(h.app.selected, Some(1), "starting a row selects it");

        let pid = pid_of(&h.app.procs[1]);
        // a running row offers Stop and Restart as icon buttons
        h.click(ic::ARROW_CLOCKWISE, 0);
        wait_for(&h.app.procs[1], |s| matches!(s, Status::Running { pid: p, .. } if *p != pid));
        h.click(ic::STOP, 0);
        wait_for(&h.app.procs[1], |s| *s == Status::Stopped);
    }

    #[test]
    fn row_menu_edits_and_deletes() {
        let _g = lock();
        let mut h = H::of(vec![ent("a", "cmd a", ""), ent("b", "cmd b", ""), ent("c", "cmd c", "")]);
        h.app.selected = Some(2);
        h.settle();

        // Edit the middle row through its popup menu
        h.click(ic::DOTS_THREE, 1);
        h.click_ending("  Edit");
        assert_eq!(h.app.editing.as_ref().map(|e| (e.is_new, e.entry.name.clone())), Some((false, "b".to_string())));
        assert!(h.has_text("Edit command"));
        fill_editor(&mut h, "b2", "cmd b2");
        h.click("Save", 0);
        assert_eq!(names(&h.app), vec!["a", "b2", "c"]);
        // using a row's own ⋯ button acts on the row but does not move the selection
        assert_eq!(h.app.selected, Some(2));

        // Delete it: first cancel, then confirm
        h.click(ic::DOTS_THREE, 1);
        h.click_ending("  Delete");
        assert_eq!(h.app.confirm_delete, Some(1));
        assert!(h.has_text("Delete command"));
        assert!(h.has_text("Stop and delete “b2”? This can't be undone."));
        h.click("Cancel", 0);
        assert_eq!(h.app.confirm_delete, None);
        assert_eq!(h.app.config.entries.len(), 3);

        h.click(ic::DOTS_THREE, 1);
        h.click_ending("  Delete");
        h.click("Delete", 0);
        assert_eq!(h.app.confirm_delete, None);
        assert_eq!(names(&h.app), vec!["a", "c"]);
        assert_eq!(h.app.selected, Some(1), "the selected row (c) keeps its selection as it shifts up");
    }

    #[test]
    fn row_menu_restart_restarts_the_command() {
        let _g = lock();
        let mut h = H::of(vec![ent("a", "sleep 30", "")]);
        h.app.procs[0].start(&h.app.config.entries[0]);
        let pid = pid_of(&h.app.procs[0]);
        h.settle();
        h.click(ic::DOTS_THREE, 0);
        h.click_ending("  Restart");
        wait_for(&h.app.procs[0], |s| matches!(s, Status::Running { pid: p, .. } if *p != pid));
    }

    #[test]
    fn clicking_a_row_selects_it() {
        let _g = lock();
        let mut h = H::of(vec![ent("a", "command-a", ""), ent("b", "command-b", "")]);
        h.settle();
        assert_eq!(h.app.selected, Some(0));
        h.click("command-b", 0);
        assert_eq!(h.app.selected, Some(1));
        assert!(h.has_text("Output  ·  b"));
    }

    #[test]
    fn delete_dialog_with_a_stale_index_closes_itself() {
        let _g = lock();
        let mut h = H::of(vec![ent("a", "x", "")]);
        h.app.confirm_delete = Some(5);
        h.frame();
        assert_eq!(h.app.confirm_delete, None);
        assert!(!h.has_text("Delete command"));
    }

    #[test]
    fn group_header_controls() {
        let _g = lock();
        let mut h = H::of(vec![ent("a1", "sleep 30", "alpha"), ent("a2", "sleep 30", "alpha"), ent("b1", "sleep 30", "beta")]);
        h.settle();
        assert!(h.has_text("0/2 running"));
        // PLAY order: top bar, header alpha, a1, a2, header beta, b1
        h.click(ic::PLAY, 1);
        assert!(running(&h.app.procs[0].status()) && running(&h.app.procs[1].status()));
        assert_eq!(h.app.procs[2].status(), Status::Stopped);
        assert!(h.has_text("2/2 running"));

        // the whole group is active, so its header offers Stop
        h.click(ic::STOP, 0);
        wait_for(&h.app.procs[0], |s| *s == Status::Stopped);
        wait_for(&h.app.procs[1], |s| *s == Status::Stopped);

        // Restart all from the header menu starts stopped members
        h.click(ic::DOTS_THREE, 0);
        h.click_ending("  Restart all");
        assert!(running(&h.app.procs[0].status()) && running(&h.app.procs[1].status()));

        // Add command here pre-fills the group
        h.click(ic::DOTS_THREE, 0);
        h.click_ending("  Add command here");
        let ed = h.app.editing.as_ref().unwrap();
        assert!(ed.is_new);
        assert_eq!(ed.entry.group, "alpha");
        h.click("Cancel", 0);
        assert!(h.app.editing.is_none());
    }

    #[test]
    fn rename_group_dialog_renames_or_cancels() {
        let _g = lock();
        let mut h = H::of(vec![ent("a1", "x", "alpha"), ent("b1", "x", "beta")]);
        h.settle();
        h.app.collapsed.insert("alpha".into());
        h.click(ic::DOTS_THREE, 0);
        h.click_ending("  Rename group");
        assert_eq!(h.app.renaming, Some(("alpha".to_string(), "alpha".to_string())));
        assert!(h.has_text("Rename group"));
        assert!(h.has_text("New name for “alpha”"));

        // cancel keeps everything
        h.click("Cancel", 0);
        assert!(h.app.renaming.is_none());
        assert_eq!(h.app.config.entries[0].group, "alpha");

        h.click(ic::DOTS_THREE, 0);
        h.click_ending("  Rename group");
        h.app.renaming.as_mut().unwrap().1 = " gamma ".into();
        h.click("Rename", 0);
        assert!(h.app.renaming.is_none());
        assert_eq!(h.app.config.entries[0].group, "gamma");
        assert!(h.app.collapsed.contains("gamma"));
    }

    #[test]
    fn the_ungrouped_header_menu_has_no_rename() {
        let _g = lock();
        let mut h = H::of(vec![ent("g1", "x", "grp"), ent("loose", "x", "")]);
        h.settle();
        // second header (Ungrouped) menu
        h.click(ic::DOTS_THREE, 2);
        assert!(h.has_text_containing("Add command here"));
        assert!(!h.has_text_containing("Rename group"));
        h.click_ending("  Add command here");
        assert_eq!(h.app.editing.as_ref().unwrap().entry.group, "");
    }

    // ---------- frames: dialogs ----------

    #[test]
    fn about_and_cli_windows_open_and_close() {
        let _g = lock();
        let mut h = H::of(vec![]);
        h.app.show_about = true;
        h.settle();
        assert!(h.has_text("Panidock"));
        assert!(h.has_text(&format!("Version {}", env!("CARGO_PKG_VERSION"))));
        h.click("Close", 0);
        assert!(!h.app.show_about);

        h.app.show_about = true;
        h.settle();
        h.key(Key::Escape);
        assert!(!h.app.show_about, "Escape closes About");

        h.app.show_cli = true;
        h.settle();
        assert!(h.has_text("Command-line usage"));
        assert!(h.has_text("Agents and scripts control this app through the same binary."));
        h.click("Close", 0);
        assert!(!h.app.show_cli);

        h.app.show_cli = true;
        h.settle();
        h.key(Key::Escape);
        assert!(!h.app.show_cli, "Escape closes the CLI help");
    }

    fn start_n(h: &mut H, n: usize) {
        for i in 0..n {
            h.app.procs[i].start(&h.app.config.entries[i]);
        }
    }

    fn many(n: usize) -> Vec<Entry> {
        (0..n).map(|i| ent(&format!("svc{i}"), "sleep 30", "")).collect()
    }

    #[test]
    fn quit_dialog_lists_at_most_six_and_summarises_the_rest() {
        let _g = lock();
        let mut h = H::of(many(8));
        start_n(&mut h, 8);
        h.app.confirm_quit = true;
        h.settle();
        assert!(h.has_text("8 running commands will be stopped."));
        assert!(h.has_text("•  svc5"));
        assert!(!h.has_text("•  svc6"));
        assert!(h.has_text("…and 2 more"));
    }

    #[test]
    fn quit_dialog_cancel_and_escape_keep_the_app_open() {
        let _g = lock();
        let mut h = H::of(many(2));
        start_n(&mut h, 2);
        h.app.confirm_quit = true;
        h.settle();
        assert!(h.has_text("2 running commands will be stopped."));
        assert!(!h.has_text_containing("and 2 more") && !h.has_text_containing("more"));
        h.click("Cancel", 0);
        assert!(!h.app.confirm_quit && !h.app.quit_ok);
        assert!(!h.has_cmd(|c| matches!(c, ViewportCommand::Close)));

        h.app.confirm_quit = true;
        h.settle();
        h.key(Key::Escape);
        assert!(!h.app.confirm_quit);
        assert!(running(&h.app.procs[0].status()), "cancelling leaves commands running");
    }

    #[test]
    fn quit_dialog_confirm_closes_the_window() {
        let _g = lock();
        let mut h = H::of(many(1));
        start_n(&mut h, 1);
        h.app.confirm_quit = true;
        h.settle();
        h.click("Quit", 0);
        assert!(h.app.quit_ok);
        assert!(h.has_cmd(|c| matches!(c, ViewportCommand::Close)));
    }

    #[test]
    fn quit_dialog_disappears_when_nothing_is_running_any_more() {
        let _g = lock();
        let mut h = H::of(many(1));
        h.app.confirm_quit = true;
        h.settle();
        assert!(!h.app.confirm_quit);
        assert!(!h.has_text("Quit Panidock?"));
    }

    // ---------- in-window menu bar ----------

    #[test]
    fn menu_bar_buttons_queue_their_actions() {
        let _g = lock();
        let mut h = H::of(vec![]);
        h.app.config.theme = 2;
        let bar = |a: &mut App, c: &egui::Context| {
            egui::TopBottomPanel::top("menubar").show(c, |ui| a.menu_bar(ui));
        };
        let settle = |h: &mut H| (0..3).for_each(|_| h.run(vec![], bar));
        let click = |h: &mut H, p: Pos2| {
            let b = |pressed| Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            h.run(vec![Event::PointerMoved(p)], bar);
            h.run(vec![b(true)], bar);
            h.run(vec![b(false)], bar);
            settle(h);
        };
        menu::drain();
        settle(&mut h);
        for (title, items) in menu::MENUS {
            for item in *items {
                let Item::Act(action, label) = item else { continue };
                let p = h.pos(title, 0);
                click(&mut h, p);
                let p = h.pos(label, 0);
                click(&mut h, p);
                assert_eq!(menu::drain(), vec![*action], "{title} > {label}");
            }
        }
        menu::drain();
    }

    // =====================================================================
    // Regression tests for the review fixes
    // =====================================================================

    impl H {
        /// Fill colours of every rectangle drawn in the last frame that covers `pt`.
        fn fills_at(&self, pt: Pos2) -> Vec<Color32> {
            fn walk(s: &Shape, pt: Pos2, out: &mut Vec<Color32>) {
                match s {
                    Shape::Rect(r) if r.rect.contains(pt) => out.push(r.fill),
                    Shape::Vec(v) => v.iter().for_each(|s| walk(s, pt, out)),
                    _ => {}
                }
            }
            let mut v = Vec::new();
            self.out.shapes.iter().for_each(|c| walk(&c.shape, pt, &mut v));
            v
        }

        fn last_frame_has(&self, pred: impl Fn(&ViewportCommand) -> bool) -> bool {
            self.out.viewport_output.get(&ViewportId::ROOT).is_some_and(|v| v.commands.iter().any(pred))
        }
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

    fn shared_names(app: &App) -> Vec<String> {
        app.shared.entries.lock().unwrap().iter().map(|(e, _)| e.name.clone()).collect()
    }

    fn write_json(dir: &Path, file: &str, json: &str) -> std::path::PathBuf {
        let path = dir.join(file);
        std::fs::write(&path, json).unwrap();
        path
    }

    // ---------- 1. one editor at a time ----------

    #[test]
    fn a_second_new_command_does_not_discard_the_unsaved_editor() {
        let _g = lock();
        let mut h = H::of(vec![]);
        h.run(vec![], |a, c| a.dispatch(c, Action::NewCommand));
        fill_editor(&mut h, "half-typed", "ssh -N");
        h.run(vec![], |a, c| a.dispatch(c, Action::NewCommand));
        let ed = h.app.editing.as_ref().expect("editor still open");
        assert!(ed.is_new);
        assert_eq!((ed.entry.name.as_str(), ed.entry.command.as_str()), ("half-typed", "ssh -N"));
    }

    #[test]
    fn new_command_does_not_replace_an_edit_of_an_existing_entry() {
        let _g = lock();
        let mut h = H::of(vec![ent("a", "one", "")]);
        h.app.editing = Some(Editing { entry: h.app.config.entries[0].clone(), is_new: false });
        h.run(vec![], |a, c| a.dispatch(c, Action::NewCommand));
        let ed = h.app.editing.as_ref().unwrap();
        assert!(!ed.is_new, "the edit of an existing entry survives");
        assert_eq!(ed.entry.id, 1);
        assert_eq!(ed.entry.name, "a");
    }

    #[test]
    fn new_command_from_the_menu_queue_keeps_the_open_editor_and_works_again_once_closed() {
        let _g = lock();
        menu::drain();
        let mut h = H::of(vec![]);
        menu::push(Action::NewCommand);
        h.settle();
        fill_editor(&mut h, "keep me", "ls");
        menu::push(Action::NewCommand);
        menu::push(Action::NewCommand);
        h.settle();
        assert_eq!(h.app.editing.as_ref().unwrap().entry.name, "keep me");
        h.click("Cancel", 0);
        assert!(h.app.editing.is_none());
        menu::push(Action::NewCommand);
        h.settle();
        let ed = h.app.editing.as_ref().expect("a fresh editor opens once the old one is closed");
        assert!(ed.is_new && ed.entry.name.is_empty());
    }

    // ---------- 2. Start at Login ----------

    #[test]
    fn toggle_login_dispatch_flips_the_state_and_shows_the_message() {
        let _g = lock();
        let _login = LoginGuard::new();
        let mut h = H::of(vec![]);
        assert!(!h.app.login_enabled);

        h.run(vec![], |a, c| a.dispatch(c, Action::ToggleLogin));
        assert!(h.app.login_enabled);
        assert!(crate::login::is_enabled(), "the (sandboxed) login entry was written");
        assert_eq!(h.app.notice.as_ref().unwrap().0, "Panidock will start when you log in");

        h.run(vec![], |a, c| a.dispatch(c, Action::ToggleLogin));
        assert!(!h.app.login_enabled);
        assert!(!crate::login::is_enabled(), "the entry was removed again");
        assert_eq!(h.app.notice.as_ref().unwrap().0, "Panidock will no longer start at login");
    }

    #[test]
    fn toggle_login_from_the_menu_queue_reaches_the_notice_pill() {
        let _g = lock();
        let _login = LoginGuard::new();
        menu::drain();
        let mut h = H::of(vec![]);
        menu::push(Action::ToggleLogin);
        h.settle();
        assert!(h.app.login_enabled);
        assert!(h.has_text("Panidock will start when you log in"));
        menu::push(Action::ToggleLogin);
        h.settle();
        assert!(!h.app.login_enabled);
        assert!(h.has_text("Panidock will no longer start at login"));
    }

    #[test]
    fn toggle_login_follows_the_real_entry_not_the_cached_flag() {
        let _g = lock();
        let _login = LoginGuard::new();
        let mut h = H::of(vec![]);
        // The cache says "on" but the entry is gone (removed by `panidock login off`): the toggle
        // acts on reality and reports it.
        h.app.login_enabled = true;
        h.run(vec![], |a, c| a.dispatch(c, Action::ToggleLogin));
        assert!(h.app.login_enabled);
        assert!(crate::login::is_enabled());
        assert_eq!(h.app.notice.as_ref().unwrap().0, "Panidock will start when you log in");
    }

    #[test]
    fn start_at_login_menu_item_shows_a_check_and_queues_the_toggle() {
        let _g = lock();
        menu::drain();
        let mut h = H::of(vec![]);
        let bar = |a: &mut App, c: &egui::Context| {
            egui::TopBottomPanel::top("menubar").show(c, |ui| a.menu_bar(ui));
        };
        let settle = |h: &mut H| (0..3).for_each(|_| h.run(vec![], bar));
        let click = |h: &mut H, p: Pos2| {
            let b = |pressed| Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            h.run(vec![Event::PointerMoved(p)], bar);
            h.run(vec![b(true)], bar);
            h.run(vec![b(false)], bar);
            settle(h);
        };
        settle(&mut h);
        let file = h.pos("File", 0);
        click(&mut h, file);
        assert!(h.has_text("Start at Login"), "File > Start at Login exists");
        let item = h.pos("Start at Login", 0);
        let check = h.ctx.style().visuals.selection.bg_fill;

        // off: drawn like a plain item; on: drawn as a selected (checked) one, like the theme items
        assert!(!h.fills_at(item).contains(&check), "unchecked while the login entry is off");
        h.app.login_enabled = true;
        settle(&mut h);
        assert!(h.fills_at(item).contains(&check), "checked while the login entry is on");
        h.app.login_enabled = false;
        settle(&mut h);
        assert!(!h.fills_at(item).contains(&check));

        // clicking it queues the action and does not apply it by itself
        menu::drain();
        click(&mut h, item);
        assert_eq!(menu::drain(), vec![Action::ToggleLogin]);
        assert!(!h.app.login_enabled, "only the UI-thread dispatch changes the state");
    }

    #[test]
    fn menus_contain_toggle_login_once_with_a_stable_id() {
        let hits: Vec<(&str, &str)> = menu::MENUS
            .iter()
            .flat_map(|(t, items)| items.iter().map(move |i| (*t, i)))
            .filter_map(|(t, i)| match i {
                Item::Act(Action::ToggleLogin, label) => Some((t, *label)),
                _ => None,
            })
            .collect();
        assert_eq!(hits, vec![("File", "Start at Login")]);
        assert_eq!(Action::ToggleLogin.id(), "toggle-login");
        assert_eq!(Action::from_id("toggle-login"), Some(Action::ToggleLogin));
        assert_eq!(Action::ToggleLogin.theme(), None);
    }

    // ---------- 3. dialogs are modal ----------

    fn open_dialog(h: &mut H, kind: &str) {
        match kind {
            "edit" => h.app.editing = Some(Editing { entry: h.app.config.entries[1].clone(), is_new: false }),
            "new" => h.app.editing = Some(Editing { entry: Entry::default(), is_new: true }),
            "delete" => h.app.confirm_delete = Some(1),
            "rename" => h.app.renaming = Some(("g".into(), "g".into())),
            "about" => h.app.show_about = true,
            "cli" => h.app.show_cli = true,
            "quit" => {
                h.app.procs[2].start(&h.app.config.entries[2]);
                h.app.confirm_quit = true;
            }
            other => panic!("unknown dialog {other}"),
        }
    }

    #[test]
    fn widgets_behind_an_open_dialog_do_not_react() {
        let _g = lock();
        menu::drain();
        for kind in ["edit", "new", "delete", "rename", "about", "cli", "quit"] {
            let mut h = H::of(vec![ent("a", "command-a", "g"), ent("b", "command-b", "g"), ent("c", "sleep 30", "g")]);
            h.settle();
            // positions before the dialog opens; the rows are far from the centred dialog
            let start_a = h.pos(ic::PLAY, 1);
            let cmd_b = h.pos("command-b", 0);
            let top_play = h.pos(ic::PLAY, 0);
            open_dialog(&mut h, kind);
            h.settle();

            h.click_at(start_a);
            h.click_at(top_play);
            h.click_at(cmd_b);
            assert_eq!(h.app.procs[0].status(), Status::Stopped, "{kind}: row Start ignored");
            assert_eq!(h.app.procs[1].status(), Status::Stopped, "{kind}: Start all ignored");
            assert_eq!(h.app.selected, Some(0), "{kind}: row selection ignored");
        }
    }

    #[test]
    fn the_same_clicks_work_once_the_dialog_is_gone() {
        let _g = lock();
        menu::drain();
        let mut h = H::of(vec![ent("a", "command-a", ""), ent("b", "command-b", "")]);
        h.settle();
        let start_b = h.pos(ic::PLAY, 2);
        let cmd_b = h.pos("command-b", 0);
        h.app.editing = Some(Editing { entry: Entry::default(), is_new: true });
        h.settle();
        h.click_at(start_b);
        h.click_at(cmd_b);
        assert_eq!(h.app.procs[1].status(), Status::Stopped);
        assert_eq!(h.app.selected, Some(0));

        h.app.editing = None;
        h.settle();
        h.click_at(cmd_b);
        assert_eq!(h.app.selected, Some(1), "no dialog: the row is selectable again");
        h.click_at(start_b);
        assert!(running(&h.app.procs[1].status()), "no dialog: the row's Start button works again");
    }

    #[test]
    fn a_click_behind_the_edit_dialog_does_not_close_or_change_it() {
        let _g = lock();
        menu::drain();
        let mut h = H::of(vec![ent("a", "command-a", "")]);
        h.settle();
        let row = h.pos("command-a", 0);
        menu::push(Action::NewCommand);
        h.settle();
        fill_editor(&mut h, "typing", "ls -l");
        h.click_at(row);
        h.click_at(Pos2::new(5.0, 700.0)); // on the backdrop, outside the card
        let ed = h.app.editing.as_ref().expect("still open");
        assert_eq!((ed.entry.name.as_str(), ed.entry.command.as_str()), ("typing", "ls -l"));
        assert!(h.has_text("Add command"));
        assert!(h.has_text("Runs through your login shell. Output appears when you select it."), "dialog_title still renders");
    }

    #[test]
    fn dialog_buttons_and_escape_still_work_inside_the_modal() {
        let _g = lock();
        menu::drain();
        let mut h = H::of(vec![ent("a", "sleep 30", "g"), ent("b", "x", "g")]);
        h.settle();

        // about: Close button and Escape
        h.app.show_about = true;
        h.settle();
        assert!(h.has_text("Panidock"));
        h.click("Close", 0);
        assert!(!h.app.show_about);
        h.app.show_about = true;
        h.settle();
        h.key(Key::Escape);
        assert!(!h.app.show_about);

        // cli help
        h.app.show_cli = true;
        h.settle();
        assert!(h.has_text("Command-line usage"));
        h.key(Key::Escape);
        assert!(!h.app.show_cli);

        // delete: Cancel keeps, Delete removes
        h.app.confirm_delete = Some(1);
        h.settle();
        assert!(h.has_text("Delete command"));
        h.click("Cancel", 0);
        assert_eq!((h.app.confirm_delete, h.app.config.entries.len()), (None, 2));
        h.app.confirm_delete = Some(1);
        h.settle();
        h.click("Delete", 0);
        assert_eq!(names(&h.app), vec!["a"]);

        // rename: Cancel keeps, Rename applies
        h.app.renaming = Some(("g".into(), "h".into()));
        h.settle();
        assert!(h.has_text("New name for “g”"));
        h.click("Cancel", 0);
        assert_eq!(h.app.config.entries[0].group, "g");
        h.app.renaming = Some(("g".into(), "h".into()));
        h.settle();
        h.click("Rename", 0);
        assert_eq!(h.app.config.entries[0].group, "h");

        // quit: Cancel and Escape keep the app open
        h.app.procs[0].start(&h.app.config.entries[0]);
        h.app.confirm_quit = true;
        h.settle();
        assert!(h.has_text("Quit Panidock?"));
        h.click("Cancel", 0);
        assert!(!h.app.confirm_quit && !h.app.quit_ok);
        h.app.confirm_quit = true;
        h.settle();
        h.key(Key::Escape);
        assert!(!h.app.confirm_quit && !h.app.quit_ok);
        assert!(!h.has_cmd(|c| matches!(c, ViewportCommand::Close)));
    }

    // ---------- 4. quit with nothing left to ask about ----------

    #[test]
    fn a_pending_quit_with_no_active_command_closes_instead_of_being_swallowed() {
        let _g = lock();
        let mut h = H::of(many(2)); // nothing started
        h.app.confirm_quit = true;
        h.frame();
        assert!(!h.app.confirm_quit);
        assert!(h.app.quit_ok, "the quit is remembered so the follow-up close request goes through");
        assert!(h.last_frame_has(|c| matches!(c, ViewportCommand::Close)), "Close sent in that very frame");
        assert!(!h.has_text("Quit Panidock?"), "no dialog flashes up");
    }

    #[test]
    fn quit_for_a_deleted_command_that_is_still_dying_closes_the_window() {
        let _g = lock();
        let mut h = H::of(vec![ent("gone", "sleep 30", "")]);
        h.app.procs[0].start(&h.app.config.entries[0]);
        let dying = h.app.procs[0].clone();
        assert!(running(&dying.status()));
        h.app.delete(0); // the row is gone; the process is still being stopped
        // what the macOS terminate hook does while `is_active` is still true somewhere
        h.app.confirm_quit = true;
        h.frame();
        assert!(h.app.quit_ok);
        assert!(h.last_frame_has(|c| matches!(c, ViewportCommand::Close)));
        wait_for(&dying, |s| *s == Status::Stopped);
    }

    #[test]
    fn a_pending_quit_with_active_commands_asks_and_never_closes_by_itself() {
        let _g = lock();
        let mut h = H::of(many(2));
        start_n(&mut h, 1);
        h.app.confirm_quit = true;
        h.settle();
        assert!(h.has_text("Quit Panidock?"));
        assert!(h.has_text("1 running command will be stopped."));
        assert!(h.has_text("•  svc0") && !h.has_text("•  svc1"));
        assert!(!h.app.quit_ok);
        assert!(!h.has_cmd(|c| matches!(c, ViewportCommand::Close)));

        h.key(Key::Escape);
        assert!(!h.app.confirm_quit && !h.app.quit_ok);
        assert!(!h.has_cmd(|c| matches!(c, ViewportCommand::Close)));
        assert!(running(&h.app.procs[0].status()));

        // Cancel the same way
        h.app.confirm_quit = true;
        h.settle();
        h.click("Cancel", 0);
        assert!(!h.app.confirm_quit && !h.app.quit_ok);
        assert!(!h.has_cmd(|c| matches!(c, ViewportCommand::Close)));
    }

    // ---------- 5. import ----------

    #[test]
    fn import_turns_off_autostart_and_auto_restart_and_says_so() {
        let dir = temp_dir("import-clear");
        let store = dir.join("c.json");
        let mut app = App::for_test(Config::default().with_store(store.clone()));
        let file = write_json(
            &dir,
            "in.json",
            r#"[{"name":"risky","command":"cmd risky","autostart":true,"auto_restart":true},
                {"name":"calm","command":"cmd calm"}]"#,
        );
        app.import_from(&file);
        assert_eq!(
            app.notice.as_ref().unwrap().0,
            "Imported 2, skipped 0 duplicates; start-on-open and auto-restart are off for 1"
        );
        assert!(app.config.entries.iter().all(|e| !e.autostart && !e.auto_restart));
        assert!(app.procs.iter().all(|p| p.status() == Status::Stopped), "nothing was started");
        let saved = Config::load_from([store]);
        assert!(saved.entries.iter().all(|e| !e.autostart && !e.auto_restart), "the saved copy is clean too");
    }

    #[test]
    fn import_counts_each_entry_once_whichever_flag_it_had() {
        let dir = temp_dir("import-count");
        let mut app = app_of(vec![]);
        let file = write_json(
            &dir,
            "in.json",
            r#"{"version":1,"entries":[
                {"name":"a","command":"c1","autostart":true},
                {"name":"b","command":"c2","auto_restart":true},
                {"name":"c","command":"c3","autostart":true,"auto_restart":true},
                {"name":"d","command":"c4"}]}"#,
        );
        app.import_from(&file);
        assert_eq!(
            app.notice.as_ref().unwrap().0,
            "Imported 4, skipped 0 duplicates; start-on-open and auto-restart are off for 3"
        );
    }

    #[test]
    fn import_without_flagged_entries_has_no_autostart_suffix() {
        let dir = temp_dir("import-nosuffix");
        let mut app = app_of(vec![]);
        let file = write_json(&dir, "in.json", r#"[{"name":"a","command":"c1"},{"name":"b","command":"c2"}]"#);
        app.import_from(&file);
        let msg = &app.notice.as_ref().unwrap().0;
        assert_eq!(msg, "Imported 2, skipped 0 duplicates");
        assert!(!msg.contains("auto-restart"));
    }

    #[test]
    fn import_detects_duplicates_on_the_cleaned_names_and_groups() {
        let dir = temp_dir("import-clean-dup");
        let mut app = app_of(vec![ent("a", "cmd a", " web ")]);
        let file = write_json(
            &dir,
            "in.json",
            r#"[{"name":" a\u0007 ","command":"cmd a","group":"\tweb\n"}]"#,
        );
        app.import_from(&file);
        assert_eq!(app.config.entries.len(), 1, "the same command with sloppy name/group is a duplicate");
        assert_eq!(app.notice.as_ref().unwrap().0, "Imported 0, skipped 1 duplicate");
    }

    #[test]
    fn import_cleans_control_characters_from_names_and_groups() {
        let dir = temp_dir("import-clean");
        let mut app = app_of(vec![]);
        let file = write_json(
            &dir,
            "in.json",
            r#"[{"name":"\u001b[31mred\u0007\n","command":"cmd 1","group":"  g\u0000r\tp "},
                {"name":"\u0007\n","command":"ssh host","group":"\u001b"}]"#,
        );
        app.import_from(&file);
        assert_eq!(names(&app), vec!["[31mred", "ssh"], "a name that is only control characters falls back to the command");
        assert_eq!(app.config.entries[0].group, "grp");
        assert_eq!(app.config.entries[1].group, "", "a group of only control characters is ungrouped");
        assert!(app.config.entries.iter().all(|e| !e.name.chars().any(char::is_control) && !e.group.chars().any(char::is_control)));
    }

    // ---------- 6. export file name ----------

    #[test]
    fn export_file_name_sanitises_hostile_group_names() {
        let f = |g: &str| App::export_file_name(Some(g));
        assert_eq!(f("a/b"), "panidock-a-b.json");
        assert_eq!(f("..\\x"), "panidock----x.json");
        assert_eq!(f("x\ny"), "panidock-x-y.json");
        assert_eq!(f("ünï code"), "panidock-ünï code.json");
        assert_eq!(f("keep-this_one 2"), "panidock-keep-this_one 2.json");
        assert_eq!(f("  padded  "), "panidock-padded.json", "the result is trimmed");
        assert_eq!(f("a:b*c?d\"e<f>g|h"), "panidock-a-b-c-d-e-f-g-h.json");
        assert_eq!(f("tab\there\0nul"), "panidock-tab-here-nul.json");
        // unchanged cases
        assert_eq!(App::export_file_name(None), "panidock-commands.json");
        assert_eq!(App::export_file_name(Some("")), "panidock-commands.json");
    }

    #[test]
    fn export_file_name_is_always_a_single_path_component() {
        for g in ["../../etc/passwd", "/abs/path", "C:\\Windows\\x", "a/../b", "..", ".", "~/x", "x\r\ny", "\u{202e}rtl"] {
            let n = App::export_file_name(Some(g));
            assert!(n.starts_with("panidock-") && n.ends_with(".json"), "{g:?} -> {n:?}");
            assert!(!n.contains('/') && !n.contains('\\'), "{g:?} -> {n:?}");
            assert!(!n.chars().any(char::is_control), "{g:?} -> {n:?}");
            assert_eq!(Path::new(&n).file_name().and_then(|s| s.to_str()), Some(n.as_str()), "{g:?} -> {n:?}");
        }
    }

    // ---------- 7. commit_edit / rename_group clean labels ----------

    #[test]
    fn commit_edit_strips_control_characters_from_name_and_group() {
        let mut app = app_of(vec![]);
        app.editing = Some(Editing {
            entry: Entry { name: "\u{1b}[31mbeta\u{7} \n".into(), command: "x".into(), group: " gr\u{7}p\n".into(), ..Default::default() },
            is_new: true,
        });
        app.commit_edit();
        assert_eq!(app.config.entries[0].name, "[31mbeta");
        assert_eq!(app.config.entries[0].group, "grp");

        // a name that is nothing but control characters is derived from the command
        app.editing = Some(Editing { entry: ent("\u{7}\t\n", "  npm run dev", ""), is_new: true });
        app.commit_edit();
        assert_eq!(app.config.entries[1].name, "npm");

        // editing an existing entry cleans it the same way
        let mut e = app.config.entries[0].clone();
        e.name = "re\u{0}named".into();
        e.group = "\u{1}".into();
        app.editing = Some(Editing { entry: e, is_new: false });
        app.commit_edit();
        assert_eq!((app.config.entries[0].name.as_str(), app.config.entries[0].group.as_str()), ("renamed", ""));
    }

    #[test]
    fn commit_edit_expands_the_group_the_entry_lands_in() {
        let _g = lock();
        menu::drain();
        let mut h = H::of(vec![ent("alpha", "x", "grp"), ent("loose", "x", "")]);
        h.app.collapsed.insert("grp".into());
        h.app.collapsed.insert("other".into());
        h.settle();
        assert!(!h.has_text("alpha"), "collapsed group hides its rows");

        // a new entry added to the collapsed group is visible (group text needs cleaning to match)
        h.app.editing = Some(Editing { entry: ent("beta", "y", " gr\u{7}p\n"), is_new: true });
        h.app.commit_edit();
        assert!(!h.app.collapsed.contains("grp"));
        assert!(h.app.collapsed.contains("other"), "other collapsed groups are untouched");
        h.settle();
        assert!(h.has_text("alpha") && h.has_text("beta"));

        // moving an existing entry into a collapsed group does too
        h.app.collapsed.insert("grp2".into());
        let mut e = h.app.config.entries[1].clone(); // "loose"
        e.group = "grp2".into();
        h.app.editing = Some(Editing { entry: e, is_new: false });
        h.app.commit_edit();
        assert!(!h.app.collapsed.contains("grp2"));
        h.settle();
        assert!(h.has_text("loose"));
    }

    #[test]
    fn commit_edit_with_an_ungrouped_entry_leaves_collapsed_groups_alone() {
        let mut app = app_of(vec![ent("a", "x", "grp")]);
        app.collapsed.insert("grp".into());
        app.editing = Some(Editing { entry: ent("n", "y", ""), is_new: true });
        app.commit_edit();
        assert!(app.collapsed.contains("grp"));
    }

    #[test]
    fn rename_group_cleans_the_new_name() {
        let mut app = app_of(vec![ent("a", "x", "old"), ent("b", "x", "keep")]);
        app.collapsed.insert("old".into());
        app.rename_group("old", " ne\u{1}w\n\t");
        assert_eq!(app.config.entries[0].group, "new");
        assert_eq!(app.config.entries[1].group, "keep");
        assert!(app.collapsed.contains("new") && !app.collapsed.contains("old"));

        // only control characters: the entries become ungrouped
        app.rename_group("new", "\u{7}\u{1b}");
        assert_eq!(app.config.entries[0].group, "");
        assert!(app.collapsed.contains(""));
    }

    // ---------- 8. control channel sees mutations immediately ----------

    #[test]
    fn every_mutation_publishes_entries_to_the_control_channel_without_a_frame() {
        let _g = lock();
        let dir = temp_dir("publish");
        let mut h = H::new(App::for_test(cfg(vec![ent("a", "sleep 30", ""), ent("b", "sleep 30", "g")]).with_store(dir.join("c.json"))));
        h.app.publish_entries();
        assert_eq!(shared_names(&h.app), vec!["a", "b"]);

        // commit_edit: new entry
        h.app.editing = Some(Editing { entry: ent("c", "run c", ""), is_new: true });
        h.app.commit_edit();
        assert_eq!(shared_names(&h.app), vec!["a", "b", "c"]);

        // commit_edit: changed command of an existing entry
        let mut e = h.app.config.entries[0].clone();
        e.command = "run a --new".into();
        h.app.editing = Some(Editing { entry: e, is_new: false });
        h.app.commit_edit();
        assert_eq!(h.app.shared.entries.lock().unwrap()[0].0.command, "run a --new", "an agent must not run the old command");

        // rename_group
        h.app.rename_group("g", "h");
        assert_eq!(h.app.shared.entries.lock().unwrap()[1].0.group, "h");

        // import_from
        let file = write_json(&dir, "in.json", r#"[{"name":"imp","command":"run imp"}]"#);
        h.app.import_from(&file);
        assert_eq!(shared_names(&h.app), vec!["a", "b", "c", "imp"]);

        // delete: the deleted entry is gone at once and the rest keep their own Proc
        h.app.delete(0);
        assert_eq!(shared_names(&h.app), vec!["b", "c", "imp"]);
        h.app.procs[0].start(&h.app.config.entries[0]);
        let shared_b = h.app.shared.entries.lock().unwrap()[0].1.clone();
        assert!(running(&shared_b.status()), "the published Proc is the one of the same row");
        assert_eq!(h.app.shared.entries.lock().unwrap()[1].1.status(), Status::Stopped);
    }

    #[test]
    fn a_stale_edit_still_leaves_the_published_entries_consistent() {
        let mut app = app_of(vec![ent("a", "one", "")]);
        app.editing = Some(Editing { entry: Entry { id: 99, ..ent("ghost", "boo", "") }, is_new: false });
        app.commit_edit();
        assert_eq!(shared_names(&app), vec!["a"]);
    }

    #[test]
    fn delete_of_the_last_entry_publishes_an_empty_list() {
        let mut app = app_of(vec![ent("only", "x", "")]);
        app.publish_entries();
        assert_eq!(shared_names(&app), vec!["only"]);
        app.delete(0);
        assert!(app.shared.entries.lock().unwrap().is_empty());
    }

    // ---------- 10. log view stress ----------

    #[test]
    fn log_view_renders_a_full_buffer_of_mixed_streams_without_drawing_every_row() {
        let _g = lock();
        menu::drain();
        let script = r#"awk 'BEGIN{for(i=0;i<2100;i++){m=i%4; if(m==0){print "out-" i} else if(m==1){print "\033[31merr-" i "\033[0m" > "/dev/stderr"} else if(m==2){s="long-" i " "; for(j=0;j<300;j++) s=s "0123456789"; print s} else {print "\033[1;38;5;196mansi\033[0m " i}}; print "stress-done"}'; sleep 30"#;
        let mut h = H::of(vec![ent("flood", script, "")]);
        h.app.procs[0].start(&h.app.config.entries[0]);
        let p = h.app.procs[0].clone();
        for _ in 0..400 {
            if p.with_logs(|l| l.iter().any(|x| x.text == "stress-done")) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(p.with_logs(|l| l.iter().any(|x| x.text == "stress-done")), "the flood did not finish");
        std::thread::sleep(Duration::from_millis(300)); // let the stderr thread drain too
        let total = p.with_logs(|l| l.len());
        assert_eq!(total, 2000, "the log is capped");
        let (outs, errs) = p.with_logs(|l| {
            (l.iter().filter(|x| x.stream == Stream::Out).count(), l.iter().filter(|x| x.stream == Stream::Err).count())
        });
        assert!(outs > 0 && errs > 0, "both streams are in the buffer: out {outs}, err {errs}");

        for pref in [2u8, 1] {
            apply_theme(&h.ctx, pref);
            h.settle();
            let drawn = h.rects(|t| t == "OUT" || t == "ERR" || t == "SYS").len();
            assert!(drawn >= 3, "some rows are shown ({drawn})");
            assert!(drawn <= 40, "only the visible rows are laid out, not {drawn} of {total}");
            assert!(h.has_text("Output  ·  flood"));
        }

        // clearing while the full view is on screen is fine too
        h.click(ic::ERASER, 0);
        assert_eq!(p.with_logs(|l| l.len()), 0);
        assert!(h.rects(|t| t == "OUT" || t == "ERR").is_empty());
    }
}
