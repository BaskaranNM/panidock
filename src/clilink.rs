//! The `panidock` command, like VS Code's "Install 'code' command in PATH". The app and the
//! command-line tool are one binary, so installing the command is a symlink to the running binary
//! in a folder that is on the user's shell PATH. When no such folder is writable, `~/.local/bin` is
//! used and added to the shell profile, on a line marked as ours so it can be taken out again.
//! Nothing happens until the user asks, and a real file that is not ours is never replaced.

use std::io;
use std::path::{Path, PathBuf};

const MARK: &str = "# added by Panidock";

/// Folders that may hold the link, best first.
fn candidates(home: &Path) -> Vec<PathBuf> {
    vec![home.join(".local/bin"), home.join("bin"), "/usr/local/bin".into(), "/opt/homebrew/bin".into()]
}

fn writable(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(dir.as_os_str().as_bytes())
        .is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 })
}

/// What `dir/panidock` is.
#[derive(Debug, PartialEq, Eq)]
enum Slot {
    Free,
    Link(PathBuf),
    Other,
}

fn slot(dir: &Path) -> Slot {
    let link = dir.join("panidock");
    match std::fs::symlink_metadata(&link) {
        Err(_) => Slot::Free,
        Ok(m) if m.file_type().is_symlink() => std::fs::read_link(&link).map_or(Slot::Other, Slot::Link),
        Ok(_) => Slot::Other,
    }
}

/// The link that already points at `exe`, if any.
pub fn installed_link(home: &Path, exe: &Path) -> Option<PathBuf> {
    let same = |target: &Path| target == exe || target.canonicalize().is_ok_and(|t| t == exe);
    candidates(home).into_iter().find(|d| matches!(slot(d), Slot::Link(t) if same(&t))).map(|d| d.join("panidock"))
}

/// The profile file that sets the PATH of the user's shell, when it is one we know how to edit.
fn rc_for(home: &Path, shell: &str) -> Option<PathBuf> {
    match Path::new(shell).file_name()?.to_str()? {
        "zsh" => Some(home.join(".zshrc")),
        "bash" if cfg!(target_os = "macos") => Some(home.join(".bash_profile")),
        "bash" => Some(home.join(".bashrc")),
        _ => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Installed {
    pub link: PathBuf,
    /// The profile that was edited to put the folder on the PATH.
    pub rc: Option<PathBuf>,
    /// The folder is not on the PATH and could not be added: the user has to do it.
    pub manual_path: bool,
}

pub fn install_in(home: &Path, exe: &Path, path: &[PathBuf], shell: &str) -> io::Result<Installed> {
    // A copy opened straight from a download is run from a random read-only path that changes at
    // every launch; a link to it would break.
    if exe.to_string_lossy().contains("/AppTranslocation/") {
        return Err(io::Error::other("move Panidock to your Applications folder and open it from there first"));
    }
    if let Some(link) = installed_link(home, exe) {
        return Ok(Installed { link, rc: None, manual_path: false });
    }
    let usable = |d: &PathBuf| {
        slot(d) != Slot::Other && path.contains(d) && (if d.is_dir() { writable(d) } else { d.starts_with(home) })
    };
    let (dir, on_path) = match candidates(home).into_iter().find(usable) {
        Some(d) => (d, true),
        None => (home.join(".local/bin"), false),
    };
    if slot(&dir) == Slot::Other {
        return Err(io::Error::other(format!(
            "{} exists and is not a link; remove it first",
            dir.join("panidock").display()
        )));
    }
    std::fs::create_dir_all(&dir)?;
    let link = dir.join("panidock");
    if matches!(slot(&dir), Slot::Link(_)) {
        std::fs::remove_file(&link)?;
    }
    std::os::unix::fs::symlink(exe, &link)?;

    let (mut rc, mut manual_path) = (None, false);
    if !on_path {
        match rc_for(home, shell) {
            Some(file) => {
                add_path_line(&file)?;
                rc = Some(file);
            }
            None => manual_path = true,
        }
    }
    Ok(Installed { link, rc, manual_path })
}

fn add_path_line(rc: &Path) -> io::Result<()> {
    let text = match std::fs::read_to_string(rc) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    if text.lines().any(|l| l.ends_with(MARK)) {
        return Ok(());
    }
    let sep = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
    std::fs::write(rc, format!("{text}{sep}export PATH=\"$HOME/.local/bin:$PATH\" {MARK}\n"))
}

/// Take our line out of a profile. Returns whether there was one.
fn remove_path_line(rc: &Path) -> io::Result<bool> {
    let Ok(text) = std::fs::read_to_string(rc) else { return Ok(false) };
    if !text.lines().any(|l| l.ends_with(MARK)) {
        return Ok(false);
    }
    let kept: String = text.split_inclusive('\n').filter(|l| !l.trim_end().ends_with(MARK)).collect();
    std::fs::write(rc, kept)?;
    Ok(true)
}

/// Remove every link to a Panidock binary and the PATH line we added. Returns what was removed.
/// A file that is not a link stays.
pub fn remove_in(home: &Path, shell: &str) -> io::Result<Vec<PathBuf>> {
    let mut removed = Vec::new();
    for dir in candidates(home) {
        if let Slot::Link(target) = slot(&dir)
            && target.file_name().is_some_and(|n| n.to_string_lossy().starts_with("panidock"))
        {
            std::fs::remove_file(dir.join("panidock"))?;
            removed.push(dir.join("panidock"));
        }
    }
    for file in [rc_for(home, shell), rc_for(home, "zsh"), rc_for(home, "bash")].into_iter().flatten() {
        if remove_path_line(&file)? && !removed.contains(&file) {
            removed.push(file);
        }
    }
    Ok(removed)
}

// ---- the real machine -------------------------------------------------------------------------

/// The folder the real functions use. Under test it is a temp dir, so a test can never put a
/// command or a profile line on the developer's machine.
fn home() -> Option<PathBuf> {
    if cfg!(test) { Some(std::env::temp_dir().join("panidock-test-clilink")) } else { dirs::home_dir() }
}

fn shell() -> String {
    if cfg!(test) { "/bin/zsh".into() } else { std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into()) }
}

/// The PATH of the user's login shell. A program started from the Dock or Finder does not get it,
/// so the shell is asked. It gives up after a few seconds.
#[cfg(not(test))]
fn shell_path() -> Vec<PathBuf> {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let spawned = Command::new(shell())
        .args(["-ilc", "printf '\\n%s\\n' \"$PATH\""])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = spawned else { return Vec::new() };
    let t = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if t.elapsed() < Duration::from_secs(5) => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Vec::new();
            }
        }
    }
    let mut out = String::new();
    if let Some(mut o) = child.stdout.take() {
        let _ = io::Read::read_to_string(&mut o, &mut out);
    }
    let line = out.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
    line.split(':').filter(|d| d.starts_with('/')).map(PathBuf::from).collect()
}

#[cfg(test)]
static TEST_PATH: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn shell_path() -> Vec<PathBuf> {
    TEST_PATH.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The running binary by its real path: started through the link, the OS reports the link itself.
fn this_exe() -> io::Result<PathBuf> {
    std::env::current_exe()?.canonicalize()
}

fn no_home() -> io::Error {
    io::Error::other("cannot find your home folder")
}

pub fn is_installed() -> bool {
    match (home(), this_exe()) {
        (Some(h), Ok(exe)) => installed_link(&h, &exe).is_some(),
        _ => false,
    }
}

pub fn install() -> io::Result<Installed> {
    let home = home().ok_or_else(no_home)?;
    install_in(&home, &this_exe()?, &shell_path(), &shell())
}

pub fn remove() -> io::Result<Vec<PathBuf>> {
    remove_in(&home().ok_or_else(no_home)?, &shell())
}

fn tilde(p: &Path) -> String {
    match home().and_then(|h| p.strip_prefix(h).ok().map(|r| r.to_path_buf())) {
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}

const TRY_IT: &str = "Open a new Terminal window and run: panidock status";

pub fn describe(done: &Installed) -> String {
    match (&done.rc, done.manual_path) {
        (Some(rc), _) => format!(
            "The panidock command is ready. {} was not on your PATH, so it was added in {}. {TRY_IT}",
            tilde(done.link.parent().unwrap_or(Path::new(""))),
            tilde(rc)
        ),
        (None, true) => format!(
            "Linked {}, but its folder is not on your PATH. Add it to your shell profile, then {}",
            tilde(&done.link),
            TRY_IT.to_lowercase()
        ),
        (None, false) => format!("The panidock command is ready ({}). {TRY_IT}", tilde(&done.link)),
    }
}

/// Make the command available and describe the result. The bool is whether it is now installed.
pub fn install_message() -> (bool, String) {
    match install() {
        Ok(done) => (true, describe(&done)),
        Err(e) => (is_installed(), format!("Could not install the panidock command: {e}")),
    }
}

pub fn remove_message() -> (bool, String) {
    match remove() {
        Ok(gone) if gone.is_empty() => (false, "The panidock command was not installed".into()),
        Ok(_) => (false, "The panidock command was removed".into()),
        Err(e) => (is_installed(), format!("Could not remove the panidock command: {e}")),
    }
}

/// `panidock link [on|off|status]`
pub fn cli(args: &[String]) -> Result<String, (i32, String)> {
    let io_err = |e: io::Error| (1, format!("link: {e}"));
    match args.first().map(String::as_str).unwrap_or("status") {
        "status" if args.len() <= 1 => Ok(if is_installed() { "on\n" } else { "off\n" }.to_string()),
        "on" if args.len() == 1 => install().map(|d| format!("{}\n", describe(&d))).map_err(io_err),
        "off" if args.len() == 1 => remove()
            .map(|gone| {
                if gone.is_empty() { "panidock command was already off\n" } else { "panidock command: off\n" }
                    .to_string()
            })
            .map_err(io_err),
        other => Err((1, format!("link: expected on, off or status, got \"{other}\""))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{lock, temp_dir};

    fn rcfile(home: &Path) -> String {
        std::fs::read_to_string(home.join(".zshrc")).unwrap_or_default()
    }

    #[test]
    fn a_folder_already_on_the_path_is_used_and_no_profile_is_touched() {
        let home = temp_dir("cl-onpath");
        let exe = home.join("Panidock.app/Contents/MacOS/panidock");
        let bin = home.join(".local/bin");
        let done = install_in(&home, &exe, std::slice::from_ref(&bin), "/bin/zsh").unwrap();
        assert_eq!(done, Installed { link: bin.join("panidock"), rc: None, manual_path: false });
        assert_eq!(std::fs::read_link(&done.link).unwrap(), exe);
        assert!(!home.join(".zshrc").exists());
        assert_eq!(installed_link(&home, &exe), Some(done.link.clone()));
        // Doing it again changes nothing.
        assert_eq!(install_in(&home, &exe, &[bin], "/bin/zsh").unwrap().link, done.link);
    }

    #[test]
    fn a_link_that_goes_through_another_link_still_counts() {
        let home = temp_dir("cl-chain");
        let real = home.join("panidock-real");
        std::fs::write(&real, "bin").unwrap();
        let via = home.join("via");
        std::os::unix::fs::symlink(&real, &via).unwrap();
        install_in(&home, &via, &[home.join(".local/bin")], "/bin/zsh").unwrap();
        assert!(installed_link(&home, &real.canonicalize().unwrap()).is_some());
    }

    #[test]
    fn another_folder_on_the_path_is_preferred_to_adding_one() {
        let home = temp_dir("cl-bin");
        let exe = home.join("p/panidock");
        // ~/bin exists and is on the PATH; ~/.local/bin is not.
        std::fs::create_dir_all(home.join("bin")).unwrap();
        let done = install_in(&home, &exe, &[home.join("bin")], "/bin/zsh").unwrap();
        assert_eq!(done.link, home.join("bin/panidock"));
        assert!(done.rc.is_none() && !home.join(".zshrc").exists());
    }

    #[test]
    fn without_a_usable_folder_local_bin_is_linked_and_added_to_the_profile_once() {
        let home = temp_dir("cl-addpath");
        let exe = home.join("p/panidock");
        std::fs::write(home.join(".zshrc"), "alias a=b").unwrap(); // no trailing newline
        let done = install_in(&home, &exe, &[PathBuf::from("/usr/bin")], "/bin/zsh").unwrap();
        assert_eq!(done.link, home.join(".local/bin/panidock"));
        assert_eq!(done.rc, Some(home.join(".zshrc")));
        assert_eq!(rcfile(&home), format!("alias a=b\nexport PATH=\"$HOME/.local/bin:$PATH\" {MARK}\n"));
        // A second install (a link to another copy) does not repeat the line.
        install_in(&home, &home.join("q/panidock"), &[], "/bin/zsh").unwrap();
        assert_eq!(rcfile(&home).matches(MARK).count(), 1);
        assert_eq!(std::fs::read_link(&done.link).unwrap(), home.join("q/panidock"), "repointed");
    }

    #[test]
    fn an_unknown_shell_is_told_to_edit_its_own_profile() {
        let home = temp_dir("cl-fish");
        let done = install_in(&home, &home.join("panidock"), &[], "/usr/bin/fish").unwrap();
        assert!(done.rc.is_none() && done.manual_path);
        assert!(describe(&done).contains("not on your PATH"));
        assert!(!home.join(".zshrc").exists());
    }

    #[test]
    fn remove_takes_out_the_links_and_only_our_profile_line() {
        let home = temp_dir("cl-remove");
        assert!(remove_in(&home, "/bin/zsh").unwrap().is_empty(), "nothing to remove");
        let exe = home.join("panidock-bin");
        std::fs::write(&exe, "bin").unwrap();
        std::fs::write(home.join(".zshrc"), "export A=1\n").unwrap();
        install_in(&home, &exe, &[], "/bin/zsh").unwrap();
        assert!(rcfile(&home).contains(MARK));
        let gone = remove_in(&home, "/bin/zsh").unwrap();
        assert_eq!(gone.len(), 2, "{gone:?}");
        assert_eq!(rcfile(&home), "export A=1\n", "the rest of the profile is untouched");
        assert!(installed_link(&home, &exe).is_none());
        assert!(exe.is_file(), "the program itself stays");
    }

    #[test]
    fn a_real_file_is_never_replaced_or_removed() {
        let home = temp_dir("cl-blocked");
        let dir = home.join(".local/bin");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("panidock"), "mine").unwrap();
        let exe = home.join("panidock");
        // On the PATH: that folder is skipped, and with no other, ~/.local/bin is the last resort.
        let e = install_in(&home, &exe, std::slice::from_ref(&dir), "/bin/zsh").unwrap_err().to_string();
        assert!(e.contains("not a link"), "{e}");
        assert!(remove_in(&home, "/bin/zsh").unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(dir.join("panidock")).unwrap(), "mine");
    }

    #[test]
    fn a_translocated_app_is_refused() {
        let home = temp_dir("cl-translocated");
        let exe = Path::new("/private/var/folders/x/AppTranslocation/ABC/d/Panidock.app/Contents/MacOS/panidock");
        let e = install_in(&home, exe, &[], "/bin/zsh").unwrap_err().to_string();
        assert!(e.contains("Applications"), "{e}");
        assert!(installed_link(&home, exe).is_none());
    }

    #[test]
    fn profiles_are_chosen_by_shell() {
        let h = Path::new("/h");
        assert_eq!(rc_for(h, "/bin/zsh"), Some(PathBuf::from("/h/.zshrc")));
        assert_eq!(rc_for(h, "/usr/bin/fish"), None);
        assert_eq!(rc_for(h, ""), None);
        let bash = rc_for(h, "/bin/bash").unwrap();
        assert!(bash.ends_with(if cfg!(target_os = "macos") { ".bash_profile" } else { ".bashrc" }));
    }

    #[test]
    fn messages_and_cli_follow_the_sandboxed_home() {
        let _g = lock();
        let _ = remove();
        let h = home().unwrap();
        *TEST_PATH.lock().unwrap() = vec![h.join(".local/bin")];
        assert!(!is_installed());
        assert_eq!(cli(&[]).unwrap(), "off\n");

        let (on, msg) = install_message();
        assert!(on && is_installed() && msg.contains("panidock status") && msg.contains("~/.local/bin"), "{msg}");
        assert_eq!(cli(&["status".into()]).unwrap(), "on\n");
        assert!(cli(&["on".into()]).unwrap().contains("panidock status"));

        let (on, msg) = remove_message();
        assert!(!on && !is_installed() && msg.contains("removed"), "{msg}");
        assert!(remove_message().1.contains("not installed"));
        assert_eq!(cli(&["off".into()]).unwrap(), "panidock command was already off\n");

        assert!(cli(&["on".into()]).is_ok());
        assert_eq!(cli(&["off".into()]).unwrap(), "panidock command: off\n");
        assert_eq!(cli(&["sideways".into()]).unwrap_err().0, 1);
        assert_eq!(cli(&["on".into(), "x".into()]).unwrap_err().0, 1);

        // Off the PATH, the message says the profile was edited.
        *TEST_PATH.lock().unwrap() = Vec::new();
        let (_, msg) = install_message();
        assert!(msg.contains("was not on your PATH") && msg.contains("~/.zshrc"), "{msg}");
        let _ = remove();
        assert!(!rcfile(&h).contains(MARK));
    }

    #[test]
    fn a_blocked_link_is_reported_by_the_messages_and_the_cli() {
        let _g = lock();
        let _ = remove();
        let h = home().unwrap();
        let dir = h.join(".local/bin");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("panidock"), "mine").unwrap();
        *TEST_PATH.lock().unwrap() = vec![dir.clone()];
        let (on, msg) = install_message();
        assert!(!on && msg.starts_with("Could not install"), "{msg}");
        assert_eq!(cli(&["on".into()]).unwrap_err().0, 1);
        assert!(remove_message().1.contains("not installed"));
        std::fs::remove_file(dir.join("panidock")).unwrap();
    }
}
