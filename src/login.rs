//! Start Panidock when the user logs in: a LaunchAgent on macOS, an XDG autostart entry on Linux.
//! Nothing is started now and no service manager is invoked; the entry simply takes effect at the
//! next login. The entry records the path of the running binary, so moving the binary means
//! turning this off and on again.

use std::io;
use std::path::{Path, PathBuf};

pub const LABEL: &str = "dev.panidock.app";

/// Where the entry lives, given the user's home and config folders.
pub fn entry_path(home: &Path, config: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library").join("LaunchAgents").join(format!("{LABEL}.plist"))
    } else {
        config.join("autostart").join("panidock.desktop")
    }
}

/// The folders the app really uses. Under test they point at a temp dir so a test can never
/// register a login item on the developer's machine.
fn app_dirs() -> Option<(PathBuf, PathBuf)> {
    if cfg!(test) {
        let base = std::env::temp_dir().join("panidock-test-login");
        return Some((base.join("home"), base.join("config")));
    }
    let home = dirs::home_dir()?;
    // The XDG spec says a relative XDG_CONFIG_HOME must be ignored.
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    Some((home, config))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

pub fn plist_text(exe: &Path) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \t<key>Label</key>\n\t<string>{LABEL}</string>\n\
         \t<key>ProgramArguments</key>\n\t<array>\n\t\t<string>{}</string>\n\t</array>\n\
         \t<key>RunAtLoad</key>\n\t<true/>\n\
         \t<key>ProcessType</key>\n\t<string>Interactive</string>\n\
         </dict>\n</plist>\n",
        xml_escape(&exe.to_string_lossy())
    )
}

/// `Exec=` value per the Desktop Entry spec: quoted, with `" ` $ \` escaped, then backslashes
/// doubled for the string layer, and `%` doubled so it is not a field code.
fn desktop_exec(exe: &Path) -> String {
    let mut quoted = String::new();
    for c in exe.to_string_lossy().chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    let quoted = quoted.replace('\\', "\\\\").replace('%', "%%");
    format!("\"{quoted}\"")
}

pub fn desktop_text(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Panidock\nComment=Run and watch long-lived commands\n\
         Exec={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        desktop_exec(exe)
    )
}

fn content(exe: &Path) -> String {
    if cfg!(target_os = "macos") { plist_text(exe) } else { desktop_text(exe) }
}

pub fn is_enabled_in(home: &Path, config: &Path) -> bool {
    entry_path(home, config).is_file()
}

/// Write (or rewrite, so it points at `exe`) the login entry. Returns its path.
pub fn enable_in(home: &Path, config: &Path, exe: &Path) -> io::Result<PathBuf> {
    let Some(exe_str) = exe.to_str() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the program path is not valid UTF-8"));
    };
    if exe_str.chars().any(char::is_control) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the program path contains control characters"));
    }
    if exe_str.ends_with(" (deleted)") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the program was replaced while running; restart it first",
        ));
    }
    let path = entry_path(home, config);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, content(exe))?;
    {
        // launchd refuses a LaunchAgent that is group- or world-writable (a loose umask would
        // otherwise create it that way); other tools expect these files readable by the user.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644)).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })?;
    }
    std::fs::rename(&tmp, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(path)
}

/// Remove the login entry. Returns whether there was one.
pub fn disable_in(home: &Path, config: &Path) -> io::Result<bool> {
    match std::fs::remove_file(entry_path(home, config)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn is_enabled() -> bool {
    app_dirs().is_some_and(|(h, c)| is_enabled_in(&h, &c))
}

pub fn enable() -> io::Result<PathBuf> {
    let (home, config) = app_dirs().ok_or_else(|| io::Error::other("cannot find your home folder"))?;
    enable_in(&home, &config, &std::env::current_exe()?)
}

pub fn disable() -> io::Result<bool> {
    let (home, config) = app_dirs().ok_or_else(|| io::Error::other("cannot find your home folder"))?;
    disable_in(&home, &config)
}

/// Flip the setting and describe the result. The bool is the new state.
pub fn toggle() -> (bool, String) {
    if is_enabled() {
        match disable() {
            Ok(_) => (false, "Panidock will no longer start at login".into()),
            Err(e) => (true, format!("Could not turn off start at login: {e}")),
        }
    } else {
        match enable() {
            Ok(_) => (true, "Panidock will start when you log in".into()),
            Err(e) => (false, format!("Could not turn on start at login: {e}")),
        }
    }
}

/// `panidock login [on|off|status]`
pub fn cli(args: &[String]) -> Result<String, (i32, String)> {
    let io_err = |e: io::Error| (1, format!("login: {e}"));
    match args.first().map(String::as_str).unwrap_or("status") {
        "status" if args.len() <= 1 => Ok(if is_enabled() { "on\n" } else { "off\n" }.to_string()),
        "on" if args.len() == 1 => enable().map(|p| format!("Start at login: on ({})\n", p.display())).map_err(io_err),
        "off" if args.len() == 1 => disable()
            .map(|had| if had { "Start at login: off\n" } else { "Start at login was already off\n" }.to_string())
            .map_err(io_err),
        other => Err((1, format!("login: expected on, off or status, got \"{other}\""))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{lock, temp_dir};

    fn dirs2(tag: &str) -> (PathBuf, PathBuf) {
        let base = temp_dir(tag);
        (base.join("home"), base.join("config"))
    }

    #[test]
    fn entry_path_depends_on_the_platform() {
        let (h, c) = (Path::new("/h"), Path::new("/c"));
        let p = entry_path(h, c);
        if cfg!(target_os = "macos") {
            assert_eq!(p, Path::new("/h/Library/LaunchAgents/dev.panidock.app.plist"));
        } else {
            assert_eq!(p, Path::new("/c/autostart/panidock.desktop"));
        }
    }

    #[test]
    fn plist_is_a_run_at_load_launch_agent_with_an_escaped_path() {
        let text = plist_text(Path::new("/Apps/Q&A <x>/panidock"));
        assert!(text.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(text.contains("<string>dev.panidock.app</string>"));
        assert!(text.contains("<string>/Apps/Q&amp;A &lt;x&gt;/panidock</string>"));
        assert!(!text.contains("KeepAlive"), "it must not respawn after the user quits");
        assert!(text.starts_with("<?xml"));
    }

    #[test]
    fn desktop_entry_quotes_the_command_per_the_spec() {
        let text = desktop_text(Path::new("/opt/pani dock/panidock"));
        assert!(text.starts_with("[Desktop Entry]\nType=Application\n"));
        assert!(text.contains("Exec=\"/opt/pani dock/panidock\"\n"));
        assert!(text.contains("Terminal=false"));
        // Special characters: quote layer then string layer, and % is a field code.
        assert_eq!(desktop_exec(Path::new("/a\"b")), "\"/a\\\\\"b\"");
        assert_eq!(desktop_exec(Path::new("/a$b`c")), "\"/a\\\\$b\\\\`c\"");
        assert_eq!(desktop_exec(Path::new("/a\\b")), "\"/a\\\\\\\\b\"");
        assert_eq!(desktop_exec(Path::new("/100%")), "\"/100%%\"");
    }

    #[test]
    fn enable_disable_roundtrip_is_idempotent() {
        let (h, c) = dirs2("login-rt");
        assert!(!is_enabled_in(&h, &c));
        assert!(!disable_in(&h, &c).unwrap(), "nothing to remove yet");

        let path = enable_in(&h, &c, Path::new("/x/panidock")).unwrap();
        assert!(path.is_file() && is_enabled_in(&h, &c));
        assert!(std::fs::read_to_string(&path).unwrap().contains("/x/panidock"));
        assert!(!path.with_extension("tmp").exists());

        // Enabling again repoints it at the new binary instead of failing.
        enable_in(&h, &c, Path::new("/y/panidock")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("/y/panidock") && !text.contains("/x/panidock"));

        assert!(disable_in(&h, &c).unwrap());
        assert!(!is_enabled_in(&h, &c));
        assert!(!disable_in(&h, &c).unwrap());
        std::fs::remove_dir_all(h.parent().unwrap()).unwrap();
    }

    #[test]
    fn rejects_paths_that_could_break_the_file() {
        let (h, c) = dirs2("login-bad");
        let e = enable_in(&h, &c, Path::new("/x\n/panidock")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        assert!(!is_enabled_in(&h, &c));
        // A blocked parent directory reports the I/O error and leaves no temp file.
        std::fs::create_dir_all(&h).unwrap();
        std::fs::write(h.join("Library"), "a file where a folder should be").unwrap();
        std::fs::create_dir_all(&c).unwrap();
        std::fs::write(c.join("autostart"), "a file where a folder should be").unwrap();
        assert!(enable_in(&h, &c, Path::new("/x/panidock")).is_err());
        assert!(disable_in(&h, &c).is_err() || !is_enabled_in(&h, &c));
        std::fs::remove_dir_all(h.parent().unwrap()).unwrap();
    }

    #[test]
    fn app_wrappers_use_the_test_sandbox_and_toggle() {
        let _g = lock();
        let _ = disable();
        assert!(!is_enabled());
        let (state, msg) = toggle();
        assert!(state && is_enabled());
        assert_eq!(msg, "Panidock will start when you log in");
        let (state, msg) = toggle();
        assert!(!state && !is_enabled());
        assert_eq!(msg, "Panidock will no longer start at login");
        let (h, c) = app_dirs().unwrap();
        assert!(h.starts_with(std::env::temp_dir()) && c.starts_with(std::env::temp_dir()));
    }

    #[test]
    fn cli_on_off_status() {
        let _g = lock();
        let _ = disable();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(cli(&[]).unwrap(), "off\n");
        assert_eq!(cli(&s(&["status"])).unwrap(), "off\n");
        assert!(cli(&s(&["on"])).unwrap().starts_with("Start at login: on ("));
        assert_eq!(cli(&s(&["status"])).unwrap(), "on\n");
        assert_eq!(cli(&s(&["off"])).unwrap(), "Start at login: off\n");
        assert_eq!(cli(&s(&["off"])).unwrap(), "Start at login was already off\n");
        for bad in [&["maybe"][..], &["on", "extra"], &["status", "x"], &["off", "x"], &[""]] {
            let (code, msg) = cli(&s(bad)).unwrap_err();
            assert_eq!(code, 1);
            assert!(msg.starts_with("login: expected on, off or status"), "{msg}");
        }
        // The rejected argument is quoted in the message.
        assert_eq!(cli(&s(&["maybe"])).unwrap_err().1, "login: expected on, off or status, got \"maybe\"");
        // A bad argument never changes the setting.
        assert_eq!(cli(&s(&["status"])).unwrap(), "off\n");
    }

    #[test]
    fn cli_on_repoints_an_existing_entry_and_reports_its_path() {
        let _g = lock();
        let _ = disable();
        let s = |v: &str| vec![v.to_string()];
        let first = cli(&s("on")).unwrap();
        let second = cli(&s("on")).unwrap();
        assert_eq!(first, second, "turning it on twice is harmless");
        let (h, c) = app_dirs().unwrap();
        let path = entry_path(&h, &c);
        assert!(first.contains(&path.display().to_string()), "{first}");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(&std::env::current_exe().unwrap().to_string_lossy().into_owned()));
        assert_eq!(cli(&s("off")).unwrap(), "Start at login: off\n");
        assert!(!path.exists());
    }

    #[test]
    fn cli_and_toggle_report_io_errors_instead_of_panicking() {
        let _g = lock();
        let (h, c) = app_dirs().unwrap();
        let base = h.parent().unwrap().to_path_buf();
        let entry = entry_path(&h, &c);
        let parent = entry.parent().unwrap().to_path_buf();

        // The entry's folder cannot be created because a regular file is in the way.
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(parent.parent().unwrap()).unwrap();
        std::fs::write(&parent, "a file where a folder should be").unwrap();
        let (code, msg) = cli(&["on".to_string()]).unwrap_err();
        assert_eq!(code, 1);
        assert!(msg.starts_with("login: "), "{msg}");
        let (state, msg) = toggle();
        assert!(!state && !is_enabled());
        assert!(msg.starts_with("Could not turn on start at login: "), "{msg}");

        // The entry path is a (non-empty) directory: it is not "enabled", turning it off fails
        // cleanly, and turning it on leaves no temp file behind.
        std::fs::remove_file(&parent).unwrap();
        std::fs::create_dir_all(&entry).unwrap();
        std::fs::write(entry.join("child"), "x").unwrap();
        assert!(!is_enabled());
        let (code, msg) = cli(&["off".to_string()]).unwrap_err();
        assert_eq!(code, 1);
        assert!(msg.starts_with("login: "), "{msg}");
        assert!(cli(&["on".to_string()]).is_err());
        assert!(!entry.with_extension("tmp").exists());

        std::fs::remove_dir_all(&base).unwrap();
    }
}
