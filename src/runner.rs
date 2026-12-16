use crate::model::Entry;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// Every `Proc` ever created and still alive, so quitting can stop commands whose row was deleted.
static ALL: Mutex<Vec<std::sync::Weak<Mutex<Inner>>>> = Mutex::new(Vec::new());

static LIVE_PIDS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn live_pids() -> MutexGuard<'static, Vec<u32>> {
    LIVE_PIDS.lock().unwrap_or_else(|e| e.into_inner())
}

/// True while any started command is still alive.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn has_live() -> bool {
    if !live_pids().is_empty() {
        return true;
    }
    // A command waiting out its auto-restart delay has no process right now, but quitting would
    // still cancel it, so it counts.
    let procs: Vec<Arc<Mutex<Inner>>> =
        ALL.lock().unwrap_or_else(|e| e.into_inner()).iter().filter_map(|w| w.upgrade()).collect();
    procs.iter().any(|p| matches!(lock(p).status, Status::Running { .. } | Status::Stopping | Status::Restarting))
}

const MAX_LOG_LINES: usize = 2000;
const RESTART_DELAY: Duration = Duration::from_secs(2);
const KILL_GRACE: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Stopped,
    Running {
        pid: u32,
        since: Instant,
    },
    Stopping,
    /// Waiting out the delay before an automatic restart.
    Restarting,
    Exited(Option<i32>),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Stream {
    Out,
    Err,
    Sys,
}

pub struct LogLine {
    pub stream: Stream,
    pub text: String,
}

struct Inner {
    status: Status,
    pid: Option<u32>,
    logs: VecDeque<LogLine>,
    /// Bumped whenever a pending restart must be cancelled.
    generation: u64,
    stop: bool,
    restart: bool,
    /// A spawn is in flight (claimed under the lock, child not yet recorded). Prevents a second
    /// spawn from another thread and lets `stop` reach a child that does not exist yet.
    starting: bool,
    entry: Entry,
}

#[derive(Clone)]
pub struct Proc(Arc<Mutex<Inner>>);

fn lock(m: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Inner {
    fn push(&mut self, stream: Stream, text: String) {
        if self.logs.len() >= MAX_LOG_LINES {
            self.logs.pop_front();
        }
        self.logs.push_back(LogLine { stream, text });
    }

    fn log(&mut self, text: String) {
        self.push(Stream::Sys, text);
    }
}

impl Proc {
    pub fn new() -> Self {
        let p = Proc(Arc::new(Mutex::new(Inner {
            status: Status::Stopped,
            pid: None,
            logs: VecDeque::new(),
            generation: 0,
            stop: false,
            restart: false,
            starting: false,
            entry: Entry::default(),
        })));
        {
            let mut all = ALL.lock().unwrap_or_else(|e| e.into_inner());
            all.retain(|w| w.strong_count() > 0);
            all.push(Arc::downgrade(&p.0));
        }
        p
    }

    pub fn status(&self) -> Status {
        lock(&self.0).status.clone()
    }

    pub fn is_active(&self) -> bool {
        matches!(lock(&self.0).status, Status::Running { .. } | Status::Stopping | Status::Restarting)
    }

    pub fn with_logs<R>(&self, f: impl FnOnce(&VecDeque<LogLine>) -> R) -> R {
        f(&lock(&self.0).logs)
    }

    pub fn clear_logs(&self) {
        lock(&self.0).logs.clear();
    }

    pub fn start(&self, entry: &Entry) {
        {
            let mut g = lock(&self.0);
            if g.starting || matches!(g.status, Status::Running { .. } | Status::Stopping) {
                return;
            }
            g.starting = true;
            g.generation += 1;
            g.stop = false;
            g.restart = false;
            g.entry = entry.clone();
        }
        spawn_child(self.clone());
    }

    pub fn stop(&self) {
        let mut g = lock(&self.0);
        if g.starting {
            // A child is being created; `spawn_child` checks this right after it exists.
            g.stop = true;
            g.restart = false;
            return;
        }
        match g.status {
            Status::Running { pid, .. } => {
                g.stop = true;
                g.restart = false;
                g.status = Status::Stopping;
                drop(g);
                terminate(self, pid);
            }
            Status::Restarting => {
                g.generation += 1;
                g.status = Status::Stopped;
            }
            // A stop after a restart request wins: do not bring it back.
            Status::Stopping => {
                g.stop = true;
                g.restart = false;
            }
            _ => {}
        }
    }

    pub fn restart(&self, entry: &Entry) {
        let mut g = lock(&self.0);
        if g.starting {
            // Already on its way up; just cancel a stop that raced in.
            g.stop = false;
            return;
        }
        if let Status::Running { pid, .. } = g.status {
            g.restart = true;
            g.stop = false;
            g.entry = entry.clone();
            g.status = Status::Stopping;
            drop(g);
            terminate(self, pid);
        } else if matches!(g.status, Status::Stopping) {
            g.restart = true;
            g.stop = false;
            g.entry = entry.clone();
        } else {
            g.generation += 1;
            g.status = Status::Stopped;
            drop(g);
            self.start(entry);
        }
    }
}

fn spawn_child(p: Proc) {
    let (entry, gen_at_start) = {
        let g = lock(&p.0);
        (g.entry.clone(), g.generation)
    };

    let mut cmd = shell_command(&entry.command);
    let cwd = entry.cwd.trim();
    if !cwd.is_empty() {
        cmd.current_dir(expand_home(cwd));
    }
    // Checked again here: the config file can be edited by hand. A bad one is skipped and said so.
    let mut ignored = Vec::new();
    for (key, value) in &entry.env {
        match crate::model::check_env_var(key, value) {
            Ok(()) => {
                cmd.env(key, value);
            }
            Err(why) => ignored.push(format!("[ignored environment variable: {why}]")),
        }
    }
    if !ignored.is_empty() {
        let mut g = lock(&p.0);
        for line in ignored {
            g.log(line);
        }
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    detach(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let mut g = lock(&p.0);
            g.starting = false;
            g.log(format!("[failed to start: {e}]"));
            g.status = Status::Failed(e.to_string());
            return;
        }
    };

    let pid = child.id();
    crate::guard::register(&child);
    live_pids().push(pid);
    {
        let mut g = lock(&p.0);
        g.starting = false;
        if g.stop {
            // A stop arrived while the child was being created: honour it before it ever runs.
            g.status = Status::Stopped;
            g.log("[stopped before it finished starting]".to_string());
            drop(g);
            kill_tree(pid, true);
            let _ = child.wait();
            live_pids().retain(|&x| x != pid);
            return;
        }
        g.pid = Some(pid);
        g.status = Status::Running { pid, since: Instant::now() };
        g.log(format!("[started pid {pid}]"));
    }

    if let Some(out) = child.stdout.take() {
        pump(p.clone(), out, Stream::Out);
    }
    if let Some(err) = child.stderr.take() {
        pump(p.clone(), err, Stream::Err);
    }

    thread::spawn(move || {
        let code = child.wait().ok().and_then(|s| s.code());
        live_pids().retain(|&x| x != pid);
        let mut g = lock(&p.0);
        g.pid = None;
        g.log(match code {
            Some(c) => format!("[exited with code {c}]"),
            None => "[terminated by signal]".to_string(),
        });

        if g.restart {
            g.restart = false;
            g.starting = true;
            drop(g);
            // Sweep anything the old shell left behind, as a plain stop does.
            kill_tree(pid, true);
            spawn_child(p);
        } else if g.stop {
            g.status = Status::Stopped;
            // Sweep anything the shell left behind in its group.
            kill_tree(pid, true);
        } else if g.entry.auto_restart {
            g.status = Status::Restarting;
            drop(g);
            // About to start a fresh copy: do not leave the old one's stragglers holding its ports.
            kill_tree(pid, true);
            thread::sleep(RESTART_DELAY);
            let mut g = lock(&p.0);
            let still_wanted = g.generation == gen_at_start && matches!(g.status, Status::Restarting) && !g.stop;
            if still_wanted {
                g.starting = true;
            }
            drop(g);
            if still_wanted {
                spawn_child(p);
            }
        } else {
            g.status = Status::Exited(code);
        }
    });
}

/// Longest chunk kept as one log line; a command that never prints a newline cannot grow memory.
const MAX_LINE: u64 = 16 * 1024;

fn pump(p: Proc, reader: impl Read + Send + 'static, stream: Stream) {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match (&mut reader).take(MAX_LINE).read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let complete = buf.last() == Some(&b'\n');
            if complete {
                buf.pop();
            }
            let mut text = String::from_utf8_lossy(&buf).trim_end_matches('\r').to_string();
            if !complete && buf.len() as u64 >= MAX_LINE {
                text.push('…'); // the rest of an over-long line follows as its own line
            }
            lock(&p.0).push(stream, text);
            // A line of exactly MAX_LINE bytes ends at the chunk boundary; its newline is next,
            // and must not become a spurious empty line.
            if !complete && buf.len() as u64 >= MAX_LINE && reader.fill_buf().is_ok_and(|b| b.first() == Some(&b'\n')) {
                reader.consume(1);
            }
        }
    });
}

/// SIGTERM the process group, then force-kill it if it is still alive after the grace period.
fn terminate(p: &Proc, pid: u32) {
    kill_tree(pid, false);
    let p = p.clone();
    thread::spawn(move || {
        thread::sleep(KILL_GRACE);
        if lock(&p.0).pid == Some(pid) {
            kill_tree(pid, true);
        }
    });
}

/// Stop every process and wait briefly; used when the app closes.
pub fn shutdown(procs: &[Proc]) {
    let mut pids = Vec::new();
    for p in procs {
        let mut g = lock(&p.0);
        g.stop = true;
        g.restart = false;
        g.generation += 1;
        if let Some(pid) = g.pid {
            pids.push(pid);
        }
        match g.status {
            Status::Running { .. } => g.status = Status::Stopping,
            Status::Restarting => g.status = Status::Stopped,
            _ => {}
        }
    }
    for &pid in &pids {
        kill_tree(pid, false);
    }
    let deadline = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < deadline && procs.iter().any(|p| lock(&p.0).pid.is_some()) {
        thread::sleep(Duration::from_millis(50));
    }
    for p in procs {
        if let Some(pid) = lock(&p.0).pid {
            kill_tree(pid, true);
        }
    }
}

/// Stop every command that exists, including ones whose row was deleted while they were stopping.
pub fn shutdown_all() {
    let procs: Vec<Proc> =
        ALL.lock().unwrap_or_else(|e| e.into_inner()).iter().filter_map(|w| w.upgrade().map(Proc)).collect();
    #[cfg(test)]
    let procs = test_scope::filter(procs);
    shutdown(&procs);
}

/// Test-only: lets a unit test restrict `shutdown_all` to its own procs (per thread), so it
/// cannot kill commands that other tests are running at the same time.
#[cfg(test)]
mod test_scope {
    use super::Proc;
    use std::cell::RefCell;
    use std::sync::Arc;

    thread_local! {
        static SCOPE: RefCell<Option<Vec<usize>>> = const { RefCell::new(None) };
    }

    pub(super) fn addr(p: &Proc) -> usize {
        Arc::as_ptr(&p.0) as usize
    }

    pub(super) fn set(addrs: Option<Vec<usize>>) {
        SCOPE.with(|s| *s.borrow_mut() = addrs);
    }

    pub(super) fn filter(procs: Vec<Proc>) -> Vec<Proc> {
        SCOPE.with(|s| match &*s.borrow() {
            Some(allowed) => procs.into_iter().filter(|p| allowed.contains(&addr(p))).collect(),
            None => procs,
        })
    }
}

/// Without this, SIGTERM/SIGINT/SIGHUP would kill the app and orphan every child,
/// because children run in their own process groups.
pub fn stop_children_on_signal() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static FIRED: AtomicBool = AtomicBool::new(false);
    extern "C" fn on_signal(_: libc::c_int) {
        FIRED.store(true, Ordering::SeqCst);
    }
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        unsafe {
            libc::signal(sig, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
        }
    }
    thread::spawn(|| {
        while !FIRED.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(100));
        }
        // Same path as a normal quit: sets the stop flags so nothing respawns, TERM then KILL.
        shutdown_all();
        crate::ctl::cleanup();
        std::process::exit(0);
    });
}

fn expand_home(path: &str) -> std::path::PathBuf {
    let rest = if path == "~" { Some("") } else { path.strip_prefix("~/") };
    if let Some(rest) = rest
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest.trim_start_matches('/'));
    }
    path.into()
}

fn shell_command(command: &str) -> Command {
    // A login shell so PATH matches the user's terminal; GUI apps launched from
    // Finder/desktop launchers otherwise inherit a minimal PATH.
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let mut c = Command::new(shell);
    c.args(["-l", "-c", command]);
    c
}

fn detach(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // Own process group, so one signal reaches the shell and everything it spawned.
    cmd.process_group(0);
}

fn kill_tree(pid: u32, force: bool) {
    let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
    // Negative pid targets the whole group; harmless ESRCH if it already exited.
    unsafe {
        libc::kill(-(pid as i32), sig);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

    /// Tests that start processes hold this shared; tests that change process-wide state
    /// (environment, `has_live`) hold it exclusively, together with `testutil::lock()`.
    static GATE: RwLock<()> = RwLock::new(());

    fn shared() -> RwLockReadGuard<'static, ()> {
        GATE.read().unwrap_or_else(|e| e.into_inner())
    }

    fn exclusive() -> (std::sync::MutexGuard<'static, ()>, RwLockWriteGuard<'static, ()>) {
        let env = crate::testutil::lock();
        (env, GATE.write().unwrap_or_else(|e| e.into_inner()))
    }

    /// Force-stops every proc when a test ends, even if an assertion failed halfway.
    struct Reaper(Vec<Proc>);

    impl Reaper {
        fn new(p: &Proc) -> Self {
            Reaper(vec![p.clone()])
        }
    }

    impl Drop for Reaper {
        fn drop(&mut self) {
            shutdown(&self.0);
        }
    }

    /// Restores an environment variable when dropped.
    struct EnvVar(&'static str, Option<std::ffi::OsString>);

    impl EnvVar {
        fn set(key: &'static str, val: impl AsRef<std::ffi::OsStr>) -> Self {
            let old = std::env::var_os(key);
            // SAFETY: callers hold `exclusive()`, so no other test thread touches the environment.
            unsafe { std::env::set_var(key, val) };
            EnvVar(key, old)
        }

        fn unset(key: &'static str) -> Self {
            let old = std::env::var_os(key);
            // SAFETY: as above.
            unsafe { std::env::remove_var(key) };
            EnvVar(key, old)
        }
    }

    impl Drop for EnvVar {
        fn drop(&mut self) {
            // SAFETY: as above.
            unsafe {
                match &self.1 {
                    Some(v) => std::env::set_var(self.0, v),
                    None => std::env::remove_var(self.0),
                }
            }
        }
    }

    fn entry(cmd: &str, auto_restart: bool) -> Entry {
        Entry { id: 1, name: "t".into(), command: cmd.into(), auto_restart, ..Default::default() }
    }

    fn entry_in(cmd: &str, cwd: &str) -> Entry {
        Entry { command: cmd.into(), cwd: cwd.into(), ..Default::default() }
    }

    fn wait_secs(secs: u64, ok: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            if ok() {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        ok()
    }

    fn wait_for(p: &Proc, ok: impl Fn(&Status) -> bool) -> bool {
        wait_secs(5, || ok(&p.status()))
    }

    fn wait_running(p: &Proc) -> u32 {
        assert!(wait_for(p, |s| matches!(s, Status::Running { .. })), "never running: {:?}", p.status());
        match p.status() {
            Status::Running { pid, .. } => pid,
            s => panic!("not running: {s:?}"),
        }
    }

    fn has_log(p: &Proc, text: &str) -> bool {
        p.with_logs(|l| l.iter().any(|x| x.text == text))
    }

    fn wait_log(p: &Proc, text: &str) -> bool {
        wait_secs(5, || has_log(p, text))
    }

    fn count_logs(p: &Proc, prefix: &str) -> usize {
        p.with_logs(|l| l.iter().filter(|x| x.text.starts_with(prefix)).count())
    }

    fn group_alive(pid: u32) -> bool {
        unsafe { libc::kill(-(pid as i32), 0) == 0 }
    }

    fn wait_group_gone(pid: u32) -> bool {
        wait_secs(5, || !group_alive(pid))
    }

    #[test]
    fn start_stop_and_logs() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        assert_eq!(p.status(), Status::Stopped);
        assert!(!p.is_active());

        p.start(&entry("echo hello; sleep 30", false));
        let pid = wait_running(&p);
        assert!(p.is_active());
        assert!(wait_log(&p, "hello"));
        assert!(has_log(&p, &format!("[started pid {pid}]")));
        assert!(live_pids().contains(&pid));
        assert!(has_live());

        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
        assert!(!p.is_active());
        assert!(has_log(&p, "[terminated by signal]"));
        assert!(!live_pids().contains(&pid));
        assert!(wait_group_gone(pid));
    }

    #[test]
    fn stop_kills_children_of_the_shell() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry("sleep 31 & wait", false));
        let pid = wait_running(&p);
        thread::sleep(Duration::from_millis(300));
        assert!(group_alive(pid));
        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
        assert!(wait_group_gone(pid), "orphaned sleep survived in the process group");
        let left = Command::new("pgrep").args(["-f", "sleep 31"]).output().unwrap();
        assert!(left.stdout.is_empty(), "orphaned sleep survived");
    }

    #[test]
    fn stop_is_a_noop_unless_running_or_restarting() {
        let _s = shared();
        let p = Proc::new();
        p.stop();
        assert_eq!(p.status(), Status::Stopped);
        assert_eq!(count_logs(&p, "["), 0);

        let q = Proc::new();
        q.start(&entry("exit 0", false));
        assert!(wait_for(&q, |s| *s == Status::Exited(Some(0))));
        q.stop();
        assert_eq!(q.status(), Status::Exited(Some(0)));

        let f = Proc::new();
        f.start(&entry_in("true", "/nonexistent-panidock-dir"));
        f.stop();
        assert!(matches!(f.status(), Status::Failed(_)));
    }

    #[test]
    fn start_while_running_is_a_noop() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry("sleep 32", false));
        let pid = wait_running(&p);
        p.start(&entry("sleep 33", false));
        assert!(matches!(p.status(), Status::Running { pid: q, .. } if q == pid));
        assert_eq!(count_logs(&p, "[started pid"), 1);
        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
    }

    #[test]
    fn start_while_stopping_is_a_noop() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry("trap '' TERM; echo ready; sleep 40", false));
        assert!(wait_log(&p, "ready"));
        let pid = wait_running(&p);
        p.stop();
        assert_eq!(p.status(), Status::Stopping);
        assert!(p.is_active());
        p.start(&entry("echo second", false));
        assert_eq!(p.status(), Status::Stopping);
        assert_eq!(count_logs(&p, "[started pid"), 1);
        // The TERM-ignoring command is force-killed after the grace period.
        assert!(wait_secs(10, || p.status() == Status::Stopped));
        assert!(wait_group_gone(pid));
    }

    #[test]
    fn stop_escalates_to_sigkill_when_sigterm_is_ignored() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry("trap '' TERM; echo ready; sleep 41", false));
        assert!(wait_log(&p, "ready"));
        let pid = wait_running(&p);

        let t = Instant::now();
        p.stop();
        thread::sleep(Duration::from_millis(1200));
        assert_eq!(p.status(), Status::Stopping, "process ignored SIGTERM, so it is still stopping");
        assert!(group_alive(pid));

        assert!(wait_secs(10, || p.status() == Status::Stopped));
        assert!(t.elapsed() >= KILL_GRACE - Duration::from_millis(200), "killed before the grace period");
        assert!(wait_group_gone(pid));
        assert!(has_log(&p, "[terminated by signal]"));
    }

    #[test]
    fn terminate_does_not_kill_when_the_pid_is_already_gone() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        // A different command now owns the proc; the stale pid passed to terminate must be spared.
        p.start(&entry("sleep 42", false));
        let live = wait_running(&p);
        let mut stale = Command::new("sleep");
        stale.arg("43");
        detach(&mut stale);
        let mut stale = stale.spawn().unwrap();
        terminate(&p, stale.id());
        thread::sleep(KILL_GRACE + Duration::from_millis(400));
        assert!(matches!(p.status(), Status::Running { pid, .. } if pid == live));
        assert!(stale.try_wait().unwrap().is_some(), "SIGTERM phase still reaches the stale pid's group");
        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
    }

    #[test]
    fn restart_gets_new_pid_and_uses_the_new_entry() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry("sleep 30", false));
        let first = wait_running(&p);
        p.restart(&entry("echo second; sleep 30", false));
        assert!(wait_for(&p, |s| matches!(s, Status::Running { pid, .. } if *pid != first)));
        assert!(wait_log(&p, "second"));
        assert!(wait_group_gone(first));
        assert_eq!(count_logs(&p, "[started pid"), 2);
        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
    }

    #[test]
    fn restart_when_stopped_or_exited_just_starts() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.restart(&entry("sleep 34", false));
        assert!(matches!(p.status(), Status::Running { .. }));
        assert_eq!(count_logs(&p, "[started pid"), 1);
        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));

        let q = Proc::new();
        let _rq = Reaper::new(&q);
        q.start(&entry("exit 2", false));
        assert!(wait_for(&q, |s| *s == Status::Exited(Some(2))));
        q.restart(&entry("sleep 35", false));
        wait_running(&q);
        q.stop();
        assert!(wait_for(&q, |s| *s == Status::Stopped));
    }

    #[test]
    fn restart_after_a_failed_start_recovers() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry_in("sleep 36", "/nonexistent-panidock-dir"));
        assert!(matches!(p.status(), Status::Failed(_)));
        p.restart(&entry("sleep 36", false));
        wait_running(&p);
        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
    }

    #[test]
    fn restart_while_stopping_marks_restart() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        // Takes a second to honour SIGTERM, so the proc stays in Stopping long enough to observe.
        p.start(&entry("trap 'sleep 1; exit 0' TERM; sleep 44 & echo ready; wait", false));
        assert!(wait_log(&p, "ready"));
        let first = wait_running(&p);
        p.stop();
        assert_eq!(p.status(), Status::Stopping);
        p.restart(&entry("echo second; sleep 37", false));
        assert_eq!(p.status(), Status::Stopping, "restart only records intent while stopping");

        assert!(wait_for(&p, |s| matches!(s, Status::Running { pid, .. } if *pid != first)));
        assert!(wait_log(&p, "second"));
        assert_eq!(count_logs(&p, "[started pid"), 2);
        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
    }

    /// Regression: `restart` while `Stopping` must cancel the earlier `stop()`. Otherwise the
    /// replacement behaves as if asked to stop and, on a natural exit, reports `Stopped` (and
    /// ignores `auto_restart`) instead of `Exited(..)`.
    #[test]
    fn restart_while_stopping_then_natural_exit_reports_exit_code() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry("trap 'sleep 1; exit 0' TERM; sleep 45 & echo ready; wait", false));
        assert!(wait_log(&p, "ready"));
        p.stop();
        p.restart(&entry("sleep 1; exit 4", false));
        assert!(wait_secs(10, || matches!(p.status(), Status::Exited(_) | Status::Stopped)));
        assert_eq!(p.status(), Status::Exited(Some(4)));
    }

    #[test]
    fn restart_during_restart_delay_starts_immediately_and_cancels_the_pending_one() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry("exit 1", true));
        assert!(wait_for(&p, |s| *s == Status::Restarting));
        p.restart(&entry("sleep 38", false));
        let pid = wait_running(&p);
        // Outlast the delay: the stale waiter must notice the generation change and not spawn.
        thread::sleep(RESTART_DELAY + Duration::from_millis(600));
        assert_eq!(count_logs(&p, "[started pid"), 2);
        assert!(matches!(p.status(), Status::Running { pid: q, .. } if q == pid));
        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
    }

    #[test]
    fn start_during_restart_delay_does_not_double_spawn() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry("exit 1", true));
        assert!(wait_for(&p, |s| *s == Status::Restarting));
        assert!(p.is_active());
        p.start(&entry("sleep 39", false));
        let pid = wait_running(&p);
        thread::sleep(RESTART_DELAY + Duration::from_millis(600));
        assert_eq!(count_logs(&p, "[started pid"), 2);
        assert!(matches!(p.status(), Status::Running { pid: q, .. } if q == pid));
        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
    }

    #[test]
    fn stop_while_restarting_cancels_the_pending_restart() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry("exit 1", true));
        assert!(wait_for(&p, |s| *s == Status::Restarting));
        p.stop();
        assert_eq!(p.status(), Status::Stopped);
        assert!(!p.is_active());
        thread::sleep(RESTART_DELAY + Duration::from_millis(600));
        assert_eq!(p.status(), Status::Stopped);
        assert_eq!(count_logs(&p, "[started pid"), 1);
    }

    #[test]
    fn auto_restart_brings_a_failing_command_back() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        let t = Instant::now();
        p.start(&entry("echo boom; exit 1", true));
        assert!(wait_for(&p, |s| *s == Status::Restarting));
        assert!(wait_secs(10, || count_logs(&p, "[started pid") >= 2));
        assert!(t.elapsed() >= RESTART_DELAY - Duration::from_millis(100), "restarted before the delay");
        assert!(wait_secs(5, || p.with_logs(|l| l.iter().filter(|x| x.text == "boom").count()) >= 2));
        assert!(count_logs(&p, "[exited with code 1]") >= 1);
        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
    }

    #[test]
    fn exit_codes_and_signal_death() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry("exit 3", false));
        assert!(wait_for(&p, |s| *s == Status::Exited(Some(3))));
        assert!(has_log(&p, "[exited with code 3]"));
        assert!(!p.is_active());

        let q = Proc::new();
        q.start(&entry("kill -9 $$", false));
        assert!(wait_for(&q, |s| *s == Status::Exited(None)));
        assert!(has_log(&q, "[terminated by signal]"));

        // A finished proc can be started again.
        q.start(&entry("exit 0", false));
        assert!(wait_for(&q, |s| *s == Status::Exited(Some(0))));
    }

    #[test]
    fn spawn_failure_is_reported_as_failed_with_a_log_line() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry_in("echo never", "/nonexistent-panidock-dir/x"));
        let Status::Failed(msg) = p.status() else { panic!("expected Failed, got {:?}", p.status()) };
        assert!(!msg.is_empty());
        assert!(!p.is_active());
        assert!(
            p.with_logs(|l| l.iter().any(|x| x.stream == Stream::Sys && x.text == format!("[failed to start: {msg}]")))
        );
        assert_eq!(count_logs(&p, "[started pid"), 0);
    }

    #[test]
    fn cwd_is_honoured_and_trimmed() {
        let _s = shared();
        let dir = crate::testutil::temp_dir("runner-cwd");
        let want = dir.canonicalize().unwrap().to_string_lossy().into_owned();

        let p = Proc::new();
        p.start(&entry_in("pwd -P", &format!("  {}  ", dir.display())));
        assert!(wait_log(&p, &want), "pwd did not print {want}");

        // Blank cwd means "inherit the app's directory".
        let q = Proc::new();
        let here = std::env::current_dir().unwrap().canonicalize().unwrap();
        q.start(&entry_in("pwd -P", "   "));
        assert!(wait_log(&q, &here.to_string_lossy()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tilde_cwd_expands_to_home() {
        let (_env, _g) = exclusive();
        let home = crate::testutil::temp_dir("runner-home");
        std::fs::create_dir(home.join("work")).unwrap();
        let _h = EnvVar::set("HOME", &home);
        let want = home.join("work").canonicalize().unwrap().to_string_lossy().into_owned();

        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry_in("pwd -P", "~/work"));
        assert!(
            wait_log(&p, &want),
            "pwd did not print {want}; logs: {:?}",
            p.with_logs(|l| l.iter().map(|x| x.text.clone()).collect::<Vec<_>>())
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn expand_home_variants() {
        let (_env, _g) = exclusive();
        let home = crate::testutil::temp_dir("runner-expand");
        let _h = EnvVar::set("HOME", &home);
        assert_eq!(expand_home("~"), home);
        assert_eq!(expand_home("~/x"), home.join("x"));
        assert_eq!(expand_home("~/a/b"), home.join("a/b"));
        assert_eq!(expand_home("~/"), home);
        assert_eq!(expand_home("/abs/path"), std::path::PathBuf::from("/abs/path"));
        assert_eq!(expand_home("~bob/x"), std::path::PathBuf::from("~bob/x"), "only ~ and ~/ are home-relative");
        assert_eq!(expand_home("rel/path"), std::path::PathBuf::from("rel/path"));
        assert_eq!(expand_home("a/~/b"), std::path::PathBuf::from("a/~/b"));
        assert_eq!(expand_home(""), std::path::PathBuf::from(""));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn stdout_and_stderr_are_tagged() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry("echo out-line; echo err-line >&2", false));
        assert!(wait_for(&p, |s| *s == Status::Exited(Some(0))));
        assert!(wait_secs(5, || has_log(&p, "out-line") && has_log(&p, "err-line")));
        p.with_logs(|l| {
            assert!(l.iter().any(|x| x.stream == Stream::Out && x.text == "out-line"));
            assert!(l.iter().any(|x| x.stream == Stream::Err && x.text == "err-line"));
            assert!(!l.iter().any(|x| x.stream == Stream::Err && x.text == "out-line"));
            assert!(l.iter().any(|x| x.stream == Stream::Sys && x.text.starts_with("[started pid")));
        });
    }

    #[test]
    fn output_is_decoded_lossily_and_crlf_is_trimmed() {
        let _s = shared();
        let p = Proc::new();
        // Octal escapes: \303\251 is a valid e-acute, \377 is invalid UTF-8.
        p.start(&entry(r"printf 'caf\303\251\n--\377--\nwin\r\n\nlast-without-newline'", false));
        assert!(wait_log(&p, "last-without-newline"));
        p.with_logs(|l| {
            let out: Vec<&str> = l.iter().filter(|x| x.stream == Stream::Out).map(|x| x.text.as_str()).collect();
            assert_eq!(out, ["café", "--\u{FFFD}--", "win", "", "last-without-newline"]);
        });
    }

    #[test]
    fn log_buffer_is_capped_at_2000_lines_dropping_the_oldest() {
        let p = Proc::new();
        {
            let mut g = lock(&p.0);
            for i in 0..2005 {
                g.push(Stream::Out, format!("line {i}"));
            }
        }
        p.with_logs(|l| {
            assert_eq!(l.len(), MAX_LOG_LINES);
            assert_eq!(l.front().unwrap().text, "line 5");
            assert_eq!(l.back().unwrap().text, "line 2004");
        });
        lock(&p.0).log("sys".into());
        p.with_logs(|l| {
            assert_eq!(l.len(), MAX_LOG_LINES);
            assert_eq!(l.front().unwrap().text, "line 6");
            assert_eq!(l.back().unwrap().stream, Stream::Sys);
        });
    }

    #[test]
    fn log_cap_applies_to_real_output() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry("seq 1 2100", false));
        assert!(wait_for(&p, |s| *s == Status::Exited(Some(0))));
        assert!(wait_log(&p, "2100"));
        p.with_logs(|l| {
            assert_eq!(l.len(), MAX_LOG_LINES);
            assert!(!l.iter().any(|x| x.text == "1"), "oldest lines must have been dropped");
        });
    }

    #[test]
    fn clear_logs_empties_the_buffer() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry("echo one; echo two", false));
        assert!(wait_for(&p, |s| *s == Status::Exited(Some(0))));
        assert!(wait_log(&p, "two"));
        // Let the exit line land too, so nothing arrives after the clear.
        assert!(wait_log(&p, "[exited with code 0]"));
        p.clear_logs();
        assert_eq!(p.with_logs(|l| l.len()), 0);
        p.clear_logs();
        assert_eq!(p.with_logs(|l| l.len()), 0);
    }

    #[test]
    fn is_active_for_every_status() {
        let p = Proc::new();
        let cases = [
            (Status::Stopped, false),
            (Status::Running { pid: 1, since: Instant::now() }, true),
            (Status::Stopping, true),
            (Status::Restarting, true),
            (Status::Exited(Some(1)), false),
            (Status::Exited(None), false),
            (Status::Failed("x".into()), false),
        ];
        for (status, active) in cases {
            lock(&p.0).status = status.clone();
            assert_eq!(p.is_active(), active, "{status:?}");
            assert_eq!(p.status(), status);
        }
    }

    #[test]
    fn status_and_stream_debug_and_equality() {
        assert_eq!(format!("{:?}", Status::Stopped), "Stopped");
        assert_eq!(format!("{:?}", Status::Stopping), "Stopping");
        assert_eq!(format!("{:?}", Status::Restarting), "Restarting");
        assert_eq!(format!("{:?}", Status::Exited(Some(3))), "Exited(Some(3))");
        assert_eq!(format!("{:?}", Status::Exited(None)), "Exited(None)");
        assert_eq!(format!("{:?}", Status::Failed("nope".into())), "Failed(\"nope\")");
        assert!(format!("{:?}", Status::Running { pid: 9, since: Instant::now() }).starts_with("Running { pid: 9"));

        assert_eq!(Status::Exited(Some(1)), Status::Exited(Some(1)));
        assert_ne!(Status::Exited(Some(1)), Status::Exited(None));
        assert_ne!(Status::Exited(Some(1)), Status::Exited(Some(2)));
        assert_eq!(Status::Failed("a".into()), Status::Failed("a".into()));
        assert_ne!(Status::Failed("a".into()), Status::Failed("b".into()));
        let now = Instant::now();
        assert_eq!(Status::Running { pid: 1, since: now }, Status::Running { pid: 1, since: now });
        assert_ne!(Status::Running { pid: 1, since: now }, Status::Running { pid: 2, since: now });
        assert_ne!(Status::Stopped, Status::Stopping);
        assert_eq!(Status::Stopped.clone(), Status::Stopped);

        assert_eq!(format!("{:?}", Stream::Out), "Out");
        assert_eq!(format!("{:?}", Stream::Err), "Err");
        assert_eq!(format!("{:?}", Stream::Sys), "Sys");
        let s = Stream::Out;
        let copy = s;
        assert_eq!(s, copy);
        assert_ne!(Stream::Out, Stream::Err);
    }

    #[test]
    fn has_live_tracks_running_processes() {
        let (_env, _g) = exclusive();
        // Tests in other modules start processes without taking the gate, so this judges only its
        // own pid and waits for the rest to finish before expecting an empty registry.
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry("sleep 46", false));
        let pid = wait_running(&p);
        assert!(has_live());
        assert!(live_pids().contains(&pid));

        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
        assert!(wait_secs(8, || !live_pids().contains(&pid)), "{pid} is still registered");
        assert!(wait_secs(60, || !has_live()), "live pids left over: {:?}", live_pids());
    }

    #[test]
    fn shutdown_stops_everything_quickly_including_sigterm_ignorers() {
        let _s = shared();
        let a = Proc::new();
        let b = Proc::new();
        let stubborn = Proc::new();
        let idle = Proc::new();
        let reaper = Reaper(vec![a.clone(), b.clone(), stubborn.clone(), idle.clone()]);
        a.start(&entry("echo ready; sleep 47", false));
        b.start(&entry("sleep 48 & echo ready; wait", false));
        stubborn.start(&entry("trap '' TERM; echo ready; sleep 49", false));
        for p in [&a, &b, &stubborn] {
            assert!(wait_log(p, "ready"));
        }
        let pids: Vec<u32> = [&a, &b, &stubborn].iter().map(|p| wait_running(p)).collect();

        let t = Instant::now();
        shutdown(&reaper.0);
        let took = t.elapsed();
        assert!(took < Duration::from_secs(3), "shutdown took {took:?}");

        for pid in &pids {
            assert!(wait_group_gone(*pid), "group {pid} survived shutdown");
        }
        for p in [&a, &b, &stubborn] {
            assert!(wait_for(p, |s| *s == Status::Stopped), "{:?}", p.status());
        }
        assert_eq!(idle.status(), Status::Stopped);
    }

    #[test]
    fn shutdown_of_nothing_returns_immediately() {
        let t = Instant::now();
        shutdown(&[]);
        shutdown(&[Proc::new()]);
        assert!(t.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn shutdown_cancels_a_pending_auto_restart() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry("exit 1", true));
        assert!(wait_for(&p, |s| *s == Status::Restarting));
        shutdown(std::slice::from_ref(&p));
        thread::sleep(RESTART_DELAY + Duration::from_millis(600));
        assert_eq!(count_logs(&p, "[started pid"), 1, "shutdown must not allow another spawn");
        assert!(lock(&p.0).pid.is_none());
    }

    #[test]
    fn shell_command_uses_shell_env_with_sh_fallback() {
        let (_env, _g) = exclusive();
        {
            let _v = EnvVar::set("SHELL", "/bin/custom-shell");
            let c = shell_command("echo hi");
            assert_eq!(c.get_program(), "/bin/custom-shell");
            let args: Vec<_> = c.get_args().collect();
            assert_eq!(args, ["-l", "-c", "echo hi"]);
        }
        {
            let _v = EnvVar::unset("SHELL");
            let c = shell_command("exit 0");
            assert_eq!(c.get_program(), "/bin/sh");
            let args: Vec<_> = c.get_args().collect();
            assert_eq!(args, ["-l", "-c", "exit 0"]);
        }
        // The fallback shell really runs commands end to end.
        let _v = EnvVar::unset("SHELL");
        let p = Proc::new();
        p.start(&entry("echo via-sh", false));
        assert!(wait_log(&p, "via-sh"));
        assert!(wait_for(&p, |s| *s == Status::Exited(Some(0))));
    }

    #[test]
    fn kill_tree_signals_the_group_and_tolerates_missing_ones() {
        let mut c = Command::new("sleep");
        c.arg("50");
        detach(&mut c);
        let mut child = c.spawn().unwrap();
        let pid = child.id();
        kill_tree(pid, false);
        let status = child.wait().unwrap();
        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&status), Some(libc::SIGTERM));
        // Group no longer exists: must be harmless.
        kill_tree(pid, true);

        let mut c = Command::new("sleep");
        c.arg("51");
        detach(&mut c);
        let mut child = c.spawn().unwrap();
        kill_tree(child.id(), true);
        let status = child.wait().unwrap();
        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&status), Some(libc::SIGKILL));
    }

    // ───────────── regression tests for the concurrency / robustness fixes ─────────────

    fn pgrep(pattern: &str) -> Vec<i32> {
        let out = Command::new("pgrep").args(["-f", pattern]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).split_whitespace().filter_map(|s| s.parse().ok()).collect()
    }

    /// Kills (by exact pid) anything still matching a unique `sleep N` pattern when dropped, so a
    /// failing assertion cannot leave an orphan behind.
    struct OrphanGuard(&'static str);

    impl Drop for OrphanGuard {
        fn drop(&mut self) {
            for pid in pgrep(self.0) {
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
    }

    /// SIGKILLs these process groups when dropped.
    #[derive(Default)]
    struct GroupReaper(Vec<u32>);

    impl Drop for GroupReaper {
        fn drop(&mut self) {
            for &pid in &self.0 {
                kill_tree(pid, true);
            }
        }
    }

    fn lines_of(p: &Proc, stream: Stream) -> Vec<String> {
        p.with_logs(|l| l.iter().filter(|x| x.stream == stream).map(|x| x.text.clone()).collect())
    }

    fn started_pids(p: &Proc) -> Vec<u32> {
        p.with_logs(|l| {
            l.iter().filter_map(|x| x.text.strip_prefix("[started pid ")?.strip_suffix(']')?.parse().ok()).collect()
        })
    }

    /// Regression: `start` claims the slot under the lock, so two simultaneous callers can never
    /// both spawn a child (the second used to leak an untracked process).
    #[test]
    fn concurrent_start_spawns_exactly_one_child() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        let mut groups = GroupReaper::default();
        let e = entry("sleep 4801", false);
        for round in 0..30 {
            let before = count_logs(&p, "[started pid");
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let threads: Vec<_> = (0..2)
                .map(|_| {
                    let (p, e, b) = (p.clone(), e.clone(), barrier.clone());
                    thread::spawn(move || {
                        b.wait();
                        p.start(&e);
                    })
                })
                .collect();
            for t in threads {
                t.join().unwrap();
            }
            let pid = wait_running(&p);
            thread::sleep(Duration::from_millis(30));
            assert_eq!(count_logs(&p, "[started pid") - before, 1, "round {round}: more than one spawn");
            let all = started_pids(&p);
            groups.0.extend(all.iter().copied());
            let live_mine = live_pids().iter().filter(|q| all.contains(q)).count();
            assert_eq!(live_mine, 1, "round {round}: a second child is alive and untracked");
            assert!(live_pids().contains(&pid));
            assert!(!lock(&p.0).starting, "round {round}: claim must be released");

            p.stop();
            assert!(wait_for(&p, |s| *s == Status::Stopped), "round {round}: {:?}", p.status());
            assert!(wait_group_gone(pid));
        }
        assert_eq!(count_logs(&p, "[started pid"), 30);
    }

    #[test]
    fn start_is_ignored_while_a_spawn_is_in_flight() {
        let _s = shared();
        let p = Proc::new();
        lock(&p.0).starting = true;
        p.start(&entry("echo nope", false));
        assert_eq!(p.status(), Status::Stopped);
        assert_eq!(count_logs(&p, "["), 0, "nothing may be spawned while another spawn owns the slot");
        assert!(lock(&p.0).starting, "the other spawner's claim is left untouched");
        assert!(lock(&p.0).entry.command.is_empty(), "the in-flight entry must not be replaced");
    }

    #[test]
    fn spawn_failure_releases_the_starting_claim() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry_in("true", "/nonexistent-panidock-dir"));
        assert!(matches!(p.status(), Status::Failed(_)));
        assert!(!lock(&p.0).starting);
        let _r = Reaper::new(&p);
        p.start(&entry("sleep 4802", false));
        wait_running(&p);
        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
    }

    /// Regression: a `stop` that lands while the child is still being created used to be lost.
    #[test]
    fn stop_while_starting_kills_the_new_child_before_it_runs() {
        let _s = shared();
        let _o = OrphanGuard("sleep 4803");
        let p = Proc::new();
        {
            let mut g = lock(&p.0);
            g.starting = true;
            g.entry = entry("echo ignored; sleep 4803", false);
        }
        p.stop();
        {
            let g = lock(&p.0);
            assert!(g.stop && !g.restart && g.starting);
            assert_eq!(g.status, Status::Stopped, "stop only records intent while a spawn is in flight");
        }

        spawn_child(p.clone());

        assert_eq!(p.status(), Status::Stopped);
        assert!(!p.is_active());
        assert!(has_log(&p, "[stopped before it finished starting]"));
        assert_eq!(count_logs(&p, "[started pid"), 0);
        let g = lock(&p.0);
        assert!(!g.starting && g.pid.is_none());
        drop(g);
        assert!(wait_secs(5, || pgrep("sleep 4803").is_empty()), "the child must not survive");
        assert!(!has_log(&p, "ignored"));
    }

    /// Same window, but the stop is issued from another thread while a real `start` is racing.
    #[test]
    fn stop_racing_a_real_start_never_leaves_a_child_behind() {
        let _s = shared();
        let _o = OrphanGuard("sleep 4804");
        for _ in 0..10 {
            let p = Proc::new();
            let _r = Reaper::new(&p);
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let t = {
                let (p, b) = (p.clone(), barrier.clone());
                thread::spawn(move || {
                    b.wait();
                    p.start(&entry("sleep 4804", false));
                })
            };
            barrier.wait();
            p.stop();
            t.join().unwrap();
            // Either the stop beat the claim (child runs, stop was a no-op) or it was honoured;
            // both are consistent. What must hold: status and bookkeeping agree.
            match p.status() {
                Status::Stopped => {
                    assert!(wait_secs(5, || lock(&p.0).pid.is_none()));
                }
                Status::Running { pid, .. } => {
                    assert!(live_pids().contains(&pid));
                    p.stop();
                    assert!(wait_for(&p, |s| *s == Status::Stopped));
                }
                // The stop was honoured after the child existed: it is on its way down.
                Status::Stopping => {
                    assert!(wait_for(&p, |s| *s == Status::Stopped));
                    assert!(wait_secs(5, || lock(&p.0).pid.is_none()));
                }
                s => panic!("unexpected {s:?}"),
            }
            assert!(wait_secs(5, || !p.is_active()));
            assert!(wait_secs(5, || pgrep("sleep 4804").is_empty()), "a child escaped the stop");
        }
    }

    #[test]
    fn restart_while_starting_cancels_a_pending_stop_and_returns() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        {
            let mut g = lock(&p.0);
            g.starting = true;
            g.stop = true;
        }
        p.restart(&entry("sleep 4805", false));
        {
            let g = lock(&p.0);
            assert!(!g.stop, "the raced-in stop must be cancelled");
            assert!(!g.restart && g.starting);
            assert_eq!(g.status, Status::Stopped, "restart must not touch the status or spawn");
            assert!(g.entry.command.is_empty(), "restart returns early without replacing the entry");
        }
        assert_eq!(count_logs(&p, "["), 0);

        // The spawn that was in flight now completes as a normal start.
        lock(&p.0).entry = entry("sleep 4805", false);
        spawn_child(p.clone());
        wait_running(&p);
        assert!(!has_log(&p, "[stopped before it finished starting]"));
        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
    }

    const SLOW_TERM: &str = "trap 'sleep 1; exit 0' TERM; sleep 4806 & echo ready; wait";

    /// Regression: a `stop` after a `restart` request (proc still `Stopping`) must win.
    #[test]
    fn restart_then_stop_ends_stopped_and_does_not_respawn() {
        let _s = shared();
        let _o = OrphanGuard("sleep 4806");
        let _o2 = OrphanGuard("sleep 4807");
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry(SLOW_TERM, false));
        assert!(wait_log(&p, "ready"));
        wait_running(&p);

        p.restart(&entry("echo second; sleep 4807", false));
        assert_eq!(p.status(), Status::Stopping);
        assert!(lock(&p.0).restart);
        p.stop();
        assert_eq!(p.status(), Status::Stopping);
        {
            let g = lock(&p.0);
            assert!(g.stop && !g.restart, "stop must clear the pending restart");
        }

        assert!(wait_secs(10, || p.status() == Status::Stopped), "{:?}", p.status());
        // Outlast anything that could still respawn.
        thread::sleep(Duration::from_millis(800));
        assert_eq!(p.status(), Status::Stopped);
        assert_eq!(count_logs(&p, "[started pid"), 1, "no respawn after restart + stop");
        assert!(!has_log(&p, "second"));
        assert!(lock(&p.0).pid.is_none());
        assert!(pgrep("sleep 4807").is_empty());
        assert!(wait_secs(5, || pgrep("sleep 4806").is_empty()));
    }

    /// Restart then a delete-like stop: the owner lets go of the `Proc` right away, yet nothing
    /// may keep running afterwards.
    #[test]
    fn restart_then_stop_then_drop_leaves_no_live_process() {
        let _s = shared();
        let _o = OrphanGuard("sleep 4806");
        let _o2 = OrphanGuard("sleep 4808");
        let mut groups = GroupReaper::default();
        let p = Proc::new();
        p.start(&entry(SLOW_TERM, false));
        assert!(wait_log(&p, "ready"));
        let first = wait_running(&p);
        groups.0.push(first);

        p.restart(&entry("sleep 4808", false));
        p.stop();
        let weak = Arc::downgrade(&p.0);
        drop(p); // only the waiter/pump threads keep it alive now

        assert!(wait_group_gone(first), "first group survived");
        assert!(wait_secs(8, || !live_pids().contains(&first)));
        assert!(wait_secs(8, || weak.strong_count() == 0), "the proc must finish and be freed");
        thread::sleep(Duration::from_millis(600));
        assert!(pgrep("sleep 4808").is_empty(), "a replacement was spawned after the stop");
        assert!(pgrep("sleep 4806").is_empty());
    }

    /// Regression: the restart branch of the waiter sweeps the old process group before respawning.
    #[test]
    fn restart_kills_stragglers_left_by_the_old_shell() {
        let _s = shared();
        let _o = OrphanGuard("sleep 4811");
        let _o2 = OrphanGuard("sleep 4812");
        let p = Proc::new();
        let _r = Reaper::new(&p);
        // The shell dies on TERM, but its background sleep ignores TERM and so outlives it.
        p.start(&entry("(trap '' TERM; exec sleep 4811) & echo ready; wait", false));
        assert!(wait_log(&p, "ready"));
        let first = wait_running(&p);
        assert!(wait_secs(5, || !pgrep("sleep 4811").is_empty()));

        p.restart(&entry("sleep 4812", false));
        assert!(wait_for(&p, |s| matches!(s, Status::Running { pid, .. } if *pid != first)));
        assert!(wait_secs(5, || pgrep("sleep 4811").is_empty()), "orphan of the old group survived the restart");
        assert!(wait_group_gone(first));
        assert!(!pgrep("sleep 4812").is_empty(), "the replacement must be running");
        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
    }

    /// Regression: the auto-restart branch sweeps the old process group too.
    #[test]
    fn auto_restart_kills_stragglers_left_by_the_old_shell() {
        let _s = shared();
        let _o = OrphanGuard("sleep 4813");
        let p = Proc::new();
        let _r = Reaper::new(&p);
        // Backgrounds a sleeper and fails at once; every cycle would leak one without the sweep.
        p.start(&entry("sleep 4813 & exit 1", true));
        assert!(wait_for(&p, |s| *s == Status::Restarting));
        assert!(wait_secs(3, || pgrep("sleep 4813").is_empty()), "orphan survived the auto-restart sweep");

        assert!(wait_secs(10, || count_logs(&p, "[started pid") >= 2));
        assert!(wait_secs(3, || pgrep("sleep 4813").is_empty()), "second cycle leaked too");
        p.stop();
        assert!(wait_for(&p, |s| *s == Status::Stopped));
        assert!(wait_secs(5, || pgrep("sleep 4813").is_empty()));
    }

    /// Regression: `shutdown` used to leave a pending auto-restart in `Restarting`.
    #[test]
    fn shutdown_turns_restarting_into_stopped_and_nothing_respawns() {
        let _s = shared();
        let p = Proc::new();
        let _r = Reaper::new(&p);
        p.start(&entry("exit 1", true));
        assert!(wait_for(&p, |s| *s == Status::Restarting));

        shutdown(std::slice::from_ref(&p));
        assert_eq!(p.status(), Status::Stopped);
        assert!(!p.is_active());

        thread::sleep(RESTART_DELAY + Duration::from_millis(700));
        assert_eq!(p.status(), Status::Stopped, "must stay stopped after the delay");
        assert_eq!(count_logs(&p, "[started pid"), 1);
        assert!(lock(&p.0).pid.is_none());
    }

    #[test]
    fn shutdown_of_a_stopped_or_exited_proc_keeps_its_status() {
        let _s = shared();
        let a = Proc::new();
        let b = Proc::new();
        b.start(&entry("exit 5", false));
        assert!(wait_for(&b, |s| *s == Status::Exited(Some(5))));
        shutdown(&[a.clone(), b.clone()]);
        assert_eq!(a.status(), Status::Stopped);
        assert_eq!(b.status(), Status::Exited(Some(5)));
    }

    #[test]
    fn registry_registers_new_procs_and_prunes_dropped_ones() {
        let present = |w: &std::sync::Weak<Mutex<Inner>>| {
            ALL.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|x| x.ptr_eq(w))
        };
        let p = Proc::new();
        let w = Arc::downgrade(&p.0);
        assert!(present(&w), "Proc::new must register itself");
        assert_eq!(w.strong_count(), 1);
        drop(p);
        assert_eq!(w.strong_count(), 0);
        // The next `Proc::new` prunes dead entries (the weak we hold keeps the address unique).
        let _q = Proc::new();
        assert!(!present(&w), "dropped proc must be pruned from the registry");
    }

    /// `shutdown_all` is scoped to this test's own procs through the `test_scope` hook, so it
    /// cannot kill commands that unrelated tests are running at the same time.
    #[test]
    fn shutdown_all_stops_every_registered_proc_including_unowned_ones() {
        let (_env, _g) = exclusive();
        let mut groups = GroupReaper::default();
        let _o = OrphanGuard("sleep 4821");
        let _o2 = OrphanGuard("sleep 4822");
        let _o3 = OrphanGuard("sleep 4823");
        let _o4 = OrphanGuard("sleep 4824");
        let _o5 = OrphanGuard("sleep 4825");

        let plain = Proc::new();
        plain.start(&entry("sleep 4821 & echo ready; wait", false));
        let stubborn = Proc::new();
        stubborn.start(&entry("trap '' TERM; echo ready; sleep 4822", false));
        let restarting = Proc::new();
        restarting.start(&entry("exit 1", true));
        let bystander = Proc::new();
        let _rb = Reaper::new(&bystander);
        bystander.start(&entry("echo ready; sleep 4825", false));

        // A proc nobody owns any more: only its own waiter/pump threads keep it alive.
        let (unowned_weak, unowned_addr, unowned_pid) = {
            let u = Proc::new();
            u.start(&entry("sleep 4823 & echo ready; wait", false));
            assert!(wait_log(&u, "ready"));
            let pid = wait_running(&u);
            (Arc::downgrade(&u.0), test_scope::addr(&u), pid)
        };
        groups.0.push(unowned_pid);
        assert!(unowned_weak.upgrade().is_some(), "the running proc must outlive its owner");

        for p in [&plain, &stubborn, &bystander] {
            assert!(wait_log(p, "ready"));
        }
        assert!(wait_for(&restarting, |s| *s == Status::Restarting));
        let plain_pid = wait_running(&plain);
        let stubborn_pid = wait_running(&stubborn);
        let bystander_pid = wait_running(&bystander);
        groups.0.extend([plain_pid, stubborn_pid, bystander_pid]);

        test_scope::set(Some(vec![
            test_scope::addr(&plain),
            test_scope::addr(&stubborn),
            test_scope::addr(&restarting),
            unowned_addr,
        ]));
        struct ClearScope;
        impl Drop for ClearScope {
            fn drop(&mut self) {
                test_scope::set(None);
            }
        }
        let _clear = ClearScope;
        let t = Instant::now();
        shutdown_all();
        let took = t.elapsed();
        test_scope::set(None);
        assert!(took < Duration::from_secs(4), "shutdown_all took {took:?}");

        assert_eq!(restarting.status(), Status::Stopped, "a pending auto-restart is cancelled");
        for pid in [plain_pid, stubborn_pid, unowned_pid] {
            assert!(wait_group_gone(pid), "group {pid} survived shutdown_all");
        }
        assert!(wait_for(&plain, |s| *s == Status::Stopped));
        assert!(wait_for(&stubborn, |s| *s == Status::Stopped));
        assert!(
            wait_secs(8, || unowned_weak.strong_count() == 0),
            "the unowned proc's threads must wind down once its group is dead"
        );
        assert!(!live_pids().contains(&unowned_pid));

        // Out of scope: left alone.
        assert!(matches!(bystander.status(), Status::Running { pid, .. } if pid == bystander_pid));
        assert!(group_alive(bystander_pid));
        thread::sleep(RESTART_DELAY + Duration::from_millis(600));
        assert_eq!(restarting.status(), Status::Stopped);
        assert_eq!(count_logs(&restarting, "[started pid"), 1);
    }

    #[test]
    fn test_scope_filter_passes_everything_when_unset() {
        let a = Proc::new();
        let b = Proc::new();
        assert_eq!(test_scope::filter(vec![a.clone(), b.clone()]).len(), 2);
        test_scope::set(Some(vec![test_scope::addr(&a)]));
        let kept = test_scope::filter(vec![a.clone(), b]);
        test_scope::set(None);
        assert_eq!(kept.len(), 1);
        assert_eq!(test_scope::addr(&kept[0]), test_scope::addr(&a));
    }

    // ───────────── pump: per-chunk line cap ─────────────

    fn x_count(lines: &[String], ch: char) -> usize {
        lines.iter().map(|l| l.chars().filter(|&c| c == ch).count()).sum()
    }

    fn cap() -> usize {
        MAX_LINE as usize
    }

    #[test]
    fn long_line_without_newline_is_split_into_capped_chunks() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry("printf 'x%.0s' $(seq 1 40000)", false));
        assert!(wait_secs(10, || x_count(&lines_of(&p, Stream::Out), 'x') == 40000));
        assert!(wait_for(&p, |s| *s == Status::Exited(Some(0))));
        let lines = lines_of(&p, Stream::Out);
        assert_eq!(lines.len(), 3, "{:?}", lines.iter().map(|l| l.chars().count()).collect::<Vec<_>>());
        let capped = format!("{}…", "x".repeat(cap()));
        assert_eq!(lines[0], capped);
        assert_eq!(lines[1], capped);
        assert_eq!(lines[2], "x".repeat(40000 - 2 * cap()), "the final chunk carries no marker");
    }

    #[test]
    fn huge_output_without_newlines_stays_bounded_and_lossless() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry("head -c 1000000 /dev/zero | tr '\\0' a", false));
        assert!(wait_secs(15, || x_count(&lines_of(&p, Stream::Out), 'a') == 1_000_000));
        let lines = lines_of(&p, Stream::Out);
        let marker_free: Vec<usize> = lines.iter().map(|l| l.trim_end_matches('…').chars().count()).collect();
        assert!(marker_free.iter().all(|&n| n <= cap()), "a line exceeded the cap");
        assert_eq!(lines.len(), 1_000_000usize.div_ceil(cap()));
        let (last, rest) = lines.split_last().unwrap();
        assert!(rest.iter().all(|l| l.ends_with('…')), "every non-final chunk is marked");
        assert!(!last.ends_with('…'));
        assert_eq!(x_count(&lines, '…'), lines.len() - 1);
    }

    #[test]
    fn cap_also_applies_to_stderr() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry("head -c 40000 /dev/zero | tr '\\0' e >&2", false));
        assert!(wait_secs(10, || x_count(&lines_of(&p, Stream::Err), 'e') == 40000));
        let lines = lines_of(&p, Stream::Err);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].ends_with('…') && lines[1].ends_with('…') && !lines[2].ends_with('…'));
        assert!(lines_of(&p, Stream::Out).is_empty());
    }

    #[test]
    fn short_crlf_and_over_long_lines_mix_correctly() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry(
            "printf 'short\\r\\n'; head -c 20000 /dev/zero | tr '\\0' b; printf '\\nafter\\r\\n'; printf 'tail-no-newline'",
            false,
        ));
        assert!(wait_log(&p, "tail-no-newline"));
        assert_eq!(
            lines_of(&p, Stream::Out),
            [
                "short".to_string(),
                format!("{}…", "b".repeat(cap())),
                "b".repeat(20000 - cap()),
                "after".to_string(),
                "tail-no-newline".to_string(),
            ]
        );
    }

    #[test]
    fn a_line_just_under_the_cap_is_kept_whole() {
        let _s = shared();
        let p = Proc::new();
        // cap-1 bytes plus the newline is exactly one full read: no split, no marker.
        p.start(&entry(&format!("head -c {} /dev/zero | tr '\\0' c; echo; echo next", cap() - 1), false));
        assert!(wait_log(&p, "next"));
        assert_eq!(lines_of(&p, Stream::Out), ["c".repeat(cap() - 1), "next".to_string()]);
    }

    #[test]
    fn a_line_of_exactly_the_cap_has_no_spurious_empty_line_after_it() {
        let _s = shared();
        let p = Proc::new();
        // `cap` bytes then a newline: the chunk ends right at the newline.
        p.start(&entry(&format!("head -c {} /dev/zero | tr '\\0' d; echo; echo next", cap()), false));
        assert!(wait_log(&p, "next"));
        let got = lines_of(&p, Stream::Out);
        assert_eq!(got.len(), 2, "unexpected extra lines: {:?}", got.iter().map(|l| l.len()).collect::<Vec<_>>());
        assert_eq!(got[0], format!("{}…", "d".repeat(cap())));
        assert_eq!(got[1], "next");
    }

    #[test]
    fn unterminated_final_chunk_is_logged_and_crlf_only_line_is_empty() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry("printf 'a\\r\\n\\r\\nz'", false));
        assert!(wait_log(&p, "z"));
        assert_eq!(lines_of(&p, Stream::Out), ["a", "", "z"]);
    }

    // ───────────── expand_home ─────────────

    #[test]
    fn user_style_tilde_cwd_is_not_expanded() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry_in("pwd", "~panidock-no-such-user/x"));
        // Taken literally, so the directory does not exist and the spawn fails.
        assert!(matches!(p.status(), Status::Failed(_)), "{:?}", p.status());
    }

    fn entry_env(cmd: &str, vars: &[(&str, &str)]) -> Entry {
        Entry {
            id: 1,
            name: "t".into(),
            command: cmd.into(),
            env: vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn the_commands_variables_reach_the_child() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry_env(
            "echo \"v=$PANIDOCK_T1|$PANIDOCK_T2\"",
            &[("PANIDOCK_T1", "hello world"), ("PANIDOCK_T2", "a=b")],
        ));
        assert!(
            wait_log(&p, "v=hello world|a=b"),
            "logs: {:?}",
            p.with_logs(|l| l.iter().map(|x| x.text.clone()).collect::<Vec<_>>())
        );
    }

    #[test]
    fn a_variable_that_is_not_allowed_is_skipped_and_logged_while_the_rest_still_apply() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry_env(
            "echo \"ok=$PANIDOCK_OK bad=$LD_PRELOAD\"",
            &[("PANIDOCK_OK", "1"), ("LD_PRELOAD", "/tmp/x.so"), ("BAD NAME", "x"), ("MULTI", "a\nb")],
        ));
        assert!(wait_log(&p, "ok=1 bad="), "the command did not run with the good variable");
        assert_eq!(count_logs(&p, "[ignored environment variable:"), 3);
        assert_eq!(count_logs(&p, "[ignored environment variable: LD_PRELOAD is not allowed"), 1);
        assert!(!has_log(&p, "bad=/tmp/x.so"));
    }

    #[test]
    fn a_restart_runs_with_the_new_variables() {
        let _s = shared();
        let p = Proc::new();
        p.start(&entry_env("echo \"v=$PANIDOCK_V\"; sleep 30", &[("PANIDOCK_V", "one")]));
        assert!(wait_log(&p, "v=one"));
        p.restart(&entry_env("echo \"v=$PANIDOCK_V\"; sleep 30", &[("PANIDOCK_V", "two")]));
        assert!(wait_log(&p, "v=two"), "the restart kept the old variables");
        p.stop();
        assert!(wait_for(&p, |s| !matches!(s, Status::Running { .. } | Status::Stopping)));
    }
}
