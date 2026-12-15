//! Drives the real `panidock --guardian` process: it must kill every registered process group
//! once its stdin closes (the app died), and ignore anything it cannot make sense of.
#![cfg(unix)]

use std::io::Write;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

struct Guardian {
    child: Child,
    stdin: Option<ChildStdin>,
}

impl Guardian {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_panidock"))
            .arg("--guardian")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("spawn guardian");
        let stdin = child.stdin.take();
        Guardian { child, stdin }
    }

    fn send(&mut self, raw: &[u8]) {
        let w = self.stdin.as_mut().expect("stdin still open");
        w.write_all(raw).and_then(|_| w.flush()).expect("write to guardian");
    }

    fn register(&mut self, pid: u32) {
        self.send(format!("+{pid}\n").as_bytes());
    }

    /// Closing stdin is what the app dying looks like to the guardian.
    fn close(&mut self) {
        self.stdin = None;
    }

    fn wait_exit(&mut self, secs: u64) -> Option<ExitStatus> {
        wait_status(&mut self.child, secs)
    }

    fn pid(&self) -> i32 {
        self.child.id() as i32
    }
}

impl Drop for Guardian {
    fn drop(&mut self) {
        self.stdin = None;
        unsafe { libc::kill(self.child.id() as i32, libc::SIGKILL) };
        let _ = self.child.wait();
    }
}

/// A sleeping process-group leader that is killed (whole group) when the test ends.
struct Sleeper {
    child: Child,
}

impl Sleeper {
    fn spawn(cmd: &str) -> Self {
        let child = Command::new("/bin/sh")
            .args(["-c", cmd])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("spawn sleeper");
        Sleeper { child }
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn wait_exit(&mut self, secs: u64) -> Option<ExitStatus> {
        wait_status(&mut self.child, secs)
    }

    fn alive(&mut self) -> bool {
        self.child.try_wait().expect("try_wait").is_none()
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        unsafe { libc::kill(-(self.child.id() as i32), libc::SIGKILL) };
        let _ = self.child.wait();
    }
}

fn wait_status(child: &mut Child, secs: u64) -> Option<ExitStatus> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if let Some(s) = child.try_wait().expect("try_wait") {
            return Some(s);
        }
        thread::sleep(Duration::from_millis(25));
    }
    None
}

fn group_alive(pgid: u32) -> bool {
    unsafe { libc::kill(-(pgid as i32), 0) == 0 }
}

fn wait_group_gone(pgid: u32, secs: u64) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if !group_alive(pgid) {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    false
}

#[test]
fn kills_registered_group_when_stdin_closes_and_spares_others() {
    let mut g = Guardian::spawn();
    // The shell leaves a grandchild behind in the same group: the whole group must go.
    let mut victim = Sleeper::spawn("sleep 4711 & wait");
    let mut bystander = Sleeper::spawn("sleep 4712");
    thread::sleep(Duration::from_millis(300));
    assert!(group_alive(victim.pid()));

    g.register(victim.pid());
    thread::sleep(Duration::from_millis(200));
    assert!(victim.alive(), "guardian must not touch the group while stdin is open");
    assert!(g.child.try_wait().unwrap().is_none(), "guardian must keep running while stdin is open");

    g.close();
    let status = victim.wait_exit(6).expect("registered leader should die after stdin closes");
    assert_eq!(status.signal(), Some(libc::SIGTERM), "a cooperative group gets SIGTERM, not SIGKILL");
    assert!(wait_group_gone(victim.pid(), 3), "the shell's sleep child must die with its group");

    let exit = g.wait_exit(6).expect("guardian exits once it has cleaned up");
    assert!(exit.success());
    assert!(bystander.alive(), "an unregistered group must be left alone");
}

#[test]
fn escalates_to_sigkill_for_a_group_that_ignores_sigterm() {
    let mut g = Guardian::spawn();
    let mut stubborn = Sleeper::spawn("trap '' TERM; sleep 4713 & wait; sleep 4713");
    thread::sleep(Duration::from_millis(300));
    g.register(stubborn.pid());
    thread::sleep(Duration::from_millis(100));

    let closed = Instant::now();
    g.close();
    let status = stubborn.wait_exit(8).expect("stubborn group must still die");
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    assert!(
        closed.elapsed() >= Duration::from_millis(1200),
        "SIGKILL should only follow the SIGTERM grace period, took {:?}",
        closed.elapsed()
    );
    assert!(wait_group_gone(stubborn.pid(), 3));
    assert!(g.wait_exit(6).expect("guardian exits").success());
}

#[test]
fn kills_every_registered_group() {
    let mut g = Guardian::spawn();
    let mut a = Sleeper::spawn("sleep 4714");
    let mut b = Sleeper::spawn("sleep 4715");
    g.register(a.pid());
    g.register(b.pid());
    g.close();
    assert!(a.wait_exit(6).is_some());
    assert!(b.wait_exit(6).is_some());
    assert!(g.wait_exit(6).expect("guardian exits").success());
}

#[test]
fn ignores_garbage_lines_and_already_finished_groups() {
    let mut g = Guardian::spawn();

    // A group that has fully exited (and been reaped) before it is registered.
    let mut finished = Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .process_group(0)
        .spawn()
        .unwrap();
    let finished_pid = finished.id();
    finished.wait().unwrap();

    let mut victim = Sleeper::spawn("sleep 4716");
    let mut bystander = Sleeper::spawn("sleep 4717");

    g.send(b"\n");
    g.send(b"hello world\n");
    g.send(b"+\n");
    g.send(b"+   \n");
    g.send(b"+abc\n");
    g.send(b"+-5\n");
    g.send(b"+12x\n");
    g.send(b"+99999999999999999999999\n");
    g.send(b"++77\n");
    // No leading '+': a bare pid is not a registration, so the live bystander must survive.
    g.send(format!("{}\n", bystander.pid()).as_bytes());
    g.send(format!("-{}\n", bystander.pid()).as_bytes());
    g.send(format!("x+{}\n", bystander.pid()).as_bytes());
    // Windows line endings are tolerated by the trim.
    g.send(format!("+{finished_pid}\r\n").as_bytes());
    // Garbage must not have wedged the reader: a real registration afterwards still works.
    g.register(victim.pid());
    g.close();

    assert!(victim.wait_exit(6).is_some(), "valid registration after garbage must still be honoured");
    assert!(g.wait_exit(6).expect("guardian exits").success());
    assert!(bystander.alive(), "lines without a leading '+' must not register anything");
}

#[test]
fn guardian_ignores_terminal_signals_and_prunes_finished_groups() {
    let mut g = Guardian::spawn();

    let mut short = Sleeper::spawn("exit 0");
    let short_pid = short.pid();
    let mut long = Sleeper::spawn("sleep 4718");
    g.register(short_pid);
    g.register(long.pid());
    // Reap the short-lived leader so its group really is gone when the guardian next prunes.
    short.wait_exit(3).expect("short-lived group exits");

    // Give the freshly exec'd guardian time to install its SIG_IGN handlers.
    thread::sleep(Duration::from_millis(1500));
    // Ctrl-C / hangup / terminate aimed at the guardian must not stop it from guarding.
    for sig in [libc::SIGINT, libc::SIGHUP, libc::SIGTERM] {
        unsafe { libc::kill(g.pid(), sig) };
    }
    // Longer than the 2 s housekeeping tick, so the prune path runs at least once.
    thread::sleep(Duration::from_millis(2600));
    assert!(g.child.try_wait().unwrap().is_none(), "guardian must survive SIGINT/SIGHUP/SIGTERM");
    assert!(long.alive(), "a live registered group survives pruning");

    g.close();
    assert!(long.wait_exit(6).is_some(), "the live group is still killed at EOF after a prune");
    assert!(g.wait_exit(6).expect("guardian exits").success());
}

#[test]
fn exits_cleanly_when_nothing_was_registered() {
    let mut g = Guardian::spawn();
    g.close();
    let status = g.wait_exit(6).expect("guardian exits on EOF");
    assert!(status.success());
}

#[test]
fn a_steady_stream_of_registrations_does_not_break_pruning_or_cleanup() {
    let mut g = Guardian::spawn();

    // A registered group that has fully exited: the guardian must forget it, not signal a
    // recycled id. (Recycling cannot be provoked deterministically; this drives the timed prune
    // path with no idle gap and checks nothing unrelated is signalled.)
    let mut finished = Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .process_group(0)
        .spawn()
        .unwrap();
    let finished_pid = finished.id();
    finished.wait().unwrap();

    let mut victim = Sleeper::spawn("sleep 4721");
    let mut bystander = Sleeper::spawn("sleep 4722");
    thread::sleep(Duration::from_millis(300));
    g.register(finished_pid);

    // Registrations arrive every 400 ms, so the 2 s receive timeout never fires: pruning has to
    // run off its own timer. Keep going past two timer periods.
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(4600) {
        g.register(victim.pid());
        thread::sleep(Duration::from_millis(400));
        assert!(victim.alive(), "guardian must not touch a group while stdin is open");
        assert!(bystander.alive());
        assert!(g.child.try_wait().unwrap().is_none(), "guardian must stay up while stdin is open");
    }

    g.close();
    assert!(victim.wait_exit(6).is_some(), "registered live group is killed at EOF");
    assert!(g.wait_exit(6).expect("guardian exits after cleanup").success());
    assert!(bystander.alive(), "an unrelated group must never be signalled");
}

/// `+0` would signal the guardian's own group and `+1` would signal every process the user owns,
/// so the guardian filters them out. Sending `+1` is only safe while that filter exists, so this
/// refuses to run the dangerous part if the filter has been removed from the source.
#[test]
fn reserved_group_ids_are_ignored_and_real_groups_still_die() {
    assert!(
        include_str!("../src/guard.rs").contains("filter(|&g| g > 1 && g <= i32::MAX as u32)"),
        "the guardian's group-id filter changed; refusing to send `+1`, which would signal every process"
    );

    let mut g = Guardian::spawn();
    let mut victim = Sleeper::spawn("sleep 4723");
    let mut bystander = Sleeper::spawn("sleep 4724");
    thread::sleep(Duration::from_millis(200));

    g.send(b"+0\n");
    g.send(b"+1\n");
    g.send(b"+0\r\n");
    g.send(b"+ 1 \n");
    g.send(b"+01\n");
    g.send(b"+00\n");
    g.register(victim.pid());
    thread::sleep(Duration::from_millis(400));
    assert!(g.child.try_wait().unwrap().is_none(), "guardian must survive reserved ids");
    assert!(victim.alive() && bystander.alive(), "nothing may be signalled while stdin is open");

    g.close();
    let status = victim.wait_exit(6).expect("the real registration after `+0`/`+1` is still honoured");
    assert_eq!(status.signal(), Some(libc::SIGTERM));
    let exit = g.wait_exit(6).expect("guardian exits");
    assert!(exit.success());
    assert!(bystander.alive(), "`+0`/`+1` must not have signalled anything else");
}
