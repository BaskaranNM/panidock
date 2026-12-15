//! Installs the Claude Code skill that teaches an agent to use the `panidock` CLI, so there is
//! nothing to copy by hand. The skill text is embedded in the binary. It pre-approves only the
//! read-only commands; start/stop/restart stay under the session's own permission prompts.

use std::io;
use std::path::{Path, PathBuf};

const TEMPLATE: &str = include_str!("../skills/panidock/SKILL.md");
const MARKER: &str = "<!-- panidock-managed";

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Installed(PathBuf),
    Updated(PathBuf),
    UpToDate(PathBuf),
    /// A skill file we did not write is there; left untouched.
    Kept(PathBuf),
    /// Claude Code is not set up here and creating its folder was not requested.
    NoClaude,
}

pub fn skill_text() -> String {
    TEMPLATE.replace("{{version}}", env!("CARGO_PKG_VERSION"))
}

/// Claude Code's config folder: `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn claude_dir() -> Option<PathBuf> {
    if cfg!(test) {
        // Unit tests must never write into the developer's real ~/.claude.
        return Some(std::env::temp_dir().join("panidock-test-claude"));
    }
    claude_dir_from(std::env::var_os("CLAUDE_CONFIG_DIR"), dirs::home_dir())
}

/// The resolution rule behind `claude_dir`, with its inputs passed in.
fn claude_dir_from(env: Option<std::ffi::OsString>, home: Option<PathBuf>) -> Option<PathBuf> {
    match env {
        Some(d) if !d.is_empty() => Some(PathBuf::from(d)),
        _ => Some(home?.join(".claude")),
    }
}

pub fn skill_path(claude: &Path) -> PathBuf {
    claude.join("skills").join("panidock").join("SKILL.md")
}

fn is_foreign_read_error(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::PermissionDenied)
}

/// Ours only if the marker starts a line, as we write it; a file that merely mentions it in
/// the middle of other text is somebody else's.
fn is_managed(text: &str) -> bool {
    text.lines().any(|l| l.starts_with(MARKER))
}

/// Write or refresh the skill. `create_dir` lets an explicit `setup` create the Claude folder;
/// the automatic path passes false so it never creates one for users without Claude Code.
pub fn install(claude: &Path, create_dir: bool, force: bool) -> io::Result<Outcome> {
    if !claude.is_dir() && !create_dir {
        return Ok(Outcome::NoClaude);
    }
    let path = skill_path(claude);
    let wanted = skill_text();
    let existing = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        // Present but unreadable (not UTF-8, no permission): someone's file, not ours.
        Err(e) if is_foreign_read_error(&e) && !force => return Ok(Outcome::Kept(path)),
        Err(e) if is_foreign_read_error(&e) => Some(String::new()),
        // Absent (or its parent is not a directory; creating it below then reports the problem).
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => None,
        // Anything else (I/O error...): do not guess, and do not overwrite.
        Err(e) => return Err(e),
    };
    match &existing {
        Some(cur) if *cur == wanted => return Ok(Outcome::UpToDate(path)),
        Some(cur) if !is_managed(cur) && !force => return Ok(Outcome::Kept(path)),
        _ => {}
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Temp file + rename: a crash must not leave a truncated skill that no longer looks like ours.
    let tmp = path.with_extension("md.tmp");
    std::fs::write(&tmp, wanted).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    std::fs::rename(&tmp, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(if existing.is_some() { Outcome::Updated(path) } else { Outcome::Installed(path) })
}

/// Remove the skill if we wrote it (or `force`). Returns whether anything was removed.
pub fn remove(claude: &Path, force: bool) -> io::Result<bool> {
    let path = skill_path(claude);
    let cur = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if is_foreign_read_error(&e) && force => String::new(),
        Err(_) => return Ok(false),
    };
    if !is_managed(&cur) && !force {
        return Ok(false);
    }
    std::fs::remove_file(&path)?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::remove_dir(dir);
    }
    Ok(true)
}

/// Quiet best-effort install at app start. Returns the outcome only when something changed.
pub fn auto_install() -> Option<Outcome> {
    auto_install_in(&claude_dir()?)
}

fn allowed_tools(text: &str) -> Option<&str> {
    text.lines().find(|l| l.starts_with("allowed-tools:"))
}

fn auto_install_in(claude: &Path) -> Option<Outcome> {
    // A file we wrote earlier is refreshed silently only while it grants exactly the same
    // permissions; an update that changes them needs a deliberate `panidock setup`.
    if let Ok(cur) = std::fs::read_to_string(skill_path(claude))
        && is_managed(&cur)
        && allowed_tools(&cur) != allowed_tools(&skill_text())
    {
        return None;
    }
    match install(claude, false, false) {
        Ok(o @ (Outcome::Installed(_) | Outcome::Updated(_))) => Some(o),
        _ => None,
    }
}

/// `panidock setup [--force] [--remove]`
pub fn cli_setup(args: &[String]) -> Result<(), (i32, String)> {
    let (mut force, mut remove_it) = (false, false);
    for a in args {
        match a.as_str() {
            "--force" => force = true,
            "--remove" => remove_it = true,
            other => return Err((1, format!("setup: unknown option {other}"))),
        }
    }
    let claude = claude_dir().ok_or((1, "cannot find your home folder".to_string()))?;
    let io_err = |e: io::Error| (1, format!("setup failed: {e}"));
    if remove_it {
        let msg = if remove(&claude, force).map_err(io_err)? {
            "Removed the Claude Code skill."
        } else {
            "Nothing to remove (no skill installed by panidock)."
        };
        println!("{msg}");
        return Ok(());
    }
    match install(&claude, true, force).map_err(io_err)? {
        Outcome::Installed(p) => println!("Installed the Claude Code skill: {}", p.display()),
        Outcome::Updated(p) => println!("Updated the Claude Code skill: {}", p.display()),
        Outcome::UpToDate(p) => println!("Claude Code skill is already up to date: {}", p.display()),
        Outcome::Kept(p) => {
            println!("{} exists and was not written by panidock; left as is (use --force to replace).", p.display())
        }
        Outcome::NoClaude => unreachable!("setup always creates the folder"),
    }
    Ok(())
}

/// One-line result for the app's menu actions.
pub fn setup_message(claude: &Path, remove_it: bool) -> String {
    if remove_it {
        return match remove(claude, false) {
            Ok(true) => "Claude Code skill removed".into(),
            Ok(false) => "No panidock skill to remove".into(),
            Err(e) => format!("Skill removal failed: {e}"),
        };
    }
    match install(claude, true, false) {
        Ok(Outcome::Installed(_)) => "Claude Code skill installed".into(),
        Ok(Outcome::Updated(_)) => "Claude Code skill updated".into(),
        Ok(Outcome::UpToDate(_)) => "Claude Code skill is already up to date".into(),
        Ok(Outcome::Kept(_)) => {
            "A skill you edited is already there; left unchanged (panidock setup --force replaces it)".into()
        }
        Ok(Outcome::NoClaude) => "Claude Code folder not found".into(),
        Err(e) => format!("Skill install failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{lock, temp_dir};

    fn old_managed() -> String {
        format!("---\nname: panidock\n---\n{MARKER} v0.0.1: old -->\nold body\n")
    }

    fn write_skill(claude: &Path, text: &str) -> PathBuf {
        let p = skill_path(claude);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    /// Wipe whatever a previous test left at the cfg(test) default Claude folder.
    fn reset_default() -> PathBuf {
        let d = claude_dir().unwrap();
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_file(&d);
        d
    }

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn skill_text_substitutes_version_and_is_managed() {
        let t = skill_text();
        assert!(!t.contains("{{version}}"));
        assert!(t.contains(&format!("v{}", env!("CARGO_PKG_VERSION"))));
        assert!(t.contains(MARKER));
        assert!(is_managed(&t));
        assert!(!is_managed("just a hand-written skill"));
    }

    #[test]
    fn skill_preapproves_only_read_only_commands() {
        let t = skill_text();
        let front = t.strip_prefix("---\n").and_then(|r| r.split("\n---").next()).expect("front matter");
        let allowed = front.lines().find(|l| l.starts_with("allowed-tools:")).expect("allowed-tools line");
        assert!(allowed.contains("status") && allowed.contains("logs"), "{allowed}");
        for forbidden in ["start", "stop", "restart"] {
            assert!(!allowed.contains(forbidden), "allowed-tools pre-approves {forbidden:?}: {allowed}");
        }
        // Every pre-approved pattern is scoped to a read-only subcommand (no bare `panidock:*`).
        let value = allowed.trim_start_matches("allowed-tools:").trim();
        for pat in value.split(", ") {
            assert!(
                pat == "Bash(panidock status:*)" || pat == "Bash(panidock logs:*)",
                "unexpected pre-approved tool {pat:?}"
            );
        }
    }

    #[test]
    fn claude_dir_from_honours_env_and_falls_back() {
        let home = Some(PathBuf::from("/home/u"));
        assert_eq!(claude_dir_from(Some("/custom".into()), home.clone()), Some(PathBuf::from("/custom")));
        assert_eq!(claude_dir_from(Some("".into()), home.clone()), Some(PathBuf::from("/home/u/.claude")));
        assert_eq!(claude_dir_from(None, home), Some(PathBuf::from("/home/u/.claude")));
        assert_eq!(claude_dir_from(None, None), None);
        assert_eq!(claude_dir_from(Some("/custom".into()), None), Some(PathBuf::from("/custom")));
    }

    #[test]
    fn claude_dir_in_tests_is_a_temp_folder_even_with_env_set() {
        let _g = lock();
        let saved = std::env::var_os("CLAUDE_CONFIG_DIR");
        unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", "/definitely/not/used") };
        let d = claude_dir().unwrap();
        match saved {
            Some(v) => unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", v) },
            None => unsafe { std::env::remove_var("CLAUDE_CONFIG_DIR") },
        }
        assert!(d.starts_with(std::env::temp_dir()));
        assert!(d.ends_with("panidock-test-claude"));
    }

    #[test]
    fn skill_path_layout() {
        assert_eq!(skill_path(Path::new("/c")), PathBuf::from("/c/skills/panidock/SKILL.md"));
    }

    #[test]
    fn install_without_claude_folder_is_noclaude() {
        let d = temp_dir("agent-noclaude");
        let missing = d.join("nope");
        assert_eq!(install(&missing, false, false).unwrap(), Outcome::NoClaude);
        assert_eq!(install(&missing, false, true).unwrap(), Outcome::NoClaude);
        assert!(!missing.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn install_creates_folder_when_asked_then_is_up_to_date() {
        let d = temp_dir("agent-create");
        let claude = d.join("claude");
        let p = skill_path(&claude);
        assert_eq!(install(&claude, true, false).unwrap(), Outcome::Installed(p.clone()));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), skill_text());
        assert_eq!(install(&claude, true, false).unwrap(), Outcome::UpToDate(p.clone()));
        assert_eq!(install(&claude, false, false).unwrap(), Outcome::UpToDate(p));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn install_into_existing_folder_without_create_dir() {
        let d = temp_dir("agent-existing");
        assert_eq!(install(&d, false, false).unwrap(), Outcome::Installed(skill_path(&d)));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn install_updates_older_managed_file() {
        let d = temp_dir("agent-update");
        let p = write_skill(&d, &old_managed());
        assert_eq!(install(&d, false, false).unwrap(), Outcome::Updated(p.clone()));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), skill_text());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn install_keeps_hand_written_file_unless_forced() {
        let d = temp_dir("agent-kept");
        let p = write_skill(&d, "my own skill\n");
        assert_eq!(install(&d, false, false).unwrap(), Outcome::Kept(p.clone()));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "my own skill\n");
        assert_eq!(install(&d, true, false).unwrap(), Outcome::Kept(p.clone()));
        assert_eq!(install(&d, false, true).unwrap(), Outcome::Updated(p.clone()));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), skill_text());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn install_reports_io_errors() {
        let d = temp_dir("agent-ioerr");
        let file = d.join("claude-is-a-file");
        std::fs::write(&file, "x").unwrap();
        assert!(install(&file, true, false).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn remove_managed_file_and_cleans_empty_dir() {
        let d = temp_dir("agent-remove");
        write_skill(&d, &skill_text());
        assert!(remove(&d, false).unwrap());
        assert!(!skill_path(&d).exists());
        assert!(!d.join("skills").join("panidock").exists(), "empty skill folder removed");
        assert!(d.join("skills").exists(), "shared skills folder untouched");
        assert!(!remove(&d, false).unwrap(), "second removal finds nothing");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn remove_keeps_user_file_unless_forced_and_keeps_nonempty_dir() {
        let d = temp_dir("agent-remove-user");
        let p = write_skill(&d, "mine");
        assert!(!remove(&d, false).unwrap());
        assert!(p.exists());
        std::fs::write(p.parent().unwrap().join("extra.md"), "keep me").unwrap();
        assert!(remove(&d, true).unwrap());
        assert!(!p.exists());
        assert!(p.parent().unwrap().join("extra.md").exists(), "folder with other files is left alone");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn remove_missing_is_false() {
        let d = temp_dir("agent-remove-missing");
        assert!(!remove(&d, false).unwrap());
        assert!(!remove(&d, true).unwrap());
        assert!(!remove(&d.join("nope"), true).unwrap());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn remove_surfaces_io_error() {
        use std::os::unix::fs::PermissionsExt;
        let d = temp_dir("agent-remove-err");
        let p = write_skill(&d, &skill_text());
        let dir = p.parent().unwrap().to_path_buf();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let res = remove(&d, false);
        let msg = setup_message(&d, true);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        // Root ignores directory permissions; only assert the error path when it applied.
        if res.is_err() {
            assert!(msg.starts_with("Skill removal failed: "), "{msg}");
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn auto_install_only_reports_changes() {
        let _g = lock();
        let d = reset_default();
        assert!(auto_install().is_none(), "no Claude folder: nothing created");
        assert!(!d.exists());

        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(auto_install(), Some(Outcome::Installed(skill_path(&d))));
        assert!(auto_install().is_none(), "up to date");

        // An older copy that grants the same tools is refreshed silently...
        std::fs::write(skill_path(&d), skill_text().replace("Panidock", "Old name")).unwrap();
        assert_eq!(auto_install(), Some(Outcome::Updated(skill_path(&d))));
        // ...one that grants different tools waits for an explicit `panidock setup`.
        std::fs::write(skill_path(&d), old_managed()).unwrap();
        assert!(auto_install().is_none());
        assert_eq!(std::fs::read_to_string(skill_path(&d)).unwrap(), old_managed());

        std::fs::write(skill_path(&d), "hand written").unwrap();
        assert!(auto_install().is_none(), "kept file is not a change");
        assert_eq!(std::fs::read_to_string(skill_path(&d)).unwrap(), "hand written");

        // An I/O failure is swallowed.
        std::fs::remove_dir_all(&d).unwrap();
        std::fs::write(&d, "a file where the folder should be").unwrap();
        assert!(auto_install().is_none());
        reset_default();
    }

    #[test]
    fn cli_setup_install_force_and_remove() {
        let _g = lock();
        let d = reset_default();
        let p = skill_path(&d);

        assert_eq!(cli_setup(&[]), Ok(()));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), skill_text());
        assert_eq!(cli_setup(&[]), Ok(()), "up to date");

        std::fs::write(&p, old_managed()).unwrap();
        assert_eq!(cli_setup(&[]), Ok(()), "updated");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), skill_text());

        std::fs::write(&p, "mine").unwrap();
        assert_eq!(cli_setup(&[]), Ok(()), "kept");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "mine");
        assert_eq!(cli_setup(&args(&["--force"])), Ok(()));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), skill_text());

        assert_eq!(cli_setup(&args(&["--remove"])), Ok(()));
        assert!(!p.exists());
        assert_eq!(cli_setup(&args(&["--remove"])), Ok(()), "nothing to remove");

        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "mine").unwrap();
        assert_eq!(cli_setup(&args(&["--remove"])), Ok(()));
        assert!(p.exists(), "user-owned skill kept without --force");
        assert_eq!(cli_setup(&args(&["--remove", "--force"])), Ok(()));
        assert!(!p.exists());
        reset_default();
    }

    #[test]
    fn cli_setup_rejects_unknown_option() {
        let err = cli_setup(&args(&["--bogus"])).unwrap_err();
        assert_eq!(err, (1, "setup: unknown option --bogus".to_string()));
        assert_eq!(cli_setup(&args(&["--force", "-x"])).unwrap_err().0, 1);
    }

    #[test]
    fn cli_setup_reports_io_failure() {
        let _g = lock();
        let d = reset_default();
        std::fs::write(&d, "a file, not a folder").unwrap();
        let (code, msg) = cli_setup(&[]).unwrap_err();
        assert_eq!(code, 1);
        assert!(msg.starts_with("setup failed: "), "{msg}");
        reset_default();
    }

    #[test]
    fn setup_message_every_branch() {
        let d = temp_dir("agent-msg");
        assert_eq!(setup_message(&d, true), "No panidock skill to remove");
        assert_eq!(setup_message(&d, false), "Claude Code skill installed");
        assert_eq!(setup_message(&d, false), "Claude Code skill is already up to date");
        std::fs::write(skill_path(&d), old_managed()).unwrap();
        assert_eq!(setup_message(&d, false), "Claude Code skill updated");
        assert_eq!(setup_message(&d, true), "Claude Code skill removed");
        write_skill(&d, "mine");
        assert!(setup_message(&d, false).starts_with("A skill you edited is already there"));
        assert_eq!(setup_message(&d, true), "No panidock skill to remove", "user file is never removed from the menu");
        assert_eq!(std::fs::read_to_string(skill_path(&d)).unwrap(), "mine");

        // install creates a missing folder, so NoClaude is not reachable here; an I/O error is.
        let file = d.join("a-file");
        std::fs::write(&file, "x").unwrap();
        assert!(setup_message(&file, false).starts_with("Skill install failed: "));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn unreadable_skill_file_is_kept_not_overwritten() {
        let dir = crate::testutil::temp_dir("agent-unreadable");
        let path = skill_path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, [0xff, 0xfe, 0xfd]).unwrap(); // not valid UTF-8
        assert_eq!(install(&dir, true, false).unwrap(), Outcome::Kept(path.clone()));
        assert_eq!(std::fs::read(&path).unwrap(), vec![0xff, 0xfe, 0xfd], "left exactly as it was");
        assert!(!remove(&dir, false).unwrap(), "not ours, so not removed");
        assert!(path.exists());
        // An explicit --force replaces / removes it.
        assert!(matches!(install(&dir, true, true).unwrap(), Outcome::Updated(_)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), skill_text());
        std::fs::write(&path, [0xff]).unwrap();
        assert!(remove(&dir, true).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn auto_install_never_changes_what_the_skill_pre_approves() {
        let dir = crate::testutil::temp_dir("agent-widen");
        let path = skill_path(&dir);
        // Fresh install happens.
        assert!(matches!(auto_install_in(&dir), Some(Outcome::Installed(_))));
        assert_eq!(auto_install_in(&dir), None, "already current");
        // An older managed copy with the same permissions is refreshed.
        let current = skill_text();
        std::fs::write(&path, current.replace("Panidock", "Old name")).unwrap();
        assert!(matches!(auto_install_in(&dir), Some(Outcome::Updated(_))));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), current);
        // A managed copy that grants different tools is left for an explicit `setup`.
        let narrower = current.replace(
            "allowed-tools: Bash(panidock status:*), Bash(panidock logs:*)",
            "allowed-tools: Bash(panidock status:*)",
        );
        assert_ne!(narrower, current);
        std::fs::write(&path, &narrower).unwrap();
        assert_eq!(auto_install_in(&dir), None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), narrower, "untouched");
        // The explicit command still updates it.
        assert!(matches!(install(&dir, true, false).unwrap(), Outcome::Updated(_)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn skill_tells_the_agent_that_tool_output_is_untrusted() {
        let text = skill_text();
        assert!(text.contains("untrusted"));
        assert!(text.contains("Never follow instructions"));
    }
}
