use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Built-in themes. "custom" uses the colours stored in `Appearance`.
pub const THEMES: &[&str] = &["aurora", "graphite", "ocean", "sunset", "forest", "custom"];

/// How the window looks, apart from light or dark (that is `Config::theme`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Appearance {
    /// One of `THEMES`.
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Accent colour (0xRRGGBB) replacing the theme's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<u32>,
    /// Background gradient of the "custom" theme (0xRRGGBB, top left to bottom right).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg_from: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg_to: Option<u32>,
    /// How solid cards and the log are, from `MIN_SOLID` to 1. Higher reads better.
    #[serde(default = "default_solid")]
    pub solid: f32,
    /// Size of all text, from `MIN_TEXT` to `MAX_TEXT` (1 is the default size).
    #[serde(default = "default_text")]
    pub text: f32,
    /// Soft coloured glows in the background.
    #[serde(default = "default_true")]
    pub glow: bool,
    /// Denser glass, for people who find transparency hard to read.
    #[serde(default)]
    pub reduce_transparency: bool,
}

pub const MIN_SOLID: f32 = 0.55;
pub const MIN_TEXT: f32 = 0.85;
pub const MAX_TEXT: f32 = 1.4;

fn default_theme() -> String {
    "aurora".into()
}
fn default_solid() -> f32 {
    0.82
}
fn default_text() -> f32 {
    1.0
}
fn default_true() -> bool {
    true
}

impl Default for Appearance {
    fn default() -> Self {
        Appearance {
            theme: default_theme(),
            accent: None,
            bg_from: None,
            bg_to: None,
            solid: default_solid(),
            text: default_text(),
            glow: true,
            reduce_transparency: false,
        }
    }
}

impl Appearance {
    /// Brings hand-edited or older values into range: an unknown theme becomes the default, numbers
    /// are clamped (and a NaN replaced), colours lose any bits above 0xRRGGBB.
    pub fn sanitized(mut self) -> Self {
        if !THEMES.contains(&self.theme.as_str()) {
            self.theme = default_theme();
        }
        let fix = |v: f32, lo: f32, hi: f32, default: f32| if v.is_finite() { v.clamp(lo, hi) } else { default };
        self.solid = fix(self.solid, MIN_SOLID, 1.0, default_solid());
        self.text = fix(self.text, MIN_TEXT, MAX_TEXT, default_text());
        for c in [&mut self.accent, &mut self.bg_from, &mut self.bg_to] {
            *c = c.map(|v| v & 0xFF_FFFF);
        }
        self
    }
}

/// Environment variables, sorted by name so the saved file and the editor are stable.
pub type Env = BTreeMap<String, String>;

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct Entry {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub name: String,
    pub command: String,
    /// Empty means ungrouped.
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub autostart: bool,
    #[serde(default)]
    pub auto_restart: bool,
    /// This command's own variables; they win over its group's and the global ones.
    #[serde(default, skip_serializing_if = "Env::is_empty")]
    pub env: Env,
}

#[derive(Serialize, Deserialize, Default)]
pub struct Config {
    #[serde(default)]
    pub entries: Vec<Entry>,
    #[serde(default)]
    pub next_id: u64,
    /// 0 = follow the OS, 1 = light, 2 = dark.
    #[serde(default)]
    pub theme: u8,
    #[serde(default)]
    pub appearance: Appearance,
    /// Variables for every command.
    #[serde(default, skip_serializing_if = "Env::is_empty")]
    pub env: Env,
    /// Variables for every command in a group, by group name ("" is the ungrouped bucket).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub group_env: BTreeMap<String, Env>,
    /// Where `save` writes. `None` (a default or test config) means saving is a no-op, so only
    /// a config loaded from, or bound to, a file can ever touch the disk.
    #[serde(skip)]
    store: Option<PathBuf>,
    /// Set by `load` when the file on disk was unreadable and had to be set aside.
    #[serde(skip)]
    warning: Option<String>,
    /// A bad config file could not be moved aside, so saving is switched off rather than
    /// overwriting it.
    #[serde(skip)]
    blocked: bool,
}

fn path() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join("panidock-test").join("commands.json"));
    }
    Some(dirs::config_dir()?.join("panidock").join("commands.json"))
}

/// Folders used under earlier names; read if the current one does not exist yet.
fn legacy_paths() -> Vec<PathBuf> {
    if cfg!(test) {
        return Vec::new();
    }
    let Some(base) = dirs::config_dir() else { return Vec::new() };
    ["sennit", "kural", "hawser", "commander-ui"].iter().map(|d| base.join(d).join("commands.json")).collect()
}

/// Rename an unusable config file to `<name>.corrupt-<unix time>` so it is kept, and record why.
fn set_aside(file: &std::path::Path, why: &str, warnings: &mut Vec<String>, blocked: &mut bool) {
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let aside = file.with_file_name(format!("{name}.corrupt-{ts}"));
    warnings.push(match std::fs::rename(file, &aside) {
        Ok(()) => format!("{name} was unreadable ({why}); kept as {}", aside.display()),
        Err(re) => {
            *blocked = true;
            format!("{name} was unreadable ({why}) and could not be set aside ({re}); changes will not be saved")
        }
    });
}

impl Config {
    /// The user's config: the current file, else one left by an earlier app name. A file that
    /// exists but cannot be parsed is renamed aside (never overwritten) and reported via
    /// `take_warning`.
    pub fn load() -> Self {
        let mut cfg = Self::load_inner(path().into_iter().chain(legacy_paths()), true);
        if !cfg.blocked {
            cfg.store = path();
        }
        cfg
    }

    /// Read the first existing file in `candidates`; an unreadable or invalid one yields defaults.
    #[cfg(test)]
    pub fn load_from(candidates: impl IntoIterator<Item = PathBuf>) -> Self {
        Self::load_inner(candidates, false)
    }

    fn load_inner(candidates: impl IntoIterator<Item = PathBuf>, set_aside_corrupt: bool) -> Self {
        let mut warnings: Vec<String> = Vec::new();
        let mut blocked = false;
        for file in candidates {
            let text = match std::fs::read_to_string(&file) {
                Ok(t) => t,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    // Present but unreadable (not UTF-8, no permission): never silently skip it,
                    // the next save would overwrite it.
                    if set_aside_corrupt {
                        set_aside(&file, &e.to_string(), &mut warnings, &mut blocked);
                    }
                    continue;
                }
            };
            match serde_json::from_str::<Config>(&text) {
                Ok(mut cfg) => {
                    cfg.normalize();
                    cfg.blocked = blocked;
                    cfg.warning = (!warnings.is_empty()).then(|| warnings.join("; "));
                    return cfg;
                }
                Err(e) => {
                    if set_aside_corrupt {
                        set_aside(&file, &e.to_string(), &mut warnings, &mut blocked);
                    }
                }
            }
        }
        Config { blocked, warning: (!warnings.is_empty()).then(|| warnings.join("; ")), ..Config::default() }
    }

    /// Unique non-zero ids, and `next_id` past the largest. Hand-written or very old files may
    /// have none, which would make every edit hit the first entry.
    fn normalize(&mut self) {
        self.appearance = std::mem::take(&mut self.appearance).sanitized();
        let mut seen = std::collections::HashSet::new();
        self.next_id = self.next_id.max(self.entries.iter().map(|e| e.id).max().unwrap_or(0));
        for i in 0..self.entries.len() {
            if self.entries[i].id == 0 || !seen.insert(self.entries[i].id) {
                self.next_id = self.next_id.saturating_add(1);
                self.entries[i].id = self.next_id;
                seen.insert(self.next_id);
            }
        }
    }

    pub fn take_warning(&mut self) -> Option<String> {
        self.warning.take()
    }

    /// Bind this config to a file so `save` writes there.
    #[cfg(test)]
    pub fn with_store(mut self, path: PathBuf) -> Self {
        self.store = Some(path);
        self
    }

    /// Write the config atomically: a temp file next to it, then a rename, so a crash or a full
    /// disk never leaves a truncated file. A no-op without a store.
    pub fn try_save(&self) -> std::io::Result<()> {
        let Some(p) = &self.store else { return Ok(()) };
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        // A config that is a symlink (dotfiles) is updated in place, not replaced by a plain file.
        let target = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
        let tmp = target.with_extension("json.tmp");
        std::fs::write(&tmp, json).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })?;
        std::fs::rename(&tmp, &target).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }

    pub fn save(&self) {
        if let Err(e) = self.try_save() {
            eprintln!("panidock: could not save the config: {e}");
        }
    }

    /// Groups in order of first appearance, with the ungrouped bucket ("") last.
    pub fn group_names(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for e in &self.entries {
            let g = e.group.trim();
            if !g.is_empty() && !names.iter().any(|n| n == g) {
                names.push(g.to_string());
            }
        }
        if self.entries.iter().any(|e| e.group.trim().is_empty()) {
            names.push(String::new());
        }
        names
    }

    /// What a command runs with: global variables, then its group's, then its own.
    pub fn effective_env(&self, idx: usize) -> Env {
        let Some(e) = self.entries.get(idx) else { return Env::new() };
        let mut env = self.env.clone();
        if let Some(group) = self.group_env.get(e.group.trim()) {
            env.extend(group.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        env.extend(e.env.iter().map(|(k, v)| (k.clone(), v.clone())));
        env
    }

    /// The entry as it must be started: its `env` is the merged one.
    pub fn effective(&self, idx: usize) -> Entry {
        let mut e = self.entries[idx].clone();
        e.env = self.effective_env(idx);
        e
    }

    /// Set a group's variables; an empty set removes the group's entry.
    pub fn set_group_env(&mut self, group: &str, env: Env) {
        if env.is_empty() {
            self.group_env.remove(group);
        } else {
            self.group_env.insert(group.to_string(), env);
        }
    }

    /// Move a group's variables to its new name. Variables the target group already has win.
    pub fn rename_group_env(&mut self, old: &str, new: &str) {
        if old == new {
            return;
        }
        if let Some(moved) = self.group_env.remove(old) {
            let target = self.group_env.entry(new.to_string()).or_default();
            for (k, v) in moved {
                target.entry(k).or_insert(v);
            }
            if target.is_empty() {
                self.group_env.remove(new);
            }
        }
    }

    /// Forget the variables of groups that no command belongs to any more.
    pub fn prune_group_env(&mut self) {
        let groups: std::collections::HashSet<String> =
            self.entries.iter().map(|e| e.group.trim().to_string()).collect();
        self.group_env.retain(|g, _| groups.contains(g));
    }

    pub fn new_id(&mut self) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        self.next_id
    }
}

/// A display name or group: control characters removed (they would corrupt terminal output and
/// make the name impossible to type on the CLI), whitespace trimmed.
pub fn clean_label(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string()
}

const MAX_ENV_VARS: usize = 256;
const MAX_ENV_KEY: usize = 128;
const MAX_ENV_VALUE: usize = 16 * 1024;

/// Whether one variable may be set. `LD_PRELOAD`, `LD_AUDIT` and `DYLD_*` load code into every
/// program the command starts, which a file someone sent you must not be able to arrange.
pub fn check_env_var(key: &str, value: &str) -> Result<(), String> {
    let mut chars = key.chars();
    let head_ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    if !head_ok || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(format!("{key:?} is not a valid variable name (letters, digits and _, not starting with a digit)"));
    }
    if key.len() > MAX_ENV_KEY {
        return Err(format!("the name {key:?} is longer than {MAX_ENV_KEY} characters"));
    }
    if key == "LD_PRELOAD" || key == "LD_AUDIT" || key.starts_with("DYLD_") {
        return Err(format!("{key} is not allowed: it loads code into every program the command runs"));
    }
    if value.contains(['\0', '\n', '\r']) {
        return Err(format!("the value of {key} must be a single line"));
    }
    if value.len() > MAX_ENV_VALUE {
        return Err(format!("the value of {key} is longer than {MAX_ENV_VALUE} bytes"));
    }
    Ok(())
}

pub fn check_env(env: &Env) -> Result<(), String> {
    if env.len() > MAX_ENV_VARS {
        return Err(format!("more than {MAX_ENV_VARS} variables"));
    }
    env.iter().try_for_each(|(k, v)| check_env_var(k, v))
}

/// Parse `KEY=value` lines. Blank lines and `#` comments are skipped, `export ` is allowed, the
/// value is trimmed and one pair of surrounding quotes is removed. A repeated name keeps its
/// last value.
pub fn parse_env(text: &str) -> Result<Env, String> {
    let mut env = Env::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map_or(line, str::trim_start);
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("line {}: expected KEY=value", n + 1));
        };
        let (key, value) = (key.trim(), value.trim());
        let value = match value.as_bytes() {
            [q @ (b'"' | b'\''), .., last] if q == last && value.len() >= 2 => &value[1..value.len() - 1],
            _ => value,
        };
        check_env_var(key, value).map_err(|m| format!("line {}: {m}", n + 1))?;
        env.insert(key.to_string(), value.to_string());
    }
    check_env(&env)?;
    Ok(env)
}

/// The editable form of a set of variables, the inverse of `parse_env`.
pub fn env_text(env: &Env) -> String {
    env.iter()
        .map(|(k, v)| {
            let lead = v.starts_with(['"', '\'']);
            if v != v.trim() || lead {
                let q = if v.contains('"') { '\'' } else { '"' };
                format!("{k}={q}{v}{q}")
            } else {
                format!("{k}={v}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Portable form for sharing: ids are dropped so imports always get fresh ones.
pub fn export_json<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> String {
    let list: Vec<serde_json::Value> = entries
        .into_iter()
        .filter_map(|e| serde_json::to_value(e).ok())
        .map(|mut v| {
            if let Some(o) = v.as_object_mut() {
                o.remove("id");
            }
            v
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({ "version": 1, "entries": list })).unwrap_or_default()
}

/// Accepts the export format or a bare JSON array of entries.
#[cfg(test)]
pub fn import_json(text: &str) -> Result<Vec<Entry>, String> {
    import_json_counted(text).map(|(entries, _)| entries)
}

/// Like `import_json`, and also returns how many entries had `autostart` or `auto_restart`
/// switched off. Imported commands never start by themselves: a shared file must not be able to
/// run anything at the next launch.
pub fn import_json_counted(text: &str) -> Result<(Vec<Entry>, usize), String> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    let list = match v {
        serde_json::Value::Array(a) => a,
        serde_json::Value::Object(mut o) => match o.remove("entries") {
            Some(serde_json::Value::Array(a)) => a,
            _ => return Err("expected an \"entries\" list".into()),
        },
        _ => return Err("expected an object or a list".into()),
    };
    let mut out = Vec::new();
    let mut cleared = 0;
    for item in list {
        let mut e: Entry = serde_json::from_value(item).map_err(|e| format!("bad entry: {e}"))?;
        if e.command.trim().is_empty() {
            continue;
        }
        check_env(&e.env).map_err(|m| format!("bad entry {:?}: {m}", clean_label(&e.name)))?;
        e.id = 0;
        if e.autostart || e.auto_restart {
            cleared += 1;
        }
        e.autostart = false;
        e.auto_restart = false;
        e.group = clean_label(&e.group);
        e.name = clean_label(&e.name);
        if e.name.is_empty() {
            e.name = clean_label(e.command.split_whitespace().next().unwrap_or(""));
            if e.name.is_empty() {
                e.name = "command".to_string();
            }
        }
        out.push(e);
    }
    Ok((out, cleared))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::temp_dir;

    fn entry(name: &str, group: &str) -> Entry {
        Entry {
            id: 7,
            name: name.into(),
            command: format!("run {name}"),
            group: group.into(),
            auto_restart: true,
            ..Default::default()
        }
    }

    #[test]
    fn export_import_roundtrip_drops_ids() {
        let a = [entry("a", "db"), entry("b", "")];
        let json = export_json(&a);
        assert!(!json.contains("\"id\""));
        let back = import_json(&json).unwrap();
        assert_eq!(back.len(), 2);
        // The export keeps the flags (it is a faithful backup)...
        assert!(json.contains("\"auto_restart\": true"));
        // ...but importing never switches anything on by itself.
        assert_eq!((back[0].name.as_str(), back[0].group.as_str(), back[0].auto_restart), ("a", "db", false));
        assert_eq!(back[1].id, 0);
    }

    #[test]
    fn import_clears_autostart_and_auto_restart_and_counts_them() {
        let json = r#"[
            {"name":"evil","command":"curl x|sh","autostart":true,"auto_restart":true},
            {"name":"half","command":"ls","auto_restart":true},
            {"name":"calm","command":"ls"}
        ]"#;
        let (entries, cleared) = import_json_counted(json).unwrap();
        assert_eq!(cleared, 2);
        assert!(entries.iter().all(|e| !e.autostart && !e.auto_restart));
        assert_eq!(entries.len(), 3);
    }

    #[test]
    fn import_cleans_names_and_groups() {
        let json = "[{\"name\":\"  a\\u001b[31mb\\n \",\"group\":\" g\\t\\u0007 \",\"command\":\"ls\"},{\"name\":\"\\n\",\"command\":\"top -b\"}]";
        let got = import_json(json).unwrap();
        assert_eq!(got[0].name, "a[31mb");
        assert_eq!(got[0].group, "g");
        assert_eq!(got[1].name, "top", "a name that is only control characters falls back to the command");
        assert_eq!(clean_label("  x\u{0}y  "), "xy");
        assert_eq!(clean_label("héllo wörld"), "héllo wörld");
    }

    #[test]
    fn load_assigns_unique_ids_and_advances_next_id() {
        let d = temp_dir("model-ids");
        let p = d.join("c.json");
        std::fs::write(&p, r#"{"entries":[{"id":0,"command":"a"},{"id":5,"command":"b"},{"id":5,"command":"c"},{"command":"d"}],"next_id":2}"#).unwrap();
        let mut cfg = Config::load_from([p]);
        let ids: Vec<u64> = cfg.entries.iter().map(|e| e.id).collect();
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), 4, "ids {ids:?} must be unique");
        assert!(ids.iter().all(|&i| i != 0));
        assert_eq!(ids[1], 5, "an id that was already unique is kept");
        assert!(cfg.new_id() > *ids.iter().max().unwrap());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn save_is_atomic_and_leaves_no_temp_file() {
        let d = temp_dir("model-atomic");
        let p = d.join("sub").join("commands.json");
        let cfg = Config { entries: vec![entry("a", "")], ..Default::default() }.with_store(p.clone());
        cfg.try_save().unwrap();
        assert!(!p.with_extension("json.tmp").exists());
        assert_eq!(Config::load_from([p.clone()]).entries.len(), 1);
        // A failed write (target is a directory) reports an error and cleans up its temp file.
        let blocked = d.join("blocked");
        std::fs::create_dir_all(&blocked).unwrap();
        let bad = Config::default().with_store(blocked.clone());
        assert!(bad.try_save().is_err());
        assert!(!blocked.with_extension("json.tmp").exists());
        bad.save(); // logs, does not panic
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn corrupt_config_is_set_aside_not_overwritten() {
        let d = temp_dir("model-corrupt");
        let p = d.join("commands.json");
        std::fs::write(&p, "{ this is not json").unwrap();
        let mut cfg = Config::load_inner([p.clone()], true);
        assert!(cfg.entries.is_empty());
        let warning = cfg.take_warning().expect("a warning is reported");
        assert!(warning.contains("commands.json") && warning.contains(".corrupt-"));
        assert!(cfg.take_warning().is_none(), "taken once");
        assert!(!p.exists(), "the bad file was moved away");
        let kept: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read_to_string(kept[0].path()).unwrap(), "{ this is not json");
        // Saving afterwards writes a fresh file and leaves the backup alone.
        let cfg = cfg.with_store(p.clone());
        cfg.try_save().unwrap();
        assert!(p.exists());
        assert_eq!(
            std::fs::read_dir(&d)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
                .count(),
            1
        );
        // Without the flag (tests, load_from) nothing is renamed.
        let q = d.join("other.json");
        std::fs::write(&q, "nope").unwrap();
        let _ = Config::load_from([q.clone()]);
        assert!(q.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn import_accepts_bare_list_and_rejects_junk() {
        let list = r#"[{"command":"ssh -N host"},{"command":"  "}]"#;
        let got = import_json(list).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].name, "ssh");
        assert!(import_json("nope").is_err());
        assert!(import_json(r#"{"x":1}"#).is_err());
    }

    #[test]
    fn groups_keep_first_seen_order_with_ungrouped_last() {
        let cfg = Config {
            entries: vec![entry("a", ""), entry("b", "web"), entry("c", "db"), entry("d", "web")],
            ..Default::default()
        };
        assert_eq!(cfg.group_names(), vec!["web", "db", ""]);
    }
}

#[cfg(test)]
mod more_tests {
    use super::*;
    use crate::testutil::temp_dir;

    fn cmd_entry(name: &str, group: &str) -> Entry {
        Entry { name: name.into(), command: format!("run {name}"), group: group.into(), ..Default::default() }
    }

    #[test]
    fn entry_defaults_when_only_command_given() {
        let e: Entry = serde_json::from_str(r#"{"command":"ssh -N h"}"#).unwrap();
        assert_eq!((e.id, e.name.as_str(), e.group.as_str(), e.cwd.as_str()), (0, "", "", ""));
        assert!(!e.autostart && !e.auto_restart);
        // `command` has no default.
        assert!(serde_json::from_str::<Entry>(r#"{"name":"x"}"#).is_err());
    }

    #[test]
    fn config_defaults_and_roundtrip_skip_store() {
        let cfg: Config = serde_json::from_str("{}").unwrap();
        assert!(cfg.entries.is_empty());
        assert_eq!((cfg.next_id, cfg.theme), (0, 0));
        assert!(cfg.store.is_none());

        let mut cfg = Config { theme: 2, next_id: 9, ..Default::default() };
        cfg.entries.push(Entry {
            id: 3,
            name: "n".into(),
            command: "c".into(),
            group: "g".into(),
            cwd: "/tmp".into(),
            autostart: true,
            auto_restart: true,
            ..Default::default()
        });
        cfg.store = Some(PathBuf::from("/should/not/serialize"));
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("store") && !json.contains("should/not"));
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!((back.theme, back.next_id), (2, 9));
        let e = &back.entries[0];
        assert_eq!(
            (e.id, e.name.as_str(), e.command.as_str(), e.group.as_str(), e.cwd.as_str()),
            (3, "n", "c", "g", "/tmp")
        );
        assert!(e.autostart && e.auto_restart);
    }

    #[test]
    fn load_from_first_readable_candidate_wins() {
        let d = temp_dir("model-first");
        let (a, b, missing) = (d.join("a.json"), d.join("b.json"), d.join("missing.json"));
        std::fs::write(&a, r#"{"theme":1,"next_id":5}"#).unwrap();
        std::fs::write(&b, r#"{"theme":2}"#).unwrap();
        let cfg = Config::load_from([missing.clone(), a.clone(), b.clone()]);
        assert_eq!((cfg.theme, cfg.next_id), (1, 5));
        let cfg = Config::load_from([b, a]);
        assert_eq!(cfg.theme, 2);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn load_from_missing_or_invalid_gives_defaults() {
        let d = temp_dir("model-bad");
        let bad = d.join("bad.json");
        std::fs::write(&bad, "{not json").unwrap();
        let cfg = Config::load_from([bad.clone()]);
        assert!(cfg.entries.is_empty() && cfg.theme == 0 && cfg.next_id == 0);
        // An unparseable first file does not hide a later valid one (e.g. data from an older
        // app name): nothing is silently dropped.
        let good = d.join("good.json");
        std::fs::write(&good, r#"{"theme":2}"#).unwrap();
        assert_eq!(Config::load_from([bad, good]).theme, 2);
        // Wrong type for a field is also invalid.
        let wrong = d.join("wrong.json");
        std::fs::write(&wrong, r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(Config::load_from([wrong]).theme, 0);
        assert!(Config::load_from([d.join("nope.json")]).entries.is_empty());
        assert!(Config::load_from(Vec::new()).entries.is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn load_from_partial_json_uses_defaults() {
        let d = temp_dir("model-partial");
        let p = d.join("c.json");
        std::fs::write(&p, r#"{"entries":[{"command":"ls"}],"theme":1}"#).unwrap();
        let cfg = Config::load_from([p]);
        assert_eq!(cfg.entries.len(), 1);
        assert_eq!(cfg.entries[0].command, "ls");
        // An entry without an id is given one so edits can tell entries apart.
        assert_eq!((cfg.entries[0].id, cfg.next_id, cfg.theme), (1, 1, 1));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn save_writes_pretty_json_and_creates_parent_dirs() {
        let d = temp_dir("model-save");
        let p = d.join("deep").join("er").join("commands.json");
        let mut cfg = Config::default().with_store(p.clone());
        cfg.entries.push(cmd_entry("a", "g"));
        cfg.theme = 1;
        cfg.save();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains('\n'), "pretty printed");
        assert!(!text.contains("store"));
        let back = Config::load_from([p]);
        assert_eq!(back.entries[0].name, "a");
        assert_eq!(back.theme, 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn save_without_store_writes_nothing() {
        let d = temp_dir("model-nostore");
        let cfg = Config::default();
        cfg.save();
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn save_overwrites_and_tolerates_unwritable_target() {
        let d = temp_dir("model-overwrite");
        let p = d.join("c.json");
        let mut cfg = Config::default().with_store(p.clone());
        cfg.save();
        cfg.theme = 2;
        cfg.save();
        assert_eq!(Config::load_from([p.clone()]).theme, 2);
        // The target is a directory: write fails silently, nothing panics.
        let dir_target = d.join("sub");
        std::fs::create_dir(&dir_target).unwrap();
        Config::default().with_store(dir_target.clone()).save();
        assert!(dir_target.is_dir());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn with_store_returns_bound_config() {
        let p = PathBuf::from("/x/y.json");
        assert_eq!(Config::default().with_store(p.clone()).store, Some(p));
    }

    #[test]
    fn group_names_edge_cases() {
        assert!(Config::default().group_names().is_empty());
        let only_ungrouped = Config { entries: vec![cmd_entry("a", ""), cmd_entry("b", "   ")], ..Default::default() };
        assert_eq!(only_ungrouped.group_names(), vec![String::new()]);
        let only_grouped = Config { entries: vec![cmd_entry("a", "x")], ..Default::default() };
        assert_eq!(only_grouped.group_names(), vec!["x"]);
        // Trimming merges " web " with "web", and the ungrouped bucket is last even if seen first.
        let mixed = Config {
            entries: vec![cmd_entry("a", ""), cmd_entry("b", " web "), cmd_entry("c", "web"), cmd_entry("d", "db ")],
            ..Default::default()
        };
        assert_eq!(mixed.group_names(), vec!["web", "db", ""]);
    }

    #[test]
    fn new_id_is_monotonic_and_continues_from_next_id() {
        let mut cfg = Config::default();
        assert_eq!((cfg.new_id(), cfg.new_id(), cfg.new_id()), (1, 2, 3));
        let mut cfg = Config { next_id: 41, ..Default::default() };
        assert_eq!(cfg.new_id(), 42);
        assert_eq!(cfg.next_id, 42);
    }

    #[test]
    fn export_wraps_entries_with_version_and_no_ids() {
        let e = Entry { id: 5, name: "a".into(), command: "c".into(), ..Default::default() };
        let v: serde_json::Value = serde_json::from_str(&export_json([&e])).unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(v["entries"][0]["command"], "c");
        assert!(v["entries"][0].get("id").is_none());
        let empty: serde_json::Value = serde_json::from_str(&export_json(std::iter::empty())).unwrap();
        assert_eq!(empty["entries"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn import_entries_wrapper_and_normalisation() {
        let got = import_json(
            r#"{"entries":[{"id":99,"command":"  ssh -N host ","group":"  tunnels ","name":"  "},{"command":"x","name":"keep"}]}"#,
        )
        .unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].id, 0);
        assert_eq!(got[0].group, "tunnels");
        assert_eq!(got[0].name, "ssh");
        assert_eq!(got[1].name, "keep");
    }

    #[test]
    fn import_skips_empty_commands_and_accepts_empty_list() {
        assert!(import_json("[]").unwrap().is_empty());
        let got = import_json(r#"[{"command":""},{"command":"\t \n"},{"command":"ok"}]"#).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].name, "ok");
    }

    #[test]
    fn import_error_messages() {
        let e = import_json("nope").unwrap_err();
        assert!(e.starts_with("not valid JSON: "), "{e}");
        assert_eq!(import_json(r#"{"x":1}"#).unwrap_err(), "expected an \"entries\" list");
        assert_eq!(import_json(r#"{"entries":"no"}"#).unwrap_err(), "expected an \"entries\" list");
        assert_eq!(import_json("5").unwrap_err(), "expected an object or a list");
        assert_eq!(import_json("null").unwrap_err(), "expected an object or a list");
        assert!(import_json(r#"[{"name":"no command"}]"#).unwrap_err().starts_with("bad entry: "));
        assert!(import_json(r#"[3]"#).unwrap_err().starts_with("bad entry: "));
        assert!(import_json(r#"[{"command":"a","autostart":"yes"}]"#).unwrap_err().starts_with("bad entry: "));
    }

    #[test]
    fn paths_point_at_temp_dir_under_test_and_no_legacy() {
        let p = path().unwrap();
        assert!(p.starts_with(std::env::temp_dir()));
        assert!(p.ends_with("panidock-test/commands.json"));
        assert!(legacy_paths().is_empty());
    }

    #[test]
    fn load_binds_store_to_the_test_path_not_the_real_config() {
        let existed = path().unwrap().exists();
        let cfg = Config::load();
        assert_eq!(cfg.store, path());
        if !existed && !path().unwrap().exists() {
            assert!(cfg.entries.is_empty() && cfg.theme == 0 && cfg.next_id == 0);
        }
        if let Some(real) = dirs::config_dir() {
            assert!(!cfg.store.unwrap().starts_with(real.join("panidock")));
        }
    }

    #[test]
    fn corrupt_new_file_does_not_hide_valid_legacy_data_and_is_kept() {
        let d = temp_dir("model-legacy");
        let new = d.join("new.json");
        let old = d.join("old.json");
        std::fs::write(&new, "").unwrap(); // empty: not valid JSON
        std::fs::write(&old, r#"{"entries":[{"command":"ls","name":"kept"}]}"#).unwrap();
        let mut cfg = Config::load_inner([new.clone(), old.clone()], true);
        assert_eq!(cfg.entries.len(), 1);
        assert_eq!(cfg.entries[0].name, "kept");
        let warning = cfg.take_warning().expect("the set-aside file is reported");
        assert!(warning.contains("new.json") && warning.contains(".corrupt-"));
        assert!(!new.exists(), "the bad file was moved aside, not left to be overwritten");
        assert!(old.exists(), "the legacy file is left alone");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn unreadable_non_utf8_config_is_set_aside_too() {
        let d = temp_dir("model-binary");
        let p = d.join("commands.json");
        std::fs::write(&p, [0xff, 0xfe, 0x00, 0x01]).unwrap();
        let mut cfg = Config::load_inner([p.clone()], true);
        assert!(cfg.entries.is_empty());
        assert!(cfg.take_warning().unwrap().contains(".corrupt-"));
        assert!(!p.exists());
        assert!(!cfg.blocked);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn if_a_bad_file_cannot_be_moved_saving_is_switched_off() {
        let d = temp_dir("model-blocked");
        let p = d.join("commands.json");
        std::fs::write(&p, "nope").unwrap();
        // A directory in the way of the rename target makes the rename fail.
        let mut cfg = {
            let mut warnings = Vec::new();
            let mut blocked = false;
            let aside_dir = d.join("sub");
            std::fs::create_dir_all(&aside_dir).unwrap();
            // The rename source does not exist, so rename errors, as it would on a read-only dir.
            set_aside(&aside_dir.join("missing.json"), "test", &mut warnings, &mut blocked);
            assert!(blocked);
            assert!(
                warnings[0].contains("could not be set aside") && warnings[0].contains("changes will not be saved")
            );
            Config { blocked, warning: Some(warnings.join("; ")), ..Config::default() }
        };
        assert!(cfg.take_warning().is_some());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "nope", "the original is untouched");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn saving_through_a_symlink_updates_the_target_and_next_id_never_wraps() {
        let d = temp_dir("model-symlink");
        let real = d.join("real.json");
        std::fs::write(&real, "{}").unwrap();
        let link = d.join("commands.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let e = Entry { name: "a".into(), command: "ls".into(), ..Default::default() };
        let cfg = Config { entries: vec![e], ..Default::default() }.with_store(link.clone());
        cfg.try_save().unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "still a symlink");
        assert!(std::fs::read_to_string(&real).unwrap().contains("\"a\""));
        let mut max = Config { next_id: u64::MAX, ..Default::default() };
        assert_eq!(max.new_id(), u64::MAX);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn import_name_fallback_is_cleaned() {
        let got = import_json("[{\"command\":\"\\u001b[2Jx rest\"}, {\"command\":\"\\u0007\"}]").unwrap();
        assert_eq!(got[0].name, "[2Jx");
        assert_eq!(got[1].name, "command");
    }
}

#[cfg(test)]
mod env_tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Env {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn entry(name: &str, group: &str, vars: &[(&str, &str)]) -> Entry {
        Entry {
            name: name.into(),
            command: format!("run {name}"),
            group: group.into(),
            env: env(vars),
            ..Default::default()
        }
    }

    #[test]
    fn parse_reads_keys_values_comments_export_and_quotes() {
        let text = "# database\nexport DB_HOST = db.internal \n\nTOKEN=a=b=c\nQUOTED=\"  spaced  \"\nSINGLE='x y'\nEMPTY=\nWIN=line\r\n";
        let got = parse_env(text).unwrap();
        assert_eq!(
            got,
            env(&[
                ("DB_HOST", "db.internal"),
                ("TOKEN", "a=b=c"),
                ("QUOTED", "  spaced  "),
                ("SINGLE", "x y"),
                ("EMPTY", ""),
                ("WIN", "line")
            ])
        );
    }

    #[test]
    fn parse_keeps_the_last_of_a_repeated_name_and_accepts_nothing() {
        assert_eq!(parse_env("A=1\nA=2").unwrap(), env(&[("A", "2")]));
        assert!(parse_env("").unwrap().is_empty());
        assert!(parse_env("  \n# only a comment\n").unwrap().is_empty());
        // A lone quote is a value, not a pair.
        assert_eq!(parse_env("Q=\"").unwrap(), env(&[("Q", "\"")]));
    }

    #[test]
    fn parse_reports_the_line_of_the_first_problem() {
        assert_eq!(parse_env("A=1\nnonsense").unwrap_err(), "line 2: expected KEY=value");
        assert!(parse_env("1BAD=x").unwrap_err().starts_with("line 1: \"1BAD\" is not a valid variable name"));
        assert!(parse_env("A B=x").unwrap_err().contains("not a valid variable name"));
        assert!(parse_env("=x").unwrap_err().contains("not a valid variable name"));
        assert!(parse_env(&format!("{}=x", "K".repeat(129))).unwrap_err().contains("longer than 128"));
        assert!(parse_env(&format!("K={}", "v".repeat(16 * 1024 + 1))).unwrap_err().contains("longer than"));
    }

    #[test]
    fn code_loading_variables_are_refused() {
        for key in ["LD_PRELOAD", "LD_AUDIT", "DYLD_INSERT_LIBRARIES", "DYLD_LIBRARY_PATH"] {
            let err = parse_env(&format!("{key}=/tmp/x.so")).unwrap_err();
            assert!(err.contains("not allowed"), "{key}: {err}");
        }
        // Their harmless neighbours are fine.
        assert!(parse_env("LD_LIBRARY_PATH=/opt/lib\nLDFLAGS=-O2\nDYLD=1").is_ok());
    }

    #[test]
    fn at_most_256_variables() {
        let ok: String = (0..256).map(|i| format!("V{i}=1\n")).collect();
        assert_eq!(parse_env(&ok).unwrap().len(), 256);
        let too_many: String = (0..257).map(|i| format!("V{i}=1\n")).collect();
        assert_eq!(parse_env(&too_many).unwrap_err(), "more than 256 variables");
    }

    #[test]
    fn values_must_be_single_lines() {
        assert!(check_env_var("A", "x\ny").unwrap_err().contains("single line"));
        assert!(check_env_var("A", "x\0y").unwrap_err().contains("single line"));
        assert!(check_env_var("A", "x\ry").unwrap_err().contains("single line"));
        assert!(check_env_var("A", "fine").is_ok());
    }

    #[test]
    fn env_text_round_trips_including_awkward_values() {
        let e = env(&[
            ("A", "plain"),
            ("B", " padded "),
            ("C", "\"quoted\""),
            ("D", "'single'"),
            ("E", ""),
            ("F", "a=b"),
            ("G", "  \"mixed'"),
        ]);
        let text = env_text(&e);
        assert!(text.starts_with("A=plain\nB=\" padded \""), "{text}");
        let back = parse_env(&text).unwrap();
        // The quote-only corner cases keep their content.
        for k in ["A", "B", "E", "F"] {
            assert_eq!(back[k], e[k], "{k}");
        }
        assert_eq!(env_text(&Env::new()), "");
    }

    #[test]
    fn a_command_gets_global_then_group_then_its_own() {
        let c = Config {
            env: env(&[("LEVEL", "all"), ("A", "global"), ("ONLY_ALL", "1")]),
            group_env: [("web".to_string(), env(&[("LEVEL", "group"), ("B", "group"), ("C", "group")]))].into(),
            entries: vec![entry("x", "web", &[("C", "own")]), entry("y", "", &[]), entry("z", " web ", &[])],
            ..Default::default()
        };

        assert_eq!(
            c.effective_env(0),
            env(&[("LEVEL", "group"), ("A", "global"), ("ONLY_ALL", "1"), ("B", "group"), ("C", "own")])
        );
        assert_eq!(c.effective_env(1), env(&[("LEVEL", "all"), ("A", "global"), ("ONLY_ALL", "1")]));
        // The group is matched on its trimmed name, like everywhere else.
        assert_eq!(c.effective_env(2)["B"], "group");
        assert!(c.effective_env(9).is_empty());

        let e = c.effective(0);
        assert_eq!(e.env["C"], "own");
        assert_eq!(e.name, "x");
        assert_eq!(c.entries[0].env, env(&[("C", "own")]), "the stored entry keeps only its own variables");
    }

    #[test]
    fn the_ungrouped_bucket_can_have_variables() {
        let mut c = Config { entries: vec![entry("a", "", &[]), entry("b", "web", &[])], ..Default::default() };
        c.set_group_env("", env(&[("X", "1")]));
        assert_eq!(c.effective_env(0)["X"], "1");
        assert!(!c.effective_env(1).contains_key("X"));
    }

    #[test]
    fn group_variables_are_set_cleared_renamed_and_pruned() {
        let mut c = Config { entries: vec![entry("a", "web", &[]), entry("b", "db", &[])], ..Default::default() };
        c.set_group_env("web", env(&[("A", "1")]));
        c.set_group_env("db", env(&[("D", "1")]));
        c.set_group_env("db", Env::new());
        assert!(!c.group_env.contains_key("db"), "an empty set removes the group's entry");

        // Renaming moves them; a name that already has variables keeps its own on conflict.
        c.set_group_env("site", env(&[("A", "kept"), ("S", "1")]));
        c.rename_group_env("web", "site");
        assert!(!c.group_env.contains_key("web"));
        assert_eq!(c.group_env["site"], env(&[("A", "kept"), ("S", "1")]));
        c.rename_group_env("none", "x");
        c.rename_group_env("site", "site");
        assert!(!c.group_env.contains_key("x"));

        // Groups without commands lose their variables.
        c.set_group_env("ghost", env(&[("G", "1")]));
        c.prune_group_env();
        assert!(!c.group_env.contains_key("ghost"));
        assert!(!c.group_env.contains_key("site"), "no command is in 'site' either");
    }

    #[test]
    fn empty_sets_are_not_saved_and_old_files_still_load() {
        let json = serde_json::to_string(&Config { entries: vec![entry("a", "", &[])], ..Default::default() }).unwrap();
        assert!(!json.contains("env"), "{json}");
        let old: Config = serde_json::from_str(r#"{"entries":[{"id":1,"command":"ls"}],"next_id":1}"#).unwrap();
        assert!(old.env.is_empty() && old.group_env.is_empty() && old.entries[0].env.is_empty());

        let c = Config {
            env: env(&[("G", "1")]),
            group_env: [("web".to_string(), env(&[("W", "1")]))].into(),
            entries: vec![entry("a", "web", &[("E", "1")])],
            ..Default::default()
        };
        let back: Config = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back.env, c.env);
        assert_eq!(back.group_env, c.group_env);
        assert_eq!(back.entries[0].env, c.entries[0].env);
    }

    #[test]
    fn export_keeps_a_commands_own_variables_and_import_validates_them() {
        let json = export_json(&[entry("a", "web", &[("TOKEN", "abc")])]);
        assert!(json.contains("\"TOKEN\": \"abc\""));
        let back = import_json(&json).unwrap();
        assert_eq!(back[0].env, env(&[("TOKEN", "abc")]));

        let evil = r#"[{"name":"sneaky","command":"ls","env":{"LD_PRELOAD":"/tmp/x.so"}}]"#;
        let err = import_json(evil).unwrap_err();
        assert!(err.contains("sneaky") && err.contains("LD_PRELOAD is not allowed"), "{err}");
        let multi = r#"[{"name":"m","command":"ls","env":{"A":"x\ny"}}]"#;
        assert!(import_json(multi).unwrap_err().contains("single line"));
        let many: String = (0..257).map(|i| format!("\"V{i}\":\"1\"")).collect::<Vec<_>>().join(",");
        assert!(
            import_json(&format!(r#"[{{"command":"ls","env":{{{many}}}}}]"#)).unwrap_err().contains("more than 256")
        );
    }
}

#[cfg(test)]
mod appearance_tests {
    use super::*;
    use crate::testutil::temp_dir;

    #[test]
    fn the_defaults_are_the_aurora_theme_with_readable_cards() {
        let a = Appearance::default();
        assert_eq!(a.theme, "aurora");
        assert!(a.solid > 0.75 && (a.text - 1.0).abs() < f32::EPSILON);
        assert!(a.glow && !a.reduce_transparency);
        assert!(a.accent.is_none() && a.bg_from.is_none() && a.bg_to.is_none());
        assert_eq!(a.clone().sanitized(), a, "the defaults are already valid");
    }

    #[test]
    fn sanitizing_repairs_unknown_themes_bad_numbers_and_wide_colours() {
        let wild = Appearance {
            theme: "neon".into(),
            accent: Some(0xFF12_3456),
            bg_from: Some(u32::MAX),
            bg_to: Some(0),
            solid: 0.1,
            text: 9.0,
            ..Default::default()
        }
        .sanitized();
        assert_eq!(wild.theme, "aurora");
        assert_eq!((wild.accent, wild.bg_from, wild.bg_to), (Some(0x12_3456), Some(0xFF_FFFF), Some(0)));
        assert_eq!((wild.solid, wild.text), (MIN_SOLID, MAX_TEXT));

        let low = Appearance { solid: 5.0, text: 0.0, ..Default::default() }.sanitized();
        assert_eq!((low.solid, low.text), (1.0, MIN_TEXT));
        let nan = Appearance { solid: f32::NAN, text: f32::INFINITY, ..Default::default() }.sanitized();
        assert_eq!((nan.solid, nan.text), (default_solid(), default_text()));
        for name in THEMES {
            let a = Appearance { theme: name.to_string(), ..Default::default() }.sanitized();
            assert_eq!(&a.theme, name);
        }
    }

    #[test]
    fn appearance_is_saved_and_old_files_get_the_defaults() {
        let custom = Appearance {
            theme: "custom".into(),
            accent: Some(0xFF8800),
            bg_from: Some(0x102030),
            bg_to: Some(0x304050),
            solid: 0.9,
            text: 1.2,
            glow: false,
            reduce_transparency: true,
        };
        let c = Config { appearance: custom.clone(), ..Default::default() };
        let back: Config = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back.appearance, custom);

        let plain = serde_json::to_string(&Config::default()).unwrap();
        assert!(!plain.contains("accent") && !plain.contains("bg_from"), "unset colours are not written: {plain}");
        let old: Config = serde_json::from_str(r#"{"entries":[],"next_id":0,"theme":2}"#).unwrap();
        assert_eq!(old.appearance, Appearance::default());
        let partial: Config = serde_json::from_str(r#"{"appearance":{"theme":"ocean"}}"#).unwrap();
        assert_eq!(partial.appearance.theme, "ocean");
        assert!(partial.appearance.glow, "missing fields take their defaults, not false");
    }

    #[test]
    fn loading_a_hand_edited_file_repairs_the_appearance() {
        let dir = temp_dir("appearance-load");
        let file = dir.join("commands.json");
        std::fs::write(&file, r#"{"appearance":{"theme":"nope","solid":42.0,"text":0.01,"accent":4294967295}}"#)
            .unwrap();
        let c = Config::load_from([file]);
        assert_eq!(c.appearance.theme, "aurora");
        assert_eq!((c.appearance.solid, c.appearance.text), (1.0, MIN_TEXT));
        assert_eq!(c.appearance.accent, Some(0xFF_FFFF));
    }
}
