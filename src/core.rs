//! UI-independent application state and behaviour. A front-end owns a `Core`, forwards user
//! intent to it, draws what it holds and carries out the `Effect`s it returns.

use crate::agent;
use crate::ctl;
use crate::menu::Action;
use crate::model::{Appearance, Config, Entry, env_text, parse_env};
use crate::runner::{Proc, Status};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a notice stays visible.
const NOTICE_SECS: u64 = 8;

/// Something only a front-end can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Close the window; the app is quitting.
    Close,
    /// Bring the window to the front.
    Focus,
    /// Apply the theme preference (0 system, 1 light, 2 dark).
    ApplyTheme(u8),
}

/// The command editor's draft.
pub struct Editing {
    pub entry: Entry,
    pub is_new: bool,
    /// The command's own variables as typed: `KEY=value` lines.
    pub env_text: String,
    /// Why the draft cannot be saved yet.
    pub error: Option<String>,
}

impl Editing {
    pub fn new(entry: Entry, is_new: bool) -> Self {
        let env_text = env_text(&entry.env);
        Editing { entry, is_new, env_text, error: None }
    }
}

/// Whose variables the environment dialog edits.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum EnvScope {
    /// Every command.
    All,
    /// Every command in this group ("" is the ungrouped bucket).
    Group(String),
}

/// The environment dialog's draft.
pub struct EnvEdit {
    pub scope: EnvScope,
    pub text: String,
    pub error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GroupAct {
    Start,
    Stop,
    Restart,
}

/// What a click in the command list asks for. Front-ends collect these while drawing and hand
/// them to [`Core::act`] afterwards, so drawing never changes the state it is reading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    Select(usize),
    Start(usize),
    Stop(usize),
    Restart(usize),
    Edit(usize),
    Delete(usize),
    Group(GroupAct, String),
    /// Open the environment dialog for a group.
    GroupEnv(String),
    /// Collapse or expand a group.
    Toggle(String),
    RenameGroup(String),
    AddTo(String),
    ExportGroup(String),
}

/// Coarse state of a command, for choosing a color.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StatusKind {
    Idle,
    Good,
    Busy,
    Bad,
}

/// The badge text for a status and what kind of status it is.
pub fn status_label(status: &Status) -> (StatusKind, String) {
    match status {
        Status::Stopped => (StatusKind::Idle, "Stopped".into()),
        Status::Running { pid, since } => {
            (StatusKind::Good, format!("Running · pid {pid} · {}", fmt_duration(since.elapsed())))
        }
        Status::Stopping => (StatusKind::Busy, "Stopping".into()),
        Status::Restarting => (StatusKind::Busy, "Restarting".into()),
        Status::Exited(Some(0)) => (StatusKind::Idle, "Exited · code 0".into()),
        Status::Exited(Some(c)) => (StatusKind::Bad, format!("Exited · code {c}")),
        Status::Exited(None) => (StatusKind::Bad, "Exited · signal".into()),
        Status::Failed(e) => {
            let short: String = e.chars().take(48).collect();
            (StatusKind::Bad, format!("Failed · {short}"))
        }
    }
}

pub fn fmt_duration(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m {}s", s / 60, s % 60),
        _ => format!("{}h {}m", s / 3600, (s % 3600) / 60),
    }
}

pub struct Core {
    pub config: Config,
    pub procs: Vec<Proc>,
    pub selected: Option<usize>,
    pub editing: Option<Editing>,
    pub env_edit: Option<EnvEdit>,
    pub confirm_delete: Option<usize>,
    pub collapsed: HashSet<String>,
    pub renaming: Option<(String, String)>,
    pub notice: Option<(String, Instant)>,
    pub shared: Arc<ctl::Shared>,
    pub confirm_quit: bool,
    pub show_about: bool,
    pub show_cli: bool,
    pub show_settings: bool,
    /// Set once the user confirmed, so the follow-up close request goes through.
    pub quit_ok: bool,
    /// Whether the OS login entry exists (cached; checked at start and on every toggle).
    pub login_enabled: bool,
    /// Whether `~/.local/bin/panidock` links to this binary.
    pub cli_installed: bool,
    /// Whether the Claude Code skill we wrote is in place.
    pub skill_installed: bool,
    /// The background install of the command, until it reports back.
    cli_job: Option<std::sync::mpsc::Receiver<(bool, String)>>,
}

impl Core {
    /// Load the saved commands, start the auto-start ones and open the control channel.
    /// `wake` is called whenever another thread changed something worth redrawing.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let mut config = Config::load();
        let procs: Vec<Proc> = config.entries.iter().map(|_| Proc::new()).collect();
        for (i, p) in procs.iter().enumerate() {
            if config.entries[i].autostart {
                p.start(&config.effective(i));
            }
        }
        let shared = Arc::new(ctl::Shared::default());
        if let Err(e) = ctl::serve(shared.clone(), ctl::info_path(), wake) {
            eprintln!("panidock: control channel unavailable: {e}");
        }
        // The Claude Code skill is never installed from here: only the user does that, through
        // the Agent menu or `panidock setup`.
        let notice = config.take_warning().map(|m| (m, Instant::now()));
        let mut core = Core::with_config(config, procs, shared);
        core.notice = notice;
        core.login_enabled = crate::login::is_enabled();
        core.cli_installed = crate::clilink::is_installed();
        core.skill_installed = agent::is_installed();
        core
    }

    /// Whether the command is being installed, so the window should keep asking for frames.
    pub fn cli_busy(&self) -> bool {
        self.cli_job.is_some()
    }

    /// Take the result of the background install, if it has finished.
    pub fn poll_cli(&mut self) {
        let Some(rx) = &self.cli_job else { return };
        match rx.try_recv() {
            Ok((installed, msg)) => {
                self.cli_job = None;
                self.cli_installed = installed;
                self.say(msg);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.cli_job = None;
                self.cli_installed = crate::clilink::is_installed();
            }
        }
    }

    /// A `Core` with the same state as `new` but no disk, network or control-channel access.
    #[cfg(test)]
    pub(crate) fn for_test(config: Config) -> Self {
        let procs: Vec<Proc> = config.entries.iter().map(|_| Proc::new()).collect();
        Core::with_config(config, procs, Arc::new(ctl::Shared::default()))
    }

    fn with_config(config: Config, procs: Vec<Proc>, shared: Arc<ctl::Shared>) -> Self {
        let selected = if config.entries.is_empty() { None } else { Some(0) };
        Core {
            login_enabled: false,
            cli_installed: false,
            skill_installed: false,
            cli_job: None,
            notice: None,
            shared,
            confirm_quit: false,
            show_about: false,
            show_cli: false,
            show_settings: false,
            quit_ok: false,
            config,
            procs,
            selected,
            editing: None,
            env_edit: None,
            confirm_delete: None,
            collapsed: HashSet::new(),
            renaming: None,
        }
    }

    pub fn commit_edit(&mut self) {
        let Some(mut draft) = self.editing.take() else { return };
        match parse_env(&draft.env_text) {
            Ok(env) => draft.entry.env = env,
            Err(e) => {
                // Stay in the editor so nothing typed is lost.
                draft.error = Some(e);
                self.editing = Some(draft);
                return;
            }
        }
        let Editing { mut entry, is_new, .. } = draft;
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
        self.config.prune_group_env();
        self.config.save();
        self.publish_entries();
    }

    /// Mirror entries to the control channel and surface what agents did.
    pub fn sync_control(&mut self) {
        self.publish_entries();
        let notices: Vec<String> = std::mem::take(&mut *self.shared.notices.lock().unwrap_or_else(|e| e.into_inner()));
        if let Some(last) = notices.into_iter().last() {
            self.say(last);
        }
    }

    /// Make the control channel see the current entries right away; a CLI `start` between an
    /// edit and the next frame must not run the old command or a deleted entry.
    pub fn publish_entries(&self) {
        *self.shared.entries.lock().unwrap_or_else(|e| e.into_inner()) =
            (0..self.config.entries.len().min(self.procs.len()))
                .map(|i| (self.config.effective(i), self.procs[i].clone()))
                .collect();
    }

    pub fn say(&mut self, msg: impl Into<String>) {
        self.notice = Some((msg.into(), Instant::now()));
    }

    /// Drop the notice once it has been visible long enough.
    pub fn expire_notice(&mut self) {
        if self.notice.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(NOTICE_SECS)) {
            self.notice = None;
        }
    }

    #[cfg(test)]
    pub fn notice_text(&self) -> Option<&str> {
        self.notice.as_ref().map(|(m, _)| m.as_str())
    }

    pub fn group_indices(&self, group: &str) -> Vec<usize> {
        (0..self.config.entries.len()).filter(|&i| self.config.entries[i].group.trim() == group).collect()
    }

    pub fn group_apply(&mut self, group: &str, act: GroupAct) {
        for i in self.group_indices(group) {
            let e = self.config.effective(i);
            match act {
                GroupAct::Start => self.procs[i].start(&e),
                GroupAct::Stop => self.procs[i].stop(),
                GroupAct::Restart => self.procs[i].restart(&e),
            }
        }
    }

    pub fn all_apply(&mut self, act: GroupAct) {
        for (i, pr) in self.procs.iter().enumerate() {
            let e = self.config.effective(i);
            match act {
                GroupAct::Start => pr.start(&e),
                GroupAct::Stop => pr.stop(),
                GroupAct::Restart => pr.restart(&e),
            }
        }
    }

    pub fn rename_group(&mut self, old: &str, new: &str) {
        let new = crate::model::clean_label(new);
        for e in self.config.entries.iter_mut().filter(|e| e.group.trim() == old) {
            e.group = new.clone();
        }
        if self.collapsed.remove(old) {
            self.collapsed.insert(new.clone());
        }
        self.config.rename_group_env(old, &new);
        self.config.prune_group_env();
        self.config.save();
        self.publish_entries();
    }

    /// Default file name offered by the export dialog.
    pub fn export_file_name(group: Option<&str>) -> String {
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
    pub fn export(&mut self, group: Option<&str>) {
        let Some(path) = rfd::FileDialog::new()
            .set_file_name(Self::export_file_name(group))
            .add_filter("JSON", &["json"])
            .save_file()
        else {
            return;
        };
        self.export_to(&path, group);
    }

    pub fn export_to(&mut self, path: &Path, group: Option<&str>) {
        let entries: Vec<&Entry> =
            self.config.entries.iter().filter(|e| group.is_none_or(|g| e.group.trim() == g)).collect();
        let count = entries.len();
        let has_env = entries.iter().any(|e| !e.env.is_empty());
        let json = crate::model::export_json(entries);
        match std::fs::write(path, json) {
            Ok(()) => {
                let note = if has_env { "; includes the commands' own environment variables" } else { "" };
                self.say(format!("Exported {count} to {}{note}", path.display()))
            }
            Err(e) => self.say(format!("Export failed: {e}")),
        }
    }

    /// Ask which file to load, then import it.
    pub fn import(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file() else { return };
        self.import_from(&path);
    }

    pub fn import_from(&mut self, path: &Path) {
        let parsed = std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|t| crate::model::import_json_counted(&t));
        let (incoming, cleared) = match parsed {
            Ok(v) => v,
            Err(e) => return self.say(format!("Import failed: {e}")),
        };
        let (mut added, mut skipped, mut with_env) = (0, 0, 0);
        for mut e in incoming {
            let dup = self
                .config
                .entries
                .iter()
                .any(|x| x.name == e.name && x.command == e.command && x.cwd == e.cwd && x.group.trim() == e.group);
            if dup {
                skipped += 1;
                continue;
            }
            e.id = self.config.new_id();
            with_env += usize::from(!e.env.is_empty());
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
        if with_env > 0 {
            msg.push_str(&format!("; {with_env} set environment variables, check them before starting"));
        }
        self.say(msg);
    }

    pub fn delete(&mut self, idx: usize) {
        self.procs[idx].stop();
        self.config.entries.remove(idx);
        self.procs.remove(idx);
        self.selected = match self.selected {
            _ if self.config.entries.is_empty() => None,
            Some(s) if s >= idx => Some(s.saturating_sub(1).min(self.config.entries.len() - 1)),
            other => other,
        };
        self.config.prune_group_env();
        self.config.save();
        self.publish_entries();
    }

    /// Keep the appearance the settings dialog changed: put it in range and write it down.
    pub fn appearance_changed(&mut self) {
        self.config.appearance = std::mem::take(&mut self.config.appearance).sanitized();
        self.config.save();
    }

    /// Back to the default look (the light/dark choice is kept).
    pub fn reset_appearance(&mut self) {
        self.config.appearance = Appearance::default();
        self.config.save();
    }

    /// Open the environment dialog with the current variables of `scope`.
    pub fn open_env(&mut self, scope: EnvScope) {
        let current = match &scope {
            EnvScope::All => Some(&self.config.env),
            EnvScope::Group(g) => self.config.group_env.get(g),
        };
        let text = current.map(env_text).unwrap_or_default();
        self.env_edit = Some(EnvEdit { scope, text, error: None });
    }

    /// Store the dialog's variables. Stays open with the reason when the text is not valid.
    pub fn save_env(&mut self) {
        let Some(mut draft) = self.env_edit.take() else { return };
        let env = match parse_env(&draft.text) {
            Ok(env) => env,
            Err(e) => {
                draft.error = Some(e);
                self.env_edit = Some(draft);
                return;
            }
        };
        match draft.scope {
            EnvScope::All => self.config.env = env,
            EnvScope::Group(g) => self.config.set_group_env(&g, env),
        }
        self.config.save();
        self.publish_entries();
        let tail = if self.any_active() { "; running commands pick it up when they restart" } else { "" };
        self.say(format!("Environment saved{tail}"));
    }

    pub fn cancel_env(&mut self) {
        self.env_edit = None;
    }

    /// Carry out one click from the command list.
    pub fn act(&mut self, act: Act) {
        match act {
            Act::Select(i) if i < self.procs.len() => self.selected = Some(i),
            Act::Start(i) if i < self.procs.len() => {
                self.selected = Some(i);
                self.procs[i].start(&self.config.effective(i));
            }
            Act::Stop(i) if i < self.procs.len() => self.procs[i].stop(),
            Act::Restart(i) if i < self.procs.len() => {
                self.selected = Some(i);
                self.procs[i].restart(&self.config.effective(i));
            }
            Act::Edit(i) if i < self.procs.len() => {
                self.editing = Some(Editing::new(self.config.entries[i].clone(), false));
            }
            Act::Delete(i) if i < self.procs.len() => self.confirm_delete = Some(i),
            Act::Select(_) | Act::Start(_) | Act::Stop(_) | Act::Restart(_) | Act::Edit(_) | Act::Delete(_) => {}
            Act::Group(a, g) => self.group_apply(&g, a),
            Act::Toggle(g) => {
                if !self.collapsed.remove(&g) {
                    self.collapsed.insert(g);
                }
            }
            Act::RenameGroup(g) => self.renaming = Some((g.clone(), g)),
            Act::AddTo(g) => {
                self.editing = Some(Editing::new(Entry { group: g, ..Default::default() }, true));
            }
            Act::GroupEnv(g) if self.env_edit.is_none() => self.open_env(EnvScope::Group(g)),
            Act::GroupEnv(_) => {}
            Act::ExportGroup(g) => self.export(Some(&g)),
        }
    }

    /// Carry out a menu or shortcut action; the returned effects are for the front-end.
    pub fn dispatch(&mut self, action: Action) -> Vec<Effect> {
        let mut effects = Vec::new();
        match action {
            // One editor at a time: a second "new" must not throw away what is being typed.
            Action::NewCommand if self.editing.is_none() => self.editing = Some(Editing::new(Entry::default(), true)),
            Action::EditEnv if self.env_edit.is_none() => self.open_env(EnvScope::All),
            Action::EditEnv => {}
            Action::Settings => {
                self.show_settings = true;
                // They may have changed from the command line (`panidock setup`, `panidock link`).
                if self.cli_job.is_none() {
                    self.cli_installed = crate::clilink::is_installed();
                }
                self.skill_installed = agent::is_installed();
            }
            Action::NewCommand => {}
            Action::ToggleLogin => {
                let (enabled, msg) = crate::login::toggle();
                self.login_enabled = enabled;
                self.say(msg);
            }
            // One switch. Asking the login shell for its PATH takes seconds, so installing runs on
            // its own thread; the switch shows the new state at once and `poll_cli` corrects it.
            Action::ToggleCli if self.cli_job.is_some() => {}
            Action::ToggleCli if crate::clilink::is_installed() => {
                let (installed, msg) = crate::clilink::remove_message();
                self.cli_installed = installed;
                self.say(msg);
            }
            Action::ToggleCli => {
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(crate::clilink::install_message());
                });
                self.cli_job = Some(rx);
                self.cli_installed = true;
            }
            Action::Import => self.import(),
            Action::ExportAll => self.export(None),
            Action::StartAll => self.all_apply(GroupAct::Start),
            Action::StopAll => self.all_apply(GroupAct::Stop),
            Action::RestartAll => self.all_apply(GroupAct::Restart),
            Action::ThemeSystem | Action::ThemeLight | Action::ThemeDark => {
                self.config.theme = action.theme().unwrap_or(0);
                effects.push(Effect::ApplyTheme(self.config.theme));
                self.config.save();
            }
            // One switch that acts on what is on disk, so it stays right when `panidock setup`
            // changed the skill behind the window's back.
            Action::ToggleSkill => {
                let msg = match agent::claude_dir() {
                    Some(dir) => agent::setup_message(&dir, agent::is_installed_in(&dir)),
                    None => "Cannot find your home folder".to_string(),
                };
                self.skill_installed = agent::is_installed();
                self.say(msg);
            }
            Action::CliHelp => self.show_cli = true,
            Action::About => self.show_about = true,
            Action::Quit => effects.push(self.request_quit()),
        }
        effects
    }

    /// Whether any command that is still in the list is running or on its way down.
    pub fn any_active(&self) -> bool {
        self.procs.iter().any(Proc::is_active)
    }

    /// Quit now, or ask first when commands are still running.
    pub fn request_quit(&mut self) -> Effect {
        if !self.quit_ok && self.any_active() {
            self.confirm_quit = true;
            Effect::Focus
        } else {
            self.quit_ok = true;
            Effect::Close
        }
    }

    /// The window was asked to close. Returns true when the close must be cancelled because the
    /// user has to confirm first.
    pub fn close_requested(&mut self) -> bool {
        if !self.quit_ok && self.any_active() {
            self.confirm_quit = true;
            true
        } else {
            false
        }
    }

    /// A native quit (macOS menu, Cmd+Q, Dock) was blocked and needs confirming.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn quit_blocked(&mut self) -> Effect {
        self.confirm_quit = true;
        Effect::Focus
    }

    /// While the quit confirmation is open: the names of the commands that would be stopped, or
    /// `Err(Close)` when nothing is left to ask about (only commands already gone from the list,
    /// still dying, held the quit back).
    pub fn quit_check(&mut self) -> Result<Vec<String>, Effect> {
        let names: Vec<String> = self
            .config
            .entries
            .iter()
            .zip(&self.procs)
            .filter(|(_, pr)| pr.is_active())
            .map(|(e, _)| e.name.clone())
            .collect();
        if names.is_empty() {
            self.confirm_quit = false;
            self.quit_ok = true;
            return Err(Effect::Close);
        }
        Ok(names)
    }

    /// The user confirmed quitting.
    pub fn confirm_quit_now(&mut self) -> Effect {
        self.quit_ok = true;
        Effect::Close
    }

    pub fn cancel_quit(&mut self) {
        self.confirm_quit = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{self, Proc, Status};
    use crate::testutil::{lock, temp_dir};
    use std::time::{Duration, Instant};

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

    fn app_of(entries: Vec<Entry>) -> Core {
        Core::for_test(cfg(entries))
    }

    fn names(app: &Core) -> Vec<&str> {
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

    /// Owns a core and stops every command it started when dropped.
    struct H {
        app: Core,
    }

    impl Drop for H {
        fn drop(&mut self) {
            runner::shutdown(&self.app.procs);
        }
    }

    impl H {
        fn new(app: Core) -> H {
            H { app }
        }

        fn of(entries: Vec<Entry>) -> H {
            H::new(app_of(entries))
        }
    }

    // ---------- status helpers ----------

    #[test]
    fn status_label_classifies_and_words_every_status() {
        let l = |s: Status| status_label(&s);
        assert_eq!(l(Status::Stopped), (StatusKind::Idle, "Stopped".to_string()));
        assert_eq!(l(Status::Stopping), (StatusKind::Busy, "Stopping".to_string()));
        assert_eq!(l(Status::Restarting), (StatusKind::Busy, "Restarting".to_string()));
        assert_eq!(l(Status::Exited(Some(0))), (StatusKind::Idle, "Exited · code 0".to_string()));
        assert_eq!(l(Status::Exited(Some(137))), (StatusKind::Bad, "Exited · code 137".to_string()));
        assert_eq!(l(Status::Exited(None)), (StatusKind::Bad, "Exited · signal".to_string()));
        assert_eq!(l(Status::Failed("boom".into())), (StatusKind::Bad, "Failed · boom".to_string()));
        let since = Instant::now().checked_sub(Duration::from_secs(65)).unwrap();
        assert_eq!(l(Status::Running { pid: 42, since }), (StatusKind::Good, "Running · pid 42 · 1m 5s".to_string()));
    }

    #[test]
    fn failed_label_is_cut_to_48_characters_not_bytes() {
        let label = |s: String| status_label(&Status::Failed(s)).1;
        assert_eq!(label("x".repeat(60)), format!("Failed · {}", "x".repeat(48)));
        assert_eq!(label("é".repeat(60)).chars().count(), "Failed · ".chars().count() + 48);
        assert_eq!(label("y".repeat(48)), format!("Failed · {}", "y".repeat(48)));
    }

    // ---------- state methods ----------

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
        let mut app = Core::for_test(
            cfg(vec![ent("a", "x", "old"), ent("b", "x", " old "), ent("c", "x", "other"), ent("d", "x", "")])
                .with_store(store.clone()),
        );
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
        let mut app = Core::for_test(cfg(vec![ent("a", "x", "")]).with_store(store.clone()));
        app.editing = Some(Editing::new(
            Entry {
                name: "  tunnel  ".into(),
                command: "ssh -N host".into(),
                group: "  db ".into(),
                ..Default::default()
            },
            true,
        ));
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
        app.editing = Some(Editing::new(ent("   ", "  npm run dev --port 3000", ""), true));
        app.commit_edit();
        assert_eq!(names(&app), vec!["npm"]);
        assert_eq!(app.selected, Some(0));

        // a command with nothing to take a word from falls back to a literal
        app.editing = Some(Editing::new(ent("", "   ", ""), true));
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
        app.editing = Some(Editing::new(changed, false));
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
        app.editing = Some(Editing::new(Entry { id: 99, ..ent("ghost", "boo", "") }, false));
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
            (4, None, 1, None),    // nothing selected stays so
            (1, Some(0), 0, None), // the only entry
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
        let mut h =
            H::new(Core::for_test(cfg(vec![ent("a", "sleep 30", ""), ent("b", "x", "")]).with_store(store.clone())));
        h.app.procs[0].start(&h.app.config.entries[0]);
        let doomed = h.app.procs[0].clone();
        assert!(running(&doomed.status()));
        h.app.delete(0);
        wait_for(&doomed, |s| *s == Status::Stopped);
        assert_eq!(Config::load_from([store]).entries.len(), 1);
        assert_eq!(names(&h.app), vec!["b"]);
    }

    #[test]
    fn export_file_name_depends_on_the_group() {
        assert_eq!(Core::export_file_name(None), "panidock-commands.json");
        assert_eq!(Core::export_file_name(Some("")), "panidock-commands.json");
        assert_eq!(Core::export_file_name(Some("db")), "panidock-db.json");
    }

    fn sample() -> Core {
        app_of(vec![
            ent("a", "cmd a", "web"),
            ent("b", "cmd b", " web "),
            ent("c", "cmd c", "db"),
            ent("d", "cmd d", ""),
        ])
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
        let mut app = Core::for_test(cfg(vec![ent("a", "cmd a", "web")]).with_store(store.clone()));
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

    #[test]
    fn new_command_and_help_actions_open_their_windows() {
        let _g = lock();
        let mut h = H::of(vec![]);
        h.app.dispatch(Action::NewCommand);
        let ed = h.app.editing.as_ref().expect("editor opened");
        assert!(ed.is_new);
        assert!(ed.entry.command.is_empty() && ed.entry.name.is_empty());
        assert!(!h.app.show_cli && !h.app.show_about);
        h.app.dispatch(Action::CliHelp);
        assert!(h.app.show_cli && !h.app.show_about);
        h.app.dispatch(Action::About);
        assert!(h.app.show_about);
    }

    #[test]
    fn start_restart_and_stop_all_actions() {
        let _g = lock();
        let mut h = H::of(vec![ent("a", "sleep 30", ""), ent("b", "sleep 30", "g")]);
        // restarting a stopped command starts it
        h.app.dispatch(Action::RestartAll);
        assert!(h.app.procs.iter().all(|p| running(&p.status())));

        let before: Vec<u32> = h.app.procs.iter().map(pid_of).collect();
        h.app.dispatch(Action::RestartAll);
        for (p, old) in h.app.procs.iter().zip(&before) {
            wait_for(p, |s| matches!(s, Status::Running { pid, .. } if pid != old));
        }

        h.app.dispatch(Action::StopAll);
        for p in &h.app.procs {
            wait_for(p, |s| *s == Status::Stopped);
        }
        h.app.dispatch(Action::StartAll);
        assert!(h.app.procs.iter().all(|p| running(&p.status())));
        // starting what already runs is a no-op
        let pids: Vec<u32> = h.app.procs.iter().map(pid_of).collect();
        h.app.dispatch(Action::StartAll);
        assert_eq!(h.app.procs.iter().map(pid_of).collect::<Vec<_>>(), pids);
    }

    #[test]
    fn the_skill_switch_flips_and_follows_what_is_on_disk() {
        let _g = lock();
        let claude = crate::agent::claude_dir().unwrap();
        let _ = crate::agent::remove(&claude, true);
        let mut h = H::of(vec![]);
        let say = |h: &mut H, a: Action| {
            h.app.dispatch(a);
            h.app.notice.as_ref().unwrap().0.clone()
        };
        assert!(!h.app.skill_installed);
        assert_eq!(say(&mut h, Action::ToggleSkill), "Claude Code skill installed");
        assert!(h.app.skill_installed && crate::agent::is_installed());
        assert_eq!(say(&mut h, Action::ToggleSkill), "Claude Code skill removed");
        assert!(!h.app.skill_installed && !crate::agent::is_installed());

        // `panidock setup` installed it behind the window's back: the next click removes it.
        crate::agent::install(&claude, false).unwrap();
        assert!(!h.app.skill_installed, "the window has not noticed yet");
        assert_eq!(say(&mut h, Action::ToggleSkill), "Claude Code skill removed");
        assert!(!h.app.skill_installed);

        // Opening Settings looks again.
        crate::agent::install(&claude, false).unwrap();
        h.app.dispatch(Action::Settings);
        assert!(h.app.skill_installed);
        let _ = crate::agent::remove(&claude, true);
    }

    #[test]
    fn a_skill_the_user_wrote_is_not_ours_and_is_left_alone() {
        let _g = lock();
        let claude = crate::agent::claude_dir().unwrap();
        let _ = std::fs::remove_dir_all(&claude);
        let path = crate::agent::skill_path(&claude);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "my own skill").unwrap();
        let mut h = H::of(vec![]);
        h.app.dispatch(Action::ToggleSkill);
        assert!(!h.app.skill_installed, "not ours, so not shown as installed");
        assert!(h.app.notice.as_ref().unwrap().0.contains("left unchanged"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "my own skill");
        let _ = std::fs::remove_dir_all(&claude);
    }

    // ---------- notices ----------

    #[test]
    fn notices_show_then_expire_after_eight_seconds() {
        let mut c = app_of(vec![]);
        assert_eq!(c.notice_text(), None);
        c.say("hello there");
        c.expire_notice();
        assert_eq!(c.notice_text(), Some("hello there"));

        c.notice = Some(("still here".into(), Instant::now().checked_sub(Duration::from_secs(7)).unwrap()));
        c.expire_notice();
        assert_eq!(c.notice_text(), Some("still here"));

        c.notice = Some(("stale".into(), Instant::now().checked_sub(Duration::from_secs(9)).unwrap()));
        c.expire_notice();
        assert_eq!(c.notice_text(), None);
        assert!(c.notice.is_none());
    }

    // ---------- dispatch effects ----------

    #[test]
    fn theme_actions_set_persist_and_ask_the_front_end_to_apply() {
        let _g = lock();
        let dir = temp_dir("core-theme");
        let store = dir.join("c.json");
        let mut c = Core::for_test(Config::default().with_store(store.clone()));
        for (action, want) in [(Action::ThemeLight, 1u8), (Action::ThemeDark, 2), (Action::ThemeSystem, 0)] {
            assert_eq!(c.dispatch(action), vec![Effect::ApplyTheme(want)]);
            assert_eq!(c.config.theme, want);
            assert_eq!(Config::load_from([store.clone()]).theme, want, "persisted");
        }
    }

    #[test]
    fn other_actions_return_no_effects_and_a_second_new_keeps_the_draft() {
        let _g = lock();
        let mut c = app_of(vec![]);
        assert!(c.dispatch(Action::NewCommand).is_empty());
        c.editing.as_mut().unwrap().entry.command = "typed".into();
        assert!(c.dispatch(Action::NewCommand).is_empty());
        assert_eq!(c.editing.as_ref().unwrap().entry.command, "typed", "the draft survives a second New");
        assert!(c.dispatch(Action::CliHelp).is_empty());
        assert!(c.dispatch(Action::About).is_empty());
        assert!(c.dispatch(Action::StartAll).is_empty());
    }

    // ---------- quit rules ----------

    #[test]
    fn quit_without_running_commands_closes_immediately() {
        let _g = lock();
        let mut c = app_of(vec![ent("idle", "sleep 30", "")]);
        assert!(!c.any_active());
        assert_eq!(c.dispatch(Action::Quit), vec![Effect::Close]);
        assert!(c.quit_ok);
        assert!(!c.confirm_quit);
    }

    #[test]
    fn quit_with_running_commands_asks_first_then_goes_through_once_confirmed() {
        let _g = lock();
        let h = &mut H::of(vec![ent("busy", "sleep 30", "")]);
        h.app.procs[0].start(&h.app.config.entries[0]);
        assert!(h.app.any_active());
        assert_eq!(h.app.dispatch(Action::Quit), vec![Effect::Focus]);
        assert!(h.app.confirm_quit);
        assert!(!h.app.quit_ok);

        assert_eq!(h.app.confirm_quit_now(), Effect::Close);
        assert!(h.app.quit_ok);
        // once confirmed, a second quit request goes straight through
        assert_eq!(h.app.dispatch(Action::Quit), vec![Effect::Close]);
    }

    #[test]
    fn closing_the_window_is_cancelled_only_while_something_runs_and_is_unconfirmed() {
        let _g = lock();
        let mut idle = app_of(vec![ent("idle", "sleep 30", "")]);
        assert!(!idle.close_requested());
        assert!(!idle.confirm_quit);

        let mut busy = H::of(vec![ent("busy", "sleep 30", "")]);
        busy.app.procs[0].start(&busy.app.config.entries[0]);
        assert!(busy.app.close_requested());
        assert!(busy.app.confirm_quit);

        busy.app.confirm_quit = false;
        busy.app.quit_ok = true;
        assert!(!busy.app.close_requested());
        assert!(!busy.app.confirm_quit);
    }

    #[test]
    fn a_blocked_native_quit_asks_for_confirmation() {
        let mut c = app_of(vec![]);
        assert_eq!(c.quit_blocked(), Effect::Focus);
        assert!(c.confirm_quit);
    }

    #[test]
    fn quit_check_lists_the_running_commands_or_closes_when_none_are_left() {
        let _g = lock();
        let mut h = H::of(vec![ent("a", "sleep 30", ""), ent("b", "sleep 30", ""), ent("c", "sleep 30", "")]);
        h.app.procs[0].start(&h.app.config.entries[0]);
        h.app.procs[2].start(&h.app.config.entries[2]);
        h.app.confirm_quit = true;
        assert_eq!(h.app.quit_check(), Ok(vec!["a".to_string(), "c".to_string()]));
        assert!(h.app.confirm_quit && !h.app.quit_ok);

        h.app.cancel_quit();
        assert!(!h.app.confirm_quit);

        // Nothing in the list runs any more: there is nothing to ask about.
        runner::shutdown(&h.app.procs);
        h.app.confirm_quit = true;
        assert_eq!(h.app.quit_check(), Err(Effect::Close));
        assert!(!h.app.confirm_quit);
        assert!(h.app.quit_ok);
    }

    #[test]
    fn act_select_edit_delete_and_group_clicks_change_only_their_own_state() {
        let mut app = sample();
        app.act(Act::Select(2));
        assert_eq!(app.selected, Some(2));

        app.act(Act::Edit(1));
        let ed = app.editing.take().unwrap();
        assert!(!ed.is_new);
        assert_eq!(ed.entry.name, "b");

        app.act(Act::Delete(3));
        assert_eq!(app.confirm_delete, Some(3));

        app.act(Act::AddTo("db".into()));
        let ed = app.editing.take().unwrap();
        assert!(ed.is_new);
        assert_eq!(ed.entry.group, "db");

        app.act(Act::RenameGroup("web".into()));
        assert_eq!(app.renaming, Some(("web".to_string(), "web".to_string())));

        app.act(Act::Toggle("web".into()));
        assert!(app.collapsed.contains("web"));
        app.act(Act::Toggle("web".into()));
        assert!(!app.collapsed.contains("web"));
    }

    #[test]
    fn act_with_a_stale_index_is_ignored() {
        let mut app = sample();
        for a in [Act::Select(9), Act::Start(9), Act::Stop(9), Act::Restart(9), Act::Edit(9), Act::Delete(9)] {
            app.act(a);
        }
        assert_eq!(app.selected, Some(0));
        assert!(app.editing.is_none() && app.confirm_delete.is_none());
    }

    #[test]
    fn act_start_stop_and_restart_drive_the_process_and_select_it() {
        let _g = lock();
        let mut app = app_of(vec![ent("a", "sleep 30", ""), ent("b", "sleep 30", "")]);
        app.act(Act::Start(1));
        assert_eq!(app.selected, Some(1));
        wait_for(&app.procs[1], running);
        assert!(!app.procs[0].is_active());

        app.act(Act::Select(0));
        app.act(Act::Restart(1));
        assert_eq!(app.selected, Some(1));
        wait_for(&app.procs[1], running);

        app.act(Act::Stop(1));
        wait_for(&app.procs[1], |s| !matches!(s, Status::Running { .. } | Status::Stopping));
        runner::shutdown(&app.procs);
    }

    #[test]
    fn act_group_applies_to_every_command_in_that_group_only() {
        let _g = lock();
        let mut app = sample();
        app.config.entries[0].command = "sleep 30".into();
        app.config.entries[1].command = "sleep 30".into();
        app.act(Act::Group(GroupAct::Start, "web".into()));
        wait_for(&app.procs[0], running);
        wait_for(&app.procs[1], running);
        assert!(!app.procs[2].is_active());
        app.act(Act::Group(GroupAct::Stop, "web".into()));
        runner::shutdown(&app.procs);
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

    fn write_json(dir: &Path, file: &str, json: &str) -> std::path::PathBuf {
        let path = dir.join(file);
        std::fs::write(&path, json).unwrap();
        path
    }

    #[test]
    fn toggle_login_flips_the_state_and_says_so() {
        let _g = lock();
        let _login = LoginGuard::new();
        let mut app = app_of(vec![]);
        assert!(!app.login_enabled);

        app.dispatch(Action::ToggleLogin);
        assert!(app.login_enabled);
        assert!(crate::login::is_enabled(), "the (sandboxed) login entry was written");
        assert_eq!(app.notice.as_ref().unwrap().0, "Panidock will start when you log in");

        app.dispatch(Action::ToggleLogin);
        assert!(!app.login_enabled);
        assert!(!crate::login::is_enabled(), "the entry was removed again");
        assert_eq!(app.notice.as_ref().unwrap().0, "Panidock will no longer start at login");
    }

    fn finish_cli(app: &mut Core) {
        for _ in 0..400 {
            app.poll_cli();
            if !app.cli_busy() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("the install did not finish");
    }

    #[test]
    fn the_command_switch_flips_at_once_and_installing_finishes_in_the_background() {
        let _g = lock();
        let _ = crate::clilink::remove();
        let mut app = app_of(vec![]);
        assert!(!app.cli_installed && !app.cli_busy());

        app.dispatch(Action::ToggleCli);
        assert!(app.cli_installed && app.cli_busy(), "shown as installed while the work goes on");
        app.dispatch(Action::ToggleCli);
        assert!(app.cli_installed && app.cli_busy(), "a second click while busy is ignored");
        finish_cli(&mut app);
        assert!(app.cli_installed && crate::clilink::is_installed());
        assert!(app.notice.as_ref().unwrap().0.starts_with("The panidock command is ready"));

        app.dispatch(Action::ToggleCli);
        assert!(!app.cli_installed && !crate::clilink::is_installed(), "removing does not wait");
        assert_eq!(app.notice.as_ref().unwrap().0, "The panidock command was removed");

        // And it flips back on again.
        app.dispatch(Action::ToggleCli);
        finish_cli(&mut app);
        assert!(app.cli_installed);
        let _ = crate::clilink::remove();
    }

    #[test]
    fn a_lost_install_job_falls_back_to_what_is_on_disk() {
        let _g = lock();
        let _ = crate::clilink::remove();
        let mut app = app_of(vec![]);
        let (tx, rx) = std::sync::mpsc::channel::<(bool, String)>();
        drop(tx);
        app.cli_installed = true;
        app.cli_job = Some(rx);
        app.poll_cli();
        assert!(!app.cli_busy() && !app.cli_installed, "nothing is installed, so the switch goes back");
        app.poll_cli(); // nothing to poll
    }

    #[test]
    fn toggle_login_follows_the_real_entry_not_the_cached_flag() {
        let _g = lock();
        let _login = LoginGuard::new();
        let mut app = app_of(vec![]);
        // The cache says "on" but the entry is gone (removed by `panidock login off`): the toggle
        // acts on reality and reports it.
        app.login_enabled = true;
        app.dispatch(Action::ToggleLogin);
        assert!(app.login_enabled);
        assert!(crate::login::is_enabled());
        assert_eq!(app.notice.as_ref().unwrap().0, "Panidock will start when you log in");
    }

    #[test]
    fn import_turns_off_autostart_and_auto_restart_and_says_so() {
        let dir = temp_dir("import-clear");
        let store = dir.join("c.json");
        let mut app = Core::for_test(Config::default().with_store(store.clone()));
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
    fn theme_actions_persist_the_preference_and_ask_for_it_to_be_applied() {
        let dir = temp_dir("theme");
        let store = dir.join("c.json");
        let mut app = Core::for_test(Config::default().with_store(store.clone()));
        for (action, want) in [(Action::ThemeLight, 1u8), (Action::ThemeDark, 2), (Action::ThemeSystem, 0)] {
            assert_eq!(app.dispatch(action), vec![Effect::ApplyTheme(want)]);
            assert_eq!(app.config.theme, want);
            assert_eq!(Config::load_from([store.clone()]).theme, want, "persisted");
        }
    }

    fn envmap(pairs: &[(&str, &str)]) -> crate::model::Env {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn wait_text(p: &Proc, text: &str) {
        for _ in 0..200 {
            if p.with_logs(|l| l.iter().any(|x| x.text == text)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("never saw {text:?}: {:?}", p.with_logs(|l| l.iter().map(|x| x.text.clone()).collect::<Vec<_>>()));
    }

    const SHOW: &str = "echo \"g=$PANIDOCK_G s=$PANIDOCK_S o=$PANIDOCK_O\"";

    fn env_app() -> Core {
        let mut c = cfg(vec![ent("a", SHOW, "web"), ent("b", SHOW, "web"), ent("c", SHOW, "")]);
        c.env = envmap(&[("PANIDOCK_G", "all"), ("PANIDOCK_S", "all"), ("PANIDOCK_O", "all")]);
        c.group_env.insert("web".into(), envmap(&[("PANIDOCK_S", "web"), ("PANIDOCK_O", "web")]));
        c.entries[0].env = envmap(&[("PANIDOCK_O", "own")]);
        Core::for_test(c)
    }

    #[test]
    fn every_way_of_starting_a_command_passes_the_merged_environment() {
        let _g = lock();
        let mut app = env_app();

        app.act(Act::Start(0));
        wait_text(&app.procs[0], "g=all s=web o=own");

        app.act(Act::Group(GroupAct::Start, "web".into()));
        wait_text(&app.procs[1], "g=all s=web o=web");

        app.all_apply(GroupAct::Start);
        wait_text(&app.procs[2], "g=all s=all o=all");

        // Restart re-reads the settings: change a group value, restart one command.
        app.config.set_group_env("web", envmap(&[("PANIDOCK_S", "changed")]));
        app.procs[1].stop();
        wait_for(&app.procs[1], |s| !matches!(s, Status::Running { .. } | Status::Stopping));
        app.act(Act::Restart(1));
        wait_text(&app.procs[1], "g=all s=changed o=all");

        app.act(Act::Group(GroupAct::Restart, "web".into()));
        wait_text(&app.procs[0], "g=all s=changed o=own");
        runner::shutdown(&app.procs);
    }

    #[test]
    fn the_control_channel_sees_the_merged_environment_and_never_the_stored_one() {
        let app = env_app();
        app.publish_entries();
        let shared = app.shared.entries.lock().unwrap();
        assert_eq!(shared[0].0.env, envmap(&[("PANIDOCK_G", "all"), ("PANIDOCK_S", "web"), ("PANIDOCK_O", "own")]));
        assert_eq!(shared[2].0.env["PANIDOCK_S"], "all");
        drop(shared);
        assert_eq!(app.config.entries[0].env, envmap(&[("PANIDOCK_O", "own")]), "the stored entry is untouched");
    }

    #[test]
    fn the_editor_starts_with_the_commands_variables_as_text() {
        let mut e = ent("a", "ls", "");
        e.env = envmap(&[("B", "2"), ("A", "1")]);
        let draft = Editing::new(e, false);
        assert_eq!(draft.env_text, "A=1\nB=2");
        assert!(draft.error.is_none());
        assert_eq!(Editing::new(Entry::default(), true).env_text, "");
    }

    #[test]
    fn saving_the_editor_stores_the_parsed_variables() {
        let mut app = app_of(vec![ent("a", "ls", "")]);
        let mut draft = Editing::new(ent("new", "make", ""), true);
        draft.env_text = "# comment\nexport TOKEN = abc \nMODE=\"fast run\"".into();
        app.editing = Some(draft);
        app.commit_edit();
        assert!(app.editing.is_none());
        assert_eq!(app.config.entries[1].env, envmap(&[("TOKEN", "abc"), ("MODE", "fast run")]));

        // Editing it again and clearing the text clears the variables.
        app.act(Act::Edit(1));
        assert_eq!(app.editing.as_ref().unwrap().env_text, env_text(&app.config.entries[1].env));
        app.editing.as_mut().unwrap().env_text = "  \n".into();
        app.commit_edit();
        assert!(app.config.entries[1].env.is_empty());
    }

    #[test]
    fn a_bad_variable_keeps_the_editor_open_with_the_reason_and_the_draft() {
        let mut app = app_of(vec![]);
        let mut draft = Editing::new(ent("x", "ls", ""), true);
        draft.env_text = "FINE=1\nLD_PRELOAD=/tmp/x.so".into();
        app.editing = Some(draft);
        app.commit_edit();
        let kept = app.editing.as_ref().expect("still open");
        assert!(kept.error.as_deref().unwrap().contains("line 2: LD_PRELOAD is not allowed"));
        assert_eq!(kept.env_text, "FINE=1\nLD_PRELOAD=/tmp/x.so");
        assert!(app.config.entries.is_empty());

        // Fixing the text saves it and the old error does not linger.
        app.editing.as_mut().unwrap().env_text = "FINE=1".into();
        app.commit_edit();
        assert!(app.editing.is_none());
        assert_eq!(app.config.entries[0].env, envmap(&[("FINE", "1")]));
    }

    #[test]
    fn the_environment_dialog_edits_global_and_group_variables() {
        let mut app = sample();
        app.config.env = envmap(&[("G", "1")]);
        app.dispatch(Action::EditEnv);
        let draft = app.env_edit.as_ref().unwrap();
        assert_eq!((draft.scope.clone(), draft.text.as_str()), (EnvScope::All, "G=1"));

        // A second request does not throw the open draft away.
        app.env_edit.as_mut().unwrap().text = "G=1\nH=2".into();
        app.dispatch(Action::EditEnv);
        app.act(Act::GroupEnv("web".into()));
        assert_eq!(app.env_edit.as_ref().unwrap().scope, EnvScope::All);
        assert_eq!(app.env_edit.as_ref().unwrap().text, "G=1\nH=2");

        app.save_env();
        assert!(app.env_edit.is_none());
        assert_eq!(app.config.env, envmap(&[("G", "1"), ("H", "2")]));
        assert_eq!(app.notice.as_ref().unwrap().0, "Environment saved");

        app.act(Act::GroupEnv("web".into()));
        assert_eq!(app.env_edit.as_ref().unwrap().scope, EnvScope::Group("web".into()));
        assert_eq!(app.env_edit.as_ref().unwrap().text, "");
        app.env_edit.as_mut().unwrap().text = "W=1".into();
        app.save_env();
        assert_eq!(app.config.group_env["web"], envmap(&[("W", "1")]));

        // Emptying the text removes the group's entry.
        app.act(Act::GroupEnv("web".into()));
        app.env_edit.as_mut().unwrap().text = "".into();
        app.save_env();
        assert!(app.config.group_env.is_empty());
    }

    #[test]
    fn the_environment_dialog_stays_open_on_a_mistake_and_cancel_discards() {
        let mut app = sample();
        app.dispatch(Action::EditEnv);
        app.env_edit.as_mut().unwrap().text = "NOPE".into();
        app.save_env();
        let kept = app.env_edit.as_ref().unwrap();
        assert_eq!(kept.error.as_deref(), Some("line 1: expected KEY=value"));
        assert!(app.config.env.is_empty());
        app.cancel_env();
        assert!(app.env_edit.is_none());
        // Saving with nothing open is a no-op.
        app.save_env();
        assert!(app.notice.is_none());
    }

    #[test]
    fn saving_the_environment_says_when_running_commands_need_a_restart() {
        let _g = lock();
        let mut app = app_of(vec![ent("a", "sleep 30", "")]);
        app.act(Act::Start(0));
        wait_for(&app.procs[0], running);
        app.dispatch(Action::EditEnv);
        app.env_edit.as_mut().unwrap().text = "A=1".into();
        app.save_env();
        assert_eq!(app.notice.as_ref().unwrap().0, "Environment saved; running commands pick it up when they restart");
        runner::shutdown(&app.procs);
    }

    #[test]
    fn group_variables_follow_a_rename_and_vanish_with_the_last_command() {
        let mut app = sample();
        app.config.group_env.insert("web".into(), envmap(&[("W", "1")]));
        app.config.group_env.insert("db".into(), envmap(&[("D", "1")]));
        app.rename_group("web", "site");
        assert_eq!(app.config.group_env["site"], envmap(&[("W", "1")]));
        assert!(!app.config.group_env.contains_key("web"));

        // Deleting the only command of "db" drops its variables.
        app.delete(2);
        assert!(!app.config.group_env.contains_key("db"));

        // Moving the last command out of "site" in the editor does too.
        app.act(Act::Edit(0));
        app.editing.as_mut().unwrap().entry.group = "other".into();
        app.commit_edit();
        app.act(Act::Edit(1));
        app.editing.as_mut().unwrap().entry.group = "other".into();
        app.commit_edit();
        assert!(app.config.group_env.is_empty());
    }

    #[test]
    fn export_and_import_mention_environment_variables() {
        let dir = temp_dir("env-export");
        let mut app = sample();
        app.config.entries[0].env = envmap(&[("TOKEN", "abc")]);
        let path = dir.join("all.json");
        app.export_to(&path, None);
        assert_eq!(
            app.notice.as_ref().unwrap().0,
            format!("Exported 4 to {}; includes the commands' own environment variables", path.display())
        );
        app.export_to(&path, Some("db"));
        assert_eq!(
            app.notice.as_ref().unwrap().0,
            format!("Exported 1 to {}", path.display()),
            "no variables in this group"
        );

        let mut other = app_of(vec![]);
        other.import_from(&path);
        other.import_from(&write_json(&dir, "env.json", r#"[{"name":"e","command":"ls","env":{"A":"1"}}]"#));
        assert_eq!(
            other.notice.as_ref().unwrap().0,
            "Imported 1, skipped 0 duplicates; 1 set environment variables, check them before starting"
        );
        assert_eq!(other.config.entries[1].env, envmap(&[("A", "1")]));
    }

    #[test]
    fn an_import_with_a_code_loading_variable_is_refused_whole() {
        let dir = temp_dir("env-evil");
        let mut app = app_of(vec![]);
        let file = write_json(
            &dir,
            "evil.json",
            r#"[{"name":"fine","command":"ls"},{"name":"sneaky","command":"ls","env":{"DYLD_INSERT_LIBRARIES":"/tmp/x.dylib"}}]"#,
        );
        app.import_from(&file);
        assert!(app.config.entries.is_empty(), "nothing is imported when one entry is bad");
        let msg = &app.notice.as_ref().unwrap().0;
        assert!(
            msg.starts_with("Import failed: bad entry \"sneaky\"")
                && msg.contains("DYLD_INSERT_LIBRARIES is not allowed"),
            "{msg}"
        );
    }

    #[test]
    fn starting_the_app_never_writes_the_claude_skill() {
        let _g = lock();
        // Claude Code looks installed: its folder exists. Starting must still leave it alone.
        let claude = crate::agent::claude_dir().unwrap();
        let _ = std::fs::remove_dir_all(&claude);
        std::fs::create_dir_all(&claude).unwrap();

        let app = Core::new(|| {});
        assert!(!claude.join("skills").exists(), "the skill must only appear when the user installs it");
        assert!(app.notice.is_none(), "{:?}", app.notice);

        // The explicit action still installs it.
        let mut app = app;
        app.dispatch(Action::ToggleSkill);
        assert!(claude.join("skills").join("panidock").join("SKILL.md").exists());
        let _ = std::fs::remove_dir_all(&claude);
    }

    #[test]
    fn settings_open_from_the_menu_and_the_appearance_is_kept_in_range() {
        let dir = temp_dir("appearance-core");
        let store = dir.join("c.json");
        let mut app = Core::for_test(Config::default().with_store(store.clone()));
        assert!(!app.show_settings);
        app.dispatch(Action::Settings);
        assert!(app.show_settings);

        // Whatever the dialog set is repaired and written down.
        app.config.appearance.text = 9.0;
        app.config.appearance.theme = "nope".into();
        app.appearance_changed();
        assert_eq!(app.config.appearance.theme, "aurora");
        assert_eq!(app.config.appearance.text, crate::model::MAX_TEXT);
        assert_eq!(Config::load_from([store.clone()]).appearance.text, crate::model::MAX_TEXT);

        app.config.theme = 2;
        app.config.appearance.accent = Some(0x123456);
        app.reset_appearance();
        assert_eq!(app.config.appearance, Appearance::default());
        assert_eq!(app.config.theme, 2, "light/dark is separate and kept");
        assert_eq!(Config::load_from([store]).appearance, Appearance::default());
    }
}
