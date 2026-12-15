//! End-to-end tests of the real `panidock` binary used as an agent CLI.
//!
//! The GUI cannot run headless, so a tiny in-test TCP server plays the app: it speaks the same
//! line-delimited JSON protocol and the test writes the connection file the CLI looks for.
//! Every spawned process gets a private HOME / CLAUDE_CONFIG_DIR / XDG_CONFIG_HOME, so nothing in
//! the developer's real home, Claude config or app config is read or written.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const BIN: &str = env!("CARGO_BIN_EXE_panidock");
static COUNTER: AtomicU32 = AtomicU32::new(0);
/// Serializes tests that bind a loopback listener against the one that needs a port nobody
/// listens on, so a freshly freed port cannot be re-bound by a parallel test.
static PORT_LOCK: Mutex<()> = Mutex::new(());

/// A private sandbox standing in for the user's home.
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("panidock-it-{}-{n}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home")).unwrap();
        Sandbox { root }
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn xdg(&self) -> PathBuf {
        self.root.join("xdg")
    }

    fn claude(&self) -> PathBuf {
        self.root.join("claude")
    }

    /// Where the CLI looks for the connection file (mirrors `dirs::config_dir()`).
    fn control_file(&self) -> PathBuf {
        let base = if cfg!(target_os = "macos") {
            self.home().join("Library").join("Application Support")
        } else {
            self.xdg()
        };
        base.join("panidock").join("control.json")
    }

    fn write_control(&self, port: u16, token: &str, pid: u32) {
        let path = self.control_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, json!({"port": port, "token": token, "pid": pid}).to_string()).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut cmd = Command::new(BIN);
        cmd.args(args)
            .env_clear()
            .env("HOME", self.home())
            .env("XDG_CONFIG_HOME", self.xdg())
            .env("CLAUDE_CONFIG_DIR", self.claude())
            .env("SHELL", "/bin/sh")
            .stdin(std::process::Stdio::null());
        // Keep coverage instrumentation working when run under `cargo llvm-cov`.
        for (k, v) in std::env::vars() {
            if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
                cmd.env(k, v);
            }
        }
        cmd.output().expect("run panidock")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn code(o: &Output) -> i32 {
    o.status.code().expect("exited by signal")
}

/// A fake app that answers exactly one connection with `reply` and reports the request it saw.
fn fake_app(reply: Option<String>) -> (u16, mpsc::Receiver<Value>) {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&s).read_line(&mut line).unwrap();
        tx.send(serde_json::from_str(&line).unwrap_or(Value::Null)).ok();
        if let Some(r) = reply {
            (&s).write_all(r.as_bytes()).ok();
            (&s).write_all(b"\n").ok();
        }
    });
    (port, rx)
}

fn ok(data: Value) -> Option<String> {
    Some(json!({"ok": true, "data": data}).to_string())
}

/// Run the CLI against a fake app answering `reply`.
fn against(sb: &Sandbox, args: &[&str], reply: Option<String>) -> (Output, Value) {
    let _port = PORT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (port, rx) = fake_app(reply);
    sb.write_control(port, "it-token", std::process::id());
    let o = sb.run(args);
    let seen = rx.recv_timeout(Duration::from_secs(5)).unwrap_or(Value::Null);
    (o, seen)
}

fn dead_pid() -> u32 {
    let mut c = Command::new("true").spawn().unwrap();
    let pid = c.id();
    c.wait().unwrap();
    pid
}

// ───────────── help and parsing (no app involved) ─────────────

#[test]
fn help_prints_usage_and_exits_0() {
    let sb = Sandbox::new("help");
    for flag in ["help", "-h", "--help"] {
        let o = sb.run(&[flag]);
        assert_eq!(code(&o), 0, "{flag}");
        let s = out(&o);
        assert!(s.starts_with("panidock: control the running Panidock app"));
        assert!(s.contains("USAGE") && s.contains("EXIT CODES  0 ok, 1 error, 2 app not running"));
        assert_eq!(err(&o), "");
    }
}

#[test]
fn unknown_command_exits_1_with_usage_on_stderr() {
    let sb = Sandbox::new("unk");
    let o = sb.run(&["frobnicate"]);
    assert_eq!(code(&o), 1);
    assert_eq!(out(&o), "");
    let e = err(&o);
    assert!(e.starts_with("panidock: unknown command \"frobnicate\""), "{e}");
    assert!(e.contains("USAGE"));
}

#[test]
fn bad_flags_exit_1_without_contacting_the_app() {
    let sb = Sandbox::new("flags");
    // No control file exists: if parsing did not fail first this would exit 2.
    let cases: &[(&[&str], &str)] = &[
        (&["status", "--bogus"], "unknown option --bogus"),
        (&["logs", "web", "-n"], "--lines needs a value"),
        (&["logs", "web", "-n", "many"], "--lines needs a number"),
        (&["start", "-g"], "--group needs a value"),
    ];
    for (args, msg) in cases {
        let o = sb.run(args);
        assert_eq!(code(&o), 1, "{args:?}");
        assert_eq!(err(&o), format!("panidock: {msg}\n"), "{args:?}");
    }
}

// ───────────── app not running ─────────────

#[test]
fn no_connection_file_means_exit_2() {
    let sb = Sandbox::new("nofile");
    for args in [&["status"][..], &["start", "x"], &["logs", "x"]] {
        let o = sb.run(args);
        assert_eq!(code(&o), 2, "{args:?}");
        assert_eq!(err(&o), "panidock: Panidock isn't running; open the app first\n");
        assert_eq!(out(&o), "");
    }
}

#[test]
fn stale_connection_file_with_dead_pid_means_exit_2() {
    let sb = Sandbox::new("stale");
    // Even with a live listener on the port, a dead owner pid means the file is stale.
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    sb.write_control(l.local_addr().unwrap().port(), "t", dead_pid());
    let o = sb.run(&["status"]);
    assert_eq!(code(&o), 2);
    assert!(err(&o).contains("isn't running"));
}

#[test]
fn live_pid_but_nothing_listening_means_exit_2() {
    let sb = Sandbox::new("refused");
    let _port = PORT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let port = {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        l.local_addr().unwrap().port()
    };
    sb.write_control(port, "t", std::process::id());
    let o = sb.run(&["status"]);
    assert_eq!(code(&o), 2);
    assert!(err(&o).contains("isn't running"));
}

#[test]
fn corrupt_connection_file_means_exit_2() {
    let sb = Sandbox::new("corrupt");
    let path = sb.control_file();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{ not json").unwrap();
    assert_eq!(code(&sb.run(&["status"])), 2);
}

// ───────────── talking to a (fake) running app ─────────────

#[test]
fn status_renders_a_table_and_sends_the_token() {
    let sb = Sandbox::new("table");
    let data = json!([
        {"name":"api","group":"dev","state":"running","pid":4242,"uptime_secs":3725},
        {"name":"tunnel","group":"","state":"failed","error":"spawn failed"},
        {"name":"job","group":"ops","state":"exited","exit_code":1},
    ]);
    let (o, seen) = against(&sb, &["status"], ok(data));
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(
        out(&o),
        "\
NAME    GROUP  STATE    DETAIL
api     dev    running  pid 4242, up 1h2m
tunnel         failed   spawn failed
job     ops    exited   exit code 1
"
    );
    assert_eq!(seen["op"], "status");
    assert_eq!(seen["token"], "it-token");
}

#[test]
fn list_aliases_and_empty_result() {
    let sb = Sandbox::new("alias");
    for alias in ["ls", "list"] {
        let (o, seen) = against(&sb, &[alias], ok(json!([])));
        assert_eq!(code(&o), 0);
        assert_eq!(out(&o), "(no commands)\n");
        assert_eq!(seen["op"], "status");
    }
}

#[test]
fn every_option_is_forwarded() {
    let sb = Sandbox::new("opts");
    let (o, seen) =
        against(&sb, &["logs", "-g", "dev", "--lines", "25", "--all", "--errors", "my", "web", "app"], ok(json!([])));
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(
        seen,
        json!({"token":"it-token","op":"logs","name":"my web app","group":"dev","all":true,"lines":25,"errors_only":true})
    );
    for op in ["start", "stop", "restart"] {
        let (o, seen) = against(
            &sb,
            &[op, "web"],
            ok(json!([{"name":"web","group":"","state":"running","pid":1,"uptime_secs":0}])),
        );
        assert_eq!(code(&o), 0);
        assert_eq!(seen["op"], op);
        assert_eq!(seen["name"], "web");
        assert!(out(&o).contains("pid 1, up 0s"));
    }
}

#[test]
fn json_flag_prints_machine_readable_data() {
    let sb = Sandbox::new("json");
    let data = json!([{"name":"web","state":"running","pid":7}]);
    let (o, _) = against(&sb, &["status", "--json"], ok(data.clone()));
    assert_eq!(code(&o), 0);
    assert_eq!(serde_json::from_str::<Value>(&out(&o)).unwrap(), data);
}

#[test]
fn logs_strip_color_unless_raw() {
    let sb = Sandbox::new("logs");
    let data = json!([
        {"stream":"sys","text":"[started pid 5]"},
        {"stream":"out","text":"\u{1b}[32mready\u{1b}[0m"},
        {"stream":"err","text":"boom"},
    ]);
    let (o, _) = against(&sb, &["logs", "web"], ok(data.clone()));
    assert_eq!(code(&o), 0);
    assert_eq!(out(&o), "sys | [started pid 5]\nout | ready\nerr | boom\n");

    let (o, _) = against(&sb, &["logs", "web", "--raw"], ok(data));
    assert_eq!(out(&o), "sys | [started pid 5]\nout | \u{1b}[32mready\u{1b}[0m\nerr | boom\n");
}

#[test]
fn app_errors_exit_1_with_the_apps_message() {
    let sb = Sandbox::new("apperr");
    let reply = Some(json!({"ok": false, "error": "no command named \"zz\". Available: a, b"}).to_string());
    let (o, _) = against(&sb, &["start", "zz"], reply);
    assert_eq!(code(&o), 1);
    assert_eq!(out(&o), "");
    assert_eq!(err(&o), "panidock: no command named \"zz\". Available: a, b\n");

    let (o, _) = against(&sb, &["status"], Some(json!({"ok": false}).to_string()));
    assert_eq!(code(&o), 1);
    assert_eq!(err(&o), "panidock: request failed\n");
}

#[test]
fn garbage_or_missing_reply_exits_1() {
    let sb = Sandbox::new("garbage");
    let (o, _) = against(&sb, &["status"], Some("this is not json".into()));
    assert_eq!(code(&o), 1);
    assert!(err(&o).starts_with("panidock: bad reply:"), "{}", err(&o));

    // The app accepts the connection and hangs up without answering.
    let (o, _) = against(&sb, &["status"], None);
    assert_eq!(code(&o), 1);
    assert!(err(&o).starts_with("panidock: bad reply:"), "{}", err(&o));
}

// ───────────── setup ─────────────

#[test]
fn setup_installs_and_removes_the_skill_under_claude_config_dir() {
    let sb = Sandbox::new("setup");
    let skill = sb.claude().join("skills").join("panidock").join("SKILL.md");

    let o = sb.run(&["setup"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert!(out(&o).contains("Installed the Claude Code skill"), "{}", out(&o));
    assert!(skill.is_file());
    assert!(std::fs::read_to_string(&skill).unwrap().contains("panidock"));

    let o = sb.run(&["setup"]);
    assert_eq!(code(&o), 0);
    assert!(out(&o).contains("already up to date"));

    let o = sb.run(&["setup", "--remove"]);
    assert_eq!(code(&o), 0);
    assert!(out(&o).contains("Removed the Claude Code skill"));
    assert!(!skill.exists());

    let o = sb.run(&["setup", "--remove"]);
    assert_eq!(code(&o), 0);
    assert!(out(&o).contains("Nothing to remove"));

    // Nothing leaked into the sandboxed home.
    assert!(!sb.home().join(".claude").exists());
}

#[test]
fn setup_leaves_a_hand_written_skill_alone_unless_forced() {
    let sb = Sandbox::new("setupkeep");
    let skill = sb.claude().join("skills").join("panidock").join("SKILL.md");
    std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
    std::fs::write(&skill, "my own notes").unwrap();

    let o = sb.run(&["setup"]);
    assert_eq!(code(&o), 0);
    assert!(out(&o).contains("was not written by panidock"));
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), "my own notes");

    let o = sb.run(&["setup", "--force"]);
    assert_eq!(code(&o), 0);
    assert!(out(&o).contains("Updated the Claude Code skill"));
    assert_ne!(std::fs::read_to_string(&skill).unwrap(), "my own notes");
}

#[test]
fn setup_rejects_unknown_options_with_exit_1() {
    let sb = Sandbox::new("setupbad");
    let o = sb.run(&["setup", "--nope"]);
    assert_eq!(code(&o), 1);
    assert_eq!(err(&o), "panidock: setup: unknown option --nope\n");
    assert!(!sb.claude().exists());
}

// ───────────── setup lifecycle ─────────────

#[test]
fn setup_lifecycle_never_clobbers_a_hand_written_skill() {
    let sb = Sandbox::new("setuplife");
    let dir = sb.claude().join("skills").join("panidock");
    let skill = dir.join("SKILL.md");

    // Install, re-run (idempotent), remove.
    let o = sb.run(&["setup"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert!(out(&o).contains("Installed the Claude Code skill"), "{}", out(&o));
    let installed = std::fs::read_to_string(&skill).unwrap();
    let o = sb.run(&["setup"]);
    assert_eq!(code(&o), 0);
    assert!(out(&o).contains("already up to date"), "{}", out(&o));
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), installed);
    let o = sb.run(&["setup", "--remove"]);
    assert_eq!(code(&o), 0);
    assert!(out(&o).contains("Removed the Claude Code skill"), "{}", out(&o));
    assert!(!skill.exists() && !dir.exists(), "the emptied skill folder goes too");

    // A hand-written SKILL.md (with a neighbour file) survives both setup and setup --remove.
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&skill, "my own notes\n").unwrap();
    std::fs::write(dir.join("extra.md"), "keep me").unwrap();
    let o = sb.run(&["setup"]);
    assert_eq!(code(&o), 0);
    assert!(out(&o).contains("was not written by panidock"), "{}", out(&o));
    let o = sb.run(&["setup", "--remove"]);
    assert_eq!(code(&o), 0);
    assert!(out(&o).contains("Nothing to remove"), "{}", out(&o));
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), "my own notes\n");
    assert_eq!(std::fs::read_to_string(dir.join("extra.md")).unwrap(), "keep me");

    // A SKILL.md that is not even UTF-8 is also somebody else's file.
    std::fs::write(&skill, [0xffu8, 0xfe, b'x']).unwrap();
    assert!(out(&sb.run(&["setup"])).contains("was not written by panidock"));
    assert!(out(&sb.run(&["setup", "--remove"])).contains("Nothing to remove"));
    assert_eq!(std::fs::read(&skill).unwrap(), [0xffu8, 0xfe, b'x']);

    // Nothing leaked into the sandboxed home.
    assert!(!sb.home().join(".claude").exists());
}

// ───────────── login (start at login) ─────────────

/// Where `panidock login on` must put the entry inside the sandbox.
fn login_entry(sb: &Sandbox) -> PathBuf {
    if cfg!(target_os = "macos") {
        sb.home().join("Library").join("LaunchAgents").join("dev.panidock.app.plist")
    } else {
        sb.xdg().join("autostart").join("panidock.desktop")
    }
}

#[test]
fn login_on_status_off_manage_the_autostart_entry_without_a_running_app() {
    let sb = Sandbox::new("login");
    let entry = login_entry(&sb);
    // No control file exists, so touching the app would exit 2.
    assert!(!sb.control_file().exists());

    let o = sb.run(&["login", "status"]);
    assert_eq!((code(&o), out(&o).as_str(), err(&o).as_str()), (0, "off\n", ""));
    assert_eq!(out(&sb.run(&["login"])), "off\n", "status is the default");
    assert!(!entry.exists());

    let o = sb.run(&["login", "on"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    let s = out(&o);
    assert!(s.starts_with("Start at login: on ("), "{s}");
    assert!(s.contains(entry.to_str().unwrap()), "{s}");
    assert!(entry.is_file(), "{} was not created", entry.display());
    let text = std::fs::read_to_string(&entry).unwrap();
    let exe = std::fs::canonicalize(BIN).unwrap();
    assert!(text.contains(BIN) || text.contains(exe.to_str().unwrap()), "entry does not name the binary: {text}");
    if cfg!(target_os = "macos") {
        assert!(text.contains("<key>RunAtLoad</key>"), "{text}");
        assert!(text.contains("dev.panidock.app"));
    } else {
        assert!(text.starts_with("[Desktop Entry]") && text.contains("Exec="), "{text}");
    }
    assert_eq!(out(&sb.run(&["login", "status"])), "on\n");

    // Turning it on again is harmless and keeps one entry.
    let o = sb.run(&["login", "on"]);
    assert_eq!(code(&o), 0);
    assert_eq!(std::fs::read_to_string(&entry).unwrap(), text);

    let o = sb.run(&["login", "off"]);
    assert_eq!((code(&o), out(&o).as_str()), (0, "Start at login: off\n"));
    assert!(!entry.exists());
    assert_eq!(out(&sb.run(&["login", "status"])), "off\n");

    let o = sb.run(&["login", "off"]);
    assert_eq!((code(&o), out(&o).as_str()), (0, "Start at login was already off\n"));

    // Nothing but the one entry was ever written under the sandboxed home / config folders.
    assert!(!sb.claude().exists());
}

#[test]
fn login_rejects_bad_arguments_with_exit_1_and_changes_nothing() {
    let sb = Sandbox::new("loginbad");
    let entry = login_entry(&sb);
    for (args, got) in
        [(&["login", "maybe"][..], "maybe"), (&["login", "on", "now"], "on"), (&["login", "status", "x"], "status")]
    {
        let o = sb.run(args);
        assert_eq!(code(&o), 1, "{args:?}");
        assert_eq!(out(&o), "");
        assert_eq!(err(&o), format!("panidock: login: expected on, off or status, got \"{got}\"\n"), "{args:?}");
    }
    assert!(!entry.exists());
}

#[test]
fn help_lists_login() {
    let sb = Sandbox::new("helplogin");
    let s = out(&sb.run(&["--help"]));
    assert!(s.contains("panidock login   [on|off|status]"), "{s}");
}

// ───────────── terminal safety ─────────────

#[test]
fn hostile_names_and_log_lines_cannot_drive_the_terminal() {
    let sb = Sandbox::new("hostile");
    let data = json!([{
        "name": "web\nFAKE  prod  running\x1b[2J",
        "group": "g\x1b]0;pwn\x07",
        "state": "stopped",
    }]);
    let (o, _) = against(&sb, &["status"], ok(data));
    assert_eq!(code(&o), 0, "{}", err(&o));
    let s = out(&o);
    assert!(!s.contains('\x1b') && !s.contains('\x07'), "{s:?}");
    assert_eq!(s.lines().count(), 2, "{s:?}");
    assert!(s.contains("webFAKE  prod  running"));

    let reply = Some(
        json!({"ok": false, "error": "no command named \"x\". Available: a\x1b]0;pwn\x07b\n\x1b[2Jc"}).to_string(),
    );
    let (o, _) = against(&sb, &["start", "x"], reply);
    assert_eq!(code(&o), 1);
    assert_eq!(err(&o), "panidock: no command named \"x\". Available: abc\n");

    let logs = json!([{"stream": "out", "text": "a\x1b[2J\x1b]0;pwn\x07b\rc"}]);
    let (o, _) = against(&sb, &["logs", "web"], ok(logs.clone()));
    assert_eq!(out(&o), "out | abc\n");
    let (o, _) = against(&sb, &["logs", "web", "--raw"], ok(logs));
    assert_eq!(out(&o), "out | a\x1b[2J\x1b]0;pwn\x07b\rc\n");
}
