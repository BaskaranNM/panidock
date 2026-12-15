use serde::{Deserialize, Serialize};
use std::path::PathBuf;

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
        Entry { id: 7, name: name.into(), command: format!("run {name}"), group: group.into(), auto_restart: true, ..Default::default() }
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
        let kept: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".corrupt-")).collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read_to_string(kept[0].path()).unwrap(), "{ this is not json");
        // Saving afterwards writes a fresh file and leaves the backup alone.
        let cfg = cfg.with_store(p.clone());
        cfg.try_save().unwrap();
        assert!(p.exists());
        assert_eq!(std::fs::read_dir(&d).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".corrupt-")).count(), 1);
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
        let cfg = Config { entries: vec![entry("a", ""), entry("b", "web"), entry("c", "db"), entry("d", "web")], ..Default::default() };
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
        cfg.entries.push(Entry { id: 3, name: "n".into(), command: "c".into(), group: "g".into(), cwd: "/tmp".into(), autostart: true, auto_restart: true });
        cfg.store = Some(PathBuf::from("/should/not/serialize"));
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("store") && !json.contains("should/not"));
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!((back.theme, back.next_id), (2, 9));
        let e = &back.entries[0];
        assert_eq!((e.id, e.name.as_str(), e.command.as_str(), e.group.as_str(), e.cwd.as_str()), (3, "n", "c", "g", "/tmp"));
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
            assert!(warnings[0].contains("could not be set aside") && warnings[0].contains("changes will not be saved"));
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
