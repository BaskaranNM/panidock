//! Makes every spawned command die with the app, including when the app is killed with SIGKILL
//! or crashes, where no in-process cleanup can run.
//!
//! A guardian process (this same binary run with `--guardian`) holds the read end of a pipe
//! whose write end only the app has. When the app dies the pipe closes, and the guardian kills
//! every process group the app registered.

use std::process::Child;

mod imp {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::path::Path;
    use std::process::{ChildStdin, Command, Stdio};
    use std::sync::Mutex;
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::thread;
    use std::time::Duration;

    static GUARDIAN: Mutex<Option<ChildStdin>> = Mutex::new(None);

    pub const FLAG: &str = "--guardian";

    pub fn init() {
        let Ok(exe) = std::env::current_exe() else { return };
        install(spawn_guardian(&exe));
    }

    /// Starts `exe --guardian` and returns the write end of its stdin.
    fn spawn_guardian(exe: &Path) -> std::io::Result<ChildStdin> {
        use std::os::unix::process::CommandExt;
        let mut g = Command::new(exe)
            .arg(FLAG)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // Own group: a terminal's Ctrl-C/hangup aimed at the app's group must not hit it first.
            .process_group(0)
            .spawn()?;
        g.stdin.take().ok_or_else(|| std::io::Error::other("guardian has no stdin"))
    }

    fn install(spawned: std::io::Result<ChildStdin>) {
        match spawned {
            Ok(stdin) => *GUARDIAN.lock().unwrap_or_else(|e| e.into_inner()) = Some(stdin),
            Err(e) => eprintln!("panidock: guardian failed to start, children may outlive the app: {e}"),
        }
    }

    fn write_registration(w: &mut impl Write, pid: u32) -> std::io::Result<()> {
        writeln!(w, "+{pid}").and_then(|_| w.flush())
    }

    pub fn register(child: &Child) {
        if let Some(w) = GUARDIAN.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            // Children are their own group leaders, so pid == pgid.
            let _ = write_registration(w, child.id());
        }
    }

    /// `+<pgid>\n` -> pgid. Bad lines (not UTF-8, not `+<n>`, or ids that are not real process
    /// groups: 0, 1, or values that wrap negative) are ignored; signalling them would be harmful.
    pub(super) fn parse_registration(line: &[u8]) -> Option<u32> {
        std::str::from_utf8(line)
            .ok()?
            .strip_prefix('+')?
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|&g| g > 1 && g <= i32::MAX as u32)
    }

    fn group_exists(pgid: u32) -> bool {
        // SAFETY: signal 0 only checks for existence. EPERM still means the group exists.
        let ok = unsafe { libc::kill(-(pgid as i32), 0) } == 0;
        ok || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }

    fn signal_group(pgid: u32, sig: libc::c_int) {
        unsafe {
            libc::kill(-(pgid as i32), sig);
        }
    }

    pub fn guardian_main() -> ! {
        for sig in [libc::SIGINT, libc::SIGHUP, libc::SIGTERM, libc::SIGPIPE] {
            unsafe {
                libc::signal(sig, libc::SIG_IGN);
            }
        }

        let (tx, rx) = channel::<u32>();
        thread::spawn(move || {
            let mut reader = BufReader::new(std::io::stdin().lock());
            let mut line = Vec::new();
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line) {
                    // EOF or a broken pipe: the app is gone.
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let pgid = parse_registration(&line);
                        if let Some(g) = pgid {
                            let _ = tx.send(g);
                        }
                    }
                }
            }
            // tx drops here: the app is gone.
        });

        let mut groups: Vec<u32> = Vec::new();
        let mut last_prune = std::time::Instant::now();
        loop {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(pgid) => groups.push(pgid),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            // Forget finished groups so a recycled pid is never signalled. Done on a timer, not
            // only when idle, so a stream of registrations cannot starve it.
            if last_prune.elapsed() >= Duration::from_secs(2) {
                groups.retain(|&g| group_exists(g));
                last_prune = std::time::Instant::now();
            }
        }

        groups.retain(|&g| group_exists(g));
        groups.iter().for_each(|&g| signal_group(g, libc::SIGTERM));
        thread::sleep(Duration::from_millis(1500));
        groups.iter().filter(|&&g| group_exists(g)).for_each(|&g| signal_group(g, libc::SIGKILL));
        std::process::exit(0);
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::Instant;

        #[test]
        fn parse_registration_accepts_only_real_group_ids() {
            assert_eq!(parse_registration(b"+1234\n"), Some(1234));
            assert_eq!(parse_registration(b"+ 77 \n"), Some(77));
            assert_eq!(parse_registration(b"+2"), Some(2));
            assert_eq!(parse_registration(b"+2147483647\n"), Some(i32::MAX as u32));
            // Never a group that could signal everything or wrap negative.
            for bad in [&b"+0\n"[..], b"+1\n", b"+2147483648\n", b"+4294967295\n", b"+-5\n", b"+\n"] {
                assert_eq!(parse_registration(bad), None, "{:?}", String::from_utf8_lossy(bad));
            }
            // Wrong shape, wrong encoding.
            assert_eq!(parse_registration(b"1234\n"), None);
            assert_eq!(parse_registration(b"+12ab\n"), None);
            assert_eq!(parse_registration(&[b'+', 0xff, 0xfe, b'\n']), None);
            assert_eq!(parse_registration(b""), None);
        }

        fn set_slot(w: Option<ChildStdin>) {
            *GUARDIAN.lock().unwrap_or_else(|e| e.into_inner()) = w;
        }

        fn slot_is_some() -> bool {
            GUARDIAN.lock().unwrap_or_else(|e| e.into_inner()).is_some()
        }

        /// Spawns `exe` as a guardian, retrying the ETXTBSY that a freshly written script can hit
        /// when another test thread forks at the same moment.
        fn spawn_retrying(exe: &Path) -> std::io::Result<ChildStdin> {
            for _ in 0..40 {
                match spawn_guardian(exe) {
                    Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) => {
                        thread::sleep(Duration::from_millis(50))
                    }
                    other => return other,
                }
            }
            spawn_guardian(exe)
        }

        struct FailingWriter;
        impl Write for FailingWriter {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        struct FailingFlush(Vec<u8>);
        impl Write for FailingFlush {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
        }

        #[test]
        fn flag_is_the_documented_argument() {
            assert_eq!(FLAG, "--guardian");
        }

        #[test]
        fn registration_line_format() {
            let mut buf = Vec::new();
            write_registration(&mut buf, 4242).unwrap();
            assert_eq!(buf, b"+4242\n");
            write_registration(&mut buf, 7).unwrap();
            assert_eq!(buf, b"+4242\n+7\n");
        }

        #[test]
        fn registration_reports_write_and_flush_errors() {
            assert!(write_registration(&mut FailingWriter, 1).is_err());
            let mut w = FailingFlush(Vec::new());
            assert!(write_registration(&mut w, 5).is_err());
            assert_eq!(w.0, b"+5\n");
        }

        #[test]
        fn spawn_guardian_fails_for_missing_executable() {
            let err = spawn_guardian(Path::new("/nonexistent/panidock-guardian")).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        }

        #[test]
        fn install_error_leaves_the_slot_untouched() {
            let _g = crate::testutil::lock();
            set_slot(None);
            install(Err(std::io::Error::other("boom")));
            assert!(!slot_is_some());
        }

        #[test]
        fn register_without_a_guardian_is_a_noop() {
            let _g = crate::testutil::lock();
            set_slot(None);
            let child = Command::new("true").spawn().unwrap();
            register(&child);
            let mut child = child;
            child.wait().unwrap();
            assert!(!slot_is_some());
        }

        #[test]
        fn register_sends_the_child_pid_to_the_guardian() {
            let _g = crate::testutil::lock();
            let dir = crate::testutil::temp_dir("guard-register");
            let rec = dir.join("recorded.txt");
            let script = dir.join("fake-guardian.sh");
            std::fs::write(&script, format!("#!/bin/sh\nexec cat > '{}'\n", rec.display())).unwrap();
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            }

            let stdin = spawn_retrying(&script).expect("spawn fake guardian");
            install(Ok(stdin));
            assert!(slot_is_some());

            let mut child = Command::new("true").spawn().unwrap();
            register(&child);
            let want = format!("+{}\n", child.id());
            child.wait().unwrap();

            let deadline = Instant::now() + Duration::from_secs(5);
            let mut seen = String::new();
            while Instant::now() < deadline {
                seen = std::fs::read_to_string(&rec).unwrap_or_default();
                if seen.contains(&want) {
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            // Dropping the write end lets the fake guardian see EOF and exit.
            set_slot(None);
            assert!(seen.contains(&want), "guardian never received {want:?}, got {seen:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// In a unit test `current_exe()` is the test harness, which rejects `--guardian` and exits
        /// at once. That is enough to prove `init` wires up the pipe without needing the real binary.
        #[test]
        fn init_spawns_a_process_and_keeps_its_stdin() {
            let _g = crate::testutil::lock();
            set_slot(None);
            init();
            assert!(slot_is_some());
            // The harness has already exited; a registration must be swallowed, not panic.
            let mut child = Command::new("true").spawn().unwrap();
            register(&child);
            register(&child);
            child.wait().unwrap();
            set_slot(None);
        }
    }
}

pub use imp::init;
pub use imp::register;
pub use imp::{FLAG as GUARDIAN_FLAG, guardian_main};
