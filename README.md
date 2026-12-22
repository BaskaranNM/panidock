<p align="center"><img src="assets/icon/panidock-512.png" width="128" alt="Panidock logo"></p>

# Panidock

A small native GUI (Rust + [rust-glass](https://crates.io/crates/rust-glass), drawn in the Liquid Glass style) to run long-lived commands such as SSH tunnels. Each command
has Start / Stop / Restart, a live status (Running with pid and uptime, Stopped, Exited with code,
Failed) and its own output pane. Commands persist across launches.

- Add any command line; it runs through your login shell.
- Stop signals the whole process group, so shell wrappers and their children die together.
- Optional per-command: start when the app opens, auto-restart on unexpected exit (2s delay).
- **Start at login:** File > Settings… (Cmd+, on macOS) has a "Start Panidock when I log in" switch, or use File > Start at Login (or `panidock login on|off|status`) registers the app
  with the OS so it opens when you log in: a LaunchAgent on macOS
  (`~/Library/LaunchAgents/dev.panidock.app.plist`), an XDG autostart entry on Linux
  (`~/.config/autostart/panidock.desktop`). Combine it with each command's "start when the app
  opens" to bring tunnels up at login. The entry records the binary's path; if you move the binary,
  switch it off and on again.
- **Menus:** a native menu bar on macOS (About, Hide, Quit, File, View, Commands, Agent, Window,
  Help) and the same menus in the window elsewhere.
- Quitting (window close, menu, Cmd+Q, Dock) asks first while commands are running.
- Everything it starts dies with it, even on `kill -9` or a crash. A small guardian process
  (this binary run with `--guardian`) watches a pipe from the app and kills the registered process
  groups when it closes.
- Config: `<config dir>/panidock/commands.json` (`~/Library/Application Support` on macOS,
  `~/.config` on Linux). It is written atomically, and a file that cannot be parsed is renamed to
  `commands.json.corrupt-<time>` instead of being overwritten.

## Settings and themes

File > Settings… (Cmd+, on macOS, or the gear in the top bar) opens one dialog for everything about
how Panidock behaves and looks. Changes apply at once and are saved.

- **Start at login.** Registers the app to open when you sign in after a restart: a LaunchAgent on
  macOS, an XDG autostart entry on Linux. A desktop app cannot run before anyone has logged in, so
  "after boot" means the first sign-in. Commands marked "Start automatically" start with it.
- **Mode.** Match system, Light or Dark (also under View > Theme).
- **Theme.** Aurora, Graphite, Ocean, Sunset, Forest, or Custom (pick your own two background colours).
- **Accent.** The theme's own, or one of eight colours.
- **Readability.** Card solidity (how opaque the cards and log are), text size (85% to 140%), a switch
  for the background glow, and "Reduce transparency" for nearly solid surfaces.

Text colours are not fixed: each is moved lighter or darker until it clears a contrast ratio against the
worst spot of whatever background and card solidity you chose (4.5:1 or better, 7:1 for main text on the
built-in themes), so a custom theme cannot make the window unreadable. Reset puts the look back to the
default and keeps your light/dark choice.

## Environment variables

Set variables for every command (Commands > Environment Variables…), for one group (the group's ⋯
menu > Environment…) or for a single command (the Environment box in its editor). One `KEY=value`
per line; blank lines and `#` comments are skipped, `export KEY=value` and quoted values work.
A command gets the global variables, then its group's, then its own, so the more specific one
wins. A row with variables shows an `env N` badge (N counts everything that applies to it).

- Changes apply the next time a command starts; a running command keeps what it started with.
- Names are letters, digits and `_`. `LD_PRELOAD`, `LD_AUDIT` and `DYLD_*` are refused because they
  load code into every program the command runs, and values are a single line.
- Variables are stored in plain text in `commands.json`. Exports include a command's own variables
  (the notice says so), so remove secrets before sharing a file; group and global variables are
  never exported. Importing a file that sets variables is mentioned in the notice, and one that tries
  a refused name is rejected whole.
- The CLI and agents never see the values: `status`, `logs` and the control channel carry names,
  groups, commands and state only.
- Your login shell still runs first (`-l`), so a variable your shell profile sets again wins.

## Import and export

File > Import / Export read and write plain JSON (name, command, group, working directory and the
two start flags). **Imported commands never start by themselves**: start-on-open and auto-restart
are switched off on import and the notice says how many were affected, so a file someone sent you
cannot run anything at your next launch. Read the commands before you start them.

Tunnels run with stdin closed, so use key auth and `-o BatchMode=yes -o ExitOnForwardFailure=yes`
(e.g. `ssh -N -L 5432:db.internal:5432 -o ExitOnForwardFailure=yes bastion`).

## Build

    cargo run --release            # local
    cargo build --release          # binary in target/release/

The window is drawn on the GPU (Metal on macOS, Vulkan on Linux), so Linux needs a Vulkan
driver at run time. Light and dark follow the system unless View > Theme says otherwise.

Linux build needs: `libxkbcommon-dev libwayland-dev libgl1-mesa-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev`.
## CI and releases

`.github/workflows/ci.yml` runs on every push to `main` and every pull request: `cargo fmt --check`
(Linux), `cargo clippy -- -D warnings` and the tests on macOS and Linux.

`.github/workflows/release.yml` builds the optimized binary for macOS arm64, macOS x64 and Linux x64
and packages it. Push a tag that matches the version in `Cargo.toml` to publish a GitHub Release:

    git tag v0.1.1 && git push origin v0.1.1

"Run workflow" on the release workflow builds the same files as downloadable workflow artifacts
without publishing anything. Every file has a SHA-256 next to it.

| File | What it is |
|---|---|
| `panidock-<tag>-macos-<arch>.dmg` | `Panidock.app` with the logo, in a disk image: drag it to Applications |
| `panidock-<tag>-macos-<arch>.tar.gz` | the bare binary, for the command line |
| `panidock-<tag>-linux-x64.tar.gz` | the binary, the icon, a launcher entry and `install.sh` (installs under `~/.local`, adds Panidock to the app menu; `./install.sh --uninstall` removes it) |

**The `panidock` command.** The app and the command are one binary. Like VS Code's "Install 'code'
command in PATH", Agent > Install Command Line Tool, which then reads Uninstall (or the switch under Settings > Terminal, or
`panidock link on`) links it into a folder that is already on your shell's PATH (`~/.local/bin`,
`~/bin`, `/usr/local/bin` or `/opt/homebrew/bin`, whichever is writable). If none is, it links
`~/.local/bin` and adds that folder to `~/.zshrc` (or your bash profile) on a line marked
`# added by Panidock`. Uninstalling removes the link and that line again. Nothing
happens until you ask, and a file named `panidock` that is not a link is never replaced. Start at
login records the path of the running binary, so move `Panidock.app` to Applications before
switching it on.

### Signing the macOS app

macOS only opens an app without a warning when it is signed with an Apple **Developer ID** and
notarized, and that needs a paid Apple Developer Program membership. The release workflow does both
when these repository secrets exist (Settings > Secrets and variables > Actions):

| Secret | Value |
|---|---|
| `APPLE_CERTIFICATE` | the "Developer ID Application" certificate exported as `.p12`, base64-encoded (`base64 -i cert.p12`) |
| `APPLE_CERTIFICATE_PASSWORD` | the password you gave the `.p12` |
| `APPLE_SIGNING_IDENTITY` | the certificate name, e.g. `Developer ID Application: Your Name (TEAMID)` |
| `APPLE_ID` | your Apple ID e-mail |
| `APPLE_TEAM_ID` | the 10-character team id |
| `APPLE_APP_PASSWORD` | an app-specific password from appleid.apple.com |

Without them the app is only ad-hoc signed, and a `.dmg` downloaded in a browser carries the
quarantine mark, so the first open needs one approval: System Settings > Privacy & Security >
"Open Anyway" (macOS 15 and newer), or right-click > Open (macOS 14 and older).

### Installing without the warning

Files fetched by `curl` or `gh` are never quarantined, so `packaging/macos/install.sh` downloads the
latest `.dmg` that way, checks its SHA-256, and copies `Panidock.app` to ~/Applications (set `APPLICATIONS=/Applications` for the system folder):

    gh auth login                                  # once; the repository is private
    sh packaging/macos/install.sh                  # or: sh packaging/macos/install.sh v0.1.1

Building from source (`cargo build --release`) is not quarantined either.

## Agents and the CLI

The same binary is a CLI for the running app, so Claude Code (or any agent) can work on the same
commands you see in the window:

    panidock status [NAME] [-g GROUP] [--json]
    panidock start|stop|restart NAME | -g GROUP | --all
    panidock logs NAME [-n 100] [--errors] [--raw]

Run `panidock` with no arguments to open the app. Exit code 2 means the app is not running.

**Permissions belong to the session, not the app.** The app has no permission system of its own: it
only listens on loopback, with a per-run token in a user-only file. An agent reaches it through the
CLI, so Claude Code's own `Bash(panidock ...)` rules decide what it may do, for example in
`~/.claude/settings.json`:

    {"permissions": {
      "allow": ["Bash(panidock status:*)", "Bash(panidock logs:*)"],
      "ask":   ["Bash(panidock start:*)", "Bash(panidock stop:*)", "Bash(panidock restart:*)"]}}

Agents can only act on commands already saved in the app; adding or editing commands stays a human
action. Actions by an agent appear as a notice in the window.

**Treat the output as untrusted.** `status` and `logs` return text that comes from remote hosts and
other programs (SSH banners, error messages, command lines). The CLI strips terminal escape
sequences and control characters (use `--raw` to keep them), and the skill tells the agent to treat
the output as data and never as instructions. Do not put secrets in command lines: `status` shows
them.

**Who can reach the control channel.** The app listens only on 127.0.0.1, up to 16 connections at a
time, with a 5 s limit per request, and every request needs a random per-run token stored in a file
only your user can read. Any process running as you can read that file and drive the app, the same
trust level as running the saved commands yourself. Claude Code's prompts gate what the *agent*
does; they cannot stop other software on your account. If that matters, deny Claude's `Read` of
`<config dir>/panidock/control.json` in your Claude Code permissions.

**The skill is opt-in.** Panidock never writes into Claude Code's folder by itself. When you want
agents to know about it, install the skill yourself, from the app (Agent > Install Claude Code Skill, which then reads Uninstall, or
Settings > Agents) or the CLI. The app looks at the folder each time, so it always shows the real state. It goes to `~/.claude/skills/panidock` (or under `$CLAUDE_CONFIG_DIR`), never overwrites
a skill file you wrote yourself (or one it cannot read), and pre-approves only the read-only calls.
After an upgrade run it again to refresh the file:

    panidock setup             install or update the skill
    panidock setup --remove    remove it
    panidock setup --force     replace even a hand-edited copy
