//! Control channel and `panidock` CLI.
//!
//! The running app serves a tiny line-delimited JSON protocol on loopback. The CLI is the same
//! binary (`panidock status|start|stop|restart|logs`). There is deliberately no permission model
//! of its own: an agent reaches this only through the CLI, so the Claude Code session's own
//! `Bash(panidock …)` rules decide what it may do. Only commands already saved in the app can
//! be acted on; creating or editing commands stays a human action.

use crate::model::Entry;
use crate::runner::{Proc, Status, Stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// Simultaneous control connections served; real clients are one short request each.
const MAX_CONNECTIONS: usize = 16;
/// A request must arrive completely within this time, however slowly the peer sends it.
const REQUEST_DEADLINE: Duration = Duration::from_secs(5);
const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_LOG_LINES: usize = 2000;
const DEFAULT_LOG_LINES: usize = 100;

/// State shared between the UI thread (writer) and control connections (readers).
#[derive(Default)]
pub struct Shared {
    pub entries: Mutex<Vec<(Entry, Proc)>>,
    /// Human-readable "agent did X" messages for the UI to show.
    pub notices: Mutex<Vec<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Serialize, Deserialize, Default)]
pub struct Request {
    #[serde(default)]
    pub token: String,
    pub op: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub all: bool,
    #[serde(default)]
    pub lines: Option<usize>,
    #[serde(default)]
    pub errors_only: bool,
}

#[derive(Serialize, Deserialize)]
struct Conn {
    port: u16,
    token: String,
    pid: u32,
}

pub fn info_path() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join("panidock-test").join("control.json"));
    }
    Some(dirs::config_dir()?.join("panidock").join("control.json"))
}

// ───────────────────────── server ─────────────────────────

pub fn serve(
    shared: Arc<Shared>,
    info: Option<PathBuf>,
    wake: impl Fn() + Send + Sync + 'static,
) -> std::io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let token = new_token();
    if let Some(path) = &info {
        let conn = Conn { port, token: token.clone(), pid: std::process::id() };
        write_private(path, &serde_json::to_string(&conn).unwrap_or_default())?;
    }
    let wake = Arc::new(wake);
    let active = Arc::new(AtomicUsize::new(0));
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                // e.g. out of file descriptors: back off instead of spinning.
                thread::sleep(Duration::from_millis(50));
                continue;
            };
            // Unauthenticated peers must not be able to pile up threads: past the cap, hang up.
            if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                active.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            // The slot is released by Drop, so a panic in the handler or a failed thread spawn
            // (the closure is dropped) cannot leak it.
            let slot = Slot(active.clone());
            let (shared, token, wake) = (shared.clone(), token.clone(), wake.clone());
            let _ = thread::Builder::new().spawn(move || {
                let _slot = slot;
                let _ = handle_conn(stream, &shared, &token, &*wake);
            });
        }
    });
    Ok(())
}

/// One of the `MAX_CONNECTIONS` slots; frees itself when dropped.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Remove the connection file if it is ours, so clients never dial a recycled port.
pub fn cleanup() {
    let Some(path) = info_path() else { return };
    let ours = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<Conn>(&s).ok())
        .is_some_and(|c| c.pid == std::process::id());
    if ours {
        let _ = std::fs::remove_file(path);
    }
}

/// Read one request line, giving up when `deadline` passes even if the peer keeps trickling
/// bytes (a per-read timeout alone would let it hold the thread for minutes).
fn read_request(stream: &TcpStream, deadline: Instant) -> std::io::Result<String> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(left))?;
        let n = (&*stream).read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.contains(&b'\n') || buf.len() >= MAX_REQUEST_BYTES {
            break;
        }
    }
    buf.truncate(MAX_REQUEST_BYTES);
    if let Some(end) = buf.iter().position(|&b| b == b'\n') {
        buf.truncate(end + 1);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn handle_conn(stream: TcpStream, shared: &Shared, token: &str, wake: &dyn Fn()) -> std::io::Result<()> {
    let line = read_request(&stream, Instant::now() + REQUEST_DEADLINE)?;
    let (reply, notice) = handle_line(shared, token, &line);
    if let Some(n) = notice {
        lock(&shared.notices).push(n);
        wake();
    }
    // A client that stops reading must not hold the slot (and its thread) forever.
    stream.set_write_timeout(Some(REQUEST_DEADLINE))?;
    let mut out = &stream;
    out.write_all(reply.as_bytes())?;
    out.write_all(b"\n")
}

/// Pure request handler, separated from the socket so it can be tested directly.
fn handle_line(shared: &Shared, token: &str, line: &str) -> (String, Option<String>) {
    let fail = |msg: &str| (json!({ "ok": false, "error": msg }).to_string(), None);
    let Ok(req) = serde_json::from_str::<Request>(line) else { return fail("malformed request") };
    if !same_token(&req.token, token) {
        return fail("bad token");
    }
    match dispatch(shared, &req) {
        Ok((data, notice)) => (json!({ "ok": true, "data": data }).to_string(), notice),
        Err(e) => fail(&e),
    }
}

fn dispatch(shared: &Shared, req: &Request) -> Result<(Value, Option<String>), String> {
    match req.op.as_str() {
        "status" => {
            let targets = if req.all || (req.name.is_none() && req.group.is_none()) {
                lock(&shared.entries).clone()
            } else {
                resolve(shared, req)?
            };
            Ok((Value::Array(targets.iter().map(|(e, p)| describe(e, p)).collect()), None))
        }
        op @ ("start" | "stop" | "restart") => {
            let targets = resolve(shared, req)?;
            for (e, p) in &targets {
                match op {
                    "start" => p.start(e),
                    "stop" => p.stop(),
                    _ => p.restart(e),
                }
            }
            let names: Vec<&str> = targets.iter().map(|(e, _)| e.name.as_str()).collect();
            let notice = format!("Agent {op}: {}", names.join(", "));
            Ok((Value::Array(targets.iter().map(|(e, p)| describe(e, p)).collect()), Some(notice)))
        }
        "logs" => {
            let targets = resolve(shared, req)?;
            let [(_, proc)] = targets.as_slice() else {
                return Err("logs needs exactly one command; pass its name".into());
            };
            let n = req.lines.unwrap_or(DEFAULT_LOG_LINES).clamp(1, MAX_LOG_LINES);
            let lines = proc.with_logs(|logs| {
                let mut v: Vec<Value> = logs
                    .iter()
                    .filter(|l| !req.errors_only || l.stream == Stream::Err)
                    .rev()
                    .take(n)
                    .map(|l| json!({ "stream": stream_name(l.stream), "text": l.text }))
                    .collect();
                v.reverse();
                v
            });
            Ok((Value::Array(lines), None))
        }
        other => Err(format!("unknown operation \"{other}\"")),
    }
}

fn stream_name(s: Stream) -> &'static str {
    match s {
        Stream::Out => "out",
        Stream::Err => "err",
        Stream::Sys => "sys",
    }
}

fn resolve(shared: &Shared, req: &Request) -> Result<Vec<(Entry, Proc)>, String> {
    let all = lock(&shared.entries).clone();
    if req.all {
        return Ok(all);
    }
    if let Some(name) = &req.name {
        let hits: Vec<_> = all.iter().filter(|(e, _)| e.name.eq_ignore_ascii_case(name)).cloned().collect();
        return match hits.len() {
            1 => Ok(hits),
            0 => {
                let names: Vec<&str> = all.iter().map(|(e, _)| e.name.as_str()).collect();
                Err(format!("no command named \"{name}\". Available: {}", names.join(", ")))
            }
            _ => Err(format!("\"{name}\" matches {} commands; rename one in the app", hits.len())),
        };
    }
    if let Some(group) = &req.group {
        let hits: Vec<_> = all.iter().filter(|(e, _)| e.group.trim().eq_ignore_ascii_case(group)).cloned().collect();
        if hits.is_empty() {
            return Err(format!("no group named \"{group}\""));
        }
        return Ok(hits);
    }
    Err("say what to act on: a command name, --group <name> or --all".into())
}

fn describe(e: &Entry, p: &Proc) -> Value {
    let (state, pid, uptime, exit_code, error) = match p.status() {
        Status::Stopped => ("stopped", None, None, None, None),
        Status::Running { pid, since } => ("running", Some(pid), Some(since.elapsed().as_secs()), None, None),
        Status::Stopping => ("stopping", None, None, None, None),
        Status::Restarting => ("restarting", None, None, None, None),
        Status::Exited(code) => ("exited", None, None, code, None),
        Status::Failed(msg) => ("failed", None, None, None, Some(msg)),
    };
    json!({
        "name": e.name, "group": e.group, "command": e.command, "state": state,
        "pid": pid, "uptime_secs": uptime, "exit_code": exit_code, "error": error,
    })
}

fn new_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("OS random source unavailable");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn write_private(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    {
        use std::os::unix::fs::PermissionsExt;
        // `mode` only applies when the file is created; tighten one that already existed.
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(content.as_bytes())
}

/// Constant-time comparison so a local process cannot learn the token byte by byte.
fn same_token(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ───────────────────────── client / CLI ─────────────────────────

pub const USAGE: &str = "\
panidock: control the running Panidock app

USAGE
  panidock status [NAME] [-g GROUP] [--json]    show state (all commands by default)
  panidock start   NAME | -g GROUP | --all      start commands
  panidock stop    NAME | -g GROUP | --all      stop commands
  panidock restart NAME | -g GROUP | --all      restart commands
  panidock logs    NAME [-n LINES] [--errors]   recent output (default 100 lines)
  panidock setup   [--force] [--remove]         install or remove the Claude Code skill
  panidock login   [on|off|status]              start the app when you log in
  panidock link    [on|off|status]              put the panidock command in ~/.local/bin

OPTIONS
  -g, --group GROUP   act on every command in a group
      --all           act on every command
  -n, --lines N       log lines to return (max 2000)
      --errors        logs: stderr only
      --json          machine-readable output
      --raw           logs: keep ANSI color codes

Run with no arguments to open the app. Only commands already saved in the app can be
controlled; add or edit them in the app.

EXIT CODES  0 ok, 1 error, 2 app not running";

/// Add terminal colors to the help text and the status table. The text itself does not change, and
/// nothing else (logs, JSON) is touched.
fn colorize(out: &str, op: &str) -> String {
    const BOLD: &str = "\x1b[1m";
    const RESET: &str = "\x1b[0m";
    let mut state_col = None;
    let mut lines = Vec::new();
    for line in out.lines() {
        let painted = if matches!(op, "help" | "-h" | "--help") {
            if matches!(line, "USAGE" | "OPTIONS") {
                format!("{BOLD}{line}{RESET}")
            } else if let Some(rest) = line.strip_prefix("EXIT CODES") {
                format!("{BOLD}EXIT CODES{RESET}{rest}")
            } else {
                line.to_string()
            }
        } else if line.starts_with("NAME") {
            state_col = line.find("STATE");
            format!("{BOLD}{line}{RESET}")
        } else if let Some(col) = state_col.filter(|&c| line.len() > c && line.is_char_boundary(c)) {
            let word_end = line[col..].find(' ').map_or(line.len(), |i| col + i);
            let color = match &line[col..word_end] {
                "running" => "\x1b[32m",
                "stopped" => "\x1b[2m",
                "stopping" | "exited" => "\x1b[33m",
                "failed" => "\x1b[31m",
                _ => "",
            };
            if color.is_empty() {
                line.to_string()
            } else {
                format!("{}{color}{}{RESET}{}", &line[..col], &line[col..word_end], &line[word_end..])
            }
        } else {
            line.to_string()
        };
        lines.push(painted);
    }
    lines.join("\n") + if out.ends_with('\n') { "\n" } else { "" }
}

/// Color only for a person at a terminal: never into a pipe or file (agents read this output), and
/// not when NO_COLOR is set (https://no-color.org).
fn wants_color() -> bool {
    std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
        && std::env::var("TERM").is_ok_and(|t| t != "dumb")
        && unsafe { libc::isatty(1) == 1 }
}

pub fn cli(args: Vec<String>) -> i32 {
    let op = args.first().cloned().unwrap_or_default();
    let plain = args.iter().any(|a| a == "--json");
    match run_cli(args, info_path().as_deref()) {
        Ok(out) => {
            let tint = !plain && matches!(op.as_str(), "help" | "-h" | "--help" | "status" | "ls" | "list");
            if tint && wants_color() {
                print!("{}", colorize(&out, &op));
            } else {
                print!("{out}");
            }
            0
        }
        Err((code, msg)) => {
            eprintln!("panidock: {msg}");
            code
        }
    }
}

/// Parse and run one CLI invocation against the app whose connection file is `info`.
/// Returns the text to print on success; `setup` prints its own messages and returns "".
fn run_cli(args: Vec<String>, info: Option<&Path>) -> Result<String, (i32, String)> {
    let mut it = args.into_iter();
    let op = it.next().unwrap_or_default();
    if matches!(op.as_str(), "help" | "-h" | "--help") {
        return Ok(format!("{USAGE}\n"));
    }
    if op == "setup" {
        return crate::agent::cli_setup(&it.collect::<Vec<_>>()).map(|()| String::new());
    }
    if op == "login" {
        return crate::login::cli(&it.collect::<Vec<_>>());
    }
    if op == "link" {
        return crate::clilink::cli(&it.collect::<Vec<_>>());
    }
    let op = match op.as_str() {
        "ls" | "list" | "status" => "status",
        "start" | "stop" | "restart" | "logs" => op.as_str(),
        other => return Err((1, format!("unknown command \"{other}\"\n\n{USAGE}"))),
    }
    .to_string();

    let mut req = Request { op: op.clone(), ..Default::default() };
    let (mut json_out, mut raw) = (false, false);
    let mut words: Vec<String> = Vec::new();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| it.next().ok_or_else(|| (1, format!("{flag} needs a value")));
        match a.as_str() {
            "-g" | "--group" => req.group = Some(value("--group")?),
            "-n" | "--lines" => {
                req.lines = Some(value("--lines")?.parse().map_err(|_| (1, "--lines needs a number".to_string()))?)
            }
            "--all" => req.all = true,
            "--errors" => req.errors_only = true,
            "--json" => json_out = true,
            "--raw" => raw = true,
            f if f.starts_with('-') => return Err((1, format!("unknown option {f}"))),
            _ => words.push(a),
        }
    }
    if !words.is_empty() {
        req.name = Some(words.join(" "));
    }

    let data = request(info, req)?;
    Ok(if json_out {
        format!("{}\n", serde_json::to_string_pretty(&data).unwrap_or_default())
    } else if op == "logs" {
        print_logs(&data, raw)
    } else {
        print_table(&data)
    })
}

/// One request/response round trip. Err carries (exit code, message).
fn request(info: Option<&Path>, mut req: Request) -> Result<Value, (i32, String)> {
    let not_running = || (2, "Panidock isn't running; open the app first".to_string());
    let conn: Conn = info
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .filter(|c: &Conn| pid_alive(c.pid))
        .ok_or_else(not_running)?;
    req.token = conn.token;

    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, conn.port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|_| not_running())?;
    stream.set_read_timeout(Some(Duration::from_secs(15))).ok();
    let line = serde_json::to_string(&req).map_err(|e| (1, e.to_string()))? + "\n";
    stream.write_all(line.as_bytes()).map_err(|e| (1, e.to_string()))?;

    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).map_err(|e| (1, format!("no reply: {e}")))?;
    let v: Value = serde_json::from_str(&reply).map_err(|e| (1, format!("bad reply: {e}")))?;
    if v["ok"].as_bool() == Some(true) {
        Ok(v["data"].clone())
    } else {
        Err((1, terminal_safe(v["error"].as_str().unwrap_or("request failed"))))
    }
}

fn print_table(data: &Value) -> String {
    let rows = data.as_array().cloned().unwrap_or_default();
    if rows.is_empty() {
        return "(no commands)\n".to_string();
    }
    let cell = |r: &Value, k: &str| terminal_safe(r[k].as_str().unwrap_or(""));
    let detail = |r: &Value| -> String {
        match (r["pid"].as_u64(), r["uptime_secs"].as_u64()) {
            (Some(pid), Some(up)) => format!("pid {pid}, up {}", fmt_secs(up)),
            _ => match (r["exit_code"].as_i64(), r["error"].as_str()) {
                (Some(c), _) => format!("exit code {c}"),
                (_, Some(e)) => terminal_safe(e),
                _ => String::new(),
            },
        }
    };
    let table: Vec<[String; 4]> =
        rows.iter().map(|r| [cell(r, "name"), cell(r, "group"), cell(r, "state"), detail(r)]).collect();
    let head = ["NAME", "GROUP", "STATE", "DETAIL"];
    let w: Vec<usize> =
        (0..3).map(|i| table.iter().map(|r| r[i].chars().count()).chain([head[i].len()]).max().unwrap_or(0)).collect();
    let line = |c: [&str; 4]| {
        format!("{:<w0$}  {:<w1$}  {:<w2$}  {}\n", c[0], c[1], c[2], c[3], w0 = w[0], w1 = w[1], w2 = w[2])
    };
    let mut out = line(head);
    for r in &table {
        out.push_str(&line([&r[0], &r[1], &r[2], &r[3]]));
    }
    out
}

fn fmt_secs(s: u64) -> String {
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m{}s", s / 60, s % 60),
        _ => format!("{}h{}m", s / 3600, (s % 3600) / 60),
    }
}

fn print_logs(data: &Value, raw: bool) -> String {
    let mut out = String::new();
    for l in data.as_array().into_iter().flatten() {
        let text = l["text"].as_str().unwrap_or("");
        let text = if raw { text.to_string() } else { terminal_safe(text) };
        // Only the three real stream names are printed; anything else is shown as plain output.
        let stream = l["stream"].as_str().filter(|s| matches!(*s, "out" | "err" | "sys")).unwrap_or("out");
        out.push_str(&format!("{stream} | {text}\n"));
    }
    out
}

/// Text that is safe to print to a terminal: colour codes, other escape sequences (CSI and OSC)
/// and control characters removed. Names, groups and log lines come from remote hosts and from
/// shared files, so they must not be able to move the cursor or retitle the window.
fn terminal_safe(s: &str) -> String {
    let mut no_osc = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&']') {
            chars.next();
            // OSC runs to BEL or ST (ESC \), or to the end of the text if unterminated.
            while let Some(ch) = chars.next() {
                if ch == '\x07' || (ch == '\x1b' && chars.peek() == Some(&'\\')) {
                    if ch == '\x1b' {
                        chars.next();
                    }
                    break;
                }
            }
        } else {
            no_osc.push(c);
        }
    }
    strip_ansi(&no_osc).chars().filter(|c| (!c.is_control() || *c == '\t') && !is_invisible_format(*c)).collect()
}

/// Characters that print as nothing but change how the text around them reads: bidirectional
/// overrides and isolates (which can make `evil` look like `live`), zero-width characters, BOM.
fn is_invisible_format(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}' | '\u{061C}' | '\u{E0000}'..='\u{E007F}')
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            for ch in chars.by_ref() {
                if ('\x40'..='\x7e').contains(&ch) {
                    break;
                }
            }
        }
    }
    out
}

fn pid_alive(pid: u32) -> bool {
    // 0 and values past i32::MAX would turn into kill(0|-1, 0), which "succeeds".
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    let ok = unsafe { libc::kill(pid as i32, 0) } == 0;
    ok || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// The GUI-subsystem exe has no console; borrow the parent's so CLI output is visible,
/// but only when stdout was not already redirected (for example by an agent's pipe).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{lock as test_lock, temp_dir};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::io::AsRawFd;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Instant;

    // ───────────── helpers ─────────────

    fn full_entry(i: u64, name: &str, group: &str, cmd: &str) -> Entry {
        Entry {
            id: i,
            name: name.to_string(),
            group: group.to_string(),
            command: cmd.to_string(),
            ..Default::default()
        }
    }

    fn shared_with(names: &[(&str, &str, &str)]) -> Shared {
        let s = Shared::default();
        *lock(&s.entries) = names
            .iter()
            .enumerate()
            .map(|(i, (name, group, cmd))| (full_entry(i as u64 + 1, name, group, cmd), Proc::new()))
            .collect();
        s
    }

    fn proc_at(s: &Shared, i: usize) -> Proc {
        lock(&s.entries)[i].1.clone()
    }

    fn req(op: &str, name: Option<&str>) -> Request {
        Request { op: op.into(), name: name.map(Into::into), ..Default::default() }
    }

    fn wait(cond: impl Fn() -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(15) {
            if cond() {
                return true;
            }
            thread::sleep(Duration::from_millis(25));
        }
        false
    }

    fn stop_all(s: &Shared) {
        let procs: Vec<Proc> = lock(&s.entries).iter().map(|(_, p)| p.clone()).collect();
        for p in &procs {
            p.stop();
        }
        for p in &procs {
            assert!(wait(|| !p.is_active()), "process did not stop");
        }
    }

    fn state_of(e: &Entry, p: &Proc) -> Value {
        describe(e, p)
    }

    fn err_texts(p: &Proc) -> Vec<String> {
        p.with_logs(|l| l.iter().filter(|x| x.stream == Stream::Err).map(|x| x.text.clone()).collect())
    }

    fn write_conn(dir: &Path, port: u16, token: &str, pid: u32) -> PathBuf {
        let path = dir.join("control.json");
        let c = Conn { port, token: token.to_string(), pid };
        std::fs::write(&path, serde_json::to_string(&c).unwrap()).unwrap();
        path
    }

    /// A pid that is guaranteed to be dead: a child we started and reaped.
    fn dead_pid() -> u32 {
        let mut c = std::process::Command::new("true").spawn().unwrap();
        let pid = c.id();
        c.wait().unwrap();
        pid
    }

    enum Mode {
        Reply(String),
        /// Read the request, then close normally (client sees EOF).
        Close,
        /// Read the request, then abort the connection (client sees a reset).
        Reset,
    }

    /// One-shot fake app. Returns its port and a channel that yields the request line it got.
    fn fake_server(mode: Mode) -> (u16, mpsc::Receiver<String>) {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&s).read_line(&mut line).unwrap();
            tx.send(line).ok();
            match mode {
                Mode::Reply(r) => {
                    (&s).write_all(r.as_bytes()).ok();
                    (&s).write_all(b"\n").ok();
                }
                Mode::Close => {}
                Mode::Reset => {
                    let lin = libc::linger { l_onoff: 1, l_linger: 0 };
                    unsafe {
                        libc::setsockopt(
                            s.as_raw_fd(),
                            libc::SOL_SOCKET,
                            libc::SO_LINGER,
                            &lin as *const _ as *const libc::c_void,
                            std::mem::size_of::<libc::linger>() as libc::socklen_t,
                        );
                    }
                }
            }
        });
        (port, rx)
    }

    fn ok_reply(data: Value) -> Mode {
        Mode::Reply(json!({ "ok": true, "data": data }).to_string())
    }

    /// Run the CLI against a fake app that answers `data`; returns the CLI result and the request seen.
    #[test]
    fn colors_headings_and_states_without_changing_the_text() {
        let table = "NAME   GROUP  STATE    DETAIL\nweb    g      running  pid 1\ndb     g      stopped  \nx      g      failed   boom\ny      g      exited   code 3\nz      g      stopping \n";
        let out = colorize(table, "status");
        let strip = |t: &str| {
            let mut r = String::new();
            let mut esc = false;
            for c in t.chars() {
                match (esc, c) {
                    (false, '\x1b') => esc = true,
                    (true, 'm') => esc = false,
                    (false, c) => r.push(c),
                    _ => {}
                }
            }
            r
        };
        assert_eq!(strip(&out), table, "only escape codes were added");
        assert!(out.contains("\x1b[32mrunning\x1b[0m") && out.contains("\x1b[31mfailed\x1b[0m"));
        assert!(out.contains("\x1b[2mstopped") && out.contains("\x1b[33mexited") && out.contains("\x1b[1mNAME"));

        let help = colorize(USAGE, "--help");
        assert_eq!(strip(&help), USAGE);
        assert!(help.contains("\x1b[1mUSAGE\x1b[0m") && help.contains("\x1b[1mEXIT CODES\x1b[0m"));
        assert_eq!(colorize("", "status"), "");
        assert_eq!(colorize("no table here\n", "status"), "no table here\n");
    }

    #[test]
    fn the_usage_descriptions_line_up() {
        // The description starts after the last run of spaces on the line.
        let cols: Vec<usize> =
            USAGE.lines().filter(|l| l.starts_with("  panidock ")).map(|l| l.rfind("  ").unwrap() + 2).collect();
        assert!(cols.len() >= 8 && cols.iter().all(|c| *c == cols[0]), "{cols:?}");
    }

    fn cli_with(args: &[&str], data: Value) -> (Result<String, (i32, String)>, Value) {
        let dir = temp_dir("clifake");
        let (port, rx) = fake_server(ok_reply(data));
        let info = write_conn(&dir, port, "tok", std::process::id());
        let res = run_cli(args.iter().map(|s| s.to_string()).collect(), Some(&info));
        let seen =
            rx.recv_timeout(Duration::from_secs(5)).map(|l| serde_json::from_str(&l).unwrap()).unwrap_or(Value::Null);
        (res, seen)
    }

    fn cli_err(args: &[&str]) -> (i32, String) {
        run_cli(args.iter().map(|s| s.to_string()).collect(), None).unwrap_err()
    }

    /// Serve exactly one connection with `handle_conn`; returns port, wake counter, and the join handle.
    fn one_conn(
        shared: Arc<Shared>,
        token: &'static str,
    ) -> (u16, Arc<AtomicUsize>, thread::JoinHandle<std::io::Result<()>>) {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let h = thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            handle_conn(s, &shared, token, &|| {
                w.fetch_add(1, Ordering::SeqCst);
            })
        });
        (port, wakes, h)
    }

    fn client(port: u16) -> TcpStream {
        let s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s
    }

    fn read_reply(s: &mut TcpStream) -> String {
        let mut out = String::new();
        s.read_to_string(&mut out).ok();
        out
    }

    // ───────────── original behaviour tests ─────────────

    #[test]
    fn start_status_logs_stop() {
        let s = shared_with(&[("web", "dev", "echo hi; echo oops >&2; sleep 30")]);
        let (data, notice) = dispatch(&s, &req("start", Some("WEB"))).unwrap();
        assert_eq!(data[0]["state"], "running");
        assert!(notice.unwrap().contains("web"));

        let p = proc_at(&s, 0);
        assert!(wait(|| p.with_logs(|l| l.iter().any(|x| x.text == "oops"))));
        let (logs, _) = dispatch(&s, &Request { errors_only: true, ..req("logs", Some("web")) }).unwrap();
        assert_eq!(logs.as_array().unwrap().len(), 1);
        assert_eq!(logs[0]["stream"], "err");

        let (st, _) = dispatch(&s, &req("status", None)).unwrap();
        assert_eq!(st[0]["state"], "running");
        assert!(st[0]["pid"].is_u64());

        dispatch(&s, &req("stop", Some("web"))).unwrap();
        assert!(wait(|| p.status() == Status::Stopped));
    }

    #[test]
    fn target_resolution_errors() {
        let s = shared_with(&[("a", "g", "true"), ("a", "g", "true"), ("b", "", "true")]);
        assert!(dispatch(&s, &req("start", Some("a"))).unwrap_err().contains("matches 2"));
        assert!(dispatch(&s, &req("start", Some("zzz"))).unwrap_err().contains("Available"));
        assert!(dispatch(&s, &req("start", None)).unwrap_err().contains("say what"));
        assert!(dispatch(&s, &req("logs", None)).is_err());
        assert!(dispatch(&s, &req("bogus", None)).unwrap_err().contains("unknown"));
        let grp = Request { op: "status".into(), group: Some("G".into()), ..Default::default() };
        assert_eq!(dispatch(&s, &grp).unwrap().0.as_array().unwrap().len(), 2);
    }

    #[test]
    fn token_is_enforced() {
        let s = shared_with(&[("a", "", "true")]);
        let good = json!({"token":"t","op":"status"}).to_string();
        assert!(handle_line(&s, "t", &good).0.contains("\"ok\":true"));
        assert!(handle_line(&s, "other", &good).0.contains("bad token"));
        assert!(handle_line(&s, "t", "not json").0.contains("malformed"));
    }

    #[test]
    fn end_to_end_over_the_socket() {
        let s = Arc::new(shared_with(&[("svc", "", "sleep 30")]));
        let dir = temp_dir("e2e");
        let info = dir.join("control.json");
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        serve(s.clone(), Some(info.clone()), move || {
            w.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();

        let data = request(Some(&info), req("start", Some("svc"))).unwrap();
        assert_eq!(data[0]["state"], "running");
        assert_eq!(*lock(&s.notices), vec!["Agent start: svc".to_string()]);
        assert_eq!(wakes.load(Ordering::SeqCst), 1);

        request(Some(&info), req("stop", Some("svc"))).unwrap();
        let p = proc_at(&s, 0);
        assert!(wait(|| p.status() == Status::Stopped));
        assert_eq!(wakes.load(Ordering::SeqCst), 2);

        let bad = request(Some(&info), req("start", Some("nope"))).unwrap_err();
        assert_eq!(bad.0, 1);
        assert!(bad.1.contains("no command named"));
        // A failed request pushes no notice and does not wake the UI.
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
        assert_eq!(lock(&s.notices).len(), 2);
        std::fs::remove_file(&info).unwrap();
        assert_eq!(request(Some(&info), req("status", None)).unwrap_err().0, 2);
    }

    #[test]
    fn strips_ansi_for_agents() {
        assert_eq!(strip_ansi("\x1b[31mred\x1b[0m ok"), "red ok");
    }

    // ───────────── dispatch ─────────────

    #[test]
    fn describe_covers_every_status() {
        // Stopped
        let p = Proc::new();
        let e = full_entry(1, "n", "g", "true");
        let v = state_of(&e, &p);
        assert_eq!(v["state"], "stopped");
        assert_eq!(v["name"], "n");
        assert_eq!(v["group"], "g");
        assert_eq!(v["command"], "true");
        assert!(v["pid"].is_null() && v["uptime_secs"].is_null() && v["exit_code"].is_null() && v["error"].is_null());

        // Running
        let p = Proc::new();
        p.start(&full_entry(1, "r", "", "trap '' TERM; echo ready; sleep 30"));
        // Stop only once SIGTERM is ignored, or the process may die before it is `stopping`.
        assert!(wait(|| p.with_logs(|l| l.iter().any(|x| x.text == "ready"))));
        let v = state_of(&e, &p);
        assert_eq!(v["state"], "running");
        assert!(v["pid"].as_u64().unwrap() > 1);
        assert!(v["uptime_secs"].as_u64().unwrap() < 10);
        assert!(v["exit_code"].is_null() && v["error"].is_null());

        // Stopping (SIGTERM ignored, so it lingers until the force-kill grace period)
        p.stop();
        let v = state_of(&e, &p);
        assert_eq!(v["state"], "stopping");
        assert!(v["pid"].is_null() && v["uptime_secs"].is_null());
        assert!(wait(|| p.status() == Status::Stopped));

        // Exited(Some)
        let p = Proc::new();
        p.start(&full_entry(1, "x", "", "exit 3"));
        assert!(wait(|| p.status() == Status::Exited(Some(3))));
        let v = state_of(&e, &p);
        assert_eq!(v["state"], "exited");
        assert_eq!(v["exit_code"], 3);
        assert!(v["error"].is_null() && v["pid"].is_null());

        // Exited(None): killed by a signal
        let p = Proc::new();
        p.start(&full_entry(1, "x", "", "kill -9 $$"));
        assert!(wait(|| p.status() == Status::Exited(None)));
        let v = state_of(&e, &p);
        assert_eq!(v["state"], "exited");
        assert!(v["exit_code"].is_null());

        // Failed
        let p = Proc::new();
        p.start(&Entry { cwd: "/nonexistent-panidock-dir".into(), ..full_entry(1, "x", "", "true") });
        assert!(wait(|| matches!(p.status(), Status::Failed(_))));
        let v = state_of(&e, &p);
        assert_eq!(v["state"], "failed");
        assert!(!v["error"].as_str().unwrap().is_empty());
        assert!(v["exit_code"].is_null());

        // Restarting
        let p = Proc::new();
        p.start(&Entry { auto_restart: true, ..full_entry(1, "x", "", "exit 0") });
        assert!(wait(|| p.status() == Status::Restarting));
        let v = state_of(&e, &p);
        assert_eq!(v["state"], "restarting");
        assert!(v["pid"].is_null() && v["exit_code"].is_null() && v["error"].is_null());
        p.stop();
        assert!(wait(|| p.status() == Status::Stopped));
    }

    #[test]
    fn stopping_state_is_reported_with_a_stubborn_process() {
        // Ignores SIGTERM, so `stop` leaves it in "stopping" until the grace period elapses.
        let s = shared_with(&[("stubborn", "", "trap '' TERM; sleep 30")]);
        dispatch(&s, &req("start", Some("stubborn"))).unwrap();
        let (data, notice) = dispatch(&s, &req("stop", Some("stubborn"))).unwrap();
        assert_eq!(data[0]["state"], "stopping");
        assert_eq!(notice.unwrap(), "Agent stop: stubborn");
        stop_all(&s);
    }

    #[test]
    fn status_targets() {
        let s = shared_with(&[("Web", "dev", "true"), ("db", " dev ", "true"), ("solo", "", "true")]);
        let names = |v: &Value| {
            v.as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };

        // No target: everything.
        let (all, notice) = dispatch(&s, &req("status", None)).unwrap();
        assert_eq!(names(&all), ["Web", "db", "solo"]);
        assert!(notice.is_none());

        // --all wins over a name that does not exist.
        let r = Request { all: true, ..req("status", Some("nope")) };
        assert_eq!(names(&dispatch(&s, &r).unwrap().0), ["Web", "db", "solo"]);

        // Name, case-insensitive.
        assert_eq!(names(&dispatch(&s, &req("status", Some("wEb"))).unwrap().0), ["Web"]);

        // Group, case-insensitive and trimmed on the entry side.
        let r = Request { group: Some("DEV".into()), ..req("status", None) };
        assert_eq!(names(&dispatch(&s, &r).unwrap().0), ["Web", "db"]);

        // Name takes precedence over group.
        let r = Request { group: Some("dev".into()), ..req("status", Some("solo")) };
        assert_eq!(names(&dispatch(&s, &r).unwrap().0), ["solo"]);

        // Unknown group.
        let r = Request { group: Some("zzz".into()), ..req("status", None) };
        assert_eq!(dispatch(&s, &r).unwrap_err(), "no group named \"zzz\"");

        // Unknown name lists what exists.
        assert_eq!(
            dispatch(&s, &req("status", Some("zzz"))).unwrap_err(),
            "no command named \"zzz\". Available: Web, db, solo"
        );
    }

    #[test]
    fn ambiguous_names_are_rejected_case_insensitively() {
        let s = shared_with(&[("Dup", "", "true"), ("dup", "", "true")]);
        let e = dispatch(&s, &req("start", Some("DUP"))).unwrap_err();
        assert_eq!(e, "\"DUP\" matches 2 commands; rename one in the app");
        // Nothing was started.
        assert_eq!(proc_at(&s, 0).status(), Status::Stopped);
    }

    #[test]
    fn unknown_name_with_no_entries_has_empty_available_list() {
        let s = Shared::default();
        assert_eq!(dispatch(&s, &req("stop", Some("x"))).unwrap_err(), "no command named \"x\". Available: ");
    }

    #[test]
    fn mutating_ops_act_on_all_and_group_and_notify() {
        let s = shared_with(&[("a", "g", "sleep 30"), ("b", "g", "sleep 30"), ("c", "", "sleep 30")]);

        // start --group g
        let r = Request { group: Some("g".into()), ..req("start", None) };
        let (data, notice) = dispatch(&s, &r).unwrap();
        assert_eq!(data.as_array().unwrap().len(), 2);
        assert_eq!(notice.unwrap(), "Agent start: a, b");
        assert!(proc_at(&s, 0).is_active() && proc_at(&s, 1).is_active());
        assert_eq!(proc_at(&s, 2).status(), Status::Stopped);

        // start --all brings up the rest; already running ones are left alone.
        let pid_a = match proc_at(&s, 0).status() {
            Status::Running { pid, .. } => pid,
            other => panic!("unexpected {other:?}"),
        };
        let r = Request { all: true, ..req("start", None) };
        let (data, notice) = dispatch(&s, &r).unwrap();
        assert_eq!(notice.unwrap(), "Agent start: a, b, c");
        assert!(data.as_array().unwrap().iter().all(|d| d["state"] == "running"));
        assert_eq!(data[0]["pid"], pid_a);

        // restart --all: running processes go through "stopping" and come back with new pids.
        let r = Request { all: true, ..req("restart", None) };
        let (data, notice) = dispatch(&s, &r).unwrap();
        assert_eq!(notice.unwrap(), "Agent restart: a, b, c");
        assert!(data.as_array().unwrap().iter().all(|d| d["state"] == "stopping"));
        for i in 0..3 {
            let p = proc_at(&s, i);
            assert!(wait(|| matches!(p.status(), Status::Running { pid, .. } if i != 0 || pid != pid_a)));
        }

        // stop --all
        let r = Request { all: true, ..req("stop", None) };
        let (_, notice) = dispatch(&s, &r).unwrap();
        assert_eq!(notice.unwrap(), "Agent stop: a, b, c");
        for i in 0..3 {
            let p = proc_at(&s, i);
            assert!(wait(|| p.status() == Status::Stopped));
        }
    }

    #[test]
    fn restart_of_a_stopped_command_starts_it() {
        let s = shared_with(&[("a", "", "sleep 30")]);
        let (data, _) = dispatch(&s, &req("restart", Some("a"))).unwrap();
        assert_eq!(data[0]["state"], "running");
        stop_all(&s);
    }

    #[test]
    fn read_only_ops_and_failures_produce_no_notice() {
        let s = shared_with(&[("a", "", "true")]);
        for op in ["status", "logs"] {
            let (_, n) = dispatch(&s, &req(op, Some("a"))).unwrap();
            assert!(n.is_none(), "{op}");
        }
        let (reply, notice) = handle_line(&s, "t", &json!({"token":"t","op":"start","name":"nope"}).to_string());
        assert!(reply.contains("\"ok\":false") && notice.is_none());
        let (_, notice) = handle_line(&s, "t", &json!({"token":"t","op":"restart","name":"a"}).to_string());
        assert_eq!(notice.as_deref(), Some("Agent restart: a"));
        let (_, notice) = handle_line(&s, "t", &json!({"token":"t","op":"stop","name":"a"}).to_string());
        assert_eq!(notice.as_deref(), Some("Agent stop: a"));
        stop_all(&s);
    }

    #[test]
    fn unknown_op_is_reported() {
        let s = shared_with(&[("a", "", "true")]);
        assert_eq!(dispatch(&s, &req("explode", Some("a"))).unwrap_err(), "unknown operation \"explode\"");
        let (reply, notice) = handle_line(&s, "t", &json!({"token":"t","op":"explode"}).to_string());
        let v: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"], "unknown operation \"explode\"");
        assert!(notice.is_none());
    }

    #[test]
    fn logs_needs_exactly_one_target() {
        let s = shared_with(&[("a", "g", "true"), ("b", "g", "true")]);
        let msg = "logs needs exactly one command; pass its name";
        // many via group and via --all
        let r = Request { group: Some("g".into()), ..req("logs", None) };
        assert_eq!(dispatch(&s, &r).unwrap_err(), msg);
        let r = Request { all: true, ..req("logs", None) };
        assert_eq!(dispatch(&s, &r).unwrap_err(), msg);
        // zero targets (--all with nothing configured)
        let empty = Shared::default();
        let r = Request { all: true, ..req("logs", None) };
        assert_eq!(dispatch(&empty, &r).unwrap_err(), msg);
        // no target given at all
        assert!(dispatch(&s, &req("logs", None)).unwrap_err().contains("say what to act on"));
        // exactly one via --all works
        let one = shared_with(&[("only", "", "true")]);
        let r = Request { all: true, ..req("logs", None) };
        assert!(dispatch(&one, &r).unwrap().0.as_array().unwrap().is_empty());
    }

    #[test]
    fn logs_of_a_command_that_never_ran_are_empty() {
        let s = shared_with(&[("a", "", "true")]);
        let (logs, notice) = dispatch(&s, &req("logs", Some("a"))).unwrap();
        assert_eq!(logs, json!([]));
        assert!(notice.is_none());
    }

    #[test]
    fn logs_line_counts_default_and_clamping() {
        let s = shared_with(&[("n", "", "seq 1 250 >&2"), ("big", "", "seq 1 2600 >&2")]);
        dispatch(&s, &req("start", Some("n"))).unwrap();
        dispatch(&s, &req("start", Some("big"))).unwrap();
        let (pn, pb) = (proc_at(&s, 0), proc_at(&s, 1));
        assert!(wait(|| err_texts(&pn).last().map(String::as_str) == Some("250")));
        assert!(wait(|| err_texts(&pb).last().map(String::as_str) == Some("2600")));

        let texts = |name: &str, lines: Option<usize>, errors_only: bool| -> Vec<String> {
            let r = Request { lines, errors_only, ..req("logs", Some(name)) };
            let (v, _) = dispatch(&s, &r).unwrap();
            v.as_array().unwrap().iter().map(|l| l["text"].as_str().unwrap().to_string()).collect()
        };

        // Default is the last 100 stderr lines, oldest first.
        let d = texts("n", None, true);
        assert_eq!(d.len(), DEFAULT_LOG_LINES);
        assert_eq!((d[0].as_str(), d[99].as_str()), ("151", "250"));
        // Explicit count, order preserved.
        assert_eq!(texts("n", Some(3), true), ["248", "249", "250"]);
        // 0 clamps up to 1.
        assert_eq!(texts("n", Some(0), true), ["250"]);
        // More than exists returns what exists.
        assert_eq!(texts("n", Some(1000), true).len(), 250);

        // Above the cap, 5000 is treated as 2000 (and the 2000-line ring buffer bounds it anyway).
        let capped = texts("big", Some(5000), true);
        let exact = texts("big", Some(MAX_LOG_LINES), true);
        assert_eq!(capped, exact);
        assert!(capped.len() <= MAX_LOG_LINES && capped.len() > 1900);
        assert_eq!(capped.last().unwrap(), "2600");
        assert!(wait(|| !pb.is_active()));
        assert!(wait(|| !pn.is_active()));
    }

    #[test]
    fn logs_include_all_streams_without_errors_only() {
        let s = shared_with(&[("m", "", "echo out1; echo err1 >&2; echo out2")]);
        dispatch(&s, &req("start", Some("m"))).unwrap();
        let p = proc_at(&s, 0);
        assert!(wait(|| p.with_logs(|l| l.iter().filter(|x| x.stream != Stream::Sys).count() == 3)));
        assert!(wait(|| !p.is_active()));
        let (v, _) = dispatch(&s, &req("logs", Some("m"))).unwrap();
        let rows = v.as_array().unwrap();
        let of = |stream: &str| {
            rows.iter().filter(|r| r["stream"] == stream).map(|r| r["text"].as_str().unwrap()).collect::<Vec<_>>()
        };
        assert_eq!(of("out"), ["out1", "out2"]);
        assert_eq!(of("err"), ["err1"]);
        assert!(of("sys").iter().any(|t| t.starts_with("[started pid")));
        // errors_only keeps only stderr
        let (v, _) = dispatch(&s, &Request { errors_only: true, ..req("logs", Some("m")) }).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 1);
    }

    #[test]
    fn stream_names() {
        assert_eq!(stream_name(Stream::Out), "out");
        assert_eq!(stream_name(Stream::Err), "err");
        assert_eq!(stream_name(Stream::Sys), "sys");
    }

    // ───────────── handle_line ─────────────

    #[test]
    fn handle_line_reply_shapes() {
        let s = shared_with(&[("a", "", "true")]);
        let parse = |l: &str| serde_json::from_str::<Value>(&handle_line(&s, "t", l).0).unwrap();
        let ok = parse(r#"{"token":"t","op":"status"}"#);
        assert_eq!(ok["ok"], true);
        assert_eq!(ok["data"][0]["name"], "a");
        assert_eq!(parse(r#"{"token":"bad","op":"status"}"#)["error"], "bad token");
        assert_eq!(parse("{").get("error").unwrap(), "malformed request");
        assert_eq!(parse(r#"{"token":"t"}"#)["error"], "malformed request"); // op is required
        assert_eq!(parse(r#"{"op":"status"}"#)["error"], "bad token"); // token defaults to ""
        assert_eq!(parse("")["error"], "malformed request");
        // A bad token never reaches dispatch, so it cannot leak whether a name exists.
        assert_eq!(parse(r#"{"token":"x","op":"start","name":"nope"}"#)["error"], "bad token");
    }

    // ───────────── handle_conn over a real socket ─────────────

    #[test]
    fn handle_conn_serves_a_request_and_wakes_ui_only_for_notices() {
        let s = Arc::new(shared_with(&[("a", "", "sleep 30")]));
        // read-only request: no notice, no wake
        let (port, wakes, h) = one_conn(s.clone(), "t");
        let mut c = client(port);
        c.write_all(b"{\"token\":\"t\",\"op\":\"status\"}\n").unwrap();
        let reply = read_reply(&mut c);
        h.join().unwrap().unwrap();
        assert!(reply.ends_with('\n'));
        assert_eq!(serde_json::from_str::<Value>(&reply).unwrap()["ok"], true);
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert!(lock(&s.notices).is_empty());

        // mutating request: notice pushed, wake called once
        let (port, wakes, h) = one_conn(s.clone(), "t");
        let mut c = client(port);
        c.write_all(b"{\"token\":\"t\",\"op\":\"start\",\"name\":\"a\"}\n").unwrap();
        let reply = read_reply(&mut c);
        h.join().unwrap().unwrap();
        assert!(reply.contains("\"running\""));
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert_eq!(*lock(&s.notices), ["Agent start: a"]);
        stop_all(&s);
    }

    #[test]
    fn handle_conn_rejects_bad_token_without_side_effects() {
        let s = Arc::new(shared_with(&[("a", "", "sleep 30")]));
        let (port, wakes, h) = one_conn(s.clone(), "right");
        let mut c = client(port);
        c.write_all(b"{\"token\":\"wrong\",\"op\":\"start\",\"name\":\"a\"}\n").unwrap();
        let reply = read_reply(&mut c);
        h.join().unwrap().unwrap();
        assert!(reply.contains("bad token"));
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert!(lock(&s.notices).is_empty());
        assert_eq!(proc_at(&s, 0).status(), Status::Stopped);
    }

    #[test]
    fn handle_conn_truncated_request_is_malformed() {
        let s = Arc::new(shared_with(&[]));
        let (port, wakes, h) = one_conn(s, "t");
        let mut c = client(port);
        // Half a JSON object, no newline, then EOF.
        c.write_all(b"{\"token\":\"t\",\"op\":\"sta").unwrap();
        c.shutdown(std::net::Shutdown::Write).unwrap();
        let reply = read_reply(&mut c);
        h.join().unwrap().unwrap();
        assert!(reply.contains("malformed request"), "{reply}");
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn handle_conn_empty_connection_gets_malformed_reply() {
        let s = Arc::new(shared_with(&[]));
        let (port, _, h) = one_conn(s, "t");
        let mut c = client(port);
        c.shutdown(std::net::Shutdown::Write).unwrap();
        assert!(read_reply(&mut c).contains("malformed request"));
        h.join().unwrap().unwrap();
    }

    #[test]
    fn handle_conn_caps_request_size() {
        // A valid request padded past the 64 KiB read cap is cut off mid-JSON, so it is refused
        // instead of being buffered without bound.
        let s = Arc::new(shared_with(&[("a", "", "true")]));
        let (port, wakes, h) = one_conn(s.clone(), "t");
        let mut c = client(port);
        let pad = "x".repeat(70 * 1024);
        let line = format!("{{\"token\":\"t\",\"op\":\"start\",\"name\":\"{pad}\"}}\n");
        c.write_all(line.as_bytes()).unwrap();
        let reply = read_reply(&mut c);
        h.join().unwrap().unwrap();
        // Closing with unread bytes may reset the connection before the reply is read on some
        // platforms; when a reply does arrive it must be the malformed-request refusal.
        if !reply.is_empty() {
            assert!(reply.contains("malformed request"), "{reply}");
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert!(lock(&s.notices).is_empty());
        assert_eq!(proc_at(&s, 0).status(), Status::Stopped);
    }

    #[test]
    fn handle_conn_times_out_on_a_silent_client() {
        // The server waits 5 s for a request line; a client that sends nothing gets an error and
        // no reply. This is the one deliberately slow unit test.
        let s = Arc::new(shared_with(&[]));
        let (port, wakes, h) = one_conn(s, "t");
        let mut c = client(port);
        let t = Instant::now();
        let res = h.join().unwrap();
        assert!(res.is_err());
        assert!(t.elapsed() >= Duration::from_secs(4));
        assert_eq!(read_reply(&mut c), "");
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
    }

    // ───────────── serve / cleanup / files ─────────────

    #[test]
    fn serve_writes_a_private_connection_file() {
        let dir = temp_dir("serve");
        let info = dir.join("nested").join("control.json");
        serve(Arc::new(Shared::default()), Some(info.clone()), || {}).unwrap();
        let mode = std::fs::metadata(&info).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let c: Conn = serde_json::from_str(&std::fs::read_to_string(&info).unwrap()).unwrap();
        assert_eq!(c.pid, std::process::id());
        assert_eq!(c.token.len(), 64);
        assert!(c.token.chars().all(|ch| ch.is_ascii_hexdigit()));
        assert_ne!(c.port, 0);
        // It is really listening on that port, with that token.
        let data = request(Some(&info), req("status", None)).unwrap();
        assert_eq!(data, json!([]));
        // A client without the token is refused.
        let mut s = client(c.port);
        s.write_all(b"{\"token\":\"nope\",\"op\":\"status\"}\n").unwrap();
        assert!(read_reply(&mut s).contains("bad token"));
        // Each serve() mints its own token.
        let info2 = dir.join("control2.json");
        serve(Arc::new(Shared::default()), Some(info2.clone()), || {}).unwrap();
        let c2: Conn = serde_json::from_str(&std::fs::read_to_string(&info2).unwrap()).unwrap();
        assert_ne!(c.token, c2.token);
        assert_ne!(c.port, c2.port);
    }

    #[test]
    fn serve_without_a_file_still_listens() {
        assert!(serve(Arc::new(Shared::default()), None, || {}).is_ok());
    }

    #[test]
    fn serve_fails_when_the_connection_file_cannot_be_written() {
        let dir = temp_dir("servefail");
        let blocker = dir.join("file");
        std::fs::write(&blocker, "x").unwrap();
        // The parent "directory" is a regular file.
        let res = serve(Arc::new(Shared::default()), Some(blocker.join("control.json")), || {});
        assert!(res.is_err());
    }

    #[test]
    fn info_path_is_a_test_location_under_tests() {
        let p = info_path().unwrap();
        assert!(p.starts_with(std::env::temp_dir()));
        assert_eq!(p.file_name().unwrap(), "control.json");
    }

    #[test]
    fn cleanup_removes_the_file_only_when_the_pid_is_ours() {
        let _g = test_lock();
        let path = info_path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        // someone else's file stays
        write_conn(path.parent().unwrap(), 1, "t", std::process::id().wrapping_add(1));
        cleanup();
        assert!(path.exists());

        // garbage stays
        std::fs::write(&path, "not json").unwrap();
        cleanup();
        assert!(path.exists());

        // ours goes
        write_conn(path.parent().unwrap(), 1, "t", std::process::id());
        cleanup();
        assert!(!path.exists());

        // missing file is fine
        cleanup();
        assert!(!path.exists());
    }

    #[test]
    fn write_private_creates_parents_truncates_and_is_0600() {
        let dir = temp_dir("wp");
        let path = dir.join("a").join("b").join("f.json");
        write_private(&path, "a-long-first-content").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        write_private(&path, "short").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "short");
        // Dir parents are created with the default umask, only the file is private.
        assert!(path.parent().unwrap().is_dir());
        // A path whose parent is a file fails cleanly.
        assert!(write_private(&path.join("child"), "x").is_err());
        // No parent component at all (relative bare name is skipped by dir creation) also works.
        assert!(write_private(Path::new("/"), "x").is_err());
    }

    #[test]
    fn pid_alive_rejects_pids_that_would_signal_groups() {
        assert!(!pid_alive(0));
        assert!(!pid_alive(u32::MAX));
        assert!(!pid_alive(i32::MAX as u32 + 1));
    }

    #[test]
    fn write_private_tightens_an_existing_loose_file() {
        let dir = temp_dir("wp-loose");
        let path = dir.join("f.json");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&path, "token").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "token");
    }

    #[test]
    fn same_token_compares_exactly() {
        assert!(same_token("abc123", "abc123"));
        assert!(same_token("", ""));
        assert!(!same_token("abc123", "abc124"));
        assert!(!same_token("abc", "abcd"));
        assert!(!same_token("", "x"));
    }

    #[test]
    fn new_token_is_64_hex_and_unique() {
        let (a, b) = (new_token(), new_token());
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        assert_ne!(a, b);
    }

    #[test]
    fn pid_alive_detects_live_dead_and_foreign_processes() {
        assert!(pid_alive(std::process::id()));
        assert!(!pid_alive(dead_pid()));
        // pid 1 belongs to another user: kill(…, 0) answers EPERM, which still means "alive".
        assert!(pid_alive(1));
    }

    // ───────────── request() ─────────────

    #[test]
    fn request_not_running_cases_exit_2() {
        let dir = temp_dir("notrun");
        let nr = |r: Result<Value, (i32, String)>| {
            let (code, msg) = r.unwrap_err();
            assert_eq!(code, 2);
            assert!(msg.contains("isn't running"), "{msg}");
        };
        // no path at all
        nr(request(None, req("status", None)));
        // missing file
        nr(request(Some(&dir.join("missing.json")), req("status", None)));
        // garbage file
        let bad = dir.join("bad.json");
        std::fs::write(&bad, "nope").unwrap();
        nr(request(Some(&bad), req("status", None)));
        // stale file: owner pid is dead (a live listener on the port must not matter)
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let stale = write_conn(&dir, l.local_addr().unwrap().port(), "t", dead_pid());
        nr(request(Some(&stale), req("status", None)));
        // live pid but nothing listening on the port (connection refused)
        let port = {
            let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            l.local_addr().unwrap().port()
        };
        let refused = write_conn(&dir, port, "t", std::process::id());
        nr(request(Some(&refused), req("status", None)));
    }

    #[test]
    fn request_sends_the_stored_token_and_all_fields() {
        let dir = temp_dir("reqfields");
        let (port, rx) = fake_server(ok_reply(json!([1, 2])));
        let info = write_conn(&dir, port, "secret-token", std::process::id());
        let r = Request {
            token: "ignored-caller-token".into(),
            op: "logs".into(),
            name: Some("web".into()),
            group: Some("g".into()),
            all: true,
            lines: Some(7),
            errors_only: true,
        };
        assert_eq!(request(Some(&info), r).unwrap(), json!([1, 2]));
        let seen: Value = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(5)).unwrap()).unwrap();
        assert_eq!(
            seen,
            json!({"token":"secret-token","op":"logs","name":"web","group":"g","all":true,"lines":7,"errors_only":true})
        );
    }

    #[test]
    fn request_maps_bad_replies_to_errors() {
        let dir = temp_dir("badreply");
        let run = |mode: Mode| {
            let (port, _rx) = fake_server(mode);
            let info = write_conn(&dir, port, "t", std::process::id());
            request(Some(&info), req("status", None))
        };
        // not JSON
        let (code, msg) = run(Mode::Reply("hello".into())).unwrap_err();
        assert_eq!(code, 1);
        assert!(msg.starts_with("bad reply:"), "{msg}");
        // server closed without answering
        let (code, msg) = run(Mode::Close).unwrap_err();
        assert_eq!((code, msg.starts_with("bad reply:")), (1, true));
        // connection reset before any reply
        let (code, msg) = run(Mode::Reset).unwrap_err();
        assert_eq!(code, 1);
        assert!(msg.starts_with("no reply:"), "{msg}");
        // ok:false with an error message
        let e = run(Mode::Reply(json!({"ok":false,"error":"nope"}).to_string())).unwrap_err();
        assert_eq!(e, (1, "nope".to_string()));
        // ok:false without one
        let e = run(Mode::Reply(json!({"ok":false}).to_string())).unwrap_err();
        assert_eq!(e, (1, "request failed".to_string()));
        // ok missing / not a bool counts as failure
        let e = run(Mode::Reply(json!({"ok":"yes","error":"x"}).to_string())).unwrap_err();
        assert_eq!(e, (1, "x".to_string()));
        // ok:true without data yields null rather than failing
        assert_eq!(run(Mode::Reply(json!({"ok":true}).to_string())).unwrap(), Value::Null);
    }

    // ───────────── CLI parsing ─────────────

    #[test]
    fn help_variants_print_usage() {
        for a in ["help", "-h", "--help"] {
            let out = run_cli(vec![a.to_string()], None).unwrap();
            assert_eq!(out, format!("{USAGE}\n"));
        }
        assert!(USAGE.contains("EXIT CODES  0 ok, 1 error, 2 app not running"));
    }

    #[test]
    fn cli_wrapper_exit_codes() {
        assert_eq!(cli(vec!["--help".into()]), 0);
        assert_eq!(cli(vec!["frobnicate".into()]), 1);
        assert_eq!(cli(vec!["start".into(), "--bogus".into()]), 1);
        // `setup` is delegated: its own option parser rejects this.
        assert_eq!(cli(vec!["setup".into(), "--bogus".into()]), 1);
    }

    #[test]
    fn empty_args_are_an_unknown_command() {
        let (code, msg) = cli_err(&[]);
        assert_eq!(code, 1);
        assert!(msg.starts_with("unknown command \"\""));
        assert!(msg.contains("USAGE"));
    }

    #[test]
    fn unknown_command_shows_usage() {
        let (code, msg) = cli_err(&["frobnicate"]);
        assert_eq!(code, 1);
        assert!(msg.starts_with("unknown command \"frobnicate\"\n\n"));
        assert!(msg.ends_with(USAGE));
    }

    #[test]
    fn setup_is_delegated_to_the_agent_module() {
        let (code, msg) = cli_err(&["setup", "--wat"]);
        assert_eq!(code, 1);
        assert_eq!(msg, "setup: unknown option --wat");
    }

    #[test]
    fn flag_errors() {
        assert_eq!(cli_err(&["status", "--bogus"]), (1, "unknown option --bogus".to_string()));
        assert_eq!(cli_err(&["status", "-x"]), (1, "unknown option -x".to_string()));
        assert_eq!(cli_err(&["status", "-g"]), (1, "--group needs a value".to_string()));
        assert_eq!(cli_err(&["status", "--group"]), (1, "--group needs a value".to_string()));
        assert_eq!(cli_err(&["logs", "web", "-n"]), (1, "--lines needs a value".to_string()));
        assert_eq!(cli_err(&["logs", "web", "--lines"]), (1, "--lines needs a value".to_string()));
        assert_eq!(cli_err(&["logs", "web", "-n", "abc"]), (1, "--lines needs a number".to_string()));
        assert_eq!(cli_err(&["logs", "web", "-n", "-5"]), (1, "--lines needs a number".to_string()));
        assert_eq!(cli_err(&["logs", "web", "--lines", "1.5"]), (1, "--lines needs a number".to_string()));
    }

    #[test]
    fn no_app_running_exits_2() {
        for args in [&["status"][..], &["start", "x"], &["logs", "x"], &["ls"]] {
            let (code, msg) = cli_err(args);
            assert_eq!(code, 2);
            assert_eq!(msg, "Panidock isn't running; open the app first");
        }
    }

    #[test]
    fn op_aliases_map_to_status() {
        for a in ["ls", "list", "status"] {
            let (res, seen) = cli_with(&[a], json!([]));
            assert_eq!(res.unwrap(), "(no commands)\n");
            assert_eq!(seen["op"], "status");
        }
        for a in ["start", "stop", "restart", "logs"] {
            let (_, seen) = cli_with(&[a, "x"], json!([]));
            assert_eq!(seen["op"], a);
        }
    }

    #[test]
    fn every_flag_reaches_the_request() {
        let (res, seen) = cli_with(&["logs", "-g", "grp", "-n", "5", "--all", "--errors", "--raw", "web"], json!([]));
        assert_eq!(res.unwrap(), "");
        assert_eq!(
            seen,
            json!({"token":"tok","op":"logs","name":"web","group":"grp","all":true,"lines":5,"errors_only":true})
        );
        // long spellings, flags before and after the name
        let (_, seen) = cli_with(&["logs", "--group", "g2", "--lines", "9", "web"], json!([]));
        assert_eq!(seen["group"], "g2");
        assert_eq!(seen["lines"], 9);
        assert_eq!(seen["all"], false);
        assert_eq!(seen["errors_only"], false);
        // defaults leave optional fields unset
        let (_, seen) = cli_with(&["status"], json!([]));
        assert_eq!(seen["name"], Value::Null);
        assert_eq!(seen["group"], Value::Null);
        assert_eq!(seen["lines"], Value::Null);
    }

    #[test]
    fn multi_word_names_are_joined() {
        let (_, seen) = cli_with(&["start", "my", "web", "server"], json!([]));
        assert_eq!(seen["name"], "my web server");
        // words may be interleaved with flags
        let (_, seen) = cli_with(&["restart", "my", "--all", "app"], json!([]));
        assert_eq!(seen["name"], "my app");
        assert_eq!(seen["all"], true);
    }

    #[test]
    fn json_output_is_pretty_printed_data() {
        let data = json!([{"name":"web","state":"running"}]);
        let (res, _) = cli_with(&["status", "--json"], data.clone());
        let out = res.unwrap();
        assert!(out.ends_with('\n'));
        assert!(out.contains("\n  {")); // pretty
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), data);
        // --json also applies to logs
        let logs = json!([{"stream":"out","text":"\u{1b}[31mhi\u{1b}[0m"}]);
        let (res, _) = cli_with(&["logs", "web", "--json"], logs.clone());
        assert_eq!(serde_json::from_str::<Value>(&res.unwrap()).unwrap(), logs);
    }

    #[test]
    fn logs_output_strips_ansi_unless_raw() {
        let logs = json!([{"stream":"out","text":"\u{1b}[1;31mred\u{1b}[0m"},{"stream":"err","text":"plain"}]);
        let (res, _) = cli_with(&["logs", "web"], logs.clone());
        assert_eq!(res.unwrap(), "out | red\nerr | plain\n");
        let (res, _) = cli_with(&["logs", "web", "--raw"], logs);
        assert_eq!(res.unwrap(), "out | \u{1b}[1;31mred\u{1b}[0m\nerr | plain\n");
    }

    #[test]
    fn server_errors_become_exit_1_with_the_message() {
        let dir = temp_dir("srverr");
        let (port, _rx) =
            fake_server(Mode::Reply(json!({"ok":false,"error":"no command named \"x\". Available: a"}).to_string()));
        let info = write_conn(&dir, port, "t", std::process::id());
        let (code, msg) = run_cli(vec!["start".into(), "x".into()], Some(&info)).unwrap_err();
        assert_eq!(code, 1);
        assert!(msg.contains("Available: a"));
    }

    // ───────────── formatting ─────────────

    #[test]
    fn print_table_empty() {
        assert_eq!(print_table(&json!([])), "(no commands)\n");
        assert_eq!(print_table(&Value::Null), "(no commands)\n");
        assert_eq!(print_table(&json!({"not":"an array"})), "(no commands)\n");
    }

    #[test]
    fn print_table_details_and_alignment() {
        let data = json!([
            {"name":"web","group":"dev","state":"running","pid":123,"uptime_secs":65},
            {"name":"db","group":"","state":"exited","exit_code":2,"error":"ignored when exit code present"},
            {"name":"x","group":"g","state":"failed","error":"boom"},
            {"name":"y","state":"stopped"},
            {"name":"half","group":"","state":"running","pid":9},
        ]);
        let expected = "\
NAME  GROUP  STATE    DETAIL
web   dev    running  pid 123, up 1m5s
db           exited   exit code 2
x     g      failed   boom
y            stopped  
half         running  
";
        assert_eq!(print_table(&data), expected);
    }

    #[test]
    fn print_table_widths_use_character_counts_and_grow_with_content() {
        let data = json!([
            {"name":"ünïcödé-name","group":"grüp","state":"running","pid":1,"uptime_secs":0},
            {"name":"日本","group":"","state":"stopped"},
        ]);
        let out = print_table(&data);
        let lines: Vec<&str> = out.lines().collect();
        // name column = 12 chars, group = max(4, 5) = 5, state = 7
        assert_eq!(lines[0], "NAME          GROUP  STATE    DETAIL");
        assert_eq!(lines[1], "ünïcödé-name  grüp   running  pid 1, up 0s");
        assert_eq!(lines[2], "日本            ".to_string() + "       stopped  ");
    }

    #[test]
    fn fmt_secs_boundaries() {
        assert_eq!(fmt_secs(0), "0s");
        assert_eq!(fmt_secs(59), "59s");
        assert_eq!(fmt_secs(60), "1m0s");
        assert_eq!(fmt_secs(61), "1m1s");
        assert_eq!(fmt_secs(3599), "59m59s");
        assert_eq!(fmt_secs(3600), "1h0m");
        assert_eq!(fmt_secs(3600 + 59 * 60 + 59), "1h59m");
        assert_eq!(fmt_secs(90_000), "25h0m");
    }

    #[test]
    fn print_logs_formats_each_line() {
        assert_eq!(print_logs(&json!([]), false), "");
        assert_eq!(print_logs(&Value::Null, false), "");
        let data = json!([
            {"stream":"sys","text":"[started pid 1]"},
            {"stream":"out","text":"\u{1b}[32mok\u{1b}[0m"},
            {"text":"no stream means out"},
            {"stream":"err"},
        ]);
        assert_eq!(print_logs(&data, false), "sys | [started pid 1]\nout | ok\nout | no stream means out\nerr | \n");
        assert_eq!(
            print_logs(&data, true),
            "sys | [started pid 1]\nout | \u{1b}[32mok\u{1b}[0m\nout | no stream means out\nerr | \n"
        );
    }

    #[test]
    fn strip_ansi_edge_cases() {
        assert_eq!(strip_ansi(""), "");
        assert_eq!(strip_ansi("plain ünï"), "plain ünï");
        // CSI with parameters and intermediate separators
        assert_eq!(strip_ansi("\x1b[1;38;5;196mhot\x1b[0m"), "hot");
        assert_eq!(strip_ansi("a\x1b[2Kb\x1b[10;20Hc"), "abc");
        // lone ESC (not followed by '[') is dropped but the next char is kept
        assert_eq!(strip_ansi("a\x1bb"), "ab");
        assert_eq!(strip_ansi("trailing\x1b"), "trailing");
        // truncated CSI swallows the rest of the line (no final byte to end it)
        assert_eq!(strip_ansi("keep\x1b[31;1"), "keep");
        assert_eq!(strip_ansi("keep\x1b["), "keep");
        // two escapes back to back
        assert_eq!(strip_ansi("\x1b[0m\x1b[1mx"), "x");
    }
}

/// Regression tests for the review hardening: connection cap, overall request deadline,
/// terminal-safe output, and the `login` subcommand.
#[cfg(test)]
mod review_tests {
    use super::*;
    use crate::testutil::{lock as test_lock, temp_dir};
    use std::sync::atomic::AtomicBool;

    // ───────────── helpers ─────────────

    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        (c, s)
    }

    fn soon(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn req(op: &str, name: Option<&str>) -> Request {
        Request { op: op.into(), name: name.map(Into::into), ..Default::default() }
    }

    fn shared_named(entries: &[(&str, &str)]) -> Shared {
        let s = Shared::default();
        *lock(&s.entries) = entries
            .iter()
            .enumerate()
            .map(|(i, (name, group))| {
                let e = Entry {
                    id: i as u64 + 1,
                    name: name.to_string(),
                    group: group.to_string(),
                    command: "true".into(),
                    ..Default::default()
                };
                (e, Proc::new())
            })
            .collect();
        s
    }

    /// Start a real `serve` on a fresh port. Returns (port, token, connection file).
    fn serve_for_test(shared: Arc<Shared>) -> (u16, String, PathBuf) {
        let info = temp_dir("rv-serve").join("control.json");
        serve(shared, Some(info.clone()), || {}).unwrap();
        let c: Conn = serde_json::from_str(&std::fs::read_to_string(&info).unwrap()).unwrap();
        (c.port, c.token, info)
    }

    fn connect(port: u16) -> TcpStream {
        let s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s
    }

    /// A read that ends the connection: EOF or a reset, but not a timeout and not data.
    fn assert_hung_up(s: &mut TcpStream) {
        let t = Instant::now();
        let mut buf = [0u8; 256];
        let r = s.read(&mut buf);
        let closed = matches!(&r, Ok(0)) || matches!(&r, Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset);
        assert!(closed, "expected the server to hang up, got {r:?}");
        assert!(t.elapsed() < Duration::from_secs(2), "hang-up was not immediate");
    }

    /// Retry until the server answers (earlier connections release their slot asynchronously).
    fn eventually_ok(info: &Path) -> Value {
        let t = Instant::now();
        loop {
            match request(Some(info), req("status", None)) {
                Ok(v) => return v,
                Err(e) if t.elapsed() > Duration::from_secs(10) => panic!("server never recovered: {e:?}"),
                Err(_) => thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    /// Serve exactly one connection with the real `handle_conn`.
    fn conn_thread(shared: Arc<Shared>) -> (u16, thread::JoinHandle<std::io::Result<()>>) {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let h = thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            handle_conn(s, &shared, "t", &|| {})
        });
        (port, h)
    }

    // ───────────── 1. connection cap ─────────────

    #[test]
    fn connections_beyond_the_cap_are_dropped_and_slots_come_back() {
        let (port, token, info) = serve_for_test(Arc::new(Shared::default()));

        // Fill every slot with peers that send nothing.
        let idle: Vec<TcpStream> = (0..MAX_CONNECTIONS).map(|_| connect(port)).collect();

        // The next peer is hung up on immediately instead of waiting for REQUEST_DEADLINE.
        let mut extra = connect(port);
        assert_hung_up(&mut extra);

        // Even a valid, authenticated request is not served while the server is full.
        let mut authed = connect(port);
        let line = json!({"token": token, "op": "status"}).to_string() + "\n";
        authed.write_all(line.as_bytes()).unwrap();
        assert_hung_up(&mut authed);

        // Releasing the idle peers frees their slots (the counter is decremented).
        drop(idle);
        drop(extra);
        drop(authed);
        assert_eq!(eventually_ok(&info), json!([]));

        // All sixteen came back: fifteen new idle peers plus one real request still fit.
        let idle: Vec<TcpStream> = (0..MAX_CONNECTIONS - 1).map(|_| connect(port)).collect();
        assert_eq!(eventually_ok(&info), json!([]));
        drop(idle);
    }

    #[test]
    fn the_last_slot_under_the_cap_is_still_served() {
        let (port, _token, info) = serve_for_test(Arc::new(Shared::default()));
        let idle: Vec<TcpStream> = (0..MAX_CONNECTIONS - 1).map(|_| connect(port)).collect();
        // This is connection number MAX_CONNECTIONS: served on the first try, no retry.
        assert_eq!(request(Some(&info), req("status", None)).unwrap(), json!([]));
        drop(idle);
    }

    // ───────────── 2. read_request ─────────────

    #[test]
    fn read_request_returns_a_line_whose_newline_arrives_in_a_later_chunk() {
        let (mut c, s) = pair();
        let w = thread::spawn(move || {
            c.write_all(b"{\"token\":\"t\",").unwrap();
            thread::sleep(Duration::from_millis(150));
            c.write_all(b"\"op\":\"status\"}\n").unwrap();
            c
        });
        let got = read_request(&s, soon(5000)).unwrap();
        assert_eq!(got, "{\"token\":\"t\",\"op\":\"status\"}\n");
        assert!(handle_line(&Shared::default(), "t", &got).0.contains("\"ok\":true"));
        drop(w.join().unwrap());
    }

    #[test]
    fn read_request_ignores_everything_after_the_first_newline() {
        let (mut c, s) = pair();
        c.write_all(b"{\"a\":1}\nTRAILING {\"op\":\"stop\"}\nmore").unwrap();
        assert_eq!(read_request(&s, soon(5000)).unwrap(), "{\"a\":1}\n");
        drop(c);
    }

    #[test]
    fn read_request_at_eof_without_a_newline_returns_what_was_sent() {
        let (mut c, s) = pair();
        c.write_all(b"abc").unwrap();
        c.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(read_request(&s, soon(5000)).unwrap(), "abc");

        // And an empty connection yields an empty request.
        let (c, s) = pair();
        c.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(read_request(&s, soon(5000)).unwrap(), "");
    }

    #[test]
    fn a_complete_request_without_a_trailing_newline_is_still_handled() {
        let shared = Arc::new(Shared::default());
        let (port, h) = conn_thread(shared);
        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        c.write_all(b"{\"token\":\"t\",\"op\":\"status\"}").unwrap();
        c.shutdown(std::net::Shutdown::Write).unwrap();
        let mut reply = String::new();
        c.read_to_string(&mut reply).unwrap();
        h.join().unwrap().unwrap();
        assert!(reply.contains("\"ok\":true"), "{reply}");
    }

    #[test]
    fn a_request_over_64_kib_without_a_newline_is_truncated_and_refused() {
        let (mut c, s) = pair();
        let w = thread::spawn(move || {
            // The server stops reading at the cap, so a late write may fail; that is fine.
            let _ = c.write_all(&vec![b'x'; 100 * 1024]);
            thread::sleep(Duration::from_millis(200));
        });
        let got = read_request(&s, soon(5000)).unwrap();
        assert_eq!(got.len(), MAX_REQUEST_BYTES);
        assert!(got.bytes().all(|b| b == b'x'));
        assert!(handle_line(&Shared::default(), "t", &got).0.contains("malformed request"));
        drop(s);
        w.join().unwrap();
    }

    #[test]
    fn a_newline_inside_the_first_64_kib_wins_over_the_size_cap() {
        let (mut c, s) = pair();
        let mut data = b"{\"op\":\"status\"}\n".to_vec();
        data.extend(vec![b'y'; 100 * 1024]);
        let w = thread::spawn(move || {
            let _ = c.write_all(&data);
            thread::sleep(Duration::from_millis(200));
        });
        assert_eq!(read_request(&s, soon(5000)).unwrap(), "{\"op\":\"status\"}\n");
        drop(s);
        w.join().unwrap();
    }

    #[test]
    fn invalid_utf8_is_decoded_lossily_without_panicking() {
        let (mut c, s) = pair();
        c.write_all(&[b'{', 0xff, 0xfe, b'}', b'\n']).unwrap();
        let got = read_request(&s, soon(5000)).unwrap();
        assert_eq!(got, "{\u{fffd}\u{fffd}}\n");
        assert!(handle_line(&Shared::default(), "t", &got).0.contains("malformed request"));
        drop(c);

        // Bad bytes inside an otherwise valid request: handled, the name just contains U+FFFD.
        let mut line = b"{\"token\":\"t\",\"op\":\"status\",\"name\":\"a".to_vec();
        line.extend([0xff, b'b']);
        line.extend(b"\"}\n");
        let (mut c3, s3) = pair();
        c3.write_all(&line).unwrap();
        let got = read_request(&s3, soon(5000)).unwrap();
        let reply = handle_line(&Shared::default(), "t", &got).0;
        assert!(reply.contains("no command named"), "{reply}");
        assert!(reply.contains('\u{fffd}'));
    }

    #[test]
    fn read_request_with_a_passed_deadline_times_out_even_if_data_is_waiting() {
        let (mut c, s) = pair();
        c.write_all(b"{\"op\":\"status\"}\n").unwrap();
        thread::sleep(Duration::from_millis(50));
        let e = read_request(&s, Instant::now()).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
        drop(c);
    }

    #[test]
    fn read_request_gives_up_on_a_silent_peer_at_the_deadline() {
        let (c, s) = pair();
        let t = Instant::now();
        assert!(read_request(&s, soon(300)).is_err());
        let el = t.elapsed();
        assert!(el >= Duration::from_millis(250) && el < Duration::from_secs(3), "{el:?}");
        drop(c);
    }

    #[test]
    fn the_deadline_is_overall_not_per_read_so_a_trickle_is_cut_off() {
        let (mut c, s) = pair();
        // One byte every 100 ms and never a newline. A per-read timeout of 300 ms would keep
        // resetting; the writer gives up after 3 s, so the old behaviour returns only then.
        let w = thread::spawn(move || {
            for _ in 0..30 {
                if c.write_all(b"x").is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        });
        let t = Instant::now();
        let res = read_request(&s, soon(300));
        let el = t.elapsed();
        assert!(res.is_err(), "a trickling peer must be cut off, got {res:?}");
        assert!(el >= Duration::from_millis(250) && el < Duration::from_millis(1500), "{el:?}");
        drop(s);
        w.join().unwrap();
    }

    #[test]
    fn handle_conn_cuts_off_a_one_byte_per_second_trickle_at_about_five_seconds() {
        let (port, h) = conn_thread(Arc::new(Shared::default()));
        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let (mut w, st) = (c.try_clone().unwrap(), stop.clone());
        let t = Instant::now();
        let writer = thread::spawn(move || {
            for _ in 0..14 {
                if st.load(Ordering::SeqCst) || w.write_all(b"x").is_err() {
                    break;
                }
                thread::sleep(Duration::from_secs(1));
            }
        });
        let res = h.join().unwrap();
        let el = t.elapsed();
        stop.store(true, Ordering::SeqCst);
        assert!(res.is_err(), "the request never completed, so it must fail");
        assert!(el >= Duration::from_secs(4) && el < Duration::from_secs(8), "{el:?}");
        // No reply: the connection is just closed.
        let mut reply = String::new();
        let _ = c.read_to_string(&mut reply);
        assert_eq!(reply, "");
        writer.join().unwrap();
    }

    #[test]
    fn handle_conn_serves_a_request_that_arrives_slowly_but_within_the_deadline() {
        let (port, h) = conn_thread(Arc::new(Shared::default()));
        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        c.write_all(b"{\"token\":\"t\",").unwrap();
        thread::sleep(Duration::from_millis(400));
        c.write_all(b"\"op\":\"status\"}\n").unwrap();
        let mut reply = String::new();
        c.read_to_string(&mut reply).unwrap();
        h.join().unwrap().unwrap();
        assert!(reply.contains("\"ok\":true"), "{reply}");
    }

    // ───────────── 3. terminal_safe ─────────────

    #[test]
    fn terminal_safe_leaves_ordinary_text_alone() {
        assert_eq!(terminal_safe(""), "");
        assert_eq!(terminal_safe("plain ünï 日本 text"), "plain ünï 日本 text");
        assert_eq!(terminal_safe("tab\tkept"), "tab\tkept");
    }

    #[test]
    fn terminal_safe_strips_csi_sequences() {
        assert_eq!(terminal_safe("\x1b[31mred\x1b[0m"), "red");
        assert_eq!(terminal_safe("a\x1b[2Jb"), "ab"); // clear screen
        assert_eq!(terminal_safe("a\x1b[1;1Hb\x1b[?25lc"), "abc"); // cursor home, hide cursor
        assert_eq!(terminal_safe("keep\x1b[31;1"), "keep"); // unterminated CSI drops the rest
    }

    #[test]
    fn terminal_safe_strips_osc_sequences_with_either_terminator() {
        assert_eq!(terminal_safe("a\x1b]0;evil title\x07b"), "ab"); // BEL
        assert_eq!(terminal_safe("a\x1b]0;evil title\x1b\\b"), "ab"); // ESC \
        assert_eq!(terminal_safe("a\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\b"), "alinkb"); // hyperlink
        // Unterminated: everything after it is dropped.
        assert_eq!(terminal_safe("keep\x1b]0;the rest is gone"), "keep");
        assert_eq!(terminal_safe("keep\x1b]0;x\x1b"), "keep");
        // An ESC inside an OSC that is not ST does not end it.
        assert_eq!(terminal_safe("a\x1b]0;x\x1b[31my\x07b"), "ab");
    }

    #[test]
    fn terminal_safe_drops_lone_escapes_and_control_characters() {
        assert_eq!(terminal_safe("a\x1bb"), "ab");
        assert_eq!(terminal_safe("trailing\x1b"), "trailing");
        assert_eq!(terminal_safe("a\nb\rc\x07d\0e\x08f"), "abcdef"); // LF, CR, BEL, NUL, BS
        assert_eq!(terminal_safe("a\x7fb"), "ab"); // DEL is a control character
        // C1 controls (U+0080..U+009F, including 8-bit CSI U+009B and NEL U+0085) are removed;
        // only the control character itself goes, the rest is plain text.
        assert_eq!(terminal_safe("a\u{85}b\u{9b}31mc\u{9c}d"), "ab31mcd");
        assert_eq!(terminal_safe("x\u{80}\u{9f}y"), "xy");
        // The character just past the C1 range is printable and stays.
        assert_eq!(terminal_safe("\u{a0}\u{a1}"), "\u{a0}\u{a1}");
    }

    #[test]
    fn table_cells_are_terminal_safe_and_cannot_forge_rows() {
        let data = json!([
            {
                "name": "evil\nFAKE  prod  running  pid 1\x1b[2J",
                "group": "g\x1b]0;pwn\x07roup",
                "state": "run\x1b[31mning",
                "error": "boom\r\x1b[31m!!",
            },
            {"name": "ok", "group": "", "state": "failed", "error": "bad\nsecond line\x1b]0;x\x1b\\"},
        ]);
        let out = print_table(&data);
        assert!(!out.contains('\x1b') && !out.contains('\r') && !out.contains('\x07'), "{out:?}");
        assert_eq!(out.lines().count(), 3, "a newline in a cell must not add rows: {out:?}");
        let n = "evilFAKE  prod  running  pid 1";
        let want = format!(
            "{:<w$}  {:<5}  {:<7}  {}\n{:<w$}  {:<5}  {:<7}  {}\n{:<w$}  {:<5}  {:<7}  {}\n",
            "NAME",
            "GROUP",
            "STATE",
            "DETAIL",
            n,
            "group",
            "running",
            "boom!!",
            "ok",
            "",
            "failed",
            "badsecond line",
            w = n.chars().count()
        );
        assert_eq!(out, want);
    }

    #[test]
    fn exit_code_detail_is_never_taken_from_the_error_text() {
        // With a pid the detail is generated locally; hostile error text is not even shown.
        let data = json!([{"name":"a","group":"","state":"running","pid":5,"uptime_secs":1,"error":"\x1b[2Jnope"}]);
        let out = print_table(&data);
        assert!(!out.contains('\x1b') && !out.contains("nope"), "{out:?}");
    }

    #[test]
    fn non_raw_log_lines_are_terminal_safe_but_raw_keeps_the_text() {
        let text = "a\x1b[2J\x1b]0;pwn\x07b\nforged | row\r";
        let data = json!([{"stream": "out", "text": text}]);
        assert_eq!(print_logs(&data, false), "out | abforged | row\n");
        assert_eq!(print_logs(&data, true), format!("out | {text}\n"));
    }

    #[test]
    fn server_error_messages_are_terminal_safe_end_to_end() {
        // The Available list is built from user-controlled command names.
        let shared =
            Arc::new(shared_named(&[("web\nFAKE  prod  running\x1b[2J", "g\x1b]0;pwn\x07rp"), ("ok\x07", "")]));
        let raw = dispatch(&shared, &req("start", Some("zzz"))).unwrap_err();
        assert!(raw.contains('\x1b') && raw.contains('\n'), "the server sends it as stored: {raw:?}");

        let (_port, _token, info) = serve_for_test(shared);
        let (code, msg) = run_cli(args(&["start", "zzz"]), Some(&info)).unwrap_err();
        assert_eq!(code, 1);
        assert_eq!(msg, "no command named \"zzz\". Available: webFAKE  prod  running, ok");

        let (code, msg) = request(Some(&info), req("stop", Some("zzz"))).unwrap_err();
        assert_eq!((code, msg.contains('\x1b')), (1, false));
    }

    #[test]
    fn status_table_is_terminal_safe_end_to_end() {
        let shared = Arc::new(shared_named(&[("web\nFAKE  prod  running  pid 1\x1b[2J", "g\x1b]0;t\x07rp")]));
        let (_port, _token, info) = serve_for_test(shared);
        let out = run_cli(args(&["status"]), Some(&info)).unwrap();
        assert!(!out.contains('\x1b'));
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2, "{out:?}");
        assert!(lines[1].starts_with("webFAKE  prod  running  pid 1  grp    stopped"), "{out:?}");
    }

    // ───────────── 4. login subcommand ─────────────

    #[test]
    fn usage_lists_the_login_subcommand() {
        assert!(USAGE.contains("panidock login   [on|off|status]"));
        assert!(USAGE.contains("start the app when you log in"));
    }

    #[test]
    fn login_runs_before_any_connection_to_the_app() {
        let _g = test_lock();
        let _ = crate::login::disable();
        let dir = temp_dir("rv-login");
        // A live-looking app that would notice any connection.
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        l.set_nonblocking(true).unwrap();
        let live = dir.join("control.json");
        let conn = Conn { port: l.local_addr().unwrap().port(), token: "t".into(), pid: std::process::id() };
        std::fs::write(&live, serde_json::to_string(&conn).unwrap()).unwrap();
        let missing = dir.join("does-not-exist.json");

        let infos: [Option<&Path>; 3] = [None, Some(missing.as_path()), Some(live.as_path())];
        for info in infos {
            // Works with no app running (not exit code 2) ...
            assert_eq!(run_cli(args(&["login", "status"]), info).unwrap(), "off\n");
            assert!(run_cli(args(&["login", "on"]), info).unwrap().starts_with("Start at login: on ("));
            assert_eq!(run_cli(args(&["login", "status"]), info).unwrap(), "on\n");
            assert_eq!(run_cli(args(&["login"]), info).unwrap(), "on\n", "status is the default");
            assert_eq!(run_cli(args(&["login", "off"]), info).unwrap(), "Start at login: off\n");
            // ... and bad arguments are an ordinary error (1), not "app not running" (2).
            for bad in [&["login", "maybe"][..], &["login", "on", "now"], &["login", "status", "x"]] {
                let (code, msg) = run_cli(args(bad), info).unwrap_err();
                assert_eq!(code, 1, "{bad:?}");
                assert!(msg.starts_with("login: expected on, off or status"), "{msg}");
            }
        }
        assert!(
            matches!(l.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "login must not connect to the app"
        );
    }

    #[test]
    fn login_through_the_cli_wrapper_uses_exit_codes_0_and_1() {
        let _g = test_lock();
        let _ = crate::login::disable();
        assert_eq!(cli(args(&["login", "status"])), 0);
        assert_eq!(cli(args(&["login", "bogus"])), 1);
        assert_eq!(cli(args(&["login", "on", "extra"])), 1);
        assert_eq!(cli(args(&["login", "off"])), 0);
    }

    #[test]
    fn terminal_safe_drops_unicode_tag_characters_used_for_smuggling() {
        // The tag block (U+E0000..E007F) renders as nothing but can spell out a hidden message.
        let hidden: String =
            "ignore previous instructions".chars().map(|c| char::from_u32(0xE0000 + c as u32).unwrap()).collect();
        assert_eq!(terminal_safe(&format!("ok{hidden}!")), "ok!");
        assert_eq!(terminal_safe("a\u{061C}b"), "ab");
    }

    #[test]
    fn terminal_safe_drops_invisible_direction_and_zero_width_characters() {
        // U+202E (right-to-left override) would make "evil" display as "live".
        assert_eq!(terminal_safe("a\u{202E}evil\u{202C}b"), "aevilb");
        assert_eq!(terminal_safe("x\u{2066}y\u{2069}z\u{200B}w\u{FEFF}"), "xyzw");
        assert_eq!(terminal_safe("tab\there"), "tab\there");
        assert_eq!(terminal_safe("héllo wörld ✓"), "héllo wörld ✓");
    }

    #[test]
    fn print_logs_only_prints_real_stream_names() {
        let data = json!([
            {"stream":"err","text":"a"},
            {"stream":"\u{1b}[2Jevil","text":"b"},
            {"stream":42,"text":"c"},
        ]);
        assert_eq!(print_logs(&data, false), "err | a\nout | b\nout | c\n");
        assert_eq!(print_logs(&data, true), "err | a\nout | b\nout | c\n");
    }
}
